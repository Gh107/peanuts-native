// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Multi-GPU HAL and BC1-BC7 fallback primitives (incorporating driver tables from igawa6).

pub mod adaptive;
pub mod bcn;
pub mod clear_readback;
pub mod defaults;
pub mod hal;

pub use adaptive::{
    adapt_init, adapt_step, pn_hal_adapt_init, pn_hal_adapt_step, PnAdaptiveAdvice,
    PnAdaptiveSample, PnAdaptiveState, PnMemPressure, PnThermalLevel,
};
pub use bcn::{
    bcn_format_info, decode_bc1_block, decode_bc2_block, decode_bc3_block, decode_bc4_snorm_block,
    decode_bc4_unorm_block, decode_bc5_snorm_block, decode_bc5_unorm_block, decode_bc6h_block,
    decode_bc7_block, decode_surface, is_bcn_nvn_format, pn_bcn_decode_surface,
    pn_bcn_format_info, pn_bcn_is_nvn_format, PnBcnFormatInfo, PnBcnTargetFormat,
};
pub use clear_readback::{check_clear_readback, pn_gfx_clear_readback_check, rgba8_max_diff};
pub use defaults::{
    backend_defaults, backend_from_u8, pn_hal_backend_defaults, qcom_driver_before_512_800,
    PnBackendDefaults, PnBackendDefaultsInput, PN_BACKEND_DEFAULTS_VERSION,
};
pub use hal::{
    backend_name_str, bcn_needs_fallback, bcn_nvn_bit, classify_backend, evaluate_hal,
    lsfg_defaults_for_backend, mem_strategy_name_str, pn_hal_backend_name,
    pn_hal_bcn_needs_fallback, pn_hal_bcn_nvn_bit, pn_hal_classify_backend, pn_hal_evaluate,
    pn_hal_lsfg_defaults, pn_hal_mem_strategy_name, pn_hal_tex_cache_cap_mb, tex_cache_cap_mb,
    PnDeviceTier, PnGpuBackend, PnHalProbeInput, PnHalProfile, PnLsfgDefaults, PnMemStrategy,
    PN_BCN_MASK_ALL, PN_BCN_MASK_NONE, PN_QUIRK_HOST_SIGNALED_TIMELINE, PN_QUIRK_NONE,
    PN_QUIRK_NO_D24_S8, PN_QUIRK_NO_IMAGE_ALIASING, PN_QUIRK_NO_MIDPASS_SPLIT,
    PN_QUIRK_NO_NATIVE_BCN, PN_QUIRK_NO_NULL_DESCRIPTOR, PN_QUIRK_NO_PLACED_MEMORY,
    PN_QUIRK_NO_SAMPLER_MINMAX,
    PN_QUIRK_NO_SPARSE_BINDING, PN_QUIRK_PANEL_REFRESH_CAP,
    PN_QUIRK_FACT_MASK, PN_QUIRK_PREFER_AFBC_READONLY, PN_QUIRK_RESERVED_MASK,
    PN_QUIRK_SCALED_VERTEX_CVT, PN_QUIRK_SLOW_DYNAMIC_PIPELINE,
    PN_QUIRK_SMALL_PUSH_CONSTANTS, VK_API_1_3, VK_DRIVER_ID_ARM_PROPRIETARY,
    VK_DRIVER_ID_IMAGINATION_PROPRIETARY, VK_DRIVER_ID_MESA_PANVK, VK_DRIVER_ID_MESA_RADV,
    VK_DRIVER_ID_MESA_TURNIP, VK_DRIVER_ID_QUALCOMM_PROPRIETARY, VK_DRIVER_ID_SAMSUNG_PROPRIETARY,
    VK_VENDOR_AMD, VK_VENDOR_ARM, VK_VENDOR_IMG, VK_VENDOR_QUALCOMM, VK_VENDOR_SAMSUNG,
};
