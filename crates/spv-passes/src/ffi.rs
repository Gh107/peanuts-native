// Peanuts Native — Rust SPIR-V Post-Passes
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
//
// Refactored SPIR-V pass pipeline from `packer/vk_android_spv.py` and
// `packer/vk_android_spv_native/spvn.c` by davdxpx, igawa6.

//! `libc`-free C ABI (`spvn_*`) wrapped in `std::panic::catch_unwind` with null-pointer checks.

use std::ffi::CString;
use std::os::raw::{c_char, c_int};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::slice;

use crate::module::{SpvError, SpvModule};
use crate::passes::{SPVN_ABI_VERSION, SPVN_FALLBACK};

const MAX_FFI_INPUT_BYTES: usize = 256 * 1024 * 1024;
const MAX_FFI_ARGS: usize = 1_000_000;
const SPVN_SOURCE_TAG: &[u8] = b"spv-passes-rust-v1\0";
const EMPTY_CSTR: &[u8] = b"\0";

/// Opaque handle exposed across the `spvn_*` C ABI.
pub struct SpvHandle {
    module: SpvModule,
    why: CString,
    why_line: c_int,
}

impl SpvHandle {
    fn from_module(module: SpvModule) -> Self {
        Self {
            module,
            why: CString::default(),
            why_line: 0,
        }
    }

    fn set_why(&mut self, fn_name: &str, line: u32) {
        self.why_line = line as c_int;
        self.why = CString::new(fn_name).unwrap_or_default();
    }

    fn clear_why(&mut self) {
        self.why_line = 0;
        self.why = CString::default();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn spvn_source() -> *const c_char {
    SPVN_SOURCE_TAG.as_ptr().cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn spvn_abi() -> c_int {
    SPVN_ABI_VERSION
}

/// Parses a little-endian SPIR-V binary into an opaque [`SpvHandle`].
///
/// # Safety
/// `data` must point to at least `len` readable bytes, or be null (returns null).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spvn_new(data: *const u8, len: usize) -> *mut SpvHandle {
    if data.is_null() || len == 0 || len > MAX_FFI_INPUT_BYTES {
        return ptr::null_mut();
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: caller guarantees `data` is valid for `len` bytes.
        let bytes = unsafe { slice::from_raw_parts(data, len) };
        match SpvModule::parse(bytes) {
            Ok(module) => Box::into_raw(Box::new(SpvHandle::from_module(module))),
            Err(_) => ptr::null_mut(),
        }
    }))
    .unwrap_or(ptr::null_mut())
}

/// Frees an opaque [`SpvHandle`] allocated by [`spvn_new`] or [`spvn_copy`].
///
/// # Safety
/// `m` must be null or a valid pointer returned by `spvn_new`/`spvn_copy` not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spvn_free(m: *mut SpvHandle) {
    if m.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: caller transfers ownership of a valid `Box<SpvHandle>`.
        drop(unsafe { Box::from_raw(m) });
    }));
}

/// Serializes `m` into its internal buffer and returns pointer + byte length.
///
/// # Safety
/// `m` must be a valid handle pointer and `len` must be a valid writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spvn_data(m: *mut SpvHandle, len: *mut usize) -> *const u8 {
    if !len.is_null() {
        // SAFETY: checked non-null.
        unsafe { *len = 0 };
    }
    if m.is_null() || len.is_null() {
        return ptr::null();
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `m` and `len` are non-null and valid per caller contract.
        let handle = unsafe { &mut *m };
        handle.module.out_bytes = handle.module.to_bytes();
        // SAFETY: `len` is non-null.
        unsafe { *len = handle.module.out_bytes.len() };
        handle.module.out_bytes.as_ptr()
    }))
    .unwrap_or(ptr::null())
}

/// Clones a module by serializing and re-parsing, matching `spvn_copy`.
///
/// # Safety
/// `m` must be null or a valid pointer to [`SpvHandle`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spvn_copy(m: *const SpvHandle) -> *mut SpvHandle {
    if m.is_null() {
        return ptr::null_mut();
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `m` is non-null and valid per caller contract.
        let handle = unsafe { &*m };
        let bytes = handle.module.to_bytes();
        match SpvModule::parse(&bytes) {
            Ok(module) => Box::into_raw(Box::new(SpvHandle::from_module(module))),
            Err(_) => ptr::null_mut(),
        }
    }))
    .unwrap_or(ptr::null_mut())
}

/// Executes pass `pass` (`1..=39`) on `m` with `na` `i64` arguments.
///
/// # Safety
/// `m` must be valid, and if `na > 0`, `a` must point to `na` readable `i64`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spvn_call(
    m: *mut SpvHandle,
    pass: c_int,
    a: *const i64,
    na: usize,
) -> i64 {
    if m.is_null() || na > MAX_FFI_ARGS || (na > 0 && a.is_null()) {
        return SPVN_FALLBACK;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `m` is valid and `a` (if `na > 0`) has `na` elements.
        let handle = unsafe { &mut *m };
        let mut aligned_tmp = Vec::new();
        let args = if na == 0 {
            &[]
        } else if a.is_aligned() {
            // SAFETY: checked non-null, aligned, and bounded.
            unsafe { slice::from_raw_parts(a, na) }
        } else {
            aligned_tmp.reserve_exact(na);
            for i in 0..na {
                // SAFETY: caller guarantees `a` points to `na` readable `i64`s.
                aligned_tmp.push(unsafe { std::ptr::read_unaligned(a.add(i)) });
            }
            &aligned_tmp[..]
        };
        handle.clear_why();
        match handle.module.call_pass(pass, args) {
            Ok(v) => v,
            Err(SpvError::Fallback { fn_name, line, .. }) => {
                handle.set_why(fn_name, line);
                SPVN_FALLBACK
            }
            Err(SpvError::InvalidModule(_)) => {
                handle.set_why("invalid_module", line!());
                SPVN_FALLBACK
            }
        }
    }))
    .unwrap_or(SPVN_FALLBACK)
}

/// Returns the result array produced by the last [`spvn_call`].
///
/// # Safety
/// `m` must be valid and `n` must be a valid writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spvn_res(m: *const SpvHandle, n: *mut usize) -> *const i64 {
    if !n.is_null() {
        // SAFETY: checked non-null.
        unsafe { *n = 0 };
    }
    if m.is_null() || n.is_null() {
        return ptr::null();
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `m` and `n` are non-null and valid.
        let handle = unsafe { &*m };
        let res = handle.module.res();
        // SAFETY: `n` is non-null.
        unsafe { *n = res.len() };
        res.as_ptr()
    }))
    .unwrap_or(ptr::null())
}

/// Returns the diagnostic function name and line number of the last fallback.
///
/// # Safety
/// `m` and `line` may be null or valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spvn_why(m: *const SpvHandle, line: *mut c_int) -> *const c_char {
    if !line.is_null() {
        // SAFETY: checked non-null.
        unsafe { *line = 0 };
    }
    if m.is_null() {
        return EMPTY_CSTR.as_ptr().cast();
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `m` is non-null.
        let handle = unsafe { &*m };
        if !line.is_null() {
            // SAFETY: `line` is non-null.
            unsafe { *line = handle.why_line };
        }
        handle.why.as_ptr()
    }))
    .unwrap_or_else(|_| EMPTY_CSTR.as_ptr().cast())
}
