// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Submission planner, shadow mode: plans the pass
// skeleton that the op stream shows, the way the C replay decides it today. It runs beside the
// replay and is compared against what the replay did; it changes no output.
//
// The planner reads already resolved ops (`PlanOp`). The adapter from the command IR (crates/rt-ir)
// and the resolver fill them in. Decisions the stream cannot show stay with the replay, which
// reports them as pass end causes (`PN_RG_END_*` 16 and up): bindless read hazards, inline uniform
// hazards through bound UBOs and SSBOs, raw global memory or an indirect draw's index span (those
// through vertex, index and indirect ranges the planner sees, `EndCause::UbHazard`), depth feedback, first-use image preparation, image-only colour stores, render-area crop,
// res-scale, BC alias, mesh emulation, conditional-render skips, waits that park the submission,
// and inline updates whose address cannot be resolved.

use crate::abi::{
    PN_RG_END_AREA, PN_RG_END_BARRIER, PN_RG_END_CLEAR, PN_RG_END_COLOR_STORE, PN_RG_END_DEBUG,
    PN_RG_END_DEPTH, PN_RG_END_DUP_SLOT, PN_RG_END_SPLIT_BETWEEN, PN_RG_END_SPLIT_IN_PASS,
    PN_RG_END_SUBMISSION, PN_RG_END_TARGETS, PN_RG_END_TF, PN_RG_END_TITLE_QUIRK, PN_RG_END_UB,
    PN_RG_END_UB_HAZARD, PN_RG_END_WORK, PnSubmitPolicy,
};

/// Today's in-code default of `DM_VK_CHUNK` and `DM_VK_CHUNK_PASS`.
pub(crate) const DEFAULT_CHUNK_DRAWS: u32 = 150;

/// The draws part `part` of a submission (0: its first) holds before it ends at the next pass
/// boundary. Every part holds `chunk` (`DM_VK_CHUNK`, 0: one part), or with `first`
/// (`DM_VK_CHUNK_FIRST`, 0: off) the first part holds `first` and each later one twice the one
/// before, up to `chunk`: the GPU starts on the submission's first passes while the replay still
/// records the rest, instead of after `chunk` draws. From 24 to 150 (24, 48, 96, then 150 each) a
/// submission has one or two parts more, each submit ~0.03 ms on the Thor's Turnip. The plan
/// splits as the replay does up to its first gate (`vka_rp_gate`), which it does not see.
pub fn part_draws(chunk: u32, first: u32, part: u32) -> u32 {
    if first == 0 || first >= chunk {
        return chunk;
    }
    (u64::from(first) << part.min(32)).min(u64::from(chunk)) as u32
}
/// The replay's queue of clears waiting for a pass (`NPC`).
pub(crate) const PENDING_CLEAR_CAP: usize = 16;
const _: () = assert!(PENDING_CLEAR_CAP <= 16); // `PlannedPass::clear_fold` has a bit per queued clear
/// Targets of at least this many pixels are never split inside a pass.
pub(crate) const NO_INPASS_SPLIT_PIXELS: u64 = 16 << 20;
/// `vka_rp_ub_defer` refuses larger inline updates; the replay then ends the pass.
pub(crate) const UB_DEFER_MAX: u32 = 65536;
/// Load ops per pass: colour 0..8, depth 8, stencil 9.
pub(crate) const LOAD_SLOTS: usize = 10;
pub(crate) const SLOT_DEPTH: usize = 8;
pub(crate) const SLOT_STENCIL: usize = 9;
/// `PlannedPass::slot_map`: the colour slot is not attached (rule C1).
pub(crate) const SLOT_DETACHED: u8 = 0xff;
/// `PlanOp::Draw::colors` when the written colour slots are not known: every slot.
pub(crate) const COLORS_UNKNOWN: u8 = 0xff;

/// Buffer slots a draw reads (`BufRead::slot`): 16 vertex streams, then a UBO and an SSBO slot
/// per NVN stage and index (8 stages of 16), kept from draw to draw; then ranges of the draw
/// itself, which a draw sets anew.
pub(crate) const READ_VBUF: u16 = 0;
pub(crate) const READ_UBO: u16 = 16;
pub(crate) const READ_SSBO: u16 = READ_UBO + 8 * 16;
/// A direct indexed draw's index bytes (the replay's `ub_hazard` reads them from the start).
pub(crate) const READ_INDEX: u16 = READ_SSBO + 8 * 16;
/// The arguments of an indirect draw (of all records of a GPU multi-draw).
pub(crate) const READ_INDIRECT: u16 = READ_INDEX + 1;
/// The count of a GPU multi-draw.
pub(crate) const READ_COUNT: u16 = READ_INDIRECT + 1;
/// An indirect indexed draw's index buffer from its start on (the GPU picks the span). Only for
/// hoisting; the replay's own test depends on its memory map.
pub(crate) const READ_INDEX_GPU: u16 = READ_COUNT + 1;
/// The arguments of an indirect draw the replay reads on the CPU (quads, line loops): only for
/// hoisting, its `ub_hazard` sees no indirect address then.
pub(crate) const READ_ARGS_CPU: u16 = READ_INDEX_GPU + 1;
pub(crate) const READ_SLOTS: usize = READ_ARGS_CPU as usize + 1;
/// Ends the replay takes at a draw after its `ub_hazard` test (vka_draw.c `vka_draw`, `rp_begin`).
const FLUSH_AFTER_HAZARD: [u32; 7] = [
    PN_RG_END_UB_HAZARD,
    PN_RG_END_DEPTH,
    PN_RG_END_DEBUG,
    PN_RG_END_AREA,
    PN_RG_END_COLOR_STORE,
    PN_RG_END_TITLE_QUIRK,
    PN_RG_END_TARGETS,
];
/// Disjoint ranges a pass keeps per kind before it takes them as unknown.
const RANGES_CAP: usize = 256;

/// Guest memory `lo..hi`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ByteRange {
    pub lo: u64,
    pub hi: u64,
}

impl ByteRange {
    pub fn at(addr: u64, size: u64) -> Self {
        Self {
            lo: addr,
            hi: addr.saturating_add(size),
        }
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.hi <= self.lo
    }
    /// The replay's `vka_ub_overlaps` for one entry.
    fn overlaps(&self, o: &ByteRange) -> bool {
        self.lo < o.hi && o.lo < self.hi
    }
}

/// Ranges kept merged (overlapping or touching ones join, as the replay coalesces its deferred
/// updates); past `RANGES_CAP` disjoint ones `full` says they are no longer known.
#[derive(Clone, Debug, Default)]
struct Ranges {
    r: Vec<ByteRange>,
    full: bool,
}

impl Ranges {
    fn add(&mut self, x: ByteRange) {
        if self.full || x.is_empty() {
            return;
        }
        let mut x = x;
        loop {
            let n = self.r.len();
            self.r.retain(|y| {
                let touch = y.lo <= x.hi && x.lo <= y.hi;
                if touch {
                    x = ByteRange {
                        lo: x.lo.min(y.lo),
                        hi: x.hi.max(y.hi),
                    };
                }
                !touch
            });
            if self.r.len() == n {
                break;
            }
        }
        if self.r.len() >= RANGES_CAP {
            self.r.clear();
            self.full = true;
        } else {
            self.r.push(x);
        }
    }
    fn overlaps(&self, x: &ByteRange) -> bool {
        self.r.iter().any(|y| y.overlaps(x))
    }
    fn is_empty(&self) -> bool {
        self.r.is_empty() && !self.full
    }
}

/// One buffer binding a draw reads: what changed since the submission's draw before (all bound
/// ranges at its first draw), and the draw's own ranges. An empty range unbinds the slot.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct BufRead {
    pub slot: u16,
    pub range: ByteRange,
}

/// A draw's reads: `n` entries of the submission's `BufRead` table from `first`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct DrawReads {
    pub first: u32,
    pub n: u16,
    /// The vertex streams whose bindings are the replay's (none for a mesh draw, whose vertex
    /// inputs the replay does not test, and none bound unseen since a malformed walk).
    pub vbuf_known: u16,
    /// Every binding is known (for hoisting).
    pub complete: bool,
}

/// One attachment as the resolver identifies it.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct AttId {
    pub serial: u64,
    /// Hash of everything the replay compares for a view (`rt_same`): format, levels, layers and
    /// whether each of them was set. Equal views hash equal.
    pub view: u64,
    /// The attachment's extent at the view's level (the replay's `level_size`: base size shifted
    /// by the level, at least 1).
    pub width: u32,
    pub height: u32,
    /// Layers the view covers (the replay's `rt_range`).
    pub layers: u32,
    /// Channels the view's colour format has (bit 0 red .. bit 3 alpha); a clear mask that misses
    /// one of them is drawn outside a pass. 0 for depth/stencil.
    pub channels: u32,
}

/// The render targets set by `OP_SET_RT`, resolved.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct RtSet {
    pub colors: [Option<AttId>; 8],
    /// The record's colour count; part of the identity (a trailing empty slot is not "fewer").
    pub n_colors: u8,
    pub depth: Option<AttId>,
    pub depth_aspect: bool,
    pub stencil_aspect: bool,
    /// The pass extent: the smallest attachment extent (with no attachment, the viewport).
    pub width: u32,
    pub height: u32,
    pub layers: u32,
}

impl RtSet {
    fn pixels(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }
    /// The replay's `whole`: offset 0 and exactly the pass extent.
    pub(crate) fn is_exactly(&self, w: u32, h: u32) -> bool {
        self.x == 0 && self.y == 0 && self.w == w && self.h == h
    }
    fn inside(&self, w: u32, h: u32) -> bool {
        self.x >= 0
            && self.y >= 0
            && i64::from(self.x) + i64::from(self.w) <= i64::from(w)
            && i64::from(self.y) + i64::from(self.h) <= i64::from(h)
    }
}

/// What a clear targets.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ClearTarget {
    /// Colour slot 0..8.
    Color(u8),
    /// One depth/stencil clear; depth and stencil fold into their own load ops.
    DepthStencil { depth: bool, stencil: bool },
}

/// What a discard targets.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DiscardTarget {
    Color(u8),
    DepthStencil,
    None,
}

/// One op, resolved for the planner.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum PlanOp {
    /// Index into the submission's target sets (`plan_skeleton`'s `targets`), so that an op stays
    /// small: a submission has thousands of ops but few distinct target sets. An index without a
    /// set means no render targets.
    SetRt(u32),
    /// `OP_CLEAR_COLOR` / `OP_CLEAR_DS` on the current targets. `masked`: a colour clear that does
    /// not write every channel, or a depth/stencil clear with a partial stencil mask; the replay
    /// draws those outside a pass.
    Clear {
        target: ClearTarget,
        rect: Rect,
        layers: u32,
        masked: bool,
    },
    /// A draw; `storage_writes`: its program writes memory through stores (resolver program facts);
    /// `colors`: the colour slots it may write (the write mask's that its pixel shader has an
    /// output location for, a superset), `COLORS_UNKNOWN` when not known.
    /// `overwrites`: colour slots the stream shows it covers entirely (rule L6 candidates: no
    /// blend reading the target, full write mask, scissor and viewport over the render area, depth
    /// and stencil tests off, no discard or sample mask, no alpha to coverage, no logic op, no read of
    /// the target as a texture or input attachment, primitives that do not overlap); 0 when not
    /// known.
    /// `reads`: the buffers it reads, for the inline update hazard and hoisting (task 1.8).
    Draw {
        storage_writes: bool,
        colors: u8,
        overwrites: u8,
        reads: DrawReads,
    },
    /// `OP_BARRIER`.
    Barrier,
    /// `OP_UPDATE_UB` with its address and byte count; deferred by the replay up to
    /// `UB_DEFER_MAX`.
    UpdateUb { dst: u64, len: u32 },
    /// Ops the replay's `vka_state_op` refuses, which end a pass: dispatch, DLSS, clear_tex,
    /// clear_buf, the B2B/B2T/T2B/T2T copies, draw_tex.
    Work,
    /// Ops that do not end a pass: binds, viewports, scissors, transform feedback state, copy
    /// stride, waits, counters, fence syncs, conditional render.
    State,
    /// A transform feedback End or Pause after a capture: what was captured is read next, so the
    /// replay ends the pass (`vka_tf_state`).
    TfEnd,
    /// `OP_DISCARD` (rule L1, not applied in shadow mode). Recorded since 0.M2, which must keep
    /// the replay's output unchanged; the replay's `vka_state_op` has to take it as a state op
    /// (an op it does not know would end the pass). The planner assumes that.
    Discard(DiscardTarget),
    /// `OP_TILED_CACHE` (merge hint, not applied in shadow mode); same assumption as `Discard`.
    TiledCache,
}

