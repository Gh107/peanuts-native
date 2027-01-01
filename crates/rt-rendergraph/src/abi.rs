// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Render graph C ABI 1.2: pass-level hazard tracking with a watch set that the replay checks per
// draw without calling into Rust.
//
// `bool` fields and arguments are C `_Bool`: only 0 or 1.

use std::cell::UnsafeCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::ThreadId;

use crate::graph::{HazardTracker, PnRgBarrier, PnRgRangeUse, PnRgResKey, PnRgStats, PnRgWatch};
use crate::plan::{
    DS_ALL, DS_DEPTH_READ, DS_DEPTH_WRITE, DS_STENCIL_READ, DS_STENCIL_WRITE, Load,
    PENDING_CLEAR_CAP, PlannedPass, Store,
};
use crate::shadow::PnRgProgramFacts;
use crate::vk_bits::*;

pub const PN_RG_ABI_MAJOR: u32 = 1;
pub const PN_RG_ABI_MINOR: u32 = 19;

/// Rule bits for `PnRgConfig::rule_mask`. Only L1 and L2 have planner code for load and store ops
/// (`pn_rg_plan_*`, ABI 1.2), B3 for the pass end's barrier (`pn_rg_plan_quiet`, ABI 1.4); with
/// any other bit, and with no bit set, every load and store stays conservative.
pub const PN_RG_RULE_L1_DISCARD: u32 = 1 << 0;
pub const PN_RG_RULE_L2_CLEAR: u32 = 1 << 1;
pub const PN_RG_RULE_L3_CROSS_FRAME: u32 = 1 << 2;
pub const PN_RG_RULE_L4_TRANSIENT: u32 = 1 << 3;
pub const PN_RG_RULE_L5_IMAGE_ONLY: u32 = 1 << 4;
pub const PN_RG_RULE_L6_OVERWRITE: u32 = 1 << 5;
pub const PN_RG_RULE_C1_DUP_SLOTS: u32 = 1 << 6;
/// The pass end's barrier also orders the inline update copy that follows it, which then needs
/// no barrier of its own before it (`pn_rg_end_barrier`).
pub const PN_RG_RULE_B1_UB_BARRIER: u32 = 1 << 7;
/// Inline updates deferred in a pass stay deferred past a pass end a draw causes (other targets,
/// render area or colour stores; not while transform feedback is on). They are copied at any other pass end, before other GPU work
/// outside a pass, before any draw while mesh shaders run (their look-ahead reads memory), before
/// a draw whose vertex, index, indirect or storage ranges, buffer textures or raw global memory
/// read them, and at a part's or the submission's end (`pn_rg_rule_on`).
pub const PN_RG_RULE_B2_UB_KEEP: u32 = 1 << 8;
/// ABI 1.4: a pass's end barrier is left pending (rt-vk-backend exec/gbar.rs) and the
/// command recorded next decides it: a pass begin from which on the plan sees only draws that
/// read nothing before their pixel shader a pass before them may have written
/// (`pn_rg_plan_quiet`) waits only with its pixel stages, so a tiler bins its vertex work while
/// the passes before it finish; the rest is owed to the next pass's end barrier. Anything else
/// gets the barrier as before.
pub const PN_RG_RULE_B3_END_NARROW: u32 = 1 << 9;
/// ABI 1.7: a pass stores its depth or stencil aspect NONE (`VK_ATTACHMENT_STORE_OP_NONE`, which
/// dynamic rendering always takes) when nothing writes its depth target from the pass's begin up
/// to the next work op (`pn_rg_plan_ds`): a tiler then writes nothing of it back.
pub const PN_RG_RULE_L7_DS_NONE: u32 = 1 << 10;
/// ABI 1.7: rule B3 also answers the pass begins of a submission that meets a render condition
/// decided from memory, before the replay reports the outcomes (the plan is made only then): from
/// its records with every draw a condition may skip counted as drawn, so more of its draws are
/// loud, never fewer; none with a transform feedback end in the submission.
pub const PN_RG_RULE_B3_EARLY: u32 = 1 << 11;
/// ABI 1.8: no comparison (`DM_VK_RG_SHADOW` off): a submission is planned once, when it is
/// submitted, as far as the rules need it; at its end only the render conditions' outcomes are
/// taken (the queue goes on under them), and nothing is planned again or compared.
pub const PN_RG_RULE_NO_COMPARE: u32 = 1 << 12;
/// ABI 1.8: for rule B3 a shader before the pixel shader that only reads buffer memory (storage
/// and texel buffers, raw global memory: `PN_RG_USE_BUF_READS`) reads nothing a pass before it may
/// have written: a pass writes its render targets, which live in images of their own and reach
/// buffer memory only through copies and dispatches, which settle a pending pass end; a pass
/// whose shaders wrote memory is never left narrow (`gbar.rs`). Images and textures stay loud.
pub const PN_RG_RULE_B3_BUFFERS: u32 = 1 << 13;
/// ABI 1.9: identify render-target textures by their initialization serial (when both serials
/// are non-zero) rather than raw object pointer, keeping passes open across value-copied handles.
pub const PN_RG_RULE_RT_SERIAL_KEEP: u32 = 1 << 14;
/// ABI 1.10: the caller only queries the B3 and L7 marks. With NO_COMPARE and neither
/// L1 nor L2, skip the pass skeleton. Pass queries then report no plan for the submission.
pub const PN_RG_RULE_MARKS_ONLY: u32 = 1 << 15;
/// ABI 1.11: intra-submission dead-store elimination (`STORE_OP_DONT_CARE`) for attachments
/// proven full-area cleared or discarded before any read or ambiguity hazard (`pn_rg_plan_dead_store`).
pub const PN_RG_RULE_L8_DEAD_STORE: u32 = 1 << 16;
/// ABI 1.12: rule B3 looks only at the draws on the targets of the pass begin, from it up to
/// the next work op or transform feedback end: a pass the replay begins at a draw holds only
/// draws on its targets (`rt_same`), as a draw on others ends it or is dropped before the
/// replay compares and draws nothing (`Lowered::quiet_marks`). Without it any loud draw up to
/// the next work op makes the begin loud, however many passes lie between.
pub const PN_RG_RULE_B3_TARGETS: u32 = 1 << 17;
/// ABI 1.13: opt-in clear-only barrier transparency (`gbar.rs`):
/// preserves pending rule B3 pass-end barriers across disjoint `clear_rect` passes
/// and defers their post-clear attachment barriers via rule B3. Off in default `-1`
/// until dual-device ABBA proof.
pub const PN_RG_RULE_B3_CLEAR_ONLY: u32 = 1 << 18;
/// ABI 1.17: a game barrier with no pass open leaves the clears queued for the next pass
/// waiting (`pn_rg_clear_keep`), and is itself recorded as before, so they still
/// become that pass's load ops. Without it each is made outside a pass and the pass loads the
/// image back. Anything else that flushed the queue (other targets, copies, dispatches, the
/// submission's end) still does, and so does a first draw that reads one of the targets; a later
/// one ends the pass first. Off in default `-1` until measured on more GPUs.
pub const PN_RG_RULE_CLEAR_KEEP: u32 = 1 << 19;
/// ABI 1.19: the replay has replayed submissions this graph was not told of (it is made again, or
/// late): a queue may have any program bound until its stages are bound again, and its submissions
/// are uncertain until then.
pub const PN_RG_RULE_QUEUES_UNSEEN: u32 = 1 << 20;
/// The rules every GPU applies while `DM_VK_RG_RULES` is -1, its default (`pn_rg_rules`):
/// B1, B2, B3, L7 (`STORE_OP_NONE`), B3-early, B3-buffers, RT_SERIAL_KEEP, L8 dead store,
/// and B3-targets.
pub const PN_RG_RULES_DEFAULT: u32 = 0x36f80;
/// The rules the replay has apply paths for (rt-vk-backend `rg_facts.rs`); opt-in rules such as L6 stay off
/// in `PN_RG_RULES_DEFAULT` until explicitly requested via `DM_VK_RG_RULES`.
pub const PN_RG_RULES_APPLIED: u32 = PN_RG_RULE_L2_CLEAR
    | PN_RG_RULE_L6_OVERWRITE
    | PN_RG_RULE_B3_END_NARROW
    | PN_RG_RULE_L7_DS_NONE
    | PN_RG_RULE_B3_EARLY
    | PN_RG_RULE_B3_BUFFERS
    | PN_RG_RULE_RT_SERIAL_KEEP
    | PN_RG_RULE_L8_DEAD_STORE
    | PN_RG_RULE_B3_TARGETS
    | PN_RG_RULE_CLEAR_KEEP;
const _: () = assert!(
    PN_RG_RULES_DEFAULT
        == PN_RG_RULE_B1_UB_BARRIER
            | PN_RG_RULE_B2_UB_KEEP
            | PN_RG_RULE_B3_END_NARROW
            | PN_RG_RULE_L7_DS_NONE
            | PN_RG_RULE_B3_EARLY
            | PN_RG_RULE_B3_BUFFERS
            | PN_RG_RULE_RT_SERIAL_KEEP
            | PN_RG_RULE_L8_DEAD_STORE
            | PN_RG_RULE_B3_TARGETS
);

/// What a shader's bindings use (`pn_rg_shader_use`): it writes memory (the replay's
/// `draw_writes`).
pub const PN_RG_USE_WRITES: u32 = 1 << 0;
/// ... it reads an image or memory: any binding but a uniform buffer, a sampler or (ABI 1.8) a
/// buffer read only.
pub const PN_RG_USE_READS: u32 = 1 << 1;
/// ABI 1.8: ... it reads buffer memory without writing it (storage and texel buffers, raw global
/// memory).
pub const PN_RG_USE_BUF_READS: u32 = 1 << 2;
/// ... the library could not tell a binding's slot (`DMSH_VK_BF_NOSLOT`), so it may write. For
/// `mesh_prepass_cut` alone (`mesh_writes`, vka_draw.c); no rule of the graph looks at it.
pub const PN_RG_USE_NOSLOT: u32 = 1 << 3;

/// Flags for `PnRgConfig::flags`.
pub const PN_RG_FLAG_POISON: u32 = 1 << 0;
pub const PN_RG_FLAG_OCCLUSION_PRECISE: u32 = 1 << 1;

pub const PN_RG_LOAD_LOAD: u8 = 0;
pub const PN_RG_LOAD_CLEAR: u8 = 1;
pub const PN_RG_LOAD_DONT_CARE: u8 = 2;
pub const PN_RG_STORE_STORE: u8 = 0;
pub const PN_RG_STORE_DONT_CARE: u8 = 1;

/// Answers of `pn_rg_watch_hit`.
pub const PN_RG_HAZARD_NONE: u32 = 0;
/// End the pass (`pn_rg_pass_end`), then begin a new one with this draw as its first draw.
pub const PN_RG_HAZARD_SPLIT: u32 = 1;
/// A resource a rule dropped (`DONT_CARE`) was read. Reserved for the liveness rules.
pub const PN_RG_HAZARD_VIOLATION: u32 = 2;

/// Why a pass ended: the low 8 bits of `PnRgPassEnd::fallback_bits` (one value per pass).
/// The causes follow the places where the replay ends a pass. The first group is
/// visible in the op stream, so the planner predicts it; the rest are decided per draw.
pub const PN_RG_END_UNKNOWN: u32 = 0;
pub const PN_RG_END_TARGETS: u32 = 1;
pub const PN_RG_END_BARRIER: u32 = 2;
pub const PN_RG_END_WORK: u32 = 3;
pub const PN_RG_END_CLEAR: u32 = 4;
pub const PN_RG_END_UB: u32 = 5;
pub const PN_RG_END_SPLIT_BETWEEN: u32 = 6;
pub const PN_RG_END_SPLIT_IN_PASS: u32 = 7;
pub const PN_RG_END_SUBMISSION: u32 = 8;
/// Rule C1: the written slot of a duplicate colour group changed inside the pass.
pub const PN_RG_END_DUP_SLOT: u32 = 9;
/// Decided per draw from state the op stream does not show.
pub const PN_RG_END_COLOR_FEEDBACK: u32 = 15;
pub const PN_RG_END_BAR_HAZARD: u32 = 16;
pub const PN_RG_END_UB_HAZARD: u32 = 17;
pub const PN_RG_END_DEPTH: u32 = 18;
pub const PN_RG_END_IMAGE_PREP: u32 = 19;
pub const PN_RG_END_COLOR_STORE: u32 = 20;
pub const PN_RG_END_AREA: u32 = 21;
pub const PN_RG_END_RES_SCALE: u32 = 22;
pub const PN_RG_END_BC_ALIAS: u32 = 23;
pub const PN_RG_END_MESH: u32 = 24;
pub const PN_RG_END_TF: u32 = 25;
pub const PN_RG_END_QUERY: u32 = 26;
pub const PN_RG_END_GPU_PROFILE: u32 = 27;
pub const PN_RG_END_DEBUG: u32 = 28;
pub const PN_RG_END_DISPATCH: u32 = 29;
/// A title-specific workaround still in core (ledger row `quirk`).
pub const PN_RG_END_TITLE_QUIRK: u32 = 30;
/// The worker gated the submission before a wait (`vka_rp_gate`). A command-buffer switch without
/// a pass end, such as the readback wait inside `vka_rp_end`, is not a cause.
pub const PN_RG_END_GATE: u32 = 31;
pub const PN_RG_END_CAUSE_MASK: u32 = 0xff;
/// Flags in the upper bits of `fallback_bits`.
/// The classic render pass or its framebuffer could not be made; dynamic rendering was used.
pub const PN_RG_FB_CLASSIC_MISS: u32 = 1 << 8;
/// The render area was cropped to the scissor (`DM_VK_RP_AREA`).
pub const PN_RG_FB_AREA_CROP: u32 = 1 << 9;
/// The barrier at the pass's end waited for depth/stencil tests (the pass had a depth or
/// stencil attachment). Since ABI 1.2, as the next flag.
pub const PN_RG_FB_BAR_DEPTH: u32 = 1 << 10;
/// The barrier at the pass's end waited for shader writes (a draw of the pass stored).
pub const PN_RG_FB_BAR_SHADER: u32 = 1 << 11;
/// ABI 1.7: the pass wrote its depth or stencil attachment (vka_draw.c `R.dwrote`: a clear, a draw
/// with depth writes, or one with a stencil test and a write mask).
pub const PN_RG_FB_DS_WROTE: u32 = 1 << 12;

