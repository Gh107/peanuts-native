// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Pipeline-time SPIR-V rewrites for Vulkan replay. These do not affect the build-time shader chain.

mod addr64;
pub mod bind_walk;
pub mod builds;
pub mod cache_files;
pub mod clip_dist;
pub mod compile_guard;
pub mod contain;
mod cs_img;
pub mod demote_kill;
pub mod description;
pub mod dual_src;
pub mod dyn_handles;
pub mod facts;
pub mod fast_hash;
pub mod fout_comps;
pub mod fout_finite;
pub mod fout_retype;
pub mod gmem_bypass;
pub mod grown;
pub mod gs_claim;
pub mod gs_fill;
pub mod gs_link;
pub mod guarded_log2;
pub mod half_bcast;
pub mod has_cap;
pub mod heavy;
mod img_decl;
pub mod img_floatize;
pub mod img_retype;
pub mod input_remap;
pub mod interface;
mod layouts;
pub mod learned;
pub mod memu;
pub mod memu_sink;
pub mod memu_spv;
pub mod memu_vs;
pub mod module;
#[cfg(test)]
#[path = "../tests/modules/mod.rs"]
mod modules;
pub mod msaa_to_1x;
mod operands;
pub mod pipeline_keys;
pub mod pipeline_queue;
pub mod pipeline_table;
pub mod played;
pub mod pool_fb;
pub mod pos_invariant;
pub mod ppcover;
pub mod precise_depth;
pub mod precise_pos;
pub mod prep_guard;
pub mod prewarm;
pub mod programs;
pub mod pso_atlas;
pub mod pso_cache;
pub mod pso_gate;
pub mod quad_deriv;
pub mod quad_shfl;
pub mod relay_cache;
pub mod replay;
pub mod res_scale;
pub mod set_layout;
pub mod shader_edits;
mod shader_library;
pub mod shard_idx;
pub mod spec_freeze;
mod spv;
pub mod stamp;
pub mod subgroup_rows;
pub mod subgroup_single;
pub mod table_pool;
pub mod tbuf_atomic;
mod tf;
pub mod turn;
pub mod vertex_layer;
pub mod vin_retype;
mod words;
pub mod zonly;