/// How a planned pass loads an attachment aspect.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Load {
    Load,
    /// A queued whole-attachment clear folded into the begin.
    Clear,
}

/// How a planned pass stores an attachment aspect.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Store {
    Store,
    /// A discard (`OP_DISCARD`) proved the attachment contents are dead after this pass (rule L1).
    DontCare,
}

/// Why a planned pass ends; `code()` gives the `PN_RG_END_*` value the replay reports.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EndCause {
    /// A draw with other targets, or `OP_SET_RT` with pass keeping off.
    Targets,
    /// A game barrier that could not be kept (the pass has storage writes, or keeping is off).
    Barrier,
    /// A work op.
    Work,
    /// A clear the pass could not take, or a clear for other targets.
    Clear,
    /// An inline update too large to defer.
    Ub,
    /// Transform feedback captured since Begin is read next.
    Tf,
    /// A part split before a draw that opens a new pass.
    SplitBetween,
    /// A part split inside the pass.
    SplitInPass,
    /// The end of the submission.
    Submission,
    /// Rule C1: another slot of a duplicate colour group is written.
    DupSlot,
    /// A draw reads a vertex, index or indirect range an inline update deferred in the pass wrote
    /// (the replay's `ub_hazard`, as far as the stream shows it).
    UbHazard,
}

impl EndCause {
    pub fn code(self) -> u32 {
        match self {
            EndCause::Targets => PN_RG_END_TARGETS,
            EndCause::Barrier => PN_RG_END_BARRIER,
            EndCause::Work => PN_RG_END_WORK,
            EndCause::Clear => PN_RG_END_CLEAR,
            EndCause::Ub => PN_RG_END_UB,
            EndCause::Tf => PN_RG_END_TF,
            EndCause::SplitBetween => PN_RG_END_SPLIT_BETWEEN,
            EndCause::SplitInPass => PN_RG_END_SPLIT_IN_PASS,
            EndCause::Submission => PN_RG_END_SUBMISSION,
            EndCause::DupSlot => PN_RG_END_DUP_SLOT,
            EndCause::UbHazard => PN_RG_END_UB_HAZARD,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlannedPass {
    pub first_op: u32,
    pub last_op: u32,
    pub targets: RtSet,
    pub load: [Load; LOAD_SLOTS],
    pub store: [Store; LOAD_SLOTS],
    /// Clears inside the pass (`vkCmdClearAttachments`), queued or in-pass.
    pub late_clears: u32,
    pub draws: u32,
    pub end: EndCause,
    /// Colour slot i is attached as `slot_map[i]` (itself) or `SLOT_DETACHED` (rule C1: another
    /// slot of its duplicate group is the one written).
    pub slot_map: [u8; 8],
    /// Rule L6: colour slots loaded (not cleared) that the pass's first draw covers entirely.
    pub overwrite: u8,
    /// The barrier at the pass's end (the replay's `rp_end`): from colour output always, from
    /// depth/stencil tests when the pass has a depth or stencil attachment, from every graphics
    /// stage's shader writes when a draw of it stored; to every later command.
    pub end_barrier: EndBarrier,
    /// The clears queued for the pass when it begins (the replay's `PC`, in order) and those
    /// folded into its load ops (bit k: queued clear k). The others run late in the pass when
    /// inside its area, else outside before it.
    pub clears_queued: u8,
    pub clear_fold: u16,
}

/// The sources of a pass's end barrier beyond colour output.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct EndBarrier {
    pub depth: bool,
    pub shader_writes: bool,
}

/// Rule L6 (`SkeletonPlan::l6_at`): one draw that the stream shows may overwrite whole colour
/// slots, keyed by `(pass_sig, draw_sig)` for the occlusion-query proof (`overwrite::L6State`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct L6Mark {
    pub op: u32,
    pub mask: u8,
    pub pass_sig: u64,
    pub draw_sig: u64,
    pub expected: u64,
}

/// A draw or clear and the last draw it stands for (`lower::DsMark::last`), and what holds for all.
pub type Run<T> = (u32, u32, T);

/// What holds at op `at`: a draw or a clear, or a state record between the draws of a run.
fn run_at<T: Copy>(marks: &[Run<T>], at: u32) -> Option<T> {
    let i = marks.partition_point(|m| m.0 <= at).checked_sub(1)?;
    (at <= marks[i].1).then_some(marks[i].2)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkeletonPlan {
    pub passes: Vec<PlannedPass>,
    /// Op indices of the draws before which a new command buffer part begins.
    pub splits: Vec<u32>,
    /// Clears executed outside any pass, queued ones flushed included (a masked depth/stencil
    /// clear with both aspects counts as two: the stencil draw and the depth clear).
    pub clears_outside: u32,
    /// Rule C1: writes through two slots of one duplicate group, per group and draw or clear (the
    /// group then stays attached, as today).
    pub dup_conflicts: u32,
    /// Inline updates deferred inside a pass.
    pub ub_in_pass: u32,
    /// Task 1.8: op indices of the inline updates in a pass that can run before the pass begins
    /// instead (no earlier draw of the pass reads their range, no earlier update of the pass that
    /// stays deferred writes it). Applied with `SkeletonConfig::hoist_updates`.
    /// shortcut: a draw's reads are its vertex, index and indirect ranges and every bound UBO and
    /// SSBO; raw global memory and buffer textures read through pools are not seen, so hoisting
    /// stays a candidate until the program facts (ABI 1.3) say a program reads neither.
    pub hoists: Vec<u32>,
    /// `UbHazard` ends that hoisting would have avoided (every update the draw meets is hoistable).
    pub ub_hazards_hoistable: u32,
    /// `OP_TILED_CACHE` records (task 1.9: where a tiler may split).
    pub tiled_cache: u32,
    /// Rule B3 (`quiet_at`): op indices of the draws whose shaders before the pixel shader read
    /// images or memory or write memory (true), and of the ops that end any pass (false), in
    /// order.
    pub quiet_breaks: Vec<(u32, bool)>,
    /// Rule L7 (`ds_uses_at`): per draw and clear, in op order, the depth and stencil uses
    /// (`DS_*`) of it and the later ones on its depth target up to the next work op.
    pub ds_marks: Vec<Run<u8>>,
    /// Rule B3 with `PN_RG_RULE_B3_TARGETS` (`quiet_on_targets`): per draw and clear, in op
    /// order, whether it or a later one on its targets is loud up to the next work op.
    pub quiet_marks: Vec<Run<bool>>,
    /// Rule L8 (`l8_dc_at`): per draw/clear with at least one provably dead attachment store,
    /// `(op, color_dc_mask, ds_dc_mask)` in ascending op order.
    pub l8_marks: Vec<(u32, u32, u32)>,
    /// Rule L6 (`l6_at`): per overwrite candidate draw in ascending op order.
    pub l6_marks: Vec<L6Mark>,
}

/// Rule L7: what draws and clears do to the depth and stencil attachment (`SkeletonPlan::ds_marks`).
pub(crate) const DS_DEPTH_READ: u8 = 1 << 0;
pub(crate) const DS_DEPTH_WRITE: u8 = 1 << 1;
pub(crate) const DS_STENCIL_READ: u8 = 1 << 2;
pub(crate) const DS_STENCIL_WRITE: u8 = 1 << 3;
pub(crate) const DS_ALL: u8 = 0xf;

impl SkeletonPlan {
    /// Rule L7: what the draws and clears on the depth target of op `at` (a draw or a clear) do
    /// to it from `at` up to the next work op or transform feedback end, where every pass ends:
    /// a pass begun at `at` does no more, whichever way the replay's passes split or join that
    /// stretch. `None` for any other op but a state record between the draws of a run.
    pub fn ds_uses_at(&self, at: u32) -> Option<u8> {
        run_at(&self.ds_marks, at)
    }

    /// Rule L8: dead color and depth/stencil attachment masks `(color_dc_mask, ds_dc_mask)` for a
    /// pass begun at op `at`, if at least one attachment is provably overwritten or discarded
    /// before any read or ambiguity hazard in the same submission.
    pub fn l8_dc_at(&self, at: u32) -> Option<(u32, u32)> {
        let i = self
            .l8_marks
            .binary_search_by_key(&at, |&(x, _, _)| x)
            .ok()?;
        let (_, c, ds) = self.l8_marks[i];
        Some((c, ds))
    }

    /// Rule L6: the overwrite candidate mark for a pass begun at op `at`, if any.
    pub fn l6_at(&self, at: u32) -> Option<L6Mark> {
        let i = self.l6_marks.binary_search_by_key(&at, |m| m.op).ok()?;
        Some(self.l6_marks[i])
    }

    /// Rule B3: from op `at` on, until the next op that ends any pass (work, a transform
    /// feedback end) or the submission's end, no draw reads anything before its pixel shader
    /// that a pass before it may have written, nor writes memory there: a pass begun at `at` may
    /// then overlap the passes before it up to its pixel shaders, whichever way the replay's
    /// passes split that stretch.
    pub fn quiet_at(&self, at: u32) -> bool {
        let i = self.quiet_breaks.partition_point(|&(x, _)| x < at);
        self.quiet_breaks.get(i).is_none_or(|&(_, loud)| !loud)
    }

    /// Rule B3 with `PN_RG_RULE_B3_TARGETS`: as `quiet_at`, from the draws on the targets of op
    /// `at` (a draw or a clear) only; false for any other op but a state record between the draws
    /// of a run.
    pub fn quiet_on_targets(&self, at: u32) -> bool {
        run_at(&self.quiet_marks, at) == Some(false)
    }
}

/// Switches the skeleton depends on, with today's defaults.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SkeletonConfig {
    /// `DM_VK_CHUNK`; 0 turns the between-pass split off.
    pub chunk_draws: u32,
    /// `DM_VK_CHUNK_FIRST`: the first part's draws, growing to `chunk_draws` ([`part_draws`]);
    /// 0 = every part `chunk_draws`.
    pub chunk_first_draws: u32,
    /// `DM_VK_CHUNK_PASS`; 0 = never inside a pass (Mali stock, PanVK, PowerVR by HAL default).
    pub chunk_pass_draws: u32,
    /// `DM_VK_PASS_KEEP`.
    pub pass_keep: bool,
    /// `DM_VK_BAR_KEEP`.
    pub bar_keep: bool,
    /// `DM_VK_PASS_CLEARS`.
    pub pass_clears: bool,
    /// Parts per submission (`NCHUNK`).
    pub max_parts: u32,
    /// Rule C1: of colour slots naming the same subresource, only the written one stays attached.
    pub dup_slots: bool,
    /// Rule L6: mark the colour slots the pass's first draw covers entirely (candidates for
    /// DONT_CARE, proved by the replay's occlusion query, `overwrite::OverwriteProofs`).
    pub overwrite_candidates: bool,
    /// Rule L2: a queued clear that covers the render area (a clear scissored to exactly it
    /// included) becomes the load op even when its attachment is larger than the pass, and a
    /// partial clear before it holds back only the clears of its own slots and their duplicates.
    /// A clear folds only when no later clear of its slots runs outside the pass or late: a folded
    /// clear runs at the begin, after the clears that go outside the pass and before the late ones. (The replay folds only clears of
    /// a pass-sized attachment, and none after a partial one.)
    pub absorb_clears: bool,
    /// `PN_RG_RULE_CLEAR_KEEP`: a barrier with no pass open leaves queued clears waiting for
    /// theirs.
    pub clear_keep: bool,
    /// Task 1.8: hoisted inline updates (`SkeletonPlan::hoists`) run before their pass, so a draw
    /// that reads them no longer ends it.
    pub hoist_updates: bool,
}

impl Default for SkeletonConfig {
    fn default() -> Self {
        Self {
            chunk_draws: DEFAULT_CHUNK_DRAWS,
            chunk_first_draws: 0,
            chunk_pass_draws: DEFAULT_CHUNK_DRAWS,
            pass_keep: true,
            bar_keep: true,
            pass_clears: true,
            max_parts: 32,
            dup_slots: false,
            absorb_clears: false,
            clear_keep: false,
            overwrite_candidates: false,
            hoist_updates: false,
        }
    }
}

impl SkeletonConfig {
    /// The defaults for a backend's split policy (HAL): no split inside a pass on tilers that
    /// must not split one.
    pub fn for_policy(policy: &PnSubmitPolicy) -> Self {
        let chunk = if policy.min_draws_per_part == 0 {
            DEFAULT_CHUNK_DRAWS
        } else {
            policy.min_draws_per_part
        };
        Self {
            chunk_draws: chunk,
            chunk_pass_draws: if policy.split_inside_pass { chunk } else { 0 },
            max_parts: if policy.max_parts == 0 {
                32
            } else {
                u32::from(policy.max_parts)
            },
            ..Self::default()
        }
    }
}

#[derive(Copy, Clone, Debug)]
struct Pending {
    target: ClearTarget,
    rect: Rect,
    layers: u32,
}

struct Open {
    first_op: u32,
    targets: RtSet,
    load: [Load; LOAD_SLOTS],
    discarded: [bool; LOAD_SLOTS],
    late_clears: u32,
    draws: u32,
    storage_writes: bool,
    /// Rule C1: each colour slot's group (the lowest slot naming the same subresource) and the
    /// slot of each group written so far.
    group: [u8; 8],
    written: [Option<u8>; 8],
    /// A draw wrote two slots of the group: all of them stay attached, as today.
    conflict: [bool; 8],
    /// Rule L6 candidates of the pass (set at its first draw).
    overwrite: u8,
    clears_queued: u8,
    clear_fold: u16,
    /// Inline updates deferred in the pass that stay deferred, and those hoisted; `full`: too many
    /// to follow (no prediction, no hoisting).
    kept: Ranges,
    hoisted: Ranges,
    /// Every range a draw of the pass read so far (for hoisting); `full` also when a draw's
    /// bindings were not all known.
    read: Ranges,
}

/// Colour slot i's duplicate group: the lowest attached slot whose attachment names the same
/// subresource.
/// shortcut: equal `AttId`s (serial and the whole view) stand for the same subresource, which
/// catches a view bound twice (BotW) but not two views of one mip and layer that differ in format
/// or layer range; needs the view's base mip and layer in `AttId`.
fn dup_groups(rt: &RtSet) -> [u8; 8] {
    let n = usize::from(rt.n_colors).min(8);
    std::array::from_fn(|i| {
        (0..i)
            .find(|&j| i < n && rt.colors[i].is_some() && rt.colors[j] == rt.colors[i])
            .unwrap_or(i) as u8
    })
}

struct Planner<'t> {
    cfg: SkeletonConfig,
    targets: &'t [RtSet],
    reads: &'t [BufRead],
    /// The buffer ranges bound now, by `BufRead::slot`.
    bound: Vec<ByteRange>,
    plan: SkeletonPlan,
    current: RtSet,
    open: Option<Open>,
    queued: Vec<Pending>,
    queued_for: Option<RtSet>,
    draws_in_part: u32,
    part_limit: u32,
    last_op: u32,
    last_pass_discardable: bool,
}

