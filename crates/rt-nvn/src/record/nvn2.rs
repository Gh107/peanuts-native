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

/// The most draws made of one multi-draw (matches `draws::MULTI_DRAWS`).
const MULTI_DRAWS: c_int = 1024;

/// Default indirect record strides in bytes: 1D `{count, first}` and 3D `{x, y, z}`.
const MESH_INDIRECT_STRIDE: i64 = 8;
const MESH_INDIRECT_3D_STRIDE: i64 = 12;

/// `PDraw::instances` marker on an indirect mesh draw (`prim == MESH`, `ind != 0`) indicating a 3D `{x, y, z}` record
/// instead of a 1D `{count, first}` record (matches `PN_VKB_MESH_IND_3D` in `rt-vk-backend`).
const MESH_INDIRECT_3D: c_int = 3;

/// Whether the game has recorded a mesh draw yet.
static MESHES: AtomicBool = AtomicBool::new(false);

/// Whether a mesh draw is recorded: the replay does not look ahead for one before (`rt-rendergraph`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_rec_meshes() -> bool {
    MESHES.load(Ordering::Acquire)
}

fn mark_meshes() {
    if !MESHES.load(Ordering::Relaxed) {
        MESHES.store(true, Ordering::Release);
    }
}

fn draw_mesh(c: &mut PnNvnCommandBuffer, first: c_int, count: c_int, ind: u64) {
    mark_meshes();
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

fn draw_mesh_3d(
    c: &mut PnNvnCommandBuffer,
    first_x: c_int,
    count_x: c_int,
    count_y: c_int,
    count_z: c_int,
) {
    mark_meshes();
    let (instances, base_instance) = if count_y == 1 && count_z == 1 {
        (1, 0)
    } else {
        (count_y, count_z)
    };
    draw(
        c,
        PDraw {
            prim: MESH,
            first: first_x,
            count: count_x,
            instances,
            base_instance,
            ..PLAIN
        },
    );
}

fn draw_mesh_ind_3d(c: &mut PnNvnCommandBuffer, ind: u64) {
    mark_meshes();
    draw(
        c,
        PDraw {
            prim: MESH,
            instances: MESH_INDIRECT_3D,
            ind,
            ..PLAIN
        },
    );
}

fn multi_draw_cap(count: c_int, kind: &str) -> c_int {
    if count > MULTI_DRAWS {
        log_first!(
            1,
            "[nvn] [RED] {kind} of {count} draws: only the first {MULTI_DRAWS} are recorded"
        );
    }
    count.min(MULTI_DRAWS)
}

fn effective_stride(stride: i64, default: i64, kind: &str) -> Option<u64> {
    if stride < 0 {
        log_first!(
            1,
            "[nvn] [RED] {kind}: negative stride {stride}, draw dropped"
        );
        return None;
    }
    Some((if stride == 0 { default } else { stride }) as u64)
}

fn draw_mesh_indirect_count(
    c: &mut PnNvnCommandBuffer,
    indirect: u64,
    parameter: u64,
    max_count: c_int,
    stride: i64,
    is_3d: bool,
    kind: &str,
) {
    if max_count <= 0 {
        return;
    }
    if parameter == 0 {
        log_first!(
            1,
            "[nvn] [RED] {kind}: null parameter address, draw dropped"
        );
        return;
    }
    let (default_stride, instances) = if is_3d {
        (MESH_INDIRECT_3D_STRIDE, MESH_INDIRECT_3D)
    } else {
        (MESH_INDIRECT_STRIDE, 1)
    };
    let Some(step) = effective_stride(stride, default_stride, kind) else {
        return;
    };
    let n = multi_draw_cap(max_count, kind);
    // `vka_draw.c` checks `mdi_cnt` on the CPU before `if (mesh)` when `mdi_n == 0` and `mdi_stride == 0`.
    mark_meshes();
    for mdi_i in 0..n {
        draw(
            c,
            PDraw {
                prim: MESH,
                instances,
                ind: indirect.wrapping_add((mdi_i as u64).wrapping_mul(step)),
                mdi_cnt: parameter,
                mdi_i,
                mdi_n: 0,
                mdi_stride: 0,
                ..PLAIN
            },
        );
    }
}

/// `count` task workgroups (mesh workgroups if the program has no task shader) from `first`, with the bound program's task and mesh
/// shaders. A draw like the others: it opens and joins render passes the same way, and the replay draws it with
/// `vkCmdDrawMeshTasksEXT` (`vka_draw.c`). The signature is that of the game's calls (switch2mac `hle_nvn.c`, MIT: x1 = 0, x2 =
/// workgroups in Mario Kart World).
unsafe extern "C" fn draw_mesh_tasks(c: &mut PnNvnCommandBuffer, first: c_int, count: c_int) {
    draw_mesh(c, first, count, 0);
}

/// 3D mesh task draw (inferred signature generalizing `DrawMeshTasks(first, count)` to 3D; `nvn_protos.h` carries only the name).
/// Encodes `count_x` in `PDraw::count`, and `count_y` / `count_z` in the unused `instances` / `base_instance` slots
/// (when either exceeds 1). `first_y` / `first_z` are not carried by Vulkan's `vkCmdDrawMeshTasksEXT`.
unsafe extern "C" fn draw_mesh_tasks_3d(
    c: &mut PnNvnCommandBuffer,
    first_x: c_int,
    first_y: c_int,
    first_z: c_int,
    count_x: c_int,
    count_y: c_int,
    count_z: c_int,
) {
    if count_x <= 0 || count_y <= 0 || count_z <= 0 {
        return;
    }
    if first_y != 0 || first_z != 0 {
        log_first!(
            1,
            "[nvn] [RED] nvnCommandBufferDrawMeshTasks3D: non-zero first_y={first_y}/first_z={first_z} not applied (Vulkan has no first-workgroup offset)"
        );
    }
    draw_mesh_3d(c, first_x, count_x, count_y, count_z);
}

/// The GPU reads the 1D record `{count, first}` at `ind`. See [`draw_mesh_tasks_3d_indirect`] and the multi-draw forms below.
unsafe extern "C" fn draw_mesh_tasks_indirect(c: &mut PnNvnCommandBuffer, ind: u64) {
    draw_mesh(c, 0, 0, ind);
}

/// The GPU reads a 3D `{x, y, z}` indirect record at `ind`. Marked with `MESH_INDIRECT_3D` so `rt-vk-backend exec/meshes.rs`
/// copies all 12 bytes into the Vulkan indirect scratch buffer.
unsafe extern "C" fn draw_mesh_tasks_3d_indirect(c: &mut PnNvnCommandBuffer, ind: u64) {
    draw_mesh_ind_3d(c, ind);
}

unsafe extern "C" fn multi_draw_mesh_tasks_indirect(
    c: &mut PnNvnCommandBuffer,
    indirect: u64,
    count: c_int,
    stride: i64,
) {
    if count <= 0 {
        return;
    }
    let Some(step) = effective_stride(
        stride,
        MESH_INDIRECT_STRIDE,
        "nvnCommandBufferMultiDrawMeshTasksIndirect",
    ) else {
        return;
    };
    let n = multi_draw_cap(count, "nvnCommandBufferMultiDrawMeshTasksIndirect");
    for i in 0..n {
        draw_mesh(
            c,
            0,
            0,
            indirect.wrapping_add((i as u64).wrapping_mul(step)),
        );
    }
}

unsafe extern "C" fn multi_draw_mesh_tasks_indirect_count(
    c: &mut PnNvnCommandBuffer,
    indirect: u64,
    parameter: u64,
    max_count: c_int,
    stride: i64,
) {
    draw_mesh_indirect_count(
        c,
        indirect,
        parameter,
        max_count,
        stride,
        false,
        "nvnCommandBufferMultiDrawMeshTasksIndirectCount",
    );
}

unsafe extern "C" fn multi_draw_mesh_tasks_3d_indirect(
    c: &mut PnNvnCommandBuffer,
    indirect: u64,
    count: c_int,
    stride: i64,
) {
    if count <= 0 {
        return;
    }
    let Some(step) = effective_stride(
        stride,
        MESH_INDIRECT_3D_STRIDE,
        "nvnCommandBufferMultiDrawMeshTasks3DIndirect",
    ) else {
        return;
    };
    let n = multi_draw_cap(count, "nvnCommandBufferMultiDrawMeshTasks3DIndirect");
    for i in 0..n {
        draw_mesh_ind_3d(c, indirect.wrapping_add((i as u64).wrapping_mul(step)));
    }
}

unsafe extern "C" fn multi_draw_mesh_tasks_3d_indirect_count(
    c: &mut PnNvnCommandBuffer,
    indirect: u64,
    parameter: u64,
    max_count: c_int,
    stride: i64,
) {
    draw_mesh_indirect_count(
        c,
        indirect,
        parameter,
        max_count,
        stride,
        true,
        "nvnCommandBufferMultiDrawMeshTasks3DIndirectCount",
    );
}

/// The bytes of a push constant block (`DMSH_PUSH_SIZE`).
pub const PN_NVN_PUSH_BLOCK: u64 = 0x100;
/// NVN2 graphics push-constant block count (block 0 shared, blocks 1..5 per stage).
pub const PN_NVN_GFX_BLOCKS: u64 = 6;
/// NVN2 compute push-constant block count.
pub const PN_NVN_CS_BLOCKS: u64 = 2;

/// Bit in `PPushConst::compute` indicating `data[0..8]` holds a little-endian `u64` source address resolved at replay time
/// instead of inline constant bytes (matches `PN_VKB_PUSH_CONST_DEFERRED` in `rt-vk-backend`).
pub const PN_NVN_PUSH_DEFERRED: u16 = 0x8000;

/// True when `(block, offset, size)` fits inside a single NVN2 push-constant block for graphics or compute.
#[inline]
pub const fn push_range_valid(compute: bool, block: u64, offset: u64, size: u64) -> bool {
    let blocks = if compute {
        PN_NVN_CS_BLOCKS
    } else {
        PN_NVN_GFX_BLOCKS
    };
    block < blocks && offset <= PN_NVN_PUSH_BLOCK && size <= PN_NVN_PUSH_BLOCK - offset
}

/// Flattens `(block, offset)` into the packed c[24] byte offset.
#[inline]
pub const fn push_flat_offset(block: u64, offset: u64) -> u16 {
    (block * PN_NVN_PUSH_BLOCK + offset) as u16
}

/// Records an NVN2 push-constant update across the shared block (0) and per-stage blocks (1..5 for graphics, 0..1 for compute),
/// packed into c[24] (`DMSH_PUSH_BANK`). Partial updates must stay within the selected block.
#[inline(always)]
unsafe fn push_constants(
    c: &mut PnNvnCommandBuffer,
    compute: bool,
    block: u64,
    offset: u64,
    size: u64,
    data: *const u8,
) {
    if !push_range_valid(compute, block, offset, size) || data.is_null() {
        log_first!(
            8,
            "[RED] invalid push constants block {block} at {} + {}: dropped",
            Hex(offset),
            Hex(size)
        );
        return;
    }
    if size == 0 {
        return;
    }
    let flat = push_flat_offset(block, offset);
    let own = size_of::<PPushConst>();
    let at = start(c, OP_PUSH_CONST, own + size as usize);
    // SAFETY: room for the fields and the data; the game gives `size` bytes.
    unsafe {
        at.cast::<[u16; 2]>().write([compute.into(), flat]);
        at.add(4).cast::<u32>().write(size as u32);
        let to = at.add(own);
        to.copy_from_nonoverlapping(data, size as usize);
    }
}

unsafe extern "C" fn push_graphics_constants(
    c: &mut PnNvnCommandBuffer,
    block: u64,
    offset: u64,
    size: u64,
    data: *const u8,
) {
    // SAFETY: the game gives `size` bytes.
    unsafe { push_constants(c, false, block, offset, size, data) }
}

unsafe extern "C" fn push_compute_constants(
    c: &mut PnNvnCommandBuffer,
    block: u64,
    offset: u64,
    size: u64,
    data: *const u8,
) {
    // SAFETY: the game gives `size` bytes.
    unsafe { push_constants(c, true, block, offset, size, data) }
}

/// Records a deferred push-constant reference: stores the source address (`u64` LE) in `PPushConst::data[0..8]` with
/// [`PN_NVN_PUSH_DEFERRED`] set in `PPushConst::compute`, without dereferencing `data` at record time. Replay resolves the
/// bytes via `vka_cpu_read_gpu` (GPU VA) or fault-safe `plat_mem_read` (host pointer) in `rt-vk-backend`.
fn push_constants_deferred(
    c: &mut PnNvnCommandBuffer,
    compute: bool,
    block: u64,
    offset: u64,
    size: u64,
    data: *const u8,
) {
    if !push_range_valid(compute, block, offset, size) || data.is_null() {
        log_first!(
            8,
            "[RED] invalid push constants block {block} at {} + {}: dropped",
            Hex(offset),
            Hex(size)
        );
        return;
    }
    if size == 0 {
        return;
    }
    let flat = push_flat_offset(block, offset);
    let own = size_of::<PPushConst>();
    let at = start(c, OP_PUSH_CONST, own + size_of::<u64>());
    let addr = (data.addr() as u64).to_le_bytes();
    // SAFETY: room for `PPushConst` and the 8-byte source address.
    unsafe {
        at.cast::<[u16; 2]>()
            .write([u16::from(compute) | PN_NVN_PUSH_DEFERRED, flat]);
        at.add(4).cast::<u32>().write(size as u32);
        at.add(own)
            .copy_from_nonoverlapping(addr.as_ptr(), addr.len());
    }
}

/// Deferred graphics push constants: records `data` (host pointer or GPU virtual address) for replay-time resolution so
/// mutations between record and submit are observed and raw GPU addresses never fault during recording.
unsafe extern "C" fn push_graphics_constants_deferred(
    c: &mut PnNvnCommandBuffer,
    block: u64,
    offset: u64,
    size: u64,
    data: *const u8,
) {
    push_constants_deferred(c, false, block, offset, size, data);
}

/// Deferred compute push constants; see [`push_graphics_constants_deferred`].
unsafe extern "C" fn push_compute_constants_deferred(
    c: &mut PnNvnCommandBuffer,
    block: u64,
    offset: u64,
    size: u64,
    data: *const u8,
) {
    push_constants_deferred(c, true, block, offset, size, data);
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
        "[nvn] nvnCommandBufferSetGeometryProcessingMode {mode}: the host processes geometry in submission order"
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

/// Maximum number of texture IDs kept inline inside [`Dlss`] (builder object is `0x108` bytes).
const DLSS_MAX_TEXTURE_IDS: usize = 32;

/// What a DLSS network is built with. A Switch 2 game calls DLSS through NVN itself (Fire Emblem Fortune's Weave's
/// `gfxa::TaskDLSS`: main+0x1913b48 makes the network, main+0xb70f00 evaluates it): a neural network on NVIDIA's GPU, with no
/// counterpart here. The replay draws a stand-in from the same things: colour, depth, motion vectors at the input's size, the
/// jitter and a history reset (rt-vk-backend `exec/upscale.rs`).
///
/// Packed in place: the game's builder is `0x108` bytes of its stack frame, a network `0x800`. The first 32 bytes preserve the
/// original 20-byte layout (`width..flags` + zeroed padding) for `old_c/record` parity; all additional getter fields sit at
/// offset >= 32.
#[repr(C)]
#[derive(Clone, Copy)]
struct Dlss {
    width: i32,
    height: i32,
    method: i32,
    preset: i32,
    flags: u32,
    _pad_legacy: [u32; 3],
    device: *const c_void,
    texture_pool: *const c_void,
    storage: *mut c_void,
    storage_size: usize,
    max_eval_entries: i32,
    texture_id_count: i32,
    texture_id_overflow: u8,
    _pad_tex: [u8; 3],
    texture_ids: [i32; DLSS_MAX_TEXTURE_IDS],
}

const _: () = assert!(size_of::<Dlss>() <= 0x108);
const _: () = assert!(std::mem::offset_of!(Dlss, device) >= 32);

impl Default for Dlss {
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            method: 0,
            preset: 0,
            flags: 0,
            _pad_legacy: [0; 3],
            device: std::ptr::null(),
            texture_pool: std::ptr::null(),
            storage: std::ptr::null_mut(),
            storage_size: 0,
            max_eval_entries: 0,
            texture_id_count: 0,
            texture_id_overflow: 0,
            _pad_tex: [0; 3],
            texture_ids: [0; DLSS_MAX_TEXTURE_IDS],
        }
    }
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

unsafe extern "C" fn builder_set_device(b: &mut Dlss, device: *const c_void) {
    b.device = device;
}

unsafe extern "C" fn builder_set_max_evaluation_entries(b: &mut Dlss, n: c_int) {
    b.max_eval_entries = n;
}

unsafe extern "C" fn builder_set_texture_ids(
    b: &mut Dlss,
    pool: *const c_void,
    ids: *const c_int,
    n: c_int,
) {
    b.texture_pool = pool;
    b.texture_ids = [0; DLSS_MAX_TEXTURE_IDS];
    if ids.is_null() || n <= 0 {
        b.texture_id_count = 0;
        b.texture_id_overflow = 0;
        return;
    }
    let count = n as usize;
    let kept = count.min(DLSS_MAX_TEXTURE_IDS);
    if count > DLSS_MAX_TEXTURE_IDS {
        log_first!(
            1,
            "[nvn] [RED] nvnDlssNetworkBuilderSetTextureIDs given {count} IDs: keeping first {DLSS_MAX_TEXTURE_IDS} inline"
        );
        b.texture_id_overflow = 1;
    } else {
        b.texture_id_overflow = 0;
    }
    // SAFETY: caller provides `n` readable ints when `ids` is non-null and `n > 0`.
    unsafe {
        std::ptr::copy_nonoverlapping(ids, b.texture_ids.as_mut_ptr(), kept);
    }
    b.texture_id_count = kept as c_int;
}

unsafe extern "C" fn builder_set_storage(b: &mut Dlss, at: *mut c_void, size: usize) {
    b.storage = at;
    b.storage_size = size;
}

extern "C" fn builder_get_device(b: &Dlss) -> *const c_void {
    b.device
}

extern "C" fn builder_get_flags(b: &Dlss) -> u32 {
    b.flags
}

extern "C" fn builder_get_max_evaluation_entries(b: &Dlss) -> c_int {
    b.max_eval_entries
}

extern "C" fn builder_get_memory(b: &Dlss) -> *mut c_void {
    b.storage
}

extern "C" fn builder_get_memory_size(b: &Dlss) -> usize {
    b.storage_size
}

extern "C" fn builder_get_method(b: &Dlss) -> c_int {
    b.method
}

unsafe extern "C" fn builder_get_output_resolution(
    b: &Dlss,
    width: Option<&mut c_int>,
    height: Option<&mut c_int>,
) {
    if let Some(width) = width {
        *width = b.width;
    }
    if let Some(height) = height {
        *height = b.height;
    }
}

extern "C" fn builder_get_preset(b: &Dlss) -> c_int {
    b.preset
}

/// Copies up to `max_count` stored texture IDs into `ids` and returns the count written (or the stored count when `ids` is null).
/// Logs `[RED]` once if more than [`DLSS_MAX_TEXTURE_IDS`] IDs were originally passed to `SetTextureIDs`.
unsafe extern "C" fn builder_get_texture_ids(b: &Dlss, ids: *mut c_int, max_count: c_int) -> c_int {
    if b.texture_id_overflow != 0 {
        log_first!(
            1,
            "[nvn] [RED] nvnDlssNetworkBuilderGetTextureIDs: builder truncated input to {DLSS_MAX_TEXTURE_IDS} inline IDs"
        );
    }
    let stored = b.texture_id_count.clamp(0, DLSS_MAX_TEXTURE_IDS as c_int) as usize;
    if ids.is_null() {
        return stored as c_int;
    }
    if max_count <= 0 {
        return 0;
    }
    let n = stored.min(max_count as usize);
    // SAFETY: caller provides room for `max_count` ints when `ids` is non-null.
    unsafe {
        std::ptr::copy_nonoverlapping(b.texture_ids.as_ptr(), ids, n);
    }
    n as c_int
}

extern "C" fn builder_get_texture_pool(b: &Dlss) -> *const c_void {
    b.texture_pool
}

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

/// One evaluation's parameters, no more than the driver's own (`0x100` bytes), which keeps the same for its getters.
/// `eval_index` sits after the original 128-byte layout so existing offsets stay intact for `old_c/record` parity.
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
    eval_index: i32,
}

