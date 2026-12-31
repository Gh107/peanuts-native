// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Streaming CRI CPK archive reader, @UTF table parser (plain and XOR-masked),
// and CRILAYLA decompressor. Format refactored from packer/cpk.py (davdxpx, igawa6).

use std::borrow::Cow;
use std::collections::HashMap;
use std::io::{Read, Seek};

use crate::bounded::{BoundedReader, stream_len};
use crate::error::ArchiveError;
use crate::scanner::{checked_sub_range, read_bounded_vec};

/// CRI CPK container magic (`"CPK "`).
pub const CPK_MAGIC: [u8; 4] = *b"CPK ";
/// CRI CPK table of contents magic (`"TOC "`).
pub const TOC_MAGIC: [u8; 4] = *b"TOC ";
/// CRI `@UTF` table magic.
pub const UTF_MAGIC: [u8; 4] = *b"@UTF";
/// CRI CRILAYLA compression stream magic.
pub const CRILAYLA_MAGIC: [u8; 8] = *b"CRILAYLA";

/// Default upper bound for a single `@UTF` table (64 MiB).
pub const DEFAULT_MAX_UTF_TABLE_BYTES: usize = 64 * 1024 * 1024;
/// Default upper bound for CPK TOC entry count.
pub const DEFAULT_MAX_CPK_ENTRIES: usize = 1_000_000;
/// Maximum columns permitted in a single `@UTF` table.
const MAX_UTF_COLUMNS: usize = 4096;
/// What the cells of one table may copy in all: many rows can name the same large string or data.
const MAX_UTF_COPIED_BYTES: usize = 256 * 1024 * 1024;

/// Unmasks an XOR-obfuscated CRI `@UTF` table (initial key `0x655f`, step `* 0x4115 & 0xffff`).
pub fn unmask_utf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut m: u16 = 0x655f;
    for &x in bytes {
        out.push(x ^ (m & 0xff) as u8);
        m = m.wrapping_mul(0x4115);
    }
    out
}

/// Returns `raw` as-is when it already starts with `@UTF`, otherwise unmasks it.
pub fn utf_table_bytes(raw: &[u8]) -> Cow<'_, [u8]> {
    if raw.starts_with(&UTF_MAGIC) {
        Cow::Borrowed(raw)
    } else {
        Cow::Owned(unmask_utf(raw))
    }
}

/// Typed value stored in a CRI `@UTF` table cell.
#[derive(Debug, Clone, PartialEq)]
pub enum UtfValue {
    Null,
    U8(u8),
    I8(i8),
    U16(u16),
    I16(i16),
    U32(u32),
    I32(i32),
    U64(u64),
    I64(i64),
    F32(f32),
    String(String),
    Data(Vec<u8>),
}

impl UtfValue {
    /// Returns this cell as a non-negative integer when numeric.
    pub fn as_u64(&self) -> Option<u64> {
        match *self {
            Self::U8(v) => Some(u64::from(v)),
            Self::U16(v) => Some(u64::from(v)),
            Self::U32(v) => Some(u64::from(v)),
            Self::U64(v) => Some(v),
            Self::I8(v) => u64::try_from(v).ok(),
            Self::I16(v) => u64::try_from(v).ok(),
            Self::I32(v) => u64::try_from(v).ok(),
            Self::I64(v) => u64::try_from(v).ok(),
            _ => None,
        }
    }

    /// Returns this cell as a string slice when it holds `UtfValue::String`.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }
}

/// Parsed CRI `@UTF` table.
///
/// Constant and zero-storage columns are stored once in `constants` rather than
/// cloned into every row map to avoid amplification on wide or tall tables.
#[derive(Debug, Clone)]
pub struct UtfTable {
    pub name: String,
    pub constants: HashMap<String, UtfValue>,
    pub rows: Vec<HashMap<String, UtfValue>>,
}

impl UtfTable {
    /// Looks up column `key` in row `row_idx`, falling back to schema-level constants.
    pub fn get(&self, row_idx: usize, key: &str) -> Option<&UtfValue> {
        self.rows
            .get(row_idx)
            .and_then(|r| r.get(key))
            .or_else(|| self.constants.get(key))
    }
}

fn utf_value_width(typ: u8) -> Result<usize, ArchiveError> {
    match typ {
        0 | 1 => Ok(1),
        2 | 3 => Ok(2),
        4 | 5 | 8 | 0xa => Ok(4),
        6 | 7 | 0xb => Ok(8),
        _ => Err(ArchiveError::CorruptData {
            format: "CPK @UTF",
            detail: format!("unknown column type {typ:#x}"),
        }),
    }
}

fn read_be_u16(d: &[u8], off: usize) -> Result<u16, ArchiveError> {
    let b = d.get(off..off + 2).ok_or(ArchiveError::OutOfBounds {
        format: "CPK @UTF",
        detail: format!("u16 at {off:#x} exceeds table length {:#x}", d.len()),
    })?;
    Ok(u16::from_be_bytes([b[0], b[1]]))
}

