// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Streaming Nintendo Switch RomFS reader (0x50 header + dir/file hash & metadata traversal).
// Layout and safety invariants refactored from Peanuts Native's
// engine/peanuts/import/nx_nca.c, engine/host/nsp_toc.h, and packer/nsp.py (davdxpx, igawa6).

use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Seek, Write};

use crate::bounded::{copy_stream_bounded, read_exact_at, read_u32_le_at, stream_len, validate_entry_name, BoundedReader};
use crate::error::ArchiveError;

/// Fixed Switch RomFS header size (`0x50` bytes).
pub const ROMFS_HEADER_SIZE: u64 = 0x50;

/// Sentinel offset indicating no sibling/child/hash-next entry.
pub const ROMFS_NONE: u32 = 0xFFFF_FFFF;

/// Minimum directory metadata entry size (`0x18` bytes before name).
pub const ROMFS_DIR_ENTRY_MIN: u64 = 0x18;

/// Minimum file metadata entry size (`0x20` bytes before name).
pub const ROMFS_FILE_ENTRY_MIN: u64 = 0x20;

/// Maximum valid entry name length in bytes.
pub const MAX_ROMFS_NAME_LEN: u32 = 0x300;

/// Maximum directory nesting depth allowed during traversal.
pub const MAX_ROMFS_DEPTH: usize = 256;

/// Parsed 80-byte (`0x50`) Nintendo Switch RomFS header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RomFsHeader {
    pub header_size: u64,
    pub dir_hash_table_offset: u64,
    pub dir_hash_table_size: u64,
    pub dir_meta_table_offset: u64,
    pub dir_meta_table_size: u64,
    pub file_hash_table_offset: u64,
    pub file_hash_table_size: u64,
    pub file_meta_table_offset: u64,
    pub file_meta_table_size: u64,
    pub data_offset: u64,
}

impl RomFsHeader {
    /// Parses and bounds-checks a Switch RomFS header against `section_size`.
    pub fn parse(bytes: &[u8], section_size: u64) -> Result<Self, ArchiveError> {
        if bytes.len() < ROMFS_HEADER_SIZE as usize {
            return Err(ArchiveError::TruncatedHeader {
                format: "RomFS",
                expected: ROMFS_HEADER_SIZE as usize,
                actual: bytes.len(),
            });
        }
        let u64_at = |off: usize| u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap());
        let hdr = Self {
            header_size: u64_at(0x00),
            dir_hash_table_offset: u64_at(0x08),
            dir_hash_table_size: u64_at(0x10),
            dir_meta_table_offset: u64_at(0x18),
            dir_meta_table_size: u64_at(0x20),
            file_hash_table_offset: u64_at(0x28),
            file_hash_table_size: u64_at(0x30),
            file_meta_table_offset: u64_at(0x38),
            file_meta_table_size: u64_at(0x40),
            data_offset: u64_at(0x48),
        };
        if hdr.header_size != ROMFS_HEADER_SIZE {
            return Err(ArchiveError::CorruptData {
                format: "RomFS",
                detail: format!(
                    "expected header_size 0x50, found {:#x}",
                    hdr.header_size
                ),
            });
        }

        let check_span = |name: &str, off: u64, sz: u64| -> Result<(), ArchiveError> {
            let end = off.checked_add(sz).ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "RomFS",
                detail: format!("{name} offset+size overflows u64"),
            })?;
            if (sz > 0 && off < ROMFS_HEADER_SIZE) || end > section_size {
                return Err(ArchiveError::OutOfBounds {
                    format: "RomFS",
                    detail: format!(
                        "{name} ({off:#x}..{end:#x}) outside section ({section_size:#x})"
                    ),
                });
            }
            Ok(())
        };

        check_span("dir_hash_table", hdr.dir_hash_table_offset, hdr.dir_hash_table_size)?;
        check_span("dir_meta_table", hdr.dir_meta_table_offset, hdr.dir_meta_table_size)?;
        check_span("file_hash_table", hdr.file_hash_table_offset, hdr.file_hash_table_size)?;
        check_span("file_meta_table", hdr.file_meta_table_offset, hdr.file_meta_table_size)?;

        if hdr.dir_hash_table_size % 4 != 0 || hdr.file_hash_table_size % 4 != 0 {
            return Err(ArchiveError::CorruptData {
                format: "RomFS",
                detail: "hash table size is not a multiple of 4 bytes".to_string(),
            });
        }
        if hdr.dir_meta_table_size < ROMFS_DIR_ENTRY_MIN {
            return Err(ArchiveError::OutOfBounds {
                format: "RomFS",
                detail: "dir_meta_table too small for root directory".to_string(),
            });
        }
        if hdr.data_offset < ROMFS_HEADER_SIZE || hdr.data_offset > section_size {
            return Err(ArchiveError::OutOfBounds {
                format: "RomFS",
                detail: format!(
                    "data_offset {:#x} outside section ({section_size:#x})",
                    hdr.data_offset
                ),
            });
        }
        Ok(hdr)
    }
}

