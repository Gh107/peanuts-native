// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The game's barriers outside draw passes, as the narrowest Vulkan barrier that keeps NVN's
// ordering. The replay's hook (vka_gbar.c) runs it through the `pn_rg_gbar_*` functions on a
// `PnRgGbar` it keeps. It was the C of vka_gbar.h with its host test (t_android_gbar.c), which
// the exhaustive test below replaces.
//
// NVN orders the work before a barrier against the work after it. A full barrier (every stage,
// every write to every read) drains a tiler's whole GPU; between two small compute dispatches
// that costs about 8 us on Adreno. A game barrier taken outside a draw pass is therefore left
// pending while everything recorded since the last full barrier is a dispatch or a state
// command, and the next command decides it:
// - a dispatch: compute writes to compute reads and writes (`Barrier::Narrow`), with indirect
//   reads when the barrier asked for indirect data or the dispatch is indirect;
// - any other work: compute writes to every later command (`Barrier::Settle`), before that work;
// - a full barrier: covers it.
// After a narrow barrier the compute work before it is still owed to the later non-compute work
// of the same stretch (settle once), and to an indirect dispatch whose indirect reads the narrow
// barrier did not cover (`Barrier::Indirect`, once). A game barrier with nothing recorded since
// the last barrier is merged.
//
// Rule B3 leaves a pass's end barrier pending the same way (`GameBarriers::pass_end`), and the
// command recorded next decides it (`GameBarriers::next`): a pass begin whose draws read nothing
// before their pixel shader that a pass before them may have written (the plan's
// `SkeletonPlan::quiet_at`) gets it with only the pixel stages waiting, so its vertex work may
// run while the passes before it finish; what that barrier left out is owed to the next pass's
// end barrier. Any other command gets the barrier as before, with what is owed.

use crate::graph::PnRgBarrier;
use crate::vk_bits::{
    PN_RG_ACC_INDIRECT_READ, PN_RG_ACC_MEM_READ, PN_RG_ACC_MEM_WRITE, PN_RG_ACC_SHADER_READ,
    PN_RG_ACC_SHADER_WRITE, PN_RG_ACC_UNIFORM_READ, PN_RG_STAGE_3D_ONLY, PN_RG_STAGE_ALL_COMMANDS,
    PN_RG_STAGE_ALL_GRAPHICS, PN_RG_STAGE_COMPUTE_SHADER, PN_RG_STAGE_DRAW_INDIRECT,
};

/// NVN_BARRIER_ORDER_INDIRECT_DATA_BIT.
pub(crate) const NVN_ORDER_INDIRECT_DATA: u32 = 0x8;

/// What was recorded since the last barrier.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Since {
    /// Nothing since the last full or narrow barrier.
    Nothing,
    /// Dispatches (and state) only.
    Compute,
    /// Other work, or not known.
    Other,
}

/// A command about to be recorded.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Cmd {
    State,
    Dispatch,
    DispatchIndirect,
    /// Draws, a pass's begin or end, clears, copies, fills, updates, blits, other barriers.
    Work,
    /// A full barrier.
    Full,
    /// A pass's begin (work); `quiet`: its draws need nothing of the passes before them before
    /// their pixel shaders (rule B3, `SkeletonPlan::quiet_at`).
    Begin {
        quiet: bool,
    },
    /// A host barrier that is not full (work); it may be recorded inside a pass.
    OtherBarrier,
    /// A clear-only pass (no draws, no shader stages that read prior pending writes): transparent
    /// to pending game barriers and pending/owed rule B3 pass-end barriers, leaving `since` intact.
    ClearOnly,
}

/// The barrier to record before a command.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Barrier {
    None,
    /// Compute writes to compute reads and writes (and indirect reads when `indirect`).
    Narrow {
        indirect: bool,
    },
    /// Compute writes to indirect-command reads.
    Indirect,
    /// Compute writes to every later command.
    Settle,
}

/// A host pipeline barrier as a command kind (`HostBarrier::classify`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HostBarrier {
    /// Work of its own: what is pending is recorded before it.
    Work,
    /// Covers what is pending, as a full barrier.
    Full,
    /// Leaves nothing since unordered: the caller records it and starts over from nothing.
    SinceNone,
}

/// Counters: game barriers recorded full, narrow, merged; settle barriers (pending, owed);
/// indirect ones.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct GameBarrierStats {
    pub full: u64,
    pub narrow: u64,
    pub merged: u64,
    pub settled: u64,
    pub owed: u64,
    pub indirect: u64,
    /// Rule B3: pass end barriers left pending, then recorded with the pixel stages waiting.
    pub pass_narrow: u64,
    /// ... or recorded as before (with what was owed).
    pub pass_full: u64,
    /// Clear-only passes recorded transparently without consuming pending barriers.
    pub clear_only: u64,
}

/// The state of one command buffer. Invariant: something is pending or owed only while every
/// command since the last full barrier is a dispatch or a state command.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct GameBarriers {
    since: Since,
    pending: bool,
    /// A narrow barrier was recorded and the non-compute work after it still needs one.
    owed: bool,
    /// ... and it covered indirect reads.
    owed_indirect: bool,
    /// The pending barriers' NVN bits, or-ed.
    bits: u32,
    /// Rule B3: a pass's end barrier left pending.
    end: Option<PnRgBarrier>,
    /// Rule B3: the sources a narrow pass end barrier left out of its later stages, owed to the
    /// next pass end barrier (none: stage 0).
    owed_end: PnRgBarrier,
    /// Attachments written by the pass(es) behind a pending rule B3 `end` barrier.
    pending_targets: [PnRgGbarTarget; PN_RG_GBAR_MAX_TARGETS],
    pending_targets_n: u8,
    pending_targets_overflow: bool,
    pub stats: GameBarrierStats,
}

impl Default for GameBarriers {
    /// A new command buffer: what came before it is not known.
    fn default() -> Self {
        Self {
            since: Since::Other,
            pending: false,
            owed: false,
            owed_indirect: false,
            bits: 0,
            end: None,
            owed_end: PnRgBarrier::none(),
            pending_targets: [PnRgGbarTarget::default(); PN_RG_GBAR_MAX_TARGETS],
            pending_targets_n: 0,
            pending_targets_overflow: false,
            stats: GameBarrierStats::default(),
        }
    }
}

impl GameBarriers {
    fn clear_pending_targets(&mut self) {
        self.pending_targets = [PnRgGbarTarget::default(); PN_RG_GBAR_MAX_TARGETS];
        self.pending_targets_n = 0;
        self.pending_targets_overflow = false;
    }

    /// A new command buffer (the counters stay).
    pub fn reset(&mut self) {
        *self = Self {
            stats: self.stats,
            ..Self::default()
        };
    }

    /// A game barrier outside a draw pass. `narrow`: the narrow path is on
    /// (`DM_VK_BAR_NARROW`). true: taken, nothing to record now; false: the caller records a
    /// full barrier now (and then `cmd(Cmd::Full)`).
    pub fn game(&mut self, bits: u32, narrow: bool) -> bool {
        // right after a pass end left pending (rule B3), as right after the one the replay
        // recorded: nothing since it
        if narrow && self.end.is_some() {
            self.stats.merged += 1;
            return true;
        }
        if !narrow || self.since == Since::Other {
            self.stats.full += 1;
            return false;
        }
        if self.pending || self.since == Since::Nothing {
            self.stats.merged += 1;
            if self.pending {
                self.bits |= bits;
            }
            return true;
        }
        self.pending = true;
        self.bits = bits;
        true
    }

    /// A command about to be recorded: the barrier to record before it.
    pub fn cmd(&mut self, cmd: Cmd) -> Barrier {
        match cmd {
            Cmd::State => Barrier::None,
            Cmd::ClearOnly => {
                self.stats.clear_only += 1;
                Barrier::None
            }
            Cmd::Full => {
                *self = Self {
                    since: Since::Nothing,
                    stats: self.stats,
                    ..Self::default()
                };
                Barrier::None
            }
            Cmd::Dispatch | Cmd::DispatchIndirect => {
                let di = cmd == Cmd::DispatchIndirect;
                let mut r = Barrier::None;
                if self.pending {
                    let indirect = di || self.bits & NVN_ORDER_INDIRECT_DATA != 0;
                    self.pending = false;
                    self.bits = 0;
                    self.owed = true;
                    self.owed_indirect = indirect;
                    self.since = Since::Nothing;
                    self.stats.narrow += 1;
                    r = Barrier::Narrow { indirect };
                } else if di && self.owed && !self.owed_indirect {
                    self.owed_indirect = true;
                    self.stats.indirect += 1;
                    r = Barrier::Indirect;
                }
                if self.since == Since::Nothing {
                    self.since = Since::Compute;
                }
                r
            }
            Cmd::Work | Cmd::Begin { .. } | Cmd::OtherBarrier => {
                let mut r = Barrier::None;
                if self.pending || self.owed {
                    r = Barrier::Settle;
                    if self.pending {
                        self.stats.settled += 1;
                    } else {
                        self.stats.owed += 1;
                    }
                    self.pending = false;
                    self.owed = false;
                    self.owed_indirect = false;
                    self.bits = 0;
                }
                self.since = Since::Other;
                r
            }
        }
    }

    /// After a host barrier classified `HostBarrier::SinceNone` was recorded.
    pub fn since_nothing(&mut self) {
        self.since = Since::Nothing;
    }

    /// A pass's end barrier `e`, with what is owed added to its sources: `None` when it is left
    /// pending (`defer`, rule B3), else the barrier to record now. Not left pending: a barrier
    /// from every stage (the inline update copy after it needs it: `pn_rg_end_barrier`), or from
    /// every graphics stage (the pass's shaders wrote memory, which a later pass may read as
    /// vertices, indices, indirect arguments or uniforms before its pixel shader).
    pub fn pass_end(&mut self, e: PnRgBarrier, defer: bool) -> Option<PnRgBarrier> {
        self.pass_end_with_targets(e, defer, None)
    }

    /// Like `pass_end`, and records the render targets written by the pass while rule B3 leaves
    /// the barrier pending so a subsequent disjoint clear-only pass can remain transparent
    /// (`can_clear_only`). `targets == None` conservatively marks pending targets as overflowed.
    pub fn pass_end_with_targets(
        &mut self,
        mut e: PnRgBarrier,
        defer: bool,
        targets: Option<&[PnRgGbarTarget]>,
    ) -> Option<PnRgBarrier> {
        e.src_stage |= self.owed_end.src_stage;
        e.src_access |= self.owed_end.src_access;
        self.owed_end = PnRgBarrier::none();
        let had_pending = self.end.is_some();
        if let Some(p) = self.end.take() {
            e = union(e, p);
        }
        if defer && e.src_stage & (STAGE_ALL | PN_RG_STAGE_ALL_GRAPHICS) == 0 {
            if !had_pending {
                self.clear_pending_targets();
            }
            self.end = Some(e);
            match targets {
                None => {
                    self.pending_targets_overflow = true;
                }
                Some(list) => {
                    for &t in list {
                        if t.serial == 0 || t.addr_lo >= t.addr_hi {
                            self.pending_targets_overflow = true;
                            continue;
                        }
                        let n = (self.pending_targets_n as usize).min(PN_RG_GBAR_MAX_TARGETS);
                        if self.pending_targets[..n].contains(&t) {
                            continue;
                        }
                        if n < PN_RG_GBAR_MAX_TARGETS {
                            self.pending_targets[n] = t;
                            self.pending_targets_n = (n + 1) as u8;
                        } else {
                            self.pending_targets_overflow = true;
                        }
                    }
                }
            }
            None
        } else {
            self.clear_pending_targets();
            Some(e)
        }
    }

