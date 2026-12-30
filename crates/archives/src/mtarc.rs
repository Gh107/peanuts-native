// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Capcom MT Framework ARC (v7 0x90/0x50 and v9 0x54) streaming archive reader.
// Binary layouts refactored from Peanuts Native's packer/shader_split.py (mtarc_members).

use std::io::{Read, Seek};

use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};
use miniz_oxide::inflate::decompress_to_vec_zlib_with_limit;

use crate::error::ArchiveError;
use crate::scanner::{checked_sub_range, read_bounded_vec};

/// Magic of a Capcom MT Framework ARC archive.
pub const MTARC_MAGIC: [u8; 4] = *b"ARC\0";
/// Magic of an MT Framework shader package (`SPK\0`).
pub const MTSPK_MAGIC: [u8; 4] = *b"SPK\0";

/// Hard upper bound on MT Framework ARC entry count.
pub const DEFAULT_MAX_MTARC_ENTRIES: usize = 1_000_000;

/// Single member descriptor parsed from an MT Framework ARC archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MtArcEntry {
    pub path: String,
    pub stored_size: usize,
    pub size: usize,
    pub offset: u64,
    pub version: u16,
}

#[inline]
fn u32_le(d: &[u8], off: usize) -> Option<u32> {
    d.get(off..off + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

#[inline]
fn is_zlib_header(d: &[u8]) -> bool {
    d.len() >= 2
        && (d[0] & 0x0f) == 8
        && (d[0] >> 4) <= 7
        && ((d[0] as u16) * 256 + d[1] as u16) % 31 == 0
}

fn decode_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| b as char).collect()
}

fn is_printable_latin1(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| {
            let code = c as u32;
            (0x20..=0x7e).contains(&code) || code >= 0xa0
        })
}

fn inflate_exact_zlib(
    data: &[u8],
    expected: usize,
    max_bytes: usize,
    allow_trailing: bool,
) -> Result<Vec<u8>, ArchiveError> {
    if expected > max_bytes {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "MTARC",
            claimed: expected as u64,
            limit: max_bytes as u64,
        });
    }
    let mut dec = DecompressorOxide::new();
    let mut out = Vec::new();
    out.try_reserve_exact(expected)
        .map_err(|_| ArchiveError::SizeLimitExceeded {
            format: "MTARC",
            claimed: expected as u64,
            limit: max_bytes as u64,
        })?;
    out.resize(expected, 0);
    let mut in_pos = 0usize;
    let mut out_pos = 0usize;
    let flags = inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER
        | inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    loop {
        let (st, consumed, produced) =
            decompress(&mut dec, &data[in_pos..], &mut out, out_pos, flags);
        in_pos += consumed;
        out_pos += produced;
        if st == miniz_oxide::inflate::TINFLStatus::Done {
            break;
        }
        if (st as i32) < 0 {
            return Err(ArchiveError::CorruptData {
                format: "MTARC",
                detail: format!("incomplete or invalid ARC zlib stream ({st:?})"),
            });
        }
        if st == miniz_oxide::inflate::TINFLStatus::HasMoreOutput
            && out_pos == expected
            && consumed == 0
            && produced == 0
        {
            return Err(ArchiveError::CorruptData {
                format: "MTARC",
                detail: format!("ARC zlib stream expands past stated size ({expected:#x} bytes)"),
            });
        }
        if consumed == 0 && produced == 0 {
            return Err(ArchiveError::CorruptData {
                format: "MTARC",
                detail: format!("incomplete ARC zlib stream ({st:?})"),
            });
        }
    }
    let consumed = in_pos;
    let produced = out_pos;
    if !allow_trailing && consumed != data.len() {
        return Err(ArchiveError::CorruptData {
            format: "MTARC",
            detail: format!(
                "trailing data after ARC zlib stream ({consumed} of {})",
                data.len()
            ),
        });
    }
    if produced != expected {
        return Err(ArchiveError::UnexpectedEof {
            format: "MTARC",
            expected: expected as u64,
            decoded: produced as u64,
        });
    }
    out.truncate(produced);
    Ok(out)
}

