// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! AOT entry discovery (arm32.md §4.8): from the seeds, follow direct control flow to every block entry, and build each
//! block so that it stops at every other entry.
//!
//! - **Seeds** come from the caller, which reads them from the modules: the entry point, `STT_FUNC` symbols,
//!   relocated words, `.init_array`/`.fini_array` and HLE-bound symbols. A value seed's bit 0 selects T32; a value
//!   outside every module's `.text` is not an entry.
//! - **Traversal** adds the targets of direct branches and calls (with `BLX`'s mode switch), conditional
//!   fallthroughs, call-return addresses (CO-10) and the instruction after an `SVC`, and the literal-pool words and
//!   `MOVW`/`MOVT` pairs it reaches whose value falls in `.text`. There is no linear sweep.
//! - **Blocks stop at entries.** A block that a later entry falls inside is built again, so every block ends at the
//!   next known entry. Overlapping blocks stay allowed: an entry inside an IT block does not split it.
//! - **Only spans are kept.** Discovery drops each block's IR once it has its successors and values, and keeps its
//!   [`Span`]. Code generation builds each block again from the final entries ([`Discovery::build`]), which gives the
//!   block discovery built last, so only one block's IR is in memory at a time.
//! - **HLE-bound keys** are entries with a stub instead of a translation (arm32.md §6.6): they are not built or
//!   followed.
//! - **Determinism** (arm32.md §6.7): the work list and every table are ordered by key.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use arm32_core::block::{BlockError, BuiltBlock, DEFAULT_MAX_INSNS, build_block};
use arm32_core::decode::{MemOffset, MemSize, Op as D};
use arm32_core::interp::CodeSource;
use arm32_core::ir::{Key, Op, Stmt, Terminator};
use arm32_core::{Cond, HaltReason, ItState, Reg};

/// One module's memory image, at guest address `base`.
#[derive(Clone, Debug)]
pub struct Image<'a> {
    pub base: u32,
    /// The decompressed image: text, ro and data at their image offsets.
    pub bytes: &'a [u8],
    /// Image offsets of `.text`.
    pub text: Range<u32>,
}

/// Why a key is an entry. A key keeps the first reason found for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Reason {
    /// The module entry point.
    Entry,
    /// An `STT_FUNC` symbol.
    Symbol,
    /// A relocated word.
    Relocation,
    /// An `.init_array` or `.fini_array` entry.
    InitFini,
    /// An HLE-bound symbol: a stub, not a translation.
    Hle,
    /// The target of a direct branch.
    Branch,
    /// The target of a direct call.
    Call,
    /// The return address of a call (CO-10).
    Return,
    /// The fallthrough of a conditional branch, or where a block continues (`SVC`, the length limit).
    Fallthrough,
    /// A literal-pool word a load reads.
    Literal,
    /// A `MOVW`/`MOVT` pair.
    MovwMovt,
}

impl Reason {
    /// Whether the key is a value read from data (bit 0 selects T32), rather than a decoded target.
    const fn is_value(self) -> bool {
        matches!(
            self,
            Reason::Symbol
                | Reason::Relocation
                | Reason::InitFini
                | Reason::Literal
                | Reason::MovwMovt
        )
    }
}

/// A seed: a key and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seed {
    pub key: Key,
    pub reason: Reason,
}

/// Something discovery could not use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Diagnostic {
    /// A decoded target outside every `.text`, or not aligned for its instruction set.
    BadTarget { from: Key, target: Key },
    /// An entry whose first instruction cannot be read.
    Unfetchable { key: Key },
    /// A block the verifier refused: a lowering bug.
    Invalid { key: Key, message: String },
}

/// Discovery's options.
#[derive(Clone, Copy, Debug)]
pub struct DiscoverOptions {
    /// The block length limit (arm32.md §4.8).
    pub max_block_insns: u32,
}

impl Default for DiscoverOptions {
    fn default() -> Self {
        DiscoverOptions {
            max_block_insns: DEFAULT_MAX_INSNS,
        }
    }
}

/// What discovery keeps of a block once its successors and values are taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    /// The address after the block's last instruction.
    pub end: u32,
    /// The key and reason code of the block's `Halt Fallback`, if it ends in one (arm32.md §6.5).
    pub fallback: Option<(Key, u32)>,
}

impl Span {
    fn of(b: &BuiltBlock) -> Span {
        let mut t = &b.block.term;
        if let Terminator::If { then, .. } = t {
            t = then;
        }
        let fallback = match *t {
            Terminator::Halt {
                reason: HaltReason::Fallback,
                info,
                resume,
                ..
            } => Some((resume, info)),
            _ => None,
        };
        Span {
            end: b.insns.last().map_or(b.block.key & !1, |i| i.next_addr()),
            fallback,
        }
    }
}

