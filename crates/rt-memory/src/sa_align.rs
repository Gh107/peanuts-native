// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `nn::mem::StandardAllocator::Allocate(size)`: large blocks start on a 64 KB boundary, where a memory pool's GPU
//! address is on hardware. The policy and its counters; [`hook`] is the takeover itself, in the Android host only.
//!
//! On the Switch a memory pool's storage is the game's (4 KB aligned, NVN's rule), and NVN maps it at a GPU address of
//! its own, aligned to the GPU's big page (64 KB). The host has no GPU address space of its own: a pool's GPU address is
//! its CPU address (`rt-nvn host/pools.rs` `nvnMemoryPoolGetBufferAddress`). An engine that cuts a pool at 64 KB alignment relative
//! to the pool's GPU address loses up to 60 KB at the front when the storage is only 4 KB aligned (Vanillaware's ring
//! heaps: 13 Sentinels, Unicorn Overlord, peanuts-docs/reference/nvn-objects.md). A block of 64 KB or more from the SDK's
//! allocator therefore starts on a 64 KB boundary, so storage taken from it lands where hardware would put the pool's GPU
//! address.
//!
//! What it costs (the SDK's allocator, nlibsdk TlsHeapCentral: blocks above 0xbf0 bytes are whole 4 KB pages; an
//! alignment above 4 KB goes to `AllocPagesWithBigAlign_`, which searches a free span of the size plus the alignment and
//! leaves the pages before and after the block as free spans): no committed memory at the allocation, the block takes the
//! same pages; the pages left before a block (0 to 60 KB) are free for any later allocation that fits them, so the most it
//! can hold unused is 60 KB per live aligned block. A heap with a free span big enough for the block but not for the block
//! plus 60 KB refuses the aligned request; the hook then asks again without the alignment, as hardware would have been
//! asked (a fallback, counted and logged).

#[cfg(any(target_os = "android", feature = "c-host"))]
mod hook;

use std::ffi::{CStr, c_char};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The GPU's big page: a pool's GPU address on hardware is aligned to it, and so are blocks of this size and more.
const BIG_ALIGN: usize = 0x10000;
/// NVN's pool storage alignment and size granularity.
const PAGE: usize = 0x1000;
/// Fallbacks, and failures, that are always logged.
const ALWAYS_LOGGED: u64 = 8;

/// How an aligned request ended.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnSaResult {
    /// Refused both ways (the SDK's own answer, null, goes back to the game).
    Refused = 0,
    Aligned = 1,
    /// Refused aligned and taken without the alignment.
    Fallback = 2,
}

/// The aligned requests of the run (64 KB and more while on).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnSaCounts {
    pub n: u64,
    /// Their sizes summed.
    pub bytes: u64,
    /// Of them, sizes that are a whole number of 4 KB pages (what a memory pool's storage must be).
    pub pool_shape: u64,
    pub fallback: u64,
    pub refused: u64,
    /// The most they can leave unused before them, in bytes: 60 KB each.
    pub unused_max: u64,
}

struct Stats {
    n: AtomicU64,
    bytes: AtomicU64,
    pool_shape: AtomicU64,
    fallback: AtomicU64,
    refused: AtomicU64,
}

impl Stats {
    const fn new() -> Self {
        Self {
            n: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            pool_shape: AtomicU64::new(0),
            fallback: AtomicU64::new(0),
            refused: AtomicU64::new(0),
        }
    }

    /// Counts one aligned request; whether it is to be logged: every power of two, and the first fallbacks and failures.
    fn note(&self, size: usize, result: PnSaResult) -> bool {
        let n = self.n.fetch_add(1, Relaxed) + 1;
        self.bytes.fetch_add(size as u64, Relaxed);
        if size % PAGE == 0 {
            self.pool_shape.fetch_add(1, Relaxed);
        }
        let first = match result {
            PnSaResult::Aligned => false,
            PnSaResult::Fallback => self.fallback.fetch_add(1, Relaxed) < ALWAYS_LOGGED,
            PnSaResult::Refused => self.refused.fetch_add(1, Relaxed) < ALWAYS_LOGGED,
        };
        first || n.is_power_of_two()
    }

    fn counts(&self) -> PnSaCounts {
        let n = self.n.load(Relaxed);
        PnSaCounts {
            n,
            bytes: self.bytes.load(Relaxed),
            pool_shape: self.pool_shape.load(Relaxed),
            fallback: self.fallback.load(Relaxed),
            refused: self.refused.load(Relaxed),
            unused_max: n * (BIG_ALIGN - PAGE) as u64,
        }
    }
}

static STATS: Stats = Stats::new();

/// Whether large blocks are aligned. `env` (`DM_ALLOC_BIG_ALIGN`, 0 / 1) wins for one run, else `profile_mode`
/// (`0` unset -> default on for every game, `1` on, `2` off). `why` receives the source for the log line.
///
/// # Safety
/// `env` must be null or NUL-terminated; `why` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_sa_align_on(
    env: *const c_char,
    profile_mode: u32,
    why: *mut *const c_char,
) -> bool {
    // SAFETY: the caller passes null or a C string.
    let env = (!env.is_null()).then(|| unsafe { CStr::from_ptr(env) }.to_bytes());
    let (on, source) = mode(env, profile_mode);
    // SAFETY: the caller passes a writable pointer.
    unsafe { why.write(source.as_ptr()) };
    on
}

