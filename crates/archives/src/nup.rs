// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Streaming NUP container index reader (SPEC 1.0-draft) and layered RomFS lookup.
// Format and validation semantics refactored from Peanuts Native's
// engine/peanuts/peanuts_nup.c, engine/host/nup_image.h, and packer/nup.py (davdxpx, igawa6).

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Seek, SeekFrom, Write};

use sha2::{Digest, Sha256};

use crate::bounded::{copy_stream_bounded, read_exact_at, stream_len, validate_entry_name, BoundedReader, STREAM_BUF_SIZE};
use crate::error::ArchiveError;

/// NUP superblock magic (`"NUP\x01"`).
pub const NUP_MAGIC: [u8; 4] = *b"NUP\x01";

/// NUP TOC header magic (`"TOC\x01"`).
pub const TOC_MAGIC: [u8; 4] = *b"TOC\x01";

/// Sentinel index for absent directory (`0xFFFF_FFFF`).
pub const NUP_NONE: u32 = 0xFFFF_FFFF;

/// Fixed NUP superblock size (`0x80` bytes).
pub const NUP_SUPERBLOCK_SIZE: u64 = 0x80;

/// Fixed NUP TOC header size (`0x30` bytes).
pub const NUP_TOC_HEADER_SIZE: u64 = 0x30;

/// Fixed NUP package record size (`0x40` bytes).
pub const NUP_PACKAGE_RECORD_SIZE: u64 = 0x40;

/// Fixed NUP directory record size (`0x18` bytes).
pub const NUP_DIR_RECORD_SIZE: u64 = 0x18;

/// Fixed NUP file record size (`0x50` bytes).
pub const NUP_FILE_RECORD_SIZE: u64 = 0x50;

/// Maximum directory name length matching `nup_image.h`.
pub const MAX_NUP_NAME_LEN: u32 = 0x300;

/// Default maximum TOC size accepted (128 MiB).
pub const DEFAULT_MAX_TOC_SIZE: u64 = 128 * 1024 * 1024;

/// Maximum package count accepted in a NUP header.
pub const MAX_NUP_PACKAGES: u32 = 4096;

/// NUP package kind (`0..5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum NupPackageKind {
    Base = 0,
    Update = 1,
    Addon = 2,
    AddonUpdate = 3,
    System = 4,
}

impl NupPackageKind {
    fn from_u8(v: u8) -> Result<Self, ArchiveError> {
        match v {
            0 => Ok(Self::Base),
            1 => Ok(Self::Update),
            2 => Ok(Self::Addon),
            3 => Ok(Self::AddonUpdate),
            4 => Ok(Self::System),
            _ => Err(ArchiveError::CorruptData {
                format: "NUP",
                detail: format!("unknown package kind {v}"),
            }),
        }
    }
}

/// NUP file payload codec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum NupCodec {
    Raw = 0,
    Zstd = 1,
}

impl NupCodec {
    fn from_u8(v: u8) -> Result<Self, ArchiveError> {
        match v {
            0 => Ok(Self::Raw),
            1 => Ok(Self::Zstd),
            _ => Err(ArchiveError::UnsupportedCodec {
                format: "NUP",
                codec: v,
            }),
        }
    }
}

/// Which subtree of a NUP package to inspect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NupSubtree {
    Root,
    Exefs,
    Romfs,
}

/// Parsed NUP superblock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NupSuperblock {
    pub header_size: u16,
    pub header_version: u16,
    pub toc_offset: u64,
    pub toc_size: u64,
    pub toc_sha256: [u8; 32],
    pub blob_offset: u64,
    pub file_size: u64,
    pub package_count: u32,
    pub flags: u32,
    pub uuid: [u8; 16],
}

/// Parsed NUP package entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NupPackage {
    pub index: u32,
    pub title_id: u64,
    pub root_dir: u32,
    pub exefs_dir: u32,
    pub romfs_dir: u32,
    pub version: u32,
    pub kind: NupPackageKind,
    pub flags: u8,
    pub meta_offset: u64,
    pub meta_size: u32,
    pub program_index: u8,
}

/// Directory record read on demand from the NUP TOC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NupDirRecord {
    pub id: u32,
    pub name: String,
    pub first_kid: u32,
    pub kid_count: u32,
}

/// File record read on demand from the NUP TOC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NupFileRecord {
    pub id: u32,
    pub name: String,
    pub size: u64,
    pub extent_offset: u64,
    pub extent_stored: u64,
    pub sha256: [u8; 32],
    pub codec: NupCodec,
}

/// Resolved child node of a NUP directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NupNode {
    Dir(NupDirRecord),
    File(NupFileRecord),
}

/// Refuses a package whose directories are not a tree (packer/nup.py `_check_tree`): one that holds a directory above it, or
/// one directory twice, would keep a walk of the package going for ever. Packages may share a directory.
fn check_tree<R: Read + Seek>(
    reader: &mut R,
    dirs_at: u64,
    dir_count: u64,
    kids_at: u64,
    kid_count: u64,
    packages: impl Iterator<Item = (u32, [u32; 3])>,
) -> Result<(), ArchiveError> {
    let corrupt = |detail: String| ArchiveError::CorruptData { format: "NUP", detail };
    let mut dirs = vec![0u8; (dir_count * NUP_DIR_RECORD_SIZE) as usize];
    read_exact_at(reader, dirs_at, &mut dirs)?;
    let mut kids = vec![0u8; (kid_count * 4) as usize];
    read_exact_at(reader, kids_at, &mut kids)?;
    let u32_at = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
    for (package, starts) in packages {
        let mut seen = vec![false; dir_count as usize];
        // exefs and romfs are most often the root's own children: walked from it, skipped here
        for start in starts {
            if start == NUP_NONE || std::mem::replace(&mut seen[start as usize], true) {
                continue;
            }
            let mut stack = vec![start];
            while let Some(d) = stack.pop() {
                let rec = d as usize * NUP_DIR_RECORD_SIZE as usize;
                let first = u32_at(&dirs, rec + 8) as u64;
                let end = first + u32_at(&dirs, rec + 12) as u64;
                if end > kid_count {
                    return Err(corrupt(format!("directory {d} has children out of range")));
                }
                for k in first..end {
                    let kid = u32_at(&kids, k as usize * 4);
                    if (kid as u64) < dir_count {
                        if std::mem::replace(&mut seen[kid as usize], true) {
                            return Err(corrupt(format!(
                                "directory {kid} is reached twice in package {package} (a cycle or a shared directory)"
                            )));
                        }
                        stack.push(kid);
                    }
                }
            }
        }
    }
    Ok(())
}

