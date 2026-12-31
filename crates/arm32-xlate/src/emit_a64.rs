// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Compact, zero-dependency AArch64 (A64) machine-code emitter with label fixups and range checking.
//!
//! Covers the integer, branch, memory (plain, `uxtw`, pair, acquire/release, exclusive, barrier), system, scalar FP
//! and Advanced SIMD encodings required by `codegen.rs` and `dispatch.rs`.

use core::fmt;
use std::collections::VecDeque;

/// General-purpose register number (`0..=31`). Register 31 is `XZR`/`WZR` or `SP` depending on instruction context.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Reg(pub u8);

impl Reg {
    #[inline]
    pub const fn idx(self) -> u32 {
        (self.0 & 31) as u32
    }
}

pub const X0: Reg = Reg(0);
pub const X1: Reg = Reg(1);
pub const X2: Reg = Reg(2);
pub const X3: Reg = Reg(3);
pub const X4: Reg = Reg(4);
pub const X5: Reg = Reg(5);
pub const X6: Reg = Reg(6);
pub const X7: Reg = Reg(7);
pub const X8: Reg = Reg(8);
pub const X9: Reg = Reg(9);
pub const X10: Reg = Reg(10);
pub const X11: Reg = Reg(11);
pub const X12: Reg = Reg(12);
pub const X13: Reg = Reg(13);
pub const X14: Reg = Reg(14);
pub const X15: Reg = Reg(15);
pub const X16: Reg = Reg(16);
pub const X17: Reg = Reg(17);
// x18 is reserved on Apple platforms (arm32.md §3.1) and intentionally omitted from named constants.
pub const X19: Reg = Reg(19);
pub const X20: Reg = Reg(20);
pub const X21: Reg = Reg(21);
pub const X22: Reg = Reg(22);
pub const X23: Reg = Reg(23);
pub const X24: Reg = Reg(24);
pub const X25: Reg = Reg(25);
pub const X26: Reg = Reg(26);
pub const X27: Reg = Reg(27);
pub const X28: Reg = Reg(28);
pub const X29: Reg = Reg(29);
pub const X30: Reg = Reg(30);
pub const XZR: Reg = Reg(31);
pub const SP: Reg = Reg(31);

pub const W0: Reg = Reg(0);
pub const W1: Reg = Reg(1);
pub const W2: Reg = Reg(2);
pub const W3: Reg = Reg(3);
pub const W4: Reg = Reg(4);
pub const W5: Reg = Reg(5);
pub const W6: Reg = Reg(6);
pub const W7: Reg = Reg(7);
pub const W8: Reg = Reg(8);
pub const W9: Reg = Reg(9);
pub const W10: Reg = Reg(10);
pub const W11: Reg = Reg(11);
pub const W12: Reg = Reg(12);
pub const W13: Reg = Reg(13);
pub const W14: Reg = Reg(14);
pub const W15: Reg = Reg(15);
pub const W16: Reg = Reg(16);
pub const W17: Reg = Reg(17);
pub const W19: Reg = Reg(19);
pub const W20: Reg = Reg(20);
pub const W21: Reg = Reg(21);
pub const W22: Reg = Reg(22);
pub const W23: Reg = Reg(23);
pub const W24: Reg = Reg(24);
pub const W25: Reg = Reg(25);
pub const W26: Reg = Reg(26);
pub const W27: Reg = Reg(27);
pub const W28: Reg = Reg(28);
pub const W29: Reg = Reg(29);
pub const W30: Reg = Reg(30);
pub const WZR: Reg = Reg(31);

/// SIMD / floating-point register (`0..=31`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VReg(pub u8);

impl VReg {
    #[inline]
    pub const fn idx(self) -> u32 {
        (self.0 & 31) as u32
    }
}

/// A64 condition code (bits 3:0 match AArch32 `Cond`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum Cond {
    Eq = 0,
    Ne = 1,
    Cs = 2,
    Cc = 3,
    Mi = 4,
    Pl = 5,
    Vs = 6,
    Vc = 7,
    Hi = 8,
    Ls = 9,
    Ge = 10,
    Lt = 11,
    Gt = 12,
    Le = 13,
    Al = 14,
}

impl Cond {
    pub const fn from_arm(c: arm32_core::Cond) -> Cond {
        match c {
            arm32_core::Cond::Eq => Cond::Eq,
            arm32_core::Cond::Ne => Cond::Ne,
            arm32_core::Cond::Cs => Cond::Cs,
            arm32_core::Cond::Cc => Cond::Cc,
            arm32_core::Cond::Mi => Cond::Mi,
            arm32_core::Cond::Pl => Cond::Pl,
            arm32_core::Cond::Vs => Cond::Vs,
            arm32_core::Cond::Vc => Cond::Vc,
            arm32_core::Cond::Hi => Cond::Hi,
            arm32_core::Cond::Ls => Cond::Ls,
            arm32_core::Cond::Ge => Cond::Ge,
            arm32_core::Cond::Lt => Cond::Lt,
            arm32_core::Cond::Gt => Cond::Gt,
            arm32_core::Cond::Le => Cond::Le,
            arm32_core::Cond::Al | arm32_core::Cond::Nv => Cond::Al,
        }
    }

    pub const fn invert(self) -> Cond {
        match self {
            Cond::Eq => Cond::Ne,
            Cond::Ne => Cond::Eq,
            Cond::Cs => Cond::Cc,
            Cond::Cc => Cond::Cs,
            Cond::Mi => Cond::Pl,
            Cond::Pl => Cond::Mi,
            Cond::Vs => Cond::Vc,
            Cond::Vc => Cond::Vs,
            Cond::Hi => Cond::Ls,
            Cond::Ls => Cond::Hi,
            Cond::Ge => Cond::Lt,
            Cond::Lt => Cond::Ge,
            Cond::Gt => Cond::Le,
            Cond::Le => Cond::Gt,
            Cond::Al => Cond::Al,
        }
    }
}

/// Shift kind for shifted-register ALU instructions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum Shift {
    Lsl = 0,
    Lsr = 1,
    Asr = 2,
}

/// System registers used by translated code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SysReg {
    /// `NZCV` (`op0=3, op1=3, CRn=4, CRm=2, op2=0`)
    Nzcv,
    /// `FPCR` (`op0=3, op1=3, CRn=4, CRm=4, op2=0`)
    Fpcr,
    /// `FPSR` (`op0=3, op1=3, CRn=4, CRm=4, op2=1`)
    Fpsr,
    /// `CNTVCT_EL0` (`op0=3, op1=3, CRn=14, CRm=0, op2=2`)
    CntvctEl0,
}

impl SysReg {
    const fn enc(self) -> u32 {
        match self {
            SysReg::Nzcv => (3 << 19) | (3 << 16) | (4 << 12) | (2 << 8),
            SysReg::Fpcr => (3 << 19) | (3 << 16) | (4 << 12) | (4 << 8),
            SysReg::Fpsr => (3 << 19) | (3 << 16) | (4 << 12) | (4 << 8) | (1 << 5),
            SysReg::CntvctEl0 => (3 << 19) | (3 << 16) | (14 << 12) | (2 << 5),
        }
    }
}

/// Vector register arrangement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Arr {
    B8,
    B16,
    H4,
    H8,
    S2,
    S4,
    D1,
    D2,
}

impl Arr {
    /// `(Q, size)` encoding bits for standard A64 vector ops.
    pub const fn q_size(self) -> (u32, u32) {
        match self {
            Arr::B8 => (0, 0),
            Arr::B16 => (1, 0),
            Arr::H4 => (0, 1),
            Arr::H8 => (1, 1),
            Arr::S2 => (0, 2),
            Arr::S4 => (1, 2),
            Arr::D1 => (0, 3),
            Arr::D2 => (1, 3),
        }
    }

    pub const fn is_q(self) -> bool {
        matches!(self, Arr::B16 | Arr::H8 | Arr::S4 | Arr::D2)
    }

    /// Lane size in bytes.
    pub const fn elem_bytes(self) -> u32 {
        match self {
            Arr::B8 | Arr::B16 => 1,
            Arr::H4 | Arr::H8 => 2,
            Arr::S2 | Arr::S4 => 4,
            Arr::D1 | Arr::D2 => 8,
        }
    }
}

/// A branch/adr target label managed by [`Emitter`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Label(usize);

#[derive(Clone, Copy, Debug)]
enum FixupKind {
    B26,
    B19,
    Tbz14,
    Adr21,
}

/// Reach of each branch form, in bytes: a target at `here + d` is reachable when `-REACH <= d < REACH`.
const REACH_B26: i64 = 1 << 27;
const REACH_B19: i64 = 1 << 20;
const REACH_ADR: i64 = 1 << 20;

impl FixupKind {
    /// The queue of [`Emitter::open`] that holds this kind: one per reach.
    const fn queue(self) -> usize {
        match self {
            FixupKind::B26 => 0,
            FixupKind::B19 | FixupKind::Adr21 => 1,
            FixupKind::Tbz14 => 2,
        }
    }

    const fn reach(self) -> i64 {
        match self {
            FixupKind::B26 => REACH_B26,
            FixupKind::B19 => REACH_B19,
            FixupKind::Tbz14 => 1 << 15,
            FixupKind::Adr21 => REACH_ADR,
        }
    }
}

/// A veneer placed by [`Emitter::island`]: a `B` to `target`, at byte offset `offset`, that one or more
/// out-of-reach forward branches or `ADR`s now aim at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Veneer {
    pub offset: usize,
    pub target: Label,
}

