//! `patches.tsv` / `sdk_patches.tsv` parser and typed `patch-ops/1` `expect`-verified patch lowerer.

use std::collections::{BTreeMap, BTreeSet};

use pnk_patchops::{parse_hex_bytes, PatchManifest, PatchSite, RawCut, TypedPatch, TypedPatchOp};
use thiserror::Error;

use crate::asm::{enc_b, enc_movk_w, enc_movn_w, enc_movz_w, NOP, RET};

#[derive(Debug, Error)]
pub enum PatchError {
    #[error("patch table error at line {line}: {message}")]
    Table { line: usize, message: String },
    #[error("cut original bytes mismatch at {offset:#x}: found {found}, expected {expected}")]
    ExpectMismatch { offset: usize, found: String, expected: String },
    #[error("{0}")]
    Invalid(String),
}

/// One raw or lowered cut `(offset, orig_hex_lower, new_hex_lower, reason)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedCut {
    pub offset: usize,
    pub orig_hex: String,
    pub new_hex: String,
    pub reason: String,
}

/// Diagnostic emitted when a `patch-ops/1` op fails `expect` or site resolution cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchDiagnostic {
    pub patch_id: String,
    pub reason: String,
}

/// One observation gate entry `(offset, oid, orig_word_hex8, reason)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObsEntry {
    pub offset: usize,
    pub oid: u32,
    pub orig_word_hex: String,
    pub reason: String,
}

/// Parsed `patches.tsv` / `sdk_patches.tsv` tables keyed by 32-hex build ID.
#[derive(Debug, Clone, Default)]
pub struct PatchTables {
    pub cuts: BTreeMap<String, Vec<AppliedCut>>,
    pub obs: BTreeMap<String, Vec<ObsEntry>>,
    pub rules: BTreeMap<String, String>,
    pub rule_counts: BTreeMap<String, usize>,
}

/// One `build` row of a game profile's `game.tsv` (`build<TAB><version><TAB><display><TAB><module>=<build ID>...`): the builds of each module the
/// game was brought up on. patch_nso.py reads them for a module whose build has no cuts: a build listed there writes no `<name>.match.tsv`, and
/// the table lists the listed builds of the module that have cuts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileBuild {
    pub display: String,
    pub modules: BTreeMap<String, String>,
}

/// The `build` rows of a `game.tsv` as patch_nso.py reads them: each line split at tabs, each cell stripped, rows with more than 3 cells;
/// `module=build ID` cells from the fourth on (the last one of a module wins, as Python's dict does).
pub fn parse_game_tsv_builds(text: &str) -> Vec<ProfileBuild> {
    let mut out = Vec::new();
    for row in text.lines() {
        let c: Vec<&str> = row.split('\t').map(|x| x.trim()).collect();
        if c[0] != "build" || c.len() <= 3 {
            continue;
        }
        let mut modules = BTreeMap::new();
        for cell in &c[3..] {
            if let Some((k, v)) = cell.split_once('=') {
                modules.insert(k.to_string(), v.to_string());
            }
        }
        out.push(ProfileBuild { display: c[2].to_string(), modules });
    }
    out
}

fn parse_0x_hex(s: &str) -> Option<usize> {
    let h = s.strip_prefix("0x")?;
    usize::from_str_radix(h, 16).ok()
}