/// Computes Nintendo Switch RomFS hash for `(parent_offset, name)`.
#[inline]
pub fn calc_path_hash(parent_offset: u32, name: &[u8]) -> u32 {
    let mut hash = parent_offset ^ 123_456_789;
    for &b in name {
        hash = hash.rotate_right(5);
        hash ^= b as u32;
    }
    hash
}

/// Raw directory metadata entry read on demand from `dir_meta_table`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RomFsDirEntry {
    pub offset: u32,
    pub parent: u32,
    pub next_sibling: u32,
    pub first_child_dir: u32,
    pub first_file: u32,
    pub hash_next: u32,
    pub name: String,
}

/// File entry metadata resolved from `file_meta_table`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RomFsFileEntry {
    pub offset: u32,
    pub parent: u32,
    pub next_sibling: u32,
    /// Offset relative to `RomFsHeader::data_offset`.
    pub data_offset: u64,
    pub size: u64,
    pub hash_next: u32,
    pub name: String,
}

/// Direct children of a single RomFS directory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RomFsDirListing {
    pub dirs: Vec<RomFsDirEntry>,
    pub files: Vec<RomFsFileEntry>,
}

/// Streaming Nintendo Switch RomFS reader over `Read + Seek`.
///
/// Opens in O(1) memory by reading only the 80-byte header. Path lookups use the on-disk
/// hash tables (or bounded sibling fallback if hash tables are absent) via `Read + Seek`,
/// never materializing unrelated directories or files into memory.
pub struct RomFsReader<R> {
    inner: R,
    base: u64,
    section_size: u64,
    header: RomFsHeader,
}

impl<R: Read + Seek> RomFsReader<R> {
    /// Opens a Switch RomFS image at offset `0` spanning the full stream length.
    pub fn open(mut reader: R) -> Result<Self, ArchiveError> {
        let len = stream_len(&mut reader)?;
        Self::open_at(reader, 0, len)
    }

    /// Opens a Switch RomFS image at `base` within `section_size` bytes.
    pub fn open_at(mut reader: R, base: u64, section_size: u64) -> Result<Self, ArchiveError> {
        if base.checked_add(section_size).is_none() {
            return Err(ArchiveError::IntegerOverflow {
                format: "RomFS",
                detail: "base + section_size overflows u64".to_string(),
            });
        }
        if section_size < ROMFS_HEADER_SIZE {
            return Err(ArchiveError::TruncatedHeader {
                format: "RomFS",
                expected: ROMFS_HEADER_SIZE as usize,
                actual: section_size as usize,
            });
        }
        let mut hdr_bytes = [0u8; ROMFS_HEADER_SIZE as usize];
        read_exact_at(&mut reader, base, &mut hdr_bytes)?;
        let header = RomFsHeader::parse(&hdr_bytes, section_size)?;
        Ok(Self {
            inner: reader,
            base,
            section_size,
            header,
        })
    }

    /// Returns the parsed RomFS header.
    pub fn header(&self) -> &RomFsHeader {
        &self.header
    }