#[derive(Clone, Copy, Debug)]
struct Fixup {
    word_idx: usize,
    label: Label,
    kind: FixupKind,
}

/// Errors produced when finalizing emitted code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EmitError {
    UnboundLabel(usize),
    OutOfRange {
        word_idx: usize,
        offset_bytes: i64,
        kind: &'static str,
    },
    BadImmediate(&'static str),
}

impl fmt::Display for EmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EmitError::UnboundLabel(id) => write!(f, "unbound label {id}"),
            EmitError::OutOfRange {
                word_idx,
                offset_bytes,
                kind,
            } => write!(
                f,
                "{kind} at word {word_idx}: offset {offset_bytes} out of range"
            ),
            EmitError::BadImmediate(msg) => write!(f, "bad immediate: {msg}"),
        }
    }
}

impl std::error::Error for EmitError {}

/// Encodes an AArch64 logical immediate (`N:immr:imms`). Returns `None` if `value` is not representable.
pub fn encode_logical_imm(value: u64, sf: bool) -> Option<(u32, u32, u32)> {
    let reg_bits = if sf { 64u32 } else { 32u32 };
    let val = if sf {
        value
    } else {
        (value & 0xFFFF_FFFF) | ((value & 0xFFFF_FFFF) << 32)
    };
    if val == 0 || val == u64::MAX {
        return None;
    }
    let mut elem_size = 64u32;
    while elem_size > 2 {
        let half = elem_size / 2;
        let mask = (1u64 << half) - 1;
        if (val & mask) == ((val >> half) & mask) {
            elem_size = half;
        } else {
            break;
        }
    }
    let mask = if elem_size == 64 {
        u64::MAX
    } else {
        (1u64 << elem_size) - 1
    };
    let mut elem = val & mask;
    let mut rot = 0u32;
    // Rotate until bit 0 is 1 and MSB is 0 (so run of 1s starts at bit 0).
    let is_canonical = |e: u64| (e & 1) == 1 && (e >> (elem_size - 1)) == 0;
    while !is_canonical(elem) {
        rot += 1;
        if rot >= elem_size {
            return None;
        }
        elem = ((elem >> 1) | ((elem & 1) << (elem_size - 1))) & mask;
    }
    // `elem` must be a contiguous run of `ones` ones in its low bits.
    let ones = elem.count_ones();
    let expected = if ones == 64 {
        u64::MAX
    } else {
        (1u64 << ones) - 1
    };
    if elem != expected || ones == 0 || ones == elem_size {
        return None;
    }
    if !sf && elem_size > reg_bits {
        return None;
    }
    let n = u32::from(elem_size == 64);
    let immr = (elem_size - rot) & (elem_size - 1);
    let imms = ((!((elem_size * 2).wrapping_sub(1))) & 0x3F) | (ones - 1);
    Some((n, immr, imms))
}

#[inline]
const fn sf_bit(sf: bool) -> u32 {
    if sf { 1 << 31 } else { 0 }
}

/// AArch64 machine-code buffer with label fixups.
#[derive(Clone, Debug, Default)]
pub struct Emitter {
    words: Vec<u32>,
    labels: Vec<Option<usize>>,
    fixups: Vec<Fixup>,
    /// Indices into `fixups` of forward fixups, one queue per reach, in the order they were emitted. Within a queue
    /// the oldest runs out of reach first, so an island only looks at the front. A fixup whose label has since been
    /// bound leaves its queue when it reaches the front.
    open: [VecDeque<usize>; 3],
    /// How many fixups in `open` still aim at an unbound label.
    open_count: usize,
    /// Per label, how many fixups in `open` aim at it while it is unbound.
    open_at: Vec<u32>,
}

impl Emitter {
    pub fn new() -> Emitter {
        Emitter::default()
    }

    /// Current offset in bytes from the start of the buffer.
    #[inline]
    pub fn offset_bytes(&self) -> usize {
        self.words.len() * 4
    }

    /// Current instruction index (word offset).
    #[inline]
    pub fn word_len(&self) -> usize {
        self.words.len()
    }

    /// Raw emitted words so far.
    #[inline]
    pub fn words(&self) -> &[u32] {
        &self.words
    }

    #[inline]
    pub fn emit(&mut self, word: u32) {
        self.words.push(word);
    }

    /// Allocates a new unbound label.
    pub fn new_label(&mut self) -> Label {
        let id = self.labels.len();
        self.labels.push(None);
        self.open_at.push(0);
        Label(id)
    }

    fn push_fixup(&mut self, fx: Fixup) {
        if self.labels[fx.label.0].is_none() {
            self.open[fx.kind.queue()].push_back(self.fixups.len());
            self.open_count += 1;
            self.open_at[fx.label.0] += 1;
        }
        self.fixups.push(fx);
    }

    /// The byte offset `label` is bound to, if it is bound yet.
    pub fn label_offset(&self, label: Label) -> Option<usize> {
        self.labels[label.0].map(|w| w * 4)
    }

    /// The byte distance from the current offset back to a bound `label` (`None` while unbound).
    fn back_distance(&self, label: Label) -> Option<i64> {
        self.labels[label.0].map(|w| (w as i64 - self.words.len() as i64) * 4)
    }

    /// Places veneers for forward fixups that could fall out of reach before the next island (arm32.md §6.3). Call it
    /// only where at most `reserve_bytes` are emitted before the next call or [`Emitter::finish`]. Emits nothing
    /// when no fixup is at risk; otherwise a `B` over the island, then one veneer `B label` per label at risk, each
    /// itself a forward fixup that a later island may relay again (so B's ±128 MiB chains). A veneer needs no
    /// register: `B.cond`, `CBZ`/`CBNZ` and `B` reach it and branch on, and an `ADR` takes its address, which
    /// branches on to the label when used as a return address. Returns the veneers placed.
    pub fn island(&mut self, reserve_bytes: usize) -> Vec<Veneer> {
        let here = self.words.len() as i64;
        let reserve = reserve_bytes as i64;
        // Worst case: the island holds one veneer per open fixup, plus the branch over it.
        let island_max = 4 * (self.open_count as i64 + 1);
        let mut at_risk: Vec<usize> = Vec::new();
        for queue in &mut self.open {
            while let Some(&i) = queue.front() {
                let fx = &self.fixups[i];
                if self.labels[fx.label.0].is_some() {
                    queue.pop_front();
                    continue;
                }
                let worst = (here - fx.word_idx as i64) * 4 + island_max + reserve;
                if worst < fx.kind.reach() {
                    break;
                }
                at_risk.push(i);
                queue.pop_front();
            }
        }
        if at_risk.is_empty() {
            return Vec::new();
        }
        // The veneers go in the order the fixups were emitted, whatever their queue.
        at_risk.sort_unstable();
        let mut targets: Vec<Label> = Vec::new();
        for &i in &at_risk {
            let label = self.fixups[i].label;
            if !targets.contains(&label) {
                targets.push(label);
            }
        }
        let over = self.new_label();
        self.b(over);
        let mut veneers = Vec::with_capacity(targets.len());
        let mut relay = Vec::with_capacity(targets.len());
        for &target in &targets {
            let l = self.new_label();
            self.bind(l);
            veneers.push(Veneer {
                offset: self.offset_bytes(),
                target,
            });
            relay.push((target, l));
            self.b(target);
        }
        for i in at_risk {
            let fx = &mut self.fixups[i];
            self.open_at[fx.label.0] -= 1;
            self.open_count -= 1;
            fx.label = relay.iter().find(|(t, _)| *t == fx.label).expect("relay").1;
        }
        self.bind(over);
        veneers
    }

    /// Binds `label` to the current offset.
    pub fn bind(&mut self, label: Label) {
        debug_assert!(self.labels[label.0].is_none(), "label bound twice");
        self.labels[label.0] = Some(self.words.len());
        self.open_count -= self.open_at[label.0] as usize;
        self.open_at[label.0] = 0;
    }

    /// Aligns the buffer to `align_bytes` (power of two, multiple of 4) using NOPs.
    pub fn align_nop(&mut self, align_bytes: usize) {
        debug_assert!(align_bytes.is_power_of_two() && align_bytes >= 4);
        while self.offset_bytes() % align_bytes != 0 {
            self.nop();
        }
    }

    /// Aligns the buffer to `align_bytes` (power of two, multiple of 4) using zero words.
    pub fn align_zero(&mut self, align_bytes: usize) {
        debug_assert!(align_bytes.is_power_of_two() && align_bytes >= 4);
        while self.offset_bytes() % align_bytes != 0 {
            self.emit(0);
        }
    }

