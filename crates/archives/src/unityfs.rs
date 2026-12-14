// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Streaming UnityFS asset bundle & SerializedFile (format 17..=22) reader,
// Shader/TextAsset extractors, and synthetic offline test builders.
// Formats, type trees, and extraction semantics refactored from Peanuts Native's
// packer/unityfs.py and packer/shader_split.py (davdxpx, igawa6).

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::OnceLock;

use crate::bounded::{BoundedReader, read_exact_at, stream_len};
use crate::error::ArchiveError;
use crate::lzma_raw::{
    DEFAULT_MAX_DICT_SIZE, LzmaDecoder, decompress_unity_lzma, encode_lzma1_uncompressed_literals,
};

/// UnityFS magic (`"UnityFS\0"`).
pub const UNITYFS_MAGIC: [u8; 8] = *b"UnityFS\0";

/// UnityFS archive flag: block info is located at the end of the file.
pub const FLAG_BLOCKS_INFO_AT_END: u32 = 0x80;

/// UnityFS archive flag: data blocks start on a 16-byte aligned offset.
pub const FLAG_BLOCK_INFO_NEED_PADDING_AT_START: u32 = 0x200;

/// Unity class ID for `Shader`.
pub const CLASS_SHADER: i32 = 48;

/// Unity class ID for `TextAsset`.
pub const CLASS_TEXT_ASSET: i32 = 49;

/// Unity class ID for `ComputeShader`.
pub const CLASS_COMPUTE_SHADER: i32 = 72;

/// Unity class ID for `MonoBehaviour` (carries an extra 16-byte `script_id` in the type table).
const CLASS_MONO_BEHAVIOUR: i32 = 114;

/// Type-tree flag indicating 4-byte alignment after reading this node.
const TREE_FLAG_ALIGN: u32 = 0x4000;

/// Maximum header scan size for the two NUL-terminated version strings.
const MAX_HEADER_BYTES: usize = 64 * 1024;

/// Maximum recursion depth when parsing or decoding a type tree.
const MAX_TREE_DEPTH: usize = 64;

/// Maximum single allocation count for non-byte typed arrays in a SerializedFile object.
const MAX_OBJECT_ARRAY_LEN: usize = 16 * 1024 * 1024;

/// Fixed 32 KiB scratch size for skipping unused bytes in LZMA/stored blocks.
const SKIP_SCRATCH_SIZE: usize = 32 * 1024;

/// Compression kind encoded in the low 6 bits of UnityFS bundle/block flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum UnityFsCompression {
    None = 0,
    Lzma = 1,
    Lz4 = 2,
    Lz4Hc = 3,
}

impl UnityFsCompression {
    pub fn from_flags(flags: u32) -> Result<Self, ArchiveError> {
        let kind = (flags & 0x3F) as u8;
        match kind {
            0 => Ok(Self::None),
            1 => Ok(Self::Lzma),
            2 => Ok(Self::Lz4),
            3 => Ok(Self::Lz4Hc),
            other => Err(ArchiveError::UnsupportedCodec {
                format: "UnityFS",
                codec: other,
            }),
        }
    }
}

/// Resource limits enforced by [`UnityFsReader`] to guard against zip-bombs and OOMs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnityFsLimits {
    pub max_blocks_info_size: u64,
    pub max_block_uncompressed_size: u64,
    pub max_lzma_dict_size: u32,
    pub max_blocks: usize,
    pub max_nodes: usize,
    pub max_node_size: u64,
}

impl Default for UnityFsLimits {
    fn default() -> Self {
        Self {
            max_blocks_info_size: 64 * 1024 * 1024,
            max_block_uncompressed_size: 256 * 1024 * 1024,
            max_lzma_dict_size: DEFAULT_MAX_DICT_SIZE,
            max_blocks: 1_000_000,
            max_nodes: 1_000_000,
            max_node_size: 1024 * 1024 * 1024,
        }
    }
}

/// Parsed UnityFS bundle header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnityFsHeader {
    pub format: u32,
    pub player_version: String,
    pub engine_version: String,
    pub bundle_size: u64,
    pub compressed_blocks_info_size: u32,
    pub uncompressed_blocks_info_size: u32,
    pub flags: u32,
    pub data_start: u64,
    pub hash: [u8; 16],
}

/// A storage block inside a UnityFS bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnityFsBlock {
    pub uncompressed_offset: u64,
    pub uncompressed_size: u32,
    pub compressed_offset: u64,
    pub compressed_size: u32,
    pub flags: u16,
    pub compression: UnityFsCompression,
}

/// A directory/file node inside the uncompressed UnityFS block stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnityFsNode {
    pub offset: u64,
    pub size: u64,
    pub flags: u32,
    pub path: String,
}

// ---------------------------------------------------------------------------
// Private LZ4 raw block decompressor & compressor (self-contained for worker isolation)
// ---------------------------------------------------------------------------

fn lz4_block_decompress(src: &[u8], expected_len: usize) -> Result<Vec<u8>, ArchiveError> {
    if src.is_empty() {
        if expected_len == 0 {
            return Ok(Vec::new());
        }
        return Err(ArchiveError::UnexpectedEof {
            format: "LZ4",
            expected: expected_len as u64,
            decoded: 0,
        });
    }

    let mut dst = Vec::with_capacity(expected_len.min(1024 * 1024));
    let mut pos = 0usize;

    loop {
        if pos >= src.len() {
            break;
        }
        let token = src[pos];
        pos += 1;

        let mut lit_len = (token >> 4) as usize;
        if lit_len == 15 {
            loop {
                if pos >= src.len() {
                    return Err(ArchiveError::UnexpectedEof {
                        format: "LZ4",
                        expected: expected_len as u64,
                        decoded: dst.len() as u64,
                    });
                }
                let ext = src[pos];
                pos += 1;
                lit_len = lit_len.checked_add(ext as usize).ok_or_else(|| {
                    ArchiveError::IntegerOverflow {
                        format: "LZ4",
                        detail: "literal length overflow".to_string(),
                    }
                })?;
                if ext != 255 {
                    break;
                }
            }
        }

        let after_lits = pos
            .checked_add(lit_len)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "LZ4",
                detail: "literal slice overflow".to_string(),
            })?;
        if after_lits > src.len() {
            return Err(ArchiveError::UnexpectedEof {
                format: "LZ4",
                expected: expected_len as u64,
                decoded: dst.len() as u64,
            });
        }
        let next_dst =
            dst.len()
                .checked_add(lit_len)
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: "LZ4",
                    detail: "output size overflow".to_string(),
                })?;
        if next_dst > expected_len {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "LZ4",
                claimed: next_dst as u64,
                limit: expected_len as u64,
            });
        }
        dst.extend_from_slice(&src[pos..after_lits]);
        pos = after_lits;

        if pos == src.len() {
            break;
        }

        if pos + 2 > src.len() {
            return Err(ArchiveError::UnexpectedEof {
                format: "LZ4",
                expected: expected_len as u64,
                decoded: dst.len() as u64,
            });
        }
        let offset = u16::from_le_bytes([src[pos], src[pos + 1]]) as usize;
        pos += 2;
        if offset == 0 || offset > dst.len() {
            return Err(ArchiveError::CorruptData {
                format: "LZ4",
                detail: format!("invalid back-reference offset {offset} at {}", dst.len()),
            });
        }

        let mut match_len = 4usize + (token & 0x0F) as usize;
        if (token & 0x0F) == 15 {
            loop {
                if pos >= src.len() {
                    return Err(ArchiveError::UnexpectedEof {
                        format: "LZ4",
                        expected: expected_len as u64,
                        decoded: dst.len() as u64,
                    });
                }
                let ext = src[pos];
                pos += 1;
                match_len = match_len.checked_add(ext as usize).ok_or_else(|| {
                    ArchiveError::IntegerOverflow {
                        format: "LZ4",
                        detail: "match length overflow".to_string(),
                    }
                })?;
                if ext != 255 {
                    break;
                }
            }
        }

        let next_dst =
            dst.len()
                .checked_add(match_len)
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: "LZ4",
                    detail: "output size overflow".to_string(),
                })?;
        if next_dst > expected_len {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "LZ4",
                claimed: next_dst as u64,
                limit: expected_len as u64,
            });
        }

        if offset >= match_len {
            let start = dst.len() - offset;
            dst.extend_from_within(start..start + match_len);
        } else {
            for _ in 0..match_len {
                let b = dst[dst.len() - offset];
                dst.push(b);
            }
        }
    }

    Ok(dst)
}

fn lz4_write_len(out: &mut Vec<u8>, mut len: usize) {
    while len >= 255 {
        out.push(255);
        len -= 255;
    }
    out.push(len as u8);
}

fn lz4_block_compress(src: &[u8]) -> Vec<u8> {
    if src.is_empty() {
        return vec![0];
    }
    if src.len() <= 12 {
        let mut out = Vec::with_capacity(src.len() + 4);
        let lit = src.len();
        out.push(((lit.min(15)) as u8) << 4);
        if lit >= 15 {
            lz4_write_len(&mut out, lit - 15);
        }
        out.extend_from_slice(src);
        return out;
    }

    const HASH_BITS: usize = 12;
    const HASH_SIZE: usize = 1 << HASH_BITS;
    let mut table = [usize::MAX; HASH_SIZE];
    let mut out = Vec::with_capacity(src.len());
    let mut anchor = 0usize;
    let mut pos = 0usize;
    let mf_limit = src.len() - 12;
    let match_limit = src.len() - 6;

    while pos <= mf_limit {
        let seq = u32::from_le_bytes([src[pos], src[pos + 1], src[pos + 2], src[pos + 3]]);
        let h = ((seq.wrapping_mul(2654435761)) >> (32 - HASH_BITS)) as usize;
        let cand = table[h];
        table[h] = pos;

        if cand != usize::MAX
            && pos > cand
            && pos - cand <= 0xFFFF
            && src[cand..cand + 4] == src[pos..pos + 4]
        {
            let offset = pos - cand;
            let mut mlen = 4usize;
            while pos + mlen < match_limit && src[cand + mlen] == src[pos + mlen] {
                mlen += 1;
            }
            let lit_len = pos - anchor;
            let tok_lit = lit_len.min(15) as u8;
            let tok_match = (mlen - 4).min(15) as u8;
            out.push((tok_lit << 4) | tok_match);
            if lit_len >= 15 {
                lz4_write_len(&mut out, lit_len - 15);
            }
            out.extend_from_slice(&src[anchor..pos]);
            out.extend_from_slice(&(offset as u16).to_le_bytes());
            if mlen - 4 >= 15 {
                lz4_write_len(&mut out, (mlen - 4) - 15);
            }
            pos += mlen;
            anchor = pos;
        } else {
            pos += 1;
        }
    }

    let lit_len = src.len() - anchor;
    out.push(((lit_len.min(15)) as u8) << 4);
    if lit_len >= 15 {
        lz4_write_len(&mut out, lit_len - 15);
    }
    out.extend_from_slice(&src[anchor..]);
    out
}

fn decompress_unity_block(
    raw: &[u8],
    expected_size: u32,
    compression: UnityFsCompression,
    max_lzma_dict_size: u32,
) -> Result<Vec<u8>, ArchiveError> {
    match compression {
        UnityFsCompression::None => {
            if (raw.len() as u32) < expected_size {
                return Err(ArchiveError::UnexpectedEof {
                    format: "UnityFS",
                    expected: expected_size as u64,
                    decoded: raw.len() as u64,
                });
            }
            Ok(raw[..expected_size as usize].to_vec())
        }
        UnityFsCompression::Lzma => {
            decompress_unity_lzma(raw, expected_size as u64, max_lzma_dict_size)
        }
        UnityFsCompression::Lz4 | UnityFsCompression::Lz4Hc => {
            let out = lz4_block_decompress(raw, expected_size as usize)?;
            if out.len() != expected_size as usize {
                return Err(ArchiveError::UnexpectedEof {
                    format: "UnityFS",
                    expected: expected_size as u64,
                    decoded: out.len() as u64,
                });
            }
            Ok(out)
        }
    }
}

fn parse_cstr(
    buf: &[u8],
    start: usize,
    format: &'static str,
) -> Result<(String, usize), ArchiveError> {
    if start >= buf.len() {
        return Err(ArchiveError::TruncatedHeader {
            format,
            expected: start + 1,
            actual: buf.len(),
        });
    }
    let rel = buf[start..]
        .iter()
        .position(|&b| b == 0)
        .ok_or(ArchiveError::CorruptData {
            format,
            detail: "unterminated NUL string".to_string(),
        })?;
    let end = start + rel;
    let s = String::from_utf8_lossy(&buf[start..end]).into_owned();
    Ok((s, end + 1))
}

#[inline]
fn align16_u64(v: u64) -> Result<u64, ArchiveError> {
    v.checked_add(15)
        .map(|x| x & !15)
        .ok_or_else(|| ArchiveError::IntegerOverflow {
            format: "UnityFS",
            detail: "16-byte alignment overflow".to_string(),
        })
}

/// Streaming UnityFS bundle reader.
///
/// Holds only the parsed header, block table, node table, and at most one cached
/// uncompressed LZ4 block or a bounded-memory LZMA dictionary at any time.
pub struct UnityFsReader<R> {
    inner: R,
    file_len: u64,
    limits: UnityFsLimits,
    header: UnityFsHeader,
    blocks: Vec<UnityFsBlock>,
    nodes: Vec<UnityFsNode>,
    cached_block: Option<(usize, Vec<u8>)>,
}

impl<R: Read + Seek> UnityFsReader<R> {
    /// Opens a UnityFS bundle using default [`UnityFsLimits`].
    pub fn open(reader: R) -> Result<Self, ArchiveError> {
        Self::open_with_limits(reader, UnityFsLimits::default())
    }

