// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Game Freak Trinity pack reader (ONEPACK\0 .trpfs + .trpfd FlatBuffers).
// Streams pack tables and entry slices with strict bounds checking (issue #561).
// Binary layouts refactored from Peanuts Native's packer/shader_split.py (trpfs_jobs, trinity_shaders).

use std::collections::HashMap;
use std::io::{Read, Seek};
use std::sync::Arc;

use crate::error::ArchiveError;
use crate::scanner::{checked_sub_range, read_bounded_vec};

/// Magic of a Trinity `.trpfs` filesystem pack container.
pub const ONEPACK_MAGIC: [u8; 8] = *b"ONEPACK\0";
/// Compression code for Oodle-compressed Trinity pack entries.
pub const TRINITY_COMP_OODLE: i8 = 3;

/// Hard upper bounds to prevent OOM on malformed FlatBuffers tables.
pub const DEFAULT_MAX_TRINITY_PACKS: usize = 2_000_000;
pub const DEFAULT_MAX_TRINITY_FILES: usize = 10_000_000;
const MAX_FB_STRING_BYTES: usize = 65_536;
const MAX_TRINITY_TOTAL_NAME_BYTES: usize = 64 * 1024 * 1024;

/// Parsed `.trpfd` descriptor mapping file hashes to pack names and sizes.
#[derive(Debug, Clone)]
pub struct TrinityDescriptor {
    pub names: Vec<Arc<str>>,
    pub pack_of: HashMap<u64, usize>,
    pub sizes: Vec<u64>,
}

/// Metadata for a single pack inside a `.trpfs` container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrinityPackInfo {
    pub offset: u64,
    pub desc_idx: usize,
    pub name: Arc<str>,
    pub size: u64,
}

/// Single file entry descriptor inside a Trinity pack table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrinityFileEntry {
    pub hash: u64,
    pub compression: i8,
    pub uncomp_size: u64,
    pub data_offset: u64,
    pub data_size: u64,
}

#[inline]
fn fb_oob(detail: impl Into<String>) -> ArchiveError {
    ArchiveError::OutOfBounds {
        format: "Trinity",
        detail: detail.into(),
    }
}

fn fb_read_bytes<R: Read + Seek + ?Sized>(
    reader: &mut R,
    total_len: u64,
    at: u64,
    len: usize,
) -> Result<Vec<u8>, ArchiveError> {
    checked_sub_range("Trinity", total_len, at, len as u64)?;
    read_bounded_vec(reader, "Trinity", at, len as u64, len.max(1))
}