    /// Resolves all label fixups and returns little-endian machine code bytes.
    pub fn finish(mut self) -> Result<Vec<u8>, EmitError> {
        for fx in self.fixups {
            let target = self.labels[fx.label.0].ok_or(EmitError::UnboundLabel(fx.label.0))?;
            let off_bytes = (target as i64 - fx.word_idx as i64) * 4;
            let w = &mut self.words[fx.word_idx];
            match fx.kind {
                FixupKind::B26 => {
                    let imm26 = off_bytes >> 2;
                    if !(-(1 << 25)..(1 << 25)).contains(&imm26) {
                        return Err(EmitError::OutOfRange {
                            word_idx: fx.word_idx,
                            offset_bytes: off_bytes,
                            kind: "B/BL",
                        });
                    }
                    *w = (*w & 0xFC00_0000) | ((imm26 as u32) & 0x03FF_FFFF);
                }
                FixupKind::B19 => {
                    let imm19 = off_bytes >> 2;
                    if !(-(1 << 18)..(1 << 18)).contains(&imm19) {
                        return Err(EmitError::OutOfRange {
                            word_idx: fx.word_idx,
                            offset_bytes: off_bytes,
                            kind: "B.cond/CBZ/CBNZ",
                        });
                    }
                    *w = (*w & 0xFF00_001F) | (((imm19 as u32) & 0x0007_FFFF) << 5);
                }
                FixupKind::Tbz14 => {
                    let imm14 = off_bytes >> 2;
                    if !(-(1 << 13)..(1 << 13)).contains(&imm14) {
                        return Err(EmitError::OutOfRange {
                            word_idx: fx.word_idx,
                            offset_bytes: off_bytes,
                            kind: "TBZ/TBNZ",
                        });
                    }
                    *w = (*w & 0xFFF8_001F) | (((imm14 as u32) & 0x3FFF) << 5);
                }
                FixupKind::Adr21 => {
                    if !(-(1 << 20)..(1 << 20)).contains(&off_bytes) {
                        return Err(EmitError::OutOfRange {
                            word_idx: fx.word_idx,
                            offset_bytes: off_bytes,
                            kind: "ADR",
                        });
                    }
                    let u = off_bytes as u32;
                    let immlo = u & 0x3;
                    let immhi = (u >> 2) & 0x0007_FFFF;
                    *w = (*w & 0x9F00_001F) | (immlo << 29) | (immhi << 5);
                }
            }
        }
        let mut out = Vec::with_capacity(self.words.len() * 4);
        for w in self.words {
            out.extend_from_slice(&w.to_le_bytes());
        }
        Ok(out)
    }

    // ---- Move immediates ----

    pub fn movz(&mut self, sf: bool, rd: Reg, imm16: u16, shift: u32) {
        debug_assert!(shift % 16 == 0 && shift <= if sf { 48 } else { 16 });
        let hw = (shift / 16) & 3;
        self.emit(sf_bit(sf) | 0x5280_0000 | (hw << 21) | (u32::from(imm16) << 5) | rd.idx());
    }

    pub fn movn(&mut self, sf: bool, rd: Reg, imm16: u16, shift: u32) {
        debug_assert!(shift % 16 == 0 && shift <= if sf { 48 } else { 16 });
        let hw = (shift / 16) & 3;
        self.emit(sf_bit(sf) | 0x1280_0000 | (hw << 21) | (u32::from(imm16) << 5) | rd.idx());
    }

    pub fn movk(&mut self, sf: bool, rd: Reg, imm16: u16, shift: u32) {
        debug_assert!(shift % 16 == 0 && shift <= if sf { 48 } else { 16 });
        let hw = (shift / 16) & 3;
        self.emit(sf_bit(sf) | 0x7280_0000 | (hw << 21) | (u32::from(imm16) << 5) | rd.idx());
    }

    /// Loads any 32-bit immediate into `wRd` (zero-extending into `xRd`).
    pub fn mov_imm32(&mut self, rd: Reg, imm: u32) {
        let lo = imm as u16;
        let hi = (imm >> 16) as u16;
        if hi == 0 {
            self.movz(false, rd, lo, 0);
        } else if lo == 0 {
            self.movz(false, rd, hi, 16);
        } else if hi == 0xFFFF {
            self.movn(false, rd, !lo, 0);
        } else if lo == 0xFFFF {
            self.movn(false, rd, !hi, 16);
        } else {
            self.movz(false, rd, lo, 0);
            self.movk(false, rd, hi, 16);
        }
    }

    /// Loads any 64-bit immediate into `xRd`.
    pub fn mov_imm64(&mut self, rd: Reg, imm: u64) {
        if imm <= u32::MAX as u64 {
            self.mov_imm32(rd, imm as u32);
            return;
        }
        let chunks = [
            imm as u16,
            (imm >> 16) as u16,
            (imm >> 32) as u16,
            (imm >> 48) as u16,
        ];
        let mut first = true;
        for (i, &c) in chunks.iter().enumerate() {
            if c == 0 {
                continue;
            }
            if first {
                self.movz(true, rd, c, (i * 16) as u32);
                first = false;
            } else {
                self.movk(true, rd, c, (i * 16) as u32);
            }
        }
        if first {
            self.movz(true, rd, 0, 0);
        }
    }

    /// `MOV Rd, Rn` (`ORR Rd, ZR, Rn`).
    pub fn mov_reg(&mut self, sf: bool, rd: Reg, rn: Reg) {
        self.orr_shifted(sf, rd, XZR, rn, Shift::Lsl, 0);
    }

    // ---- Add/Sub immediate ----

    #[allow(clippy::too_many_arguments)]
    fn add_sub_imm(&mut self, sf: bool, op: u32, s: bool, rd: Reg, rn: Reg, imm12: u32, sh: bool) {
        debug_assert!(imm12 < (1 << 12));
        let w = sf_bit(sf)
            | (op << 30)
            | (u32::from(s) << 29)
            | 0x1100_0000
            | (u32::from(sh) << 22)
            | (imm12 << 10)
            | (rn.idx() << 5)
            | rd.idx();
        self.emit(w);
    }

    pub fn add_imm(&mut self, sf: bool, rd: Reg, rn: Reg, imm12: u32) {
        self.add_sub_imm(sf, 0, false, rd, rn, imm12, false);
    }

    pub fn add_imm_lsl12(&mut self, sf: bool, rd: Reg, rn: Reg, imm12: u32) {
        self.add_sub_imm(sf, 0, false, rd, rn, imm12, true);
    }

    pub fn adds_imm(&mut self, sf: bool, rd: Reg, rn: Reg, imm12: u32) {
        self.add_sub_imm(sf, 0, true, rd, rn, imm12, false);
    }

    pub fn sub_imm(&mut self, sf: bool, rd: Reg, rn: Reg, imm12: u32) {
        self.add_sub_imm(sf, 1, false, rd, rn, imm12, false);
    }

    pub fn subs_imm(&mut self, sf: bool, rd: Reg, rn: Reg, imm12: u32) {
        self.add_sub_imm(sf, 1, true, rd, rn, imm12, false);
    }

    pub fn cmp_imm(&mut self, sf: bool, rn: Reg, imm12: u32) {
        self.subs_imm(sf, XZR, rn, imm12);
    }

    // ---- Add/Sub shifted & extended register ----

    #[allow(clippy::too_many_arguments)]
    fn add_sub_shifted(
        &mut self,
        sf: bool,
        op: u32,
        s: bool,
        rd: Reg,
        rn: Reg,
        rm: Reg,
        shift: Shift,
        imm6: u32,
    ) {
        debug_assert!(imm6 < if sf { 64 } else { 32 });
        let w = sf_bit(sf)
            | (op << 30)
            | (u32::from(s) << 29)
            | 0x0B00_0000
            | ((shift as u32) << 22)
            | (rm.idx() << 16)
            | (imm6 << 10)
            | (rn.idx() << 5)
            | rd.idx();
        self.emit(w);
    }

    pub fn add_shifted(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, shift: Shift, amount: u32) {
        self.add_sub_shifted(sf, 0, false, rd, rn, rm, shift, amount);
    }

    pub fn adds_shifted(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, shift: Shift, amount: u32) {
        self.add_sub_shifted(sf, 0, true, rd, rn, rm, shift, amount);
    }

    pub fn sub_shifted(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, shift: Shift, amount: u32) {
        self.add_sub_shifted(sf, 1, false, rd, rn, rm, shift, amount);
    }

    pub fn subs_shifted(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, shift: Shift, amount: u32) {
        self.add_sub_shifted(sf, 1, true, rd, rn, rm, shift, amount);
    }

    pub fn add_reg(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg) {
        self.add_shifted(sf, rd, rn, rm, Shift::Lsl, 0);
    }

    pub fn sub_reg(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg) {
        self.sub_shifted(sf, rd, rn, rm, Shift::Lsl, 0);
    }

    pub fn cmp_reg(&mut self, sf: bool, rn: Reg, rm: Reg) {
        self.subs_shifted(sf, XZR, rn, rm, Shift::Lsl, 0);
    }

    /// `ADD xRd, xRn, wRm, UXTW #shift` (32-bit zero-extended guest address formation).
    pub fn add_uxtw(&mut self, rd: Reg, rn: Reg, rm: Reg, shift: u32) {
        debug_assert!(shift <= 4);
        let w = 0x8B20_4000 | (rm.idx() << 16) | (shift << 10) | (rn.idx() << 5) | rd.idx();
        self.emit(w);
    }

    // ---- Add/Sub with carry ----

    fn adc_sbc(&mut self, sf: bool, op: u32, s: bool, rd: Reg, rn: Reg, rm: Reg) {
        let w = sf_bit(sf)
            | (op << 30)
            | (u32::from(s) << 29)
            | 0x1A00_0000
            | (rm.idx() << 16)
            | (rn.idx() << 5)
            | rd.idx();
        self.emit(w);
    }

    pub fn adc(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg) {
        self.adc_sbc(sf, 0, false, rd, rn, rm);
    }

    pub fn adcs(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg) {
        self.adc_sbc(sf, 0, true, rd, rn, rm);
    }

