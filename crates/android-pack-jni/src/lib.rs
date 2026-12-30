// Peanuts Native — Android Pack JNI Bridge
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on upstream Peanuts Native packer architecture by igawa6.

//! Thin JNI bridge (`libpeanuts_pack.so`) exporting the `.pnk` kit operations,
//! NSO rewriting, streaming Switch archive extraction, and streaming shader splitting:
//! - `nativeVersion`
//! - `nativeProbeKit`
//! - `nativeInstallKit`
//! - `nativeCompileProfile`
//! - `nativeDiffKitImpact`
//! - `nativeRewriteNso`
//! - `nativeRewritePack`
//! - `nativeSplitShaders`
//! - `nativeSplitShadersProfile`
//! - `nativeExtractArchive`
//! - `nativeSpvPassesRun`
//! - `nativeInspectContainer`
//! - `nativeVerifyAndFilterFeed`
//! - `nativePlanStreamingOverlay`
//! - `nativeSetTrust`
//!
//! the on-screen controls of the layout editor's Try (`touch_try`), and the importer behind `dev.peanuts.importer.Native` (`importer.rs`).

pub mod feed;
mod importer;
mod iostore;
mod shader_save;
mod jvm;
pub mod nsp_direct;
pub mod oldkit;
pub mod streaming_overlay;
mod tables;
mod touch_try;
pub mod trust;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

use archives::bounded::{copy_stream_bounded, STREAM_BUF_SIZE};
use archives::nup::{NupFileRecord, NupNode, NupPackage, NupPackageKind, NupReader, NupSubtree, NUP_MAGIC, NUP_NONE};
use archives::pfs0::{Pfs0Reader, PFS0_MAGIC};
use archives::romfs::{RomFsFileEntry, RomFsReader};
use archives::sarc::{SarcReader, SARC_MAGIC};
use archives::uepak::{parse_pak_footer, ShaderCodeArchiveV2Reader, UePakReader};
use archives::unityfs::{is_serialized_head, UnityFsReader, UNITYFS_MAGIC};
use archives::yaz0::{Yaz0Reader, YAZ0_MAGIC};
use archives::ArchiveError;
use jni_sys::{jboolean, jbyteArray, jclass, jint, jlong, jstring, JNIEnv, JNI_TRUE};
use pnk::ops::{
    compile_profile_file as pnk_compile_profile_file, diff_kit_impact_files as pnk_diff_kit_impact_files, error_json,
    install_kit_file as pnk_install_kit_file, probe_kit_bytes as pnk_probe_kit_bytes,
    probe_kit_file as pnk_probe_kit_file, to_json_string, ProbeKitResult,
};
use pnk::AppSupport;
use pnk_format::{BaselineWindow, PnkError, TrustPolicy};
use rewriter::{load_module, rewrite_module, RewriteOptions, RewriteTarget};
use serde::Serialize;
use sha2::{Digest, Sha256};
use shader_split::{
    scan_blob, scan_directory, scan_file_path, scan_nup_subtree_with_workers,
    scan_pfs0, scan_switch_romfs, scan_ue_pak, scan_unityfs, scan_ushaderbytecode_v2,
    write_outputs, ShaderCollector, SplitConfig, DEFAULT_MAX_BLOB_BYTES,
};
use spv_passes::{SpvError, SpvModule, SPVN_ABI_VERSION};

pub use spv_passes::ffi::{
    spvn_abi, spvn_call, spvn_copy, spvn_data, spvn_free, spvn_new, spvn_res, spvn_source,
    spvn_why,
};

/// The allocator of everything this crate and the CLI that links it allocate on Android. scudo, bionic's malloc, takes a lock
/// and atomics per allocation shared by a few threads; the rewriter's parallel passes make millions of small allocations, so
/// most of a large module's time went there (Thor: Smash main 36.1 s, 9.3 s with mimalloc 3; same bytes out). mimalloc 2 (the v2 feature):
/// mimalloc 3 tears down its main thread heap when the thread that loaded the library ends, and a new thread that the system gives the same thread
/// pointer then takes that dead heap for its own (an RG406V: SIGSEGV at 0x18 in mi_thread_init on the first allocation of a new Java thread). mimalloc 2 never frees its static main heap.
#[cfg(target_os = "android")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

pub const PACK_ENGINE_VERSION: &str = "peanuts-pack-rust/0.2.1";
const MAX_NSO_FILE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_SPV_FILE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_INSPECT_SAMPLES: usize = 64;
const MAX_TRUST_FILE_BYTES: usize = 4 << 20;
const NSO_MAGIC: [u8; 4] = *b"NSO0";

#[derive(Debug, Serialize)]
struct SplitShadersResult {
    ok: bool,
    mode: String,
    shader_count: usize,
    unique_count: usize,
    map_path: String,
    elapsed_ms: u64,
}

#[derive(Debug, Serialize)]
struct ExtractArchiveResult {
    ok: bool,
    format: String,
    extracted_files: usize,
    total_bytes: u64,
    elapsed_ms: u64,
}

#[derive(Debug, Serialize)]
pub struct RewritePackModuleSummary {
    pub name: String,
    pub build_id: String,
    pub input_sha256: String,
    pub patched_sha256: String,
    pub elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct RewritePackResult {
    pub ok: bool,
    pub target: String,
    pub total_elapsed_ms: u64,
    pub modules_count: usize,
    pub modules: Vec<RewritePackModuleSummary>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub variants: Vec<RewritePackModuleSummary>,
}

/// Pure-Rust implementation of `nativeVersion`.
pub fn pack_version() -> &'static str {
    PACK_ENGINE_VERSION
}

/// What this app can do that a `.pnk` kit may ask for in its `[abi] needs`. A kit that names a feature missing here waits for a
/// newer app, whatever this build's version is called. A change that kits rely on adds its name with the change itself
/// (peanuts-docs/development/pnk-kits.md, "What a kit needs of the app"); a name is never removed or given another meaning.
pub const FEATURES: &[&str] = &[
    "kit.options",
    "kit.recommend",
    "nvn2.mesh",
    "nvn2.dlss",
    "kit.code_word",
    "kit.guest_vulkan",
];

/// What the feed is evaluated against: the epoch window and [`FEATURES`].
pub(crate) fn app_support() -> AppSupport<'static> {
    AppSupport::new(rt_config::PN_EPOCH_FLOOR, rt_config::PN_EPOCH_CURRENT, FEATURES)
}

/// The features of `needs` this app does not have.
fn missing_features(needs: &[String]) -> Vec<String> {
    needs.iter().filter(|n| !FEATURES.contains(&n.as_str())).cloned().collect()
}

/// A probe's answer: the `pnk` result, with the features this app lacks as `missing`.
pub(crate) fn probe_answer(probe: &ProbeKitResult) -> Result<String, PnkError> {
    let mut answer = serde_json::to_value(probe).map_err(|e| PnkError::new("json", e.to_string()))?;
    answer["missing"] = missing_features(&probe.needs).into();
    to_json_string(&answer).map(wrap_ok_json)
}

/// Active baseline epoch window `[F .. E]` from `rt-config`.
pub fn app_baseline_window() -> BaselineWindow {
    BaselineWindow::new(rt_config::PN_EPOCH_FLOOR, rt_config::PN_EPOCH_CURRENT)
}

pub(crate) fn wrap_ok_json(json: String) -> String {
    if let Some(rest) = json.strip_prefix('{') {
        if rest == "}" {
            "{\"ok\":true}".to_string()
        } else {
            format!("{{\"ok\":true,{rest}")
        }
    } else {
        json
    }
}

/// Pure-Rust implementation of `nativeProbeKit` on an in-memory `.pnk` archive with explicit `TrustPolicy`.
pub fn probe_kit_bytes_with_policy(pnk_bytes: &[u8], policy: &TrustPolicy) -> Result<String, PnkError> {
    probe_answer(&pnk_probe_kit_bytes(pnk_bytes, policy, Some(app_baseline_window()))?)
}

/// Convenience helper using [`TrustPolicy::default`].
pub fn probe_kit_bytes(pnk_bytes: &[u8]) -> Result<String, PnkError> {
    probe_kit_bytes_with_policy(pnk_bytes, &TrustPolicy::default())
}

/// Pure-Rust implementation of `nativeProbeKit` on a `.pnk` file path.
pub fn probe_kit_file(pnk_path: &Path, policy: &TrustPolicy) -> Result<String, PnkError> {
    probe_answer(&pnk_probe_kit_file(pnk_path, policy, Some(app_baseline_window()))?)
}

/// Pure-Rust implementation of `nativeInstallKit`.
pub fn install_kit_file(
    pnk_path: &Path,
    dest_dir: &Path,
    policy: &TrustPolicy,
    allow_tier2: bool,
) -> Result<String, PnkError> {
    let res = pnk_install_kit_file(pnk_path, dest_dir, policy, allow_tier2)?;
    // PnkStore installs into <id>.new and only swaps it into place on success.
    tables::validate(dest_dir).map_err(|e| PnkError::new("tables", e))?;
    to_json_string(&res).map(wrap_ok_json)
}

/// Pure-Rust implementation of `nativeCompileProfile`.
pub fn compile_profile_file(runtime_toml_path: &Path, out_profile_bin_path: &Path) -> Result<String, PnkError> {
    let res = pnk_compile_profile_file(runtime_toml_path, out_profile_bin_path, None)?;
    to_json_string(&res).map(wrap_ok_json)
}

/// Pure-Rust implementation of `nativeDiffKitImpact`.
pub fn diff_kit_impact_files(
    pnk_path: &Path,
    current_pack_dir: &Path,
    policy: &TrustPolicy,
) -> Result<String, PnkError> {
    let res = pnk_diff_kit_impact_files(pnk_path, current_pack_dir, policy)?;
    to_json_string(&res).map(wrap_ok_json)
}

/// Pure-Rust implementation of `nativeRewriteNso`: rewrites an NSO/NRO file into `out_dir` and returns `patched.bin` SHA-256.
pub fn rewrite_nso_file(
    nso_path: &Path,
    out_dir: &Path,
    module_name: &str,
    target_str: &str,
) -> Result<String, PnkError> {
    rewrite_nso_file_with(nso_path, out_dir, module_name, target_str, &[], None, None)
}

/// `rewrite_nso_file` with the rewriter's data: patch tables (`sdk_patches.tsv` and a profile's `patches.tsv`: registered cuts by build ID; read
/// as one table, as patch_nso.py with DM_GAME reads both), function-match rules as JSON (`packer/match_rules_json.py`: `{module: [rule, ...]}`),
/// tried for a build the tables have no cuts for, and the profile's `game.tsv` (its build rows: `parse_game_tsv_builds`).
pub fn rewrite_nso_file_with(
    nso_path: &Path,
    out_dir: &Path,
    module_name: &str,
    target_str: &str,
    patches_tsv: &[&Path],
    match_json: Option<&Path>,
    game_tsv: Option<&Path>,
) -> Result<String, PnkError> {
    rewrite_nso_file_with_variant(nso_path, out_dir, module_name, target_str, patches_tsv, match_json, game_tsv, None)
}

