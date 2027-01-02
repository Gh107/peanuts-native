// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The seeded differential fuzzer (arm32.md §7): random straight-line A32 and T32 blocks in the Cortex-A57
// AArch32 EL0 subset, each from a random state, under `qemu-arm -cpu max`, the interpreter and translated code.
//
// Candidates are random words from instruction classes (data processing, multiply, media, VFP, Advanced SIMD,
// crypto and CRC32, loads and stores), kept only when the decoder places them in that subset: nothing UNDEFINED or
// UNPREDICTABLE, nothing that reads or writes the PC, no system registers whose value depends on the CPU (MRS,
// CP15, VMRS of an ID register, VMSR), no exclusives, CRC32 or MSR with the x field (the corpus has them). Every
// load and store goes through r12, set to the middle of the test page by a MOVW/MOVT pair just before it. A
// pre-indexed access has a small immediate offset, and a post-indexed one uses r12 itself, so both stay in the page;
// either may write the address back to r12. An `STM` with writeback that stores r12 after a lower register is left
// out, as the word it stores for r12 is UNKNOWN (the corpus has it).
//
// `ARM32_FUZZ_SEED` sets the seed (it is printed), `ARM32_FUZZ_CASES` the cases per instruction set (default 5,000)
// and `ARM32_FUZZ_CASE` runs one case. A failure prints the seed, the case number and a shrunk reproducer.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use arm32_core::decode::{Addressing, MemOffset, VKind, VOp, VPost};
use arm32_core::{DecodedInsn, ItState, Op, decode::next_it_state, decode_a32, decode_t32};

use super::elf32_builder::{Code, StateIn, a32, code_bytes, layout};
use super::three_way::{self, Case};

/// SplitMix64.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn u32(&mut self) -> u32 {
        self.next() as u32
    }

    /// 0..n.
    pub fn below(&mut self, n: u32) -> u32 {
        (((self.next() >> 32) * u64::from(n)) >> 32) as u32
    }

    pub fn chance(&mut self, percent: u32) -> bool {
        self.below(100) < percent
    }
}

/// The base every fuzzed load and store uses: the middle of the test page.
const MEM_BASE: u32 = layout::PAGE + 0x800;
/// The largest immediate offset kept, so base ± offset ± 64 bytes of transfer stays in the page.
const MEM_OFFSET_MAX: u32 = 0x400;

fn f32_special(rng: &mut Rng) -> u32 {
    let r = rng.u32();
    match rng.below(12) {
        0 => 0,
        1 => 0x8000_0000,
        2 => 0x7F80_0000 | (r & 0x8000_0000),
        3 => 0x7FC0_0000 | (r & 0x803F_FFFF),
        4 => 0x7F80_0000 | (r & 0x803F_FFFF).max(1),
        5 => r & 0x807F_FFFF,
        6 => 0x3F80_0000 | (r & 0x8000_0000),
        7 => (rng.below(2000) as f32 - 1000.0).to_bits(),
        8 => 0x4F00_0000 | (r & 0x80FF_FFFF), // around 2^31
        9 => 0x7F7F_FFFF,
        _ => r,
    }
}

fn f64_special(rng: &mut Rng) -> u64 {
    let r = rng.next();
    match rng.below(10) {
        0 => 0,
        1 => 0x7FF0_0000_0000_0000 | (r & (1 << 63)),
        2 => 0x7FF8_0000_0000_0000 | (r & 0x8007_FFFF_FFFF_FFFF),
        3 => 0x7FF0_0000_0000_0000 | (r & 0x8007_FFFF_FFFF_FFFF).max(1),
        4 => r & 0x800F_FFFF_FFFF_FFFF,
        5 => (f64::from(rng.below(2_000_000)) / 7.0 - 100_000.0).to_bits(),
        6 => 0x41E0_0000_0000_0000 | (r & 0x800F_FFFF_FFFF_FFFF), // around 2^31
        _ => r,
    }
}