    pub fn sbc(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg) {
        self.adc_sbc(sf, 1, false, rd, rn, rm);
    }

    pub fn sbcs(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg) {
        self.adc_sbc(sf, 1, true, rd, rn, rm);
    }

    // ---- Logical shifted register & logical immediate ----

    #[allow(clippy::too_many_arguments)]
    fn logical_shifted(
        &mut self,
        sf: bool,
        opc: u32,
        n: bool,
        rd: Reg,
        rn: Reg,
        rm: Reg,
        shift: Shift,
        imm6: u32,
    ) {
        debug_assert!(imm6 < if sf { 64 } else { 32 });
        let w = sf_bit(sf)
            | (opc << 29)
            | 0x0A00_0000
            | ((shift as u32) << 22)
            | (u32::from(n) << 21)
            | (rm.idx() << 16)
            | (imm6 << 10)
            | (rn.idx() << 5)
            | rd.idx();
        self.emit(w);
    }

    pub fn and_shifted(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, shift: Shift, amount: u32) {
        self.logical_shifted(sf, 0, false, rd, rn, rm, shift, amount);
    }

    pub fn bic_shifted(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, shift: Shift, amount: u32) {
        self.logical_shifted(sf, 0, true, rd, rn, rm, shift, amount);
    }

    pub fn orr_shifted(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, shift: Shift, amount: u32) {
        self.logical_shifted(sf, 1, false, rd, rn, rm, shift, amount);
    }

    pub fn orn_shifted(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, shift: Shift, amount: u32) {
        self.logical_shifted(sf, 1, true, rd, rn, rm, shift, amount);
    }

    pub fn eor_shifted(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, shift: Shift, amount: u32) {
        self.logical_shifted(sf, 2, false, rd, rn, rm, shift, amount);
    }

    pub fn eon_shifted(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, shift: Shift, amount: u32) {
        self.logical_shifted(sf, 2, true, rd, rn, rm, shift, amount);
    }

    pub fn ands_shifted(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, shift: Shift, amount: u32) {
        self.logical_shifted(sf, 3, false, rd, rn, rm, shift, amount);
    }

    pub fn bics_shifted(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, shift: Shift, amount: u32) {
        self.logical_shifted(sf, 3, true, rd, rn, rm, shift, amount);
    }

    pub fn mvn(&mut self, sf: bool, rd: Reg, rm: Reg) {
        self.orn_shifted(sf, rd, XZR, rm, Shift::Lsl, 0);
    }

    fn logical_imm(
        &mut self,
        sf: bool,
        opc: u32,
        rd: Reg,
        rn: Reg,
        imm: u64,
    ) -> Result<(), EmitError> {
        let (n, immr, imms) =
            encode_logical_imm(imm, sf).ok_or(EmitError::BadImmediate("logical immediate"))?;
        let w = sf_bit(sf)
            | (opc << 29)
            | 0x1200_0000
            | (n << 22)
            | (immr << 16)
            | (imms << 10)
            | (rn.idx() << 5)
            | rd.idx();
        self.emit(w);
        Ok(())
    }

    pub fn and_imm(&mut self, sf: bool, rd: Reg, rn: Reg, imm: u64) -> Result<(), EmitError> {
        self.logical_imm(sf, 0, rd, rn, imm)
    }

    pub fn orr_imm(&mut self, sf: bool, rd: Reg, rn: Reg, imm: u64) -> Result<(), EmitError> {
        self.logical_imm(sf, 1, rd, rn, imm)
    }

    pub fn eor_imm(&mut self, sf: bool, rd: Reg, rn: Reg, imm: u64) -> Result<(), EmitError> {
        self.logical_imm(sf, 2, rd, rn, imm)
    }

    pub fn ands_imm(&mut self, sf: bool, rd: Reg, rn: Reg, imm: u64) -> Result<(), EmitError> {
        self.logical_imm(sf, 3, rd, rn, imm)
    }

    // ---- Bitfield / Extract / Shifts ----

    fn bitfield(&mut self, sf: bool, opc: u32, rd: Reg, rn: Reg, immr: u32, imms: u32) {
        let n = u32::from(sf);
        let w = sf_bit(sf)
            | (opc << 29)
            | 0x1300_0000
            | (n << 22)
            | ((immr & 0x3F) << 16)
            | ((imms & 0x3F) << 10)
            | (rn.idx() << 5)
            | rd.idx();
        self.emit(w);
    }

    pub fn sbfm(&mut self, sf: bool, rd: Reg, rn: Reg, immr: u32, imms: u32) {
        self.bitfield(sf, 0, rd, rn, immr, imms);
    }

    pub fn bfm(&mut self, sf: bool, rd: Reg, rn: Reg, immr: u32, imms: u32) {
        self.bitfield(sf, 1, rd, rn, immr, imms);
    }

    pub fn ubfm(&mut self, sf: bool, rd: Reg, rn: Reg, immr: u32, imms: u32) {
        self.bitfield(sf, 2, rd, rn, immr, imms);
    }

    pub fn lsl_imm(&mut self, sf: bool, rd: Reg, rn: Reg, shift: u32) {
        let bits = if sf { 64 } else { 32 };
        debug_assert!(shift < bits);
        self.ubfm(sf, rd, rn, (bits - shift) % bits, bits - 1 - shift);
    }

    pub fn lsr_imm(&mut self, sf: bool, rd: Reg, rn: Reg, shift: u32) {
        let bits = if sf { 64 } else { 32 };
        debug_assert!(shift < bits);
        self.ubfm(sf, rd, rn, shift, bits - 1);
    }

    pub fn asr_imm(&mut self, sf: bool, rd: Reg, rn: Reg, shift: u32) {
        let bits = if sf { 64 } else { 32 };
        debug_assert!(shift < bits);
        self.sbfm(sf, rd, rn, shift, bits - 1);
    }

    pub fn extr(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, lsb: u32) {
        let n = u32::from(sf);
        let w = sf_bit(sf)
            | 0x1380_0000
            | (n << 22)
            | (rm.idx() << 16)
            | ((lsb & 0x3F) << 10)
            | (rn.idx() << 5)
            | rd.idx();
        self.emit(w);
    }

    pub fn ror_imm(&mut self, sf: bool, rd: Reg, rn: Reg, shift: u32) {
        self.extr(sf, rd, rn, rn, shift);
    }

    // ---- Data-processing (2 source / 1 source) ----

    fn dp2(&mut self, sf: bool, opcode: u32, rd: Reg, rn: Reg, rm: Reg) {
        let w = sf_bit(sf)
            | 0x1AC0_0000
            | (rm.idx() << 16)
            | (opcode << 10)
            | (rn.idx() << 5)
            | rd.idx();
        self.emit(w);
    }

    pub fn udiv(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg) {
        self.dp2(sf, 2, rd, rn, rm);
    }

    pub fn sdiv(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg) {
        self.dp2(sf, 3, rd, rn, rm);
    }

    pub fn lslv(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg) {
        self.dp2(sf, 8, rd, rn, rm);
    }

    pub fn lsrv(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg) {
        self.dp2(sf, 9, rd, rn, rm);
    }

    pub fn asrv(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg) {
        self.dp2(sf, 10, rd, rn, rm);
    }

    pub fn rorv(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg) {
        self.dp2(sf, 11, rd, rn, rm);
    }

    fn dp1(&mut self, sf: bool, opcode: u32, rd: Reg, rn: Reg) {
        let w = sf_bit(sf) | 0x5AC0_0000 | (opcode << 10) | (rn.idx() << 5) | rd.idx();
        self.emit(w);
    }

    pub fn rbit(&mut self, sf: bool, rd: Reg, rn: Reg) {
        self.dp1(sf, 0, rd, rn);
    }

    pub fn rev16(&mut self, sf: bool, rd: Reg, rn: Reg) {
        self.dp1(sf, 1, rd, rn);
    }

    pub fn rev(&mut self, sf: bool, rd: Reg, rn: Reg) {
        self.dp1(sf, if sf { 3 } else { 2 }, rd, rn);
    }

    pub fn rev32(&mut self, rd: Reg, rn: Reg) {
        self.dp1(true, 2, rd, rn);
    }

    pub fn clz(&mut self, sf: bool, rd: Reg, rn: Reg) {
        self.dp1(sf, 4, rd, rn);
    }

    // ---- Multiply (3 source) ----

    pub fn madd(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, ra: Reg) {
        self.emit(
            sf_bit(sf)
                | 0x1B00_0000
                | (rm.idx() << 16)
                | (ra.idx() << 10)
                | (rn.idx() << 5)
                | rd.idx(),
        );
    }

    pub fn msub(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, ra: Reg) {
        self.emit(
            sf_bit(sf)
                | 0x1B00_8000
                | (rm.idx() << 16)
                | (ra.idx() << 10)
                | (rn.idx() << 5)
                | rd.idx(),
        );
    }

    pub fn mul(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg) {
        self.madd(sf, rd, rn, rm, XZR);
    }

    pub fn smaddl(&mut self, rd: Reg, rn: Reg, rm: Reg, ra: Reg) {
        self.emit(0x9B20_0000 | (rm.idx() << 16) | (ra.idx() << 10) | (rn.idx() << 5) | rd.idx());
    }

    pub fn umaddl(&mut self, rd: Reg, rn: Reg, rm: Reg, ra: Reg) {
        self.emit(0x9BA0_0000 | (rm.idx() << 16) | (ra.idx() << 10) | (rn.idx() << 5) | rd.idx());
    }