pub use addr64::lower_addr64;
pub use bind_walk::{
    PN_PSO_VKA_BF_SAMP_RAW, PN_PSO_VKA_BF_TABPOOL, PN_PSO_VKA_DRV_SIZE, PN_PSO_VKA_KIND_IMG_UBO,
    PN_PSO_VKA_KIND_SHARED_SPILL, PN_PSO_VKA_POOL_DYN, PN_PSO_VKA_POOL_READS, PN_PSO_VKA_PUSH_BANK,
    PN_PSO_VKA_PUSH_SIZE, PN_PSO_VKA_RF_DYN, PN_PSO_VKA_WALK_REFUSE, PnVkaBind, PnVkaBstate,
    PnVkaEntry, PnVkaRange, PnVkaReadFn, PnVkaRes, pn_pso_vka_c2_handle, pn_pso_vka_drv_fill,
    pn_pso_vka_drv_size, pn_pso_vka_support_fill, pn_pso_vka_tabpool_ids,
    pn_pso_vka_tabpool_record, pn_pso_vka_tex_slot, pn_pso_vka_walk,
};
pub use clip_dist::{
    PN_PSO_CLIP_CAP, PN_PSO_CLIP_STANDALONE, PN_PSO_CLIP_STRUCT_MEMBER, clip_dist_scan,
    lower_clip_dist_fragment, lower_clip_dist_vertex,
};
pub use demote_kill::{demote_early_kill, demote_early_kill_counted};
pub use dual_src::dual_src;
pub use facts::{
    PN_PSO_UNBOUNDED_BUFFER, PN_PSO_UNBOUNDED_IMAGE, PnPsoFsFacts, fs_facts, pn_pso_facts_get,
    pn_pso_facts_note,
};
pub use fout_comps::fout_comps;
pub use fout_finite::fout_finite;
pub use fout_retype::fout_retype;
pub use gmem_bypass::gmem_bypass;
pub use gs_claim::gs_claim;
pub use gs_fill::gs_fill;
pub use gs_link::gs_link;
pub use guarded_log2::guarded_log2;
pub use half_bcast::half_bcast;
pub use has_cap::{has_cap, pn_pso_has_cap};
pub use img_decl::{
    PN_PSO_IMG_DECL_MAX, PN_PSO_IMG_FLOAT_CAST, PN_PSO_IMG_FLOAT_H2, PN_PSO_IMG_FLOAT_H4,
    PN_PSO_IMG_FLOAT_NONE, PnPsoImgDecl, pn_pso_img_decl_find, pn_pso_img_float_rule,
    pn_pso_img_int_bytes,
};
pub use img_floatize::img_floatize;
pub use img_retype::img_retype;
pub use input_remap::input_remap;
pub use memu_sink::{MemuSinkStats, memu_sink};
pub use memu_spv::{
    memu_fs_flat, memu_fs_input_locs, memu_payload_direct_ok, pn_pso_memu_fs_flat,
    pn_pso_memu_fs_input_locs, pn_pso_memu_payload_direct_ok,
};
pub use memu_vs::{
    PN_PSO_MEMU_PRIM_ID_LOC, PnMemuLayout, memu_vs, pn_pso_memu_record, pn_pso_memu_vs,
    pn_pso_memu_vs_locs,
};
pub use msaa_to_1x::{PnClassMasks, msaa_to_1x, pn_pso_class_masks, pn_pso_retyped_dim};
pub use pool_fb::{
    PN_PSO_PFB_EARLY, PN_PSO_PFB_VTX_STORES, PoolFbArgs, PoolFbOut, RelayPlan, pool_fb,
    relay_pixel, relay_plan, relay_vertex,
};
pub use pos_invariant::{pos_invariant, pos_invariant_if_on};
pub use ppcover::{PnPsoPpcoverEnt, ppcover_drop_cover, ppcover_key, ppcover_slot};
pub use precise_depth::precise_depth;
pub use precise_pos::precise_pos;
pub use pso_atlas::{
    PN_PSO_SYNC_BUDGET, PN_PSO_SYNC_COPYBACK, PN_PSO_SYNC_LAYERED_PX, PN_PSO_SYNC_SMALL,
    PN_PSO_SYNC_SMALL_PX, PN_PSO_SYNC_WRITES, is_first_cubemap_draw, is_first_square_draw,
    pn_pso_is_first_square_draw, pn_pso_sync_miss_finish, pn_pso_sync_miss_reason,
    pn_pso_sync_reason_name, pn_pso_sync_why,
};
pub use pso_cache::{
    FNV1A_64_OFFSET, FNV1A_64_PRIME, PN_PSO_PREWARM_CAP_LOW_MEM, PN_PSO_PREWARM_MIN_AVAIL_PCT,
    PN_PSO_PREWARM_TIGHT_RAM_MB, blob_hash, cs_lane_wait_us, prewarm_cap_for_ram,
    prewarm_prefetch_mode_for_ram, prewarm_should_stop, should_save_blob,
};
pub use pso_gate::{
    PN_PSO_GATE_CAP, PN_PSO_GATE_CAP_MAX, PN_PSO_GATE_FAIR_MS, PN_PSO_GATE_HEAVY_MS,
    PN_PSO_GATE_MAPS_BUDGET_PCT, PN_PSO_GATE_MAPS_PER, PN_PSO_GATE_MEM_FREE_MB,
    PN_PSO_GATE_MEM_PER_MB, PN_PSO_PREP_MIN_AVAIL_MB, PnPsoGateState, pn_pso_gate_cap_default,
    pn_pso_gate_may_enter, pn_pso_gate_slots, pn_pso_gate_take_oldest, pn_pso_prep_low_mem,
};
pub use quad_deriv::{OneLane, one_lane, quad_deriv};
pub use quad_shfl::quad_shfl;
pub use relay_cache::{
    PnPsoDropModuleFn, PnPsoMakeModuleFn, PnPsoModuleInfo, PnPsoStageInfo, pn_pso_relay_forget,
    pn_pso_relay_init, pn_pso_relay_line, pn_pso_relay_note, pn_pso_stages_pick, pn_pso_twin_add,
    pn_pso_twin_take, relay_kept,
};
pub use replay::{PoolReads, pn_pso_spec_freeze_alloc, pool_reads};
pub use shader_library::{View, pn_shlib_stage_keys};
#[cfg(unix)]
pub use shader_library::{
    vka_shlib_advise_drop, vka_shlib_candidate_abi, vka_shlib_check_abi, vka_shlib_close,
    vka_shlib_decode, vka_shlib_entry_hash, vka_shlib_find, vka_shlib_module, vka_shlib_open_abi,
    vka_shlib_str,
};
pub use spec_freeze::{spec_fold, spec_freeze};
pub use subgroup_rows::subgroup_rows;
pub use subgroup_single::subgroup_single;
pub use table_pool::{PnTabPool, table_pool};
pub use tbuf_atomic::{
    TbufAtomicResult, pn_pso_tbuf_atomic_desc, rewrite_tbuf_atomics_base, stage_binding_base,
};
pub use tf::{PnTfLayout, pn_pso_tf_layout_read, xfb};
pub use vin_retype::vin_retype;
pub use zonly::{
    pn_pso_vk_int_class, pn_pso_zonly_fixed, pn_pso_zonly_float_outs, pn_pso_zonly_targets,
};

/// Bit offset for integer-to-float vertex input conversion masks (replaces `VKA_VIN_CVT`).
pub const PN_PSO_VIN_CVT: u32 = 16;

/// Whether a module goes through the address rewrite: `sw < 0` auto (`!has_int64`), `0` off, else on.
pub fn pn_pso_addr64_wanted(sw: i32, has_int64: i32) -> i32 {
    i32::from(if sw < 0 { has_int64 == 0 } else { sw != 0 })
}
