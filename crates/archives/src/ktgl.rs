// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Koei Tecmo KTGL container readers: IDRK/PDRK streaming RDB entry scanner,
// SPKG/G2S/DOK constants, kt_gz and .ZL_ chunked zlib decoders, and .lnk archive helpers.
// Format refactored from packer/shader_split.py (idrk_entries, idrk_data, kt_gz, kt_zl, lnk_entries, kt_lnk).

use std::io::{Read, Seek, SeekFrom, Write};

use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};
use miniz_oxide::inflate::decompress_to_vec_zlib_with_limit;

use crate::error::ArchiveError;
use crate::lz4_block::decompress_lz4_block_max;
use crate::scanner::{checked_sub_range, read_bounded_vec};

/// KTGL RDB entry header magic (`"IDRK0000"`).
pub const IDRK_MAGIC: [u8; 8] = *b"IDRK0000";
/// KTGL `.fdata` file header magic (`"PDRK0000"`).
pub const PDRK_MAGIC: [u8; 8] = *b"PDRK0000";
/// KTGL shader package magic (`"SPKG"`).
pub const SPKG_MAGIC: [u8; 4] = *b"SPKG";
/// KTGL G2S shader container magic (`"_S2G3000"`).
pub const G2S_MAGIC: [u8; 8] = *b"_S2G3000";
/// KTGL system shader container magic (`"_DOK0000"`).
pub const DOK_MAGIC: [u8; 8] = *b"_DOK0000";

/// Maximum chunk uncompressed size in IDRK chunked streams (16 KiB).
pub const IDRK_CHUNK_MAX_BYTES: usize = 0x4000;
/// Maximum chunk uncompressed size in KTGL `.ZL_` streams (32 KiB).
pub const KTGL_ZL_CHUNK_MAX_BYTES: usize = 0x8000;

/// Metadata for a single `IDRK0000` entry inside an RDB `.bin` / `.fdata` stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdrkEntry {
    pub entry_offset: u64,
    pub entry_size: u64,
    pub data_start: u64,
    pub data_end: u64,
    pub expanded_size: u64,
    pub file_ktid: u32,
    pub type_ktid: u32,
    pub flags: u32,
}

impl IdrkEntry {
    /// Returns `true` when the entry uses chunked zlib or LZ4 compression.
    #[inline]
    pub fn is_compressed(&self) -> bool {
        (self.flags & 0x500000) != 0
    }
}

/// Scans `IDRK0000` entries sequentially from `reader` in bounded 64 KiB windows,
/// calling `visit` for each entry without mapping or loading the full archive.
pub fn scan_idrk_entries_reader<R: Read + Seek + ?Sized>(
    reader: &mut R,
    total_len: u64,
    mut visit: impl FnMut(&mut R, &IdrkEntry) -> Result<(), ArchiveError>,
) -> Result<(), ArchiveError> {
    let mut off = 0u64;
    let mut hdr = [0u8; 0x30];
    while off.saturating_add(0x30) <= total_len {
        reader.seek(SeekFrom::Start(off))?;
        reader.read_exact(&mut hdr)?;
        if hdr[..8] != IDRK_MAGIC {
            match find_idrk_magic(reader, off + 1, total_len)? {
                Some(found) if found.saturating_add(0x30) <= total_len => {
                    off = found;
                    reader.seek(SeekFrom::Start(off))?;
                    reader.read_exact(&mut hdr)?;
                }
                _ => return Ok(()),
            }
        }
        let esz = u64::from_le_bytes(hdr[8..16].try_into().unwrap());
        let csz = u64::from_le_bytes(hdr[16..24].try_into().unwrap());
        let n = u64::from_le_bytes(hdr[24..32].try_into().unwrap());
        let file_ktid = u32::from_le_bytes(hdr[36..40].try_into().unwrap());
        let type_ktid = u32::from_le_bytes(hdr[40..44].try_into().unwrap());
        let flags = u32::from_le_bytes(hdr[44..48].try_into().unwrap());

        if esz < 0x30 || csz > esz {
            return Err(ArchiveError::CorruptData {
                format: "IDRK",
                detail: format!("invalid entry sizes at {off:#x} (esz={esz:#x}, csz={csz:#x})"),
            });
        }
        let entry_end = checked_sub_range("IDRK", total_len, off, esz)?;
        let data_start = entry_end - csz;
        let entry = IdrkEntry {
            entry_offset: off,
            entry_size: esz,
            data_start,
            data_end: entry_end,
            expanded_size: n,
            file_ktid,
            type_ktid,
            flags,
        };
        visit(reader, &entry)?;
        off = entry_end;
    }
    Ok(())
}

