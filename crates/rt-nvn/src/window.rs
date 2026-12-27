// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NVN2 window acquire-timeout state (`nvnWindow{Builder,}{Set,Get}AcquireTimeout`) and shared
//! defaults/init helpers for `engine/gfx/nvn/nvn_present.c`.

use crate::record::{PnNvnImpl, implementations};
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

/// Copies `nactive` and `acquire_timeout` from builder `s` into initialized window `o`.
///
/// # Safety
/// `o` and `s` must be null or valid pointers to their respective structs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_window_init_meta(
    o: *mut PnNvnWindow,
    s: *const PnNvnWindowBuilder,
) {
    if o.is_null() || s.is_null() {
        return;
    }
    // SAFETY: caller guarantees both pointers are valid when non-null.
    unsafe {
        (*o).nactive = i32::from((*s).nactive);
        (*o).acquire_timeout = (*s).acquire_timeout;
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

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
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

            pn_nvn_window_init_meta(&mut w, &b);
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
            pn_nvn_window_init_meta(null_mut(), null());
            h_nvnWindowBuilderSetAcquireTimeout(null_mut(), 123);
            assert_eq!(h_nvnWindowBuilderGetAcquireTimeout(null()), 0);
            h_nvnWindowSetAcquireTimeout(null_mut(), 456);
            assert_eq!(h_nvnWindowGetAcquireTimeout(null()), 0);
        }
    }

    #[test]
    fn null_partial_init_meta() {
        // SAFETY: plain C structs are valid when zeroed.
        let mut b: PnNvnWindowBuilder = unsafe { std::mem::zeroed() };
        let mut w: PnNvnWindow = unsafe { std::mem::zeroed() };
        b.nactive = 2;
        b.acquire_timeout = 42;
        w.nactive = 7;
        w.acquire_timeout = 99;
        // SAFETY: explicitly exercising partial null guards.
        unsafe {
            pn_nvn_window_init_meta(&mut w, null());
            pn_nvn_window_init_meta(null_mut(), &b);
        }
        assert_eq!(w.nactive, 7);
        assert_eq!(w.acquire_timeout, 99);
    }
}
