// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A draw's dynamic state: what Vulkan is told apart from the pipeline, and which of it the command buffer holds already.
//!
//! [`pn_vkb_dyn_draw`] makes all of it in one call, with the vertex buffers, and answers which parts to set; the replay makes
//! those Vulkan calls from the values in [`PnVkbVertex`] and [`PnVkbDyn`]: the vertex input, the vertex buffers, then the
//! rest in the order of the `PN_VKB_DYN_*` bits.

use crate::diag;
use crate::exec::times::drew;
use crate::facts::*;
use crate::state::{DepthStencil, PnVkbState, Polygon};
use crate::vertex::PnVkbVertex;
use rt_gpu_hal::pn_hal_depth_eq;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

pub const PN_VKB_DYN_VIEWPORT: u32 = 1;
pub const PN_VKB_DYN_SCISSOR: u32 = 2;
pub const PN_VKB_DYN_CULL: u32 = 4;
pub const PN_VKB_DYN_FRONT: u32 = 8;
pub const PN_VKB_DYN_TOPOLOGY: u32 = 0x10;
pub const PN_VKB_DYN_DEPTH_TEST: u32 = 0x20;
pub const PN_VKB_DYN_DEPTH_WRITE: u32 = 0x40;
pub const PN_VKB_DYN_DEPTH_OP: u32 = 0x80;
pub const PN_VKB_DYN_DEPTH_BOUNDS: u32 = 0x100;
pub const PN_VKB_DYN_STENCIL_TEST: u32 = 0x200;
pub const PN_VKB_DYN_STENCIL_OP: u32 = 0x400;
/// The compare masks, the write masks and the references.
pub const PN_VKB_DYN_STENCIL_MASK: u32 = 0x800;
pub const PN_VKB_DYN_BIAS_TEST: u32 = 0x1000;
pub const PN_VKB_DYN_BIAS: u32 = 0x2000;
pub const PN_VKB_DYN_DISCARD: u32 = 0x4000;
pub const PN_VKB_DYN_BLEND: u32 = 0x8000;
pub const PN_VKB_DYN_LINE_WIDTH: u32 = 0x10000;
pub const PN_VKB_DYN_RESTART: u32 = 0x20000;
pub const PN_VKB_DYN_FEEDBACK: u32 = 0x40000;
/// The calls to make from [`PnVkbDyn`].
pub const PN_VKB_DYN_CALLS: u32 = 0x7ffff;
/// The vertex input: [`PnVkbVertex::bindings`] and [`PnVkbVertex::attributes`].
pub const PN_VKB_DYN_VERTEX_INPUT: u32 = 0x1000_0000;
/// The vertex buffers: a call for each of [`PnVkbVertex::runs`].
pub const PN_VKB_DYN_VERTEX_BUFFERS: u32 = 0x2000_0000;
/// Nothing is inside the scissor: the draw ends here, with only the vertex buffers bound and the viewport set.
pub const PN_VKB_DYN_NOTHING: u32 = 0x4000_0000;
/// The draw samples the depth it writes: the pass is a depth feedback loop from here on (`R.dloop`).
pub const PN_VKB_DYN_DEPTH_LOOP: u32 = 0x8000_0000;

/// `VK_IMAGE_ASPECT_COLOR_BIT`, `VK_IMAGE_ASPECT_DEPTH_BIT`.
const COLOR: u32 = 1;
const DEPTH: u32 = 2;
/// `VK_COMPARE_OP_ALWAYS`.
const VK_ALWAYS: u32 = 7;
/// No value of a state: the next draw sets it.
const FORGOTTEN: u32 = !0;
/// The stencil functions and operations in [`DepthStencil`].
const STENCIL_BITS: u64 = 0x7f_ffff_ff80;
const FORGOTTEN_STENCIL: u64 = !0;

/// The dynamic state the command buffer holds: each draw sets only what changed (all of it is some 25 states a draw).
///
/// It is valid from the first draw of a submission until something else binds a graphics pipeline with static state (the
/// masked stencil clear: `vka_dyn_invalidate`) or the submission ends. Every graphics pipeline of the draws has the same
/// dynamic states (`vka_pso.c`), so binding one keeps them, except a mesh pipeline, which has no topology or primitive
/// restart: they are forgotten after one.
#[repr(C)]
pub struct PnVkbDyn {
    pub valid: i32,
    /// The bound `VkPipeline`: the replay's own.
    pub pipe: *mut c_void,
    /// `VkViewport`.
    pub vp: [f32; 6],
    pub sc: PnVkbRect,
    pub cull: u32,
    pub ff: u32,
    pub topo: u32,
    pub dt: u32,
    pub dw: u32,
    pub dc: u32,
    pub dbt: u32,
    pub stt: u32,
    pub dbe: u32,
    pub rd: u32,
    pub pr: u32,
    /// The front face's stencil operations (fail, pass, depth fail) and comparison, then the back face's.
    pub sop: [u32; 8],
    /// The bits of the state's word `sop` is from, [`FORGOTTEN_STENCIL`] = none.
    stencil: u64,
    /// Compare masks, write masks and references, the front face's first.
    pub smask: [u32; 6],
    /// The aspects announced as a feedback loop.
    pub fbl: u32,
    /// The depth bias: constant, clamp, slope.
    pub db: [f32; 3],
    pub bc: [f32; 4],
    /// The pixel shaders that announced a feedback loop, each logged once.
    pub loops: [u64; 16],
    pub nloops: u32,
}