fn find_idrk_magic<R: Read + Seek + ?Sized>(
    reader: &mut R,
    start: u64,
    total_len: u64,
) -> Result<Option<u64>, ArchiveError> {
    let mut pos = start;
    let mut buf = vec![0u8; 64 * 1024];
    let mut carry = 0usize;
    while pos < total_len {
        let to_read = (total_len - pos).min((buf.len() - carry) as u64) as usize;
        reader.seek(SeekFrom::Start(pos))?;
        reader.read_exact(&mut buf[carry..carry + to_read])?;
        let wlen = carry + to_read;
        if let Some(idx) = buf[..wlen].windows(8).position(|w| w == IDRK_MAGIC) {
            return Ok(Some(pos - carry as u64 + idx as u64));
        }
        if wlen >= 7 {
            let tail = wlen - 7;
            buf.copy_within(tail..wlen, 0);
            carry = 7;
        } else {
            carry = wlen;
        }
        pos += to_read as u64;
    }
    Ok(None)
}

/// Reads at most `head_len` decoded bytes from an `IDRK0000` entry without inflating the rest.
pub fn idrk_read_head<R: Read + Seek + ?Sized>(
    reader: &mut R,
    entry: &IdrkEntry,
    head_len: usize,
) -> Result<Vec<u8>, ArchiveError> {
    if head_len == 0 || entry.data_start >= entry.data_end {
        return Ok(Vec::new());
    }
    if !entry.is_compressed() {
        let avail = (entry.data_end - entry.data_start).min(head_len as u64);
        return read_bounded_vec(reader, "IDRK", entry.data_start, avail, head_len);
    }
    let is_new = (entry.flags & 0x400000) != 0;
    let is_lz4 = (entry.flags & 0x500000) == 0x500000;
    let mut a = entry.data_start;
    if a.saturating_add(4) > entry.data_end {
        return Ok(Vec::new());
    }
    let (cs, header_len) = if is_new {
        let h = read_bounded_vec(reader, "IDRK", a, 2, 2)?;
        (u16::from_le_bytes([h[0], h[1]]) as u64, 10u64)
    } else {
        let h = read_bounded_vec(reader, "IDRK", a, 4, 4)?;
        (u32::from_le_bytes(h.try_into().unwrap()) as u64, 4u64)
    };
    if cs == 0 {
        return Ok(Vec::new());
    }
    a = a.saturating_add(header_len);
    checked_sub_range("IDRK", entry.data_end, a, cs)?;
    if is_lz4 {
        let comp = read_bounded_vec(reader, "IDRK", a, cs, IDRK_CHUNK_MAX_BYTES * 2)?;
        let dec = decompress_lz4_block_max(&comp, IDRK_CHUNK_MAX_BYTES)?;
        Ok(dec[..dec.len().min(head_len)].to_vec())
    } else {
        let read_len = cs.min(1024);
        let comp = read_bounded_vec(reader, "IDRK", a, read_len, 1024)?;
        let mut out = vec![0u8; head_len];
        let mut dec = Box::new(DecompressorOxide::new());
        let flags = inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER
            | inflate_flags::TINFL_FLAG_HAS_MORE_INPUT
            | inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
        let (status, _, written) = decompress(&mut dec, &comp, &mut out, 0, flags);
        if (status as i32) < 0 {
            return Err(ArchiveError::CorruptData {
                format: "IDRK",
                detail: format!("zlib head probe failed at {a:#x}: {status:?}"),
            });
        }
        out.truncate(written);
        Ok(out)
    }
}

