// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on igawa6's C implementation in engine/host/fpslocker_rows.h.
//
// Five-frame time sampling and the ratio/seconds pair follow MacNativeGames'
// Wonder runtime/game_patches_wonder.c, commit f7fda5e32a532e5101fee10c2a1fb5c207d6056c.
//
// MIT License
// Copyright (c) 2026 MacNativeGames contributors
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.
//! The step a game's clock advances by, and the [`PnFpwKind::TimeStepPair`] rows that give it to the game. Every other kind of memory row is
//! `fps_memory.rs`'s.

use crate::fps_memory::{PnFpwRead, pn_hz_fpw_address, pn_hz_fpw_rate_ok};
use crate::fps_rows::{PnFpwKind, PnFpwRow, PnFpwRows};
use std::ffi::c_int;

/// The mean of the last five frames' times.
pub struct StepFilter {
    sample: [f64; 5],
    carry: f64,
    count: usize,
    next: usize,
}

/// A step within 10 % of a frame at the rate is given in whole frames, with the difference carried.
const SNAP: f64 = 0.1;

impl StepFilter {
    pub const NEW: Self = Self {
        sample: [0.0; 5],
        carry: 0.0,
        count: 0,
        next: 0,
    };

    /// The step after a frame of `elapsed` seconds. A pause or a time that makes no sense clears the history, and the game keeps the pair it has.
    pub fn push(&mut self, elapsed: f64) -> Option<f64> {
        if !(0.001..=0.25).contains(&elapsed) {
            (self.count, self.next, self.carry) = (0, 0, 0.0);
            return None;
        }
        self.sample[self.next] = elapsed;
        self.next = (self.next + 1) % self.sample.len();
        self.count = (self.count + 1).min(self.sample.len());
        let total: f64 = self.sample[..self.count].iter().sum();
        Some(total / self.count as f64)
    }

    /// Super Mario Bros. Wonder cuts the ratio to whole frames, so that 0.98 becomes 0 (#533). The rounding is carried, so that a phone that holds
    /// about 55 fps at a target of 60 still advances the game's clock in real time; what fast frames owe is bounded.
    pub fn whole(&mut self, fps: c_int, step: f64) -> f64 {
        let nominal = 1.0 / f64::from(fps);
        if !(15..=120).contains(&fps) || (step - nominal).abs() > nominal * SNAP {
            self.carry = 0.0;
            return step;
        }
        let total = step + self.carry;
        let whole = (total / nominal).round().max(1.0) * nominal;
        self.carry = (total - whole).min(nominal).max(-nominal);
        whole
    }
}

fn pairs<'a>(
    rows: &'a PnFpwRows,
    fps: c_int,
    step: f64,
) -> impl Iterator<Item = (&'a PnFpwRow, f64)> {
    let steps = pn_hz_fpw_rate_ok(rows, fps) && step.is_finite() && step > 0.0;
    let of_kind = |r: &&PnFpwRow| r.kind == PnFpwKind::TimeStepPair;
    let n = if steps { rows.n as usize } else { 0 };
    let held = move |r: &'a PnFpwRow| (r, step.min(f64::from(r.b)));
    rows.row.iter().take(n).filter(of_kind).map(held)
}

/// The seconds a pair gives the game for this frame; 0 without such a row, or with no step to give.
pub fn pair_seconds(rows: &PnFpwRows, fps: c_int, step: f64) -> f64 {
    pairs(rows, fps, step).next().map_or(0.0, |(_, held)| held)
}

