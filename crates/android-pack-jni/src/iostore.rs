// SPDX-License-Identifier: GPL-3.0-only
//! Read one logical IoStore chunk. Its blocks may start above 4 GiB, cross
//! partitions or have a codec. The caller owns the virtual RomFS and decoder.
use std::io;

type ReadBlock = unsafe extern "C" fn(u64, u32, u8, *mut u8, usize) -> bool;

fn read_chunk(
    table: &[u8],
    block_size: usize,
    mut skip: usize,
    mut out: &mut [u8],
    mut read: impl FnMut(u64, u32, u8, &mut [u8]) -> bool,
) -> io::Result<()> {
    let bad = || io::Error::from(io::ErrorKind::InvalidData);
    if skip >= block_size || table.len() % 12 != 0 {
        return Err(bad());
    }
    let mut scratch = Vec::new();
    for row in table.chunks_exact(12) {
        let at = u64::from_le_bytes(row[..8].try_into().unwrap()) & 0xff_ffff_ffff;
        let stored = u32::from_le_bytes(row[5..9].try_into().unwrap()) & 0xff_ffff;
        let raw = (u32::from_le_bytes(row[8..].try_into().unwrap()) & 0xff_ffff) as usize;
        let method = row[11];
        if raw > block_size
            || skip >= raw
            || stored == 0
            || out.is_empty()
            || (method == 0 && (stored as usize) < raw)
        {
            return Err(bad());
        }
        let n = (raw - skip).min(out.len());
        if out.len() > n && raw != block_size {
            return Err(bad());
        }
        let (dst, rest) = out.split_at_mut(n);
        if n == raw {
            if !read(at, stored, method, dst) {
                return Err(bad());
            }
        } else {
            // Only a partial first or last block needs a temporary buffer.
            scratch.resize(raw, 0);
            if !read(at, stored, method, &mut scratch) {
                return Err(bad());
            }
            dst.copy_from_slice(&scratch[skip..skip + n]);
        }
        out = rest;
        skip = 0;
    }
    if out.is_empty() {
        Ok(())
    } else {
        Err(bad())
    }
}

/// # Safety
/// The caller provides disjoint readable table and writable output slices.
/// The callback must initialize its entire destination on success and must
/// not retain pointers, unwind, or reenter this reader with the same buffers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn peanuts_iostore_read(
    table: *const u8,
    size: usize,
    block_size: usize,
    skip: usize,
    dst: *mut u8,
    len: usize,
    read: ReadBlock,
) -> bool {
    if table.is_null() || dst.is_null() {
        return false;
    }
    // SAFETY: the foreign caller owns both slices through the synchronous call.
    let table = unsafe { std::slice::from_raw_parts(table, size) };
    let dst = unsafe { std::slice::from_raw_parts_mut(dst, len) };
    read_chunk(table, block_size, skip, dst, |at, stored, method, dst| {
        // SAFETY: borrow the destination only for this callback.
        unsafe { read(at, stored, method, dst.as_mut_ptr(), dst.len()) }
    })
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_edges_high_offset_and_codec() {
        let blocks = [
            7, 0, 0, 0, 2, 4, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 4, 0, 0, 1,
        ];
        let mut out = [0; 5];
        read_chunk(&blocks, 4, 2, &mut out, |at, stored, method, buf| {
            if method == 0 {
                assert_eq!((at, stored), ((2u64 << 32) + 7, 4));
                buf.copy_from_slice(b"abcd");
            } else {
                assert_eq!((at, stored, method), (0, 2, 1));
                buf.copy_from_slice(b"efgh");
            }
            true
        })
        .unwrap();
        assert_eq!(&out, b"cdefg");
        for bad in [&blocks[..11], &blocks[..12], &[0; 12]] {
            assert!(read_chunk(bad, 4, 2, &mut out, |_, _, _, _| true).is_err());
        }
        assert!(read_chunk(&blocks, 4, 2, &mut out, |_, _, _, _| false).is_err());
    }
}