// A walk alternates between four tables. Keep a separate window for each so that
// reading a name or streaming a payload doesn't evict the next file record.
struct TocWindow {
    base: u64,
    size: u64,
    start: u64,
    bytes: Vec<u8>,
}

impl TocWindow {
    fn new(base: u64, size: u64) -> Self {
        Self { base, size, start: 0, bytes: Vec::new() }
    }

    // Callers validate the record ID or name range against this table first.
    fn read<R: Read + Seek>(&mut self, reader: &mut R, off: u64, len: usize) -> Result<&[u8], ArchiveError> {
        const WINDOW: u64 = 16 * 1024;
        debug_assert!(off + len as u64 <= self.size && len as u64 <= WINDOW / 2);
        if off < self.start || off + len as u64 > self.start + self.bytes.len() as u64 {
            // Leave space for records and names crossing an alignment boundary.
            self.start = off / (WINDOW / 2) * (WINDOW / 2);
            let take = WINDOW.min(self.size - self.start) as usize;
            if take > self.bytes.capacity() {
                self.bytes.reserve_exact(take - self.bytes.len());
            }
            self.bytes.resize(take, 0);
            if let Err(e) = read_exact_at(reader, self.base + self.start, &mut self.bytes) {
                self.bytes.clear();
                return Err(e);
            }
        }
        let at = (off - self.start) as usize;
        Ok(&self.bytes[at..at + len])
    }
}

/// Streaming NUP index reader over `Read + Seek`.
///
/// Verifies the superblock and TOC SHA-256 using a fixed 64 KiB streaming buffer and the directories' tree
/// ([`check_tree`], which holds the directory and child tables while it runs), then performs binary-search child lookups
/// with at most 64 KiB of cached TOC data per reader.
pub struct NupReader<R> {
    inner: R,
    superblock: NupSuperblock,
    dir_count: u64,
    file_count: u64,
    dirs: TocWindow,
    files: TocWindow,
    kids: TocWindow,
    nkids: u64,
    pool: TocWindow,
    packages: Vec<NupPackage>,
}

impl<R: Read + Seek> NupReader<R> {
    /// Opens a NUP file and verifies its superblock + TOC SHA-256 streamingly.
    pub fn open(reader: R) -> Result<Self, ArchiveError> {
        Self::open_with_max_toc(reader, DEFAULT_MAX_TOC_SIZE)
    }

