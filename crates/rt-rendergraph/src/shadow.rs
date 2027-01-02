// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Shadow comparison: the planner predicts each submission's pass ends from its records while the
// replay keeps deciding them itself; the replay reports every pass end it takes (record index and
// cause), and the two are compared per cause. Nothing here changes what the replay does.
//
// C ABI 1.2. The replay calls, on its replay thread, with a key per submission (its fence), because
// a parked submission stays open while other queues' submissions run:
//   pn_rg_shadow_submit  once at the start of a submission (lowers and plans it for its queue)
//   pn_rg_shadow_end     from vka_rp_end when a pass really ends (record index, PN_RG_END_* cause);
//                        the pass a park ends is reported as PN_RG_END_GATE
//   pn_rg_shadow_cond    at each render condition it decides from memory: whether its draws and
//                        clears run (the plan waits for these until done)
//   pn_rg_shadow_done    when the submission is finally committed (compares, counts, publishes)
// Any thread may read the published counters with pn_rg_shadow_stats.

use std::collections::HashMap;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};

use rt_ir::{IrError, MAX_CALL_DEPTH, OP_CALL, OP_END, OP_JUMP, OP_MIN_SIZE, PSetRt, Record};

use crate::abi::PN_RG_RULE_QUEUES_UNSEEN;
use crate::abi::{
    PN_RG_DS_DEPTH, PN_RG_DS_STENCIL, PN_RG_END_CAUSE_MASK, PN_RG_END_SUBMISSION,
    PN_RG_FB_BAR_DEPTH, PN_RG_FB_BAR_SHADER, PN_RG_FB_DS_WROTE, PN_RG_RULE_CLEAR_KEEP,
    PN_RG_RULE_L1_DISCARD, PN_RG_RULE_L2_CLEAR, PN_RG_RULE_L6_OVERWRITE, PN_RG_RULE_MARKS_ONLY,
    PN_RG_RULE_NO_COMPARE, PN_RG_RULE_RT_SERIAL_KEEP, PnRenderGraph, ds_bits,
};
use crate::lower::{
    Bindings, COND_GPU, Facts, FsFacts, Gather, LowerScratch, Lowered, MAX_LOWERED_OPS, MdiGpu,
    ProgramFacts, QueueState, UNCERTAIN_DROPPED, UNCERTAIN_NAMES, UNCERTAIN_RENDER_COND,
    lower_into,
};
use crate::plan::{AttId, EndBarrier, L6Mark, RtSet, SkeletonConfig, SkeletonPlan};
use crate::program_memo::ProgramMemo;

/// Cause codes are below this (`PN_RG_END_*`); larger ones count as `other`.
pub const PN_RG_CAUSES: usize = 32;
/// Causes at or above this are decided per draw at replay time; the planner does not predict them.
pub const PN_RG_END_RUNTIME_FIRST: u32 = 15;
/// Ends recorded per submission beyond this are dropped and make the submission uncertain.
pub(crate) const MAX_OBSERVED: usize = 1 << 20;
/// Queues tracked at once; a new queue beyond this starts over with no tracked queues.
pub(crate) const MAX_QUEUES: usize = 256;
/// Submissions open at once (parked ones wait for their resume). Beyond this all open ones are
/// dropped (lossy: parked submissions among them are not compared) and counted as unpaired once.
pub(crate) const MAX_OPEN: usize = 64;

/// One attachment as the replay resolves it (`present` false: no attachment in this slot).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PnRgAttachment {
    pub serial: u64,
    /// Not read: the render graph takes the view from the record itself (`view_identity`).
    pub view: u64,
    /// Extent at the view's level, layers of the view, colour format channels (bit 0 red .. 3 alpha).
    pub width: u32,
    pub height: u32,
    pub layers: u32,
    pub channels: u32,
    pub present: bool,
}

/// A render-target record resolved by the replay.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PnRgTargets {
    pub colors: [PnRgAttachment; 8],
    pub depth: PnRgAttachment,
    /// The record's colour count.
    pub n_colors: u8,
    pub depth_aspect: bool,
    pub stencil_aspect: bool,
    /// The pass extent: the replay leaves it 0 and the render graph takes the smallest attachment's
    /// (with no attachment, the viewport's).
    pub width: u32,
    pub height: u32,
    pub layers: u32,
}

/// A program bound for draws, as the replay knows it.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PnRgProgramFacts {
    /// The replay's own copy of the program together with its serial.
    pub key: u64,
    /// NVN stage bits whose shader writes memory (the replay's `draw_writes`).
    pub writing_stages: u32,
    /// The vertex shader captures transform feedback.
    pub tf_capture: bool,
    /// false: the bind unbinds those stages.
    pub bound: bool,
    /// false: the replay cannot tell the facts yet without side effects (shaders not resolved).
    pub known: bool,
    /// ABI 1.3, the pixel shader's facts (`pn_pso_facts_get`; read only with `facts_known`): the
    /// colour output locations it has (bit per target), whether it discards, writes the sample mask or
    /// depth, and its unbounded reads (`PN_PSO_UNBOUNDED_*`: bit 0 buffers, bit 1 images).
    pub fs_outputs: u8,
    pub fs_discard: bool,
    pub fs_sample_mask: bool,
    pub fs_depth_write: bool,
    pub unbounded_reads: u8,
    pub facts_known: bool,
    /// The output locations it stores all four components of (rule L6 needs those).
    pub fs_full_outputs: u8,
    /// ABI 1.4: no shader of it before the pixel shader reads an image or memory or writes
    /// memory (`pn_rg_shader_use` of each), so its draws may begin before the passes before them
    /// end (rule B3). false when not told.
    pub pre_frag_quiet: bool,
    /// ABI 1.11: no bound shader stage (including fragment) reads images/textures or writes memory
    /// (rule L8 dead-store analysis). false (conservative) when not told.
    pub img_read_free: bool,
    /// ABI 1.19: the replay's vertex shader, for `PnRgShadowHooks::captures`.
    pub vertex: u64,
}

/// Callbacks into the replay, used only during `pn_rg_shadow_submit`. All but `program` and
/// `captures` are required.
/// A callback must not call a `pn_rg_*` function that takes a render graph.
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct PnRgShadowHooks {
    pub ctx: *mut c_void,
    /// The bytes from a command handle to the end of its segment, or null. They must stay valid
    /// and unchanged during the call to `pn_rg_shadow_submit`. Leaving the length 0 has the render
    /// graph walk the segment itself to its END or JUMP, with the replay's bounds.
    pub segment: Option<unsafe extern "C" fn(*mut c_void, u64, *mut usize) -> *const u8>,
    /// Resolves an `OP_SET_RT` payload (a `p_set_rt`).
    pub targets: Option<unsafe extern "C" fn(*mut c_void, *const c_void, *mut PnRgTargets)>,
    /// A program bind for NVN `stages`: returns the stages it really binds and fills the facts.
    pub bind: Option<unsafe extern "C" fn(*mut c_void, u64, u32, *mut PnRgProgramFacts) -> u32>,
    /// ABI 1.19: a program's serial, which no other program ever has (0: none), and a stamp: while
    /// it stays, `bind` would say the same of that serial for the same stages again, once it knew
    /// the program, so it is not asked. Null: `bind` is asked every time.
    pub program: Option<unsafe extern "C" fn(*mut c_void, u64, *mut u64) -> u64>,
    /// ABI 1.19: whether a program with `tf_capture` captures now, by its `vertex`: asked at draws
    /// while transform feedback is on. Null: it does.
    pub captures: Option<unsafe extern "C" fn(*mut c_void, u64) -> bool>,
}

/// The replay's switches for this submission, as it reads them (live values).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PnRgShadowSwitches {
    /// `DM_VK_CHUNK` (0: off).
    pub chunk_draws: u32,
    /// `DM_VK_CHUNK_PASS` as the replay resolved it (0: never inside a pass).
    pub chunk_pass_draws: u32,
    /// `NCHUNK`.
    pub max_parts: u32,
    pub pass_keep: bool,
    pub bar_keep: bool,
    pub pass_clears: bool,
    /// Indirect-count multi-draws the GPU issues whole (`vka_mdi_gpu`): bit 0 plain, bit 1
    /// indexed; 0 = none. Their later records then record nothing.
    pub mdi_kinds: u32,
    /// The device's `maxDrawIndirectCount`.
    pub mdi_max_draws: u32,
    /// `DM_VK_CHUNK_FIRST` (0: off), see [`crate::plan::part_draws`].
    pub chunk_first_draws: u32,
    /// `DM_VK_TF_PASS`: a pass may go on past a transform feedback end ([`crate::tf_carry`]). The plan still ends it there.
    pub tf_pass: bool,
}

/// Counters, per cause code (index = `PN_RG_END_*`).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PnRgShadowStats {
    /// Submissions finished (`pn_rg_shadow_done` after a successful submit).
    pub submissions: u64,
    /// Submissions not compared: a render condition from memory decided part of them, the queue
    /// was stale after a malformed walk or a queue reset, or ends were dropped.
    pub uncertain: u64,
    /// Submissions the planner could not lower (malformed or too long) or whose submit call was
    /// refused (bad arguments).
    pub failed: u64,
    /// A submit while the previous submission was still open, or a done without a submit.
    pub unpaired: u64,
    /// Observed ends dropped beyond the per-submission limit.
    pub dropped: u64,
    /// Times the queue table was emptied because too many queues were tracked.
    pub queue_resets: u64,
    /// Observed causes outside the known codes.
    pub other: u64,
    /// The replay ended a pass where the plan did, for the same cause.
    pub matched: [u64; PN_RG_CAUSES],
    /// The replay ended a pass where the plan did, for another cause (indexed by the replay's).
    pub wrong_cause: [u64; PN_RG_CAUSES],
    /// The same cases, indexed by the plan's cause.
    pub wrong_planned: [u64; PN_RG_CAUSES],
    /// The replay ended a pass for a per-draw cause the plan does not predict.
    pub runtime: [u64; PN_RG_CAUSES],
    /// The replay ended a pass for a stream-visible cause the plan missed: a model error.
    pub missed: [u64; PN_RG_CAUSES],
    /// The plan ended a pass at a record where the replay ended none (indexed by the plan's cause).
    pub extra: [u64; PN_RG_CAUSES],
}

impl Default for PnRgShadowStats {
    fn default() -> Self {
        Self {
            submissions: 0,
            uncertain: 0,
            failed: 0,
            unpaired: 0,
            dropped: 0,
            queue_resets: 0,
            other: 0,
            matched: [0; PN_RG_CAUSES],
            wrong_cause: [0; PN_RG_CAUSES],
            wrong_planned: [0; PN_RG_CAUSES],
            runtime: [0; PN_RG_CAUSES],
            missed: [0; PN_RG_CAUSES],
            extra: [0; PN_RG_CAUSES],
        }
    }
}

struct Pending {
    plan: SkeletonPlan,
    ops: u32,
    /// Why the comparison is uncertain (`UNCERTAIN_*` bits); 0 = compared.
    uncertain: u32,
    /// `UNCERTAIN_*` bits excluding `COND_GPU` (which skips shadow comparison and `plan_of()`
    /// while remaining sound for L6/L7/L8/B3 marks).
    uncertain_hard: u32,
    /// A GPU-predicated render condition (`DM_VK_RC_GPU`) occurred or carried into this
    /// submission: skips shadow comparison and reports `UNCERTAIN_RENDER_COND` at `done()`, while
    /// preserving sound L6/L7/L8/B3 marks.
    gpu_cond: bool,
    /// Lowered with render conditions from memory: planned at done, with the replay's outcomes.
    deferred: Option<Box<(Lowered, SkeletonConfig)>>,
    /// Compact `(conds, cond_in_force)` when `no_compare && sub_marks_only`, avoiding boxing `Lowered`.
    cond_only: Option<(u32, Option<u32>)>,
    /// Lowered with inline updates in passes: planned again at done with the replay's pass ends
    /// (each flushed its deferred updates).
    replan: Option<Box<(Lowered, SkeletonConfig)>>,
    /// Deferred: `plan` holds the marks of rules L7 and B3 from the records before the outcomes
    /// (`ds_marks`, `quiet_breaks`, `quiet_marks`, `l8_marks`), nothing else.
    early: bool,
    /// Planned with `lowered.marks()` only; no pass list is exposed through `plan_of`.
    marks_only: bool,
    outcomes: Vec<u8>,
    queue: u64,
    observed: Vec<(u32, u32)>,
}

/// What the current submission is, between submit and done.
#[derive(Default)]
enum Current {
    #[default]
    None,
    Planned(Box<Pending>),
    /// Submit failed: its ends and done are absorbed without counting.
    Failed,
}

/// Per instance: the queues' states and the submissions being compared, by submission key.
#[derive(Default)]
pub(crate) struct ShadowState {
    queues: HashMap<u64, QueueState>,
    open: HashMap<u64, Current>,
    /// Keys dropped by an overflow: their later ends and done are absorbed, not counted again.
    dropped_keys: std::collections::HashSet<u64>,
    stats: PnRgShadowStats,
    /// Uncertain submissions by reason (index = `UNCERTAIN_*` bit); one may count under several.
    uncertain_why: [u64; UNCERTAIN_NAMES.len()],
    barriers: EndBarrierStats,
    /// Submissions whose switches split as the HAL's policy does, and those that do not.
    policy: [u64; 2],
    updates: UpdateStats,
    /// Pass begins the replay asked the plan about (`pn_rg_plan_pass_at`, `pn_rg_plan_fold` under
    /// rule L2): found, not found.
    plan_asks: [u64; 2],
    /// Rule L7: the aspects of the open pass's depth attachment and those the plan let it store
    /// NONE (`pn_rg_plan_ds`), checked at its end.
    ds_open: Option<(u32, u32)>,
    /// `PN_RG_RULE_NO_COMPARE` is among the rules: no planning again at done, no comparison.
    no_compare: bool,
    /// The replay needs only B3, L7, and L8 (or L2 when a submission contains a clear).
    marks_only: bool,
    /// `PN_RG_RULE_QUEUES_UNSEEN` is among the rules: what the queues have bound is not known.
    queues_unseen: bool,
    /// `PN_RG_RULE_L6_OVERWRITE` is among the rules.
    l6: bool,
    programs: ProgramMemo,
    /// Recycled `Lowered` buffers across parked submissions (capped to bound memory).
    spare: Vec<Lowered>,
    /// Recycled `Pending` boxes and their `outcomes`/`observed` allocations (capped to 16).
    /// Keeps the `Box<Pending>` heap allocation alive for `Current::Planned`.
    #[allow(clippy::vec_box)]
    spare_pending: Vec<Box<Pending>>,
    /// Reusable scratch allocations for `Lowered::marks_into` (`per_key`, `quiet_breaks`, `l8_marks`).
    lower_scratch: LowerScratch,
    /// `PN_RG_RULE_L2_CLEAR` is among the rules: submissions with a clear need a full plan.
    l2_clear: bool,
    /// `PN_RG_RULE_RT_SERIAL_KEEP` is among the rules: identify targets by non-zero serial.
    serial_keep: bool,
    /// [`PnRgShadowSwitches::tf_pass`] of the submission.
    tf_pass: bool,
}

/// Inline updates of compared submissions (task 1.8, not part of the C ABI).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct UpdateStats {
    /// Deferred inside a pass.
    pub(crate) in_pass: u64,
    /// Of those, hoistable before their pass.
    pub(crate) hoistable: u64,
    /// `ub_hazard` ends hoisting would avoid.
    pub(crate) hazards_avoided: u64,
    /// Task 1.9: planned passes followed by one on the same targets, by the first one's end cause
    /// (merge candidates), and `OP_TILED_CACHE` records.
    pub(crate) same_targets: [u64; PN_RG_CAUSES],
    pub(crate) tiled_cache: u64,
    /// Rule L6: passes whose first draw marks colour slots it may overwrite whole, and the slots.
    pub(crate) l6_passes: u64,
    pub(crate) l6_slots: u64,
    /// Rule L7: pass begins with a depth or stencil attachment asked of the plan, those it had no
    /// answer for, those whose depth or stencil it let store NONE, those it saw neither read
    /// nor written at all (`LOAD_OP_NONE` candidates), and those stored NONE whole that the
    /// replay saw writing it (`PN_RG_FB_DS_WROTE`: must stay 0).
    pub(crate) l7_asked: u64,
    pub(crate) l7_unplanned: [u64; L7_NO_PLAN_NAMES.len()],
    pub(crate) l7_depth: u64,
    pub(crate) l7_stencil: u64,
    pub(crate) l7_untouched: u64,
    pub(crate) l7_wrote: u64,
    /// `PN_RG_RULE_B3_EARLY`: pass begins of deferred submissions rule B3 answered: not quiet,
    /// quiet.
    pub(crate) b3_early: [u64; 2],
}

/// Rule L7: why a pass begin had no answer: its submission was not planned, its plan is
/// uncertain, deferred to its render conditions' outcomes with a transform feedback end, or has
/// no draw or clear at that record.
pub(crate) const L7_NO_PLAN_NAMES: [&str; 4] = ["not planned", "uncertain", "deferred", "no mark"];

/// The barriers at pass ends the plan and the replay both ended there: equal, or differing in
/// the depth/stencil or shader-write sources (not part of the C ABI).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct EndBarrierStats {
    pub(crate) matched: u64,
    pub(crate) depth_differs: u64,
    pub(crate) shader_differs: u64,
}

/// What any thread may read: the counters and, for the summary line only, the uncertain
/// submissions by reason (not part of the C ABI).
#[derive(Copy, Clone, Default)]
pub(crate) struct Snapshot {
    pub(crate) stats: PnRgShadowStats,
    pub(crate) uncertain_why: [u64; UNCERTAIN_NAMES.len()],
    pub(crate) barriers: EndBarrierStats,
    pub(crate) policy: [u64; 2],
    pub(crate) updates: UpdateStats,
    pub(crate) plan_asks: [u64; 2],
}

fn att(a: &PnRgAttachment) -> Option<AttId> {
    a.present.then_some(AttId {
        serial: a.serial,
        view: a.view,
        width: a.width,
        height: a.height,
        layers: a.layers,
        channels: a.channels,
    })
}

impl From<&PnRgTargets> for RtSet {
    fn from(t: &PnRgTargets) -> Self {
        let mut r = RtSet {
            n_colors: t.n_colors.min(8),
            depth: att(&t.depth),
            depth_aspect: t.depth_aspect,
            stencil_aspect: t.stencil_aspect,
            width: t.width,
            height: t.height,
            layers: t.layers,
            ..Default::default()
        };
        for (dst, src) in r.colors.iter_mut().zip(t.colors.iter()) {
            *dst = att(src);
        }
        let atts = || {
            r.colors
                .iter()
                .take(usize::from(r.n_colors))
                .chain([&r.depth])
                .flatten()
        };
        let min = |f: fn(&AttId) -> u32| atts().map(f).min();
        if let (Some(w), Some(h), Some(l)) =
            (min(|a| a.width), min(|a| a.height), min(|a| a.layers))
        {
            (r.width, r.height, r.layers) = (w, h, l);
        }
        r
    }
}

/// The callbacks, those required checked present.
struct Hooks {
    ctx: *mut c_void,
    segment: unsafe extern "C" fn(*mut c_void, u64, *mut usize) -> *const u8,
    targets: unsafe extern "C" fn(*mut c_void, *const c_void, *mut PnRgTargets),
    bind: unsafe extern "C" fn(*mut c_void, u64, u32, *mut PnRgProgramFacts) -> u32,
    program: Option<unsafe extern "C" fn(*mut c_void, u64, *mut u64) -> u64>,
    captures: Option<unsafe extern "C" fn(*mut c_void, u64) -> bool>,
}

