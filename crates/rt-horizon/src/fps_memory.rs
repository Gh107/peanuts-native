// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/fpslocker_rows.h.
//! What the memory rows of a game's profile (`fps_rows`) write into its main at a frame rate. `host_os/fps_lock/memory.rs` applies
//! them at each present; `fps_pair.rs` writes the one kind left out here, [`PnFpwKind::TimeStepPair`].

use std::ffi::{c_int, c_void};
use std::ops::RangeInclusive;

use crate::fps_rows::{PnFpwKind, PnFpwRow, PnFpwRows};

/// Copies `n` bytes of the game's memory at `at` to `out`; 0 when it cannot be read.
pub type PnFpwRead = unsafe extern "C" fn(at: u64, out: *mut c_void, n: usize) -> c_int;

/// The game's memory. Each write is one atomic store: the bytes beside it are the game's.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnFpwMemory {
    pub read: PnFpwRead,
    pub write8: unsafe extern "C" fn(at: u64, value: u8),
    pub write16: unsafe extern "C" fn(at: u64, value: u16),
    pub write32: unsafe extern "C" fn(at: u64, value: u32),
}

const RATES: RangeInclusive<c_int> = 15..=120;

fn get<const N: usize>(read: PnFpwRead, at: u64, n: usize) -> Option<[u8; N]> {
    let mut out = [0; N];
    // SAFETY: `read` writes at most the N bytes of `out`.
    (unsafe { read(at, out.as_mut_ptr().cast(), n.min(N)) } != 0).then_some(out)
}

fn pointer(read: PnFpwRead, at: u64) -> Option<u64> {
    let p = u64::from_ne_bytes(get(read, at, 8)?);
    (p != 0).then_some(p)
}

impl PnFpwRows {
    fn rows(&self) -> impl Iterator<Item = &PnFpwRow> {
        self.row.iter().take(self.n as usize)
    }

    fn rate_ok(&self, fps: c_int) -> bool {
        let divides =
            |r: &PnFpwRow| matches!(r.kind, PnFpwKind::VsyncU32 | PnFpwKind::VsyncIndexU32);
        RATES.contains(&fps) && (60 % fps == 0 || !self.rows().any(divides))
    }
}

impl PnFpwRow {
    /// Where the field is; None while a pointer on the way is not set.
    fn address(&self, base: u64, aux: u64, read: PnFpwRead) -> Option<u64> {
        let from = if self.aux { aux } else { base };
        if from == 0 {
            return None;
        }
        let mut at = from.checked_add(self.offset)?;
        if self.direct {
            return Some(at);
        }
        at = pointer(read, at)?;
        for (k, &hop) in self.chain.iter().take(self.nchain as usize).enumerate() {
            if k > 0 {
                at = pointer(read, at)?;
            }
            at = at.checked_add(hop)?;
        }
        Some(at)
    }

    /// The word for a field at `fps`, `elapsed` seconds after the frame before; None: the field keeps what it has.
    fn word(&self, fps: c_int, elapsed: f64) -> Option<u32> {
        use PnFpwKind::*;
        let (a, b, rate, count) = (self.a, self.b, fps as f32, fps as u32);
        let float = match self.kind {
            ZeroI32 => return Some(0),
            ConstantI32 => return Some(a as u32),
            TargetI32 => return Some(count),
            VsyncU32 => return Some(60 / count),
            VsyncIndexU32 => return Some(60 / count - 1),
            // the host paces the presents at a rate that does not divide 60
            VsyncFloorU32 => return Some((60 / count).max(1)),
            StepTicksU32 => return Some(self.step_ticks(count, elapsed)),
            TargetF32 => rate,
            FrameMsF32 => 1000.0 / rate,
            FrameMs2F32 => (1000.0 / rate * 100.0).trunc() / 100.0,
            InverseF32 => a / rate * b,
            FrameScaledF32 => a * (1000.0 / rate) * b,
            TargetScaledF32 => rate / a * b,
            TargetOffsetF32 => (rate + a) * b,
            FrameOffsetMsF32 => b * (1000.0 / (rate + a)),
            TimeRatioF32 => clamp_step(elapsed * f64::from(a), a / rate, b) as f32,
            // of the same step as time_ratio_f32's: a game can take seconds, a speed ratio and a rate in separate places
            ElapsedFpsF32 if elapsed.is_finite() && elapsed >= 0.0 => {
                (f64::from(a) / clamp_step(elapsed, a / rate, b)) as f32
            }
            ElapsedFpsF32 | None | FlagCapU8 | FlagCapU32Gt | ZeroU8 | ZeroU16 | TimeStepPair => {
                return Option::None;
            }
        };
        Some(float.to_bits())
    }

