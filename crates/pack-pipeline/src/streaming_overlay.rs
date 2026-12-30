// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Deterministic streaming overlay planner over `.pnk` content recipes / overlay specs
//! and Switch containers (`NupReader`, `Pfs0Reader`, `RomFsReader`, or directories)
//! without extracting container payloads to disk.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::Path;

use archives::nup::{NUP_MAGIC, NUP_NONE, NupNode, NupPackage, NupPackageKind, NupReader};
use archives::pfs0::{PFS0_MAGIC, Pfs0Reader};
use archives::romfs::RomFsReader;
use nx_romfs::nx::Package;
use pnk_format::{MAX_ARCHIVE_BYTES, MAX_PATH_BYTES};
use serde::{Deserialize, Serialize};

/// Default per-entry size ceiling for planned overlay targets (64 MiB).
pub const DEFAULT_MAX_OVERLAY_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_NUP_DEPTH: usize = 64;
const MAX_NUP_VISITED_DIRS: usize = 65_536;

/// Operation requested for a single overlay target path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayOp {
    Add,
    #[serde(alias = "overlay")]
    Replace,
    Delete,
}

fn default_overlay_op() -> OverlayOp {
    OverlayOp::Replace
}

/// Single overlay target entry in an overlay specification JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlaySpecEntry {
    pub target_rel_path: String,
    #[serde(default = "default_overlay_op")]
    pub op: OverlayOp,
    #[serde(default)]
    pub max_bytes: Option<u64>,
    #[serde(default)]
    pub byte_size: Option<u64>,
}

/// Top-level overlay specification JSON accepted by [`plan_streaming_overlay`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlaySpec {
    #[serde(default)]
    pub max_entry_bytes: Option<u64>,
    #[serde(default)]
    pub entries: Vec<OverlaySpecEntry>,
}

/// A validated, non-conflicting planned overlay file operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedOverlayFile {
    pub target_rel_path: String,
    pub op: OverlayOp,
    pub base_present: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_bytes: Option<u64>,
    pub planned_bytes: u64,
    pub max_bytes: u64,
    pub source: String,
}

/// Duplicate or conflicting overlay target record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayConflict {
    pub target_rel_path: String,
    pub count: usize,
    pub ops: Vec<OverlayOp>,
    pub reason: String,
}

/// Rejected overlay entry record (path traversal, invalid characters, or size limit violation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectedOverlayEntry {
    pub raw_path: String,
    pub reason: String,
}

/// Deterministic streaming overlay plan returned by [`plan_streaming_overlay`] and serialized to JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamingOverlayPlan {
    pub ok: bool,
    pub container_kind: String,
    pub base_entries_scanned: usize,
    pub planned_files: Vec<PlannedOverlayFile>,
    pub conflicts: Vec<OverlayConflict>,
    pub rejected: Vec<RejectedOverlayEntry>,
    pub total_bytes: u64,
    pub error: Option<String>,
}

/// Strictly validates and normalizes a relative overlay/archive path.
///
/// Rejects empty paths, leading `/` or `\`, NUL bytes or control characters,
/// any `..` or `.` segment, any backslash `\`, empty path segments, and
/// Windows drive prefixes (or any `:` character).
pub fn normalize_rel_path(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("empty relative path".to_string());
    }
    if raw.len() > MAX_PATH_BYTES {
        return Err(format!(
            "relative path exceeds {MAX_PATH_BYTES} byte limit ({} bytes)",
            raw.len()
        ));
    }
    if raw.contains('\0') {
        return Err(format!("path {raw:?} contains NUL byte"));
    }
    if raw.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return Err(format!("path {raw:?} contains control characters"));
    }
    if raw.contains('\\') {
        return Err(format!("path {raw:?} contains forbidden backslash"));
    }
    if raw.starts_with('/') {
        return Err(format!(
            "path {raw:?} must be relative (leading '/' forbidden)"
        ));
    }
    let bytes = raw.as_bytes();
    if (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':') || raw.contains(':')
    {
        return Err(format!(
            "path {raw:?} contains forbidden drive prefix or ':'"
        ));
    }

    let mut segs = Vec::new();
    for seg in raw.split('/') {
        if seg.is_empty() {
            return Err(format!("path {raw:?} contains empty path segment"));
        }
        if seg == "." || seg == ".." {
            return Err(format!(
                "path {raw:?} contains forbidden traversal segment {seg:?}"
            ));
        }
        segs.push(seg);
    }
    Ok(segs.join("/"))
}

