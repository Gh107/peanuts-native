// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What only the second generation of NVN has: mesh draws, push constants, DLSS and a few modes.

use super::draws::{PLAIN, draw};
use super::targets::{copied, record_with};
use super::{PnNvnImpl, implementations, log_first, start};
use rt_config::log::{Hex, log};
use rt_ir::objects::{PnNvnCommandBuffer, PnNvnTexture};
use rt_ir::*;
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicBool, Ordering};

/// `PDraw::prim` of a mesh draw: outside NVN's primitives (`NVN_PRIM_MESH`).
const MESH: c_int = 0x100;

/// Whether the game has recorded a mesh draw yet.
static MESHES: AtomicBool = AtomicBool::new(false);

/// Whether a mesh draw is recorded: the replay does not look ahead for one before (`rt-rendergraph`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_rec_meshes() -> bool {
    MESHES.load(Ordering::Acquire)
}

fn draw_mesh(c: &mut PnNvnCommandBuffer, first: c_int, count: c_int, ind: u64) {
    if !MESHES.load(Ordering::Relaxed) {
        MESHES.store(true, Ordering::Release);
    }
    draw(
        c,
        PDraw {
            prim: MESH,
            first,
            count,
            ind,
            ..PLAIN
        },
    );
}

/// `count` task workgroups (mesh workgroups if the program has no task shader) from `first`, with the bound program's task and mesh
/// shaders. A draw like the others: it opens and joins render passes the same way, and the replay draws it with
/// `vkCmdDrawMeshTasksEXT` (`vka_draw.c`). The signature is that of the game's calls (switch2mac `hle_nvn.c`, MIT: x1 = 0, x2 =
/// workgroups in Mario Kart World).
unsafe extern "C" fn draw_mesh_tasks(c: &mut PnNvnCommandBuffer, first: c_int, count: c_int) {
    draw_mesh(c, first, count, 0);
}

/// The GPU reads the group counts (x, y, z) at `ind`. The 3D and multi-draw forms are not implemented.
unsafe extern "C" fn draw_mesh_tasks_indirect(c: &mut PnNvnCommandBuffer, ind: u64) {
    draw_mesh(c, 0, 0, ind);
}

/// The bytes of a push constant block (`DMSH_PUSH_SIZE`).
pub const PN_NVN_PUSH_BLOCK: u64 = 0x100;

/// The bytes form a constant block of the graphics stages or of compute, which their shaders read as c[24] (`DMSH_PUSH_BANK`; NVN2
/// compute's own c0 layout starts with them, which the translator maps there). Donkey Kong Bananza's upscaler pushes
/// (1 / w, 1 / h, w, h) of its target for its graphics passes, and two integer rectangles (source, destination) for its compute
/// network. `word` was only ever seen 0.
#[inline(always)]
unsafe fn push_constants(
    c: &mut PnNvnCommandBuffer,
    compute: bool,
    word: u64,
    offset: u64,
    size: u64,
    data: *const u8,
) {
    if word != 0 {
        log_first!(
            1,
            "[RED] push constants with the word before the offset {}: its meaning is not known",
            Hex(word)
        );
    }
    if offset.wrapping_add(size) > PN_NVN_PUSH_BLOCK || size > PN_NVN_PUSH_BLOCK || data.is_null() {
        log_first!(
            8,
            "[RED] push constants at {} + {}: beyond the host's {PN_NVN_PUSH_BLOCK:#x}-byte block, dropped",
            Hex(offset),
            Hex(size)
        );
        return;
    }
    let own = size_of::<PPushConst>();
    let at = start(c, OP_PUSH_CONST, own + size as usize);
    // SAFETY: room for the fields and the data; the game gives `size` bytes.
    unsafe {
        at.cast::<[u16; 2]>().write([compute.into(), offset as u16]);
        at.add(4).cast::<u32>().write(size as u32);
        let to = at.add(own);
        to.copy_from_nonoverlapping(data, size as usize);
    }
}

unsafe extern "C" fn push_graphics_constants(
    c: &mut PnNvnCommandBuffer,
    word: u64,
    offset: u64,
    size: u64,
    data: *const u8,
) {
    // SAFETY: the game gives `size` bytes.
    unsafe { push_constants(c, false, word, offset, size, data) }
}

unsafe extern "C" fn push_compute_constants(
    c: &mut PnNvnCommandBuffer,
    word: u64,
    offset: u64,
    size: u64,
    data: *const u8,
) {
    // SAFETY: the game gives `size` bytes.
    unsafe { push_constants(c, true, word, offset, size, data) }
}