fn fb_u16<R: Read + Seek + ?Sized>(r: &mut R, total: u64, at: u64) -> Result<u16, ArchiveError> {
    let b = fb_read_bytes(r, total, at, 2)?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn fb_u32<R: Read + Seek + ?Sized>(r: &mut R, total: u64, at: u64) -> Result<u32, ArchiveError> {
    let b = fb_read_bytes(r, total, at, 4)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn fb_i32<R: Read + Seek + ?Sized>(r: &mut R, total: u64, at: u64) -> Result<i32, ArchiveError> {
    let b = fb_read_bytes(r, total, at, 4)?;
    Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn fb_u64<R: Read + Seek + ?Sized>(r: &mut R, total: u64, at: u64) -> Result<u64, ArchiveError> {
    let b = fb_read_bytes(r, total, at, 8)?;
    Ok(u64::from_le_bytes(b.try_into().unwrap()))
}

fn fb_i8<R: Read + Seek + ?Sized>(r: &mut R, total: u64, at: u64) -> Result<i8, ArchiveError> {
    let b = fb_read_bytes(r, total, at, 1)?;
    Ok(b[0] as i8)
}

fn fb_root<R: Read + Seek + ?Sized>(r: &mut R, total: u64, at: u64) -> Result<u64, ArchiveError> {
    let rel = fb_u32(r, total, at)? as u64;
    let target = at
        .checked_add(rel)
        .ok_or_else(|| fb_oob(format!("root offset {at:#x} + {rel:#x} overflows")))?;
    if target >= total {
        return Err(fb_oob(format!("root table {target:#x} >= {total:#x}")));
    }
    Ok(target)
}

fn fb_field<R: Read + Seek + ?Sized>(
    r: &mut R,
    total: u64,
    table: u64,
    field_idx: usize,
) -> Result<Option<u64>, ArchiveError> {
    let vt_rel = fb_i32(r, total, table)? as i128;
    let vt_i128 = table as i128 - vt_rel;
    if vt_i128 < 0 || vt_i128 >= total as i128 {
        return Err(fb_oob(format!("vtable {vt_i128} outside file {total:#x}")));
    }
    let vt = vt_i128 as u64;
    let vt_size = fb_u16(r, total, vt)? as usize;
    let slot = 4 + 2 * field_idx;
    if slot + 2 > vt_size {
        return Ok(None);
    }
    let off = fb_u16(r, total, vt + slot as u64)? as u64;
    if off == 0 {
        return Ok(None);
    }
    let target = table
        .checked_add(off)
        .ok_or_else(|| fb_oob(format!("field {field_idx} offset overflow")))?;
    if target >= total {
        return Err(fb_oob(format!(
            "field {field_idx} offset {target:#x} >= {total:#x}"
        )));
    }
    Ok(Some(target))
}

fn fb_vec<R: Read + Seek + ?Sized>(
    r: &mut R,
    total: u64,
    table: u64,
    field_idx: usize,
) -> Result<(u64, usize), ArchiveError> {
    let Some(p) = fb_field(r, total, table, field_idx)? else {
        return Ok((0, 0));
    };
    let rel = fb_u32(r, total, p)? as u64;
    let vec_hdr = p
        .checked_add(rel)
        .ok_or_else(|| fb_oob(format!("vector {field_idx} offset overflow")))?;
    let count = fb_u32(r, total, vec_hdr)? as usize;
    Ok((vec_hdr + 4, count))
}

fn fb_array_u64<R: Read + Seek + ?Sized>(
    r: &mut R,
    total: u64,
    start: u64,
    count: usize,
    max_items: usize,
) -> Result<Vec<u64>, ArchiveError> {
    if count > max_items {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "Trinity",
            claimed: count as u64,
            limit: max_items as u64,
        });
    }
    if count == 0 {
        return Ok(Vec::new());
    }
    let bytes = (count as u64)
        .checked_mul(8)
        .ok_or_else(|| fb_oob("u64 array length overflow"))?;
    checked_sub_range("Trinity", total, start, bytes)?;
    let raw = read_bounded_vec(r, "Trinity", start, bytes, max_items.saturating_mul(8))?;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        out.push(u64::from_le_bytes(
            raw[i * 8..i * 8 + 8].try_into().unwrap(),
        ));
    }
    Ok(out)
}

fn fb_refs<R: Read + Seek + ?Sized>(
    r: &mut R,
    total: u64,
    table: u64,
    field_idx: usize,
    max_items: usize,
) -> Result<Vec<u64>, ArchiveError> {
    let (start, count) = fb_vec(r, total, table, field_idx)?;
    if count > max_items {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "Trinity",
            claimed: count as u64,
            limit: max_items as u64,
        });
    }
    if count == 0 {
        return Ok(Vec::new());
    }
    let bytes = (count as u64)
        .checked_mul(4)
        .ok_or_else(|| fb_oob("offset vector length overflow"))?;
    checked_sub_range("Trinity", total, start, bytes)?;
    let raw = read_bounded_vec(r, "Trinity", start, bytes, max_items.saturating_mul(4))?;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let rel = u32::from_le_bytes(raw[i * 4..i * 4 + 4].try_into().unwrap()) as u64;
        let elem = start + (i as u64) * 4;
        let target = elem
            .checked_add(rel)
            .ok_or_else(|| fb_oob("ref element overflow"))?;
        if target >= total {
            return Err(fb_oob(format!("ref target {target:#x} >= {total:#x}")));
        }
        out.push(target);
    }
    Ok(out)
}