/// [`rewrite_nso_file_with`] with an optional patch variant (`DM_PATCH_VARIANT`).
#[allow(clippy::too_many_arguments)]
pub fn rewrite_nso_file_with_variant(
    nso_path: &Path,
    out_dir: &Path,
    module_name: &str,
    target_str: &str,
    patches_tsv: &[&Path],
    match_json: Option<&Path>,
    game_tsv: Option<&Path>,
    variant: Option<&str>,
) -> Result<String, PnkError> {
    let target = match target_str {
        "apple" => RewriteTarget::Apple,
        "android" => RewriteTarget::Android,
        other => {
            return Err(PnkError::new(
                "rewrite_arg",
                format!("unsupported target {other:?}; expected apple or android"),
            ));
        }
    };
    let meta = fs::metadata(nso_path)
        .map_err(|e| PnkError::new("io", format!("rewrite_nso ({}): {e}", nso_path.display())))?;
    if !meta.is_file() {
        return Err(PnkError::new(
            "io",
            format!("rewrite_nso ({}): not a regular file", nso_path.display()),
        ));
    }
    if meta.len() > MAX_NSO_FILE_BYTES {
        return Err(PnkError::new(
            "size",
            format!(
                "rewrite_nso ({}) exceeds {MAX_NSO_FILE_BYTES} byte limit ({} bytes)",
                nso_path.display(),
                meta.len()
            ),
        ));
    }
    let raw = fs::read(nso_path)
        .map_err(|e| PnkError::new("io", format!("rewrite_nso ({}): {e}", nso_path.display())))?;
    let module = load_module(&raw, module_name).map_err(|e| PnkError::new("nso", e.to_string()))?;
    let tables = if patches_tsv.is_empty() {
        None
    } else {
        let mut merged = rewriter::PatchTables::default();
        for p in patches_tsv {
            let parsed = rewriter::parse_patches_tsv_file(p).map_err(|e| PnkError::new("patches", e.to_string()))?;
            merged.merge(parsed).map_err(|e| PnkError::new("patches", e.to_string()))?;
        }
        Some(merged)
    };
    let builds = match game_tsv {
        Some(p) => Some(rewriter::parse_game_tsv_builds(
            &fs::read_to_string(p).map_err(|e| PnkError::new("io", format!("{}: {e}", p.display())))?,
        )),
        None => None,
    };
    let rules = match match_json {
        Some(p) => Some(
            rewriter::nso_match::parse_rules_json(&fs::read_to_string(p).map_err(|e| PnkError::new("io", format!("{}: {e}", p.display())))?)
                .map_err(|e| PnkError::new("match_rules", e))?,
        ),
        None => None,
    };
    let opts = RewriteOptions {
        module_name,
        target,
        patch_tables: tables.as_ref(),
        match_rules: rules.as_ref(),
        profile_builds: builds.as_deref(),
        variant,
        ..Default::default()
    };
    let out = rewrite_module(&module, &opts).map_err(|e| PnkError::new("rewrite", e.to_string()))?;
    out.write_to_dir(out_dir, module_name)
        .map_err(|e| PnkError::new("io", format!("write {}: {e}", out_dir.display())))?;
    Ok(hex::encode(Sha256::digest(&out.patched_bin)))
}

enum PackModuleSource {
    Dir(PathBuf),
    Nup {
        reader: Box<NupReader<BufReader<File>>>,
        pkg: NupPackage,
    },
}

fn is_valid_module_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn parse_game_tsv_modules(text: &str) -> Vec<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols[0].trim() == "modules" {
            return cols[1..]
                .iter()
                .flat_map(|c| c.split_whitespace())
                .map(str::to_string)
                .collect();
        }
    }
    Vec::new()
}

fn parse_game_tsv_variants(text: &str) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols[0].trim() != "variant" {
            continue;
        }
        let name = cols.get(1).map(|s| s.trim()).unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let raw_mods = cols
            .get(2)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("main");
        let mods = raw_mods
            .replace(',', " ")
            .split_whitespace()
            .map(str::to_string)
            .collect();
        out.push((name.to_string(), mods));
    }
    out
}

fn select_nup_exefs_package<R: Read + Seek>(
    nup: &NupReader<R>,
    selector: &str,
) -> Result<NupPackage, PnkError> {
    let pkg = nup
        .select_package(selector)
        .map_err(|e| PnkError::new("archive", format!("select NUP package {selector:?}: {e}")))?
        .clone();
    if selector.is_empty() && pkg.exefs_dir == NUP_NONE && pkg.kind == NupPackageKind::Update {
        if let Some(base) = nup
            .packages()
            .iter()
            .find(|p| p.kind == NupPackageKind::Base && p.program_index == pkg.program_index)
        {
            if base.exefs_dir != NUP_NONE {
                return Ok(base.clone());
            }
        }
    }
    if pkg.exefs_dir == NUP_NONE {
        return Err(PnkError::new(
            "archive",
            format!("NUP package {selector:?} has no exefs directory"),
        ));
    }
    Ok(pkg)
}

fn resolve_pack_source(dump_spec: &str) -> Result<PackModuleSource, PnkError> {
    let trimmed = dump_spec.trim();
    if trimmed.is_empty() {
        return Err(PnkError::new("rewrite_arg", "dumpPath is empty"));
    }
    let direct = Path::new(trimmed);
    if direct.is_dir() {
        let exefs_dir = if !direct.join("main").is_file() && direct.join("exefs").is_dir() {
            direct.join("exefs")
        } else {
            direct.to_path_buf()
        };
        return Ok(PackModuleSource::Dir(exefs_dir));
    }

    let (nup_path, selector) = if direct.is_file() {
        (direct.to_path_buf(), String::new())
    } else if let Some((path_part, sel_part)) = trimmed.rsplit_once('#') {
        let np = Path::new(path_part);
        if !np.is_file() {
            return Err(PnkError::new(
                "io",
                format!("rewrite_pack ({}): NUP file not found", np.display()),
            ));
        }
        (np.to_path_buf(), sel_part.trim().to_string())
    } else {
        return Err(PnkError::new(
            "io",
            format!("rewrite_pack ({trimmed}): dump path does not exist"),
        ));
    };

    let mut file = File::open(&nup_path)
        .map_err(|e| PnkError::new("io", format!("open {}: {e}", nup_path.display())))?;
    let head = read_prefix_from_file(&mut file, &nup_path, 4)?;
    if !head.starts_with(&NUP_MAGIC) {
        return Err(PnkError::new(
            "archive_format",
            format!("rewrite_pack ({}): expected NUP container", nup_path.display()),
        ));
    }
    let nup = NupReader::open(BufReader::new(file))
        .map_err(|e| PnkError::new("archive", format!("open NUP {}: {e}", nup_path.display())))?;
    let pkg = select_nup_exefs_package(&nup, &selector)?;
    Ok(PackModuleSource::Nup {
        reader: Box::new(nup),
        pkg,
    })
}

fn nup_lookup_exefs_file(
    nup: &mut NupReader<BufReader<File>>,
    pkg: &NupPackage,
    mod_name: &str,
) -> Result<Option<NupFileRecord>, PnkError> {
    match nup.find_in_package(pkg, NupSubtree::Exefs, mod_name) {
        Ok(NupNode::File(f)) => Ok(Some(f)),
        Ok(NupNode::Dir(_)) => Ok(None),
        Err(ArchiveError::NotFound { .. }) => Ok(None),
        Err(e) => Err(map_archive_err(e)),
    }
}

fn module_exists_in_source(
    src: &mut PackModuleSource,
    mod_name: &str,
) -> Result<bool, PnkError> {
    match src {
        PackModuleSource::Dir(dir) => Ok(dir.join(mod_name).is_file()),
        PackModuleSource::Nup { reader, pkg } => {
            Ok(nup_lookup_exefs_file(reader, pkg, mod_name)?.is_some())
        }
    }
}

fn build_id_from_head(head: &[u8]) -> Option<String> {
    if head.len() >= 0x50 && (&head[0..4] == b"NSO0" || &head[0x10..0x14] == b"NRO0") {
        Some(hex::encode(&head[0x40..0x50]))
    } else {
        None
    }
}

fn read_module_build_id(
    src: &mut PackModuleSource,
    mod_name: &str,
) -> Result<Option<String>, PnkError> {
    match src {
        PackModuleSource::Dir(dir) => {
            let p = dir.join(mod_name);
            let head = read_header_prefix(&p, 0x60)?;
            Ok(build_id_from_head(&head))
        }
        PackModuleSource::Nup { reader, pkg } => {
            let Some(file_rec) = nup_lookup_exefs_file(reader, pkg, mod_name)? else {
                return Ok(None);
            };
            let mut stream = reader.open_file_node(&file_rec).map_err(map_archive_err)?;
            let mut head = [0u8; 0x60];
            let mut total = 0usize;
            while total < head.len() {
                let n = stream
                    .read(&mut head[total..])
                    .map_err(|e| PnkError::new("io", format!("read header {mod_name}: {e}")))?;
                if n == 0 {
                    break;
                }
                total += n;
            }
            Ok(build_id_from_head(&head[..total]))
        }
    }
}

fn read_module_bytes(
    src: &mut PackModuleSource,
    mod_name: &str,
) -> Result<Vec<u8>, PnkError> {
    match src {
        PackModuleSource::Dir(dir) => {
            let p = dir.join(mod_name);
            let meta = fs::metadata(&p)
                .map_err(|e| PnkError::new("io", format!("rewrite_pack ({}): {e}", p.display())))?;
            if !meta.is_file() {
                return Err(PnkError::new(
                    "io",
                    format!("rewrite_pack ({}): not a regular file", p.display()),
                ));
            }
            if meta.len() > MAX_NSO_FILE_BYTES {
                return Err(PnkError::new(
                    "size",
                    format!(
                        "rewrite_pack ({}) exceeds {MAX_NSO_FILE_BYTES} byte limit ({} bytes)",
                        p.display(),
                        meta.len()
                    ),
                ));
            }
            fs::read(&p).map_err(|e| PnkError::new("io", format!("read {}: {e}", p.display())))
        }
        PackModuleSource::Nup { reader, pkg } => {
            let file_rec = nup_lookup_exefs_file(reader, pkg, mod_name)?.ok_or_else(|| {
                PnkError::new("io", format!("missing exefs/{mod_name} in NUP package"))
            })?;
            if file_rec.size > MAX_NSO_FILE_BYTES {
                return Err(PnkError::new(
                    "size",
                    format!(
                        "rewrite_pack (exefs/{mod_name}) exceeds {MAX_NSO_FILE_BYTES} byte limit ({} bytes)",
                        file_rec.size
                    ),
                ));
            }
            let mut stream = reader.open_file_node(&file_rec).map_err(map_archive_err)?;
            let mut raw = Vec::with_capacity(file_rec.size as usize);
            stream
                .read_to_end(&mut raw)
                .map_err(|e| PnkError::new("io", format!("read exefs/{mod_name} from NUP: {e}")))?;
            if raw.len() as u64 != file_rec.size {
                return Err(PnkError::new(
                    "archive",
                    format!(
                        "short read for exefs/{mod_name} in NUP (got {}, expected {})",
                        raw.len(),
                        file_rec.size
                    ),
                ));
            }
            let digest: [u8; 32] = Sha256::digest(&raw).into();
            if digest != file_rec.sha256 {
                return Err(PnkError::new(
                    "archive",
                    format!("SHA-256 mismatch for exefs/{mod_name} in NUP"),
                ));
            }
            Ok(raw)
        }
    }
}

fn select_pack_modules(
    src: &mut PackModuleSource,
    game_modules: &[String],
    builds: &[rewriter::ProfileBuild],
    modules_csv: &str,
) -> Result<Vec<String>, PnkError> {
    let trimmed = modules_csv.trim();
    if !trimmed.is_empty() {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for part in trimmed.split(',') {
            let m = part.trim();
            if m.is_empty() {
                continue;
            }
            if !is_valid_module_name(m) {
                return Err(PnkError::new(
                    "rewrite_arg",
                    format!("invalid module name {m:?}"),
                ));
            }
            if seen.insert(m.to_string()) {
                out.push(m.to_string());
            }
        }
        if out.is_empty() {
            return Err(PnkError::new("rewrite_arg", "modulesCsv resolved to empty list"));
        }
        return Ok(out);
    }

    if game_modules.is_empty() {
        return Err(PnkError::new(
            "rewrite_arg",
            "game.tsv has no modules row and modulesCsv is empty",
        ));
    }
    for m in game_modules {
        if !is_valid_module_name(m) {
            return Err(PnkError::new(
                "rewrite_arg",
                format!("invalid module name in game.tsv: {m:?}"),
            ));
        }
    }

    let mut have = Vec::new();
    for m in game_modules {
        if module_exists_in_source(src, m)? {
            have.push(m.clone());
        }
    }
    if have.len() == game_modules.len() {
        return Ok(game_modules.to_vec());
    }

    for row in builds {
        let want: Vec<String> = game_modules
            .iter()
            .filter(|m| row.modules.contains_key(*m))
            .cloned()
            .collect();
        if !want.is_empty() && want == have {
            let mut all_match = true;
            for m in &want {
                let Some(bid) = read_module_build_id(src, m)? else {
                    all_match = false;
                    break;
                };
                if row.modules.get(m).map(String::as_str) != Some(bid.as_str()) {
                    all_match = false;
                    break;
                }
            }
            if all_match {
                return Ok(have);
            }
        }
    }

    if have.iter().any(|m| m == "main") {
        Ok(have)
    } else {
        Ok(game_modules.to_vec())
    }
}