const _: () = assert!(size_of::<Parameters>() <= 0x100);
const _: () = assert!(std::mem::offset_of!(Parameters, eval_index) == 128);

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
        eval_index: 0,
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

unsafe extern "C" fn get_base<const K: usize>(
    p: &Parameters,
    x: Option<&mut c_int>,
    y: Option<&mut c_int>,
) {
    if let Some(x) = x {
        *x = p.bases[K][0];
    }
    if let Some(y) = y {
        *y = p.bases[K][1];
    }
}

unsafe extern "C" fn set_input_size(p: &mut Parameters, w: c_int, h: c_int) {
    (p.width, p.height) = (w, h);
}

unsafe extern "C" fn get_input_size(p: &Parameters, w: Option<&mut c_int>, h: Option<&mut c_int>) {
    if let Some(w) = w {
        *w = p.width;
    }
    if let Some(h) = h {
        *h = p.height;
    }
}

unsafe extern "C" fn set_motion_scale(p: &mut Parameters, x: f32, y: f32) {
    p.motion_scale = [x, y];
}

unsafe extern "C" fn get_motion_scale(p: &Parameters, x: Option<&mut f32>, y: Option<&mut f32>) {
    if let Some(x) = x {
        *x = p.motion_scale[0];
    }
    if let Some(y) = y {
        *y = p.motion_scale[1];
    }
}

