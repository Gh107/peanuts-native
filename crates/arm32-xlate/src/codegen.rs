// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! IR → AArch64 code generation (spec §3, §4, §5, §6.3).
//!
//! This stage translates the integer, flag, shifter, multiply, memory (plain, pair, acquire/release, exclusive,
//! barrier, alignment checks), system (`TPIDR*`, `CNTVCT`/`CNTPCT`) and control-flow ops, plus HLE stubs and
//! `REVMAP` emission. DSP, VFP and NEON ops return [`CodegenError::UnsupportedOp`] for now.
//!
//! Invariants:
//! - `x18`, `x24` and `sp` are never modified.
//! - Host `NZCV` holds guest `APSR.NZCV` at every guest instruction boundary and across every non-flag-writing op.
//! - SSA values live in 32-bit-aligned lane slots across `v16..=v29` (56 lanes), freed immediately after their
//!   last use.

use core::fmt;
use std::collections::BTreeMap;

use arm32_core::block::BuiltBlock;
use arm32_core::decode::a32::arm_expand_imm;
use arm32_core::decode::t32::thumb_expand_imm;
use arm32_core::decode::{Barrier, MemSize, next_it_state};
use arm32_core::format::{EntryRecord, RevmapKind, RevmapRecord};
use arm32_core::ir::{
    BinOp, Block, FlagMask, Inst, JumpKind, Key, Op, Stmt, Terminator, Type, UnOp, Value,
};
use arm32_core::{Cond, HaltReason, ItState, ShiftKind};

use crate::dispatch;
use crate::emit_a64::{
    Cond as A64Cond, EmitError, Emitter, Label, Reg, Shift, SysReg, VReg, W15, W16, W17, W21, W25,
    WZR, X15, X16, X17, X19, X25, X26, X27, X28, XZR,
};

/// Offset of `GuestState::nzcv` (`0x040`).
#[allow(dead_code)]
const OFF_NZCV: u32 = 0x040;
/// Offset of `GuestState::tpidrurw` (`0x050`).
const OFF_TPIDRURW: u32 = 0x050;
/// Offset of `GuestState::tpidruro` (`0x054`).
const OFF_TPIDRURO: u32 = 0x054;
/// Offset of `GuestState::cnt_scale` (`0x1B8`).
const OFF_CNT_SCALE: u32 = 0x1B8;
/// Offset of `GuestState::cnt_offset` (`0x1C0`).
const OFF_CNT_OFFSET: u32 = 0x1C0;

/// First and count of scratch vector registers used as SSA value slots (`v16..=v29`).
const SLOT_V_BASE: u8 = 16;
const SLOT_V_COUNT: u8 = 14;
const SLOT_LANES: usize = (SLOT_V_COUNT as usize) * 4;

/// Output of [`translate_blocks`].
#[derive(Clone, Debug)]
pub struct CompiledCode {
    /// Emitted AArch64 machine code (`CODE` section; offset 0 = `exit_common`).
    pub code: Vec<u8>,
    /// Sorted `ENTRIES` records (every block entry and every HLE stub).
    pub entries: Vec<EntryRecord>,
    /// Strictly ascending `REVMAP` records starting at `code_off == 0`.
    pub revmap: Vec<RevmapRecord>,
}

/// Errors returned by [`translate_blocks`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodegenError {
    OutOfSlots { key: Key },
    UnsupportedOp { key: Key, op: String },
    Emit(EmitError),
}

impl fmt::Display for CodegenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodegenError::OutOfSlots { key } => {
                write!(f, "block {key:#010x}: exhausted SSA vector slots")
            }
            CodegenError::UnsupportedOp { key, op } => {
                write!(f, "block {key:#010x}: unsupported IR op {op}")
            }
            CodegenError::Emit(e) => write!(f, "emit error: {e}"),
        }
    }
}

impl std::error::Error for CodegenError {}

impl From<EmitError> for CodegenError {
    fn from(e: EmitError) -> Self {
        CodegenError::Emit(e)
    }
}

#[derive(Clone, Copy, Debug)]
struct Slot {
    v: u8,     // offset from SLOT_V_BASE (0..14)
    lane: u32, // 32-bit lane index (0..4)
    lanes: u8, // 1, 2 or 4
}

impl Slot {
    fn vreg(self) -> VReg {
        VReg(SLOT_V_BASE + self.v)
    }

    fn mask(self) -> u64 {
        let bit = (self.v as usize) * 4 + self.lane as usize;
        let width_mask = match self.lanes {
            1 => 0b1u64,
            2 => 0b11u64,
            _ => 0b1111u64,
        };
        width_mask << bit
    }
}

struct SlotAlloc {
    used: u64,
    slots: Vec<Option<Slot>>,
    last_use: Vec<(usize, usize)>,
}

impl SlotAlloc {
    fn new(block: &Block) -> SlotAlloc {
        let n = block.values as usize;
        let mut last_use = vec![(0usize, 0usize); n];
        for (si, stmt) in block.body.iter().enumerate() {
            match stmt {
                Stmt::Inst(inst) => {
                    for v in inst.op.operands() {
                        last_use[v.0 as usize] = (si, 0);
                    }
                }
                Stmt::Guarded { body, .. } => {
                    for (ii, inst) in body.iter().enumerate() {
                        for v in inst.op.operands() {
                            last_use[v.0 as usize] = (si, ii);
                        }
                    }
                }
            }
        }
        for v in block.term.operands() {
            last_use[v.0 as usize] = (block.body.len(), 0);
        }
        SlotAlloc {
            used: 0,
            slots: vec![None; n],
            last_use,
        }
    }