/// Takes a value the command buffer holds; its bit when Vulkan has to be told.
fn set<T: PartialEq>(all: bool, held: &mut T, value: T, bit: u32) -> u32 {
    if !all && *held == value {
        return 0;
    }
    *held = value;
    bit
}

/// [`set`] for floats, which are the same when their bits are: a NaN is, -0 and 0 are not.
fn set_floats<const N: usize>(all: bool, held: &mut [f32; N], value: [f32; N], bit: u32) -> u32 {
    // word by word: compared as one, the value would be read back from the stack before its parts have arrived there
    let mut differs = 0;
    for i in 0..N {
        differs |= held[i].to_bits() ^ value[i].to_bits();
    }
    if !all && differs == 0 {
        return 0;
    }
    *held = value;
    bit
}

/// An NVN comparison as `VkCompareOp`; one NVN does not have always holds.
fn compare_op(func: u32) -> u32 {
    if (1..=8).contains(&func) {
        func - 1
    } else {
        VK_ALWAYS
    }
}

/// An NVN stencil operation as `VkStencilOp`; one NVN does not have keeps the value.
fn stencil_op(op: u32) -> u32 {
    if (1..=8).contains(&op) { op - 1 } else { 0 }
}

/// The viewport. The translator writes clip space for Metal (y up, origin upper left): Metal's viewport, flipped for a
/// lower-left window origin as on Metal, then given a negative height, maps it as Metal does
/// (`peanuts-docs/development/android/SHADERS.md` "Depth and Y").
fn viewport(f: &PnVkbFacts, pass: &PnVkbPass, state: &PnVkbState) -> [f32; 6] {
    let has = |flag| f.flags & flag != 0;
    // without one it is the pass's own size
    let [x, mut y, mut w, mut h] = if state.has_vp == 0 {
        [0.0, 0.0, pass.full_w as f32, pass.full_h as f32]
    } else if has(PN_VKB_DRAW_SCALED) {
        state.vp[0].map(|v| v * f.scale)
    } else {
        state.vp[0]
    };
    if has(PN_VKB_DRAW_ORIGIN_LL) {
        y += h;
        h = -h;
    }
    match state.vp_sw[0] {
        [0, 0, 0, 0] => {}
        // y negated
        [0, 1, 0, 0] => {
            y += h;
            h = -h;
        }
        [x, y, z, w] => {
            static SAID: AtomicI32 = AtomicI32::new(0);
            diag::red_once(&SAID, move || {
                format!(
                    "viewport swizzle {x},{},{},{} not implemented (drawn unswizzled)",
                    y ^ 2,
                    z ^ 4,
                    w ^ 6
                )
            });
        }
    }
    // an empty one is a pixel wide or high
    if w == 0.0 {
        w = 1.0;
    }
    if h == 0.0 {
        h = 1.0;
    }
    let [near, far] = state.dr.map(|v| v.clamp(0.0, 1.0));
    [x, y + h, w, -h, near, far]
}

/// Adds what a draw can write, its viewport inside its scissor, to the rectangle of the pass.
fn drawn(d: &mut PnVkbDrawn, geometry: bool, pass: &PnVkbPass, vp: &[f32; 6], sc: PnVkbRect) {
    if d.bc_full != 0 {
        return;
    }
    if geometry {
        d.bc_full = 1;
        return;
    }
    // the whole pass is in it already, as after any draw over a full-screen viewport
    if d.bc_x0 == 0 && d.bc_y0 == 0 && d.bc_x1 >= pass.full_w && d.bc_y1 >= pass.full_h {
        return;
    }
    let side = |at: f32, len: f32, sc_at: i32, sc_len: u32, full: u32| {
        let (low, high) = if len >= 0.0 {
            (at, at + len)
        } else {
            (at + len, at)
        };
        let sc_at = i64::from(sc_at);
        let low = (low.floor() as i64).max(sc_at).max(0);
        let high = (high.ceil() as i64).min(sc_at + i64::from(sc_len));
        (low, high.min(full.into()))
    };
    let (x0, x1) = side(vp[0], vp[2], sc.x, sc.width, pass.full_w);
    let (y0, y1) = side(vp[1], vp[3], sc.y, sc.height, pass.full_h);
    if x1 > x0 && y1 > y0 {
        d.bc_x0 = d.bc_x0.min(x0 as u32);
        d.bc_y0 = d.bc_y0.min(y0 as u32);
        d.bc_x1 = d.bc_x1.max(x1 as u32);
        d.bc_y1 = d.bc_y1.max(y1 as u32);
    }
}

/// The depth comparison. With the depth test off, or without a depth target, it is ALWAYS: older Arm Mali Vulkan 1.3
/// drivers (Mali-G57 r40p0) still evaluate the comparison with `depthTestEnable` off, and cull draws against z = 0.
/// `DM_VK_DEPTH_OFF_OP=0`: the game's.
fn depth_op(f: &PnVkbFacts, ds: DepthStencil, test: bool) -> u32 {
    const NVN_EQUAL: u32 = 3;
    let live = f.live();
    if !test && live.is_none_or(|l| l.depth_off_op.load(Relaxed) != 0) {
        return VK_ALWAYS;
    }
    if ds.depth_func() != NVN_EQUAL {
        return compare_op(ds.depth_func());
    }
    // mesh_cut / DM_VK_DEPTH_EQ_RELAX
    let relax = f.flags & PN_VKB_DRAW_EQ_RELAX != 0;
    let switch = live.map_or(-1, |l| l.depth_eq_relax.load(Relaxed));
    // SAFETY: null or the driver's defaults.
    compare_op(unsafe {
        pn_hal_depth_eq(ds.depth_write().into(), relax.into(), switch, f.defaults)
    })
}

