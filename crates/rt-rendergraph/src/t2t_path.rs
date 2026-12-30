// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// How a texture-to-texture copy is done on Vulkan (rt-vk-backend `exec/blits.rs`),
// retired from `engine/gfx/vk_android/vka_t2tpath.h`.

use std::sync::atomic::{AtomicBool, Ordering};

/// `vkCmdCopyImage`: same size, no mirror, same block size and sample count.
pub const PN_RG_T2T_COPY: i32 = 1;

/// `vkCmdBlitImage`: scaled or mirrored, between formats of one kind.
pub const PN_RG_T2T_BLIT: i32 = 2;

/// Full-viewport draw that samples the source and writes `gl_FragDepth`.
pub const PN_RG_T2T_DEPTH_DRAW: i32 = 3;

/// Needs a draw the replay does not have: not done.
pub const PN_RG_T2T_NONE: i32 = 4;

/// Full-viewport depth draw for a depth-stencil copy without `BLIT_DST` (stencil plane copied
/// via bit-plane pass when present).
pub const PN_RG_T2T_DS_DEPTH_DRAW: i32 = 5;

/// Vulkan 1.1 SPIR-V fragment shader for the stencil bit-plane copy pass.
///
/// Paired with the present/rect rotation vertex shader (`ROT_VERT` of rt-vk-backend, push constants
/// `vec4 m; vec2 t;` at bytes 0..24). Compiled with `glslc -O --target-env=vulkan1.1`
/// and validated with `spirv-val --target-env vulkan1.1`:
///
/// ```glsl
/// #version 450
/// layout(set = 0, binding = 0) uniform usampler2D src;
/// layout(push_constant) uniform P { layout(offset = 24) uint bit; } pc;
/// layout(location = 0) in vec2 uv;
/// void main() {
///     if ((textureLod(src, uv, 0.0).r & pc.bit) == 0u) discard;
/// }
/// ```
const T2T_STENCIL_BIT_FRAG_SPV: [u32; 186] = [
    0x07230203, 0x00010300, 0x000d000b, 0x00000023, 0x00000000, 0x00020011, 0x00000001, 0x0006000b,
    0x00000001, 0x4c534c47, 0x6474732e, 0x3035342e, 0x00000000, 0x0003000e, 0x00000000, 0x00000001,
    0x0006000f, 0x00000004, 0x00000004, 0x6e69616d, 0x00000000, 0x0000000f, 0x00030010, 0x00000004,
    0x00000007, 0x00040047, 0x0000000a, 0x00000021, 0x00000000, 0x00040047, 0x0000000a, 0x00000022,
    0x00000000, 0x00040047, 0x0000000f, 0x0000001e, 0x00000000, 0x00030047, 0x00000016, 0x00000002,
    0x00050048, 0x00000016, 0x00000000, 0x00000023, 0x00000018, 0x00020013, 0x00000002, 0x00030021,
    0x00000003, 0x00000002, 0x00040015, 0x00000006, 0x00000020, 0x00000000, 0x00090019, 0x00000007,
    0x00000006, 0x00000001, 0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x00000000, 0x0003001b,
    0x00000008, 0x00000007, 0x00040020, 0x00000009, 0x00000000, 0x00000008, 0x0004003b, 0x00000009,
    0x0000000a, 0x00000000, 0x00030016, 0x0000000c, 0x00000020, 0x00040017, 0x0000000d, 0x0000000c,
    0x00000002, 0x00040020, 0x0000000e, 0x00000001, 0x0000000d, 0x0004003b, 0x0000000e, 0x0000000f,
    0x00000001, 0x0004002b, 0x0000000c, 0x00000011, 0x00000000, 0x00040017, 0x00000012, 0x00000006,
    0x00000004, 0x0004002b, 0x00000006, 0x00000014, 0x00000000, 0x0003001e, 0x00000016, 0x00000006,
    0x00040020, 0x00000017, 0x00000009, 0x00000016, 0x0004003b, 0x00000017, 0x00000018, 0x00000009,
    0x00040015, 0x00000019, 0x00000020, 0x00000001, 0x0004002b, 0x00000019, 0x0000001a, 0x00000000,
    0x00040020, 0x0000001b, 0x00000009, 0x00000006, 0x00020014, 0x0000001f, 0x00050036, 0x00000002,
    0x00000004, 0x00000000, 0x00000003, 0x000200f8, 0x00000005, 0x0004003d, 0x00000008, 0x0000000b,
    0x0000000a, 0x0004003d, 0x0000000d, 0x00000010, 0x0000000f, 0x00070058, 0x00000012, 0x00000013,
    0x0000000b, 0x00000010, 0x00000002, 0x00000011, 0x00050051, 0x00000006, 0x00000015, 0x00000013,
    0x00000000, 0x00050041, 0x0000001b, 0x0000001c, 0x00000018, 0x0000001a, 0x0004003d, 0x00000006,
    0x0000001d, 0x0000001c, 0x000500c7, 0x00000006, 0x0000001e, 0x00000015, 0x0000001d, 0x000500aa,
    0x0000001f, 0x00000020, 0x0000001e, 0x00000014, 0x000300f7, 0x00000022, 0x00000000, 0x000400fa,
    0x00000020, 0x00000021, 0x00000022, 0x000200f8, 0x00000021, 0x000100fc, 0x000200f8, 0x00000022,
    0x000100fd, 0x00010038,
];

