// Peanuts Native — Frame Generation Runtime Crate
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Frame generation ported from Eden and lsfg-vk.

// Standalone host tests do not link the replay clock or GPU timestamp provider.
#[cfg(any(target_os = "android", feature = "native-replay", test))]
mod fps;
#[cfg(any(target_os = "android", feature = "native-replay", test))]
pub use fps::{nxhost_fps, vka_fps_fg, vka_fps_note};
pub mod backend;
pub mod dll;
pub mod dxbc;
pub mod lossless_pe;
/// cbindgen:ignore
pub mod lsfg4;
pub mod pacer;
/// cbindgen:ignore
pub mod pyramid_spv;
pub mod readiness;
pub mod slab;

pub use backend::{
    ask_name, backend_ask, backend_ask_bytes, backend_name, backend_order, backend_switch,
    effective_api, pn_fg_backend_ask, pn_fg_backend_ask_name, pn_fg_backend_effective_api,
    pn_fg_backend_name, pn_fg_backend_order, pn_fg_backend_state_when_off, pn_fg_backend_switch,
    pn_fg_backend_zfg_context, pn_fg_backend_zfg_phase, pn_fg_backend_zfg_ring,
    pn_fg_backend_zfg_sequence, state_when_off, zfg_context, zfg_phase, zfg_ring, zfg_sequence,
    PN_FG_ASK_AUTO, PN_FG_ASK_LSFG, PN_FG_ASK_LSFG4, PN_FG_ASK_UNKNOWN, PN_FG_ASK_ZEROFG,
    PN_FG_BACKEND_LSFG, PN_FG_BACKEND_LSFG4, PN_FG_BACKEND_ZEROFG, PN_FG_NBACKENDS, PN_FG_ZFG_CONTEXTS, PN_FG_ZFG_GENS,
    PN_FG_ZFG_MAX_CONTEXTS, PN_FG_ZFG_SLOTS,
};
pub use dll::{
    inspect_dll, read_lsfg4, DllContents, Lsfg31, Lsfg4, PN_LSFG4_FIRST, PN_LSFG4_PROGRAMS,
};
pub use lossless_pe::{
    archive_shaders, extract_pe_shaders, pn_fg_extract_pe_shaders, pn_fg_free_lossless_modules,
    pn_fg_free_shader_archive, pn_fg_load_lossless_dll, pn_fg_pe_status_name,
    pn_fg_validate_lossless_dll, pn_fg_validate_pe_bytes, renumber_spirv_bindings,
    read_dll_file, required_shader_ids, validate_pe_bytes, PnLsfgShaderArchive, PnLsfgShaderModule, PnPeStatus,
    PN_LSFG_NATIVE_FP16_OFFSET, PN_LSFG_NMODULES, PN_LSFG_SH_GENERATE, PN_LSFG_SH_MIPMAPS,
};
pub use pacer::{
    pn_fg_pacer_init, pn_fg_pacer_own_interval, pn_fg_pacer_reset, pn_fg_pacer_step, pn_fg_wait_bounded, PnFgPaceInput,
    PnFgPaceOutput, PnFgPacer, PN_LSFG_MAX_GENERATIONS,
};
pub use readiness::{
    evaluate_readiness, pn_fg_evaluate_readiness, pn_fg_readiness_name, PnLsfgReadiness,
    PnLsfgReadinessInput, PnLsfgReadinessReport,
};
pub use slab::{
    pn_fg_plan_lsfg_chain, PnSlabFormatClass, PnSlabImageSpec, PnSlabPlanSummary, PnSlabPlacement,
    SlabPlanner,
};
