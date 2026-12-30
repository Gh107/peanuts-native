// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// NintendoWare Bezel Engine archive (SCNE / ASST) streaming reader.
// Supports both Bezel Engine 1.x pointer arrays (0x30-byte ASST) and 2.9 inline arrays (0x48-byte ASST).
// Binary layouts refactored from Peanuts Native's packer/shader_split.py (bea_members).

use std::io::{Read, Seek};

use crate::error::ArchiveError;
use crate::scanner::{checked_sub_range, read_bounded_vec};
use crate::zstd_dec::{ZSTD_MAGIC, decompress_slice_with_limit};

/// Magic of a NintendoWare Bezel Engine archive (`.bea`).
pub const BEA_MAGIC: [u8; 4] = *b"SCNE";
/// Magic of a Bezel Engine archive entry descriptor.
pub const ASST_MAGIC: [u8; 4] = *b"ASST";

/// Hard upper bound on `.bea` entry count.
pub const DEFAULT_MAX_BEA_ENTRIES: usize = 1_000_000;
/// Hard upper bound on a single `.bea` entry name length.
const MAX_BEA_NAME_BYTES: usize = 65_536;
/// Hard upper bound on cumulative decoded entry name bytes across one `.bea` archive.
const MAX_BEA_TOTAL_NAME_BYTES: usize = 64 * 1024 * 1024;

/// Single entry descriptor inside a `.bea` (`SCNE`) archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BeaEntry {
    pub path: String,
    pub data_offset: u64,
    pub stored_size: u64,
    pub size: u64,
}

/// Bounded streaming reader over a NintendoWare Bezel Engine `.bea` (`SCNE`) archive.
pub struct BeaReader<R> {
    reader: R,
    total_size: u64,
    entries: Vec<BeaEntry>,
}

