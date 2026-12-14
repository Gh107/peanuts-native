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
use crate::nso::Module;
use crate::patches::{apply_patch_ops, AppliedCut, ObsEntry, PatchApplyContext, PatchDiagnostic, PatchError, PatchTables};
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
    pub patch_off: isize,
    pub key_page_off: usize,
    pub text_end: usize,
    pub build_id: String,
}

impl RewriteOutput {
    /// Writes `<name>.patched.bin`, `<name>.fixups.tsv`, etc. with LF line endings.
    pub fn write_to_dir(&self, outdir: &std::path::Path, module_name: &str) -> std::io::Result<()> {
        std::fs::create_dir_all(outdir)?;
        let p = |ext: &str| outdir.join(format!("{module_name}.{ext}"));
        std::fs::write(p("patched.bin"), &self.patched_bin)?;
        std::fs::write(p("fixups.tsv"), self.fixups_tsv.as_bytes())?;
        std::fs::write(p("gates.tsv"), self.gates_tsv.as_bytes())?;
        std::fs::write(p("sites.tsv"), self.sites_tsv.as_bytes())?;
        std::fs::write(p("cuts.tsv"), self.cuts_tsv.as_bytes())?;
        std::fs::write(p("obs.tsv"), self.obs_tsv.as_bytes())?;
        std::fs::write(p("changed.tsv"), self.changed_tsv.as_bytes())?;
        std::fs::write(p("orig.bin"), &self.orig_bin)?;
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

fn has_unity_2018(img: &[u8]) -> bool {
    if find_bytes(img, b"UnityGfxDeviceWorker").is_none() {
        return false;
    }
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
                return &img[i..i + 5] == b"2018.";
            }
        }
    }
    false
}