/// The aspects of a depth/stencil attachment in `pn_rg_plan_ds`: Vulkan's
/// `VK_IMAGE_ASPECT_DEPTH_BIT` and `VK_IMAGE_ASPECT_STENCIL_BIT`.
pub const PN_RG_DS_DEPTH: u32 = 1 << 1;
pub const PN_RG_DS_STENCIL: u32 = 1 << 2;

/// Modes of `pn_rg_cb_switch`.
/// The next command buffer is submitted to the same queue after the old one, in submission
/// order: a barrier recorded later still orders against the earlier work, so the deferred state
/// stays valid and nothing is recorded. Never for another queue or an out-of-order submit.
pub const PN_RG_CB_KEEP: u32 = 0;
/// Make every pending write visible before the old command buffer ends (any other switch).
pub const PN_RG_CB_FLUSH: u32 = 1;
/// Mid-submission submit + host fence wait + CB reset (`vka_rp_flush_wait`): flush all pending
/// writes to both `ALL_COMMANDS` and `HOST` before `vkEndCommandBuffer` so host readbacks and
/// subsequent command buffers see prior GPU writes.
pub const PN_RG_CB_FLUSH_WAIT: u32 = 2;

pub const PN_RG_MAX_ATTACHMENTS: usize = 9;
/// Load and store ops per pass: colour 0..8, depth 8, stencil 9 (Vulkan sets them separately).
pub const PN_RG_LOAD_SLOTS: usize = 10;

/// Split policy per backend, filled from `rt-gpu-hal`.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PnSubmitPolicy {
    /// Replaces `DM_VK_CHUNK` / `DM_VK_CHUNK_PASS`; 0 = the replay's own default.
    pub min_draws_per_part: u32,
    /// Submissions per NVN submission; 0 = no limit.
    pub max_parts: u8,
    /// false on tilers that must not split a pass (`PN_QUIRK_NO_MIDPASS_SPLIT`).
    pub split_inside_pass: bool,
    /// true where an early GPU start pays.
    pub early_first_part: bool,
    pub reserved: u8,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PnRgConfig {
    /// `(PN_RG_ABI_MAJOR << 16) | PN_RG_ABI_MINOR` of the caller's header.
    pub abi_version: u32,
    pub rule_mask: u32,
    pub flags: u32,
    pub policy: PnSubmitPolicy,
}

/// One resource use. Images: `key.kind = PnRgResKind::Image`, `key.handle` = image serial.
/// Memory (texel buffers, storage buffers, aliased families): `key.kind = PnRgResKind::FamMem`,
/// `key.handle` = family key; `addr`/`len` give the range (0/0 = the whole family; ranges since ABI
/// 1.2; handle 0 with `len > 0` is a buffer range outside any family).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PnRgUse {
    pub key: PnRgResKey,
    pub stage: u32,
    pub access: u32,
    pub is_write: bool,
    pub addr: u64,
    pub len: u64,
}

impl PnRgUse {
    #[inline]
    fn range_use(&self) -> PnRgRangeUse {
        PnRgRangeUse {
            key: self.key,
            stage: self.stage,
            access: self.access,
            is_write: self.is_write,
            addr: self.addr,
            len: self.len,
        }
    }
}

/// What the replay knows when it is about to begin a pass.
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct PnRgPassDesc {
    /// Stable pass signature (image serials, formats, extent, first program); keys what is learned.
    pub signature: u64,
    pub attachments: *const PnRgUse,
    pub n_attachments: u32,
    /// Stages at which the first draw reads through texture or buffer pools (bindless).
    pub first_draw_pool_stages: u32,
    pub first_draw: *const PnRgUse,
    pub n_first_draw: u32,
    /// Index into the submission plan's passes (ABI 1.1), or `PN_RG_NO_PLAN`. Read by the rules
    /// (`rule_mask`, ABI 1.2): set it, a zeroed desc names pass 0.
    pub plan_pass: u32,
    pub first_draw_writes: bool,
}

pub const PN_RG_NO_PLAN: u32 = u32::MAX;

/// Summary of one planned pass from `SkeletonPlan`, with rule-gated load/store ops.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PnRgPlanPass {
    pub first_op: u32,
    pub last_op: u32,
    pub draws: u32,
    pub late_clears: u32,
    pub end_cause: u32,
    pub load: [u8; PN_RG_LOAD_SLOTS],
    pub store: [u8; PN_RG_LOAD_SLOTS],
    /// ABI 1.3: the queued clears folded into the load ops (bit k: the k-th clear queued for the
    /// pass, in order), 0 without rule L2; and how many were queued when the pass began.
    pub clear_fold: u16,
    pub clears_queued: u8,
}

/// The answer for a pass begin.
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct PnRgBegin {
    /// Record before vkCmdBeginRendering when `emit`.
    pub before_begin: PnRgBarrier,
    pub load: [u8; PN_RG_LOAD_SLOTS],
    pub store: [u8; PN_RG_LOAD_SLOTS],
    /// Any non-attachment use of a draw in this pass is a hit (tracker overflow).
    pub watch_all: bool,
    /// A draw that writes memory is a hit.
    pub writes_hit: bool,
    /// A draw reading through pools at stages outside this mask is a hit.
    pub pool_synced_stages: u32,
    /// Sorted by (kind, handle); see `PnRgWatch::hit`. Valid until the next call on this instance.
    pub watch: *const PnRgWatch,
    pub n_watch: u32,
}

/// What the replay saw when the pass ended.
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct PnRgPassEnd {
    pub color_writes: *const PnRgResKey,
    pub n_color_writes: u32,
    /// `handle == 0`: no depth/stencil attachment.
    pub depth: PnRgResKey,
    pub depth_wrote: bool,
    pub has_shader_writes: bool,
    pub need_transfer_after: bool,
    pub reads: *const PnRgUse,
    pub n_reads: u32,
    pub pool_read_stages: u32,
    /// Low 8 bits: why the pass ended (`PN_RG_END_*`); upper bits: `PN_RG_FB_*` flags.
    /// Counted for the shadow comparison; 1.0 does not act on it.
    pub fallback_bits: u32,
    /// Samples counted by the L6 proof query of this pass, or `u64::MAX`. Ignored in 1.0.
    pub occlusion_samples: u64,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct PnRgStatsV1 {
    pub tracker: PnRgStats,
    pub passes: u64,
    pub watch_hits: u64,
    pub watch_splits: u64,
    pub ops: u64,
    pub cb_switches: u64,
    pub bad_args: u64,
    pub panics: u64,
    pub wrong_thread: u64,
    pub poisoned: bool,
}

/// A barrier that orders everything before it against everything after it.
pub const PN_RG_FULL_BARRIER: PnRgBarrier = PnRgBarrier {
    src_stage: PN_RG_STAGE_ALL_COMMANDS,
    src_access: PN_RG_ACC_MEM_WRITE,
    dst_stage: PN_RG_STAGE_ALL_COMMANDS,
    dst_access: PN_RG_ACC_MEM_READ | PN_RG_ACC_MEM_WRITE,
    emit: true,
};

const CONSERVATIVE_BEGIN: PnRgBegin = PnRgBegin {
    before_begin: PN_RG_FULL_BARRIER,
    load: [PN_RG_LOAD_LOAD; PN_RG_LOAD_SLOTS],
    store: [PN_RG_STORE_STORE; PN_RG_LOAD_SLOTS],
    watch_all: false,
    writes_hit: false,
    pool_synced_stages: u32::MAX,
    watch: std::ptr::null(),
    n_watch: 0,
};

#[inline]
const fn abi_version() -> u32 {
    (PN_RG_ABI_MAJOR << 16) | PN_RG_ABI_MINOR
}

/// Borrow `n` items at `p`. `None` when `n > 0` and `p` is null or misaligned.
///
/// # Safety
/// `p` must point to `n` valid, initialized items for the duration of the borrow.
#[inline]
unsafe fn slice<'a, T>(p: *const T, n: u32) -> Option<&'a [T]> {
    if n == 0 {
        Some(&[])
    } else if p.is_null() || !p.is_aligned() {
        None
    } else {
        // SAFETY: the caller guarantees `p` points to `n` valid items.
        Some(unsafe { std::slice::from_raw_parts(p, n as usize) })
    }
}

/// Opaque instance: one per replay thread. Only the thread that created it may use it; a call
/// from any other thread touches nothing but an atomic counter, and the owner poisons the
/// instance at its next call. Other threads report the full barriers they record through a flag
/// that the replay thread passes on with `pn_rg_full_barrier`.
pub struct PnRenderGraph {
    owner: ThreadId,
    foreign_calls: AtomicU64,
    inner: UnsafeCell<Inner>,
    /// The shadow comparison's counters as of the last finished submission, readable from any
    /// thread without touching the owner's state.
    pub(crate) shadow_snapshot: std::sync::Mutex<crate::shadow::Snapshot>,
}

pub(crate) struct Inner {
    tracker: HazardTracker,
    pub(crate) config: PnRgConfig,
    poisoned: bool,
    signature: u64,
    active_sub: Option<u64>,
    pass_attachments: Vec<PnRgResKey>,
    watch: Vec<PnRgWatch>,
    scratch: Vec<PnRgRangeUse>,
    scratch_att: Vec<PnRgRangeUse>,
    stats: PnRgStatsV1,
    pub(crate) shadow: crate::shadow::ShadowState,
}

impl Inner {
    /// The backend's split policy, as the replay's side filled it from the HAL.
    pub(crate) fn policy(&self) -> PnSubmitPolicy {
        self.config.policy
    }
    /// The rules the replay applies (`PN_RG_RULE_*`).
    pub(crate) fn rules(&self) -> u32 {
        self.config.rule_mask
    }
}

impl PnRenderGraph {
    fn new(config: PnRgConfig) -> Self {
        Self {
            owner: std::thread::current().id(),
            foreign_calls: AtomicU64::new(0),
            shadow_snapshot: std::sync::Mutex::new(crate::shadow::Snapshot::default()),
            inner: UnsafeCell::new(Inner {
                tracker: HazardTracker::new(),
                config,
                poisoned: false,
                signature: 0,
                active_sub: None,
                pass_attachments: Vec::with_capacity(PN_RG_MAX_ATTACHMENTS),
                watch: Vec::with_capacity(64),
                scratch: Vec::with_capacity(64),
                scratch_att: Vec::with_capacity(PN_RG_MAX_ATTACHMENTS),
                shadow: crate::shadow::ShadowState::default(),
                stats: PnRgStatsV1::default(),
            }),
        }
    }

    /// The state, for the owner thread only. `None` on any other thread.
    ///
    /// # Safety
    /// The exported functions never nest, so the owner thread holds at most one borrow.
    #[allow(clippy::mut_from_ref)]
    pub(crate) unsafe fn enter(&self) -> Option<&mut Inner> {
        if std::thread::current().id() != self.owner {
            self.foreign_calls.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        // SAFETY: only the owner thread reaches this point, and calls do not nest.
        let inner = unsafe { &mut *self.inner.get() };
        let foreign = self.foreign_calls.load(Ordering::Relaxed);
        if foreign != 0 {
            inner.stats.wrong_thread = foreign;
            inner.poison();
        }
        Some(inner)
    }
}

impl Inner {
    /// Runs `f` unless the instance is poisoned; a panic poisons it.
    /// `None` means: answer conservatively.
    pub(crate) fn guarded<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        if self.poisoned {
            return None;
        }
        match catch_unwind(AssertUnwindSafe(|| f(self))) {
            Ok(r) => Some(r),
            Err(_) => {
                self.stats.panics += 1;
                self.poison();
                None
            }
        }
    }

    fn poison(&mut self) {
        self.poisoned = true;
        self.stats.poisoned = true;
        self.watch.clear();
        self.pass_attachments.clear();
    }

    /// # Safety
    /// The pointers in `desc` must be valid for their counts.
    unsafe fn pass_begin(&mut self, desc: &PnRgPassDesc) -> Result<PnRgBegin, ()> {
        // SAFETY: forwarded from the caller.
        let atts = unsafe { slice(desc.attachments, desc.n_attachments) }.ok_or(())?;
        // SAFETY: forwarded from the caller.
        let first = unsafe { slice(desc.first_draw, desc.n_first_draw) }.ok_or(())?;
        if atts.len() > PN_RG_MAX_ATTACHMENTS {
            return Err(());
        }
        self.stats.passes += 1;
        self.signature = desc.signature;
        self.pass_attachments.clear();
        self.pass_attachments.extend(atts.iter().map(|u| u.key));

        self.scratch_att.clear();
        self.scratch_att.extend(atts.iter().map(PnRgUse::range_use));
        self.scratch.clear();
        self.scratch.extend(first.iter().map(PnRgUse::range_use));
        let before_begin = self.tracker.prepare_pass_begin_ranges(
            desc.signature,
            &self.scratch_att,
            &self.scratch,
            desc.first_draw_pool_stages,
            desc.first_draw_writes,
        );

        self.tracker.watch_entries(&mut self.watch);
        let pass_atts = &self.pass_attachments;
        self.watch.retain(|w| !pass_atts.contains(&w.key));
        let (load, store) = self.planned_load_store(desc.plan_pass);
        Ok(PnRgBegin {
            before_begin,
            load,
            store,
            watch_all: self.tracker.wildcard_pending(),
            writes_hit: self.tracker.buffer_war_pending(),
            pool_synced_stages: self.tracker.pool_synced_stages(),
            watch: if self.watch.is_empty() {
                std::ptr::null()
            } else {
                self.watch.as_ptr()
            },
            n_watch: self.watch.len() as u32,
        })
    }

    /// # Safety
    /// `uses` must be valid for `n`.
    unsafe fn watch_hit(
        &mut self,
        uses: *const PnRgUse,
        n: u32,
        pool_stages: u32,
        draw_writes: bool,
    ) -> Result<u32, ()> {
        // SAFETY: forwarded from the caller.
        let uses = unsafe { slice(uses, n) }.ok_or(())?;
        self.stats.watch_hits += 1;
        self.scratch.clear();
        self.scratch.extend(uses.iter().map(PnRgUse::range_use));
        let split = self.tracker.check_mid_pass_draw_ranges(
            self.signature,
            &self.scratch,
            pool_stages,
            &self.pass_attachments,
            draw_writes,
        );
        if split {
            self.stats.watch_splits += 1;
            Ok(PN_RG_HAZARD_SPLIT)
        } else {
            Ok(PN_RG_HAZARD_NONE)
        }
    }

    /// # Safety
    /// The pointers in `end` must be valid for their counts.
    unsafe fn pass_end(&mut self, end: &PnRgPassEnd) -> Result<PnRgBarrier, ()> {
        // SAFETY: forwarded from the caller.
        let colors = unsafe { slice(end.color_writes, end.n_color_writes) }.ok_or(())?;
        // SAFETY: forwarded from the caller.
        let reads = unsafe { slice(end.reads, end.n_reads) }.ok_or(())?;
        self.scratch.clear();
        self.scratch.extend(reads.iter().map(PnRgUse::range_use));
        let depth = (end.depth.handle != 0).then_some(end.depth);
        let bar = self.tracker.on_pass_end_ranges(
            colors,
            depth,
            end.depth_wrote,
            &self.scratch,
            end.pool_read_stages,
            end.has_shader_writes,
            false,
            end.need_transfer_after,
        );
        self.pass_attachments.clear();
        self.watch.clear();
        Ok(bar)
    }

    /// # Safety
    /// `uses` must be valid for `n`.
    unsafe fn op(&mut self, uses: *const PnRgUse, n: u32) -> Result<PnRgBarrier, ()> {
        // SAFETY: forwarded from the caller.
        let uses = unsafe { slice(uses, n) }.ok_or(())?;
        self.stats.ops += 1;
        self.scratch.clear();
        self.scratch.extend(uses.iter().map(PnRgUse::range_use));
        let bar = self.tracker.prepare_image_ops_ranges(&self.scratch);
        for u in uses.iter().filter(|u| u.is_write) {
            self.tracker
                .record_write_range(u.key, u.addr, u.len, u.stage, u.access);
        }
        Ok(bar)
    }

    fn cb_switch(&mut self, mode: u32) -> Result<PnRgBarrier, ()> {
        self.stats.cb_switches += 1;
        match mode {
            PN_RG_CB_KEEP => Ok(PnRgBarrier::none()),
            PN_RG_CB_FLUSH => Ok(self.tracker.flush_all()),
            PN_RG_CB_FLUSH_WAIT => Ok(self.tracker.flush_for_host_wait()),
            _ => Err(()),
        }
    }

    fn planned_load_store(
        &self,
        plan_pass: u32,
    ) -> ([u8; PN_RG_LOAD_SLOTS], [u8; PN_RG_LOAD_SLOTS]) {
        let mut load = [PN_RG_LOAD_LOAD; PN_RG_LOAD_SLOTS];
        let mut store = [PN_RG_STORE_STORE; PN_RG_LOAD_SLOTS];
        if plan_pass == PN_RG_NO_PLAN {
            return (load, store);
        }
        let Some(pass) = self
            .active_sub
            .and_then(|s| self.shadow.plan_of(s))
            .and_then(|p| p.passes.get(plan_pass as usize))
        else {
            return (load, store);
        };
        if (self.config.rule_mask & PN_RG_RULE_L2_CLEAR) != 0 {
            for (dst, &src) in load.iter_mut().zip(pass.load.iter()) {
                if src == Load::Clear {
                    *dst = PN_RG_LOAD_CLEAR;
                }
            }
        }
        if (self.config.rule_mask & PN_RG_RULE_L1_DISCARD) != 0 {
            for (dst, &src) in store.iter_mut().zip(pass.store.iter()) {
                if src == Store::DontCare {
                    *dst = PN_RG_STORE_DONT_CARE;
                }
            }
        }
        (load, store)
    }

    fn stats(&self) -> PnRgStatsV1 {
        let mut s = self.stats;
        s.tracker = self.tracker.stats();
        s
    }
}

/// Runs `f` on the owner thread and writes its barrier to `out`. Returns 0, or -1 after
/// leaving the conservative full barrier in `out`.
///
/// # Safety
/// `rg` null or live; `out` non-null and writable.
unsafe fn barrier_call(
    rg: *mut PnRenderGraph,
    out: *mut PnRgBarrier,
    f: impl FnOnce(&mut Inner) -> Result<PnRgBarrier, ()>,
) -> i32 {
    // SAFETY: checked by the callers.
    unsafe { *out = PN_RG_FULL_BARRIER };
    // SAFETY: the caller guarantees `rg` is live or null.
    let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) else {
        return -1;
    };
    match inner.guarded(f) {
        Some(Ok(b)) => {
            // SAFETY: checked by the callers.
            unsafe { *out = b };
            0
        }
        Some(Err(())) => {
            inner.stats.bad_args += 1;
            -1
        }
        None => -1,
    }
}

