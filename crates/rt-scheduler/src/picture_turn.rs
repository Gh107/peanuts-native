// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Where the presented picture lands on a swapchain image that is pre-rotated, and how a pixel or a
//! viewport position there leads back to the picture (`vka_present.c`: the rotated copy, FSR's RCAS
//! pass, SGSR 1 and the CRT look).

/// `VkSurfaceTransformFlagBitsKHR`; every other value draws the picture as it is.
const ROTATE_90: u32 = 2;
const ROTATE_180: u32 = 4;
const ROTATE_270: u32 = 8;

/// The picture's rectangle on the display, turned by the swapchain's `preTransform`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PnPictureTurn {
    /// The viewport on the swapchain image: x, y, width, height.
    pub viewport: [f32; 4],
    /// The swapchain pixel q in the picture's pixels: `q.x * [0..2] + q.y * [2..4] + [4..6]`.
    pub pixel: [i32; 6],
    /// The viewport's own position p (0 to 1) in the picture: u = `[0] p.x + [1] p.y + [4]`,
    /// v = `[2] p.x + [3] p.y + [5]`.
    pub unit: [f32; 6],
}

/// The turn of the picture `[dx, dx + dw) x [dy, dy + dh)` of the display on a swapchain image of
/// `w x h` pixels with the `preTransform` `pre`. It is the turn applied to the content before
/// presentation, so `ROTATE_90` draws the picture a quarter turn clockwise.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_picture_turn(
    pre: u32,
    w: i32,
    h: i32,
    dx: i32,
    dy: i32,
    dw: i32,
    dh: i32,
) -> PnPictureTurn {
    let (at, size, pixel, unit) = match pre {
        ROTATE_90 => (
            [w - dy - dh, dx],
            [dh, dw],
            [0, -1, 1, 0, -dx, w - 1 - dy],
            [0, 1, -1, 0, 0, 1],
        ),
        ROTATE_270 => (
            [dy, h - dx - dw],
            [dh, dw],
            [0, 1, -1, 0, h - 1 - dx, -dy],
            [0, -1, 1, 0, 1, 0],
        ),
        ROTATE_180 => (
            [w - dx - dw, h - dy - dh],
            [dw, dh],
            [-1, 0, 0, -1, w - 1 - dx, h - 1 - dy],
            [-1, 0, 0, -1, 1, 1],
        ),
        _ => (
            [dx, dy],
            [dw, dh],
            [1, 0, 0, 1, -dx, -dy],
            [1, 0, 0, 1, 0, 0],
        ),
    };
    PnPictureTurn {
        viewport: [at[0], at[1], size[0], size[1]].map(|v| v as f32),
        pixel,
        unit: unit.map(|v: i32| v as f32),
    }
}

