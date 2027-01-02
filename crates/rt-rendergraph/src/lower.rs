// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Lowers one submission's command records (crates/rt-ir) into planner ops, the way the replay reads
// them: render targets, scissor, program bindings and rasterizer discard carry over from earlier
// submissions of the same queue, exactly as the replay keeps its per-queue state.
//
// Every record becomes exactly one `PlanOp`, named by the record's position in the submission's
// walk (JUMP, CALL and END are not records of the walk); a `PlanOp::State`, which most are, is
// counted and not kept.

use std::mem::offset_of;

use rt_ir::{
    DISCARD_DS, IrError, OP_ALPHA_REF, OP_BARRIER, OP_BEGIN, OP_BIND_IMG, OP_BIND_PROGRAM,
    OP_BIND_SAMP, OP_BIND_SSBO, OP_BIND_STATE, OP_BIND_TEX, OP_BIND_TEX1, OP_BIND_UBO,
    OP_BIND_UBO_SMALL, OP_BIND_VATTR, OP_BIND_VBUF, OP_BIND_VBUF1, OP_BIND_VSTREAM, OP_BLEND_COLOR,
    OP_CLEAR_COLOR, OP_CLEAR_DS, OP_COPY_STRIDE, OP_DEPTH_CLAMP, OP_DEPTH_RANGE, OP_DISCARD,
    OP_DRAW, OP_DRAW_IDX, OP_FENCE_SYNC, OP_MIN_SIZE, OP_PATCH_SIZE, OP_POLY_OFFSET,
    OP_PRIM_RESTART, OP_PUSH_CONST, OP_RAST_DISCARD, OP_RENDER_COND, OP_REPORT_COUNTER,
    OP_RESET_COUNTER, OP_SCISSOR, OP_SET_RT, OP_SET_SAMP_POOL, OP_SET_TEX_POOL, OP_SIGNAL_EVENT,
    OP_STENCIL, OP_TF_BIND, OP_TF_STATE, OP_TILED_CACHE, OP_UPDATE_UB, OP_VIEWPORTS, OP_VP_SWIZZLE,
    OP_WAIT_EVENT, OP_WAIT_SYNC, PBindBuf, PBindProgram, PBindState, PBindUboSmall, PBindVbuf,
    PBindVbuf1, PClearColor, PClearDs, PDepthClamp, PDiscard, PDraw, PDrawIdx, PRastDiscard,
    PRenderCond, PScissor, PSetRt, PTfState, PUpdateUb, PViewports, PVpSwizzle, Record,
};

use crate::abi::{PN_RG_DS_DEPTH, PN_RG_DS_STENCIL};
use crate::plan::{
    AttId, BufRead, ByteRange, COLORS_UNKNOWN, ClearTarget, DS_ALL, DS_DEPTH_READ, DS_DEPTH_WRITE,
    DS_STENCIL_READ, DS_STENCIL_WRITE, DiscardTarget, DrawReads, L6Mark, PlanOp, READ_ARGS_CPU,
    READ_COUNT, READ_INDEX, READ_INDEX_GPU, READ_INDIRECT, READ_SSBO, READ_UBO, READ_VBUF, Rect,
    RtSet, Run, SkeletonConfig, SkeletonPlan, plan_listed,
};
use crate::shadow::att_identity;

/// Stages a program has, by NVN stage bit (vertex 0, fragment 1, geometry 2, tess control 3,
/// tess evaluation 4, compute 5, task 6, mesh 7).
pub(crate) const STAGE_FRAGMENT: u32 = 1;
pub(crate) const STAGE_COMPUTE: u32 = 5;
/// The task and mesh stages.
const MESH_STAGES: u32 = 0xc0;
const STAGES: usize = 8;
/// More records than this in one submission is taken for a broken walk (the IR view itself stops
/// at 2^26); it bounds the memory one submission's lowering can take.
pub(crate) const MAX_LOWERED_OPS: usize = 1 << 22;

/// What the replay knows about a program bound for draws.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ProgramFacts {
    /// The replay's stable identity of the program: its own copy of the program together with
    /// its serial (what `pn_nvn_prog_unbinds` retires by), never the record's pointer.
    pub key: u64,
    /// NVN stage bits whose shader writes memory: storage or atomic access, and a geometry shader
    /// with transform feedback output (the replay's `draw_writes`).
    pub writing_stages: u32,
    /// Its draws capture while transform feedback is on if its vertex shader does
    /// ([`Facts::captures`]). Refusals at draw time (full buffers, device limits, staging, mesh
    /// draws) stay runtime and show as mismatches.
    pub tf_capture: bool,
    /// The replay's vertex shader, for [`Facts::captures`].
    pub vertex: u64,
    /// The replay could tell the facts without side effects (its shaders were resolved before);
    /// a draw with an unknown program makes the comparison uncertain.
    pub known: bool,
    /// No shader of it before the pixel shader reads an image or memory or writes memory
    /// (rule B3: its draws need nothing of the passes before them before their pixel shaders).
    pub pre_frag_quiet: bool,
    /// Rule L8: every bound shader stage (including fragment) is known to read no images/textures
    /// (`PN_RG_USE_READS`), write no memory (`PN_RG_USE_WRITES`), and have no unbounded image reads.
    /// Defaults to `false` (conservative: may read images).
    pub img_read_free: bool,
    /// The pixel shader's facts, when its module was scanned.
    pub fs: Option<FsFacts>,
}

/// What a program's pixel shader does that the stream does not show (crates/rt-pso's scan).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct FsFacts {
    /// Colour output locations it has, bit per target (a superset: an output of another number
    /// class than its target is dropped at the draw).
    pub outputs: u8,
    /// Output locations whose four components it stores.
    pub full_outputs: u8,
    pub discard: bool,
    pub sample_mask: bool,
    pub depth_write: bool,
    /// `PN_PSO_UNBOUNDED_*`: bit 0 buffers of no fixed size or by address, bit 1 images through
    /// a descriptor array.
    pub unbounded_reads: u8,
}

/// The facts only the replay can supply, asked once per record that carries an object reference
/// (never per draw).
pub trait Facts {
    /// The planner's identity of a render-target record: image serials, views, extents, layers,
    /// format channels and depth/stencil aspects, and the pass extent (the smallest attachment).
    fn targets(&mut self, rt: &PSetRt) -> RtSet;
    /// A program bind for NVN `stages`: the stages it really binds (the replay's rule for programs
    /// without a vertex shader) and the program's facts; `None` unbinds those stages.
    fn bind(&mut self, prog: u64, stages: u32) -> (u32, Option<ProgramFacts>);
    /// Whether the replay issues an indirect-count multi-draw of `n` records `stride` bytes apart
    /// as one native multi-draw (`vka_mdi_gpu`); its later records then record nothing.
    fn mdi_gpu(&self, _indexed: bool, _prim: i32, _n: u32, _stride: u32) -> bool {
        false
    }
    /// Whether the vertex shader ([`ProgramFacts::vertex`]) captures, as far as the replay can tell
    /// now: asked at a draw, as that may change while the program stays bound.
    fn captures(&self, _vertex: u64) -> bool {
        true
    }
    /// Whether `PN_RG_RULE_RT_SERIAL_KEEP` is enabled for render-target identity comparisons.
    fn serial_keep(&self) -> bool {
        false
    }
}

/// What a submission is lowered for.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Gather {
    /// The pass plan (`Lowered::plan`): the buffers bound and read and the colours a draw may write
    /// as well. Without it only the marks (`Lowered::marks`) hold.
    pub plan: bool,
    /// Rule L6's candidates.
    pub l6: bool,
}

impl Gather {
    pub fn all() -> Self {
        Self {
            plan: true,
            l6: true,
        }
    }
}

/// What the replay's `vka_mdi_gpu` depends on, per submission.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct MdiGpu {
    /// Bit 0: plain multi-draws can, bit 1: indexed ones can (0: never, as with the switch off).
    pub kinds: u32,
    /// The device's `maxDrawIndirectCount`.
    pub max_draws: u32,
}

impl MdiGpu {
    /// `vka_mdi_gpu`: a native topology (no line loop, quads or unknown primitive, which the
    /// replay expands one record at a time), a count the device takes and a usable stride.
    pub fn issues(&self, indexed: bool, prim: i32, n: u32, stride: u32) -> bool {
        let expanded = !(0..=0xe).contains(&prim) || prim == 2 || prim == 7;
        let min_stride = if indexed { 20 } else { 16 };
        self.kinds >> u32::from(indexed) & 1 != 0
            && !expanded
            && n != 0
            && n <= self.max_draws
            && stride >= min_stride
            && stride & 3 == 0
    }
}

/// The render condition (`OP_RENDER_COND`) as far as the stream decides it.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum RenderCond {
    /// Draws and clears run (mode 2, or no condition).
    #[default]
    Draw,
    /// Draws and clears are skipped (mode 3): clears do not even run their preparation.
    Skip,
    /// Decided by counters in memory at replay time (modes 0 and 1).
    Unknown,
}

/// Buffer bindings the replay keeps per queue, by `BufRead::slot` (vertex streams, UBOs, SSBOs).
/// shortcut: like the write mask, the replay starts an evicted queue (past its 8, `NQS`) with no
/// bindings while these stay; mirror its eviction before hoisting is applied.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Bindings {
    pub r: [ByteRange; READ_INDEX as usize],
    /// Slots bound since a draw last took them (`Lowered::draw_reads`).
    dirty: [u64; (READ_INDEX as usize).div_ceil(64)],
    /// Vertex streams the replay may have bound unseen (a malformed walk, a queue first seen
    /// after a reset); a bind of the stream makes it known again.
    pub unsure_vbuf: u16,
    /// A UBO or SSBO may have been bound unseen (no hoisting on the queue from then on).
    pub unsure_other: bool,
}

impl Default for Bindings {
    fn default() -> Self {
        Self {
            r: [ByteRange::default(); READ_INDEX as usize],
            dirty: [0; (READ_INDEX as usize).div_ceil(64)],
            unsure_vbuf: 0,
            unsure_other: false,
        }
    }
}

impl Bindings {
    /// Bindings of a queue whose replay state is not known.
    pub fn unknown() -> Self {
        Self {
            unsure_vbuf: 0xffff,
            unsure_other: true,
            ..Self::default()
        }
    }

    fn bind(&mut self, slot: usize, range: ByteRange) {
        self.r[slot] = range;
        self.dirty[slot / 64] |= 1 << (slot % 64);
    }
}

/// The replay's per-queue state that outlives a submission.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct QueueState {
    pub targets: Option<RtSet>,
    /// Rule L7: the depth target as the replay's `rt_same` compares it (texture and view,
    /// `view_identity`), `None` before this walk saw an `OP_SET_RT` on the queue.
    pub ds_key: Option<u64>,
    /// Rule B3 with `PN_RG_RULE_B3_TARGETS`: the targets as `rt_same` compares them (their count,
    /// and each colour and the depth texture with its view, via `att_identity`), hashed; `None`
    /// as `ds_key`.
    pub rt_key: Option<u64>,
    pub scissor: Option<[i32; 4]>,
    pub programs: [Option<ProgramFacts>; STAGES],
    /// `programs` as the draws ask for them (`QueueState::bind_program`).
    pub(crate) bound: Bound,
    /// A task or mesh program may be bound unseen, which a mesh draw would run. (No other draw
    /// does, and most games never bind one: it is no unknown program of theirs.)
    pub(crate) mesh_unseen: bool,
    pub rast_discard: bool,
    /// The colour write mask (`OP_BIND_STATE` kind 2: 4 bits per target), `None` until bound
    /// and after a malformed walk.
    pub chmask: Option<u32>,
    /// `rast_discard` may be wrong (a malformed walk) until the next `OP_RAST_DISCARD`.
    pub discard_unsure: bool,
    /// `scissor` may be stale (a malformed walk or unseen queue) until the next `OP_SCISSOR`.
    pub scissor_unsure: bool,
    pub render_cond: RenderCond,
    /// Transform feedback is on (Begin or Resume, until End or Pause).
    pub tf_active: bool,
    /// A draw captured since the last Begin, End or Pause.
    pub tf_captured: bool,
    /// An earlier walk stopped at a malformed record, where the replay may have gone on: the
    /// state is only a prefix of the replay's until the next `OP_SET_RT`.
    pub stale: bool,
    /// How the replay decided the render condition in force, when the submission that set it
    /// reported it (`COND_*` bits).
    pub cond_outcome: Option<u8>,
    pub bufs: Bindings,
    /// The fixed-function state rule L6 reads (`OP_BIND_STATE` kinds 1, 3, 4, 5 as raw words, the
    /// first viewport), `None` until bound and after a malformed walk.
    pub raster: Raster,
}

/// What the draws of a program binding share, by stage (a bit each), worked out at its bind.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub(crate) struct Bound {
    /// Its shaders were not resolved yet.
    unknown: u8,
    /// Rule B3: a shader before the pixel shader reads an image or memory or writes memory, as
    /// far as the replay could tell (an unknown program does).
    /// shortcut: vertex fetch, index and indirect reads from memory that also holds a render target
    /// are not seen. Harmless while the replay keeps images in memory of their own: a target's
    /// bytes reach buffer memory only through its copies, which end a quiet stretch. Upgrade
    /// (render targets' memory ranges in `RtSet`) when images are bound on pool memory.
    loud: u8,
    /// Rule L8: it, the pixel shader's included, may read an image or write memory.
    reads_images: u8,
}

impl Bound {
    /// What a draw's marks say of it.
    fn marks(self) -> [bool; 3] {
        [self.unknown, self.loud, self.reads_images].map(|b| b != 0)
    }
}

/// The raw `OP_BIND_STATE` words and the first viewport (nvn_obj.h `color_st`, `ms_st`,
/// `poly_st`, `ds_st`; bit-fields laid out from the low bit, as on AArch64).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Raster {
    pub color: Option<u32>,
    pub ms: Option<[u8; 10]>,
    pub poly: Option<u32>,
    pub ds: Option<u64>,
    /// Viewport 0: x, y, width, height.
    pub viewport: Option<[f32; 4]>,
    pub depth_clamp: Option<bool>,
    pub vp_swizzle: Option<[u8; 4]>,
}

const BIND_STATE_COLOR: i32 = 1;
const BIND_STATE_MS: i32 = 3;
const BIND_STATE_POLY: i32 = 4;
const BIND_STATE_DS: i32 = 5;
/// `NVN_LOGIC_OP_COPY`, `NVN_ALPHA_FUNC_ALWAYS`, `NVN_POLYGON_MODE_FILL`.
const LOGIC_OP_COPY: u32 = 3;
const ALPHA_FUNC_ALWAYS: u32 = 8;
const POLYGON_MODE_FILL: u32 = 2;

impl QueueState {
    /// A queue the replay has gone on with unseen: any program may be bound.
    pub(crate) fn unseen() -> Self {
        let mut q = Self {
            stale: true,
            mesh_unseen: true,
            ..Self::default()
        };
        q.bind_program(!MESH_STAGES, Some(ProgramFacts::default())); // (not known)
        q.forget_draw_state();
        q
    }

    /// The replay drops a finalized program from every queue's bindings (`vka_rp_prog_forget`);
    /// that is not in the record stream, so the replay's side calls this.
    pub fn forget_program(&mut self, key: u64) {
        let bound = |p: &Option<ProgramFacts>| p.is_some_and(|f| f.key == key);
        let stages = (0..STAGES).filter(|&st| bound(&self.programs[st]));
        self.bind_program(stages.fold(0, |m, st| m | 1 << st), None);
    }

    /// Binds a program for `stages`, or nothing. (The compute stage is none of a draw's.)
    fn bind_program(&mut self, stages: u32, prog: Option<ProgramFacts>) {
        let stages = stages & 0xff & !(1 << STAGE_COMPUTE);
        for (st, p) in self.programs.iter_mut().enumerate() {
            if stages >> st & 1 != 0 {
                *p = prog;
            }
        }
        let (stages, fragment) = (stages as u8, 1u8 << STAGE_FRAGMENT);
        let is = |set: bool, of: u8| if set { stages & of } else { 0 };
        let mut now = Bound::default();
        if let Some(p) = prog {
            let quiet = p.known && p.pre_frag_quiet;
            let no_images = p.known && p.img_read_free && p.writing_stages == 0;
            let fs_no_images = no_images && p.fs.is_some_and(|fs| fs.unbounded_reads & 2 == 0);
            now = Bound {
                unknown: is(!p.known, 0xff),
                loud: is(!quiet, !fragment),
                reads_images: is(!no_images, !fragment) | is(!fs_no_images, fragment),
            };
        }
        let b = &mut self.bound;
        b.unknown = b.unknown & !stages | now.unknown;
        b.loud = b.loud & !stages | now.loud;
        b.reads_images = b.reads_images & !stages | now.reads_images;
    }

    /// The colour slots a draw may write: those its write mask enables and its pixel shader has an
    /// output for (when its facts are known), none with rasterizer discard.
    /// shortcut: the replay keeps the state of 8 queues (`NQS`) and starts an evicted queue over
    /// (mask all on, discard off) while this keeps 256; mirror its eviction before C1 is on.
    fn colors(&self) -> u8 {
        if self.rast_discard && !self.discard_unsure {
            return 0;
        }
        let outputs = self.programs[STAGE_FRAGMENT as usize]
            .and_then(|p| p.fs)
            .map_or(COLORS_UNKNOWN, |f| f.outputs);
        let Some(m) = self.chmask else {
            return outputs;
        };
        (0..8)
            .filter(|i| m >> (4 * i) & 0xf != 0)
            .fold(0, |c, i| c | 1 << i)
            & outputs
    }

    /// Rule L6 candidates: the colour slots a draw writes whole wherever it covers, with nothing
    /// of the target read or kept: full write mask, no blend, logic op copy, no alpha test,
    /// alpha to coverage or coverage to colour, depth and stencil tests off, polygons filled,
    /// viewport 0 and the scissor over the render area, and a pixel shader with an output for the
    /// slot that stores all four components there and neither discards nor writes the sample mask,
    /// a target of one layer, and one primitive from the draw itself: a triangle of 3 vertices or
    /// a strip, fan or quad of 4, one instance, no indirect or multi-draw count (an exact sample
    /// count of the occlusion proof, `overwrite::OverwriteProofs`, then means every pixel once).
    /// No candidate under a render condition (the caller).
    /// shortcut: a pixel shader reading its own target (the replay's feedback loop), an output of
    /// another number class than its target (the replay leaves that slot unwritten) and render
    /// targets at another scale (DM_RES_SCALE) are not seen here; the replay refuses L6 for those
    /// before it applies it.
    fn overwrites(&self, d: Option<&PDraw>, di: Option<&PDrawIdx>) -> u8 {
        let one_primitive = match (d, di) {
            (Some(d), _) => {
                d.ind == 0 && d.mdi_cnt == 0 && d.instances <= 1 && prim_one(d.prim, d.count)
            }
            (_, Some(d)) => {
                d.ind == 0 && d.mdi_cnt == 0 && d.instances <= 1 && prim_one(d.prim, d.count)
            }
            _ => false,
        };
        if !one_primitive {
            return 0;
        }
        // Geometry and tessellation stages can emit overlapping or multi-layer primitives.
        // Binding a VS+FS program on all graphics stages (0x1f) populates slots 2..=4 with
        // that same program; `tf_capture` is true iff the program has VS and no GS/TCS/TES.
        if self.programs[2..=4]
            .iter()
            .any(|p| p.is_some_and(|f| !f.tf_capture))
        {
            return 0;
        }
        let r = &self.raster;
        let (Some(color), Some(ms), Some(poly), Some(ds), Some(vp), Some(rt), Some(m)) = (
            r.color,
            r.ms,
            r.poly,
            r.ds,
            r.viewport,
            self.targets,
            self.chmask,
        ) else {
            return 0;
        };
        let Some(fs) = self.programs[STAGE_FRAGMENT as usize].and_then(|p| p.fs) else {
            return 0;
        };
        let (logic, alpha) = (color >> 8 & 0xf, color >> 12 & 0xf);
        let fixed = !self.rast_discard
            && !self.discard_unsure
            && !fs.discard
            && !fs.sample_mask
            && logic == LOGIC_OP_COPY
            && (alpha == 0 || alpha == ALPHA_FUNC_ALWAYS)
            && ms[2] == 0 // alpha to coverage
            && ms[6] == 0 // coverage to colour
            && poly >> 3 & 3 == POLYGON_MODE_FILL
            && ds & 1 == 0 // depth test
            && ds >> 6 & 1 == 0; // stencil test
        let (w, h) = (rt.width as f32, rt.height as f32);
        let [x, y, vw, vh] = vp;
        let viewport = x <= 0.0 && y <= 0.0 && x + vw >= w && y + vh >= h;
        let scissor = !self.scissor_unsure
            && self.scissor.is_none_or(|[sx, sy, sw, sh]| {
                sx <= 0
                    && sy <= 0
                    && i64::from(sx) + i64::from(sw) >= i64::from(rt.width)
                    && i64::from(sy) + i64::from(sh) >= i64::from(rt.height)
            });
        if !(fixed && viewport && scissor) || rt.layers != 1 {
            return 0;
        }
        let full = (0..8)
            .filter(|i| m >> (4 * i) & 0xf == 0xf)
            .fold(0u8, |c, i| c | 1 << i);
        full & !(color as u8) & fs.full_outputs
    }

    /// After a malformed walk the replay may have applied records this walk did not see: the
    /// write mask and the discard state are no longer known.
    fn forget_draw_state(&mut self) {
        self.chmask = None;
        self.raster = Raster::default();
        self.discard_unsure = true;
        self.scissor_unsure = true;
        self.bufs.unsure_vbuf = 0xffff;
        self.bufs.unsure_other = true;
    }

    /// Rule L8: true only if no active bound shader stage (including fragment, unless rasterizer
    /// discard is definitely on) can read images/textures or write memory, the draw is not a mesh
    /// draw, and transform feedback is inactive.
    fn draw_img_safe(&self, mesh: bool) -> bool {
        let reads = if self.rast_discard && !self.discard_unsure {
            self.bound.reads_images & !(1 << STAGE_FRAGMENT)
        } else {
            self.bound.reads_images
        };
        !(mesh || self.tf_active || reads != 0)
    }

    /// Rule L7: what a draw does to the depth and stencil attachment (`DS_*`), as the replay sets
    /// it (vka_draw.c): depth tested with the test on, written with the test and depth writes on;
    /// stencil tested and taken as written with its test on, whatever its ops and write mask. A
    /// mesh draw may come after the replay's own depth draw into the same target
    /// (`prepass_draw`, chosen by the depth function and the title's pairs), so it does
    /// everything. Unknown state: everything.
    fn ds_uses(&self, mesh: bool) -> u8 {
        let Some(ds) = self.raster.ds.filter(|_| !mesh) else {
            return DS_ALL;
        };
        let (dt, dw, st) = (ds & 1 != 0, ds >> 1 & 1 != 0, ds >> 6 & 1 != 0);
        (if dt { DS_DEPTH_READ } else { 0 })
            | (if dt && dw { DS_DEPTH_WRITE } else { 0 })
            | (if st {
                DS_STENCIL_READ | DS_STENCIL_WRITE
            } else {
                0
            })
    }

    fn draw_writes(&self) -> bool {
        self.programs.iter().enumerate().any(|(st, p)| {
            let st = st as u32;
            p.is_some_and(|p| {
                !(st == STAGE_FRAGMENT && self.rast_discard) && p.writing_stages >> st & 1 != 0
            })
        })
    }
}

const DEAD_NIL: u32 = u32::MAX;

