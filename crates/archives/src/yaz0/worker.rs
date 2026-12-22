// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Standalone accelerator for shader_split.py, built directly with rustc.

pub mod decode;

/// # Safety
/// A null destination requests validation only. Otherwise the two buffers
/// must be disjoint and valid for the supplied lengths.
/// The caller owns both buffers and discards partial output on failure.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_yaz0_decode(
    src: *const u8,
    len: usize,
    dst: *mut u8,
    size: usize,
) -> bool {
    if src.is_null() || len > isize::MAX as usize || size > isize::MAX as usize {
        return false;
    }
    // SAFETY: the Python wrapper keeps both buffers alive through this call.
    let data = unsafe { core::slice::from_raw_parts(src, len) };
    let out = if dst.is_null() {
        None
    } else {
        // SAFETY: the caller provides size writable bytes.
        Some(unsafe { core::slice::from_raw_parts_mut(dst, size) })
    };
    decode::walk(data.get(16..).unwrap_or_default(), size, out).is_ok()
}