fn parse_overlay_spec_json(spec_json: &str) -> Result<OverlaySpec, String> {
    let trimmed = spec_json.trim();
    if trimmed.is_empty() {
        return Ok(OverlaySpec::default());
    }
    if trimmed.starts_with('[') {
        let entries: Vec<OverlaySpecEntry> = serde_json::from_str(trimmed)
            .map_err(|e| format!("invalid overlay spec array JSON: {e}"))?;
        Ok(OverlaySpec {
            max_entry_bytes: None,
            entries,
        })
    } else {
        serde_json::from_str::<OverlaySpec>(trimmed)
            .map_err(|e| format!("invalid overlay spec JSON: {e}"))
    }
}

struct CandidateEntry {
    raw_path: String,
    op: OverlayOp,
    max_bytes: Option<u64>,
    byte_size: Option<u64>,
    source: &'static str,
}

fn load_pnk_overlay_entries(pnk_path: &Path) -> Result<(Option<u64>, Vec<CandidateEntry>), String> {
    let meta =
        fs::metadata(pnk_path).map_err(|e| format!("stat .pnk {}: {e}", pnk_path.display()))?;
    if !meta.is_file() {
        return Err(format!(
            ".pnk path {} is not a regular file",
            pnk_path.display()
        ));
    }
    if meta.len() > MAX_ARCHIVE_BYTES as u64 {
        return Err(format!(
            ".pnk file {} exceeds {} byte limit",
            pnk_path.display(),
            MAX_ARCHIVE_BYTES
        ));
    }
    let bytes = fs::read(pnk_path).map_err(|e| format!("read .pnk {}: {e}", pnk_path.display()))?;
    let kit = pnk::load(&bytes, &crate::trust::policy_for_kit_bytes(&bytes)).map_err(|e| {
        format!(
            "load .pnk {}: [{}] {}",
            pnk_path.display(),
            e.code,
            e.message
        )
    })?;
    let window = crate::app_baseline_window();
    if kit.manifest.abi.engine_baseline < window.floor
        || kit.manifest.abi.engine_baseline > window.current
    {
        return Err(format!(
            ".pnk {} engine_baseline {} outside active epoch window [{}..={}]",
            pnk_path.display(),
            kit.manifest.abi.engine_baseline,
            window.floor,
            window.current
        ));
    }

    let mut max_override: Option<u64> = None;
    let mut out: Vec<CandidateEntry> = Vec::new();
    let mut spec_index_by_norm: HashMap<String, usize> = HashMap::new();
    if let Some(spec_bytes) = kit.container.get("content/overlay.json") {
        let spec_str = std::str::from_utf8(spec_bytes)
            .map_err(|e| format!("content/overlay.json is not UTF-8: {e}"))?;
        let parsed = parse_overlay_spec_json(spec_str)?;
        max_override = parsed.max_entry_bytes;
        for e in parsed.entries {
            let idx = out.len();
            if let Ok(norm) = normalize_rel_path(&e.target_rel_path) {
                spec_index_by_norm.entry(norm).or_insert(idx);
            }
            out.push(CandidateEntry {
                raw_path: e.target_rel_path,
                op: e.op,
                max_bytes: e.max_bytes,
                byte_size: e.byte_size,
                source: "pnk",
            });
        }
    }

    for (entry_path, payload) in &kit.container.entries {
        if let Some(rel) = entry_path.strip_prefix("content/") {
            if rel == "overlay.json" || rel.is_empty() {
                continue;
            }
            if let Ok(norm) = normalize_rel_path(rel)
                && let Some(&idx) = spec_index_by_norm.get(&norm)
            {
                if out[idx].byte_size.is_none() {
                    out[idx].byte_size = Some(payload.len() as u64);
                }
                continue;
            }
            out.push(CandidateEntry {
                raw_path: rel.to_string(),
                op: OverlayOp::Replace,
                max_bytes: None,
                byte_size: Some(payload.len() as u64),
                source: "pnk",
            });
        }
    }

    Ok((max_override, out))
}

fn read_prefix(path: &Path, max_len: usize) -> Result<Vec<u8>, String> {
    let mut f = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut buf = vec![0u8; max_len];
    let mut total = 0usize;
    while total < max_len {
        let n = f
            .read(&mut buf[total..])
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        total += n;
    }
    buf.truncate(total);
    Ok(buf)
}

struct ScannedBase {
    container_kind: String,
    base_entries_scanned: usize,
    matched_sizes: BTreeMap<String, u64>,
}