/// Streams and decodes an `IDRK0000` entry into `writer`, enforcing `max_bytes`.
pub fn idrk_decode_to_writer<R: Read + Seek + ?Sized, W: Write>(
    reader: &mut R,
    entry: &IdrkEntry,
    writer: &mut W,
    max_bytes: usize,
) -> Result<u64, ArchiveError> {
    if !entry.is_compressed() {
        let len = entry.data_end - entry.data_start;
        if len > max_bytes as u64 {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "IDRK",
                claimed: len,
                limit: max_bytes as u64,
            });
        }
        reader.seek(SeekFrom::Start(entry.data_start))?;
        let mut rem = len;
        let mut buf = vec![0u8; 64 * 1024];
        while rem > 0 {
            let n = rem.min(buf.len() as u64) as usize;
            reader.read_exact(&mut buf[..n])?;
            writer.write_all(&buf[..n])?;
            rem -= n as u64;
        }
        return Ok(len);
    }

    let is_new = (entry.flags & 0x400000) != 0;
    let is_lz4 = (entry.flags & 0x500000) == 0x500000;
    let mut a = entry.data_start;
    let mut total = 0u64;
    let mut comp_buf = Vec::new();
    while a.saturating_add(4) <= entry.data_end {
        let (cs, header_len) = if is_new {
            let h = read_bounded_vec(reader, "IDRK", a, 2, 2)?;
            (u16::from_le_bytes([h[0], h[1]]) as u64, 10u64)
        } else {
            let h = read_bounded_vec(reader, "IDRK", a, 4, 4)?;
            (u32::from_le_bytes(h.try_into().unwrap()) as u64, 4u64)
        };
        if cs == 0 {
            break;
        }
        a = a.checked_add(header_len).ok_or_else(|| ArchiveError::IntegerOverflow {
            format: "IDRK",
            detail: "chunk offset overflow".to_string(),
        })?;
        let next_a = checked_sub_range("IDRK", entry.data_end, a, cs)?;
        let max_chunk_in = IDRK_CHUNK_MAX_BYTES * 2;
        if cs > max_chunk_in as u64 {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "IDRK",
                claimed: cs,
                limit: max_chunk_in as u64,
            });
        }
        comp_buf.resize(cs as usize, 0);
        reader.seek(SeekFrom::Start(a))?;
        reader.read_exact(&mut comp_buf)?;

        let chunk = if is_lz4 {
            decompress_lz4_block_max(&comp_buf, IDRK_CHUNK_MAX_BYTES)?
        } else {
            decompress_to_vec_zlib_with_limit(&comp_buf, IDRK_CHUNK_MAX_BYTES).map_err(|e| {
                ArchiveError::CorruptData {
                    format: "IDRK",
                    detail: format!("zlib chunk error at {a:#x}: {e:?}"),
                }
            })?
        };
        total = total
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "IDRK",
                detail: "decoded length overflow".to_string(),
            })?;
        if total > max_bytes as u64 {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "IDRK",
                claimed: total,
                limit: max_bytes as u64,
            });
        }
        writer.write_all(&chunk)?;
        a = next_a;
    }
    Ok(total)
}

/// Decodes an `IDRK0000` entry into a `Vec<u8>`, enforcing `max_bytes`.
pub fn idrk_decode_to_vec<R: Read + Seek + ?Sized>(
    reader: &mut R,
    entry: &IdrkEntry,
    max_bytes: usize,
) -> Result<Vec<u8>, ArchiveError> {
    let cap = usize::try_from(entry.expanded_size)
        .unwrap_or(0)
        .min(max_bytes)
        .min(16 * 1024 * 1024);
    let mut out = Vec::new();
    let _ = out.try_reserve_exact(cap);
    idrk_decode_to_writer(reader, entry, &mut out, max_bytes)?;
    Ok(out)
}

/// Returns the expanded size if `d` starts with a valid KTGL chunked-zlib (`kt_gz`) header.
pub fn kt_gz_expanded_size(d: &[u8]) -> Option<usize> {
    if d.len() < 16 {
        return None;
    }
    let chunk = u32::from_le_bytes(d[0..4].try_into().unwrap()) as usize;
    let count = u32::from_le_bytes(d[4..8].try_into().unwrap()) as usize;
    let total = u32::from_le_bytes(d[8..12].try_into().unwrap()) as usize;
    (chunk >= 0x10000
        && chunk.is_power_of_two()
        && count > 0
        && count == total.div_ceil(chunk)
        && count <= (d.len() - 12) / 4)
        .then_some(total)
}

