// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Resumable `.rb` batch shard format (`DMVKBAT1`) matching `packer/vk_android_build.py`.
//!
//! Version 1 matches Python's exact `DMVKBAT1` layout for byte-level interoperability:
//! - Header (16 bytes): `b"DMVKBAT1"` + `ver: u32le (1)` + `count: u32le`
//! - Records (`count`x): `json_len: u32le` + `json_bytes` + `module_bytes...`
//! - Footer (16 bytes): `total_size: u64le` + `b"DMVKBAT1"`
//!
//! Version 2 adds per-record CRC32 framing for resumable append-only writes:
//! - Header (16 bytes): `b"DMVKBAT1"` + `ver: u32le (2)` + `count: u32le`
//! - Records (`count`x): `json_len: u32le` + `crc32: u32le` + `json_bytes` + `module_bytes...`
//! - Footer (16 bytes): `total_size: u64le` + `b"DMVKBAT1"`
//!
//! Both versions are read transparently by `scan_shard`.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use crc32fast::Hasher as Crc32Hasher;
use serde::{Deserialize, Serialize};

use crate::error::ShaderChainError;
use crate::library::{TempFileGuard, ensure_parent_dir};

/// Shard magic bytes (`DMVKBAT1`).
pub const SHARD_MAGIC: &[u8; 8] = b"DMVKBAT1";
pub const SHARD_VERSION_V1: u32 = 1;
pub const SHARD_VERSION_V2: u32 = 2;
pub const SHARD_HEADER_SIZE: u64 = 16;
pub const SHARD_FOOTER_SIZE: u64 = 16;
pub const SHARD_CHUNK: usize = 512;
const MAX_SHARD_JSON_BYTES: u64 = 16 * 1024 * 1024;
const MAX_PREALLOC_ENTRIES: usize = 4096;

/// Expected build stamp used to decide whether a cached shard entry may be reused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShardStamp {
    pub vk_tools: String,
    pub inputs: String,
    pub raw: bool,
    pub zstd_level: i32,
    pub validator: String,
}

impl ShardStamp {
    /// Returns true if `head` matches this stamp, `expected_key`, and `expected_pairs`.
    pub fn matches(
        &self,
        head: &ShardHead,
        expected_key: &str,
        expected_pairs: Option<&str>,
    ) -> bool {
        head.vk == self.vk_tools
            && head.inputs == self.inputs
            && head.raw == self.raw
            && head.zstd == self.zstd_level
            && head.val == self.validator
            && head.key == expected_key
            && head.pairs.as_deref() == expected_pairs
    }
}

/// JSON header stored for each shard record (matches `_make_head` in `vk_android_build.py`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ShardHead {
    pub vk: String,
    pub inputs: String,
    pub raw: bool,
    pub zstd: i32,
    pub val: String,
    pub key: String,
    pub pairs: Option<String>,
    pub stage: String,
    pub st: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eh: Option<String>,
    pub err: String,
    pub ps_inputs: Option<Vec<u32>>,
    pub refl: Option<serde_json::Value>,
    /// `[variant, decompressed_size, stored_len, codec]`
    pub modules: Vec<[u64; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reused: Option<String>,
}

/// One entry ready to be written into a `.rb` shard.
#[derive(Debug, Clone)]
pub struct ShardWriteItem {
    pub head: ShardHead,
    /// Stored bytes for each module, aligned in order with `head.modules`.
    pub module_payloads: Vec<Vec<u8>>,
}

/// A scanned entry located inside a `.rb` shard.
#[derive(Debug, Clone)]
pub struct ScannedEntry {
    pub head: ShardHead,
    /// Byte offset inside the shard file where the first module's stored bytes begin.
    pub mod_off: u64,
}

/// Location of a cached shader key inside a `.rb` shard.
#[derive(Debug, Clone)]
pub struct ShardLocation {
    pub path: PathBuf,
    pub mod_off: u64,
    pub head: ShardHead,
}

