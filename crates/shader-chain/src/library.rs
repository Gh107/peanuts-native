// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! 2-pass streaming `dmsh_vk.lib` writer (>4 GiB safe, atomic temp-write + rename),
//! streaming `index.json` writer, and seek-based reader / `--check` verifier.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use std::sync::atomic::{AtomicBool, Ordering};

use rayon::prelude::*;

use crate::abi::{
    BLOB_MAX, DMSH_VK_BIND_SIZE, DMSH_VK_CODEC_RAW, DMSH_VK_CODEC_ZSTD, DMSH_VK_ENTRY_SIZE,
    DMSH_VK_HEADER_SIZE, DMSH_VK_LIB_MAGIC, DMSH_VK_LIB_VERSION, DMSH_VK_MOD_BASE,
    DMSH_VK_MOD_SIZE, DMSH_VK_SSBO_ALIGN, DMSH_VK_STAGE_MS, DMSH_VK_SUBGROUP_SIZE, DmshVkEntry,
    DmshVkHeader, DmshVkModule, entry_hash, format_key, mod_off, pad_ascii_12, pad_ascii_16,
    set_entry_positions, split_mod_off,
};
use crate::error::ShaderChainError;

/// SPIR-V magic word (`0x07230203`).
pub const SPIRV_MAGIC: u32 = 0x0723_0203;

/// Source of a blob chunk (either held in memory or streamed lazily from a shard/result file).
#[derive(Debug, Clone)]
pub enum BlobSource {
    Bytes(Vec<u8>),
    FileSlice {
        path: PathBuf,
        offset: u64,
        len: u64,
    },
}

