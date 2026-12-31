// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Capcom RE Engine PAK (KPKA v4) streaming archive reader (plain and KPKA_BLOCKS).
// Binary layouts refactored from Peanuts Native's packer/shader_split.py (kpka_entries, kpka_blocks, kpka_data).

use std::io::{Read, Seek};

use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};
use miniz_oxide::inflate::decompress_to_vec_with_limit;

use crate::error::ArchiveError;
use crate::scanner::{checked_sub_range, read_bounded_vec};
use crate::zstd_dec::{decompress_prefix_with_limit, decompress_slice_with_limit};

/// Magic of a Capcom RE Engine PAK archive.
pub const KPKA_MAGIC: [u8; 4] = *b"KPKA";
/// Header feature flag: a block table follows the entry table.
pub const KPKA_BLOCKS: u16 = 0x20;
/// Entry attribute bit: entry data is stored in block table chunks.
pub const KPKA_IN_BLOCKS: u64 = 0x0100_0000;

/// Hard upper bound on KPKA entry count to prevent OOM.
pub const DEFAULT_MAX_KPKA_ENTRIES: usize = 2_000_000;
/// Hard upper bound on KPKA block table count.
pub const DEFAULT_MAX_KPKA_BLOCKS: usize = 4_000_000;

/// Optional block decoder callback for Oodle-compressed KPKA entries (`attr & 0xf == 3`).
pub type KpkaOodleDecoder<'a> =
    &'a mut (dyn FnMut(&[u8], &mut [u8]) -> std::io::Result<usize> + Send + Sync);

/// Single 0x30-byte KPKA v4 entry record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KpkaEntry {
    pub hash: u64,
    pub offset: u64,
    pub stored_size: u64,
    pub size: u64,
    pub attr: u64,
}

impl KpkaEntry {
    /// Compression kind in attribute bits 0..4 (0=raw, 1=deflate, 2=zstd, 3=oodle).
    #[inline]
    pub fn compression(&self) -> u8 {
        (self.attr & 0x0f) as u8
    }

    /// Returns `true` when this entry uses the archive's block table.
    #[inline]
    pub fn is_blocked(&self) -> bool {
        (self.attr & KPKA_IN_BLOCKS) != 0
    }
}

/// Optional block table present when header feature `KPKA_BLOCKS` (0x20) is set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KpkaBlockTable {
    pub block_size: u32,
    /// `(file_offset_42bit, stored_length_22bit)` per block.
    pub blocks: Vec<(u64, u32)>,
}

fn inflate_raw_prefix(raw: &[u8], want: usize) -> Result<Vec<u8>, ArchiveError> {
    if want == 0 {
        return Ok(Vec::new());
    }
    let mut dec = DecompressorOxide::new();
    let mut out = vec![0u8; want];
    let mut in_pos = 0usize;
    let mut out_pos = 0usize;
    loop {
        let flags = inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF
            | if in_pos < raw.len() {
                inflate_flags::TINFL_FLAG_HAS_MORE_INPUT
            } else {
                0
            };
        let (status, consumed, produced) =
            decompress(&mut dec, &raw[in_pos..], &mut out[out_pos..], 0, flags);
        in_pos += consumed;
        out_pos += produced;
        if out_pos >= want {
            break;
        }
        let code = status as i32;
        if code < 0 {
            return Err(ArchiveError::CorruptData {
                format: "KPKA",
                detail: format!("raw deflate prefix failed: {status:?}"),
            });
        }
        if code == 0 || (consumed == 0 && produced == 0) {
            break;
        }
    }
    out.truncate(out_pos);
    Ok(out)
}

/// Bounded streaming reader over a Capcom RE Engine `KPKA` v4 archive.
pub struct KpkaReader<R> {
    reader: R,
    total_size: u64,
    entries: Vec<KpkaEntry>,
    block_table: Option<KpkaBlockTable>,
}

