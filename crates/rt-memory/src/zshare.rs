// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Zero-shared image memory bookkeeping (`imgmem_plan/allocator.rs`, `vka_tex.c`).
//!
//! Large never-written GPU-content images with identical create info share a single zeroed
//! `VkDeviceMemory` allocation bound at offset 0. Each table entry tracks the key, backing handle,
//! allocation byte size, and reference count; the entry is removed when its last image unrefs it.

/// Maximum key length in bytes for zero-shared image deduplication.
pub const PN_MEM_ZSHARE_KEY_MAX: usize = 128;

/// Default upper limit (32 MiB) for depth/stencil zero-sharing and non-Turnip color images.
pub const PN_MEM_ZSHARE_CAP: u64 = 32 * 1024 * 1024;

struct ZShareEnt {
    key: [u8; PN_MEM_ZSHARE_KEY_MAX],
    klen: u32,
    handle: u64,
    size: u64,
    refs: i32,
}

/// Opaque zero-shared image memory table.
#[derive(Default)]
pub struct PnMemZShare {
    entries: Vec<ZShareEnt>,
    made: u64,
    owned: u64,
}

impl PnMemZShare {
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            made: 0,
            owned: 0,
        }
    }

    pub fn ref_key(&mut self, key: &[u8], out_handle: Option<&mut u64>) -> i32 {
        let Some(idx) = self
            .entries
            .iter()
            .position(|e| e.klen as usize == key.len() && &e.key[..key.len()] == key)
        else {
            return -1;
        };
        let Ok(ret) = i32::try_from(idx) else {
            return -1;
        };
        let Some(next) = self.entries[idx].refs.checked_add(1) else {
            return -1;
        };
        self.entries[idx].refs = next;
        if let Some(out) = out_handle {
            *out = self.entries[idx].handle;
        }
        ret
    }

    pub fn add(&mut self, key: &[u8], handle: u64, size: u64) -> i32 {
        if key.len() > PN_MEM_ZSHARE_KEY_MAX || handle == 0 {
            return -1;
        }
        let Ok(idx) = i32::try_from(self.entries.len()) else {
            return -1;
        };
        let mut buf = [0u8; PN_MEM_ZSHARE_KEY_MAX];
        buf[..key.len()].copy_from_slice(key);
        self.entries.push(ZShareEnt {
            key: buf,
            klen: key.len() as u32,
            handle,
            size,
            refs: 1,
        });
        self.made = self.made.saturating_add(1);
        idx
    }

    pub fn unref(&mut self, handle: u64) -> i32 {
        let Some(idx) = self.entries.iter().position(|e| e.handle == handle) else {
            return -1;
        };
        self.entries[idx].refs -= 1;
        if self.entries[idx].refs > 0 {
            0
        } else {
            self.entries.swap_remove(idx);
            1
        }
    }

    pub fn note_own(&mut self) {
        self.owned = self.owned.saturating_add(1);
    }

    pub fn stats(&self) -> (u64, u64, u64, u64, u64, u64) {
        let mut images = 0u64;
        let mut bytes = 0u64;
        let mut saved = 0u64;
        for e in &self.entries {
            let r = e.refs.max(0) as u64;
            images = images.saturating_add(r);
            bytes = bytes.saturating_add(e.size);
            saved = saved.saturating_add(r.saturating_sub(1).saturating_mul(e.size));
        }
        (
            images,
            self.entries.len() as u64,
            bytes,
            saved,
            self.made,
            self.owned,
        )
    }
}

/// Returns the maximum image size eligible for zero-sharing (`0` means no upper limit).
///
/// Depth/stencil images always keep [`PN_MEM_ZSHARE_CAP`]. For color images, a non-negative
/// `env_mb` overrides the cap in MiB (`0` disables the cap); otherwise `big_color_ok` removes the
/// cap when true and keeps [`PN_MEM_ZSHARE_CAP`] when false.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_zshare_max(depth: bool, big_color_ok: bool, env_mb: i64) -> u64 {
    if depth {
        PN_MEM_ZSHARE_CAP
    } else if env_mb >= 0 {
        (env_mb as u64).saturating_mul(1u64 << 20)
    } else if big_color_ok {
        0
    } else {
        PN_MEM_ZSHARE_CAP
    }
}

