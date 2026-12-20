// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Pipeline-time SPIR-V rewrites for Vulkan replay. These do not affect the build-time shader chain.

mod addr64;
pub mod clip_dist;
mod cs_img;
pub mod demote_kill;
pub mod dual_src;
pub mod facts;
pub mod fout_comps;
pub mod has_cap;
mod layouts;
mod operands;
pub mod pool_fb;
pub mod pos_invariant;
pub mod precise_depth;
pub mod pso_cache;
pub mod relay_cache;
pub mod replay;
pub mod spec_freeze;
pub mod subgroup_rows;
mod tf;
pub mod vin_format;
pub mod vin_retype;
mod words;

pub use clip_dist::{
    PN_PSO_CLIP_CAP, PN_PSO_CLIP_STANDALONE, PN_PSO_CLIP_STRUCT_MEMBER, clip_dist_scan,
    lower_clip_dist_fragment, lower_clip_dist_vertex, pn_pso_clip_dist_fragment_alloc,
    pn_pso_clip_dist_scan, pn_pso_clip_dist_vertex_alloc,
};
pub use demote_kill::{demote_early_kill, demote_early_kill_counted, pn_pso_demote_kill_alloc};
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
pub use pso_cache::{
    FNV1A_64_OFFSET, FNV1A_64_PRIME, PN_PSO_PREWARM_CAP_DEFAULT, PN_PSO_PREWARM_CAP_LOW_MEM,
    PN_PSO_PREWARM_MIN_AVAIL_PCT, PN_PSO_PREWARM_TIGHT_RAM_MB, blob_hash,
    mark_post_prewarm_save_due, pn_pso_cache_blob_hash, pn_pso_cache_mark_post_prewarm_save,
    pn_pso_cache_should_save, pn_pso_cache_take_post_prewarm_save, pn_pso_prewarm_cap_for_ram,
    pn_pso_prewarm_prefetch_mode_for_ram, pn_pso_prewarm_should_stop, prewarm_cap_for_ram,
    prewarm_prefetch_mode_for_ram, prewarm_should_stop, should_save_blob,
    take_post_prewarm_save_due,
};
pub use relay_cache::{
    PnPsoDropModuleFn, PnPsoMakeModuleFn, PnPsoModuleInfo, PnPsoStageInfo, pn_pso_relay_forget,
    pn_pso_relay_init, pn_pso_relay_line, pn_pso_relay_note, pn_pso_stages_pick, pn_pso_twin_add,
    pn_pso_twin_pick, pn_pso_twin_take, relay_kept,
};
pub use replay::{
    pn_pso_dual_src_alloc, pn_pso_fs_scan, pn_pso_pool_fb_alloc, pn_pso_precise_depth_alloc,
    pn_pso_spec_freeze_alloc, pn_pso_vin_retype_alloc,
};
pub use spec_freeze::{pn_pso_spec_freeze, spec_fold, spec_freeze, spec_set};
pub use subgroup_rows::{pn_pso_subgroup_rows, subgroup_rows};
pub use vin_format::{pn_pso_vin_format, vin_format};
pub use tf::{PnTfLayout, xfb};
pub use vin_retype::{pn_pso_vin_retype, vin_retype};
