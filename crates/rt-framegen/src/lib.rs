// Peanuts Native — Frame Generation Runtime Crate
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
// Based on upstream Peanuts Native frame generation by igawa6 (Eden / lsfg-vk).

pub mod lossless_pe;
pub mod pacer;
pub mod readiness;
pub mod slab;

pub use lossless_pe::{
    extract_pe_shaders, pn_fg_extract_pe_shaders, pn_fg_free_lossless_modules,
    pn_fg_free_shader_archive, pn_fg_load_lossless_dll, pn_fg_pe_status_name,
    pn_fg_validate_lossless_dll, pn_fg_validate_pe_bytes, renumber_spirv_bindings,
    required_shader_ids, validate_pe_bytes, PnLsfgShaderArchive, PnLsfgShaderModule, PnPeStatus,
    PN_LSFG_NATIVE_FP16_OFFSET, PN_LSFG_NMODULES, PN_LSFG_SH_GENERATE, PN_LSFG_SH_MIPMAPS,
};
pub use pacer::{
    pn_fg_pacer_init, pn_fg_pacer_reset, pn_fg_pacer_step, PnFgPaceInput, PnFgPaceOutput,
    PnFgPacer, PN_LSFG_MAX_GENERATIONS,
};
pub use readiness::{
    evaluate_readiness, pn_fg_evaluate_readiness, pn_fg_readiness_name, PnLsfgReadiness,
    PnLsfgReadinessInput, PnLsfgReadinessReport,
};
pub use slab::{
    pn_fg_plan_lsfg_chain, PnSlabFormatClass, PnSlabImageSpec, PnSlabPlanSummary, PnSlabPlacement,
    SlabPlanner,
};
