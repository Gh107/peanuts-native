// Peanuts Native Core v2 — Android Pack JNI Bridge
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on upstream Peanuts Native packer architecture by igawa6.

//! Thin JNI bridge (`libpeanuts_pack.so`) exporting the Core v2 `.pnk` kit operations,
//! NSO rewriting, streaming Switch archive extraction, and streaming shader splitting:
//! - `nativeVersion`
//! - `nativeProbeKit`
//! - `nativeInstallKit`
//! - `nativeCompileProfile`
//! - `nativeDiffKitImpact`
//! - `nativeRewriteNso`
//! - `nativeSplitShaders`
//! - `nativeExtractArchive`

use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

use archives::bounded::{copy_stream_bounded, STREAM_BUF_SIZE};
use archives::nup::{NupNode, NupReader, NupSubtree, NUP_MAGIC, NUP_NONE};
use archives::pfs0::{Pfs0Reader, PFS0_MAGIC};
use archives::romfs::{RomFsFileEntry, RomFsReader};
use archives::sarc::{SarcReader, SARC_MAGIC};
use archives::yaz0::{Yaz0Reader, YAZ0_MAGIC};
use archives::ArchiveError;
use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jstring, JNI_TRUE};
use jni::JNIEnv;
use pnk::ops::{
    compile_profile_file as pnk_compile_profile_file, diff_kit_impact_files as pnk_diff_kit_impact_files, error_json,
    install_kit_file as pnk_install_kit_file, probe_kit_bytes as pnk_probe_kit_bytes,
    probe_kit_file as pnk_probe_kit_file, to_json_string,
};
use pnk_format::{BaselineWindow, PnkError, TrustPolicy};
use rewriter::{load_module, rewrite_module, RewriteOptions, RewriteTarget};
use serde::Serialize;
use sha2::{Digest, Sha256};
use shader_split::{
    scan_blob, scan_directory, scan_file_path, scan_nup_subtree, scan_pfs0, scan_switch_romfs, write_outputs,
    ShaderCollector, SplitConfig, DEFAULT_MAX_BLOB_BYTES,
};

pub const PACK_ENGINE_VERSION: &str = "peanuts-pack-rust/0.2.1";
const MAX_NSO_FILE_BYTES: u64 = 512 * 1024 * 1024;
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

/// Pure-Rust implementation of `nativeVersion`.
pub fn pack_version() -> &'static str {
    PACK_ENGINE_VERSION
}

/// Active Core v2 baseline epoch window `[F .. E]` from `rt-config`.
pub fn app_baseline_window() -> BaselineWindow {
    BaselineWindow {
        floor: rt_config::PN_EPOCH_FLOOR,
        current: rt_config::PN_EPOCH_CURRENT,
    }
}

fn wrap_ok_json(json: String) -> String {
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
    let res = pnk_probe_kit_bytes(pnk_bytes, policy, Some(app_baseline_window()))?;
    to_json_string(&res).map(wrap_ok_json)
}

/// Convenience helper using [`TrustPolicy::default`].
pub fn probe_kit_bytes(pnk_bytes: &[u8]) -> Result<String, PnkError> {
    probe_kit_bytes_with_policy(pnk_bytes, &TrustPolicy::default())
}

/// Pure-Rust implementation of `nativeProbeKit` on a `.pnk` file path.
pub fn probe_kit_file(pnk_path: &Path, policy: &TrustPolicy) -> Result<String, PnkError> {
    let res = pnk_probe_kit_file(pnk_path, policy, Some(app_baseline_window()))?;
    to_json_string(&res).map(wrap_ok_json)
}

/// Pure-Rust implementation of `nativeInstallKit`.
pub fn install_kit_file(
    pnk_path: &Path,
    dest_dir: &Path,
    policy: &TrustPolicy,
    allow_tier2: bool,
) -> Result<String, PnkError> {
    let res = pnk_install_kit_file(pnk_path, dest_dir, policy, allow_tier2)?;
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
    let opts = RewriteOptions {
        module_name,
        target,
        ..Default::default()
    };
    let out = rewrite_module(&module, &opts).map_err(|e| PnkError::new("rewrite", e.to_string()))?;
    out.write_to_dir(out_dir, module_name)
        .map_err(|e| PnkError::new("io", format!("write {}: {e}", out_dir.display())))?;
    Ok(hex::encode(Sha256::digest(&out.patched_bin)))
}