    /// Opens a UnityFS bundle while enforcing explicit [`UnityFsLimits`].
    pub fn open_with_limits(mut reader: R, limits: UnityFsLimits) -> Result<Self, ArchiveError> {
        let file_len = stream_len(&mut reader)?;
        if file_len < 32 {
            return Err(ArchiveError::TruncatedHeader {
                format: "UnityFS",
                expected: 32,
                actual: file_len as usize,
            });
        }

        let initial_len = (file_len as usize).min(4096);
        let mut hdr = vec![0u8; initial_len];
        read_exact_at(&mut reader, 0, &mut hdr)?;

        if hdr[..8] != UNITYFS_MAGIC {
            return Err(ArchiveError::InvalidMagic {
                format: "UnityFS",
                found: [hdr[0], hdr[1], hdr[2], hdr[3]],
            });
        }

        let format = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
        if !(6..=8).contains(&format) {
            return Err(ArchiveError::CorruptData {
                format: "UnityFS",
                detail: format!("unsupported UnityFS format version {format}"),
            });
        }

        let (player_version, engine_version, mut p) = loop {
            if let Ok((pv, p1)) = parse_cstr(&hdr, 12, "UnityFS")
                && let Ok((ev, p2)) = parse_cstr(&hdr, p1, "UnityFS")
                && p2 + 20 <= hdr.len()
            {
                break (pv, ev, p2);
            }
            let cur_len = hdr.len();
            let max_len = (file_len as usize).min(MAX_HEADER_BYTES);
            if cur_len >= max_len {
                let (_, p1) = parse_cstr(&hdr, 12, "UnityFS")?;
                let (_, p2) = parse_cstr(&hdr, p1, "UnityFS")?;
                return Err(ArchiveError::TruncatedHeader {
                    format: "UnityFS",
                    expected: p2 + 20,
                    actual: hdr.len(),
                });
            }
            let add = (max_len - cur_len).min(4096);
            hdr.resize(cur_len + add, 0);
            read_exact_at(&mut reader, cur_len as u64, &mut hdr[cur_len..])?;
        };

        let bundle_size_i64 = i64::from_be_bytes(hdr[p..p + 8].try_into().expect("8 bytes"));
        if bundle_size_i64 < 0 {
            return Err(ArchiveError::CorruptData {
                format: "UnityFS",
                detail: format!("negative bundle size {bundle_size_i64}"),
            });
        }
        let bundle_size = bundle_size_i64 as u64;
        let csz = u32::from_be_bytes(hdr[p + 8..p + 12].try_into().expect("4 bytes"));
        let usz = u32::from_be_bytes(hdr[p + 12..p + 16].try_into().expect("4 bytes"));
        let flags = u32::from_be_bytes(hdr[p + 16..p + 20].try_into().expect("4 bytes"));
        p += 20;

        let mut p_u64 = p as u64;
        if format >= 7 {
            p_u64 = align16_u64(p_u64)?;
        }

        if (csz as u64) > limits.max_blocks_info_size {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "UnityFS",
                claimed: csz as u64,
                limit: limits.max_blocks_info_size,
            });
        }
        if (usz as u64) > limits.max_blocks_info_size {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "UnityFS",
                claimed: usz as u64,
                limit: limits.max_blocks_info_size,
            });
        }

        let info_compression = UnityFsCompression::from_flags(flags)?;
        let (info_offset, mut data_start, data_end_limit) = if (flags & FLAG_BLOCKS_INFO_AT_END)
            != 0
        {
            if (csz as u64) > file_len {
                return Err(ArchiveError::OutOfBounds {
                    format: "UnityFS",
                    detail: format!("trailing block info size {csz} exceeds file size {file_len}"),
                });
            }
            let info_off = file_len - (csz as u64);
            if info_off < p_u64 {
                return Err(ArchiveError::OutOfBounds {
                    format: "UnityFS",
                    detail: "trailing block info overlaps bundle header".to_string(),
                });
            }
            (info_off, p_u64, info_off)
        } else {
            let after_info =
                p_u64
                    .checked_add(csz as u64)
                    .ok_or_else(|| ArchiveError::IntegerOverflow {
                        format: "UnityFS",
                        detail: "block info end overflow".to_string(),
                    })?;
            if after_info > file_len {
                return Err(ArchiveError::OutOfBounds {
                    format: "UnityFS",
                    detail: format!("block info end {after_info} exceeds file size {file_len}"),
                });
            }
            (p_u64, after_info, file_len)
        };

        let mut info_raw = vec![0u8; csz as usize];
        read_exact_at(&mut reader, info_offset, &mut info_raw)?;
        let info =
            decompress_unity_block(&info_raw, usz, info_compression, limits.max_lzma_dict_size)?;
        if info.len() < 24 {
            return Err(ArchiveError::TruncatedHeader {
                format: "UnityFS block info",
                expected: 24,
                actual: info.len(),
            });
        }

        let hash: [u8; 16] = info[..16].try_into().expect("16 bytes");
        let nb = i32::from_be_bytes(info[16..20].try_into().expect("4 bytes"));
        if nb < 0 || (nb as usize) > limits.max_blocks {
            return Err(ArchiveError::CorruptData {
                format: "UnityFS",
                detail: format!("invalid block count {nb}"),
            });
        }
        let nb_usize = nb as usize;
        let mut q = 20usize;
        let blocks_bytes =
            nb_usize
                .checked_mul(10)
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: "UnityFS",
                    detail: "block table byte size overflow".to_string(),
                })?;
        if q.checked_add(blocks_bytes)
            .is_none_or(|end| end + 4 > info.len())
        {
            return Err(ArchiveError::TruncatedHeader {
                format: "UnityFS block table",
                expected: q.saturating_add(blocks_bytes).saturating_add(4),
                actual: info.len(),
            });
        }

        if (flags & FLAG_BLOCK_INFO_NEED_PADDING_AT_START) != 0 {
            data_start = align16_u64(data_start)?;
        }

        let mut blocks = Vec::with_capacity(nb_usize);
        let mut u_pos = 0u64;
        let mut c_pos = data_start;
        for _ in 0..nb_usize {
            let u = u32::from_be_bytes(info[q..q + 4].try_into().expect("4 bytes"));
            let c = u32::from_be_bytes(info[q + 4..q + 8].try_into().expect("4 bytes"));
            let fl = u16::from_be_bytes(info[q + 8..q + 10].try_into().expect("2 bytes"));
            q += 10;

            if (u as u64) > limits.max_block_uncompressed_size {
                return Err(ArchiveError::SizeLimitExceeded {
                    format: "UnityFS block",
                    claimed: u as u64,
                    limit: limits.max_block_uncompressed_size,
                });
            }
            let compression = UnityFsCompression::from_flags(fl as u32)?;
            if compression == UnityFsCompression::None && c < u {
                return Err(ArchiveError::CorruptData {
                    format: "UnityFS",
                    detail: format!(
                        "uncompressed block compressed_size {c} < uncompressed_size {u}"
                    ),
                });
            }
            let next_u =
                u_pos
                    .checked_add(u as u64)
                    .ok_or_else(|| ArchiveError::IntegerOverflow {
                        format: "UnityFS",
                        detail: "total uncompressed offset overflow".to_string(),
                    })?;
            let next_c =
                c_pos
                    .checked_add(c as u64)
                    .ok_or_else(|| ArchiveError::IntegerOverflow {
                        format: "UnityFS",
                        detail: "total compressed offset overflow".to_string(),
                    })?;
            if next_c > data_end_limit {
                return Err(ArchiveError::OutOfBounds {
                    format: "UnityFS",
                    detail: format!(
                        "block compressed extent {next_c} exceeds available data end {data_end_limit}"
                    ),
                });
            }
            blocks.push(UnityFsBlock {
                uncompressed_offset: u_pos,
                uncompressed_size: u,
                compressed_offset: c_pos,
                compressed_size: c,
                flags: fl,
                compression,
            });
            u_pos = next_u;
            c_pos = next_c;
        }

        let nn = i32::from_be_bytes(info[q..q + 4].try_into().expect("4 bytes"));
        q += 4;
        if nn < 0 || (nn as usize) > limits.max_nodes {
            return Err(ArchiveError::CorruptData {
                format: "UnityFS",
                detail: format!("invalid node count {nn}"),
            });
        }
        let nn_usize = nn as usize;
        let min_node_bytes =
            nn_usize
                .checked_mul(21)
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: "UnityFS",
                    detail: "node table size overflow".to_string(),
                })?;
        if q.checked_add(min_node_bytes)
            .is_none_or(|end| end > info.len())
        {
            return Err(ArchiveError::TruncatedHeader {
                format: "UnityFS node table",
                expected: q.saturating_add(min_node_bytes),
                actual: info.len(),
            });
        }

        let mut nodes = Vec::with_capacity(nn_usize);
        for _ in 0..nn_usize {
            if q + 20 > info.len() {
                return Err(ArchiveError::TruncatedHeader {
                    format: "UnityFS node entry",
                    expected: q + 20,
                    actual: info.len(),
                });
            }
            let off_i64 = i64::from_be_bytes(info[q..q + 8].try_into().expect("8 bytes"));
            let sz_i64 = i64::from_be_bytes(info[q + 8..q + 16].try_into().expect("8 bytes"));
            let nflags = u32::from_be_bytes(info[q + 16..q + 20].try_into().expect("4 bytes"));
            q += 20;
            let (path, next_q) = parse_cstr(&info, q, "UnityFS node path")?;
            q = next_q;

            if off_i64 < 0 || sz_i64 < 0 {
                return Err(ArchiveError::CorruptData {
                    format: "UnityFS",
                    detail: format!("negative node offset/size for '{path}': {off_i64}/{sz_i64}"),
                });
            }
            let off = off_i64 as u64;
            let sz = sz_i64 as u64;
            if sz > limits.max_node_size {
                return Err(ArchiveError::SizeLimitExceeded {
                    format: "UnityFS node",
                    claimed: sz,
                    limit: limits.max_node_size,
                });
            }
            let end = off
                .checked_add(sz)
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: "UnityFS",
                    detail: format!("node '{path}' end offset overflow"),
                })?;
            if end > u_pos {
                return Err(ArchiveError::OutOfBounds {
                    format: "UnityFS",
                    detail: format!(
                        "node '{path}' range [{off}..{end}) exceeds total block size {u_pos}"
                    ),
                });
            }
            nodes.push(UnityFsNode {
                offset: off,
                size: sz,
                flags: nflags,
                path,
            });
        }

        let header = UnityFsHeader {
            format,
            player_version,
            engine_version,
            bundle_size,
            compressed_blocks_info_size: csz,
            uncompressed_blocks_info_size: usz,
            flags,
            data_start,
            hash,
        };

        Ok(Self {
            inner: reader,
            file_len,
            limits,
            header,
            blocks,
            nodes,
            cached_block: None,
        })
    }

    pub fn header(&self) -> &UnityFsHeader {
        &self.header
    }

    pub fn inner(&self) -> &R {
        &self.inner
    }

    pub fn into_inner(self) -> R {
        self.inner
    }

    pub fn file_len(&self) -> u64 {
        self.file_len
    }

    pub fn blocks(&self) -> &[UnityFsBlock] {
        &self.blocks
    }

    pub fn nodes(&self) -> &[UnityFsNode] {
        &self.nodes
    }

    pub fn find_node(&self, path: &str) -> Option<(usize, &UnityFsNode)> {
        self.nodes.iter().enumerate().find(|(_, n)| n.path == path)
    }

    fn block_index_for_offset(&self, off: u64) -> Option<usize> {
        let idx = self
            .blocks
            .partition_point(|b| b.uncompressed_offset + (b.uncompressed_size as u64) <= off);
        if idx < self.blocks.len() {
            Some(idx)
        } else {
            None
        }
    }

    fn load_lz4_block(&mut self, bi: usize) -> Result<(), ArchiveError> {
        if let Some((cached_idx, _)) = self.cached_block
            && cached_idx == bi
        {
            return Ok(());
        }
        let blk = self.blocks[bi];
        let mut raw = vec![0u8; blk.compressed_size as usize];
        read_exact_at(&mut self.inner, blk.compressed_offset, &mut raw)?;
        let decoded = decompress_unity_block(
            &raw,
            blk.uncompressed_size,
            blk.compression,
            self.limits.max_lzma_dict_size,
        )?;
        self.cached_block = Some((bi, decoded));
        Ok(())
    }

    /// Opens a single node as a bounded, streaming [`std::io::Read`].
    ///
    /// Never decodes blocks outside the node's extent and never materializes full
    /// stored or LZMA blocks in memory.
    pub fn open_node(&mut self, index: usize) -> Result<UnityFsNodeReader<'_, R>, ArchiveError> {
        let node = self
            .nodes
            .get(index)
            .ok_or_else(|| ArchiveError::OutOfBounds {
                format: "UnityFS",
                detail: format!("node index {index} out of range ({})", self.nodes.len()),
            })?;
        let node_offset = node.offset;
        let node_size = node.size;
        let first_block = if node_size == 0 {
            self.blocks.len()
        } else {
            self.block_index_for_offset(node_offset)
                .ok_or_else(|| ArchiveError::OutOfBounds {
                    format: "UnityFS",
                    detail: format!("no block covers node offset {node_offset}"),
                })?
        };
        Ok(UnityFsNodeReader {
            fs: self,
            remaining: node_size,
            cursor: node_offset,
            cur_block: first_block,
            active: None,
        })
    }

    /// Reads an entire node into memory, enforcing `max_bytes`.
    pub fn read_node_bounded(
        &mut self,
        index: usize,
        max_bytes: usize,
    ) -> Result<Vec<u8>, ArchiveError> {
        let sz = self
            .nodes
            .get(index)
            .ok_or_else(|| ArchiveError::OutOfBounds {
                format: "UnityFS",
                detail: format!("node index {index} out of range ({})", self.nodes.len()),
            })?
            .size;
        if sz > max_bytes as u64 {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "UnityFS node",
                claimed: sz,
                limit: max_bytes as u64,
            });
        }
        let mut r = self.open_node(index)?;
        let mut out = vec![0u8; sz as usize];
        r.read_exact(&mut out)?;
        Ok(out)
    }

    /// Streams all nodes in order via a single forward pass when nodes are ordered and
    /// non-overlapping (avoiding redundant re-decoding of multi-node LZMA blocks),
    /// or falls back to per-node [`UnityFsReader::open_node`] otherwise.
    pub fn stream_nodes<F>(&mut self, mut on_node: F) -> Result<(), ArchiveError>
    where
        F: FnMut(&UnityFsNode, &mut dyn Read) -> Result<(), ArchiveError>,
    {
        if self.nodes.is_empty() {
            return Ok(());
        }

        let ordered = self
            .nodes
            .windows(2)
            .all(|w| w[0].offset + w[0].size <= w[1].offset);

        if !ordered {
            let count = self.nodes.len();
            for idx in 0..count {
                let node = self.nodes[idx].clone();
                let mut r = self.open_node(idx)?;
                on_node(&node, &mut r)?;
            }
            return Ok(());
        }

        let nodes = self.nodes.clone();
        let mut fwd = BlockStreamCursor {
            fs: self,
            stream_pos: 0,
            cur_block: 0,
            active: None,
        };

        for node in &nodes {
            fwd.advance_to(node.offset)?;
            let remaining = {
                let mut sub = ForwardNodeReader {
                    fwd: &mut fwd,
                    remaining: node.size,
                };
                on_node(node, &mut sub)?;
                sub.remaining
            };
            if remaining > 0 {
                fwd.advance_to(node.offset + node.size)?;
            }
        }
        Ok(())
    }

    /// Streams through the bundle, peeking each node's 48-byte header first and decoding
    /// only SerializedFile nodes (skipping `.resS` / `.resource` blobs without reading
    /// or decompressing intermediate blocks).
    pub fn visit_serialized_nodes<F>(
        &mut self,
        max_node_bytes: usize,
        mut on_serialized: F,
    ) -> Result<(), ArchiveError>
    where
        F: FnMut(&str, Vec<u8>) -> Result<(), ArchiveError>,
    {
        self.stream_nodes(|node, reader| {
            if node.size < 48 {
                return Ok(());
            }
            let mut head = [0u8; 48];
            reader.read_exact(&mut head)?;
            if !is_serialized_head(&head, node.size) {
                return Ok(());
            }
            if node.size > max_node_bytes as u64 {
                return Err(ArchiveError::SizeLimitExceeded {
                    format: "UnityFS serialized node",
                    claimed: node.size,
                    limit: max_node_bytes as u64,
                });
            }
            let mut buf = vec![0u8; node.size as usize];
            buf[..48].copy_from_slice(&head);
            reader.read_exact(&mut buf[48..])?;
            on_serialized(&node.path, buf)
        })
    }
}

enum ActiveBlockDecoder {
    Stored {
        c_pos: u64,
    },
    Lzma {
        c_pos: u64,
        c_end: u64,
        dec: Box<LzmaDecoder>,
    },
    Lz4,
}

struct BlockStreamCursor<'a, R> {
    fs: &'a mut UnityFsReader<R>,
    stream_pos: u64,
    cur_block: usize,
    active: Option<ActiveBlockDecoder>,
}

impl<R: Read + Seek> BlockStreamCursor<'_, R> {
    fn open_block(&mut self, bi: usize) -> Result<(), ArchiveError> {
        let blk = self.fs.blocks[bi];
        match blk.compression {
            UnityFsCompression::None => {
                self.active = Some(ActiveBlockDecoder::Stored {
                    c_pos: blk.compressed_offset,
                });
            }
            UnityFsCompression::Lzma => {
                let mut bounded = BoundedReader::new(
                    &mut self.fs.inner,
                    blk.compressed_offset,
                    blk.compressed_size as u64,
                )?;
                let dec = LzmaDecoder::from_unity_stream(
                    &mut bounded,
                    Some(blk.uncompressed_size as u64),
                    self.fs.limits.max_lzma_dict_size,
                    self.fs.limits.max_block_uncompressed_size,
                )?;
                let consumed = bounded.position();
                self.active = Some(ActiveBlockDecoder::Lzma {
                    c_pos: blk.compressed_offset + consumed,
                    c_end: blk.compressed_offset + blk.compressed_size as u64,
                    dec: Box::new(dec),
                });
            }
            UnityFsCompression::Lz4 | UnityFsCompression::Lz4Hc => {
                self.fs.load_lz4_block(bi)?;
                self.active = Some(ActiveBlockDecoder::Lz4);
            }
        }
        Ok(())
    }

    fn read_from_current(&mut self, buf: &mut [u8]) -> Result<usize, ArchiveError> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.cur_block < self.fs.blocks.len() {
            let blk = self.fs.blocks[self.cur_block];
            let blk_end = blk.uncompressed_offset + (blk.uncompressed_size as u64);
            if self.stream_pos >= blk_end {
                self.active = None;
                self.cur_block += 1;
                continue;
            }
            if self.active.is_none() {
                self.open_block(self.cur_block)?;
            }
            let in_block = (self.stream_pos - blk.uncompressed_offset) as usize;
            let avail_block = (blk_end - self.stream_pos) as usize;
            let want = buf.len().min(avail_block);

            match self.active.as_mut().expect("opened") {
                ActiveBlockDecoder::Stored { c_pos } => {
                    let abs = blk.compressed_offset + (self.stream_pos - blk.uncompressed_offset);
                    if *c_pos != abs {
                        self.fs.inner.seek(SeekFrom::Start(abs))?;
                        *c_pos = abs;
                    } else {
                        self.fs.inner.seek(SeekFrom::Start(*c_pos))?;
                    }
                    let n = self.fs.inner.read(&mut buf[..want])?;
                    if n == 0 {
                        return Err(ArchiveError::UnexpectedEof {
                            format: "UnityFS",
                            expected: blk_end,
                            decoded: self.stream_pos,
                        });
                    }
                    *c_pos += n as u64;
                    self.stream_pos += n as u64;
                    return Ok(n);
                }
                ActiveBlockDecoder::Lzma { c_pos, c_end, dec } => {
                    let rem_c = c_end.saturating_sub(*c_pos);
                    let mut bounded = BoundedReader::new(&mut self.fs.inner, *c_pos, rem_c)?;
                    let n = dec.read_chunk_with(&mut bounded, &mut buf[..want])?;
                    *c_pos += bounded.position();
                    if n == 0 {
                        return Err(ArchiveError::UnexpectedEof {
                            format: "UnityFS LZMA",
                            expected: blk_end,
                            decoded: self.stream_pos,
                        });
                    }
                    self.stream_pos += n as u64;
                    return Ok(n);
                }
                ActiveBlockDecoder::Lz4 => {
                    let cached = &self.fs.cached_block.as_ref().expect("lz4 block cached").1;
                    buf[..want].copy_from_slice(&cached[in_block..in_block + want]);
                    self.stream_pos += want as u64;
                    return Ok(want);
                }
            }
        }
        Ok(0)
    }

    fn advance_to(&mut self, target: u64) -> Result<(), ArchiveError> {
        if target <= self.stream_pos {
            return Ok(());
        }
        // Jump past any whole blocks whose uncompressed extent ends at or before `target`.
        while self.cur_block < self.fs.blocks.len() {
            let blk = self.fs.blocks[self.cur_block];
            let blk_end = blk.uncompressed_offset + (blk.uncompressed_size as u64);
            if blk_end <= target {
                self.active = None;
                self.stream_pos = blk_end;
                self.cur_block += 1;
            } else {
                break;
            }
        }
        if self.stream_pos >= target {
            return Ok(());
        }
        let blk = self.fs.blocks[self.cur_block];
        match blk.compression {
            UnityFsCompression::None => {
                self.stream_pos = target;
                if let Some(ActiveBlockDecoder::Stored { c_pos }) = self.active.as_mut() {
                    *c_pos = blk.compressed_offset + (target - blk.uncompressed_offset);
                }
                Ok(())
            }
            UnityFsCompression::Lz4 | UnityFsCompression::Lz4Hc => {
                if self.active.is_none() {
                    self.open_block(self.cur_block)?;
                }
                self.stream_pos = target;
                Ok(())
            }
            UnityFsCompression::Lzma => {
                let mut scratch = [0u8; SKIP_SCRATCH_SIZE];
                while self.stream_pos < target {
                    let take = ((target - self.stream_pos) as usize).min(scratch.len());
                    let n = self.read_from_current(&mut scratch[..take])?;
                    if n == 0 {
                        return Err(ArchiveError::UnexpectedEof {
                            format: "UnityFS",
                            expected: target,
                            decoded: self.stream_pos,
                        });
                    }
                }
                Ok(())
            }
        }
    }
}

/// Streaming single-node reader returned by [`UnityFsReader::open_node`].
pub struct UnityFsNodeReader<'a, R> {
    fs: &'a mut UnityFsReader<R>,
    remaining: u64,
    cursor: u64,
    cur_block: usize,
    active: Option<ActiveBlockDecoder>,
}

impl<R: Read + Seek> UnityFsNodeReader<'_, R> {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, ArchiveError> {
        if self.remaining == 0 || buf.is_empty() {
            return Ok(0);
        }
        let max_want = (self.remaining.min(buf.len() as u64)) as usize;

        while self.cur_block < self.fs.blocks.len() {
            let blk = self.fs.blocks[self.cur_block];
            let blk_end = blk.uncompressed_offset + (blk.uncompressed_size as u64);
            if self.cursor >= blk_end {
                self.active = None;
                self.cur_block += 1;
                continue;
            }
            if self.active.is_none() {
                match blk.compression {
                    UnityFsCompression::None => {
                        let abs = blk.compressed_offset + (self.cursor - blk.uncompressed_offset);
                        self.active = Some(ActiveBlockDecoder::Stored { c_pos: abs });
                    }
                    UnityFsCompression::Lzma => {
                        let mut bounded = BoundedReader::new(
                            &mut self.fs.inner,
                            blk.compressed_offset,
                            blk.compressed_size as u64,
                        )?;
                        let mut dec = LzmaDecoder::from_unity_stream(
                            &mut bounded,
                            Some(blk.uncompressed_size as u64),
                            self.fs.limits.max_lzma_dict_size,
                            self.fs.limits.max_block_uncompressed_size,
                        )?;
                        let mut c_pos = blk.compressed_offset + bounded.position();
                        let c_end = blk.compressed_offset + blk.compressed_size as u64;
                        let skip_bytes = self.cursor - blk.uncompressed_offset;
                        if skip_bytes > 0 {
                            let mut scratch = [0u8; SKIP_SCRATCH_SIZE];
                            let mut skipped = 0u64;
                            while skipped < skip_bytes {
                                let want = ((skip_bytes - skipped) as usize).min(scratch.len());
                                let mut b2 = BoundedReader::new(
                                    &mut self.fs.inner,
                                    c_pos,
                                    c_end.saturating_sub(c_pos),
                                )?;
                                let n = dec.read_chunk_with(&mut b2, &mut scratch[..want])?;
                                c_pos += b2.position();
                                if n == 0 {
                                    return Err(ArchiveError::UnexpectedEof {
                                        format: "UnityFS LZMA",
                                        expected: skip_bytes,
                                        decoded: skipped,
                                    });
                                }
                                skipped += n as u64;
                            }
                        }
                        self.active = Some(ActiveBlockDecoder::Lzma {
                            c_pos,
                            c_end,
                            dec: Box::new(dec),
                        });
                    }
                    UnityFsCompression::Lz4 | UnityFsCompression::Lz4Hc => {
                        self.fs.load_lz4_block(self.cur_block)?;
                        self.active = Some(ActiveBlockDecoder::Lz4);
                    }
                }
            }

            let in_block = (self.cursor - blk.uncompressed_offset) as usize;
            let avail_block = (blk_end - self.cursor) as usize;
            let want = max_want.min(avail_block);

            match self.active.as_mut().expect("active") {
                ActiveBlockDecoder::Stored { c_pos } => {
                    self.fs.inner.seek(SeekFrom::Start(*c_pos))?;
                    let n = self.fs.inner.read(&mut buf[..want])?;
                    if n == 0 {
                        return Err(ArchiveError::UnexpectedEof {
                            format: "UnityFS",
                            expected: self.cursor + (want as u64),
                            decoded: self.cursor,
                        });
                    }
                    *c_pos += n as u64;
                    self.cursor += n as u64;
                    self.remaining -= n as u64;
                    return Ok(n);
                }
                ActiveBlockDecoder::Lzma { c_pos, c_end, dec } => {
                    let mut bounded = BoundedReader::new(
                        &mut self.fs.inner,
                        *c_pos,
                        c_end.saturating_sub(*c_pos),
                    )?;
                    let n = dec.read_chunk_with(&mut bounded, &mut buf[..want])?;
                    *c_pos += bounded.position();
                    if n == 0 {
                        return Err(ArchiveError::UnexpectedEof {
                            format: "UnityFS LZMA",
                            expected: self.cursor + (want as u64),
                            decoded: self.cursor,
                        });
                    }
                    self.cursor += n as u64;
                    self.remaining -= n as u64;
                    return Ok(n);
                }
                ActiveBlockDecoder::Lz4 => {
                    let cached = &self.fs.cached_block.as_ref().expect("lz4 block cached").1;
                    buf[..want].copy_from_slice(&cached[in_block..in_block + want]);
                    self.cursor += want as u64;
                    self.remaining -= want as u64;
                    return Ok(want);
                }
            }
        }

        Err(ArchiveError::UnexpectedEof {
            format: "UnityFS",
            expected: self.cursor + self.remaining,
            decoded: self.cursor,
        })
    }
}