/// The clear's own attachment, or `None` when the targets do not have it.
fn attachment(rt: &RtSet, t: ClearTarget) -> Option<AttId> {
    match t {
        ClearTarget::Color(i) if usize::from(i) < usize::from(rt.n_colors) => {
            rt.colors.get(usize::from(i)).copied().flatten()
        }
        ClearTarget::Color(_) => None,
        ClearTarget::DepthStencil { .. } => rt.depth,
    }
}

/// The aspects a depth/stencil clear really touches on these targets.
fn effective(rt: &RtSet, t: ClearTarget) -> Option<ClearTarget> {
    match t {
        ClearTarget::Color(_) => Some(t),
        ClearTarget::DepthStencil { depth, stencil } => {
            let depth = depth && rt.depth_aspect;
            let stencil = stencil && rt.stencil_aspect;
            (depth || stencil).then_some(ClearTarget::DepthStencil { depth, stencil })
        }
    }
}

impl Planner<'_> {
    fn end(&mut self, cause: EndCause) {
        if let Some(o) = self.open.take() {
            let mut slot_map: [u8; 8] = std::array::from_fn(|i| i as u8);
            if self.cfg.dup_slots {
                for (i, s) in slot_map.iter_mut().enumerate() {
                    let g = usize::from(o.group[i]);
                    let members = o.group.iter().filter(|&&x| usize::from(x) == g).count();
                    if members > 1 && !o.conflict[g] && o.written[g].unwrap_or(g as u8) != i as u8 {
                        *s = SLOT_DETACHED;
                    }
                }
            }
            let mut store = [Store::Store; LOAD_SLOTS];
            for (dst, &disc) in store.iter_mut().zip(o.discarded.iter()) {
                if disc {
                    *dst = Store::DontCare;
                }
            }
            self.plan.passes.push(PlannedPass {
                first_op: o.first_op,
                last_op: self.last_op,
                targets: o.targets,
                load: o.load,
                store,
                late_clears: o.late_clears,
                draws: o.draws,
                end: cause,
                slot_map,
                overwrite: o.overwrite,
                end_barrier: EndBarrier {
                    depth: o.targets.depth.is_some(),
                    shader_writes: o.storage_writes,
                },
                clears_queued: o.clears_queued,
                clear_fold: o.clear_fold,
            });
            self.last_pass_discardable = true;
        }
    }

    /// `vka_rp_end`: ends an open pass and flushes queued clears outside, pass or not.
    fn end_and_flush(&mut self, cause: EndCause) {
        self.end(cause);
        self.flush_queue_outside();
    }

    fn flush_queue_outside(&mut self) {
        self.plan.clears_outside += self.queued.len() as u32;
        self.queued.clear();
        self.queued_for = None;
    }

    /// `rp_begin`: fold queued clears into the begin.
    fn begin(&mut self, op: u32, targets: RtSet) {
        let mut load = [Load::Load; LOAD_SLOTS];
        let mut late = 0u32;
        let mut late_slots = 0u16; // load slots a late clear has touched
        let mut wrote = 0u8; // colour slots the clears in the pass write
        let mut fold = 0u16;
        let mut n_queued = 0u8;
        let l2 = self.cfg.absorb_clears;
        if self.queued_for == Some(targets) {
            let queued = std::mem::take(&mut self.queued);
            n_queued = queued.len() as u8;
            // the load slots each clear writes; a colour slot takes its duplicates along (C1)
            let groups = dup_groups(&targets);
            let slots_of = |t: ClearTarget| -> u16 {
                match t {
                    ClearTarget::Color(i) => (0..8)
                        .filter(|&j| groups[j] == groups[usize::from(i)])
                        .fold(0, |m, j| m | 1 << j),
                    ClearTarget::DepthStencil { depth, stencil } => {
                        u16::from(depth) << SLOT_DEPTH | u16::from(stencil) << SLOT_STENCIL
                    }
                }
            };
            // the slots the clears after each one write: with L2 only the last clear of its
            // slots may fold, since a folded clear runs at the begin, after every clear that goes
            // outside the pass and before every late one
            let whole_of = |c: &Pending| {
                let own = attachment(&targets, c.target);
                let own_full =
                    own.is_some_and(|a| a.width == targets.width && a.height == targets.height);
                own.is_some()
                    && c.layers == targets.layers
                    && (own_full || l2)
                    && c.rect.is_exactly(targets.width, targets.height)
            };
            debug_assert!(queued.len() <= PENDING_CLEAR_CAP);
            let mut after = [0u16; PENDING_CLEAR_CAP + 1];
            for k in (1..queued.len().min(after.len())).rev() {
                let s = slots_of(queued[k].target);
                // a later whole clear of a slot bound once folds too and sets the value at the
                // begin: it does not hold an earlier one back
                let aliased =
                    matches!(queued[k].target, ClearTarget::Color(_)) && s.count_ones() > 1;
                let holds = !whole_of(&queued[k]) || aliased;
                after[k - 1] = after[k] | if holds { s } else { 0 };
            }
            for (k, c) in queued.into_iter().enumerate() {
                let own = attachment(&targets, c.target);
                let att = own.is_some() && c.layers == targets.layers;
                let whole = whole_of(&c);
                let inarea = att && c.rect.inside(targets.width, targets.height);
                let slots = slots_of(c.target);
                // after a late clear the replay folds nothing more
                let held = if l2 {
                    (late_slots | after[k]) & slots != 0
                } else {
                    late_slots != 0
                };
                if let (true, ClearTarget::Color(i)) = (inarea, c.target) {
                    wrote |= 1 << i;
                }
                if whole && !held {
                    fold |= 1 << k;
                    match c.target {
                        ClearTarget::Color(i) => load[usize::from(i)] = Load::Clear,
                        ClearTarget::DepthStencil { depth, stencil } => {
                            if depth {
                                load[SLOT_DEPTH] = Load::Clear;
                            }
                            if stencil {
                                load[SLOT_STENCIL] = Load::Clear;
                            }
                        }
                    }
                } else if inarea {
                    late += 1;
                    late_slots |= slots;
                } else {
                    self.plan.clears_outside += 1;
                }
            }
            self.queued_for = None;
        } else if !self.queued.is_empty() {
            self.flush_queue_outside();
        }
        self.open = Some(Open {
            first_op: op,
            targets,
            load,
            discarded: [false; LOAD_SLOTS],
            late_clears: late,
            draws: 0,
            storage_writes: false,
            group: dup_groups(&targets),
            written: [None; 8],
            conflict: [false; 8],
            overwrite: 0,
            clears_queued: n_queued,
            clear_fold: fold,
            kept: Ranges::default(),
            hoisted: Ranges::default(),
            read: Ranges::default(),
        });
        if let Some(o) = self.open.as_mut() {
            for &r in &self.bound {
                o.read.add(r);
            }
        }
        if self.cfg.dup_slots {
            // a clear folded into the begin, or done in the pass, writes its slot
            self.dup_note(wrote, true);
        }
        self.last_pass_discardable = false;
    }

    fn split(&mut self, op: u32) {
        if self.can_split() {
            self.plan.splits.push(op);
            self.draws_in_part = 0;
            self.part_limit = part_draws(
                self.cfg.chunk_draws,
                self.cfg.chunk_first_draws,
                self.plan.splits.len() as u32,
            );
        }
    }

    fn can_split(&self) -> bool {
        (self.plan.splits.len() as u32) < self.cfg.max_parts
    }

    fn draw(
        &mut self,
        op: u32,
        storage_writes: bool,
        colors: u8,
        overwrites: u8,
        reads: DrawReads,
    ) {
        let targets = self.current;
        let first = reads.first as usize;
        let own = self
            .reads
            .get(first..first + usize::from(reads.n))
            .unwrap_or(&[]);
        self.bound[usize::from(READ_INDEX)..].fill(ByteRange::default());
        for r in own {
            if let Some(b) = self.bound.get_mut(usize::from(r.slot)) {
                *b = r.range;
            }
        }
        // chunk_check before the draw; `draws_in_part` counts earlier draws only.
        let open_same = self.open.as_ref().is_some_and(|o| o.targets == targets);
        let queued_same = !self.queued.is_empty() && self.queued_for == Some(targets);
        if self.cfg.chunk_draws > 0
            && self.can_split()
            && self.draws_in_part >= self.part_limit
            && !open_same
            && !queued_same
        {
            self.end_and_flush(EndCause::SplitBetween);
            self.split(op);
        } else if self.cfg.chunk_pass_draws > 0
            && self.can_split()
            && self.draws_in_part >= self.cfg.chunk_pass_draws
            && open_same
            && targets.pixels() < NO_INPASS_SPLIT_PIXELS
        {
            self.end_and_flush(EndCause::SplitInPass);
            self.split(op);
        }
        if !self.open.as_ref().is_some_and(|o| o.targets == targets) {
            self.end(EndCause::Targets);
            self.begin(op, targets);
        }
        if self.cfg.dup_slots {
            if self.dup_slot_changes(colors) {
                self.end(EndCause::DupSlot);
                self.begin(op, targets);
            }
            self.dup_note(colors, false);
        }
        if self.ub_hazard(reads.vbuf_known) {
            self.end(EndCause::UbHazard);
            self.begin(op, targets);
        }
        if let Some(o) = self.open.as_mut() {
            if o.draws > 0 {
                for r in own {
                    o.read.add(r.range);
                }
            }
            o.read.full |= !reads.complete;
            if self.cfg.overwrite_candidates && o.draws == 0 && o.late_clears == 0 {
                // a cleared slot needs no load anyway; a late clear before the draw is kept
                let attached = usize::from(o.targets.n_colors).min(8);
                let loaded = (0..attached)
                    .filter(|&i| o.targets.colors[i].is_some() && o.load[i] == Load::Load)
                    .fold(0u8, |m, i| m | 1 << i);
                // a slot bound twice: every slot of its image must be covered
                let whole_groups = (0..8)
                    .filter(|&i| {
                        (0..8).all(|j| o.group[j] != o.group[i] || overwrites >> j & 1 != 0)
                    })
                    .fold(0u8, |m, i| m | 1 << i);
                o.overwrite = overwrites & loaded & whole_groups;
            }
            o.draws += 1;
            o.storage_writes |= storage_writes;
            o.discarded = [false; LOAD_SLOTS];
        }
        self.last_pass_discardable = false;
        self.draws_in_part = self.draws_in_part.saturating_add(1);
    }

    /// The replay's `ub_hazard` as far as the stream shows it: a vertex buffer, the index bytes of
    /// a direct draw, the indirect arguments or the multi-draw count overlap an inline update
    /// deferred in the open pass. With `hoist_updates` hoisted updates are no longer there.
    /// Bound UBOs and SSBOs, raw global memory and an indirect draw's index span stay the
    /// replay's (`PN_RG_END_UB_HAZARD` as a runtime end).
    fn ub_hazard(&mut self, vbuf_known: u16) -> bool {
        let Some(o) = self.open.as_ref() else {
            return false;
        };
        if o.kept.full || o.hoisted.full || (o.kept.is_empty() && o.hoisted.is_empty()) {
            return false;
        }
        let vbufs = (0..16u16)
            .filter(|s| vbuf_known >> s & 1 != 0)
            .map(|s| READ_VBUF + s);
        let read = vbufs
            .chain([READ_INDEX, READ_INDIRECT, READ_COUNT])
            .map(|s| self.bound[usize::from(s)]);
        let (mut kept, mut hoisted) = (false, false);
        for r in read.filter(|r| !r.is_empty()) {
            kept |= o.kept.overlaps(&r);
            hoisted |= o.hoisted.overlaps(&r);
        }
        if self.cfg.hoist_updates {
            return kept;
        }
        self.plan.ub_hazards_hoistable += u32::from(hoisted && !kept);
        kept || hoisted
    }

    /// The replay ended a pass here (an end the plan may not see): it flushed its deferred updates.
    fn flush_updates(&mut self) {
        if let Some(o) = self.open.as_mut() {
            o.kept = Ranges::default();
            o.hoisted = Ranges::default();
        }
    }

    /// An inline update the replay defers in the open pass; hoistable when no draw of the pass
    /// read its range yet and no update of the pass that stays deferred overlaps it.
    fn update_in_pass(&mut self, op: u32, range: ByteRange) {
        let Some(o) = self.open.as_mut() else {
            return;
        };
        let hoist =
            !o.read.full && !o.kept.full && !o.read.overlaps(&range) && !o.kept.overlaps(&range);
        if hoist {
            o.hoisted.add(range);
        } else {
            o.kept.add(range);
        }
        self.plan.ub_in_pass += 1;
        if hoist {
            self.plan.hoists.push(op);
        }
    }

    /// Rule C1: the duplicate groups (members as a slot mask, by group) of the open pass.
    fn dup_members(o: &Open) -> [u8; 8] {
        let mut m = [0u8; 8];
        for (i, &g) in o.group.iter().enumerate() {
            m[usize::from(g)] |= 1 << i;
        }
        m
    }

    /// Rule C1: whether writing `colors` changes the written slot of a duplicate group of the open
    /// pass, which needs a new pass. Records nothing.
    fn dup_slot_changes(&self, colors: u8) -> bool {
        let Some(o) = self.open.as_ref() else {
            return false;
        };
        Self::dup_members(o)
            .iter()
            .enumerate()
            .any(|(g, &members)| {
                let w = colors & members;
                members.count_ones() > 1
                    && w.count_ones() == 1
                    && o.written[g].is_some_and(|s| s != w.trailing_zeros() as u8)
            })
    }

    /// Rule C1: notes the slot each duplicate group is written through. Writing two slots of a
    /// group, or (`changes_conflict`, for clears, which do not split) another slot than before,
    /// keeps the whole group attached, as today, and is counted.
    fn dup_note(&mut self, colors: u8, changes_conflict: bool) {
        let Some(o) = self.open.as_mut() else {
            return;
        };
        for (g, members) in Self::dup_members(o).into_iter().enumerate() {
            let w = colors & members;
            if members.count_ones() < 2 || w == 0 {
                continue;
            }
            let slot = w.trailing_zeros() as u8;
            let other = o.written[g].is_some_and(|s| s != slot);
            if w.count_ones() > 1 || (other && changes_conflict) {
                o.conflict[g] = true;
                self.plan.dup_conflicts += 1;
            } else if !other {
                o.written[g] = Some(slot);
            }
        }
    }

    /// `clear_color` / `clear_ds`.
    fn clear(&mut self, target: ClearTarget, rect: Rect, layers: u32, masked: bool) {
        let targets = self.current;
        // vka_rp_prep_clear runs first, even for a clear that is dropped afterwards: a pass over
        // other targets ends, queued clears for other targets go out.
        if self.open.as_ref().is_some_and(|o| o.targets != targets) {
            self.end(EndCause::Clear);
        }
        if !self.queued.is_empty() && self.queued_for != Some(targets) {
            self.flush_queue_outside();
        }
        let Some(target) = effective(&targets, target) else {
            return;
        };
        if attachment(&targets, target).is_none() || rect.is_empty() {
            return;
        }
        if masked || !self.cfg.pass_clears {
            self.end_and_flush(EndCause::Clear);
            let depth_too = matches!(
                target,
                ClearTarget::DepthStencil {
                    depth: true,
                    stencil: true
                }
            );
            self.plan.clears_outside += if masked && depth_too { 2 } else { 1 };
            return;
        }
        match self.open.as_mut() {
            Some(o) => {
                if layers == o.targets.layers && rect.inside(o.targets.width, o.targets.height) {
                    o.late_clears += 1;
                    o.discarded = [false; LOAD_SLOTS]; // the clear's contents are stored
                    if let (true, ClearTarget::Color(i)) = (self.cfg.dup_slots, target) {
                        self.dup_note(1 << i, true);
                    }
                } else {
                    self.end(EndCause::Clear);
                    self.plan.clears_outside += 1;
                }
            }
            None => {
                if self.queued.len() >= PENDING_CLEAR_CAP {
                    self.flush_queue_outside();
                }
                self.queued.push(Pending {
                    target,
                    rect,
                    layers,
                });
                self.queued_for = Some(targets);
            }
        }
    }

    fn barrier(&mut self) {
        if self.cfg.clear_keep && self.open.is_none() && !self.queued.is_empty() {
            return;
        }
        let keep = self.cfg.bar_keep && self.open.as_ref().is_some_and(|o| !o.storage_writes);
        if !keep {
            self.end_and_flush(EndCause::Barrier);
        }
    }

    fn op(&mut self, i: u32, op: &PlanOp) {
        self.last_op = i;
        match *op {
            PlanOp::SetRt(t) => {
                let next = self.targets.get(t as usize).copied().unwrap_or_default();
                if next != self.current {
                    self.last_pass_discardable = false;
                }
                self.current = next;
                if !self.cfg.pass_keep {
                    self.end_and_flush(EndCause::Targets);
                }
            }
            PlanOp::Clear {
                target,
                rect,
                layers,
                masked,
            } => {
                self.clear(target, rect, layers, masked);
                self.last_pass_discardable = false;
            }
            PlanOp::Draw {
                storage_writes,
                colors,
                overwrites,
                reads,
            } => self.draw(i, storage_writes, colors, overwrites, reads),
            PlanOp::Barrier => {
                self.barrier();
                self.last_pass_discardable = false;
            }
            PlanOp::UpdateUb { dst, len } => {
                if len > UB_DEFER_MAX {
                    self.end_and_flush(EndCause::Ub);
                    self.last_pass_discardable = false;
                } else if len > 0 {
                    self.update_in_pass(i, ByteRange::at(dst, len.into()));
                }
            }
            PlanOp::Work => {
                self.end_and_flush(EndCause::Work);
                self.last_pass_discardable = false;
            }
            PlanOp::TfEnd => {
                self.end_and_flush(EndCause::Tf);
                self.last_pass_discardable = false;
            }
            PlanOp::Discard(target) => {
                if let Some(o) = self.open.as_mut() {
                    // with pass_keep a SET_RT leaves the pass over the old targets open: the
                    // discard names the new ones, so it must not drop the open pass's contents
                    match target {
                        _ if o.targets != self.current => {}
                        DiscardTarget::Color(slot) if usize::from(slot) < 8 => {
                            o.discarded[usize::from(slot)] = true;
                        }
                        DiscardTarget::DepthStencil => {
                            o.discarded[SLOT_DEPTH] = true;
                            o.discarded[SLOT_STENCIL] = true;
                        }
                        _ => {}
                    }
                } else if self.last_pass_discardable
                    && let Some(last) = self.plan.passes.last_mut()
                    && last.targets == self.current
                {
                    match target {
                        DiscardTarget::Color(slot) if usize::from(slot) < 8 => {
                            last.store[usize::from(slot)] = Store::DontCare;
                        }
                        DiscardTarget::DepthStencil => {
                            last.store[SLOT_DEPTH] = Store::DontCare;
                            last.store[SLOT_STENCIL] = Store::DontCare;
                        }
                        _ => {}
                    }
                }
            }
            PlanOp::TiledCache => self.plan.tiled_cache += 1,
            PlanOp::State => {}
        }
    }
}