/// Parses `sdk_patches.tsv` (`format\t1`) or `games/<id>/patches.tsv` (`format\t1`).
pub fn parse_patches_tsv(bytes: &[u8]) -> Result<PatchTables, PatchError> {
    if bytes.contains(&b'\r') {
        return Err(PatchError::Table { line: 1, message: "CR (0x0D) is forbidden".into() });
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|e| PatchError::Table { line: 1, message: format!("invalid UTF-8: {e}") })?;

    let mut tables = PatchTables::default();
    let mut saw_fmt = false;
    let mut keep_builds = BTreeSet::new();

    for (idx, line) in text.lines().enumerate() {
        let line_no = idx + 1;
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if !saw_fmt {
            if cols != ["format", "1"] {
                return Err(PatchError::Table {
                    line: line_no,
                    message: "first non-comment row must be format<TAB>1".into(),
                });
            }
            saw_fmt = true;
            continue;
        }

        match cols[0] {
            "binding" | "step_state" | "step_render_scale" | "step_oot" | "step_limit_only" => {}
            "keep" => {
                if cols.len() != 3 {
                    return Err(PatchError::Table { line: line_no, message: "keep takes 2 columns".into() });
                }
                let bid = cols[1].to_string();
                tables.cuts.entry(bid.clone()).or_default();
                keep_builds.insert(bid);
            }
            "cut" => {
                if cols.len() != 6 {
                    return Err(PatchError::Table { line: line_no, message: "cut takes 5 columns".into() });
                }
                let bid = cols[1];
                if keep_builds.contains(bid) {
                    return Err(PatchError::Table { line: line_no, message: "cut on a keep build".into() });
                }
                let off = parse_0x_hex(cols[2])
                    .ok_or_else(|| PatchError::Table { line: line_no, message: "invalid hex offset".into() })?;
                let ob = parse_hex_bytes(cols[3])
                    .ok_or_else(|| PatchError::Table { line: line_no, message: "invalid orig hex".into() })?;
                let nb = parse_hex_bytes(cols[4])
                    .ok_or_else(|| PatchError::Table { line: line_no, message: "invalid new hex".into() })?;
                if ob.len() != nb.len() || ob.is_empty() || ob.len() % 4 != 0 {
                    return Err(PatchError::Table {
                        line: line_no,
                        message: "cut orig and new must match in length (multiple of 4 bytes)".into(),
                    });
                }
                tables.cuts.entry(bid.to_string()).or_default().push(AppliedCut {
                    offset: off,
                    orig_hex: cols[3].to_string(),
                    new_hex: cols[4].to_string(),
                    reason: cols[5].to_string(),
                });
            }
            "obs" => {
                if cols.len() != 5 {
                    return Err(PatchError::Table { line: line_no, message: "obs takes 4 columns".into() });
                }
                let bid = cols[1].to_string();
                let off = parse_0x_hex(cols[2])
                    .ok_or_else(|| PatchError::Table { line: line_no, message: "invalid obs offset".into() })?;
                let oid = cols[3].parse::<u32>()
                    .map_err(|_| PatchError::Table { line: line_no, message: "invalid obs id".into() })?;
                // Remaining columns: orig_word and reason if present
                tables.obs.entry(bid).or_default().push(ObsEntry {
                    offset: off,
                    oid,
                    orig_word_hex: cols[4].to_string(),
                    reason: "patches.tsv obs".into(),
                });
            }
            "rule" => {
                if cols.len() == 3 {
                    tables.rules.insert(cols[1].to_string(), cols[2].to_string());
                } else if cols.len() >= 4 {
                    tables.rules.insert(cols[1].to_string(), cols[3].to_string());
                    if let Ok(cnt) = cols[2].parse::<usize>() {
                        tables.rule_counts.insert(cols[1].to_string(), cnt);
                    }
                }
            }
            _ => {}
        }
    }

    if !saw_fmt {
        return Err(PatchError::Table { line: 1, message: "missing format row".into() });
    }
    Ok(tables)
}

fn find_pattern_site(
    img: &[u8],
    text_end: usize,
    ro_off: usize,
    data_off: usize,
    pattern: &[Option<u8>],
    offset: i64,
    section: Option<&str>,
) -> Result<usize, String> {
    let (start, end) = match section {
        Some("code") | None => (0, text_end.min(img.len())),
        Some("rodata") => (ro_off.min(img.len()), data_off.min(img.len())),
        Some("data") => (data_off.min(img.len()), img.len()),
        Some(other) => return Err(format!("unknown section {other:?}")),
    };
    if pattern.is_empty() || end < start || end - start < pattern.len() {
        return Err("search range smaller than pattern".into());
    }
    let hay = &img[start..end];
    let mut hits = Vec::new();
    for i in 0..=hay.len() - pattern.len() {
        if pattern.iter().enumerate().all(|(k, b)| b.is_none_or(|exp| hay[i + k] == exp)) {
            hits.push(start + i);
            if hits.len() > 1 {
                return Err("ambiguous pattern match (>1 hits)".into());
            }
        }
    }
    let Some(&base) = hits.first() else {
        return Err("pattern not found".into());
    };
    let final_off = (base as i64)
        .checked_add(offset)
        .ok_or_else(|| "pattern offset overflow".to_string())?;
    if final_off < 0 || (final_off as usize) >= img.len() {
        return Err(format!("resolved offset {final_off:#x} out of bounds"));
    }
    Ok(final_off as usize)
}