impl BlobSource {
    pub fn len(&self) -> u64 {
        match self {
            Self::Bytes(b) => b.len() as u64,
            Self::FileSlice { len, .. } => *len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// One module record queued for `dmsh_vk.lib`.
#[derive(Debug, Clone)]
pub struct ModuleWriteSpec {
    pub variant: u8,
    pub decompressed_size: u32,
    pub codec: u8,
    pub payload: BlobSource,
}

/// Compact per-shader input for the 2-pass streaming `dmsh_vk.lib` writer.
#[derive(Debug, Clone)]
pub struct LibraryEntryInput {
    pub key: u64,
    /// 64-byte `dmsh_vk_entry` (position fields are rewritten during pass 1).
    pub entry: [u8; DMSH_VK_ENTRY_SIZE],
    /// Raw binding records (`N * 24` bytes).
    pub binds: Vec<u8>,
    /// Optional `c1` bytes source (empty / `None` writes `c1_off = 0, c1_len = 0`).
    pub c1: Option<BlobSource>,
    /// Modules in library order (base module first).
    pub modules: Vec<ModuleWriteSpec>,
}

/// Metadata required for the `dmsh_vk.lib` header.
#[derive(Debug, Clone)]
pub struct LibraryHeaderMeta {
    pub chain: String,
    pub vk_chain: String,
    pub game: String,
    pub inputs: String,
    pub subgroup_size: u16,
    pub ssbo_align: u16,
    pub abi: String,
}

impl LibraryHeaderMeta {
    pub fn new_default(chain: &str, vk_chain: &str, game: &str, inputs: &str, abi: &str) -> Self {
        Self {
            chain: chain.to_string(),
            vk_chain: vk_chain.to_string(),
            game: game.to_string(),
            inputs: inputs.to_string(),
            subgroup_size: DMSH_VK_SUBGROUP_SIZE,
            ssbo_align: DMSH_VK_SSBO_ALIGN,
            abi: abi.to_string(),
        }
    }
}

/// Bounded LRU read-only file descriptor cache (mirrors Python's `_StoredCache(4)`).
struct StoredFileCache {
    limit: usize,
    order: VecDeque<PathBuf>,
    files: HashMap<PathBuf, File>,
}

impl StoredFileCache {
    fn new(limit: usize) -> Self {
        Self {
            limit: limit.max(1),
            order: VecDeque::new(),
            files: HashMap::new(),
        }
    }

    fn copy_to<W: Write>(
        &mut self,
        path: &Path,
        offset: u64,
        len: u64,
        dst: &mut W,
    ) -> Result<(), ShaderChainError> {
        let key = path.to_path_buf();
        if self.files.contains_key(&key) {
            if let Some(pos) = self.order.iter().position(|p| p == &key) {
                self.order.remove(pos);
            }
            self.order.push_back(key.clone());
        } else {
            if self.files.len() >= self.limit
                && let Some(evict) = self.order.pop_front()
            {
                self.files.remove(&evict);
            }
            let file = File::open(path)?;
            self.files.insert(key.clone(), file);
            self.order.push_back(key.clone());
        }
        let file = self.files.get_mut(&key).unwrap();
        file.seek(SeekFrom::Start(offset))?;
        let mut remaining = len;
        let mut buf = [0u8; 64 * 1024];
        while remaining > 0 {
            let take = remaining.min(buf.len() as u64) as usize;
            file.read_exact(&mut buf[..take])?;
            dst.write_all(&buf[..take])?;
            remaining -= take as u64;
        }
        Ok(())
    }
}

/// Aligns `v` up to the next multiple of 16 bytes.
#[inline]
fn align16(v: u64) -> u64 {
    (v + 15) & !15
}

/// 2-pass streaming writer for `dmsh_vk.lib`:
/// - Pass 1: sorts entries by `u64` key, computes 16-byte aligned blob offsets (supporting >4 GiB
///   via `c1_off_hi` / `off_hi`), and writes header + entry/bind/module tables to `<path>.tmp`.
/// - Pass 2: streams each blob chunk via a bounded LRU file cache (`limit = 4`), checking
///   `cancel` cooperatively between chunks, then `flush()`, `sync_all()`, and atomically renames
///   `<path>.tmp` into place. An RAII guard deletes `.tmp` on any error or cancellation.
///
/// Returns `(final_file_size, entry_count, mod_count)`.
pub fn write_library(
    path: &Path,
    meta: &LibraryHeaderMeta,
    entries: impl IntoIterator<Item = LibraryEntryInput>,
    cancel: Option<&AtomicBool>,
) -> Result<(u64, usize, usize), ShaderChainError> {
    write_library_with_check(
        path,
        meta,
        entries,
        cancel,
        None::<&dyn Fn(&Path) -> Result<(), ShaderChainError>>,
    )
}

/// As [`write_library`], running `pre_rename_check(&tmp_path)` after `sync_all()` and before
/// renaming `<path>.tmp` into place so corrupt or invalid libraries never replace a good file.
pub fn write_library_with_check<F>(
    path: &Path,
    meta: &LibraryHeaderMeta,
    entries: impl IntoIterator<Item = LibraryEntryInput>,
    cancel: Option<&AtomicBool>,
    pre_rename_check: Option<&F>,
) -> Result<(u64, usize, usize), ShaderChainError>
where
    F: Fn(&Path) -> Result<(), ShaderChainError> + ?Sized,
{
    let mut items: Vec<LibraryEntryInput> = entries.into_iter().collect();
    items.sort_by_key(|e| e.key);
    for w in items.windows(2) {
        if w[0].key == w[1].key {
            return Err(ShaderChainError::Format(format!(
                "duplicate shader key {} in library",
                format_key(w[0].key)
            )));
        }
    }

    let mut entry_table = Vec::with_capacity(items.len() * DMSH_VK_ENTRY_SIZE);
    let mut bind_table = Vec::new();
    let mut mod_table = Vec::new();
    let mut pieces: Vec<(u64, BlobSource)> = Vec::new();

    let mut nb: u32 = 0;
    let mut nm: u32 = 0;
    let mut blen: u64 = 0;

    let mut push_piece = |src: BlobSource| -> Result<u64, ShaderChainError> {
        blen = align16(blen);
        let off = blen;
        let len = src.len();
        let end = off
            .checked_add(len)
            .ok_or(ShaderChainError::BlobOverflow(u64::MAX, BLOB_MAX))?;
        if end > BLOB_MAX {
            return Err(ShaderChainError::BlobOverflow(end, BLOB_MAX));
        }
        pieces.push((off, src));
        blen = end;
        Ok(off)
    };

    for item in items {
        if item.binds.len() % DMSH_VK_BIND_SIZE != 0 {
            return Err(ShaderChainError::Format(format!(
                "key {}: binds length {} is not a multiple of {DMSH_VK_BIND_SIZE}",
                format_key(item.key),
                item.binds.len()
            )));
        }
        let c1_offset = match item.c1 {
            Some(c1) if !c1.is_empty() => push_piece(c1)?,
            _ => 0,
        };
        let b0 = nb;
        let m0 = nm;
        for m in item.modules {
            let stored = u32::try_from(m.payload.len()).map_err(|_| {
                ShaderChainError::Format(format!(
                    "key {}: module payload exceeds u32 ({} bytes)",
                    format_key(item.key),
                    m.payload.len()
                ))
            })?;
            let off = push_piece(m.payload)?;
            let (off_lo, off_hi) = split_mod_off(off)?;
            let mod_rec = DmshVkModule {
                off: off_lo,
                size: m.decompressed_size,
                stored,
                variant: m.variant,
                codec: m.codec,
                off_hi,
            };
            mod_table.extend_from_slice(&mod_rec.to_bytes());
            nm = nm
                .checked_add(1)
                .ok_or_else(|| ShaderChainError::Format("module count overflow".into()))?;
        }
        let bind_count_usize = item.binds.len() / DMSH_VK_BIND_SIZE;
        let bind_count = u32::try_from(bind_count_usize).map_err(|_| {
            ShaderChainError::Format(format!(
                "key {}: binding count {bind_count_usize} exceeds u32",
                format_key(item.key)
            ))
        })?;
        if bind_count > u32::from(u16::MAX) {
            return Err(ShaderChainError::Format(format!(
                "key {}: binding count {bind_count} exceeds u16::MAX",
                format_key(item.key)
            )));
        }
        bind_table.extend_from_slice(&item.binds);
        nb = nb
            .checked_add(bind_count)
            .ok_or_else(|| ShaderChainError::Format("binding count overflow".into()))?;

        let mut e = item.entry;
        set_entry_positions(&mut e, m0, b0, c1_offset);
        entry_table.extend_from_slice(&e);
    }

    let ne = u32::try_from(entry_table.len() / DMSH_VK_ENTRY_SIZE)
        .map_err(|_| ShaderChainError::Format("entry count overflow".into()))?;
    let entry_table_len = u32::try_from(entry_table.len())
        .map_err(|_| ShaderChainError::Format("entry table exceeds u32".into()))?;
    let bind_table_len = u32::try_from(bind_table.len())
        .map_err(|_| ShaderChainError::Format("bind table exceeds u32".into()))?;
    let eo = DMSH_VK_HEADER_SIZE as u32;
    let bo = eo
        .checked_add(entry_table_len)
        .ok_or_else(|| ShaderChainError::Format("bind_off overflow".into()))?;
    let mo = bo
        .checked_add(bind_table_len)
        .ok_or_else(|| ShaderChainError::Format("mod_off overflow".into()))?;
    let tables_end = u64::from(mo) + mod_table.len() as u64;
    let blob_off = align16(tables_end);

    let header = DmshVkHeader {
        magic: DMSH_VK_LIB_MAGIC,
        version: DMSH_VK_LIB_VERSION,
        chain: pad_ascii_16(&meta.chain),
        vk_chain: pad_ascii_16(&meta.vk_chain),
        game: pad_ascii_16(&meta.game),
        inputs: pad_ascii_16(&meta.inputs),
        entry_count: ne,
        entry_off: eo,
        bind_count: nb,
        bind_off: bo,
        mod_count: nm,
        mod_off: mo,
        blob_off,
        blob_size: blen,
        subgroup_size: meta.subgroup_size,
        ssbo_align: meta.ssbo_align,
        abi: pad_ascii_12(&meta.abi),
    };

    ensure_parent_dir(path)?;
    let tmp = temp_sibling_path(path);
    let guard = TempFileGuard::new(tmp.clone());
    let mut cache = StoredFileCache::new(4);
    {
        let file = File::create(&tmp)?;
        let mut w = BufWriter::with_capacity(256 * 1024, file);
        w.write_all(&header.to_bytes())?;
        w.write_all(&entry_table)?;
        w.write_all(&bind_table)?;
        w.write_all(&mod_table)?;
        let pad_len = (blob_off - tables_end) as usize;
        if pad_len > 0 {
            w.write_all(&vec![0u8; pad_len])?;
        }

        // Pass 2: stream blob pieces without ever holding the entire blob in RAM.
        let mut pos = 0u64;
        let zeros = [0u8; 16];
        for (off, src) in pieces {
            if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                return Err(ShaderChainError::Cancelled);
            }
            let gap = off - pos;
            if gap > 0 {
                let mut left = gap;
                while left > 0 {
                    let take = left.min(zeros.len() as u64) as usize;
                    w.write_all(&zeros[..take])?;
                    left -= take as u64;
                }
            }
            let piece_len = src.len();
            match src {
                BlobSource::Bytes(bytes) => w.write_all(&bytes)?,
                BlobSource::FileSlice { path, offset, len } => {
                    cache.copy_to(&path, offset, len, &mut w)?;
                }
            }
            pos = off + piece_len;
        }
        debug_assert_eq!(pos, blen);
        w.flush()?;
        w.get_ref().sync_all()?;
    }
    drop(cache);

    let total_size = blob_off + blen;
    let actual_size = fs::metadata(&tmp)?.len();
    if actual_size != total_size {
        return Err(ShaderChainError::Format(format!(
            "written library size mismatch (expected {total_size}, actual {actual_size})"
        )));
    }
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(ShaderChainError::Cancelled);
    }
    if let Some(check) = pre_rename_check {
        check(&tmp)?;
    }
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(ShaderChainError::Cancelled);
    }
    fs::rename(&tmp, path)?;
    guard.disarm();
    Ok((total_size, ne as usize, nm as usize))
}