fn random_state(rng: &mut Rng, thumb: bool) -> StateIn {
    let mut s = StateIn {
        thumb,
        ..StateIn::default()
    };
    for r in &mut s.r {
        *r = match rng.below(6) {
            0 => rng.below(64),
            1 => 0x8000_0000u32.wrapping_add(rng.below(64)).wrapping_sub(32),
            2 => 0xFFFF_FFFFu32.wrapping_sub(rng.below(64)),
            3 => f32_special(rng),
            _ => rng.u32(),
        };
    }
    s.r[12] = MEM_BASE;
    s.apsr = rng.u32() & 0xF80F_0000;
    s.fpscr = rng.u32() & 0xF7C0_009F; // NZCV, AHP, DN, FZ, RMode, cumulative bits; QC clear
    for d in &mut s.d {
        *d = match rng.below(3) {
            0 => u64::from(f32_special(rng)) | (u64::from(f32_special(rng)) << 32),
            1 => f64_special(rng),
            _ => rng.next(),
        };
    }
    s
}

fn uses_pc(op: &Op) -> bool {
    format!("{op:?}").contains("Reg(15)")
}

fn small_imm(offset: MemOffset) -> bool {
    matches!(offset, MemOffset::Imm(x) if x <= MEM_OFFSET_MAX)
}

/// Whether an access through r12 stays in the page: post-indexed (the address is r12) or a small immediate offset.
fn in_page(addr: Addressing) -> bool {
    !addr.index || small_imm(addr.offset)
}

/// Whether an A32 word is in the extra load and store space (halfword, signed byte, dual): bits 27:25 and 7, 4 as
/// `000` and `1`, `1`, with bits 6:5 not `00` (that is multiply and swap).
fn a32_extra_load_store(w: u32) -> bool {
    w & 0x0E00_0090 == 0x0000_0090 && w & 0x60 != 0
}

/// Select encoding fields before execution. The oracle never decides which attempts count.
/// The decoder deliberately tolerates some noncanonical (0)/(1) fields (Arm DDI 0597).
fn canonical(insn: &DecodedInsn) -> bool {
    use Op::*;
    let thumb = insn.state == arm32_core::ExecState::T32;
    let w = if thumb {
        insn.raw.rotate_left(16)
    } else {
        insn.raw
    };
    match insn.op {
        Vmrs { .. } => w & 0xef == 0,
        FpMovCore { .. } => w & 0x6f == 0,
        MovLane { .. } | VDupCore { .. } => w & 15 == 0,
        Sat { .. } | Sat16 { .. } | Bfx { .. } | Bfi { .. } if thumb => w & 0x0400_0020 == 0,
        LoadAcq { .. } | StoreRel { .. } if thumb => w & 0xf0f == 0xf0f,
        _ if thumb => true,
        DataProc { op, rd, rn, .. } => {
            (op.uses_rn() || rn.index() == 0) && (!op.is_compare() || rd.index() == 0)
        }
        QArith { .. } => w & 0xf00 == 0,
        Mul { ra: None, .. } | MulHalf { ra: None, .. } | MulWord { ra: None, .. } => {
            w & 0xf000 == 0
        }
        Clz { .. } | Rev { .. } | Rev16 { .. } | Revsh { .. } | Rbit { .. } => {
            w & 0xf0f00 == 0xf0f00
        }
        Parallel { .. } | Sel { .. } | Sat16 { .. } => w & 0xf00 == 0xf00,
        Extend { .. } => w & 0x300 == 0,
        Msr { .. } => w & 0xf000 == 0xf000 && (w & (1 << 25) != 0 || w & 0xf00 == 0),
        LoadAcq { .. } => w & 0xc0f == 0xc0f,
        StoreRel { .. } => w & 0xfc00 == 0xfc00,
        // by register (bit 22 clear), bits 11:8 are (0)
        Mem { .. } | MemDual { .. } if a32_extra_load_store(w) && w & (1 << 22) == 0 => {
            w & 0xf00 == 0
        }
        _ => true,
    }
}