/// Returns whether an image with these properties is a candidate for zero-shared memory.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_zshare_candidate(
    storage_bytes: u64,
    min_bytes: u64,
    max_bytes: u64,
    res: bool,
    samples: u32,
    is3d: bool,
    compressed: bool,
    linear_or_display: bool,
) -> bool {
    min_bytes != 0
        && storage_bytes >= min_bytes
        && (max_bytes == 0 || storage_bytes <= max_bytes)
        && !res
        && samples <= 1
        && !is3d
        && !compressed
        && !linear_or_display
}

/// Allocates a new zero-shared image memory table.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_zshare_new() -> *mut PnMemZShare {
    Box::into_raw(Box::new(PnMemZShare::new()))
}

/// Frees a table returned by [`pn_mem_zshare_new`]. Null-safe.
///
/// # Safety
/// `t` must be null or a unique pointer previously returned by [`pn_mem_zshare_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_zshare_free(t: *mut PnMemZShare) {
    if !t.is_null() {
        // SAFETY: caller transfers unique ownership of a Box allocated by pn_mem_zshare_new.
        unsafe { drop(Box::from_raw(t)) };
    }
}

/// Looks up `key[..klen]`, increments its reference count, writes the handle to `out_handle` if
/// non-null, and returns the entry index, or `-1` if absent or invalid.
///
/// # Safety
/// `t` and `out_handle` must be null or valid pointers; `key` must be valid for `klen` bytes when
/// `klen > 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_zshare_ref(
    t: *mut PnMemZShare,
    key: *const u8,
    klen: u32,
    out_handle: *mut u64,
) -> i32 {
    // SAFETY: caller passes null or valid pointers.
    let Some(tab) = (unsafe { t.as_mut() }) else {
        return -1;
    };
    if klen as usize > PN_MEM_ZSHARE_KEY_MAX || (klen > 0 && key.is_null()) {
        return -1;
    }
    let slice = if klen == 0 {
        &[][..]
    } else {
        // SAFETY: key is non-null and caller promises klen readable bytes.
        unsafe { core::slice::from_raw_parts(key, klen as usize) }
    };
    // SAFETY: out_handle is null or a valid writable pointer.
    tab.ref_key(slice, unsafe { out_handle.as_mut() })
}

/// Inserts a new allocation `handle` of `size` bytes under `key[..klen]` with `refs = 1`.
/// Returns the entry index, or `-1` on invalid arguments or null pointer.
///
/// # Safety
/// `t` must be null or a valid exclusive pointer; `key` must be valid for `klen` bytes when
/// `klen > 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_zshare_add(
    t: *mut PnMemZShare,
    key: *const u8,
    klen: u32,
    handle: u64,
    size: u64,
) -> i32 {
    // SAFETY: caller passes null or a valid exclusive reference.
    let Some(tab) = (unsafe { t.as_mut() }) else {
        return -1;
    };
    if klen as usize > PN_MEM_ZSHARE_KEY_MAX || handle == 0 || (klen > 0 && key.is_null()) {
        return -1;
    }
    let slice = if klen == 0 {
        &[][..]
    } else {
        // SAFETY: key is non-null and caller promises klen readable bytes.
        unsafe { core::slice::from_raw_parts(key, klen as usize) }
    };
    tab.add(slice, handle, size)
}

/// Drops one reference to `handle`: returns `1` when the last image freed and removed the entry,
/// `0` when references remain, or `-1` if `t` is null or `handle` was not found.
///
/// # Safety
/// `t` must be null or a valid exclusive pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_zshare_unref(t: *mut PnMemZShare, handle: u64) -> i32 {
    // SAFETY: caller passes null or a valid exclusive reference.
    let Some(tab) = (unsafe { t.as_mut() }) else {
        return -1;
    };
    tab.unref(handle)
}

/// Counts one image that left its shared entry for memory of its own. Null-safe.
///
/// # Safety
/// `t` must be null or a valid exclusive pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_zshare_note_own(t: *mut PnMemZShare) {
    // SAFETY: caller passes null or a valid exclusive reference.
    if let Some(tab) = unsafe { t.as_mut() } {
        tab.note_own();
    }
}