impl<R: Read + Seek> Read for UnityFsNodeReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read_chunk(buf).map_err(|e| match e {
            ArchiveError::Io(ioe) => ioe,
            other => io::Error::new(io::ErrorKind::InvalidData, other.to_string()),
        })
    }
}

pub struct ForwardNodeReader<'a, 'b, R> {
    fwd: &'a mut BlockStreamCursor<'b, R>,
    remaining: u64,
}

impl<R: Read + Seek> Read for ForwardNodeReader<'_, '_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 || buf.is_empty() {
            return Ok(0);
        }
        let want = (self.remaining.min(buf.len() as u64)) as usize;
        let n = self
            .fwd
            .read_from_current(&mut buf[..want])
            .map_err(|e| match e {
                ArchiveError::Io(ioe) => ioe,
                other => io::Error::new(io::ErrorKind::InvalidData, other.to_string()),
            })?;
        self.remaining -= n as u64;
        Ok(n)
    }
}

// ---------------------------------------------------------------------------
// Unity SerializedFile (format 17..=22), TypeTrees, Shaders & TextAssets
// ---------------------------------------------------------------------------

/// Checks whether a 40..48-byte prefix looks like a valid Unity SerializedFile (format 17..=22).
pub fn is_serialized_head(head: &[u8], total_size: u64) -> bool {
    if total_size < 48 || head.len() < 40 {
        return false;
    }
    let ver = u32::from_be_bytes([head[8], head[9], head[10], head[11]]);
    if !(17..=22).contains(&ver) || (head[16] != 0 && head[16] != 1) {
        return false;
    }
    if ver >= 22 {
        let msz = u32::from_be_bytes([head[20], head[21], head[22], head[23]]) as i64;
        let fsz = i64::from_be_bytes(head[24..32].try_into().expect("8 bytes"));
        let doff = i64::from_be_bytes(head[32..40].try_into().expect("8 bytes"));
        fsz >= 0 && (fsz as u64) == total_size && msz > 0 && msz < fsz && doff >= 0 && doff <= fsz
    } else {
        let msz = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as u64;
        let fsz = u32::from_be_bytes([head[4], head[5], head[6], head[7]]) as u64;
        let doff = u32::from_be_bytes([head[12], head[13], head[14], head[15]]) as u64;
        fsz == total_size && msz > 0 && msz < fsz && doff <= fsz
    }
}

/// Checks whether a full buffer looks like a valid Unity SerializedFile (format 17..=22).
pub fn is_serialized(data: &[u8]) -> bool {
    is_serialized_head(data, data.len() as u64)
}

/// Unity's built-in common string table extracted from a game's `main` executable.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommonStringTable {
    entries: BTreeMap<u32, String>,
}

impl CommonStringTable {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn from_map(entries: BTreeMap<u32, String>) -> Self {
        Self { entries }
    }

    /// Scans `image` for `AABB\0AnimationClip\0AnimationCurve\0` and extracts `{offset: string}`.
    pub fn from_main_image(image: &[u8]) -> Result<Self, ArchiveError> {
        const MARKER: &[u8] = b"AABB\0AnimationClip\0AnimationCurve\0";
        let start = image
            .windows(MARKER.len())
            .position(|w| w == MARKER)
            .ok_or_else(|| ArchiveError::NotFound {
                path: "Unity common string table (AABB\\0AnimationClip\\0AnimationCurve\\0)"
                    .to_string(),
            })?;

        let mut entries = BTreeMap::new();
        let mut p = start;
        while p < image.len() {
            let Some(rel) = image[p..].iter().position(|&b| b == 0) else {
                break;
            };
            if rel == 0 {
                break;
            }
            let s = &image[p..p + rel];
            if !s.iter().all(|&ch| (0x20..0x7F).contains(&ch)) {
                break;
            }
            let text = String::from_utf8_lossy(s).into_owned();
            entries.insert((p - start) as u32, text);
            p += rel + 1;
        }
        Ok(Self { entries })
    }

    pub fn get(&self, offset: u32) -> Option<&str> {
        self.entries.get(&offset).map(String::as_str)
    }

    pub fn entries(&self) -> &BTreeMap<u32, String> {
        &self.entries
    }
}

/// A node in a Unity SerializedFile type tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeTreeNode {
    pub type_name: String,
    pub name: String,
    pub byte_size: i32,
    pub meta_flag: u32,
    pub kids: Vec<TypeTreeNode>,
}

/// Cache of borrowed type trees keyed by `(class_id, type_hash)`.
pub type TypeTreeCache = BTreeMap<(i32, [u8; 16]), TypeTreeNode>;

/// Decoded value of a SerializedFile object field.
#[derive(Debug, Clone, PartialEq)]
pub enum TypeValue {
    I8(i8),
    U8(u8),
    Bool(bool),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F32(f32),
    F64(f64),
    Str(String),
    Bytes(Vec<u8>),
    Array(Vec<TypeValue>),
    Struct(Vec<(String, TypeValue)>),
}

