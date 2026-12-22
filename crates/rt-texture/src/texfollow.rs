// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Texture follow (`DM_VK_TEX_FOLLOW`): pure policy functions and GPU-written guest range set.
//!
//! Retired from `engine/gfx/vk_android/vka_texfollow.h`. Access to [`PnTexGwr`] is serialized
//! externally by the caller's lock (`g_tmu` in `vka_tex.c`).

use core::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::writeback::{
    NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS, NVN_MEMORY_POOL_FLAGS_VIRTUAL,
    NVN_TEXTURE_FLAGS_COMPRESSIBLE, NVN_TEXTURE_FLAGS_IMAGE, NVN_TEXTURE_FLAGS_SPARSE,
};

/// Cumulative decision counter indices matching `engine/gfx/nvn/nvn_obj.h` `NVN_TF_N`.
pub const PN_TF_FIRST_KEY: usize = 0;
pub const PN_TF_FIRST: usize = 1;
pub const PN_TF_FIRST_EMPTY: usize = 2;
pub const PN_TF_FIRST_GPU: usize = 3;
pub const PN_TF_FLUSH_NEW: usize = 4;
pub const PN_TF_FLUSH_REDO: usize = 5;
pub const PN_TF_FLUSH_GPU: usize = 6;
pub const PN_TF_REUP: usize = 7;
pub const PN_TF_SKIP_GPU: usize = 8;
pub const PN_TF_N: usize = 9;

/// Callback returning the GPU-write epoch of `owner`, or `0` if `owner` does not count.
pub type PnTexGwrEpochFn =
    Option<unsafe extern "C" fn(owner: *const c_void, ctx: *mut c_void) -> u64>;

#[derive(Clone, Copy, Debug)]
struct GwrEnt {
    lo: u64,
    hi: u64,
    owner: *const c_void,
}

/// Opaque sorted range set tracking GPU-written guest address intervals `[lo, hi)` per owner.
///
/// The caller must serialize all access externally (under `g_tmu` in `vka_tex.c`).
#[derive(Debug, Default)]
pub struct PnTexGwr {
    entries: Vec<GwrEnt>,
    maxlen: u64,
}

impl PnTexGwr {
    /// Creates an empty GPU-written range set.
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            maxlen: 0,
        }
    }

    /// Number of active range entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no ranges are tracked.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn find(&self, lo: u64) -> usize {
        self.entries.partition_point(|e| e.lo < lo)
    }

    /// Removes the entry for `owner`, returning `true` if one was present.
    pub fn drop_owner(&mut self, owner: *const c_void) -> bool {
        if let Some(pos) = self.entries.iter().position(|e| e.owner == owner) {
            self.entries.remove(pos);
            true
        } else {
            false
        }
    }

    /// Inserts `[lo, hi)` for `owner` (replacing any prior range for `owner`).
    /// Returns `false` for empty/inverted ranges (`hi <= lo`) or a null owner.
    pub fn add(&mut self, lo: u64, hi: u64, owner: *const c_void) -> bool {
        if hi <= lo || owner.is_null() {
            return false;
        }
        self.drop_owner(owner);
        let idx = self.find(lo);
        self.entries.insert(idx, GwrEnt { lo, hi, owner });
        self.maxlen = self.maxlen.max(hi - lo);
        true
    }

    /// Returns the maximum epoch among owners overlapping `[lo, hi)`, or `0` if none count.
    ///
    /// Uses saturating addition for the `maxlen` scan bound to prevent overflow near `u64::MAX`.
    pub fn max_epoch<F>(&self, lo: u64, hi: u64, mut epoch_of: F) -> u64
    where
        F: FnMut(*const c_void) -> u64,
    {
        if hi <= lo || self.entries.is_empty() {
            return 0;
        }
        let mut best = 0u64;
        let mut i = self.find(hi);
        while i > 0 {
            i -= 1;
            let ent = self.entries[i];
            if ent.lo.saturating_add(self.maxlen) <= lo {
                break;
            }
            if ent.hi <= lo {
                continue;
            }
            let v = epoch_of(ent.owner);
            if v > best {
                best = v;
            }
        }
        best
    }
}

/// Clamps `DM_VK_TEX_FOLLOW` env value to `0` (off), `1` (on, keys in force), or `2` (keys ignored).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tf_mode(env: i32) -> i32 {
    if env <= 0 {
        0
    } else if env >= 2 {
        2
    } else {
        1
    }
}