    /// Whether a clear-only pass on `target` can safely run transparently across the currently
    /// pending rule B3 pass-end barrier without risking a WAW/RAW hazard.
    pub fn can_clear_only(&self, target: PnRgGbarTarget) -> bool {
        can_clear_only_parts(
            self.end.is_some(),
            self.pending,
            self.owed,
            self.owed_end.src_stage,
            &self.pending_targets,
            self.pending_targets_n,
            self.pending_targets_overflow,
            target,
        )
    }

    /// A command about to be recorded: the one barrier to record before it, for the pass end
    /// left pending or owed (rule B3) and the game's barriers (`cmd`).
    pub fn next(&mut self, cmd: Cmd) -> Option<PnRgBarrier> {
        let owed = self.owed_end.src_stage != 0;
        let full_of = |e: PnRgBarrier| PnRgBarrier {
            dst_stage: STAGE_ALL,
            dst_access: ACC_MEM_READ | ACC_MEM_WRITE,
            ..e
        };
        let mut out = None;
        match cmd {
            Cmd::State => {}
            Cmd::ClearOnly => {
                self.stats.clear_only += 1;
                return None;
            }
            // shortcut: a full barrier is taken to cover the pass end's sources; the only one the
            // hook calls full without ALL_COMMANDS sources (compute writes to everything, the
            // dispatch settle) never meets a pass end left pending, which any dispatch settles
            Cmd::Full => {
                self.end = None;
                self.owed_end = PnRgBarrier::none();
                self.clear_pending_targets();
            }
            Cmd::Begin { quiet: true } => {
                if let Some(e) = self.end.take() {
                    self.clear_pending_targets();
                    self.owed_end.src_stage |= e.src_stage;
                    self.owed_end.src_access |= e.src_access;
                    self.stats.pass_narrow += 1;
                    out = Some(PnRgBarrier {
                        dst_stage: PN_RG_STAGE_3D_ONLY,
                        ..e
                    });
                }
            }
            // inside a pass nothing owed may be recorded; a pending end is never inside one
            Cmd::OtherBarrier => {
                if let Some(e) = self.end.take() {
                    self.clear_pending_targets();
                    self.stats.pass_full += 1;
                    out = Some(full_of(e));
                }
            }
            Cmd::Begin { quiet: false } | Cmd::Work | Cmd::Dispatch | Cmd::DispatchIndirect => {
                let mut e = self.end.take();
                self.clear_pending_targets();
                if e.is_some() {
                    self.stats.pass_full += 1;
                }
                if owed {
                    e = Some(union(e.unwrap_or(self.owed_end), self.owed_end));
                    self.owed_end = PnRgBarrier::none();
                }
                out = e.map(full_of);
            }
        }
        // the barrier as the hook would have taken it had the replay recorded it, then the command
        let mut game = Barrier::None;
        if let Some(o) = out {
            let k = HostBarrier::classify(
                o.src_stage,
                o.dst_stage,
                o.src_access,
                o.dst_access,
                false,
                true,
            );
            game = self.cmd(if k == HostBarrier::Full {
                Cmd::Full
            } else {
                Cmd::Work
            });
            if k == HostBarrier::SinceNone {
                self.since_nothing();
            }
        }
        let after = self.cmd(match cmd {
            Cmd::Begin { .. } | Cmd::OtherBarrier => Cmd::Work,
            c => c,
        });
        match (out, game, after) {
            (None, _, b) => masks(b),
            (Some(o), Barrier::None, Barrier::None) => Some(o),
            // the game's barrier too (never met: nothing is pending of the game's after a pass)
            (Some(o), _, _) => Some(union(full_of(o), masks(Barrier::Settle).unwrap_or(o))),
        }
    }
}

/// Shared disjointness check for both `GameBarriers::can_clear_only` and zero-copy
/// `pn_rg_gbar_can_clear_only`.
#[allow(clippy::too_many_arguments)]
fn can_clear_only_parts(
    end_pending: bool,
    pending: bool,
    owed: bool,
    owed_end_src_stage: u32,
    pending_targets: &[PnRgGbarTarget; PN_RG_GBAR_MAX_TARGETS],
    pending_targets_n: u8,
    pending_targets_overflow: bool,
    target: PnRgGbarTarget,
) -> bool {
    if !end_pending
        || pending
        || owed
        || owed_end_src_stage != 0
        || pending_targets_overflow
        || target.serial == 0
        || target.addr_lo >= target.addr_hi
    {
        return false;
    }
    let n = pending_targets_n as usize;
    if n > PN_RG_GBAR_MAX_TARGETS {
        return false;
    }
    for &p in &pending_targets[..n] {
        if p.serial == target.serial || p.addr_lo >= p.addr_hi {
            return false;
        }
        if !(target.addr_hi <= p.addr_lo || p.addr_hi <= target.addr_lo) {
            return false;
        }
    }
    true
}

/// Both barriers' stages and accesses.
fn union(a: PnRgBarrier, b: PnRgBarrier) -> PnRgBarrier {
    PnRgBarrier {
        src_stage: a.src_stage | b.src_stage,
        src_access: a.src_access | b.src_access,
        dst_stage: a.dst_stage | b.dst_stage,
        dst_access: a.dst_access | b.dst_access,
        emit: true,
    }
}

/// A game barrier's stages and accesses (the replay recorded them as vka_gbar.c `rec`).
fn masks(b: Barrier) -> Option<PnRgBarrier> {
    let ind_stage = PN_RG_STAGE_DRAW_INDIRECT;
    let (dst_stage, dst_access) = match b {
        Barrier::None => return None,
        Barrier::Narrow { indirect } => (
            STAGE_COMPUTE | if indirect { ind_stage } else { 0 },
            PN_RG_ACC_SHADER_READ
                | ACC_SHADER_WRITE
                | PN_RG_ACC_UNIFORM_READ
                | if indirect { PN_RG_ACC_INDIRECT_READ } else { 0 },
        ),
        Barrier::Indirect => (ind_stage, PN_RG_ACC_INDIRECT_READ),
        Barrier::Settle => (STAGE_ALL, ACC_MEM_READ | ACC_MEM_WRITE),
    };
    Some(PnRgBarrier {
        src_stage: STAGE_COMPUTE,
        src_access: ACC_SHADER_WRITE,
        dst_stage,
        dst_access,
        emit: true,
    })
}

const STAGE_COMPUTE: u32 = PN_RG_STAGE_COMPUTE_SHADER;
const STAGE_ALL: u32 = PN_RG_STAGE_ALL_COMMANDS;
const ACC_SHADER_WRITE: u32 = PN_RG_ACC_SHADER_WRITE;
const ACC_MEM_READ: u32 = PN_RG_ACC_MEM_READ;
const ACC_MEM_WRITE: u32 = PN_RG_ACC_MEM_WRITE;

impl HostBarrier {
    /// A host pipeline barrier (stages `src` -> `dst`, accesses, `others`: buffer or image
    /// barriers beside it) as a command kind. `scoped` (`DM_VK_BAR_SCOPED`, default on): one to
    /// ALL_COMMANDS reads and writes is full also from compute shader writes, and any other one
    /// to ALL_COMMANDS reads and writes without other barriers leaves nothing since unordered.
    /// Off: only ALL_COMMANDS to ALL_COMMANDS from every write to every read is full.
    pub fn classify(
        src: u32,
        dst: u32,
        src_acc: u32,
        dst_acc: u32,
        others: bool,
        scoped: bool,
    ) -> Self {
        let rw = ACC_MEM_READ | ACC_MEM_WRITE;
        if !scoped {
            return if src == STAGE_ALL
                && dst == STAGE_ALL
                && src_acc & ACC_MEM_WRITE != 0
                && dst_acc & rw == rw
            {
                HostBarrier::Full
            } else {
                HostBarrier::Work
            };
        }
        if dst != STAGE_ALL || dst_acc & rw != rw || src_acc == 0 {
            return HostBarrier::Work;
        }
        if (src == STAGE_ALL && src_acc & ACC_MEM_WRITE != 0)
            || (src & STAGE_COMPUTE != 0 && src_acc & ACC_SHADER_WRITE != 0)
        {
            return HostBarrier::Full;
        }
        if others {
            HostBarrier::Work
        } else {
            HostBarrier::SinceNone
        }
    }
}

/// A command's kind for `pn_rg_gbar_cmd` (`Cmd`).
pub const PN_RG_GBAR_C_STATE: u32 = 0;
pub const PN_RG_GBAR_C_DISPATCH: u32 = 1;
pub const PN_RG_GBAR_C_DISPATCH_IND: u32 = 2;
pub const PN_RG_GBAR_C_WORK: u32 = 3;
pub const PN_RG_GBAR_C_FULL: u32 = 4;
/// A pass's begin, and one rule B3 may let overlap the passes before it (`Cmd::Begin`).
pub const PN_RG_GBAR_C_BEGIN: u32 = 5;
pub const PN_RG_GBAR_C_BEGIN_QUIET: u32 = 6;
/// A host barrier that is not full (`Cmd::OtherBarrier`).
pub const PN_RG_GBAR_C_BARRIER: u32 = 7;
/// A clear-only pass that does not consume pending barriers or flip pass-end state (`Cmd::ClearOnly`).
pub const PN_RG_GBAR_C_CLEAR_ONLY: u32 = 8;
/// The barrier to record before it (`Barrier`): none, compute to compute (with indirect reads
/// when `pn_rg_gbar_cmd` says so), compute to indirect reads, compute to every later command.
pub const PN_RG_GBAR_B_NONE: u32 = 0;
pub const PN_RG_GBAR_B_NARROW: u32 = 1;
pub const PN_RG_GBAR_B_INDIRECT: u32 = 2;
pub const PN_RG_GBAR_B_SETTLE: u32 = 3;
/// A pass end barrier (rule B3), alone or with the game's: `PnRgGbar::out` says which.
pub const PN_RG_GBAR_B_PASS_END: u32 = 4;
/// A host barrier's kind (`HostBarrier`).
pub const PN_RG_GBAR_H_WORK: u32 = 0;
pub const PN_RG_GBAR_H_FULL: u32 = 1;
pub const PN_RG_GBAR_H_SINCE_NONE: u32 = 2;

/// Maximum distinct targets tracked across a pending rule B3 pass-end barrier.
pub const PN_RG_GBAR_MAX_TARGETS: usize = 16;

/// One render-target attachment tracked across a pending rule B3 pass-end barrier, or a
/// candidate target for clear-only transparency (`pn_rg_gbar_can_clear_only`).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PnRgGbarTarget {
    pub serial: u64,
    pub addr_lo: u64,
    pub addr_hi: u64,
}

/// `GameBarrierStats` as the replay keeps them.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PnRgGbarStats {
    pub full: u64,
    pub narrow: u64,
    pub merged: u64,
    pub settled: u64,
    pub owed: u64,
    pub indirect: u64,
    pub pass_narrow: u64,
    pub pass_full: u64,
    pub clear_only: u64,
}