/// Writes an atomic `DMVKBAT1` v1 batch shard (exact compatibility with `vk_android_build.py`).
pub fn write_shard_v1(path: &Path, items: &[ShardWriteItem]) -> Result<(), ShaderChainError> {
    if items.is_empty() {
        return Ok(());
    }
    ensure_parent_dir(path)?;
    let tmp = temp_sibling_path(path);
    let guard = TempFileGuard::new(tmp.clone());
    let mut f = File::create(&tmp)?;
    let count = u32::try_from(items.len())
        .map_err(|_| ShaderChainError::Format("shard item count exceeds u32".into()))?;
    f.write_all(SHARD_MAGIC)?;
    f.write_all(&SHARD_VERSION_V1.to_le_bytes())?;
    f.write_all(&count.to_le_bytes())?;
    let mut total = SHARD_HEADER_SIZE;
    for item in items {
        validate_payload_lengths(item)?;
        let json = serde_json::to_vec(&item.head)?;
        let jlen = u32::try_from(json.len())
            .map_err(|_| ShaderChainError::Format("shard JSON header exceeds u32".into()))?;
        f.write_all(&jlen.to_le_bytes())?;
        f.write_all(&json)?;
        total += 4 + json.len() as u64;
        for payload in &item.module_payloads {
            f.write_all(payload)?;
            total += payload.len() as u64;
        }
    }
    total += SHARD_FOOTER_SIZE;
    f.write_all(&total.to_le_bytes())?;
    f.write_all(SHARD_MAGIC)?;
    f.flush()?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path)?;
    guard.disarm();
    Ok(())
}

/// Writes an atomic `DMVKBAT1` v2 batch shard with per-record CRC32 framing.
pub fn write_shard_v2(path: &Path, items: &[ShardWriteItem]) -> Result<(), ShaderChainError> {
    if items.is_empty() {
        return Ok(());
    }
    ensure_parent_dir(path)?;
    let tmp = temp_sibling_path(path);
    let guard = TempFileGuard::new(tmp.clone());
    let mut f = File::create(&tmp)?;
    let count = u32::try_from(items.len())
        .map_err(|_| ShaderChainError::Format("shard item count exceeds u32".into()))?;
    f.write_all(SHARD_MAGIC)?;
    f.write_all(&SHARD_VERSION_V2.to_le_bytes())?;
    f.write_all(&count.to_le_bytes())?;
    let mut total = SHARD_HEADER_SIZE;
    for item in items {
        validate_payload_lengths(item)?;
        let json = serde_json::to_vec(&item.head)?;
        let jlen = u32::try_from(json.len())
            .map_err(|_| ShaderChainError::Format("shard JSON header exceeds u32".into()))?;
        let crc = record_crc32(&json, &item.module_payloads);
        f.write_all(&jlen.to_le_bytes())?;
        f.write_all(&crc.to_le_bytes())?;
        f.write_all(&json)?;
        total += 8 + json.len() as u64;
        for payload in &item.module_payloads {
            f.write_all(payload)?;
            total += payload.len() as u64;
        }
    }
    total += SHARD_FOOTER_SIZE;
    f.write_all(&total.to_le_bytes())?;
    f.write_all(SHARD_MAGIC)?;
    f.flush()?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path)?;
    guard.disarm();
    Ok(())
}

/// Resumable append-only `DMVKBAT1` v2 shard writer with per-record CRC32 and torn-tail recovery.
pub struct ShardAppender {
    path: PathBuf,
    file: File,
    count: u32,
    write_pos: u64,
    dirty: bool,
}

