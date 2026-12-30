// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Real `ShaderChainRunner` implementation backed by `crates/shader-chain`:
//! `pipeline` (`run_two_phase_pipeline_streaming` + in-process `spv-passes`), `xlate`
//! (`libdmsh_xlate` + `libSPIRV-Tools-shared` + `DMSH_VK_NO_VAL=1` lazy fallback),
//! `shard` (resumable CRC32-framed `DMVKBAT1` v2 `.rb` shards), `delta` (`vk_delta.tsv`
//! reuse across validated cached libraries), and `library` (2-pass streaming `dmsh_vk.lib`
//! verified pre-rename + streaming `index.json`).
//!
//! Uses `ZstdCompressor` (`DMSH_VK_CODEC_ZSTD` at `DEFAULT_ZSTD_LEVEL = 19`, matching
//! `packer/vk_android_build.py`) with automatic fallback to `DMSH_VK_CODEC_RAW` when the
//! compressed frame is not smaller. Set `DMSH_VK_RAW=1` to opt out (`RawCompressor`) or
//! `DMSH_VK_ZSTD_LEVEL=<n>` to override the compression level.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use shader_chain::abi::{
    DMSH_VK_ABI_REV, DMSH_VK_LIB_FILE, DMSH_VK_MOD_BASE, DMSH_VK_SSBO_ALIGN, DMSH_VK_SUBGROUP_SIZE,
    DmshVkEntry, Stage, abi_digest, parse_key,
};
use shader_chain::delta::{self, MANIFEST, Manifest};
use shader_chain::error::ShaderChainError;
use shader_chain::job::{
    CTL_MAGIC_BYTES, ShaderJob, ShaderJobEntry, early_fragment_tests, extract_ps_input_locations,
    is_nvn2_ctl, order_jobs, pairs_tag, split_btcd_record, tess_mode_read,
};
use shader_chain::library::{
    BlobSource, LibraryEntryInput, LibraryHeaderMeta, LibraryReader, ModuleWriteSpec,
    RawLibraryEntry, decode_module_bytes, verify_library_with_cancel, write_index_json_with_cancel,
    write_library_with_check, zstd_decompress_module,
};
use shader_chain::pipeline::{
    DEFAULT_ZSTD_LEVEL, FinishInput, FinishOutcome, FinishedShader, ModuleCompressor,
    NoopProgressSink, PipelineConfig, RawCompressor, TranslatorRes, ZstdCompressor, finish_shader,
    run_two_phase_pipeline_streaming,
};
use shader_chain::shard::{
    SHARD_CHUNK, ShardAppender, ShardHead, ShardIndex, ShardStamp, ShardWriteItem,
};
use shader_chain::xlate::{SpirvValLib, ValidatorMode, XlateLib, XlateOutput};
use shader_split::tsv::parse_shader_map;
use spv_passes::SpvModule;

use crate::events::{BuildEvent, EventSink};
use crate::orchestrator::{CancelToken, ShaderChainOutput, ShaderChainRequest, ShaderChainRunner};
use crate::pack_tsv::atomic_write_bytes;

const DEFAULT_BATCH_SIZE: usize = 64;
const DEFAULT_XLATE_JOBS: usize = 1;
const MAX_BTCD_RECORD_BYTES: u64 = 64 * 1024 * 1024;
const SHA_CHUNK_BYTES: usize = 256 * 1024;

/// Seam over `libdmsh_xlate` so tests can substitute a mock translator while exercising
/// the real `spv-passes`, shard cache, delta reuse, and streaming `dmsh_vk.lib` writer.
pub trait ShaderTranslator: Send + Sync {
    /// Translates `jobs` into `<work_dir>/<key>.spv` (and optional `<key>.res.json`).
    fn translate_batch(
        &self,
        jobs: &[ShaderJob],
        work_dir: &Path,
        tag: &str,
    ) -> Result<XlateOutput, String>;

    /// Stable stamp identifying translator binary/version for shard cache invalidation.
    fn stamp_id(&self) -> String {
        "default".to_string()
    }
}

/// Simple counting semaphore for bounding concurrent `libdmsh_xlate` calls (default 1).
struct XlateGate {
    state: Mutex<usize>,
    cv: Condvar,
}

impl XlateGate {
    fn new(permits: usize) -> Self {
        Self {
            state: Mutex::new(permits.max(1)),
            cv: Condvar::new(),
        }
    }

    fn acquire(&self) -> XlateGateGuard<'_> {
        let mut count = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while *count == 0 {
            count = self.cv.wait(count).unwrap_or_else(|e| e.into_inner());
        }
        *count -= 1;
        XlateGateGuard { gate: self }
    }
}

struct XlateGateGuard<'a> {
    gate: &'a XlateGate,
}

impl Drop for XlateGateGuard<'_> {
    fn drop(&mut self) {
        let mut count = self.gate.state.lock().unwrap_or_else(|e| e.into_inner());
        *count += 1;
        self.gate.cv.notify_one();
    }
}

fn sha256_file_short(path: &Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; SHA_CHUNK_BYTES];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize())[..16].to_string())
}

/// Real translator backed by `shader_chain::xlate::XlateLib` (`libdmsh_xlate`).
pub struct XlateLibTranslator {
    lib: Arc<XlateLib>,
    gate: XlateGate,
    stamp: String,
}

impl XlateLibTranslator {
    pub fn load(path: &Path, max_concurrent: usize) -> Result<Self, String> {
        let lib = XlateLib::load(path).map_err(|e| e.to_string())?;
        let digest = sha256_file_short(path)?;
        Ok(Self {
            lib: Arc::new(lib),
            gate: XlateGate::new(max_concurrent),
            stamp: format!("xlate:{digest}"),
        })
    }
}

impl ShaderTranslator for XlateLibTranslator {
    fn translate_batch(
        &self,
        jobs: &[ShaderJob],
        work_dir: &Path,
        tag: &str,
    ) -> Result<XlateOutput, String> {
        fs::create_dir_all(work_dir).map_err(|e| format!("create xlate work dir: {e}"))?;
        let job_path = work_dir.join(format!("job_{tag}.json"));
        let log_path = work_dir.join(format!("log_{tag}.txt"));
        let json_bytes = serde_json::to_vec(jobs).map_err(|e| format!("serialize jobs: {e}"))?;
        fs::write(&job_path, json_bytes)
            .map_err(|e| format!("write {}: {e}", job_path.display()))?;
        let job_str = job_path
            .to_str()
            .ok_or_else(|| "xlate job path is not valid UTF-8".to_string())?;
        let dir_str = work_dir
            .to_str()
            .ok_or_else(|| "xlate work dir is not valid UTF-8".to_string())?;
        let _permit = self.gate.acquire();
        let res = self
            .lib
            .invoke(&[job_str, dir_str], &log_path)
            .map_err(|e| e.to_string());
        let _ = fs::remove_file(&job_path);
        res
    }

    fn stamp_id(&self) -> String {
        self.stamp.clone()
    }
}

/// Configuration for [`ShaderChainEngine`].
#[derive(Clone)]
pub struct ShaderChainConfig {
    pub xlate_lib: Option<PathBuf>,
    pub spirv_val_lib: Option<PathBuf>,
    pub shader_cache: Option<PathBuf>,
    pub no_val: bool,
    pub repo_root: Option<PathBuf>,
    pub chain_id: Option<String>,
    pub vk_chain_id: Option<String>,
    pub abi_id: Option<String>,
    pub batch_size: usize,
    pub xlate_jobs: usize,
    pub check_library: bool,
    pub env_flags: BTreeMap<String, String>,
    pub translator: Option<Arc<dyn ShaderTranslator>>,
}

impl Default for ShaderChainConfig {
    fn default() -> Self {
        Self {
            xlate_lib: None,
            spirv_val_lib: None,
            shader_cache: None,
            no_val: false,
            repo_root: None,
            chain_id: None,
            vk_chain_id: None,
            abi_id: None,
            batch_size: DEFAULT_BATCH_SIZE,
            xlate_jobs: DEFAULT_XLATE_JOBS,
            check_library: false,
            env_flags: BTreeMap::new(),
            translator: None,
        }
    }
}

impl ShaderChainConfig {
    /// Builds configuration from process environment (`XLATE`, `SPIRV_VAL`, `DMSH_VK_NO_VAL`,
    /// `DMSH_VK_CACHE`, `DMSH_VK_RAW`, `DMSH_VK_ZSTD_LEVEL`).
    pub fn from_env(repo_root: Option<PathBuf>) -> Self {
        let mut cfg = Self {
            repo_root,
            ..Default::default()
        };
        if let Ok(xl) = std::env::var("XLATE")
            && !xl.trim().is_empty()
        {
            cfg.xlate_lib = Some(PathBuf::from(xl.trim()));
        }
        if let Ok(sv) = std::env::var("SPIRV_VAL")
            && !sv.trim().is_empty()
        {
            cfg.spirv_val_lib = Some(PathBuf::from(sv.trim()));
        }
        for key in ["DMSH_VK_NO_VAL", "DMSH_VK_RAW", "DMSH_VK_ZSTD_LEVEL"] {
            if let Ok(val) = std::env::var(key) {
                cfg.env_flags.insert(key.to_string(), val);
            }
        }
        if let Ok(cache) = std::env::var("DMSH_VK_CACHE")
            && !cache.trim().is_empty()
        {
            cfg.shader_cache = Some(PathBuf::from(cache.trim()));
        }
        cfg
    }

    pub fn has_translator(&self) -> bool {
        self.translator.is_some() || self.xlate_lib.is_some()
    }

    pub fn has_explicit_shader_options(&self) -> bool {
        self.xlate_lib.is_some()
            || self.spirv_val_lib.is_some()
            || self.shader_cache.is_some()
            || self.no_val
            || self.check_library
    }
}

/// Real `ShaderChainRunner` powered by `crates/shader-chain`.
pub struct ShaderChainEngine {
    config: ShaderChainConfig,
}