/// `GameBarriers` as the replay keeps it (one, for the command buffer it records). All zero is
/// a valid state (nothing recorded since a barrier); `pn_rg_gbar_reset` starts a command buffer.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PnRgGbar {
    /// 0 nothing, 1 dispatches only, 2 other work or not known.
    pub since: u8,
    pub pending: bool,
    pub owed: bool,
    pub owed_indirect: bool,
    pub bits: u32,
    /// Rule B3: a pass end barrier left pending (`end`), and what is owed of one.
    pub end_pending: bool,
    pub end: PnRgBarrier,
    pub owed_end: PnRgBarrier,
    /// Attachments written by the pass(es) behind a pending rule B3 `end` barrier.
    pub pending_targets: [PnRgGbarTarget; PN_RG_GBAR_MAX_TARGETS],
    pub pending_targets_n: u8,
    pub pending_targets_overflow: bool,
    /// The barrier `pn_rg_gbar_cmd` chose last: the replay records this one.
    pub out: PnRgBarrier,
    pub stats: PnRgGbarStats,
}

impl From<&PnRgGbar> for GameBarriers {
    fn from(g: &PnRgGbar) -> Self {
        let s = g.stats;
        let raw_n = g.pending_targets_n as usize;
        let (pending_targets_n, pending_targets_overflow) = if raw_n > PN_RG_GBAR_MAX_TARGETS {
            (PN_RG_GBAR_MAX_TARGETS as u8, true)
        } else {
            (g.pending_targets_n, g.pending_targets_overflow)
        };
        Self {
            since: match g.since {
                0 => Since::Nothing,
                1 => Since::Compute,
                _ => Since::Other,
            },
            pending: g.pending,
            owed: g.owed,
            owed_indirect: g.owed_indirect,
            bits: g.bits,
            end: g.end_pending.then_some(g.end),
            owed_end: g.owed_end,
            pending_targets: g.pending_targets,
            pending_targets_n,
            pending_targets_overflow,
            stats: GameBarrierStats {
                full: s.full,
                narrow: s.narrow,
                merged: s.merged,
                settled: s.settled,
                owed: s.owed,
                indirect: s.indirect,
                pass_narrow: s.pass_narrow,
                pass_full: s.pass_full,
                clear_only: s.clear_only,
            },
        }
    }
}

impl From<&GameBarriers> for PnRgGbar {
    fn from(g: &GameBarriers) -> Self {
        let s = g.stats;
        Self {
            since: match g.since {
                Since::Nothing => 0,
                Since::Compute => 1,
                Since::Other => 2,
            },
            pending: g.pending,
            owed: g.owed,
            owed_indirect: g.owed_indirect,
            bits: g.bits,
            end_pending: g.end.is_some(),
            end: g.end.unwrap_or_default(),
            owed_end: g.owed_end,
            pending_targets: g.pending_targets,
            pending_targets_n: g.pending_targets_n,
            pending_targets_overflow: g.pending_targets_overflow,
            out: PnRgBarrier::default(),
            stats: PnRgGbarStats {
                full: s.full,
                narrow: s.narrow,
                merged: s.merged,
                settled: s.settled,
                owed: s.owed,
                indirect: s.indirect,
                pass_narrow: s.pass_narrow,
                pass_full: s.pass_full,
                clear_only: s.clear_only,
            },
        }
    }
}

/// Runs `f` on the replay's state at `g` (nothing when null).
fn with_gbar<R: Default>(g: *mut PnRgGbar, f: impl FnOnce(&mut GameBarriers) -> R) -> R {
    // SAFETY: the callers' contract: `g` null or a valid, exclusively used `PnRgGbar`.
    let Some(g) = (unsafe { g.as_mut() }) else {
        return R::default();
    };
    let mut s = GameBarriers::from(&*g);
    let r = f(&mut s);
    let out = g.out;
    *g = PnRgGbar::from(&s);
    g.out = out;
    r
}

/// A new command buffer: what came before it is not known (the counters stay).
///
/// # Safety
/// `g` null or a valid `PnRgGbar` no other call uses meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_gbar_reset(g: *mut PnRgGbar) {
    with_gbar(g, |s| s.reset());
}

/// A game barrier outside a draw pass (`GameBarriers::game`). true: taken; false: the caller
/// records a full barrier now (also its answer when `narrow` is off, which counts it full).
///
/// # Safety
/// As `pn_rg_gbar_reset`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_gbar_game(g: *mut PnRgGbar, bits: u32, narrow: bool) -> bool {
    with_gbar(g, |s| s.game(bits, narrow))
}

/// A command of kind `PN_RG_GBAR_C_*` about to be recorded: the `PN_RG_GBAR_B_*` barrier to
/// record before it, whose stages and accesses `g->out` holds (when not `PN_RG_GBAR_B_NONE`);
/// `*indirect` (when not null): a narrow one also covers indirect reads.
///
/// # Safety
/// As `pn_rg_gbar_reset`; `indirect` null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_gbar_cmd(g: *mut PnRgGbar, kind: u32, indirect: *mut bool) -> u32 {
    let cmd = match kind {
        PN_RG_GBAR_C_STATE => Cmd::State,
        PN_RG_GBAR_C_DISPATCH => Cmd::Dispatch,
        PN_RG_GBAR_C_DISPATCH_IND => Cmd::DispatchIndirect,
        PN_RG_GBAR_C_FULL => Cmd::Full,
        PN_RG_GBAR_C_BEGIN => Cmd::Begin { quiet: false },
        PN_RG_GBAR_C_BEGIN_QUIET => Cmd::Begin { quiet: true },
        PN_RG_GBAR_C_BARRIER => Cmd::OtherBarrier,
        PN_RG_GBAR_C_CLEAR_ONLY => Cmd::ClearOnly,
        _ => Cmd::Work,
    };
    let (out, pass) = with_gbar(g, |s| {
        let pending = s.end.is_some() || s.owed_end.src_stage != 0;
        (s.next(cmd), pending)
    });
    let code = match out {
        None => PN_RG_GBAR_B_NONE,
        Some(_) if pass => PN_RG_GBAR_B_PASS_END,
        Some(o) if o.dst_stage == STAGE_ALL => PN_RG_GBAR_B_SETTLE,
        Some(o) if o.dst_stage & STAGE_COMPUTE != 0 => PN_RG_GBAR_B_NARROW,
        Some(_) => PN_RG_GBAR_B_INDIRECT,
    };
    // SAFETY: as this function's contract.
    if let (Some(o), Some(g)) = (out, unsafe { g.as_mut() }) {
        g.out = o;
    }
    // SAFETY: null or writable per this function's contract.
    if let Some(i) = unsafe { indirect.as_mut() } {
        *i = out.is_some_and(|o| o.dst_access & PN_RG_ACC_INDIRECT_READ != 0);
    }
    code
}

/// A pass's end barrier `*e` (the replay's `rp_end`): true when the replay records it now, with
/// what is owed added (`GameBarriers::pass_end`); false when rule B3 (`rules`,
/// `DM_VK_RG_RULES`) left it pending, which needs the scoped barriers (`scoped`,
/// `DM_VK_BAR_SCOPED`).
///
/// # Safety
/// As `pn_rg_gbar_reset`; `e` a valid, writable `PnRgBarrier`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_gbar_pass_end(
    g: *mut PnRgGbar,
    e: *mut PnRgBarrier,
    rules: i32,
    scoped: bool,
) -> bool {
    // SAFETY: as this function's contract.
    let Some(e) = (unsafe { e.as_mut() }) else {
        return false;
    };
    if g.is_null() {
        return true;
    }
    let defer = scoped && crate::abi::pn_rg_rule_on(rules, crate::abi::PN_RG_RULE_B3_END_NARROW);
    match with_gbar(g, |s| s.pass_end(*e, defer)) {
        Some(now) => {
            *e = now;
            true
        }
        None => false,
    }
}

/// A pass's end barrier `*e` with the attachments it wrote (`targets[0..ntargets]`): true when
/// the replay records it now, false when rule B3 left it pending
/// (`GameBarriers::pass_end_with_targets`).
///
/// Target tracking is active only when `PN_RG_RULE_B3_CLEAR_ONLY` is enabled in `rules`;
/// otherwise `targets` is ignored and pending targets are conservatively marked overflowed
/// (matching `pn_rg_gbar_pass_end`). When `PN_RG_RULE_B3_CLEAR_ONLY` is enabled,
/// `targets == NULL` means target information is unavailable or overflowed, while a non-null
/// `targets` with `ntargets == 0` means the pass had zero attachments (`Some(&[])`).
///
/// # Safety
/// As `pn_rg_gbar_reset`; `e` a valid, writable `PnRgBarrier`; when `PN_RG_RULE_B3_CLEAR_ONLY` is
/// enabled, `targets` is non-null, and `ntargets > 0`, `targets` must be readable for `ntargets`
/// elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_gbar_pass_end_targets(
    g: *mut PnRgGbar,
    e: *mut PnRgBarrier,
    rules: i32,
    scoped: bool,
    targets: *const PnRgGbarTarget,
    ntargets: usize,
) -> bool {
    // SAFETY: as this function's contract.
    let Some(e) = (unsafe { e.as_mut() }) else {
        return false;
    };
    if g.is_null() {
        return true;
    }
    let list = if !crate::abi::pn_rg_rule_on(rules, crate::abi::PN_RG_RULE_B3_CLEAR_ONLY) {
        None
    } else {
        let max_len = isize::MAX as usize / std::mem::size_of::<PnRgGbarTarget>();
        if targets.is_null() || ntargets > max_len {
            None
        } else if ntargets == 0 {
            Some(&[][..])
        } else {
            // SAFETY: `targets` is non-null, `ntargets <= isize::MAX / size_of::<PnRgGbarTarget>()`,
            // and readable for `ntargets` elements per contract.
            Some(unsafe { std::slice::from_raw_parts(targets, ntargets) })
        }
    };
    let defer = scoped && crate::abi::pn_rg_rule_on(rules, crate::abi::PN_RG_RULE_B3_END_NARROW);
    match with_gbar(g, |s| s.pass_end_with_targets(*e, defer, list)) {
        Some(now) => {
            *e = now;
            true
        }
        None => false,
    }
}

/// A clear-only pass's post-clear attachment barrier `*e` (`vka_clear_outside`): true when the
/// replay records it now, false when rule B3 with `PN_RG_RULE_B3_CLEAR_ONLY` left it pending
/// and recorded `*target` (`GameBarriers::pass_end_with_targets`).
///
/// When `PN_RG_RULE_B3_CLEAR_ONLY` is off (including the default `-1`), `defer` is false so the
/// caller emits the attachment barrier immediately (identical to the prior non-deferred path).
///
/// # Safety
/// As `pn_rg_gbar_reset`; `e` a valid, writable `PnRgBarrier`; `target` null or a valid
/// `PnRgGbarTarget`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_gbar_clear_end(
    g: *mut PnRgGbar,
    e: *mut PnRgBarrier,
    rules: i32,
    scoped: bool,
    target: *const PnRgGbarTarget,
) -> bool {
    // SAFETY: as this function's contract.
    let Some(e) = (unsafe { e.as_mut() }) else {
        return false;
    };
    if g.is_null() {
        return true;
    }
    let defer = scoped
        && crate::abi::pn_rg_rule_on(rules, crate::abi::PN_RG_RULE_B3_END_NARROW)
        && crate::abi::pn_rg_rule_on(rules, crate::abi::PN_RG_RULE_B3_CLEAR_ONLY);
    // SAFETY: `target` is null or a valid `PnRgGbarTarget` per contract.
    let one = if defer {
        unsafe { target.as_ref() }.copied()
    } else {
        None
    };
    let list = one.as_ref().map(std::slice::from_ref);
    match with_gbar(g, |s| s.pass_end_with_targets(*e, defer, list)) {
        Some(now) => {
            *e = now;
            true
        }
        None => false,
    }
}