impl TypeValue {
    pub fn field(&self, name: &str) -> Option<&TypeValue> {
        match self {
            Self::Struct(fields) => fields.iter().find(|(k, _)| k == name).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(b) => Some(b.as_slice()),
            Self::Str(s) => Some(s.as_bytes()),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[TypeValue]> {
        match self {
            Self::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    pub fn as_u32(&self) -> Option<u32> {
        match *self {
            Self::U32(v) => Some(v),
            Self::I32(v) if v >= 0 => Some(v as u32),
            Self::U16(v) => Some(v as u32),
            Self::I16(v) if v >= 0 => Some(v as u32),
            Self::U8(v) => Some(v as u32),
            Self::I8(v) if v >= 0 => Some(v as u32),
            _ => None,
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        match *self {
            Self::I32(v) => Some(v),
            Self::U32(v) => i32::try_from(v).ok(),
            Self::I16(v) => Some(v as i32),
            Self::U16(v) => Some(v as i32),
            Self::I8(v) => Some(v as i32),
            Self::U8(v) => Some(v as i32),
            _ => None,
        }
    }

    pub fn as_u32_vec(&self) -> Option<Vec<u32>> {
        let items = self.as_array()?;
        let mut out = Vec::with_capacity(items.len());
        for it in items {
            out.push(it.as_u32()?);
        }
        Some(out)
    }
}

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
    le: bool,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8], pos: usize, le: bool) -> Self {
        Self { data, pos, le }
    }

    #[inline]
    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    #[inline]
    fn align4(&mut self) {
        self.pos = (self.pos + 3) & !3;
    }

    fn take(&mut self, n: usize, fmt: &'static str) -> Result<&'a [u8], ArchiveError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: fmt,
                detail: "cursor offset overflow".to_string(),
            })?;
        if end > self.data.len() {
            return Err(ArchiveError::UnexpectedEof {
                format: fmt,
                expected: end as u64,
                decoded: self.data.len() as u64,
            });
        }
        let s = &self.data[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn read_u8(&mut self, fmt: &'static str) -> Result<u8, ArchiveError> {
        Ok(self.take(1, fmt)?[0])
    }

    fn read_i8(&mut self, fmt: &'static str) -> Result<i8, ArchiveError> {
        Ok(self.take(1, fmt)?[0] as i8)
    }

    fn read_u16(&mut self, fmt: &'static str) -> Result<u16, ArchiveError> {
        let b: [u8; 2] = self.take(2, fmt)?.try_into().expect("2 bytes");
        Ok(if self.le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    }

    fn read_i16(&mut self, fmt: &'static str) -> Result<i16, ArchiveError> {
        let b: [u8; 2] = self.take(2, fmt)?.try_into().expect("2 bytes");
        Ok(if self.le {
            i16::from_le_bytes(b)
        } else {
            i16::from_be_bytes(b)
        })
    }

    fn read_u32(&mut self, fmt: &'static str) -> Result<u32, ArchiveError> {
        let b: [u8; 4] = self.take(4, fmt)?.try_into().expect("4 bytes");
        Ok(if self.le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    }

    fn read_i32(&mut self, fmt: &'static str) -> Result<i32, ArchiveError> {
        let b: [u8; 4] = self.take(4, fmt)?.try_into().expect("4 bytes");
        Ok(if self.le {
            i32::from_le_bytes(b)
        } else {
            i32::from_be_bytes(b)
        })
    }

    fn read_u64(&mut self, fmt: &'static str) -> Result<u64, ArchiveError> {
        let b: [u8; 8] = self.take(8, fmt)?.try_into().expect("8 bytes");
        Ok(if self.le {
            u64::from_le_bytes(b)
        } else {
            u64::from_be_bytes(b)
        })
    }

    fn read_i64(&mut self, fmt: &'static str) -> Result<i64, ArchiveError> {
        let b: [u8; 8] = self.take(8, fmt)?.try_into().expect("8 bytes");
        Ok(if self.le {
            i64::from_le_bytes(b)
        } else {
            i64::from_be_bytes(b)
        })
    }

    fn read_f32(&mut self, fmt: &'static str) -> Result<f32, ArchiveError> {
        let b: [u8; 4] = self.take(4, fmt)?.try_into().expect("4 bytes");
        Ok(if self.le {
            f32::from_le_bytes(b)
        } else {
            f32::from_be_bytes(b)
        })
    }

    fn read_f64(&mut self, fmt: &'static str) -> Result<f64, ArchiveError> {
        let b: [u8; 8] = self.take(8, fmt)?.try_into().expect("8 bytes");
        Ok(if self.le {
            f64::from_le_bytes(b)
        } else {
            f64::from_be_bytes(b)
        })
    }

    fn read_cstr(&mut self, fmt: &'static str) -> Result<String, ArchiveError> {
        let (s, next) = parse_cstr(self.data, self.pos, fmt)?;
        self.pos = next;
        Ok(s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrimKind {
    SInt8,
    UInt8,
    Bool,
    SInt16,
    UInt16,
    SInt32,
    UInt32,
    SInt64,
    UInt64,
    Float,
    Double,
}

impl PrimKind {
    fn from_type_name(t: &str) -> Option<(Self, i32)> {
        match t {
            "SInt8" => Some((Self::SInt8, 1)),
            "UInt8" | "char" => Some((Self::UInt8, 1)),
            "bool" => Some((Self::Bool, 1)),
            "SInt16" | "short" => Some((Self::SInt16, 2)),
            "UInt16" | "unsigned short" => Some((Self::UInt16, 2)),
            "SInt32" | "int" | "Type*" => Some((Self::SInt32, 4)),
            "UInt32" | "unsigned int" => Some((Self::UInt32, 4)),
            "SInt64" | "long long" => Some((Self::SInt64, 8)),
            "UInt64" | "unsigned long long" | "FileSize" => Some((Self::UInt64, 8)),
            "float" => Some((Self::Float, 4)),
            "double" => Some((Self::Double, 8)),
            _ => None,
        }
    }

    fn is_byte(self) -> bool {
        matches!(self, Self::SInt8 | Self::UInt8)
    }

    fn read(self, c: &mut ByteCursor<'_>) -> Result<TypeValue, ArchiveError> {
        const FMT: &str = "SerializedObject";
        Ok(match self {
            Self::SInt8 => TypeValue::I8(c.read_i8(FMT)?),
            Self::UInt8 => TypeValue::U8(c.read_u8(FMT)?),
            Self::Bool => TypeValue::Bool(c.read_u8(FMT)? != 0),
            Self::SInt16 => TypeValue::I16(c.read_i16(FMT)?),
            Self::UInt16 => TypeValue::U16(c.read_u16(FMT)?),
            Self::SInt32 => TypeValue::I32(c.read_i32(FMT)?),
            Self::UInt32 => TypeValue::U32(c.read_u32(FMT)?),
            Self::SInt64 => TypeValue::I64(c.read_i64(FMT)?),
            Self::UInt64 => TypeValue::U64(c.read_u64(FMT)?),
            Self::Float => TypeValue::F32(c.read_f32(FMT)?),
            Self::Double => TypeValue::F64(c.read_f64(FMT)?),
        })
    }
}

fn read_type_value(
    c: &mut ByteCursor<'_>,
    node: &TypeTreeNode,
    depth: usize,
) -> Result<TypeValue, ArchiveError> {
    if depth > MAX_TREE_DEPTH {
        return Err(ArchiveError::CyclicStructure {
            format: "SerializedFile",
            detail: "type tree recursion depth exceeded".to_string(),
        });
    }
    const FMT: &str = "SerializedObject";

    let val = if let Some((prim, _)) = PrimKind::from_type_name(&node.type_name)
        && node.kids.is_empty()
    {
        prim.read(c)?
    } else if node.type_name == "string" {
        let len = c.read_i32(FMT)?;
        if len < 0 || (len as usize) > c.remaining() {
            return Err(ArchiveError::CorruptData {
                format: FMT,
                detail: format!("invalid string length {len} (remaining {})", c.remaining()),
            });
        }
        let raw = c.take(len as usize, FMT)?;
        let out = match std::str::from_utf8(raw) {
            Ok(s) => TypeValue::Str(s.to_owned()),
            Err(_) => TypeValue::Bytes(raw.to_vec()),
        };
        if !node.kids.is_empty() && (node.kids[0].meta_flag & TREE_FLAG_ALIGN) != 0 {
            c.align4();
        }
        out
    } else if !node.kids.is_empty() && node.kids[0].type_name == "Array" {
        let arr = &node.kids[0];
        if arr.kids.len() < 2 {
            return Err(ArchiveError::CorruptData {
                format: FMT,
                detail: "malformed Array node with < 2 children".to_string(),
            });
        }
        let cnt_i32 = c.read_i32(FMT)?;
        if cnt_i32 < 0 {
            return Err(ArchiveError::CorruptData {
                format: FMT,
                detail: format!("negative array count {cnt_i32}"),
            });
        }
        let cnt = cnt_i32 as usize;
        let el = &arr.kids[1];
        let out = if let Some((prim, prim_sz)) = PrimKind::from_type_name(&el.type_name)
            && el.kids.is_empty()
        {
            if prim.is_byte() {
                if cnt > c.remaining() {
                    return Err(ArchiveError::UnexpectedEof {
                        format: FMT,
                        expected: (c.pos + cnt) as u64,
                        decoded: c.data.len() as u64,
                    });
                }
                TypeValue::Bytes(c.take(cnt, FMT)?.to_vec())
            } else {
                let need = cnt.checked_mul(prim_sz as usize).ok_or_else(|| {
                    ArchiveError::IntegerOverflow {
                        format: FMT,
                        detail: "primitive array byte size overflow".to_string(),
                    }
                })?;
                if need > c.remaining() || cnt > MAX_OBJECT_ARRAY_LEN {
                    return Err(ArchiveError::CorruptData {
                        format: FMT,
                        detail: format!("array count {cnt} exceeds payload ({})", c.remaining()),
                    });
                }
                let mut items = Vec::with_capacity(cnt);
                for _ in 0..cnt {
                    items.push(prim.read(c)?);
                }
                TypeValue::Array(items)
            }
        } else {
            if cnt > c.remaining() || cnt > MAX_OBJECT_ARRAY_LEN {
                return Err(ArchiveError::CorruptData {
                    format: FMT,
                    detail: format!(
                        "composite array count {cnt} exceeds remaining bytes ({})",
                        c.remaining()
                    ),
                });
            }
            let mut items = Vec::with_capacity(cnt);
            for _ in 0..cnt {
                items.push(read_type_value(c, el, depth + 1)?);
            }
            TypeValue::Array(items)
        };
        if (arr.meta_flag & TREE_FLAG_ALIGN) != 0 {
            c.align4();
        }
        out
    } else if node.type_name == "TypelessData" {
        let cnt = c.read_i32(FMT)?;
        if cnt < 0 || (cnt as usize) > c.remaining() {
            return Err(ArchiveError::CorruptData {
                format: FMT,
                detail: format!("invalid TypelessData length {cnt}"),
            });
        }
        TypeValue::Bytes(c.take(cnt as usize, FMT)?.to_vec())
    } else {
        let mut fields = Vec::with_capacity(node.kids.len());
        for kid in &node.kids {
            let v = read_type_value(c, kid, depth + 1)?;
            fields.push((kid.name.clone(), v));
        }
        TypeValue::Struct(fields)
    };

    if (node.meta_flag & TREE_FLAG_ALIGN) != 0 {
        c.align4();
    }
    Ok(val)
}

// ---------------------------------------------------------------------------
// Built-in Unity TypeTree layouts (`KNOWN_TREES` ported from `unityfs.py`)
// ---------------------------------------------------------------------------

fn split_top(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '<' | '(' => depth += 1,
            '>' | ')' => depth -= 1,
            c if c == sep && depth == 0 => {
                out.push(&s[start..idx]);
                start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// Parses a compact struct layout string (matching `packer/unityfs.py:tree_from_layout`)
/// into a [`TypeTreeNode`] tree.
pub fn tree_from_layout(root: &str, layout: &str) -> Result<TypeTreeNode, ArchiveError> {
    let mut structs: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    for line in layout.trim().lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (name, body) = line
            .split_once(": ")
            .ok_or_else(|| ArchiveError::CorruptData {
                format: "TypeTreeLayout",
                detail: format!("missing ': ' in line: {line}"),
            })?;
        let mut fields = Vec::new();
        for f in body.split("; ") {
            let (ft, fnm) = f
                .rsplit_once(' ')
                .ok_or_else(|| ArchiveError::CorruptData {
                    format: "TypeTreeLayout",
                    detail: format!("invalid field '{f}' in {name}"),
                })?;
            fields.push((ft, fnm));
        }
        structs.insert(name, fields);
    }

    fn build_node(
        t_in: &str,
        name: &str,
        structs: &BTreeMap<&str, Vec<(&str, &str)>>,
        depth: usize,
    ) -> Result<TypeTreeNode, ArchiveError> {
        if depth > MAX_TREE_DEPTH {
            return Err(ArchiveError::CyclicStructure {
                format: "TypeTreeLayout",
                detail: format!("recursive layout at {t_in}"),
            });
        }
        let mut t = t_in;
        let mut flags = 0u32;
        if let Some(stripped) = t.strip_suffix('!') {
            t = stripped;
            flags = TREE_FLAG_ALIGN;
        }
        let mut arr_align = TREE_FLAG_ALIGN;
        if let Some(stripped) = t.strip_suffix('~') {
            t = stripped;
            arr_align = 0;
        }
        let make_array = |el: TypeTreeNode| TypeTreeNode {
            type_name: "Array".to_string(),
            name: "Array".to_string(),
            byte_size: -1,
            meta_flag: arr_align,
            kids: vec![
                TypeTreeNode {
                    type_name: "int".to_string(),
                    name: "size".to_string(),
                    byte_size: 4,
                    meta_flag: 0,
                    kids: Vec::new(),
                },
                el,
            ],
        };

        if t == "string" {
            Ok(TypeTreeNode {
                type_name: "string".to_string(),
                name: name.to_string(),
                byte_size: -1,
                meta_flag: flags,
                kids: vec![make_array(TypeTreeNode {
                    type_name: "char".to_string(),
                    name: "data".to_string(),
                    byte_size: 1,
                    meta_flag: 0,
                    kids: Vec::new(),
                })],
            })
        } else if t.starts_with("vector<")
            || t.starts_with("map<")
            || t.starts_with("staticvector<")
        {
            let (kind, rest) = t.split_once('<').expect("checked");
            let inner = rest
                .strip_suffix('>')
                .ok_or_else(|| ArchiveError::CorruptData {
                    format: "TypeTreeLayout",
                    detail: format!("unclosed '<' in {t}"),
                })?;
            let (el_name, el_type) =
                inner
                    .split_once(':')
                    .ok_or_else(|| ArchiveError::CorruptData {
                        format: "TypeTreeLayout",
                        detail: format!("missing ':' in {t}"),
                    })?;
            Ok(TypeTreeNode {
                type_name: kind.to_string(),
                name: name.to_string(),
                byte_size: -1,
                meta_flag: flags,
                kids: vec![make_array(build_node(
                    el_type,
                    el_name,
                    structs,
                    depth + 1,
                )?)],
            })
        } else if let Some(inner) = t.strip_prefix("pair(").and_then(|s| s.strip_suffix(')')) {
            let parts = split_top(inner, ',');
            if parts.len() != 2 {
                return Err(ArchiveError::CorruptData {
                    format: "TypeTreeLayout",
                    detail: format!("pair() requires 2 parts in {t}"),
                });
            }
            Ok(TypeTreeNode {
                type_name: "pair".to_string(),
                name: name.to_string(),
                byte_size: -1,
                meta_flag: flags,
                kids: vec![
                    build_node(parts[0], "first", structs, depth + 1)?,
                    build_node(parts[1], "second", structs, depth + 1)?,
                ],
            })
        } else if let Some(fields) = structs.get(t) {
            let mut kids = Vec::with_capacity(fields.len());
            for &(ft, fnm) in fields {
                kids.push(build_node(ft, fnm, structs, depth + 1)?);
            }
            Ok(TypeTreeNode {
                type_name: t.to_string(),
                name: name.to_string(),
                byte_size: -1,
                meta_flag: flags,
                kids,
            })
        } else if let Some((_, sz)) = PrimKind::from_type_name(t) {
            Ok(TypeTreeNode {
                type_name: t.to_string(),
                name: name.to_string(),
                byte_size: sz,
                meta_flag: flags,
                kids: Vec::new(),
            })
        } else {
            Err(ArchiveError::CorruptData {
                format: "TypeTreeLayout",
                detail: format!("unknown type '{t}'"),
            })
        }
    }

    build_node(root, "Base", &structs, 0)
}

fn hex16(s: &str) -> [u8; 16] {
    let mut out = [0u8; 16];
    let bytes = s.as_bytes();
    assert_eq!(bytes.len(), 32);
    for i in 0..16 {
        let hi = (bytes[i * 2] as char).to_digit(16).expect("hex") as u8;
        let lo = (bytes[i * 2 + 1] as char).to_digit(16).expect("hex") as u8;
        out[i] = (hi << 4) | lo;
    }
    out
}

fn build_known_trees() -> TypeTreeCache {
    let hash_bytes: String = (0..16)
        .map(|i| format!("UInt8 bytes[{i}]"))
        .collect::<Vec<_>>()
        .join("; ");
    let rt_blends: String = (0..8)
        .map(|i| format!("SerializedShaderRTBlendState rtBlend{i}"))
        .collect::<Vec<_>>()
        .join("; ");

    let shader_common = format!(
        "\
SerializedTextureProperty: string m_DefaultName; int m_TexDim
SerializedProperty: string m_Name; string m_Description; vector<data:string> m_Attributes; int m_Type; unsigned int m_Flags; float m_DefValue[0]; float m_DefValue[1]; float m_DefValue[2]; float m_DefValue[3]; SerializedTextureProperty m_DefTexture
SerializedProperties: vector<data:SerializedProperty> m_Props
Hash128: {hash_bytes}
SerializedShaderFloatValue: float val; string name
SerializedShaderRTBlendState: SerializedShaderFloatValue srcBlend; SerializedShaderFloatValue destBlend; SerializedShaderFloatValue srcBlendAlpha; SerializedShaderFloatValue destBlendAlpha; SerializedShaderFloatValue blendOp; SerializedShaderFloatValue blendOpAlpha; SerializedShaderFloatValue colMask
SerializedStencilOp: SerializedShaderFloatValue pass; SerializedShaderFloatValue fail; SerializedShaderFloatValue zFail; SerializedShaderFloatValue comp
SerializedShaderVectorValue: SerializedShaderFloatValue x; SerializedShaderFloatValue y; SerializedShaderFloatValue z; SerializedShaderFloatValue w; string name
SerializedTagMap: map<data:pair(string,string)>~ tags
SerializedShaderState: string m_Name; {rt_blends}; bool! rtSeparateBlend; SerializedShaderFloatValue zClip; SerializedShaderFloatValue zTest; SerializedShaderFloatValue zWrite; SerializedShaderFloatValue culling; SerializedShaderFloatValue conservative; SerializedShaderFloatValue offsetFactor; SerializedShaderFloatValue offsetUnits; SerializedShaderFloatValue alphaToMask; SerializedStencilOp stencilOp; SerializedStencilOp stencilOpFront; SerializedStencilOp stencilOpBack; SerializedShaderFloatValue stencilReadMask; SerializedShaderFloatValue stencilWriteMask; SerializedShaderFloatValue stencilRef; SerializedShaderFloatValue fogStart; SerializedShaderFloatValue fogEnd; SerializedShaderFloatValue fogDensity; SerializedShaderVectorValue fogColor; int fogMode; int gpuProgramID; SerializedTagMap m_Tags; int m_LOD; bool! lighting
ShaderBindChannel: SInt8 source; SInt8 target
ParserBindChannels: vector<data:ShaderBindChannel>! m_Channels; int m_SourceMap
VectorParameter: int m_NameIndex; int m_Index; int m_ArraySize; SInt8 m_Type; SInt8! m_Dim
MatrixParameter: int m_NameIndex; int m_Index; int m_ArraySize; SInt8 m_Type; SInt8! m_RowCount
TextureParameter: int m_NameIndex; int m_Index; int m_SamplerIndex; bool m_MultiSampled; SInt8! m_Dim
BufferBinding: int m_NameIndex; int m_Index; int m_ArraySize
StructParameter: int m_NameIndex; int m_Index; int m_ArraySize; int m_StructSize; vector<data:VectorParameter> m_VectorMembers; vector<data:MatrixParameter> m_MatrixMembers
ConstantBuffer: int m_NameIndex; vector<data:MatrixParameter> m_MatrixParams; vector<data:VectorParameter> m_VectorParams; vector<data:StructParameter> m_StructParams; int m_Size; bool! m_IsPartialCB
UAVParameter: int m_NameIndex; int m_Index; int m_OriginalIndex
SamplerParameter: unsigned int sampler; int bindPoint
SerializedProgramParameters: vector<data:VectorParameter> m_VectorParams; vector<data:MatrixParameter> m_MatrixParams; vector<data:TextureParameter> m_TextureParams; vector<data:BufferBinding> m_BufferParams; vector<data:ConstantBuffer> m_ConstantBuffers; vector<data:BufferBinding> m_ConstantBufferBindings; vector<data:UAVParameter> m_UAVParams; vector<data:SamplerParameter> m_Samplers
"
    );

    let shader_2022_3 = format!(
        "{shader_common}SerializedSubProgram: unsigned int m_BlobIndex; ParserBindChannels m_Channels; vector<data:UInt16> m_KeywordIndices; SInt8 m_ShaderHardwareTier; SInt8! m_GpuProgramType; SerializedProgramParameters m_Parameters; SInt64 m_ShaderRequirements
SerializedPlayerSubProgram: unsigned int m_BlobIndex; vector<data:UInt16> m_KeywordIndices; SInt64 m_ShaderRequirements; SInt8! m_GpuProgramType
SerializedProgram: vector<data:SerializedSubProgram> m_SubPrograms; vector<data:vector<data:SerializedPlayerSubProgram>> m_PlayerSubPrograms; vector<data:vector<data:unsigned int>> m_ParameterBlobIndices; SerializedProgramParameters m_CommonParameters; vector<data:UInt16> m_SerializedKeywordStateMask
SerializedPass: vector<data:Hash128> m_EditorDataHash; vector<data:UInt8> m_Platforms; map<data:pair(string,int)>~ m_NameIndices; int m_Type; SerializedShaderState m_State; unsigned int m_ProgramMask; SerializedProgram progVertex; SerializedProgram progFragment; SerializedProgram progGeometry; SerializedProgram progHull; SerializedProgram progDomain; SerializedProgram progRayTracing; bool m_HasInstancingVariant; bool! m_HasProceduralInstancingVariant; string m_UseName; string m_Name; string m_TextureName; SerializedTagMap m_Tags
SerializedSubShader: vector<data:SerializedPass> m_Passes; SerializedTagMap m_Tags; int m_LOD
SerializedShaderDependency: string from; string to
SerializedCustomEditorForRenderPipeline: string customEditorName; string renderPipelineType
SerializedShader: SerializedProperties m_PropInfo; vector<data:SerializedSubShader> m_SubShaders; vector<data:string> m_KeywordNames; vector<data:UInt8> m_KeywordFlags; string m_Name; string m_CustomEditorName; string m_FallbackName; vector<data:SerializedShaderDependency> m_Dependencies; vector<data:SerializedCustomEditorForRenderPipeline> m_CustomEditorForRenderPipelines; bool! m_DisableNoSubshadersMessage
PPtr<Shader>: int m_FileID; SInt64 m_PathID
PPtr<Texture>: int m_FileID; SInt64 m_PathID
Shader: string m_Name; SerializedShader m_ParsedForm; vector<data:unsigned int> platforms; vector<data:vector<data:unsigned int>> offsets; vector<data:vector<data:unsigned int>> compressedLengths; vector<data:vector<data:unsigned int>> decompressedLengths; vector<data:UInt8> compressedBlob; vector<data:unsigned int> stageCounts; vector<data:PPtr<Shader>> m_Dependencies; map<data:pair(string,PPtr<Texture>)>~ m_NonModifiableTextures; bool! m_ShaderIsBaked
"
    );

    let shader_6000_0 = format!(
        "{}GUID: unsigned int data[0]; unsigned int data[1]; unsigned int data[2]; unsigned int data[3]\n",
        shader_2022_3
            .replace(
                "vector<data:Hash128> m_EditorDataHash; vector<data:UInt8> m_Platforms; ",
                ""
            )
            .replace(
                "bool! m_ShaderIsBaked\n",
                "bool! m_ShaderIsBaked; GUID m_AssetGUID\n"
            )
    );

    let shader_2020_3 = format!(
        "{shader_common}SerializedSubProgram: unsigned int m_BlobIndex; ParserBindChannels m_Channels; vector<data:UInt16> m_GlobalKeywordIndices; vector<data:UInt16> m_LocalKeywordIndices; SInt8 m_ShaderHardwareTier; SInt8! m_GpuProgramType; SerializedProgramParameters m_Parameters; int m_ShaderRequirements
SerializedProgram: vector<data:SerializedSubProgram> m_SubPrograms; SerializedProgramParameters m_CommonParameters
SerializedPass: vector<data:Hash128> m_EditorDataHash; vector<data:UInt8> m_Platforms; vector<data:UInt16> m_LocalKeywordMask; vector<data:UInt16> m_GlobalKeywordMask; map<data:pair(string,int)>~ m_NameIndices; int m_Type; SerializedShaderState m_State; unsigned int m_ProgramMask; SerializedProgram progVertex; SerializedProgram progFragment; SerializedProgram progGeometry; SerializedProgram progHull; SerializedProgram progDomain; SerializedProgram progRayTracing; bool m_HasInstancingVariant; bool! m_HasProceduralInstancingVariant; string m_UseName; string m_Name; string m_TextureName; SerializedTagMap m_Tags
SerializedSubShader: vector<data:SerializedPass> m_Passes; SerializedTagMap m_Tags; int m_LOD
SerializedShaderDependency: string from; string to
SerializedShader: SerializedProperties m_PropInfo; vector<data:SerializedSubShader> m_SubShaders; string m_Name; string m_CustomEditorName; string m_FallbackName; vector<data:SerializedShaderDependency> m_Dependencies; bool! m_DisableNoSubshadersMessage
PPtr<Shader>: int m_FileID; SInt64 m_PathID
PPtr<Texture>: int m_FileID; SInt64 m_PathID
Shader: string m_Name; SerializedShader m_ParsedForm; vector<data:unsigned int> platforms; vector<data:vector<data:unsigned int>> offsets; vector<data:vector<data:unsigned int>> compressedLengths; vector<data:vector<data:unsigned int>> decompressedLengths; vector<data:UInt8> compressedBlob; vector<data:PPtr<Shader>> m_Dependencies; map<data:pair(string,PPtr<Texture>)>~ m_NonModifiableTextures; bool! m_ShaderIsBaked
"
    );

    let shader_2021_2 = format!(
        "{shader_common}SerializedSubProgram: unsigned int m_BlobIndex; ParserBindChannels m_Channels; vector<data:UInt16> m_KeywordIndices; SInt8 m_ShaderHardwareTier; SInt8! m_GpuProgramType; SerializedProgramParameters m_Parameters; SInt64 m_ShaderRequirements
SerializedProgram: vector<data:SerializedSubProgram> m_SubPrograms; SerializedProgramParameters m_CommonParameters
SerializedPass: vector<data:Hash128> m_EditorDataHash; vector<data:UInt8> m_Platforms; map<data:pair(string,int)>~ m_NameIndices; int m_Type; SerializedShaderState m_State; unsigned int m_ProgramMask; SerializedProgram progVertex; SerializedProgram progFragment; SerializedProgram progGeometry; SerializedProgram progHull; SerializedProgram progDomain; SerializedProgram progRayTracing; bool m_HasInstancingVariant; bool! m_HasProceduralInstancingVariant; string m_UseName; string m_Name; string m_TextureName; SerializedTagMap m_Tags; vector<data:UInt16> m_SerializedKeywordStateMask
SerializedSubShader: vector<data:SerializedPass> m_Passes; SerializedTagMap m_Tags; int m_LOD
SerializedShaderDependency: string from; string to
SerializedCustomEditorForRenderPipeline: string customEditorName; string renderPipelineType
SerializedShader: SerializedProperties m_PropInfo; vector<data:SerializedSubShader> m_SubShaders; vector<data:string> m_KeywordNames; vector<data:UInt8> m_KeywordFlags; string m_Name; string m_CustomEditorName; string m_FallbackName; vector<data:SerializedShaderDependency> m_Dependencies; vector<data:SerializedCustomEditorForRenderPipeline> m_CustomEditorForRenderPipelines; bool! m_DisableNoSubshadersMessage
PPtr<Shader>: int m_FileID; SInt64 m_PathID
PPtr<Texture>: int m_FileID; SInt64 m_PathID
Shader: string m_Name; SerializedShader m_ParsedForm; vector<data:unsigned int> platforms; vector<data:vector<data:unsigned int>> offsets; vector<data:vector<data:unsigned int>> compressedLengths; vector<data:vector<data:unsigned int>> decompressedLengths; vector<data:UInt8> compressedBlob; vector<data:PPtr<Shader>> m_Dependencies; map<data:pair(string,PPtr<Texture>)>~ m_NonModifiableTextures; bool! m_ShaderIsBaked
"
    );

    let shader_2021_3 = shader_2021_2
        .replace(
            "SerializedProgram: vector<data:SerializedSubProgram> m_SubPrograms; SerializedProgramParameters m_CommonParameters\n",
            "SerializedPlayerSubProgram: unsigned int m_BlobIndex; vector<data:UInt16> m_KeywordIndices; SInt64 m_ShaderRequirements; SInt8! m_GpuProgramType\nSerializedProgram: vector<data:SerializedSubProgram> m_SubPrograms; vector<data:vector<data:SerializedPlayerSubProgram>> m_PlayerSubPrograms; vector<data:vector<data:unsigned int>> m_ParameterBlobIndices; SerializedProgramParameters m_CommonParameters\n",
        )
        .replace(
            "vector<data:UInt8> compressedBlob; vector<data:PPtr<Shader>> m_Dependencies",
            "vector<data:UInt8> compressedBlob; vector<data:unsigned int> stageCounts; vector<data:PPtr<Shader>> m_Dependencies",
        );

    let shader_2018_3 = format!(
        "\
SerializedTextureProperty: string m_DefaultName; int m_TexDim
SerializedProperty: string m_Name; string m_Description; vector<data:string> m_Attributes; int m_Type; unsigned int m_Flags; float m_DefValue[0]; float m_DefValue[1]; float m_DefValue[2]; float m_DefValue[3]; SerializedTextureProperty m_DefTexture
SerializedProperties: vector<data:SerializedProperty> m_Props
SerializedShaderFloatValue: float val; string name
SerializedShaderRTBlendState: SerializedShaderFloatValue srcBlend; SerializedShaderFloatValue destBlend; SerializedShaderFloatValue srcBlendAlpha; SerializedShaderFloatValue destBlendAlpha; SerializedShaderFloatValue blendOp; SerializedShaderFloatValue blendOpAlpha; SerializedShaderFloatValue colMask
SerializedStencilOp: SerializedShaderFloatValue pass; SerializedShaderFloatValue fail; SerializedShaderFloatValue zFail; SerializedShaderFloatValue comp
SerializedShaderVectorValue: SerializedShaderFloatValue x; SerializedShaderFloatValue y; SerializedShaderFloatValue z; SerializedShaderFloatValue w; string name
SerializedTagMap: map<data:pair(string,string)>~ tags
SerializedShaderState: string m_Name; {rt_blends}; bool! rtSeparateBlend; SerializedShaderFloatValue zClip; SerializedShaderFloatValue zTest; SerializedShaderFloatValue zWrite; SerializedShaderFloatValue culling; SerializedShaderFloatValue offsetFactor; SerializedShaderFloatValue offsetUnits; SerializedShaderFloatValue alphaToMask; SerializedStencilOp stencilOp; SerializedStencilOp stencilOpFront; SerializedStencilOp stencilOpBack; SerializedShaderFloatValue stencilReadMask; SerializedShaderFloatValue stencilWriteMask; SerializedShaderFloatValue stencilRef; SerializedShaderFloatValue fogStart; SerializedShaderFloatValue fogEnd; SerializedShaderFloatValue fogDensity; SerializedShaderVectorValue fogColor; int fogMode; int gpuProgramID; SerializedTagMap m_Tags; int m_LOD; bool! lighting
ShaderBindChannel: SInt8 source; SInt8 target
ParserBindChannels: vector<data:ShaderBindChannel>! m_Channels; int m_SourceMap
VectorParameter: int m_NameIndex; int m_Index; int m_ArraySize; SInt8 m_Type; SInt8! m_Dim
MatrixParameter: int m_NameIndex; int m_Index; int m_ArraySize; SInt8 m_Type; SInt8! m_RowCount
TextureParameter: int m_NameIndex; int m_Index; int m_SamplerIndex; bool m_MultiSampled; SInt8! m_Dim
BufferBinding: int m_NameIndex; int m_Index
StructParameter: int m_NameIndex; int m_Index; int m_ArraySize; int m_StructSize; vector<data:VectorParameter> m_VectorMembers; vector<data:MatrixParameter> m_MatrixMembers
ConstantBuffer: int m_NameIndex; vector<data:MatrixParameter> m_MatrixParams; vector<data:VectorParameter> m_VectorParams; vector<data:StructParameter> m_StructParams; int m_Size
UAVParameter: int m_NameIndex; int m_Index; int m_OriginalIndex
SamplerParameter: unsigned int sampler; int bindPoint
SerializedSubProgram: unsigned int m_BlobIndex; ParserBindChannels m_Channels; vector<data:UInt16> m_KeywordIndices; SInt8 m_ShaderHardwareTier; SInt8! m_GpuProgramType; vector<data:VectorParameter> m_VectorParams; vector<data:MatrixParameter> m_MatrixParams; vector<data:TextureParameter> m_TextureParams; vector<data:BufferBinding> m_BufferParams; vector<data:ConstantBuffer> m_ConstantBuffers; vector<data:BufferBinding> m_ConstantBufferBindings; vector<data:UAVParameter> m_UAVParams; vector<data:SamplerParameter> m_Samplers; int m_ShaderRequirements
SerializedProgram: vector<data:SerializedSubProgram> m_SubPrograms
SerializedPass: map<data:pair(string,int)>~ m_NameIndices; int m_Type; SerializedShaderState m_State; unsigned int m_ProgramMask; SerializedProgram progVertex; SerializedProgram progFragment; SerializedProgram progGeometry; SerializedProgram progHull; SerializedProgram progDomain; bool m_HasInstancingVariant; bool! m_HasProceduralInstancingVariant; string m_UseName; string m_Name; string m_TextureName; SerializedTagMap m_Tags
SerializedSubShader: vector<data:SerializedPass> m_Passes; SerializedTagMap m_Tags; int m_LOD
SerializedShaderDependency: string from; string to
SerializedShader: SerializedProperties m_PropInfo; vector<data:SerializedSubShader> m_SubShaders; string m_Name; string m_CustomEditorName; string m_FallbackName; vector<data:SerializedShaderDependency> m_Dependencies; bool! m_DisableNoSubshadersMessage
PPtr<Shader>: int m_FileID; SInt64 m_PathID
PPtr<Texture>: int m_FileID; SInt64 m_PathID
Shader: string m_Name; SerializedShader m_ParsedForm; vector<data:unsigned int> platforms; vector<data:unsigned int> offsets; vector<data:unsigned int> compressedLengths; vector<data:unsigned int> decompressedLengths; vector<data:UInt8> compressedBlob; vector<data:PPtr<Shader>> m_Dependencies; map<data:pair(string,PPtr<Texture>)>~ m_NonModifiableTextures; bool! m_ShaderIsBaked
"
    );

    let shader_5_6 = "\
SerializedTextureProperty: string m_DefaultName; int m_TexDim
SerializedProperty: string m_Name; string m_Description; vector<data:string>~ m_Attributes; int m_Type; unsigned int m_Flags; float m_DefValue[0]; float m_DefValue[1]; float m_DefValue[2]; float m_DefValue[3]; SerializedTextureProperty m_DefTexture
SerializedProperties: vector<data:SerializedProperty>~ m_Props
SerializedShaderFloatValue: float val; string name
SerializedShaderRTBlendState: SerializedShaderFloatValue srcBlend; SerializedShaderFloatValue destBlend; SerializedShaderFloatValue srcBlendAlpha; SerializedShaderFloatValue destBlendAlpha; SerializedShaderFloatValue blendOp; SerializedShaderFloatValue blendOpAlpha; SerializedShaderFloatValue colMask
SerializedStencilOp: SerializedShaderFloatValue pass; SerializedShaderFloatValue fail; SerializedShaderFloatValue zFail; SerializedShaderFloatValue comp
SerializedShaderVectorValue: SerializedShaderFloatValue x; SerializedShaderFloatValue y; SerializedShaderFloatValue z; SerializedShaderFloatValue w; string name
SerializedTagMap: map<data:pair(string,string)>~ tags
SerializedShaderState: string m_Name; SerializedShaderRTBlendState rtBlend0; SerializedShaderRTBlendState rtBlend1; SerializedShaderRTBlendState rtBlend2; SerializedShaderRTBlendState rtBlend3; SerializedShaderRTBlendState rtBlend4; SerializedShaderRTBlendState rtBlend5; SerializedShaderRTBlendState rtBlend6; SerializedShaderRTBlendState rtBlend7; bool! rtSeparateBlend; SerializedShaderFloatValue zTest; SerializedShaderFloatValue zWrite; SerializedShaderFloatValue culling; SerializedShaderFloatValue offsetFactor; SerializedShaderFloatValue offsetUnits; SerializedShaderFloatValue alphaToMask; SerializedStencilOp stencilOp; SerializedStencilOp stencilOpFront; SerializedStencilOp stencilOpBack; SerializedShaderFloatValue stencilReadMask; SerializedShaderFloatValue stencilWriteMask; SerializedShaderFloatValue stencilRef; SerializedShaderFloatValue fogStart; SerializedShaderFloatValue fogEnd; SerializedShaderFloatValue fogDensity; SerializedShaderVectorValue fogColor; int fogMode; int gpuProgramID; SerializedTagMap m_Tags; int m_LOD; bool! lighting
ShaderBindChannel: SInt8 source; SInt8 target
ParserBindChannels: vector<data:ShaderBindChannel>~! m_Channels; int m_SourceMap
VectorParameter: int m_NameIndex; int m_Index; int m_ArraySize; SInt8 m_Type; SInt8! m_Dim
MatrixParameter: int m_NameIndex; int m_Index; int m_ArraySize; SInt8 m_Type; SInt8! m_RowCount
TextureParameter: int m_NameIndex; int m_Index; int m_SamplerIndex; SInt8! m_Dim
BufferBinding: int m_NameIndex; int m_Index
ConstantBuffer: int m_NameIndex; vector<data:MatrixParameter>~ m_MatrixParams; vector<data:VectorParameter>~ m_VectorParams; int m_Size
UAVParameter: int m_NameIndex; int m_Index; int m_OriginalIndex
SerializedSubProgram: unsigned int m_BlobIndex; ParserBindChannels m_Channels; vector<data:UInt16>~ m_KeywordIndices; SInt8 m_ShaderHardwareTier; SInt8! m_GpuProgramType; vector<data:VectorParameter>~ m_VectorParams; vector<data:MatrixParameter>~ m_MatrixParams; vector<data:TextureParameter>~ m_TextureParams; vector<data:BufferBinding>~ m_BufferParams; vector<data:ConstantBuffer>~ m_ConstantBuffers; vector<data:BufferBinding>~ m_ConstantBufferBindings; vector<data:UAVParameter>~ m_UAVParams
SerializedProgram: vector<data:SerializedSubProgram>~ m_SubPrograms
SerializedPass: map<data:pair(string,int)>~ m_NameIndices; int m_Type; SerializedShaderState m_State; unsigned int m_ProgramMask; SerializedProgram progVertex; SerializedProgram progFragment; SerializedProgram progGeometry; SerializedProgram progHull; SerializedProgram progDomain; bool! m_HasInstancingVariant; string m_UseName; string m_Name; string m_TextureName; SerializedTagMap m_Tags
SerializedSubShader: vector<data:SerializedPass>~ m_Passes; SerializedTagMap m_Tags; int m_LOD
SerializedShaderDependency: string from; string to
SerializedShader: SerializedProperties m_PropInfo; vector<data:SerializedSubShader> m_SubShaders; string m_Name; string m_CustomEditorName; string m_FallbackName; vector<data:SerializedShaderDependency> m_Dependencies; bool! m_DisableNoSubshadersMessage
PPtr<Shader>: int m_FileID; SInt64 m_PathID
Shader: string m_Name; SerializedShader m_ParsedForm; vector<data:unsigned int>~ platforms; vector<data:unsigned int>~ offsets; vector<data:unsigned int>~ compressedLengths; vector<data:unsigned int>~ decompressedLengths; vector<data:UInt8> compressedBlob; vector<data:PPtr<Shader>>~ m_Dependencies; bool! m_ShaderIsBaked";

    let shader_2017_4 = shader_2018_3
        .replace(
            "bool m_HasInstancingVariant; bool! m_HasProceduralInstancingVariant",
            "bool! m_HasInstancingVariant",
        )
        .replace(
            "; map<data:pair(string,PPtr<Texture>)>~ m_NonModifiableTextures",
            "",
        );

    let shader_2019_4 = shader_2018_3
        .replace(
            "vector<data:UInt16> m_KeywordIndices",
            "vector<data:UInt16> m_GlobalKeywordIndices; vector<data:UInt16> m_LocalKeywordIndices",
        )
        .replace(
            "SerializedProgram progDomain; bool",
            "SerializedProgram progDomain; SerializedProgram progRayTracing; bool",
        )
        .replace(
            "vector<data:unsigned int> offsets; vector<data:unsigned int> compressedLengths; vector<data:unsigned int> decompressedLengths",
            "vector<data:vector<data:unsigned int>> offsets; vector<data:vector<data:unsigned int>> compressedLengths; vector<data:vector<data:unsigned int>> decompressedLengths",
        );

    let shader_2019_2 = shader_2019_4
        .replace(
            "SerializedProgram progDomain; SerializedProgram progRayTracing; bool",
            "SerializedProgram progDomain; bool",
        )
        .replace(
            "vector<data:vector<data:unsigned int>> offsets; vector<data:vector<data:unsigned int>> compressedLengths; vector<data:vector<data:unsigned int>> decompressedLengths",
            "vector<data:unsigned int> offsets; vector<data:unsigned int> compressedLengths; vector<data:unsigned int> decompressedLengths",
        );

    let shader_2020_1 = shader_2019_4
        .replace(
            "SerializedShaderFloatValue culling; ",
            "SerializedShaderFloatValue culling; SerializedShaderFloatValue conservative; ",
        )
        .replace(
            "BufferBinding: int m_NameIndex; int m_Index\n",
            "BufferBinding: int m_NameIndex; int m_Index; int m_ArraySize\n",
        );

    let compute_2022_3 = "\
ComputeShaderResource: string name; string generatedName; int bindPoint; int samplerBindPoint; int texDimension
ComputeShaderBuiltinSampler: unsigned int sampler; int bindPoint
ComputeShaderKernel: vector<data:unsigned int> cbVariantIndices; vector<data:ComputeShaderResource> cbs; vector<data:ComputeShaderResource> textures; vector<data:ComputeShaderBuiltinSampler> builtinSamplers; vector<data:ComputeShaderResource> inBuffers; vector<data:ComputeShaderResource> outBuffers; vector<data:UInt8> code; vector<data:unsigned int>~ threadGroupSize; SInt64 requirements
ComputeShaderKernelParent: string name; vector<data:ComputeShaderKernel> uniqueVariants; vector<data:pair(string,unsigned int)> variantIndices; vector<data:string> globalKeywords; vector<data:string> localKeywords; vector<data:string> dynamicKeywords
ComputeShaderParam: string name; int type; unsigned int offset; unsigned int arraySize; unsigned int rowCount; unsigned int colCount
ComputeShaderCB: string name; int byteSize; vector<data:ComputeShaderParam> params
ComputeShaderPlatformVariant: int targetRenderer; int targetLevel; vector<data:ComputeShaderKernelParent> kernels; vector<data:ComputeShaderCB> constantBuffers; bool! resourcesResolved
ComputeShader: string m_Name; vector<data:ComputeShaderPlatformVariant> variants
";
    let compute_2021_3 = compute_2022_3
        .replace(
            "vector<data:ComputeShaderKernel> uniqueVariants; vector<data:pair(string,unsigned int)> variantIndices",
            "map<data:pair(string,ComputeShaderKernel)>~ variantMap",
        )
        .replace("; vector<data:string> dynamicKeywords", "")
        .replace(
            "vector<data:unsigned int>~ threadGroupSize",
            "staticvector<data:unsigned int>~ threadGroupSize",
        );
    let compute_2020_3 = compute_2021_3.replace("; SInt64 requirements", "");
    let compute_2020_1 = compute_2020_3.replace(
        "vector<data:string> globalKeywords; vector<data:string> localKeywords",
        "vector<data:string> validKeywords",
    );
    let compute_2019_4 = "\
ComputeShaderResource: string name; string generatedName; int bindPoint; int samplerBindPoint; int texDimension
ComputeShaderBuiltinSampler: unsigned int sampler; int bindPoint
ComputeShaderKernel: string name; vector<data:ComputeShaderResource> cbs; vector<data:ComputeShaderResource> textures; vector<data:ComputeShaderBuiltinSampler> builtinSamplers; vector<data:ComputeShaderResource> inBuffers; vector<data:ComputeShaderResource> outBuffers; vector<data:UInt8> code; staticvector<data:unsigned int>~ threadGroupSize
ComputeShaderParam: string name; int type; int offset; int arraySize; int rowCount; int colCount
ComputeShaderCB: string name; int byteSize; vector<data:ComputeShaderParam> params
ComputeShaderVariant: int targetRenderer; int targetLevel; vector<data:ComputeShaderKernel> kernels; vector<data:ComputeShaderCB> constantBuffers; bool! resourcesResolved
ComputeShader: string m_Name; vector<data:ComputeShaderVariant> variants
";
    let compute_2017_4 = format!(
        "{}ComputeBufferCounter: int bindpoint; int offset\n",
        compute_2019_4.replace(
            "int samplerBindPoint; int texDimension",
            "ComputeBufferCounter counter"
        )
    );
    let compute_6000_3 = compute_2022_3
        .replace("int texDimension", "int texDimension; int resType")
        .replace(
            "vector<data:unsigned int>~ threadGroupSize",
            "staticvector<data:unsigned int>~ threadGroupSize",
        );

    let entries: [(i32, &str, &str, &str); 20] = [
        (
            CLASS_SHADER,
            "a70f7abc6586fb35b3a0641aa81e9375",
            "Shader",
            shader_5_6,
        ),
        (
            CLASS_SHADER,
            "4496e93f2179252104401c8dda0a1751",
            "Shader",
            shader_5_6,
        ),
        (
            CLASS_SHADER,
            "ea424a5fc1e48db62144df956f9e1005",
            "Shader",
            &shader_2022_3,
        ),
        (
            CLASS_SHADER,
            "d8236c9bd87d85edb203acf352348124",
            "Shader",
            &shader_2021_2,
        ),
        (
            CLASS_SHADER,
            "f0c184272a05e54447e36366ec4876a6",
            "Shader",
            &shader_2021_3,
        ),
        (
            CLASS_SHADER,
            "2ec7223dce3af4232b14ae1441bd7999",
            "Shader",
            &shader_6000_0,
        ),
        (
            CLASS_SHADER,
            "a30e3dcf6c6d25153d6f64e5e41caf4e",
            "Shader",
            &shader_2020_3,
        ),
        (
            CLASS_SHADER,
            "31c1d774d30883c78dfe966a3fc76e7e",
            "Shader",
            &shader_2020_1,
        ),
        (
            CLASS_SHADER,
            "ed2a06ce7fb8203f6efb5ab5e0ce20d5",
            "Shader",
            &shader_2019_4,
        ),
        (
            CLASS_SHADER,
            "ba38e7fa8c2561e09fad219bd4b98f3b",
            "Shader",
            &shader_2019_2,
        ),
        (
            CLASS_SHADER,
            "8db760073e1392061e4a36995f0735af",
            "Shader",
            &shader_2018_3,
        ),
        (
            CLASS_SHADER,
            "266d53113fa30d2b858f2768f92eaa14",
            "Shader",
            &shader_2017_4,
        ),
        (
            CLASS_COMPUTE_SHADER,
            "43a0948a3f403068c0b31bff90ba0c9a",
            "ComputeShader",
            &compute_6000_3,
        ),
        (
            CLASS_COMPUTE_SHADER,
            "bfdf63ab0ce84d5a2c765ee560d90fe7",
            "ComputeShader",
            compute_2022_3,
        ),
        (
            CLASS_COMPUTE_SHADER,
            "abd9135b8ce83d043fef4e9ec7f53366",
            "ComputeShader",
            &compute_2021_3,
        ),
        (
            CLASS_COMPUTE_SHADER,
            "d0171b849bb064b2424893e7d4809be5",
            "ComputeShader",
            &compute_2020_3,
        ),
        (
            CLASS_COMPUTE_SHADER,
            "3560e48193e55f4b8f8a36657cb38b7f",
            "ComputeShader",
            &compute_2020_1,
        ),
        (
            CLASS_COMPUTE_SHADER,
            "1a95529ac2eb1a97cd9d2a4356bd722f",
            "ComputeShader",
            compute_2019_4,
        ),
        (
            CLASS_COMPUTE_SHADER,
            "781bfaa64a7e305b5de35905f0292fca",
            "ComputeShader",
            &compute_2017_4,
        ),
        (
            CLASS_COMPUTE_SHADER,
            "20291e020d10074c35d8286f5191593f",
            "ComputeShader",
            &compute_2017_4,
        ),
    ];

    let mut map = BTreeMap::new();
    for (cid, hash_hex, root, layout) in entries {
        let tree = tree_from_layout(root, layout).expect("built-in layout valid");
        map.insert((cid, hex16(hash_hex)), tree);
    }
    map
}

/// Returns a built-in Unity type tree for `(class_id, type_hash)` if known.
pub fn known_tree(class_id: i32, type_hash: &[u8; 16]) -> Option<&'static TypeTreeNode> {
    static KNOWN: OnceLock<TypeTreeCache> = OnceLock::new();
    KNOWN
        .get_or_init(build_known_trees)
        .get(&(class_id, *type_hash))
}

/// Parsed metadata of a Unity SerializedFile header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerializedFileHeader {
    pub metadata_size: u32,
    pub file_size: u64,
    pub version: u32,
    pub data_offset: u64,
    pub little_endian: bool,
    pub unity_version: String,
    pub target_platform: i32,
    pub enable_type_tree: bool,
}

/// One entry in a SerializedFile's type table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerializedType {
    pub class_id: i32,
    pub is_stripped: u8,
    pub script_type_index: i16,
    pub type_hash: [u8; 16],
    pub tree: Option<TypeTreeNode>,
}

/// One entry in a SerializedFile's object table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SerializedObjectMeta {
    pub path_id: i64,
    pub offset: u64,
    pub size: u32,
    pub type_index: usize,
}

/// Parsed SerializedFile (format 17..=22) metadata tables.
#[derive(Debug, Clone)]
pub struct SerializedFile {
    pub header: SerializedFileHeader,
    pub types: Vec<SerializedType>,
    pub objects: Vec<SerializedObjectMeta>,
}

impl SerializedFile {
    /// Parses SerializedFile metadata tables (`version 17..=22`).
    ///
    /// When `trees` is provided, embedded trees for matching `want_classes` (or all classes
    /// when `None`) are recorded into `trees`, and stripped types look up `trees` first and
    /// built-in `known_tree()` layouts second.
    pub fn parse(
        data: &[u8],
        common: &CommonStringTable,
        want_classes: Option<&[i32]>,
        mut trees: Option<&mut TypeTreeCache>,
    ) -> Result<Self, ArchiveError> {
        const FMT: &str = "SerializedFile";
        if data.len() < 20 {
            return Err(ArchiveError::TruncatedHeader {
                format: FMT,
                expected: 20,
                actual: data.len(),
            });
        }

        let mut msz = u32::from_be_bytes(data[0..4].try_into().expect("4 bytes"));
        let fsz32 = u32::from_be_bytes(data[4..8].try_into().expect("4 bytes"));
        let version = u32::from_be_bytes(data[8..12].try_into().expect("4 bytes"));
        let doff32 = u32::from_be_bytes(data[12..16].try_into().expect("4 bytes"));

        if !(17..=22).contains(&version) {
            return Err(ArchiveError::CorruptData {
                format: FMT,
                detail: format!("unsupported SerializedFile format {version}"),
            });
        }

        let le = match data[16] {
            0 => true,
            1 => false,
            other => {
                return Err(ArchiveError::CorruptData {
                    format: FMT,
                    detail: format!("invalid endianness byte {other}"),
                });
            }
        };

        let (file_size, data_offset, table_start) = if version >= 22 {
            if data.len() < 48 {
                return Err(ArchiveError::TruncatedHeader {
                    format: FMT,
                    expected: 48,
                    actual: data.len(),
                });
            }
            msz = u32::from_be_bytes(data[20..24].try_into().expect("4 bytes"));
            let fsz_i64 = i64::from_be_bytes(data[24..32].try_into().expect("8 bytes"));
            let doff_i64 = i64::from_be_bytes(data[32..40].try_into().expect("8 bytes"));
            if fsz_i64 < 0 || doff_i64 < 0 {
                return Err(ArchiveError::CorruptData {
                    format: FMT,
                    detail: format!("negative file_size/data_offset {fsz_i64}/{doff_i64}"),
                });
            }
            (fsz_i64 as u64, doff_i64 as u64, 48usize)
        } else {
            (fsz32 as u64, doff32 as u64, 20usize)
        };

        if file_size > data.len() as u64 || data_offset > file_size {
            return Err(ArchiveError::OutOfBounds {
                format: FMT,
                detail: format!(
                    "file_size={file_size}, data_offset={data_offset} out of bounds ({})",
                    data.len()
                ),
            });
        }

        let mut c = ByteCursor::new(data, table_start, le);
        let unity_version = c.read_cstr(FMT)?;
        let target_platform = c.read_i32(FMT)?;
        let enable_type_tree = c.read_u8(FMT)? != 0;
        let type_count = c.read_i32(FMT)?;
        if type_count < 0 || (type_count as usize) > 1_000_000 {
            return Err(ArchiveError::CorruptData {
                format: FMT,
                detail: format!("invalid type count {type_count}"),
            });
        }

        let mut types = Vec::with_capacity(type_count as usize);
        for _ in 0..type_count {
            let class_id = c.read_i32(FMT)?;
            let is_stripped = c.read_u8(FMT)?;
            let script_type_index = c.read_i16(FMT)?;
            if class_id == CLASS_MONO_BEHAVIOUR {
                c.take(16, FMT)?;
            }
            let type_hash: [u8; 16] = c.take(16, FMT)?.try_into().expect("16 bytes");

            let mut root = None;
            if enable_type_tree {
                let node_count = c.read_i32(FMT)?;
                let string_buf_len = c.read_i32(FMT)?;
                if node_count < 0 || string_buf_len < 0 {
                    return Err(ArchiveError::CorruptData {
                        format: FMT,
                        detail: format!("negative type tree counts {node_count}/{string_buf_len}"),
                    });
                }
                let node_stride = if version >= 19 { 32usize } else { 24usize };
                let nodes_bytes = (node_count as usize)
                    .checked_mul(node_stride)
                    .and_then(|x| x.checked_add(string_buf_len as usize))
                    .ok_or_else(|| ArchiveError::IntegerOverflow {
                        format: FMT,
                        detail: "type tree size overflow".to_string(),
                    })?;
                if nodes_bytes > c.remaining() {
                    return Err(ArchiveError::UnexpectedEof {
                        format: FMT,
                        expected: (c.pos + nodes_bytes) as u64,
                        decoded: data.len() as u64,
                    });
                }

                struct RawNode {
                    level: u8,
                    type_off: u32,
                    name_off: u32,
                    byte_size: i32,
                    meta_flag: u32,
                }

                let mut raw_nodes = Vec::with_capacity(node_count as usize);
                for _ in 0..node_count {
                    let _ver = c.read_u16(FMT)?;
                    let level = c.read_u8(FMT)?;
                    let _type_flags = c.read_u8(FMT)?;
                    let type_off = c.read_u32(FMT)?;
                    let name_off = c.read_u32(FMT)?;
                    let byte_size = c.read_i32(FMT)?;
                    let _index = c.read_i32(FMT)?;
                    let meta_flag = c.read_u32(FMT)?;
                    if version >= 19 {
                        let _ref_type_hash = c.read_u64(FMT)?;
                    }
                    raw_nodes.push(RawNode {
                        level,
                        type_off,
                        name_off,
                        byte_size,
                        meta_flag,
                    });
                }
                let str_buf = c.take(string_buf_len as usize, FMT)?;

                let resolve_str = |off: u32| -> Result<String, ArchiveError> {
                    if (off & 0x8000_0000) != 0 {
                        let key = off & 0x7FFF_FFFF;
                        Ok(common
                            .get(key)
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("?{key}")))
                    } else {
                        let idx = off as usize;
                        if idx >= str_buf.len() {
                            return Err(ArchiveError::OutOfBounds {
                                format: FMT,
                                detail: format!(
                                    "type tree string offset {idx} >= {}",
                                    str_buf.len()
                                ),
                            });
                        }
                        let (s, _) = parse_cstr(str_buf, idx, FMT)?;
                        Ok(s)
                    }
                };

                let mut stack: Vec<TypeTreeNode> = Vec::new();
                for rn in raw_nodes {
                    let lv = rn.level as usize;
                    if lv > stack.len() || lv > MAX_TREE_DEPTH {
                        return Err(ArchiveError::CorruptData {
                            format: FMT,
                            detail: format!("invalid type tree level {lv} (stack {})", stack.len()),
                        });
                    }
                    while stack.len() > lv {
                        let done = stack.pop().expect("len > lv");
                        if let Some(parent) = stack.last_mut() {
                            parent.kids.push(done);
                        } else {
                            root = Some(done);
                        }
                    }
                    stack.push(TypeTreeNode {
                        type_name: resolve_str(rn.type_off)?,
                        name: resolve_str(rn.name_off)?,
                        byte_size: rn.byte_size,
                        meta_flag: rn.meta_flag,
                        kids: Vec::new(),
                    });
                }
                while let Some(done) = stack.pop() {
                    if let Some(parent) = stack.last_mut() {
                        parent.kids.push(done);
                    } else {
                        root = Some(done);
                    }
                }

                if version >= 21 {
                    let dep_count = c.read_i32(FMT)?;
                    if dep_count < 0 {
                        return Err(ArchiveError::CorruptData {
                            format: FMT,
                            detail: format!("negative type dependency count {dep_count}"),
                        });
                    }
                    let dep_bytes = (dep_count as usize).checked_mul(4).ok_or_else(|| {
                        ArchiveError::IntegerOverflow {
                            format: FMT,
                            detail: "type dependency size overflow".to_string(),
                        }
                    })?;
                    c.take(dep_bytes, FMT)?;
                }

                if let (Some(tree_root), Some(cache)) = (&root, trees.as_deref_mut()) {
                    let wanted = want_classes.is_none_or(|w| w.contains(&class_id));
                    if wanted {
                        cache
                            .entry((class_id, type_hash))
                            .or_insert_with(|| tree_root.clone());
                    }
                }
            } else {
                if let Some(cache) = trees.as_deref()
                    && let Some(cached) = cache.get(&(class_id, type_hash))
                {
                    root = Some(cached.clone());
                }
                if root.is_none()
                    && let Some(known) = known_tree(class_id, &type_hash)
                {
                    root = Some(known.clone());
                }
            }

            types.push(SerializedType {
                class_id,
                is_stripped,
                script_type_index,
                type_hash,
                tree: root,
            });
        }

        let obj_count = c.read_i32(FMT)?;
        if obj_count < 0 || (obj_count as usize) > 10_000_000 {
            return Err(ArchiveError::CorruptData {
                format: FMT,
                detail: format!("invalid object count {obj_count}"),
            });
        }
        let mut objects = Vec::with_capacity((obj_count as usize).min(c.remaining() / 16));
        for _ in 0..obj_count {
            c.align4();
            let path_id = c.read_i64(FMT)?;
            let start_i64 = if version >= 22 {
                c.read_i64(FMT)?
            } else {
                c.read_u32(FMT)? as i64
            };
            let size = c.read_u32(FMT)?;
            let ti = c.read_i32(FMT)?;

            if start_i64 < 0 {
                return Err(ArchiveError::CorruptData {
                    format: FMT,
                    detail: format!("negative object offset {start_i64}"),
                });
            }
            if ti < 0 || (ti as usize) >= types.len() {
                return Err(ArchiveError::OutOfBounds {
                    format: FMT,
                    detail: format!("object type index {ti} out of range ({})", types.len()),
                });
            }
            let start = start_i64 as u64;
            let abs_end = data_offset
                .checked_add(start)
                .and_then(|x| x.checked_add(size as u64))
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: FMT,
                    detail: "object extent overflow".to_string(),
                })?;
            if abs_end > data.len() as u64 {
                return Err(ArchiveError::OutOfBounds {
                    format: FMT,
                    detail: format!(
                        "object {path_id} extent {abs_end} exceeds buffer {}",
                        data.len()
                    ),
                });
            }
            objects.push(SerializedObjectMeta {
                path_id,
                offset: start,
                size,
                type_index: ti as usize,
            });
        }

        Ok(Self {
            header: SerializedFileHeader {
                metadata_size: msz,
                file_size,
                version,
                data_offset,
                little_endian: le,
                unity_version,
                target_platform,
                enable_type_tree,
            },
            types,
            objects,
        })
    }

    pub fn object_slice<'a>(&self, data: &'a [u8], obj: &SerializedObjectMeta) -> &'a [u8] {
        let start = (self.header.data_offset + obj.offset) as usize;
        &data[start..start + obj.size as usize]
    }

    /// Decodes one object using its resolved type tree.
    pub fn read_object(
        &self,
        data: &[u8],
        obj: &SerializedObjectMeta,
    ) -> Result<TypeValue, ArchiveError> {
        let ty = &self.types[obj.type_index];
        let tree = ty.tree.as_ref().ok_or_else(|| ArchiveError::CorruptData {
            format: "SerializedFile",
            detail: format!(
                "class {} (type hash {}) has no type tree available",
                ty.class_id,
                hex_lower(&ty.type_hash)
            ),
        })?;
        let slice = self.object_slice(data, obj);
        let mut cursor = ByteCursor::new(slice, 0, self.header.little_endian);
        read_type_value(&mut cursor, tree, 0)
    }

    /// Decodes all objects matching `class_id`.
    pub fn objects_by_class(
        &self,
        data: &[u8],
        class_id: i32,
    ) -> Result<Vec<(i64, TypeValue)>, ArchiveError> {
        let mut out = Vec::new();
        for obj in &self.objects {
            if self.types[obj.type_index].class_id != class_id {
                continue;
            }
            out.push((obj.path_id, self.read_object(data, obj)?));
        }
        Ok(out)
    }

    /// Extracts all `TextAsset` (`class_id == 49`) objects without requiring a type tree,
    /// matching `packer/unityfs.py:text_assets`.
    pub fn text_assets(&self, data: &[u8]) -> Result<Vec<TextAsset>, ArchiveError> {
        let mut out = Vec::new();
        for obj in &self.objects {
            if self.types[obj.type_index].class_id != CLASS_TEXT_ASSET {
                continue;
            }
            let slice = self.object_slice(data, obj);
            if slice.len() < 8 {
                continue;
            }
            let mut c = ByteCursor::new(slice, 0, self.header.little_endian);
            let name_len = c.read_i32("TextAsset")?;
            if name_len < 0 || (name_len as usize) > slice.len() - 8 {
                continue;
            }
            let name_bytes = c.take(name_len as usize, "TextAsset")?;
            let name = String::from_utf8_lossy(name_bytes).into_owned();
            c.align4();
            if c.pos + 4 > slice.len() {
                continue;
            }
            let script_len = c.read_i32("TextAsset")?;
            if script_len < 0 || (script_len as usize) > slice.len() - c.pos {
                continue;
            }
            let script = c.take(script_len as usize, "TextAsset")?.to_vec();
            out.push(TextAsset {
                path_id: obj.path_id,
                name,
                script,
            });
        }
        Ok(out)
    }

    /// Extracts all `Shader` (`class_id == 48`) objects and parses their program metadata.
    pub fn shaders(&self, data: &[u8]) -> Result<Vec<ShaderAsset>, ArchiveError> {
        let mut out = Vec::new();
        for (path_id, val) in self.objects_by_class(data, CLASS_SHADER)? {
            out.push(ShaderAsset::from_type_value(path_id, &val)?);
        }
        Ok(out)
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0F) as usize] as char);
    }
    s
}