fn scan_directory_base(root: &Path, targets: &BTreeSet<String>) -> Result<ScannedBase, String> {
    let mut stack = vec![(String::new(), root.to_path_buf())];
    let mut base_entries_scanned = 0usize;
    let mut matched_sizes = BTreeMap::new();

    while let Some((prefix, dir)) = stack.pop() {
        let mut children: Vec<_> = fs::read_dir(&dir)
            .map_err(|e| format!("read_dir {}: {e}", dir.display()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("read_dir entry {}: {e}", dir.display()))?;
        children.sort_by_key(|e| e.file_name());

        for entry in children {
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let ft = entry
                .file_type()
                .map_err(|e| format!("file_type {}: {e}", entry.path().display()))?;
            if ft.is_dir() {
                stack.push((rel, entry.path()));
            } else if ft.is_file() {
                base_entries_scanned += 1;
                if let Ok(norm) = normalize_rel_path(&rel)
                    && targets.contains(&norm)
                {
                    let len = entry
                        .metadata()
                        .map_err(|e| format!("metadata {}: {e}", entry.path().display()))?
                        .len();
                    matched_sizes.insert(norm, len);
                }
            }
        }
    }

    Ok(ScannedBase {
        container_kind: "directory".to_string(),
        base_entries_scanned,
        matched_sizes,
    })
}

fn scan_nup_subtree_metadata<R: std::io::Read + std::io::Seek>(
    nup: &mut NupReader<R>,
    start_dir: u32,
    prefix_root: &str,
    targets: &BTreeSet<String>,
    base_entries_scanned: &mut usize,
    matched_sizes: &mut BTreeMap<String, u64>,
) -> Result<(), String> {
    if start_dir == NUP_NONE {
        return Ok(());
    }
    let mut visited = HashSet::new();
    let mut stack = vec![(prefix_root.to_string(), start_dir, 0usize)];
    while let Some((prefix, dir_id, depth)) = stack.pop() {
        if depth > MAX_NUP_DEPTH {
            return Err(format!(
                "NUP directory depth exceeds limit ({MAX_NUP_DEPTH})"
            ));
        }
        if !visited.insert(dir_id) {
            return Err(format!("NUP directory cycle detected at dir_id {dir_id}"));
        }
        if visited.len() > MAX_NUP_VISITED_DIRS {
            return Err(format!(
                "NUP directory count exceeds limit ({MAX_NUP_VISITED_DIRS})"
            ));
        }
        let nodes = nup
            .list_dir_nodes(dir_id)
            .map_err(|e| format!("NUP list_dir_nodes: {e}"))?;
        for node in nodes {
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
                    *base_entries_scanned += 1;
                    let rel = if prefix.is_empty() {
                        file.name
                    } else {
                        format!("{prefix}/{}", file.name)
                    };
                    if let Ok(norm) = normalize_rel_path(&rel)
                        && targets.contains(&norm)
                    {
                        matched_sizes.insert(norm, file.size);
                    }
                }
            }
        }
    }
    Ok(())
}

fn scan_nup_package_metadata<R: std::io::Read + std::io::Seek>(
    nup: &mut NupReader<R>,
    pkg: &NupPackage,
    targets: &BTreeSet<String>,
    base_entries_scanned: &mut usize,
    matched_sizes: &mut BTreeMap<String, u64>,
) -> Result<(), String> {
    if pkg.romfs_dir != NUP_NONE || pkg.exefs_dir != NUP_NONE {
        scan_nup_subtree_metadata(
            nup,
            pkg.romfs_dir,
            "",
            targets,
            base_entries_scanned,
            matched_sizes,
        )?;
        scan_nup_subtree_metadata(
            nup,
            pkg.exefs_dir,
            "exefs",
            targets,
            base_entries_scanned,
            matched_sizes,
        )?;
    } else if pkg.root_dir != NUP_NONE {
        scan_nup_subtree_metadata(
            nup,
            pkg.root_dir,
            "",
            targets,
            base_entries_scanned,
            matched_sizes,
        )?;
    }
    Ok(())
}

