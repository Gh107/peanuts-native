// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Streaming, bounded-memory Unreal Engine .pak (v4, v8, v11) and .ushaderbytecode (v2) readers.
// Format parsers and bounds-checking invariants refactored from `packer/uepak.py` (davdxpx, igawa6).

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Seek, SeekFrom, Write};

use miniz_oxide::deflate::compress_to_vec_zlib;
use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::{
    DecompressorOxide, decompress as tinfl_decompress, inflate_flags,
};

use crate::aes256::{AES_BLOCK_SIZE, AES256_KEY_SIZE, Aes256Key, aes256_ecb_encrypt_padded};
use crate::bounded::{STREAM_BUF_SIZE, read_exact_at, stream_len};
use crate::error::ArchiveError;
use crate::lz4_block::{LZ4_MAX_RATIO, compress_lz4_block, decompress_lz4_block_into};

/// Unreal Engine `.pak` footer magic (`0x5A6F12E1`).
pub const UE_PAK_MAGIC: u32 = 0x5A6F_12E1;

/// Unreal Engine `.ushaderbytecode` version 2 magic/version number.
pub const SHADER_ARCHIVE_V2_VERSION: u32 = 2;

/// Patch-pak directory index sentinel indicating a deleted file (`INT32_MIN`).
pub const UE_PAK_DELETED_LOCATION: i32 = i32::MIN;

/// Default maximum `.pak` index/directory-index size accepted (128 MiB).
pub const DEFAULT_MAX_PAK_INDEX_BYTES: u64 = 128 * 1024 * 1024;

/// Default maximum uncompressed entry size accepted by `read_entry_bounded` (512 MiB).
pub const DEFAULT_MAX_PAK_ENTRY_BYTES: u64 = 512 * 1024 * 1024;

/// Default maximum compression block size accepted in a `.pak` (16 MiB).
pub const DEFAULT_MAX_PAK_BLOCK_SIZE: u64 = 16 * 1024 * 1024;

/// Default maximum number of entries accepted in a `.pak` index.
pub const DEFAULT_MAX_PAK_ENTRIES: usize = 1 << 20;

/// Default maximum length of an `FString` in a `.pak` index.
pub const DEFAULT_MAX_PAK_FSTRING_BYTES: usize = 64 * 1024;

/// Default maximum table bytes accepted for `.ushaderbytecode` v2 (128 MiB).
pub const DEFAULT_MAX_SHADER_ARCHIVE_TABLE_BYTES: u64 = 128 * 1024 * 1024;

const PAK_FORMAT: &str = "UEPak";
const SHADER_ARCHIVE_FORMAT: &str = "ShaderCodeArchiveV2";

/// Compression method for an Unreal `.pak` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UePakCompressionMethod {
    None,
    Zlib,
    Lz4,
    Unsupported(String),
}

impl UePakCompressionMethod {
    /// Returns the canonical method name (`""` for stored/uncompressed).
    pub fn as_str(&self) -> &str {
        match self {
            Self::None => "",
            Self::Zlib => "Zlib",
            Self::Lz4 => "LZ4",
            Self::Unsupported(name) => name.as_str(),
        }
    }

    fn from_name(name: &str) -> Self {
        if name.is_empty() {
            Self::None
        } else if name.eq_ignore_ascii_case("Zlib") {
            Self::Zlib
        } else if name.eq_ignore_ascii_case("LZ4") {
            Self::Lz4
        } else {
            Self::Unsupported(name.to_string())
        }
    }
}

/// A single compressed or stored block extent relative to the entry's inline `FPakEntry` offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UePakBlock {
    /// Offset relative to `UePakEntry::offset`.
    pub rel_offset: u64,
    /// Compressed (unpadded) block size in bytes (or raw size when uncompressed).
    pub stored_size: u64,
}

/// Parsed `.pak` entry metadata (sufficient to stream payloads block-by-block).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UePakEntry {
    /// Absolute offset of the inline `FPakEntry` record in the `.pak` file.
    pub offset: u64,
    /// Uncompressed payload size in bytes.
    pub raw_size: u64,
    /// Stored payload size in bytes (excluding inline header and AES padding).
    pub stored_size: u64,
    /// Compression method.
    pub compression: UePakCompressionMethod,
    /// Whether the entry payload blocks are AES-256-ECB encrypted.
    pub encrypted: bool,
    /// Uncompressed block size in bytes.
    pub block_size: u64,
    /// Size in bytes of the inline `FPakEntry` header preceding the payload.
    pub inline_header_size: u64,
    /// Block table (relative to `offset`).
    pub blocks: Vec<UePakBlock>,
}

/// Parsed `.pak` footer metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UePakFooter {
    pub version: u32,
    pub encrypted_index: bool,
    pub index_offset: u64,
    pub index_size: u64,
    pub index_sha1: [u8; 20],
    pub encryption_key_guid: [u8; 16],
    pub compression_methods: Vec<String>,
    pub frozen_index: bool,
}

struct BufCursor<'a> {
    buf: &'a [u8],
    pos: usize,
    what: &'static str,
}

impl<'a> BufCursor<'a> {
    fn new(buf: &'a [u8], pos: usize, what: &'static str) -> Result<Self, ArchiveError> {
        if pos > buf.len() {
            return Err(ArchiveError::OutOfBounds {
                format: what,
                detail: format!(
                    "cursor start {pos:#x} exceeds buffer length {:#x}",
                    buf.len()
                ),
            });
        }
        Ok(Self { buf, pos, what })
    }

    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn need(&self, n: usize) -> Result<(), ArchiveError> {
        if n > self.remaining() {
            return Err(ArchiveError::OutOfBounds {
                format: self.what,
                detail: format!(
                    "need {n:#x} bytes at {:#x}, buffer length is {:#x}",
                    self.pos,
                    self.buf.len()
                ),
            });
        }
        Ok(())
    }

    fn take_u8(&mut self) -> Result<u8, ArchiveError> {
        self.need(1)?;
        let v = self.buf[self.pos];
        self.pos += 1;
        Ok(v)
    }

    fn take_u32(&mut self) -> Result<u32, ArchiveError> {
        self.need(4)?;
        let v = u32::from_le_bytes(self.buf[self.pos..self.pos + 4].try_into().unwrap());
        self.pos += 4;
        Ok(v)
    }

    fn take_i32(&mut self) -> Result<i32, ArchiveError> {
        self.need(4)?;
        let v = i32::from_le_bytes(self.buf[self.pos..self.pos + 4].try_into().unwrap());
        self.pos += 4;
        Ok(v)
    }

    fn take_u64(&mut self) -> Result<u64, ArchiveError> {
        self.need(8)?;
        let v = u64::from_le_bytes(self.buf[self.pos..self.pos + 8].try_into().unwrap());
        self.pos += 8;
        Ok(v)
    }

    fn take_i64(&mut self) -> Result<i64, ArchiveError> {
        self.need(8)?;
        let v = i64::from_le_bytes(self.buf[self.pos..self.pos + 8].try_into().unwrap());
        self.pos += 8;
        Ok(v)
    }

    fn raw(&mut self, n: usize) -> Result<&'a [u8], ArchiveError> {
        self.need(n)?;
        let slice = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn fstr(&mut self) -> Result<String, ArchiveError> {
        let len = self.take_i32()?;
        if len == 0 {
            return Ok(String::new());
        }
        if len < 0 {
            let char_count = len
                .checked_neg()
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: self.what,
                    detail: "FString negative length overflow".to_string(),
                })? as usize;
            let byte_len =
                char_count
                    .checked_mul(2)
                    .ok_or_else(|| ArchiveError::IntegerOverflow {
                        format: self.what,
                        detail: "UTF-16 FString byte length overflow".to_string(),
                    })?;
            if byte_len > DEFAULT_MAX_PAK_FSTRING_BYTES {
                return Err(ArchiveError::SizeLimitExceeded {
                    format: self.what,
                    claimed: byte_len as u64,
                    limit: DEFAULT_MAX_PAK_FSTRING_BYTES as u64,
                });
            }
            let bytes = self.raw(byte_len)?;
            let code_units_len = bytes.len() / 2;
            let trimmed = if code_units_len > 0 {
                &bytes[..(code_units_len - 1) * 2]
            } else {
                bytes
            };
            let mut u16s = Vec::with_capacity(trimmed.len() / 2);
            for pair in trimmed.chunks_exact(2) {
                u16s.push(u16::from_le_bytes([pair[0], pair[1]]));
            }
            return Ok(String::from_utf16_lossy(&u16s));
        }

        let byte_len = len as usize;
        if byte_len > DEFAULT_MAX_PAK_FSTRING_BYTES {
            return Err(ArchiveError::SizeLimitExceeded {
                format: self.what,
                claimed: byte_len as u64,
                limit: DEFAULT_MAX_PAK_FSTRING_BYTES as u64,
            });
        }
        let bytes = self.raw(byte_len)?;
        let trimmed = if bytes.last() == Some(&0) {
            &bytes[..bytes.len() - 1]
        } else {
            bytes
        };
        Ok(String::from_utf8_lossy(trimmed).into_owned())
    }

    fn u8str(&mut self) -> Result<String, ArchiveError> {
        let len = self.take_i32()?;
        if len < 0 {
            return Err(ArchiveError::CorruptData {
                format: self.what,
                detail: format!("negative u8str length {len}"),
            });
        }
        let byte_len = len as usize;
        if byte_len > DEFAULT_MAX_PAK_FSTRING_BYTES {
            return Err(ArchiveError::SizeLimitExceeded {
                format: self.what,
                claimed: byte_len as u64,
                limit: DEFAULT_MAX_PAK_FSTRING_BYTES as u64,
            });
        }
        let bytes = self.raw(byte_len)?;
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }
}

fn legacy_method_name(id: i32) -> String {
    match id {
        1 => "Zlib".to_string(),
        2 => "Gzip".to_string(),
        3 => "LZ5".to_string(),
        4 => "Custom".to_string(),
        other => format!("flags {other}"),
    }
}

fn decode_footer_method_slot(slot: &[u8]) -> String {
    let end = slot.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    slot[..end].iter().map(|&b| b as char).collect()
}

