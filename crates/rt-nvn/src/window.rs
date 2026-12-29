// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NVN2 window acquire-timeout state (`nvnWindow{Builder,}{Set,Get}AcquireTimeout`) and shared
//! defaults/init helpers for `engine/gfx/nvn/nvn_present.c`.

use crate::record::{PnNvnImpl, implementations};
use rt_ir::objects::PnNvnTexture;
pub use rt_ir::objects::{PnNvnWindow, PnNvnWindowBuilder};

/// Default acquire timeout: wait indefinitely (`NVN_WAIT_TIMEOUT_MAXIMUM` / `-1`).
const DEFAULT_ACQUIRE_TIMEOUT: i64 = -1;

/// Resets `b` to NVN defaults while preserving `b.dev`.
///
/// # Safety
/// `b` must be null or a valid, writable `PnNvnWindowBuilder`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_window_builder_defaults(b: *mut PnNvnWindowBuilder) {
    if b.is_null() {
        return;
    }
    // SAFETY: caller guarantees `b` is valid and writable when non-null.
    unsafe {
        let dev = (*b).dev;
        b.write_bytes(0, 1);
        (*b).dev = dev;
        (*b).interval = 1;
        (*b).acquire_timeout = DEFAULT_ACQUIRE_TIMEOUT;
    }
}

/// Set the swap chain. Return false if the game requested more or fewer slots
/// than the builder holds, so the host can log the original count.
///
/// # Safety
/// The builder is writable and the texture array holds the requested pointers
/// up to the four entries the builder accepts. A zero count needs no array.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_window_textures(
    builder: &mut PnNvnWindowBuilder,
    count: i32,
    textures: *const *mut PnNvnTexture,
) -> bool {
    let n = count.clamp(0, builder.tex.len() as i32);
    builder.ntex = n as i16;
    for (i, slot) in builder.tex[..n as usize].iter_mut().enumerate() {
        // SAFETY: i is one of the caller's slots.
        *slot = unsafe { textures.add(i).read() };
    }
    n == count
}

/// Start a window with the builder's swap chain, active count, timeout and
/// native handle. The device origin is sampled only once, at initialization.
///
/// # Safety
/// Non-null arguments point to writable window storage and a readable builder.
/// The builder and window must not overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_window_init(
    window: *mut PnNvnWindow,
    builder: *const PnNvnWindowBuilder,
    lower_left: bool,
    force_interval_one: bool,
) {
    if window.is_null() || builder.is_null() {
        return;
    }
    // SAFETY: the caller supplies disjoint objects. Zero the padding and
    // all pacing, fence and acquisition state even on a reused window.
    unsafe {
        window.write_bytes(0, 1);
        let w = &mut *window;
        let b = &*builder;
        w.magic = u32::from_le_bytes(*b"WIND");
        w.native = b.native;
        w.ntex = i32::from(b.ntex);
        w.tex = b.tex;
        w.interval = if force_interval_one { 1 } else { b.interval };
        w.origin_ll = i32::from(lower_left);
        w.nactive = i32::from(b.nactive);
        w.acquire_timeout = b.acquire_timeout;
    }
}

/// Sets `acquire_timeout` on a window builder. Null-safe.
///
/// # Safety
/// `b` must be null or a valid, writable `PnNvnWindowBuilder`.
#[unsafe(no_mangle)]
#[allow(non_snake_case)]
pub unsafe extern "C" fn h_nvnWindowBuilderSetAcquireTimeout(
    b: *mut PnNvnWindowBuilder,
    timeout: i64,
) {
    if b.is_null() {
        return;
    }
    // SAFETY: caller guarantees `b` is valid and writable when non-null.
    unsafe {
        (*b).acquire_timeout = timeout;
    }
}

/// Returns `acquire_timeout` from a window builder, or `0` if `b` is null.
///
/// # Safety
/// `b` must be null or a valid, readable `PnNvnWindowBuilder`.
#[unsafe(no_mangle)]
#[allow(non_snake_case)]
pub unsafe extern "C" fn h_nvnWindowBuilderGetAcquireTimeout(b: *const PnNvnWindowBuilder) -> i64 {
    if b.is_null() {
        return 0;
    }
    // SAFETY: caller guarantees `b` is valid and readable when non-null.
    unsafe { (*b).acquire_timeout }
}

/// Sets `acquire_timeout` on a window. Null-safe.
///
/// # Safety
/// `w` must be null or a valid, writable `PnNvnWindow`.
#[unsafe(no_mangle)]
#[allow(non_snake_case)]
pub unsafe extern "C" fn h_nvnWindowSetAcquireTimeout(w: *mut PnNvnWindow, timeout: i64) {
    if w.is_null() {
        return;
    }
    // SAFETY: caller guarantees `w` is valid and writable when non-null.
    unsafe {
        (*w).acquire_timeout = timeout;
    }
}