impl<R: Read + Seek> KpkaReader<R> {
    /// Opens a `KPKA` v4 archive and parses only its header, entry table, and optional block table.
    pub fn open(mut reader: R, total_size: u64) -> Result<Self, ArchiveError> {
        if total_size < 16 {
            return Err(ArchiveError::TruncatedHeader {
                format: "KPKA",
                expected: 16,
                actual: total_size as usize,
            });
        }
        let head = read_bounded_vec(&mut reader, "KPKA", 0, 16, 16)?;
        if head[..4] != KPKA_MAGIC {
            return Err(ArchiveError::InvalidMagic {
                format: "KPKA",
                found: head[..4].try_into().unwrap(),
            });
        }
        let ver = head[4];
        let feat = u16::from_le_bytes([head[6], head[7]]);
        let count = u32::from_le_bytes([head[8], head[9], head[10], head[11]]) as usize;
        if ver != 4 || (feat & !KPKA_BLOCKS) != 0 {
            return Err(ArchiveError::CorruptData {
                format: "KPKA",
                detail: format!("unsupported PAK version {ver} features {feat:#x}"),
            });
        }
        if count > DEFAULT_MAX_KPKA_ENTRIES {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "KPKA",
                claimed: count as u64,
                limit: DEFAULT_MAX_KPKA_ENTRIES as u64,
            });
        }
        let table_bytes =
            (count as u64)
                .checked_mul(0x30)
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: "KPKA",
                    detail: format!("entry count {count} * 0x30 overflows u64"),
                })?;
        let table_end = checked_sub_range("KPKA", total_size, 16, table_bytes)?;
        let table_max = (DEFAULT_MAX_KPKA_ENTRIES * 0x30).min(usize::MAX / 2);
        let raw_table = read_bounded_vec(&mut reader, "KPKA", 16, table_bytes, table_max)?;

        let mut entries = Vec::with_capacity(count);
        for i in 0..count {
            let o = i * 0x30;
            let u64_at = |off: usize| -> u64 {
                u64::from_le_bytes(raw_table[o + off..o + off + 8].try_into().unwrap())
            };
            let hash = u64_at(0);
            let offset = u64_at(8);
            let stored_size = u64_at(16);
            let size = u64_at(24);
            let attr = u64_at(32);
            entries.push(KpkaEntry {
                hash,
                offset,
                stored_size,
                size,
                attr,
            });
        }

        let block_table = if (feat & KPKA_BLOCKS) != 0 {
            checked_sub_range("KPKA", total_size, table_end, 8)?;
            let bh = read_bounded_vec(&mut reader, "KPKA", table_end, 8, 8)?;
            let block_size = u32::from_le_bytes([bh[0], bh[1], bh[2], bh[3]]);
            let nb = u32::from_le_bytes([bh[4], bh[5], bh[6], bh[7]]) as usize;
            if nb > 0 && block_size == 0 {
                return Err(ArchiveError::CorruptData {
                    format: "KPKA",
                    detail: "block table declares non-zero blocks with block_size == 0".to_string(),
                });
            }
            if nb > DEFAULT_MAX_KPKA_BLOCKS {
                return Err(ArchiveError::SizeLimitExceeded {
                    format: "KPKA",
                    claimed: nb as u64,
                    limit: DEFAULT_MAX_KPKA_BLOCKS as u64,
                });
            }
            let bt_bytes =
                (nb as u64)
                    .checked_mul(8)
                    .ok_or_else(|| ArchiveError::IntegerOverflow {
                        format: "KPKA",
                        detail: format!("block count {nb} * 8 overflows u64"),
                    })?;
            checked_sub_range("KPKA", total_size, table_end + 8, bt_bytes)?;
            let raw_bt = read_bounded_vec(
                &mut reader,
                "KPKA",
                table_end + 8,
                bt_bytes,
                DEFAULT_MAX_KPKA_BLOCKS * 8,
            )?;
            let mut blocks = Vec::with_capacity(nb);
            for i in 0..nb {
                let w = u64::from_le_bytes(raw_bt[i * 8..i * 8 + 8].try_into().unwrap());
                blocks.push((w & ((1u64 << 42) - 1), (w >> 42) as u32));
            }
            Some(KpkaBlockTable { block_size, blocks })
        } else {
            None
        };

        Ok(Self {
            reader,
            total_size,
            entries,
            block_table,
        })
    }

    /// Returns the parsed entry table.
    #[inline]
    pub fn entries(&self) -> &[KpkaEntry] {
        &self.entries
    }

    /// Returns the optional block table.
    #[inline]
    pub fn block_table(&self) -> Option<&KpkaBlockTable> {
        self.block_table.as_ref()
    }

    /// Reads an entry (or just its first `head_limit` bytes), enforcing `max_bytes`.
    pub fn read_entry(
        &mut self,
        entry: &KpkaEntry,
        head_limit: Option<usize>,
        max_bytes: usize,
        oodle: Option<KpkaOodleDecoder<'_>>,
    ) -> Result<Vec<u8>, ArchiveError> {
        let want_u64 = match head_limit {
            Some(h) => (h as u64).min(entry.size),
            None => entry.size,
        };
        if want_u64 > max_bytes as u64 {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "KPKA",
                claimed: want_u64,
                limit: max_bytes as u64,
            });
        }
        let want = want_u64 as usize;

        if entry.is_blocked() {
            let bt = self
                .block_table
                .as_ref()
                .ok_or_else(|| ArchiveError::CorruptData {
                    format: "KPKA",
                    detail: format!(
                        "entry {:016x} uses blocks, but PAK has no block table",
                        entry.hash
                    ),
                })?;
            if entry.compression() != 0 {
                return Err(ArchiveError::UnsupportedCodec {
                    format: "KPKA",
                    codec: entry.compression(),
                });
            }
            let mut out = Vec::with_capacity(want.min(1024 * 1024));
            let mut idx = usize::try_from(entry.offset).map_err(|_| ArchiveError::OutOfBounds {
                format: "KPKA",
                detail: format!("entry {:016x} block index overflows usize", entry.hash),
            })?;
            while out.len() < want {
                let &(off, stored) =
                    bt.blocks
                        .get(idx)
                        .ok_or_else(|| ArchiveError::OutOfBounds {
                            format: "KPKA",
                            detail: format!(
                                "entry {:016x}: block {idx} is past block table ({})",
                                entry.hash,
                                bt.blocks.len()
                            ),
                        })?;
                checked_sub_range("KPKA", self.total_size, off, stored as u64)?;
                let raw =
                    read_bounded_vec(&mut self.reader, "KPKA", off, stored as u64, max_bytes)?;
                let block_cap = (bt.block_size as usize).min(max_bytes);
                if stored == bt.block_size {
                    if raw.is_empty() {
                        return Err(ArchiveError::CorruptData {
                            format: "KPKA",
                            detail: format!("entry {:016x}: empty raw block {idx}", entry.hash),
                        });
                    }
                    let take = raw.len().min(want - out.len());
                    out.extend_from_slice(&raw[..take]);
                } else {
                    let dec = decompress_slice_with_limit(&raw, block_cap)?;
                    if dec.is_empty() {
                        return Err(ArchiveError::CorruptData {
                            format: "KPKA",
                            detail: format!(
                                "entry {:016x}: block {idx} decoded to 0 bytes",
                                entry.hash
                            ),
                        });
                    }
                    let take = dec.len().min(want - out.len());
                    out.extend_from_slice(&dec[..take]);
                }
                idx += 1;
            }
            return Ok(out);
        }

        checked_sub_range("KPKA", self.total_size, entry.offset, entry.stored_size)?;
        match entry.compression() {
            0 => {
                let to_read = match head_limit {
                    Some(h) => (h as u64).min(entry.stored_size),
                    None => entry.stored_size,
                };
                read_bounded_vec(&mut self.reader, "KPKA", entry.offset, to_read, max_bytes)
            }
            1 => {
                let raw = read_bounded_vec(
                    &mut self.reader,
                    "KPKA",
                    entry.offset,
                    entry.stored_size,
                    max_bytes,
                )?;
                if head_limit.is_some() {
                    inflate_raw_prefix(&raw, want)
                } else {
                    decompress_to_vec_with_limit(&raw, max_bytes).map_err(|e| {
                        ArchiveError::CorruptData {
                            format: "KPKA",
                            detail: format!("entry {:016x} raw deflate failed: {e:?}", entry.hash),
                        }
                    })
                }
            }
            2 => {
                let raw = read_bounded_vec(
                    &mut self.reader,
                    "KPKA",
                    entry.offset,
                    entry.stored_size,
                    max_bytes,
                )?;
                if head_limit.is_some() {
                    decompress_prefix_with_limit(&raw, want)
                } else {
                    decompress_slice_with_limit(&raw, max_bytes)
                }
            }
            3 => {
                let Some(dec) = oodle else {
                    return Err(ArchiveError::UnsupportedCompression {
                        format: "KPKA",
                        method: "Oodle".to_string(),
                    });
                };
                if entry.size > max_bytes as u64 {
                    return Err(ArchiveError::SizeLimitExceeded {
                        format: "KPKA",
                        claimed: entry.size,
                        limit: max_bytes as u64,
                    });
                }
                let raw = read_bounded_vec(
                    &mut self.reader,
                    "KPKA",
                    entry.offset,
                    entry.stored_size,
                    max_bytes,
                )?;
                let mut dst = vec![0u8; entry.size as usize];
                let got = dec(&raw, &mut dst).map_err(|e| ArchiveError::CorruptData {
                    format: "KPKA",
                    detail: format!("entry {:016x} Oodle decode failed: {e}", entry.hash),
                })?;
                if got != dst.len() {
                    return Err(ArchiveError::UnexpectedEof {
                        format: "KPKA",
                        expected: dst.len() as u64,
                        decoded: got as u64,
                    });
                }
                if let Some(h) = head_limit {
                    dst.truncate(h);
                }
                Ok(dst)
            }
            other => Err(ArchiveError::UnsupportedCodec {
                format: "KPKA",
                codec: other,
            }),
        }
    }
}