impl ShardAppender {
    /// Opens an existing v2 shard (recovering valid prefix up to any torn tail) or creates a new one.
    pub fn open(path: &Path) -> Result<(Self, Vec<ScannedEntry>), ShaderChainError> {
        if path.exists() {
            let mut file = OpenOptions::new().read(true).write(true).open(path)?;
            let file_len = file.metadata()?.len();
            if file_len < SHARD_HEADER_SIZE {
                // Rewrite a valid empty v2 header so truncated shards (< 16 bytes) never persist garbage.
                file.seek(SeekFrom::Start(0))?;
                file.write_all(SHARD_MAGIC)?;
                file.write_all(&SHARD_VERSION_V2.to_le_bytes())?;
                file.write_all(&0u32.to_le_bytes())?;
                let mut app = Self {
                    path: path.to_path_buf(),
                    file,
                    count: 0,
                    write_pos: SHARD_HEADER_SIZE,
                    dirty: true,
                };
                app.flush()?;
                app.file.seek(SeekFrom::Start(SHARD_HEADER_SIZE))?;
                return Ok((app, Vec::new()));
            }
            let (entries, valid_end) = scan_v2_prefix(&mut file)?;
            let count = u32::try_from(entries.len())
                .map_err(|_| ShaderChainError::Format("shard entry count exceeds u32".into()))?;
            let needs_repair = valid_end + SHARD_FOOTER_SIZE != file_len || file_len < 32;
            if needs_repair {
                file.set_len(valid_end)?;
            }
            file.seek(SeekFrom::Start(valid_end))?;
            let mut app = Self {
                path: path.to_path_buf(),
                file,
                count,
                write_pos: valid_end,
                dirty: needs_repair,
            };
            if needs_repair {
                app.flush()?;
                app.file.seek(SeekFrom::Start(app.write_pos))?;
            }
            Ok((app, entries))
        } else {
            ensure_parent_dir(path)?;
            let mut file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(true)
                .open(path)?;
            file.write_all(SHARD_MAGIC)?;
            file.write_all(&SHARD_VERSION_V2.to_le_bytes())?;
            file.write_all(&0u32.to_le_bytes())?;
            let total = SHARD_HEADER_SIZE + SHARD_FOOTER_SIZE;
            file.write_all(&total.to_le_bytes())?;
            file.write_all(SHARD_MAGIC)?;
            file.flush()?;
            file.sync_data()?;
            file.seek(SeekFrom::Start(SHARD_HEADER_SIZE))?;
            Ok((
                Self {
                    path: path.to_path_buf(),
                    file,
                    count: 0,
                    write_pos: SHARD_HEADER_SIZE,
                    dirty: false,
                },
                Vec::new(),
            ))
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn count(&self) -> u32 {
        self.count
    }

    /// Appends one CRC32-framed record, returning its module payload offset inside the file.
    pub fn append(&mut self, item: &ShardWriteItem) -> Result<u64, ShaderChainError> {
        validate_payload_lengths(item)?;
        let json = serde_json::to_vec(&item.head)?;
        let jlen = u32::try_from(json.len())
            .map_err(|_| ShaderChainError::Format("shard JSON header exceeds u32".into()))?;
        let crc = record_crc32(&json, &item.module_payloads);
        self.file.seek(SeekFrom::Start(self.write_pos))?;
        self.file.write_all(&jlen.to_le_bytes())?;
        self.file.write_all(&crc.to_le_bytes())?;
        self.file.write_all(&json)?;
        let mod_off = self.write_pos + 8 + json.len() as u64;
        let mut new_pos = mod_off;
        for payload in &item.module_payloads {
            self.file.write_all(payload)?;
            new_pos += payload.len() as u64;
        }
        self.write_pos = new_pos;
        self.count = self
            .count
            .checked_add(1)
            .ok_or_else(|| ShaderChainError::Format("shard entry count overflow".into()))?;
        self.dirty = true;
        Ok(mod_off)
    }

    /// Writes footer, updates header entry count, truncates past footer, and fsyncs to storage.
    pub fn flush(&mut self) -> Result<(), ShaderChainError> {
        let total = self.write_pos + SHARD_FOOTER_SIZE;
        self.file.seek(SeekFrom::Start(self.write_pos))?;
        self.file.write_all(&total.to_le_bytes())?;
        self.file.write_all(SHARD_MAGIC)?;
        self.file.set_len(total)?;
        self.file.seek(SeekFrom::Start(12))?;
        self.file.write_all(&self.count.to_le_bytes())?;
        self.file.flush()?;
        self.file.sync_data()?;
        self.dirty = false;
        Ok(())
    }
}

impl Drop for ShardAppender {
    fn drop(&mut self) {
        if self.dirty {
            let _ = self.flush();
        }
    }
}

/// Validates and scans a `DMVKBAT1` shard (v1 or v2). Returns `Err(ShardCorrupt)` on truncation,
/// bad magic, invalid footer size, malformed JSON, or CRC32 mismatch (v2).
pub fn scan_shard(path: &Path) -> Result<Vec<ScannedEntry>, ShaderChainError> {
    let mut f = File::open(path)?;
    let size = f.metadata()?.len();
    if size < SHARD_HEADER_SIZE + SHARD_FOOTER_SIZE {
        return Err(ShaderChainError::ShardCorrupt(format!(
            "{}: shorter than header+footer ({size} bytes)",
            path.display()
        )));
    }
    let mut hdr = [0u8; 16];
    f.read_exact(&mut hdr)?;
    if &hdr[0..8] != SHARD_MAGIC {
        return Err(ShaderChainError::ShardCorrupt(format!(
            "{}: invalid magic",
            path.display()
        )));
    }
    let ver = u32::from_le_bytes(hdr[8..12].try_into().unwrap());
    let count = u32::from_le_bytes(hdr[12..16].try_into().unwrap());
    if ver != SHARD_VERSION_V1 && ver != SHARD_VERSION_V2 {
        return Err(ShaderChainError::ShardCorrupt(format!(
            "{}: unsupported shard version {ver}",
            path.display()
        )));
    }
    f.seek(SeekFrom::Start(size - SHARD_FOOTER_SIZE))?;
    let mut ftr = [0u8; 16];
    f.read_exact(&mut ftr)?;
    let footer_total = u64::from_le_bytes(ftr[0..8].try_into().unwrap());
    if &ftr[8..16] != SHARD_MAGIC || footer_total != size {
        return Err(ShaderChainError::ShardCorrupt(format!(
            "{}: footer mismatch (recorded {footer_total}, actual {size})",
            path.display()
        )));
    }
    let data_end = size - SHARD_FOOTER_SIZE;
    let min_rec_hdr = if ver == SHARD_VERSION_V2 { 8u64 } else { 4u64 };
    if u64::from(count) > (data_end - SHARD_HEADER_SIZE) / min_rec_hdr {
        return Err(ShaderChainError::ShardCorrupt(format!(
            "{}: entry count {count} exceeds file bounds",
            path.display()
        )));
    }

    let mut off = SHARD_HEADER_SIZE;
    f.seek(SeekFrom::Start(off))?;
    let mut entries = Vec::with_capacity((count as usize).min(MAX_PREALLOC_ENTRIES));
    for _ in 0..count {
        if off.saturating_add(min_rec_hdr) > data_end {
            return Err(ShaderChainError::ShardCorrupt(format!(
                "{}: truncated record header at {off}",
                path.display()
            )));
        }
        let mut len_buf = [0u8; 4];
        f.read_exact(&mut len_buf)?;
        let jlen = u32::from_le_bytes(len_buf) as u64;
        if jlen > MAX_SHARD_JSON_BYTES {
            return Err(ShaderChainError::ShardCorrupt(format!(
                "{}: JSON header too large at {off} ({jlen} bytes)",
                path.display()
            )));
        }
        let expected_crc = if ver == SHARD_VERSION_V2 {
            let mut crc_buf = [0u8; 4];
            f.read_exact(&mut crc_buf)?;
            Some(u32::from_le_bytes(crc_buf))
        } else {
            None
        };
        off += min_rec_hdr;
        if off.saturating_add(jlen) > data_end {
            return Err(ShaderChainError::ShardCorrupt(format!(
                "{}: truncated JSON header at {off}",
                path.display()
            )));
        }
        let mut json_bytes = vec![0u8; jlen as usize];
        f.read_exact(&mut json_bytes)?;
        let head: ShardHead = serde_json::from_slice(&json_bytes).map_err(|e| {
            ShaderChainError::ShardCorrupt(format!(
                "{}: invalid JSON at {off}: {e}",
                path.display()
            ))
        })?;
        let mod_off = off + jlen;
        let mod_bytes: u64 = head
            .modules
            .iter()
            .try_fold(0u64, |acc, m| acc.checked_add(m[2]))
            .ok_or_else(|| {
                ShaderChainError::ShardCorrupt(format!("{}: module size overflow", path.display()))
            })?;
        if mod_off.saturating_add(mod_bytes) > data_end {
            return Err(ShaderChainError::ShardCorrupt(format!(
                "{}: truncated module payload at {mod_off}",
                path.display()
            )));
        }
        if let Some(want_crc) = expected_crc {
            let mut hasher = Crc32Hasher::new();
            hasher.update(&json_bytes);
            hash_reader_bytes(&mut f, mod_bytes, &mut hasher)?;
            let got_crc = hasher.finalize();
            if got_crc != want_crc {
                return Err(ShaderChainError::ShardCorrupt(format!(
                    "{}: CRC32 mismatch for key {} (want {want_crc:#010x}, got {got_crc:#010x})",
                    path.display(),
                    head.key
                )));
            }
        } else {
            f.seek(SeekFrom::Start(mod_off + mod_bytes))?;
        }
        entries.push(ScannedEntry { head, mod_off });
        off = mod_off + mod_bytes;
    }
    if off != data_end {
        return Err(ShaderChainError::ShardCorrupt(format!(
            "{}: trailing bytes ({off} != {data_end})",
            path.display()
        )));
    }
    Ok(entries)
}

/// Memoized directory index over `*.rb` shards.
#[derive(Debug, Default)]
pub struct ShardIndex {
    pub locations: HashMap<String, ShardLocation>,
    scanned: HashMap<PathBuf, (u64, Option<SystemTime>)>,
}

impl ShardIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Scans new or changed `*.rb` shards in `dir`, validating against `stamp` and `pairs_tags`.
    /// Returns the filenames of corrupt/truncated shards (deleting them when `unlink_cut` is true).
    pub fn refresh(
        &mut self,
        dir: &Path,
        stamp: &ShardStamp,
        pairs_tags: &HashMap<String, Option<String>>,
        unlink_cut: bool,
    ) -> Vec<String> {
        self.refresh_with_cancel(dir, stamp, pairs_tags, unlink_cut, None)
            .unwrap_or_default()
    }

    /// As [`Self::refresh`], polling `cancel` between shard files.
    pub fn refresh_with_cancel(
        &mut self,
        dir: &Path,
        stamp: &ShardStamp,
        pairs_tags: &HashMap<String, Option<String>>,
        unlink_cut: bool,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<String>, ShaderChainError> {
        let mut cut = Vec::new();
        let Ok(read_dir) = fs::read_dir(dir) else {
            return Ok(cut);
        };
        type ShardCandidate = (
            Option<SystemTime>,
            String,
            PathBuf,
            (u64, Option<SystemTime>),
        );
        let mut found: Vec<ShardCandidate> = Vec::new();
        for entry in read_dir.flatten() {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                return Err(ShaderChainError::Cancelled);
            }
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("rb") {
                continue;
            }
            let name = match path.file_name().and_then(|n| n.to_str()) {
                Some(n) => n.to_string(),
                None => continue,
            };
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let sig = (meta.len(), meta.modified().ok());
            if self.scanned.get(&path) == Some(&sig) {
                continue;
            }
            found.push((sig.1, name, path, sig));
        }
        found.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| shard_sort_key(&a.1).cmp(&shard_sort_key(&b.1)))
        });
        for (_, name, path, sig) in found {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                return Err(ShaderChainError::Cancelled);
            }
            match scan_shard(&path) {
                Ok(entries) => {
                    self.scanned.insert(path.clone(), sig);
                    for entry in entries {
                        let key = &entry.head.key;
                        let Some(expected_pairs) = pairs_tags.get(key) else {
                            continue;
                        };
                        if stamp.matches(&entry.head, key, expected_pairs.as_deref()) {
                            self.locations.insert(
                                key.clone(),
                                ShardLocation {
                                    path: path.clone(),
                                    mod_off: entry.mod_off,
                                    head: entry.head,
                                },
                            );
                        }
                    }
                }
                Err(ShaderChainError::ShardCorrupt(_)) => {
                    cut.push(name);
                    self.scanned.remove(&path);
                    if unlink_cut {
                        let _ = fs::remove_file(&path);
                    }
                }
                Err(_) => {
                    // Transient I/O or non-corruption error: do not delete or cache.
                }
            }
        }
        Ok(cut)
    }

    pub fn get(&self, key: &str) -> Option<&ShardLocation> {
        self.locations.get(key)
    }
}