    pub fn smulh(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit(0x9B40_7C00 | (rm.idx() << 16) | (rn.idx() << 5) | rd.idx());
    }

    pub fn umulh(&mut self, rd: Reg, rn: Reg, rm: Reg) {
        self.emit(0x9BC0_7C00 | (rm.idx() << 16) | (rn.idx() << 5) | rd.idx());
    }

    // ---- Conditional select ----

    #[allow(clippy::too_many_arguments)]
    fn cond_select(&mut self, sf: bool, op: u32, op2: u32, rd: Reg, rn: Reg, rm: Reg, cond: Cond) {
        let w = sf_bit(sf)
            | (op << 30)
            | 0x1A80_0000
            | (rm.idx() << 16)
            | ((cond as u32) << 12)
            | (op2 << 10)
            | (rn.idx() << 5)
            | rd.idx();
        self.emit(w);
    }

    pub fn csel(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, cond: Cond) {
        self.cond_select(sf, 0, 0, rd, rn, rm, cond);
    }

    pub fn csinc(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, cond: Cond) {
        self.cond_select(sf, 0, 1, rd, rn, rm, cond);
    }

    pub fn csinv(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, cond: Cond) {
        self.cond_select(sf, 1, 0, rd, rn, rm, cond);
    }

    pub fn csneg(&mut self, sf: bool, rd: Reg, rn: Reg, rm: Reg, cond: Cond) {
        self.cond_select(sf, 1, 1, rd, rn, rm, cond);
    }

    pub fn cset(&mut self, sf: bool, rd: Reg, cond: Cond) {
        self.csinc(sf, rd, XZR, XZR, cond.invert());
    }

    // ---- Branches & PC-relative ----

    pub fn b(&mut self, target: Label) {
        let word_idx = self.words.len();
        self.emit(0x1400_0000);
        self.push_fixup(Fixup {
            word_idx,
            label: target,
            kind: FixupKind::B26,
        });
    }

    pub fn bl(&mut self, target: Label) {
        let word_idx = self.words.len();
        self.emit(0x9400_0000);
        self.push_fixup(Fixup {
            word_idx,
            label: target,
            kind: FixupKind::B26,
        });
    }

    /// `B.cond`. A bound target beyond ±1 MiB becomes `B.!cond +8; B target`.
    pub fn b_cond(&mut self, cond: Cond, target: Label) {
        if self.back_distance(target).is_some_and(|d| d < -REACH_B19) {
            if cond != Cond::Al {
                self.emit(0x5400_0040 | (cond.invert() as u32));
            }
            self.b(target);
            return;
        }
        let word_idx = self.words.len();
        self.emit(0x5400_0000 | (cond as u32));
        self.push_fixup(Fixup {
            word_idx,
            label: target,
            kind: FixupKind::B19,
        });
    }

    /// `CBZ`. A bound target beyond ±1 MiB becomes `CBNZ +8; B target`.
    pub fn cbz(&mut self, sf: bool, rt: Reg, target: Label) {
        if self.back_distance(target).is_some_and(|d| d < -REACH_B19) {
            self.emit(sf_bit(sf) | 0x3500_0040 | rt.idx());
            self.b(target);
            return;
        }
        let word_idx = self.words.len();
        self.emit(sf_bit(sf) | 0x3400_0000 | rt.idx());
        self.push_fixup(Fixup {
            word_idx,
            label: target,
            kind: FixupKind::B19,
        });
    }

    /// `CBNZ`. A bound target beyond ±1 MiB becomes `CBZ +8; B target`.
    pub fn cbnz(&mut self, sf: bool, rt: Reg, target: Label) {
        if self.back_distance(target).is_some_and(|d| d < -REACH_B19) {
            self.emit(sf_bit(sf) | 0x3400_0040 | rt.idx());
            self.b(target);
            return;
        }
        let word_idx = self.words.len();
        self.emit(sf_bit(sf) | 0x3500_0000 | rt.idx());
        self.push_fixup(Fixup {
            word_idx,
            label: target,
            kind: FixupKind::B19,
        });
    }

    pub fn tbz(&mut self, rt: Reg, bit: u32, target: Label) {
        debug_assert!(bit < 64);
        let word_idx = self.words.len();
        let b5 = (bit >> 5) & 1;
        let b40 = bit & 31;
        self.emit((b5 << 31) | 0x3600_0000 | (b40 << 19) | rt.idx());
        self.push_fixup(Fixup {
            word_idx,
            label: target,
            kind: FixupKind::Tbz14,
        });
    }

    pub fn tbnz(&mut self, rt: Reg, bit: u32, target: Label) {
        debug_assert!(bit < 64);
        let word_idx = self.words.len();
        let b5 = (bit >> 5) & 1;
        let b40 = bit & 31;
        self.emit((b5 << 31) | 0x3700_0000 | (b40 << 19) | rt.idx());
        self.push_fixup(Fixup {
            word_idx,
            label: target,
            kind: FixupKind::Tbz14,
        });
    }

    pub fn br(&mut self, rn: Reg) {
        self.emit(0xD61F_0000 | (rn.idx() << 5));
    }

    pub fn blr(&mut self, rn: Reg) {
        self.emit(0xD63F_0000 | (rn.idx() << 5));
    }

    pub fn ret(&mut self, rn: Reg) {
        self.emit(0xD65F_0000 | (rn.idx() << 5));
    }

    /// `ADR xRd, target`. A bound target beyond ±1 MiB becomes `ADRP xRd; ADD xRd, xRd, #lo12`, which assumes
    /// the buffer starts on a 4 KiB boundary (CODE is mapped at a page boundary, arm32.md §6.1).
    pub fn adr(&mut self, rd: Reg, target: Label) {
        if let Some(d) = self.back_distance(target).filter(|&d| d < -REACH_ADR) {
            let here = self.offset_bytes() as i64;
            let to = here + d;
            let page_delta = ((to >> 12) - (here >> 12)) as i32;
            self.adrp_delta(rd, page_delta)
                .expect("a backward target inside one buffer is within ±4 GiB");
            self.add_imm(true, rd, rd, (to & 0xFFF) as u32);
            return;
        }
        let word_idx = self.words.len();
        self.emit(0x1000_0000 | rd.idx());
        self.push_fixup(Fixup {
            word_idx,
            label: target,
            kind: FixupKind::Adr21,
        });
    }

    /// `ADRP xRd, page_delta` where `page_delta = (target_page - pc_page) >> 12`.
    pub fn adrp_delta(&mut self, rd: Reg, page_delta: i32) -> Result<(), EmitError> {
        if !(-(1 << 20)..(1 << 20)).contains(&page_delta) {
            return Err(EmitError::OutOfRange {
                word_idx: self.words.len(),
                offset_bytes: i64::from(page_delta) << 12,
                kind: "ADRP",
            });
        }
        let u = page_delta as u32;
        let immlo = u & 0x3;
        let immhi = (u >> 2) & 0x0007_FFFF;
        self.emit(0x9000_0000 | (immlo << 29) | (immhi << 5) | rd.idx());
        Ok(())
    }

    /// Emits a placeholder `B` to be patched later once `target_word_idx` is known.
    pub fn b_to_word(&mut self, target_word_idx: usize) -> Result<(), EmitError> {
        let here = self.words.len() as i64;
        let imm26 = target_word_idx as i64 - here;
        if !(-(1 << 25)..(1 << 25)).contains(&imm26) {
            return Err(EmitError::OutOfRange {
                word_idx: self.words.len(),
                offset_bytes: imm26 * 4,
                kind: "B",
            });
        }
        self.emit(0x1400_0000 | ((imm26 as u32) & 0x03FF_FFFF));
        Ok(())
    }

    // ---- Loads and stores ----

    fn ls_uimm(&mut self, size: u32, opc: u32, rt: Reg, rn: Reg, byte_off: u32) {
        let shift = size;
        debug_assert!(byte_off & ((1 << shift) - 1) == 0);
        let imm12 = byte_off >> shift;
        debug_assert!(imm12 < (1 << 12));
        self.emit(
            (size << 30) | 0x3900_0000 | (opc << 22) | (imm12 << 10) | (rn.idx() << 5) | rt.idx(),
        );
    }

    pub fn ldr(&mut self, sf: bool, rt: Reg, rn: Reg, byte_off: u32) {
        self.ls_uimm(if sf { 3 } else { 2 }, 1, rt, rn, byte_off);
    }

    pub fn str(&mut self, sf: bool, rt: Reg, rn: Reg, byte_off: u32) {
        self.ls_uimm(if sf { 3 } else { 2 }, 0, rt, rn, byte_off);
    }

    pub fn ldrb(&mut self, rt: Reg, rn: Reg, byte_off: u32) {
        self.ls_uimm(0, 1, rt, rn, byte_off);
    }

    pub fn strb(&mut self, rt: Reg, rn: Reg, byte_off: u32) {
        self.ls_uimm(0, 0, rt, rn, byte_off);
    }

    pub fn ldrsb(&mut self, sf: bool, rt: Reg, rn: Reg, byte_off: u32) {
        self.ls_uimm(0, if sf { 2 } else { 3 }, rt, rn, byte_off);
    }

    pub fn ldrh(&mut self, rt: Reg, rn: Reg, byte_off: u32) {
        self.ls_uimm(1, 1, rt, rn, byte_off);
    }

