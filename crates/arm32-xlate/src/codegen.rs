// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! IR → AArch64 code generation (arm32.md §3, §4, §5, §6.3).
//!
//! This stage translates the integer, flag, shifter, multiply, DSP, memory (plain, pair, acquire/release, exclusive,
//! barrier, alignment checks), system (`TPIDR*`, `CNTVCT`/`CNTPCT`), VFP (with per-block FP mode tracking), all
//! non-crypto Advanced SIMD (NEON) ops (in `codegen_neon`) and control-flow ops, plus HLE stubs and
//! `REVMAP` emission. `Op::Crc32` and `Op::CheckEndian`, which only the interpreter runs, are not translated: a
//! block holding one exits with `Halt Fallback` (`fallback::NO_CODEGEN`, arm32.md §6.3), and the interpreter runs
//! it. Crypto instructions take the fallback at lowering.
//!
//! Invariants:
//! - `x18`, `x24` and `sp` are never modified.
//! - Host `NZCV` holds guest `APSR.NZCV` at every guest instruction boundary and across every non-flag-writing op.
//! - Host `FPCR` is in VFP mode at every block entry, exit and `VMSR`.
//! - SSA values live in 32-bit-aligned lane slots across `v16..=v26` (44 lanes), freed immediately after their
//!   last use, leaving `v27..=v31` as dedicated per-op vector scratches.

use core::fmt;
use std::borrow::Cow;
use std::collections::BTreeMap;

use arm32_core::block::BuiltBlock;
use arm32_core::decode::a32::arm_expand_imm;
use arm32_core::decode::t32::thumb_expand_imm;
use arm32_core::decode::{
    Barrier, FpRounding, FpSize, MemSize, ParKind, ParOp, QOp, next_it_state,
};
use arm32_core::format::{EntryRecord, RevmapKind, RevmapRecord};
use arm32_core::ir::{
    BinOp, Block, FBinOp, FUnOp, FlagMask, Inst, JumpKind, Key, Op, Stmt, Terminator, Type, UnOp,
    Value,
};
use arm32_core::lower::fallback;
use arm32_core::state::{FPSCR_CUMULATIVE, FPSCR_MASK};
use arm32_core::{Cond, HaltReason, ItState, ShiftKind};

use crate::discover::{Discovery, Image};
use crate::dispatch;
use crate::emit_a64::{
    Cond as A64Cond, EmitError, Emitter, Label, Reg, Shift, SysReg, VReg, W15, W16, W17, W21, W25,
    W30, WZR, X15, X16, X17, X19, X25, X26, X27, X28, XZR, encode_logical_imm,
};

/// Offset of `GuestState::nzcv` (`0x040`).
#[allow(dead_code)]
const OFF_NZCV: u32 = 0x040;
/// Offset of `GuestState::fpscr` (`0x048`).
const OFF_FPSCR: u32 = 0x048;
/// Offset of `GuestState::tpidrurw` (`0x050`).
const OFF_TPIDRURW: u32 = 0x050;
/// Offset of `GuestState::tpidruro` (`0x054`).
const OFF_TPIDRURO: u32 = 0x054;
/// Offset of `GuestState::cnt_scale` (`0x1B8`).
const OFF_CNT_SCALE: u32 = 0x1B8;
/// Offset of `GuestState::cnt_offset` (`0x1C0`).
const OFF_CNT_OFFSET: u32 = 0x1C0;

/// Check halfway through the reserve. The remaining 128 KiB covers one guest instruction
/// (including any guarded body), its new branch fixups and the block terminator.
/// A full block of structure loads can exceed the entire reserve.
const ISLAND_RESERVE: usize = 256 * 1024;
/// B's reach in bytes, either way.
const B_REACH_BYTES: usize = 1 << 27;

/// First and count of scratch vector registers used as SSA value slots (`v16..=v26`).
const SLOT_V_BASE: u8 = 16;
const SLOT_V_COUNT: u8 = 11;
const SLOT_LANES: usize = (SLOT_V_COUNT as usize) * 4;

/// Dedicated per-op scratch vector registers (`v27..=v31`, also used by `VTBL`/`VTBX` and `VRECPS`/`VRSQRTS`).
pub(crate) const V27: VReg = VReg(27);
pub(crate) const V28: VReg = VReg(28);
pub(crate) const V29: VReg = VReg(29);
pub(crate) const V30: VReg = VReg(30);
pub(crate) const V31: VReg = VReg(31);

/// Tracked host `FPCR` mode within a block (arm32.md §4.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FpMode {
    Vfp,
    NeonStd,
}

/// Output of [`translate_blocks`].
#[derive(Clone, Debug)]
pub struct CompiledCode {
    /// Emitted AArch64 machine code (`CODE` section; offset 0 = `exit_common`).
    pub code: Vec<u8>,
    /// Sorted `ENTRIES` records (every block entry and every HLE stub).
    pub entries: Vec<EntryRecord>,
    /// Strictly ascending `REVMAP` records starting at `code_off == 0`.
    pub revmap: Vec<RevmapRecord>,
    /// The blocks code generation could not translate, sorted by key, with the reason. Each key exits with
    /// `Halt Fallback` ([`fallback::NO_CODEGEN`]) instead, and the interpreter runs the block.
    pub untranslated: Vec<(Key, CodegenError)>,
}

/// A translated block that can end with an exclusive reservation open, and the keys it hands over to directly.
struct OpenExclusive {
    key: Key,
    /// Its direct branch targets, which are translated unless listed as untranslated.
    next: Vec<Key>,
    /// Where a `Halt Poll` inside an IT block resumes: the interpreter finishes that IT block.
    in_it: Option<Key>,
}

/// Whether `block` can end with a reservation open: an `LDREX*` runs, and no unconditional `STREX*` or `CLREX` after
/// it. A guarded `LDREX*` counts as open; a guarded `STREX*` or `CLREX` closes nothing.
fn open_at_end(block: &Block) -> bool {
    let mut open = false;
    for stmt in &block.body {
        match stmt {
            Stmt::Inst(i) => match i.op {
                Op::LoadExcl { .. } => open = true,
                Op::StoreExcl { .. } | Op::ClearExcl => open = false,
                _ => {}
            },
            Stmt::Guarded { body, .. } => {
                if body.iter().any(|i| matches!(i.op, Op::LoadExcl { .. })) {
                    open = true;
                }
            }
        }
    }
    open
}

/// The keys a terminator branches to directly, and where a `Halt Poll` inside an IT block resumes.
fn handoffs(t: &Terminator, next: &mut Vec<Key>, in_it: &mut Option<Key>) {
    match t {
        Terminator::Jump(k) => next.push(*k),
        Terminator::CondJump {
            taken, fallthrough, ..
        }
        | Terminator::TestJump {
            taken, fallthrough, ..
        } => next.extend([*taken, *fallthrough]),
        Terminator::Call { target, .. } => next.push(*target),
        Terminator::Halt {
            reason: HaltReason::Poll,
            resume,
            resume_it,
            ..
        } if resume_it.in_it() => *in_it = Some(*resume),
        Terminator::If {
            then, otherwise, ..
        } => {
            handoffs(then, next, in_it);
            handoffs(otherwise, next, in_it);
        }
        _ => {}
    }
}

/// Why one pass of [`translate_blocks`] stopped.
enum PassError {
    /// One block could not be translated; the next pass gives it a fallback exit.
    Block(Key, CodegenError),
    /// Nothing can be translated.
    Whole(CodegenError),
}