/// Returns `acquire_timeout` from a window, or `0` if `w` is null.
///
/// # Safety
/// `w` must be null or a valid, readable `PnNvnWindow`.
#[unsafe(no_mangle)]
#[allow(non_snake_case)]
pub unsafe extern "C" fn h_nvnWindowGetAcquireTimeout(w: *const PnNvnWindow) -> i64 {
    if w.is_null() {
        return 0;
    }
    // SAFETY: caller guarantees `w` is valid and readable when non-null.
    unsafe { (*w).acquire_timeout }
}

/// Store exactly the requested crop. The host logs changes, including a reset.
///
/// # Safety
/// A non-null window must be valid for exclusive access.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_window_set_crop(
    w: *mut PnNvnWindow,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> bool {
    // SAFETY: the caller guarantees exclusive access for a non-null window.
    let Some(w) = (unsafe { w.as_mut() }) else {
        return false;
    };
    let crop = [x, y, width, height];
    let changed = w.crop != crop;
    w.crop = crop;
    changed
}

// Bayonetta 3 reads the crop back. Before SetCrop, or after a reset,
// it sees the first swap-chain texture's extent, independent of the VI layer.
/// Read the crop, leaving the output untouched if either pointer is null.
///
/// # Safety
/// A non-null window and its active texture must be readable. A non-null
/// output must be writable for one rectangle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_window_get_crop(w: *const PnNvnWindow, out: *mut [i32; 4]) {
    if w.is_null() || out.is_null() {
        return;
    }
    // SAFETY: the caller guarantees the non-null window is readable.
    let w = unsafe { &*w };
    let crop = if w.crop[2] > 0 && w.crop[3] > 0 {
        w.crop
    } else if w.ntex != 0 && !w.tex[0].is_null() {
        // SAFETY: an active swap-chain texture lives as long as its window.
        let d = unsafe { &(*w.tex[0]).d };
        [0, 0, d.width as i32, d.height as i32]
    } else {
        [0; 4]
    };
    // SAFETY: the caller guarantees writable storage for the non-null output.
    unsafe { out.write(crop) };
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnWindowGetCrop" => pn_nvn_window_get_crop,
    c"nvnWindowBuilderSetAcquireTimeout" => h_nvnWindowBuilderSetAcquireTimeout,
    c"nvnWindowBuilderGetAcquireTimeout" => h_nvnWindowBuilderGetAcquireTimeout,
    c"nvnWindowSetAcquireTimeout" => h_nvnWindowSetAcquireTimeout,
    c"nvnWindowGetAcquireTimeout" => h_nvnWindowGetAcquireTimeout,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    #[test]
    fn crop_ignores_null_pointers() {
        let mut out = [-1; 4];
        // SAFETY: null arguments are allowed and the window is plain C data.
        unsafe {
            let w: PnNvnWindow = std::mem::zeroed();
            assert!(!pn_nvn_window_set_crop(null_mut(), 1, 2, 3, 4));
            pn_nvn_window_get_crop(null(), &mut out);
            assert_eq!(out, [-1; 4]);
            pn_nvn_window_get_crop(&w, null_mut());
        }
    }

    #[test]
    fn crop_readback_uses_first_image_until_a_positive_crop() {
        // SAFETY: the window and texture contain only pointers and numbers.
        let (mut w, mut tex): (PnNvnWindow, rt_ir::objects::PnNvnTexture) =
            unsafe { std::mem::zeroed() };
        let mut out = [-1; 4];
        w.ntex = 1;
        // SAFETY: out is writable, and the texture lives through each call.
        unsafe {
            pn_nvn_window_get_crop(&w, &mut out);
            assert_eq!(out, [0; 4]);
            tex.d.width = 1920;
            tex.d.height = 1080;
            w.tex[0] = &mut tex;
            pn_nvn_window_get_crop(&w, &mut out);
            assert_eq!(out, [0, 0, 1920, 1080]);
            assert!(pn_nvn_window_set_crop(&mut w, 1, 2, 1280, 720));
            assert!(!pn_nvn_window_set_crop(&mut w, 1, 2, 1280, 720));
            pn_nvn_window_get_crop(&w, &mut out);
            assert_eq!(out, [1, 2, 1280, 720]);
            assert!(pn_nvn_window_set_crop(&mut w, 1, 2, 0, 720));
            pn_nvn_window_get_crop(&w, &mut out);
            assert_eq!(out, [0, 0, 1920, 1080]);
            w.ntex = 0;
            pn_nvn_window_get_crop(&w, &mut out);
            assert_eq!(out, [0; 4]);
        }
    }

    #[test]
    fn window_snapshots_chain_and_resets_reused_slots() {
        // SAFETY: all-zero pointer and integer fields are valid.
        let mut b: PnNvnWindowBuilder = unsafe { std::mem::zeroed() };
        // SAFETY: same for the window.
        let mut w: PnNvnWindow = unsafe { std::mem::zeroed() };
        let chain = [null_mut(), std::ptr::dangling_mut(), null_mut(), null_mut()];
        w.ticket = [8; 4];
        w.crop = [3; 4];
        w.presents = 51;
        b.native = std::ptr::dangling_mut::<u8>().cast();
        b.interval = 3;
        // SAFETY: four entries, including a missing first image. The
        // texture pointers are copied and never dereferenced.
        unsafe {
            assert!(!pn_nvn_window_textures(&mut b, 5, chain.as_ptr()));
            assert_eq!(b.ntex, 4);
            assert!(pn_nvn_window_textures(&mut b, 2, chain.as_ptr()));
            pn_nvn_window_init(&mut w, &b, true, false);
            assert_eq!(w.magic.to_le_bytes(), *b"WIND");
            assert_eq!((w.ntex, w.interval, w.origin_ll), (2, 3, 1));
            assert_eq!(w.native, b.native);
            assert_eq!(w.tex, chain);
            assert_eq!((w.ticket, w.crop, w.presents), ([0; 4], [0; 4], 0));
            assert!(!pn_nvn_window_textures(&mut b, -1, null()));
            assert_eq!(b.ntex, 0);
            assert_eq!(w.ntex, 2);
            pn_nvn_window_init(&mut w, &b, false, true);
            assert_eq!((w.ntex, w.interval, w.origin_ll), (0, 1, 0));
        }
    }

    #[test]
    fn builder_defaults_and_preserves_device() {
        // SAFETY: plain C structs are valid when zeroed.
        let mut b: PnNvnWindowBuilder = unsafe { std::mem::zeroed() };
        let dev = 0x1234usize as *mut c_void;
        b.dev = dev;
        b.interval = 3;
        b.ntex = 4;
        b.nactive = 2;
        b.acquire_timeout = 99;
        // SAFETY: valid mutable pointer.
        unsafe { pn_nvn_window_builder_defaults(&mut b) };
        assert_eq!(b.dev, dev);
        assert_eq!(b.interval, 1);
        assert_eq!(b.ntex, 0);
        assert_eq!(b.nactive, 0);
        assert_eq!(b.acquire_timeout, DEFAULT_ACQUIRE_TIMEOUT);
        assert_eq!(b.acquire_timeout, -1);
    }

    #[test]
    fn builder_set_get_and_copy_on_init() {
        // SAFETY: plain C structs are valid when zeroed.
        let mut b: PnNvnWindowBuilder = unsafe { std::mem::zeroed() };
        let mut w: PnNvnWindow = unsafe { std::mem::zeroed() };
        // SAFETY: valid pointers.
        unsafe {
            pn_nvn_window_builder_defaults(&mut b);
            assert_eq!(h_nvnWindowBuilderGetAcquireTimeout(&b), -1);
            b.nactive = 3;
            h_nvnWindowBuilderSetAcquireTimeout(&mut b, 16_666_667);
            assert_eq!(h_nvnWindowBuilderGetAcquireTimeout(&b), 16_666_667);

            pn_nvn_window_init(&mut w, &b, true, false);
            assert_eq!(w.nactive, 3);
            assert_eq!(h_nvnWindowGetAcquireTimeout(&w), 16_666_667);

            h_nvnWindowSetAcquireTimeout(&mut w, 0);
            assert_eq!(h_nvnWindowGetAcquireTimeout(&w), 0);
            h_nvnWindowSetAcquireTimeout(&mut w, -1);
            assert_eq!(h_nvnWindowGetAcquireTimeout(&w), -1);
            // Builder stays untouched.
            assert_eq!(h_nvnWindowBuilderGetAcquireTimeout(&b), 16_666_667);
        }
    }

    #[test]
    fn null_pointers_are_safe() {
        // SAFETY: explicitly exercising null guards.
        unsafe {
            pn_nvn_window_builder_defaults(null_mut());
            pn_nvn_window_init(null_mut(), null(), true, false);
            h_nvnWindowBuilderSetAcquireTimeout(null_mut(), 123);
            assert_eq!(h_nvnWindowBuilderGetAcquireTimeout(null()), 0);
            h_nvnWindowSetAcquireTimeout(null_mut(), 456);
            assert_eq!(h_nvnWindowGetAcquireTimeout(null()), 0);
        }
    }

    #[test]
    fn null_partial_init() {
        // SAFETY: plain C structs are valid when zeroed.
        let mut b: PnNvnWindowBuilder = unsafe { std::mem::zeroed() };
        let mut w: PnNvnWindow = unsafe { std::mem::zeroed() };
        b.nactive = 2;
        b.acquire_timeout = 42;
        w.nactive = 7;
        w.acquire_timeout = 99;
        // SAFETY: explicitly exercising partial null guards.
        unsafe {
            pn_nvn_window_init(&mut w, null(), true, false);
            pn_nvn_window_init(null_mut(), &b, true, false);
        }
        assert_eq!(w.nactive, 7);
        assert_eq!(w.acquire_timeout, 99);
    }
}