/// Whether a clear-only pass targeting `*target` can safely run transparently across the
/// currently pending rule B3 pass-end barrier (`GameBarriers::can_clear_only`), gated on
/// `PN_RG_RULE_B3_CLEAR_ONLY` in `rules`.
///
/// # Safety
/// `g` null or a valid `PnRgGbar`; `target` null or a valid `PnRgGbarTarget`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_gbar_can_clear_only(
    g: *const PnRgGbar,
    target: *const PnRgGbarTarget,
    rules: i32,
) -> bool {
    if !crate::abi::pn_rg_rule_on(rules, crate::abi::PN_RG_RULE_B3_CLEAR_ONLY) {
        return false;
    }
    // SAFETY: as this function's contract.
    let (Some(g), Some(target)) = (unsafe { g.as_ref() }, unsafe { target.as_ref() }) else {
        return false;
    };
    can_clear_only_parts(
        g.end_pending,
        g.pending,
        g.owed,
        g.owed_end.src_stage,
        &g.pending_targets,
        g.pending_targets_n,
        g.pending_targets_overflow,
        *target,
    )
}

/// The replay's statistics line of these counters since `*prev` (which it becomes), over
/// `frames` frames, into `buf` (`n` bytes with its NUL; empty when nothing was counted).
///
/// # Safety
/// `g` null or a valid `PnRgGbar`; `prev` null or a valid, writable `PnRgGbarStats`; `buf` null
/// or writable for `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_gbar_stats_line(
    g: *const PnRgGbar,
    prev: *mut PnRgGbarStats,
    frames: f64,
    buf: *mut std::ffi::c_char,
    n: usize,
) {
    // SAFETY: as this function's contract.
    let (Some(g), Some(p)) = (unsafe { g.as_ref() }, unsafe { prev.as_mut() }) else {
        return;
    };
    let (c, o) = (g.stats, *p);
    *p = c;
    let line = stats_line(&c, &o, frames);
    if buf.is_null() || n == 0 {
        return;
    }
    let k = line.len().min(n - 1);
    // SAFETY: `buf` writable for `n` bytes; `k + 1 <= n`.
    unsafe {
        std::ptr::copy_nonoverlapping(line.as_ptr(), buf.cast(), k);
        *buf.add(k) = 0;
    }
}

/// The statistics line of `c` since `o`: per frame, the game's barriers and, when rule B3 left
/// pass ends pending, those.
fn stats_line(c: &PnRgGbarStats, o: &PnRgGbarStats, frames: f64) -> String {
    let d = |a: u64, b: u64| a.wrapping_sub(b) as f64 / frames;
    let game = c.full - o.full + c.narrow - o.narrow + c.merged - o.merged;
    let pass = c.pass_narrow - o.pass_narrow + c.pass_full - o.pass_full;
    let clear = c.clear_only - o.clear_only;
    if frames <= 0.0 || game + pass + clear == 0 {
        return String::new();
    }
    let mut s = format!(
        "game barriers outside a draw pass per frame: {:.1} full, {:.1} compute-to-compute, {:.1} merged; barriers before other work after them {:.1} pending, {:.1} owed, {:.1} for indirect reads (DM_VK_BAR_NARROW)",
        d(c.full, o.full),
        d(c.narrow, o.narrow),
        d(c.merged, o.merged),
        d(c.settled, o.settled),
        d(c.owed, o.owed),
        d(c.indirect, o.indirect)
    );
    if pass != 0 {
        s += &format!(
            "; pass ends left pending {:.1}, recorded for the pixel stages {:.1} (DM_VK_RG_RULES B3)",
            pass as f64 / frames,
            d(c.pass_narrow, o.pass_narrow)
        );
    }
    if clear != 0 {
        s += &format!(
            "; clear-only transparent {:.1}",
            d(c.clear_only, o.clear_only)
        );
    }
    s
}

/// After a host barrier classified `PN_RG_GBAR_H_SINCE_NONE` was recorded.
///
/// # Safety
/// As `pn_rg_gbar_reset`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_gbar_since_nothing(g: *mut PnRgGbar) {
    with_gbar(g, |s| s.since_nothing());
}