#[derive(Copy, Clone, Debug)]
struct DeadNode {
    view: u64,
    asp: u8,
    next: u32,
}

fn dead_serial_bit(serial: u64) -> u64 {
    1u64 << ((serial.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58) & 63)
}

/// Arena-backed `(serial, view) -> aspect_mask` set with O(1) insert/lookup/remove-by-serial
/// and a 64-bit Bloom filter for single-instruction negative lookups. Reused across submissions.
#[derive(Clone, Debug, Default)]
struct DeadSet {
    heads: std::collections::HashMap<u64, u32>,
    nodes: Vec<DeadNode>,
    free: Vec<u32>,
    bloom: u64,
    len: usize,
}

impl DeadSet {
    fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn clear(&mut self) {
        if self.len > 0 || !self.heads.is_empty() {
            self.heads.clear();
            self.nodes.clear();
            self.free.clear();
            self.bloom = 0;
            self.len = 0;
        }
    }

    fn add(&mut self, key: (u64, u64), asp: u8) {
        if asp == 0 || key.0 == 0 {
            return;
        }
        self.bloom |= dead_serial_bit(key.0);
        if let Some(&head) = self.heads.get(&key.0) {
            let mut cur = head;
            while cur != DEAD_NIL {
                let node = &mut self.nodes[cur as usize];
                if node.view == key.1 {
                    node.asp |= asp;
                    return;
                }
                cur = node.next;
            }
            let idx = if let Some(f) = self.free.pop() {
                self.nodes[f as usize] = DeadNode {
                    view: key.1,
                    asp,
                    next: head,
                };
                f
            } else {
                let f = self.nodes.len() as u32;
                self.nodes.push(DeadNode {
                    view: key.1,
                    asp,
                    next: head,
                });
                f
            };
            self.heads.insert(key.0, idx);
            self.len += 1;
        } else {
            let idx = if let Some(f) = self.free.pop() {
                self.nodes[f as usize] = DeadNode {
                    view: key.1,
                    asp,
                    next: DEAD_NIL,
                };
                f
            } else {
                let f = self.nodes.len() as u32;
                self.nodes.push(DeadNode {
                    view: key.1,
                    asp,
                    next: DEAD_NIL,
                });
                f
            };
            self.heads.insert(key.0, idx);
            self.len += 1;
        }
    }

    fn remove_serial(&mut self, serial: u64, asp: u8) {
        if self.len == 0 || serial == 0 || asp == 0 || (self.bloom & dead_serial_bit(serial)) == 0 {
            return;
        }
        let Some(&head) = self.heads.get(&serial) else {
            return;
        };
        let mut new_head = head;
        let mut prev = DEAD_NIL;
        let mut cur = head;
        while cur != DEAD_NIL {
            let next = self.nodes[cur as usize].next;
            self.nodes[cur as usize].asp &= !asp;
            if self.nodes[cur as usize].asp == 0 {
                if prev == DEAD_NIL {
                    new_head = next;
                } else {
                    self.nodes[prev as usize].next = next;
                }
                self.free.push(cur);
                self.len -= 1;
            } else {
                prev = cur;
            }
            cur = next;
        }
        if new_head == DEAD_NIL {
            self.heads.remove(&serial);
        } else if new_head != head {
            self.heads.insert(serial, new_head);
        }
    }

    fn get_asp(&self, serial: u64, view: u64) -> u8 {
        if self.len == 0 || serial == 0 || (self.bloom & dead_serial_bit(serial)) == 0 {
            return 0;
        }
        let Some(&head) = self.heads.get(&serial) else {
            return 0;
        };
        let mut cur = head;
        while cur != DEAD_NIL {
            let node = self.nodes[cur as usize];
            if node.view == view {
                return node.asp;
            }
            cur = node.next;
        }
        0
    }

    fn drain_into(&mut self, dst: &mut DeadSet) {
        if self.len == 0 {
            return;
        }
        for (&serial, &head) in &self.heads {
            let mut cur = head;
            while cur != DEAD_NIL {
                let node = self.nodes[cur as usize];
                dst.add((serial, node.view), node.asp);
                cur = node.next;
            }
        }
        self.clear();
    }
}

#[derive(Copy, Clone)]
struct PerKeyCfg {
    unknown: u8,
    taint_unknown: bool,
    past_tf: bool,
}

/// Reusable scratch buffers for [`Lowered::marks_into`], eliminating per-submission allocations.
#[derive(Clone, Debug, Default)]
pub(crate) struct LowerScratch {
    per_key_extra: std::collections::HashMap<u64, u8>,
    ds_tmp: Vec<Run<u8>>,
    later_dead: DeadSet,
    cur_clears: DeadSet,
}

fn reset_plan_keeping_marks(plan: &mut SkeletonPlan) {
    let mut ds_marks = std::mem::take(&mut plan.ds_marks);
    let mut quiet_breaks = std::mem::take(&mut plan.quiet_breaks);
    let mut quiet_marks = std::mem::take(&mut plan.quiet_marks);
    let mut l8_marks = std::mem::take(&mut plan.l8_marks);
    let mut l6_marks = std::mem::take(&mut plan.l6_marks);
    ds_marks.clear();
    quiet_breaks.clear();
    quiet_marks.clear();
    l8_marks.clear();
    l6_marks.clear();
    *plan = SkeletonPlan {
        ds_marks,
        quiet_breaks,
        quiet_marks,
        l8_marks,
        l6_marks,
        ..SkeletonPlan::default()
    };
}

/// One submission, lowered.
#[derive(Clone, Debug, Default)]
pub struct Lowered {
    /// The ops that are not state, by record.
    pub ops: Vec<(u32, PlanOp)>,
    /// The records walked.
    pub count: u32,
    /// Distinct target sets; `PlanOp::SetRt` indexes into it.
    pub targets: Vec<RtSet>,
    /// The queue's targets when the submission begins.
    pub initial: Option<u32>,
    /// Records that make the comparison uncertain (`uncertain_why` says why); 0 = it can compare.
    pub uncertain: u32,
    /// Why it is uncertain: `UNCERTAIN_*` bits.
    pub uncertain_why: u32,
    /// `UNCERTAIN_*` bits other than a carried `COND_GPU` predicate, which skips shadow
    /// comparison without blocking rules that remain sound when the GPU skips draws/clears.
    pub(crate) uncertain_hard: u32,
    /// `DM_VK_TF_PASS`: a pass may go on past a transform feedback end ([`crate::tf_carry`]). The captures after it touch no
    /// attachment, so only rule B3, which asks what every draw of the pass reads, looks past the end then.
    pub tf_pass: bool,
    /// Render conditions from memory met in this submission, in record order; the replay reports
    /// how it decided each (`resolve`).
    pub conds: u32,
    /// Clears and draws under such a condition: (op index, condition, is a clear).
    pub cond_ops: Vec<(u32, u32, bool)>,
    /// The condition in force, when this submission set it.
    cur_cond: Option<u32>,
    /// What the draws read (`PlanOp::Draw::reads`).
    pub reads: Vec<BufRead>,
    /// A draw that runs for sure took every binding (later draws take the changes only).
    told_all: bool,
    /// Draws that are not quiet before their pixel shader (`QueueState::draw_quiet`), by op
    /// index in order; of a run of draws ([`DsMark::last`]) the last.
    pub loud: Vec<u32>,
    /// Rule L7: every draw and clear with its depth target and what it does to it, in op order.
    pub ds: Vec<DsMark>,
    /// Rule L8: per draw/clear/discard metadata in op order.
    pub l8: Vec<L8Op>,
    /// Rule L8: op indices that conservatively break dead-store liveness tracking
    /// (`OP_WAIT_EVENT` and `OP_WAIT_SYNC`).
    l8_breaks: Vec<u32>,
    /// Rule L6: overwrite candidate draws in op order.
    pub l6: Vec<L6Op>,
    /// The render-target records met, each once: a game goes back to the same few targets many times a
    /// submission, and what a record stands for is asked at one time for all of it.
    resolved: Vec<Resolved>,
    /// Index of the queue's active `RtSet` in `targets` while lowering.
    cur_rt_idx: Option<u32>,
    /// Whether any `PlanOp::Clear` was pushed into `ops`.
    pub(crate) has_clear: bool,
    /// Whether any `PlanOp::TfEnd` was pushed into `ops`.
    pub(crate) has_tf_end: bool,
    /// The last op is a draw or a run of draws that a draw with the same marks goes on with
    /// ([`Lowered::again`]).
    run: bool,
    /// No record since changed the marks of a plain draw ([`plain_draw`]).
    same: bool,
}

/// What one `OP_SET_RT` record stands for: its index in `Lowered::targets` and its keys
/// (`QueueState::ds_key`, `rt_key`).
#[derive(Copy, Clone, Debug)]
struct Resolved {
    rec: PSetRt,
    rt: u32,
    ds_key: u64,
    rt_key: Option<u64>,
}

/// Two render-target records name the same targets: what a slot past the count holds says nothing.
fn same_record(a: &PSetRt, b: &PSetRt) -> bool {
    let n = usize::try_from(a.n).unwrap_or(0).min(8);
    a.n == b.n
        && a.color[..n] == b.color[..n]
        && a.depth == b.depth
        && a.has_cview[..n] == b.has_cview[..n]
        && a.has_dview == b.has_dview
        && a.cview[..n] == b.cview[..n]
        && a.dview == b.dview
}

/// One draw recorded for rule L6 overwrite candidate proof lookup.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct L6Op {
    pub op: u32,
    pub rt: u32,
    pub mask: u8,
    pub pass_sig: u64,
    pub draw_sig: u64,
    pub expected: u64,
}

fn fnv_mix(h: &mut u64, v: u64) {
    *h = (*h ^ v).wrapping_mul(1099511628211);
}

fn l6_pass_sig(rt_key: u64, rt: &RtSet) -> u64 {
    let mut h = 1469598103934665603u64;
    fnv_mix(&mut h, rt_key);
    fnv_mix(&mut h, u64::from(rt.width));
    fnv_mix(&mut h, u64::from(rt.height));
    fnv_mix(&mut h, u64::from(rt.n_colors));
    h
}

fn l6_draw_sig(q: &QueueState, d: Option<&PDraw>, di: Option<&PDrawIdx>, mask: u8) -> u64 {
    let mut h = 1469598103934665603u64;
    match (d, di) {
        (Some(d), _) => {
            fnv_mix(&mut h, 0);
            fnv_mix(&mut h, d.prim as u64);
            fnv_mix(&mut h, d.count as u64);
            fnv_mix(&mut h, d.instances as u64);
            fnv_mix(&mut h, d.first as u64);
        }
        (_, Some(d)) => {
            fnv_mix(&mut h, 1);
            fnv_mix(&mut h, d.prim as u64);
            fnv_mix(&mut h, d.count as u64);
            fnv_mix(&mut h, d.instances as u64);
            fnv_mix(&mut h, d.itype as u64);
            fnv_mix(&mut h, d.base_vertex as u64);
        }
        _ => fnv_mix(&mut h, 2),
    }
    for p in q.programs {
        fnv_mix(&mut h, p.map_or(0, |f| f.key));
    }
    fnv_mix(&mut h, u64::from(q.chmask.unwrap_or(0)));
    fnv_mix(&mut h, u64::from(q.raster.color.unwrap_or(0)));
    if let Some(ms) = q.raster.ms {
        for b in ms {
            fnv_mix(&mut h, u64::from(b));
        }
    }
    fnv_mix(&mut h, u64::from(q.raster.poly.unwrap_or(0)));
    fnv_mix(&mut h, q.raster.ds.unwrap_or(0));
    if let Some(vp) = q.raster.viewport {
        for f in vp {
            let bits = if f == 0.0 { 0 } else { f.to_bits() };
            fnv_mix(&mut h, u64::from(bits));
        }
    }
    if let Some([sx, sy, sw, sh]) = q.scissor {
        fnv_mix(&mut h, 1);
        fnv_mix(&mut h, sx as u64);
        fnv_mix(&mut h, sy as u64);
        fnv_mix(&mut h, sw as u64);
        fnv_mix(&mut h, sh as u64);
    } else {
        fnv_mix(&mut h, 0);
    }
    match q.raster.depth_clamp {
        Some(on) => {
            fnv_mix(&mut h, 1);
            fnv_mix(&mut h, u64::from(on));
        }
        None => fnv_mix(&mut h, 0),
    }
    match q.raster.vp_swizzle {
        Some(sw) => {
            fnv_mix(&mut h, 1);
            for b in sw {
                fnv_mix(&mut h, u64::from(b));
            }
        }
        None => fnv_mix(&mut h, 0),
    }
    fnv_mix(&mut h, u64::from(mask));
    h
}

/// One draw, clear, or discard recorded for rule L8 intra-submission dead-store analysis.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct L8Op {
    pub op: u32,
    /// As [`DsMark::last`].
    pub last: u32,
    pub rt: Option<u32>,
    pub img_safe: bool,
    pub uncond: bool,
}

const L8_ASP_COLOR: u8 = 1 << 0;
const L8_ASP_DEPTH: u8 = 1 << 1;
const L8_ASP_STENCIL: u8 = 1 << 2;

/// One draw or clear for rules L7 and B3: its op index, its depth target (`QueueState::ds_key`)
/// and what it does to it (`DS_*`), its targets (`QueueState::rt_key`) and whether it is loud
/// for rule B3 (`QueueState::draw_quiet`; a clear is not).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DsMark {
    pub op: u32,
    /// The last draw of the run that begins with `op`, itself for one draw: a walk for the marks
    /// alone keeps draws with the same marks and only state records between them as one op.
    pub last: u32,
    pub key: Option<u64>,
    pub uses: u8,
    pub targets: Option<u64>,
    pub loud: bool,
}

/// `QueueState::rt_key` of a render-target record: what the replay's `rt_same` compares
/// (respecting `RT_SERIAL_KEEP` via `att_identity`, matching `ds_key`). Returns `None` when
/// `serial_keep` is true and any non-null attachment has `serial == 0`, because `pn_rg_tex_same`
/// falls back to pointer equality if either side has serial `0` (non-transitive), so hashing by
/// domain could miss a match with a non-zero serial on the same pointer.
fn rt_key(p: &PSetRt, rt: &RtSet, serial_keep: bool) -> Option<u64> {
    let mut h = 1469598103934665603u64;
    fnv_mix(&mut h, p.n as u64);
    for i in 0..usize::try_from(p.n).unwrap_or(0).min(8) {
        let ser = rt.colors[i].map_or(0, |c| c.serial);
        if serial_keep && p.color[i] != 0 && ser == 0 {
            return None;
        }
        // Match `same_pass.rs`: a view cannot affect an empty slot.
        let has_view = p.color[i] != 0 && p.has_cview[i] != 0;
        fnv_mix(&mut h, u64::from(has_view));
        fnv_mix(
            &mut h,
            att_identity(p.color[i], ser, has_view, &p.cview[i], serial_keep),
        );
    }
    let dser = rt.depth.map_or(0, |d| d.serial);
    if serial_keep && p.depth != 0 && dser == 0 {
        return None;
    }
    fnv_mix(
        &mut h,
        att_identity(
            p.depth,
            dser,
            p.depth != 0 && p.has_dview != 0,
            &p.dview,
            serial_keep,
        ),
    );
    Some(h)
}

/// `OP_BIND_STATE` kind of the colour write mask (vka_draw.c `vka_state_op` case 2).
const BIND_STATE_CHMASK: i32 = 2;

/// How the replay decided one render condition: its draws run, its clears run, and the GPU
/// decides the draws (`DM_VK_RC_GPU`: the replay may still fall back to the record-time answer
/// later in the block, so such a condition cannot be planned).
pub(crate) const COND_DRAWS: u8 = 1 << 0;
pub(crate) const COND_CLEARS: u8 = 1 << 1;
pub(crate) const COND_GPU: u8 = 1 << 2;

/// The queue was stale (a malformed walk or a queue reset before this submission).
pub(crate) const UNCERTAIN_STALE: u32 = 1 << 0;
/// A clear or draw under a render condition only memory decides, whose outcome the replay did not
/// report, could not be paired, or left to the GPU.
pub(crate) const UNCERTAIN_RENDER_COND: u32 = 1 << 1;
/// A draw with a program whose shaders the replay had not resolved (`ProgramFacts::known`).
pub(crate) const UNCERTAIN_PROGRAM: u32 = 1 << 2;
/// More pass ends than the comparison keeps (set by the shadow, not by lowering).
pub(crate) const UNCERTAIN_DROPPED: u32 = 1 << 3;
/// Names of the `UNCERTAIN_*` bits, in bit order.
pub(crate) const UNCERTAIN_NAMES: [&str; 4] = ["stale", "render_cond", "program", "dropped"];
const _: () = assert!(UNCERTAIN_DROPPED == 1 << (UNCERTAIN_NAMES.len() - 1)); // a new bit needs its name

/// Why a submission could not be lowered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LowerError {
    Ir(IrError),
    /// More than `MAX_LOWERED_OPS` records.
    TooLong,
}

impl Lowered {
    /// As new, but with its memory.
    fn clear(&mut self) {
        let mut o = std::mem::take(self);
        o.ops.clear();
        o.targets.clear();
        o.resolved.clear();
        o.cond_ops.clear();
        o.reads.clear();
        o.loud.clear();
        o.ds.clear();
        o.l8.clear();
        o.l8_breaks.clear();
        o.l6.clear();
        *self = Self {
            ops: o.ops,
            targets: o.targets,
            resolved: o.resolved,
            cond_ops: o.cond_ops,
            reads: o.reads,
            loud: o.loud,
            ds: o.ds,
            l8: o.l8,
            l8_breaks: o.l8_breaks,
            l6: o.l6,
            ..Self::default()
        };
    }

    /// One op per record.
    #[cfg(test)]
    fn dense(&self) -> Vec<PlanOp> {
        let mut v = vec![PlanOp::State; self.count as usize];
        for &(i, op) in &self.ops {
            v[i as usize] = op;
        }
        v
    }

    /// The record being lowered is one more draw of the run.
    #[inline]
    fn again(&mut self) {
        let at = self.count;
        if let (Some(d), Some(l)) = (self.ds.last_mut(), self.l8.last_mut()) {
            (d.last, l.last) = (at, at);
            if d.loud
                && let Some(x) = self.loud.last_mut()
            {
                *x = at;
            }
        }
    }

    /// The marks of a draw or clear, or one more draw of the run (true). `goes_on`: it is a draw
    /// a run may hold.
    fn mark(&mut self, d: DsMark, l: L8Op, goes_on: bool) -> bool {
        let same = goes_on
            && self.run
            && self.ds.last().is_some_and(|x| {
                DsMark {
                    op: d.op,
                    last: d.last,
                    ..*x
                } == d
            })
            && self.l8.last().is_some_and(|x| {
                L8Op {
                    op: l.op,
                    last: l.last,
                    ..*x
                } == l
            });
        (self.run, self.same) = (goes_on, goes_on);
        if same {
            self.again();
            return true;
        }
        if d.loud {
            self.loud.push(d.op);
        }
        self.ds.push(d);
        self.l8.push(l);
        false
    }

    fn doubt(&mut self, why: u32) {
        self.uncertain += 1;
        self.uncertain_why |= why;
        self.uncertain_hard |= why;
    }

    /// Carried `COND_GPU`: uncertain for shadow comparison, but sound for L6/L7/L8/B3 marks.
    fn doubt_gpu_cond(&mut self) {
        self.uncertain += 1;
        self.uncertain_why |= UNCERTAIN_RENDER_COND;
    }

    fn intern(&mut self, rt: RtSet) -> u32 {
        let i = self
            .targets
            .iter()
            .position(|t| *t == rt)
            .unwrap_or_else(|| {
                self.targets.push(rt);
                self.targets.len() - 1
            });
        u32::try_from(i).unwrap_or(u32::MAX)
    }

    /// The clears and draws under conditions the replay skipped become state, as the replay calls
    /// neither path for them. False when the outcomes do not match the conditions met.
    pub fn resolve(&mut self, outcomes: &[u8]) -> bool {
        if outcomes.len() != self.conds as usize {
            return false;
        }
        for &(i, c, clear) in &self.cond_ops {
            let runs = if clear { COND_CLEARS } else { COND_DRAWS };
            if outcomes[c as usize] & runs == 0
                && let Ok(at) = self.ops.binary_search_by_key(&i, |o| o.0)
            {
                self.ops[at].1 = PlanOp::State;
            }
        }
        true
    }

    /// The condition of this submission still in force at its end, if it set one from memory.
    pub fn cond_in_force(&self) -> Option<u32> {
        self.cur_cond
    }

    /// B3, L6, L7, and L8 depend on the record stream, independent of how passes split or join.
    #[cfg(test)]
    pub(crate) fn marks(&self) -> SkeletonPlan {
        let mut plan = SkeletonPlan::default();
        let mut scratch = LowerScratch::default();
        self.marks_into(&mut plan, &mut scratch);
        plan
    }

    /// Computes B3, L6, L7, and L8 marks into `plan`, reusing `plan`'s mark vectors and `scratch`.
    pub(crate) fn marks_into(&self, plan: &mut SkeletonPlan, scratch: &mut LowerScratch) {
        reset_plan_keeping_marks(plan);
        self.quiet_breaks_into(&mut plan.quiet_breaks);
        if !self.ds.is_empty() {
            self.ds_marks_into(&mut plan.ds_marks, &mut scratch.per_key_extra);
            self.quiet_marks_into(
                &mut plan.quiet_marks,
                &mut scratch.ds_tmp,
                &mut scratch.per_key_extra,
            );
        }
        if !self.l8.is_empty() {
            self.l8_marks_into(
                &mut plan.l8_marks,
                &mut scratch.later_dead,
                &mut scratch.cur_clears,
            );
        }
        if !self.l6.is_empty() {
            self.l6_marks_into(&mut plan.l6_marks);
        }
    }

    /// The pass skeleton of this submission.
    pub fn plan(&self, cfg: SkeletonConfig) -> SkeletonPlan {
        self.plan_flushed(cfg, &[])
    }

    /// Rule L7's marks (`SkeletonPlan::ds_uses_at`): per draw and clear still in the ops (one a
    /// render condition skipped is none), what it and every later one on the same depth target
    /// (`ds_key`) do to it, up to the next work op or transform feedback end, where the replay
    /// ends any pass. Scoping by `ds_key` (not `rt_key`) matches the proven final12 behavior and
    /// avoids the Mali-G57 MK8D hang seen when `rt_key` doubled `depth store_dont_care`. A draw
    /// before the submission's first `OP_SET_RT` does everything.
    pub(crate) fn ds_marks(&self) -> Vec<Run<u8>> {
        let mut out = Vec::new();
        let mut extra = std::collections::HashMap::new();
        self.ds_marks_into(&mut out, &mut extra);
        out
    }

    fn ds_marks_into(
        &self,
        out: &mut Vec<Run<u8>>,
        extra: &mut std::collections::HashMap<u64, u8>,
    ) {
        self.per_key_into(
            |m| m.key,
            |m| m.uses,
            PerKeyCfg {
                unknown: DS_ALL,
                taint_unknown: false,
                past_tf: false,
            },
            out,
            extra,
        );
    }

