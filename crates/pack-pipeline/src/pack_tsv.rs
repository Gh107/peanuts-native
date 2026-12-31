// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! `pack.tsv` (`format 1`) writer, `.android.key` rewrite-key computation (compatible with
//! `scripts/pack_android.py` `rewrite_keys` and `packer/rewriter_equiv/`), atomic file swaps,
//! and `cheats/` copy.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

pub const PACK_TSV_FORMAT: u32 = 1;
const ROWS_LABEL: &str = "game.tsv build rows";
const SDK_CODE: &str = "sdk_patches.py";
const SDK_DATA: &str = "sdk_patches.tsv";
const SDK_ROWS_LABEL: &str = "sdk_patches.tsv rows";

/// Default `REWRITER` file list matching `scripts/pack_android.py` exactly (names and order).
pub const DEFAULT_REWRITER_FILES: &[&str] = &[
    "patch_nso.py",
    "nso.py",
    "nso_code.py",
    "nso_asm.py",
    "nso_match.py",
    "sdk_patches.py",
    "ue_cvar.py",
    "ue_malloc.py",
    "fps_target.py",
    "ue_region.py",
    "loader_census.py",
];

#[derive(Debug, Clone, Default)]
pub struct PackManifest {
    pub title_id: String,
    pub name: String,
    pub version: u64,
    pub target: String,
    pub modules: Vec<String>,
    pub builds: Vec<(String, String)>,
    pub mod_builds: Vec<(String, String)>,
    pub romfs: String,
    pub aoc: Vec<(u32, String)>,
    pub program: Option<u32>,
    pub application: Option<String>,
    pub romfs_programs: Vec<(u32, String)>,
    pub shaders: Option<String>,
    pub scene_res: Vec<(String, String)>,
    pub variants: Vec<(String, String)>,
    pub ui_shape: Option<String>,
    pub packer: String,
    pub made_by: Option<String>,
    pub rewrite_keys: Vec<(String, String)>,
    pub chain: Option<String>,
}

impl PackManifest {
    /// Renders `pack.tsv` (`format 1`) with LF-only line endings.
    pub fn render(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!("format\t{PACK_TSV_FORMAT}"));
        lines.push(format!("title_id\t{}", self.title_id));
        lines.push(format!("name\t{}", self.name));
        lines.push(format!("version\t{}", self.version));
        lines.push(format!(
            "target\t{}",
            if self.target.is_empty() {
                "android"
            } else {
                self.target.as_str()
            }
        ));
        lines.push(format!("modules\t{}", self.modules.join(" ")));
        for (m, bid) in &self.builds {
            lines.push(format!("build\t{m}={bid}"));
        }
        for (m, bid) in &self.mod_builds {
            lines.push(format!("mod_build\t{m}={bid}"));
        }
        lines.push(format!("romfs\t{}", self.romfs));
        for (idx, rel) in &self.aoc {
            lines.push(format!("aoc\t{idx}\t{rel}"));
        }
        if let Some(p) = self.program {
            lines.push(format!("program\t{p}"));
        }
        if let Some(ref app) = self.application {
            lines.push(format!("application\t{app}"));
        }
        for (idx, rel) in &self.romfs_programs {
            lines.push(format!("romfs_program\t{idx}\t{rel}"));
        }
        if let Some(ref sh) = self.shaders {
            lines.push(format!("shaders\t{sh}"));
        }
        for (n, p) in &self.scene_res {
            lines.push(format!("scene_res\t{n}\t{p}"));
        }
        for (v, p) in &self.variants {
            lines.push(format!("variant\t{v}\t{p}"));
        }
        if let Some(ref ui) = self.ui_shape {
            lines.push(format!("ui_shape\t{ui}"));
        }
        lines.push(format!("packer\t{}", self.packer));
        if let Some(ref by) = self.made_by {
            lines.push(format!("made_by\t{by}"));
        }
        for (m, key) in &self.rewrite_keys {
            lines.push(format!("rewrite_key\t{m}\t{key}"));
        }
        if let Some(ref chain) = self.chain {
            lines.push(format!("chain\t{chain}"));
        }
        let mut out = lines.join("\n");
        out.push('\n');
        out
    }

    pub fn write_atomic(&self, pack_dir: &Path) -> io::Result<()> {
        fs::create_dir_all(pack_dir)?;
        let content = self.render();
        atomic_write_bytes(&pack_dir.join("pack.tsv"), content.as_bytes())
    }
}