/// Returns `1` when a profile key's old path is in force (`profile_key != 0 && mode < 2`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tf_key(mode: i32, profile_key: i32) -> i32 {
    i32::from(profile_key != 0 && mode < 2)
}

/// Returns `1` when the follow path runs for a key (`mode > 0 && !pn_tex_tf_key(mode, profile_key)`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tf_follow(mode: i32, profile_key: i32) -> i32 {
    i32::from(mode > 0 && pn_tex_tf_key(mode, profile_key) == 0)
}

/// Returns `1` if a texture matches the first-use shape `tex_dirty_upload` tracks.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tf_first_shape(
    texflags: u32,
    poolflags: u32,
    has_pool: i32,
    has_layout: i32,
    sampled: i32,
    copy_src: i32,
) -> i32 {
    if (sampled == 0 && copy_src == 0) || has_pool == 0 || has_layout != 0 {
        return 0;
    }
    if texflags
        & (NVN_TEXTURE_FLAGS_IMAGE | NVN_TEXTURE_FLAGS_COMPRESSIBLE | NVN_TEXTURE_FLAGS_SPARSE)
        != 0
    {
        return 0;
    }
    i32::from(
        poolflags & (NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS | NVN_MEMORY_POOL_FLAGS_VIRTUAL) == 0,
    )
}

/// Returns `1` if a followed image may be re-uploaded after a CPU write (`gpu_over <= up`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tf_reupload_ok(gpu_over: u64, up: u64) -> i32 {
    i32::from(gpu_over <= up)
}

/// Returns `1` when a first use belongs to the follow rule alone (not mode 0).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tf_takes(
    tracked: i32,
    base_tracked: i32,
    rule_first: i32,
    rule_mark: i32,
) -> i32 {
    i32::from(tracked != 0 && base_tracked == 0 && (rule_first != 0 || rule_mark != 0))
}

/// Returns `1` when a flush over a live image makes it a follower of the rule.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tf_flush_takes(tracked: i32) -> i32 {
    i32::from(tracked == 0)
}

/// Returns `1` when block-linear write-back treats an image as tracked (matching mode 0).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tf_wb_tracked(track: i32, tf: i32, tf_key: i32) -> i32 {
    i32::from((track != 0 && tf == 0) || tf_key != 0)
}

/// Allocates a new opaque [`PnTexGwr`], returning null on allocation panic.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_gwr_new() -> *mut PnTexGwr {
    catch_unwind(AssertUnwindSafe(|| {
        Box::into_raw(Box::new(PnTexGwr::new()))
    }))
    .unwrap_or(core::ptr::null_mut())
}

/// Frees a [`PnTexGwr`] returned by [`pn_tex_gwr_new`] (null-safe).
///
/// # Safety
/// `s` must be null or a live pointer returned by [`pn_tex_gwr_new`] not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gwr_free(s: *mut PnTexGwr) {
    if s.is_null() {
        return;
    }
    // SAFETY: created with Box::into_raw in pn_tex_gwr_new.
    drop(unsafe { Box::from_raw(s) });
}

/// Inserts or moves `owner` to `[lo, hi)` (null-safe; returns `false` on empty range or null).
///
/// # Safety
/// `s` must be null or a valid pointer to [`PnTexGwr`] serialized externally.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gwr_add(
    s: *mut PnTexGwr,
    lo: u64,
    hi: u64,
    owner: *const c_void,
) -> bool {
    if s.is_null() {
        return false;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: caller serializes access to `s`.
        unsafe { &mut *s }.add(lo, hi, owner)
    }))
    .unwrap_or(false)
}

/// Removes `owner` from `s` (null-safe; returns `true` if present).
///
/// # Safety
/// `s` must be null or a valid pointer to [`PnTexGwr`] serialized externally.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gwr_drop(s: *mut PnTexGwr, owner: *const c_void) -> bool {
    if s.is_null() {
        return false;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: caller serializes access to `s`.
        unsafe { &mut *s }.drop_owner(owner)
    }))
    .unwrap_or(false)
}

/// Returns the number of active ranges in `s` (`0` when `s` is null).
///
/// # Safety
/// `s` must be null or a valid pointer to [`PnTexGwr`] serialized externally.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gwr_len(s: *const PnTexGwr) -> usize {
    if s.is_null() {
        return 0;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: caller serializes access to `s`.
        unsafe { &*s }.len()
    }))
    .unwrap_or(0)
}

