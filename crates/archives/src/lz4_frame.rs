// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! One bounded LZ4 frame with an exact outer size, including linked blocks.
use crate::ArchiveError;
use crate::lz4_block::{LZ4_MAX_RATIO, lz4_raw};

pub const MAGIC: [u8; 4] = [4, 0x22, 0x4d, 0x18];

fn invalid(detail: &str) -> ArchiveError {
    ArchiveError::CorruptData {
        format: "LZ4 frame",
        detail: detail.into(),
    }
}

fn take<'a>(input: &mut &'a [u8], n: usize) -> Result<&'a [u8], ArchiveError> {
    let (data, rest) = input
        .split_at_checked(n)
        .ok_or_else(|| invalid("truncated frame"))?;
    *input = rest;
    Ok(data)
}

fn word(input: &mut &[u8]) -> Result<u32, ArchiveError> {
    Ok(u32::from_le_bytes(take(input, 4)?.try_into().unwrap()))
}

/// LZ4 uses the unseeded XXH32 checksum for the descriptor, blocks and content.
fn checksum(mut bytes: &[u8]) -> u32 {
    const P1: u32 = 2654435761;
    const P2: u32 = 2246822519;
    const P3: u32 = 3266489917;
    const P4: u32 = 668265263;
    const P5: u32 = 374761393;
    let len = bytes.len() as u32;
    let mut h = P5;
    if bytes.len() >= 16 {
        let mut lanes = [P1.wrapping_add(P2), P2, 0, P1.wrapping_neg()];
        while let Some((group, rest)) = bytes.split_first_chunk::<16>() {
            for (lane, chunk) in lanes.iter_mut().zip(group.chunks_exact(4)) {
                let x = u32::from_le_bytes(chunk.try_into().unwrap());
                *lane = lane
                    .wrapping_add(x.wrapping_mul(P2))
                    .rotate_left(13)
                    .wrapping_mul(P1);
            }
            bytes = rest;
        }
        h = lanes[0]
            .rotate_left(1)
            .wrapping_add(lanes[1].rotate_left(7))
            .wrapping_add(lanes[2].rotate_left(12))
            .wrapping_add(lanes[3].rotate_left(18));
    }
    h = h.wrapping_add(len);
    while let Some((chunk, rest)) = bytes.split_first_chunk::<4>() {
        h = h
            .wrapping_add(u32::from_le_bytes(*chunk).wrapping_mul(P3))
            .rotate_left(17)
            .wrapping_mul(P4);
        bytes = rest;
    }
    for &b in bytes {
        h = h
            .wrapping_add(u32::from(b).wrapping_mul(P5))
            .rotate_left(11)
            .wrapping_mul(P1);
    }
    h = (h ^ (h >> 15)).wrapping_mul(P2);
    h = (h ^ (h >> 13)).wrapping_mul(P3);
    h ^ (h >> 16)
}