impl ShaderChainEngine {
    pub fn new(config: ShaderChainConfig) -> Self {
        Self { config }
    }

    pub fn from_env(repo_root: Option<PathBuf>) -> Self {
        Self::new(ShaderChainConfig::from_env(repo_root))
    }

    pub fn has_translator(&self) -> bool {
        self.config.has_translator()
    }
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn is_safe_single_component(s: &str) -> bool {
    if s.is_empty()
        || s == "."
        || s == ".."
        || s.contains('/')
        || s.contains('\\')
        || s.contains(':')
        || s.contains('\0')
    {
        return false;
    }
    let mut comps = Path::new(s).components();
    matches!(comps.next(), Some(Component::Normal(_))) && comps.next().is_none()
}

fn validate_pkg_filename(name: &str) -> Result<(), String> {
    if !is_safe_single_component(name)
        || !Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("bin"))
    {
        return Err(format!(
            "unsafe package filename in shader_map.tsv: {name:?}"
        ));
    }
    Ok(())
}

fn validate_title_id(title_id: &str) -> Result<(), String> {
    if !is_safe_single_component(title_id) {
        return Err(format!("unsafe title_id for cache path: {title_id:?}"));
    }
    Ok(())
}

fn parse_header_define(path: &Path, name: &str) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let prefix = format!("#define {name} ");
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(&prefix) {
            let val = rest.trim().trim_matches('"');
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn resolve_chain_ids(cfg: &ShaderChainConfig) -> Result<(String, String, String), String> {
    let header_dir = cfg.repo_root.as_deref().map(|r| r.join("engine/gfx/nvn"));
    let chain = cfg
        .chain_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            header_dir
                .as_deref()
                .and_then(|d| parse_header_define(&d.join("dmsh_chain.h"), "DMSH_CHAIN"))
        })
        .ok_or_else(|| {
            "missing DMSH_CHAIN: pass --repo-root pointing to a source tree with engine/gfx/nvn/dmsh_chain.h or set chain_id explicitly".to_string()
        })?;
    let vk_chain = cfg
        .vk_chain_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            header_dir
                .as_deref()
                .and_then(|d| parse_header_define(&d.join("dmsh_chain_vk.h"), "DMSH_VK_CHAIN"))
        })
        .ok_or_else(|| {
            "missing DMSH_VK_CHAIN: pass --repo-root pointing to a source tree with engine/gfx/nvn/dmsh_chain_vk.h or set vk_chain_id explicitly".to_string()
        })?;
    let abi = cfg
        .abi_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            header_dir
                .as_deref()
                .and_then(|d| parse_header_define(&d.join("dmsh_chain_vk.h"), "DMSH_VK_ABI"))
        })
        .or_else(|| {
            header_dir
                .as_deref()
                .and_then(|d| abi_digest(&d.join("dmsh_abi_vk.h"), &d.join("dmsh_abi.h")).ok())
        })
        .ok_or_else(|| {
            "missing DMSH_VK_ABI: pass --repo-root pointing to a source tree with engine/gfx/nvn/dmsh_chain_vk.h (or dmsh_abi_vk.h + dmsh_abi.h) or set abi_id explicitly".to_string()
        })?;
    Ok((chain, vk_chain, abi))
}

fn is_env_truthy(val: &str) -> bool {
    matches!(
        val.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn resolve_compressor(
    cfg: &ShaderChainConfig,
) -> Result<(Arc<dyn ModuleCompressor>, bool, i32), String> {
    let raw_flag = match cfg.env_flags.get("DMSH_VK_RAW").map(String::as_str) {
        Some(v) => is_env_truthy(v),
        None => std::env::var("DMSH_VK_RAW")
            .ok()
            .is_some_and(|v| is_env_truthy(&v)),
    };
    if raw_flag {
        return Ok((Arc::new(RawCompressor), true, 0));
    }
    let level = match cfg.env_flags.get("DMSH_VK_ZSTD_LEVEL").map(String::as_str) {
        Some(v) => {
            if v.trim().is_empty() {
                DEFAULT_ZSTD_LEVEL
            } else {
                v.trim()
                    .parse::<i32>()
                    .map_err(|_| format!("invalid DMSH_VK_ZSTD_LEVEL value: {v:?}"))?
            }
        }
        None => match std::env::var("DMSH_VK_ZSTD_LEVEL") {
            Ok(v) if !v.trim().is_empty() => v
                .trim()
                .parse::<i32>()
                .map_err(|_| format!("invalid DMSH_VK_ZSTD_LEVEL value: {v:?}"))?,
            _ => DEFAULT_ZSTD_LEVEL,
        },
    };
    let compressor = ZstdCompressor::new(level);
    let normalized = compressor.level();
    Ok((Arc::new(compressor), false, normalized))
}

fn resolve_validator_mode(cfg: &ShaderChainConfig) -> Result<ValidatorMode, String> {
    if cfg.no_val {
        return Ok(ValidatorMode::Disabled);
    }
    let env_lazy = match cfg.env_flags.get("DMSH_VK_NO_VAL").map(String::as_str) {
        Some(v) => is_env_truthy(v),
        None => std::env::var("DMSH_VK_NO_VAL")
            .ok()
            .is_some_and(|v| is_env_truthy(&v)),
    };
    if env_lazy {
        return Ok(ValidatorMode::lazy_fallback(cfg.spirv_val_lib.clone()));
    }
    if let Some(ref lib_path) = cfg.spirv_val_lib {
        let lib = SpirvValLib::load(lib_path).map_err(|e| e.to_string())?;
        Ok(ValidatorMode::Library(Arc::new(lib)))
    } else {
        Ok(ValidatorMode::Disabled)
    }
}

fn compute_inputs_digest(shader_pkg_dir: &Path, profile_dir: Option<&Path>) -> String {
    let mut h = Sha256::new();
    h.update(b"pn_shader_inputs\0");
    for name in [
        "shader_map.tsv",
        "shader_facts.tsv",
        "shader_pairs.tsv",
        "pso_pairs.tsv",
    ] {
        let p = shader_pkg_dir.join(name);
        if let Ok(bytes) = fs::read(&p) {
            h.update(name.as_bytes());
            h.update(b"\0");
            h.update(&bytes);
            h.update(b"\0");
        }
    }
    if let Some(pdir) = profile_dir {
        let g = pdir.join("game.tsv");
        if let Ok(bytes) = fs::read(&g) {
            h.update(b"game.tsv\0");
            h.update(&bytes);
            h.update(b"\0");
        }
    }
    hex::encode(h.finalize())[..12].to_string()
}

fn load_facts_tsv(path: &Path) -> HashMap<String, Value> {
    let mut map = HashMap::new();
    let Ok(text) = fs::read_to_string(path) else {
        return map;
    };
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, json_str)) = line.split_once('\t')
            && let Ok(val) = serde_json::from_str::<Value>(json_str.trim())
        {
            map.insert(key.trim().to_string(), val);
        }
    }
    map
}

fn load_pairs_tsv(path: &Path, out: &mut BTreeMap<String, BTreeSet<String>>) {
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((vs, ps)) = line.split_once('\t') {
            let vs = vs.trim();
            let ps = ps.trim();
            if !vs.is_empty() && !ps.is_empty() {
                out.entry(vs.to_string())
                    .or_default()
                    .insert(ps.to_string());
            }
        }
    }
}

/// Indexes `BTCDBTCD` record `(offset, total_len)` pairs inside a single `.bin` package file
/// without holding record payloads in RAM, polling `cancel` and enforcing record bounds.
fn index_btcd_file(path: &Path, cancel: &AtomicBool) -> Result<Vec<(u64, u64)>, String> {
    let mut f = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let file_len = f
        .metadata()
        .map_err(|e| format!("stat {}: {e}", path.display()))?
        .len();
    let mut offsets = Vec::new();
    let mut pos = 0u64;
    let mut hdr = [0u8; 0x38];
    while pos < file_len {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".to_string());
        }
        let hdr_end = pos
            .checked_add(0x38)
            .ok_or_else(|| format!("{}: offset overflow at {pos}", path.display()))?;
        if hdr_end > file_len {
            return Err(format!(
                "{}: truncated BTCDBTCD header at offset {pos}",
                path.display()
            ));
        }
        f.seek(SeekFrom::Start(pos))
            .map_err(|e| format!("seek {}: {e}", path.display()))?;
        f.read_exact(&mut hdr)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        if &hdr[0..8] != b"BTCDBTCD" {
            return Err(format!(
                "{}: invalid BTCDBTCD magic at offset {pos}",
                path.display()
            ));
        }
        let ctl_len = u32::from_le_bytes(hdr[0x28..0x2c].try_into().unwrap()) as u64;
        let code_len = u32::from_le_bytes(hdr[0x2c..0x30].try_into().unwrap()) as u64;
        let rec_len = 0x38u64
            .checked_add(code_len)
            .and_then(|v| v.checked_add(ctl_len))
            .ok_or_else(|| format!("{}: record length overflow at {pos}", path.display()))?;
        if rec_len > MAX_BTCD_RECORD_BYTES {
            return Err(format!(
                "{}: record at {pos} ({rec_len} bytes) exceeds max {MAX_BTCD_RECORD_BYTES}",
                path.display()
            ));
        }
        let rec_end = pos
            .checked_add(rec_len)
            .ok_or_else(|| format!("{}: record end overflow at {pos}", path.display()))?;
        if rec_end > file_len {
            return Err(format!(
                "{}: record at {pos} ({rec_len} bytes) exceeds file size {file_len}",
                path.display()
            ));
        }
        offsets.push((pos, rec_len));
        pos = rec_end;
    }
    Ok(offsets)
}