/// Reads and validates an Unreal `.pak` footer at the end of `reader`.
pub fn parse_pak_footer<R: Read + Seek>(
    reader: &mut R,
    file_len: u64,
) -> Result<UePakFooter, ArchiveError> {
    // (magic_back_from_eof, min_footer_bytes)
    // Legacy footer: 1 (enc) + 4 (magic) + 4 (ver) + 8 (ioff) + 8 (isz) + 20 (sha1) = 0x2d (magic at -0x2c).
    // Extended footer: 16 (GUID) + 1 (enc) = 17 bytes before magic.
    const CANDIDATES: [(u64, u64); 5] = [
        (0x2c, 0x2c),
        (0xc8, 0xc8 + 17),
        (0xcc, 0xcc + 17),
        (0xcd, 0xcd + 17),
        (0xac, 0xac + 17),
    ];

    let mut found: Option<(u64, u32)> = None;
    for &(back, foot) in &CANDIDATES {
        if file_len < foot {
            continue;
        }
        let mut head = [0u8; 8];
        read_exact_at(reader, file_len - back, &mut head)?;
        let magic = u32::from_le_bytes(head[0..4].try_into().unwrap());
        let ver = u32::from_le_bytes(head[4..8].try_into().unwrap());
        if magic == UE_PAK_MAGIC {
            found = Some((back, ver));
            break;
        }
    }

    let Some((back, ver)) = found else {
        return Err(ArchiveError::CorruptData {
            format: PAK_FORMAT,
            detail: "no Unreal pak footer magic found".to_string(),
        });
    };

    let valid_layout = match ver {
        3 => back == 0x2c,
        4..=7 => back == 0x2c && file_len >= 0x2d,
        8 => back == 0xcc || back == 0xac,
        9 => back == 0xcd,
        11 | 12 => back == 0xc8 || back == 0xcc,
        _ => false,
    };
    if !valid_layout {
        return Err(ArchiveError::CorruptData {
            format: PAK_FORMAT,
            detail: format!("unsupported pak version {ver} with footer magic -{back:#x} from EOF"),
        });
    }

    if ver == 3 {
        let mut ft = [0u8; 44];
        read_exact_at(reader, file_len - 44, &mut ft)?;
        let index_offset = u64::from_le_bytes(ft[8..16].try_into().unwrap());
        let index_size = u64::from_le_bytes(ft[16..24].try_into().unwrap());
        let mut index_sha1 = [0u8; 20];
        index_sha1.copy_from_slice(&ft[24..44]);
        let index_end =
            index_offset
                .checked_add(index_size)
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: PAK_FORMAT,
                    detail: "index_offset + index_size overflow".to_string(),
                })?;
        if index_end > file_len {
            return Err(ArchiveError::OutOfBounds {
                format: PAK_FORMAT,
                detail: format!(
                    "index ({index_size:#x} bytes at {index_offset:#x}) exceeds file length {file_len:#x}"
                ),
            });
        }
        let compression_methods = (1..8).map(legacy_method_name).collect();
        return Ok(UePakFooter {
            version: ver,
            encrypted_index: false,
            index_offset,
            index_size,
            index_sha1,
            encryption_key_guid: [0u8; 16],
            compression_methods,
            frozen_index: false,
        });
    }

    if (4..=7).contains(&ver) {
        let mut ft = [0u8; 0x2d];
        read_exact_at(reader, file_len - 0x2d, &mut ft)?;
        let encrypted_index = ft[0] != 0;
        let index_offset = u64::from_le_bytes(ft[9..17].try_into().unwrap());
        let index_size = u64::from_le_bytes(ft[17..25].try_into().unwrap());
        let mut index_sha1 = [0u8; 20];
        index_sha1.copy_from_slice(&ft[25..45]);
        let index_end =
            index_offset
                .checked_add(index_size)
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: PAK_FORMAT,
                    detail: "index_offset + index_size overflow".to_string(),
                })?;
        if index_end > file_len {
            return Err(ArchiveError::OutOfBounds {
                format: PAK_FORMAT,
                detail: format!(
                    "index ({index_size:#x} bytes at {index_offset:#x}) exceeds file length {file_len:#x}"
                ),
            });
        }
        let compression_methods = (1..8).map(legacy_method_name).collect();
        return Ok(UePakFooter {
            version: ver,
            encrypted_index,
            index_offset,
            index_size,
            index_sha1,
            encryption_key_guid: [0u8; 16],
            compression_methods,
            frozen_index: false,
        });
    }

    let foot_len = (back + 17) as usize;
    let mut ft = vec![0u8; foot_len];
    read_exact_at(reader, file_len - foot_len as u64, &mut ft)?;
    let k = 17usize; // 16-byte GUID + 1-byte encrypted_index immediately precede magic
    let mut encryption_key_guid = [0u8; 16];
    encryption_key_guid.copy_from_slice(&ft[0..16]);
    let encrypted_index = ft[k - 1] != 0;
    let index_offset = u64::from_le_bytes(ft[k + 8..k + 16].try_into().unwrap());
    let index_size = u64::from_le_bytes(ft[k + 16..k + 24].try_into().unwrap());
    let mut index_sha1 = [0u8; 20];
    index_sha1.copy_from_slice(&ft[k + 24..k + 44]);
    let frozen_index = ver == 9 && ft[k + 44] != 0;
    let methods_start = k + 44 + usize::from(ver == 9);
    let slot_count = if back == 0xac { 4 } else { 5 };
    let mut compression_methods = Vec::with_capacity(slot_count);
    for i in 0..slot_count {
        let start = methods_start + i * 32;
        let end = (start + 32).min(ft.len());
        let slot = if start < ft.len() {
            &ft[start..end]
        } else {
            &[]
        };
        compression_methods.push(decode_footer_method_slot(slot));
    }

    let index_end =
        index_offset
            .checked_add(index_size)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: PAK_FORMAT,
                detail: "index_offset + index_size overflow".to_string(),
            })?;
    if index_end > file_len {
        return Err(ArchiveError::OutOfBounds {
            format: PAK_FORMAT,
            detail: format!(
                "index ({index_size:#x} bytes at {index_offset:#x}) exceeds file length {file_len:#x}"
            ),
        });
    }

    Ok(UePakFooter {
        version: ver,
        encrypted_index,
        index_offset,
        index_size,
        index_sha1,
        encryption_key_guid,
        compression_methods,
        frozen_index,
    })
}

fn read_pak_range<R: Read + Seek>(
    reader: &mut R,
    file_len: u64,
    offset: u64,
    len: usize,
    encrypted: bool,
    key: Option<&Aes256Key>,
    what: &'static str,
) -> Result<Vec<u8>, ArchiveError> {
    if encrypted && key.is_none() {
        return Err(ArchiveError::CorruptData {
            format: what,
            detail: format!(
                "encrypted range ({len:#x} bytes at {offset:#x}) requires an AES-256 key"
            ),
        });
    }
    let read_len = if encrypted {
        len.checked_add(AES_BLOCK_SIZE - 1)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: what,
                detail: "AES block alignment overflow".to_string(),
            })?
            & !(AES_BLOCK_SIZE - 1)
    } else {
        len
    };
    let end = offset
        .checked_add(read_len as u64)
        .ok_or_else(|| ArchiveError::IntegerOverflow {
            format: what,
            detail: "offset + read_len overflow".to_string(),
        })?;
    if end > file_len {
        return Err(ArchiveError::OutOfBounds {
            format: what,
            detail: format!("{read_len:#x} bytes at {offset:#x} exceed file length {file_len:#x}"),
        });
    }
    let mut buf = vec![0u8; read_len];
    if read_len > 0 {
        read_exact_at(reader, offset, &mut buf)?;
    }
    if encrypted {
        key.unwrap().decrypt_ecb_in_place(&mut buf)?;
        buf.truncate(len);
    }
    Ok(buf)
}

enum UePakIndexStorage {
    Legacy(BTreeMap<String, UePakEntry>),
    Encoded {
        files: BTreeMap<String, usize>,
        encoded_entries: Vec<u8>,
    },
}

// One decoder session per mounted pak. No global process or callback state.
type OodleBlock = dyn FnMut(&[u8], &mut [u8]) -> io::Result<usize> + Send + Sync;

struct UePakScratch {
    oodle: Option<Box<OodleBlock>>,
    comp_buf: Vec<u8>,
    plain_buf: Vec<u8>,
    decomp: Option<Box<DecompressorOxide>>,
}

impl UePakScratch {
    fn new() -> Self {
        Self {
            oodle: None,
            comp_buf: Vec::new(),
            plain_buf: Vec::new(),
            decomp: None,
        }
    }
}

/// Streaming, bounded-memory Unreal Engine `.pak` reader (v4, v8, v11 + v5/v6/v7/v9/v12).
pub struct UePakReader<R> {
    inner: R,
    file_len: u64,
    footer: UePakFooter,
    mount_point: String,
    key: Option<Aes256Key>,
    index: UePakIndexStorage,
    deleted: BTreeSet<String>,
    max_block_size: u64,
    scratch: UePakScratch,
}

impl<R: Read + Seek> UePakReader<R> {
    /// Opens an unencrypted-index `.pak` using default bounds.
    pub fn open(reader: R) -> Result<Self, ArchiveError> {
        Self::open_with_key(reader, None)
    }

    /// Opens a `.pak` with an optional 32-byte AES-256 key using default bounds.
    pub fn open_with_key(
        reader: R,
        key: Option<&[u8; AES256_KEY_SIZE]>,
    ) -> Result<Self, ArchiveError> {
        Self::open_with_limits(
            reader,
            key,
            DEFAULT_MAX_PAK_INDEX_BYTES,
            DEFAULT_MAX_PAK_ENTRIES,
            DEFAULT_MAX_PAK_BLOCK_SIZE,
        )
    }

    /// Opens a `.pak` with explicit index, entry-count, and block-size limits.
    pub fn open_with_limits(
        mut reader: R,
        key: Option<&[u8; AES256_KEY_SIZE]>,
        max_index_bytes: u64,
        max_entries: usize,
        max_block_size: u64,
    ) -> Result<Self, ArchiveError> {
        let file_len = stream_len(&mut reader)?;
        let footer = parse_pak_footer(&mut reader, file_len)?;
        if footer.index_size > max_index_bytes {
            return Err(ArchiveError::SizeLimitExceeded {
                format: PAK_FORMAT,
                claimed: footer.index_size,
                limit: max_index_bytes,
            });
        }
        let aes_key = key.map(Aes256Key::new);
        let index_len =
            usize::try_from(footer.index_size).map_err(|_| ArchiveError::SizeLimitExceeded {
                format: PAK_FORMAT,
                claimed: footer.index_size,
                limit: usize::MAX as u64,
            })?;
        let index_bytes = read_pak_range(
            &mut reader,
            file_len,
            footer.index_offset,
            index_len,
            footer.encrypted_index,
            aes_key.as_ref(),
            PAK_FORMAT,
        )?;

        let mut deleted = BTreeSet::new();
        let (mount_point, index) = if footer.version == 9 && footer.frozen_index {
            let (mount, files) = parse_frozen_index(
                &index_bytes,
                &footer.compression_methods,
                max_entries,
                &mut deleted,
            )?;
            (mount, UePakIndexStorage::Legacy(files))
        } else {
            let mut r = BufCursor::new(&index_bytes, 0, PAK_FORMAT)?;
            let mount_point = r.fstr()?;
            let count_raw = r.take_i32()?;
            if count_raw < 0 || (count_raw as usize) > max_entries {
                return Err(ArchiveError::SizeLimitExceeded {
                    format: PAK_FORMAT,
                    claimed: count_raw.max(0) as u64,
                    limit: max_entries as u64,
                });
            }
            let entry_count = count_raw as usize;

            if footer.version == 6 {
                let files = parse_v6_index(&mut r, entry_count)?;
                (mount_point, UePakIndexStorage::Legacy(files))
            } else if (3..=9).contains(&footer.version) {
                let files = parse_legacy_index(
                    &mut r,
                    footer.version,
                    &footer.compression_methods,
                    entry_count,
                )?;
                (mount_point, UePakIndexStorage::Legacy(files))
            } else {
                // v11 / v12 encoded index
                let _path_hash_seed = r.take_u64()?;
                if r.take_i32()? != 0 {
                    let _ = r.take_u64()?;
                    let _ = r.take_u64()?;
                    let _ = r.raw(20)?;
                }
                if r.take_i32()? == 0 {
                    return Err(ArchiveError::CorruptData {
                        format: PAK_FORMAT,
                        detail: "pak has no full directory index".to_string(),
                    });
                }
                let dir_offset = r.take_u64()?;
                let dir_size = r.take_u64()?;
                let _ = r.raw(20)?;
                if dir_size > max_index_bytes {
                    return Err(ArchiveError::SizeLimitExceeded {
                        format: PAK_FORMAT,
                        claimed: dir_size,
                        limit: max_index_bytes,
                    });
                }
                let enc_len_i32 = r.take_i32()?;
                if enc_len_i32 < 0 {
                    return Err(ArchiveError::CorruptData {
                        format: PAK_FORMAT,
                        detail: format!("negative encoded entries size {enc_len_i32}"),
                    });
                }
                let encoded_entries = r.raw(enc_len_i32 as usize)?.to_vec();
                let unencoded_count = r.take_i32()?;
                if unencoded_count != 0 {
                    return Err(ArchiveError::CorruptData {
                        format: PAK_FORMAT,
                        detail: format!("unencoded entry count {unencoded_count} is not supported"),
                    });
                }

                let dir_len =
                    usize::try_from(dir_size).map_err(|_| ArchiveError::SizeLimitExceeded {
                        format: PAK_FORMAT,
                        claimed: dir_size,
                        limit: usize::MAX as u64,
                    })?;
                let dir_bytes = read_pak_range(
                    &mut reader,
                    file_len,
                    dir_offset,
                    dir_len,
                    footer.encrypted_index,
                    aes_key.as_ref(),
                    PAK_FORMAT,
                )?;
                let files = parse_directory_index(
                    &dir_bytes,
                    footer.version,
                    encoded_entries.len(),
                    max_entries,
                    &mut deleted,
                )?;
                (
                    mount_point,
                    UePakIndexStorage::Encoded {
                        files,
                        encoded_entries,
                    },
                )
            }
        };

        Ok(Self {
            inner: reader,
            file_len,
            footer,
            mount_point,
            key: aes_key,
            index,
            deleted,
            max_block_size,
            scratch: UePakScratch::new(),
        })
    }

    pub fn version(&self) -> u32 {
        self.footer.version
    }

    pub fn footer(&self) -> &UePakFooter {
        &self.footer
    }

    pub fn mount_point(&self) -> &str {
        &self.mount_point
    }

    pub fn is_index_encrypted(&self) -> bool {
        self.footer.encrypted_index
    }

    pub fn compression_methods(&self) -> &[String] {
        &self.footer.compression_methods
    }

    pub fn file_count(&self) -> usize {
        match &self.index {
            UePakIndexStorage::Legacy(m) => m.len(),
            UePakIndexStorage::Encoded { files, .. } => files.len(),
        }
    }

    pub fn contains(&self, path: &str) -> bool {
        match &self.index {
            UePakIndexStorage::Legacy(m) => m.contains_key(path),
            UePakIndexStorage::Encoded { files, .. } => files.contains_key(path),
        }
    }

    /// Returns all live file paths in sorted order.
    pub fn file_names(&self) -> Vec<&str> {
        match &self.index {
            UePakIndexStorage::Legacy(m) => m.keys().map(String::as_str).collect(),
            UePakIndexStorage::Encoded { files, .. } => files.keys().map(String::as_str).collect(),
        }
    }

    /// Returns all deleted tombstone paths recorded in a v11/v9 patch pak.
    pub fn deleted_paths(&self) -> &BTreeSet<String> {
        &self.deleted
    }