fn scan_input_base(input_path: &Path, targets: &BTreeSet<String>) -> Result<ScannedBase, String> {
    let meta = fs::metadata(input_path)
        .map_err(|e| format!("stat input {}: {e}", input_path.display()))?;
    if meta.is_dir() {
        return scan_directory_base(input_path, targets);
    }
    if !meta.is_file() {
        return Err(format!(
            "input path {} is neither a directory nor a regular file",
            input_path.display()
        ));
    }

    let head = read_prefix(input_path, 0x110)?;

    if head.starts_with(&NUP_MAGIC) || head.starts_with(b"NXAR") {
        let f =
            Package::open(input_path).map_err(|e| format!("open {}: {e}", input_path.display()))?;
        let mut nup = NupReader::open(BufReader::new(f))
            .map_err(|e| format!("open NUP {}: {e}", input_path.display()))?;
        let pkg = nup
            .select_package("")
            .map_err(|e| format!("select NUP package {}: {e}", input_path.display()))?
            .clone();
        let base_pkg = if pkg.kind == NupPackageKind::Update {
            nup.packages()
                .iter()
                .find(|p| p.kind == NupPackageKind::Base && p.program_index == pkg.program_index)
                .cloned()
        } else {
            None
        };
        let mut base_entries_scanned = 0usize;
        let mut matched_sizes = BTreeMap::new();
        if let Some(base) = base_pkg.as_ref() {
            scan_nup_package_metadata(
                &mut nup,
                base,
                targets,
                &mut base_entries_scanned,
                &mut matched_sizes,
            )?;
        }
        scan_nup_package_metadata(
            &mut nup,
            &pkg,
            targets,
            &mut base_entries_scanned,
            &mut matched_sizes,
        )?;
        return Ok(ScannedBase {
            container_kind: "nup".to_string(),
            base_entries_scanned,
            matched_sizes,
        });
    }

    if head.starts_with(&PFS0_MAGIC) {
        let f =
            File::open(input_path).map_err(|e| format!("open {}: {e}", input_path.display()))?;
        let pfs0 = Pfs0Reader::open(BufReader::new(f))
            .map_err(|e| format!("open PFS0 {}: {e}", input_path.display()))?;
        let entries = pfs0.entries();
        let mut matched_sizes = BTreeMap::new();
        for entry in entries {
            if let Ok(norm) = normalize_rel_path(&entry.name)
                && targets.contains(&norm)
            {
                matched_sizes.insert(norm, entry.size);
            }
        }
        let kind = if input_path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("nsp"))
        {
            "nsp"
        } else {
            "pfs0"
        };
        return Ok(ScannedBase {
            container_kind: kind.to_string(),
            base_entries_scanned: entries.len(),
            matched_sizes,
        });
    }

    if (head.len() >= 0x104 && &head[0x100..0x104] == b"HEAD")
        || input_path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("xci"))
    {
        return Err(
            "XCI container requires NCA decryption and pre-extraction to NUP, PFS0, or RomFS"
                .to_string(),
        );
    }

    if (head.len() >= 8 && u64::from_le_bytes(head[0..8].try_into().unwrap()) == 0x50)
        || input_path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("romfs"))
    {
        let f =
            File::open(input_path).map_err(|e| format!("open {}: {e}", input_path.display()))?;
        let mut romfs = RomFsReader::open(BufReader::new(f))
            .map_err(|e| format!("open RomFS {}: {e}", input_path.display()))?;
        let mut base_entries_scanned = 0usize;
        let mut matched_sizes = BTreeMap::new();
        romfs
            .walk_files(|rel, entry| {
                base_entries_scanned += 1;
                if let Ok(norm) = normalize_rel_path(rel)
                    && targets.contains(&norm)
                {
                    matched_sizes.insert(norm, entry.size);
                }
                Ok(())
            })
            .map_err(|e| format!("walk RomFS {}: {e}", input_path.display()))?;
        return Ok(ScannedBase {
            container_kind: "romfs".to_string(),
            base_entries_scanned,
            matched_sizes,
        });
    }

    Err(format!(
        "unrecognized container format for streaming overlay: {}",
        input_path.display()
    ))
}

