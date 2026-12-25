// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on igawa6's Vulkan format probes in engine/gfx/vk_android/vka_dev.c.
//! Native BC families and software fallback for partial Vulkan implementations.
use crate::hal::{PN_BCN_MASK_ALL, PN_BCN_MASK_NONE, PnHalProbeInput};
use core::ffi::{CStr, c_char};

/// Mask contribution of one BC1..BC7 probe (zero-based), from VkFormatProperties.optimalTilingFeatures.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_bcn_probe_bit(index: u32, features: u32) -> u8 {
    const SAMPLED_IMAGE: u32 = 0x0001;
    const TRANSFER_DST: u32 = 0x8000;
    const REQUIRED: u32 = SAMPLED_IMAGE | TRANSFER_DST;
    if index < 7 && features & REQUIRED == REQUIRED {
        1 << index
    } else {
        0
    }
}

pub(crate) fn effective_mask(input: &PnHalProbeInput) -> u8 {
    if input.force_bcn_fallback {
        PN_BCN_MASK_NONE
    } else if input.bcn_mask_probed {
        input.bcn_native_mask & PN_BCN_MASK_ALL
    } else if input.has_bcn_native {
        PN_BCN_MASK_ALL
    } else {
        PN_BCN_MASK_NONE
    }
}

pub const fn bcn_nvn_bit(nvn_format: i32) -> u8 {
    match nvn_format {
        0x41 | 0x42 | 0x45 | 0x46 => 1 << 0,
        0x43 | 0x47 => 1 << 1,
        0x44 | 0x48 => 1 << 2,
        0x49 | 0x4A => 1 << 3,
        0x4B | 0x4C => 1 << 4,
        0x4F | 0x50 => 1 << 5,
        0x4D | 0x4E => 1 << 6,
        _ => 0,
    }
}

pub const fn bcn_needs_fallback(effective_mask: u8, nvn_format: i32) -> bool {
    let bit = bcn_nvn_bit(nvn_format);
    bit != 0 && (effective_mask & bit) == 0
}

/// How BCn textures are sampled, for the log: `software-forced` (`DM_VK_FORCE_BCN_FALLBACK`), `software` (no format
/// native), `native` (every one) or `partial`.
pub fn bcn_mode_name(forced: bool, native_mask: u8) -> &'static CStr {
    match (forced, native_mask & PN_BCN_MASK_ALL) {
        (true, _) => c"software-forced",
        (false, PN_BCN_MASK_NONE) => c"software",
        (false, PN_BCN_MASK_ALL) => c"native",
        _ => c"partial",
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_bcn_mode_name(forced: bool, native_mask: u8) -> *const c_char {
    bcn_mode_name(forced, native_mask).as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_bcn_nvn_bit(nvn_format: i32) -> u8 {
    bcn_nvn_bit(nvn_format)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_bcn_needs_fallback(effective_mask: u8, nvn_format: i32) -> bool {
    bcn_needs_fallback(effective_mask, nvn_format)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_requires_both_optimal_tiling_features() {
        for index in 0..7 {
            for flags in [0, 1, 0x8000, 0x4001] {
                assert_eq!(pn_hal_bcn_probe_bit(index, flags), 0);
            }
            assert_eq!(pn_hal_bcn_probe_bit(index, 0x8001), 1 << index);
            assert_eq!(pn_hal_bcn_probe_bit(index, u32::MAX), 1 << index);
        }
        assert_eq!(pn_hal_bcn_probe_bit(7, u32::MAX), 0);
        assert_eq!(pn_hal_bcn_probe_bit(u32::MAX, u32::MAX), 0);
    }

    #[test]
    fn every_partial_mask_selects_the_correct_nvn_family() {
        let families = [0, 0, 1, 2, 0, 0, 1, 2, 3, 3, 4, 4, 6, 6, 5, 5];
        for mask in 0..=PN_BCN_MASK_ALL {
            let input = PnHalProbeInput {
                bcn_mask_probed: true,
                bcn_native_mask: mask | 0x80,
                ..Default::default()
            };
            let profile = crate::hal::evaluate_hal(&input);
            assert_eq!(profile.bcn_native_mask, mask);
            for (i, family) in families.iter().enumerate() {
                assert_eq!(
                    pn_hal_bcn_needs_fallback(mask, 0x41 + i as i32),
                    mask & (1 << family) == 0
                );
            }
            assert!(!pn_hal_bcn_needs_fallback(mask, 0x51));
            assert_eq!(
                effective_mask(&PnHalProbeInput {
                    force_bcn_fallback: true,
                    ..input
                }),
                0
            );
        }
    }
}
