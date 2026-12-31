// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Monolith Soft ARH1/ARH2 index parser, XBC1 stream decoder, and cmp\0zlib decoder.
// Format refactored from packer/shader_split.py (arh_entries, xbc_data, monolith_cmp_data).

use std::collections::HashMap;

use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};
use miniz_oxide::inflate::{TINFLStatus, decompress_to_vec_zlib_with_limit};

use crate::error::ArchiveError;
use crate::zstd_dec::decompress_slice_with_limit as zstd_decompress_with_limit;

/// ARH1 index magic (`"arh1"`).
pub const ARH1_MAGIC: [u8; 4] = *b"arh1";
/// ARH2 index magic (`"arh2"`).
pub const ARH2_MAGIC: [u8; 4] = *b"arh2";
/// XBC1 wrapper magic (`"xbc1"`).
pub const XBC1_MAGIC: [u8; 4] = *b"xbc1";
/// Firehawk effect archive compressed stream magic (`"cmp\0zlib"`).
pub const CMP_ZLIB_MAGIC: [u8; 8] = *b"cmp\0zlib";

/// Default upper bound for ARH entry count.
pub const DEFAULT_MAX_ARH_ENTRIES: usize = 2_000_000;
/// What all paths may take together: many nodes can end in the same long suffix.
const MAX_ARH_PATH_BYTES: usize = 256 * 1024 * 1024;

/// Entry descriptor parsed from a Monolith `ARH1` or `ARH2` index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArhEntry {
    pub path: String,
    pub offset: u64,
    pub size: u64,
}

/// Returns `true` if `head` starts with `arh1` or `arh2`.
#[inline]
pub fn is_arh_head(head: &[u8]) -> bool {
    head.starts_with(&ARH1_MAGIC) || head.starts_with(&ARH2_MAGIC)
}