fn track_module_outputs(out_dir: &Path, mod_name: &str, written_files: &mut Vec<PathBuf>) {
    for ext in [
        "patched.bin",
        "fixups.tsv",
        "gates.tsv",
        "sites.tsv",
        "cuts.tsv",
        "obs.tsv",
        "changed.tsv",
        "orig.bin",
        "match.tsv",
        "android.key",
    ] {
        written_files.push(out_dir.join(format!("{mod_name}.{ext}")));
    }
}

fn cleanup_written_pack_outputs(written_files: &[PathBuf], created_dirs: &[PathBuf]) {
    for p in written_files {
        let _ = fs::remove_file(p);
    }
    for d in created_dirs.iter().rev() {
        let _ = fs::remove_dir(d);
    }
}

/// Pure-Rust multi-module pack rewriter supporting `exefs/` directories, `.nup` (`path` or `path#selector`),
/// `game.tsv`, `patches.tsv`, `sdk_patches.tsv` (+ built-in SDK match rules), and `DM_PATCH_VARIANT` / `game.tsv` variants.
pub fn rewrite_pack_modules(
    dump_spec: &str,
    out_pack_dir: &Path,
    game_dir: &Path,
    sdk_patches_tsv: Option<&Path>,
    modules_csv: &str,
    variant: Option<&str>,
) -> Result<String, PnkError> {
    let t0 = Instant::now();
    if game_dir.join("patches.py").is_file() {
        return Err(PnkError::new(
            "patches_py",
            format!("{}: patches.py requires CPython rewriter", game_dir.display()),
        ));
    }

    let game_tsv_path = game_dir.join("game.tsv");
    let game_tsv_text = fs::read_to_string(&game_tsv_path)
        .map_err(|e| PnkError::new("io", format!("read {}: {e}", game_tsv_path.display())))?;
    let builds = rewriter::parse_game_tsv_builds(&game_tsv_text);
    let game_modules = parse_game_tsv_modules(&game_tsv_text);
    let game_variants = parse_game_tsv_variants(&game_tsv_text);

    let explicit_variant = variant.map(str::trim).filter(|s| !s.is_empty());
    if let Some(v) = explicit_variant
        && !v.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Err(PnkError::new(
            "rewrite_arg",
            format!("variant name {v:?} must be ASCII alphanumeric"),
        ));
    }

    let mut tables = rewriter::PatchTables::default();
    if let Some(sdk_path) = sdk_patches_tsv
        && !sdk_path.as_os_str().is_empty()
        && sdk_path.is_file()
    {
        let parsed = rewriter::parse_patches_tsv_file(sdk_path)
            .map_err(|e| PnkError::new("patches", e.to_string()))?;
        tables
            .merge(parsed)
            .map_err(|e| PnkError::new("patches", e.to_string()))?;
    }
    let patches_tsv_path = game_dir.join("patches.tsv");
    if patches_tsv_path.is_file() {
        let parsed = rewriter::parse_patches_tsv_file(&patches_tsv_path)
            .map_err(|e| PnkError::new("patches", e.to_string()))?;
        tables
            .merge(parsed)
            .map_err(|e| PnkError::new("patches", e.to_string()))?;
    }
    let sdk_match_rules = rewriter::nso_match::builtin_sdk_match_rules();

    let mut source = resolve_pack_source(dump_spec)?;
    let selected_modules =
        select_pack_modules(&mut source, &game_modules, &builds, modules_csv)?;
    for mod_name in &selected_modules {
        if !module_exists_in_source(&mut source, mod_name)? {
            return Err(PnkError::new(
                "io",
                format!("missing required module {mod_name:?} in {dump_spec}"),
            ));
        }
    }

    if explicit_variant.is_none() {
        for (v_name, v_mods) in &game_variants {
            if !v_name.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return Err(PnkError::new(
                    "rewrite_arg",
                    format!("variant name {v_name:?} is not ASCII alphanumeric"),
                ));
            }
            for vm in v_mods {
                if !selected_modules.iter().any(|m| m == vm) {
                    return Err(PnkError::new(
                        "rewrite_arg",
                        format!("variant {v_name} names module {vm}, which is not in selected modules"),
                    ));
                }
            }
        }
    }

    let out_existed = out_pack_dir.exists();
    fs::create_dir_all(out_pack_dir)
        .map_err(|e| PnkError::new("io", format!("create {}: {e}", out_pack_dir.display())))?;
    let mut created_dirs = Vec::new();
    if !out_existed {
        created_dirs.push(out_pack_dir.to_path_buf());
    }
    let mut written_files = Vec::new();

    let mut rewrite_one = |mod_name: &str,
                           dest_dir: &Path,
                           var_opt: Option<&str>,
                           written: &mut Vec<PathBuf>|
     -> Result<RewritePackModuleSummary, PnkError> {
        let m0 = Instant::now();
        let raw = read_module_bytes(&mut source, mod_name)?;
        let input_sha256 = hex::encode(Sha256::digest(&raw));
        let module = load_module(&raw, mod_name).map_err(|e| PnkError::new("nso", e.to_string()))?;
        drop(raw);
        let opts = RewriteOptions {
            module_name: mod_name,
            target: RewriteTarget::Android,
            patch_tables: Some(&tables),
            match_rules: Some(&sdk_match_rules),
            profile_builds: Some(&builds),
            variant: var_opt,
            ..Default::default()
        };
        let out = rewrite_module(&module, &opts).map_err(|e| PnkError::new("rewrite", e.to_string()))?;
        let patched_sha256 = hex::encode(Sha256::digest(&out.patched_bin));
        let build_id = out.build_id.clone();

        // Remove stale android.key and stale match.tsv before writing new outputs.
        let _ = fs::remove_file(dest_dir.join(format!("{mod_name}.android.key")));
        if out.match_tsv.is_none() {
            let _ = fs::remove_file(dest_dir.join(format!("{mod_name}.match.tsv")));
        }
        track_module_outputs(dest_dir, mod_name, written);
        out.write_to_dir(dest_dir, mod_name)
            .map_err(|e| PnkError::new("io", format!("write {}: {e}", dest_dir.display())))?;

        let elapsed_ms = u64::try_from(m0.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(RewritePackModuleSummary {
            name: mod_name.to_string(),
            build_id,
            input_sha256,
            patched_sha256,
            elapsed_ms,
            variant: var_opt.map(str::to_string),
        })
    };

    let mut modules_out = Vec::with_capacity(selected_modules.len());
    for mod_name in &selected_modules {
        match rewrite_one(mod_name, out_pack_dir, explicit_variant, &mut written_files) {
            Ok(summary) => modules_out.push(summary),
            Err(err) => {
                cleanup_written_pack_outputs(&written_files, &created_dirs);
                return Err(err);
            }
        }
    }

    let mut variants_out = Vec::new();
    if explicit_variant.is_none() {
        for (v_name, v_mods) in &game_variants {
            let v_dir = out_pack_dir.join(v_name);
            let v_existed = v_dir.exists();
            if let Err(e) = fs::create_dir_all(&v_dir) {
                cleanup_written_pack_outputs(&written_files, &created_dirs);
                return Err(PnkError::new("io", format!("create {}: {e}", v_dir.display())));
            }
            if !v_existed {
                created_dirs.push(v_dir.clone());
            }
            for vm in v_mods {
                match rewrite_one(vm, &v_dir, Some(v_name.as_str()), &mut written_files) {
                    Ok(summary) => variants_out.push(summary),
                    Err(err) => {
                        cleanup_written_pack_outputs(&written_files, &created_dirs);
                        return Err(err);
                    }
                }
            }
        }
    }

    let total_elapsed_ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
    let res = RewritePackResult {
        ok: true,
        target: "android".to_string(),
        total_elapsed_ms,
        modules_count: modules_out.len(),
        modules: modules_out,
        variants: variants_out,
    };
    to_json_string(&res)
}

fn read_header_prefix(path: &Path, max_len: usize) -> Result<Vec<u8>, PnkError> {
    let mut f = File::open(path)
        .map_err(|e| PnkError::new("io", format!("open {}: {e}", path.display())))?;
    read_prefix_from_file(&mut f, path, max_len)
}

fn read_prefix_from_file(f: &mut File, path: &Path, max_len: usize) -> Result<Vec<u8>, PnkError> {
    let mut buf = vec![0u8; max_len];
    let mut total = 0usize;
    while total < max_len {
        let n = f
            .read(&mut buf[total..])
            .map_err(|e| PnkError::new("io", format!("read {}: {e}", path.display())))?;
        if n == 0 {
            break;
        }
        total += n;
    }
    buf.truncate(total);
    Ok(buf)
}

fn parse_nup_subtree_name(s: &str) -> Option<NupSubtree> {
    match s {
        "romfs" => Some(NupSubtree::Romfs),
        "exefs" => Some(NupSubtree::Exefs),
        "root" => Some(NupSubtree::Root),
        _ => None,
    }
}

fn nup_dlc_index(addon_tid: u64, app_tid: u64) -> Option<u64> {
    const TITLE_NUMBER_MASK: u64 = 0x00FF_FFFF_FFFF_FFFF;
    let addon_num = addon_tid & TITLE_NUMBER_MASK;
    let app_base = (app_tid & TITLE_NUMBER_MASK) & !0xFFF;
    let idx = addon_num.checked_sub(app_base)?.checked_sub(0x1000)?;
    if (1..=2000).contains(&idx) {
        Some(idx)
    } else {
        None
    }
}

// Match shader_split.py's capture order and source names. Leave missing
// or invalid captures to the existing profile check and fallback path.
fn scan_captures(dir: &Path, collector: &mut ShaderCollector, limit: usize) -> Result<(), PnkError> {
    let io = |e: std::io::Error| PnkError::new("split", format!("GLSLC capture: {e}"));
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).map_err(io)? {
        let entry = entry.map_err(io)?;
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(|| PnkError::new("split", "invalid capture name"))?;
        if name.ends_with(".glslc") && !name.starts_with("._") {
            if !entry.file_type().map_err(io)?.is_file() {
                return Err(PnkError::new("split", "expected a regular GLSLC capture"));
            }
            files.push(name.to_owned());
        }
    }
    files.sort_unstable();
    let mut bytes = Vec::new();
    for name in files {
        bytes.clear();
        let file = File::open(dir.join(&name)).map_err(io)?;
        file.take(limit as u64 + 1).read_to_end(&mut bytes).map_err(io)?;
        if bytes.len() > limit {
            return Err(PnkError::new("split", "GLSLC capture exceeds scan limit"));
        }
        let label = format!("/glslc_capture/{name}");
        shader_split::extract_glslc(&bytes, &label, true)
            .and_then(|items| collector.extend(items))
            .map_err(|e| PnkError::new("split", e.to_string()))?;
    }
    Ok(())
}

fn scan_nup_input(
    input_path: &Path,
    selector: &str,
    subtrees: &[NupSubtree],
    include_addons: bool,
    collector: &mut ShaderCollector,
) -> Result<(), PnkError> {
    let file = File::open(input_path)
        .map_err(|e| PnkError::new("io", format!("open {}: {e}", input_path.display())))?;
    let mut nup = NupReader::open(BufReader::new(file))
        .map_err(|e| PnkError::new("archive", format!("open NUP {}: {e}", input_path.display())))?;
    let pkg = nup
        .select_package(selector)
        .map_err(|e| PnkError::new("archive", format!("select NUP package {selector:?}: {e}")))?
        .clone();
    // PackService sets J from the split's memory plan, including the cap
    // when the Python rewriter runs alongside it. Other callers stay serial.
    let workers = std::env::var("J")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(1);
    let prefix = if pkg.kind == NupPackageKind::Addon {
        let idx = nup
            .packages()
            .iter()
            .find(|p| matches!(p.kind, NupPackageKind::Base | NupPackageKind::Update))
            .and_then(|app_pkg| nup_dlc_index(pkg.title_id, app_pkg.title_id))
            .unwrap_or(pkg.title_id & 0xfff);
        Some(format!("/aoc/{idx}"))
    } else {
        None
    };
    for &st in subtrees {
        if st == NupSubtree::Romfs && subtrees.contains(&NupSubtree::Exefs)
            && matches!(pkg.kind, NupPackageKind::Base | NupPackageKind::Update)
        {
            if let Some(dir) = std::env::var_os("DM_GLSLC_CAPTURE").filter(|s| !s.is_empty()) {
                scan_captures(Path::new(&dir), collector, DEFAULT_MAX_BLOB_BYTES)?;
            }
        }
        let label = prefix.as_deref().filter(|_| st == NupSubtree::Romfs);
        scan_nup_subtree_with_workers(
            &mut nup, &pkg, st, label, collector, DEFAULT_MAX_BLOB_BYTES, workers,
        )
        .map_err(|e| PnkError::new("split", e.to_string()))?;
    }
    if include_addons && !matches!(pkg.kind, NupPackageKind::Addon | NupPackageKind::AddonUpdate) {
        let mut by_tid: BTreeMap<u64, NupPackage> = BTreeMap::new();
        for p in nup.packages() {
            if p.kind == NupPackageKind::Addon
                && p.romfs_dir != archives::nup::NUP_NONE
                && by_tid.get(&p.title_id).is_none_or(|cur| p.version > cur.version)
            {
                by_tid.insert(p.title_id, p.clone());
            }
        }
        let mut addons: BTreeMap<(u64, u64), NupPackage> = BTreeMap::new();
        for addon_pkg in by_tid.into_values() {
            if let Some(idx) = nup_dlc_index(addon_pkg.title_id, pkg.title_id) {
                addons.insert((idx, addon_pkg.title_id), addon_pkg);
            }
        }
        for ((idx, _), addon_pkg) in &addons {
            let pfx = format!("/aoc/{idx}");
            scan_nup_subtree_with_workers(
                &mut nup,
                addon_pkg,
                NupSubtree::Romfs,
                Some(&pfx),
                collector,
                DEFAULT_MAX_BLOB_BYTES,
                workers,
            )
            .map_err(|e| PnkError::new("split", e.to_string()))?;
        }
    }
    Ok(())
}