/// Modes Donkey Kong Bananza sets on every command buffer it begins: they tune how the GPU's front end runs the commands (whether
/// compute may overlap the next work, how geometry is processed, how commands are recorded), not what they produce. The host
/// replays every command in order, so none changes its result. Open: what the values select on the console.
unsafe extern "C" fn set_recording_mode(_: &mut PnNvnCommandBuffer, mode: c_int) {
    log_first!(
        1,
        "[nvn] nvnCommandBufferSetRecordingMode {mode}: the host records every command buffer alike"
    );
}

/// As [`set_recording_mode`].
unsafe extern "C" fn set_geometry_processing_mode(_: &mut PnNvnCommandBuffer, mode: c_int) {
    log_first!(
        1,
        "[nvn] nvnCommandBufferSetGeometryProcessingMode {mode}: no effect on Metal"
    );
}

/// As [`set_recording_mode`].
unsafe extern "C" fn set_compute_overlap_mode(_: &mut PnNvnCommandBuffer, mode: c_int) {
    log_first!(
        1,
        "[nvn] nvnCommandBufferSetComputeOverlapMode {mode}: the host runs compute in submission order"
    );
}

/// The stencil test that ZCull's stencil cull assumes (a function, then its reference and mask): a hint for culling ahead of the
/// real test, which the draws' depth-stencil state still makes. The host does no ZCull (Donkey Kong Bananza: `EQUAL`, 0xff).
extern "C" fn set_stencil_cull_criteria(_: &mut PnNvnCommandBuffer, _func: c_int, _ref: c_int) {}

/// Hints for compressing depth (32-bit float; Fire Emblem Fortune's Weave) and colour: the host's targets keep their own.
extern "C" fn compression_enable(_: &mut PnNvnCommandBuffer, _enable: u32) {}

/// As [`compression_enable`].
extern "C" fn compression_thresholds(
    _: &mut PnNvnCommandBuffer,
    _class: c_int,
    _thresholds: *const c_int,
) {
}

/// What a DLSS network is built with. A Switch 2 game calls DLSS through NVN itself (Fire Emblem Fortune's Weave's
/// `gfxa::TaskDLSS`: main+0x1913b48 makes the network, main+0xb70f00 evaluates it): a neural network on NVIDIA's GPU, with no
/// counterpart here. The replay draws a stand-in from the same things: colour, depth, motion vectors at the input's size, the
/// jitter and a history reset (rt-vk-backend `exec/upscale.rs`).
///
/// Packed in place: the game's builder is 0x108 bytes of its stack frame, a network 0x800. The network's texture IDs and storage
/// are the driver's own needs, which the stand-in does not have, so they are taken and dropped.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Dlss {
    width: i32,
    height: i32,
    method: i32,
    preset: i32,
    flags: u32,
}

impl Dlss {
    /// The output is this many times the input, by the method (from the game's choice at main+0x1913c24: output / input of 2 and
    /// under is 0, 3 is 1, 1 is 2).
    fn factor(&self) -> i32 {
        match self.method {
            1 => 3,
            2 => 1,
            _ => 2,
        }
    }
}

unsafe extern "C" fn builder_set_defaults(b: &mut Dlss) {
    *b = Dlss::default();
}

unsafe extern "C" fn builder_set_output_resolution(b: &mut Dlss, w: c_int, h: c_int) {
    (b.width, b.height) = (w, h);
}

unsafe extern "C" fn builder_set_method(b: &mut Dlss, method: c_int) {
    b.method = method;
}

unsafe extern "C" fn builder_set_preset(b: &mut Dlss, preset: c_int) {
    b.preset = preset;
}

unsafe extern "C" fn builder_set_flags(b: &mut Dlss, flags: u32) {
    b.flags = flags;
}

extern "C" fn builder_set_device(_: &mut Dlss, _device: *const c_void) {}

extern "C" fn builder_set_max_evaluation_entries(_: &mut Dlss, _n: c_int) {}

extern "C" fn builder_set_texture_ids(
    _: &mut Dlss,
    _pool: *const c_void,
    _ids: *const c_int,
    _n: c_int,
) {
}

extern "C" fn builder_set_storage(_: &mut Dlss, _at: *mut c_void, _size: usize) {}

/// The stand-in keeps its memory on the host's side: a page, for a game that allocates what it is told.
extern "C" fn builder_get_storage_size(_: &Dlss) -> usize {
    0x1000
}