    fn alloc(&mut self, key: Key, val: Value, ty: Type) -> Result<Slot, CodegenError> {
        let lanes: u8 = match ty {
            Type::I64 | Type::F64 | Type::V64 => 2,
            Type::V128 => 4,
            _ => 1,
        };
        let step = lanes as usize;
        let width_mask = match lanes {
            1 => 0b1u64,
            2 => 0b11u64,
            _ => 0b1111u64,
        };
        let mut bit = 0usize;
        while bit + step <= SLOT_LANES {
            let m = width_mask << bit;
            if self.used & m == 0 {
                self.used |= m;
                let s = Slot {
                    v: (bit / 4) as u8,
                    lane: (bit % 4) as u32,
                    lanes,
                };
                self.slots[val.0 as usize] = Some(s);
                return Ok(s);
            }
            bit += step;
        }
        Err(CodegenError::OutOfSlots { key })
    }

    fn get(&self, val: Value) -> Slot {
        self.slots[val.0 as usize].expect("SSA value used before def")
    }

    fn free_dead(&mut self, ops: &[Value], pos: (usize, usize)) {
        for &v in ops {
            if self.last_use[v.0 as usize] == pos {
                if let Some(s) = self.slots[v.0 as usize] {
                    self.used &= !s.mask();
                }
            }
        }
    }

    fn free_term_dead(&mut self, val: Value, body_len: usize) {
        if self.last_use[val.0 as usize] == (body_len, 0) {
            if let Some(s) = self.slots[val.0 as usize] {
                self.used &= !s.mask();
            }
        }
    }
}

/// Out-of-line stub emitted at the end of a block.
enum BlockStub {
    /// Poll check then direct branch (or dispatcher fallback) to `target`.
    PollAndJump { label: Label, target: Key },
    /// Poll halt resuming at `target` (used after `Call` sets `w14`).
    PollHalt { label: Label, target: Key },
    /// Poll halt resuming at key held in `w16` (used by `CallIndirect`).
    PollHaltW16 { label: Label },
    /// Fault halt (info = fault addr in `W15`), resuming at `resume_key` with `resume_it`.
    AlignFault {
        label: Label,
        resume_key: Key,
        resume_it: ItState,
    },
}

/// Translates a map of built blocks and HLE bindings into one deterministic AArch64 `CODE` section.
pub fn translate_blocks(
    blocks: &BTreeMap<Key, BuiltBlock>,
    hles: &[(Key, u32)],
) -> Result<CompiledCode, CodegenError> {
    let mut e = Emitter::new();
    let mut revmap: Vec<RevmapRecord> = Vec::new();
    let mut entries: Vec<EntryRecord> = Vec::new();

    // Offset 0: `exit_common` (spec §6.3).
    let exit_common = dispatch::emit_exit_common(&mut e);
    revmap.push(RevmapRecord {
        code_off: 0,
        key: 0,
        it_state: 0,
        kind: RevmapKind::Stub as u8,
    });

    // Allocate labels for all compiled blocks and HLE stubs.
    let mut block_labels: BTreeMap<Key, Label> = BTreeMap::new();
    for &key in blocks.keys() {
        block_labels.insert(key, e.new_label());
    }
    let mut hle_sorted: Vec<(Key, u32)> = hles.to_vec();
    hle_sorted.sort_by_key(|&(k, _)| k);
    for &(key, _) in &hle_sorted {
        block_labels.entry(key).or_insert_with(|| e.new_label());
    }

    for (&key, built) in blocks {
        let label = block_labels[&key];
        e.bind(label);
        let entry_off = e.offset_bytes() as u32;
        entries.push(EntryRecord {
            key,
            code_off: entry_off,
        });

        let mut cx = BlockCx {
            e: &mut e,
            key,
            block: &built.block,
            alloc: SlotAlloc::new(&built.block),
            types: vec![None; built.block.values as usize],
            labels: &block_labels,
            exit_common,
            stubs: Vec::new(),
            cur_key: key,
            cur_it: built.block.entry_it,
            last_insn_addr: built.insns.last().map_or(key & !1, |i| i.addr),
        };

        // Precompute statement index -> (instruction index, entry ITSTATE) mapping for REVMAP.
        let mut insn_its: Vec<ItState> = Vec::with_capacity(built.insns.len());
        let mut it_cur = built.block.entry_it;
        for insn in &built.insns {
            insn_its.push(it_cur);
            it_cur = next_it_state(insn, it_cur);
        }
        let mut insn_at: Vec<Option<usize>> = vec![None; built.block.body.len()];
        for (ii, &st) in built.starts.iter().enumerate() {
            if st < insn_at.len() && insn_at[st].is_none() {
                insn_at[st] = Some(ii);
            }
        }

        let mut last_revmap_off: Option<u32> = None;
        for (si, stmt) in built.block.body.iter().enumerate() {
            if let Some(ii) = insn_at[si] {
                let insn = &built.insns[ii];
                let ik = arm32_core::lower::key(insn.addr, insn.state);
                let iit = insn_its[ii];
                cx.cur_key = ik;
                cx.cur_it = iit;
                let off = cx.e.offset_bytes() as u32;
                if last_revmap_off != Some(off) {
                    push_revmap(&mut revmap, off, ik, iit, RevmapKind::Insn);
                    last_revmap_off = Some(off);
                }
            }
            match stmt {
                Stmt::Inst(inst) => {
                    cx.emit_inst(inst, (si, 0))?;
                }
                Stmt::Guarded { cond, body } => {
                    let skip = cx.e.new_label();
                    cx.e.b_cond(A64Cond::from_arm(*cond).invert(), skip);
                    for (ii, inst) in body.iter().enumerate() {
                        cx.emit_inst(inst, (si, ii))?;
                    }
                    cx.e.bind(skip);
                }
            }
        }

        // Terminator: record REVMAP entry for the last instruction if it had no body statements.
        if let Some(last) = built.insns.last() {
            let ik = arm32_core::lower::key(last.addr, last.state);
            let lit = insn_its.last().copied().unwrap_or(ItState::NONE);
            cx.cur_key = ik;
            cx.cur_it = lit;
            let off = cx.e.offset_bytes() as u32;
            if last_revmap_off != Some(off) {
                push_revmap(&mut revmap, off, ik, lit, RevmapKind::Insn);
            }
        }
        let term = built.block.term.clone();
        cx.emit_term(&term)?;

        // Out-of-line stubs for this block.
        let stubs = core::mem::take(&mut cx.stubs);
        for stub in stubs {
            let off = cx.e.offset_bytes() as u32;
            match stub {
                BlockStub::PollAndJump { label, target } => {
                    push_revmap(&mut revmap, off, target, ItState::NONE, RevmapKind::Stub);
                    cx.e.bind(label);
                    let halt_l = cx.e.new_label();
                    dispatch::emit_poll_check(cx.e, halt_l);
                    cx.emit_direct_jump(target);
                    cx.e.bind(halt_l);
                    dispatch::emit_halt(
                        cx.e,
                        exit_common,
                        HaltReason::Poll,
                        0,
                        target,
                        ItState::NONE,
                    );
                }
                BlockStub::PollHalt { label, target } => {
                    push_revmap(&mut revmap, off, target, ItState::NONE, RevmapKind::Stub);
                    cx.e.bind(label);
                    dispatch::emit_halt(
                        cx.e,
                        exit_common,
                        HaltReason::Poll,
                        0,
                        target,
                        ItState::NONE,
                    );
                }
                BlockStub::PollHaltW16 { label } => {
                    push_revmap(&mut revmap, off, cx.cur_key, cx.cur_it, RevmapKind::Stub);
                    cx.e.bind(label);
                    dispatch::emit_poll_halt_key_in_w16(cx.e, exit_common);
                }
                BlockStub::AlignFault {
                    label,
                    resume_key,
                    resume_it,
                } => {
                    push_revmap(&mut revmap, off, resume_key, resume_it, RevmapKind::Stub);
                    cx.e.bind(label);
                    cx.e.mov_reg(false, W25, W15);
                    let exit_word = (HaltReason::Fault as u32)
                        | ((resume_key & 1) << 8)
                        | (u32::from(resume_it.0) << 16);
                    cx.e.mov_imm32(W16, resume_key & !1);
                    cx.e.mov_imm32(W17, exit_word);
                    cx.e.b(exit_common);
                }
            }
        }
    }

    // Emit HLE exit stubs (spec §6.6).
    for &(key, id) in &hle_sorted {
        if blocks.contains_key(&key) {
            continue;
        }
        let label = block_labels[&key];
        e.bind(label);
        let off = e.offset_bytes() as u32;
        entries.push(EntryRecord { key, code_off: off });
        push_revmap(&mut revmap, off, key, ItState::NONE, RevmapKind::Stub);
        dispatch::emit_hle_stub(&mut e, exit_common, key, id);
    }

    entries.sort_by_key(|x| x.key);
    revmap.sort_by_key(|x| x.code_off);
    let code = e.finish()?;
    Ok(CompiledCode {
        code,
        entries,
        revmap,
    })
}