fn scan_nso_input(input_path: &Path, collector: &mut ShaderCollector) -> Result<(), PnkError> {
    let meta = fs::metadata(input_path)
        .map_err(|e| PnkError::new("io", format!("stat {}: {e}", input_path.display())))?;
    if meta.len() > MAX_NSO_FILE_BYTES {
        return Err(PnkError::new(
            "size",
            format!(
                "NSO ({}) exceeds {MAX_NSO_FILE_BYTES} byte limit ({} bytes)",
                input_path.display(),
                meta.len()
            ),
        ));
    }
    let name = input_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("main");
    let raw = fs::read(input_path)
        .map_err(|e| PnkError::new("io", format!("read {}: {e}", input_path.display())))?;
    let module = load_module(&raw, name).map_err(|e| PnkError::new("nso", e.to_string()))?;
    scan_blob(&module.image, name, collector).map_err(|e| PnkError::new("split", e.to_string()))
}

fn scan_romfs_input(input_path: &Path, collector: &mut ShaderCollector) -> Result<(), PnkError> {
    let file = File::open(input_path)
        .map_err(|e| PnkError::new("io", format!("open {}: {e}", input_path.display())))?;
    let mut romfs = RomFsReader::open(BufReader::new(file))
        .map_err(|e| PnkError::new("archive", format!("open RomFS {}: {e}", input_path.display())))?;
    scan_switch_romfs(&mut romfs, collector, DEFAULT_MAX_BLOB_BYTES)
        .map_err(|e| PnkError::new("split", e.to_string()))
}

fn scan_pfs0_input(input_path: &Path, collector: &mut ShaderCollector) -> Result<(), PnkError> {
    let file = File::open(input_path)
        .map_err(|e| PnkError::new("io", format!("open {}: {e}", input_path.display())))?;
    let mut pfs0 = Pfs0Reader::open(BufReader::new(file))
        .map_err(|e| PnkError::new("archive", format!("open PFS0 {}: {e}", input_path.display())))?;
    scan_pfs0(&mut pfs0, "", collector, DEFAULT_MAX_BLOB_BYTES)
        .map_err(|e| PnkError::new("split", e.to_string()))
}

fn scan_uepak_input(input_path: &Path, collector: &mut ShaderCollector) -> Result<(), PnkError> {
    let file = File::open(input_path)
        .map_err(|e| PnkError::new("io", format!("open {}: {e}", input_path.display())))?;
    let label = input_path
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| format!("/{s}"))
        .unwrap_or_else(|| "/pak".to_string());
    scan_ue_pak(BufReader::new(file), &label, None, collector, DEFAULT_MAX_BLOB_BYTES)
        .map_err(|e| PnkError::new("split", e.to_string()))
}

fn scan_ushaderbytecode_input(
    input_path: &Path,
    collector: &mut ShaderCollector,
) -> Result<(), PnkError> {
    let file = File::open(input_path)
        .map_err(|e| PnkError::new("io", format!("open {}: {e}", input_path.display())))?;
    let label = input_path
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| format!("/{s}"))
        .unwrap_or_else(|| "/archive.ushaderbytecode".to_string());
    scan_ushaderbytecode_v2(BufReader::new(file), &label, collector, DEFAULT_MAX_BLOB_BYTES)
        .map_err(|e| PnkError::new("split", e.to_string()))
}

fn scan_unityfs_input(input_path: &Path, collector: &mut ShaderCollector) -> Result<(), PnkError> {
    let file = File::open(input_path)
        .map_err(|e| PnkError::new("io", format!("open {}: {e}", input_path.display())))?;
    let label = input_path
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| format!("/{s}"))
        .unwrap_or_else(|| "/bundle.unityfs".to_string());
    let mut trees = archives::unityfs::TypeTreeCache::new();
    scan_unityfs(
        BufReader::new(file),
        &label,
        &archives::unityfs::CommonStringTable::empty(),
        &mut trees,
        collector,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .map_err(|e| PnkError::new("split", e.to_string()))
}

/// Pure-Rust implementation of `nativeSplitShaders`:
/// scans `input_path` (directory, `.romfs`, `.pfs0`/`.nsp`, `.nup`, `.nso`, or single shader/archive blob),
/// deduplicates shaders streamingly, writes `shader_map.tsv` + `shader_facts.tsv` + `.bin` packages to `out_dir`,
/// and returns JSON summary.
pub fn split_shaders_to_dir(
    input_path: &Path,
    out_dir: &Path,
    mode_str: &str,
) -> Result<String, PnkError> {
    split_shaders_to_dir_with(input_path, out_dir, mode_str, SplitConfig::default())
}

/// As [`split_shaders_to_dir`], with the game profile's split settings (`shader_groups`, `shader_note`, `shader_key_skip` of its
/// `game.tsv`), so the tables group and key the shaders as `shader_split.py` does for that game; `None` = no profile
pub fn split_shaders_to_dir_with_profile(
    input_path: &Path,
    out_dir: &Path,
    mode_str: &str,
    game_tsv: Option<&Path>,
) -> Result<String, PnkError> {
    let config = match game_tsv {
        Some(p) => {
            let text = fs::read_to_string(p).map_err(|e| PnkError::new("io", format!("read profile {}: {e}", p.display())))?;
            SplitConfig::from_game_tsv(&text).map_err(|e| PnkError::new("profile", format!("{}: {e}", p.display())))?
        }
        None => SplitConfig::default(),
    };
    split_shaders_to_dir_with(input_path, out_dir, mode_str, config)
}

// The pack service stays alive for translation. Its split thread can retain
// freed pages after the last Rust allocation, with no later allocation to
// trigger mimalloc's normal deferred purge. Collect after the split drops all
// buffers, on both success and fallback, before starting the translator.
#[cfg(target_os = "android")]
struct ReleaseSplitPages;

#[cfg(target_os = "android")]
impl Drop for ReleaseSplitPages {
    fn drop(&mut self) {
        unsafe extern "C" {
            fn mi_collect(force: bool);
        }
        // SAFETY: Android links mimalloc v2 as GLOBAL. This collects only
        // unused pages on the calling heap and does not invalidate live data.
        unsafe { mi_collect(true) };
    }
}

