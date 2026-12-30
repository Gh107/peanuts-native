// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Unreal Engine 3 package/chunk reader (zlib, LZ4 block, and optional Oodle callback).
// Format refactored from packer/shader_split.py (ue3_package, ue3_body, _ue3_block_decode).

use std::io::{Cursor, Read, Seek, SeekFrom};

use miniz_oxide::inflate::decompress_to_vec_zlib_with_limit;

use crate::error::ArchiveError;
use crate::lz4_block::decompress_lz4_block;
use crate::scanner::{checked_sub_range, read_bounded_vec};

/// Unreal Engine package tag (`0x9e2a83c1` little-endian).
pub const UE3_TAG: [u8; 4] = [0xc1, 0x83, 0x2a, 0x9e];
/// Unreal Engine 3 global shader cache magic (`"BMSG"`).
pub const BMSG_MAGIC: [u8; 4] = *b"BMSG";
/// BioShock Infinite DNBC shader block magic (`"DNBC"`).
pub const DNBC_MAGIC: [u8; 4] = *b"DNBC";

/// Maximum blocks allowed inside a single UE3 compressed chunk.
const MAX_BLOCKS_PER_CHUNK: usize = 1_000_000;

/// Returns `true` when `head` looks like a UE3 package (positive file version < 0x8000,
/// or whole-file compressed chunk block size 0x10000/0x20000/0x40000).
#[inline]
pub fn is_ue3_package_head(head: &[u8]) -> bool {
    if head.len() < 8 || head[..4] != UE3_TAG {
        return false;
    }
    let ver = u16::from_le_bytes([head[4], head[5]]);
    let bs = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
    (ver > 0 && ver < 0x8000) || matches!(bs, 0x10000 | 0x20000 | 0x40000)
}

/// Returns `true` when `head` starts with a whole-file UE3 compressed chunk at offset 0.
#[inline]
pub fn is_ue3_whole_compressed(head: &[u8]) -> bool {
    if head.len() < 16 || head[..4] != UE3_TAG {
        return false;
    }
    let bs = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
    matches!(bs, 0x10000 | 0x20000 | 0x40000)
}

/// Optional callback decoding a non-zlib/non-LZ4 UE3 block (e.g. Oodle Mermaid).
pub type Ue3BlockDecoder<'a> = &'a mut dyn FnMut(&[u8], usize) -> Result<Vec<u8>, ArchiveError>;

fn decode_ue3_block(
    blk: &[u8],
    uncomp_len: usize,
    max_bytes: usize,
    custom: Option<Ue3BlockDecoder<'_>>,
) -> Result<Vec<u8>, ArchiveError> {
    if uncomp_len > max_bytes {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "UE3",
            claimed: uncomp_len as u64,
            limit: max_bytes as u64,
        });
    }
    if blk.first() == Some(&0x78) {
        if let Ok(dec) = decompress_to_vec_zlib_with_limit(blk, max_bytes.min(uncomp_len.max(1))) {
            if dec.len() == uncomp_len {
                return Ok(dec);
            }
        }
    }
    if let Ok(dec) = decompress_lz4_block(blk, uncomp_len, max_bytes) {
        if dec.len() == uncomp_len {
            return Ok(dec);
        }
    }
    if let Some(decoder) = custom {
        let dec = decoder(blk, uncomp_len)?;
        if dec.len() != uncomp_len {
            return Err(ArchiveError::UnexpectedEof {
                format: "UE3",
                expected: uncomp_len as u64,
                decoded: dec.len() as u64,
            });
        }
        return Ok(dec);
    }
    Err(ArchiveError::UnsupportedCompression {
        format: "UE3",
        method: "Oodle".to_string(),
    })
}