/// Whether a decoded candidate is in the fuzzed subset. `mem` says the candidate came from the load/store class
/// (its base is r12).
fn keep(insn: &DecodedInsn, mem: bool) -> bool {
    let op = &insn.op;
    if !canonical(insn) || uses_pc(op) {
        return false;
    }
    let base_ok = |rn: arm32_core::Reg| mem && rn.index() == 12;
    match *op {
        Op::Mem { addr, .. } | Op::MemDual { addr, .. } => base_ok(addr.rn) && in_page(addr),
        Op::FpMem { addr, .. } => base_ok(addr.rn),
        Op::MemMulti {
            load,
            rn,
            regs,
            wback,
            ..
        } => {
            let unknown_base =
                wback && !load && regs & (1 << 12) != 0 && regs.trailing_zeros() != 12;
            base_ok(rn) && regs & 0x8000 == 0 && !unknown_base
        }
        Op::FpMemMulti { rn, .. } | Op::VLdSt { rn, .. } => base_ok(rn),
        Op::LoadAcq { rn, .. } | Op::StoreRel { rn, .. } => base_ok(rn),
        Op::LoadExcl { .. } | Op::StoreExcl { .. } | Op::ClearExcl => false,
        Op::Vmrs { reg, .. } => reg == 1,
        Op::Vmsr { .. } | Op::Mrs { .. } | Op::Cp15 { .. } | Op::Cp15Pair { .. } => false,
        Op::Hint(_) => false,
        // only the interpreter runs these, and the corpus covers them (arm32.md §4.9)
        Op::Crc32 { .. } => false,
        Op::Msr { mask, .. } if mask.e => false,
        Op::VThree { op, .. } | Op::VMisc { op, .. }
            if matches!(
                op,
                VOp::Aese
                    | VOp::Aesd
                    | VOp::Aesmc
                    | VOp::Aesimc
                    | VOp::Sha1c
                    | VOp::Sha1p
                    | VOp::Sha1m
                    | VOp::Sha1su0
                    | VOp::Sha1h
                    | VOp::Sha1su1
                    | VOp::Sha256h
                    | VOp::Sha256h2
                    | VOp::Sha256su0
                    | VOp::Sha256su1
            ) =>
        {
            false
        }
        Op::VThreeDiff {
            op: VOp::Mull,
            elem,
            ..
        } if elem.kind == VKind::Poly && elem.size == 64 => false,
        // Unknown destinations are exercised separately without dependent reads.
        Op::VMisc {
            op: VOp::Swp | VOp::Trn | VOp::Zip | VOp::Uzp,
            d,
            m,
            ..
        } if d == m => false,
        Op::Branch { .. }
        | Op::BranchReg { .. }
        | Op::TableBranch { .. }
        | Op::CompareBranch { .. }
        | Op::Svc { .. }
        | Op::Bkpt { .. }
        | Op::Udf { .. }
        | Op::Undefined
        | Op::Unpredictable
        | Op::Unknown => false,
        _ => !mem,
    }
}