/// Decompresses a KTGL chunked-zlib (`kt_gz`) blob.
/// Returns `Ok(None)` when `d` is not a valid `kt_gz` stream.
pub fn decompress_kt_gz(d: &[u8], max_bytes: usize) -> Result<Option<Vec<u8>>, ArchiveError> {
    let Some(total) = kt_gz_expanded_size(d) else {
        return Ok(None);
    };
    if total > max_bytes {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "KTGL gz",
            claimed: total as u64,
            limit: max_bytes as u64,
        });
    }
    let chunk = u32::from_le_bytes(d[0..4].try_into().unwrap()) as usize;
    let count = total.div_ceil(chunk);
    let mut off = (12 + 4 * count).next_multiple_of(128);
    let mut out = Vec::new();
    out.try_reserve_exact(total)
        .map_err(|_| ArchiveError::SizeLimitExceeded {
            format: "KTGL gz",
            claimed: total as u64,
            limit: max_bytes as u64,
        })?;

    for i in 0..count {
        let sz = u32::from_le_bytes(d[12 + i * 4..16 + i * 4].try_into().unwrap()) as usize;
        let end = match off.checked_add(sz) {
            Some(e) if e <= d.len() => e,
            _ => return Ok(None),
        };
        let expected = chunk.min(total - i * chunk);
        if sz == expected {
            out.extend_from_slice(&d[off..end]);
        } else {
            if sz < 4 {
                return Ok(None);
            }
            let ln = u32::from_le_bytes(d[off..off + 4].try_into().unwrap()) as usize;
            let s_end = match off.checked_add(4).and_then(|s| s.checked_add(ln)) {
                Some(e) if e <= end => e,
                _ => return Ok(None),
            };
            let Ok(dec) = decompress_to_vec_zlib_with_limit(&d[off + 4..s_end], expected) else {
                return Ok(None);
            };
            if dec.len() != expected {
                return Ok(None);
            }
            out.extend_from_slice(&dec);
        }
        off = end.next_multiple_of(128);
    }
    Ok(Some(out))
}

fn inflate_kt_zl_chunk(stream: &[u8], out: &mut [u8]) -> Option<usize> {
    if stream.first() != Some(&0x78) || out.len() != KTGL_ZL_CHUNK_MAX_BYTES {
        return None;
    }
    let mut dec = DecompressorOxide::new();
    let mut in_pos = 0usize;
    let mut out_pos = 0usize;
    let flags = inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER
        | inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    loop {
        let (status, consumed, produced) =
            decompress(&mut dec, &stream[in_pos..], out, out_pos, flags);
        in_pos += consumed;
        out_pos += produced;
        if status == miniz_oxide::inflate::TINFLStatus::Done {
            break;
        }
        // Any remaining output past the 32 KiB chunk cap, or an incomplete stream, is invalid.
        if status == miniz_oxide::inflate::TINFLStatus::HasMoreOutput
            || (status as i32) < 0
            || (consumed == 0 && produced == 0)
        {
            return None;
        }
    }
    if in_pos != stream.len() || out_pos == 0 {
        return None;
    }
    Some(out_pos)
}