/// Finds the first `UE3_TAG` at or after offset `start` by streaming in 64 KiB windows.
fn find_tag_reader<R: Read + Seek + ?Sized>(
    reader: &mut R,
    start: u64,
    total_len: u64,
) -> Result<Option<u64>, ArchiveError> {
    if start >= total_len {
        return Ok(None);
    }
    let mut pos = start;
    let mut buf = vec![0u8; 64 * 1024];
    let mut carry = 0usize;
    while pos < total_len {
        let to_read = (total_len - pos).min((buf.len() - carry) as u64) as usize;
        reader.seek(SeekFrom::Start(pos))?;
        reader.read_exact(&mut buf[carry..carry + to_read])?;
        let wlen = carry + to_read;
        if let Some(idx) = buf[..wlen].windows(4).position(|w| w == UE3_TAG) {
            return Ok(Some(pos - carry as u64 + idx as u64));
        }
        if wlen >= 3 {
            let tail = wlen - 3;
            buf.copy_within(tail..wlen, 0);
            carry = 3;
        } else {
            carry = wlen;
        }
        pos += to_read as u64;
    }
    Ok(None)
}

/// Checks that `[start..total_len)` contains only zero padding bytes (streaming).
fn is_all_zero_tail<R: Read + Seek + ?Sized>(
    reader: &mut R,
    start: u64,
    total_len: u64,
) -> Result<bool, ArchiveError> {
    let mut pos = start;
    let mut buf = vec![0u8; 64 * 1024];
    while pos < total_len {
        let n = (total_len - pos).min(buf.len() as u64) as usize;
        reader.seek(SeekFrom::Start(pos))?;
        reader.read_exact(&mut buf[..n])?;
        if buf[..n].iter().any(|&b| b != 0) {
            return Ok(false);
        }
        pos += n as u64;
    }
    Ok(true)
}

/// Decodes a UE3 package body from an in-memory slice, enforcing `max_bytes`.
pub fn decode_ue3_body(d: &[u8], max_bytes: usize) -> Result<Vec<u8>, ArchiveError> {
    decode_ue3_body_with_decoder(d, max_bytes, None)
}

/// Decodes a UE3 package body from an in-memory slice with an optional Oodle fallback decoder.
pub fn decode_ue3_body_with_decoder(
    d: &[u8],
    max_bytes: usize,
    custom: Option<Ue3BlockDecoder<'_>>,
) -> Result<Vec<u8>, ArchiveError> {
    let mut cur = Cursor::new(d);
    decode_ue3_body_reader(&mut cur, d.len() as u64, max_bytes, custom)
}

