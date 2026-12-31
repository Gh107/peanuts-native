// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Resolution scale (`DM_RES_SCALE`; the images: `engine/gfx/vk_android/vka_resscale.inc`): the factor, the arithmetic of
//! scaled images and rectangles, and the shapes kept at 1x. What a shader module does with the scale is
//! `crates/rt-pso/src/res_scale.rs`. Both were `vka_resscale.h`.
//!
//! The factor is kept in quarters (2 = 0.5x, 3 = 0.75x, 4 = 1x: off, 5 = 1.25x, 6 = 1.5x, 8 = 2x), so every size and
//! rectangle is integer arithmetic and the same on every device. A scaled image is the texture's size times the factor,
//! rounded down, at least 1 a side. A rectangle the game names in the texture's pixels (a scissor, a clear, a copy
//! region, the present's crop) becomes the image's pixels by rounding both of its edges down: two rectangles that touch
//! still touch, with neither a gap nor a doubled row between them, and one that covers the texture covers the image
//! exactly.

use core::ffi::{c_char, c_int};

/// The factor's unit: quarters.
pub const PN_TEX_RS_ONE: u32 = 4;

unsafe extern "C" {
    fn strtod(s: *const c_char, end: *mut *mut c_char) -> f64;
}

/// `DM_RES_SCALE`'s value as quarters: one of the factors offered, else 1x (an unknown value changes nothing rather than
/// guessing).
///
/// # Safety
/// `s` must be null or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_rs_parse(s: *const c_char) -> u32 {
    if s.is_null() {
        return PN_TEX_RS_ONE;
    }
    // SAFETY: a string per contract. (No number is 0, which is no factor either.)
    let v = 4.0 * unsafe { strtod(s, core::ptr::null_mut()) };
    let q = (v + 0.5) as u32;
    // (1.4 is not 1.5)
    if (v - f64::from(q)).abs() < 0.01 && matches!(q, 2 | 3 | 5 | 6 | 8) {
        q
    } else {
        PN_TEX_RS_ONE
    }
}

/// An image side of a texture side `v`: rounded down, at least 1.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_rs_dim(v: u32, q: u32) -> u32 {
    let r = (u64::from(v) * u64::from(q)) >> 2;
    if r != 0 { r as u32 } else { 1 }
}

/// An edge at texture pixel `v` as the image's pixel: rounded down (toward minus infinity, for the negative origins a
/// scissor may have).
fn px(v: i64, q: u32) -> i64 {
    v.wrapping_mul(i64::from(q)) >> 2
}

/// The span `x0..x1` of texture pixels as image pixels: both edges rounded down. A span that was not empty keeps at least
/// one pixel (0.5x of a 1-pixel scissor).
fn span(x0: i64, x1: i64, q: u32) -> (i64, i64) {
    let (a, b) = (px(x0, q), px(x1, q));
    (
        a,
        if x1 > x0 && b <= a {
            a.wrapping_add(1)
        } else {
            b
        },
    )
}

/// The span `*x0..*x1` of texture pixels made image pixels: both edges rounded down, at least one pixel of a span that was
/// not empty.
///
/// # Safety
/// `x0` and `x1` must be valid for reads and writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_rs_span(x0: *mut i64, x1: *mut i64, q: u32) {
    // SAFETY: valid per contract.
    unsafe { (*x0, *x1) = span(*x0, *x1, q) }
}

/// An offset and a size inside a texture side of `side` pixels (a copy or clear region) in image pixels, `None` when
/// nothing of it is inside. The result lies inside the image's side ([`pn_tex_rs_dim`]), so a region valid for the texture
/// is valid for the image. The region is cut to the texture before it is scaled: one that starts past the last pixel has
/// nothing inside (it was answered with the image's last pixel), and one that starts before pixel 0 keeps what it covers
/// (below 1x its span rounded to nothing).
fn region(off: i32, len: i32, side: u32, q: u32) -> Option<(i32, i32)> {
    if len <= 0 {
        return None;
    }
    let lim = i64::from(pn_tex_rs_dim(side, q));
    let a = i64::from(off).max(0);
    let b = (i64::from(off) + i64::from(len)).min(i64::from(side));
    if b <= a {
        return None;
    }
    let (mut a, mut b) = span(a, b, q);
    b = b.min(lim);
    if a >= lim {
        (a, b) = (lim - 1, lim); // the forced single pixel of a span at the texture's last pixel
    }
    Some((a as i32, b.wrapping_sub(a) as i32))
}