    /// Enables Oodle for this reader only. The decoder must fill exactly
    /// the advertised size and return the number of bytes it produced.
    pub fn set_oodle_decoder(
        &mut self,
        decoder: impl FnMut(&[u8], &mut [u8]) -> io::Result<usize> + Send + Sync + 'static,
    ) {
        self.scratch.oodle = Some(Box::new(decoder));
    }

    fn supports_external(&self, method: &str) -> bool {
        self.scratch.oodle.is_some() && method.eq_ignore_ascii_case("Oodle")
    }

    /// Returns the first unsupported compression method referenced by any live entry in the index,
    /// without reading or decompressing payload data.
    pub fn first_unsupported_compression(&self) -> Option<String> {
        match &self.index {
            UePakIndexStorage::Legacy(files) => {
                for (path, entry) in files {
                    if self.deleted.contains(path) {
                        continue;
                    }
                    if let UePakCompressionMethod::Unsupported(ref method) = entry.compression {
                        if !self.supports_external(method) {
                            return Some(method.clone());
                        }
                    }
                }
                None
            }
            UePakIndexStorage::Encoded {
                files,
                encoded_entries,
            } => {
                let methods = &self.footer.compression_methods;
                if !methods.iter().any(|m| {
                    matches!(
                        UePakCompressionMethod::from_name(m),
                        UePakCompressionMethod::Unsupported(_)
                    )
                }) {
                    return None;
                }
                for (path, &at) in files {
                    if self.deleted.contains(path) {
                        continue;
                    }
                    let Some(bytes) = at
                        .checked_add(4)
                        .and_then(|end| encoded_entries.get(at..end))
                    else {
                        continue;
                    };
                    let v = u32::from_le_bytes(bytes.try_into().unwrap());
                    let meth = ((v >> 23) & 0x3f) as usize;
                    if meth > 0 && meth <= methods.len() {
                        if let UePakCompressionMethod::Unsupported(method) =
                            UePakCompressionMethod::from_name(&methods[meth - 1])
                        {
                            if !self.supports_external(&method) {
                                return Some(method);
                            }
                        }
                    }
                }
                None
            }
        }
    }

    /// Resolves and validates metadata for `path` without reading payload data.
    pub fn entry(&self, path: &str) -> Result<UePakEntry, ArchiveError> {
        let ent = match &self.index {
            UePakIndexStorage::Legacy(m) => {
                m.get(path).cloned().ok_or_else(|| ArchiveError::NotFound {
                    path: path.to_string(),
                })?
            }
            UePakIndexStorage::Encoded {
                files,
                encoded_entries,
            } => {
                let &at = files.get(path).ok_or_else(|| ArchiveError::NotFound {
                    path: path.to_string(),
                })?;
                decode_encoded_entry(encoded_entries, at, &self.footer.compression_methods, path)?
            }
        };
        validate_pak_entry(
            &ent,
            self.file_len,
            self.max_block_size,
            self.key.is_some(),
            path,
        )?;
        Ok(ent)
    }

    /// Opens a streaming, bounded-memory reader for `path` using [`DEFAULT_MAX_PAK_ENTRY_BYTES`].
    pub fn open_entry(&mut self, path: &str) -> Result<UePakEntryReader<'_, R>, ArchiveError> {
        self.open_entry_with_limit(path, DEFAULT_MAX_PAK_ENTRY_BYTES)
    }

    /// Opens a streaming, bounded-memory reader for `path` enforcing `max_bytes`.
    pub fn open_entry_with_limit(
        &mut self,
        path: &str,
        max_bytes: u64,
    ) -> Result<UePakEntryReader<'_, R>, ArchiveError> {
        let entry = self.entry(path)?;
        if entry.raw_size > max_bytes {
            return Err(ArchiveError::SizeLimitExceeded {
                format: PAK_FORMAT,
                claimed: entry.raw_size,
                limit: max_bytes,
            });
        }
        if let UePakCompressionMethod::Unsupported(ref method) = entry.compression {
            if !self.supports_external(method) {
                return Err(ArchiveError::UnsupportedCompression {
                    format: PAK_FORMAT,
                    method: method.clone(),
                });
            }
        }
        if entry.encrypted && self.key.is_none() {
            return Err(ArchiveError::CorruptData {
                format: PAK_FORMAT,
                detail: format!("entry '{path}' is encrypted and no AES-256 key was provided"),
            });
        }
        self.scratch.plain_buf.clear();
        self.scratch.comp_buf.clear();
        Ok(UePakEntryReader {
            inner: &mut self.inner,
            key: self.key.clone(),
            entry,
            raw_pos: 0,
            block_idx: 0,
            plain_pos: 0,
            scratch: &mut self.scratch,
        })
    }

    /// Returns the current capacity (in bytes) of the reusable streaming scratch buffers.
    pub fn scratch_capacity_bytes(&self) -> usize {
        self.scratch.comp_buf.capacity() + self.scratch.plain_buf.capacity()
    }

    /// Reads `path` completely into memory while enforcing `max_bytes` before/during decode.
    pub fn read_entry_bounded(
        &mut self,
        path: &str,
        max_bytes: u64,
    ) -> Result<Vec<u8>, ArchiveError> {
        let mut reader = self.open_entry_with_limit(path, max_bytes)?;
        let cap =
            usize::try_from(reader.raw_size()).map_err(|_| ArchiveError::SizeLimitExceeded {
                format: PAK_FORMAT,
                claimed: reader.raw_size(),
                limit: usize::MAX as u64,
            })?;
        let mut out = Vec::with_capacity(cap.min(1 << 20));
        reader.write_all_to(&mut out, max_bytes)?;
        Ok(out)
    }

    /// Streams `path` directly into `writer` through a bounded block buffer, enforcing `max_bytes`.
    pub fn stream_entry_to<W: Write>(
        &mut self,
        path: &str,
        writer: &mut W,
        max_bytes: u64,
    ) -> Result<u64, ArchiveError> {
        let mut reader = self.open_entry_with_limit(path, max_bytes)?;
        reader.write_all_to(writer, max_bytes)
    }

    /// Consumes the reader and returns the underlying stream.
    pub fn into_inner(self) -> R {
        self.inner
    }
}

/// Streaming, block-by-block reader over a single `.pak` entry.
///
/// Peak scratch memory is bounded by `~2 * max(block_size, 64 KiB)` regardless of entry or `.pak` size.
pub struct UePakEntryReader<'a, R> {
    inner: &'a mut R,
    key: Option<Aes256Key>,
    entry: UePakEntry,
    raw_pos: u64,
    block_idx: usize,
    plain_pos: usize,
    scratch: &'a mut UePakScratch,
}

impl<'a, R: Read + Seek> UePakEntryReader<'a, R> {
    pub fn raw_size(&self) -> u64 {
        self.entry.raw_size
    }

    pub fn entry(&self) -> &UePakEntry {
        &self.entry
    }

    /// Streams the entire entry directly into `writer` without intermediate copies.
    pub fn write_all_to<W: Write>(
        &mut self,
        writer: &mut W,
        max_bytes: u64,
    ) -> Result<u64, ArchiveError> {
        let mut total = 0u64;
        loop {
            if self.plain_pos < self.scratch.plain_buf.len() {
                let slice = &self.scratch.plain_buf[self.plain_pos..];
                total = total.saturating_add(slice.len() as u64);
                if total > max_bytes {
                    return Err(ArchiveError::SizeLimitExceeded {
                        format: PAK_FORMAT,
                        claimed: total,
                        limit: max_bytes,
                    });
                }
                writer.write_all(slice)?;
                self.plain_pos = self.scratch.plain_buf.len();
            }
            if self.raw_pos >= self.entry.raw_size {
                break;
            }
            self.fill_next_chunk()?;
        }
        Ok(total)
    }

    /// Reads up to `out.len()` decoded bytes into `out`, returning `0` on EOF.
    pub fn read_chunk(&mut self, out: &mut [u8]) -> Result<usize, ArchiveError> {
        if out.is_empty() {
            return Ok(0);
        }

        if self.plain_pos < self.scratch.plain_buf.len() {
            let avail = self.scratch.plain_buf.len() - self.plain_pos;
            let n = avail.min(out.len());
            out[..n].copy_from_slice(&self.scratch.plain_buf[self.plain_pos..self.plain_pos + n]);
            self.plain_pos += n;
            return Ok(n);
        }

        if self.raw_pos >= self.entry.raw_size {
            return Ok(0);
        }

        self.fill_next_chunk()?;
        if self.plain_pos < self.scratch.plain_buf.len() {
            let avail = self.scratch.plain_buf.len() - self.plain_pos;
            let n = avail.min(out.len());
            out[..n].copy_from_slice(&self.scratch.plain_buf[self.plain_pos..self.plain_pos + n]);
            self.plain_pos += n;
            return Ok(n);
        }

        Ok(0)
    }

    fn fill_next_chunk(&mut self) -> Result<(), ArchiveError> {
        self.scratch.plain_buf.clear();
        self.plain_pos = 0;

        let remaining = self.entry.raw_size - self.raw_pos;
        if remaining == 0 {
            return Ok(());
        }

        if matches!(self.entry.compression, UePakCompressionMethod::None) {
            let data_start = self
                .entry
                .blocks
                .first()
                .map(|b| b.rel_offset)
                .unwrap_or(self.entry.inline_header_size);
            // Stream stored files (even AES-encrypted ones) in 64 KiB (AES-block-aligned) chunks.
            let chunk_raw = remaining.min(STREAM_BUF_SIZE as u64) as usize;
            let read_len = if self.entry.encrypted {
                (chunk_raw + AES_BLOCK_SIZE - 1) & !(AES_BLOCK_SIZE - 1)
            } else {
                chunk_raw
            };
            self.scratch.plain_buf.resize(read_len, 0);
            let abs = self.entry.offset + data_start + self.raw_pos;
            read_exact_at(self.inner, abs, &mut self.scratch.plain_buf)?;
            if self.entry.encrypted {
                self.key
                    .as_ref()
                    .ok_or_else(|| ArchiveError::CorruptData {
                        format: PAK_FORMAT,
                        detail: "missing AES key for encrypted stored entry".to_string(),
                    })?
                    .decrypt_ecb_in_place(&mut self.scratch.plain_buf)?;
                self.scratch.plain_buf.truncate(chunk_raw);
            }
            self.raw_pos += chunk_raw as u64;
            return Ok(());
        }

        let block =
            self.entry
                .blocks
                .get(self.block_idx)
                .copied()
                .ok_or(ArchiveError::UnexpectedEof {
                    format: PAK_FORMAT,
                    expected: self.entry.raw_size,
                    decoded: self.raw_pos,
                })?;
        self.block_idx += 1;

        let expected_raw = remaining.min(self.entry.block_size) as usize;
        let stored_len =
            usize::try_from(block.stored_size).map_err(|_| ArchiveError::SizeLimitExceeded {
                format: PAK_FORMAT,
                claimed: block.stored_size,
                limit: usize::MAX as u64,
            })?;
        let read_len = if self.entry.encrypted {
            stored_len.checked_add(AES_BLOCK_SIZE - 1).ok_or_else(|| {
                ArchiveError::IntegerOverflow {
                    format: PAK_FORMAT,
                    detail: "AES block padding overflow".to_string(),
                }
            })? & !(AES_BLOCK_SIZE - 1)
        } else {
            stored_len
        };

        self.scratch.comp_buf.resize(read_len, 0);
        if read_len > 0 {
            read_exact_at(
                self.inner,
                self.entry.offset + block.rel_offset,
                &mut self.scratch.comp_buf,
            )?;
        }
        if self.entry.encrypted {
            self.key
                .as_ref()
                .ok_or_else(|| ArchiveError::CorruptData {
                    format: PAK_FORMAT,
                    detail: "missing AES key for encrypted compressed block".to_string(),
                })?
                .decrypt_ecb_in_place(&mut self.scratch.comp_buf)?;
        }
        let scratch = &mut *self.scratch;
        let payload = &scratch.comp_buf[..stored_len];

        match &self.entry.compression {
            UePakCompressionMethod::Zlib => {
                let decomp = scratch
                    .decomp
                    .get_or_insert_with(|| Box::new(DecompressorOxide::new()));
                inflate_zlib_exact(decomp, payload, &mut scratch.plain_buf, expected_raw)?;
            }
            UePakCompressionMethod::Lz4 => {
                decompress_lz4_block_into(
                    payload,
                    &mut scratch.plain_buf,
                    expected_raw,
                    expected_raw,
                )?;
            }
            UePakCompressionMethod::Unsupported(method) if method.eq_ignore_ascii_case("Oodle") => {
                let decode = scratch.oodle.as_mut().ok_or_else(|| ArchiveError::UnsupportedCompression {
                    format: PAK_FORMAT, method: method.clone(),
                })?;
                scratch.plain_buf.resize(expected_raw, 0);
                if decode(payload, &mut scratch.plain_buf)? != expected_raw {
                    return Err(ArchiveError::CorruptData {
                        format: PAK_FORMAT, detail: "Oodle block length mismatch".into(),
                    });
                }
            }
            UePakCompressionMethod::Unsupported(method) => {
                return Err(ArchiveError::UnsupportedCompression {
                    format: PAK_FORMAT,
                    method: method.clone(),
                });
            }
            UePakCompressionMethod::None => unreachable!(),
        }

        self.raw_pos += expected_raw as u64;
        Ok(())
    }
}