/// Plans a deterministic streaming overlay over `input_path` using optional `.pnk` metadata
/// and `overlay_spec_json`, never extracting base archive payloads to disk.
pub fn plan_streaming_overlay(
    pnk_path: &str,
    input_path: &str,
    overlay_spec_json: &str,
) -> StreamingOverlayPlan {
    let fail = |container_kind: &str, msg: String| StreamingOverlayPlan {
        ok: false,
        container_kind: container_kind.to_string(),
        base_entries_scanned: 0,
        planned_files: Vec::new(),
        conflicts: Vec::new(),
        rejected: Vec::new(),
        total_bytes: 0,
        error: Some(msg),
    };

    let mut candidates = Vec::new();
    let mut pnk_max_limit: Option<u64> = None;

    let pnk_trimmed = pnk_path.trim();
    if !pnk_trimmed.is_empty() {
        match load_pnk_overlay_entries(Path::new(pnk_trimmed)) {
            Ok((max_opt, entries)) => {
                pnk_max_limit = max_opt;
                candidates.extend(entries);
            }
            Err(err) => return fail("unknown", err),
        }
    }

    let spec = match parse_overlay_spec_json(overlay_spec_json) {
        Ok(s) => s,
        Err(err) => return fail("unknown", err),
    };
    let global_limit = spec
        .max_entry_bytes
        .or(pnk_max_limit)
        .unwrap_or(DEFAULT_MAX_OVERLAY_ENTRY_BYTES);

    for entry in spec.entries {
        candidates.push(CandidateEntry {
            raw_path: entry.target_rel_path,
            op: entry.op,
            max_bytes: entry.max_bytes,
            byte_size: entry.byte_size,
            source: "spec",
        });
    }

    // First validate paths so we only match normalized target paths during streaming container walk.
    struct ValidatedCandidate {
        norm_path: String,
        op: OverlayOp,
        effective_limit: u64,
        byte_size: Option<u64>,
        source: &'static str,
    }

    let mut validated = Vec::with_capacity(candidates.len());
    let mut rejected = Vec::new();
    let mut target_set = BTreeSet::new();

    for cand in candidates {
        match normalize_rel_path(&cand.raw_path) {
            Ok(norm) => {
                let effective_limit = cand.max_bytes.map_or(global_limit, |m| m.min(global_limit));
                target_set.insert(norm.clone());
                validated.push(ValidatedCandidate {
                    norm_path: norm,
                    op: cand.op,
                    effective_limit,
                    byte_size: cand.byte_size,
                    source: cand.source,
                });
            }
            Err(reason) => {
                rejected.push(RejectedOverlayEntry {
                    raw_path: cand.raw_path,
                    reason,
                });
            }
        }
    }

    let input_trimmed = input_path.trim();
    if input_trimmed.is_empty() {
        return fail("unknown", "input_path is empty".to_string());
    }

    let scanned = match scan_input_base(Path::new(input_trimmed), &target_set) {
        Ok(s) => s,
        Err(err) => {
            let kind = if Path::new(input_trimmed)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("xci"))
            {
                "xci"
            } else {
                "unknown"
            };
            return fail(kind, err);
        }
    };

    // Enforce byte limits and group by normalized target path for conflict detection.
    let mut grouped: BTreeMap<String, Vec<(PlannedOverlayFile, &'static str)>> = BTreeMap::new();
    for vc in validated {
        let base_bytes = scanned.matched_sizes.get(&vc.norm_path).copied();
        let base_present = base_bytes.is_some();
        let checked_bytes = match vc.op {
            OverlayOp::Delete => 0,
            OverlayOp::Add => match vc.byte_size {
                Some(sz) => sz,
                None => {
                    rejected.push(RejectedOverlayEntry {
                        raw_path: vc.norm_path,
                        reason: "add operation requires known byte_size".to_string(),
                    });
                    continue;
                }
            },
            OverlayOp::Replace => vc.byte_size.unwrap_or_else(|| base_bytes.unwrap_or(0)),
        };

        if checked_bytes > vc.effective_limit {
            rejected.push(RejectedOverlayEntry {
                raw_path: vc.norm_path,
                reason: format!(
                    "entry size {checked_bytes} exceeds max_bytes limit {}",
                    vc.effective_limit
                ),
            });
            continue;
        }

        let plan_item = PlannedOverlayFile {
            target_rel_path: vc.norm_path.clone(),
            op: vc.op,
            base_present,
            base_bytes,
            planned_bytes: checked_bytes,
            max_bytes: vc.effective_limit,
            source: vc.source.to_string(),
        };
        grouped
            .entry(vc.norm_path)
            .or_default()
            .push((plan_item, vc.source));
    }

    let mut planned_files = Vec::new();
    let mut conflicts = Vec::new();
    let mut total_bytes = 0u64;

    for (path, items) in grouped {
        if items.len() > 1 {
            let ops: Vec<OverlayOp> = items.iter().map(|(p, _)| p.op).collect();
            conflicts.push(OverlayConflict {
                target_rel_path: path.clone(),
                count: items.len(),
                ops,
                reason: format!(
                    "duplicate overlay target {path:?} ({} entries)",
                    items.len()
                ),
            });
        } else if let Some((item, _)) = items.into_iter().next() {
            total_bytes = total_bytes.saturating_add(item.planned_bytes);
            planned_files.push(item);
        }
    }

    rejected.sort_by(|a, b| a.raw_path.cmp(&b.raw_path).then(a.reason.cmp(&b.reason)));

    StreamingOverlayPlan {
        ok: true,
        container_kind: scanned.container_kind,
        base_entries_scanned: scanned.base_entries_scanned,
        planned_files,
        conflicts,
        rejected,
        total_bytes,
        error: None,
    }
}