/// A host pipeline barrier's kind (`HostBarrier::classify`): `PN_RG_GBAR_H_*`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_gbar_host(
    src: u32,
    dst: u32,
    src_acc: u32,
    dst_acc: u32,
    others: bool,
    scoped: bool,
) -> u32 {
    match HostBarrier::classify(src, dst, src_acc, dst_acc, others, scoped) {
        HostBarrier::Work => PN_RG_GBAR_H_WORK,
        HostBarrier::Full => PN_RG_GBAR_H_FULL,
        HostBarrier::SinceNone => PN_RG_GBAR_H_SINCE_NONE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A command buffer after its first full barrier.
    fn fresh() -> GameBarriers {
        let mut g = GameBarriers::default();
        g.cmd(Cmd::Full);
        g
    }

    const NARROW: Barrier = Barrier::Narrow { indirect: false };
    const NARROW_IND: Barrier = Barrier::Narrow { indirect: true };

    #[test]
    fn a_barrier_between_dispatches_is_compute_to_compute_at_the_next() {
        let mut g = fresh();
        g.cmd(Cmd::Dispatch);
        assert!(g.game(0, true));
        assert_eq!(g.cmd(Cmd::State), Barrier::None);
        assert_eq!(g.cmd(Cmd::Dispatch), NARROW);
        assert_eq!((g.stats.narrow, g.stats.full), (1, 0));
    }

    #[test]
    fn indirect_data_or_an_indirect_dispatch_covers_indirect_reads() {
        let mut g = fresh();
        g.cmd(Cmd::Dispatch);
        g.game(NVN_ORDER_INDIRECT_DATA, true);
        assert_eq!(g.cmd(Cmd::Dispatch), NARROW_IND);
        let mut g = fresh();
        g.cmd(Cmd::Dispatch);
        g.game(0, true);
        assert_eq!(g.cmd(Cmd::DispatchIndirect), NARROW_IND);
        // an indirect dispatch after a narrow barrier without them: indirect reads, once
        let mut g = fresh();
        g.cmd(Cmd::Dispatch);
        g.game(0, true);
        g.cmd(Cmd::Dispatch);
        assert_eq!(g.cmd(Cmd::DispatchIndirect), Barrier::Indirect);
        assert_eq!(g.cmd(Cmd::DispatchIndirect), Barrier::None);
    }

    #[test]
    fn other_work_settles_what_is_pending_or_owed_once() {
        let mut g = fresh();
        g.cmd(Cmd::Dispatch);
        g.game(0, true);
        assert_eq!(g.cmd(Cmd::Work), Barrier::Settle);
        assert_eq!(g.stats.settled, 1);
        let mut g = fresh();
        g.cmd(Cmd::Dispatch);
        g.game(0, true);
        g.cmd(Cmd::Dispatch);
        assert_eq!(g.cmd(Cmd::Work), Barrier::Settle);
        assert_eq!(g.stats.owed, 1);
        assert_eq!(g.cmd(Cmd::Work), Barrier::None);
        // a game barrier after other work is full
        assert!(!g.game(0, true));
        assert_eq!(g.stats.full, 1);
    }

    #[test]
    fn a_full_barrier_covers_what_is_pending_or_owed() {
        let mut g = fresh();
        g.cmd(Cmd::Dispatch);
        g.game(0, true);
        g.cmd(Cmd::Full);
        assert_eq!(g.cmd(Cmd::Work), Barrier::None);
        let mut g = fresh();
        g.cmd(Cmd::Dispatch);
        g.game(0, true);
        g.cmd(Cmd::Dispatch);
        g.cmd(Cmd::Full);
        assert_eq!(g.cmd(Cmd::Work), Barrier::None);
    }

    #[test]
    fn barriers_with_nothing_between_them_merge() {
        let mut g = fresh();
        g.cmd(Cmd::Dispatch);
        g.game(0, true);
        g.game(NVN_ORDER_INDIRECT_DATA, true);
        assert_eq!(g.cmd(Cmd::Dispatch), NARROW_IND);
        assert_eq!(g.stats.merged, 1);
        let mut g = fresh();
        assert!(g.game(0, true));
        assert_eq!(g.stats.merged, 1, "right after a full barrier");
        assert_eq!(g.cmd(Cmd::Dispatch), Barrier::None);
    }

    #[test]
    fn a_run_of_emitters_gets_one_narrow_barrier_each() {
        let mut g = fresh();
        for _ in 0..100 {
            g.cmd(Cmd::Dispatch);
            g.game(0, true);
        }
        assert_eq!((g.stats.narrow, g.stats.full, g.stats.merged), (99, 0, 0));
        assert_eq!(g.cmd(Cmd::Work), Barrier::Settle);
    }

    #[test]
    fn unknown_history_or_the_switch_off_is_full() {
        let mut g = GameBarriers::default();
        assert!(
            !g.game(0, true),
            "a new command buffer before its first full barrier"
        );
        let mut g = fresh();
        g.cmd(Cmd::Dispatch);
        assert!(!g.game(0, false));
        assert_eq!(g.stats.full, 1);
        g.reset();
        assert_eq!(g.stats.full, 1, "the counters stay");
        assert!(!g.game(0, true));
    }

    #[test]
    fn host_barriers_scoped_and_as_before() {
        use HostBarrier as H;
        let (all, cs, xfer, color) = (STAGE_ALL, STAGE_COMPUTE, 0x1000, 0x400);
        let (rw, xw, cw) = (ACC_MEM_READ | ACC_MEM_WRITE, 0x1000, 0x100);
        for scoped in [true, false] {
            assert_eq!(
                H::classify(all, all, ACC_MEM_WRITE, rw, false, scoped),
                H::Full
            );
        }
        assert_eq!(
            H::classify(cs, all, ACC_SHADER_WRITE, rw, false, true),
            H::Full
        );
        assert_eq!(
            H::classify(cs, all, ACC_SHADER_WRITE, rw, false, false),
            H::Work
        );
        assert_eq!(
            H::classify(cs, all, ACC_SHADER_WRITE, rw, true, true),
            H::Full
        );
        assert_eq!(H::classify(xfer, all, xw, rw, false, true), H::SinceNone);
        assert_eq!(H::classify(color, all, cw, rw, false, true), H::SinceNone);
        assert_eq!(H::classify(xfer, all, xw, rw, false, false), H::Work);
        assert_eq!(H::classify(color, all, cw, rw, false, false), H::Work);
        assert_eq!(H::classify(xfer, all, xw, rw, true, true), H::Work);
        assert_eq!(H::classify(all, xfer, rw, xw, false, true), H::Work);
        assert_eq!(H::classify(xfer, xfer, xw, xw, false, true), H::Work);
        assert_eq!(H::classify(xfer, all, 0, rw, false, true), H::Work);
        assert_eq!(
            H::classify(xfer, all, xw, ACC_MEM_READ, false, true),
            H::Work
        );
        // as the replay applies it: scoped COMPUTE->ALL settles a pending barrier; off, the
        // pending one is recorded before it, then it is other work
        let apply = |scoped| {
            let mut g = fresh();
            g.cmd(Cmd::Dispatch);
            assert!(g.game(0, true), "pending before COMPUTE->ALL");
            let kind = match H::classify(cs, all, ACC_SHADER_WRITE, rw, false, scoped) {
                H::Full => Cmd::Full,
                _ => Cmd::Work,
            };
            (g.cmd(kind), g.stats.settled, g.since)
        };
        assert_eq!(apply(true), (Barrier::None, 0, Since::Nothing));
        assert_eq!(apply(false), (Barrier::Settle, 1, Since::Other));
        // a scoped barrier to ALL leaves nothing since: the next game barrier is taken
        let mut g = fresh();
        g.cmd(Cmd::Dispatch);
        g.cmd(Cmd::Work);
        g.since_nothing();
        g.cmd(Cmd::Dispatch);
        assert!(g.game(0, true));
        assert_eq!(g.stats.full, 0);
    }

    // ---------- The exhaustive check: NVN's ordering holds for every short sequence ----------

    const ST_C: u8 = 1; // compute
    const ST_I: u8 = 2; // indirect-command read
    const ST_ALL: u8 = 7; // anything

    #[derive(Copy, Clone, PartialEq)]
    enum Ev {
        State,
        Disp,
        DispInd,
        Work,
        Full,
        Game,
        GameInd,
    }
    const EVS: [Ev; 7] = [
        Ev::State,
        Ev::Disp,
        Ev::DispInd,
        Ev::Work,
        Ev::Full,
        Ev::Game,
        Ev::GameInd,
    ];

    #[derive(Copy, Clone)]
    enum Item {
        Bar(u8, u8),
        Cmd(Ev),
        Mark,
    }

    fn src_of(e: Ev) -> u8 {
        if e == Ev::Work { ST_ALL } else { ST_C }
    }
    fn need_of(e: Ev) -> u8 {
        match e {
            Ev::Work => ST_ALL,
            Ev::DispInd => ST_C | ST_I,
            _ => ST_C,
        }
    }

    /// Replays `seq` and checks that two commands with an NVN barrier between them have
    /// recorded barriers between them whose source covers the first's stages and whose
    /// destinations cover what the second needs.
    fn check(seq: &[Ev], narrow: bool) -> Result<(), String> {
        let mut g = GameBarriers::default();
        let mut rec = vec![Item::Cmd(Ev::Work)]; // what came before the command buffer
        let put = |rec: &mut Vec<Item>, b: Barrier| match b {
            Barrier::Narrow { indirect } => {
                rec.push(Item::Bar(ST_C, ST_C | if indirect { ST_I } else { 0 }))
            }
            Barrier::Indirect => rec.push(Item::Bar(ST_C, ST_I)),
            Barrier::Settle => rec.push(Item::Bar(ST_C, ST_ALL)),
            Barrier::None => {}
        };
        for &e in seq {
            match e {
                Ev::State => {
                    g.cmd(Cmd::State);
                }
                Ev::Disp | Ev::DispInd | Ev::Work => {
                    let c = match e {
                        Ev::Disp => Cmd::Dispatch,
                        Ev::DispInd => Cmd::DispatchIndirect,
                        _ => Cmd::Work,
                    };
                    let b = g.cmd(c);
                    put(&mut rec, b);
                    rec.push(Item::Cmd(e));
                }
                Ev::Full => {
                    g.cmd(Cmd::Full);
                    rec.push(Item::Bar(ST_ALL, ST_ALL));
                    rec.push(Item::Mark);
                }
                Ev::Game | Ev::GameInd => {
                    rec.push(Item::Mark);
                    let bits = if e == Ev::GameInd {
                        NVN_ORDER_INDIRECT_DATA
                    } else {
                        0
                    };
                    if !g.game(bits, narrow) {
                        g.cmd(Cmd::Full);
                        rec.push(Item::Bar(ST_ALL, ST_ALL));
                    }
                }
            }
        }
        for i in 0..rec.len() {
            let Item::Cmd(a) = rec[i] else { continue };
            let mut marked = false;
            for j in i + 1..rec.len() {
                match rec[j] {
                    Item::Mark => marked = true,
                    Item::Cmd(b) if marked => {
                        let got = rec[i + 1..j].iter().fold(0, |m, it| match *it {
                            Item::Bar(s, d) if s & src_of(a) == src_of(a) => m | d,
                            _ => m,
                        });
                        let need = need_of(b);
                        if got & need != need {
                            return Err(format!("command {i} before {j}: {got:#x} of {need:#x}"));
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    #[test]
    fn every_sequence_of_up_to_seven_commands_keeps_nvns_order() {
        // the C test went to 8; 7 keeps this test quick in a debug build (960,799 sequences,
        // each with the narrow path on and off)
        let mut seq = Vec::with_capacity(7);
        let mut total = 0;
        for n in 1..=7u32 {
            for c in 0..7usize.pow(n) {
                seq.clear();
                let mut x = c;
                for _ in 0..n {
                    seq.push(EVS[x % 7]);
                    x /= 7;
                }
                for narrow in [false, true] {
                    total += 1;
                    if let Err(why) = check(&seq, narrow) {
                        let names: Vec<usize> = seq
                            .iter()
                            .map(|e| EVS.iter().position(|x| x == e).unwrap_or(9))
                            .collect();
                        panic!("sequence {names:?} (narrow {narrow}): {why}");
                    }
                }
            }
        }
        assert_eq!(total, 2 * (1..=7).map(|n| 7usize.pow(n)).sum::<usize>());
    }

    #[test]
    fn the_replays_state_runs_the_same_rule() {
        // a command buffer's sequence through the C entry points against the methods
        let mut g = PnRgGbar::default();
        let mut m = GameBarriers::default();
        unsafe { pn_rg_gbar_reset(&mut g) };
        m.reset();
        let mut ind = false;
        let seq = [
            PN_RG_GBAR_C_FULL,
            PN_RG_GBAR_C_DISPATCH,
            PN_RG_GBAR_C_DISPATCH_IND,
            PN_RG_GBAR_C_WORK,
        ];
        for (k, &c) in seq.iter().enumerate() {
            if k == 2 {
                assert!(unsafe { pn_rg_gbar_game(&mut g, NVN_ORDER_INDIRECT_DATA, true) });
                assert!(m.game(NVN_ORDER_INDIRECT_DATA, true));
            }
            let b = unsafe { pn_rg_gbar_cmd(&mut g, c, &mut ind) };
            let want = match m.cmd(match c {
                PN_RG_GBAR_C_FULL => Cmd::Full,
                PN_RG_GBAR_C_DISPATCH => Cmd::Dispatch,
                PN_RG_GBAR_C_DISPATCH_IND => Cmd::DispatchIndirect,
                _ => Cmd::Work,
            }) {
                Barrier::None => (PN_RG_GBAR_B_NONE, false),
                Barrier::Narrow { indirect } => (PN_RG_GBAR_B_NARROW, indirect),
                Barrier::Indirect => (PN_RG_GBAR_B_INDIRECT, true),
                Barrier::Settle => (PN_RG_GBAR_B_SETTLE, false),
            };
            assert_eq!((b, ind), want, "step {k}");
            assert_eq!(GameBarriers::from(&g), m);
        }
        assert_eq!((g.stats.narrow, g.stats.owed), (1, 1));
        // narrow off: counted full, the state untouched
        let before = g;
        assert!(!unsafe { pn_rg_gbar_game(&mut g, 0, false) });
        assert_eq!(
            (g.stats.full, g.since),
            (before.stats.full + 1, before.since)
        );
        // all zero is nothing since a barrier; null is no state
        assert_eq!(
            GameBarriers::from(&PnRgGbar::default()).since,
            Since::Nothing
        );
        assert_eq!(
            unsafe { pn_rg_gbar_cmd(std::ptr::null_mut(), PN_RG_GBAR_C_WORK, &mut ind) },
            0
        );
        assert_eq!(
            pn_rg_gbar_host(
                STAGE_ALL,
                STAGE_ALL,
                ACC_MEM_WRITE,
                ACC_MEM_READ | ACC_MEM_WRITE,
                false,
                true
            ),
            PN_RG_GBAR_H_FULL
        );
    }

    use crate::vk_bits::{
        PN_RG_ACC_COLOR_WRITE, PN_RG_ACC_DS_WRITE, PN_RG_STAGE_COLOR_ATT_OUTPUT, PN_RG_STAGE_DS,
    };

    /// A pass end barrier as `pn_rg_end_barrier` makes it (no shader writes, no copy after it).
    fn end_of(depth: bool) -> PnRgBarrier {
        end_with(depth, false)
    }

    /// ... and with the pass's shader writes.
    fn end_with(depth: bool, writes: bool) -> PnRgBarrier {
        PnRgBarrier {
            src_stage: PN_RG_STAGE_COLOR_ATT_OUTPUT
                | if depth { PN_RG_STAGE_DS } else { 0 }
                | if writes { PN_RG_STAGE_ALL_GRAPHICS } else { 0 },
            src_access: PN_RG_ACC_COLOR_WRITE
                | if depth { PN_RG_ACC_DS_WRITE } else { 0 }
                | if writes { ACC_SHADER_WRITE } else { 0 },
            dst_stage: STAGE_ALL,
            dst_access: ACC_MEM_READ | ACC_MEM_WRITE,
            emit: true,
        }
    }

    #[test]
    fn a_pass_end_is_left_pending_only_with_the_rule_and_not_before_a_copy() {
        let mut g = fresh();
        assert_eq!(g.pass_end(end_of(true), false), Some(end_of(true)));
        assert_eq!(g.pass_end(end_of(true), true), None);
        assert_eq!(g.next(Cmd::State), None);
        // the next work gets it as before
        assert_eq!(g.next(Cmd::Work), Some(end_of(true)));
        assert_eq!(g.stats.pass_full, 1);
        // a barrier from every stage (rule B1: the inline update copy follows) is recorded now
        let mut b1 = end_of(false);
        b1.src_stage = STAGE_ALL;
        assert_eq!(g.pass_end(b1, true), Some(b1));
        // and so is one after shader writes (a later pass may read them before its pixel shader)
        assert_eq!(
            g.pass_end(end_with(true, true), true),
            Some(end_with(true, true))
        );
    }

    #[test]
    fn a_game_barrier_right_after_a_pending_pass_end_merges_as_before() {
        // before: rp_end's barrier recorded (a SinceNone one), then the game's barrier merged
        let mut a = fresh();
        a.cmd(Cmd::Work);
        a.cmd(Cmd::OtherBarrier);
        a.since_nothing();
        assert!(a.game(0, true));
        // now: the end left pending, the game's barrier merged, the end still narrows
        let mut b = fresh();
        b.cmd(Cmd::Work);
        b.pass_end(end_of(false), true);
        assert!(b.game(0, true));
        assert_eq!(a.stats.merged, b.stats.merged);
        assert_eq!(
            b.next(Cmd::Begin { quiet: true }).map(|o| o.dst_stage),
            Some(PN_RG_STAGE_3D_ONLY)
        );
        // with the narrow path off it is full, as before
        let mut c = fresh();
        c.cmd(Cmd::Work);
        c.pass_end(end_of(false), true);
        assert!(!c.game(0, false));
    }

    #[test]
    fn a_quiet_begin_waits_with_its_pixel_stages_and_owes_the_rest() {
        let mut g = fresh();
        g.pass_end(end_of(true), true);
        let n = g.next(Cmd::Begin { quiet: true }).unwrap();
        assert_eq!(n.dst_stage, PN_RG_STAGE_3D_ONLY);
        assert_eq!(n.src_stage, end_of(true).src_stage);
        assert_eq!(g.stats.pass_narrow, 1);
        // a barrier inside the pass leaves what is owed
        assert_eq!(g.next(Cmd::OtherBarrier), None);
        // the next pass end waits for the depth the first one wrote too
        let e = g.pass_end(end_of(false), false).unwrap();
        assert_eq!(e.src_stage, end_of(true).src_stage);
        assert_eq!(e.src_access, end_of(true).src_access);
        // a full barrier covers what is pending
        let mut g = fresh();
        g.pass_end(end_of(false), true);
        assert_eq!(g.next(Cmd::Full), None);
        assert_eq!(g.next(Cmd::Work), None);
    }

    #[test]
    fn the_game_rule_sees_a_settled_pass_end_as_it_saw_the_replays() {
        // before: rp_end's barrier (a SinceNone one), a dispatch, the game's barrier taken narrow
        let mut a = fresh();
        a.cmd(Cmd::Work);
        a.since_nothing();
        a.cmd(Cmd::Dispatch);
        // now: left pending and settled at the dispatch
        let mut b = fresh();
        b.cmd(Cmd::Work);
        b.pass_end(end_of(false), true);
        assert!(b.next(Cmd::Dispatch).is_some());
        assert_eq!(a.since, b.since);
        assert_eq!(a.game(0, true), b.game(0, true));
        assert_eq!(a.cmd(Cmd::Dispatch), NARROW);
        assert_eq!(b.next(Cmd::Dispatch), masks(NARROW));
    }

    #[derive(Copy, Clone, Debug)]
    enum PassEv {
        /// The replay's pass end (depth, shader writes).
        End(bool, bool),
        Begin(bool),
        /// A pass of the replay's own, begun quiet, ended without `pass_end` (vka_exec.c clears
        /// drawn outside a pass, the depth copy).
        Own,
        Work,
        Barrier,
        Full,
        /// A game barrier outside a pass (the narrow path on).
        Game,
    }

    /// Every sequence of pass ends (with and without depth or shader writes), begins (quiet or
    /// not), passes of the replay's own, other work, barriers, full barriers and game barriers up
    /// to `len`, from inside a pass, then the submission's end (`vka_gbar_settle`): each pass's
    /// writes reach every later command that reads them, through a barrier recorded after the pass
    /// that waits for its stages: the pixel stages of a quiet begin, every stage of anything else.
    /// Returns the narrow ones met.
    fn check_pass_ends(len: usize) -> u64 {
        fn go(seq: &mut Vec<PassEv>, len: usize, narrow: &mut u64) {
            run(seq, narrow);
            if seq.len() == len {
                return;
            }
            for e in [
                PassEv::End(false, false),
                PassEv::End(true, false),
                PassEv::End(true, true),
                PassEv::Begin(false),
                PassEv::Begin(true),
                PassEv::Own,
                PassEv::Work,
                PassEv::Barrier,
                PassEv::Full,
                PassEv::Game,
            ] {
                seq.push(e);
                go(seq, len, narrow);
                seq.pop();
            }
        }
        fn run(seq: &[PassEv], narrow: &mut u64) {
            let mut g = fresh();
            let mut open = true;
            // (barriers recorded before it, sources, shader writes)
            let mut ends: Vec<(usize, u32, bool)> = Vec::new();
            let mut bars: Vec<PnRgBarrier> = Vec::new();
            // shader writes may be read before the pixel shader, by any reader
            let covered = |bars: &[PnRgBarrier], ends: &[(usize, u32, bool)], dst: u32| {
                ends.iter().all(|&(at, src, writes)| {
                    let dst = if writes { STAGE_ALL } else { dst };
                    bars[at..].iter().any(|b| {
                        (b.src_stage & STAGE_ALL != 0 || b.src_stage & src == src)
                            && (b.dst_stage & STAGE_ALL != 0 || b.dst_stage & dst == dst)
                    })
                })
            };
            for &e in seq {
                match e {
                    PassEv::End(depth, writes) => {
                        if !open {
                            return;
                        }
                        open = false;
                        let e = end_with(depth, writes);
                        ends.push((bars.len(), e.src_stage, writes));
                        bars.extend(g.pass_end(e, true));
                    }
                    PassEv::Own => {
                        if open {
                            return;
                        }
                        bars.extend(g.next(Cmd::Begin { quiet: true }));
                        assert!(covered(&bars, &ends, PN_RG_STAGE_3D_ONLY), "{seq:?}");
                    }
                    PassEv::Game => {
                        if open {
                            return;
                        }
                        if !g.game(0, true) {
                            g.next(Cmd::Full);
                            bars.push(PnRgBarrier {
                                src_stage: STAGE_ALL,
                                dst_stage: STAGE_ALL,
                                ..PnRgBarrier::default()
                            });
                        }
                    }
                    PassEv::Begin(quiet) => {
                        if open {
                            return;
                        }
                        open = true;
                        bars.extend(g.next(Cmd::Begin { quiet }));
                        let need = if quiet {
                            PN_RG_STAGE_3D_ONLY
                        } else {
                            STAGE_ALL
                        };
                        assert!(covered(&bars, &ends, need), "{seq:?}");
                    }
                    PassEv::Work => {
                        if open {
                            return;
                        }
                        bars.extend(g.next(Cmd::Work));
                        assert!(covered(&bars, &ends, STAGE_ALL), "{seq:?}");
                    }
                    PassEv::Barrier => bars.extend(g.next(Cmd::OtherBarrier)),
                    // (never inside a pass: its scope would be the subpass)
                    PassEv::Full => {
                        if open {
                            return;
                        }
                        g.next(Cmd::Full);
                        bars.push(PnRgBarrier {
                            src_stage: STAGE_ALL,
                            dst_stage: STAGE_ALL,
                            ..PnRgBarrier::default()
                        });
                    }
                }
            }
            if !open {
                // the command buffer's end settles what is left (vka_gbar_settle)
                bars.extend(g.next(Cmd::Work));
                assert!(covered(&bars, &ends, STAGE_ALL), "{seq:?} at the end");
            }
            *narrow += g.stats.pass_narrow;
        }
        let mut narrow = 0;
        go(&mut Vec::new(), len, &mut narrow);
        narrow
    }

    #[test]
    fn every_short_sequence_of_passes_orders_each_pass_before_its_readers() {
        assert!(check_pass_ends(6) > 0);
    }

    #[test]
    fn the_replays_entry_points_leave_a_pass_end_pending_and_record_it() {
        let mut g = PnRgGbar::default();
        unsafe { pn_rg_gbar_reset(&mut g) };
        unsafe { pn_rg_gbar_cmd(&mut g, PN_RG_GBAR_C_FULL, std::ptr::null_mut()) };
        let mut e = end_of(true);
        let b3 = crate::abi::PN_RG_RULE_B3_END_NARROW as i32;
        // without the rule, or without scoped barriers: recorded now
        assert!(unsafe { pn_rg_gbar_pass_end(&mut g, &mut e, 0, true) });
        assert!(unsafe { pn_rg_gbar_pass_end(&mut g, &mut e, b3, false) });
        assert!(!unsafe { pn_rg_gbar_pass_end(&mut g, &mut e, b3, true) });
        let k = unsafe { pn_rg_gbar_cmd(&mut g, PN_RG_GBAR_C_BEGIN_QUIET, std::ptr::null_mut()) };
        assert_eq!(k, PN_RG_GBAR_B_PASS_END);
        assert_eq!(g.out.dst_stage, PN_RG_STAGE_3D_ONLY);
        assert_eq!(g.owed_end.src_stage, end_of(true).src_stage);
        // a non-full barrier (inside the pass) records nothing
        let k = unsafe { pn_rg_gbar_cmd(&mut g, PN_RG_GBAR_C_BARRIER, std::ptr::null_mut()) };
        assert_eq!(k, PN_RG_GBAR_B_NONE);
        let mut line = [0 as std::ffi::c_char; 512];
        let mut prev = PnRgGbarStats::default();
        unsafe { pn_rg_gbar_stats_line(&g, &mut prev, 1.0, line.as_mut_ptr(), line.len()) };
        let s = unsafe { std::ffi::CStr::from_ptr(line.as_ptr()) }
            .to_str()
            .unwrap();
        assert!(
            s.ends_with("recorded for the pixel stages 1.0 (DM_VK_RG_RULES B3)"),
            "{s}"
        );
        assert_eq!(prev, g.stats);
        unsafe { pn_rg_gbar_stats_line(&g, &mut prev, 1.0, line.as_mut_ptr(), line.len()) };
        assert_eq!(line[0], 0);
    }

    #[test]
    fn the_statistics_line_reads_as_before_without_the_rule() {
        let o = PnRgGbarStats::default();
        let c = PnRgGbarStats {
            full: 3,
            narrow: 6,
            settled: 3,
            ..o
        };
        assert_eq!(
            stats_line(&c, &o, 3.0),
            "game barriers outside a draw pass per frame: 1.0 full, 2.0 compute-to-compute, 0.0 merged; barriers before other work after them 1.0 pending, 0.0 owed, 0.0 for indirect reads (DM_VK_BAR_NARROW)"
        );
    }

    #[test]
    fn clear_only_preserves_pending_pass_end_and_narrows_quiet_draw() {
        let mut g = fresh();
        assert_eq!(g.next(Cmd::Begin { quiet: false }), None);
        assert_eq!(g.pass_end(end_of(true), true), None);
        let before = g;
        assert_eq!(g.next(Cmd::ClearOnly), None);
        assert_eq!(g.since, before.since);
        assert_eq!(g.end, before.end);
        assert_eq!(g.owed_end, before.owed_end);
        assert_eq!(g.stats.clear_only, 1);
        assert_eq!(g.stats.pass_full, 0);
        // The quiet draw pass after clear-only still receives the narrowed 3D-only pass-end barrier.
        let b = g
            .next(Cmd::Begin { quiet: true })
            .expect("pending pass-end delivered at quiet begin");
        assert_eq!(b.dst_stage, PN_RG_STAGE_3D_ONLY);
        assert_eq!(b.src_stage, end_of(true).src_stage);
        assert_eq!(g.stats.pass_narrow, 1);
        assert_eq!(g.owed_end.src_stage, end_of(true).src_stage);
    }

    #[test]
    fn multiple_clear_only_passes_keep_game_barriers_pending_until_real_work() {
        let mut g = fresh();
        assert_eq!(g.cmd(Cmd::Dispatch), Barrier::None);
        assert!(g.game(NVN_ORDER_INDIRECT_DATA, true));
        for k in 0..4 {
            assert_eq!(g.cmd(Cmd::ClearOnly), Barrier::None);
            assert_eq!(g.stats.clear_only, k + 1);
            assert_eq!(g.since, Since::Compute);
            assert!(g.pending);
            assert_eq!(g.bits, NVN_ORDER_INDIRECT_DATA);
        }
        assert_eq!(g.cmd(Cmd::Dispatch), NARROW_IND);
        assert_eq!(g.stats.narrow, 1);
        assert_eq!(g.stats.full, 0);
        assert!(g.owed && g.owed_indirect);
        // Clear-only passes also preserve owed state until real work settles it once.
        assert_eq!(g.next(Cmd::ClearOnly), None);
        assert_eq!(g.next(Cmd::ClearOnly), None);
        assert!(g.owed && g.owed_indirect);
        assert_eq!(g.cmd(Cmd::Work), Barrier::Settle);
        assert_eq!(g.stats.owed, 1);
        assert_eq!(g.cmd(Cmd::Work), Barrier::None);
    }

    #[test]
    fn clear_only_leaves_all_since_states_and_owed_pass_end_intact() {
        // Since::Nothing
        let mut g = fresh();
        assert_eq!(g.since, Since::Nothing);
        assert_eq!(g.next(Cmd::ClearOnly), None);
        assert_eq!(g.since, Since::Nothing);
        assert!(g.game(0, true));
        assert_eq!(g.stats.merged, 1);

        // Since::Other
        let mut g = fresh();
        g.cmd(Cmd::Work);
        assert_eq!(g.since, Since::Other);
        assert_eq!(g.next(Cmd::ClearOnly), None);
        assert_eq!(g.since, Since::Other);
        assert!(!g.game(0, true));
        assert_eq!(g.stats.full, 1);

        // Owed pass-end sources survive clear-only passes and are settled on the next non-quiet work.
        let mut g = fresh();
        g.pass_end(end_of(true), true);
        assert_eq!(
            g.next(Cmd::Begin { quiet: true }).map(|b| b.dst_stage),
            Some(PN_RG_STAGE_3D_ONLY)
        );
        assert_eq!(g.owed_end.src_stage, end_of(true).src_stage);
        assert_eq!(g.next(Cmd::ClearOnly), None);
        assert_eq!(g.owed_end.src_stage, end_of(true).src_stage);
        let settled = g.next(Cmd::Work).expect("owed end settled on real work");
        assert_eq!(settled.dst_stage, STAGE_ALL);
        assert_eq!(settled.src_stage, end_of(true).src_stage);
        assert_eq!(g.owed_end.src_stage, 0);
    }

    #[test]
    fn clear_only_c_abi_matches_and_reports_stats() {
        let mut g = PnRgGbar::default();
        let mut ind = true;
        unsafe { pn_rg_gbar_reset(&mut g) };
        unsafe { pn_rg_gbar_cmd(&mut g, PN_RG_GBAR_C_FULL, std::ptr::null_mut()) };
        unsafe { pn_rg_gbar_cmd(&mut g, PN_RG_GBAR_C_DISPATCH, std::ptr::null_mut()) };
        assert!(unsafe { pn_rg_gbar_game(&mut g, 0, true) });
        let b = unsafe { pn_rg_gbar_cmd(&mut g, PN_RG_GBAR_C_CLEAR_ONLY, &mut ind) };
        assert_eq!((b, ind), (PN_RG_GBAR_B_NONE, false));
        assert_eq!(g.stats.clear_only, 1);
        assert!(g.pending);
        assert_eq!(g.since, 1);
        let mut e = end_of(false);
        let b3 = crate::abi::PN_RG_RULE_B3_END_NARROW as i32;
        assert!(!unsafe { pn_rg_gbar_pass_end(&mut g, &mut e, b3, true) });
        let b = unsafe { pn_rg_gbar_cmd(&mut g, PN_RG_GBAR_C_CLEAR_ONLY, std::ptr::null_mut()) };
        assert_eq!(b, PN_RG_GBAR_B_NONE);
        assert!(g.end_pending);
        assert_eq!(g.stats.clear_only, 2);
        let mut prev = PnRgGbarStats::default();
        let mut line = [0 as std::ffi::c_char; 512];
        unsafe { pn_rg_gbar_stats_line(&g, &mut prev, 2.0, line.as_mut_ptr(), line.len()) };
        let s = unsafe { std::ffi::CStr::from_ptr(line.as_ptr()) }
            .to_str()
            .unwrap();
        assert!(s.ends_with("; clear-only transparent 1.0"), "{s}");
    }

    fn tgt(serial: u64, lo: u64, hi: u64) -> PnRgGbarTarget {
        PnRgGbarTarget {
            serial,
            addr_lo: lo,
            addr_hi: hi,
        }
    }

    #[test]
    fn can_clear_only_disjoint_target_preserves_end_and_unions() {
        let mut g = fresh();
        let t1 = tgt(1, 0x1000, 0x2000);
        let t2 = tgt(2, 0x2000, 0x3000); // adjacent non-overlapping boundary
        assert!(!g.can_clear_only(t2), "no pending B3 end yet");
        assert_eq!(
            g.pass_end_with_targets(end_of(false), true, Some(&[t1])),
            None
        );
        assert!(g.can_clear_only(t2));
        assert_eq!(g.next(Cmd::ClearOnly), None);
        assert_eq!(g.stats.clear_only, 1);
        assert!(g.end.is_some());
        // Chained clear-only pass ends with a depth barrier: unions into pending end and tracks t2.
        assert_eq!(
            g.pass_end_with_targets(end_of(true), true, Some(&[t2])),
            None
        );
        assert_eq!(g.pending_targets_n, 2);
        assert!(!g.can_clear_only(t1));
        assert!(!g.can_clear_only(t2));
        // Quiet draw receives the unioned (color + depth) barrier narrowed to 3D-only.
        let b = g.next(Cmd::Begin { quiet: true }).unwrap();
        assert_eq!(b.dst_stage, PN_RG_STAGE_3D_ONLY);
        assert_eq!(b.src_stage, end_of(true).src_stage);
        assert_eq!(g.pending_targets_n, 0);
        assert!(!g.pending_targets_overflow);
    }

    #[test]
    fn can_clear_only_rejects_overlapping_serial_or_guest_range() {
        let mut g = fresh();
        let t1 = tgt(10, 0x4000, 0x8000);
        assert_eq!(
            g.pass_end_with_targets(end_of(false), true, Some(&[t1])),
            None
        );
        // Same serial even with disjoint guest range.
        assert!(!g.can_clear_only(tgt(10, 0x9000, 0xa000)));
        // Different serial with overlapping guest range (partial low, partial high, contained, containing).
        assert!(!g.can_clear_only(tgt(11, 0x3000, 0x4001)));
        assert!(!g.can_clear_only(tgt(12, 0x7fff, 0x9000)));
        assert!(!g.can_clear_only(tgt(13, 0x5000, 0x6000)));
        assert!(!g.can_clear_only(tgt(14, 0x1000, 0x9000)));
        // Strictly adjacent below and above are disjoint.
        assert!(g.can_clear_only(tgt(15, 0x3000, 0x4000)));
        assert!(g.can_clear_only(tgt(16, 0x8000, 0x9000)));
    }

    #[test]
    fn can_clear_only_rejects_unranged_zero_serial_and_legacy_pass_end() {
        let mut g = fresh();
        let valid = tgt(1, 0x1000, 0x2000);
        assert_eq!(
            g.pass_end_with_targets(end_of(false), true, Some(&[valid])),
            None
        );
        assert!(!g.can_clear_only(tgt(0, 0x3000, 0x4000)));
        assert!(!g.can_clear_only(tgt(2, 0x3000, 0x3000)));
        assert!(!g.can_clear_only(tgt(2, 0x4000, 0x3000)));
        assert!(!g.can_clear_only(tgt(2, 0, 0)));

        // Legacy pass_end (None targets) marks overflow conservatively.
        let mut g = fresh();
        assert_eq!(g.pass_end(end_of(false), true), None);
        assert!(g.pending_targets_overflow);
        assert!(!g.can_clear_only(valid));

        // Invalid pending target in list marks overflow conservatively.
        let mut g = fresh();
        assert_eq!(
            g.pass_end_with_targets(end_of(false), true, Some(&[tgt(3, 0, 0)])),
            None
        );
        assert!(g.pending_targets_overflow);
        assert!(!g.can_clear_only(valid));

        // Empty attachment list (rasterizer discard) does not overflow.
        let mut g = fresh();
        assert_eq!(
            g.pass_end_with_targets(end_of(false), true, Some(&[])),
            None
        );
        assert!(!g.pending_targets_overflow);
        assert!(g.can_clear_only(valid));
    }

    #[test]
    fn can_clear_only_rejects_pending_or_owed_compute_and_owed_end() {
        let t1 = tgt(1, 0x1000, 0x2000);
        let t2 = tgt(2, 0x3000, 0x4000);

        // Pending compute barrier.
        let mut g = fresh();
        g.cmd(Cmd::Dispatch);
        assert!(g.game(0, true));
        assert_eq!(
            g.pass_end_with_targets(end_of(false), true, Some(&[t1])),
            None
        );
        assert!(g.pending);
        assert!(!g.can_clear_only(t2));

        // Owed compute barrier.
        let mut g = fresh();
        g.cmd(Cmd::Dispatch);
        assert!(g.game(0, true));
        assert_eq!(g.cmd(Cmd::Dispatch), NARROW);
        assert!(g.owed);
        assert_eq!(
            g.pass_end_with_targets(end_of(false), true, Some(&[t1])),
            None
        );
        assert!(!g.can_clear_only(t2));

        // Non-empty owed_end (both alone and alongside a pending end).
        let mut g = fresh();
        assert_eq!(
            g.pass_end_with_targets(end_of(true), true, Some(&[t1])),
            None
        );
        assert!(g.next(Cmd::Begin { quiet: true }).is_some());
        assert_ne!(g.owed_end.src_stage, 0);
        assert!(!g.can_clear_only(t2));
        g.end = Some(end_of(false));
        assert!(!g.can_clear_only(t2));
    }

    #[test]
    fn can_clear_only_handles_overflow_and_deduplication() {
        let mut g = fresh();
        let mut list = [PnRgGbarTarget::default(); PN_RG_GBAR_MAX_TARGETS];
        for (i, slot) in list.iter_mut().enumerate() {
            let base = (i as u64 + 1) * 0x1000;
            *slot = tgt(i as u64 + 1, base, base + 0x1000);
        }
        assert_eq!(
            g.pass_end_with_targets(end_of(false), true, Some(&list)),
            None
        );
        assert_eq!(g.pending_targets_n as usize, PN_RG_GBAR_MAX_TARGETS);
        assert!(!g.pending_targets_overflow);
        let extra = tgt(99, 0x90000, 0x91000);
        assert!(g.can_clear_only(extra));
        // Duplicate of an existing target does not overflow.
        assert_eq!(
            g.pass_end_with_targets(end_of(false), true, Some(&[list[0]])),
            None
        );
        assert!(!g.pending_targets_overflow);
        assert!(g.can_clear_only(extra));
        // 17th distinct target sets overflow.
        assert_eq!(
            g.pass_end_with_targets(end_of(false), true, Some(&[extra])),
            None
        );
        assert!(g.pending_targets_overflow);
        assert!(!g.can_clear_only(tgt(100, 0xa0000, 0xa1000)));
        // Returning Some(...) on non-deferred pass_end clears pending targets and overflow.
        assert!(
            g.pass_end_with_targets(end_with(false, true), true, Some(&[extra]))
                .is_some()
        );
        assert_eq!(g.pending_targets_n, 0);
        assert!(!g.pending_targets_overflow);
    }

    #[test]
    fn chained_disjoint_clear_only_passes_track_all_targets_and_narrow_quiet_draw() {
        let mut g = fresh();
        let t1 = tgt(1, 0x1000, 0x2000);
        let t2 = tgt(2, 0x2000, 0x3000);
        let t3 = tgt(3, 0x3000, 0x4000);

        // Pass 1 writes T1 (color).
        assert_eq!(
            g.pass_end_with_targets(end_of(false), true, Some(&[t1])),
            None
        );
        // Clear T2 (disjoint from T1): transparent, then unions T2 (depth) into pending end.
        assert!(g.can_clear_only(t2));
        assert_eq!(g.next(Cmd::ClearOnly), None);
        assert_eq!(
            g.pass_end_with_targets(end_of(true), true, Some(&[t2])),
            None
        );
        // Clear T3 (disjoint from T1 and T2): transparent, then unions T3 into pending end.
        assert!(g.can_clear_only(t3));
        assert_eq!(g.next(Cmd::ClearOnly), None);
        assert_eq!(
            g.pass_end_with_targets(end_of(false), true, Some(&[t3])),
            None
        );
        // Clearing T2 again must fail disjointness!
        assert!(!g.can_clear_only(t2));
        assert!(!g.can_clear_only(t1));
        assert!(!g.can_clear_only(t3));
        assert_eq!(g.stats.clear_only, 2);

        // Quiet draw narrows the combined (color + depth) pass-end barrier.
        let b = g.next(Cmd::Begin { quiet: true }).unwrap();
        assert_eq!(b.dst_stage, PN_RG_STAGE_3D_ONLY);
        assert_eq!(b.src_stage, end_of(true).src_stage);
        assert_eq!(b.src_access, end_of(true).src_access);
        assert_eq!(g.stats.pass_narrow, 1);
        assert_eq!(g.stats.pass_full, 0);
    }

    #[test]
    fn pass_end_targets_and_can_clear_only_c_abi_roundtrip_and_null_safety() {
        let mut g = PnRgGbar::default();
        let mut e = end_of(false);
        let t1 = tgt(1, 0x1000, 0x2000);
        let t2 = tgt(2, 0x2000, 0x3000);
        let b3_co =
            (crate::abi::PN_RG_RULE_B3_END_NARROW | crate::abi::PN_RG_RULE_B3_CLEAR_ONLY) as i32;
        let def_co =
            (crate::abi::PN_RG_RULES_DEFAULT | crate::abi::PN_RG_RULE_B3_CLEAR_ONLY) as i32;
        assert_eq!(def_co, 0x76f80);
        assert_eq!(def_co, 487296);

        // Default -1 excludes PN_RG_RULE_B3_CLEAR_ONLY.
        assert!(!crate::abi::pn_rg_rule_on(
            -1,
            crate::abi::PN_RG_RULE_B3_CLEAR_ONLY
        ));

        // Null safety checks.
        assert!(!unsafe {
            pn_rg_gbar_pass_end_targets(&mut g, std::ptr::null_mut(), b3_co, true, &t1, 1)
        });
        assert!(unsafe {
            pn_rg_gbar_pass_end_targets(std::ptr::null_mut(), &mut e, b3_co, true, &t1, 1)
        });
        assert!(!unsafe { pn_rg_gbar_can_clear_only(std::ptr::null(), &t2, b3_co) });
        assert!(!unsafe { pn_rg_gbar_can_clear_only(&g, std::ptr::null(), b3_co) });

        // Under default -1, pass_end_targets sets conservative overflow and can_clear_only is false.
        unsafe { pn_rg_gbar_reset(&mut g) };
        unsafe { pn_rg_gbar_cmd(&mut g, PN_RG_GBAR_C_FULL, std::ptr::null_mut()) };
        assert!(!unsafe { pn_rg_gbar_pass_end_targets(&mut g, &mut e, -1, true, &t1, 1) });
        assert_eq!(g.pending_targets_n, 0);
        assert!(g.pending_targets_overflow);
        assert!(!unsafe { pn_rg_gbar_can_clear_only(&g, &t2, -1) });
        assert!(!unsafe { pn_rg_gbar_can_clear_only(&g, &t2, def_co) });

        // Roundtrip with tracked target when PN_RG_RULE_B3_CLEAR_ONLY is enabled.
        unsafe { pn_rg_gbar_cmd(&mut g, PN_RG_GBAR_C_WORK, std::ptr::null_mut()) };
        assert!(!unsafe { pn_rg_gbar_pass_end_targets(&mut g, &mut e, def_co, true, &t1, 1) });
        assert_eq!(g.pending_targets_n, 1);
        assert!(!g.pending_targets_overflow);
        assert!(!unsafe { pn_rg_gbar_can_clear_only(&g, &t1, def_co) });
        assert!(!unsafe { pn_rg_gbar_can_clear_only(&g, &t2, -1) });
        assert!(unsafe { pn_rg_gbar_can_clear_only(&g, &t2, def_co) });

        // Null targets pointer sets overflow conservatively.
        assert!(!unsafe {
            pn_rg_gbar_pass_end_targets(&mut g, &mut e, b3_co, true, std::ptr::null(), 1)
        });
        assert!(g.pending_targets_overflow);
        assert!(!unsafe { pn_rg_gbar_can_clear_only(&g, &t2, b3_co) });

        // Non-null targets pointer with ntargets == 0 does not set overflow.
        unsafe { pn_rg_gbar_cmd(&mut g, PN_RG_GBAR_C_WORK, std::ptr::null_mut()) };
        assert_eq!(g.pending_targets_n, 0);
        assert!(!g.pending_targets_overflow);
        assert!(!unsafe { pn_rg_gbar_pass_end_targets(&mut g, &mut e, b3_co, true, &t1, 0) });
        assert_eq!(g.pending_targets_n, 0);
        assert!(!g.pending_targets_overflow);
        assert!(unsafe { pn_rg_gbar_can_clear_only(&g, &t2, b3_co) });

        // Defensive clamp when pending_targets_n > PN_RG_GBAR_MAX_TARGETS.
        g.pending_targets_n = (PN_RG_GBAR_MAX_TARGETS as u8) + 5;
        let conv = GameBarriers::from(&g);
        assert_eq!(conv.pending_targets_n as usize, PN_RG_GBAR_MAX_TARGETS);
        assert!(conv.pending_targets_overflow);
        assert!(!unsafe { pn_rg_gbar_can_clear_only(&g, &t2, b3_co) });

        // Oversized ntargets with non-null pointer safely overflows without creating an invalid slice.
        unsafe { pn_rg_gbar_cmd(&mut g, PN_RG_GBAR_C_WORK, std::ptr::null_mut()) };
        assert!(!unsafe {
            pn_rg_gbar_pass_end_targets(&mut g, &mut e, b3_co, true, &t1, usize::MAX)
        });
        assert!(g.pending_targets_overflow);
        assert!(!unsafe { pn_rg_gbar_can_clear_only(&g, &t2, b3_co) });
    }

    #[test]
    fn clear_end_c_abi_respects_b3_clear_only_gate_and_unions() {
        let mut g = PnRgGbar::default();
        let t1 = tgt(1, 0x1000, 0x2000);
        let t2 = tgt(2, 0x2000, 0x3000);
        let t3 = tgt(3, 0x3000, 0x4000);
        let b3_only = crate::abi::PN_RG_RULE_B3_END_NARROW as i32;
        let co_only = crate::abi::PN_RG_RULE_B3_CLEAR_ONLY as i32;
        let b3_co =
            (crate::abi::PN_RG_RULE_B3_END_NARROW | crate::abi::PN_RG_RULE_B3_CLEAR_ONLY) as i32;

        // Null safety checks.
        let mut e = end_of(false);
        assert!(!unsafe { pn_rg_gbar_clear_end(&mut g, std::ptr::null_mut(), b3_co, true, &t2) });
        assert!(unsafe { pn_rg_gbar_clear_end(std::ptr::null_mut(), &mut e, b3_co, true, &t2) });

        // Under default -1, B3-only, CO-only, or scoped=false, clear_end emits immediately (returns true).
        unsafe { pn_rg_gbar_reset(&mut g) };
        unsafe { pn_rg_gbar_cmd(&mut g, PN_RG_GBAR_C_FULL, std::ptr::null_mut()) };
        for (rules, scoped) in [(-1, true), (b3_only, true), (co_only, true), (b3_co, false)] {
            let mut ce = end_of(true);
            assert!(unsafe { pn_rg_gbar_clear_end(&mut g, &mut ce, rules, scoped, &t2) });
            assert!(!g.end_pending);
            assert_eq!(g.pending_targets_n, 0);
        }

        // With B3 + B3_CLEAR_ONLY + scoped, clear_end defers, unions into pending end, and tracks target.
        let mut pe = end_of(false);
        assert!(!unsafe { pn_rg_gbar_pass_end_targets(&mut g, &mut pe, b3_co, true, &t1, 1) });
        assert!(unsafe { pn_rg_gbar_can_clear_only(&g, &t2, b3_co) });
        assert_eq!(
            unsafe { pn_rg_gbar_cmd(&mut g, PN_RG_GBAR_C_CLEAR_ONLY, std::ptr::null_mut()) },
            PN_RG_GBAR_B_NONE
        );
        let mut ce = end_of(true);
        assert!(!unsafe { pn_rg_gbar_clear_end(&mut g, &mut ce, b3_co, true, &t2) });
        assert!(g.end_pending);
        assert_eq!(g.end.src_stage, end_of(true).src_stage);
        assert_eq!(g.pending_targets_n, 2);
        assert!(!g.pending_targets_overflow);
        assert!(!unsafe { pn_rg_gbar_can_clear_only(&g, &t1, b3_co) });
        assert!(!unsafe { pn_rg_gbar_can_clear_only(&g, &t2, b3_co) });
        assert!(unsafe { pn_rg_gbar_can_clear_only(&g, &t3, b3_co) });

        // Null target with defer=true conservatively marks overflow.
        let mut ce2 = end_of(false);
        assert!(!unsafe { pn_rg_gbar_clear_end(&mut g, &mut ce2, b3_co, true, std::ptr::null()) });
        assert!(g.pending_targets_overflow);
        assert!(!unsafe { pn_rg_gbar_can_clear_only(&g, &t3, b3_co) });

        // Live toggle off (-1) mid-chain flushes the unioned barrier immediately.
        let mut ce3 = end_of(false);
        assert!(unsafe { pn_rg_gbar_clear_end(&mut g, &mut ce3, -1, true, &t3) });
        assert!(!g.end_pending);
        assert_eq!(ce3.src_stage, end_of(true).src_stage);
    }
}