unsafe extern "C" fn set_jitter(p: &mut Parameters, x: f32, y: f32) {
    p.jitter = [x, y];
}

unsafe extern "C" fn get_jitter(p: &Parameters, x: Option<&mut f32>, y: Option<&mut f32>) {
    if let Some(x) = x {
        *x = p.jitter[0];
    }
    if let Some(y) = y {
        *y = p.jitter[1];
    }
}

unsafe extern "C" fn set_pre_exposure(p: &mut Parameters, exposure: f32) {
    p.pre_exposure = exposure;
}

extern "C" fn get_pre_exposure(p: &Parameters) -> f32 {
    p.pre_exposure
}

unsafe extern "C" fn set_history_reset(p: &mut Parameters, reset: u32) {
    p.reset = reset & 0xff;
}

extern "C" fn get_history_reset(p: &Parameters) -> u8 {
    u8::from(p.reset != 0)
}

/// Which of the network's frames in flight: the replay runs them in order.
unsafe extern "C" fn set_evaluation_index(p: &mut Parameters, i: c_int) {
    p.eval_index = i;
}

extern "C" fn get_evaluation_index(p: &Parameters) -> c_int {
    p.eval_index
}

/// Debug overlay setters: the host stand-in upscalers have no DLSS debug overlay, so these are safe no-ops.
extern "C" fn set_overlay_debug_layer(_: &mut Parameters, _mode: c_int) {}