    /// Rule B3 with `PN_RG_RULE_B3_TARGETS` (`SkeletonPlan::quiet_on_targets`): per draw and
    /// clear still in the ops, whether it or a later one on the same targets is loud, up to the
    /// next work op or transform feedback end. A pass the replay begins at a draw holds only
    /// draws on its targets (`rt_same`): a draw on others ends it, or is dropped before the
    /// replay compares and draws nothing. As `ds_marks`, a draw before the targets are known (or
    /// with an unhashable `rt_key` under `RT_SERIAL_KEEP` when an attachment has `serial == 0`)
    /// is loud, and a loud draw with `targets == None` conservatively marks earlier draws in the
    /// same stretch loud too (since pointer fallback in `pn_rg_tex_same` could match any target).
    pub(crate) fn quiet_marks(&self) -> Vec<Run<bool>> {
        let mut out = Vec::new();
        let mut tmp = Vec::new();
        let mut extra = std::collections::HashMap::new();
        self.quiet_marks_into(&mut out, &mut tmp, &mut extra);
        out
    }

    fn quiet_marks_into(
        &self,
        out: &mut Vec<Run<bool>>,
        tmp: &mut Vec<Run<u8>>,
        extra: &mut std::collections::HashMap<u64, u8>,
    ) {
        let loud = |m: &DsMark| u8::from(m.loud);
        self.per_key_into(
            |m| m.targets,
            loud,
            PerKeyCfg {
                unknown: 1,
                taint_unknown: true,
                past_tf: self.tf_pass,
            },
            tmp,
            extra,
        );
        out.clear();
        out.reserve(tmp.len());
        out.extend(tmp.iter().map(|&(op, last, loud)| (op, last, loud != 0)));
    }

    /// Per draw and clear still in the ops (one a render condition skipped is none), the OR of
    /// `val` over it and every later one with the same `key` up to the next work op or transform
    /// feedback end; `cfg.unknown` for one without a key. When `cfg.taint_unknown` is true, a
    /// later mark with `key == None` also ORs its `val` into every earlier mark in the stretch.
    /// `cfg.past_tf`: a transform feedback end ends no stretch.
    fn per_key_into(
        &self,
        key: impl Fn(&DsMark) -> Option<u64>,
        val: impl Fn(&DsMark) -> u8,
        cfg: PerKeyCfg,
        out: &mut Vec<Run<u8>>,
        extra: &mut std::collections::HashMap<u64, u8>,
    ) {
        let PerKeyCfg {
            unknown,
            taint_unknown,
            past_tf,
        } = cfg;
        out.clear();
        out.reserve(self.ds.len());
        extra.clear();
        let mut marks = self.ds.iter().rev().peekable();
        // per key, what the later marks with it do
        // Short stretches have few targets. Keep their lookup inline and
        // bound the scan when a submission touches many distinct images.
        let mut seen = [(0u64, 0u8); 8];
        let mut used = 0;
        let mut unknown_val = 0u8;
        for &(i, ref op) in self.ops.iter().rev() {
            match op {
                PlanOp::TfEnd if past_tf => {}
                PlanOp::Work | PlanOp::TfEnd => {
                    used = 0;
                    if !extra.is_empty() {
                        extra.clear();
                    }
                    unknown_val = 0;
                }
                PlanOp::Draw { .. } | PlanOp::Clear { .. } => {
                    while marks.next_if(|m| m.op > i).is_some() {}
                    let Some(m) = marks.next_if(|m| m.op == i) else {
                        continue;
                    };
                    let v = match key(m) {
                        Some(k) => {
                            let bits = val(m);
                            let prior = if let Some(at) = seen[..used].iter().position(|x| x.0 == k)
                            {
                                seen[at].1 |= bits;
                                seen[at].1
                            } else if used < seen.len() {
                                if bits != 0 {
                                    seen[used] = (k, bits);
                                    used += 1;
                                }
                                bits
                            } else if bits == 0 {
                                extra.get(&k).copied().unwrap_or(0)
                            } else {
                                let entry = extra.entry(k).or_default();
                                *entry |= bits;
                                *entry
                            };
                            prior | unknown_val
                        }
                        None => {
                            if taint_unknown {
                                unknown_val |= val(m);
                            }
                            unknown
                        }
                    };
                    out.push((m.op, m.last, v));
                }
                _ => {}
            }
        }
        out.reverse();
    }

    /// Rule B3's marks (`SkeletonPlan::quiet_at`): the loud draws, and the ops that end any pass
    /// (work and transform feedback ends), in op order.
    pub(crate) fn quiet_breaks(&self) -> Vec<(u32, bool)> {
        let mut b = Vec::new();
        self.quiet_breaks_into(&mut b);
        b
    }

    fn quiet_breaks_into(&self, b: &mut Vec<(u32, bool)>) {
        let stops = self.ops.iter().filter_map(|&(i, ref op)| {
            let ends = match op {
                PlanOp::Work => true,
                PlanOp::TfEnd => !self.tf_pass,
                _ => false,
            };
            ends.then_some((i, false))
        });
        b.clear();
        b.extend(self.loud.iter().map(|&i| (i, true)).chain(stops));
        b.sort_unstable();
    }

    /// Rule L8's dead-store marks (`SkeletonPlan::l8_dc_at`): backward intra-submission analysis
    /// finding attachments guaranteed to be full-area cleared or discarded after a single-draw pass
    /// ends and strictly before any image read, unknown program, work op, transform feedback end,
    /// wait (`OP_WAIT_EVENT`/`OP_WAIT_SYNC`), partial/masked/conditional clear, or re-bound draw
    /// touching the same attachment serial. A draw whose own shaders read images or write memory
    /// may still discard attachments unconditionally cleared/discarded strictly after it (since
    /// `storeOp` executes after the pass finishes), then resets liveness so no earlier pass sees
    /// across it. Memory render conditions (`OP_RENDER_COND`, mode < 2) do not reset liveness by
    /// themselves: conditional clears/discards already have `uncond == false`, and image-reading
    /// conditional draws reset liveness via `!img_safe`. Barriers and inline UB updates reset the
    /// active pass state (dropping pending `cur_clears` because they may stay inside the same
    /// pass) while preserving `later_dead` proven across a different render-target pass.
    pub(crate) fn l8_marks(&self) -> Vec<(u32, u32, u32)> {
        let mut out = Vec::new();
        let mut later_dead = DeadSet::default();
        let mut cur_clears = DeadSet::default();
        self.l8_marks_into(&mut out, &mut later_dead, &mut cur_clears);
        out
    }

    fn l8_marks_into(
        &self,
        out: &mut Vec<(u32, u32, u32)>,
        later_dead: &mut DeadSet,
        cur_clears: &mut DeadSet,
    ) {
        fn dc_mask_for(rt: &RtSet, dead: &DeadSet) -> (u32, u32) {
            if dead.is_empty() {
                return (0, 0);
            }
            let mut color_dc = 0u32;
            let n = usize::from(rt.n_colors).min(8);
            for (i, c) in rt.colors.iter().enumerate().take(n) {
                if let Some(a) = c
                    && a.serial != 0
                    && dead.get_asp(a.serial, a.view) & L8_ASP_COLOR != 0
                {
                    color_dc |= 1u32 << i;
                }
            }
            let mut ds_dc = 0u32;
            if let Some(d) = rt.depth
                && d.serial != 0
            {
                let bits = dead.get_asp(d.serial, d.view);
                if bits != 0 {
                    if rt.depth_aspect && bits & L8_ASP_DEPTH != 0 {
                        ds_dc |= PN_RG_DS_DEPTH;
                    }
                    if rt.stencil_aspect && bits & L8_ASP_STENCIL != 0 {
                        ds_dc |= PN_RG_DS_STENCIL;
                    }
                }
            }
            (color_dc, ds_dc)
        }
        fn invalidate_rt(later: &mut DeadSet, rt: &RtSet) {
            if later.is_empty() {
                return;
            }
            let n = usize::from(rt.n_colors).min(8);
            for a in rt.colors.iter().take(n).flatten() {
                later.remove_serial(a.serial, 0xff);
            }
            if let Some(d) = rt.depth {
                later.remove_serial(d.serial, 0xff);
            }
        }

        out.clear();
        later_dead.clear();
        cur_clears.clear();
        let mut meta = self.l8.iter().rev().peekable();
        let mut breaks = self.l8_breaks.iter().copied().rev().peekable();
        let mut cur_rt: Option<u32> = None;
        let mut cur_dc: (u32, u32) = (0, 0);
        let mut cur_draws: u32 = 0;
        let mut cur_saw_write = false;

        let reset = |later: &mut DeadSet,
                     cur: &mut DeadSet,
                     rt: &mut Option<u32>,
                     dc: &mut (u32, u32),
                     draws: &mut u32,
                     saw: &mut bool| {
            later.clear();
            cur.clear();
            *rt = None;
            *dc = (0, 0);
            *draws = 0;
            *saw = false;
        };

        for &(i, ref op) in self.ops.iter().rev() {
            // (a break is a state record, so it lies between the ops)
            let mut broken = false;
            while breaks.next_if(|&b| b > i).is_some() {
                broken = true;
            }
            if broken {
                reset(
                    later_dead,
                    cur_clears,
                    &mut cur_rt,
                    &mut cur_dc,
                    &mut cur_draws,
                    &mut cur_saw_write,
                );
            }
            match *op {
                PlanOp::State | PlanOp::TiledCache | PlanOp::SetRt(_) => {}
                PlanOp::Work | PlanOp::TfEnd => {
                    reset(
                        later_dead,
                        cur_clears,
                        &mut cur_rt,
                        &mut cur_dc,
                        &mut cur_draws,
                        &mut cur_saw_write,
                    );
                }
                PlanOp::Barrier | PlanOp::UpdateUb { .. } => {
                    // Barriers and inline UB updates read no render-target image, so `later_dead`
                    // proven after an intervening pass on another RtSet remains valid. Drop
                    // `cur_clears` (do not flush) because a kept barrier or deferred UB update can
                    // keep the immediately following clear/discard inside the same pass.
                    cur_clears.clear();
                    cur_rt = None;
                    cur_dc = (0, 0);
                    cur_draws = 0;
                    cur_saw_write = false;
                }
                PlanOp::Draw { .. } => {
                    while meta.next_if(|m| m.op > i).is_some() {}
                    let Some(m) = meta.next_if(|m| m.op == i) else {
                        continue;
                    };
                    let Some(rt_idx) = m.rt else {
                        reset(
                            later_dead,
                            cur_clears,
                            &mut cur_rt,
                            &mut cur_dc,
                            &mut cur_draws,
                            &mut cur_saw_write,
                        );
                        continue;
                    };
                    let Some(rt) = self.targets.get(rt_idx as usize) else {
                        reset(
                            later_dead,
                            cur_clears,
                            &mut cur_rt,
                            &mut cur_dc,
                            &mut cur_draws,
                            &mut cur_saw_write,
                        );
                        continue;
                    };
                    if !m.img_safe {
                        // A pass's `storeOp` runs after the draw finishes, so this draw's own
                        // image reads/writes cannot observe what it discards; emit for this draw
                        // when it ends the pass (different `cur_rt`, or immediately before an
                        // `OP_DISCARD` on the same `rt`), then reset so no earlier pass sees past
                        // this draw.
                        if cur_rt != Some(rt_idx) {
                            cur_clears.drain_into(later_dead);
                            let dc = dc_mask_for(rt, later_dead);
                            if dc != (0, 0) {
                                out.push((m.last, dc.0, dc.1));
                            }
                        } else if cur_draws == 0 && !cur_saw_write && cur_dc != (0, 0) {
                            out.push((m.last, cur_dc.0, cur_dc.1));
                        }
                        reset(
                            later_dead,
                            cur_clears,
                            &mut cur_rt,
                            &mut cur_dc,
                            &mut cur_draws,
                            &mut cur_saw_write,
                        );
                        continue;
                    }
                    if cur_rt != Some(rt_idx) {
                        cur_clears.drain_into(later_dead);
                        cur_rt = Some(rt_idx);
                        cur_draws = 1;
                        cur_saw_write = true;
                        cur_dc = dc_mask_for(rt, later_dead);
                        invalidate_rt(later_dead, rt);
                    } else {
                        // A draw executes before any later clear/discard recorded in `cur_clears`,
                        // so those cannot kill stores from passes prior to this draw.
                        cur_clears.clear();
                        invalidate_rt(later_dead, rt);
                        cur_draws += 1;
                        cur_saw_write = true;
                    }
                    // Strictly single-draw: if a second draw follows on the same RtSet, a runtime
                    // split (area, color-store, depth, query, etc.) could reload the attachment.
                    // (Of a run its last draw is the one meant: those before it would change nothing.)
                    if cur_draws == 1 && cur_dc != (0, 0) {
                        out.push((m.last, cur_dc.0, cur_dc.1));
                    }
                }
                PlanOp::Clear {
                    target,
                    rect,
                    layers,
                    masked,
                } => {
                    while meta.next_if(|m| m.op > i).is_some() {}
                    let Some(m) = meta.next_if(|m| m.op == i) else {
                        continue;
                    };
                    let Some(rt_idx) = m.rt else {
                        reset(
                            later_dead,
                            cur_clears,
                            &mut cur_rt,
                            &mut cur_dc,
                            &mut cur_draws,
                            &mut cur_saw_write,
                        );
                        continue;
                    };
                    let Some(rt) = self.targets.get(rt_idx as usize) else {
                        reset(
                            later_dead,
                            cur_clears,
                            &mut cur_rt,
                            &mut cur_dc,
                            &mut cur_draws,
                            &mut cur_saw_write,
                        );
                        continue;
                    };
                    let is_full_clear = match target {
                        ClearTarget::Color(slot) => {
                            let s = usize::from(slot);
                            s < usize::from(rt.n_colors).min(8)
                                && rt.colors[s].is_some_and(|a| {
                                    a.serial != 0
                                        && m.uncond
                                        && !masked
                                        && layers == a.layers
                                        && rect.is_exactly(a.width, a.height)
                                })
                        }
                        ClearTarget::DepthStencil { depth, stencil } => {
                            let asp = (if depth { L8_ASP_DEPTH } else { 0 })
                                | (if stencil { L8_ASP_STENCIL } else { 0 });
                            asp != 0
                                && rt.depth.is_some_and(|a| {
                                    a.serial != 0
                                        && m.uncond
                                        && !masked
                                        && layers == a.layers
                                        && rect.is_exactly(a.width, a.height)
                                })
                        }
                    };
                    if !is_full_clear {
                        // A masked, partial, conditional, or dropped clear does not overwrite the
                        // whole attachment and may execute outside the render pass; invalidate its
                        // serial/aspect in `later_dead` and reset active pass tracking without
                        // flushing `cur_clears`.
                        match target {
                            ClearTarget::Color(slot) => {
                                let s = usize::from(slot);
                                if s < usize::from(rt.n_colors).min(8)
                                    && let Some(a) = rt.colors[s]
                                {
                                    later_dead.remove_serial(a.serial, L8_ASP_COLOR);
                                }
                            }
                            ClearTarget::DepthStencil { depth, stencil } => {
                                if let Some(a) = rt.depth {
                                    let asp = (if depth { L8_ASP_DEPTH } else { 0 })
                                        | (if stencil { L8_ASP_STENCIL } else { 0 });
                                    later_dead.remove_serial(a.serial, asp);
                                }
                            }
                        }
                        cur_clears.clear();
                        cur_rt = None;
                        cur_dc = (0, 0);
                        cur_draws = 0;
                        cur_saw_write = false;
                        continue;
                    }
                    if cur_rt != Some(rt_idx) {
                        cur_clears.drain_into(later_dead);
                        cur_rt = Some(rt_idx);
                        cur_draws = 0;
                        cur_dc = dc_mask_for(rt, later_dead);
                    }
                    cur_saw_write = true;
                    match target {
                        ClearTarget::Color(slot) => {
                            if let Some(a) = rt.colors[usize::from(slot)] {
                                cur_clears.add((a.serial, a.view), L8_ASP_COLOR);
                            }
                        }
                        ClearTarget::DepthStencil { depth, stencil } => {
                            if let Some(a) = rt.depth {
                                let asp = (if depth { L8_ASP_DEPTH } else { 0 })
                                    | (if stencil { L8_ASP_STENCIL } else { 0 });
                                cur_clears.add((a.serial, a.view), asp);
                            }
                        }
                    }
                    if cur_dc != (0, 0) {
                        out.push((m.op, cur_dc.0, cur_dc.1));
                    }
                }
                PlanOp::Discard(target) => {
                    while meta.next_if(|m| m.op > i).is_some() {}
                    let Some(m) = meta.next_if(|m| m.op == i) else {
                        continue;
                    };
                    if !m.uncond {
                        continue;
                    }
                    let Some(rt_idx) = m.rt else {
                        continue;
                    };
                    let Some(rt) = self.targets.get(rt_idx as usize) else {
                        continue;
                    };
                    if cur_rt != Some(rt_idx) {
                        cur_clears.drain_into(later_dead);
                        cur_rt = Some(rt_idx);
                        cur_draws = 0;
                        cur_saw_write = false;
                        cur_dc = dc_mask_for(rt, later_dead);
                    }
                    match target {
                        DiscardTarget::Color(slot) => {
                            let s = usize::from(slot);
                            if s < usize::from(rt.n_colors).min(8)
                                && let Some(a) = rt.colors[s]
                                && a.serial != 0
                            {
                                cur_clears.add((a.serial, a.view), L8_ASP_COLOR);
                                if !cur_saw_write {
                                    let n = usize::from(rt.n_colors).min(8);
                                    for (j, c) in rt.colors.iter().enumerate().take(n) {
                                        if c.is_some_and(|x| {
                                            x.serial == a.serial && x.view == a.view
                                        }) {
                                            cur_dc.0 |= 1u32 << j;
                                        }
                                    }
                                }
                            }
                        }
                        DiscardTarget::DepthStencil => {
                            if let Some(a) = rt.depth
                                && a.serial != 0
                            {
                                let asp = (if rt.depth_aspect { L8_ASP_DEPTH } else { 0 })
                                    | (if rt.stencil_aspect { L8_ASP_STENCIL } else { 0 });
                                cur_clears.add((a.serial, a.view), asp);
                                if !cur_saw_write {
                                    if rt.depth_aspect {
                                        cur_dc.1 |= PN_RG_DS_DEPTH;
                                    }
                                    if rt.stencil_aspect {
                                        cur_dc.1 |= PN_RG_DS_STENCIL;
                                    }
                                }
                            }
                        }
                        DiscardTarget::None => {}
                    }
                }
            }
        }
        out.reverse();
    }

    /// Rule L6's overwrite candidate marks, filtering duplicate colour slots that share
    /// `(serial, view)`: either every slot of the duplicate group is marked or all are cleared.
    pub(crate) fn l6_marks(&self) -> Vec<L6Mark> {
        let mut out = Vec::new();
        self.l6_marks_into(&mut out);
        out
    }

    fn l6_marks_into(&self, out: &mut Vec<L6Mark>) {
        out.clear();
        if self.l6.is_empty() {
            return;
        }
        out.reserve(self.l6.len());
        for m in &self.l6 {
            let Some(rt) = self.targets.get(m.rt as usize) else {
                continue;
            };
            let mut mask = m.mask;
            let n = usize::from(rt.n_colors).min(8);
            if n > 1 {
                for i in 0..n {
                    let Some(a) = rt.colors[i] else { continue };
                    let mut grp = 1u8 << i;
                    for (j, c) in rt.colors.iter().enumerate().take(n) {
                        if j != i && c.is_some_and(|b| b.serial == a.serial && b.view == a.view) {
                            grp |= 1u8 << j;
                        }
                    }
                    if grp.count_ones() > 1 && (mask & grp) != grp {
                        mask &= !grp;
                    }
                }
            }
            if mask == 0 {
                continue;
            }
            out.push(L6Mark {
                op: m.op,
                mask,
                pass_sig: m.pass_sig,
                draw_sig: m.draw_sig,
                expected: m.expected,
            });
        }
    }

    /// The pass skeleton, knowing where the replay ended passes (`plan_flushed`).
    pub fn plan_flushed(&self, cfg: SkeletonConfig, flushes: &[(u32, u32)]) -> SkeletonPlan {
        let p = plan_listed(
            self.ops.iter().map(|(i, op)| (*i, op)),
            self.count,
            &self.targets,
            &self.reads,
            self.initial,
            flushes,
            cfg,
        );
        SkeletonPlan {
            quiet_breaks: self.quiet_breaks(),
            ds_marks: self.ds_marks(),
            quiet_marks: self.quiet_marks(),
            l8_marks: self.l8_marks(),
            l6_marks: self.l6_marks(),
            ..p
        }
    }

    /// A draw's reads: the bindings changed since the draw before (every binding at the first
    /// draw), then its own ranges. `maybe`: a draw a render condition may skip (`resolve` drops
    /// it), so the draw after it takes its changes again.
    fn draw_reads(
        &mut self,
        q: &mut QueueState,
        own: [(u16, ByteRange); 5],
        mesh: bool,
        maybe: bool,
    ) -> DrawReads {
        let first = u32::try_from(self.reads.len()).unwrap_or(u32::MAX);
        let all = !self.told_all;
        for (w, bits) in q.bufs.dirty.iter_mut().enumerate() {
            let mut b = if all { u64::MAX } else { *bits };
            while b != 0 {
                let slot = w * 64 + b.trailing_zeros() as usize;
                b &= b - 1;
                let Some(&range) = q.bufs.r.get(slot) else {
                    break;
                };
                if !all || !range.is_empty() {
                    self.reads.push(BufRead {
                        slot: slot as u16,
                        range,
                    });
                }
            }
            if !maybe {
                *bits = 0;
            }
        }
        self.told_all |= !maybe;
        for (slot, range) in own {
            if !range.is_empty() {
                self.reads.push(BufRead { slot, range });
            }
        }
        DrawReads {
            first,
            n: u16::try_from(self.reads.len() - first as usize).unwrap_or(u16::MAX),
            vbuf_known: if mesh { 0 } else { !q.bufs.unsure_vbuf },
            complete: q.bufs.unsure_vbuf == 0 && !q.bufs.unsure_other,
        }
    }
}

/// `NVN_PRIM_MESH`: a mesh draw (`OP_DRAW` only); the replay reads no vertex input for it.
const PRIM_MESH: i32 = 0x100;

/// One primitive of `count` vertices: NVN triangles (4) of 3, a triangle strip (5), fan (6) or
/// quads (7) of 4.
fn prim_one(prim: i32, count: i32) -> bool {
    matches!((prim, count), (4, 3) | (5..=7, 3 | 4))
}