/// JSON wrapper around [`plan_streaming_overlay`] suitable for JNI and CLI callers.
pub fn plan_streaming_overlay_json(
    pnk_path: &str,
    input_path: &str,
    overlay_spec_json: &str,
) -> String {
    let plan = plan_streaming_overlay(pnk_path, input_path, overlay_spec_json);
    serde_json::to_string(&plan).unwrap_or_else(|e| {
        format!(
            "{{\"ok\":false,\"container_kind\":\"unknown\",\"base_entries_scanned\":0,\"planned_files\":[],\"conflicts\":[],\"rejected\":[],\"total_bytes\":0,\"error\":{}}}",
            serde_json::to_string(&format!("serialization failed: {e}")).unwrap_or_else(|_| "\"error\"".to_string())
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use archives::nup::{NupBuildPackage, NupPackageKind, build_nup};
    use archives::pfs0::build_pfs0;
    use archives::romfs::build_romfs;
    use pnk_format::{build_pnk_zip, canonical_module_digest};

    fn make_temp_dir(label: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("peanuts_overlay_{label}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn normalize_rel_path_enforces_security_invariants() {
        assert_eq!(
            normalize_rel_path("Shader/sub/common.szs").unwrap(),
            "Shader/sub/common.szs"
        );
        assert_eq!(normalize_rel_path("main").unwrap(), "main");

        for bad in [
            "",
            "../etc/passwd",
            "a/../b",
            "a\\..\\b",
            "a\\b",
            "/abs/path",
            "\\abs\\path",
            "a\0b",
            "C:foo",
            "C:\\Windows\\System32",
            "Shader/",
            "Shader//a.bin",
            "./a.bin",
            ".",
            "..",
        ] {
            assert!(
                normalize_rel_path(bad).is_err(),
                "expected normalize_rel_path({bad:?}) to fail"
            );
        }
    }

    #[test]
    fn streaming_overlay_plans_romfs_pfs0_nup_dir_and_rejects_traversal_and_size() {
        let tmp = make_temp_dir("containers");

        // 1. Synthetic RomFS (never extracted to disk)
        let romfs_path = tmp.join("game.romfs");
        fs::write(
            &romfs_path,
            build_romfs(&[
                ("Data/z.bin", b"ZZZZ"),
                ("Data/a.bin", b"AAAA1234"),
                ("Audio/bgm.opus", b"OPUS_AUDIO"),
            ]),
        )
        .unwrap();

        let spec = serde_json::json!({
            "max_entry_bytes": 1024,
            "entries": [
                { "target_rel_path": "Data/z.bin", "op": "replace", "byte_size": 16 },
                { "target_rel_path": "Data/a.bin", "op": "delete" },
                { "target_rel_path": "Extra/new.bin", "op": "add", "byte_size": 32 },
                { "target_rel_path": "../etc/passwd", "op": "replace", "byte_size": 8 },
                { "target_rel_path": "a\\..\\b", "op": "replace", "byte_size": 8 },
                { "target_rel_path": "/abs", "op": "replace", "byte_size": 8 },
                { "target_rel_path": "bad\0name", "op": "replace", "byte_size": 8 },
                { "target_rel_path": "Data/too_big.bin", "op": "add", "max_bytes": 10, "byte_size": 64 },
                { "target_rel_path": "Conflict/dup.bin", "op": "add", "byte_size": 10 },
                { "target_rel_path": "Conflict/dup.bin", "op": "replace", "byte_size": 20 }
            ]
        })
        .to_string();

        let out_romfs = plan_streaming_overlay_json("", romfs_path.to_str().unwrap(), &spec);
        let vr: serde_json::Value = serde_json::from_str(&out_romfs).unwrap();
        assert_eq!(vr["ok"], true);
        assert_eq!(vr["container_kind"], "romfs");
        assert_eq!(vr["base_entries_scanned"], 3);
        assert_eq!(vr["total_bytes"], 48); // 16 + 0 + 32 (dup excluded)

        let planned = vr["planned_files"].as_array().unwrap();
        assert_eq!(planned.len(), 3);
        // Sorted deterministically by target_rel_path
        assert_eq!(planned[0]["target_rel_path"], "Data/a.bin");
        assert_eq!(planned[0]["op"], "delete");
        assert_eq!(planned[0]["base_present"], true);
        assert_eq!(planned[0]["base_bytes"], 8);
        assert_eq!(planned[1]["target_rel_path"], "Data/z.bin");
        assert_eq!(planned[1]["base_present"], true);
        assert_eq!(planned[1]["base_bytes"], 4);
        assert_eq!(planned[2]["target_rel_path"], "Extra/new.bin");
        assert_eq!(planned[2]["base_present"], false);

        let conflicts = vr["conflicts"].as_array().unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0]["target_rel_path"], "Conflict/dup.bin");
        assert_eq!(conflicts[0]["count"], 2);

        let rejected = vr["rejected"].as_array().unwrap();
        assert_eq!(rejected.len(), 5);
        assert!(rejected.iter().any(|r| r["raw_path"] == "Data/too_big.bin"
            && r["reason"].as_str().unwrap().contains("exceeds max_bytes")));

        // 2. Synthetic PFS0 / NSP
        let nsp_path = tmp.join("pack.nsp");
        fs::write(
            &nsp_path,
            build_pfs0(&[("main", b"MAIN"), ("main.npdm", b"NPDM")]),
        )
        .unwrap();
        let pfs_spec = serde_json::json!([
            { "target_rel_path": "main", "op": "replace", "byte_size": 12 }
        ])
        .to_string();
        let vp: serde_json::Value = serde_json::from_str(&plan_streaming_overlay_json(
            "",
            nsp_path.to_str().unwrap(),
            &pfs_spec,
        ))
        .unwrap();
        assert_eq!(vp["ok"], true);
        assert_eq!(vp["container_kind"], "nsp");
        assert_eq!(vp["base_entries_scanned"], 2);
        assert_eq!(vp["planned_files"][0]["base_present"], true);
        assert_eq!(vp["planned_files"][0]["base_bytes"], 4);

        // 3. Directory input
        let dir_base = tmp.join("dir_base");
        fs::create_dir_all(dir_base.join("Data")).unwrap();
        fs::write(dir_base.join("Data/a.bin"), b"12345").unwrap();
        let dir_spec = serde_json::json!({
            "entries": [
                { "target_rel_path": "Data/a.bin", "op": "replace", "max_bytes": 4 }
            ]
        })
        .to_string();
        let vd: serde_json::Value = serde_json::from_str(&plan_streaming_overlay_json(
            "",
            dir_base.to_str().unwrap(),
            &dir_spec,
        ))
        .unwrap();
        assert_eq!(vd["ok"], true);
        assert_eq!(vd["container_kind"], "directory");
        assert_eq!(vd["base_entries_scanned"], 1);
        assert_eq!(vd["planned_files"].as_array().unwrap().len(), 0);
        assert_eq!(vd["rejected"].as_array().unwrap().len(), 1);

        // 4. NUP + .pnk with content_recipes
        let nup_path = tmp.join("game.nup");
        fs::write(
            &nup_path,
            build_nup(&[NupBuildPackage {
                title_id: 0x0100_0000_0001_0000,
                version: 0,
                kind: NupPackageKind::Base,
                flags: 0,
                exefs: &[("main", b"EXE")],
                romfs: &[("Data/patch.bin", b"BASEDATA")],
            }]),
        )
        .unwrap();

        let rt = b"format = \"pnk-runtime/1\"\n[engine]\nfamily = \"custom\"\npreset = \"custom_v1\"\n[metadata]\nbaseline = 4\n";
        let content_patch = b"OVERLAY_BYTES";
        let prof_sha = canonical_module_digest(&[("profile/runtime.toml", rt)]);
        let content_sha = canonical_module_digest(&[("content/Data/patch.bin", content_patch)]);
        let kit_toml = format!(
            "format = \"pnk/1\"\nid = \"peanuts/0100000000010000\"\ntitle_id = \"0100000000010000\"\n\
             name = \"OverlayTest\"\nversion = \"1.0.0\"\n[abi]\ncore_api = 2\nmin_app = \"0.3.0\"\n\
             profile_schema = 8\nshader_chain = 2\nengine_baseline = 4\n[game]\nprogram_id = \"0100000000010000\"\n\
             engine = \"custom\"\n[capabilities]\nruntime_tuning = true\ncontent_recipes = true\n\
             [modules]\nprofile = {{ sha256 = \"{prof_sha}\", impact = \"play\" }}\n\
             content = {{ sha256 = \"{content_sha}\", impact = \"content\" }}\n"
        );
        let pnk_zip = build_pnk_zip(
            kit_toml.as_bytes(),
            None,
            &[
                ("profile/runtime.toml", rt, false),
                ("content/Data/patch.bin", content_patch, false),
            ],
        )
        .unwrap();
        let pnk_path = tmp.join("overlay.pnk");
        fs::write(&pnk_path, &pnk_zip).unwrap();

        let vn: serde_json::Value = serde_json::from_str(&plan_streaming_overlay_json(
            pnk_path.to_str().unwrap(),
            nup_path.to_str().unwrap(),
            "",
        ))
        .unwrap();
        assert_eq!(vn["ok"], true);
        assert_eq!(vn["container_kind"], "nup");
        assert_eq!(vn["base_entries_scanned"], 2);
        assert_eq!(vn["total_bytes"], content_patch.len() as u64);
        assert_eq!(vn["planned_files"][0]["target_rel_path"], "Data/patch.bin");
        assert_eq!(vn["planned_files"][0]["source"], "pnk");
        assert_eq!(vn["planned_files"][0]["base_present"], true);
        assert_eq!(vn["planned_files"][0]["base_bytes"], 8);

        // 5. .pnk with both content/overlay.json AND content/Data/patch.bin reconciles cleanly without self-conflict
        let overlay_spec_bytes = serde_json::json!({
            "entries": [
                { "target_rel_path": "Data/patch.bin", "op": "replace", "max_bytes": 4096 }
            ]
        })
        .to_string()
        .into_bytes();
        let combo_sha = canonical_module_digest(&[
            ("content/Data/patch.bin", content_patch),
            ("content/overlay.json", overlay_spec_bytes.as_slice()),
        ]);
        let combo_toml = format!(
            "format = \"pnk/1\"\nid = \"peanuts/0100000000010000\"\ntitle_id = \"0100000000010000\"\n\
             name = \"ComboOverlay\"\nversion = \"1.0.0\"\n[abi]\ncore_api = 2\nmin_app = \"0.3.0\"\n\
             profile_schema = 8\nshader_chain = 2\nengine_baseline = 4\n[game]\nprogram_id = \"0100000000010000\"\n\
             engine = \"custom\"\n[capabilities]\nruntime_tuning = true\ncontent_recipes = true\n\
             [modules]\nprofile = {{ sha256 = \"{prof_sha}\", impact = \"play\" }}\n\
             content = {{ sha256 = \"{combo_sha}\", impact = \"content\" }}\n"
        );
        let combo_zip = build_pnk_zip(
            combo_toml.as_bytes(),
            None,
            &[
                ("profile/runtime.toml", rt, false),
                ("content/overlay.json", overlay_spec_bytes.as_slice(), false),
                ("content/Data/patch.bin", content_patch, false),
            ],
        )
        .unwrap();
        let combo_pnk = tmp.join("combo.pnk");
        fs::write(&combo_pnk, &combo_zip).unwrap();
        let vc: serde_json::Value = serde_json::from_str(&plan_streaming_overlay_json(
            combo_pnk.to_str().unwrap(),
            nup_path.to_str().unwrap(),
            "",
        ))
        .unwrap();
        assert_eq!(vc["ok"], true, "vc={vc}");
        assert_eq!(vc["conflicts"].as_array().unwrap().len(), 0);
        assert_eq!(vc["planned_files"].as_array().unwrap().len(), 1);
        assert_eq!(
            vc["planned_files"][0]["planned_bytes"],
            content_patch.len() as u64
        );

        // 6. Update+Base NUP resolves Base-only files when Update package is selected
        let multi_nup = tmp.join("layered.nup");
        fs::write(
            &multi_nup,
            build_nup(&[
                NupBuildPackage {
                    title_id: 0x0100_0000_0001_0000,
                    version: 0,
                    kind: NupPackageKind::Base,
                    flags: 0,
                    exefs: &[],
                    romfs: &[
                        ("Data/base_only.bin", b"BASE_DATA"),
                        ("Data/patch.bin", b"OLD"),
                    ],
                },
                NupBuildPackage {
                    title_id: 0x0100_0000_0001_0000,
                    version: 65536,
                    kind: NupPackageKind::Update,
                    flags: 0,
                    exefs: &[],
                    romfs: &[("Data/patch.bin", b"UPDATED_BYTES")],
                },
            ]),
        )
        .unwrap();
        let layered_spec = serde_json::json!({
            "entries": [
                { "target_rel_path": "Data/base_only.bin", "op": "replace" },
                { "target_rel_path": "Data/new_file.bin", "op": "add" }
            ]
        })
        .to_string();
        let vl: serde_json::Value = serde_json::from_str(&plan_streaming_overlay_json(
            "",
            multi_nup.to_str().unwrap(),
            &layered_spec,
        ))
        .unwrap();
        assert_eq!(vl["ok"], true, "vl={vl}");
        assert_eq!(vl["planned_files"].as_array().unwrap().len(), 1);
        assert_eq!(vl["planned_files"][0]["base_present"], true);
        assert_eq!(vl["planned_files"][0]["base_bytes"], 9);
        assert_eq!(vl["rejected"].as_array().unwrap().len(), 1);
        assert!(
            vl["rejected"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("requires known byte_size")
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