fn read_u32_le(d: &[u8], off: usize) -> Option<u32> {
    d.get(off..off + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

fn read_i32_le(d: &[u8], off: usize) -> Option<i32> {
    d.get(off..off + 4)
        .map(|b| i32::from_le_bytes(b.try_into().unwrap()))
}

fn read_u64_le(d: &[u8], off: usize) -> Option<u64> {
    d.get(off..off + 8)
        .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
}

/// XOR-decrypts an ARH1 section word-by-word; any trailing partial word stays plain.
fn arh1_decrypt(slice: &[u8], key: [u8; 4]) -> Vec<u8> {
    let aligned = slice.len() & !3;
    let mut out = Vec::with_capacity(slice.len());
    for (i, &b) in slice[..aligned].iter().enumerate() {
        out.push(b ^ key[i & 3]);
    }
    out.extend_from_slice(&slice[aligned..]);
    out
}

/// Parses a Monolith `ARH1` or `ARH2` index using default entry limits.
pub fn parse_arh_entries(d: &[u8]) -> Result<Vec<ArhEntry>, ArchiveError> {
    parse_arh_entries_with_limit(d, DEFAULT_MAX_ARH_ENTRIES)
}

/// Parses a Monolith `ARH1` or `ARH2` index enforcing `max_entries` and strict bounds checks.
pub fn parse_arh_entries_with_limit(
    d: &[u8],
    max_entries: usize,
) -> Result<Vec<ArhEntry>, ArchiveError> {
    if d.starts_with(&ARH2_MAGIC) {
        if d.len() < 16 {
            return Err(ArchiveError::TruncatedHeader {
                format: "ARH2",
                expected: 16,
                actual: d.len(),
            });
        }
        let count = read_u32_le(d, 4).unwrap() as usize;
        let align = read_u32_le(d, 8).unwrap() as u64;
        if align == 0 || !align.is_power_of_two() {
            return Err(ArchiveError::CorruptData {
                format: "ARH2",
                detail: format!("invalid file alignment {align}"),
            });
        }
        if count > max_entries {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "ARH2",
                claimed: count as u64,
                limit: max_entries as u64,
            });
        }
        let max_fit = (d.len() - 16) / 16;
        if count > max_fit {
            return Err(ArchiveError::OutOfBounds {
                format: "ARH2",
                detail: format!("index claims {count} entries, buffer holds at most {max_fit}"),
            });
        }
        let mut out = Vec::with_capacity(count);
        let mut off = 0u64;
        let mask = align - 1;
        for i in 0..count {
            let base = 16 + i * 16;
            let key = read_u64_le(d, base).unwrap();
            let size = read_u32_le(d, base + 8).unwrap() as u64;
            if size != 0 {
                out.push(ArhEntry {
                    path: format!("/#{key:016x}"),
                    offset: off,
                    size,
                });
            }
            let padded = size
                .checked_add(mask)
                .map(|v| v & !mask)
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: "ARH2",
                    detail: "aligned entry size overflow".to_string(),
                })?;
            off = off.checked_add(padded).ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "ARH2",
                detail: "ARD cumulative offset overflow".to_string(),
            })?;
        }
        return Ok(out);
    }

    if !d.starts_with(&ARH1_MAGIC) {
        let mut found = [0u8; 4];
        for (slot, &b) in found.iter_mut().zip(d.iter()) {
            *slot = b;
        }
        return Err(ArchiveError::InvalidMagic {
            format: "ARH",
            found,
        });
    }
    if d.len() < 48 {
        return Err(ArchiveError::TruncatedHeader {
            format: "ARH1",
            expected: 48,
            actual: d.len(),
        });
    }

    let count = read_u32_le(d, 8).unwrap() as usize;
    let so = read_u32_le(d, 12).unwrap() as usize;
    let sn = read_u32_le(d, 16).unwrap() as usize;
    let no = read_u32_le(d, 20).unwrap() as usize;
    let nn = read_u32_le(d, 24).unwrap() as usize;
    let fo = read_u32_le(d, 28).unwrap() as usize;
    let fn_count = read_u32_le(d, 32).unwrap() as usize;
    let raw_key = read_u32_le(d, 36).unwrap();

    if count > max_entries || fn_count > max_entries {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "ARH1",
            claimed: count.max(fn_count) as u64,
            limit: max_entries as u64,
        });
    }
    let expected_nn = count
        .checked_mul(8)
        .ok_or_else(|| ArchiveError::IntegerOverflow {
            format: "ARH1",
            detail: "node table size overflow".to_string(),
        })?;
    let files_bytes = fn_count
        .checked_mul(24)
        .ok_or_else(|| ArchiveError::IntegerOverflow {
            format: "ARH1",
            detail: "file table size overflow".to_string(),
        })?;
    if nn != expected_nn {
        return Err(ArchiveError::CorruptData {
            format: "ARH1",
            detail: format!("node byte length {nn} does not match count*8 ({expected_nn})"),
        });
    }
    for &(name, o, n) in &[("strings", so, sn), ("nodes", no, nn), ("files", fo, files_bytes)] {
        if o > d.len() || n > d.len() - o {
            return Err(ArchiveError::OutOfBounds {
                format: "ARH1",
                detail: format!("{name} table {o:#x}+{n:#x} exceeds index length {:#x}", d.len()),
            });
        }
    }

    let key = (raw_key ^ 0xf3f3_5353).to_le_bytes();
    let strings = arh1_decrypt(&d[so..so + sn], key);
    let nodes_raw = arh1_decrypt(&d[no..no + nn], key);

    let mut nodes = Vec::with_capacity(count);
    for i in 0..count {
        let nxt = read_i32_le(&nodes_raw, i * 8).unwrap();
        let prev = read_i32_le(&nodes_raw, i * 8 + 4).unwrap();
        nodes.push((nxt, prev));
    }

    let mut names: HashMap<u32, String> = HashMap::new();
    let mut path_bytes = 0usize;
    let mut visited = vec![0u32; count];
    let mut stamp = 0u32;
    for (i, &(nxt, prev)) in nodes.iter().enumerate() {
        if nxt >= 0 || prev < 0 {
            continue;
        }
        let off = nxt.checked_neg().ok_or_else(|| ArchiveError::CorruptData {
            format: "ARH1",
            detail: "invalid negative string offset".to_string(),
        })? as usize;
        if off >= strings.len() {
            return Err(ArchiveError::OutOfBounds {
                format: "ARH1",
                detail: format!("path suffix offset {off:#x} exceeds string table"),
            });
        }
        let Some(rel_end) = strings[off..].iter().position(|&b| b == 0) else {
            return Err(ArchiveError::CorruptData {
                format: "ARH1",
                detail: format!("unterminated path suffix at {off:#x}"),
            });
        };
        let end = off + rel_end;
        if end + 5 > strings.len() || !strings[off..end].is_ascii() {
            return Err(ArchiveError::CorruptData {
                format: "ARH1",
                detail: format!("invalid path suffix at {off:#x}"),
            });
        }
        let fid = read_u32_le(&strings, end + 1).unwrap();
        stamp = stamp.wrapping_add(1);
        if stamp == 0 {
            visited.fill(0);
            stamp = 1;
        }
        let mut prefix = Vec::new();
        let mut cur = i;
        while cur != 0 {
            if visited[cur] == stamp {
                return Err(ArchiveError::CyclicStructure {
                    format: "ARH1",
                    detail: format!("cycle at trie node {cur}"),
                });
            }
            visited[cur] = stamp;
            let parent = nodes[cur].1;
            if parent < 0 || parent as usize >= nodes.len() {
                return Err(ArchiveError::CorruptData {
                    format: "ARH1",
                    detail: format!("invalid trie parent {parent} at node {cur}"),
                });
            }
            let p_idx = parent as usize;
            let ch = (cur as i64) ^ (nodes[p_idx].0 as i64);
            if !(0..128).contains(&ch) {
                return Err(ArchiveError::CorruptData {
                    format: "ARH1",
                    detail: format!("invalid trie character {ch} at node {cur}"),
                });
            }
            prefix.push(ch as u8);
            cur = p_idx;
        }
        path_bytes = path_bytes.saturating_add(prefix.len() + end - off);
        if path_bytes > MAX_ARH_PATH_BYTES {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "ARH1",
                claimed: path_bytes as u64,
                limit: MAX_ARH_PATH_BYTES as u64,
            });
        }
        prefix.reverse();
        prefix.extend_from_slice(&strings[off..end]);
        let path = String::from_utf8(prefix).map_err(|_| ArchiveError::CorruptData {
            format: "ARH1",
            detail: "path is not valid ASCII".to_string(),
        })?;
        names.insert(fid, path);
    }

    let mut out = Vec::new();
    for i in 0..fn_count {
        let base = fo + i * 24;
        let off = read_u64_le(d, base).unwrap();
        let size = read_u32_le(d, base + 8).unwrap() as u64;
        let flags = read_u32_le(d, base + 16).unwrap();
        let fid = read_u32_le(d, base + 20).unwrap();
        if size != 0 {
            // HasXbc1Header (bit 1): stored size excludes the 48-byte XBC1 wrapper.
            let stored = size
                .checked_add(if (flags & 2) != 0 { 48 } else { 0 })
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: "ARH1",
                    detail: "entry stored size overflow".to_string(),
                })?;
            let path = names.remove(&fid).unwrap_or_else(|| format!("#{fid}"));
            out.push(ArhEntry {
                path,
                offset: off,
                size: stored,
            });
        }
    }
    Ok(out)
}

