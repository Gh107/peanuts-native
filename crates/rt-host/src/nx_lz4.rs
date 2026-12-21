// SPDX-License-Identifier: GPL-3.0-only
use std::{ffi::c_long, mem::MaybeUninit, slice};

fn length(src: &mut &[u8], mut n: usize) -> Option<usize> {
    if n == 15 {
        loop {
            let (byte, rest) = src.split_first()?;
            *src = rest;
            n = n.checked_add(usize::from(*byte))?;
            if *byte != 255 {
                break;
            }
        }
    }
    Some(n)
}

fn decode(mut src: &[u8], out: &mut [MaybeUninit<u8>]) -> Option<usize> {
    let mut pos: usize = 0;
    while let Some((&token, rest)) = src.split_first() {
        src = rest;
        let n = length(&mut src, usize::from(token >> 4))?;
        let (bytes, rest) = src.split_at_checked(n)?;
        for (d, b) in out.get_mut(pos..)?.get_mut(..n)?.iter_mut().zip(bytes) {
            d.write(*b);
        }
        pos += n;
        if rest.is_empty() {
            break;
        }
        let (offset, rest) = rest.split_first_chunk::<2>()?;
        src = rest;
        let offset = usize::from(u16::from_le_bytes(*offset));
        if offset == 0 || offset > pos {
            return None;
        }
        let n = length(&mut src, usize::from(token & 15))?.checked_add(4)?;
        if n > out.len() - pos {
            return None;
        }
        let start = pos - offset;
        let end = pos + n;
        while pos < end {
            let len = (pos - start).min(end - pos);
            out.copy_within(start..start + len, pos);
            pos += len;
        }
    }
    Some(pos)
}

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
    .and_then(|n| c_long::try_from(n).ok())
    .unwrap_or(-1)
}

#[test]
fn overlapping_match_respects_capacity() {
    let block = [0x21, b'a', b'b', 2, 0];
    let mut out = [MaybeUninit::new(0); 8];
    assert_eq!(decode(&block, &mut out[..6]), None);
    assert_eq!(decode(&block, &mut out), Some(7));
    // SAFETY: every byte was initialized before decoding.
    assert_eq!(&out.map(|b| unsafe { b.assume_init() })[..7], b"abababa");
    assert_eq!(decode(&[0xf0, 255], &mut out), None);
    assert_eq!(decode(&[0, 0, 0], &mut out), None);
}
