// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! End-to-end native build orchestrator supporting dump folders, `.nup`,
//! `.nsp`/`.xci`/`.nsz`/`.xcz` (via `pack-pipeline::import` / `archives::import`), multi-program collections,
//! overlapped code-rewrite + shader-split via `std::thread::scope`,
//! cooperative cancellation with cleanup, and a clean `ShaderChainRunner` seam
//! for `crates/shader-chain`.

use nx_romfs::nx::Package;
use std::collections::BTreeMap;
use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use archives::nup::NupReader;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::capability::{CapabilityMode, CapabilityReport, can_build};
use crate::events::{BuildEvent, EventSink};
use crate::import::{self, ImportOptions};
use crate::ops::{
    PACK_ENGINE_VERSION, compile_profile_file, nup_dlc_index, read_pack_module_bytes,
    rewrite_pack_modules, split_shaders_to_dir_with_profile,
};
use crate::pack_tsv::{
    PackManifest, atomic_write_bytes, compute_rewrite_keys, place_cheats, write_android_key,
};

#[derive(Debug, Error)]
pub enum BuildError {
    #[error("build cancelled")]
    Cancelled,
    #[error("invalid argument: {0}")]
    InvalidArg(String),
    #[error("unsupported build configuration: {0}")]
    Unsupported(String),
    #[error("import failed: {0}")]
    Import(#[from] import::ImportError),
    #[error("shader chain failed: {0}")]
    ShaderChain(String),
    #[error("pipeline error ({code}): {message}")]
    Pipeline { code: String, message: String },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl BuildError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::InvalidArg(_) => "invalid_arg",
            Self::Unsupported(_) => "unsupported",
            Self::Import(import::ImportError::Cancelled) => "cancelled",
            Self::Import(_) => "import_failed",
            Self::ShaderChain(_) => "shader_chain_failed",
            Self::Pipeline { .. } => "pipeline_failed",
            Self::Io(_) => "io",
        }
    }
}

/// Cooperative cancellation token shared across import, rewrite, split, and shader-chain steps.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }

    pub fn as_atomic(&self) -> &AtomicBool {
        &self.flag
    }

    pub fn arc_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.flag)
    }
}

/// Input to the shader-chain runner seam (implemented later by `crates/shader-chain`).
#[derive(Debug, Clone)]
pub struct ShaderChainRequest {
    pub title_id: String,
    pub shader_pkg_dir: PathBuf,
    pub out_shaders_dir: PathBuf,
    pub profile_dir: Option<PathBuf>,
    pub jobs: usize,
}

#[derive(Debug, Clone)]
pub struct ShaderChainOutput {
    /// Path relative to the pack root (e.g. `shaders/v-<chain>`).
    pub pack_rel_path: String,
    /// Shader chain identifier written to `pack.tsv` `chain` row.
    pub chain_id: String,
}

/// Trait seam decoupling `pack-pipeline` from `crates/shader-chain`.
pub trait ShaderChainRunner: Send + Sync {
    fn run(
        &self,
        req: &ShaderChainRequest,
        cancel: &CancelToken,
        sink: &dyn EventSink,
    ) -> Result<ShaderChainOutput, String>;
}

/// Optional hook for collecting/rewriting runtime-loaded NRO modules.
pub trait NroHook: Send + Sync {
    fn collect_and_rewrite(
        &self,
        title_id: &str,
        dump_path: &Path,
        pack_dir: &Path,
        cancel: &CancelToken,
    ) -> Result<Vec<String>, String>;
}

#[derive(Debug, Clone, Default)]
pub struct BuildRequest {
    pub input: PathBuf,
    pub out: Option<PathBuf>,
    pub keys: Option<PathBuf>,
    pub update: Option<u64>,
    pub jobs: usize,
    pub no_shaders: bool,
    pub any_version: bool,
    pub force_nup: bool,
    pub dry_run: bool,
    pub own_profile: bool,
    pub made_by: Option<String>,
    pub pnk: Option<PathBuf>,
    pub profile_dir: Option<PathBuf>,
    pub sdk_patches: Option<PathBuf>,
    pub repo_root: Option<PathBuf>,
    pub variant: Option<String>,
    pub env_flags: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildMemberResult {
    pub title_id: String,
    pub name: String,
    pub version: u64,
    pub program: u32,
    pub pack_path: PathBuf,
    pub capability: CapabilityReport,
    pub rewritten_modules: Vec<String>,
    pub cheats_copied: Vec<String>,
    pub nros: Vec<String>,
    pub shader_map_path: Option<PathBuf>,
    pub shader_chain: Option<String>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildSummary {
    pub ok: bool,
    pub dry_run: bool,
    pub total_elapsed_ms: u64,
    pub members: Vec<BuildMemberResult>,
}

#[derive(Debug, Clone)]
struct MemberSpec {
    title_id: String,
    app_id: String,
    name: String,
    version: u64,
    program: u32,
    nup_path: Option<PathBuf>,
    nup_selector: Option<String>,
}

/// Removes a file or directory ignoring missing entries.
fn cleanup_path(path: &Path) {
    if path.is_dir() {
        let _ = fs::remove_dir_all(path);
    } else if path.is_file() {
        let _ = fs::remove_file(path);
    }
}

/// `build` removes what it replaces, so it only takes a place that is free, an empty folder or a pack (it has a `pack.tsv`).
fn check_replaceable(path: &Path) -> Result<(), BuildError> {
    let free = !path.exists()
        || (path.is_dir()
            && (path.join("pack.tsv").is_file() || fs::read_dir(path)?.next().is_none()));
    if free {
        return Ok(());
    }
    Err(BuildError::InvalidArg(format!(
        "{} is not a pack and not empty, so it is not replaced: name another folder",
        path.display()
    )))
}

struct TempCleanup {
    paths: Vec<PathBuf>,
    disarm: bool,
}

impl TempCleanup {
    fn new() -> Self {
        Self {
            paths: Vec::new(),
            disarm: false,
        }
    }

    fn track(&mut self, p: PathBuf) {
        self.paths.push(p);
    }

    fn disarm(&mut self) {
        self.disarm = true;
    }
}

impl Drop for TempCleanup {
    fn drop(&mut self) {
        if !self.disarm {
            for p in &self.paths {
                cleanup_path(p);
            }
        }
    }
}

fn is_package_file(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("nsp" | "xci" | "nsz" | "xcz")
    )
}

fn is_nup_file(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("nup" | "nx")
    )
}

fn read_game_tsv_field(profile_dir: &Path, key: &str) -> Option<String> {
    let text = fs::read_to_string(profile_dir.join("game.tsv")).ok()?;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut cols = trimmed.split('\t');
        if cols.next() == Some(key) {
            return cols.next().map(|v| v.trim().to_string());
        }
    }
    None
}

fn normalize_title_id(s: &str) -> &str {
    let t = s.trim();
    t.strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t)
}