/// Writes `bytes` to `<path>.partial` and renames it atomically onto `path`.
/// Removes `<path>.partial` on write or rename failure.
pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing file name"))?;
    let partial = path.with_file_name(format!("{file_name}.partial"));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if let Err(e) = fs::write(&partial, bytes) {
        let _ = fs::remove_file(&partial);
        return Err(e);
    }
    if let Err(e) = fs::rename(&partial, path) {
        let _ = fs::remove_file(&partial);
        return Err(e);
    }
    Ok(())
}

/// Writes `<pack_dir>/<module>.android.key` atomically with LF terminator.
pub fn write_android_key(pack_dir: &Path, module_name: &str, key: &str) -> io::Result<()> {
    let content = format!("{}\n", key.trim());
    atomic_write_bytes(
        &pack_dir.join(format!("{module_name}.android.key")),
        content.as_bytes(),
    )
}

/// Reads `game.tsv` `build` and `fps_decouple` rows identically to `pack_android.py build_rows()`.
pub fn build_rows(game_tsv_bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for row in game_tsv_bytes.split(|&b| b == b'\n') {
        let cells: Vec<&[u8]> = row.split(|&b| b == b'\t').map(trim_py_strip).collect();
        if matches!(
            cells.first().copied(),
            Some(b"build") | Some(b"fps_decouple")
        ) {
            for (i, c) in cells.iter().enumerate() {
                if i > 0 {
                    out.push(b'\t');
                }
                out.extend_from_slice(c);
            }
            out.push(b'\n');
        }
    }
    out
}

fn trim_py_strip(mut s: &[u8]) -> &[u8] {
    let is_ws = |b: u8| matches!(b, b' ' | b'\r' | 0x0b | 0x0c);
    while let Some(&b) = s.first() {
        if is_ws(b) {
            s = &s[1..];
        } else {
            break;
        }
    }
    while let Some(&b) = s.last() {
        if is_ws(b) {
            s = &s[..s.len() - 1];
        } else {
            break;
        }
    }
    s
}

fn module_build_id(bytes: &[u8]) -> Option<String> {
    if bytes.len() >= 0x50 && (&bytes[..4] == b"NSO0" || &bytes[0x10..0x14] == b"NRO0") {
        Some(hex::encode(&bytes[0x40..0x50]))
    } else {
        None
    }
}

fn sdk_builds(module_name: &str, bid: Option<&str>, game_tsv_bytes: &[u8]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let Some(b) = bid {
        out.insert(b.to_string());
    }
    let prefix = format!("{module_name}=");
    for row in build_rows(game_tsv_bytes).split(|&b| b == b'\n') {
        let cells: Vec<&[u8]> = row.split(|&b| b == b'\t').collect();
        if cells.first().copied() == Some(b"build") {
            for cell in cells.iter().skip(3) {
                let s = String::from_utf8_lossy(cell);
                if let Some(val) = s.strip_prefix(&prefix)
                    && !val.is_empty()
                {
                    out.insert(val.to_string());
                }
            }
        }
    }
    out
}

fn sdk_rows(tsv_bytes: &[u8], builds: &BTreeSet<String>) -> Vec<u8> {
    let mut out = Vec::new();
    for row in tsv_bytes.split(|&b| b == b'\n') {
        let cells: Vec<&[u8]> = row.split(|&b| b == b'\t').collect();
        if matches!(cells.first().copied(), Some(b"cut") | Some(b"keep"))
            && let Some(b) = cells.get(1)
        {
            let b_str = String::from_utf8_lossy(b);
            if builds.contains(b_str.as_ref()) {
                out.extend_from_slice(row);
                out.push(b'\n');
            }
        }
    }
    out
}

fn hash_part(h: &mut Sha256, name: &str, bytes: &[u8]) {
    h.update(name.as_bytes());
    h.update([0]);
    h.update(bytes);
}