/// Plans the pass skeleton of one submission the way the replay decides it today. `initial`: the
/// queue's targets when the submission begins (the replay keeps them across submissions).
pub fn plan_skeleton(
    ops: &[PlanOp],
    targets: &[RtSet],
    initial: Option<u32>,
    cfg: SkeletonConfig,
) -> SkeletonPlan {
    plan_with_reads(ops, targets, &[], initial, cfg)
}

/// `plan_skeleton` with the submission's buffer reads (`PlanOp::Draw::reads` index them).
pub fn plan_with_reads(
    ops: &[PlanOp],
    targets: &[RtSet],
    reads: &[BufRead],
    initial: Option<u32>,
    cfg: SkeletonConfig,
) -> SkeletonPlan {
    plan_flushed(ops, targets, reads, initial, &[], cfg)
}

/// `plan_with_reads` that knows where the replay ended passes (`(op, PN_RG_END_* cause)`, in
/// record order): each end flushed the replay's deferred updates, also where the plan's pass
/// goes on. At a draw the replay tests `ub_hazard` after splits, image preparation, barrier
/// hazards, res-scale, BC alias, mesh, query and gate ends and before the others
/// (`FLUSH_AFTER_HAZARD`); an end at an update it could not defer leaves that update out.
pub fn plan_flushed(
    ops: &[PlanOp],
    targets: &[RtSet],
    reads: &[BufRead],
    initial: Option<u32>,
    flushes: &[(u32, u32)],
    cfg: SkeletonConfig,
) -> SkeletonPlan {
    let count = u32::try_from(ops.len()).unwrap_or(u32::MAX);
    let ops = (0..count).zip(ops);
    plan_listed(ops, count, targets, reads, initial, flushes, cfg)
}