/// Writes current table statistics into each non-null output pointer.
///
/// # Safety
/// All pointers must be null or valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_zshare_stats(
    t: *const PnMemZShare,
    images: *mut u64,
    allocs: *mut u64,
    bytes: *mut u64,
    saved: *mut u64,
    made: *mut u64,
    owned: *mut u64,
) {
    // SAFETY: caller passes null or valid pointers.
    let (im, al, by, sv, md, ow) = unsafe { t.as_ref() }.map_or((0, 0, 0, 0, 0, 0), |x| x.stats());
    if let Some(o) = unsafe { images.as_mut() } {
        *o = im;
    }
    if let Some(o) = unsafe { allocs.as_mut() } {
        *o = al;
    }
    if let Some(o) = unsafe { bytes.as_mut() } {
        *o = by;
    }
    if let Some(o) = unsafe { saved.as_mut() } {
        *o = sv;
    }
    if let Some(o) = unsafe { made.as_mut() } {
        *o = md;
    }
    if let Some(o) = unsafe { owned.as_mut() } {
        *o = ow;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    #[test]
    fn zshare_max_and_candidate_policy() {
        assert_eq!(pn_mem_zshare_max(false, true, -1), 0);
        assert_eq!(pn_mem_zshare_max(false, false, -1), PN_MEM_ZSHARE_CAP);
        assert_eq!(pn_mem_zshare_max(true, true, -1), PN_MEM_ZSHARE_CAP);
        assert_eq!(pn_mem_zshare_max(false, false, 0), 0);
        assert_eq!(pn_mem_zshare_max(false, true, 64), 64 * MIB);
        assert_eq!(pn_mem_zshare_max(true, true, 0), PN_MEM_ZSHARE_CAP);
        assert_eq!(pn_mem_zshare_max(false, false, i64::MAX), u64::MAX);

        assert!(pn_mem_zshare_candidate(
            341 * MIB,
            4 * MIB,
            0,
            false,
            1,
            false,
            false,
            false
        ));
        assert!(!pn_mem_zshare_candidate(
            341 * MIB,
            4 * MIB,
            pn_mem_zshare_max(false, false, -1),
            false,
            1,
            false,
            false,
            false
        ));
        assert!(!pn_mem_zshare_candidate(
            341 * MIB,
            4 * MIB,
            PN_MEM_ZSHARE_CAP,
            false,
            1,
            false,
            false,
            false
        ));
        assert!(pn_mem_zshare_candidate(
            32 * MIB,
            4 * MIB,
            PN_MEM_ZSHARE_CAP,
            false,
            1,
            false,
            false,
            false
        ));
        assert!(!pn_mem_zshare_candidate(
            32 * MIB + 1,
            4 * MIB,
            PN_MEM_ZSHARE_CAP,
            false,
            1,
            false,
            false,
            false
        ));
        assert!(!pn_mem_zshare_candidate(
            3 * MIB,
            4 * MIB,
            0,
            false,
            1,
            false,
            false,
            false
        ));
        assert!(!pn_mem_zshare_candidate(
            16 * MIB,
            4 * MIB,
            0,
            true,
            1,
            false,
            false,
            false
        ));
        assert!(!pn_mem_zshare_candidate(
            16 * MIB,
            4 * MIB,
            0,
            false,
            4,
            false,
            false,
            false
        ));
        assert!(!pn_mem_zshare_candidate(
            16 * MIB,
            4 * MIB,
            0,
            false,
            1,
            true,
            false,
            false
        ));
        assert!(!pn_mem_zshare_candidate(
            16 * MIB,
            4 * MIB,
            0,
            false,
            1,
            false,
            true,
            false
        ));
        assert!(!pn_mem_zshare_candidate(
            16 * MIB,
            4 * MIB,
            0,
            false,
            1,
            false,
            false,
            true
        ));
        assert!(!pn_mem_zshare_candidate(
            16 * MIB,
            0,
            0,
            false,
            1,
            false,
            false,
            false
        ));
    }

    #[test]
    fn zshare_null_and_invalid_inputs() {
        unsafe {
            pn_mem_zshare_free(core::ptr::null_mut());
            pn_mem_zshare_note_own(core::ptr::null_mut());
            assert_eq!(
                pn_mem_zshare_ref(
                    core::ptr::null_mut(),
                    core::ptr::null(),
                    0,
                    core::ptr::null_mut()
                ),
                -1
            );
            assert_eq!(
                pn_mem_zshare_add(core::ptr::null_mut(), core::ptr::null(), 0, 1, 16),
                -1
            );
            assert_eq!(pn_mem_zshare_unref(core::ptr::null_mut(), 1), -1);
            let mut im = 99;
            pn_mem_zshare_stats(
                core::ptr::null(),
                &mut im,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
            );
            assert_eq!(im, 0);

            let t = pn_mem_zshare_new();
            let big = [0u8; PN_MEM_ZSHARE_KEY_MAX + 1];
            assert_eq!(
                pn_mem_zshare_add(t, big.as_ptr(), big.len() as u32, 1, 1),
                -1
            );
            assert_eq!(
                pn_mem_zshare_ref(t, big.as_ptr(), big.len() as u32, core::ptr::null_mut()),
                -1
            );
            assert_eq!(pn_mem_zshare_add(t, core::ptr::null(), 1, 1, 1), -1);
            assert_eq!(
                pn_mem_zshare_ref(t, core::ptr::null(), 1, core::ptr::null_mut()),
                -1
            );
            assert_eq!(pn_mem_zshare_add(t, b"k".as_ptr(), 1, 0, 16), -1);
            assert_eq!(pn_mem_zshare_unref(t, 42), -1);
            pn_mem_zshare_free(t);
        }
    }

    #[test]
    fn zshare_ref_unref_swap_remove_and_stats() {
        unsafe {
            let t = pn_mem_zshare_new();
            let k1 = b"r8-16384x16384";
            let k2 = b"rg16-8192x8192";
            let k3 = b"r8-16384x16384-m5";

            assert_eq!(
                pn_mem_zshare_add(t, k1.as_ptr(), k1.len() as u32, 100, 341 * MIB),
                0
            );
            let mut h = 0u64;
            for _ in 0..3 {
                assert_eq!(
                    pn_mem_zshare_ref(t, k1.as_ptr(), k1.len() as u32, &mut h),
                    0
                );
                assert_eq!(h, 100);
            }
            assert_eq!(
                pn_mem_zshare_add(t, k2.as_ptr(), k2.len() as u32, 101, 128 * MIB),
                1
            );
            assert_eq!(
                pn_mem_zshare_add(t, k3.as_ptr(), k3.len() as u32, 102, 340 * MIB),
                2
            );

            let (mut im, mut al, mut by, mut sv, mut md, mut ow) = (0, 0, 0, 0, 0, 0);
            pn_mem_zshare_stats(t, &mut im, &mut al, &mut by, &mut sv, &mut md, &mut ow);
            assert_eq!(
                (im, al, by, sv, md, ow),
                (6, 3, 809 * MIB, 3 * 341 * MIB, 3, 0)
            );

            assert_eq!(pn_mem_zshare_unref(t, 100), 0);
            assert_eq!(pn_mem_zshare_unref(t, 100), 0);
            assert_eq!(pn_mem_zshare_unref(t, 100), 0);
            pn_mem_zshare_note_own(t);
            pn_mem_zshare_note_own(t);
            // Removing index 0 swaps index 2 (k3/102) into slot 0.
            assert_eq!(pn_mem_zshare_unref(t, 100), 1);
            assert_eq!(pn_mem_zshare_unref(t, 100), -1);
            assert_eq!(
                pn_mem_zshare_ref(t, k1.as_ptr(), k1.len() as u32, &mut h),
                -1
            );
            assert_eq!(
                pn_mem_zshare_ref(t, k3.as_ptr(), k3.len() as u32, &mut h),
                0
            );
            assert_eq!(h, 102);
            assert_eq!(pn_mem_zshare_unref(t, 102), 0);

            assert_eq!(
                pn_mem_zshare_add(t, k1.as_ptr(), k1.len() as u32, 103, 341 * MIB),
                2
            );
            pn_mem_zshare_stats(t, &mut im, &mut al, &mut by, &mut sv, &mut md, &mut ow);
            assert_eq!((im, al, by, sv, md, ow), (3, 3, 809 * MIB, 0, 4, 2));

            // Grow table beyond initial capacity.
            for i in 0..1000u32 {
                let k = i.to_le_bytes();
                assert!(
                    pn_mem_zshare_add(t, k.as_ptr(), k.len() as u32, 1000 + u64::from(i), 4 * MIB)
                        >= 0
                );
            }
            pn_mem_zshare_stats(
                t,
                &mut im,
                &mut al,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
            );
            assert_eq!((im, al), (1003, 1003));
            pn_mem_zshare_free(t);
        }
    }
}
