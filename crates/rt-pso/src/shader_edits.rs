// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Generic, SHA-256-verified `SED1` SPIR-V profile shader edit applier.
//!
//! Packs and `.pnk` kits may carry `shader_edits.bin` and `shader_edits_optional.bin` encoded in
//! the `SED1` delta format. Each entry matches an exact input module by `(byte_len, sha256_before)`,
//! replays a bounded copy/literal word stream, and verifies the resulting module's exact length,
//! SPIR-V magic, and `sha256_after`. Any mismatch, corruption, or bounds error fails closed and
//! leaves the original module untouched.

use rt_config::vulkan::ProfileEditsConfig;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const MAGIC: &[u8; 4] = b"SED1";
const HEADER_LEN: usize = 8;
const ENTRY_LEN: usize = 80;
const COPY_FLAG: u32 = 1u32 << 31;
const SPIRV_MAGIC: u32 = 0x0723_0203;
const MIN_SPIRV_BYTES: usize = 20;

const REQUIRED_FILE: &str = "shader_edits.bin";
const OPTIONAL_FILE: &str = "shader_edits_optional.bin";
const SIBLING_SUBDIRS: [&str; 3] = ["", "shaders/base", "profile"];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    sha256_before: [u8; 32],
    sha256_after: [u8; 32],
    len_before: u32,
    len_after: u32,
    offset: u32,
    edit_len: u32,
}

/// A validated `SED1` table ready for lock-free lookups.
#[derive(Debug, Clone)]
pub struct ShaderEditTable {
    entries: Vec<Entry>,
    payload: Vec<u8>,
}

struct LoadedTables {
    required: Option<ShaderEditTable>,
    optional: Option<ShaderEditTable>,
}

static TABLES: OnceLock<LoadedTables> = OnceLock::new();
static APPLIED_COUNT: AtomicU64 = AtomicU64::new(0);
static FAILED_COUNT: AtomicU64 = AtomicU64::new(0);
static REJECTED_SUBGROUP_COUNT: AtomicU64 = AtomicU64::new(0);

const OP_CAPABILITY: u32 = 17;
const OP_FUNCTION: u32 = 54;

/// `VkSubgroupFeatureFlagBits` for `OpCapability GroupNonUniform*` (`61..=68`).
fn group_non_uniform_bit(cap: u32) -> u32 {
    match cap {
        61 => 0x01, // Basic
        62 => 0x02, // Vote
        63 => 0x04, // Arithmetic
        64 => 0x08, // Ballot
        65 => 0x10, // Shuffle
        66 => 0x20, // ShuffleRelative
        67 => 0x40, // Clustered
        68 => 0x80, // Quad
        _ => 0,
    }
}

/// Scans `OpCapability` declarations before the first `OpFunction` and returns the bitmask of
/// `GroupNonUniform*` subgroup features required by `words`.
pub fn subgroup_caps_mask(words: &[u32]) -> u32 {
    if words.len() < 5 || words[0] != SPIRV_MAGIC {
        return 0;
    }
    let mut mask = 0u32;
    let mut i = 5usize;
    while i < words.len() {
        let head = words[i];
        let len = (head >> 16) as usize;
        let op = head & 0xffff;
        if len == 0 || i + len > words.len() || op == OP_FUNCTION {
            break;
        }
        if op == OP_CAPABILITY && len >= 2 {
            mask |= group_non_uniform_bit(words[i + 1]);
        }
        i += len;
    }
    mask
}

/// Returns `GroupNonUniform*` subgroup bits introduced by `after` relative to `before`.
pub fn introduced_subgroup_ops(before: &[u32], after: &[u32]) -> u32 {
    subgroup_caps_mask(after) & !subgroup_caps_mask(before)
}