/// `plan_flushed` of a submission of `count` records whose `ops` name their records, in order: a
/// record left out is a `PlanOp::State`.
pub(crate) fn plan_listed<'o>(
    ops: impl Iterator<Item = (u32, &'o PlanOp)>,
    count: u32,
    targets: &[RtSet],
    reads: &[BufRead],
    initial: Option<u32>,
    flushes: &[(u32, u32)],
    cfg: SkeletonConfig,
) -> SkeletonPlan {
    let mut p = Planner {
        cfg,
        targets,
        reads,
        bound: vec![ByteRange::default(); READ_SLOTS],
        plan: SkeletonPlan::default(),
        current: initial
            .and_then(|i| targets.get(i as usize).copied())
            .unwrap_or_default(),
        open: None,
        queued: Vec::with_capacity(PENDING_CLEAR_CAP),
        queued_for: None,
        draws_in_part: 0,
        part_limit: part_draws(cfg.chunk_draws, cfg.chunk_first_draws, 0),
        last_op: 0,
        last_pass_discardable: false,
    };
    let mut f = 0;
    for (i, op) in ops {
        let mut after = false;
        let mut refused = false;
        while let Some(&(at, cause)) = flushes.get(f).filter(|e| e.0 <= i) {
            if at == i {
                match op {
                    PlanOp::Draw { .. } if !FLUSH_AFTER_HAZARD.contains(&cause) => {
                        p.flush_updates()
                    }
                    PlanOp::UpdateUb { .. } if cause == PN_RG_END_UB => {
                        p.flush_updates();
                        refused = true;
                    }
                    _ => after = true,
                }
            } else {
                p.flush_updates(); // at a record left out
            }
            f += 1;
        }
        if refused {
            p.last_op = i;
            continue;
        }
        p.op(i, op);
        if after {
            p.flush_updates();
        }
    }
    p.last_op = count.saturating_sub(1);
    p.end_and_flush(EndCause::Submission);
    p.plan
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A draw that reads no buffers.
    const NO_READS: DrawReads = DrawReads {
        first: 0,
        n: 0,
        vbuf_known: 0,
        complete: true,
    };

    const W: u32 = 1280;
    const H: u32 = 720;

    fn att(serial: u64, w: u32, h: u32) -> AttId {
        AttId {
            serial,
            view: 1,
            width: w,
            height: h,
            layers: 1,
            channels: 0xf,
        }
    }

    fn rt(serial: u64) -> RtSet {
        let mut r = RtSet {
            n_colors: 1,
            depth: Some(att(serial + 1000, W, H)),
            depth_aspect: true,
            stencil_aspect: true,
            width: W,
            height: H,
            layers: 1,
            ..Default::default()
        };
        r.colors[0] = Some(att(serial, W, H));
        r
    }

    fn set(i: u32) -> PlanOp {
        PlanOp::SetRt(i)
    }

    /// Target table: index n is `rt(n)` for 0..8; 9 is 4096x4096; 10 has a narrower depth
    /// attachment; 11 is `rt(1)` with a colour count of 2.
    fn table() -> Vec<RtSet> {
        let mut t: Vec<RtSet> = (0..9).map(rt).collect();
        let mut big = rt(9);
        big.width = 4096;
        big.height = 4096;
        big.colors[0] = Some(att(9, 4096, 4096));
        big.depth = Some(att(1009, 4096, 4096));
        t.push(big);
        let mut mixed = rt(10);
        mixed.depth = Some(att(1010, 1024, H));
        mixed.width = 1024;
        t.push(mixed);
        let mut two = rt(1);
        two.n_colors = 2;
        t.push(two);
        t
    }

    fn plan(ops: &[PlanOp], cfg: SkeletonConfig) -> SkeletonPlan {
        plan_skeleton(ops, &table(), None, cfg)
    }

    const DRAW: PlanOp = PlanOp::Draw {
        storage_writes: false,
        colors: COLORS_UNKNOWN,
        overwrites: 0,
        reads: NO_READS,
    };

    fn full() -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: W,
            h: H,
        }
    }

    fn part() -> Rect {
        Rect {
            x: 10,
            y: 10,
            w: 100,
            h: 100,
        }
    }

    fn clear_color(slot: u8, rect: Rect) -> PlanOp {
        PlanOp::Clear {
            target: ClearTarget::Color(slot),
            rect,
            layers: 1,
            masked: false,
        }
    }

    fn clear_ds(depth: bool, stencil: bool, rect: Rect, masked: bool) -> PlanOp {
        PlanOp::Clear {
            target: ClearTarget::DepthStencil { depth, stencil },
            rect,
            layers: 1,
            masked,
        }
    }

    fn turnip() -> SkeletonConfig {
        SkeletonConfig::default()
    }

    fn mali() -> SkeletonConfig {
        SkeletonConfig {
            chunk_pass_draws: 0,
            ..SkeletonConfig::default()
        }
    }

    #[test]
    fn a_whole_clear_before_the_first_draw_becomes_the_load_op() {
        let p = plan(&[set(1), clear_color(0, full()), DRAW, DRAW], turnip());
        assert_eq!(p.passes.len(), 1);
        assert_eq!(p.passes[0].load[0], Load::Clear);
        assert_eq!(p.passes[0].load[SLOT_DEPTH], Load::Load);
        assert_eq!(p.passes[0].draws, 2);
        assert_eq!(p.passes[0].end, EndCause::Submission);
        assert_eq!(p.passes[0].end.code(), PN_RG_END_SUBMISSION);
        assert_eq!(p.clears_outside, 0);
    }

    #[test]
    fn a_partial_clear_inside_the_area_is_late_and_later_whole_clears_follow_it() {
        let ops = [
            set(1),
            clear_color(0, part()),
            clear_ds(true, false, full(), false),
            DRAW,
        ];
        let p = plan(&ops, turnip());
        assert_eq!(
            p.passes[0].late_clears, 2,
            "after a late clear, a whole one is late too"
        );
        assert_eq!(p.passes[0].load, [Load::Load; LOAD_SLOTS]);
    }

    #[test]
    fn depth_and_stencil_fold_into_their_own_load_ops() {
        let p = plan(
            &[set(1), clear_ds(true, true, full(), false), DRAW],
            turnip(),
        );
        assert_eq!(p.passes[0].load[SLOT_DEPTH], Load::Clear);
        assert_eq!(p.passes[0].load[SLOT_STENCIL], Load::Clear);
        let ops = [
            set(1),
            clear_ds(true, false, full(), false),
            clear_ds(false, true, part(), false),
            DRAW,
        ];
        let p = plan(&ops, turnip());
        assert_eq!(p.passes[0].load[SLOT_DEPTH], Load::Clear);
        assert_eq!(p.passes[0].load[SLOT_STENCIL], Load::Load);
        assert_eq!(p.passes[0].late_clears, 1);
    }

    #[test]
    fn a_whole_clear_of_an_attachment_larger_than_the_pass_goes_outside() {
        let wide = clear_color(0, full());
        let p = plan(&[set(10), wide, DRAW], turnip());
        assert_eq!(p.passes[0].load[0], Load::Load);
        assert_eq!(p.clears_outside, 1);
    }

    #[test]
    fn same_targets_keep_the_pass_and_other_targets_end_it() {
        let ops = [set(1), DRAW, set(1), DRAW, set(2), DRAW, set(1), DRAW];
        let p = plan(&ops, turnip());
        let ends: Vec<_> = p.passes.iter().map(|x| (x.draws, x.end)).collect();
        assert_eq!(
            ends,
            vec![
                (2, EndCause::Targets),
                (1, EndCause::Targets),
                (1, EndCause::Submission)
            ]
        );
    }

    #[test]
    fn the_colour_count_is_part_of_the_target_identity() {
        let p = plan(&[set(1), DRAW, set(11), DRAW], turnip());
        assert_eq!(p.passes.len(), 2);
    }

    #[test]
    fn without_pass_keeping_every_set_rt_ends_the_pass() {
        let cfg = SkeletonConfig {
            pass_keep: false,
            ..turnip()
        };
        let p = plan(&[set(1), DRAW, set(1), DRAW], cfg);
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].end, EndCause::Targets);
    }

    #[test]
    fn a_barrier_is_kept_unless_the_pass_wrote_storage() {
        assert_eq!(
            plan(&[set(1), DRAW, PlanOp::Barrier, DRAW], turnip())
                .passes
                .len(),
            1
        );
        let store = PlanOp::Draw {
            storage_writes: true,
            colors: COLORS_UNKNOWN,
            overwrites: 0,
            reads: NO_READS,
        };
        let p = plan(&[set(1), store, PlanOp::Barrier, DRAW], turnip());
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].end, EndCause::Barrier);
        let off = SkeletonConfig {
            bar_keep: false,
            ..turnip()
        };
        assert_eq!(
            plan(&[set(1), DRAW, PlanOp::Barrier, DRAW], off)
                .passes
                .len(),
            2
        );
    }

    #[test]
    fn a_barrier_outside_a_pass_flushes_queued_clears() {
        let p = plan(
            &[set(1), clear_color(0, full()), PlanOp::Barrier, DRAW],
            turnip(),
        );
        assert_eq!(p.clears_outside, 1);
        assert_eq!(p.passes[0].load[0], Load::Load);
    }

    #[test]
    fn clear_keep_folds_clears_across_a_barrier_outside_a_pass() {
        let cfg = SkeletonConfig {
            clear_keep: true,
            ..turnip()
        };
        // BALL x PIT's scene: colour and depth cleared, a barrier, then the draws
        let clears = [
            set(1),
            clear_color(0, full()),
            clear_ds(true, true, full(), false),
            PlanOp::Barrier,
        ];
        let p = plan(&[&clears[..], &[DRAW]].concat(), cfg);
        assert_eq!((p.clears_outside, p.passes.len()), (0, 1));
        assert_eq!(p.passes[0].load[0], Load::Clear);
        assert_eq!(p.passes[0].load[SLOT_DEPTH], Load::Clear);
        assert_eq!(p.passes[0].load[SLOT_STENCIL], Load::Clear);
        // work after the barrier may read the image: the clears go out before it
        let p = plan(&[&clears[..], &[PlanOp::Work, DRAW]].concat(), cfg);
        assert_eq!(p.clears_outside, 2);
        assert_eq!(p.passes[0].load[0], Load::Load);
        // so does a draw on other targets, which may sample it
        let p = plan(&[&clears[..], &[set(2), DRAW]].concat(), cfg);
        assert_eq!(p.clears_outside, 2);
        // a pass that is open ends or stays as without the rule
        let ops = [set(1), DRAW, PlanOp::Barrier, DRAW];
        assert_eq!(plan(&ops, cfg).passes, plan(&ops, turnip()).passes);
    }

    #[test]
    fn work_ops_end_the_pass_and_state_ops_do_not() {
        let ops = [
            set(1),
            DRAW,
            PlanOp::State,
            PlanOp::UpdateUb {
                dst: 0x1000,
                len: 256,
            },
            PlanOp::UpdateUb {
                dst: 0x1000,
                len: 0,
            },
            PlanOp::TiledCache,
            PlanOp::Discard(DiscardTarget::None),
            DRAW,
            PlanOp::Work,
            DRAW,
        ];
        let p = plan(&ops, turnip());
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].end, EndCause::Work);
        assert_eq!(p.passes[0].draws, 2);
        assert_eq!(p.passes[1].load[0], Load::Load);
    }

    #[test]
    fn an_inline_update_too_large_to_defer_ends_the_pass() {
        let ops = [
            set(1),
            DRAW,
            PlanOp::UpdateUb {
                dst: 0x1000,
                len: UB_DEFER_MAX + 1,
            },
            DRAW,
        ];
        let p = plan(&ops, turnip());
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].end, EndCause::Ub);
        assert_eq!(p.passes[0].end.code(), PN_RG_END_UB);
    }

    #[test]
    fn masked_and_out_of_area_clears_go_outside_and_end_the_pass() {
        let masked = PlanOp::Clear {
            target: ClearTarget::Color(0),
            rect: full(),
            layers: 1,
            masked: true,
        };
        let p = plan(&[set(1), DRAW, masked, DRAW], turnip());
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].end, EndCause::Clear);
        assert_eq!(p.clears_outside, 1);
        let other_layers = PlanOp::Clear {
            target: ClearTarget::Color(0),
            rect: full(),
            layers: 6,
            masked: false,
        };
        let p = plan(&[set(1), DRAW, other_layers, DRAW], turnip());
        assert_eq!(p.passes[0].end, EndCause::Clear);
    }

    #[test]
    fn a_masked_stencil_clear_with_depth_is_two_clears_outside() {
        let p = plan(
            &[set(1), DRAW, clear_ds(true, true, full(), true), DRAW],
            turnip(),
        );
        assert_eq!(p.clears_outside, 2);
        let p = plan(
            &[set(1), DRAW, clear_ds(false, true, full(), true), DRAW],
            turnip(),
        );
        assert_eq!(p.clears_outside, 1);
    }

    #[test]
    fn a_dropped_clear_for_other_targets_still_ends_the_open_pass() {
        // Slot 3 is not bound on rt(2): the clear itself is dropped, but the prep step has
        // already ended the pass over rt(1).
        let ops = [set(1), DRAW, set(2), clear_color(3, full()), set(1), DRAW];
        let p = plan(&ops, turnip());
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].end, EndCause::Clear);
        assert_eq!(p.clears_outside, 0);
        let empty = Rect { w: 0, ..full() };
        let p = plan(&[set(1), clear_color(0, empty), DRAW], turnip());
        assert_eq!(p.passes[0].late_clears, 0);
        assert_eq!(p.passes[0].load[0], Load::Load);
    }

    #[test]
    fn the_pending_clear_queue_overflows_outside() {
        let mut ops = vec![set(1)];
        ops.extend(std::iter::repeat_n(
            clear_color(0, full()),
            PENDING_CLEAR_CAP + 1,
        ));
        ops.push(DRAW);
        let p = plan(&ops, turnip());
        assert_eq!(p.clears_outside, PENDING_CLEAR_CAP as u32);
        assert_eq!(p.passes[0].load[0], Load::Clear);
    }

    #[test]
    fn a_long_pass_splits_inside_on_turnip_but_not_on_mali() {
        let mut ops = vec![set(1), clear_color(0, full())];
        ops.extend(std::iter::repeat_n(DRAW, 200));
        let t = plan(&ops, turnip());
        assert_eq!(t.passes.len(), 2);
        assert_eq!(t.passes[0].draws, 150);
        assert_eq!(t.passes[0].end, EndCause::SplitInPass);
        assert_eq!(
            t.passes[1].load[0],
            Load::Load,
            "the clear is gone after the split"
        );
        assert_eq!(t.splits, vec![152]);
        let m = plan(&ops, mali());
        assert_eq!(m.passes.len(), 1);
        assert!(m.splits.is_empty());
    }

    #[test]
    fn the_between_pass_split_waits_for_a_draw_that_opens_a_new_pass() {
        let mut ops = vec![set(1)];
        ops.extend(std::iter::repeat_n(DRAW, 160));
        ops.push(set(2));
        ops.push(DRAW);
        let p = plan(&ops, mali());
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].end, EndCause::SplitBetween);
        assert_eq!(p.splits, vec![162]);
    }

    #[test]
    fn a_small_first_part_grows_to_the_chunk() {
        let sizes: Vec<u32> = (0..6).map(|i| part_draws(150, 24, i)).collect();
        assert_eq!(sizes, [24, 48, 96, 150, 150, 150]);
        assert_eq!(part_draws(150, 24, 40), 150);
        assert_eq!(part_draws(150, 0, 0), 150, "off");
        assert_eq!(part_draws(150, 150, 0), 150, "no smaller first part");
        assert_eq!(part_draws(0, 24, 0), 0, "one part stays one part");
        // eight passes of 30 draws: the first part ends after one pass, the next after two, ...
        let mut ops = Vec::new();
        for i in 0..8 {
            ops.push(set(1 + i % 2));
            ops.extend(std::iter::repeat_n(DRAW, 30));
        }
        assert_eq!(plan(&ops, mali()).splits, vec![156]);
        let ramp = SkeletonConfig {
            chunk_first_draws: 24,
            ..mali()
        };
        assert_eq!(plan(&ops, ramp).splits, vec![32, 94, 218]);
    }

    #[test]
    fn large_targets_never_split_inside_a_pass() {
        let mut ops = vec![set(9)];
        ops.extend(std::iter::repeat_n(DRAW, 400));
        assert!(plan(&ops, turnip()).splits.is_empty());
    }

    #[test]
    fn draws_without_targets_still_count_and_open_a_pass() {
        let mut ops = vec![set(99)];
        ops.extend(std::iter::repeat_n(DRAW, 151));
        let p = plan(&ops, turnip());
        assert_eq!(p.passes.len(), 2, "split inside the attachment-less pass");
        assert_eq!(p.passes[0].targets, RtSet::default());
    }

    #[test]
    fn parts_stop_at_the_cap() {
        let mut ops = vec![set(1)];
        ops.extend(std::iter::repeat_n(DRAW, 150 * 40));
        assert_eq!(plan(&ops, turnip()).splits.len(), 32);
    }

    #[test]
    fn the_queue_targets_carry_into_the_next_submission() {
        let p = plan_skeleton(&[DRAW], &table(), Some(1), turnip());
        assert_eq!(p.passes.len(), 1);
        assert_eq!(p.passes[0].targets, rt(1));
    }

    #[test]
    fn plan_ops_stay_small() {
        assert!(std::mem::size_of::<PlanOp>() <= 32);
    }

    #[test]
    fn config_follows_the_hal_policy() {
        let tiler = PnSubmitPolicy {
            split_inside_pass: false,
            ..Default::default()
        };
        assert_eq!(SkeletonConfig::for_policy(&tiler), mali());
        let turnip_policy = PnSubmitPolicy {
            split_inside_pass: true,
            ..Default::default()
        };
        assert_eq!(SkeletonConfig::for_policy(&turnip_policy), turnip());
    }

    #[test]
    fn l1_discard_sets_store_dont_care_unless_drawn_after() {
        // In-pass discard before pass end -> Store::DontCare.
        let p = plan(
            &[
                set(1),
                DRAW,
                PlanOp::Discard(DiscardTarget::Color(0)),
                PlanOp::Discard(DiscardTarget::DepthStencil),
            ],
            turnip(),
        );
        assert_eq!(p.passes[0].store[0], Store::DontCare);
        assert_eq!(p.passes[0].store[SLOT_DEPTH], Store::DontCare);
        assert_eq!(p.passes[0].store[SLOT_STENCIL], Store::DontCare);

        // Draw after discard clears the discard flag.
        let p2 = plan(
            &[set(1), DRAW, PlanOp::Discard(DiscardTarget::Color(0)), DRAW],
            turnip(),
        );
        assert_eq!(p2.passes[0].store[0], Store::Store);

        // Post-pass discard on same targets marks previous pass DontCare, unless Work intervenes.
        let no_keep = SkeletonConfig {
            pass_keep: false,
            ..turnip()
        };
        let p3 = plan(
            &[
                set(1),
                DRAW,
                PlanOp::SetRt(1),
                PlanOp::Discard(DiscardTarget::Color(0)),
            ],
            no_keep,
        );
        assert_eq!(p3.passes[0].store[0], Store::DontCare);

        let p4 = plan(
            &[
                set(1),
                DRAW,
                PlanOp::Work,
                PlanOp::Discard(DiscardTarget::Color(0)),
            ],
            turnip(),
        );
        assert_eq!(p4.passes[0].store[0], Store::Store);
    }

    /// Slots 0 and 1 name the same image (a G-buffer bound twice), slot 2 another one.
    fn dup_targets() -> Vec<RtSet> {
        let mut r = rt(1);
        r.n_colors = 3;
        r.colors[1] = r.colors[0];
        r.colors[2] = Some(att(2, W, H));
        vec![r]
    }

    fn draw_to(colors: u8) -> PlanOp {
        PlanOp::Draw {
            storage_writes: false,
            colors,
            overwrites: 0,
            reads: NO_READS,
        }
    }

    fn c1() -> SkeletonConfig {
        SkeletonConfig {
            dup_slots: true,
            ..mali()
        }
    }

    #[test]
    fn c1_keeps_the_written_slot_of_a_duplicate_group() {
        let t = dup_targets();
        let p = plan_skeleton(&[set(0), draw_to(0b110), draw_to(0b100)], &t, None, c1());
        assert_eq!(p.passes.len(), 1);
        assert_eq!(p.passes[0].slot_map, [SLOT_DETACHED, 1, 2, 3, 4, 5, 6, 7]);
        // nothing written in the group: its first slot stays
        let p = plan_skeleton(&[set(0), draw_to(0b100)], &t, None, c1());
        assert_eq!(p.passes[0].slot_map[..3], [0, SLOT_DETACHED, 2]);
        // the rule off: every slot stays attached, as the replay does
        let p = plan_skeleton(&[set(0), draw_to(0b10)], &t, None, mali());
        assert_eq!(p.passes[0].slot_map[..3], [0, 1, 2]);
    }

    #[test]
    fn c1_splits_when_the_written_slot_changes() {
        let t = dup_targets();
        let p = plan_skeleton(
            &[set(0), draw_to(0b01), draw_to(0b01), draw_to(0b10)],
            &t,
            None,
            c1(),
        );
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].end, EndCause::DupSlot);
        assert_eq!(p.passes[0].end.code(), PN_RG_END_DUP_SLOT);
        assert_eq!(p.passes[0].slot_map[..2], [0, SLOT_DETACHED]);
        assert_eq!(p.passes[1].first_op, 3);
        assert_eq!(p.passes[1].load[1], Load::Load);
        assert_eq!(p.passes[1].slot_map[..2], [SLOT_DETACHED, 1]);
        assert_eq!(
            (p.passes[0].draws, p.passes[1].draws, p.dup_conflicts),
            (2, 1, 0)
        );
        assert!(p.splits.is_empty());
    }

    #[test]
    fn c1_counts_a_draw_writing_two_slots_of_a_group() {
        let t = dup_targets();
        let p = plan_skeleton(&[set(0), draw_to(0b01), DRAW], &t, None, c1());
        assert_eq!((p.passes.len(), p.dup_conflicts), (1, 1));
        assert_eq!(
            p.passes[0].slot_map[..2],
            [0, 1],
            "both stay attached, as today"
        );
    }

    #[test]
    fn c1_records_a_splitting_draw_once_in_the_new_pass() {
        // slots 0/1 one image, 2/3 another; the draw changes group 0 and writes both of group 2
        let mut r = rt(1);
        r.n_colors = 4;
        r.colors[1] = r.colors[0];
        r.colors[2] = Some(att(2, W, H));
        r.colors[3] = r.colors[2];
        let p = plan_skeleton(
            &[set(0), draw_to(0b0001), draw_to(0b1110)],
            &[r],
            None,
            c1(),
        );
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.dup_conflicts, 1);
        assert_eq!(
            p.passes[0].slot_map[..4],
            [0, SLOT_DETACHED, 2, SLOT_DETACHED]
        );
        assert_eq!(p.passes[1].slot_map[..4], [SLOT_DETACHED, 1, 2, 3]);
        assert_eq!((p.passes[0].draws, p.passes[1].draws), (1, 1));
        assert!(p.splits.is_empty());
    }

    #[test]
    fn c1_counts_clears_as_writes() {
        let t = dup_targets();
        // cleared through slot 1 before the pass, then drawn through slot 0: the clear stays
        // with slot 1 in its own pass
        let p = plan_skeleton(
            &[set(0), clear_color(1, full()), draw_to(0b01)],
            &t,
            None,
            c1(),
        );
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].load[1], Load::Clear);
        assert_eq!(p.passes[0].slot_map[..2], [SLOT_DETACHED, 1]);
        assert_eq!(p.passes[1].slot_map[..2], [0, SLOT_DETACHED]);
        assert_eq!(p.dup_conflicts, 0);
        // a late clear through the other slot after a draw keeps both attached
        let p = plan_skeleton(
            &[set(0), draw_to(0b01), clear_color(1, full()), draw_to(0b01)],
            &t,
            None,
            c1(),
        );
        assert_eq!(p.passes.len(), 1);
        assert_eq!(p.passes[0].slot_map[..2], [0, 1]);
        assert_eq!(p.dup_conflicts, 1);
        // a late clear through the written slot keeps it the one attached
        let p = plan_skeleton(
            &[set(0), draw_to(0b10), clear_color(1, full()), draw_to(0b10)],
            &t,
            None,
            c1(),
        );
        assert_eq!(p.passes[0].late_clears, 1);
        assert_eq!(p.passes[0].slot_map[..2], [SLOT_DETACHED, 1]);
    }

    #[test]
    fn c1_counts_a_partial_clear_at_the_pass_start() {
        let t = dup_targets();
        let half = Rect {
            x: 0,
            y: 0,
            w: W / 2,
            h: H,
        };
        let p = plan_skeleton(
            &[set(0), clear_color(1, half), draw_to(0b01)],
            &t,
            None,
            c1(),
        );
        assert_eq!(
            p.passes.len(),
            2,
            "the late clear stays with slot 1 in its own pass"
        );
        assert_eq!(p.passes[0].late_clears, 1);
        assert_eq!(p.passes[0].slot_map[..2], [SLOT_DETACHED, 1]);
        assert_eq!(p.passes[1].slot_map[..2], [0, SLOT_DETACHED]);
        assert_eq!(p.dup_conflicts, 0);
    }

    #[test]
    fn c1_ignores_slots_past_the_colour_count() {
        let mut t = dup_targets();
        t[0].n_colors = 1;
        let p = plan_skeleton(&[set(0), DRAW], &t, None, c1());
        assert_eq!(p.passes[0].slot_map[..2], [0, 1]);
        assert_eq!(p.dup_conflicts, 0);
    }

    fn l2() -> SkeletonConfig {
        SkeletonConfig {
            absorb_clears: true,
            ..mali()
        }
    }

    /// The render area of target 10: its depth attachment is narrower than its colour one.
    fn area10() -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: 1024,
            h: H,
        }
    }

    #[test]
    fn l2_folds_a_clear_of_the_render_area_on_a_larger_attachment() {
        let ops = [set(10), clear_color(0, area10()), DRAW];
        let p = plan(&ops, mali());
        assert_eq!(
            (p.passes[0].load[0], p.passes[0].late_clears),
            (Load::Load, 1)
        );
        assert_eq!((p.passes[0].clears_queued, p.passes[0].clear_fold), (1, 0));
        let p = plan(&ops, l2());
        assert_eq!(
            (p.passes[0].load[0], p.passes[0].late_clears),
            (Load::Clear, 0)
        );
        assert_eq!((p.passes[0].clears_queued, p.passes[0].clear_fold), (1, 1));
    }

    #[test]
    fn l2_keeps_the_order_per_slot_only() {
        let half = Rect {
            x: 0,
            y: 0,
            w: W / 2,
            h: H,
        };
        // a partial colour clear, then a whole depth clear: the depth clear folds with L2
        let ops = [
            set(1),
            clear_color(0, half),
            clear_ds(true, true, full(), false),
            DRAW,
        ];
        let p = plan(&ops, mali());
        assert_eq!(
            (p.passes[0].load[SLOT_DEPTH], p.passes[0].late_clears),
            (Load::Load, 2)
        );
        let p = plan(&ops, l2());
        assert_eq!(p.passes[0].load[SLOT_DEPTH], Load::Clear);
        assert_eq!(p.passes[0].load[SLOT_STENCIL], Load::Clear);
        // the replay is told which queued clear folds: the second of two
        assert_eq!(
            (p.passes[0].clears_queued, p.passes[0].clear_fold),
            (2, 0b10)
        );
        assert_eq!(
            (p.passes[0].load[0], p.passes[0].late_clears),
            (Load::Load, 1)
        );
        // the same slot: the whole clear must come after the partial one, so it stays late
        let ops = [set(1), clear_color(0, half), clear_color(0, full()), DRAW];
        let p = plan(&ops, l2());
        assert_eq!(
            (p.passes[0].load[0], p.passes[0].late_clears),
            (Load::Load, 2)
        );
        // a partial stencil clear holds the stencil only
        let ops = [
            set(1),
            clear_ds(false, true, half, false),
            clear_ds(true, false, full(), false),
            DRAW,
        ];
        let p = plan(&ops, l2());
        assert_eq!(p.passes[0].load[SLOT_DEPTH], Load::Clear);
        assert_eq!(p.passes[0].load[SLOT_STENCIL], Load::Load);
        assert_eq!(p.passes[0].late_clears, 1);
    }

    #[test]
    fn l2_folds_two_whole_clears_of_one_slot_as_the_replay_does() {
        let ops = [set(1), clear_color(0, full()), clear_color(0, full()), DRAW];
        let p = plan(&ops, l2());
        assert_eq!(
            (p.passes[0].load[0], p.passes[0].late_clears),
            (Load::Clear, 0)
        );
    }

    #[test]
    fn l2_folds_only_the_last_clear_of_a_slot() {
        // a clear of the whole attachment after the render-area one goes outside the pass, which
        // runs before the begin: folding the first would let it win
        let ops = [
            set(10),
            clear_color(0, area10()),
            clear_color(0, full()),
            DRAW,
        ];
        let p = plan(&ops, l2());
        assert_eq!(p.passes[0].load[0], Load::Load);
        assert_eq!((p.passes[0].late_clears, p.clears_outside), (1, 1));
        // a slot bound twice: a partial clear through one holds the whole one through the other
        let mut t = dup_targets();
        t[0].n_colors = 2;
        let half = Rect {
            x: 0,
            y: 0,
            w: W / 2,
            h: H,
        };
        let p = plan_skeleton(
            &[set(0), clear_color(0, half), clear_color(1, full()), DRAW],
            &t,
            None,
            l2(),
        );
        assert_eq!(p.passes[0].load[1], Load::Load);
        assert_eq!(p.passes[0].late_clears, 2);
    }

    fn covering(overwrites: u8) -> PlanOp {
        PlanOp::Draw {
            storage_writes: false,
            colors: COLORS_UNKNOWN,
            overwrites,
            reads: NO_READS,
        }
    }

    #[test]
    fn l6_marks_the_loaded_slots_the_first_draw_covers() {
        let l6 = SkeletonConfig {
            overwrite_candidates: true,
            ..mali()
        };
        let t = dup_targets(); // slots 0 and 1 one image, slot 2 another
        let p = plan_skeleton(&[set(0), covering(0b111), covering(0b010)], &t, None, l6);
        assert_eq!(p.passes[0].overwrite, 0b111, "the first draw only");
        let p = plan_skeleton(&[set(0), covering(0b101)], &t, None, l6);
        assert_eq!(
            p.passes[0].overwrite, 0b100,
            "slot 0's image is also slot 1"
        );
        // a cleared slot needs no load; the others stay candidates
        let p = plan_skeleton(
            &[set(0), clear_color(2, full()), covering(0b111)],
            &t,
            None,
            l6,
        );
        assert_eq!(p.passes[0].overwrite, 0b011);
        // a late clear before the draw: nothing
        let half = Rect {
            x: 0,
            y: 0,
            w: W / 2,
            h: H,
        };
        let p = plan_skeleton(
            &[set(0), clear_color(2, half), covering(0b111)],
            &t,
            None,
            l6,
        );
        assert_eq!(p.passes[0].overwrite, 0);
        // past the colour count nothing is attached
        let p = plan_skeleton(&[set(1), covering(0b11)], &table(), None, l6);
        assert_eq!(p.passes[0].overwrite, 0b01);
        // the rule off
        let p = plan_skeleton(&[set(0), covering(0b111)], &t, None, mali());
        assert_eq!(p.passes[0].overwrite, 0);
    }

    #[test]
    fn the_end_barrier_waits_for_depth_and_shader_writes_when_the_pass_has_them() {
        let store = PlanOp::Draw {
            storage_writes: true,
            colors: COLORS_UNKNOWN,
            overwrites: 0,
            reads: NO_READS,
        };
        let p = plan(&[set(1), DRAW, set(2), store], turnip());
        assert_eq!(
            p.passes[0].end_barrier,
            EndBarrier {
                depth: true,
                shader_writes: false
            }
        );
        assert!(p.passes[1].end_barrier.shader_writes);
        let mut no_depth = rt(1);
        no_depth.depth = None;
        let p = plan_skeleton(&[set(0), DRAW], &[no_depth], None, turnip());
        assert_eq!(p.passes[0].end_barrier, EndBarrier::default());
    }

    #[test]
    fn l1_discard_of_new_targets_keeps_the_open_pass() {
        // pass_keep: SET_RT 2 leaves the pass over 1 open; the discard is for 2's contents.
        let p = plan(
            &[
                set(1),
                DRAW,
                set(2),
                PlanOp::Discard(DiscardTarget::Color(0)),
                DRAW,
            ],
            turnip(),
        );
        assert_eq!(p.passes[0].store[0], Store::Store);
    }

    #[test]
    fn l1_late_clear_after_discard_is_stored() {
        let p = plan(
            &[
                set(1),
                DRAW,
                PlanOp::Discard(DiscardTarget::Color(0)),
                clear_color(0, full()),
            ],
            turnip(),
        );
        assert_eq!(p.passes[0].store[0], Store::Store);
    }

    fn rdraw(first: u32, n: u16, vertex_known: bool) -> PlanOp {
        PlanOp::Draw {
            storage_writes: false,
            colors: COLORS_UNKNOWN,
            overwrites: 0,
            reads: DrawReads {
                first,
                n,
                vbuf_known: if vertex_known { 0xffff } else { 0 },
                complete: true,
            },
        }
    }

    fn read(slot: u16, addr: u64, size: u64) -> BufRead {
        BufRead {
            slot,
            range: ByteRange::at(addr, size),
        }
    }

    fn update(dst: u64, len: u32) -> PlanOp {
        PlanOp::UpdateUb { dst, len }
    }

    #[test]
    fn a_draw_reading_a_vertex_range_an_update_in_its_pass_wrote_ends_it() {
        let reads = [
            read(READ_VBUF, 0x1000, 0x100),
            read(READ_UBO, 0x2000, 0x100),
        ];
        let ops = [
            set(1),
            rdraw(0, 2, true),
            update(0x2000, 16), // a bound UBO: the replay's shadow copy, no end
            rdraw(2, 0, true),
            update(0x1080, 16),
            rdraw(2, 0, true), // the vertex buffer overlaps it
            rdraw(2, 0, true),
        ];
        let p = plan_with_reads(&ops, &table(), &reads, None, turnip());
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].end, EndCause::UbHazard);
        assert_eq!(p.passes[0].end.code(), PN_RG_END_UB_HAZARD);
        assert_eq!((p.passes[0].last_op, p.passes[1].first_op), (5, 5));
        // both ranges were read in the pass before: neither could run before it
        assert_eq!(
            (p.ub_in_pass, p.hoists.len(), p.ub_hazards_hoistable),
            (2, 0, 0)
        );
        // the replay flushed the update at the end: the next pass starts without it
        assert_eq!(p.passes[1].end, EndCause::Submission);
    }

    #[test]
    fn without_known_vertex_inputs_only_the_draws_own_ranges_count() {
        let reads = [
            read(READ_VBUF, 0x1000, 0x100),
            read(READ_INDIRECT, 0x9000, 16),
        ];
        let ops = [
            set(1),
            rdraw(0, 1, false),
            update(0x1000, 16),
            update(0x9000, 4),
            rdraw(1, 0, false), // a mesh draw or bindings not known: no vertex buffer test
            rdraw(1, 1, false), // its indirect arguments overlap
        ];
        let p = plan_with_reads(&ops, &table(), &reads, None, turnip());
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].last_op, 5);
        // the arguments of the draw before do not carry over
        let ops = [
            set(1),
            rdraw(1, 1, false),
            update(0x9000, 4),
            rdraw(2, 0, false),
        ];
        let p = plan_with_reads(&ops, &table(), &reads, None, turnip());
        assert_eq!(p.passes.len(), 1);
    }

    #[test]
    fn an_update_no_draw_of_its_pass_read_yet_is_hoistable() {
        let reads = [
            read(READ_VBUF, 0x1000, 0x100),
            read(READ_VBUF, 0x5000, 0x100),
        ];
        let ops = [
            set(1),
            rdraw(0, 1, true),
            update(0x5000, 16), // nothing in the pass read it so far
            rdraw(1, 1, true),  // the next draw takes it as vertex input
            rdraw(2, 0, true),
        ];
        let p = plan_with_reads(&ops, &table(), &reads, None, turnip());
        assert_eq!(p.hoists, vec![2]);
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.ub_hazards_hoistable, 1);
        // hoisted, the update runs before the pass and the draw no longer ends it
        let hoist = SkeletonConfig {
            hoist_updates: true,
            ..turnip()
        };
        let p = plan_with_reads(&ops, &table(), &reads, None, hoist);
        assert_eq!(p.passes.len(), 1);
        assert_eq!((p.hoists.len(), p.ub_hazards_hoistable), (1, 0));
    }

    #[test]
    fn an_update_after_a_deferred_one_it_overlaps_stays_deferred() {
        let reads = [read(READ_VBUF, 0x1000, 8)];
        let ops = [
            set(1),
            rdraw(0, 1, true),
            update(0x1000, 16), // read by the draw before: deferred
            update(0x1008, 16), // not read, but must land after the one before
            update(0x1100, 16), // free
        ];
        let p = plan_with_reads(&ops, &table(), &reads, None, turnip());
        assert_eq!(p.hoists, vec![4]);
        assert_eq!(p.ub_in_pass, 3);
        // outside a pass an update is no pass's
        let p = plan_with_reads(&[update(0x1000, 16)], &table(), &reads, None, turnip());
        assert_eq!(p.ub_in_pass, 0);
    }

    #[test]
    fn bindings_seen_before_a_pass_count_as_read_by_it() {
        // the UBO was bound at the first draw (another pass); the second pass's first draw
        // reads it without binding it again
        let reads = [read(READ_UBO, 0x2000, 0x100)];
        let ops = [
            set(1),
            rdraw(0, 1, true),
            set(2),
            rdraw(1, 0, true),
            update(0x2000, 16),
        ];
        let p = plan_with_reads(&ops, &table(), &reads, None, turnip());
        assert_eq!(p.passes.len(), 2);
        assert_eq!((p.ub_in_pass, p.hoists.len()), (1, 0));
    }

    #[test]
    fn a_pass_end_the_plan_does_not_have_flushes_the_deferred_updates() {
        let reads = [read(READ_VBUF, 0x1000, 0x100)];
        let ops = [
            set(1),
            rdraw(0, 1, true),
            update(0x1080, 16),
            rdraw(1, 0, true),
            rdraw(1, 0, true),
        ];
        let p = plan_flushed(&ops, &table(), &reads, None, &[], turnip());
        assert_eq!(p.passes[0].last_op, 3);
        // the replay prepared an image at the draw: its queue was flushed before the test
        let prep = (3, crate::abi::PN_RG_END_IMAGE_PREP);
        let p = plan_flushed(&ops, &table(), &reads, None, &[prep], turnip());
        assert_eq!(p.passes.len(), 1);
        // depth feedback is tested after the hazard: the hazard stays predicted
        let depth = (3, PN_RG_END_DEPTH);
        let p = plan_flushed(&ops, &table(), &reads, None, &[depth], turnip());
        assert_eq!(p.passes[0].end, EndCause::UbHazard);
        // an end for the hazard itself flushes after the draw's own test
        let hazard = (3, PN_RG_END_UB_HAZARD);
        let p = plan_flushed(&ops, &table(), &reads, None, &[hazard], turnip());
        assert_eq!(p.passes[0].end, EndCause::UbHazard);
        // an end at an update (its address did not resolve): that update is not deferred
        let ub = (2, crate::abi::PN_RG_END_UB);
        let p = plan_flushed(&ops, &table(), &reads, None, &[ub], turnip());
        assert_eq!((p.passes.len(), p.ub_in_pass), (1, 0));
    }

    #[test]
    fn ranges_coalesce_and_give_up_past_their_cap() {
        let mut r = Ranges::default();
        r.add(ByteRange::at(0x10, 0x10));
        r.add(ByteRange::at(0x30, 0x10));
        r.add(ByteRange::at(0x20, 0x10)); // touches both: one range
        assert_eq!(r.r, vec![ByteRange { lo: 0x10, hi: 0x40 }]);
        assert!(r.overlaps(&ByteRange::at(0x3f, 1)) && !r.overlaps(&ByteRange::at(0x40, 1)));
        for i in 0..RANGES_CAP as u64 {
            r.add(ByteRange::at(0x1000 + i * 0x100, 0x10));
        }
        assert!(r.full && !r.is_empty());
        // reads not all known: no hoisting in the pass
        let reads = [read(READ_VBUF, 0x1000, 0x100)];
        let mut d = rdraw(0, 1, true);
        if let PlanOp::Draw { reads, .. } = &mut d {
            reads.complete = false;
        }
        let p = plan_with_reads(
            &[set(1), d, update(0x5000, 16)],
            &table(),
            &reads,
            None,
            turnip(),
        );
        assert_eq!((p.ub_in_pass, p.hoists.len()), (1, 0));
    }

    #[test]
    fn between_pass_split_waits_for_open_pass_or_queued_clears() {
        // Chunk threshold reached while rt(1) is open: stays in rt(1), then splits on rt(2).
        let mut ops = vec![set(1)];
        ops.extend(std::iter::repeat_n(DRAW, 155));
        ops.push(set(2));
        ops.push(DRAW);
        let p = plan(&ops, mali());
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].end, EndCause::SplitBetween);
        assert_eq!(p.splits, vec![157]);

        // When a clear waits for rt(2) after rt(1) reached the threshold, the draw opening rt(2)
        // must NOT split ahead of its queued clear; splitting waits until rt(1)'s next pass.
        let mut ops = vec![set(1)];
        ops.extend(std::iter::repeat_n(DRAW, 155));
        ops.push(set(2));
        ops.push(clear_color(0, full()));
        ops.push(DRAW);
        ops.push(set(1));
        ops.push(DRAW);
        let p = plan(&ops, mali());
        assert_eq!(p.passes.len(), 3);
        assert_eq!(p.passes[0].end, EndCause::Clear);
        assert_eq!(p.passes[1].load[0], Load::Clear);
        assert_eq!(p.passes[1].end, EndCause::SplitBetween);
        assert_eq!(p.splits, vec![160]);
    }

    #[test]
    fn clear_for_other_targets_ends_pass_and_flushes_queued_clears() {
        // Open pass on rt(1) ends when a clear arrives for rt(2).
        let p = plan(
            &[set(1), DRAW, set(2), clear_color(0, full()), DRAW],
            mali(),
        );
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].end, EndCause::Clear);
        assert_eq!(p.passes[1].load[0], Load::Clear);

        // Queued pending clear on rt(1) (no pass open) flushes outside before rt(2)'s clear.
        let p = plan(
            &[
                set(1),
                clear_color(0, full()),
                set(2),
                clear_color(0, full()),
                DRAW,
            ],
            mali(),
        );
        assert_eq!(p.clears_outside, 1);
        assert_eq!(p.passes.len(), 1);
        assert_eq!(p.passes[0].targets, rt(2));
        assert_eq!(p.passes[0].load[0], Load::Clear);
    }
}