fn split_shaders_to_dir_with(
    input_path: &Path,
    out_dir: &Path,
    mode_str: &str,
    config: SplitConfig,
) -> Result<String, PnkError> {
    #[cfg(target_os = "android")]
    let _release = ReleaseSplitPages;
    let t0 = Instant::now();
    let meta = fs::metadata(input_path)
        .map_err(|e| PnkError::new("io", format!("split_shaders ({}): {e}", input_path.display())))?;
    let mut collector = ShaderCollector::new(config);
    let mode_trimmed = mode_str.trim();

    let resolved_mode: String = if mode_trimmed == "nspdirect" || ((mode_trimmed.is_empty() || mode_trimmed == "auto") && meta.is_dir() && nsp_direct::is_direct(input_path)) {
        // a direct NSP/XCI dump folder (nsp-direct.tsv): the extracted ExeFS, the encrypted RomFS and add-ons where they are
        nsp_direct::scan(input_path, &mut collector)?;
        "nspdirect".to_string()
    } else if mode_trimmed.is_empty() || mode_trimmed == "auto" {
        if meta.is_dir() {
            scan_directory(input_path, &mut collector, DEFAULT_MAX_BLOB_BYTES)
                .map_err(|e| PnkError::new("split", e.to_string()))?;
            "directory".to_string()
        } else if meta.is_file() {
            let head = read_header_prefix(input_path, 0x50)?;
            if head.starts_with(&NUP_MAGIC) {
                scan_nup_input(input_path, "", &[NupSubtree::Exefs, NupSubtree::Romfs], true, &mut collector)?;
                "nup".to_string()
            } else if head.starts_with(&PFS0_MAGIC) {
                scan_pfs0_input(input_path, &mut collector)?;
                "pfs0".to_string()
            } else if head.starts_with(&NSO_MAGIC) {
                scan_nso_input(input_path, &mut collector)?;
                "nso".to_string()
            } else if head.starts_with(&UNITYFS_MAGIC) {
                scan_unityfs_input(input_path, &mut collector)?;
                "unityfs".to_string()
            } else if meta.len() >= 0x2d
                && File::open(input_path)
                    .ok()
                    .and_then(|mut f| parse_pak_footer(&mut f, meta.len()).ok())
                    .is_some()
            {
                scan_uepak_input(input_path, &mut collector)?;
                "uepak".to_string()
            } else if input_path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ushaderbytecode"))
            {
                scan_ushaderbytecode_input(input_path, &mut collector)?;
                "ushaderbytecode".to_string()
            } else if input_path.extension().is_some_and(|ext| ext == "romfs")
                || (head.len() >= 8
                    && u64::from_le_bytes(head[0..8].try_into().unwrap()) == 0x50
                    && File::open(input_path)
                        .ok()
                        .and_then(|f| RomFsReader::open(BufReader::new(f)).ok())
                        .is_some())
            {
                scan_romfs_input(input_path, &mut collector)?;
                "romfs".to_string()
            } else {
                let fname = input_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("blob");
                scan_file_path(input_path, fname, &mut collector, DEFAULT_MAX_BLOB_BYTES)
                    .map_err(|e| PnkError::new("split", e.to_string()))?;
                "file".to_string()
            }
        } else {
            return Err(PnkError::new(
                "io",
                format!("split_shaders ({}): unsupported path type", input_path.display()),
            ));
        }
    } else {
        match mode_trimmed {
            "dir" | "directory" => {
                if !meta.is_dir() {
                    return Err(PnkError::new(
                        "io",
                        format!("split_shaders ({}): expected directory for mode {mode_trimmed:?}", input_path.display()),
                    ));
                }
                scan_directory(input_path, &mut collector, DEFAULT_MAX_BLOB_BYTES)
                    .map_err(|e| PnkError::new("split", e.to_string()))?;
                "directory".to_string()
            }
            "romfs" => {
                if !meta.is_file() {
                    return Err(PnkError::new(
                        "io",
                        format!("split_shaders ({}): expected file for mode \"romfs\"", input_path.display()),
                    ));
                }
                let head = read_header_prefix(input_path, 4)?;
                if head.starts_with(&NUP_MAGIC) {
                    scan_nup_input(input_path, "", &[NupSubtree::Romfs], false, &mut collector)?;
                    "nup:romfs".to_string()
                } else {
                    scan_romfs_input(input_path, &mut collector)?;
                    "romfs".to_string()
                }
            }
            "exefs" | "root" => {
                if !meta.is_file() {
                    return Err(PnkError::new(
                        "io",
                        format!("split_shaders ({}): expected NUP file for mode {mode_trimmed:?}", input_path.display()),
                    ));
                }
                let st = parse_nup_subtree_name(mode_trimmed).unwrap();
                scan_nup_input(input_path, "", &[st], false, &mut collector)?;
                format!("nup:{mode_trimmed}")
            }
            "pfs0" | "nsp" => {
                if !meta.is_file() {
                    return Err(PnkError::new(
                        "io",
                        format!("split_shaders ({}): expected file for mode {mode_trimmed:?}", input_path.display()),
                    ));
                }
                scan_pfs0_input(input_path, &mut collector)?;
                "pfs0".to_string()
            }
            "nso" => {
                if !meta.is_file() {
                    return Err(PnkError::new(
                        "io",
                        format!("split_shaders ({}): expected file for mode \"nso\"", input_path.display()),
                    ));
                }
                scan_nso_input(input_path, &mut collector)?;
                "nso".to_string()
            }
            "uepak" | "pak" => {
                if !meta.is_file() {
                    return Err(PnkError::new(
                        "io",
                        format!("split_shaders ({}): expected file for mode {mode_trimmed:?}", input_path.display()),
                    ));
                }
                scan_uepak_input(input_path, &mut collector)?;
                "uepak".to_string()
            }
            "ushaderbytecode" => {
                if !meta.is_file() {
                    return Err(PnkError::new(
                        "io",
                        format!("split_shaders ({}): expected file for mode \"ushaderbytecode\"", input_path.display()),
                    ));
                }
                scan_ushaderbytecode_input(input_path, &mut collector)?;
                "ushaderbytecode".to_string()
            }
            "unityfs" => {
                if !meta.is_file() {
                    return Err(PnkError::new(
                        "io",
                        format!("split_shaders ({}): expected file for mode \"unityfs\"", input_path.display()),
                    ));
                }
                scan_unityfs_input(input_path, &mut collector)?;
                "unityfs".to_string()
            }
            "file" | "blob" => {
                if !meta.is_file() {
                    return Err(PnkError::new(
                        "io",
                        format!("split_shaders ({}): expected file for mode {mode_trimmed:?}", input_path.display()),
                    ));
                }
                let fname = input_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("blob");
                scan_file_path(input_path, fname, &mut collector, DEFAULT_MAX_BLOB_BYTES)
                    .map_err(|e| PnkError::new("split", e.to_string()))?;
                "file".to_string()
            }
            "nup" => {
                if !meta.is_file() {
                    return Err(PnkError::new(
                        "io",
                        format!("split_shaders ({}): expected file for mode \"nup\"", input_path.display()),
                    ));
                }
                scan_nup_input(input_path, "", &[NupSubtree::Exefs, NupSubtree::Romfs], true, &mut collector)?;
                "nup".to_string()
            }
            other if other.starts_with("nup:") => {
                if !meta.is_file() {
                    return Err(PnkError::new(
                        "io",
                        format!("split_shaders ({}): expected file for mode {other:?}", input_path.display()),
                    ));
                }
                let spec = &other["nup:".len()..];
                if let Some(st) = parse_nup_subtree_name(spec) {
                    scan_nup_input(input_path, "", &[st], false, &mut collector)?;
                } else if let Some((sel, st_name)) = spec.rsplit_once('@') {
                    let st = parse_nup_subtree_name(st_name).ok_or_else(|| {
                        PnkError::new("split_arg", format!("unsupported NUP subtree {st_name:?}"))
                    })?;
                    scan_nup_input(input_path, sel, &[st], false, &mut collector)?;
                } else {
                    scan_nup_input(input_path, spec, &[NupSubtree::Exefs, NupSubtree::Romfs], true, &mut collector)?;
                }
                other.to_string()
            }
            other => {
                return Err(PnkError::new(
                    "split_arg",
                    format!("unsupported split mode {other:?}"),
                ));
            }
        }
    };

    let shader_count = collector.seen_count();
    let unique_count = collector.unique_count();
    let split_out = collector
        .finalize()
        .map_err(|e| PnkError::new("split", e.to_string()))?;

    fs::create_dir_all(out_dir)
        .map_err(|e| PnkError::new("io", format!("create out_dir {}: {e}", out_dir.display())))?;
    let pkg_dir = out_dir.join("pkg");
    let map_path = out_dir.join("shader_map.tsv");
    let facts_path = out_dir.join("shader_facts.tsv");
    let pairs_path = out_dir.join("shader_pairs.tsv");
    let pso_pairs_path = out_dir.join("pso_pairs.tsv");

    write_outputs(
        &split_out,
        &pkg_dir,
        &map_path,
        &facts_path,
        Some(&pairs_path),
        Some(&pso_pairs_path),
    )
    .map_err(|e| PnkError::new("split_io", e.to_string()))?;

    // Include buffer destruction and the Android purge in the reported split time.
    drop(split_out);
    #[cfg(target_os = "android")]
    drop(_release);
    let elapsed_ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
    let res = SplitShadersResult {
        ok: true,
        mode: resolved_mode,
        shader_count,
        unique_count,
        map_path: map_path.to_string_lossy().into_owned(),
        elapsed_ms,
    };
    to_json_string(&res)
}

fn sanitize_rel_path(raw: &str) -> Result<PathBuf, PnkError> {
    if raw.is_empty() || raw.contains('\0') || raw.contains('\\') || raw.starts_with('/') {
        return Err(PnkError::new(
            "path_traversal",
            format!("unsafe archive entry path {raw:?}"),
        ));
    }
    let mut rel = PathBuf::new();
    for seg in raw.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains(':') {
            return Err(PnkError::new(
                "path_traversal",
                format!("unsafe archive entry segment in {raw:?}"),
            ));
        }
        rel.push(seg);
    }
    for comp in rel.components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err(PnkError::new(
                "path_traversal",
                format!("unsafe archive entry component in {raw:?}"),
            ));
        }
    }
    if rel.as_os_str().is_empty() {
        return Err(PnkError::new(
            "path_traversal",
            format!("empty archive entry path {raw:?}"),
        ));
    }
    Ok(rel)
}

fn matches_filter(rel: &str, filter: &str) -> bool {
    let f = filter.trim().trim_start_matches('/');
    if f.is_empty() || f == "*" {
        return true;
    }
    if let Some(suf) = f.strip_prefix('*') {
        return rel.ends_with(suf);
    }
    if let Some(pre) = f.strip_suffix('*') {
        return rel.starts_with(pre);
    }
    let trimmed = f.trim_end_matches('/');
    rel == trimmed || rel.starts_with(&format!("{trimmed}/"))
}

fn open_out_file(out_dir: &Path, rel: &Path) -> Result<BufWriter<File>, PnkError> {
    let target = out_dir.join(rel);
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| PnkError::new("io", format!("create {}: {e}", parent.display())))?;
        }
    }
    let file = File::create(&target)
        .map_err(|e| PnkError::new("io", format!("create {}: {e}", target.display())))?;
    Ok(BufWriter::new(file))
}

fn map_archive_err(err: ArchiveError) -> PnkError {
    match err {
        ArchiveError::InvalidName { detail, .. } => PnkError::new("path_traversal", detail),
        ArchiveError::Io(e) => PnkError::new("io", e.to_string()),
        other => PnkError::new("archive", other.to_string()),
    }
}

/// Pure-Rust implementation of `nativeExtractArchive`:
/// streaming OOM-free extraction (`yaz0`/`pfs0`/`romfs`/`nup`/`sarc`) with strict path-traversal guards.
pub fn extract_archive_to_dir(
    archive_path: &Path,
    out_dir: &Path,
    filter: &str,
) -> Result<String, PnkError> {
    let t0 = Instant::now();
    let meta = fs::metadata(archive_path)
        .map_err(|e| PnkError::new("io", format!("extract_archive ({}): {e}", archive_path.display())))?;
    if !meta.is_file() {
        return Err(PnkError::new(
            "io",
            format!("extract_archive ({}): not a regular file", archive_path.display()),
        ));
    }

    let head = read_header_prefix(archive_path, 0x50)?;
    let mut extracted_files = 0usize;
    let mut total_bytes = 0u64;
    let format_name: &'static str;

    if head.starts_with(&YAZ0_MAGIC) {
        format_name = "yaz0";
        let fname = archive_path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| PnkError::new("io", "invalid archive file name"))?;
        let out_name = if let Some(stem) = fname.strip_suffix(".yaz0") {
            stem.to_string()
        } else if let Some(stem) = fname.strip_suffix(".szs") {
            format!("{stem}.bin")
        } else {
            format!("{fname}.dec")
        };
        let safe_rel = sanitize_rel_path(&out_name)?;
        fs::create_dir_all(out_dir)
            .map_err(|e| PnkError::new("io", format!("create out_dir {}: {e}", out_dir.display())))?;

        let f = File::open(archive_path)
            .map_err(|e| PnkError::new("io", format!("open {}: {e}", archive_path.display())))?;
        let mut dec = Yaz0Reader::new(BufReader::new(f)).map_err(map_archive_err)?;
        if matches_filter(&out_name, filter) {
            let mut writer = open_out_file(out_dir, &safe_rel)?;
            let mut buf = vec![0u8; STREAM_BUF_SIZE];
            loop {
                let n = dec.read_chunk(&mut buf).map_err(map_archive_err)?;
                if n == 0 {
                    break;
                }
                writer
                    .write_all(&buf[..n])
                    .map_err(|e| PnkError::new("io", format!("write {}: {e}", safe_rel.display())))?;
                total_bytes += n as u64;
            }
            writer
                .flush()
                .map_err(|e| PnkError::new("io", format!("flush {}: {e}", safe_rel.display())))?;
            extracted_files = 1;
        }
    } else if head.starts_with(&PFS0_MAGIC) {
        format_name = "pfs0";
        let f = File::open(archive_path)
            .map_err(|e| PnkError::new("io", format!("open {}: {e}", archive_path.display())))?;
        let mut pfs0 = Pfs0Reader::open(BufReader::new(f)).map_err(map_archive_err)?;
        let entries = pfs0.entries().to_vec();
        let mut plan = Vec::with_capacity(entries.len());
        for entry in entries {
            let safe = sanitize_rel_path(&entry.name)?;
            if matches_filter(&entry.name, filter) {
                plan.push((safe, entry));
            }
        }
        fs::create_dir_all(out_dir)
            .map_err(|e| PnkError::new("io", format!("create out_dir {}: {e}", out_dir.display())))?;
        for (safe, entry) in plan {
            let mut writer = open_out_file(out_dir, &safe)?;
            let mut reader = pfs0.open_entry(&entry).map_err(map_archive_err)?;
            let written = copy_stream_bounded(&mut reader, &mut writer, entry.size).map_err(map_archive_err)?;
            writer
                .flush()
                .map_err(|e| PnkError::new("io", format!("flush {}: {e}", safe.display())))?;
            total_bytes += written;
            extracted_files += 1;
        }
    } else if head.starts_with(&SARC_MAGIC) {
        format_name = "sarc";
        let f = File::open(archive_path)
            .map_err(|e| PnkError::new("io", format!("open {}: {e}", archive_path.display())))?;
        let mut sarc = SarcReader::open(BufReader::new(f)).map_err(map_archive_err)?;
        let entries = sarc.entries().to_vec();
        let mut plan = Vec::with_capacity(entries.len());
        for entry in entries {
            let safe = sanitize_rel_path(&entry.name)?;
            if matches_filter(&entry.name, filter) {
                plan.push((safe, entry));
            }
        }
        fs::create_dir_all(out_dir)
            .map_err(|e| PnkError::new("io", format!("create out_dir {}: {e}", out_dir.display())))?;
        for (safe, entry) in plan {
            let mut writer = open_out_file(out_dir, &safe)?;
            let sz = entry.size();
            let mut reader = sarc.open_entry(&entry).map_err(map_archive_err)?;
            let written = copy_stream_bounded(&mut reader, &mut writer, sz).map_err(map_archive_err)?;
            writer
                .flush()
                .map_err(|e| PnkError::new("io", format!("flush {}: {e}", safe.display())))?;
            total_bytes += written;
            extracted_files += 1;
        }
    } else if head.starts_with(&NUP_MAGIC) {
        format_name = "nup";
        let f = File::open(archive_path)
            .map_err(|e| PnkError::new("io", format!("open {}: {e}", archive_path.display())))?;
        let mut nup = NupReader::open(BufReader::new(f)).map_err(map_archive_err)?;
        let pkg = nup.select_package("").map_err(map_archive_err)?.clone();
        let mut plan = Vec::new();
        if pkg.root_dir != NUP_NONE {
            let mut stack = vec![(String::new(), pkg.root_dir)];
            while let Some((prefix, dir_id)) = stack.pop() {
                for node in nup.list_dir_nodes(dir_id).map_err(map_archive_err)? {
                    match node {
                        NupNode::Dir(sub) => {
                            let sub_rel = if prefix.is_empty() {
                                sub.name
                            } else {
                                format!("{prefix}/{}", sub.name)
                            };
                            sanitize_rel_path(&sub_rel)?;
                            stack.push((sub_rel, sub.id));
                        }
                        NupNode::File(file) => {
                            let f_rel = if prefix.is_empty() {
                                file.name.clone()
                            } else {
                                format!("{prefix}/{}", file.name)
                            };
                            let safe = sanitize_rel_path(&f_rel)?;
                            if matches_filter(&f_rel, filter) {
                                plan.push((safe, file));
                            }
                        }
                    }
                }
            }
        }
        fs::create_dir_all(out_dir)
            .map_err(|e| PnkError::new("io", format!("create out_dir {}: {e}", out_dir.display())))?;
        for (safe, file) in plan {
            let mut writer = open_out_file(out_dir, &safe)?;
            let mut reader = nup.open_file_node(&file).map_err(map_archive_err)?;
            let written = copy_stream_bounded(&mut reader, &mut writer, file.size).map_err(map_archive_err)?;
            writer
                .flush()
                .map_err(|e| PnkError::new("io", format!("flush {}: {e}", safe.display())))?;
            total_bytes += written;
            extracted_files += 1;
        }
    } else if (head.len() >= 8 && u64::from_le_bytes(head[0..8].try_into().unwrap()) == 0x50)
        || archive_path.extension().is_some_and(|e| e == "romfs")
    {
        format_name = "romfs";
        let f = File::open(archive_path)
            .map_err(|e| PnkError::new("io", format!("open {}: {e}", archive_path.display())))?;
        let mut romfs = RomFsReader::open(BufReader::new(f)).map_err(map_archive_err)?;
        let mut plan: Vec<(PathBuf, RomFsFileEntry)> = Vec::new();
        let mut walk_err: Option<PnkError> = None;
        romfs
            .walk_files(|rel, entry| {
                match sanitize_rel_path(rel) {
                    Ok(safe) => {
                        if matches_filter(rel, filter) {
                            plan.push((safe, entry.clone()));
                        }
                    }
                    Err(e) => {
                        if walk_err.is_none() {
                            walk_err = Some(e);
                        }
                    }
                }
                Ok(())
            })
            .map_err(map_archive_err)?;
        if let Some(err) = walk_err {
            return Err(err);
        }
        fs::create_dir_all(out_dir)
            .map_err(|e| PnkError::new("io", format!("create out_dir {}: {e}", out_dir.display())))?;
        for (safe, entry) in plan {
            let mut writer = open_out_file(out_dir, &safe)?;
            let mut reader = romfs.open_entry(&entry).map_err(map_archive_err)?;
            let written = copy_stream_bounded(&mut reader, &mut writer, entry.size).map_err(map_archive_err)?;
            writer
                .flush()
                .map_err(|e| PnkError::new("io", format!("flush {}: {e}", safe.display())))?;
            total_bytes += written;
            extracted_files += 1;
        }
    } else {
        return Err(PnkError::new(
            "archive_format",
            format!("unrecognized archive format: {}", archive_path.display()),
        ));
    }

    let elapsed_ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
    let res = ExtractArchiveResult {
        ok: true,
        format: format_name.to_string(),
        extracted_files,
        total_bytes,
        elapsed_ms,
    };
    to_json_string(&res)
}