/// Decompresses a KTGL `.ZL_` chunked-zlib file: u32 total inflated length, then chunks of
/// a u32 stored length and one complete zlib stream (at most 32 KiB inflated each), ended
/// by a u32 zero at EOF. Returns `Ok(None)` when `d` is not in that exact form; a valid
/// file whose inflated length exceeds `max_bytes` returns `SizeLimitExceeded`.
pub fn decompress_kt_zl(d: &[u8], max_bytes: usize) -> Result<Option<Vec<u8>>, ArchiveError> {
    if d.len() < 8 {
        return Ok(None);
    }
    let total = u32::from_le_bytes(d[0..4].try_into().unwrap()) as usize;
    let keep = total <= max_bytes;
    let mut out = Vec::new();
    let mut chunk = vec![0u8; KTGL_ZL_CHUNK_MAX_BYTES];
    let mut o = 4usize;
    let mut got = 0usize;
    loop {
        let Some(header_end) = o.checked_add(4).filter(|&e| e <= d.len()) else {
            return Ok(None);
        };
        let n = u32::from_le_bytes(d[o..header_end].try_into().unwrap()) as usize;
        o = header_end;
        if n == 0 {
            break;
        }
        let Some(end) = o.checked_add(n).filter(|&e| e <= d.len()) else {
            return Ok(None);
        };
        let Some(part_len) = inflate_kt_zl_chunk(&d[o..end], &mut chunk) else {
            return Ok(None);
        };
        let Some(next_got) = got.checked_add(part_len) else {
            return Ok(None);
        };
        got = next_got;
        if got > total {
            return Ok(None);
        }
        if keep {
            out.try_reserve(part_len)
                .map_err(|_| ArchiveError::SizeLimitExceeded {
                    format: "KTGL zl",
                    claimed: total as u64,
                    limit: max_bytes as u64,
                })?;
            out.extend_from_slice(&chunk[..part_len]);
        }
        o = end;
    }
    if got != total || o != d.len() {
        return Ok(None);
    }
    if !keep {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "KTGL zl",
            claimed: total as u64,
            limit: max_bytes as u64,
        });
    }
    Ok(Some(out))
}

/// Entry descriptor from a self-indexed KTGL `.lnk` archive (`b0NN`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LnkEntry {
    pub offset: u64,
    pub expanded_size: u64,
    pub stored_size: u64,
    pub compressed: u64,
}

/// Reads the entry table of a self-indexed KTGL `.lnk` archive (`b0NN`).
/// Returns `Ok(None)` when `reader` is not in that format.
pub fn parse_lnk_entries_reader<R: Read + Seek>(
    reader: &mut R,
    total_len: u64,
    max_entries: usize,
) -> Result<Option<Vec<LnkEntry>>, ArchiveError> {
    if total_len < 32 {
        return Ok(None);
    }
    let h = read_bounded_vec(reader, "KTGL LNK", 0, 32, 32)?;
    if !h.starts_with(b"b0") {
        return Ok(None);
    }
    let count = u64::from_le_bytes(h[8..16].try_into().unwrap());
    let file_size = u64::from_le_bytes(h[16..24].try_into().unwrap());
    if count == 0 || file_size != total_len {
        return Ok(None);
    }
    if count > max_entries as u64 {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "KTGL LNK",
            claimed: count,
            limit: max_entries as u64,
        });
    }
    let table_bytes = count
        .checked_mul(32)
        .ok_or_else(|| ArchiveError::IntegerOverflow {
            format: "KTGL LNK",
            detail: "entry table size overflow".to_string(),
        })?;
    if checked_sub_range("KTGL LNK", total_len, 32, table_bytes).is_err() {
        return Ok(None);
    }
    let table = read_bounded_vec(reader, "KTGL LNK", 32, table_bytes, table_bytes as usize)?;
    let mut out = Vec::with_capacity(count as usize);
    for row in table.chunks_exact(32) {
        out.push(LnkEntry {
            offset: u64::from_le_bytes(row[0..8].try_into().unwrap()),
            expanded_size: u64::from_le_bytes(row[8..16].try_into().unwrap()),
            stored_size: u64::from_le_bytes(row[16..24].try_into().unwrap()),
            compressed: u64::from_le_bytes(row[24..32].try_into().unwrap()),
        });
    }
    Ok(Some(out))
}

