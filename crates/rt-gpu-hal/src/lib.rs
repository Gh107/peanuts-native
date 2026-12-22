// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Multi-GPU HAL and BC1-BC7 fallback primitives (incorporating driver tables from igawa6).

pub mod adaptive;
pub mod bcn;
pub mod budget;
pub mod caps_off;
pub mod clear_readback;
pub mod compat;
pub mod compile_guard;
pub mod compile_lock;
pub mod defaults;
pub mod device_facts;
pub mod floor_beat;
pub mod glattr;
pub mod guard;
pub mod hal;
pub mod heavy;
pub mod live;
pub mod pace;
pub mod panel;
pub mod prep_guard;
pub mod present_policy;
pub mod push_storage;
pub mod tlsig;

pub use adaptive::{
    adapt_init, adapt_step, adpf_format_fail, adpf_session_policy, pn_hal_adapt_init,
    pn_hal_adapt_step, pn_hal_adpf_format_fail, pn_hal_adpf_session_policy, pn_hal_pace_cpu,
    pn_hal_pace_gpu, pn_hal_thermal_scale, pn_hal_top3_busiest, thermal_scale, top3_busiest,
    PN_PSI_UNKNOWN, PnAdaptiveAdvice, PnAdaptiveSample, PnAdaptiveState, PnHalAdpfPolicy,
    PnHalThreadSample, PnMemPressure, PnThermalLevel,
};
pub use bcn::{
    bcn_format_info, decode_bc1_block, decode_bc2_block, decode_bc3_block, decode_bc4_snorm_block,
    decode_bc4_unorm_block, decode_bc5_snorm_block, decode_bc5_unorm_block, decode_bc6h_block,
    decode_bc7_block, decode_surface, is_bcn_nvn_format, pn_bcn_decode_surface,
    pn_bcn_format_info, pn_bcn_is_nvn_format, PnBcnFormatInfo, PnBcnTargetFormat,
};
pub use clear_readback::{check_clear_readback, pn_gfx_clear_readback_check, rgba8_max_diff};
pub use compat::{
    pn_compat_apply_switches, pn_compat_draw_skip, pn_compat_enable, pn_compat_facts,
    pn_compat_line, pn_compat_load, pn_compat_load_kits, pn_compat_overrides, pn_compat_spirv,
    pn_compat_switch, CompatRow, Effect, Facts,
};
pub use defaults::{
    backend_defaults, backend_from_u8, driver_profile, mali_driver_at_least_r49,
    pn_hal_backend_defaults, pn_hal_depth_eq, pn_hal_driver_profile, pn_hal_driver_profile_note, pn_hal_set_or,
    qcom_driver_before_512_800, PnBackendDefaults, PnBackendDefaultsInput, PnDriverProfile,
    PN_BACKEND_DEFAULTS_VERSION,
};
pub use caps_off::{
    parse_caps_off, pn_hal_caps_off, PN_CAP_OFF_DUAL_SRC, PN_CAP_OFF_IMAGE_ALIAS, PN_CAP_OFF_INST_DIV,
    PN_CAP_OFF_LOGIC_OP, PN_CAP_OFF_NULL_DESC,
};
pub use budget::{pn_budget_hang, pn_budget_note, pn_budget_tiles};
pub use pace::{
    pn_hal_pace_frame, pn_hal_pace_gpu_sample, pn_hal_pace_interval, pn_hal_pace_intervals,
    pn_hal_pace_pct, pn_hal_pace_reset, pn_hal_pace_schedstat, pn_hal_pace_status,
    pn_hal_pace_thr_delta, pn_hal_pace_us, PnHalPace, PnHalPaceThr, PN_HAL_PACE_MAX_ITV,
    PN_HAL_PACE_N,
};
pub use panel::{
    pn_hal_panel_absdiff, pn_hal_panel_cap_vote, pn_hal_panel_fit, pn_hal_panel_grid_next,
    pn_hal_panel_grid_next_deadline, pn_hal_panel_hold, pn_hal_panel_near, pn_hal_panel_reset,
    pn_hal_panel_same_mode, pn_hal_panel_sample, pn_hal_panel_seed, pn_hal_panel_spread,
    pn_hal_panel_tick, pn_hal_panel_up, PnHalPanel, PnHalPanelGrid, PN_HAL_PANEL_BAD, PN_HAL_PANEL_BLOCK,
    PN_HAL_PANEL_FIRST, PN_HAL_PANEL_GAP, PN_HAL_PANEL_MAX_NS, PN_HAL_PANEL_MIN_NS,
};
pub use present_policy::{
    pn_hal_acq_fence_use, pn_hal_acq_timeout, pn_hal_acq_took, pn_hal_acq_wait_note,
    pn_hal_acq_wait_step, pn_hal_acq_wait_text, pn_hal_fit_rect, pn_hal_fit_size,
    pn_hal_fit_width, pn_hal_pick_present_mode, pn_hal_present_prewait, PN_HAL_ACQ_FENCE_NONE,
    PN_HAL_ACQ_FENCE_RESET, PN_HAL_ACQ_FENCE_TAKE, PN_HAL_ACQ_TIMEOUTS, PN_VK_PRESENT_MODE_FIFO_KHR, PN_VK_PRESENT_MODE_MAILBOX_KHR,
};
pub use push_storage::{pn_hal_push_storage_install, pn_hal_push_storage_stats};
pub use tlsig::{
    pn_hal_tlsig_empty, pn_hal_tlsig_full, pn_hal_tlsig_note, pn_hal_tlsig_pop, pn_hal_tlsig_push,
    pn_hal_tlsig_take, PnHalTlsigEnt, PnHalTlsigRing, PnHalTlsigSeen, PN_HAL_TLSIG_N,
    PN_HAL_TLSIG_SEMS,
};
pub use compile_guard::{
    pn_compile_crashed, pn_compile_ended, pn_compile_enter, pn_compile_kind, pn_compile_leave, pn_compile_open,
    PnCompileDriver, PN_COMPILE_BUSY, PN_COMPILE_COMPUTE, PN_COMPILE_LEFT_OUT, PN_COMPILE_NOWAIT, PN_COMPILE_OFF,
    PN_COMPILE_OPTIMIZED, PN_COMPILE_PARTS, PN_COMPILE_PIPELINE,
};
pub use compile_lock::{pn_compile_busy, pn_compile_lock_install, pn_compile_lock_slots};
pub use heavy::{pn_heavy_add, pn_heavy_has, pn_heavy_load};
pub use prep_guard::{
    pn_prep_budget_step, pn_prep_gone, pn_prep_gone_any, pn_prep_open, pn_prep_skip, pn_prep_slot,
    pn_prep_threads, prep_budget_step, prewarm_cap_for_ram, prewarm_prefetch_mode_for_ram,
    prewarm_should_stop, PnPrepBudgetDecision, PnPrepBudgetInput, PN_PREP_ACT_CONTINUE,
    PN_PREP_ACT_DROP_MODS, PN_PREP_ACT_FLUSH_SHARD, PN_PREP_ACT_PURGE_HEAP,
    PN_PREP_ACT_RECYCLE_WORKER, PN_PREP_ACT_STOP, PN_PREP_ACT_THROTTLE_WAIT,
};
pub use device_facts::{
    pn_hal_dev_exts, pn_hal_list_complete, pn_hal_queue_family, PnHalDevExts, PN_HAL_NO_QUEUE,
};
pub use floor_beat::pn_hal_gpu_floor_beat;
pub use glattr::{
    name_in as glattr_name_in, pn_hal_glattr_api, pn_hal_glattr_config_attrs,
    pn_hal_glattr_context_attrs, pn_hal_glattr_name_in, pn_hal_glattr_wide_is_refused,
    pn_hal_glattr_wide_is_wrapped, wide_is_refused as glattr_wide_is_refused,
    wide_is_wrapped as glattr_wide_is_wrapped, PN_GLATTR_CONFORMANT, PN_GLATTR_CONTEXT_FLAGS,
    PN_GLATTR_CONTEXT_PROFILE_MASK, PN_GLATTR_FORWARD_COMPATIBLE_BIT, PN_GLATTR_NONE,
    PN_GLATTR_OPENGL_API, PN_GLATTR_OPENGL_BIT, PN_GLATTR_OPENGL_ES3_BIT, PN_GLATTR_OPENGL_ES_API,
    PN_GLATTR_RENDERABLE_TYPE, PN_GLATTR_WIDE_REFUSED_COUNT, PN_GLATTR_WIDE_WRAPPED_COUNT,
    WIDE_REFUSED as GLATTR_WIDE_REFUSED, WIDE_WRAPPED as GLATTR_WIDE_WRAPPED,
};
pub use live::{
    due_at, os_trim_snapshot, parse_majflt, parse_psi, pn_hal_floor_top, pn_hal_live_cache_trim,
    pn_hal_live_due, pn_hal_live_reset, pn_hal_live_staging_burst_pct, pn_hal_live_step,
    pn_hal_os_trim, pn_hal_os_trim_gen, pn_hal_os_trim_level, pn_hal_os_trim_take_urgent,
};
pub use guard::{
    pn_guard_enter, pn_guard_hold, pn_guard_leave, pn_guard_line, pn_guard_open, pn_guard_prewarm_pick, pn_guard_prewarm_threads, pn_guard_stop,
    PN_GUARD_PREWARM,
};
pub use hal::{
    backend_name_str, bcn_mode_name, bcn_needs_fallback, bcn_nvn_bit, classify_backend, evaluate_hal,
    lsfg_defaults_for_backend, mem_strategy_name_str, pn_hal_backend_name,
    pn_hal_bcn_mode_name, pn_hal_bcn_needs_fallback, pn_hal_bcn_nvn_bit, pn_hal_classify_backend, pn_hal_evaluate,
    pn_hal_lsfg_defaults, pn_hal_mem_strategy_name, pn_hal_tex_cache_cap_mb, tex_cache_cap_mb,
    PnDeviceTier, PnGpuBackend, PnHalProbeInput, PnHalProfile, PnLsfgDefaults, PnMemStrategy,
    PN_BCN_MASK_ALL, PN_BCN_MASK_NONE, PN_QUIRK_HOST_SIGNALED_TIMELINE, PN_QUIRK_NONE,
    PN_QUIRK_NO_D24_S8, PN_QUIRK_NO_IMAGE_ALIASING, PN_QUIRK_NO_MIDPASS_SPLIT,
    PN_QUIRK_NO_OCCLUSION_PRECISE,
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