impl<R: Read + Seek> BeaReader<R> {
    /// Opens a `.bea` archive and validates all `ASST` entry descriptors with checked arithmetic.
    pub fn open(mut reader: R, total_size: u64) -> Result<Self, ArchiveError> {
        if total_size < 0x30 {
            return Err(ArchiveError::TruncatedHeader {
                format: "BEA",
                expected: 0x30,
                actual: total_size as usize,
            });
        }
        let head = read_bounded_vec(&mut reader, "BEA", 0, 0x30, 0x30)?;
        if head[..4] != BEA_MAGIC {
            return Err(ArchiveError::InvalidMagic {
                format: "BEA",
                found: head[..4].try_into().unwrap(),
            });
        }
        let count_u64 = u64::from_le_bytes(head[0x20..0x28].try_into().unwrap());
        let arr = u64::from_le_bytes(head[0x28..0x30].try_into().unwrap());
        if count_u64 > DEFAULT_MAX_BEA_ENTRIES as u64 {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "BEA",
                claimed: count_u64,
                limit: DEFAULT_MAX_BEA_ENTRIES as u64,
            });
        }
        let count = count_u64 as usize;
        if count == 0 {
            return Ok(Self {
                reader,
                total_size,
                entries: Vec::new(),
            });
        }

        checked_sub_range("BEA", total_size, arr, 4)?;
        let probe = read_bounded_vec(&mut reader, "BEA", arr, 4, 4)?;
        let inline = probe == ASST_MAGIC;

        let min_entry_bytes = if inline { 0x2cu64 } else { 8u64 };
        let min_table_bytes = (count as u64).checked_mul(min_entry_bytes).ok_or_else(|| {
            ArchiveError::IntegerOverflow {
                format: "BEA",
                detail: format!("entry count {count} * {min_entry_bytes} overflows u64"),
            }
        })?;
        checked_sub_range("BEA", total_size, arr, min_table_bytes)?;

        let mut entries = Vec::new();
        entries
            .try_reserve_exact(count)
            .map_err(|_| ArchiveError::SizeLimitExceeded {
                format: "BEA",
                claimed: count as u64,
                limit: DEFAULT_MAX_BEA_ENTRIES as u64,
            })?;
        let mut total_name_bytes = 0usize;
        let mut name_cache: std::collections::HashMap<u64, std::sync::Arc<str>> =
            std::collections::HashMap::new();
        let mut cur = arr;
        for i in 0..count {
            let o = if inline {
                cur
            } else {
                let ptr_off = arr.checked_add((i as u64) * 8).ok_or_else(|| {
                    ArchiveError::IntegerOverflow {
                        format: "BEA",
                        detail: format!("entry {i} pointer offset overflow"),
                    }
                })?;
                checked_sub_range("BEA", total_size, ptr_off, 8)?;
                let pb = read_bounded_vec(&mut reader, "BEA", ptr_off, 8, 8)?;
                u64::from_le_bytes(pb.try_into().unwrap())
            };

            checked_sub_range("BEA", total_size, o, 0x20)?;
            let eh = read_bounded_vec(&mut reader, "BEA", o, 0x20, 0x20)?;
            if eh[..4] != ASST_MAGIC {
                return Err(ArchiveError::CorruptData {
                    format: "BEA",
                    detail: format!("entry {i} @{o:#x} is not an ASST entry"),
                });
            }
            let size = if inline {
                u32::from_le_bytes(eh[4..8].try_into().unwrap()) as u64
            } else {
                0x30
            };
            if !(0x2c..=0x1000).contains(&size) {
                return Err(ArchiveError::CorruptData {
                    format: "BEA",
                    detail: format!("entry {i} @{o:#x} has invalid ASST size {size:#x}"),
                });
            }
            let csz = u32::from_le_bytes(eh[0x14..0x18].try_into().unwrap()) as u64;
            let usz = u32::from_le_bytes(eh[0x18..0x1c].try_into().unwrap()) as u64;
            let tail_off =
                o.checked_add(size - 0x10)
                    .ok_or_else(|| ArchiveError::IntegerOverflow {
                        format: "BEA",
                        detail: format!("entry {i} tail offset overflow"),
                    })?;
            checked_sub_range("BEA", total_size, tail_off, 0x10)?;
            let tail = read_bounded_vec(&mut reader, "BEA", tail_off, 0x10, 0x10)?;
            let data_offset = u64::from_le_bytes(tail[0..8].try_into().unwrap());
            let name_off = u64::from_le_bytes(tail[8..16].try_into().unwrap());
            if inline {
                cur = o
                    .checked_add(size)
                    .ok_or_else(|| ArchiveError::IntegerOverflow {
                        format: "BEA",
                        detail: format!("inline cursor overflow after entry {i}"),
                    })?;
            }

            checked_sub_range("BEA", total_size, data_offset, csz)?;
            let path = if let Some(cached) = name_cache.get(&name_off) {
                cached.to_string()
            } else {
                checked_sub_range("BEA", total_size, name_off, 2)?;
                let nl_bytes = read_bounded_vec(&mut reader, "BEA", name_off, 2, 2)?;
                let name_len = u16::from_le_bytes([nl_bytes[0], nl_bytes[1]]) as usize;
                if name_len > MAX_BEA_NAME_BYTES {
                    return Err(ArchiveError::SizeLimitExceeded {
                        format: "BEA",
                        claimed: name_len as u64,
                        limit: MAX_BEA_NAME_BYTES as u64,
                    });
                }
                let next_total = total_name_bytes.saturating_add(name_len);
                if next_total > MAX_BEA_TOTAL_NAME_BYTES {
                    return Err(ArchiveError::SizeLimitExceeded {
                        format: "BEA",
                        claimed: next_total as u64,
                        limit: MAX_BEA_TOTAL_NAME_BYTES as u64,
                    });
                }
                let name_data_off =
                    name_off
                        .checked_add(2)
                        .ok_or_else(|| ArchiveError::IntegerOverflow {
                            format: "BEA",
                            detail: format!("entry {i} name data offset overflow"),
                        })?;
                checked_sub_range("BEA", total_size, name_data_off, name_len as u64)?;
                let nb = read_bounded_vec(
                    &mut reader,
                    "BEA",
                    name_data_off,
                    name_len as u64,
                    MAX_BEA_NAME_BYTES,
                )?;
                total_name_bytes = next_total;
                let s: std::sync::Arc<str> = String::from_utf8_lossy(&nb).into_owned().into();
                let owned = s.to_string();
                name_cache.insert(name_off, s);
                owned
            };
            entries.push(BeaEntry {
                path,
                data_offset,
                stored_size: csz,
                size: usz,
            });
        }

        Ok(Self {
            reader,
            total_size,
            entries,
        })
    }

    /// Returns the parsed `ASST` entries.
    #[inline]
    pub fn entries(&self) -> &[BeaEntry] {
        &self.entries
    }

    /// Reads and (when Zstd-framed) decompresses a single entry, verifying its exact length.
    pub fn read_entry(
        &mut self,
        entry: &BeaEntry,
        max_bytes: usize,
    ) -> Result<Vec<u8>, ArchiveError> {
        if entry.size > max_bytes as u64 {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "BEA",
                claimed: entry.size,
                limit: max_bytes as u64,
            });
        }
        checked_sub_range("BEA", self.total_size, entry.data_offset, entry.stored_size)?;
        let raw = read_bounded_vec(
            &mut self.reader,
            "BEA",
            entry.data_offset,
            entry.stored_size,
            max_bytes,
        )?;
        let data = if raw.starts_with(&ZSTD_MAGIC) {
            decompress_slice_with_limit(&raw, entry.size as usize)?
        } else {
            raw
        };
        if data.len() as u64 != entry.size {
            return Err(ArchiveError::UnexpectedEof {
                format: "BEA",
                expected: entry.size,
                decoded: data.len() as u64,
            });
        }
        Ok(data)
    }
}

