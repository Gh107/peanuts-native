// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Dead-flag elimination (arm32.md §4.4), then removal of the pure ops nothing uses.
//!
//! - **Backward over one block.** All four flags are live at the terminator (another block or the runtime may read
//!   them); liveness across blocks can come later without changing the IR.
//! - **Readers.** `CondHolds` and a guarded list's condition read the flags their condition tests. `GetNzcv` reads
//!   only the flags its users take with `FlagOf`, and all four if any other op uses it.
//! - **Writers.** A `SetNzcv` whose flags are all dead is removed; one with some dead flags writes only the live ones.
//!   A write kills the flags it writes; for a guarded list the flags live before it are those live if it runs, those
//!   live if it does not, and those its condition tests.
//! - **Then dead code.** An op with no effect (arm32.md §4.4: loads count as effects, since they can fault) whose
//!   results nothing uses is removed, and a guarded list left empty with it.
//!
//! The pass is conservative: what it keeps is exactly what the block computed before, at every exit (checked against
//! `arm32_core::interp` in `tests/opt_tests.rs`).

use arm32_core::Cond;
use arm32_core::block::BuiltBlock;
use arm32_core::ir::{Block, Flag, FlagMask, Inst, Op, Stmt};

/// What the pass changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OptStats {
    /// `SetNzcv` ops removed.
    pub flag_writes_removed: u32,
    /// `SetNzcv` ops left writing fewer flags.
    pub flag_writes_narrowed: u32,
    /// Other ops removed as unused.
    pub ops_removed: u32,
}

impl OptStats {
    pub fn add(&mut self, o: OptStats) {
        self.flag_writes_removed += o.flag_writes_removed;
        self.flag_writes_narrowed += o.flag_writes_narrowed;
        self.ops_removed += o.ops_removed;
    }
}

/// The four flags as a mask in `FlagMask` order (bit 3 = N … bit 0 = V).
const ALL: u8 = 0b1111;

const fn flag_bit(f: Flag) -> u8 {
    match f {
        Flag::N => 0b1000,
        Flag::Z => 0b0100,
        Flag::C => 0b0010,
        Flag::V => 0b0001,
    }
}

/// The flags `cond` tests (ARM `ConditionHolds`).
pub const fn cond_reads(cond: Cond) -> u8 {
    match cond {
        Cond::Eq | Cond::Ne => 0b0100,
        Cond::Cs | Cond::Cc => 0b0010,
        Cond::Mi | Cond::Pl => 0b1000,
        Cond::Vs | Cond::Vc => 0b0001,
        Cond::Hi | Cond::Ls => 0b0110,
        Cond::Ge | Cond::Lt => 0b1001,
        Cond::Gt | Cond::Le => 0b1101,
        Cond::Al | Cond::Nv => 0,
    }
}

/// Optimises a built block in place, keeping its instruction starts in step.
pub fn optimize_built(b: &mut BuiltBlock) -> OptStats {
    let (stats, kept) = run(&mut b.block);
    // an instruction starts at the first statement kept at or after its old start
    let mut new_index = Vec::with_capacity(kept.len() + 1);
    let mut n = 0;
    for &k in &kept {
        new_index.push(n);
        n += usize::from(k);
    }
    new_index.push(n);
    for s in &mut b.starts {
        *s = new_index[*s];
    }
    stats
}

/// Optimises one block in place.
pub fn optimize(block: &mut Block) -> OptStats {
    run(block).0
}

