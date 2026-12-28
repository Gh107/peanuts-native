// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The state a command sets by value.

use super::{Named, PnNvnImpl, PnNvnRecSwitch, host, implementations, log_first, named, on};
use super::{record, start};
use crate::desc_pools::pn_nvn_dp_base;
use rt_config::log::{Hex, log};
use rt_ir::objects::PnNvnCommandBuffer;
use rt_ir::*;
use std::ffi::{c_int, c_void};
use std::ptr;

/// `first` and `n` inside NVN's 16 viewports. The replay checks it again (`nvn_vprange.h`): a record lies in the game's own
/// memory, which the game may overwrite.
fn viewports_ok(first: c_int, n: c_int) -> bool {
    (0..=16).contains(&first) && (0..=16 - first).contains(&n)
}

/// x, y, width and height of each: a record has the near and far too, which `SetDepthRange` gives.
unsafe extern "C" fn set_viewports(
    c: &mut PnNvnCommandBuffer,
    first: c_int,
    n: c_int,
    v: *const [f32; 4],
) {
    if !viewports_ok(first, n) {
        return log(format_args!("[RED] SetViewports first={first} n={n}"));
    }
    let r = record::<PViewports>(c, OP_VIEWPORTS);
    (r.first, r.n) = (first, n);
    for (i, to) in r.v.iter_mut().take(n as usize).enumerate() {
        // SAFETY: the game gives `n`.
        let [x, y, w, h] = unsafe { v.add(i).read_unaligned() };
        *to = [x, y, w, h, 0.0, 0.0];
    }
}

unsafe extern "C" fn set_viewport(
    c: &mut PnNvnCommandBuffer,
    x: c_int,
    y: c_int,
    w: c_int,
    h: c_int,
) {
    // SAFETY: one viewport.
    unsafe { set_viewports(c, 0, 1, &[x, y, w, h].map(|v| v as f32)) }
}

/// Absolum (FNA3D's NVN driver) keeps the lower-left window origin and sets viewport 0's swizzle every frame (`NEGATIVE_Y`: clip
/// y negated, how a renderer with GL heritage flips its picture). Ignored, its whole picture came out upside down.
unsafe extern "C" fn set_viewport_swizzles(
    c: &mut PnNvnCommandBuffer,
    first: c_int,
    n: c_int,
    swizzles: *const [i32; 4],
) {
    if !viewports_ok(first, n) {
        return log(format_args!(
            "[RED] SetViewportSwizzles first={first} n={n}"
        ));
    }
    let r = record::<PVpSwizzle>(c, OP_VP_SWIZZLE);
    (r.first, r.n) = (first, n);
    for (i, to) in r.sw.iter_mut().take(n as usize).enumerate() {
        // SAFETY: the game gives `n`.
        let [x, y, z, w] = unsafe { swizzles.add(i).read_unaligned() };
        // Against the identity, which is 0 then.
        *to = [x, y ^ 2, z ^ 4, w ^ 6].map(|s| (s & 7) as u8);
    }
}

unsafe extern "C" fn set_scissor(
    c: &mut PnNvnCommandBuffer,
    x: c_int,
    y: c_int,
    w: c_int,
    h: c_int,
) {
    *record(c, OP_SCISSOR) = PScissor { x, y, w, h };
}

unsafe extern "C" fn set_scissors(
    c: &mut PnNvnCommandBuffer,
    first: c_int,
    n: c_int,
    r: *const [i32; 4],
) {
    if first == 0 && n >= 1 {
        // SAFETY: the game gives `n`.
        let [x, y, w, h] = unsafe { r.read_unaligned() };
        *record(c, OP_SCISSOR) = PScissor { x, y, w, h };
    }
    if first.wrapping_add(n) > 1 {
        log_first!(
            1,
            "[nvn] SetScissors first={first} n={n}: the host uses only index 0"
        );
    }
}

unsafe extern "C" fn set_depth_range(c: &mut PnNvnCommandBuffer, n: f32, f: f32) {
    *record(c, OP_DEPTH_RANGE) = PDepthRange { n, f };
}

unsafe extern "C" fn set_depth_ranges(
    c: &mut PnNvnCommandBuffer,
    first: c_int,
    n: c_int,
    r: *const [f32; 2],
) {
    if first == 0 && n >= 1 {
        // SAFETY: the game gives `n`.
        let [n, f] = unsafe { r.read_unaligned() };
        *record(c, OP_DEPTH_RANGE) = PDepthRange { n, f };
    }
    if first.wrapping_add(n) > 1 {
        log_first!(
            1,
            "[nvn] SetDepthRanges first={first} n={n}: the host uses only index 0"
        );
    }
}

