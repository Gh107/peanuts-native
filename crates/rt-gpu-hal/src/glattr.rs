// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! EGL attribute and wide-call classification helpers for the Android GL layer
//! (`engine/gfx/vk_android/vka_gl.c`).
//!
//! NVIDIA's driver accepts the desktop OpenGL API with ES shaders; the system's
//! EGL driver expects OpenGL ES. This module rewrites `eglBindAPI`,
//! `eglChooseConfig`, and `eglCreateContext` inputs accordingly and classifies
//! OpenGL ES 3.2 / extension entry points that take more than two stack-passed
//! arguments on AAPCS64.

use core::ffi::{CStr, c_char};

/// `EGL_NONE`.
pub const PN_GLATTR_NONE: i32 = 0x3038;
/// `EGL_RENDERABLE_TYPE`.
pub const PN_GLATTR_RENDERABLE_TYPE: i32 = 0x3040;
/// `EGL_CONFORMANT`.
pub const PN_GLATTR_CONFORMANT: i32 = 0x3042;
/// `EGL_OPENGL_BIT`.
pub const PN_GLATTR_OPENGL_BIT: i32 = 0x0008;
/// `EGL_OPENGL_ES3_BIT`.
pub const PN_GLATTR_OPENGL_ES3_BIT: i32 = 0x0040;
/// `EGL_OPENGL_API`.
pub const PN_GLATTR_OPENGL_API: u32 = 0x30A2;
/// `EGL_OPENGL_ES_API`.
pub const PN_GLATTR_OPENGL_ES_API: u32 = 0x30A0;
/// `EGL_CONTEXT_FLAGS_KHR`.
pub const PN_GLATTR_CONTEXT_FLAGS: i32 = 0x30FC;
/// `EGL_CONTEXT_OPENGL_PROFILE_MASK`.
pub const PN_GLATTR_CONTEXT_PROFILE_MASK: i32 = 0x30FD;
/// `EGL_CONTEXT_OPENGL_FORWARD_COMPATIBLE_BIT_KHR`.
pub const PN_GLATTR_FORWARD_COMPATIBLE_BIT: i32 = 0x0002;

/// Number of entries in [`WIDE_WRAPPED`].
pub const PN_GLATTR_WIDE_WRAPPED_COUNT: usize = 7;
/// Number of entries in [`WIDE_REFUSED`].
pub const PN_GLATTR_WIDE_REFUSED_COUNT: usize = 6;

/// OpenGL ES 3.2 and extension functions with more than two stack-passed
/// arguments (AAPCS64) that have dedicated `WIDE` wrappers in `vka_gl.c`.
pub const WIDE_WRAPPED: &[&str] = &[
    "glTexSubImage3D",
    "glTexSubImage3DOES",
    "glCompressedTexSubImage3D",
    "glCompressedTexSubImage3DOES",
    "glCopyImageSubData",
    "glCopyImageSubDataEXT",
    "glCopyImageSubDataOES",
];

/// OpenGL ES 3.2 and extension functions with more than two stack-passed
/// arguments that are refused by `eglGetProcAddress` (null pointer and log).
/// `glCopyImageSubDataNV`, `glTexSubImage3DNV`, and `glCompressedTexSubImage3DNV`
/// follow the Khronos registry prototypes (absent from NDK headers).
pub const WIDE_REFUSED: &[&str] = &[
    "glCopyImageSubDataNV",
    "glTexSubImage3DNV",
    "glCompressedTexSubImage3DNV",
    "glExtGetTexSubImageQCOM",
    "glClearTexSubImageEXT",
    "glGetPerfCounterInfoINTEL",
];

const _: () = assert!(PN_GLATTR_WIDE_WRAPPED_COUNT == WIDE_WRAPPED.len());
const _: () = assert!(PN_GLATTR_WIDE_REFUSED_COUNT == WIDE_REFUSED.len());

/// Return `true` when `name` matches any entry in `list`.
pub fn name_in(list: &[&str], name: &str) -> bool {
    list.contains(&name)
}

/// Return `true` when `name` has a dedicated wide-argument wrapper in `vka_gl.c`.
pub fn wide_is_wrapped(name: &str) -> bool {
    name_in(WIDE_WRAPPED, name)
}

/// Return `true` when `name` is a wide-argument GL call refused by `vka_gl.c`.
pub fn wide_is_refused(name: &str) -> bool {
    name_in(WIDE_REFUSED, name)
}

/// Map `EGL_OPENGL_API` to `EGL_OPENGL_ES_API`; pass every other API value through.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_glattr_api(api: u32) -> u32 {
    if api == PN_GLATTR_OPENGL_API {
        PN_GLATTR_OPENGL_ES_API
    } else {
        api
    }
}