/// Decodes an `xbc1` stream at `d[off..]` (stored=0, zlib=1, zstd=3).
/// Returns `Ok(None)` when `d[off..]` does not form a valid `xbc1` header.
pub fn decode_xbc1(
    d: &[u8],
    off: usize,
    max_bytes: usize,
) -> Result<Option<(Vec<u8>, usize)>, ArchiveError> {
    if off.checked_add(48).is_none_or(|e| e > d.len()) || d[off..off + 4] != XBC1_MAGIC {
        return Ok(None);
    }
    let kind = read_u32_le(d, off + 4).unwrap();
    let raw = read_u32_le(d, off + 8).unwrap() as usize;
    let size = read_u32_le(d, off + 12).unwrap() as usize;
    let end = match off.checked_add(48).and_then(|s| s.checked_add(size)) {
        Some(e) if size != 0 && e <= d.len() && matches!(kind, 0 | 1 | 3) => e,
        _ => return Ok(None),
    };
    if raw > max_bytes {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "XBC1",
            claimed: raw as u64,
            limit: max_bytes as u64,
        });
    }
    let payload = &d[off + 48..end];
    if kind == 0 && size != raw {
        return Err(ArchiveError::UnexpectedEof {
            format: "XBC1",
            expected: raw as u64,
            decoded: size as u64,
        });
    }
    let decoded = match kind {
        0 => payload.to_vec(),
        1 => decompress_to_vec_zlib_with_limit(payload, max_bytes.min(raw.max(1))).map_err(|e| {
            ArchiveError::CorruptData {
                format: "XBC1",
                detail: format!("zlib error at {off:#x}: {e:?}"),
            }
        })?,
        3 => zstd_decompress_with_limit(payload, max_bytes.min(raw.max(1)))?,
        _ => unreachable!(),
    };
    if decoded.len() != raw {
        return Err(ArchiveError::UnexpectedEof {
            format: "XBC1",
            expected: raw as u64,
            decoded: decoded.len() as u64,
        });
    }
    Ok(Some((decoded, end)))
}