/// `VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST`.
const TRIANGLE_LIST: i32 = 3;

/// The largest index of a type (`NVNindexType`): all its bits set.
fn last_index(index_type: i32) -> u32 {
    match index_type {
        0 => 0xff,
        1 => 0xffff,
        _ => u32::MAX,
    }
}

/// Who restarts the triangles of an indexed list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListRestart {
    /// Nobody has to: the restart is off, or no index of this type is the restart index.
    Off,
    /// Nobody can: the list is drawn as it is.
    Not(&'static str),
    /// Vulkan, with `primitiveTopologyListRestart`.
    Vulkan,
    /// The CPU makes a list without the restart indices and the triangles they cut off.
    Cpu,
}

/// NVN restarts triangle lists as well as strips: the index ends the triangle begun before it, and the next index begins
/// one. Drawn as an index it is a vertex far outside the mesh, and every triangle after it takes its corners from two.
///
/// `widened`: the indices are 8-bit ones the replay makes 16-bit, where Vulkan no longer knows the restart index.
fn list_restart(state: &PnVkbState, flags: u32, index_type: i32, widened: bool) -> ListRestart {
    let [on, index] = state.restart;
    let last = last_index(index_type);
    if on == 0 || index_type < 0 || index > last {
        return ListRestart::Off;
    }
    if state.tf_on != 0 {
        // the capture's length is that of all the indices
        return ListRestart::Not("with transform feedback");
    }
    if flags & PN_VKB_DRAW_LIST_RESTART != 0 && index == last && !widened {
        return ListRestart::Vulkan;
    }
    if flags & PN_VKB_DRAW_INDIRECT != 0 {
        return ListRestart::Not("drawn indirectly, which Vulkan does not restart here");
    }
    ListRestart::Cpu
}

/// Whether the CPU makes the indices of a triangle list the game restarts (`pn_rg_restarted_triangles`): Vulkan does it
/// itself with `primitiveTopologyListRestart`, at the index with all bits set. `caps` are the device's `PN_VKB_DRAW_*`. A
/// list neither can restart is told in the log.
///
/// # Safety
///
/// `state` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_list_restart_on_cpu(
    state: *const PnVkbState,
    caps: u32,
    topology: i32,
    index_type: i32,
    widened: bool,
    indirect: bool,
) -> bool {
    // SAFETY: as documented.
    let Some(state) = (unsafe { state.as_ref() }) else {
        return false;
    };
    let flags = caps | if indirect { PN_VKB_DRAW_INDIRECT } else { 0 };
    if topology != TRIANGLE_LIST {
        return false;
    }
    let who = list_restart(state, flags, index_type, widened);
    if let ListRestart::Not(why) = who {
        static SAID: AtomicI32 = AtomicI32::new(0);
        let index = state.restart[1];
        diag::red_once(&SAID, move || {
            format!("primitive restart at index {index:#x} in a triangle list {why}: not restarted")
        });
    }
    who == ListRestart::Cpu
}

/// Whether Vulkan restarts primitives: in strips and fans, and in triangle lists where the device can, at the index with
/// all bits set.
fn restarts(f: &PnVkbFacts, state: &PnVkbState) -> bool {
    if f.topology == TRIANGLE_LIST {
        return list_restart(state, f.flags, f.index_type, false) == ListRestart::Vulkan;
    }
    // line and triangle strips, triangle fans, line and triangle strips with adjacency
    let strips = matches!(f.topology, 2 | 4 | 5 | 7 | 9);
    let [on, index] = state.restart;
    if f.index_type < 0 || on == 0 || !strips {
        return false;
    }
    let last = last_index(f.index_type);
    if index != last {
        static SAID: AtomicI32 = AtomicI32::new(0);
        diag::red_once(&SAID, move || {
            format!(
                "primitive restart index {index:#x} is not the all-ones index Vulkan restarts at"
            )
        });
    }
    true
}

impl PnVkbDyn {
    /// The aspects a draw announces as an attachment feedback loop (`VK_EXT_attachment_feedback_loop_dynamic_state`), and
    /// whether the pass is a depth feedback loop with it.
    ///
    /// A draw that samples a level its own pass draws into (decals reading the G-buffer they write, soft particles reading
    /// the depth they test against while writing it) announces it: the colour aspect whenever a colour attachment is
    /// sampled, depth only when the draw writes depth. A tiling driver (Turnip) then renders that pass in system memory,
    /// where the reads see the pass's own writes, and flushes between overlapping primitives; in tile memory they read what
    /// the image held before the pass (`TU_DEBUG=sysmem` did the same for every pass of every game). The depth aspect stays
    /// in the loop for every depth-writing draw after one that sampled and wrote depth.
    fn feedback(&mut self, f: &PnVkbFacts, pass: &PnVkbPass) -> (u32, bool) {
        let writes_depth = if self.dw != 0 { DEPTH } else { 0 };
        let own = f.sampled & (COLOR | writes_depth);
        let seen = &self.loops[..self.nloops as usize];
        if own != 0 && seen.len() < self.loops.len() && !seen.contains(&f.pixel_key()) {
            self.loops[self.nloops as usize] = f.pixel_key();
            self.nloops += 1;
            let what = ["colour", "depth", "colour and depth"][own as usize - 1];
            let (key, area, n) = (f.pixel_key(), pass.area, self.nloops);
            diag::log(move || {
                format!(
                    "feedback loop: fragment {:016x} samples its pass's own {what} attachment ({} x {}): the pass is announced as a feedback loop ({} shaders so far; a tiling driver renders it in system memory)",
                    key, area.width, area.height, n
                )
            });
        }
        let depth_loop = own & DEPTH != 0;
        let kept = if depth_loop || f.flags & PN_VKB_DRAW_DEPTH_LOOP != 0 {
            writes_depth
        } else {
            0
        };
        (own | kept | f.query, depth_loop)
    }