/// Streams `index.json` via `BufWriter` without materializing all shaders into a single JSON DOM.
pub fn write_index_json<'a>(
    path: &Path,
    chain: &str,
    vk_chain: &str,
    game: &str,
    inputs: &str,
    shaders: impl IntoIterator<Item = (&'a str, &'a serde_json::Value)>,
) -> Result<(), ShaderChainError> {
    write_index_json_with_cancel(path, chain, vk_chain, game, inputs, shaders, None)
}

/// As [`write_index_json`], polling `cancel` between entries.
pub fn write_index_json_with_cancel<'a>(
    path: &Path,
    chain: &str,
    vk_chain: &str,
    game: &str,
    inputs: &str,
    shaders: impl IntoIterator<Item = (&'a str, &'a serde_json::Value)>,
    cancel: Option<&AtomicBool>,
) -> Result<(), ShaderChainError> {
    ensure_parent_dir(path)?;
    let tmp = temp_sibling_path(path);
    let guard = TempFileGuard::new(tmp.clone());
    {
        let file = File::create(&tmp)?;
        let mut w = BufWriter::with_capacity(128 * 1024, file);
        w.write_all(b"{\"chain\":")?;
        serde_json::to_writer(&mut w, chain)?;
        w.write_all(b",\"vk_chain\":")?;
        serde_json::to_writer(&mut w, vk_chain)?;
        w.write_all(b",\"game\":")?;
        serde_json::to_writer(&mut w, game)?;
        w.write_all(b",\"inputs\":")?;
        serde_json::to_writer(&mut w, inputs)?;
        w.write_all(b",\"shaders\":{")?;
        let mut first = true;
        for (key, value) in shaders {
            if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                return Err(ShaderChainError::Cancelled);
            }
            if !first {
                w.write_all(b",")?;
            }
            first = false;
            serde_json::to_writer(&mut w, key)?;
            w.write_all(b":")?;
            serde_json::to_writer(&mut w, value)?;
        }
        w.write_all(b"}}")?;
        w.flush()?;
        w.get_ref().sync_all()?;
    }
    fs::rename(&tmp, path)?;
    guard.disarm();
    Ok(())
}