/// Which of the three, and its value in its own field.
#[inline(always)]
fn stencil(c: &mut PnNvnCommandBuffer, face: c_int, which: c_int) -> &mut PStencil {
    let r = record::<PStencil>(c, OP_STENCIL);
    (r.face, r.which) = (face, which);
    r
}

unsafe extern "C" fn set_stencil_value_mask(c: &mut PnNvnCommandBuffer, face: c_int, mask: c_int) {
    stencil(c, face, 0).value_mask = mask;
}

unsafe extern "C" fn set_stencil_mask(c: &mut PnNvnCommandBuffer, face: c_int, mask: c_int) {
    stencil(c, face, 1).mask = mask;
}

unsafe extern "C" fn set_stencil_ref(c: &mut PnNvnCommandBuffer, face: c_int, value: c_int) {
    stencil(c, face, 2).r#ref = value;
}

unsafe extern "C" fn set_polygon_offset_clamp(
    c: &mut PnNvnCommandBuffer,
    factor: f32,
    units: f32,
    clamp: f32,
) {
    *record(c, OP_POLY_OFFSET) = PPolyOffset {
        factor,
        units,
        clamp,
    };
}

unsafe extern "C" fn set_blend_color(c: &mut PnNvnCommandBuffer, rgba: *const [f32; 4]) {
    // SAFETY: the game gives four.
    record::<PBlendColor>(c, OP_BLEND_COLOR).rgba = unsafe { rgba.read_unaligned() };
}

/// The reference of the alpha test.
unsafe extern "C" fn set_alpha_ref(c: &mut PnNvnCommandBuffer, value: f32) {
    record::<PAlphaRef>(c, OP_ALPHA_REF).r#ref = value;
}

/// Fire Emblem: Three Houses turns depth clamp on for its scenes; ignored, the ground right under its close-up battle cameras was
/// clipped away and the lighting pass painted the sky's fog colour there.
unsafe extern "C" fn set_depth_clamp(c: &mut PnNvnCommandBuffer, enable: u32) {
    record::<PDepthClamp>(c, OP_DEPTH_CLAMP).on = on(enable).into();
}

/// Draws then run their vertex stage only (with transform feedback, the capture), and rasterize nothing.
unsafe extern "C" fn set_rasterizer_discard(c: &mut PnNvnCommandBuffer, enable: u32) {
    record::<PRastDiscard>(c, OP_RAST_DISCARD).on = on(enable).into();
}

unsafe extern "C" fn set_primitive_restart(c: &mut PnNvnCommandBuffer, enable: u32, index: c_int) {
    let r = record::<PPrimRestart>(c, OP_PRIM_RESTART);
    (r.on, r.index) = (on(enable).into(), index as u32);
}

unsafe extern "C" fn set_patch_size(c: &mut PnNvnCommandBuffer, size: c_int) {
    record::<PPatchSize>(c, OP_PATCH_SIZE).size = size;
}

/// Tegra's hint for its tiled cache: for the replay to count, as a discard.
unsafe extern "C" fn set_tiled_cache_action(c: &mut PnNvnCommandBuffer, action: c_int) {
    record::<PTiledCache>(c, OP_TILED_CACHE).action = action;
}

unsafe extern "C" fn barrier(c: &mut PnNvnCommandBuffer, bits: c_int) {
    let at = start(c, OP_BARRIER, size_of::<PBarrier>());
    // SAFETY: room for the bits and the padding after them.
    unsafe { at.cast::<[i32; 2]>().write([bits, 0]) };
}

/// Later handles are resolved in the pool, and so are the ones a [`super::targets`] `DrawTexture` names.
unsafe extern "C" fn set_texture_pool(c: &mut PnNvnCommandBuffer, pool: *const c_void) {
    record::<PSetPool>(c, OP_SET_TEX_POOL).pool = pool.addr() as u64;
    // SAFETY: null is allowed.
    c.tex_base = unsafe { pn_nvn_dp_base(true, pool, ptr::null_mut()) };
}