/// An offset and a size inside a texture side of `side` pixels made image pixels, cut to the texture: 1, or 0 with both as
/// they were when nothing of it is inside.
///
/// # Safety
/// `off` and `len` must be valid for reads and writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_rs_region(
    off: *mut i32,
    len: *mut i32,
    side: u32,
    q: u32,
) -> c_int {
    // SAFETY: valid per contract.
    unsafe {
        let Some(r) = region(*off, *len, side, q) else {
            return 0;
        };
        (*off, *len) = r;
    }
    1
}

/// The bytes a scaled image takes for one that takes `bytes` at 1x (an estimate before it is made: the memory limit's
/// question).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_rs_bytes(bytes: u64, q: u32) -> u64 {
    bytes.wrapping_mul(q.into()).wrapping_mul(q.into()) / 16
}

pub const PN_TEX_RS_DENY_MAX: usize = 2048;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTexRsShape {
    pub w: u32,
    pub h: u32,
    pub fmt: u32,
    pub flags: u32,
    pub why: u8,
}

/// Shapes that are not scaled again: a texture of this size, format and flags was scaled and then used in a way a scaled
/// image does not take (`vka_resscale.inc` `rs_set_locked`'s reasons), so the next image of that shape is made at 1x and
/// nothing changes scale back and forth. For the run. A full table denies nothing new (the images then keep changing when
/// the use comes again, each change logged). All zero is empty.
#[repr(C)]
pub struct PnTexRsDeny {
    pub n: u32,
    pub e: [PnTexRsShape; PN_TEX_RS_DENY_MAX],
}

impl PnTexRsDeny {
    fn has(&self, w: u32, h: u32, fmt: u32, flags: u32) -> bool {
        self.e
            .iter()
            .take(self.n as usize)
            .any(|e| e.w == w && e.h == h && e.fmt == fmt && e.flags == flags)
    }
}

/// Recheck an already reduced colour/depth pair against later uses at 1x.
/// Normally both shapes must be denied. A float depth pass can also write
/// depth as R32 colour. Its D32 denial alone must bring both back to 1x
/// or the two representations sample different grids after a pass change.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_rs_pair_denied(
    t: &PnTexRsDeny,
    color: PnTexRsShape,
    depth: PnTexRsShape,
) -> bool {
    const R32_SFLOAT: u32 = 100;
    const D32_SFLOAT: u32 = 126;
    let denied = |s: PnTexRsShape| t.has(s.w, s.h, s.fmt, s.flags);
    denied(depth) && ((color.fmt == R32_SFLOAT && depth.fmt == D32_SFLOAT) || denied(color))
}

/// Whether the shape is kept at 1x.
///
/// # Safety
/// `t` must point to a table nobody writes meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_rs_denied(
    t: *const PnTexRsDeny,
    w: u32,
    h: u32,
    fmt: u32,
    flags: u32,
) -> bool {
    // SAFETY: valid per contract.
    unsafe { &*t }.has(w, h, fmt, flags)
}

