// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The Vulkan format of an NVN vertex format.
//!
//! Vulkan wants the format and the shader's input in one class. An integer format into a float input keeps its own format:
//! Maxwell's fetch puts the integer's bits in the register, which the shader bit-casts, so the vertex module is rewritten
//! to declare that input as an integer vector (`rt-pso` `vin_retype`).

const DMSH_VK_TYPE_FLOAT: i32 = 0;
const DMSH_VK_TYPE_SINT: i32 = 1;
const DMSH_VK_TYPE_UINT: i32 = 2;

const VK_FORMAT_UNDEFINED: u32 = 0;
const VK_FORMAT_B8G8R8A8_UNORM: u32 = 44;
const VK_FORMAT_A2B10G10R10_UNORM_PACK32: u32 = 64;
const VK_FORMAT_A2B10G10R10_SNORM_PACK32: u32 = 65;
const VK_FORMAT_R32_UINT: u32 = 98;
const VK_FORMAT_R32_SINT: u32 = 99;
const VK_FORMAT_B10G11R11_UFLOAT_PACK32: u32 = 122;

/// NVN vertex formats 0x01-0x30: four rows (1-4 components) of
/// `{UNORM8, SNORM8, UINT8, SINT8, FLOAT16, UNORM16, SNORM16, UINT16, SINT16, FLOAT32, UINT32, SINT32}`.
const VROW: [[u32; 12]; 4] = [
    [9, 10, 13, 14, 76, 70, 71, 74, 75, 100, 98, 99],
    [16, 17, 20, 21, 83, 77, 78, 81, 82, 103, 101, 102],
    [23, 24, 27, 28, 90, 84, 85, 88, 89, 106, 104, 105],
    [37, 38, 41, 42, 97, 91, 92, 95, 96, 109, 107, 108],
];

/// `[components][8 / 16 bits][unsigned / signed]`.
const VSCALED: [[[u32; 2]; 2]; 4] = [
    [[11, 12], [72, 73]],
    [[18, 19], [79, 80]],
    [[25, 26], [86, 87]],
    [[39, 40], [93, 94]],
];

/// `DMSH_VK_TYPE_*` of each `VROW` column.
const CLS: [i32; 12] = [0, 0, 2, 1, 0, 0, 0, 2, 1, 0, 2, 1];

/// Maps an NVN vertex format `fmt` for shader input class `want` (`DMSH_VK_TYPE_*`).
///
/// Returns `(vk_format, changed, retype, cvt)`: the `VkFormat`, 0 = not mapped; whether it is another class's, so that
/// values may differ from Maxwell's; the class the input is retyped as, 0 = not; and whether the shader converts it to
/// floats then (an integer read as its value, fetched as an integer with `vin_scaled_cvt`).
pub(crate) fn vin_format(fmt: i32, want: i32, vin_scaled_cvt: bool) -> (u32, i32, i32, i32) {
    let mut changed = 0i32;
    let n: usize;
    let col: usize;

    if (0x01..=0x30).contains(&fmt) {
        n = ((fmt - 1) / 12 + 1) as usize;
        col = ((fmt - 1) % 12) as usize;
    } else if (0x51..=0x68).contains(&fmt) {
        let i = (fmt - 0x51) >> 1;
        let sg = (fmt - 0x51) & 1;
        let bits = 8 << (i % 3);
        n = (i / 3 + 1) as usize;
        col = if bits == 8 {
            (2 + sg) as usize
        } else if bits == 16 {
            (7 + sg) as usize
        } else {
            (10 + sg) as usize
        };
        if bits < 32 && want == DMSH_VK_TYPE_FLOAT && vin_scaled_cvt {
            let retype = if sg != 0 {
                DMSH_VK_TYPE_SINT
            } else {
                DMSH_VK_TYPE_UINT
            };
            return (VROW[n - 1][col], 0, retype, 1);
        }
        if bits < 32 && want == DMSH_VK_TYPE_FLOAT {
            return (
                VSCALED[n - 1][usize::from(bits == 16)][sg as usize],
                0,
                0,
                0,
            );
        }
        changed = i32::from(want == DMSH_VK_TYPE_FLOAT);
        if want == DMSH_VK_TYPE_FLOAT {
            return (VROW[n - 1][col], changed, 0, 0);
        }
    } else {
        let p = match fmt {
            0x3D => VK_FORMAT_A2B10G10R10_UNORM_PACK32,
            0x69 => VK_FORMAT_A2B10G10R10_SNORM_PACK32,
            0x3F => VK_FORMAT_B10G11R11_UFLOAT_PACK32,
            0x9A => VK_FORMAT_B8G8R8A8_UNORM,
            _ => VK_FORMAT_UNDEFINED,
        };
        if p != VK_FORMAT_UNDEFINED && want != DMSH_VK_TYPE_FLOAT {
            let out = if want == DMSH_VK_TYPE_UINT {
                VK_FORMAT_R32_UINT
            } else {
                VK_FORMAT_R32_SINT
            };
            return (out, 1, 0, 0);
        }
        return (p, 0, 0, 0);
    }

    if CLS[col] == want {
        return (VROW[n - 1][col], changed, 0, 0);
    }
    if want == DMSH_VK_TYPE_FLOAT {
        return (VROW[n - 1][col], changed, CLS[col], 0);
    }
    changed = 1;
    let bits = if col < 4 {
        8
    } else if col < 9 {
        16
    } else {
        32
    };
    let base = if bits == 8 {
        2
    } else if bits == 16 {
        7
    } else {
        10
    };
    (
        VROW[n - 1][base + usize::from(want == DMSH_VK_TYPE_SINT)],
        changed,
        0,
        0,
    )
}

