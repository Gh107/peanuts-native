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
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_zonly_fixed(vk_format: u32) -> bool {
    FIXED_POINT_FORMATS.contains(&vk_format)
}

/// A `VkFormat`'s class for colour outputs: 1 UINT, 2 SINT, 0 the rest (float, normalized, scaled). Each UINT format of
/// the core list is followed by its SINT twin.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_vk_int_class(vk_format: u32) -> i32 {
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
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_zonly_float_outs(
    fout_types: u32,
    uint_mask: u32,
    all_uint: bool,
) -> u32 {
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

/// Returns a bitmask of colour targets (bits `0..8`) to write via `ZERO, ONE` blend.
///
/// Returns `0` when `ncolor <= 0`, either pointer is null, or any target has a non-zero write
/// mask. Clamps `ncolor` to `8`.
///
/// # Safety
/// When `ncolor > 0`, `fmt` and `mask` must point to at least `min(ncolor, 8)` readable elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_zonly_targets(
    ncolor: i32,
    fmt: *const u32,
    mask: *const u8,
    fout_mask: u32,
    blendable: u32,
) -> u32 {
    if ncolor <= 0 || fmt.is_null() || mask.is_null() {
        return 0;
    }
    let count = ncolor.min(8) as usize;
    let fmts = unsafe { std::slice::from_raw_parts(fmt, count) };
    let masks = unsafe { std::slice::from_raw_parts(mask, count) };
    let mut r = 0u32;
    for i in 0..count {
        if masks[i] != 0 {
            return 0;
        }
        if fmts[i] != 0
            && ((fout_mask >> i) & 1) != 0
            && ((blendable >> i) & 1) != 0
            && pn_pso_zonly_fixed(fmts[i])
        {
            r |= 1u32 << i;
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_formats_by_class() {
        let class = |f: [u32; 4]| f.map(|f| pn_pso_vk_int_class(f));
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
    fn targets_selection_and_safety() {
        unsafe {
            assert_eq!(
                pn_pso_zonly_targets(0, std::ptr::null(), std::ptr::null(), 0xff, 0xff),
                0
            );
            assert_eq!(
                pn_pso_zonly_targets(-1, std::ptr::null(), std::ptr::null(), 0xff, 0xff),
                0
            );
            assert_eq!(
                pn_pso_zonly_targets(2, std::ptr::null(), [0u8, 0].as_ptr(), 3, 3),
                0
            );
            assert_eq!(
                pn_pso_zonly_targets(2, [RGBA8, RGBA8].as_ptr(), std::ptr::null(), 3, 3),
                0
            );

            assert_eq!(
                pn_pso_zonly_targets(2, [RGBA8, RGBA8].as_ptr(), [0, 0].as_ptr(), 3, 3),
                3
            );
            assert_eq!(
                pn_pso_zonly_targets(2, [RGBA8, RGBA8].as_ptr(), [0, 8].as_ptr(), 3, 3),
                0
            );
            assert_eq!(
                pn_pso_zonly_targets(
                    4,
                    [RGBA16F, R32F, B10G11R11, RGBA8UI].as_ptr(),
                    [0, 0, 0, 0].as_ptr(),
                    0xf,
                    0xf
                ),
                0
            );
            assert_eq!(
                pn_pso_zonly_targets(
                    3,
                    [RGBA16F, SRGB8, A2B10G10R10].as_ptr(),
                    [0, 0, 0].as_ptr(),
                    7,
                    7
                ),
                6
            );
            assert_eq!(
                pn_pso_zonly_targets(3, [RGBA8, BGRA8, RGBA8].as_ptr(), [0, 0, 0].as_ptr(), 5, 3),
                1
            );
            assert_eq!(
                pn_pso_zonly_targets(
                    8,
                    [RGBA8, 0, 0, 0, 0, 0, 0, 0].as_ptr(),
                    [0; 8].as_ptr(),
                    0xff,
                    0xff
                ),
                1
            );
            assert_eq!(
                pn_pso_zonly_targets(
                    3,
                    [RGBA8_SNORM, R16_SNORM, RGBA8].as_ptr(),
                    [0, 0, 0].as_ptr(),
                    7,
                    7
                ),
                4
            );
            // ncolor > 8 is clamped to 8.
            assert_eq!(
                pn_pso_zonly_targets(12, [RGBA8; 8].as_ptr(), [0; 8].as_ptr(), 0xffff, 0xffff),
                0xff
            );
            let fo = 3 & pn_pso_zonly_float_outs(2, 0, false);
            assert_eq!(
                pn_pso_zonly_targets(2, [RGBA8, RGBA8].as_ptr(), [0, 0].as_ptr(), fo, 3),
                2
            );
        }
    }
}