fn read_be_u32(d: &[u8], off: usize) -> Result<u32, ArchiveError> {
    let b = d.get(off..off + 4).ok_or(ArchiveError::OutOfBounds {
        format: "CPK @UTF",
        detail: format!("u32 at {off:#x} exceeds table length {:#x}", d.len()),
    })?;
    Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_be_u64(d: &[u8], off: usize) -> Result<u64, ArchiveError> {
    let b = d.get(off..off + 8).ok_or(ArchiveError::OutOfBounds {
        format: "CPK @UTF",
        detail: format!("u64 at {off:#x} exceeds table length {:#x}", d.len()),
    })?;
    Ok(u64::from_be_bytes(b.try_into().unwrap()))
}

fn read_utf_cstr(d: &[u8], strings_abs: usize, rel: u32) -> Result<String, ArchiveError> {
    let start = strings_abs
        .checked_add(rel as usize)
        .ok_or_else(|| ArchiveError::IntegerOverflow {
            format: "CPK @UTF",
            detail: "string offset overflow".to_string(),
        })?;
    let tail = d.get(start..).ok_or_else(|| ArchiveError::OutOfBounds {
        format: "CPK @UTF",
        detail: format!("string offset {start:#x} outside table length {:#x}", d.len()),
    })?;
    let nul = tail.iter().position(|&b| b == 0).ok_or_else(|| ArchiveError::CorruptData {
        format: "CPK @UTF",
        detail: format!("unterminated string at {start:#x}"),
    })?;
    Ok(String::from_utf8_lossy(&tail[..nul]).into_owned())
}

fn read_utf_value(
    d: &[u8],
    typ: u8,
    p: usize,
    strings_abs: usize,
    data_abs: usize,
) -> Result<(UtfValue, usize), ArchiveError> {
    match typ {
        0 => {
            let v = *d.get(p).ok_or_else(|| ArchiveError::OutOfBounds {
                format: "CPK @UTF",
                detail: format!("u8 at {p:#x} outside table"),
            })?;
            Ok((UtfValue::U8(v), 1))
        }
        1 => {
            let v = *d.get(p).ok_or_else(|| ArchiveError::OutOfBounds {
                format: "CPK @UTF",
                detail: format!("i8 at {p:#x} outside table"),
            })?;
            Ok((UtfValue::I8(v as i8), 1))
        }
        2 => Ok((UtfValue::U16(read_be_u16(d, p)?), 2)),
        3 => Ok((UtfValue::I16(read_be_u16(d, p)? as i16), 2)),
        4 => Ok((UtfValue::U32(read_be_u32(d, p)?), 4)),
        5 => Ok((UtfValue::I32(read_be_u32(d, p)? as i32), 4)),
        6 => Ok((UtfValue::U64(read_be_u64(d, p)?), 8)),
        7 => Ok((UtfValue::I64(read_be_u64(d, p)? as i64), 8)),
        8 => Ok((UtfValue::F32(f32::from_bits(read_be_u32(d, p)?)), 4)),
        0xa => {
            let rel = read_be_u32(d, p)?;
            Ok((UtfValue::String(read_utf_cstr(d, strings_abs, rel)?), 4))
        }
        0xb => {
            let rel = read_be_u32(d, p)? as usize;
            let len_off = p.checked_add(4).ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "CPK @UTF",
                detail: "data length offset overflow".to_string(),
            })?;
            let len = read_be_u32(d, len_off)? as usize;
            let start = data_abs
                .checked_add(rel)
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: "CPK @UTF",
                    detail: "data offset overflow".to_string(),
                })?;
            let end = start
                .checked_add(len)
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: "CPK @UTF",
                    detail: "data end overflow".to_string(),
                })?;
            let slice = d.get(start..end).ok_or_else(|| ArchiveError::OutOfBounds {
                format: "CPK @UTF",
                detail: format!("data blob {start:#x}..{end:#x} exceeds table length {:#x}", d.len()),
            })?;
            Ok((UtfValue::Data(slice.to_vec()), 8))
        }
        _ => Err(ArchiveError::CorruptData {
            format: "CPK @UTF",
            detail: format!("unknown column type {typ:#x}"),
        }),
    }
}