// tests/c_state.rs compares it with the C too, in the draws' attributes.
#[cfg(test)]
mod tests {
    use super::*;

    fn ref_vin_format(f: i32, want: i32, vin_scaled_cvt: bool) -> (u32, i32, i32, i32) {
        let mut changed = 0;
        let (n, col) = if (0x01..=0x30).contains(&f) {
            (((f - 1) / 12 + 1) as usize, ((f - 1) % 12) as usize)
        } else if (0x51..=0x68).contains(&f) {
            let i = (f - 0x51) >> 1;
            let sg = (f - 0x51) & 1;
            let bits = 8 << (i % 3);
            let n = (i / 3 + 1) as usize;
            let col = if bits == 8 {
                (2 + sg) as usize
            } else if bits == 16 {
                (7 + sg) as usize
            } else {
                (10 + sg) as usize
            };
            if bits < 32 && want == DMSH_VK_TYPE_FLOAT && vin_scaled_cvt {
                return (
                    VROW[n - 1][col],
                    0,
                    if sg != 0 {
                        DMSH_VK_TYPE_SINT
                    } else {
                        DMSH_VK_TYPE_UINT
                    },
                    1,
                );
            }
            if bits < 32 && want == DMSH_VK_TYPE_FLOAT {
                return (
                    VSCALED[n - 1][usize::from(bits == 16)][sg as usize],
                    0,
                    0,
                    0,
                );
            }
            changed = i32::from(want == DMSH_VK_TYPE_FLOAT);
            if want == DMSH_VK_TYPE_FLOAT {
                return (VROW[n - 1][col], changed, 0, 0);
            }
            (n, col)
        } else {
            let p = match f {
                0x3D => 64,
                0x69 => 65,
                0x3F => 122,
                0x9A => 44,
                _ => 0,
            };
            if p != 0 && want != DMSH_VK_TYPE_FLOAT {
                return (if want == DMSH_VK_TYPE_UINT { 98 } else { 99 }, 1, 0, 0);
            }
            return (p, 0, 0, 0);
        };
        let cls: [i32; 12] = [0, 0, 2, 1, 0, 0, 0, 2, 1, 0, 2, 1];
        if cls[col] == want {
            return (VROW[n - 1][col], changed, 0, 0);
        }
        if want == DMSH_VK_TYPE_FLOAT {
            return (VROW[n - 1][col], changed, cls[col], 0);
        }
        changed = 1;
        let bits = if col < 4 {
            8
        } else if col < 9 {
            16
        } else {
            32
        };
        let base = if bits == 8 {
            2
        } else if bits == 16 {
            7
        } else {
            10
        };
        (
            VROW[n - 1][base + usize::from(want == DMSH_VK_TYPE_SINT)],
            changed,
            0,
            0,
        )
    }

    #[test]
    fn exhaustive_all_1536_combinations_match_c_table() {
        let mut checked = 0usize;
        for fmt in 0..=0xff {
            for want in 0..3 {
                for vin_scaled_cvt in [false, true] {
                    assert_eq!(
                        vin_format(fmt, want, vin_scaled_cvt),
                        ref_vin_format(fmt, want, vin_scaled_cvt),
                        "mismatch for fmt={fmt:#x} want={want} vin_scaled_cvt={vin_scaled_cvt}"
                    );
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, 1536);
    }

    #[test]
    fn a_format_nvn_does_not_have_is_not_mapped() {
        for fmt in [-1, 0, 0x100] {
            assert_eq!(vin_format(fmt, DMSH_VK_TYPE_UINT, false), (0, 0, 0, 0));
        }
    }
}