/// Return the Vulkan 1.1 SPIR-V fragment shader words for the stencil bit-plane copy pass.
///
/// Writes the byte length of the SPIR-V binary into `*out_len` when non-null.
///
/// # Safety
/// Each non-null output pointer (`out_len`) must be valid for a `usize` write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_t2t_stencil_spv(out_len: *mut usize) -> *const u32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if !out_len.is_null() {
            // SAFETY: caller guarantees `out_len` is valid for a `usize` write when non-null.
            unsafe { *out_len = std::mem::size_of_val(&T2T_STENCIL_BIT_FRAG_SPV) };
        }
        T2T_STENCIL_BIT_FRAG_SPV.as_ptr()
    }))
    .unwrap_or(std::ptr::null())
}

/// `VkAttachmentLoadOp`.
const LOAD_OP_LOAD: u32 = 0;
const LOAD_OP_CLEAR: u32 = 1;
/// `VkImageAspectFlagBits`.
const ASPECT_DEPTH: u32 = 2;
const ASPECT_STENCIL: u32 = 4;

/// The load ops of a clear-only pass over a depth / stencil image: CLEAR for an aspect in `aspects` when the clear is made
/// by the load op (`by_load`, a whole level only), LOAD for one that keeps its content or is cleared inside the pass.
///
/// # Safety
/// `depth` and `stencil` must each point to a writable `VkAttachmentLoadOp` when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_clear_load_ops(
    by_load: bool,
    aspects: u32,
    depth: *mut u32,
    stencil: *mut u32,
) {
    for (out, aspect) in [(depth, ASPECT_DEPTH), (stencil, ASPECT_STENCIL)] {
        // SAFETY: non-null pointers are writable (the caller's promise).
        if let Some(out) = unsafe { out.as_mut() } {
            *out = if by_load && aspects & aspect != 0 {
                LOAD_OP_CLEAR
            } else {
                LOAD_OP_LOAD
            };
        }
    }
}

/// Convert four float clear color components into Vulkan clear-color words (4 x `u32`).
///
/// `kind`: 1 = unsigned int, 2 = signed int, otherwise float (with sRGB encoding on RGB when
/// `srgb` is true).
///
/// # Safety
/// `rgba` must point to 4 readable `f32` values and `out_u32` must point to 4 writable `u32`
/// values when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_color_clear_value(
    kind: u8,
    srgb: bool,
    rgba: *const f32,
    out_u32: *mut u32,
) {
    if rgba.is_null() || out_u32.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: caller guarantees 4 readable `f32`s and 4 writable `u32`s.
        let src = unsafe { core::slice::from_raw_parts(rgba, 4) };
        let dst = unsafe { core::slice::from_raw_parts_mut(out_u32, 4) };
        for i in 0..4 {
            dst[i] = if kind == 1 {
                src[i] as u32
            } else if kind == 2 {
                (src[i] as i32) as u32
            } else {
                let mut c = src[i];
                if srgb && i < 3 {
                    c = c.clamp(0.0, 1.0);
                    c = if c <= 0.003_130_8 {
                        12.92 * c
                    } else {
                        1.055 * c.powf(1.0 / 2.4) - 0.055
                    };
                }
                c.to_bits()
            };
        }
    }));
}

/// Inputs for `pn_rg_t2t_astc_demote_reason`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnRgT2tAstcCheck {
    pub sx: i32,
    pub sy: i32,
    pub sw: i32,
    pub sh: i32,
    pub dx: i32,
    pub dy: i32,
    pub dw: i32,
    pub dh: i32,
    pub flags: u32,
    pub non_plain_mask: u32,
    pub s_samples: u32,
    pub d_samples: u32,
    pub s_astc: u8,
    pub d_astc: u8,
    pub s_srgb: u8,
    pub d_srgb: u8,
    pub s_vk: u32,
    pub d_vk: u32,
    pub view_mismatch: bool,
}