/// Parses a plain CRI `@UTF` table with strict bounds checks on offsets, columns, and rows.
pub fn parse_utf(d: &[u8], max_rows: usize) -> Result<UtfTable, ArchiveError> {
    if d.len() < 0x20 {
        return Err(ArchiveError::TruncatedHeader {
            format: "CPK @UTF",
            expected: 0x20,
            actual: d.len(),
        });
    }
    if d[..4] != UTF_MAGIC {
        let mut found = [0u8; 4];
        found.copy_from_slice(&d[..4]);
        return Err(ArchiveError::InvalidMagic {
            format: "CPK @UTF",
            found,
        });
    }
    let table_len = read_be_u32(d, 4)? as usize;
    let table_end = 8usize
        .checked_add(table_len)
        .ok_or_else(|| ArchiveError::IntegerOverflow {
            format: "CPK @UTF",
            detail: "table length overflow".to_string(),
        })?;
    if table_end > d.len() || table_end < 0x20 {
        return Err(ArchiveError::OutOfBounds {
            format: "CPK @UTF",
            detail: format!("table end {table_end:#x} outside buffer length {:#x}", d.len()),
        });
    }
    let t = &d[..table_end];
    let b = 8usize;
    let rows_off = read_be_u16(t, b + 2)? as usize;
    let strings_off = read_be_u32(t, b + 4)? as usize;
    let data_off = read_be_u32(t, b + 8)? as usize;
    let table_name_off = read_be_u32(t, b + 12)?;
    let col_count = read_be_u16(t, b + 16)? as usize;
    let row_width = read_be_u16(t, b + 18)? as usize;
    let row_count = read_be_u32(t, b + 20)? as usize;

    if col_count > MAX_UTF_COLUMNS {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "CPK @UTF",
            claimed: col_count as u64,
            limit: MAX_UTF_COLUMNS as u64,
        });
    }
    if row_count > max_rows {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "CPK @UTF",
            claimed: row_count as u64,
            limit: max_rows as u64,
        });
    }

    let rows_abs = b.checked_add(rows_off).ok_or_else(|| ArchiveError::IntegerOverflow {
        format: "CPK @UTF",
        detail: "rows offset overflow".to_string(),
    })?;
    let strings_abs = b
        .checked_add(strings_off)
        .ok_or_else(|| ArchiveError::IntegerOverflow {
            format: "CPK @UTF",
            detail: "strings offset overflow".to_string(),
        })?;
    let data_abs = b.checked_add(data_off).ok_or_else(|| ArchiveError::IntegerOverflow {
        format: "CPK @UTF",
        detail: "data offset overflow".to_string(),
    })?;
    if rows_abs > t.len() || strings_abs > t.len() || data_abs > t.len() {
        return Err(ArchiveError::OutOfBounds {
            format: "CPK @UTF",
            detail: "table section offset exceeds table length".to_string(),
        });
    }
    let rows_bytes = row_count
        .checked_mul(row_width)
        .ok_or_else(|| ArchiveError::IntegerOverflow {
            format: "CPK @UTF",
            detail: "rows byte length overflow".to_string(),
        })?;
    if rows_abs.checked_add(rows_bytes).is_none_or(|e| e > t.len()) {
        return Err(ArchiveError::OutOfBounds {
            format: "CPK @UTF",
            detail: "row array exceeds table length".to_string(),
        });
    }

    if row_width == 0 && row_count > 1 {
        return Err(ArchiveError::CorruptData {
            format: "CPK @UTF",
            detail: format!("zero row width with {row_count} rows"),
        });
    }

    let table_name = read_utf_cstr(t, strings_abs, table_name_off)?;
    let mut constants: HashMap<String, UtfValue> = HashMap::new();
    let mut per_row_cols: Vec<(String, u8, usize)> = Vec::new();
    let mut p = 0x20usize;
    for _ in 0..col_count {
        if p + 5 > t.len() {
            return Err(ArchiveError::OutOfBounds {
                format: "CPK @UTF",
                detail: "column definition truncated".to_string(),
            });
        }
        let flag = t[p];
        let name_off = read_be_u32(t, p + 1)?;
        p += 5;
        let name = read_utf_cstr(t, strings_abs, name_off)?;
        let storage = flag & 0xf0;
        let typ = flag & 0x0f;
        match storage {
            0x30 => {
                let (v, n) = read_utf_value(t, typ, p, strings_abs, data_abs)?;
                p += n;
                constants.insert(name, v);
            }
            0x50 => {
                let width = utf_value_width(typ)?;
                per_row_cols.push((name, typ, width));
            }
            _ => {
                constants.insert(name, UtfValue::Null);
            }
        }
    }

    if !per_row_cols.is_empty() && row_count > 0 && row_width == 0 {
        return Err(ArchiveError::CorruptData {
            format: "CPK @UTF",
            detail: "per-row columns declared with zero row width".to_string(),
        });
    }

    let mut rows = Vec::new();
    rows.try_reserve_exact(row_count)
        .map_err(|_| ArchiveError::SizeLimitExceeded {
            format: "CPK @UTF",
            claimed: row_count as u64,
            limit: max_rows as u64,
        })?;
    let mut copied = 0usize;
    for i in 0..row_count {
        let row_start = rows_abs + i * row_width;
        let row_end = row_start + row_width;
        let mut rp = row_start;
        let mut row = HashMap::new();
        row.try_reserve(per_row_cols.len())
            .map_err(|_| ArchiveError::SizeLimitExceeded {
                format: "CPK @UTF",
                claimed: row_count.saturating_mul(per_row_cols.len()) as u64,
                limit: max_rows as u64,
            })?;
        for (name, typ, width) in &per_row_cols {
            if rp.checked_add(*width).is_none_or(|e| e > row_end) {
                return Err(ArchiveError::OutOfBounds {
                    format: "CPK @UTF",
                    detail: format!("row {i} column '{name}' exceeds row width {row_width}"),
                });
            }
            let (val, n) = read_utf_value(t, *typ, rp, strings_abs, data_abs)?;
            rp += n;
            copied = copied.saturating_add(match &val {
                UtfValue::String(s) => s.len(),
                UtfValue::Data(d) => d.len(),
                _ => 0,
            });
            if copied > MAX_UTF_COPIED_BYTES {
                return Err(ArchiveError::SizeLimitExceeded {
                    format: "CPK @UTF",
                    claimed: copied as u64,
                    limit: MAX_UTF_COPIED_BYTES as u64,
                });
            }
            row.insert(name.clone(), val);
        }
        rows.push(row);
    }

    Ok(UtfTable {
        name: table_name,
        constants,
        rows,
    })
}

/// Entry descriptor parsed from a CRI CPK `TOC ` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpkEntry {
    pub path: String,
    pub offset: u64,
    pub stored_size: u64,
    pub extract_size: u64,
}

/// Streaming reader over a CRI CPK archive (TOC-indexed).
pub struct CpkReader<R> {
    inner: R,
    archive_len: u64,
    entries: Vec<CpkEntry>,
}

impl<R: Read + Seek> CpkReader<R> {
    /// Opens a CPK archive using default table/entry limits.
    pub fn open(reader: R) -> Result<Self, ArchiveError> {
        Self::open_with_limits(reader, DEFAULT_MAX_UTF_TABLE_BYTES, DEFAULT_MAX_CPK_ENTRIES)
    }