/// Raw module payload read back from `dmsh_vk.lib`.
#[derive(Debug, Clone)]
pub struct RawLibraryModule {
    pub variant: u8,
    pub size: u32,
    pub codec: u8,
    pub stored: Vec<u8>,
}

/// Raw shader entry read back from `dmsh_vk.lib`.
#[derive(Debug, Clone)]
pub struct RawLibraryEntry {
    pub key: String,
    pub entry: [u8; DMSH_VK_ENTRY_SIZE],
    pub binds: Vec<u8>,
    pub c1: Vec<u8>,
    pub modules: Vec<RawLibraryModule>,
}

/// Seek-based `dmsh_vk.lib` reader (safe for >4 GiB files, minimal RAM footprint).
pub struct LibraryReader {
    pub path: PathBuf,
    pub file_size: u64,
    pub header: DmshVkHeader,
    pub index: HashMap<String, usize>,
}

impl LibraryReader {
    /// Opens and validates a `dmsh_vk.lib` header and entry key index.
    pub fn open(path: &Path) -> Result<Self, ShaderChainError> {
        let mut f = File::open(path)?;
        let file_size = f.metadata()?.len();
        if file_size < DMSH_VK_HEADER_SIZE as u64 {
            return Err(ShaderChainError::Format(format!(
                "{}: shorter than header ({file_size} bytes)",
                path.display()
            )));
        }
        let mut hbuf = [0u8; DMSH_VK_HEADER_SIZE];
        f.read_exact(&mut hbuf)?;
        let header = DmshVkHeader::from_bytes(&hbuf);
        if header.magic != DMSH_VK_LIB_MAGIC || header.version != DMSH_VK_LIB_VERSION {
            return Err(ShaderChainError::Format(format!(
                "{}: magic {:#x} version {}, not a readable dmsh_vk.lib",
                path.display(),
                header.magic,
                header.version
            )));
        }
        let entries_end = u64::from(header.entry_off)
            .checked_add(u64::from(header.entry_count) * DMSH_VK_ENTRY_SIZE as u64)
            .ok_or_else(|| ShaderChainError::Format("entry table overflow".into()))?;
        let binds_end = u64::from(header.bind_off)
            .checked_add(u64::from(header.bind_count) * DMSH_VK_BIND_SIZE as u64)
            .ok_or_else(|| ShaderChainError::Format("bind table overflow".into()))?;
        let mods_end = u64::from(header.mod_off)
            .checked_add(u64::from(header.mod_count) * DMSH_VK_MOD_SIZE as u64)
            .ok_or_else(|| ShaderChainError::Format("module table overflow".into()))?;
        let blob_end = header
            .blob_off
            .checked_add(header.blob_size)
            .ok_or_else(|| ShaderChainError::Format("blob range overflow".into()))?;
        if entries_end > file_size
            || binds_end > file_size
            || mods_end > file_size
            || blob_end > file_size
        {
            return Err(ShaderChainError::Format(format!(
                "{}: a table extends past EOF ({file_size})",
                path.display()
            )));
        }

        let mut index = HashMap::with_capacity(header.entry_count as usize);
        let mut ebuf = [0u8; DMSH_VK_ENTRY_SIZE];
        for i in 0..header.entry_count as usize {
            f.seek(SeekFrom::Start(
                u64::from(header.entry_off) + (i * DMSH_VK_ENTRY_SIZE) as u64,
            ))?;
            f.read_exact(&mut ebuf)?;
            let key = u64::from_le_bytes(ebuf[0..8].try_into().unwrap());
            index.insert(format_key(key), i);
        }

        Ok(Self {
            path: path.to_path_buf(),
            file_size,
            header,
            index,
        })
    }