/// Decide whether a `copy_t2t` involving ASTC-transcoded textures must demote first.
///
/// Returns `null` (keep transcoded) or a static NUL-terminated reason string.
///
/// # Safety
/// `c` must be null or point to a valid readable `PnRgT2tAstcCheck`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_t2t_astc_demote_why(
    c: *const PnRgT2tAstcCheck,
) -> *const core::ffi::c_char {
    if c.is_null() {
        return std::ptr::null();
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: checked non-null; caller guarantees valid readable struct.
        let c = unsafe { *c };
        if c.s_astc != c.d_astc || c.s_vk != c.d_vk || c.s_srgb != c.d_srgb || c.view_mismatch {
            return c"astc copy_t2t format mismatch".as_ptr();
        }
        if c.sw != c.dw
            || c.sh != c.dh
            || (c.flags & c.non_plain_mask) != 0
            || c.s_samples != c.d_samples
        {
            return c"astc copy_t2t non-plain copy".as_ptr();
        }
        if ((c.sx | c.sy | c.sw | c.sh | c.dx | c.dy | c.dw | c.dh) & 3) != 0 {
            return c"non-4x4 copy_t2t".as_ptr();
        }
        std::ptr::null()
    }))
    .unwrap_or(std::ptr::null())
}

/// Clamp plain `vkCmdCopyImage` 3D depth extent to source and destination mip depths.
///
/// Returns the clamped depth (`> 0`), or `0` when no depth region remains.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_t2t_clamp_depth(
    s3: bool,
    d3: bool,
    s_depth: u32,
    sl: u32,
    d_depth: u32,
    dl: u32,
    sz: i32,
    dz: i32,
    nz: i32,
) -> u32 {
    let sd = if s3 {
        let v = if sl < 32 { s_depth >> sl } else { 0 };
        if v != 0 { v } else { 1 }
    } else {
        1
    };
    let dd = if d3 {
        let v = if dl < 32 { d_depth >> dl } else { 0 };
        if v != 0 { v } else { 1 }
    } else {
        1
    };
    let mut rz = if s3 || d3 { i64::from(nz) } else { 1 };
    if s3 {
        rz = rz.min(i64::from(sd) - i64::from(sz));
    }
    if d3 {
        rz = rz.min(i64::from(dd) - i64::from(dz));
    }
    if rz <= 0 { 0 } else { rz as u32 }
}

/// Source and destination rectangles clamped by `pn_rg_clamp_rect_pair`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnRgRectPair {
    pub sx: i32,
    pub sy: i32,
    pub iw: i32,
    pub ih: i32,
    pub dx: i32,
    pub dy: i32,
    pub ow: i32,
    pub oh: i32,
}

/// Clamp a source/destination rectangle pair to `(sw, sh)` and `(dw, dh)`.
///
/// Returns `0` when unchanged, `1` when clamped and non-empty, or `-1` when empty after clamping.
///
/// # Safety
/// `rp` must be null or point to a valid writable `PnRgRectPair`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_clamp_rect_pair(
    rp: *mut PnRgRectPair,
    sw: u32,
    sh: u32,
    dw: u32,
    dh: u32,
) -> i32 {
    if rp.is_null() {
        return -1;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: checked non-null; caller guarantees valid writable struct.
        let r = unsafe { &mut *rp };
        let (sw, sh, dw, dh) = (sw as i32, sh as i32, dw as i32, dh as i32);
        let out = r.sx < 0
            || r.sy < 0
            || r.dx < 0
            || r.dy < 0
            || r.sx + r.iw > sw
            || r.sy + r.ih > sh
            || r.dx + r.ow > dw
            || r.dy + r.oh > dh;
        if !out {
            return 0;
        }
        if r.sx < 0 {
            r.sx = 0;
        }
        if r.sy < 0 {
            r.sy = 0;
        }
        if r.dx < 0 {
            r.dx = 0;
        }
        if r.dy < 0 {
            r.dy = 0;
        }
        if r.sx + r.iw > sw {
            r.iw = sw - r.sx;
        }
        if r.sy + r.ih > sh {
            r.ih = sh - r.sy;
        }
        if r.dx + r.ow > dw {
            r.ow = dw - r.dx;
        }
        if r.dy + r.oh > dh {
            r.oh = dh - r.dy;
        }
        if r.iw <= 0 || r.ih <= 0 || r.ow <= 0 || r.oh <= 0 {
            -1
        } else {
            1
        }
    }))
    .unwrap_or(-1)
}

static DS_DEPTH_DRAW_LOGGED: AtomicBool = AtomicBool::new(false);