    /// Opens a CPK archive with explicit `@UTF` table byte limit and max entry count.
    pub fn open_with_limits(
        mut reader: R,
        max_table_bytes: usize,
        max_entries: usize,
    ) -> Result<Self, ArchiveError> {
        let archive_len = stream_len(&mut reader)?;
        if archive_len < 0x10 {
            return Err(ArchiveError::TruncatedHeader {
                format: "CPK",
                expected: 0x10,
                actual: archive_len as usize,
            });
        }
        let head = read_bounded_vec(&mut reader, "CPK", 0, 0x10, 0x10)?;
        if head[..4] != CPK_MAGIC {
            return Err(ArchiveError::InvalidMagic {
                format: "CPK",
                found: [head[0], head[1], head[2], head[3]],
            });
        }
        let header_utf_len = u32::from_le_bytes(head[8..12].try_into().unwrap()) as u64;
        if header_utf_len > max_table_bytes as u64 {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "CPK",
                claimed: header_utf_len,
                limit: max_table_bytes as u64,
            });
        }
        checked_sub_range("CPK", archive_len, 0x10, header_utf_len)?;
        let header_raw = read_bounded_vec(&mut reader, "CPK", 0x10, header_utf_len, max_table_bytes)?;
        let header_utf = utf_table_bytes(&header_raw);
        let header = parse_utf(&header_utf, 16)?;
        if header.rows.is_empty() {
            return Err(ArchiveError::CorruptData {
                format: "CPK",
                detail: "header @UTF table has no rows".to_string(),
            });
        }
        let toc_off = header
            .get(0, "TocOffset")
            .and_then(UtfValue::as_u64)
            .filter(|&v| v != 0)
            .ok_or_else(|| ArchiveError::CorruptData {
                format: "CPK",
                detail: "no TOC (ITOC-only CPK is not supported)".to_string(),
            })?;
        let content_off = header
            .get(0, "ContentOffset")
            .and_then(UtfValue::as_u64)
            .filter(|&v| v != 0);

        checked_sub_range("CPK TOC", archive_len, toc_off, 0x10)?;
        let toc_head = read_bounded_vec(&mut reader, "CPK TOC", toc_off, 0x10, 0x10)?;
        if toc_head[..4] != TOC_MAGIC {
            return Err(ArchiveError::InvalidMagic {
                format: "CPK TOC",
                found: [toc_head[0], toc_head[1], toc_head[2], toc_head[3]],
            });
        }
        let toc_len = u32::from_le_bytes(toc_head[8..12].try_into().unwrap()) as u64;
        if toc_len > max_table_bytes as u64 {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "CPK TOC",
                claimed: toc_len,
                limit: max_table_bytes as u64,
            });
        }
        let toc_utf_off = toc_off
            .checked_add(0x10)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "CPK TOC",
                detail: "TOC offset overflow".to_string(),
            })?;
        checked_sub_range("CPK TOC", archive_len, toc_utf_off, toc_len)?;
        let toc_raw = read_bounded_vec(&mut reader, "CPK TOC", toc_utf_off, toc_len, max_table_bytes)?;
        let toc_utf = utf_table_bytes(&toc_raw);
        let toc = parse_utf(&toc_utf, max_entries)?;

        let base = content_off.map_or(toc_off, |c| c.min(toc_off));
        let mut entries = Vec::with_capacity(toc.rows.len());
        for i in 0..toc.rows.len() {
            let file_name = toc
                .get(i, "FileName")
                .and_then(UtfValue::as_str)
                .ok_or_else(|| ArchiveError::CorruptData {
                    format: "CPK TOC",
                    detail: format!("row {i} missing FileName"),
                })?;
            let dir_name = toc.get(i, "DirName").and_then(UtfValue::as_str).unwrap_or("");
            let path = if dir_name.is_empty() {
                file_name.to_string()
            } else {
                format!("{dir_name}/{file_name}")
            };
            let rel_off = toc
                .get(i, "FileOffset")
                .and_then(UtfValue::as_u64)
                .ok_or_else(|| ArchiveError::CorruptData {
                    format: "CPK TOC",
                    detail: format!("row {i} ({path}) missing FileOffset"),
                })?;
            let stored_size = toc
                .get(i, "FileSize")
                .and_then(UtfValue::as_u64)
                .ok_or_else(|| ArchiveError::CorruptData {
                    format: "CPK TOC",
                    detail: format!("row {i} ({path}) missing FileSize"),
                })?;
            let extract_size = toc
                .get(i, "ExtractSize")
                .and_then(UtfValue::as_u64)
                .unwrap_or(stored_size);
            let offset = base
                .checked_add(rel_off)
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: "CPK TOC",
                    detail: format!("row {i} ({path}) offset overflow"),
                })?;
            checked_sub_range("CPK", archive_len, offset, stored_size)?;
            entries.push(CpkEntry {
                path,
                offset,
                stored_size,
                extract_size,
            });
        }

        Ok(Self {
            inner: reader,
            archive_len,
            entries,
        })
    }

    /// Total archive length in bytes.
    pub fn archive_len(&self) -> u64 {
        self.archive_len
    }

    /// All TOC entries in archive order.
    pub fn entries(&self) -> &[CpkEntry] {
        &self.entries
    }

    /// Opens a bounded `Read + Seek` window over the raw stored bytes of `entry`.
    pub fn open_entry_raw(&mut self, entry: &CpkEntry) -> Result<BoundedReader<&mut R>, ArchiveError> {
        checked_sub_range("CPK", self.archive_len, entry.offset, entry.stored_size)?;
        BoundedReader::new(&mut self.inner, entry.offset, entry.stored_size)
    }

    /// Reads and decodes (when CRILAYLA-compressed) `entry`, enforcing `max_bytes`.
    pub fn read_entry(
        &mut self,
        entry: &CpkEntry,
        max_bytes: usize,
    ) -> Result<Vec<u8>, ArchiveError> {
        if entry.stored_size > max_bytes as u64 {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "CPK",
                claimed: entry.stored_size,
                limit: max_bytes as u64,
            });
        }
        if entry.extract_size > max_bytes as u64 {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "CPK",
                claimed: entry.extract_size,
                limit: max_bytes as u64,
            });
        }
        let raw = read_bounded_vec(
            &mut self.inner,
            "CPK",
            entry.offset,
            entry.stored_size,
            max_bytes,
        )?;
        let decoded = if entry.stored_size != entry.extract_size || raw.starts_with(&CRILAYLA_MAGIC) {
            crilayla_decompress(&raw, max_bytes)?
        } else {
            raw
        };
        if decoded.len() as u64 != entry.extract_size {
            return Err(ArchiveError::UnexpectedEof {
                format: "CPK",
                expected: entry.extract_size,
                decoded: decoded.len() as u64,
            });
        }
        Ok(decoded)
    }

    /// Consumes the reader and returns the underlying stream.
    pub fn into_inner(self) -> R {
        self.inner
    }
}