impl Hooks {
    fn from_raw(h: &PnRgShadowHooks) -> Option<Self> {
        Some(Self {
            ctx: h.ctx,
            segment: h.segment?,
            targets: h.targets?,
            bind: h.bind?,
            program: h.program,
            captures: h.captures,
        })
    }
}

const RT_CACHE_LEN: usize = 16;

#[inline]
fn rt_slot(rt: &PSetRt) -> usize {
    let n = rt.n.clamp(0, 8) as usize;
    let mut h = (n as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    for i in 0..n {
        h ^= rt.color[i].wrapping_mul(0xbf58_476d_1ce4_e5b9);
        if rt.has_cview[i] != 0 {
            for &w in &rt.cview[i] {
                h ^= u64::from(w).wrapping_mul(0x94d0_49bb_1331_11eb);
            }
        }
        h = h.rotate_left(13);
    }
    h ^= rt.depth.wrapping_mul(0x517c_c1b7_2722_0a95);
    if rt.has_dview != 0 {
        for &w in &rt.dview {
            h ^= u64::from(w).wrapping_mul(0x2545_f491_4f6c_dd1d);
        }
    }
    ((h ^ (h >> 32)) as usize) & (RT_CACHE_LEN - 1)
}

#[inline]
fn rt_eq(a: &PSetRt, b: &PSetRt) -> bool {
    let n = a.n.clamp(0, 8) as usize;
    if a.n != b.n || a.depth != b.depth || a.has_dview != b.has_dview {
        return false;
    }
    if a.has_dview != 0 && a.dview != b.dview {
        return false;
    }
    for i in 0..n {
        if a.color[i] != b.color[i] || a.has_cview[i] != b.has_cview[i] {
            return false;
        }
        if a.has_cview[i] != 0 && a.cview[i] != b.cview[i] {
            return false;
        }
    }
    true
}

struct HookFacts<'h>(
    &'h Hooks,
    MdiGpu,
    bool,
    &'h mut ProgramMemo,
    [Option<(PSetRt, RtSet)>; RT_CACHE_LEN],
);

impl Facts for HookFacts<'_> {
    fn serial_keep(&self) -> bool {
        self.2
    }

    fn mdi_gpu(&self, indexed: bool, prim: i32, n: u32, stride: u32) -> bool {
        self.1.issues(indexed, prim, n, stride)
    }

    fn captures(&self, vertex: u64) -> bool {
        // SAFETY: the hook contract.
        (self.0.captures).is_none_or(|f| unsafe { f(self.0.ctx, vertex) })
    }

    fn targets(&mut self, rt: &PSetRt) -> RtSet {
        let slot = rt_slot(rt);
        if let Some((cached_rt, cached_set)) = &self.4[slot]
            && rt_eq(cached_rt, rt)
        {
            return *cached_set;
        }
        let mut out = PnRgTargets::default();
        // SAFETY: the hook contract: `out` is a valid PnRgTargets, the payload a p_set_rt copy.
        unsafe { (self.0.targets)(self.0.ctx, (rt as *const PSetRt).cast(), &mut out) };
        let mut set = RtSet::from(&out);
        for (i, a) in set.colors.iter_mut().enumerate() {
            if let Some(a) = a {
                a.view = att_identity(
                    rt.color[i],
                    a.serial,
                    rt.has_cview[i] != 0,
                    &rt.cview[i],
                    self.2,
                );
            }
        }
        if let Some(a) = set.depth.as_mut() {
            a.view = att_identity(rt.depth, a.serial, rt.has_dview != 0, &rt.dview, self.2);
        }
        self.4[slot] = Some((*rt, set));
        set
    }

    fn bind(&mut self, prog: u64, stages: u32) -> (u32, Option<ProgramFacts>) {
        let mut stamp = 0u64;
        // SAFETY: the hook contract: `stamp` is a valid u64.
        let serial = (self.0.program).map_or(0, |f| unsafe { f(self.0.ctx, prog, &mut stamp) });
        let ask = || self.0.program_facts(prog, stages);
        self.3.bind(serial, stages, stamp, ask)
    }
}

impl Hooks {
    fn program_facts(&self, prog: u64, stages: u32) -> (u32, Option<ProgramFacts>) {
        let mut out = PnRgProgramFacts::default();
        // SAFETY: the hook contract: `out` is a valid PnRgProgramFacts.
        let mask = unsafe { (self.bind)(self.ctx, prog, stages, &mut out) };
        let facts = out.bound.then_some(ProgramFacts {
            key: out.key,
            writing_stages: out.writing_stages,
            tf_capture: out.tf_capture,
            vertex: out.vertex,
            known: out.known,
            pre_frag_quiet: out.pre_frag_quiet,
            img_read_free: out.img_read_free,
            fs: out.facts_known.then_some(FsFacts {
                outputs: out.fs_outputs,
                full_outputs: out.fs_full_outputs,
                discard: out.fs_discard,
                sample_mask: out.fs_sample_mask,
                depth_write: out.fs_depth_write,
                unbounded_reads: out.unbounded_reads,
            }),
        });
        (mask, facts)
    }
}

/// What the replay compares of a target (rt-vk-backend `exec/same_pass.rs`): the texture object,
/// whether a view is set, and the view fields its flags name. `view` is the record's `view_t`
/// (nvn_obj.h) as 8 halfwords: flags in the low byte of 0 (bit 0 levels, 1 layers, 2 format, as
/// AArch64 lays out bit-fields), base level and level count in 1, format in 2, first layer and
/// layer count in 3 and 4.
pub(crate) fn att_identity(
    tex_ptr: u64,
    serial: u64,
    has_view: bool,
    view: &[u16; 8],
    use_serial: bool,
) -> u64 {
    let (domain, key) = if use_serial && serial != 0 {
        (1, serial)
    } else {
        (0, tex_ptr)
    };
    view_identity_tagged(domain, key, has_view, view)
}

#[cfg(test)]
pub(crate) fn view_identity(tex: u64, has_view: bool, view: &[u16; 8]) -> u64 {
    view_identity_tagged(0, tex, has_view, view)
}

fn view_identity_tagged(domain: u64, tex: u64, has_view: bool, view: &[u16; 8]) -> u64 {
    let flags = view[0] & 7;
    let pick = |bit: u16, v: u64| if flags & bit != 0 { v } else { 0 };
    let fields = if has_view {
        [
            domain,
            tex,
            1,
            u64::from(flags),
            pick(1, u64::from(view[1])),
            pick(2, u64::from(view[3]) | u64::from(view[4]) << 16),
            pick(4, u64::from(view[2])),
        ]
    } else {
        [domain, tex, 0, 0, 0, 0, 0]
    };
    fields.iter().fold(1469598103934665603u64, |x, &f| {
        (x ^ f).wrapping_mul(1099511628211)
    })
}

/// A record larger than this is not one the replay walks.
const RECORD_MAX: u32 = 64 << 20;
/// A walk longer than this many records is taken for a loop.
const STEPS_MAX: u32 = 1 << 26;
/// How far ahead of the walk the memory is asked for: the records are short, each header is found
/// through the one before, and the thread that wrote them ran on another core.
const AHEAD: usize = 512;

/// Asks for the cache line at `p`, mapped or not.
#[inline(always)]
fn prefetch(p: *const u8) {
    #[cfg(target_arch = "aarch64")]
    // SAFETY: a prefetch reads nothing and does not fault.
    unsafe {
        std::arch::asm!("prfm pldl1keep, [{}]", in(reg) p, options(nostack, preserves_flags));
    }
    #[cfg(not(target_arch = "aarch64"))]
    let _ = p;
}

/// The records of a submission in command memory, walked once and in the order the replay walks
/// them (`rt_ir::SubmissionView` over known lengths): JUMP goes on in its target, CALL comes back,
/// and neither they nor END are handed out. The walk stops with an error where the replay would
/// not read a record.
struct Records<'h> {
    hooks: &'h Hooks,
    handles: std::slice::Iter<'h, u64>,
    /// The next record and the end of its segment, null when only its END or JUMP tells; and the
    /// lists to come back to.
    at: Option<(*const u8, *const u8)>,
    back: [(*const u8, *const u8); MAX_CALL_DEPTH],
    depth: usize,
    steps: u32,
}

impl<'h> Records<'h> {
    /// # Safety
    /// The hook contract: every segment the hooks hand out stays readable to its END or JUMP, or
    /// to its first record that cannot be one, and unchanged, while the records are used.
    unsafe fn new(hooks: &'h Hooks, handles: &'h [u64]) -> Self {
        Self {
            hooks,
            handles: handles.iter(),
            at: None,
            back: [(std::ptr::null(), std::ptr::null()); MAX_CALL_DEPTH],
            depth: 0,
            steps: 0,
        }
    }

    fn enter(&mut self, handle: u64) -> Result<(), IrError> {
        let mut len = 0usize;
        // SAFETY: the contract of `new`.
        let p = unsafe { (self.hooks.segment)(self.hooks.ctx, handle, &mut len) };
        if p.is_null() {
            return Err(IrError::NoSegment { handle });
        }
        let end = if len == 0 {
            std::ptr::null()
        } else {
            p.wrapping_add(len)
        };
        self.at = Some((p, end));
        Ok(())
    }

    #[inline(always)]
    fn step(&mut self) -> Result<Option<Record<'h>>, IrError> {
        loop {
            self.steps += 1;
            if self.steps > STEPS_MAX {
                return Err(IrError::TooDeep);
            }
            let Some((p, end)) = self.at else {
                let Some(&handle) = self.handles.next() else {
                    return Ok(None);
                };
                self.enter(handle)?;
                continue;
            };
            let at = p as usize;
            if !end.is_null() && end as usize - at < 8 {
                return Err(IrError::Truncated { at });
            }
            prefetch(p.wrapping_add(AHEAD));
            // SAFETY: a record header lies before the segment's end (the contract of `new`).
            let [op, size] = unsafe { std::ptr::read_unaligned(p.cast::<[u32; 2]>()) };
            let past = !end.is_null() && size as usize > end as usize - at;
            if size < 8 || size & 7 != 0 || size > RECORD_MAX || past {
                return Err(IrError::BadSize { at, size });
            }
            match OP_MIN_SIZE.get(op as usize) {
                None => return Err(IrError::UnknownOp { at, op }),
                Some(&min) if size < min => return Err(IrError::Short { at, op, size }),
                Some(_) => {}
            }
            // SAFETY: the record's `size` bytes are the segment's (the contract of `new`).
            let (payload, next) = unsafe {
                let payload = std::slice::from_raw_parts(p.add(8), size as usize - 8);
                (payload, p.add(size as usize))
            };
            let target = || payload.first_chunk().map_or(0, |b| u64::from_ne_bytes(*b));
            match op {
                OP_END => {
                    self.at = if self.depth > 0 {
                        self.depth -= 1;
                        Some(self.back[self.depth])
                    } else {
                        None
                    };
                }
                OP_JUMP => self.enter(target())?,
                OP_CALL => {
                    if self.depth >= MAX_CALL_DEPTH {
                        return Err(IrError::TooDeep);
                    }
                    self.back[self.depth] = (next, end);
                    self.depth += 1;
                    self.enter(target())?;
                }
                _ => {
                    self.at = Some((next, end));
                    return Ok(Some(Record { op, payload }));
                }
            }
        }
    }
}

impl<'h> Iterator for Records<'h> {
    type Item = Result<Record<'h>, IrError>;
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.step().transpose() // (`lower_into` stops at an error)
    }
}

impl From<&PnRgShadowSwitches> for SkeletonConfig {
    fn from(s: &PnRgShadowSwitches) -> Self {
        Self {
            chunk_draws: s.chunk_draws,
            chunk_first_draws: s.chunk_first_draws,
            chunk_pass_draws: s.chunk_pass_draws,
            pass_keep: s.pass_keep,
            bar_keep: s.bar_keep,
            pass_clears: s.pass_clears,
            max_parts: s.max_parts,
            // the replay keeps every slot attached and folds clears as it does; C1 and L2 are
            // for a plan the replay applies
            dup_slots: false,
            absorb_clears: false,
            // set from the rules in force (`PN_RG_RULE_CLEAR_KEEP`)
            clear_keep: false,
            // L6 marks candidates and moves no pass end: counted in the summary
            overwrite_candidates: true,
            // hoisting changes what the replay records: candidates only
            hoist_updates: false,
        }
    }
}

/// Compares the plan's pass ends with the replay's and counts per cause. The plan's end of the
/// submission is at the record count, as the replay reports it after the last record.
pub(crate) fn compare(
    plan: &SkeletonPlan,
    ops: u32,
    observed: &[(u32, u32)],
    st: &mut PnRgShadowStats,
    bars: &mut EndBarrierStats,
) {
    let mut planned: HashMap<u32, Vec<(u32, EndBarrier)>> = HashMap::new();
    for p in &plan.passes {
        let code = p.end.code();
        let at = if code == PN_RG_END_SUBMISSION {
            ops
        } else {
            p.last_op
        };
        planned.entry(at).or_default().push((code, p.end_barrier));
    }
    for &(at, bits) in observed {
        let cause = bits & PN_RG_END_CAUSE_MASK;
        let Some(i) = usize::try_from(cause).ok().filter(|&i| i < PN_RG_CAUSES) else {
            st.other += 1;
            continue;
        };
        let pass = planned.get_mut(&at).and_then(|v| v.pop());
        if let Some((_, b)) = pass {
            let depth = bits & PN_RG_FB_BAR_DEPTH != 0;
            let shader = bits & PN_RG_FB_BAR_SHADER != 0;
            bars.depth_differs += u64::from(depth != b.depth);
            bars.shader_differs += u64::from(shader != b.shader_writes);
            bars.matched += u64::from(depth == b.depth && shader == b.shader_writes);
        }
        match pass.map(|(code, _)| code) {
            Some(code) if code == cause => st.matched[i] += 1,
            Some(code) => {
                st.wrong_cause[i] += 1;
                st.wrong_planned[(code as usize).min(PN_RG_CAUSES - 1)] += 1;
            }
            None if cause >= PN_RG_END_RUNTIME_FIRST => st.runtime[i] += 1,
            None => st.missed[i] += 1,
        }
    }
    for codes in planned.values() {
        for &(code, _) in codes {
            st.extra[(code as usize).min(PN_RG_CAUSES - 1)] += 1;
        }
    }
}

impl ShadowState {
    /// Makes room for submission `sub`: one still open under the same key is unpaired; with too
    /// many open, all are dropped.
    fn start(&mut self, sub: u64) {
        if let Some(Current::Planned(_)) = self.open.remove(&sub) {
            self.stats.unpaired += 1;
        }
        self.dropped_keys.remove(&sub);
        if self.open.len() >= MAX_OPEN {
            if self.dropped_keys.len() > 4 * MAX_OPEN {
                self.dropped_keys.clear();
            }
            for (key, c) in self.open.drain() {
                if matches!(c, Current::Planned(_)) {
                    self.stats.unpaired += 1;
                }
                self.dropped_keys.insert(key);
            }
        }
    }

    fn fail(&mut self, sub: u64) {
        self.stats.failed += 1;
        self.open.insert(sub, Current::Failed);
    }

    /// # Safety
    /// The hooks and the memory they hand out must be valid for the duration of the call.
    unsafe fn submit(
        &mut self,
        queue: u64,
        sub: u64,
        handles: &[u64],
        hooks: &Hooks,
        cfg: SkeletonConfig,
        mdi: MdiGpu,
    ) {
        if !self.queues.contains_key(&queue) && self.queues.len() >= MAX_QUEUES {
            self.queues.clear();
            self.stats.queue_resets += 1;
        }
        let reset_before = self.stats.queue_resets > 0;
        let unseen = self.queues_unseen;
        let q = self.queues.entry(queue).or_insert_with(|| QueueState {
            // A queue first seen after a reset may have state the replay kept: uncertain until
            // its next OP_SET_RT.
            stale: reset_before || unseen,
            scissor_unsure: reset_before || unseen,
            bufs: if reset_before || unseen {
                Bindings::unknown()
            } else {
                Bindings::default()
            },
            ..if unseen {
                QueueState::unseen()
            } else {
                QueueState::default()
            }
        });
        // with rule L2 a submission may turn out to need its plan
        let plan = !self.marks_only || self.l2_clear;
        let gather = Gather {
            plan,
            l6: plan || self.l6,
        };
        let mut facts = HookFacts(
            hooks,
            mdi,
            self.serial_keep,
            &mut self.programs,
            [None; RT_CACHE_LEN],
        );
        let mut lowered = self.spare.pop().unwrap_or_default();
        let walked = lower_into(
            // SAFETY: the caller's contract; nothing keeps a record after the walk.
            unsafe { Records::new(hooks, handles) },
            &mut facts,
            q,
            gather,
            MAX_LOWERED_OPS,
            &mut lowered,
        );
        match walked {
            Ok(()) => {
                lowered.tf_pass = self.tf_pass;
                let ops = lowered.count;
                let uncertain = lowered.uncertain_why;
                let uncertain_hard = lowered.uncertain_hard;
                let carried_gpu_cond = lowered.uncertain_why != lowered.uncertain_hard;
                let mut recycled_pending = self.spare_pending.pop();
                let sub_marks_only = self.marks_only && !(self.l2_clear && lowered.has_clear);
                let (plan, deferred, cond_only, replan, early, marks_only) = if lowered.conds == 0 {
                    let plan = if sub_marks_only {
                        let mut p = recycled_pending
                            .as_mut()
                            .map(|b| std::mem::take(&mut b.plan))
                            .unwrap_or_default();
                        lowered.marks_into(&mut p, &mut self.lower_scratch);
                        p
                    } else {
                        lowered.plan(cfg)
                    };
                    let replan = if !self.no_compare && plan.ub_in_pass > 0 {
                        Some(Box::new((lowered, cfg)))
                    } else {
                        if self.spare.len() < 16 {
                            self.spare.push(lowered);
                        }
                        None
                    };
                    (plan, None, None, replan, false, sub_marks_only)
                } else {
                    // Rules L7 and B3 before the outcomes: a draw or clear a condition skips
                    // counts as done, which only adds uses and loud draws, and a condition never
                    // skips work that ends a pass; a transform feedback end a skipped draw may
                    // have made is not certain, so with one there are no marks
                    let early = !lowered.has_tf_end;
                    let plan = if early {
                        let mut p = recycled_pending
                            .as_mut()
                            .map(|b| std::mem::take(&mut b.plan))
                            .unwrap_or_default();
                        lowered.marks_into(&mut p, &mut self.lower_scratch);
                        p
                    } else {
                        SkeletonPlan::default()
                    };
                    let (deferred, cond_only) = if self.no_compare && sub_marks_only {
                        let meta = (lowered.conds, lowered.cond_in_force());
                        if self.spare.len() < 16 {
                            self.spare.push(lowered);
                        }
                        (None, Some(meta))
                    } else {
                        (Some(Box::new((lowered, cfg))), None)
                    };
                    (plan, deferred, cond_only, None, early, self.marks_only)
                };
                let pending = if let Some(mut p) = recycled_pending.take() {
                    p.plan = plan;
                    p.ops = ops;
                    p.uncertain = uncertain;
                    p.uncertain_hard = uncertain_hard;
                    p.gpu_cond = carried_gpu_cond;
                    p.deferred = deferred;
                    p.cond_only = cond_only;
                    p.replan = replan;
                    p.early = early;
                    p.marks_only = marks_only;
                    p.outcomes.clear();
                    p.queue = queue;
                    p.observed.clear();
                    p
                } else {
                    Box::new(Pending {
                        plan,
                        ops,
                        uncertain,
                        uncertain_hard,
                        gpu_cond: carried_gpu_cond,
                        deferred,
                        cond_only,
                        replan,
                        early,
                        marks_only,
                        outcomes: Vec::new(),
                        queue,
                        observed: Vec::new(),
                    })
                };
                self.open.insert(sub, Current::Planned(pending));
            }
            // (the memory is not kept: a walk in a circle went on to the most ops there may be)
            Err(_) => self.fail(sub),
        }
    }