fn parse_strict_v7(
    table: &[u8],
    count: usize,
    path_size: usize,
    total_size: u64,
) -> Option<Vec<MtArcEntry>> {
    let stride = path_size + 16;
    let mut end = 8u64.checked_add((stride as u64).checked_mul(count as u64)?)?;
    if end > total_size || table.len() < (stride * count) {
        return None;
    }
    let mut rows = Vec::with_capacity(count);
    for i in 0..count {
        let o = i * stride;
        let pbytes = &table[o..o + path_size];
        let nul = pbytes.iter().position(|&b| b == 0).unwrap_or(path_size);
        let path = decode_latin1(&pbytes[..nul]);
        let csz = u32_le(table, o + path_size + 4)? as usize;
        let usz = (u32_le(table, o + path_size + 8)? & 0x1fff_ffff) as usize;
        let off = u32_le(table, o + path_size + 12)? as u64;
        let row_end = off.checked_add(csz as u64)?;
        if !is_printable_latin1(&path) || off < end || row_end > total_size {
            return None;
        }
        rows.push(MtArcEntry {
            path: path.replace('\\', "/"),
            stored_size: csz,
            size: usz,
            offset: off,
            version: 7,
        });
        end = row_end;
    }
    Some(rows)
}

fn parse_wide_v7(table: &[u8], count: usize) -> Vec<MtArcEntry> {
    let mut rows = Vec::with_capacity(count);
    for i in 0..count {
        let o = i * 0x90;
        let pbytes = &table[o..o + 0x80];
        let nul = pbytes.iter().position(|&b| b == 0).unwrap_or(0x80);
        let path = decode_latin1(&pbytes[..nul]);
        let csz = u32_le(table, o + 0x84).unwrap() as usize;
        let usz = (u32_le(table, o + 0x88).unwrap() & 0x1fff_ffff) as usize;
        let off = u32_le(table, o + 0x8c).unwrap() as u64;
        rows.push(MtArcEntry {
            path: path.replace('\\', "/"),
            stored_size: csz,
            size: usz,
            offset: off,
            version: 7,
        });
    }
    rows
}

/// Bounded streaming reader over a Capcom MT Framework `ARC\0` archive (versions 7 and 9).
pub struct MtArcReader<R> {
    reader: R,
    total_size: u64,
    entries: Vec<MtArcEntry>,
}

impl<R: Read + Seek> MtArcReader<R> {
    /// Opens an MT Framework ARC archive using a default 512 MiB member probe budget.
    pub fn open(reader: R, total_size: u64) -> Result<Self, ArchiveError> {
        Self::open_with_limit(reader, total_size, 512 * 1024 * 1024)
    }

