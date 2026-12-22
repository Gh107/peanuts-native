// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! DrawTexture coverage and normalized source mapping, one axis at a time.

#[repr(C)]
#[derive(Default)]
pub struct PnDrawAxis {
    pub start: i32,
    pub len: u32,
    pub scale: f32,
    pub bias: f32,
}

/// Integer edges follow scaled scissor coverage. Fractional edges preserve the
/// physical-to-guest ratio. A zero quarter-scale means an unscaled destination.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_draw_axis(
    mut a: f64,
    mut b: f64,
    u: f64,
    v: f64,
    guest: u32,
    physical: u32,
    source: u32,
    q: u32,
    clip: i32,
    extent: u32,
) -> PnDrawAxis {
    if guest == 0 || physical == 0 || source == 0 || a == b {
        return PnDrawAxis::default();
    }
    if q != 0 {
        if a.fract() != 0.0 || b.fract() != 0.0 {
            let ratio = physical as f64 / guest as f64;
            a *= ratio;
            b *= ratio;
        } else if guest != 1 || q >= 4 {
            let reversed = a > b;
            let (x, y) = (a.min(b), a.max(b));
            let factor = q as f64 / 4.0;
            let (mut lo, mut hi) = ((x * factor).floor(), (y * factor).floor());
            if x < guest as f64 && y > 0.0 {
                lo = lo.min((physical - 1) as f64);
                hi = hi.max(lo.max(0.0) + 1.0);
            }
            (a, b) = if reversed { (hi, lo) } else { (lo, hi) };
        }
    }
    let left = (a.min(b) - 0.5).ceil().max(clip as f64);
    let right = (a.max(b) - 0.5)
        .ceil()
        .min(clip as f64 + extent as f64)
        .min(physical as f64);
    if right <= left {
        return PnDrawAxis::default();
    }
    let slope = (v - u) / (b - a);
    PnDrawAxis {
        start: left as i32,
        len: (right - left) as u32,
        scale: (slope * (right - left) / source as f64) as f32,
        bias: ((u + slope * (left - a)) / source as f64) as f32,
    }
}

#[test]
fn scaled_clipped_and_mirrored() {
    let axis = |x, y| pn_rg_draw_axis(x, y, 0., 8., 129, 64, 8, 2, 0, 64);
    let last = axis(128., 129.);
    assert_eq!((last.start, last.len, last.scale), (63, 1, 1.));
    let reversed = axis(129., 128.);
    assert_eq!(
        (reversed.start, reversed.scale, reversed.bias),
        (63, -1., 1.)
    );
    assert_eq!(axis(-2., 1.).len, 1);
    assert_eq!(axis(130., 131.).len, 0);
    assert_eq!(
        pn_rg_draw_axis(0., 128., 0., 1., 128, 16, 1, 2, 0, 64).len,
        16
    );
    assert_eq!(axis(0.25, 3.75).len, 2);
    let clipped = pn_rg_draw_axis(0., 8., 0., 8., 8, 8, 8, 0, 2, 4);
    assert_eq!((clipped.scale, clipped.bias), (0.5, 0.25));
}

#[repr(C)]
pub struct PnDrawTopology {
    pub topology: i32,
    pub expand: i32,
}

/// NVN primitive to VkPrimitiveTopology. Quads need triangle indices,
/// line loops need a closing index, and invalid values reject the draw.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_topology(primitive: i32) -> PnDrawTopology {
    let (topology, expand) = match primitive {
        0 | 1 => (primitive, 0),
        2 => (2, 2),
        3 => (2, 0),
        4 => (3, 0),
        5 | 8 => (4, 0),
        6 | 9 => (5, 0),
        7 => (3, 1),
        10..=14 => (primitive - 4, 0),
        _ => (0, -1),
    };
    PnDrawTopology { topology, expand }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_topology_class(topology: i32) -> i32 {
    match topology {
        0 | 10 => topology,
        1 | 2 | 6 | 7 => 1,
        _ => 3,
    }
}

#[test]
fn primitive_modes() {
    for (i, expected) in [0, 1, 2, 2, 3, 4, 5, 3, 4, 5, 6, 7, 8, 9, 10]
        .into_iter()
        .enumerate()
    {
        let mode = pn_rg_topology(i as i32);
        assert_eq!(mode.topology, expected);
        assert_eq!(
            mode.expand,
            match i {
                2 => 2,
                7 => 1,
                _ => 0,
            }
        );
    }
    assert_eq!(pn_rg_topology(-1).expand, -1);
    assert_eq!(pn_rg_topology_class(7), 1);
    assert_eq!(pn_rg_topology_class(10), 10);
}
