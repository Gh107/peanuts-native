// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Real `ShaderChainRunner` implementation backed by `crates/shader-chain`:
//! `pipeline` (`run_two_phase_pipeline` + in-process `spv-passes`), `xlate`
//! (`libdmsh_xlate` + `libSPIRV-Tools-shared` + `DMSH_VK_NO_VAL=1` lazy fallback),
//! `shard` (resumable CRC32-framed `DMVKBAT1` v2 `.rb` shards), `delta` (`vk_delta.tsv`
//! reuse across cached libraries), and `library` (2-pass streaming `dmsh_vk.lib` + `index.json`).
//!
//! Uses `RawCompressor` (`DMSH_VK_CODEC_RAW`) by default because `third_party/zstd/`
//! only vendors the decompressor (`zstddeclib.c`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use shader_chain::abi::{DMSH_VK_ABI_REV, DMSH_VK_LIB_FILE, Stage, abi_digest, parse_key};
use shader_chain::delta::{self, MANIFEST, Manifest};
use shader_chain::error::ShaderChainError;
use shader_chain::job::{
    CTL_MAGIC_BYTES, ShaderJob, ShaderJobEntry, early_fragment_tests, is_nvn2_ctl, order_jobs,
    pairs_tag, partition_phases, split_btcd_record, tess_mode_read,
};
use shader_chain::library::{
    BlobSource, LibraryEntryInput, LibraryHeaderMeta, LibraryReader, ModuleWriteSpec,
    verify_library, write_index_json, write_library,
};
use shader_chain::pipeline::{
    FinishInput, FinishOutcome, FinishedShader, NoopProgressSink, PipelineConfig, RawCompressor,
    TranslatorRes, finish_shader, run_two_phase_pipeline,
};
use shader_chain::shard::{
    SHARD_CHUNK, ShardAppender, ShardHead, ShardIndex, ShardStamp, ShardWriteItem,
};
use shader_chain::xlate::{SpirvValLib, ValidatorMode, XlateLib, XlateOutput};
use shader_split::tsv::parse_shader_map;

use crate::events::{BuildEvent, EventSink};
use crate::orchestrator::{CancelToken, ShaderChainOutput, ShaderChainRequest, ShaderChainRunner};
use crate::pack_tsv::atomic_write_bytes;

const DEFAULT_BATCH_SIZE: usize = 64;
const DEFAULT_XLATE_JOBS: usize = 1;
const FALLBACK_CHAIN_ID: &str = "000000000000";
const FALLBACK_ABI_ID: &str = "000000000000";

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

    /// Stable stamp identifying translator flags/version for shard cache invalidation.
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

/// Real translator backed by `shader_chain::xlate::XlateLib` (`libdmsh_xlate`).
pub struct XlateLibTranslator {
    lib: Arc<XlateLib>,
    gate: XlateGate,
    stamp: String,
}