    fn end(&mut self, sub: u64, op_seq: u32, bits: u32) {
        if let Some((present, none)) = self.ds_open.take()
            && none == present
            && bits & PN_RG_FB_DS_WROTE != 0
        {
            self.updates.l7_wrote += 1;
        }
        if self.no_compare {
            return;
        }
        if let Some(Current::Planned(p)) = self.open.get_mut(&sub) {
            if p.observed.len() < MAX_OBSERVED {
                p.observed.push((op_seq, bits));
            } else {
                p.uncertain |= UNCERTAIN_DROPPED;
                p.uncertain_hard |= UNCERTAIN_DROPPED;
                self.stats.dropped += 1;
            }
        }
    }

    fn cond(&mut self, sub: u64, outcome: u8) {
        if let Some(Current::Planned(p)) = self.open.get_mut(&sub) {
            if outcome & COND_GPU != 0 {
                p.gpu_cond = true;
            }
            if p.outcomes.len() < MAX_OBSERVED {
                p.outcomes.push(outcome);
            } else {
                p.uncertain |= UNCERTAIN_RENDER_COND;
                p.uncertain_hard |= UNCERTAIN_RENDER_COND;
            }
        }
    }

    fn done(&mut self, sub: u64) {
        self.ds_open = None;
        match self.open.remove(&sub).unwrap_or_default() {
            Current::None if self.dropped_keys.remove(&sub) => {}
            Current::None => self.stats.unpaired += 1,
            Current::Failed => {}
            Current::Planned(mut p) => {
                // one outcome per condition the lowering met, or they cannot be paired
                let paired = if let Some((conds, in_force)) = p.cond_only.take() {
                    let ok = p.outcomes.len() == conds as usize;
                    if let (Some(c), Some(q)) = (in_force, self.queues.get_mut(&p.queue)) {
                        q.cond_outcome = ok.then(|| p.outcomes[c as usize]);
                    }
                    ok
                } else {
                    match p.deferred.take() {
                        Some(d) => {
                            let (mut l, cfg) = *d;
                            let ok = if self.no_compare {
                                p.outcomes.len() == l.conds as usize
                            } else {
                                let ok = l.resolve(&p.outcomes);
                                if ok {
                                    p.plan = l.plan(cfg);
                                }
                                ok
                            };
                            // the queue's next submission goes on under the condition still in force
                            // shortcut: assumes no later submission of this queue was lowered before
                            // this done; a parked submission would need the outcome per queue sequence
                            if let (Some(c), Some(q)) =
                                (l.cond_in_force(), self.queues.get_mut(&p.queue))
                            {
                                q.cond_outcome = ok.then(|| p.outcomes[c as usize]);
                            }
                            if self.no_compare {
                                if self.spare.len() < 16 {
                                    self.spare.push(l);
                                }
                            } else if ok && p.plan.ub_in_pass > 0 {
                                p.replan = Some(Box::new((l, cfg)));
                            }
                            ok
                        }
                        None => p.outcomes.is_empty(),
                    }
                };
                if !paired {
                    p.uncertain |= UNCERTAIN_RENDER_COND;
                    p.uncertain_hard |= UNCERTAIN_RENDER_COND;
                }
                self.stats.submissions += 1;
                if self.no_compare {
                    if self.spare_pending.len() < 16 {
                        p.deferred = None;
                        p.replan = None;
                        p.cond_only = None;
                        p.outcomes.clear();
                        p.observed.clear();
                        self.spare_pending.push(p);
                    }
                    return;
                }
                // a pass end the plan does not have (or has for another cause) flushed the
                // replay's deferred inline updates where the plan may not
                let passes = &p.plan.passes;
                let unplanned = |&(at, bits): &(u32, u32)| {
                    let from = passes.partition_point(|x| x.last_op < at);
                    let cause = bits & PN_RG_END_CAUSE_MASK;
                    at != p.ops
                        && !passes[from..]
                            .iter()
                            .take_while(|x| x.last_op == at)
                            .any(|x| x.end.code() == cause)
                };
                if let Some(r) = p.replan.take()
                    && p.observed.iter().any(unplanned)
                {
                    let (l, cfg) = *r;
                    let mut flushes: Vec<(u32, u32)> = p
                        .observed
                        .iter()
                        .map(|&(at, b)| (at, b & PN_RG_END_CAUSE_MASK))
                        .collect();
                    flushes.sort_by_key(|f| f.0);
                    p.plan = l.plan_flushed(cfg, &flushes);
                }
                if p.gpu_cond {
                    p.uncertain |= UNCERTAIN_RENDER_COND;
                }
                if p.uncertain != 0 {
                    self.stats.uncertain += 1;
                    for (i, n) in self.uncertain_why.iter_mut().enumerate() {
                        *n += u64::from(p.uncertain >> i & 1);
                    }
                } else {
                    compare(
                        &p.plan,
                        p.ops,
                        &p.observed,
                        &mut self.stats,
                        &mut self.barriers,
                    );
                    self.updates.in_pass += u64::from(p.plan.ub_in_pass);
                    self.updates.hoistable += p.plan.hoists.len() as u64;
                    self.updates.hazards_avoided += u64::from(p.plan.ub_hazards_hoistable);
                    self.updates.tiled_cache += u64::from(p.plan.tiled_cache);
                    for pass in p.plan.passes.iter().filter(|x| x.overwrite != 0) {
                        self.updates.l6_passes += 1;
                        self.updates.l6_slots += u64::from(pass.overwrite.count_ones());
                    }
                    for w in p.plan.passes.windows(2) {
                        if w[0].targets == w[1].targets {
                            let c = (w[0].end.code() as usize).min(PN_RG_CAUSES - 1);
                            self.updates.same_targets[c] += 1;
                        }
                    }
                }
                if self.spare_pending.len() < 16 {
                    p.deferred = None;
                    p.replan = None;
                    p.cond_only = None;
                    p.outcomes.clear();
                    p.observed.clear();
                    self.spare_pending.push(p);
                }
            }
        }
    }

    fn forget_program(&mut self, key: u64) {
        self.programs.forget(key);
        for q in self.queues.values_mut() {
            q.forget_program(key);
        }
    }

    fn forget_queue(&mut self, queue: u64) {
        self.queues.remove(&queue);
    }

    pub(crate) fn note_plan_ask(&mut self, found: bool) {
        self.plan_asks[usize::from(!found)] += 1;
    }

    /// Rule L7: a pass begin with the aspects `present`, what the plan said the stretch from it
    /// does (else why it could not) and the aspects it let store NONE.
    pub(crate) fn note_ds(&mut self, present: u32, uses: Result<u8, usize>, none: u32) {
        let u = &mut self.updates;
        u.l7_asked += 1;
        if let Err(why) = uses {
            u.l7_unplanned[why] += 1;
        }
        let uses = uses.ok();
        u.l7_depth += u64::from(none & PN_RG_DS_DEPTH != 0);
        u.l7_stencil += u64::from(none & PN_RG_DS_STENCIL != 0);
        u.l7_untouched +=
            u64::from(none == present && uses.is_some_and(|x| x & ds_bits(present) == 0));
        self.ds_open = (present != 0).then_some((present, none));
    }

    pub(crate) fn snapshot(&self) -> Snapshot {
        Snapshot {
            stats: self.stats,
            uncertain_why: self.uncertain_why,
            barriers: self.barriers,
            policy: self.policy,
            updates: self.updates,
            plan_asks: self.plan_asks,
        }
    }

    /// Rule L7: what the stretch from op `at` of `sub` does to its depth target
    /// (`SkeletonPlan::ds_uses_at`), also before a deferred plan is made; else why not
    /// (`L7_NO_PLAN_NAMES`). Sound under `DM_VK_RC_GPU` because `ds_marks()` treats every
    /// conditional draw and clear as executed.
    pub(crate) fn ds_uses_at(&self, sub: u64, at: u32) -> Result<u8, usize> {
        let Some(Current::Planned(p)) = self.open.get(&sub) else {
            return Err(0);
        };
        if p.uncertain_hard != 0 {
            return Err(1);
        }
        if (p.deferred.is_some() || p.cond_only.is_some()) && !p.early {
            return Err(2);
        }
        p.plan.ds_uses_at(at).ok_or(3)
    }

    /// Rule L8 (`SkeletonPlan::l8_dc_at`) for a pass begun at op `at` of `sub`, including in
    /// `MARKS_ONLY` mode, early conditional plans, and submissions under `DM_VK_RC_GPU` (including
    /// when `COND_GPU` carries from the previous submission).
    pub(crate) fn l8_dc_at(&self, sub: u64, at: u32) -> Option<(u32, u32)> {
        let Some(Current::Planned(p)) = self.open.get(&sub) else {
            return None;
        };
        if p.uncertain_hard != 0 || ((p.deferred.is_some() || p.cond_only.is_some()) && !p.early) {
            return None;
        }
        p.plan.l8_dc_at(at)
    }

    /// Rule L6 (`SkeletonPlan::l6_at`) for a pass begun at op `at` of `sub`.
    /// Works in `MARKS_ONLY` mode, early conditional plans, and under `DM_VK_RC_GPU`
    /// (`lower_one` already excludes any draw under `RenderCond::Unknown`).
    pub(crate) fn l6_at(&self, sub: u64, at: u32) -> Option<L6Mark> {
        let Some(Current::Planned(p)) = self.open.get(&sub) else {
            return None;
        };
        if p.uncertain_hard != 0 || ((p.deferred.is_some() || p.cond_only.is_some()) && !p.early) {
            return None;
        }
        p.plan.l6_at(at)
    }

    /// Rule B3 (`SkeletonPlan::quiet_at`) for a pass begun at op `at` of `sub`; with `early`
    /// (`PN_RG_RULE_B3_EARLY`) also before a deferred plan is made, from the marks; with
    /// `targets` (`PN_RG_RULE_B3_TARGETS`) from the draws on its targets only
    /// (`SkeletonPlan::quiet_on_targets`). Sound under `DM_VK_RC_GPU` because every conditional
    /// draw is treated as executed.
    pub(crate) fn quiet_at(&mut self, sub: u64, at: u32, early: bool, targets: bool) -> bool {
        let Some(Current::Planned(p)) = self.open.get(&sub) else {
            return false;
        };
        if p.uncertain_hard != 0
            || ((p.deferred.is_some() || p.cond_only.is_some()) && !(early && p.early))
        {
            return false;
        }
        let quiet = if targets {
            p.plan.quiet_on_targets(at)
        } else {
            p.plan.quiet_at(at)
        };
        if p.deferred.is_some() || p.cond_only.is_some() {
            self.updates.b3_early[usize::from(quiet)] += 1;
        }
        quiet
    }

    pub(crate) fn plan_of(&self, sub: u64) -> Option<&SkeletonPlan> {
        match self.open.get(&sub) {
            Some(Current::Planned(p))
                if !p.marks_only
                    && p.uncertain == 0
                    && !p.gpu_cond
                    && p.deferred.is_none()
                    && p.cond_only.is_none() =>
            {
                Some(&p.plan)
            }
            _ => None,
        }
    }
}

fn publish(h: &PnRenderGraph, s: Snapshot) {
    let mut g = h
        .shadow_snapshot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *g = s;
}

// ---------------------------------------------------------------------------------------------
// Exported functions. Replay thread only (except `pn_rg_shadow_stats`); panics poison.
// ---------------------------------------------------------------------------------------------

/// Lowers and plans submission `sub` (a key unique while it is open, such as its fence) for `queue`
/// (the replay's queue serial). Returns 0, -1 on bad arguments (null or misaligned pointers, a
/// missing callback), a poisoned instance or a foreign thread, -2 when the records could not be
/// lowered. A submission still open under the same key is closed first; after a failed submit its
/// ends and done are absorbed.
///
/// # Safety
/// `rg` from `pn_rg_create` or null; `handles` valid for `n`; `hooks` and `switches` valid; the
/// callbacks and the memory they hand out valid during this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_shadow_submit(
    rg: *mut PnRenderGraph,
    queue: u64,
    sub: u64,
    handles: *const u64,
    n: u32,
    hooks: *const PnRgShadowHooks,
    switches: *const PnRgShadowSwitches,
) -> i32 {
    // SAFETY: the caller guarantees `rg` is live or null.
    let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) else {
        return -1;
    };
    let ok_ptr = |p: *const u8, align: usize| !p.is_null() && (p as usize) % align == 0;
    let args_ok = ok_ptr(hooks.cast(), align_of::<PnRgShadowHooks>())
        && ok_ptr(switches.cast(), align_of::<PnRgShadowSwitches>())
        && (n == 0 || ok_ptr(handles.cast(), align_of::<u64>()));
    // SAFETY: when `args_ok`, the pointer is non-null and aligned; validity per the contract.
    let tf_pass = args_ok && unsafe { (*switches).tf_pass };
    // SAFETY: as above.
    let parsed = args_ok.then(|| unsafe {
        (
            Hooks::from_raw(&*hooks),
            SkeletonConfig::from(&*switches),
            MdiGpu {
                kinds: (*switches).mdi_kinds,
                max_draws: (*switches).mdi_max_draws,
            },
            if n == 0 {
                &[][..]
            } else {
                std::slice::from_raw_parts(handles, n as usize)
            },
        )
    });
    let r = inner.guarded(|g| {
        g.shadow.no_compare = g.rules() & PN_RG_RULE_NO_COMPARE != 0;
        g.shadow.marks_only = g.shadow.no_compare
            && g.rules() & PN_RG_RULE_MARKS_ONLY != 0
            && g.rules() & PN_RG_RULE_L1_DISCARD == 0;
        g.shadow.queues_unseen = g.rules() & PN_RG_RULE_QUEUES_UNSEEN != 0;
        g.shadow.l6 = g.rules() & PN_RG_RULE_L6_OVERWRITE != 0;
        g.shadow.l2_clear = g.rules() & PN_RG_RULE_L2_CLEAR != 0;
        g.shadow.serial_keep = g.rules() & PN_RG_RULE_RT_SERIAL_KEEP != 0;
        g.shadow.tf_pass = tf_pass;
        g.shadow.start(sub);
        match parsed {
            Some((Some(hooks), mut cfg, mdi, handles)) => {
                // rule L2 changes only where queued clears go, never where passes end
                cfg.absorb_clears = g.rules() & PN_RG_RULE_L2_CLEAR != 0;
                cfg.clear_keep = g.rules() & PN_RG_RULE_CLEAR_KEEP != 0;
                // would the HAL's split policy split as the replay's switches do?
                let pol = SkeletonConfig::for_policy(&g.policy());
                let same = (pol.chunk_draws, pol.chunk_pass_draws, pol.max_parts)
                    == (cfg.chunk_draws, cfg.chunk_pass_draws, cfg.max_parts);
                g.shadow.policy[usize::from(!same)] += 1;
                // SAFETY: the callbacks and their memory are valid during this call.
                unsafe { g.shadow.submit(queue, sub, handles, &hooks, cfg, mdi) };
                if matches!(g.shadow.open.get(&sub), Some(Current::Failed)) {
                    -2
                } else {
                    0
                }
            }
            _ => {
                g.shadow.fail(sub);
                -1
            }
        }
    });
    r.unwrap_or(-1)
}

/// A pass of submission `sub` ended in the replay: `op_seq` is the index of the record being
/// replayed (records walked before it in this submission, JUMP / CALL / END not counted, kept
/// across park and resume; `n` after the last record), and `fallback_bits` its `PN_RG_END_*` cause
/// in the low byte. Call only when a pass was open.
///
/// # Safety
/// `rg` from `pn_rg_create` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_shadow_end(
    rg: *mut PnRenderGraph,
    sub: u64,
    op_seq: u32,
    fallback_bits: u32,
) {
    // SAFETY: the caller guarantees `rg` is live or null.
    if let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) {
        let _ = inner.guarded(|g| g.shadow.end(sub, op_seq, fallback_bits));
    }
}

/// The replay decided a render condition of submission `sub` from memory (`OP_RENDER_COND` mode 0
/// or 1): `outcome` bit 0 = its draws run, bit 1 = its clears run, bit 2 = the GPU decides the
/// draws (`DM_VK_RC_GPU`; the submission is then not compared). Call once per such record, in
/// record order, only for a compared submission.
///
/// # Safety
/// `rg` from `pn_rg_create` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_shadow_cond(rg: *mut PnRenderGraph, sub: u64, outcome: u32) {
    // SAFETY: the caller guarantees `rg` is live or null.
    if let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) {
        let _ = inner.guarded(|g| g.shadow.cond(sub, (outcome & 7) as u8));
    }
}

/// Submission `sub` is finally committed (not a partial commit at a park): compare, count and
/// publish the counters.
///
/// # Safety
/// `rg` from `pn_rg_create` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_shadow_done(rg: *mut PnRenderGraph, sub: u64) {
    // SAFETY: the caller guarantees `rg` is live or null.
    let Some(h) = (unsafe { rg.as_ref() }) else {
        return;
    };
    // SAFETY: calls do not nest.
    if let Some(inner) = unsafe { h.enter() } {
        if let Some(s) = inner.guarded(|g| {
            g.shadow.done(sub);
            g.shadow.snapshot()
        }) {
            publish(h, s);
        }
    }
}

/// The replay dropped a finalized program from every queue's bindings (`vka_rp_prog_forget`).
///
/// # Safety
/// `rg` from `pn_rg_create` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_shadow_forget_program(rg: *mut PnRenderGraph, key: u64) {
    // SAFETY: the caller guarantees `rg` is live or null.
    if let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) {
        let _ = inner.guarded(|g| g.shadow.forget_program(key));
    }
}

/// The replay forgot a queue (`vka_rp_queue_forget`).
///
/// # Safety
/// `rg` from `pn_rg_create` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_shadow_forget_queue(rg: *mut PnRenderGraph, queue: u64) {
    // SAFETY: the caller guarantees `rg` is live or null.
    if let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) {
        let _ = inner.guarded(|g| g.shadow.forget_queue(queue));
    }
}

/// The counters as of the last finished submission. Any thread may call this; it does not touch
/// the replay thread's state (and does not count as a foreign call). Calling it while another
/// thread destroys the instance is the caller's race. After the instance is poisoned the counters
/// stop being published; `pn_rg_stats` reports the poisoning.
///
/// # Safety
/// `rg` from `pn_rg_create` or null; `out` null or writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_shadow_stats(rg: *mut PnRenderGraph, out: *mut PnRgShadowStats) {
    if out.is_null() || !out.is_aligned() {
        return;
    }
    // SAFETY: the caller guarantees `rg` is live or null; only the mutex-guarded snapshot is read.
    let s = unsafe { snapshot(rg) }.stats;
    // SAFETY: checked non-null and aligned.
    unsafe { *out = s };
}

/// # Safety
/// `rg` from `pn_rg_create` or null.
unsafe fn snapshot(rg: *mut PnRenderGraph) -> Snapshot {
    // SAFETY: the caller guarantees `rg` is live or null; only the mutex-guarded snapshot is read.
    match unsafe { rg.as_ref() } {
        Some(h) => *h
            .shadow_snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        None => Snapshot::default(),
    }
}

fn cause_name(i: usize) -> &'static str {
    match i {
        0 => "unknown",
        1 => "targets",
        2 => "barrier",
        3 => "work",
        4 => "clear",
        5 => "ub",
        6 => "split_between",
        7 => "split_in_pass",
        8 => "submission",
        9 => "dup_slot",
        15 => "color_feedback",
        16 => "bar_hazard",
        17 => "ub_hazard",
        18 => "depth",
        19 => "image_prep",
        20 => "color_store",
        21 => "area",
        22 => "res_scale",
        23 => "bc_alias",
        24 => "mesh",
        25 => "tf",
        26 => "query",
        27 => "gpu_profile",
        28 => "debug",
        29 => "dispatch",
        30 => "title_quirk",
        31 => "gate",
        _ => "?",
    }
}