/// Extracted Unity `TextAsset` (`class_id == 49`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextAsset {
    pub path_id: i64,
    pub name: String,
    pub script: Vec<u8>,
}

/// Shader pass stage inferred from `m_ParsedForm` pass fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShaderPassStage {
    Vertex,
    Fragment,
    Geometry,
    Hull,
    Domain,
    RayTracing,
}

impl ShaderPassStage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vertex => "vs",
            Self::Fragment => "ps",
            Self::Geometry => "gs",
            Self::Hull => "hs",
            Self::Domain => "ds",
            Self::RayTracing => "rt",
        }
    }
}

/// Decoded Unity shader subprogram header + code payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSubprogram {
    pub version: i32,
    pub program_type: i32,
    pub keywords: Vec<String>,
    pub local_keywords: Vec<String>,
    pub code: Vec<u8>,
    pub end_offset: usize,
}

/// Decodes one decompressed subprogram entry (`unityfs.py:subprogram`).
pub fn parse_subprogram(bytes: &[u8]) -> Result<ParsedSubprogram, ArchiveError> {
    const FMT: &str = "ShaderSubprogram";
    if bytes.len() < 20 {
        return Err(ArchiveError::TruncatedHeader {
            format: FMT,
            expected: 20,
            actual: bytes.len(),
        });
    }
    let mut c = ByteCursor::new(bytes, 0, true);
    let version = c.read_i32(FMT)?;
    let program_type = c.read_i32(FMT)?;
    c.take(12, FMT)?;
    if version >= 201608170 {
        c.take(4, FMT)?;
    }

    let read_strs = |cur: &mut ByteCursor<'_>| -> Result<Vec<String>, ArchiveError> {
        let count = cur.read_i32(FMT)?;
        if count < 0 || (count as usize) > cur.remaining() / 4 {
            return Err(ArchiveError::CorruptData {
                format: FMT,
                detail: format!("invalid keyword count {count}"),
            });
        }
        let mut out = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let ln = cur.read_i32(FMT)?;
            if ln < 0 || (ln as usize) > cur.remaining() {
                return Err(ArchiveError::CorruptData {
                    format: FMT,
                    detail: format!("invalid keyword string length {ln}"),
                });
            }
            let raw = cur.take(ln as usize, FMT)?;
            out.push(String::from_utf8_lossy(raw).into_owned());
            cur.align4();
        }
        Ok(out)
    };

    let keywords = read_strs(&mut c)?;
    let local_keywords = if (201806140..202012090).contains(&version) {
        read_strs(&mut c)?
    } else {
        Vec::new()
    };

    let code_len = c.read_i32(FMT)?;
    if code_len < 0 || (code_len as usize) > c.remaining() {
        return Err(ArchiveError::CorruptData {
            format: FMT,
            detail: format!("invalid subprogram code length {code_len}"),
        });
    }
    let code = c.take(code_len as usize, FMT)?.to_vec();
    c.align4();

    Ok(ParsedSubprogram {
        version,
        program_type,
        keywords,
        local_keywords,
        code,
        end_offset: c.pos,
    })
}