    /// Takes a draw's state; what to set, as `PN_VKB_DYN_*`.
    fn draw(&mut self, f: &PnVkbFacts, pass: &PnVkbPass, state: &PnVkbState) -> u32 {
        let has = |flag| f.flags & flag != 0;
        let all = self.valid == 0 || !has(PN_VKB_DRAW_FILTER);
        let (poly, ds) = (Polygon(state.poly), DepthStencil(state.ds));

        if has(PN_VKB_DRAW_MESH) {
            // not set for a mesh pipeline, whose bind may have left them undefined, whether it draws or not
            self.topo = FORGOTTEN;
            self.pr = FORGOTTEN;
        }
        let vp = viewport(f, pass, state);
        let mut m = set_floats(all, &mut self.vp, vp, PN_VKB_DYN_VIEWPORT);
        let mut sc = pass.area;
        if has(PN_VKB_DRAW_SCISSOR) {
            let [x0, y0, x1, y1] = f.scissor;
            let (x1, y1) = (x1.min(sc.width.into()), y1.min(sc.height.into()));
            if x1 <= x0 || y1 <= y0 {
                return m | PN_VKB_DYN_NOTHING;
            }
            sc = PnVkbRect {
                x: x0 as i32,
                y: y0 as i32,
                width: (x1 - x0) as u32,
                height: (y1 - y0) as u32,
            };
        }
        m |= set(all, &mut self.sc, sc, PN_VKB_DYN_SCISSOR);
        if state.rast_discard == 0 && has(PN_VKB_DRAW_FOLLOWED) {
            // SAFETY: the replay's record of the pass, which nothing else holds during the call.
            let d = unsafe { &mut *f.drawn };
            drawn(d, has(PN_VKB_DRAW_GEOMETRY), pass, &vp, sc);
        }

        // VkCullModeFlags has NVN's values. The winding is nvn_mtl.m's: 0 is counter-clockwise in Vulkan
        let front = u32::from((poly.front() != 0) == has(PN_VKB_DRAW_QUEUE_ORIGIN_LL));
        m |= set(all, &mut self.cull, poly.cull(), PN_VKB_DYN_CULL);
        m |= set(all, &mut self.ff, front, PN_VKB_DYN_FRONT);
        if !has(PN_VKB_DRAW_MESH) && !f.fixed_topology() {
            // (each time where pipelines may have it fixed: the bind of one leaves it undefined, drawn with or not)
            let all = all || has(PN_VKB_DRAW_FIXED_TOPOLOGY);
            let topology = f.topology as u32;
            m |= set(all, &mut self.topo, topology, PN_VKB_DYN_TOPOLOGY);
        }

        let test = pass.df != 0 && ds.depth_test();
        let write = test && ds.depth_write();
        let stencil = pass.sf != 0 && ds.stencil_test();
        m |= set(all, &mut self.dt, test.into(), PN_VKB_DYN_DEPTH_TEST);
        m |= set(all, &mut self.dw, write.into(), PN_VKB_DYN_DEPTH_WRITE);
        let op = depth_op(f, ds, test);
        m |= set(all, &mut self.dc, op, PN_VKB_DYN_DEPTH_OP);
        m |= set(all, &mut self.dbt, 0, PN_VKB_DYN_DEPTH_BOUNDS);
        m |= set(all, &mut self.stt, stencil.into(), PN_VKB_DYN_STENCIL_TEST);
        // eleven fields, which seldom change
        if all || self.stencil != ds.0 & STENCIL_BITS {
            self.stencil = ds.0 & STENCIL_BITS;
            let [front, back] = ds.stencil_ops().map(|face| face.map(stencil_op));
            let funcs = ds.stencil_funcs().map(compare_op);
            let sop = [
                front[0], front[2], front[1], funcs[0], back[0], back[2], back[1], funcs[1],
            ];
            m |= set(all, &mut self.sop, sop, PN_VKB_DYN_STENCIL_OP);
        }
        let ([v0, v1], [w0, w1], [r0, r1]) = (state.st_vmask, state.st_wmask, state.st_ref);
        let masks = [v0, v1, w0, w1, r0, r1];
        m |= set(all, &mut self.smask, masks, PN_VKB_DYN_STENCIL_MASK);

        let offset = match poly.mode() {
            NVN_POLYGON_POINT => 1,
            NVN_POLYGON_LINE => 2,
            _ => 4,
        };
        let bias = poly.offsets() & offset != 0;
        m |= set(all, &mut self.dbe, bias.into(), PN_VKB_DYN_BIAS_TEST);
        let [factor, units, clamp] = if bias { state.po } else { [0.0; 3] };
        let clamp = if has(PN_VKB_DRAW_BIAS_CLAMP) {
            clamp
        } else {
            0.0
        };
        let by = [units, clamp, factor];
        m |= set_floats(all, &mut self.db, by, PN_VKB_DYN_BIAS);

        let discard = u32::from(state.rast_discard != 0);
        m |= set(all, &mut self.rd, discard, PN_VKB_DYN_DISCARD);
        m |= set_floats(all, &mut self.bc, state.blend_color, PN_VKB_DYN_BLEND);
        if self.valid == 0 {
            m |= PN_VKB_DYN_LINE_WIDTH;
        }
        let restart = restarts(f, state);
        if !has(PN_VKB_DRAW_MESH) {
            m |= set(all, &mut self.pr, restart.into(), PN_VKB_DYN_RESTART);
        }
        if has(PN_VKB_DRAW_FEEDBACK) {
            let (aspects, depth_loop) = self.feedback(f, pass);
            m |= set(all, &mut self.fbl, aspects, PN_VKB_DYN_FEEDBACK);
            if depth_loop {
                m |= PN_VKB_DYN_DEPTH_LOOP;
            }
        }
        self.valid = 1;
        m
    }
}