/// Decode a single frame. External dictionaries and trailing data require another reader.
pub fn decompress(mut src: &[u8], size: usize, limit: usize) -> Result<Vec<u8>, ArchiveError> {
    let limit = (limit as u64).min((src.len() as u64).saturating_mul(LZ4_MAX_RATIO));
    if size as u64 > limit {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "LZ4 frame",
            claimed: size as u64,
            limit,
        });
    }
    if take(&mut src, 4)? != MAGIC {
        return Err(invalid("bad magic"));
    }
    let header = src;
    let flg = take(&mut src, 1)?[0];
    let bd = take(&mut src, 1)?[0];
    if flg & 0xc3 != 0x40 || bd & 0x8f != 0 || bd < 0x40 {
        return Err(invalid("unsupported flags, dictionary or block size"));
    }
    let block_max = 1usize << (8 + 2 * (bd >> 4));
    if flg & 8 != 0 && u64::from_le_bytes(take(&mut src, 8)?.try_into().unwrap()) != size as u64 {
        return Err(invalid("content size differs from prefix"));
    }
    let hc = (checksum(&header[..header.len() - src.len()]) >> 8) as u8;
    if take(&mut src, 1)?[0] != hc {
        return Err(invalid("descriptor checksum mismatch"));
    }

    let mut output = Vec::new();
    output
        .try_reserve_exact(size)
        .map_err(|_| invalid("allocation failed"))?;
    let buf = &mut output.spare_capacity_mut()[..size];
    let mut end = 0usize;
    loop {
        let field = word(&mut src)?;
        if field == 0 {
            break;
        }
        let len = (field & 0x7fff_ffff) as usize;
        if len > block_max {
            return Err(invalid("oversized block"));
        }
        let data = take(&mut src, len)?;
        if flg & 16 != 0 && word(&mut src)? != checksum(data) {
            return Err(invalid("block checksum mismatch"));
        }
        let bound = end.saturating_add(block_max).min(size);
        if field >> 31 != 0 {
            let dst = buf[end..bound]
                .get_mut(..len)
                .ok_or_else(|| invalid("block exceeds prefix"))?;
            for (slot, &byte) in dst.iter_mut().zip(data) {
                slot.write(byte);
            }
            end += len;
        } else {
            // No match can reach back more than 65535 bytes. Independent blocks start fresh.
            let start = if flg & 32 == 0 {
                end.saturating_sub(65535)
            } else {
                end
            };
            end = start
                + lz4_raw::decode_after(data, &mut buf[start..bound], end - start)
                    .map_err(|_| invalid("invalid compressed block"))?;
        }
    }
    if end != size {
        return Err(invalid("decoded length differs from prefix"));
    }
    // SAFETY: each stored block initializes its entire slice. decode_after only copies
    // from that initialized prefix or bytes it has written. No gaps precede end.
    unsafe { output.set_len(end) };
    if flg & 4 != 0 && word(&mut src)? != checksum(&output) {
        return Err(invalid("content checksum mismatch"));
    }
    if !src.is_empty() {
        return Err(invalid("trailing bytes"));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compressed_checksums_and_bounds() {
        // Reference LZ4 frame of 36 'a' bytes with block and content checksums.
        let frame = [
            4, 34, 77, 24, 116, 64, 189, 11, 0, 0, 0, 31, 97, 1, 0, 11, 80, 97, 97, 97, 97, 97,
            240, 249, 115, 148, 0, 0, 0, 0, 178, 84, 153, 151,
        ];
        assert_eq!(decompress(&frame, 36, 36).unwrap(), [b'a'; 36]);
        for i in 0..frame.len() {
            assert!(decompress(&frame[..i], 36, 36).is_err());
        }
        for i in [6, 22, 30] {
            let mut bad = frame;
            bad[i] ^= 1;
            assert!(decompress(&bad, 36, 36).is_err());
        }
        assert!(decompress(&frame, 36, 35).is_err());
        assert!(decompress(&frame, 35, 36).is_err());
        assert!(decompress(&frame, 37, 37).is_err());
    }

    #[test]
    fn stored_block_with_content_size_and_checksums() {
        let text = b"0123456789abcdefghijklmnopqrstuvwxyz";
        let mut frame = vec![
            4, 34, 77, 24, 124, 64, 36, 0, 0, 0, 0, 0, 0, 0, 33, 36, 0, 0, 128,
        ];
        frame.extend(text);
        frame.extend([126, 142, 163, 154, 0, 0, 0, 0, 126, 142, 163, 154]);
        assert_eq!(decompress(&frame, 36, 36).unwrap(), text);
        assert!(decompress(&frame, 35, 36).is_err());
        frame.push(0);
        assert!(decompress(&frame, 36, 36).is_err());
    }

    #[test]
    fn history_only_for_linked_blocks() {
        let mut frame = vec![4, 34, 77, 24, 64, 64, 192, 4, 0, 0, 128];
        frame.extend(b"abcd");
        // Match eight bytes at distance four across the boundary, then five literals.
        frame.extend([9, 0, 0, 0, 4, 4, 0, 80]);
        frame.extend(b"12345");
        frame.extend([0; 4]);
        assert_eq!(decompress(&frame, 17, 17).unwrap(), b"abcdabcdabcd12345");
        frame[4] = 0x60;
        frame[6] = 0x82;
        assert!(decompress(&frame, 17, 17).is_err());
    }
}