fn is_hex_title_id(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn profile_dir_matches_title(profile_dir: &Path, title_id: &str) -> bool {
    let want = normalize_title_id(title_id);
    if want.is_empty() || want.bytes().all(|b| b == b'0') {
        return true;
    }
    if let Some(tsv_tid) = read_game_tsv_field(profile_dir, "title_id")
        .map(|v| normalize_title_id(&v).to_string())
        .filter(|v| !v.is_empty())
    {
        return tsv_tid.eq_ignore_ascii_case(want);
    }
    match profile_dir.file_name().and_then(|n| n.to_str()) {
        Some(name) => {
            let norm = normalize_title_id(name);
            if is_hex_title_id(norm) {
                norm.eq_ignore_ascii_case(want)
            } else {
                // Honor a custom non-TID profile folder when game.tsv declares no conflicting title_id.
                true
            }
        }
        None => true,
    }
}

fn discover_profile_dir(req: &BuildRequest, title_id: &str) -> Option<PathBuf> {
    if let Some(ref p) = req.profile_dir
        && p.is_dir()
        && profile_dir_matches_title(p, title_id)
    {
        return Some(p.clone());
    }
    if let Some(ref root) = req.repo_root {
        let tid = normalize_title_id(title_id);
        if !is_hex_title_id(tid) || tid.bytes().all(|b| b == b'0') {
            return None;
        }
        let tid_up = tid.to_ascii_uppercase();
        let tid_lo = tid.to_ascii_lowercase();
        for rel in ["games", "dm/games"] {
            let base = root.join(rel);
            let cand = base.join(&tid_up);
            if cand.is_dir() {
                return Some(cand);
            }
            if tid_lo != tid_up {
                let cand_lo = base.join(&tid_lo);
                if cand_lo.is_dir() {
                    return Some(cand_lo);
                }
            }
        }
    }
    None
}

pub fn discover_dump_folder_version(dir: &Path, requested: Option<u64>) -> u64 {
    if let Some(v) = requested {
        return v;
    }
    let updates_dir = dir.join("updates");
    let mut best = 0u64;
    if let Ok(rd) = fs::read_dir(updates_dir) {
        for e in rd.flatten() {
            if e.path().is_dir()
                && let Some(v) = e.file_name().to_str().and_then(|s| s.parse::<u64>().ok())
            {
                best = best.max(v);
            }
        }
    }
    best
}

fn nup_split_mode(selector: Option<&str>) -> String {
    match selector.map(str::trim) {
        Some(sel) if !sel.is_empty() => format!("nup:{sel}"),
        _ => "nup".to_string(),
    }
}

fn discover_nup_aoc(nup_path: &Path, app_tid: u64) -> Vec<(u32, String)> {
    let Ok(file) = Package::open(nup_path) else {
        return Vec::new();
    };
    let Ok(nup) = NupReader::open(BufReader::new(file)) else {
        return Vec::new();
    };
    let fname = nup_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("game.nup");
    let mut best: BTreeMap<u64, (u64, u32)> = BTreeMap::new();
    for pkg in nup.packages() {
        if matches!(
            pkg.kind,
            archives::nup::NupPackageKind::Addon | archives::nup::NupPackageKind::AddonUpdate
        ) && pkg.romfs_dir != archives::nup::NUP_NONE
            && best
                .get(&pkg.title_id)
                .is_none_or(|cur| pkg.version > cur.1)
            && let Some(idx) = nup_dlc_index(pkg.title_id, app_tid)
        {
            best.insert(pkg.title_id, (idx, pkg.version));
        }
    }
    let mut out: Vec<(u32, String)> = best
        .into_iter()
        .map(|(tid, (idx, _))| (idx as u32, format!("{fname}:addon/{tid:016X}/romfs")))
        .collect();
    out.sort_by_key(|(idx, _)| *idx);
    out
}

fn discover_dir_aoc(dir: &Path, app_id: &str) -> Vec<(u32, String)> {
    let dlc_dir = dir.join("dlc");
    let Ok(rd) = fs::read_dir(&dlc_dir) else {
        return Vec::new();
    };
    let app_tid = u64::from_str_radix(app_id, 16).ok();
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let romfs = if p.join("romfs").is_dir() {
            format!("dlc/{name}/romfs")
        } else {
            format!("dlc/{name}")
        };
        let idx = app_tid
            .and_then(|app| {
                u64::from_str_radix(&name, 16)
                    .ok()
                    .and_then(|tid| nup_dlc_index(tid, app))
            })
            .or_else(|| name.parse::<u64>().ok());
        if let Some(i) = idx {
            out.push((i as u32, romfs));
        }
    }
    out.sort_by_key(|(idx, _)| *idx);
    out
}

fn discover_nup_members(
    nup_path: &Path,
    req: &BuildRequest,
) -> Result<Vec<MemberSpec>, BuildError> {
    let file = Package::open(nup_path)?;
    let nup = NupReader::open(BufReader::new(file)).map_err(|e| BuildError::Pipeline {
        code: "nup_open".into(),
        message: e.to_string(),
    })?;
    let base_pkg = nup
        .packages()
        .iter()
        .find(|p| p.kind == archives::nup::NupPackageKind::Base && p.program_index == 0)
        .or_else(|| {
            nup.packages()
                .iter()
                .find(|p| p.kind == archives::nup::NupPackageKind::Update && p.program_index == 0)
        })
        .ok_or_else(|| BuildError::Pipeline {
            code: "nup_empty".into(),
            message: "NUP contains no base or update package".into(),
        })?;
    let app_tid = base_pkg.title_id;
    let app_id = format!("{app_tid:016X}");
    let mut version = 0u64;
    for pkg in nup.packages() {
        if pkg.kind == archives::nup::NupPackageKind::Update
            && pkg.program_index == 0
            && pkg.version as u64 > version
            && req.update.is_none_or(|want| want == pkg.version as u64)
        {
            version = pkg.version as u64;
        }
    }
    if let Some(want) = req.update {
        version = want;
    }
    let p0_sel = if version > 0
        && nup.packages().iter().any(|p| {
            p.kind == archives::nup::NupPackageKind::Update
                && p.program_index == 0
                && p.version as u64 == version
        }) {
        format!("update/{version}")
    } else {
        "base".to_string()
    };
    let mut members = vec![MemberSpec {
        title_id: app_id.clone(),
        app_id: app_id.clone(),
        name: app_id.clone(),
        version,
        program: 0,
        nup_path: Some(nup_path.to_path_buf()),
        nup_selector: Some(p0_sel),
    }];

    // Multi-program packages in a single .nup (program_index > 0) become separate packs with
    // their own title ID and selector (`program/<p>/update/<v>` or `program/<p>/base`).
    let mut program_indices: std::collections::BTreeSet<u8> = std::collections::BTreeSet::new();
    for pkg in nup.packages() {
        if matches!(
            pkg.kind,
            archives::nup::NupPackageKind::Base | archives::nup::NupPackageKind::Update
        ) && pkg.program_index > 0
        {
            program_indices.insert(pkg.program_index);
        }
    }
    for prog_idx in program_indices {
        let best_upd = nup
            .packages()
            .iter()
            .filter(|p| {
                p.kind == archives::nup::NupPackageKind::Update && p.program_index == prog_idx
            })
            .filter(|p| req.update.is_none_or(|want| want == p.version as u64))
            .max_by_key(|p| p.version);
        let chosen = best_upd.or_else(|| {
            nup.packages().iter().find(|p| {
                p.kind == archives::nup::NupPackageKind::Base && p.program_index == prog_idx
            })
        });
        let Some(pkg) = chosen else { continue };
        let prog_ver = pkg.version as u64;
        let sel = if pkg.kind == archives::nup::NupPackageKind::Update && prog_ver > 0 {
            format!("program/{prog_idx}/update/{prog_ver}")
        } else {
            format!("program/{prog_idx}/base")
        };
        let p_tid = format!("{:016X}", pkg.title_id);
        members.push(MemberSpec {
            title_id: p_tid.clone(),
            app_id: app_id.clone(),
            name: p_tid,
            version: prog_ver,
            program: prog_idx as u32,
            nup_path: Some(nup_path.to_path_buf()),
            nup_selector: Some(sel),
        });
    }
    Ok(members)
}

