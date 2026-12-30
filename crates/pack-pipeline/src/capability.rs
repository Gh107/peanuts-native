// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Single source of truth for whether an input + profile can be built natively,
//! needs Python shader splitting (`hybrid_python_split`), needs device-side GLSLC
//! capture (`device_only_glslc`), or is unsupported.
//!
//! Mirrors the rules in `app/src/main/java/dev/peanuts/build/RustPackCutover.java`.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::ops::nup_has_nrr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityMode {
    Native,
    HybridPythonSplit,
    DeviceOnlyGlslc,
    Unsupported,
}

impl CapabilityMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::HybridPythonSplit => "hybrid_python_split",
            Self::DeviceOnlyGlslc => "device_only_glslc",
            Self::Unsupported => "unsupported",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityReport {
    pub mode: CapabilityMode,
    pub input_kind: String,
    pub reasons: Vec<String>,
    pub missing_formats: Vec<String>,
    pub needs_oodle: bool,
    pub needs_runtime_capture: bool,
    pub native_import_available: bool,
}

impl CapabilityReport {
    pub fn is_native(&self) -> bool {
        self.mode == CapabilityMode::Native
    }

    pub fn is_buildable(&self) -> bool {
        self.mode != CapabilityMode::Unsupported
    }
}

const PYTHON_ONLY_SPLIT_ENV_KEYS: &[&str] = &[
    "DM_GLSLC_CAPTURE",
    "DM_NVN_SHDUMP_DIR",
    "DM_SPLIT_FILES",
    "DM_SPLIT_DIFF_DIR",
];

const PYTHON_ONLY_REWRITE_ENV_KEYS: &[&str] = &["DM_NUP_FD", "DM_PATCH_VARIANT"];

const UNSUPPORTED_PROFILE_MARKERS: &[&str] = &[
    ".trpfs",
    ".trpfd",
    ".pkz",
    ".ttdat",
    ".mvgl",
    ".p3a",
    ".ycd",
    ".big",
    "#snowdrop",
    ".vbf",
    "#rfm",
];

fn is_disabled(val: &str) -> bool {
    matches!(
        val.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    )
}

fn detect_input_kind(input: &Path) -> &'static str {
    if input.is_dir() {
        return "dir";
    }
    match input
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("nup" | "nx") => "nup",
        Some("nsp") => "nsp",
        Some("xci") => "xci",
        Some("nsz") => "nsz",
        Some("xcz") => "xcz",
        Some("romfs") => "romfs",
        Some("pfs0") => "pfs0",
        _ => "unknown",
    }
}

fn push_unique(list: &mut Vec<String>, item: impl Into<String>) {
    let s = item.into();
    if !list.contains(&s) {
        list.push(s);
    }
}