/// Errors returned by [`translate_blocks`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodegenError {
    OutOfSlots {
        key: Key,
    },
    UnsupportedOp {
        key: Key,
        op: String,
    },
    Emit(EmitError),
    /// Two HLE bindings name the same key with different IDs.
    HleConflict {
        key: Key,
    },
    /// A block or HLE binding key that is not a valid entry key (arm32.md §5.1).
    BadKey {
        key: Key,
    },
    /// A discovered block that did not build again; the block gets a fallback exit.
    Build {
        key: Key,
        message: String,
    },
    /// A block that can end with an exclusive reservation open and hands over to `next`, which the interpreter
    /// runs. Its exit runs `clrex`, so an `STREX*` there would always fail; the interpreter runs both (arm32.md §6.3).
    SplitExclusive {
        key: Key,
        next: Key,
    },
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
            CodegenError::HleConflict { key } => {
                write!(f, "key {key:#010x}: conflicting HLE bindings")
            }
            CodegenError::BadKey { key } => write!(f, "invalid entry key {key:#010x}"),
            CodegenError::Build { key, message } => {
                write!(f, "block {key:#010x}: does not build again: {message}")
            }
            CodegenError::SplitExclusive { key, next } => write!(
                f,
                "block {key:#010x}: leaves an exclusive reservation open into {next:#010x}, which the interpreter runs"
            ),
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
pub(crate) struct Slot {
    pub(crate) v: u8,     // offset from SLOT_V_BASE (0..11)
    pub(crate) lane: u32, // 32-bit lane index (0..4)
    pub(crate) lanes: u8, // 1, 2 or 4
}