/// The pass; also says which of the original top-level statements were kept.
fn run(block: &mut Block) -> (OptStats, Vec<bool>) {
    let mut stats = OptStats::default();
    let uses = nzcv_uses(block);
    // ---- dead flags ----
    let mut kept = vec![true; block.body.len()];
    let mut live = ALL;
    for (i, stmt) in block.body.iter_mut().enumerate().rev() {
        match stmt {
            Stmt::Inst(inst) => {
                let (before, keep) = flags_backward(inst, live, &uses, &mut stats);
                live = before;
                kept[i] = keep;
            }
            Stmt::Guarded { cond, body } => {
                let mut inner = live;
                let mut keep = vec![true; body.len()];
                for (j, inst) in body.iter_mut().enumerate().rev() {
                    (inner, keep[j]) = flags_backward(inst, inner, &uses, &mut stats);
                }
                let mut k = keep.into_iter();
                body.retain(|_| k.next().unwrap_or(true));
                live |= inner | cond_reads(*cond);
            }
        }
    }

    // ---- dead code ----
    let mut used = vec![false; block.values as usize];
    for v in block.term.operands() {
        used[v.0 as usize] = true;
    }
    let keep_inst = |inst: &Inst, used: &mut [bool], stats: &mut OptStats| -> bool {
        let keep = inst.op.has_effect() || inst.results.iter().any(|v| used[v.0 as usize]);
        if keep {
            for v in inst.op.operands() {
                used[v.0 as usize] = true;
            }
        } else {
            stats.ops_removed += 1;
        }
        keep
    };
    for (i, stmt) in block.body.iter_mut().enumerate().rev() {
        if !kept[i] {
            continue;
        }
        match stmt {
            Stmt::Inst(inst) => kept[i] = keep_inst(inst, &mut used, &mut stats),
            Stmt::Guarded { body, .. } => {
                let mut keep = vec![true; body.len()];
                for (j, inst) in body.iter().enumerate().rev() {
                    keep[j] = keep_inst(inst, &mut used, &mut stats);
                }
                let mut k = keep.into_iter();
                body.retain(|_| k.next().unwrap_or(true));
                kept[i] = !body.is_empty();
            }
        }
    }
    let mut k = kept.iter();
    block.body.retain(|_| *k.next().unwrap_or(&true));
    (stats, kept)
}

/// For each value, the flags its users read if it is a `GetNzcv` result: `FlagOf` reads one flag, any other use
/// all four.
fn nzcv_uses(block: &Block) -> Vec<u8> {
    let mut uses = vec![0u8; block.values as usize];
    let mut visit = |inst: &Inst| match inst.op {
        Op::FlagOf(f, v) => uses[v.0 as usize] |= flag_bit(f),
        op => {
            for v in op.operands() {
                uses[v.0 as usize] = ALL;
            }
        }
    };
    for stmt in &block.body {
        match stmt {
            Stmt::Inst(i) => visit(i),
            Stmt::Guarded { body, .. } => body.iter().for_each(&mut visit),
        }
    }
    for v in block.term.operands() {
        uses[v.0 as usize] = ALL;
    }
    uses
}

/// One op of the backward flag pass, given the flags live after it: narrows a `SetNzcv` to its live flags, and
/// returns the flags live before the op and whether the op stays.
fn flags_backward(inst: &mut Inst, live: u8, uses: &[u8], stats: &mut OptStats) -> (u8, bool) {
    match &mut inst.op {
        Op::SetNzcv { mask, .. } => {
            let written = mask.0 & ALL;
            let keep = written & live;
            if keep == 0 {
                stats.flag_writes_removed += 1;
                return (live, false);
            }
            if keep != written {
                stats.flag_writes_narrowed += 1;
                *mask = FlagMask(keep);
            }
            (live & !written, true)
        }
        Op::GetNzcv => (
            live | inst.results.first().map_or(ALL, |v| uses[v.0 as usize]),
            true,
        ),
        Op::CondHolds(c) => (live | cond_reads(*c), true),
        // Faulting memory and alignment ops may expose NZCV if resumed at the faulting PC and later stopped at Poll
        // (arm32.md §4.9), so keep all flags live across them, and across the endianness check, which can halt.
        Op::Load { .. }
        | Op::LoadAcq { .. }
        | Op::LoadPair64(_)
        | Op::LoadExcl { .. }
        | Op::Store { .. }
        | Op::StoreRel { .. }
        | Op::StorePair64 { .. }
        | Op::StoreExcl { .. }
        | Op::CheckAlign { .. }
        | Op::CheckEndian { .. } => (ALL, true),
        _ => (live, true),
    }
}
