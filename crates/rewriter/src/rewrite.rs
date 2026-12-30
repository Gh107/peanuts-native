// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Complete ARM64 NSO/NRO rewriter (`patch_nso.py` equivalent).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use pnk_patchops::PatchManifest;
use rayon::prelude::*;
use thiserror::Error;

use crate::asm::{
    decode_insn, enc_addi, enc_addr, enc_adrp, enc_b, enc_beq, enc_blr, enc_br, enc_brk, enc_cmpr, enc_ldp,
    enc_ldp_post, enc_ldrx, enc_ldur, enc_mrs_tpidr, enc_mrs_tpidrro, enc_stp, enc_stp_pre, enc_strx, enc_stur,
    enc_subi, pick_scratch, InsnKind, NOP,
};
use crate::eh_frame::{data_blocks, function_starts};
use crate::{jumptab, x18fn};
use crate::nso::Module;
use crate::patches::{
    apply_patch_ops, AppliedCut, FrameStepCtx, ObsEntry, PatchApplyContext, PatchDiagnostic, PatchError, PatchTables,
};
use crate::spin::{emit_spin_pc, find_all_spin_regions, spin_rebranch, SpinNodeKind, SpinRegion, SPIN_WIN};

#[derive(Debug, Error)]
pub enum RewriteError {
    #[error("patch error: {0}")]
    Patch(#[from] PatchError),
    #[error("rewrite error: {0}")]
    Internal(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewriteTarget {
    Apple,
    Android,
}

impl RewriteTarget {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Apple => "apple",
            Self::Android => "android",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RewriteOptions<'a> {
    pub module_name: &'a str,
    pub target: RewriteTarget,
    pub patch_tables: Option<&'a PatchTables>,
    pub patch_ops: Option<&'a PatchManifest>,
    pub allow_raw_cuts: bool,
    pub front_override: Option<usize>,
    /// Function-matched cuts by module name (`MATCH_CUTS`, e.g. sdk_patches.py's SDK-wide rules), tried when the build has no registered cuts.
    pub match_rules: Option<&'a BTreeMap<String, Vec<crate::nso_match::MatchRule>>>,
    /// The game profile's `game.tsv` build rows (`parse_game_tsv_builds`; patch_nso.py with DM_GAME): a build of this module listed there writes no
    /// `<name>.match.tsv`, and the table lists the module's listed builds that have cuts.
    pub profile_builds: Option<&'a [crate::patches::ProfileBuild]>,
    /// Optional patch variant name (`DM_PATCH_VARIANT`, e.g. `"43"` or `"60"`), selecting `VARIANT_CUTS` for the build.
    pub variant: Option<&'a str>,
}

impl<'a> Default for RewriteOptions<'a> {
    fn default() -> Self {
        Self {
            module_name: "main",
            target: RewriteTarget::Android,
            patch_tables: None,
            patch_ops: None,
            allow_raw_cuts: false,
            front_override: None,
            match_rules: None,
            profile_builds: None,
            variant: None,
        }
    }
}

/// Exact output files produced by `patch_nso.py`.
#[derive(Debug, Clone)]
pub struct RewriteOutput {
    pub patched_bin: Vec<u8>,
    pub fixups_tsv: String,
    pub gates_tsv: String,
    pub sites_tsv: String,
    pub cuts_tsv: String,
    pub obs_tsv: String,
    pub changed_tsv: String,
    pub orig_bin: Vec<u8>,
    pub stats: BTreeMap<String, usize>,
    pub diagnostics: Vec<PatchDiagnostic>,
    /// What the rewriter found, as `patch_nso.py` prints it; a line that starts `[RED] ` names something that is not as it should be.
    pub log: Vec<String>,
    pub patch_off: isize,
    pub key_page_off: usize,
    pub text_end: usize,
    pub build_id: String,
    /// `<name>.match.tsv`, written for a build without registered cuts when match rules were tried
    pub match_tsv: Option<String>,
}

impl RewriteOutput {
    /// Writes `<name>.patched.bin`, `<name>.fixups.tsv`, etc. with LF line endings.
    pub fn write_to_dir(&self, outdir: &std::path::Path, module_name: &str) -> std::io::Result<()> {
        std::fs::create_dir_all(outdir)?;
        let p = |ext: &str| outdir.join(format!("{module_name}.{ext}"));
        std::fs::write(p("fixups.tsv"), self.fixups_tsv.as_bytes())?;
        std::fs::write(p("gates.tsv"), self.gates_tsv.as_bytes())?;
        std::fs::write(p("sites.tsv"), self.sites_tsv.as_bytes())?;
        std::fs::write(p("cuts.tsv"), self.cuts_tsv.as_bytes())?;
        std::fs::write(p("obs.tsv"), self.obs_tsv.as_bytes())?;
        std::fs::write(p("changed.tsv"), self.changed_tsv.as_bytes())?;
        std::fs::write(p("orig.bin"), &self.orig_bin)?;
        if let Some(m) = &self.match_tsv {
            std::fs::write(p("match.tsv"), m.as_bytes())?;
        }
        // last: whoever finds a new module finds its tables too
        std::fs::write(p("patched.bin"), &self.patched_bin)?;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SiteKind {
    X18,
    TpidrR,
    TpidrW,
    TpidrroR,
    Cntpct(u32),
    Cntvct(u32),
    Ctr(u32),
    Svc(u32),
    SpAlign(u32),
}

impl SiteKind {
    fn tag(self) -> &'static str {
        match self {
            Self::X18 => "x18",
            Self::TpidrR => "tpidr_r",
            Self::TpidrW => "tpidr_w",
            Self::TpidrroR => "tpidrro_r",
            Self::Cntpct(_) => "cntpct",
            Self::Cntvct(_) => "cntvct",
            Self::Ctr(_) => "ctr",
            Self::Svc(_) => "svc",
            Self::SpAlign(_) => "sp_align",
        }
    }
}

#[inline]
fn word_at(img: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([img[off], img[off + 1], img[off + 2], img[off + 3]])
}

#[inline]
fn put_word(img: &mut [u8], off: usize, w: u32) {
    img[off..off + 4].copy_from_slice(&w.to_le_bytes());
}

struct PatchEmitter {
    target: RewriteTarget,
    key_page_off: usize,
    two: bool,
    split: usize,
    patch_off: isize,
    back_off: usize,
    patch_front: Vec<u8>,
    patch_back: Vec<u8>,
    use_back: bool,
    gates: Vec<(i64, String, u32, usize)>,
}

impl PatchEmitter {
    fn key_index(kind: &str) -> u32 {
        match kind {
            "K18" => 0,
            "KTLS" => 1,
            "KTLR" => 2,
            "KGATE" => 3,
            _ => unreachable!(),
        }
    }

    fn use_area(&mut self, a: usize) {
        self.use_back = self.two && a >= self.split;
    }

    fn patch_base(&self) -> i64 {
        if self.use_back {
            self.back_off as i64
        } else {
            self.patch_off as i64
        }
    }

    fn patch_mut(&mut self) -> &mut Vec<u8> {
        if self.use_back {
            &mut self.patch_back
        } else {
            &mut self.patch_front
        }
    }

    fn patch_len(&self) -> usize {
        if self.use_back {
            self.patch_back.len()
        } else {
            self.patch_front.len()
        }
    }

    fn here(&self) -> i64 {
        self.patch_base() + self.patch_len() as i64
    }

    fn emit(&mut self, w: u32) {
        self.patch_mut().extend_from_slice(&w.to_le_bytes());
    }

    fn patch_word_at(&mut self, idx: usize, w: u32) {
        let buf = self.patch_mut();
        buf[idx..idx + 4].copy_from_slice(&w.to_le_bytes());
    }

    fn emit_key_addr(&mut self, reg: u32, kind: &str) -> Result<(), String> {
        let h = self.here();
        let adrp = enc_adrp(reg, h, self.key_page_off as i64)?;
        self.emit(adrp);
        self.emit(enc_ldrx(reg, reg, Self::key_index(kind)));
        Ok(())
    }

    fn emit_tp(&mut self, reg: u32) {
        match self.target {
            RewriteTarget::Android => {
                self.emit(enc_mrs_tpidr(reg));
                self.emit(enc_ldrx(reg, reg, 2));
            }
            RewriteTarget::Apple => {
                self.emit(enc_mrs_tpidrro(reg));
            }
        }
    }

    fn emit_slot_addr(&mut self, base: u32, key_reg: u32, kind: &str) -> Result<(), String> {
        self.emit_key_addr(key_reg, kind)?;
        self.emit(enc_addr(base, base, key_reg));
        Ok(())
    }

    fn emit_gate_call(&mut self) -> Result<(), String> {
        self.emit_tp(30);
        self.emit_slot_addr(30, 29, "KGATE")?;
        self.emit(enc_ldrx(30, 30, 0));
        self.emit(enc_ldrx(29, 31, 0));
        Ok(())
    }

    fn emit_registered_gate(&mut self, kind: &str, arg: u32, off: usize) -> Result<(), String> {
        self.emit(enc_stp_pre(29, 30, 31, -16));
        self.emit_gate_call()?;
        self.emit(enc_blr(30));
        let ret = self.here();
        self.emit(enc_ldp_post(29, 30, 31, 16));
        self.gates.push((ret, kind.to_string(), arg, off));
        Ok(())
    }
}

fn acquire_lock_sites(img: &[u8], ranges: &[(usize, usize)]) -> Vec<usize> {
    let mut out = Vec::new();
    for &(s, e) in ranges {
        if e < s + 16 {
            continue;
        }
        let mut o = s;
        while o + 16 <= e {
            let w = word_at(img, o);
            if (w & 0xBFFF_FC00) == 0x885F_7C00 {
                let c1 = word_at(img, o + 4);
                let st = word_at(img, o + 8);
                let c2 = word_at(img, o + 12);
                let rt = w & 31;
                let rn = (w >> 5) & 31;
                let rs = (st >> 16) & 31;
                let rk = st & 31;
                let cbnz = |x: u32, r: u32, back: u32| -> bool {
                    (x & 0x7F00_001F) == (0x3500_0000 | r) && ((x >> 5) & 0x7_FFFF) == (0x8_0000 - back)
                };
                let fenced = o + 20 <= e && matches!(word_at(img, o + 16), 0xD503_3BBF | 0xD503_39BF);
                if cbnz(c1, rt, 1)
                    && cbnz(c2, rs, 3)
                    && (st & 0xBFE0_FC00) == 0x8800_7C00
                    && ((st >> 5) & 31) == rn
                    && rk != 31
                    && rs != rn
                    && rs != rk
                    && !fenced
                {
                    out.push(o);
                }
            }
            o += 4;
        }
    }
    out
}

fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// The Unity version string of a module that carries Unity 2018 (`unity_2018_version`).
pub(crate) fn unity_2018_version(img: &[u8]) -> Option<String> {
    find_bytes(img, b"UnityGfxDeviceWorker")?;
    // Search first `20xx.y.z[abfp]w` match and verify it starts with `2018.`
    for i in 0..img.len().saturating_sub(10) {
        if img[i] == b'2'
            && img[i + 1] == b'0'
            && img[i + 2].is_ascii_digit()
            && img[i + 3].is_ascii_digit()
            && img[i + 4] == b'.'
        {
            let mut p = i + 5;
            if p >= img.len() || !img[p].is_ascii_digit() {
                continue;
            }
            while p < img.len() && img[p].is_ascii_digit() {
                p += 1;
            }
            if p >= img.len() || img[p] != b'.' {
                continue;
            }
            p += 1;
            if p >= img.len() || !img[p].is_ascii_digit() {
                continue;
            }
            while p < img.len() && img[p].is_ascii_digit() {
                p += 1;
            }
            if p + 1 < img.len() && matches!(img[p], b'a' | b'b' | b'f' | b'p') && img[p + 1].is_ascii_digit() {
                p += 1;
                while p < img.len() && img[p].is_ascii_digit() {
                    p += 1;
                }
                return (&img[i..i + 5] == b"2018.").then(|| String::from_utf8_lossy(&img[i..p]).into_owned());
            }
        }
    }
    None
}

/// What a `[RED]` line says for a Unity 2018 module whose rule changed `changed` loads and found `ordered` already ldar
/// (`unity_tsb_red`), the profile naming the rule (`named`) and the count its row asks for (`want`); None when nothing is wrong.
fn unity_tsb_red(changed: usize, ordered: usize, named: bool, want: Option<usize>) -> Option<String> {
    match want {
        _ if !named => None,
        Some(want) if changed < want => Some(format!("the profile asks for {want} loads changed, {changed} changed: {} short", want - changed)),
        None if changed == 0 && ordered == 0 => Some("no ThreadedStreamBuffer handshake load has the shape it knows: none changed".into()),
        _ => None,
    }
}

/// How far after a found handshake load the last check of its function may store (`patch_nso.py` `UNITY_TSB_TAIL`).
const UNITY_TSB_TAIL: usize = 0x400;

/// The five words after an stlr are the check that reads its flag through an address kept on the stack:
/// cmp wN, #1; b.eq; ldr xM, [sp, #slot]; ldr (or ldar) wT, [xM]; cbz wT.
fn unity_tsb_tail(w: [u32; 5]) -> bool {
    let xm = w[2] & 31;
    (w[0] & 0xFFFF_FC1F) == 0x7100_041F
        && (w[1] & 0xFF00_001F) == 0x5400_0000
        && (w[2] & 0xFFC0_03E0) == 0xF940_03E0
        && xm != 31
        && is_load(w[3], xm)
        && (w[4] & 0xFF00_001F) == (0x3400_0000 | (w[3] & 31))
}

/// ldr wT, [xM] (no offset) or ldar wT, [xM].
fn is_load(w: u32, xm: u32) -> bool {
    matches!(w & 0xFFFF_FFE0 ^ xm << 5, 0xB940_0000 | LDAR_W)
}
const LDAR_W: u32 = 0x88DF_FC00;

/// (the handshake's plain loads, those that are ldar already) (`unity_tsb_sites`).
pub(crate) fn unity_tsb_sites(img: &[u8], ranges: &[(usize, usize)]) -> (Vec<usize>, Vec<usize>) {
    let pairs = |f1: u32| -> Option<u32> {
        match f1 {
            0x118 => Some(0x80),
            0x80 => Some(0x118),
            0xD8 => Some(0x40),
            0x40 => Some(0xD8),
            _ => None,
        }
    };
    // (the stlr, the load, the base register and the field stored)
    let mut hits: Vec<(usize, usize, (u32, u32))> = Vec::new();
    let mut tails = Vec::new();
    for &(s, e) in ranges {
        let mut o = s;
        while o + 4 <= e {
            let w = word_at(img, o);
            let rn = (w >> 5) & 31;
            if (w & 0xFFFF_FC00) == 0x889F_FC00 && rn != 31 {
                let mut at = None;
                let mut p = o;
                while p > s && o - p < 12 {
                    p -= 4;
                    let q = word_at(img, p);
                    if (q & 0xFFC0_0000) == 0x9100_0000 && (q & 31) == rn {
                        at = Some(p);
                        break;
                    }
                    if decode_insn(q, p as u64).writes.contains(rn) {
                        break;
                    }
                }
                if let Some(at_off) = at {
                    let q = word_at(img, at_off);
                    let base = (q >> 5) & 31;
                    let f1 = (q >> 10) & 0xFFF;
                    if let Some(f2) = pairs(f1)
                        && base != rn
                        && base != 31
                        && !(at_off + 4..o).step_by(4).any(|p2| decode_insn(word_at(img, p2), p2 as u64).writes.contains(base))
                    {
                        let mut xm: Option<u32> = None;
                        let limit = (o + 68).min(e);
                        let mut a = o + 4;
                        if o + 24 <= e && unity_tsb_tail([4, 8, 12, 16, 20].map(|k| word_at(img, o + k))) {
                            tails.push((o, o + 16, (base, f1)));
                        }
                        while a + 4 <= limit {
                            let q2 = word_at(img, a);
                            if let Some(xm_r) = xm
                                && is_load(q2, xm_r)
                            {
                                hits.push((o, a, (base, f1)));
                                break;
                            }
                            if xm.is_none()
                                && (q2 & 0xFFC0_0000) == 0x9100_0000
                                && ((q2 >> 5) & 31) == base
                                && ((q2 >> 10) & 0xFFF) == f2
                                && (q2 & 31) != base
                                && (q2 & 31) != 31
                            {
                                xm = Some(q2 & 31);
                                a += 4;
                                continue;
                            }
                            let dec = decode_insn(q2, a as u64);
                            let cond = matches!(dec.kind, InsnKind::BranchCond | InsnKind::BranchCbz | InsnKind::BranchTbz);
                            let flow = !dec.is_valid() || (dec.is_control_flow() && !cond);
                            if flow
                                || dec.writes.contains(base)
                                || xm.is_some_and(|x| dec.reads.contains(x) || dec.writes.contains(x))
                            {
                                break;
                            }
                            a += 4;
                        }
                    }
                }
            }
            o += 4;
        }
    }
    if !hits.is_empty() {
        let inside: BTreeSet<usize> = hits.iter().flat_map(|&(o, l, _)| (o + 4..=l).step_by(4)).collect();
        let mut targets = BTreeSet::new();
        for &(s, e) in ranges {
            let mut o = s;
            while o + 4 <= e {
                let dec = decode_insn(word_at(img, o), o as u64);
                if dec.is_direct_branch() {
                    let t = dec.target(o as i64) as usize;
                    if inside.contains(&t) {
                        targets.insert(t);
                    }
                }
                o += 4;
            }
        }
        hits.retain(|&(o, l, _)| !(o + 4..=l).step_by(4).any(|a| targets.contains(&a)));
        // The slot does not say which field it holds: only after a load found above for the same field of the same buffer
        tails.retain(|&(o, _, field)| hits.iter().any(|h| h.2 == field && o > h.0 && o - h.0 <= UNITY_TSB_TAIL));
        hits.append(&mut tails);
    }
    let mut out: Vec<usize> = hits.into_iter().map(|(_, l, _)| l).collect();
    out.sort_unstable();
    out.dedup();
    out.into_iter().partition(|&l| word_at(img, l) & 0xFFFF_FC00 != LDAR_W)
}

fn trinity_completer_sites(img: &[u8], ranges: &[(usize, usize)]) -> Vec<usize> {
    let mut out = Vec::new();
    for &(s, e) in ranges {
        let mut o = s;
        while o + 12 <= e {
            if word_at(img, o) == 0x88DF_FD28 && word_at(img, o + 4) == 0x7100_091F && o >= s + 40 {
                let f = o - 40;
                let w = |i: usize| word_at(img, f + 4 * i);
                if w(0) == 0xA9BE_7BFD
                    && w(1) == 0xA901_4FF4
                    && w(2) == 0x9100_03FD
                    && (w(3) & 0xFFC0_03FF) == 0xF940_0008
                    && w(4) == 0x5280_0029
                    && (w(5) & 0xFFC0_03FF) == 0x3900_0109
                    && (w(6) & 0xFFC0_03FF) == 0x3940_0109
                    && ((w(6) >> 10) & 0xFFF) == (((w(5) >> 10) & 0xFFF) + 1)
                    && (w(7) & 0xFF00_001F) == 0x3400_0009
                    && (w(8) & 0xFFC0_03FF) == 0xF940_0114
                    && (w(9) & 0xFFC0_03FF) == 0x9100_0289
                    && (w(12) & 0xFF00_001F) == 0x5400_0001
                {
                    out.push(f);
                }
            }
            o += 4;
        }
    }
    out
}

type ScanChunkResult = (Vec<(usize, SiteKind)>, Vec<(usize, usize)>);

/// `dis(word, a)` with details: the instruction at a (None when Capstone cannot decode it), and its word.
fn cs_ins(img: &[u8], a: usize) -> Result<(Option<jumptab::Ins>, u32), RewriteError> {
    let w = word_at(img, a);
    Ok((jumptab::with_dis(|d| d.one(w, a)), w))
}

/// The word at a with x18 / w18 replaced by s when its text names them (`if has18(x): w = subst(x, S)`).
fn cs_subst_if18(img: &[u8], a: usize, s: u32) -> Result<u32, RewriteError> {
    let (ins, w) = cs_ins(img, a)?;
    match ins {
        Some(i) if jumptab::has18(&i) => jumptab::with_dis(|d| jumptab::subst(d, &i, w, s)).map_err(RewriteError::Internal),
        _ => Ok(w),
    }
}

/// Formats a signed value the way Python's `f"{v:#x}"` does (`-0x2000000`, not two's complement).
fn py_hex(v: i64) -> String {
    if v < 0 { format!("-{:#x}", v.unsigned_abs()) } else { format!("{v:#x}") }
}

/// Whether a patch area of `len` bytes fits in the `front` bytes before the base, 16 KB of which stay free. A text that ends within 64 KB of
/// a branch's reach leaves no room at all at first (`front` 0).
pub(crate) fn fits_before_base(len: usize, front: usize) -> bool {
    len + 0x4000 <= front
}

/// The text between its data blocks.
pub(crate) fn code_ranges(data_blocks: &[(usize, usize)], text_end: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut prev = 0usize;
    for &(s, e) in data_blocks {
        if s > prev {
            out.push((prev, s));
        }
        prev = prev.max(e);
    }
    if prev < text_end {
        out.push((prev, text_end));
    }
    out
}

/// Rewrites an NSO/NRO module identically to `patch_nso.py`.
pub fn rewrite_module(module: &Module, opts: &RewriteOptions<'_>) -> Result<RewriteOutput, RewriteError> {
    let bss = module.bss;
    let near_patch_off = (((module.image.len() + bss + 0x3FFF) & !0x3FFF) + 0x4000 + 0xFFFF) & !0xFFFF;
    let far = near_patch_off > 0x700_0000;
    let big_text = far && module.text_end() + 0x200_0000 > 0x800_0000 - 0x10000;
    let two = big_text && module.text_end() > 0x800_0000 - 0x10000;
    let front: usize = if two {
        opts.front_override.unwrap_or(0x100_0000)
    } else if big_text {
        opts.front_override.unwrap_or((0x800_0000 - 0x10000 - module.text_end()) & !0xFFFF)
    } else {
        0x200_0000
    };
    let split = if two { 0x800_0000 - front - 0x10_0000 } else { 0 };

    let mut img = module.image.clone();
    let text_end = module.text_end();
    let ro_off = module.segments[1].0;
    let data_off = module.segments[2].0;
    let orig_text = img[..text_end].to_vec();
    if !far {
        img.resize(img.len() + bss, 0);
    }

    let (file_image_len, key_page_off, mut image_size, mut patch_off, back_off) = if far {
        let fil = (img.len() + 0x3FFF) & !0x3FFF;
        let kpo = (img.len() + bss + 0x3FFF) & !0x3FFF;
        let isz = kpo + 0x4000;
        let bo = if two { (kpo + 0x8000 + 0xFFFF) & !0xFFFF } else { 0 };
        (fil, kpo, isz, -(front as isize), bo)
    } else {
        let kpo = (img.len() + 0x3FFF) & !0x3FFF;
        img.resize(img.len() + 0x4000, 0);
        let po = (img.len() + 0xFFFF) & !0xFFFF;
        (0, kpo, 0, po as isize, 0)
    };

    let build_id = module.build_id_hex16();
    let frame_step = if opts.module_name == "main" {
        opts.patch_tables.and_then(|t| t.frame_steps.get(&build_id))
    } else {
        None
    };
    let fs_clock = frame_step.is_some_and(|p| p.reads_state());
    if !far && fs_clock && key_page_off + 0x8000 > patch_off as usize {
        patch_off = ((key_page_off + 0x8000 + 0xFFFF) & !0xFFFF) as isize;
    }

    let mut cuts: Vec<AppliedCut> = Vec::new();
    let mut obs_list: Vec<ObsEntry> = Vec::new();
    let mut diagnostics: Vec<PatchDiagnostic> = Vec::new();
    let name = opts.module_name;
    let mut log: Vec<String> = Vec::new();
    // a rule of the rewriter the profile names (its `rule` rows), and the count its row asks for
    let named = |rule: &str| opts.patch_tables.is_some_and(|t| t.rules.contains_key(rule));
    let want = |rule: &str| opts.patch_tables.and_then(|t| t.rule_counts.get(rule)).copied();

    if let Some(tables) = opts.patch_tables {
        if let Some(c) = tables.cuts.get(&build_id) {
            cuts.extend(c.iter().cloned());
        }
        if let Some(o) = tables.obs.get(&build_id) {
            obs_list.extend(o.iter().cloned());
        }
    }

    let variant_cuts = opts.variant.filter(|v| !v.is_empty()).map(|var| {
        (var, opts.patch_tables.and_then(|t| t.variant_cuts.get(var)).and_then(|m| m.get(&build_id)))
    });
    if let Some((var, None)) = variant_cuts {
        log.push(format!("{name}: no {var} variant cuts for build {build_id}: rewritten without them"));
    }
    if let Some((var, Some(vc))) = variant_cuts {
        let have: BTreeSet<usize> = cuts.iter().map(|c| c.offset).collect();
        let overlap: Vec<usize> = vc.iter().map(|c| c.offset).filter(|o| have.contains(o)).collect();
        if !overlap.is_empty() {
            return Err(PatchError::Invalid(format!(
                "variant {var} cuts overlap the build's own CUTS at {overlap:?}"
            ))
            .into());
        }
        cuts.extend(vc.iter().cloned());
        log.push(format!("{name}: variant {var}: {} cuts added", vc.len()));
    }

    // Function-matched cuts for a build without registered ones (patch_nso.py "if BUILD_ID not in PATCHES['CUTS']"): the rules of this module name
    let mut match_tsv: Option<String> = None;
    let registered = opts.patch_tables.map(|t| t.cuts.contains_key(&build_id)).unwrap_or(false);
    if !registered {
        let mut patch_outcomes = Vec::new();
        if let Some(rs) = opts.patch_tables.and_then(|t| t.match_cuts.get(opts.module_name)) {
            let got = crate::nso_match::resolve(&img, text_end, rs, &mut patch_outcomes).map_err(RewriteError::Internal)?;
            cuts.extend(got);
            log.extend(patch_outcomes.iter().map(|o| crate::nso_match::outcome_line(o, true)));
        }
        let mut sdk_outcomes = Vec::new();
        let builtin_sdk = if opts.match_rules.is_none() && opts.module_name == "sdk" {
            Some(crate::nso_match::builtin_sdk_match_rules())
        } else {
            None
        };
        let sdk_rules = opts.match_rules.or(builtin_sdk.as_ref());
        if let Some(rs) = sdk_rules.and_then(|m| m.get(opts.module_name)) {
            let got = crate::nso_match::resolve(&img, text_end, rs, &mut sdk_outcomes).map_err(RewriteError::Internal)?;
            cuts.extend(got);
            log.extend(sdk_outcomes.iter().map(|o| crate::nso_match::outcome_line(o, false)));
        }
        // the profile's build rows: this module's builds the game was brought up on (own), and those of them with cuts (known), in row order
        let mut own = BTreeSet::new();
        let mut known: Vec<(String, String, usize)> = Vec::new();
        for row in opts.profile_builds.unwrap_or(&[]) {
            if let Some(bid) = row.modules.get(opts.module_name) {
                own.insert(bid.clone());
                let n = opts.patch_tables.and_then(|t| t.cuts.get(bid)).map(|c| c.len()).unwrap_or(0);
                if *bid != build_id && n > 0 {
                    known.push((bid.clone(), row.display.clone(), n));
                }
            }
        }
        if !own.contains(&build_id) && (!known.is_empty() || !patch_outcomes.is_empty() || !sdk_outcomes.is_empty()) {
            let mut t = format!(
                "# {} {build_id}: not a registered build. registered: build ID, display version, cuts; patch (the game profile's) or sdk (SDK-wide): name, cut offsets or -, implementation or why not\n",
                opts.module_name
            );
            for (bid, disp, n) in &known {
                t.push_str(&format!("registered\t{bid}\t{disp}\t{n}\n"));
            }
            for (kind, outcomes) in [("patch", &patch_outcomes), ("sdk", &sdk_outcomes)] {
                for (name, offs, why) in outcomes {
                    let o = match offs {
                        Some(v) if !v.is_empty() => v.iter().map(|x| format!("{x:#x}")).collect::<Vec<_>>().join(","),
                        _ => "-".to_string(),
                    };
                    t.push_str(&format!("{kind}\t{name}\t{o}\t{why}\n"));
                }
            }
            match_tsv = Some(t);
        }
    }

    for cut in &cuts {
        let ob = hex::decode(&cut.orig_hex).map_err(|e| RewriteError::Internal(e.to_string()))?;
        let nb = hex::decode(&cut.new_hex).map_err(|e| RewriteError::Internal(e.to_string()))?;
        if cut.offset + ob.len() > img.len() || img[cut.offset..cut.offset + ob.len()] != ob[..] {
            return Err(PatchError::ExpectMismatch {
                offset: cut.offset,
                found: hex::encode(&img[cut.offset..cut.offset + ob.len().min(img.len() - cut.offset)]),
                expected: cut.orig_hex.clone(),
            }
            .into());
        }
        img[cut.offset..cut.offset + nb.len()].copy_from_slice(&nb);
    }

    if let Some(manifest) = opts.patch_ops {
        let ctx = PatchApplyContext {
            text_end,
            ro_off,
            data_off,
            module_name: opts.module_name,
            build_id_hex16: &build_id,
            allow_raw_cuts: opts.allow_raw_cuts,
        };
        let (applied, diags) = apply_patch_ops(&mut img, &ctx, manifest);
        cuts.extend(applied);
        diagnostics.extend(diags);
    }

    // ---- Unreal console variables in main (ue_cvar.rs) ----
    let (ue_cvars, ue_cvar_why) = if opts.module_name == "main" {
        crate::ue_cvar::find_all(&img, text_end, ro_off, data_off)
    } else {
        (Vec::new(), Vec::new())
    };
    if !ue_cvars.is_empty() {
        let list: Vec<String> = ue_cvars.iter().map(|(n, o)| format!("{n} at {o:#x}")).collect();
        log.push(format!("{name}: Unreal console variables (ue_cvar.py): {}", list.join(", ")));
    }
    log.extend(ue_cvar_why.iter().filter_map(|w| w.strip_prefix("[RED] ")).map(|w| format!("[RED] {name}: Unreal console variable {w}: the host cannot write it")));

    // ---- Target frame rate in main (fps_target.rs) ----
    let (fps_target, fps_target_why) = if opts.module_name == "main" {
        crate::fps_target::find(&img, text_end, ro_off, data_off)
    } else {
        (None, String::new())
    };
    if fps_target.is_some() {
        log.push(format!("{name}: {fps_target_why} (fps_target.py)"));
    } else if let Some(w) = fps_target_why.strip_prefix("[RED] ") {
        log.push(format!("[RED] {name}: {w}: the host cannot write it"));
    }

    // ---- Unreal's FMallocBinned3 (any module: ue_malloc.rs) ----
    let (ue_malloc, ue_malloc_why) = crate::ue_malloc::find(&img, text_end, ro_off, data_off);
    let ue_tls = ue_malloc.as_ref().and_then(|m| crate::ue_malloc::tls_pair(&img, text_end, &m.calls));
    let ue_self = ue_malloc
        .as_ref()
        .map(|m| crate::ue_malloc::self_stores(&img, text_end, &m.calls))
        .unwrap_or((0, 0));
    if let Some(ref um) = ue_malloc {
        let new_hex = hex::encode(NOP.to_le_bytes());
        for &call_off in &um.calls {
            let orig_hex = hex::encode(&img[call_off..call_off + 4]);
            cuts.push(AppliedCut {
                offset: call_off,
                orig_hex,
                new_hex: new_hex.clone(),
                reason: format!("{ue_malloc_why}: the constructor call at {call_off:#x} → nop, gate OBS_UE_MALLOC on it (ue_malloc.py)"),
            });
            put_word(&mut img, call_off, NOP);
        }
        log.push(format!("{name}: {ue_malloc_why}"));
    } else if let Some(w) = ue_malloc_why.strip_prefix("[RED] ") {
        log.push(format!("[RED] {name}: {w}: Unreal's own allocator runs"));
    }

    // ---- Unreal Engine 3's GMalloc setup (main: ue3_gmalloc.rs finds it by its own code, without a build ID) ----
    let mut ue3_gmalloc = None;
    if opts.module_name == "main" {
        let found = crate::ue3_gmalloc::sites(&img, text_end, ro_off, data_off);
        if let ([s], None) = (&found[..], &ue_malloc) {
            let (at, to, object, vtable) = (s.cut, s.release, s.object, s.vtable);
            cuts.push(AppliedCut {
                offset: at,
                orig_hex: hex::encode(&img[at..at + 4]),
                new_hex: hex::encode(s.word.to_le_bytes()),
                reason: format!("UE3 GMalloc setup (rule ue3_gmalloc): the inlined allocator constructor at {at:#x} → b {to:#x} (the guard's release); object {object:#x}, vtable {vtable:#x}"),
            });
            put_word(&mut img, at, s.word);
            log.push(format!("{name}: UE3 GMalloc setup (rule ue3_gmalloc): {at:#x} → b {to:#x}, the host allocator in the object at {object:#x} (vtable {vtable:#x})"));
            ue3_gmalloc = Some(*s);
        }
        let red = if !found.is_empty() && ue_malloc.is_some() {
            Some("a GMalloc setup beside an FMallocBinned3: none cut".to_string())
        } else {
            crate::ue3_gmalloc::red(usize::from(ue3_gmalloc.is_some()), found.len(), named("ue3_gmalloc"), want("ue3_gmalloc"))
        };
        log.extend(red.map(|r| format!("[RED] {name}: rule ue3_gmalloc: {r}: Unreal's own allocator runs")));
    }

    // ---- Unreal's engine address region (main: ue_region.rs finds the store of its size right before nninitStartup reserves it, without a build ID) ----
    let (ue_region, ue_region_why) =
        if opts.module_name == "main" { crate::ue_region::find(&img, text_end, ro_off, data_off) } else { (None, String::new()) };
    if ue_region.is_some() {
        log.push(format!("{name}: {ue_region_why}"));
    } else if let Some(w) = ue_region_why.strip_prefix("[RED] ") {
        log.push(format!("[RED] {name}: {w}: the engine asks for its whole default region"));
    }

    // ---- Linear scan setup ----
    let starts = function_starts(&img, text_end);
    let data_blocks_list = data_blocks(&img, text_end, module.is_nro);
    let code_ranges = code_ranges(&data_blocks_list, text_end);

    let mut stats: BTreeMap<String, usize> = BTreeMap::new();
    let mut bump = |k: &str| {
        *stats.entry(k.to_string()).or_insert(0) += 1;
    };

    // ---- acquire_lock_sites ----
    for o in acquire_lock_sites(&img, &code_ranges) {
        let w = word_at(&img, o);
        put_word(&mut img, o, w | 0x8000);
        bump("acquire_lock");
    }

    // ---- unity_tsb_sites ----
    if let Some(version) = unity_2018_version(&img) {
        let (plain, ordered) = unity_tsb_sites(&img, &code_ranges);
        for &o in &plain {
            let w = word_at(&img, o);
            put_word(&mut img, o, LDAR_W | (w & 0x3FF));
            bump("unity_tsb");
        }
        log.push(match unity_tsb_red(plain.len(), ordered.len(), named("unity_tsb"), want("unity_tsb")) {
            Some(r) => format!("[RED] {name}: Unity {version}: rule unity_tsb: {r}"),
            None => format!(
                "{name}: Unity {version} ThreadedStreamBuffer: {} plain loads after a store-release → ldar (rule unity_tsb), {} ldar already",
                plain.len(),
                ordered.len()
            ),
        });
    }

    // ---- the task ring of Unreal Engine 3 (any module where both halves are proven: ue3_ring.rs) ----
    let ring = crate::ue3_ring::sites(&img, &code_ranges);
    for &(o, w) in ring.iter().flat_map(|s| &s.words) {
        put_word(&mut img, o, w);
    }
    for _ in &ring {
        bump("ue3_task_ring");
    }
    if let Some(r) = crate::ue3_ring::red(ring.len(), named("ue3_task_ring"), want("ue3_task_ring")) {
        log.push(format!("[RED] {name}: rule ue3_task_ring: {r}"));
    } else if !ring.is_empty() {
        let list: Vec<String> = ring.iter().map(|s| format!("{} at {:#x}", s.kind, s.at)).collect();
        log.push(format!("{name}: task ring (rule ue3_task_ring): {}: dmb ishst / dmb ishld in the place of a reload", list.join(", ")));
    }

    // ---- trinity_completer_sites ----
    let trinity = trinity_completer_sites(&img, &code_ranges);
    if trinity.len() == 1 {
        let f = trinity[0];
        let w12 = word_at(&img, f + 12);
        let w16 = word_at(&img, f + 16);
        let w20 = word_at(&img, f + 20);
        put_word(&mut img, f + 8, w12);
        put_word(&mut img, f + 12, w16);
        put_word(&mut img, f + 16, w20);
        put_word(&mut img, f + 20, 0xD503_3BBF);
        bump("trinity_completer");
    } else if trinity.len() > 1 {
        let list: Vec<String> = trinity.iter().map(|o| format!("{o:#x}")).collect();
        log.push(format!(
            "[RED] {name}: {} functions have the shape of Trinity's rendezvous completer, so none gets its barrier: {}",
            trinity.len(),
            list.join(", ")
        ));
    }

    // ---- Parallel x18 + site + spin candidate scan (rayon over 1 MB pieces) ----
    let mut chunks = Vec::new();
    for &(s, e) in &code_ranges {
        let mut lo = s;
        while lo < e {
            let hi = (lo + 0x10_0000).min(e);
            chunks.push((lo, hi));
            lo = hi;
        }
    }

    let chunk_results: Vec<ScanChunkResult> = chunks
        .par_iter()
        .map(|&(lo, hi)| {
            let mut kl = Vec::new();
            let mut spin = Vec::new();
            let mut o = lo;
            while o + 4 <= hi {
                let w = word_at(&img, o);
                let t = w >> 24;
                if matches!(t, 0x16 | 0x17 | 0x54 | 0x34 | 0x35 | 0xB4 | 0xB5 | 0x36 | 0x37 | 0xB6 | 0xB7) {
                    // scan_piece's displacement from the word's bits: only a backward one (the sign bit set) can be a candidate; a branch to
                    // itself or forward counts as +4, and b.cond with bit 4 set (bc.cond) is no candidate
                    let d: i64 = if t == 0x16 || t == 0x17 {
                        ((w & 0x3FF_FFFF) as i64 - (1 << 26)) * 4
                    } else if t & 0x7E == 0x36 {
                        if w & 0x4_0000 != 0 { (((w >> 5) & 0x3FFF) as i64 - (1 << 14)) * 4 } else { 4 }
                    } else if t == 0x54 {
                        if w & 0x80_0000 != 0 && w & 0x10 == 0 { (((w >> 5) & 0x7_FFFF) as i64 - (1 << 19)) * 4 } else { 4 }
                    } else if w & 0x80_0000 != 0 {
                        (((w >> 5) & 0x7_FFFF) as i64 - (1 << 19)) * 4
                    } else {
                        4
                    };
                    if -(SPIN_WIN as i64) <= d && d <= 0 {
                        spin.push(((o as i64 + d) as usize, o));
                    }
                }
                if (w & 0xFFE0_001F) == 0xD400_0001 {
                    kl.push((o, SiteKind::Svc((w >> 5) & 0xFFFF)));
                } else if (w & 0xFFFF_FFE0) == 0xD53B_D040 {
                    kl.push((o, SiteKind::TpidrR));
                } else if (w & 0xFFFF_FFE0) == 0xD51B_D040 {
                    kl.push((o, SiteKind::TpidrW));
                } else if (w & 0xFFFF_FFE0) == 0xD53B_D060 {
                    kl.push((o, SiteKind::TpidrroR));
                } else if (w & 0xFFFF_FFE0) == 0xD53B_E020 {
                    kl.push((o, SiteKind::Cntpct(w & 31)));
                } else if (w & 0xFFFF_FFE0) == 0xD53B_E040 {
                    kl.push((o, SiteKind::Cntvct(w & 31)));
                } else if (w & 0xFFFF_FFE0) == 0xD53B_0020 {
                    kl.push((o, SiteKind::Ctr(w & 31)));
                } else if (w & 0xFFE0_FFFF) == 0xCB20_63FF && ((w >> 16) & 31) != 18 {
                    kl.push((o, SiteKind::SpAlign((w >> 16) & 31)));
                } else if jumptab::x18_candidate(w) && jumptab::with_dis(|d| d.has18_word(w, o)) {
                    // x18_words: Capstone's text of the word names x18 / w18 (has18)
                    kl.push((o, SiteKind::X18));
                }
                o += 4;
            }
            (kl, spin)
        })
        .collect();

    let mut kinds: BTreeMap<usize, SiteKind> = BTreeMap::new();
    let mut spin_cand: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (kl, sp) in chunk_results {
        for (o, k) in kl {
            kinds.insert(o, k);
        }
        for (t, o) in sp {
            spin_cand.entry(t).or_default().push(o);
        }
    }

    // ---- Function boundaries & parallel per-function analysis ----
    let func_of = |a: usize| -> (usize, usize) {
        let i = starts.partition_point(|&s| s <= a) as isize - 1;
        if i >= 0 {
            let idx = i as usize;
            (starts[idx], if idx + 1 < starts.len() { starts[idx + 1] } else { text_end })
        } else if !starts.is_empty() {
            let db_end = data_blocks_list.iter().filter(|&&(_, e)| e <= a).map(|&(_, e)| e).max().unwrap_or(0);
            (db_end, starts[0])
        } else {
            (a, a + 4)
        }
    };

    let mut funcs: Vec<(usize, usize)> = kinds
        .iter()
        .filter(|&(_, k)| *k == SiteKind::X18)
        .map(|(&a, _)| func_of(a))
        .collect();
    funcs.sort_unstable();
    funcs.dedup();
    let sites18: Vec<usize> = kinds.iter().filter(|&(_, k)| *k == SiteKind::X18).map(|(&a, _)| a).collect();
    // nso_code.fde_ranges as a dict: the jump_scheduled_offsets bounds
    let fde_map: BTreeMap<usize, usize> = crate::eh_frame::fde_ranges(&img).into_iter().collect();
    let ro_seg = (module.segments[1].0, module.segments[1].1);
    let merged = x18fn::analyse_all(&img, &funcs, &sites18, ro_seg, &fde_map, &func_of, &code_ranges)
        .map_err(RewriteError::Internal)?;
    let windows: Vec<Vec<usize>> = merged.windows;
    let retries: Vec<x18fn::TwoParts> = merged.retries;
    // [start, end) of each window, a split one's two parts apart
    let mut win_spans: Vec<(usize, usize)> = windows
        .iter()
        .chain(merged.splits.iter().flat_map(|(head, tail)| [head, tail]))
        .map(|w| (w[0], *w.last().unwrap() + 4))
        .collect();
    let jumps: Vec<(usize, (usize, usize))> = merged.jumps;
    let tabjumps: Vec<(usize, Vec<usize>)> = merged.tabjumps;
    let tailcalls: BTreeSet<usize> = merged.tailcalls;
    let mut done: BTreeSet<usize> = BTreeSet::new();
    for w in &windows {
        done.extend(w.iter().copied());
    }
    for (rb, _, _, _) in &retries {
        done.extend(rb.iter().copied());
    }
    for (_, tail) in &merged.splits {
        done.extend(tail.iter().copied());
    }
    let jump_map: HashMap<usize, (usize, usize)> = jumps.iter().cloned().collect();
    let tabjump_map: HashMap<usize, Vec<usize>> = tabjumps.iter().cloned().collect();

    let mut emitter = PatchEmitter {
        target: opts.target,
        key_page_off,
        two,
        split,
        patch_off,
        back_off,
        patch_front: Vec::new(),
        patch_back: Vec::new(),
        use_back: false,
        gates: Vec::new(),
    };

    // ---- Emit windows ----
    for wseg in &windows {
        emitter.use_area(wseg[0]);
        let mut used_mask = 0u64;
        for &a in wseg {
            used_mask |= cs_ins(&img, a)?.0.map(|i| jumptab::regs_in(&i)).unwrap_or(0);
        }
        let sc = jumptab::pick(used_mask, 2).ok_or_else(|| RewriteError::Internal("no scratch regs for window".into()))?;
        let (s_reg, t_reg) = (sc[0], sc[1]);
        let lo = wseg[0];
        let hi = *wseg.last().unwrap() + 4;
        let start = emitter.here();

        emitter.emit(enc_stp(s_reg, t_reg, 31, -16));
        emitter.emit_tp(t_reg);
        emitter.emit_slot_addr(t_reg, s_reg, "K18").map_err(RewriteError::Internal)?;
        emitter.emit(enc_ldrx(s_reg, t_reg, 0));

        let copy0 = emitter.here();
        let n = wseg.len();
        let exits = copy0 + (4 * n as i64) + 16;
        let mut ex_targets: Vec<usize> = Vec::new();
        let mut words = Vec::with_capacity(n);

        for (k, &x_addr) in wseg.iter().enumerate() {
            let orig_w = word_at(&img, x_addr);
            let dec = decode_insn(orig_w, x_addr as u64);
            let mut w = cs_subst_if18(&img, x_addr, s_reg)?;
            if dec.is_direct_branch() {
                let tgt = dec.target(x_addr as i64) as usize;
                let newt = if lo <= tgt && tgt < hi {
                    copy0 + (tgt - lo) as i64
                } else {
                    ex_targets.push(tgt);
                    exits + 16 * ((ex_targets.len() - 1) as i64)
                };
                let pc = copy0 + 4 * (k as i64);
                let off = (newt - pc) >> 2;
                w = match dec.kind {
                    InsnKind::BranchUncond => enc_b(pc, newt).map_err(RewriteError::Internal)?,
                    InsnKind::BranchTbz => (w & 0xFFF8_001F) | (((off as u32) & 0x3FFF) << 5),
                    _ => (w & 0xFF00_001F) | (((off as u32) & 0x7_FFFF) << 5),
                };
            } else if dec.kind == InsnKind::Adrp {
                let rd = orig_w & 31;
                let new_rd = if rd == 18 { s_reg } else { rd };
                w = enc_adrp(new_rd, copy0 + 4 * (k as i64), dec.pc_rel_target_off).map_err(RewriteError::Internal)?;
            }
            words.push(w);
        }
        for w in words {
            emitter.emit(w);
        }
        for t in std::iter::once(hi).chain(ex_targets) {
            emitter.emit(enc_strx(s_reg, t_reg, 0));
            emitter.emit(enc_ldp(s_reg, t_reg, 31, -16));
            let b_w = enc_b(emitter.here(), t as i64).map_err(RewriteError::Internal)?;
            emitter.emit(b_w);
            emitter.emit(NOP);
        }
        let b_entry = enc_b(lo as i64, start).map_err(RewriteError::Internal)?;
        put_word(&mut img, lo, b_entry);
        bump("window");
    }

    // ---- Emit retries ----
    for (rb, ft, tail, wft) in &retries {
        emitter.use_area(rb[0]);
        let mut used_mask = 0u64;
        for &a in rb.iter().chain(tail.iter()) {
            used_mask |= cs_ins(&img, a)?.0.map(|i| jumptab::regs_in(&i)).unwrap_or(0);
        }
        let sc = jumptab::pick(used_mask, 2).ok_or_else(|| RewriteError::Internal("no scratch regs for retry".into()))?;
        let (s_reg, t_reg) = (sc[0], sc[1]);
        let start = emitter.here();

        emitter.emit(enc_stp(s_reg, t_reg, 31, -16));
        emitter.emit_tp(t_reg);
        emitter.emit_slot_addr(t_reg, s_reg, "K18").map_err(RewriteError::Internal)?;
        emitter.emit(enc_ldrx(s_reg, t_reg, 0));

        let mut pos: HashMap<usize, i64> = HashMap::new();
        let mut at = emitter.here();
        for (seg, seg_ft) in [(rb, *ft), (tail, Some(*wft))] {
            for &a in seg {
                pos.insert(a, at);
                at += 4;
            }
            if seg_ft.is_some() {
                at += 16;
            }
        }
        let exits = at;
        let mut ex_targets: Vec<usize> = Vec::new();
        for (seg, seg_ft) in [(rb, *ft), (tail, Some(*wft))] {
            for &a in seg {
                let orig_w = word_at(&img, a);
                let dec = decode_insn(orig_w, a as u64);
                let mut w = cs_subst_if18(&img, a, s_reg)?;
                let pc = emitter.here();
                if dec.kind == InsnKind::BranchUncond {
                    let to = pos.get(&(dec.target(a as i64) as usize));
                    let to = to.ok_or_else(|| RewriteError::Internal(format!("branch leaves split window {a:x}")))?;
                    w = enc_b(pc, *to).map_err(RewriteError::Internal)?;
                } else if matches!(dec.kind, InsnKind::BranchCond | InsnKind::BranchCbz | InsnKind::BranchTbz) {
                    let tgt = dec.target(a as i64) as usize;
                    let newt = if let Some(&p) = pos.get(&tgt) {
                        p
                    } else {
                        if let Some(ei) = ex_targets.iter().position(|&x| x == tgt) {
                            exits + 16 * (ei as i64)
                        } else {
                            ex_targets.push(tgt);
                            exits + 16 * ((ex_targets.len() - 1) as i64)
                        }
                    };
                    let off = (newt - pc) >> 2;
                    w = if dec.kind == InsnKind::BranchTbz {
                        (w & 0xFFF8_001F) | (((off as u32) & 0x3FFF) << 5)
                    } else {
                        (w & 0xFF00_001F) | (((off as u32) & 0x7_FFFF) << 5)
                    };
                } else if dec.kind == InsnKind::Adrp {
                    let rd = orig_w & 31;
                    let new_rd = if rd == 18 { s_reg } else { rd };
                    w = enc_adrp(new_rd, pc, dec.pc_rel_target_off).map_err(RewriteError::Internal)?;
                }
                emitter.emit(w);
            }
            let Some(seg_ft) = seg_ft else { continue };
            emitter.emit(enc_strx(s_reg, t_reg, 0));
            emitter.emit(enc_ldp(s_reg, t_reg, 31, -16));
            let b_ft = enc_b(emitter.here(), seg_ft as i64).map_err(RewriteError::Internal)?;
            emitter.emit(b_ft);
            emitter.emit(NOP);
        }
        for t in ex_targets {
            emitter.emit(enc_strx(s_reg, t_reg, 0));
            emitter.emit(enc_ldp(s_reg, t_reg, 31, -16));
            let b_t = enc_b(emitter.here(), t as i64).map_err(RewriteError::Internal)?;
            emitter.emit(b_t);
            emitter.emit(NOP);
        }
        let b_entry = enc_b(rb[0] as i64, start).map_err(RewriteError::Internal)?;
        put_word(&mut img, rb[0], b_entry);
        bump("retry_window");
    }

    // ---- Emit exclusive loops with a stack store inside (spill_loop.rs) ----
    for (lo, hi) in crate::spill_loop::sites(&img, &code_ranges) {
        let seg: Vec<usize> = (lo..hi).step_by(4).collect();
        if seg.iter().any(|a| kinds.contains_key(a) || done.contains(a)) {
            continue; // x18 in it: the window's copy above
        }
        let mut used_mask = 0u64;
        for &a in &seg {
            used_mask |= cs_ins(&img, a)?.0.map(|i| jumptab::regs_in(&i)).unwrap_or(0);
        }
        let sc = jumptab::pick(used_mask, 1).ok_or_else(|| RewriteError::Internal("no scratch reg for spill loop".into()))?;
        let words: Vec<u32> = seg.iter().map(|&a| word_at(&img, a)).collect();
        emitter.use_area(lo);
        let start = emitter.here();
        for w in crate::spill_loop::copy(&words, sc[0], start, hi as i64).map_err(RewriteError::Internal)? {
            emitter.emit(w);
        }
        let b_entry = enc_b(lo as i64, start).map_err(RewriteError::Internal)?;
        put_word(&mut img, lo, b_entry);
        bump("spill_loop");
        done.extend(seg.iter().copied()); // from here on as a window: its words run from the copy
        win_spans.push((lo, hi));
    }

    // ---- Emit sites in sorted address order ----
    for (&a, &kind) in &kinds {
        if done.contains(&a) {
            continue;
        }
        if let SiteKind::Ctr(arg) = kind {
            put_word(&mut img, a, 0xD2A0_0080 | arg);
            bump("ctr");
            continue;
        }
        emitter.use_area(a);
        let w = word_at(&img, a);
        let dec = decode_insn(w, a as u64);
        let st: i64 = match kind {
            SiteKind::X18 => {
                let ci = cs_ins(&img, a)?.0.ok_or_else(|| RewriteError::Internal(format!("{a:x}: x18 site Capstone cannot decode")))?;
                let rin = jumptab::regs_in(&ci);
                let m = ci.mnemonic.as_str();
                if matches!(m, "ret" | "b" | "bl") || (m == "ldr" && !ci.op_str.contains('[')) {
                    return Err(RewriteError::Internal(format!("{a:x} {} {}", ci.mnemonic, ci.op_str)));
                }
                match dec.kind {
                InsnKind::BranchReg if tailcalls.contains(&a) => {
                    let s = emitter.here();
                    emitter.emit_tp(16);
                    emitter.emit_slot_addr(16, 17, "K18").map_err(RewriteError::Internal)?;
                    emitter.emit(enc_ldrx(16, 16, 0));
                    emitter.emit(enc_br(16));
                    bump("br_call");
                    s
                }
                InsnKind::BranchReg => {
                    let s = emitter.here();
                    if let Some(targets) = tabjump_map.get(&a) {
                        emitter.emit(enc_stur(16, 31, -16));
                        emitter.emit(enc_stur(17, 31, -24));
                        emitter.emit_tp(16);
                        emitter.emit_slot_addr(16, 17, "K18").map_err(RewriteError::Internal)?;
                        emitter.emit(enc_ldrx(16, 16, 0));
                        let mut uniq: Vec<usize> = targets.clone();
                        uniq.sort_unstable();
                        uniq.dedup();
                        let pads = emitter.here() + 4 * (4 * (uniq.len() as i64) + 1);
                        for (k, &t) in uniq.iter().enumerate() {
                            let h1 = emitter.here();
                            emitter.emit(enc_adrp(17, h1, t as i64).map_err(RewriteError::Internal)?);
                            emitter.emit(enc_addi(17, 17, (t & 0xFFF) as u32, 0));
                            emitter.emit(enc_cmpr(16, 17));
                            let h2 = emitter.here();
                            emitter.emit(enc_beq(h2, pads + 12 * (k as i64)).map_err(RewriteError::Internal)?);
                        }
                        emitter.emit(enc_brk(0x18));
                        for t in uniq {
                            emitter.emit(enc_ldur(16, 31, -16));
                            emitter.emit(enc_ldur(17, 31, -24));
                            let b_t = enc_b(emitter.here(), t as i64).map_err(RewriteError::Internal)?;
                            emitter.emit(b_t);
                        }
                    } else {
                        let (base, count) = jump_map[&a];
                        emitter.emit(enc_stur(16, 31, -16));
                        emitter.emit(enc_stur(17, 31, -24));
                        emitter.emit_tp(16);
                        emitter.emit_slot_addr(16, 17, "K18").map_err(RewriteError::Internal)?;
                        emitter.emit(enc_ldrx(16, 16, 0));
                        emitter.emit(enc_ldur(17, 31, -24));
                        let padbase = s + 4 * 24;
                        let delta = padbase - base as i64;
                        let abs_dl = delta.unsigned_abs() as u32;
                        let mut hi = abs_dl >> 12;
                        let lo = abs_dl & 0xFFF;
                        while hi > 0 {
                            let h = hi.min(0xFFF);
                            let op = if delta >= 0 { enc_addi(16, 16, h, 1) } else { enc_subi(16, 16, h, 1) };
                            emitter.emit(op);
                            hi -= h;
                        }
                        if lo > 0 {
                            let op = if delta >= 0 { enc_addi(16, 16, lo, 0) } else { enc_subi(16, 16, lo, 0) };
                            emitter.emit(op);
                        }
                        emitter.emit(enc_br(16));
                        while emitter.here() < padbase {
                            emitter.emit(NOP);
                        }
                        let tails = padbase + 4 * (count as i64);
                        for i in 0..count {
                            let b_tail = enc_b(emitter.here(), tails + 8 * (i as i64)).map_err(RewriteError::Internal)?;
                            emitter.emit(b_tail);
                        }
                        for i in 0..count {
                            emitter.emit(0xF85F_0000 | (31 << 5) | 16); // ldur x16, [sp, #-16]
                            let b_tgt = enc_b(emitter.here(), (base + 4 * i) as i64).map_err(RewriteError::Internal)?;
                            emitter.emit(b_tgt);
                        }
                    }
                    bump("br");
                    s
                }
                InsnKind::BranchCbz | InsnKind::BranchTbz => {
                    let sc = jumptab::pick(rin, 2).unwrap();
                    let (s_reg, t_reg) = (sc[0], sc[1]);
                    let tgt = dec.target(a as i64);
                    let start = emitter.here();
                    emitter.emit(enc_stp(s_reg, t_reg, 31, -16));
                    emitter.emit_tp(t_reg);
                    emitter.emit_slot_addr(t_reg, s_reg, "K18").map_err(RewriteError::Internal)?;
                    emitter.emit(enc_ldrx(s_reg, t_reg, 0));
                    let taken = emitter.here() + 12;
                    let off = (taken - emitter.here()) >> 2;
                    let nw = if dec.kind == InsnKind::BranchCbz {
                        (w & 0xFF00_0000) | (((off as u32) & 0x7_FFFF) << 5) | s_reg
                    } else {
                        (w & 0xFFF8_0000) | (((off as u32) & 0x3FFF) << 5) | s_reg
                    };
                    emitter.emit(nw);
                    emitter.emit(enc_ldp(s_reg, t_reg, 31, -16));
                    let b_ft = enc_b(emitter.here(), (a + 4) as i64).map_err(RewriteError::Internal)?;
                    emitter.emit(b_ft);
                    emitter.emit(enc_ldp(s_reg, t_reg, 31, -16));
                    let b_tk = enc_b(emitter.here(), tgt).map_err(RewriteError::Internal)?;
                    emitter.emit(b_tk);
                    bump("cond");
                    start
                }
                InsnKind::Adr | InsnKind::Adrp => {
                    let tgt = dec.pc_rel_target_off;
                    let sc = pick_scratch(0, 2).unwrap();
                    let (s_reg, t_reg) = (sc[0], sc[1]);
                    let start = emitter.here();
                    emitter.emit(enc_stp(s_reg, t_reg, 31, -16));
                    emitter.emit_tp(t_reg);
                    emitter.emit_slot_addr(t_reg, s_reg, "K18").map_err(RewriteError::Internal)?;
                    let pc = emitter.here();
                    emitter.emit(enc_adrp(s_reg, pc, tgt).map_err(RewriteError::Internal)?);
                    if dec.kind == InsnKind::Adr {
                        emitter.emit(enc_addi(s_reg, s_reg, (tgt & 0xFFF) as u32, 0));
                    }
                    emitter.emit(enc_strx(s_reg, t_reg, 0));
                    emitter.emit(enc_ldp(s_reg, t_reg, 31, -16));
                    let b_ft = enc_b(emitter.here(), (a + 4) as i64).map_err(RewriteError::Internal)?;
                    emitter.emit(b_ft);
                    bump("pcrel");
                    start
                }
                InsnKind::BranchLinkReg => {
                    let start = emitter.here();
                    emitter.emit_tp(16);
                    emitter.emit_slot_addr(16, 17, "K18").map_err(RewriteError::Internal)?;
                    emitter.emit(enc_ldrx(16, 16, 0));
                    let ret = (a + 4) as i64;
                    let pc = emitter.here();
                    emitter.emit(enc_adrp(30, pc, ret).map_err(RewriteError::Internal)?);
                    emitter.emit(enc_addi(30, 30, (ret & 0xFFF) as u32, 0));
                    emitter.emit(enc_br(16));
                    bump("blr");
                    start
                }
                _ if jumptab::starts_sp(&ci.op_str) => {
                    let sc = jumptab::pick(rin, 2).unwrap();
                    let (s_reg, t_reg) = (sc[0], sc[1]);
                    let start = emitter.here();
                    emitter.emit(enc_stp(s_reg, t_reg, 31, -16));
                    emitter.emit_tp(t_reg);
                    emitter.emit_slot_addr(t_reg, s_reg, "K18").map_err(RewriteError::Internal)?;
                    emitter.emit(enc_ldrx(s_reg, t_reg, 0));
                    emitter.emit(enc_addi(t_reg, 31, 0, 0));
                    emitter.emit(jumptab::with_dis(|d| jumptab::subst(d, &ci, w, s_reg)).map_err(RewriteError::Internal)?);
                    emitter.emit(enc_ldp(s_reg, t_reg, t_reg, -16));
                    let b_ft = enc_b(emitter.here(), (a + 4) as i64).map_err(RewriteError::Internal)?;
                    emitter.emit(b_ft);
                    bump("sp");
                    start
                }
                _ => {
                    let sc = jumptab::pick(rin, 2).unwrap();
                    let (s_reg, t_reg) = (sc[0], sc[1]);
                    let dlt = jumptab::sp_delta(&ci).map_err(RewriteError::Internal)?;
                    if dlt != 0 && dlt < -96 {
                        return Err(RewriteError::Internal(format!("sp delta {dlt} at {a:x}")));
                    }
                    let save = if dlt == 0 { -16 } else { -112 };
                    let start = emitter.here();
                    emitter.emit(enc_stp(s_reg, t_reg, 31, save));
                    emitter.emit_tp(t_reg);
                    emitter.emit_slot_addr(t_reg, s_reg, "K18").map_err(RewriteError::Internal)?;
                    emitter.emit(enc_ldrx(s_reg, t_reg, 0));
                    emitter.emit(jumptab::with_dis(|d| jumptab::subst(d, &ci, w, s_reg)).map_err(RewriteError::Internal)?);
                    emitter.emit(enc_strx(s_reg, t_reg, 0));
                    emitter.emit(enc_ldp(s_reg, t_reg, 31, save - dlt as i32));
                    let b_ft = enc_b(emitter.here(), (a + 4) as i64).map_err(RewriteError::Internal)?;
                    emitter.emit(b_ft);
                    bump("plain");
                    start
                }
            }
            }
            SiteKind::TpidrR | SiteKind::TpidrroR => {
                let slot = if kind == SiteKind::TpidrR { "KTLS" } else { "KTLR" };
                let n = w & 31;
                let start = emitter.here();
                if n == 18 {
                    emitter.emit(enc_stp(16, 17, 31, -16));
                    emitter.emit(enc_stur(15, 31, -24));
                    emitter.emit_tp(17);
                    emitter.emit_slot_addr(17, 15, slot).map_err(RewriteError::Internal)?;
                    emitter.emit(enc_ldrx(16, 17, 0));
                    emitter.emit_tp(17);
                    emitter.emit_slot_addr(17, 15, "K18").map_err(RewriteError::Internal)?;
                    emitter.emit(enc_strx(16, 17, 0));
                    emitter.emit(enc_ldur(15, 31, -24));
                    emitter.emit(enc_ldp(16, 17, 31, -16));
                } else {
                    let tmp = if n != 16 { 16 } else { 17 };
                    emitter.emit(enc_stur(tmp, 31, -16));
                    emitter.emit_tp(n);
                    emitter.emit_slot_addr(n, tmp, slot).map_err(RewriteError::Internal)?;
                    emitter.emit(enc_ldrx(n, n, 0));
                    emitter.emit(enc_ldur(tmp, 31, -16));
                }
                let b_ft = enc_b(emitter.here(), (a + 4) as i64).map_err(RewriteError::Internal)?;
                emitter.emit(b_ft);
                bump(kind.tag());
                start
            }
            SiteKind::TpidrW => {
                let n = w & 31;
                let start = emitter.here();
                if n == 18 {
                    emitter.emit(enc_stp(16, 17, 31, -16));
                    emitter.emit(enc_stur(15, 31, -24));
                    emitter.emit_tp(17);
                    emitter.emit_slot_addr(17, 15, "K18").map_err(RewriteError::Internal)?;
                    emitter.emit(enc_ldrx(16, 17, 0));
                    emitter.emit_tp(17);
                    emitter.emit_slot_addr(17, 15, "KTLS").map_err(RewriteError::Internal)?;
                    emitter.emit(enc_strx(16, 17, 0));
                    emitter.emit(enc_ldur(15, 31, -24));
                    emitter.emit(enc_ldp(16, 17, 31, -16));
                } else {
                    let t_reg = pick_scratch(1u32 << n, 1).unwrap()[0];
                    let tmp = [16u32, 17].into_iter().find(|&x| x != n && x != t_reg).unwrap();
                    emitter.emit(0xF81F_0000 | (31 << 5) | t_reg);
                    emitter.emit(enc_stur(tmp, 31, -24));
                    emitter.emit_tp(t_reg);
                    emitter.emit_slot_addr(t_reg, tmp, "KTLS").map_err(RewriteError::Internal)?;
                    emitter.emit(enc_strx(n, t_reg, 0));
                    emitter.emit(enc_ldur(tmp, 31, -24));
                    emitter.emit(0xF85F_0000 | (31 << 5) | t_reg);
                }
                let b_ft = enc_b(emitter.here(), (a + 4) as i64).map_err(RewriteError::Internal)?;
                emitter.emit(b_ft);
                bump("tpidr_w");
                start
            }
            SiteKind::Svc(arg) | SiteKind::Cntpct(arg) | SiteKind::Cntvct(arg) => {
                let start = emitter.here();
                emitter.emit_registered_gate(kind.tag(), arg, a).map_err(RewriteError::Internal)?;
                let b_ft = enc_b(emitter.here(), (a + 4) as i64).map_err(RewriteError::Internal)?;
                emitter.emit(b_ft);
                bump(kind.tag());
                start
            }
            SiteKind::SpAlign(n) => {
                let start = emitter.here();
                emitter.emit(enc_addi(n, n, 15, 0));
                emitter.emit(0x927C_EC00 | (n << 5) | n);
                emitter.emit(w);
                let b_ft = enc_b(emitter.here(), (a + 4) as i64).map_err(RewriteError::Internal)?;
                emitter.emit(b_ft);
                bump("sp_align");
                start
            }
            SiteKind::Ctr(_) => unreachable!(),
        };
        let b_entry = enc_b(a as i64, st).map_err(RewriteError::Internal)?;
        put_word(&mut img, a, b_entry);
    }

    // ---- Observation gates: the registered ones, then those the SDK's own symbols name (region_gates, stdalloc_gates), FMallocBinned3, and ue_region ----
    {
        let in_window = |o: usize| win_spans.iter().any(|&(lo, hi)| lo <= o && o < hi);
        if let Some(ob) = obs_list.iter().find(|ob| ob.offset >= text_end || kinds.contains_key(&ob.offset) || in_window(ob.offset)) {
            return Err(RewriteError::Internal(format!("observation gate conflicts with a rewrite site {:#x}", ob.offset)));
        }
        let (extra, why_not) = crate::sdkgates::sdk_gates(&img, text_end, &|o| kinds.contains_key(&o) || in_window(o));
        log.extend(why_not.iter().map(|w| format!("{name}: {w}")));
        obs_list.extend(extra);
        if let Some(ref um) = ue_malloc {
            for &call_off in &um.calls {
                if kinds.contains_key(&call_off) || in_window(call_off) {
                    return Err(RewriteError::Internal(format!(
                        "FMallocBinned3 gate conflicts with a rewrite site {call_off:#x}"
                    )));
                }
                obs_list.push(ObsEntry {
                    offset: call_off,
                    oid: crate::ue_malloc::OBS_UE_MALLOC,
                    orig_word_hex: format!("{NOP:08x}"),
                    reason: "FMallocBinned3 constructor call (cut): the object in x0; the host puts its allocator's vtable in (hle_uemalloc.c)"
                        .to_string(),
                });
            }
        }
        // Unreal's engine region: the gate on the store of its size, which the callback changes in that register and x1, the size the call asks for
        if let Some((off, reg, x1_mov)) = ue_region {
            if kinds.contains_key(&off) || in_window(off) {
                return Err(RewriteError::Internal(format!("engine region gate conflicts with a rewrite site {off:#x}")));
            }
            obs_list.push(ObsEntry {
                offset: off,
                oid: crate::ue_region::OBS_UE_REGION | reg << 8,
                orig_word_hex: format!("{:08x}", word_at(&img, off)),
                reason: format!(
                    "Unreal's engine region: its size in x{reg}, stored before nninitStartup reserves it; the host gives what the alias region has room for (hle_svc.c)"
                ),
            });
            if let Some(x1) = x1_mov {
                if kinds.contains_key(&x1) || in_window(x1) {
                    return Err(RewriteError::Internal(format!("engine region size conflicts with a rewrite site {x1:#x}")));
                }
                put_word(&mut img, x1, 0xAA00_03E1 | reg << 16);
            }
        }
    }
    for ob in &obs_list {
        let w = word_at(&img, ob.offset);
        // site_obs: only an instruction that can be relocated takes a gate
        if let Some(ci) = jumptab::with_dis(|d| d.one(w, ob.offset)) {
            let m = ci.mnemonic.as_str();
            if matches!(m, "adr" | "adrp" | "b" | "bl" | "br" | "blr" | "ret" | "cbz" | "cbnz" | "tbz" | "tbnz")
                || m.starts_with("b.")
                || (m.starts_with("ldr") && !ci.op_str.contains('['))
                || jumptab::has18(&ci)
            {
                return Err(RewriteError::Internal(format!(
                    "observation gate original instruction cannot be relocated {:#x} {} {}",
                    ob.offset, ci.mnemonic, ci.op_str
                )));
            }
        }
        let hex_w = format!("{w:08x}");
        if hex_w != ob.orig_word_hex {
            return Err(PatchError::ExpectMismatch {
                offset: ob.offset,
                found: hex_w,
                expected: ob.orig_word_hex.clone(),
            }
            .into());
        }
        emitter.use_area(ob.offset);
        let start = emitter.here();
        emitter.emit(enc_stp_pre(29, 30, 31, -16));
        emitter.emit_gate_call().map_err(RewriteError::Internal)?;
        emitter.emit(enc_blr(30));
        let ret = emitter.here();
        emitter.emit(enc_ldp_post(29, 30, 31, 16));
        emitter.emit(w);
        let b_ft = enc_b(emitter.here(), (ob.offset + 4) as i64).map_err(RewriteError::Internal)?;
        emitter.emit(b_ft);
        emitter.gates.push((ret, "obs".into(), ob.oid, ob.offset));
        let b_entry = enc_b(ob.offset as i64, start).map_err(RewriteError::Internal)?;
        put_word(&mut img, ob.offset, b_entry);
        bump("obs");
    }

    // ---- Frame step in whole vsyncs (FRAME_STEP / step_* rows) ----
    let mut fs_state_off = 0usize;
    let mut render_scale = 0u8;
    let mut limit_only = 0u8;
    let mut use_fs_state = false;
    if fs_clock {
        fs_state_off = key_page_off + 0x4000;
        if far {
            image_size = fs_state_off + 0x4000;
        }
        if fs_state_off % 0x1000 != 0
            || (!far && fs_state_off + 0x48 > patch_off as usize)
            || (fs_state_off < img.len() && img[fs_state_off..].iter().any(|&b| b != 0))
        {
            return Err(RewriteError::Internal("frame step state page".into()));
        }
    }
    if let Some(prog) = frame_step {
        emitter.use_area(0);
        let put_kind = if fs_clock { "frame_step" } else { "stub" };
        struct Ctx<'a> {
            img: &'a mut Vec<u8>,
            emitter: &'a mut PatchEmitter,
            cuts: &'a mut Vec<AppliedCut>,
            kinds: &'a BTreeMap<usize, SiteKind>,
            win_spans: &'a [(usize, usize)],
            stats: &'a mut BTreeMap<String, usize>,
            put_kind: &'static str,
            fs_state_off: Option<i64>,
            used_state: bool,
            render_scale: u8,
            limit_only: u8,
        }
        impl<'a> FrameStepCtx for Ctx<'a> {
            fn here(&self) -> i64 {
                self.emitter.here()
            }
            fn emit(&mut self, word: u32) {
                self.emitter.emit(word);
            }
            fn site(&self, offset: usize, orig_hex: &str) -> Result<(), PatchError> {
                let ob = hex::decode(orig_hex).map_err(|e| PatchError::Invalid(e.to_string()))?;
                if offset + ob.len() > self.img.len() || self.img[offset..offset + ob.len()] != ob[..] {
                    return Err(PatchError::ExpectMismatch {
                        offset,
                        found: hex::encode(&self.img[offset..offset + ob.len().min(self.img.len() - offset)]),
                        expected: orig_hex.to_string(),
                    });
                }
                for o in (offset..offset + ob.len()).step_by(4) {
                    let in_win = self.win_spans.iter().any(|&(lo, hi)| lo <= o && o < hi);
                    if self.kinds.contains_key(&o) || in_win {
                        return Err(PatchError::Invalid(format!("frame step site is a rewrite site {o:#x}")));
                    }
                }
                Ok(())
            }
            fn put(&mut self, offset: usize, words: &[u32], reason: &str) -> Result<(), PatchError> {
                let end = offset + 4 * words.len();
                let old = self.img[offset..end].to_vec();
                for (i, &w) in words.iter().enumerate() {
                    put_word(self.img, offset + 4 * i, w);
                }
                let new_b = self.img[offset..end].to_vec();
                self.cuts.push(AppliedCut {
                    offset,
                    orig_hex: hex::encode(&old),
                    new_hex: hex::encode(&new_b),
                    reason: reason.to_string(),
                });
                *self.stats.entry(self.put_kind.to_string()).or_insert(0) += 1;
                Ok(())
            }
            fn state(&mut self) -> Result<i64, PatchError> {
                let Some(s) = self.fs_state_off else {
                    return Err(PatchError::Invalid("frame step stub unexpectedly requested state page".into()));
                };
                self.used_state = true;
                Ok(s)
            }
            fn set_render_scale(&mut self, val: u8) {
                self.render_scale = val;
            }
            fn set_limit_only(&mut self, val: u8) {
                self.limit_only = val;
            }
        }
        let mut ctx = Ctx {
            img: &mut img,
            emitter: &mut emitter,
            cuts: &mut cuts,
            kinds: &kinds,
            win_spans: &win_spans,
            stats: &mut stats,
            put_kind,
            fs_state_off: if fs_clock { Some(fs_state_off as i64) } else { None },
            used_state: false,
            render_scale: 0,
            limit_only: 0,
        };
        prog.execute(&mut ctx)?;
        render_scale = ctx.render_scale;
        limit_only = ctx.limit_only;
        use_fs_state = ctx.used_state || render_scale != 0 || limit_only != 0;
        if fs_clock != use_fs_state {
            return Err(RewriteError::Internal("frame step reads_state".into()));
        }
    }
    let mut bump = |k: &str| {
        *stats.entry(k.to_string()).or_insert(0) += 1;
    };

    // ---- Parallel Spin Wait Search & Emission ----
    let mut spin_touched: BTreeSet<usize> = kinds.keys().copied().collect();
    spin_touched.extend(done.iter().copied());
    for ob in &obs_list {
        spin_touched.insert(ob.offset);
    }
    for cut in &cuts {
        let n_bytes = cut.orig_hex.len() / 2;
        for o in (cut.offset..cut.offset + n_bytes).step_by(4) {
            spin_touched.insert(o);
        }
    }

    let spin_regions: Vec<SpinRegion> = find_all_spin_regions(&img, &data_blocks_list, &spin_touched, &spin_cand);
    let mut spin_sites: Vec<(usize, Vec<usize>, usize)> = Vec::with_capacity(spin_regions.len());

    for g in &spin_regions {
        let t_head = g.head;
        let bes: Vec<usize> = g.valid_back_edges.iter().copied().collect();
        let n_insns: usize = g.r_addrs.iter().map(|a| g.nodes[a].insns.len()).sum();
        spin_sites.push((t_head, bes, n_insns));

        emitter.use_area(t_head);
        let mut cpy: HashMap<usize, i64> = HashMap::new();
        // (patch_byte_offset, branch_kind_and_word, target_info)
        enum FixTarget {
            Addr(usize),
            BranchInReg(usize, u32, Option<usize>), // orig_addr, orig_word, explicit_cpy_target
            BranchToOrig(usize, u32, usize),
        }
        let mut fixes: Vec<(usize, FixTarget)> = Vec::new();
        let mut tramp: HashMap<usize, i64> = HashMap::new();

        for (i, &a) in g.r_addrs.iter().enumerate() {
            let n = &g.nodes[&a];
            cpy.insert(a, emitter.here());
            let (orig_addr, orig_w) = n.insns[0];
            match n.kind {
                SpinNodeKind::Rmw => {
                    for &(_, yw) in &n.insns[..3] {
                        emitter.emit(yw);
                    }
                    let idx = emitter.patch_len();
                    fixes.push((idx, FixTarget::BranchInReg(n.insns[3].0, n.insns[3].1, Some(a))));
                    emitter.emit(0);
                }
                SpinNodeKind::Acq | SpinNodeKind::Rel => {
                    cpy.insert(a, emitter.here() + 4 * (n.pre as i64));
                    for &(_, yw) in &n.insns {
                        emitter.emit(yw);
                    }
                }
                SpinNodeKind::Tst => {
                    for &(_, yw) in &n.insns[..2] {
                        emitter.emit(yw);
                    }
                    let idx = emitter.patch_len();
                    fixes.push((idx, FixTarget::BranchToOrig(n.insns[2].0, n.insns[2].1, a)));
                    emitter.emit(0);
                }
                SpinNodeKind::Pc => {
                    let mut out_w = Vec::new();
                    emit_spin_pc(orig_w, emitter.here(), orig_addr as u64, &mut out_w)
                        .map_err(RewriteError::Internal)?;
                    for ww in out_w {
                        emitter.emit(ww);
                    }
                }
                SpinNodeKind::Br => {
                    let idx = emitter.patch_len();
                    fixes.push((idx, FixTarget::BranchInReg(orig_addr, orig_w, None)));
                    emitter.emit(0);
                }
                SpinNodeKind::Ok | SpinNodeKind::Stc => {
                    emitter.emit(orig_w);
                }
            }
            let is_uncond_b = n.kind == SpinNodeKind::Br && decode_insn(orig_w, orig_addr as u64).kind == InsnKind::BranchUncond;
            if !is_uncond_b {
                let ft = a + 4 * (n.insns.len() - n.pre);
                if !(i + 1 < g.r_addrs.len() && g.r_addrs[i + 1] == ft) {
                    let idx = emitter.patch_len();
                    fixes.push((idx, FixTarget::Addr(ft)));
                    emitter.emit(0);
                }
            }
        }

        let pause = emitter.here();
        emitter.emit(enc_stp_pre(29, 30, 31, -16));
        emitter.emit_gate_call().map_err(RewriteError::Internal)?;
        emitter.emit(enc_blr(30));
        let ret = emitter.here();
        emitter.emit(enc_ldp_post(29, 30, 31, 16));
        emitter.gates.push((ret, "spin".into(), 0, t_head));
        let b_loop = enc_b(emitter.here(), cpy[&t_head]).map_err(RewriteError::Internal)?;
        emitter.emit(b_loop);

        let mut get_tramp = |emitter: &mut PatchEmitter, t: usize| -> Result<i64, RewriteError> {
            if let Some(&loc) = tramp.get(&t) {
                return Ok(loc);
            }
            let loc = emitter.here();
            let b_t = enc_b(loc, t as i64).map_err(RewriteError::Internal)?;
            emitter.emit(b_t);
            tramp.insert(t, loc);
            Ok(loc)
        };

        for (idx, info) in fixes {
            let pc = emitter.patch_base() + idx as i64;
            let w = match info {
                FixTarget::Addr(ft) => {
                    let dest = cpy.get(&ft).copied().unwrap_or(ft as i64);
                    enc_b(pc, dest).map_err(RewriteError::Internal)?
                }
                FixTarget::BranchToOrig(orig_a, orig_w, target_orig) => {
                    let _ = orig_a;
                    let d = get_tramp(&mut emitter, target_orig)?;
                    spin_rebranch(orig_w, pc, d).map_err(RewriteError::Internal)?
                }
                FixTarget::BranchInReg(orig_a, orig_w, Some(cpy_key)) => {
                    let _ = orig_a;
                    spin_rebranch(orig_w, pc, cpy[&cpy_key]).map_err(RewriteError::Internal)?
                }
                FixTarget::BranchInReg(orig_a, orig_w, None) => {
                    let dec = decode_insn(orig_w, orig_a as u64);
                    let t = dec.target(orig_a as i64) as usize;
                    let cond = dec.kind != InsnKind::BranchUncond;
                    let d = if t == t_head && g.valid_back_edges.contains(&orig_a) {
                        pause
                    } else if let Some(&c_loc) = cpy.get(&t)
                        && t != t_head
                    {
                        c_loc
                    } else if cond {
                        get_tramp(&mut emitter, t)?
                    } else {
                        t as i64
                    };
                    spin_rebranch(orig_w, pc, d).map_err(RewriteError::Internal)?
                }
            };
            emitter.patch_word_at(idx, w);
        }

        for &b in &g.valid_back_edges {
            let (orig_a, orig_w) = g.nodes[&b].insns[0];
            let dec = decode_insn(orig_w, orig_a as u64);
            if dec.kind == InsnKind::BranchUncond {
                let bw = enc_b(b as i64, cpy[&t_head]).map_err(RewriteError::Internal)?;
                put_word(&mut img, b, bw);
            } else {
                let st_addr = emitter.here();
                let reb = spin_rebranch(orig_w, st_addr, cpy[&t_head]).map_err(RewriteError::Internal)?;
                emitter.emit(reb);
                let b_ft = enc_b(emitter.here(), (b + 4) as i64).map_err(RewriteError::Internal)?;
                emitter.emit(b_ft);
                let bw = enc_b(b as i64, st_addr).map_err(RewriteError::Internal)?;
                put_word(&mut img, b, bw);
            }
        }
        bump("spin");
    }

    // ---- Output files ----
    let back_len = (emitter.patch_back.len() + 0x3FFF) & !0x3FFF;
    if far && !fits_before_base(emitter.patch_front.len(), front) {
        let len = emitter.patch_front.len();
        if !big_text || opts.front_override.is_some() {
            return Err(RewriteError::Internal(format!("patch area of {len:#x} bytes does not fit in the {front:#x} before the base")));
        }
        // a long text leaves the area before the base less room than its sites need: once more with exactly the size they need
        let need = (len + 0x4000 + 0xFFFF) & !0xFFFF;
        log.push(format!("{name}: patch area of {len:#x} bytes does not fit in {front:#x} before the base; rewriting again with {need:#x}"));
        drop((img, orig_text, emitter)); // a module of over 100 MB: not twice in memory
        let mut out = rewrite_module(module, &RewriteOptions { front_override: Some(need), ..opts.clone() })?;
        log.append(&mut out.log);
        out.log = log;
        return Ok(out);
    }
    if two {
        if image_size > back_off {
            return Err(RewriteError::Internal("back patch area overlaps the key page or the frame step page".into()));
        }
        image_size = back_off + back_len;
    }
    let patched_bin = if far {
        let mut patch = emitter.patch_front;
        if two {
            let pad = (-(patch.len() as isize) & 0x3FFF) as usize;
            patch.resize(patch.len() + pad, 0);
            patch.extend_from_slice(&emitter.patch_back);
            patch.resize(patch.len() + (back_len - emitter.patch_back.len()), 0);
        }
        let mut out = img;
        out.resize(file_image_len, 0);
        out.extend_from_slice(&patch);
        out
    } else {
        let mut out = img;
        let po = patch_off as usize;
        if out.len() < po {
            out.resize(po, 0);
        }
        out.extend_from_slice(&emitter.patch_front);
        out
    };

    let mut fixups_tsv = String::new();
    let _ = writeln!(fixups_tsv, "# PATCH_OFF\t{}", py_hex(patch_off as i64));
    let _ = writeln!(fixups_tsv, "# KEY_PAGE_OFF\t{:#x}", key_page_off);
    let _ = writeln!(fixups_tsv, "# KEY_PAGE_SIZE\t0x4000");
    let _ = writeln!(fixups_tsv, "# TEXT_END\t{:#x}", text_end);
    let _ = writeln!(fixups_tsv, "# RO_OFF\t{:#x}", ro_off);
    let _ = writeln!(fixups_tsv, "# DATA_OFF\t{:#x}", data_off);
    if far {
        let _ = writeln!(fixups_tsv, "# IMAGE_SIZE\t{:#x}", image_size);
        let _ = writeln!(fixups_tsv, "# FILE_IMAGE_LEN\t{:#x}", file_image_len);
    }
    if two {
        let _ = writeln!(fixups_tsv, "# BACK_OFF\t{:#x}", back_off);
        let _ = writeln!(fixups_tsv, "# BACK_LEN\t{:#x}", back_len);
    }
    for (idx, k) in ["K18", "KTLS", "KTLR", "KGATE"].iter().enumerate() {
        let _ = writeln!(fixups_tsv, "# KEY_{k}_IDX\t{idx}");
    }
    if opts.target == RewriteTarget::Android {
        let _ = writeln!(fixups_tsv, "# TARGET_ANDROID\t1");
    }
    if fs_state_off != 0 && use_fs_state {
        let key = if limit_only != 0 { "FPS_LIMIT_STATE_OFF" } else { "FPS_STATE_OFF" };
        let _ = writeln!(fixups_tsv, "# {key}\t{fs_state_off:#x}");
    }
    if ue_self.0 != 0 {
        let _ = writeln!(fixups_tsv, "# UE_MALLOC_SELF\t{:#x}", ue_self.0);
        let _ = writeln!(fixups_tsv, "# UE_MALLOC_SELF_PTR\t{:#x}", ue_self.1);
    }
    if let Some((alloc, free)) = ue_tls {
        let _ = writeln!(fixups_tsv, "# UE_TLS_ALLOC\t{alloc:#x}");
        let _ = writeln!(fixups_tsv, "# UE_TLS_FREE\t{free:#x}");
    }
    if let Some(ref um) = ue_malloc {
        let _ = writeln!(fixups_tsv, "# UE_MALLOC_VT\t{:#x}", um.vt);
        let _ = writeln!(fixups_tsv, "# UE_MALLOC_SLOT\t{:#x}", um.slot);
    }
    if let Some(s) = ue3_gmalloc {
        let _ = writeln!(fixups_tsv, "# UE3_GMALLOC_OBJ\t{:#x}", s.object);
        let _ = writeln!(fixups_tsv, "# UE3_GMALLOC_VT\t{:#x}", s.vtable);
        let _ = writeln!(fixups_tsv, "# UE3_GMALLOC_CUT\t{:#x}", s.cut);
    }
    if let Some((ptr, field)) = fps_target {
        let _ = writeln!(fixups_tsv, "# FPS_TARGET_PTR\t{ptr:#x}");
        let _ = writeln!(fixups_tsv, "# FPS_TARGET_FIELD\t{field:#x}");
    }
    for (n, o) in &ue_cvars {
        let _ = writeln!(fixups_tsv, "# UE_CVAR:{n}\t{o:#x}");
    }
    if render_scale != 0 {
        let _ = writeln!(fixups_tsv, "# RENDER_SCALE\t1");
    }
    if opts.module_name == "main"
        && let Some(caps) = opts.patch_tables.and_then(|t| t.capabilities.get(&build_id))
    {
        for cap in caps {
            let _ = writeln!(fixups_tsv, "# {cap}\t1");
        }
    }
    let _ = writeln!(fixups_tsv, "# BUILD_ID\t{build_id}");

    let mut gates_tsv = String::new();
    for (ret, k, arg, orig) in &emitter.gates {
        let _ = writeln!(gates_tsv, "{}\t{}\t{}\t{:#x}", py_hex(*ret), k, arg, orig);
    }

    let mut sites_tsv = String::new();
    for (&a, &k) in &kinds {
        if !done.contains(&a) {
            let _ = writeln!(sites_tsv, "{:#x}\t{}", a, k.tag());
        }
    }
    for (lo, hi) in &win_spans {
        let _ = writeln!(sites_tsv, "{lo:#x}\tW\t{hi:#x}");
    }
    for &(a, (b, c)) in &jumps {
        let _ = writeln!(sites_tsv, "{:#x}\tJ\t{:#x}\t{}", a, b, c);
    }
    for (a, tgt) in &tabjumps {
        let ts: Vec<String> = tgt.iter().map(|t| format!("{:#x}", t)).collect();
        let _ = writeln!(sites_tsv, "{:#x}\tT\t{}", a, ts.join(" "));
    }
    for (t, bes, _) in &spin_sites {
        let bs: Vec<String> = bes.iter().map(|b| format!("{:#x}", b)).collect();
        let _ = writeln!(sites_tsv, "{:#x}\tS\t{}", t, bs.join(" "));
    }

    let mut cuts_tsv = format!("# BUILD_ID\t{build_id}\n");
    for cut in &cuts {
        let _ = writeln!(cuts_tsv, "{:#x}\t{}\t{}\t{}", cut.offset, cut.orig_hex, cut.new_hex, cut.reason);
    }

    let mut obs_tsv = format!("# BUILD_ID\t{build_id}\n");
    for ob in &obs_list {
        let _ = writeln!(obs_tsv, "{:#x}\t{}\t{}\t{}", ob.offset, ob.oid, ob.orig_word_hex, ob.reason);
    }

    // changed_runs
    let mut changed_words: BTreeSet<usize> = BTreeSet::new();
    for w in (0..text_end).step_by(4) {
        if patched_bin[w..w + 4] != orig_text[w..w + 4] {
            changed_words.insert(w);
        }
    }
    for &(lo, hi) in &win_spans {
        for o in (lo..hi).step_by(4) {
            changed_words.insert(o);
        }
    }
    for g in &spin_regions {
        for &a in &g.r_addrs {
            let n = &g.nodes[&a];
            for i in 0..n.insns.len() {
                let o = (a as isize + 4 * (i as isize - n.pre as isize)) as usize;
                changed_words.insert(o);
            }
        }
    }
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for w in changed_words {
        if let Some(last) = runs.last_mut()
            && last.0 + last.1 == w
        {
            last.1 += 4;
        } else {
            runs.push((w, 4));
        }
    }
    let mut changed_tsv = format!("# BUILD_ID\t{build_id}\n");
    let mut orig_bin = Vec::new();
    for &(off, len) in &runs {
        let _ = writeln!(changed_tsv, "{:#x}\t{:#x}", off, len);
        orig_bin.extend_from_slice(&orig_text[off..off + len]);
    }

    Ok(RewriteOutput {
        match_tsv,
        patched_bin,
        fixups_tsv,
        gates_tsv,
        sites_tsv,
        cuts_tsv,
        obs_tsv,
        changed_tsv,
        orig_bin,
        stats,
        diagnostics,
        log,
        patch_off,
        key_page_off,
        text_end,
        build_id,
    })
}

#[cfg(test)]
mod tests {
    use super::fits_before_base;

    #[test]
    fn the_area_before_the_base_keeps_16_kb_free() {
        assert!(fits_before_base(0xC000, 0x10000) && !fits_before_base(0xC004, 0x10000));
        assert!(!fits_before_base(0, 0) && !fits_before_base(0x100, 0));
    }
}
