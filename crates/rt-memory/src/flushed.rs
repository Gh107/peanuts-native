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

use crate::live_pools::AddressHasher;
use rt_ir::objects::PnNvnMemoryPool;
use std::collections::HashMap;
use std::hash::BuildHasherDefault;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// `[lo, hi)`.
type Span = (u64, u64);

/// Disjoint spans, sorted; spans that touch are one.
#[derive(Default)]
struct Flushed(Vec<Span>);

/// By the pool object's address: a pool that ends takes its own flushes with it, not those of a new pool over the same memory.
type ByPool = HashMap<usize, Flushed, BuildHasherDefault<AddressHasher>>;

static FLUSHED: Mutex<ByPool> = Mutex::new(HashMap::with_hasher(BuildHasherDefault::new()));

fn flushed() -> MutexGuard<'static, ByPool> {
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

    fn any(&self, (lo, hi): Span) -> bool {
        let first = self.0.partition_point(|s| s.1 <= lo);
        self.0.get(first).is_some_and(|s| s.0 < hi)
    }
}

/// The CPU flushed the `size` bytes at `at`, in `pool`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_flushed_add(pool: *const PnNvnMemoryPool, at: u64, size: u64) {
    if at != 0 && size != 0 {
        let span = (at, at.wrapping_add(size));
        flushed().entry(pool.addr()).or_default().add(span);
    }
}

/// The pool is finalized.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_flushed_drop(pool: *const PnNvnMemoryPool) {
    flushed().remove(&pool.addr());
}

/// Whether the CPU flushed any of the `size` bytes at `at`, in a live pool.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_flushed_any(at: u64, size: u64) -> bool {
    let span = (at, at.wrapping_add(size));
    flushed().values().any(|f| f.any(span))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_that_touch_are_one() {
        let mut f = Flushed::default();
        for s in [(100, 200), (400, 500), (250, 300), (120, 130)] {
            f.add(s);
        }
        assert_eq!(f.0, [(100, 200), (250, 300), (400, 500)]);
        f.add((200, 250));
        assert_eq!(f.0, [(100, 300), (400, 500)]);
        f.add((50, 450));
        assert_eq!(f.0, [(50, 500)]);
        assert!(f.any((0, 51)) && f.any((499, 600)) && !f.any((0, 50)) && !f.any((500, 600)));
    }

    #[test]
    fn a_pool_takes_its_own_flushes_with_it() {
        let [old, new] = [0x10, 0x20].map(std::ptr::without_provenance);
        let at = 0x7000_0000_0000;
        pn_mem_flushed_add(old, at, 0x1000);
        pn_mem_flushed_add(new, at + 0x800, 0x1000);
        pn_mem_flushed_drop(old);
        let any = |offset| pn_mem_flushed_any(at + offset, 0x100);
        assert_eq!(
            [0, 0x700, 0x800, 0x1700, 0x1800].map(any),
            [false, false, true, true, false]
        );
        pn_mem_flushed_drop(new);
        assert!(!pn_mem_flushed_any(at, 0x2000));
    }

    #[test]
    fn the_spans_hold_the_bytes_flushed() {
        let mut seed = 0x2545_F491_u64;
        let mut below = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for _ in 0..400 {
            let (mut f, mut bytes) = (Flushed::default(), [false; 512]);
            for _ in 0..40 {
                let lo = below(480);
                let hi = lo + 1 + below(31);
                f.add((lo, hi));
                bytes[lo as usize..hi as usize].fill(true);
                let of_spans = |b: u64| f.0.iter().any(|s| s.0 <= b && b < s.1);
                assert!((0..512).all(|b| bytes[b as usize] == of_spans(b)));
                assert!(f.0.windows(2).all(|w| w[0].1 < w[1].0), "apart and sorted");
                let (a, n) = (below(500), 1 + below(12));
                let any = bytes[a as usize..(a + n) as usize].contains(&true);
                assert_eq!(f.any((a, a + n)), any);
            }
        }
    }
}