/// One fuzzed A32 instruction, with the MOVW/MOVT pair before it when it is a load or store.
fn a32_unit(rng: &mut Rng, addr: u32) -> Vec<u32> {
    loop {
        let cond = if rng.chance(70) { 0xE } else { rng.below(15) };
        let r = rng.u32();
        let (word, mem) = match rng.below(100) {
            0..=29 => ((cond << 28) | (r & 0x03FF_FFFF), false), // data processing, multiply, misc
            30..=39 => ((cond << 28) | 0x0600_0010 | (r & 0x01FF_FFEF), false), // media
            40..=59 => ((cond << 28) | 0x0E00_0A00 | (r & 0x00FF_F1FF), false), // VFP
            60..=84 => (0xF200_0000 | (r & 0x01FF_FFFF), false), // Advanced SIMD data processing
            85..=89 => (0xF400_0000 | (12 << 16) | (r & 0x00E0_FFFF), true), // Advanced SIMD loads, stores
            90..=93 => (
                (cond << 28) | 0x0400_0000 | (12 << 16) | (r & 0x03F0_F3FF),
                true,
            ), // LDR/STR
            94..=96 => (
                (cond << 28) | 0x0000_0090 | (12 << 16) | (r & 0x01F0_FF6F),
                true,
            ), // extra loads and stores, by immediate or (post-indexed) by register
            97 => (
                (cond << 28) | 0x0800_0000 | (12 << 16) | (r & 0x01B0_7FFF),
                true,
            ), // LDM/STM
            _ => (
                (cond << 28) | 0x0C00_0A00 | (12 << 16) | (r & 0x01F0_F1FF),
                true,
            ), // VLDR/VSTR, VLDM/VSTM
        };
        let at = if mem { addr + 8 } else { addr };
        let insn = decode_a32(word, at);
        if keep(&insn, mem) {
            return if mem {
                vec![
                    a32::movw(12, MEM_BASE & 0xFFFF),
                    a32::movt(12, MEM_BASE >> 16),
                    word,
                ]
            } else {
                vec![word]
            };
        }
    }
}

/// T32 `MOVW`/`MOVT Rd, #imm16` (T3 and T1; checked against LLVM in `t32_movw_movt_encodings`).
pub fn t32_mov16(top: bool, rd: u16, imm: u16) -> [u16; 2] {
    let hw0 = if top { 0xF2C0 } else { 0xF240 } | ((imm >> 11) & 1) << 10 | (imm >> 12);
    let hw1 = ((imm >> 8) & 7) << 12 | rd << 8 | (imm & 0xFF);
    [hw0, hw1]
}

fn t32_wide(hw0: u16) -> bool {
    matches!(hw0 >> 11, 0b11101..=0b11111)
}

/// One fuzzed T32 unit: an instruction (with the MOVW/MOVT pair before a load or store), or an IT instruction with
/// the instructions it covers.
fn t32_unit(rng: &mut Rng, addr: u32) -> Vec<u16> {
    if rng.chance(10) {
        if let Some(u) = t32_it_unit(rng, addr) {
            return u;
        }
    }
    let (halves, _) = t32_insn(rng, addr, ItState::NONE, true);
    halves
}

/// A T32 instruction valid at `addr` under `it`; with `allow_mem`, maybe a load or store with its MOVW/MOVT pair.
fn t32_insn(rng: &mut Rng, addr: u32, it: ItState, allow_mem: bool) -> (Vec<u16>, DecodedInsn) {
    loop {
        let r = rng.u32();
        let (hw0, hw1, mem) = match rng.below(100) {
            0..=35 => {
                let mut h = r as u16;
                if t32_wide(h) {
                    h &= 0xE7FF;
                }
                (h, 0, false)
            }
            36..=47 => (0xE800 | (r as u16 & 0x07FF), (r >> 16) as u16, false), // 32-bit integer, VFP
            48..=59 => (
                0xEE00 | (r as u16 & 0x00FF),
                (r >> 16) as u16 & 0xF1FF | 0x0A00,
                false,
            ), // VFP
            60..=69 => (0xF000 | (r as u16 & 0x0FFF), (r >> 16) as u16, false), // data processing, media
            70..=84 => (
                0xEF00 | (r as u16 & 0x00FF) | (r as u16 & 0x1000),
                (r >> 16) as u16,
                false,
            ), // ASIMD
            85..=89 if allow_mem => (0xF800 | (r as u16 & 0x01F0) | 12, (r >> 16) as u16, true),
            90..=93 if allow_mem => (0xF900 | (r as u16 & 0x00F0) | 12, (r >> 16) as u16, true),
            94..=96 if allow_mem => (0xE800 | (r as u16 & 0x01F0) | 12, (r >> 16) as u16, true),
            97..=99 if allow_mem => (0xEC00 | (r as u16 & 0x03F0) | 12, (r >> 16) as u16, true),
            _ => continue,
        };
        let at = if mem { addr + 8 } else { addr };
        let insn = decode_t32(hw0, hw1, at, it);
        if matches!(insn.op, Op::It { .. }) || !keep(&insn, mem) {
            continue;
        }
        let mut out = Vec::new();
        if mem {
            out.extend(t32_mov16(false, 12, (MEM_BASE & 0xFFFF) as u16));
            out.extend(t32_mov16(true, 12, (MEM_BASE >> 16) as u16));
        }
        out.push(hw0);
        if insn.width == 4 {
            out.push(hw1);
        }
        return (out, insn);
    }
}