impl<R: Read + Seek> Read for UePakEntryReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read_chunk(buf).map_err(|err| match err {
            ArchiveError::Io(io_err) => io_err,
            other => io::Error::new(io::ErrorKind::InvalidData, other),
        })
    }
}

fn inflate_zlib_exact(
    decomp: &mut DecompressorOxide,
    input: &[u8],
    out: &mut Vec<u8>,
    expected_len: usize,
) -> Result<(), ArchiveError> {
    decomp.init();
    // Output buffer must be at least 1 byte so miniz_oxide can advance to stream end on 0-byte blocks.
    out.resize(expected_len.max(1), 0);
    let flags = inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER
        | inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    let (status, in_consumed, out_written) = tinfl_decompress(decomp, input, out, 0, flags);
    match status {
        TINFLStatus::Done => {
            if out_written != expected_len {
                return Err(ArchiveError::CorruptData {
                    format: PAK_FORMAT,
                    detail: format!(
                        "zlib block decoded to {out_written:#x} bytes, expected {expected_len:#x}"
                    ),
                });
            }
            let _ = in_consumed;
            out.truncate(expected_len);
            Ok(())
        }
        TINFLStatus::HasMoreOutput => Err(ArchiveError::SizeLimitExceeded {
            format: PAK_FORMAT,
            claimed: (expected_len as u64).saturating_add(1),
            limit: expected_len as u64,
        }),
        TINFLStatus::NeedsMoreInput => Err(ArchiveError::UnexpectedEof {
            format: PAK_FORMAT,
            expected: expected_len as u64,
            decoded: out_written as u64,
        }),
        other => Err(ArchiveError::CorruptData {
            format: PAK_FORMAT,
            detail: format!("zlib decompression failed ({other:?})"),
        }),
    }
}

fn validate_pak_entry(
    entry: &UePakEntry,
    file_len: u64,
    max_block_size: u64,
    has_key: bool,
    path: &str,
) -> Result<(), ArchiveError> {
    if entry.encrypted && !has_key {
        return Err(ArchiveError::CorruptData {
            format: PAK_FORMAT,
            detail: format!("entry '{path}' is encrypted and no AES-256 key was provided"),
        });
    }
    let head_end = entry
        .offset
        .checked_add(entry.inline_header_size)
        .ok_or_else(|| ArchiveError::IntegerOverflow {
            format: PAK_FORMAT,
            detail: format!("entry '{path}' inline header offset overflow"),
        })?;
    if head_end > file_len {
        return Err(ArchiveError::OutOfBounds {
            format: PAK_FORMAT,
            detail: format!("entry '{path}' inline header runs past EOF"),
        });
    }

    if matches!(entry.compression, UePakCompressionMethod::None) {
        if entry.raw_size > entry.stored_size {
            return Err(ArchiveError::CorruptData {
                format: PAK_FORMAT,
                detail: format!(
                    "uncompressed entry '{path}' raw_size ({}) exceeds stored_size ({})",
                    entry.raw_size, entry.stored_size
                ),
            });
        }
        let data_start = entry
            .blocks
            .first()
            .map(|b| b.rel_offset)
            .unwrap_or(entry.inline_header_size);
        let read_len = if entry.encrypted {
            entry
                .stored_size
                .checked_add((AES_BLOCK_SIZE - 1) as u64)
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: PAK_FORMAT,
                    detail: format!("entry '{path}' AES alignment overflow"),
                })?
                & !((AES_BLOCK_SIZE - 1) as u64)
        } else {
            entry.stored_size
        };
        let end = entry
            .offset
            .checked_add(data_start)
            .and_then(|v| v.checked_add(read_len))
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: PAK_FORMAT,
                detail: format!("entry '{path}' stored extent overflow"),
            })?;
        if end > file_len {
            return Err(ArchiveError::OutOfBounds {
                format: PAK_FORMAT,
                detail: format!("entry '{path}' stored payload runs past EOF"),
            });
        }
        return Ok(());
    }

    if entry.raw_size > 0 && entry.block_size == 0 {
        return Err(ArchiveError::CorruptData {
            format: PAK_FORMAT,
            detail: format!("compressed entry '{path}' has block_size 0"),
        });
    }
    if entry.block_size > max_block_size {
        return Err(ArchiveError::SizeLimitExceeded {
            format: PAK_FORMAT,
            claimed: entry.block_size,
            limit: max_block_size,
        });
    }
    for (idx, blk) in entry.blocks.iter().enumerate() {
        let read_len = if entry.encrypted {
            blk.stored_size
                .checked_add((AES_BLOCK_SIZE - 1) as u64)
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: PAK_FORMAT,
                    detail: format!("entry '{path}' block {idx} alignment overflow"),
                })?
                & !((AES_BLOCK_SIZE - 1) as u64)
        } else {
            blk.stored_size
        };
        let end = entry
            .offset
            .checked_add(blk.rel_offset)
            .and_then(|v| v.checked_add(read_len))
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: PAK_FORMAT,
                detail: format!("entry '{path}' block {idx} extent overflow"),
            })?;
        if end > file_len {
            return Err(ArchiveError::OutOfBounds {
                format: PAK_FORMAT,
                detail: format!("entry '{path}' block {idx} runs past EOF"),
            });
        }
    }
    Ok(())
}

fn parse_v6_index(
    r: &mut BufCursor<'_>,
    entry_count: usize,
) -> Result<BTreeMap<String, UePakEntry>, ArchiveError> {
    let mut files = BTreeMap::new();
    for _ in 0..entry_count {
        let name = r.fstr()?;
        let off = r.take_u64()?;
        let size = r.take_u32()? as u64;
        let raw = r.take_u32()? as u64;
        let meth = r.take_u8()? as i32;
        let mut blocks = Vec::new();
        if meth != 0 {
            let nblk = r.take_u32()? as usize;
            if nblk > DEFAULT_MAX_PAK_ENTRIES {
                return Err(ArchiveError::SizeLimitExceeded {
                    format: PAK_FORMAT,
                    claimed: nblk as u64,
                    limit: DEFAULT_MAX_PAK_ENTRIES as u64,
                });
            }
            blocks.reserve(nblk);
            for _ in 0..nblk {
                let s = r.take_u64()?;
                let t = r.take_u64()?;
                let len = t.checked_sub(s).ok_or_else(|| ArchiveError::CorruptData {
                    format: PAK_FORMAT,
                    detail: format!("v6 block end {t:#x} < start {s:#x}"),
                })?;
                blocks.push(UePakBlock {
                    rel_offset: s,
                    stored_size: len,
                });
            }
        }
        let flags = r.take_u8()?;
        let head = 18u64
            + if meth != 0 {
                4 + 16 * (blocks.len() as u64)
            } else {
                0
            };
        if blocks.is_empty() {
            blocks.push(UePakBlock {
                rel_offset: head,
                stored_size: size,
            });
        }
        let compression = if meth == 0 {
            UePakCompressionMethod::None
        } else {
            UePakCompressionMethod::from_name(&legacy_method_name(meth))
        };
        files.insert(
            name,
            UePakEntry {
                offset: off,
                raw_size: raw,
                stored_size: size,
                compression,
                encrypted: (flags & 1) != 0,
                block_size: 0x10000,
                inline_header_size: head,
                blocks,
            },
        );
    }
    Ok(files)
}

fn parse_legacy_index(
    r: &mut BufCursor<'_>,
    version: u32,
    methods: &[String],
    entry_count: usize,
) -> Result<BTreeMap<String, UePakEntry>, ArchiveError> {
    let mut files = BTreeMap::new();
    let compact_v8 = version == 8 && methods.len() == 4;
    for _ in 0..entry_count {
        let name = r.fstr()?;
        let off_i = r.take_i64()?;
        let size_i = r.take_i64()?;
        let raw_i = r.take_i64()?;
        if off_i < 0 || size_i < 0 || raw_i < 0 {
            return Err(ArchiveError::CorruptData {
                format: PAK_FORMAT,
                detail: format!("negative entry offset/size for '{name}'"),
            });
        }
        let off = off_i as u64;
        let size = size_i as u64;
        let raw = raw_i as u64;
        let meth = if compact_v8 {
            r.take_u8()? as i32
        } else {
            r.take_i32()?
        };
        let _sha1 = r.raw(20)?;
        let mut blocks = Vec::new();
        if meth != 0 {
            let nblk_i = r.take_i32()?;
            if nblk_i < 0 || (nblk_i as usize) > DEFAULT_MAX_PAK_ENTRIES {
                return Err(ArchiveError::SizeLimitExceeded {
                    format: PAK_FORMAT,
                    claimed: nblk_i.max(0) as u64,
                    limit: DEFAULT_MAX_PAK_ENTRIES as u64,
                });
            }
            let nblk = nblk_i as usize;
            blocks.reserve(nblk);
            for _ in 0..nblk {
                let s_i = r.take_i64()?;
                let t_i = r.take_i64()?;
                if s_i < 0 || t_i < s_i {
                    return Err(ArchiveError::CorruptData {
                        format: PAK_FORMAT,
                        detail: format!("invalid block span {s_i}..{t_i} in '{name}'"),
                    });
                }
                let s = s_i as u64;
                let t = t_i as u64;
                let rel_offset = if version < 5 {
                    s.checked_sub(off)
                        .ok_or_else(|| ArchiveError::CorruptData {
                            format: PAK_FORMAT,
                            detail: format!("v4 block start {s:#x} precedes entry offset {off:#x}"),
                        })?
                } else {
                    s
                };
                blocks.push(UePakBlock {
                    rel_offset,
                    stored_size: t - s,
                });
            }
        }
        let encrypted = r.take_u8()? != 0;
        let block_size = r.take_u32()? as u64;
        let head = (if compact_v8 { 50u64 } else { 53u64 })
            + if meth != 0 {
                4 + 16 * (blocks.len() as u64)
            } else {
                0
            };
        if blocks.is_empty() {
            blocks.push(UePakBlock {
                rel_offset: head,
                stored_size: size,
            });
        }

        let compression = if meth == 0 {
            UePakCompressionMethod::None
        } else if version < 8 {
            UePakCompressionMethod::from_name(&legacy_method_name(meth))
        } else if meth > 0 && (meth as usize) <= methods.len() {
            let mname = &methods[(meth - 1) as usize];
            if mname.is_empty() {
                UePakCompressionMethod::Unsupported(format!("method {meth}"))
            } else {
                UePakCompressionMethod::from_name(mname)
            }
        } else {
            UePakCompressionMethod::Unsupported(format!("method {meth}"))
        };

        files.insert(
            name,
            UePakEntry {
                offset: off,
                raw_size: raw,
                stored_size: size,
                compression,
                encrypted,
                block_size,
                inline_header_size: head,
                blocks,
            },
        );
    }
    Ok(files)
}

fn parse_directory_index(
    dir_bytes: &[u8],
    version: u32,
    encoded_len: usize,
    max_entries: usize,
    deleted: &mut BTreeSet<String>,
) -> Result<BTreeMap<String, usize>, ArchiveError> {
    let mut d = BufCursor::new(dir_bytes, 0, PAK_FORMAT)?;
    let dir_count_i = d.take_i32()?;
    if dir_count_i < 0 || (dir_count_i as usize) > max_entries {
        return Err(ArchiveError::SizeLimitExceeded {
            format: PAK_FORMAT,
            claimed: dir_count_i.max(0) as u64,
            limit: max_entries as u64,
        });
    }
    let mut files = BTreeMap::new();
    let mut seen_total = 0usize;
    for _ in 0..dir_count_i {
        let dn = d.fstr()?;
        let file_count_i = d.take_i32()?;
        if file_count_i < 0 {
            return Err(ArchiveError::CorruptData {
                format: PAK_FORMAT,
                detail: format!("negative file count {file_count_i} in directory '{dn}'"),
            });
        }
        seen_total = seen_total.saturating_add(file_count_i as usize);
        if seen_total > max_entries {
            return Err(ArchiveError::SizeLimitExceeded {
                format: PAK_FORMAT,
                claimed: seen_total as u64,
                limit: max_entries as u64,
            });
        }
        for _ in 0..file_count_i {
            let fn_str = if version >= 12 { d.u8str()? } else { d.fstr()? };
            let at = d.take_i32()?;
            let combined = format!("{dn}{fn_str}");
            let norm = combined.trim_start_matches('/').to_string();
            if at == UE_PAK_DELETED_LOCATION {
                deleted.insert(norm);
            } else if at < 0 || (at as usize) >= encoded_len {
                return Err(ArchiveError::OutOfBounds {
                    format: PAK_FORMAT,
                    detail: format!(
                        "directory entry '{norm}' offset {at} out of range of {encoded_len:#x}"
                    ),
                });
            } else {
                files.insert(norm, at as usize);
            }
        }
    }
    Ok(files)
}