// ---------------------------------------------------------------------------------------------
// Exported functions. Every one catches panics; a poisoned or misused instance answers with the
// conservative choice (full barrier, LOAD/STORE, no split) and keeps counting.
// ---------------------------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_abi_version() -> u32 {
    abi_version()
}

/// The draws a submission's part holds before it ends at the next pass boundary (ABI 1.6):
/// [`crate::plan::part_draws`], for the replay's `chunk_check` (vka_exec.c).
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_part_draws(chunk: u32, first: u32, part: u32) -> u32 {
    crate::plan::part_draws(chunk, first, part)
}

/// Returns null on a null config, a major version mismatch or a panic. Call it on the replay
/// thread: the creating thread owns the instance, and calls from any other thread are refused.
///
/// # Safety
/// `cfg` must be null or point to a valid `PnRgConfig`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_create(cfg: *const PnRgConfig) -> *mut PnRenderGraph {
    catch_unwind(|| {
        if cfg.is_null() {
            return std::ptr::null_mut();
        }
        // SAFETY: checked non-null; the caller guarantees validity.
        let cfg = unsafe { *cfg };
        if cfg.abi_version >> 16 != PN_RG_ABI_MAJOR {
            return std::ptr::null_mut();
        }
        crate::overwrite::l6_on_create(cfg.rule_mask & PN_RG_RULE_L6_OVERWRITE != 0);
        Box::into_raw(Box::new(PnRenderGraph::new(cfg)))
    })
    .unwrap_or(std::ptr::null_mut())
}

/// # Safety
/// `rg` must be null or a pointer from `pn_rg_create` not yet destroyed, and no other call on
/// it may run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_destroy(rg: *mut PnRenderGraph) {
    if rg.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: from pn_rg_create, destroyed once.
        drop(unsafe { Box::from_raw(rg) });
    }));
}

/// Writes the answer to `out` and returns 0, or writes the conservative answer and returns -1.
///
/// # Safety
/// `rg` from `pn_rg_create` or null; `desc` null or valid with its pointers valid for their
/// counts; `out` null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_pass_begin(
    rg: *mut PnRenderGraph,
    desc: *const PnRgPassDesc,
    out: *mut PnRgBegin,
) -> i32 {
    if out.is_null() {
        return -1;
    }
    // SAFETY: `out` checked non-null; the caller guarantees it is writable.
    unsafe { *out = CONSERVATIVE_BEGIN };
    // SAFETY: the caller guarantees `rg` is live or null.
    let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) else {
        return -1;
    };
    if desc.is_null() {
        inner.stats.bad_args += 1;
        return -1;
    }
    // SAFETY: checked non-null; the caller guarantees validity.
    let desc = unsafe { *desc };
    // SAFETY: the pointers inside `desc` are valid per this function's contract.
    match inner.guarded(|g| unsafe { g.pass_begin(&desc) }) {
        Some(Ok(b)) => {
            // SAFETY: checked above.
            unsafe { *out = b };
            0
        }
        Some(Err(())) => {
            inner.stats.bad_args += 1;
            -1
        }
        None => -1,
    }
}

/// Called only when a draw's use hits the watch set (`PnRgWatch::hit`), `watch_all`,
/// `writes_hit` or `pool_synced_stages`. Returns a `PN_RG_HAZARD_*` value.
///
/// # Safety
/// `rg` from `pn_rg_create` or null; `uses` valid for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_watch_hit(
    rg: *mut PnRenderGraph,
    uses: *const PnRgUse,
    n: u32,
    pool_stages: u32,
    draw_writes: bool,
) -> u32 {
    // SAFETY: the caller guarantees `rg` is live or null.
    let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) else {
        return PN_RG_HAZARD_NONE;
    };
    // SAFETY: `uses` is valid for `n` per this function's contract.
    match inner.guarded(|g| unsafe { g.watch_hit(uses, n, pool_stages, draw_writes) }) {
        Some(Ok(h)) => h,
        Some(Err(())) => {
            inner.stats.bad_args += 1;
            // A hit that cannot be evaluated: split, so the next pass begin synchronizes.
            PN_RG_HAZARD_SPLIT
        }
        None => PN_RG_HAZARD_NONE,
    }
}

/// # Safety
/// `rg` from `pn_rg_create` or null; `end` null or valid with its pointers valid for their
/// counts; `out` null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_pass_end(
    rg: *mut PnRenderGraph,
    end: *const PnRgPassEnd,
    out: *mut PnRgBarrier,
) -> i32 {
    if out.is_null() {
        return -1;
    }
    if end.is_null() {
        // SAFETY: `out` checked non-null.
        unsafe { *out = PN_RG_FULL_BARRIER };
        // SAFETY: the caller guarantees `rg` is live or null.
        if let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) {
            inner.stats.bad_args += 1;
        }
        return -1;
    }
    // SAFETY: checked non-null; the caller guarantees validity.
    let end = unsafe { *end };
    // SAFETY: `out` checked; the pointers inside `end` are valid per this function's contract.
    unsafe { barrier_call(rg, out, |g| g.pass_end(&end)) }
}

/// A copy, clear, dispatch, DLSS or other transfer outside a pass.
///
/// # Safety
/// `rg` from `pn_rg_create` or null; `uses` valid for `n`; `out` null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_op(
    rg: *mut PnRenderGraph,
    uses: *const PnRgUse,
    n: u32,
    out: *mut PnRgBarrier,
) -> i32 {
    if out.is_null() {
        return -1;
    }
    // SAFETY: `out` checked; `uses` valid per this function's contract.
    unsafe { barrier_call(rg, out, |g| g.op(uses, n)) }
}

/// Call before the old command buffer ends, with `PN_RG_CB_KEEP`, `PN_RG_CB_FLUSH` or
/// `PN_RG_CB_FLUSH_WAIT` (the host waits for it).
/// Record `out` into the old command buffer when `emit`.
///
/// # Safety
/// `rg` from `pn_rg_create` or null; `out` null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_cb_switch(
    rg: *mut PnRenderGraph,
    mode: u32,
    out: *mut PnRgBarrier,
) -> i32 {
    if out.is_null() {
        return -1;
    }
    // SAFETY: `out` checked.
    unsafe { barrier_call(rg, out, |g| g.cb_switch(mode)) }
}

/// Another thread recorded a full barrier into the replay's command buffer (capture, frame
/// generation, upscalers). That thread sets a flag; the replay thread calls this.
///
/// # Safety
/// `rg` from `pn_rg_create` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_full_barrier(rg: *mut PnRenderGraph) {
    // SAFETY: the caller guarantees `rg` is live or null.
    if let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) {
        let _ = inner.guarded(|g| g.tracker.on_full_barrier());
    }
}

/// Counters for the per-frame statistics line. From the replay thread; on any other thread
/// only `wrong_thread` is filled.
///
/// # Safety
/// `rg` from `pn_rg_create` or null; `out` null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_stats(rg: *mut PnRenderGraph, out: *mut PnRgStatsV1) {
    if out.is_null() {
        return;
    }
    let mut s = PnRgStatsV1::default();
    // SAFETY: the caller guarantees `rg` is live or null.
    if let Some(h) = unsafe { rg.as_ref() } {
        // SAFETY: calls do not nest.
        match unsafe { h.enter() } {
            Some(inner) => match catch_unwind(AssertUnwindSafe(|| inner.stats())) {
                Ok(v) => s = v,
                Err(_) => {
                    inner.stats.panics += 1;
                    inner.poison();
                    s.panics = inner.stats.panics;
                    s.poisoned = true;
                }
            },
            None => s.wrong_thread = h.foreign_calls.load(Ordering::Relaxed),
        }
    }
    // SAFETY: checked non-null.
    unsafe { *out = s };
}

/// Selects `sub` as the active submission for `pn_rg_pass_begin` (`plan_pass` lookup).
/// Returns 0 if a certain plan exists for `sub`, or -1 otherwise.
///
/// # Safety
/// `rg` from `pn_rg_create` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_plan_enter(rg: *mut PnRenderGraph, sub: u64) -> i32 {
    let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) else {
        return -1;
    };
    inner
        .guarded(|g| {
            if g.shadow.plan_of(sub).is_some() {
                g.active_sub = Some(sub);
                0
            } else {
                g.active_sub = None;
                -1
            }
        })
        .unwrap_or(-1)
}

/// Clears the active submission for `pn_rg_pass_begin`.
///
/// # Safety
/// `rg` from `pn_rg_create` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_plan_leave(rg: *mut PnRenderGraph) {
    if let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) {
        let _ = inner.guarded(|g| g.active_sub = None);
    }
}

/// Returns the number of planned passes for `sub`, or 0 if `sub` has no certain plan.
///
/// # Safety
/// `rg` from `pn_rg_create` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_plan_pass_count(rg: *mut PnRenderGraph, sub: u64) -> u32 {
    let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) else {
        return 0;
    };
    inner
        .guarded(|g| {
            g.shadow
                .plan_of(sub)
                .map_or(0, |p| u32::try_from(p.passes.len()).unwrap_or(u32::MAX))
        })
        .unwrap_or(0)
}

/// A planned pass with its rule-gated load and store ops and clear folds.
fn plan_pass(rule_mask: u32, pass: &PlannedPass) -> PnRgPlanPass {
    let mut load = [PN_RG_LOAD_LOAD; PN_RG_LOAD_SLOTS];
    let mut store = [PN_RG_STORE_STORE; PN_RG_LOAD_SLOTS];
    let l2 = rule_mask & PN_RG_RULE_L2_CLEAR != 0;
    if l2 {
        for (dst, &src) in load.iter_mut().zip(pass.load.iter()) {
            if src == Load::Clear {
                *dst = PN_RG_LOAD_CLEAR;
            }
        }
    }
    if (rule_mask & PN_RG_RULE_L1_DISCARD) != 0 {
        for (dst, &src) in store.iter_mut().zip(pass.store.iter()) {
            if src == Store::DontCare {
                *dst = PN_RG_STORE_DONT_CARE;
            }
        }
    }
    PnRgPlanPass {
        first_op: pass.first_op,
        last_op: pass.last_op,
        draws: pass.draws,
        late_clears: pass.late_clears,
        end_cause: pass.end.code(),
        load,
        store,
        clear_fold: if l2 { pass.clear_fold } else { 0 },
        clears_queued: pass.clears_queued,
    }
}

