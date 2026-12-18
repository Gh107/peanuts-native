// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Pipelines and shaders for the Vulkan replay. Today: the SPIR-V rewrites the replay makes when it creates a
//! shader module (`engine/gfx/vk_android/vka_spvpatch.c`), one at a time, each byte for byte as the C one, so the
//! replay can compare both before it takes the Rust one. They live here and not in `spv-passes`: a change there
//! moves the build's shader chain (its source hash is part of every game's library), a change here does not.

pub mod dual_src;
pub mod facts;
pub mod fout_comps;
pub mod has_cap;
pub mod pool_fb;
pub mod pos_invariant;
pub mod precise_pos;
pub mod precise_depth;
pub mod relay_cache;
pub mod shadow;
pub mod spec_freeze;
pub mod subgroup_rows;
pub mod vin_retype;
mod words;

pub use dual_src::{dual_src, pn_pso_dual_src};
pub use facts::{
    PN_PSO_UNBOUNDED_BUFFER, PN_PSO_UNBOUNDED_IMAGE, PnPsoFsFacts, fs_facts, pn_pso_facts_get,
    pn_pso_facts_note,
};
pub use fout_comps::{fout_comps, pn_pso_fout_comps};
pub use has_cap::{has_cap, pn_pso_has_cap};
pub use pool_fb::{
    PN_PSO_PFB_EARLY, PN_PSO_PFB_VTX_STORES, PoolFbArgs, PoolFbOut, RelayPlan, pn_pso_pool_fb,
    pn_pso_relay_pixel, pn_pso_relay_plan, pn_pso_relay_vertex, pool_fb, relay_pixel, relay_plan,
    relay_vertex,
};
pub use pos_invariant::{PnPsoCsmFn, pn_pso_pos_csm, pos_invariant};
pub use precise_depth::{pn_pso_precise_depth, precise_depth};
pub use precise_pos::precise_pos;
pub use relay_cache::{
    PnPsoDropModuleFn, PnPsoMakeModuleFn, PnPsoModuleInfo, PnPsoStageInfo, pn_pso_relay_forget,
    pn_pso_relay_init, pn_pso_relay_line, pn_pso_relay_note, pn_pso_stages_pick, pn_pso_twin_add,
    pn_pso_twin_pick, pn_pso_twin_take, relay_kept,
};
pub use shadow::{
    pn_pso_sh_dual_src, pn_pso_sh_fout_comps, pn_pso_sh_fs_scan, pn_pso_sh_has_cap, pn_pso_sh_pfb,
    pn_pso_sh_precise_depth, pn_pso_sh_spec_freeze, pn_pso_sh_subgroup_rows, pn_pso_sh_vin_retype,
    pn_pso_shadow_line,
};
pub use spec_freeze::{pn_pso_spec_freeze, spec_fold, spec_freeze, spec_set};
pub use subgroup_rows::{pn_pso_subgroup_rows, subgroup_rows};
pub use vin_retype::{pn_pso_vin_retype, vin_retype};