/// Bit reader walking backwards from the end of a CRILAYLA stream, MSB first.
struct RevBitReader<'a> {
    bytes: &'a [u8],
    next_idx: usize,
    buf: u64,
    bits: u32,
}

impl<'a> RevBitReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            next_idx: bytes.len(),
            buf: 0,
            bits: 0,
        }
    }

    #[inline]
    fn read_bits(&mut self, count: u32) -> Result<u32, ArchiveError> {
        while self.bits < count {
            if self.next_idx == 0 {
                return Err(ArchiveError::CorruptData {
                    format: "CRILAYLA",
                    detail: "bitstream ended before output was filled".to_string(),
                });
            }
            self.next_idx -= 1;
            self.buf = (self.buf << 8) | u64::from(self.bytes[self.next_idx]);
            self.bits += 8;
        }
        self.bits -= count;
        let mask = (1u64 << count) - 1;
        let val = ((self.buf >> self.bits) & mask) as u32;
        if self.bits == 0 {
            self.buf = 0;
        } else {
            self.buf &= (1u64 << self.bits) - 1;
        }
        Ok(val)
    }
}

/// Decompresses a CRI CRILAYLA stream with strict bounds and `max_bytes` checks.
pub fn crilayla_decompress(src: &[u8], max_bytes: usize) -> Result<Vec<u8>, ArchiveError> {
    if src.len() < 0x10 || src[..8] != CRILAYLA_MAGIC {
        return Err(ArchiveError::CorruptData {
            format: "CRILAYLA",
            detail: "missing CRILAYLA header".to_string(),
        });
    }
    let usz = u32::from_le_bytes(src[8..12].try_into().unwrap()) as usize;
    let csz = u32::from_le_bytes(src[12..16].try_into().unwrap()) as usize;
    let total = usz
        .checked_add(0x100)
        .ok_or_else(|| ArchiveError::IntegerOverflow {
            format: "CRILAYLA",
            detail: "decoded length overflow".to_string(),
        })?;
    if total > max_bytes {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "CRILAYLA",
            claimed: total as u64,
            limit: max_bytes as u64,
        });
    }
    let tail_off = 0x10usize
        .checked_add(csz)
        .ok_or_else(|| ArchiveError::IntegerOverflow {
            format: "CRILAYLA",
            detail: "compressed stream length overflow".to_string(),
        })?;
    let need = tail_off
        .checked_add(0x100)
        .ok_or_else(|| ArchiveError::IntegerOverflow {
            format: "CRILAYLA",
            detail: "CRILAYLA total input length overflow".to_string(),
        })?;
    if need > src.len() {
        return Err(ArchiveError::TruncatedHeader {
            format: "CRILAYLA",
            expected: need,
            actual: src.len(),
        });
    }

    let mut out = Vec::new();
    out.try_reserve_exact(total)
        .map_err(|_| ArchiveError::SizeLimitExceeded {
            format: "CRILAYLA",
            claimed: total as u64,
            limit: max_bytes as u64,
        })?;
    out.resize(total, 0);
    out[..0x100].copy_from_slice(&src[tail_off..tail_off + 0x100]);

    let mut bits = RevBitReader::new(&src[0x10..tail_off]);
    let mut w = total - 1;
    let mut rem = usz;
    while rem > 0 {
        let flag = bits.read_bits(1)?;
        if flag == 1 {
            let back = bits.read_bits(13)? as usize + 3;
            let mut v = bits.read_bits(2)?;
            let mut ln = 3usize + v as usize;
            if v == 3 {
                v = bits.read_bits(3)?;
                ln += v as usize;
                if v == 7 {
                    v = bits.read_bits(5)?;
                    ln += v as usize;
                    if v == 31 {
                        loop {
                            v = bits.read_bits(8)?;
                            ln = ln.checked_add(v as usize).ok_or_else(|| {
                                ArchiveError::IntegerOverflow {
                                    format: "CRILAYLA",
                                    detail: "back-reference length overflow".to_string(),
                                }
                            })?;
                            if v != 255 {
                                break;
                            }
                        }
                    }
                }
            }
            if ln > rem {
                return Err(ArchiveError::CorruptData {
                    format: "CRILAYLA",
                    detail: format!("back-reference length {ln} exceeds remaining output {rem}"),
                });
            }
            if w.checked_add(back).is_none_or(|ref_pos| ref_pos >= total) {
                return Err(ArchiveError::CorruptData {
                    format: "CRILAYLA",
                    detail: format!(
                        "back-reference distance {back} at write position {w} exceeds buffer length {total}"
                    ),
                });
            }
            for _ in 0..ln {
                out[w] = out[w + back];
                w -= 1;
            }
            rem -= ln;
        } else {
            out[w] = bits.read_bits(8)? as u8;
            w -= 1;
            rem -= 1;
        }
    }
    Ok(out)
}