    /// Reads a single directory metadata entry at `dir_off` relative to `dir_meta_table_offset`.
    pub fn read_dir_entry(&mut self, dir_off: u32) -> Result<RomFsDirEntry, ArchiveError> {
        let off = dir_off as u64;
        if off
            .checked_add(ROMFS_DIR_ENTRY_MIN)
            .is_none_or(|end| end > self.header.dir_meta_table_size)
        {
            return Err(ArchiveError::OutOfBounds {
                format: "RomFS",
                detail: format!(
                    "directory entry offset {dir_off:#x} exceeds dir_meta_table ({:#x})",
                    self.header.dir_meta_table_size
                ),
            });
        }

        let abs = self.base + self.header.dir_meta_table_offset + off;
        let mut hdr = [0u8; 0x18];
        read_exact_at(&mut self.inner, abs, &mut hdr)?;

        let parent = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
        let next_sibling = u32::from_le_bytes(hdr[4..8].try_into().unwrap());
        let first_child_dir = u32::from_le_bytes(hdr[8..12].try_into().unwrap());
        let first_file = u32::from_le_bytes(hdr[12..16].try_into().unwrap());
        let hash_next = u32::from_le_bytes(hdr[16..20].try_into().unwrap());
        let name_len = u32::from_le_bytes(hdr[20..24].try_into().unwrap());

        if name_len > MAX_ROMFS_NAME_LEN
            || off + ROMFS_DIR_ENTRY_MIN + name_len as u64 > self.header.dir_meta_table_size
        {
            return Err(ArchiveError::OutOfBounds {
                format: "RomFS",
                detail: format!("directory entry {dir_off:#x} name length {name_len} out of bounds"),
            });
        }

        let name = if dir_off == 0 && name_len == 0 {
            String::new()
        } else {
            let mut raw = vec![0u8; name_len as usize];
            read_exact_at(&mut self.inner, abs + ROMFS_DIR_ENTRY_MIN, &mut raw)?;
            validate_entry_name("RomFS", &raw)?
        };

        Ok(RomFsDirEntry {
            offset: dir_off,
            parent,
            next_sibling,
            first_child_dir,
            first_file,
            hash_next,
            name,
        })
    }