fn load_equiv_files(repo_root: &Path, rewriter_files: &[&str]) -> BTreeMap<String, Vec<Vec<u8>>> {
    let equiv_dir = repo_root.join("packer/rewriter_equiv");
    let mut out: BTreeMap<String, Vec<Vec<u8>>> = BTreeMap::new();
    let Ok(rd) = fs::read_dir(&equiv_dir) else {
        return out;
    };
    let mut paths: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for p in paths {
        if !p.is_file() {
            continue;
        }
        let Some(fname) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some((name, suffix)) = fname.rsplit_once('.') else {
            continue;
        };
        if name == SDK_CODE && equiv_dir.join(format!("{SDK_DATA}.{suffix}")).is_file() {
            continue;
        }
        if rewriter_files.contains(&name)
            && let Ok(bytes) = fs::read(&p)
        {
            out.entry(name.to_string()).or_default().push(bytes);
        }
    }
    out
}

struct SdkLegacyEntry {
    code_bytes: Vec<u8>,
    data_bytes: Vec<u8>,
    tool_sets: Vec<BTreeMap<String, String>>,
}

/// Loads `packer/rewriter_equiv/sdk_patches.py.<commit>` entries paired with
/// `sdk_patches.tsv.<commit>`, matching `scripts/pack_android.py sdk_legacy()`.
fn load_sdk_legacy(repo_root: &Path, rewriter_files: &[&str]) -> Vec<SdkLegacyEntry> {
    if !rewriter_files.contains(&SDK_CODE) {
        return Vec::new();
    }
    let equiv_dir = repo_root.join("packer/rewriter_equiv");
    let Ok(rd) = fs::read_dir(&equiv_dir) else {
        return Vec::new();
    };
    let prefix = format!("{SDK_CODE}.");
    let mut paths: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    let mut out = Vec::new();
    for p in paths {
        if !p.is_file() {
            continue;
        }
        let Some(fname) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(suffix) = fname.strip_prefix(&prefix) else {
            continue;
        };
        let data_path = equiv_dir.join(format!("{SDK_DATA}.{suffix}"));
        if !data_path.is_file() {
            continue;
        }
        let (Ok(code_bytes), Ok(data_bytes)) = (fs::read(&p), fs::read(&data_path)) else {
            continue;
        };
        let mut tool_sets = Vec::new();
        for row in data_bytes.split(|&b| b == b'\n') {
            let cells: Vec<&[u8]> = row.split(|&b| b == b'\t').collect();
            if cells.first().copied() == Some(b"with") {
                let mut set = BTreeMap::new();
                for cell in cells.iter().skip(1) {
                    let s = String::from_utf8_lossy(cell);
                    if let Some((k, v)) = s.split_once('=') {
                        set.insert(k.to_string(), v.to_string());
                    }
                }
                tool_sets.push(set);
            }
        }
        out.push(SdkLegacyEntry {
            code_bytes,
            data_bytes,
            tool_sets,
        });
    }
    out
}