extern "C" fn set_overlay_bool(_: &mut Parameters, _enable: u32) {}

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
    c"nvnCommandBufferDrawMeshTasks3D" => draw_mesh_tasks_3d,
    c"nvnCommandBufferDrawMeshTasksIndirect" => draw_mesh_tasks_indirect,
    c"nvnCommandBufferDrawMeshTasks3DIndirect" => draw_mesh_tasks_3d_indirect,
    c"nvnCommandBufferMultiDrawMeshTasksIndirect" => multi_draw_mesh_tasks_indirect,
    c"nvnCommandBufferMultiDrawMeshTasksIndirectCount" => multi_draw_mesh_tasks_indirect_count,
    c"nvnCommandBufferMultiDrawMeshTasks3DIndirect" => multi_draw_mesh_tasks_3d_indirect,
    c"nvnCommandBufferMultiDrawMeshTasks3DIndirectCount" => multi_draw_mesh_tasks_3d_indirect_count,
    c"nvnCommandBufferPushGraphicsConstants" => push_graphics_constants,
    c"nvnCommandBufferPushGraphicsConstantsDeferred" => push_graphics_constants_deferred,
    c"nvnCommandBufferPushComputeConstants" => push_compute_constants,
    c"nvnCommandBufferPushComputeConstantsDeferred" => push_compute_constants_deferred,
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
    c"nvnDlssNetworkBuilderGetDevice" => builder_get_device,
    c"nvnDlssNetworkBuilderGetFlags" => builder_get_flags,
    c"nvnDlssNetworkBuilderGetMaxEvaluationEntries" => builder_get_max_evaluation_entries,
    c"nvnDlssNetworkBuilderGetMemory" => builder_get_memory,
    c"nvnDlssNetworkBuilderGetMemorySize" => builder_get_memory_size,
    c"nvnDlssNetworkBuilderGetMethod" => builder_get_method,
    c"nvnDlssNetworkBuilderGetOptimalSettings" => builder_get_optimal_settings,
    c"nvnDlssNetworkBuilderGetOutputResolution" => builder_get_output_resolution,
    c"nvnDlssNetworkBuilderGetPreset" => builder_get_preset,
    c"nvnDlssNetworkBuilderGetStorageSize" => builder_get_storage_size,
    c"nvnDlssNetworkBuilderGetTextureIDs" => builder_get_texture_ids,
    c"nvnDlssNetworkBuilderGetTexturePool" => builder_get_texture_pool,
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
    c"nvnDlssParametersGetBiasCurrentColorSubrectangleBase" => get_base::<{ DLSS_BIAS as usize }>,
    c"nvnDlssParametersGetDepthSubrectangleBase" => get_base::<{ DLSS_DEPTH as usize }>,
    c"nvnDlssParametersGetEvaluationIndex" => get_evaluation_index,
    c"nvnDlssParametersGetHistoryReset" => get_history_reset,
    c"nvnDlssParametersGetInputColorSubrectangleBase" => get_base::<{ DLSS_COLOR as usize }>,
    c"nvnDlssParametersGetInputSubrectangleSize" => get_input_size,
    c"nvnDlssParametersGetJitterOffset" => get_jitter,
    c"nvnDlssParametersGetMotionVectorScale" => get_motion_scale,
    c"nvnDlssParametersGetMotionVectorSubrectangleBase" => get_base::<{ DLSS_MOTION as usize }>,
    c"nvnDlssParametersGetOutputSubrectangleBase" => get_base::<{ DLSS_OUTPUT as usize }>,
    c"nvnDlssParametersGetPreExposure" => get_pre_exposure,
    c"nvnDlssParametersSetOverlayDebugLayer" => set_overlay_debug_layer,
    c"nvnDlssParametersSetOverlayFullScreen" => set_overlay_bool,
    c"nvnDlssParametersSetOverlayJitterDebug" => set_overlay_bool,
    c"nvnDlssParametersSetOverlayShowNans" => set_overlay_bool,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_constant_blocks_validate_and_flatten() {
        // Graphics supports blocks 0..5.
        for block in 0..PN_NVN_GFX_BLOCKS {
            assert!(push_range_valid(false, block, 0, PN_NVN_PUSH_BLOCK));
            assert!(push_range_valid(false, block, 0xf0, 0x10));
            assert!(!push_range_valid(false, block, 0xf0, 0x11));
            assert_eq!(
                push_flat_offset(block, 0x20),
                (block * PN_NVN_PUSH_BLOCK + 0x20) as u16
            );
        }
        assert!(!push_range_valid(false, PN_NVN_GFX_BLOCKS, 0, 4));
        // Compute supports blocks 0..1.
        for block in 0..PN_NVN_CS_BLOCKS {
            assert!(push_range_valid(true, block, 0, PN_NVN_PUSH_BLOCK));
            assert_eq!(
                push_flat_offset(block, 0x10),
                (block * PN_NVN_PUSH_BLOCK + 0x10) as u16
            );
        }
        assert!(!push_range_valid(true, PN_NVN_CS_BLOCKS, 0, 4));
        // Overflow guards.
        assert!(!push_range_valid(false, 0, PN_NVN_PUSH_BLOCK + 1, 0));
        assert!(!push_range_valid(false, 0, 0x80, u64::MAX));
    }
}