/// `unit` in texture coordinates, for the crop `[cx, cx + cw) x [cy, cy + ch)` of a texture of
/// `tw x th` pixels, in the same order. `bottom_up`: the texture is stored from its lower-left.
///
/// # Safety
/// `unit` must point to 6 readable and `out` to 6 writable `f32` elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_picture_uv(
    unit: *const f32,
    cx: i32,
    cy: i32,
    cw: i32,
    ch: i32,
    tw: i32,
    th: i32,
    bottom_up: bool,
    out: *mut f32,
) {
    if unit.is_null() || out.is_null() {
        return;
    }
    // SAFETY: the caller's contract; `[f32; 6]` has the alignment of `f32`.
    let [a, b, c, d, e, f] = unsafe { *unit.cast::<[f32; 6]>() };
    let (tw, th) = (tw as f32, th as f32);
    let (su, ou) = (cw as f32 / tw, cx as f32 / tw);
    let (sv, ov) = if bottom_up {
        (-(ch as f32 / th), (cy + ch) as f32 / th)
    } else {
        (ch as f32 / th, cy as f32 / th)
    };
    let uv = [su * a, su * b, sv * c, sv * d, ou + su * e, ov + sv * f];
    // SAFETY: as above.
    unsafe { *out.cast::<[f32; 6]>() = uv };
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: i32 = 1080;
    const H: i32 = 2400;
    /// Every `preTransform` with a rule of its own, and three without one (none, identity, mirror).
    const ALL: [u32; 6] = [0, 1, ROTATE_90, ROTATE_180, ROTATE_270, 16];
    /// Pictures on the display: in the middle, against an edge, a pixel, all of it.
    const RECTS: [[i32; 4]; 4] = [
        [240, 0, 1920, 1080],
        [0, 113, 1200, 675],
        [7, 9, 1, 1],
        [0, 0, 2400, 1080],
    ];

    /// `rot_copy`'s switch as it was in C: the viewport, then a, b, c, d, e, f.
    fn rot_copy_c(pre: u32, [dx, dy, dw, dh]: [i32; 4]) -> ([f32; 4], [f32; 6]) {
        let (w, h) = (W as f32, H as f32);
        let f = |v: i32| v as f32;
        match pre {
            ROTATE_90 => (
                [w - f(dy + dh), f(dx), f(dh), f(dw)],
                [0., 1., -1., 0., 0., 1.],
            ),
            ROTATE_270 => (
                [f(dy), h - f(dx + dw), f(dh), f(dw)],
                [0., -1., 1., 0., 1., 0.],
            ),
            ROTATE_180 => (
                [w - f(dx + dw), h - f(dy + dh), f(dw), f(dh)],
                [-1., 0., 0., -1., 1., 1.],
            ),
            _ => ([f(dx), f(dy), f(dw), f(dh)], [1., 0., 0., 1., 0., 0.]),
        }
    }

    #[test]
    fn the_viewport_and_the_unit_turn_are_the_rotated_copys() {
        for pre in ALL {
            for r in RECTS {
                let t = pn_sched_picture_turn(pre, W, H, r[0], r[1], r[2], r[3]);
                assert_eq!((t.viewport, t.unit), rot_copy_c(pre, r), "{pre} {r:?}");
            }
        }
    }

    /// The two ways back agree: the middle of a pixel, through `pixel` and through `unit`.
    #[test]
    fn a_pixel_leads_to_the_same_place_both_ways() {
        for pre in ALL {
            for r in RECTS {
                let t = pn_sched_picture_turn(pre, W, H, r[0], r[1], r[2], r[3]);
                let [x, y, w, h] = t.viewport.map(f64::from);
                let (m, u) = (t.pixel.map(f64::from), t.unit.map(f64::from));
                for (i, j) in [(0., 0.), (w - 1., 0.), (0., h - 1.), (w - 1., h - 1.)] {
                    let (qx, qy) = (x + i, y + j);
                    let by_pixel = [
                        qx * m[0] + qy * m[2] + m[4] + 0.5,
                        qx * m[1] + qy * m[3] + m[5] + 0.5,
                    ];
                    let (px, py) = ((i + 0.5) / w, (j + 0.5) / h);
                    let by_unit = [
                        (u[0] * px + u[1] * py + u[4]) * f64::from(r[2]),
                        (u[2] * px + u[3] * py + u[5]) * f64::from(r[3]),
                    ];
                    for k in 0..2 {
                        assert!(
                            (by_pixel[k] - by_unit[k]).abs() < 1e-6,
                            "{pre} {r:?} {by_pixel:?} {by_unit:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn texture_coordinates_are_the_rotated_copys() {
        for pre in ALL {
            for bottom_up in [false, true] {
                for [cx, cy, cw, ch] in [[0, 0, 1920, 1080], [16, 8, 1600, 900]] {
                    let [a, b, c, d, e, f] = rot_copy_c(pre, RECTS[0]).1;
                    // rot_copy as it was in C
                    let (tw, th) = (1920f32, 1080f32);
                    let (su, mut sv) = (cw as f32 / tw, ch as f32 / th);
                    let (ou, mut ov) = (cx as f32 / tw, cy as f32 / th);
                    if bottom_up {
                        sv = -sv;
                        ov = (cy + ch) as f32 / th;
                    }
                    let was = [su * a, su * b, sv * c, sv * d, ou + su * e, ov + sv * f];
                    let t = pn_sched_picture_turn(pre, W, H, 240, 0, 1920, 1080);
                    let mut uv = [9f32; 6];
                    // SAFETY: both arrays have 6 elements.
                    unsafe {
                        pn_sched_picture_uv(
                            t.unit.as_ptr(),
                            cx,
                            cy,
                            cw,
                            ch,
                            1920,
                            1080,
                            bottom_up,
                            uv.as_mut_ptr(),
                        );
                    }
                    assert_eq!(uv.map(f32::to_bits), was.map(f32::to_bits), "{pre}");
                }
            }
        }
    }
}