    /// Opens an MT Framework ARC archive, reading only its directory table and bounding
    /// any v7 wide-table decompression probe by `max_blob_bytes`.
    pub fn open_with_limit(
        mut reader: R,
        total_size: u64,
        max_blob_bytes: usize,
    ) -> Result<Self, ArchiveError> {
        if total_size < 8 {
            return Err(ArchiveError::TruncatedHeader {
                format: "MTARC",
                expected: 8,
                actual: total_size as usize,
            });
        }
        let head = read_bounded_vec(&mut reader, "MTARC", 0, 8, 8)?;
        if head[..4] != MTARC_MAGIC {
            return Err(ArchiveError::InvalidMagic {
                format: "MTARC",
                found: head[..4].try_into().unwrap(),
            });
        }
        let ver = u16::from_le_bytes([head[4], head[5]]);
        let count = u16::from_le_bytes([head[6], head[7]]) as usize;
        if !matches!(ver, 7 | 9) {
            return Err(ArchiveError::UnsupportedCodec {
                format: "MTARC",
                codec: ver.min(255) as u8,
            });
        }
        if count > DEFAULT_MAX_MTARC_ENTRIES {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "MTARC",
                claimed: count as u64,
                limit: DEFAULT_MAX_MTARC_ENTRIES as u64,
            });
        }
        if count == 0 {
            return Ok(Self {
                reader,
                total_size,
                entries: Vec::new(),
            });
        }

        let entries = if ver == 9 {
            let stride = 0x54u64;
            let table_bytes = (count as u64).checked_mul(stride).ok_or_else(|| {
                ArchiveError::IntegerOverflow {
                    format: "MTARC",
                    detail: format!("v9 entry count {count} * 0x54 overflows u64"),
                }
            })?;
            let table_end = checked_sub_range("MTARC", total_size, 8, table_bytes)?;
            let table = read_bounded_vec(&mut reader, "MTARC", 8, table_bytes, 64 * 1024 * 1024)?;
            let mut rows = Vec::with_capacity(count);
            for i in 0..count {
                let o = i * 0x54;
                let pbytes = &table[o..o + 64];
                let nul = pbytes.iter().position(|&b| b == 0).unwrap_or(64);
                let path = decode_latin1(&pbytes[..nul]).replace('\\', "/");
                let stored = u32_le(&table, o + 68).unwrap() as usize;
                let size = u32_le(&table, o + 72).unwrap() as usize;
                let off = u32_le(&table, o + 80).unwrap() as u64;
                if stored == 0 && size == 0 && off == 0 {
                    rows.push(MtArcEntry {
                        path,
                        stored_size: 0,
                        size: 0,
                        offset: 0,
                        version: 9,
                    });
                    continue;
                }
                if off < table_end {
                    return Err(ArchiveError::OutOfBounds {
                        format: "MTARC",
                        detail: format!(
                            "v9 member {path} offset {off:#x} overlaps directory end {table_end:#x}"
                        ),
                    });
                }
                checked_sub_range("MTARC", total_size, off, stored as u64)?;
                rows.push(MtArcEntry {
                    path,
                    stored_size: stored,
                    size,
                    offset: off,
                    version: 9,
                });
            }
            rows
        } else {
            // Try strict 0x90 (128-byte path), then wide 0x90 if valid, then strict 0x50 (64-byte path).
            let wide_bytes = (count as u64) * 0x90;
            let short_bytes = (count as u64) * 0x50;
            let mut chosen = None;
            if 8u64.saturating_add(wide_bytes) <= total_size {
                let table =
                    read_bounded_vec(&mut reader, "MTARC", 8, wide_bytes, 64 * 1024 * 1024)?;
                chosen = parse_strict_v7(&table, count, 128, total_size);
                if chosen.is_none() {
                    let wide_rows = parse_wide_v7(&table, count);
                    let all_zero = wide_rows
                        .iter()
                        .all(|e| e.stored_size == 0 && e.size == 0 && e.offset == 0);
                    let wide_ok = !all_zero
                        && wide_rows.iter().all(|e| {
                            if checked_sub_range(
                                "MTARC",
                                total_size,
                                e.offset,
                                e.stored_size as u64,
                            )
                            .is_err()
                            {
                                return false;
                            }
                            if e.stored_size == e.size {
                                return true;
                            }
                            let Ok(raw) = read_bounded_vec(
                                &mut reader,
                                "MTARC",
                                e.offset,
                                e.stored_size as u64,
                                max_blob_bytes,
                            ) else {
                                return false;
                            };
                            e.size <= max_blob_bytes
                                && decompress_to_vec_zlib_with_limit(&raw, e.size.max(1))
                                    .is_ok_and(|out| out.len() == e.size)
                        });
                    if wide_ok {
                        chosen = Some(wide_rows);
                    }
                }
            }
            if chosen.is_none() && 8u64.saturating_add(short_bytes) <= total_size {
                let table =
                    read_bounded_vec(&mut reader, "MTARC", 8, short_bytes, 64 * 1024 * 1024)?;
                chosen = parse_strict_v7(&table, count, 64, total_size);
            }
            chosen.ok_or_else(|| ArchiveError::CorruptData {
                format: "MTARC",
                detail: "no consistent ARC v7 entry layout (0x90 or 0x50)".to_string(),
            })?
        };

        Ok(Self {
            reader,
            total_size,
            entries,
        })
    }

    /// Returns the parsed member descriptors.
    #[inline]
    pub fn entries(&self) -> &[MtArcEntry] {
        &self.entries
    }

    /// Reads and decompresses a single member entry, enforcing `max_bytes`.
    pub fn read_entry(
        &mut self,
        entry: &MtArcEntry,
        max_bytes: usize,
    ) -> Result<Vec<u8>, ArchiveError> {
        if entry.size > max_bytes {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "MTARC",
                claimed: entry.size as u64,
                limit: max_bytes as u64,
            });
        }
        if entry.stored_size == 0 && entry.size == 0 {
            return Ok(Vec::new());
        }
        checked_sub_range(
            "MTARC",
            self.total_size,
            entry.offset,
            entry.stored_size as u64,
        )?;
        let raw = read_bounded_vec(
            &mut self.reader,
            "MTARC",
            entry.offset,
            entry.stored_size as u64,
            max_bytes,
        )?;
        let out = if entry.version == 9 {
            if entry.stored_size != entry.size {
                inflate_exact_zlib(&raw, entry.size, max_bytes, true)?
            } else if is_zlib_header(&raw) {
                match inflate_exact_zlib(&raw, entry.size, max_bytes, false) {
                    Ok(inflated) => inflated,
                    Err(_) => raw,
                }
            } else {
                raw
            }
        } else if entry.stored_size == entry.size {
            raw
        } else {
            let dec = decompress_to_vec_zlib_with_limit(&raw, max_bytes).map_err(|e| {
                ArchiveError::CorruptData {
                    format: "MTARC",
                    detail: format!("member {} zlib failed: {e:?}", entry.path),
                }
            })?;
            if dec.len() != entry.size {
                return Err(ArchiveError::UnexpectedEof {
                    format: "MTARC",
                    expected: entry.size as u64,
                    decoded: dec.len() as u64,
                });
            }
            dec
        };
        if out.len() != entry.size {
            return Err(ArchiveError::UnexpectedEof {
                format: "MTARC",
                expected: entry.size as u64,
                decoded: out.len() as u64,
            });
        }
        Ok(out)
    }
}

