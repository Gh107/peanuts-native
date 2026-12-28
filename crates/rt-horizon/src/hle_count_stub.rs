// SPDX-License-Identifier: GPL-3.0-only
//! Hosts without Unix executable mappings call imports directly, without counting.
use std::ffi::{c_char, c_int, c_void};

#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_count_wrap(
    _kind: *const c_char,
    _name: *const c_char,
    function: *mut c_void,
) -> *mut c_void {
    function
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_count_seal(_since_start_ns: u64) {}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_count_svc(_number: c_int) {}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_count_flush() {}