fn decode_encoded_entry(
    encoded: &[u8],
    at: usize,
    methods: &[String],
    path: &str,
) -> Result<UePakEntry, ArchiveError> {
    let mut r = BufCursor::new(encoded, at, PAK_FORMAT)?;
    let v = r.take_u32()?;
    let mut bsz = ((v & 0x3f) << 11) as u64;
    if (v & 0x3f) == 0x3f {
        bsz = r.take_u32()? as u64;
    }
    let nblk = ((v >> 6) & 0xffff) as usize;
    let encrypted = ((v >> 22) & 1) != 0;
    let meth = ((v >> 23) & 0x3f) as usize;
    let off = if ((v >> 31) & 1) != 0 {
        r.take_u32()? as u64
    } else {
        r.take_u64()?
    };
    let raw = if ((v >> 30) & 1) != 0 {
        r.take_u32()? as u64
    } else {
        r.take_u64()?
    };
    let size = if meth != 0 {
        if ((v >> 29) & 1) != 0 {
            r.take_u32()? as u64
        } else {
            r.take_u64()?
        }
    } else {
        raw
    };

    let inline_header_size = 53u64 + if meth != 0 { 4 + 16 * (nblk as u64) } else { 0 };
    let mut cur = inline_header_size;
    if nblk == 1 && bsz == 0 {
        bsz = raw;
    }
    let mut blocks = Vec::with_capacity(nblk);
    if nblk == 1 && !encrypted {
        blocks.push(UePakBlock {
            rel_offset: cur,
            stored_size: size,
        });
    } else {
        for _ in 0..nblk {
            let s = r.take_u32()? as u64;
            blocks.push(UePakBlock {
                rel_offset: cur,
                stored_size: s,
            });
            let step = if encrypted {
                (s + (AES_BLOCK_SIZE as u64 - 1)) & !((AES_BLOCK_SIZE as u64) - 1)
            } else {
                s
            };
            cur = cur
                .checked_add(step)
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: PAK_FORMAT,
                    detail: format!("block cursor overflow in '{path}'"),
                })?;
        }
    }

    if meth > methods.len() || (meth != 0 && methods[meth - 1].is_empty()) {
        return Err(ArchiveError::CorruptData {
            format: PAK_FORMAT,
            detail: format!("entry '{path}' references invalid compression slot {meth}"),
        });
    }
    let compression = if meth == 0 {
        UePakCompressionMethod::None
    } else {
        UePakCompressionMethod::from_name(&methods[meth - 1])
    };

    Ok(UePakEntry {
        offset: off,
        raw_size: raw,
        stored_size: size,
        compression,
        encrypted,
        block_size: bsz,
        inline_header_size,
        blocks,
    })
}

// Version 9 frozen index (FMemoryImageArchive layout, matching `uepak.py:frozen_index`).
fn parse_frozen_index(
    b: &[u8],
    methods: &[String],
    max_entries: usize,
    deleted: &mut BTreeSet<String>,
) -> Result<(String, BTreeMap<String, UePakEntry>), ArchiveError> {
    const FROZEN_ENTRY: usize = 80;

    fn read_u64(b: &[u8], o: usize) -> Result<u64, ArchiveError> {
        if o.checked_add(8).is_none_or(|end| end > b.len()) {
            return Err(ArchiveError::OutOfBounds {
                format: PAK_FORMAT,
                detail: format!("frozen index u64 read at {o:#x} out of bounds"),
            });
        }
        Ok(u64::from_le_bytes(b[o..o + 8].try_into().unwrap()))
    }

    fn read_i32_pair(b: &[u8], o: usize) -> Result<(i32, i32), ArchiveError> {
        if o.checked_add(8).is_none_or(|end| end > b.len()) {
            return Err(ArchiveError::OutOfBounds {
                format: PAK_FORMAT,
                detail: format!("frozen index i32 pair at {o:#x} out of bounds"),
            });
        }
        let a = i32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let c = i32::from_le_bytes(b[o + 4..o + 8].try_into().unwrap());
        Ok((a, c))
    }

    fn frozen_ptr(b: &[u8], o: usize) -> Result<usize, ArchiveError> {
        let v = read_u64(b, o)?;
        if (v & 1) == 0 {
            return Err(ArchiveError::CorruptData {
                format: PAK_FORMAT,
                detail: format!("frozen pointer at {o:#x} lacks frozen bit ({v:#x})"),
            });
        }
        let rel = usize::try_from(v >> 1).map_err(|_| ArchiveError::IntegerOverflow {
            format: PAK_FORMAT,
            detail: "frozen pointer overflow".to_string(),
        })?;
        o.checked_add(rel)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: PAK_FORMAT,
                detail: "frozen pointer offset overflow".to_string(),
            })
    }

    fn frozen_arr(
        b: &[u8],
        o: usize,
        elem: usize,
        is_bits: bool,
    ) -> Result<(usize, usize), ArchiveError> {
        if o.checked_add(16).is_none_or(|end| end > b.len()) {
            return Err(ArchiveError::OutOfBounds {
                format: PAK_FORMAT,
                detail: format!("frozen array header at {o:#x} out of bounds"),
            });
        }
        let (n, m) = read_i32_pair(b, o + 8)?;
        if n < 0 || m < n || (n != m && !is_bits) {
            return Err(ArchiveError::CorruptData {
                format: PAK_FORMAT,
                detail: format!("frozen array at {o:#x} invalid num={n} max={m}"),
            });
        }
        let count = n as usize;
        if count == 0 {
            return Ok((0, o));
        }
        let at = frozen_ptr(b, o)?;
        let size = if is_bits {
            count.div_ceil(32) * 4
        } else {
            count
                .checked_mul(elem)
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: PAK_FORMAT,
                    detail: "frozen array size overflow".to_string(),
                })?
        };
        if at.checked_add(size).is_none_or(|end| end > b.len()) {
            return Err(ArchiveError::OutOfBounds {
                format: PAK_FORMAT,
                detail: format!("frozen array data at {at:#x} ({size:#x} bytes) out of bounds"),
            });
        }
        Ok((count, at))
    }

    fn frozen_str(b: &[u8], o: usize) -> Result<String, ArchiveError> {
        let (n, at) = frozen_arr(b, o, 2, false)?;
        if n <= 1 {
            return Ok(String::new());
        }
        let s = &b[at..at + 2 * n];
        if s[s.len() - 2..] != [0, 0] {
            return Err(ArchiveError::CorruptData {
                format: PAK_FORMAT,
                detail: format!("frozen string at {o:#x} missing UTF-16 NUL"),
            });
        }
        let mut u16s = Vec::with_capacity(n - 1);
        for pair in s[..2 * (n - 1)].chunks_exact(2) {
            u16s.push(u16::from_le_bytes([pair[0], pair[1]]));
        }
        Ok(String::from_utf16_lossy(&u16s))
    }

    let mount = frozen_str(b, 0)?;
    let (n, at) = frozen_arr(b, 16, FROZEN_ENTRY, false)?;
    if n > max_entries {
        return Err(ArchiveError::SizeLimitExceeded {
            format: PAK_FORMAT,
            claimed: n as u64,
            limit: max_entries as u64,
        });
    }

    let mut entries = Vec::with_capacity(n);
    for i in 0..n {
        let e = at + i * FROZEN_ENTRY;
        let off = read_u64(b, e)?;
        let size = read_u64(b, e + 8)?;
        let raw = read_u64(b, e + 16)?;
        let (nblk, bat) = frozen_arr(b, e + 48, 16, false)?;
        let bsz = u32::from_le_bytes(b[e + 64..e + 68].try_into().unwrap()) as u64;
        let meth = i32::from_le_bytes(b[e + 68..e + 72].try_into().unwrap());
        let flags = b[e + 72];
        if meth < 0
            || (meth as usize) > methods.len()
            || (meth > 0 && methods[(meth - 1) as usize].is_empty())
        {
            return Err(ArchiveError::CorruptData {
                format: PAK_FORMAT,
                detail: format!("frozen entry {i} invalid compression method {meth}"),
            });
        }
        let head = 53u64 + if meth != 0 { 4 + 16 * (nblk as u64) } else { 0 };
        let mut blocks = Vec::new();
        if meth != 0 {
            for k in 0..nblk {
                let s = read_u64(b, bat + 16 * k)?;
                let t = read_u64(b, bat + 16 * k + 8)?;
                let len = t.checked_sub(s).ok_or_else(|| ArchiveError::CorruptData {
                    format: PAK_FORMAT,
                    detail: format!("frozen entry {i} block {k} invalid span"),
                })?;
                blocks.push(UePakBlock {
                    rel_offset: s,
                    stored_size: len,
                });
            }
        } else {
            blocks.push(UePakBlock {
                rel_offset: head,
                stored_size: size,
            });
        }
        let compression = if meth == 0 {
            UePakCompressionMethod::None
        } else {
            UePakCompressionMethod::from_name(&methods[(meth - 1) as usize])
        };
        entries.push((
            UePakEntry {
                offset: off,
                raw_size: raw,
                stored_size: size,
                compression,
                encrypted: (flags & 1) != 0,
                block_size: bsz,
                inline_header_size: head,
                blocks,
            },
            (flags >> 1) & 1 != 0,
        ));
    }

    let (outer_n, outer_at) = frozen_arr(b, 32, 80, false)?;
    let (outer_nb, outer_bits) = frozen_arr(b, 48, 0, true)?;
    let mut files = BTreeMap::new();
    for i in 0..outer_n {
        if i >= outer_nb || ((b[outer_bits + i / 8] >> (i % 8)) & 1) == 0 {
            continue;
        }
        let dir_off = outer_at + i * 80;
        let dn = frozen_str(b, dir_off)?;
        let (inner_n, inner_at) = frozen_arr(b, dir_off + 16, 32, false)?;
        let (inner_nb, inner_bits) = frozen_arr(b, dir_off + 32, 0, true)?;
        for j in 0..inner_n {
            if j >= inner_nb || ((b[inner_bits + j / 8] >> (j % 8)) & 1) == 0 {
                continue;
            }
            let file_off = inner_at + j * 32;
            let fn_str = frozen_str(b, file_off)?;
            let idx = i32::from_le_bytes(b[file_off + 16..file_off + 20].try_into().unwrap());
            if idx < 0 || (idx as usize) >= entries.len() {
                return Err(ArchiveError::OutOfBounds {
                    format: PAK_FORMAT,
                    detail: format!("frozen entry index {idx} out of range"),
                });
            }
            let norm = format!("{dn}{fn_str}").trim_start_matches('/').to_string();
            let (ref ent, is_deleted) = entries[idx as usize];
            if is_deleted && ent.stored_size == 0 {
                deleted.insert(norm);
                continue;
            }
            files.insert(norm, ent.clone());
        }
    }

    Ok((mount, files))
}

/// Checks whether `key` decrypts `encrypted_index_first_block` into a valid UE mount-point `FString` prefix.
///
/// Matches `uepak.py:find_key`'s `opens(k)` predicate and never logs keys.
pub fn probe_mount_point_aes_block(
    key: &[u8; AES256_KEY_SIZE],
    encrypted_index_first_block: &[u8; AES_BLOCK_SIZE],
) -> bool {
    let dec = Aes256Key::new(key).decrypt_block(encrypted_index_first_block);
    let n = i32::from_le_bytes(dec[0..4].try_into().unwrap());
    if !(1 < n && n < 512) || (dec[4] != b'.' && dec[4] != b'/') {
        return false;
    }
    let n_usize = n as usize;
    let end = (4 + n_usize).min(AES_BLOCK_SIZE);
    let s = &dec[4..end];
    let printable_limit = s.len().min(n_usize - 1);
    s[..printable_limit]
        .iter()
        .all(|&c| (0x20..0x7F).contains(&c))
        && (s.len() < n_usize || s[n_usize - 1] == 0)
}