/// The order is NGX's `NGX_DLSS_GET_OPTIMAL_SETTINGS`: the optimal, largest and smallest input, the sharpness (the game stores them
/// so at main+0x1913cfc). One input size per method: no dynamic range.
unsafe extern "C" fn builder_get_optimal_settings(
    b: &Dlss,
    width: Option<&mut c_int>,
    height: Option<&mut c_int>,
    most_width: Option<&mut c_int>,
    most_height: Option<&mut c_int>,
    least_width: Option<&mut c_int>,
    least_height: Option<&mut c_int>,
    sharpness: Option<&mut f32>,
) -> u8 {
    let by = b.factor();
    let (w, h) = ((b.width + by - 1) / by, (b.height + by - 1) / by);
    for (to, size) in [
        (width, w),
        (height, h),
        (most_width, w),
        (most_height, h),
        (least_width, w),
        (least_height, h),
    ] {
        if let Some(to) = to {
            *to = size;
        }
    }
    if let Some(sharpness) = sharpness {
        *sharpness = 0.0;
    }
    1
}

/// The network keeps what it was built with.
unsafe extern "C" fn network_initialize(network: &mut Dlss, b: &Dlss) -> u8 {
    *network = *b;
    log(format_args!(
        "[nvn] DLSS network {}x{}, method {} (input 1/{}), preset {}, flags {}: the Vulkan stand-in draws it (rt-vk-backend exec/upscale.rs)",
        b.width,
        b.height,
        b.method,
        b.factor(),
        b.preset,
        Hex(b.flags.into())
    ));
    1
}

extern "C" fn network_finalize(_: &mut Dlss) {}

/// Star Fox calls this once at start with 768x432, the size of its 3D targets. The replay takes the input's size from each
/// evaluation's parameters and the output's from its texture, so the network keeps nothing of it.
unsafe extern "C" fn network_resize(_: &mut Dlss, w: c_int, h: c_int) -> u8 {
    log_first!(
        1,
        "[nvn] DLSS network resized to {w}x{h} (each evaluation's own sizes are used)"
    );
    1
}

/// One evaluation's parameters, no more than the driver's own, which keeps the same for its getters.
#[repr(C)]
struct Parameters {
    /// By `DLSS_*`, as the bases.
    textures: [*const PnNvnTexture; DLSS_TEXTURES as usize],
    width: i32,
    height: i32,
    bases: [[i32; 2]; DLSS_TEXTURES as usize],
    motion_scale: [f32; 2],
    jitter: [f32; 2],
    pre_exposure: f32,
    reset: u32,
}

unsafe extern "C" fn parameters_set_defaults(p: &mut Parameters) {
    *p = Parameters {
        textures: [std::ptr::null(); DLSS_TEXTURES as usize],
        width: 0,
        height: 0,
        bases: [[0; 2]; DLSS_TEXTURES as usize],
        motion_scale: [1.0; 2],
        jitter: [0.0; 2],
        pre_exposure: 1.0,
        reset: 0,
    };
}

unsafe extern "C" fn set_texture<const K: usize>(
    p: &mut Parameters,
    texture: *const PnNvnTexture,
    view: *const c_void,
) {
    p.textures[K] = texture;
    if !view.is_null() {
        // One line for all of them.
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Ordering::Relaxed) {
            log(format_args!(
                "[nvn] [RED] DLSS parameter {K} given a texture view: the whole texture is used"
            ));
        }
    }
}

unsafe extern "C" fn set_base<const K: usize>(p: &mut Parameters, x: c_int, y: c_int) {
    p.bases[K] = [x, y];
}

unsafe extern "C" fn set_input_size(p: &mut Parameters, w: c_int, h: c_int) {
    (p.width, p.height) = (w, h);
}

unsafe extern "C" fn set_motion_scale(p: &mut Parameters, x: f32, y: f32) {
    p.motion_scale = [x, y];
}

unsafe extern "C" fn set_jitter(p: &mut Parameters, x: f32, y: f32) {
    p.jitter = [x, y];
}

unsafe extern "C" fn set_pre_exposure(p: &mut Parameters, exposure: f32) {
    p.pre_exposure = exposure;
}

unsafe extern "C" fn set_history_reset(p: &mut Parameters, reset: u32) {
    p.reset = reset & 0xff;
}

/// Which of the network's frames in flight: the replay runs them in order.
extern "C" fn set_evaluation_index(_: &mut Parameters, _i: c_int) {}

/// `nvnCommandBufferEvaluateDlss`: the parameters as they are now.
///
/// # Safety
/// As the game's call: a network and parameters initialized by this crate, whose textures are null or readable. `caller` is that
/// call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_rec_dlss(
    c: *mut PnNvnCommandBuffer,
    network: *const c_void,
    parameters: *const c_void,
    caller: u64,
) {
    const N: usize = DLSS_TEXTURES as usize;
    // SAFETY: the caller's contract.
    unsafe {
        let (net, p) = (&*network.cast::<Dlss>(), &*parameters.cast::<Parameters>());
        let (r, copies) = record_with::<PDlss>(&mut *c, OP_DLSS, N);
        for k in 0..N {
            r.tex[k] = copied(copies, k, p.textures[k], caller);
        }
        r.base = p.bases;
        r.net = network.addr() as u64;
        (r.iw, r.ih, r.ow, r.oh) = (p.width, p.height, net.width, net.height);
        (r.flags, r.mv, r.jitter) = (net.flags, p.motion_scale, p.jitter);
        (r.pre_exposure, r.reset) = (p.pre_exposure, (p.reset != 0).into());
    }
}

