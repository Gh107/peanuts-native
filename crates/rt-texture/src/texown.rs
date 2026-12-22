// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Texture-serial ownership map and image-retirement fence helper for `vka_tex.c`.
//!
//! `NVNtexture` is plain data copied by value; engines may finalize a copy while the original
//! object still uses the serial. Access to [`PnTexOwnMap`] is serialized externally by the
//! caller's lock (`g_tmu` in `vka_tex.c`).

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Fault-safe callback checking whether the guest object at `obj` still holds texture magic
/// and `serial` (returns non-zero if still held, 0 otherwise).
pub type PnTexHoldsFn = Option<unsafe extern "C" fn(obj: usize, serial: u64) -> i32>;

/// Opaque map from texture serial to the owning guest object address.
///
/// The caller must serialize all access externally (under `g_tmu` in `vka_tex.c`).
pub struct PnTexOwnMap {
    map: HashMap<u64, usize>,
}

impl Default for PnTexOwnMap {
    fn default() -> Self {
        Self::new()
    }
}

impl PnTexOwnMap {
    /// Creates an empty texture-serial ownership map.
    pub fn new() -> Self {
        Self {
            map: HashMap::new(),
        }
    }

    /// Records `obj` as the owner of `serial` (ignores `serial == 0` or `obj == 0`).
    pub fn set(&mut self, serial: u64, obj: usize) {
        if serial == 0 || obj == 0 {
            return;
        }
        self.map.insert(serial, obj);
    }

    /// Returns the recorded owning object address for `serial`, or `0` if none.
    pub fn get(&self, serial: u64) -> usize {
        if serial == 0 {
            return 0;
        }
        self.map.get(&serial).copied().unwrap_or(0)
    }

    /// Handles Finalize (or re-Initialize) of `obj` for `serial`.
    ///
    /// Returns `true` when the texture ends (owner entry removed), or `false` when `obj` is a copy
    /// and a different recorded owner still holds the texture according to `holds`.
    ///
    /// # Safety
    /// When `holds` is `Some`, it must safely tolerate arbitrary or unmapped guest addresses.
    pub unsafe fn release(&mut self, serial: u64, obj: usize, holds: PnTexHoldsFn) -> bool {
        if serial == 0 {
            return true;
        }
        if let Some(&owner) = self.map.get(&serial) {
            if owner != 0 && owner != obj {
                let alive = match holds {
                    // SAFETY: caller guarantees `holds` reads guest memory without faulting.
                    Some(cb) => unsafe { cb(owner, serial) != 0 },
                    None => false,
                };
                if alive {
                    return false;
                }
            }
        }
        self.map.remove(&serial);
        true
    }
}

/// Allocates a new opaque [`PnTexOwnMap`], returning null on allocation panic.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_own_new() -> *mut PnTexOwnMap {
    catch_unwind(AssertUnwindSafe(|| {
        Box::into_raw(Box::new(PnTexOwnMap::new()))
    }))
    .unwrap_or(core::ptr::null_mut())
}

/// Frees a [`PnTexOwnMap`] returned by [`pn_tex_own_new`] (null-safe).
///
/// # Safety
/// `m` must be null or a live pointer returned by [`pn_tex_own_new`] not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_own_free(m: *mut PnTexOwnMap) {
    if m.is_null() {
        return;
    }
    // SAFETY: created with Box::into_raw in pn_tex_own_new.
    drop(unsafe { Box::from_raw(m) });
}

/// Records `obj` as the owning texture object for `serial` (null-safe; ignores `0` inputs).
///
/// # Safety
/// `m` must be null or a valid pointer to [`PnTexOwnMap`] serialized externally.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_own_set(m: *mut PnTexOwnMap, serial: u64, obj: usize) {
    if m.is_null() || serial == 0 || obj == 0 {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: caller serializes access to `m`.
        unsafe { &mut *m }.set(serial, obj);
    }));
}

/// Returns the recorded owning object address for `serial`, or `0` when absent or `m` is null.
///
/// # Safety
/// `m` must be null or a valid pointer to [`PnTexOwnMap`] serialized externally.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_own_get(m: *const PnTexOwnMap, serial: u64) -> usize {
    if m.is_null() || serial == 0 {
        return 0;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: caller serializes access to `m`.
        unsafe { &*m }.get(serial)
    }))
    .unwrap_or(0)
}

/// Handles Finalize or re-Initialize of `obj` for `serial` (null-safe).
///
/// Returns `true` when the texture ends (dropping its owner entry), or `false` when `obj` is a
/// copy and another recorded owner still holds the texture.
///
/// # Safety
/// `m` must be null or a valid pointer to [`PnTexOwnMap`] serialized externally; `holds`, if
/// non-null, must safely inspect guest memory without faulting.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_own_release(
    m: *mut PnTexOwnMap,
    serial: u64,
    obj: usize,
    holds: PnTexHoldsFn,
) -> bool {
    if m.is_null() || serial == 0 {
        return true;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: caller serializes access to `m` and guarantees `holds` is fault-safe.
        unsafe { (&mut *m).release(serial, obj, holds) }
    }))
    .unwrap_or(true)
}