/// `IT` and the one to four instructions it covers, or `None` when the random IT is not valid.
fn t32_it_unit(rng: &mut Rng, addr: u32) -> Option<Vec<u16>> {
    let firstcond = rng.below(14) as u16;
    let mask = (rng.below(15) + 1) as u16;
    let it_hw = 0xBF00 | firstcond << 4 | mask;
    let it_insn = decode_t32(it_hw, 0, addr, ItState::NONE);
    if !matches!(it_insn.op, Op::It { .. }) {
        return None;
    }
    let mut out = vec![it_hw];
    let mut it = next_it_state(&it_insn, ItState::NONE);
    let mut at = addr + 2;
    while it.in_it() {
        let (halves, insn) = t32_insn(rng, at, it, false);
        at += 2 * halves.len() as u32;
        out.extend(halves);
        it = next_it_state(&insn, it);
    }
    Some(out)
}

fn a32_case(rng: &mut Rng) -> (StateIn, Vec<Vec<u32>>) {
    let state = random_state(rng, false);
    let n = 1 + rng.below(12);
    let mut units = Vec::new();
    let mut addr = layout::CODE;
    for _ in 0..n {
        let u = a32_unit(rng, addr);
        addr += 4 * u.len() as u32;
        units.push(u);
    }
    (state, units)
}

fn t32_case(rng: &mut Rng) -> (StateIn, Vec<Vec<u16>>) {
    let state = random_state(rng, true);
    let n = 1 + rng.below(12);
    let mut units = Vec::new();
    let mut addr = layout::CODE;
    for _ in 0..n {
        let u = t32_unit(rng, addr);
        addr += 2 * u.len() as u32;
        units.push(u);
    }
    (state, units)
}

fn env_u64(name: &str) -> Option<u64> {
    let v = std::env::var(name).ok()?;
    let v = v.trim();
    let parsed = match v.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => v.parse(),
    };
    Some(parsed.unwrap_or_else(|_| panic!("{name}={v} is not a number")))
}

/// The seed: `ARM32_FUZZ_SEED`, or a fixed default so CI runs are reproducible run to run.
pub fn seed() -> u64 {
    env_u64("ARM32_FUZZ_SEED").unwrap_or(0x5EED_A32A_7332)
}

fn case_rng(seed: u64, isa: u64, index: u64) -> Rng {
    let mut r = Rng::new(seed ^ isa.wrapping_mul(0xA24B_AED4_963E_E407));
    for _ in 0..2 {
        r.next();
    }
    Rng::new(r.next() ^ index.wrapping_mul(0x9FB2_1C65_1E98_DF25))
}

/// The code of fuzz case `index` with `seed`, as the runners get it, for the pinned translation in `main.rs`.
pub fn generated_code(thumb: bool, seed: u64, index: u64) -> Vec<u8> {
    let mut rng = case_rng(seed, u64::from(thumb), index);
    if thumb {
        let (_, units) = t32_case(&mut rng);
        code_bytes(Code::T32(&units.concat()))
    } else {
        let (_, units) = a32_case(&mut rng);
        code_bytes(Code::A32(&units.concat()))
    }
}

/// Code with the units the shrink keeps.
fn flatten<T: Copy>(units: &[Vec<T>], keep: &[bool]) -> Vec<T> {
    units
        .iter()
        .zip(keep)
        .filter(|(_, k)| **k)
        .flat_map(|(u, _)| u.iter().copied())
        .collect()
}