/// Decompresses a compressed `.lnk` entry (16-byte aligned chunks, `0x8000` flag = zlib).
pub fn decompress_kt_lnk(
    d: &[u8],
    expected_len: usize,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, ArchiveError> {
    if expected_len > max_bytes {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "KTGL LNK",
            claimed: expected_len as u64,
            limit: max_bytes as u64,
        });
    }
    let mut out = Vec::new();
    out.try_reserve_exact(expected_len)
        .map_err(|_| ArchiveError::SizeLimitExceeded {
            format: "KTGL LNK",
            claimed: expected_len as u64,
            limit: max_bytes as u64,
        })?;
    let mut off = 0usize;
    while out.len() < expected_len {
        if off + 4 > d.len() {
            return Ok(None);
        }
        let u = u32::from_le_bytes(d[off..off + 4].try_into().unwrap());
        let s = (u & 0x7fff) as usize;
        off += 4;
        if (u >> 16) != 0 || s == 0 || off.checked_add(s).is_none_or(|e| e > d.len()) {
            return Ok(None);
        }
        let rem = expected_len - out.len();
        if (u & 0x8000) != 0 {
            let Ok(part) = decompress_to_vec_zlib_with_limit(&d[off..off + s], rem) else {
                return Ok(None);
            };
            out.extend_from_slice(&part);
        } else {
            if s > rem {
                return Ok(None);
            }
            out.extend_from_slice(&d[off..off + s]);
        }
        off = (off + s).next_multiple_of(16);
    }
    Ok((out.len() == expected_len).then_some(out))
}

/// Builds a synthetic `IDRK0000` entry (`mode`: `0` stored, `1` chunked zlib `0x100000`,
/// `2` new chunked zlib `0x400000`, `3` new chunked LZ4 `0x500000`).
pub fn build_idrk_entry(payload: &[u8], file_ktid: u32, type_ktid: u32, mode: u8) -> Vec<u8> {
    let (flags, body) = match mode {
        0 => (0u32, payload.to_vec()),
        1 => {
            let mut b = Vec::new();
            for chunk in payload.chunks(IDRK_CHUNK_MAX_BYTES) {
                let z = miniz_oxide::deflate::compress_to_vec_zlib(chunk, 6);
                b.extend_from_slice(&(z.len() as u32).to_le_bytes());
                b.extend_from_slice(&z);
            }
            b.extend_from_slice(&0u32.to_le_bytes());
            (0x100000u32, b)
        }
        2 => {
            let mut b = Vec::new();
            for chunk in payload.chunks(IDRK_CHUNK_MAX_BYTES) {
                let z = miniz_oxide::deflate::compress_to_vec_zlib(chunk, 6);
                b.extend_from_slice(&(z.len() as u16).to_le_bytes());
                b.extend_from_slice(&[0u8; 8]);
                b.extend_from_slice(&z);
            }
            b.extend_from_slice(&0u32.to_le_bytes());
            (0x400000u32, b)
        }
        3 => {
            let mut b = Vec::new();
            for chunk in payload.chunks(IDRK_CHUNK_MAX_BYTES) {
                let lz = crate::lz4_block::compress_lz4_block(chunk);
                b.extend_from_slice(&(lz.len() as u16).to_le_bytes());
                b.extend_from_slice(&[0u8; 8]);
                b.extend_from_slice(&lz);
            }
            b.extend_from_slice(&0u32.to_le_bytes());
            (0x500000u32, b)
        }
        _ => panic!("unsupported synthetic IDRK mode"),
    };
    let esz = (0x30 + body.len()) as u64;
    let csz = body.len() as u64;
    let mut out = Vec::with_capacity(esz as usize);
    out.extend_from_slice(&IDRK_MAGIC);
    out.extend_from_slice(&esz.to_le_bytes());
    out.extend_from_slice(&csz.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&file_ktid.to_le_bytes());
    out.extend_from_slice(&type_ktid.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&body);
    out
}