fn default_pack_dir(input: &Path, title_id: &str, multi: bool, out_opt: Option<&Path>) -> PathBuf {
    match out_opt {
        Some(base) if multi => base.join(title_id),
        Some(base) => base.to_path_buf(),
        None => {
            let parent = input.parent().unwrap_or_else(|| Path::new("."));
            parent.join(format!("{title_id}-work")).join("android-pack")
        }
    }
}

pub fn find_dump_exefs_and_romfs(dir: &Path, version: u64) -> (PathBuf, PathBuf) {
    if version > 0 {
        let u = dir.join("updates").join(version.to_string());
        let exefs = if u.join("exefs").is_dir() {
            u.join("exefs")
        } else {
            dir.join("base/exefs")
        };
        let romfs = if u.join("romfs").is_dir() {
            u.join("romfs")
        } else {
            dir.join("base/romfs")
        };
        (exefs, romfs)
    } else {
        (dir.join("base/exefs"), dir.join("base/romfs"))
    }
}

fn check_cancel(cancel: &CancelToken) -> Result<(), BuildError> {
    if cancel.is_cancelled() {
        Err(BuildError::Cancelled)
    } else {
        Ok(())
    }
}

#[derive(Default)]
pub struct BuildOrchestrator {
    nro_hook: Option<Arc<dyn NroHook>>,
}