/// Copy EGL config attributes from `in_attrs` (null: none) into `out_attrs`
/// (`cap` ints, at least 1), replacing `EGL_OPENGL_BIT` with `EGL_OPENGL_ES3_BIT`
/// in `EGL_RENDERABLE_TYPE` and `EGL_CONFORMANT`. Pairs that do not fit are
/// omitted. Always terminates `out_attrs` with `PN_GLATTR_NONE` when non-null
/// and `cap > 0`, and returns the number of pairs written.
///
/// # Safety
/// When non-null, `in_attrs` must point to a `PN_GLATTR_NONE`-terminated array
/// of attribute key/value pairs. When non-null and `cap > 0`, `out_attrs` must
/// point to at least `cap` writable `i32` elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_glattr_config_attrs(
    in_attrs: *const i32,
    out_attrs: *mut i32,
    cap: i32,
) -> i32 {
    if out_attrs.is_null() || cap <= 0 {
        return 0;
    }
    let mut k: i32 = 0;
    if !in_attrs.is_null() {
        let mut i: isize = 0;
        // SAFETY: caller guarantees `in_attrs` is terminated by `PN_GLATTR_NONE`
        // and `out_attrs` has at least `cap` writable elements.
        unsafe {
            while *in_attrs.offset(i) != PN_GLATTR_NONE && k < cap - 2 {
                let key = *in_attrs.offset(i);
                let mut val = *in_attrs.offset(i + 1);
                if (key == PN_GLATTR_RENDERABLE_TYPE || key == PN_GLATTR_CONFORMANT)
                    && (val & PN_GLATTR_OPENGL_BIT) != 0
                {
                    val = (val & !PN_GLATTR_OPENGL_BIT) | PN_GLATTR_OPENGL_ES3_BIT;
                }
                *out_attrs.offset(k as isize) = key;
                *out_attrs.offset(k as isize + 1) = val;
                k += 2;
                i += 2;
            }
        }
    }
    // SAFETY: `k <= cap - 1` and `cap > 0`, so `out_attrs.offset(k)` is in bounds.
    unsafe {
        *out_attrs.offset(k as isize) = PN_GLATTR_NONE;
    }
    k / 2
}

/// Copy EGL context attributes from `in_attrs` (null: none) into `out_attrs`
/// (`cap` ints, at least 1), dropping `EGL_CONTEXT_OPENGL_PROFILE_MASK` and
/// clearing `EGL_CONTEXT_OPENGL_FORWARD_COMPATIBLE_BIT_KHR` from
/// `EGL_CONTEXT_FLAGS_KHR`. Always terminates `out_attrs` with `PN_GLATTR_NONE`
/// when non-null and `cap > 0`, and returns the number of pairs written.
///
/// # Safety
/// When non-null, `in_attrs` must point to a `PN_GLATTR_NONE`-terminated array
/// of attribute key/value pairs. When non-null and `cap > 0`, `out_attrs` must
/// point to at least `cap` writable `i32` elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_glattr_context_attrs(
    in_attrs: *const i32,
    out_attrs: *mut i32,
    cap: i32,
) -> i32 {
    if out_attrs.is_null() || cap <= 0 {
        return 0;
    }
    let mut k: i32 = 0;
    if !in_attrs.is_null() {
        let mut i: isize = 0;
        // SAFETY: caller guarantees `in_attrs` is terminated by `PN_GLATTR_NONE`
        // and `out_attrs` has at least `cap` writable elements.
        unsafe {
            while *in_attrs.offset(i) != PN_GLATTR_NONE && k < cap - 2 {
                let key = *in_attrs.offset(i);
                let val = *in_attrs.offset(i + 1);
                i += 2;
                if key == PN_GLATTR_CONTEXT_PROFILE_MASK {
                    continue;
                }
                let out_val = if key == PN_GLATTR_CONTEXT_FLAGS {
                    val & !PN_GLATTR_FORWARD_COMPATIBLE_BIT
                } else {
                    val
                };
                *out_attrs.offset(k as isize) = key;
                *out_attrs.offset(k as isize + 1) = out_val;
                k += 2;
            }
        }
    }
    // SAFETY: `k <= cap - 1` and `cap > 0`, so `out_attrs.offset(k)` is in bounds.
    unsafe {
        *out_attrs.offset(k as isize) = PN_GLATTR_NONE;
    }
    k / 2
}

/// Return `1` when `name` matches any of the `n` NUL-terminated strings in `list`,
/// or `0` otherwise (including when `list` or `name` is null).
///
/// # Safety
/// When `list` is non-null, it must point to at least `n` readable pointers, each
/// null or pointing to a valid NUL-terminated C string. When `name` is non-null,
/// it must point to a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_glattr_name_in(
    list: *const *const c_char,
    n: usize,
    name: *const c_char,
) -> i32 {
    if list.is_null() || n == 0 || name.is_null() {
        return 0;
    }
    // SAFETY: caller guarantees `name` is a valid NUL-terminated C string.
    let needle = unsafe { CStr::from_ptr(name) }.to_bytes();
    for i in 0..n {
        // SAFETY: caller guarantees `list` has `n` readable pointers.
        let entry = unsafe { *list.add(i) };
        if entry.is_null() {
            continue;
        }
        // SAFETY: caller guarantees non-null entries are valid NUL-terminated C strings.
        if unsafe { CStr::from_ptr(entry) }.to_bytes() == needle {
            return 1;
        }
    }
    0
}

/// Return `1` when `name` is in [`WIDE_WRAPPED`], or `0` otherwise.
///
/// # Safety
/// When non-null, `name` must point to a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_glattr_wide_is_wrapped(name: *const c_char) -> i32 {
    if name.is_null() {
        return 0;
    }
    // SAFETY: caller guarantees `name` is a valid NUL-terminated C string.
    let bytes = unsafe { CStr::from_ptr(name) }.to_bytes();
    i32::from(WIDE_WRAPPED.iter().any(|s| s.as_bytes() == bytes))
}

/// Return `1` when `name` is in [`WIDE_REFUSED`], or `0` otherwise.
///
/// # Safety
/// When non-null, `name` must point to a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_glattr_wide_is_refused(name: *const c_char) -> i32 {
    if name.is_null() {
        return 0;
    }
    // SAFETY: caller guarantees `name` is a valid NUL-terminated C string.
    let bytes = unsafe { CStr::from_ptr(name) }.to_bytes();
    i32::from(WIDE_REFUSED.iter().any(|s| s.as_bytes() == bytes))
}