/// Platform blob layout of a Unity `Shader` (`class_id == 48`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShaderPlatformLayout {
    /// Pre-2019.3: one LZ4 segment per platform with 8-byte `{offset, length}` entries.
    SingleSegment {
        offsets: Vec<u32>,
        compressed_lengths: Vec<u32>,
        decompressed_lengths: Vec<u32>,
    },
    /// 2019.3+: multi-segment LZ4 per platform with 12-byte `{offset, length, segment}` entries.
    MultiSegment {
        offsets: Vec<Vec<u32>>,
        compressed_lengths: Vec<Vec<u32>>,
        decompressed_lengths: Vec<Vec<u32>>,
    },
}

/// One extracted subprogram with platform, blob index, stage, and program bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShaderSubprogram {
    pub platform: u32,
    pub blob_index: u32,
    pub stage: Option<ShaderPassStage>,
    pub version: i32,
    pub program_type: i32,
    pub keywords: Vec<String>,
    pub local_keywords: Vec<String>,
    pub code: Vec<u8>,
}

/// Extracted Unity `Shader` (`class_id == 48`) asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShaderAsset {
    pub path_id: i64,
    pub name: String,
    pub platforms: Vec<u32>,
    pub layout: ShaderPlatformLayout,
    pub compressed_blob: Vec<u8>,
    /// `{m_BlobIndex -> stage}` extracted from `m_ParsedForm` passes.
    pub stage_map: BTreeMap<u32, ShaderPassStage>,
    /// Present when Unity 2021.3+/2022.3+ carries `m_ParameterBlobIndices` + `m_PlayerSubPrograms`,
    /// indicating which blob indices hold code vs parameter blobs.
    pub code_blob_indices: Option<BTreeSet<u32>>,
}