/// What discovery found.
#[derive(Clone, Debug)]
pub struct Discovery {
    /// Every entry and why, by key; HLE-bound keys included.
    pub entries: BTreeMap<Key, Reason>,
    /// The span of every entry that is not HLE-bound and whose block builds, by key. [`Discovery::build`] gives the
    /// block itself.
    pub blocks: BTreeMap<Key, Span>,
    pub diagnostics: Vec<Diagnostic>,
    /// Value seeds outside every `.text`, which are not entries (data pointers, mostly).
    pub ignored_values: u64,
    /// The block length limit the blocks were built with.
    pub max_block_insns: u32,
}

impl Discovery {
    /// The `FALLBACK` list (arm32.md §6.5): the key of every instruction a block hands to the fallback, and its reason
    /// code, sorted by key.
    pub fn fallbacks(&self) -> Vec<(Key, u32)> {
        let mut out = BTreeMap::new();
        for (resume, info) in self.blocks.values().filter_map(|s| s.fallback) {
            out.entry(resume).or_insert(info);
        }
        out.into_iter().collect()
    }

    /// Builds the block at `key` again from the same `modules`: the block discovery built last for it, as every block
    /// stops at the final entries.
    pub fn build(&self, modules: &[Image<'_>], key: Key) -> Result<BuiltBlock, BlockError> {
        build_block(
            &Text(modules),
            key,
            ItState::NONE,
            self.max_block_insns,
            &|k| self.entries.contains_key(&k),
        )
    }

    /// Every block, built again from the same `modules`, by key. This holds all of them in memory at once, as
    /// discovery did before it kept spans; tests use it to change blocks by hand.
    pub fn build_all(&self, modules: &[Image<'_>]) -> BTreeMap<Key, BuiltBlock> {
        self.blocks
            .keys()
            .map(|&k| {
                (
                    k,
                    self.build(modules, k)
                        .expect("a discovered block builds again"),
                )
            })
            .collect()
    }
}

/// The modules' text as a [`CodeSource`]: only `.text` can be fetched.
struct Text<'a>(&'a [Image<'a>]);

impl Text<'_> {
    /// The image and offset holding `addr`, if it is in a `.text`.
    fn text_at(&self, addr: u32, len: u32) -> Option<(&Image<'_>, usize)> {
        self.0.iter().find_map(|m| {
            let off = addr.wrapping_sub(m.base);
            (off >= m.text.start
                && off.checked_add(len)? <= m.text.end
                && off as usize + len as usize <= m.bytes.len())
            .then_some((m, off as usize))
        })
    }

    /// A word anywhere in an image (for literal pools).
    fn word(&self, addr: u32) -> Option<u32> {
        self.0.iter().find_map(|m| {
            let off = addr.wrapping_sub(m.base) as usize;
            let b = m.bytes.get(off..off.checked_add(4)?)?;
            Some(u32::from_le_bytes(b.try_into().ok()?))
        })
    }

    /// Whether `key` can start a block: in a `.text`, 4-aligned for A32, and its entire first instruction is fetchable.
    fn valid(&self, key: Key) -> bool {
        let addr = key & !1;
        if key & 1 == 1 {
            let Some(hw0) = self.fetch16(addr) else {
                return false;
            };
            !arm32_core::decode::t32::is_32bit(hw0) || self.fetch16(addr.wrapping_add(2)).is_some()
        } else {
            addr & 3 == 0 && self.text_at(addr, 4).is_some()
        }
    }
}

impl CodeSource for Text<'_> {
    fn fetch16(&self, addr: u32) -> Option<u16> {
        let (m, off) = self.text_at(addr, 2)?;
        Some(u16::from_le_bytes([m.bytes[off], m.bytes[off + 1]]))
    }
}

/// Runs discovery over `modules` from `seeds`.
pub fn discover(modules: &[Image<'_>], seeds: &[Seed], opts: &DiscoverOptions) -> Discovery {
    type MovwMap = BTreeMap<Reg, BTreeSet<(u16, u8)>>;
    let text = Text(modules);
    let mut d = Discovery {
        entries: BTreeMap::new(),
        blocks: BTreeMap::new(),
        diagnostics: Vec::new(),
        ignored_values: 0,
        max_block_insns: opts.max_block_insns,
    };
    let mut work: BTreeSet<Key> = BTreeSet::new();
    // block entry key → surviving MOVW (imm16, cond) candidates propagated across straight-line splits
    let mut movw_in: BTreeMap<Key, MovwMap> = BTreeMap::new();

    for s in seeds {
        if text.valid(s.key) {
            add_entry(&text, &mut d, &mut work, s.key, s.reason);
        } else if s.reason.is_value() {
            d.ignored_values += 1;
        } else {
            d.diagnostics.push(Diagnostic::BadTarget {
                from: s.key,
                target: s.key,
            });
        }
    }
    // HLE keys are stubs even when another seed named them first
    for s in seeds.iter().filter(|s| s.reason == Reason::Hle) {
        if let Some(r) = d.entries.get_mut(&s.key) {
            *r = Reason::Hle;
        }
        d.blocks.remove(&s.key);
        work.remove(&s.key);
    }

    while let Some(key) = work.pop_first() {
        if d.entries.get(&key) == Some(&Reason::Hle) {
            continue;
        }
        let entries = &d.entries;
        let built = match build_block(&text, key, ItState::NONE, opts.max_block_insns, &|k| {
            entries.contains_key(&k)
        }) {
            Ok(b) => b,
            Err(BlockError::Fetch { .. }) => {
                d.entries.remove(&key);
                d.blocks.remove(&key);
                d.diagnostics.push(Diagnostic::Unfetchable { key });
                continue;
            }
            Err(BlockError::Verify(e)) => {
                // no span: code generation builds only blocks that build
                d.blocks.remove(&key);
                d.diagnostics.push(Diagnostic::Invalid {
                    key,
                    message: e.to_string(),
                });
                continue;
            }
        };
        // the span first, so a target inside this block builds it again
        d.blocks.insert(key, Span::of(&built));
        let mut found = Vec::new();
        successors(&built.block.term, &mut found);
        let incoming = movw_in.get(&key).cloned().unwrap_or_default();
        let outgoing = values(&text, &built, incoming, &mut found);
        for (target, reason) in found {
            if text.valid(target) {
                add_entry(&text, &mut d, &mut work, target, reason);
            } else if reason.is_value() {
                d.ignored_values += 1;
            } else {
                d.diagnostics
                    .push(Diagnostic::BadTarget { from: key, target });
            }
        }
        if !outgoing.is_empty() {
            if let Some(fallthrough) = straight_line_fallthrough(&built.block.term) {
                if d.entries.contains_key(&fallthrough)
                    && d.entries.get(&fallthrough) != Some(&Reason::Hle)
                {
                    let dst = movw_in.entry(fallthrough).or_default();
                    let mut changed = false;
                    for (reg, cands) in outgoing {
                        let entry = dst.entry(reg).or_default();
                        let before = entry.len();
                        entry.extend(cands);
                        if entry.len() != before {
                            changed = true;
                        }
                    }
                    if changed {
                        work.insert(fallthrough);
                    }
                }
            }
        }
    }
    d.diagnostics.sort_by_key(|x| match x {
        Diagnostic::BadTarget { from, target } => (*from, *target),
        Diagnostic::Unfetchable { key } | Diagnostic::Invalid { key, .. } => (*key, 0),
    });
    d.diagnostics.dedup();
    d
}

/// Records a new entry; blocks that run through it are built again, to stop there.
fn add_entry(
    text: &Text<'_>,
    d: &mut Discovery,
    work: &mut BTreeSet<Key>,
    key: Key,
    reason: Reason,
) {
    if d.entries.contains_key(&key) {
        return;
    }
    d.entries.insert(key, reason);
    if reason != Reason::Hle {
        work.insert(key);
    }
    // A block covers `key` when it starts in the same instruction set at most `max_block_insns` four-byte
    // instructions before it, ends after it, and has an instruction boundary there. Blocks can overlap, so each one
    // is checked.
    let addr = key & !1;
    let lowest = addr.saturating_sub(d.max_block_insns.saturating_mul(4));
    let owners = d.blocks.range(lowest..key).filter(|&(&start, span)| {
        start & 1 == key & 1 && span.end > addr && boundary(text, start, addr)
    });
    work.extend(owners.map(|(&start, _)| start));
}

/// Whether a block of the same instruction set as `start` has an instruction that begins at `addr`, after its first.
/// A32 instructions are all 4 bytes; T32 lengths come from each first halfword.
fn boundary(text: &Text<'_>, start: Key, addr: u32) -> bool {
    let mut at = start & !1;
    if start & 1 == 0 {
        return (addr - at) % 4 == 0;
    }
    while at < addr {
        let Some(hw) = text.fetch16(at) else {
            return false;
        };
        at += if arm32_core::decode::t32::is_32bit(hw) {
            4
        } else {
            2
        };
    }
    at == addr
}

/// The keys a terminator can continue at directly.
fn successors(t: &Terminator, out: &mut Vec<(Key, Reason)>) {
    match t {
        Terminator::Jump(k) => out.push((*k, Reason::Branch)),
        Terminator::CondJump {
            taken, fallthrough, ..
        }
        | Terminator::TestJump {
            taken, fallthrough, ..
        } => {
            out.push((*taken, Reason::Branch));
            out.push((*fallthrough, Reason::Fallthrough));
        }
        Terminator::Call { target, ret } => {
            out.push((*target, Reason::Call));
            out.push((*ret, Reason::Return));
        }
        Terminator::CallIndirect { ret, .. } => out.push((*ret, Reason::Return)),
        Terminator::IndirectJump { .. } => {}
        // the runtime resumes after an SVC through the dispatcher; other halts resume at their own instruction, and
        // a Poll inside an IT block resumes in the interpreter
        Terminator::Halt {
            reason: HaltReason::Svc,
            resume,
            resume_it,
            ..
        } if !resume_it.in_it() => out.push((*resume, Reason::Fallthrough)),
        Terminator::Halt { .. } => {}
        Terminator::If {
            then, otherwise, ..
        } => {
            successors(then, out);
            if let Terminator::Jump(k) = **otherwise {
                out.push((k, Reason::Fallthrough));
            }
        }
    }
}

/// Returns the straight-line fallthrough target of a terminator, if execution can continue directly into the next
/// sequential block (including conditional branches and block splits).
fn straight_line_fallthrough(t: &Terminator) -> Option<Key> {
    match t {
        Terminator::Jump(k) => Some(*k),
        Terminator::CondJump { fallthrough, .. } | Terminator::TestJump { fallthrough, .. } => {
            Some(*fallthrough)
        }
        Terminator::If { otherwise, .. } => match otherwise.as_ref() {
            Terminator::Jump(k) => Some(*k),
            _ => None,
        },
        _ => None,
    }
}

/// Whether a `MOVW` under `low` and a later `MOVT` under `high`, with no flag write between them, can both execute:
/// every pair except a predicate and its inverse.
const fn can_both_pass(low: u8, high: u8) -> bool {
    let al = Cond::Al as u8;
    low >= al || high >= al || (low ^ 1) != high
}

/// The literal-pool words and `MOVW`/`MOVT` pairs of a block (arm32.md §4.8), as value seeds. Returns surviving `MOVW`
/// candidates at block exit so straight-line splits preserve pairs across boundaries.
fn values(
    text: &Text<'_>,
    b: &BuiltBlock,
    mut low: BTreeMap<Reg, BTreeSet<(u16, u8)>>,
    out: &mut Vec<(Key, Reason)>,
) -> BTreeMap<Reg, BTreeSet<(u16, u8)>> {
    for (i, insn) in b.insns.iter().enumerate() {
        match insn.op {
            D::Mem {
                load: true,
                size: MemSize::B32,
                addr,
                ..
            } if addr.rn.is_pc() => {
                if let MemOffset::Imm(imm) = addr.offset {
                    let base = insn.literal_base();
                    let at = if addr.add {
                        base.wrapping_add(imm)
                    } else {
                        base.wrapping_sub(imm)
                    };
                    if let Some(w) = text.word(at) {
                        out.push((w, Reason::Literal));
                    }
                }
            }
            D::MovImm16 {
                rd,
                imm16,
                top: true,
            } => {
                if let Some(cands) = low.get(&rd) {
                    let cur = insn.cond as u8;
                    for &(lo, low_cond) in cands {
                        if can_both_pass(low_cond, cur) {
                            out.push(((u32::from(imm16) << 16) | u32::from(lo), Reason::MovwMovt));
                        }
                    }
                }
            }
            _ => {}
        }
        // An unconditional write ends the register's MOVW values; a guarded one leaves them on the path where it
        // is skipped. A flag write lets any later predicate pass, so candidates become unconditional. A MOVW
        // starts a value.
        let end = b.starts.get(i + 1).copied().unwrap_or(b.block.body.len());
        let mut flags_written = false;
        for stmt in &b.block.body[b.starts[i]..end] {
            let (insts, guarded): (Vec<&Op>, bool) = match stmt {
                Stmt::Inst(x) => (vec![&x.op], false),
                Stmt::Guarded { body, .. } => (body.iter().map(|x| &x.op).collect(), true),
            };
            for op in insts {
                match op {
                    Op::SetReg(r, _) if !guarded => {
                        low.remove(r);
                    }
                    Op::SetNzcv { .. } => flags_written = true,
                    _ => {}
                }
            }
        }
        if flags_written {
            for cands in low.values_mut() {
                *cands = cands.iter().map(|&(lo, _)| (lo, Cond::Al as u8)).collect();
            }
        }
        if let D::MovImm16 {
            rd,
            imm16,
            top: false,
        } = insn.op
        {
            low.entry(rd).or_default().insert((imm16, insn.cond as u8));
        }
    }
    low
}
