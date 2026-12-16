// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Submission planner, shadow mode: plans the pass
// skeleton that the op stream shows, the way the C replay decides it today. It runs beside the
// replay and is compared against what the replay did; it changes no output.
//
// The planner reads already resolved ops (`PlanOp`). The adapter from the command IR (crates/rt-ir)
// and the resolver fill them in. Decisions the stream cannot show stay with the replay, which
// reports them as pass end causes (`PN_RG_END_*` 16 and up): bindless read hazards, inline uniform
// hazards, depth feedback, first-use image preparation, image-only colour stores, render-area crop,
// res-scale, BC alias, mesh emulation, conditional-render skips, waits that park the submission,
// and inline updates whose address cannot be resolved.

use crate::abi::{
    PN_RG_END_BARRIER, PN_RG_END_CLEAR, PN_RG_END_SPLIT_BETWEEN, PN_RG_END_SPLIT_IN_PASS,
    PN_RG_END_SUBMISSION, PN_RG_END_TARGETS, PN_RG_END_UB, PN_RG_END_WORK, PnSubmitPolicy,
};

/// Today's in-code default of `DM_VK_CHUNK` and `DM_VK_CHUNK_PASS`.
pub(crate) const DEFAULT_CHUNK_DRAWS: u32 = 150;
/// The replay's queue of clears waiting for a pass (`NPC`).
pub(crate) const PENDING_CLEAR_CAP: usize = 16;
/// Targets of at least this many pixels are never split inside a pass.
pub(crate) const NO_INPASS_SPLIT_PIXELS: u64 = 16 << 20;
/// `vka_rp_ub_defer` refuses larger inline updates; the replay then ends the pass.
pub(crate) const UB_DEFER_MAX: u32 = 65536;
/// Load ops per pass: colour 0..8, depth 8, stencil 9.
pub(crate) const LOAD_SLOTS: usize = 10;
pub(crate) const SLOT_DEPTH: usize = 8;
pub(crate) const SLOT_STENCIL: usize = 9;

/// One attachment as the resolver identifies it.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct AttId {
    pub serial: u64,
    /// Hash of everything the replay compares for a view (`rt_same`): format, levels, layers and
    /// whether each of them was set. Equal views hash equal.
    pub view: u64,
    /// The attachment's own extent at the view's level.
    pub width: u32,
    pub height: u32,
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
    fn is_exactly(&self, w: u32, h: u32) -> bool {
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
    /// A draw; `storage_writes`: its program writes memory through stores (resolver program facts).
    Draw { storage_writes: bool },
    /// `OP_BARRIER`.
    Barrier,
    /// `OP_UPDATE_UB` with its byte count; deferred by the replay up to `UB_DEFER_MAX`.
    UpdateUb { len: u32 },
    /// Ops the replay's `vka_state_op` refuses, which end a pass: dispatch, DLSS, clear_tex,
    /// clear_buf, the B2B/B2T/T2B/T2T copies, draw_tex.
    Work,
    /// Ops that do not end a pass: binds, viewports, scissors, transform feedback state, copy
    /// stride, waits, counters, fence syncs, conditional render.
    State,
    /// `OP_DISCARD` (rule L1, not applied in shadow mode). Recorded since 0.M2, which must keep
    /// the replay's output unchanged; the replay's `vka_state_op` has to take it as a state op
    /// (an op it does not know would end the pass). The planner assumes that.
    Discard,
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
    /// A part split before a draw that opens a new pass.
    SplitBetween,
    /// A part split inside the pass.
    SplitInPass,
    /// The end of the submission.
    Submission,
}