/// Writes `info` to `out` as the caller's header lays it out: a caller built with ABI 1.2 has
/// no room for the 1.3 fields.
///
/// # Safety
/// `out` non-null, aligned and writable for the caller's `PnRgPlanPass`.
unsafe fn write_plan_pass(out: *mut PnRgPlanPass, info: &PnRgPlanPass, abi_version: u32) {
    if abi_version & 0xffff >= 3 {
        // SAFETY: as this function's contract.
        unsafe { *out = *info };
    } else {
        let n = std::mem::offset_of!(PnRgPlanPass, clear_fold);
        // SAFETY: a 1.2 caller's struct is the first `n` bytes of this one.
        unsafe {
            std::ptr::copy_nonoverlapping((info as *const PnRgPlanPass).cast::<u8>(), out.cast(), n)
        };
    }
}

/// Writes rule-gated info for planned pass `pass_idx` of `sub` into `out`.
/// Returns 0 on success, or -1 on bad arguments or missing plan/pass.
///
/// # Safety
/// `rg` from `pn_rg_create` or null; `out` null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_plan_pass_info(
    rg: *mut PnRenderGraph,
    sub: u64,
    pass_idx: u32,
    out: *mut PnRgPlanPass,
) -> i32 {
    if out.is_null() || !out.is_aligned() {
        return -1;
    }
    let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) else {
        return -1;
    };
    inner
        .guarded(|g| {
            let Some(pass) = g
                .shadow
                .plan_of(sub)
                .and_then(|p| p.passes.get(pass_idx as usize))
            else {
                return -1;
            };
            // SAFETY: `out` checked non-null and aligned.
            unsafe {
                write_plan_pass(
                    out,
                    &plan_pass(g.config.rule_mask, pass),
                    g.config.abi_version,
                )
            };
            0
        })
        .unwrap_or(-1)
}

/// ABI 1.5: the rules `DM_VK_RG_RULES` (`rules`) names: -1 (any negative value) the default,
/// `PN_RG_RULES_DEFAULT`, else its bits (0 none).
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_rules(rules: i32) -> u32 {
    if rules < 0 {
        PN_RG_RULES_DEFAULT
    } else {
        rules as u32
    }
}

/// ABI 1.3: whether `DM_VK_RG_RULES` (`rules`, as `pn_rg_rules` reads it) applies rule `bit`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_rule_on(rules: i32, bit: u32) -> bool {
    pn_rg_rules(rules) & bit != 0
}

/// ABI 1.17: rule CLEAR_KEEP (`DM_VK_RG_RULES`, as `pn_rg_rules` reads it): whether the clears
/// queued for the next pass go on waiting for it when the replay asks for a pass end with cause
/// `why` (`PN_RG_END_*`) and no pass is open. Only a game barrier leaves them. `window_copies`:
/// copies of sparse windows are pending, which the end must record as before.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_clear_keep(why: u32, window_copies: bool, rules: i32) -> bool {
    why == PN_RG_END_BARRIER && !window_copies && pn_rg_rule_on(rules, PN_RG_RULE_CLEAR_KEEP)
}

/// ABI 1.3: the barrier at a pass's end (the replay's `rp_end`), from the colour output always,
/// the depth/stencil tests when the pass has a depth or stencil attachment, and every graphics
/// stage's shader writes when a draw of it stored, to every later command. `copy_next`: the
/// inline updates deferred in the pass are copied right after it (`ub_flush`); with rule B1 in
/// `rules` (`DM_VK_RG_RULES`, as `pn_rg_rules` reads it) the barrier then waits for every
/// stage and orders every access, which is what the copy's own barrier before it would add, so
/// the replay records one barrier instead of two. The source stage `ALL_COMMANDS` says so.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_end_barrier(
    depth: bool,
    shader_writes: bool,
    copy_next: bool,
    rules: i32,
) -> PnRgBarrier {
    let mut src = PN_RG_STAGE_COLOR_ATT_OUTPUT;
    let mut acc = PN_RG_ACC_COLOR_WRITE;
    if depth {
        src |= PN_RG_STAGE_EARLY_FRAG_TESTS | PN_RG_STAGE_LATE_FRAG_TESTS;
        acc |= PN_RG_ACC_DS_WRITE;
    }
    if shader_writes {
        src |= PN_RG_STAGE_ALL_GRAPHICS;
        acc |= PN_RG_ACC_SHADER_WRITE;
    }
    if copy_next && pn_rg_rule_on(rules, PN_RG_RULE_B1_UB_BARRIER) {
        src = PN_RG_STAGE_ALL_COMMANDS;
        acc |= PN_RG_ACC_MEM_READ | PN_RG_ACC_MEM_WRITE;
    }
    PnRgBarrier {
        src_stage: src,
        src_access: acc,
        dst_stage: PN_RG_STAGE_ALL_COMMANDS,
        dst_access: PN_RG_ACC_MEM_READ | PN_RG_ACC_MEM_WRITE,
        emit: true,
    }
}

/// A clear queued for a pass begin (`pn_rg_plan_fold`): the image it writes (the replay's
/// identity) and its rectangle.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PnRgQueuedClear {
    pub image: u64,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

/// ABI 1.3, rule L2 applied: of the `n` clears queued for the pass beginning at record `op_seq`
/// (render area `w` x `h`), those to fold into its load ops (bit k: `clears[k]`), or -1 when the
/// replay decides itself: L2 is not among the rules, the plan has no pass beginning there, or
/// another number of clears waits for it. A clear folds only when the plan folds it, it covers
/// exactly the render area, and every queued clear of its image folds too, so one image's clears
/// keep their order even where the replay's queue and the plan's differ.
///
/// # Safety
/// `rg` from `pn_rg_create` or null; `clears` valid for `n` entries (or null with `n` 0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_plan_fold(
    rg: *mut PnRenderGraph,
    sub: u64,
    op_seq: u32,
    clears: *const PnRgQueuedClear,
    n: u32,
    w: u32,
    h: u32,
) -> i32 {
    if n as usize > PENDING_CLEAR_CAP || (n > 0 && (clears.is_null() || !clears.is_aligned())) {
        return -1;
    }
    let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) else {
        return -1;
    };
    let c: &[PnRgQueuedClear] = if n == 0 {
        &[]
    } else {
        // SAFETY: valid for `n` entries per this function's contract.
        unsafe { std::slice::from_raw_parts(clears, n as usize) }
    };
    inner
        .guarded(|g| {
            if g.config.rule_mask & PN_RG_RULE_L2_CLEAR == 0 {
                return -1;
            }
            let pass = planned_at(g, sub, op_seq);
            g.shadow.note_plan_ask(pass.is_some());
            match pass {
                Some((queued, fold)) if usize::from(queued) == c.len() => {
                    i32::from(fold_mask(fold, c, w, h))
                }
                _ => -1,
            }
        })
        .unwrap_or(-1)
}

/// The plan's queued clear count and folds of the pass of `sub` beginning at record `op_seq`.
fn planned_at(g: &Inner, sub: u64, op_seq: u32) -> Option<(u8, u16)> {
    let p = g.shadow.plan_of(sub)?;
    let i = p.passes.partition_point(|x| x.first_op < op_seq);
    let pass = p.passes.get(i).filter(|x| x.first_op == op_seq)?;
    Some((pass.clears_queued, pass.clear_fold))
}

/// `pn_rg_plan_fold`'s rule: the plan's folds of clears covering exactly the render area, where
/// every clear of the image folds.
fn fold_mask(plan: u16, c: &[PnRgQueuedClear], w: u32, h: u32) -> u16 {
    let exact = |q: &PnRgQueuedClear| q.x == 0 && q.y == 0 && q.w == w && q.h == h;
    let m = c
        .iter()
        .enumerate()
        .filter(|&(k, q)| plan >> k & 1 != 0 && exact(q))
        .fold(0u16, |m, (k, _)| m | 1 << k);
    // Only a mixed queue can leave a folded clear sharing an image with a late clear.
    if m == 0 || m.count_ones() as usize == c.len() {
        return m;
    }
    c.iter()
        .enumerate()
        .filter(|&(k, q)| {
            m >> k & 1 != 0
                && c.iter()
                    .enumerate()
                    .all(|(j, o)| o.image != q.image || m >> j & 1 != 0)
        })
        .fold(0u16, |r, (k, _)| r | 1 << k)
}

/// ABI 1.3: fills the pixel shader's facts of a program bind (`PnRgProgramFacts`), as the
/// replay's side read them from crates/rt-pso (`pn_pso_facts_get`) and its shader entry
/// (`fout_mask`, the colour output locations: a blended target is written whatever components
/// the shader stores; `fcomp`, 8 bytes: the components it stores at each location, 0xf for all).
///
/// # Safety
/// `out` null or a writable `PnRgProgramFacts`; `fcomp` null or readable for 8 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_fs_facts(
    out: *mut PnRgProgramFacts,
    discard: bool,
    sample_mask: bool,
    depth_write: bool,
    unbounded_reads: u8,
    fout_mask: u8,
    fcomp: *const u8,
) {
    // SAFETY: null or readable for 8 bytes per this function's contract.
    let comps: [u8; 8] = if fcomp.is_null() {
        [0; 8]
    } else {
        unsafe { std::ptr::read_unaligned(fcomp.cast()) }
    };
    // SAFETY: null or writable per this function's contract.
    if let Some(o) = unsafe { out.as_mut() } {
        o.fs_full_outputs = (0..8)
            .filter(|&i| fout_mask >> i & 1 != 0 && comps[i] & 0xf == 0xf)
            .fold(0, |m, i| m | 1 << i);
        o.facts_known = true;
        o.fs_discard = discard;
        o.fs_sample_mask = sample_mask;
        o.fs_depth_write = depth_write;
        o.unbounded_reads = unbounded_reads;
        o.fs_outputs = fout_mask;
    }
}

/// ABI 1.3: as `pn_rg_plan_pass_info` for the planned pass of `sub` that begins at record
/// `op_seq` (the record a pass begin happens at, counted as `pn_rg_shadow_end` counts). Returns
/// -1 when the plan has no pass beginning there (the replay's passes went another way, or no
/// certain plan): the replay then decides itself.
///
/// # Safety
/// `rg` from `pn_rg_create` or null; `out` null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_plan_pass_at(
    rg: *mut PnRenderGraph,
    sub: u64,
    op_seq: u32,
    out: *mut PnRgPlanPass,
) -> i32 {
    if out.is_null() || !out.is_aligned() {
        return -1;
    }
    let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) else {
        return -1;
    };
    inner
        .guarded(|g| {
            let found = g.shadow.plan_of(sub).and_then(|p| {
                let i = p.passes.partition_point(|x| x.first_op < op_seq);
                p.passes.get(i).filter(|x| x.first_op == op_seq)
            });
            let info = found.map(|pass| plan_pass(g.config.rule_mask, pass));
            g.shadow.note_plan_ask(info.is_some());
            match info {
                Some(info) => {
                    // SAFETY: `out` checked non-null and aligned.
                    unsafe { write_plan_pass(out, &info, g.config.abi_version) };
                    0
                }
                None => -1,
            }
        })
        .unwrap_or(-1)
}

/// ABI 1.4: rule B3, whether a pass the replay begins at record `op_seq` of `sub` may overlap the
/// passes before it up to its pixel shaders (`SkeletonPlan::quiet_at`); false without rule B3
/// among the rules or without a certain plan (with `PN_RG_RULE_B3_EARLY`, a deferred one's marks
/// count).
///
/// # Safety
/// `rg` from `pn_rg_create` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_plan_quiet(rg: *mut PnRenderGraph, sub: u64, op_seq: u32) -> bool {
    let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) else {
        return false;
    };
    inner
        .guarded(|g| {
            let early = g.config.rule_mask & PN_RG_RULE_B3_EARLY != 0;
            let targets = g.config.rule_mask & PN_RG_RULE_B3_TARGETS != 0;
            g.config.rule_mask & PN_RG_RULE_B3_END_NARROW != 0
                && g.shadow.quiet_at(sub, op_seq, early, targets)
        })
        .unwrap_or(false)
}

/// Unified per-pass attachment ops returned by `pn_rg_pass_ops` (L7, L8, and L6).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PnRgPassOps {
    /// L7: depth/stencil aspects (`PN_RG_DS_*`) that may use `STORE_OP_NONE`.
    pub ds_none: u32,
    /// L8: colour slot bits that may use `STORE_OP_DONT_CARE`.
    pub l8_col_dc: u32,
    /// L8: depth/stencil aspects (`PN_RG_DS_*`) that may use `STORE_OP_DONT_CARE`.
    pub l8_ds_dc: u32,
    /// L6: colour slot bits that may use `LOAD_OP_DONT_CARE`.
    pub l6_dc: u32,
    /// L6 action: 0 = none, 1 = measure/recheck (bind occlusion query), 2 = dont_care applied.
    pub l6_action: i32,
}

