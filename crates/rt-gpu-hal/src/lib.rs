// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Multi-GPU HAL (incorporating driver tables from igawa6).

/// A line of the replay's log. One write per line, so that C's lines do not land in the middle of it.
fn log(line: &str) {
    use std::io::Write as _;
    let _ = std::io::stderr().write_all(format!("[dm] [vk] {line}\n").as_bytes());
}

pub mod adaptive;
pub mod adpf;
pub mod auto_defaults;
pub mod bcn;
pub mod budget;
pub mod caps_off;
pub mod clear_readback;
pub mod compat;
pub mod defaults;
mod device_alloc;
pub mod device_facts;
pub mod glattr;
pub mod guard;
pub mod heat;
pub mod scale;
pub mod hal;
pub mod live;
pub mod panvk_hints;
pub mod present_queue;
pub mod push_storage;
pub mod state;
pub mod timeline_wait;
pub mod turnip_hints;
pub mod vertex_layer;

pub use adaptive::{
    adapt_init, adapt_step, adpf_format_fail, adpf_session_policy, pn_hal_adapt_init,
    pn_hal_adapt_step, pn_hal_adpf_format_fail, pn_hal_adpf_session_policy, pn_hal_pace_cpu,
    pn_hal_pace_gpu, pn_hal_thermal_scale, pn_hal_top3_busiest, set_power_watts, thermal_scale,
    top3_busiest, PN_PSI_UNKNOWN, PnAdaptiveAdvice, PnAdaptiveSample, PnAdaptiveState, PnHalAdpfPolicy,
    PnHalThreadSample, PnMemPressure, PnThermalLevel,
};
pub use adpf::{
    adpf_format_fail_ex, decide_frame_report, pn_hal_adpf_format_fail_ex,
    pn_hal_adpf_format_features, pn_hal_adpf_frame_decide, pn_hal_adpf_init,
    pn_hal_adpf_is_usable, pn_hal_adpf_note_frame_started, pn_hal_adpf_on_create,
    pn_hal_adpf_on_set_threads, pn_hal_adpf_period_min_step, pn_hal_adpf_plan_update,
    pn_hal_adpf_register_tid, pn_hal_adpf_reset, pn_hal_adpf_set_target, pn_hal_adpf_status,
    AdpfState, DEFAULT_ADPF_TARGET_NS, MAX_CREATE_RETRIES, PeriodMinTracker, PnAdpfAction,
    PnAdpfActionKind, PnAdpfCaps, PnAdpfFrameDecision, PnAdpfInitResult, PnAdpfOutcome,
    PnAdpfReportKind, PN_ADPF_MAX_TIDS,
};
pub use clear_readback::{check_clear_readback, pn_gfx_clear_readback_check, rgba8_max_diff};
pub use compat::{
    pn_compat_apply_switches, pn_compat_draw_skip, pn_compat_enable, pn_compat_facts,
    pn_compat_line, pn_compat_load, pn_compat_load_kits, pn_compat_overrides, pn_compat_spirv,
    pn_compat_switch, CompatRow, Effect, Facts,
};
pub use defaults::{
    adpf_report_replay_cpu_default, adpf_report_replay_cpu_default_u8, backend_defaults,
    backend_from_u8, driver_profile, mali_driver_at_least_r49, oq_off_default, oq_off_default_u8,
    pn_hal_backend_defaults, pn_hal_depth_eq, pn_hal_driver_profile, pn_hal_driver_profile_note,
    pn_hal_set_or, qcom_driver_before_512_800, PnBackendDefaults, PnBackendDefaultsInput,
    PnDriverProfile, PN_BACKEND_DEFAULTS_VERSION, PN_QCOM_CHUNK_PASS_DRAWS,
};
pub use caps_off::{
    parse_caps_off, pn_hal_caps_off, PN_CAP_OFF_DUAL_SRC, PN_CAP_OFF_IMAGE_ALIAS, PN_CAP_OFF_INST_DIV,
    PN_CAP_OFF_LOGIC_OP, PN_CAP_OFF_NULL_DESC, PN_CAP_OFF_SHADER_LAYER,
};
pub use budget::{pn_budget_hang, pn_budget_note, pn_budget_tiles};
pub use present_queue::{pn_hal_create_device, pn_hal_present_queue, PnHalCreateDevice};
pub use vertex_layer::{LayerWay, VertexLayer, vertex_layer};
pub use push_storage::{pn_hal_push_storage_install, pn_hal_push_storage_stats};
pub use state::{
    pn_hal_register_reapply_hook, pn_hal_state_init_caps, PnHalDevInit, VkaHalCapsIn, VkaHalInfo,
};
pub use timeline_wait::{pn_hal_timeline_timeout_answer, pn_hal_timeline_wait_install};
pub use device_facts::{
    pn_hal_dev_exts, pn_hal_list_complete, pn_hal_queue_family, PnDeviceFacts, PnHalDevExts,
    PN_DEVICE_FEAT_AHB_ALIAS, PN_DEVICE_FEAT_DYNAMIC_RENDERING, PN_DEVICE_FEAT_FD_ALIAS,
    PN_DEVICE_FEAT_MESH_SHADER, PN_DEVICE_FEAT_NATIVE_BCN, PN_DEVICE_FEAT_PLACED_MAPS,
    PN_HAL_NO_QUEUE,
};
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
pub use heat::{cores_held, pn_hal_cores_held, pn_hal_live_heat};
pub use scale::pn_hal_live_load;
pub use live::{
    due_at, effective_thermal_status, os_trim_snapshot, parse_majflt, parse_psi, pn_hal_floor_top,
    pn_hal_live_cache_trim, pn_hal_live_due, pn_hal_live_reset, pn_hal_live_set_defaults,
    pn_hal_live_staging_burst_pct,
    pn_hal_live_step, pn_hal_os_trim, pn_hal_os_trim_gen, pn_hal_os_trim_level,
    pn_hal_os_trim_take_urgent,
};
pub use guard::{
    pn_guard_enter, pn_guard_hold, pn_guard_leave, pn_guard_line, pn_guard_open, pn_guard_prewarm_threads, pn_guard_stop,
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