    pub fn version(&self) -> String {
        self.header.vk_chain_str()
    }

    pub fn chain(&self) -> String {
        self.header.chain_str()
    }

    pub fn game(&self) -> String {
        self.header.game_str()
    }

    pub fn inputs(&self) -> String {
        self.header.inputs_str()
    }

    pub fn abi(&self) -> String {
        self.header.abi_str()
    }

    /// Reads entry `i` with full bounds checking on binds, c1, and modules.
    pub fn entry(&self, idx: usize) -> Result<RawLibraryEntry, ShaderChainError> {
        if idx >= self.header.entry_count as usize {
            return Err(ShaderChainError::Format(format!(
                "entry index {idx} out of range ({})",
                self.header.entry_count
            )));
        }
        let mut f = File::open(&self.path)?;
        self.entry_with_file(&mut f, idx)
    }

    fn entry_with_file(
        &self,
        f: &mut File,
        idx: usize,
    ) -> Result<RawLibraryEntry, ShaderChainError> {
        let mut ebuf = [0u8; DMSH_VK_ENTRY_SIZE];
        f.seek(SeekFrom::Start(
            u64::from(self.header.entry_off) + (idx * DMSH_VK_ENTRY_SIZE) as u64,
        ))?;
        f.read_exact(&mut ebuf)?;
        let e = DmshVkEntry::from_bytes(&ebuf);
        let key_hex = format_key(e.key);
        let m_end = e
            .mod_idx
            .checked_add(u32::from(e.mod_count))
            .ok_or_else(|| ShaderChainError::Format(format!("{key_hex}: mod range overflow")))?;
        let b_end = e
            .bind_idx
            .checked_add(u32::from(e.bind_count))
            .ok_or_else(|| ShaderChainError::Format(format!("{key_hex}: bind range overflow")))?;
        let c1o = e.c1_offset();
        let c1_end = c1o
            .checked_add(u64::from(e.c1_len))
            .ok_or_else(|| ShaderChainError::Format(format!("{key_hex}: c1 range overflow")))?;
        if m_end > self.header.mod_count
            || b_end > self.header.bind_count
            || c1_end > self.header.blob_size
        {
            return Err(ShaderChainError::Format(format!(
                "{}: entry {key_hex} out of range",
                self.path.display()
            )));
        }

        let mut binds = vec![0u8; usize::from(e.bind_count) * DMSH_VK_BIND_SIZE];
        if !binds.is_empty() {
            f.seek(SeekFrom::Start(
                u64::from(self.header.bind_off) + u64::from(e.bind_idx) * DMSH_VK_BIND_SIZE as u64,
            ))?;
            f.read_exact(&mut binds)?;
        }

        let mut c1 = vec![0u8; e.c1_len as usize];
        if !c1.is_empty() {
            f.seek(SeekFrom::Start(self.header.blob_off + c1o))?;
            f.read_exact(&mut c1)?;
        }

        let mut modules = Vec::with_capacity(usize::from(e.mod_count));
        let mut mbuf = [0u8; DMSH_VK_MOD_SIZE];
        for j in e.mod_idx..m_end {
            f.seek(SeekFrom::Start(
                u64::from(self.header.mod_off) + u64::from(j) * DMSH_VK_MOD_SIZE as u64,
            ))?;
            f.read_exact(&mut mbuf)?;
            let m = DmshVkModule::from_bytes(&mbuf);
            let moff = mod_off(m.off, m.off_hi);
            let mend = moff
                .checked_add(u64::from(m.stored))
                .ok_or_else(|| ShaderChainError::Format(format!("{key_hex}: module overflow")))?;
            if mend > self.header.blob_size {
                return Err(ShaderChainError::Format(format!(
                    "{}: entry {key_hex}: module out of blob",
                    self.path.display()
                )));
            }
            let mut stored = vec![0u8; m.stored as usize];
            if !stored.is_empty() {
                f.seek(SeekFrom::Start(self.header.blob_off + moff))?;
                f.read_exact(&mut stored)?;
            }
            modules.push(RawLibraryModule {
                variant: m.variant,
                size: m.size,
                codec: m.codec,
                stored,
            });
        }
        Ok(RawLibraryEntry {
            key: key_hex,
            entry: ebuf,
            binds,
            c1,
            modules,
        })
    }

