// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// How a texture-to-texture copy is done on Vulkan (`vka_exec.c` `copy_t2t`),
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

/// Full-viewport depth draw for a depth-stencil copy without `BLIT_DST` (stencil plane untouched).
pub const PN_RG_T2T_DS_DEPTH_DRAW: i32 = 5;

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