/// Drops units, one at a time, while the case still fails; returns the failure of the smallest case.
fn shrink<T: Copy>(
    units: &[Vec<T>],
    first_failure: String,
    fails: &dyn Fn(&[T]) -> Option<String>,
) -> String {
    let mut keep = vec![true; units.len()];
    let mut last = first_failure;
    for i in 0..units.len() {
        keep[i] = false;
        if keep.iter().any(|k| *k) {
            if let Some(f) = fails(&flatten(units, &keep)) {
                last = f;
                continue;
            }
        }
        keep[i] = true;
    }
    last
}

/// The name of an operation, for the run summary.
fn kind(op: &Op) -> String {
    let d = format!("{op:?}");
    d.split([' ', '{', '(']).next().unwrap_or("").to_string()
}

/// Every instruction of a sequence: its address, its encoding (`hw0 | hw1 << 16` in T32) and its kind.
fn insns(code: Code<'_>) -> Vec<(u32, u32, String)> {
    decoded(code)
        .into_iter()
        .map(|(at, word, op)| (at, word, kind(&op)))
        .collect()
}

/// Every instruction of a sequence, decoded.
fn decoded(code: Code<'_>) -> Vec<(u32, u32, Op)> {
    match code {
        Code::A32(w) => w
            .iter()
            .enumerate()
            .map(|(i, &x)| {
                let at = layout::CODE + 4 * i as u32;
                (at, x, decode_a32(x, at).op)
            })
            .collect(),
        Code::T32(h) => {
            let mut out = Vec::new();
            let (mut i, mut it) = (0usize, ItState::NONE);
            while i < h.len() {
                let wide = t32_wide(h[i]);
                let hw1 = if wide {
                    h.get(i + 1).copied().unwrap_or(0)
                } else {
                    0
                };
                let at = layout::CODE + 2 * i as u32;
                let insn = decode_t32(h[i], hw1, at, it);
                it = next_it_state(&insn, it);
                out.push((at, u32::from(h[i]) | u32::from(hw1) << 16, insn.op));
                i += if wide { 2 } else { 1 };
            }
            out
        }
    }
}

/// What a fuzz run did, for its summary line.
#[derive(Default)]
struct Tally {
    run: usize,
    /// Early SIGILLs are recorded for diagnosis and fail the case.
    oracle_undefined: BTreeMap<String, usize>,
    undefined_words: BTreeSet<u32>,
    kinds: BTreeMap<String, usize>,
}

/// One instruction set's generator and how its code is held.
struct Isa<T: 'static> {
    name: &'static str,
    generate: fn(&mut Rng) -> (StateIn, Vec<Vec<T>>),
    code: for<'a> fn(&'a [T]) -> Code<'a>,
}

fn a32_code(w: &[u32]) -> Code<'_> {
    Code::A32(w)
}

fn t32_code(h: &[u16]) -> Code<'_> {
    Code::T32(h)
}

const A32_ISA: Isa<u32> = Isa {
    name: "A32",
    generate: a32_case,
    code: a32_code,
};

const T32_ISA: Isa<u16> = Isa {
    name: "T32",
    generate: t32_case,
    code: t32_code,
};