fn shard_sort_key(name: &str) -> (&str, u8, u64, &str) {
    let stem = name.strip_suffix(".rb").unwrap_or(name);
    if let Some((base, suffix)) = stem.rsplit_once('_')
        && !suffix.is_empty()
        && suffix.bytes().all(|b| b.is_ascii_digit())
        && let Ok(num) = suffix.parse::<u64>()
    {
        return (base, 1, num, name);
    }
    (stem, 0, 0, name)
}

fn scan_v2_prefix(file: &mut File) -> Result<(Vec<ScannedEntry>, u64), ShaderChainError> {
    let file_len = file.metadata()?.len();
    file.seek(SeekFrom::Start(0))?;
    let mut hdr = [0u8; 16];
    file.read_exact(&mut hdr)?;
    if &hdr[0..8] != SHARD_MAGIC {
        return Err(ShaderChainError::ShardCorrupt(
            "invalid v2 shard magic".into(),
        ));
    }
    let ver = u32::from_le_bytes(hdr[8..12].try_into().unwrap());
    if ver != SHARD_VERSION_V2 {
        return Err(ShaderChainError::ShardCorrupt(format!(
            "cannot resume append on shard version {ver}; expected {SHARD_VERSION_V2}"
        )));
    }
    let has_valid_footer = if file_len >= SHARD_HEADER_SIZE + SHARD_FOOTER_SIZE {
        file.seek(SeekFrom::Start(file_len - SHARD_FOOTER_SIZE))?;
        let mut ftr = [0u8; 16];
        file.read_exact(&mut ftr).is_ok()
            && &ftr[8..16] == SHARD_MAGIC
            && u64::from_le_bytes(ftr[0..8].try_into().unwrap()) == file_len
    } else {
        false
    };
    let data_limit = if has_valid_footer {
        file_len - SHARD_FOOTER_SIZE
    } else {
        file_len
    };
    let mut off = SHARD_HEADER_SIZE;
    file.seek(SeekFrom::Start(off))?;
    let mut entries = Vec::new();
    while off + 8 <= data_limit {
        let mut rh = [0u8; 8];
        if file.read_exact(&mut rh).is_err() {
            break;
        }
        let jlen = u32::from_le_bytes(rh[0..4].try_into().unwrap()) as u64;
        if jlen > MAX_SHARD_JSON_BYTES {
            break;
        }
        let want_crc = u32::from_le_bytes(rh[4..8].try_into().unwrap());
        let json_start = off + 8;
        if json_start.saturating_add(jlen) > data_limit {
            break;
        }
        let mut json_bytes = vec![0u8; jlen as usize];
        if file.read_exact(&mut json_bytes).is_err() {
            break;
        }
        let Ok(head) = serde_json::from_slice::<ShardHead>(&json_bytes) else {
            break;
        };
        let mod_off = json_start + jlen;
        let Some(mod_bytes) = head
            .modules
            .iter()
            .try_fold(0u64, |acc, m| acc.checked_add(m[2]))
        else {
            break;
        };
        if mod_off.saturating_add(mod_bytes) > data_limit {
            break;
        }
        let mut hasher = Crc32Hasher::new();
        hasher.update(&json_bytes);
        if hash_reader_bytes(file, mod_bytes, &mut hasher).is_err() {
            break;
        }
        if hasher.finalize() != want_crc {
            break;
        }
        entries.push(ScannedEntry { head, mod_off });
        off = mod_off + mod_bytes;
    }
    Ok((entries, off))
}