/// Extracts candidate 32-byte AES keys split into two 16-byte ARM64 `adrp`/`ldr qT`/`stp qA, qB, [x0]` literals.
///
/// Mirrors `uepak.py:code_keys`.
pub fn extract_arm64_split_aes_keys(image: &[u8], code_end: usize) -> Vec<[u8; AES256_KEY_SIZE]> {
    let limit = code_end.min(image.len()) & !3;
    let word_count = limit / 4;
    let mut out = Vec::new();
    let mut words = Vec::with_capacity(word_count);
    for chunk in image[..limit].chunks_exact(4) {
        words.push(u32::from_le_bytes(chunk.try_into().unwrap()));
    }

    for (i, &x) in words.iter().enumerate() {
        if (x & 0xFFFF_83E0) != 0xAD00_0000 {
            continue;
        }
        let mut page = [None::<i64>; 32];
        let mut half = [None::<i64>; 32];
        let start = i.saturating_sub(8);
        for (j, &y) in words.iter().enumerate().take(i).skip(start) {
            let rd = (y & 31) as usize;
            if (y & 0x9F00_0000) == 0x9000_0000 {
                let imm = (((y >> 29) & 3) | (((y >> 5) & 0x7_FFFF) << 2)) as i64;
                let signed = if (imm & (1 << 20)) != 0 {
                    imm - (1 << 21)
                } else {
                    imm
                };
                let pc_page = ((j as i64) * 4) & !0xFFF;
                page[rd] = Some(pc_page + (signed << 12));
            } else if (y & 0xFFC0_0000) == 0x3DC0_0000 {
                let rn = ((y >> 5) & 31) as usize;
                if let Some(base) = page[rn] {
                    let off = (((y >> 10) & 0xFFF) as i64) * 16;
                    half[rd] = Some(base + off);
                } else {
                    page[rd] = None;
                    half[rd] = None;
                }
            } else {
                page[rd] = None;
                half[rd] = None;
            }
        }
        let qa = (x & 31) as usize;
        let qb = ((x >> 10) & 31) as usize;
        if let (Some(a), Some(b)) = (half[qa], half[qb])
            && a >= 0
            && b >= 0
        {
            let au = a as usize;
            let bu = b as usize;
            if au.checked_add(16).is_some_and(|e| e <= image.len())
                && bu.checked_add(16).is_some_and(|e| e <= image.len())
            {
                let mut key = [0u8; AES256_KEY_SIZE];
                key[..16].copy_from_slice(&image[au..au + 16]);
                key[16..].copy_from_slice(&image[bu..bu + 16]);
                out.push(key);
            }
        }
    }
    out
}

fn distinct_byte_count(w: &[u8; 32]) -> u32 {
    let mut bits = [0u64; 4];
    for &b in w {
        bits[(b >> 6) as usize] |= 1u64 << (b & 63);
    }
    bits.iter().map(|v| v.count_ones()).sum()
}

/// Scans `priority_keys`, split ARM64 literal keys in `0..ro_start`, and 4-aligned 32-byte windows
/// across `image[ro_start..data_end]` (with >= 20 distinct bytes) to find the `.pak` AES-256 key.
///
/// Mirrors `uepak.py:find_key` and never logs or prints key material.
pub fn find_aes_key_windows(
    image: &[u8],
    ro_start: usize,
    data_end: usize,
    encrypted_index_first_block: &[u8; AES_BLOCK_SIZE],
    priority_keys: &[[u8; AES256_KEY_SIZE]],
) -> Option<[u8; AES256_KEY_SIZE]> {
    for k in priority_keys {
        if probe_mount_point_aes_block(k, encrypted_index_first_block) {
            return Some(*k);
        }
    }
    for k in extract_arm64_split_aes_keys(image, ro_start) {
        if probe_mount_point_aes_block(&k, encrypted_index_first_block) {
            return Some(k);
        }
    }
    let hi = data_end.min(image.len());
    if hi >= ro_start + AES256_KEY_SIZE {
        let mut a = ro_start;
        while a + AES256_KEY_SIZE <= hi {
            let w: &[u8; AES256_KEY_SIZE] = image[a..a + AES256_KEY_SIZE].try_into().unwrap();
            if distinct_byte_count(w) >= 20
                && probe_mount_point_aes_block(w, encrypted_index_first_block)
            {
                return Some(*w);
            }
            a += 4;
        }
    }
    None
}

// ---------------------------------------------------------------------------
// `.ushaderbytecode` v2 (`ShaderCodeArchiveV2Reader`)
// ---------------------------------------------------------------------------

/// A shader map entry in a version 2 `.ushaderbytecode` archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShaderMapEntryV2 {
    pub shader_indices_offset: u32,
    pub num_shaders: u32,
    pub first_preload_entry: u32,
    pub num_preload_entries: u32,
}

/// Packed 17-byte shader entry in a version 2 `.ushaderbytecode` archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShaderEntryV2 {
    pub offset: u64,
    pub size: u32,
    pub raw_size: u32,
    pub frequency: u8,
}

/// Streaming, bounded-memory reader for Unreal Engine `.ushaderbytecode` version 2 archives.
pub struct ShaderCodeArchiveV2Reader<R> {
    inner: R,
    file_len: u64,
    shader_map_hashes: Vec<[u8; 20]>,
    shader_hashes: Vec<[u8; 20]>,
    shader_map_entries: Vec<ShaderMapEntryV2>,
    shader_entries: Vec<ShaderEntryV2>,
    preload_entries: Vec<[u8; 16]>,
    shader_indices: Vec<u32>,
    code_offset: u64,
}

impl<R: Read + Seek> ShaderCodeArchiveV2Reader<R> {
    /// Opens a version 2 `.ushaderbytecode` archive with default table bounds.
    pub fn open(reader: R) -> Result<Self, ArchiveError> {
        Self::open_with_max_table_bytes(reader, DEFAULT_MAX_SHADER_ARCHIVE_TABLE_BYTES)
    }

    /// Opens a version 2 `.ushaderbytecode` archive enforcing `max_table_bytes`.
    pub fn open_with_max_table_bytes(
        mut reader: R,
        max_table_bytes: u64,
    ) -> Result<Self, ArchiveError> {
        let file_len = stream_len(&mut reader)?;
        if file_len < 28 {
            return Err(ArchiveError::TruncatedHeader {
                format: SHADER_ARCHIVE_FORMAT,
                expected: 28,
                actual: file_len as usize,
            });
        }
        reader.seek(SeekFrom::Start(0))?;

        let read_u32 = |r: &mut R| -> Result<u32, ArchiveError> {
            let mut b = [0u8; 4];
            r.read_exact(&mut b)?;
            Ok(u32::from_le_bytes(b))
        };

        let version = read_u32(&mut reader)?;
        if version != SHADER_ARCHIVE_V2_VERSION {
            return Err(ArchiveError::CorruptData {
                format: SHADER_ARCHIVE_FORMAT,
                detail: format!("expected version 2 shader code archive, found {version}"),
            });
        }

        let mut tables_bytes_used = 4u64;
        let check_array_bytes =
            |count: u32, elem_size: u64, pos: u64, used: &mut u64| -> Result<usize, ArchiveError> {
                let bytes = (count as u64).checked_mul(elem_size).ok_or_else(|| {
                    ArchiveError::IntegerOverflow {
                        format: SHADER_ARCHIVE_FORMAT,
                        detail: "table byte size overflow".to_string(),
                    }
                })?;
                *used =
                    used.checked_add(4 + bytes)
                        .ok_or_else(|| ArchiveError::IntegerOverflow {
                            format: SHADER_ARCHIVE_FORMAT,
                            detail: "total table size overflow".to_string(),
                        })?;
                if *used > max_table_bytes {
                    return Err(ArchiveError::SizeLimitExceeded {
                        format: SHADER_ARCHIVE_FORMAT,
                        claimed: *used,
                        limit: max_table_bytes,
                    });
                }
                if pos.checked_add(bytes).is_none_or(|end| end > file_len) {
                    return Err(ArchiveError::OutOfBounds {
                        format: SHADER_ARCHIVE_FORMAT,
                        detail: format!(
                            "array ({count} x {elem_size} bytes) at {pos:#x} exceeds {file_len:#x}"
                        ),
                    });
                }
                Ok(count as usize)
            };

        let n_maps_hash = read_u32(&mut reader)?;
        let pos = reader.stream_position()?;
        let n_maps_hash_u = check_array_bytes(n_maps_hash, 20, pos, &mut tables_bytes_used)?;
        let mut shader_map_hashes = vec![[0u8; 20]; n_maps_hash_u];
        for slot in &mut shader_map_hashes {
            reader.read_exact(slot)?;
        }

        let n_sh_hash = read_u32(&mut reader)?;
        let pos = reader.stream_position()?;
        let n_sh_hash_u = check_array_bytes(n_sh_hash, 20, pos, &mut tables_bytes_used)?;
        let mut shader_hashes = vec![[0u8; 20]; n_sh_hash_u];
        for slot in &mut shader_hashes {
            reader.read_exact(slot)?;
        }

        let n_map_ents = read_u32(&mut reader)?;
        let pos = reader.stream_position()?;
        let n_map_ents_u = check_array_bytes(n_map_ents, 16, pos, &mut tables_bytes_used)?;
        let mut shader_map_entries = Vec::with_capacity(n_map_ents_u);
        for _ in 0..n_map_ents_u {
            let mut buf = [0u8; 16];
            reader.read_exact(&mut buf)?;
            shader_map_entries.push(ShaderMapEntryV2 {
                shader_indices_offset: u32::from_le_bytes(buf[0..4].try_into().unwrap()),
                num_shaders: u32::from_le_bytes(buf[4..8].try_into().unwrap()),
                first_preload_entry: u32::from_le_bytes(buf[8..12].try_into().unwrap()),
                num_preload_entries: u32::from_le_bytes(buf[12..16].try_into().unwrap()),
            });
        }

        let n_sh_ents = read_u32(&mut reader)?;
        let pos = reader.stream_position()?;
        let n_sh_ents_u = check_array_bytes(n_sh_ents, 17, pos, &mut tables_bytes_used)?;
        let mut shader_entries = Vec::with_capacity(n_sh_ents_u);
        for _ in 0..n_sh_ents_u {
            let mut buf = [0u8; 17];
            reader.read_exact(&mut buf)?;
            shader_entries.push(ShaderEntryV2 {
                offset: u64::from_le_bytes(buf[0..8].try_into().unwrap()),
                size: u32::from_le_bytes(buf[8..12].try_into().unwrap()),
                raw_size: u32::from_le_bytes(buf[12..16].try_into().unwrap()),
                frequency: buf[16],
            });
        }

        let n_preloads = read_u32(&mut reader)?;
        let pos = reader.stream_position()?;
        let n_preloads_u = check_array_bytes(n_preloads, 16, pos, &mut tables_bytes_used)?;
        let mut preload_entries = vec![[0u8; 16]; n_preloads_u];
        for slot in &mut preload_entries {
            reader.read_exact(slot)?;
        }

        let n_indices = read_u32(&mut reader)?;
        let pos = reader.stream_position()?;
        let n_indices_u = check_array_bytes(n_indices, 4, pos, &mut tables_bytes_used)?;
        let mut shader_indices = Vec::with_capacity(n_indices_u);
        for _ in 0..n_indices_u {
            shader_indices.push(read_u32(&mut reader)?);
        }

        let code_offset = reader.stream_position()?;
        for (idx, ent) in shader_entries.iter().enumerate() {
            let end = code_offset
                .checked_add(ent.offset)
                .and_then(|v| v.checked_add(ent.size as u64))
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: SHADER_ARCHIVE_FORMAT,
                    detail: format!("shader {idx} extent overflow"),
                })?;
            if end > file_len {
                return Err(ArchiveError::OutOfBounds {
                    format: SHADER_ARCHIVE_FORMAT,
                    detail: format!(
                        "shader {idx} ({} bytes at code+{:#x}) exceeds file length {file_len:#x}",
                        ent.size, ent.offset
                    ),
                });
            }
        }

        Ok(Self {
            inner: reader,
            file_len,
            shader_map_hashes,
            shader_hashes,
            shader_map_entries,
            shader_entries,
            preload_entries,
            shader_indices,
            code_offset,
        })
    }

    pub fn shader_map_hashes(&self) -> &[[u8; 20]] {
        &self.shader_map_hashes
    }

    pub fn shader_hashes(&self) -> &[[u8; 20]] {
        &self.shader_hashes
    }

    pub fn shader_map_entries(&self) -> &[ShaderMapEntryV2] {
        &self.shader_map_entries
    }

    pub fn shader_entries(&self) -> &[ShaderEntryV2] {
        &self.shader_entries
    }

    pub fn preload_entries(&self) -> &[[u8; 16]] {
        &self.preload_entries
    }

    pub fn shader_indices(&self) -> &[u32] {
        &self.shader_indices
    }

    pub fn code_offset(&self) -> u64 {
        self.code_offset
    }

    pub fn shader_count(&self) -> usize {
        self.shader_entries.len()
    }

    /// Reads the raw (stored or compressed) bytes for shader `index`.
    pub fn read_shader_raw(
        &mut self,
        index: usize,
        max_bytes: u64,
    ) -> Result<Vec<u8>, ArchiveError> {
        let ent =
            self.shader_entries
                .get(index)
                .copied()
                .ok_or_else(|| ArchiveError::OutOfBounds {
                    format: SHADER_ARCHIVE_FORMAT,
                    detail: format!(
                        "shader index {index} >= count {}",
                        self.shader_entries.len()
                    ),
                })?;
        if (ent.size as u64) > max_bytes {
            return Err(ArchiveError::SizeLimitExceeded {
                format: SHADER_ARCHIVE_FORMAT,
                claimed: ent.size as u64,
                limit: max_bytes,
            });
        }
        let abs = self.code_offset + ent.offset;
        if abs + (ent.size as u64) > self.file_len {
            return Err(ArchiveError::OutOfBounds {
                format: SHADER_ARCHIVE_FORMAT,
                detail: format!("shader {index} exceeds file bounds"),
            });
        }
        let mut out = vec![0u8; ent.size as usize];
        if !out.is_empty() {
            read_exact_at(&mut self.inner, abs, &mut out)?;
        }
        Ok(out)
    }

    /// Reads and decodes shader `index` (Stored when `size == raw_size`, else bounded LZ4 block).
    pub fn read_shader_decoded(
        &mut self,
        index: usize,
        max_bytes: u64,
    ) -> Result<Vec<u8>, ArchiveError> {
        let ent =
            self.shader_entries
                .get(index)
                .copied()
                .ok_or_else(|| ArchiveError::OutOfBounds {
                    format: SHADER_ARCHIVE_FORMAT,
                    detail: format!(
                        "shader index {index} >= count {}",
                        self.shader_entries.len()
                    ),
                })?;
        if (ent.raw_size as u64) > max_bytes {
            return Err(ArchiveError::SizeLimitExceeded {
                format: SHADER_ARCHIVE_FORMAT,
                claimed: ent.raw_size as u64,
                limit: max_bytes,
            });
        }
        let raw_bytes = self.read_shader_raw(index, max_bytes)?;
        if ent.size == ent.raw_size {
            return Ok(raw_bytes);
        }
        let ratio_limit = (raw_bytes.len() as u64).saturating_mul(LZ4_MAX_RATIO);
        if (ent.raw_size as u64) > ratio_limit {
            return Err(ArchiveError::UnsupportedCompression {
                format: SHADER_ARCHIVE_FORMAT,
                method: "non-LZ4 (exceeds 255x LZ4 ratio)".to_string(),
            });
        }
        let mut decoded = Vec::new();
        let max_u = usize::try_from(max_bytes).unwrap_or(usize::MAX);
        decompress_lz4_block_into(&raw_bytes, &mut decoded, ent.raw_size as usize, max_u).map_err(
            |_| ArchiveError::UnsupportedCompression {
                format: SHADER_ARCHIVE_FORMAT,
                method: "non-LZ4 (possibly Oodle)".to_string(),
            },
        )?;
        Ok(decoded)
    }

    pub fn into_inner(self) -> R {
        self.inner
    }
}