    /// A frame in ticks: the rate's, or up to `ticks_max` when the frame took longer.
    fn step_ticks(&self, fps: u32, elapsed: f64) -> u32 {
        let step = self.ticks / fps;
        let measured = elapsed * f64::from(self.ticks);
        if self.ticks_max <= 1 || !elapsed.is_finite() || measured <= f64::from(step) {
            step
        } else if measured >= f64::from(self.ticks_max) {
            self.ticks_max
        } else {
            (measured + 0.5) as u32
        }
    }

    /// Writes the copies that hold another value; how many it wrote.
    fn apply(
        &self,
        base: u64,
        aux: u64,
        fps: c_int,
        elapsed: f64,
        memory: &PnFpwMemory,
    ) -> Option<u32> {
        let (width, value) = match self.kind {
            PnFpwKind::ZeroU8 => (1, 0),
            PnFpwKind::ZeroU16 => (2, 0),
            _ => (4, self.word(fps, elapsed)?),
        };
        let at = self.address(base, aux, memory.read)?;
        let size = width * self.copies.min(2) as usize;
        if at % width as u64 != 0 || at > u64::MAX - size as u64 {
            return None;
        }
        let held: [u8; 8] = get(memory.read, at, size)?;
        let mut wrote = 0;
        for (at, held) in (at..).step_by(width).zip(held[..size].chunks_exact(width)) {
            if held == &value.to_ne_bytes()[..width] {
                continue;
            }
            // SAFETY: the game's field, just read, aligned to its width.
            unsafe {
                match width {
                    1 => (memory.write8)(at, 0),
                    2 => (memory.write16)(at, 0),
                    _ => (memory.write32)(at, value),
                }
            }
            wrote += 1;
        }
        Some(wrote)
    }
}

/// `elapsed` between the two; `ceiling` when `floor` is above it.
fn clamp_step(elapsed: f64, floor: f32, ceiling: f32) -> f64 {
    let (floor, ceiling) = (f64::from(floor), f64::from(ceiling));
    let step = if elapsed < floor { floor } else { elapsed };
    if step > ceiling { ceiling } else { step }
}

/// Whether the rows can hold at `fps`: a count of display refreshes needs a rate that divides 60.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_fpw_rate_ok(rows: &PnFpwRows, fps: c_int) -> bool {
    rows.rate_ok(fps)
}

/// Where the row's field is, from main at `base` and the plan's data page at `aux` (0: none); 0 while a pointer on the way is
/// not set.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_fpw_address(row: &PnFpwRow, base: u64, aux: u64, read: PnFpwRead) -> u64 {
    row.address(base, aux, read).unwrap_or(0)
}

/// `fps`, or the rate the game runs at now by a flag of its own (a movie, a cutscene).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_fpw_effective_cap(
    rows: &PnFpwRows,
    base: u64,
    aux: u64,
    fps: c_int,
    read: PnFpwRead,
) -> c_int {
    let capped = |r: &PnFpwRow| {
        let at = || r.address(base, aux, read);
        match r.kind {
            PnFpwKind::FlagCapU8 => get::<1>(read, at()?, 1).map(|v| u32::from(v[0]) == r.a as u32),
            PnFpwKind::FlagCapU32Gt => {
                get(read, at()?, 4).map(|v| u32::from_ne_bytes(v) > r.a as u32)
            }
            _ => None,
        }
    };
    let last = rows.rows().filter(|r| capped(r) == Some(true)).last();
    last.map_or(fps, |r| r.b as c_int)
}

