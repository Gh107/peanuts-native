// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! `patches.tsv` / `sdk_patches.tsv` parser and typed `patch-ops/1` `expect`-verified patch lowerer.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use pnk_patchops::{parse_hex_bytes, PatchManifest, PatchSite, RawCut, TypedPatch, TypedPatchOp};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::asm::{
    enc_adrp, enc_b, enc_ldp_post, enc_movk_w, enc_movn_w, enc_movz_w, enc_stp_pre, reloc_check, reloc_class,
    reloc_layout, reloc_width, relocate, NOP, RET,
};
use crate::nso_match::{MatchFn, MatchRule};

const SITE_STUB: &str = "frame step (0 = original): ";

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepTarget {
    Label(String),
    Offset(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepPutItem {
    BranchLabel(String),
    Word(u32),
}

/// One instruction/directive in a `FRAME_STEP` (`step_*` rows) program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameStepOp {
    Site { offset: usize, orig_hex: String },
    Label(String),
    Word(u32),
    Adrp { reg: u32, target: Option<usize> },
    B(StepTarget),
    Bl(StepTarget),
    Put { offset: usize, items: Vec<StepPutItem>, reason: String },
    RenderScale,
    LimitOnly,
    RelocBlock { words: Vec<(i64, u32)> },
    RelocBlockMissing { rel: String, line: usize },
    RelocAlias { addr: i64, label: String },
    RelocSite { offset: usize, orig_word: u32, new_word: u32, reason: String },
}

/// Compiled `FRAME_STEP` program from `step_*` rows (`nso_match.py frame_step_program`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameStepProgram {
    pub ops: Vec<FrameStepOp>,
    pub reads_state: bool,
}

/// Execution callbacks for `FrameStepProgram` (`patch_nso.py` `_FsCtx`).
pub trait FrameStepCtx {
    fn here(&self) -> i64;
    fn emit(&mut self, word: u32);
    fn site(&self, offset: usize, orig_hex: &str) -> Result<(), PatchError>;
    fn put(&mut self, offset: usize, words: &[u32], reason: &str) -> Result<(), PatchError>;
    fn state(&mut self) -> Result<i64, PatchError>;
    fn set_render_scale(&mut self, val: u8);
    fn set_limit_only(&mut self, val: u8) {
        let _ = val;
    }
}

impl FrameStepProgram {
    pub fn reads_state(&self) -> bool {
        self.reads_state
    }

    pub fn execute(&self, ctx: &mut dyn FrameStepCtx) -> Result<(), PatchError> {
        let has_reloc = self.ops.iter().any(|op| {
            matches!(
                op,
                FrameStepOp::RelocBlock { .. }
                    | FrameStepOp::RelocBlockMissing { .. }
                    | FrameStepOp::RelocAlias { .. }
                    | FrameStepOp::RelocSite { .. }
            )
        });

        let mut static_labels: HashMap<String, i64> = HashMap::new();
        let mut moved: HashMap<i64, i64> = HashMap::new();
        let mut block_starts: Vec<i64> = Vec::new();

        if has_reloc {
            let mut pos = ctx.here();
            for op in &self.ops {
                match op {
                    FrameStepOp::RelocBlockMissing { rel, line } => {
                        return Err(PatchError::Table {
                            line: *line,
                            message: format!("{rel} is missing: the frame step of this build cannot be made without it"),
                        });
                    }
                    FrameStepOp::Label(name) => {
                        static_labels.insert(name.clone(), pos);
                    }
                    FrameStepOp::Word(_) | FrameStepOp::Adrp { .. } | FrameStepOp::B(_) | FrameStepOp::Bl(_) => {
                        pos += 4;
                    }
                    FrameStepOp::RelocBlock { words } => {
                        block_starts.push(pos);
                        let layout = reloc_layout(words, pos).map_err(PatchError::Invalid)?;
                        moved.extend(layout);
                        let sum_w: usize = words
                            .iter()
                            .map(|&(_, w)| reloc_width(w))
                            .collect::<Result<Vec<_>, _>>()
                            .map_err(PatchError::Invalid)?
                            .into_iter()
                            .sum();
                        pos += 4 * (sum_w as i64);
                    }
                    FrameStepOp::RelocSite { orig_word, new_word, .. } => {
                        let w_new = reloc_width(*new_word).map_err(PatchError::Invalid)?;
                        let w_orig = reloc_width(*orig_word).map_err(PatchError::Invalid)?;
                        pos += 4 * ((8 + w_new + w_orig) as i64);
                    }
                    _ => {}
                }
            }
            for op in &self.ops {
                if let FrameStepOp::RelocAlias { addr, label } = op {
                    moved.insert(*addr, static_labels[label]);
                }
            }
        }

        let mut at: HashMap<String, i64> = HashMap::new();
        let mut block_idx = 0usize;
        for op in &self.ops {
            match op {
                FrameStepOp::Site { offset, orig_hex } => {
                    ctx.site(*offset, orig_hex)?;
                }
                FrameStepOp::Label(name) => {
                    let h = ctx.here();
                    at.insert(name.clone(), h);
                    if has_reloc && static_labels.get(name).copied() != Some(h) {
                        return Err(PatchError::Invalid(format!(
                            "frame step label {name}: at {h:#x}, not {:#x}",
                            static_labels[name]
                        )));
                    }
                }
                FrameStepOp::Word(w) => ctx.emit(*w),
                FrameStepOp::Adrp { reg, target } => {
                    let tgt = match target {
                        None => ctx.state()?,
                        Some(o) => *o as i64,
                    };
                    let w = enc_adrp(*reg, ctx.here(), tgt).map_err(PatchError::Invalid)?;
                    ctx.emit(w);
                }
                FrameStepOp::B(tgt) | FrameStepOp::Bl(tgt) => {
                    let dest = match tgt {
                        StepTarget::Label(l) => at[l],
                        StepTarget::Offset(o) => *o as i64,
                    };
                    let is_bl = matches!(op, FrameStepOp::Bl(_));
                    let w = enc_b(ctx.here(), dest).map_err(PatchError::Invalid)? | if is_bl { 0x8000_0000 } else { 0 };
                    ctx.emit(w);
                }
                FrameStepOp::Put { offset, items, reason } => {
                    let mut words = Vec::with_capacity(items.len());
                    for (i, item) in items.iter().enumerate() {
                        match item {
                            StepPutItem::BranchLabel(lbl) => {
                                let pc = (*offset + 4 * i) as i64;
                                words.push(enc_b(pc, at[lbl]).map_err(PatchError::Invalid)?);
                            }
                            StepPutItem::Word(w) => words.push(*w),
                        }
                    }
                    ctx.put(*offset, &words, reason)?;
                }
                FrameStepOp::RenderScale => ctx.set_render_scale(1),
                FrameStepOp::LimitOnly => ctx.set_limit_only(1),
                FrameStepOp::RelocBlock { words } => {
                    let expected_start = block_starts[block_idx];
                    block_idx += 1;
                    if ctx.here() != expected_start {
                        return Err(PatchError::Invalid(format!(
                            "frame step block: at {:#x}, not {expected_start:#x}",
                            ctx.here()
                        )));
                    }
                    for &(old, w) in words {
                        if ctx.here() != moved[&old] {
                            return Err(PatchError::Invalid(format!(
                                "frame step block word {old:#x}: at {:#x}, not {:#x}",
                                ctx.here(),
                                moved[&old]
                            )));
                        }
                        for x in relocate(w, old, ctx.here(), &moved).map_err(PatchError::Invalid)? {
                            ctx.emit(x);
                        }
                    }
                }
                FrameStepOp::RelocBlockMissing { rel, line } => {
                    return Err(PatchError::Table {
                        line: *line,
                        message: format!("{rel} is missing"),
                    });
                }
                FrameStepOp::RelocAlias { .. } => {}
                FrameStepOp::RelocSite {
                    offset,
                    orig_word,
                    new_word,
                    reason,
                } => {
                    let orig_hex = hex::encode(orig_word.to_le_bytes());
                    ctx.site(*offset, &orig_hex)?;
                    let start = ctx.here();
                    let state = ctx.state()?;
                    let nw = reloc_width(*new_word).map_err(PatchError::Invalid)? as u32;
                    ctx.emit(enc_stp_pre(16, 17, 31, -16));
                    ctx.emit(enc_adrp(16, start + 4, state).map_err(PatchError::Invalid)?);
                    ctx.emit(0xB940_0210);
                    ctx.emit(0x3400_0010 | ((3 + nw) << 5));
                    ctx.emit(enc_ldp_post(16, 17, 31, 16));
                    for x in relocate(*new_word, *offset as i64, ctx.here(), &moved).map_err(PatchError::Invalid)? {
                        ctx.emit(x);
                    }
                    ctx.emit(enc_b(ctx.here(), (*offset + 4) as i64).map_err(PatchError::Invalid)?);
                    ctx.emit(enc_ldp_post(16, 17, 31, 16));
                    let empty = HashMap::new();
                    for x in relocate(*orig_word, *offset as i64, ctx.here(), &empty).map_err(PatchError::Invalid)? {
                        ctx.emit(x);
                    }
                    ctx.emit(enc_b(ctx.here(), (*offset + 4) as i64).map_err(PatchError::Invalid)?);
                    let branch = enc_b(*offset as i64, start).map_err(PatchError::Invalid)?;
                    ctx.put(*offset, &[branch], &format!("{SITE_STUB}{reason}"))?;
                }
            }
        }
        Ok(())
    }
}