fn push_revmap(
    revmap: &mut Vec<RevmapRecord>,
    code_off: u32,
    key: Key,
    it_state: ItState,
    kind: RevmapKind,
) {
    if let Some(last) = revmap.last_mut() {
        if last.code_off == code_off {
            *last = RevmapRecord {
                code_off,
                key,
                it_state: it_state.0,
                kind: kind as u8,
            };
            return;
        }
    }
    revmap.push(RevmapRecord {
        code_off,
        key,
        it_state: it_state.0,
        kind: kind as u8,
    });
}

struct BlockCx<'a> {
    e: &'a mut Emitter,
    key: Key,
    block: &'a Block,
    alloc: SlotAlloc,
    types: Vec<Option<Type>>,
    labels: &'a BTreeMap<Key, Label>,
    exit_common: Label,
    stubs: Vec<BlockStub>,
    cur_key: Key,
    cur_it: ItState,
    last_insn_addr: u32,
}

impl BlockCx<'_> {
    fn load_u32(&mut self, rd: Reg, v: Value) {
        let s = self.alloc.get(v);
        self.e.umov(4, rd, s.vreg(), s.lane);
    }

    fn store_u32(&mut self, s: Slot, rn: Reg) {
        self.e.ins_gp(4, s.vreg(), s.lane, rn);
    }

    fn load_u64(&mut self, rd: Reg, v: Value) {
        let s = self.alloc.get(v);
        self.e.umov(8, rd, s.vreg(), s.lane / 2);
    }

    fn store_u64(&mut self, s: Slot, rn: Reg) {
        self.e.ins_gp(8, s.vreg(), s.lane / 2, rn);
    }

    fn load_v128(&mut self, vd: VReg, v: Value) {
        let s = self.alloc.get(v);
        self.e.orr_v(true, vd, s.vreg(), s.vreg());
    }

    fn store_v128(&mut self, s: Slot, vn: VReg) {
        self.e.orr_v(true, s.vreg(), vn, vn);
    }

    fn emit_direct_jump(&mut self, target: Key) {
        if let Some(&l) = self.labels.get(&target) {
            self.e.b(l);
        } else {
            self.e.mov_imm32(W16, target);
            self.e.br(X27);
        }
    }

    fn is_backward(&self, target: Key) -> bool {
        (target & !1) <= self.last_insn_addr
    }

    fn emit_align_check(&mut self, bytes: u8, addr_reg: Reg) {
        if bytes <= 1 {
            return;
        }
        let ok = self.e.new_label();
        let fault = self.e.new_label();
        self.e
            .and_imm(false, W17, addr_reg, u64::from(bytes - 1))
            .expect("power of two mask");
        self.e.cbz(false, W17, ok);
        self.e.b(fault);
        self.e.bind(ok);
        self.stubs.push(BlockStub::AlignFault {
            label: fault,
            resume_key: self.cur_key,
            resume_it: self.cur_it,
        });
    }

    fn emit_inst(&mut self, inst: &Inst, pos: (usize, usize)) -> Result<(), CodegenError> {
        let types = &self.types;
        let res_types = inst
            .op
            .signature(&|v: Value| types[v.0 as usize])
            .map_err(|m| CodegenError::UnsupportedOp {
                key: self.key,
                op: m,
            })?;
        // Free dead operands? Wait: compute operand loads before allocating results or allocate results after
        // freeing dead inputs? No — some ops overwrite a scratch register while reading inputs, so load inputs,
        // allocate results, emit, and free dead inputs right after. Keeping results disjoint from live inputs is
        // simplest and safest.
        let mut out_slots = Vec::with_capacity(inst.results.len());
        for (&rv, &rt) in inst.results.iter().zip(&res_types) {
            self.types[rv.0 as usize] = Some(rt);
            out_slots.push(self.alloc.alloc(self.key, rv, rt)?);
        }

        let ops = inst.op.operands();
        self.emit_op(&inst.op, &out_slots)?;
        self.alloc.free_dead(&ops, pos);
        Ok(())
    }

    fn emit_op(&mut self, op: &Op, out: &[Slot]) -> Result<(), CodegenError> {
        match *op {
            Op::Const32(c) => {
                self.e.mov_imm32(W15, c);
                self.store_u32(out[0], W15);
            }
            Op::Const64(c) => {
                self.e.mov_imm64(X15, c);
                self.store_u64(out[0], X15);
            }
            Op::ConstBit(c) => {
                self.e.mov_imm32(W15, u32::from(c));
                self.store_u32(out[0], W15);
            }
            Op::GetReg(r) => {
                self.store_u32(out[0], Reg(r.index() as u8));
            }
            Op::SetReg(r, v) => {
                self.load_u32(Reg(r.index() as u8), v);
            }
            Op::GetQge => {
                self.store_u32(out[0], W21);
            }
            Op::SetQge(v) => {
                self.load_u32(W15, v);
                // 0x080F_0000 is not a single logical immediate; clear and merge Q (bit 27) and GE (19:16).
                self.e.mov_imm32(W16, 0x080F_0000);
                self.e.and_shifted(false, W21, W15, W16, Shift::Lsl, 0);
            }
            Op::SetQ(v) => {
                self.load_u32(W15, v);
                self.e.and_imm(false, W15, W15, 1).expect("mask 1");
                self.e.orr_shifted(false, W21, W21, W15, Shift::Lsl, 27);
            }
            Op::GetNzcv => {
                self.e.mrs(X15, SysReg::Nzcv);
                self.e.and_imm(false, W15, W15, 0xF000_0000).expect("mask");
                self.store_u32(out[0], W15);
            }
            Op::SetNzcv { mask, value } => {
                self.load_u32(W15, value);
                if mask == FlagMask::ALL {
                    self.e.and_imm(false, W15, W15, 0xF000_0000).expect("mask");
                    self.e.msr(SysReg::Nzcv, X15);
                } else {
                    let m = u64::from(mask.nzcv_bits());
                    self.e.mrs(X16, SysReg::Nzcv);
                    self.e
                        .and_imm(false, W16, W16, (!mask.nzcv_bits()) as u64)
                        .expect("mask");
                    self.e.and_imm(false, W15, W15, m).expect("mask");
                    self.e.orr_shifted(false, W16, W16, W15, Shift::Lsl, 0);
                    self.e.msr(SysReg::Nzcv, X16);
                }
            }
            Op::MakeNzcv(n, z, c, v) => {
                self.load_u32(W15, n);
                self.e.lsl_imm(false, W15, W15, 31);
                self.load_u32(W16, z);
                self.e.and_imm(false, W16, W16, 1).expect("mask");
                self.e.orr_shifted(false, W15, W15, W16, Shift::Lsl, 30);
                self.load_u32(W16, c);
                self.e.and_imm(false, W16, W16, 1).expect("mask");
                self.e.orr_shifted(false, W15, W15, W16, Shift::Lsl, 29);
                self.load_u32(W16, v);
                self.e.and_imm(false, W16, W16, 1).expect("mask");
                self.e.orr_shifted(false, W15, W15, W16, Shift::Lsl, 28);
                self.store_u32(out[0], W15);
            }
            Op::FlagOf(flag, v) => {
                self.load_u32(W15, v);
                let bit = flag.bit();
                self.e.ubfm(false, W15, W15, bit, bit);
                self.store_u32(out[0], W15);
            }
            Op::CondHolds(cond) => {
                if cond == Cond::Al {
                    self.e.mov_imm32(W15, 1);
                } else {
                    self.e.cset(false, W15, A64Cond::from_arm(cond));
                }
                self.store_u32(out[0], W15);
            }
            Op::NzcvToI32(v) => {
                self.load_u32(W15, v);
                self.e.and_imm(false, W15, W15, 0xF000_0000).expect("mask");
                self.store_u32(out[0], W15);
            }
            Op::I32ToNzcv(v) => {
                self.load_u32(W15, v);
                self.e.and_imm(false, W15, W15, 0xF000_0000).expect("mask");
                self.store_u32(out[0], W15);
            }
            Op::Unary(uop, v) => {
                self.load_u32(W15, v);
                match uop {
                    UnOp::Not => self.e.mvn(false, W15, W15),
                    UnOp::Clz => self.e.clz(false, W15, W15),
                    UnOp::Rbit => self.e.rbit(false, W15, W15),
                    UnOp::Rev => self.e.rev(false, W15, W15),
                    UnOp::Rev16 => self.e.rev16(false, W15, W15),
                    UnOp::Revsh => {
                        self.e.rev16(false, W15, W15);
                        self.e.sbfm(false, W15, W15, 0, 15);
                    }
                }
                self.store_u32(out[0], W15);
            }
            Op::Binary(bop, a, b) => {
                self.load_u32(W15, a);
                self.load_u32(W16, b);
                match bop {
                    BinOp::Add => self.e.add_reg(false, W15, W15, W16),
                    BinOp::Sub => self.e.sub_reg(false, W15, W15, W16),
                    BinOp::And => self.e.and_shifted(false, W15, W15, W16, Shift::Lsl, 0),
                    BinOp::Orr => self.e.orr_shifted(false, W15, W15, W16, Shift::Lsl, 0),
                    BinOp::Eor => self.e.eor_shifted(false, W15, W15, W16, Shift::Lsl, 0),
                    BinOp::Bic => self.e.bic_shifted(false, W15, W15, W16, Shift::Lsl, 0),
                    BinOp::Orn => self.e.orn_shifted(false, W15, W15, W16, Shift::Lsl, 0),
                    BinOp::Mul => self.e.mul(false, W15, W15, W16),
                    BinOp::UDiv => self.e.udiv(false, W15, W15, W16),
                    BinOp::SDiv => self.e.sdiv(false, W15, W15, W16),
                }
                self.store_u32(out[0], W15);
            }
            Op::Select(cond, a, b) => {
                self.load_u32(W17, cond);
                let l_false = self.e.new_label();
                let l_end = self.e.new_label();
                self.e.cbz(false, W17, l_false);
                match out[0].lanes {
                    1 => {
                        self.load_u32(W15, a);
                        self.store_u32(out[0], W15);
                        self.e.b(l_end);
                        self.e.bind(l_false);
                        self.load_u32(W15, b);
                        self.store_u32(out[0], W15);
                    }
                    2 => {
                        self.load_u64(X15, a);
                        self.store_u64(out[0], X15);
                        self.e.b(l_end);
                        self.e.bind(l_false);
                        self.load_u64(X15, b);
                        self.store_u64(out[0], X15);
                    }
                    _ => {
                        self.load_v128(VReg(30), a);
                        self.store_v128(out[0], VReg(30));
                        self.e.b(l_end);
                        self.e.bind(l_false);
                        self.load_v128(VReg(30), b);
                        self.store_v128(out[0], VReg(30));
                    }
                }
                self.e.bind(l_end);
            }
            Op::IsZero(v) => {
                let sf = self.alloc.get(v).lanes == 2;
                if sf {
                    self.load_u64(X15, v);
                } else {
                    self.load_u32(W15, v);
                }
                self.e.mrs(X26, SysReg::Nzcv);
                self.e.cmp_imm(sf, X15, 0);
                self.e.cset(false, W15, A64Cond::Eq);
                self.e.msr(SysReg::Nzcv, X26);
                self.store_u32(out[0], W15);
            }
            Op::TestBit(bit, v) => {
                let sf = self.alloc.get(v).lanes == 2;
                if sf {
                    self.load_u64(X15, v);
                    self.e.ubfm(true, X15, X15, u32::from(bit), u32::from(bit));
                } else {
                    self.load_u32(W15, v);
                    self.e.ubfm(false, W15, W15, u32::from(bit), u32::from(bit));
                }
                self.store_u32(out[0], W15);
            }
            Op::BitToI32(v) => {
                self.load_u32(W15, v);
                self.e.and_imm(false, W15, W15, 1).expect("mask");
                self.store_u32(out[0], W15);
            }
            Op::Ext {
                signed,
                bits,
                value,
            } => {
                self.load_u32(W15, value);
                if signed {
                    self.e.sbfm(false, W15, W15, 0, u32::from(bits) - 1);
                } else {
                    self.e.ubfm(false, W15, W15, 0, u32::from(bits) - 1);
                }
                self.store_u32(out[0], W15);
            }
            Op::Bfx {
                lsb,
                width,
                signed,
                value,
            } => {
                self.load_u32(W15, value);
                let imms = u32::from(lsb) + u32::from(width) - 1;
                if signed {
                    self.e.sbfm(false, W15, W15, u32::from(lsb), imms);
                } else {
                    self.e.ubfm(false, W15, W15, u32::from(lsb), imms);
                }
                self.store_u32(out[0], W15);
            }
            Op::Bfi {
                lsb,
                width,
                dst,
                src,
            } => {
                self.load_u32(W15, dst);
                self.load_u32(W16, src);
                let immr = (32 - u32::from(lsb)) % 32;
                let imms = u32::from(width) - 1;
                self.e.bfm(false, W15, W16, immr, imms);
                self.store_u32(out[0], W15);
            }
            Op::UMull(a, b) => {
                self.load_u32(W15, a);
                self.load_u32(W16, b);
                self.e.umaddl(X15, W15, W16, XZR);
                self.store_u64(out[0], X15);
            }
            Op::SMull(a, b) => {
                self.load_u32(W15, a);
                self.load_u32(W16, b);
                self.e.smaddl(X15, W15, W16, XZR);
                self.store_u64(out[0], X15);
            }
            Op::Add64(a, b) => {
                self.load_u64(X15, a);
                self.load_u64(X16, b);
                self.e.add_reg(true, X15, X15, X16);
                self.store_u64(out[0], X15);
            }
            Op::Lo32(v) => {
                self.load_u64(X15, v);
                self.store_u32(out[0], W15);
            }
            Op::Hi32(v) => {
                self.load_u64(X15, v);
                self.e.lsr_imm(true, X15, X15, 32);
                self.store_u32(out[0], W15);
            }
            Op::Pair64(lo, hi) => {
                self.load_u32(W15, lo);
                self.load_u32(W16, hi);
                self.e.orr_shifted(true, X15, X15, X16, Shift::Lsl, 32);
                self.store_u64(out[0], X15);
            }
            Op::AddWithCarry(x, y, cin) => {
                self.load_u32(W15, x);
                self.load_u32(W16, y);
                self.load_u32(W17, cin);
                self.e.mrs(X26, SysReg::Nzcv);
                // subs wzr, w17, #1 sets C=1 when cin==1, C=0 when cin==0.
                self.e.subs_imm(false, WZR, W17, 1);
                self.e.adcs(false, W15, W15, W16);
                self.e.mrs(X17, SysReg::Nzcv);
                self.e.msr(SysReg::Nzcv, X26);
                self.store_u32(out[0], W15);
                self.store_u32(out[1], W17);
            }
            Op::ShiftConst {
                kind,
                amount,
                value,
            } => {
                self.load_u32(W15, value);
                let a = u32::from(amount);
                match kind {
                    ShiftKind::Lsl => self.e.lsl_imm(false, W15, W15, a),
                    ShiftKind::Lsr => self.e.lsr_imm(false, W15, W15, a),
                    ShiftKind::Asr => self.e.asr_imm(false, W15, W15, a),
                    ShiftKind::Ror => self.e.ror_imm(false, W15, W15, a),
                }
                self.store_u32(out[0], W15);
            }
            Op::ShiftImm {
                kind,
                imm5,
                value,
                carry,
            } => {
                self.load_u32(W15, value);
                self.load_u32(W16, carry);
                self.e.and_imm(false, W16, W16, 1).expect("mask");
                let a = u32::from(imm5);
                match (kind, a) {
                    (ShiftKind::Lsl, 0) => {
                        self.e.mov_reg(false, W17, W16);
                    }
                    (ShiftKind::Lsl, n) => {
                        let bit = 32 - n;
                        self.e.ubfm(false, W17, W15, bit, bit);
                        self.e.lsl_imm(false, W15, W15, n);
                    }
                    (ShiftKind::Lsr, 0) => {
                        self.e.ubfm(false, W17, W15, 31, 31);
                        self.e.mov_imm32(W15, 0);
                    }
                    (ShiftKind::Lsr, n) => {
                        self.e.ubfm(false, W17, W15, n - 1, n - 1);
                        self.e.lsr_imm(false, W15, W15, n);
                    }
                    (ShiftKind::Asr, 0) => {
                        self.e.ubfm(false, W17, W15, 31, 31);
                        self.e.asr_imm(false, W15, W15, 31);
                    }
                    (ShiftKind::Asr, n) => {
                        self.e.ubfm(false, W17, W15, n - 1, n - 1);
                        self.e.asr_imm(false, W15, W15, n);
                    }
                    (ShiftKind::Ror, 0) => {
                        // RRX: carry_out = x[0], result = (c << 31) | (x >> 1)
                        self.e.ubfm(false, W17, W15, 0, 0);
                        self.e.lsr_imm(false, W15, W15, 1);
                        self.e.orr_shifted(false, W15, W15, W16, Shift::Lsl, 31);
                    }
                    (ShiftKind::Ror, n) => {
                        self.e.ubfm(false, W17, W15, n - 1, n - 1);
                        self.e.ror_imm(false, W15, W15, n);
                    }
                }
                self.store_u32(out[0], W15);
                self.store_u32(out[1], W17);
            }
            Op::ShiftReg {
                kind,
                value,
                amount,
                carry,
            } => {
                self.emit_shift_reg(kind, value, amount, carry, out[0], out[1]);
            }
            Op::ExpandImmA32 { imm12, carry } => {
                let val = arm_expand_imm(u32::from(imm12));
                self.e.mov_imm32(W15, val);
                self.store_u32(out[0], W15);
                if imm12 >> 8 == 0 {
                    self.load_u32(W17, carry);
                    self.e.and_imm(false, W17, W17, 1).expect("mask");
                } else {
                    self.e.mov_imm32(W17, val >> 31);
                }
                self.store_u32(out[1], W17);
            }
            Op::ExpandImmT32 { imm12, carry } => {
                let val = thumb_expand_imm(u32::from(imm12));
                self.e.mov_imm32(W15, val);
                self.store_u32(out[0], W15);
                if imm12 >> 10 == 0 {
                    self.load_u32(W17, carry);
                    self.e.and_imm(false, W17, W17, 1).expect("mask");
                } else {
                    self.e.mov_imm32(W17, val >> 31);
                }
                self.store_u32(out[1], W17);
            }
            Op::Load { size, signed, addr } => {
                self.load_u32(W15, addr);
                match (size, signed) {
                    (MemSize::B8, false) => self.e.ldrb_uxtw(W16, X28, W15),
                    (MemSize::B8, true) => self.e.ldrsb_uxtw(false, W16, X28, W15),
                    (MemSize::B16, false) => self.e.ldrh_uxtw(W16, X28, W15),
                    (MemSize::B16, true) => self.e.ldrsh_uxtw(false, W16, X28, W15),
                    _ => self.e.ldr_uxtw(false, W16, X28, W15),
                }
                self.store_u32(out[0], W16);
            }
            Op::Store { size, addr, value } => {
                self.load_u32(W15, addr);
                self.load_u32(W16, value);
                match size {
                    MemSize::B8 => self.e.strb_uxtw(W16, X28, W15),
                    MemSize::B16 => self.e.strh_uxtw(W16, X28, W15),
                    _ => self.e.str_uxtw(false, W16, X28, W15),
                }
            }
            Op::LoadPair64(addr) => {
                self.load_u32(W15, addr);
                self.e.ldr_uxtw(true, X16, X28, W15);
                self.store_u64(out[0], X16);
            }
            Op::StorePair64 { addr, value } => {
                self.load_u32(W15, addr);
                self.load_u64(X16, value);
                self.e.str_uxtw(true, X16, X28, W15);
            }
            Op::LoadAcq { size, addr } => {
                self.load_u32(W15, addr);
                self.emit_align_check(size.bytes() as u8, W15);
                self.e.add_uxtw(X16, X28, W15, 0);
                let sz = mem_size_code(size);
                self.e.ldar(sz, W17, X16);
                self.store_u32(out[0], W17);
            }
            Op::StoreRel { size, addr, value } => {
                self.load_u32(W15, addr);
                self.emit_align_check(size.bytes() as u8, W15);
                self.load_u32(W17, value);
                self.e.add_uxtw(X16, X28, W15, 0);
                let sz = mem_size_code(size);
                self.e.stlr(sz, W17, X16);
            }
            Op::LoadExcl { size, addr, .. } => {
                // Always acquire (spec §4.5, CO-01).
                self.load_u32(W15, addr);
                self.emit_align_check(size.bytes() as u8, W15);
                self.e.add_uxtw(X16, X28, W15, 0);
                if size == MemSize::B64 {
                    self.e.ldaxp32(W15, W17, X16);
                    self.e.orr_shifted(true, X15, X15, X17, Shift::Lsl, 32);
                    self.store_u64(out[0], X15);
                } else {
                    self.e.ldaxr(mem_size_code(size), W17, X16);
                    self.store_u32(out[0], W17);
                }
            }
            Op::StoreExcl {
                size, addr, value, ..
            } => {
                // Always release (spec §4.5, CO-01).
                self.load_u32(W15, addr);
                self.emit_align_check(size.bytes() as u8, W15);
                self.e.add_uxtw(X16, X28, W15, 0);
                if size == MemSize::B64 {
                    self.load_u64(X15, value);
                    self.e.lsr_imm(true, X25, X15, 32);
                    self.e.stlxp32(W17, W15, W25, X16);
                } else {
                    self.load_u32(W15, value);
                    self.e.stlxr(mem_size_code(size), W17, W15, X16);
                }
                self.store_u32(out[0], W17);
            }
            Op::ClearExcl => {
                self.e.clrex();
            }
            Op::Barrier { kind, option } => match kind {
                Barrier::Dmb => self.e.dmb(u32::from(option)),
                Barrier::Dsb => self.e.dsb(u32::from(option)),
                Barrier::Isb => self.e.isb(u32::from(option)),
            },
            Op::CheckAlign { bytes, addr } => {
                self.load_u32(W15, addr);
                self.emit_align_check(bytes, W15);
            }
            Op::GetTpidr { ro } => {
                let off = if ro { OFF_TPIDRURO } else { OFF_TPIDRURW };
                self.e.ldr(false, W15, X19, off);
                self.store_u32(out[0], W15);
            }
            Op::SetTpidrurw(v) => {
                self.load_u32(W15, v);
                self.e.str(false, W15, X19, OFF_TPIDRURW);
            }
            Op::ReadCounter { .. } => {
                // Exact spec §4.7 inline sequence (CO-11).
                self.e.mrs(X16, SysReg::CntvctEl0);
                self.e.ldr(true, X17, X19, OFF_CNT_SCALE);
                self.e.mul(true, X25, X16, X17);
                self.e.umulh(X26, X16, X17);
                self.e.extr(true, X16, X26, X25, 32);
                self.e.ldr(true, X17, X19, OFF_CNT_OFFSET);
                self.e.sub_reg(true, X16, X16, X17);
                self.store_u64(out[0], X16);
            }
            other => {
                return Err(CodegenError::UnsupportedOp {
                    key: self.key,
                    op: format!("{other:?}"),
                });
            }
        }
        Ok(())
    }

    fn emit_shift_reg(
        &mut self,
        kind: ShiftKind,
        value: Value,
        amount: Value,
        carry: Value,
        out_val: Slot,
        out_carry: Slot,
    ) {
        self.load_u32(W15, value);
        self.load_u32(W16, amount);
        self.e.and_imm(false, W16, W16, 0xFF).expect("mask");
        self.load_u32(W17, carry);
        self.e.and_imm(false, W17, W17, 1).expect("mask");

        self.e.mrs(X26, SysReg::Nzcv);
        let l_done = self.e.new_label();
        let l_zero = self.e.new_label();
        self.e.cbz(false, W16, l_zero);

        match kind {
            ShiftKind::Lsl => {
                let l_ge32 = self.e.new_label();
                let l_gt32 = self.e.new_label();
                self.e.cmp_imm(false, W16, 32);
                self.e.b_cond(A64Cond::Cs, l_ge32);
                // 1..=31: carry = (x >> (32 - a)) & 1, res = x << a
                self.e.mov_imm32(W25, 32);
                self.e.sub_reg(false, W25, W25, W16);
                self.e.lsrv(false, W17, W15, W25);
                self.e.and_imm(false, W17, W17, 1).expect("mask");
                self.e.lslv(false, W15, W15, W16);
                self.e.b(l_done);

                self.e.bind(l_ge32);
                self.e.b_cond(A64Cond::Hi, l_gt32);
                // a == 32: res = 0, carry = x[0]
                self.e.and_imm(false, W17, W15, 1).expect("mask");
                self.e.mov_imm32(W15, 0);
                self.e.b(l_done);

                self.e.bind(l_gt32);
                // a > 32: res = 0, carry = 0
                self.e.mov_imm32(W15, 0);
                self.e.mov_imm32(W17, 0);
            }
            ShiftKind::Lsr => {
                let l_ge32 = self.e.new_label();
                let l_gt32 = self.e.new_label();
                self.e.cmp_imm(false, W16, 32);
                self.e.b_cond(A64Cond::Cs, l_ge32);
                // 1..=31: carry = (x >> (a - 1)) & 1, res = x >> a
                self.e.sub_imm(false, W25, W16, 1);
                self.e.lsrv(false, W17, W15, W25);
                self.e.and_imm(false, W17, W17, 1).expect("mask");
                self.e.lsrv(false, W15, W15, W16);
                self.e.b(l_done);

                self.e.bind(l_ge32);
                self.e.b_cond(A64Cond::Hi, l_gt32);
                // a == 32: res = 0, carry = x[31]
                self.e.ubfm(false, W17, W15, 31, 31);
                self.e.mov_imm32(W15, 0);
                self.e.b(l_done);

                self.e.bind(l_gt32);
                self.e.mov_imm32(W15, 0);
                self.e.mov_imm32(W17, 0);
            }
            ShiftKind::Asr => {
                let l_ge32 = self.e.new_label();
                self.e.cmp_imm(false, W16, 32);
                self.e.b_cond(A64Cond::Cs, l_ge32);
                // 1..=31: carry = (x >>s (a - 1)) & 1, res = x >>s a
                self.e.sub_imm(false, W25, W16, 1);
                self.e.asrv(false, W17, W15, W25);
                self.e.and_imm(false, W17, W17, 1).expect("mask");
                self.e.asrv(false, W15, W15, W16);
                self.e.b(l_done);

                self.e.bind(l_ge32);
                self.e.ubfm(false, W17, W15, 31, 31);
                self.e.asr_imm(false, W15, W15, 31);
            }
            ShiftKind::Ror => {
                let l_mod0 = self.e.new_label();
                self.e.and_imm(false, W25, W16, 31).expect("mask");
                self.e.cbz(false, W25, l_mod0);
                self.e.rorv(false, W15, W15, W25);
                self.e.ubfm(false, W17, W15, 31, 31);
                self.e.b(l_done);

                self.e.bind(l_mod0);
                // Multiple of 32 (nonzero): result = x, carry = x[31].
                self.e.ubfm(false, W17, W15, 31, 31);
            }
        }
        self.e.b(l_done);
        self.e.bind(l_zero);
        // amount == 0: result = x, carry unchanged (already in W15, W17).
        self.e.bind(l_done);
        self.e.msr(SysReg::Nzcv, X26);
        self.store_u32(out_val, W15);
        self.store_u32(out_carry, W17);
    }

    fn emit_term(&mut self, term: &Terminator) -> Result<(), CodegenError> {
        match *term {
            Terminator::Jump(target) => {
                if self.is_backward(target) {
                    let stub = self.e.new_label();
                    dispatch::emit_poll_check(self.e, stub);
                    self.stubs.push(BlockStub::PollHalt {
                        label: stub,
                        target,
                    });
                }
                self.emit_direct_jump(target);
            }
            Terminator::CondJump {
                cond,
                taken,
                fallthrough,
            } => {
                if self.is_backward(taken) {
                    let stub = self.e.new_label();
                    self.e.b_cond(A64Cond::from_arm(cond), stub);
                    self.stubs.push(BlockStub::PollAndJump {
                        label: stub,
                        target: taken,
                    });
                } else if let Some(&tl) = self.labels.get(&taken) {
                    self.e.b_cond(A64Cond::from_arm(cond), tl);
                } else {
                    let skip = self.e.new_label();
                    self.e.b_cond(A64Cond::from_arm(cond).invert(), skip);
                    self.e.mov_imm32(W16, taken);
                    self.e.br(X27);
                    self.e.bind(skip);
                }
                if self.is_backward(fallthrough) {
                    let stub = self.e.new_label();
                    dispatch::emit_poll_check(self.e, stub);
                    self.stubs.push(BlockStub::PollHalt {
                        label: stub,
                        target: fallthrough,
                    });
                }
                self.emit_direct_jump(fallthrough);
            }
            Terminator::TestJump {
                test,
                taken,
                fallthrough,
            } => {
                self.load_u32(W15, test);
                self.alloc.free_term_dead(test, self.block.body.len());
                if self.is_backward(taken) {
                    let stub = self.e.new_label();
                    self.e.cbnz(false, W15, stub);
                    self.stubs.push(BlockStub::PollAndJump {
                        label: stub,
                        target: taken,
                    });
                } else if let Some(&tl) = self.labels.get(&taken) {
                    self.e.cbnz(false, W15, tl);
                } else {
                    let skip = self.e.new_label();
                    self.e.cbz(false, W15, skip);
                    self.e.mov_imm32(W16, taken);
                    self.e.br(X27);
                    self.e.bind(skip);
                }
                self.emit_direct_jump(fallthrough);
            }
            Terminator::Call { target, ret } => {
                let ret_label =
                    self.labels
                        .get(&ret)
                        .copied()
                        .ok_or_else(|| CodegenError::UnsupportedOp {
                            key: self.key,
                            op: format!("missing return entry {ret:#010x}"),
                        })?;
                let poll = self.e.new_label();
                dispatch::emit_call_push_ring(self.e, ret, ret_label, poll);
                self.stubs.push(BlockStub::PollHalt {
                    label: poll,
                    target,
                });
                self.emit_direct_jump(target);
            }
            Terminator::CallIndirect { key, ret } => {
                let ret_label =
                    self.labels
                        .get(&ret)
                        .copied()
                        .ok_or_else(|| CodegenError::UnsupportedOp {
                            key: self.key,
                            op: format!("missing return entry {ret:#010x}"),
                        })?;
                self.load_u32(W16, key);
                self.alloc.free_term_dead(key, self.block.body.len());
                let poll = self.e.new_label();
                dispatch::emit_call_push_ring(self.e, ret, ret_label, poll);
                self.stubs.push(BlockStub::PollHaltW16 { label: poll });
                dispatch::emit_indirect_dispatch(self.e);
            }
            Terminator::IndirectJump { key, kind } => {
                self.load_u32(W16, key);
                self.alloc.free_term_dead(key, self.block.body.len());
                match kind {
                    JumpKind::Return => dispatch::emit_return_ring(self.e),
                    JumpKind::Other => dispatch::emit_indirect_dispatch(self.e),
                }
            }
            Terminator::Halt {
                reason,
                info,
                resume,
                resume_it,
            } => {
                dispatch::emit_halt(self.e, self.exit_common, reason, info, resume, resume_it);
            }
            Terminator::If {
                cond,
                ref then,
                ref otherwise,
            } => {
                let else_l = self.e.new_label();
                self.e.b_cond(A64Cond::from_arm(cond).invert(), else_l);
                self.emit_term(then)?;
                self.e.bind(else_l);
                self.emit_term(otherwise)?;
            }
        }
        Ok(())
    }
}

const fn mem_size_code(size: MemSize) -> u32 {
    match size {
        MemSize::B8 => 0,
        MemSize::B16 => 1,
        MemSize::B32 => 2,
        MemSize::B64 => 3,
    }
}