/// Writes every row but the time step pairs for a frame at `fps`, `elapsed` seconds after the one before (0: not known). A field
/// that holds its value already is not written. Returns how many were.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_fpw_apply(
    rows: &PnFpwRows,
    base: u64,
    aux: u64,
    fps: c_int,
    elapsed: f64,
    memory: &PnFpwMemory,
) -> u32 {
    if !rows.rate_ok(fps) {
        return 0;
    }
    let apply = |r: &PnFpwRow| r.apply(base, aux, fps, elapsed, memory);
    rows.rows().filter_map(apply).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(kind: PnFpwKind, a: f32, b: f32) -> PnFpwRow {
        PnFpwRow {
            kind,
            a,
            b,
            copies: 1,
            direct: true,
            ..PnFpwRow::default()
        }
    }

    fn rows(list: &[PnFpwRow]) -> PnFpwRows {
        let mut out = PnFpwRows {
            n: list.len() as u32,
            ..PnFpwRows::default()
        };
        out.row[..list.len()].copy_from_slice(list);
        out
    }

    /// Reads what the test holds at a real address; nothing below 4096.
    unsafe extern "C" fn read(at: u64, out: *mut c_void, n: usize) -> c_int {
        if at < 4096 {
            return 0;
        }
        // SAFETY: the tests give addresses of their own arrays.
        unsafe { std::ptr::copy_nonoverlapping(at as *const u8, out.cast(), n) };
        1
    }
    unsafe extern "C" fn write8(at: u64, value: u8) {
        // SAFETY: as in `read`.
        unsafe { (at as *mut u8).write(value) }
    }
    unsafe extern "C" fn write16(at: u64, value: u16) {
        // SAFETY: as in `read`.
        unsafe { (at as *mut u16).write(value) }
    }
    unsafe extern "C" fn write32(at: u64, value: u32) {
        // SAFETY: as in `read`.
        unsafe { (at as *mut u32).write(value) }
    }
    const MEMORY: PnFpwMemory = PnFpwMemory {
        read,
        write8,
        write16,
        write32,
    };

    #[test]
    fn a_count_of_refreshes_needs_a_rate_that_divides_60() {
        let floor = rows(&[row(PnFpwKind::VsyncFloorU32, 0.0, 0.0)]);
        let index = rows(&[row(PnFpwKind::VsyncIndexU32, 0.0, 0.0)]);
        assert!(floor.rate_ok(45) && !index.rate_ok(45) && index.rate_ok(30));
        assert!(!floor.rate_ok(14) && !floor.rate_ok(121) && !floor.rate_ok(0));
    }

    #[test]
    fn words_at_a_rate() {
        let word = |kind, a, b, fps| row(kind, a, b).word(fps, 0.0);
        assert_eq!(word(PnFpwKind::VsyncIndexU32, 0.0, 0.0, 15), Some(3));
        assert_eq!(word(PnFpwKind::VsyncFloorU32, 0.0, 0.0, 45), Some(1));
        assert_eq!(word(PnFpwKind::VsyncFloorU32, 0.0, 0.0, 120), Some(1));
        assert_eq!(
            word(PnFpwKind::FrameMs2F32, 0.0, 0.0, 120),
            Some(8.33f32.to_bits())
        );
        assert_eq!(
            word(PnFpwKind::TargetScaledF32, 30.0, 100.0, 120),
            Some(400f32.to_bits())
        );
        assert_eq!(word(PnFpwKind::TimeStepPair, 60.0, 1.0, 60), None);
    }

    #[test]
    fn a_measured_step_stays_between_the_rates_and_the_ceiling() {
        assert_eq!(clamp_step(0.01, 0.02, 0.05), f64::from(0.02f32));
        assert_eq!(clamp_step(0.01, 1.0 / 14.0, 0.0625), 0.0625);
        let ticks = PnFpwRow {
            ticks: 1_000_000_000,
            ticks_max: 83_333_334,
            ..row(PnFpwKind::StepTicksU32, 0.0, 0.0)
        };
        for (elapsed, want) in [
            (0.0, 16_666_666),
            (0.02, 20_000_000),
            (0.2, 83_333_334),
            (f64::NAN, 16_666_666),
        ] {
            assert_eq!(ticks.word(60, elapsed), Some(want));
        }
        assert_eq!(
            row(PnFpwKind::ElapsedFpsF32, 1.0, 0.1).word(60, f64::NAN),
            None
        );
    }

    #[test]
    fn only_a_field_with_another_value_is_written() {
        let mut held = [0u32, 7, 60, 7];
        let at = held.as_mut_ptr() as u64;
        let target = PnFpwRow {
            offset: 4,
            copies: 2,
            ..row(PnFpwKind::TargetI32, 0.0, 0.0)
        };
        let byte = PnFpwRow {
            offset: 13,
            ..row(PnFpwKind::ZeroU8, 0.0, 0.0)
        };
        assert_eq!(
            pn_hz_fpw_apply(&rows(&[target, byte]), at, 0, 60, 0.0, &MEMORY),
            1
        );
        assert_eq!(held, [0, 60, 60, 7]);
    }

    #[test]
    fn a_path_without_its_pointer_is_left_alone() {
        let field = [0u32, 1];
        let (set, unset) = ([field.as_ptr() as u64], [0u64]);
        let far = PnFpwRow {
            direct: false,
            nchain: 1,
            chain: [4, 0, 0, 0],
            ..row(PnFpwKind::FlagCapU8, 1.0, 30.0)
        };
        let cap = |main: &[u64; 1]| {
            pn_hz_fpw_effective_cap(&rows(&[far]), main.as_ptr() as u64, 0, 60, read)
        };
        assert_eq!((cap(&set), cap(&unset)), (30, 60));
        let page = PnFpwRow { aux: true, ..far };
        assert_eq!(pn_hz_fpw_address(&page, set.as_ptr() as u64, 0, read), 0);
    }
}