fn fb_text<R: Read + Seek + ?Sized>(
    r: &mut R,
    total: u64,
    at: u64,
) -> Result<String, ArchiveError> {
    let len = fb_u32(r, total, at)? as usize;
    if len > MAX_FB_STRING_BYTES {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "Trinity",
            claimed: len as u64,
            limit: MAX_FB_STRING_BYTES as u64,
        });
    }
    let raw = fb_read_bytes(r, total, at + 4, len)?;
    String::from_utf8(raw).map_err(|_| fb_oob(format!("invalid UTF-8 string at {at:#x}")))
}

/// Parses a Trinity `.trpfd` FlatBuffers descriptor into its pack lookup tables.
pub fn parse_trpfd(data: &[u8]) -> Result<TrinityDescriptor, ArchiveError> {
    use std::io::Cursor;
    let total = data.len() as u64;
    let mut cur = Cursor::new(data);
    let root = fb_root(&mut cur, total, 0)?;

    let (hs_start, hs_count) = fb_vec(&mut cur, total, root, 0)?;
    let hashes = fb_array_u64(
        &mut cur,
        total,
        hs_start,
        hs_count,
        DEFAULT_MAX_TRINITY_FILES,
    )?;

    let name_refs = fb_refs(
        &mut cur,
        total,
        root,
        1,
        DEFAULT_MAX_TRINITY_PACKS.min(data.len() / 4),
    )?;
    let mut names: Vec<Arc<str>> = Vec::new();
    names
        .try_reserve_exact(name_refs.len())
        .map_err(|_| ArchiveError::SizeLimitExceeded {
            format: "Trinity",
            claimed: name_refs.len() as u64,
            limit: DEFAULT_MAX_TRINITY_PACKS as u64,
        })?;
    let mut name_cache: HashMap<u64, Arc<str>> = HashMap::new();
    let mut total_name_bytes = 0usize;
    for s in name_refs {
        if let Some(cached) = name_cache.get(&s) {
            names.push(Arc::clone(cached));
            continue;
        }
        let text = fb_text(&mut cur, total, s)?;
        let next_total = total_name_bytes.saturating_add(text.len());
        if next_total > MAX_TRINITY_TOTAL_NAME_BYTES {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "Trinity",
                claimed: next_total as u64,
                limit: MAX_TRINITY_TOTAL_NAME_BYTES as u64,
            });
        }
        total_name_bytes = next_total;
        let arc: Arc<str> = text.into();
        name_cache.insert(s, Arc::clone(&arc));
        names.push(arc);
    }

    let max_files = DEFAULT_MAX_TRINITY_FILES.min(data.len() / 4);
    let fi_refs = fb_refs(&mut cur, total, root, 2, max_files)?;
    let mut pack_of = HashMap::new();
    pack_of
        .try_reserve(hashes.len().min(fi_refs.len()))
        .map_err(|_| ArchiveError::SizeLimitExceeded {
            format: "Trinity",
            claimed: hashes.len().min(fi_refs.len()) as u64,
            limit: max_files as u64,
        })?;
    for (h, t) in hashes.into_iter().zip(fi_refs) {
        let pack_idx = match fb_field(&mut cur, total, t, 0)? {
            Some(p) => fb_u64(&mut cur, total, p)?,
            None => 0,
        };
        let idx = usize::try_from(pack_idx)
            .map_err(|_| fb_oob(format!("pack index {pack_idx} overflows usize")))?;
        pack_of.insert(h, idx);
    }

    let pi_refs = fb_refs(
        &mut cur,
        total,
        root,
        3,
        DEFAULT_MAX_TRINITY_PACKS.min(data.len() / 4),
    )?;
    let mut sizes = Vec::new();
    sizes
        .try_reserve_exact(pi_refs.len())
        .map_err(|_| ArchiveError::SizeLimitExceeded {
            format: "Trinity",
            claimed: pi_refs.len() as u64,
            limit: DEFAULT_MAX_TRINITY_PACKS as u64,
        })?;
    for t in pi_refs {
        let sz = match fb_field(&mut cur, total, t, 0)? {
            Some(p) => fb_u64(&mut cur, total, p)?,
            None => 0,
        };
        sizes.push(sz);
    }

    Ok(TrinityDescriptor {
        names,
        pack_of,
        sizes,
    })
}