fn append_cause_list(out: &mut String, label: &str, counts: &[u64; PN_RG_CAUSES]) {
    let mut first = true;
    for (i, &c) in counts.iter().enumerate() {
        if c == 0 {
            continue;
        }
        if first {
            out.push_str("; ");
            out.push_str(label);
            out.push(' ');
            first = false;
        } else {
            out.push_str(", ");
        }
        use std::fmt::Write;
        let _ = write!(out, "{}={}", cause_name(i), c);
    }
}

/// Formats `pn_rg_shadow_stats` (totals + non-zero per-cause breakdowns) into `buf` as a
/// NUL-terminated C string, cut to fit. Returns the byte length written (excluding NUL), or 0 on a
/// null `buf`, `len == 0` or a panic; a null `rg` gives the line of zero counts.
///
/// # Safety
/// `rg` from `pn_rg_create` or null; `buf` valid for `len` bytes when `len > 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_shadow_summary(
    rg: *mut PnRenderGraph,
    buf: *mut std::ffi::c_char,
    len: usize,
) -> usize {
    if buf.is_null() || len == 0 {
        return 0;
    }
    // SAFETY: as this function's contract; a panic must not cross the C boundary.
    catch_unwind(AssertUnwindSafe(|| unsafe { shadow_summary(rg, buf, len) })).unwrap_or(0)
}