/// Select the Vulkan execution path for a texture-to-texture copy.
///
/// `exact`: a plain copy is possible.
/// `skind`, `dkind`: `vka_fmt.kind` of source and destination
/// (0 float/unorm/snorm, 1 uint, 2 sint, 3 depth, 4 stencil, 5 depth-stencil).
/// `compressed`: either format is block-compressed.
/// `ms`: either image is multisampled.
/// `blit_dst`: the destination `VkFormat` has `VK_FORMAT_FEATURE_BLIT_DST_BIT` (optimal tiling).
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_t2t_path(
    exact: bool,
    skind: i32,
    dkind: i32,
    compressed: bool,
    ms: bool,
    blit_dst: bool,
) -> i32 {
    if exact {
        return PN_RG_T2T_COPY;
    }
    // Depth-stencil into depth: no copy or blit converts between depth formats;
    // the draw samples the depth plane.
    if skind == 5 && dkind == 3 && !compressed && !ms {
        return PN_RG_T2T_DEPTH_DRAW;
    }
    if skind != dkind || (skind != 0 && skind < 3) || compressed || ms {
        return PN_RG_T2T_NONE;
    }
    if !blit_dst {
        return match (skind, dkind) {
            (_, 3) => PN_RG_T2T_DEPTH_DRAW,
            (5, 5) => PN_RG_T2T_DS_DEPTH_DRAW,
            _ => PN_RG_T2T_NONE,
        };
    }
    PN_RG_T2T_BLIT
}

/// Validate whether a depth-draw texture copy can execute.
///
/// Returns `0` when `path` is not a depth-draw path, `-1` when a depth-stencil copy lacks the
/// depth aspect (stencil-only copies cannot use a depth draw), `-2` when the destination rect is
/// negative or empty, and `1` when the draw is ready to run.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_t2t_ds_draw_guard(
    path: i32,
    has_depth_aspect: bool,
    dx: i32,
    dy: i32,
    dw: i32,
    dh: i32,
) -> i32 {
    if path != PN_RG_T2T_DEPTH_DRAW && path != PN_RG_T2T_DS_DEPTH_DRAW {
        return 0;
    }
    if path == PN_RG_T2T_DS_DEPTH_DRAW && !has_depth_aspect {
        return -1;
    }
    if dx < 0 || dy < 0 || dw <= 0 || dh <= 0 {
        return -2;
    }
    1
}

/// Return `true` on the first call to log the depth-stencil depth-draw fallback once.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_t2t_ds_log_once() -> bool {
    !DS_DEPTH_DRAW_LOGGED.swap(true, Ordering::Relaxed)
}