    /// Reads a single file metadata entry at `file_off` relative to `file_meta_table_offset`.
    pub fn read_file_entry(&mut self, file_off: u32) -> Result<RomFsFileEntry, ArchiveError> {
        let off = file_off as u64;
        if off
            .checked_add(ROMFS_FILE_ENTRY_MIN)
            .is_none_or(|end| end > self.header.file_meta_table_size)
        {
            return Err(ArchiveError::OutOfBounds {
                format: "RomFS",
                detail: format!(
                    "file entry offset {file_off:#x} exceeds file_meta_table ({:#x})",
                    self.header.file_meta_table_size
                ),
            });
        }

        let abs = self.base + self.header.file_meta_table_offset + off;
        let mut hdr = [0u8; 0x20];
        read_exact_at(&mut self.inner, abs, &mut hdr)?;

        let parent = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
        let next_sibling = u32::from_le_bytes(hdr[4..8].try_into().unwrap());
        let data_offset = u64::from_le_bytes(hdr[8..16].try_into().unwrap());
        let size = u64::from_le_bytes(hdr[16..24].try_into().unwrap());
        let hash_next = u32::from_le_bytes(hdr[24..28].try_into().unwrap());
        let name_len = u32::from_le_bytes(hdr[28..32].try_into().unwrap());

        if name_len > MAX_ROMFS_NAME_LEN
            || off + ROMFS_FILE_ENTRY_MIN + name_len as u64 > self.header.file_meta_table_size
        {
            return Err(ArchiveError::OutOfBounds {
                format: "RomFS",
                detail: format!("file entry {file_off:#x} name length {name_len} out of bounds"),
            });
        }

        let data_avail = self.section_size - self.header.data_offset;
        let end = data_offset
            .checked_add(size)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "RomFS",
                detail: format!("file {file_off:#x} data_offset + size overflows u64"),
            })?;
        if end > data_avail {
            return Err(ArchiveError::OutOfBounds {
                format: "RomFS",
                detail: format!(
                    "file {file_off:#x} data ({data_offset:#x}..{end:#x}) exceeds data section ({data_avail:#x})"
                ),
            });
        }

        let mut raw = vec![0u8; name_len as usize];
        read_exact_at(&mut self.inner, abs + ROMFS_FILE_ENTRY_MIN, &mut raw)?;
        let name = validate_entry_name("RomFS", &raw)?;

        Ok(RomFsFileEntry {
            offset: file_off,
            parent,
            next_sibling,
            data_offset,
            size,
            hash_next,
            name,
        })
    }

    fn find_child_dir_by_hash(
        &mut self,
        parent_off: u32,
        name: &str,
    ) -> Result<Option<RomFsDirEntry>, ArchiveError> {
        let buckets = self.header.dir_hash_table_size / 4;
        if buckets == 0 {
            return self.find_child_dir_by_sibling(parent_off, name);
        }
        let hash = calc_path_hash(parent_off, name.as_bytes());
        let bucket = (hash as u64) % buckets;
        let mut cur = read_u32_le_at(
            &mut self.inner,
            self.base + self.header.dir_hash_table_offset + bucket * 4,
        )?;
        let max_steps = (self.header.dir_meta_table_size / ROMFS_DIR_ENTRY_MIN).saturating_add(1);
        let mut steps = 0u64;
        let mut seen = HashSet::new();

        while cur != ROMFS_NONE {
            steps += 1;
            if steps > max_steps || !seen.insert(cur) {
                return Err(ArchiveError::CyclicStructure {
                    format: "RomFS",
                    detail: format!("cycle in dir hash chain at {cur:#x}"),
                });
            }
            let entry = self.read_dir_entry(cur)?;
            if entry.parent == parent_off && entry.name == name {
                return Ok(Some(entry));
            }
            cur = entry.hash_next;
        }
        Ok(None)
    }

    fn find_child_dir_by_sibling(
        &mut self,
        parent_off: u32,
        name: &str,
    ) -> Result<Option<RomFsDirEntry>, ArchiveError> {
        let parent = self.read_dir_entry(parent_off)?;
        let mut cur = parent.first_child_dir;
        let max_steps = (self.header.dir_meta_table_size / ROMFS_DIR_ENTRY_MIN).saturating_add(1);
        let mut steps = 0u64;
        let mut seen = HashSet::new();

        while cur != ROMFS_NONE {
            steps += 1;
            if steps > max_steps || !seen.insert(cur) {
                return Err(ArchiveError::CyclicStructure {
                    format: "RomFS",
                    detail: format!("cycle in dir sibling chain at {cur:#x}"),
                });
            }
            let entry = self.read_dir_entry(cur)?;
            if entry.name == name {
                return Ok(Some(entry));
            }
            cur = entry.next_sibling;
        }
        Ok(None)
    }

    fn find_child_file_by_hash(
        &mut self,
        parent_off: u32,
        name: &str,
    ) -> Result<Option<RomFsFileEntry>, ArchiveError> {
        let buckets = self.header.file_hash_table_size / 4;
        if buckets == 0 {
            return self.find_child_file_by_sibling(parent_off, name);
        }
        let hash = calc_path_hash(parent_off, name.as_bytes());
        let bucket = (hash as u64) % buckets;
        let mut cur = read_u32_le_at(
            &mut self.inner,
            self.base + self.header.file_hash_table_offset + bucket * 4,
        )?;
        let max_steps =
            (self.header.file_meta_table_size / ROMFS_FILE_ENTRY_MIN).saturating_add(1);
        let mut steps = 0u64;
        let mut seen = HashSet::new();

        while cur != ROMFS_NONE {
            steps += 1;
            if steps > max_steps || !seen.insert(cur) {
                return Err(ArchiveError::CyclicStructure {
                    format: "RomFS",
                    detail: format!("cycle in file hash chain at {cur:#x}"),
                });
            }
            let entry = self.read_file_entry(cur)?;
            if entry.parent == parent_off && entry.name == name {
                return Ok(Some(entry));
            }
            cur = entry.hash_next;
        }
        Ok(None)
    }

    fn find_child_file_by_sibling(
        &mut self,
        parent_off: u32,
        name: &str,
    ) -> Result<Option<RomFsFileEntry>, ArchiveError> {
        let parent = self.read_dir_entry(parent_off)?;
        let mut cur = parent.first_file;
        let max_steps =
            (self.header.file_meta_table_size / ROMFS_FILE_ENTRY_MIN).saturating_add(1);
        let mut steps = 0u64;
        let mut seen = HashSet::new();

        while cur != ROMFS_NONE {
            steps += 1;
            if steps > max_steps || !seen.insert(cur) {
                return Err(ArchiveError::CyclicStructure {
                    format: "RomFS",
                    detail: format!("cycle in file sibling chain at {cur:#x}"),
                });
            }
            let entry = self.read_file_entry(cur)?;
            if entry.name == name {
                return Ok(Some(entry));
            }
            cur = entry.next_sibling;
        }
        Ok(None)
    }

    fn split_rel_path(path: &str) -> Result<Vec<&str>, ArchiveError> {
        let mut parts = Vec::new();
        for seg in path.split('/') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." || seg.contains('\\') || seg.contains('\0') {
                return Err(ArchiveError::InvalidName {
                    format: "RomFS",
                    detail: format!("unsafe path segment in {path:?}"),
                });
            }
            parts.push(seg);
        }
        Ok(parts)
    }

    /// Resolves a directory path (empty or `"/"` resolves to root directory `0`).
    pub fn find_dir(&mut self, path: &str) -> Result<RomFsDirEntry, ArchiveError> {
        let parts = Self::split_rel_path(path)?;
        let mut cur = self.read_dir_entry(0)?;
        for seg in parts {
            cur = self
                .find_child_dir_by_hash(cur.offset, seg)?
                .ok_or_else(|| ArchiveError::NotFound {
                    path: path.to_string(),
                })?;
        }
        Ok(cur)
    }

    /// Resolves a file path via hash metadata traversal without loading unrelated entries.
    pub fn find_file(&mut self, path: &str) -> Result<RomFsFileEntry, ArchiveError> {
        let parts = Self::split_rel_path(path)?;
        let Some((&file_name, dir_parts)) = parts.split_last() else {
            return Err(ArchiveError::IsADirectory {
                path: path.to_string(),
            });
        };
        let mut dir_off = 0u32;
        for seg in dir_parts {
            let d = self
                .find_child_dir_by_hash(dir_off, seg)?
                .ok_or_else(|| ArchiveError::NotFound {
                    path: path.to_string(),
                })?;
            dir_off = d.offset;
        }
        self.find_child_file_by_hash(dir_off, file_name)?
            .ok_or_else(|| ArchiveError::NotFound {
                path: path.to_string(),
            })
    }

    /// Lists direct child directories and files of `path` without touching unrelated subtrees.
    pub fn list_dir(&mut self, path: &str) -> Result<RomFsDirListing, ArchiveError> {
        let dir = self.find_dir(path)?;
        let mut out = RomFsDirListing::default();

        let max_dirs = (self.header.dir_meta_table_size / ROMFS_DIR_ENTRY_MIN).saturating_add(1);
        let mut cur_dir = dir.first_child_dir;
        let mut seen_d = HashSet::new();
        while cur_dir != ROMFS_NONE {
            if seen_d.len() as u64 >= max_dirs || !seen_d.insert(cur_dir) {
                return Err(ArchiveError::CyclicStructure {
                    format: "RomFS",
                    detail: format!("cycle listing subdirs at {cur_dir:#x}"),
                });
            }
            let entry = self.read_dir_entry(cur_dir)?;
            cur_dir = entry.next_sibling;
            out.dirs.push(entry);
        }

        let max_files =
            (self.header.file_meta_table_size / ROMFS_FILE_ENTRY_MIN).saturating_add(1);
        let mut cur_file = dir.first_file;
        let mut seen_f = HashSet::new();
        while cur_file != ROMFS_NONE {
            if seen_f.len() as u64 >= max_files || !seen_f.insert(cur_file) {
                return Err(ArchiveError::CyclicStructure {
                    format: "RomFS",
                    detail: format!("cycle listing files at {cur_file:#x}"),
                });
            }
            let entry = self.read_file_entry(cur_file)?;
            cur_file = entry.next_sibling;
            out.files.push(entry);
        }

        Ok(out)
    }

    /// Streams a file by path via [`BoundedReader`].
    pub fn open_file(&mut self, path: &str) -> Result<BoundedReader<&mut R>, ArchiveError> {
        let entry = self.find_file(path)?;
        self.open_entry(&entry)
    }

    /// Streams a resolved [`RomFsFileEntry`] via [`BoundedReader`].
    pub fn open_entry(
        &mut self,
        entry: &RomFsFileEntry,
    ) -> Result<BoundedReader<&mut R>, ArchiveError> {
        let abs = self
            .base
            .checked_add(self.header.data_offset)
            .and_then(|v| v.checked_add(entry.data_offset))
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "RomFS",
                detail: "file absolute offset overflow".to_string(),
            })?;
        BoundedReader::new(&mut self.inner, abs, entry.size)
    }

    /// Copies the file at `path` into `writer` using a fixed 64 KiB buffer.
    pub fn copy_file(&mut self, path: &str, writer: &mut impl Write) -> Result<u64, ArchiveError> {
        let entry = self.find_file(path)?;
        let mut reader = self.open_entry(&entry)?;
        copy_stream_bounded(&mut reader, writer, entry.size)
    }

    /// Streaming depth-first traversal invoking `visit(rel_path, &file_entry)` for every file.
    ///
    /// Keeps only the active ancestor stack and global cycle budget in memory (`O(depth)`),
    /// never collecting the full RomFS directory tree.
    pub fn walk_files<F>(&mut self, mut visit: F) -> Result<(), ArchiveError>
    where
        F: FnMut(&str, &RomFsFileEntry) -> Result<(), ArchiveError>,
    {
        struct Frame {
            prefix: String,
            next_dir: u32,
            next_file: u32,
        }

        let root = self.read_dir_entry(0)?;
        let max_dirs = (self.header.dir_meta_table_size / ROMFS_DIR_ENTRY_MIN).saturating_add(1);
        let max_files =
            (self.header.file_meta_table_size / ROMFS_FILE_ENTRY_MIN).saturating_add(1);
        let mut visited_dirs = HashSet::new();
        let mut visited_files = HashSet::new();
        visited_dirs.insert(0u32);

        let mut stack = vec![Frame {
            prefix: String::new(),
            next_dir: root.first_child_dir,
            next_file: root.first_file,
        }];

        while !stack.is_empty() {
            let depth = stack.len();
            let top = stack.last_mut().unwrap();
            if top.next_file != ROMFS_NONE {
                let foff = top.next_file;
                if visited_files.len() as u64 >= max_files || !visited_files.insert(foff) {
                    return Err(ArchiveError::CyclicStructure {
                        format: "RomFS",
                        detail: format!("cycle in file walk at {foff:#x}"),
                    });
                }
                let entry = self.read_file_entry(foff)?;
                top.next_file = entry.next_sibling;
                let rel = if top.prefix.is_empty() {
                    entry.name.clone()
                } else {
                    format!("{}/{}", top.prefix, entry.name)
                };
                visit(&rel, &entry)?;
                continue;
            }

            if top.next_dir != ROMFS_NONE {
                let doff = top.next_dir;
                if visited_dirs.len() as u64 >= max_dirs || !visited_dirs.insert(doff) {
                    return Err(ArchiveError::CyclicStructure {
                        format: "RomFS",
                        detail: format!("cycle in dir walk at {doff:#x}"),
                    });
                }
                if depth >= MAX_ROMFS_DEPTH {
                    return Err(ArchiveError::CyclicStructure {
                        format: "RomFS",
                        detail: "RomFS directory nesting exceeds max depth".to_string(),
                    });
                }
                let entry = self.read_dir_entry(doff)?;
                top.next_dir = entry.next_sibling;
                let sub_prefix = if top.prefix.is_empty() {
                    entry.name.clone()
                } else {
                    format!("{}/{}", top.prefix, entry.name)
                };
                stack.push(Frame {
                    prefix: sub_prefix,
                    next_dir: entry.first_child_dir,
                    next_file: entry.first_file,
                });
                continue;
            }

            stack.pop();
        }
        Ok(())
    }

    /// Consumes the reader and returns the underlying stream.
    pub fn into_inner(self) -> R {
        self.inner
    }
}