fn encode_mov_imm_w(reg_idx: u32, val: i32) -> Vec<u32> {
    let u = val as u32;
    let lo = (u & 0xFFFF) as u16;
    let hi = (u >> 16) as u16;
    if hi == 0 {
        vec![enc_movz_w(reg_idx, lo, 0)]
    } else if hi == 0xFFFF {
        vec![enc_movn_w(reg_idx, !lo, 0)]
    } else {
        vec![enc_movz_w(reg_idx, lo, 0), enc_movk_w(reg_idx, hi, 1)]
    }
}

fn lower_typed_op(patch: &TypedPatch, site_off: usize) -> Result<Vec<u8>, String> {
    let words: Vec<u32> = match &patch.op {
        TypedPatchOp::Nop { count } => vec![NOP; *count as usize],
        TypedPatchOp::RetConst { value } => {
            let mut ws = encode_mov_imm_w(0, *value);
            ws.push(RET);
            ws
        }
        TypedPatchOp::MovImm { reg, value } => {
            let r = reg.strip_prefix('w').and_then(|s| s.parse::<u32>().ok()).ok_or("bad w reg")?;
            let ws = encode_mov_imm_w(r, *value);
            if ws.len() != 1 {
                return Err(format!("mov_imm {value} needs 2 instructions; use ret_const or raw_cut"));
            }
            ws
        }
        TypedPatchOp::FmovConst { reg, value } => {
            let r = reg.strip_prefix('s').and_then(|s| s.parse::<u32>().ok()).ok_or("bad s reg")?;
            if *value == 0.0 && !value.is_sign_negative() {
                // fmov sD, wzr
                vec![0x1E27_03E0 | (r & 31)]
            } else {
                return Err(format!("fmov_const {value} requires literal pool or 8-bit FP imm"));
            }
        }
        TypedPatchOp::BranchSkip { delta_insns } => {
            let target = (site_off as i64) + (*delta_insns as i64) * 4;
            vec![enc_b(site_off as i64, target)?]
        }
        _ => return Err("typed op requires host gate or runtime pool lowering".into()),
    };
    let mut out = Vec::with_capacity(words.len() * 4);
    for w in words {
        out.extend_from_slice(&w.to_le_bytes());
    }
    Ok(out)
}

/// Module layout and filter context passed to [`apply_patch_ops`].
#[derive(Debug, Clone, Copy)]
pub struct PatchApplyContext<'a> {
    pub text_end: usize,
    pub ro_off: usize,
    pub data_off: usize,
    pub module_name: &'a str,
    pub build_id_hex16: &'a str,
    pub allow_raw_cuts: bool,
}