// ---------------------------------------------------------------------------
// Synthetic Test Builders (`build_uepak_v4`, `build_uepak_v8`, `build_uepak_v11`, `build_shader_code_archive_v2`)
// ---------------------------------------------------------------------------

/// Compression selection for synthetic `.pak` fixture entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UePakBuildCompression {
    None,
    Zlib,
    Lz4,
    Custom { id: u32, name: &'static str },
}

/// Entry descriptor for building synthetic `.pak` archives in tests.
#[derive(Debug, Clone, Copy)]
pub struct UePakBuildEntry<'a> {
    pub path: &'a str,
    pub data: &'a [u8],
    pub compression: UePakBuildCompression,
    pub encrypted: bool,
    pub block_size: u32,
}

fn push_fstr(out: &mut Vec<u8>, s: &str) {
    if s.is_empty() {
        out.extend_from_slice(&0i32.to_le_bytes());
    } else {
        let len = (s.len() + 1) as i32;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(s.as_bytes());
        out.push(0);
    }
}

struct EncodedEntryBlocks {
    payloads: Vec<Vec<u8>>,
    unpadded_sizes: Vec<u64>,
    stored_total: u64,
    block_size: u32,
}

struct LegacyInlineRecord {
    entry_off: u64,
    stored_total: u64,
    block_size: u32,
    spans: Vec<(u64, u64)>,
}

fn encode_entry_blocks(
    entry: &UePakBuildEntry<'_>,
    key: Option<&Aes256Key>,
) -> Result<EncodedEntryBlocks, ArchiveError> {
    if entry.encrypted && key.is_none() {
        return Err(ArchiveError::CorruptData {
            format: PAK_FORMAT,
            detail: format!(
                "encrypted build entry '{}' requires an AES-256 key",
                entry.path
            ),
        });
    }
    let block_size = if entry.block_size == 0 {
        0x10000
    } else {
        entry.block_size
    };

    if matches!(entry.compression, UePakBuildCompression::None) {
        let payload = if let Some(k) = key.filter(|_| entry.encrypted) {
            k.encrypt_ecb_zero_padded(entry.data)
        } else {
            entry.data.to_vec()
        };
        return Ok(EncodedEntryBlocks {
            payloads: vec![payload],
            unpadded_sizes: vec![entry.data.len() as u64],
            stored_total: entry.data.len() as u64,
            block_size,
        });
    }

    let mut chunks: Vec<&[u8]> = if entry.data.is_empty() {
        vec![&[]]
    } else {
        entry.data.chunks(block_size as usize).collect()
    };
    if chunks.is_empty() {
        chunks.push(&[]);
    }

    let mut payloads = Vec::with_capacity(chunks.len());
    let mut unpadded_sizes = Vec::with_capacity(chunks.len());
    let mut stored_total = 0u64;
    for chunk in chunks {
        let comp = match entry.compression {
            UePakBuildCompression::Zlib => compress_to_vec_zlib(chunk, 6),
            UePakBuildCompression::Lz4 => compress_lz4_block(chunk),
            UePakBuildCompression::Custom { .. } => {
                // Emit a recognizable Oodle-style header (\x8c\x0a) followed by raw bytes for negative testing.
                let mut v = Vec::with_capacity(chunk.len() + 2);
                v.extend_from_slice(&[0x8c, 0x0a]);
                v.extend_from_slice(chunk);
                v
            }
            UePakBuildCompression::None => unreachable!(),
        };
        let unpadded_len = comp.len() as u64;
        unpadded_sizes.push(unpadded_len);
        stored_total += unpadded_len;
        let on_disk = if let Some(k) = key.filter(|_| entry.encrypted) {
            k.encrypt_ecb_zero_padded(&comp)
        } else {
            comp
        };
        payloads.push(on_disk);
    }

    Ok(EncodedEntryBlocks {
        payloads,
        unpadded_sizes,
        stored_total,
        block_size,
    })
}

fn write_inline_and_collect_legacy(
    out: &mut Vec<u8>,
    entry: &UePakBuildEntry<'_>,
    meth_id: i32,
    v4_absolute_blocks: bool,
    key: Option<&Aes256Key>,
) -> Result<LegacyInlineRecord, ArchiveError> {
    let entry_off = out.len() as u64;
    let encoded = encode_entry_blocks(entry, key)?;
    let compressed = meth_id != 0;
    let nblk = if compressed {
        encoded.payloads.len()
    } else {
        0
    };
    let head = 53u64
        + if compressed {
            4 + 16 * (nblk as u64)
        } else {
            0
        };

    let mut cur = head;
    let mut spans = Vec::with_capacity(nblk);
    if compressed {
        for (i, payload) in encoded.payloads.iter().enumerate() {
            let s = if v4_absolute_blocks {
                entry_off + cur
            } else {
                cur
            };
            let t = s + encoded.unpadded_sizes[i];
            spans.push((s, t));
            cur += payload.len() as u64;
        }
    }

    // Inline FPakEntry (offset field is 0 in Unreal paks).
    out.extend_from_slice(&0i64.to_le_bytes());
    out.extend_from_slice(&(encoded.stored_total as i64).to_le_bytes());
    out.extend_from_slice(&(entry.data.len() as i64).to_le_bytes());
    out.extend_from_slice(&meth_id.to_le_bytes());
    out.extend_from_slice(&[0u8; 20]); // SHA-1
    if compressed {
        out.extend_from_slice(&(nblk as i32).to_le_bytes());
        for &(s, t) in &spans {
            out.extend_from_slice(&(s as i64).to_le_bytes());
            out.extend_from_slice(&(t as i64).to_le_bytes());
        }
    }
    out.push(u8::from(entry.encrypted));
    out.extend_from_slice(&encoded.block_size.to_le_bytes());
    for payload in encoded.payloads {
        out.extend_from_slice(&payload);
    }

    Ok(LegacyInlineRecord {
        entry_off,
        stored_total: encoded.stored_total,
        block_size: encoded.block_size,
        spans,
    })
}

/// Builds a synthetic Unreal Engine `.pak` v4 (`0x2d` footer, absolute block offsets).
pub fn build_uepak_v4(
    mount_point: &str,
    entries: &[UePakBuildEntry<'_>],
    encrypted_index: bool,
    key: Option<&[u8; AES256_KEY_SIZE]>,
) -> Result<Vec<u8>, ArchiveError> {
    if encrypted_index && key.is_none() {
        return Err(ArchiveError::CorruptData {
            format: PAK_FORMAT,
            detail: "encrypted v4 index requires a 32-byte AES-256 key".to_string(),
        });
    }
    let aes_key = key.map(Aes256Key::new);
    let mut out = Vec::new();
    let mut index_records = Vec::with_capacity(entries.len());

    for entry in entries {
        let meth_id = match entry.compression {
            UePakBuildCompression::None => 0,
            UePakBuildCompression::Zlib => 1,
            UePakBuildCompression::Lz4 => {
                return Err(ArchiveError::UnsupportedCompression {
                    format: PAK_FORMAT,
                    method: "LZ4 is not a v4 legacy compression flag".to_string(),
                });
            }
            UePakBuildCompression::Custom { id, .. } => id as i32,
        };
        let rec =
            write_inline_and_collect_legacy(&mut out, entry, meth_id, true, aes_key.as_ref())?;
        index_records.push((
            entry,
            meth_id,
            rec.entry_off,
            rec.stored_total,
            rec.block_size,
            rec.spans,
        ));
    }

    let mut index = Vec::new();
    push_fstr(&mut index, mount_point);
    index.extend_from_slice(&(entries.len() as i32).to_le_bytes());
    for (entry, meth_id, off, stored_total, block_size, spans) in index_records {
        push_fstr(&mut index, entry.path);
        index.extend_from_slice(&(off as i64).to_le_bytes());
        index.extend_from_slice(&(stored_total as i64).to_le_bytes());
        index.extend_from_slice(&(entry.data.len() as i64).to_le_bytes());
        index.extend_from_slice(&meth_id.to_le_bytes());
        index.extend_from_slice(&[0u8; 20]);
        if meth_id != 0 {
            index.extend_from_slice(&(spans.len() as i32).to_le_bytes());
            for (s, t) in spans {
                index.extend_from_slice(&(s as i64).to_le_bytes());
                index.extend_from_slice(&(t as i64).to_le_bytes());
            }
        }
        index.push(u8::from(entry.encrypted));
        index.extend_from_slice(&block_size.to_le_bytes());
    }

    let ioff = out.len() as u64;
    let isz = index.len() as u64;
    if encrypted_index {
        let enc = aes256_ecb_encrypt_padded(key.unwrap(), &index);
        out.extend_from_slice(&enc);
    } else {
        out.extend_from_slice(&index);
    }

    // 0x2d legacy footer
    out.push(u8::from(encrypted_index));
    out.extend_from_slice(&UE_PAK_MAGIC.to_le_bytes());
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&ioff.to_le_bytes());
    out.extend_from_slice(&isz.to_le_bytes());
    out.extend_from_slice(&[0u8; 20]);
    Ok(out)
}

fn assign_method_slot(
    compression: UePakBuildCompression,
    slots: &mut [String; 5],
) -> Result<i32, ArchiveError> {
    let name = match compression {
        UePakBuildCompression::None => return Ok(0),
        UePakBuildCompression::Zlib => "Zlib",
        UePakBuildCompression::Lz4 => "LZ4",
        UePakBuildCompression::Custom { name, .. } => name,
    };
    for (idx, slot) in slots.iter_mut().enumerate() {
        if slot == name {
            return Ok((idx + 1) as i32);
        }
        if slot.is_empty() {
            *slot = name.to_string();
            return Ok((idx + 1) as i32);
        }
    }
    Err(ArchiveError::CorruptData {
        format: PAK_FORMAT,
        detail: "more than 5 compression method slots required".to_string(),
    })
}

fn push_extended_footer(
    out: &mut Vec<u8>,
    version: u32,
    encrypted_index: bool,
    ioff: u64,
    isz: u64,
    slots: &[String; 5],
) {
    out.extend_from_slice(&[0u8; 16]); // EncryptionKeyGuid
    out.push(u8::from(encrypted_index));
    out.extend_from_slice(&UE_PAK_MAGIC.to_le_bytes());
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(&ioff.to_le_bytes());
    out.extend_from_slice(&isz.to_le_bytes());
    out.extend_from_slice(&[0u8; 20]); // SHA-1
    for slot in slots {
        let mut buf = [0u8; 32];
        let bytes = slot.as_bytes();
        let n = bytes.len().min(32);
        buf[..n].copy_from_slice(&bytes[..n]);
        out.extend_from_slice(&buf);
    }
}