/// The ranges a draw reads by itself (index bytes, indirect arguments, the multi-draw count) and
/// whether it is a mesh draw. `gpu_mdi`: the replay issues its multi-draw whole (`vka_mdi_gpu`).
/// shortcut: a mesh draw through compute (`DM_VK_MEMU`) is tested by the replay like a vertex
/// draw; the plan takes it as a mesh draw (an end it misses, never one it adds).
fn own_reads(
    d: Option<&PDraw>,
    di: Option<&PDrawIdx>,
    gpu_mdi: bool,
) -> ([(u16, ByteRange); 5], bool) {
    let none = ByteRange::default();
    let mesh = d.is_some_and(|d| d.prim == PRIM_MESH);
    let (prim, ind, cnt, n, stride) = match (d, di) {
        (Some(d), _) => (d.prim, d.ind, d.mdi_cnt, d.mdi_n, d.mdi_stride),
        (None, Some(d)) => (d.prim, d.ind, d.mdi_cnt, d.mdi_n, d.mdi_stride),
        _ => (0, 0, 0, 0, 0),
    };
    let rec: u64 = if di.is_some() {
        20
    } else if mesh {
        12
    } else {
        16
    };
    // vkdi_arg_span; without a GPU multi-draw the replay reads one record
    let (n, stride) = if cnt != 0 && gpu_mdi {
        (u64::from(n), u64::from(stride))
    } else {
        (0, 0)
    };
    let args = if ind == 0 {
        none
    } else if n != 0 {
        ByteRange::at(ind, (n - 1) * stride + rec)
    } else {
        ByteRange::at(ind, rec)
    };
    // quads and line loops are expanded from arguments the replay reads on the CPU
    // (`MdiGpu::issues`); its `ub_hazard` then sees no indirect address
    let cpu_args = !mesh && (!(0..=0xe).contains(&prim) || prim == 2 || prim == 7);
    let mut index = none;
    let mut index_gpu = none;
    if let Some(di) = di.filter(|di| di.ibuf != 0) {
        if di.ind != 0 {
            index_gpu = ByteRange::at(di.ibuf, u64::MAX);
        } else if di.count > 0 {
            let width: u64 = match di.itype {
                0 => 1,
                1 => 2,
                _ => 4,
            };
            index = ByteRange::at(di.ibuf, width * di.count as u64);
        }
    }
    let own = [
        (READ_INDEX, index),
        (READ_INDIRECT, if cpu_args { none } else { args }),
        (
            READ_COUNT,
            if n != 0 { ByteRange::at(cnt, 4) } else { none },
        ),
        (READ_INDEX_GPU, index_gpu),
        (READ_ARGS_CPU, if cpu_args { args } else { none }),
    ];
    (own, mesh)
}

/// The replay's `scissored()`: the scissor (if any) clamped to the attachment's level.
fn scissored(att: &AttId, sc: Option<[i32; 4]>) -> Rect {
    let full = Rect {
        x: 0,
        y: 0,
        w: att.width,
        h: att.height,
    };
    let Some([x, y, w, h]) = sc else {
        return full;
    };
    let x0 = i64::from(x.max(0));
    let y0 = i64::from(y.max(0));
    let x1 = (i64::from(x) + i64::from(w)).min(i64::from(att.width));
    let y1 = (i64::from(y) + i64::from(h)).min(i64::from(att.height));
    if x1 <= x0 || y1 <= y0 {
        return Rect::default();
    }
    Rect {
        x: x0 as i32,
        y: y0 as i32,
        w: (x1 - x0) as u32,
        h: (y1 - y0) as u32,
    }
}

/// A clear the replay drops after its preparation step: lowered with an empty rectangle, so the
/// planner still runs the preparation (ending a pass over other targets) and then drops it.
fn dropped(target: ClearTarget) -> PlanOp {
    PlanOp::Clear {
        target,
        rect: Rect::default(),
        layers: 0,
        masked: false,
    }
}

fn clear_color(q: &QueueState, c: &PClearColor) -> PlanOp {
    let slot = if (0..8).contains(&c.index) {
        c.index as u8
    } else {
        8
    };
    let target = ClearTarget::Color(slot);
    let att = q
        .targets
        .filter(|rt| slot < rt.n_colors)
        .and_then(|rt| rt.colors.get(usize::from(slot)).copied().flatten());
    let Some(att) = att else {
        return dropped(target);
    };
    let mask = c.mask as u32;
    if mask == 0 {
        return dropped(target);
    }
    PlanOp::Clear {
        target,
        rect: scissored(&att, q.scissor),
        layers: att.layers,
        masked: mask & att.channels != att.channels,
    }
}

fn clear_ds(q: &QueueState, c: &PClearDs) -> PlanOp {
    let Some((rt, att)) = q.targets.and_then(|rt| rt.depth.map(|d| (rt, d))) else {
        return dropped(ClearTarget::DepthStencil {
            depth: false,
            stencil: false,
        });
    };
    let sm = (c.stencil_mask as u32) & 0xff;
    let masked = sm != 0 && sm != 0xff && rt.stencil_aspect;
    let depth = c.depth_mask != 0 && rt.depth_aspect;
    let stencil = masked || (sm == 0xff && rt.stencil_aspect);
    PlanOp::Clear {
        target: ClearTarget::DepthStencil { depth, stencil },
        rect: scissored(&att, q.scissor),
        layers: att.layers,
        masked,
    }
}

/// State records the marks do not depend on (`Gather`).
const fn no_mark(op: u32, gather: Gather) -> bool {
    let known = matches!(
        op,
        OP_BIND_STATE
            | OP_RENDER_COND
            | OP_VIEWPORTS
            | OP_DEPTH_CLAMP
            | OP_VP_SWIZZLE
            | OP_WAIT_EVENT
            | OP_WAIT_SYNC
    );
    !gather.plan
        && is_state(op)
        && (!known || matches!(op, OP_VIEWPORTS | OP_DEPTH_CLAMP | OP_VP_SWIZZLE) && !gather.l6)
}

/// Records that never end a pass: the replay's own list (`exec`) and what `vka_state_op` takes.
const fn is_state(op: u32) -> bool {
    matches!(
        op,
        OP_BEGIN
            | OP_SIGNAL_EVENT
            | OP_REPORT_COUNTER
            | OP_FENCE_SYNC
            | OP_RENDER_COND
            | OP_RESET_COUNTER
            | OP_WAIT_EVENT
            | OP_WAIT_SYNC
            | OP_COPY_STRIDE
            | OP_ALPHA_REF
            | OP_BIND_IMG
            | OP_BIND_SAMP
            | OP_BIND_SSBO
            | OP_BIND_STATE
            | OP_BIND_TEX
            | OP_BIND_TEX1
            | OP_BIND_UBO
            | OP_BIND_UBO_SMALL
            | OP_BIND_VATTR
            | OP_BIND_VBUF
            | OP_BIND_VBUF1
            | OP_BIND_VSTREAM
            | OP_BLEND_COLOR
            | OP_DEPTH_CLAMP
            | OP_DEPTH_RANGE
            | OP_PATCH_SIZE
            | OP_POLY_OFFSET
            | OP_PRIM_RESTART
            | OP_PUSH_CONST
            | OP_SET_SAMP_POOL
            | OP_SET_TEX_POOL
            | OP_STENCIL
            | OP_TF_BIND
            | OP_VIEWPORTS
            | OP_VP_SWIZZLE
    )
}

/// Pure state records that neither pass planning nor L6/L8 analysis read.
const fn plan_skips(op: u32) -> bool {
    matches!(
        op,
        OP_ALPHA_REF
            | OP_BIND_IMG
            | OP_BIND_SAMP
            | OP_BIND_TEX
            | OP_BIND_TEX1
            | OP_BIND_VATTR
            | OP_BIND_VSTREAM
            | OP_BLEND_COLOR
            | OP_COPY_STRIDE
            | OP_DEPTH_RANGE
            | OP_PATCH_SIZE
            | OP_POLY_OFFSET
            | OP_PRIM_RESTART
            | OP_PUSH_CONST
            | OP_SET_SAMP_POOL
            | OP_SET_TEX_POOL
            | OP_STENCIL
            | OP_TF_BIND
    )
}

/// Whether a walk with planning or L6 enabled may skip a record before `lower_one`.
const PLAN_STEPS_OVER: [bool; OP_MIN_SIZE.len()] = {
    let mut t = [false; OP_MIN_SIZE.len()];
    let mut op = 0;
    while op < t.len() {
        t[op] = plan_skips(op as u32);
        op += 1;
    }
    t
};

/// Whether a walk for the marks alone steps over a record, by op.
const STEPS_OVER: [bool; OP_MIN_SIZE.len()] = {
    let marks = Gather {
        plan: false,
        l6: false,
    };
    let mut t = [false; OP_MIN_SIZE.len()];
    let mut op = 0;
    while op < t.len() {
        t[op] = no_mark(op as u32, marks);
        op += 1;
    }
    t
};

/// The 32-bit field at `at` of a record, 0 where the record ends before it: a recorder leaves out
/// what a draw does not use and the bytes a state object does not have.
#[inline]
fn field_i32(r: &Record<'_>, at: usize) -> i32 {
    let b = r.payload.get(at..).and_then(|p| p.first_chunk());
    b.map_or(0, |b| i32::from_ne_bytes(*b))
}

/// A draw whose own record says nothing the marks depend on: no mesh draw, no multi-draw.
#[inline]
fn plain_draw(r: &Record<'_>) -> bool {
    let no_count = |at| field_i32(r, at) == 0 && field_i32(r, at + 4) == 0;
    match r.op {
        OP_DRAW => no_count(offset_of!(PDraw, mdi_cnt)) && field_i32(r, 0) != PRIM_MESH,
        OP_DRAW_IDX => no_count(offset_of!(PDrawIdx, mdi_cnt)),
        _ => false,
    }
}

// (not inlined: the loop over the records keeps its registers)
#[inline(never)]
fn lower_one(
    r: &Record<'_>,
    q: &mut QueueState,
    facts: &mut impl Facts,
    gather: Gather,
    out: &mut Lowered,
) -> PlanOp {
    let same = std::mem::take(&mut out.same);
    if r.op == OP_SET_RT {
        q.stale = false;
    }
    if q.stale {
        out.doubt(UNCERTAIN_STALE);
    }
    if no_mark(r.op, gather) {
        return PlanOp::State;
    }
    // the replay's mdi_rest: a later record of a multi-draw the GPU issues whole is skipped
    // before anything else, so it is no draw at all
    let mdi = match r.op {
        _ if plain_draw(r) => None,
        OP_DRAW => {
            let d = r.read::<PDraw>();
            (d.mdi_cnt != 0 && d.mdi_i > 0)
                .then(|| facts.mdi_gpu(false, d.prim, d.mdi_n.into(), d.mdi_stride.into()))
        }
        OP_DRAW_IDX => {
            let d = r.read::<PDrawIdx>();
            (d.mdi_cnt != 0 && d.mdi_i > 0)
                .then(|| facts.mdi_gpu(true, d.prim, d.mdi_n.into(), d.mdi_stride.into()))
        }
        _ => None,
    };
    if mdi == Some(true) {
        out.run = false;
        return PlanOp::State;
    }
    match r.op {
        OP_SET_RT => {
            let p = r.read::<PSetRt>();
            let t = out.resolved.iter().rev().find(|t| same_record(&t.rec, &p));
            let t = t.copied().unwrap_or_else(|| {
                let rt = facts.targets(&p);
                let t = Resolved {
                    rec: p,
                    rt: out.intern(rt),
                    ds_key: att_identity(
                        p.depth,
                        rt.depth.map_or(0, |d| d.serial),
                        p.has_dview != 0,
                        &p.dview,
                        facts.serial_keep(),
                    ),
                    rt_key: rt_key(&p, &rt, facts.serial_keep()),
                };
                out.resolved.push(t);
                t
            });
            if out.cur_rt_idx != Some(t.rt) {
                q.targets = Some(out.targets[t.rt as usize]);
            }
            (q.ds_key, q.rt_key) = (Some(t.ds_key), t.rt_key);
            out.cur_rt_idx = Some(t.rt);
            PlanOp::SetRt(t.rt)
        }
        OP_SCISSOR => {
            let s = r.read::<PScissor>();
            q.scissor = Some([s.x, s.y, s.w, s.h]);
            q.scissor_unsure = false;
            out.same = same;
            PlanOp::State
        }
        OP_BIND_PROGRAM => {
            let b = r.read::<PBindProgram>();
            let (mask, prog) = facts.bind(b.prog, b.stages as u32);
            let before = q.bound.marks();
            q.bind_program(mask, prog);
            out.same = same && q.bound.marks() == before;
            q.mesh_unseen &= mask & MESH_STAGES == 0;
            PlanOp::State
        }
        OP_BIND_VBUF | OP_BIND_VBUF1 => {
            let (first, n, ranges) = if r.op == OP_BIND_VBUF1 {
                let b = r.read::<PBindVbuf1>();
                let mut one = [[0u64; 2]; 16];
                one[0] = [b.addr, u64::from(b.size)];
                (b.index as i32, 1, one)
            } else {
                let b = r.read::<PBindVbuf>();
                (b.first, b.n, b.r)
            };
            // the replay's bounds: first <= 16 and n <= 16 - first, as unsigned
            if let (Ok(first), Ok(n)) = (usize::try_from(first), usize::try_from(n))
                && first <= 16
                && n <= 16 - first
            {
                for (k, [addr, size]) in ranges.iter().take(n).enumerate() {
                    let slot = usize::from(READ_VBUF) + first + k;
                    q.bufs.bind(slot, ByteRange::at(*addr, *size));
                    q.bufs.unsure_vbuf &= !(1 << (first + k));
                }
            }
            PlanOp::State
        }
        OP_BIND_UBO | OP_BIND_UBO_SMALL | OP_BIND_SSBO => {
            let (stage, index, addr, size) = if r.op == OP_BIND_UBO_SMALL {
                let b = r.read::<PBindUboSmall>();
                (
                    i32::from(b.stage),
                    i32::from(b.index),
                    b.addr,
                    u64::from(b.size),
                )
            } else {
                let b = r.read::<PBindBuf>();
                (b.stage, b.index, b.addr, b.size)
            };
            if (0..STAGES as i32).contains(&stage) && (0..16).contains(&index) {
                // what the replay reads of a binding without a size: up to 64 KiB of a UBO (its
                // `ub_range` caps that further), the device's storage range of an SSBO (any)
                let (base, size) = match (r.op, size) {
                    (OP_BIND_SSBO, 0) => (READ_SSBO, u64::MAX),
                    (OP_BIND_SSBO, s) => (READ_SSBO, s),
                    (_, 0) => (READ_UBO, 65536),
                    (_, s) => (READ_UBO, s),
                };
                let slot = usize::from(base) + stage as usize * 16 + index as usize;
                q.bufs.bind(slot, ByteRange::at(addr, size));
            }
            PlanOp::State
        }
        OP_RAST_DISCARD => {
            q.rast_discard = r.read::<PRastDiscard>().on != 0;
            q.discard_unsure = false;
            PlanOp::State
        }
        OP_BIND_STATE => {
            let b = r.read::<PBindState>();
            let word = u32::from_le_bytes([b.bytes[0], b.bytes[1], b.bytes[2], b.bytes[3]]);
            match b.kind {
                BIND_STATE_CHMASK => q.chmask = Some(word),
                BIND_STATE_COLOR => q.raster.color = Some(word),
                BIND_STATE_MS => q.raster.ms = b.bytes[..10].try_into().ok(),
                BIND_STATE_POLY => q.raster.poly = Some(word),
                BIND_STATE_DS => {
                    let before = q.ds_uses(false);
                    q.raster.ds = b.bytes[..8].try_into().ok().map(u64::from_le_bytes);
                    out.same = same && q.ds_uses(false) == before;
                }
                _ => {}
            }
            PlanOp::State
        }
        OP_VIEWPORTS => {
            let v = r.read::<PViewports>();
            // viewport 0 (a record from another first leaves it)
            if v.first == 0 && v.n > 0 {
                let [x, y, w, h, ..] = v.v[0];
                q.raster.viewport = Some([x, y, w, h]);
            }
            PlanOp::State
        }
        OP_DEPTH_CLAMP => {
            q.raster.depth_clamp = Some(r.read::<PDepthClamp>().on != 0);
            PlanOp::State
        }
        OP_VP_SWIZZLE => {
            let v = r.read::<PVpSwizzle>();
            if v.first == 0 && v.n > 0 {
                q.raster.vp_swizzle = Some(v.sw[0]);
            }
            PlanOp::State
        }
        OP_RENDER_COND => {
            let c = r.read::<PRenderCond>();
            q.render_cond = match c.mode {
                3 => RenderCond::Skip,
                m if m >= 2 => RenderCond::Draw,
                _ => RenderCond::Unknown,
            };
            if q.render_cond == RenderCond::Unknown {
                out.run = false;
            }
            q.cond_outcome = None;
            out.cur_cond = (q.render_cond == RenderCond::Unknown).then(|| {
                out.conds += 1;
                out.conds - 1
            });
            PlanOp::State
        }
        OP_TF_STATE => {
            let what = r.read::<PTfState>().what;
            match what {
                0 => {
                    q.tf_active = true;
                    q.tf_captured = false;
                    PlanOp::State
                }
                3 => {
                    q.tf_active = true;
                    PlanOp::State
                }
                _ => {
                    q.tf_active = false;
                    if std::mem::take(&mut q.tf_captured) {
                        PlanOp::TfEnd
                    } else {
                        PlanOp::State
                    }
                }
            }
        }
        OP_CLEAR_COLOR | OP_CLEAR_DS | OP_DRAW | OP_DRAW_IDX => match q.render_cond {
            // The replay calls neither the clear nor the draw path: no preparation, no pass.
            RenderCond::Skip => {
                out.run = false;
                PlanOp::State
            }
            cond => {
                if cond == RenderCond::Unknown {
                    let clear = r.op != OP_DRAW && r.op != OP_DRAW_IDX;
                    let runs = if clear { COND_CLEARS } else { COND_DRAWS };
                    match out.cur_cond {
                        // shortcut: what a skipped draw would have done to the queue state (TF
                        // capture) stays applied; resolve this when TF games show mismatches
                        Some(c) => {
                            out.cond_ops.push((out.count, c, clear));
                        }
                        // set by an earlier submission: its outcome was reported there
                        None => match q.cond_outcome {
                            Some(o) if o & COND_GPU != 0 => {
                                out.doubt_gpu_cond();
                            }
                            Some(o) if o & runs == 0 => {
                                out.run = false;
                                return PlanOp::State;
                            }
                            Some(_) => {}
                            None => out.doubt(UNCERTAIN_RENDER_COND),
                        },
                    }
                }
                let mesh = r.op == OP_DRAW && field_i32(r, 0) == PRIM_MESH;
                let op = match r.op {
                    OP_CLEAR_COLOR => clear_color(q, &r.read::<PClearColor>()),
                    OP_CLEAR_DS => clear_ds(q, &r.read::<PClearDs>()),
                    _ => {
                        if q.tf_active && !q.tf_captured {
                            q.tf_captured = q.programs[0]
                                .is_some_and(|p| p.tf_capture && facts.captures(p.vertex));
                        }
                        let (d, di) = if !gather.plan && !gather.l6 {
                            (None, None)
                        } else if r.op == OP_DRAW {
                            (Some(r.read::<PDraw>()), None)
                        } else {
                            (None, Some(r.read::<PDrawIdx>()))
                        };
                        if q.bound.unknown != 0 || q.mesh_unseen && mesh {
                            out.doubt(UNCERTAIN_PROGRAM);
                        }
                        // a draw the render condition may skip was just listed
                        let maybe = out.cond_ops.last().is_some_and(|c| c.0 == out.count);
                        let overwrites = if !gather.l6 || maybe || q.render_cond != RenderCond::Draw
                        {
                            0
                        } else {
                            q.overwrites(d.as_ref(), di.as_ref())
                        };
                        if overwrites != 0
                            && let Some(rt_key) = q.rt_key
                            && !q.stale
                            && q.programs[STAGE_FRAGMENT as usize].is_some_and(|p| p.known)
                            && let (Some(rt_idx), Some(rt)) = (out.cur_rt_idx, q.targets)
                        {
                            out.l6.push(L6Op {
                                op: out.count,
                                rt: rt_idx,
                                mask: overwrites,
                                pass_sig: l6_pass_sig(rt_key, &rt),
                                draw_sig: l6_draw_sig(q, d.as_ref(), di.as_ref(), overwrites),
                                expected: u64::from(rt.width) * u64::from(rt.height),
                            });
                        }
                        if gather.plan {
                            let gpu_mdi = match (d, di) {
                                (Some(d), _) if d.mdi_cnt != 0 => facts.mdi_gpu(
                                    false,
                                    d.prim,
                                    d.mdi_n.into(),
                                    d.mdi_stride.into(),
                                ),
                                (_, Some(d)) if d.mdi_cnt != 0 => {
                                    facts.mdi_gpu(true, d.prim, d.mdi_n.into(), d.mdi_stride.into())
                                }
                                _ => false,
                            };
                            let (own, mesh) = own_reads(d.as_ref(), di.as_ref(), gpu_mdi);
                            PlanOp::Draw {
                                storage_writes: q.draw_writes(),
                                colors: q.colors(),
                                overwrites,
                                reads: out.draw_reads(q, own, mesh, maybe),
                            }
                        } else {
                            PlanOp::Draw {
                                storage_writes: false,
                                colors: COLORS_UNKNOWN,
                                overwrites,
                                reads: DrawReads::default(),
                            }
                        }
                    }
                };
                // a depth or stencil clear writes, and reads what it does not cover
                let (uses, l8_img_safe) = match op {
                    PlanOp::Clear {
                        target: ClearTarget::DepthStencil { depth, stencil },
                        ..
                    } => (
                        (if depth {
                            DS_DEPTH_READ | DS_DEPTH_WRITE
                        } else {
                            0
                        }) | (if stencil {
                            DS_STENCIL_READ | DS_STENCIL_WRITE
                        } else {
                            0
                        }),
                        true,
                    ),
                    PlanOp::Clear { .. } => (0, true),
                    _ => (q.ds_uses(mesh), q.draw_img_safe(mesh)),
                };
                let draw = matches!(op, PlanOp::Draw { .. });
                let ds = DsMark {
                    op: out.count,
                    last: out.count,
                    key: q.ds_key,
                    uses,
                    targets: q.rt_key,
                    loud: draw && q.bound.loud != 0,
                };
                let l8 = L8Op {
                    op: out.count,
                    last: out.count,
                    rt: out.cur_rt_idx,
                    img_safe: l8_img_safe,
                    uncond: q.render_cond == RenderCond::Draw,
                };
                // (each draw of a plan is an op of its own, as is one that may still be skipped,
                // capture, or make the submission uncertain)
                let goes_on = draw
                    && !gather.plan
                    && !gather.l6
                    && cond == RenderCond::Draw
                    && !(q.stale || q.bound.unknown != 0 || q.tf_active && !q.tf_captured)
                    && plain_draw(r);
                if out.mark(ds, l8, goes_on) {
                    return PlanOp::State;
                }
                op
            }
        },
        OP_BARRIER => PlanOp::Barrier,
        OP_UPDATE_UB => {
            let u = r.read::<PUpdateUb>();
            PlanOp::UpdateUb {
                dst: u.dst,
                len: u32::try_from(u.size).unwrap_or(u32::MAX),
            }
        }
        OP_DISCARD => {
            let d = r.read::<PDiscard>();
            let target = if d.kind == DISCARD_DS {
                DiscardTarget::DepthStencil
            } else if (0..8).contains(&d.index) {
                DiscardTarget::Color(d.index as u8)
            } else {
                DiscardTarget::None
            };
            out.l8.push(L8Op {
                op: out.count,
                last: out.count,
                rt: out.cur_rt_idx,
                img_safe: true,
                uncond: q.render_cond == RenderCond::Draw,
            });
            PlanOp::Discard(target)
        }
        OP_TILED_CACHE => PlanOp::TiledCache,
        OP_WAIT_EVENT | OP_WAIT_SYNC => {
            out.l8_breaks.push(out.count);
            out.run = false;
            PlanOp::State
        }
        op if is_state(op) => PlanOp::State,
        // What `vka_state_op` refuses ends the pass: dispatch, DLSS, clear_tex, clear_buf, the
        // B2B/B2T/T2B/T2T copies, draw_tex, and any op it does not know.
        _ => PlanOp::Work,
    }
}