/// Run exactly one block per index. Preserve the original failure alongside the reduction.
fn fuzz_case<T: Copy>(
    isa: &Isa<T>,
    seed: u64,
    index: usize,
    qemu: Option<&Path>,
    tally: &Mutex<Tally>,
) -> Option<String> {
    let mut rng = case_rng(seed, u64::from(isa.name == "T32"), index as u64);
    let name = format!("fuzz {} seed {seed:#x} case {index}", isa.name);
    let (state, units) = (isa.generate)(&mut rng);
    let code = units.concat();
    let check = |c: &[T]| {
        let case = Case {
            name: &name,
            state: state.clone(),
            code: (isa.code)(c),
            page: &[],
            expected_miss: None,
            seeds: &[],
        };
        let result = three_way::check(&case, qemu)?;
        let closing = layout::CODE + std::mem::size_of_val(c) as u32;
        // Alignment faults can be expected, but an early Undefined or Fallback never is.
        if result.0.end != "Fault" && (result.0.end != "Undefined" || result.0.r[15] != closing) {
            return Err(three_way::Failure {
                text: format!(
                    "{name}: stopped early ({} at {:#x}, expected UDF at {closing:#x})\n{}",
                    result.0.end,
                    result.0.r[15],
                    three_way::reproducer(&case)
                ),
                regs: 0,
                oracle_undefined_at: None,
            });
        }
        Ok(result)
    };
    let failure = check(&code).err();
    if let Some(pc) = failure.as_ref().and_then(|f| f.oracle_undefined_at) {
        let mut t = tally.lock().unwrap();
        for (at, word, kind) in insns((isa.code)(&code)) {
            if at == pc {
                *t.oracle_undefined.entry(kind).or_default() += 1;
                t.undefined_words.insert(word);
            }
        }
    }
    {
        let mut t = tally.lock().unwrap();
        t.run += 1;
        for (_, _, k) in insns((isa.code)(&code)) {
            *t.kinds.entry(k).or_default() += 1;
        }
    }
    failure.map(|f| {
        let fails = |c: &[T]| check(c).err().map(|e| e.text);
        let reduced = shrink(&units, f.text.clone(), &fails);
        if f.text == reduced {
            reduced
        } else {
            format!("{}\nreduced failure:\n{reduced}", f.text)
        }
    })
}

/// Runs the fuzzer for one instruction set and returns every failure, shrunk.
pub fn run(thumb: bool, qemu: Option<&Path>) -> Vec<String> {
    if thumb {
        run_isa(&T32_ISA, qemu)
    } else {
        run_isa(&A32_ISA, qemu)
    }
}