/// Builds a synthetic MT Framework ARC v7 (0x90 or 0x50) archive for unit tests.
pub fn build_mtarc_v7(path_size: usize, members: &[(&str, &[u8], bool)]) -> Vec<u8> {
    assert!(path_size == 64 || path_size == 128);
    let stride = path_size + 16;
    let mut out = vec![0u8; 8 + stride * members.len()];
    out[0..4].copy_from_slice(&MTARC_MAGIC);
    out[4..6].copy_from_slice(&7u16.to_le_bytes());
    out[6..8].copy_from_slice(&(members.len() as u16).to_le_bytes());
    for (i, &(path, data, compress)) in members.iter().enumerate() {
        let off = out.len() as u32;
        let stored = if compress {
            miniz_oxide::deflate::compress_to_vec_zlib(data, 6)
        } else {
            data.to_vec()
        };
        out.extend_from_slice(&stored);
        let o = 8 + i * stride;
        let pb = path.as_bytes();
        let copy_len = pb.len().min(path_size - 1);
        out[o..o + copy_len].copy_from_slice(&pb[..copy_len]);
        out[o + path_size + 4..o + path_size + 8]
            .copy_from_slice(&(stored.len() as u32).to_le_bytes());
        out[o + path_size + 8..o + path_size + 12]
            .copy_from_slice(&(data.len() as u32).to_le_bytes());
        out[o + path_size + 12..o + path_size + 16].copy_from_slice(&off.to_le_bytes());
    }
    out
}