/// Computes all rewrite keys that count as current for `module_src` (current key first),
/// matching `scripts/pack_android.py rewrite_keys` when `repo_root/packer/` is present.
/// When running standalone without Python `packer/` sources, hashes the module bytes,
/// profile files, and `game.tsv` build rows with a stable Rust engine tag.
pub fn compute_rewrite_keys(
    module_name: &str,
    module_bytes: &[u8],
    profile_dir: &Path,
    repo_root: Option<&Path>,
    pack_dir: Option<&Path>,
) -> io::Result<Vec<String>> {
    let game_tsv = fs::read(profile_dir.join("game.tsv"))?;
    let mut extra_parts: Vec<(String, Vec<u8>)> = Vec::new();
    extra_parts.push((module_name.to_string(), module_bytes.to_vec()));
    for extra in ["patches.py", "patches.tsv"] {
        let p = profile_dir.join(extra);
        if p.is_file() {
            extra_parts.push((extra.to_string(), fs::read(p)?));
        }
    }

    let Some(root) = repo_root else {
        let mut h = Sha256::new();
        hash_part(&mut h, "engine", b"peanuts-pack-rust");
        for (name, bytes) in &extra_parts {
            hash_part(&mut h, name, bytes);
        }
        hash_part(&mut h, ROWS_LABEL, &build_rows(&game_tsv));
        return Ok(vec![format!(
            "{} target=android",
            hex::encode(h.finalize())
        )]);
    };

    let packer_dir = root.join("packer");
    let present_files: Vec<&str> = DEFAULT_REWRITER_FILES
        .iter()
        .copied()
        .filter(|f| packer_dir.join(f).is_file())
        .collect();
    if present_files.is_empty() {
        let mut h = Sha256::new();
        hash_part(&mut h, "engine", b"peanuts-pack-rust");
        for (name, bytes) in &extra_parts {
            hash_part(&mut h, name, bytes);
        }
        hash_part(&mut h, ROWS_LABEL, &build_rows(&game_tsv));
        return Ok(vec![format!(
            "{} target=android",
            hex::encode(h.finalize())
        )]);
    }

    let equiv = load_equiv_files(root, &present_files);
    let legacy = load_sdk_legacy(root, &present_files);
    let mut file_candidates: BTreeMap<&str, Vec<Vec<u8>>> = BTreeMap::new();
    for &f in &present_files {
        let mut candidates = vec![fs::read(packer_dir.join(f))?];
        if let Some(prev) = equiv.get(f) {
            candidates.extend(prev.iter().cloned());
        }
        file_candidates.insert(f, candidates);
    }

    type RewriteVariant<'a> = (Vec<(&'a str, Vec<u8>)>, Option<usize>);
    let mut variants: Vec<RewriteVariant<'_>> = vec![(Vec::new(), None)];
    for &f in &present_files {
        let candidates = &file_candidates[f];
        let mut next = Vec::new();
        for (v, _) in &variants {
            for c in candidates {
                let mut nv = v.clone();
                nv.push((f, c.clone()));
                next.push((nv, None));
            }
        }
        variants = next;
    }

    if !legacy.is_empty() {
        let mut shas: BTreeMap<&str, BTreeMap<String, Vec<u8>>> = BTreeMap::new();
        for &f in &present_files {
            let mut map = BTreeMap::new();
            for b in &file_candidates[f] {
                map.insert(hex::encode(Sha256::digest(b)), b.clone());
            }
            shas.insert(f, map);
        }
        for (idx, entry) in legacy.iter().enumerate() {
            for set in &entry.tool_sets {
                let mut v = Vec::with_capacity(present_files.len());
                let mut ok = true;
                for &f in &present_files {
                    if f == SDK_CODE {
                        v.push((f, entry.code_bytes.clone()));
                    } else if let Some(sha) = set.get(f)
                        && let Some(bytes) = shas.get(f).and_then(|m| m.get(sha))
                    {
                        v.push((f, bytes.clone()));
                    } else {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    variants.push((v, Some(idx)));
                }
            }
        }
    }

    let has_sdk_code = present_files.contains(&SDK_CODE);
    let sdk_row_bytes = if has_sdk_code {
        let bid = module_build_id(module_bytes);
        let builds = sdk_builds(module_name, bid.as_deref(), &game_tsv);
        let data_path = packer_dir.join(SDK_DATA);
        let data_bytes = if data_path.is_file() {
            fs::read(data_path)?
        } else {
            Vec::new()
        };
        let rows = sdk_rows(&data_bytes, &builds);
        variants.retain(|(_, old)| match old {
            None => true,
            Some(idx) => sdk_rows(&legacy[*idx].data_bytes, &builds) == rows,
        });
        rows
    } else {
        Vec::new()
    };

    let mut base_hashes = Vec::with_capacity(variants.len());
    for (v, old) in &variants {
        let mut h = Sha256::new();
        for (name, bytes) in v {
            hash_part(&mut h, name, bytes);
        }
        for (name, bytes) in &extra_parts {
            hash_part(&mut h, name, bytes);
        }
        if has_sdk_code && old.is_none() {
            hash_part(&mut h, SDK_ROWS_LABEL, &sdk_row_bytes);
        }
        base_hashes.push(h);
    }

    let cur_rows = build_rows(&game_tsv);
    let mut tails: Vec<(&str, Vec<u8>)> = vec![
        (ROWS_LABEL, cur_rows.clone()),
        ("game.tsv", game_tsv.clone()),
    ];
    if let Some(pd) = pack_dir {
        let pg = pd.join("game.tsv");
        if pg.is_file() {
            let pb = fs::read(pg)?;
            if pb != game_tsv && build_rows(&pb) == cur_rows {
                tails.push(("game.tsv", pb));
            }
        }
    }

    let mut out = Vec::new();
    for (label, bytes) in &tails {
        for base in &base_hashes {
            let mut h = base.clone();
            hash_part(&mut h, label, bytes);
            out.push(format!("{} target=android", hex::encode(h.finalize())));
        }
    }
    Ok(out)
}