/// # Safety
/// As `pn_rg_shadow_summary`, with `buf` non-null and `len > 0`.
unsafe fn shadow_summary(rg: *mut PnRenderGraph, buf: *mut std::ffi::c_char, len: usize) -> usize {
    // SAFETY: as this function's contract.
    let Snapshot {
        stats: s,
        uncertain_why,
        barriers,
        policy,
        updates,
        plan_asks,
    } = unsafe { snapshot(rg) };
    let m: u64 = s.matched.iter().sum();
    let w: u64 = s.wrong_cause.iter().sum();
    let r: u64 = s.runtime.iter().sum();
    let x: u64 = s.missed.iter().sum();
    let e: u64 = s.extra.iter().sum();
    let mut text = format!(
        "{} submissions ({} uncertain, {} failed, {} unpaired, {} dropped, {} queue_resets, {} other), \
         pass ends matched {}, wrong_cause {}, runtime {}, missed {}, extra {}",
        s.submissions,
        s.uncertain,
        s.failed,
        s.unpaired,
        s.dropped,
        s.queue_resets,
        s.other,
        m,
        w,
        r,
        x,
        e
    );
    if s.uncertain != 0 {
        use std::fmt::Write;
        text.push_str("; uncertain ");
        let why = UNCERTAIN_NAMES
            .iter()
            .zip(uncertain_why)
            .filter(|&(_, n)| n != 0);
        for (i, (name, n)) in why.enumerate() {
            let _ = write!(text, "{}{name}={n}", if i == 0 { "" } else { ", " });
        }
    }
    append_cause_list(&mut text, "matched", &s.matched);
    append_cause_list(&mut text, "wrong", &s.wrong_cause);
    append_cause_list(&mut text, "wrong_plan", &s.wrong_planned);
    append_cause_list(&mut text, "runtime", &s.runtime);
    append_cause_list(&mut text, "missed", &s.missed);
    append_cause_list(&mut text, "extra", &s.extra);
    if policy != [0, 0] {
        use std::fmt::Write;
        let _ = write!(
            text,
            "; split policy as the HAL's {}, other {}",
            policy[0], policy[1]
        );
    }
    if barriers != EndBarrierStats::default() {
        use std::fmt::Write;
        let _ = write!(
            text,
            "; end barriers matched {}, depth differs {}, shader writes differ {}",
            barriers.matched, barriers.depth_differs, barriers.shader_differs
        );
    }
    if updates.in_pass != 0 {
        use std::fmt::Write;
        let _ = write!(
            text,
            "; inline updates in passes {}, hoistable {}, ub_hazard ends hoisting avoids {}",
            updates.in_pass, updates.hoistable, updates.hazards_avoided
        );
    }
    append_cause_list(&mut text, "same-target next pass", &updates.same_targets);
    if plan_asks != [0, 0] {
        use std::fmt::Write;
        let _ = write!(
            text,
            "; pass begins asked of the plan {}, planned there {}",
            plan_asks[0] + plan_asks[1],
            plan_asks[0]
        );
    }
    if updates.l6_passes != 0 {
        use std::fmt::Write;
        let _ = write!(
            text,
            "; L6 candidate passes {} ({} colour slots)",
            updates.l6_passes, updates.l6_slots
        );
    }
    let l6 = crate::overwrite::l6_stats();
    if l6.candidates != 0 || l6.completed != 0 || l6.refused != 0 || l6.proved != 0 {
        use std::fmt::Write;
        let _ = write!(
            text,
            "; L6 proofs {} (candidates {}, dont_care {}, measured {}, rechecked {}, completed {}, unavailable {}, refused {}, stale_gen {})",
            l6.proved,
            l6.candidates,
            l6.dont_care,
            l6.measured,
            l6.rechecked,
            l6.completed,
            l6.unavailable,
            l6.refused,
            l6.stale_gen
        );
    }
    if updates.l7_asked != 0 {
        use std::fmt::Write;
        let _ = write!(
            text,
            "; L7 depth/stencil pass begins {} (no plan {}{}), store NONE depth {} stencil {}, \
             untouched {}, written though NONE {}",
            updates.l7_asked,
            updates.l7_unplanned.iter().sum::<u64>(),
            L7_NO_PLAN_NAMES
                .iter()
                .zip(updates.l7_unplanned)
                .filter(|&(_, n)| n != 0)
                .map(|(name, n)| format!(": {name} {n}"))
                .collect::<String>(),
            updates.l7_depth,
            updates.l7_stencil,
            updates.l7_untouched,
            updates.l7_wrote
        );
    }
    if updates.b3_early != [0, 0] {
        use std::fmt::Write;
        let _ = write!(
            text,
            "; B3 pass begins before render conditions resolve {}, quiet {}",
            updates.b3_early[0] + updates.b3_early[1],
            updates.b3_early[1]
        );
    }
    if updates.tiled_cache != 0 {
        use std::fmt::Write;
        let _ = write!(text, "; tiled cache ops {}", updates.tiled_cache);
    }
    let bytes = text.as_bytes();
    let n = bytes.len().min(len - 1);
    // SAFETY: `buf` is valid for `len` bytes (`n < len`).
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf.cast::<u8>(), n);
        *buf.add(n) = 0;
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abi::{
        PN_RG_END_DEPTH, PN_RG_END_TARGETS, PN_RG_END_UB_HAZARD, PN_RG_END_WORK,
        PN_RG_RULE_B3_EARLY, PN_RG_RULE_B3_END_NARROW, PN_RG_RULE_B3_TARGETS,
        PN_RG_RULE_L7_DS_NONE, PN_RG_RULE_L8_DEAD_STORE, PN_RG_RULE_NO_COMPARE, PnRgConfig,
        PnRgQueuedClear, PnRgStatsV1, pn_rg_abi_version, pn_rg_create, pn_rg_destroy,
        pn_rg_plan_dead_store, pn_rg_plan_ds, pn_rg_plan_fold, pn_rg_plan_pass_count,
        pn_rg_plan_quiet, pn_rg_stats,
    };
    use rt_ir::{
        OP_BIND_PROGRAM, OP_BIND_STATE, OP_CLEAR_COLOR, OP_CLEAR_DS, OP_DISCARD, OP_DISPATCH,
        OP_DRAW, OP_END, OP_RENDER_COND, OP_SCISSOR, OP_SET_RT, OP_TF_STATE, PBindProgram,
        PBindState, PClearColor, PClearDs, PDiscard, PRenderCond, PScissor,
    };

    struct World {
        segs: HashMap<u64, Vec<u8>>,
    }

    unsafe extern "C" fn seg_cb(ctx: *mut c_void, h: u64, len: *mut usize) -> *const u8 {
        let w = unsafe { &*(ctx as *const World) };
        match w.segs.get(&h) {
            Some(v) => {
                unsafe { *len = v.len() };
                v.as_ptr()
            }
            None => std::ptr::null(),
        }
    }

    unsafe extern "C" fn targets_cb(_ctx: *mut c_void, rt: *const c_void, out: *mut PnRgTargets) {
        let rt = unsafe { &*(rt as *const PSetRt) };
        let out = unsafe { &mut *out };
        out.n_colors = rt.n.clamp(0, 8) as u8;
        out.width = 1280;
        out.height = 720;
        out.layers = 1;
        if rt.color[0] != 0 {
            out.colors[0] = PnRgAttachment {
                serial: rt.color[0],
                view: 1,
                width: 1280,
                height: 720,
                layers: 1,
                channels: 0xf,
                present: true,
            };
        }
    }

    unsafe extern "C" fn bind_cb(
        _ctx: *mut c_void,
        prog: u64,
        stages: u32,
        out: *mut PnRgProgramFacts,
    ) -> u32 {
        unsafe {
            *out = PnRgProgramFacts {
                key: prog,
                writing_stages: 0,
                tf_capture: false,
                bound: prog != 0,
                known: true,
                ..Default::default()
            }
        };
        stages
    }

    fn rec(op: u32, payload: &[u8]) -> Vec<u8> {
        let size = (8 + payload.len()).div_ceil(8) * 8;
        let mut v = Vec::with_capacity(size);
        v.extend_from_slice(&op.to_le_bytes());
        v.extend_from_slice(&(size as u32).to_le_bytes());
        v.extend_from_slice(payload);
        v.resize(size, 0);
        v
    }

    fn set_rt(color: u64) -> Vec<u8> {
        // SAFETY: all-zero is a valid payload.
        let mut p: PSetRt = unsafe { std::mem::zeroed() };
        p.n = 1;
        p.color[0] = color;
        // SAFETY: plain-data payload with zeroed padding.
        let b = unsafe {
            std::slice::from_raw_parts((&p as *const PSetRt).cast::<u8>(), size_of::<PSetRt>())
        };
        rec(OP_SET_RT, b)
    }

    fn draw() -> Vec<u8> {
        rec(OP_DRAW, &[0u8; 64])
    }

    /// A render condition decided from memory (mode 0: draw if equal).
    fn render_cond() -> Vec<u8> {
        // SAFETY: all-zero is a valid payload.
        let p: PRenderCond = unsafe { std::mem::zeroed() };
        // SAFETY: plain-data payload with zeroed padding.
        let b = unsafe {
            std::slice::from_raw_parts(
                (&p as *const PRenderCond).cast::<u8>(),
                size_of::<PRenderCond>(),
            )
        };
        rec(OP_RENDER_COND, b)
    }

    fn world(parts: &[Vec<u8>]) -> World {
        let mut seg: Vec<u8> = parts.concat();
        seg.extend(rec(OP_END, &[]));
        World {
            segs: HashMap::from([(0x1000u64, seg)]),
        }
    }

    fn hooks(w: &World) -> PnRgShadowHooks {
        PnRgShadowHooks {
            ctx: (w as *const World).cast_mut().cast(),
            segment: Some(seg_cb),
            targets: Some(targets_cb),
            bind: Some(bind_cb),
            program: None,
            captures: None,
        }
    }

    fn switches() -> PnRgShadowSwitches {
        PnRgShadowSwitches {
            chunk_draws: 150,
            chunk_pass_draws: 150,
            max_parts: 32,
            pass_keep: true,
            bar_keep: true,
            pass_clears: true,
            mdi_kinds: 3,
            mdi_max_draws: 1024,
            chunk_first_draws: 0,
            tf_pass: false,
        }
    }

    fn create() -> *mut PnRenderGraph {
        let cfg = PnRgConfig {
            abi_version: pn_rg_abi_version(),
            ..Default::default()
        };
        let rg = unsafe { pn_rg_create(&cfg) };
        assert!(!rg.is_null());
        rg
    }

    /// The tests submit one submission at a time under key 1 unless they say otherwise.
    const S1: u64 = 1;

    fn submit_as(rg: *mut PnRenderGraph, queue: u64, sub: u64, w: &World) -> i32 {
        let h = hooks(w);
        let s = switches();
        let handles = [0x1000u64];
        unsafe { pn_rg_shadow_submit(rg, queue, sub, handles.as_ptr(), 1, &h, &s) }
    }

    fn submit(rg: *mut PnRenderGraph, queue: u64, w: &World) -> i32 {
        submit_as(rg, queue, S1, w)
    }

    fn end_as(rg: *mut PnRenderGraph, sub: u64, at: u32, cause: u32) {
        unsafe { pn_rg_shadow_end(rg, sub, at, cause) };
    }

    fn end(rg: *mut PnRenderGraph, at: u32, cause: u32) {
        end_as(rg, S1, at, cause);
    }

    fn done_as(rg: *mut PnRenderGraph, sub: u64) {
        unsafe { pn_rg_shadow_done(rg, sub) };
    }

    fn done(rg: *mut PnRenderGraph) {
        done_as(rg, S1);
    }

    fn summary(rg: *mut PnRenderGraph) -> String {
        let mut buf = [0 as std::ffi::c_char; 1024];
        let n = unsafe { pn_rg_shadow_summary(rg, buf.as_mut_ptr(), buf.len()) };
        assert!(n > 0 && n < buf.len());
        unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    }

    fn stats(rg: *mut PnRenderGraph) -> PnRgShadowStats {
        let mut s = PnRgShadowStats::default();
        unsafe { pn_rg_shadow_stats(rg, &mut s) };
        s
    }

    const SUB: u32 = PN_RG_END_SUBMISSION;

    #[test]
    fn gpu_render_condition_preserves_l8_depth_dont_care_outside_block() {
        let cfg = PnRgConfig {
            abi_version: pn_rg_abi_version(),
            rule_mask: crate::PN_RG_RULES_DEFAULT,
            ..Default::default()
        };
        let rg = unsafe { pn_rg_create(&cfg) };
        assert!(!rg.is_null());
        unsafe extern "C" fn ds_targets_cb(
            _ctx: *mut c_void,
            rec: *const c_void,
            out: *mut PnRgTargets,
        ) {
            let p = unsafe { &*rec.cast::<PSetRt>() };
            let mut t = PnRgTargets {
                n_colors: p.n.max(0) as u8,
                depth_aspect: p.depth != 0,
                ..Default::default()
            };
            for i in 0..t.n_colors as usize {
                t.colors[i] = PnRgAttachment {
                    serial: p.color[i],
                    view: 0,
                    width: 64,
                    height: 64,
                    layers: 1,
                    channels: 0xf,
                    present: p.color[i] != 0,
                };
            }
            if p.depth != 0 {
                t.depth = PnRgAttachment {
                    serial: p.depth,
                    view: 0,
                    width: 64,
                    height: 64,
                    layers: 1,
                    channels: 1,
                    present: true,
                };
            }
            unsafe { *out = t };
        }
        unsafe extern "C" fn safe_bind_cb(
            _ctx: *mut c_void,
            prog: u64,
            stages: u32,
            out: *mut PnRgProgramFacts,
        ) -> u32 {
            unsafe {
                *out = PnRgProgramFacts {
                    key: prog,
                    bound: prog != 0,
                    known: true,
                    facts_known: true,
                    img_read_free: true,
                    ..Default::default()
                };
            }
            stages
        }
        let set_rt_ds = |color: u64, depth: u64| -> Vec<u8> {
            let mut p: PSetRt = unsafe { std::mem::zeroed() };
            p.n = 1;
            p.color[0] = color;
            p.depth = depth;
            let b = unsafe {
                std::slice::from_raw_parts((&p as *const PSetRt).cast::<u8>(), size_of::<PSetRt>())
            };
            rec(OP_SET_RT, b)
        };
        let bind_prog = |prog: u64| -> Vec<u8> {
            let mut p: PBindProgram = unsafe { std::mem::zeroed() };
            p.prog = prog;
            p.stages = 0x3;
            let b = unsafe {
                std::slice::from_raw_parts(
                    (&p as *const PBindProgram).cast::<u8>(),
                    size_of::<PBindProgram>(),
                )
            };
            rec(OP_BIND_PROGRAM, b)
        };
        let clear_depth = || -> Vec<u8> {
            let mut p: PClearDs = unsafe { std::mem::zeroed() };
            p.depth_mask = 1;
            p.depth = 1.0;
            let b = unsafe {
                std::slice::from_raw_parts(
                    (&p as *const PClearDs).cast::<u8>(),
                    size_of::<PClearDs>(),
                )
            };
            rec(OP_CLEAR_DS, b)
        };
        // 0 set_rt(1, d=2), 1 bind_prog(1), 2 draw (before GPU cond),
        // 3 set_rt(3, d=2), 4 clear_depth (separate pass, unconditional, full area -> kills draw 2's depth store),
        // 5 render_cond (GPU-predicated), 6 draw (under GPU cond).
        let w = world(&[
            set_rt_ds(1, 2),
            bind_prog(1),
            draw(),
            set_rt_ds(3, 2),
            clear_depth(),
            render_cond(),
            draw(),
        ]);
        let h = PnRgShadowHooks {
            ctx: (&w as *const World).cast_mut().cast(),
            segment: Some(seg_cb),
            targets: Some(ds_targets_cb),
            bind: Some(safe_bind_cb),
            program: None,
            captures: None,
        };
        let s = switches();
        assert_eq!(
            unsafe { pn_rg_shadow_submit(rg, 9, S1, [0x1000u64].as_ptr(), 1, &h, &s) },
            0
        );
        // Report GPU-predicated condition (bit 2 = COND_GPU).
        unsafe { pn_rg_shadow_cond(rg, S1, 0b111) };
        let mut ops = crate::PnRgPassOps::default();
        unsafe {
            crate::pn_rg_pass_ops(rg, S1, 2, PN_RG_DS_DEPTH, 0, 64, 64, 1, 0, false, &mut ops);
        }
        assert_eq!(
            ops.l8_ds_dc & PN_RG_DS_DEPTH,
            PN_RG_DS_DEPTH,
            "DM_VK_RC_GPU must not kill L8 depth store_dont_care outside the conditional block"
        );
        // Draw inside the GPU-predicated block must NOT receive a dead-store mark.
        let mut cond_ops = crate::PnRgPassOps::default();
        unsafe {
            crate::pn_rg_pass_ops(
                rg,
                S1,
                6,
                PN_RG_DS_DEPTH,
                0,
                64,
                64,
                1,
                0,
                false,
                &mut cond_ops,
            );
        }
        assert_eq!(cond_ops.l8_ds_dc, 0);
        // Shadow comparison still marks the submission uncertain for reporting.
        done(rg);
        assert_eq!(stats(rg).uncertain, 1);
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn gpu_render_condition_preserves_l7_b3_and_carried_cond_gpu() {
        unsafe extern "C" fn ds_targets_cb(
            _ctx: *mut c_void,
            rt: *const c_void,
            out: *mut PnRgTargets,
        ) {
            let p = unsafe { &*(rt as *const PSetRt) };
            let mut t = PnRgTargets {
                n_colors: p.n.clamp(0, 8) as u8,
                width: 64,
                height: 64,
                layers: 1,
                depth_aspect: p.depth != 0,
                ..Default::default()
            };
            for i in 0..t.n_colors as usize {
                t.colors[i] = PnRgAttachment {
                    serial: p.color[i],
                    width: 64,
                    height: 64,
                    layers: 1,
                    channels: 0xf,
                    present: p.color[i] != 0,
                    ..Default::default()
                };
            }
            if p.depth != 0 {
                t.depth = PnRgAttachment {
                    serial: p.depth,
                    width: 64,
                    height: 64,
                    layers: 1,
                    channels: 1,
                    present: true,
                    ..Default::default()
                };
            }
            unsafe { *out = t };
        }
        unsafe extern "C" fn quiet_bind_cb(
            _ctx: *mut c_void,
            prog: u64,
            stages: u32,
            out: *mut PnRgProgramFacts,
        ) -> u32 {
            unsafe {
                *out = PnRgProgramFacts {
                    key: prog,
                    bound: prog != 0,
                    known: true,
                    facts_known: true,
                    pre_frag_quiet: true,
                    img_read_free: true,
                    ..Default::default()
                };
            }
            stages
        }
        let set_rt_ds = |color: u64, depth: u64| {
            let mut p: PSetRt = unsafe { std::mem::zeroed() };
            p.n = 1;
            p.color[0] = color;
            p.depth = depth;
            let b = unsafe {
                std::slice::from_raw_parts((&p as *const PSetRt).cast::<u8>(), size_of::<PSetRt>())
            };
            rec(OP_SET_RT, b)
        };
        let ds_ro = {
            let mut st: PBindState = unsafe { std::mem::zeroed() };
            st.kind = 5;
            st.bytes[0] = 1; // depth test only
            let b = unsafe {
                std::slice::from_raw_parts(
                    (&st as *const PBindState).cast::<u8>(),
                    size_of::<PBindState>(),
                )
            };
            rec(OP_BIND_STATE, b)
        };
        let clear_ds = {
            let mut p: PClearDs = unsafe { std::mem::zeroed() };
            p.depth_mask = 1;
            p.depth = 1.0;
            let b = unsafe {
                std::slice::from_raw_parts(
                    (&p as *const PClearDs).cast::<u8>(),
                    size_of::<PClearDs>(),
                )
            };
            rec(OP_CLEAR_DS, b)
        };
        let cfg = PnRgConfig {
            abi_version: pn_rg_abi_version(),
            rule_mask: PN_RG_RULE_L7_DS_NONE
                | PN_RG_RULE_L8_DEAD_STORE
                | PN_RG_RULE_B3_END_NARROW
                | PN_RG_RULE_B3_EARLY
                | PN_RG_RULE_B3_TARGETS,
            ..Default::default()
        };
        let rg = unsafe { pn_rg_create(&cfg) };
        let s = switches();

        // Sub 1: starts with render_cond(0) reported as COND_GPU and leaves it in force.
        let w1 = world(&[set_rt_ds(1, 2), ds_ro.clone(), render_cond(), draw()]);
        let h1 = PnRgShadowHooks {
            ctx: (&w1 as *const World).cast_mut().cast(),
            segment: Some(seg_cb),
            targets: Some(ds_targets_cb),
            bind: Some(quiet_bind_cb),
            program: None,
            captures: None,
        };
        assert_eq!(
            unsafe { pn_rg_shadow_submit(rg, 9, S1, [0x1000u64].as_ptr(), 1, &h1, &s) },
            0
        );
        unsafe { pn_rg_shadow_cond(rg, S1, 0b111) };
        let mut ops1 = crate::PnRgPassOps::default();
        unsafe {
            crate::pn_rg_pass_ops(rg, S1, 3, PN_RG_DS_DEPTH, 0, 64, 64, 1, 0, false, &mut ops1);
        }
        assert_eq!(ops1.ds_none, PN_RG_DS_DEPTH, "L7 preserved under COND_GPU");
        assert!(
            unsafe { pn_rg_plan_quiet(rg, S1, 3) },
            "B3 preserved under COND_GPU"
        );
        unsafe { pn_rg_shadow_done(rg, S1) };
        assert_eq!(stats(rg).uncertain, 1);

        // Sub 2: inherits carried COND_GPU; L7/L8/B3 still work while shadow stays uncertain.
        let end_rc = {
            let mut p: PRenderCond = unsafe { std::mem::zeroed() };
            p.mode = 2;
            let b = unsafe {
                std::slice::from_raw_parts(
                    (&p as *const PRenderCond).cast::<u8>(),
                    size_of::<PRenderCond>(),
                )
            };
            rec(OP_RENDER_COND, b)
        };
        let w2 = world(&[
            set_rt_ds(1, 2),  // 0
            ds_ro.clone(),    // 1
            draw(),           // 2: under carried COND_GPU
            end_rc.clone(),   // 3: unconditional again
            set_rt_ds(3, 2),  // 4
            clear_ds.clone(), // 5: unconditional full depth clear
        ]);
        let h2 = PnRgShadowHooks {
            ctx: (&w2 as *const World).cast_mut().cast(),
            segment: Some(seg_cb),
            targets: Some(ds_targets_cb),
            bind: Some(quiet_bind_cb),
            program: None,
            captures: None,
        };
        const S2: u64 = 2;
        assert_eq!(
            unsafe { pn_rg_shadow_submit(rg, 9, S2, [0x1000u64].as_ptr(), 1, &h2, &s) },
            0
        );
        let mut ops2 = crate::PnRgPassOps::default();
        unsafe {
            crate::pn_rg_pass_ops(rg, S2, 2, PN_RG_DS_DEPTH, 0, 64, 64, 1, 0, false, &mut ops2);
        }
        assert_eq!(
            ops2.ds_none, 0,
            "L7 conservatively unions clear_ds on same ds_key across colour targets"
        );
        assert_eq!(
            ops2.l8_ds_dc & PN_RG_DS_DEPTH,
            PN_RG_DS_DEPTH,
            "L8 survives carried COND_GPU"
        );
        assert!(
            unsafe { pn_rg_plan_quiet(rg, S2, 2) },
            "B3 survives carried COND_GPU"
        );
        assert_eq!(
            unsafe { pn_rg_plan_pass_count(rg, S2) },
            0,
            "plan_of stays hidden under carried COND_GPU"
        );
        unsafe { pn_rg_shadow_done(rg, S2) };
        assert_eq!(stats(rg).uncertain, 2);

        // Sub 2b: carried COND_GPU with a clear on a different depth target still lets L7 fire.
        let w2b = world(&[
            set_rt_ds(1, 2), // 0
            ds_ro,           // 1
            draw(),          // 2: under carried COND_GPU
            end_rc,          // 3: unconditional again
            set_rt_ds(3, 4), // 4: different depth target
            clear_ds,        // 5
        ]);
        let h2b = PnRgShadowHooks {
            ctx: (&w2b as *const World).cast_mut().cast(),
            segment: Some(seg_cb),
            targets: Some(ds_targets_cb),
            bind: Some(quiet_bind_cb),
            program: None,
            captures: None,
        };
        const S2B: u64 = 20;
        assert_eq!(
            unsafe { pn_rg_shadow_submit(rg, 9, S2B, [0x1000u64].as_ptr(), 1, &h2b, &s) },
            0
        );
        let mut ops2b = crate::PnRgPassOps::default();
        unsafe {
            crate::pn_rg_pass_ops(
                rg,
                S2B,
                2,
                PN_RG_DS_DEPTH,
                0,
                64,
                64,
                1,
                0,
                false,
                &mut ops2b,
            );
        }
        assert_eq!(
            ops2b.ds_none, PN_RG_DS_DEPTH,
            "L7 survives carried COND_GPU"
        );
        unsafe { pn_rg_shadow_done(rg, S2B) };

        // Sub 3: unreported render condition (uncertain_hard) MUST still disable L7/L8/B3.
        const S3: u64 = 3;
        let w3 = world(&[set_rt_ds(1, 2), render_cond(), draw()]);
        let h3 = PnRgShadowHooks {
            ctx: (&w3 as *const World).cast_mut().cast(),
            segment: Some(seg_cb),
            targets: Some(ds_targets_cb),
            bind: Some(quiet_bind_cb),
            program: None,
            captures: None,
        };
        assert_eq!(
            unsafe { pn_rg_shadow_submit(rg, 9, S3, [0x1000u64].as_ptr(), 1, &h3, &s) },
            0
        );
        // Report NO outcome for S3, finish S3 so queue cond_outcome is None.
        unsafe { pn_rg_shadow_done(rg, S3) };
        const S4: u64 = 4;
        assert_eq!(
            unsafe { pn_rg_shadow_submit(rg, 9, S4, [0x1000u64].as_ptr(), 1, &h2, &s) },
            0
        );
        let mut ops4 = crate::PnRgPassOps::default();
        unsafe {
            crate::pn_rg_pass_ops(rg, S4, 2, PN_RG_DS_DEPTH, 0, 64, 64, 1, 0, false, &mut ops4);
        }
        assert_eq!(ops4.ds_none, 0);
        assert_eq!(ops4.l8_ds_dc, 0);
        assert!(!unsafe { pn_rg_plan_quiet(rg, S4, 2) });
        unsafe { pn_rg_shadow_done(rg, S4) };
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn render_conditions_are_planned_with_the_replays_outcomes() {
        let rg = create();
        // 0 set_rt(1), 1 draw, 2 render condition, 3 set_rt(2), 4 draw under it, end at 5.
        let w = world(&[set_rt(1), draw(), render_cond(), set_rt(2), draw()]);
        // drawn: the draw under it ends the pass over 1
        assert_eq!(submit(rg, 7, &w), 0);
        unsafe { pn_rg_shadow_cond(rg, S1, 3) };
        end(rg, 4, PN_RG_END_TARGETS);
        end(rg, 5, SUB);
        done(rg);
        // the first draw runs under the condition still in force; the new one is skipped, so the
        // pass over 1 stays open to the end
        assert_eq!(submit(rg, 7, &w), 0);
        unsafe { pn_rg_shadow_cond(rg, S1, 0) };
        end(rg, 5, SUB);
        done(rg);
        let s = stats(rg);
        assert_eq!((s.submissions, s.uncertain), (2, 0));
        assert_eq!(s.matched[SUB as usize], 2);
        assert_eq!(s.matched[PN_RG_END_TARGETS as usize], 1);
        assert_eq!(
            s.missed.iter().sum::<u64>() + s.extra.iter().sum::<u64>(),
            0
        );
        // no outcome reported: it cannot be paired
        assert_eq!(submit(rg, 7, &w), 0);
        end(rg, 5, SUB);
        done(rg);
        assert_eq!(stats(rg).uncertain, 1);
        assert!(summary(rg).contains("; uncertain render_cond=1"));
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn marks_only_keeps_b3_and_skips_unneeded_passes() {
        let w = world(&[set_rt(1), draw()]);
        let marks = PN_RG_RULE_MARKS_ONLY | PN_RG_RULE_NO_COMPARE;
        for (flags, passes) in [
            (marks, 0),
            (PN_RG_RULE_NO_COMPARE, 1),
            (PN_RG_RULE_MARKS_ONLY, 1),
            (marks | PN_RG_RULE_L1_DISCARD, 1),
            (marks | PN_RG_RULE_L2_CLEAR, 0),
        ] {
            let cfg = PnRgConfig {
                abi_version: pn_rg_abi_version(),
                rule_mask: flags | PN_RG_RULE_B3_END_NARROW | PN_RG_RULE_L7_DS_NONE,
                ..Default::default()
            };
            let rg = unsafe { pn_rg_create(&cfg) };
            assert_eq!(submit(rg, 7, &w), 0);
            assert!(unsafe { pn_rg_plan_quiet(rg, S1, 1) });
            assert_eq!(unsafe { pn_rg_plan_pass_count(rg, S1) }, passes);
            // Check the work itself. Returning zero from the query alone would hide a full plan.
            let inner = unsafe { (*rg).enter() }.unwrap();
            let Current::Planned(p) = &inner.shadow.open[&S1] else {
                panic!("submission did not lower");
            };
            assert_eq!(p.plan.passes.len(), passes as usize);
            assert_eq!(p.marks_only, passes == 0);
            done(rg);
            unsafe { pn_rg_destroy(rg) };
        }
    }

    #[test]
    fn marks_only_l2_clear_plans_only_submissions_with_clears() {
        let clear_c = |index: i32, mask: i32| {
            let mut p: PClearColor = unsafe { std::mem::zeroed() };
            p.index = index;
            p.mask = mask;
            let b = unsafe {
                std::slice::from_raw_parts(
                    (&p as *const PClearColor).cast::<u8>(),
                    size_of::<PClearColor>(),
                )
            };
            rec(OP_CLEAR_COLOR, b)
        };
        let marks = PN_RG_RULE_MARKS_ONLY | PN_RG_RULE_NO_COMPARE;
        let base = PN_RG_RULE_B3_END_NARROW | PN_RG_RULE_L7_DS_NONE;
        let whole = PnRgQueuedClear {
            image: 1,
            w: 1280,
            h: 720,
            ..Default::default()
        };

        // 1. `marks | L2_CLEAR` with a clear builds a full plan and serves `pn_rg_plan_fold`.
        let w_clear = world(&[set_rt(1), clear_c(0, 0xf), draw()]);
        let cfg = PnRgConfig {
            abi_version: pn_rg_abi_version(),
            rule_mask: marks | PN_RG_RULE_L2_CLEAR | base,
            ..Default::default()
        };
        let rg = unsafe { pn_rg_create(&cfg) };
        assert_eq!(submit(rg, 7, &w_clear), 0);
        assert_eq!(unsafe { pn_rg_plan_pass_count(rg, S1) }, 1);
        let first_op = {
            let inner = unsafe { (*rg).enter() }.unwrap();
            let Current::Planned(p) = &inner.shadow.open[&S1] else {
                panic!("submission did not lower");
            };
            assert!(!p.marks_only);
            assert!(inner.shadow.plan_of(S1).is_some());
            p.plan.passes[0].first_op
        };
        assert_eq!(
            unsafe { pn_rg_plan_fold(rg, S1, first_op, &whole, 1, 1280, 720) },
            1
        );
        done(rg);
        unsafe { pn_rg_destroy(rg) };

        // 2. `marks | L1_DISCARD` still builds a full plan even without a clear.
        let w_no_clear = world(&[set_rt(1), draw()]);
        let cfg_l1 = PnRgConfig {
            abi_version: pn_rg_abi_version(),
            rule_mask: marks | PN_RG_RULE_L1_DISCARD | base,
            ..Default::default()
        };
        let rg_l1 = unsafe { pn_rg_create(&cfg_l1) };
        assert_eq!(submit(rg_l1, 7, &w_no_clear), 0);
        assert_eq!(unsafe { pn_rg_plan_pass_count(rg_l1, S1) }, 1);
        {
            let inner = unsafe { (*rg_l1).enter() }.unwrap();
            let Current::Planned(p) = &inner.shadow.open[&S1] else {
                panic!("submission did not lower");
            };
            assert!(!p.marks_only);
            assert!(inner.shadow.plan_of(S1).is_some());
        }
        done(rg_l1);
        unsafe { pn_rg_destroy(rg_l1) };

        // 3. With render conditions, `no_compare | L2_CLEAR` + clear stays deferred / no plan.
        let w_cond = world(&[set_rt(1), render_cond(), clear_c(0, 0xf), draw()]);
        let rg_cond = unsafe { pn_rg_create(&cfg) };
        assert_eq!(submit(rg_cond, 7, &w_cond), 0);
        assert_eq!(unsafe { pn_rg_plan_pass_count(rg_cond, S1) }, 0);
        assert_eq!(
            unsafe { pn_rg_plan_fold(rg_cond, S1, 3, &whole, 1, 1280, 720) },
            -1
        );
        {
            let inner = unsafe { (*rg_cond).enter() }.unwrap();
            let Current::Planned(p) = &inner.shadow.open[&S1] else {
                panic!("submission did not lower");
            };
            assert!(p.deferred.is_some());
            assert!(p.marks_only);
            assert!(inner.shadow.plan_of(S1).is_none());
        }
        done(rg_cond);
        unsafe { pn_rg_destroy(rg_cond) };
    }

    #[test]
    fn marks_only_keeps_b3_targets_parity() {
        let bind_prog = |prog: u64| {
            let mut p: PBindProgram = unsafe { std::mem::zeroed() };
            p.prog = prog;
            p.stages = 1;
            let b = unsafe {
                std::slice::from_raw_parts(
                    (&p as *const PBindProgram).cast::<u8>(),
                    std::mem::size_of::<PBindProgram>(),
                )
            };
            rec(OP_BIND_PROGRAM, b)
        };
        let w = world(&[
            set_rt(1),         // 0
            draw(),            // 1: quiet on target 1
            set_rt(2),         // 2
            bind_prog(0x2000), // 3
            draw(),            // 4: loud on target 2 (bind_cb leaves pre_frag_quiet false)
            bind_prog(0),      // 5: unbind
            set_rt(1),         // 6
            draw(),            // 7: quiet on target 1
        ]);
        let marks = PN_RG_RULE_MARKS_ONLY | PN_RG_RULE_NO_COMPARE;
        let base = PN_RG_RULE_B3_END_NARROW | PN_RG_RULE_B3_TARGETS;
        for (flags, passes) in [(marks, 0), (PN_RG_RULE_NO_COMPARE, 3)] {
            let cfg = PnRgConfig {
                abi_version: pn_rg_abi_version(),
                rule_mask: flags | base,
                ..Default::default()
            };
            let rg = unsafe { pn_rg_create(&cfg) };
            assert_eq!(submit(rg, 7, &w), 0);
            assert!(unsafe { pn_rg_plan_quiet(rg, S1, 1) });
            assert!(!unsafe { pn_rg_plan_quiet(rg, S1, 4) });
            assert!(unsafe { pn_rg_plan_quiet(rg, S1, 7) });
            assert_eq!(unsafe { pn_rg_plan_pass_count(rg, S1) }, passes);
            done(rg);
            unsafe { pn_rg_destroy(rg) };
        }
        // Without B3_TARGETS, the loud draw on target 2 makes target 1 loud as well.
        let cfg = PnRgConfig {
            abi_version: pn_rg_abi_version(),
            rule_mask: marks | PN_RG_RULE_B3_END_NARROW,
            ..Default::default()
        };
        let rg = unsafe { pn_rg_create(&cfg) };
        assert_eq!(submit(rg, 7, &w), 0);
        assert!(!unsafe { pn_rg_plan_quiet(rg, S1, 1) });
        assert!(unsafe { pn_rg_plan_quiet(rg, S1, 7) });
        done(rg);
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn without_the_comparison_a_submission_is_not_planned_again_or_compared() {
        let cfg = PnRgConfig {
            abi_version: pn_rg_abi_version(),
            rule_mask: PN_RG_RULE_B3_END_NARROW | PN_RG_RULE_B3_EARLY | PN_RG_RULE_NO_COMPARE,
            ..Default::default()
        };
        let rg = unsafe { pn_rg_create(&cfg) };
        let w = world(&[set_rt(1), draw(), render_cond(), set_rt(2), draw()]);
        assert_eq!(submit(rg, 7, &w), 0);
        // the rules still answer from the marks
        assert!(unsafe { pn_rg_plan_quiet(rg, S1, 1) });
        unsafe { pn_rg_shadow_cond(rg, S1, 3) };
        end(rg, 4, PN_RG_END_TARGETS);
        end(rg, 5, SUB);
        done(rg);
        let s = stats(rg);
        assert_eq!((s.submissions, s.uncertain), (1, 0));
        assert_eq!(
            s.matched.iter().sum::<u64>() + s.missed.iter().sum::<u64>(),
            0
        );
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn the_hals_split_policy_is_compared_with_the_replays_switches() {
        let w = world(&[set_rt(1), draw()]);
        // the test switches split inside a pass every 150 draws, as a policy that allows it
        for (inside, want) in [
            (true, "as the HAL's 1, other 0"),
            (false, "as the HAL's 0, other 1"),
        ] {
            let cfg = PnRgConfig {
                abi_version: pn_rg_abi_version(),
                policy: crate::abi::PnSubmitPolicy {
                    split_inside_pass: inside,
                    ..Default::default()
                },
                ..Default::default()
            };
            let rg = unsafe { pn_rg_create(&cfg) };
            assert_eq!(submit(rg, 7, &w), 0);
            end(rg, 2, SUB);
            done(rg);
            let t = summary(rg);
            assert!(t.contains(&format!("; split policy {want}")), "{t}");
            unsafe { pn_rg_destroy(rg) };
        }
    }

    #[test]
    fn end_barriers_are_compared_where_both_end_a_pass() {
        let rg = create();
        // the test targets have no depth attachment and the draws store nothing
        let w = world(&[set_rt(1), draw(), set_rt(2), draw()]);
        assert_eq!(submit(rg, 7, &w), 0);
        end(rg, 3, PN_RG_END_TARGETS);
        end(rg, 4, SUB | PN_RG_FB_BAR_DEPTH);
        done(rg);
        let t = summary(rg);
        assert!(
            t.ends_with("; end barriers matched 1, depth differs 1, shader writes differ 0"),
            "{t}"
        );
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn matching_ends_are_counted_per_cause() {
        let rg = create();
        // 0 set_rt(1), 1 draw, 2 set_rt(2), 3 draw, 4 records -> submission end at 4.
        let w = world(&[set_rt(1), draw(), set_rt(2), draw()]);
        assert_eq!(submit(rg, 7, &w), 0);
        end(rg, 3, PN_RG_END_TARGETS);
        end(rg, 4, SUB);
        done(rg);
        let s = stats(rg);
        assert_eq!(s.submissions, 1);
        assert_eq!(s.matched[PN_RG_END_TARGETS as usize], 1);
        assert_eq!(s.matched[SUB as usize], 1);
        assert_eq!(
            s.missed.iter().sum::<u64>() + s.extra.iter().sum::<u64>(),
            0
        );

        let mut buf = [0 as std::ffi::c_char; 256];
        let n = unsafe { pn_rg_shadow_summary(rg, buf.as_mut_ptr(), buf.len()) };
        assert!(n > 0 && n < buf.len());
        let text = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap();
        assert!(text.contains("1 submissions"));
        assert!(text.contains("matched targets=1, submission=1"));
        assert_eq!(
            unsafe { pn_rg_shadow_summary(rg, std::ptr::null_mut(), 16) },
            0
        );
        assert_eq!(unsafe { pn_rg_shadow_summary(rg, buf.as_mut_ptr(), 0) }, 0);

        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn color_feedback_is_a_runtime_split() {
        let rg = create();
        let w = world(&[set_rt(1), draw(), draw()]);
        assert_eq!(submit(rg, 7, &w), 0);
        let cause = crate::abi::PN_RG_END_COLOR_FEEDBACK;
        end(rg, 2, cause);
        end(rg, 3, SUB);
        done(rg);
        let s = stats(rg);
        assert_eq!(s.runtime[cause as usize], 1);
        assert_eq!(cause_name(cause as usize), "color_feedback");
        assert_eq!(s.matched[SUB as usize], 1);
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn runtime_ends_missed_ends_and_extra_ends_are_told_apart() {
        let rg = create();
        // 0 set_rt, 1 draw, 2 draw, 3 dispatch, 4 draw; 5 records.
        let w = world(&[
            set_rt(1),
            draw(),
            draw(),
            rec(OP_DISPATCH, &[0u8; 64]),
            draw(),
        ]);
        assert_eq!(submit(rg, 7, &w), 0);
        // A depth feedback split at record 2 (runtime), no end at the dispatch (plan: extra),
        // an end at record 4 for "targets" (plan: missed), and the submission end.
        end(rg, 2, PN_RG_END_DEPTH);
        end(rg, 4, PN_RG_END_TARGETS);
        end(rg, 5, SUB);
        done(rg);
        let s = stats(rg);
        assert_eq!(s.runtime[PN_RG_END_DEPTH as usize], 1);
        assert_eq!(s.extra[PN_RG_END_WORK as usize], 1);
        assert_eq!(s.missed[PN_RG_END_TARGETS as usize], 1);
        assert_eq!(s.matched[SUB as usize], 1);
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn an_update_a_later_vertex_buffer_reads_ends_the_pass_in_the_plan_too() {
        let rg = create();
        let mut vb: rt_ir::PBindVbuf1 = unsafe { std::mem::zeroed() };
        vb.addr = 0x1000;
        vb.size = 0x100;
        // SAFETY: plain data.
        let vb = unsafe {
            std::slice::from_raw_parts((&vb as *const rt_ir::PBindVbuf1).cast::<u8>(), 16)
        };
        let mut up = vec![0u8; 32];
        up[..8].copy_from_slice(&0x1080u64.to_le_bytes());
        up[8..16].copy_from_slice(&16u64.to_le_bytes());
        // 0 set_rt, 1 vbuf, 2 draw, 3 update, 4 draw; 5 records.
        let w = world(&[
            set_rt(1),
            rec(rt_ir::OP_BIND_VBUF1, vb),
            draw(),
            rec(rt_ir::OP_UPDATE_UB, &up),
            draw(),
        ]);
        assert_eq!(submit(rg, 7, &w), 0);
        end(rg, 4, PN_RG_END_UB_HAZARD);
        end(rg, 5, SUB);
        done(rg);
        let s = stats(rg);
        assert_eq!(s.matched[PN_RG_END_UB_HAZARD as usize], 1);
        assert_eq!(s.runtime[PN_RG_END_UB_HAZARD as usize], 0);
        let t = summary(rg);
        assert!(
            t.contains(
                "; inline updates in passes 1, hoistable 0, ub_hazard ends hoisting avoids 0"
            ),
            "{t}"
        );
        assert!(t.contains("; same-target next pass ub_hazard=1"), "{t}");
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn a_runtime_end_before_the_reading_draw_flushed_the_update() {
        let rg = create();
        let mut vb: rt_ir::PBindVbuf1 = unsafe { std::mem::zeroed() };
        vb.addr = 0x1000;
        vb.size = 0x100;
        // SAFETY: plain data.
        let vb = unsafe {
            std::slice::from_raw_parts((&vb as *const rt_ir::PBindVbuf1).cast::<u8>(), 16)
        };
        let mut up = vec![0u8; 32];
        up[..8].copy_from_slice(&0x1080u64.to_le_bytes());
        up[8..16].copy_from_slice(&16u64.to_le_bytes());
        let w = world(&[
            set_rt(1),
            rec(rt_ir::OP_BIND_VBUF1, vb),
            draw(),
            rec(rt_ir::OP_UPDATE_UB, &up),
            draw(),
        ]);
        assert_eq!(submit(rg, 7, &w), 0);
        // an image prepared for the reading draw ended the pass before its hazard test
        end(rg, 4, crate::abi::PN_RG_END_IMAGE_PREP);
        end(rg, 5, SUB);
        done(rg);
        let s = stats(rg);
        assert_eq!(s.runtime[crate::abi::PN_RG_END_IMAGE_PREP as usize], 1);
        assert_eq!(s.wrong_cause.iter().sum::<u64>(), 0);
        assert_eq!(s.extra.iter().sum::<u64>(), 0);
        unsafe { pn_rg_destroy(rg) };
    }

    /// The same segments, their lengths left to the walk.
    unsafe extern "C" fn open_seg_cb(ctx: *mut c_void, h: u64, len: *mut usize) -> *const u8 {
        // SAFETY: the same contract.
        let p = unsafe { seg_cb(ctx, h, len) };
        unsafe { *len = 0 };
        p
    }

    /// The ops walked, and whether the walk came to its end; the same with and without lengths.
    fn walked(w: &World, handles: &[u64]) -> (Vec<u32>, bool) {
        let of = |segment| {
            let h = Hooks {
                segment,
                ..Hooks::from_raw(&hooks(w)).unwrap()
            };
            let mut ops = Vec::new();
            // SAFETY: `w` holds every segment.
            for r in unsafe { Records::new(&h, handles) } {
                match r {
                    Ok(r) => ops.push(r.op),
                    Err(_) => return (ops, false),
                }
            }
            (ops, true)
        };
        let known = of(seg_cb);
        assert_eq!(of(open_seg_cb), known);
        known
    }

    #[test]
    fn records_are_walked_as_the_replay_walks_them() {
        let to = |h: u64| h.to_le_bytes();
        let ends = |parts: &[Vec<u8>]| [parts.concat(), rec(OP_END, &[])].concat();
        let mut w = World {
            segs: HashMap::from([
                (
                    1,
                    ends(&[draw(), rec(OP_CALL, &to(2)), rec(OP_DISPATCH, &[0; 64])]),
                ),
                (2, [set_rt(1), rec(OP_JUMP, &to(3))].concat()),
                (3, ends(&[draw()])),
                (4, ends(&[draw(), rec(OP_CALL, &to(4))])),
                (5, [draw(), rec(OP_JUMP, &to(99))].concat()),
            ]),
        };
        let all = vec![OP_DRAW, OP_SET_RT, OP_DRAW, OP_DISPATCH];
        assert_eq!(walked(&w, &[1]), (all.clone(), true));
        assert_eq!(walked(&w, &[3, 1]), ([vec![OP_DRAW], all].concat(), true));
        assert_eq!(walked(&w, &[]), (vec![], true));
        // calls without end, and a target that is no segment
        assert_eq!(walked(&w, &[4]), (vec![OP_DRAW; MAX_CALL_DEPTH + 1], false));
        assert_eq!(walked(&w, &[5]), (vec![OP_DRAW], false));
        // a size that is not a step of 8 or shorter than the op, and an op the replay does not know
        for (at, byte) in [(4, 12), (4, 16), (0, rt_ir::OP_COUNT as u8)] {
            w.segs.insert(6, ends(&[draw(), draw()]));
            let second = draw().len();
            w.segs.get_mut(&6).unwrap()[second + at] = byte;
            assert_eq!(walked(&w, &[6]), (vec![OP_DRAW], false));
        }
    }

    #[test]
    fn a_view_is_told_by_the_fields_its_flags_name() {
        let mut v = [0u16; 8];
        v[1] = 2 | 3 << 8; // base level 2, 3 levels
        v[2] = 0x55; // format
        let none = view_identity(0x10, false, &v);
        // flags off: the fields do not count, but a set view differs from none
        assert_eq!(
            view_identity(0x10, true, &v),
            view_identity(0x10, true, &[0; 8])
        );
        assert_ne!(view_identity(0x10, true, &v), none);
        v[0] = 1; // levels set
        let levels = view_identity(0x10, true, &v);
        v[1] = 1 | 3 << 8;
        assert_ne!(view_identity(0x10, true, &v), levels);
        v[0] = 1 | 2; // and the layers: first layer and count
        v[3] = 4;
        v[4] = 2;
        let layers = view_identity(0x10, true, &v);
        v[4] = 3;
        assert_ne!(view_identity(0x10, true, &v), layers);
        v[3] = 5;
        v[4] = 2;
        assert_ne!(view_identity(0x10, true, &v), layers);
        v[0] = 1 | 4; // and the format
        let fmt = view_identity(0x10, true, &v);
        v[2] = 0x56;
        assert_ne!(view_identity(0x10, true, &v), fmt);
        // another texture
        assert_ne!(view_identity(0x20, false, &v), none);
        // the target and swizzle bits are not compared
        v[0] |= 0x8 | 0x7700;
        v[5] = 0x1234;
        v[2] = 0x55;
        assert_eq!(view_identity(0x10, true, &v), fmt);
    }

    #[test]
    fn att_identity_switches_between_serial_and_pointer() {
        let mut v = [0u16; 8];
        v[0] = 1; // levels set
        v[1] = 2 | 1 << 8;
        // Different tex_ptr, same non-zero serial -> equal iff use_serial.
        assert_eq!(
            att_identity(0x100, 77, true, &v, true),
            att_identity(0x200, 77, true, &v, true)
        );
        assert_ne!(
            att_identity(0x100, 77, true, &v, false),
            att_identity(0x200, 77, true, &v, false)
        );
        // serial == 0, different tex_ptr -> unequal always.
        assert_ne!(
            att_identity(0x100, 0, true, &v, true),
            att_identity(0x200, 0, true, &v, true)
        );
        assert_ne!(
            att_identity(0x100, 0, true, &v, false),
            att_identity(0x200, 0, true, &v, false)
        );
        // Same non-zero serial, different view fields -> unequal.
        let mut v2 = v;
        v2[1] = 3 | 1 << 8;
        assert_ne!(
            att_identity(0x100, 77, true, &v, true),
            att_identity(0x100, 77, true, &v2, true)
        );
        // Same tex_ptr, different non-zero serial -> unequal when use_serial.
        assert_ne!(
            att_identity(0x100, 77, true, &v, true),
            att_identity(0x100, 78, true, &v, true)
        );
        assert_eq!(
            att_identity(0x100, 77, true, &v, false),
            att_identity(0x100, 78, true, &v, false)
        );
        // Domain tag keeps non-zero serial and fallback tex_ptr disjoint even at equal numeric values.
        assert_ne!(
            att_identity(0x100, 0x100, true, &v, true),
            att_identity(0x100, 0x100, true, &v, false)
        );
        assert_ne!(
            att_identity(0x100, 0x100, false, &v, true),
            att_identity(0x100, 0, false, &v, true)
        );
    }

    #[test]
    fn copied_handle_set_rt_keeps_pass_open_with_rt_serial_keep() {
        unsafe extern "C" fn aliased_targets_cb(
            _ctx: *mut c_void,
            rt: *const c_void,
            out: *mut PnRgTargets,
        ) {
            let rt = unsafe { &*(rt as *const PSetRt) };
            let out = unsafe { &mut *out };
            out.n_colors = rt.n.clamp(0, 8) as u8;
            out.width = 1280;
            out.height = 720;
            out.layers = 1;
            if rt.color[0] != 0 {
                // Both 0x1000 and 0x2000 are value copies of the same texture (serial 55).
                let serial = if rt.color[0] == 0x1000 || rt.color[0] == 0x2000 {
                    55
                } else {
                    rt.color[0]
                };
                out.colors[0] = PnRgAttachment {
                    serial,
                    view: 1,
                    width: 1280,
                    height: 720,
                    layers: 1,
                    channels: 0xf,
                    present: true,
                };
            }
        }

        let w = world(&[set_rt(0x1000), draw(), set_rt(0x2000), draw()]);
        let h = PnRgShadowHooks {
            ctx: (&w as *const World).cast_mut().cast(),
            segment: Some(seg_cb),
            targets: Some(aliased_targets_cb),
            bind: Some(bind_cb),
            program: None,
            captures: None,
        };
        let s = switches();
        let handles = [0x1000u64];

        for (rules, want_passes) in [(0u32, 2u64), (PN_RG_RULE_RT_SERIAL_KEEP, 1u64)] {
            let cfg = PnRgConfig {
                abi_version: pn_rg_abi_version(),
                rule_mask: rules,
                ..Default::default()
            };
            let rg = unsafe { pn_rg_create(&cfg) };
            assert!(!rg.is_null());
            assert_eq!(
                unsafe { pn_rg_shadow_submit(rg, 1, S1, handles.as_ptr(), 1, &h, &s) },
                0
            );
            let inner = unsafe { (*rg).enter() }.unwrap();
            let plan = inner.shadow.plan_of(S1).unwrap();
            assert_eq!(plan.passes.len() as u64, want_passes, "rules={rules:#x}");
            unsafe { pn_rg_destroy(rg) };
        }
    }

    #[test]
    fn a_wrong_cause_counts_once_on_each_side_of_its_own_columns() {
        let rg = create();
        let w = world(&[set_rt(1), draw(), rec(OP_DISPATCH, &[0u8; 64]), draw()]);
        assert_eq!(submit(rg, 7, &w), 0);
        end(rg, 2, PN_RG_END_TARGETS);
        end(rg, 4, SUB);
        done(rg);
        let s = stats(rg);
        assert_eq!(s.wrong_cause[PN_RG_END_TARGETS as usize], 1);
        assert_eq!(s.wrong_planned[PN_RG_END_WORK as usize], 1);
        assert_eq!(
            s.extra.iter().sum::<u64>(),
            0,
            "a wrong cause is not an extra end"
        );
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn unknown_causes_count_as_other() {
        let rg = create();
        let w = world(&[set_rt(1), draw()]);
        assert_eq!(submit(rg, 7, &w), 0);
        end(rg, 2, 200);
        done(rg);
        let s = stats(rg);
        assert_eq!(s.other, 1);
        assert_eq!(s.matched[31] + s.runtime[31], 0);
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn the_queue_keeps_its_targets_between_submissions() {
        let rg = create();
        let w1 = world(&[set_rt(1), draw()]);
        assert_eq!(submit(rg, 7, &w1), 0);
        end(rg, 2, SUB);
        done(rg);
        // Draw, set the same targets, draw: kept targets mean no end between the draws.
        let w2 = world(&[draw(), set_rt(1), draw()]);
        assert_eq!(submit(rg, 7, &w2), 0);
        end(rg, 3, SUB);
        done(rg);
        let s = stats(rg);
        assert_eq!(s.matched[SUB as usize], 2);
        assert_eq!(
            s.extra.iter().sum::<u64>(),
            0,
            "the plan saw the kept targets"
        );
        // Another queue starts without targets: its draw, then rt(1), ends a pass.
        let w3 = world(&[draw(), set_rt(1), draw()]);
        assert_eq!(submit(rg, 8, &w3), 0);
        end(rg, 3, SUB);
        done(rg);
        assert_eq!(stats(rg).extra[PN_RG_END_TARGETS as usize], 1);
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn errors_and_unpaired_calls_are_counted_once() {
        let rg = create();
        let empty = World {
            segs: HashMap::new(),
        };
        // The handle names no segment: the walk fails; its end and done are absorbed.
        assert_eq!(submit(rg, 7, &empty), -2);
        end(rg, 0, SUB);
        done(rg);
        let s = stats(rg);
        assert_eq!((s.failed, s.unpaired, s.submissions), (1, 0, 0));
        // A done with no submit at all is unpaired.
        done(rg);
        assert_eq!(stats(rg).unpaired, 1);
        // A submit while one is open: the open one is unpaired.
        let w = world(&[set_rt(1), draw()]);
        assert_eq!(submit(rg, 7, &w), 0);
        assert_eq!(submit(rg, 7, &w), 0);
        end(rg, 2, SUB);
        done(rg);
        let s = stats(rg);
        assert_eq!(
            (s.unpaired, s.submissions, s.matched[SUB as usize]),
            (2, 1, 1)
        );
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn a_refused_submit_closes_the_open_one_and_absorbs_its_ends() {
        let rg = create();
        let w = world(&[set_rt(1), draw()]);
        assert_eq!(submit(rg, 7, &w), 0);
        let mut h = hooks(&w);
        h.bind = None;
        let sw = switches();
        let handles = [0x1000u64];
        assert_eq!(
            unsafe { pn_rg_shadow_submit(rg, 7, S1, handles.as_ptr(), 1, &h, &sw) },
            -1
        );
        assert_eq!(
            unsafe { pn_rg_shadow_submit(rg, 7, S1, std::ptr::null(), 1, &hooks(&w), &sw) },
            -1
        );
        end(rg, 2, SUB);
        done(rg);
        let s = stats(rg);
        assert_eq!((s.unpaired, s.failed, s.submissions), (1, 2, 0));
        assert_eq!(
            s.matched.iter().sum::<u64>(),
            0,
            "no end landed in the old plan"
        );
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn too_many_ends_make_the_submission_uncertain() {
        let rg = create();
        let w = world(&[set_rt(1), draw()]);
        assert_eq!(submit(rg, 7, &w), 0);
        for _ in 0..=MAX_OBSERVED {
            end(rg, 1, PN_RG_END_DEPTH);
        }
        done(rg);
        let s = stats(rg);
        assert_eq!(
            (s.dropped, s.uncertain, s.runtime[PN_RG_END_DEPTH as usize]),
            (1, 1, 0)
        );
        let t = summary(rg);
        assert!(t.contains("; uncertain dropped=1"), "{t}");
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn a_queue_seen_after_a_reset_is_uncertain_until_its_targets_are_set() {
        let rg = create();
        let w = world(&[draw()]);
        for q in 0..MAX_QUEUES as u64 {
            assert_eq!(submit(rg, q, &w), 0);
            end(rg, 1, SUB);
            done(rg);
        }
        assert_eq!(submit(rg, 9999, &w), 0);
        end(rg, 1, SUB);
        done(rg);
        // A queue first seen after the reset (here queue 3, known before it) starts stale: its first
        // draw comes before its targets are set.
        let w2 = world(&[draw(), set_rt(1), draw()]);
        assert_eq!(submit(rg, 3, &w2), 0);
        end(rg, 3, SUB);
        done(rg);
        let s = stats(rg);
        assert_eq!(s.queue_resets, 1);
        assert_eq!(
            s.uncertain, 2,
            "the first submission after the reset, and queue 3's"
        );
        assert!(summary(rg).contains("; uncertain stale=2"));
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn reading_the_counters_from_another_thread_does_not_poison() {
        let rg = create();
        let w = world(&[set_rt(1), draw()]);
        assert_eq!(submit(rg, 7, &w), 0);
        end(rg, 2, SUB);
        done(rg);
        let addr = rg as usize;
        let seen = std::thread::spawn(move || {
            let mut s = PnRgShadowStats::default();
            unsafe { pn_rg_shadow_stats(addr as *mut PnRenderGraph, &mut s) };
            s.matched[SUB as usize]
        })
        .join()
        .unwrap();
        assert_eq!(seen, 1);
        let mut st = PnRgStatsV1::default();
        unsafe { pn_rg_stats(rg, &mut st) };
        assert!(!st.poisoned);
        assert_eq!(st.wrong_thread, 0);
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn interleaved_submissions_are_compared_separately() {
        let rg = create();
        // A parks (its pass ends at the park as GATE) while B of another queue runs and commits.
        let wa = world(&[set_rt(1), draw(), draw()]);
        let wb = world(&[set_rt(2), draw()]);
        assert_eq!(submit_as(rg, 7, 100, &wa), 0);
        end_as(rg, 100, 2, crate::abi::PN_RG_END_GATE);
        assert_eq!(submit_as(rg, 8, 200, &wb), 0);
        end_as(rg, 200, 2, SUB);
        done_as(rg, 200);
        end_as(rg, 100, 3, SUB);
        done_as(rg, 100);
        let s = stats(rg);
        assert_eq!(s.submissions, 2);
        assert_eq!(s.matched[SUB as usize], 2);
        assert_eq!(s.runtime[crate::abi::PN_RG_END_GATE as usize], 1);
        assert_eq!(s.unpaired, 0);
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn too_many_open_submissions_are_dropped_as_unpaired() {
        let rg = create();
        let w = world(&[set_rt(1), draw()]);
        for sub in 0..=MAX_OPEN as u64 {
            assert_eq!(submit_as(rg, 7, sub, &w), 0);
        }
        done_as(rg, MAX_OPEN as u64);
        // Publishing happens at done: MAX_OPEN dropped, the last one finished.
        let s = stats(rg);
        assert_eq!((s.unpaired, s.submissions), (MAX_OPEN as u64, 1));
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn an_unknown_cause_does_not_swallow_the_planned_end_at_that_record() {
        let rg = create();
        // 0 set_rt, 1 draw, 2 dispatch (planned end, cause work), 3 draw.
        let w = world(&[set_rt(1), draw(), rec(OP_DISPATCH, &[0u8; 64]), draw()]);
        assert_eq!(submit(rg, 7, &w), 0);
        end(rg, 2, 200);
        end(rg, 4, SUB);
        done(rg);
        let s = stats(rg);
        assert_eq!(s.other, 1);
        assert_eq!(
            s.extra[PN_RG_END_WORK as usize], 1,
            "the planned end is still unmatched"
        );
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn a_submission_dropped_by_overflow_is_counted_once() {
        let rg = create();
        let w = world(&[set_rt(1), draw()]);
        for sub in 0..=MAX_OPEN as u64 {
            assert_eq!(submit_as(rg, 7, sub, &w), 0);
        }
        // The dropped ones finish later: absorbed, not unpaired a second time.
        for sub in 0..MAX_OPEN as u64 {
            end_as(rg, sub, 2, SUB);
            done_as(rg, sub);
        }
        done_as(rg, MAX_OPEN as u64);
        let s = stats(rg);
        assert_eq!((s.unpaired, s.submissions), (MAX_OPEN as u64, 1));
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn layouts_are_stable() {
        assert_eq!(size_of::<PnRgAttachment>(), 40);
        assert_eq!(size_of::<PnRgTargets>(), 376);
        assert_eq!(size_of::<PnRgProgramFacts>(), 32);
        assert_eq!(size_of::<PnRgShadowSwitches>(), 32);
        assert_eq!(size_of::<PnRgShadowStats>(), 7 * 8 + 6 * 32 * 8);
    }

    #[test]
    fn l7_answers_the_aspects_nothing_writes_and_checks_them_at_the_pass_end() {
        // SAFETY: all-zero is a valid payload.
        let mut st: PBindState = unsafe { std::mem::zeroed() };
        st.kind = 5;
        st.bytes[0] = 1; // depth test, no depth write, no stencil test
        // SAFETY: plain-data payload with zeroed padding.
        let b = unsafe {
            std::slice::from_raw_parts(
                (&st as *const PBindState).cast::<u8>(),
                size_of::<PBindState>(),
            )
        };
        let ops = [
            set_rt(7),
            rec(OP_BIND_STATE, b),
            draw(),
            draw(),
            rec(OP_END, &[]),
        ];
        let w = World {
            segs: HashMap::from([(0x1000u64, ops.concat())]),
        };
        let both = PN_RG_DS_DEPTH | PN_RG_DS_STENCIL;
        for rules in [
            0,
            PN_RG_RULE_L7_DS_NONE,
            PN_RG_RULE_L7_DS_NONE | PN_RG_RULE_MARKS_ONLY | PN_RG_RULE_NO_COMPARE,
        ] {
            let cfg = PnRgConfig {
                abi_version: pn_rg_abi_version(),
                rule_mask: rules,
                ..Default::default()
            };
            let rg = unsafe { pn_rg_create(&cfg) };
            assert_eq!(submit(rg, 1, &w), 0);
            let on = |a: u32| if rules != 0 { a } else { 0 };
            assert_eq!(unsafe { pn_rg_plan_ds(rg, S1, 2, both, 0) }, on(both));
            unsafe { pn_rg_shadow_end(rg, S1, 3, PN_RG_END_DEPTH | PN_RG_FB_DS_WROTE) };
            assert_eq!(
                unsafe { pn_rg_plan_ds(rg, S1, 3, PN_RG_DS_DEPTH, PN_RG_DS_DEPTH) },
                0,
                "kept"
            );
            assert_eq!(
                unsafe { pn_rg_plan_ds(rg, S1, 1, PN_RG_DS_DEPTH, 0) },
                0,
                "no draw there"
            );
            assert_eq!(
                unsafe { pn_rg_plan_ds(rg, S1 + 1, 2, PN_RG_DS_DEPTH, 0) },
                0,
                "no plan"
            );
            assert_eq!(
                unsafe { pn_rg_plan_ds(rg, S1, 2, 0, 0) },
                0,
                "no depth: not counted"
            );
            unsafe { pn_rg_shadow_done(rg, S1) }; // (publishes the counters)
            let u = unsafe { snapshot(rg) }.updates;
            assert_eq!(
                (
                    u.l7_asked,
                    u.l7_unplanned,
                    u.l7_depth,
                    u.l7_stencil,
                    u.l7_untouched,
                    u.l7_wrote
                ),
                (4, [1, 0, 0, 1], 1, 1, 0, 1)
            );
            unsafe { pn_rg_destroy(rg) };
        }
    }

    #[test]
    fn l7_answers_before_render_conditions_are_resolved() {
        // SAFETY: all-zero is a valid payload.
        let mut st: PBindState = unsafe { std::mem::zeroed() };
        st.kind = 5;
        st.bytes[0] = 1; // depth test only
        // SAFETY: plain-data payload with zeroed padding.
        let b = unsafe {
            std::slice::from_raw_parts(
                (&st as *const PBindState).cast::<u8>(),
                size_of::<PBindState>(),
            )
        };
        let ops = [
            set_rt(7),
            render_cond(),
            rec(OP_BIND_STATE, b),
            draw(),
            rec(OP_END, &[]),
        ];
        let w = World {
            segs: HashMap::from([(0x1000u64, ops.concat())]),
        };
        let cfg = PnRgConfig {
            abi_version: pn_rg_abi_version(),
            rule_mask: PN_RG_RULE_L7_DS_NONE,
            ..Default::default()
        };
        let rg = unsafe { pn_rg_create(&cfg) };
        assert_eq!(submit(rg, 1, &w), 0);
        assert_eq!(
            unsafe { pn_rg_plan_ds(rg, S1, 3, PN_RG_DS_DEPTH, 0) },
            PN_RG_DS_DEPTH
        );
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn b3_answers_before_render_conditions_resolve_only_with_its_early_bit() {
        // draws without a program read nothing before their pixel shader: quiet
        let w = World {
            segs: HashMap::from([(
                0x1000u64,
                [set_rt(7), render_cond(), draw(), draw(), rec(OP_END, &[])].concat(),
            )]),
        };
        for (rules, quiet) in [
            (PN_RG_RULE_B3_END_NARROW, false),
            (PN_RG_RULE_B3_END_NARROW | PN_RG_RULE_B3_EARLY, true),
            (PN_RG_RULE_B3_EARLY, false),
        ] {
            let cfg = PnRgConfig {
                abi_version: pn_rg_abi_version(),
                rule_mask: rules,
                ..Default::default()
            };
            let rg = unsafe { pn_rg_create(&cfg) };
            assert_eq!(submit(rg, 1, &w), 0);
            assert_eq!(
                unsafe { pn_rg_plan_quiet(rg, S1, 2) },
                quiet,
                "rules {rules:#x}"
            );
            unsafe { pn_rg_destroy(rg) };
        }
    }

    #[test]
    fn b3_targets_with_early_and_without_end_narrow() {
        let bind_prog = |prog: u64| {
            let mut p: PBindProgram = unsafe { std::mem::zeroed() };
            p.prog = prog;
            p.stages = 1;
            let b = unsafe {
                std::slice::from_raw_parts(
                    (&p as *const PBindProgram).cast::<u8>(),
                    size_of::<PBindProgram>(),
                )
            };
            rec(OP_BIND_PROGRAM, b)
        };
        let tf_op = |what: i32| {
            let mut p: rt_ir::PTfState = unsafe { std::mem::zeroed() };
            p.what = what;
            let b = unsafe {
                std::slice::from_raw_parts(
                    (&p as *const rt_ir::PTfState).cast::<u8>(),
                    size_of::<rt_ir::PTfState>(),
                )
            };
            rec(OP_TF_STATE, b)
        };
        // Conditional submission without TfEnd: B3_TARGETS + B3_EARLY answers target 1 quiet
        // despite the loud draw on target 2.
        let w = world(&[
            set_rt(1),         // 0
            render_cond(),     // 1: deferred conditional submission
            draw(),            // 2: quiet on target 1
            set_rt(2),         // 3
            bind_prog(0x2000), // 4
            draw(),            // 5: loud on target 2
            bind_prog(0),      // 6
            set_rt(1),         // 7
            draw(),            // 8: quiet on target 1
        ]);
        for (rules, quiet_2, quiet_5, quiet_8) in [
            (PN_RG_RULE_B3_TARGETS, false, false, false),
            (
                PN_RG_RULE_B3_END_NARROW | PN_RG_RULE_B3_TARGETS,
                false,
                false,
                false,
            ),
            (
                PN_RG_RULE_B3_END_NARROW | PN_RG_RULE_B3_EARLY | PN_RG_RULE_B3_TARGETS,
                true,
                false,
                true,
            ),
        ] {
            let cfg = PnRgConfig {
                abi_version: pn_rg_abi_version(),
                rule_mask: rules,
                ..Default::default()
            };
            let rg = unsafe { pn_rg_create(&cfg) };
            assert_eq!(submit(rg, 1, &w), 0);
            assert_eq!(
                unsafe { pn_rg_plan_quiet(rg, S1, 2) },
                quiet_2,
                "rules {rules:#x}"
            );
            assert_eq!(
                unsafe { pn_rg_plan_quiet(rg, S1, 5) },
                quiet_5,
                "rules {rules:#x}"
            );
            assert_eq!(
                unsafe { pn_rg_plan_quiet(rg, S1, 8) },
                quiet_8,
                "rules {rules:#x}"
            );
            unsafe { pn_rg_destroy(rg) };
        }

        // Conditional submission with a TF end: force a real PlanOp::TfEnd via tf_capture=true.
        unsafe extern "C" fn tf_bind_cb(
            _ctx: *mut c_void,
            prog: u64,
            stages: u32,
            out: *mut PnRgProgramFacts,
        ) -> u32 {
            unsafe {
                *out = PnRgProgramFacts {
                    key: prog,
                    tf_capture: prog == 0x3000,
                    bound: prog != 0,
                    known: true,
                    pre_frag_quiet: prog == 0x3000,
                    ..Default::default()
                }
            };
            stages
        }
        let w_tf_real = world(&[
            set_rt(1),         // 0
            render_cond(),     // 1
            draw(),            // 2
            tf_op(0),          // 3: begin TF
            bind_prog(0x3000), // 4: tf_capture = true
            draw(),            // 5: captures TF
            tf_op(1),          // 6: emits PlanOp::TfEnd
            set_rt(1),         // 7
            draw(),            // 8
        ]);
        let cfg = PnRgConfig {
            abi_version: pn_rg_abi_version(),
            rule_mask: PN_RG_RULE_B3_END_NARROW | PN_RG_RULE_B3_EARLY | PN_RG_RULE_B3_TARGETS,
            ..Default::default()
        };
        let rg = unsafe { pn_rg_create(&cfg) };
        let hooks = PnRgShadowHooks {
            ctx: (&w_tf_real as *const World).cast_mut().cast(),
            segment: Some(seg_cb),
            targets: Some(targets_cb),
            bind: Some(tf_bind_cb),
            program: None,
            captures: None,
        };
        let sw = switches();
        assert_eq!(
            unsafe { pn_rg_shadow_submit(rg, 1, S1, [0x1000u64].as_ptr(), 1, &hooks, &sw) },
            0
        );
        {
            let inner = unsafe { (*rg).enter() }.unwrap();
            let Current::Planned(p) = &inner.shadow.open[&S1] else {
                panic!("submission did not lower");
            };
            assert!(!p.early, "submission with TfEnd must have early = false");
        }
        assert!(
            !unsafe { pn_rg_plan_quiet(rg, S1, 2) },
            "conditional submission with TfEnd must not answer early under B3_TARGETS"
        );
        assert!(
            !unsafe { pn_rg_plan_quiet(rg, S1, 8) },
            "conditional submission with TfEnd must not answer early under B3_TARGETS"
        );
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn the_pass_extent_is_the_smallest_attachments() {
        let a = |w, h, l| PnRgAttachment {
            serial: 1,
            width: w,
            height: h,
            layers: l,
            present: true,
            ..Default::default()
        };
        let mut t = PnRgTargets {
            n_colors: 1,
            ..Default::default()
        };
        t.colors[0] = a(640, 720, 2);
        t.colors[1] = a(10, 10, 1); // past the record's colour count
        t.depth = a(1280, 360, 3);
        let r = RtSet::from(&t);
        assert_eq!((r.width, r.height, r.layers), (640, 360, 2));
        let none = RtSet::from(&PnRgTargets {
            width: 0,
            ..Default::default()
        });
        assert_eq!(
            (none.width, none.height, none.layers),
            (0, 0, 0),
            "the viewport's then"
        );
    }

    #[test]
    fn l8_dead_store_soundness_and_marks_only() {
        const PROG_CLEAN: u64 = 0x100;
        const PROG_IMG_READ: u64 = 0x200;
        const PROG_UNKNOWN: u64 = 0x300;
        const PROG_UNBOUNDED: u64 = 0x400;

        unsafe extern "C" fn l8_targets_cb(
            _ctx: *mut c_void,
            rt: *const c_void,
            out: *mut PnRgTargets,
        ) {
            let rt = unsafe { &*(rt as *const PSetRt) };
            let out = unsafe { &mut *out };
            let n = rt.n.clamp(0, 8) as usize;
            out.n_colors = n as u8;
            out.width = 1280;
            out.height = 720;
            out.layers = 1;
            for i in 0..n {
                if rt.color[i] != 0 {
                    out.colors[i] = PnRgAttachment {
                        serial: rt.color[i],
                        view: 0,
                        width: 1280,
                        height: 720,
                        layers: 1,
                        channels: 0xf,
                        present: true,
                    };
                }
            }
            if rt.depth != 0 {
                out.depth = PnRgAttachment {
                    serial: rt.depth,
                    view: 0,
                    width: 1280,
                    height: 720,
                    layers: 1,
                    channels: 0,
                    present: true,
                };
                out.depth_aspect = true;
                out.stencil_aspect = true;
            }
        }

        unsafe extern "C" fn l8_bind_cb(
            _ctx: *mut c_void,
            prog: u64,
            stages: u32,
            out: *mut PnRgProgramFacts,
        ) -> u32 {
            let (known, img_read_free, unbounded_reads) = match prog {
                PROG_CLEAN => (true, true, 0),
                PROG_IMG_READ => (true, false, 0),
                PROG_UNBOUNDED => (true, true, 2),
                _ => (false, false, 0),
            };
            unsafe {
                *out = PnRgProgramFacts {
                    key: prog,
                    writing_stages: 0,
                    tf_capture: false,
                    bound: prog != 0,
                    known,
                    facts_known: known,
                    img_read_free,
                    unbounded_reads,
                    ..Default::default()
                }
            };
            stages
        }

        fn bytes_of<T>(p: &T) -> &[u8] {
            unsafe { std::slice::from_raw_parts((p as *const T).cast::<u8>(), size_of::<T>()) }
        }
        fn set_rt_mrt(colors: &[u64], depth: u64) -> Vec<u8> {
            let mut p: PSetRt = unsafe { std::mem::zeroed() };
            p.n = colors.len() as i32;
            for (i, &c) in colors.iter().enumerate() {
                p.color[i] = c;
            }
            p.depth = depth;
            rec(OP_SET_RT, bytes_of(&p))
        }
        fn bind_prog(prog: u64) -> Vec<u8> {
            let mut p: PBindProgram = unsafe { std::mem::zeroed() };
            p.prog = prog;
            p.stages = 0x3; // VS + FS
            rec(OP_BIND_PROGRAM, bytes_of(&p))
        }
        fn clear_c(index: i32, mask: i32) -> Vec<u8> {
            let mut p: PClearColor = unsafe { std::mem::zeroed() };
            p.index = index;
            p.mask = mask;
            rec(OP_CLEAR_COLOR, bytes_of(&p))
        }
        fn clear_ds(depth_mask: i32, stencil_mask: i32) -> Vec<u8> {
            let mut p: PClearDs = unsafe { std::mem::zeroed() };
            p.depth_mask = depth_mask;
            p.stencil_mask = stencil_mask;
            rec(OP_CLEAR_DS, bytes_of(&p))
        }
        fn scissor(x: i32, y: i32, w: i32, h: i32) -> Vec<u8> {
            let p = PScissor { x, y, w, h };
            rec(OP_SCISSOR, bytes_of(&p))
        }
        fn discard_c(index: i32) -> Vec<u8> {
            let p = PDiscard { index, kind: 0 };
            rec(OP_DISCARD, bytes_of(&p))
        }

        let run =
            |parts: &[Vec<u8>], at: u32, marks_only: bool, chunk_pass: u32| -> (bool, u32, u32) {
                let w = world(parts);
                let h = PnRgShadowHooks {
                    ctx: (&w as *const World).cast_mut().cast(),
                    segment: Some(seg_cb),
                    targets: Some(l8_targets_cb),
                    bind: Some(l8_bind_cb),
                    program: None,
                    captures: None,
                };
                let mut s = switches();
                s.chunk_pass_draws = chunk_pass;
                let mut rules = PN_RG_RULE_L8_DEAD_STORE;
                if marks_only {
                    rules |= PN_RG_RULE_MARKS_ONLY | PN_RG_RULE_NO_COMPARE;
                }
                let cfg = PnRgConfig {
                    abi_version: pn_rg_abi_version(),
                    rule_mask: rules,
                    ..Default::default()
                };
                let rg = unsafe { pn_rg_create(&cfg) };
                let handles = [0x1000u64];
                assert_eq!(
                    unsafe { pn_rg_shadow_submit(rg, 1, S1, handles.as_ptr(), 1, &h, &s) },
                    0
                );
                if marks_only {
                    assert_eq!(unsafe { pn_rg_plan_pass_count(rg, S1) }, 0);
                }
                let mut col = 0xdeadbeefu32;
                let mut ds = 0xdeadbeefu32;
                let ok = unsafe { pn_rg_plan_dead_store(rg, S1, at, &mut col, &mut ds) };
                unsafe { pn_rg_destroy(rg) };
                (ok, col, ds)
            };

        // 1. Full clear after pass with no intervening reads -> DEAD (and works in MARKS_ONLY).
        let ops_dead = [
            bind_prog(PROG_CLEAN), // 0
            set_rt_mrt(&[10], 0),  // 1
            draw(),                // 2 <- pass 1
            set_rt_mrt(&[20], 0),  // 3
            draw(),                // 4 <- pass 2
            set_rt_mrt(&[10], 0),  // 5
            clear_c(0, 0xf),       // 6 <- full clear of 10
        ];
        assert_eq!(run(&ops_dead, 2, false, 0), (true, 0b1, 0));
        assert_eq!(run(&ops_dead, 2, true, 0), (true, 0b1, 0));
        assert_eq!(run(&ops_dead, 2, true, 150), (true, 0b1, 0));

        // 2. MRT where slot 0 is full-cleared and slot 1 is not -> only slot 0 bit set.
        let ops_mrt = [
            bind_prog(PROG_CLEAN),    // 0
            set_rt_mrt(&[10, 11], 0), // 1
            draw(),                   // 2
            set_rt_mrt(&[20], 0),     // 3
            draw(),                   // 4
            set_rt_mrt(&[10], 0),     // 5
            clear_c(0, 0xf),          // 6
        ];
        assert_eq!(run(&ops_mrt, 2, true, 0), (true, 0b01, 0));

        // 3. Scissor partial clear -> stays STORE.
        let ops_sc = [
            bind_prog(PROG_CLEAN),   // 0
            set_rt_mrt(&[10], 0),    // 1
            draw(),                  // 2
            set_rt_mrt(&[20], 0),    // 3
            draw(),                  // 4
            set_rt_mrt(&[10], 0),    // 5
            scissor(0, 0, 640, 720), // 6
            clear_c(0, 0xf),         // 7
        ];
        assert_eq!(run(&ops_sc, 2, true, 0), (false, 0, 0));

        // 4. Partial channel mask clear (0x7) -> stays STORE.
        let ops_mask = [
            bind_prog(PROG_CLEAN), // 0
            set_rt_mrt(&[10], 0),  // 1
            draw(),                // 2
            set_rt_mrt(&[20], 0),  // 3
            draw(),                // 4
            set_rt_mrt(&[10], 0),  // 5
            clear_c(0, 0x7),       // 6
        ];
        assert_eq!(run(&ops_mask, 2, true, 0), (false, 0, 0));

        // 5. Texture/image read, unbounded image read, unknown program before clear -> stays STORE.
        for bad_prog in [PROG_IMG_READ, PROG_UNBOUNDED, PROG_UNKNOWN] {
            let ops_haz = [
                bind_prog(PROG_CLEAN), // 0
                set_rt_mrt(&[10], 0),  // 1
                draw(),                // 2
                set_rt_mrt(&[20], 0),  // 3
                bind_prog(bad_prog),   // 4
                draw(),                // 5
                set_rt_mrt(&[10], 0),  // 6
                clear_c(0, 0xf),       // 7
            ];
            assert_eq!(
                run(&ops_haz, 2, true, 0),
                (false, 0, 0),
                "prog={bad_prog:#x}"
            );
        }

        // 6. Work op (dispatch) before clear -> stays STORE.
        let ops_work = [
            bind_prog(PROG_CLEAN),        // 0
            set_rt_mrt(&[10], 0),         // 1
            draw(),                       // 2
            set_rt_mrt(&[20], 0),         // 3
            rec(OP_DISPATCH, &[0u8; 64]), // 4
            set_rt_mrt(&[10], 0),         // 5
            clear_c(0, 0xf),              // 6
        ];
        assert_eq!(run(&ops_work, 2, true, 0), (false, 0, 0));

        // 7. Re-bound RT drawn to before clear -> stays STORE.
        let ops_rebound = [
            bind_prog(PROG_CLEAN), // 0
            set_rt_mrt(&[10], 0),  // 1
            draw(),                // 2
            set_rt_mrt(&[20], 0),  // 3
            draw(),                // 4
            set_rt_mrt(&[10], 0),  // 5
            draw(),                // 6 <- re-bound draw before clear
            set_rt_mrt(&[30], 0),  // 7
            draw(),                // 8
            set_rt_mrt(&[10], 0),  // 9
            clear_c(0, 0xf),       // 10
        ];
        assert_eq!(run(&ops_rebound, 2, true, 0), (false, 0, 0));

        // 8. End of submission with no clear -> stays STORE.
        let ops_eos = [bind_prog(PROG_CLEAN), set_rt_mrt(&[10], 0), draw()];
        assert_eq!(run(&ops_eos, 2, true, 0), (false, 0, 0));

        // 9. Same-pass clear must NOT discard the clear's own result.
        let ops_same = [
            bind_prog(PROG_CLEAN), // 0
            set_rt_mrt(&[10], 0),  // 1
            draw(),                // 2
            clear_c(0, 0xf),       // 3
        ];
        assert_eq!(run(&ops_same, 2, true, 0), (false, 0, 0));

        // 10. Conditional clear under memory RenderCond must NOT kill prior store.
        let ops_cond = [
            bind_prog(PROG_CLEAN), // 0
            set_rt_mrt(&[10], 0),  // 1
            draw(),                // 2
            set_rt_mrt(&[20], 0),  // 3
            draw(),                // 4
            render_cond(),         // 5
            set_rt_mrt(&[10], 0),  // 6
            clear_c(0, 0xf),       // 7
        ];
        assert_eq!(run(&ops_cond, 2, true, 0), (false, 0, 0));

        // 11. Depth/stencil full clear vs partial stencil mask.
        let ops_ds_full = [
            bind_prog(PROG_CLEAN), // 0
            set_rt_mrt(&[10], 99), // 1
            draw(),                // 2
            set_rt_mrt(&[20], 0),  // 3
            draw(),                // 4
            set_rt_mrt(&[], 99),   // 5
            clear_ds(1, 0xff),     // 6
        ];
        assert_eq!(
            run(&ops_ds_full, 2, true, 0),
            (true, 0, PN_RG_DS_DEPTH | PN_RG_DS_STENCIL)
        );
        let ops_ds_partial = [
            bind_prog(PROG_CLEAN), // 0
            set_rt_mrt(&[10], 99), // 1
            draw(),                // 2
            set_rt_mrt(&[20], 0),  // 3
            draw(),                // 4
            set_rt_mrt(&[], 99),   // 5
            clear_ds(1, 0x0f),     // 6 <- partial stencil mask
        ];
        assert_eq!(run(&ops_ds_partial, 2, true, 0), (false, 0, 0));

        // 12. OP_DISCARD kills trailing store, but NOT when another draw follows in the same pass.
        let ops_disc = [
            bind_prog(PROG_CLEAN), // 0
            set_rt_mrt(&[10], 0),  // 1
            draw(),                // 2
            discard_c(0),          // 3
        ];
        assert_eq!(run(&ops_disc, 2, true, 0), (true, 0b1, 0));
        let ops_disc_draw = [
            bind_prog(PROG_CLEAN), // 0
            set_rt_mrt(&[10], 0),  // 1
            draw(),                // 2
            discard_c(0),          // 3
            draw(),                // 4
        ];
        assert_eq!(run(&ops_disc_draw, 2, true, 0), (false, 0, 0));

        // 13. Multi-draw run is strictly conservative (even when chunk_pass=0): D1 stays STORE,
        // only the final single draw D2 before RT switch gets dead-store.
        let ops_multi = [
            bind_prog(PROG_CLEAN), // 0
            set_rt_mrt(&[10], 0),  // 1
            draw(),                // 2 <- D1
            draw(),                // 3 <- D2
            set_rt_mrt(&[20], 0),  // 4
            draw(),                // 5
            set_rt_mrt(&[10], 0),  // 6
            clear_c(0, 0xf),       // 7
        ];
        assert_eq!(run(&ops_multi, 2, true, 0), (false, 0, 0));
        assert_eq!(run(&ops_multi, 2, true, 150), (false, 0, 0));
        assert_eq!(run(&ops_multi, 3, true, 0), (true, 0b1, 0));

        // 13b. Regression (BLOCKER 1): Draw1 between Draw0 and Clear/Discard(DS) must NOT allow
        // the clear or discard to flush backward across Draw1 onto Draw0.
        let ops_intervening_clear = [
            bind_prog(PROG_CLEAN), // 0
            set_rt_mrt(&[10], 99), // 1
            draw(),                // 2 <- Draw0
            set_rt_mrt(&[30], 99), // 3
            draw(),                // 4 <- Draw1 (reads depth=99 before Clear)
            clear_ds(1, 0xff),     // 5 <- full clear after Draw1
            draw(),                // 6 <- Draw2
        ];
        assert_eq!(run(&ops_intervening_clear, 2, true, 0), (false, 0, 0));
        assert_eq!(run(&ops_intervening_clear, 4, true, 0), (false, 0, 0));

        let ops_intervening_discard = [
            bind_prog(PROG_CLEAN), // 0
            set_rt_mrt(&[10], 99), // 1
            draw(),                // 2 <- Draw0
            set_rt_mrt(&[30], 99), // 3
            draw(),                // 4 <- Draw1 (reads depth=99 before Discard)
            rec(
                OP_DISCARD,
                bytes_of(&PDiscard {
                    index: 0,
                    kind: rt_ir::DISCARD_DS,
                }),
            ), // 5
            draw(),                // 6 <- Draw2
        ];
        assert_eq!(run(&ops_intervening_discard, 2, true, 0), (false, 0, 0));
        assert_eq!(run(&ops_intervening_discard, 4, true, 0), (false, 0, 0));

        // 14. Disabled L8 rule bit and null output pointers stay safe.
        {
            let w = world(&ops_dead);
            let h = PnRgShadowHooks {
                ctx: (&w as *const World).cast_mut().cast(),
                segment: Some(seg_cb),
                targets: Some(l8_targets_cb),
                bind: Some(l8_bind_cb),
                program: None,
                captures: None,
            };
            let s = switches();
            let handles = [0x1000u64];
            let cfg_off = PnRgConfig {
                abi_version: pn_rg_abi_version(),
                rule_mask: 0,
                ..Default::default()
            };
            let rg_off = unsafe { pn_rg_create(&cfg_off) };
            assert_eq!(
                unsafe { pn_rg_shadow_submit(rg_off, 1, S1, handles.as_ptr(), 1, &h, &s) },
                0
            );
            let mut col = 7u32;
            let mut ds = 9u32;
            assert!(!unsafe { pn_rg_plan_dead_store(rg_off, S1, 2, &mut col, &mut ds) });
            assert_eq!((col, ds), (0, 0));
            assert!(!unsafe {
                pn_rg_plan_dead_store(rg_off, S1, 2, std::ptr::null_mut(), std::ptr::null_mut())
            });
            unsafe { pn_rg_destroy(rg_off) };
        }

        // 15. An image-reading draw itself may discard dead stores strictly after it, while
        // still resetting liveness so earlier passes cannot see across it.
        let ops_img_own = [
            bind_prog(PROG_CLEAN),    // 0
            set_rt_mrt(&[10], 99),    // 1
            draw(),                   // 2: earlier pass (blocked by draw 4)
            set_rt_mrt(&[20], 99),    // 3
            bind_prog(PROG_IMG_READ), // 4
            draw(),                   // 5: reads images itself, followed by clean pass + clear
            bind_prog(PROG_CLEAN),    // 6
            set_rt_mrt(&[30], 0),     // 7
            draw(),                   // 8: img_safe
            set_rt_mrt(&[10], 99),    // 9
            clear_c(0, 0xf),          // 10
            clear_ds(1, 0xff),        // 11
        ];
        assert_eq!(
            run(&ops_img_own, 5, true, 0),
            (true, 0, PN_RG_DS_DEPTH | PN_RG_DS_STENCIL)
        );
        assert_eq!(run(&ops_img_own, 2, true, 0), (false, 0, 0));

        // 15b. Multi-draw image-reading pass: only the last draw may discard.
        let ops_img_multi = [
            bind_prog(PROG_IMG_READ), // 0
            set_rt_mrt(&[10], 99),    // 1
            draw(),                   // 2: first draw of multi-draw pass
            draw(),                   // 3: last draw
            set_rt_mrt(&[20], 99),    // 4
            clear_ds(1, 0xff),        // 5
        ];
        assert_eq!(run(&ops_img_multi, 2, true, 0), (false, 0, 0));
        assert_eq!(
            run(&ops_img_multi, 3, true, 0),
            (true, 0, PN_RG_DS_DEPTH | PN_RG_DS_STENCIL)
        );

        // 15c. Image-reading draw immediately before OP_DISCARD on same rt discards; before
        // partial clear stays STORE.
        let ops_img_disc = [
            bind_prog(PROG_IMG_READ), // 0
            set_rt_mrt(&[10], 0),     // 1
            draw(),                   // 2
            discard_c(0),             // 3
        ];
        assert_eq!(run(&ops_img_disc, 2, true, 0), (true, 0b1, 0));
        let ops_img_partial = [
            bind_prog(PROG_IMG_READ), // 0
            set_rt_mrt(&[10], 99),    // 1
            draw(),                   // 2
            set_rt_mrt(&[20], 99),    // 3
            clear_ds(1, 0x0f),        // 4: partial stencil mask
        ];
        assert_eq!(run(&ops_img_partial, 2, true, 0), (false, 0, 0));

        // 16. OP_RENDER_COND (mode < 2) does not wipe liveness for unconditional clears outside
        // the block, while conditional image-reading draws still reset liveness.
        let ops_rc_clean = [
            bind_prog(PROG_CLEAN), // 0
            set_rt_mrt(&[10], 0),  // 1
            draw(),                // 2: unconditional
            render_cond(),         // 3: mode 0
            set_rt_mrt(&[20], 0),  // 4
            draw(),                // 5: conditional img_safe
            {
                let mut p: PRenderCond = unsafe { std::mem::zeroed() };
                p.mode = 2;
                rec(OP_RENDER_COND, bytes_of(&p))
            }, // 6: mode 2 (unconditional again)
            set_rt_mrt(&[10], 0),  // 7
            clear_c(0, 0xf),       // 8: unconditional full clear
        ];
        assert_eq!(run(&ops_rc_clean, 2, true, 0), (true, 0b1, 0));
        let ops_rc_img = [
            bind_prog(PROG_CLEAN),    // 0
            set_rt_mrt(&[10], 0),     // 1
            draw(),                   // 2
            render_cond(),            // 3
            set_rt_mrt(&[20], 0),     // 4
            bind_prog(PROG_IMG_READ), // 5
            draw(),                   // 6: conditional image reader resets liveness
            {
                let mut p: PRenderCond = unsafe { std::mem::zeroed() };
                p.mode = 2;
                rec(OP_RENDER_COND, bytes_of(&p))
            }, // 7
            set_rt_mrt(&[10], 0),     // 8
            clear_c(0, 0xf),          // 9
        ];
        assert_eq!(run(&ops_rc_img, 2, true, 0), (false, 0, 0));
    }

    #[test]
    fn hook_facts_targets_cache_reuses_identical_rt_and_invalidates_on_change() {
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

        static CALLS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn stub_seg(_: *mut c_void, _: u64, _: *mut usize) -> *const u8 {
            std::ptr::null()
        }
        unsafe extern "C" fn stub_targets(
            _: *mut c_void,
            rec: *const c_void,
            out: *mut PnRgTargets,
        ) {
            CALLS.fetch_add(1, Relaxed);
            // SAFETY: test passes a valid PSetRt and writable PnRgTargets.
            let (rt, out) = unsafe { (&*rec.cast::<PSetRt>(), &mut *out) };
            *out = PnRgTargets {
                n_colors: rt.n.clamp(0, 8) as u8,
                ..Default::default()
            };
            if rt.n > 0 {
                out.colors[0] = PnRgAttachment {
                    serial: rt.color[0],
                    width: 64,
                    height: 64,
                    layers: 1,
                    channels: 0xf,
                    present: true,
                    ..Default::default()
                };
            }
        }
        unsafe extern "C" fn stub_bind(
            _: *mut c_void,
            _: u64,
            _: u32,
            _: *mut PnRgProgramFacts,
        ) -> u32 {
            0
        }

        CALLS.store(0, Relaxed);
        let hooks = Hooks {
            ctx: std::ptr::null_mut(),
            segment: stub_seg,
            targets: stub_targets,
            bind: stub_bind,
            program: None,
            captures: None,
        };
        let mut memo = ProgramMemo::default();
        let mut facts = HookFacts(
            &hooks,
            MdiGpu::default(),
            true,
            &mut memo,
            [None; RT_CACHE_LEN],
        );

        let mut a: PSetRt = unsafe { std::mem::zeroed() };
        a.n = 1;
        a.color[0] = 0x1000;
        a.color[3] = 0xdead;
        let first = facts.targets(&a);
        assert_eq!(CALLS.load(Relaxed), 1);

        // Inactive slot noise must still hit cache.
        let mut b = a;
        b.color[3] = 0xbeef;
        b.cview[0][0] = 42;
        assert_eq!(facts.targets(&b), first);
        assert_eq!(CALLS.load(Relaxed), 1);

        // Active view change must miss and re-query hook.
        b.has_cview[0] = 1;
        let _ = facts.targets(&b);
        assert_eq!(CALLS.load(Relaxed), 2);
    }

    #[test]
    fn pending_pool_recycles_box_and_clears_state() {
        let mut st = ShadowState::default();
        let p = Box::new(Pending {
            plan: SkeletonPlan::default(),
            ops: 4,
            uncertain: 0,
            uncertain_hard: 0,
            gpu_cond: false,
            deferred: None,
            cond_only: None,
            replan: None,
            early: false,
            marks_only: true,
            outcomes: vec![1, 2, 3],
            queue: 7,
            observed: vec![(1, 2)],
        });
        let ptr = p.as_ref() as *const Pending;
        st.no_compare = true;
        st.open.insert(99, Current::Planned(p));
        st.done(99);
        assert_eq!(st.spare_pending.len(), 1);
        let reused = st.spare_pending.pop().unwrap();
        assert_eq!(reused.as_ref() as *const Pending, ptr);
        assert!(reused.outcomes.is_empty());
        assert!(reused.observed.is_empty());
        assert!(reused.outcomes.capacity() >= 3 && reused.observed.capacity() >= 1);
    }
}