    pub fn strh(&mut self, rt: Reg, rn: Reg, byte_off: u32) {
        self.ls_uimm(1, 0, rt, rn, byte_off);
    }

    pub fn ldrsh(&mut self, sf: bool, rt: Reg, rn: Reg, byte_off: u32) {
        self.ls_uimm(1, if sf { 2 } else { 3 }, rt, rn, byte_off);
    }

    pub fn ldrsw(&mut self, rt: Reg, rn: Reg, byte_off: u32) {
        self.ls_uimm(2, 2, rt, rn, byte_off);
    }

    /// `[xBase, wIdx, UXTW]` register-offset load/store (wraps `wIdx` in 32 bits before zero-extension).
    fn ls_uxtw(&mut self, size: u32, opc: u32, rt: Reg, rn: Reg, rm: Reg) {
        self.emit(
            (size << 30)
                | 0x3820_4800
                | (opc << 22)
                | (rm.idx() << 16)
                | (rn.idx() << 5)
                | rt.idx(),
        );
    }

    pub fn ldr_uxtw(&mut self, sf: bool, rt: Reg, rn: Reg, rm: Reg) {
        self.ls_uxtw(if sf { 3 } else { 2 }, 1, rt, rn, rm);
    }

    pub fn str_uxtw(&mut self, sf: bool, rt: Reg, rn: Reg, rm: Reg) {
        self.ls_uxtw(if sf { 3 } else { 2 }, 0, rt, rn, rm);
    }

    pub fn ldrb_uxtw(&mut self, rt: Reg, rn: Reg, rm: Reg) {
        self.ls_uxtw(0, 1, rt, rn, rm);
    }

    pub fn strb_uxtw(&mut self, rt: Reg, rn: Reg, rm: Reg) {
        self.ls_uxtw(0, 0, rt, rn, rm);
    }

    pub fn ldrsb_uxtw(&mut self, sf: bool, rt: Reg, rn: Reg, rm: Reg) {
        self.ls_uxtw(0, if sf { 2 } else { 3 }, rt, rn, rm);
    }

    pub fn ldrh_uxtw(&mut self, rt: Reg, rn: Reg, rm: Reg) {
        self.ls_uxtw(1, 1, rt, rn, rm);
    }

    pub fn strh_uxtw(&mut self, rt: Reg, rn: Reg, rm: Reg) {
        self.ls_uxtw(1, 0, rt, rn, rm);
    }

    pub fn ldrsh_uxtw(&mut self, sf: bool, rt: Reg, rn: Reg, rm: Reg) {
        self.ls_uxtw(1, if sf { 2 } else { 3 }, rt, rn, rm);
    }

    pub fn ldp(&mut self, sf: bool, rt: Reg, rt2: Reg, rn: Reg, byte_off: i32) {
        let scale = if sf { 3 } else { 2 };
        let imm7 = byte_off >> scale;
        debug_assert!(byte_off & ((1 << scale) - 1) == 0 && (-64..64).contains(&imm7));
        let opc = if sf { 0b10 } else { 0b00 };
        self.emit(
            (opc << 30)
                | 0x2940_0000
                | (((imm7 as u32) & 0x7F) << 15)
                | (rt2.idx() << 10)
                | (rn.idx() << 5)
                | rt.idx(),
        );
    }

    pub fn stp(&mut self, sf: bool, rt: Reg, rt2: Reg, rn: Reg, byte_off: i32) {
        let scale = if sf { 3 } else { 2 };
        let imm7 = byte_off >> scale;
        debug_assert!(byte_off & ((1 << scale) - 1) == 0 && (-64..64).contains(&imm7));
        let opc = if sf { 0b10 } else { 0b00 };
        self.emit(
            (opc << 30)
                | 0x2900_0000
                | (((imm7 as u32) & 0x7F) << 15)
                | (rt2.idx() << 10)
                | (rn.idx() << 5)
                | rt.idx(),
        );
    }

    // ---- Acquire/release & exclusives (CO-01) ----

    /// `LDAR` / `LDARB` / `LDARH` (`size`: 0=byte, 1=half, 2=word, 3=xword).
    pub fn ldar(&mut self, size: u32, rt: Reg, rn: Reg) {
        self.emit((size << 30) | 0x08DF_FC00 | (rn.idx() << 5) | rt.idx());
    }

    /// `STLR` / `STLRB` / `STLRH`.
    pub fn stlr(&mut self, size: u32, rt: Reg, rn: Reg) {
        self.emit((size << 30) | 0x089F_FC00 | (rn.idx() << 5) | rt.idx());
    }

    /// `LDAXR` / `LDAXRB` / `LDAXRH`.
    pub fn ldaxr(&mut self, size: u32, rt: Reg, rn: Reg) {
        self.emit((size << 30) | 0x085F_FC00 | (rn.idx() << 5) | rt.idx());
    }

    /// `STLXR` / `STLXRB` / `STLXRH` (`rs` receives status 0=success, 1=fail).
    pub fn stlxr(&mut self, size: u32, rs: Reg, rt: Reg, rn: Reg) {
        self.emit((size << 30) | 0x0800_FC00 | (rs.idx() << 16) | (rn.idx() << 5) | rt.idx());
    }

    /// `LDAXP wRt, wRt2, [xRn]`.
    pub fn ldaxp32(&mut self, rt: Reg, rt2: Reg, rn: Reg) {
        self.emit(0x887F_8000 | (rt2.idx() << 10) | (rn.idx() << 5) | rt.idx());
    }

    /// `STLXP wRs, wRt, wRt2, [xRn]`.
    pub fn stlxp32(&mut self, rs: Reg, rt: Reg, rt2: Reg, rn: Reg) {
        self.emit(0x8820_8000 | (rs.idx() << 16) | (rt2.idx() << 10) | (rn.idx() << 5) | rt.idx());
    }

    pub fn clrex(&mut self) {
        self.emit(0xD503_3F5F);
    }

    pub fn dmb(&mut self, option: u32) {
        self.emit(0xD503_30BF | ((option & 0xF) << 8));
    }

    pub fn dsb(&mut self, option: u32) {
        self.emit(0xD503_309F | ((option & 0xF) << 8));
    }

    pub fn isb(&mut self, option: u32) {
        self.emit(0xD503_30DF | ((option & 0xF) << 8));
    }

    // ---- System ----

    pub fn mrs(&mut self, rt: Reg, sys: SysReg) {
        self.emit(0xD520_0000 | sys.enc() | rt.idx());
    }

    pub fn msr(&mut self, sys: SysReg, rt: Reg) {
        self.emit(0xD500_0000 | sys.enc() | rt.idx());
    }

    pub fn nop(&mut self) {
        self.emit(0xD503_201F);
    }

    pub fn brk(&mut self, imm16: u16) {
        self.emit(0xD420_0000 | (u32::from(imm16) << 5));
    }

    // ---- Scalar FP & SIMD memory ----

    /// `LDR S/D/Q` with unsigned byte offset (`width_bits`: 32, 64, 128).
    pub fn ldr_v(&mut self, width_bits: u32, vt: VReg, rn: Reg, byte_off: u32) {
        let (size, opc, shift) = match width_bits {
            32 => (2, 1, 2),
            64 => (3, 1, 3),
            128 => (0, 3, 4),
            _ => panic!("bad vector load width {width_bits}"),
        };
        debug_assert!(byte_off & ((1 << shift) - 1) == 0);
        let imm12 = byte_off >> shift;
        self.emit(
            (size << 30) | 0x3D00_0000 | (opc << 22) | (imm12 << 10) | (rn.idx() << 5) | vt.idx(),
        );
    }

    /// `STR S/D/Q` with unsigned byte offset (`width_bits`: 32, 64, 128).
    pub fn str_v(&mut self, width_bits: u32, vt: VReg, rn: Reg, byte_off: u32) {
        let (size, opc, shift) = match width_bits {
            32 => (2, 0, 2),
            64 => (3, 0, 3),
            128 => (0, 2, 4),
            _ => panic!("bad vector store width {width_bits}"),
        };
        debug_assert!(byte_off & ((1 << shift) - 1) == 0);
        let imm12 = byte_off >> shift;
        self.emit(
            (size << 30) | 0x3D00_0000 | (opc << 22) | (imm12 << 10) | (rn.idx() << 5) | vt.idx(),
        );
    }

    /// `LDR S/D/Q` with `[xBase, wIdx, UXTW]`.
    pub fn ldr_v_uxtw(&mut self, width_bits: u32, vt: VReg, rn: Reg, rm: Reg) {
        let (size, opc) = match width_bits {
            32 => (2, 1),
            64 => (3, 1),
            128 => (0, 3),
            _ => panic!("bad vector load width {width_bits}"),
        };
        self.emit(
            (size << 30)
                | 0x3C20_4800
                | (opc << 22)
                | (rm.idx() << 16)
                | (rn.idx() << 5)
                | vt.idx(),
        );
    }

    /// `STR S/D/Q` with `[xBase, wIdx, UXTW]`.
    pub fn str_v_uxtw(&mut self, width_bits: u32, vt: VReg, rn: Reg, rm: Reg) {
        let (size, opc) = match width_bits {
            32 => (2, 0),
            64 => (3, 0),
            128 => (0, 2),
            _ => panic!("bad vector store width {width_bits}"),
        };
        self.emit(
            (size << 30)
                | 0x3C20_4800
                | (opc << 22)
                | (rm.idx() << 16)
                | (rn.idx() << 5)
                | vt.idx(),
        );
    }

