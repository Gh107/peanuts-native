// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NdkMediaCodec.h and NdkMediaFormat.h, which the tests have a stand-in for ([`fake`]).
use std::ffi::{c_char, c_void};
pub type Codec = *mut c_void;
pub type Format = *mut c_void;
#[repr(C)]
#[derive(Default)]
pub struct Info {
    pub offset: i32,
    pub size: i32,
    pub pts: i64,
    pub flags: u32,
}
pub const EOS: u32 = 4;
pub const FORMAT_CHANGED: isize = -2;
pub const BUFFERS_CHANGED: isize = -3;

#[cfg(test)]
pub mod fake;

unsafe extern "C" {
    pub fn AMediaFormat_new() -> Format;
    pub fn AMediaFormat_delete(f: Format) -> i32;
    pub fn AMediaFormat_setString(f: Format, k: *const c_char, v: *const c_char);
    pub fn AMediaFormat_setInt32(f: Format, k: *const c_char, v: i32);
    pub fn AMediaFormat_setBuffer(f: Format, k: *const c_char, p: *const c_void, n: usize);
    pub fn AMediaFormat_getInt32(f: Format, k: *const c_char, v: *mut i32) -> bool;
    pub fn AMediaFormat_getRect(
        f: Format,
        k: *const c_char,
        l: *mut i32,
        t: *mut i32,
        r: *mut i32,
        b: *mut i32,
    ) -> bool;
    pub fn AMediaCodec_createDecoderByType(mime: *const c_char) -> Codec;
    pub fn AMediaCodec_configure(
        c: Codec,
        f: *const c_void,
        surface: *mut c_void,
        crypto: *mut c_void,
        flags: u32,
    ) -> i32;
    pub fn AMediaCodec_start(c: Codec) -> i32;
    pub fn AMediaCodec_stop(c: Codec) -> i32;
    pub fn AMediaCodec_delete(c: Codec) -> i32;
    pub fn AMediaCodec_flush(c: Codec) -> i32;
    pub fn AMediaCodec_getName(c: Codec, name: *mut *mut c_char) -> i32;
    pub fn AMediaCodec_releaseName(c: Codec, name: *mut c_char);
    pub fn AMediaCodec_dequeueInputBuffer(c: Codec, timeout: i64) -> isize;
    pub fn AMediaCodec_getInputBuffer(c: Codec, i: usize, size: *mut usize) -> *mut u8;
    pub fn AMediaCodec_queueInputBuffer(
        c: Codec,
        i: usize,
        offset: i64,
        size: usize,
        pts: u64,
        flags: u32,
    ) -> i32;
    pub fn AMediaCodec_dequeueOutputBuffer(c: Codec, info: *mut Info, timeout: i64) -> isize;
    pub fn AMediaCodec_getOutputBuffer(c: Codec, i: usize, size: *mut usize) -> *mut u8;
    pub fn AMediaCodec_releaseOutputBuffer(c: Codec, i: usize, render: bool) -> i32;
    pub fn AMediaCodec_getOutputFormat(c: Codec) -> Format;
    #[cfg(target_os = "android")]
    pub static AMEDIAFORMAT_KEY_DISPLAY_CROP: *const c_char;
}