    /// Opens a NUP file with an explicit maximum TOC size limit.
    pub fn open_with_max_toc(mut reader: R, max_toc_size: u64) -> Result<Self, ArchiveError> {
        let actual_size = stream_len(&mut reader)?;
        if actual_size < NUP_SUPERBLOCK_SIZE {
            return Err(ArchiveError::TruncatedHeader {
                format: "NUP",
                expected: NUP_SUPERBLOCK_SIZE as usize,
                actual: actual_size as usize,
            });
        }
        let mut sb = [0u8; NUP_SUPERBLOCK_SIZE as usize];
        read_exact_at(&mut reader, 0, &mut sb)?;
        if sb[0..4] != NUP_MAGIC {
            return Err(ArchiveError::InvalidMagic {
                format: "NUP",
                found: [sb[0], sb[1], sb[2], sb[3]],
            });
        }

        let header_size = u16::from_le_bytes([sb[4], sb[5]]);
        let header_version = u16::from_le_bytes([sb[6], sb[7]]);
        let toc_offset = u64::from_le_bytes(sb[8..16].try_into().unwrap());
        let toc_size = u64::from_le_bytes(sb[16..24].try_into().unwrap());
        let mut toc_sha256 = [0u8; 32];
        toc_sha256.copy_from_slice(&sb[24..56]);
        let blob_offset = u64::from_le_bytes(sb[56..64].try_into().unwrap());
        let file_size = u64::from_le_bytes(sb[64..72].try_into().unwrap());
        let package_count = u32::from_le_bytes(sb[72..76].try_into().unwrap());
        let flags = u32::from_le_bytes(sb[76..80].try_into().unwrap());
        let mut uuid = [0u8; 16];
        uuid.copy_from_slice(&sb[80..96]);

        if (header_size as u64) < NUP_SUPERBLOCK_SIZE || toc_offset != header_size as u64 {
            return Err(ArchiveError::CorruptData {
                format: "NUP",
                detail: format!("bad header_size {header_size:#x} / toc_offset {toc_offset:#x}"),
            });
        }
        if flags != 0 {
            return Err(ArchiveError::CorruptData {
                format: "NUP",
                detail: format!("unknown superblock flags {flags:#x}"),
            });
        }
        if file_size != actual_size {
            return Err(ArchiveError::OutOfBounds {
                format: "NUP",
                detail: format!(
                    "superblock file_size {file_size} does not match actual stream length {actual_size}"
                ),
            });
        }
        if toc_size < NUP_TOC_HEADER_SIZE {
            return Err(ArchiveError::TruncatedHeader {
                format: "NUP TOC",
                expected: NUP_TOC_HEADER_SIZE as usize,
                actual: toc_size as usize,
            });
        }
        if toc_size > max_toc_size {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "NUP TOC",
                claimed: toc_size,
                limit: max_toc_size,
            });
        }
        let toc_end = toc_offset
            .checked_add(toc_size)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "NUP",
                detail: "toc_offset + toc_size overflow".to_string(),
            })?;
        if blob_offset % 16 != 0 || blob_offset < toc_end || blob_offset > file_size {
            return Err(ArchiveError::OutOfBounds {
                format: "NUP",
                detail: format!(
                    "bad blob_offset {blob_offset:#x} relative to toc_end {toc_end:#x} and file_size {file_size:#x}"
                ),
            });
        }
        if package_count == 0 || package_count > MAX_NUP_PACKAGES {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "NUP",
                claimed: package_count as u64,
                limit: MAX_NUP_PACKAGES as u64,
            });
        }

        // Verify TOC SHA-256 streamingly in 64 KiB chunks before trusting any TOC value.
        reader.seek(SeekFrom::Start(toc_offset))?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; STREAM_BUF_SIZE];
        let mut rem = toc_size;
        while rem > 0 {
            let take = (rem.min(buf.len() as u64)) as usize;
            reader.read_exact(&mut buf[..take])?;
            hasher.update(&buf[..take]);
            rem -= take as u64;
        }
        let digest: [u8; 32] = hasher.finalize().into();
        if digest != toc_sha256 {
            return Err(ArchiveError::HashMismatch {
                format: "NUP",
                detail: "TOC SHA-256 mismatch".to_string(),
            });
        }

        let mut th = [0u8; NUP_TOC_HEADER_SIZE as usize];
        read_exact_at(&mut reader, toc_offset, &mut th)?;
        if th[0..4] != TOC_MAGIC {
            return Err(ArchiveError::InvalidMagic {
                format: "NUP TOC",
                found: [th[0], th[1], th[2], th[3]],
            });
        }
        let toc_npk = u32::from_le_bytes(th[4..8].try_into().unwrap());
        if toc_npk != package_count {
            return Err(ArchiveError::CorruptData {
                format: "NUP",
                detail: format!(
                    "superblock package_count {package_count} != TOC count {toc_npk}"
                ),
            });
        }
        let nd = u64::from_le_bytes(th[8..16].try_into().unwrap());
        let nf = u64::from_le_bytes(th[16..24].try_into().unwrap());
        let pool_offset = u64::from_le_bytes(th[24..32].try_into().unwrap());
        let pool_size = u64::from_le_bytes(th[32..40].try_into().unwrap());

        if nd > toc_size / NUP_DIR_RECORD_SIZE
            || nf > toc_size / NUP_FILE_RECORD_SIZE
            || nd.saturating_add(nf) >= NUP_NONE as u64
        {
            return Err(ArchiveError::OutOfBounds {
                format: "NUP TOC",
                detail: format!("directory/file counts ({nd}, {nf}) exceed TOC bounds"),
            });
        }

        let o_pkg = NUP_TOC_HEADER_SIZE;
        let o_dir = o_pkg + (package_count as u64) * NUP_PACKAGE_RECORD_SIZE;
        let o_file = o_dir + nd * NUP_DIR_RECORD_SIZE;
        let o_kids = o_file + nf * NUP_FILE_RECORD_SIZE;
        let pool_end = pool_offset
            .checked_add(pool_size)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "NUP TOC",
                detail: "pool_offset + pool_size overflow".to_string(),
            })?;
        if o_kids > toc_size || pool_offset < o_kids || pool_end > toc_size {
            return Err(ArchiveError::OutOfBounds {
                format: "NUP TOC",
                detail: "TOC regions exceed toc_size".to_string(),
            });
        }
        let nkids = (pool_offset - o_kids) / 4;

        let mut pkg_bytes = vec![0u8; (package_count as usize) * NUP_PACKAGE_RECORD_SIZE as usize];
        read_exact_at(&mut reader, toc_offset + o_pkg, &mut pkg_bytes)?;

        let mut raw_pkgs = Vec::with_capacity(package_count as usize);
        let mut own = 15u8;
        for i in 0..package_count as usize {
            let p = &pkg_bytes[i * 64..(i + 1) * 64];
            let title_id = u64::from_le_bytes(p[0..8].try_into().unwrap());
            let root_dir = u32::from_le_bytes(p[8..12].try_into().unwrap());
            let exefs_dir = u32::from_le_bytes(p[12..16].try_into().unwrap());
            let romfs_dir = u32::from_le_bytes(p[16..20].try_into().unwrap());
            let version = u32::from_le_bytes(p[20..24].try_into().unwrap());
            let kind = NupPackageKind::from_u8(p[24])?;
            let pflags = p[25];
            let meta_offset = u64::from_le_bytes(p[32..40].try_into().unwrap());
            let meta_size = u32::from_le_bytes(p[40..44].try_into().unwrap());

            if pflags & !1 != 0 {
                return Err(ArchiveError::CorruptData {
                    format: "NUP",
                    detail: format!("package {i} has unknown flags {pflags:#x}"),
                });
            }
            if (root_dir as u64) >= nd
                || (exefs_dir != NUP_NONE && (exefs_dir as u64) >= nd)
                || (romfs_dir != NUP_NONE && (romfs_dir as u64) >= nd)
            {
                return Err(ArchiveError::OutOfBounds {
                    format: "NUP",
                    detail: format!("package {i} references directory out of range"),
                });
            }
            if meta_offset != 0 {
                let mend = meta_offset.checked_add(meta_size as u64).ok_or_else(|| {
                    ArchiveError::IntegerOverflow {
                        format: "NUP",
                        detail: "package meta_offset + meta_size overflow".to_string(),
                    }
                })?;
                if meta_offset < toc_end || mend > file_size {
                    return Err(ArchiveError::OutOfBounds {
                        format: "NUP",
                        detail: format!("package {i} meta block out of bounds"),
                    });
                }
            }
            if matches!(kind, NupPackageKind::Base | NupPackageKind::Update) {
                let low = (title_id & 0xf) as u8;
                if low < own {
                    own = low;
                }
            }
            raw_pkgs.push((
                i as u32,
                title_id,
                root_dir,
                exefs_dir,
                romfs_dir,
                version,
                kind,
                pflags,
                meta_offset,
                meta_size,
            ));
        }

        let roots = raw_pkgs.iter().map(|p| (p.0, [p.2, p.3, p.4]));
        check_tree(&mut reader, toc_offset + o_dir, nd, toc_offset + o_kids, nkids, roots)?;

        let packages = raw_pkgs
            .into_iter()
            .map(
                |(
                    index,
                    title_id,
                    root_dir,
                    exefs_dir,
                    romfs_dir,
                    version,
                    kind,
                    flags,
                    meta_offset,
                    meta_size,
                )| {
                    let low = (title_id & 0xf) as u8;
                    let program_index =
                        if matches!(kind, NupPackageKind::Base | NupPackageKind::Update) && low != own {
                            low
                        } else {
                            0
                        };
                    NupPackage {
                        index,
                        title_id,
                        root_dir,
                        exefs_dir,
                        romfs_dir,
                        version,
                        kind,
                        flags,
                        meta_offset,
                        meta_size,
                        program_index,
                    }
                },
            )
            .collect();

        Ok(Self {
            inner: reader,
            superblock: NupSuperblock {
                header_size,
                header_version,
                toc_offset,
                toc_size,
                toc_sha256,
                blob_offset,
                file_size,
                package_count,
                flags,
                uuid,
            },
            dir_count: nd,
            file_count: nf,
            dirs: TocWindow::new(toc_offset + o_dir, o_file - o_dir),
            files: TocWindow::new(toc_offset + o_file, o_kids - o_file),
            kids: TocWindow::new(toc_offset + o_kids, nkids * 4),
            nkids,
            pool: TocWindow::new(toc_offset + pool_offset, pool_size),
            packages,
        })
    }

    pub fn superblock(&self) -> &NupSuperblock {
        &self.superblock
    }

    pub fn packages(&self) -> &[NupPackage] {
        &self.packages
    }

    pub fn dir_count(&self) -> u64 {
        self.dir_count
    }

    pub fn file_count(&self) -> u64 {
        self.file_count
    }

    /// Selects a package matching `peanuts_nup.c` / `nup.py` selector syntax:
    /// `""` (default highest update of program 0, else base), `"base"`, `"update/<ver>"`,
    /// `"addon/<16hex>"`, `"aoc/<dec>"`, or `"program/<n>/base"` / `"program/<n>/update/<ver>"`.
    pub fn select_package(&self, selector: &str) -> Result<&NupPackage, ArchiveError> {
        let mut sel = selector.trim();
        let mut want_prog = 0u8;
        if let Some(rest) = sel.strip_prefix("program/") {
            let Some((prog_str, tail)) = rest.split_once('/') else {
                return Err(ArchiveError::NotFound {
                    path: selector.to_string(),
                });
            };
            let q: u8 = prog_str.parse().map_err(|_| ArchiveError::NotFound {
                path: selector.to_string(),
            })?;
            if !(1..=15).contains(&q) {
                return Err(ArchiveError::NotFound {
                    path: selector.to_string(),
                });
            }
            want_prog = q;
            sel = tail;
        }

        if sel.is_empty() {
            if let Some(upd) = self
                .packages
                .iter()
                .filter(|p| p.kind == NupPackageKind::Update && p.program_index == want_prog)
                .max_by_key(|p| p.version)
            {
                return Ok(upd);
            }
            return self
                .packages
                .iter()
                .find(|p| p.kind == NupPackageKind::Base && p.program_index == want_prog)
                .ok_or_else(|| ArchiveError::NotFound {
                    path: selector.to_string(),
                });
        }

        if sel == "base" {
            return self
                .packages
                .iter()
                .find(|p| p.kind == NupPackageKind::Base && p.program_index == want_prog)
                .ok_or_else(|| ArchiveError::NotFound {
                    path: selector.to_string(),
                });
        }
        if let Some(ver_s) = sel.strip_prefix("update/") {
            let ver: u32 = ver_s.parse().map_err(|_| ArchiveError::NotFound {
                path: selector.to_string(),
            })?;
            return self
                .packages
                .iter()
                .find(|p| {
                    p.kind == NupPackageKind::Update
                        && p.program_index == want_prog
                        && p.version == ver
                })
                .ok_or_else(|| ArchiveError::NotFound {
                    path: selector.to_string(),
                });
        }
        if want_prog == 0 {
            if let Some(tid_s) = sel.strip_prefix("addon/") {
                if tid_s.len() == 16 {
                    let tid = u64::from_str_radix(tid_s, 16).map_err(|_| {
                        ArchiveError::NotFound {
                            path: selector.to_string(),
                        }
                    })?;
                    return self
                        .packages
                        .iter()
                        .find(|p| p.kind == NupPackageKind::Addon && p.title_id == tid)
                        .ok_or_else(|| ArchiveError::NotFound {
                            path: selector.to_string(),
                        });
                }
            }
            if let Some(aoc_s) = sel.strip_prefix("aoc/") {
                let aoc: u64 = aoc_s.parse().map_err(|_| ArchiveError::NotFound {
                    path: selector.to_string(),
                })?;
                return self
                    .packages
                    .iter()
                    .find(|p| p.kind == NupPackageKind::Addon && (p.title_id & 0xfff) == aoc)
                    .ok_or_else(|| ArchiveError::NotFound {
                        path: selector.to_string(),
                    });
            }
        }
        Err(ArchiveError::NotFound {
            path: selector.to_string(),
        })
    }

    fn read_pool_name(&mut self, no: u32, nl: u32, is_root: bool) -> Result<String, ArchiveError> {
        let end = (no as u64)
            .checked_add(nl as u64)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "NUP",
                detail: "name offset + len overflow".to_string(),
            })?;
        if nl > MAX_NUP_NAME_LEN || end > self.pool.size {
            return Err(ArchiveError::OutOfBounds {
                format: "NUP",
                detail: format!("name ({no:#x}..{end:#x}) outside string pool ({:#x})", self.pool.size),
            });
        }
        if is_root && nl == 0 {
            return Ok(String::new());
        }
        let name = self.pool.read(&mut self.inner, no as u64, nl as usize)?;
        validate_entry_name("NUP", name)
    }

    /// Reads a directory record by node id (`id < dir_count`) via `Read + Seek`.
    pub fn read_dir(&mut self, dir_id: u32) -> Result<NupDirRecord, ArchiveError> {
        if (dir_id as u64) >= self.dir_count {
            return Err(ArchiveError::OutOfBounds {
                format: "NUP",
                detail: format!("dir id {dir_id} >= {}", self.dir_count),
            });
        }
        let raw = self.dirs.read(
            &mut self.inner,
            (dir_id as u64) * NUP_DIR_RECORD_SIZE,
            NUP_DIR_RECORD_SIZE as usize,
        )?;
        let no = u32::from_le_bytes(raw[0..4].try_into().unwrap());
        let nl = u32::from_le_bytes(raw[4..8].try_into().unwrap());
        let first_kid = u32::from_le_bytes(raw[8..12].try_into().unwrap());
        let kid_count = u32::from_le_bytes(raw[12..16].try_into().unwrap());

        let kids_end = (first_kid as u64)
            .checked_add(kid_count as u64)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "NUP",
                detail: "first_kid + kid_count overflow".to_string(),
            })?;
        if kids_end > self.nkids {
            return Err(ArchiveError::OutOfBounds {
                format: "NUP",
                detail: format!("dir {dir_id} children ({first_kid}..{kids_end}) > nkids ({})", self.nkids),
            });
        }
        let is_root = self.packages.iter().any(|p| {
            p.root_dir == dir_id || p.romfs_dir == dir_id || p.exefs_dir == dir_id
        });
        let name = self.read_pool_name(no, nl, is_root)?;
        Ok(NupDirRecord {
            id: dir_id,
            name,
            first_kid,
            kid_count,
        })
    }

    /// Reads a file record by node id (`nd <= node_id < nd + nf`) via `Read + Seek`.
    pub fn read_file_node(&mut self, node_id: u32) -> Result<NupFileRecord, ArchiveError> {
        if (node_id as u64) < self.dir_count
            || (node_id as u64) >= self.dir_count + self.file_count
        {
            return Err(ArchiveError::OutOfBounds {
                format: "NUP",
                detail: format!("file node id {node_id} out of range"),
            });
        }
        let fidx = (node_id as u64) - self.dir_count;
        let raw = self.files.read(
            &mut self.inner,
            fidx * NUP_FILE_RECORD_SIZE,
            NUP_FILE_RECORD_SIZE as usize,
        )?;
        let no = u32::from_le_bytes(raw[0..4].try_into().unwrap());
        let nl = u32::from_le_bytes(raw[4..8].try_into().unwrap());
        let size = u64::from_le_bytes(raw[8..16].try_into().unwrap());
        let extent_offset = u64::from_le_bytes(raw[16..24].try_into().unwrap());
        let extent_stored = u64::from_le_bytes(raw[24..32].try_into().unwrap());
        let mut sha256 = [0u8; 32];
        sha256.copy_from_slice(&raw[32..64]);
        let codec = NupCodec::from_u8(raw[64])?;
        let cflags = raw[65];
        if cflags != 0 {
            return Err(ArchiveError::CorruptData {
                format: "NUP",
                detail: format!("file node {node_id} has unknown codec flags {cflags:#x}"),
            });
        }
        if size == 0 {
            if extent_stored != 0 || codec != NupCodec::Raw {
                return Err(ArchiveError::CorruptData {
                    format: "NUP",
                    detail: format!("empty file node {node_id} has non-empty extent"),
                });
            }
        } else {
            if codec == NupCodec::Raw && extent_stored != size {
                return Err(ArchiveError::CorruptData {
                    format: "NUP",
                    detail: format!("raw file node {node_id} extent_stored != size"),
                });
            }
            if extent_stored == 0 {
                return Err(ArchiveError::CorruptData {
                    format: "NUP",
                    detail: format!("non-empty file node {node_id} has empty extent"),
                });
            }
            let ext_end = extent_offset.checked_add(extent_stored).ok_or_else(|| {
                ArchiveError::IntegerOverflow {
                    format: "NUP",
                    detail: "extent_offset + extent_stored overflow".to_string(),
                }
            })?;
            if extent_offset < self.superblock.blob_offset
                || extent_offset % 16 != 0
                || ext_end > self.superblock.file_size
            {
                return Err(ArchiveError::OutOfBounds {
                    format: "NUP",
                    detail: format!("file node {node_id} extent out of blob region"),
                });
            }
        }
        let name = self.read_pool_name(no, nl, false)?;
        Ok(NupFileRecord {
            id: node_id,
            name,
            size,
            extent_offset,
            extent_stored,
            sha256,
            codec,
        })
    }

    fn read_node_name(&mut self, node_id: u32) -> Result<String, ArchiveError> {
        let hdr = if (node_id as u64) < self.dir_count {
            self.dirs.read(&mut self.inner, (node_id as u64) * NUP_DIR_RECORD_SIZE, 8)?
        } else if (node_id as u64) < self.dir_count + self.file_count {
            self.files.read(&mut self.inner, ((node_id as u64) - self.dir_count) * NUP_FILE_RECORD_SIZE, 8)?
        } else {
            return Err(ArchiveError::OutOfBounds {
                format: "NUP",
                detail: format!("child node id {node_id} out of range"),
            });
        };
        let no = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
        let nl = u32::from_le_bytes(hdr[4..8].try_into().unwrap());
        self.read_pool_name(no, nl, false)
    }

    fn read_kid_id(&mut self, kid_slot: u64) -> Result<u32, ArchiveError> {
        let b = self.kids.read(&mut self.inner, kid_slot * 4, 4)?;
        Ok(u32::from_le_bytes(b.try_into().unwrap()))
    }

    /// Search the verified directory tree without materializing sibling lists or reading payloads.
    pub fn contains_file_suffix(&mut self, root: u32, suffix: &str) -> Result<bool, ArchiveError> {
        let mut pending = vec![root];
        let mut seen = vec![false; self.dir_count as usize];
        while let Some(id) = pending.pop() {
            let dir = self.read_dir(id)?;
            // Callers may also pass an arbitrary directory outside the checked package roots.
            if std::mem::replace(&mut seen[id as usize], true) {
                return Err(ArchiveError::CorruptData {
                    format: "NUP",
                    detail: format!("directory {id} reached twice"),
                });
            }
            for i in 0..dir.kid_count as u64 {
                let child = self.read_kid_id(dir.first_kid as u64 + i)?;
                if (child as u64) < self.dir_count {
                    pending.push(child);
                } else if self.read_file_node(child)?.name.ends_with(suffix) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Lists direct child nodes of `dir_id` on disk via `Read + Seek`.
    pub fn list_dir_nodes(&mut self, dir_id: u32) -> Result<Vec<NupNode>, ArchiveError> {
        let dir = self.read_dir(dir_id)?;
        let mut out = Vec::with_capacity((dir.kid_count as usize).min(4096));
        for i in 0..dir.kid_count as u64 {
            let child_id = self.read_kid_id(dir.first_kid as u64 + i)?;
            if (child_id as u64) < self.dir_count {
                out.push(NupNode::Dir(self.read_dir(child_id)?));
            } else {
                out.push(NupNode::File(self.read_file_node(child_id)?));
            }
        }
        Ok(out)
    }

    /// Binary-searches `dir_id`'s sorted children on disk via `Read + Seek`.
    pub fn lookup_child(&mut self, dir_id: u32, name: &str) -> Result<Option<NupNode>, ArchiveError> {
        let dir = self.read_dir(dir_id)?;
        let mut lo = 0u64;
        let mut hi = dir.kid_count as u64;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let child_id = self.read_kid_id(dir.first_kid as u64 + mid)?;
            let child_name = self.read_node_name(child_id)?;
            match child_name.as_bytes().cmp(name.as_bytes()) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => {
                    return if (child_id as u64) < self.dir_count {
                        Ok(Some(NupNode::Dir(self.read_dir(child_id)?)))
                    } else {
                        Ok(Some(NupNode::File(self.read_file_node(child_id)?)))
                    };
                }
            }
        }
        Ok(None)
    }

    /// Resolves a path inside a package's subtree (`Root`, `Exefs`, or `Romfs`).
    pub fn find_in_package(
        &mut self,
        pkg: &NupPackage,
        subtree: NupSubtree,
        path: &str,
    ) -> Result<NupNode, ArchiveError> {
        let start_dir = match subtree {
            NupSubtree::Root => pkg.root_dir,
            NupSubtree::Exefs => pkg.exefs_dir,
            NupSubtree::Romfs => pkg.romfs_dir,
        };
        if start_dir == NUP_NONE {
            return Err(ArchiveError::NotFound {
                path: path.to_string(),
            });
        }
        let mut cur = NupNode::Dir(self.read_dir(start_dir)?);
        for seg in path.split('/') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." || seg.contains('\\') || seg.contains('\0') {
                return Err(ArchiveError::InvalidName {
                    format: "NUP",
                    detail: format!("unsafe path segment in {path:?}"),
                });
            }
            let dir_id = match cur {
                NupNode::Dir(d) => d.id,
                NupNode::File(_) => {
                    return Err(ArchiveError::NotADirectory {
                        path: path.to_string(),
                    });
                }
            };
            cur = self
                .lookup_child(dir_id, seg)?
                .ok_or_else(|| ArchiveError::NotFound {
                    path: path.to_string(),
                })?;
        }
        Ok(cur)
    }

    /// Opens a raw (codec 0) file node as a bounded `Read + Seek` stream.
    pub fn open_file_node(
        &mut self,
        file: &NupFileRecord,
    ) -> Result<BoundedReader<&mut R>, ArchiveError> {
        if file.codec != NupCodec::Raw {
            return Err(ArchiveError::UnsupportedCodec {
                format: "NUP",
                codec: file.codec as u8,
            });
        }
        BoundedReader::new(&mut self.inner, file.extent_offset, file.size)
    }

    /// Opens the stored extent bytes (`extent_offset..extent_offset + extent_stored`) of any file node.
    pub fn open_file_stored_extent(
        &mut self,
        file: &NupFileRecord,
    ) -> Result<BoundedReader<&mut R>, ArchiveError> {
        BoundedReader::new(&mut self.inner, file.extent_offset, file.extent_stored)
    }

    /// Resolves and opens a RomFS file using `peanuts_nup.c` layered semantics:
    /// checks the selected package (e.g. `update/<ver>`) first, falling back to `base`
    /// if absent (unless shadowed by a directory in the upper layer).
    pub fn find_layered_romfs_file(
        &mut self,
        selector: &str,
        path: &str,
    ) -> Result<NupFileRecord, ArchiveError> {
        let primary = self.select_package(selector)?.clone();
        match self.find_in_package(&primary, NupSubtree::Romfs, path) {
            Ok(NupNode::File(f)) => return Ok(f),
            Ok(NupNode::Dir(_)) => {
                return Err(ArchiveError::IsADirectory {
                    path: path.to_string(),
                });
            }
            Err(ArchiveError::NotFound { .. }) => {}
            Err(e) => return Err(e),
        }

        if primary.kind == NupPackageKind::Update {
            if let Ok(base_pkg) = self.packages
                .iter()
                .find(|p| {
                    p.kind == NupPackageKind::Base && p.program_index == primary.program_index
                })
                .cloned()
                .ok_or_else(|| ArchiveError::NotFound {
                    path: path.to_string(),
                })
            {
                return match self.find_in_package(&base_pkg, NupSubtree::Romfs, path)? {
                    NupNode::File(f) => Ok(f),
                    NupNode::Dir(_) => Err(ArchiveError::IsADirectory {
                        path: path.to_string(),
                    }),
                };
            }
        }
        Err(ArchiveError::NotFound {
            path: path.to_string(),
        })
    }

    /// Copies a raw file from `pkg` + `subtree` at `path` into `writer` using a 64 KiB buffer.
    pub fn copy_file(
        &mut self,
        pkg: &NupPackage,
        subtree: NupSubtree,
        path: &str,
        writer: &mut impl Write,
    ) -> Result<u64, ArchiveError> {
        let node = self.find_in_package(pkg, subtree, path)?;
        let NupNode::File(f) = node else {
            return Err(ArchiveError::IsADirectory {
                path: path.to_string(),
            });
        };
        let mut reader = self.open_file_node(&f)?;
        copy_stream_bounded(&mut reader, writer, f.size)
    }

    /// Consumes the reader and returns the underlying stream.
    pub fn into_inner(self) -> R {
        self.inner
    }
}