impl XlateLibTranslator {
    pub fn load(path: &Path, max_concurrent: usize) -> Result<Self, String> {
        let lib = XlateLib::load(path).map_err(|e| e.to_string())?;
        let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("lib");
        let len = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            lib: Arc::new(lib),
            gate: XlateGate::new(max_concurrent),
            stamp: format!("xlate:{fname}:{len}"),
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
    /// Builds configuration from process environment (`XLATE`, `SPIRV_VAL`, `DMSH_VK_NO_VAL`, `DMSH_VK_CACHE`).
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
        if let Ok(nv) = std::env::var("DMSH_VK_NO_VAL") {
            cfg.env_flags.insert("DMSH_VK_NO_VAL".to_string(), nv);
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

fn resolve_chain_ids(cfg: &ShaderChainConfig) -> (String, String, String) {
    let header_dir = cfg.repo_root.as_deref().map(|r| r.join("engine/gfx/nvn"));
    let chain = cfg
        .chain_id
        .clone()
        .or_else(|| {
            header_dir
                .as_deref()
                .and_then(|d| parse_header_define(&d.join("dmsh_chain.h"), "DMSH_CHAIN"))
        })
        .unwrap_or_else(|| FALLBACK_CHAIN_ID.to_string());
    let vk_chain = cfg
        .vk_chain_id
        .clone()
        .or_else(|| {
            header_dir
                .as_deref()
                .and_then(|d| parse_header_define(&d.join("dmsh_chain_vk.h"), "DMSH_VK_CHAIN"))
        })
        .unwrap_or_else(|| FALLBACK_CHAIN_ID.to_string());
    let abi = cfg
        .abi_id
        .clone()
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
        .unwrap_or_else(|| FALLBACK_ABI_ID.to_string());
    (chain, vk_chain, abi)
}

fn is_env_truthy(val: &str) -> bool {
    matches!(
        val.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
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
/// without holding record payloads in RAM.
fn index_btcd_file(path: &Path) -> Result<Vec<(u64, u64)>, String> {
    let mut f = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let file_len = f
        .metadata()
        .map_err(|e| format!("stat {}: {e}", path.display()))?
        .len();
    let mut offsets = Vec::new();
    let mut pos = 0u64;
    let mut hdr = [0u8; 0x38];
    while pos < file_len {
        if pos + 0x38 > file_len {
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
        if pos.saturating_add(rec_len) > file_len {
            return Err(format!(
                "{}: record at {pos} ({rec_len} bytes) exceeds file size {file_len}",
                path.display()
            ));
        }
        offsets.push((pos, rec_len));
        pos += rec_len;
    }
    Ok(offsets)
}

fn read_btcd_record(path: &Path, offset: u64, len: u64) -> Result<Vec<u8>, String> {
    let mut f = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    f.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("seek {}: {e}", path.display()))?;
    let mut buf = vec![0u8; len as usize];
    f.read_exact(&mut buf)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    Ok(buf)
}

struct ExtractedShader {
    code: Vec<u8>,
    c1: Vec<u8>,
    early_z: bool,
    arch: Option<String>,
}

fn extract_code_and_c1(rec: &[u8], stage: Stage) -> Result<ExtractedShader, String> {
    let (code_raw, ctl) =
        split_btcd_record(rec).ok_or_else(|| "invalid BTCDBTCD record".to_string())?;
    if is_nvn2_ctl(ctl) {
        if ctl.len() < 0x48 {
            return Err("truncated NVN2 control section".to_string());
        }
        let c1_start = u32::from_le_bytes(ctl[0x40..0x44].try_into().unwrap()) as usize;
        let c1_end = u32::from_le_bytes(ctl[0x44..0x48].try_into().unwrap()) as usize;
        let c1 = if c1_start <= c1_end && c1_end <= code_raw.len() {
            code_raw[c1_start..c1_end].to_vec()
        } else {
            Vec::new()
        };
        let code = if c1_start > 0 && c1_start <= code_raw.len() {
            code_raw[..c1_start].to_vec()
        } else {
            code_raw.to_vec()
        };
        return Ok(ExtractedShader {
            code,
            c1,
            early_z: false,
            arch: Some("sm86".to_string()),
        });
    }

    let (c1, early_z) = if ctl.len() >= 0x708 {
        let c1o = u32::from_le_bytes(ctl[0x700..0x704].try_into().unwrap()) as usize;
        let c1t = u32::from_le_bytes(ctl[0x704..0x708].try_into().unwrap()) as usize;
        let c1 = if c1o <= c1t && c1t <= code_raw.len() {
            code_raw[c1o..c1t].to_vec()
        } else {
            Vec::new()
        };
        let after_hdr = if stage != Stage::Cs && code_raw.len() > 0x30 {
            &code_raw[0x30..]
        } else if stage == Stage::Cs
            && code_raw.len() > 0x100
            && code_raw.starts_with(&[0x79, 0x56, 0x34, 0x12])
        {
            &code_raw[0x100..]
        } else {
            code_raw
        };
        let ez = stage == Stage::Fs && early_fragment_tests(ctl, after_hdr);
        (c1, ez)
    } else {
        (Vec::new(), false)
    };

    let code = if stage != Stage::Cs && code_raw.len() > 0x30 {
        code_raw[0x30..].to_vec()
    } else if stage == Stage::Cs
        && code_raw.starts_with(&[0x79, 0x56, 0x34, 0x12])
        && code_raw.len() > 0x100
    {
        code_raw[0x100..].to_vec()
    } else {
        code_raw.to_vec()
    };

    Ok(ExtractedShader {
        code,
        c1,
        early_z,
        arch: None,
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
    early_z: bool,
    fact: Option<&Value>,
    extra_attr: &HashMap<u32, Value>,
) -> ShaderJob {
    let mut job = ShaderJob::new_vulkan(key.to_string(), stage, code_path, c1);
    if let Some(a) = arch {
        job.arch = Some(a.to_string());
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

fn finished_to_shard_and_lib(
    fs: FinishedShader,
    stamp: &ShardStamp,
    pairs_tag: Option<String>,
) -> (ShardWriteItem, LibraryEntryInput, Value) {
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
        modules: mods_meta,
        reused: None,
    };
    let payloads: Vec<Vec<u8>> = fs.modules.iter().map(|m| m.stored.clone()).collect();
    let key_u64 = parse_key(&fs.key).unwrap_or(0);
    let lib_mods: Vec<ModuleWriteSpec> = fs
        .modules
        .into_iter()
        .map(|m| ModuleWriteSpec {
            variant: m.variant,
            decompressed_size: m.raw_size,
            codec: m.codec,
            payload: BlobSource::Bytes(m.stored),
        })
        .collect();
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
    (
        ShardWriteItem {
            head,
            module_payloads: payloads,
        },
        lib_entry,
        idx_val,
    )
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
        let len = m[2];
        modules.push(ModuleWriteSpec {
            variant: m[0] as u8,
            decompressed_size: m[1] as u32,
            codec: m[3] as u8,
            payload: BlobSource::FileSlice {
                path: loc.path.clone(),
                offset: mod_off,
                len,
            },
        });
        mod_off += len;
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

fn raw_entry_to_lib(
    raw: shader_chain::library::RawLibraryEntry,
    manifest_hash: &str,
) -> Option<(LibraryEntryInput, Value)> {
    let key_u64 = parse_key(&raw.key).ok()?;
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
    let idx_val = json!({
        "reused_delta": true,
        "entry_hash": manifest_hash,
    });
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
    ))
}

fn discover_delta_libraries(
    cache_root: Option<&Path>,
    current_vk_chain: &str,
) -> Vec<LibraryReader> {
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
        .filter_map(|(_, p)| LibraryReader::open(&p).ok())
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

fn raw_only_decompress(_bytes: &[u8], codec: u8) -> Result<Vec<u8>, ShaderChainError> {
    Err(ShaderChainError::Format(format!(
        "compressed codec {codec} requires external zstd decompressor"
    )))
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
    tess_modes: Option<[Option<u32>; 3]>,
    fact: Option<Value>,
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

        let (chain, vk_chain, abi) = resolve_chain_ids(&self.config);
        let out_dir = req.out_shaders_dir.join(format!("v-{vk_chain}"));
        let out_dir_str = out_dir.to_string_lossy().into_owned();
        let cache_root = self
            .config
            .shader_cache
            .as_deref()
            .map(|c| c.join(&req.title_id));
        let shard_dir = cache_root
            .as_deref()
            .map(|c| c.join(format!("v-{vk_chain}")).join("shards"))
            .unwrap_or_else(|| out_dir.join("shards"));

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
            if unique_rows.contains_key(&row.key) {
                continue;
            }
            let stage = Stage::from_short_name(row.stage.short())
                .ok_or_else(|| format!("unsupported shader stage {}", row.stage.short()))?;
            if !pkg_indices.contains_key(&row.package) {
                let p = pkg_dir.join(&row.package);
                if p.is_file() {
                    let idx = index_btcd_file(&p)?;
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
        let inputs_digest = compute_inputs_digest(&req.shader_pkg_dir, req.profile_dir.as_deref());
        let stamp = ShardStamp {
            vk_tools: format!("{vk_chain}+abi{DMSH_VK_ABI_REV}+{}", translator.stamp_id()),
            inputs: inputs_digest.clone(),
            raw: true,
            zstd_level: 0,
            validator: validator.version_id().to_string(),
        };

        let total = ordered.len();
        let mut lib_entries: Vec<LibraryEntryInput> = Vec::with_capacity(total);
        let mut index_map: BTreeMap<String, Value> = BTreeMap::new();
        let mut done_keys: HashSet<String> = HashSet::new();
        let mut ps_inputs_map: HashMap<String, BTreeSet<u32>> = HashMap::new();

        // 3. Resumable `.rb` shard cache lookup.
        sink.emit(
            &BuildEvent::new("shader_build", "shard_scan", elapsed())
                .with_progress(0, total as u64)
                .with_pack(&req.title_id, &out_dir_str),
        );
        let mut shard_index = ShardIndex::new();
        let cut = shard_index.refresh(&shard_dir, &stamp, &pair_tags, true);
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

        // 4. Optional delta manifest reuse from older cached libraries.
        if let Some(manifest) = load_delta_manifest(req.profile_dir.as_deref()) {
            let candidates = delta::reuse_candidates(
                Some(&manifest),
                &ordered.iter().map(|j| j.key.clone()).collect::<Vec<_>>(),
                &done_keys,
            );
            if !candidates.is_empty() {
                let older_libs = discover_delta_libraries(cache_root.as_deref(), &vk_chain);
                if !older_libs.is_empty() {
                    sink.emit(
                        &BuildEvent::new("shader_build", "delta", elapsed())
                            .with_pack(&req.title_id, &out_dir_str)
                            .with_message(format!(
                                "checking {} delta candidates across {} libs",
                                candidates.len(),
                                older_libs.len()
                            )),
                    );
                    for key in candidates {
                        if cancel.is_cancelled() {
                            return Err("cancelled".to_string());
                        }
                        let (matched, entry_opt, _errs) =
                            delta::find_entry(&manifest, &key, &older_libs, &raw_only_decompress);
                        if matched.is_some()
                            && let Some(raw_ent) = entry_opt
                            && let Some(h) = manifest.hashes.get(&key)
                            && let Some((lib_ent, idx_val)) = raw_entry_to_lib(raw_ent, h)
                        {
                            index_map.insert(key.clone(), idx_val);
                            lib_entries.push(lib_ent);
                            done_keys.insert(key);
                        }
                    }
                }
            }
        }

        // 5. Translate & finish remaining shaders (phase 1: non-VS, phase 2: VS).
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

            let (non_vs, vs) = partition_phases(&remaining);
            let batch_size = self.config.batch_size.max(1);
            let mut shard_seq = next_shard_seq(&shard_dir);
            let mut shard_buf: Vec<ShardWriteItem> = Vec::new();
            let mut flush_shards = |buf: &mut Vec<ShardWriteItem>| -> Result<(), String> {
                if buf.is_empty() {
                    return Ok(());
                }
                fs::create_dir_all(&shard_dir)
                    .map_err(|e| format!("create shard dir {}: {e}", shard_dir.display()))?;
                let shard_path = shard_dir.join(format!("b_{shard_seq:04}.rb"));
                shard_seq += 1;
                let (mut app, _) = ShardAppender::open(&shard_path).map_err(|e| e.to_string())?;
                for item in buf.drain(..) {
                    app.append(&item).map_err(|e| e.to_string())?;
                }
                app.flush().map_err(|e| e.to_string())?;
                Ok(())
            };

            let completed_new = AtomicUsize::new(0);
            for phase in [non_vs, vs] {
                if phase.is_empty() {
                    continue;
                }
                if cancel.is_cancelled() {
                    return Err("cancelled".to_string());
                }

                let mut prepared: HashMap<String, PreparedJob> =
                    HashMap::with_capacity(phase.len());
                let mut xlate_errors: HashMap<String, String> = HashMap::new();
                for (chunk_idx, chunk) in phase.chunks(batch_size).enumerate() {
                    if cancel.is_cancelled() {
                        return Err("cancelled".to_string());
                    }
                    let mut batch_jobs = Vec::with_capacity(chunk.len());
                    for entry in chunk {
                        let Some((pkg_path, offsets)) = pkg_indices.get(&entry.source_file) else {
                            xlate_errors.insert(
                                entry.key.clone(),
                                format!("missing package {}", entry.source_file),
                            );
                            continue;
                        };
                        let Some(&(rec_off, rec_len)) = offsets.get(entry.record_index) else {
                            xlate_errors.insert(
                                entry.key.clone(),
                                format!("record {} out of range", entry.record_index),
                            );
                            continue;
                        };
                        let rec = read_btcd_record(pkg_path, rec_off, rec_len)?;
                        let ExtractedShader {
                            code,
                            c1,
                            early_z,
                            arch,
                        } = extract_code_and_c1(&rec, entry.stage)?;
                        let tess_modes = if entry.stage == Stage::Tes
                            && rec.windows(4).any(|w| w == CTL_MAGIC_BYTES)
                        {
                            tess_mode_read(&rec)
                        } else {
                            None
                        };
                        let code_path = work_root.join(format!("{}.bin", entry.key));
                        fs::write(&code_path, &code)
                            .map_err(|e| format!("write {}: {e}", code_path.display()))?;
                        let fact = facts.get(&entry.key).cloned();
                        batch_jobs.push(build_shader_job(
                            &entry.key,
                            entry.stage,
                            code_path.clone(),
                            &c1,
                            arch.as_deref(),
                            early_z,
                            fact.as_ref(),
                            &HashMap::new(),
                        ));
                        prepared.insert(
                            entry.key.clone(),
                            PreparedJob {
                                code_path,
                                c1,
                                early_z,
                                arch,
                                tess_modes,
                                fact,
                            },
                        );
                    }
                    if !batch_jobs.is_empty() {
                        let tag = format!("p_{chunk_idx}_{}", chunk[0].key);
                        let out = translator.translate_batch(&batch_jobs, &work_root, &tag)?;
                        if out.return_code != 0 && out.return_code != 1 {
                            return Err(format!(
                                "translator failed with exit code {} on batch {tag}: {}",
                                out.return_code,
                                out.log.lines().last().unwrap_or("")
                            ));
                        }
                        for (k, v) in parse_xlate_errors(&out.log) {
                            xlate_errors.insert(k, v);
                        }
                    }
                }

                let ps_snapshot = &ps_inputs_map;
                let prepared_ref = &prepared;
                let xlate_err_ref = &xlate_errors;
                let pairs_ref = &pairs;
                let work_ref = &work_root;
                let val_ref = validator.as_ref();
                let translator_ref = translator.as_ref();
                let done_ref = &completed_new;
                let title_id = req.title_id.as_str();
                let out_str = out_dir_str.as_str();
                let compressor = RawCompressor;

                let pipe_cfg = PipelineConfig {
                    workers: req.jobs.max(1),
                    cancel: cancel.arc_flag(),
                    validator: Arc::clone(&validator),
                    compressor: Arc::new(RawCompressor),
                    progress: Arc::new(NoopProgressSink),
                };

                let phase_results = run_two_phase_pipeline(phase, &pipe_cfg, |job, _, val_ctx| {
                    let key = &job.key;
                    let res = (|| -> Result<FinishOutcome, ShaderChainError> {
                        if let Some(err_msg) = xlate_err_ref.get(key) {
                            return Ok(FinishOutcome::NeedsFallback {
                                reason: format!("translation failed: {err_msg}"),
                            });
                        }
                        let Some(prep) = prepared_ref.get(key) else {
                            return Ok(FinishOutcome::NeedsFallback {
                                reason: "missing prepared shader job".to_string(),
                            });
                        };
                        let spv_path = work_ref.join(format!("{key}.spv"));
                        if !spv_path.is_file() {
                            return Ok(FinishOutcome::NeedsFallback {
                                reason: "translator did not produce .spv output".to_string(),
                            });
                        }
                        let spirv = fs::read(&spv_path)?;
                        let tres = read_translator_res(&work_ref.join(format!("{key}.res.json")));
                        let (local, shared) = fact_local_and_shared(prep.fact.as_ref());
                        let paired_ps_keys: Vec<String> = pairs_ref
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
                            has_tf: false,
                            no_facts: prep.fact.is_none(),
                            dual_want: false,
                            tess_modes: prep.tess_modes,
                            mesh_prim_locs: Vec::new(),
                            paired_ps_keys: paired_ps_keys.clone(),
                            known_attr_locs: HashSet::new(),
                        };
                        let outcome =
                            finish_shader(&fin_in, ps_snapshot, &compressor, val_ctx, val_ref)?;
                        match outcome {
                            FinishOutcome::NeedsIntRetranslate { locations } => {
                                let mut extra_attr = HashMap::new();
                                for loc in &locations {
                                    extra_attr.insert(*loc, json!({"type": "uint"}));
                                }
                                let retry_dir = work_ref.join(format!("int_{key}"));
                                let retry_job = build_shader_job(
                                    key,
                                    job.stage,
                                    prep.code_path.clone(),
                                    &prep.c1,
                                    prep.arch.as_deref(),
                                    prep.early_z,
                                    prep.fact.as_ref(),
                                    &extra_attr,
                                );
                                match translator_ref.translate_batch(
                                    &[retry_job],
                                    &retry_dir,
                                    &format!("int_{key}"),
                                ) {
                                    Ok(out) if out.return_code == 0 || out.return_code == 1 => {
                                        let retry_spv_path = retry_dir.join(format!("{key}.spv"));
                                        if !retry_spv_path.is_file() {
                                            let _ = fs::remove_dir_all(&retry_dir);
                                            return Ok(FinishOutcome::NeedsFallback {
                                                reason: "int retranslate produced no .spv"
                                                    .to_string(),
                                            });
                                        }
                                        let retry_spv = fs::read(&retry_spv_path)?;
                                        let retry_res = read_translator_res(
                                            &retry_dir.join(format!("{key}.res.json")),
                                        );
                                        let _ = fs::remove_dir_all(&retry_dir);
                                        let mut fin_retry = fin_in;
                                        fin_retry.spirv = retry_spv;
                                        fin_retry.res = retry_res;
                                        fin_retry.known_attr_locs = locations.into_iter().collect();
                                        finish_shader(
                                            &fin_retry,
                                            ps_snapshot,
                                            &compressor,
                                            val_ctx,
                                            val_ref,
                                        )
                                    }
                                    Ok(out) => {
                                        let _ = fs::remove_dir_all(&retry_dir);
                                        Ok(FinishOutcome::NeedsFallback {
                                            reason: format!(
                                                "int retranslate failed (rc={})",
                                                out.return_code
                                            ),
                                        })
                                    }
                                    Err(msg) => {
                                        let _ = fs::remove_dir_all(&retry_dir);
                                        Ok(FinishOutcome::NeedsFallback {
                                            reason: format!("int retranslate error: {msg}"),
                                        })
                                    }
                                }
                            }
                            other => Ok(other),
                        }
                    })();

                    let n = done_ref.fetch_add(1, Ordering::Relaxed) + 1;
                    sink.emit(
                        &BuildEvent::new("shader_build", "translate", elapsed())
                            .with_progress((reused_count + n) as u64, total as u64)
                            .with_pack(title_id, out_str),
                    );
                    res
                })
                .map_err(|e| match e {
                    ShaderChainError::Cancelled => "cancelled".to_string(),
                    other => other.to_string(),
                })?;

                for (key, outcome) in phase_results {
                    match outcome {
                        FinishOutcome::Done(fs) => {
                            if let Some(ref ps_in) = fs.ps_inputs {
                                ps_inputs_map.insert(key.clone(), ps_in.clone());
                            }
                            let ptag = pair_tags.get(&key).and_then(Clone::clone);
                            let (shard_item, lib_ent, idx_val) =
                                finished_to_shard_and_lib(*fs, &stamp, ptag);
                            shard_buf.push(shard_item);
                            if shard_buf.len() >= SHARD_CHUNK {
                                flush_shards(&mut shard_buf)?;
                            }
                            lib_entries.push(lib_ent);
                            index_map.insert(key, idx_val);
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
                }
            }
            flush_shards(&mut shard_buf)?;
        }

        if cancel.is_cancelled() {
            return Err("cancelled".to_string());
        }
        if lib_entries.is_empty() {
            return Err("no shaders compiled successfully into dmsh_vk.lib".to_string());
        }

        // 6. 2-pass streaming dmsh_vk.lib + streaming index.json + inputs.tsv.
        fs::create_dir_all(&out_dir).map_err(|e| format!("create {}: {e}", out_dir.display()))?;
        let lib_path = out_dir.join(DMSH_VK_LIB_FILE);
        let meta =
            LibraryHeaderMeta::new_default(&chain, &vk_chain, &req.title_id, &inputs_digest, &abi);
        sink.emit(
            &BuildEvent::new("shader_build", "write_library", elapsed())
                .with_progress(lib_entries.len() as u64, total as u64)
                .with_pack(&req.title_id, &out_dir_str),
        );
        let (_size, entry_count, mod_count) =
            write_library(&lib_path, &meta, lib_entries, Some(cancel.as_atomic())).map_err(
                |e| match e {
                    ShaderChainError::Cancelled => "cancelled".to_string(),
                    other => other.to_string(),
                },
            )?;

        let index_path = out_dir.join("index.json");
        sink.emit(
            &BuildEvent::new("shader_build", "index", elapsed())
                .with_progress(entry_count as u64, total as u64)
                .with_pack(&req.title_id, &out_dir_str),
        );
        write_index_json(
            &index_path,
            &chain,
            &vk_chain,
            &req.title_id,
            &inputs_digest,
            index_map.iter().map(|(k, v)| (k.as_str(), v)),
        )
        .map_err(|e| e.to_string())?;

        let inputs_tsv = format!(
            "game\t{}\nchain\t{chain}\nvk_chain\t{vk_chain}\nabi\t{abi}\ninputs\t{inputs_digest}\nentries\t{entry_count}\nmodules\t{mod_count}\nreused\t{reused_count}\n",
            req.title_id
        );
        atomic_write_bytes(&out_dir.join("inputs.tsv"), inputs_tsv.as_bytes())
            .map_err(|e| format!("write inputs.tsv: {e}"))?;

        if self.config.check_library {
            let problems = match validator.as_ref() {
                ValidatorMode::Library(lib) => {
                    let lib = Arc::clone(lib);
                    verify_library(
                        &lib_path,
                        raw_only_decompress,
                        Some(move |bytes: &[u8]| {
                            let ctx = lib.create_context().map_err(|e| e.to_string())?;
                            ctx.validate(bytes)
                        }),
                    )
                }
                ValidatorMode::Disabled | ValidatorMode::LazyFallback { .. } => verify_library(
                    &lib_path,
                    raw_only_decompress,
                    None::<fn(&[u8]) -> Result<(), String>>,
                ),
            }
            .map_err(|e| e.to_string())?;
            if !problems.is_empty() {
                return Err(format!(
                    "dmsh_vk.lib check failed ({} problem(s)): {}",
                    problems.len(),
                    problems
                        .iter()
                        .take(3)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("; ")
                ));
            }
        }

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
}