/// Bit writer emitting CRILAYLA streams backwards (reversed at finalization), for test fixtures.
struct RevBitWriter {
    out: Vec<u8>,
    cur: u8,
    bits: u32,
}

impl RevBitWriter {
    fn new() -> Self {
        Self {
            out: Vec::new(),
            cur: 0,
            bits: 0,
        }
    }

    fn write_bits(&mut self, val: u32, count: u32) {
        for shift in (0..count).rev() {
            let bit = ((val >> shift) & 1) as u8;
            self.cur = (self.cur << 1) | bit;
            self.bits += 1;
            if self.bits == 8 {
                self.out.push(self.cur);
                self.cur = 0;
                self.bits = 0;
            }
        }
    }

    fn finish_reversed(mut self) -> Vec<u8> {
        if self.bits > 0 {
            self.cur <<= 8 - self.bits;
            self.out.push(self.cur);
        }
        self.out.reverse();
        self.out
    }
}

/// Encodes `payload` (at least `0x100` bytes) into a valid CRILAYLA stream using greedy
/// back-references and literals. Intended for deterministic test fixtures.
pub fn crilayla_compress(payload: &[u8]) -> Result<Vec<u8>, ArchiveError> {
    if payload.len() < 0x100 {
        return Err(ArchiveError::CorruptData {
            format: "CRILAYLA",
            detail: "payload must be at least 0x100 bytes".to_string(),
        });
    }
    let usz = payload.len() - 0x100;
    let mut bw = RevBitWriter::new();
    let mut w = payload.len() - 1;
    let mut rem = usz;
    while rem > 0 {
        // Simple greedy match searching up to 8194 bytes ahead (distance 3..=8194).
        let max_back = (payload.len() - 1 - w).min(8194);
        let mut best_back = 0usize;
        let mut best_len = 0usize;
        if max_back >= 3 && rem >= 3 {
            let max_len = rem.min(256);
            for back in 3..=max_back {
                let mut ln = 0usize;
                while ln < max_len && payload[w - ln] == payload[w + back - ln] {
                    ln += 1;
                }
                if ln > best_len && ln >= 3 {
                    best_len = ln;
                    best_back = back;
                    if ln == max_len {
                        break;
                    }
                }
            }
        }
        if best_len >= 3 {
            bw.write_bits(1, 1);
            bw.write_bits((best_back - 3) as u32, 13);
            let mut left = best_len - 3;
            let v2 = left.min(3);
            bw.write_bits(v2 as u32, 2);
            if v2 == 3 {
                left -= 3;
                let v3 = left.min(7);
                bw.write_bits(v3 as u32, 3);
                if v3 == 7 {
                    left -= 7;
                    let v5 = left.min(31);
                    bw.write_bits(v5 as u32, 5);
                    if v5 == 31 {
                        left -= 31;
                        loop {
                            let v8 = left.min(255);
                            bw.write_bits(v8 as u32, 8);
                            if v8 != 255 {
                                break;
                            }
                            left -= 255;
                        }
                    }
                }
            }
            w -= best_len;
            rem -= best_len;
        } else {
            bw.write_bits(0, 1);
            bw.write_bits(u32::from(payload[w]), 8);
            w -= 1;
            rem -= 1;
        }
    }
    let comp = bw.finish_reversed();
    let mut out = Vec::with_capacity(0x10 + comp.len() + 0x100);
    out.extend_from_slice(&CRILAYLA_MAGIC);
    out.extend_from_slice(&(usz as u32).to_le_bytes());
    out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
    out.extend_from_slice(&comp);
    out.extend_from_slice(&payload[..0x100]);
    Ok(out)
}

/// Entry descriptor for [`build_cpk`].
pub struct CpkBuildEntry<'a> {
    pub dir: &'a str,
    pub name: &'a str,
    pub data: &'a [u8],
    pub compress_crilayla: bool,
}