fn read_btcd_record_cached(
    handles: &mut HashMap<String, File>,
    pkg_name: &str,
    path: &Path,
    offset: u64,
    len: u64,
) -> Result<Vec<u8>, String> {
    if len > MAX_BTCD_RECORD_BYTES {
        return Err(format!(
            "{}: record ({len} bytes) exceeds max {MAX_BTCD_RECORD_BYTES}",
            path.display()
        ));
    }
    let buf_len = usize::try_from(len)
        .map_err(|_| format!("{}: record length {len} exceeds usize", path.display()))?;
    if !handles.contains_key(pkg_name) {
        let f = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        handles.insert(pkg_name.to_string(), f);
    }
    let f = handles.get_mut(pkg_name).unwrap();
    f.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("seek {}: {e}", path.display()))?;
    let mut buf = vec![0u8; buf_len];
    f.read_exact(&mut buf)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    Ok(buf)
}

struct ExtractedShader {
    code: Vec<u8>,
    c1: Vec<u8>,
    early_z: bool,
    arch: Option<String>,
    nvn2_cs: Option<[u32; 7]>,
    tf: Option<Value>,
}

fn u32_le(d: &[u8], off: usize) -> Option<u32> {
    d.get(off..off + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

fn u16_le(d: &[u8], off: usize) -> Option<u16> {
    d.get(off..off + 2)
        .map(|b| u16::from_le_bytes(b.try_into().unwrap()))
}

type MergedVertexAb = (Vec<u8>, Vec<u8>);

/// Ports `packer/dmsh_build.py:vertex_ab` for split VertexA + VertexB NVN1 vertex shaders.
/// Returns `Ok(None)` for ordinary single-program vertex shaders, `Ok(Some((merged, c1)))`
/// for valid VertexA+B pairs, and `Err(...)` for malformed type-0 programs claiming a part B.
fn merge_vertex_ab(key: &str, code: &[u8], ctl: &[u8]) -> Result<Option<MergedVertexAb>, String> {
    if code.len() < 0x80 || ctl.len() < 0x760 || code[..4] != [0x78, 0x56, 0x34, 0x12] {
        return Ok(None);
    }
    let w0 = u32_le(code, 0x30).unwrap_or(0);
    if (w0 & 0x1f) != 1 || ((w0 >> 10) & 0xf) != 0 {
        return Ok(None);
    }
    let a_sph = u32_le(ctl, 0x748).unwrap_or(0) as usize;
    let a_len = u32_le(ctl, 0x74c).unwrap_or(0) as usize;
    let b_sph = u32_le(ctl, 0x754).unwrap_or(0) as usize;
    let b_len = u32_le(ctl, 0x758).unwrap_or(0) as usize;
    if (a_sph | a_len | b_sph | b_len) == 0 {
        return Ok(None);
    }
    let bw0 = if b_sph >= 0x80 && b_sph + 0x50 <= code.len() {
        u32_le(code, b_sph).unwrap_or(0)
    } else {
        0
    };
    let c1_start = u32_le(ctl, 0x700).unwrap_or(0) as usize;
    let code_end = u32_le(ctl, 0x704).unwrap_or(0) as usize;
    let (Some(a_end), Some(b_start), Some(b_end)) = (
        a_sph.checked_add(a_len),
        b_sph.checked_sub(0x30),
        b_sph.checked_add(b_len),
    ) else {
        return Err(format!("{key}: VertexA+B offset overflow"));
    };
    let page = 0x100usize;
    let has_a_c1 = c1_start == ((a_end + page - 1) & !(page - 1))
        && b_start == c1_start + page
        && code_end == code.len()
        && code.len() == ((b_end + page - 1) & !(page - 1))
        && a_end <= c1_start
        && b_start <= b_sph
        && b_end <= code.len()
        && code[a_end..c1_start].iter().all(|&b| b == 0)
        && code[b_start..b_sph].iter().all(|&b| b == 0)
        && code[b_end..].iter().all(|&b| b == 0);
    if a_sph != 0x30
        || (b_start != c1_start && !has_a_c1)
        || (bw0 & 0x1f) != 1
        || ((bw0 >> 10) & 0xf) != 1
        || a_len < 0x50
        || b_len < 0x50
        || (a_len - 0x50) % 32 != 0
        || (b_len - 0x50) % 32 != 0
        || b_end > code.len()
    {
        return Err(format!(
            "{key}: vertex shader type 0 without valid VertexB (ctl+0x748: {a_sph:#x} {a_len:#x} {b_sph:#x} {b_len:#x})"
        ));
    }

    let mut sph = [0u32; 20];
    let sa0 = u32_le(code, a_sph).unwrap_or(0);
    let sb0 = u32_le(code, b_sph).unwrap_or(0);
    sph[0] = sb0 | (sa0 & !(0xf << 10));
    for (i, slot) in sph.iter_mut().enumerate().take(4).skip(1) {
        let sai = u32_le(code, a_sph + 4 * i).unwrap_or(0);
        let sbi = u32_le(code, b_sph + 4 * i).unwrap_or(0);
        *slot = (sai & 0xff_ffff).max(sbi & 0xff_ffff) | (sbi & !0xff_ffff);
    }
    sph[4] = u32_le(code, b_sph + 16).unwrap_or(0);
    for (i, slot) in sph.iter_mut().enumerate().skip(5) {
        let sai = u32_le(code, a_sph + 4 * i).unwrap_or(0);
        let sbi = u32_le(code, b_sph + 4 * i).unwrap_or(0);
        *slot = sai | sbi;
    }

    let mut part_a = code[a_sph + 0x50..a_end].to_vec();
    let part_b = &code[b_sph + 0x50..b_end];
    let a_ins_len = part_a.len();
    for o in (0..a_ins_len).step_by(8) {
        if o % 32 == 0 {
            continue;
        }
        let ins = u64::from_le_bytes(part_a[o..o + 8].try_into().unwrap());
        if (ins >> 52) == 0xe30 && (ins & 0x1f) == 0xf {
            let rel = (a_ins_len as i64 - (o as i64 + 8)) as u64 & 0xff_ffff;
            let bra = (0xe24u64 << 52) | (rel << 20) | (ins & 0xf_ffff);
            part_a[o..o + 8].copy_from_slice(&bra.to_le_bytes());
        }
    }

    let c1 = if has_a_c1 {
        code[c1_start..b_start].to_vec()
    } else {
        code[b_end..].to_vec()
    };
    let mut merged = Vec::with_capacity(0x30 + 0x50 + part_a.len() + part_b.len());
    merged.extend_from_slice(&code[..0x30]);
    for w in sph {
        merged.extend_from_slice(&w.to_le_bytes());
    }
    merged.extend_from_slice(&part_a);
    merged.extend_from_slice(part_b);
    Ok(Some((merged, c1)))
}

/// Ports `packer/dmsh_build.py:tf_layout` for VS/GS transform feedback streams.
fn decode_tf_layout(ctl: &[u8]) -> Option<Value> {
    if ctl.len() < 0x6ec {
        return None;
    }
    let strides = [
        u16_le(ctl, 0x6dc)?,
        u16_le(ctl, 0x6de)?,
        u16_le(ctl, 0x6e0)?,
        u16_le(ctl, 0x6e2)?,
    ];
    if strides.iter().all(|&s| s == 0) {
        return None;
    }
    let mut out = Vec::with_capacity(4);
    for (b, &stride) in strides.iter().enumerate() {
        if stride == 0 {
            out.push(json!([]));
            continue;
        }
        let count = ctl[0x6e8 + b] as usize;
        if !(1..=128).contains(&count) {
            return None;
        }
        let loc_off = 0xdc + 0x80 * b;
        let sz_off = 0x4dc + 0x80 * b;
        if loc_off + count > ctl.len() || sz_off + count > ctl.len() {
            return None;
        }
        let locs = &ctl[loc_off..loc_off + count];
        let sizes = &ctl[sz_off..sz_off + count];
        if locs.iter().any(|&x| !(0x20..0x40).contains(&x))
            || sizes.iter().any(|&n| !(1..=4).contains(&n))
        {
            return None;
        }
        let sum_sizes: u32 = sizes.iter().map(|&n| u32::from(n)).sum();
        if u32::from(stride) != 4 * sum_sizes {
            return None;
        }
        let outputs: Vec<Value> = locs
            .iter()
            .zip(sizes.iter())
            .map(|(&o, &n)| json!([o - 0x20, n]))
            .collect();
        out.push(json!({ "stride": stride, "outputs": outputs }));
    }
    Some(Value::Array(out))
}

fn extract_code_and_c1(key: &str, rec: &[u8], stage: Stage) -> Result<ExtractedShader, String> {
    let (code_raw, ctl) =
        split_btcd_record(rec).ok_or_else(|| format!("{key}: invalid BTCDBTCD record"))?;
    if is_nvn2_ctl(ctl) {
        if ctl.len() < 0x48 {
            return Err(format!("{key}: truncated NVN2 control section"));
        }
        let inst_len = u32_le(ctl, 0x38).unwrap_or(0) as usize;
        let c1_start = u32_le(ctl, 0x40).unwrap_or(0) as usize;
        let c1_end = u32_le(ctl, 0x44).unwrap_or(0) as usize;
        let c1 = if c1_start <= c1_end && c1_end <= code_raw.len() {
            code_raw[c1_start..c1_end].to_vec()
        } else {
            Vec::new()
        };
        let code = if inst_len > 0 && inst_len <= code_raw.len() {
            code_raw[..inst_len].to_vec()
        } else if inst_len == 0 && c1_start > 0 && c1_start <= code_raw.len() {
            code_raw[..c1_start].to_vec()
        } else {
            code_raw.to_vec()
        };
        let nvn2_cs = if stage == Stage::Cs && ctl.len() >= 0xbc {
            Some([
                u32::from(ctl[0xb1]),
                u32::from(ctl[0xb2]),
                u32::from(ctl[0xb3]),
                u32::from(u16_le(ctl, 0xba).unwrap_or(0)),
                u32::from(ctl[0xa9]) * 4,
                u32::from(ctl[0xb4]),
                u32::from(ctl[0xb5]),
            ])
        } else {
            None
        };
        return Ok(ExtractedShader {
            code,
            c1,
            early_z: false,
            arch: Some("sm86".to_string()),
            nvn2_cs,
            tf: None,
        });
    }

    let mut c1 = if ctl.len() >= 0x708 {
        let c1o = u32_le(ctl, 0x700).unwrap_or(0) as usize;
        let c1t = u32_le(ctl, 0x704).unwrap_or(0) as usize;
        if c1o <= c1t && c1t <= code_raw.len() {
            code_raw[c1o..c1t].to_vec()
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let code_owned: Vec<u8>;
    let code_slice = if stage == Stage::Vs {
        if let Some((merged, ab_c1)) = merge_vertex_ab(key, code_raw, ctl)? {
            c1 = ab_c1;
            code_owned = merged;
            code_owned.as_slice()
        } else {
            code_raw
        }
    } else {
        code_raw
    };

    let code = if stage != Stage::Cs {
        if code_slice.len() > 0x30 {
            code_slice[0x30..].to_vec()
        } else {
            code_slice.to_vec()
        }
    } else if code_slice.starts_with(&[0x79, 0x56, 0x34, 0x12]) && code_slice.len() >= 0x100 {
        if code_slice[0x30..0x100].iter().any(|&b| b != 0) {
            return Err(format!(
                "{key}: compute code area +0x30..+0x100 is not all zero"
            ));
        }
        code_slice[0x100..].to_vec()
    } else {
        code_slice.to_vec()
    };

    let tf = if matches!(stage, Stage::Vs | Stage::Gs) {
        decode_tf_layout(ctl)
    } else {
        None
    };
    let early_z = stage == Stage::Fs && early_fragment_tests(ctl, &code);

    Ok(ExtractedShader {
        code,
        c1,
        early_z,
        arch: None,
        nvn2_cs: None,
        tf,
    })
}

fn parse_xlate_errors(log: &str) -> HashMap<String, String> {
    let mut errs = HashMap::new();
    for line in log.lines() {
        if let Some(rest) = line.strip_prefix("[RED] ")
            && let Some((key, msg)) = rest.split_once(": ")
        {
            let short: String = msg.chars().take(160).collect();
            errs.insert(key.trim().to_string(), short);
        }
    }
    errs
}

#[allow(clippy::too_many_arguments)]
fn build_shader_job(
    key: &str,
    stage: Stage,
    code_path: PathBuf,
    c1: &[u8],
    arch: Option<&str>,
    nvn2_cs: Option<[u32; 7]>,
    tf: Option<&Value>,
    early_z: bool,
    fact: Option<&Value>,
    extra_attr: &HashMap<u32, Value>,
) -> ShaderJob {
    let mut job = ShaderJob::new_vulkan(key.to_string(), stage, code_path, c1);
    if let Some(a) = arch {
        job.arch = Some(a.to_string());
    }
    if let Some(cs_info) = nvn2_cs {
        job.nvn2_cs = Some(cs_info);
    }
    if let Some(tf_val) = tf {
        job.tf = Some(tf_val.clone());
    }
    if early_z {
        job.early_fragment_tests = Some(true);
    }
    match fact {
        Some(Value::Object(obj)) => {
            for (k, v) in obj {
                match k.as_str() {
                    "tex" => {
                        if let Some(m) = v.as_object() {
                            job.tex = m.iter().map(|(a, b)| (a.clone(), b.clone())).collect();
                        }
                    }
                    "img" => {
                        if let Some(m) = v.as_object() {
                            job.img = m.iter().map(|(a, b)| (a.clone(), b.clone())).collect();
                        }
                    }
                    "attr" => {
                        if let Some(m) = v.as_object() {
                            job.attr = m.iter().map(|(a, b)| (a.clone(), b.clone())).collect();
                        }
                    }
                    "fout" => {
                        if let Some(m) = v.as_object() {
                            job.fout = m.iter().map(|(a, b)| (a.clone(), b.clone())).collect();
                        }
                    }
                    _ => {
                        job.extra.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        _ => {
            job.no_facts = Some(true);
        }
    }
    for (loc, val) in extra_attr {
        job.attr.insert(loc.to_string(), val.clone());
    }
    job
}

fn fact_local_and_shared(fact: Option<&Value>) -> ([u16; 3], u32) {
    let Some(obj) = fact.and_then(Value::as_object) else {
        return ([1, 1, 1], 0);
    };
    let local = obj
        .get("local")
        .and_then(Value::as_array)
        .filter(|a| a.len() == 3)
        .map(|a| {
            [
                a[0].as_u64().unwrap_or(1).clamp(1, u16::MAX as u64) as u16,
                a[1].as_u64().unwrap_or(1).clamp(1, u16::MAX as u64) as u16,
                a[2].as_u64().unwrap_or(1).clamp(1, u16::MAX as u64) as u16,
            ]
        })
        .unwrap_or([1, 1, 1]);
    let shared = obj.get("shared").and_then(Value::as_u64).unwrap_or(0) as u32;
    (local, shared)
}

/// Appends a finished shader directly to `appender`, returning a `LibraryEntryInput` whose
/// module payloads are `BlobSource::FileSlice` pointing into the shard file (avoiding keeping
/// raw SPIR-V buffers in RAM for cold builds).
fn flush_finished_to_shard(
    fs: FinishedShader,
    stamp: &ShardStamp,
    pairs_tag: Option<String>,
    appender: &mut ShardAppender,
) -> Result<(LibraryEntryInput, Value), ShaderChainError> {
    let mods_meta: Vec<[u64; 4]> = fs
        .modules
        .iter()
        .map(|m| {
            [
                u64::from(m.variant),
                u64::from(m.raw_size),
                m.stored.len() as u64,
                u64::from(m.codec),
            ]
        })
        .collect();
    let refl_json = json!({
        "stage": fs.stage.as_short_name(),
        "flags": fs.flags,
        "uint_mask": fs.uint_mask,
        "caps": fs.caps,
        "exts": fs.exts,
        "drv_reads": fs.drv_reads,
        "vs_pad": fs.vs_pad,
        "entry_hex": hex::encode(fs.entry),
        "binds_hex": hex::encode(&fs.binds),
        "c1_hex": hex::encode(&fs.c1),
    });
    let head = ShardHead {
        vk: stamp.vk_tools.clone(),
        inputs: stamp.inputs.clone(),
        raw: stamp.raw,
        zstd: stamp.zstd_level,
        val: stamp.validator.clone(),
        key: fs.key.clone(),
        pairs: pairs_tag,
        stage: fs.stage.as_short_name().to_string(),
        st: "ok".to_string(),
        eh: Some(fs.entry_hash.clone()),
        err: String::new(),
        ps_inputs: fs
            .ps_inputs
            .as_ref()
            .map(|s| s.iter().copied().collect::<Vec<_>>()),
        refl: Some(refl_json),
        modules: mods_meta.clone(),
        reused: None,
    };
    let payloads: Vec<Vec<u8>> = fs.modules.into_iter().map(|m| m.stored).collect();
    let shard_item = ShardWriteItem {
        head,
        module_payloads: payloads,
    };
    let mut mod_off = appender.append(&shard_item)?;
    let shard_path = appender.path().to_path_buf();
    let mut lib_mods = Vec::with_capacity(mods_meta.len());
    for m in &mods_meta {
        let variant = u8::try_from(m[0])
            .map_err(|_| ShaderChainError::Format(format!("invalid variant {}", m[0])))?;
        let raw_size = u32::try_from(m[1])
            .map_err(|_| ShaderChainError::Format(format!("invalid module size {}", m[1])))?;
        let len = m[2];
        let codec = u8::try_from(m[3])
            .map_err(|_| ShaderChainError::Format(format!("invalid codec {}", m[3])))?;
        let next_off = mod_off
            .checked_add(len)
            .ok_or_else(|| ShaderChainError::Format("shard module offset overflow".into()))?;
        lib_mods.push(ModuleWriteSpec {
            variant,
            decompressed_size: raw_size,
            codec,
            payload: BlobSource::FileSlice {
                path: shard_path.clone(),
                offset: mod_off,
                len,
            },
        });
        mod_off = next_off;
    }
    let key_u64 = parse_key(&fs.key)?;
    let lib_entry = LibraryEntryInput {
        key: key_u64,
        entry: fs.entry,
        binds: fs.binds,
        c1: if fs.c1.is_empty() {
            None
        } else {
            Some(BlobSource::Bytes(fs.c1))
        },
        modules: lib_mods,
    };
    let idx_val = json!({
        "stage": fs.stage.as_short_name(),
        "flags": fs.flags,
        "uint_mask": fs.uint_mask,
        "caps": fs.caps,
        "exts": fs.exts,
        "drv_reads": fs.drv_reads,
        "vs_pad": fs.vs_pad,
        "entry_hash": fs.entry_hash,
    });
    Ok((lib_entry, idx_val))
}

fn shard_entry_to_lib(
    loc: &shader_chain::shard::ShardLocation,
) -> Option<(LibraryEntryInput, Value, Option<BTreeSet<u32>>)> {
    let refl = loc.head.refl.as_ref()?;
    let entry_bytes = hex::decode(refl.get("entry_hex")?.as_str()?).ok()?;
    if entry_bytes.len() != 64 {
        return None;
    }
    let mut entry = [0u8; 64];
    entry.copy_from_slice(&entry_bytes);
    let binds = refl
        .get("binds_hex")
        .and_then(Value::as_str)
        .and_then(|s| hex::decode(s).ok())
        .unwrap_or_default();
    let c1 = refl
        .get("c1_hex")
        .and_then(Value::as_str)
        .and_then(|s| hex::decode(s).ok())
        .unwrap_or_default();
    let mut mod_off = loc.mod_off;
    let mut modules = Vec::with_capacity(loc.head.modules.len());
    for m in &loc.head.modules {
        let variant = u8::try_from(m[0]).ok()?;
        let decompressed_size = u32::try_from(m[1]).ok()?;
        let len = m[2];
        let codec = u8::try_from(m[3]).ok()?;
        let next_off = mod_off.checked_add(len)?;
        modules.push(ModuleWriteSpec {
            variant,
            decompressed_size,
            codec,
            payload: BlobSource::FileSlice {
                path: loc.path.clone(),
                offset: mod_off,
                len,
            },
        });
        mod_off = next_off;
    }
    let key_u64 = parse_key(&loc.head.key).ok()?;
    let ps_in = loc
        .head
        .ps_inputs
        .as_ref()
        .map(|v| v.iter().copied().collect::<BTreeSet<u32>>());
    let idx_val = json!({
        "stage": loc.head.stage,
        "flags": refl.get("flags").cloned().unwrap_or(json!(0)),
        "uint_mask": refl.get("uint_mask").cloned().unwrap_or(json!(0)),
        "caps": refl.get("caps").cloned().unwrap_or(json!([])),
        "exts": refl.get("exts").cloned().unwrap_or(json!([])),
        "drv_reads": refl.get("drv_reads").cloned().unwrap_or(json!({})),
        "vs_pad": refl.get("vs_pad").cloned().unwrap_or(json!([])),
        "entry_hash": loc.head.eh.clone().unwrap_or_default(),
    });
    Some((
        LibraryEntryInput {
            key: key_u64,
            entry,
            binds,
            c1: if c1.is_empty() {
                None
            } else {
                Some(BlobSource::Bytes(c1))
            },
            modules,
        },
        idx_val,
        ps_in,
    ))
}

fn delta_entry_to_lib(
    raw: RawLibraryEntry,
    manifest_hash: &str,
    src_index: Option<&HashMap<String, Value>>,
) -> Option<(LibraryEntryInput, Value, Option<BTreeSet<u32>>)> {
    let key_u64 = parse_key(&raw.key).ok()?;
    let parsed_entry = DmshVkEntry::from_bytes(&raw.entry);
    let stage_opt = Stage::from_u8(parsed_entry.stage);

    let mut ps_inputs = None;
    if stage_opt == Some(Stage::Fs)
        && let Some(base_mod) = raw.modules.iter().find(|m| m.variant == DMSH_VK_MOD_BASE)
        && let Ok(spv_bytes) =
            decode_module_bytes(&base_mod.stored, base_mod.codec, &zstd_decompress_module)
        && let Ok(module) = SpvModule::parse(&spv_bytes)
        && let Ok(locs) = extract_ps_input_locations(&module)
    {
        ps_inputs = Some(locs);
    }

    let idx_val = if let Some(val) = src_index.and_then(|m| m.get(&raw.key)) {
        let mut carried = val.clone();
        if let Some(obj) = carried.as_object_mut() {
            obj.entry("entry_hash".to_string())
                .or_insert_with(|| json!(manifest_hash));
        }
        carried
    } else {
        json!({
            "stage": stage_opt.map_or("?", |s| s.as_short_name()),
            "flags": parsed_entry.flags,
            "uint_mask": parsed_entry.uint_mask,
            "caps": [],
            "exts": [],
            "drv_reads": {},
            "vs_pad": [],
            "entry_hash": manifest_hash,
        })
    };

    let modules = raw
        .modules
        .into_iter()
        .map(|m| ModuleWriteSpec {
            variant: m.variant,
            decompressed_size: m.size,
            codec: m.codec,
            payload: BlobSource::Bytes(m.stored),
        })
        .collect();
    Some((
        LibraryEntryInput {
            key: key_u64,
            entry: raw.entry,
            binds: raw.binds,
            c1: if raw.c1.is_empty() {
                None
            } else {
                Some(BlobSource::Bytes(raw.c1))
            },
            modules,
        },
        idx_val,
        ps_inputs,
    ))
}

fn load_sibling_index_shaders(lib_path: &Path) -> Option<HashMap<String, Value>> {
    let idx_path = lib_path.parent()?.join("index.json");
    let text = fs::read_to_string(idx_path).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let map = v
        .get("shaders")?
        .as_object()?
        .iter()
        .map(|(k, val)| (k.clone(), val.clone()))
        .collect();
    Some(map)
}

fn discover_delta_libraries(
    cache_root: Option<&Path>,
    current_vk_chain: &str,
    title_id: &str,
    abi: &str,
) -> Vec<(LibraryReader, Option<HashMap<String, Value>>)> {
    let Some(root) = cache_root else {
        return Vec::new();
    };
    let Ok(rd) = fs::read_dir(root) else {
        return Vec::new();
    };
    let skip = format!("v-{current_vk_chain}");
    let mut paths = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with("v-") || name_str == skip {
            continue;
        }
        let lib = entry.path().join(DMSH_VK_LIB_FILE);
        if lib.is_file() {
            paths.push((entry.metadata().and_then(|m| m.modified()).ok(), lib));
        }
    }
    paths.sort_by_key(|a| std::cmp::Reverse(a.0));
    paths
        .into_iter()
        .filter_map(|(_, p)| {
            let reader = LibraryReader::open(&p).ok()?;
            if reader.game() != title_id
                || reader.header.subgroup_size != DMSH_VK_SUBGROUP_SIZE
                || reader.header.ssbo_align != DMSH_VK_SSBO_ALIGN
                || reader.abi() != abi
            {
                return None;
            }
            let idx = load_sibling_index_shaders(&p);
            Some((reader, idx))
        })
        .collect()
}

fn next_shard_seq(shard_dir: &Path) -> usize {
    let Ok(rd) = fs::read_dir(shard_dir) else {
        return 0;
    };
    let mut max_seq: Option<usize> = None;
    for entry in rd.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        if let Some(rest) = s.strip_prefix("b_").and_then(|r| r.strip_suffix(".rb"))
            && let Ok(n) = rest.parse::<usize>()
        {
            max_seq = Some(max_seq.map_or(n, |cur| cur.max(n)));
        }
    }
    max_seq.map_or(0, |n| n + 1)
}

fn load_delta_manifest(profile_dir: Option<&Path>) -> Option<Manifest> {
    let p = profile_dir?.join(MANIFEST);
    if !p.is_file() {
        return None;
    }
    let text = fs::read_to_string(p).ok()?;
    delta::parse_manifest(&text).ok()
}

fn read_translator_res(path: &Path) -> TranslatorRes {
    let Ok(bytes) = fs::read(path) else {
        return TranslatorRes::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

struct PreparedJob {
    code_path: PathBuf,
    c1: Vec<u8>,
    early_z: bool,
    arch: Option<String>,
    nvn2_cs: Option<[u32; 7]>,
    tf: Option<Value>,
    tess_modes: Option<[Option<u32>; 3]>,
    fact: Option<Value>,
}

struct ShardWriterState {
    dir: PathBuf,
    next_seq: usize,
    active: Option<ShardAppender>,
    in_active: usize,
}

impl ShardWriterState {
    fn new(dir: PathBuf) -> Self {
        let next_seq = next_shard_seq(&dir);
        Self {
            dir,
            next_seq,
            active: None,
            in_active: 0,
        }
    }

    fn append_finished(
        &mut self,
        fs: FinishedShader,
        stamp: &ShardStamp,
        pairs_tag: Option<String>,
    ) -> Result<(LibraryEntryInput, Value), ShaderChainError> {
        if self.active.is_none() || self.in_active >= SHARD_CHUNK {
            self.flush()?;
            fs::create_dir_all(&self.dir)?;
            let path = self.dir.join(format!("b_{:04}.rb", self.next_seq));
            self.next_seq += 1;
            let (app, _) = ShardAppender::open(&path)?;
            self.active = Some(app);
            self.in_active = 0;
        }
        let app = self.active.as_mut().unwrap();
        let out = flush_finished_to_shard(fs, stamp, pairs_tag, app)?;
        self.in_active += 1;
        Ok(out)
    }

    fn flush(&mut self) -> Result<(), ShaderChainError> {
        if let Some(mut app) = self.active.take() {
            app.flush()?;
        }
        self.in_active = 0;
        Ok(())
    }
}

impl ShaderChainRunner for ShaderChainEngine {
    fn run(
        &self,
        req: &ShaderChainRequest,
        cancel: &CancelToken,
        sink: &dyn EventSink,
    ) -> Result<ShaderChainOutput, String> {
        let t0 = Instant::now();
        let elapsed = || t0.elapsed().as_millis() as u64;
        if cancel.is_cancelled() {
            return Err("cancelled".to_string());
        }

        validate_title_id(&req.title_id)?;
        let (chain, vk_chain, abi) = resolve_chain_ids(&self.config)?;
        let out_dir = req.out_shaders_dir.join(format!("v-{vk_chain}"));
        let out_dir_str = out_dir.to_string_lossy().into_owned();
        let cache_root = self
            .config
            .shader_cache
            .as_deref()
            .map(|c| c.join(&req.title_id));

        // Keep temporary shards out of the final pack directory when no persistent cache is configured.
        let (shard_dir, _temp_shards_guard) = match cache_root.as_deref() {
            Some(c) => (c.join(format!("v-{vk_chain}")).join("shards"), None),
            None => {
                let tmp_shards = out_dir.join(format!(".shards_{}", std::process::id()));
                let _ = fs::remove_dir_all(&tmp_shards);
                (tmp_shards.clone(), Some(TempDirGuard(tmp_shards)))
            }
        };

        // 1. Resolve translator and validator mode.
        let translator: Arc<dyn ShaderTranslator> = if let Some(ref t) = self.config.translator {
            Arc::clone(t)
        } else if let Some(ref xl) = self.config.xlate_lib {
            Arc::new(XlateLibTranslator::load(xl, self.config.xlate_jobs)?)
        } else {
            return Err(
                "no shader translator configured (pass --xlate-lib or set XLATE)".to_string(),
            );
        };
        let validator = Arc::new(resolve_validator_mode(&self.config)?);

        // 2. Parse shader_map.tsv, facts, pairs, and index BTCDBTCD packages.
        let map_path = req.shader_pkg_dir.join("shader_map.tsv");
        let map_text = fs::read_to_string(&map_path)
            .map_err(|e| format!("read {}: {e}", map_path.display()))?;
        let map_rows = parse_shader_map(&map_text)
            .map_err(|e| format!("parse {}: {e}", map_path.display()))?;
        if map_rows.is_empty() {
            return Err("shader_map.tsv contains no shader entries".to_string());
        }

        let facts = load_facts_tsv(&req.shader_pkg_dir.join("shader_facts.tsv"));
        let mut pairs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        load_pairs_tsv(&req.shader_pkg_dir.join("shader_pairs.tsv"), &mut pairs);
        load_pairs_tsv(&req.shader_pkg_dir.join("pso_pairs.tsv"), &mut pairs);

        let pkg_dir = req.shader_pkg_dir.join("pkg");
        let mut pkg_indices: HashMap<String, (PathBuf, Vec<(u64, u64)>)> = HashMap::new();
        let mut unique_rows: BTreeMap<String, (String, usize, Stage)> = BTreeMap::new();
        for row in map_rows {
            if cancel.is_cancelled() {
                return Err("cancelled".to_string());
            }
            validate_pkg_filename(&row.package)?;
            if unique_rows.contains_key(&row.key) {
                continue;
            }
            let stage = Stage::from_short_name(row.stage.short())
                .ok_or_else(|| format!("unsupported shader stage {}", row.stage.short()))?;
            if !pkg_indices.contains_key(&row.package) {
                let p = pkg_dir.join(&row.package);
                if p.is_file() {
                    let idx = index_btcd_file(&p, cancel.as_atomic())?;
                    pkg_indices.insert(row.package.clone(), (p, idx));
                }
            }
            unique_rows.insert(row.key, (row.package, row.index, stage));
        }

        let active_keys: HashSet<String> = unique_rows.keys().cloned().collect();
        let mesh_prim: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
        let mut pair_tags: HashMap<String, Option<String>> =
            HashMap::with_capacity(unique_rows.len());
        let mut all_jobs: Vec<ShaderJobEntry> = Vec::with_capacity(unique_rows.len());
        for (key, (pkg_name, rec_idx, stage)) in &unique_rows {
            let blob_len = pkg_indices
                .get(pkg_name)
                .and_then(|(_, offs)| offs.get(*rec_idx))
                .map(|(_, len)| *len)
                .unwrap_or(0);
            pair_tags.insert(
                key.clone(),
                pairs_tag(*stage, key, &pairs, &active_keys, &mesh_prim),
            );
            all_jobs.push(ShaderJobEntry {
                key: key.clone(),
                stage: *stage,
                blob_len,
                source_file: pkg_name.clone(),
                record_index: *rec_idx,
            });
        }
        let ordered = order_jobs(&all_jobs);
        let (compressor, raw_mode, zstd_level) = resolve_compressor(&self.config)?;
        let inputs_digest = compute_inputs_digest(&req.shader_pkg_dir, req.profile_dir.as_deref());
        let stamp = ShardStamp {
            vk_tools: format!("{vk_chain}+abi{DMSH_VK_ABI_REV}+{}", translator.stamp_id()),
            inputs: inputs_digest.clone(),
            raw: raw_mode,
            zstd_level,
            validator: validator.version_id().to_string(),
        };

        let total = ordered.len();
        let mut lib_entries: Vec<LibraryEntryInput> = Vec::with_capacity(total);
        let mut index_map: BTreeMap<String, Value> = BTreeMap::new();
        let mut done_keys: HashSet<String> = HashSet::new();
        let mut ps_inputs_map: HashMap<String, BTreeSet<u32>> = HashMap::new();

        // 3. Resumable `.rb` shard cache lookup (only when persistent cache is configured).
        if cache_root.is_some() {
            sink.emit(
                &BuildEvent::new("shader_build", "shard_scan", elapsed())
                    .with_progress(0, total as u64)
                    .with_pack(&req.title_id, &out_dir_str),
            );
            let mut shard_index = ShardIndex::new();
            let cut = shard_index
                .refresh_with_cancel(
                    &shard_dir,
                    &stamp,
                    &pair_tags,
                    true,
                    Some(cancel.as_atomic()),
                )
                .map_err(|e| match e {
                    ShaderChainError::Cancelled => "cancelled".to_string(),
                    other => other.to_string(),
                })?;
            if !cut.is_empty() {
                sink.emit(
                    &BuildEvent::new("shader_build", "warning", elapsed())
                        .with_message(format!(
                            "removed {} corrupt shard(s): {}",
                            cut.len(),
                            cut.join(", ")
                        ))
                        .with_pack(&req.title_id, &out_dir_str),
                );
            }
            for job in &ordered {
                if let Some(loc) = shard_index.get(&job.key)
                    && loc.head.st == "ok"
                    && let Some((ent, idx_val, ps_in)) = shard_entry_to_lib(loc)
                {
                    if let Some(ps) = ps_in {
                        ps_inputs_map.insert(job.key.clone(), ps);
                    }
                    index_map.insert(job.key.clone(), idx_val);
                    lib_entries.push(ent);
                    done_keys.insert(job.key.clone());
                }
            }
        }

        // 4. Optional validated delta manifest reuse from compatible older cached libraries.
        if !raw_mode && let Some(manifest) = load_delta_manifest(req.profile_dir.as_deref()) {
            let manifest_ok = manifest.game == req.title_id
                && manifest.version == vk_chain
                && manifest.inputs == inputs_digest;
            if !manifest_ok {
                sink.emit(
                    &BuildEvent::new("shader_build", "warning", elapsed())
                        .with_message(format!(
                            "ignoring stale {MANIFEST} (game={} version={} inputs={})",
                            manifest.game, manifest.version, manifest.inputs
                        ))
                        .with_pack(&req.title_id, &out_dir_str),
                );
            } else {
                let candidates = delta::reuse_candidates(
                    Some(&manifest),
                    &ordered.iter().map(|j| j.key.clone()).collect::<Vec<_>>(),
                    &done_keys,
                );
                if !candidates.is_empty() {
                    let older_with_idx = discover_delta_libraries(
                        cache_root.as_deref(),
                        &vk_chain,
                        &req.title_id,
                        &abi,
                    );
                    if !older_with_idx.is_empty() {
                        sink.emit(
                            &BuildEvent::new("shader_build", "delta", elapsed())
                                .with_pack(&req.title_id, &out_dir_str)
                                .with_message(format!(
                                    "checking {} delta candidates across {} libs",
                                    candidates.len(),
                                    older_with_idx.len()
                                )),
                        );
                        let idx_by_ver: HashMap<String, &HashMap<String, Value>> = older_with_idx
                            .iter()
                            .filter_map(|(r, idx)| idx.as_ref().map(|m| (r.version(), m)))
                            .collect();
                        let readers: Vec<LibraryReader> = older_with_idx
                            .iter()
                            .map(|(r, _)| LibraryReader {
                                path: r.path.clone(),
                                file_size: r.file_size,
                                header: r.header,
                                index: r.index.clone(),
                            })
                            .collect();
                        for key in candidates {
                            if cancel.is_cancelled() {
                                return Err("cancelled".to_string());
                            }
                            let (matched, entry_opt, _errs) = delta::find_entry(
                                &manifest,
                                &key,
                                &readers,
                                &zstd_decompress_module,
                            );
                            if let Some(matched_ver) = matched
                                && let Some(raw_ent) = entry_opt
                                && let Some(h) = manifest.hashes.get(&key)
                                && let Some((lib_ent, idx_val, ps_in)) = delta_entry_to_lib(
                                    raw_ent,
                                    h,
                                    idx_by_ver.get(&matched_ver).copied(),
                                )
                            {
                                if let Some(ps) = ps_in {
                                    ps_inputs_map.insert(key.clone(), ps);
                                }
                                index_map.insert(key.clone(), idx_val);
                                lib_entries.push(lib_ent);
                                done_keys.insert(key);
                            }
                        }
                    }
                }
            }
        }

        // 5. Translate & finish remaining shaders on a SINGLE Rayon pool, streaming each
        //    finished shader straight into a `.rb` shard and storing only `FileSlice` references.
        let remaining: Vec<ShaderJobEntry> = ordered
            .iter()
            .filter(|j| !done_keys.contains(&j.key))
            .cloned()
            .collect();
        let reused_count = done_keys.len();

        if !remaining.is_empty() {
            let work_root = out_dir.join(format!(".work_{}", std::process::id()));
            let _ = fs::remove_dir_all(&work_root);
            fs::create_dir_all(&work_root)
                .map_err(|e| format!("create work dir {}: {e}", work_root.display()))?;
            let _work_guard = TempDirGuard(work_root.clone());

            let batch_size = self.config.batch_size.max(1);
            let prepared_map: Mutex<HashMap<String, PreparedJob>> = Mutex::new(HashMap::new());
            let xlate_err_map: Mutex<HashMap<String, String>> = Mutex::new(HashMap::new());
            let shard_state = Mutex::new(ShardWriterState::new(shard_dir.clone()));
            let lib_entries_mtx = Mutex::new(lib_entries);
            let index_mtx = Mutex::new(index_map);
            let done_counter = std::sync::atomic::AtomicUsize::new(0);

            let pipe_cfg = PipelineConfig {
                workers: req.jobs.max(1),
                cancel: cancel.arc_flag(),
                validator: Arc::clone(&validator),
                compressor: Arc::clone(&compressor),
                progress: Arc::new(NoopProgressSink),
            };

            let pipe_res = run_two_phase_pipeline_streaming(
                &remaining,
                &pipe_cfg,
                &ps_inputs_map,
                |phase_jobs| {
                    let mut handles: HashMap<String, File> = HashMap::new();
                    let mut prep_guard = prepared_map.lock().unwrap_or_else(|e| e.into_inner());
                    let mut err_guard = xlate_err_map.lock().unwrap_or_else(|e| e.into_inner());
                    for (chunk_idx, chunk) in phase_jobs.chunks(batch_size).enumerate() {
                        if cancel.is_cancelled() {
                            return Err(ShaderChainError::Cancelled);
                        }
                        let mut batch_jobs = Vec::with_capacity(chunk.len());
                        for entry in chunk {
                            let Some((pkg_path, offsets)) = pkg_indices.get(&entry.source_file)
                            else {
                                err_guard.insert(
                                    entry.key.clone(),
                                    format!("missing package {}", entry.source_file),
                                );
                                continue;
                            };
                            let Some(&(rec_off, rec_len)) = offsets.get(entry.record_index) else {
                                err_guard.insert(
                                    entry.key.clone(),
                                    format!("record {} out of range", entry.record_index),
                                );
                                continue;
                            };
                            let rec = read_btcd_record_cached(
                                &mut handles,
                                &entry.source_file,
                                pkg_path,
                                rec_off,
                                rec_len,
                            )
                            .map_err(ShaderChainError::Format)?;
                            let ExtractedShader {
                                code,
                                c1,
                                early_z,
                                arch,
                                nvn2_cs,
                                tf,
                            } = extract_code_and_c1(&entry.key, &rec, entry.stage)
                                .map_err(ShaderChainError::Format)?;
                            let tess_modes = if entry.stage == Stage::Tes
                                && rec.windows(4).any(|w| w == CTL_MAGIC_BYTES)
                            {
                                tess_mode_read(&rec)
                            } else {
                                None
                            };
                            let code_path = work_root.join(format!("{}.bin", entry.key));
                            fs::write(&code_path, &code)?;
                            let fact = facts.get(&entry.key).cloned();
                            batch_jobs.push(build_shader_job(
                                &entry.key,
                                entry.stage,
                                code_path.clone(),
                                &c1,
                                arch.as_deref(),
                                nvn2_cs,
                                tf.as_ref(),
                                early_z,
                                fact.as_ref(),
                                &HashMap::new(),
                            ));
                            prep_guard.insert(
                                entry.key.clone(),
                                PreparedJob {
                                    code_path,
                                    c1,
                                    early_z,
                                    arch,
                                    nvn2_cs,
                                    tf,
                                    tess_modes,
                                    fact,
                                },
                            );
                        }
                        if !batch_jobs.is_empty() {
                            let tag = format!("p_{chunk_idx}_{}", chunk[0].key);
                            let out = translator
                                .translate_batch(&batch_jobs, &work_root, &tag)
                                .map_err(ShaderChainError::Format)?;
                            if out.return_code != 0 && out.return_code != 1 {
                                return Err(ShaderChainError::Format(format!(
                                    "translator failed with exit code {} on batch {tag}: {}",
                                    out.return_code,
                                    out.log.lines().last().unwrap_or("")
                                )));
                            }
                            for (k, v) in parse_xlate_errors(&out.log) {
                                err_guard.insert(k, v);
                            }
                        }
                    }
                    Ok(())
                },
                |job, ps_snapshot, val_ctx| {
                    let key = &job.key;
                    let res = (|| -> Result<FinishOutcome, ShaderChainError> {
                        if let Some(err_msg) = xlate_err_map
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(key)
                            .cloned()
                        {
                            return Ok(FinishOutcome::NeedsFallback {
                                reason: format!("translation failed: {err_msg}"),
                            });
                        }
                        let prep_opt = prepared_map
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(key);
                        let Some(prep) = prep_opt else {
                            return Ok(FinishOutcome::NeedsFallback {
                                reason: "missing prepared shader job".to_string(),
                            });
                        };
                        let spv_path = work_root.join(format!("{key}.spv"));
                        if !spv_path.is_file() {
                            return Ok(FinishOutcome::NeedsFallback {
                                reason: "translator did not produce .spv output".to_string(),
                            });
                        }
                        let spirv = fs::read(&spv_path)?;
                        let tres = read_translator_res(&work_root.join(format!("{key}.res.json")));
                        let (local, shared) = fact_local_and_shared(prep.fact.as_ref());
                        let paired_ps_keys: Vec<String> = pairs
                            .get(key)
                            .map(|s| s.iter().cloned().collect())
                            .unwrap_or_default();
                        let fin_in = FinishInput {
                            key: key.clone(),
                            stage: job.stage,
                            spirv,
                            c1: prep.c1.clone(),
                            res: tres,
                            local,
                            shared,
                            early_fragment_tests: prep.early_z,
                            has_tf: prep.tf.is_some(),
                            no_facts: prep.fact.is_none(),
                            dual_want: false,
                            tess_modes: prep.tess_modes,
                            mesh_prim_locs: Vec::new(),
                            paired_ps_keys,
                            known_attr_locs: HashSet::new(),
                        };
                        let outcome = finish_shader(
                            &fin_in,
                            ps_snapshot,
                            compressor.as_ref(),
                            val_ctx,
                            validator.as_ref(),
                        )?;
                        match outcome {
                            FinishOutcome::NeedsIntRetranslate { locations } => {
                                let mut extra_attr = HashMap::new();
                                for loc in &locations {
                                    extra_attr.insert(*loc, json!({"type": "uint"}));
                                }
                                let retry_dir = work_root.join(format!("int_{key}"));
                                let retry_job = build_shader_job(
                                    key,
                                    job.stage,
                                    prep.code_path.clone(),
                                    &prep.c1,
                                    prep.arch.as_deref(),
                                    prep.nvn2_cs,
                                    prep.tf.as_ref(),
                                    prep.early_z,
                                    prep.fact.as_ref(),
                                    &extra_attr,
                                );
                                let retry_out = translator.translate_batch(
                                    &[retry_job],
                                    &retry_dir,
                                    &format!("int_{key}"),
                                );
                                let outcome = match retry_out {
                                    Ok(out) if out.return_code == 0 || out.return_code == 1 => {
                                        let retry_spv_path = retry_dir.join(format!("{key}.spv"));
                                        if !retry_spv_path.is_file() {
                                            Ok(FinishOutcome::NeedsFallback {
                                                reason: "int retranslate produced no .spv"
                                                    .to_string(),
                                            })
                                        } else {
                                            let retry_spv = fs::read(&retry_spv_path)?;
                                            let retry_res = read_translator_res(
                                                &retry_dir.join(format!("{key}.res.json")),
                                            );
                                            let mut fin_retry = fin_in;
                                            fin_retry.spirv = retry_spv;
                                            fin_retry.res = retry_res;
                                            fin_retry.known_attr_locs =
                                                locations.into_iter().collect();
                                            finish_shader(
                                                &fin_retry,
                                                ps_snapshot,
                                                compressor.as_ref(),
                                                val_ctx,
                                                validator.as_ref(),
                                            )
                                        }
                                    }
                                    Ok(out) => Ok(FinishOutcome::NeedsFallback {
                                        reason: format!(
                                            "int retranslate failed (rc={})",
                                            out.return_code
                                        ),
                                    }),
                                    Err(msg) => Ok(FinishOutcome::NeedsFallback {
                                        reason: format!("int retranslate error: {msg}"),
                                    }),
                                };
                                let _ = fs::remove_dir_all(&retry_dir);
                                outcome
                            }
                            other => Ok(other),
                        }
                    })();

                    let n = done_counter.fetch_add(1, Ordering::Relaxed) + 1;
                    sink.emit(
                        &BuildEvent::new("shader_build", "translate", elapsed())
                            .with_progress((reused_count + n) as u64, total as u64)
                            .with_pack(&req.title_id, &out_dir_str),
                    );
                    res
                },
                |key, outcome| {
                    match outcome {
                        FinishOutcome::Done(fs) => {
                            let ptag = pair_tags.get(&key).and_then(Clone::clone);
                            let (lib_ent, idx_val) = shard_state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .append_finished(*fs, &stamp, ptag)?;
                            lib_entries_mtx
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push(lib_ent);
                            index_mtx
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(key, idx_val);
                        }
                        FinishOutcome::NeedsFallback { reason } => {
                            sink.emit(
                                &BuildEvent::new("shader_build", "warning", elapsed())
                                    .with_message(format!("{key}: {reason}"))
                                    .with_pack(&req.title_id, &out_dir_str),
                            );
                        }
                        FinishOutcome::NeedsIntRetranslate { locations } => {
                            sink.emit(
                                &BuildEvent::new("shader_build", "warning", elapsed())
                                    .with_message(format!(
                                        "{key}: unresolved integer attrs {locations:?}"
                                    ))
                                    .with_pack(&req.title_id, &out_dir_str),
                            );
                        }
                    }
                    Ok(())
                },
            );

            shard_state
                .into_inner()
                .unwrap_or_else(|e| e.into_inner())
                .flush()
                .map_err(|e| e.to_string())?;
            pipe_res.map_err(|e| match e {
                ShaderChainError::Cancelled => "cancelled".to_string(),
                other => other.to_string(),
            })?;
            lib_entries = lib_entries_mtx
                .into_inner()
                .unwrap_or_else(|e| e.into_inner());
            index_map = index_mtx.into_inner().unwrap_or_else(|e| e.into_inner());
        }

        if cancel.is_cancelled() {
            return Err("cancelled".to_string());
        }
        if lib_entries.is_empty() {
            return Err("no shaders compiled successfully into dmsh_vk.lib".to_string());
        }

        // 6. 2-pass streaming dmsh_vk.lib (with optional pre-rename verify_library) + streaming
        //    index.json + inputs.tsv.
        fs::create_dir_all(&out_dir).map_err(|e| format!("create {}: {e}", out_dir.display()))?;
        let lib_path = out_dir.join(DMSH_VK_LIB_FILE);
        let meta =
            LibraryHeaderMeta::new_default(&chain, &vk_chain, &req.title_id, &inputs_digest, &abi);
        sink.emit(
            &BuildEvent::new("shader_build", "write_library", elapsed())
                .with_progress(lib_entries.len() as u64, total as u64)
                .with_pack(&req.title_id, &out_dir_str),
        );

        let check_val_lib: Option<Arc<SpirvValLib>> = if self.config.check_library {
            match validator.as_ref() {
                ValidatorMode::Library(lib) => Some(Arc::clone(lib)),
                ValidatorMode::Disabled | ValidatorMode::LazyFallback { .. } => {
                    if let Some(ref p) = self.config.spirv_val_lib {
                        Some(Arc::new(SpirvValLib::load(p).map_err(|e| e.to_string())?))
                    } else {
                        None
                    }
                }
            }
        } else {
            None
        };

        let pre_check = |tmp_lib: &Path| -> Result<(), ShaderChainError> {
            let problems = match check_val_lib.as_ref() {
                Some(lib) => {
                    let lib = Arc::clone(lib);
                    verify_library_with_cancel(
                        tmp_lib,
                        zstd_decompress_module,
                        Some(move |bytes: &[u8]| {
                            let ctx = lib.create_context().map_err(|e| e.to_string())?;
                            ctx.validate(bytes)
                        }),
                        Some(cancel.as_atomic()),
                    )?
                }
                None => verify_library_with_cancel(
                    tmp_lib,
                    zstd_decompress_module,
                    None::<fn(&[u8]) -> Result<(), String>>,
                    Some(cancel.as_atomic()),
                )?,
            };
            if !problems.is_empty() {
                return Err(ShaderChainError::Format(format!(
                    "dmsh_vk.lib check failed ({} problem(s)): {}",
                    problems.len(),
                    problems
                        .iter()
                        .take(3)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("; ")
                )));
            }
            Ok(())
        };

        let (_size, entry_count, mod_count) = write_library_with_check(
            &lib_path,
            &meta,
            lib_entries,
            Some(cancel.as_atomic()),
            self.config.check_library.then_some(&pre_check),
        )
        .map_err(|e| match e {
            ShaderChainError::Cancelled => "cancelled".to_string(),
            other => other.to_string(),
        })?;

        let index_path = out_dir.join("index.json");
        sink.emit(
            &BuildEvent::new("shader_build", "index", elapsed())
                .with_progress(entry_count as u64, total as u64)
                .with_pack(&req.title_id, &out_dir_str),
        );
        write_index_json_with_cancel(
            &index_path,
            &chain,
            &vk_chain,
            &req.title_id,
            &inputs_digest,
            index_map.iter().map(|(k, v)| (k.as_str(), v)),
            Some(cancel.as_atomic()),
        )
        .map_err(|e| match e {
            ShaderChainError::Cancelled => "cancelled".to_string(),
            other => other.to_string(),
        })?;

        let inputs_tsv = format!(
            "game\t{}\nchain\t{chain}\nvk_chain\t{vk_chain}\nabi\t{abi}\ninputs\t{inputs_digest}\nentries\t{entry_count}\nmodules\t{mod_count}\nreused\t{reused_count}\n",
            req.title_id
        );
        atomic_write_bytes(&out_dir.join("inputs.tsv"), inputs_tsv.as_bytes())
            .map_err(|e| format!("write inputs.tsv: {e}"))?;

        sink.emit(
            &BuildEvent::new("shader_build", "done", elapsed())
                .with_progress(entry_count as u64, total as u64)
                .with_pack(&req.title_id, &out_dir_str)
                .with_message(format!(
                    "dmsh_vk.lib ready (entries={entry_count}, modules={mod_count}, reused={reused_count})"
                )),
        );

        Ok(ShaderChainOutput {
            pack_rel_path: format!("shaders/v-{vk_chain}"),
            chain_id: vk_chain,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_define_parser_reads_chain_and_abi() {
        let dir = std::env::temp_dir().join(format!("pn_hdr_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let hdr = dir.join("dmsh_chain_vk.h");
        fs::write(
            &hdr,
            "// generated\n#define DMSH_VK_CHAIN \"a68af3084ab9\"\n#define DMSH_VK_ABI \"288a138fa7d1\"\n",
        )
        .unwrap();
        assert_eq!(
            parse_header_define(&hdr, "DMSH_VK_CHAIN").as_deref(),
            Some("a68af3084ab9")
        );
        assert_eq!(
            parse_header_define(&hdr, "DMSH_VK_ABI").as_deref(),
            Some("288a138fa7d1")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_chain_ids_fails_closed_when_missing() {
        let cfg = ShaderChainConfig::default();
        let err = resolve_chain_ids(&cfg).unwrap_err();
        assert!(err.contains("DMSH_CHAIN"), "unexpected err: {err}");

        let partial = ShaderChainConfig {
            chain_id: Some("aaaaaaaaaaaa".to_string()),
            ..Default::default()
        };
        let err2 = resolve_chain_ids(&partial).unwrap_err();
        assert!(err2.contains("DMSH_VK_CHAIN"), "unexpected err: {err2}");

        let partial2 = ShaderChainConfig {
            chain_id: Some("aaaaaaaaaaaa".to_string()),
            vk_chain_id: Some("bbbbbbbbbbbb".to_string()),
            ..Default::default()
        };
        let err3 = resolve_chain_ids(&partial2).unwrap_err();
        assert!(err3.contains("DMSH_VK_ABI"), "unexpected err: {err3}");
    }

    #[test]
    fn package_filename_and_title_id_reject_path_traversal() {
        assert!(validate_pkg_filename("vs_other.bin").is_ok());
        assert!(validate_pkg_filename("ps_01.bin").is_ok());
        for bad in [
            "",
            ".",
            "..",
            "../vs.bin",
            "sub/vs.bin",
            "sub\\vs.bin",
            "C:vs.bin",
            "vs.txt",
            "vs.bin\0x",
        ] {
            assert!(
                validate_pkg_filename(bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }
        assert!(validate_title_id("0100000000000000").is_ok());
        for bad in ["", ".", "..", "../tid", "a/b", "a\\b", "c:tid", "a\0b"] {
            assert!(
                validate_title_id(bad).is_err(),
                "expected rejection for title_id {bad:?}"
            );
        }
    }

    #[test]
    fn validator_mode_respects_no_val_and_env_lazy_fallback() {
        let cfg = ShaderChainConfig {
            no_val: true,
            spirv_val_lib: Some(PathBuf::from("missing.so")),
            ..Default::default()
        };
        assert!(matches!(
            resolve_validator_mode(&cfg),
            Ok(ValidatorMode::Disabled)
        ));

        let mut env_flags = BTreeMap::new();
        env_flags.insert("DMSH_VK_NO_VAL".to_string(), "1".to_string());
        let lazy_cfg = ShaderChainConfig {
            no_val: false,
            spirv_val_lib: Some(PathBuf::from("missing.so")),
            env_flags,
            ..Default::default()
        };
        assert!(matches!(
            resolve_validator_mode(&lazy_cfg),
            Ok(ValidatorMode::LazyFallback { .. })
        ));
    }

    #[test]
    fn next_shard_seq_continues_from_existing_shards() {
        let dir = std::env::temp_dir().join(format!("pn_shard_seq_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(next_shard_seq(&dir), 0);
        fs::write(dir.join("b_0000.rb"), b"").unwrap();
        fs::write(dir.join("b_0003.rb"), b"").unwrap();
        assert_eq!(next_shard_seq(&dir), 4);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn nvn1_cs_nonzero_header_padding_fails_loudly() {
        let mut code = vec![0u8; 0x120];
        code[0..4].copy_from_slice(&[0x79, 0x56, 0x34, 0x12]);
        code[0x40] = 0xAA; // non-zero in +0x30..+0x100
        let ctl = vec![0u8; 0x880];
        let mut rec = vec![0u8; 0x38];
        rec[0..8].copy_from_slice(b"BTCDBTCD");
        rec[0x28..0x2c].copy_from_slice(&(ctl.len() as u32).to_le_bytes());
        rec[0x2c..0x30].copy_from_slice(&(code.len() as u32).to_le_bytes());
        rec.extend_from_slice(&code);
        rec.extend_from_slice(&ctl);
        let err = extract_code_and_c1("0000000000000001", &rec, Stage::Cs)
            .err()
            .expect("expected error for non-zero CS header padding");
        assert!(err.contains("not all zero"), "unexpected err: {err}");
    }

    #[test]
    fn nvn2_inst_len_and_cs_descriptors_match_dmsh_ampere() {
        let mut code = vec![0u8; 0x200];
        code[0..8].copy_from_slice(b"NVN2CODE");
        code[0x100..0x104].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        let mut ctl = vec![0u8; 0xc0];
        ctl[0..4].copy_from_slice(&[0x34, 0x12, 0x76, 0x98]);
        ctl[4..8].copy_from_slice(&0xc9u32.to_le_bytes());
        ctl[0x38..0x3c].copy_from_slice(&0xc0u32.to_le_bytes()); // inst_len < c1_start
        ctl[0x40..0x44].copy_from_slice(&0x100u32.to_le_bytes()); // c1_start
        ctl[0x44..0x48].copy_from_slice(&0x200u32.to_le_bytes()); // c1_end
        ctl[0xa9] = 4;
        ctl[0xb1] = 2;
        ctl[0xb2] = 3;
        ctl[0xb3] = 5;
        ctl[0xb4] = 1;
        ctl[0xb5] = 2;
        ctl[0xba..0xbc].copy_from_slice(&0x400u16.to_le_bytes());
        let mut rec = vec![0u8; 0x38];
        rec[0..8].copy_from_slice(b"BTCDBTCD");
        rec[0x28..0x2c].copy_from_slice(&(ctl.len() as u32).to_le_bytes());
        rec[0x2c..0x30].copy_from_slice(&(code.len() as u32).to_le_bytes());
        rec.extend_from_slice(&code);
        rec.extend_from_slice(&ctl);
        let ex = extract_code_and_c1("0000000000000002", &rec, Stage::Cs).unwrap();
        assert_eq!(ex.code.len(), 0xc0);
        assert_eq!(ex.c1.len(), 0x100);
        assert_eq!(&ex.c1[0..4], &[0xDE, 0xAD, 0xBE, 0xEF]);
        assert_eq!(ex.arch.as_deref(), Some("sm86"));
        assert_eq!(ex.nvn2_cs, Some([2, 3, 5, 0x400, 16, 1, 2]));
    }
}