/// Bounded streaming reader over a Game Freak Trinity `.trpfs` (`ONEPACK\0`) container.
pub struct TrinityFsReader<R> {
    reader: R,
    total_size: u64,
    packs: Vec<TrinityPackInfo>,
}

impl<R: Read + Seek> TrinityFsReader<R> {
    /// Opens a `.trpfs` stream and validates every pack table reference against `desc`
    /// without reading file payloads into memory.
    pub fn open(
        mut reader: R,
        total_size: u64,
        desc: &TrinityDescriptor,
    ) -> Result<Self, ArchiveError> {
        if total_size < 16 {
            return Err(ArchiveError::TruncatedHeader {
                format: "Trinity",
                expected: 16,
                actual: total_size as usize,
            });
        }
        let head = read_bounded_vec(&mut reader, "Trinity", 0, 16, 16)?;
        if head[..8] != ONEPACK_MAGIC {
            return Err(ArchiveError::InvalidMagic {
                format: "Trinity",
                found: head[..4].try_into().unwrap(),
            });
        }
        let root_ptr = u64::from_le_bytes(head[8..16].try_into().unwrap());
        let sr = fb_root(&mut reader, total_size, root_ptr)?;
        let (st, count) = fb_vec(&mut reader, total_size, sr, 1)?;
        let pack_offs = fb_array_u64(
            &mut reader,
            total_size,
            st,
            count,
            DEFAULT_MAX_TRINITY_PACKS,
        )?;

        let mut packs = Vec::with_capacity(pack_offs.len());
        let list_len = desc.names.len().min(desc.sizes.len());
        for off in pack_offs {
            let pr = fb_root(&mut reader, total_size, off)?;
            let (h_start, h_count) = fb_vec(&mut reader, total_size, pr, 0)?;
            if h_count == 0 {
                return Err(ArchiveError::CorruptData {
                    format: "Trinity",
                    detail: format!("pack at {off:#x} has no files"),
                });
            }
            let h0 = fb_u64(&mut reader, total_size, h_start)?;
            let Some(&idx) = desc.pack_of.get(&h0) else {
                return Err(ArchiveError::CorruptData {
                    format: "Trinity",
                    detail: format!(
                        "pack at {off:#x} has file hash {h0:#018x} absent from descriptor"
                    ),
                });
            };
            if idx >= list_len {
                return Err(fb_oob(format!(
                    "pack at {off:#x} references pack index {idx} >= {list_len}"
                )));
            }
            packs.push(TrinityPackInfo {
                offset: off,
                desc_idx: idx,
                name: Arc::clone(&desc.names[idx]),
                size: desc.sizes[idx],
            });
        }
        packs.sort_by_key(|p| p.offset);

        Ok(Self {
            reader,
            total_size,
            packs,
        })
    }

    /// Returns the validated packs in ascending offset order.
    #[inline]
    pub fn packs(&self) -> &[TrinityPackInfo] {
        &self.packs
    }