// `env` below is always the JVM's for the export that passes it on (the exports' only callers are the JVM's native calls)
fn jstring_to_rust(env: *mut JNIEnv, s: jstring) -> Result<String, PnkError> {
    unsafe { jvm::string(env, s) }.map_err(|e| PnkError::new("jni", format!("JNI string error: {e}")))
}

fn make_jstring(env: *mut JNIEnv, s: &str) -> jstring {
    unsafe { jvm::new_string(env, s) }
}

fn run_json_op(env: *mut JNIEnv, f: impl FnOnce() -> Result<String, PnkError>) -> jstring {
    catch_unwind(AssertUnwindSafe(|| match f() {
        Ok(json) => make_jstring(env, &json),
        Err(err) => make_jstring(env, &error_json(&err)),
    }))
    .unwrap_or_else(|_| make_jstring(env, "{\"ok\":false,\"code\":\"panic\",\"error\":\"internal panic\"}"))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeVersion(env: *mut JNIEnv, _cls: jclass) -> jstring {
    catch_unwind(AssertUnwindSafe(|| make_jstring(env, pack_version()))).unwrap_or(std::ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeProbeKit(
    env: *mut JNIEnv,
    _cls: jclass,
    pnk_path: jstring,
) -> jstring {
    run_json_op(env, || {
        let path = jstring_to_rust(env, pnk_path)?;
        trust::probe_kit_file_trusted(Path::new(&path))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeInstallKit(
    env: *mut JNIEnv,
    _cls: jclass,
    pnk_path: jstring,
    dest_dir: jstring,
    allow_tier2: jboolean,
) -> jstring {
    run_json_op(env, || {
        let pnk = jstring_to_rust(env, pnk_path)?;
        let dest = jstring_to_rust(env, dest_dir)?;
        install_kit_file(
            Path::new(&pnk),
            Path::new(&dest),
            &trust::policy_for_kit_file(Path::new(&pnk))?,
            allow_tier2 == JNI_TRUE,
        )
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeCompileProfile(
    env: *mut JNIEnv,
    _cls: jclass,
    runtime_toml_path: jstring,
    out_profile_bin_path: jstring,
) -> jstring {
    run_json_op(env, || {
        let rt = jstring_to_rust(env, runtime_toml_path)?;
        let out = jstring_to_rust(env, out_profile_bin_path)?;
        compile_profile_file(Path::new(&rt), Path::new(&out))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeDiffKitImpact(
    env: *mut JNIEnv,
    _cls: jclass,
    pnk_path: jstring,
    current_pack_dir: jstring,
) -> jstring {
    run_json_op(env, || {
        let pnk = jstring_to_rust(env, pnk_path)?;
        let cur = jstring_to_rust(env, current_pack_dir)?;
        diff_kit_impact_files(Path::new(&pnk), Path::new(&cur), &trust::policy_for_kit_file(Path::new(&pnk))?)
    })
}

/// A GPU and its driver under the names test reports use: `{"gpu":"Adreno 740","group":"adreno-7xx","driver":"turnip"}`. The driver
/// goes by its `VkDriverId`, and by the text only when that is not known (0) or is none of the kinds.
fn gpu_json(name: &str, driver_id: u32, driver: &str) -> String {
    let gpu = pnk::gpu_name(name);
    let kind = match pnk::driver_kind_of_id(driver_id) {
        "other" => pnk::driver_kind(driver),
        k => k,
    };
    serde_json::json!({"gpu": gpu.model, "group": gpu.group, "driver": kind}).to_string()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeGpu(
    env: *mut JNIEnv,
    _cls: jclass,
    name: jstring,
    driver_id: jint,
    driver: jstring,
) -> jstring {
    run_json_op(env, || {
        let name = jstring_to_rust(env, name)?;
        let driver = jstring_to_rust(env, driver)?;
        Ok(wrap_ok_json(gpu_json(&name, u32::try_from(driver_id).unwrap_or(0), &driver)))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativePnkFromFolder(
    env: *mut JNIEnv,
    _cls: jclass,
    dir: jstring,
    out: jstring,
) -> jstring {
    run_json_op(env, || {
        let dir = jstring_to_rust(env, dir)?;
        let out = jstring_to_rust(env, out)?;
        oldkit::pnk_from_folder(Path::new(&dir), Path::new(&out))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeRewriteNso(
    env: *mut JNIEnv,
    _cls: jclass,
    nso_path: jstring,
    out_dir: jstring,
    module_name: jstring,
    target: jstring,
) -> jstring {
    run_json_op(env, || {
        let nso = jstring_to_rust(env, nso_path)?;
        let out = jstring_to_rust(env, out_dir)?;
        let name = jstring_to_rust(env, module_name)?;
        let tgt = jstring_to_rust(env, target)?;
        let sha = rewrite_nso_file(Path::new(&nso), Path::new(&out), &name, &tgt)?;
        Ok(format!("{{\"ok\":true,\"patched_sha256\":\"{sha}\"}}"))
    })
}

// The Python rewriter handles NRRs. Only a successful negative scan may select Rust.
fn nup_has_nrr(path: &Path, selector: &str) -> Result<bool, PnkError> {
    let file = File::open(path).map_err(|e| PnkError::new("io", e.to_string()))?;
    let mut nup = NupReader::open(BufReader::new(file)).map_err(map_archive_err)?;
    let root = nup.select_package(selector).map_err(map_archive_err)?.romfs_dir;
    if root == NUP_NONE {
        return Ok(false);
    }
    nup.contains_file_suffix(root, ".nrr").map_err(map_archive_err)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeNupHasNrr(
    env: *mut JNIEnv,
    _cls: jclass,
    input: jstring,
    selector: jstring,
) -> jboolean {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let path = jstring_to_rust(env, input)?;
        let selector = jstring_to_rust(env, selector)?;
        nup_has_nrr(Path::new(&path), &selector)
    }));
    (!matches!(result, Ok(Ok(false)))) as jboolean
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeRewritePack(
    env: *mut JNIEnv,
    _cls: jclass,
    dump_path: jstring,
    out_pack_dir: jstring,
    game_dir: jstring,
    sdk_patches_tsv_path: jstring,
    modules_csv: jstring,
    variant: jstring,
) -> jstring {
    run_json_op(env, || {
        let dump = jstring_to_rust(env, dump_path)?;
        let out = jstring_to_rust(env, out_pack_dir)?;
        let game = jstring_to_rust(env, game_dir)?;
        let sdk_tsv = jstring_to_rust(env, sdk_patches_tsv_path)?;
        let mods = jstring_to_rust(env, modules_csv)?;
        let var = jstring_to_rust(env, variant)?;
        let sdk_opt = if sdk_tsv.trim().is_empty() {
            None
        } else {
            Some(Path::new(sdk_tsv.trim()))
        };
        let var_opt = if var.trim().is_empty() {
            None
        } else {
            Some(var.trim())
        };
        rewrite_pack_modules(&dump, Path::new(&out), Path::new(&game), sdk_opt, &mods, var_opt)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeSplitShaders(
    env: *mut JNIEnv,
    _cls: jclass,
    input_path: jstring,
    out_dir: jstring,
    mode_str: jstring,
) -> jstring {
    run_json_op(env, || {
        let input = jstring_to_rust(env, input_path)?;
        let out = jstring_to_rust(env, out_dir)?;
        let mode = jstring_to_rust(env, mode_str)?;
        split_shaders_to_dir(Path::new(&input), Path::new(&out), &mode)
    })
}

/// `nativeSplitShaders` with the game profile's `game.tsv` (its split settings); an empty path = no profile
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeSplitShadersProfile(
    env: *mut JNIEnv,
    _cls: jclass,
    input_path: jstring,
    out_dir: jstring,
    mode_str: jstring,
    game_tsv: jstring,
) -> jstring {
    run_json_op(env, || {
        let input = jstring_to_rust(env, input_path)?;
        let out = jstring_to_rust(env, out_dir)?;
        let mode = jstring_to_rust(env, mode_str)?;
        let game = jstring_to_rust(env, game_tsv)?;
        let game = game.trim();
        split_shaders_to_dir_with_profile(Path::new(&input), Path::new(&out), &mode, (!game.is_empty()).then(|| Path::new(game)))
    })
}

#[derive(Debug, Serialize)]
pub struct SpvPassRunSummary {
    pub ok: bool,
    pub abi_version: i32,
    pub model: Option<String>,
    pub passes_applied: Vec<i32>,
    pub last_return: i64,
    pub results: Vec<i64>,
    pub input_bytes: usize,
    pub output_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub out_path: Option<String>,
}

/// Parses a pass specification string as JSON (`[[1],[13,0,1]]` or `[1,29]`)
/// or compact comma-separated entries (`"1,13:0:1"`).
pub fn parse_spv_pass_spec(spec: &str) -> Result<Vec<(i32, Vec<i64>)>, PnkError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(PnkError::new("spv_arg", "empty SPIR-V pass specification"));
    }
    if trimmed.starts_with('[') {
        let val: serde_json::Value = serde_json::from_str(trimmed)
            .map_err(|e| PnkError::new("spv_arg", format!("invalid pass JSON: {e}")))?;
        let arr = val
            .as_array()
            .ok_or_else(|| PnkError::new("spv_arg", "pass JSON must be an array"))?;
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            if let Some(pid) = item.as_i64() {
                let id = i32::try_from(pid)
                    .map_err(|_| PnkError::new("spv_arg", format!("pass ID {pid} out of range")))?;
                out.push((id, Vec::new()));
            } else if let Some(sub) = item.as_array() {
                let first = sub
                    .first()
                    .and_then(|v| v.as_i64())
                    .ok_or_else(|| PnkError::new("spv_arg", "pass sub-array missing pass ID"))?;
                let id = i32::try_from(first).map_err(|_| {
                    PnkError::new("spv_arg", format!("pass ID {first} out of range"))
                })?;
                let mut args = Vec::with_capacity(sub.len().saturating_sub(1));
                for a in &sub[1..] {
                    let v = a.as_i64().ok_or_else(|| {
                        PnkError::new("spv_arg", "pass argument must be an integer")
                    })?;
                    args.push(v);
                }
                out.push((id, args));
            } else {
                return Err(PnkError::new(
                    "spv_arg",
                    "pass JSON element must be an integer or [id, args...]",
                ));
            }
        }
        if out.is_empty() {
            return Err(PnkError::new("spv_arg", "empty pass list"));
        }
        return Ok(out);
    }

    let mut out = Vec::new();
    for part in trimmed.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let mut segs = p.split(':');
        let id_str = segs
            .next()
            .ok_or_else(|| PnkError::new("spv_arg", "missing pass ID"))?;
        let id: i32 = id_str
            .trim()
            .parse()
            .map_err(|_| PnkError::new("spv_arg", format!("invalid pass ID {id_str:?}")))?;
        let mut args = Vec::new();
        for a in segs {
            let v: i64 = a
                .trim()
                .parse()
                .map_err(|_| PnkError::new("spv_arg", format!("invalid pass arg {a:?}")))?;
            args.push(v);
        }
        out.push((id, args));
    }
    if out.is_empty() {
        return Err(PnkError::new("spv_arg", "empty pass list"));
    }
    Ok(out)
}

fn map_spv_err(err: SpvError) -> PnkError {
    match err {
        SpvError::InvalidModule(msg) => PnkError::new("spv_parse", msg),
        SpvError::Fallback {
            fn_name,
            line,
            detail,
        } => PnkError::new("spv_fallback", format!("{fn_name}:{line}: {detail}")),
    }
}

/// Pure-Rust in-memory execution of `spv-passes` on little-endian SPIR-V.
pub fn spv_passes_run_bytes(
    spv_bytes: &[u8],
    passes: &[(i32, Vec<i64>)],
) -> Result<(Vec<u8>, SpvPassRunSummary), PnkError> {
    if passes.is_empty() {
        return Err(PnkError::new("spv_arg", "at least one pass ID is required"));
    }
    let mut module = SpvModule::parse(spv_bytes).map_err(map_spv_err)?;
    let mut applied = Vec::with_capacity(passes.len());
    let mut last_return = 0i64;
    for (pass_id, args) in passes {
        last_return = module.call_pass(*pass_id, args).map_err(map_spv_err)?;
        applied.push(*pass_id);
    }
    let results = module.res().to_vec();
    let model = module.model().map(str::to_string);
    let out_bytes = module.to_bytes();
    let summary = SpvPassRunSummary {
        ok: true,
        abi_version: SPVN_ABI_VERSION,
        model,
        passes_applied: applied,
        last_return,
        results,
        input_bytes: spv_bytes.len(),
        output_bytes: out_bytes.len(),
        out_path: None,
    };
    Ok((out_bytes, summary))
}

/// Runs `spv-passes` on `in_path`, optionally writes transformed bytes to `out_path`, and returns JSON.
pub fn spv_passes_run(
    in_path: &Path,
    out_path: Option<&Path>,
    passes: &[(i32, Vec<i64>)],
) -> Result<String, PnkError> {
    let meta = fs::metadata(in_path)
        .map_err(|e| PnkError::new("io", format!("stat {}: {e}", in_path.display())))?;
    if !meta.is_file() {
        return Err(PnkError::new(
            "io",
            format!("spv_passes_run ({}): not a regular file", in_path.display()),
        ));
    }
    if meta.len() > MAX_SPV_FILE_BYTES {
        return Err(PnkError::new(
            "size",
            format!(
                "SPIR-V file ({}) exceeds {MAX_SPV_FILE_BYTES} byte limit ({} bytes)",
                in_path.display(),
                meta.len()
            ),
        ));
    }
    let raw = fs::read(in_path)
        .map_err(|e| PnkError::new("io", format!("read {}: {e}", in_path.display())))?;
    let (out_bytes, mut summary) = spv_passes_run_bytes(&raw, passes)?;
    if let Some(dest) = out_path {
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|e| PnkError::new("io", format!("create {}: {e}", parent.display())))?;
        }
        fs::write(dest, &out_bytes)
            .map_err(|e| PnkError::new("io", format!("write {}: {e}", dest.display())))?;
        summary.out_path = Some(dest.to_string_lossy().into_owned());
    }
    to_json_string(&summary)
}

#[derive(Debug, Serialize)]
struct ContainerInspectResult {
    ok: bool,
    format: String,
    file_size: u64,
    entry_count: usize,
    sample_entries: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    encrypted_index: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mount_point: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compression_methods: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deleted_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shader_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shader_map_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compressed_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    player_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    engine_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    block_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    node_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    serialized_node_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    package_count: Option<usize>,
}

fn decode_aes256_key_hex(hex_str: &str) -> Result<[u8; 32], PnkError> {
    let raw = hex::decode(hex_str.trim())
        .map_err(|_| PnkError::new("key_arg", "invalid AES-256 hex key"))?;
    if raw.len() != 32 {
        return Err(PnkError::new(
            "key_arg",
            format!("AES-256 key must be 32 bytes (64 hex chars), got {} bytes", raw.len()),
        ));
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&raw);
    Ok(key)
}

/// Inspects an Unreal Engine `.pak` (v4/v8/v11) with bounded memory and optional AES-256 hex key.
pub fn inspect_uepak_json(
    path: &Path,
    key_hex: Option<&str>,
    list_entries: bool,
) -> Result<String, PnkError> {
    let meta = fs::metadata(path)
        .map_err(|e| PnkError::new("io", format!("stat {}: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(PnkError::new(
            "io",
            format!("inspect_uepak ({}): not a regular file", path.display()),
        ));
    }
    let key = match key_hex {
        Some(h) if !h.trim().is_empty() => Some(decode_aes256_key_hex(h)?),
        _ => None,
    };
    let f = File::open(path)
        .map_err(|e| PnkError::new("io", format!("open {}: {e}", path.display())))?;
    let mut reader = BufReader::new(f);
    let footer = parse_pak_footer(&mut reader, meta.len()).map_err(map_archive_err)?;
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| PnkError::new("io", format!("seek {}: {e}", path.display())))?;

    if footer.encrypted_index && key.is_none() {
        let res = ContainerInspectResult {
            ok: true,
            format: "uepak".to_string(),
            file_size: meta.len(),
            entry_count: 0,
            sample_entries: Vec::new(),
            version: Some(footer.version),
            encrypted_index: Some(true),
            mount_point: None,
            compression_methods: Some(footer.compression_methods),
            deleted_count: None,
            shader_count: None,
            shader_map_count: None,
            compressed_count: None,
            player_version: None,
            engine_version: None,
            block_count: None,
            node_count: None,
            serialized_node_count: None,
            package_count: None,
        };
        return to_json_string(&res);
    }

    let pak = UePakReader::open_with_key(reader, key.as_ref()).map_err(map_archive_err)?;
    let limit = if list_entries { usize::MAX } else { MAX_INSPECT_SAMPLES };
    let names = pak.file_names();
    let sample_entries = names.iter().take(limit).map(|s| (*s).to_string()).collect();
    let res = ContainerInspectResult {
        ok: true,
        format: "uepak".to_string(),
        file_size: meta.len(),
        entry_count: pak.file_count(),
        sample_entries,
        version: Some(pak.version()),
        encrypted_index: Some(pak.is_index_encrypted()),
        mount_point: Some(pak.mount_point().to_string()),
        compression_methods: Some(pak.compression_methods().to_vec()),
        deleted_count: Some(pak.deleted_paths().len()),
        shader_count: None,
        shader_map_count: None,
        compressed_count: None,
        player_version: None,
        engine_version: None,
        block_count: None,
        node_count: None,
        serialized_node_count: None,
        package_count: None,
    };
    to_json_string(&res)
}

/// Inspects a `UnityFS\0` bundle header, block count, and node directory with bounded memory.
pub fn inspect_unityfs_json(path: &Path, list_nodes: bool) -> Result<String, PnkError> {
    let meta = fs::metadata(path)
        .map_err(|e| PnkError::new("io", format!("stat {}: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(PnkError::new(
            "io",
            format!("inspect_unityfs ({}): not a regular file", path.display()),
        ));
    }
    let f = File::open(path)
        .map_err(|e| PnkError::new("io", format!("open {}: {e}", path.display())))?;
    let mut bundle = UnityFsReader::open(BufReader::new(f)).map_err(map_archive_err)?;
    let hdr = bundle.header().clone();
    let block_count = bundle.blocks().len();
    let nodes = bundle.nodes().to_vec();
    let limit = if list_nodes { usize::MAX } else { MAX_INSPECT_SAMPLES };
    let sample_entries = nodes.iter().take(limit).map(|n| n.path.clone()).collect();

    let mut serialized_count = 0usize;
    bundle
        .stream_nodes(|node, reader| {
            if node.size >= 48 {
                let mut head = [0u8; 48];
                reader.read_exact(&mut head)?;
                if is_serialized_head(&head, node.size) {
                    serialized_count += 1;
                }
            }
            Ok(())
        })
        .map_err(map_archive_err)?;

    let res = ContainerInspectResult {
        ok: true,
        format: "unityfs".to_string(),
        file_size: meta.len(),
        entry_count: nodes.len(),
        sample_entries,
        version: Some(hdr.format),
        encrypted_index: None,
        mount_point: None,
        compression_methods: None,
        deleted_count: None,
        shader_count: None,
        shader_map_count: None,
        compressed_count: None,
        player_version: Some(hdr.player_version),
        engine_version: Some(hdr.engine_version),
        block_count: Some(block_count),
        node_count: Some(nodes.len()),
        serialized_node_count: Some(serialized_count),
        package_count: None,
    };
    to_json_string(&res)
}

/// Inspects any supported Switch / UE / Unity container (`PFS0`, `RomFS`, `SARC`, `NUP`,
/// UE `.pak`, `ShaderCodeArchiveV2`, or `UnityFS`) with bounded memory.
pub fn inspect_container_json(path: &Path) -> Result<String, PnkError> {
    let meta = fs::metadata(path)
        .map_err(|e| PnkError::new("io", format!("stat {}: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(PnkError::new(
            "io",
            format!("inspect_container ({}): not a regular file", path.display()),
        ));
    }
    let head = read_header_prefix(path, 0x50)?;

    if head.starts_with(&NUP_MAGIC) {
        let f = File::open(path)
            .map_err(|e| PnkError::new("io", format!("open {}: {e}", path.display())))?;
        let mut nup = NupReader::open(BufReader::new(f)).map_err(map_archive_err)?;
        let pkg_count = nup.packages().len();
        let pkg = nup.select_package("").map_err(map_archive_err)?.clone();
        let mut names = Vec::new();
        if pkg.root_dir != NUP_NONE {
            let mut visited = HashSet::new();
            let mut stack = vec![(String::new(), pkg.root_dir, 0usize)];
            while let Some((prefix, dir_id, depth)) = stack.pop() {
                if depth > 64 {
                    return Err(PnkError::new(
                        "archive",
                        "NUP directory depth exceeds limit (64)",
                    ));
                }
                if !visited.insert(dir_id) {
                    return Err(PnkError::new(
                        "archive",
                        format!("NUP directory cycle detected at dir_id {dir_id}"),
                    ));
                }
                if visited.len() > 65_536 {
                    return Err(PnkError::new(
                        "archive",
                        "NUP directory count exceeds limit (65536)",
                    ));
                }
                for node in nup.list_dir_nodes(dir_id).map_err(map_archive_err)? {
                    match node {
                        NupNode::Dir(sub) => {
                            let sub_rel = if prefix.is_empty() {
                                sub.name
                            } else {
                                format!("{prefix}/{}", sub.name)
                            };
                            stack.push((sub_rel, sub.id, depth + 1));
                        }
                        NupNode::File(file) => {
                            let f_rel = if prefix.is_empty() {
                                file.name
                            } else {
                                format!("{prefix}/{}", file.name)
                            };
                            names.push(f_rel);
                        }
                    }
                }
            }
        }
        names.sort();
        let entry_count = names.len();
        names.truncate(MAX_INSPECT_SAMPLES);
        return to_json_string(&ContainerInspectResult {
            ok: true,
            format: "nup".to_string(),
            file_size: meta.len(),
            entry_count,
            sample_entries: names,
            version: None,
            encrypted_index: None,
            mount_point: None,
            compression_methods: None,
            deleted_count: None,
            shader_count: None,
            shader_map_count: None,
            compressed_count: None,
            player_version: None,
            engine_version: None,
            block_count: None,
            node_count: None,
            serialized_node_count: None,
            package_count: Some(pkg_count),
        });
    }

    if head.starts_with(&PFS0_MAGIC) {
        let f = File::open(path)
            .map_err(|e| PnkError::new("io", format!("open {}: {e}", path.display())))?;
        let pfs0 = Pfs0Reader::open(BufReader::new(f)).map_err(map_archive_err)?;
        let entries = pfs0.entries();
        let sample_entries = entries
            .iter()
            .take(MAX_INSPECT_SAMPLES)
            .map(|e| e.name.clone())
            .collect();
        return to_json_string(&ContainerInspectResult {
            ok: true,
            format: "pfs0".to_string(),
            file_size: meta.len(),
            entry_count: entries.len(),
            sample_entries,
            version: None,
            encrypted_index: None,
            mount_point: None,
            compression_methods: None,
            deleted_count: None,
            shader_count: None,
            shader_map_count: None,
            compressed_count: None,
            player_version: None,
            engine_version: None,
            block_count: None,
            node_count: None,
            serialized_node_count: None,
            package_count: None,
        });
    }

    if head.starts_with(&SARC_MAGIC) {
        let f = File::open(path)
            .map_err(|e| PnkError::new("io", format!("open {}: {e}", path.display())))?;
        let sarc = SarcReader::open(BufReader::new(f)).map_err(map_archive_err)?;
        let entries = sarc.entries();
        let sample_entries = entries
            .iter()
            .take(MAX_INSPECT_SAMPLES)
            .map(|e| e.name.clone())
            .collect();
        return to_json_string(&ContainerInspectResult {
            ok: true,
            format: "sarc".to_string(),
            file_size: meta.len(),
            entry_count: entries.len(),
            sample_entries,
            version: None,
            encrypted_index: None,
            mount_point: None,
            compression_methods: None,
            deleted_count: None,
            shader_count: None,
            shader_map_count: None,
            compressed_count: None,
            player_version: None,
            engine_version: None,
            block_count: None,
            node_count: None,
            serialized_node_count: None,
            package_count: None,
        });
    }

    if head.starts_with(&UNITYFS_MAGIC) {
        return inspect_unityfs_json(path, false);
    }

    if meta.len() >= 0x2d
        && File::open(path)
            .ok()
            .and_then(|mut f| parse_pak_footer(&mut f, meta.len()).ok())
            .is_some()
    {
        return inspect_uepak_json(path, None, false);
    }

    if meta.len() >= 28 && head.len() >= 4 && head[0..4] == 2u32.to_le_bytes()
        && let Ok(f) = File::open(path)
        && let Ok(arch) = ShaderCodeArchiveV2Reader::open(BufReader::new(f))
    {
        let compressed_count = arch
            .shader_entries()
            .iter()
            .filter(|e| e.size != e.raw_size)
            .count();
        return to_json_string(&ContainerInspectResult {
            ok: true,
            format: "ushaderbytecode_v2".to_string(),
            file_size: meta.len(),
            entry_count: arch.shader_count(),
            sample_entries: Vec::new(),
            version: Some(2),
            encrypted_index: None,
            mount_point: None,
            compression_methods: None,
            deleted_count: None,
            shader_count: Some(arch.shader_count()),
            shader_map_count: Some(arch.shader_map_entries().len()),
            compressed_count: Some(compressed_count),
            player_version: None,
            engine_version: None,
            block_count: None,
            node_count: None,
            serialized_node_count: None,
            package_count: None,
        });
    }

    if (head.len() >= 8 && u64::from_le_bytes(head[0..8].try_into().unwrap()) == 0x50)
        || path.extension().is_some_and(|e| e == "romfs")
    {
        let f = File::open(path)
            .map_err(|e| PnkError::new("io", format!("open {}: {e}", path.display())))?;
        let mut romfs = RomFsReader::open(BufReader::new(f)).map_err(map_archive_err)?;
        let mut entry_count = 0usize;
        let mut sample_entries = Vec::new();
        romfs
            .walk_files(|rel, _| {
                entry_count += 1;
                if sample_entries.len() < MAX_INSPECT_SAMPLES {
                    sample_entries.push(rel.to_string());
                }
                Ok(())
            })
            .map_err(map_archive_err)?;
        return to_json_string(&ContainerInspectResult {
            ok: true,
            format: "romfs".to_string(),
            file_size: meta.len(),
            entry_count,
            sample_entries,
            version: None,
            encrypted_index: None,
            mount_point: None,
            compression_methods: None,
            deleted_count: None,
            shader_count: None,
            shader_map_count: None,
            compressed_count: None,
            player_version: None,
            engine_version: None,
            block_count: None,
            node_count: None,
            serialized_node_count: None,
            package_count: None,
        });
    }

    Err(PnkError::new(
        "archive_format",
        format!("unrecognized container format: {}", path.display()),
    ))
}

/// Panic-safe wrapper for [`inspect_container_json`] returning JSON even on internal panics.
pub fn inspect_container_json_safe(path: &Path) -> String {
    catch_unwind(AssertUnwindSafe(|| match inspect_container_json(path) {
        Ok(json) => json,
        Err(err) => error_json(&err),
    }))
    .unwrap_or_else(|_| "{\"ok\":false,\"code\":\"panic\",\"error\":\"internal panic\"}".to_string())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeExtractArchive(
    env: *mut JNIEnv,
    _cls: jclass,
    archive_path: jstring,
    out_dir: jstring,
    filter: jstring,
) -> jstring {
    run_json_op(env, || {
        let arch = jstring_to_rust(env, archive_path)?;
        let out = jstring_to_rust(env, out_dir)?;
        let flt = jstring_to_rust(env, filter)?;
        extract_archive_to_dir(Path::new(&arch), Path::new(&out), &flt)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeSpvPassesRun(
    env: *mut JNIEnv,
    _cls: jclass,
    in_path: jstring,
    out_path: jstring,
    pass_spec: jstring,
) -> jstring {
    run_json_op(env, || {
        let src = jstring_to_rust(env, in_path)?;
        let dst = jstring_to_rust(env, out_path)?;
        let spec = jstring_to_rust(env, pass_spec)?;
        let passes = parse_spv_pass_spec(&spec)?;
        let out_opt = if dst.trim().is_empty() {
            None
        } else {
            Some(Path::new(&dst))
        };
        spv_passes_run(Path::new(&src), out_opt, &passes)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeInspectContainer(
    env: *mut JNIEnv,
    _cls: jclass,
    container_path: jstring,
) -> jstring {
    run_json_op(env, || {
        let p = jstring_to_rust(env, container_path)?;
        inspect_container_json(Path::new(&p))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeVerifyAndFilterFeed(
    env: *mut JNIEnv,
    _cls: jclass,
    feed_json: jstring,
    sig_hex: jstring,
    pubkey_hex: jstring,
    installed_json: jstring,
) -> jstring {
    run_json_op(env, || {
        let feed = jstring_to_rust(env, feed_json)?;
        let sig = jstring_to_rust(env, sig_hex)?;
        let pubkey = jstring_to_rust(env, pubkey_hex)?;
        let installed = jstring_to_rust(env, installed_json)?;
        Ok(feed::verify_and_filter_feed_trusted(&feed, &sig, &pubkey, &installed))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativePlanStreamingOverlay(
    env: *mut JNIEnv,
    _cls: jclass,
    pnk_path: jstring,
    input_path: jstring,
    spec_json: jstring,
) -> jstring {
    run_json_op(env, || {
        let pnk = jstring_to_rust(env, pnk_path)?;
        let input = jstring_to_rust(env, input_path)?;
        let spec = jstring_to_rust(env, spec_json)?;
        Ok(streaming_overlay::plan_streaming_overlay_json(
            &pnk, &input, &spec,
        ))
    })
}

fn opt_byte_array(env: *mut JNIEnv, arr: jbyteArray) -> Result<Option<Vec<u8>>, PnkError> {
    unsafe { jvm::bytes(env, arr, MAX_TRUST_FILE_BYTES) }.map_err(|e| PnkError::new("jni", format!("read byte[]: {e}")))
}

/// Loads the app's bundled `.pnk` trust files (`root_keys.toml`, optional `delegations.toml` / `revocations.toml`)
/// for every later kit call in this process; see [`trust::set_trust`].
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeSetTrust(
    env: *mut JNIEnv,
    _cls: jclass,
    root_keys: jbyteArray,
    delegations: jbyteArray,
    revocations: jbyteArray,
    min_delegations_serial: jlong,
    min_revocations_serial: jlong,
) -> jstring {
    run_json_op(env, || {
        let root = opt_byte_array(env, root_keys)?;
        let del = opt_byte_array(env, delegations)?;
        let rev = opt_byte_array(env, revocations)?;
        trust::set_trust(
            root.as_deref(),
            del.as_deref(),
            rev.as_deref(),
            min_delegations_serial.max(0) as u64,
            min_revocations_serial.max(0) as u64,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_keep_sorted_sources_and_enforce_the_scan_limit() {
        use shader_split::synth::{build_glslc_single, build_nvn_ctl, build_nvn_gfx_code};
        let dir = std::env::temp_dir().join(format!("pn-captures-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let code = build_nvn_gfx_code(shader_split::ShaderStage::Vs, 0, &[123]);
        let ctl = build_nvn_ctl(code.len() as u32, None, 0, 333);
        let data = build_glslc_single(&ctl, &code);
        fs::write(dir.join("z.glslc"), &data).unwrap();
        fs::write(dir.join("a.glslc"), &data).unwrap();
        fs::write(dir.join("._a.glslc"), b"metadata").unwrap();
        fs::write(dir.join("notes.txt"), b"notes").unwrap();
        let mut out = ShaderCollector::new(SplitConfig::default());
        scan_captures(&dir, &mut out, data.len()).unwrap();
        assert_eq!(out.seen_count(), 2);
        assert_eq!(out.unique_count(), 1);
        assert!(out.unique_shaders().values().next().unwrap().source.starts_with("/glslc_capture/a.glslc"));
        assert!(scan_captures(&dir, &mut out, data.len() - 1).is_err());
        fs::write(dir.join("a.glslc"), b"incomplete").unwrap();
        assert!(scan_captures(&dir, &mut out, data.len()).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_gpu_and_its_driver_go_by_the_reports_names() {
        for (name, id, text, json) in [
            ("Adreno (TM) 740", 18, "Mr. Purple T30", r#"{"driver":"turnip","gpu":"Adreno 740","group":"adreno-7xx"}"#),
            ("Adreno (TM) 740", 0, "Adreno (TM) 740", r#"{"driver":"qualcomm","gpu":"Adreno 740","group":"adreno-7xx"}"#),
            ("Mali-G57 MC4", 0, "PanVK_faux123_universal", r#"{"driver":"panvk","gpu":"Mali-G57","group":"mali"}"#),
        ] {
            assert_eq!(gpu_json(name, id, text), json);
        }
    }

    #[test]
    fn features_are_names_and_a_kit_learns_what_is_missing() {
        let own: Vec<String> = FEATURES.iter().map(|f| f.to_string()).collect();
        pnk_format::check_needs(&own).unwrap();
        assert!(missing_features(&own).is_empty());
        assert_eq!(missing_features(&["kit.options".into(), "kit.next".into()]), ["kit.next"]);
    }
}