/// Builds a synthetic `KPKA` v4 archive for unit tests.
/// Each tuple is `(hash, compression_flag_bits, stored_bytes, uncompressed_size)`.
pub fn build_kpka(entries: &[(u64, u64, &[u8], u64)]) -> Vec<u8> {
    let header_len = 16 + entries.len() * 0x30;
    let mut out = vec![0u8; header_len];
    out[0..4].copy_from_slice(&KPKA_MAGIC);
    out[4] = 4; // version
    out[5] = 0; // minor
    out[6..8].copy_from_slice(&0u16.to_le_bytes()); // features
    out[8..12].copy_from_slice(&(entries.len() as u32).to_le_bytes());
    out[12..16].copy_from_slice(&0u32.to_le_bytes()); // fingerprint

    for (i, &(hash, attr, stored, raw_len)) in entries.iter().enumerate() {
        let off = out.len() as u64;
        out.extend_from_slice(stored);
        let o = 16 + i * 0x30;
        out[o..o + 8].copy_from_slice(&hash.to_le_bytes());
        out[o + 8..o + 16].copy_from_slice(&off.to_le_bytes());
        out[o + 16..o + 24].copy_from_slice(&(stored.len() as u64).to_le_bytes());
        out[o + 24..o + 32].copy_from_slice(&raw_len.to_le_bytes());
        out[o + 32..o + 40].copy_from_slice(&attr.to_le_bytes());
        out[o + 40..o + 48].copy_from_slice(&0u64.to_le_bytes());
    }
    out
}