/// Parsed `patches.tsv` / `sdk_patches.tsv` tables keyed by 32-hex build ID.
#[derive(Debug, Clone, Default)]
pub struct PatchTables {
    pub cuts: BTreeMap<String, Vec<AppliedCut>>,
    pub obs: BTreeMap<String, Vec<ObsEntry>>,
    pub rules: BTreeMap<String, String>,
    pub rule_counts: BTreeMap<String, usize>,
    pub capabilities: BTreeMap<String, Vec<String>>,
    pub variant_cuts: BTreeMap<String, BTreeMap<String, Vec<AppliedCut>>>,
    pub frame_steps: BTreeMap<String, FrameStepProgram>,
    pub match_cuts: BTreeMap<String, Vec<MatchRule>>,
}

impl PatchTables {
    /// Merges `other` into `self`, rejecting duplicate build claims as `patch_nso.py load_patches` does.
    pub fn merge(&mut self, other: PatchTables) -> Result<(), PatchError> {
        for (bid, v) in other.cuts {
            if self.cuts.contains_key(&bid) {
                return Err(PatchError::Invalid(format!("CUTS of build {bid} claimed twice")));
            }
            self.cuts.insert(bid, v);
        }
        for (bid, v) in other.obs {
            if self.obs.contains_key(&bid) {
                return Err(PatchError::Invalid(format!("OBS of build {bid} claimed twice")));
            }
            self.obs.insert(bid, v);
        }
        for (bid, v) in other.capabilities {
            if self.capabilities.contains_key(&bid) {
                return Err(PatchError::Invalid(format!("CAPABILITIES of build {bid} claimed twice")));
            }
            self.capabilities.insert(bid, v);
        }
        for (bid, v) in other.frame_steps {
            if self.frame_steps.contains_key(&bid) {
                return Err(PatchError::Invalid(format!("FRAME_STEP of build {bid} claimed twice")));
            }
            self.frame_steps.insert(bid, v);
        }
        for (var, builds) in other.variant_cuts {
            let entry = self.variant_cuts.entry(var.clone()).or_default();
            for (bid, v) in builds {
                if entry.contains_key(&bid) {
                    return Err(PatchError::Invalid(format!("VARIANT_CUTS {var} of build {bid} claimed twice")));
                }
                entry.insert(bid, v);
            }
        }
        for (k, v) in other.rules {
            self.rules.insert(k, v);
        }
        for (k, v) in other.rule_counts {
            self.rule_counts.insert(k, v);
        }
        for (m, rs) in other.match_cuts {
            self.match_cuts.entry(m).or_default().extend(rs);
        }
        Ok(())
    }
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

fn is_lower_hex_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn parse_0x_hex_canon(s: &str) -> Option<usize> {
    let h = s.strip_prefix("0x")?;
    if !is_lower_hex_digits(h) || (h.len() > 1 && h.starts_with('0')) {
        return None;
    }
    usize::from_str_radix(h, 16).ok()
}

fn parse_u32_hex8(s: &str) -> Option<u32> {
    if s.len() != 8 || !is_lower_hex_digits(s) {
        return None;
    }
    u32::from_str_radix(s, 16).ok()
}

fn is_valid_bid(s: &str) -> bool {
    s.len() == 32 && is_lower_hex_digits(s)
}

fn is_valid_ident(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_valid_cap(s: &str) -> bool {
    let mut b = s.bytes();
    let Some(first) = b.next() else { return false };
    first.is_ascii_uppercase() && b.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
}

fn is_valid_label(s: &str) -> bool {
    let mut b = s.bytes();
    let Some(first) = b.next() else { return false };
    first.is_ascii_lowercase() && b.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

fn is_valid_relpath(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    for seg in s.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return false;
        }
        let mut b = seg.bytes();
        let Some(first) = b.next() else { return false };
        if !(first.is_ascii_alphanumeric() || first == b'_') {
            return false;
        }
        if !b.all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-')) {
            return false;
        }
    }
    true
}

fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64 && is_lower_hex_digits(s)
}

/// Parses a `variant_rows` cut file (`nso_match.cut_rows`).
fn parse_cut_rows(text: &str, source: &str, where_name: &str) -> Result<Vec<AppliedCut>, PatchError> {
    if text.contains('\r') {
        return Err(PatchError::Table {
            line: 1,
            message: format!("{where_name}: a carriage return (LF line ends only)"),
        });
    }
    let mut out = Vec::new();
    let mut why: Option<String> = None;
    let mut seen = BTreeSet::new();
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    for (idx, line) in lines.into_iter().enumerate() {
        let ln = idx + 1;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix('#') {
            why = Some(rest.trim().to_string());
            continue;
        }
        let c: Vec<&str> = line.split('\t').collect();
        if c.len() != 3 {
            return Err(PatchError::Table {
                line: ln,
                message: format!("{where_name}:{ln}: 3 cells (<offset> <original> <new>), not {}", c.len()),
            });
        }
        let off = parse_0x_hex_canon(c[0]).ok_or_else(|| PatchError::Table {
            line: ln,
            message: format!("{where_name}:{ln}: invalid offset {:?}", c[0]),
        })?;
        for x in [c[1], c[2]] {
            if !is_lower_hex_digits(x) || x.len() % 8 != 0 {
                return Err(PatchError::Table {
                    line: ln,
                    message: format!("{where_name}:{ln}: bytes {x:?}: lower-case hex, whole 4-byte words"),
                });
            }
        }
        if c[1].len() != c[2].len() {
            return Err(PatchError::Table {
                line: ln,
                message: format!("{where_name}:{ln}: original and replacement differ in length"),
            });
        }
        if !seen.insert(off) {
            return Err(PatchError::Table {
                line: ln,
                message: format!("{where_name}:{ln}: offset {} repeated", c[0]),
            });
        }
        let reason = match &why {
            Some(w) if !w.is_empty() => format!("{source}: {w}"),
            _ => source.to_string(),
        };
        out.push(AppliedCut {
            offset: off,
            orig_hex: c[1].to_string(),
            new_hex: c[2].to_string(),
            reason,
        });
    }
    if out.is_empty() {
        return Err(PatchError::Table {
            line: 1,
            message: format!("{where_name}: no rows"),
        });
    }
    Ok(out)
}

/// Parses a `step_reloc_block` file (`nso_match.reloc_rows`).
fn parse_reloc_rows(text: &str, where_name: &str) -> Result<Vec<(i64, u32)>, PatchError> {
    if text.contains('\r') {
        return Err(PatchError::Table {
            line: 1,
            message: format!("{where_name}: a carriage return (LF line ends only)"),
        });
    }
    let mut out = Vec::new();
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    for (idx, line) in lines.into_iter().enumerate() {
        let ln = idx + 1;
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let c: Vec<&str> = line.split('\t').collect();
        if c.len() != 3 {
            return Err(PatchError::Table {
                line: ln,
                message: format!("{where_name}:{ln}: 3 cells (<old address> <word> <note>), not {}", c.len()),
            });
        }
        let addr = parse_0x_hex_canon(c[0]).ok_or_else(|| PatchError::Table {
            line: ln,
            message: format!("{where_name}:{ln}: invalid address {:?}", c[0]),
        })?;
        let word = parse_u32_hex8(c[1]).ok_or_else(|| PatchError::Table {
            line: ln,
            message: format!("{where_name}:{ln}: invalid word {:?}", c[1]),
        })?;
        if c[2].trim().is_empty() {
            return Err(PatchError::Table {
                line: ln,
                message: format!("{where_name}:{ln}: no note"),
            });
        }
        out.push((addr as i64, word));
    }
    if out.is_empty() {
        return Err(PatchError::Table {
            line: 1,
            message: format!("{where_name}: no rows"),
        });
    }
    reloc_check(&out).map_err(|e| PatchError::Table {
        line: 1,
        message: format!("{where_name}: {e}"),
    })?;
    Ok(out)
}

fn reloc_program_check(ops: &[FrameStepOp], blocks: &[Vec<(i64, u32)>]) -> Result<(), String> {
    let mut moved: HashMap<i64, &'static str> = HashMap::new();
    for words in blocks {
        for &(old, _) in words {
            if moved.contains_key(&old) {
                return Err(format!("step_reloc_block: {old:#x} is in two blocks"));
            }
            moved.insert(old, "block");
        }
    }
    for op in ops {
        if let FrameStepOp::RelocAlias { addr, .. } = op {
            if let Some(&kind) = moved.get(addr) {
                let why = if kind == "alias" { "repeated" } else { "an address of a block's code" };
                return Err(format!("step_reloc_alias {addr:#x}: {why}"));
            }
            moved.insert(*addr, "alias");
        }
    }
    for op in ops {
        if let FrameStepOp::RelocSite {
            offset,
            orig_word,
            new_word,
            ..
        } = op
        {
            let o_i64 = *offset as i64;
            if moved.contains_key(&o_i64) {
                return Err(format!("step_reloc_site {offset:#x}: code moved from there (a block or an alias)"));
            }
            reloc_class(*orig_word).map_err(|e| format!("step_reloc_site {offset:#x}: {e}"))?;
            reloc_class(*new_word).map_err(|e| format!("step_reloc_site {offset:#x}: {e}"))?;
        }
    }
    Ok(())
}

/// Parses `sdk_patches.tsv` (`format\t1`) or `games/<id>/patches.tsv` (`format\t1`) without external file resolution.
pub fn parse_patches_tsv(bytes: &[u8]) -> Result<PatchTables, PatchError> {
    parse_patches_tsv_with_dir(bytes, None)
}

/// Parses a `patches.tsv` file on disk, resolving `variant_rows` / `step_reloc_block` files relative to its parent folder.
pub fn parse_patches_tsv_file(path: &Path) -> Result<PatchTables, PatchError> {
    let bytes = std::fs::read(path).map_err(|e| PatchError::Table {
        line: 1,
        message: format!("{}: {e}", path.display()),
    })?;
    parse_patches_tsv_with_dir(&bytes, path.parent())
}

struct StepBuildState {
    ops: Vec<FrameStepOp>,
    labels: BTreeSet<String>,
    used: BTreeSet<String>,
    puts: usize,
    scale: bool,
    limit_only: bool,
    files: Vec<(usize, String, String, usize)>, // (line, relpath, sha256, op_index)
    at: BTreeMap<usize, u8>,                    // bit 1 = site, bit 2 = put, bit 4 = both (reloc_site)
}