fn hash_table_len(entries: usize) -> usize {
    if entries < 3 {
        3
    } else if entries < 19 {
        entries | 1
    } else {
        let mut count = entries;
        while count % 2 == 0
            || count % 3 == 0
            || count % 5 == 0
            || count % 7 == 0
            || count % 11 == 0
            || count % 13 == 0
            || count % 17 == 0
        {
            count += 1;
        }
        count
    }
}

/// Builds a valid Nintendo Switch RomFS image (with full hash tables & metadata) from `(path, data)`.
pub fn build_romfs(files: &[(&str, &[u8])]) -> Vec<u8> {
    let sizes: Vec<_> = files.iter().map(|&(path, bytes)| (path, bytes.len() as u64)).collect();
    let (mut out, order) = romfs_layout(&sizes);
    for index in order {
        out.resize(out.len().next_multiple_of(16), 0);
        out.extend_from_slice(files[index].1);
    }
    out
}

/// Return the header and metadata, then the input indices in data order.
/// Append each payload at the next 16-byte boundary, including empty files.
/// The caller validates paths and bounds the file count, sizes and total name length.
pub fn romfs_layout(files: &[(&str, u64)]) -> (Vec<u8>, Vec<usize>) {
    let (prefix, offsets) = romfs_layout_aligned(files, 0, |_| 16);
    (prefix, offsets.into_iter().map(|(index, _)| index).collect())
}