/// Writes the pairs, each as one doubleword; how many were written.
pub fn apply_pairs(
    rows: &PnFpwRows,
    base: u64,
    aux: u64,
    fps: c_int,
    step: f64,
    read: PnFpwRead,
    mut write: impl FnMut(u64, u64),
) -> u32 {
    let mut wrote = 0;
    for (row, held) in pairs(rows, fps, step) {
        let at = pn_hz_fpw_address(row, base, aux, read);
        let mut now = 0u64;
        // SAFETY: `read` writes the 8 bytes of `now` at most.
        if at == 0
            || at % 8 != 0
            || at > u64::MAX - 8
            || unsafe { read(at, (&raw mut now).cast(), 8) } == 0
        {
            continue;
        }
        let (ratio, seconds) = ((held * f64::from(row.a)) as f32, held as f32);
        if !ratio.is_finite() || !seconds.is_finite() {
            continue;
        }
        let pair = u64::from(ratio.to_bits()) | u64::from(seconds.to_bits()) << 32;
        if now != pair {
            write(at, pair);
            wrote += 1;
        }
    }
    wrote
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::c_void;

    const LONGEST: f32 = 0.066_666_667;

    fn rows() -> PnFpwRows {
        let mut rows = PnFpwRows {
            n: 1,
            ..PnFpwRows::default()
        };
        rows.row[0] = PnFpwRow {
            kind: PnFpwKind::TimeStepPair,
            a: 60.0,
            b: LONGEST,
            copies: 1,
            direct: true,
            aux: true,
            ..PnFpwRow::default()
        };
        rows
    }

    /// A guest of three doublewords, the pair in the middle one.
    #[repr(align(8))]
    struct Guest([u64; 3]);

    unsafe extern "C" fn read(at: u64, out: *mut c_void, n: usize) -> c_int {
        if at < 4096 {
            return 0;
        }
        // SAFETY: the tests give addresses of their own guests.
        unsafe { std::ptr::copy_nonoverlapping(at as *const u8, out.cast(), n) };
        1
    }

    impl Guest {
        fn new() -> Self {
            Self([0xa5a5_a5a5_a5a5_a5a5; 3])
        }
        fn give(&mut self, fps: c_int, step: f64) -> u32 {
            let at = (&raw const self.0[1]) as u64;
            let mut wrote = None;
            let n = apply_pairs(&rows(), 1, at, fps, step, read, |at, pair| {
                wrote = Some((at, pair));
            });
            if let Some((to, pair)) = wrote {
                assert_eq!(to, at);
                self.0[1] = pair;
            }
            assert_eq!((self.0[0], self.0[2]), (Self::new().0[0], Self::new().0[0]));
            n
        }
        fn pair(&self) -> (f32, f32) {
            let pair = self.0[1];
            (
                f32::from_bits(pair as u32),
                f32::from_bits((pair >> 32) as u32),
            )
        }
    }

    #[test]
    fn a_pair_is_written_once_and_kept_through_times_that_make_no_sense() {
        let mut guest = Guest::new();
        assert_eq!(guest.give(20, 1.0 / 120.0), 1);
        assert_eq!(guest.pair(), (0.5, (1.0f64 / 120.0) as f32));
        assert_eq!(guest.give(20, 1.0 / 120.0), 0);
        for step in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(guest.give(120, step), 0);
        }
        assert_eq!(guest.pair().0, 0.5);
        assert_eq!(guest.give(120, 1.0), 1);
        assert_eq!(guest.pair(), (4.0, LONGEST));
        assert_eq!((guest.give(0, 0.02), guest.give(14, 0.02)), (0, 0));
    }

    #[test]
    fn a_pair_that_is_not_aligned_or_not_readable_is_left() {
        let guest = Guest::new();
        let at = (&raw const guest.0[1]) as u64;
        for at in [at + 4, 8, u64::MAX - 7] {
            let n = apply_pairs(&rows(), 1, at, 60, 0.03, read, |_, _| unreachable!());
            assert_eq!(n, 0);
        }
    }

    #[test]
    fn every_rate_steps_by_its_frames() {
        let mut guest = Guest::new();
        for fps in 15..=120 {
            for frames in [1.0, 2.0] {
                let rate = f64::from(fps);
                guest.give(fps, frames * (1.0 / rate));
                let (ratio, seconds) = guest.pair();
                assert!((f64::from(ratio) - (60.0 * frames / rate).min(4.0)).abs() < 1e-6);
                assert_eq!(seconds, (frames / rate).min(f64::from(LONGEST)) as f32);
            }
        }
    }

    #[test]
    fn a_rate_nearly_held_steps_in_whole_frames_and_keeps_real_time() {
        let (mut guest, mut filter) = (Guest::new(), StepFilter::NEW);
        for i in 0..600 {
            let step = filter.push([0.0161, 0.0173, 0.0165, 0.0168][i % 4]);
            guest.give(60, filter.whole(60, step.unwrap()));
            assert_eq!(guest.pair(), (1.0, (1.0f64 / 60.0) as f32));
        }
        for (fps, dt) in [(60, 0.018), (30, 0.0345)] {
            let (mut filter, mut sum, mut doubles) = (StepFilter::NEW, 0.0, 0);
            for _ in 0..600 {
                let step = filter.push(dt).unwrap();
                let step = filter.whole(fps, step);
                guest.give(fps, step);
                let (ratio, seconds) = guest.pair();
                let one = 60.0 / fps as f32;
                assert!(ratio == one || ratio == 2.0 * one);
                doubles += i32::from(ratio == 2.0 * one);
                // what the sound counts is what the game gets
                assert_eq!(pair_seconds(&rows(), fps, step) as f32, seconds);
                sum += f64::from(seconds);
            }
            assert!(doubles > 0 && doubles < 300);
            assert!((sum - 600.0 * dt).abs() <= 1.0 / f64::from(fps));
        }
        assert_eq!(pair_seconds(&rows(), 60, 5.0), f64::from(LONGEST));
        assert_eq!(pair_seconds(&rows(), 60, 0.0), 0.0);
        assert_eq!(pair_seconds(&rows(), 0, 0.02), 0.0);
    }

    #[test]
    fn a_step_far_from_the_rate_is_given_as_measured() {
        for dt in [0.014, 0.020] {
            let mut filter = StepFilter::NEW;
            let step = filter.push(0.018).unwrap();
            filter.whole(60, step);
            assert!(filter.carry != 0.0);
            let step = (0..5).filter_map(|_| filter.push(dt)).last().unwrap();
            assert_eq!(filter.whole(60, step), step);
            assert_eq!(filter.carry, 0.0);
        }
    }

    #[test]
    fn five_frames_are_averaged_and_a_pause_starts_over() {
        let mut filter = StepFilter::NEW;
        assert_eq!(filter.push(0.0), None);
        let jitter = [0.004, 0.008, 0.012, 0.016, 0.020];
        for (i, dt) in jitter.into_iter().enumerate() {
            let step = filter.push(dt).unwrap();
            assert!((step - 0.002 * (i + 2) as f64).abs() < 1e-12);
        }
        let steps: f64 = (0..500).map(|i| filter.push(jitter[i % 5]).unwrap()).sum();
        assert!((steps - 6.0).abs() < 1e-10);
        for pause in [0.251, 0.0009, f64::NAN] {
            assert_eq!(filter.push(pause), None);
            assert_eq!((filter.count, filter.next, filter.carry), (0, 0, 0.0));
            assert_eq!(filter.push(0.2), Some(0.2));
        }
    }
}