    // ---- Scalar FP ----

    pub fn fmov_to_v(&mut self, is_f64: bool, vd: VReg, rn: Reg) {
        if is_f64 {
            self.emit(0x9E67_0000 | (rn.idx() << 5) | vd.idx());
        } else {
            self.emit(0x1E27_0000 | (rn.idx() << 5) | vd.idx());
        }
    }

    pub fn fmov_from_v(&mut self, is_f64: bool, rd: Reg, vn: VReg) {
        if is_f64 {
            self.emit(0x9E66_0000 | (vn.idx() << 5) | rd.idx());
        } else {
            self.emit(0x1E26_0000 | (vn.idx() << 5) | rd.idx());
        }
    }

    pub fn fmov_v(&mut self, is_f64: bool, vd: VReg, vn: VReg) {
        self.emit(0x1E20_4000 | (u32::from(is_f64) << 22) | (vn.idx() << 5) | vd.idx());
    }

    fn fp_dp2(&mut self, is_f64: bool, opcode: u32, vd: VReg, vn: VReg, vm: VReg) {
        self.emit(
            0x1E20_0800
                | (u32::from(is_f64) << 22)
                | (vm.idx() << 16)
                | (opcode << 12)
                | (vn.idx() << 5)
                | vd.idx(),
        );
    }

    pub fn fmul(&mut self, is_f64: bool, vd: VReg, vn: VReg, vm: VReg) {
        self.fp_dp2(is_f64, 0, vd, vn, vm);
    }
    pub fn fdiv(&mut self, is_f64: bool, vd: VReg, vn: VReg, vm: VReg) {
        self.fp_dp2(is_f64, 1, vd, vn, vm);
    }
    pub fn fadd(&mut self, is_f64: bool, vd: VReg, vn: VReg, vm: VReg) {
        self.fp_dp2(is_f64, 2, vd, vn, vm);
    }
    pub fn fsub(&mut self, is_f64: bool, vd: VReg, vn: VReg, vm: VReg) {
        self.fp_dp2(is_f64, 3, vd, vn, vm);
    }
    pub fn fmaxnm(&mut self, is_f64: bool, vd: VReg, vn: VReg, vm: VReg) {
        self.fp_dp2(is_f64, 6, vd, vn, vm);
    }
    pub fn fminnm(&mut self, is_f64: bool, vd: VReg, vn: VReg, vm: VReg) {
        self.fp_dp2(is_f64, 7, vd, vn, vm);
    }

    fn fp_dp1(&mut self, is_f64: bool, opcode: u32, vd: VReg, vn: VReg) {
        self.emit(
            0x1E20_4000 | (u32::from(is_f64) << 22) | (opcode << 15) | (vn.idx() << 5) | vd.idx(),
        );
    }

    pub fn fabs(&mut self, is_f64: bool, vd: VReg, vn: VReg) {
        self.fp_dp1(is_f64, 1, vd, vn);
    }
    pub fn fneg(&mut self, is_f64: bool, vd: VReg, vn: VReg) {
        self.fp_dp1(is_f64, 2, vd, vn);
    }
    pub fn fsqrt(&mut self, is_f64: bool, vd: VReg, vn: VReg) {
        self.fp_dp1(is_f64, 3, vd, vn);
    }
    pub fn frintn(&mut self, is_f64: bool, vd: VReg, vn: VReg) {
        self.fp_dp1(is_f64, 8, vd, vn);
    }
    pub fn frintp(&mut self, is_f64: bool, vd: VReg, vn: VReg) {
        self.fp_dp1(is_f64, 9, vd, vn);
    }
    pub fn frintm(&mut self, is_f64: bool, vd: VReg, vn: VReg) {
        self.fp_dp1(is_f64, 10, vd, vn);
    }
    pub fn frintz(&mut self, is_f64: bool, vd: VReg, vn: VReg) {
        self.fp_dp1(is_f64, 11, vd, vn);
    }
    pub fn frinta(&mut self, is_f64: bool, vd: VReg, vn: VReg) {
        self.fp_dp1(is_f64, 12, vd, vn);
    }
    pub fn frintx(&mut self, is_f64: bool, vd: VReg, vn: VReg) {
        self.fp_dp1(is_f64, 14, vd, vn);
    }
    pub fn frinti(&mut self, is_f64: bool, vd: VReg, vn: VReg) {
        self.fp_dp1(is_f64, 15, vd, vn);
    }

    /// `FCVT` between F32 (0), F64 (1), F16 (3).
    pub fn fcvt(&mut self, from_opc: u32, to_opc: u32, vd: VReg, vn: VReg) {
        self.emit(0x1E22_4000 | (from_opc << 22) | (to_opc << 15) | (vn.idx() << 5) | vd.idx());
    }

    pub fn fmadd(&mut self, is_f64: bool, vd: VReg, vn: VReg, vm: VReg, va: VReg) {
        self.emit(
            0x1F00_0000
                | (u32::from(is_f64) << 22)
                | (vm.idx() << 16)
                | (va.idx() << 10)
                | (vn.idx() << 5)
                | vd.idx(),
        );
    }

    pub fn fmsub(&mut self, is_f64: bool, vd: VReg, vn: VReg, vm: VReg, va: VReg) {
        self.emit(
            0x1F00_8000
                | (u32::from(is_f64) << 22)
                | (vm.idx() << 16)
                | (va.idx() << 10)
                | (vn.idx() << 5)
                | vd.idx(),
        );
    }

    pub fn fcmp(&mut self, is_f64: bool, vn: VReg, vm: VReg, signalling: bool) {
        let opc = if signalling { 0x10 } else { 0x00 };
        self.emit(
            0x1E20_2000 | (u32::from(is_f64) << 22) | (vm.idx() << 16) | (vn.idx() << 5) | opc,
        );
    }

    pub fn fcmp_zero(&mut self, is_f64: bool, vn: VReg, signalling: bool) {
        let opc = if signalling { 0x18 } else { 0x08 };
        self.emit(0x1E20_2000 | (u32::from(is_f64) << 22) | (vn.idx() << 5) | opc);
    }

    pub fn fcvtns(&mut self, sf: bool, is_f64: bool, rd: Reg, vn: VReg) {
        self.emit(
            sf_bit(sf) | 0x1E20_0000 | (u32::from(is_f64) << 22) | (vn.idx() << 5) | rd.idx(),
        );
    }

    pub fn fcvtnu(&mut self, sf: bool, is_f64: bool, rd: Reg, vn: VReg) {
        self.emit(
            sf_bit(sf) | 0x1E21_0000 | (u32::from(is_f64) << 22) | (vn.idx() << 5) | rd.idx(),
        );
    }

    pub fn fcvtas(&mut self, sf: bool, is_f64: bool, rd: Reg, vn: VReg) {
        self.emit(
            sf_bit(sf) | 0x1E24_0000 | (u32::from(is_f64) << 22) | (vn.idx() << 5) | rd.idx(),
        );
    }

    pub fn fcvtau(&mut self, sf: bool, is_f64: bool, rd: Reg, vn: VReg) {
        self.emit(
            sf_bit(sf) | 0x1E25_0000 | (u32::from(is_f64) << 22) | (vn.idx() << 5) | rd.idx(),
        );
    }

    pub fn fcvtps(&mut self, sf: bool, is_f64: bool, rd: Reg, vn: VReg) {
        self.emit(
            sf_bit(sf) | 0x1E28_0000 | (u32::from(is_f64) << 22) | (vn.idx() << 5) | rd.idx(),
        );
    }

    pub fn fcvtpu(&mut self, sf: bool, is_f64: bool, rd: Reg, vn: VReg) {
        self.emit(
            sf_bit(sf) | 0x1E29_0000 | (u32::from(is_f64) << 22) | (vn.idx() << 5) | rd.idx(),
        );
    }

    pub fn fcvtms(&mut self, sf: bool, is_f64: bool, rd: Reg, vn: VReg) {
        self.emit(
            sf_bit(sf) | 0x1E30_0000 | (u32::from(is_f64) << 22) | (vn.idx() << 5) | rd.idx(),
        );
    }

    pub fn fcvtmu(&mut self, sf: bool, is_f64: bool, rd: Reg, vn: VReg) {
        self.emit(
            sf_bit(sf) | 0x1E31_0000 | (u32::from(is_f64) << 22) | (vn.idx() << 5) | rd.idx(),
        );
    }

    pub fn fcvtzs(&mut self, sf: bool, is_f64: bool, rd: Reg, vn: VReg) {
        self.emit(
            sf_bit(sf) | 0x1E38_0000 | (u32::from(is_f64) << 22) | (vn.idx() << 5) | rd.idx(),
        );
    }

    pub fn fcvtzu(&mut self, sf: bool, is_f64: bool, rd: Reg, vn: VReg) {
        self.emit(
            sf_bit(sf) | 0x1E39_0000 | (u32::from(is_f64) << 22) | (vn.idx() << 5) | rd.idx(),
        );
    }

    pub fn fcvtzs_fixed(&mut self, sf: bool, is_f64: bool, rd: Reg, vn: VReg, fbits: u32) {
        let max = if sf { 64 } else { 32 };
        debug_assert!(fbits >= 1 && fbits <= max);
        let scale = 64 - fbits;
        self.emit(
            sf_bit(sf)
                | 0x1E18_0000
                | (u32::from(is_f64) << 22)
                | ((scale & 0x3F) << 10)
                | (vn.idx() << 5)
                | rd.idx(),
        );
    }