fn validate_payload_lengths(item: &ShardWriteItem) -> Result<(), ShaderChainError> {
    if item.head.modules.len() != item.module_payloads.len() {
        return Err(ShaderChainError::Format(format!(
            "shard item {} has {} module headers but {} payloads",
            item.head.key,
            item.head.modules.len(),
            item.module_payloads.len()
        )));
    }
    for (m, p) in item.head.modules.iter().zip(&item.module_payloads) {
        if m[2] != p.len() as u64 {
            return Err(ShaderChainError::Format(format!(
                "shard item {} module length mismatch ({} vs {})",
                item.head.key,
                m[2],
                p.len()
            )));
        }
    }
    Ok(())
}

fn record_crc32(json: &[u8], payloads: &[Vec<u8>]) -> u32 {
    let mut h = Crc32Hasher::new();
    h.update(json);
    for p in payloads {
        h.update(p);
    }
    h.finalize()
}

fn hash_reader_bytes(
    file: &mut File,
    mut remaining: u64,
    hasher: &mut Crc32Hasher,
) -> Result<(), ShaderChainError> {
    let mut buf = [0u8; 64 * 1024];
    while remaining > 0 {
        let take = remaining.min(buf.len() as u64) as usize;
        file.read_exact(&mut buf[..take])?;
        hasher.update(&buf[..take]);
        remaining -= take as u64;
    }
    Ok(())
}

fn temp_sibling_path(path: &Path) -> PathBuf {
    let pid = std::process::id();
    let mut s = path.as_os_str().to_os_string();
    s.push(format!(".{pid}.tmp"));
    PathBuf::from(s)
}