    /// Parses all file entries inside the pack table starting at `pack_offset`.
    pub fn pack_entries(
        &mut self,
        pack_offset: u64,
    ) -> Result<Vec<TrinityFileEntry>, ArchiveError> {
        let pr = fb_root(&mut self.reader, self.total_size, pack_offset)?;
        let (h_start, h_count) = fb_vec(&mut self.reader, self.total_size, pr, 0)?;
        let hashes = fb_array_u64(
            &mut self.reader,
            self.total_size,
            h_start,
            h_count,
            DEFAULT_MAX_TRINITY_FILES,
        )?;
        let file_refs = fb_refs(
            &mut self.reader,
            self.total_size,
            pr,
            1,
            DEFAULT_MAX_TRINITY_FILES,
        )?;
        if file_refs.len() > hashes.len() {
            return Err(fb_oob(format!(
                "pack at {pack_offset:#x} has {} files but only {} hashes",
                file_refs.len(),
                hashes.len()
            )));
        }
        let mut entries = Vec::with_capacity(file_refs.len());
        for (k, t) in file_refs.into_iter().enumerate() {
            let compression = match fb_field(&mut self.reader, self.total_size, t, 1)? {
                Some(p) => fb_i8(&mut self.reader, self.total_size, p)?,
                None => 0,
            };
            let uncomp_size = match fb_field(&mut self.reader, self.total_size, t, 3)? {
                Some(p) => fb_u64(&mut self.reader, self.total_size, p)?,
                None => 0,
            };
            let (st, sz) = fb_vec(&mut self.reader, self.total_size, t, 4)?;
            checked_sub_range("Trinity", self.total_size, st, sz as u64)?;
            entries.push(TrinityFileEntry {
                hash: hashes[k],
                compression,
                uncomp_size,
                data_offset: st,
                data_size: sz as u64,
            });
        }
        Ok(entries)
    }

    /// Reads the raw (possibly Oodle-compressed) slice for a single pack entry.
    pub fn read_entry_raw(
        &mut self,
        entry: &TrinityFileEntry,
        max_bytes: usize,
    ) -> Result<Vec<u8>, ArchiveError> {
        checked_sub_range(
            "Trinity",
            self.total_size,
            entry.data_offset,
            entry.data_size,
        )?;
        read_bounded_vec(
            &mut self.reader,
            "Trinity",
            entry.data_offset,
            entry.data_size,
            max_bytes,
        )
    }
}

/// Synthetic file descriptor `(hash, compression, uncompressed_len, raw_bytes)` for Trinity tests.
pub type SyntheticTrinityFile<'a> = (u64, i8, u64, &'a [u8]);
/// Synthetic pack descriptor `(name, files)` for Trinity tests.
pub type SyntheticTrinityPack<'a> = (&'a str, &'a [SyntheticTrinityFile<'a>]);

