// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Selection of fixed-point colour targets for depth-only blend workarounds
//! (`DM_VK_DEPTH_ONLY_BLEND` in `engine/gfx/vk_android/vka_pso.c`).

/// Unsigned normalized and sRGB core Vulkan 1.0 colour formats.
///
/// Blending clamps sources to the format range before multiplying by `ZERO`, preventing NaN/Inf
/// outputs from reaching the target; signed normalized formats are excluded because `ONE` times
/// `-128` (`-1.0`) can turn into `-127`.
const FIXED_POINT_FORMATS: [u32; 28] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 15, 16, 22, 23, 29, 30, 36, 37, 43, 44, 50, 51, 57, 58, 64, 70, 77,
    84, 91,
];

/// Returns `true` when `vk_format` is a supported unsigned normalized or sRGB colour format.
pub fn pn_pso_zonly_fixed(vk_format: u32) -> bool {
    FIXED_POINT_FORMATS.contains(&vk_format)
}

/// A `VkFormat`'s class for colour outputs: 1 UINT, 2 SINT, 0 the rest (float, normalized, scaled). Each UINT format of
/// the core list is followed by its SINT twin.
pub fn pn_pso_vk_int_class(vk_format: u32) -> i32 {
    const UINT: [u32; 21] = [
        13, 20, 27, 34, 41, 48, 55, 62, 68, 74, 81, 88, 95, 98, 101, 104, 107, 110, 113, 116, 119,
    ];
    if UINT.contains(&vk_format) {
        1
    } else if UINT.contains(&vk_format.wrapping_sub(1)) {
        2
    } else {
        0
    }
}

/// Returns a bitmask of colour targets (bits `0..8`) whose pixel shader output is float-class.
///
/// `fout_types` encodes 2 bits per target (`0` = float, `1` = sint, `2` = uint).
pub fn pn_pso_zonly_float_outs(fout_types: u32, uint_mask: u32, all_uint: bool) -> u32 {
    if all_uint {
        return 0;
    }
    let mut r = 0u32;
    for i in 0..8u32 {
        if ((uint_mask >> i) & 1) == 0 && ((fout_types >> (2 * i)) & 3) == 0 {
            r |= 1u32 << i;
        }
    }
    r
}

/// Returns a bitmask of colour targets (bits `0..8`) to write via `ZERO, ONE` blend: none when any has a write mask.
pub fn pn_pso_zonly_targets(fmt: &[u32], mask: &[u8], fout_mask: u32, blendable: u32) -> u32 {
    if mask.iter().any(|&m| m != 0) {
        return 0;
    }
    let takes = |i: usize, f: u32| (fout_mask & blendable) >> i & 1 != 0 && pn_pso_zonly_fixed(f);
    let bit = |(i, &f)| u32::from(takes(i, f)) << i;
    fmt.iter().enumerate().map(bit).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_formats_by_class() {
        let class = |f: [u32; 4]| f.map(pn_pso_vk_int_class);
        assert_eq!(class([13, 41, 98, 119]), [1; 4], "UINT");
        assert_eq!(class([14, 42, 99, 120]), [2; 4], "SINT");
        assert_eq!(class([0, 37, 97, 122]), [0; 4]);
    }

    const RGBA8: u32 = 37;
    const RGBA8_SNORM: u32 = 38;
    const RGBA8UI: u32 = 41;
    const SRGB8: u32 = 43;
    const BGRA8: u32 = 44;
    const A2B10G10R10: u32 = 64;
    const R16_SNORM: u32 = 71;
    const RGBA16F: u32 = 97;
    const R32F: u32 = 100;
    const B10G11R11: u32 = 122;

    #[test]
    fn fixed_point_table_matches_exact_set() {
        assert_eq!(FIXED_POINT_FORMATS.len(), 28);
        for f in 0..=150u32 {
            assert_eq!(pn_pso_zonly_fixed(f), FIXED_POINT_FORMATS.contains(&f));
        }
        assert!(!pn_pso_zonly_fixed(RGBA8_SNORM));
        assert!(!pn_pso_zonly_fixed(R16_SNORM));
        assert!(!pn_pso_zonly_fixed(RGBA8UI));
        assert!(!pn_pso_zonly_fixed(RGBA16F));
        assert!(!pn_pso_zonly_fixed(R32F));
        assert!(!pn_pso_zonly_fixed(B10G11R11));
    }

    #[test]
    fn float_outs_filters_non_float_and_uint_masks() {
        assert_eq!(pn_pso_zonly_float_outs(0, 0, false), 0xff);
        assert_eq!(pn_pso_zonly_float_outs((2 << 2) | (1 << 4), 0, false), 0xf9);
        assert_eq!(pn_pso_zonly_float_outs(0, 0x5, false), 0xfa);
        assert_eq!(pn_pso_zonly_float_outs(0, 0, true), 0);
        assert_eq!(pn_pso_zonly_float_outs(0xffff, 0, false), 0);
    }

    #[test]
    fn targets_selection() {
        let none = [0; 8];
        let all = |fmt: &[u32]| pn_pso_zonly_targets(fmt, &none[..fmt.len()], 0xff, 0xff);
        assert_eq!(all(&[]), 0);
        assert_eq!(all(&[RGBA8, RGBA8]), 3);
        assert_eq!(all(&[RGBA16F, R32F, B10G11R11, RGBA8UI]), 0);
        assert_eq!(all(&[RGBA16F, SRGB8, A2B10G10R10]), 6);
        assert_eq!(all(&[RGBA8, 0, 0, 0, 0, 0, 0, 0]), 1);
        assert_eq!(all(&[RGBA8_SNORM, R16_SNORM, RGBA8]), 4);
        assert_eq!(all(&[RGBA8; 8]), 0xff);
        // a channel written; written by the shader and blendable only; an integer output
        assert_eq!(pn_pso_zonly_targets(&[RGBA8, RGBA8], &[0, 8], 3, 3), 0);
        assert_eq!(
            pn_pso_zonly_targets(&[RGBA8, BGRA8, RGBA8], &[0; 3], 5, 3),
            1
        );
        let float = pn_pso_zonly_float_outs(2, 0, false);
        assert_eq!(pn_pso_zonly_targets(&[RGBA8, RGBA8], &[0, 0], float, 3), 2);
    }
}