    /// Reads entry `i` and computes its `DMVKENT1` entry hash.
    ///
    /// For `DMSH_VK_CODEC_ZSTD`, decompression is strictly capped to
    /// `module.size.min(MAX_MODULE_DECOMPRESSED_BYTES)` regardless of the caller's fallback closure.
    pub fn hash_of<F>(
        &self,
        idx: usize,
        decompress: &F,
    ) -> Result<(String, String, RawLibraryEntry), ShaderChainError>
    where
        F: Fn(&[u8], u8) -> Result<Vec<u8>, ShaderChainError> + ?Sized,
    {
        let raw = self.entry(idx)?;
        let mut decomp: Vec<(u32, Vec<u8>)> = Vec::with_capacity(raw.modules.len());
        for m in &raw.modules {
            let raw_size = m.size as usize;
            if raw_size > MAX_MODULE_DECOMPRESSED_BYTES {
                return Err(ShaderChainError::Format(format!(
                    "{}: entry {}: module {} claims {} bytes, exceeds limit {}",
                    self.path.display(),
                    raw.key,
                    m.variant,
                    m.size,
                    MAX_MODULE_DECOMPRESSED_BYTES
                )));
            }
            let bytes = if m.codec == DMSH_VK_CODEC_ZSTD {
                zstd_decompress_module_with_limit(&m.stored, m.codec, raw_size)?
            } else {
                decode_module_bytes(&m.stored, m.codec, decompress)?
            };
            if bytes.len() != raw_size {
                return Err(ShaderChainError::Format(format!(
                    "{}: entry {}: module {} is {} bytes, record says {}",
                    self.path.display(),
                    raw.key,
                    m.variant,
                    bytes.len(),
                    m.size
                )));
            }
            decomp.push((u32::from(m.variant), bytes));
        }
        let refs: Vec<(u32, &[u8])> = decomp.iter().map(|(v, b)| (*v, b.as_slice())).collect();
        let h = entry_hash(&raw.entry, &raw.binds, &raw.c1, &refs);
        Ok((raw.key.clone(), h, raw))
    }

    /// Hashes all entries in parallel using Rayon.
    pub fn all_hashes<F>(&self, decompress: &F) -> Result<HashMap<String, String>, ShaderChainError>
    where
        F: Fn(&[u8], u8) -> Result<Vec<u8>, ShaderChainError> + Sync,
    {
        let count = self.header.entry_count as usize;
        let pairs: Result<Vec<(String, String)>, ShaderChainError> = (0..count)
            .into_par_iter()
            .map(|i| {
                let (k, h, _) = self.hash_of(i, decompress)?;
                Ok((k, h))
            })
            .collect();
        Ok(pairs?.into_iter().collect())
    }
}