fn unity_tsb_sites(img: &[u8], ranges: &[(usize, usize)]) -> Vec<usize> {
    let pairs = |f1: u32| -> Option<u32> {
        match f1 {
            0x118 => Some(0x80),
            0x80 => Some(0x118),
            0xD8 => Some(0x40),
            0x40 => Some(0xD8),
            _ => None,
        }
    };
    let mut hits: Vec<(usize, usize)> = Vec::new();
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
                        while a + 4 <= limit {
                            let q2 = word_at(img, a);
                            if let Some(xm_r) = xm
                                && (q2 & 0xFFFF_FFE0) == (0xB940_0000 | (xm_r << 5))
                            {
                                hits.push((o, a));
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
        let inside: BTreeSet<usize> = hits.iter().flat_map(|&(o, l)| (o + 4..=l).step_by(4)).collect();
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
        hits.retain(|&(o, l)| !(o + 4..=l).step_by(4).any(|a| targets.contains(&a)));
    }
    let mut out: Vec<usize> = hits.into_iter().map(|(_, l)| l).collect();
    out.sort_unstable();
    out.dedup();
    out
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

#[inline]
fn is_excl_ld(w: u32) -> bool {
    // ldxr/ldaxr (32/64), ldxrb/ldaxrb, ldxrh/ldaxrh, ldxp/ldaxp
    (w & 0x3FC0_8000) == 0x0840_0000 && ((w >> 23) & 1) == 0 && ((w >> 22) & 1) == 1
        && ((((w >> 30) & 3) >= 2 && (w & 0x0020_0000) == 0)
            || (((w >> 30) & 3) < 2 && (w & 0x0020_8000) == 0)
            || (((w >> 30) & 3) >= 2 && (w & 0x0020_8000) == 0x0020_0000))
        && (w & 0x3FFF_FC00) != 0x085F_7C00 // handled cleanly below
        || matches!(
            w & 0x3FE0_FC00,
            0x085F_7C00 // ldxr/ldaxr/ldxrb/ldaxrb/ldxrh/ldaxrh (o2=0,l=1,o1=0,rs=31)
        )
        || ((w & 0xBFE0_8000) == 0x8860_0000) // ldxp / ldaxp
}

#[inline]
fn is_excl_st(w: u32) -> bool {
    (w & 0x3FE0_0000) == 0x0800_0000 // stxr / stlxr / stxp / stlxp / stxrb / stxrh
        && ((w >> 22) & 1) == 0
        && ((w >> 23) & 1) == 0
}

#[inline]
fn insn_uses_x18(img: &[u8], off: usize) -> bool {
    let w = word_at(img, off);
    decode_insn(w, off as u64).gp_fields.uses_x18(w)
}

fn find_windows(img: &[u8], fa: usize, fb: usize) -> Vec<Vec<usize>> {
    let mut out = Vec::new();
    let mut addrs = Vec::new();
    let mut a = fa;
    while a + 4 <= fb {
        addrs.push(a);
        a += 4;
    }
    let words: Vec<u32> = addrs.iter().map(|&o| word_at(img, o)).collect();
    for i in 0..words.len() {
        let dec = decode_insn(words[i], addrs[i] as u64);
        if dec.kind != InsnKind::LoadExcl {
            continue;
        }
        let mut j = i;
        while j < words.len() && decode_insn(words[j], addrs[j] as u64).kind != InsnKind::StoreExcl {
            j += 1;
        }
        if j >= words.len() || j - i >= 16 {
            continue;
        }
        if (i + 1..j).any(|k| decode_insn(words[k], addrs[k] as u64).kind == InsnKind::LoadExcl) {
            continue;
        }
        if j + 1 < words.len() && decode_insn(words[j + 1], addrs[j + 1] as u64).kind == InsnKind::BranchCbz {
            j += 1;
        }
        if (i..=j).any(|k| insn_uses_x18(img, addrs[k])) {
            out.push(addrs[i..=j].to_vec());
        }
    }
    let _ = (is_excl_ld, is_excl_st);
    out
}

type JumpTableMatch = (Option<(usize, usize)>, Option<Vec<usize>>, bool);
type ScanChunkResult = (Vec<(usize, SiteKind)>, Vec<(usize, usize)>);

fn try_resolve_jump_table(
    img: &[u8],
    fa: usize,
    fb: usize,
    j_idx: usize,
    addrs: &[usize],
) -> Option<JumpTableMatch> {
    // 1. Byte/halfword form: adr x18, #L; ldrb/ldrh wIdx, ...; add x18, x18, xIdx, lsl #2; br x18
    let j_addr = addrs[j_idx];
    let ctx_start = j_idx.saturating_sub(16);
    let mut base: Option<usize> = None;
    let mut width: Option<usize> = None;

    for k in (ctx_start..j_idx).rev() {
        let w = word_at(img, addrs[k]);
        let dec = decode_insn(w, addrs[k] as u64);
        if dec.kind == InsnKind::Adr && (w & 31) == 18 {
            base = Some(dec.pc_rel_target_off as usize);
            break;
        }
    }
    for k in (ctx_start..j_idx).rev() {
        let w = word_at(img, addrs[k]);
        // add x18, x18, xM, lsl #2 (0x8B00_0A52) or add x18, x18, wM, uxtw #2 (0x8B20_4A52)
        if (w & 0xFFE0_FFFF) == 0x8B00_0A52 || (w & 0xFFE0_FFFF) == 0x8B20_4A52 {
            let idx_reg = (w >> 16) & 31;
            for q in (ctx_start..j_idx).rev() {
                let qw = word_at(img, addrs[q]);
                let qdec = decode_insn(qw, addrs[q] as u64);
                if qdec.kind == InsnKind::LoadMem && (qw & 31) == idx_reg {
                    let size = qw >> 30;
                    if size == 0 {
                        // ldrb / ldrsb
                        width = Some(256);
                        break;
                    } else if size == 1 {
                        // ldrh / ldrsh
                        width = Some(65536);
                        break;
                    }
                }
            }
            break;
        }
    }
    if let (Some(b), Some(w)) = (base, width) {
        return Some((Some((b, w)), None, false));
    }

    // 2. Offset table form: cmp wI, #N; b.hi ...; ldrsw xT, [xB, xI, lsl #2]; add x18, xT, xB; br x18
    // Find `add x18, xT, xB` (64-bit shifted reg LSL #0): 0x8B00_0012
    for ka in (ctx_start..j_idx).rev() {
        let aw = word_at(img, addrs[ka]);
        if (aw & 0xFFE0_FC1F) == 0x8B00_0012 && (aw & 31) == 18 {
            let t_reg = (aw >> 5) & 31;
            let rb = (aw >> 16) & 31;
            // Search ldrsw xT, [xB, xI, lsl #2]: 0xB8A0_7800 | (i << 16) | (rb << 5) | t_reg
            // ldrsw reg offset: size=10, V=0, opc=10 -> 0xB8A0_4800 / 0xB8A0_6800 / 0xB8A0_7800 (option=3 uxtx/lsl #2 or option=2 uxtw #2)
            for kl in (ctx_start..ka).rev() {
                let lw = word_at(img, addrs[kl]);
                if (lw & 0xFFE0_4C00) == 0xB8A0_4800
                    && (lw & 31) == t_reg
                    && ((lw >> 5) & 31) == rb
                    && ((lw >> 12) & 1) == 1
                {
                    let ix_reg = (lw >> 16) & 31;
                    // Search back in ctx for cmp wI, #imm12
                    let mut tracked = BTreeSet::from([ix_reg]);
                    let mut cmp_idx = None;
                    for ci in (ctx_start..kl).rev() {
                        let cw = word_at(img, addrs[ci]);
                        // mov wD, wS == orr wD, wzr, wS -> 0x2A00_03E0
                        if (cw & 0xFFE0_FFE0) == 0x2A00_03E0 && tracked.contains(&(cw & 31)) {
                            tracked.insert((cw >> 16) & 31);
                            continue;
                        }
                        // cmp wR, #imm12 -> subs wzr, wR, #imm12 -> 0x7100_001F
                        if (cw & 0xFF80_001F) == 0x7100_001F && tracked.contains(&((cw >> 5) & 31)) {
                            cmp_idx = Some(ci);
                            break;
                        }
                    }
                    if let Some(ci) = cmp_idx {
                        let cw = word_at(img, addrs[ci]);
                        let imm12 = (cw >> 10) & 0xFFF;
                        let sh = (cw >> 22) & 1;
                        let bound = if sh != 0 { imm12 << 12 } else { imm12 };
                        let n = (bound + 1) as usize;
                        // Search writer chain of rb back up to 256 insns for `add xB, xB, #lo` after `adrp xB`
                        let mut lo: Option<usize> = None;
                        let mut page: Option<usize> = None;
                        let back_lim = kl.saturating_sub(256);
                        for p in (back_lim..kl).rev() {
                            let pw = word_at(img, addrs[p]);
                            let pdec = decode_insn(pw, addrs[p] as u64);
                            if !pdec.writes.contains(rb) {
                                continue;
                            }
                            if lo.is_none() && (pw & 0xFF80_03FF) == (0x9100_0000 | (rb << 5) | rb) {
                                let imm = ((pw >> 10) & 0xFFF) as usize;
                                let sh2 = (pw >> 22) & 1;
                                lo = Some(if sh2 != 0 { imm << 12 } else { imm });
                                continue;
                            }
                            if lo.is_some() && pdec.kind == InsnKind::Adrp && (pw & 31) == rb {
                                page = Some(pdec.pc_rel_target_off as usize);
                                break;
                            }
                            break;
                        }
                        if let (Some(pg), Some(l)) = (page, lo) {
                            let tb = pg + l;
                            if tb + 4 * n <= img.len() {
                                let targets: Vec<usize> = (0..n)
                                    .map(|i| {
                                        let entry = i32::from_le_bytes([
                                            img[tb + 4 * i],
                                            img[tb + 4 * i + 1],
                                            img[tb + 4 * i + 2],
                                            img[tb + 4 * i + 3],
                                        ]);
                                        ((tb as i64) + (entry as i64)) as usize
                                    })
                                    .collect();
                                return Some((None, Some(targets), false));
                            }
                        }
                    }
                    break;
                }
            }
            break;
        }
    }

    // 3. Tail call at end of function: `ldr x18, [xN, #imm]; ... br x18`
    if j_idx + 1 == addrs.len() {
        for k in (0..j_idx).rev() {
            let pw = word_at(img, addrs[k]);
            let pdec = decode_insn(pw, addrs[k] as u64);
            if pdec.writes.contains(18) {
                let is_ldr_x18 = (pw & 0xFFC0_001F) == 0xF940_0012;
                if is_ldr_x18 {
                    return Some((None, None, true));
                }
                break;
            }
        }
    }
    let _ = (fa, fb, j_addr);
    None
}

fn retry_block_for(
    img: &[u8],
    addrs: &[usize],
    k: usize,
    wseg: &[usize],
) -> Option<(Vec<usize>, Vec<usize>)> {
    let w = word_at(img, addrs[k]);
    let dec = decode_insn(w, addrs[k] as u64);
    let t = dec.target(addrs[k] as i64) as usize;
    let tail_pos = wseg.iter().position(|&a| a >= t)?;
    let tail = wseg[tail_pos..].to_vec();
    let first_tail_w = word_at(img, tail[0]);
    if decode_insn(first_tail_w, tail[0] as u64).kind != InsnKind::StoreExcl {
        return None;
    }
    let min_p = k.saturating_sub(7);
    for p in (min_p..k).rev() {
        let pw = word_at(img, addrs[p]);
        let pdec = decode_insn(pw, addrs[p] as u64);
        if pdec.kind == InsnKind::LoadExcl {
            return Some((addrs[p..=k].to_vec(), tail));
        }
        if pdec.is_control_flow() || pdec.kind == InsnKind::StoreExcl {
            return None;
        }
    }
    None
}

/// Formats a signed value the way Python's `f"{v:#x}"` does (`-0x2000000`, not two's complement).
fn py_hex(v: i64) -> String {
    if v < 0 { format!("-{:#x}", v.unsigned_abs()) } else { format!("{v:#x}") }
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

    let (file_image_len, key_page_off, mut image_size, patch_off, back_off) = if far {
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
    let _ = &mut image_size;

    let build_id = module.build_id_hex16();
    let mut cuts: Vec<AppliedCut> = Vec::new();
    let mut obs_list: Vec<ObsEntry> = Vec::new();
    let mut rules: BTreeMap<String, String> = BTreeMap::new();
    let mut diagnostics: Vec<PatchDiagnostic> = Vec::new();

    if let Some(tables) = opts.patch_tables {
        if let Some(c) = tables.cuts.get(&build_id) {
            cuts.extend(c.iter().cloned());
        }
        if let Some(o) = tables.obs.get(&build_id) {
            obs_list.extend(o.iter().cloned());
        }
        rules.extend(tables.rules.iter().map(|(k, v)| (k.clone(), v.clone())));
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

    // ---- Linear scan setup ----
    let starts = function_starts(&img, text_end);
    let data_blocks_list = data_blocks(&img, text_end, module.is_nro);
    let mut code_ranges = Vec::new();
    let mut prev = 0usize;
    for &(s, e) in &data_blocks_list {
        if s > prev {
            code_ranges.push((prev, s));
        }
        prev = prev.max(e);
    }
    if prev < text_end {
        code_ranges.push((prev, text_end));
    }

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
    if has_unity_2018(&img) {
        for o in unity_tsb_sites(&img, &code_ranges) {
            let w = word_at(&img, o);
            put_word(&mut img, o, 0x88DF_FC00 | (w & 0x3FF));
            bump("unity_tsb");
        }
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
                let dec = decode_insn(w, o as u64);
                let t = w >> 24;
                if matches!(t, 0x16 | 0x17 | 0x54 | 0x34 | 0x35 | 0xB4 | 0xB5 | 0x36 | 0x37 | 0xB6 | 0xB7)
                    && dec.is_direct_branch()
                {
                    let d = dec.branch_rel_bytes;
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
                } else if dec.gp_fields.uses_x18(w) {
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

    struct FnResult {
        windows: Vec<Vec<usize>>,
        retries: Vec<(Vec<usize>, usize, Vec<usize>, usize)>,
        #[allow(dead_code)]
        rmid: BTreeSet<usize>,
        tailcalls: Vec<usize>,
        jumps: Vec<(usize, (usize, usize))>,
        tabjumps: Vec<(usize, Vec<usize>)>,
    }

    let fn_results: Vec<Result<FnResult, RewriteError>> = funcs
        .par_iter()
        .map(|&(fa, fb)| {
            let mut addrs = Vec::new();
            let mut a = fa;
            while a + 4 <= fb {
                addrs.push(a);
                a += 4;
            }
            let ws = find_windows(&img, fa, fb);
            let mut fn_done: BTreeSet<usize> = ws.iter().flatten().copied().collect();
            let mut tailcalls = Vec::new();
            let mut jumps = Vec::new();
            let mut tabjumps = Vec::new();

            for (j_idx, &addr) in addrs.iter().enumerate() {
                let w = word_at(&img, addr);
                let dec = decode_insn(w, addr as u64);
                if dec.kind == InsnKind::BranchReg && ((w >> 5) & 31) == 18 {
                    match try_resolve_jump_table(&img, fa, fb, j_idx, &addrs) {
                        Some((Some(jb), _, _)) => jumps.push((addr, jb)),
                        Some((_, Some(tj), _)) => tabjumps.push((addr, tj)),
                        Some((_, _, true)) => tailcalls.push(addr),
                        _ => {
                            return Err(RewriteError::Internal(format!("unresolved br x18 jump table at {addr:#x}")));
                        }
                    }
                }
            }

            let inwin: BTreeSet<usize> = ws.iter().flatten().copied().collect();
            let heads: BTreeSet<usize> = ws.iter().map(|w| w[0]).collect();
            let mut retries = Vec::new();
            let mut rmid = BTreeSet::new();

            for (k, &addr) in addrs.iter().enumerate() {
                let w = word_at(&img, addr);
                let dec = decode_insn(w, addr as u64);
                if dec.is_direct_branch() || dec.kind == InsnKind::BranchCall {
                    let t = dec.target(addr as i64) as usize;
                    if inwin.contains(&t) && !heads.contains(&t) {
                        let wseg = ws.iter().find(|wseg| wseg.contains(&t)).unwrap();
                        if dec.kind != InsnKind::BranchCall && wseg[0] <= addr && addr <= *wseg.last().unwrap() {
                            continue;
                        }
                        if dec.kind == InsnKind::BranchCall || dec.kind == InsnKind::BranchUncond {
                            return Err(RewriteError::Internal(format!("branch into window at {addr:#x}")));
                        }
                        let (rb, tail) = retry_block_for(&img, &addrs, k, wseg)
                            .ok_or_else(|| RewriteError::Internal(format!("branch into window at {addr:#x}")))?;
                        if rb.iter().any(|y| fn_done.contains(y)) {
                            return Err(RewriteError::Internal(format!("retry block overlaps window at {:#x}", rb[0])));
                        }
                        fn_done.extend(rb.iter().copied());
                        rmid.extend(rb[1..].iter().copied());
                        retries.push((rb, addr + 4, tail, *wseg.last().unwrap() + 4));
                    }
                }
            }

            Ok(FnResult { windows: ws, retries, rmid, tailcalls, jumps, tabjumps })
        })
        .collect();

    let mut done: BTreeSet<usize> = BTreeSet::new();
    let mut windows: Vec<Vec<usize>> = Vec::new();
    let mut retries: Vec<(Vec<usize>, usize, Vec<usize>, usize)> = Vec::new();
    let mut jumps: Vec<(usize, (usize, usize))> = Vec::new();
    let mut tabjumps: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut tailcalls: BTreeSet<usize> = BTreeSet::new();
    let mut jump_map: HashMap<usize, (usize, usize)> = HashMap::new();
    let mut tabjump_map: HashMap<usize, Vec<usize>> = HashMap::new();

    for res in fn_results {
        let r = res?;
        for wseg in r.windows {
            done.extend(wseg.iter().copied());
            windows.push(wseg);
        }
        for (rb, ft, tail, wft) in r.retries {
            done.extend(rb.iter().copied());
            retries.push((rb, ft, tail, wft));
        }
        for (a, jb) in r.jumps {
            jump_map.insert(a, jb);
            jumps.push((a, jb));
        }
        for (a, tj) in r.tabjumps {
            tabjump_map.insert(a, tj.clone());
            tabjumps.push((a, tj));
        }
        tailcalls.extend(r.tailcalls);
    }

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
        let mut used_mask = 0u32;
        for &a in wseg {
            used_mask |= decode_insn(word_at(&img, a), a as u64).gp_regs_in();
        }
        let sc = pick_scratch(used_mask, 2).ok_or_else(|| RewriteError::Internal("no scratch regs for window".into()))?;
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
            let mut w = if dec.gp_fields.uses_x18(orig_w) {
                dec.gp_fields.subst_x18(orig_w, s_reg)
            } else {
                orig_w
            };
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
        let mut used_mask = 0u32;
        for &a in rb.iter().chain(tail.iter()) {
            used_mask |= decode_insn(word_at(&img, a), a as u64).gp_regs_in();
        }
        let sc = pick_scratch(used_mask, 2).ok_or_else(|| RewriteError::Internal("no scratch regs for retry".into()))?;
        let (s_reg, t_reg) = (sc[0], sc[1]);
        let start = emitter.here();

        emitter.emit(enc_stp(s_reg, t_reg, 31, -16));
        emitter.emit_tp(t_reg);
        emitter.emit_slot_addr(t_reg, s_reg, "K18").map_err(RewriteError::Internal)?;
        emitter.emit(enc_ldrx(s_reg, t_reg, 0));

        let mut pos: HashMap<usize, i64> = HashMap::new();
        let mut at = emitter.here();
        for (seg, _) in [(rb, *ft), (tail, *wft)] {
            for &a in seg {
                pos.insert(a, at);
                at += 4;
            }
            at += 16;
        }
        let exits = at;
        let mut ex_targets: Vec<usize> = Vec::new();
        for (seg, seg_ft) in [(rb, *ft), (tail, *wft)] {
            for &a in seg {
                let orig_w = word_at(&img, a);
                let dec = decode_insn(orig_w, a as u64);
                let mut w = if dec.gp_fields.uses_x18(orig_w) {
                    dec.gp_fields.subst_x18(orig_w, s_reg)
                } else {
                    orig_w
                };
                let pc = emitter.here();
                if matches!(dec.kind, InsnKind::BranchCond | InsnKind::BranchCbz | InsnKind::BranchTbz) {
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
            SiteKind::X18 => match dec.kind {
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
                    let sc = pick_scratch(dec.gp_regs_in(), 2).unwrap();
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
                _ if dec.writes_sp => {
                    let sc = pick_scratch(dec.gp_regs_in(), 2).unwrap();
                    let (s_reg, t_reg) = (sc[0], sc[1]);
                    let start = emitter.here();
                    emitter.emit(enc_stp(s_reg, t_reg, 31, -16));
                    emitter.emit_tp(t_reg);
                    emitter.emit_slot_addr(t_reg, s_reg, "K18").map_err(RewriteError::Internal)?;
                    emitter.emit(enc_ldrx(s_reg, t_reg, 0));
                    emitter.emit(enc_addi(t_reg, 31, 0, 0));
                    emitter.emit(dec.gp_fields.subst_x18(w, s_reg));
                    emitter.emit(enc_ldp(s_reg, t_reg, t_reg, -16));
                    let b_ft = enc_b(emitter.here(), (a + 4) as i64).map_err(RewriteError::Internal)?;
                    emitter.emit(b_ft);
                    bump("sp");
                    start
                }
                _ => {
                    let sc = pick_scratch(dec.gp_regs_in(), 2).unwrap();
                    let (s_reg, t_reg) = (sc[0], sc[1]);
                    let dlt = dec.sp_writeback_delta;
                    let save = if dlt == 0 { -16 } else { -112 };
                    let start = emitter.here();
                    emitter.emit(enc_stp(s_reg, t_reg, 31, save));
                    emitter.emit_tp(t_reg);
                    emitter.emit_slot_addr(t_reg, s_reg, "K18").map_err(RewriteError::Internal)?;
                    emitter.emit(enc_ldrx(s_reg, t_reg, 0));
                    emitter.emit(dec.gp_fields.subst_x18(w, s_reg));
                    emitter.emit(enc_strx(s_reg, t_reg, 0));
                    emitter.emit(enc_ldp(s_reg, t_reg, 31, save - dlt));
                    let b_ft = enc_b(emitter.here(), (a + 4) as i64).map_err(RewriteError::Internal)?;
                    emitter.emit(b_ft);
                    bump("plain");
                    start
                }
            },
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

    // ---- Observation gates ----
    for ob in &obs_list {
        let w = word_at(&img, ob.offset);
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
    for wseg in &windows {
        let _ = writeln!(sites_tsv, "{:#x}\tW\t{:#x}", wseg[0], *wseg.last().unwrap() + 4);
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
    for wseg in &windows {
        for o in (wseg[0]..=*wseg.last().unwrap()).step_by(4) {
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
        patch_off,
        key_page_off,
        text_end,
        build_id,
    })
}