/// Lowers one submission's records. On a malformed walk the records before it stay applied to the
/// queue state, as the replay applies them; the replay may also go on where this walk stops (a
/// CALL to an unknown segment, a short record), so the queue is marked `stale` and its later
/// submissions count as uncertain until the next `OP_SET_RT`.
pub fn lower<'a>(
    records: impl IntoIterator<Item = Result<Record<'a>, IrError>>,
    facts: &mut impl Facts,
    q: &mut QueueState,
) -> Result<Lowered, LowerError> {
    let mut out = Lowered::default();
    lower_into(records, facts, q, Gather::all(), MAX_LOWERED_OPS, &mut out)?;
    Ok(out)
}

/// `lower` for what `gather` names, into `out`, whose memory it takes over: a queue is lowered for
/// the same all its life. At most `cap` records.
pub(crate) fn lower_into<'a>(
    records: impl IntoIterator<Item = Result<Record<'a>, IrError>>,
    facts: &mut impl Facts,
    q: &mut QueueState,
    gather: Gather,
    cap: usize,
    out: &mut Lowered,
) -> Result<(), LowerError> {
    out.clear();
    q.rt_key = None;
    if let Some(rt) = q.targets {
        let idx = out.intern(rt);
        out.initial = Some(idx);
        out.cur_rt_idx = Some(idx);
    }
    let marks_only = !gather.plan && !gather.l6;
    for r in records {
        if out.count as usize >= cap {
            q.stale = true;
            q.forget_draw_state();
            return Err(LowerError::TooLong);
        }
        let r = r.map_err(|e| {
            q.stale = true;
            q.forget_draw_state();
            LowerError::Ir(e)
        })?;
        if !q.stale && PLAN_STEPS_OVER.get(r.op as usize) == Some(&true) {
            out.count += 1;
            continue;
        }
        if marks_only && !q.stale {
            if STEPS_OVER.get(r.op as usize) == Some(&true) {
                out.count += 1;
                continue;
            }
            // (of the state bound only the depth and stencil state)
            if r.op == OP_BIND_STATE && field_i32(&r, 0) != BIND_STATE_DS {
                out.count += 1;
                continue;
            }
            if out.same && plain_draw(&r) {
                out.again();
                out.count += 1;
                continue;
            }
        }
        let op = lower_one(&r, q, facts, gather, out);
        if !matches!(op, PlanOp::State) {
            out.has_clear |= matches!(op, PlanOp::Clear { .. });
            out.has_tf_end |= matches!(op, PlanOp::TfEnd);
            out.run &= matches!(op, PlanOp::Draw { .. } | PlanOp::SetRt(_));
            out.ops.push((out.count, op));
        }
        out.count += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{EndCause, Load, SLOT_DEPTH, SLOT_STENCIL};
    use rt_ir::{OP_DISPATCH, OP_END, Payload, SubmissionView};
    use std::collections::HashMap;

    const W: u32 = 1280;
    const H: u32 = 720;
    const STORE_PROG: u64 = 0x5000;
    const FS_STORE_PROG: u64 = 0x6000;
    const TF_PROG: u64 = 0x7000;
    const UNKNOWN_PROG: u64 = 0x8000;
    const ONE_OUTPUT_PROG: u64 = 0x9000;
    const DISCARD_PROG: u64 = 0xa000;
    /// Its shaders before the pixel shader read no image or memory (rule B3).
    const QUIET_PROG: u64 = 0xb000;

    struct Mock;

    impl Facts for Mock {
        fn targets(&mut self, rt: &PSetRt) -> RtSet {
            let mut r = RtSet {
                n_colors: rt.n.clamp(0, 8) as u8,
                width: W,
                height: H,
                layers: 1,
                ..Default::default()
            };
            for i in 0..usize::from(r.n_colors) {
                if rt.color[i] != 0 {
                    r.colors[i] = Some(AttId {
                        serial: rt.color[i],
                        view: 1,
                        width: W,
                        height: H,
                        layers: 1,
                        channels: 0xf,
                    });
                }
            }
            if rt.depth != 0 {
                r.depth = Some(AttId {
                    serial: rt.depth,
                    view: 2,
                    width: W,
                    height: H,
                    layers: 1,
                    channels: 0,
                });
                r.depth_aspect = true;
                r.stencil_aspect = true;
            }
            r
        }

        fn bind(&mut self, prog: u64, stages: u32) -> (u32, Option<ProgramFacts>) {
            let writing_stages = match prog {
                STORE_PROG => 1 << 0,
                FS_STORE_PROG => 1 << STAGE_FRAGMENT,
                _ => 0,
            };
            let facts = ProgramFacts {
                key: prog,
                writing_stages,
                tf_capture: prog == TF_PROG,
                vertex: 0,
                known: prog != UNKNOWN_PROG,
                pre_frag_quiet: prog == QUIET_PROG,
                img_read_free: false,
                fs: (prog == ONE_OUTPUT_PROG || prog == DISCARD_PROG).then_some(FsFacts {
                    outputs: 0b1,
                    full_outputs: 0b1,
                    discard: prog == DISCARD_PROG,
                    ..FsFacts::default()
                }),
            };
            (stages, (prog != 0).then_some(facts))
        }
    }

    fn bytes<T: Payload>(p: &T) -> Vec<u8> {
        // SAFETY: payload types are plain data without padding the schema does not name.
        unsafe { std::slice::from_raw_parts((p as *const T).cast::<u8>(), size_of::<T>()) }.to_vec()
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

    fn zeroed<T: Payload>() -> T {
        // SAFETY: payload types are plain data; all-zero is a valid value.
        unsafe { std::mem::zeroed() }
    }

    fn set_rt(color: u64, depth: u64) -> Vec<u8> {
        let mut p: PSetRt = zeroed();
        p.n = 1;
        p.color[0] = color;
        p.depth = depth;
        rec(OP_SET_RT, &bytes(&p))
    }

    fn clear_color(mask: i32) -> Vec<u8> {
        let mut p: PClearColor = zeroed();
        p.mask = mask;
        rec(OP_CLEAR_COLOR, &bytes(&p))
    }

    fn clear_ds(depth_mask: i32, stencil_mask: i32) -> Vec<u8> {
        let mut p: PClearDs = zeroed();
        p.depth_mask = depth_mask;
        p.stencil_mask = stencil_mask;
        rec(OP_CLEAR_DS, &bytes(&p))
    }

    fn scissor(x: i32, y: i32, w: i32, h: i32) -> Vec<u8> {
        let p = PScissor { x, y, w, h };
        rec(OP_SCISSOR, &bytes(&p))
    }

    fn bind(prog: u64, stages: i32) -> Vec<u8> {
        let mut p: PBindProgram = zeroed();
        p.prog = prog;
        p.stages = stages;
        rec(OP_BIND_PROGRAM, &bytes(&p))
    }

    fn draw() -> Vec<u8> {
        rec(OP_DRAW, &[0u8; 64])
    }

    fn simple(op: u32) -> Vec<u8> {
        rec(op, &[0u8; 64])
    }

    fn lower_seg(parts: &[Vec<u8>], q: &mut QueueState) -> Result<Lowered, LowerError> {
        let mut seg: Vec<u8> = parts.concat();
        seg.extend(rec(OP_END, &[]));
        let segs: HashMap<u64, &[u8]> = HashMap::from([(0x1000u64, seg.as_slice())]);
        let handles = [0x1000u64];
        let view = SubmissionView::new(&handles, &segs);
        lower(view.ops(), &mut Mock, q)
    }

    fn turnip() -> SkeletonConfig {
        SkeletonConfig::default()
    }

    #[test]
    fn a_whole_clear_folds_into_the_load_op() {
        let mut q = QueueState::default();
        let l = lower_seg(&[set_rt(7, 0), clear_color(0xf), draw()], &mut q).unwrap();
        assert_eq!(l.count, 3, "one planner op per record");
        let p = l.plan(turnip());
        assert_eq!(p.passes.len(), 1);
        assert_eq!(p.passes[0].load[0], Load::Clear);
    }

    #[test]
    fn a_scissored_clear_is_late_and_a_scissor_outside_drops_it() {
        let mut q = QueueState::default();
        let ops = [
            set_rt(7, 0),
            scissor(10, 10, 100, 100),
            clear_color(0xf),
            draw(),
        ];
        let p = lower_seg(&ops, &mut q).unwrap().plan(turnip());
        assert_eq!(p.passes[0].late_clears, 1);
        let mut q = QueueState::default();
        let ops = [
            set_rt(7, 0),
            scissor(2000, 0, 10, 10),
            clear_color(0xf),
            draw(),
        ];
        let p = lower_seg(&ops, &mut q).unwrap().plan(turnip());
        assert_eq!((p.passes[0].late_clears, p.clears_outside), (0, 0));
    }

    #[test]
    fn a_channel_masked_clear_goes_outside() {
        let mut q = QueueState::default();
        let p = lower_seg(&[set_rt(7, 0), draw(), clear_color(0x7), draw()], &mut q)
            .unwrap()
            .plan(turnip());
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].end, EndCause::Clear);
        assert_eq!(p.clears_outside, 1);
    }

    #[test]
    fn a_clear_of_an_unbound_slot_or_with_no_mask_is_dropped() {
        let mut q = QueueState::default();
        let p = lower_seg(&[set_rt(7, 0), clear_color(0), draw()], &mut q)
            .unwrap()
            .plan(turnip());
        assert_eq!(p.passes[0].load[0], Load::Load);
        let mut q = QueueState::default();
        let mut c: PClearColor = zeroed();
        c.index = 3;
        c.mask = 0xf;
        let ops = [set_rt(7, 0), rec(OP_CLEAR_COLOR, &bytes(&c)), draw()];
        let p = lower_seg(&ops, &mut q).unwrap().plan(turnip());
        assert_eq!((p.passes[0].late_clears, p.clears_outside), (0, 0));
    }

    #[test]
    fn depth_and_stencil_clears_follow_the_replay() {
        let mut q = QueueState::default();
        let p = lower_seg(&[set_rt(7, 9), clear_ds(1, 0xff), draw()], &mut q)
            .unwrap()
            .plan(turnip());
        assert_eq!(p.passes[0].load[SLOT_DEPTH], Load::Clear);
        assert_eq!(p.passes[0].load[SLOT_STENCIL], Load::Clear);
        let mut q = QueueState::default();
        let p = lower_seg(&[set_rt(7, 9), draw(), clear_ds(1, 0x0f), draw()], &mut q)
            .unwrap()
            .plan(turnip());
        assert_eq!(p.clears_outside, 2, "stencil drawn, depth cleared outside");
        let mut q = QueueState::default();
        let p = lower_seg(&[set_rt(7, 0), draw(), clear_ds(1, 0xff), draw()], &mut q)
            .unwrap()
            .plan(turnip());
        assert_eq!(p.passes.len(), 1, "no depth attachment: dropped");
    }

    #[test]
    fn storage_writes_of_the_bound_program_end_the_pass_at_a_barrier() {
        let mut q = QueueState::default();
        let ops = [
            set_rt(7, 0),
            bind(STORE_PROG, 0x1f),
            draw(),
            simple(OP_BARRIER),
            draw(),
        ];
        let p = lower_seg(&ops, &mut q).unwrap().plan(turnip());
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].end, EndCause::Barrier);
        // A fragment-only writer does not write while rasterization is discarded.
        let mut q = QueueState::default();
        let discard = rec(OP_RAST_DISCARD, &bytes(&PRastDiscard { on: 1 }));
        let ops = [
            set_rt(7, 0),
            bind(FS_STORE_PROG, 0x1f),
            discard,
            draw(),
            simple(OP_BARRIER),
            draw(),
        ];
        let p = lower_seg(&ops, &mut q).unwrap().plan(turnip());
        assert_eq!(p.passes.len(), 1);
    }

    #[test]
    fn a_pass_begins_quiet_where_no_draw_reads_before_its_pixel_shader_up_to_the_next_work() {
        let mut q = QueueState::default();
        let ops = [
            set_rt(7, 0),
            bind(QUIET_PROG, 0x1f),
            draw(),
            simple(OP_DISPATCH),
            set_rt(8, 0),
            draw(),
            bind(ONE_OUTPUT_PROG, 0x1f),
            draw(),
            simple(OP_DISPATCH),
            bind(QUIET_PROG, 0x1f),
            draw(),
        ];
        let l = lower_seg(&ops, &mut q).unwrap();
        assert_eq!(l.loud, vec![7]);
        let p = l.plan(turnip());
        // the quiet draw, then work: whatever the replay's passes, nothing loud before the work
        assert!(p.quiet_at(0) && p.quiet_at(2));
        // the stretch after the first dispatch meets a program that reads before its pixel shader
        assert!(!p.quiet_at(4) && !p.quiet_at(5) && !p.quiet_at(7));
        // after the second dispatch, quiet to the submission's end
        assert!(p.quiet_at(8) && p.quiet_at(10));
        // flushed plans keep the marks
        assert_eq!(l.plan_flushed(turnip(), &[]).quiet_breaks, p.quiet_breaks);
        // an unknown program is loud whatever it was told
        let mut q = QueueState::default();
        let ops = [set_rt(7, 0), bind(UNKNOWN_PROG, 0x1f), draw()];
        assert!(!lower_seg(&ops, &mut q).unwrap().plan(turnip()).quiet_at(0));
    }

    #[test]
    fn work_ops_end_the_pass_and_state_ops_do_not() {
        let mut q = QueueState::default();
        let ops = [
            set_rt(7, 0),
            draw(),
            simple(OP_TF_STATE),
            simple(OP_WAIT_SYNC),
            draw(),
            simple(OP_DISPATCH),
            draw(),
        ];
        let p = lower_seg(&ops, &mut q).unwrap().plan(turnip());
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].end, EndCause::Work);
        assert_eq!(p.passes[0].draws, 2);
    }

    #[test]
    fn a_large_inline_update_ends_the_pass() {
        let mut q = QueueState::default();
        let mut u: PUpdateUb = zeroed();
        u.size = 70_000;
        let ops = [set_rt(7, 0), draw(), rec(OP_UPDATE_UB, &bytes(&u)), draw()];
        let p = lower_seg(&ops, &mut q).unwrap().plan(turnip());
        assert_eq!(p.passes[0].end, EndCause::Ub);
    }

    #[test]
    fn targets_scissor_and_programs_carry_into_the_next_submission() {
        let mut q = QueueState::default();
        lower_seg(
            &[
                set_rt(7, 0),
                scissor(10, 10, 100, 100),
                bind(STORE_PROG, 0x1f),
            ],
            &mut q,
        )
        .unwrap();
        let l = lower_seg(
            &[clear_color(0xf), draw(), simple(OP_BARRIER), draw()],
            &mut q,
        )
        .unwrap();
        assert!(l.initial.is_some());
        let p = l.plan(turnip());
        assert_eq!(
            p.passes[0].late_clears, 1,
            "the scissor from the earlier submission"
        );
        assert_eq!(
            p.passes[0].end,
            EndCause::Barrier,
            "the storage-writing program is still bound"
        );
    }

    #[test]
    fn a_malformed_walk_keeps_what_was_applied_before_it() {
        let mut q = QueueState::default();
        let mut bad = set_rt(8, 0);
        bad[4] = 3; // size below 8
        let r = lower_seg(&[set_rt(7, 0), scissor(1, 2, 3, 4), bad], &mut q);
        assert!(matches!(r, Err(LowerError::Ir(_))));
        assert_eq!(
            q.targets.map(|t| t.colors[0].map(|a| a.serial)),
            Some(Some(7))
        );
        assert_eq!(q.scissor, Some([1, 2, 3, 4]));
        assert!(q.stale);
        let l = lower_seg(&[draw(), set_rt(7, 0), draw()], &mut q).unwrap();
        assert_eq!(l.uncertain, 1, "uncertain until the next OP_SET_RT");
        assert_eq!(l.uncertain_why, UNCERTAIN_STALE);
        assert!(!q.stale);
    }

    #[test]
    fn a_draw_with_an_unknown_program_makes_the_submission_uncertain() {
        let mut q = QueueState::default();
        let l = lower_seg(&[set_rt(7, 0), bind(UNKNOWN_PROG, 0x1f), draw()], &mut q).unwrap();
        assert_eq!(l.uncertain, 1);
        assert_eq!(l.uncertain_why, UNCERTAIN_PROGRAM);
        let mut q = QueueState::default();
        let l = lower_seg(&[set_rt(7, 0), bind(STORE_PROG, 0x1f), draw()], &mut q).unwrap();
        assert_eq!(l.uncertain, 0);
    }

    fn tf(what: i32) -> Vec<u8> {
        let mut p: PTfState = zeroed();
        p.what = what;
        rec(OP_TF_STATE, &bytes(&p))
    }

    #[test]
    fn a_transform_feedback_end_after_a_capture_ends_the_pass() {
        let mut q = QueueState::default();
        let ops = [
            set_rt(7, 0),
            bind(TF_PROG, 0x1f),
            tf(0),
            draw(),
            tf(1),
            draw(),
        ];
        let p = lower_seg(&ops, &mut q).unwrap().plan(turnip());
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].end, EndCause::Tf);
        // No capture since Begin: End does nothing.
        let mut q = QueueState::default();
        let ops = [
            set_rt(7, 0),
            bind(STORE_PROG, 0x1f),
            tf(0),
            draw(),
            tf(1),
            draw(),
        ];
        assert_eq!(
            lower_seg(&ops, &mut q).unwrap().plan(turnip()).passes.len(),
            1
        );
        // Pause after a capture ends the pass; the capture after Resume ends it again at End.
        let mut q = QueueState::default();
        let ops = [
            set_rt(7, 0),
            bind(TF_PROG, 0x1f),
            tf(0),
            draw(),
            tf(2),
            tf(3),
            draw(),
            tf(1),
        ];
        let p = lower_seg(&ops, &mut q).unwrap().plan(turnip());
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].end, EndCause::Tf);
        assert_eq!(p.passes[1].end, EndCause::Tf);
    }

    fn render_cond(mode: i32) -> Vec<u8> {
        let mut p: PRenderCond = zeroed();
        p.mode = mode;
        rec(OP_RENDER_COND, &bytes(&p))
    }

    #[test]
    fn a_skipping_render_condition_skips_clears_and_draws_without_preparation() {
        let mut q = QueueState::default();
        let ops = [
            set_rt(7, 0),
            draw(),
            set_rt(8, 0),
            render_cond(3),
            clear_color(0xf),
            draw(),
            render_cond(2),
            set_rt(7, 0),
            draw(),
        ];
        let p = lower_seg(&ops, &mut q).unwrap().plan(turnip());
        assert_eq!(
            p.passes.len(),
            1,
            "the skipped clear for other targets did not end the pass"
        );
        assert_eq!(p.passes[0].draws, 2);
        assert_eq!(p.clears_outside, 0);
    }

    #[test]
    fn a_render_condition_from_memory_waits_for_the_replays_outcome() {
        let mut q = QueueState::default();
        let mut l = lower_seg(
            &[set_rt(7, 0), render_cond(0), clear_color(0xf), draw()],
            &mut q,
        )
        .unwrap();
        assert_eq!((l.uncertain, l.conds), (0, 1));
        assert_eq!(l.cond_ops, vec![(2, 0, true), (3, 0, false)]);
        assert_eq!(
            q.render_cond,
            RenderCond::Unknown,
            "it carries into the next submission"
        );
        assert!(!l.resolve(&[]), "one outcome per condition");
        let mut skipped = l.clone();
        assert!(skipped.resolve(&[0]));
        assert_eq!(skipped.dense()[2..], [PlanOp::State, PlanOp::State]);
        assert!(
            l.resolve(&[COND_DRAWS]),
            "the clear is skipped, the draw runs"
        );
        assert_eq!(l.dense()[2], PlanOp::State);
        assert!(matches!(l.dense()[3], PlanOp::Draw { .. }));

        // set by an earlier submission: its outcome was reported there
        let l = lower_seg(&[draw()], &mut q).unwrap();
        assert_eq!((l.uncertain_why, l.conds), (UNCERTAIN_RENDER_COND, 0));
    }

    #[test]
    fn a_draw_writes_the_colour_slots_its_write_mask_enables() {
        let chmask = |m: u32| {
            let mut b: PBindState = zeroed();
            b.kind = BIND_STATE_CHMASK;
            b.bytes[..4].copy_from_slice(&m.to_le_bytes());
            rec(OP_BIND_STATE, &bytes(&b))
        };
        let colors = |l: &Lowered| match l.dense().last() {
            Some(PlanOp::Draw { colors, .. }) => *colors,
            o => panic!("not a draw: {o:?}"),
        };
        let mut q = QueueState::default();
        let l = lower_seg(&[set_rt(7, 0), draw()], &mut q).unwrap();
        assert_eq!(colors(&l), COLORS_UNKNOWN, "no mask bound yet");
        // targets 0 and 2 (one channel of 2 is enough), not 1
        let l = lower_seg(&[chmask(0x0000_010f), draw()], &mut q).unwrap();
        assert_eq!(colors(&l), 0b101);
        let mut r: PRastDiscard = zeroed();
        r.on = 1;
        let l = lower_seg(&[rec(OP_RAST_DISCARD, &bytes(&r)), draw()], &mut q).unwrap();
        assert_eq!(colors(&l), 0, "rasterizer discard writes no colour");
        // after a malformed walk neither the mask nor the discard is known
        q.forget_draw_state();
        let l = lower_seg(&[set_rt(7, 0), draw()], &mut q).unwrap();
        assert_eq!(colors(&l), COLORS_UNKNOWN);
        let l = lower_seg(&[chmask(0), draw()], &mut q).unwrap();
        assert_eq!(colors(&l), 0, "a mask of 0 writes nothing");
    }

    #[test]
    fn mdi_gpu_follows_the_replays_rule() {
        let m = MdiGpu {
            kinds: 1,
            max_draws: 100,
        };
        assert!(m.issues(false, 4, 10, 16));
        assert!(!m.issues(true, 4, 10, 20), "indexed not supported here");
        assert!(!m.issues(false, 7, 10, 16), "quads are expanded");
        assert!(!m.issues(false, 2, 10, 16), "line loops are expanded");
        assert!(
            !m.issues(false, 0x20, 10, 16),
            "an unknown primitive is expanded"
        );
        assert!(!m.issues(false, 4, 0, 16));
        assert!(!m.issues(false, 4, 101, 16));
        assert!(!m.issues(false, 4, 10, 12));
        assert!(!m.issues(false, 4, 10, 18));
        assert!(m.issues(false, 4, 100, 16), "up to the device's count");
        assert!(!m.issues(false, -1, 10, 16));
        let indexed = MdiGpu {
            kinds: 2,
            max_draws: 100,
        };
        assert!(indexed.issues(true, 4, 10, 20) && !indexed.issues(false, 4, 10, 16));
        assert!(MdiGpu::default().kinds == 0 && !MdiGpu::default().issues(false, 4, 1, 16));
    }

    #[test]
    fn later_records_of_a_gpu_multi_draw_are_no_draws() {
        struct Gpu;
        impl Facts for Gpu {
            fn targets(&mut self, rt: &PSetRt) -> RtSet {
                Mock.targets(rt)
            }
            fn bind(&mut self, prog: u64, stages: u32) -> (u32, Option<ProgramFacts>) {
                Mock.bind(prog, stages)
            }
            fn mdi_gpu(&self, indexed: bool, prim: i32, n: u32, stride: u32) -> bool {
                MdiGpu {
                    kinds: 3,
                    max_draws: 64,
                }
                .issues(indexed, prim, n, stride)
            }
        }
        let rec_i = |i: i32| {
            let mut d: PDraw = zeroed();
            d.prim = 4;
            d.mdi_cnt = 0x9000;
            d.mdi_i = i;
            d.mdi_n = 8;
            d.mdi_stride = 16;
            rec(OP_DRAW, &bytes(&d))
        };
        let mut seg: Vec<u8> = [set_rt(7, 0), rec_i(0), rec_i(1), rec_i(2)].concat();
        seg.extend(rec(OP_END, &[]));
        let segs: HashMap<u64, &[u8]> = HashMap::from([(0x1000u64, seg.as_slice())]);
        let handles = [0x1000u64];
        let mut q = QueueState::default();
        let l = lower(SubmissionView::new(&handles, &segs).ops(), &mut Gpu, &mut q).unwrap();
        assert!(
            matches!(l.dense()[1], PlanOp::Draw { .. }),
            "the first record draws them all"
        );
        assert_eq!(l.dense()[2..], [PlanOp::State, PlanOp::State]);
        // the replay draws each record when the GPU cannot (Mock: never)
        let l = lower(
            SubmissionView::new(&handles, &segs).ops(),
            &mut Mock,
            &mut q,
        )
        .unwrap();
        assert!(
            l.dense()[1..]
                .iter()
                .all(|o| matches!(o, PlanOp::Draw { .. }))
        );
    }

    #[test]
    fn a_carried_render_condition_follows_the_reported_outcome() {
        let mut q = QueueState::default();
        let l = lower_seg(&[set_rt(7, 0), render_cond(0)], &mut q).unwrap();
        assert_eq!(l.cond_in_force(), Some(0));
        // its submission's done carries this; clears run, draws are skipped
        q.cond_outcome = Some(COND_CLEARS);
        let l = lower_seg(&[clear_color(0xf), draw()], &mut q).unwrap();
        assert_eq!(l.uncertain, 0);
        assert!(matches!(l.dense()[0], PlanOp::Clear { .. }));
        assert_eq!(l.dense()[1], PlanOp::State);
        // the GPU decided it: the replay may still fall back, so it cannot be planned
        q.cond_outcome = Some(COND_DRAWS | COND_GPU);
        let l = lower_seg(&[draw()], &mut q).unwrap();
        assert_eq!(l.uncertain_why, UNCERTAIN_RENDER_COND);
        // a condition the stream decides ends the memory one: nothing to report or carry
        let l = lower_seg(&[render_cond(2), draw()], &mut q).unwrap();
        assert_eq!(
            (l.conds, l.cond_in_force(), q.cond_outcome),
            (0, None, None)
        );
        assert_eq!(l.uncertain, 0);
    }

    #[test]
    fn a_target_record_is_resolved_once_a_submission_unless_a_field_of_it_differs() {
        struct Asked(Mock, u32);
        impl Facts for Asked {
            fn targets(&mut self, rt: &PSetRt) -> RtSet {
                self.1 += 1;
                self.0.targets(rt)
            }
            fn bind(&mut self, prog: u64, stages: u32) -> (u32, Option<ProgramFacts>) {
                self.0.bind(prog, stages)
            }
        }
        let base = || PSetRt {
            n: 2,
            color: [3, 4, 0, 0, 0, 0, 0, 0],
            has_cview: [1, 1, 0, 0, 0, 0, 0, 0],
            depth: 9,
            has_dview: 1,
            ..zeroed()
        };
        let asked = |change: fn(&mut PSetRt)| {
            let mut other = base();
            change(&mut other);
            let mut seg = [&base(), &other, &base(), &other]
                .map(|p| rec(OP_SET_RT, &bytes(p)))
                .concat();
            seg.extend(rec(OP_END, &[]));
            let segs: HashMap<u64, &[u8]> = HashMap::from([(0x1000u64, seg.as_slice())]);
            let (handles, mut out) = ([0x1000u64], Lowered::default());
            let mut times = [0; 2];
            for n in &mut times {
                let (mut facts, mut q) = (Asked(Mock, 0), QueueState::default());
                let ops = SubmissionView::new(&handles, &segs);
                lower_into(ops.ops(), &mut facts, &mut q, Gather::all(), 99, &mut out).unwrap();
                assert_eq!(out.ops.len(), 4);
                *n = facts.1;
            }
            assert_eq!(times[0], times[1], "the next submission asks again");
            times[0]
        };
        assert_eq!(asked(|_| {}), 1);
        assert_eq!(asked(|p| (p.color[2], p.cview[5][1]) = (7, 7)), 1);
        let differ: [fn(&mut PSetRt); 8] = [
            |p| p.n = 1,
            |p| p.color[1] = 5,
            |p| p.has_cview[1] = 0,
            |p| p.cview[1][2] = 5,
            |p| p.depth = 5,
            |p| p.has_dview = 0,
            |p| p.dview[3] = 5,
            |p| p.dview[0] = 1,
        ];
        assert_eq!(differ.map(asked), [2; 8]);
    }

    #[test]
    fn a_forgotten_program_no_longer_counts_as_bound() {
        let mut q = QueueState::default();
        lower_seg(&[set_rt(7, 0), bind(STORE_PROG, 0x1f)], &mut q).unwrap();
        q.forget_program(STORE_PROG);
        let p = lower_seg(&[draw(), simple(OP_BARRIER), draw()], &mut q)
            .unwrap()
            .plan(turnip());
        assert_eq!(p.passes.len(), 1);
    }

    #[test]
    fn too_many_records_are_refused() {
        let mut q = QueueState::default();
        let mut seg: Vec<u8> = [set_rt(7, 0), draw(), draw(), draw()].concat();
        seg.extend(rec(OP_END, &[]));
        let segs: HashMap<u64, &[u8]> = HashMap::from([(0x1000u64, seg.as_slice())]);
        let handles = [0x1000u64];
        let view = SubmissionView::new(&handles, &segs);
        assert_eq!(
            lower_into(
                view.ops(),
                &mut Mock,
                &mut q,
                Gather::all(),
                3,
                &mut Lowered::default()
            ),
            Err(LowerError::TooLong)
        );
    }

    fn vbuf1(index: u32, addr: u64, size: u32) -> Vec<u8> {
        let mut b: PBindVbuf1 = zeroed();
        b.index = index;
        b.addr = addr;
        b.size = size;
        rec(OP_BIND_VBUF1, &bytes(&b))
    }

    fn ubo(stage: i32, index: i32, addr: u64, size: u64) -> Vec<u8> {
        let mut b: PBindBuf = zeroed();
        b.stage = stage;
        b.index = index;
        b.addr = addr;
        b.size = size;
        rec(OP_BIND_UBO, &bytes(&b))
    }

    fn update_ub(dst: u64, len: u64) -> Vec<u8> {
        let mut u: PUpdateUb = zeroed();
        u.dst = dst;
        u.size = len;
        let mut p = bytes(&u);
        p.resize(16 + len as usize, 0);
        rec(OP_UPDATE_UB, &p)
    }

    fn draw_idx(ibuf: u64, itype: i32, count: i32, ind: u64) -> Vec<u8> {
        let mut d: PDrawIdx = zeroed();
        d.ibuf = ibuf;
        d.itype = itype;
        d.count = count;
        d.ind = ind;
        rec(OP_DRAW_IDX, &bytes(&d))
    }

    #[test]
    fn draws_carry_the_buffers_they_read_and_an_update_they_read_ends_the_pass() {
        let mut q = QueueState::default();
        let l = lower_seg(
            &[
                set_rt(7, 0),
                vbuf1(0, 0x1000, 0x100),
                ubo(1, 2, 0x2000, 0),
                draw(),
                update_ub(0x2000, 16), // the UBO: the replay binds a shadow, no end
                draw(),
                update_ub(0x1080, 16),
                draw(), // its vertex buffer overlaps: the replay's ub_hazard
                draw_idx(0x8000, 1, 6, 0),
            ],
            &mut q,
        )
        .unwrap();
        let PlanOp::Draw { reads, .. } = l.dense()[3] else {
            panic!("{:?}", l.dense()[3]);
        };
        assert_eq!(reads.first, 0);
        assert_eq!((reads.vbuf_known, reads.complete), (0xffff, true));
        assert_eq!(
            l.reads[..2],
            [
                BufRead {
                    slot: READ_VBUF,
                    range: ByteRange::at(0x1000, 0x100)
                },
                BufRead {
                    slot: READ_UBO + 16 + 2,
                    range: ByteRange::at(0x2000, 65536)
                },
            ]
        );
        // the draws after bind nothing new
        assert!(matches!(l.dense()[5], PlanOp::Draw { reads, .. } if reads.n == 0));
        // the indexed draw reads 6 two-byte indices
        assert!(matches!(l.dense()[8], PlanOp::Draw { reads, .. } if reads.n == 1));
        assert_eq!(
            l.reads.last(),
            Some(&BufRead {
                slot: READ_INDEX,
                range: ByteRange::at(0x8000, 12)
            })
        );
        let p = l.plan(turnip());
        assert_eq!(p.passes.len(), 2);
        assert_eq!(p.passes[0].end, EndCause::UbHazard);
        assert_eq!(p.passes[0].last_op, 7);
        assert_eq!(p.ub_in_pass, 2);
        // the queue keeps the bindings: the next submission's first draw names them again
        let l = lower_seg(&[draw_idx(0x8000, 0, 4, 0x9000)], &mut q).unwrap();
        let slots: Vec<u16> = l.reads.iter().map(|r| r.slot).collect();
        assert_eq!(
            slots,
            [READ_VBUF, READ_UBO + 18, READ_INDIRECT, READ_INDEX_GPU]
        );
    }

    #[test]
    fn after_a_malformed_walk_the_vertex_inputs_are_not_known() {
        let mut q = QueueState::default();
        q.forget_draw_state();
        let l = lower_seg(&[set_rt(7, 0), draw()], &mut q).unwrap();
        assert!(
            matches!(l.dense()[1], PlanOp::Draw { reads, .. } if reads.vbuf_known == 0 && !reads.complete)
        );
        // a bind of a stream makes it known again; the UBOs stay unknown
        let l = lower_seg(&[vbuf1(3, 0x1000, 16), draw()], &mut q).unwrap();
        assert!(
            matches!(l.dense()[1], PlanOp::Draw { reads, .. } if reads.vbuf_known == 1 << 3 && !reads.complete)
        );
    }

    #[test]
    fn a_draw_a_condition_skips_hands_its_bindings_to_the_next() {
        let mut q = QueueState::default();
        let mut l = lower_seg(
            &[
                set_rt(7, 0),
                draw(), // opens the pass
                render_cond(0),
                vbuf1(0, 0x1000, 0x100),
                draw(), // skipped by the replay
                render_cond(2),
                update_ub(0x1080, 16),
                draw(), // reads the update through the vertex buffer the skipped draw saw bound
            ],
            &mut q,
        )
        .unwrap();
        assert!(l.resolve(&[0]));
        assert_eq!(l.dense()[4], PlanOp::State);
        let p = l.plan(turnip());
        assert_eq!(p.passes[0].end, EndCause::UbHazard);
        assert_eq!(p.passes[0].last_op, 7);
    }

    #[test]
    fn binds_follow_the_replays_bounds_and_sizes() {
        let mut q = QueueState::default();
        let mut vb: PBindVbuf = zeroed();
        vb.first = 14;
        vb.n = 2;
        vb.r[0] = [0x1000, 16];
        vb.r[1] = [0x2000, 32];
        let mut bad: PBindVbuf = zeroed();
        bad.first = 15;
        bad.n = 2; // past 16 streams: the replay drops the whole record
        bad.r[0] = [0x3000, 16];
        let mut ssbo: PBindBuf = zeroed();
        ssbo.stage = 1;
        ssbo.index = 15;
        ssbo.addr = 0x4000;
        let mut small: PBindUboSmall = zeroed();
        small.stage = 7;
        small.index = 0;
        small.addr = 0x5000;
        small.size = 256;
        let mut out_of_range: PBindBuf = zeroed();
        out_of_range.stage = 8;
        out_of_range.addr = 0x6000;
        lower_seg(
            &[
                rec(OP_BIND_VBUF, &bytes(&vb)),
                rec(OP_BIND_VBUF, &bytes(&bad)),
                rec(OP_BIND_SSBO, &bytes(&ssbo)),
                rec(OP_BIND_UBO_SMALL, &bytes(&small)),
                rec(OP_BIND_UBO, &bytes(&out_of_range)),
            ],
            &mut q,
        )
        .unwrap();
        let r = &q.bufs.r;
        assert_eq!(r[14], ByteRange::at(0x1000, 16));
        assert_eq!(r[15], ByteRange::at(0x2000, 32));
        assert_eq!(
            r[usize::from(READ_SSBO) + 16 + 15],
            ByteRange::at(0x4000, u64::MAX)
        );
        assert_eq!(
            r[usize::from(READ_UBO) + 7 * 16],
            ByteRange::at(0x5000, 256)
        );
        assert_eq!(r.iter().filter(|x| !x.is_empty()).count(), 4);
    }

    #[test]
    fn a_draws_own_ranges_follow_the_replays_ub_hazard() {
        let mut d: PDraw = zeroed();
        d.prim = 4; // triangles
        d.ind = 0x9000;
        d.mdi_cnt = 0xa000;
        d.mdi_n = 8;
        d.mdi_stride = 32;
        let get = |own: [(u16, ByteRange); 5], slot: u16| {
            own.iter().find(|o| o.0 == slot).map(|o| o.1).unwrap()
        };
        // a GPU multi-draw: every record's arguments and the count
        let (own, mesh) = own_reads(Some(&d), None, true);
        assert!(!mesh);
        assert_eq!(get(own, READ_INDIRECT), ByteRange::at(0x9000, 7 * 32 + 16));
        assert_eq!(get(own, READ_COUNT), ByteRange::at(0xa000, 4));
        // read on the CPU one record at a time: its own record, no count
        let (own, _) = own_reads(Some(&d), None, false);
        assert_eq!(get(own, READ_INDIRECT), ByteRange::at(0x9000, 16));
        assert!(get(own, READ_COUNT).is_empty());
        // quads: arguments read on the CPU, for hoisting only
        d.prim = 7;
        let (own, _) = own_reads(Some(&d), None, false);
        assert!(get(own, READ_INDIRECT).is_empty());
        assert_eq!(get(own, READ_ARGS_CPU), ByteRange::at(0x9000, 16));
        // a mesh draw's record is 12 bytes
        d.prim = PRIM_MESH;
        let (own, mesh) = own_reads(Some(&d), None, false);
        assert!(mesh);
        assert_eq!(get(own, READ_INDIRECT), ByteRange::at(0x9000, 12));
        // an indexed draw: its index bytes, none for a count the replay does not draw
        let mut di: PDrawIdx = zeroed();
        di.prim = 4;
        di.ibuf = 0x8000;
        di.itype = 2;
        di.count = 3;
        let (own, _) = own_reads(None, Some(&di), false);
        assert_eq!(get(own, READ_INDEX), ByteRange::at(0x8000, 12));
        di.count = -1;
        let (own, _) = own_reads(None, Some(&di), false);
        assert!(get(own, READ_INDEX).is_empty());
        // indirect: from the index buffer on, for hoisting only
        di.ind = 0x9000;
        let (own, _) = own_reads(None, Some(&di), false);
        assert!(get(own, READ_INDEX).is_empty());
        assert_eq!(get(own, READ_INDEX_GPU), ByteRange::at(0x8000, u64::MAX));
        assert_eq!(get(own, READ_INDIRECT), ByteRange::at(0x9000, 20));
    }

    #[test]
    fn a_pixel_shaders_outputs_narrow_the_slots_a_draw_writes() {
        let mut q = QueueState::default();
        let l = lower_seg(
            &[set_rt(7, 0), draw(), bind(ONE_OUTPUT_PROG, 0x3), draw()],
            &mut q,
        )
        .unwrap();
        assert!(matches!(l.dense()[1], PlanOp::Draw { colors, .. } if colors == COLORS_UNKNOWN));
        assert!(matches!(l.dense()[3], PlanOp::Draw { colors, .. } if colors == 0b1));
    }

    fn bind_state(kind: i32, raw: &[u8]) -> Vec<u8> {
        let mut b: PBindState = zeroed();
        b.kind = kind;
        b.bytes[..raw.len()].copy_from_slice(raw);
        rec(OP_BIND_STATE, &bytes(&b))
    }

    fn viewport(x: f32, y: f32, w: f32, h: f32) -> Vec<u8> {
        let mut v: PViewports = zeroed();
        v.n = 1;
        v.v[0] = [x, y, w, h, 0.0, 1.0];
        rec(OP_VIEWPORTS, &bytes(&v))
    }

    fn quad(instances: i32) -> Vec<u8> {
        let mut d: PDraw = zeroed();
        d.prim = 7;
        d.count = 4;
        d.instances = instances;
        rec(OP_DRAW, &bytes(&d))
    }

    /// A quad that overwrites target 0 whole as far as its state shows, after `change`.
    fn l6_draw(change: Vec<u8>) -> u8 {
        l6_draw_with(change, quad(1))
    }

    fn l6_draw_with(change: Vec<u8>, draw: Vec<u8>) -> u8 {
        let mut q = QueueState::default();
        let copy = (LOGIC_OP_COPY << 8 | ALPHA_FUNC_ALWAYS << 12).to_le_bytes();
        let l = lower_seg(
            &[
                set_rt(7, 0),
                bind_state(BIND_STATE_CHMASK, &u32::MAX.to_le_bytes()),
                bind_state(BIND_STATE_COLOR, &copy),
                bind_state(BIND_STATE_MS, &[0; 10]),
                bind_state(BIND_STATE_POLY, &(POLYGON_MODE_FILL << 3).to_le_bytes()),
                bind_state(BIND_STATE_DS, &[0; 8]),
                viewport(0.0, 0.0, W as f32, H as f32),
                bind(ONE_OUTPUT_PROG, 0x3),
                change,
                draw,
            ],
            &mut q,
        )
        .unwrap();
        match l.dense()[9] {
            PlanOp::Draw { overwrites, .. } => overwrites,
            ref op => panic!("{op:?}"),
        }
    }

    #[test]
    fn a_draw_is_an_l6_candidate_only_where_its_state_reads_and_keeps_nothing() {
        let nothing = simple(OP_BLEND_COLOR);
        assert_eq!(l6_draw(nothing), 0b1);
        let blend = (1u32 | LOGIC_OP_COPY << 8).to_le_bytes();
        assert_eq!(l6_draw(bind_state(BIND_STATE_COLOR, &blend)), 0, "blend");
        assert_eq!(
            l6_draw(bind_state(BIND_STATE_DS, &[1, 0, 0, 0, 0, 0, 0, 0])),
            0,
            "depth test"
        );
        assert_eq!(
            l6_draw(bind_state(BIND_STATE_DS, &[1 << 6, 0, 0, 0, 0, 0, 0, 0])),
            0,
            "stencil test"
        );
        assert_eq!(l6_draw(viewport(0.0, 0.0, 640.0, H as f32)), 0, "viewport");
        assert_eq!(l6_draw(scissor(0, 0, 640, H as i32)), 0, "scissor");
        let mask = 0xffff_fff7u32.to_le_bytes(); // target 0 without alpha
        assert_eq!(
            l6_draw(bind_state(BIND_STATE_CHMASK, &mask)),
            0,
            "write mask"
        );
        assert_eq!(
            l6_draw(bind_state(BIND_STATE_MS, &[0, 0, 1, 0, 0, 0, 0, 0, 0, 0])),
            0,
            "alpha to coverage"
        );
        assert_eq!(
            l6_draw(bind(TF_PROG, 0x3)),
            0,
            "pixel shader facts not known"
        );
        assert_eq!(l6_draw(bind(DISCARD_PROG, 0x3)), 0, "discard");
        let xor = (6u32 << 8).to_le_bytes();
        assert_eq!(l6_draw(bind_state(BIND_STATE_COLOR, &xor)), 0, "logic op");
        let less = (LOGIC_OP_COPY << 8 | 2 << 12).to_le_bytes();
        assert_eq!(
            l6_draw(bind_state(BIND_STATE_COLOR, &less)),
            0,
            "alpha test"
        );
        let unset = (LOGIC_OP_COPY << 8).to_le_bytes();
        assert_eq!(
            l6_draw(bind_state(BIND_STATE_COLOR, &unset)),
            0b1,
            "no alpha test set"
        );
        assert_eq!(
            l6_draw(bind_state(BIND_STATE_POLY, &(1u32 << 3).to_le_bytes())),
            0,
            "lines"
        );
        let discard = rec(OP_RAST_DISCARD, &bytes(&PRastDiscard { on: 1 }));
        assert_eq!(l6_draw(discard), 0, "rasterizer discard");
        assert_eq!(l6_draw(render_cond(0)), 0, "a render condition from memory");
        // the primitive: one, from the draw itself
        let none = simple(OP_BLEND_COLOR);
        assert_eq!(l6_draw_with(none.clone(), quad(2)), 0, "two instances");
        assert_eq!(l6_draw_with(none.clone(), draw()), 0, "points");
        let mut tri: PDraw = zeroed();
        tri.prim = 4;
        tri.count = 3;
        assert_eq!(
            l6_draw_with(none.clone(), rec(OP_DRAW, &bytes(&tri))),
            0b1,
            "a triangle"
        );
        tri.count = 6;
        assert_eq!(
            l6_draw_with(none.clone(), rec(OP_DRAW, &bytes(&tri))),
            0,
            "two triangles"
        );
        tri.count = 3;
        tri.ind = 0x9000;
        assert_eq!(
            l6_draw_with(none, rec(OP_DRAW, &bytes(&tri))),
            0,
            "indirect"
        );
        // viewport 0 untouched by a record from viewport 1
        let mut v: PViewports = zeroed();
        v.first = 1;
        v.n = 1;
        assert_eq!(l6_draw(rec(OP_VIEWPORTS, &bytes(&v))), 0b1);
    }

    /// `OP_BIND_STATE` depth/stencil word: depth test, depth write, stencil test.
    fn ds_state(dt: bool, dw: bool, st: bool) -> Vec<u8> {
        let w = u64::from(dt) | u64::from(dw) << 1 | u64::from(st) << 6;
        bind_state(BIND_STATE_DS, &w.to_le_bytes())
    }

    const DEPTH: u8 = DS_DEPTH_READ | DS_DEPTH_WRITE;
    const STENCIL: u8 = DS_STENCIL_READ | DS_STENCIL_WRITE;

    #[test]
    fn l7_marks_reach_to_the_next_work_op_on_their_own_depth_target() {
        let mut q = QueueState::default();
        let ops = [
            set_rt(7, 9),                  // 0
            ds_state(true, false, false),  // 1
            draw(),                        // 2: tests depth on (7, 9)
            set_rt(8, 9),                  // 3: other colour, same depth target 9
            ds_state(true, true, false),   // 4
            draw(),                        // 5: writes depth on (8, 9)
            set_rt(7, 10),                 // 6: another depth target, its own stretch
            ds_state(false, false, true),  // 7
            draw(),                        // 8: stencil
            simple(OP_DISPATCH),           // 9
            set_rt(7, 9),                  // 10
            ds_state(true, false, false),  // 11
            draw(),                        // 12: tests depth
            clear_ds(1, 0),                // 13: clears depth on same (7, 9)
            ds_state(false, false, false), // 14
            draw(),                        // 15: neither
        ];
        let p = lower_seg(&ops, &mut q).unwrap().plan(turnip());
        assert_eq!(
            p.ds_uses_at(2),
            Some(DEPTH),
            "same depth target across different colour targets conservatively unions writes"
        );
        assert_eq!(p.ds_uses_at(5), Some(DEPTH));
        assert_eq!(p.ds_uses_at(8), Some(STENCIL), "up to the work op");
        assert_eq!(
            p.ds_uses_at(12),
            Some(DEPTH),
            "a clear on same depth writes"
        );
        assert_eq!(p.ds_uses_at(13), Some(DEPTH));
        assert_eq!(p.ds_uses_at(15), Some(0));
        assert_eq!(p.ds_uses_at(3), None, "no draw or clear there");
        assert_eq!(p.ds_uses_at(16), None);
    }

    #[test]
    fn l7_same_ds_key_unions_writes_across_colors() {
        let mut q = QueueState::default();
        let ops = [
            set_rt(7, 9),                 // 0
            ds_state(true, false, false), // 1
            draw(),                       // 2: tests depth on (7, 9)
            set_rt(8, 9),                 // 3
            ds_state(true, true, false),  // 4
            clear_ds(1, 0),               // 5: clear on same depth 9
            set_rt(7, 9),                 // 6
            draw(),                       // 7: writes depth on (7, 9)
        ];
        let p = lower_seg(&ops, &mut q).unwrap().plan(turnip());
        assert_eq!(p.ds_uses_at(2), Some(DEPTH));

        // Clear on same depth target with different colour target conservatively unions writes.
        let mut q2 = QueueState::default();
        let ops2 = [
            set_rt(7, 9),                 // 0
            ds_state(true, false, false), // 1
            draw(),                       // 2: tests depth on (7, 9)
            set_rt(8, 9),                 // 3
            clear_ds(1, 0),               // 4: clear on same depth 9
        ];
        let p2 = lower_seg(&ops2, &mut q2).unwrap().plan(turnip());
        assert_eq!(p2.ds_uses_at(2), Some(DEPTH));

        // Under RT_SERIAL_KEEP, a later draw with serial == 0 does not poison an unrelated depth.
        struct ZeroSerialMock;
        impl Facts for ZeroSerialMock {
            fn serial_keep(&self) -> bool {
                true
            }
            fn targets(&mut self, rt: &PSetRt) -> RtSet {
                let mut r = Mock.targets(rt);
                if rt.depth == 0x555 {
                    if let Some(d) = r.depth.as_mut() {
                        d.serial = 0;
                    }
                }
                r
            }
            fn bind(&mut self, prog: u64, stages: u32) -> (u32, Option<ProgramFacts>) {
                Mock.bind(prog, stages)
            }
        }
        let ops3 = [
            set_rt(7, 9),                 // 0
            ds_state(true, false, false), // 1
            draw(),                       // 2
            set_rt(8, 0x555),             // 3: depth serial == 0 (distinct ds_key)
            ds_state(true, true, false),  // 4
            draw(),                       // 5
        ];
        let mut seg: Vec<u8> = ops3.concat();
        seg.extend(rec(OP_END, &[]));
        let segs: HashMap<u64, &[u8]> = HashMap::from([(0x1000u64, seg.as_slice())]);
        let view = SubmissionView::new(&[0x1000u64], &segs);
        let mut q3 = QueueState::default();
        let p3 = lower(view.ops(), &mut ZeroSerialMock, &mut q3)
            .unwrap()
            .plan(turnip());
        assert_eq!(p3.ds_uses_at(2), Some(DS_DEPTH_READ));
        assert_eq!(p3.ds_uses_at(5), Some(DEPTH));
    }

    #[test]
    fn l7_takes_unknown_state_and_mesh_draws_as_doing_everything() {
        let mut q = QueueState::default();
        let mut mesh: PDraw = zeroed();
        mesh.prim = PRIM_MESH;
        let ops = [
            set_rt(7, 9),                  // 0
            draw(),                        // 1: no depth state bound yet
            simple(OP_DISPATCH),           // 2
            ds_state(false, false, false), // 3
            rec(OP_DRAW, &bytes(&mesh)),   // 4: the replay may draw its prepass depth first
            simple(OP_DISPATCH),           // 5
            draw(),                        // 6
        ];
        let p = lower_seg(&ops, &mut q).unwrap().plan(turnip());
        assert_eq!(p.ds_uses_at(1), Some(DS_ALL));
        assert_eq!(p.ds_uses_at(4), Some(DS_ALL));
        assert_eq!(p.ds_uses_at(6), Some(0));
    }

    #[test]
    fn l7_a_draw_on_other_targets_does_not_end_the_stretch() {
        // the replay may drop the draw on 10 before it compares targets (culled, refused), and
        // then keeps its pass on 9 open up to the depth write
        let mut q = QueueState::default();
        let ops = [
            set_rt(7, 9),                 // 0
            ds_state(true, false, false), // 1
            draw(),                       // 2
            set_rt(7, 10),                // 3
            draw(),                       // 4
            set_rt(7, 9),                 // 5
            ds_state(true, true, false),  // 6
            draw(),                       // 7: writes depth 9
        ];
        let p = lower_seg(&ops, &mut q).unwrap().plan(turnip());
        assert_eq!(p.ds_uses_at(2), Some(DEPTH));
        assert_eq!(p.ds_uses_at(4), Some(DS_DEPTH_READ), "depth 10 only tested");
    }

    #[test]
    fn l7_a_draw_before_the_queues_targets_are_known_does_everything() {
        let mut q = QueueState::default();
        let ops = [
            ds_state(true, false, false), // 0
            draw(),                       // 1: targets the replay kept from before
            set_rt(7, 9),                 // 2
            draw(),                       // 3
            set_rt(7, 10),                // 4
            ds_state(true, true, false),  // 5
            draw(),                       // 6
        ];
        let p = lower_seg(&ops, &mut q).unwrap().plan(turnip());
        assert_eq!(p.ds_uses_at(1), Some(DS_ALL));
        assert_eq!(p.ds_uses_at(3), Some(DS_DEPTH_READ));
        assert_eq!(p.ds_uses_at(6), Some(DEPTH));
    }

    #[test]
    fn l7_groups_value_copied_depth_handles_by_serial() {
        struct SerialMock(bool);
        impl Facts for SerialMock {
            fn serial_keep(&self) -> bool {
                self.0
            }
            fn targets(&mut self, rt: &PSetRt) -> RtSet {
                let serial = if rt.depth == 0x100 || rt.depth == 0x200 {
                    99
                } else {
                    rt.depth
                };
                let mut r = RtSet {
                    n_colors: rt.n.clamp(0, 8) as u8,
                    width: W,
                    height: H,
                    layers: 1,
                    ..Default::default()
                };
                if rt.color[0] != 0 {
                    r.colors[0] = Some(AttId {
                        serial: rt.color[0],
                        view: 1,
                        width: W,
                        height: H,
                        layers: 1,
                        channels: 0xf,
                    });
                }
                if rt.depth != 0 {
                    r.depth = Some(AttId {
                        serial,
                        view: att_identity(rt.depth, serial, rt.has_dview != 0, &rt.dview, self.0),
                        width: W,
                        height: H,
                        layers: 1,
                        channels: 0,
                    });
                    r.depth_aspect = true;
                }
                r
            }
            fn bind(&mut self, prog: u64, stages: u32) -> (u32, Option<ProgramFacts>) {
                Mock.bind(prog, stages)
            }
        }

        let ops = [
            set_rt(7, 0x100),             // 0: depth ptr 0x100, serial 99
            ds_state(true, false, false), // 1
            draw(),                       // 2: reads depth
            set_rt(7, 0x200),             // 3: depth ptr 0x200, same serial 99
            ds_state(true, true, false),  // 4
            draw(),                       // 5: writes depth
        ];
        let mut seg: Vec<u8> = ops.concat();
        seg.extend(rec(OP_END, &[]));
        let segs: HashMap<u64, &[u8]> = HashMap::from([(0x1000u64, seg.as_slice())]);
        let handles = [0x1000u64];
        let view = SubmissionView::new(&handles, &segs);

        let mut q_off = QueueState::default();
        let p_off = lower(view.ops(), &mut SerialMock(false), &mut q_off)
            .unwrap()
            .plan(turnip());
        assert_eq!(p_off.ds_uses_at(2), Some(DS_DEPTH_READ));

        let mut q_on = QueueState::default();
        let p_on = lower(view.ops(), &mut SerialMock(true), &mut q_on)
            .unwrap()
            .plan(turnip());
        assert_eq!(p_on.ds_uses_at(2), Some(DEPTH));
    }

    #[test]
    fn b3_on_targets_looks_only_at_the_draws_on_the_pass_begins_targets() {
        let mut q = QueueState::default();
        let ops = [
            set_rt(7, 9), // 0
            draw(),       // 1: no program: quiet
            set_rt(8, 9), // 2: other targets
            bind(0x1234, 1),
            draw(), // 4: loud draw on target (8, 9)
            bind(0, 1),
            set_rt(7, 9), // 6
            draw(),       // 7
            set_rt(8, 9), // 8
            draw(),       // 9: quiet again on (8, 9)
        ];
        let lowered = lower_seg(&ops, &mut q).unwrap();
        let p = lowered.plan(turnip());
        let m = lowered.marks();
        assert_eq!(m.quiet_marks, p.quiet_marks, "MARKS_ONLY parity");
        assert!(!p.quiet_at(1), "a loud draw up to the next work op");
        assert!(p.quiet_on_targets(1), "the loud draw is on other targets");
        assert!(m.quiet_on_targets(1));
        assert!(!p.quiet_on_targets(2), "no draw there");
        assert!(!p.quiet_on_targets(4));
        assert!(p.quiet_on_targets(7) && p.quiet_on_targets(9));
        // before the queue's targets are known: loud
        let mut fresh = QueueState::default();
        let p = lower_seg(&[draw()], &mut fresh).unwrap().plan(turnip());
        assert!(!p.quiet_on_targets(0));
    }

    #[test]
    fn b3_tracks_loud_targets_beyond_the_inline_set() {
        let mut ops = Vec::new();
        for color in 1..=32 {
            ops.extend([set_rt(color, 9), draw()]);
        }
        ops.push(bind(0x1234, 1));
        for color in (2..=32).step_by(2) {
            ops.extend([set_rt(color, 9), draw()]);
        }
        let lowered = lower_seg(&ops, &mut QueueState::default()).unwrap();
        let plan = lowered.marks();
        for color in 1..=32 {
            assert_eq!(plan.quiet_on_targets(color * 2 - 1), color % 2 == 1);
        }
    }

    #[test]
    fn b3_on_targets_respects_rt_serial_keep_and_views() {
        struct SerialRtMock {
            serial_keep: bool,
            serial_b: u64,
        }
        impl Facts for SerialRtMock {
            fn serial_keep(&self) -> bool {
                self.serial_keep
            }
            fn targets(&mut self, rt: &PSetRt) -> RtSet {
                let mut r = RtSet {
                    n_colors: rt.n.clamp(0, 8) as u8,
                    width: W,
                    height: H,
                    layers: 1,
                    ..Default::default()
                };
                if rt.color[0] != 0 {
                    let serial = if rt.color[0] == 0x200 {
                        self.serial_b
                    } else if rt.color[0] == 0x100 {
                        42
                    } else {
                        rt.color[0]
                    };
                    r.colors[0] = Some(AttId {
                        serial,
                        view: 1,
                        width: W,
                        height: H,
                        layers: 1,
                        channels: 0xf,
                    });
                }
                if rt.depth != 0 {
                    let serial = if rt.depth == 0x200 {
                        self.serial_b
                    } else if rt.depth == 0x100 {
                        42
                    } else {
                        rt.depth
                    };
                    r.depth = Some(AttId {
                        serial,
                        view: 2,
                        width: W,
                        height: H,
                        layers: 1,
                        channels: 0,
                    });
                    r.depth_aspect = true;
                }
                r
            }
            fn bind(&mut self, prog: u64, stages: u32) -> (u32, Option<ProgramFacts>) {
                Mock.bind(prog, stages)
            }
        }
        let set_rt_view = |c: u64, d: u64, level: u16| {
            let mut p: PSetRt = zeroed();
            p.n = 1;
            p.color[0] = c;
            p.depth = d;
            p.has_dview = 1;
            p.dview[0] = 1; // set_levels
            p.dview[1] = level;
            rec(OP_SET_RT, &bytes(&p))
        };
        let lower_with = |ops: &[Vec<u8>], serial_keep: bool, serial_b: u64| {
            let mut seg: Vec<u8> = ops.concat();
            seg.extend(rec(OP_END, &[]));
            let segs: HashMap<u64, &[u8]> = HashMap::from([(0x1000u64, seg.as_slice())]);
            let handles = [0x1000u64];
            let view = SubmissionView::new(&handles, &segs);
            let mut q = QueueState::default();
            lower(
                view.ops(),
                &mut SerialRtMock {
                    serial_keep,
                    serial_b,
                },
                &mut q,
            )
            .unwrap()
            .plan(turnip())
        };

        // Reused pointer 0x100 (serial 42) vs 0x200 (serial 43):
        // With serial_keep=true they are distinct targets (quiet preserved);
        // same pointer 0x100 vs same serial 42 with serial_keep=false matches by pointer.
        let ops_ptr_vs_serial = [
            set_rt(0x100, 9), // 0: color ptr 0x100, serial 42
            draw(),           // 1: quiet
            set_rt(0x200, 9), // 2: color ptr 0x200, serial serial_b
            bind(0x1234, 1),  // 3
            draw(),           // 4: loud
        ];
        // Same serial (42 == 42), different pointers:
        // serial_keep=true merges (loud invalidated); serial_keep=false separates (quiet).
        let p_same_ser_on = lower_with(&ops_ptr_vs_serial, true, 42);
        assert!(!p_same_ser_on.quiet_on_targets(1));
        let p_same_ser_off = lower_with(&ops_ptr_vs_serial, false, 42);
        assert!(p_same_ser_off.quiet_on_targets(1));
        // Different serial (42 != 43), different pointers: distinct in both modes.
        let p_diff_ser_on = lower_with(&ops_ptr_vs_serial, true, 43);
        assert!(p_diff_ser_on.quiet_on_targets(1));

        // Same pointer (0x100), different serial (42 vs 43) via depth slot:
        // serial_keep=true separates (quiet preserved); serial_keep=false merges (loud).
        let mut rt_mismatch: PSetRt = zeroed();
        rt_mismatch.n = 1;
        rt_mismatch.color[0] = 7;
        rt_mismatch.depth = 0x100;
        let rt_same_ptr = rt_mismatch;
        let mut mock_on = SerialRtMock {
            serial_keep: true,
            serial_b: 43,
        };
        let mut rt_a = mock_on.targets(&rt_mismatch);
        let mut rt_b = mock_on.targets(&rt_same_ptr);
        rt_a.depth.as_mut().unwrap().serial = 42;
        rt_b.depth.as_mut().unwrap().serial = 43;
        assert_ne!(
            rt_key(&rt_mismatch, &rt_a, true),
            rt_key(&rt_same_ptr, &rt_b, true),
            "RT_SERIAL_KEEP must distinguish reused pointers with different serials"
        );
        assert_eq!(
            rt_key(&rt_mismatch, &rt_a, false),
            rt_key(&rt_same_ptr, &rt_b, false),
            "without RT_SERIAL_KEEP, same pointer must match despite serial mismatch"
        );

        // With RT_SERIAL_KEEP, serial == 0 on any non-null attachment yields rt_key == None
        // (conservative loud) because pn_rg_tex_same falls back to pointer equality.
        let mut rt_zero = rt_a;
        rt_zero.depth.as_mut().unwrap().serial = 0;
        assert_eq!(rt_key(&rt_mismatch, &rt_zero, true), None);
        assert!(rt_key(&rt_mismatch, &rt_zero, false).is_some());

        let mut rt_color_zero = rt_a;
        rt_color_zero.colors[0].as_mut().unwrap().serial = 0;
        assert_eq!(rt_key(&rt_mismatch, &rt_color_zero, true), None);
        assert!(rt_key(&rt_mismatch, &rt_color_zero, false).is_some());

        // Same texture and serial, different depth view level -> distinct targets (quiet).
        let ops_diff_view = [
            set_rt_view(7, 0x100, 0), // 0
            draw(),                   // 1: quiet
            set_rt_view(7, 0x100, 1), // 2: different view level
            bind(0x1234, 1),          // 3
            draw(),                   // 4: loud
        ];
        assert!(lower_with(&ops_diff_view, true, 42).quiet_on_targets(1));
        assert!(lower_with(&ops_diff_view, false, 42).quiet_on_targets(1));

        // Same texture, serial, and view level -> same target (loud invalidated).
        let ops_same_view = [
            set_rt_view(7, 0x100, 1), // 0
            draw(),                   // 1: quiet
            set_rt_view(7, 0x100, 1), // 2: same view level
            bind(0x1234, 1),          // 3
            draw(),                   // 4: loud
        ];
        assert!(!lower_with(&ops_same_view, true, 42).quiet_on_targets(1));
    }

    #[test]
    fn b3_on_targets_serial_zero_and_cross_submission_are_conservative() {
        struct DynSerialMock {
            serial_keep: bool,
            ptr_p_serial: u64,
        }
        impl Facts for DynSerialMock {
            fn serial_keep(&self) -> bool {
                self.serial_keep
            }
            fn targets(&mut self, rt: &PSetRt) -> RtSet {
                let mut r = RtSet {
                    n_colors: rt.n.clamp(0, 8) as u8,
                    width: W,
                    height: H,
                    layers: 1,
                    ..Default::default()
                };
                for i in 0..usize::from(r.n_colors) {
                    if rt.color[i] != 0 {
                        let serial = if rt.color[i] == 0x100 {
                            self.ptr_p_serial
                        } else {
                            rt.color[i]
                        };
                        if serial != 0 {
                            r.colors[i] = Some(AttId {
                                serial,
                                view: 1,
                                width: W,
                                height: H,
                                layers: 1,
                                channels: 0xf,
                            });
                        }
                    }
                }
                if rt.depth != 0 {
                    r.depth = Some(AttId {
                        serial: rt.depth,
                        view: 2,
                        width: W,
                        height: H,
                        layers: 1,
                        channels: 0,
                    });
                    r.depth_aspect = true;
                }
                r
            }
            fn bind(&mut self, prog: u64, stages: u32) -> (u32, Option<ProgramFacts>) {
                Mock.bind(prog, stages)
            }
        }
        let lower_one_sub = |ops: &[Vec<u8>], mock: &mut DynSerialMock, q: &mut QueueState| {
            let mut seg: Vec<u8> = ops.concat();
            seg.extend(rec(OP_END, &[]));
            let segs: HashMap<u64, &[u8]> = HashMap::from([(0x1000u64, seg.as_slice())]);
            let handles = [0x1000u64];
            let view = SubmissionView::new(&handles, &segs);
            lower(view.ops(), mock, q).unwrap().plan(turnip())
        };

        // Order A: (P, 0) quiet followed by (P, S) loud -> draw 1 must NOT be quiet.
        let mut q = QueueState::default();
        let mut m0 = DynSerialMock {
            serial_keep: true,
            ptr_p_serial: 0,
        };
        let mut seg: Vec<u8> = Vec::new();
        let s1 = set_rt(0x100, 9);
        let s2 = set_rt(0x100, 9);
        // Walk with serial=0 on first OP_SET_RT and serial=42 on second by flipping in targets.
        struct FlipMock {
            flip: bool,
            calls: usize,
        }
        impl Facts for FlipMock {
            fn serial_keep(&self) -> bool {
                true
            }
            fn targets(&mut self, rt: &PSetRt) -> RtSet {
                self.calls += 1;
                let ser = if (self.calls == 1) ^ self.flip { 0 } else { 42 };
                let mut d = DynSerialMock {
                    serial_keep: true,
                    ptr_p_serial: ser,
                };
                d.targets(rt)
            }
            fn bind(&mut self, prog: u64, stages: u32) -> (u32, Option<ProgramFacts>) {
                Mock.bind(prog, stages)
            }
        }
        seg.extend(&s1); // 0
        seg.extend(draw()); // 1: quiet
        seg.extend(&s2); // 2
        seg.extend(bind(0x1234, 1)); // 3
        seg.extend(draw()); // 4: loud
        seg.extend(rec(OP_END, &[]));
        let segs: HashMap<u64, &[u8]> = HashMap::from([(0x1000u64, seg.as_slice())]);
        let handles = [0x1000u64];

        // (P, 0) quiet -> (P, 42) loud
        let p_a = lower(
            SubmissionView::new(&handles, &segs).ops(),
            &mut FlipMock {
                flip: false,
                calls: 0,
            },
            &mut QueueState::default(),
        )
        .unwrap()
        .plan(turnip());
        assert!(
            !p_a.quiet_on_targets(1),
            "(P, 0) quiet before (P, S) loud must stay loud"
        );
        assert!(!p_a.quiet_on_targets(4));

        // Order B: (P, 42) quiet -> (P, 0) loud -> draw 1 MUST also be poisoned loud!
        let p_b = lower(
            SubmissionView::new(&handles, &segs).ops(),
            &mut FlipMock {
                flip: true,
                calls: 0,
            },
            &mut QueueState::default(),
        )
        .unwrap()
        .plan(turnip());
        assert!(
            !p_b.quiet_on_targets(1),
            "(P, S) quiet before (P, 0) loud must be tainted loud"
        );
        assert!(!p_b.quiet_on_targets(4));

        // Cross-submission: sub 1 binds (P, 42); P->serial changes to 99; sub 2 draws before
        // OP_SET_RT -> stale q.rt_key must have been cleared at start of lower_into().
        let _ = lower_one_sub(
            &[set_rt(0x100, 9), draw()],
            &mut {
                DynSerialMock {
                    serial_keep: true,
                    ptr_p_serial: 42,
                }
            },
            &mut q,
        );
        assert!(q.rt_key.is_some());
        m0.ptr_p_serial = 99;
        let sub2 = lower_one_sub(
            &[draw(), set_rt(0x100, 9), bind(0x1234, 1), draw()],
            &mut m0,
            &mut q,
        );
        assert!(
            !sub2.quiet_on_targets(0),
            "draw before first OP_SET_RT of submission must not reuse stale q.rt_key"
        );
        assert!(!sub2.quiet_on_targets(3));
    }

    #[test]
    fn b3_on_targets_shapes_resets_and_plan_flushed() {
        let rt_rec =
            |n: i32, colors: &[u64], depth: u64, has_cview: [u8; 8], cview_lvl: [u16; 8]| {
                let mut p: PSetRt = zeroed();
                p.n = n;
                for (i, &c) in colors.iter().enumerate().take(8) {
                    p.color[i] = c;
                }
                p.depth = depth;
                p.has_cview = has_cview;
                for i in 0..8 {
                    if has_cview[i] != 0 {
                        p.cview[i][0] = 1; // set_levels
                        p.cview[i][1] = cview_lvl[i];
                    }
                }
                let rt = Mock.targets(&p);
                (p, rt)
            };
        let z = [0u8; 8];
        let zl = [0u16; 8];

        // Depth-only (n=0), color-only (depth=0), MRT (n=2) and slot reordering.
        let (p_d1, r_d1) = rt_rec(0, &[], 9, z, zl);
        let (p_d2, r_d2) = rt_rec(0, &[], 10, z, zl);
        let (p_c1, r_c1) = rt_rec(1, &[7], 0, z, zl);
        let (p_ab, r_ab) = rt_rec(2, &[7, 8], 9, z, zl);
        let (p_ba, r_ba) = rt_rec(2, &[8, 7], 9, z, zl);
        assert_ne!(rt_key(&p_d1, &r_d1, true), rt_key(&p_d2, &r_d2, true));
        assert_ne!(rt_key(&p_d1, &r_d1, true), rt_key(&p_c1, &r_c1, true));
        assert_ne!(rt_key(&p_ab, &r_ab, true), rt_key(&p_ba, &r_ba, true));
        assert_ne!(rt_key(&p_ab, &r_ab, true), rt_key(&p_c1, &r_c1, true));

        // Null color slot ignores has_cview and cview bytes (matching `same_pass.rs`).
        let (p_nv1, r_nv1) = rt_rec(1, &[0], 9, [1, 0, 0, 0, 0, 0, 0, 0], [0; 8]);
        let (p_nv2, r_nv2) = rt_rec(
            1,
            &[0],
            9,
            [1, 0, 0, 0, 0, 0, 0, 0],
            [5, 0, 0, 0, 0, 0, 0, 0],
        );
        let (p_nv0, r_nv0) = rt_rec(1, &[0], 9, z, zl);
        assert_eq!(rt_key(&p_nv1, &r_nv1, true), rt_key(&p_nv2, &r_nv2, true));
        assert_eq!(rt_key(&p_nv1, &r_nv1, true), rt_key(&p_nv0, &r_nv0, true));

        // PlanOp::Work and PlanOp::TfEnd reset seen (and unknown_val) in per_key;
        // plan_flushed() preserves quiet_marks.
        struct QuietTfMock;
        impl Facts for QuietTfMock {
            fn targets(&mut self, rt: &PSetRt) -> RtSet {
                Mock.targets(rt)
            }
            fn bind(&mut self, prog: u64, stages: u32) -> (u32, Option<ProgramFacts>) {
                let (m, mut f) = Mock.bind(prog, stages);
                if prog == TF_PROG {
                    if let Some(ref mut pf) = f {
                        pf.pre_frag_quiet = true;
                    }
                }
                (m, f)
            }
        }
        let ops = [
            set_rt(7, 9),        // 0
            draw(),              // 1: quiet (Work at 4 resets seen)
            set_rt(7, 9),        // 2
            bind(0x1234, 1),     // 3
            simple(OP_DISPATCH), // 4: PlanOp::Work
            draw(),              // 5: loud on (7, 9) after Work
            set_rt(7, 9),        // 6
            bind(0, 1),          // 7
            draw(),              // 8: quiet (TfEnd at 12 resets seen)
            tf(0),               // 9: Begin TF
            bind(TF_PROG, 1),    // 10: quiet TF-capturing program
            draw(),              // 11: quiet TF capture on (7, 9)
            tf(1),               // 12: PlanOp::TfEnd
            set_rt(7, 9),        // 13
            bind(0x1234, 1),     // 14
            draw(),              // 15: loud on (7, 9) after TfEnd
        ];
        let mut seg: Vec<u8> = ops.concat();
        seg.extend(rec(OP_END, &[]));
        let segs: HashMap<u64, &[u8]> = HashMap::from([(0x1000u64, seg.as_slice())]);
        let handles = [0x1000u64];
        let mut q = QueueState::default();
        let mut lowered = lower(
            SubmissionView::new(&handles, &segs).ops(),
            &mut QuietTfMock,
            &mut q,
        )
        .unwrap();
        let p = lowered.plan(turnip());
        let pf = lowered.plan_flushed(turnip(), &[]);
        assert_eq!(pf.quiet_marks, p.quiet_marks, "plan_flushed parity");
        assert!(p.quiet_on_targets(1), "Work at op 4 resets seen");
        assert!(!p.quiet_on_targets(5));
        assert!(p.quiet_on_targets(8), "TfEnd at op 12 resets seen");
        assert!(p.quiet_on_targets(11), "TfEnd at op 12 resets seen");
        assert!(!p.quiet_on_targets(15));
        assert!(p.quiet_at(11));
        // DM_VK_TF_PASS: the pass of op 11 may go on up to op 15, which is loud
        lowered.tf_pass = true;
        let p = lowered.plan(turnip());
        assert!(p.quiet_on_targets(1), "work still ends every pass");
        assert!(!p.quiet_on_targets(8) && !p.quiet_on_targets(11));
        assert!(!p.quiet_at(11));
        assert_eq!(p.ds_marks, pf.ds_marks, "captures touch no attachment");
    }

    #[test]
    fn l6_marks_emit_in_marks_and_plan_filter_dups_and_track_state() {
        struct L6Mock;
        impl Facts for L6Mock {
            fn targets(&mut self, rt: &PSetRt) -> RtSet {
                let mut r = RtSet {
                    n_colors: rt.n.clamp(0, 8) as u8,
                    width: W,
                    height: H,
                    layers: 1,
                    ..Default::default()
                };
                for i in 0..usize::from(r.n_colors) {
                    if rt.color[i] != 0 {
                        r.colors[i] = Some(AttId {
                            serial: rt.color[i],
                            view: 1,
                            width: W,
                            height: H,
                            layers: 1,
                            channels: 0xf,
                        });
                    }
                }
                r
            }
            fn bind(&mut self, prog: u64, stages: u32) -> (u32, Option<ProgramFacts>) {
                let (known, full_outputs, tf_capture) = match prog {
                    0x100 => (true, 0b01, true),
                    0x200 => (true, 0b11, true),
                    0x300 => (false, 0b01, true),
                    0x400 => (true, 0b01, false),
                    _ => (true, 0b01, true),
                };
                (
                    stages,
                    Some(ProgramFacts {
                        key: prog,
                        known,
                        tf_capture,
                        fs: Some(FsFacts {
                            outputs: full_outputs,
                            full_outputs,
                            ..FsFacts::default()
                        }),
                        ..ProgramFacts::default()
                    }),
                )
            }
        }
        fn state_word(kind: i32, word: u32) -> Vec<u8> {
            let mut b: PBindState = zeroed();
            b.kind = kind;
            b.bytes[..4].copy_from_slice(&word.to_le_bytes());
            rec(OP_BIND_STATE, &bytes(&b))
        }
        fn ms_zero() -> Vec<u8> {
            let mut b: PBindState = zeroed();
            b.kind = BIND_STATE_MS;
            rec(OP_BIND_STATE, &bytes(&b))
        }
        fn vp_full() -> Vec<u8> {
            let mut v: PViewports = zeroed();
            v.first = 0;
            v.n = 1;
            v.v[0] = [0.0, 0.0, W as f32, H as f32, 0.0, 1.0];
            rec(OP_VIEWPORTS, &bytes(&v))
        }
        fn draw_tri(prim: i32, count: i32) -> Vec<u8> {
            let mut d: PDraw = zeroed();
            d.prim = prim;
            d.count = count;
            d.instances = 1;
            rec(OP_DRAW, &bytes(&d))
        }
        fn set_rt2(c0: u64, c1: u64) -> Vec<u8> {
            let mut p: PSetRt = zeroed();
            p.n = 2;
            p.color[0] = c0;
            p.color[1] = c1;
            rec(OP_SET_RT, &bytes(&p))
        }
        let setup = [
            state_word(BIND_STATE_COLOR, LOGIC_OP_COPY << 8),
            state_word(BIND_STATE_CHMASK, 0xff),
            ms_zero(),
            state_word(BIND_STATE_POLY, POLYGON_MODE_FILL << 3),
            state_word(BIND_STATE_DS, 0),
            vp_full(),
        ];
        let lower_l6 = |ops: &[Vec<u8>], q: &mut QueueState| {
            let mut seg = ops.concat();
            seg.extend(rec(OP_END, &[]));
            let segs = HashMap::from([(0x1000u64, seg.as_slice())]);
            let handles = [0x1000u64];
            lower(SubmissionView::new(&handles, &segs).ops(), &mut L6Mock, q).unwrap()
        };

        // Valid candidate emitted in both marks() and plan(); distinct draw_sig on count/prim change.
        let mut ops = setup.to_vec();
        ops.push(set_rt2(10, 20)); // 6
        ops.push(bind(0x100, 1 << STAGE_FRAGMENT)); // 7
        ops.push(draw_tri(4, 3)); // 8: triangle
        ops.push(draw_tri(5, 4)); // 9: strip (distinct draw_sig)
        ops.push(bind(0x300, 1 << STAGE_FRAGMENT)); // 10: unknown FS -> skipped
        ops.push(draw_tri(4, 3)); // 11
        let mut q = QueueState::default();
        let l = lower_l6(&ops, &mut q);
        let m = l.marks();
        let p = l.plan(turnip());
        assert_eq!(m.l6_marks, p.l6_marks, "marks() and plan() parity");
        assert_eq!(p.l6_marks.len(), 2);
        assert_eq!(p.l6_marks[0].op, 8);
        assert_eq!(p.l6_marks[0].mask, 0b01);
        assert_eq!(p.l6_marks[0].expected, u64::from(W) * u64::from(H));
        assert_eq!(p.l6_marks[1].op, 9);
        assert_ne!(p.l6_marks[0].draw_sig, p.l6_marks[1].draw_sig);
        assert_eq!(p.l6_at(11), None, "unknown FS skipped");

        // Duplicate colour slots: partial mask clears both, full mask keeps both.
        let mut ops_dup = setup.to_vec();
        ops_dup.push(set_rt2(77, 77)); // 6
        ops_dup.push(bind(0x100, 1 << STAGE_FRAGMENT)); // 7: only slot 0 -> cleared
        ops_dup.push(draw_tri(4, 3)); // 8
        ops_dup.push(bind(0x200, 1 << STAGE_FRAGMENT)); // 9: both slots -> kept
        ops_dup.push(draw_tri(4, 3)); // 10
        let mut q2 = QueueState::default();
        let p2 = lower_l6(&ops_dup, &mut q2).plan(turnip());
        assert_eq!(p2.l6_at(8), None, "partial duplicate slot mask cleared");
        assert_eq!(p2.l6_at(10).map(|x| x.mask), Some(0b11));

        // rt_key == None (no OP_SET_RT) or stale queue skipped.
        let mut ops_stale = setup.to_vec();
        ops_stale.push(set_rt2(10, 20));
        ops_stale.push(bind(0x100, 1 << STAGE_FRAGMENT));
        ops_stale.push(draw_tri(4, 3));
        let mut q3 = QueueState {
            stale: true,
            ..QueueState::default()
        };
        let p3 = lower_l6(&ops_stale, &mut q3).marks();
        // OP_SET_RT clears stale; test draw while stale before OP_SET_RT.
        assert_eq!(p3.l6_marks.len(), 1);
        let mut q4 = QueueState {
            stale: true,
            targets: Some(RtSet {
                n_colors: 1,
                width: W,
                height: H,
                layers: 1,
                colors: [
                    Some(AttId {
                        serial: 10,
                        view: 1,
                        width: W,
                        height: H,
                        layers: 1,
                        channels: 0xf,
                    }),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                ],
                ..Default::default()
            }),
            ..QueueState::default()
        };
        let mut ops_nort = setup.to_vec();
        ops_nort.push(bind(0x100, 1 << STAGE_FRAGMENT));
        ops_nort.push(draw_tri(4, 3));
        let p4 = lower_l6(&ops_nort, &mut q4).marks();
        // Rasterizer discard makes fragment image reads harmless for L8 (unless discard_unsure).
        let mut q = QueueState::default();
        let discard_on = rec(OP_RAST_DISCARD, &bytes(&PRastDiscard { on: 1 }));
        q.bind_program(
            0x3,
            Some(ProgramFacts {
                key: 0x42,
                known: true,
                img_read_free: false,
                fs: Some(FsFacts::default()),
                ..Default::default()
            }),
        );
        assert!(!q.draw_img_safe(false));
        let _ = lower_seg(&[discard_on], &mut q).unwrap();
        assert!(!q.draw_img_safe(false), "VS still reads images");
        let mut q2 = QueueState::default();
        q2.bind_program(
            1 << STAGE_FRAGMENT,
            Some(ProgramFacts {
                key: 0x43,
                known: true,
                img_read_free: false,
                fs: Some(FsFacts::default()),
                ..Default::default()
            }),
        );
        assert!(!q2.draw_img_safe(false));
        q2.rast_discard = true;
        assert!(q2.draw_img_safe(false));
        q2.discard_unsure = true;
        assert!(!q2.draw_img_safe(false));

        assert!(p4.l6_marks.is_empty(), "stale / rt_key==None skipped");

        // Binding a VS+FS program (no GS/TCS/TES, tf_capture=true) on all graphics stages
        // (0x1f) keeps L6 candidate eligibility; binding a program with GS/TCS/TES
        // (tf_capture=false) on 0x1f or any of stages 2..=4 disqualifies it.
        let mut ops_all = setup.to_vec();
        ops_all.push(set_rt2(10, 20)); // 6
        ops_all.push(bind(0x100, 0x1f)); // 7: VS+FS on all graphics stages -> kept
        ops_all.push(draw_tri(4, 3)); // 8
        ops_all.push(bind(0x400, 0x1f)); // 9: GS/TCS/TES on all graphics stages -> rejected
        ops_all.push(draw_tri(4, 3)); // 10
        let mut qall = QueueState::default();
        let pall = lower_l6(&ops_all, &mut qall).marks();
        assert_eq!(pall.l6_marks.len(), 1);
        assert_eq!(pall.l6_marks[0].op, 8);

        for stage in [2u32, 3, 4] {
            let mut ops_st = setup.to_vec();
            ops_st.push(set_rt2(10, 20)); // 6
            ops_st.push(bind(0x400, (1 << STAGE_FRAGMENT) | (1 << stage))); // 7
            ops_st.push(draw_tri(4, 3)); // 8
            let mut qs = QueueState::default();
            let ps = lower_l6(&ops_st, &mut qs).marks();
            assert!(
                ps.l6_marks.is_empty(),
                "stage {stage} with tf_capture=false must disqualify L6 candidate"
            );
        }

        // Unsure scissor (e.g. after malformed walk or unseen queue) rejects L6 until OP_SCISSOR.
        let mut ops_sc = setup.to_vec();
        ops_sc.push(set_rt2(10, 20)); // 6
        ops_sc.push(bind(0x100, 1 << STAGE_FRAGMENT)); // 7
        ops_sc.push(draw_tri(4, 3)); // 8: scissor_unsure -> skipped
        ops_sc.push(scissor(0, 0, W as i32, H as i32)); // 9: clears scissor_unsure
        ops_sc.push(draw_tri(4, 3)); // 10: now eligible
        let mut qsc = QueueState {
            scissor_unsure: true,
            ..QueueState::default()
        };
        let psc = lower_l6(&ops_sc, &mut qsc).marks();
        assert_eq!(psc.l6_marks.len(), 1);
        assert_eq!(psc.l6_marks[0].op, 10);

        // OP_DEPTH_CLAMP and OP_VP_SWIZZLE must separate draw_sig.
        let mut dc: PDepthClamp = zeroed();
        dc.on = 1;
        let mut sw: PVpSwizzle = zeroed();
        sw.first = 0;
        sw.n = 1;
        sw.sw[0] = [0, 1, 0, 0];
        let mut ops_sig = setup.to_vec();
        ops_sig.push(set_rt2(10, 20)); // 6
        ops_sig.push(bind(0x100, 1 << STAGE_FRAGMENT)); // 7
        ops_sig.push(draw_tri(4, 3)); // 8: baseline
        ops_sig.push(rec(OP_DEPTH_CLAMP, &bytes(&dc))); // 9
        ops_sig.push(draw_tri(4, 3)); // 10: depth_clamp=true
        ops_sig.push(rec(OP_VP_SWIZZLE, &bytes(&sw))); // 11
        ops_sig.push(draw_tri(4, 3)); // 12: vp_swizzle set
        let mut qsig = QueueState::default();
        let psig = lower_l6(&ops_sig, &mut qsig).marks();
        assert_eq!(psig.l6_marks.len(), 3);
        assert_ne!(psig.l6_marks[0].draw_sig, psig.l6_marks[1].draw_sig);
        assert_ne!(psig.l6_marks[1].draw_sig, psig.l6_marks[2].draw_sig);
        assert_ne!(psig.l6_marks[0].draw_sig, psig.l6_marks[2].draw_sig);
    }

    #[test]
    fn dead_set_handles_multi_views_unlink_and_reuse() {
        let mut ds = DeadSet::default();
        assert!(ds.is_empty());
        assert_eq!(ds.get_asp(42, 0), 0);

        // Multiple views sharing the same serial (head, middle, tail unlink).
        ds.add((42, 1), L8_ASP_COLOR);
        ds.add((42, 2), L8_ASP_DEPTH | L8_ASP_STENCIL);
        ds.add((42, 3), L8_ASP_COLOR);
        ds.add((42, 2), L8_ASP_COLOR); // OR into existing view
        assert_eq!(ds.len, 3);
        assert_eq!(ds.get_asp(42, 1), L8_ASP_COLOR);
        assert_eq!(
            ds.get_asp(42, 2),
            L8_ASP_COLOR | L8_ASP_DEPTH | L8_ASP_STENCIL
        );
        assert_eq!(ds.get_asp(42, 3), L8_ASP_COLOR);

        // Partial aspect removal keeps view 2 alive, drops views 1 and 3.
        ds.remove_serial(42, L8_ASP_COLOR);
        assert_eq!(ds.len, 1);
        assert_eq!(ds.get_asp(42, 1), 0);
        assert_eq!(ds.get_asp(42, 2), L8_ASP_DEPTH | L8_ASP_STENCIL);
        assert_eq!(ds.get_asp(42, 3), 0);

        // Drain into another DeadSet preserves entries and clears source while keeping capacity.
        let mut dst = DeadSet::default();
        for s in 100u64..130 {
            ds.add((s, s * 10), L8_ASP_COLOR);
        }
        ds.drain_into(&mut dst);
        assert!(ds.is_empty());
        assert_eq!(dst.get_asp(42, 2), L8_ASP_DEPTH | L8_ASP_STENCIL);
        assert_eq!(dst.get_asp(129, 1290), L8_ASP_COLOR);

        // Reuse free list after removing all nodes of serial 42.
        dst.remove_serial(42, 0xff);
        assert_eq!(dst.get_asp(42, 2), 0);
        dst.add((999, 7), L8_ASP_DEPTH);
        assert_eq!(dst.get_asp(999, 7), L8_ASP_DEPTH);
        assert!(dst.heads.capacity() >= 30);
    }

    #[test]
    fn marks_into_matches_fresh_marks_and_reuses_allocations() {
        let mut l = Lowered::default();
        let make_att = |serial: u64, view: u64| AttId {
            serial,
            view,
            width: 64,
            height: 64,
            layers: 1,
            channels: 0xf,
        };
        let rt0 = RtSet {
            n_colors: 1,
            colors: [
                Some(make_att(10, 0)),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            ],
            depth: Some(make_att(20, 0)),
            depth_aspect: true,
            stencil_aspect: true,
            width: 64,
            height: 64,
            layers: 1,
        };
        let rt1 = RtSet {
            n_colors: 1,
            colors: [
                Some(make_att(11, 1)),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            ],
            depth: Some(make_att(20, 1)),
            depth_aspect: true,
            stencil_aspect: false,
            width: 64,
            height: 64,
            layers: 1,
        };
        l.targets.push(rt0);
        l.targets.push(rt1);
        l.ops = vec![
            (0, PlanOp::SetRt(0)),
            (
                1,
                PlanOp::Draw {
                    reads: DrawReads::default(),
                    storage_writes: false,
                    colors: 0,
                    overwrites: 0,
                },
            ),
            (2, PlanOp::Barrier),
            (3, PlanOp::SetRt(1)),
            (
                4,
                PlanOp::Clear {
                    target: ClearTarget::DepthStencil {
                        depth: true,
                        stencil: false,
                    },
                    rect: Rect {
                        x: 0,
                        y: 0,
                        w: 64,
                        h: 64,
                    },
                    layers: 1,
                    masked: false,
                },
            ),
            (5, PlanOp::Discard(DiscardTarget::Color(0))),
            (6, PlanOp::SetRt(0)),
            (
                7,
                PlanOp::Clear {
                    target: ClearTarget::Color(0),
                    rect: Rect {
                        x: 0,
                        y: 0,
                        w: 64,
                        h: 64,
                    },
                    layers: 1,
                    masked: false,
                },
            ),
            (8, PlanOp::Work),
            (
                9,
                PlanOp::Draw {
                    reads: DrawReads::default(),
                    storage_writes: false,
                    colors: 0,
                    overwrites: 0,
                },
            ),
        ];
        l.loud = vec![1, 9];
        l.ds = vec![
            DsMark {
                op: 1,
                last: 1,
                key: Some(20),
                targets: Some(100),
                uses: DS_DEPTH_READ | DS_DEPTH_WRITE,
                loud: true,
            },
            DsMark {
                op: 4,
                last: 4,
                key: Some(20),
                targets: Some(200),
                uses: DS_DEPTH_WRITE,
                loud: false,
            },
            DsMark {
                op: 7,
                last: 7,
                key: Some(20),
                targets: None,
                uses: 0,
                loud: true,
            },
            DsMark {
                op: 9,
                last: 9,
                key: Some(20),
                targets: Some(100),
                uses: 0,
                loud: true,
            },
        ];
        l.l8 = vec![
            L8Op {
                op: 1,
                last: 1,
                rt: Some(0),
                img_safe: true,
                uncond: true,
            },
            L8Op {
                op: 4,
                last: 4,
                rt: Some(1),
                img_safe: true,
                uncond: true,
            },
            L8Op {
                op: 5,
                last: 5,
                rt: Some(1),
                img_safe: true,
                uncond: true,
            },
            L8Op {
                op: 7,
                last: 7,
                rt: Some(0),
                img_safe: true,
                uncond: true,
            },
            L8Op {
                op: 9,
                last: 9,
                rt: Some(0),
                img_safe: true,
                uncond: true,
            },
        ];

        let mut scratch = LowerScratch::default();
        let mut plan = SkeletonPlan::default();
        // Dirty scratch + plan before first call to ensure complete clearing.
        scratch.later_dead.add((999, 999), 0xff);
        scratch.cur_clears.add((888, 888), 0xff);
        scratch.per_key_extra.insert(777, 0x0f);
        plan.quiet_breaks.push((555, true));
        plan.ds_marks.push((555, 555, 0xff));
        plan.l8_marks.push((555, 0xff, 0xff));
        plan.ub_in_pass = 42;

        l.marks_into(&mut plan, &mut scratch);
        let fresh = l.marks();
        assert_eq!(plan.quiet_breaks, fresh.quiet_breaks);
        assert_eq!(plan.ds_marks, fresh.ds_marks);
        assert_eq!(plan.quiet_marks, fresh.quiet_marks);
        assert_eq!(plan.l8_marks, fresh.l8_marks);
        assert_eq!(plan.l6_marks, fresh.l6_marks);
        assert_eq!(plan.ub_in_pass, 0);
        // Verify draw 1 sees full-clear color 0 at op 7 even across barrier op 2 and rt1 pass.
        assert!(plan.l8_marks.contains(&(1, 1, 0)), "{:?}", plan.l8_marks);

        let qb_ptr = plan.quiet_breaks.as_ptr();
        let ds_ptr = plan.ds_marks.as_ptr();
        let l8_ptr = plan.l8_marks.as_ptr();
        // Second call with empty Lowered must yield empty marks and reuse the same Vec buffers.
        Lowered::default().marks_into(&mut plan, &mut scratch);
        assert!(plan.quiet_breaks.is_empty());
        assert!(plan.ds_marks.is_empty());
        assert!(plan.quiet_marks.is_empty());
        assert!(plan.l8_marks.is_empty());
        assert_eq!(plan.quiet_breaks.as_ptr(), qb_ptr);
        assert_eq!(plan.ds_marks.as_ptr(), ds_ptr);
        assert_eq!(plan.l8_marks.as_ptr(), l8_ptr);
    }
}