/// Builds a synthetic `.bea` (`SCNE`) archive for unit tests (`inline == false` for 0x30 pointer
/// array, `inline == true` for 0x48 inline array). Each tuple is `(path, stored_bytes, raw_size)`.
pub fn build_bea(inline: bool, members: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut out = vec![0u8; 0x30];
    out[0..4].copy_from_slice(&BEA_MAGIC);
    out[0x20..0x28].copy_from_slice(&(members.len() as u64).to_le_bytes());
    out[0x28..0x30].copy_from_slice(&0x30u64.to_le_bytes());

    let entry_size = if inline { 0x48usize } else { 0x30usize };
    let mut entry_offs = Vec::with_capacity(members.len());
    if !inline {
        out.resize(0x30 + members.len() * 8, 0);
        for i in 0..members.len() {
            let eo = out.len();
            entry_offs.push(eo);
            out.resize(eo + entry_size, 0);
            out[0x30 + i * 8..0x30 + i * 8 + 8].copy_from_slice(&(eo as u64).to_le_bytes());
        }
    } else {
        for _ in 0..members.len() {
            entry_offs.push(out.len());
            out.resize(out.len() + entry_size, 0);
        }
    }

    for (i, &(path, stored, raw_len)) in members.iter().enumerate() {
        let name_off = out.len() as u64;
        out.extend_from_slice(&(path.len() as u16).to_le_bytes());
        out.extend_from_slice(path.as_bytes());
        let data_off = out.len() as u64;
        out.extend_from_slice(stored);

        let eo = entry_offs[i];
        out[eo..eo + 4].copy_from_slice(&ASST_MAGIC);
        out[eo + 4..eo + 8].copy_from_slice(&(entry_size as u32).to_le_bytes());
        out[eo + 0x14..eo + 0x18].copy_from_slice(&(stored.len() as u32).to_le_bytes());
        out[eo + 0x18..eo + 0x1c].copy_from_slice(&raw_len.to_le_bytes());
        out[eo + entry_size - 0x10..eo + entry_size - 0x08]
            .copy_from_slice(&data_off.to_le_bytes());
        out[eo + entry_size - 0x08..eo + entry_size].copy_from_slice(&name_off.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn zstd_raw_frame(payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(payload.len() + 16);
        out.extend_from_slice(&ZSTD_MAGIC);
        out.push(0x00);
        out.push(0x40);
        let header = ((payload.len() as u32) << 3) | 1;
        out.extend_from_slice(&header.to_le_bytes()[..3]);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn roundtrip_pointer_and_inline_asst() {
        let raw = b"BNSH-synthetic-entry-data";
        let z = zstd_raw_frame(raw);
        for inline in [false, true] {
            let bea = build_bea(
                inline,
                &[
                    ("shaders/a.bfsha", &z, raw.len() as u32),
                    ("raw.bin", b"abcd", 4),
                ],
            );
            let total = bea.len() as u64;
            let mut r = BeaReader::open(Cursor::new(bea), total).unwrap();
            let ents = r.entries().to_vec();
            assert_eq!(ents.len(), 2);
            assert_eq!(ents[0].path, "shaders/a.bfsha");
            assert_eq!(r.read_entry(&ents[0], 1024).unwrap(), raw);
            assert_eq!(r.read_entry(&ents[1], 1024).unwrap(), b"abcd");
        }
    }

    #[test]
    fn rejects_bad_asst_and_truncated() {
        let mut bad = build_bea(false, &[("a", b"xy", 2)]);
        let eo = u64::from_le_bytes(bad[0x30..0x38].try_into().unwrap()) as usize;
        bad[eo..eo + 4].copy_from_slice(b"NOPE");
        let len = bad.len() as u64;
        assert!(BeaReader::open(Cursor::new(bad), len).is_err());

        assert!(BeaReader::open(Cursor::new(b"SCNE".as_slice()), 4).is_err());
    }
}