/// Clamp plain `vkCmdCopyImage` extents to both source and destination mip dimensions.
///
/// NVN clips `CopyTextureToTexture` to the subresource extents; passing an oversized region
/// to `vkCmdCopyImage` is undefined in Vulkan and overflows out of the destination image on
/// Adreno. Returns `true` when a positive region remains, `false` otherwise.
///
/// # Safety
/// Each non-null output pointer (`out_w`, `out_h`) must be valid for a `u32` write.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_t2t_clamp_extent(
    sx: i32,
    sy: i32,
    dx: i32,
    dy: i32,
    w: i32,
    h: i32,
    sw: u32,
    sh: u32,
    dw: u32,
    dh: u32,
    out_w: *mut u32,
    out_h: *mut u32,
) -> bool {
    if sx < 0 || sy < 0 || dx < 0 || dy < 0 || w <= 0 || h <= 0 {
        return false;
    }
    let rw = i64::from(w)
        .min(i64::from(sw) - i64::from(sx))
        .min(i64::from(dw) - i64::from(dx));
    let rh = i64::from(h)
        .min(i64::from(sh) - i64::from(sy))
        .min(i64::from(dh) - i64::from(dy));
    if rw <= 0 || rh <= 0 {
        return false;
    }
    if !out_w.is_null() {
        // SAFETY: caller guarantees `out_w` is valid for a `u32` write when non-null.
        unsafe { *out_w = rw as u32 };
    }
    if !out_h.is_null() {
        // SAFETY: caller guarantees `out_h` is valid for a `u32` write when non-null.
        unsafe { *out_h = rh as u32 };
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLOR: i32 = 0;
    const UINT: i32 = 1;
    const SINT: i32 = 2;
    const DEPTH: i32 = 3;
    const STENCIL: i32 = 4;
    const DS: i32 = 5;

    #[test]
    fn exact_copy_takes_precedence() {
        for sk in [COLOR, UINT, SINT, DEPTH, STENCIL, DS, -1] {
            for dk in [COLOR, UINT, SINT, DEPTH, STENCIL, DS] {
                for compressed in [false, true] {
                    for ms in [false, true] {
                        for blit_dst in [false, true] {
                            assert_eq!(
                                pn_rg_t2t_path(true, sk, dk, compressed, ms, blit_dst),
                                PN_RG_T2T_COPY
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn depth_stencil_to_depth_draw() {
        assert_eq!(
            pn_rg_t2t_path(false, DS, DEPTH, false, false, true),
            PN_RG_T2T_DEPTH_DRAW
        );
        assert_eq!(
            pn_rg_t2t_path(false, DS, DEPTH, false, false, false),
            PN_RG_T2T_DEPTH_DRAW
        );
        assert_eq!(
            pn_rg_t2t_path(false, DS, DEPTH, true, false, true),
            PN_RG_T2T_NONE
        );
        assert_eq!(
            pn_rg_t2t_path(false, DS, DEPTH, false, true, true),
            PN_RG_T2T_NONE
        );
        assert_eq!(
            pn_rg_t2t_path(false, DEPTH, DS, false, false, true),
            PN_RG_T2T_NONE
        );
    }

    #[test]
    fn blit_dst_handling_per_kind() {
        assert_eq!(
            pn_rg_t2t_path(false, COLOR, COLOR, false, false, true),
            PN_RG_T2T_BLIT
        );
        assert_eq!(
            pn_rg_t2t_path(false, COLOR, COLOR, false, false, false),
            PN_RG_T2T_NONE
        );
        assert_eq!(
            pn_rg_t2t_path(false, DEPTH, DEPTH, false, false, true),
            PN_RG_T2T_BLIT
        );
        assert_eq!(
            pn_rg_t2t_path(false, DEPTH, DEPTH, false, false, false),
            PN_RG_T2T_DEPTH_DRAW
        );
        assert_eq!(
            pn_rg_t2t_path(false, STENCIL, STENCIL, false, false, true),
            PN_RG_T2T_BLIT
        );
        assert_eq!(
            pn_rg_t2t_path(false, STENCIL, STENCIL, false, false, false),
            PN_RG_T2T_NONE
        );
        assert_eq!(
            pn_rg_t2t_path(false, DS, DS, false, false, true),
            PN_RG_T2T_BLIT
        );
        assert_eq!(
            pn_rg_t2t_path(false, DS, DS, false, false, false),
            PN_RG_T2T_DS_DEPTH_DRAW
        );
    }

    #[test]
    fn rejections_for_int_negative_mismatch_compressed_ms() {
        assert_eq!(
            pn_rg_t2t_path(false, UINT, UINT, false, false, true),
            PN_RG_T2T_NONE
        );
        assert_eq!(
            pn_rg_t2t_path(false, SINT, SINT, false, false, true),
            PN_RG_T2T_NONE
        );
        assert_eq!(
            pn_rg_t2t_path(false, -1, -1, false, false, true),
            PN_RG_T2T_NONE
        );
        assert_eq!(
            pn_rg_t2t_path(false, COLOR, DEPTH, false, false, true),
            PN_RG_T2T_NONE
        );
        assert_eq!(
            pn_rg_t2t_path(false, COLOR, COLOR, true, false, true),
            PN_RG_T2T_NONE
        );
        assert_eq!(
            pn_rg_t2t_path(false, DEPTH, DEPTH, false, true, false),
            PN_RG_T2T_NONE
        );
        assert_eq!(
            pn_rg_t2t_path(false, DEPTH, DEPTH, false, true, true),
            PN_RG_T2T_NONE
        );
        assert_eq!(
            pn_rg_t2t_path(false, COLOR, COLOR, false, true, true),
            PN_RG_T2T_NONE
        );
        assert_eq!(
            pn_rg_t2t_path(false, DS, DS, true, false, false),
            PN_RG_T2T_NONE
        );
        assert_eq!(
            pn_rg_t2t_path(false, DS, DS, false, true, false),
            PN_RG_T2T_NONE
        );
        assert_eq!(
            pn_rg_t2t_path(false, DS, DS, false, true, true),
            PN_RG_T2T_NONE
        );
        assert_eq!(
            pn_rg_t2t_path(false, DEPTH, DS, false, false, false),
            PN_RG_T2T_NONE
        );
        assert_eq!(
            pn_rg_t2t_path(false, DEPTH, DS, false, false, true),
            PN_RG_T2T_NONE
        );
        assert_eq!(
            pn_rg_t2t_path(false, DS, DEPTH, false, false, false),
            PN_RG_T2T_DEPTH_DRAW
        );
        assert_eq!(
            pn_rg_t2t_path(false, STENCIL, STENCIL, false, false, false),
            PN_RG_T2T_NONE
        );
        assert_eq!(
            pn_rg_t2t_path(false, COLOR, COLOR, false, false, false),
            PN_RG_T2T_NONE
        );
    }

    #[test]
    fn ds_draw_guard_checks_path_aspect_and_rect() {
        for other in [PN_RG_T2T_COPY, PN_RG_T2T_BLIT, PN_RG_T2T_NONE, 0, -1, 99] {
            assert_eq!(pn_rg_t2t_ds_draw_guard(other, false, -1, -1, 0, 0), 0);
            assert_eq!(pn_rg_t2t_ds_draw_guard(other, true, 0, 0, 64, 64), 0);
        }

        // Depth-stencil path rejects missing depth aspect before checking rect.
        assert_eq!(
            pn_rg_t2t_ds_draw_guard(PN_RG_T2T_DS_DEPTH_DRAW, false, 0, 0, 64, 64),
            -1
        );
        assert_eq!(
            pn_rg_t2t_ds_draw_guard(PN_RG_T2T_DS_DEPTH_DRAW, false, -1, 0, 0, 0),
            -1
        );

        // Plain depth draw ignores has_depth_aspect and checks rect.
        assert_eq!(
            pn_rg_t2t_ds_draw_guard(PN_RG_T2T_DEPTH_DRAW, false, 0, 0, 64, 64),
            1
        );
        assert_eq!(
            pn_rg_t2t_ds_draw_guard(PN_RG_T2T_DEPTH_DRAW, true, 16, 8, 128, 96),
            1
        );
        assert_eq!(
            pn_rg_t2t_ds_draw_guard(PN_RG_T2T_DS_DEPTH_DRAW, true, 0, 0, 64, 64),
            1
        );

        for (dx, dy, dw, dh) in [
            (-1, 0, 10, 10),
            (0, -1, 10, 10),
            (0, 0, 0, 10),
            (0, 0, 10, 0),
            (0, 0, -4, 10),
            (0, 0, 10, -4),
        ] {
            assert_eq!(
                pn_rg_t2t_ds_draw_guard(PN_RG_T2T_DEPTH_DRAW, true, dx, dy, dw, dh),
                -2
            );
            assert_eq!(
                pn_rg_t2t_ds_draw_guard(PN_RG_T2T_DS_DEPTH_DRAW, true, dx, dy, dw, dh),
                -2
            );
        }
    }

    #[test]
    fn stencil_spv_header_and_null_out_len() {
        let mut len = 0usize;
        let ptr = unsafe { pn_rg_t2t_stencil_spv(&mut len) };
        assert!(!ptr.is_null());
        assert_eq!(len, std::mem::size_of_val(&T2T_STENCIL_BIT_FRAG_SPV));
        assert_eq!(len % 4, 0);
        assert_eq!(unsafe { *ptr }, 0x0723_0203);
        assert_eq!(unsafe { *ptr.add(1) }, 0x0001_0300);
        let ptr_null = unsafe { pn_rg_t2t_stencil_spv(std::ptr::null_mut()) };
        assert_eq!(ptr_null, ptr);
    }

    #[test]
    fn a_load_op_clear_keeps_the_other_aspect() {
        let ops = |by_load, aspects| {
            let (mut d, mut s) = (9, 9);
            // SAFETY: both point to a writable word.
            unsafe { pn_rg_clear_load_ops(by_load, aspects, &mut d, &mut s) };
            (d, s)
        };
        assert_eq!(ops(true, ASPECT_DEPTH), (LOAD_OP_CLEAR, LOAD_OP_LOAD));
        assert_eq!(ops(true, ASPECT_STENCIL), (LOAD_OP_LOAD, LOAD_OP_CLEAR));
        assert_eq!(ops(true, 6), (LOAD_OP_CLEAR, LOAD_OP_CLEAR));
        assert_eq!(ops(false, 6), (LOAD_OP_LOAD, LOAD_OP_LOAD));
        // a colour clear
        assert_eq!(ops(true, 1), (LOAD_OP_LOAD, LOAD_OP_LOAD));
        // SAFETY: null pointers are skipped.
        unsafe { pn_rg_clear_load_ops(true, 6, std::ptr::null_mut(), std::ptr::null_mut()) };
    }

    #[test]
    fn color_clear_value_encodes_float_srgb_uint_and_sint() {
        let mut out = [0u32; 4];
        let rgba = [0.0f32, 0.002, 0.5, 0.5];
        unsafe { pn_rg_color_clear_value(0, true, rgba.as_ptr(), out.as_mut_ptr()) };
        assert_eq!(f32::from_bits(out[0]), 0.0);
        assert!((f32::from_bits(out[1]) - 12.92 * 0.002).abs() < 1e-6);
        assert!((f32::from_bits(out[2]) - (1.055 * 0.5f32.powf(1.0 / 2.4) - 0.055)).abs() < 1e-6);
        assert_eq!(f32::from_bits(out[3]), 0.5);

        let ints = [3.0f32, -2.0, 0.0, 7.0];
        unsafe { pn_rg_color_clear_value(1, false, ints.as_ptr(), out.as_mut_ptr()) };
        assert_eq!(out[0], 3);
        assert_eq!(out[3], 7);
        unsafe { pn_rg_color_clear_value(2, false, ints.as_ptr(), out.as_mut_ptr()) };
        assert_eq!(out[1] as i32, -2);
    }

    #[test]
    fn astc_demote_why_matches_copy_t2t_rules() {
        let base = PnRgT2tAstcCheck {
            sw: 64,
            sh: 64,
            dw: 64,
            dh: 64,
            non_plain_mask: 0x0f,
            s_samples: 1,
            d_samples: 1,
            s_astc: 1,
            d_astc: 1,
            s_vk: 157,
            d_vk: 157,
            ..PnRgT2tAstcCheck::default()
        };
        let why_of = |c: &PnRgT2tAstcCheck| {
            let p = unsafe { pn_rg_t2t_astc_demote_why(c) };
            if p.is_null() {
                None
            } else {
                Some(unsafe { core::ffi::CStr::from_ptr(p) }.to_str().unwrap())
            }
        };
        assert_eq!(why_of(&base), None);
        let mut mm = base;
        mm.d_vk = 158;
        assert_eq!(why_of(&mm), Some("astc copy_t2t format mismatch"));
        let mut np = base;
        np.dw = 32;
        assert_eq!(why_of(&np), Some("astc copy_t2t non-plain copy"));
        let mut ua = base;
        ua.sx = 2;
        assert_eq!(why_of(&ua), Some("non-4x4 copy_t2t"));
        assert!(unsafe { pn_rg_t2t_astc_demote_why(std::ptr::null()) }.is_null());
    }

    #[test]
    fn clamp_depth_and_rect_pair_match_c() {
        assert_eq!(pn_rg_t2t_clamp_depth(false, false, 8, 0, 8, 0, 0, 0, 4), 1);
        assert_eq!(pn_rg_t2t_clamp_depth(true, true, 8, 1, 8, 0, 2, 0, 4), 2);
        assert_eq!(pn_rg_t2t_clamp_depth(true, false, 4, 0, 1, 0, 4, 0, 2), 0);

        let mut rp = PnRgRectPair {
            sx: 0,
            sy: 0,
            iw: 100,
            ih: 50,
            dx: 0,
            dy: 0,
            ow: 100,
            oh: 50,
        };
        assert_eq!(
            unsafe { pn_rg_clamp_rect_pair(&mut rp, 100, 50, 100, 50) },
            0
        );
        rp.sx = -5;
        rp.iw = 120;
        rp.ow = 120;
        assert_eq!(
            unsafe { pn_rg_clamp_rect_pair(&mut rp, 100, 50, 100, 50) },
            1
        );
        assert_eq!((rp.sx, rp.iw, rp.ow), (0, 100, 100));
        rp.dx = 150;
        assert_eq!(
            unsafe { pn_rg_clamp_rect_pair(&mut rp, 100, 50, 100, 50) },
            -1
        );
        assert_eq!(
            unsafe { pn_rg_clamp_rect_pair(std::ptr::null_mut(), 1, 1, 1, 1) },
            -1
        );
    }

    #[test]
    fn ds_log_once_fires_only_first_time() {
        assert!(pn_rg_t2t_ds_log_once());
        assert!(!pn_rg_t2t_ds_log_once());
        assert!(!pn_rg_t2t_ds_log_once());
    }

    #[test]
    fn clamp_extent_clamping_and_rejections() {
        let mut cw = 0u32;
        let mut ch = 0u32;

        // Oversized copy clamped to both smaller src and dst.
        assert!(unsafe {
            pn_rg_t2t_clamp_extent(0, 0, 0, 0, 1920, 1080, 960, 540, 960, 540, &mut cw, &mut ch)
        });
        assert_eq!((cw, ch), (960, 540));

        // Oversized copy clamped to smaller dst.
        assert!(unsafe {
            pn_rg_t2t_clamp_extent(
                0, 0, 0, 0, 1920, 1080, 1920, 1080, 480, 270, &mut cw, &mut ch,
            )
        });
        assert_eq!((cw, ch), (480, 270));

        // Partial clamping with offsets (src limits w and h).
        assert!(unsafe {
            pn_rg_t2t_clamp_extent(
                100, 50, 200, 100, 500, 400, 400, 300, 600, 400, &mut cw, &mut ch,
            )
        });
        assert_eq!((cw, ch), (300, 250));

        // Partial clamping where src limits width and dst limits height.
        assert!(unsafe {
            pn_rg_t2t_clamp_extent(
                50, 10, 10, 80, 200, 200, 100, 300, 300, 120, &mut cw, &mut ch,
            )
        });
        assert_eq!((cw, ch), (50, 40));

        // Region completely fits.
        assert!(unsafe {
            pn_rg_t2t_clamp_extent(10, 20, 30, 40, 50, 60, 100, 100, 100, 100, &mut cw, &mut ch)
        });
        assert_eq!((cw, ch), (50, 60));

        // Negative coords and non-positive extents must be rejected without touching outputs.
        cw = 77;
        ch = 88;
        for (sx, sy, dx, dy, w, h) in [
            (-1, 0, 0, 0, 10, 10),
            (0, -1, 0, 0, 10, 10),
            (0, 0, -1, 0, 10, 10),
            (0, 0, 0, -1, 10, 10),
            (0, 0, 0, 0, 0, 10),
            (0, 0, 0, 0, 10, 0),
            (0, 0, 0, 0, -5, 10),
            (0, 0, 0, 0, 10, -5),
        ] {
            assert!(!unsafe {
                pn_rg_t2t_clamp_extent(sx, sy, dx, dy, w, h, 960, 540, 960, 540, &mut cw, &mut ch)
            });
            assert_eq!((cw, ch), (77, 88));
        }

        // Out-of-bounds source and destination offsets.
        for (sx, sy, dx, dy, sw, sh, dw, dh) in [
            (960, 0, 0, 0, 960, 540, 960, 540),
            (1000, 0, 0, 0, 960, 540, 960, 540),
            (0, 540, 0, 0, 960, 540, 960, 540),
            (0, 0, 960, 0, 960, 540, 960, 540),
            (0, 0, 0, 540, 960, 540, 960, 540),
            (0, 0, 0, 0, 0, 540, 960, 540),
            (0, 0, 0, 0, 960, 0, 960, 540),
            (0, 0, 0, 0, 960, 540, 0, 540),
            (0, 0, 0, 0, 960, 540, 960, 0),
        ] {
            assert!(!unsafe {
                pn_rg_t2t_clamp_extent(sx, sy, dx, dy, 100, 100, sw, sh, dw, dh, &mut cw, &mut ch)
            });
            assert_eq!((cw, ch), (77, 88));
        }
    }

    #[test]
    fn clamp_extent_u32_max_and_null_outputs() {
        let mut cw = 0u32;
        let mut ch = 0u32;

        // No i32 truncation when sw/sh/dw/dh are u32::MAX.
        assert!(unsafe {
            pn_rg_t2t_clamp_extent(
                10,
                20,
                30,
                40,
                i32::MAX,
                i32::MAX,
                u32::MAX,
                u32::MAX,
                u32::MAX,
                u32::MAX,
                &mut cw,
                &mut ch,
            )
        });
        assert_eq!((cw, ch), (i32::MAX as u32, i32::MAX as u32));

        // Offset i32::MAX against u32::MAX still leaves positive space.
        assert!(unsafe {
            pn_rg_t2t_clamp_extent(
                i32::MAX,
                0,
                0,
                i32::MAX,
                1024,
                512,
                u32::MAX,
                u32::MAX,
                u32::MAX,
                u32::MAX,
                &mut cw,
                &mut ch,
            )
        });
        assert_eq!((cw, ch), (1024, 512));

        // Null output pointers are safely skipped.
        assert!(unsafe {
            pn_rg_t2t_clamp_extent(
                0,
                0,
                0,
                0,
                64,
                32,
                128,
                128,
                128,
                128,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        });
        cw = 0;
        assert!(unsafe {
            pn_rg_t2t_clamp_extent(
                0,
                0,
                0,
                0,
                64,
                32,
                128,
                128,
                128,
                128,
                &mut cw,
                std::ptr::null_mut(),
            )
        });
        assert_eq!(cw, 64);
        ch = 0;
        assert!(unsafe {
            pn_rg_t2t_clamp_extent(
                0,
                0,
                0,
                0,
                64,
                32,
                128,
                128,
                128,
                128,
                std::ptr::null_mut(),
                &mut ch,
            )
        });
        assert_eq!(ch, 32);
    }
}