/// Fence required before retiring an image: covers both its last explicit use and any submission
/// that has begun recording (a parked queue can resume an older fence).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_retire_fence(last_use: u64, recorded: u64) -> u64 {
    last_use.max(recorded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C)]
    struct FakeObj {
        magic: u32,
        serial: u64,
    }

    const TEX_MAGIC: u32 = 0x0058_4554;

    unsafe extern "C" fn fake_holds(obj: usize, serial: u64) -> i32 {
        let o = unsafe { &*(obj as *const FakeObj) };
        i32::from(o.magic == TEX_MAGIC && o.serial == serial)
    }

    unsafe extern "C" fn always_dead(_obj: usize, _serial: u64) -> i32 {
        0
    }

    unsafe extern "C" fn always_live(_obj: usize, _serial: u64) -> i32 {
        1
    }

    #[test]
    fn null_and_zero_edge_cases() {
        unsafe {
            pn_tex_own_free(core::ptr::null_mut());
            pn_tex_own_set(core::ptr::null_mut(), 7, 0x1000);
            assert_eq!(pn_tex_own_get(core::ptr::null(), 7), 0);
            assert!(pn_tex_own_release(
                core::ptr::null_mut(),
                7,
                0x1000,
                Some(always_live)
            ));

            let m = pn_tex_own_new();
            assert!(!m.is_null());
            pn_tex_own_set(m, 0, 0x1000);
            pn_tex_own_set(m, 7, 0);
            assert_eq!(pn_tex_own_get(m, 0), 0);
            assert_eq!(pn_tex_own_get(m, 7), 0);
            assert!(pn_tex_own_release(m, 0, 0x1000, Some(always_live)));
            // Missing owner entry ends immediately.
            assert!(pn_tex_own_release(m, 42, 0x1000, Some(always_live)));
            pn_tex_own_free(m);
        }
    }

    #[test]
    fn copy_vs_owner_and_callback_outcomes() {
        let m = pn_tex_own_new();
        assert!(!m.is_null());
        unsafe {
            let mut orig = FakeObj {
                magic: TEX_MAGIC,
                serial: 7,
            };
            let orig_addr = &mut orig as *mut FakeObj as usize;
            let copy_addr = orig_addr + 64;

            // Live owner protects against copy release.
            pn_tex_own_set(m, 7, orig_addr);
            assert_eq!(pn_tex_own_get(m, 7), orig_addr);
            assert!(!pn_tex_own_release(m, 7, copy_addr, Some(fake_holds)));
            assert_eq!(pn_tex_own_get(m, 7), orig_addr);

            // Releasing copy with None callback does not treat owner as alive and removes entry.
            assert!(pn_tex_own_release(m, 7, copy_addr, None));
            assert_eq!(pn_tex_own_get(m, 7), 0);

            // Owner releasing itself ends the texture even if callback reports live.
            pn_tex_own_set(m, 8, orig_addr);
            assert!(pn_tex_own_release(m, 8, orig_addr, Some(always_live)));
            assert_eq!(pn_tex_own_get(m, 8), 0);
            // Subsequent copy release after owner is gone also returns true.
            assert!(pn_tex_own_release(m, 8, copy_addr, Some(always_live)));

            // Dead owner (callback returning 0) allows copy release to end the texture.
            let dead_orig = FakeObj {
                magic: 0,
                serial: 9,
            };
            let dead_addr = &dead_orig as *const FakeObj as usize;
            pn_tex_own_set(m, 9, dead_addr);
            assert!(pn_tex_own_release(m, 9, copy_addr, Some(fake_holds)));
            assert_eq!(pn_tex_own_get(m, 9), 0);

            pn_tex_own_set(m, 10, dead_addr);
            assert!(pn_tex_own_release(m, 10, copy_addr, Some(always_dead)));
            assert_eq!(pn_tex_own_get(m, 10), 0);

            pn_tex_own_free(m);
        }
    }

    #[test]
    fn many_owners_and_retire_fence() {
        let m = pn_tex_own_new();
        assert!(!m.is_null());
        unsafe {
            let mut objs: Vec<FakeObj> = (0..300u64)
                .map(|i| FakeObj {
                    magic: TEX_MAGIC,
                    serial: 1000 + i,
                })
                .collect();
            for obj in &objs {
                pn_tex_own_set(m, obj.serial, obj as *const FakeObj as usize);
            }
            for obj in &objs {
                let copy = (obj as *const FakeObj as usize).wrapping_add(16);
                assert!(!pn_tex_own_release(m, obj.serial, copy, Some(fake_holds)));
            }
            for obj in &mut objs {
                let addr = obj as *mut FakeObj as usize;
                assert!(pn_tex_own_release(m, obj.serial, addr, Some(fake_holds)));
                assert_eq!(pn_tex_own_get(m, obj.serial), 0);
            }
            pn_tex_own_free(m);
        }

        assert_eq!(pn_tex_retire_fence(0, 0), 0);
        assert_eq!(pn_tex_retire_fence(10, 4), 10);
        assert_eq!(pn_tex_retire_fence(4, 10), 10);
        assert_eq!(pn_tex_retire_fence(7, 7), 7);
        assert_eq!(pn_tex_retire_fence(u64::MAX, 1), u64::MAX);
    }
}
