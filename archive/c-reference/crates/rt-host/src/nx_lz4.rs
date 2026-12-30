// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
use core::{ffi::c_long, mem::MaybeUninit, slice};

#[path = "../../../../../crates/archives/src/lz4_raw.rs"]
mod lz4_raw;
use lz4_raw::decode;

/// # Safety
/// Valid nonoverlapping input and output storage for the declared lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_lz4_decompress(
    src: *const u8,
    n: usize,
    dst: *mut MaybeUninit<u8>,
    cap: usize,
) -> c_long {
    if n == 0 {
        return 0;
    }
    if src.is_null() || dst.is_null() || n > isize::MAX as usize || cap > isize::MAX as usize {
        return -1;
    }
    unsafe {
        decode(
            slice::from_raw_parts(src, n),
            slice::from_raw_parts_mut(dst, cap),
        )
    }
    .ok()
    .and_then(|n| c_long::try_from(n).ok())
    .unwrap_or(-1)
}

#[test]
fn overlapping_match_respects_capacity() {
    let block = [0x21, b'a', b'b', 2, 0];
    let mut out = [MaybeUninit::new(0); 8];
    assert!(decode(&block, &mut out[..6]).is_err());
    assert_eq!(decode(&block, &mut out), Ok(7));
    // SAFETY: every byte was initialized before decoding.
    assert_eq!(&out.map(|b| unsafe { b.assume_init() })[..7], b"abababa");
    assert!(decode(&[0xf0, 255], &mut out).is_err());
    assert!(decode(&[0, 0, 0], &mut out).is_err());
}
