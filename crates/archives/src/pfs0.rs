// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Partition File System (PFS0) streaming reader and fixture builder.
// Format layout and validation refactored from Peanuts Native's
// engine/peanuts/import/nx_nca.c, engine/host/nsp_toc.h, and packer/nsp.py (davdxpx, igawa6).

use std::collections::HashSet;
use std::io::{Read, Seek, Write};

use crate::bounded::{copy_stream_bounded, read_exact_at, stream_len, validate_entry_name, BoundedReader};
use crate::error::ArchiveError;

/// PFS0 header magic (`"PFS0"`).
pub const PFS0_MAGIC: [u8; 4] = *b"PFS0";

/// PFS0 fixed header size in bytes.
pub const PFS0_HEADER_SIZE: u64 = 0x10;

/// PFS0 entry record size in bytes.
pub const PFS0_ENTRY_SIZE: u64 = 0x18;

/// Default maximum number of entries accepted in a PFS0 partition.
pub const MAX_PFS0_ENTRIES: u32 = 1 << 20;

/// Default maximum string table size accepted in a PFS0 partition (64 MiB).
pub const MAX_PFS0_STRING_TABLE: u32 = 64 * 1024 * 1024;

/// A single validated file entry in a PFS0 partition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pfs0Entry {
    pub name: String,
    /// Offset relative to `data_offset()`.
    pub offset: u64,
    pub size: u64,
}

/// Streaming reader for Nintendo Switch PFS0 partitions (e.g., NSP / ExeFS).
///
/// Only the entry metadata and string table are parsed; file payloads are streamed on demand
/// via [`BoundedReader`] without loading multi-GB partitions into RAM.
pub struct Pfs0Reader<R> {
    inner: R,
    base: u64,
    data_offset: u64,
    entries: Vec<Pfs0Entry>,
}

impl<R: Read + Seek> Pfs0Reader<R> {
    /// Opens a PFS0 partition starting at offset `0` spanning the full stream length.
    pub fn open(mut reader: R) -> Result<Self, ArchiveError> {
        let len = stream_len(&mut reader)?;
        Self::open_at(reader, 0, len)
    }

    /// Opens a PFS0 partition at `base` within `partition_size` bytes using default limits.
    pub fn open_at(reader: R, base: u64, partition_size: u64) -> Result<Self, ArchiveError> {
        Self::open_with_limits(
            reader,
            base,
            partition_size,
            MAX_PFS0_ENTRIES,
            MAX_PFS0_STRING_TABLE,
        )
    }

    /// Opens a PFS0 partition at `base` with explicit table limits.
    pub fn open_with_limits(
        mut reader: R,
        base: u64,
        partition_size: u64,
        max_entries: u32,
        max_string_table: u32,
    ) -> Result<Self, ArchiveError> {
        if partition_size < PFS0_HEADER_SIZE {
            return Err(ArchiveError::TruncatedHeader {
                format: "PFS0",
                expected: PFS0_HEADER_SIZE as usize,
                actual: partition_size as usize,
            });
        }
        let mut hdr = [0u8; 16];
        read_exact_at(&mut reader, base, &mut hdr)?;
        if hdr[0..4] != PFS0_MAGIC {
            return Err(ArchiveError::InvalidMagic {
                format: "PFS0",
                found: [hdr[0], hdr[1], hdr[2], hdr[3]],
            });
        }

        let file_count = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let str_table_size = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);