/// Validates a relative path from `game.tsv`, rejecting absolute paths, drive letters,
/// backslashes, empty segments, and `..` traversal components.
pub fn sanitize_rel_path(rel: &str) -> io::Result<PathBuf> {
    let trimmed = rel.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains('\\')
        || (trimmed.len() >= 2 && trimmed.as_bytes()[1] == b':')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("unsafe relative path {rel:?}"),
        ));
    }
    let mut out = PathBuf::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("unsafe path segment {seg:?} in {rel:?}"),
            ));
        }
        out.push(seg);
    }
    Ok(out)
}

/// Parses `cheats` rows from `game.tsv` (`cheats<TAB><relpath>`) and copies them into
/// `<pack_dir>/cheats/`, rejecting path traversal and removing stale files no longer listed.
pub fn place_cheats(profile_dir: &Path, pack_dir: &Path) -> io::Result<Vec<String>> {
    let game_tsv_path = profile_dir.join("game.tsv");
    let mut wanted: Vec<PathBuf> = Vec::new();
    if game_tsv_path.is_file() {
        let text = fs::read_to_string(&game_tsv_path)?;
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = trimmed.split('\t').collect();
            if cols.first().copied() == Some("cheats")
                && let Some(rel) = cols.get(1)
            {
                let safe_rel = sanitize_rel_path(rel)?;
                let src = profile_dir.join(safe_rel);
                if src.is_file() {
                    wanted.push(src);
                }
            }
        }
    }

    let cheats_dir = pack_dir.join("cheats");
    let mut placed = Vec::new();
    if !wanted.is_empty() {
        fs::create_dir_all(&cheats_dir)?;
    }
    let mut keep_names = BTreeSet::new();
    for src in &wanted {
        if let Some(fname) = src.file_name().and_then(|s| s.to_str()) {
            keep_names.insert(fname.to_string());
            let bytes = fs::read(src)?;
            atomic_write_bytes(&cheats_dir.join(fname), &bytes)?;
            placed.push(fname.to_string());
        }
    }
    if cheats_dir.is_dir() {
        for entry in fs::read_dir(&cheats_dir)? {
            let entry = entry?;
            let fname = entry.file_name().to_string_lossy().into_owned();
            if !keep_names.contains(&fname) {
                let _ = fs::remove_file(entry.path());
            }
        }
        if wanted.is_empty() {
            let _ = fs::remove_dir(&cheats_dir);
        }
    }
    Ok(placed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!("pn_pack_tsv_{name}_{nanos}"));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn manifest_renders_format_1_lf_only() {
        let m = PackManifest {
            title_id: "0100000000000000".into(),
            name: "Sample".into(),
            version: 0,
            target: "android".into(),
            modules: vec!["main".into(), "sdk".into()],
            builds: vec![
                ("main".into(), "aaaa".into()),
                ("sdk".into(), "bbbb".into()),
            ],
            romfs: "base/romfs".into(),
            packer: "peanuts-pack-rust/0.2.1".into(),
            rewrite_keys: vec![("main".into(), "deadbeef target=android".into())],
            chain: Some("v-test".into()),
            ..Default::default()
        };
        let rendered = m.render();
        assert!(!rendered.contains('\r'));
        assert!(rendered.starts_with("format\t1\n"));
        assert!(rendered.contains("title_id\t0100000000000000\n"));
        assert!(rendered.contains("rewrite_key\tmain\tdeadbeef target=android\n"));
        assert!(rendered.contains("chain\tv-test\n"));
    }

    #[test]
    fn place_cheats_copies_and_prunes() {
        let d = temp_dir("cheats");
        let prof = d.join("prof");
        let pack = d.join("pack");
        fs::create_dir_all(prof.join("cheats")).unwrap();
        fs::create_dir_all(pack.join("cheats")).unwrap();
        fs::write(prof.join("cheats/0123.txt"), "[test]\n").unwrap();
        fs::write(pack.join("cheats/stale.txt"), "old\n").unwrap();
        fs::write(prof.join("game.tsv"), "cheats\tcheats/0123.txt\n").unwrap();

        let placed = place_cheats(&prof, &pack).unwrap();
        assert_eq!(placed, vec!["0123.txt"]);
        assert!(pack.join("cheats/0123.txt").is_file());
        assert!(!pack.join("cheats/stale.txt").exists());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn build_rows_filters_only_build_and_fps_decouple() {
        let tsv = b"name\tSample\nbuild\t0\t1.0.0\tmain=aaaa\nfps_decouple\t1\nromfs\tfoo\n";
        let got = build_rows(tsv);
        assert_eq!(got, b"build\t0\t1.0.0\tmain=aaaa\nfps_decouple\t1\n");
    }

    #[test]
    fn place_cheats_rejects_path_traversal() {
        for bad in [
            "../secret.txt",
            "cheats/../../secret.txt",
            "/etc/passwd",
            "cheats\\a.txt",
            "C:/a.txt",
        ] {
            let d = temp_dir("cheat_trav");
            let prof = d.join("prof");
            let pack = d.join("pack");
            fs::create_dir_all(&prof).unwrap();
            fs::write(prof.join("game.tsv"), format!("cheats\t{bad}\n")).unwrap();
            let err = place_cheats(&prof, &pack)
                .expect_err(&format!("expected traversal error for {bad}"));
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
            let _ = fs::remove_dir_all(d);
        }
    }

    #[test]
    fn rewriter_files_match_pack_android_order() {
        assert_eq!(
            DEFAULT_REWRITER_FILES,
            &[
                "patch_nso.py",
                "nso.py",
                "nso_code.py",
                "nso_asm.py",
                "nso_match.py",
                "sdk_patches.py",
                "ue_cvar.py",
                "ue_malloc.py",
                "fps_target.py",
                "ue_region.py",
                "loader_census.py",
            ]
        );
    }

    #[test]
    fn compute_rewrite_keys_matches_pack_android_py() {
        use std::process::Command;
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("repo root");
        if !repo_root.join("scripts/pack_android.py").is_file() {
            return;
        }
        let d = temp_dir("key_parity");
        let prof = d.join("prof");
        fs::create_dir_all(&prof).unwrap();
        let mut mod_bytes = vec![0u8; 0x60];
        mod_bytes[0..4].copy_from_slice(b"NSO0");
        mod_bytes[0x40..0x50].copy_from_slice(&[0x11; 16]);
        let mod_path = d.join("main");
        fs::write(&mod_path, &mod_bytes).unwrap();
        let game_tsv = "title_id\t0100000000000000\nname\tSample\nbuild\t0\t1.0.0\tmain=11111111111111111111111111111111\nfps_decouple\t1\n";
        fs::write(prof.join("game.tsv"), game_tsv).unwrap();

        let rust_keys =
            compute_rewrite_keys("main", &mod_bytes, &prof, Some(repo_root), None).unwrap();

        let py_script = format!(
            "import json, sys, types; from pathlib import Path; sys.path.insert(0, r'{}'); import pack_android as pa; g = types.SimpleNamespace(dir=Path(r'{}')); print(json.dumps(pa.rewrite_keys(Path(r'{}'), g)))",
            repo_root.join("scripts").display(),
            prof.display(),
            mod_path.display()
        );
        let py_bin = ["python", "python3"].into_iter().find(|bin| {
            Command::new(bin)
                .arg("-c")
                .arg("import sys; sys.exit(0 if sys.version_info >= (3, 12) else 1)")
                .status()
                .is_ok_and(|s| s.success())
        });
        let Some(py) = py_bin else {
            let _ = fs::remove_dir_all(d);
            return;
        };
        let out = Command::new(py)
            .env("PYTHONUTF8", "1")
            .arg("-c")
            .arg(&py_script)
            .output()
            .expect("run python parity check");
        assert!(
            out.status.success(),
            "python parity script failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let py_keys: Vec<String> = serde_json::from_slice(&out.stdout).expect("parse python keys");
        assert_eq!(
            rust_keys, py_keys,
            "Rust compute_rewrite_keys drifted from pack_android.py rewrite_keys"
        );
        let _ = fs::remove_dir_all(d);
    }
}