/// Streams and decodes a UE3 package's compressed chunks directly from `reader`,
/// enforcing `max_bytes` on the total output size.
pub fn decode_ue3_body_reader<R: Read + Seek + ?Sized>(
    reader: &mut R,
    total_len: u64,
    max_bytes: usize,
    mut custom: Option<Ue3BlockDecoder<'_>>,
) -> Result<Vec<u8>, ArchiveError> {
    let head_len = total_len.min(16) as usize;
    let head = read_bounded_vec(reader, "UE3", 0, head_len as u64, 16)?;
    let whole = is_ue3_whole_compressed(&head);

    let first_chunk = if whole {
        Some(0u64)
    } else {
        find_tag_reader(reader, 4, total_len)?
    };
    let Some(mut off) = first_chunk else {
        return read_bounded_vec(reader, "UE3", 0, total_len, max_bytes);
    };

    let mut out = Vec::new();
    if !whole && off > 0 {
        let prefix = read_bounded_vec(reader, "UE3", 0, off, max_bytes)?;
        out.extend_from_slice(&prefix);
    }

    while off < total_len {
        if total_len - off < 4 {
            if is_all_zero_tail(reader, off, total_len)? {
                break;
            }
            return Err(ArchiveError::TruncatedHeader {
                format: "UE3",
                expected: 16,
                actual: (total_len - off) as usize,
            });
        }
        let ch = read_bounded_vec(reader, "UE3", off, 4, 4)?;
        if ch != UE3_TAG {
            if is_all_zero_tail(reader, off, total_len)? {
                break;
            }
            return Err(ArchiveError::CorruptData {
                format: "UE3",
                detail: format!("no compressed chunk tag at {off:#x}"),
            });
        }
        if total_len - off < 16 {
            return Err(ArchiveError::TruncatedHeader {
                format: "UE3",
                expected: 16,
                actual: (total_len - off) as usize,
            });
        }
        let hdr = read_bounded_vec(reader, "UE3", off, 16, 16)?;
        let bs = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as u64;
        let _cs = u32::from_le_bytes(hdr[8..12].try_into().unwrap()) as u64;
        let us = u32::from_le_bytes(hdr[12..16].try_into().unwrap()) as u64;
        if bs == 0 {
            return Err(ArchiveError::CorruptData {
                format: "UE3",
                detail: format!("chunk at {off:#x} has block size 0"),
            });
        }
        let nb = us.div_ceil(bs) as usize;
        if nb > MAX_BLOCKS_PER_CHUNK {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "UE3",
                claimed: nb as u64,
                limit: MAX_BLOCKS_PER_CHUNK as u64,
            });
        }
        let table_bytes = (nb as u64)
            .checked_mul(8)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "UE3",
                detail: "chunk block table size overflow".to_string(),
            })?;
        let table_off = off
            .checked_add(16)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "UE3",
                detail: "chunk table offset overflow".to_string(),
            })?;
        let mut data_off = checked_sub_range("UE3", total_len, table_off, table_bytes)?;
        let table = read_bounded_vec(reader, "UE3", table_off, table_bytes, max_bytes)?;

        for k in 0..nb {
            let c = u32::from_le_bytes(table[k * 8..k * 8 + 4].try_into().unwrap()) as usize;
            let u = u32::from_le_bytes(table[k * 8 + 4..k * 8 + 8].try_into().unwrap()) as usize;
            let next_off = checked_sub_range("UE3", total_len, data_off, c as u64)?;
            let remaining = max_bytes.saturating_sub(out.len());
            if u > remaining {
                return Err(ArchiveError::SizeLimitExceeded {
                    format: "UE3",
                    claimed: (out.len() as u64).saturating_add(u as u64),
                    limit: max_bytes as u64,
                });
            }
            let blk_limit = if c == u { remaining } else { max_bytes };
            let blk = read_bounded_vec(reader, "UE3", data_off, c as u64, blk_limit)?;
            if c == u {
                out.extend_from_slice(&blk);
            } else {
                let dec = match custom.as_deref_mut() {
                    Some(cb) => decode_ue3_block(&blk, u, remaining, Some(cb))?,
                    None => decode_ue3_block(&blk, u, remaining, None)?,
                };
                out.extend_from_slice(&dec);
            }
            data_off = next_off;
        }
        off = data_off;
    }

    Ok(out)
}