/// Whether they are aligned, and what says so (`profile_mode`: `0` unset, `1` on, `2` off).
fn mode(env: Option<&[u8]>, profile_mode: u32) -> (bool, &'static CStr) {
    match env {
        Some(v) if !v.is_empty() => (atoi_nonzero(v), c"DM_ALLOC_BIG_ALIGN"),
        _ => match profile_mode {
            1 => (true, c"game profile alloc_big_align on, also the default"),
            2 => (false, c"game profile alloc_big_align off"),
            _ => (true, c"the default for every game"),
        },
    }
}

/// C's `atoi(v) != 0`.
fn atoi_nonzero(v: &[u8]) -> bool {
    let v = v.trim_ascii_start();
    let v = v
        .strip_prefix(b"-")
        .or_else(|| v.strip_prefix(b"+"))
        .unwrap_or(v);
    v.iter()
        .take_while(|c| c.is_ascii_digit())
        .any(|&c| c != b'0')
}

/// The alignment to ask for: 64 KB for a block of 64 KB or more while on, else 0 (the SDK's own).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_sa_align_for(size: usize, on: bool) -> usize {
    if on && size >= BIG_ALIGN {
        BIG_ALIGN
    } else {
        0
    }
}

/// Counts one aligned request. True when it is to be logged; `out` then holds the counts so far.
///
/// # Safety
/// `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_sa_note(
    size: usize,
    result: PnSaResult,
    out: *mut PnSaCounts,
) -> bool {
    let log = STATS.note(size, result);
    if log {
        // SAFETY: the caller passes a writable pointer.
        unsafe { out.write(STATS.counts()) };
    }
    log
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_log_points() {
        let s = Stats::new();
        let logged: Vec<u64> = (1..=40)
            .filter(|_| s.note(0x1_0800, PnSaResult::Aligned))
            .collect();
        assert_eq!(logged, [1, 2, 4, 8, 16, 32]);
        let logged = (0..20)
            .filter(|_| s.note(0x1_0000, PnSaResult::Refused))
            .count();
        assert_eq!(logged, 8);
        let c = s.counts();
        assert_eq!((c.n, c.pool_shape, c.refused, c.fallback), (60, 20, 20, 0));
        assert_eq!(
            (c.bytes, c.unused_max),
            (40 * 0x1_0800 + 20 * 0x1_0000, 60 * 0xf000)
        );
    }

    #[test]
    fn blocks_of_64_kb_and_more_are_aligned() {
        assert_eq!(pn_mem_sa_align_for(0xffff, true), 0);
        assert_eq!(pn_mem_sa_align_for(0x1_0000, true), 0x1_0000);
        assert_eq!(pn_mem_sa_align_for(0x100_0000, true), 0x1_0000);
        assert_eq!(pn_mem_sa_align_for(0x1_0000, false), 0);
        assert_eq!(pn_mem_sa_align_for(0, true), 0);
    }

    #[test]
    fn the_switch_decides_one_run() {
        let on = |env: Option<&CStr>, profile_mode: u32| {
            let mut why = std::ptr::null();
            let v = env.map_or(std::ptr::null(), CStr::as_ptr);
            // SAFETY: null or a C string, and a writable pointer that receives one.
            let on = unsafe { pn_mem_sa_align_on(v, profile_mode, &mut why) };
            (on, unsafe { CStr::from_ptr(why) })
        };
        assert_eq!(on(None, 0), (true, c"the default for every game"));
        assert_eq!(on(Some(c""), 0), (true, c"the default for every game"));
        assert_eq!(on(None, 3), (true, c"the default for every game"));
        assert_eq!(
            on(None, 1),
            (true, c"game profile alloc_big_align on, also the default")
        );
        assert_eq!(
            on(Some(c""), 1),
            (true, c"game profile alloc_big_align on, also the default")
        );
        assert_eq!(on(None, 2), (false, c"game profile alloc_big_align off"));
        assert_eq!(
            on(Some(c""), 2),
            (false, c"game profile alloc_big_align off")
        );
        for v in [c"1", c" 10", c"-1", c"+2x", c"007"] {
            assert_eq!(on(Some(v), 0), (true, c"DM_ALLOC_BIG_ALIGN"), "{v:?}");
            assert_eq!(on(Some(v), 2), (true, c"DM_ALLOC_BIG_ALIGN"), "{v:?}");
        }
        for v in [c"0", c"00", c"off", c"0x1", c"- 1", c" "] {
            assert_eq!(on(Some(v), 0), (false, c"DM_ALLOC_BIG_ALIGN"), "{v:?}");
            assert_eq!(on(Some(v), 1), (false, c"DM_ALLOC_BIG_ALIGN"), "{v:?}");
            assert_eq!(on(Some(v), 2), (false, c"DM_ALLOC_BIG_ALIGN"), "{v:?}");
        }
    }
}