fn run_isa<T: Copy + Sync>(isa: &Isa<T>, qemu: Option<&Path>) -> Vec<String> {
    let seed = seed();
    let cases = env_u64("ARM32_FUZZ_CASES").unwrap_or(5_000) as usize;
    let only = env_u64("ARM32_FUZZ_CASE");
    assert!(
        cases > 0 && only.is_none_or(|i| i < cases as u64),
        "invalid fuzz selection: index {only:?}, cases {cases}"
    );
    eprintln!("fuzz {}: seed {seed:#x}, {cases} cases", isa.name);
    let failures = Mutex::new(Vec::new());
    let tally = Mutex::new(Tally::default());
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(16);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= cases {
                        return;
                    }
                    if only.is_some_and(|o| o != i as u64) {
                        continue;
                    }
                    if let Some(f) = fuzz_case(isa, seed, i, qemu, &tally) {
                        failures.lock().unwrap().push(f);
                    }
                }
            });
        }
    });
    let t = tally.into_inner().unwrap();
    assert_eq!(t.run, if only.is_some() { 1 } else { cases });
    let list = |m: &BTreeMap<String, usize>| {
        let mut v: Vec<_> = m.iter().collect();
        v.sort_by(|a, b| b.1.cmp(a.1));
        v.iter()
            .map(|(k, n)| format!("{k} {n}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    eprintln!(
        "fuzz {}: {} cases run; {} early oracle SIGILLs \
         ({} distinct words: {}); {} operation kinds: {}",
        isa.name,
        t.run,
        t.oracle_undefined.values().sum::<usize>(),
        t.undefined_words.len(),
        list(&t.oracle_undefined),
        t.kinds.len(),
        list(&t.kinds)
    );
    // ARM32_FUZZ_UNDEF_OUT=<dir> writes those words, one per line, to check them against a disassembler.
    if let Some(dir) = std::env::var_os("ARM32_FUZZ_UNDEF_OUT") {
        let path = Path::new(&dir).join(format!("oracle-undefined-{}.txt", isa.name));
        let text: String = t
            .undefined_words
            .iter()
            .map(|w| format!("{w:08x}\n"))
            .collect();
        std::fs::write(&path, text).expect("write the UNDEFINED words");
    }
    failures.into_inner().unwrap()
}

#[test]
fn t32_movw_movt_encodings() {
    // From LLVM's assembler (armv8a, Thumb).
    assert_eq!(t32_mov16(false, 12, 0x0800), [0xF640, 0x0C00]); // movw r12, #0x800
    assert_eq!(t32_mov16(true, 12, 0x0005), [0xF2C0, 0x0C05]); // movt r12, #0x5
    assert_eq!(t32_mov16(false, 12, 0xF0F1), [0xF24F, 0x0CF1]); // movw r12, #0xf0f1
    assert_eq!(t32_mov16(true, 12, 0xABCD), [0xF6CA, 0x3CCD]); // movt r12, #0xabcd
}

/// The generators are deterministic and only emit what the decoder keeps.
#[test]
fn generators_are_deterministic() {
    for thumb in [false, true] {
        for i in 0..200 {
            let a = format!("{:?}", gen_case(thumb, 7, i));
            let b = format!("{:?}", gen_case(thumb, 7, i));
            assert_eq!(a, b);
        }
    }
}

/// Both generators emit every form that writes an address back, each with r12 as its base.
#[test]
fn generators_emit_writeback() {
    for thumb in [false, true] {
        let mut seen = BTreeSet::new();
        for i in 0..2_000 {
            let mut rng = case_rng(7, u64::from(thumb), i);
            let ops = if thumb {
                decoded(Code::T32(&t32_case(&mut rng).1.concat()))
            } else {
                decoded(Code::A32(&a32_case(&mut rng).1.concat()))
            };
            for (_, w, op) in ops {
                seen.insert(match op {
                    Op::Mem { addr, .. } | Op::MemDual { addr, .. }
                        if !thumb
                            && a32_extra_load_store(w)
                            && matches!(addr.offset, MemOffset::Reg { .. }) =>
                    {
                        "extra load or store by register"
                    }
                    Op::Mem { addr, .. } if !addr.index => match addr.offset {
                        MemOffset::Imm(_) => "post-indexed",
                        _ => "post-indexed by register",
                    },
                    Op::Mem { addr, .. } if addr.wback => "pre-indexed with writeback",
                    Op::MemDual { addr, .. } if addr.wback => "dual with writeback",
                    Op::MemMulti { wback: true, .. } => "multiple with writeback",
                    Op::FpMemMulti { wback: true, .. } => "VLDM/VSTM with writeback",
                    Op::VLdSt {
                        post: VPost::Size, ..
                    } => "VLD/VST by size",
                    Op::VLdSt {
                        post: VPost::Reg(_),
                        ..
                    } => "VLD/VST by register",
                    _ => continue,
                });
            }
        }
        let mut want = vec![
            "post-indexed",
            "pre-indexed with writeback",
            "dual with writeback",
            "multiple with writeback",
            "VLDM/VSTM with writeback",
            "VLD/VST by size",
            "VLD/VST by register",
        ];
        // T32 has no register offset with writeback
        if !thumb {
            want.push("post-indexed by register");
            want.push("extra load or store by register");
        }
        let missing: Vec<_> = want.iter().filter(|f| !seen.contains(*f)).collect();
        assert!(
            missing.is_empty(),
            "thumb {thumb}: never generated {missing:?}"
        );
    }
}

fn gen_case(thumb: bool, seed: u64, i: u64) -> (StateIn, Vec<u32>) {
    let mut rng = case_rng(seed, u64::from(thumb), i);
    if thumb {
        let (s, u) = t32_case(&mut rng);
        (s, u.into_iter().flatten().map(u32::from).collect())
    } else {
        let (s, u) = a32_case(&mut rng);
        (s, u.into_iter().flatten().collect())
    }
}