/// ABI 1.15: unified L7 (`ds_none`), L8 (`l8_col_dc`/`l8_ds_dc`), and L6 (`l6_dc`/`l6_action`)
/// query for a pass begun at record `op_seq` of `sub`. Returns `true` if any rule acted.
///
/// # Safety
/// `rg` from `pn_rg_create` or null; `out` null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_pass_ops(
    rg: *mut PnRenderGraph,
    sub: u64,
    op_seq: u32,
    ds_present: u32,
    ds_kept: u32,
    area_w: u32,
    area_h: u32,
    samples: u32,
    l6_elig_mask: u32,
    l6_can_measure: bool,
    out: *mut PnRgPassOps,
) -> bool {
    if !out.is_null() {
        // SAFETY: checked non-null; caller guarantees writable.
        unsafe { *out = PnRgPassOps::default() };
    }
    let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) else {
        return false;
    };
    inner
        .guarded(|g| {
            let mut res = PnRgPassOps::default();
            let rules = g.config.rule_mask;
            let present = ds_present & (PN_RG_DS_DEPTH | PN_RG_DS_STENCIL);
            if present != 0 {
                let uses = g.shadow.ds_uses_at(sub, op_seq);
                let written = uses.map_or(DS_ALL, |u| u & (DS_DEPTH_WRITE | DS_STENCIL_WRITE));
                let none = [PN_RG_DS_DEPTH, PN_RG_DS_STENCIL]
                    .into_iter()
                    .filter(|&a| ds_bits(a) & written == 0)
                    .fold(0, |m, a| m | a)
                    & present
                    & !ds_kept;
                g.shadow.note_ds(present, uses, none);
                if rules & PN_RG_RULE_L7_DS_NONE != 0 {
                    res.ds_none = none;
                }
            }
            if rules & PN_RG_RULE_L8_DEAD_STORE != 0
                && let Some((c, ds)) = g.shadow.l8_dc_at(sub, op_seq)
            {
                res.l8_col_dc = c;
                res.l8_ds_dc = ds;
            }
            if rules & PN_RG_RULE_L6_OVERWRITE != 0
                && samples == 1
                && l6_elig_mask != 0
                && let Some(mark) = g.shadow.l6_at(sub, op_seq)
                && mark.mask != 0
                && mark.expected != 0
                && u64::from(area_w).saturating_mul(u64::from(area_h)) == mark.expected
                && (l6_elig_mask & u32::from(mark.mask)) == u32::from(mark.mask)
            {
                match crate::overwrite::l6_verdict_and_stage(
                    mark.pass_sig,
                    mark.draw_sig,
                    mark.expected,
                    l6_can_measure,
                ) {
                    crate::overwrite::Verdict::DontCare => {
                        res.l6_dc = u32::from(mark.mask);
                        res.l6_action = 2;
                    }
                    crate::overwrite::Verdict::Measure | crate::overwrite::Verdict::Recheck
                        if l6_can_measure =>
                    {
                        res.l6_action = 1;
                    }
                    _ => {}
                }
            }
            if !out.is_null() {
                // SAFETY: checked non-null; caller guarantees writable.
                unsafe { *out = res };
            }
            res.ds_none != 0 || res.l8_col_dc != 0 || res.l8_ds_dc != 0 || res.l6_action != 0
        })
        .unwrap_or(false)
}

/// ABI 1.15: binds the most recently staged L6 candidate to occlusion query ring `slot`.
/// Thread-safe; takes no `PnRenderGraph*`. Returns `false` if nothing is staged.
///
/// # Safety
/// `gen_out` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_l6_bind(slot: u32, gen_out: *mut u32) -> bool {
    if gen_out.is_null() {
        return false;
    }
    match crate::overwrite::l6_bind(slot as usize) {
        Some(epoch) => {
            // SAFETY: checked non-null; caller guarantees writable.
            unsafe { *gen_out = epoch };
            true
        }
        None => false,
    }
}

/// ABI 1.15: completes an L6 occlusion query on `slot` with generation `epoch`.
/// `samples == u64::MAX` means the result was unavailable. Thread-safe; takes no `PnRenderGraph*`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_l6_complete(slot: u32, epoch: u32, samples: u64) {
    let s = (samples != u64::MAX).then_some(samples);
    crate::overwrite::l6_complete(slot as usize, epoch, s);
}

/// ABI 1.15: permanently refuses the last L6 candidate seen (e.g. late feedback loop detected).
/// Thread-safe; takes no `PnRenderGraph*`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_l6_refuse_last() {
    crate::overwrite::l6_refuse_last();
}

/// ABI 1.11: rule L8, returns true and fills `*color_dc_mask` (slot bits `0..8`) and
/// `*ds_dc_mask` (`PN_RG_DS_*`) when a pass begun at op `at` of `sub` has at least one attachment
/// provably overwritten or discarded later in the same submission before any read or ambiguity
/// hazard. Returns false (with zeroed outputs) when L8 is disabled, no plan/mark exists, or no
/// attachment is provably dead.
///
/// # Safety
/// `rg` from `pn_rg_create` or null; `color_dc_mask` and `ds_dc_mask` null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_plan_dead_store(
    rg: *const PnRenderGraph,
    sub: u64,
    at: u32,
    color_dc_mask: *mut u32,
    ds_dc_mask: *mut u32,
) -> bool {
    if !color_dc_mask.is_null() {
        // SAFETY: checked non-null; caller guarantees writable.
        unsafe { *color_dc_mask = 0 };
    }
    if !ds_dc_mask.is_null() {
        // SAFETY: checked non-null; caller guarantees writable.
        unsafe { *ds_dc_mask = 0 };
    }
    let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) else {
        return false;
    };
    inner
        .guarded(|g| {
            if g.config.rule_mask & PN_RG_RULE_L8_DEAD_STORE == 0 {
                return false;
            }
            let Some((c, ds)) = g.shadow.l8_dc_at(sub, at) else {
                return false;
            };
            if c == 0 && ds == 0 {
                return false;
            }
            if !color_dc_mask.is_null() {
                // SAFETY: checked non-null; caller guarantees writable.
                unsafe { *color_dc_mask = c };
            }
            if !ds_dc_mask.is_null() {
                // SAFETY: checked non-null; caller guarantees writable.
                unsafe { *ds_dc_mask = ds };
            }
            true
        })
        .unwrap_or(false)
}

/// The uses (`DS_*`) of the aspects `aspects` (`PN_RG_DS_*`).
pub(crate) fn ds_bits(aspects: u32) -> u8 {
    (if aspects & PN_RG_DS_DEPTH != 0 {
        DS_DEPTH_READ | DS_DEPTH_WRITE
    } else {
        0
    }) | (if aspects & PN_RG_DS_STENCIL != 0 {
        DS_STENCIL_READ | DS_STENCIL_WRITE
    } else {
        0
    })
}

/// ABI 1.7: rule L7, of the aspects `present` (`PN_RG_DS_*`) of the depth/stencil attachment of
/// the pass the replay begins at record `op_seq` of `sub`, those it may store NONE: not in `kept`
/// (written at the begin: a clear folded into the load op or run late in the pass) and written
/// by no draw or clear on its depth target from there up to the next work op or transform
/// feedback end (`SkeletonPlan::ds_uses_at`; a submission with render conditions from memory is
/// answered before their outcomes, a draw or clear they may skip counted as done). 0 without
/// rule L7 among the rules, without a certain plan or without an aspect; the answer is counted for the comparison either way, and
/// checked against `PN_RG_FB_DS_WROTE` at the pass's end (only when every aspect present was
/// answered NONE: the replay notes a write of either).
///
/// # Safety
/// `rg` from `pn_rg_create` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_plan_ds(
    rg: *mut PnRenderGraph,
    sub: u64,
    op_seq: u32,
    present: u32,
    kept: u32,
) -> u32 {
    let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) else {
        return 0;
    };
    let present = present & (PN_RG_DS_DEPTH | PN_RG_DS_STENCIL);
    if present == 0 {
        return 0;
    }
    inner
        .guarded(|g| {
            let uses = g.shadow.ds_uses_at(sub, op_seq);
            let written = uses.map_or(DS_ALL, |u| u & (DS_DEPTH_WRITE | DS_STENCIL_WRITE));
            let none = [PN_RG_DS_DEPTH, PN_RG_DS_STENCIL]
                .into_iter()
                .filter(|&a| ds_bits(a) & written == 0)
                .fold(0, |m, a| m | a)
                & present
                & !kept;
            g.shadow.note_ds(present, uses, none);
            if g.config.rule_mask & PN_RG_RULE_L7_DS_NONE != 0 {
                none
            } else {
                0
            }
        })
        .unwrap_or(0)
}

/// The replay's binding kinds (`DMSH_VK_KIND_*`, dmsh_abi_vk.h) that read neither images nor
/// memory a pass may write: uniform buffers (cbuf, c1, the driver's and the support buffer) and
/// samplers (by slot, texture slot, ID, uniform, c2 array, pool, the fallback array).
const KINDS_QUIET: [u8; 11] = [1, 2, 3, 4, 11, 12, 13, 15, 17, 19, 24];
/// Kinds that read buffer memory: storage buffers (by slot, by address in a uniform buffer, a
/// compute uniform read as one), buffer textures, the raw global memory table, the fallback array
/// of buffer textures (`DMSH_VK_KIND_SBUF`, `SBUF_UBO`, `UBO_PTR`, `TBUF`, `GMEM_MAP`, `TEX_DYN`).
const KINDS_BUFFER: [u8; 6] = [5, 6, 7, 9, 20, 23];
/// Kinds that write: the raw-memory write log, and a binding not placed (`DMSH_VK_KIND_GMEM_LOG`,
/// `DMSH_VK_KIND_UNKNOWN`); flags that write: `DMSH_VK_BF_RW`, `DMSH_VK_BF_ATOMIC`.
const KINDS_WRITE: [u8; 2] = [21, 255];
const FLAGS_WRITE: u8 = 1 | 2;
/// `DMSH_VK_BF_NOSLOT`.
const FLAG_NOSLOT: u8 = 8;

/// ABI 1.4: what a shader's `n` binding records use (`PN_RG_USE_*`): the replay's
/// `dmsh_vk_bind` records, `stride` bytes apart, each with its kind at byte `kind_at` and its
/// flags at byte `flags_at`.
///
/// # Safety
/// `binds` readable for `n` records of `stride` bytes (or null with `n` 0); `kind_at` and
/// `flags_at` below `stride`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_shader_use(
    binds: *const u8,
    kind_at: usize,
    flags_at: usize,
    stride: usize,
    n: u32,
) -> u32 {
    if binds.is_null() || kind_at >= stride || flags_at >= stride {
        return if n == 0 {
            0
        } else {
            PN_RG_USE_WRITES | PN_RG_USE_READS
        };
    }
    (0..n as usize).fold(0, |u, j| {
        // SAFETY: within the `n` records per this function's contract.
        let (kind, flags) = unsafe {
            let r = binds.add(j * stride);
            (*r.add(kind_at), *r.add(flags_at))
        };
        let w = flags & FLAGS_WRITE != 0 || KINDS_WRITE.contains(&kind);
        u | if w { PN_RG_USE_WRITES } else { 0 }
            | if flags & FLAG_NOSLOT != 0 {
                PN_RG_USE_NOSLOT
            } else {
                0
            }
            | if KINDS_QUIET.contains(&kind) {
                0
            } else if !w && KINDS_BUFFER.contains(&kind) {
                PN_RG_USE_BUF_READS
            } else {
                PN_RG_USE_READS
            }
    })
}

/// ABI 1.8: whether a shader before the pixel shader with the uses `use_` (`pn_rg_shader_use`)
/// makes its draws loud for rule B3 under the rules `rules` (a buffer read only with
/// `PN_RG_RULE_B3_BUFFERS` among them is not).
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_use_loud(use_: u32, rules: u32) -> bool {
    let loud = PN_RG_USE_WRITES
        | PN_RG_USE_READS
        | if rules & PN_RG_RULE_B3_BUFFERS != 0 {
            0
        } else {
            PN_RG_USE_BUF_READS
        };
    use_ & loud != 0
}

/// Compare two render-target texture handles: by initialization serial when `use_serial` is set
/// and both serials are non-zero, otherwise by raw pointer value.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_tex_same(
    ptr_a: u64,
    serial_a: u64,
    ptr_b: u64,
    serial_b: u64,
    use_serial: bool,
) -> bool {
    if use_serial && serial_a != 0 && serial_b != 0 {
        serial_a == serial_b
    } else {
        ptr_a == ptr_b
    }
}