/// Keeps the shape at 1x: 1 = added, 0 = there already (its first reason stays), -1 = full.
///
/// # Safety
/// `t` must point to a table nobody else uses meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_rs_deny(
    t: *mut PnTexRsDeny,
    w: u32,
    h: u32,
    fmt: u32,
    flags: u32,
    why: u8,
) -> c_int {
    // SAFETY: valid and unshared per contract.
    let t = unsafe { &mut *t };
    if t.has(w, h, fmt, flags) {
        return 0;
    }
    let Some(e) = t.e.get_mut(t.n as usize) else {
        return -1;
    };
    *e = PnTexRsShape {
        w,
        h,
        fmt,
        flags,
        why,
    };
    t.n += 1;
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    const QS: [u32; 6] = [2, 3, 4, 5, 6, 8];

    #[test]
    fn the_factor_is_one_of_those_offered() {
        let cases = [
            (c"", 4),
            (c"1", 4),
            (c"1.0", 4),
            (c"0.5", 2),
            (c".5", 2),
            (c"0.75", 3),
            (c"1.25", 5),
            (c"1.5", 6),
            (c"2", 8),
            (c"2.0", 8),
            (c"3", 4),
            (c"0", 4),
            (c"-1.5", 4),
            (c"abc", 4),
            (c"1.4", 4),
            (c"0.6", 4),
            (c"1e9", 4),
            (c"nan", 4),
            (c"1.5x", 6),
            (c" 1.5", 6),
            (c"0x1p1", 8),
        ];
        for (s, q) in cases {
            assert_eq!(unsafe { pn_tex_rs_parse(s.as_ptr()) }, q, "{s:?}");
        }
        assert_eq!(unsafe { pn_tex_rs_parse(core::ptr::null()) }, 4);
    }

    #[test]
    fn image_sides_and_bytes() {
        let dims = |w, h, q| (pn_tex_rs_dim(w, q), pn_tex_rs_dim(h, q));
        assert_eq!(dims(1920, 1080, 6), (2880, 1620));
        assert_eq!(dims(1280, 720, 6), (1920, 1080), "the 1080p panel");
        assert_eq!(dims(1920, 1080, 3), (1440, 810));
        assert_eq!(dims(1600, 900, 5), (2000, 1125));
        assert_eq!((dims(1, 1, 2), pn_tex_rs_dim(1, 3)), ((1, 1), 1));
        assert_eq!(pn_tex_rs_dim(0, 8), 1, "a side is at least 1");
        assert_eq!(pn_tex_rs_dim(16384, 8), 32768);
        for q in QS {
            for v in 1..5000 {
                assert_eq!(pn_tex_rs_dim(v, q), (v * q / 4).max(1), "{v} at {q}");
            }
        }
        let bytes = [2, 4, 6, 8].map(|q| pn_tex_rs_bytes(1000, q));
        assert_eq!(bytes, [250, 1000, 2250, 4000], "by the factor squared");
    }

    #[test]
    fn edges_round_toward_minus_infinity() {
        assert_eq!([0, 1, 2, 3, -1, -2].map(|v| px(v, 6)), [0, 1, 3, 4, -2, -3]);
        assert_eq!((px(-1, 2), px(-4, 3)), (-1, -3));
        for q in QS {
            for v in -3000..3000 {
                let (p, x) = (px(v, q), v * i64::from(q));
                assert!(p * 4 <= x && (p + 1) * 4 > x, "{v} at {q}: {p}");
                assert!(px(v + 1, q) >= p);
            }
        }
    }

    /// Spans that tile a side still tile it: no gap, and an overlap only where a span was forced to one pixel.
    #[test]
    fn touching_spans_still_touch() {
        for q in QS {
            for side in 1..=97i64 {
                let lim = i64::from(pn_tex_rs_dim(side as u32, q));
                for step in 1..=9 {
                    let (mut prev, mut x) = (0, 0);
                    while x < side {
                        let (a, b) = span(x, (x + step).min(side), q);
                        assert!(a <= prev, "gap before {x} of {side} at {q}");
                        assert!(b > a, "empty at {x} of {side} at {q}");
                        assert!(q < 4 || a == prev, "overlap at {x} of {side} at {q}");
                        prev = b;
                        x += step;
                    }
                    assert!(
                        prev == lim || q < 4 && prev <= lim + 1,
                        "{side} at {q} ends at {prev}, the image at {lim}"
                    );
                }
                assert_eq!(span(0, side, q), (0, lim), "the whole side");
            }
        }
        let (mut a, mut b) = (5, 5);
        unsafe { pn_tex_rs_span(&mut a, &mut b, 6) };
        assert_eq!((a, b), (7, 7), "an empty span stays empty");
        let (a, b) = span(7, 3, 2);
        assert!(b <= a, "a negative span stays empty");
    }

    #[test]
    fn a_region_of_the_texture_is_inside_the_image() {
        for q in QS {
            for side in 1..=40i32 {
                let lim = pn_tex_rs_dim(side as u32, q) as i32;
                let at = |off, len| region(off, len, side as u32, q);
                for x in 0..side {
                    for w in 1..=side - x {
                        let (o, l) = at(x, w).unwrap();
                        assert!(o >= 0 && l >= 1 && o + l <= lim, "{x}+{w} of {side} at {q}");
                        assert!(q != 4 || (o, l) == (x, w), "1x changes nothing");
                    }
                }
                assert_eq!(at(0, side), Some((0, lim)), "the whole texture");
                assert_eq!(at(side, 8), None, "past the last pixel");
                assert_eq!(at(side + 24, 1), None);
                let (o, l) = at(side - 1, 8).unwrap();
                assert!(o >= 0 && l >= 1 && o + l == lim, "from the last pixel");
                let (o, l) = at(-3, 4).unwrap();
                assert!(o == 0 && (1..=lim).contains(&l), "cut at pixel 0");
                assert_eq!(at(-8, 8), None, "ends at pixel 0");
            }
        }
        assert_eq!((region(0, 0, 16, 6), region(0, -4, 16, 6)), (None, None));
        assert_eq!(
            region(1900, 40, 1920, 6),
            Some((2850, 30)),
            "cut to the image"
        );
        assert_eq!(region(i32::MAX, i32::MAX, 16, 6), None);

        let (mut o, mut l) = (16, 8);
        assert_eq!(unsafe { pn_tex_rs_region(&mut o, &mut l, 16, 6) }, 0);
        assert_eq!((o, l), (16, 8), "left as they were");
        assert_eq!(unsafe { pn_tex_rs_region(&mut o, &mut l, 32, 6) }, 1);
        assert_eq!((o, l), (24, 12));
    }

    /// Two rectangles of one size at different offsets round to within a pixel of each other (rt-vk-backend `exec/blits.rs`
    /// takes the smaller extent for a plain copy).
    #[test]
    fn equal_sizes_stay_within_a_pixel() {
        for q in QS {
            for w in 1..64 {
                let sizes = (0..16).map(|x| region(x, w, 256, q).unwrap().1);
                let (lo, hi) = (sizes.clone().min().unwrap(), sizes.max().unwrap());
                assert!(hi - lo <= 1, "{w} at {q}: {lo} to {hi}");
            }
        }
    }

    #[test]
    fn late_pair_denial_requires_exact_shapes_except_for_float_depth_color() {
        let mut t = PnTexRsDeny {
            n: 0,
            e: [PnTexRsShape::default(); PN_TEX_RS_DENY_MAX],
        };
        let color = PnTexRsShape {
            w: 800,
            h: 450,
            fmt: 37,
            flags: 8,
            why: 0,
        };
        let depth = PnTexRsShape { fmt: 126, ..color };
        let float = PnTexRsShape { fmt: 100, ..color };
        assert!(!pn_tex_rs_pair_denied(&t, float, depth));
        t.e[0] = depth;
        t.n = 1;
        assert!(pn_tex_rs_pair_denied(&t, float, depth));
        assert!(!pn_tex_rs_pair_denied(&t, color, depth));
        t.e[1] = color;
        t.n = 2;
        assert!(pn_tex_rs_pair_denied(&t, color, depth));
        let other = PnTexRsShape { flags: 0, ..depth };
        assert!(!pn_tex_rs_pair_denied(&t, color, other));
        assert!(!pn_tex_rs_pair_denied(&t, float, other));
        t.e[0].fmt = 124;
        assert!(!pn_tex_rs_pair_denied(&t, float, t.e[0]));
    }

    #[test]
    fn a_denied_shape_stays_denied() {
        let mut t = PnTexRsDeny {
            n: 0,
            e: [PnTexRsShape::default(); PN_TEX_RS_DENY_MAX],
        };
        let deny = |t: &mut PnTexRsDeny, w, h, fmt, flags, why| unsafe {
            pn_tex_rs_deny(t, w, h, fmt, flags, why)
        };
        let denied =
            |t: &PnTexRsDeny, w, h, fmt, flags| unsafe { pn_tex_rs_denied(t, w, h, fmt, flags) };
        assert!(!denied(&t, 1280, 720, 37, 8));
        assert!(!denied(&t, 0, 0, 0, 0), "an unused entry is no shape");
        assert_eq!(deny(&mut t, 1280, 720, 37, 8, 2), 1);
        assert_eq!(deny(&mut t, 1280, 720, 37, 8, 3), 0);
        assert_eq!((t.n, t.e[0].why), (1, 2), "its first reason stays");
        assert!(denied(&t, 1280, 720, 37, 8));
        for (w, h, fmt, flags) in [
            (1280, 720, 37, 0),
            (1280, 720, 44, 8),
            (1280, 721, 37, 8),
            (1281, 720, 37, 8),
        ] {
            assert!(!denied(&t, w, h, fmt, flags), "another shape");
        }
        for i in 1..PN_TEX_RS_DENY_MAX as u32 {
            assert_eq!(deny(&mut t, i, 1, 1, 0, 0), 1);
        }
        assert_eq!(deny(&mut t, 9999, 9, 9, 9, 0), -1, "full");
        assert_eq!(t.n as usize, PN_TEX_RS_DENY_MAX);
        assert_eq!(deny(&mut t, 1280, 720, 37, 8, 0), 0);
        assert!(denied(&t, 255, 1, 1, 0));
        assert!(denied(&t, 1000, 1, 1, 0));
        assert!(denied(&t, (PN_TEX_RS_DENY_MAX - 1) as u32, 1, 1, 0));
    }
}