/// Upper bound for decompressing a single SPIR-V module payload (256 MiB).
pub const MAX_MODULE_DECOMPRESSED_BYTES: usize = 256 * 1024 * 1024;

/// Decompresses a `DMSH_VK_CODEC_ZSTD` module payload using `archives::zstd_decompress_with_limit`,
/// strictly enforcing `max_bytes`.
pub fn zstd_decompress_module_with_limit(
    stored: &[u8],
    codec: u8,
    max_bytes: usize,
) -> Result<Vec<u8>, ShaderChainError> {
    if codec != DMSH_VK_CODEC_ZSTD {
        return Err(ShaderChainError::Format(format!(
            "unexpected codec {codec}"
        )));
    }
    archives::zstd_decompress_with_limit(stored, max_bytes)
        .map_err(|e| ShaderChainError::Format(format!("zstd decompress: {e}")))
}

/// Decompresses a `DMSH_VK_CODEC_ZSTD` module payload using `archives::zstd_decompress_with_limit`
/// capped to [`MAX_MODULE_DECOMPRESSED_BYTES`].
pub fn zstd_decompress_module(stored: &[u8], codec: u8) -> Result<Vec<u8>, ShaderChainError> {
    zstd_decompress_module_with_limit(stored, codec, MAX_MODULE_DECOMPRESSED_BYTES)
}

/// Decodes a module payload according to its codec (`CODEC_RAW` or `CODEC_ZSTD`).
pub fn decode_module_bytes<F>(
    stored: &[u8],
    codec: u8,
    decompress_zstd: &F,
) -> Result<Vec<u8>, ShaderChainError>
where
    F: Fn(&[u8], u8) -> Result<Vec<u8>, ShaderChainError> + ?Sized,
{
    match codec {
        DMSH_VK_CODEC_RAW => Ok(stored.to_vec()),
        DMSH_VK_CODEC_ZSTD => decompress_zstd(stored, codec),
        other => Err(ShaderChainError::Format(format!("unknown codec {other}"))),
    }
}

/// Verifies a `dmsh_vk.lib` file (`vk_android_build.py --check` equivalent).
/// Returns a list of problems (empty when valid).
pub fn verify_library<D, V>(
    path: &Path,
    decompress: D,
    validator: Option<V>,
) -> Result<Vec<String>, ShaderChainError>
where
    D: Fn(&[u8], u8) -> Result<Vec<u8>, ShaderChainError> + Sync,
    V: Fn(&[u8]) -> Result<(), String> + Sync,
{
    verify_library_with_cancel(path, decompress, validator, None)
}

