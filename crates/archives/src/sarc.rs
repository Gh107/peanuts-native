// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Streaming SARC archive reader and fixture builder.
// Format and bounds checks refactored from Peanuts Native's packer/shader_split.py (davdxpx, igawa6).

use std::io::{Read, Seek, Write};

use crate::bounded::{copy_stream_bounded, read_exact_at, stream_len, BoundedReader};
use crate::error::ArchiveError;

/// SARC header magic (`"SARC"`).
pub const SARC_MAGIC: [u8; 4] = *b"SARC";
/// SFAT table magic (`"SFAT"`).
pub const SFAT_MAGIC: [u8; 4] = *b"SFAT";
/// SFNT table magic (`"SFNT"`).
pub const SFNT_MAGIC: [u8; 4] = *b"SFNT";

/// Maximum SFAT node count accepted.
pub const MAX_SARC_NODES: u16 = 65535;

/// A single validated SARC member entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SarcEntry {
    pub name: String,
    pub hash: u32,
    /// Offset relative to `data_offset()`.
    pub start: u32,
    pub end: u32,
}

impl SarcEntry {
    pub fn size(&self) -> u64 {
        (self.end - self.start) as u64
    }
}

/// Streaming SARC reader over `Read + Seek` (little-endian Switch layout).
pub struct SarcReader<R> {
    inner: R,
    base: u64,
    data_offset: u64,
    entries: Vec<SarcEntry>,
}

impl<R: Read + Seek> SarcReader<R> {
    /// Opens a SARC archive at offset `0`.
    pub fn open(mut reader: R) -> Result<Self, ArchiveError> {
        let len = stream_len(&mut reader)?;
        Self::open_at(reader, 0, len)
    }

    /// Opens a SARC archive at `base` within `archive_size` bytes.
    pub fn open_at(mut reader: R, base: u64, archive_size: u64) -> Result<Self, ArchiveError> {
        if archive_size < 0x28 {
            return Err(ArchiveError::TruncatedHeader {
                format: "SARC",
                expected: 0x28,
                actual: archive_size as usize,
            });
        }
        let mut hdr = [0u8; 0x14];
        read_exact_at(&mut reader, base, &mut hdr)?;
        if hdr[0..4] != SARC_MAGIC {
            return Err(ArchiveError::InvalidMagic {
                format: "SARC",
                found: [hdr[0], hdr[1], hdr[2], hdr[3]],
            });
        }
        let hdr_len = u16::from_le_bytes([hdr[4], hdr[5]]) as u64;
        let bom = u16::from_le_bytes([hdr[6], hdr[7]]);
        if bom != 0xFEFF {
            return Err(ArchiveError::CorruptData {
                format: "SARC",
                detail: format!("unsupported BOM {bom:#x} (expected little-endian 0xfeff)"),
            });
        }
        let data_offset = u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]) as u64;
        if hdr_len < 0x14 || hdr_len + 12 > archive_size || data_offset > archive_size {
            return Err(ArchiveError::OutOfBounds {
                format: "SARC",
                detail: format!(
                    "header_len {hdr_len:#x} or data_offset {data_offset:#x} out of bounds ({archive_size:#x})"
                ),
            });
        }

        let mut sfat = [0u8; 12];
        read_exact_at(&mut reader, base + hdr_len, &mut sfat)?;
        if sfat[0..4] != SFAT_MAGIC {
            return Err(ArchiveError::InvalidMagic {
                format: "SFAT",
                found: [sfat[0], sfat[1], sfat[2], sfat[3]],
            });
        }
        let node_count = u16::from_le_bytes([sfat[6], sfat[7]]);
        let sfat_entries_off = hdr_len + 12;
        let sfnt_off = sfat_entries_off + (node_count as u64) * 16;
        let names_off = sfnt_off + 8;

        if names_off > data_offset {
            return Err(ArchiveError::OutOfBounds {
                format: "SARC",
                detail: format!(
                    "SARC data_offset {data_offset:#x} precedes end of SFAT/SFNT header ({names_off:#x})"
                ),
            });
        }

        let mut table_buf = vec![0u8; (data_offset - sfat_entries_off) as usize];
        read_exact_at(&mut reader, base + sfat_entries_off, &mut table_buf)?;

        let sfat_bytes_len = (node_count as usize) * 16;
        let (nodes_bytes, sfnt_all) = table_buf.split_at(sfat_bytes_len);
        if sfnt_all.len() < 8 || sfnt_all[0..4] != SFNT_MAGIC {
            return Err(ArchiveError::InvalidMagic {
                format: "SFNT",
                found: [
                    *sfnt_all.first().unwrap_or(&0),
                    *sfnt_all.get(1).unwrap_or(&0),
                    *sfnt_all.get(2).unwrap_or(&0),
                    *sfnt_all.get(3).unwrap_or(&0),
                ],
            });
        }
        let name_pool = &sfnt_all[8..];
        let data_len = archive_size - data_offset;
        let mut entries = Vec::with_capacity(node_count as usize);

        for i in 0..node_count as usize {
            let r = &nodes_bytes[i * 16..(i + 1) * 16];
            let hash = u32::from_le_bytes(r[0..4].try_into().unwrap());
            let attr = u32::from_le_bytes(r[4..8].try_into().unwrap());
            let start = u32::from_le_bytes(r[8..12].try_into().unwrap());
            let end = u32::from_le_bytes(r[12..16].try_into().unwrap());

            if start > end || (end as u64) > data_len {
                // An empty member may point into trailing padding omitted from the archive.
                if start == end && u64::from(end) - data_len <= 0x100 {
                    continue;
                }
                return Err(ArchiveError::OutOfBounds {
                    format: "SARC",
                    detail: format!(
                        "member {i} ({start:#x}..{end:#x}) outside data region ({data_len:#x})"
                    ),
                });
            }

            let name = if (attr >> 24) != 0 {
                let noff = ((attr & 0x00ff_ffff) as usize) * 4;
                if noff >= name_pool.len() {
                    return Err(ArchiveError::OutOfBounds {
                        format: "SARC",
                        detail: format!("member {i} name offset {noff:#x} outside SFNT"),
                    });
                }
                let tail = &name_pool[noff..];
                let nul = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
                String::from_utf8_lossy(&tail[..nul]).into_owned()
            } else {
                format!("#{i}")
            };

            entries.push(SarcEntry {
                name,
                hash,
                start,
                end,
            });
        }

        Ok(Self {
            inner: reader,
            base,
            data_offset: base + data_offset,
            entries,
        })
    }

    pub fn data_offset(&self) -> u64 {
        self.data_offset
    }

    pub fn base_offset(&self) -> u64 {
        self.base
    }

    pub fn entries(&self) -> &[SarcEntry] {
        &self.entries
    }

    pub fn find(&self, name: &str) -> Option<&SarcEntry> {
        self.entries.iter().find(|e| e.name == name)
    }

    /// Opens a bounded `Read + Seek` view for a SARC entry.
    pub fn open_entry(
        &mut self,
        entry: &SarcEntry,
    ) -> Result<BoundedReader<&mut R>, ArchiveError> {
        BoundedReader::new(
            &mut self.inner,
            self.data_offset + entry.start as u64,
            entry.size(),
        )
    }

    /// Streams `entry` into `writer` using a fixed 64 KiB buffer.
    pub fn copy_entry(
        &mut self,
        entry: &SarcEntry,
        writer: &mut impl Write,
    ) -> Result<u64, ArchiveError> {
        let sz = entry.size();
        let mut reader = self.open_entry(entry)?;
        copy_stream_bounded(&mut reader, writer, sz)
    }

    pub fn into_inner(self) -> R {
        self.inner
    }
}