/// Decodes a Monolith Firehawk `cmp\0zlib` stream at `d[off..]`.
/// Returns `Ok(None)` when `d[off..]` does not form a valid `cmp\0zlib` header.
pub fn decode_monolith_cmp_zlib(
    d: &[u8],
    off: usize,
    max_bytes: usize,
) -> Result<Option<(Vec<u8>, usize)>, ArchiveError> {
    if off.checked_add(16).is_none_or(|e| e > d.len()) || d[off..off + 8] != CMP_ZLIB_MAGIC {
        return Ok(None);
    }
    let size = read_u32_le(d, off + 8).unwrap() as usize;
    let raw = read_u32_le(d, off + 12).unwrap() as usize;
    let end = match off.checked_add(16).and_then(|s| s.checked_add(size)) {
        Some(e) if size != 0 && e <= d.len() => e,
        _ => return Ok(None),
    };
    if raw > max_bytes {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "cmp\\0zlib",
            claimed: raw as u64,
            limit: max_bytes as u64,
        });
    }
    let src = &d[off + 16..end];
    let mut out = Vec::new();
    out.try_reserve_exact(raw)
        .map_err(|_| ArchiveError::SizeLimitExceeded {
            format: "cmp\\0zlib",
            claimed: raw as u64,
            limit: max_bytes as u64,
        })?;
    out.resize(raw, 0);

    let mut dec = Box::new(DecompressorOxide::new());
    let flags = inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER
        | inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    let (status, consumed, written) = decompress(&mut dec, src, &mut out, 0, flags);
    if status != TINFLStatus::Done || consumed != src.len() || written != raw {
        return Err(ArchiveError::CorruptData {
            format: "cmp\\0zlib",
            detail: format!(
                "invalid stream at {off:#x} (status={status:?}, consumed={consumed}/{}, written={written}/{raw})",
                src.len()
            ),
        });
    }
    Ok(Some((out, end)))
}

/// Builds a synthetic `ARH2` index and matching `ARD` payload buffer for tests.
pub fn build_arh2(entries: &[(u64, &[u8])], align: u32) -> (Vec<u8>, Vec<u8>) {
    let mut arh = Vec::with_capacity(16 + entries.len() * 16);
    arh.extend_from_slice(&ARH2_MAGIC);
    arh.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    arh.extend_from_slice(&align.to_le_bytes());
    arh.extend_from_slice(&0u32.to_le_bytes());

    let mut ard = Vec::new();
    let align_usize = align as usize;
    for &(hash, payload) in entries {
        arh.extend_from_slice(&hash.to_le_bytes());
        arh.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        arh.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        ard.extend_from_slice(payload);
        let padded = (payload.len() + align_usize - 1) & !(align_usize - 1);
        ard.resize(ard.len() + (padded - payload.len()), 0);
    }
    (arh, ard)
}