impl BuildOrchestrator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_nro_hook(mut self, hook: Arc<dyn NroHook>) -> Self {
        self.nro_hook = Some(hook);
        self
    }

    pub fn run(
        &self,
        req: &BuildRequest,
        cancel: &CancelToken,
        sink: &dyn EventSink,
        shader_runner: Option<&dyn ShaderChainRunner>,
    ) -> Result<BuildSummary, BuildError> {
        let t0 = Instant::now();
        let elapsed = || t0.elapsed().as_millis() as u64;

        check_cancel(cancel)?;
        if !req.input.exists() {
            let msg = format!("input does not exist: {}", req.input.display());
            sink.emit(
                &BuildEvent::new("error", "probe", elapsed()).with_error("missing_input", &msg),
            );
            return Err(BuildError::InvalidArg(msg));
        }

        if req.pnk.is_some() {
            let msg = "build does not apply a kit yet, so --pnk is refused".to_string();
            sink.emit(
                &BuildEvent::new("error", "probe", elapsed()).with_error("pnk_unsupported", &msg),
            );
            return Err(BuildError::Unsupported(msg));
        }

        let mut cleanup = TempCleanup::new();
        let mut members: Vec<MemberSpec> = Vec::new();

        if is_package_file(&req.input) {
            let Some(ref keys) = req.keys else {
                let msg = format!("{} requires --keys <prod.keys>", req.input.display());
                sink.emit(
                    &BuildEvent::new("error", "probe", elapsed()).with_error("missing_keys", &msg),
                );
                return Err(BuildError::InvalidArg(msg));
            };
            if !import::is_native_available() {
                let msg = format!("native importer unavailable for {}", req.input.display());
                sink.emit(
                    &BuildEvent::new("error", "probe", elapsed())
                        .with_error("import_unsupported", &msg),
                );
                return Err(BuildError::Unsupported(msg));
            }
            sink.emit(
                &BuildEvent::new("probe", "titles", elapsed())
                    .with_message(format!("probing {}", req.input.display())),
            );
            let titles = import::probe_files(&[req.input.as_path()], keys)?;
            check_cancel(cancel)?;
            let bases: Vec<_> = titles
                .iter()
                .filter(|t| t.kind == import::TitleKind::Base)
                .collect();
            if bases.is_empty() {
                let msg = "no base title found in package input".to_string();
                sink.emit(
                    &BuildEvent::new("error", "probe", elapsed()).with_error("no_base_title", &msg),
                );
                return Err(BuildError::InvalidArg(msg));
            }
            for base in bases {
                check_cancel(cancel)?;
                // Beside the pack, never in it: the pack's folder is replaced as a whole, and pack.tsv names this file.
                let work_root = req
                    .out
                    .as_deref()
                    .unwrap_or(&req.input)
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .to_path_buf();
                fs::create_dir_all(&work_root)?;
                let nup_out = work_root.join(format!(
                    "{}.nup.partial",
                    base.title_id.to_ascii_uppercase()
                ));
                let final_nup =
                    work_root.join(format!("{}.nup", base.title_id.to_ascii_uppercase()));
                if !req.dry_run {
                    if req.force_nup || !final_nup.is_file() {
                        cleanup.track(nup_out.clone());
                        let mut opts = ImportOptions::new(keys.clone(), base.title_id.clone());
                        let update_opt = req
                            .update
                            .map(|v| {
                                i64::try_from(v).map_err(|_| {
                                    BuildError::InvalidArg(format!(
                                        "--update version overflows i64: {v}"
                                    ))
                                })
                            })
                            .transpose()?;
                        opts.take = update_opt.map(|u| import::TakeOptions {
                            update: Some(u),
                            without: Vec::new(),
                        });
                        let mut cb = |step: &str, done: u64, total: u64| {
                            sink.emit(
                                &BuildEvent::new("import", step, elapsed())
                                    .with_progress(done, total)
                                    .with_pack(&base.title_id, final_nup.to_string_lossy()),
                            );
                        };
                        import::import_to_nup_with_steps(
                            &nup_out,
                            &[req.input.as_path()],
                            &opts,
                            Some(cancel.as_atomic()),
                            Some(&mut cb),
                        )?;
                        check_cancel(cancel)?;
                        fs::rename(&nup_out, &final_nup)?;
                        if !req.force_nup {
                            cleanup.track(final_nup.clone());
                        }
                    }
                    let discovered = discover_nup_members(&final_nup, req)?;
                    members.extend(discovered);
                } else {
                    members.push(MemberSpec {
                        title_id: base.title_id.to_ascii_uppercase(),
                        app_id: base.app_id.to_ascii_uppercase(),
                        name: base.name.clone(),
                        version: req.update.unwrap_or(base.version as u64),
                        program: 0,
                        nup_path: Some(final_nup),
                        nup_selector: None,
                    });
                }
            }
        } else if is_nup_file(&req.input) {
            members = discover_nup_members(&req.input, req)?;
        } else if req.input.is_dir() {
            let tid = req
                .profile_dir
                .as_ref()
                .and_then(|p| read_game_tsv_field(p, "title_id"))
                .unwrap_or_else(|| "0000000000000000".to_string());
            let name = req
                .profile_dir
                .as_ref()
                .and_then(|p| read_game_tsv_field(p, "name"))
                .unwrap_or_else(|| tid.clone());
            let ver = discover_dump_folder_version(&req.input, req.update);
            members.push(MemberSpec {
                title_id: tid.clone(),
                app_id: tid,
                name,
                version: ver,
                program: 0,
                nup_path: None,
                nup_selector: None,
            });
        } else {
            let msg = format!("unsupported input: {}", req.input.display());
            sink.emit(
                &BuildEvent::new("error", "probe", elapsed()).with_error("unsupported_input", &msg),
            );
            return Err(BuildError::Unsupported(msg));
        }

        let multi = members.len() > 1;
        let mut results = Vec::with_capacity(members.len());

        for member in members {
            check_cancel(cancel)?;
            let member_t0 = Instant::now();
            let profile_dir = discover_profile_dir(req, &member.title_id);
            let cap_input = member.nup_path.as_deref().unwrap_or(req.input.as_path());
            let cap = can_build(cap_input, profile_dir.as_deref(), &req.env_flags);
            let pack_dir =
                default_pack_dir(&req.input, &member.title_id, multi, req.out.as_deref());

            sink.emit(
                &BuildEvent::new("game", "select", elapsed())
                    .with_pack(&member.title_id, pack_dir.to_string_lossy())
                    .with_message(format!("{} {}", member.title_id, member.name)),
            );

            if req.dry_run {
                results.push(BuildMemberResult {
                    title_id: member.title_id,
                    name: member.name,
                    version: member.version,
                    program: member.program,
                    pack_path: pack_dir,
                    capability: cap,
                    rewritten_modules: Vec::new(),
                    cheats_copied: Vec::new(),
                    nros: Vec::new(),
                    shader_map_path: None,
                    shader_chain: None,
                    elapsed_ms: member_t0.elapsed().as_millis() as u64,
                });
                continue;
            }

            if cap.mode == CapabilityMode::Unsupported && !req.any_version {
                let msg = format!(
                    "cannot build {}: {}",
                    member.title_id,
                    cap.reasons.join("; ")
                );
                sink.emit(
                    &BuildEvent::new("error", "capability", elapsed())
                        .with_error("unsupported", &msg)
                        .with_pack(&member.title_id, pack_dir.to_string_lossy()),
                );
                return Err(BuildError::Unsupported(msg));
            }

            let staging_dir = pack_dir.with_file_name(format!(
                "{}.staging",
                pack_dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("pack")
            ));
            let backup = pack_dir.with_file_name(format!(
                "{}.old",
                pack_dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("pack")
            ));
            for path in [&pack_dir, &backup] {
                check_replaceable(path)?;
            }
            cleanup_path(&staging_dir);
            fs::create_dir_all(&staging_dir)?;
            let mut member_cleanup = TempCleanup::new();
            member_cleanup.track(staging_dir.clone());

            let sdk_patches = req
                .sdk_patches
                .clone()
                .or_else(|| {
                    req.repo_root
                        .as_ref()
                        .map(|r| r.join("packer/sdk_patches.tsv"))
                })
                .filter(|p| p.is_file());

            let (dump_exefs_opt, dump_romfs_opt) = if member.nup_path.is_none() {
                let (e, r) = find_dump_exefs_and_romfs(&req.input, member.version);
                (Some(e), Some(r))
            } else {
                (None, None)
            };

            let dump_spec = if let Some(ref nup) = member.nup_path {
                if let Some(ref sel) = member.nup_selector {
                    format!("{}#{sel}", nup.display())
                } else {
                    nup.display().to_string()
                }
            } else if let Some(ref exefs) = dump_exefs_opt
                && exefs.is_dir()
            {
                exefs.display().to_string()
            } else {
                req.input.display().to_string()
            };

            // For dump folders, `split_input_path` scans RomFS (`exefs` is handled by `rewrite_pack_modules`).
            let split_input_path: PathBuf = if let Some(ref nup) = member.nup_path {
                nup.clone()
            } else {
                dump_romfs_opt.clone().unwrap()
            };

            let shader_pkg_dir = staging_dir.join("shader-pkg");
            let do_rewrite = profile_dir
                .as_ref()
                .is_some_and(|p| p.join("game.tsv").is_file());
            let do_split = !req.no_shaders && split_input_path.exists() && cap.is_native();

            // Overlap code rewrite and shader splitting with std::thread::scope.
            let mut rewrite_res: Result<Vec<(String, String)>, BuildError> = Ok(Vec::new());
            let mut split_res: Result<Option<PathBuf>, BuildError> = Ok(None);

            std::thread::scope(|scope| {
                let rw_handle = if do_rewrite {
                    let pdir = profile_dir.as_deref().unwrap();
                    let sdk_ref = sdk_patches.as_deref();
                    let var_ref = req.variant.as_deref();
                    let st = staging_dir.as_path();
                    let spec = dump_spec.as_str();
                    let tid = member.title_id.as_str();
                    Some(scope.spawn(move || {
                        if cancel.is_cancelled() {
                            return Err(BuildError::Cancelled);
                        }
                        sink.emit(
                            &BuildEvent::new("rewrite", "modules", elapsed())
                                .with_pack(tid, st.to_string_lossy()),
                        );
                        let json = rewrite_pack_modules(spec, st, pdir, sdk_ref, "", var_ref)
                            .map_err(|e| BuildError::Pipeline {
                                code: e.code,
                                message: e.message,
                            })?;
                        let v: serde_json::Value =
                            serde_json::from_str(&json).map_err(|e| BuildError::Pipeline {
                                code: "json".into(),
                                message: e.to_string(),
                            })?;
                        for line in ["modules", "variants"]
                            .iter()
                            .filter_map(|k| v[*k].as_array())
                            .flatten()
                            .filter_map(|m| m["log"].as_array())
                            .flatten()
                            .filter_map(|l| l.as_str())
                        {
                            sink.emit(
                                &BuildEvent::new("rewrite", "log", elapsed()).with_message(line),
                            );
                        }
                        let mods = v["modules"]
                            .as_array()
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|m| {
                                        let name = m["name"].as_str()?.to_string();
                                        let bid = m["build_id"].as_str().unwrap_or("").to_string();
                                        Some((name, bid))
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        Ok(mods)
                    }))
                } else {
                    None
                };

                let sp_handle = if do_split {
                    let prof_tsv = profile_dir
                        .as_ref()
                        .map(|p| p.join("game.tsv"))
                        .filter(|p| p.is_file());
                    let pkg = shader_pkg_dir.as_path();
                    let inp = split_input_path.as_path();
                    let mode_owned = if is_nup_file(inp) {
                        nup_split_mode(member.nup_selector.as_deref())
                    } else {
                        "auto".to_string()
                    };
                    let tid = member.title_id.as_str();
                    Some(scope.spawn(move || {
                        if cancel.is_cancelled() {
                            return Err(BuildError::Cancelled);
                        }
                        sink.emit(
                            &BuildEvent::new("shader_split", "scan", elapsed())
                                .with_pack(tid, pkg.to_string_lossy()),
                        );
                        let json = split_shaders_to_dir_with_profile(
                            inp,
                            pkg,
                            &mode_owned,
                            prof_tsv.as_deref(),
                        )
                        .map_err(|e| BuildError::Pipeline {
                            code: e.code,
                            message: e.message,
                        })?;
                        let v: serde_json::Value =
                            serde_json::from_str(&json).map_err(|e| BuildError::Pipeline {
                                code: "json".into(),
                                message: e.to_string(),
                            })?;
                        let map_path = v["map_path"].as_str().map(PathBuf::from);
                        Ok(map_path)
                    }))
                } else {
                    None
                };

                if let Some(h) = rw_handle {
                    rewrite_res = h.join().unwrap_or_else(|_| {
                        Err(BuildError::Pipeline {
                            code: "panic".into(),
                            message: "rewrite worker panicked".into(),
                        })
                    });
                }
                if let Some(h) = sp_handle {
                    split_res = h.join().unwrap_or_else(|_| {
                        Err(BuildError::Pipeline {
                            code: "panic".into(),
                            message: "shader-split worker panicked".into(),
                        })
                    });
                }
            });

            check_cancel(cancel)?;
            let rewritten_info = rewrite_res?;
            let rewritten_modules: Vec<String> =
                rewritten_info.iter().map(|(m, _)| m.clone()).collect();
            let rewritten_builds: Vec<(String, String)> = rewritten_info
                .into_iter()
                .filter(|(_, b)| !b.is_empty())
                .collect();
            let shader_map_path = split_res?;

            let mut shader_rel: Option<String> = None;
            let mut shader_chain: Option<String> = None;
            if let Some(runner) = shader_runner
                && !req.no_shaders
                && shader_map_path.is_some()
            {
                check_cancel(cancel)?;
                sink.emit(
                    &BuildEvent::new("shader_build", "chain", elapsed())
                        .with_pack(&member.title_id, staging_dir.to_string_lossy()),
                );
                let out = runner
                    .run(
                        &ShaderChainRequest {
                            title_id: member.title_id.clone(),
                            shader_pkg_dir: shader_pkg_dir.clone(),
                            out_shaders_dir: staging_dir.join("shaders"),
                            profile_dir: profile_dir.clone(),
                            jobs: req.jobs.max(1),
                        },
                        cancel,
                        sink,
                    )
                    .map_err(BuildError::ShaderChain)?;
                shader_rel = Some(out.pack_rel_path);
                shader_chain = Some(out.chain_id);
            }

            let nros = if let Some(ref hook) = self.nro_hook {
                check_cancel(cancel)?;
                hook.collect_and_rewrite(
                    &member.title_id,
                    Path::new(&dump_spec),
                    &staging_dir,
                    cancel,
                )
                .map_err(|e| BuildError::Pipeline {
                    code: "nro".into(),
                    message: e,
                })?
            } else {
                Vec::new()
            };

            let mut cheats_copied = Vec::new();
            let mut rewrite_keys_out = Vec::new();
            if let Some(ref pdir) = profile_dir {
                let game_tsv_src = pdir.join("game.tsv");
                if game_tsv_src.is_file() {
                    let bytes = fs::read(&game_tsv_src)?;
                    atomic_write_bytes(&staging_dir.join("game.tsv"), &bytes)?;
                }
                cheats_copied = place_cheats(pdir, &staging_dir)?;

                if req.own_profile {
                    let rt_toml = pdir.join("runtime.toml");
                    if rt_toml.is_file() {
                        compile_profile_file(&rt_toml, &staging_dir.join("profile.bin")).map_err(
                            |e| BuildError::Pipeline {
                                code: e.code,
                                message: format!("runtime.toml: {}", e.message),
                            },
                        )?;
                    }
                    for name in ["runtime.toml", "tune.tsv", "tune_meta.tsv"] {
                        let src = pdir.join(name);
                        if src.is_file() {
                            let bytes = fs::read(&src)?;
                            atomic_write_bytes(&staging_dir.join(name), &bytes)?;
                        }
                    }
                }

                if let Some(ref romfs_dir) = dump_romfs_opt
                    && romfs_dir.is_dir()
                {
                    let scaled = crate::streaming_overlay::run_byml_scale_from_profile_dir(
                        pdir,
                        romfs_dir,
                        &staging_dir.join("romfs"),
                        req.repo_root.as_deref(),
                        None,
                    )
                    .map_err(|e| BuildError::Pipeline {
                        code: "byml_scale".into(),
                        message: e,
                    })?;
                    if !scaled.is_empty() {
                        sink.emit(
                            &BuildEvent::new("byml_scale", "done", elapsed())
                                .with_message(format!("scaled {} archive(s)", scaled.len())),
                        );
                    }
                }

                // Write `.android.key` files using the ACTUAL original source module bytes
                // (never `<m>.orig.bin`, which only holds concatenated changed instruction runs).
                for m in &rewritten_modules {
                    if game_tsv_src.is_file() {
                        let bytes = read_pack_module_bytes(&dump_spec, m).map_err(|e| {
                            BuildError::Pipeline {
                                code: e.code,
                                message: e.message,
                            }
                        })?;
                        let keys = compute_rewrite_keys(
                            m,
                            &bytes,
                            pdir,
                            req.repo_root.as_deref(),
                            Some(&staging_dir),
                        )?;
                        if let Some(first) = keys.first() {
                            write_android_key(&staging_dir, m, first)?;
                            rewrite_keys_out.push((m.clone(), first.clone()));
                        }
                    }
                }
            }

            let romfs_rel = if let Some(ref nup) = member.nup_path {
                let fname = nup
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("game.nup");
                let sel = member.nup_selector.as_deref().unwrap_or("base");
                format!("{fname}:{sel}/romfs")
            } else if let Some(ref r) = dump_romfs_opt
                && let Ok(rel) = r.strip_prefix(&req.input)
            {
                rel.to_string_lossy().replace('\\', "/")
            } else if member.version > 0 {
                format!("updates/{}/romfs", member.version)
            } else {
                "base/romfs".to_string()
            };

            let aoc = if let Some(ref nup) = member.nup_path {
                u64::from_str_radix(&member.app_id, 16)
                    .map(|tid| discover_nup_aoc(nup, tid))
                    .unwrap_or_default()
            } else {
                discover_dir_aoc(&req.input, &member.app_id)
            };
            let romfs_programs = if member.program > 0 {
                vec![(member.program, romfs_rel.clone())]
            } else {
                Vec::new()
            };

            let manifest = PackManifest {
                title_id: member.title_id.clone(),
                name: member.name.clone(),
                version: member.version,
                target: "android".to_string(),
                modules: rewritten_modules.clone(),
                builds: rewritten_builds,
                mod_builds: Vec::new(),
                romfs: romfs_rel,
                aoc,
                program: (member.program > 0).then_some(member.program),
                application: (member.program > 0).then_some(member.app_id.clone()),
                romfs_programs,
                shaders: shader_rel,
                scene_res: Vec::new(),
                variants: Vec::new(),
                ui_shape: None,
                packer: PACK_ENGINE_VERSION.to_string(),
                made_by: req.made_by.clone(),
                rewrite_keys: rewrite_keys_out,
                chain: shader_chain.clone(),
            };
            manifest.write_atomic(&staging_dir)?;

            check_cancel(cancel)?;
            // Atomic swap of staging dir into final pack dir.
            if let Some(parent) = pack_dir.parent() {
                fs::create_dir_all(parent)?;
            }
            cleanup_path(&backup);
            if pack_dir.exists() {
                fs::rename(&pack_dir, &backup)?;
            }
            if let Err(e) = fs::rename(&staging_dir, &pack_dir) {
                if backup.exists() {
                    let _ = fs::rename(&backup, &pack_dir);
                }
                return Err(BuildError::Io(e));
            }
            cleanup_path(&backup);
            member_cleanup.disarm();

            sink.emit(
                &BuildEvent::new("pack", "ready", elapsed())
                    .with_pack(&member.title_id, pack_dir.to_string_lossy()),
            );

            results.push(BuildMemberResult {
                title_id: member.title_id,
                name: member.name,
                version: member.version,
                program: member.program,
                pack_path: pack_dir,
                capability: cap,
                rewritten_modules,
                cheats_copied,
                nros,
                shader_map_path,
                shader_chain,
                elapsed_ms: member_t0.elapsed().as_millis() as u64,
            });
        }

        // An imported .nup stays: the pack reads the game's files from it.
        cleanup.disarm();

        let (last_tid, last_pack) = results
            .last()
            .map(|r| {
                (
                    r.title_id.clone(),
                    r.pack_path.to_string_lossy().into_owned(),
                )
            })
            .unwrap_or_default();
        sink.emit(
            &BuildEvent::new("done", "complete", elapsed())
                .with_pack(last_tid, &last_pack)
                .with_message(&last_pack),
        );

        Ok(BuildSummary {
            ok: true,
            dry_run: req.dry_run,
            total_elapsed_ms: elapsed(),
            members: results,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::NullEventSink;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!("pn_orch_test_{name}_{nanos}"));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn cancel_before_run_returns_cancelled_without_creating_output() {
        let d = temp_dir("cancel");
        let out = d.join("out_pack");
        let req = BuildRequest {
            input: d.clone(),
            out: Some(out.clone()),
            ..Default::default()
        };
        let cancel = CancelToken::new();
        cancel.cancel();
        let err = BuildOrchestrator::new()
            .run(&req, &cancel, &NullEventSink, None)
            .unwrap_err();
        assert!(matches!(err, BuildError::Cancelled));
        assert!(!out.exists());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn a_folder_with_other_files_is_never_replaced() {
        let d = temp_dir("keep");
        let input = d.join("dump");
        let out = d.join("roms");
        let old = d.join("roms.old");
        for (dir, file) in [(&input, "main"), (&out, "game.nsp"), (&old, "save.bin")] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join(file), b"x").unwrap();
        }
        let req = BuildRequest {
            input,
            out: Some(out.clone()),
            any_version: true,
            ..Default::default()
        };
        let run = || BuildOrchestrator::new().run(&req, &CancelToken::new(), &NullEventSink, None);
        assert!(matches!(run().unwrap_err(), BuildError::InvalidArg(_)));
        assert!(out.join("game.nsp").is_file());

        // A pack may go, but not what lies where it would be put aside.
        fs::write(out.join("pack.tsv"), b"").unwrap();
        assert!(matches!(run().unwrap_err(), BuildError::InvalidArg(_)));
        assert!(old.join("save.bin").is_file() && out.join("game.nsp").is_file());
        assert!(check_replaceable(&out).is_ok() && check_replaceable(&d.join("new")).is_ok());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn dry_run_reports_capability_without_writing_pack() {
        let d = temp_dir("dryrun");
        let out = d.join("out_pack");
        let req = BuildRequest {
            input: d.clone(),
            out: Some(out.clone()),
            dry_run: true,
            ..Default::default()
        };
        let summary = BuildOrchestrator::new()
            .run(&req, &CancelToken::new(), &NullEventSink, None)
            .unwrap();
        assert!(summary.ok);
        assert!(summary.dry_run);
        assert_eq!(summary.members.len(), 1);
        assert!(!out.exists());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn nup_split_mode_prefixes_non_default_selectors() {
        assert_eq!(nup_split_mode(None), "nup");
        assert_eq!(nup_split_mode(Some("")), "nup");
        assert_eq!(nup_split_mode(Some("base")), "nup:base");
        assert_eq!(nup_split_mode(Some("update/131072")), "nup:update/131072");
        assert_eq!(
            nup_split_mode(Some("program/1/update/65536")),
            "nup:program/1/update/65536"
        );
    }

    #[test]
    fn discover_nup_members_uses_valid_program_selectors_and_own_version() {
        use archives::nup::{NupBuildPackage, NupPackageKind, build_nup};
        let d = temp_dir("multiprogram");
        let nup_path = d.join("collection.nup");
        fs::write(
            &nup_path,
            build_nup(&[
                NupBuildPackage {
                    title_id: 0x0100_0000_0000_0000,
                    version: 0,
                    kind: NupPackageKind::Base,
                    flags: 0,
                    exefs: &[("main", b"m0")],
                    romfs: &[("a.bin", b"0")],
                },
                NupBuildPackage {
                    title_id: 0x0100_0000_0000_0000,
                    version: 131072,
                    kind: NupPackageKind::Update,
                    flags: 0,
                    exefs: &[("main", b"m0u")],
                    romfs: &[("a.bin", b"0u")],
                },
                NupBuildPackage {
                    title_id: 0x0100_0000_0000_0001,
                    version: 0,
                    kind: NupPackageKind::Base,
                    flags: 0,
                    exefs: &[("main", b"m1")],
                    romfs: &[("b.bin", b"1")],
                },
                NupBuildPackage {
                    title_id: 0x0100_0000_0000_0002,
                    version: 65536,
                    kind: NupPackageKind::Update,
                    flags: 0,
                    exefs: &[("main", b"m2u")],
                    romfs: &[("c.bin", b"2u")],
                },
            ]),
        )
        .unwrap();

        let req = BuildRequest::default();
        let members = discover_nup_members(&nup_path, &req).unwrap();
        assert_eq!(members.len(), 3);
        assert_eq!(members[0].nup_selector.as_deref(), Some("update/131072"));
        assert_eq!(members[0].version, 131072);
        assert_eq!(members[1].title_id, "0100000000000001");
        assert_eq!(members[1].nup_selector.as_deref(), Some("program/1/base"));
        assert_eq!(members[1].version, 0);
        assert_eq!(members[2].title_id, "0100000000000002");
        assert_eq!(
            members[2].nup_selector.as_deref(),
            Some("program/2/update/65536")
        );
        assert_eq!(members[2].version, 65536);

        // Verify NupReader::select_package accepts every emitted selector.
        let r = NupReader::open(BufReader::new(fs::File::open(&nup_path).unwrap())).unwrap();
        for m in &members {
            let sel = m.nup_selector.as_deref().unwrap();
            r.select_package(sel)
                .unwrap_or_else(|e| panic!("selector {sel:?} rejected: {e}"));
        }
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn find_dump_exefs_and_romfs_handles_base_update_and_fallback_layouts() {
        let d = temp_dir("dump_layouts");
        let base_e = d.join("base/exefs");
        let base_r = d.join("base/romfs");
        fs::create_dir_all(&base_e).unwrap();
        fs::create_dir_all(&base_r).unwrap();

        assert_eq!(discover_dump_folder_version(&d, None), 0);
        assert_eq!(
            find_dump_exefs_and_romfs(&d, 0),
            (base_e.clone(), base_r.clone())
        );

        // Update dir with only exefs falls back to base/romfs.
        let upd_e = d.join("updates/65536/exefs");
        fs::create_dir_all(&upd_e).unwrap();
        assert_eq!(discover_dump_folder_version(&d, None), 65536);
        assert_eq!(
            find_dump_exefs_and_romfs(&d, 65536),
            (upd_e.clone(), base_r.clone())
        );

        // Update dir with both exefs and romfs picks both.
        let upd_r = d.join("updates/65536/romfs");
        fs::create_dir_all(&upd_r).unwrap();
        assert_eq!(find_dump_exefs_and_romfs(&d, 65536), (upd_e, upd_r));

        // Explicit flat layout dir (no base/exefs) resolves cleanly for callers checking `is_dir()`.
        let flat = d.join("flat");
        fs::create_dir_all(flat.join("exefs")).unwrap();
        let (fe, fr) = find_dump_exefs_and_romfs(&flat, 0);
        assert!(!fe.is_dir() && !fr.is_dir());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn own_profile_rebuild_updates_or_preserves_the_installed_pack() {
        let d = temp_dir("invalid_runtime");
        let input = d.join("dump");
        let out = d.join("pack");
        let profile = d.join("profile");
        for dir in [&input, &out, &profile] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(input.join("main"), b"x").unwrap();
        let runtime = profile.join("runtime.toml");
        let bin = out.join("profile.bin");
        let mut req = BuildRequest {
            input,
            out: Some(out.clone()),
            profile_dir: Some(profile),
            own_profile: true,
            any_version: true,
            no_shaders: true,
            ..Default::default()
        };
        let build = |req: &BuildRequest| {
            BuildOrchestrator::new().run(req, &CancelToken::new(), &NullEventSink, None)
        };
        build(&req).unwrap();
        assert!(!bin.exists());

        for baseline in [4, 5] {
            fs::write(
                &runtime,
                format!(
                    r#"format = "pnk-runtime/1"
[engine]
family = "custom"
preset = "custom_v1"
[metadata]
baseline = {baseline}
"#
                ),
            )
            .unwrap();
            build(&req).unwrap();
            let header = pnk_profile::verify_profile_bin(&fs::read(&bin).unwrap()).unwrap();
            assert_eq!(header.engine_baseline, baseline);
        }

        let previous = fs::read(&bin).unwrap();
        build(&req).unwrap();
        assert_eq!(fs::read(&bin).unwrap(), previous);
        let manifest = fs::read(out.join("pack.tsv")).unwrap();
        fs::write(&runtime, b"[").unwrap();
        let err = build(&req).unwrap_err();
        assert!(
            matches!(&err, BuildError::Pipeline { message, .. } if message.contains("runtime.toml"))
        );
        assert_eq!(fs::read(out.join("pack.tsv")).unwrap(), manifest);
        assert_eq!(fs::read(&bin).unwrap(), previous);

        req.own_profile = false;
        build(&req).unwrap();
        assert!(!bin.exists());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn done_event_includes_pack_path_and_title_id_in_jsonl() {
        use crate::events::JsonlEventSink;
        let d = temp_dir("done_jsonl");
        let out = d.join("out_pack");
        let req = BuildRequest {
            input: d.clone(),
            out: Some(out.clone()),
            dry_run: true,
            ..Default::default()
        };
        let sink = JsonlEventSink::new(Vec::<u8>::new());
        BuildOrchestrator::new()
            .run(&req, &CancelToken::new(), &sink, None)
            .unwrap();
        let text = String::from_utf8(sink.into_inner()).unwrap();
        let done_line = text.lines().last().unwrap();
        let v: serde_json::Value = serde_json::from_str(done_line).unwrap();
        assert_eq!(v["phase"], "done");
        assert_eq!(v["title_id"], "0000000000000000");
        assert_eq!(v["pack_path"], out.to_string_lossy().as_ref());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn discover_profile_dir_searches_games_then_dm_games() {
        let d = temp_dir("discover_dm_games");
        let tid_up = "01000000000000AB";
        let tid_lo = "01000000000000ab";

        let dm_up = d.join("dm/games").join(tid_up);
        fs::create_dir_all(&dm_up).unwrap();
        let req = BuildRequest {
            repo_root: Some(d.clone()),
            ..Default::default()
        };
        assert_eq!(discover_profile_dir(&req, tid_up), Some(dm_up.clone()));
        assert_eq!(discover_profile_dir(&req, tid_lo), Some(dm_up.clone()));
        assert_eq!(
            discover_profile_dir(&req, &format!("0x{tid_lo}")),
            Some(dm_up.clone())
        );
        assert_eq!(
            discover_profile_dir(&req, &format!("0X{tid_up}")),
            Some(dm_up.clone())
        );

        // games/<TID> takes precedence over dm/games/<TID>.
        let games_up = d.join("games").join(tid_up);
        fs::create_dir_all(&games_up).unwrap();
        assert_eq!(discover_profile_dir(&req, tid_up), Some(games_up));

        // games/<tid> takes precedence over dm/games/<TID>.
        let d_prec = temp_dir("discover_games_lo_prec");
        let prec_games_lo = d_prec.join("games").join(tid_lo);
        let prec_dm_up = d_prec.join("dm/games").join(tid_up);
        fs::create_dir_all(&prec_games_lo).unwrap();
        fs::create_dir_all(&prec_dm_up).unwrap();
        let req_prec = BuildRequest {
            repo_root: Some(d_prec.clone()),
            ..Default::default()
        };
        let found_prec = discover_profile_dir(&req_prec, tid_up);
        #[cfg(unix)]
        assert_eq!(found_prec, Some(prec_games_lo));
        #[cfg(windows)]
        assert_eq!(
            found_prec
                .as_deref()
                .map(|p| p.to_string_lossy().to_ascii_lowercase()),
            Some(prec_games_lo.to_string_lossy().to_ascii_lowercase()),
        );

        // Lowercase directory under dm/games/<tid> is also discovered.
        let d_lo = temp_dir("discover_dm_games_lo");
        let dm_lo = d_lo.join("dm/games").join(tid_lo);
        fs::create_dir_all(&dm_lo).unwrap();
        let req_lo = BuildRequest {
            repo_root: Some(d_lo.clone()),
            ..Default::default()
        };
        let found = discover_profile_dir(&req_lo, tid_up);
        assert!(found.as_ref().is_some_and(|p| p.is_dir()));
        #[cfg(unix)]
        assert_eq!(found, Some(dm_lo));
        #[cfg(windows)]
        assert_eq!(
            found
                .as_deref()
                .map(|p| p.to_string_lossy().to_ascii_lowercase()),
            Some(dm_lo.to_string_lossy().to_ascii_lowercase()),
        );

        // Invalid, traversal, empty, and all-zero title IDs never resolve under repo_root.
        let d_inv = temp_dir("discover_invalid_tid");
        fs::create_dir_all(d_inv.join("games/0000000000000000")).unwrap();
        fs::create_dir_all(d_inv.join("games/a/b")).unwrap();
        let req_inv = BuildRequest {
            repo_root: Some(d_inv.clone()),
            ..Default::default()
        };
        for bad in [
            "",
            ".",
            "..",
            "../x",
            "a/b",
            "a\\b",
            "/tmp/x",
            "0x",
            "0000000000000000",
        ] {
            assert_eq!(
                discover_profile_dir(&req_inv, bad),
                None,
                "expected None for title_id={bad:?}"
            );
        }

        let _ = fs::remove_dir_all(d);
        let _ = fs::remove_dir_all(d_prec);
        let _ = fs::remove_dir_all(d_lo);
        let _ = fs::remove_dir_all(d_inv);
    }

    #[test]
    fn discover_profile_dir_explicit_matching_rules() {
        let d = temp_dir("discover_explicit_match");
        let zero_tid = "0000000000000000";
        let tid_hex_lo = "01000000000000ab";
        let tid_hex_up = "01000000000000AB";

        // Matching directory name (case-insensitive) without game.tsv.
        let by_name = d.join(tid_hex_lo);
        fs::create_dir_all(&by_name).unwrap();
        let req_name = BuildRequest {
            profile_dir: Some(by_name.clone()),
            ..Default::default()
        };
        assert_eq!(discover_profile_dir(&req_name, tid_hex_up), Some(by_name));

        // Custom non-TID dir matching via game.tsv title_id with optional 0x prefix.
        let by_tsv = d.join("prof_tsv");
        fs::create_dir_all(&by_tsv).unwrap();
        fs::write(
            by_tsv.join("game.tsv"),
            format!("title_id\t0x{tid_hex_lo}\n"),
        )
        .unwrap();
        let req_tsv = BuildRequest {
            profile_dir: Some(by_tsv.clone()),
            ..Default::default()
        };
        assert_eq!(
            discover_profile_dir(&req_tsv, tid_hex_up),
            Some(by_tsv.clone())
        );
        assert_eq!(
            discover_profile_dir(&req_tsv, &format!("0X{tid_hex_up}")),
            Some(by_tsv.clone())
        );
        let by_tsv_upper_prefix = d.join("prof_tsv_0X");
        fs::create_dir_all(&by_tsv_upper_prefix).unwrap();
        fs::write(
            by_tsv_upper_prefix.join("game.tsv"),
            format!("title_id\t0X{tid_hex_up}\n"),
        )
        .unwrap();
        let req_tsv_upper = BuildRequest {
            profile_dir: Some(by_tsv_upper_prefix.clone()),
            ..Default::default()
        };
        assert_eq!(
            discover_profile_dir(&req_tsv_upper, &format!("0x{tid_hex_lo}")),
            Some(by_tsv_upper_prefix)
        );

        // Empty or all-zero title_id honors explicit profile_dir regardless of its title_id.
        assert_eq!(discover_profile_dir(&req_tsv, ""), Some(by_tsv.clone()));
        assert_eq!(discover_profile_dir(&req_tsv, zero_tid), Some(by_tsv));

        // Custom non-TID dir without title_id in game.tsv is still honored for single-program builds.
        let custom_no_tid = d.join("prof");
        fs::create_dir_all(&custom_no_tid).unwrap();
        fs::write(custom_no_tid.join("game.tsv"), "name\tCustom\n").unwrap();
        let req_custom = BuildRequest {
            profile_dir: Some(custom_no_tid.clone()),
            ..Default::default()
        };
        assert_eq!(
            discover_profile_dir(&req_custom, tid_hex_up),
            Some(custom_no_tid)
        );

        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn discover_profile_dir_explicit_mismatch_falls_back_to_member_profile() {
        let d = temp_dir("discover_explicit_mismatch");
        let p0_tid = "0100000000000000";
        let p1_tid = "0100000000000001";

        let p0_dir = d.join(p0_tid);
        fs::create_dir_all(&p0_dir).unwrap();
        fs::write(p0_dir.join("game.tsv"), format!("title_id\t{p0_tid}\n")).unwrap();

        let p1_repo_dir = d.join("repo/dm/games").join(p1_tid);
        fs::create_dir_all(&p1_repo_dir).unwrap();

        let req = BuildRequest {
            profile_dir: Some(p0_dir.clone()),
            repo_root: Some(d.join("repo")),
            ..Default::default()
        };
        assert_eq!(discover_profile_dir(&req, p0_tid), Some(p0_dir));
        assert_eq!(
            discover_profile_dir(&req, p1_tid),
            Some(p1_repo_dir.clone())
        );

        // A TID-named profile dir without game.tsv also falls back when mismatched.
        let p0_no_tsv = d.join("no_tsv").join(p0_tid);
        fs::create_dir_all(&p0_no_tsv).unwrap();
        let req_no_tsv = BuildRequest {
            profile_dir: Some(p0_no_tsv),
            repo_root: Some(d.join("repo")),
            ..Default::default()
        };
        assert_eq!(
            discover_profile_dir(&req_no_tsv, p1_tid),
            Some(p1_repo_dir.clone())
        );

        // A profile dir whose game.tsv title_id conflicts with the member is rejected even if its dir name matches.
        let conflict = d.join("conflict").join(p1_tid);
        fs::create_dir_all(&conflict).unwrap();
        fs::write(conflict.join("game.tsv"), format!("title_id\t{p0_tid}\n")).unwrap();
        let req_conflict = BuildRequest {
            profile_dir: Some(conflict),
            repo_root: Some(d.join("repo")),
            ..Default::default()
        };
        assert_eq!(
            discover_profile_dir(&req_conflict, p1_tid),
            Some(p1_repo_dir)
        );

        // Non-TID explicit dir with conflicting game.tsv returns None when no repo match exists.
        let custom_conflict = d.join("prof_p0");
        fs::create_dir_all(&custom_conflict).unwrap();
        fs::write(
            custom_conflict.join("game.tsv"),
            format!("title_id\t{p0_tid}\n"),
        )
        .unwrap();
        let req_none = BuildRequest {
            profile_dir: Some(custom_conflict),
            repo_root: Some(d.join("empty_repo")),
            ..Default::default()
        };
        assert_eq!(discover_profile_dir(&req_none, p1_tid), None);

        let _ = fs::remove_dir_all(d);
    }
}