impl ShaderAsset {
    /// Builds a [`ShaderAsset`] from a decoded [`TypeValue`] of `class_id == 48`.
    pub fn from_type_value(path_id: i64, val: &TypeValue) -> Result<Self, ArchiveError> {
        const FMT: &str = "ShaderAsset";
        let name = val
            .field("m_ParsedForm")
            .and_then(|pf| pf.field("m_Name"))
            .and_then(TypeValue::as_str)
            .or_else(|| val.field("m_Name").and_then(TypeValue::as_str))
            .unwrap_or("?")
            .to_owned();

        let platforms = val
            .field("platforms")
            .and_then(TypeValue::as_u32_vec)
            .ok_or_else(|| ArchiveError::CorruptData {
                format: FMT,
                detail: "missing platforms array".to_string(),
            })?;

        let offs_arr = val
            .field("offsets")
            .and_then(TypeValue::as_array)
            .ok_or_else(|| ArchiveError::CorruptData {
                format: FMT,
                detail: "missing offsets array".to_string(),
            })?;
        let clen_arr = val
            .field("compressedLengths")
            .and_then(TypeValue::as_array)
            .ok_or_else(|| ArchiveError::CorruptData {
                format: FMT,
                detail: "missing compressedLengths array".to_string(),
            })?;
        let dlen_arr = val
            .field("decompressedLengths")
            .and_then(TypeValue::as_array)
            .ok_or_else(|| ArchiveError::CorruptData {
                format: FMT,
                detail: "missing decompressedLengths array".to_string(),
            })?;

        let is_multi = offs_arr
            .first()
            .is_some_and(|first| matches!(first, TypeValue::Array(_)));

        let layout = if is_multi {
            let to_2d = |arr: &[TypeValue], label: &str| -> Result<Vec<Vec<u32>>, ArchiveError> {
                let mut out = Vec::with_capacity(arr.len());
                for item in arr {
                    out.push(item.as_u32_vec().ok_or_else(|| ArchiveError::CorruptData {
                        format: FMT,
                        detail: format!("non-integer nested entry in {label}"),
                    })?);
                }
                Ok(out)
            };
            ShaderPlatformLayout::MultiSegment {
                offsets: to_2d(offs_arr, "offsets")?,
                compressed_lengths: to_2d(clen_arr, "compressedLengths")?,
                decompressed_lengths: to_2d(dlen_arr, "decompressedLengths")?,
            }
        } else {
            let to_1d = |arr: &[TypeValue], label: &str| -> Result<Vec<u32>, ArchiveError> {
                let mut out = Vec::with_capacity(arr.len());
                for item in arr {
                    out.push(item.as_u32().ok_or_else(|| ArchiveError::CorruptData {
                        format: FMT,
                        detail: format!("non-integer entry in {label}"),
                    })?);
                }
                Ok(out)
            };
            ShaderPlatformLayout::SingleSegment {
                offsets: to_1d(offs_arr, "offsets")?,
                compressed_lengths: to_1d(clen_arr, "compressedLengths")?,
                decompressed_lengths: to_1d(dlen_arr, "decompressedLengths")?,
            }
        };

        let compressed_blob = val
            .field("compressedBlob")
            .and_then(TypeValue::as_bytes)
            .ok_or_else(|| ArchiveError::CorruptData {
                format: FMT,
                detail: "missing compressedBlob".to_string(),
            })?
            .to_vec();

        let mut stage_map = BTreeMap::new();
        let mut has_param_blob_indices = false;
        let mut player_code_indices = BTreeSet::new();

        let pass_fields = [
            ("progVertex", ShaderPassStage::Vertex),
            ("progFragment", ShaderPassStage::Fragment),
            ("progGeometry", ShaderPassStage::Geometry),
            ("progHull", ShaderPassStage::Hull),
            ("progDomain", ShaderPassStage::Domain),
            ("progRayTracing", ShaderPassStage::RayTracing),
        ];

        if let Some(subshaders) = val
            .field("m_ParsedForm")
            .and_then(|pf| pf.field("m_SubShaders"))
            .and_then(TypeValue::as_array)
        {
            for sub in subshaders {
                let Some(passes) = sub.field("m_Passes").and_then(TypeValue::as_array) else {
                    continue;
                };
                for pass in passes {
                    for (field_name, stage) in pass_fields {
                        let Some(prog) = pass.field(field_name) else {
                            continue;
                        };
                        if let Some(sps) = prog.field("m_SubPrograms").and_then(TypeValue::as_array)
                        {
                            for sp in sps {
                                if let Some(bi) =
                                    sp.field("m_BlobIndex").and_then(TypeValue::as_u32)
                                {
                                    stage_map.entry(bi).or_insert(stage);
                                }
                            }
                        }
                        if prog.field("m_ParameterBlobIndices").is_some() {
                            has_param_blob_indices = true;
                        }
                        if let Some(tiers) = prog
                            .field("m_PlayerSubPrograms")
                            .and_then(TypeValue::as_array)
                        {
                            for tier in tiers {
                                let Some(sps) = tier.as_array() else {
                                    continue;
                                };
                                for sp in sps {
                                    if let Some(bi) =
                                        sp.field("m_BlobIndex").and_then(TypeValue::as_u32)
                                    {
                                        player_code_indices.insert(bi);
                                        stage_map.entry(bi).or_insert(stage);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let code_blob_indices = if has_param_blob_indices {
            Some(player_code_indices)
        } else {
            None
        };

        Ok(Self {
            path_id,
            name,
            platforms,
            layout,
            compressed_blob,
            stage_map,
            code_blob_indices,
        })
    }

    /// Decompresses the shader's platform blobs and yields `(platform, subprogram_index, raw_entry_bytes)`,
    /// matching `packer/unityfs.py:shader_programs`.
    pub fn shader_programs(
        &self,
        only: Option<&BTreeSet<u32>>,
        max_segment_bytes: usize,
    ) -> Result<Vec<(u32, u32, Vec<u8>)>, ArchiveError> {
        const FMT: &str = "ShaderBlob";
        let mut out = Vec::new();
        let blob = &self.compressed_blob;

        let decompress_seg = |off: u32, clen: u32, dlen: u32| -> Result<Vec<u8>, ArchiveError> {
            if (dlen as usize) > max_segment_bytes {
                return Err(ArchiveError::SizeLimitExceeded {
                    format: FMT,
                    claimed: dlen as u64,
                    limit: max_segment_bytes as u64,
                });
            }
            let start = off as usize;
            let end =
                start
                    .checked_add(clen as usize)
                    .ok_or_else(|| ArchiveError::IntegerOverflow {
                        format: FMT,
                        detail: "blob segment offset overflow".to_string(),
                    })?;
            if end > blob.len() {
                return Err(ArchiveError::OutOfBounds {
                    format: FMT,
                    detail: format!("segment [{start}..{end}) exceeds blob len {}", blob.len()),
                });
            }
            lz4_block_decompress(&blob[start..end], dlen as usize)
        };

        match &self.layout {
            ShaderPlatformLayout::SingleSegment {
                offsets,
                compressed_lengths,
                decompressed_lengths,
            } => {
                for (i, &plat) in self.platforms.iter().enumerate() {
                    if i >= offsets.len()
                        || i >= compressed_lengths.len()
                        || i >= decompressed_lengths.len()
                    {
                        return Err(ArchiveError::OutOfBounds {
                            format: FMT,
                            detail: format!("platform index {i} out of offset table range"),
                        });
                    }
                    let s0 =
                        decompress_seg(offsets[i], compressed_lengths[i], decompressed_lengths[i])?;
                    if s0.len() < 4 {
                        return Err(ArchiveError::TruncatedHeader {
                            format: FMT,
                            expected: 4,
                            actual: s0.len(),
                        });
                    }
                    let n = u32::from_le_bytes(s0[0..4].try_into().expect("4 bytes"));
                    let table_end = 4usize
                        .checked_add((n as usize).saturating_mul(8))
                        .ok_or_else(|| ArchiveError::IntegerOverflow {
                            format: FMT,
                            detail: "subprogram table overflow".to_string(),
                        })?;
                    if table_end > s0.len() {
                        return Err(ArchiveError::OutOfBounds {
                            format: FMT,
                            detail: format!(
                                "subprogram table {table_end} exceeds segment {}",
                                s0.len()
                            ),
                        });
                    }
                    for k in 0..n {
                        if let Some(set) = only
                            && !set.contains(&k)
                        {
                            continue;
                        }
                        let p = 4 + 8 * (k as usize);
                        let off =
                            u32::from_le_bytes(s0[p..p + 4].try_into().expect("4 bytes")) as usize;
                        let ln = u32::from_le_bytes(s0[p + 4..p + 8].try_into().expect("4 bytes"))
                            as usize;
                        let end =
                            off.checked_add(ln)
                                .ok_or_else(|| ArchiveError::IntegerOverflow {
                                    format: FMT,
                                    detail: "subprogram slice overflow".to_string(),
                                })?;
                        if end > s0.len() {
                            return Err(ArchiveError::OutOfBounds {
                                format: FMT,
                                detail: format!(
                                    "entry {k} [{off}..{end}) exceeds segment {}",
                                    s0.len()
                                ),
                            });
                        }
                        out.push((plat, k, s0[off..end].to_vec()));
                    }
                }
            }
            ShaderPlatformLayout::MultiSegment {
                offsets,
                compressed_lengths,
                decompressed_lengths,
            } => {
                for (i, &plat) in self.platforms.iter().enumerate() {
                    if i >= offsets.len()
                        || i >= compressed_lengths.len()
                        || i >= decompressed_lengths.len()
                    {
                        return Err(ArchiveError::OutOfBounds {
                            format: FMT,
                            detail: format!("platform index {i} out of offset table range"),
                        });
                    }
                    let offs = &offsets[i];
                    let clens = &compressed_lengths[i];
                    let dlens = &decompressed_lengths[i];
                    if offs.len() != clens.len() || offs.len() != dlens.len() {
                        return Err(ArchiveError::CorruptData {
                            format: FMT,
                            detail: "mismatched segment metadata lengths".to_string(),
                        });
                    }
                    if offs.is_empty() {
                        continue;
                    }
                    let mut segs = Vec::with_capacity(offs.len());
                    for ((&o, &c), &u) in offs.iter().zip(clens).zip(dlens) {
                        segs.push(decompress_seg(o, c, u)?);
                    }
                    let s0 = &segs[0];
                    if s0.len() < 4 {
                        return Err(ArchiveError::TruncatedHeader {
                            format: FMT,
                            expected: 4,
                            actual: s0.len(),
                        });
                    }
                    let n = u32::from_le_bytes(s0[0..4].try_into().expect("4 bytes"));
                    let table_end = 4usize
                        .checked_add((n as usize).saturating_mul(12))
                        .ok_or_else(|| ArchiveError::IntegerOverflow {
                            format: FMT,
                            detail: "subprogram table overflow".to_string(),
                        })?;
                    if table_end > s0.len() {
                        return Err(ArchiveError::OutOfBounds {
                            format: FMT,
                            detail: format!(
                                "subprogram table {table_end} exceeds segment {}",
                                s0.len()
                            ),
                        });
                    }
                    for k in 0..n {
                        if let Some(set) = only
                            && !set.contains(&k)
                        {
                            continue;
                        }
                        let p = 4 + 12 * (k as usize);
                        let off =
                            u32::from_le_bytes(s0[p..p + 4].try_into().expect("4 bytes")) as usize;
                        let ln = u32::from_le_bytes(s0[p + 4..p + 8].try_into().expect("4 bytes"))
                            as usize;
                        let seg_idx =
                            u32::from_le_bytes(s0[p + 8..p + 12].try_into().expect("4 bytes"))
                                as usize;
                        let seg_buf =
                            segs.get(seg_idx).ok_or_else(|| ArchiveError::OutOfBounds {
                                format: FMT,
                                detail: format!("segment index {seg_idx} >= {}", segs.len()),
                            })?;
                        let end =
                            off.checked_add(ln)
                                .ok_or_else(|| ArchiveError::IntegerOverflow {
                                    format: FMT,
                                    detail: "subprogram slice overflow".to_string(),
                                })?;
                        if end > seg_buf.len() {
                            return Err(ArchiveError::OutOfBounds {
                                format: FMT,
                                detail: format!(
                                    "entry {k} [{off}..{end}) exceeds segment {seg_idx} ({})",
                                    seg_buf.len()
                                ),
                            });
                        }
                        out.push((plat, k, seg_buf[off..end].to_vec()));
                    }
                }
            }
        }

        Ok(out)
    }

    /// Extracts and parses all non-empty code subprograms across all platforms,
    /// respecting `m_PlayerSubPrograms` / `m_ParameterBlobIndices` when present.
    pub fn subprograms(
        &self,
        max_segment_bytes: usize,
    ) -> Result<Vec<ShaderSubprogram>, ArchiveError> {
        let entries = self.shader_programs(self.code_blob_indices.as_ref(), max_segment_bytes)?;
        let mut out = Vec::with_capacity(entries.len());
        for (platform, blob_index, raw) in entries {
            if raw.is_empty() {
                continue;
            }
            let parsed = parse_subprogram(&raw)?;
            if parsed.code.is_empty() {
                continue;
            }
            out.push(ShaderSubprogram {
                platform,
                blob_index,
                stage: self.stage_map.get(&blob_index).copied(),
                version: parsed.version,
                program_type: parsed.program_type,
                keywords: parsed.keywords,
                local_keywords: parsed.local_keywords,
                code: parsed.code,
            });
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// Synthetic offline UnityFS & SerializedFile builders for tests & parity
// ---------------------------------------------------------------------------

/// Options for [`build_unityfs_bundle`].
#[derive(Debug, Clone)]
pub struct UnityFsBuildOptions {
    pub format: u32,
    pub player_version: String,
    pub engine_version: String,
    pub info_compression: UnityFsCompression,
    pub block_compression: UnityFsCompression,
    pub blocks_info_at_end: bool,
    pub pad_block_start: bool,
    pub block_size: usize,
}

impl Default for UnityFsBuildOptions {
    fn default() -> Self {
        Self {
            format: 8,
            player_version: "5.x.x".to_string(),
            engine_version: "2022.3.17f1".to_string(),
            info_compression: UnityFsCompression::Lz4,
            block_compression: UnityFsCompression::Lz4,
            blocks_info_at_end: false,
            pad_block_start: false,
            block_size: 64 * 1024,
        }
    }
}

fn compress_unity_payload(data: &[u8], codec: UnityFsCompression) -> Vec<u8> {
    match codec {
        UnityFsCompression::None => data.to_vec(),
        UnityFsCompression::Lzma => encode_lzma1_uncompressed_literals(data, 64 * 1024, true),
        UnityFsCompression::Lz4 | UnityFsCompression::Lz4Hc => lz4_block_compress(data),
    }
}

/// Builds a valid UnityFS bundle from `(path, bytes)` nodes using the requested layout and codecs.
pub fn build_unityfs_bundle(
    opts: &UnityFsBuildOptions,
    nodes: &[(&str, &[u8])],
) -> Result<Vec<u8>, ArchiveError> {
    if !(6..=8).contains(&opts.format) {
        return Err(ArchiveError::CorruptData {
            format: "UnityFS",
            detail: format!("unsupported build format {}", opts.format),
        });
    }
    let chunk_sz = opts.block_size.max(1);

    let mut plain_stream = Vec::new();
    let mut node_records = Vec::with_capacity(nodes.len());
    for &(path, bytes) in nodes {
        let off = plain_stream.len() as i64;
        plain_stream.extend_from_slice(bytes);
        node_records.push((off, bytes.len() as i64, 4u32, path));
    }

    let mut block_records = Vec::new();
    let mut blocks_payload = Vec::new();
    if plain_stream.is_empty() {
        let comp = compress_unity_payload(&[], opts.block_compression);
        block_records.push((0u32, comp.len() as u32, opts.block_compression as u16));
        blocks_payload.extend_from_slice(&comp);
    } else {
        for chunk in plain_stream.chunks(chunk_sz) {
            let comp = compress_unity_payload(chunk, opts.block_compression);
            block_records.push((
                chunk.len() as u32,
                comp.len() as u32,
                opts.block_compression as u16,
            ));
            blocks_payload.extend_from_slice(&comp);
        }
    }

    let mut info = Vec::new();
    info.extend_from_slice(&[0u8; 16]);
    info.extend_from_slice(&(block_records.len() as i32).to_be_bytes());
    for (u, c, fl) in &block_records {
        info.extend_from_slice(&u.to_be_bytes());
        info.extend_from_slice(&c.to_be_bytes());
        info.extend_from_slice(&fl.to_be_bytes());
    }
    info.extend_from_slice(&(node_records.len() as i32).to_be_bytes());
    for (off, sz, fl, path) in &node_records {
        info.extend_from_slice(&off.to_be_bytes());
        info.extend_from_slice(&sz.to_be_bytes());
        info.extend_from_slice(&fl.to_be_bytes());
        info.extend_from_slice(path.as_bytes());
        info.push(0);
    }

    let usz = info.len() as u32;
    let info_comp = compress_unity_payload(&info, opts.info_compression);
    let csz = info_comp.len() as u32;

    let mut flags = opts.info_compression as u32;
    flags |= 0x40; // HasDirectoryInfo
    if opts.blocks_info_at_end {
        flags |= FLAG_BLOCKS_INFO_AT_END;
    }
    if opts.pad_block_start {
        flags |= FLAG_BLOCK_INFO_NEED_PADDING_AT_START;
    }

    let mut header_prefix = Vec::new();
    header_prefix.extend_from_slice(&UNITYFS_MAGIC);
    header_prefix.extend_from_slice(&opts.format.to_be_bytes());
    header_prefix.extend_from_slice(opts.player_version.as_bytes());
    header_prefix.push(0);
    header_prefix.extend_from_slice(opts.engine_version.as_bytes());
    header_prefix.push(0);

    let header_len = header_prefix.len() + 20;
    let aligned_header_len = if opts.format >= 7 {
        (header_len + 15) & !15
    } else {
        header_len
    };
    let after_front_info = if opts.blocks_info_at_end {
        aligned_header_len
    } else {
        aligned_header_len + info_comp.len()
    };
    let data_start = if opts.pad_block_start {
        (after_front_info + 15) & !15
    } else {
        after_front_info
    };
    let total_size = if opts.blocks_info_at_end {
        data_start + blocks_payload.len() + info_comp.len()
    } else {
        data_start + blocks_payload.len()
    };

    let mut out = Vec::with_capacity(total_size);
    out.extend_from_slice(&header_prefix);
    out.extend_from_slice(&(total_size as i64).to_be_bytes());
    out.extend_from_slice(&csz.to_be_bytes());
    out.extend_from_slice(&usz.to_be_bytes());
    out.extend_from_slice(&flags.to_be_bytes());
    out.resize(aligned_header_len, 0);
    if !opts.blocks_info_at_end {
        out.extend_from_slice(&info_comp);
    }
    out.resize(data_start, 0);
    out.extend_from_slice(&blocks_payload);
    if opts.blocks_info_at_end {
        out.extend_from_slice(&info_comp);
    }
    Ok(out)
}

fn push_u32_end(buf: &mut Vec<u8>, v: u32, le: bool) {
    if le {
        buf.extend_from_slice(&v.to_le_bytes());
    } else {
        buf.extend_from_slice(&v.to_be_bytes());
    }
}

fn push_i32_end(buf: &mut Vec<u8>, v: i32, le: bool) {
    if le {
        buf.extend_from_slice(&v.to_le_bytes());
    } else {
        buf.extend_from_slice(&v.to_be_bytes());
    }
}

fn push_u16_end(buf: &mut Vec<u8>, v: u16, le: bool) {
    if le {
        buf.extend_from_slice(&v.to_le_bytes());
    } else {
        buf.extend_from_slice(&v.to_be_bytes());
    }
}

fn push_i16_end(buf: &mut Vec<u8>, v: i16, le: bool) {
    if le {
        buf.extend_from_slice(&v.to_le_bytes());
    } else {
        buf.extend_from_slice(&v.to_be_bytes());
    }
}

fn push_u64_end(buf: &mut Vec<u8>, v: u64, le: bool) {
    if le {
        buf.extend_from_slice(&v.to_le_bytes());
    } else {
        buf.extend_from_slice(&v.to_be_bytes());
    }
}

fn push_i64_end(buf: &mut Vec<u8>, v: i64, le: bool) {
    if le {
        buf.extend_from_slice(&v.to_le_bytes());
    } else {
        buf.extend_from_slice(&v.to_be_bytes());
    }
}

fn align4_vec(buf: &mut Vec<u8>) {
    while buf.len() & 3 != 0 {
        buf.push(0);
    }
}

fn push_aligned_str(buf: &mut Vec<u8>, s: &str, le: bool) {
    push_i32_end(buf, s.len() as i32, le);
    buf.extend_from_slice(s.as_bytes());
    align4_vec(buf);
}

/// Type specification for [`build_serialized_file`].
#[derive(Debug, Clone)]
pub struct SynthSerializedType {
    pub class_id: i32,
    pub type_hash: [u8; 16],
    pub tree: Option<TypeTreeNode>,
}

/// Object specification for [`build_serialized_file`].
#[derive(Debug, Clone)]
pub struct SynthSerializedObject {
    pub path_id: i64,
    pub type_index: usize,
    pub payload: Vec<u8>,
}

fn flatten_tree(node: &TypeTreeNode, level: u8, out: &mut Vec<(u8, String, String, i32, u32)>) {
    out.push((
        level,
        node.type_name.clone(),
        node.name.clone(),
        node.byte_size,
        node.meta_flag,
    ));
    for kid in &node.kids {
        flatten_tree(kid, level + 1, out);
    }
}

/// Builds a synthetic SerializedFile (`version` `17..=22`) for offline tests and parity checks.
pub fn build_serialized_file(
    version: u32,
    little_endian: bool,
    unity_version: &str,
    enable_type_tree: bool,
    types: &[SynthSerializedType],
    objects: &[SynthSerializedObject],
) -> Result<Vec<u8>, ArchiveError> {
    if !(17..=22).contains(&version) {
        return Err(ArchiveError::CorruptData {
            format: "SerializedFile",
            detail: format!("unsupported build version {version}"),
        });
    }

    let mut meta = Vec::new();
    meta.extend_from_slice(unity_version.as_bytes());
    meta.push(0);
    push_i32_end(&mut meta, 38, little_endian); // Switch target platform
    meta.push(u8::from(enable_type_tree));
    push_i32_end(&mut meta, types.len() as i32, little_endian);

    for ty in types {
        push_i32_end(&mut meta, ty.class_id, little_endian);
        meta.push(0);
        push_i16_end(&mut meta, -1, little_endian);
        if ty.class_id == CLASS_MONO_BEHAVIOUR {
            meta.extend_from_slice(&[0u8; 16]);
        }
        meta.extend_from_slice(&ty.type_hash);
        if enable_type_tree {
            let root = ty.tree.as_ref().ok_or_else(|| ArchiveError::CorruptData {
                format: "SerializedFile",
                detail: "enable_type_tree=true requires tree for every type".to_string(),
            })?;
            let mut flat = Vec::new();
            flatten_tree(root, 0, &mut flat);

            let mut str_buf = Vec::new();
            let mut str_offsets: BTreeMap<String, u32> = BTreeMap::new();
            let mut intern = |s: &str| -> u32 {
                if let Some(&off) = str_offsets.get(s) {
                    return off;
                }
                let off = str_buf.len() as u32;
                str_buf.extend_from_slice(s.as_bytes());
                str_buf.push(0);
                str_offsets.insert(s.to_owned(), off);
                off
            };

            let mut encoded_nodes = Vec::new();
            for (idx, (lv, tname, fname, bsz, mf)) in flat.into_iter().enumerate() {
                let t_off = intern(&tname);
                let n_off = intern(&fname);
                push_u16_end(&mut encoded_nodes, 1, little_endian);
                encoded_nodes.push(lv);
                encoded_nodes.push(u8::from(tname == "Array"));
                push_u32_end(&mut encoded_nodes, t_off, little_endian);
                push_u32_end(&mut encoded_nodes, n_off, little_endian);
                push_i32_end(&mut encoded_nodes, bsz, little_endian);
                push_i32_end(&mut encoded_nodes, idx as i32, little_endian);
                push_u32_end(&mut encoded_nodes, mf, little_endian);
                if version >= 19 {
                    push_u64_end(&mut encoded_nodes, 0, little_endian);
                }
            }

            push_i32_end(
                &mut meta,
                (encoded_nodes.len() / if version >= 19 { 32 } else { 24 }) as i32,
                little_endian,
            );
            push_i32_end(&mut meta, str_buf.len() as i32, little_endian);
            meta.extend_from_slice(&encoded_nodes);
            meta.extend_from_slice(&str_buf);
            if version >= 21 {
                push_i32_end(&mut meta, 0, little_endian);
            }
        }
    }

    let mut data_section = Vec::new();
    let mut obj_offsets = Vec::with_capacity(objects.len());
    for obj in objects {
        while data_section.len() & 7 != 0 {
            data_section.push(0);
        }
        obj_offsets.push(data_section.len() as u64);
        data_section.extend_from_slice(&obj.payload);
    }

    push_i32_end(&mut meta, objects.len() as i32, little_endian);
    for (obj, &off) in objects.iter().zip(&obj_offsets) {
        align4_vec(&mut meta);
        push_i64_end(&mut meta, obj.path_id, little_endian);
        if version >= 22 {
            push_i64_end(&mut meta, off as i64, little_endian);
        } else {
            push_u32_end(&mut meta, off as u32, little_endian);
        }
        push_u32_end(&mut meta, obj.payload.len() as u32, little_endian);
        push_i32_end(&mut meta, obj.type_index as i32, little_endian);
    }

    let header_len = if version >= 22 { 48usize } else { 20usize };
    let data_offset = ((header_len + meta.len() + 15) & !15).max(header_len + meta.len() + 16);
    let total_size = data_offset + data_section.len();
    let msz = meta.len() as u32;

    let mut out = Vec::with_capacity(total_size);
    if version >= 22 {
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&version.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.push(u8::from(!little_endian));
        out.extend_from_slice(&[0u8; 3]);
        out.extend_from_slice(&msz.to_be_bytes());
        out.extend_from_slice(&(total_size as i64).to_be_bytes());
        out.extend_from_slice(&(data_offset as i64).to_be_bytes());
        out.extend_from_slice(&0i64.to_be_bytes());
    } else {
        out.extend_from_slice(&msz.to_be_bytes());
        out.extend_from_slice(&(total_size as u32).to_be_bytes());
        out.extend_from_slice(&version.to_be_bytes());
        out.extend_from_slice(&(data_offset as u32).to_be_bytes());
        out.push(u8::from(!little_endian));
        out.extend_from_slice(&[0u8; 3]);
    }
    out.extend_from_slice(&meta);
    out.resize(data_offset, 0);
    out.extend_from_slice(&data_section);
    Ok(out)
}

/// Builds a synthetic SerializedFile `TextAsset` payload (`m_Name` + `m_Script`).
pub fn build_synthetic_text_asset(name: &str, script: &[u8], le: bool) -> Vec<u8> {
    let mut buf = Vec::new();
    push_aligned_str(&mut buf, name, le);
    push_i32_end(&mut buf, script.len() as i32, le);
    buf.extend_from_slice(script);
    align4_vec(&mut buf);
    buf
}

/// Builds a synthetic subprogram entry matching `unityfs.py:subprogram`.
pub fn build_synthetic_subprogram(
    version: i32,
    program_type: i32,
    keywords: &[&str],
    local_keywords: &[&str],
    code: &[u8],
) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&version.to_le_bytes());
    buf.extend_from_slice(&program_type.to_le_bytes());
    buf.extend_from_slice(&[0u8; 12]);
    if version >= 201608170 {
        buf.extend_from_slice(&[0u8; 4]);
    }
    buf.extend_from_slice(&(keywords.len() as u32).to_le_bytes());
    for kw in keywords {
        push_aligned_str(&mut buf, kw, true);
    }
    if (201806140..202012090).contains(&version) {
        buf.extend_from_slice(&(local_keywords.len() as u32).to_le_bytes());
        for lkw in local_keywords {
            push_aligned_str(&mut buf, lkw, true);
        }
    }
    buf.extend_from_slice(&(code.len() as u32).to_le_bytes());
    buf.extend_from_slice(code);
    align4_vec(&mut buf);
    buf
}

fn write_type_value(buf: &mut Vec<u8>, node: &TypeTreeNode, val: &TypeValue, le: bool) {
    if let Some((prim, _)) = PrimKind::from_type_name(&node.type_name)
        && node.kids.is_empty()
    {
        match (prim, val) {
            (PrimKind::SInt8, TypeValue::I8(v)) => buf.push(*v as u8),
            (PrimKind::UInt8, TypeValue::U8(v)) => buf.push(*v),
            (PrimKind::Bool, TypeValue::Bool(v)) => buf.push(u8::from(*v)),
            (PrimKind::SInt16, TypeValue::I16(v)) => push_i16_end(buf, *v, le),
            (PrimKind::UInt16, TypeValue::U16(v)) => push_u16_end(buf, *v, le),
            (PrimKind::SInt32, TypeValue::I32(v)) => push_i32_end(buf, *v, le),
            (PrimKind::UInt32, TypeValue::U32(v)) => push_u32_end(buf, *v, le),
            (PrimKind::SInt64, TypeValue::I64(v)) => push_i64_end(buf, *v, le),
            (PrimKind::UInt64, TypeValue::U64(v)) => push_u64_end(buf, *v, le),
            (PrimKind::Float, TypeValue::F32(v)) => {
                let b = if le { v.to_le_bytes() } else { v.to_be_bytes() };
                buf.extend_from_slice(&b);
            }
            (PrimKind::Double, TypeValue::F64(v)) => {
                let b = if le { v.to_le_bytes() } else { v.to_be_bytes() };
                buf.extend_from_slice(&b);
            }
            _ => panic!("mismatched primitive TypeValue for {}", node.type_name),
        }
    } else if node.type_name == "string" {
        let s = val.as_bytes().expect("string bytes");
        push_i32_end(buf, s.len() as i32, le);
        buf.extend_from_slice(s);
        if !node.kids.is_empty() && (node.kids[0].meta_flag & TREE_FLAG_ALIGN) != 0 {
            align4_vec(buf);
        }
    } else if !node.kids.is_empty() && node.kids[0].type_name == "Array" {
        let arr = &node.kids[0];
        let el = &arr.kids[1];
        match val {
            TypeValue::Bytes(bytes) => {
                push_i32_end(buf, bytes.len() as i32, le);
                buf.extend_from_slice(bytes);
            }
            TypeValue::Array(items) => {
                push_i32_end(buf, items.len() as i32, le);
                for it in items {
                    write_type_value(buf, el, it, le);
                }
            }
            _ => panic!("expected array/bytes for {}", node.name),
        }
        if (arr.meta_flag & TREE_FLAG_ALIGN) != 0 {
            align4_vec(buf);
        }
    } else if node.type_name == "TypelessData" {
        let bytes = val.as_bytes().expect("typeless bytes");
        push_i32_end(buf, bytes.len() as i32, le);
        buf.extend_from_slice(bytes);
    } else {
        for kid in &node.kids {
            let fv = val
                .field(&kid.name)
                .unwrap_or_else(|| panic!("missing field {} in {}", kid.name, node.type_name));
            write_type_value(buf, kid, fv, le);
        }
    }
    if (node.meta_flag & TREE_FLAG_ALIGN) != 0 {
        align4_vec(buf);
    }
}

fn default_type_value(node: &TypeTreeNode) -> TypeValue {
    if let Some((prim, _)) = PrimKind::from_type_name(&node.type_name)
        && node.kids.is_empty()
    {
        return match prim {
            PrimKind::SInt8 => TypeValue::I8(0),
            PrimKind::UInt8 => TypeValue::U8(0),
            PrimKind::Bool => TypeValue::Bool(false),
            PrimKind::SInt16 => TypeValue::I16(0),
            PrimKind::UInt16 => TypeValue::U16(0),
            PrimKind::SInt32 => TypeValue::I32(0),
            PrimKind::UInt32 => TypeValue::U32(0),
            PrimKind::SInt64 => TypeValue::I64(0),
            PrimKind::UInt64 => TypeValue::U64(0),
            PrimKind::Float => TypeValue::F32(0.0),
            PrimKind::Double => TypeValue::F64(0.0),
        };
    }
    if node.type_name == "string" {
        return TypeValue::Str(String::new());
    }
    if !node.kids.is_empty() && node.kids[0].type_name == "Array" {
        let el = &node.kids[0].kids[1];
        if let Some((prim, _)) = PrimKind::from_type_name(&el.type_name)
            && el.kids.is_empty()
            && prim.is_byte()
        {
            return TypeValue::Bytes(Vec::new());
        }
        return TypeValue::Array(Vec::new());
    }
    if node.type_name == "TypelessData" {
        return TypeValue::Bytes(Vec::new());
    }
    TypeValue::Struct(
        node.kids
            .iter()
            .map(|k| (k.name.clone(), default_type_value(k)))
            .collect(),
    )
}

fn set_struct_field(target: &mut TypeValue, name: &str, value: TypeValue) {
    if let TypeValue::Struct(fields) = target {
        for (k, v) in fields.iter_mut() {
            if k == name {
                *v = value;
                return;
            }
        }
        fields.push((name.to_string(), value));
    }
}

/// Builds a synthetic pre-2019.3 `Shader` (`class_id == 48`) payload using the Unity 2017.4 layout
/// (`8`-byte `{offset, length}` single-segment blob entries).
pub fn build_synthetic_shader_v17(
    name: &str,
    platform: u32,
    vs_subprogram: &[u8],
    ps_subprogram: &[u8],
    le: bool,
) -> (TypeTreeNode, [u8; 16], Vec<u8>) {
    let hash = hex16("266d53113fa30d2b858f2768f92eaa14");
    let tree = known_tree(CLASS_SHADER, &hash)
        .expect("SHADER_2017_4 present")
        .clone();

    let mut seg = Vec::new();
    seg.extend_from_slice(&2u32.to_le_bytes());
    let off0 = 4u32 + 16;
    let len0 = vs_subprogram.len() as u32;
    let off1 = off0 + len0;
    let len1 = ps_subprogram.len() as u32;
    seg.extend_from_slice(&off0.to_le_bytes());
    seg.extend_from_slice(&len0.to_le_bytes());
    seg.extend_from_slice(&off1.to_le_bytes());
    seg.extend_from_slice(&len1.to_le_bytes());
    seg.extend_from_slice(vs_subprogram);
    seg.extend_from_slice(ps_subprogram);
    let comp = lz4_block_compress(&seg);

    let mut root_val = default_type_value(&tree);
    set_struct_field(&mut root_val, "m_Name", TypeValue::Str(name.to_string()));
    set_struct_field(
        &mut root_val,
        "platforms",
        TypeValue::Array(vec![TypeValue::U32(platform)]),
    );
    set_struct_field(
        &mut root_val,
        "offsets",
        TypeValue::Array(vec![TypeValue::U32(0)]),
    );
    set_struct_field(
        &mut root_val,
        "compressedLengths",
        TypeValue::Array(vec![TypeValue::U32(comp.len() as u32)]),
    );
    set_struct_field(
        &mut root_val,
        "decompressedLengths",
        TypeValue::Array(vec![TypeValue::U32(seg.len() as u32)]),
    );
    set_struct_field(&mut root_val, "compressedBlob", TypeValue::Bytes(comp));

    // Populate m_ParsedForm -> m_Name + m_SubShaders[0].m_Passes[0].progVertex/progFragment
    let sub_node = tree
        .kids
        .iter()
        .find(|k| k.name == "m_ParsedForm")
        .and_then(|pf| pf.kids.iter().find(|k| k.name == "m_SubShaders"))
        .map(|v| &v.kids[0].kids[1])
        .expect("m_SubShaders element");
    let pass_node = &sub_node
        .kids
        .iter()
        .find(|k| k.name == "m_Passes")
        .expect("m_Passes")
        .kids[0]
        .kids[1];
    let prog_node = pass_node
        .kids
        .iter()
        .find(|k| k.name == "progVertex")
        .expect("progVertex");
    let sp_node = &prog_node
        .kids
        .iter()
        .find(|k| k.name == "m_SubPrograms")
        .expect("m_SubPrograms")
        .kids[0]
        .kids[1];

    let mut sp_vs = default_type_value(sp_node);
    set_struct_field(&mut sp_vs, "m_BlobIndex", TypeValue::U32(0));
    let mut sp_ps = default_type_value(sp_node);
    set_struct_field(&mut sp_ps, "m_BlobIndex", TypeValue::U32(1));

    let mut prog_vs = default_type_value(prog_node);
    set_struct_field(&mut prog_vs, "m_SubPrograms", TypeValue::Array(vec![sp_vs]));
    let mut prog_ps = default_type_value(prog_node);
    set_struct_field(&mut prog_ps, "m_SubPrograms", TypeValue::Array(vec![sp_ps]));

    let mut pass_val = default_type_value(pass_node);
    set_struct_field(&mut pass_val, "progVertex", prog_vs);
    set_struct_field(&mut pass_val, "progFragment", prog_ps);

    let mut sub_val = default_type_value(sub_node);
    set_struct_field(&mut sub_val, "m_Passes", TypeValue::Array(vec![pass_val]));

    if let TypeValue::Struct(fields) = &mut root_val
        && let Some((_, pf)) = fields.iter_mut().find(|(k, _)| k == "m_ParsedForm")
    {
        set_struct_field(pf, "m_Name", TypeValue::Str(name.to_string()));
        set_struct_field(pf, "m_SubShaders", TypeValue::Array(vec![sub_val]));
    }

    let mut payload = Vec::new();
    write_type_value(&mut payload, &tree, &root_val, le);
    (tree, hash, payload)
}

/// Builds a synthetic Unity 2022.3 `Shader` (`class_id == 48`) payload with multi-segment LZ4 blob,
/// `m_PlayerSubPrograms`, and `m_ParameterBlobIndices` (filtering out parameter entries).
pub fn build_synthetic_shader_v22(
    name: &str,
    platform: u32,
    vs_subprogram: &[u8],
    ps_subprogram: &[u8],
    param_blob: &[u8],
    le: bool,
) -> (TypeTreeNode, [u8; 16], Vec<u8>) {
    let hash = hex16("ea424a5fc1e48db62144df956f9e1005");
    let tree = known_tree(CLASS_SHADER, &hash)
        .expect("SHADER_2022_3 present")
        .clone();

    // Segment 0: header + 3 entries (0=vs in seg0, 1=param in seg1, 2=ps in seg1)
    let mut seg1 = Vec::new();
    seg1.extend_from_slice(param_blob);
    let ps_off_in_seg1 = seg1.len() as u32;
    seg1.extend_from_slice(ps_subprogram);

    let mut seg0 = Vec::new();
    seg0.extend_from_slice(&3u32.to_le_bytes());
    let vs_off_in_seg0 = 4u32 + 3 * 12;
    // entry 0: vs in segment 0
    seg0.extend_from_slice(&vs_off_in_seg0.to_le_bytes());
    seg0.extend_from_slice(&(vs_subprogram.len() as u32).to_le_bytes());
    seg0.extend_from_slice(&0u32.to_le_bytes());
    // entry 1: param blob in segment 1 (excluded by m_PlayerSubPrograms!)
    seg0.extend_from_slice(&0u32.to_le_bytes());
    seg0.extend_from_slice(&(param_blob.len() as u32).to_le_bytes());
    seg0.extend_from_slice(&1u32.to_le_bytes());
    // entry 2: ps in segment 1
    seg0.extend_from_slice(&ps_off_in_seg1.to_le_bytes());
    seg0.extend_from_slice(&(ps_subprogram.len() as u32).to_le_bytes());
    seg0.extend_from_slice(&1u32.to_le_bytes());
    seg0.extend_from_slice(vs_subprogram);

    let c0 = lz4_block_compress(&seg0);
    let c1 = lz4_block_compress(&seg1);
    let mut blob = Vec::with_capacity(c0.len() + c1.len());
    blob.extend_from_slice(&c0);
    blob.extend_from_slice(&c1);

    let mut root_val = default_type_value(&tree);
    set_struct_field(&mut root_val, "m_Name", TypeValue::Str(name.to_string()));
    set_struct_field(
        &mut root_val,
        "platforms",
        TypeValue::Array(vec![TypeValue::U32(platform)]),
    );
    set_struct_field(
        &mut root_val,
        "offsets",
        TypeValue::Array(vec![TypeValue::Array(vec![
            TypeValue::U32(0),
            TypeValue::U32(c0.len() as u32),
        ])]),
    );
    set_struct_field(
        &mut root_val,
        "compressedLengths",
        TypeValue::Array(vec![TypeValue::Array(vec![
            TypeValue::U32(c0.len() as u32),
            TypeValue::U32(c1.len() as u32),
        ])]),
    );
    set_struct_field(
        &mut root_val,
        "decompressedLengths",
        TypeValue::Array(vec![TypeValue::Array(vec![
            TypeValue::U32(seg0.len() as u32),
            TypeValue::U32(seg1.len() as u32),
        ])]),
    );
    set_struct_field(&mut root_val, "compressedBlob", TypeValue::Bytes(blob));

    let sub_node = tree
        .kids
        .iter()
        .find(|k| k.name == "m_ParsedForm")
        .and_then(|pf| pf.kids.iter().find(|k| k.name == "m_SubShaders"))
        .map(|v| &v.kids[0].kids[1])
        .expect("m_SubShaders element");
    let pass_node = &sub_node
        .kids
        .iter()
        .find(|k| k.name == "m_Passes")
        .expect("m_Passes")
        .kids[0]
        .kids[1];
    let prog_node = pass_node
        .kids
        .iter()
        .find(|k| k.name == "progVertex")
        .expect("progVertex");
    let psp_node = &prog_node
        .kids
        .iter()
        .find(|k| k.name == "m_PlayerSubPrograms")
        .expect("m_PlayerSubPrograms")
        .kids[0]
        .kids[1]
        .kids[0]
        .kids[1];

    let mut psp_vs = default_type_value(psp_node);
    set_struct_field(&mut psp_vs, "m_BlobIndex", TypeValue::U32(0));
    let mut psp_ps = default_type_value(psp_node);
    set_struct_field(&mut psp_ps, "m_BlobIndex", TypeValue::U32(2));

    let mut prog_vs = default_type_value(prog_node);
    set_struct_field(
        &mut prog_vs,
        "m_PlayerSubPrograms",
        TypeValue::Array(vec![TypeValue::Array(vec![psp_vs])]),
    );
    set_struct_field(
        &mut prog_vs,
        "m_ParameterBlobIndices",
        TypeValue::Array(vec![TypeValue::Array(vec![TypeValue::U32(1)])]),
    );

    let mut prog_ps = default_type_value(prog_node);
    set_struct_field(
        &mut prog_ps,
        "m_PlayerSubPrograms",
        TypeValue::Array(vec![TypeValue::Array(vec![psp_ps])]),
    );
    set_struct_field(
        &mut prog_ps,
        "m_ParameterBlobIndices",
        TypeValue::Array(vec![TypeValue::Array(vec![TypeValue::U32(1)])]),
    );

    let mut pass_val = default_type_value(pass_node);
    set_struct_field(&mut pass_val, "progVertex", prog_vs);
    set_struct_field(&mut pass_val, "progFragment", prog_ps);

    let mut sub_val = default_type_value(sub_node);
    set_struct_field(&mut sub_val, "m_Passes", TypeValue::Array(vec![pass_val]));

    if let TypeValue::Struct(fields) = &mut root_val
        && let Some((_, pf)) = fields.iter_mut().find(|(k, _)| k == "m_ParsedForm")
    {
        set_struct_field(pf, "m_Name", TypeValue::Str(name.to_string()));
        set_struct_field(pf, "m_SubShaders", TypeValue::Array(vec![sub_val]));
    }

    let mut payload = Vec::new();
    write_type_value(&mut payload, &tree, &root_val, le);
    (tree, hash, payload)
}
