// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the CPU published with `nvnMemoryPoolFlushMappedRange` (every game).
//!
//! Until the GPU first uses a texture it has not written it, so storage the game flushed before that first use is the texture's
//! content: the replay fills the new GPU texture from it once, as it does for a pool the CPU cannot access. Breath of the Wild
//! copies its precomputed sky scattering tables (`System/KSys/sky.skybin`: a 256x32x16 RGBA16F 3D texture and two 2D ones) into
//! `CPU_CACHED` pools of their own with memcpy and flushes them (main+0x1257d50); as GPU textures of zeros the sky had no
//! scattered light and came out brownish grey instead of blue (GitHub issue #52). Textures the CPU keeps writing after their
//! first use still need the profile's `tex_flush_upload` / `tex_dirty_upload`.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// `[lo, hi)`.
type Span = (u64, u64);

/// Disjoint spans, sorted; spans that touch are one.
struct Flushed(Vec<Span>);

static FLUSHED: Mutex<Flushed> = Mutex::new(Flushed(Vec::new()));

fn flushed() -> MutexGuard<'static, Flushed> {
    FLUSHED.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Flushed {
    fn add(&mut self, (mut lo, mut hi): Span) {
        let first = self.0.partition_point(|s| s.1 < lo);
        let joined = self.0[first..].iter().take_while(|s| s.0 <= hi).count();
        // Already covered: a buffer flushed every frame.
        if joined == 1 && self.0[first].0 <= lo && hi <= self.0[first].1 {
            return;
        }
        for s in &self.0[first..first + joined] {
            (lo, hi) = (lo.min(s.0), hi.max(s.1));
        }
        self.0.splice(first..first + joined, [(lo, hi)]);
    }

    /// A pool goes, with its part of every span: spans of neighbouring pools may have merged with it.
    fn remove(&mut self, (lo, hi): Span) {
        let first = self.0.partition_point(|s| s.1 <= lo);
        let cut = self.0[first..].iter().take_while(|s| s.0 < hi).count();
        let cut = first..first + cut;
        let [start, end] = match &self.0[cut.clone()] {
            [] => return,
            [one] => [*one, *one],
            many => [many[0], many[many.len() - 1]],
        };
        let left = [(start.0, lo), (hi, end.1)];
        self.0.splice(cut, left.into_iter().filter(|s| s.0 < s.1));
    }

    fn any(&self, (lo, hi): Span) -> bool {
        let first = self.0.partition_point(|s| s.1 <= lo);
        self.0.get(first).is_some_and(|s| s.0 < hi)
    }
}

/// The CPU flushed the `size` bytes at `at`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_flushed_add(at: u64, size: u64) {
    if at != 0 && size != 0 {
        flushed().add((at, at.wrapping_add(size)));
    }
}

/// The pool of `size` bytes at `at` is finalized.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_flushed_drop(at: u64, size: u64) {
    flushed().remove((at, at.wrapping_add(size)));
}

/// Whether the CPU flushed any of the `size` bytes at `at`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_flushed_any(at: u64, size: u64) -> bool {
    flushed().any((at, at.wrapping_add(size)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_that_touch_are_one_and_a_pool_takes_its_part_with_it() {
        let mut f = Flushed(Vec::new());
        for s in [(100, 200), (400, 500), (250, 300), (120, 130)] {
            f.add(s);
        }
        assert_eq!(f.0, [(100, 200), (250, 300), (400, 500)]);
        f.add((200, 250));
        assert_eq!(f.0, [(100, 300), (400, 500)]);
        f.add((50, 450));
        assert_eq!(f.0, [(50, 500)]);

        f.remove((100, 200));
        assert_eq!(f.0, [(50, 100), (200, 500)], "a pool inside a span");
        assert!(f.any((99, 100)) && !f.any((100, 200)) && f.any((150, 201)));
        f.remove((80, 250));
        assert_eq!(f.0, [(50, 80), (250, 500)]);
        f.remove((0, 1000));
        assert!(f.0.is_empty() && !f.any((0, 1000)));
    }

    #[test]
    fn the_spans_hold_the_bytes_flushed_and_not_dropped() {
        let (mut f, mut bytes, mut seed) = (Flushed(Vec::new()), [false; 512], 0x2545_F491_u64);
        let mut below = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for _ in 0..20_000 {
            let (lo, add) = (below(480), below(3) != 0);
            let hi = lo + 1 + below(31);
            if add {
                f.add((lo, hi));
            } else {
                f.remove((lo, hi));
            }
            bytes[lo as usize..hi as usize].fill(add);
            let of_spans = |b: u64| f.0.iter().any(|s| s.0 <= b && b < s.1);
            assert!((0..512).all(|b| bytes[b as usize] == of_spans(b)));
            assert!(f.0.windows(2).all(|w| w[0].1 < w[1].0), "apart and sorted");
            let (a, n) = (below(500), 1 + below(12));
            let any = bytes[a as usize..(a + n) as usize].contains(&true);
            assert_eq!(f.any((a, a + n)), any);
        }
    }
}