/// As [`verify_library`], polling `cancel` during entry scanning and parallel module checks.
pub fn verify_library_with_cancel<D, V>(
    path: &Path,
    decompress: D,
    validator: Option<V>,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<String>, ShaderChainError>
where
    D: Fn(&[u8], u8) -> Result<Vec<u8>, ShaderChainError> + Sync,
    V: Fn(&[u8]) -> Result<(), String> + Sync,
{
    let reader = LibraryReader::open(path)?;
    let mut bad = Vec::new();
    let h = reader.header;
    if h.blob_off + h.blob_size != reader.file_size {
        bad.push("blob does not end the file".to_string());
    }

    let mut f = File::open(path)?;
    let mut prev_key: Option<u64> = None;
    let mut jobs: Vec<(String, u64, u32, u32, u8)> = Vec::new();
    let mut ebuf = [0u8; DMSH_VK_ENTRY_SIZE];
    let mut mbuf = [0u8; DMSH_VK_MOD_SIZE];

    for i in 0..h.entry_count as usize {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(ShaderChainError::Cancelled);
        }
        f.seek(SeekFrom::Start(
            u64::from(h.entry_off) + (i * DMSH_VK_ENTRY_SIZE) as u64,
        ))?;
        f.read_exact(&mut ebuf)?;
        let e = DmshVkEntry::from_bytes(&ebuf);
        let key_hex = format_key(e.key);
        if let Some(prev) = prev_key
            && e.key <= prev
        {
            bad.push("entries not sorted by key, or a key twice".to_string());
        }
        prev_key = Some(e.key);

        let m_end = e.mod_idx.checked_add(u32::from(e.mod_count));
        let b_end = e.bind_idx.checked_add(u32::from(e.bind_count));
        let (Some(m_end), Some(b_end)) = (m_end, b_end) else {
            bad.push(format!("{key_hex}: entry range overflow"));
            continue;
        };
        if m_end > h.mod_count || b_end > h.bind_count || e.stage > DMSH_VK_STAGE_MS {
            bad.push(format!("{key_hex}: entry out of range"));
            continue;
        }
        if e.c1_offset()
            .checked_add(u64::from(e.c1_len))
            .is_none_or(|end| end > h.blob_size)
        {
            bad.push(format!("{key_hex}: c1 bytes out of the blob"));
        }

        let mut variants = Vec::with_capacity(usize::from(e.mod_count));
        let mut seen_vars = HashSet::new();
        for j in e.mod_idx..m_end {
            f.seek(SeekFrom::Start(
                u64::from(h.mod_off) + u64::from(j) * DMSH_VK_MOD_SIZE as u64,
            ))?;
            f.read_exact(&mut mbuf)?;
            let m = DmshVkModule::from_bytes(&mbuf);
            variants.push(m.variant);
            seen_vars.insert(m.variant);
            let moff = mod_off(m.off, m.off_hi);
            if moff
                .checked_add(u64::from(m.stored))
                .is_none_or(|end| end > h.blob_size)
            {
                bad.push(format!("{key_hex}: module out of the blob"));
                continue;
            }
            jobs.push((
                format!("{key_hex}_{}", m.variant),
                h.blob_off + moff,
                m.stored,
                m.size,
                m.codec,
            ));
        }
        if variants.first().copied() != Some(DMSH_VK_MOD_BASE) || seen_vars.len() != variants.len()
        {
            bad.push(format!(
                "{key_hex}: modules {variants:?}: the base module first, each variant once"
            ));
        }
    }

    let magic_bytes = SPIRV_MAGIC.to_le_bytes();
    let mod_errs: Vec<String> = jobs
        .par_iter()
        .filter_map(|(tag, at, stored_len, raw_size, codec)| {
            if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                return Some(format!("{tag}: cancelled"));
            }
            let mut rf = match File::open(path) {
                Ok(rf) => rf,
                Err(e) => return Some(format!("{tag}: open: {e}")),
            };
            if let Err(e) = rf.seek(SeekFrom::Start(*at)) {
                return Some(format!("{tag}: seek: {e}"));
            }
            let mut buf = vec![0u8; *stored_len as usize];
            if let Err(e) = rf.read_exact(&mut buf) {
                return Some(format!("{tag}: read: {e}"));
            }
            let max_bytes = (*raw_size as usize).min(MAX_MODULE_DECOMPRESSED_BYTES);
            if *raw_size as usize > MAX_MODULE_DECOMPRESSED_BYTES {
                return Some(format!(
                    "{tag}: claims {raw_size} bytes, exceeds limit {MAX_MODULE_DECOMPRESSED_BYTES}"
                ));
            }
            let spv = if *codec == DMSH_VK_CODEC_ZSTD {
                match zstd_decompress_module_with_limit(&buf, *codec, max_bytes) {
                    Ok(s) => s,
                    Err(e) => return Some(format!("{tag}: {e}")),
                }
            } else {
                match decode_module_bytes(&buf, *codec, &decompress) {
                    Ok(s) => s,
                    Err(e) => return Some(format!("{tag}: {e}")),
                }
            };
            if spv.len() != *raw_size as usize || spv.len() < 4 || spv[..4] != magic_bytes {
                return Some(format!("{tag}: not SPIR-V of {raw_size} bytes"));
            }
            if let Some(val_fn) = &validator
                && let Err(msg) = val_fn(&spv)
            {
                let short: String = msg.chars().take(160).collect();
                return Some(format!("{tag}: {short}"));
            }
            None
        })
        .collect();
    bad.extend(mod_errs);
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(ShaderChainError::Cancelled);
    }
    Ok(bad)
}

pub(crate) struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    pub(crate) fn disarm(mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = fs::remove_file(p);
        }
    }
}

pub(crate) fn ensure_parent_dir(path: &Path) -> Result<(), ShaderChainError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

fn temp_sibling_path(path: &Path) -> PathBuf {
    let pid = std::process::id();
    let mut s = path.as_os_str().to_os_string();
    s.push(format!(".{pid}.tmp"));
    PathBuf::from(s)
}