/// Returns `true` when an edited module introduces no unsupported or one-lane subgroup capability.
pub fn edit_allowed(before: &[u32], after: &[u32], subgroup_ops: u32, one_lane: bool) -> bool {
    let added = introduced_subgroup_ops(before, after);
    if added == 0 {
        return true;
    }
    if one_lane {
        return false;
    }
    subgroup_ops == 0 || (added & !subgroup_ops) == 0
}

fn log_line(msg: &str) {
    if let Some(m) = crate::module::maker() {
        m.host.log(msg);
    } else {
        use std::io::Write as _;
        let _ = std::io::stderr().write_all(format!("[dm] [vk] {msg}\n").as_bytes());
    }
}

fn u32_le(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn sha256_digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn words_to_le_bytes(words: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(words.len() * 4);
    for &w in words {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

fn bytes_to_words(bytes: &[u8]) -> Option<Vec<u32>> {
    if bytes.len() < MIN_SPIRV_BYTES || bytes.len() % 4 != 0 {
        return None;
    }
    let words: Vec<u32> = bytes
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect();
    if words.first().copied() != Some(SPIRV_MAGIC) {
        return None;
    }
    Some(words)
}

impl ShaderEditTable {
    /// Parses and validates a complete `SED1` file buffer.
    pub fn parse(data: &[u8]) -> Result<Self, String> {
        if data.len() < HEADER_LEN {
            return Err("truncated SED1 header".into());
        }
        if &data[0..4] != MAGIC {
            return Err("invalid SED1 magic".into());
        }
        let count = u32_le(data, 4) as usize;
        let table_bytes = count
            .checked_mul(ENTRY_LEN)
            .ok_or_else(|| "SED1 entry count overflow".to_string())?;
        let payload_start = HEADER_LEN
            .checked_add(table_bytes)
            .ok_or_else(|| "SED1 table size overflow".to_string())?;
        if data.len() < payload_start {
            return Err("truncated SED1 entry table".into());
        }

        let payload = &data[payload_start..];
        let mut entries = Vec::with_capacity(count);
        let mut prev_key: Option<(u32, [u8; 32])> = None;

        for i in 0..count {
            let base = HEADER_LEN + i * ENTRY_LEN;
            let row = &data[base..base + ENTRY_LEN];
            let mut sha256_before = [0u8; 32];
            let mut sha256_after = [0u8; 32];
            sha256_before.copy_from_slice(&row[0..32]);
            sha256_after.copy_from_slice(&row[32..64]);
            let len_before = u32_le(row, 64);
            let len_after = u32_le(row, 68);
            let offset = u32_le(row, 72);
            let edit_len = u32_le(row, 76);

            let key = (len_before, sha256_before);
            if let Some(prev) = prev_key
                && key <= prev
            {
                return Err(format!("SED1 entry {i} out of order or duplicate"));
            }
            prev_key = Some(key);

            let before_usize = len_before as usize;
            let after_usize = len_after as usize;
            if before_usize < MIN_SPIRV_BYTES || before_usize % 4 != 0 {
                return Err(format!("SED1 entry {i}: invalid len_before {len_before}"));
            }
            if after_usize < MIN_SPIRV_BYTES || after_usize % 4 != 0 {
                return Err(format!("SED1 entry {i}: invalid len_after {len_after}"));
            }
            let off_usize = offset as usize;
            let edit_usize = edit_len as usize;
            if edit_usize % 4 != 0 {
                return Err(format!("SED1 entry {i}: unaligned edit_len {edit_len}"));
            }
            let end = off_usize
                .checked_add(edit_usize)
                .ok_or_else(|| format!("SED1 entry {i}: payload offset overflow"))?;
            if end > payload.len() {
                return Err(format!("SED1 entry {i}: edit stream out of bounds"));
            }

            entries.push(Entry {
                sha256_before,
                sha256_after,
                len_before,
                len_after,
                offset,
                edit_len,
            });
        }

        Ok(Self {
            entries,
            payload: payload.to_vec(),
        })
    }

    /// Number of entries in this table.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether this table holds no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Finds the entry matching `before_bytes` by length first (no hashing on length misses),
    /// then by exact SHA-256.
    fn find(&self, before_bytes: &[u8]) -> Option<&Entry> {
        let len_u32 = u32::try_from(before_bytes.len()).ok()?;
        let start = self.entries.partition_point(|e| e.len_before < len_u32);
        if start >= self.entries.len() || self.entries[start].len_before != len_u32 {
            return None;
        }
        let end = self.entries.partition_point(|e| e.len_before <= len_u32);
        let digest = sha256_digest(before_bytes);
        let slice = &self.entries[start..end];
        let idx = slice
            .binary_search_by_key(&digest, |e| e.sha256_before)
            .ok()?;
        Some(&slice[idx])
    }

    /// Applies the matching edit (if any) to SPIR-V bytes, failing closed with `Err` on corruption.
    pub fn apply_checked(&self, before_bytes: &[u8]) -> Result<Option<Vec<u32>>, String> {
        if before_bytes.len() < MIN_SPIRV_BYTES || before_bytes.len() % 4 != 0 {
            return Ok(None);
        }
        let Some(entry) = self.find(before_bytes) else {
            return Ok(None);
        };
        let Some(before_words) = bytes_to_words(before_bytes) else {
            return Err("input module is not valid SPIR-V".into());
        };
        let out_words = decode_edit(
            &before_words,
            entry.len_after as usize / 4,
            &self.payload,
            entry.offset as usize,
            entry.edit_len as usize,
        )?;
        if out_words.first().copied() != Some(SPIRV_MAGIC) {
            return Err("edited module missing SPIR-V magic".into());
        }
        let out_bytes = words_to_le_bytes(&out_words);
        if out_bytes.len() != entry.len_after as usize {
            return Err(format!(
                "edited module length mismatch: got {}, expected {}",
                out_bytes.len(),
                entry.len_after
            ));
        }
        let actual_after = sha256_digest(&out_bytes);
        if actual_after != entry.sha256_after {
            return Err("edited module sha256_after mismatch".into());
        }
        Ok(Some(out_words))
    }

    /// Applies a matching edit to SPIR-V bytes, logging once on failure and returning `None`.
    pub fn apply(&self, before_bytes: &[u8]) -> Option<Vec<u32>> {
        match self.apply_checked(before_bytes) {
            Ok(res) => res,
            Err(why) => {
                let n = FAILED_COUNT.fetch_add(1, Relaxed) + 1;
                if n == 1 {
                    log_line(&format!(
                        "profile shader edits: verification failed ({why}); keeping original module"
                    ));
                }
                None
            }
        }
    }
}

fn decode_edit(
    before_words: &[u32],
    expected_out_words: usize,
    payload: &[u8],
    offset: usize,
    edit_len: usize,
) -> Result<Vec<u32>, String> {
    let end = offset
        .checked_add(edit_len)
        .ok_or_else(|| "edit offset overflow".to_string())?;
    let stream = payload
        .get(offset..end)
        .ok_or_else(|| "edit stream out of payload bounds".to_string())?;
    if stream.len() % 4 != 0 {
        return Err("edit stream is not 4-byte aligned".into());
    }

    let mut out = Vec::new();
    out.try_reserve_exact(expected_out_words)
        .map_err(|_| format!("cannot reserve {expected_out_words} output words"))?;

    let mut cursor = 0usize;
    while cursor < stream.len() {
        let op = u32_le(stream, cursor);
        cursor += 4;
        if (op & COPY_FLAG) != 0 {
            let n = (op & !COPY_FLAG) as usize;
            let pos_end = cursor
                .checked_add(4)
                .ok_or_else(|| "copy cursor overflow".to_string())?;
            if pos_end > stream.len() {
                return Err("truncated COPY position".into());
            }
            let pos = u32_le(stream, cursor) as usize;
            cursor = pos_end;
            let src_end = pos
                .checked_add(n)
                .ok_or_else(|| "COPY source range overflow".to_string())?;
            let src = before_words
                .get(pos..src_end)
                .ok_or_else(|| "COPY source range out of bounds".to_string())?;
            let out_end = out
                .len()
                .checked_add(n)
                .ok_or_else(|| "COPY output length overflow".to_string())?;
            if out_end > expected_out_words {
                return Err("COPY exceeds declared len_after".into());
            }
            out.extend_from_slice(src);
        } else {
            let n = op as usize;
            let lit_bytes = n
                .checked_mul(4)
                .ok_or_else(|| "literal byte count overflow".to_string())?;
            let lit_end = cursor
                .checked_add(lit_bytes)
                .ok_or_else(|| "literal cursor overflow".to_string())?;
            if lit_end > stream.len() {
                return Err("truncated literal run".into());
            }
            let out_end = out
                .len()
                .checked_add(n)
                .ok_or_else(|| "literal output length overflow".to_string())?;
            if out_end > expected_out_words {
                return Err("literal run exceeds declared len_after".into());
            }
            for chunk in stream[cursor..lit_end].chunks_exact(4) {
                out.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
            }
            cursor = lit_end;
        }
    }

    if out.len() != expected_out_words {
        return Err(format!(
            "decoded word count {} does not match len_after ({expected_out_words})",
            out.len()
        ));
    }
    Ok(out)
}

fn discover_path(explicit: Option<&str>, profile_path: Option<&str>, file_name: &str) -> Option<PathBuf> {
    if let Some(p) = explicit.filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let profile = Path::new(profile_path.filter(|s| !s.is_empty())?);
    let dir = profile.parent()?;
    for sub in SIBLING_SUBDIRS {
        let candidate = if sub.is_empty() {
            dir.join(file_name)
        } else {
            dir.join(sub).join(file_name)
        };
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn load_table(path: Option<PathBuf>, label: &str) -> Option<ShaderEditTable> {
    let path = path?;
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => {
            log_line(&format!(
                "profile shader edits: failed to read {label} {}: {e}",
                path.display()
            ));
            return None;
        }
    };
    match ShaderEditTable::parse(&bytes) {
        Ok(table) => {
            log_line(&format!(
                "profile shader edits: loaded {} entries from {}",
                table.len(),
                path.display()
            ));
            (!table.is_empty()).then_some(table)
        }
        Err(why) => {
            log_line(&format!(
                "profile shader edits: rejected {} ({why})",
                path.display()
            ));
            None
        }
    }
}

fn load_from_config(cfg: &ProfileEditsConfig) -> LoadedTables {
    let required = if cfg.enabled {
        let path = discover_path(
            cfg.path.as_deref(),
            cfg.profile_path.as_deref(),
            REQUIRED_FILE,
        );
        load_table(path, REQUIRED_FILE)
    } else {
        None
    };
    let optional = if cfg.optional_enabled {
        let path = discover_path(
            cfg.optional_path.as_deref(),
            cfg.profile_path.as_deref(),
            OPTIONAL_FILE,
        );
        load_table(path, OPTIONAL_FILE)
    } else {
        None
    };
    LoadedTables { required, optional }
}

fn loaded_tables() -> &'static LoadedTables {
    TABLES.get_or_init(|| load_from_config(rt_config::vulkan::profile_edits_config()))
}

/// Applies the first matching loaded `SED1` profile shader edit to decoded SPIR-V bytes,
/// rejecting edits that introduce `GroupNonUniform*` capabilities unsupported by `subgroup_ops`
/// (when non-zero) or any new `GroupNonUniform*` capability on a `one_lane` stage.
pub fn apply_bytes_for(
    before_bytes: &[u8],
    subgroup_ops: u32,
    one_lane: bool,
    shader_key: u64,
) -> Option<Vec<u32>> {
    let tables = loaded_tables();
    if tables.required.is_none() && tables.optional.is_none() {
        return None;
    }
    let out = tables
        .required
        .as_ref()
        .and_then(|t| t.apply(before_bytes))
        .or_else(|| tables.optional.as_ref().and_then(|t| t.apply(before_bytes)))?;
    if let Some(before_words) = bytes_to_words(before_bytes)
        && !edit_allowed(&before_words, &out, subgroup_ops, one_lane)
    {
        let added = introduced_subgroup_ops(&before_words, &out);
        let n = REJECTED_SUBGROUP_COUNT.fetch_add(1, Relaxed) + 1;
        if n <= 8 {
            log_line(&format!(
                "profile shader edits: skipped edit on {shader_key:016x} (adds subgroup ops {added:#x}, device supports {subgroup_ops:#x}, one_lane={one_lane}); keeping original module"
            ));
        }
        return None;
    }
    let k = APPLIED_COUNT.fetch_add(1, Relaxed) + 1;
    if k.is_power_of_two() {
        log_line(&format!(
            "profile shader edits: applied {k} module(s) (latest {} -> {} bytes)",
            before_bytes.len(),
            out.len() * 4
        ));
    }
    Some(out)
}

/// Applies the first matching loaded `SED1` profile shader edit to decoded SPIR-V bytes.
///
/// Returns `Some(new_words)` when an edit matched and passed all SHA-256 and structural checks,
/// or `None` when disabled, no table is loaded, no entry matches, or validation fails.
pub fn apply_bytes(before_bytes: &[u8]) -> Option<Vec<u32>> {
    apply_bytes_for(before_bytes, 0, false, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_bytes(s: &str) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap();
        }
        out
    }

    fn spv(body: &[u32]) -> Vec<u8> {
        let mut words = vec![SPIRV_MAGIC, 0x0001_0300, 0, 16, 0];
        words.extend_from_slice(body);
        words_to_le_bytes(&words)
    }

    fn op_copy(pos: u32, count: u32) -> Vec<u8> {
        let mut b = Vec::with_capacity(8);
        b.extend_from_slice(&(COPY_FLAG | count).to_le_bytes());
        b.extend_from_slice(&pos.to_le_bytes());
        b
    }

    fn op_lit(words: &[u32]) -> Vec<u8> {
        let mut b = Vec::with_capacity(4 + words.len() * 4);
        b.extend_from_slice(&(words.len() as u32).to_le_bytes());
        for &w in words {
            b.extend_from_slice(&w.to_le_bytes());
        }
        b
    }

    fn build_sed1(rows: &[(Vec<u8>, Vec<u8>, Vec<u8>)]) -> Vec<u8> {
        let mut payload = Vec::new();
        let mut entries: Vec<Entry> = Vec::new();
        for (before, after, edit) in rows {
            let offset = payload.len() as u32;
            payload.extend_from_slice(edit);
            entries.push(Entry {
                sha256_before: sha256_digest(before),
                sha256_after: sha256_digest(after),
                len_before: before.len() as u32,
                len_after: after.len() as u32,
                offset,
                edit_len: edit.len() as u32,
            });
        }
        entries.sort_by_key(|r| (r.len_before, r.sha256_before));
        let mut out = Vec::with_capacity(HEADER_LEN + entries.len() * ENTRY_LEN + payload.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for e in entries {
            out.extend_from_slice(&e.sha256_before);
            out.extend_from_slice(&e.sha256_after);
            out.extend_from_slice(&e.len_before.to_le_bytes());
            out.extend_from_slice(&e.len_after.to_le_bytes());
            out.extend_from_slice(&e.offset.to_le_bytes());
            out.extend_from_slice(&e.edit_len.to_le_bytes());
        }
        out.extend_from_slice(&payload);
        out
    }

    #[test]
    fn sha256_fips_vectors() {
        assert_eq!(
            sha256_digest(b""),
            hex_bytes("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        );
        assert_eq!(
            sha256_digest(b"abc"),
            hex_bytes("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
    }

    #[test]
    fn copy_and_literal_round_trip_same_grow_and_shrink() {
        // Same length: replace middle instruction.
        let before_same = spv(&[0x1111, 0x2222, 0x3333]);
        let after_same = spv(&[0x1111, 0x9999, 0x3333]);
        let edit_same = [op_copy(0, 6), op_lit(&[0x9999]), op_copy(7, 1)].concat();

        // Grow: insert 3 literal words.
        let before_grow = spv(&[0xAAAA, 0xBBBB]);
        let after_grow = spv(&[0xAAAA, 0xCCCC, 0xDDDD, 0xEEEE, 0xBBBB]);
        let edit_grow = [
            op_copy(0, 6),
            op_lit(&[0xCCCC, 0xDDDD, 0xEEEE]),
            op_copy(6, 1),
        ]
        .concat();

        // Shrink: drop 2 words.
        let before_shrink = spv(&[0x01, 0x02, 0x03, 0x04]);
        let after_shrink = spv(&[0x01, 0x04]);
        let edit_shrink = [op_copy(0, 6), op_copy(8, 1)].concat();

        let blob = build_sed1(&[
            (before_same.clone(), after_same.clone(), edit_same),
            (before_grow.clone(), after_grow.clone(), edit_grow),
            (before_shrink.clone(), after_shrink.clone(), edit_shrink),
        ]);
        let table = ShaderEditTable::parse(&blob).unwrap();
        assert_eq!(table.len(), 3);

        for (before, after) in [
            (before_same, after_same),
            (before_grow, after_grow),
            (before_shrink, after_shrink),
        ] {
            let got = table.apply(&before).expect("matching edit");
            assert_eq!(words_to_le_bytes(&got), after);
        }
    }

    #[test]
    fn wrong_sha256_before_is_clean_miss() {
        let before = spv(&[1, 2, 3]);
        let other_same_len = spv(&[1, 2, 4]);
        let other_diff_len = spv(&[1, 2]);
        let after = spv(&[9, 9, 9]);
        let edit = [op_copy(0, 5), op_lit(&[9, 9, 9])].concat();
        let table = ShaderEditTable::parse(&build_sed1(&[(before, after, edit)])).unwrap();

        assert!(table.apply_checked(&other_same_len).unwrap().is_none());
        assert!(table.apply_checked(&other_diff_len).unwrap().is_none());
    }

    #[test]
    fn wrong_sha256_after_fails_closed() {
        let before = spv(&[1, 2, 3]);
        let after = spv(&[9, 9, 9]);
        let edit = [op_copy(0, 5), op_lit(&[8, 9, 9])].concat();
        let table = ShaderEditTable::parse(&build_sed1(&[(before.clone(), after, edit)])).unwrap();

        let err = table.apply_checked(&before).unwrap_err();
        assert!(err.contains("sha256_after"), "got {err}");
        assert!(table.apply(&before).is_none());
    }

    #[test]
    fn out_of_bounds_copy_pos_and_literal_fail_closed() {
        let before = spv(&[1, 2]); // 7 words
        let after = spv(&[1, 2]);

        // Copy pos past end of input.
        let bad_pos = op_copy(99, 1);
        let t = ShaderEditTable::parse(&build_sed1(&[(before.clone(), after.clone(), bad_pos)]))
            .unwrap();
        assert!(t.apply_checked(&before).is_err());

        // Copy count overflowing past end of input.
        let bad_count = op_copy(5, 10);
        let t = ShaderEditTable::parse(&build_sed1(&[(before.clone(), after.clone(), bad_count)]))
            .unwrap();
        assert!(t.apply_checked(&before).is_err());

        // Copy count overflowing usize addition when pos is near u32::MAX.
        let overflow_copy = op_copy(u32::MAX - 1, 10);
        let t = ShaderEditTable::parse(&build_sed1(&[(
            before.clone(),
            after.clone(),
            overflow_copy,
        )]))
        .unwrap();
        assert!(t.apply_checked(&before).is_err());

        // Truncated COPY missing pos word.
        let trunc_copy = (COPY_FLAG | 1).to_le_bytes().to_vec();
        let t = ShaderEditTable::parse(&build_sed1(&[(
            before.clone(),
            after.clone(),
            trunc_copy,
        )]))
        .unwrap();
        assert!(t.apply_checked(&before).is_err());

        // Literal claiming more words than stream contains.
        let bad_lit = [5u32.to_le_bytes(), 1u32.to_le_bytes()].concat();
        let t = ShaderEditTable::parse(&build_sed1(&[(before.clone(), after.clone(), bad_lit)]))
            .unwrap();
        assert!(t.apply_checked(&before).is_err());

        // Literal exceeding declared len_after.
        let too_long = [op_copy(0, 5), op_lit(&[1, 2, 3])].concat();
        let t = ShaderEditTable::parse(&build_sed1(&[(before.clone(), after, too_long)])).unwrap();
        assert!(t.apply_checked(&before).is_err());
    }

    #[test]
    fn bad_spirv_magic_fails_closed() {
        let mut before = spv(&[1, 2]);
        let mut after = spv(&[3, 4]);
        after[0] = 0xDE;
        let edit = [op_copy(0, 5), op_lit(&[3, 4])].concat();
        let bad_out =
            ShaderEditTable::parse(&build_sed1(&[(before.clone(), after, edit)])).unwrap();
        assert!(bad_out.apply_checked(&before).is_err());

        before[0] = 0xAD;
        let good_after = spv(&[3, 4]);
        let edit2 = [op_copy(0, 5), op_lit(&[3, 4])].concat();
        let bad_in =
            ShaderEditTable::parse(&build_sed1(&[(before.clone(), good_after, edit2)])).unwrap();
        assert!(bad_in.apply_checked(&before).is_err());
    }

    #[test]
    fn truncated_header_table_and_corrupt_entries_fail_closed() {
        assert!(ShaderEditTable::parse(b"").is_err());
        assert!(ShaderEditTable::parse(b"SED1").is_err());
        assert!(ShaderEditTable::parse(b"BAD!\x00\x00\x00\x00").is_err());

        // Claims 1 entry but table is missing.
        let mut trunc = Vec::from(&b"SED1\x01\x00\x00\x00"[..]);
        trunc.extend_from_slice(&[0u8; ENTRY_LEN - 1]);
        assert!(ShaderEditTable::parse(&trunc).is_err());

        // Unsorted / duplicate entries.
        let b1 = spv(&[1, 2]);
        let b2 = spv(&[1, 2, 3]);
        let edit = op_copy(0, 7);
        let mut blob = build_sed1(&[(b1.clone(), b1.clone(), edit.clone()), (b2.clone(), b2, edit)]);
        // Swap the two 80-byte entries so len_before goes backwards.
        let e0 = blob[HEADER_LEN..HEADER_LEN + ENTRY_LEN].to_vec();
        let e1 = blob[HEADER_LEN + ENTRY_LEN..HEADER_LEN + 2 * ENTRY_LEN].to_vec();
        blob[HEADER_LEN..HEADER_LEN + ENTRY_LEN].copy_from_slice(&e1);
        blob[HEADER_LEN + ENTRY_LEN..HEADER_LEN + 2 * ENTRY_LEN].copy_from_slice(&e0);
        assert!(ShaderEditTable::parse(&blob).is_err());

        // Payload out of bounds.
        let mut oob = build_sed1(&[(b1.clone(), b1, op_copy(0, 7))]);
        oob[HEADER_LEN + 76..HEADER_LEN + 80].copy_from_slice(&999u32.to_le_bytes());
        assert!(ShaderEditTable::parse(&oob).is_err());
    }

    #[test]
    fn disabled_switches_and_sibling_discovery() {
        let dir = std::env::temp_dir().join(format!("peanuts-sed1-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sub = dir.join("shaders").join("base");
        std::fs::create_dir_all(&sub).unwrap();
        let profile = dir.join("profile.bin");
        std::fs::write(&profile, b"p").unwrap();

        let before = spv(&[1, 2]);
        let after = spv(&[1, 9]);
        let edit = [op_copy(0, 6), op_lit(&[9])].concat();
        let req_path = sub.join(REQUIRED_FILE);
        std::fs::write(&req_path, build_sed1(&[(before.clone(), after.clone(), edit)])).unwrap();

        // Sibling discovery finds shaders/base/shader_edits.bin.
        let cfg = ProfileEditsConfig {
            enabled: true,
            optional_enabled: true,
            path: None,
            optional_path: None,
            profile_path: Some(profile.to_string_lossy().into_owned()),
        };
        let loaded = load_from_config(&cfg);
        assert!(loaded.required.is_some());
        assert!(loaded.optional.is_none());
        let got = loaded.required.unwrap().apply(&before).unwrap();
        assert_eq!(words_to_le_bytes(&got), after);

        // Disabled switch skips loading completely.
        let disabled = ProfileEditsConfig {
            enabled: false,
            optional_enabled: false,
            ..cfg.clone()
        };
        let loaded_off = load_from_config(&disabled);
        assert!(loaded_off.required.is_none());
        assert!(loaded_off.optional.is_none());

        // Explicit path overrides sibling discovery.
        let explicit = dir.join("override.bin");
        let after2 = spv(&[7, 9]);
        let edit2 = [op_copy(0, 5), op_lit(&[7, 9])].concat();
        std::fs::write(&explicit, build_sed1(&[(before.clone(), after2.clone(), edit2)])).unwrap();
        let cfg_exp = ProfileEditsConfig {
            path: Some(explicit.to_string_lossy().into_owned()),
            ..cfg
        };
        let loaded_exp = load_from_config(&cfg_exp);
        let got2 = loaded_exp.required.unwrap().apply(&before).unwrap();
        assert_eq!(words_to_le_bytes(&got2), after2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn subgroup_edit_guard_rejects_unsupported_and_one_lane_caps() {
        let op_cap = |c: u32| [(2u32 << 16) | OP_CAPABILITY, c];
        let op_fn = [(5u32 << 16) | OP_FUNCTION, 1, 2, 0, 3];
        let mut before = vec![SPIRV_MAGIC, 0x0001_0300, 0, 16, 0];
        before.extend_from_slice(&op_cap(61)); // GroupNonUniform
        before.extend_from_slice(&op_fn);
        let mut after = vec![SPIRV_MAGIC, 0x0001_0300, 0, 16, 0];
        after.extend_from_slice(&op_cap(61));
        after.extend_from_slice(&op_cap(67)); // GroupNonUniformClustered (0x40)
        after.extend_from_slice(&op_fn);

        assert_eq!(introduced_subgroup_ops(&before, &after), 0x40);
        // Qualcomm 512.676.53 reports 0xbf (missing 0x40 Clustered).
        assert!(!edit_allowed(&before, &after, 0xbf, false));
        // Devices reporting 0xff accept Clustered when not running one-lane.
        assert!(edit_allowed(&before, &after, 0xff, false));
        // One-lane stages reject any newly introduced GroupNonUniform* capability.
        assert!(!edit_allowed(&before, &after, 0xff, true));
        // Edits adding no subgroup capability pass regardless of caps or one-lane mode.
        assert!(edit_allowed(&before, &before, 0xbf, true));
        // Zero mask means unknown (standalone caller without device info).
        assert!(edit_allowed(&before, &after, 0, false));
    }
}