/// Builds a synthetic MT Framework ARC v9 (0x54) archive for unit tests.
pub fn build_mtarc_v9(members: &[(&str, &[u8], bool)]) -> Vec<u8> {
    let stride = 0x54;
    let mut out = vec![0u8; 8 + stride * members.len()];
    out[0..4].copy_from_slice(&MTARC_MAGIC);
    out[4..6].copy_from_slice(&9u16.to_le_bytes());
    out[6..8].copy_from_slice(&(members.len() as u16).to_le_bytes());
    for (i, &(path, data, compress)) in members.iter().enumerate() {
        let stored = if compress {
            miniz_oxide::deflate::compress_to_vec_zlib(data, 6)
        } else {
            data.to_vec()
        };
        let off = if data.is_empty() && !compress {
            0
        } else {
            out.len() as u32
        };
        out.extend_from_slice(&stored);
        let o = 8 + i * stride;
        let pb = path.as_bytes();
        let copy_len = pb.len().min(63);
        out[o..o + copy_len].copy_from_slice(&pb[..copy_len]);
        out[o + 68..o + 72].copy_from_slice(&(stored.len() as u32).to_le_bytes());
        out[o + 72..o + 76].copy_from_slice(&(data.len() as u32).to_le_bytes());
        out[o + 76..o + 80].copy_from_slice(&2u32.to_le_bytes());
        out[o + 80..o + 84].copy_from_slice(&off.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn roundtrip_v7_wide_short_and_v9() {
        let raw_payload = b"hello-mtarc-payload-0123456789abcdef-0123456789abcdef";
        for path_size in [128usize, 64] {
            let arc = build_mtarc_v7(
                path_size,
                &[
                    (r"sc\NX_64\root", raw_payload, true),
                    ("plain.bin", b"rawdata", false),
                ],
            );
            let total = arc.len() as u64;
            let mut r = MtArcReader::open(Cursor::new(arc), total).unwrap();
            let ents = r.entries().to_vec();
            assert_eq!(ents.len(), 2);
            assert_eq!(ents[0].path, "sc/NX_64/root");
            assert_eq!(r.read_entry(&ents[0], 1024).unwrap(), raw_payload);
            assert_eq!(r.read_entry(&ents[1], 1024).unwrap(), b"rawdata");
        }

        let arc9 = build_mtarc_v9(&[
            (r"sc\NX_64\Game", raw_payload, true),
            ("empty.bin", b"", false),
        ]);
        let total9 = arc9.len() as u64;
        let mut r9 = MtArcReader::open(Cursor::new(arc9), total9).unwrap();
        let ents9 = r9.entries().to_vec();
        assert_eq!(ents9.len(), 2);
        assert_eq!(r9.read_entry(&ents9[0], 1024).unwrap(), raw_payload);
        assert_eq!(r9.read_entry(&ents9[1], 1024).unwrap(), b"");
    }

    #[test]
    fn inflate_v9_handles_large_backreferences_and_rejects_overflow() {
        // 80 KiB payload with a repeating 28 KiB motif so zlib emits back-references > 16 KiB.
        let mut large = Vec::with_capacity(80 * 1024);
        let mut state: u32 = 0x1357_9bdf;
        let mut motif = Vec::with_capacity(28 * 1024);
        for _ in 0..(28 * 1024) {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            motif.push((state >> 24) as u8);
        }
        while large.len() < 80 * 1024 {
            let take = (80 * 1024 - large.len()).min(motif.len());
            large.extend_from_slice(&motif[..take]);
        }
        let arc9 = build_mtarc_v9(&[(r"sc\NX_64\large", &large, true)]);
        let total = arc9.len() as u64;
        let mut r = MtArcReader::open(Cursor::new(arc9), total).unwrap();
        let ent = r.entries()[0].clone();
        assert_eq!(r.read_entry(&ent, 1 << 20).unwrap(), large);

        // Overflow: stream expands past stated `entry.size`.
        let comp = miniz_oxide::deflate::compress_to_vec_zlib(&large, 6);
        assert!(matches!(
            inflate_exact_zlib(&comp, large.len() - 16, 1 << 20, true),
            Err(ArchiveError::CorruptData {
                format: "MTARC",
                ..
            })
        ));
    }

    #[test]
    fn rejects_unknown_version_and_smash_magic() {
        let mut bad = build_mtarc_v7(128, &[]);
        bad[4..6].copy_from_slice(&8u16.to_le_bytes());
        let len = bad.len() as u64;
        assert!(MtArcReader::open(Cursor::new(bad), len).is_err());

        // Smash Bros .arc magic must NOT match MTARC.
        let smash = 0xabcd_ef98_7654_3210u64.to_le_bytes();
        assert!(matches!(
            MtArcReader::open(Cursor::new(smash.as_slice()), smash.len() as u64),
            Err(ArchiveError::InvalidMagic {
                format: "MTARC",
                ..
            })
        ));
    }
}