/// Builds a synthetic `ARH1` index with an authentic XOR path trie and matching `ARD` buffer.
pub fn build_arh1(entries: &[(&str, &[u8], bool)], raw_key: u32) -> (Vec<u8>, Vec<u8>) {
    // Build a plain character trie over entry paths first, then lay out nodes into ARH1's XOR table.
    #[derive(Default)]
    struct TrieNode {
        children: Vec<(u8, usize)>,
        leaf: Option<(u32, String)>,
    }
    let mut trie = vec![TrieNode::default()];
    let mut files = Vec::new();
    let mut ard = Vec::new();

    for (fid, &(path, payload, has_xbc1)) in entries.iter().enumerate() {
        let off = ard.len() as u64;
        ard.extend_from_slice(payload);
        let size = if has_xbc1 {
            payload.len().saturating_sub(48) as u32
        } else {
            payload.len() as u32
        };
        let flags = if has_xbc1 { 2u32 } else { 0u32 };
        files.push((off, size, payload.len() as u32, flags, fid as u32));

        let bytes = path.as_bytes();
        assert!(!bytes.is_empty() && bytes.is_ascii(), "ARH1 test paths must be non-empty ASCII");
        let mut cur = 0usize;
        let mut split_at = bytes.len();
        for (i, &ch) in bytes.iter().enumerate() {
            // If `cur` is currently a leaf with a remaining suffix, expand its first byte into a child.
            if let Some((old_fid, old_suf)) = trie[cur].leaf.take() {
                if !old_suf.is_empty() {
                    let old_bytes = old_suf.as_bytes();
                    let old_ch = old_bytes[0];
                    let old_rest = String::from_utf8(old_bytes[1..].to_vec()).unwrap();
                    let old_child = trie.len();
                    trie.push(TrieNode {
                        children: Vec::new(),
                        leaf: Some((old_fid, old_rest)),
                    });
                    trie[cur].children.push((old_ch, old_child));
                } else {
                    trie[cur].leaf = Some((old_fid, old_suf));
                }
            }
            if let Some(&(_, next)) = trie[cur].children.iter().find(|&&(c, _)| c == ch) {
                cur = next;
            } else {
                split_at = i;
                break;
            }
        }
        if split_at < bytes.len() {
            let ch = bytes[split_at];
            let suffix = String::from_utf8(bytes[split_at + 1..].to_vec()).unwrap();
            let child = trie.len();
            trie.push(TrieNode {
                children: Vec::new(),
                leaf: Some((fid as u32, suffix)),
            });
            trie[cur].children.push((ch, child));
        } else {
            trie[cur].leaf = Some((fid as u32, String::new()));
        }
    }

    // Reserve byte 0 so every leaf node's negated string offset is strictly negative.
    let mut strings = vec![0u8];
    let mut nodes: Vec<(i32, i32)> = vec![(0, 0)];
    let mut used = vec![true]; // index 0 is root

    // Assign each trie node an index in `nodes` via XOR bases without collisions.
    let mut slot_of = vec![0usize; trie.len()];
    for t_idx in 0..trie.len() {
        let parent_slot = slot_of[t_idx];
        let children = trie[t_idx].children.clone();
        if !children.is_empty() {
            let mut base = 1usize;
            loop {
                let ok = children.iter().all(|&(ch, _)| {
                    let s = base ^ (ch as usize);
                    s != 0 && s >= used.len() || (s != 0 && !used[s])
                });
                if ok {
                    break;
                }
                base += 1;
            }
            let max_s = children
                .iter()
                .map(|&(ch, _)| base ^ (ch as usize))
                .max()
                .unwrap();
            if max_s >= nodes.len() {
                nodes.resize(max_s + 1, (0, -1));
                used.resize(max_s + 1, false);
            }
            nodes[parent_slot].0 = base as i32;
            for (ch, child_t) in children {
                let s = base ^ (ch as usize);
                used[s] = true;
                nodes[s] = (0, parent_slot as i32);
                slot_of[child_t] = s;
            }
        }
        if let Some((fid, ref suffix)) = trie[t_idx].leaf {
            let str_off = strings.len() as i32;
            strings.extend_from_slice(suffix.as_bytes());
            strings.push(0);
            strings.extend_from_slice(&fid.to_le_bytes());
            nodes[parent_slot].0 = -str_off;
        }
    }

    let key = (raw_key ^ 0xf3f3_5353).to_le_bytes();
    let enc_strings = arh1_decrypt(&strings, key);
    let mut raw_nodes = Vec::with_capacity(nodes.len() * 8);
    for &(nxt, prev) in &nodes {
        raw_nodes.extend_from_slice(&nxt.to_le_bytes());
        raw_nodes.extend_from_slice(&prev.to_le_bytes());
    }
    let enc_nodes = arh1_decrypt(&raw_nodes, key);

    let mut raw_files = Vec::with_capacity(files.len() * 24);
    for &(off, size, raw, flags, fid) in &files {
        raw_files.extend_from_slice(&off.to_le_bytes());
        raw_files.extend_from_slice(&size.to_le_bytes());
        raw_files.extend_from_slice(&raw.to_le_bytes());
        raw_files.extend_from_slice(&flags.to_le_bytes());
        raw_files.extend_from_slice(&fid.to_le_bytes());
    }

    let so = 48u32;
    let sn = enc_strings.len() as u32;
    let no = so + sn;
    let nn = enc_nodes.len() as u32;
    let fo = no + nn;
    let fn_count = files.len() as u32;

    let mut arh = Vec::with_capacity((fo as usize) + raw_files.len());
    arh.extend_from_slice(&ARH1_MAGIC);
    arh.extend_from_slice(&0u32.to_le_bytes());
    arh.extend_from_slice(&(nodes.len() as u32).to_le_bytes());
    arh.extend_from_slice(&so.to_le_bytes());
    arh.extend_from_slice(&sn.to_le_bytes());
    arh.extend_from_slice(&no.to_le_bytes());
    arh.extend_from_slice(&nn.to_le_bytes());
    arh.extend_from_slice(&fo.to_le_bytes());
    arh.extend_from_slice(&fn_count.to_le_bytes());
    arh.extend_from_slice(&raw_key.to_le_bytes());
    arh.extend_from_slice(&[0u8; 8]);
    arh.extend_from_slice(&enc_strings);
    arh.extend_from_slice(&enc_nodes);
    arh.extend_from_slice(&raw_files);
    (arh, ard)
}