/// Takes a draw's vertex buffers and state into what the command buffer holds; what to set now, as `PN_VKB_DYN_*`.
///
/// # Safety
///
/// `d` points to the dynamic state and `v` to the vertex input [`pn_vkb_key`](crate::key::pn_vkb_key) described for this
/// draw, which nothing else holds during the call, and `f` to the draw's facts with a valid pass, state and vertex host.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_dyn_draw(
    d: *mut PnVkbDyn,
    v: *mut PnVkbVertex,
    f: *const PnVkbFacts,
) -> u32 {
    // SAFETY: as documented.
    unsafe {
        let f = &*f;
        let vertex = if f.flags & PN_VKB_DRAW_MESH == 0 {
            (*v).bind(f, &*f.state, &*f.vertex_host)
        } else {
            0
        };
        let state = (*d).draw(f, &*f.pass, &*f.state);
        if state & PN_VKB_DYN_NOTHING == 0 {
            let key = |s: *const PnVkbShader| s.as_ref().map_or(0, |s| s.key);
            drew(key(f.vertex), key(f.pixel));
        }
        vertex | state
    }
}

/// A new pass begins: its first draw sets the depth and stencil state again.
///
/// Qualcomm's driver (512.676.53, Adreno 740) does not carry the depth / stencil dynamic state into a new render pass
/// (`vkCmdBeginRendering`): a pass whose draws set none of it, because it equals what the pass before left, draws as if with
/// other depth state (Pokémon: Let's Go's lab pass after its shadow pass, both depth test, write, LESS: every lit pixel 0),
/// while Vulkan keeps dynamic state for the life of the command buffer and Turnip draws it right. Setting any one of them in
/// the pass restores the whole frame. This costs some 7 calls a pass; `DM_VK_DS_PASS=0` (live) leaves it out.
///
/// # Safety
///
/// `d` is null or points to the dynamic state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_dyn_forget_depth(d: *mut PnVkbDyn) {
    // SAFETY: as documented.
    if let Some(d) = unsafe { d.as_mut() } {
        [d.dt, d.dw, d.dc, d.dbt, d.stt] = [FORGOTTEN; 5];
        d.sop = [FORGOTTEN; 8];
        d.stencil = FORGOTTEN_STENCIL;
        d.smask = [FORGOTTEN; 6];
    }
}

// What the C made of 300,000 draws is compared in tests/c_state.rs.
/// The draws into a depth target since the last report (`DM_VK_PARTLOG`), in the order `pn_rg_format_zstats` prints them.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbDepthStats {
    pub nd: u32,
    pub nt: u32,
    pub nw: u32,
    pub op: [u32; 8],
    pub flips: u32,
    pub naw: u32,
    pub ns: u32,
    pub nb: u32,
    pub nrd: u32,
    pub ncl: u32,
    pub npb: u32,
    pub nlc: u32,
    pub nbk: u32,
    pub nts: u32,
}

/// Counts a draw into a depth target with the state `d`. `direction` is the way the pass compares depth (1 less, 2 greater,
/// 0 not known yet); returns whether this draw turns it round.
///
/// # Safety
///
/// Each is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_dyn_note_depth(
    d: *const PnVkbDyn,
    s: *mut PnVkbDepthStats,
    direction: *mut i32,
) -> bool {
    // SAFETY: as documented.
    let (Some(d), Some(s), Some(direction)) =
        (unsafe { (d.as_ref(), s.as_mut(), direction.as_mut()) })
    else {
        return false;
    };
    // VkCompareOp: never, less, equal, less or equal, greater, not equal, greater or equal, always
    let op = d.dc & 7;
    let test = d.dt != 0;
    let way = match op {
        1 | 3 if test => 1,
        4 | 6 if test => 2,
        _ => 0,
    };
    let flip = way != 0 && *direction != 0 && way != *direction;
    if way != 0 {
        *direction = way;
    }
    s.nd += 1;
    s.nt = s.nt.wrapping_add(d.dt);
    s.nw = s.nw.wrapping_add(d.dw);
    s.op[op as usize] += u32::from(test);
    s.flips += u32::from(flip);
    s.naw += u32::from(d.dw != 0 && matches!(op, 5 | 7));
    s.ns += u32::from(d.stt != 0);
    s.nb += u32::from(d.dbe != 0);
    s.nrd += u32::from(d.rd != 0);
    flip
}