/// Computes SARC SFAT filename hash (multiplier `0x65`).
pub fn sarc_name_hash(name: &str) -> u32 {
    let mut h = 0u32;
    for &b in name.as_bytes() {
        h = h.wrapping_mul(0x65).wrapping_add(b as u32);
    }
    h
}

/// Builds a valid little-endian SARC archive from `(name, bytes)` entries.
pub fn build_sarc(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut items: Vec<(u32, &str, &[u8])> = files
        .iter()
        .map(|&(name, bytes)| (sarc_name_hash(name), name, bytes))
        .collect();
    items.sort_by_key(|(h, nm, _)| (*h, *nm));

    let mut sfnt = Vec::new();
    let mut sfat_entries = Vec::with_capacity(items.len() * 16);
    let mut data_buf = Vec::new();

    for (hash, name, bytes) in &items {
        let name_off_words = (sfnt.len() / 4) as u32;
        sfnt.extend_from_slice(name.as_bytes());
        sfnt.push(0);
        while sfnt.len() % 4 != 0 {
            sfnt.push(0);
        }

        while data_buf.len() % 4 != 0 {
            data_buf.push(0);
        }
        let start = data_buf.len() as u32;
        data_buf.extend_from_slice(bytes);
        let end = data_buf.len() as u32;

        let attr = 0x0100_0000u32 | (name_off_words & 0x00ff_ffff);
        sfat_entries.extend_from_slice(&hash.to_le_bytes());
        sfat_entries.extend_from_slice(&attr.to_le_bytes());
        sfat_entries.extend_from_slice(&start.to_le_bytes());
        sfat_entries.extend_from_slice(&end.to_le_bytes());
    }

    let hdr_len = 0x14u16;
    let sfat_hdr_len = 0x0Cu16;
    let sfnt_hdr_len = 0x08u16;
    let data_offset =
        ((hdr_len as usize + sfat_hdr_len as usize + sfat_entries.len() + sfnt_hdr_len as usize + sfnt.len() + 0xf) & !0xf) as u32;
    let total_size = data_offset as usize + data_buf.len();

    let mut out = vec![0u8; total_size];
    out[0..4].copy_from_slice(&SARC_MAGIC);
    out[4..6].copy_from_slice(&hdr_len.to_le_bytes());
    out[6..8].copy_from_slice(&0xFEFFu16.to_le_bytes());
    out[8..12].copy_from_slice(&(total_size as u32).to_le_bytes());
    out[12..16].copy_from_slice(&data_offset.to_le_bytes());
    out[16..20].copy_from_slice(&0x0100_0000u32.to_le_bytes());

    let mut p = hdr_len as usize;
    out[p..p + 4].copy_from_slice(&SFAT_MAGIC);
    out[p + 4..p + 6].copy_from_slice(&sfat_hdr_len.to_le_bytes());
    out[p + 6..p + 8].copy_from_slice(&(items.len() as u16).to_le_bytes());
    out[p + 8..p + 12].copy_from_slice(&0x65u32.to_le_bytes());
    p += 12;

    out[p..p + sfat_entries.len()].copy_from_slice(&sfat_entries);
    p += sfat_entries.len();

    out[p..p + 4].copy_from_slice(&SFNT_MAGIC);
    out[p + 4..p + 6].copy_from_slice(&sfnt_hdr_len.to_le_bytes());
    p += 8;
    out[p..p + sfnt.len()].copy_from_slice(&sfnt);

    out[data_offset as usize..].copy_from_slice(&data_buf);
    out
}