/// Returns `true` if the plan for `sub` schedules a command buffer part split before `op_seq`.
///
/// # Safety
/// `rg` from `pn_rg_create` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_plan_is_split(
    rg: *mut PnRenderGraph,
    sub: u64,
    op_seq: u32,
) -> bool {
    let Some(inner) = (unsafe { rg.as_ref() }).and_then(|h| unsafe { h.enter() }) else {
        return false;
    };
    inner
        .guarded(|g| {
            g.shadow
                .plan_of(sub)
                .is_some_and(|p| p.splits.binary_search(&op_seq).is_ok())
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::PnRgResKind;

    fn cfg() -> PnRgConfig {
        PnRgConfig {
            abi_version: abi_version(),
            ..Default::default()
        }
    }

    fn img(h: u64) -> PnRgResKey {
        PnRgResKey {
            handle: h,
            kind: PnRgResKind::Image as u8,
        }
    }

    fn color_att(h: u64) -> PnRgUse {
        PnRgUse {
            key: img(h),
            stage: PN_RG_STAGE_COLOR_ATT_OUTPUT,
            access: PN_RG_ACC_COLOR_WRITE,
            is_write: true,
            ..Default::default()
        }
    }

    fn frag_sample(h: u64) -> PnRgUse {
        PnRgUse {
            key: img(h),
            stage: PN_RG_STAGE_FRAGMENT_SHADER,
            access: PN_RG_ACC_SHADER_READ,
            is_write: false,
            ..Default::default()
        }
    }

    fn vert_sample(h: u64) -> PnRgUse {
        PnRgUse {
            stage: PN_RG_STAGE_VERTEX_SHADER,
            ..frag_sample(h)
        }
    }

    fn create() -> *mut PnRenderGraph {
        let c = cfg();
        let rg = unsafe { pn_rg_create(&c) };
        assert!(!rg.is_null());
        rg
    }

    fn desc(sig: u64, atts: &[PnRgUse], first: &[PnRgUse]) -> PnRgPassDesc {
        PnRgPassDesc {
            signature: sig,
            attachments: atts.as_ptr(),
            n_attachments: atts.len() as u32,
            first_draw_pool_stages: 0,
            first_draw: first.as_ptr(),
            n_first_draw: first.len() as u32,
            plan_pass: PN_RG_NO_PLAN,
            first_draw_writes: false,
        }
    }

    fn begin(rg: *mut PnRenderGraph, sig: u64, atts: &[PnRgUse], first: &[PnRgUse]) -> PnRgBegin {
        let d = desc(sig, atts, first);
        let mut out = CONSERVATIVE_BEGIN;
        assert_eq!(unsafe { pn_rg_pass_begin(rg, &d, &mut out) }, 0);
        out
    }

    fn end(rg: *mut PnRenderGraph, colors: &[PnRgResKey]) -> PnRgBarrier {
        let e = PnRgPassEnd {
            color_writes: colors.as_ptr(),
            n_color_writes: colors.len() as u32,
            depth: PnRgResKey::default(),
            depth_wrote: false,
            has_shader_writes: false,
            need_transfer_after: false,
            reads: std::ptr::null(),
            n_reads: 0,
            pool_read_stages: 0,
            fallback_bits: 0,
            occlusion_samples: u64::MAX,
        };
        let mut out = PnRgBarrier::none();
        assert_eq!(unsafe { pn_rg_pass_end(rg, &e, &mut out) }, 0);
        out
    }

    fn watch_of(b: &PnRgBegin) -> Vec<PnRgWatch> {
        if b.n_watch == 0 {
            return Vec::new();
        }
        unsafe { std::slice::from_raw_parts(b.watch, b.n_watch as usize) }.to_vec()
    }

    /// The replay's check in C, applied to one use.
    fn c_side_hits(b: &PnRgBegin, u: &PnRgUse) -> bool {
        b.watch_all
            || (u.is_write && b.writes_hit)
            || watch_of(b)
                .iter()
                .find(|w| w.key == u.key)
                .is_some_and(|w| w.hit(u.stage, u.access, u.is_write))
    }

    fn stats(rg: *mut PnRenderGraph) -> PnRgStatsV1 {
        let mut st = PnRgStatsV1::default();
        unsafe { pn_rg_stats(rg, &mut st) };
        st
    }

    #[test]
    fn version_and_create_checks() {
        assert_eq!(pn_rg_abi_version() >> 16, PN_RG_ABI_MAJOR);
        assert!(unsafe { pn_rg_create(std::ptr::null()) }.is_null());
        let bad = PnRgConfig {
            abi_version: (PN_RG_ABI_MAJOR + 1) << 16,
            ..Default::default()
        };
        assert!(unsafe { pn_rg_create(&bad) }.is_null());
        let minor = PnRgConfig {
            abi_version: (PN_RG_ABI_MAJOR << 16) | 7,
            ..Default::default()
        };
        let rg = unsafe { pn_rg_create(&minor) };
        assert!(!rg.is_null());
        unsafe { pn_rg_destroy(rg) };
        unsafe { pn_rg_destroy(std::ptr::null_mut()) };
    }

    #[test]
    fn written_attachment_is_watched_and_a_sampling_draw_splits_the_pass() {
        let rg = create();
        let b0 = begin(rg, 1, &[color_att(10)], &[]);
        assert!(!b0.before_begin.emit);
        assert_eq!(b0.load, [PN_RG_LOAD_LOAD; PN_RG_LOAD_SLOTS]);
        assert_eq!(b0.store, [PN_RG_STORE_STORE; PN_RG_LOAD_SLOTS]);
        assert!(
            !end(rg, &[img(10)]).emit,
            "the pass-end barrier is deferred"
        );

        // The next pass renders elsewhere; its first draw samples nothing.
        let b1 = begin(rg, 2, &[color_att(20)], &[]);
        let w = watch_of(&b1);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].key, img(10));
        assert!(w[0].pending_write);

        // A later draw samples image 10: the C check hits, Rust says split.
        let s = [frag_sample(10)];
        assert!(c_side_hits(&b1, &s[0]));
        assert!(
            !c_side_hits(&b1, &frag_sample(30)),
            "untracked images never call into Rust"
        );
        assert_eq!(
            unsafe { pn_rg_watch_hit(rg, s.as_ptr(), 1, 0, false) },
            PN_RG_HAZARD_SPLIT
        );

        // The split pass begins with the sampling draw first: barrier before begin, fragment only.
        end(rg, &[img(20)]);
        let b2 = begin(rg, 2, &[color_att(20)], &s);
        assert!(b2.before_begin.emit);
        assert_ne!(b2.before_begin.dst_stage & PN_RG_STAGE_FRAGMENT_SHADER, 0);
        assert_eq!(b2.before_begin.dst_stage & PN_RG_STAGE_VERTEX_SHADER, 0);
        assert!(
            !c_side_hits(&b2, &s[0]),
            "already visible to fragment reads"
        );
        assert!(
            c_side_hits(&b2, &vert_sample(10)),
            "but not to vertex reads"
        );

        let st = stats(rg);
        assert_eq!((st.passes, st.watch_hits, st.watch_splits), (3, 1, 1));
        assert!(!st.poisoned);
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn a_read_with_an_unsynced_access_hits_even_at_a_synced_stage() {
        let rg = create();
        begin(rg, 1, &[color_att(10)], &[]);
        end(rg, &[img(10)]);
        // The first draw samples image 10: SHADER_READ at FRAGMENT becomes visible before begin.
        let b = begin(rg, 2, &[color_att(20)], &[frag_sample(10)]);
        assert!(b.before_begin.emit);
        assert!(!c_side_hits(&b, &frag_sample(10)));
        // A later draw reads it as a uniform buffer at FRAGMENT: same stage, other access.
        let ub = PnRgUse {
            access: PN_RG_ACC_UNIFORM_READ,
            ..frag_sample(10)
        };
        assert!(c_side_hits(&b, &ub), "UNIFORM_READ was not made visible");
        assert_eq!(
            unsafe { pn_rg_watch_hit(rg, &ub, 1, 0, false) },
            PN_RG_HAZARD_SPLIT
        );
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn the_watch_check_agrees_with_the_tracker_on_every_single_use() {
        // For each kind of use after a written attachment, C's watch check must hit whenever the
        // tracker reports a hazard (a miss would be a missing barrier).
        let uses = [
            frag_sample(10),
            vert_sample(10),
            PnRgUse {
                access: PN_RG_ACC_UNIFORM_READ,
                ..frag_sample(10)
            },
            PnRgUse {
                is_write: true,
                access: PN_RG_ACC_SHADER_WRITE,
                ..frag_sample(10)
            },
            frag_sample(11),
        ];
        for first in [None, Some(frag_sample(10)), Some(vert_sample(10))] {
            for u in uses {
                let rg = create();
                begin(rg, 1, &[color_att(10)], &[]);
                end(rg, &[img(10)]);
                let f: Vec<PnRgUse> = first.into_iter().collect();
                let b = begin(rg, 2, &[color_att(20)], &f);
                let c_hit = c_side_hits(&b, &u);
                let hazard =
                    unsafe { pn_rg_watch_hit(rg, &u, 1, 0, u.is_write) } == PN_RG_HAZARD_SPLIT;
                assert!(
                    c_hit || !hazard,
                    "missed hazard: first {first:?}, use {u:?}"
                );
                unsafe { pn_rg_destroy(rg) };
            }
        }
    }

    #[test]
    fn misaligned_arrays_are_refused() {
        let rg = create();
        let raw = [0u64; 16]; // 8-byte aligned, so one byte in is misaligned for PnRgUse
        let p = raw.as_ptr().cast::<u8>().wrapping_add(1).cast::<PnRgUse>();
        let mut bar = PnRgBarrier::none();
        assert_eq!(unsafe { pn_rg_op(rg, p, 1, &mut bar) }, -1);
        assert_eq!(bar, PN_RG_FULL_BARRIER);
        assert_eq!(stats(rg).bad_args, 1);
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn own_attachments_are_not_watched() {
        let rg = create();
        begin(rg, 1, &[color_att(10)], &[]);
        end(rg, &[img(10)]);
        let b = begin(rg, 1, &[color_att(10)], &[]);
        assert!(watch_of(&b).is_empty());
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn a_learned_signature_needs_no_call_into_rust_in_the_next_frame() {
        let rg = create();
        for frame in 0..2 {
            begin(rg, 1, &[color_att(10)], &[]);
            end(rg, &[img(10)]);
            let b = begin(rg, 2, &[color_att(20)], &[]);
            let s = frag_sample(10);
            if frame == 0 {
                assert!(!b.before_begin.emit);
                assert!(c_side_hits(&b, &s));
                assert_eq!(
                    unsafe { pn_rg_watch_hit(rg, &s, 1, 0, false) },
                    PN_RG_HAZARD_SPLIT
                );
            } else {
                assert!(b.before_begin.emit, "learned from the split in frame 0");
                assert!(!c_side_hits(&b, &s), "no FFI call for the same read again");
            }
            end(rg, &[img(20)]);
            let mut bar = PnRgBarrier::none();
            assert_eq!(unsafe { pn_rg_cb_switch(rg, PN_RG_CB_FLUSH, &mut bar) }, 0);
        }
        assert_eq!(stats(rg).watch_hits, 1);
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn cb_switch_flush_makes_pending_writes_visible_and_keep_records_nothing() {
        let rg = create();
        begin(rg, 1, &[color_att(10)], &[]);
        end(rg, &[img(10)]);
        let mut bar = PnRgBarrier::none();
        assert_eq!(unsafe { pn_rg_cb_switch(rg, PN_RG_CB_KEEP, &mut bar) }, 0);
        assert!(!bar.emit);
        assert_eq!(unsafe { pn_rg_cb_switch(rg, PN_RG_CB_FLUSH, &mut bar) }, 0);
        assert!(bar.emit);
        assert_ne!(bar.src_stage & PN_RG_STAGE_COLOR_ATT_OUTPUT, 0);
        assert_eq!(unsafe { pn_rg_cb_switch(rg, PN_RG_CB_FLUSH, &mut bar) }, 0);
        assert!(!bar.emit, "nothing left to flush");
        assert_eq!(unsafe { pn_rg_cb_switch(rg, 99, &mut bar) }, -1);
        assert_eq!(bar, PN_RG_FULL_BARRIER);
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn op_reading_a_pending_write_gets_a_transfer_barrier_and_op_writes_are_tracked() {
        let rg = create();
        begin(rg, 1, &[color_att(10)], &[]);
        end(rg, &[img(10)]);
        let copy = [
            PnRgUse {
                key: img(10),
                stage: PN_RG_STAGE_TRANSFER,
                access: PN_RG_ACC_TRANSFER_READ,
                is_write: false,
                ..Default::default()
            },
            PnRgUse {
                key: img(11),
                stage: PN_RG_STAGE_TRANSFER,
                access: PN_RG_ACC_TRANSFER_WRITE,
                is_write: true,
                ..Default::default()
            },
        ];
        let mut bar = PnRgBarrier::none();
        assert_eq!(unsafe { pn_rg_op(rg, copy.as_ptr(), 2, &mut bar) }, 0);
        assert!(bar.emit);
        assert_eq!(bar.dst_stage, PN_RG_STAGE_TRANSFER);
        let b = begin(rg, 3, &[color_att(20)], &[]);
        assert!(
            c_side_hits(&b, &frag_sample(11)),
            "the copy destination is a pending write"
        );
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn bad_arguments_answer_conservatively_without_poisoning() {
        let rg = create();
        let mut d = desc(1, &[], &[]);
        d.attachments = std::ptr::null();
        d.n_attachments = 2;
        let mut out = CONSERVATIVE_BEGIN;
        out.pool_synced_stages = 0;
        assert_eq!(unsafe { pn_rg_pass_begin(rg, &d, &mut out) }, -1);
        assert_eq!(out.before_begin, PN_RG_FULL_BARRIER);
        assert_eq!(out.pool_synced_stages, u32::MAX);
        assert_eq!(
            unsafe { pn_rg_pass_begin(rg, std::ptr::null(), &mut out) },
            -1
        );
        assert_eq!(
            unsafe { pn_rg_pass_begin(std::ptr::null_mut(), &d, &mut out) },
            -1
        );
        assert_eq!(
            unsafe { pn_rg_watch_hit(rg, std::ptr::null(), 1, 0, false) },
            PN_RG_HAZARD_SPLIT
        );
        let mut bar = PnRgBarrier::none();
        assert_eq!(
            unsafe { pn_rg_pass_end(rg, std::ptr::null(), &mut bar) },
            -1
        );
        assert_eq!(bar, PN_RG_FULL_BARRIER);
        let too_many = [color_att(1); PN_RG_MAX_ATTACHMENTS + 1];
        let d2 = desc(1, &too_many, &[]);
        assert_eq!(unsafe { pn_rg_pass_begin(rg, &d2, &mut out) }, -1);
        let st = stats(rg);
        assert_eq!(st.bad_args, 5);
        assert!(!st.poisoned);
        begin(rg, 1, &[color_att(10)], &[]);
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn a_panic_poisons_the_instance_and_later_calls_stay_conservative() {
        let rg = create();
        let inner = unsafe { (*rg).enter() }.unwrap();
        // The injected panic prints its message; the process-wide hook is left alone because
        // tests run in parallel.
        assert!(
            inner
                .guarded(|_| -> u32 { panic!("injected panic (expected)") })
                .is_none()
        );

        let atts = [color_att(10)];
        let d = desc(1, &atts, &[]);
        let mut out = CONSERVATIVE_BEGIN;
        assert_eq!(unsafe { pn_rg_pass_begin(rg, &d, &mut out) }, -1);
        assert_eq!(out.before_begin, PN_RG_FULL_BARRIER);
        let s = frag_sample(10);
        assert_eq!(
            unsafe { pn_rg_watch_hit(rg, &s, 1, 0, false) },
            PN_RG_HAZARD_NONE
        );
        let mut bar = PnRgBarrier::none();
        assert_eq!(unsafe { pn_rg_cb_switch(rg, PN_RG_CB_KEEP, &mut bar) }, -1);
        assert_eq!(bar, PN_RG_FULL_BARRIER);
        let st = stats(rg);
        assert!(st.poisoned);
        assert_eq!(st.panics, 1);
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn a_call_from_another_thread_is_refused_and_poisons_at_the_next_owner_call() {
        let rg = create();
        let addr = rg as usize;
        std::thread::spawn(move || {
            let p = addr as *mut PnRenderGraph;
            let mut bar = PnRgBarrier::none();
            assert_eq!(unsafe { pn_rg_cb_switch(p, PN_RG_CB_KEEP, &mut bar) }, -1);
            assert_eq!(bar, PN_RG_FULL_BARRIER);
            let mut st = PnRgStatsV1::default();
            unsafe { pn_rg_stats(p, &mut st) };
            assert_eq!(st.wrong_thread, 2, "both foreign calls are counted");
        })
        .join()
        .unwrap();
        let st = stats(rg);
        assert_eq!(st.wrong_thread, 2);
        assert!(st.poisoned);
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn abi_layout_is_stable() {
        use std::mem::{align_of, size_of};
        assert_eq!(size_of::<PnSubmitPolicy>(), 8);
        assert_eq!(size_of::<PnRgConfig>(), 20);
        assert_eq!(size_of::<PnRgResKey>(), 16);
        assert_eq!(size_of::<PnRgUse>(), 48);
        assert_eq!(align_of::<PnRgUse>(), 8);
        assert_eq!(size_of::<PnRgWatch>(), 32);
        assert_eq!(size_of::<PnRgBegin>(), 64);
        assert_eq!(size_of::<PnRgBarrier>(), 20);
        assert_eq!(size_of::<PnRgPassDesc>(), 48);
        assert_eq!(size_of::<PnRgPassEnd>(), 72);
    }

    #[test]
    fn cb_switch_flush_wait_flushes_to_host_and_clears_watch() {
        let rg = create();
        begin(rg, 1, &[color_att(10)], &[]);
        end(rg, &[img(10)]);
        let mut bar = PnRgBarrier::none();
        assert_eq!(
            unsafe { pn_rg_cb_switch(rg, PN_RG_CB_FLUSH_WAIT, &mut bar) },
            0
        );
        assert!(bar.emit);
        assert_ne!(bar.dst_stage & PN_RG_STAGE_HOST, 0);
        assert_ne!(bar.dst_access & PN_RG_ACC_HOST_READ, 0);
        let b = begin(rg, 2, &[color_att(20)], &[]);
        assert!(watch_of(&b).is_empty());
        assert_eq!(
            unsafe { pn_rg_cb_switch(rg, PN_RG_CB_FLUSH_WAIT, &mut bar) },
            0
        );
        assert!(!bar.emit);
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn texel_buffer_reads_through_fam_mem_trigger_watch_and_split_when_overlapping() {
        let rg = create();
        let fam_key = PnRgResKey {
            handle: 0xBEEF,
            kind: PnRgResKind::FamMem as u8,
        };
        let write_op = PnRgUse {
            key: fam_key,
            stage: PN_RG_STAGE_TRANSFER,
            access: PN_RG_ACC_TRANSFER_WRITE,
            is_write: true,
            addr: 0x1000,
            len: 0x200,
        };
        let mut bar = PnRgBarrier::none();
        assert_eq!(unsafe { pn_rg_op(rg, &write_op, 1, &mut bar) }, 0);

        let b = begin(rg, 10, &[color_att(1)], &[]);
        let disjoint = PnRgUse {
            key: fam_key,
            stage: PN_RG_STAGE_FRAGMENT_SHADER,
            access: PN_RG_ACC_SHADER_READ,
            is_write: false,
            addr: 0x2000,
            len: 0x200,
        };
        assert!(c_side_hits(&b, &disjoint));
        assert_eq!(
            unsafe { pn_rg_watch_hit(rg, &disjoint, 1, 0, false) },
            PN_RG_HAZARD_NONE
        );

        let overlap = PnRgUse {
            addr: 0x1100,
            ..disjoint
        };
        assert!(c_side_hits(&b, &overlap));
        assert_eq!(
            unsafe { pn_rg_watch_hit(rg, &overlap, 1, 0, false) },
            PN_RG_HAZARD_SPLIT
        );
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn texel_buffer_war_via_pass_end_reads_tracks_ranges() {
        let rg = create();
        let fam_key = PnRgResKey {
            handle: 0xCAFE,
            kind: PnRgResKind::FamMem as u8,
        };
        let tbuf_read = PnRgUse {
            key: fam_key,
            stage: PN_RG_STAGE_FRAGMENT_SHADER,
            access: PN_RG_ACC_SHADER_READ,
            is_write: false,
            addr: 0x1000,
            len: 0x200,
        };
        begin(rg, 1, &[color_att(10)], &[]);
        let e = PnRgPassEnd {
            color_writes: std::ptr::null(),
            n_color_writes: 0,
            depth: PnRgResKey::default(),
            depth_wrote: false,
            has_shader_writes: false,
            need_transfer_after: false,
            reads: &tbuf_read,
            n_reads: 1,
            pool_read_stages: 0,
            fallback_bits: 0,
            occlusion_samples: u64::MAX,
        };
        let mut bar = PnRgBarrier::none();
        assert_eq!(unsafe { pn_rg_pass_end(rg, &e, &mut bar) }, 0);

        let disjoint_write = PnRgUse {
            key: fam_key,
            stage: PN_RG_STAGE_TRANSFER,
            access: PN_RG_ACC_TRANSFER_WRITE,
            is_write: true,
            addr: 0x2000,
            len: 0x200,
        };
        assert_eq!(unsafe { pn_rg_op(rg, &disjoint_write, 1, &mut bar) }, 0);
        assert!(!bar.emit);

        let overlap_write = PnRgUse {
            addr: 0x1100,
            ..disjoint_write
        };
        assert_eq!(unsafe { pn_rg_op(rg, &overlap_write, 1, &mut bar) }, 0);
        assert!(bar.emit);
        assert_eq!(bar.src_stage, PN_RG_STAGE_FRAGMENT_SHADER);
        assert_eq!(bar.dst_stage, PN_RG_STAGE_TRANSFER);
        unsafe { pn_rg_destroy(rg) };
    }

    #[test]
    fn plan_query_abi_and_rule_gated_pass_begin_work() {
        use crate::shadow::{
            PnRgAttachment, PnRgProgramFacts, PnRgShadowHooks, PnRgShadowSwitches, PnRgTargets,
            pn_rg_shadow_done, pn_rg_shadow_submit,
        };
        use rt_ir::{
            OP_CLEAR_COLOR, OP_DISCARD, OP_DRAW, OP_END, OP_SET_RT, PClearColor, PDiscard, PSetRt,
        };
        use std::collections::HashMap;
        use std::ffi::c_void;

        struct W(HashMap<u64, Vec<u8>>);
        unsafe extern "C" fn seg(ctx: *mut c_void, h: u64, len: *mut usize) -> *const u8 {
            let w = unsafe { &*(ctx as *const W) };
            match w.0.get(&h) {
                Some(v) => {
                    unsafe { *len = v.len() };
                    v.as_ptr()
                }
                None => std::ptr::null(),
            }
        }
        unsafe extern "C" fn tgts(_: *mut c_void, rt: *const c_void, out: *mut PnRgTargets) {
            let rt = unsafe { &*(rt as *const PSetRt) };
            let out = unsafe { &mut *out };
            out.n_colors = 1;
            out.width = 1280;
            out.height = 720;
            out.layers = 1;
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
        unsafe extern "C" fn bnd(
            _: *mut c_void,
            p: u64,
            s: u32,
            out: *mut PnRgProgramFacts,
        ) -> u32 {
            unsafe {
                *out = PnRgProgramFacts {
                    key: p,
                    writing_stages: 0,
                    tf_capture: false,
                    bound: p != 0,
                    known: true,
                    ..Default::default()
                }
            };
            s
        }
        fn mk(op: u32, pay: &[u8]) -> Vec<u8> {
            let sz = (8 + pay.len()).div_ceil(8) * 8;
            let mut v = Vec::with_capacity(sz);
            v.extend_from_slice(&op.to_le_bytes());
            v.extend_from_slice(&(sz as u32).to_le_bytes());
            v.extend_from_slice(pay);
            v.resize(sz, 0);
            v
        }
        let mut rt: PSetRt = unsafe { std::mem::zeroed() };
        rt.n = 1;
        rt.color[0] = 7;
        let mut cc: PClearColor = unsafe { std::mem::zeroed() };
        cc.mask = 0xf;
        let dc = PDiscard { index: 0, kind: 0 };
        let mut seg_bytes = [
            mk(OP_SET_RT, unsafe {
                std::slice::from_raw_parts((&rt as *const PSetRt).cast(), size_of::<PSetRt>())
            }),
            mk(OP_CLEAR_COLOR, unsafe {
                std::slice::from_raw_parts(
                    (&cc as *const PClearColor).cast(),
                    size_of::<PClearColor>(),
                )
            }),
            mk(OP_DRAW, &[0u8; 64]),
            mk(OP_DISCARD, unsafe {
                std::slice::from_raw_parts((&dc as *const PDiscard).cast(), size_of::<PDiscard>())
            }),
            mk(OP_END, &[]),
        ]
        .concat();
        let w = W(HashMap::from([(0x1000u64, std::mem::take(&mut seg_bytes))]));
        let h = PnRgShadowHooks {
            ctx: (&w as *const W).cast_mut().cast(),
            segment: Some(seg),
            targets: Some(tgts),
            bind: Some(bnd),
            program: None,
            captures: None,
        };
        let sw = PnRgShadowSwitches {
            chunk_draws: 150,
            chunk_pass_draws: 150,
            max_parts: 32,
            pass_keep: true,
            bar_keep: true,
            pass_clears: true,
            mdi_kinds: 0,
            mdi_max_draws: 0,
            chunk_first_draws: 0,
            tf_pass: false,
        };
        let handles = [0x1000u64];

        // 1. Default rule_mask == 0 stays conservative (LOAD/STORE).
        let rg0 = create();
        assert_eq!(
            unsafe { pn_rg_shadow_submit(rg0, 1, 42, handles.as_ptr(), 1, &h, &sw) },
            0
        );
        assert_eq!(unsafe { pn_rg_plan_enter(rg0, 42) }, 0);
        assert_eq!(unsafe { pn_rg_plan_pass_count(rg0, 42) }, 1);
        let mut d0 = desc(1, &[color_att(7)], &[]);
        d0.plan_pass = 0;
        let mut b0 = CONSERVATIVE_BEGIN;
        assert_eq!(unsafe { pn_rg_pass_begin(rg0, &d0, &mut b0) }, 0);
        assert_eq!(b0.load[0], PN_RG_LOAD_LOAD);
        assert_eq!(b0.store[0], PN_RG_STORE_STORE);
        let one = [PnRgQueuedClear {
            w: 1280,
            h: 720,
            ..Default::default()
        }];
        assert_eq!(
            unsafe { pn_rg_plan_fold(rg0, 42, 0, one.as_ptr(), 1, 1280, 720) },
            -1,
            "L2 is not among the rules"
        );
        // without L2 nothing folds, though the plan saw the clear queued
        let mut i0 = PnRgPlanPass::default();
        assert_eq!(unsafe { pn_rg_plan_pass_info(rg0, 42, 0, &mut i0) }, 0);
        assert_eq!((i0.clear_fold, i0.clears_queued), (0, 1));
        unsafe { pn_rg_plan_leave(rg0) };
        unsafe { pn_rg_shadow_done(rg0, 42) };
        unsafe { pn_rg_destroy(rg0) };

        // 2. With L1 + L2 enabled, pass_begin and pass_info return CLEAR + DONT_CARE.
        let c12 = PnRgConfig {
            rule_mask: PN_RG_RULE_L1_DISCARD | PN_RG_RULE_L2_CLEAR,
            ..cfg()
        };
        let rg1 = unsafe { pn_rg_create(&c12) };
        assert_eq!(
            unsafe { pn_rg_shadow_submit(rg1, 1, 42, handles.as_ptr(), 1, &h, &sw) },
            0
        );
        assert_eq!(unsafe { pn_rg_plan_enter(rg1, 42) }, 0);
        let mut b1 = CONSERVATIVE_BEGIN;
        assert_eq!(unsafe { pn_rg_pass_begin(rg1, &d0, &mut b1) }, 0);
        assert_eq!(b1.load[0], PN_RG_LOAD_CLEAR);
        assert_eq!(b1.store[0], PN_RG_STORE_DONT_CARE);
        let mut info = PnRgPlanPass::default();
        assert_eq!(unsafe { pn_rg_plan_pass_info(rg1, 42, 0, &mut info) }, 0);
        assert_eq!(info.draws, 1);
        assert_eq!(info.load[0], PN_RG_LOAD_CLEAR);
        assert_eq!(info.store[0], PN_RG_STORE_DONT_CARE);
        assert!(!unsafe { pn_rg_plan_is_split(rg1, 42, 0) });
        // the queued clear folds into the load op; asked by the record the pass begins at
        assert_eq!((info.clear_fold, info.clears_queued), (1, 1));
        let mut at = PnRgPlanPass::default();
        assert_eq!(
            unsafe { pn_rg_plan_pass_at(rg1, 42, info.first_op, &mut at) },
            0
        );
        assert_eq!(at, info);
        assert_eq!(
            unsafe { pn_rg_plan_pass_at(rg1, 42, info.first_op + 1, &mut at) },
            -1
        );
        assert_eq!(
            unsafe { pn_rg_plan_pass_at(rg1, 43, info.first_op, &mut at) },
            -1
        );
        assert_eq!(
            unsafe { pn_rg_plan_pass_at(rg1, 42, info.first_op, std::ptr::null_mut()) },
            -1
        );
        // the replay asks with its queued clears: one, of exactly the render area
        let whole = PnRgQueuedClear {
            image: 7,
            w: 1280,
            h: 720,
            ..Default::default()
        };
        let fold = |c: &[PnRgQueuedClear], op| unsafe {
            pn_rg_plan_fold(rg1, 42, op, c.as_ptr(), c.len() as u32, 1280, 720)
        };
        assert_eq!(fold(&[whole], info.first_op), 1);
        assert_eq!(
            fold(&[whole, whole], info.first_op),
            -1,
            "another queue length"
        );
        assert_eq!(
            fold(&[whole], info.first_op + 1),
            -1,
            "no pass begins there"
        );
        let part = PnRgQueuedClear { w: 640, ..whole };
        assert_eq!(fold(&[part], info.first_op), 0, "not the render area");
        assert_eq!(size_of::<PnRgPlanPass>(), 44);
        assert_eq!(size_of::<PnRgQueuedClear>(), 24);
        unsafe { pn_rg_plan_leave(rg1) };
        unsafe { pn_rg_shadow_done(rg1, 42) };
        unsafe { pn_rg_destroy(rg1) };

        // 3. A caller built with ABI 1.2 gets its 40 bytes, nothing past them.
        let c12_old = PnRgConfig {
            abi_version: (PN_RG_ABI_MAJOR << 16) | 2,
            ..c12
        };
        let rg2 = unsafe { pn_rg_create(&c12_old) };
        assert_eq!(
            unsafe { pn_rg_shadow_submit(rg2, 1, 42, handles.as_ptr(), 1, &h, &sw) },
            0
        );
        let mut old = PnRgPlanPass {
            clear_fold: 0xbeef,
            clears_queued: 0x77,
            ..Default::default()
        };
        assert_eq!(unsafe { pn_rg_plan_pass_info(rg2, 42, 0, &mut old) }, 0);
        assert_eq!((old.draws, old.load[0]), (1, PN_RG_LOAD_CLEAR));
        assert_eq!((old.clear_fold, old.clears_queued), (0xbeef, 0x77));
        unsafe { pn_rg_shadow_done(rg2, 42) };
        unsafe { pn_rg_destroy(rg2) };
    }

    #[test]
    fn clear_fold_handles_the_full_queue_and_the_highest_slot() {
        let clear = PnRgQueuedClear {
            image: 1,
            w: 10,
            h: 10,
            ..Default::default()
        };
        let mut queue = [clear; PENDING_CLEAR_CAP];
        assert_eq!(fold_mask(u16::MAX, &[], 10, 10), 0);
        assert_eq!(fold_mask(0, &queue, 10, 10), 0);
        assert_eq!(fold_mask(u16::MAX, &queue, 10, 10), u16::MAX);
        // A shifted clear keeps its aliases late but leaves the last image independent.
        queue[0].x = 1;
        queue[PENDING_CLEAR_CAP - 1].image = 2;
        assert_eq!(fold_mask(u16::MAX, &queue, 10, 10), 1 << 15);
    }

    #[test]
    fn a_clear_folds_only_with_every_clear_of_its_image() {
        let c = |image, w| PnRgQueuedClear {
            image,
            w,
            h: 10,
            ..Default::default()
        };
        // image 1: a partial clear the plan leaves late, then a whole one it folds
        assert_eq!(fold_mask(0b10, &[c(1, 5), c(1, 10)], 10, 10), 0);
        // image 2 alone folds; image 1's whole clear waits for its partial one
        assert_eq!(
            fold_mask(0b110, &[c(1, 5), c(1, 10), c(2, 10)], 10, 10),
            0b100
        );
        // two whole clears of one image fold together
        assert_eq!(fold_mask(0b11, &[c(1, 10), c(1, 10)], 10, 10), 0b11);
        // the plan's fold of a clear not of the area is not taken, nor its image's others
        assert_eq!(fold_mask(0b11, &[c(1, 9), c(1, 10)], 10, 10), 0);
    }

    #[test]
    fn a_shaders_bindings_tell_whether_it_reads_or_writes() {
        // records of 4 bytes, the kind at byte 0 and the flags at byte 2
        let rec = |k: u8, f: u8| [k, 0, f, 0];
        let call =
            |r: &[[u8; 4]]| unsafe { pn_rg_shader_use(r.as_ptr().cast(), 0, 2, 4, r.len() as u32) };
        // uniform buffers and samplers only
        assert_eq!(call(&[rec(1, 0), rec(4, 0), rec(11, 0), rec(24, 0)]), 0);
        // a texture, a texture pool, a storage image read
        for k in [8, 18, 10] {
            assert_eq!(call(&[rec(1, 0), rec(k, 0)]), PN_RG_USE_READS, "kind {k}");
        }
        // buffer memory read only: storage buffers, buffer textures, raw global memory
        for k in [5, 6, 7, 9, 20, 23] {
            assert_eq!(
                call(&[rec(1, 0), rec(k, 0)]),
                PN_RG_USE_BUF_READS,
                "kind {k}"
            );
        }
        // rule B3 takes a buffer read only as quiet with B3_BUFFERS among its rules
        let b = PN_RG_RULE_B3_BUFFERS;
        assert!(pn_rg_use_loud(PN_RG_USE_BUF_READS, 0));
        assert!(!pn_rg_use_loud(PN_RG_USE_BUF_READS, b));
        assert!(pn_rg_use_loud(PN_RG_USE_BUF_READS | PN_RG_USE_READS, b));
        assert!(pn_rg_use_loud(PN_RG_USE_WRITES, b));
        assert!(!pn_rg_use_loud(0, 0));
        // written: by flag, the write log, a binding not placed
        let rw = PN_RG_USE_READS | PN_RG_USE_WRITES;
        assert_eq!(call(&[rec(5, 1)]), rw);
        assert_eq!(call(&[rec(10, 2)]), rw);
        assert_eq!(call(&[rec(21, 0)]), rw);
        assert_eq!(call(&[rec(255, 0)]), rw);
        // nothing to read, or records it cannot read
        assert_eq!(unsafe { pn_rg_shader_use(std::ptr::null(), 0, 2, 4, 0) }, 0);
        assert_eq!(
            unsafe { pn_rg_shader_use(std::ptr::null(), 0, 2, 4, 1) },
            rw
        );
        assert_eq!(call(&[]), 0);
    }

    #[test]
    fn a_slot_not_told_changes_no_rule() {
        let call =
            |r: &[[u8; 2]]| unsafe { pn_rg_shader_use(r.as_ptr().cast(), 0, 1, 2, r.len() as u32) };
        for kind in 0..=255 {
            for flags in 0..=255 {
                let with = call(&[[1, 0], [kind, flags | FLAG_NOSLOT]]);
                let without = call(&[[1, 0], [kind, flags & !FLAG_NOSLOT]]);
                assert_eq!(with, without | PN_RG_USE_NOSLOT, "{kind} {flags}");
                assert_eq!(without & PN_RG_USE_NOSLOT, 0);
                for rules in [0, PN_RG_RULE_B3_BUFFERS, u32::MAX] {
                    assert_eq!(pn_rg_use_loud(with, rules), pn_rg_use_loud(without, rules));
                }
            }
        }
    }

    #[test]
    fn the_fs_facts_fill_their_fields() {
        let mut f = PnRgProgramFacts {
            key: 5,
            known: true,
            ..Default::default()
        };
        let comps = [0xf, 0, 0x7, 0, 0, 0, 0, 0];
        unsafe { pn_rg_fs_facts(&mut f, true, false, true, 2, 0b101, comps.as_ptr()) };
        assert!(f.facts_known && f.fs_discard && !f.fs_sample_mask && f.fs_depth_write);
        assert_eq!((f.unbounded_reads, f.fs_outputs, f.key), (2, 0b101, 5));
        // location 2 stores rgb only: not written whole
        assert_eq!(f.fs_full_outputs, 0b1);
        unsafe { pn_rg_fs_facts(&mut f, false, false, false, 0, 0b1, std::ptr::null()) };
        assert_eq!(f.fs_full_outputs, 0);
        unsafe {
            pn_rg_fs_facts(
                std::ptr::null_mut(),
                true,
                true,
                true,
                3,
                0xff,
                comps.as_ptr(),
            )
        };
    }

    #[test]
    fn rules_apply_when_set_and_the_default_is_b1_b2_b3() {
        assert_eq!(pn_rg_rules(-1), 0x36f80);
        assert_eq!(pn_rg_rules(-7), PN_RG_RULES_DEFAULT);
        assert_eq!(pn_rg_rules(2), PN_RG_RULE_L2_CLEAR);
        assert!(pn_rg_rule_on(-1, PN_RG_RULE_B2_UB_KEEP));
        assert!(!pn_rg_rule_on(-1, PN_RG_RULE_L2_CLEAR));
        assert!(pn_rg_rule_on(-1, PN_RG_RULE_B3_END_NARROW));
        assert!(pn_rg_rule_on(-1, PN_RG_RULE_L7_DS_NONE));
        assert!(pn_rg_rule_on(-1, PN_RG_RULE_B3_EARLY));
        assert!(pn_rg_rule_on(-1, PN_RG_RULE_B3_BUFFERS));
        assert!(pn_rg_rule_on(-1, PN_RG_RULE_RT_SERIAL_KEEP));
        assert!(pn_rg_rule_on(-1, PN_RG_RULE_L8_DEAD_STORE));
        assert!(pn_rg_rule_on(-1, PN_RG_RULE_B3_TARGETS));
        assert_eq!(PN_RG_RULE_B3_CLEAR_ONLY, 262144);
        assert_eq!(PN_RG_RULES_DEFAULT & PN_RG_RULE_B3_CLEAR_ONLY, 0);
        assert!(!pn_rg_rule_on(-1, PN_RG_RULE_B3_CLEAR_ONLY));
        assert_eq!(PN_RG_RULE_CLEAR_KEEP, 524288);
        let keep = (PN_RG_RULES_DEFAULT | PN_RG_RULE_CLEAR_KEEP) as i32;
        assert!(pn_rg_clear_keep(PN_RG_END_BARRIER, false, keep));
        assert!(!pn_rg_clear_keep(PN_RG_END_BARRIER, true, keep));
        assert!(!pn_rg_clear_keep(PN_RG_END_BARRIER, false, -1));
        for why in [
            PN_RG_END_TARGETS,
            PN_RG_END_IMAGE_PREP,
            PN_RG_END_SUBMISSION,
        ] {
            assert!(!pn_rg_clear_keep(why, false, keep));
        }
        assert!(!pn_rg_rule_on(-1, PN_RG_RULE_CLEAR_KEEP));
        assert!(pn_rg_rule_on(
            (PN_RG_RULES_DEFAULT | PN_RG_RULE_CLEAR_KEEP) as i32,
            PN_RG_RULE_CLEAR_KEEP
        ));
        assert!(pn_rg_rule_on(
            (PN_RG_RULES_DEFAULT | PN_RG_RULE_B3_CLEAR_ONLY) as i32,
            PN_RG_RULE_B3_CLEAR_ONLY
        ));
        assert_eq!(pn_rg_rules(0), 0);
        assert!(!pn_rg_rule_on(0, PN_RG_RULE_B2_UB_KEEP));
        assert!(!pn_rg_rule_on(
            PN_RG_RULE_B1_UB_BARRIER as i32,
            PN_RG_RULE_B2_UB_KEEP
        ));
        assert!(pn_rg_rule_on(0x180, PN_RG_RULE_B2_UB_KEEP));
    }

    #[test]
    fn the_pass_end_barrier_takes_the_copy_after_it_only_with_rule_b1() {
        let all_rw = PN_RG_ACC_MEM_READ | PN_RG_ACC_MEM_WRITE;
        let b = pn_rg_end_barrier(false, false, false, -1);
        assert_eq!(
            (b.src_stage, b.src_access, b.dst_stage, b.dst_access, b.emit),
            (
                PN_RG_STAGE_COLOR_ATT_OUTPUT,
                PN_RG_ACC_COLOR_WRITE,
                PN_RG_STAGE_ALL_COMMANDS,
                all_rw,
                true
            )
        );
        // the depth/stencil tests when attached, every graphics stage when a draw stored
        let b = pn_rg_end_barrier(true, true, false, 0);
        assert_eq!(
            b.src_stage,
            PN_RG_STAGE_COLOR_ATT_OUTPUT
                | PN_RG_STAGE_EARLY_FRAG_TESTS
                | PN_RG_STAGE_LATE_FRAG_TESTS
                | PN_RG_STAGE_ALL_GRAPHICS
        );
        assert_eq!(
            b.src_access,
            PN_RG_ACC_COLOR_WRITE | PN_RG_ACC_DS_WRITE | PN_RG_ACC_SHADER_WRITE
        );
        // a copy next: only with B1 does the barrier take it on
        for rules in [0, PN_RG_RULE_L2_CLEAR as i32] {
            assert_eq!(
                pn_rg_end_barrier(true, false, true, rules).src_stage & PN_RG_STAGE_ALL_COMMANDS,
                0
            );
        }
        assert_eq!(
            pn_rg_end_barrier(true, false, true, -1).src_stage,
            PN_RG_STAGE_ALL_COMMANDS
        );
        let b = pn_rg_end_barrier(true, false, true, PN_RG_RULE_B1_UB_BARRIER as i32);
        assert_eq!(b.src_stage, PN_RG_STAGE_ALL_COMMANDS);
        assert_eq!(
            b.src_access,
            PN_RG_ACC_COLOR_WRITE | PN_RG_ACC_DS_WRITE | all_rw
        );
        // B1 alone, no copy next: unchanged
        let b = pn_rg_end_barrier(false, false, false, PN_RG_RULE_B1_UB_BARRIER as i32);
        assert_eq!(b.src_stage, PN_RG_STAGE_COLOR_ATT_OUTPUT);
    }

    #[test]
    fn pn_rg_tex_same_covers_zero_and_reused_serials() {
        // Different pointers, same non-zero serial: equal iff use_serial is true.
        assert!(pn_rg_tex_same(0x100, 42, 0x200, 42, true));
        assert!(!pn_rg_tex_same(0x100, 42, 0x200, 42, false));
        // Serial 0 on either or both sides always falls back to pointer comparison.
        assert!(!pn_rg_tex_same(0x100, 0, 0x200, 42, true));
        assert!(!pn_rg_tex_same(0x100, 42, 0x200, 0, true));
        assert!(!pn_rg_tex_same(0x100, 0, 0x200, 0, true));
        assert!(pn_rg_tex_same(0x100, 0, 0x100, 0, true));
        assert!(pn_rg_tex_same(0x100, 0, 0x100, 42, true));
        // Same pointer, different non-zero serials (re-initialized object): unequal with use_serial.
        assert!(!pn_rg_tex_same(0x100, 42, 0x100, 43, true));
        assert!(pn_rg_tex_same(0x100, 42, 0x100, 43, false));
        // Different pointers and different non-zero serials: always unequal.
        assert!(!pn_rg_tex_same(0x100, 42, 0x200, 43, true));
        assert!(!pn_rg_tex_same(0x100, 42, 0x200, 43, false));
        // Default rule mask enables RT_SERIAL_KEEP, L8_DEAD_STORE, and B3_TARGETS.
        assert_eq!(PN_RG_RULES_DEFAULT, 0x36f80);
        assert_ne!(PN_RG_RULES_DEFAULT & PN_RG_RULE_RT_SERIAL_KEEP, 0);
        assert_ne!(PN_RG_RULES_DEFAULT & PN_RG_RULE_L8_DEAD_STORE, 0);
        assert_eq!(PN_RG_RULE_B3_TARGETS, 131072);
        assert_ne!(PN_RG_RULES_DEFAULT & PN_RG_RULE_B3_TARGETS, 0);
        assert!(pn_rg_rule_on(-1, PN_RG_RULE_B3_TARGETS));
        assert!(!pn_rg_rule_on(94080, PN_RG_RULE_B3_TARGETS));
        assert!(pn_rg_rule_on(
            PN_RG_RULE_B3_TARGETS as i32,
            PN_RG_RULE_B3_TARGETS
        ));
    }
}