        if file_count > max_entries {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "PFS0",
                claimed: file_count as u64,
                limit: max_entries as u64,
            });
        }
        if str_table_size > max_string_table {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "PFS0",
                claimed: str_table_size as u64,
                limit: max_string_table as u64,
            });
        }

        let entry_table_bytes = (file_count as u64)
            .checked_mul(PFS0_ENTRY_SIZE)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "PFS0",
                detail: "entry table size overflow".to_string(),
            })?;
        let table_plus_str = entry_table_bytes
            .checked_add(str_table_size as u64)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "PFS0",
                detail: "entry table + string table overflow".to_string(),
            })?;
        let header_total = PFS0_HEADER_SIZE
            .checked_add(table_plus_str)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "PFS0",
                detail: "header total overflow".to_string(),
            })?;

        if header_total > partition_size {
            return Err(ArchiveError::OutOfBounds {
                format: "PFS0",
                detail: format!(
                    "header+tables ({header_total:#x} bytes) exceed partition size ({partition_size:#x})"
                ),
            });
        }

        let data_offset = base
            .checked_add(header_total)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "PFS0",
                detail: "data_offset overflow".to_string(),
            })?;
        let data_region_size = partition_size - header_total;

        let mut table_buf = vec![0u8; table_plus_str as usize];
        if !table_buf.is_empty() {
            read_exact_at(&mut reader, base + PFS0_HEADER_SIZE, &mut table_buf)?;
        }

        let (entry_bytes, str_bytes) = table_buf.split_at(entry_table_bytes as usize);
        let mut entries = Vec::with_capacity(file_count as usize);
        let mut seen_names = HashSet::with_capacity(file_count as usize);

        for i in 0..file_count as usize {
            let rec = &entry_bytes[i * 24..(i + 1) * 24];
            let off = u64::from_le_bytes(rec[0..8].try_into().unwrap());
            let sz = u64::from_le_bytes(rec[8..16].try_into().unwrap());
            let name_off = u32::from_le_bytes(rec[16..20].try_into().unwrap()) as usize;

            if name_off >= str_bytes.len() {
                return Err(ArchiveError::OutOfBounds {
                    format: "PFS0",
                    detail: format!(
                        "entry {i} name offset {name_off:#x} outside string table ({:#x})",
                        str_bytes.len()
                    ),
                });
            }
            let end_rel = off.checked_add(sz).ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "PFS0",
                detail: format!("entry {i} offset {off:#x} + size {sz:#x} overflows u64"),
            })?;
            if end_rel > data_region_size {
                return Err(ArchiveError::OutOfBounds {
                    format: "PFS0",
                    detail: format!(
                        "entry {i} ({off:#x}..{end_rel:#x}) exceeds data region ({data_region_size:#x})"
                    ),
                });
            }

            let tail = &str_bytes[name_off..];
            let nul_pos = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
            let name = validate_entry_name("PFS0", &tail[..nul_pos])?;
            if !seen_names.insert(name.clone()) {
                return Err(ArchiveError::InvalidName {
                    format: "PFS0",
                    detail: format!("duplicate entry name {name:?}"),
                });
            }
            entries.push(Pfs0Entry {
                name,
                offset: off,
                size: sz,
            });
        }

        Ok(Self {
            inner: reader,
            base,
            data_offset,
            entries,
        })
    }

    /// Base offset of this PFS0 partition in the underlying stream.
    pub fn base_offset(&self) -> u64 {
        self.base
    }

    /// Absolute offset where the PFS0 data region begins.
    pub fn data_offset(&self) -> u64 {
        self.data_offset
    }

    /// Parsed file entries in table order.
    pub fn entries(&self) -> &[Pfs0Entry] {
        &self.entries
    }

    /// Looks up an entry by exact file name.
    pub fn find(&self, name: &str) -> Option<&Pfs0Entry> {
        self.entries.iter().find(|e| e.name == name)
    }

    /// Opens a bounded `Read + Seek` view for an entry.
    pub fn open_entry(
        &mut self,
        entry: &Pfs0Entry,
    ) -> Result<BoundedReader<&mut R>, ArchiveError> {
        let abs = self
            .data_offset
            .checked_add(entry.offset)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "PFS0",
                detail: "entry absolute offset overflow".to_string(),
            })?;
        BoundedReader::new(&mut self.inner, abs, entry.size)
    }

    /// Opens a bounded `Read + Seek` view for the entry named `name`.
    pub fn open_file(&mut self, name: &str) -> Result<BoundedReader<&mut R>, ArchiveError> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.name == name)
            .cloned()
            .ok_or_else(|| ArchiveError::NotFound {
                path: name.to_string(),
            })?;
        self.open_entry(&entry)
    }

    /// Streams `name` to `writer` using a fixed 64 KiB buffer.
    pub fn copy_file(&mut self, name: &str, writer: &mut impl Write) -> Result<u64, ArchiveError> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.name == name)
            .cloned()
            .ok_or_else(|| ArchiveError::NotFound {
                path: name.to_string(),
            })?;
        let mut reader = self.open_entry(&entry)?;
        copy_stream_bounded(&mut reader, writer, entry.size)
    }

    /// Consumes the reader and returns the inner stream.
    pub fn into_inner(self) -> R {
        self.inner
    }
}

/// Builds a valid PFS0 archive buffer from `(name, bytes)` pairs (useful for tests & fixtures).
pub fn build_pfs0(files: &[(&str, &[u8])]) -> Vec<u8> {
    let sizes: Vec<_> = files.iter().map(|&(name, bytes)| (name, bytes.len() as u64)).collect();
    let mut out = pfs0_header(&sizes);
    for (_, bytes) in files {
        out.extend_from_slice(bytes);
    }
    out
}

/// Build a PartitionFS header for streaming the payloads in input order.
/// The caller validates names, sizes and the total string table length.
pub fn pfs0_header(files: &[(&str, u64)]) -> Vec<u8> {
    let mut string_table = Vec::new();
    let mut entry_table = Vec::with_capacity(files.len() * 24);
    let mut data_offset = 0u64;

    for &(name, size) in files {
        let str_off = string_table.len() as u32;
        string_table.extend_from_slice(name.as_bytes());
        string_table.push(0);

        entry_table.extend_from_slice(&data_offset.to_le_bytes());
        entry_table.extend_from_slice(&size.to_le_bytes());
        entry_table.extend_from_slice(&str_off.to_le_bytes());
        entry_table.extend_from_slice(&0u32.to_le_bytes());

        data_offset += size;
    }

    let mut out = Vec::with_capacity(16 + entry_table.len() + string_table.len());
    out.extend_from_slice(&PFS0_MAGIC);
    out.extend_from_slice(&(files.len() as u32).to_le_bytes());
    out.extend_from_slice(&(string_table.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&entry_table);
    out.extend_from_slice(&string_table);
    out
}