/// Encodes a synthetic CRI `@UTF` table with one or more rows of per-row typed columns.
fn encode_utf_table(name: &str, cols: &[(&str, u8)], rows: &[Vec<UtfValue>]) -> Vec<u8> {
    let mut strings = Vec::new();
    let mut add_str = |s: &str| -> u32 {
        let off = strings.len() as u32;
        strings.extend_from_slice(s.as_bytes());
        strings.push(0);
        off
    };
    let table_name_off = add_str(name);
    let col_defs: Vec<(u8, u32)> = cols.iter().map(|(n, t)| (0x50 | *t, add_str(n))).collect();

    let mut row_width = 0usize;
    for &(_, t) in cols {
        row_width += match t {
            0 | 1 => 1,
            2 | 3 => 2,
            4 | 5 | 8 | 0xa => 4,
            6 | 7 | 0xb => 8,
            _ => 0,
        };
    }

    let mut row_bytes = Vec::with_capacity(rows.len() * row_width);
    for row in rows {
        for ((_, typ), val) in cols.iter().zip(row.iter()) {
            match (typ, val) {
                (4, UtfValue::U32(v)) => row_bytes.extend_from_slice(&v.to_be_bytes()),
                (6, UtfValue::U64(v)) => row_bytes.extend_from_slice(&v.to_be_bytes()),
                (0xa, UtfValue::String(s)) => {
                    let off = add_str(s);
                    row_bytes.extend_from_slice(&off.to_be_bytes());
                }
                _ => panic!("unsupported synthetic @UTF column/value"),
            }
        }
    }

    let rows_off = 0x18 + col_defs.len() * 5;
    let strings_off = rows_off + row_bytes.len();
    let data_off = strings_off + strings.len();
    let table_len = data_off;

    let mut out = Vec::with_capacity(8 + table_len);
    out.extend_from_slice(&UTF_MAGIC);
    out.extend_from_slice(&(table_len as u32).to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes()); // version
    out.extend_from_slice(&(rows_off as u16).to_be_bytes());
    out.extend_from_slice(&(strings_off as u32).to_be_bytes());
    out.extend_from_slice(&(data_off as u32).to_be_bytes());
    out.extend_from_slice(&table_name_off.to_be_bytes());
    out.extend_from_slice(&(cols.len() as u16).to_be_bytes());
    out.extend_from_slice(&(row_width as u16).to_be_bytes());
    out.extend_from_slice(&(rows.len() as u32).to_be_bytes());
    for (flag, noff) in col_defs {
        out.push(flag);
        out.extend_from_slice(&noff.to_be_bytes());
    }
    out.extend_from_slice(&row_bytes);
    out.extend_from_slice(&strings);
    out
}