/// Builds a synthetic `kt_gz` chunked-zlib stream for tests.
pub fn build_kt_gz(payload: &[u8], chunk_size: usize) -> Vec<u8> {
    let count = payload.len().div_ceil(chunk_size).max(1);
    let mut parts = Vec::with_capacity(count);
    let mut sizes = Vec::with_capacity(count);
    for chunk in payload.chunks(chunk_size) {
        let z = miniz_oxide::deflate::compress_to_vec_zlib(chunk, 6);
        if z.len() + 4 < chunk.len() {
            let mut item = Vec::with_capacity(4 + z.len());
            item.extend_from_slice(&(z.len() as u32).to_le_bytes());
            item.extend_from_slice(&z);
            sizes.push(item.len() as u32);
            parts.push(item);
        } else {
            sizes.push(chunk.len() as u32);
            parts.push(chunk.to_vec());
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(&(chunk_size as u32).to_le_bytes());
    out.extend_from_slice(&(parts.len() as u32).to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    for s in sizes {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out.resize(out.len().next_multiple_of(128), 0);
    for p in parts {
        out.extend_from_slice(&p);
        out.resize(out.len().next_multiple_of(128), 0);
    }
    out
}

/// Builds a synthetic KTGL `.ZL_` chunked-zlib stream for tests.
pub fn build_kt_zl(payload: &[u8], chunk_size: usize) -> Vec<u8> {
    assert!(chunk_size > 0 && chunk_size <= KTGL_ZL_CHUNK_MAX_BYTES);
    let mut out = (payload.len() as u32).to_le_bytes().to_vec();
    for chunk in payload.chunks(chunk_size) {
        let z = miniz_oxide::deflate::compress_to_vec_zlib(chunk, 6);
        out.extend_from_slice(&(z.len() as u32).to_le_bytes());
        out.extend_from_slice(&z);
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn roundtrip_idrk_modes_and_pdrk_prefix() {
        let mut p = G2S_MAGIC.to_vec();
        p.extend_from_slice(&b"SHADER_CONTAINER_DATA_".repeat(50));

        let mut fdata = PDRK_MAGIC.to_vec();
        fdata.extend_from_slice(&0x10u64.to_le_bytes());
        for mode in [0u8, 1, 2, 3] {
            fdata.extend_from_slice(&build_idrk_entry(&p, 0x10 + mode as u32, 0x7bcd_279f, mode));
            fdata.resize(fdata.len().next_multiple_of(16), 0);
        }

        let len = fdata.len() as u64;
        let mut cur = Cursor::new(&fdata);
        let mut seen = Vec::new();
        scan_idrk_entries_reader(&mut cur, len, |r, e| {
            let head = idrk_read_head(r, e, 4)?;
            assert_eq!(head, b"_S2G");
            let dec = idrk_decode_to_vec(r, e, 1024 * 1024)?;
            seen.push((e.flags, dec));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen.len(), 4);
        assert_eq!(seen[0].1, p);
        assert_eq!(seen[1].1, p);
        assert_eq!(seen[2].1, p);
        assert_eq!(seen[3].1, p);
    }

    #[test]
    fn roundtrip_kt_gz_and_limits() {
        let payload = b"KTGL_SPKG_PAYLOAD_".repeat(5000);
        let gz = build_kt_gz(&payload, 0x10000);
        assert_eq!(decompress_kt_gz(&gz, 1024 * 1024).unwrap().unwrap(), payload);
        assert!(matches!(
            decompress_kt_gz(&gz, 1024),
            Err(ArchiveError::SizeLimitExceeded { format: "KTGL gz", .. })
        ));
    }

    #[test]
    fn roundtrip_kt_zl_chunks_and_limits() {
        let payload: Vec<u8> = (0..85_248u32).map(|i| (i % 251) as u8).collect();
        let zl = build_kt_zl(&payload, KTGL_ZL_CHUNK_MAX_BYTES);
        assert_eq!(
            decompress_kt_zl(&zl, payload.len()).unwrap().unwrap(),
            payload
        );
        let incompressible: Vec<u8> = (0..KTGL_ZL_CHUNK_MAX_BYTES as u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect();
        let zl_full = build_kt_zl(&incompressible, KTGL_ZL_CHUNK_MAX_BYTES);
        assert_eq!(
            decompress_kt_zl(&zl_full, KTGL_ZL_CHUNK_MAX_BYTES)
                .unwrap()
                .unwrap(),
            incompressible
        );
        assert_eq!(
            decompress_kt_zl(&build_kt_zl(b"", 0x4000), 0)
                .unwrap()
                .unwrap(),
            b""
        );
        assert!(matches!(
            decompress_kt_zl(&zl, 1024),
            Err(ArchiveError::SizeLimitExceeded {
                format: "KTGL zl",
                ..
            })
        ));
        // A malformed stream with a large leading length is still not this format.
        let mut malformed = (payload.len() as u32).to_le_bytes().to_vec();
        malformed.extend_from_slice(&0u32.to_le_bytes());
        assert!(decompress_kt_zl(&malformed, 1024).unwrap().is_none());
        let mut bad_chunk = (payload.len() as u32).to_le_bytes().to_vec();
        bad_chunk.extend_from_slice(&1u32.to_le_bytes());
        bad_chunk.push(0x78);
        assert!(decompress_kt_zl(&bad_chunk, 1024).unwrap().is_none());
    }

    #[test]
    fn malformed_kt_zl_is_rejected() {
        let payload: Vec<u8> = (0..64 * 1024).map(|i| (i % 251) as u8).collect();
        let good = build_kt_zl(&payload, 0x4000);
        let first_z_off = 8;
        let mut bad_zlib = good.clone();
        bad_zlib[first_z_off + 2] ^= 1;
        let mut bad_header = good.clone();
        bad_header[first_z_off] = 0x79;

        let z = miniz_oxide::deflate::compress_to_vec_zlib(&payload[..0x4000], 6);
        let mut trailing_zlib = (payload.len() as u32).to_le_bytes().to_vec();
        trailing_zlib.extend_from_slice(&((z.len() + 4) as u32).to_le_bytes());
        trailing_zlib.extend_from_slice(&z);
        trailing_zlib.extend_from_slice(b"junk");
        trailing_zlib.extend_from_slice(&good[4 + 4 + z.len()..]);

        let mut past_file = (payload.len() as u32).to_le_bytes().to_vec();
        past_file.extend_from_slice(&(good.len() as u32).to_le_bytes());
        past_file.extend_from_slice(&good[8..]);

        let mut total_large = good.clone();
        total_large[0..4].copy_from_slice(&((payload.len() as u32) + 1).to_le_bytes());
        let mut total_small = good.clone();
        total_small[0..4].copy_from_slice(&((payload.len() as u32) - 1).to_le_bytes());

        let mut no_terminator = good.clone();
        no_terminator.truncate(good.len() - 4);
        let mut trailing = good.clone();
        trailing.push(b'x');
        let mut truncated_chunk = good.clone();
        let len = truncated_chunk.len();
        truncated_chunk.truncate(len - 12);

        let over_z =
            miniz_oxide::deflate::compress_to_vec_zlib(&vec![0u8; KTGL_ZL_CHUNK_MAX_BYTES + 1], 6);
        let mut over_cap = ((KTGL_ZL_CHUNK_MAX_BYTES + 1) as u32)
            .to_le_bytes()
            .to_vec();
        over_cap.extend_from_slice(&(over_z.len() as u32).to_le_bytes());
        over_cap.extend_from_slice(&over_z);
        over_cap.extend_from_slice(&0u32.to_le_bytes());
        let mut data_after_zero = 1u32.to_le_bytes().to_vec();
        data_after_zero.extend_from_slice(&0u32.to_le_bytes());
        data_after_zero.push(b'x');
        let empty_z = miniz_oxide::deflate::compress_to_vec_zlib(b"", 6);
        let mut empty_chunk = 0u32.to_le_bytes().to_vec();
        empty_chunk.extend_from_slice(&(empty_z.len() as u32).to_le_bytes());
        empty_chunk.extend_from_slice(&empty_z);
        empty_chunk.extend_from_slice(&0u32.to_le_bytes());

        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("empty", Vec::new()),
            ("short", good[..4].to_vec()),
            ("no terminator", no_terminator),
            ("trailing bytes", trailing),
            ("truncated chunk", truncated_chunk),
            ("length past file", past_file),
            ("total too large", total_large),
            ("total too small", total_small),
            ("bad zlib", bad_zlib),
            ("bad header", bad_header),
            ("bytes after zlib stream", trailing_zlib),
            ("chunk over 32 KB", over_cap),
            ("chunk inflating to nothing", empty_chunk),
            ("claimed data after zero", data_after_zero),
        ];
        for (name, bad) in cases {
            assert!(
                decompress_kt_zl(&bad, 1024 * 1024).unwrap().is_none(),
                "{name} should be rejected"
            );
        }
    }
}
