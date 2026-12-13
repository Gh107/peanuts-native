// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Frame generation readiness, slab planning, closed-loop pacer, and safe PE shader extractor
// (integrating readiness/pacer models from igawa6 and Eden / lsfg-vk performance shader ABI).

pub mod lossless_pe;
pub mod pacer;
pub mod readiness;
pub mod slab;

pub use lossless_pe::{
    extract_pe_shaders, pn_fg_extract_pe_shaders, pn_fg_free_shader_archive, pn_fg_pe_status_name,
    pn_fg_validate_pe_bytes, renumber_spirv_bindings, required_shader_ids, validate_pe_bytes,
    PnLsfgShaderArchive, PnLsfgShaderModule, PnPeStatus, PN_LSFG_NATIVE_FP16_OFFSET,
    PN_LSFG_NMODULES, PN_LSFG_SH_GENERATE, PN_LSFG_SH_MIPMAPS,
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