fn inspect_source_token(
    src: &str,
    origin: &str,
    allow_bare_ext: bool,
    reasons: &mut Vec<String>,
    missing_formats: &mut Vec<String>,
    needs_oodle: &mut bool,
    needs_runtime_capture: &mut bool,
) {
    let lower = src.to_ascii_lowercase();
    if src.contains("#UE3@") {
        *needs_oodle = true;
        push_unique(missing_formats, "ue3_oodle");
        push_unique(
            reasons,
            format!(
                "profile {origin} uses UE3/Oodle sources (#UE3@) not yet supported by Rust shader-split"
            ),
        );
    }
    if lower.contains(".arc#") {
        push_unique(missing_formats, "arc");
        push_unique(
            reasons,
            format!(
                "profile {origin} uses .arc container sources not yet supported by Rust shader-split"
            ),
        );
    }
    if src.contains("#SNVN@") {
        push_unique(missing_formats, "snvn");
        push_unique(
            reasons,
            format!("profile {origin} uses #SNVN@ sources not yet supported by Rust shader-split"),
        );
    }
    if lower.contains("#pgso") {
        push_unique(missing_formats, "pgso");
        push_unique(
            reasons,
            format!(
                "profile {origin} uses #PGSO shader objects not yet supported by Rust shader-split"
            ),
        );
    }
    if lower.contains("#needle@") {
        push_unique(missing_formats, "needle");
        push_unique(
            reasons,
            format!(
                "profile {origin} uses #NEEDLE@ sources not yet supported by Rust shader-split"
            ),
        );
    }
    if lower.contains("#slct@")
        || lower.contains(".wimdo")
        || lower.contains(".wishp")
        || lower.contains(".wismda")
        || lower.contains(".wismt")
        || lower.contains(".wiefb")
        || lower.contains(".wismhd")
    {
        push_unique(missing_formats, "monolith_soft");
        push_unique(
            reasons,
            format!(
                "profile {origin} uses Monolith Soft container/shader sources not yet supported by Rust shader-split"
            ),
        );
    }
    for &marker in UNSUPPORTED_PROFILE_MARKERS {
        if lower.contains(marker) {
            push_unique(missing_formats, marker.trim_start_matches(['.', '#']));
            push_unique(
                reasons,
                format!(
                    "profile {origin} uses {marker} sources not yet supported by Rust shader-split"
                ),
            );
        }
    }
    if lower.contains(".ttarch") {
        push_unique(missing_formats, "ttarch");
        push_unique(
            reasons,
            format!("profile {origin} uses .ttarch sources not yet supported by Rust shader-split"),
        );
    }
    if lower.contains(".xnb") {
        push_unique(missing_formats, "xnb");
        push_unique(
            reasons,
            format!("profile {origin} uses .xnb sources not yet supported by Rust shader-split"),
        );
    }
    if !allow_bare_ext
        && (lower == "runtime" || lower.starts_with("runtime:") || lower.starts_with("runtime "))
    {
        *needs_runtime_capture = true;
        push_unique(
            reasons,
            format!("profile {origin} has runtime-only shaders"),
        );
    }
}

fn scan_shader_map(
    path: &Path,
    reasons: &mut Vec<String>,
    missing_formats: &mut Vec<String>,
    needs_oodle: &mut bool,
    needs_runtime_capture: &mut bool,
) {
    let Ok(f) = File::open(path) else { return };
    let reader = BufReader::new(f);
    let mut src_idx: Option<usize> = None;
    let mut data_rows = 0usize;
    for line in reader.lines().map_while(Result::ok) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if src_idx.is_none() {
            let mut found = if cols.len() >= 5 { Some(4) } else { None };
            for (i, c) in cols.iter().enumerate() {
                if c.trim() == "source" {
                    found = Some(i);
                    break;
                }
            }
            src_idx = Some(found.unwrap_or(4));
            continue;
        }
        data_rows += 1;
        if let Some(idx) = src_idx
            && let Some(cell) = cols.get(idx)
        {
            inspect_source_token(
                cell.trim(),
                "shader_map.tsv",
                false,
                reasons,
                missing_formats,
                needs_oodle,
                needs_runtime_capture,
            );
        }
        if data_rows >= 512 {
            break;
        }
    }
    if data_rows == 0 {
        *needs_runtime_capture = true;
        push_unique(reasons, "profile shader_map.tsv lists no RomFS shaders");
    }
}

fn scan_shader_files(
    path: &Path,
    reasons: &mut Vec<String>,
    missing_formats: &mut Vec<String>,
    needs_oodle: &mut bool,
    needs_runtime_capture: &mut bool,
) {
    let Ok(f) = File::open(path) else { return };
    let reader = BufReader::new(f);
    for line in reader.lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        inspect_source_token(
            trimmed,
            "shader_files.tsv",
            true,
            reasons,
            missing_formats,
            needs_oodle,
            needs_runtime_capture,
        );
    }
}

fn profile_has_patches_py(profile_dir: &Path) -> bool {
    profile_dir.join("patches.py").is_file()
}

fn profile_has_guest_vulkan_or_glslc(profile_dir: &Path) -> bool {
    let game_tsv = profile_dir.join("game.tsv");
    let Ok(text) = fs::read_to_string(game_tsv) else {
        return false;
    };
    text.lines().any(|line| {
        let trimmed = line.trim();
        trimmed.starts_with("glslc_capture\t")
            || trimmed.starts_with("guest_vulkan\t")
            || trimmed.starts_with("guest_spirv\t")
            || trimmed.starts_with("shaders\truntime")
            || trimmed.starts_with("shader_source\truntime")
    })
}