/// Return (input index, byte offset from the RomFS header) for each payload.
/// The enclosing image may require alignment relative to its own block origin.
/// The caller supplies a 16-byte aligned origin and power-of-two alignments >= 16.
pub fn romfs_layout_aligned(
    files: &[(&str, u64)],
    origin: u64,
    alignment: impl Fn(u64) -> u64,
) -> (Vec<u8>, Vec<(usize, u64)>) {
    #[derive(Default)]
    struct TreeDir<'a> {
        dirs: BTreeMap<&'a str, TreeDir<'a>>,
        files: BTreeMap<&'a str, (usize, u64)>,
    }

    let mut root = TreeDir::default();
    for (index, &(path, size)) in files.iter().enumerate() {
        let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        let Some((&fname, dparts)) = parts.split_last() else {
            continue;
        };
        let mut cur = &mut root;
        for &d in dparts {
            cur = cur.dirs.entry(d).or_default();
        }
        cur.files.insert(fname, (index, size));
    }

    struct RawDir {
        parent: u32,
        next_sibling: u32,
        first_child_dir: u32,
        first_file: u32,
        hash_next: u32,
        name: String,
    }
    struct RawFile {
        parent: u32,
        next_sibling: u32,
        data_offset: u64,
        index: usize,
        size: u64,
        hash_next: u32,
        name: String,
    }

    struct BuildState {
        dirs: Vec<RawDir>,
        dir_offsets: Vec<u32>,
        raw_files: Vec<RawFile>,
        file_offsets: Vec<u32>,
        dir_table_size: u32,
        file_table_size: u32,
    }

    let mut state = BuildState {
        dirs: Vec::new(),
        dir_offsets: Vec::new(),
        raw_files: Vec::new(),
        file_offsets: Vec::new(),
        dir_table_size: 0,
        file_table_size: 0,
    };

    fn alloc_dir(
        node: &TreeDir<'_>,
        name: &str,
        parent_off: u32,
        state: &mut BuildState,
    ) -> usize {
        let idx = state.dirs.len();
        let off = state.dir_table_size;
        let nlen = name.len();
        let padded = (nlen + 3) & !3;
        state.dir_table_size += 0x18 + padded as u32;
        state.dir_offsets.push(off);
        state.dirs.push(RawDir {
            parent: parent_off,
            next_sibling: ROMFS_NONE,
            first_child_dir: ROMFS_NONE,
            first_file: ROMFS_NONE,
            hash_next: ROMFS_NONE,
            name: name.to_string(),
        });

        let mut prev_child: Option<usize> = None;
        for (dname, child) in &node.dirs {
            let cidx = alloc_dir(child, dname, off, state);
            if let Some(p) = prev_child {
                state.dirs[p].next_sibling = state.dir_offsets[cidx];
            } else {
                state.dirs[idx].first_child_dir = state.dir_offsets[cidx];
            }
            prev_child = Some(cidx);
        }
        idx
    }

    fn populate_files(node: &TreeDir<'_>, dir_idx: usize, state: &mut BuildState) {
        let parent_off = state.dir_offsets[dir_idx];
        let mut prev_file: Option<usize> = None;
        for (&fname, &(index, size)) in &node.files {
            let fidx = state.raw_files.len();
            let foff = state.file_table_size;
            let padded = (fname.len() + 3) & !3;
            state.file_table_size += 0x20 + padded as u32;
            state.file_offsets.push(foff);
            state.raw_files.push(RawFile {
                parent: parent_off,
                next_sibling: ROMFS_NONE,
                data_offset: 0,
                index,
                size,
                hash_next: ROMFS_NONE,
                name: fname.to_string(),
            });
            if let Some(pf) = prev_file {
                state.raw_files[pf].next_sibling = foff;
            } else {
                state.dirs[dir_idx].first_file = foff;
            }
            prev_file = Some(fidx);
        }
        let mut child_off = state.dirs[dir_idx].first_child_dir;
        for child in node.dirs.values() {
            let cidx = state
                .dir_offsets
                .binary_search(&child_off)
                .unwrap();
            let next_sib = state.dirs[cidx].next_sibling;
            populate_files(child, cidx, state);
            child_off = next_sib;
        }
    }

    let root_idx = alloc_dir(&root, "", 0, &mut state);
    populate_files(&root, root_idx, &mut state);

    let BuildState {
        mut dirs,
        dir_offsets,
        mut raw_files,
        file_offsets,
        dir_table_size,
        file_table_size,
    } = state;

    let dir_buckets = hash_table_len(dirs.len());
    let file_buckets = hash_table_len(raw_files.len());
    let mut dir_hash = vec![ROMFS_NONE; dir_buckets];
    let mut file_hash = vec![ROMFS_NONE; file_buckets];

    for (idx, off) in dir_offsets.iter().enumerate() {
        let h = calc_path_hash(dirs[idx].parent, dirs[idx].name.as_bytes()) as usize % dir_buckets;
        dirs[idx].hash_next = dir_hash[h];
        dir_hash[h] = *off;
    }
    for (idx, off) in file_offsets.iter().enumerate() {
        let h = calc_path_hash(raw_files[idx].parent, raw_files[idx].name.as_bytes()) as usize
            % file_buckets;
        raw_files[idx].hash_next = file_hash[h];
        file_hash[h] = *off;
    }

    let dir_hash_off = ROMFS_HEADER_SIZE;
    let dir_hash_sz = (dir_buckets * 4) as u64;
    let dir_meta_off = dir_hash_off + dir_hash_sz;
    let dir_meta_sz = dir_table_size as u64;
    let file_hash_off = dir_meta_off + dir_meta_sz;
    let file_hash_sz = (file_buckets * 4) as u64;
    let file_meta_off = file_hash_off + file_hash_sz;
    let file_meta_sz = file_table_size as u64;
    let data_off = (file_meta_off + file_meta_sz + 0x1ff) & !0x1ff;

    let mut out = vec![0u8; data_off as usize];
    let mut write_u64 = |at: usize, val: u64| out[at..at + 8].copy_from_slice(&val.to_le_bytes());
    write_u64(0x00, ROMFS_HEADER_SIZE);
    write_u64(0x08, dir_hash_off);
    write_u64(0x10, dir_hash_sz);
    write_u64(0x18, dir_meta_off);
    write_u64(0x20, dir_meta_sz);
    write_u64(0x28, file_hash_off);
    write_u64(0x30, file_hash_sz);
    write_u64(0x38, file_meta_off);
    write_u64(0x40, file_meta_sz);
    write_u64(0x48, data_off);

    for (i, &v) in dir_hash.iter().enumerate() {
        let p = dir_hash_off as usize + i * 4;
        out[p..p + 4].copy_from_slice(&v.to_le_bytes());
    }
    for (idx, d) in dirs.iter().enumerate() {
        let p = dir_meta_off as usize + dir_offsets[idx] as usize;
        out[p..p + 4].copy_from_slice(&d.parent.to_le_bytes());
        out[p + 4..p + 8].copy_from_slice(&d.next_sibling.to_le_bytes());
        out[p + 8..p + 12].copy_from_slice(&d.first_child_dir.to_le_bytes());
        out[p + 12..p + 16].copy_from_slice(&d.first_file.to_le_bytes());
        out[p + 16..p + 20].copy_from_slice(&d.hash_next.to_le_bytes());
        out[p + 20..p + 24].copy_from_slice(&(d.name.len() as u32).to_le_bytes());
        out[p + 24..p + 24 + d.name.len()].copy_from_slice(d.name.as_bytes());
    }
    for (i, &v) in file_hash.iter().enumerate() {
        let p = file_hash_off as usize + i * 4;
        out[p..p + 4].copy_from_slice(&v.to_le_bytes());
    }
    let mut end = origin + data_off;
    for (idx, f) in raw_files.iter_mut().enumerate() {
        let at = end.next_multiple_of(alignment(f.size));
        f.data_offset = at - origin - data_off;
        end = at + f.size;
        let p = file_meta_off as usize + file_offsets[idx] as usize;
        out[p..p + 4].copy_from_slice(&f.parent.to_le_bytes());
        out[p + 4..p + 8].copy_from_slice(&f.next_sibling.to_le_bytes());
        out[p + 8..p + 16].copy_from_slice(&f.data_offset.to_le_bytes());
        out[p + 16..p + 24].copy_from_slice(&f.size.to_le_bytes());
        out[p + 24..p + 28].copy_from_slice(&f.hash_next.to_le_bytes());
        out[p + 28..p + 32].copy_from_slice(&(f.name.len() as u32).to_le_bytes());
        out[p + 32..p + 32 + f.name.len()].copy_from_slice(f.name.as_bytes());
    }
    let offsets = raw_files.into_iter().map(|f| (f.index, data_off + f.data_offset)).collect();
    (out, offsets)
}