unsafe extern "C" fn set_sampler_pool(c: &mut PnNvnCommandBuffer, pool: *const c_void) {
    record::<PSetPool>(c, OP_SET_SAMP_POOL).pool = pool.addr() as u64;
    // SAFETY: null is allowed.
    c.samp_base = unsafe { pn_nvn_dp_base(false, pool, ptr::null_mut()) };
}

fn render_condition() -> bool {
    (host().switch)(PnNvnRecSwitch::RenderCondition) != 0
}

/// With the profile's `render_cond` it is recorded and evaluated at replay; without, everything draws.
unsafe extern "C" fn set_render_enable(c: &mut PnNvnCommandBuffer, enable: u32) {
    if render_condition() {
        record::<PRenderCond>(c, OP_RENDER_COND).mode = if on(enable) { 2 } else { 3 };
    } else if !on(enable) {
        log_first!(
            1,
            "[nvn] [RED] SetRenderEnable(false): the host draws anyway for now"
        );
    }
}

/// As [`set_render_enable`].
unsafe extern "C" fn set_render_enable_conditional(
    c: &mut PnNvnCommandBuffer,
    mode: c_int,
    address: u64,
) {
    named(Named::Condition, address, 0);
    if render_condition() {
        let r = record::<PRenderCond>(c, OP_RENDER_COND);
        (r.mode, r.addr) = (mode & 1, address);
    } else {
        log_first!(
            1,
            "[nvn] [RED] SetRenderEnableConditional: the host draws anyway for now"
        );
    }
}

unsafe extern "C" fn set_line_width(_: &mut PnNvnCommandBuffer, width: f32) {
    if width != 1.0 {
        log_first!(
            1,
            "[nvn] SetLineWidth {width:.2}: Metal has only 1-pixel lines"
        );
    }
}

unsafe extern "C" fn set_point_size(_: &mut PnNvnCommandBuffer, _size: f32) {
    log_first!(
        1,
        "[nvn] SetPointSize: the point size comes from the shader"
    );
}

unsafe extern "C" fn set_sample_mask(_: &mut PnNvnCommandBuffer, mask: c_int) {
    if mask & 0xffff != 0xffff {
        log_first!(
            1,
            "[nvn] SetSampleMask {}: ignored by the host for now",
            Hex(u64::from(mask as u32))
        );
    }
}

unsafe extern "C" fn set_conservative_raster_enable(_: &mut PnNvnCommandBuffer, enable: u32) {
    if on(enable) {
        log_first!(
            1,
            "[nvn] SetConservativeRasterEnable on: ignored by the host for now"
        );
    }
}

unsafe extern "C" fn set_conservative_raster_dilate(_: &mut PnNvnCommandBuffer, dilate: f32) {
    if dilate != 0.0 {
        log_first!(
            1,
            "[nvn] SetConservativeRasterDilate {dilate}: ignored by the host for now"
        );
    }
}

unsafe extern "C" fn set_subpixel_precision_bias(
    _: &mut PnNvnCommandBuffer,
    x_bits: c_int,
    y_bits: c_int,
) {
    if x_bits != 0 || y_bits != 0 {
        log_first!(
            1,
            "[nvn] SetSubpixelPrecisionBias {x_bits},{y_bits}: ignored by the host for now"
        );
    }
}

/// On the Switch the bound depth target is decompressed in place so that it can be sampled (no public NVN text; from the name and
/// from Ys X: Nordics, which calls it about 2.6 times a second from the title on). The host keeps no compressed depth: a draw
/// that samples a depth target comes after the pass that wrote it by the replay's barriers. Before, a red "unimplemented" line
/// each call (2,045 in an 11-minute run).
unsafe extern "C" fn resolve_depth_buffer(_: &mut PnNvnCommandBuffer) {
    log_first!(
        1,
        "[nvn] ResolveDepthBuffer: nothing to resolve on the host (no compressed depth); later calls not logged"
    );
}

/// The host does no ZCull: there is no data of it to save or restore.
extern "C" fn zcull_data(_: &mut PnNvnCommandBuffer, _at: u64, _size: usize) {}

/// The size of the tiled cache's tiles, for which the host has nothing.
extern "C" fn set_tiled_cache_tile_size(_: &mut PnNvnCommandBuffer, _w: c_int, _h: c_int) {}