/// Returns the newest epoch among owners overlapping `[lo, hi)` (null-safe; `0` if none count).
///
/// # Safety
/// `s` must be null or a valid pointer to [`PnTexGwr`] serialized externally; `ep`, if non-null,
/// must be safe to call with any live owner pointer stored in `s` and `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gwr_max(
    s: *const PnTexGwr,
    lo: u64,
    hi: u64,
    ep: PnTexGwrEpochFn,
    ctx: *mut c_void,
) -> u64 {
    if s.is_null() {
        return 0;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: caller serializes access to `s` and guarantees `ep` safety.
        unsafe { &*s }.max_epoch(lo, hi, |owner| match ep {
            Some(cb) => unsafe { cb(owner, ctx) },
            None => 1,
        })
    }))
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CP: u32 = 0x2 | 0x4; // CPU_CACHED | GPU_CACHED (matches nvn.h)

    #[test]
    fn constants_match_nvn_tf_n() {
        assert_eq!(PN_TF_FIRST_KEY, 0);
        assert_eq!(PN_TF_FIRST, 1);
        assert_eq!(PN_TF_FIRST_EMPTY, 2);
        assert_eq!(PN_TF_FIRST_GPU, 3);
        assert_eq!(PN_TF_FLUSH_NEW, 4);
        assert_eq!(PN_TF_FLUSH_REDO, 5);
        assert_eq!(PN_TF_FLUSH_GPU, 6);
        assert_eq!(PN_TF_REUP, 7);
        assert_eq!(PN_TF_SKIP_GPU, 8);
        assert_eq!(PN_TF_N, 9);
    }

    #[test]
    fn mode_key_follow_and_first_shape() {
        assert_eq!(pn_tex_tf_mode(-3), 0);
        assert_eq!(pn_tex_tf_mode(0), 0);
        assert_eq!(pn_tex_tf_mode(1), 1);
        assert_eq!(pn_tex_tf_mode(2), 2);
        assert_eq!(pn_tex_tf_mode(7), 2);

        assert_eq!(pn_tex_tf_key(0, 1), 1);
        assert_eq!(pn_tex_tf_key(1, 1), 1);
        assert_eq!(pn_tex_tf_key(2, 1), 0);
        assert_eq!(pn_tex_tf_key(0, 0), 0);

        assert_eq!(pn_tex_tf_follow(0, 0), 0);
        assert_eq!(pn_tex_tf_follow(0, 1), 0);
        assert_eq!(pn_tex_tf_follow(1, 0), 1);
        assert_eq!(pn_tex_tf_follow(1, 1), 0);
        assert_eq!(pn_tex_tf_follow(2, 0), 1);
        assert_eq!(pn_tex_tf_follow(2, 1), 1);

        assert_eq!(pn_tex_tf_first_shape(0, CP, 1, 0, 1, 0), 1);
        assert_eq!(pn_tex_tf_first_shape(0, CP, 1, 0, 0, 1), 1);
        // Pool COMPRESSIBLE (0x80) | CPU_UNCACHED (0x2) | GPU_CACHED (0x20) is allowed.
        assert_eq!(pn_tex_tf_first_shape(0, 0xA2, 1, 0, 1, 0), 1);
        assert_eq!(pn_tex_tf_first_shape(0, CP, 1, 0, 0, 0), 0);
        assert_eq!(pn_tex_tf_first_shape(0, CP, 0, 0, 1, 0), 0);
        assert_eq!(pn_tex_tf_first_shape(0, CP, 1, 1, 1, 0), 0);
        assert_eq!(
            pn_tex_tf_first_shape(NVN_TEXTURE_FLAGS_IMAGE, CP, 1, 0, 1, 0),
            0
        );
        assert_eq!(
            pn_tex_tf_first_shape(NVN_TEXTURE_FLAGS_COMPRESSIBLE, CP, 1, 0, 1, 0),
            0
        );
        assert_eq!(
            pn_tex_tf_first_shape(NVN_TEXTURE_FLAGS_SPARSE, CP, 1, 0, 1, 0),
            0
        );
        assert_eq!(
            pn_tex_tf_first_shape(0, NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS, 1, 0, 1, 0),
            0
        );
        assert_eq!(
            pn_tex_tf_first_shape(0, CP | NVN_MEMORY_POOL_FLAGS_VIRTUAL, 1, 0, 1, 0),
            0
        );
    }

    #[test]
    fn reupload_takes_and_wb_tracked() {
        assert_eq!(pn_tex_tf_reupload_ok(0, 0), 1);
        assert_eq!(pn_tex_tf_reupload_ok(5, 5), 1);
        assert_eq!(pn_tex_tf_reupload_ok(6, 5), 0);

        assert_eq!(pn_tex_tf_takes(1, 0, 1, 0), 1);
        assert_eq!(pn_tex_tf_takes(1, 0, 0, 1), 1);
        assert_eq!(pn_tex_tf_takes(1, 0, 0, 0), 0);
        assert_eq!(pn_tex_tf_takes(1, 1, 1, 1), 0);
        assert_eq!(pn_tex_tf_takes(0, 0, 1, 1), 0);

        assert_eq!(pn_tex_tf_flush_takes(0), 1);
        assert_eq!(pn_tex_tf_flush_takes(1), 0);

        assert_eq!(pn_tex_tf_wb_tracked(1, 0, 0), 1);
        assert_eq!(pn_tex_tf_wb_tracked(1, 1, 0), 0);
        assert_eq!(pn_tex_tf_wb_tracked(1, 1, 1), 1);
        assert_eq!(pn_tex_tf_wb_tracked(0, 0, 1), 1);
        assert_eq!(pn_tex_tf_wb_tracked(0, 0, 0), 0);
    }

    struct Own {
        epoch: u64,
        dead: core::cell::Cell<bool>,
    }

    unsafe extern "C" fn own_epoch(owner: *const c_void, ctx: *mut c_void) -> u64 {
        let w = unsafe { &*(owner as *const Own) };
        if owner == ctx || w.dead.get() {
            0
        } else {
            w.epoch
        }
    }

    #[test]
    fn gwr_null_empty_and_overflow_safety() {
        unsafe {
            pn_tex_gwr_free(core::ptr::null_mut());
            assert_eq!(pn_tex_gwr_len(core::ptr::null()), 0);
            assert!(!pn_tex_gwr_drop(
                core::ptr::null_mut(),
                core::ptr::dangling::<c_void>()
            ));
            assert!(!pn_tex_gwr_add(
                core::ptr::null_mut(),
                10,
                20,
                core::ptr::dangling::<c_void>()
            ));
            assert_eq!(
                pn_tex_gwr_max(
                    core::ptr::null(),
                    0,
                    100,
                    Some(own_epoch),
                    core::ptr::null_mut()
                ),
                0
            );

            let s = pn_tex_gwr_new();
            assert!(!s.is_null());
            assert_eq!(pn_tex_gwr_len(s), 0);
            assert_eq!(
                pn_tex_gwr_max(s, 0, 100, Some(own_epoch), core::ptr::null_mut()),
                0
            );

            let a = Own {
                epoch: 7,
                dead: core::cell::Cell::new(false),
            };
            let ap = &a as *const Own as *const c_void;
            assert!(!pn_tex_gwr_add(s, 10, 10, ap));
            assert!(!pn_tex_gwr_add(s, 20, 10, ap));
            assert!(!pn_tex_gwr_add(s, 10, 20, core::ptr::null()));

            // Overflow check: lo + maxlen would wrap u64 if not using saturating_add.
            let b = Own {
                epoch: 42,
                dead: core::cell::Cell::new(false),
            };
            let bp = &b as *const Own as *const c_void;
            let big_lo = u64::MAX - 0x400;
            let big_hi = u64::MAX;
            assert!(pn_tex_gwr_add(s, big_lo, big_hi, bp));
            let c = Own {
                epoch: 11,
                dead: core::cell::Cell::new(false),
            };
            let cp = &c as *const Own as *const c_void;
            assert!(pn_tex_gwr_add(s, 0x100, 0x1_0000, cp));
            assert_eq!(
                pn_tex_gwr_max(
                    s,
                    u64::MAX - 0x10,
                    u64::MAX,
                    Some(own_epoch),
                    core::ptr::null_mut()
                ),
                42
            );
            // None callback yields 1 for any overlapping range.
            assert_eq!(
                pn_tex_gwr_max(s, u64::MAX - 0x10, u64::MAX, None, core::ptr::null_mut()),
                1
            );

            pn_tex_gwr_free(s);
        }
    }

    #[test]
    fn gwr_overlap_move_drop_and_growth() {
        let mut s = PnTexGwr::new();
        let a = Own {
            epoch: 5,
            dead: core::cell::Cell::new(false),
        };
        let b = Own {
            epoch: 9,
            dead: core::cell::Cell::new(false),
        };
        let c = Own {
            epoch: 3,
            dead: core::cell::Cell::new(false),
        };
        let big = Own {
            epoch: 2,
            dead: core::cell::Cell::new(false),
        };
        let ap = &a as *const Own as *const c_void;
        let bp = &b as *const Own as *const c_void;
        let cp = &c as *const Own as *const c_void;
        let bigp = &big as *const Own as *const c_void;

        assert!(s.add(0x2000, 0x3000, bp));
        assert!(s.add(0x1000, 0x2000, ap));
        assert!(s.add(0x5000, 0x6000, cp));
        assert_eq!(s.len(), 3);
        assert_eq!(s.entries[0].lo, 0x1000);
        assert_eq!(s.entries[1].lo, 0x2000);
        assert_eq!(s.entries[2].lo, 0x5000);

        let ep = |o: *const c_void, skip: *const c_void| unsafe {
            let w = &*(o as *const Own);
            if o == skip || w.dead.get() {
                0
            } else {
                w.epoch
            }
        };
        assert_eq!(s.max_epoch(0x1800, 0x1900, |o| ep(o, core::ptr::null())), 5);
        assert_eq!(s.max_epoch(0x1fff, 0x2001, |o| ep(o, core::ptr::null())), 9);
        assert_eq!(s.max_epoch(0x3000, 0x5000, |o| ep(o, core::ptr::null())), 0);
        assert_eq!(s.max_epoch(0x0, 0x1000, |o| ep(o, core::ptr::null())), 0);
        assert_eq!(s.max_epoch(0x5fff, 0x7000, |o| ep(o, core::ptr::null())), 3);
        assert_eq!(s.max_epoch(0x1000, 0x6000, |o| ep(o, bp)), 5);

        b.dead.set(true);
        assert_eq!(s.max_epoch(0x2000, 0x3000, |o| ep(o, core::ptr::null())), 0);
        b.dead.set(false);

        // Long range scan back bounded by maxlen.
        assert!(s.add(0x100, 0x10_0000, bigp));
        assert_eq!(
            s.max_epoch(0x8_0000, 0x8_0010, |o| ep(o, core::ptr::null())),
            2
        );
        assert_eq!(s.max_epoch(0x1800, 0x1801, |o| ep(o, core::ptr::null())), 5);

        // Move owner `a` and drop `big`.
        assert!(s.add(0x9000, 0xa000, ap));
        assert_eq!(s.len(), 4);
        assert_eq!(s.max_epoch(0x1800, 0x1801, |o| ep(o, core::ptr::null())), 2);
        assert_eq!(s.max_epoch(0x9800, 0x9801, |o| ep(o, core::ptr::null())), 5);
        assert!(s.drop_owner(bigp));
        assert!(!s.drop_owner(bigp));
        assert_eq!(s.len(), 3);
        assert_eq!(
            s.max_epoch(0x8_0000, 0x8_0010, |o| ep(o, core::ptr::null())),
            0
        );

        // Reverse-order growth keeps sorted invariant.
        let many: Vec<Own> = (0..600)
            .map(|i| Own {
                epoch: 100 + i as u64,
                dead: core::cell::Cell::new(false),
            })
            .collect();
        for (i, o) in many.iter().enumerate() {
            let base = 0x100_0000 + (599 - i) as u64 * 0x100;
            assert!(s.add(base, base + 0x80, o as *const Own as *const c_void));
        }
        assert_eq!(s.len(), 603);
        assert!(s.entries.windows(2).all(|w| w[0].lo <= w[1].lo));
        assert_eq!(
            s.max_epoch(
                0x100_0000 + 10 * 0x100,
                0x100_0000 + 10 * 0x100 + 1,
                |o| ep(o, core::ptr::null())
            ),
            689
        );
        assert_eq!(
            s.max_epoch(
                0x100_0000 + 10 * 0x100 + 0x80,
                0x100_0000 + 11 * 0x100,
                |o| ep(o, core::ptr::null())
            ),
            0
        );
    }
}