/// Package input specification for [`build_nup`].
pub struct NupBuildPackage<'a> {
    pub title_id: u64,
    pub version: u32,
    pub kind: NupPackageKind,
    pub flags: u8,
    pub exefs: &'a [(&'a str, &'a [u8])],
    pub romfs: &'a [(&'a str, &'a [u8])],
}

/// Builds a valid SHA-256-verified `.nup` container (raw codec 0 extents) for tests & fixtures.
pub fn build_nup(packages: &[NupBuildPackage<'_>]) -> Vec<u8> {
    #[derive(Default)]
    struct DirTree<'a> {
        dirs: BTreeMap<&'a str, DirTree<'a>>,
        files: BTreeMap<&'a str, &'a [u8]>,
    }

    fn insert_tree<'a>(tree: &mut DirTree<'a>, path: &'a str, bytes: &'a [u8]) {
        let mut parts = path.split('/').filter(|s| !s.is_empty());
        let Some(fname) = parts.next_back() else {
            return;
        };
        let mut cur = tree;
        for d in parts {
            cur = cur.dirs.entry(d).or_default();
        }
        cur.files.insert(fname, bytes);
    }

    struct RawDir {
        no: u32,
        nl: u32,
        first_kid: u32,
        kid_count: u32,
    }
    struct RawFile<'a> {
        no: u32,
        nl: u32,
        bytes: &'a [u8],
        sha256: [u8; 32],
        extent_offset: u64,
    }

    let mut pool = Vec::new();
    // Tree traversal determines pool order. The map only looks up borrowed names.
    let mut name_map = HashMap::new();
    fn intern_name<'a>(
        pool: &mut Vec<u8>,
        name_map: &mut HashMap<&'a [u8], (u32, u32)>,
        name: &'a [u8],
    ) -> (u32, u32) {
        *name_map.entry(name).or_insert_with(|| {
            let off = pool.len() as u32;
            pool.extend_from_slice(name);
            (off, name.len() as u32)
        })
    }

    let mut dirs: Vec<RawDir> = Vec::new();
    let mut files: Vec<RawFile<'_>> = Vec::new();
    let mut kids: Vec<u32> = Vec::new();
    let mut dir_count_est = 0usize;

    // Collect node IDs using temporary tagged kids (bit 31 = file), then relocate after nd is known.
    fn build_node<'a>(
        name: &'a str,
        tree: &DirTree<'a>,
        pool: &mut Vec<u8>,
        name_map: &mut HashMap<&'a [u8], (u32, u32)>,
        dirs: &mut Vec<RawDir>,
        files: &mut Vec<RawFile<'a>>,
        kids: &mut Vec<u32>,
    ) -> u32 {
        let dir_id = dirs.len() as u32;
        let (no, nl) = intern_name(pool, name_map, name.as_bytes());
        dirs.push(RawDir {
            no,
            nl,
            first_kid: 0,
            kid_count: 0,
        });

        let mut children = Vec::with_capacity(tree.dirs.len() + tree.files.len());
        for (&dname, sub) in &tree.dirs {
            let cid = build_node(dname, sub, pool, name_map, dirs, files, kids);
            children.push((dname, cid));
        }
        for (&fname, &bytes) in &tree.files {
            let fidx = files.len() as u32;
            let (fno, fnl) = intern_name(pool, name_map, fname.as_bytes());
            let sha: [u8; 32] = Sha256::digest(bytes).into();
            files.push(RawFile {
                no: fno,
                nl: fnl,
                bytes,
                sha256: sha,
                extent_offset: 0,
            });
            children.push((fname, 0x8000_0000 | fidx));
        }
        children.sort_by_key(|&(name, _)| name);

        let first = kids.len() as u32;
        let cnt = children.len() as u32;
        for (_, id) in children {
            kids.push(id);
        }
        dirs[dir_id as usize].first_kid = first;
        dirs[dir_id as usize].kid_count = cnt;
        dir_id
    }

    let mut pkg_metas = Vec::with_capacity(packages.len());
    for pkg in packages {
        let mut root_tree = DirTree::default();
        if !pkg.exefs.is_empty() {
            let exe_sub = root_tree.dirs.entry("exefs").or_default();
            for &(p, b) in pkg.exefs {
                insert_tree(exe_sub, p, b);
            }
        }
        if !pkg.romfs.is_empty() {
            let rom_sub = root_tree.dirs.entry("romfs").or_default();
            for &(p, b) in pkg.romfs {
                insert_tree(rom_sub, p, b);
            }
        }
        let root_id = build_node(
            "",
            &root_tree,
            &mut pool,
            &mut name_map,
            &mut dirs,
            &mut files,
            &mut kids,
        );

        // Find exefs and romfs dir IDs among root_id's children.
        let rd = &dirs[root_id as usize];
        let mut exe_id = NUP_NONE;
        let mut rom_id = NUP_NONE;
        for &kid in &kids[rd.first_kid as usize..(rd.first_kid + rd.kid_count) as usize] {
            if (kid & 0x8000_0000) == 0 {
                let d = &dirs[kid as usize];
                let nm = &pool[d.no as usize..(d.no + d.nl) as usize];
                if nm == b"exefs" {
                    exe_id = kid;
                } else if nm == b"romfs" {
                    rom_id = kid;
                }
            }
        }
        pkg_metas.push((pkg, root_id, exe_id, rom_id));
        dir_count_est = dirs.len();
    }

    let nd = dir_count_est as u64;
    let nf = files.len() as u64;
    let npk = packages.len() as u64;

    let o_pkg = NUP_TOC_HEADER_SIZE;
    let o_dir = o_pkg + npk * NUP_PACKAGE_RECORD_SIZE;
    let o_file = o_dir + nd * NUP_DIR_RECORD_SIZE;
    let o_kids = o_file + nf * NUP_FILE_RECORD_SIZE;
    let o_pool = o_kids + (kids.len() as u64) * 4;
    let toc_size = o_pool + pool.len() as u64;

    let toc_offset = NUP_SUPERBLOCK_SIZE;
    let blob_offset = (toc_offset + toc_size + 15) & !15;

    let mut cur_blob = blob_offset;
    for f in &mut files {
        if f.bytes.is_empty() {
            f.extent_offset = 0;
        } else {
            f.extent_offset = cur_blob;
            cur_blob = (cur_blob + f.bytes.len() as u64 + 15) & !15;
        }
    }
    let file_size = cur_blob;

    let mut out = vec![0u8; file_size as usize];
    let toc = &mut out[toc_offset as usize..(toc_offset + toc_size) as usize];
    toc[0..4].copy_from_slice(&TOC_MAGIC);
    toc[4..8].copy_from_slice(&(npk as u32).to_le_bytes());
    toc[8..16].copy_from_slice(&nd.to_le_bytes());
    toc[16..24].copy_from_slice(&nf.to_le_bytes());
    toc[24..32].copy_from_slice(&o_pool.to_le_bytes());
    toc[32..40].copy_from_slice(&(pool.len() as u64).to_le_bytes());

    for (i, (pkg, root_id, exe_id, rom_id)) in pkg_metas.iter().enumerate() {
        let p = (o_pkg as usize) + i * 64;
        toc[p..p + 8].copy_from_slice(&pkg.title_id.to_le_bytes());
        toc[p + 8..p + 12].copy_from_slice(&root_id.to_le_bytes());
        toc[p + 12..p + 16].copy_from_slice(&exe_id.to_le_bytes());
        toc[p + 16..p + 20].copy_from_slice(&rom_id.to_le_bytes());
        toc[p + 20..p + 24].copy_from_slice(&pkg.version.to_le_bytes());
        toc[p + 24] = pkg.kind as u8;
        toc[p + 25] = pkg.flags;
    }

    for (i, d) in dirs.iter().enumerate() {
        let p = (o_dir as usize) + i * 24;
        toc[p..p + 4].copy_from_slice(&d.no.to_le_bytes());
        toc[p + 4..p + 8].copy_from_slice(&d.nl.to_le_bytes());
        toc[p + 8..p + 12].copy_from_slice(&d.first_kid.to_le_bytes());
        toc[p + 12..p + 16].copy_from_slice(&d.kid_count.to_le_bytes());
    }

    for (i, f) in files.iter().enumerate() {
        let p = (o_file as usize) + i * 80;
        toc[p..p + 4].copy_from_slice(&f.no.to_le_bytes());
        toc[p + 4..p + 8].copy_from_slice(&f.nl.to_le_bytes());
        toc[p + 8..p + 16].copy_from_slice(&(f.bytes.len() as u64).to_le_bytes());
        toc[p + 16..p + 24].copy_from_slice(&f.extent_offset.to_le_bytes());
        toc[p + 24..p + 32].copy_from_slice(&(f.bytes.len() as u64).to_le_bytes());
        toc[p + 32..p + 64].copy_from_slice(&f.sha256);
    }

    for (i, &k) in kids.iter().enumerate() {
        let p = (o_kids as usize) + i * 4;
        let v = if (k & 0x8000_0000) != 0 {
            (nd as u32) + (k & 0x7FFF_FFFF)
        } else {
            k
        };
        toc[p..p + 4].copy_from_slice(&v.to_le_bytes());
    }
    toc[o_pool as usize..].copy_from_slice(&pool);

    let toc_sha: [u8; 32] = Sha256::digest(toc).into();

    out[0..4].copy_from_slice(&NUP_MAGIC);
    out[4..6].copy_from_slice(&(NUP_SUPERBLOCK_SIZE as u16).to_le_bytes());
    out[6..8].copy_from_slice(&1u16.to_le_bytes());
    out[8..16].copy_from_slice(&toc_offset.to_le_bytes());
    out[16..24].copy_from_slice(&toc_size.to_le_bytes());
    out[24..56].copy_from_slice(&toc_sha);
    out[56..64].copy_from_slice(&blob_offset.to_le_bytes());
    out[64..72].copy_from_slice(&file_size.to_le_bytes());
    out[72..76].copy_from_slice(&(npk as u32).to_le_bytes());

    for f in &files {
        if !f.bytes.is_empty() {
            let at = f.extent_offset as usize;
            out[at..at + f.bytes.len()].copy_from_slice(f.bytes);
        }
    }
    out
}