/// Helper for building minimal synthetic FlatBuffers `.trpfd` + `.trpfs` pairs in unit tests.
pub fn build_synthetic_trinity(packs: &[SyntheticTrinityPack<'_>]) -> (Vec<u8>, Vec<u8>) {
    fn push_align(buf: &mut Vec<u8>, align: usize) {
        let rem = buf.len() % align;
        if rem != 0 {
            buf.resize(buf.len() + (align - rem), 0);
        }
    }
    fn patch_u32_rel(buf: &mut [u8], slot: usize, target: usize) {
        let rel = u32::try_from(target - slot).expect("forward FlatBuffers offset");
        buf[slot..slot + 4].copy_from_slice(&rel.to_le_bytes());
    }
    fn write_string(buf: &mut Vec<u8>, s: &str) -> usize {
        push_align(buf, 4);
        let at = buf.len();
        buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
        buf.push(0);
        at
    }
    fn write_vec_u64(buf: &mut Vec<u8>, vals: &[u64]) -> usize {
        push_align(buf, 4);
        let at = buf.len();
        buf.extend_from_slice(&(vals.len() as u32).to_le_bytes());
        for v in vals {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        at
    }
    fn write_vec_u8(buf: &mut Vec<u8>, vals: &[u8]) -> usize {
        push_align(buf, 4);
        let at = buf.len();
        buf.extend_from_slice(&(vals.len() as u32).to_le_bytes());
        buf.extend_from_slice(vals);
        at
    }
    fn reserve_vec_refs(buf: &mut Vec<u8>, count: usize) -> (usize, Vec<usize>) {
        push_align(buf, 4);
        let at = buf.len();
        buf.extend_from_slice(&(count as u32).to_le_bytes());
        let mut slots = Vec::with_capacity(count);
        for _ in 0..count {
            slots.push(buf.len());
            buf.extend_from_slice(&0u32.to_le_bytes());
        }
        (at, slots)
    }
    fn write_table(buf: &mut Vec<u8>, field_offsets: &[u16], body: &[u8]) -> usize {
        push_align(buf, 4);
        let vt_at = buf.len();
        let vt_len = (4 + 2 * field_offsets.len()) as u16;
        let tbl_len = (4 + body.len()) as u16;
        buf.extend_from_slice(&vt_len.to_le_bytes());
        buf.extend_from_slice(&tbl_len.to_le_bytes());
        for &off in field_offsets {
            buf.extend_from_slice(&off.to_le_bytes());
        }
        push_align(buf, 4);
        let tbl_at = buf.len();
        buf.extend_from_slice(&((tbl_at - vt_at) as i32).to_le_bytes());
        buf.extend_from_slice(body);
        tbl_at
    }

    // Build .trpfd top-down so every offset points strictly forward.
    let mut fd = vec![0u8; 4]; // root offset slot at 0
    let fd_root = write_table(&mut fd, &[4, 8, 12, 16], &[0u8; 16]);
    fd[0..4].copy_from_slice(&(fd_root as u32).to_le_bytes());

    let mut all_hashes = Vec::new();
    let mut all_fi_pack = Vec::new();
    let mut pack_sizes = Vec::new();
    let mut pack_counts = Vec::new();
    for (pi, &(_, files)) in packs.iter().enumerate() {
        let mut total_sz = 0u64;
        for &(h, _, _, payload) in files {
            all_hashes.push(h);
            all_fi_pack.push(pi as u64);
            total_sz += payload.len() as u64;
        }
        pack_sizes.push(total_sz);
        pack_counts.push(files.len() as u64);
    }

    let v_hashes = write_vec_u64(&mut fd, &all_hashes);
    patch_u32_rel(&mut fd, fd_root + 4, v_hashes);

    let (v_names, name_slots) = reserve_vec_refs(&mut fd, packs.len());
    patch_u32_rel(&mut fd, fd_root + 8, v_names);
    for (slot, &(name, _)) in name_slots.into_iter().zip(packs.iter()) {
        let s_at = write_string(&mut fd, name);
        patch_u32_rel(&mut fd, slot, s_at);
    }

    let (v_fis, fi_slots) = reserve_vec_refs(&mut fd, all_fi_pack.len());
    patch_u32_rel(&mut fd, fd_root + 12, v_fis);
    for (slot, pi) in fi_slots.into_iter().zip(all_fi_pack) {
        let fi = write_table(&mut fd, &[4], &pi.to_le_bytes());
        patch_u32_rel(&mut fd, slot, fi);
    }

    let (v_pis, pi_slots) = reserve_vec_refs(&mut fd, packs.len());
    patch_u32_rel(&mut fd, fd_root + 16, v_pis);
    for (i, slot) in pi_slots.into_iter().enumerate() {
        let mut pbody = Vec::with_capacity(16);
        pbody.extend_from_slice(&pack_sizes[i].to_le_bytes());
        pbody.extend_from_slice(&pack_counts[i].to_le_bytes());
        let pi_tbl = write_table(&mut fd, &[4, 12], &pbody);
        patch_u32_rel(&mut fd, slot, pi_tbl);
    }

    // Build .trpfs: root pointer at +8 points to the filesystem root table (top-down).
    let mut fs_buf = Vec::new();
    fs_buf.extend_from_slice(&ONEPACK_MAGIC);
    fs_buf.extend_from_slice(&0u64.to_le_bytes()); // root_ptr slot at 8

    let mut pack_roots = Vec::with_capacity(packs.len());
    for &(_, files) in packs {
        push_align(&mut fs_buf, 4);
        let pr_root = fs_buf.len();
        fs_buf.extend_from_slice(&0u32.to_le_bytes()); // rel offset to pr_tbl
        let pr_tbl = write_table(&mut fs_buf, &[4, 8], &[0u8; 8]);
        patch_u32_rel(&mut fs_buf, pr_root, pr_tbl);

        let p_hashes: Vec<u64> = files.iter().map(|&(h, _, _, _)| h).collect();
        let vh = write_vec_u64(&mut fs_buf, &p_hashes);
        patch_u32_rel(&mut fs_buf, pr_tbl + 4, vh);

        let (vf, f_slots) = reserve_vec_refs(&mut fs_buf, files.len());
        patch_u32_rel(&mut fs_buf, pr_tbl + 8, vf);
        for (slot, &(_, comp, uncomp_len, payload)) in f_slots.into_iter().zip(files.iter()) {
            let mut body = vec![0u8; 20];
            body[0] = comp as u8;
            body[1] = 0; // level
            body[4..12].copy_from_slice(&uncomp_len.to_le_bytes());
            let tbl_at = write_table(&mut fs_buf, &[0, 4, 5, 8, 16], &body);
            patch_u32_rel(&mut fs_buf, slot, tbl_at);
            let data_vec = write_vec_u8(&mut fs_buf, payload);
            patch_u32_rel(&mut fs_buf, tbl_at + 16, data_vec);
        }
        pack_roots.push(pr_root as u64);
    }

    push_align(&mut fs_buf, 4);
    let root_ptr = fs_buf.len();
    fs_buf.extend_from_slice(&0u32.to_le_bytes());
    let sr_tbl = write_table(&mut fs_buf, &[0, 4], &[0u8; 4]);
    patch_u32_rel(&mut fs_buf, root_ptr, sr_tbl);
    let v_pack_offs = write_vec_u64(&mut fs_buf, &pack_roots);
    patch_u32_rel(&mut fs_buf, sr_tbl + 4, v_pack_offs);
    fs_buf[8..16].copy_from_slice(&(root_ptr as u64).to_le_bytes());

    (fd, fs_buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn roundtrip_trpfd_and_trpfs() {
        let (fd, fs_buf) = build_synthetic_trinity(&[
            (
                "pack0.trpak",
                &[
                    (0x1111, 0, 5, b"hello"),
                    (0x2222, TRINITY_COMP_OODLE, 10, b"comp"),
                ],
            ),
            ("pack1.trpak", &[(0x3333, 0, 3, b"xyz")]),
        ]);
        let desc = parse_trpfd(&fd).unwrap();
        assert_eq!(
            desc.names.iter().map(|s| s.as_ref()).collect::<Vec<_>>(),
            vec!["pack0.trpak", "pack1.trpak"]
        );
        let total = fs_buf.len() as u64;
        let mut r = TrinityFsReader::open(Cursor::new(fs_buf), total, &desc).unwrap();
        assert_eq!(r.packs().len(), 2);
        let p0 = r.packs()[0].clone();
        let entries = r.pack_entries(p0.offset).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].hash, 0x1111);
        assert_eq!(r.read_entry_raw(&entries[0], 1024).unwrap(), b"hello");
        assert_eq!(entries[1].compression, TRINITY_COMP_OODLE);
        assert_eq!(entries[1].uncomp_size, 10);
        assert_eq!(r.read_entry_raw(&entries[1], 1024).unwrap(), b"comp");
    }

    #[test]
    fn issue_561_rejects_out_of_bounds_pack_table() {
        let (fd, mut fs_buf) = build_synthetic_trinity(&[("p.trpak", &[(1, 0, 3, b"abc")])]);
        let desc = parse_trpfd(&fd).unwrap();
        // Point root offset past EOF.
        fs_buf[8..16].copy_from_slice(&0xffff_ffffu64.to_le_bytes());
        let total = fs_buf.len() as u64;
        assert!(matches!(
            TrinityFsReader::open(Cursor::new(fs_buf), total, &desc),
            Err(ArchiveError::OutOfBounds {
                format: "Trinity",
                ..
            })
        ));

        // Corrupt descriptor root offset past EOF.
        let mut bad_fd = fd.clone();
        bad_fd[0..4].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        assert!(matches!(
            parse_trpfd(&bad_fd),
            Err(ArchiveError::OutOfBounds {
                format: "Trinity",
                ..
            })
        ));
    }
}