pub(super) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnCommandBufferSetViewport" => set_viewport,
    c"nvnCommandBufferSetViewports" => set_viewports,
    c"nvnCommandBufferSetViewportSwizzles" => set_viewport_swizzles,
    c"nvnCommandBufferSetScissor" => set_scissor,
    c"nvnCommandBufferSetScissors" => set_scissors,
    c"nvnCommandBufferSetDepthRange" => set_depth_range,
    c"nvnCommandBufferSetDepthRanges" => set_depth_ranges,
    c"nvnCommandBufferSetStencilValueMask" => set_stencil_value_mask,
    c"nvnCommandBufferSetStencilMask" => set_stencil_mask,
    c"nvnCommandBufferSetStencilRef" => set_stencil_ref,
    c"nvnCommandBufferSetPolygonOffsetClamp" => set_polygon_offset_clamp,
    c"nvnCommandBufferSetBlendColor" => set_blend_color,
    c"nvnCommandBufferSetAlphaRef" => set_alpha_ref,
    c"nvnCommandBufferSetDepthClamp" => set_depth_clamp,
    c"nvnCommandBufferSetRasterizerDiscard" => set_rasterizer_discard,
    c"nvnCommandBufferSetPrimitiveRestart" => set_primitive_restart,
    c"nvnCommandBufferSetPatchSize" => set_patch_size,
    c"nvnCommandBufferSetTiledCacheAction" => set_tiled_cache_action,
    c"nvnCommandBufferSetTiledCacheTileSize" => set_tiled_cache_tile_size,
    c"nvnCommandBufferBarrier" => barrier,
    c"nvnCommandBufferSetTexturePool" => set_texture_pool,
    c"nvnCommandBufferSetSamplerPool" => set_sampler_pool,
    c"nvnCommandBufferSetRenderEnable" => set_render_enable,
    c"nvnCommandBufferSetRenderEnableConditional" => set_render_enable_conditional,
    c"nvnCommandBufferSetLineWidth" => set_line_width,
    c"nvnCommandBufferSetPointSize" => set_point_size,
    c"nvnCommandBufferSetSampleMask" => set_sample_mask,
    c"nvnCommandBufferSetConservativeRasterEnable" => set_conservative_raster_enable,
    c"nvnCommandBufferSetConservativeRasterDilate" => set_conservative_raster_dilate,
    c"nvnCommandBufferSetSubpixelPrecisionBias" => set_subpixel_precision_bias,
    c"nvnCommandBufferResolveDepthBuffer" => resolve_depth_buffer,
    c"nvnCommandBufferSaveZCullData" => zcull_data,
    c"nvnCommandBufferRestoreZCullData" => zcull_data,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conservative_raster_dilate_and_subpixel_bias_are_registered_noops() {
        let mut buf = [0u8; 256];
        let mut cmd = PnNvnCommandBuffer {
            magic: 0,
            recording: 1,
            cur: buf.as_mut_ptr(),
            nvn_flag10: 0,
            end: buf.as_mut_ptr().wrapping_add(buf.len()),
            begin: buf.as_mut_ptr(),
            cb: ptr::null_mut(),
            cb_data: ptr::null_mut(),
            dev: ptr::null_mut(),
            used: 0,
            tex_base: 0,
            samp_base: 0,
            ctl_size: 0,
            copy_row: 0,
            copy_img: 0,
            mem_size: 0,
            cb_disabled: 0,
        };
        let find = |want: &std::ffi::CStr| {
            TABLE
                .iter()
                // SAFETY: TABLE names are static NUL-terminated C strings.
                .find(|e| unsafe { std::ffi::CStr::from_ptr(e.name) } == want)
                .unwrap_or_else(|| panic!("{want:?} registered"))
        };
        let dilate = find(c"nvnCommandBufferSetConservativeRasterDilate");
        let bias = find(c"nvnCommandBufferSetSubpixelPrecisionBias");
        // SAFETY: exact function pointer signatures in TABLE match nvn_protos.h.
        unsafe {
            let f_dilate: unsafe extern "C" fn(&mut PnNvnCommandBuffer, f32) =
                std::mem::transmute(dilate.call);
            let f_bias: unsafe extern "C" fn(&mut PnNvnCommandBuffer, c_int, c_int) =
                std::mem::transmute(bias.call);
            f_dilate(&mut cmd, 0.0);
            f_dilate(&mut cmd, 0.5);
            f_bias(&mut cmd, 0, 0);
            f_bias(&mut cmd, 2, 1);
        }
        assert_eq!(cmd.cur, cmd.begin);
    }
}