/// Builds a synthetic Unreal Engine `.pak` v8 (`0xdd` footer + legacy relative block index).
pub fn build_uepak_v8(
    mount_point: &str,
    entries: &[UePakBuildEntry<'_>],
    encrypted_index: bool,
    key: Option<&[u8; AES256_KEY_SIZE]>,
) -> Result<Vec<u8>, ArchiveError> {
    if encrypted_index && key.is_none() {
        return Err(ArchiveError::CorruptData {
            format: PAK_FORMAT,
            detail: "encrypted v8 index requires a 32-byte AES-256 key".to_string(),
        });
    }
    let aes_key = key.map(Aes256Key::new);
    let mut slots: [String; 5] = Default::default();
    let mut out = Vec::new();
    let mut index_records = Vec::with_capacity(entries.len());

    for entry in entries {
        let meth_id = assign_method_slot(entry.compression, &mut slots)?;
        let rec =
            write_inline_and_collect_legacy(&mut out, entry, meth_id, false, aes_key.as_ref())?;
        index_records.push((
            entry,
            meth_id,
            rec.entry_off,
            rec.stored_total,
            rec.block_size,
            rec.spans,
        ));
    }

    let mut index = Vec::new();
    push_fstr(&mut index, mount_point);
    index.extend_from_slice(&(entries.len() as i32).to_le_bytes());
    for (entry, meth_id, off, stored_total, block_size, spans) in index_records {
        push_fstr(&mut index, entry.path);
        index.extend_from_slice(&(off as i64).to_le_bytes());
        index.extend_from_slice(&(stored_total as i64).to_le_bytes());
        index.extend_from_slice(&(entry.data.len() as i64).to_le_bytes());
        index.extend_from_slice(&meth_id.to_le_bytes());
        index.extend_from_slice(&[0u8; 20]);
        if meth_id != 0 {
            index.extend_from_slice(&(spans.len() as i32).to_le_bytes());
            for (s, t) in spans {
                index.extend_from_slice(&(s as i64).to_le_bytes());
                index.extend_from_slice(&(t as i64).to_le_bytes());
            }
        }
        index.push(u8::from(entry.encrypted));
        index.extend_from_slice(&block_size.to_le_bytes());
    }

    let ioff = out.len() as u64;
    let isz = index.len() as u64;
    if encrypted_index {
        let enc = aes256_ecb_encrypt_padded(key.unwrap(), &index);
        out.extend_from_slice(&enc);
    } else {
        out.extend_from_slice(&index);
    }

    push_extended_footer(&mut out, 8, encrypted_index, ioff, isz, &slots);
    Ok(out)
}

/// Builds a synthetic Unreal Engine `.pak` v11 (`0xdd` footer + encoded entries + full directory index + optional deleted tombstones).
pub fn build_uepak_v11(
    mount_point: &str,
    entries: &[UePakBuildEntry<'_>],
    deleted_paths: &[&str],
    encrypted_index: bool,
    key: Option<&[u8; AES256_KEY_SIZE]>,
) -> Result<Vec<u8>, ArchiveError> {
    if encrypted_index && key.is_none() {
        return Err(ArchiveError::CorruptData {
            format: PAK_FORMAT,
            detail: "encrypted v11 index requires a 32-byte AES-256 key".to_string(),
        });
    }
    let aes_key = key.map(Aes256Key::new);
    let mut slots: [String; 5] = Default::default();
    let mut out = Vec::new();
    let mut encoded_entries = Vec::new();
    let mut dir_map: BTreeMap<String, Vec<(String, i32)>> = BTreeMap::new();

    for entry in entries {
        let meth_id = assign_method_slot(entry.compression, &mut slots)?;
        let entry_off = out.len() as u64;
        let encoded = encode_entry_blocks(entry, aes_key.as_ref())?;
        let payloads = encoded.payloads;
        let unpadded_sizes = encoded.unpadded_sizes;
        let stored_total = encoded.stored_total;
        let block_size = encoded.block_size;
        let compressed = meth_id != 0;
        let nblk_inline = if compressed { payloads.len() } else { 0 };
        let head = 53u64
            + if compressed {
                4 + 16 * (nblk_inline as u64)
            } else {
                0
            };

        // Write inline FPakEntry + payloads.
        out.extend_from_slice(&0i64.to_le_bytes());
        out.extend_from_slice(&(stored_total as i64).to_le_bytes());
        out.extend_from_slice(&(entry.data.len() as i64).to_le_bytes());
        out.extend_from_slice(&meth_id.to_le_bytes());
        out.extend_from_slice(&[0u8; 20]);
        if compressed {
            out.extend_from_slice(&(nblk_inline as i32).to_le_bytes());
            let mut cur = head;
            for (i, payload) in payloads.iter().enumerate() {
                let s = cur;
                let t = s + unpadded_sizes[i];
                out.extend_from_slice(&(s as i64).to_le_bytes());
                out.extend_from_slice(&(t as i64).to_le_bytes());
                cur += payload.len() as u64;
            }
        }
        out.push(u8::from(entry.encrypted));
        out.extend_from_slice(&block_size.to_le_bytes());
        for payload in &payloads {
            out.extend_from_slice(payload);
        }

        // Encode into encoded_entries.
        let at = encoded_entries.len() as i32;
        let nblk_enc = payloads.len();
        let bsz_bits = if (block_size & 0x7FF) == 0 && (block_size >> 11) < 0x3F {
            block_size >> 11
        } else {
            0x3F
        };
        let off_32 = entry_off <= u32::MAX as u64;
        let raw_32 = (entry.data.len() as u64) <= u32::MAX as u64;
        let stored_32 = stored_total <= u32::MAX as u64;
        let bits: u32 = bsz_bits
            | (((nblk_enc as u32) & 0xFFFF) << 6)
            | (u32::from(entry.encrypted) << 22)
            | (((meth_id as u32) & 0x3F) << 23)
            | (u32::from(stored_32) << 29)
            | (u32::from(raw_32) << 30)
            | (u32::from(off_32) << 31);
        encoded_entries.extend_from_slice(&bits.to_le_bytes());
        if bsz_bits == 0x3F {
            encoded_entries.extend_from_slice(&block_size.to_le_bytes());
        }
        if off_32 {
            encoded_entries.extend_from_slice(&(entry_off as u32).to_le_bytes());
        } else {
            encoded_entries.extend_from_slice(&entry_off.to_le_bytes());
        }
        if raw_32 {
            encoded_entries.extend_from_slice(&(entry.data.len() as u32).to_le_bytes());
        } else {
            encoded_entries.extend_from_slice(&(entry.data.len() as u64).to_le_bytes());
        }
        if compressed {
            if stored_32 {
                encoded_entries.extend_from_slice(&(stored_total as u32).to_le_bytes());
            } else {
                encoded_entries.extend_from_slice(&stored_total.to_le_bytes());
            }
        }
        if nblk_enc != 1 || entry.encrypted {
            for sz in unpadded_sizes {
                encoded_entries.extend_from_slice(&(sz as u32).to_le_bytes());
            }
        }

        let clean = entry.path.trim_start_matches('/');
        let (dir_name, file_name) = match clean.rfind('/') {
            Some(pos) => (format!("/{}", &clean[..=pos]), clean[pos + 1..].to_string()),
            None => ("/".to_string(), clean.to_string()),
        };
        dir_map.entry(dir_name).or_default().push((file_name, at));
    }

    for del in deleted_paths {
        let clean = del.trim_start_matches('/');
        let (dir_name, file_name) = match clean.rfind('/') {
            Some(pos) => (format!("/{}", &clean[..=pos]), clean[pos + 1..].to_string()),
            None => ("/".to_string(), clean.to_string()),
        };
        dir_map
            .entry(dir_name)
            .or_default()
            .push((file_name, UE_PAK_DELETED_LOCATION));
    }

    let mut dir_index = Vec::new();
    dir_index.extend_from_slice(&(dir_map.len() as i32).to_le_bytes());
    for (dir_name, files) in &dir_map {
        push_fstr(&mut dir_index, dir_name);
        dir_index.extend_from_slice(&(files.len() as i32).to_le_bytes());
        for (file_name, at) in files {
            push_fstr(&mut dir_index, file_name);
            dir_index.extend_from_slice(&at.to_le_bytes());
        }
    }

    let doff = out.len() as u64;
    let dsz = dir_index.len() as u64;
    if encrypted_index {
        let enc = aes256_ecb_encrypt_padded(key.unwrap(), &dir_index);
        out.extend_from_slice(&enc);
    } else {
        out.extend_from_slice(&dir_index);
    }

    let mut index = Vec::new();
    push_fstr(&mut index, mount_point);
    index.extend_from_slice(&((entries.len() + deleted_paths.len()) as i32).to_le_bytes());
    index.extend_from_slice(&0u64.to_le_bytes()); // path_hash_seed
    index.extend_from_slice(&0i32.to_le_bytes()); // has_path_hash_index
    index.extend_from_slice(&1i32.to_le_bytes()); // has_full_dir_index
    index.extend_from_slice(&doff.to_le_bytes());
    index.extend_from_slice(&dsz.to_le_bytes());
    index.extend_from_slice(&[0u8; 20]); // dir SHA-1
    index.extend_from_slice(&(encoded_entries.len() as i32).to_le_bytes());
    index.extend_from_slice(&encoded_entries);
    index.extend_from_slice(&0i32.to_le_bytes()); // unencoded entries count

    let ioff = out.len() as u64;
    let isz = index.len() as u64;
    if encrypted_index {
        let enc = aes256_ecb_encrypt_padded(key.unwrap(), &index);
        out.extend_from_slice(&enc);
    } else {
        out.extend_from_slice(&index);
    }

    push_extended_footer(&mut out, 11, encrypted_index, ioff, isz, &slots);
    Ok(out)
}

/// Payload representation for a shader inside `build_shader_code_archive_v2`.
#[derive(Debug, Clone, Copy)]
pub enum ShaderArchiveV2Payload<'a> {
    Stored(&'a [u8]),
    Lz4(&'a [u8]),
    RawCompressed { compressed: &'a [u8], raw_size: u32 },
}

/// Shader entry descriptor for `build_shader_code_archive_v2`.
#[derive(Debug, Clone, Copy)]
pub struct ShaderArchiveV2BuildShader<'a> {
    pub hash: [u8; 20],
    pub payload: ShaderArchiveV2Payload<'a>,
    pub frequency: u8,
}

/// Shader map descriptor for `build_shader_code_archive_v2`.
#[derive(Debug, Clone)]
pub struct ShaderArchiveV2BuildMap {
    pub hash: [u8; 20],
    pub shader_indices: Vec<u32>,
}

/// Builds a synthetic Unreal Engine `.ushaderbytecode` version 2 archive.
pub fn build_shader_code_archive_v2(
    maps: &[ShaderArchiveV2BuildMap],
    shaders: &[ShaderArchiveV2BuildShader<'_>],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&SHADER_ARCHIVE_V2_VERSION.to_le_bytes());

    out.extend_from_slice(&(maps.len() as u32).to_le_bytes());
    for m in maps {
        out.extend_from_slice(&m.hash);
    }

    out.extend_from_slice(&(shaders.len() as u32).to_le_bytes());
    for s in shaders {
        out.extend_from_slice(&s.hash);
    }

    out.extend_from_slice(&(maps.len() as u32).to_le_bytes());
    let mut all_indices = Vec::new();
    for m in maps {
        let first = all_indices.len() as u32;
        let count = m.shader_indices.len() as u32;
        all_indices.extend_from_slice(&m.shader_indices);
        out.extend_from_slice(&first.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
    }

    let mut code = Vec::new();
    out.extend_from_slice(&(shaders.len() as u32).to_le_bytes());
    for s in shaders {
        let off = code.len() as u64;
        let (blob, raw_size) = match s.payload {
            ShaderArchiveV2Payload::Stored(raw) => (raw.to_vec(), raw.len() as u32),
            ShaderArchiveV2Payload::Lz4(raw) => {
                let comp = compress_lz4_block(raw);
                // Ensure compressed size differs from raw_size so v2 treats it as compressed;
                // if LZ4 didn't shrink (e.g. tiny random input), store raw instead.
                if comp.len() != raw.len() {
                    (comp, raw.len() as u32)
                } else {
                    (raw.to_vec(), raw.len() as u32)
                }
            }
            ShaderArchiveV2Payload::RawCompressed {
                compressed,
                raw_size,
            } => (compressed.to_vec(), raw_size),
        };
        let size = blob.len() as u32;
        out.extend_from_slice(&off.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&raw_size.to_le_bytes());
        out.push(s.frequency);
        code.extend_from_slice(&blob);
    }

    // 0 preload entries
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(all_indices.len() as u32).to_le_bytes());
    for idx in all_indices {
        out.extend_from_slice(&idx.to_le_bytes());
    }
    out.extend_from_slice(&code);
    out
}