/// Evaluates build capability for `input`, optional game profile directory, and env overrides.
pub fn can_build(
    input: &Path,
    profile_dir: Option<&Path>,
    env_flags: &BTreeMap<String, String>,
) -> CapabilityReport {
    let native_import = crate::import::is_native_available();
    let input_kind = detect_input_kind(input).to_string();
    let mut reasons = Vec::new();
    let mut missing_formats = Vec::new();
    let mut needs_oodle = false;
    let mut needs_runtime_capture = false;
    let mut needs_python_split = false;
    let mut unsupported = false;

    if !input.exists() {
        push_unique(
            &mut reasons,
            format!("input does not exist: {}", input.display()),
        );
        return CapabilityReport {
            mode: CapabilityMode::Unsupported,
            input_kind,
            reasons,
            missing_formats,
            needs_oodle,
            needs_runtime_capture,
            native_import_available: native_import,
        };
    }

    match input_kind.as_str() {
        "unknown" => {
            unsupported = true;
            push_unique(
                &mut reasons,
                format!("unsupported input type: {}", input.display()),
            );
        }
        "nsp" | "xci" | "nsz" | "xcz" => {
            if !native_import {
                unsupported = true;
                push_unique(
                    &mut reasons,
                    format!(".{input_kind} input requires native importer support"),
                );
            }
        }
        "nup" => match nup_has_nrr(input, "") {
            Ok(true) => {
                needs_python_split = true;
                push_unique(
                    &mut reasons,
                    ".nup contains .nrr modules (handled by Python rewriter)",
                );
            }
            Ok(false) => {}
            Err(e) => {
                needs_python_split = true;
                push_unique(
                    &mut reasons,
                    format!("could not scan .nup for .nrr modules ({e}); falling back to Python"),
                );
            }
        },
        _ => {}
    }

    if let Some(v) = env_flags.get("PN_RUST_SPLIT")
        && is_disabled(v)
    {
        needs_python_split = true;
        push_unique(
            &mut reasons,
            format!("disabled by PN_RUST_SPLIT={}", v.trim()),
        );
    }
    if let Some(v) = env_flags.get("PN_RUST_REWRITE")
        && is_disabled(v)
    {
        needs_python_split = true;
        push_unique(
            &mut reasons,
            format!("disabled by PN_RUST_REWRITE={}", v.trim()),
        );
    }
    for &key in PYTHON_ONLY_SPLIT_ENV_KEYS {
        if env_flags.get(key).is_some_and(|v| !v.trim().is_empty()) {
            needs_python_split = true;
            push_unique(&mut reasons, format!("Python-only flag {key} is set"));
        }
    }
    for &key in PYTHON_ONLY_REWRITE_ENV_KEYS {
        if env_flags.get(key).is_some_and(|v| !v.trim().is_empty()) {
            needs_python_split = true;
            push_unique(
                &mut reasons,
                format!("Python-only rewrite flag {key} is set"),
            );
        }
    }
    if env_flags
        .get("DM_GLSLC_CAPTURE")
        .is_some_and(|v| !v.trim().is_empty() && !is_disabled(v))
    {
        needs_runtime_capture = true;
    }

    if let Some(pdir) = profile_dir {
        if profile_has_patches_py(pdir) {
            needs_python_split = true;
            push_unique(
                &mut reasons,
                "profile still ships patches.py (not yet migrated to patches.tsv)",
            );
        }
        if profile_has_guest_vulkan_or_glslc(pdir) {
            needs_runtime_capture = true;
            push_unique(
                &mut reasons,
                "profile requires device-side GLSLC/runtime shader capture",
            );
        }
        let map_path = pdir.join("shader_map.tsv");
        if map_path.is_file() {
            scan_shader_map(
                &map_path,
                &mut reasons,
                &mut missing_formats,
                &mut needs_oodle,
                &mut needs_runtime_capture,
            );
        }
        let files_path = pdir.join("shader_files.tsv");
        if files_path.is_file() {
            scan_shader_files(
                &files_path,
                &mut reasons,
                &mut missing_formats,
                &mut needs_oodle,
                &mut needs_runtime_capture,
            );
        }
    }

    let mode = if unsupported {
        CapabilityMode::Unsupported
    } else if needs_runtime_capture && missing_formats.is_empty() && !needs_python_split {
        CapabilityMode::DeviceOnlyGlslc
    } else if !missing_formats.is_empty() || needs_python_split || needs_oodle {
        CapabilityMode::HybridPythonSplit
    } else {
        CapabilityMode::Native
    };

    CapabilityReport {
        mode,
        input_kind,
        reasons,
        missing_formats,
        needs_oodle,
        needs_runtime_capture,
        native_import_available: native_import,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!("pn_cap_test_{name}_{nanos}"));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn wave3_bdt_kpka_are_native_while_smash_arc_and_trinity_stay_hybrid() {
        for (tag, map_src) in [
            ("bdt", "dvdbnd0.bdt#deadbeef/shader.vpo"),
            ("kpka", "re_chunk_000.pak.kpka#0123456789abcdef#SDF#var0"),
        ] {
            let d = temp_dir(tag);
            let prof = d.join("prof");
            fs::create_dir_all(&prof).unwrap();
            fs::write(
                prof.join("shader_map.tsv"),
                format!(
                    "package\tindex\tstage\tdm_ctl_sha16\tsource\nbase\t0\tvert\t0123456789abcdef\t{map_src}\n"
                ),
            )
            .unwrap();
            let report = can_build(&d, Some(&prof), &BTreeMap::new());
            assert_eq!(
                report.mode,
                CapabilityMode::Native,
                "case={tag} reasons={:?}",
                report.reasons
            );
            assert!(report.missing_formats.is_empty(), "case={tag}");
            let _ = fs::remove_dir_all(d);
        }

        for (tag, map_src, want_fmt) in [
            ("smash_arc", "data.arc#SHDR#0123456789", "arc"),
            (
                "trpfs",
                "arc/data.trpfs#pack.trpak#0123456789abcdef",
                "trpfs",
            ),
            ("trpfd", "arc/data.trpfd", "trpfd"),
        ] {
            let d = temp_dir(tag);
            let prof = d.join("prof");
            fs::create_dir_all(&prof).unwrap();
            fs::write(
                prof.join("shader_map.tsv"),
                format!(
                    "package\tindex\tstage\tdm_ctl_sha16\tsource\nbase\t0\tvert\t0123456789abcdef\t{map_src}\n"
                ),
            )
            .unwrap();
            let report = can_build(&d, Some(&prof), &BTreeMap::new());
            assert_eq!(report.mode, CapabilityMode::HybridPythonSplit, "case={tag}");
            assert!(
                report.missing_formats.contains(&want_fmt.to_string()),
                "case={tag} missing={:?}",
                report.missing_formats
            );
            let _ = fs::remove_dir_all(d);
        }
    }

    #[test]
    fn dir_with_clean_profile_is_native() {
        let d = temp_dir("native");
        let prof = d.join("prof");
        fs::create_dir_all(&prof).unwrap();
        fs::write(
            prof.join("shader_map.tsv"),
            "package\tindex\tstage\tdm_ctl_sha16\tsource\nbase\t0\tfrag\t0123456789abcdef\tshaders/a.bnsh\n",
        )
        .unwrap();
        let report = can_build(&d, Some(&prof), &BTreeMap::new());
        assert_eq!(report.mode, CapabilityMode::Native);
        assert!(report.missing_formats.is_empty());
        assert!(!report.needs_oodle);
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn tier1_cpk_arh_hcps_are_native_while_slct_wimdo_and_ue3_stay_hybrid() {
        for (tag, map_src, files_line) in [
            ("cpk_at", "data.cpk@0x100", "data.cpk"),
            ("cpk_slash", "data.cpk/shaders/a.bnsh", "data.cpk"),
            ("cpk_hash", "data.cpk#a.bnsh", "data.cpk"),
            ("arh_hash", "bf2.arh#shader.bin", "bf2.arh"),
            ("arh_at", "bf2.arh@0x200", "bf2.arh"),
            ("hcps", "shaders/pack#HCPS@0x40", "shaders/pack.bin"),
        ] {
            let d = temp_dir(tag);
            let prof = d.join("prof");
            fs::create_dir_all(&prof).unwrap();
            fs::write(
                prof.join("shader_map.tsv"),
                format!(
                    "package\tindex\tstage\tdm_ctl_sha16\tsource\nbase\t0\tfrag\t0123456789abcdef\t{map_src}\n"
                ),
            )
            .unwrap();
            fs::write(prof.join("shader_files.tsv"), format!("{files_line}\n")).unwrap();
            let report = can_build(&d, Some(&prof), &BTreeMap::new());
            assert_eq!(
                report.mode,
                CapabilityMode::Native,
                "case={tag} reasons={:?}",
                report.reasons
            );
            assert!(report.missing_formats.is_empty(), "case={tag}");
            let _ = fs::remove_dir_all(d);
        }

        for (tag, map_src, want_fmt, want_oodle) in [
            ("slct", "shaders/a#SLCT@0x10", "monolith_soft", false),
            ("wimdo", "model/chr.wimdo", "monolith_soft", false),
            ("ue3", "Game.pak#UE3@0x100", "ue3_oodle", true),
        ] {
            let d = temp_dir(tag);
            let prof = d.join("prof");
            fs::create_dir_all(&prof).unwrap();
            fs::write(
                prof.join("shader_map.tsv"),
                format!(
                    "package\tindex\tstage\tdm_ctl_sha16\tsource\nbase\t0\tvert\t0123456789abcdef\t{map_src}\n"
                ),
            )
            .unwrap();
            let report = can_build(&d, Some(&prof), &BTreeMap::new());
            assert_eq!(report.mode, CapabilityMode::HybridPythonSplit, "case={tag}");
            assert!(
                report.missing_formats.contains(&want_fmt.to_string()),
                "case={tag}"
            );
            assert_eq!(report.needs_oodle, want_oodle, "case={tag}");
            let _ = fs::remove_dir_all(d);
        }
    }

    #[test]
    fn phyre_effects_are_native_except_in_a_vbf() {
        for (source, mode) in [
            (
                "/Kits/Data.kit#KIT@00000002#PHYRE@0x10",
                CapabilityMode::Native,
            ),
            ("/loose/a.fx.phyre#PHYRE@0x10", CapabilityMode::Native),
            (
                "/Data.vbf/a.fx.phyre#PHYRE@0x10",
                CapabilityMode::HybridPythonSplit,
            ),
        ] {
            let d = temp_dir("phyre");
            fs::write(
                d.join("shader_map.tsv"),
                format!("package\tindex\tstage\tdm_ctl_sha16\tsource\nbase\t0\tfrag\t0123456789abcdef\t{source}\n"),
            )
            .unwrap();
            assert_eq!(
                can_build(&d, Some(&d), &BTreeMap::new()).mode,
                mode,
                "{source}"
            );
            let _ = fs::remove_dir_all(d);
        }
    }

    #[test]
    fn ue3_oodle_marks_hybrid_and_needs_oodle() {
        let d = temp_dir("ue3");
        let prof = d.join("prof");
        fs::create_dir_all(&prof).unwrap();
        fs::write(
            prof.join("shader_map.tsv"),
            "package\tindex\tstage\tdm_ctl_sha16\tsource\nbase\t0\tvert\t0123456789abcdef\tGame.pak#UE3@0x100\n",
        )
        .unwrap();
        let report = can_build(&d, Some(&prof), &BTreeMap::new());
        assert_eq!(report.mode, CapabilityMode::HybridPythonSplit);
        assert!(report.needs_oodle);
        assert!(report.missing_formats.contains(&"ue3_oodle".to_string()));
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn runtime_only_shader_map_reports_device_only_glslc() {
        let d = temp_dir("runtime");
        let prof = d.join("prof");
        fs::create_dir_all(&prof).unwrap();
        fs::write(
            prof.join("shader_map.tsv"),
            "package\tindex\tstage\tdm_ctl_sha16\tsource\nbase\t0\tfrag\t0123456789abcdef\truntime:glslc\n",
        )
        .unwrap();
        let report = can_build(&d, Some(&prof), &BTreeMap::new());
        assert_eq!(report.mode, CapabilityMode::DeviceOnlyGlslc);
        assert!(report.needs_runtime_capture);
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn patches_py_forces_hybrid() {
        let d = temp_dir("patchespy");
        let prof = d.join("prof");
        fs::create_dir_all(&prof).unwrap();
        fs::write(prof.join("patches.py"), "# legacy\n").unwrap();
        let report = can_build(&d, Some(&prof), &BTreeMap::new());
        assert_eq!(report.mode, CapabilityMode::HybridPythonSplit);
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn env_opt_out_forces_hybrid() {
        let d = temp_dir("optout");
        let mut env = BTreeMap::new();
        env.insert("PN_RUST_SPLIT".to_string(), "0".to_string());
        let report = can_build(&d, None, &env);
        assert_eq!(report.mode, CapabilityMode::HybridPythonSplit);
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn missing_input_is_unsupported() {
        let report = can_build(
            Path::new("/nonexistent/pn_cap_missing.nup"),
            None,
            &BTreeMap::new(),
        );
        assert_eq!(report.mode, CapabilityMode::Unsupported);
    }

    #[test]
    fn guest_vulkan_and_guest_spirv_mark_device_only() {
        for row in ["guest_vulkan\t0123456789abcdef\n", "guest_spirv\t1\n"] {
            let d = temp_dir("guestvk");
            let prof = d.join("prof");
            fs::create_dir_all(&prof).unwrap();
            fs::write(prof.join("game.tsv"), row).unwrap();
            let report = can_build(&d, Some(&prof), &BTreeMap::new());
            assert_eq!(report.mode, CapabilityMode::DeviceOnlyGlslc, "row={row}");
            assert!(report.needs_runtime_capture, "row={row}");
            let _ = fs::remove_dir_all(d);
        }
    }

    #[test]
    fn nup_nrr_scan_uses_empty_selector_and_flags_nrr_or_error() {
        use archives::nup::{NupBuildPackage, NupPackageKind, build_nup};
        let d = temp_dir("nupnrr");
        let clean = d.join("clean.nup");
        let with_nrr = d.join("nrr.nup");
        let corrupt = d.join("corrupt.nup");
        fs::write(
            &clean,
            build_nup(&[NupBuildPackage {
                title_id: 0x0100_0000_0000_0000,
                version: 0,
                kind: NupPackageKind::Base,
                flags: 0,
                exefs: &[("main", b"abc")],
                romfs: &[("data.bin", b"123")],
            }]),
        )
        .unwrap();
        fs::write(
            &with_nrr,
            build_nup(&[NupBuildPackage {
                title_id: 0x0100_0000_0000_0000,
                version: 0,
                kind: NupPackageKind::Base,
                flags: 0,
                exefs: &[("main", b"abc")],
                romfs: &[("mod.nrr", b"NRR0")],
            }]),
        )
        .unwrap();
        fs::write(&corrupt, b"NOT_A_NUP").unwrap();

        assert_eq!(
            can_build(&clean, None, &BTreeMap::new()).mode,
            CapabilityMode::Native
        );
        let nrr_rep = can_build(&with_nrr, None, &BTreeMap::new());
        assert_eq!(nrr_rep.mode, CapabilityMode::HybridPythonSplit);
        assert!(nrr_rep.reasons.iter().any(|r| r.contains(".nrr")));
        let bad_rep = can_build(&corrupt, None, &BTreeMap::new());
        assert_eq!(bad_rep.mode, CapabilityMode::HybridPythonSplit);
        assert!(
            bad_rep
                .reasons
                .iter()
                .any(|r| r.contains("could not scan .nup"))
        );
        let _ = fs::remove_dir_all(d);
    }
}