/// Builds a UE3 compressed chunk from `body` with block size `block_size`.
/// `mode`: `0` = stored, `1` = zlib, `2` = raw LZ4 block.
pub fn build_ue3_chunk(body: &[u8], block_size: usize, mode: u8) -> Vec<u8> {
    let mut blocks = Vec::new();
    let mut stored = Vec::new();
    for chunk in body.chunks(block_size.max(1)) {
        let enc = match mode {
            0 => chunk.to_vec(),
            1 => miniz_oxide::deflate::compress_to_vec_zlib(chunk, 6),
            2 => {
                let c = crate::lz4_block::compress_lz4_block(chunk);
                if c.len() < chunk.len() {
                    c
                } else {
                    chunk.to_vec()
                }
            }
            _ => panic!("unsupported synthetic UE3 chunk mode"),
        };
        blocks.push((enc.len() as u32, chunk.len() as u32));
        stored.push(enc);
    }
    let cs: u32 = blocks.iter().map(|&(c, _)| c).sum();
    let mut out = Vec::new();
    out.extend_from_slice(&UE3_TAG);
    out.extend_from_slice(&(block_size as u32).to_le_bytes());
    out.extend_from_slice(&cs.to_le_bytes());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    for (c, u) in blocks {
        out.extend_from_slice(&c.to_le_bytes());
        out.extend_from_slice(&u.to_le_bytes());
    }
    for s in stored {
        out.extend_from_slice(&s);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ue3_package_detection_and_chunks() {
        let mut ue3_head = Vec::new();
        ue3_head.extend_from_slice(&UE3_TAG);
        ue3_head.extend_from_slice(&864u16.to_le_bytes());
        ue3_head.extend_from_slice(&0x80e3u16.to_le_bytes());
        assert!(is_ue3_package_head(&ue3_head));

        let mut ue4_head = Vec::new();
        ue4_head.extend_from_slice(&UE3_TAG);
        ue4_head.extend_from_slice(&(-7i32).to_le_bytes());
        assert!(!is_ue3_package_head(&ue4_head));

        let summary = [ue3_head.as_slice(), b"summary."].concat();
        let body = b"UE3_BODY_PAYLOAD_".repeat(80);
        for mode in [0u8, 1, 2] {
            let mut pkg = summary.clone();
            pkg.extend_from_slice(&build_ue3_chunk(&body, 0x100, mode));
            pkg.extend_from_slice(&[0u8; 0x40]); // zero tail
            assert_eq!(decode_ue3_body(&pkg, 1024 * 1024).unwrap(), [summary.as_slice(), body.as_slice()].concat());
        }

        // Whole-file compressed chunk (0x10000 block size).
        let mut whole_body = ue3_head;
        whole_body.extend_from_slice(&body);
        let mut whole_pkg = build_ue3_chunk(&whole_body, 0x10000, 2);
        whole_pkg.extend_from_slice(&[0u8; 0x20]);
        assert_eq!(decode_ue3_body(&whole_pkg, 1024 * 1024).unwrap(), whole_body);
    }

    #[test]
    fn ue3_rejects_trailing_garbage_oodle_and_oom() {
        let body = b"ABCDEFGH".repeat(16);
        let mut pkg = Vec::new();
        pkg.extend_from_slice(&UE3_TAG);
        pkg.extend_from_slice(&864u16.to_le_bytes());
        pkg.extend_from_slice(&0u16.to_le_bytes());
        pkg.extend_from_slice(&build_ue3_chunk(&body, 0x40, 1));
        pkg.extend_from_slice(b"junk");
        assert!(matches!(
            decode_ue3_body(&pkg, 1024 * 1024),
            Err(ArchiveError::CorruptData { format: "UE3", .. })
        ));

        // Oodle fallback returns UnsupportedCompression without a callback.
        let mut oodle_pkg = Vec::new();
        oodle_pkg.extend_from_slice(&UE3_TAG);
        oodle_pkg.extend_from_slice(&0x10000u32.to_le_bytes());
        oodle_pkg.extend_from_slice(&4u32.to_le_bytes());
        oodle_pkg.extend_from_slice(&16u32.to_le_bytes());
        oodle_pkg.extend_from_slice(&4u32.to_le_bytes());
        oodle_pkg.extend_from_slice(&16u32.to_le_bytes());
        oodle_pkg.extend_from_slice(&[0x8c, 0x0a, 0x00, 0x00]);
        assert!(matches!(
            decode_ue3_body(&oodle_pkg, 1024),
            Err(ArchiveError::UnsupportedCompression { format: "UE3", ref method }) if method == "Oodle"
        ));

        // OOM guard rejects claims larger than max_bytes.
        assert!(matches!(
            decode_ue3_body(&oodle_pkg, 8),
            Err(ArchiveError::SizeLimitExceeded { format: "UE3", .. })
        ));
    }
}