pub(super) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnCommandBufferDrawMeshTasks" => draw_mesh_tasks,
    c"nvnCommandBufferDrawMeshTasksIndirect" => draw_mesh_tasks_indirect,
    c"nvnCommandBufferPushGraphicsConstants" => push_graphics_constants,
    c"nvnCommandBufferPushComputeConstants" => push_compute_constants,
    c"nvnCommandBufferSetRecordingMode" => set_recording_mode,
    c"nvnCommandBufferSetGeometryProcessingMode" => set_geometry_processing_mode,
    c"nvnCommandBufferSetComputeOverlapMode" => set_compute_overlap_mode,
    c"nvnCommandBufferSetStencilCullCriteria" => set_stencil_cull_criteria,
    c"nvnCommandBufferSetZCullZF32CompressionEnable" => compression_enable,
    c"nvnCommandBufferSetColorReductionEnable" => compression_enable,
    c"nvnCommandBufferSetColorReductionThresholds" => compression_thresholds,
    c"nvnDlssNetworkBuilderSetDefaults" => builder_set_defaults,
    c"nvnDlssNetworkBuilderSetDevice" => builder_set_device,
    c"nvnDlssNetworkBuilderSetOutputResolution" => builder_set_output_resolution,
    c"nvnDlssNetworkBuilderSetMethod" => builder_set_method,
    c"nvnDlssNetworkBuilderSetPreset" => builder_set_preset,
    c"nvnDlssNetworkBuilderSetFlags" => builder_set_flags,
    c"nvnDlssNetworkBuilderSetMaxEvaluationEntries" => builder_set_max_evaluation_entries,
    c"nvnDlssNetworkBuilderSetTextureIDs" => builder_set_texture_ids,
    c"nvnDlssNetworkBuilderSetStorage" => builder_set_storage,
    c"nvnDlssNetworkBuilderGetStorageSize" => builder_get_storage_size,
    c"nvnDlssNetworkBuilderGetOptimalSettings" => builder_get_optimal_settings,
    c"nvnDlssNetworkInitialize" => network_initialize,
    c"nvnDlssNetworkFinalize" => network_finalize,
    c"nvnDlssNetworkResize" => network_resize,
    c"nvnDlssParametersSetDefaults" => parameters_set_defaults,
    c"nvnDlssParametersSetInputColor" => set_texture::<{ DLSS_COLOR as usize }>,
    c"nvnDlssParametersSetDepth" => set_texture::<{ DLSS_DEPTH as usize }>,
    c"nvnDlssParametersSetMotionVectors" => set_texture::<{ DLSS_MOTION as usize }>,
    c"nvnDlssParametersSetOutputColor" => set_texture::<{ DLSS_OUTPUT as usize }>,
    c"nvnDlssParametersSetBiasCurrentColorMask" => set_texture::<{ DLSS_BIAS as usize }>,
    c"nvnDlssParametersSetExposureTexture" => set_texture::<{ DLSS_EXPOSURE as usize }>,
    c"nvnDlssParametersSetInputSubrectangleSize" => set_input_size,
    c"nvnDlssParametersSetInputColorSubrectangleBase" => set_base::<{ DLSS_COLOR as usize }>,
    c"nvnDlssParametersSetDepthSubrectangleBase" => set_base::<{ DLSS_DEPTH as usize }>,
    c"nvnDlssParametersSetMotionVectorSubrectangleBase" => set_base::<{ DLSS_MOTION as usize }>,
    c"nvnDlssParametersSetOutputSubrectangleBase" => set_base::<{ DLSS_OUTPUT as usize }>,
    c"nvnDlssParametersSetBiasCurrentColorSubrectangleBase" => set_base::<{ DLSS_BIAS as usize }>,
    c"nvnDlssParametersSetMotionVectorScale" => set_motion_scale,
    c"nvnDlssParametersSetJitterOffset" => set_jitter,
    c"nvnDlssParametersSetPreExposure" => set_pre_exposure,
    c"nvnDlssParametersSetHistoryReset" => set_history_reset,
    c"nvnDlssParametersSetEvaluationIndex" => set_evaluation_index,
};