impl Slot {
    pub(crate) fn vreg(self) -> VReg {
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

pub(crate) struct SlotAlloc {
    used: u64,
    slots: Vec<Option<Slot>>,
    /// The position of each value's last read, `None` for a value nobody reads (released once defined).
    last_use: Vec<Option<(usize, usize)>>,
}

impl SlotAlloc {
    fn new(block: &Block) -> SlotAlloc {
        let n = block.values as usize;
        let mut last_use = vec![None; n];
        for (si, stmt) in block.body.iter().enumerate() {
            match stmt {
                Stmt::Inst(inst) => {
                    for v in inst.op.operands() {
                        last_use[v.0 as usize] = Some((si, 0));
                    }
                }
                Stmt::Guarded { body, .. } => {
                    for (ii, inst) in body.iter().enumerate() {
                        for v in inst.op.operands() {
                            last_use[v.0 as usize] = Some((si, ii));
                        }
                    }
                }
            }
        }
        for v in block.term.operands() {
            last_use[v.0 as usize] = Some((block.body.len(), 0));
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

    pub(crate) fn get(&self, val: Value) -> Slot {
        self.slots[val.0 as usize].expect("SSA value used before def")
    }

    fn free_dead(&mut self, ops: &[Value], pos: (usize, usize)) {
        for &v in ops {
            if self.last_use[v.0 as usize] == Some(pos) {
                if let Some(s) = self.slots[v.0 as usize] {
                    self.used &= !s.mask();
                }
            }
        }
    }

    /// Releases the slots of results that nothing reads, right after their defining op is emitted.
    fn free_unread(&mut self, results: &[Value]) {
        for &v in results {
            if self.last_use[v.0 as usize].is_none() {
                if let Some(s) = self.slots[v.0 as usize] {
                    self.used &= !s.mask();
                }
            }
        }
    }

    fn free_term_dead(&mut self, val: Value, body_len: usize) {
        if self.last_use[val.0 as usize] == Some((body_len, 0)) {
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
///
/// A block that cannot be translated does not stop the others: it gets a `Halt Fallback` exit at its key and is listed
/// in [`CompiledCode::untranslated`]. The translation then starts again, so the output is the same as if that block
/// had been a fallback exit from the start. A translated block that can leave an exclusive reservation open into an
/// untranslated block, or into the rest of an IT block, joins them, until no such block is left. Only conflicting HLE
/// bindings, a bad key or a branch out of reach fail it.
pub fn translate_blocks(
    blocks: &BTreeMap<Key, BuiltBlock>,
    hles: &[(Key, u32)],
) -> Result<CompiledCode, CodegenError> {
    translate_all(
        blocks.keys().copied(),
        &mut |key| Ok(Cow::Borrowed(&blocks[&key])),
        hles,
    )
}

/// [`translate`]'s options.
#[derive(Clone, Copy, Debug, Default)]
pub struct TranslateOptions {
    /// Run dead-flag elimination ([`crate::opt::optimize_built`]) on each block before it is translated.
    pub optimize: bool,
}

/// Translates every block of `discovery` and the HLE bindings, as [`translate_blocks`] does, but builds each block
/// again from `modules` (the ones discovery ran on) as it gets to it, and drops it once translated. Only one block's
/// IR is in memory at a time; the output is the same as building all of them first.
pub fn translate(
    modules: &[Image<'_>],
    discovery: &Discovery,
    hles: &[(Key, u32)],
    opts: &TranslateOptions,
) -> Result<CompiledCode, CodegenError> {
    let mut build = |key: Key| {
        let mut built = discovery
            .build(modules, key)
            .map_err(|e| CodegenError::Build {
                key,
                message: e.to_string(),
            })?;
        if opts.optimize {
            crate::opt::optimize_built(&mut built);
        }
        Ok(Cow::Owned(built))
    };
    translate_all(discovery.blocks.keys().copied(), &mut build, hles)
}

/// Gives the block at a key, built or borrowed, or why there is none.
type GetBlock<'a, 'b> = dyn FnMut(Key) -> Result<Cow<'b, BuiltBlock>, CodegenError> + 'a;

fn translate_all<'b>(
    keys: impl Iterator<Item = Key> + Clone,
    get: &mut GetBlock<'_, 'b>,
    hles: &[(Key, u32)],
) -> Result<CompiledCode, CodegenError> {
    let mut untranslated = BTreeMap::new();
    loop {
        match translate_pass(keys.clone(), get, hles, &untranslated) {
            Ok((mut compiled, open)) => {
                let split: Vec<(Key, Key)> = open
                    .iter()
                    .filter_map(|o| {
                        o.next
                            .iter()
                            .copied()
                            .find(|k| untranslated.contains_key(k))
                            .or(o.in_it)
                            .map(|next| (o.key, next))
                    })
                    .collect();
                if split.is_empty() {
                    compiled.untranslated = untranslated.into_iter().collect();
                    return Ok(compiled);
                }
                for (key, next) in split {
                    untranslated.insert(key, CodegenError::SplitExclusive { key, next });
                }
            }
            Err(PassError::Block(key, e)) => {
                untranslated.insert(key, e);
            }
            Err(PassError::Whole(e)) => return Err(e),
        }
    }
}

fn translate_pass<'b>(
    keys: impl Iterator<Item = Key> + Clone,
    get: &mut GetBlock<'_, 'b>,
    hles: &[(Key, u32)],
    untranslated: &BTreeMap<Key, CodegenError>,
) -> Result<(CompiledCode, Vec<OpenExclusive>), PassError> {
    let mut e = Emitter::new();
    let mut open = Vec::new();
    let mut revmap: Vec<RevmapRecord> = Vec::new();
    let mut entries: Vec<EntryRecord> = Vec::new();

    // Offset 0: `exit_common` (arm32.md §6.3).
    let exit_common = dispatch::emit_exit_common(&mut e);
    revmap.push(RevmapRecord {
        code_off: 0,
        key: 0,
        it_state: 0,
        kind: RevmapKind::Stub as u8,
    });

    // Allocate labels for all compiled blocks and HLE stubs.
    let mut block_labels: BTreeMap<Key, Label> = BTreeMap::new();
    for key in keys.clone() {
        block_labels.insert(key, e.new_label());
    }
    // One binding per key: identical repeats collapse, conflicting IDs are refused. A binding takes precedence over
    // a block at its key, which gets the exit stub instead of a translation (arm32.md §6.6).
    let mut hle_sorted: Vec<(Key, u32)> = hles.to_vec();
    hle_sorted.sort_unstable();
    hle_sorted.dedup();
    if let Some(w) = hle_sorted.windows(2).find(|w| w[0].0 == w[1].0) {
        return Err(PassError::Whole(CodegenError::HleConflict { key: w[0].0 }));
    }
    if let Some(key) = keys
        .clone()
        .chain(hle_sorted.iter().map(|&(k, _)| k))
        .find(|&k| k & 3 == 2)
    {
        return Err(PassError::Whole(CodegenError::BadKey { key }));
    }
    for &(key, _) in &hle_sorted {
        block_labels.entry(key).or_insert_with(|| e.new_label());
    }
    let hle_bound = |key: Key| hle_sorted.binary_search_by_key(&key, |&(k, _)| k).is_ok();
    let label_keys: BTreeMap<Label, Key> = block_labels.iter().map(|(&k, &l)| (l, k)).collect();
    // Veneers for forward branches about to fall out of reach (arm32.md §6.3), placed between blocks. Each gets a
    // REVMAP stub record naming the key it resumes.
    let place_island = |e: &mut Emitter, revmap: &mut Vec<RevmapRecord>, near: Key| {
        for v in e.island(ISLAND_RESERVE) {
            let key = label_keys.get(&v.target).copied().unwrap_or(near);
            push_revmap(
                revmap,
                v.offset as u32,
                key,
                ItState::NONE,
                RevmapKind::Stub,
            );
        }
    };

    for key in keys {
        if hle_bound(key) {
            continue;
        }
        let built = get(key);
        place_island(&mut e, &mut revmap, key);
        let label = block_labels[&key];
        e.bind(label);
        let entry_off = e.offset_bytes() as u32;
        entries.push(EntryRecord {
            key,
            code_off: entry_off,
        });
        let built = match (built, untranslated.contains_key(&key)) {
            (Ok(b), false) => b,
            (Err(err), false) => return Err(PassError::Block(key, err)),
            (built, true) => {
                let it = built.as_ref().map_or(ItState::NONE, |b| b.block.entry_it);
                push_revmap(&mut revmap, entry_off, key, it, RevmapKind::Stub);
                dispatch::emit_halt(
                    &mut e,
                    exit_common,
                    HaltReason::Fallback,
                    fallback::NO_CODEGEN,
                    key,
                    it,
                );
                continue;
            }
        };
        let built: &BuiltBlock = &built;
        if open_at_end(&built.block) {
            let (mut next, mut in_it) = (Vec::new(), None);
            handoffs(&built.block.term, &mut next, &mut in_it);
            open.push(OpenExclusive { key, next, in_it });
        }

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
            fp_mode: FpMode::Vfp,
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
            // IT, hints and optimized-away instructions share the next owner's start.
            // The last instruction at this index is the one that emits the statement.
            if st < insn_at.len() {
                insn_at[st] = Some(ii);
            }
        }

        let mut checkpoint = cx.e.offset_bytes();
        for (si, stmt) in built.block.body.iter().enumerate() {
            if let Some(ii) = insn_at[si] {
                let insn = &built.insns[ii];
                let ik = arm32_core::lower::key(insn.addr, insn.state);
                let iit = insn_its[ii];
                if cx.e.offset_bytes() - checkpoint >= ISLAND_RESERVE / 2 {
                    place_island(cx.e, &mut revmap, ik);
                    checkpoint = cx.e.offset_bytes();
                }
                cx.cur_key = ik;
                cx.cur_it = iit;
                let off = cx.e.offset_bytes() as u32;
                push_revmap(&mut revmap, off, ik, iit, RevmapKind::Insn);
            }
            match stmt {
                Stmt::Inst(inst) => {
                    cx.emit_inst(inst, (si, 0))
                        .map_err(|e| PassError::Block(key, e))?;
                }
                Stmt::Guarded { cond, body } => {
                    let skip = cx.e.new_label();
                    cx.e.b_cond(A64Cond::from_arm(*cond).invert(), skip);
                    let entry_mode = cx.fp_mode;
                    for (ii, inst) in body.iter().enumerate() {
                        cx.emit_inst(inst, (si, ii))
                            .map_err(|e| PassError::Block(key, e))?;
                    }
                    cx.ensure_fp_mode(entry_mode);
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
            if built.starts.last() == Some(&built.block.body.len()) {
                push_revmap(&mut revmap, off, ik, lit, RevmapKind::Insn);
            }
        }
        // Block terminators always execute in VFP mode (arm32.md §4.6).
        cx.ensure_fp_mode(FpMode::Vfp);
        let term = built.block.term.clone();
        cx.emit_term(&term).map_err(|e| PassError::Block(key, e))?;

        // Out-of-line stubs for this block.
        let stubs = core::mem::take(&mut cx.stubs);
        for stub in stubs {
            if cx.e.offset_bytes() - checkpoint >= ISLAND_RESERVE / 2 {
                place_island(cx.e, &mut revmap, key);
                checkpoint = cx.e.offset_bytes();
            }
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
                    dispatch::emit_branch_exit(cx.e, exit_common);
                }
            }
        }
    }

    // Emit HLE exit stubs (arm32.md §6.6).
    for &(key, id) in &hle_sorted {
        place_island(&mut e, &mut revmap, key);
        let label = block_labels[&key];
        e.bind(label);
        let off = e.offset_bytes() as u32;
        entries.push(EntryRecord { key, code_off: off });
        push_revmap(&mut revmap, off, key, ItState::NONE, RevmapKind::Stub);
        dispatch::emit_hle_stub(&mut e, exit_common, key, id);
    }

    entries.sort_by_key(|x| x.key);
    revmap.sort_by_key(|x| x.code_off);
    let code = e
        .finish()
        .map_err(|e| PassError::Whole(CodegenError::Emit(e)))?;
    Ok((
        CompiledCode {
            code,
            entries,
            revmap,
            untranslated: Vec::new(),
        },
        open,
    ))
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

pub(crate) struct BlockCx<'a> {
    pub(crate) e: &'a mut Emitter,
    pub(crate) key: Key,
    block: &'a Block,
    pub(crate) alloc: SlotAlloc,
    types: Vec<Option<Type>>,
    labels: &'a BTreeMap<Key, Label>,
    exit_common: Label,
    stubs: Vec<BlockStub>,
    cur_key: Key,
    cur_it: ItState,
    last_insn_addr: u32,
    fp_mode: FpMode,
}

impl BlockCx<'_> {
    pub(crate) fn ensure_fp_mode(&mut self, mode: FpMode) {
        if self.fp_mode == mode {
            return;
        }
        self.e.ldr(false, W16, X19, OFF_FPSCR);
        match mode {
            FpMode::Vfp => {
                // FPCR control bits: AHP(26), DN(25), FZ(24), RMode(23:22).
                self.e
                    .and_imm(false, W16, W16, 0x07C0_0000)
                    .expect("fpcr vfp mask");
            }
            FpMode::NeonStd => {
                // Keep AHP(26); force DN(25)=1, FZ(24)=1, RMode(23:22)=0.
                self.e
                    .and_imm(false, W16, W16, 0x0400_0000)
                    .expect("fpcr ahp mask");
                self.e
                    .orr_imm(false, W16, W16, 0x0300_0000)
                    .expect("fpcr dn|fz mask");
            }
        }
        self.e.msr(SysReg::Fpcr, X16);
        self.fp_mode = mode;
    }

    fn load_fp(&mut self, is_f64: bool, vd: VReg, v: Value) {
        if is_f64 {
            self.load_u64(X15, v);
            self.e.fmov_to_v(true, vd, X15);
        } else {
            self.load_u32(W15, v);
            self.e.fmov_to_v(false, vd, W15);
        }
    }

    fn store_fp(&mut self, is_f64: bool, s: Slot, vn: VReg) {
        if is_f64 {
            self.e.fmov_from_v(true, X15, vn);
            self.store_u64(s, X15);
        } else {
            self.e.fmov_from_v(false, W15, vn);
            self.store_u32(s, W15);
        }
    }
    pub(crate) fn load_u32(&mut self, rd: Reg, v: Value) {
        let s = self.alloc.get(v);
        self.e.umov(4, rd, s.vreg(), s.lane);
    }

    pub(crate) fn store_u32(&mut self, s: Slot, rn: Reg) {
        self.e.ins_gp(4, s.vreg(), s.lane, rn);
    }

    pub(crate) fn load_u64(&mut self, rd: Reg, v: Value) {
        let s = self.alloc.get(v);
        self.e.umov(8, rd, s.vreg(), s.lane / 2);
    }

    pub(crate) fn store_u64(&mut self, s: Slot, rn: Reg) {
        self.e.ins_gp(8, s.vreg(), s.lane / 2, rn);
    }

    pub(crate) fn load_v128(&mut self, vd: VReg, v: Value) {
        let s = self.alloc.get(v);
        self.e.orr_v(true, vd, s.vreg(), s.vreg());
    }

    pub(crate) fn store_v128(&mut self, s: Slot, vn: VReg) {
        self.e.orr_v(true, s.vreg(), vn, vn);
    }

    pub(crate) fn load_vec(&mut self, q: bool, vd: VReg, v: Value) {
        if q {
            self.load_v128(vd, v);
        } else {
            self.load_u64(X15, v);
            self.e.fmov_to_v(true, vd, X15);
        }
    }

    pub(crate) fn store_vec(&mut self, q: bool, s: Slot, vn: VReg) {
        if q {
            self.store_v128(s, vn);
        } else {
            self.e.fmov_from_v(true, X15, vn);
            self.store_u64(s, X15);
        }
    }

    /// Sets `lr` and checks the poll point for a call, and pushes the return-address ring when the return address has
    /// a block. A call at the end of `.text` has none, and its return goes through the dispatcher (arm32.md §4.8).
    fn emit_call_prefix(&mut self, ret: Key, poll: Label) {
        match self.labels.get(&ret) {
            Some(&ret_label) => dispatch::emit_call_push_ring(self.e, ret, ret_label, poll),
            None => dispatch::emit_call_set_lr(self.e, ret, poll),
        }
    }

    fn emit_direct_jump(&mut self, target: Key) {
        // A block bound more than B's ±128 MiB back is reached through the dispatcher, which needs only w16.
        let far = |e: &Emitter, l: Label| {
            e.label_offset(l)
                .is_some_and(|off| e.offset_bytes() - off >= B_REACH_BYTES)
        };
        if let Some(&l) = self.labels.get(&target).filter(|&&l| !far(self.e, l)) {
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
        // freeing dead inputs? No: some ops overwrite a scratch register while reading inputs, so load inputs,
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
        self.alloc.free_unread(&inst.results);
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
                    let m = mask.nzcv_bits();
                    self.e.mrs(X16, SysReg::Nzcv);
                    if encode_logical_imm(u64::from(m), false).is_some()
                        && encode_logical_imm(u64::from(!m), false).is_some()
                    {
                        self.e
                            .and_imm(false, W16, W16, u64::from(!m))
                            .expect("mask");
                        self.e.and_imm(false, W15, W15, u64::from(m)).expect("mask");
                    } else {
                        // Separated runs (N and C, say) are no logical immediate: use the mask in a register.
                        self.e.mov_imm32(W17, m);
                        self.e.bic_shifted(false, W16, W16, W17, Shift::Lsl, 0);
                        self.e.and_shifted(false, W15, W15, W17, Shift::Lsl, 0);
                    }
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
                // Always acquire (arm32.md §4.5, CO-01).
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
                // Always release (arm32.md §4.5, CO-01).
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
                // Exact arm32.md §4.7 inline sequence (CO-11).
                self.e.mrs(X16, SysReg::CntvctEl0);
                self.e.ldr(true, X17, X19, OFF_CNT_SCALE);
                self.e.mul(true, X25, X16, X17);
                self.e.umulh(X26, X16, X17);
                self.e.extr(true, X16, X26, X25, 32);
                self.e.ldr(true, X17, X19, OFF_CNT_OFFSET);
                self.e.sub_reg(true, X16, X16, X17);
                self.store_u64(out[0], X16);
            }
            // ---- DSP and saturating ops ----
            Op::SSat { bits, value } => {
                self.load_u32(W15, value);
                if bits >= 32 {
                    self.store_u32(out[0], W15);
                    self.store_u32(out[1], WZR);
                } else {
                    self.e.mrs(X26, SysReg::Nzcv);
                    self.emit_sat_s32(W15, W25, bits, W30);
                    self.e.msr(SysReg::Nzcv, X26);
                    self.store_u32(out[0], W15);
                    self.store_u32(out[1], W25);
                }
            }
            Op::USat { bits, value } => {
                self.load_u32(W15, value);
                self.e.mrs(X26, SysReg::Nzcv);
                self.emit_sat_u32(W15, W25, bits, W30);
                self.e.msr(SysReg::Nzcv, X26);
                self.store_u32(out[0], W15);
                self.store_u32(out[1], W25);
            }
            Op::SSat16 { bits, value } | Op::USat16 { bits, value } => {
                let signed = matches!(op, Op::SSat16 { .. });
                self.load_u32(W15, value);
                self.e.mrs(X26, SysReg::Nzcv);
                // Lane 0 (low halfword, sign-extended to 32 bits).
                self.e.sbfm(false, W16, W15, 0, 15);
                if signed {
                    self.emit_sat_s32(W16, W25, bits, W30);
                } else {
                    self.emit_sat_u32(W16, W25, bits, W30);
                }
                self.e.ubfm(false, W16, W16, 0, 15);
                // Lane 1 (high halfword, sign-extended to 32 bits).
                self.e.sbfm(false, W15, W15, 16, 31);
                if signed {
                    self.emit_sat_s32(W15, W17, bits, W30);
                } else {
                    self.emit_sat_u32(W15, W17, bits, W30);
                }
                self.e.bfm(false, W16, W15, 16, 15);
                self.e.orr_shifted(false, W25, W25, W17, Shift::Lsl, 0);
                self.e.msr(SysReg::Nzcv, X26);
                self.store_u32(out[0], W16);
                self.store_u32(out[1], W25);
            }
            Op::QArith { op: q_op, rm, rn } => {
                self.emit_qarith(q_op, rm, rn, out[0], out[1]);
            }
            Op::Par {
                op: par_op,
                kind,
                rn,
                rm,
            } => {
                self.emit_par(par_op, kind, rn, rm, out[0], out[1]);
            }
            Op::Sel { rn, rm, ge } => {
                self.load_u32(W15, rn);
                self.load_u32(W16, rm);
                self.load_u32(W17, ge);
                self.e.mrs(X26, SysReg::Nzcv);
                self.e.mov_imm32(W25, 0);
                for i in 0..4u32 {
                    self.e
                        .ands_imm(false, WZR, W17, 1u64 << (16 + i))
                        .expect("ge bit");
                    self.e.csel(false, W30, W15, W16, A64Cond::Ne);
                    if i > 0 {
                        self.e.lsr_imm(false, W30, W30, 8 * i);
                    }
                    self.e.bfm(false, W25, W30, (32 - 8 * i) % 32, 7);
                }
                self.e.msr(SysReg::Nzcv, X26);
                self.store_u32(out[0], W25);
            }
            Op::Usad8(x, y) => {
                self.load_u32(W15, x);
                self.load_u32(W16, y);
                self.e.mrs(X26, SysReg::Nzcv);
                self.e.mov_imm32(W25, 0);
                for i in 0..4u32 {
                    self.e.ubfm(false, W17, W15, 8 * i, 8 * i + 7);
                    self.e.ubfm(false, W30, W16, 8 * i, 8 * i + 7);
                    self.e.subs_shifted(false, W17, W17, W30, Shift::Lsl, 0);
                    self.e.csneg(false, W17, W17, W17, A64Cond::Pl);
                    self.e.add_reg(false, W25, W25, W17);
                }
                self.e.msr(SysReg::Nzcv, X26);
                self.store_u32(out[0], W25);
            }
            Op::MulHalf {
                n_top,
                m_top,
                rn,
                rm,
                ra,
            } => {
                self.load_u32(W15, rn);
                let (nl, nh) = if n_top { (16, 31) } else { (0, 15) };
                self.e.sbfm(true, X15, X15, nl, nh);
                self.load_u32(W16, rm);
                let (ml, mh) = if m_top { (16, 31) } else { (0, 15) };
                self.e.sbfm(true, X16, X16, ml, mh);
                self.e.mul(true, X15, X15, X16);
                if let Some(a) = ra {
                    self.load_u32(W16, a);
                    self.e.sbfm(true, X16, X16, 0, 31);
                    self.e.add_reg(true, X15, X15, X16);
                    self.emit_check_i32_overflow(X15, W25);
                } else {
                    self.e.mov_imm32(W25, 0);
                }
                self.store_u32(out[0], W15);
                self.store_u32(out[1], W25);
            }
            Op::MulWord { m_top, rn, rm, ra } => {
                self.load_u32(W15, rn);
                self.e.sbfm(true, X15, X15, 0, 31);
                self.load_u32(W16, rm);
                let (ml, mh) = if m_top { (16, 31) } else { (0, 15) };
                self.e.sbfm(true, X16, X16, ml, mh);
                self.e.mul(true, X15, X15, X16);
                if let Some(a) = ra {
                    self.load_u32(W16, a);
                    self.e.sbfm(true, X16, X16, 0, 31);
                    self.e.add_shifted(true, X15, X15, X16, Shift::Lsl, 16);
                }
                self.e.asr_imm(true, X15, X15, 16);
                if ra.is_some() {
                    self.emit_check_i32_overflow(X15, W25);
                } else {
                    self.e.mov_imm32(W25, 0);
                }
                self.store_u32(out[0], W15);
                self.store_u32(out[1], W25);
            }
            Op::MulHalfLong {
                n_top,
                m_top,
                rn,
                rm,
                acc,
            } => {
                self.load_u32(W15, rn);
                let (nl, nh) = if n_top { (16, 31) } else { (0, 15) };
                self.e.sbfm(true, X15, X15, nl, nh);
                self.load_u32(W16, rm);
                let (ml, mh) = if m_top { (16, 31) } else { (0, 15) };
                self.e.sbfm(true, X16, X16, ml, mh);
                self.load_u64(X17, acc);
                self.e.madd(true, X15, X15, X16, X17);
                self.store_u64(out[0], X15);
            }
            Op::MulDual {
                sub,
                swap,
                rn,
                rm,
                ra,
            } => {
                self.emit_dual_product(sub, swap, rn, rm);
                if let Some(a) = ra {
                    self.load_u32(W16, a);
                    self.e.sbfm(true, X16, X16, 0, 31);
                    self.e.add_reg(true, X15, X15, X16);
                }
                // `SMUAD` of 0x8000_8000 * 0x8000_8000 sets Q even without `ra`.
                self.emit_check_i32_overflow(X15, W25);
                self.store_u32(out[0], W15);
                self.store_u32(out[1], W25);
            }
            Op::MulDualLong {
                sub,
                swap,
                rn,
                rm,
                acc,
            } => {
                self.emit_dual_product(sub, swap, rn, rm);
                self.load_u64(X16, acc);
                self.e.add_reg(true, X15, X15, X16);
                self.store_u64(out[0], X15);
            }
            Op::MulHigh {
                sub,
                round,
                rn,
                rm,
                ra,
            } => {
                self.load_u32(W15, rn);
                self.load_u32(W16, rm);
                self.e.smaddl(X15, W15, W16, XZR);
                if let Some(a) = ra {
                    self.load_u32(W16, a);
                    self.e.lsl_imm(true, X16, X16, 32);
                    if sub {
                        self.e.sub_reg(true, X15, X16, X15);
                    } else {
                        self.e.add_reg(true, X15, X16, X15);
                    }
                } else if sub {
                    self.e.sub_reg(true, X15, XZR, X15);
                }
                if round {
                    self.e.mov_imm32(W16, 0x8000_0000);
                    self.e.add_reg(true, X15, X15, X16);
                }
                self.e.lsr_imm(true, X15, X15, 32);
                self.store_u32(out[0], W15);
            }
            Op::Umaal { rn, rm, lo, hi } => {
                self.load_u32(W15, rn);
                self.load_u32(W16, rm);
                self.load_u32(W17, lo);
                self.load_u32(W25, hi);
                self.e.umaddl(X15, W15, W16, X17);
                self.e.add_reg(true, X15, X15, X25);
                self.store_u64(out[0], X15);
            }
            // ---- VFP scalar ops ----
            Op::GetS(n) => {
                self.e.umov(4, W15, VReg(n / 4), u32::from(n % 4));
                self.store_u32(out[0], W15);
            }
            Op::SetS(n, val) => {
                self.load_u32(W15, val);
                self.e.ins_gp(4, VReg(n / 4), u32::from(n % 4), W15);
            }
            Op::GetD(n) => {
                self.e.umov(8, X15, VReg(n / 2), u32::from(n % 2));
                self.store_u64(out[0], X15);
            }
            Op::SetD(n, val) => {
                self.load_u64(X15, val);
                self.e.ins_gp(8, VReg(n / 2), u32::from(n % 2), X15);
            }
            Op::Bitcast(val) => {
                if self.alloc.get(val).lanes == 2 {
                    self.load_u64(X15, val);
                    self.store_u64(out[0], X15);
                } else {
                    self.load_u32(W15, val);
                    self.store_u32(out[0], W15);
                }
            }
            Op::FUn {
                op: un_op,
                size,
                value,
            } => {
                let is_f64 = size == FpSize::F64;
                if un_op == FUnOp::Sqrt {
                    self.ensure_fp_mode(FpMode::Vfp);
                }
                self.load_fp(is_f64, V30, value);
                match un_op {
                    FUnOp::Abs => self.e.fabs(is_f64, V30, V30),
                    FUnOp::Neg => self.e.fneg(is_f64, V30, V30),
                    FUnOp::Sqrt => self.e.fsqrt(is_f64, V30, V30),
                }
                self.store_fp(is_f64, out[0], V30);
            }
            Op::FBin {
                op: bin_op,
                size,
                a,
                b,
            } => {
                let is_f64 = size == FpSize::F64;
                self.ensure_fp_mode(FpMode::Vfp);
                self.load_fp(is_f64, V30, a);
                self.load_fp(is_f64, V31, b);
                match bin_op {
                    FBinOp::Add => self.e.fadd(is_f64, V30, V30, V31),
                    FBinOp::Sub => self.e.fsub(is_f64, V30, V30, V31),
                    FBinOp::Mul => self.e.fmul(is_f64, V30, V30, V31),
                    FBinOp::Div => self.e.fdiv(is_f64, V30, V30, V31),
                    FBinOp::MaxNm => self.e.fmaxnm(is_f64, V30, V30, V31),
                    FBinOp::MinNm => self.e.fminnm(is_f64, V30, V30, V31),
                }
                self.store_fp(is_f64, out[0], V30);
            }
            Op::FMulAdd { size, addend, a, b } => {
                let is_f64 = size == FpSize::F64;
                self.ensure_fp_mode(FpMode::Vfp);
                self.load_fp(is_f64, V29, addend);
                self.load_fp(is_f64, V30, a);
                self.load_fp(is_f64, V31, b);
                self.e.fmadd(is_f64, V30, V30, V31, V29);
                self.store_fp(is_f64, out[0], V30);
            }
            Op::FCmp {
                size,
                signalling,
                a,
                b,
            } => {
                let is_f64 = size == FpSize::F64;
                self.ensure_fp_mode(FpMode::Vfp);
                self.e.mrs(X26, SysReg::Nzcv);
                self.load_fp(is_f64, V30, a);
                self.load_fp(is_f64, V31, b);
                self.e.fcmp(is_f64, V30, V31, signalling);
                self.e.mrs(X15, SysReg::Nzcv);
                self.e.msr(SysReg::Nzcv, X26);
                self.store_u32(out[0], W15);
            }
            Op::FCvt { to, value } => {
                self.ensure_fp_mode(FpMode::Vfp);
                let to_f64 = to == FpSize::F64;
                self.load_fp(!to_f64, V30, value);
                let (from_opc, to_opc) = if to_f64 { (0, 1) } else { (1, 0) };
                self.e.fcvt(from_opc, to_opc, V30, V30);
                self.store_fp(to_f64, out[0], V30);
            }
            Op::FRint {
                size,
                rounding,
                exact,
                value,
            } => {
                let is_f64 = size == FpSize::F64;
                self.ensure_fp_mode(FpMode::Vfp);
                self.load_fp(is_f64, V30, value);
                match (rounding, exact) {
                    (FpRounding::Fpscr, true) => self.e.frintx(is_f64, V30, V30),
                    (FpRounding::Fpscr, false) => self.e.frinti(is_f64, V30, V30),
                    (FpRounding::TiesEven, _) => self.e.frintn(is_f64, V30, V30),
                    (FpRounding::PlusInf, _) => self.e.frintp(is_f64, V30, V30),
                    (FpRounding::MinusInf, _) => self.e.frintm(is_f64, V30, V30),
                    (FpRounding::Zero, _) => self.e.frintz(is_f64, V30, V30),
                    (FpRounding::TiesAway, _) => self.e.frinta(is_f64, V30, V30),
                }
                self.store_fp(is_f64, out[0], V30);
            }
            Op::FToFixed {
                from,
                signed,
                bits,
                frac,
                rounding,
                value,
            } => {
                self.emit_f_to_fixed(from, signed, bits, frac, rounding, value, out[0]);
            }
            Op::FixedToF {
                to,
                signed,
                bits,
                frac,
                rounding,
                value,
            } => {
                let is_f64 = to == FpSize::F64;
                // From fixed point rounds to nearest whatever the FPSCR says: the standard mode has RMode 0, and its
                // FZ and DN do not matter here (no input is a float, and every result is zero or normal).
                self.ensure_fp_mode(if rounding == FpRounding::TiesEven {
                    FpMode::NeonStd
                } else {
                    FpMode::Vfp
                });
                self.load_u32(W15, value);
                if bits == 16 {
                    if signed {
                        self.e.sbfm(false, W15, W15, 0, 15);
                    } else {
                        self.e.ubfm(false, W15, W15, 0, 15);
                    }
                }
                if frac == 0 {
                    if signed {
                        self.e.scvtf(false, is_f64, V30, W15);
                    } else {
                        self.e.ucvtf(false, is_f64, V30, W15);
                    }
                } else if signed {
                    self.e.scvtf_fixed(false, is_f64, V30, W15, u32::from(frac));
                } else {
                    self.e.ucvtf_fixed(false, is_f64, V30, W15, u32::from(frac));
                }
                self.store_fp(is_f64, out[0], V30);
            }
            Op::FToHalf { from, value } => {
                let is_f64 = from == FpSize::F64;
                self.ensure_fp_mode(FpMode::Vfp);
                self.load_fp(is_f64, V30, value);
                self.e.fcvt(u32::from(is_f64), 3, V30, V30);
                self.e.umov(2, W15, V30, 0);
                self.store_u32(out[0], W15);
            }
            Op::HalfToF { to, value } => {
                let is_f64 = to == FpSize::F64;
                self.ensure_fp_mode(FpMode::Vfp);
                self.load_u32(W15, value);
                self.e.ins_gp(2, V30, 0, W15);
                self.e.fcvt(3, u32::from(is_f64), V30, V30);
                self.store_fp(is_f64, out[0], V30);
            }
            Op::GetFpscr => {
                self.e.ldr(false, W15, X19, OFF_FPSCR);
                self.e.mrs(X16, SysReg::Fpsr);
                self.e.mov_imm32(W17, FPSCR_CUMULATIVE);
                self.e.and_shifted(false, W16, W16, W17, Shift::Lsl, 0);
                self.e.bic_shifted(false, W15, W15, W17, Shift::Lsl, 0);
                self.e.orr_shifted(false, W15, W15, W16, Shift::Lsl, 0);
                self.e.str(false, W15, X19, OFF_FPSCR);
                self.store_u32(out[0], W15);
            }
            Op::SetFpscr(val) => {
                self.load_u32(W15, val);
                self.e.mov_imm32(W16, FPSCR_MASK);
                self.e.and_shifted(false, W15, W15, W16, Shift::Lsl, 0);
                self.e.str(false, W15, X19, OFF_FPSCR);
                self.e
                    .and_imm(false, W16, W15, 0x07C0_0000)
                    .expect("fpcr mask");
                self.e.msr(SysReg::Fpcr, X16);
                self.e.mov_imm32(W16, FPSCR_CUMULATIVE);
                self.e.and_shifted(false, W16, W15, W16, Shift::Lsl, 0);
                self.e.msr(SysReg::Fpsr, X16);
                self.fp_mode = FpMode::Vfp;
            }
            Op::SetFpscrNzcv(val) => {
                self.load_u32(W15, val);
                self.e.ldr(false, W16, X19, OFF_FPSCR);
                self.e
                    .and_imm(false, W16, W16, 0x0FFF_FFFF)
                    .expect("keep non-nzcv");
                self.e.orr_shifted(false, W16, W16, W15, Shift::Lsl, 0);
                self.e.str(false, W16, X19, OFF_FPSCR);
            }
            // ---- Advanced SIMD (NEON) ----
            Op::GetV { q, n } => self.emit_get_v(q, n, out[0]),
            Op::SetV { q, n, value } => self.emit_set_v(q, n, value),
            Op::ConstV { q, bits } => self.emit_const_v(q, bits, out[0]),
            Op::VGetLane { size, index, vec } => self.emit_v_get_lane(size, index, vec, out[0]),
            Op::VSetLane {
                size,
                index,
                vec,
                value,
            } => self.emit_v_set_lane(size, index, vec, value, out[0]),
            Op::VDup { q, size, value } => self.emit_v_dup(q, size, value, out[0]),
            Op::VExt { q, imm4, n, m } => self.emit_v_ext(q, imm4, n, m, out[0]),
            Op::VTbl {
                len,
                table,
                index,
                dst,
            } => self.emit_v_tbl(len, table, index, dst, out[0]),
            Op::Neon {
                op: vop,
                elem,
                form,
                a,
                b,
                acc,
            } => self.emit_neon(vop, elem, form, a, b, acc, out[0])?,
            other => {
                return Err(CodegenError::UnsupportedOp {
                    key: self.key,
                    op: format!("{other:?}"),
                });
            }
        }
        Ok(())
    }

    /// Clamps signed 32-bit `val` to `[-(1<<(bits-1)), (1<<(bits-1))-1]`. Caller must save `NZCV`.
    fn emit_sat_s32(&mut self, val: Reg, sat_out: Reg, bits: u8, tmp: Reg) {
        let max = ((1i32 << (bits - 1)) - 1) as u32;
        let min = (-(1i32 << (bits - 1))) as u32;
        self.e.mov_imm32(tmp, max);
        self.e.cmp_reg(false, val, tmp);
        self.e.cset(false, sat_out, A64Cond::Gt);
        self.e.csel(false, val, tmp, val, A64Cond::Gt);
        self.e.mov_imm32(tmp, min);
        self.e.cmp_reg(false, val, tmp);
        self.e.csel(false, val, tmp, val, A64Cond::Lt);
        self.e.cset(false, tmp, A64Cond::Lt);
        self.e
            .orr_shifted(false, sat_out, sat_out, tmp, Shift::Lsl, 0);
    }

    /// Clamps signed 32-bit `val` to `[0, (1<<bits)-1]` (`bits` in `0..=31`). Caller must save `NZCV`.
    fn emit_sat_u32(&mut self, val: Reg, sat_out: Reg, bits: u8, tmp: Reg) {
        let max = if bits == 0 { 0 } else { (1u32 << bits) - 1 };
        self.e.mov_imm32(tmp, max);
        self.e.cmp_reg(false, val, tmp);
        self.e.cset(false, sat_out, A64Cond::Gt);
        self.e.csel(false, val, tmp, val, A64Cond::Gt);
        self.e.cmp_imm(false, val, 0);
        self.e.csel(false, val, WZR, val, A64Cond::Lt);
        self.e.cset(false, tmp, A64Cond::Lt);
        self.e
            .orr_shifted(false, sat_out, sat_out, tmp, Shift::Lsl, 0);
    }

    /// Clamps signed 64-bit `val` to signed 32-bit range. Caller must save `NZCV`.
    fn emit_sat_s64_to_i32(&mut self, val: Reg, sat_out: Reg, tmp: Reg, tmp2: Reg) {
        self.e.mov_imm64(tmp, 0x7FFF_FFFF);
        self.e.cmp_reg(true, val, tmp);
        self.e.cset(false, sat_out, A64Cond::Gt);
        self.e.csel(true, val, tmp, val, A64Cond::Gt);
        self.e.mov_imm64(tmp, (-0x8000_0000i64) as u64);
        self.e.cmp_reg(true, val, tmp);
        self.e.csel(true, val, tmp, val, A64Cond::Lt);
        self.e.cset(false, tmp2, A64Cond::Lt);
        self.e
            .orr_shifted(false, sat_out, sat_out, tmp2, Shift::Lsl, 0);
    }

    /// Sets `sat_out` (0 or 1) if signed 64-bit `val` does not fit in signed 32-bit. Preserves `NZCV`.
    fn emit_check_i32_overflow(&mut self, val: Reg, sat_out: Reg) {
        self.e.sbfm(true, X17, val, 0, 31);
        self.e.mrs(X26, SysReg::Nzcv);
        self.e.cmp_reg(true, val, X17);
        self.e.cset(false, sat_out, A64Cond::Ne);
        self.e.msr(SysReg::Nzcv, X26);
    }

    fn emit_qarith(&mut self, op: QOp, rm: Value, rn: Value, out_val: Slot, out_sat: Slot) {
        self.load_u32(W15, rn);
        self.load_u32(W16, rm);
        self.e.mrs(X26, SysReg::Nzcv);
        self.e.sbfm(true, X15, X15, 0, 31);
        self.e.sbfm(true, X16, X16, 0, 31);
        match op {
            QOp::Add => {
                self.e.add_reg(true, X15, X16, X15);
                self.emit_sat_s64_to_i32(X15, W25, X17, W30);
                self.e.msr(SysReg::Nzcv, X26);
                self.store_u32(out_val, W15);
                self.store_u32(out_sat, W25);
            }
            QOp::Sub => {
                self.e.sub_reg(true, X15, X16, X15);
                self.emit_sat_s64_to_i32(X15, W25, X17, W30);
                self.e.msr(SysReg::Nzcv, X26);
                self.store_u32(out_val, W15);
                self.store_u32(out_sat, W25);
            }
            QOp::DAdd | QOp::DSub => {
                self.e.add_reg(true, X15, X15, X15);
                self.emit_sat_s64_to_i32(X15, W25, X17, W30);
                if op == QOp::DAdd {
                    self.e.add_reg(true, X16, X16, X15);
                } else {
                    self.e.sub_reg(true, X16, X16, X15);
                }
                self.emit_sat_s64_to_i32(X16, W15, X17, W30);
                self.e.orr_shifted(false, W25, W25, W15, Shift::Lsl, 0);
                self.e.msr(SysReg::Nzcv, X26);
                self.store_u32(out_val, W16);
                self.store_u32(out_sat, W25);
            }
        }
    }

    fn emit_par(
        &mut self,
        op: ParOp,
        kind: ParKind,
        rn: Value,
        rm: Value,
        out_val: Slot,
        out_ge: Slot,
    ) {
        let signed = matches!(kind, ParKind::S | ParKind::Q | ParKind::Sh);
        let (bits, lanes) = match op {
            ParOp::Add8 | ParOp::Sub8 => (8u32, 4u32),
            _ => (16u32, 2u32),
        };
        let needs_nzcv = matches!(kind, ParKind::Q | ParKind::Uq);
        if needs_nzcv {
            self.e.mrs(X26, SysReg::Nzcv);
        }
        self.e.mov_imm32(W30, 0);
        self.e.mov_imm32(W25, 0);
        for i in 0..lanes {
            let (j, add) = match op {
                ParOp::Add16 | ParOp::Add8 => (i, true),
                ParOp::Sub16 | ParOp::Sub8 => (i, false),
                ParOp::Asx => (1 - i, i == 1),
                ParOp::Sax => (1 - i, i == 0),
            };
            self.load_u32(W15, rn);
            self.load_u32(W16, rm);
            let (n_lsb, n_msb) = (bits * i, bits * i + bits - 1);
            let (m_lsb, m_msb) = (bits * j, bits * j + bits - 1);
            if signed {
                self.e.sbfm(false, W15, W15, n_lsb, n_msb);
                self.e.sbfm(false, W16, W16, m_lsb, m_msb);
            } else {
                self.e.ubfm(false, W15, W15, n_lsb, n_msb);
                self.e.ubfm(false, W16, W16, m_lsb, m_msb);
            }
            if add {
                self.e.add_reg(false, W15, W15, W16);
            } else {
                self.e.sub_reg(false, W15, W15, W16);
            }
            match kind {
                ParKind::S => {
                    self.e.mvn(false, W17, W15);
                    self.e.lsr_imm(false, W17, W17, 31);
                }
                ParKind::U if add => {
                    self.e.ubfm(false, W17, W15, bits, bits);
                }
                ParKind::U => {
                    self.e.mvn(false, W17, W15);
                    self.e.lsr_imm(false, W17, W17, 31);
                }
                ParKind::Q | ParKind::Uq | ParKind::Sh | ParKind::Uh => {}
            }
            if matches!(kind, ParKind::S | ParKind::U) {
                if bits == 8 {
                    self.e.orr_shifted(false, W25, W25, W17, Shift::Lsl, 16 + i);
                } else {
                    self.e.add_shifted(false, W17, W17, W17, Shift::Lsl, 1);
                    self.e
                        .orr_shifted(false, W25, W25, W17, Shift::Lsl, 16 + 2 * i);
                }
            }
            match kind {
                ParKind::S | ParKind::U => {}
                ParKind::Sh | ParKind::Uh => self.e.asr_imm(false, W15, W15, 1),
                ParKind::Q => self.emit_sat_s32(W15, W17, bits as u8, W16),
                ParKind::Uq => self.emit_sat_u32(W15, W17, bits as u8, W16),
            }
            self.e.bfm(false, W30, W15, (32 - bits * i) % 32, bits - 1);
        }
        if needs_nzcv {
            self.e.msr(SysReg::Nzcv, X26);
        }
        self.store_u32(out_val, W30);
        self.store_u32(out_ge, W25);
    }

    /// Computes `SMUAD`/`SMUSD` intermediate 64-bit result in `X15`. Clobbers `X15`, `X16`, `X17`, `X25`.
    fn emit_dual_product(&mut self, sub: bool, swap: bool, rn: Value, rm: Value) {
        self.load_u32(W15, rn);
        self.load_u32(W16, rm);
        if swap {
            self.e.ror_imm(false, W16, W16, 16);
        }
        self.e.sbfm(true, X17, X15, 0, 15);
        self.e.sbfm(true, X25, X16, 0, 15);
        self.e.mul(true, X17, X17, X25);
        self.e.sbfm(true, X15, X15, 16, 31);
        self.e.sbfm(true, X16, X16, 16, 31);
        self.e.mul(true, X15, X15, X16);
        if sub {
            self.e.sub_reg(true, X15, X17, X15);
        } else {
            self.e.add_reg(true, X15, X17, X15);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_f_to_fixed(
        &mut self,
        from: FpSize,
        signed: bool,
        bits: u8,
        frac: u8,
        rounding: FpRounding,
        value: Value,
        out: Slot,
    ) {
        let is_f64 = from == FpSize::F64;
        self.ensure_fp_mode(FpMode::Vfp);
        self.load_fp(is_f64, V30, value);
        if bits == 16 {
            self.e.mrs(X25, SysReg::Fpsr);
            self.e.mrs(X26, SysReg::Nzcv);
            if frac == 0 {
                self.e.fcvtzs(true, is_f64, X15, V30);
            } else {
                self.e.fcvtzs_fixed(true, is_f64, X15, V30, u32::from(frac));
            }
            let (min_val, max_val): (i64, i64) = if signed { (-32768, 32767) } else { (0, 65535) };
            self.e.mov_imm64(X16, min_val as u64);
            self.e.mov_imm64(X17, max_val as u64);
            let l_hi = self.e.new_label();
            let l_lo = self.e.new_label();
            let l_done = self.e.new_label();
            self.e.cmp_reg(true, X15, X17);
            self.e.b_cond(A64Cond::Gt, l_hi);
            self.e.cmp_reg(true, X15, X16);
            self.e.b_cond(A64Cond::Lt, l_lo);
            self.e.b(l_done);
            self.e.bind(l_hi);
            self.e.mov_reg(true, X15, X17);
            self.e.orr_imm(true, X25, X25, 1).expect("IOC bit");
            self.e.msr(SysReg::Fpsr, X25);
            self.e.b(l_done);
            self.e.bind(l_lo);
            self.e.mov_reg(true, X15, X16);
            self.e.orr_imm(true, X25, X25, 1).expect("IOC bit");
            self.e.msr(SysReg::Fpsr, X25);
            self.e.bind(l_done);
            self.e.msr(SysReg::Nzcv, X26);
            self.store_u32(out, W15);
            return;
        }
        if frac > 0 {
            if signed {
                self.e
                    .fcvtzs_fixed(false, is_f64, W15, V30, u32::from(frac));
            } else {
                self.e
                    .fcvtzu_fixed(false, is_f64, W15, V30, u32::from(frac));
            }
            self.store_u32(out, W15);
            return;
        }
        match rounding {
            FpRounding::Zero => {
                if signed {
                    self.e.fcvtzs(false, is_f64, W15, V30);
                } else {
                    self.e.fcvtzu(false, is_f64, W15, V30);
                }
            }
            FpRounding::TiesAway => {
                if signed {
                    self.e.fcvtas(false, is_f64, W15, V30);
                } else {
                    self.e.fcvtau(false, is_f64, W15, V30);
                }
            }
            FpRounding::TiesEven => {
                if signed {
                    self.e.fcvtns(false, is_f64, W15, V30);
                } else {
                    self.e.fcvtnu(false, is_f64, W15, V30);
                }
            }
            FpRounding::PlusInf => {
                if signed {
                    self.e.fcvtps(false, is_f64, W15, V30);
                } else {
                    self.e.fcvtpu(false, is_f64, W15, V30);
                }
            }
            FpRounding::MinusInf => {
                if signed {
                    self.e.fcvtms(false, is_f64, W15, V30);
                } else {
                    self.e.fcvtmu(false, is_f64, W15, V30);
                }
            }
            FpRounding::Fpscr => {
                // `VCVTR`: dispatch on FPCR.RMode (bits 23:22) without modifying NZCV.
                let l_rn = self.e.new_label();
                let l_rp = self.e.new_label();
                let l_rm = self.e.new_label();
                let l_done = self.e.new_label();
                self.e.mrs(X16, SysReg::Fpcr);
                self.e.ubfm(false, W16, W16, 22, 23);
                self.e.cbz(false, W16, l_rn);
                self.e.sub_imm(false, W16, W16, 1);
                self.e.cbz(false, W16, l_rp);
                self.e.sub_imm(false, W16, W16, 1);
                self.e.cbz(false, W16, l_rm);
                // RMode == 3: Toward zero.
                if signed {
                    self.e.fcvtzs(false, is_f64, W15, V30);
                } else {
                    self.e.fcvtzu(false, is_f64, W15, V30);
                }
                self.e.b(l_done);
                self.e.bind(l_rn);
                if signed {
                    self.e.fcvtns(false, is_f64, W15, V30);
                } else {
                    self.e.fcvtnu(false, is_f64, W15, V30);
                }
                self.e.b(l_done);
                self.e.bind(l_rp);
                if signed {
                    self.e.fcvtps(false, is_f64, W15, V30);
                } else {
                    self.e.fcvtpu(false, is_f64, W15, V30);
                }
                self.e.b(l_done);
                self.e.bind(l_rm);
                if signed {
                    self.e.fcvtms(false, is_f64, W15, V30);
                } else {
                    self.e.fcvtmu(false, is_f64, W15, V30);
                }
                self.e.bind(l_done);
            }
        }
        self.store_u32(out, W15);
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
                let poll = self.e.new_label();
                self.emit_call_prefix(ret, poll);
                self.stubs.push(BlockStub::PollHalt {
                    label: poll,
                    target,
                });
                self.emit_direct_jump(target);
            }
            Terminator::CallIndirect { key, ret } => {
                self.load_u32(W16, key);
                self.alloc.free_term_dead(key, self.block.body.len());
                let poll = self.e.new_label();
                self.emit_call_prefix(ret, poll);
                self.stubs.push(BlockStub::PollHaltW16 { label: poll });
                dispatch::emit_indirect_dispatch(self.e);
            }
            Terminator::IndirectJump { key, kind } => {
                self.load_u32(W16, key);
                self.alloc.free_term_dead(key, self.block.body.len());
                match kind {
                    JumpKind::Return => {
                        let poll = self.e.new_label();
                        dispatch::emit_return_ring(self.e, poll);
                        self.stubs.push(BlockStub::PollHaltW16 { label: poll });
                    }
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