/// Scales the viewport `d` holds about a point, given as fractions of it from its left and top edges, by `kx` across and `ky`
/// down (a mod's request for one draw, `dm_mod.h`). Returns whether it is another one now.
///
/// # Safety
///
/// `d` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_dyn_scale_viewport(
    d: *mut PnVkbDyn,
    fx: f32,
    fy: f32,
    kx: f32,
    ky: f32,
) -> bool {
    // SAFETY: as documented.
    let Some(d) = (unsafe { d.as_mut() }) else {
        return false;
    };
    // clang fuses a product and a sum on AArch64, no C compiler does for the x86-64 of the tests: as the C had it on both
    let fused = |a: f32, b: f32, c: f32| {
        if cfg!(target_arch = "aarch64") {
            a.mul_add(b, c)
        } else {
            a * b + c
        }
    };
    let scale = |start: f32, size: f32, f: f32, k: f32| {
        let edge = if size < 0.0 { start + size } else { start };
        let center = fused(f, size.abs(), edge);
        (fused(start - center, k, center), size * k)
    };
    let [x, y, w, h, near, far] = d.vp;
    let ((x, w), (y, h)) = (scale(x, w, fx, kx), scale(y, h, fy, ky));
    let vp = [x, y, w, h, near, far];
    let other = vp.map(f32::to_bits) != d.vp.map(f32::to_bits);
    d.vp = vp;
    other
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nothing_held() -> PnVkbDyn {
        // SAFETY: zeros are a valid value.
        unsafe { std::mem::zeroed() }
    }

    fn draw(held: &mut PnVkbDyn, d: &mut Draw) -> u32 {
        // SAFETY: valid pointers.
        unsafe { pn_vkb_dyn_draw(held, &mut PnVkbVertex::default(), &d.facts()) }
    }

    #[test]
    fn a_draw_sets_only_what_changed() {
        let (mut held, mut d) = (nothing_held(), Draw::new());
        let all = PN_VKB_DYN_CALLS & !PN_VKB_DYN_FEEDBACK;
        assert_eq!(draw(&mut held, &mut d), all, "the first draw sets it all");
        assert_eq!(draw(&mut held, &mut d), 0);
        d.state.poly |= 2;
        d.state.blend_color[3] = 0.5;
        let changed = PN_VKB_DYN_CULL | PN_VKB_DYN_BLEND;
        assert_eq!(draw(&mut held, &mut d), changed);
        // without the filter (Mali's own driver) every draw sets all but the line width
        d.facts.flags = 0;
        assert_eq!(draw(&mut held, &mut d), all & !PN_VKB_DYN_LINE_WIDTH);
    }

    #[test]
    fn a_new_pass_sets_the_depth_and_stencil_state_again() {
        let (mut held, mut d) = (nothing_held(), Draw::new());
        draw(&mut held, &mut d);
        // SAFETY: a valid pointer, and null.
        unsafe {
            pn_vkb_dyn_forget_depth(&mut held);
            pn_vkb_dyn_forget_depth(std::ptr::null_mut());
        }
        let depth_and_stencil = PN_VKB_DYN_DEPTH_TEST
            | PN_VKB_DYN_DEPTH_WRITE
            | PN_VKB_DYN_DEPTH_OP
            | PN_VKB_DYN_DEPTH_BOUNDS
            | PN_VKB_DYN_STENCIL_TEST
            | PN_VKB_DYN_STENCIL_OP
            | PN_VKB_DYN_STENCIL_MASK;
        assert_eq!(draw(&mut held, &mut d), depth_and_stencil);
    }

    #[test]
    fn without_a_depth_test_the_comparison_always_holds() {
        let (mut held, mut d) = (nothing_held(), Draw::new());
        d.state.ds |= 1; // LESS
        draw(&mut held, &mut d);
        assert_eq!((held.dt, held.dw, held.dc), (1, 1, 1));
        d.pass.df = 0;
        draw(&mut held, &mut d);
        assert_eq!((held.dt, held.dc), (0, VK_ALWAYS), "no depth target");
        d.pass.df = 126;
        d.state.ds &= !1;
        draw(&mut held, &mut d);
        assert_eq!((held.dt, held.dc), (0, VK_ALWAYS), "the test off");
        assert_eq!(held.dw, 0, "without a test nothing is written");
        d.live.depth_off_op.store(0, Relaxed);
        draw(&mut held, &mut d);
        assert_eq!((held.dt, held.dc), (0, 1), "DM_VK_DEPTH_OFF_OP=0");
    }

    #[test]
    fn a_scaled_pass_scales_the_games_viewport_and_not_the_passs_own() {
        let mut d = Draw::new();
        d.facts.flags |= PN_VKB_DRAW_SCALED;
        d.facts.scale = 1.5;
        let made = |d: &mut Draw| {
            let mut held = nothing_held();
            draw(&mut held, d);
            held.vp
        };
        assert_eq!(made(&mut d), [0.0, 1080.0, 1920.0, -1080.0, 0.0, 1.0]);
        d.state.has_vp = 1;
        d.state.vp[0] = [10.0, 20.0, 640.0, 360.0];
        assert_eq!(made(&mut d), [15.0, 570.0, 960.0, -540.0, 0.0, 1.0]);
    }

    #[test]
    fn only_strips_and_fans_restart() {
        let mut d = Draw::new();
        d.state.restart = [1, 0xffff];
        for topology in 0..11 {
            d.facts.topology = topology;
            for (index_type, indexed) in [(-1, 0), (1, 1)] {
                let mut held = nothing_held();
                d.facts.index_type = index_type;
                draw(&mut held, &mut d);
                let strip = u32::from([2, 4, 5, 7, 9].contains(&topology));
                assert_eq!(held.pr, strip & indexed, "topology {topology}");
            }
        }
    }

    #[test]
    fn a_triangle_list_restarts_in_vulkan_or_on_the_cpu() {
        const CAN: u32 = PN_VKB_DRAW_LIST_RESTART;
        const INDIRECT: u32 = PN_VKB_DRAW_INDIRECT;
        let mut d = Draw::new();
        let base = d.facts.flags;
        d.facts.topology = TRIANGLE_LIST;
        // flags, 8-bit indices made 16-bit, index type, restart on and index; Vulkan's state, the CPU's list
        for (flags, widened, index_type, restart, vulkan, cpu) in [
            (CAN, false, 1, [1, 0xffff], 1, false),
            (CAN, false, 0, [1, 0xff], 1, false),
            (CAN, false, 2, [1, u32::MAX], 1, false),
            (CAN | INDIRECT, false, 1, [1, 0xffff], 1, false),
            (CAN, false, 1, [0, 0xffff], 0, false),
            (0, false, 1, [1, 0xffff], 0, true),
            (0, false, 1, [0, 0xffff], 0, false),
            (0, false, 1, [1, u32::MAX], 0, false), // no 16-bit index is it
            (CAN, false, 1, [1, u32::MAX], 0, false),
            (CAN, false, 2, [1, 0xffff], 0, true), // an index Vulkan does not restart at
            (0, false, 2, [1, 0xffff], 0, true),
            (CAN | INDIRECT, false, 2, [1, 0xffff], 0, false),
            (INDIRECT, false, 1, [1, 0xffff], 0, false),
        ] {
            d.facts.flags = base | flags;
            d.facts.index_type = index_type;
            d.state.restart = restart;
            let mut held = nothing_held();
            draw(&mut held, &mut d);
            let what = format!("flags {flags:#x}, type {index_type}, {restart:x?}");
            assert_eq!(held.pr, vulkan, "{what}");
            let on_cpu = |state: &PnVkbState, topology, widened| {
                let indirect = flags & INDIRECT != 0;
                // SAFETY: a valid pointer.
                unsafe {
                    pn_vkb_list_restart_on_cpu(
                        state,
                        flags & CAN,
                        topology,
                        index_type,
                        widened,
                        indirect,
                    )
                }
            };
            assert_eq!(on_cpu(&d.state, TRIANGLE_LIST, widened), cpu, "{what}");
            assert!(!on_cpu(&d.state, 4, widened), "a strip, {what}");
        }
        d.state.restart = [1, 0xff];
        // SAFETY: a valid pointer.
        let widened = unsafe { pn_vkb_list_restart_on_cpu(&*d.state, CAN, 3, 0, true, false) };
        assert!(widened, "Vulkan does not find 0xff among 16-bit indices");
        // a capture keeps the list as it is
        d.state.tf_on = 1;
        d.facts.flags = base | CAN;
        d.facts.index_type = 0;
        let mut held = nothing_held();
        draw(&mut held, &mut d);
        assert_eq!(held.pr, 0);
    }

    #[test]
    fn the_drawn_box_is_the_viewports_inside_the_scissors() {
        let (mut held, mut d) = (nothing_held(), Draw::new());
        d.state.has_vp = 1;
        d.state.vp[0] = [100.5, 50.0, 200.0, 100.0];
        d.facts.flags |= PN_VKB_DRAW_SCISSOR;
        d.facts.scissor = [120, 0, 5000, 5000];
        draw(&mut held, &mut d);
        let PnVkbDrawn {
            bc_x0: x0,
            bc_y0: y0,
            bc_x1: x1,
            bc_y1: y1,
            ..
        } = d.drawn;
        assert_eq!([x0, y0, x1, y1], [120, 50, 301, 150]);
        d.facts.scissor = [500, 500, 600, 600]; // outside the viewport
        draw(&mut held, &mut d);
        d.state.rast_discard = 1;
        d.facts.flags |= PN_VKB_DRAW_GEOMETRY;
        draw(&mut held, &mut d);
        assert_eq!((d.drawn.bc_x1, d.drawn.bc_full), (301, 0));
        d.state.rast_discard = 0;
        draw(&mut held, &mut d);
        assert_eq!(d.drawn.bc_full, 1, "a geometry shader may draw anywhere");
    }

    #[test]
    fn a_fixed_topology_is_not_set_and_each_other_one_is() {
        let (mut held, mut d) = (nothing_held(), Draw::new());
        d.facts.flags |= PN_VKB_DRAW_FILTER | PN_VKB_DRAW_FIXED_TOPOLOGY;
        let sets = |m: u32| m & PN_VKB_DYN_TOPOLOGY != 0;
        d.facts.flags |= PN_VKB_DRAW_GEOMETRY;
        assert!(!sets(draw(&mut held, &mut d)));
        d.facts.flags &= !PN_VKB_DRAW_GEOMETRY;
        // (the shader is the test's own, without modules: not one of ours that needs a geometry shader)
        d.facts.vertex = std::ptr::null();
        assert!(sets(draw(&mut held, &mut d)));
        assert!(sets(draw(&mut held, &mut d)));
        d.facts.flags &= !PN_VKB_DRAW_FIXED_TOPOLOGY;
        assert!(!sets(draw(&mut held, &mut d)), "held");
    }

    #[test]
    fn a_mesh_draw_leaves_no_topology_even_if_nothing_is_drawn() {
        let (mut held, mut d) = (nothing_held(), Draw::new());
        d.facts.flags |= PN_VKB_DRAW_FILTER;
        let sets = |m: u32| m & PN_VKB_DYN_TOPOLOGY != 0;
        held.valid = 1;
        assert!(sets(draw(&mut held, &mut d)) && !sets(draw(&mut held, &mut d)));
        let (plain, whole) = (d.facts.flags, d.facts.scissor);
        d.facts.flags |= PN_VKB_DRAW_MESH | PN_VKB_DRAW_SCISSOR;
        d.facts.scissor = [10, 0, 10, 20];
        assert!(draw(&mut held, &mut d) & PN_VKB_DYN_NOTHING != 0);
        (d.facts.flags, d.facts.scissor) = (plain, whole);
        assert!(sets(draw(&mut held, &mut d)));
    }

    #[test]
    fn an_empty_scissor_ends_the_draw_after_its_viewport() {
        let (mut held, mut d) = (nothing_held(), Draw::new());
        d.facts.flags |= PN_VKB_DRAW_SCISSOR;
        d.facts.scissor = [10, 0, 10, 20];
        let m = draw(&mut held, &mut d);
        assert_eq!(m, PN_VKB_DYN_VIEWPORT | PN_VKB_DYN_NOTHING);
        assert_eq!(held.valid, 0, "the next draw sets it all");
    }

    #[test]
    fn a_draw_that_samples_its_own_targets_announces_a_feedback_loop() {
        let (mut held, mut d) = (nothing_held(), Draw::new());
        d.facts.flags |= PN_VKB_DRAW_FEEDBACK;
        d.facts.sampled = COLOR | DEPTH;
        assert_eq!(draw(&mut held, &mut d) & PN_VKB_DYN_DEPTH_LOOP, 0);
        assert_eq!(held.fbl, COLOR, "depth it samples and does not write");
        d.state.ds |= 3;
        assert_ne!(draw(&mut held, &mut d) & PN_VKB_DYN_DEPTH_LOOP, 0);
        assert_eq!(held.fbl, COLOR | DEPTH);
        // the draws after it stay in the depth loop while they write depth
        d.facts.sampled = 0;
        draw(&mut held, &mut d);
        assert_eq!(held.fbl, 0);
        d.facts.flags |= PN_VKB_DRAW_DEPTH_LOOP;
        draw(&mut held, &mut d);
        assert_eq!(held.fbl, DEPTH);
        d.state.ds &= !2;
        draw(&mut held, &mut d);
        assert_eq!(held.fbl, 0);
        assert_eq!((held.nloops, held.loops[0]), (1, 0xf0), "logged once");
    }

    #[test]
    fn a_depth_draw_is_counted_with_the_way_it_compares() {
        let mut s = PnVkbDepthStats::default();
        let mut way = 0;
        let mut note = |dt, dw, dc| {
            let mut d = nothing_held();
            (d.dt, d.dw, d.dc) = (dt, dw, dc);
            (d.stt, d.dbe, d.rd) = (1, 0, 1);
            // SAFETY: all three are valid.
            unsafe { pn_vkb_dyn_note_depth(&d, &mut s, &mut way) }
        };
        assert!(!note(1, 1, 3), "the first");
        assert!(!note(1, 0, 1));
        assert!(!note(1, 0, 2) && !note(0, 0, 4), "no direction");
        assert!(note(1, 1, 6));
        assert!(!note(1, 1, 7) && !note(0, 1, 5));
        assert!(note(1, 0, 1));
        let expected = PnVkbDepthStats {
            nd: 8,
            nt: 6,
            nw: 4,
            op: [0, 2, 1, 1, 0, 0, 1, 1],
            flips: 2,
            naw: 2,
            ns: 8,
            nrd: 8,
            ..PnVkbDepthStats::default()
        };
        assert_eq!(s, expected);
        assert_eq!(size_of::<PnVkbDepthStats>(), 21 * 4);
    }

    #[test]
    fn a_viewport_is_scaled_about_a_point_of_it() {
        let mut d = nothing_held();
        d.vp = [100.0, 700.0, 1000.0, -600.0, 0.0, 1.0];
        // SAFETY: valid.
        let mut scale = |fx, fy, kx, ky| unsafe {
            let other = pn_vkb_dyn_scale_viewport(&mut d, fx, fy, kx, ky);
            (other, d.vp)
        };
        assert_eq!(
            scale(0.5, 0.5, 1.0, 1.0),
            (false, [100.0, 700.0, 1000.0, -600.0, 0.0, 1.0])
        );
        assert_eq!(
            scale(0.5, 0.0, 0.5, 2.0),
            (true, [350.0, 1300.0, 500.0, -1200.0, 0.0, 1.0])
        );
    }
}