fn read_header_prefix(path: &Path, max_len: usize) -> Result<Vec<u8>, PnkError> {
    let mut f = File::open(path)
        .map_err(|e| PnkError::new("io", format!("open {}: {e}", path.display())))?;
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

fn scan_nup_input(
    input_path: &Path,
    selector: &str,
    subtrees: &[NupSubtree],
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
    for &st in subtrees {
        scan_nup_subtree(&mut nup, &pkg, st, collector, DEFAULT_MAX_BLOB_BYTES)
            .map_err(|e| PnkError::new("split", e.to_string()))?;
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

/// Pure-Rust implementation of `nativeSplitShaders`:
/// scans `input_path` (directory, `.romfs`, `.pfs0`/`.nsp`, `.nup`, `.nso`, or single shader/archive blob),
/// deduplicates shaders streamingly, writes `shader_map.tsv` + `shader_facts.tsv` + `.bin` packages to `out_dir`,
/// and returns JSON summary.
pub fn split_shaders_to_dir(
    input_path: &Path,
    out_dir: &Path,
    mode_str: &str,
) -> Result<String, PnkError> {
    let t0 = Instant::now();
    let meta = fs::metadata(input_path)
        .map_err(|e| PnkError::new("io", format!("split_shaders ({}): {e}", input_path.display())))?;
    let mut collector = ShaderCollector::new(SplitConfig::default());
    let mode_trimmed = mode_str.trim();

    let resolved_mode: String = if mode_trimmed.is_empty() || mode_trimmed == "auto" {
        if meta.is_dir() {
            scan_directory(input_path, &mut collector, DEFAULT_MAX_BLOB_BYTES)
                .map_err(|e| PnkError::new("split", e.to_string()))?;
            "directory".to_string()
        } else if meta.is_file() {
            let head = read_header_prefix(input_path, 0x50)?;
            if head.starts_with(&NUP_MAGIC) {
                scan_nup_input(input_path, "", &[NupSubtree::Exefs, NupSubtree::Romfs], &mut collector)?;
                "nup".to_string()
            } else if head.starts_with(&PFS0_MAGIC) {
                scan_pfs0_input(input_path, &mut collector)?;
                "pfs0".to_string()
            } else if head.starts_with(&NSO_MAGIC) {
                scan_nso_input(input_path, &mut collector)?;
                "nso".to_string()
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
                    scan_nup_input(input_path, "", &[NupSubtree::Romfs], &mut collector)?;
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
                scan_nup_input(input_path, "", &[st], &mut collector)?;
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
                scan_nup_input(input_path, "", &[NupSubtree::Exefs, NupSubtree::Romfs], &mut collector)?;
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
                    scan_nup_input(input_path, "", &[st], &mut collector)?;
                } else if let Some((sel, st_name)) = spec.rsplit_once('@') {
                    let st = parse_nup_subtree_name(st_name).ok_or_else(|| {
                        PnkError::new("split_arg", format!("unsupported NUP subtree {st_name:?}"))
                    })?;
                    scan_nup_input(input_path, sel, &[st], &mut collector)?;
                } else {
                    scan_nup_input(input_path, spec, &[NupSubtree::Exefs, NupSubtree::Romfs], &mut collector)?;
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

fn jstring_to_rust(env: &mut JNIEnv, s: &JString) -> Result<String, PnkError> {
    env.get_string(s)
        .map(|js| js.into())
        .map_err(|e| PnkError::new("jni", format!("JNI string error: {e}")))
}

fn make_jstring(env: &mut JNIEnv, s: &str) -> jstring {
    match env.new_string(s) {
        Ok(js) => js.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

fn run_json_op(mut panic_env: JNIEnv, f: impl FnOnce() -> Result<String, PnkError>) -> jstring {
    catch_unwind(AssertUnwindSafe(|| {
        let mut ok_env = unsafe { panic_env.unsafe_clone() };
        match f() {
            Ok(json) => make_jstring(&mut ok_env, &json),
            Err(err) => make_jstring(&mut ok_env, &error_json(&err)),
        }
    }))
    .unwrap_or_else(|_| {
        make_jstring(
            &mut panic_env,
            "{\"ok\":false,\"code\":\"panic\",\"error\":\"internal panic\"}",
        )
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeVersion(mut env: JNIEnv, _cls: JClass) -> jstring {
    catch_unwind(AssertUnwindSafe(|| make_jstring(&mut env, pack_version()))).unwrap_or(std::ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeProbeKit(
    mut env: JNIEnv,
    _cls: JClass,
    pnk_path: JString,
) -> jstring {
    let panic_env = unsafe { env.unsafe_clone() };
    run_json_op(panic_env, || {
        let path = jstring_to_rust(&mut env, &pnk_path)?;
        probe_kit_file(Path::new(&path), &TrustPolicy::default())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeInstallKit(
    mut env: JNIEnv,
    _cls: JClass,
    pnk_path: JString,
    dest_dir: JString,
    allow_tier2: jboolean,
) -> jstring {
    let panic_env = unsafe { env.unsafe_clone() };
    run_json_op(panic_env, || {
        let pnk = jstring_to_rust(&mut env, &pnk_path)?;
        let dest = jstring_to_rust(&mut env, &dest_dir)?;
        install_kit_file(
            Path::new(&pnk),
            Path::new(&dest),
            &TrustPolicy::default(),
            allow_tier2 == JNI_TRUE,
        )
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeCompileProfile(
    mut env: JNIEnv,
    _cls: JClass,
    runtime_toml_path: JString,
    out_profile_bin_path: JString,
) -> jstring {
    let panic_env = unsafe { env.unsafe_clone() };
    run_json_op(panic_env, || {
        let rt = jstring_to_rust(&mut env, &runtime_toml_path)?;
        let out = jstring_to_rust(&mut env, &out_profile_bin_path)?;
        compile_profile_file(Path::new(&rt), Path::new(&out))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeDiffKitImpact(
    mut env: JNIEnv,
    _cls: JClass,
    pnk_path: JString,
    current_pack_dir: JString,
) -> jstring {
    let panic_env = unsafe { env.unsafe_clone() };
    run_json_op(panic_env, || {
        let pnk = jstring_to_rust(&mut env, &pnk_path)?;
        let cur = jstring_to_rust(&mut env, &current_pack_dir)?;
        diff_kit_impact_files(Path::new(&pnk), Path::new(&cur), &TrustPolicy::default())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeRewriteNso(
    mut env: JNIEnv,
    _cls: JClass,
    nso_path: JString,
    out_dir: JString,
    module_name: JString,
    target: JString,
) -> jstring {
    let panic_env = unsafe { env.unsafe_clone() };
    run_json_op(panic_env, || {
        let nso = jstring_to_rust(&mut env, &nso_path)?;
        let out = jstring_to_rust(&mut env, &out_dir)?;
        let name = jstring_to_rust(&mut env, &module_name)?;
        let tgt = jstring_to_rust(&mut env, &target)?;
        let sha = rewrite_nso_file(Path::new(&nso), Path::new(&out), &name, &tgt)?;
        Ok(format!("{{\"ok\":true,\"patched_sha256\":\"{sha}\"}}"))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeSplitShaders(
    mut env: JNIEnv,
    _cls: JClass,
    input_path: JString,
    out_dir: JString,
    mode_str: JString,
) -> jstring {
    let panic_env = unsafe { env.unsafe_clone() };
    run_json_op(panic_env, || {
        let input = jstring_to_rust(&mut env, &input_path)?;
        let out = jstring_to_rust(&mut env, &out_dir)?;
        let mode = jstring_to_rust(&mut env, &mode_str)?;
        split_shaders_to_dir(Path::new(&input), Path::new(&out), &mode)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_build_PnkNative_nativeExtractArchive(
    mut env: JNIEnv,
    _cls: JClass,
    archive_path: JString,
    out_dir: JString,
    filter: JString,
) -> jstring {
    let panic_env = unsafe { env.unsafe_clone() };
    run_json_op(panic_env, || {
        let arch = jstring_to_rust(&mut env, &archive_path)?;
        let out = jstring_to_rust(&mut env, &out_dir)?;
        let flt = jstring_to_rust(&mut env, &filter)?;
        extract_archive_to_dir(Path::new(&arch), Path::new(&out), &flt)
    })
}