impl StepBuildState {
    fn new() -> Self {
        Self {
            ops: Vec::new(),
            labels: BTreeSet::new(),
            used: BTreeSet::new(),
            puts: 0,
            scale: false,
            limit_only: false,
            files: Vec::new(),
            at: BTreeMap::new(),
        }
    }
}

struct VariantFileEntry {
    line: usize,
    is_rows: bool,
    bid: Option<String>,
    rel: String,
    sha256: String,
    source: Option<String>,
}

/// Parses `sdk_patches.tsv` or `patches.tsv` (`format\t1`), optionally resolving external `variant_rows` and `step_reloc_block` files under `base_dir`.
pub fn parse_patches_tsv_with_dir(bytes: &[u8], base_dir: Option<&Path>) -> Result<PatchTables, PatchError> {
    if bytes.contains(&b'\r') {
        return Err(PatchError::Table { line: 1, message: "CR (0x0D) is forbidden".into() });
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|e| PatchError::Table { line: 1, message: format!("invalid UTF-8: {e}") })?;

    let mut tables = PatchTables::default();
    let mut saw_fmt = false;
    let mut keep_builds = BTreeSet::new();
    let mut seen_keys: BTreeSet<String> = BTreeSet::new();
    let mut steps: BTreeMap<String, StepBuildState> = BTreeMap::new();
    let mut variant_files: BTreeMap<String, Vec<VariantFileEntry>> = BTreeMap::new();

    // Active match rule being accumulated
    let mut cur_rule: Option<(String, MatchRule)> = None;
    let mut cur_fn_idx: Option<usize> = None;

    let close_rule = |cur_rule: &mut Option<(String, MatchRule)>, cur_fn_idx: &mut Option<usize>, tables: &mut PatchTables, line_no: usize| -> Result<(), PatchError> {
        if let Some((module, rule)) = cur_rule.take() {
            *cur_fn_idx = None;
            if rule.multi && rule.functions.len() < 2 {
                return Err(PatchError::Table {
                    line: line_no,
                    message: format!("MATCH_CUTS {:?}: a patch of several functions needs at least two", rule.name),
                });
            }
            for f in &rule.functions {
                if f.cuts.is_empty() {
                    return Err(PatchError::Table {
                        line: line_no,
                        message: format!("MATCH_CUTS {:?}: function patch has no cuts", rule.name),
                    });
                }
            }
            tables.match_cuts.entry(module).or_default().push(rule);
        }
        Ok(())
    };

    let parse_cut = |line_no: usize, c: &[&str]| -> Result<AppliedCut, PatchError> {
        let off = parse_0x_hex_canon(c[0])
            .ok_or_else(|| PatchError::Table { line: line_no, message: format!("invalid hex offset {:?}", c[0]) })?;
        let ob = parse_hex_bytes(c[1])
            .ok_or_else(|| PatchError::Table { line: line_no, message: "invalid orig hex".into() })?;
        let nb = parse_hex_bytes(c[2])
            .ok_or_else(|| PatchError::Table { line: line_no, message: "invalid new hex".into() })?;
        if !is_lower_hex_digits(c[1]) || !is_lower_hex_digits(c[2]) || ob.len() != nb.len() || ob.is_empty() || ob.len() % 4 != 0 {
            return Err(PatchError::Table {
                line: line_no,
                message: "cut orig and new must match in length (lower-case hex, multiple of 4 bytes)".into(),
            });
        }
        if c[3].trim().is_empty() {
            return Err(PatchError::Table { line: line_no, message: "no reason".into() });
        }
        Ok(AppliedCut {
            offset: off,
            orig_hex: c[1].to_string(),
            new_hex: c[2].to_string(),
            reason: c[3].to_string(),
        })
    };

    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }

    for (idx, line) in lines.iter().enumerate() {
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
            "binding" => {}
            "keep" => {
                if cols.len() != 3 {
                    return Err(PatchError::Table { line: line_no, message: "keep takes 2 columns".into() });
                }
                let bid = cols[1];
                if !is_valid_bid(bid) {
                    return Err(PatchError::Table { line: line_no, message: format!("invalid build ID {bid:?}") });
                }
                if tables.cuts.contains_key(bid) {
                    return Err(PatchError::Table { line: line_no, message: format!("keep of build {bid}, which has rows already") });
                }
                tables.cuts.entry(bid.to_string()).or_default();
                keep_builds.insert(bid.to_string());
            }
            "cut" => {
                if cols.len() != 6 {
                    return Err(PatchError::Table { line: line_no, message: "cut takes 5 columns".into() });
                }
                let bid = cols[1];
                if !is_valid_bid(bid) {
                    return Err(PatchError::Table { line: line_no, message: format!("invalid build ID {bid:?}") });
                }
                if keep_builds.contains(bid) {
                    return Err(PatchError::Table { line: line_no, message: "cut on a keep build".into() });
                }
                let e = parse_cut(line_no, &cols[2..6])?;
                let key = format!("cut:{bid}:{}", e.offset);
                if !seen_keys.insert(key) {
                    return Err(PatchError::Table { line: line_no, message: format!("cut row repeated: {bid} {:#x}", e.offset) });
                }
                tables.cuts.entry(bid.to_string()).or_default().push(e);
            }
            "obs" => {
                if cols.len() != 6 {
                    return Err(PatchError::Table { line: line_no, message: "obs takes 5 columns".into() });
                }
                let bid = cols[1];
                if !is_valid_bid(bid) {
                    return Err(PatchError::Table { line: line_no, message: format!("invalid build ID {bid:?}") });
                }
                let off = parse_0x_hex_canon(cols[2])
                    .ok_or_else(|| PatchError::Table { line: line_no, message: "invalid obs offset".into() })?;
                let key = format!("obs:{bid}:{off}");
                if !seen_keys.insert(key) {
                    return Err(PatchError::Table { line: line_no, message: format!("obs row repeated: {bid} {off:#x}") });
                }
                let oid = parse_0x_hex_canon(cols[3])
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or_else(|| PatchError::Table { line: line_no, message: "invalid obs gate number".into() })?;
                if parse_u32_hex8(cols[4]).is_none() {
                    return Err(PatchError::Table { line: line_no, message: "invalid obs original word".into() });
                }
                if cols[5].trim().is_empty() {
                    return Err(PatchError::Table { line: line_no, message: "no reason".into() });
                }
                tables.obs.entry(bid.to_string()).or_default().push(ObsEntry {
                    offset: off,
                    oid,
                    orig_word_hex: cols[4].to_string(),
                    reason: cols[5].to_string(),
                });
            }
            "rule" => {
                if cols.len() != 3 && cols.len() != 4 {
                    return Err(PatchError::Table { line: line_no, message: "rule takes 2 or 3 columns".into() });
                }
                let rname = cols[1];
                if !matches!(rname, "unity_tsb" | "ue3_task_ring" | "ue3_gmalloc") {
                    return Err(PatchError::Table { line: line_no, message: format!("unknown rule {rname:?}") });
                }
                if !seen_keys.insert(format!("rule:{rname}")) {
                    return Err(PatchError::Table { line: line_no, message: format!("rule {rname} repeated") });
                }
                if cols.len() == 4 {
                    let c_str = cols[2];
                    if c_str.is_empty() || c_str.starts_with('0') || !c_str.bytes().all(|b| b.is_ascii_digit()) {
                        return Err(PatchError::Table { line: line_no, message: format!("invalid rule count {c_str:?}") });
                    }
                    let cnt = c_str.parse::<usize>().map_err(|_| PatchError::Table {
                        line: line_no,
                        message: format!("invalid rule count {c_str:?}"),
                    })?;
                    tables.rule_counts.insert(rname.to_string(), cnt);
                }
                let reason = cols[cols.len() - 1];
                if reason.trim().is_empty() {
                    return Err(PatchError::Table { line: line_no, message: "no reason".into() });
                }
                tables.rules.insert(rname.to_string(), reason.to_string());
            }
            "capability" => {
                if cols.len() != 3 {
                    return Err(PatchError::Table { line: line_no, message: "capability takes 2 columns".into() });
                }
                let bid = cols[1];
                if !is_valid_bid(bid) {
                    return Err(PatchError::Table { line: line_no, message: format!("invalid build ID {bid:?}") });
                }
                let cap = cols[2];
                if !is_valid_cap(cap) {
                    return Err(PatchError::Table { line: line_no, message: format!("invalid capability {cap:?}") });
                }
                if !seen_keys.insert(format!("capability:{bid}:{cap}")) {
                    return Err(PatchError::Table { line: line_no, message: format!("capability repeated: {bid} {cap}") });
                }
                tables.capabilities.entry(bid.to_string()).or_default().push(cap.to_string());
            }
            "variant_cut" => {
                if cols.len() != 7 {
                    return Err(PatchError::Table { line: line_no, message: "variant_cut takes 6 columns".into() });
                }
                let var = cols[1];
                if !is_valid_ident(var) {
                    return Err(PatchError::Table { line: line_no, message: format!("invalid variant {var:?}") });
                }
                let bid = cols[2];
                if !is_valid_bid(bid) {
                    return Err(PatchError::Table { line: line_no, message: format!("invalid build ID {bid:?}") });
                }
                let e = parse_cut(line_no, &cols[3..7])?;
                if !seen_keys.insert(format!("variant_cut:{var}:{bid}:{}", e.offset)) {
                    return Err(PatchError::Table {
                        line: line_no,
                        message: format!("variant_cut repeated: {var} {bid} {:#x}", e.offset),
                    });
                }
                tables
                    .variant_cuts
                    .entry(var.to_string())
                    .or_default()
                    .entry(bid.to_string())
                    .or_default()
                    .push(e);
            }
            "variant_rows" | "variant_pin" => {
                let is_rows = cols[0] == "variant_rows";
                let want = if is_rows { 6 } else { 4 };
                if cols.len() != want {
                    return Err(PatchError::Table { line: line_no, message: format!("{} takes {} columns", cols[0], want - 1) });
                }
                let var = cols[1];
                if !is_valid_ident(var) {
                    return Err(PatchError::Table { line: line_no, message: format!("invalid variant {var:?}") });
                }
                let (bid, rel, digest, src) = if is_rows {
                    if !is_valid_bid(cols[2]) {
                        return Err(PatchError::Table { line: line_no, message: format!("invalid build ID {:?}", cols[2]) });
                    }
                    if cols[5].trim().is_empty() {
                        return Err(PatchError::Table { line: line_no, message: "no source".into() });
                    }
                    (Some(cols[2].to_string()), cols[3], cols[4], Some(cols[5].to_string()))
                } else {
                    (None, cols[2], cols[3], None)
                };
                if !is_valid_relpath(rel) {
                    return Err(PatchError::Table { line: line_no, message: format!("invalid file path {rel:?}") });
                }
                if !is_valid_sha256(digest) {
                    return Err(PatchError::Table { line: line_no, message: format!("invalid SHA-256 {digest:?}") });
                }
                if !seen_keys.insert(format!("variant_file:{var}:{rel}")) {
                    return Err(PatchError::Table { line: line_no, message: format!("variant file repeated: {var} {rel}") });
                }
                if let Some(b) = &bid
                    && !seen_keys.insert(format!("variant_rows:{var}:{b}"))
                {
                    return Err(PatchError::Table { line: line_no, message: format!("variant_rows repeated: {var} {b}") });
                }
                variant_files.entry(var.to_string()).or_default().push(VariantFileEntry {
                    line: line_no,
                    is_rows,
                    bid,
                    rel: rel.to_string(),
                    sha256: digest.to_string(),
                    source: src,
                });
            }
            "match" => {
                close_rule(&mut cur_rule, &mut cur_fn_idx, &mut tables, line_no)?;
                if cols.len() != 3 && cols.len() != 5 {
                    return Err(PatchError::Table { line: line_no, message: "match takes 2 or 4 columns".into() });
                }
                let mod_name = cols[1];
                if mod_name == "sdk" {
                    return Err(PatchError::Table { line: line_no, message: "SDK fixes belong in sdk_patches.py".into() });
                }
                let name = cols[2];
                if name.trim().is_empty() {
                    return Err(PatchError::Table { line: line_no, message: "match rule without a name".into() });
                }
                if cols.len() == 3 {
                    cur_rule = Some((
                        mod_name.to_string(),
                        MatchRule { name: name.to_string(), functions: Vec::new(), multi: true },
                    ));
                    cur_fn_idx = None;
                } else {
                    let size = cols[3]
                        .parse::<usize>()
                        .ok()
                        .filter(|&s| s > 0 && s % 4 == 0 && !cols[3].starts_with('0'))
                        .ok_or_else(|| PatchError::Table { line: line_no, message: format!("invalid function size {:?}", cols[3]) })?;
                    let fps: Vec<String> = cols[4].split(',').map(|s| s.to_string()).collect();
                    if fps.is_empty() || fps.iter().any(|fp| !is_valid_sha256(fp)) {
                        return Err(PatchError::Table { line: line_no, message: "invalid function fingerprint".into() });
                    }
                    cur_rule = Some((
                        mod_name.to_string(),
                        MatchRule {
                            name: name.to_string(),
                            functions: vec![MatchFn { size, fingerprints: fps, cuts: Vec::new() }],
                            multi: false,
                        },
                    ));
                    cur_fn_idx = Some(0);
                }
            }
            "match_function" => {
                if cols.len() != 3 {
                    return Err(PatchError::Table { line: line_no, message: "match_function takes 2 columns".into() });
                }
                let Some((_, ref mut rule)) = cur_rule else {
                    return Err(PatchError::Table {
                        line: line_no,
                        message: "match_function outside a match row of several functions".into(),
                    });
                };
                if !rule.multi {
                    return Err(PatchError::Table {
                        line: line_no,
                        message: "match_function outside a match row of several functions".into(),
                    });
                }
                let size = cols[1]
                    .parse::<usize>()
                    .ok()
                    .filter(|&s| s > 0 && s % 4 == 0 && !cols[1].starts_with('0'))
                    .ok_or_else(|| PatchError::Table { line: line_no, message: format!("invalid function size {:?}", cols[1]) })?;
                let fps: Vec<String> = cols[2].split(',').map(|s| s.to_string()).collect();
                if fps.is_empty() || fps.iter().any(|fp| !is_valid_sha256(fp)) {
                    return Err(PatchError::Table { line: line_no, message: "invalid function fingerprint".into() });
                }
                rule.functions.push(MatchFn { size, fingerprints: fps, cuts: Vec::new() });
                cur_fn_idx = Some(rule.functions.len() - 1);
            }
            "match_cut" => {
                if cols.len() != 5 {
                    return Err(PatchError::Table { line: line_no, message: "match_cut takes 4 columns".into() });
                }
                let (Some((_, rule)), Some(fidx)) = (&mut cur_rule, cur_fn_idx) else {
                    return Err(PatchError::Table { line: line_no, message: "match_cut outside a function".into() });
                };
                let c = parse_cut(line_no, &cols[1..5])?;
                let f = &mut rule.functions[fidx];
                let byte_len = c.orig_hex.len() / 2;
                if c.offset + byte_len > f.size || c.offset % 4 != 0 {
                    return Err(PatchError::Table { line: line_no, message: "invalid function-relative cut".into() });
                }
                f.cuts.push((c.offset, c.orig_hex, c.new_hex, c.reason));
            }
            k if k.starts_with("step_") => {
                let want = match k {
                    "step_site" => 4,
                    "step_label" => 3,
                    "step_word" => 4,
                    "step_adrp" => 5,
                    "step_b" | "step_bl" => 4,
                    "step_put" => 5,
                    "step_render_scale" => 2,
                    "step_limit_only" => 2,
                    "step_reloc_block" => 5,
                    "step_reloc_alias" => 4,
                    "step_reloc_site" => 6,
                    _ => return Err(PatchError::Table { line: line_no, message: format!("unknown row {k:?}") }),
                };
                if cols.len() != want {
                    return Err(PatchError::Table { line: line_no, message: format!("{k} takes {} columns", want - 1) });
                }
                let bid = cols[1];
                if !is_valid_bid(bid) {
                    return Err(PatchError::Table { line: line_no, message: format!("invalid build ID {bid:?}") });
                }
                let st = steps.entry(bid.to_string()).or_insert_with(StepBuildState::new);
                let check_site_at = |st: &mut StepBuildState, o: usize, what: u8| -> Result<(), PatchError> {
                    let prev = st.at.get(&o).copied().unwrap_or(0);
                    if (prev & 4) != 0 || (what == 4 && prev != 0) {
                        return Err(PatchError::Table {
                            line: line_no,
                            message: format!("{k} {o:#x}: a step_reloc_site row and another site or put there"),
                        });
                    }
                    st.at.insert(o, prev | what);
                    Ok(())
                };
                let use_label = |st: &mut StepBuildState, s: &str| -> Result<String, PatchError> {
                    if !is_valid_label(s) {
                        return Err(PatchError::Table { line: line_no, message: format!("invalid label {s:?}") });
                    }
                    if !st.labels.contains(s) {
                        return Err(PatchError::Table { line: line_no, message: format!("label {s} is not defined above") });
                    }
                    st.used.insert(s.to_string());
                    Ok(s.to_string())
                };

                match k {
                    "step_site" => {
                        let o = parse_0x_hex_canon(cols[2])
                            .ok_or_else(|| PatchError::Table { line: line_no, message: "invalid step_site offset".into() })?;
                        if !seen_keys.insert(format!("step_site:{bid}:{o}")) {
                            return Err(PatchError::Table { line: line_no, message: format!("step_site repeated: {bid} {o:#x}") });
                        }
                        check_site_at(st, o, 1)?;
                        let orig = cols[3];
                        if !is_lower_hex_digits(orig) || orig.len() % 8 != 0 {
                            return Err(PatchError::Table { line: line_no, message: "invalid step_site original bytes".into() });
                        }
                        st.ops.push(FrameStepOp::Site { offset: o, orig_hex: orig.to_string() });
                    }
                    "step_label" => {
                        let lbl = cols[2];
                        if !is_valid_label(lbl) {
                            return Err(PatchError::Table { line: line_no, message: format!("invalid label {lbl:?}") });
                        }
                        if !st.labels.insert(lbl.to_string()) {
                            return Err(PatchError::Table { line: line_no, message: format!("label {lbl} defined twice") });
                        }
                        st.ops.push(FrameStepOp::Label(lbl.to_string()));
                    }
                    "step_word" => {
                        let w = parse_u32_hex8(cols[2])
                            .ok_or_else(|| PatchError::Table { line: line_no, message: format!("invalid word {:?}", cols[2]) })?;
                        if cols[3].trim().is_empty() {
                            return Err(PatchError::Table { line: line_no, message: "no note".into() });
                        }
                        st.ops.push(FrameStepOp::Word(w));
                    }
                    "step_adrp" => {
                        let r_str = cols[2].strip_prefix('x').ok_or_else(|| PatchError::Table {
                            line: line_no,
                            message: format!("invalid register {:?}", cols[2]),
                        })?;
                        let reg = r_str.parse::<u32>().ok().filter(|&r| r <= 30 && (r < 10 || !r_str.starts_with('0'))).ok_or_else(|| {
                            PatchError::Table { line: line_no, message: format!("register {:?}: x0 to x30", cols[2]) }
                        })?;
                        let tgt = if cols[3] == "state" {
                            None
                        } else {
                            Some(parse_0x_hex_canon(cols[3]).ok_or_else(|| PatchError::Table {
                                line: line_no,
                                message: format!("invalid adrp target {:?}", cols[3]),
                            })?)
                        };
                        if cols[4].trim().is_empty() {
                            return Err(PatchError::Table { line: line_no, message: "no note".into() });
                        }
                        st.ops.push(FrameStepOp::Adrp { reg, target: tgt });
                    }
                    "step_b" | "step_bl" => {
                        if cols[3].trim().is_empty() {
                            return Err(PatchError::Table { line: line_no, message: "no note".into() });
                        }
                        let tgt = if cols[2].starts_with("0x") {
                            StepTarget::Offset(parse_0x_hex_canon(cols[2]).ok_or_else(|| PatchError::Table {
                                line: line_no,
                                message: format!("invalid branch target {:?}", cols[2]),
                            })?)
                        } else {
                            StepTarget::Label(use_label(st, cols[2])?)
                        };
                        if k == "step_bl" {
                            st.ops.push(FrameStepOp::Bl(tgt));
                        } else {
                            st.ops.push(FrameStepOp::B(tgt));
                        }
                    }
                    "step_put" => {
                        let o = parse_0x_hex_canon(cols[2])
                            .ok_or_else(|| PatchError::Table { line: line_no, message: "invalid step_put offset".into() })?;
                        if !seen_keys.insert(format!("step_put:{bid}:{o}")) {
                            return Err(PatchError::Table { line: line_no, message: format!("step_put repeated: {bid} {o:#x}") });
                        }
                        check_site_at(st, o, 2)?;
                        let mut items = Vec::new();
                        for x in cols[3].split(',') {
                            if let Some(lbl) = x.strip_prefix("b:") {
                                items.push(StepPutItem::BranchLabel(use_label(st, lbl)?));
                            } else if let Some(w) = parse_u32_hex8(x) {
                                items.push(StepPutItem::Word(w));
                            } else {
                                return Err(PatchError::Table { line: line_no, message: format!("invalid put word {x:?}") });
                            }
                        }
                        if cols[4].trim().is_empty() {
                            return Err(PatchError::Table { line: line_no, message: "no reason".into() });
                        }
                        st.puts += 1;
                        st.ops.push(FrameStepOp::Put {
                            offset: o,
                            items,
                            reason: cols[4].to_string(),
                        });
                    }
                    "step_render_scale" => {
                        if st.scale {
                            return Err(PatchError::Table { line: line_no, message: "step_render_scale repeated".into() });
                        }
                        st.scale = true;
                        st.ops.push(FrameStepOp::RenderScale);
                    }
                    "step_limit_only" => {
                        if st.limit_only {
                            return Err(PatchError::Table { line: line_no, message: "step_limit_only repeated".into() });
                        }
                        st.limit_only = true;
                        st.ops.push(FrameStepOp::LimitOnly);
                    }
                    "step_reloc_block" => {
                        let rel = cols[2];
                        let digest = cols[3];
                        if !is_valid_relpath(rel) {
                            return Err(PatchError::Table { line: line_no, message: format!("invalid file path {rel:?}") });
                        }
                        if !is_valid_sha256(digest) {
                            return Err(PatchError::Table { line: line_no, message: format!("invalid SHA-256 {digest:?}") });
                        }
                        if cols[4].trim().is_empty() {
                            return Err(PatchError::Table { line: line_no, message: "no source".into() });
                        }
                        if !seen_keys.insert(format!("step_reloc_block:{bid}:{rel}")) {
                            return Err(PatchError::Table { line: line_no, message: format!("step_reloc_block repeated: {bid} {rel}") });
                        }
                        let op_idx = st.ops.len();
                        st.files.push((line_no, rel.to_string(), digest.to_string(), op_idx));
                        st.ops.push(FrameStepOp::RelocBlockMissing {
                            rel: rel.to_string(),
                            line: line_no,
                        });
                    }
                    "step_reloc_alias" => {
                        let addr = parse_0x_hex_canon(cols[2])
                            .ok_or_else(|| PatchError::Table { line: line_no, message: "invalid step_reloc_alias address".into() })?;
                        let lbl = use_label(st, cols[3])?;
                        st.ops.push(FrameStepOp::RelocAlias { addr: addr as i64, label: lbl });
                    }
                    "step_reloc_site" => {
                        let o = parse_0x_hex_canon(cols[2])
                            .ok_or_else(|| PatchError::Table { line: line_no, message: "invalid step_reloc_site offset".into() })?;
                        if !seen_keys.insert(format!("step_reloc_site:{bid}:{o}")) {
                            return Err(PatchError::Table { line: line_no, message: format!("step_reloc_site repeated: {bid} {o:#x}") });
                        }
                        check_site_at(st, o, 4)?;
                        let orig_b = parse_hex_bytes(cols[3]).filter(|b| b.len() == 4 && is_lower_hex_digits(cols[3])).ok_or_else(|| {
                            PatchError::Table { line: line_no, message: format!("invalid original word {:?}", cols[3]) }
                        })?;
                        let orig_w = u32::from_le_bytes(orig_b.try_into().unwrap());
                        let new_w = parse_u32_hex8(cols[4])
                            .ok_or_else(|| PatchError::Table { line: line_no, message: format!("invalid word {:?}", cols[4]) })?;
                        if cols[5].trim().is_empty() {
                            return Err(PatchError::Table { line: line_no, message: "no reason".into() });
                        }
                        st.puts += 1;
                        st.ops.push(FrameStepOp::RelocSite {
                            offset: o,
                            orig_word: orig_w,
                            new_word: new_w,
                            reason: cols[5].to_string(),
                        });
                    }
                    _ => unreachable!(),
                }
            }
            other => {
                return Err(PatchError::Table { line: line_no, message: format!("unknown row {other:?}") });
            }
        }
    }

    if !saw_fmt {
        return Err(PatchError::Table { line: 1, message: "missing format row".into() });
    }
    close_rule(&mut cur_rule, &mut cur_fn_idx, &mut tables, lines.len())?;

    for (bid, mut st) in steps {
        if st.puts == 0 {
            return Err(PatchError::Table {
                line: lines.len(),
                message: format!("the frame step rows of build {bid} put nothing"),
            });
        }
        let unused: Vec<String> = st.labels.difference(&st.used).cloned().collect();
        if !unused.is_empty() {
            return Err(PatchError::Table {
                line: lines.len(),
                message: format!("label(s) {} of build {bid}: never used", unused.join(", ")),
            });
        }
        let has_reloc = st.ops.iter().any(|op| {
            matches!(
                op,
                FrameStepOp::RelocBlockMissing { .. } | FrameStepOp::RelocAlias { .. } | FrameStepOp::RelocSite { .. }
            )
        });
        if has_reloc && st.files.is_empty() {
            return Err(PatchError::Table {
                line: lines.len(),
                message: format!("step_reloc_alias or step_reloc_site rows of build {bid} without a step_reloc_block row"),
            });
        }
        if has_reloc
            && let Some(dir) = base_dir
            && st.files.iter().all(|(_, rel, _, _)| dir.join(rel).is_file())
        {
            let mut blocks = Vec::with_capacity(st.files.len());
            for &(ln, ref rel, ref digest, op_idx) in &st.files {
                let p = dir.join(rel);
                let data = std::fs::read(&p).map_err(|e| PatchError::Table {
                    line: ln,
                    message: format!("{rel}: {e}"),
                })?;
                let got_sha = hex::encode(Sha256::digest(&data));
                if &got_sha != digest {
                    return Err(PatchError::Table {
                        line: ln,
                        message: format!("{rel}: not the file this row pins (its SHA-256 is {got_sha})"),
                    });
                }
                let text = std::str::from_utf8(&data).map_err(|e| PatchError::Table {
                    line: ln,
                    message: format!("{rel}: not UTF-8 ({e})"),
                })?;
                let words = parse_reloc_rows(text, rel)?;
                st.ops[op_idx] = FrameStepOp::RelocBlock { words: words.clone() };
                blocks.push(words);
            }
            reloc_program_check(&st.ops, &blocks).map_err(|e| PatchError::Table {
                line: lines.len(),
                message: format!("build {bid}: {e}"),
            })?;
        }
        let reads_state = st.ops.iter().any(|op| {
            matches!(
                op,
                FrameStepOp::RenderScale
                    | FrameStepOp::LimitOnly
                    | FrameStepOp::RelocSite { .. }
                    | FrameStepOp::Adrp { target: None, .. }
            )
        });
        tables.frame_steps.insert(bid, FrameStepProgram { ops: st.ops, reads_state });
    }

    for (var, fs) in variant_files {
        if !fs.iter().any(|e| e.is_rows) {
            return Err(PatchError::Table {
                line: fs[0].line,
                message: format!("variant {var}: variant_pin without a variant_rows row"),
            });
        }
        let Some(dir) = base_dir else { continue };
        if !fs.iter().all(|e| dir.join(&e.rel).is_file()) {
            continue;
        }
        let mut got: BTreeMap<String, Vec<AppliedCut>> = BTreeMap::new();
        for e in fs {
            let data = std::fs::read(dir.join(&e.rel)).map_err(|err| PatchError::Table {
                line: e.line,
                message: format!("{}: {err}", e.rel),
            })?;
            let got_sha = hex::encode(Sha256::digest(&data));
            if got_sha != e.sha256 {
                return Err(PatchError::Table {
                    line: e.line,
                    message: format!("{}: not the file this row pins (its SHA-256 is {got_sha})", e.rel),
                });
            }
            if e.is_rows {
                let text = std::str::from_utf8(&data).map_err(|err| PatchError::Table {
                    line: e.line,
                    message: format!("{}: not UTF-8 ({err})", e.rel),
                })?;
                let cuts = parse_cut_rows(text, e.source.as_deref().unwrap_or(""), &e.rel)?;
                got.insert(e.bid.unwrap(), cuts);
            }
        }
        let vc = tables.variant_cuts.entry(var.clone()).or_default();
        for (b, rs) in got {
            if vc.contains_key(&b) {
                return Err(PatchError::Table {
                    line: lines.len(),
                    message: format!("variant {var} of build {b}: variant_cut rows and a variant_rows file (one or the other)"),
                });
            }
            vc.insert(b, rs);
        }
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

/// Why a patch is refused whose site is of a kind a later pnk-patchops added.
const UNKNOWN_SITE: &str = "this app does not know the patch's kind of site";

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
            _ => {
                diagnostics.push(PatchDiagnostic { patch_id: pid, reason: UNKNOWN_SITE.into() });
                continue;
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
        _ => return Err(UNKNOWN_SITE.into()),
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

#[cfg(test)]
mod tests {
    use super::*;

    struct MockCtx {
        pos: i64,
        words: Vec<u32>,
        render_scale: u8,
        limit_only: u8,
        used_state: bool,
    }

    impl FrameStepCtx for MockCtx {
        fn here(&self) -> i64 {
            self.pos
        }
        fn emit(&mut self, word: u32) {
            self.words.push(word);
            self.pos += 4;
        }
        fn site(&self, _offset: usize, _orig_hex: &str) -> Result<(), PatchError> {
            Ok(())
        }
        fn put(&mut self, _offset: usize, _words: &[u32], _reason: &str) -> Result<(), PatchError> {
            Ok(())
        }
        fn state(&mut self) -> Result<i64, PatchError> {
            self.used_state = true;
            Ok(0x10000)
        }
        fn set_render_scale(&mut self, val: u8) {
            self.render_scale = val;
        }
        fn set_limit_only(&mut self, val: u8) {
            self.limit_only = val;
        }
    }

    #[test]
    fn step_limit_only_parses_marks_reads_state_and_executes() {
        let bid = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let tsv = format!(
            "format\t1\n\
             step_limit_only\t{bid}\n\
             step_site\t{bid}\t0x100\t1f2003d5\n\
             step_label\t{bid}\tentry\n\
             step_word\t{bid}\t1f2003d5\tnop\n\
             step_put\t{bid}\t0x100\tb:entry\ttest limit only\n"
        );
        let tables = parse_patches_tsv_with_dir(tsv.as_bytes(), None).expect("parse step_limit_only");
        let prog = tables.frame_steps.get(bid).expect("frame step program present");
        assert!(prog.reads_state(), "step_limit_only must require the state page");
        assert!(prog.ops.contains(&FrameStepOp::LimitOnly));

        let mut ctx = MockCtx {
            pos: 0x2000,
            words: Vec::new(),
            render_scale: 0,
            limit_only: 0,
            used_state: false,
        };
        prog.execute(&mut ctx).expect("execute frame step");
        assert_eq!(ctx.limit_only, 1);
        assert_eq!(ctx.render_scale, 0);
    }

    #[test]
    fn step_limit_only_rejects_duplicate() {
        let bid = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let tsv = format!(
            "format\t1\n\
             step_limit_only\t{bid}\n\
             step_limit_only\t{bid}\n\
             step_label\t{bid}\tentry\n\
             step_word\t{bid}\t1f2003d5\tnop\n\
             step_put\t{bid}\t0x100\tb:entry\ttest\n"
        );
        let err = parse_patches_tsv_with_dir(tsv.as_bytes(), None).expect_err("duplicate must fail");
        assert!(err.to_string().contains("step_limit_only repeated"), "unexpected error: {err}");
    }
}