/// Builds a synthetic `KPKA` v4 archive with `KPKA_BLOCKS` feature enabled for unit tests.
pub fn build_kpka_blocked(
    block_size: u32,
    blocks: &[&[u8]],
    entries: &[(u64, u64, u64)],
) -> Vec<u8> {
    let header_len = 16 + entries.len() * 0x30 + 8 + blocks.len() * 8;
    let mut out = vec![0u8; header_len];
    out[0..4].copy_from_slice(&KPKA_MAGIC);
    out[4] = 4;
    out[5] = 2;
    out[6..8].copy_from_slice(&KPKA_BLOCKS.to_le_bytes());
    out[8..12].copy_from_slice(&(entries.len() as u32).to_le_bytes());

    let bt_off = 16 + entries.len() * 0x30;
    out[bt_off..bt_off + 4].copy_from_slice(&block_size.to_le_bytes());
    out[bt_off + 4..bt_off + 8].copy_from_slice(&(blocks.len() as u32).to_le_bytes());

    for (i, data) in blocks.iter().enumerate() {
        let off = out.len() as u64;
        out.extend_from_slice(data);
        let packed = off | ((data.len() as u64) << 42);
        let bo = bt_off + 8 + i * 8;
        out[bo..bo + 8].copy_from_slice(&packed.to_le_bytes());
    }

    for (i, &(hash, start_block, raw_len)) in entries.iter().enumerate() {
        let o = 16 + i * 0x30;
        out[o..o + 8].copy_from_slice(&hash.to_le_bytes());
        out[o + 8..o + 16].copy_from_slice(&start_block.to_le_bytes());
        out[o + 16..o + 24].copy_from_slice(&0u64.to_le_bytes());
        out[o + 24..o + 32].copy_from_slice(&raw_len.to_le_bytes());
        out[o + 32..o + 40].copy_from_slice(&KPKA_IN_BLOCKS.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn zstd_raw_frame(payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(payload.len() + 16);
        out.extend_from_slice(&crate::zstd_dec::ZSTD_MAGIC);
        out.push(0x00);
        out.push(0x40);
        let header = ((payload.len() as u32) << 3) | 1;
        out.extend_from_slice(&header.to_le_bytes()[..3]);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn reads_raw_deflate_zstd_oodle_and_blocks() {
        let plain = b"SDF\0plain-payload-1234";
        let deflated = miniz_oxide::deflate::compress_to_vec(plain, 6);
        let zstd_data = zstd_raw_frame(plain);
        let oodle_fake = b"MOCK_OODLE";
        let pak = build_kpka(&[
            (1, 0, plain, plain.len() as u64),
            (2, 1, &deflated, plain.len() as u64),
            (3, 2, &zstd_data, plain.len() as u64),
            (4, 3, oodle_fake, plain.len() as u64),
        ]);
        let total = pak.len() as u64;
        let mut r = KpkaReader::open(Cursor::new(pak), total).unwrap();
        let ents = r.entries().to_vec();
        assert_eq!(ents.len(), 4);

        // Head peek (4 bytes)
        assert_eq!(
            r.read_entry(&ents[0], Some(4), 1024, None).unwrap(),
            b"SDF\0"
        );
        assert_eq!(
            r.read_entry(&ents[1], Some(4), 1024, None).unwrap(),
            b"SDF\0"
        );
        assert_eq!(
            r.read_entry(&ents[2], Some(4), 1024, None).unwrap(),
            b"SDF\0"
        );

        // Full decode
        assert_eq!(r.read_entry(&ents[0], None, 1024, None).unwrap(), plain);
        assert_eq!(r.read_entry(&ents[1], None, 1024, None).unwrap(), plain);
        assert_eq!(r.read_entry(&ents[2], None, 1024, None).unwrap(), plain);

        // Oodle without hook fails closed; with hook succeeds
        assert!(matches!(
            r.read_entry(&ents[3], None, 1024, None),
            Err(ArchiveError::UnsupportedCompression { format: "KPKA", .. })
        ));
        let mut mock = |src: &[u8], dst: &mut [u8]| -> std::io::Result<usize> {
            assert_eq!(src, oodle_fake);
            dst.copy_from_slice(plain);
            Ok(dst.len())
        };
        assert_eq!(
            r.read_entry(&ents[3], None, 1024, Some(&mut mock)).unwrap(),
            plain
        );

        // Block table (one raw block + one zstd block)
        let b0 = b"01234567";
        let b1_raw = b"ABCDEF";
        let b1 = zstd_raw_frame(b1_raw);
        let bpak = build_kpka_blocked(8, &[b0, &b1], &[(99, 0, 14)]);
        let btotal = bpak.len() as u64;
        let mut br = KpkaReader::open(Cursor::new(bpak), btotal).unwrap();
        let bent = br.entries()[0];
        assert_eq!(br.read_entry(&bent, Some(4), 1024, None).unwrap(), b"0123");
        assert_eq!(
            br.read_entry(&bent, None, 1024, None).unwrap(),
            b"01234567ABCDEF"
        );
    }

    #[test]
    fn rejects_bad_version_and_oob_table() {
        let mut bad = build_kpka(&[]);
        bad[4] = 3;
        let len = bad.len() as u64;
        assert!(KpkaReader::open(Cursor::new(bad), len).is_err());

        let mut oob = build_kpka(&[]);
        oob[8..12].copy_from_slice(&100u32.to_le_bytes());
        let len = oob.len() as u64;
        assert!(matches!(
            KpkaReader::open(Cursor::new(oob), len),
            Err(ArchiveError::OutOfBounds { format: "KPKA", .. })
        ));
    }
}