/// Wraps `raw` inside a valid `xbc1` header with stored (`0`) or zlib (`1`) compression.
pub fn build_xbc1(raw: &[u8], kind: u32) -> Vec<u8> {
    let payload = match kind {
        0 => raw.to_vec(),
        1 => miniz_oxide::deflate::compress_to_vec_zlib(raw, 6),
        _ => panic!("build_xbc1 supports kind 0 (stored) and 1 (zlib)"),
    };
    let mut out = Vec::with_capacity(48 + payload.len());
    out.extend_from_slice(&XBC1_MAGIC);
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.resize(48, 0);
    out.extend_from_slice(&payload);
    out
}

/// Wraps `raw` inside a `cmp\0zlib` block.
pub fn build_cmp_zlib(raw: &[u8]) -> Vec<u8> {
    let payload = miniz_oxide::deflate::compress_to_vec_zlib(raw, 6);
    let mut out = Vec::with_capacity(16 + payload.len());
    out.extend_from_slice(&CMP_ZLIB_MAGIC);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    out.extend_from_slice(&payload);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_arh1_arh2_xbc1_and_cmp_zlib() {
        let p0 = b"monolith payload zero".repeat(4);
        let xbc = build_xbc1(&p0, 1);
        let cmp = build_cmp_zlib(&p0);

        let (arh2, ard2) = build_arh2(&[(0x1234_5678_9abc_def0, &xbc), (0x1, &cmp)], 0x10);
        let e2 = parse_arh_entries(&arh2).unwrap();
        assert_eq!(e2.len(), 2);
        assert_eq!(e2[0].path, "/#123456789abcdef0");
        let (dec_xbc, _) = decode_xbc1(&ard2, e2[0].offset as usize, 4096).unwrap().unwrap();
        assert_eq!(dec_xbc, p0);
        let (dec_cmp, _) = decode_monolith_cmp_zlib(&ard2, e2[1].offset as usize, 4096)
            .unwrap()
            .unwrap();
        assert_eq!(dec_cmp, p0);

        let (arh1, ard1) = build_arh1(&[("/shd/a.wishp", &xbc, true), ("/shd/b.bin", &p0, false)], 0x1122_3344);
        let e1 = parse_arh_entries(&arh1).unwrap();
        assert_eq!(e1.len(), 2);
        assert_eq!(e1[0].path, "/shd/a.wishp");
        assert_eq!(e1[0].size, xbc.len() as u64);
        assert_eq!(e1[1].path, "/shd/b.bin");
        assert_eq!(&ard1[e1[1].offset as usize..(e1[1].offset + e1[1].size) as usize], p0.as_slice());
    }

    #[test]
    fn rejects_corrupt_arh_and_xbc1_limits() {
        assert!(parse_arh_entries(b"arh2\x01\x00").is_err());
        let bad_align = b"arh2\x00\x00\x00\x00\x03\x00\x00\x00\x00\x00\x00\x00";
        assert!(matches!(
            parse_arh_entries(bad_align),
            Err(ArchiveError::CorruptData { format: "ARH2", .. })
        ));
        let raw = vec![0x7au8; 4096];
        let xbc = build_xbc1(&raw, 1);
        assert!(matches!(
            decode_xbc1(&xbc, 0, 128),
            Err(ArchiveError::SizeLimitExceeded { format: "XBC1", .. })
        ));
        let cmp = build_cmp_zlib(&raw);
        assert!(matches!(
            decode_monolith_cmp_zlib(&cmp, 0, 128),
            Err(ArchiveError::SizeLimitExceeded { format: "cmp\\0zlib", .. })
        ));
    }
}