    pub fn fcvtzu_fixed(&mut self, sf: bool, is_f64: bool, rd: Reg, vn: VReg, fbits: u32) {
        let max = if sf { 64 } else { 32 };
        debug_assert!(fbits >= 1 && fbits <= max);
        let scale = 64 - fbits;
        self.emit(
            sf_bit(sf)
                | 0x1E19_0000
                | (u32::from(is_f64) << 22)
                | ((scale & 0x3F) << 10)
                | (vn.idx() << 5)
                | rd.idx(),
        );
    }

    pub fn scvtf(&mut self, sf: bool, is_f64: bool, vd: VReg, rn: Reg) {
        self.emit(
            sf_bit(sf) | 0x1E22_0000 | (u32::from(is_f64) << 22) | (rn.idx() << 5) | vd.idx(),
        );
    }

    pub fn ucvtf(&mut self, sf: bool, is_f64: bool, vd: VReg, rn: Reg) {
        self.emit(
            sf_bit(sf) | 0x1E23_0000 | (u32::from(is_f64) << 22) | (rn.idx() << 5) | vd.idx(),
        );
    }

    pub fn scvtf_fixed(&mut self, sf: bool, is_f64: bool, vd: VReg, rn: Reg, fbits: u32) {
        let max = if sf { 64 } else { 32 };
        debug_assert!(fbits >= 1 && fbits <= max);
        let scale = 64 - fbits;
        self.emit(
            sf_bit(sf)
                | 0x1E02_0000
                | (u32::from(is_f64) << 22)
                | ((scale & 0x3F) << 10)
                | (rn.idx() << 5)
                | vd.idx(),
        );
    }

    pub fn ucvtf_fixed(&mut self, sf: bool, is_f64: bool, vd: VReg, rn: Reg, fbits: u32) {
        let max = if sf { 64 } else { 32 };
        debug_assert!(fbits >= 1 && fbits <= max);
        let scale = 64 - fbits;
        self.emit(
            sf_bit(sf)
                | 0x1E03_0000
                | (u32::from(is_f64) << 22)
                | ((scale & 0x3F) << 10)
                | (rn.idx() << 5)
                | vd.idx(),
        );
    }

    // ---- Vector helpers ----

    /// `DUP Vd.<arr>, w/xRn`.
    pub fn dup_gp(&mut self, arr: Arr, vd: VReg, rn: Reg) {
        let (q, size) = arr.q_size();
        let imm5 = 1u32 << size;
        self.emit((q << 30) | 0x0E00_0C00 | (imm5 << 16) | (rn.idx() << 5) | vd.idx());
    }

    /// `UMOV w/xRd, Vn.<elem>[index]`.
    pub fn umov(&mut self, elem_bytes: u32, rd: Reg, vn: VReg, index: u32) {
        let size = elem_bytes.trailing_zeros();
        let imm5 = ((index << 1) | 1) << size;
        let q = u32::from(elem_bytes == 8);
        self.emit((q << 30) | 0x0E00_3C00 | (imm5 << 16) | (vn.idx() << 5) | rd.idx());
    }

    /// `INS Vd.<elem>[index], w/xRn`.
    pub fn ins_gp(&mut self, elem_bytes: u32, vd: VReg, index: u32, rn: Reg) {
        let size = elem_bytes.trailing_zeros();
        let imm5 = ((index << 1) | 1) << size;
        self.emit(0x4E00_1C00 | (imm5 << 16) | (rn.idx() << 5) | vd.idx());
    }

    /// `EXT Vd.<8b|16b>, Vn, Vm, #imm4`.
    pub fn ext_v(&mut self, q: bool, vd: VReg, vn: VReg, vm: VReg, imm4: u32) {
        debug_assert!(imm4 < if q { 16 } else { 8 });
        self.emit(
            (u32::from(q) << 30)
                | 0x2E00_0000
                | (vm.idx() << 16)
                | ((imm4 & 0xF) << 11)
                | (vn.idx() << 5)
                | vd.idx(),
        );
    }

    /// `TBL`/`TBX` (`len`: 1..=4 table registers starting at `vn`).
    pub fn tbl(&mut self, q: bool, extend: bool, len: u32, vd: VReg, vn: VReg, vm: VReg) {
        debug_assert!((1..=4).contains(&len));
        self.emit(
            (u32::from(q) << 30)
                | 0x0E00_0000
                | (vm.idx() << 16)
                | ((len - 1) << 13)
                | (u32::from(extend) << 12)
                | (vn.idx() << 5)
                | vd.idx(),
        );
    }

    /// `MOVI Vd.2D, #0` (zeros the entire 128-bit vector).
    pub fn movi_zero(&mut self, vd: VReg) {
        self.emit(0x6F00_E400 | vd.idx());
    }

    /// `ORR Vd.<8b|16b>, Vn, Vm` (used for vector register move when `Vn == Vm`).
    pub fn orr_v(&mut self, q: bool, vd: VReg, vn: VReg, vm: VReg) {
        self.emit(
            (u32::from(q) << 30) | 0x0EA0_1C00 | (vm.idx() << 16) | (vn.idx() << 5) | vd.idx(),
        );
    }

    /// Generic three-same vector instruction encoding.
    #[allow(clippy::too_many_arguments)]
    pub fn vec_three_same(
        &mut self,
        q: bool,
        u: bool,
        size: u32,
        opcode: u32,
        vd: VReg,
        vn: VReg,
        vm: VReg,
    ) {
        self.emit(
            (u32::from(q) << 30)
                | (u32::from(u) << 29)
                | 0x0E20_0400
                | ((size & 3) << 22)
                | (vm.idx() << 16)
                | ((opcode & 0x1F) << 11)
                | (vn.idx() << 5)
                | vd.idx(),
        );
    }

    /// Generic scalar (64-bit D) three-same instruction encoding.
    #[allow(clippy::too_many_arguments)]
    pub fn scalar_three_same(
        &mut self,
        u: bool,
        size: u32,
        opcode: u32,
        vd: VReg,
        vn: VReg,
        vm: VReg,
    ) {
        self.emit(
            0x5E20_0400
                | (u32::from(u) << 29)
                | ((size & 3) << 22)
                | (vm.idx() << 16)
                | ((opcode & 0x1F) << 11)
                | (vn.idx() << 5)
                | vd.idx(),
        );
    }

    /// Generic two-register miscellaneous vector instruction encoding.
    #[allow(clippy::too_many_arguments)]
    pub fn vec_two_misc(&mut self, q: bool, u: bool, size: u32, opcode: u32, vd: VReg, vn: VReg) {
        self.emit(
            (u32::from(q) << 30)
                | (u32::from(u) << 29)
                | 0x0E20_0800
                | ((size & 3) << 22)
                | ((opcode & 0x1F) << 12)
                | (vn.idx() << 5)
                | vd.idx(),
        );
    }

    /// Generic three-different (long/wide/narrow) vector instruction encoding.
    #[allow(clippy::too_many_arguments)]
    pub fn vec_three_diff(
        &mut self,
        q: bool,
        u: bool,
        size: u32,
        opcode: u32,
        vd: VReg,
        vn: VReg,
        vm: VReg,
    ) {
        self.emit(
            (u32::from(q) << 30)
                | (u32::from(u) << 29)
                | 0x0E20_0000
                | ((size & 3) << 22)
                | (vm.idx() << 16)
                | ((opcode & 0xF) << 12)
                | (vn.idx() << 5)
                | vd.idx(),
        );
    }

    /// Generic vector shift-by-immediate instruction encoding.
    #[allow(clippy::too_many_arguments)]
    pub fn vec_shift_imm(
        &mut self,
        q: bool,
        u: bool,
        immh: u32,
        immb: u32,
        opcode: u32,
        vd: VReg,
        vn: VReg,
    ) {
        self.emit(
            (u32::from(q) << 30)
                | (u32::from(u) << 29)
                | 0x0F00_0400
                | ((immh & 0xF) << 19)
                | ((immb & 7) << 16)
                | ((opcode & 0x1F) << 11)
                | (vn.idx() << 5)
                | vd.idx(),
        );
    }

    /// Generic scalar (64-bit D) shift-by-immediate instruction encoding.
    #[allow(clippy::too_many_arguments)]
    pub fn scalar_shift_imm(
        &mut self,
        u: bool,
        immh: u32,
        immb: u32,
        opcode: u32,
        vd: VReg,
        vn: VReg,
    ) {
        self.emit(
            0x5F00_0400
                | (u32::from(u) << 29)
                | ((immh & 0xF) << 19)
                | ((immb & 7) << 16)
                | ((opcode & 0x1F) << 11)
                | (vn.idx() << 5)
                | vd.idx(),
        );
    }

    /// Generic vector permute (`UZP1/2`, `TRN1/2`, `ZIP1/2`) instruction encoding.
    #[allow(clippy::too_many_arguments)]
    pub fn vec_permute(&mut self, q: bool, size: u32, opcode: u32, vd: VReg, vn: VReg, vm: VReg) {
        self.emit(
            (u32::from(q) << 30)
                | 0x0E00_0800
                | ((size & 3) << 22)
                | (vm.idx() << 16)
                | ((opcode & 7) << 12)
                | (vn.idx() << 5)
                | vd.idx(),
        );
    }
}