/// Applies `patch-ops/1` typed operations and `[[raw_cut]]`s with strict `expect` verification.
/// Mismatched `expect` bytes cleanly skip the op and emit a diagnostic instead of patching blindly.
pub fn apply_patch_ops(
    img: &mut [u8],
    ctx: &PatchApplyContext<'_>,
    manifest: &PatchManifest,
) -> (Vec<AppliedCut>, Vec<PatchDiagnostic>) {
    let mut applied = Vec::new();
    let mut diagnostics = Vec::new();

    let matches_build = |builds: &[String]| -> bool {
        builds.is_empty()
            || builds.iter().any(|b| {
                b.eq_ignore_ascii_case(ctx.build_id_hex16)
                    || b.as_bytes()
                        .get(..16)
                        .zip(ctx.build_id_hex16.as_bytes().get(..16))
                        .is_some_and(|(a, id)| a.eq_ignore_ascii_case(id))
            })
    };

    for (idx, op) in manifest.ops.iter().enumerate() {
        let pid = op.id.clone().unwrap_or_else(|| format!("op[{idx}]"));
        if op.module != ctx.module_name || !matches_build(&op.builds) {
            continue;
        }
        if matches!(op.op, TypedPatchOp::EngineRule { .. }) {
            continue;
        }
        let Some(site) = &op.site else {
            diagnostics.push(PatchDiagnostic { patch_id: pid, reason: "missing site".into() });
            continue;
        };
        let Some(expect) = &op.expect else {
            diagnostics.push(PatchDiagnostic { patch_id: pid, reason: "missing expect".into() });
            continue;
        };
        let off = match site {
            PatchSite::Offset(o) => match usize::try_from(*o) {
                Ok(v) => v,
                Err(_) => {
                    diagnostics.push(PatchDiagnostic { patch_id: pid, reason: format!("site {o:#x} out of bounds") });
                    continue;
                }
            },
            PatchSite::Pattern { find, offset, section } => {
                match find_pattern_site(img, ctx.text_end, ctx.ro_off, ctx.data_off, find, *offset, section.as_deref())
                {
                    Ok(o) => o,
                    Err(why) => {
                        diagnostics.push(PatchDiagnostic { patch_id: pid, reason: why });
                        continue;
                    }
                }
            }
        };
        if off.checked_add(expect.len()).is_none_or(|end| end > img.len()) {
            diagnostics.push(PatchDiagnostic { patch_id: pid, reason: format!("site {off:#x} out of bounds") });
            continue;
        }
        if &img[off..off + expect.len()] != expect.as_slice() {
            diagnostics.push(PatchDiagnostic {
                patch_id: pid,
                reason: format!(
                    "expect mismatch at {off:#x}: found {}, expected {}",
                    hex::encode(&img[off..off + expect.len()]),
                    hex::encode(expect)
                ),
            });
            continue;
        }
        match lower_typed_op(op, off) {
            Ok(repl) => {
                if repl.len() != expect.len() {
                    diagnostics.push(PatchDiagnostic {
                        patch_id: pid,
                        reason: format!("lowered byte length {} != expect length {}", repl.len(), expect.len()),
                    });
                    continue;
                }
                img[off..off + repl.len()].copy_from_slice(&repl);
                applied.push(AppliedCut {
                    offset: off,
                    orig_hex: hex::encode(expect),
                    new_hex: hex::encode(&repl),
                    reason: format!("patch-ops/1 {pid}"),
                });
            }
            Err(why) => diagnostics.push(PatchDiagnostic { patch_id: pid, reason: why }),
        }
    }

    if ctx.allow_raw_cuts {
        for (idx, cut) in manifest.raw_cuts.iter().enumerate() {
            let pid = cut.id.clone().unwrap_or_else(|| format!("raw_cut[{idx}]"));
            if cut.module != ctx.module_name || !matches_build(&cut.builds) {
                continue;
            }
            if let Err(why) = apply_one_raw_cut(img, ctx.text_end, ctx.ro_off, ctx.data_off, cut, &mut applied) {
                diagnostics.push(PatchDiagnostic { patch_id: pid, reason: why });
            }
        }
    }

    (applied, diagnostics)
}

fn apply_one_raw_cut(
    img: &mut [u8],
    text_end: usize,
    ro_off: usize,
    data_off: usize,
    cut: &RawCut,
    applied: &mut Vec<AppliedCut>,
) -> Result<(), String> {
    let off = match &cut.site {
        PatchSite::Offset(o) => usize::try_from(*o).map_err(|_| format!("raw_cut site {o:#x} out of bounds"))?,
        PatchSite::Pattern { find, offset, section } => {
            find_pattern_site(img, text_end, ro_off, data_off, find, *offset, section.as_deref())?
        }
    };
    if cut.bytes.len() != cut.expect.len() || off.checked_add(cut.expect.len()).is_none_or(|end| end > img.len()) {
        return Err(format!("raw_cut length/bounds invalid at {off:#x}"));
    }
    if &img[off..off + cut.expect.len()] != cut.expect.as_slice() {
        return Err(format!(
            "expect mismatch at {off:#x}: found {}, expected {}",
            hex::encode(&img[off..off + cut.expect.len()]),
            hex::encode(&cut.expect)
        ));
    }
    img[off..off + cut.bytes.len()].copy_from_slice(&cut.bytes);
    applied.push(AppliedCut {
        offset: off,
        orig_hex: hex::encode(&cut.expect),
        new_hex: hex::encode(&cut.bytes),
        reason: cut.reason.clone(),
    });
    Ok(())
}