impl EndCause {
    pub fn code(self) -> u32 {
        match self {
            EndCause::Targets => PN_RG_END_TARGETS,
            EndCause::Barrier => PN_RG_END_BARRIER,
            EndCause::Work => PN_RG_END_WORK,
            EndCause::Clear => PN_RG_END_CLEAR,
            EndCause::Ub => PN_RG_END_UB,
            EndCause::SplitBetween => PN_RG_END_SPLIT_BETWEEN,
            EndCause::SplitInPass => PN_RG_END_SPLIT_IN_PASS,
            EndCause::Submission => PN_RG_END_SUBMISSION,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlannedPass {
    pub first_op: u32,
    pub last_op: u32,
    pub targets: RtSet,
    pub load: [Load; LOAD_SLOTS],
    /// Clears inside the pass (`vkCmdClearAttachments`), queued or in-pass.
    pub late_clears: u32,
    pub draws: u32,
    pub end: EndCause,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkeletonPlan {
    pub passes: Vec<PlannedPass>,
    /// Op indices of the draws before which a new command buffer part begins.
    pub splits: Vec<u32>,
    /// Clears executed outside any pass, queued ones flushed included (a masked depth/stencil
    /// clear with both aspects counts as two: the stencil draw and the depth clear).
    pub clears_outside: u32,
}

/// Switches the skeleton depends on, with today's defaults.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SkeletonConfig {
    /// `DM_VK_CHUNK`; 0 turns the between-pass split off.
    pub chunk_draws: u32,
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
}

impl Default for SkeletonConfig {
    fn default() -> Self {
        Self {
            chunk_draws: DEFAULT_CHUNK_DRAWS,
            chunk_pass_draws: DEFAULT_CHUNK_DRAWS,
            pass_keep: true,
            bar_keep: true,
            pass_clears: true,
            max_parts: 32,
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
    late_clears: u32,
    draws: u32,
    storage_writes: bool,
}

struct Planner<'t> {
    cfg: SkeletonConfig,
    targets: &'t [RtSet],
    plan: SkeletonPlan,
    current: RtSet,
    open: Option<Open>,
    queued: Vec<Pending>,
    queued_for: Option<RtSet>,
    draws_in_part: u32,
    last_op: u32,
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
            self.plan.passes.push(PlannedPass {
                first_op: o.first_op,
                last_op: self.last_op,
                targets: o.targets,
                load: o.load,
                late_clears: o.late_clears,
                draws: o.draws,
                end: cause,
            });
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
        let mut any_late = false;
        if self.queued_for == Some(targets) {
            for c in std::mem::take(&mut self.queued) {
                let own = attachment(&targets, c.target);
                let att = own.is_some() && c.layers == targets.layers;
                let own_full =
                    own.is_some_and(|a| a.width == targets.width && a.height == targets.height);
                let whole = att && own_full && c.rect.is_exactly(targets.width, targets.height);
                let inarea = att && c.rect.inside(targets.width, targets.height);
                if whole && !any_late {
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
                    any_late = true;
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
            late_clears: late,
            draws: 0,
            storage_writes: false,
        });
    }

    fn split(&mut self, op: u32) {
        if self.can_split() {
            self.plan.splits.push(op);
            self.draws_in_part = 0;
        }
    }

    fn can_split(&self) -> bool {
        (self.plan.splits.len() as u32) < self.cfg.max_parts
    }

    fn draw(&mut self, op: u32, storage_writes: bool) {
        let targets = self.current;
        // chunk_check before the draw; `draws_in_part` counts earlier draws only.
        let open_same = self.open.as_ref().is_some_and(|o| o.targets == targets);
        let queued_same = !self.queued.is_empty() && self.queued_for == Some(targets);
        if self.cfg.chunk_draws > 0
            && self.can_split()
            && self.draws_in_part >= self.cfg.chunk_draws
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
        if let Some(o) = self.open.as_mut() {
            o.draws += 1;
            o.storage_writes |= storage_writes;
        }
        self.draws_in_part = self.draws_in_part.saturating_add(1);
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
        let keep = self.cfg.bar_keep && self.open.as_ref().is_some_and(|o| !o.storage_writes);
        if !keep {
            self.end_and_flush(EndCause::Barrier);
        }
    }

    fn op(&mut self, i: u32, op: &PlanOp) {
        self.last_op = i;
        match *op {
            PlanOp::SetRt(t) => {
                self.current = self.targets.get(t as usize).copied().unwrap_or_default();
                if !self.cfg.pass_keep {
                    self.end_and_flush(EndCause::Targets);
                }
            }
            PlanOp::Clear {
                target,
                rect,
                layers,
                masked,
            } => self.clear(target, rect, layers, masked),
            PlanOp::Draw { storage_writes } => self.draw(i, storage_writes),
            PlanOp::Barrier => self.barrier(),
            PlanOp::UpdateUb { len } => {
                if len > UB_DEFER_MAX {
                    self.end_and_flush(EndCause::Ub);
                }
            }
            PlanOp::Work => self.end_and_flush(EndCause::Work),
            PlanOp::State | PlanOp::Discard | PlanOp::TiledCache => {}
        }
    }
}

/// Plans the pass skeleton of one submission the way the replay decides it today.
pub fn plan_skeleton(ops: &[PlanOp], targets: &[RtSet], cfg: SkeletonConfig) -> SkeletonPlan {
    let mut p = Planner {
        cfg,
        targets,
        plan: SkeletonPlan::default(),
        current: RtSet::default(),
        open: None,
        queued: Vec::with_capacity(PENDING_CLEAR_CAP),
        queued_for: None,
        draws_in_part: 0,
        last_op: 0,
    };
    for (i, op) in ops.iter().enumerate() {
        p.op(u32::try_from(i).unwrap_or(u32::MAX), op);
    }
    p.end_and_flush(EndCause::Submission);
    p.plan
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: u32 = 1280;
    const H: u32 = 720;

    fn att(serial: u64, w: u32, h: u32) -> AttId {
        AttId {
            serial,
            view: 1,
            width: w,
            height: h,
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
        plan_skeleton(ops, &table(), cfg)
    }

    const DRAW: PlanOp = PlanOp::Draw {
        storage_writes: false,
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
    fn work_ops_end_the_pass_and_state_ops_do_not() {
        let ops = [
            set(1),
            DRAW,
            PlanOp::State,
            PlanOp::UpdateUb { len: 256 },
            PlanOp::UpdateUb { len: 0 },
            PlanOp::TiledCache,
            PlanOp::Discard,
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
}