/// Builds a synthetic CRI CPK archive (optionally with masked `@UTF` tables) for tests.
pub fn build_cpk(entries: &[CpkBuildEntry<'_>], masked: bool) -> Result<Vec<u8>, ArchiveError> {
    let mut stored_blobs = Vec::with_capacity(entries.len());
    for e in entries {
        let blob = if e.compress_crilayla {
            crilayla_compress(e.data)?
        } else {
            e.data.to_vec()
        };
        stored_blobs.push((blob, e.data.len() as u64));
    }

    let content_off = 0x200u64;
    let mut cur = content_off;
    let mut toc_rows = Vec::with_capacity(entries.len());
    let mut data_parts = Vec::with_capacity(entries.len());
    for (e, (blob, raw_len)) in entries.iter().zip(stored_blobs) {
        toc_rows.push(vec![
            UtfValue::String(e.dir.to_string()),
            UtfValue::String(e.name.to_string()),
            UtfValue::U32(blob.len() as u32),
            UtfValue::U32(raw_len as u32),
            UtfValue::U64(cur - content_off),
        ]);
        cur += blob.len() as u64;
        data_parts.push(blob);
    }

    let toc_off = cur;
    let mut toc_utf = encode_utf_table(
        "CpkTocInfo",
        &[
            ("DirName", 0xa),
            ("FileName", 0xa),
            ("FileSize", 4),
            ("ExtractSize", 4),
            ("FileOffset", 6),
        ],
        &toc_rows,
    );
    if masked {
        toc_utf = unmask_utf(&toc_utf);
    }

    let mut hdr_utf = encode_utf_table(
        "CpkHeader",
        &[("TocOffset", 6), ("ContentOffset", 6)],
        &[vec![UtfValue::U64(toc_off), UtfValue::U64(content_off)]],
    );
    if masked {
        hdr_utf = unmask_utf(&hdr_utf);
    }

    let mut out = Vec::with_capacity(toc_off as usize + 0x10 + toc_utf.len());
    out.extend_from_slice(&CPK_MAGIC);
    out.extend_from_slice(&0xffu32.to_le_bytes());
    out.extend_from_slice(&(hdr_utf.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&hdr_utf);
    if out.len() > content_off as usize {
        return Err(ArchiveError::OutOfBounds {
            format: "CPK",
            detail: "synthetic header exceeds reserved space".to_string(),
        });
    }
    out.resize(content_off as usize, 0);
    for part in data_parts {
        out.extend_from_slice(&part);
    }
    out.extend_from_slice(&TOC_MAGIC);
    out.extend_from_slice(&0xffu32.to_le_bytes());
    out.extend_from_slice(&(toc_utf.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&toc_utf);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn roundtrip_plain_and_masked_cpk_with_crilayla() {
        let mut comp_payload = vec![0x42u8; 0x380];
        for (i, b) in comp_payload.iter_mut().enumerate() {
            *b = ((i * 7) % 13) as u8;
        }
        // Append some unique non-repeating bytes to exercise literals too.
        comp_payload.extend_from_slice(&(0u8..=255u8).collect::<Vec<_>>());
        let plain_payload = b"hello world from plain cpk entry".to_vec();

        for masked in [false, true] {
            let cpk = build_cpk(
                &[
                    CpkBuildEntry {
                        dir: "data/shader",
                        name: "compressed.bin",
                        data: &comp_payload,
                        compress_crilayla: true,
                    },
                    CpkBuildEntry {
                        dir: "",
                        name: "plain.bin",
                        data: &plain_payload,
                        compress_crilayla: false,
                    },
                ],
                masked,
            )
            .unwrap();

            let mut reader = CpkReader::open(Cursor::new(&cpk)).unwrap();
            assert_eq!(reader.entries().len(), 2);
            let e0 = reader.entries()[0].clone();
            let e1 = reader.entries()[1].clone();
            assert_eq!(e0.path, "data/shader/compressed.bin");
            assert_eq!(e1.path, "plain.bin");
            assert!(e0.stored_size < e0.extract_size);
            assert_eq!(reader.read_entry(&e0, 1024 * 1024).unwrap(), comp_payload);
            assert_eq!(reader.read_entry(&e1, 1024 * 1024).unwrap(), plain_payload);
        }
    }

    #[test]
    fn rejects_oom_and_truncated_cpk() {
        let mut bad = Vec::new();
        bad.extend_from_slice(&CRILAYLA_MAGIC);
        bad.extend_from_slice(&u32::MAX.to_le_bytes());
        bad.extend_from_slice(&0u32.to_le_bytes());
        assert!(matches!(
            crilayla_decompress(&bad, 4096),
            Err(ArchiveError::IntegerOverflow { .. }) | Err(ArchiveError::SizeLimitExceeded { .. })
        ));

        let mut bomb = Vec::new();
        bomb.extend_from_slice(&CRILAYLA_MAGIC);
        bomb.extend_from_slice(&100_000u32.to_le_bytes());
        bomb.extend_from_slice(&16u32.to_le_bytes());
        bomb.resize(0x10 + 16 + 0x100, 0);
        assert!(matches!(
            crilayla_decompress(&bomb, 4096),
            Err(ArchiveError::SizeLimitExceeded { .. })
        ));

        assert!(CpkReader::open(Cursor::new(b"CPK ")).is_err());
        assert!(CpkReader::open(Cursor::new(b"NOT_CPK_DATA_1234567890")).is_err());
    }

    #[test]
    fn rejects_utf_row_width_zero_amplification_and_preserves_constants() {
        // Build an @UTF table with 1 constant U32 column, row_width = 0, and row_count = 1_000_000.
        let strings = b"T\0C\0";
        let rows_off = 0x18 + 5 + 4; // header + 1 col flag/name + u32 constant value
        let strings_off = rows_off;
        let data_off = strings_off + strings.len();
        let make_table = |row_count: u32| {
            let mut t = Vec::new();
            t.extend_from_slice(&UTF_MAGIC);
            t.extend_from_slice(&(data_off as u32).to_be_bytes());
            t.extend_from_slice(&1u16.to_be_bytes());
            t.extend_from_slice(&(rows_off as u16).to_be_bytes());
            t.extend_from_slice(&(strings_off as u32).to_be_bytes());
            t.extend_from_slice(&(data_off as u32).to_be_bytes());
            t.extend_from_slice(&0u32.to_be_bytes()); // table name "T"
            t.extend_from_slice(&1u16.to_be_bytes()); // 1 column
            t.extend_from_slice(&0u16.to_be_bytes()); // row_width = 0
            t.extend_from_slice(&row_count.to_be_bytes());
            t.push(0x34); // constant u32
            t.extend_from_slice(&2u32.to_be_bytes()); // column name "C"
            t.extend_from_slice(&0xdead_beefu32.to_be_bytes());
            t.extend_from_slice(strings);
            t
        };

        let bomb = make_table(1_000_000);
        assert!(matches!(
            parse_utf(&bomb, DEFAULT_MAX_CPK_ENTRIES),
            Err(ArchiveError::CorruptData { format: "CPK @UTF", .. })
        ));

        let single = make_table(1);
        let parsed = parse_utf(&single, DEFAULT_MAX_CPK_ENTRIES).unwrap();
        assert_eq!(parsed.get(0, "C"), Some(&UtfValue::U32(0xdead_beef)));
        assert!(parsed.rows[0].is_empty());
    }

    #[test]
    fn rows_that_name_the_same_cell_again_and_again_meet_a_limit() {
        // One data column: every row names the same 1 MiB.
        const CELL: usize = 1 << 20;
        let make_table = |row_count: u32| {
            let rows_off = 0x18 + 5;
            let strings_off = rows_off + row_count as usize * 8;
            let data_off = strings_off + 4;
            let mut t = UTF_MAGIC.to_vec();
            t.extend_from_slice(&((data_off + CELL) as u32).to_be_bytes());
            t.extend_from_slice(&1u16.to_be_bytes());
            t.extend_from_slice(&(rows_off as u16).to_be_bytes());
            t.extend_from_slice(&(strings_off as u32).to_be_bytes());
            t.extend_from_slice(&(data_off as u32).to_be_bytes());
            t.extend_from_slice(&0u32.to_be_bytes());
            t.extend_from_slice(&1u16.to_be_bytes());
            t.extend_from_slice(&8u16.to_be_bytes());
            t.extend_from_slice(&row_count.to_be_bytes());
            t.push(0x5b);
            t.extend_from_slice(&2u32.to_be_bytes());
            for _ in 0..row_count {
                t.extend_from_slice(&0u32.to_be_bytes());
                t.extend_from_slice(&(CELL as u32).to_be_bytes());
            }
            t.extend_from_slice(b"T\0C\0");
            t.resize(t.len() + CELL, 7);
            t
        };
        assert_eq!(parse_utf(&make_table(2), 1000).unwrap().rows.len(), 2);
        assert!(matches!(
            parse_utf(&make_table(300), 1000),
            Err(ArchiveError::SizeLimitExceeded { format: "CPK @UTF", .. })
        ));
    }
}
