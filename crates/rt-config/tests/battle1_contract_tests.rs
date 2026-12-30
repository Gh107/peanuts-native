// Peanuts Native — Battle 1 Runtime Config Contract & Key Matrix Tests
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::collections::{BTreeSet, HashMap};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;
use std::sync::Mutex;
use std::sync::atomic::Ordering;

use rt_config::{
    ALL_LIVE_KEYS, AUTO_ENV_KEYS, CONFIG_STR_COUNT, PN_DBG_BIND_LOG, PN_DBG_BISECT,
    PN_DBG_BOOT_PROF, PN_DBG_COMPILE_TRACE, PN_DBG_DEV_MASK, PN_DBG_DISP_OBJ, PN_DBG_DISPATCH_LOG,
    PN_DBG_DISPATCH_SKIP, PN_DBG_DISPATCH_SKIP_KEY, PN_DBG_DONE_LAST, PN_DBG_DRAW_MASK,
    PN_DBG_DRAW_SKIP_KEY, PN_DBG_EAGER_TEX, PN_DBG_EVENT_LOG, PN_DBG_FS_LOG, PN_DBG_GMEM_REACH,
    PN_DBG_GPL_PROBE, PN_DBG_GPU_FLOOR_LOG, PN_DBG_GPUPROF, PN_DBG_GPUPROF_LIST, PN_DBG_GUEST_DBG,
    PN_DBG_GUEST_FPCR, PN_DBG_LIVE_MASK, PN_DBG_LSFG_DUMP, PN_DBG_MEMLOG_IMG, PN_DBG_MESH_LOG,
    PN_DBG_NANSCAN, PN_DBG_NANSCAN_DUMP, PN_DBG_NVN_CAPTURE, PN_DBG_NVN_SHDUMP, PN_DBG_PARTLOG,
    PN_DBG_PEEK_DUMP, PN_DBG_POOL_SLOT_BIND, PN_DBG_PRESENT_MASK, PN_DBG_PRESENT_TRACE,
    PN_DBG_PROF, PN_DBG_PSO_MASK, PN_DBG_RANGE_WATCH, PN_DBG_RC_LOG, PN_DBG_RT_LOG,
    PN_DBG_SAMP_LOG, PN_DBG_SB_PEEK, PN_DBG_SB_WATCH, PN_DBG_SHADER_STATS, PN_DBG_SHARE_MISS,
    PN_DBG_SHLIB_CHECK, PN_DBG_SKIP_FS, PN_DBG_STATS_OVERLAY, PN_DBG_SYNCLOG, PN_DBG_TBUF_LOG,
    PN_DBG_TEST_HANG, PN_DBG_TEX_MASK, PN_DBG_TEX_PEEK, PN_DBG_TEX_STATS, PN_DBG_TEX_STATS_TABLE,
    PN_DBG_TL_POLL, PN_DBG_TS_LOG, PN_DBG_UB_PEEK, PN_DBG_VK_VALIDATE, PN_DBG_XP_TS,
    PN_DBG_ZEROLOG, PN_DBG_ZLOG, PnConfigStrId, PnConfigStrTable, PnEngineConfig, PnGpuFloorPolicy,
    PnLiveControls, PnOpModePolicy, pn_engine_config_from_env, pn_live_controls_apply_kv,
    pn_live_controls_debug_flags, pn_live_controls_from_env, pn_live_controls_generation,
    pn_live_controls_init, pn_live_controls_sync_env, pn_rt_config_auto_key_is_set,
    pn_rt_config_fd_alias_env, pn_rt_config_force_no_null_desc_env,
    pn_rt_config_force_no_vstores_env, pn_rt_config_hal_force_flags_env, pn_rt_config_live_str,
    pn_rt_config_lsfg_env, pn_rt_config_red_repeat_env, pn_rt_config_selftest_frames_env,
    pn_rt_config_set_live_str, pn_rt_config_str, pn_rt_config_str_or, pn_rt_config_thermal_cap_env,
};

/// Guard for FFI tests that temporarily mutate process env or global string table.
static PROCESS_ENV_LOCK: Mutex<()> = Mutex::new(());

/// Complete 227 unique env keys audited across the 5 Vulkan C monoliths + `vka_auto.h` + `rt-vk-backend diag/host/live.rs`.
const ALL_BATTLE1_ENV_KEYS: &[&str] = &[
    // vka_dev.c + vka_auto.h (27 + 8 extra auto keys)
    "DM_VK_GUEST_FPCR",
    "DM_VK_COMPILE_TRACE",
    "DM_VK_DESC_LOCK",
    "DM_VK_PUSH_STORAGE",
    "DM_VK_FILL_SPLIT",
    "DM_VK_VALIDATE",
    "DM_VK_MESH",
    "DM_VK_DEVICE_FAULT",
    "DM_VK_XFB",
    "DM_VK_FB_LOOP",
    "DM_VK_UBWC_RAWVIEW",
    "DM_VK_RC_GPU",
    "DM_VK_TU_FLUSHALL",
    "TU_DEBUG",
    "DM_VK_GPL",
    "DM_VK_MESH_EMU",
    "DM_VK_VIN_DYN",
    "DM_VK_VIN_SCALED_CVT",
    "DM_VK_TL_HOST",
    "DM_VK_GATE_EVENT",
    "DM_VK_EVENT_WAIT",
    "DM_VK_HANG_S",
    "DM_VK_HANG_EXIT",
    "DM_VK_WATCHDOG",
    "DM_VK_TL_POLL",
    "DM_VK_DONE_LAST",
    "DM_VK_MEMLOG",
    "DM_VK_UPLOAD_INFLIGHT_MB",
    "DM_VK_GPU_FLOOR_AUTO",
    "DM_VK_GPU_FLOOR_LOG",
    "DM_VK_GPU_FLOOR",
    "PN_GPU_FLOOR_BEAT",
    "PN_GPU_FLOOR_BEAT_MS",
    "DM_VK_GPU_FLOOR_VIA",
    "DM_VK_GPU_FLOOR_KGSL",
    "DM_VK_GPU_FLOOR_ADPF",
    "DM_VK_GPU_FLOOR_PERIOD",
    "DM_VK_GPU_FLOOR_HI",
    "DM_VK_GPU_FLOOR_LO",
    "DM_VK_GPU_FLOOR_OVER",
    "DM_VK_GPU_FLOOR_SMOOTH",
    "DM_VK_GPU_FLOOR_CPU_GUARD",
    "DM_VK_FSR3_WAVE",
    "DM_VK_GS_FILL",
    "DM_VK_IMG_DECL",
    "DM_VK_ONE_LANE",
    "DM_VK_QUAD_SHFL",
    "DM_VK_SHUFFLE_LDS",
    "DM_VK_SUBGROUP_GS",
    "DM_VK_SUBGROUP_PIN",
    "DM_VK_DRIVER",
    // vka_present.c
    "NXHOST_VK_SELFTEST",
    "DM_VK_STRETCH",
    "DM_VK_PICTURE_SIZE",
    "DM_VK_PICTURE_ASPECT",
    "DM_VK_PRETRANSFORM",
    "DM_VK_SWAP_RB",
    "DM_VK_PRESENT_NEAREST",
    "DM_VK_FSR",
    "DM_VK_PRESENT_SGSR",
    "DM_VK_FSR_SHARP",
    "DM_VK_CRT",
    "DM_VK_CRT_LINES",
    "DM_VK_OVERLAY",
    "DM_VK_ACQ_CPU_WAIT",
    "DM_VK_PRESENT_QUEUE",
    "DM_VK_FG_GRID",
    "DM_VK_PRESENT_TRACE",
    "DM_VK_FRAME_RATE",
    "DM_VK_FRAME_RATE_HOLD",
    "DM_VK_PRESENT_TL_NO_PREWAIT",
    "DM_VK_LATENCY",
    "DM_VK_PRESENT_PREWAIT",
    "DM_VK_PRESENT_GATE_WAIT",
    "DM_VK_TEST_HANG",
    "DM_VK_PRESENT_GRID",
    "DM_VK_PRESENT_DEADLINE",
    "DM_LSFG_GEN_PREWAIT",
    "DM_VK_PRESENT_BY_STORAGE",
    "DM_FPS",
    "DM_VK_PACE_PANEL",
    // vka_pso.c
    "DM_VK_PUSH_DESC",
    "DM_VK_PREWARM_FILE",
    "DM_VK_PCACHE",
    "DM_TEMP",
    "HOME",
    "DM_VK_PCACHE_KEEP",
    "DM_VK_PCACHE_SAVE_S",
    "DM_VK_PCACHE_SAVE_BIG_S",
    "DM_VK_PREWARM",
    "DM_VK_PREWARM_SEED",
    "DM_GLSLC_CAPTURE",
    "DM_VK_DEPTH_ONLY_BLEND",
    "DM_VK_GPL_PROBE",
    "DM_VK_GPL_GIVEUP",
    "DM_VK_PSO_SLOTS",
    "DM_VK_GPL_OPT",
    "DM_VK_PREWARM_KEEP",
    "PN_SHADERWATCH",
    "DM_VK_PREWARM_WHY",
    "DM_VK_PREWARM_MAX",
    "DM_VK_PREWARM_MEM_MB",
    "DM_VK_PREWARM_WAIT_S",
    "DM_VK_CS_WARM",
    "DM_VK_PSO_ASYNC",
    "DM_VK_PSO_PREP",
    "DM_VK_PSO_CAREFUL",
    "DM_VK_PSO_CONTAIN",
    "DM_VK_PSO_LINK_NOW",
    "DM_PROFILE_PAIRS",
    "DM_PROFILE_PROGRAMS",
    "DM_PROFILE_MANIFEST",
    "DM_VK_PSO_PREP_COVER",
    "DM_VK_PSO_PARTS_KEEP_MB",
    "DM_VK_PSO_PREP_DEPTH0",
    "DM_VK_PSO_PARTS_DELTA",
    "DM_VK_PSO_PREP_MIN_AVAIL_MB",
    "DM_VK_PSO_PREP_GUARD",
    "DM_VK_PSO_PREP_STUCK_S",
    "DM_VK_PSO_PREP_THREADS",
    "DM_VK_PSO_PREFETCH",
    "DM_VK_PSO_FIRST_ATLAS",
    "DM_VK_CS_LANE",
    "DM_VK_CS_ASYNC",
    "DM_VK_SKIP_NDVE",
    "DM_VK_CS_ASYNC_RETYPE",
    "DM_VK_PSO_ORDER",
    // vka_draw.c
    "DM_VK_DRAW",
    "DM_VK_SAMP_LOG",
    "DM_VK_TBUF_STATIC",
    "DM_VK_PROF",
    "DM_VK_PACE_LOG",
    "DM_VK_PACE_PROF",
    "DM_VK_DYN_FILTER",
    "DM_VK_PASS_KEEP",
    "DM_VK_VB_FILTER",
    "DM_VK_VIN_SKIP",
    "DM_VK_VATTR_CLEAR",
    "DM_VK_UB_DEFER",
    "DM_VK_UB_DEFER_OUTSIDE",
    "DM_VK_CLASSIC_RP",
    "DM_VK_RT_LOG",
    "DM_VK_RT_LOG_LINES",
    "DM_VK_ZLOG",
    "DM_VK_BC_RT",
    "DM_VK_RP_AREA",
    "DM_VK_LRZ_TOUCH",
    "DM_VK_XP_TS",
    "DM_VK_DS_PASS",
    "DM_VK_BAR_KEEP",
    "DM_VK_RD_GW",
    "DM_VK_TEX_STATS_TABLE",
    "DM_VK_LOG_LINES",
    "DM_VK_RANGE_WATCH",
    "DM_VK_LOG_FROM",
    "DM_VK_RANGE_WATCH_FRAMES",
    "DM_VK_SB_WATCH",
    "DM_VK_GMEM_REACH",
    "DM_VK_PEEK_DUMP",
    "DM_VK_SB_PEEK",
    "DM_VK_UB_PEEK",
    "DM_VK_TEX_PEEK",
    "DM_VK_SB_UNBOUNDED",
    "DM_VK_DRV_MEMO",
    "DM_VK_DRV_STAMP",
    "DM_VK_SHARED_SPILL_MB",
    "DM_VK_TBUF_GW",
    "DM_VK_TBUF",
    "DM_VK_TBUF_LOG",
    "DM_VK_TBUF_COPY",
    "DM_VK_TBUF_HOT",
    "DM_VK_SB_GW",
    "DM_VK_TEXU_ELEM",
    "DM_VK_CS_IMG_ALIAS",
    "DM_VK_PUSH_DELTA",
    "DM_VK_DS_CLEAR_PASS",
    "DM_VK_SCRATCH_DEPTH",
    "DM_VK_TABLE_PREMAKE",
    "DM_VK_TBUF_KEEP_PASS",
    "DM_VK_BISECT",
    "DM_VK_SKIP_FS",
    "DM_VK_VEGETATION",
    "DM_VK_ARM_RES_ATOMIC",
    "DM_VK_MESH_PREPASS_SKIP",
    "DM_VK_MESH_PREPASS_DEPTH",
    "DM_VK_MESH_PREPASS_SIDE",
    "DM_VK_MDI_GPU",
    "DM_VK_MESH_LOG",
    "DM_VK_DRAW_SKIP_KEY",
    "DM_VK_SHADER_STATS",
    "DM_VK_BIND_LOG",
    "DM_VK_DLOOP_KEEP",
    "DM_VK_DEPTH_FEEDBACK_SPLIT",
    "DM_VK_NANSCAN_DUMP",
    "DM_VK_BLEND_COPY",
    "DM_VK_OQ_SYSMEM",
    "DM_VK_IMG_RETYPE",
    "DM_VK_IMG_FLOAT",
    "DM_VK_NDSR_SHARP",
    "DM_VK_DISP_OBJ",
    "DM_VK_NDSR",
    "DM_VK_NDSR_INPUT",
    "DM_VK_DISPATCH_LOG",
    "DM_VK_DISPATCH_SKIP",
    "DM_VK_DISPATCH_SKIP_KEY",
    "DM_VK_DISPATCH_ORDER",
    // vka_tex.c
    "DM_VK_BAR_SCOPED",
    "DM_VK_TEX_FOLLOW",
    "DM_VK_IMG_FAMILY",
    "DM_VK_SPARSE_RES",
    "DM_VK_UBWC",
    "DM_VK_RGBA8UI_PLAIN",
    "DM_VK_ZSHARE",
    "DM_VK_ZSHARE_MAX_MB",
    "DM_VK_BIGIMG_MB",
    "DM_VK_SPARSE_PLAIN_TRACK",
    "DM_VK_SPARSE_PLAIN_ALL",
    "DM_VK_TEX_TRACK",
    "DM_VK_ZEROLOG",
    "DM_VK_BANDS",
    "DM_VK_TEX_SOFT",
    "DM_VK_TEX_SOFT_LEVELS",
    "DM_VK_IMG_RESERVE_MB",
    "DM_VK_IMG_PSI",
    "DM_VK_IMG_GPU_ONCE",
    "DM_VK_MEMLOG_IMG_ALIAS_NOOP_PLACEHOLDER",
];

// Note: wait until below to verify clean exact list of 227 unique keys.

#[test]
fn battle1_key_coverage_is_complete_and_unique() {
    let mut keys: BTreeSet<&str> = BTreeSet::new();
    // Collect every Battle 1 key from ALL_LIVE_KEYS, AUTO_ENV_KEYS, PnConfigStrId::ALL, and startup-only keys.
    for &k in ALL_LIVE_KEYS {
        keys.insert(k);
    }
    for &k in &AUTO_ENV_KEYS {
        keys.insert(k);
    }
    for id in PnConfigStrId::ALL {
        keys.insert(id.env_key());
    }
    let startup_only = [
        "DM_VK_GUEST_FPCR",
        "DM_VK_COMPILE_TRACE",
        "DM_VK_VALIDATE",
        "DM_VK_DEVICE_FAULT",
        "DM_VK_XFB",
        "DM_VK_FB_LOOP",
        "DM_VK_UBWC_RAWVIEW",
        "DM_VK_RC_GPU",
        "DM_VK_TU_FLUSHALL",
        "DM_VK_GPL",
        "DM_VK_MESH_EMU",
        "DM_VK_MESH_PAYLOAD_DIRECT",
        "DM_VK_TL_HOST",
        "DM_VK_GATE_EVENT",
        "DM_VK_EVENT_WAIT",
        "DM_VK_GPU_FLOOR_KGSL",
        "NXHOST_VK_SELFTEST",
        "DM_VK_SWAP_RB",
        "DM_VK_PRESENT_TL_NO_PREWAIT",
        "DM_VK_LATENCY",
        "DM_VK_TEST_HANG",
        "DM_FPS",
        "DM_VK_PCACHE_KEEP",
        "DM_VK_PREWARM_SEED",
        "DM_VK_PREWARM_MAX",
        "DM_VK_PREWARM_MEM_MB",
        "DM_VK_PREWARM_WAIT_S",
        "DM_VK_PREWARM_WHY",
        "PN_SHADERWATCH",
        "DM_VK_PSO_ASYNC",
        "DM_VK_PSO_PREP",
        "DM_VK_PSO_CAREFUL",
        "DM_VK_PSO_CONTAIN",
        "DM_VK_PSO_LINK_NOW",
        "DM_VK_PSO_PREP_COVER",
        "DM_VK_PSO_PARTS_KEEP_MB",
        "DM_VK_PSO_PREP_DEPTH0",
        "DM_VK_PSO_PARTS_DELTA",
        "DM_VK_PSO_PREP_MIN_AVAIL_MB",
        "DM_VK_PSO_PREP_GUARD",
        "DM_VK_PSO_PREP_STUCK_S",
        "DM_VK_PSO_PREP_THREADS",
        "DM_VK_CLASSIC_RP",
        "DM_VK_ZLOG",
        "DM_VK_GMEM_REACH",
        "DM_VK_SB_UNBOUNDED",
        "DM_VK_SHARED_SPILL_MB",
        "DM_VK_MESH_LOG",
        "DM_VK_IMG_FAMILY",
        "DM_VK_SPARSE_PLAIN_TRACK",
        "DM_VK_SPARSE_PLAIN_ALL",
        "DM_VK_ZEROLOG",
        "DM_VK_TEX_LINGER",
        "DM_VK_TEX_LINGER_FRESH",
        "DM_VK_POOL_FB",
        "DM_VK_SAMP_SLOTS",
        "DM_VK_SHARE_MISS",
        "DM_VK_IMG_DECL_REMAKE",
        "DM_BOOTPROF",
        "DM_VK_CHUNK",
        "DM_VK_CHUNK_PASS",
        "DM_COOP",
        "PN_COMPANION",
        "PN_ONLINE",
        // Battle-1b remaining startup keys across the 22 C/H files + vka.h
        "DM_THERMAL_CAP",
        "DM_VK_RED_REPEAT",
        "DM_LONGFRAME_THREADS",
        "DM_VK_WORKER",
        "DM_VK_WORKER_FRAMES",
        "DM_VK_QS_TRACE",
        "DM_VK_EVENT_LOG",
        "DM_VK_FORCE_SHADOW",
        "DM_VK_FORCE_BCN_FALLBACK",
        "DM_VK_ADPF",
        "DM_VK_ADPF_PIPELINE",
        "DM_VK_OCCLUSION",
        "DM_VK_NO_OCCLUSION",
        "DM_VK_SKIP_WARN",
        "DM_VK_TS_LOG",
        "DM_VK_RC_LOG",
        "DM_VK_NANSCAN",
        "DM_VK_NANSCAN_SERIAL",
        "DM_VK_NANSCAN_FS",
        "DM_VK_NANSCAN_STEP",
        "DM_VK_NANSCAN_DRAWS",
        "DM_VK_PLACED",
        "DM_VK_PREFAULT",
        "DM_VK_RELEASE_PART",
        "DM_VK_DEFER_FREE",
        "DM_VK_LC_GLOBAL",
        "DM_VK_PLACE_PART_MB",
        "DM_VK_VWIN",
        "DM_VK_FD_ALIAS",
        "DM_VK_GIVEBACK_ASYNC",
        "DM_VK_POOL_BLOCKS",
        "DM_MEM_FILEBACK",
        "DM_MEM_FILEBACK_RAM_GB",
        "DM_VK_ONE_LANE_BASE",
        "DM_VK_I64_ADDR_LOWER",
        "DM_VK_TABLE_POOL",
        "DM_VK_TEX_DYN",
        "DM_VK_CS_IMG_UBO",
        "DM_VK_FOUT_COMPS",
        "DM_VK_DEMOTE_KILL",
        "DM_VK_GS_CLAIM",
        "DM_VK_POOL_RELAY",
        "DM_VK_ALPHA_FREEZE",
        "DM_VK_SPEC_FOLD",
        "DM_VK_POS_INVARIANT",
        "DM_VK_ADAPT",
    ];
    for &k in &startup_only {
        keys.insert(k);
    }
    // Additional keys from ALL_BATTLE1_ENV_KEYS except placeholder
    for &k in ALL_BATTLE1_ENV_KEYS {
        if !k.ends_with("_PLACEHOLDER") {
            keys.insert(k);
        }
    }
    // Check keys unique to vka_tex.c are all included
    for k in [
        "DM_VK_IMG_LIMIT_MB",
        "DM_VK_PRUNE_MS",
        "DM_VK_EAGER_TEX",
        "DM_VK_UPLOAD_MT",
        "DM_VK_UPLOAD_MT_MIN",
        "DM_VK_UPLOAD_MT_BCN",
        "DM_VK_TEX_LINGER",
        "DM_VK_TEX_LINGER_FRESH",
        "DM_VK_IMG_DEAD",
        "DM_VK_POOL_FB",
        "DM_VK_SAMP_SLOTS",
        "DM_VK_B2T_MIRROR",
        "DM_VK_TILED_WB",
        "DM_VK_CUBE_VIEW_FIX",
        "DM_VK_IMG_UPGRADE",
        "DM_VK_VIEW_RELIST",
        "DM_VK_VIEW_LEARN",
        "DM_VK_TEX_MEMO",
        "DM_VK_RAW32",
        "DM_VK_IMG_DECL_REMAKE",
        "DM_VK_SHARE_MISS",
        "DM_VK_POOL_SLOT_BIND",
        "DM_VK_GW_SORT_KEEP",
        "DM_VK_ROWS",
    ] {
        assert!(keys.contains(k), "missing vka_tex key {k}");
    }

    // Verify ALL_LIVE_KEYS has no duplicates
    let live_set: BTreeSet<&str> = ALL_LIVE_KEYS.iter().copied().collect();
    assert_eq!(
        live_set.len(),
        ALL_LIVE_KEYS.len(),
        "duplicate in ALL_LIVE_KEYS"
    );

    // Verify AUTO_ENV_KEYS has no duplicates
    let auto_set: BTreeSet<&str> = AUTO_ENV_KEYS.iter().copied().collect();
    assert_eq!(
        auto_set.len(),
        AUTO_ENV_KEYS.len(),
        "duplicate in AUTO_ENV_KEYS"
    );

    // Verify PnConfigStrId::ALL covers CONFIG_STR_COUNT distinct keys
    let str_set: BTreeSet<&str> = PnConfigStrId::ALL.iter().map(|id| id.env_key()).collect();
    assert_eq!(
        str_set.len(),
        CONFIG_STR_COUNT,
        "duplicate in PnConfigStrId"
    );

    // Verify key count exceeds 227 (217 monolith keys + extra live/auto/ctl keys)
    assert!(
        keys.len() >= 227,
        "expected >= 227 distinct keys, got {}",
        keys.len()
    );
}

#[test]
fn startup_config_defaults_match_c_fallbacks_and_sentinels() {
    let cfg = PnEngineConfig::cool_baseline();

    // Debug fast-path must be completely clean by default
    assert_eq!(cfg.debug.flags, 0);
    assert!(!cfg.debug.any_active);
    assert!(cfg.is_zero_idle_cost());

    // PnVulkanDevConfig
    assert_eq!(cfg.dev.desc_lock, -1);
    assert_eq!(cfg.dev.push_storage, -1);
    assert_eq!(cfg.dev.fill_split, -1);
    assert_eq!(cfg.dev.mesh, -1);
    assert_eq!(cfg.dev.mesh_emu, -1);
    assert!(!cfg.dev.mesh_payload_direct);
    assert_eq!(cfg.dev.vin_dyn, -1);
    assert_eq!(cfg.dev.vin_scaled_cvt, -1);
    assert_eq!(cfg.dev.tl_host, -1);
    assert_eq!(cfg.dev.event_wait, 1);
    assert_eq!(cfg.dev.memlog_mb, 512);
    assert_eq!(cfg.dev.auto_env_set_mask, 0);
    assert!(!cfg.dev.validate);
    assert!(!cfg.dev.guest_fpcr);
    assert!(!cfg.dev.compile_trace);
    assert!(cfg.dev.device_fault);
    assert!(!cfg.dev.device_fault_env_set);
    assert!(cfg.dev.xfb);
    assert!(cfg.dev.fb_loop);
    assert!(cfg.dev.ubwc_rawview);
    assert!(!cfg.dev.rc_gpu);
    assert!(!cfg.dev.tu_flushall);
    assert!(cfg.dev.gpl);
    assert!(cfg.dev.gate_event);
    assert!(cfg.dev.gpu_floor_kgsl);
    assert_eq!(cfg.dev.red_repeat, 1);
    assert_eq!(cfg.dev.longframe_threads_ms, 250);
    assert_eq!(cfg.dev.worker_frames, 1);
    assert_eq!(cfg.dev.qs_trace, 512);
    assert_eq!(cfg.dev.event_log, 0);
    assert!(!cfg.dev.force_shadow);
    assert!(!cfg.dev.force_bcn_fallback);
    assert!(!cfg.dev.force_no_null_desc);
    assert!(cfg.dev.adpf_enabled);
    assert!(cfg.dev.adpf_pipeline);
    assert!(cfg.dev.worker_enabled);
    assert!(!cfg.power.thermal_cap_30fps);

    // PnPresentConfig
    assert_eq!(cfg.present.selftest_frames, 0);
    assert_eq!(cfg.present.test_hang_mode, 0);
    assert_eq!(cfg.present.test_hang_at, 600);
    assert_eq!(cfg.present.dm_fps, 0);
    assert!(!cfg.present.tl_no_prewait);
    assert_eq!(cfg.present.latency, 0);

    // PnPsoConfig
    assert_eq!(cfg.pso.pcache_keep_pct, 50);
    assert_eq!(cfg.pso.prewarm, -1);
    assert_eq!(cfg.pso.prewarm_max, 8192);
    assert_eq!(cfg.pso.prewarm_mem_mb, 2048);
    assert_eq!(cfg.pso.prewarm_wait_s, 60);
    assert_eq!(cfg.pso.prewarm_why, 64);
    assert_eq!(cfg.pso.depth_only_blend, -1);
    assert_eq!(cfg.pso.gs_fixed_topology, -1);
    assert_eq!(cfg.pso.cs_warm, -1);
    assert_eq!(cfg.pso.cs_warm_max, 256);
    assert_eq!(cfg.pso.cs_warm_stop_ms, 1000);
    assert_eq!(cfg.pso.pso_async, 0);
    assert_eq!(cfg.pso.pso_prep, 1);
    assert_eq!(cfg.pso.pso_prep_depth0, -1);
    assert_eq!(cfg.pso.pso_parts_keep_mb, 640);
    assert_eq!(cfg.pso.pso_prep_min_avail_mb, 1024);
    assert_eq!(cfg.pso.pso_prep_threads, 4);
    assert_eq!(cfg.pso.cs_lane, 2);
    assert_eq!(cfg.pso.cs_lane_mem_mb, 1024);
    assert!(!cfg.pso.pcache_disabled);
    assert!(cfg.pso.prewarm_seed);
    assert!(!cfg.pso.shaderwatch);
    assert!(cfg.pso.pso_link_now);
    assert!(cfg.pso.pso_careful);
    assert!(cfg.pso.pso_contain);
    assert!(cfg.pso.pso_prep_cover);
    assert!(cfg.pso.pso_parts_delta);
    assert!(cfg.pso.pso_prep_guard);
    assert_eq!(cfg.pso.pso_prep_stuck_s, 90);
    assert!(!cfg.pso.glslc_capture);

    // PnDrawConfig
    assert_eq!(cfg.draw.range_watch_addr, 0);
    assert_eq!(cfg.draw.range_watch_len, 0);
    assert_eq!(cfg.draw.classic_rp, -1);
    assert_eq!(cfg.draw.zlog_min_px, 4096);
    assert_eq!(cfg.draw.gmem_reach_mb, 0);
    assert_eq!(cfg.draw.shared_spill_mb, 16);
    assert_eq!(cfg.draw.disp_obj_nkeys, 0);
    assert_eq!(cfg.draw.sb_peek_nkeys, 0);
    assert_eq!(cfg.draw.sb_peek_nwords, 1);
    assert_eq!(cfg.draw.ub_peek_nkeys, 0);
    assert_eq!(cfg.draw.ub_peek_nwords, 1);
    assert_eq!(cfg.draw.tex_peek_nkeys, 0);
    assert_eq!(cfg.draw.draw_skip_nkeys, 0);
    assert!(!cfg.draw.zlog);
    assert!(cfg.draw.sb_unbounded);
    assert!(cfg.draw.ub_peek_reread);
    assert!(!cfg.draw.mesh_log);
    assert!(!cfg.draw.disp_obj_all);
    assert!(!cfg.draw.tex_peek_all);

    // PnTexConfig
    assert_eq!(cfg.tex.sparse_plain_all, -1);
    assert_eq!(cfg.tex.zerolog_limit, 0);
    assert_eq!(cfg.tex.tex_linger_fresh, -1);
    assert_eq!(cfg.tex.samp_slots, 32768);
    assert_eq!(cfg.tex.img_decl_remake, -1);
    assert!(cfg.tex.img_family);
    assert!(cfg.tex.sparse_plain_track);
    assert!(cfg.tex.tex_linger);
    assert!(cfg.tex.pool_fb);
    assert!(!cfg.tex.share_miss);
    assert!(cfg.tex.sparse_res);
    assert!(!cfg.tex.tex_mip_writeback);

    // PnExecConfig
    assert_eq!(cfg.exec.nanscan_serial, 0);
    assert_eq!(cfg.exec.nanscan_fs, 0);
    assert_eq!(cfg.exec.nanscan_from_frame, -1);
    assert_eq!(cfg.exec.skip_warn_pct, 5);
    assert_eq!(cfg.exec.ts_log, 0);
    assert_eq!(cfg.exec.rc_log_lines, 0);
    assert_eq!(cfg.exec.nanscan_level, 0);
    assert_eq!(f32::from_bits(cfg.exec.nanscan_big_bits), 0.0);
    assert_eq!(cfg.exec.nanscan_lines, 0);
    assert_eq!(cfg.exec.nanscan_step, 64);
    assert_eq!(cfg.exec.nanscan_draws_from, 0);
    assert_eq!(cfg.exec.nanscan_draws_to, u32::MAX);
    assert!(cfg.exec.occlusion);

    // PnMemConfig
    assert_eq!(cfg.mem.mem_fileback_ram_gb, 9);
    assert_eq!(cfg.mem.place_part_mb, 1024);
    assert_eq!(cfg.mem.giveback_async, -1);
    assert!(cfg.mem.pool_blocks);
    assert_eq!(cfg.mem.mem_fileback, -1);
    assert!(cfg.mem.placed);
    assert!(cfg.mem.prefault);
    assert!(cfg.mem.release_part);
    assert!(!cfg.mem.defer_free);
    assert!(cfg.mem.lc_global);
    assert!(cfg.mem.vwin);
    assert!(cfg.mem.fd_alias);

    // PnShaderConfig
    assert_eq!(cfg.shader.subgroup_pin, -1);
    assert_eq!(cfg.shader.subgroup_gs, -1);
    assert_eq!(cfg.shader.shuffle_lds, -1);
    assert_eq!(cfg.shader.i64_addr_lower, -1);
    assert_eq!(cfg.shader.tex_dyn, -1);
    assert_eq!(cfg.shader.one_lane_mode, 0);
    assert_eq!(cfg.shader.one_lane_nkeys, 0);
    assert_eq!(cfg.shader.gs_fill, -1);
    assert_eq!(cfg.shader.quad_shfl, -1);
    assert_eq!(cfg.shader.half_bcast, -1);
    assert_eq!(cfg.shader.guarded_log2, -1);
    assert_eq!(cfg.shader.vs_layer, -1);
    assert_eq!(cfg.shader.msaa_down, 0);
    assert_eq!(cfg.shader.precise_pos, -1);
    assert!(cfg.shader.quad_deriv);
    assert_eq!(cfg.shader.img_decl, -1);
    assert!(cfg.shader.one_lane_base);
    assert!(!cfg.shader.shlib_check);
    assert!(cfg.shader.table_pool);
    assert!(cfg.shader.cs_img_ubo);
    assert!(cfg.shader.fout_comps);
    assert!(cfg.shader.gs_claim);
    assert!(cfg.shader.demote_kill);
    assert!(cfg.shader.memu_sink);
    assert_eq!(cfg.shader.pool_relay, 0);
    assert!(cfg.shader.alpha_freeze, "on by default");
    assert!(!cfg.shader.spec_fold, "off until measured");
    assert!(!cfg.shader.pos_invariant, "off until measured");
    assert_eq!(cfg.shader.fold, 1);
    assert_eq!(cfg.shader.fs_nan_zero_mode, 0);
    assert_eq!(cfg.shader.fs_nan_zero_nkeys, 0);
    assert_eq!(cfg.pso.adapt, 1, "on by default");
}

#[test]
fn fs_nan_zero_and_tex_mip_writeback_parse() {
    let parse = |key: &'static str, val: &'static str| {
        let mut cfg = PnEngineConfig::cool_baseline();
        cfg.apply_env_with(|k| (k == key).then(|| val.to_owned()));
        cfg
    };

    assert!(!parse("DM_VK_TEX_MIP_WRITEBACK", "0").tex.tex_mip_writeback);
    assert!(parse("DM_VK_TEX_MIP_WRITEBACK", "1").tex.tex_mip_writeback);
    assert!(
        !parse("DM_VK_MESH_PAYLOAD_DIRECT", "0")
            .dev
            .mesh_payload_direct
    );
    assert!(
        parse("DM_VK_MESH_PAYLOAD_DIRECT", "1")
            .dev
            .mesh_payload_direct
    );
    assert!(
        parse("DM_VK_MESH_PAYLOAD_DIRECT", "true")
            .dev
            .mesh_payload_direct
    );
    assert!(
        !parse("DM_VK_MESH_PAYLOAD_DIRECT", "false")
            .dev
            .mesh_payload_direct
    );

    let off = parse("DM_VK_FS_NAN_ZERO", "0");
    assert_eq!(off.shader.fs_nan_zero_mode, 0);
    assert_eq!(off.shader.fs_nan_zero_nkeys, 0);

    let all1 = parse("DM_VK_FS_NAN_ZERO", "1");
    assert_eq!(all1.shader.fs_nan_zero_mode, 1);

    let all_star = parse("DM_VK_FS_NAN_ZERO", "*");
    assert_eq!(all_star.shader.fs_nan_zero_mode, 1);

    let keys = parse("DM_VK_FS_NAN_ZERO", "0xdeadbeef, 0123456789abcdef");
    assert_eq!(keys.shader.fs_nan_zero_mode, 2);
    assert_eq!(keys.shader.fs_nan_zero_nkeys, 2);
    assert_eq!(keys.shader.fs_nan_zero_keys[0], 0xdead_beef);
    assert_eq!(keys.shader.fs_nan_zero_keys[1], 0x0123_4567_89ab_cdef);

    let many_str = (1..=40u64)
        .map(|i| format!("{i:016x}"))
        .collect::<Vec<_>>()
        .join(",");
    let mut cfg = PnEngineConfig::cool_baseline();
    cfg.apply_env_with(|k| (k == "DM_VK_FS_NAN_ZERO").then(|| many_str.clone()));
    assert_eq!(cfg.shader.fs_nan_zero_mode, 2);
    assert_eq!(cfg.shader.fs_nan_zero_nkeys, 32);
    assert_eq!(cfg.shader.fs_nan_zero_keys[31], 32);
}

#[test]
fn the_pacing_options_are_a_bit_each_and_off_by_default() {
    assert_eq!(PnEngineConfig::cool_baseline().present.pacing, 0);
    for (key, bit) in [
        ("DM_VK_PRESENT_QUEUE_LIMIT", 1),
        ("DM_VK_PRESENT_EARLY", 2),
        ("DM_VK_INPUT_PREDICT", 4),
        ("DM_VK_PRESENT_DRAIN", 8),
        ("DM_VK_PRESENT_ORDER", 16),
    ] {
        for (value, want) in [("1", bit), ("0", 0), ("", 0)] {
            let mut cfg = PnEngineConfig::cool_baseline();
            cfg.apply_env_with(|k| (k == key).then(|| value.to_owned()));
            assert_eq!(cfg.present.pacing, want, "{key}={value}");
        }
    }
}

#[test]
fn the_seventh_latency_mode_brings_the_queues_order() {
    let mut cfg = PnEngineConfig::cool_baseline();
    cfg.apply_env_with(|k| (k == "DM_VK_LATENCY").then(|| "7".to_owned()));
    assert_eq!((cfg.present.latency, cfg.present.pacing), (7, 16));
}

#[test]
fn an_unknown_latency_mode_is_off() {
    for value in ["0", "8", "-1", "on", ""] {
        let mut cfg = PnEngineConfig::cool_baseline();
        cfg.apply_env_with(|k| (k == "DM_VK_LATENCY").then(|| value.to_owned()));
        assert_eq!(cfg.present.latency, 0, "{value}");
    }
}

#[test]
fn startup_env_parses_all_subsystem_overrides_and_sentinels() {
    let mut env = HashMap::<String, String>::new();
    // Dev overrides
    env.insert("DM_VK_DESC_LOCK".into(), "0".into());
    env.insert("DM_VK_PUSH_STORAGE".into(), "2".into());
    env.insert("DM_VK_FILL_SPLIT".into(), "3".into());
    env.insert("DM_VK_MESH".into(), "1".into());
    env.insert("DM_VK_MESH_EMU".into(), "0".into());
    env.insert("DM_VK_VIN_DYN".into(), "false".into());
    env.insert("DM_VK_VIN_SCALED_CVT".into(), "on".into());
    env.insert("DM_VK_TL_HOST".into(), "1".into());
    env.insert("DM_VK_EVENT_WAIT".into(), "3".into());
    env.insert("DM_VK_MEMLOG".into(), "128,img=2.5".into());
    env.insert("DM_VK_VALIDATE".into(), "1".into());
    env.insert("DM_VK_GUEST_FPCR".into(), "1".into());
    env.insert("DM_VK_COMPILE_TRACE".into(), "1".into());
    env.insert("DM_VK_DEVICE_FAULT".into(), "0".into());
    env.insert("DM_VK_XFB".into(), "0".into());
    env.insert("DM_VK_FB_LOOP".into(), "off".into());
    env.insert("DM_VK_UBWC_RAWVIEW".into(), "0".into());
    env.insert("DM_VK_RC_GPU".into(), "1".into());
    env.insert("DM_VK_TU_FLUSHALL".into(), "1".into());
    env.insert("DM_VK_GPL".into(), "0".into());
    env.insert("DM_VK_GATE_EVENT".into(), "0".into());
    env.insert("DM_VK_GPU_FLOOR_KGSL".into(), "0".into());
    env.insert("DM_VK_GPU_FLOOR".into(), "75".into());

    // Present overrides
    env.insert("NXHOST_VK_SELFTEST".into(), "12".into());
    env.insert("DM_VK_SWAP_RB".into(), "1".into());
    env.insert("DM_VK_TEST_HANG".into(), "2,42".into());
    env.insert("DM_FPS".into(), "30".into());
    env.insert("DM_VK_PRESENT_TL_NO_PREWAIT".into(), "1".into());
    env.insert("DM_VK_LATENCY".into(), "2".into());

    // PSO overrides
    env.insert("DM_VK_PCACHE".into(), "0".into());
    env.insert("DM_VK_PCACHE_KEEP".into(), "85".into());
    env.insert("DM_VK_PREWARM".into(), "3".into());
    env.insert("DM_VK_PREWARM_SEED".into(), "0".into());
    env.insert("DM_VK_PREWARM_MAX".into(), "4096".into());
    env.insert("DM_VK_PREWARM_MEM_MB".into(), "1536".into());
    env.insert("DM_VK_PREWARM_WAIT_S".into(), "0".into());
    env.insert("DM_VK_PREWARM_WHY".into(), "12".into());
    env.insert("DM_VK_DEPTH_ONLY_BLEND".into(), "0".into());
    env.insert("DM_VK_GS_FIXED_TOPOLOGY".into(), "1".into());
    env.insert("PN_SHADERWATCH".into(), "1".into());
    env.insert("DM_VK_CS_WARM".into(), "1,max=64,stop=250".into());
    env.insert("DM_VK_PSO_ASYNC".into(), "9".into());
    env.insert("DM_VK_PSO_CAREFUL".into(), "0".into());
    env.insert("DM_VK_PSO_CONTAIN".into(), "0".into());
    env.insert("DM_VK_PSO_LINK_NOW".into(), "0".into());
    env.insert("DM_VK_PSO_PREP".into(), "2".into());
    env.insert("DM_VK_PSO_PREP_COVER".into(), "0".into());
    env.insert("DM_VK_PSO_PREP_DEPTH0".into(), "1".into());
    env.insert("DM_VK_PSO_PARTS_KEEP_MB".into(), "320".into());
    env.insert("DM_VK_PSO_PARTS_DELTA".into(), "0".into());
    env.insert("DM_VK_PSO_PREP_GUARD".into(), "0".into());
    env.insert("DM_VK_PSO_PREP_STUCK_S".into(), "0".into());
    env.insert("DM_VK_PSO_PREP_MIN_AVAIL_MB".into(), "512".into());
    env.insert("DM_VK_PSO_PREP_THREADS".into(), "12".into());
    env.insert("DM_VK_CS_LANE".into(), "5,mem=2048".into());
    env.insert("DM_GLSLC_CAPTURE".into(), "/data/local/tmp/cap".into());

    // Draw overrides
    env.insert("DM_VK_CLASSIC_RP".into(), "0".into());
    env.insert("DM_VK_ZLOG".into(), "1,min=1024".into());
    env.insert("DM_VK_GMEM_REACH".into(), "64".into());
    env.insert("DM_VK_SB_UNBOUNDED".into(), "0".into());
    env.insert("DM_VK_SHARED_SPILL_MB".into(), "32".into());
    env.insert("DM_VK_MESH_LOG".into(), "1".into());
    env.insert("DM_VK_DISP_OBJ".into(), "deadbeef,cafe1234".into());
    env.insert("DM_VK_RANGE_WATCH".into(), "0x12340000+0x15".into());
    env.insert("DM_VK_SB_PEEK".into(), "1111,2222,words=0:4:8".into());
    env.insert("DM_VK_UB_PEEK".into(), "0x3333,words=1:2,reread=0".into());
    env.insert("DM_VK_TEX_PEEK".into(), "all".into());
    env.insert("DM_VK_DRAW_SKIP_KEY".into(), "aaaa,bbbb,cccc".into());

    // Tex overrides
    env.insert("DM_VK_IMG_FAMILY".into(), "0".into());
    env.insert("DM_VK_SPARSE_PLAIN_TRACK".into(), "0".into());
    env.insert("DM_VK_SPARSE_PLAIN_ALL".into(), "1".into());
    env.insert("DM_VK_ZEROLOG".into(), "10".into());
    env.insert("DM_VK_TEX_LINGER".into(), "0".into());
    env.insert("DM_VK_TEX_LINGER_FRESH".into(), "1".into());
    env.insert("DM_VK_POOL_FB".into(), "0".into());
    env.insert("DM_VK_SAMP_SLOTS".into(), "4096".into());
    env.insert("DM_VK_SHARE_MISS".into(), "1".into());
    env.insert("DM_VK_IMG_DECL_REMAKE".into(), "0".into());
    env.insert("DM_VK_SPARSE_RES".into(), "0".into());

    // Battle-1b Dev / Power overrides
    env.insert("DM_THERMAL_CAP".into(), "1".into());
    env.insert("DM_VK_RED_REPEAT".into(), "5".into());
    env.insert("DM_LONGFRAME_THREADS".into(), "100".into());
    env.insert("DM_VK_WORKER".into(), "0".into());
    env.insert("DM_VK_WORKER_FRAMES".into(), "3".into());
    env.insert("DM_VK_QS_TRACE".into(), "99999".into());
    env.insert("DM_VK_EVENT_LOG".into(), "25".into());
    env.insert("DM_VK_FORCE_SHADOW".into(), "1".into());
    env.insert("DM_VK_FORCE_BCN_FALLBACK".into(), "1".into());
    env.insert("DM_VK_FORCE_NO_NULL_DESC".into(), "1".into());
    env.insert("DM_VK_ADPF".into(), "0".into());
    env.insert("DM_VK_ADPF_PIPELINE".into(), "0".into());

    // Exec / Nanscan overrides
    env.insert("DM_VK_NO_OCCLUSION".into(), "1".into());
    env.insert("DM_VK_SKIP_WARN".into(), "12".into());
    env.insert("DM_VK_TS_LOG".into(), "4".into());
    env.insert("DM_VK_RC_LOG".into(), "40".into());
    env.insert(
        "DM_VK_NANSCAN".into(),
        "2,big=65504,lines=50,from=120".into(),
    );
    env.insert("DM_VK_NANSCAN_SERIAL".into(), "4242".into());
    env.insert("DM_VK_NANSCAN_FS".into(), "0xdeadbeef1234".into());
    env.insert("DM_VK_NANSCAN_STEP".into(), "16".into());
    env.insert("DM_VK_NANSCAN_DRAWS".into(), "10-90".into());

    // Mem / Fileback overrides
    env.insert("DM_VK_PLACED".into(), "0".into());
    env.insert("DM_VK_PREFAULT".into(), "0".into());
    env.insert("DM_VK_RELEASE_PART".into(), "0".into());
    env.insert("DM_VK_DEFER_FREE".into(), "1".into());
    env.insert("DM_VK_LC_GLOBAL".into(), "0".into());
    env.insert("DM_VK_PLACE_PART_MB".into(), "512".into());
    env.insert("DM_VK_VWIN".into(), "0".into());
    env.insert("DM_VK_FD_ALIAS".into(), "0".into());
    env.insert("DM_VK_GIVEBACK_ASYNC".into(), "1".into());
    env.insert("DM_VK_POOL_BLOCKS".into(), "0".into());
    env.insert("DM_MEM_FILEBACK".into(), "1".into());
    env.insert("DM_MEM_FILEBACK_RAM_GB".into(), "16".into());

    // Shader overrides
    env.insert("DM_VK_SUBGROUP_PIN".into(), "0x15".into());
    env.insert("DM_VK_SUBGROUP_GS".into(), "0".into());
    env.insert("DM_VK_SHUFFLE_LDS".into(), "1".into());
    env.insert("DM_VK_ONE_LANE_BASE".into(), "0".into());
    env.insert("DM_VK_SHLIB_CHECK".into(), "1".into());
    env.insert("DM_VK_I64_ADDR_LOWER".into(), "1".into());
    env.insert("DM_VK_TABLE_POOL".into(), "0".into());
    env.insert("DM_VK_TEX_DYN".into(), "0".into());
    env.insert("DM_VK_CS_IMG_UBO".into(), "0".into());
    env.insert("DM_VK_ONE_LANE".into(), "1,0xaaaa,0xbbbb".into());
    env.insert("DM_VK_FOUT_COMPS".into(), "0".into());
    env.insert("DM_VK_GS_CLAIM".into(), "0".into());
    env.insert("DM_VK_DEMOTE_KILL".into(), "0".into());
    env.insert("DM_VK_POOL_RELAY".into(), "3".into());
    env.insert("DM_VK_ALPHA_FREEZE".into(), "0".into());
    env.insert("DM_VK_SPEC_FOLD".into(), "1".into());
    env.insert("DM_VK_POS_INVARIANT".into(), "1".into());
    env.insert("DM_VK_ADAPT".into(), "-3".into());
    env.insert("DM_VK_GS_FILL".into(), "1".into());
    env.insert("DM_VK_QUAD_SHFL".into(), "0".into());
    env.insert("DM_VK_HALF_BCAST".into(), "2".into());
    env.insert("DM_VK_MEMU_SINK".into(), "0".into());
    env.insert("DM_VK_GUARDED_LOG2".into(), "1".into());
    env.insert("DM_VK_VS_LAYER".into(), "2".into());
    env.insert("DM_VK_MSAA_DOWN".into(), "1".into());
    env.insert("DM_VK_PRECISE_POS".into(), "1".into());
    env.insert("DM_VK_QUAD_DERIV".into(), "0".into());
    env.insert("DM_VK_IMG_DECL".into(), "1".into());

    let mut cfg = PnEngineConfig::cool_baseline();
    cfg.apply_env_with(|k| env.get(k).cloned());

    // Dev assertions
    assert_eq!(cfg.dev.desc_lock, 0);
    assert_eq!(cfg.dev.push_storage, 2);
    assert_eq!(cfg.dev.fill_split, 1);
    assert_eq!(cfg.dev.mesh, 1);
    assert_eq!(cfg.dev.mesh_emu, 0);
    assert_eq!(cfg.dev.vin_dyn, 0);
    assert_eq!(cfg.dev.vin_scaled_cvt, 1);
    assert_eq!(cfg.dev.tl_host, 1);
    assert_eq!(cfg.dev.event_wait, 3);
    assert_eq!(cfg.dev.memlog_mb, 128);
    assert!(cfg.dev.validate);
    assert!(cfg.dev.guest_fpcr);
    assert!(cfg.dev.compile_trace);
    assert!(cfg.dev.device_fault_env_set);
    assert!(!cfg.dev.device_fault);
    assert!(!cfg.dev.xfb);
    assert!(!cfg.dev.fb_loop);
    assert!(!cfg.dev.ubwc_rawview);
    assert!(cfg.dev.rc_gpu);
    assert!(cfg.dev.tu_flushall);
    assert!(!cfg.dev.gpl);
    assert!(!cfg.dev.gate_event);
    assert!(!cfg.dev.gpu_floor_kgsl);
    assert_eq!(cfg.power.gpu_floor, PnGpuFloorPolicy::FixedPct);
    assert_eq!(cfg.power.gpu_floor_pct, 75);

    // Present assertions
    assert_eq!(cfg.present.selftest_frames, 12);
    assert_eq!(cfg.present.test_hang_mode, 2);
    assert_eq!(cfg.present.test_hang_at, 42);
    assert_eq!(cfg.present.dm_fps, 30);
    assert!(cfg.present.tl_no_prewait);
    assert_eq!(cfg.present.latency, 2);

    // PSO assertions
    assert!(cfg.pso.pcache_disabled);
    assert_eq!(cfg.pso.pcache_keep_pct, 85);
    assert_eq!(cfg.pso.prewarm, 3);
    assert!(!cfg.pso.prewarm_seed);
    assert_eq!(cfg.pso.prewarm_max, 4096);
    assert_eq!(cfg.pso.prewarm_mem_mb, 1536);
    assert_eq!(cfg.pso.prewarm_wait_s, 0);
    assert_eq!(cfg.pso.prewarm_why, 12);
    assert_eq!(cfg.pso.depth_only_blend, 0);
    assert_eq!(cfg.pso.gs_fixed_topology, 1);
    assert!(cfg.pso.shaderwatch);
    assert_eq!(cfg.pso.cs_warm, 1);
    assert_eq!(cfg.pso.cs_warm_max, 64);
    assert_eq!(cfg.pso.cs_warm_stop_ms, 250);
    assert_eq!(cfg.pso.pso_async, 4);
    assert!(!cfg.pso.pso_link_now);
    assert!(!cfg.pso.pso_careful);
    assert!(!cfg.pso.pso_contain);
    assert_eq!(cfg.pso.pso_prep, 2);
    assert!(!cfg.pso.pso_prep_cover);
    assert_eq!(cfg.pso.pso_prep_depth0, 1);
    assert_eq!(cfg.pso.pso_parts_keep_mb, 320);
    assert!(!cfg.pso.pso_parts_delta);
    assert!(!cfg.pso.pso_prep_guard);
    assert_eq!(cfg.pso.pso_prep_stuck_s, 0);
    assert_eq!(cfg.pso.pso_prep_min_avail_mb, 512);
    assert_eq!(cfg.pso.pso_prep_threads, 8);
    assert_eq!(cfg.pso.cs_lane, 2);
    assert_eq!(cfg.pso.cs_lane_mem_mb, 2048);
    assert!(cfg.pso.glslc_capture);

    // Draw assertions
    assert_eq!(cfg.draw.classic_rp, 0);
    assert!(cfg.draw.zlog);
    assert_eq!(cfg.draw.zlog_min_px, 1024);
    assert_eq!(cfg.draw.gmem_reach_mb, 64);
    assert!(!cfg.draw.sb_unbounded);
    assert_eq!(cfg.draw.shared_spill_mb, 32);
    assert!(cfg.draw.mesh_log);
    assert!(!cfg.draw.disp_obj_all);
    assert_eq!(cfg.draw.disp_obj_nkeys, 2);
    assert_eq!(cfg.draw.disp_obj_keys[0], 0xdeadbeef);
    assert_eq!(cfg.draw.disp_obj_keys[1], 0xcafe1234);
    assert_eq!(cfg.draw.range_watch_addr, 0x12340000);
    assert_eq!(cfg.draw.range_watch_len, 24); // 0x15 = 21 rounded up to 4-byte multiple = 24
    assert_eq!(cfg.draw.sb_peek_nkeys, 2);
    assert_eq!(cfg.draw.sb_peek_keys[0], 0x1111);
    assert_eq!(cfg.draw.sb_peek_keys[1], 0x2222);
    assert_eq!(cfg.draw.sb_peek_nwords, 3);
    assert_eq!(&cfg.draw.sb_peek_words[..3], &[0, 4, 8]);
    assert_eq!(cfg.draw.ub_peek_nkeys, 1);
    assert_eq!(cfg.draw.ub_peek_keys[0], 0x3333);
    assert_eq!(cfg.draw.ub_peek_nwords, 2);
    assert_eq!(&cfg.draw.ub_peek_words[..2], &[1, 2]);
    assert!(!cfg.draw.ub_peek_reread);
    assert!(cfg.draw.tex_peek_all);
    assert_eq!(cfg.draw.draw_skip_nkeys, 3);
    assert_eq!(&cfg.draw.draw_skip_keys[..3], &[0xaaaa, 0xbbbb, 0xcccc]);

    // Tex assertions
    assert!(!cfg.tex.img_family);
    assert!(!cfg.tex.sparse_plain_track);
    assert_eq!(cfg.tex.sparse_plain_all, 1);
    assert_eq!(cfg.tex.zerolog_limit, 10);
    assert!(!cfg.tex.tex_linger);
    assert_eq!(cfg.tex.tex_linger_fresh, 1);
    assert!(!cfg.tex.pool_fb);
    assert_eq!(cfg.tex.samp_slots, 4096);
    assert!(cfg.tex.share_miss);
    assert_eq!(cfg.tex.img_decl_remake, 0);
    assert!(!cfg.tex.sparse_res);

    // Debug flags summary must reflect active diagnostics
    assert!(cfg.debug.any_active);
    assert_ne!(cfg.debug.flags & PN_DBG_VK_VALIDATE, 0);
    assert_ne!(cfg.debug.flags & PN_DBG_ZLOG, 0);
    assert_ne!(cfg.debug.flags & PN_DBG_SB_PEEK, 0);
    assert_ne!(cfg.debug.flags & PN_DBG_UB_PEEK, 0);
    assert_ne!(cfg.debug.flags & PN_DBG_TEX_PEEK, 0);
    assert_ne!(cfg.debug.flags & PN_DBG_RANGE_WATCH, 0);
    assert_ne!(cfg.debug.flags & PN_DBG_MEMLOG_IMG, 0);
    assert_ne!(cfg.debug.flags & PN_DBG_TEST_HANG, 0);
    assert_ne!(cfg.debug.flags & PN_DBG_ZEROLOG, 0);
    assert_ne!(cfg.debug.flags & PN_DBG_SHARE_MISS, 0);

    // Battle-1b Dev / Power assertions
    assert!(cfg.power.thermal_cap_30fps);
    assert_eq!(cfg.dev.red_repeat, 5);
    assert_eq!(cfg.dev.longframe_threads_ms, 100);
    assert!(!cfg.dev.worker_enabled);
    assert_eq!(cfg.dev.worker_frames, 3);
    assert_eq!(cfg.dev.qs_trace, 65536);
    assert_eq!(cfg.dev.event_log, 25);
    assert!(cfg.dev.force_shadow);
    assert!(cfg.dev.force_bcn_fallback);
    assert!(cfg.dev.force_no_null_desc);
    assert!(!cfg.dev.adpf_enabled);
    assert!(!cfg.dev.adpf_pipeline);

    // Exec / Nanscan assertions
    assert!(!cfg.exec.occlusion);
    assert_eq!(cfg.exec.skip_warn_pct, 12);
    assert_eq!(cfg.exec.ts_log, 4);
    assert_eq!(cfg.exec.rc_log_lines, 40);
    assert!(cfg.debug.nanscan);
    assert_eq!(cfg.exec.nanscan_level, 2);
    assert_eq!(f32::from_bits(cfg.exec.nanscan_big_bits), 65504.0);
    assert_eq!(cfg.exec.nanscan_lines, 50);
    assert_eq!(cfg.exec.nanscan_from_frame, 120);
    assert_eq!(cfg.exec.nanscan_serial, 4242);
    assert_eq!(cfg.exec.nanscan_fs, 0xdeadbeef1234);
    assert_eq!(cfg.exec.nanscan_step, 16);
    assert_eq!(cfg.exec.nanscan_draws_from, 10);
    assert_eq!(cfg.exec.nanscan_draws_to, 90);
    assert_ne!(cfg.debug.flags & PN_DBG_NANSCAN, 0);
    assert_ne!(cfg.debug.flags & PN_DBG_TS_LOG, 0);
    assert_ne!(cfg.debug.flags & PN_DBG_RC_LOG, 0);
    assert_ne!(cfg.debug.flags & PN_DBG_EVENT_LOG, 0);

    // DM_VK_OCCLUSION wins over DM_VK_NO_OCCLUSION when explicitly set
    let occ_win = HashMap::from([
        ("DM_VK_NO_OCCLUSION".to_owned(), "1".to_owned()),
        ("DM_VK_OCCLUSION".to_owned(), "1".to_owned()),
    ]);
    let mut cfg_occ = PnEngineConfig::cool_baseline();
    cfg_occ.apply_env_with(|k| occ_win.get(k).cloned());
    assert!(cfg_occ.exec.occlusion);

    // Mem / Fileback assertions
    assert!(!cfg.mem.placed);
    assert!(!cfg.mem.prefault);
    assert!(!cfg.mem.release_part);
    assert!(cfg.mem.defer_free);
    assert!(!cfg.mem.lc_global);
    assert_eq!(cfg.mem.place_part_mb, 512);
    assert!(!cfg.mem.vwin);
    assert!(!cfg.mem.fd_alias);
    assert_eq!(cfg.mem.giveback_async, 1);
    assert!(!cfg.mem.pool_blocks);
    assert_eq!(cfg.mem.mem_fileback, 1);
    assert_eq!(cfg.mem.mem_fileback_ram_gb, 16);

    // Shader assertions
    assert_eq!(cfg.shader.subgroup_pin, 0x15);
    assert_eq!(cfg.shader.subgroup_gs, 0);
    assert_eq!(cfg.shader.shuffle_lds, 1);
    assert!(!cfg.shader.one_lane_base);
    assert!(cfg.shader.shlib_check);
    assert_eq!(cfg.shader.i64_addr_lower, 1);
    assert!(!cfg.shader.table_pool);
    assert_eq!(cfg.shader.tex_dyn, 0);
    assert!(!cfg.shader.cs_img_ubo);
    assert_eq!(cfg.shader.one_lane_mode, 1);
    assert_eq!(cfg.shader.one_lane_nkeys, 2);
    assert_eq!(&cfg.shader.one_lane_keys[..2], &[0xaaaa, 0xbbbb]);
    assert!(!cfg.shader.fout_comps);
    assert!(!cfg.shader.gs_claim);
    assert!(!cfg.shader.demote_kill);
    assert_eq!(cfg.shader.pool_relay, 1, "clamped to 0..=1");
    assert!(!cfg.shader.alpha_freeze);
    assert!(cfg.shader.spec_fold);
    assert!(cfg.shader.pos_invariant);
    assert_eq!(
        cfg.shader.fold, 6,
        "every stage (which folds the alpha function too), the position invariant"
    );
    assert_eq!(cfg.pso.adapt, 0, "clamped to 0..=1: off");
    assert_eq!(cfg.shader.gs_fill, 1);
    assert_eq!(cfg.shader.quad_shfl, 0);
    assert_eq!(cfg.shader.half_bcast, 2);
    assert!(!cfg.shader.memu_sink);
    assert_eq!(cfg.shader.guarded_log2, 1);
    assert_eq!(cfg.shader.vs_layer, 2);
    assert_eq!(cfg.shader.msaa_down, 1);
    assert_eq!(cfg.shader.precise_pos, 1);
    assert!(!cfg.shader.quad_deriv);
    assert_eq!(cfg.shader.img_decl, 1);
    assert_ne!(cfg.debug.flags & PN_DBG_SHLIB_CHECK, 0);
}

#[test]
fn debug_flags_stay_zero_unless_explicitly_enabled() {
    let all_56 = [
        PN_DBG_BOOT_PROF,
        PN_DBG_GUEST_DBG,
        PN_DBG_FS_LOG,
        PN_DBG_RT_LOG,
        PN_DBG_VK_VALIDATE,
        PN_DBG_NANSCAN,
        PN_DBG_STATS_OVERLAY,
        PN_DBG_COMPILE_TRACE,
        PN_DBG_GUEST_FPCR,
        PN_DBG_ZLOG,
        PN_DBG_SB_PEEK,
        PN_DBG_UB_PEEK,
        PN_DBG_TEX_PEEK,
        PN_DBG_RANGE_WATCH,
        PN_DBG_PEEK_DUMP,
        PN_DBG_BIND_LOG,
        PN_DBG_BISECT,
        PN_DBG_SKIP_FS,
        PN_DBG_DRAW_SKIP_KEY,
        PN_DBG_DISPATCH_LOG,
        PN_DBG_DISPATCH_SKIP,
        PN_DBG_DISPATCH_SKIP_KEY,
        PN_DBG_DISP_OBJ,
        PN_DBG_MESH_LOG,
        PN_DBG_SAMP_LOG,
        PN_DBG_SHADER_STATS,
        PN_DBG_TBUF_LOG,
        PN_DBG_SB_WATCH,
        PN_DBG_GMEM_REACH,
        PN_DBG_PROF,
        PN_DBG_ZEROLOG,
        PN_DBG_SHARE_MISS,
        PN_DBG_NANSCAN_DUMP,
        PN_DBG_PRESENT_TRACE,
        PN_DBG_TEST_HANG,
        PN_DBG_XP_TS,
        PN_DBG_TL_POLL,
        PN_DBG_DONE_LAST,
        PN_DBG_GPU_FLOOR_LOG,
        PN_DBG_GPL_PROBE,
        PN_DBG_POOL_SLOT_BIND,
        PN_DBG_EAGER_TEX,
        PN_DBG_TEX_STATS_TABLE,
        PN_DBG_MEMLOG_IMG,
        PN_DBG_PARTLOG,
        PN_DBG_SYNCLOG,
        PN_DBG_RC_LOG,
        PN_DBG_TS_LOG,
        PN_DBG_EVENT_LOG,
        PN_DBG_GPUPROF,
        PN_DBG_GPUPROF_LIST,
        PN_DBG_LSFG_DUMP,
        PN_DBG_TEX_STATS,
        PN_DBG_SHLIB_CHECK,
        PN_DBG_NVN_SHDUMP,
        PN_DBG_NVN_CAPTURE,
    ];
    let union = all_56.iter().fold(0u64, |acc, &b| {
        assert_eq!(b.count_ones(), 1);
        assert_eq!(acc & b, 0, "duplicate debug bit {b:#x}");
        acc | b
    });
    assert_eq!(all_56.len(), 56);
    assert_eq!(union.count_ones(), 56);
    assert_eq!(PN_DBG_DRAW_MASK & !union, 0);
    assert_eq!(PN_DBG_TEX_MASK & !union, 0);
    assert_eq!(PN_DBG_PRESENT_MASK & !union, 0);
    assert_eq!(PN_DBG_DEV_MASK & !union, 0);
    assert_eq!(PN_DBG_PSO_MASK & !union, 0);

    // Disabled / zeroed env switches must leave debug flags == 0
    let mut off_env = HashMap::<String, String>::new();
    off_env.insert("DM_VK_VALIDATE".into(), "0".into());
    off_env.insert("DM_BOOTPROF".into(), "false".into());
    off_env.insert("DM_VK_ZLOG".into(), "0,min=4096".into());
    off_env.insert("DM_VK_MEMLOG".into(), "512,img=0".into());
    off_env.insert("DM_VK_GPU_FLOOR_LOG".into(), "0".into());
    off_env.insert("DM_VK_XP_TS".into(), "0".into());
    off_env.insert("DM_VK_ZEROLOG".into(), "0".into());
    off_env.insert("DM_VK_TBUF_LOG".into(), "0".into());
    off_env.insert("DM_VK_TEST_HANG".into(), "0,600".into());
    let mut cfg = PnEngineConfig::cool_baseline();
    cfg.apply_env_with(|k| off_env.get(k).cloned());
    assert_eq!(cfg.debug.flags, 0);
    assert!(!cfg.debug.any_active);

    // Every individual startup debug key must flip exactly when active
    let startup_cases: [(&str, &str, u64); 49] = [
        ("DM_BOOTPROF", "1", PN_DBG_BOOT_PROF),
        ("DM_VK_RT_LOG", "1280x720", PN_DBG_RT_LOG),
        ("DM_VK_VALIDATE", "1", PN_DBG_VK_VALIDATE),
        ("DM_VK_COMPILE_TRACE", "1", PN_DBG_COMPILE_TRACE),
        ("DM_VK_GUEST_FPCR", "1", PN_DBG_GUEST_FPCR),
        ("DM_VK_ZLOG", "1", PN_DBG_ZLOG),
        ("DM_VK_SB_PEEK", "deadbeef", PN_DBG_SB_PEEK),
        ("DM_VK_UB_PEEK", "deadbeef", PN_DBG_UB_PEEK),
        ("DM_VK_TEX_PEEK", "deadbeef", PN_DBG_TEX_PEEK),
        ("DM_VK_RANGE_WATCH", "0x10000+0x10", PN_DBG_RANGE_WATCH),
        ("DM_VK_PEEK_DUMP", "/data/local/tmp", PN_DBG_PEEK_DUMP),
        ("DM_VK_BIND_LOG", "deadbeef", PN_DBG_BIND_LOG),
        ("DM_VK_BISECT", "4:ff:ff", PN_DBG_BISECT),
        ("DM_VK_SKIP_FS", "deadbeef", PN_DBG_SKIP_FS),
        ("DM_VK_DRAW_SKIP_KEY", "deadbeef", PN_DBG_DRAW_SKIP_KEY),
        ("DM_VK_DISPATCH_LOG", "1", PN_DBG_DISPATCH_LOG),
        ("DM_VK_DISPATCH_SKIP", "1,5", PN_DBG_DISPATCH_SKIP),
        (
            "DM_VK_DISPATCH_SKIP_KEY",
            "deadbeef",
            PN_DBG_DISPATCH_SKIP_KEY,
        ),
        ("DM_VK_DISP_OBJ", "1", PN_DBG_DISP_OBJ),
        ("DM_VK_MESH_LOG", "1", PN_DBG_MESH_LOG),
        ("DM_VK_SAMP_LOG", "1", PN_DBG_SAMP_LOG),
        ("DM_VK_SHADER_STATS", "1", PN_DBG_SHADER_STATS),
        ("DM_VK_TBUF_LOG", "20", PN_DBG_TBUF_LOG),
        ("DM_VK_SB_WATCH", "1", PN_DBG_SB_WATCH),
        ("DM_VK_GMEM_REACH", "8", PN_DBG_GMEM_REACH),
        ("DM_VK_PROF", "1", PN_DBG_PROF),
        ("DM_VK_ZEROLOG", "5", PN_DBG_ZEROLOG),
        ("DM_VK_SHARE_MISS", "1", PN_DBG_SHARE_MISS),
        ("DM_VK_NANSCAN_DUMP", "0x81x512", PN_DBG_NANSCAN_DUMP),
        ("DM_VK_PRESENT_TRACE", "1", PN_DBG_PRESENT_TRACE),
        ("DM_VK_TEST_HANG", "1,100", PN_DBG_TEST_HANG),
        ("DM_VK_XP_TS", "1", PN_DBG_XP_TS),
        ("DM_VK_TL_POLL", "1", PN_DBG_TL_POLL),
        ("DM_VK_DONE_LAST", "1", PN_DBG_DONE_LAST),
        ("DM_VK_GPU_FLOOR_LOG", "1", PN_DBG_GPU_FLOOR_LOG),
        ("DM_VK_GPL_PROBE", "1", PN_DBG_GPL_PROBE),
        ("DM_VK_MEMLOG", "512,img=1.0", PN_DBG_MEMLOG_IMG),
        ("DM_VK_PARTLOG", "1", PN_DBG_PARTLOG),
        ("DM_VK_SYNCLOG", "10", PN_DBG_SYNCLOG),
        ("DM_VK_RC_LOG", "20", PN_DBG_RC_LOG),
        ("DM_VK_TS_LOG", "3", PN_DBG_TS_LOG),
        ("DM_VK_EVENT_LOG", "5", PN_DBG_EVENT_LOG),
        ("DM_VK_GPUPROF", "10", PN_DBG_GPUPROF),
        ("DM_VK_GPUPROF_LIST", "1", PN_DBG_GPUPROF_LIST),
        ("DM_LSFG_DUMP", "2", PN_DBG_LSFG_DUMP),
        ("DM_VK_TEX_STATS", "0xdeadbeef", PN_DBG_TEX_STATS),
        ("DM_VK_SHLIB_CHECK", "1", PN_DBG_SHLIB_CHECK),
        ("DM_NVN_SHDUMP", "/data/local/tmp/shdump", PN_DBG_NVN_SHDUMP),
        (
            "DM_NVN_CAPTURE",
            "10:1:/data/local/tmp/cap.nvncap",
            PN_DBG_NVN_CAPTURE,
        ),
    ];
    for (k, v, bit) in startup_cases {
        let mut single = HashMap::<String, String>::new();
        single.insert(k.to_owned(), v.to_owned());
        let mut c = PnEngineConfig::cool_baseline();
        c.apply_env_with(|key| single.get(key).cloned());
        assert_ne!(
            c.debug.flags & bit,
            0,
            "key {k}={v} did not set expected debug bit"
        );
        assert!(c.debug.any_active, "key {k}={v} did not set any_active");
    }
}

#[test]
fn live_controls_full_matrix_round_trip_and_clear() {
    let live = PnLiveControls::new();
    assert_eq!(live.debug_flags.load(Ordering::Acquire), 0);
    assert!(live.overlay_visible.load(Ordering::Acquire));
    assert_eq!(live.oq_sysmem.load(Ordering::Acquire), 0);

    let overrides = [
        ("DM_LSFG", "1"),
        ("DM_LSFG_MULT", "3"),
        ("DM_LSFG_TARGET", "120"),
        ("DM_LSFG_FLOW", "50"),
        ("DM_LSFG_MIN_FPS", "20"),
        ("DM_VK_FSR", "1"),
        ("DM_VK_FSR_SHARP", "-0.5"),
        ("DM_VK_FSR3_SHARP", "0.75"),
        ("DM_VK_NDSR", "2"),
        ("DM_VK_NDSR_SHARP", "0.1"),
        ("DM_VK_NDSR_INPUT", "sqrt"),
        ("DM_VK_GSR2_CLARITY", "4"),
        ("DM_VK_DLSS", "1"),
        ("DM_VK_DLSS_SHARP", "50"),
        ("DM_VK_PRESENT_NEAREST", "1"),
        ("DM_VK_PRESENT_SGSR", "1"),
        ("DM_VK_CRT", "3"),
        ("DM_VK_CRT_LINES", "240.0"),
        ("DM_VK_OVERLAY", "0"),
        ("DM_VK_STRETCH", "1"),
        ("DM_VK_PICTURE_SIZE", "80"),
        ("DM_VK_PICTURE_ASPECT", "16:9"),
        ("DM_VK_PRETRANSFORM", "0"),
        ("DM_VK_PRESENT_DEADLINE", "0"),
        ("DM_DRS", "70,100"),
        ("DM_DYNAMIC_RESOLUTION", "1"),
        ("DM_OPMODE", "docked"),
        ("DM_RUMBLE", "0"),
        ("DM_RUMBLE_GAIN", "1.5"),
        ("DM_PAD_DEADZONE", "0.2"),
        ("DM_PAD_ANTI_DEADZONE", "0.15,0.25"),
        ("DM_PAD_LABELLED", "1"),
        ("DM_MOTION", "0"),
        ("DM_PAD_MOTION", "0"),
        ("DM_MOTION_SENS", "2.0"),
        ("DM_LSFG_GEN_PREWAIT", "0"),
        ("DM_VK_FRAME_RATE", "0"),
        ("DM_VK_FRAME_RATE_HOLD", "1200"),
        ("DM_VK_PRESENT_GATE_WAIT", "12.5"),
        ("DM_VK_PRESENT_GRID", "0"),
        ("DM_VK_PRESENT_PREWAIT", "1"),
        ("DM_VK_ACQ_CPU_WAIT", "1"),
        ("DM_VK_PRESENT_QUEUE", "0"),
        ("DM_VK_SWAP_RB", "1"),
        ("DM_VK_FG_GRID", "1"),
        ("DM_VK_PRESENT_TRACE", "1"),
        ("DM_VK_PRESENT_BY_STORAGE", "0"),
        ("DM_VK_PACE_PANEL", "0"),
        ("DM_VK_HANG_S", "10.0"),
        ("DM_VK_HANG_EXIT", "0"),
        ("DM_VK_WATCHDOG", "5"),
        ("DM_VK_TL_POLL", "1"),
        ("DM_VK_DONE_LAST", "1"),
        ("DM_VK_UPLOAD_INFLIGHT_MB", "512.0"),
        ("DM_VK_GPU_FLOOR", "55"),
        ("DM_VK_GPU_FLOOR_AUTO", "2"),
        ("DM_VK_GPU_FLOOR_VIA", "adpf"),
        ("DM_VK_GPU_FLOOR_ADPF", "0"),
        ("DM_VK_GPU_FLOOR_PERIOD", "16.6"),
        ("DM_VK_GPU_FLOOR_HI", "1.5"),
        ("DM_VK_GPU_FLOOR_LO", "4.0"),
        ("DM_VK_GPU_FLOOR_OVER", "1.25"),
        ("DM_VK_GPU_FLOOR_SMOOTH", "1"),
        ("DM_VK_GPU_FLOOR_CPU_GUARD", "0"),
        ("DM_VK_GPU_FLOOR_LOG", "2"),
        ("PN_GPU_FLOOR_BEAT", "0"),
        ("PN_GPU_FLOOR_BEAT_MS", "4"),
        ("DM_VK_PCACHE_SAVE_S", "5"),
        ("DM_VK_PCACHE_SAVE_BIG_S", "300"),
        ("DM_VK_PREWARM_KEEP", "4096"),
        ("DM_VK_GPL_PROBE", "1"),
        ("DM_VK_GPL_GIVEUP", "0"),
        ("DM_VK_GPL_OPT", "0"),
        ("DM_VK_PSO_SLOTS", "2"),
        ("DM_VK_PSO_PREFETCH", "0"),
        ("DM_VK_PSO_FIRST_ATLAS", "1"),
        ("DM_VK_CS_ASYNC", "0"),
        ("DM_VK_CS_ASYNC_RETYPE", "0"),
        ("DM_VK_PSO_ORDER", "0"),
        ("DM_VK_SKIP_NDVE", "0"),
        ("DM_VK_PUSH_DESC", "0"),
        ("DM_VK_DRAW", "0"),
        ("DM_VK_TBUF_STATIC", "0"),
        ("DM_VK_PROF", "1"),
        ("DM_VK_PACE_LOG", "1000"),
        ("DM_VK_PACE_PROF", "8"),
        ("DM_VK_DYN_FILTER", "2"),
        ("DM_VK_PASS_KEEP", "0"),
        ("DM_VK_VB_FILTER", "0"),
        ("DM_VK_VIN_SKIP", "0"),
        ("DM_VK_VATTR_CLEAR", "0"),
        ("DM_VK_UB_DEFER", "0"),
        ("DM_VK_UB_DEFER_OUTSIDE", "0"),
        ("DM_VK_BC_RT", "0"),
        ("DM_VK_RP_AREA", "0"),
        ("DM_VK_LRZ_TOUCH", "2"),
        ("DM_VK_DS_PASS", "0"),
        ("DM_VK_BAR_KEEP", "0"),
        ("DM_VK_RD_GW", "0"),
        ("DM_VK_DRV_MEMO", "0"),
        ("DM_VK_DRV_STAMP", "0"),
        ("DM_VK_TBUF", "2"),
        ("DM_VK_TBUF_GW", "0"),
        ("DM_VK_TBUF_COPY", "0"),
        ("DM_VK_TBUF_HOT", "512.0"),
        ("DM_VK_TBUF_LOG", "50"),
        ("DM_VK_SB_GW", "0"),
        ("DM_VK_TEXU_ELEM", "0"),
        ("DM_VK_CS_IMG_ALIAS", "1"),
        ("DM_VK_PUSH_DELTA", "0"),
        ("DM_VK_DS_CLEAR_PASS", "0"),
        ("DM_VK_SCRATCH_DEPTH", "0"),
        ("DM_VK_TABLE_PREMAKE", "0"),
        ("DM_VK_TBUF_KEEP_PASS", "1"),
        ("DM_VK_VEGETATION", "0"),
        ("DM_VK_ARM_RES_ATOMIC", "0"),
        ("DM_VK_MESH_PREPASS_SKIP", "1"),
        ("DM_VK_MESH_PREPASS_DEPTH", "0"),
        ("DM_VK_MESH_PREPASS_SIDE", "0"),
        ("DM_VK_MDI_GPU", "0"),
        ("DM_VK_DLOOP_KEEP", "1"),
        ("DM_VK_DEPTH_FEEDBACK_SPLIT", "0"),
        ("DM_VK_BLEND_COPY", "0"),
        ("DM_VK_OQ_SYSMEM", "2"),
        ("DM_VK_IMG_RETYPE", "0"),
        ("DM_VK_IMG_FLOAT", "1"),
        ("DM_VK_DISPATCH_LOG", "1"),
        ("DM_VK_DISPATCH_ORDER", "1"),
        ("DM_VK_SAMP_LOG", "1"),
        ("DM_VK_SHADER_STATS", "1"),
        ("DM_VK_SB_WATCH", "1"),
        ("DM_VK_XP_TS", "0x3"),
        ("DM_VK_LOG_FROM", "120"),
        ("DM_VK_LOG_LINES", "500"),
        ("DM_VK_RT_LOG", "1920x1080"),
        ("DM_VK_RT_LOG_LINES", "100"),
        ("DM_VK_RANGE_WATCH_FRAMES", "10"),
        ("DM_VK_BISECT", "4:ffff:00aa"),
        ("DM_VK_DISPATCH_SKIP", "5,15"),
        ("DM_VK_SKIP_FS", "0x11,0x22"),
        ("DM_VK_BAR_SCOPED", "0"),
        ("DM_VK_TEX_FOLLOW", "2"),
        ("DM_VK_SPARSE_RES", "1,res_mb=16,dense_mb=64"),
        ("DM_VK_UBWC", "0"),
        ("DM_VK_RGBA8UI_PLAIN", "1"),
        ("DM_VK_ZSHARE", "0"),
        ("DM_VK_ZSHARE_MAX_MB", "48"),
        ("DM_VK_BIGIMG_MB", "128"),
        ("DM_VK_TEX_TRACK", "0"),
        ("DM_VK_BANDS", "0"),
        ("DM_VK_TEX_SOFT", "1"),
        ("DM_VK_TEX_SOFT_LEVELS", "3"),
        ("DM_VK_IMG_RESERVE_MB", "512"),
        ("DM_VK_IMG_PSI", "0,hold=4,ease=1.5,shrink=12"),
        ("DM_VK_IMG_GPU_ONCE", "1"),
        ("DM_VK_MEMLOG", "512,img=2.0"),
        ("DM_VK_IMG_LIMIT_MB", "1024"),
        ("DM_VK_PRUNE_MS", "5"),
        ("DM_VK_EAGER_TEX", "1"),
        ("DM_VK_UPLOAD_MT", "0"),
        ("DM_VK_UPLOAD_MT_MIN", "65536"),
        ("DM_VK_ASTC_KEEP_MB", "96"),
        ("DM_VK_NANSCAN_DUMP", "0x81x1024"),
        ("DM_VK_IMG_DEAD", "0"),
        ("DM_VK_B2T_MIRROR", "0"),
        ("DM_VK_TILED_WB", "0"),
        ("DM_VK_CUBE_VIEW_FIX", "0"),
        ("DM_VK_IMG_UPGRADE", "0"),
        ("DM_VK_VIEW_RELIST", "0"),
        ("DM_VK_VIEW_LEARN", "0"),
        ("DM_VK_TEX_MEMO", "0"),
        ("DM_VK_RAW32", "1"),
        ("DM_VK_POOL_SLOT_BIND", "1"),
        ("DM_VK_GW_SORT_KEEP", "0"),
        ("DM_VK_ROWS", "0"),
        ("DM_VK_DRAW_SKIP_KEY", "0x1111"),
        ("DM_VK_BIND_LOG", "0x2222"),
        ("DM_VK_DISPATCH_SKIP_KEY", "0x3333"),
        ("DM_VK_TEX_STATS_TABLE", "1"),
        ("DM_VK_STATS", "0"),
        ("DM_VK_OQ_SPLIT_PASS", "1"),
        ("DM_VK_REPLAY_NICE", "-4"),
        ("DM_VK_CHUNK", "300"),
        ("DM_VK_CHUNK_PASS", "75"),
        ("DM_VK_CHUNK_FIRST", "24"),
        ("DM_VK_PARTLOG", "1"),
        ("DM_VK_SYNCLOG", "12"),
        ("DM_VK_PASS_CLEARS", "0"),
        ("DM_VK_RC_QUERY_MEM", "1"),
        ("DM_VK_MESH_EMU_MB", "192"),
        ("DM_VK_MESH_EMU_BAR", "0"),
        ("DM_VK_MEMU_ARG_ALIGN", "0"),
        ("DM_VK_ENC", "0"),
        ("DM_VK_ENC_BATCH", "8192"),
        ("DM_VK_ENC_SPIN", "50"),
        ("DM_VK_ENC_TAIL", "4096"),
        ("DM_VK_ENC_THREADS", "2"),
        ("DM_VK_BAR_NARROW", "0"),
        ("DM_VK_GPUPROF", "8"),
        ("DM_VK_GPUPROF_LIST", "1"),
        ("DM_VK_GPUPROF_SPLIT", "4"),
        ("DM_VK_PLACE_JOIN_MB", "512"),
        ("DM_VK_COALESCE_PCT", "60"),
        ("DM_VK_MAPS", "2,cache=0"),
        ("DM_VK_MAPS_HIST", "55"),
        ("DM_VK_MAPS_BUDGET", "80"),
        ("DM_VK_UNPLACE_REMAP", "1"),
        ("DM_VK_IMGMEM", "0"),
        ("DM_VK_TEX_STATS", "0x1111,0x2222"),
        ("DM_VK_TEX_STATS_LINES", "400"),
        ("DM_VK_TEX_STATS_DRAWS", "3"),
        ("DM_VK_FORCE_NO_NULL_DESC", "1"),
        ("DM_LSFG_DUMP", "5"),
        ("DM_VK_FG_REFRESH_CAP", "0"),
        ("DM_VK_ADPF_GPU", "0"),
        ("DM_VK_ADPF_SPAN", "80"),
        ("DM_VK_AFF_REPLAY", "192"),
        ("DM_VK_AFF_ALL", "255"),
        ("DM_VK_FSR3_WAVE", "1"),
        ("DM_VK_FSR3_OUT", "1920x1080"),
        (
            "DM_VK_UPSCALE_DEBUG",
            "jx=-1,jy=-1,mx=-1,my=-1,mv=-1,unjitter=0,reset=1",
        ),
        ("DM_VK_GSR2_TUNE", "5"),
        ("DM_VK_SHADOW_CACHED", "1"),
        ("DM_DIRTY_CHUNK", "1"),
        ("DM_VK_GW_ROWS", "1"),
        ("DM_VK_AHB_ALIAS", "1"),
        (
            "DM_VK_GSR2_OVR",
            "vrej=0.5,vlo=0.2,kfov=0.8,minlerp=0.4,hmin=0.2",
        ),
        ("DM_VK_UB_STATS", "1000"),
        ("DM_VK_UBM_HASH", "0"),
        ("DM_VK_UB_INC", "0"),
        ("DM_VK_UB_ROUND", "1"),
        ("DM_VK_BG_TRIM", "0"),
        ("DM_VK_IMG_COLD", "1"),
        ("DM_VK_IMG_IDLE_WB", "1"),
        ("DM_VK_VPOOL_SPILL", "1"),
        ("DM_VK_TEX_WRITE_OWNED", "1"),
        ("DM_VK_DRAW_TEXTURE", "1"),
        ("DM_VK_REUP_SAME", "0"),
        ("DM_VK_REUP_LOG", "500"),
        ("DM_VK_TS_GAIN", "53"),
        ("DM_VK_CUBE_EVERY", "2"),
        ("DM_VK_PSO_MISS_BUDGET_MS", "8"),
        ("DM_VK_GAR_MEMO", "0"),
        ("DM_VK_RG_SHADOW", "1"),
        ("DM_VK_MEM_SHADOW", "1"),
        ("DM_VK_VMIRROR", "1"),
        ("DM_VK_MEM_LIFETIME", "1"),
        ("DM_VK_UPLOAD_MT_BCN", "1"),
        ("DM_VK_RG_RULES", "2"),
        ("DM_VK_READBACK_LOG", "1"),
        ("DM_NVN_OVERLAP_STATS", "120"),
        ("DM_NVN_TAIL_RELEASE", "2"),
        ("DM_NVN_RECORD_TWIN", "2"),
        ("DM_VK_TF_PASS", "2"),
        ("DM_VK_DEPTH_OFF_OP", "0"),
        ("DM_VK_DEPTH_EQ_RELAX", "1"),
        ("DM_VK_BIND_REUSE", "0"),
        ("DM_VK_INSTANCE", "1"),
        ("DM_VK_UB_SLOT_MEMO", "1"),
        ("DM_VK_ENC_BINDS", "1"),
    ];

    assert_eq!(overrides.len(), ALL_LIVE_KEYS.len());

    let mut env_map = HashMap::<String, String>::new();
    for &(k, v) in &overrides {
        env_map.insert(k.to_owned(), v.to_owned());
    }
    live.apply_env_with(|k| env_map.get(k).cloned());

    // Spot-check critical live fields across all categories
    assert_eq!(
        f32::from_bits(live.watchdog_s_bits.load(Ordering::Acquire)),
        5.0
    );
    assert!(!live.overlay_visible.load(Ordering::Acquire));
    assert!(live.picture_stretch.load(Ordering::Acquire));
    assert_eq!(live.picture_size_pct.load(Ordering::Acquire), 80);
    assert_eq!(
        live.picture_aspect_packed.load(Ordering::Acquire),
        (16 << 16) | 9
    );
    assert!(live.ub_slot_memo.load(Ordering::Acquire));
    assert!(live.enc_binds.load(Ordering::Acquire));
    assert_eq!(
        live.drs_range_packed.load(Ordering::Acquire),
        (70 << 16) | 100
    );
    assert_eq!(
        live.opmode.load(Ordering::Acquire),
        PnOpModePolicy::Docked as u32
    );
    assert_eq!(live.crt_mode.load(Ordering::Acquire), 3);
    assert_eq!(
        f32::from_bits(live.crt_lines_bits.load(Ordering::Acquire)),
        240.0
    );
    assert_eq!(live.gpu_floor_via.load(Ordering::Acquire), 2);
    assert_eq!(live.gpu_floor_pct.load(Ordering::Acquire), 55);
    assert_eq!(live.pso_slots.load(Ordering::Acquire), 2);
    assert_eq!(live.rt_log_w.load(Ordering::Acquire), 1920);
    assert_eq!(live.rt_log_h.load(Ordering::Acquire), 1080);
    assert_eq!(live.bisect_stage.load(Ordering::Acquire), 4);
    assert_eq!(live.bisect_mask.load(Ordering::Acquire), 0xffff);
    assert_eq!(live.bisect_val.load(Ordering::Acquire), 0x00aa);
    assert!(live.dispatch_skip_active.load(Ordering::Acquire));
    assert_eq!(live.dispatch_skip_from.load(Ordering::Acquire), 5);
    assert_eq!(live.dispatch_skip_to.load(Ordering::Acquire), 15);
    assert_eq!(live.skip_fs_count.load(Ordering::Acquire), 2);
    assert_eq!(live.skip_fs_keys[0].load(Ordering::Acquire), 0x11);
    assert_eq!(live.skip_fs_keys[1].load(Ordering::Acquire), 0x22);
    assert_eq!(
        f32::from_bits(live.sparse_res_mb_bits.load(Ordering::Acquire)),
        16.0
    );
    assert_eq!(
        f32::from_bits(live.sparse_dense_mb_bits.load(Ordering::Acquire)),
        64.0
    );
    assert_eq!(
        f32::from_bits(live.img_psi_hold_bits.load(Ordering::Acquire)),
        4.0
    );
    assert_eq!(
        f32::from_bits(live.img_psi_ease_bits.load(Ordering::Acquire)),
        1.5
    );
    assert_eq!(
        f32::from_bits(live.img_psi_shrink_bits.load(Ordering::Acquire)),
        12.0
    );
    assert_eq!(live.nanscan_dump_fmt.load(Ordering::Acquire), 0x81);
    assert_eq!(live.nanscan_dump_w.load(Ordering::Acquire), 1024);
    assert!(live.nanscan_dump_active.load(Ordering::Acquire));

    assert!(live.instance_coalesce.load(Ordering::Acquire));
    assert_eq!(live.xp_ts_mask.load(Ordering::Acquire), 3);

    // Every live debug flag should now be set in debug_flags
    let df = live.debug_flags.load(Ordering::Acquire);
    assert_ne!(df & PN_DBG_PRESENT_TRACE, 0);
    assert_ne!(df & PN_DBG_TL_POLL, 0);
    assert_ne!(df & PN_DBG_DONE_LAST, 0);
    assert_ne!(df & PN_DBG_GPU_FLOOR_LOG, 0);
    assert_ne!(df & PN_DBG_GPL_PROBE, 0);
    assert_ne!(df & PN_DBG_PROF, 0);
    assert_ne!(df & PN_DBG_TBUF_LOG, 0);
    assert_ne!(df & PN_DBG_DISPATCH_LOG, 0);
    assert_ne!(df & PN_DBG_SAMP_LOG, 0);
    assert_ne!(df & PN_DBG_SHADER_STATS, 0);
    assert_ne!(df & PN_DBG_SB_WATCH, 0);
    assert_ne!(df & PN_DBG_XP_TS, 0);
    assert_ne!(df & PN_DBG_RT_LOG, 0);
    assert_ne!(df & PN_DBG_BISECT, 0);
    assert_ne!(df & PN_DBG_DISPATCH_SKIP, 0);
    assert_ne!(df & PN_DBG_SKIP_FS, 0);
    assert_ne!(df & PN_DBG_MEMLOG_IMG, 0);
    assert_ne!(df & PN_DBG_EAGER_TEX, 0);
    assert_ne!(df & PN_DBG_NANSCAN_DUMP, 0);
    assert_ne!(df & PN_DBG_POOL_SLOT_BIND, 0);
    assert_ne!(df & PN_DBG_DRAW_SKIP_KEY, 0);
    assert_ne!(df & PN_DBG_BIND_LOG, 0);
    assert_ne!(df & PN_DBG_DISPATCH_SKIP_KEY, 0);
    assert_ne!(df & PN_DBG_TEX_STATS_TABLE, 0);
    assert_ne!(df & PN_DBG_PARTLOG, 0);
    assert_ne!(df & PN_DBG_SYNCLOG, 0);
    assert_ne!(df & PN_DBG_GPUPROF, 0);
    assert_ne!(df & PN_DBG_GPUPROF_LIST, 0);
    assert_ne!(df & PN_DBG_LSFG_DUMP, 0);
    assert_ne!(df & PN_DBG_TEX_STATS, 0);

    // Spot-check new Battle-1b live fields
    assert_eq!(live.dlss_mode.load(Ordering::Acquire), 1);
    assert!(!live.vk_stats.load(Ordering::Acquire));
    assert!(live.oq_split_pass.load(Ordering::Acquire));
    assert_eq!(live.oq_sysmem.load(Ordering::Acquire), 2);
    assert_eq!(live.replay_nice.load(Ordering::Acquire), -4);
    assert_eq!(live.chunk_draws.load(Ordering::Acquire), 300);
    assert_eq!(live.chunk_pass_draws.load(Ordering::Acquire), 75);
    assert_eq!(live.chunk_first_draws.load(Ordering::Acquire), 24);
    assert!(!live.arm_res_atomic.load(Ordering::Acquire));
    assert_eq!(live.synclog.load(Ordering::Acquire), 12);
    assert!(!live.pass_clears.load(Ordering::Acquire));
    assert!(live.rc_query_mem.load(Ordering::Acquire));
    assert_eq!(live.mesh_emu_mb.load(Ordering::Acquire), 192);
    assert!(!live.mesh_emu_bar.load(Ordering::Acquire));
    assert!(!live.memu_arg_align.load(Ordering::Acquire));
    assert!(!live.enc_enabled.load(Ordering::Acquire));
    assert_eq!(live.enc_batch.load(Ordering::Acquire), 8192);
    assert_eq!(live.enc_spin_us.load(Ordering::Acquire), 50);
    assert_eq!(live.enc_tail_every.load(Ordering::Acquire), 4096);
    assert_eq!(live.enc_threads.load(Ordering::Acquire), 2);
    assert!(!live.bar_narrow.load(Ordering::Acquire));
    assert_eq!(live.gpuprof_every.load(Ordering::Acquire), 8);
    assert!(live.gpuprof_list.load(Ordering::Acquire));
    assert_eq!(live.gpuprof_split.load(Ordering::Acquire), 4);
    assert_eq!(live.place_join_mb.load(Ordering::Acquire), 512);
    assert_eq!(live.coalesce_pct.load(Ordering::Acquire), 60);
    assert_eq!(live.maps_mode.load(Ordering::Acquire), 2);
    assert!(!live.maps_cache.load(Ordering::Acquire));
    assert_eq!(live.maps_hist_pct.load(Ordering::Acquire), 55);
    assert_eq!(live.maps_budget_pct.load(Ordering::Acquire), 80);
    assert!(live.unplace_remap.load(Ordering::Acquire));
    assert!(!live.imgmem.load(Ordering::Acquire));
    assert_eq!(live.tex_stats_count.load(Ordering::Acquire), 2);
    assert_eq!(live.tex_stats_keys[0].load(Ordering::Acquire), 0x1111);
    assert_eq!(live.tex_stats_keys[1].load(Ordering::Acquire), 0x2222);
    assert_eq!(live.tex_stats_lines.load(Ordering::Acquire), 400);
    assert_eq!(live.tex_stats_draws.load(Ordering::Acquire), 3);
    assert!(live.force_no_null_desc.load(Ordering::Acquire));
    assert_eq!(live.lsfg_dump.load(Ordering::Acquire), 5);
    assert!(!live.fg_refresh_cap.load(Ordering::Acquire));
    assert!(!live.adpf_gpu.load(Ordering::Acquire));
    assert_eq!(live.adpf_span_pct.load(Ordering::Acquire), 80);
    assert_eq!(live.aff_replay.load(Ordering::Acquire), 192);
    assert_eq!(live.aff_all.load(Ordering::Acquire), 255);
    assert_eq!(live.fsr3_wave.load(Ordering::Acquire), 1);
    assert_eq!(live.fsr3_out_w.load(Ordering::Acquire), 1920);
    assert_eq!(live.fsr3_out_h.load(Ordering::Acquire), 1080);
    assert_eq!(live.upscale_debug_jx.load(Ordering::Acquire), -1);
    assert_eq!(live.upscale_debug_reset.load(Ordering::Acquire), 1);
    assert_eq!(live.gsr2_tune.load(Ordering::Acquire), 5);
    assert_eq!(live.shadow_cached.load(Ordering::Acquire), 1);
    assert_eq!(live.dirty_chunk.load(Ordering::Acquire), 1);
    assert_eq!(live.gw_rows.load(Ordering::Acquire), 1);
    assert_eq!(live.ahb_alias.load(Ordering::Acquire), 1);
    assert_eq!(
        f32::from_bits(live.gsr2_ovr_vrej_bits.load(Ordering::Acquire)),
        0.5
    );
    assert_eq!(
        f32::from_bits(live.gsr2_ovr_kfov_bits.load(Ordering::Acquire)),
        0.8
    );
    assert_eq!(live.ub_stats_ms.load(Ordering::Acquire), 1000);
    assert!(!live.ubm_hash.load(Ordering::Acquire));
    assert_eq!(live.ub_inc.load(Ordering::Acquire), 0);
    assert!(live.ub_round.load(Ordering::Acquire));
    assert!(!live.bg_trim.load(Ordering::Acquire));
    assert!(live.img_cold.load(Ordering::Acquire));
    assert!(live.img_idle_wb.load(Ordering::Acquire));
    assert!(live.vpool_spill.load(Ordering::Acquire));
    assert!(live.tex_write_owned.load(Ordering::Acquire));
    assert!(live.draw_texture.load(Ordering::Acquire));
    assert_eq!(live.reup_same.load(Ordering::Acquire), 0);
    assert_eq!(live.reup_log_ms.load(Ordering::Acquire), 500);
    assert_eq!(live.ts_gain_pct.load(Ordering::Acquire), 53);
    assert_eq!(live.cube_every.load(Ordering::Acquire), 2);
    assert_eq!(live.pso_miss_budget_ms.load(Ordering::Acquire), 8);
    assert!(!live.gar_memo.load(Ordering::Acquire));
    assert!(live.rg_shadow.load(Ordering::Acquire));
    assert!(live.mem_shadow.load(Ordering::Acquire));
    assert_eq!(live.vmirror.load(Ordering::Acquire), 1);
    assert!(live.acq_cpu_wait.load(Ordering::Acquire));
    assert_eq!(live.present_queue.load(Ordering::Acquire), 0);
    assert_eq!(live.swap_rb.load(Ordering::Acquire), 1);
    assert!(live.fg_grid.load(Ordering::Acquire));
    assert_eq!(live.mem_lifetime.load(Ordering::Acquire), 1);
    assert_eq!(live.upload_mt_bcn.load(Ordering::Acquire), 1);
    assert_eq!(live.depth_off_op.load(Ordering::Acquire), 0);
    assert_eq!(live.depth_eq_relax.load(Ordering::Acquire), 1);
    assert_eq!(live.rg_rules.load(Ordering::Acquire), 2);
    assert_eq!(live.readback_log.load(Ordering::Acquire), 1);
    assert_eq!(live.nvn_overlap_stats.load(Ordering::Acquire), 120);
    assert_eq!(live.nvn_tail_release.load(Ordering::Acquire), 2);
    assert_eq!(live.nvn_record_twin.load(Ordering::Acquire), 2);
    assert_eq!(live.tf_pass.load(Ordering::Acquire), 2);

    // Unknown keys return false
    assert!(!live.apply_kv("DM_UNKNOWN_KEY_1234", Some("1")));

    // Reverting every live key with None clears everything cleanly back to defaults
    live.apply_env_with(|_| None);
    assert_eq!(live.debug_flags.load(Ordering::Acquire), 0);
    assert_eq!(
        f32::from_bits(live.watchdog_s_bits.load(Ordering::Acquire)),
        0.0
    );
    assert!(live.overlay_visible.load(Ordering::Acquire));
    assert_eq!(live.oq_sysmem.load(Ordering::Acquire), 0);
    assert!(!live.picture_stretch.load(Ordering::Acquire));
    assert_eq!(live.picture_size_pct.load(Ordering::Acquire), 100);
    assert_eq!(live.bisect_stage.load(Ordering::Acquire), -1);
    assert!(!live.dispatch_skip_active.load(Ordering::Acquire));
    assert_eq!(live.skip_fs_count.load(Ordering::Acquire), 0);
    assert!(!live.nanscan_dump_active.load(Ordering::Acquire));
    assert_eq!(live.dlss_mode.load(Ordering::Acquire), 3);
    assert_eq!(live.replay_nice.load(Ordering::Acquire), -8);
    assert_eq!(live.chunk_draws.load(Ordering::Acquire), -1);
    assert_eq!(live.chunk_pass_draws.load(Ordering::Acquire), -1);
    assert_eq!(live.chunk_first_draws.load(Ordering::Acquire), -1);
    assert!(live.arm_res_atomic.load(Ordering::Acquire));
    assert_eq!(live.place_join_mb.load(Ordering::Acquire), -1);
    assert_eq!(live.adpf_span_pct.load(Ordering::Acquire), -1);
    assert_eq!(live.fsr3_wave.load(Ordering::Acquire), -1);
    assert_eq!(live.gsr2_tune.load(Ordering::Acquire), -1);
    assert_eq!(live.shadow_cached.load(Ordering::Acquire), -1);
    assert_eq!(live.dirty_chunk.load(Ordering::Acquire), -1);
    assert_eq!(live.gw_rows.load(Ordering::Acquire), -1);
    assert_eq!(live.ahb_alias.load(Ordering::Acquire), -1);
    assert_eq!(live.tex_stats_count.load(Ordering::Acquire), 0);
    assert!(f32::from_bits(live.gsr2_ovr_vrej_bits.load(Ordering::Acquire)).is_nan());
    assert_eq!(live.ub_inc.load(Ordering::Acquire), -1);
    assert!(!live.ub_round.load(Ordering::Acquire));
    assert!(live.bg_trim.load(Ordering::Acquire));
    assert!(!live.img_cold.load(Ordering::Acquire));
    assert!(!live.img_idle_wb.load(Ordering::Acquire));
    assert!(!live.vpool_spill.load(Ordering::Acquire));
    assert!(!live.tex_write_owned.load(Ordering::Acquire));
    assert!(!live.draw_texture.load(Ordering::Acquire));
    assert_eq!(live.reup_same.load(Ordering::Acquire), -1);
    assert!(live.ubm_hash.load(Ordering::Acquire));
    assert!(live.gar_memo.load(Ordering::Acquire));
    assert!(!live.rg_shadow.load(Ordering::Acquire));
    assert!(!live.mem_shadow.load(Ordering::Acquire));
    assert_eq!(live.vmirror.load(Ordering::Acquire), -1);
    assert!(!live.acq_cpu_wait.load(Ordering::Acquire));
    assert_eq!(live.present_queue.load(Ordering::Acquire), -1);
    assert_eq!(live.swap_rb.load(Ordering::Acquire), -1);
    assert!(!live.fg_grid.load(Ordering::Acquire));
    assert_eq!(live.mem_lifetime.load(Ordering::Acquire), -1);
    assert_eq!(live.upload_mt_bcn.load(Ordering::Acquire), -1);
    assert_eq!(live.depth_off_op.load(Ordering::Acquire), -1);
    assert_eq!(live.depth_eq_relax.load(Ordering::Acquire), -1);
    assert_eq!(live.rg_rules.load(Ordering::Acquire), -1);
    assert_eq!(live.readback_log.load(Ordering::Acquire), 0);
    assert_eq!(live.nvn_overlap_stats.load(Ordering::Acquire), 0);
    assert_eq!(live.nvn_tail_release.load(Ordering::Acquire), -1);
    assert_eq!(live.nvn_record_twin.load(Ordering::Acquire), -1);
    assert_eq!(live.tf_pass.load(Ordering::Acquire), 1);

    // Verify FFI live control helpers and generation increments
    let mut ffi_live = PnLiveControls::new();
    unsafe { pn_live_controls_init(&raw mut ffi_live) };
    let gen0 = unsafe { pn_live_controls_generation(&raw const ffi_live) };
    assert_eq!(gen0, 1);
    let k_trace = CString::new("DM_VK_PRESENT_TRACE").unwrap();
    let v_on = CString::new("1").unwrap();
    assert!(unsafe {
        pn_live_controls_apply_kv(&raw mut ffi_live, k_trace.as_ptr(), v_on.as_ptr())
    });
    assert_eq!(
        unsafe { pn_live_controls_generation(&raw const ffi_live) },
        2
    );
    assert_ne!(
        unsafe { pn_live_controls_debug_flags(&raw const ffi_live) } & PN_DBG_PRESENT_TRACE,
        0
    );
    let k_unknown = CString::new("DM_NOT_LIVE").unwrap();
    assert!(!unsafe {
        pn_live_controls_apply_kv(&raw mut ffi_live, k_unknown.as_ptr(), v_on.as_ptr())
    });
    assert_eq!(
        unsafe { pn_live_controls_generation(&raw const ffi_live) },
        2
    );

    // Verify DM_VK_DEPTH_EQ_RELAX tri-state round-trip (-1 / 0 / 1)
    let k_deq = CString::new("DM_VK_DEPTH_EQ_RELAX").unwrap();
    let v_off = CString::new("0").unwrap();
    let v_def = CString::new("-1").unwrap();
    assert_eq!(ffi_live.depth_eq_relax.load(Ordering::Acquire), -1);
    assert!(unsafe { pn_live_controls_apply_kv(&raw mut ffi_live, k_deq.as_ptr(), v_on.as_ptr()) });
    assert_eq!(ffi_live.depth_eq_relax.load(Ordering::Acquire), 1);
    assert!(unsafe {
        pn_live_controls_apply_kv(&raw mut ffi_live, k_deq.as_ptr(), v_off.as_ptr())
    });
    assert_eq!(ffi_live.depth_eq_relax.load(Ordering::Acquire), 0);
    assert!(unsafe {
        pn_live_controls_apply_kv(&raw mut ffi_live, k_deq.as_ptr(), v_def.as_ptr())
    });
    assert_eq!(ffi_live.depth_eq_relax.load(Ordering::Acquire), -1);
    assert!(unsafe { pn_live_controls_apply_kv(&raw mut ffi_live, k_deq.as_ptr(), v_on.as_ptr()) });
    assert_eq!(ffi_live.depth_eq_relax.load(Ordering::Acquire), 1);
    assert!(unsafe {
        pn_live_controls_apply_kv(&raw mut ffi_live, k_deq.as_ptr(), std::ptr::null())
    });
    assert_eq!(ffi_live.depth_eq_relax.load(Ordering::Acquire), -1);
}

#[test]
fn auto_adapt_tristate_and_budget_env_overrides() {
    let live = PnLiveControls::new();
    // Defaults: tri-state switches start at -1 (auto / HAL default)
    assert_eq!(live.vmirror.load(Ordering::Acquire), -1);
    assert_eq!(live.upload_mt_bcn.load(Ordering::Acquire), -1);
    assert_eq!(live.pso_miss_budget_ms.load(Ordering::Acquire), -1);

    // Explicit disable overrides stay distinct from -1
    assert!(live.apply_kv("DM_VK_VMIRROR", Some("0")));
    assert_eq!(live.vmirror.load(Ordering::Acquire), 0);
    assert!(live.apply_kv("DM_VK_VMIRROR", Some("false")));
    assert_eq!(live.vmirror.load(Ordering::Acquire), 0);
    assert!(live.apply_kv("DM_VK_UPLOAD_MT_BCN", Some("0")));
    assert_eq!(live.upload_mt_bcn.load(Ordering::Acquire), 0);
    assert!(live.apply_kv("DM_VK_PSO_MISS_BUDGET_MS", Some("0")));
    assert_eq!(live.pso_miss_budget_ms.load(Ordering::Acquire), 0);

    // Explicit enable overrides
    assert!(live.apply_kv("DM_VK_VMIRROR", Some("1")));
    assert_eq!(live.vmirror.load(Ordering::Acquire), 1);
    assert!(live.apply_kv("DM_VK_VMIRROR", Some("true")));
    assert_eq!(live.vmirror.load(Ordering::Acquire), 1);
    assert!(live.apply_kv("DM_VK_UPLOAD_MT_BCN", Some("1")));
    assert_eq!(live.upload_mt_bcn.load(Ordering::Acquire), 1);
    assert!(live.apply_kv("DM_VK_PSO_MISS_BUDGET_MS", Some("6")));
    assert_eq!(live.pso_miss_budget_ms.load(Ordering::Acquire), 6);

    // Explicit -1 and unset restore auto mode
    assert!(live.apply_kv("DM_VK_VMIRROR", Some("-1")));
    assert_eq!(live.vmirror.load(Ordering::Acquire), -1);
    assert!(live.apply_kv("DM_VK_VMIRROR", Some("1")));
    assert!(live.apply_kv("DM_VK_VMIRROR", None));
    assert_eq!(live.vmirror.load(Ordering::Acquire), -1);
    assert!(live.apply_kv("DM_VK_UPLOAD_MT_BCN", None));
    assert_eq!(live.upload_mt_bcn.load(Ordering::Acquire), -1);
    assert!(live.apply_kv("DM_VK_PSO_MISS_BUDGET_MS", None));
    assert_eq!(live.pso_miss_budget_ms.load(Ordering::Acquire), -1);
    assert!(live.apply_kv("DM_VK_PSO_MISS_BUDGET_MS", Some("-5")));
    assert_eq!(live.pso_miss_budget_ms.load(Ordering::Acquire), -1);
}

#[test]
fn config_str_table_handles_unset_empty_utf8_long_and_live_updates() {
    let long_str = "x".repeat(4500);
    let mut env = HashMap::<String, String>::new();
    for (idx, id) in PnConfigStrId::ALL.iter().enumerate() {
        let val = match idx % 4 {
            0 => format!("/data/local/tmp/pn_{idx}_{}", id.env_key()),
            1 => String::new(), // empty must behave as unset (None)
            2 => long_str.clone(),
            _ => format!("utf8_ümlaut_{idx}"),
        };
        env.insert(id.env_key().to_owned(), val);
    }
    let tbl = PnConfigStrTable::from_env_with(|k| env.get(k).cloned());
    for (idx, id) in PnConfigStrId::ALL.iter().enumerate() {
        let got = tbl.get(*id);
        match idx % 4 {
            0 => assert_eq!(
                got.unwrap().to_str().unwrap(),
                format!("/data/local/tmp/pn_{idx}_{}", id.env_key())
            ),
            1 => assert!(got.is_none(), "{:?} empty string should map to None", id),
            2 => assert_eq!(got.unwrap().to_str().unwrap().len(), 4500),
            _ => assert_eq!(got.unwrap().to_str().unwrap(), format!("utf8_ümlaut_{idx}")),
        }
    }

    // Exercise live string FFI + pn_rt_config_str / pn_rt_config_str_or safely under lock
    let _guard = PROCESS_ENV_LOCK.lock().unwrap();
    let test_val = CString::new("1280x720").unwrap();
    unsafe { pn_rt_config_set_live_str(PnConfigStrId::RtLog, test_val.as_ptr()) };

    let mut small = [0 as c_char; 5];
    let full_len =
        unsafe { pn_rt_config_live_str(PnConfigStrId::RtLog, small.as_mut_ptr(), small.len()) };
    assert_eq!(full_len, 8);
    let prefix = unsafe { CStr::from_ptr(small.as_ptr()) }.to_str().unwrap();
    assert_eq!(prefix, "1280");

    let empty = CString::new("").unwrap();
    unsafe { pn_rt_config_set_live_str(PnConfigStrId::RtLog, empty.as_ptr()) };
    let cleared_len =
        unsafe { pn_rt_config_live_str(PnConfigStrId::RtLog, small.as_mut_ptr(), small.len()) };
    assert_eq!(cleared_len, 0);
    assert_eq!(small[0], 0);

    // Verify pn_rt_config_str_or returns fallback when startup key is unset
    let fallback = CString::new("/fallback/tmp").unwrap();
    if pn_rt_config_str(PnConfigStrId::PeekDump).is_null() {
        let p = unsafe { pn_rt_config_str_or(PnConfigStrId::PeekDump, fallback.as_ptr()) };
        assert_eq!(
            unsafe { CStr::from_ptr(p) }.to_str().unwrap(),
            "/fallback/tmp"
        );
    }

    // Verify FFI pn_engine_config_from_env + pn_live_controls_from_env + pn_live_controls_sync_env
    let cfg = pn_engine_config_from_env(0, 0);
    let _ = cfg;
    let mut lc = PnLiveControls::new();
    unsafe {
        pn_live_controls_from_env(&raw mut lc);
        pn_live_controls_sync_env(&raw mut lc);
    }
    assert!(unsafe { pn_live_controls_generation(&raw const lc) } >= 2);

    // Check is_live() matches expected startup vs live string IDs
    assert!(PnConfigStrId::PlaceJoinMb.is_live());
    assert!(PnConfigStrId::TexStats.is_live());
    assert!(PnConfigStrId::Fsr3Out.is_live());
    assert!(!PnConfigStrId::NvnGpuTs.is_live());
    assert!(!PnConfigStrId::GuestVulkan.is_live());
    assert!(!PnConfigStrId::OneLane.is_live());
}

#[test]
fn auto_env_keys_mask_and_ffi_lookup_work_for_all_keys() {
    assert_eq!(AUTO_ENV_KEYS.len(), 23);
    for (idx, &key) in AUTO_ENV_KEYS.iter().enumerate() {
        let mut single = HashMap::<String, String>::new();
        single.insert(key.to_owned(), "1".to_owned());
        let mut cfg = PnEngineConfig::cool_baseline();
        cfg.apply_env_with(|k| single.get(k).cloned());
        assert_eq!(cfg.dev.auto_env_set_mask, 1u32 << (idx as u32));

        let c_key = CString::new(key).unwrap();
        assert!(unsafe { pn_rt_config_auto_key_is_set(&raw const cfg, c_key.as_ptr()) });
    }

    let cfg = PnEngineConfig::cool_baseline();
    let unknown = CString::new("DM_VK_NOT_AUTO").unwrap();
    assert!(!unsafe { pn_rt_config_auto_key_is_set(&raw const cfg, unknown.as_ptr()) });
    assert!(!unsafe { pn_rt_config_auto_key_is_set(ptr::null(), unknown.as_ptr()) });
    assert!(!unsafe { pn_rt_config_auto_key_is_set(&raw const cfg, ptr::null()) });
}

#[test]
fn audit_fixes_memlog_img_live_dbg_mask_and_selftest_env() {
    // 1. DM_VK_MEMLOG=img=5 must clear memlog_mb (512 -> 0) while keeping PN_DBG_MEMLOG_IMG on.
    let mut cfg_img = PnEngineConfig::cool_baseline();
    assert_eq!(cfg_img.dev.memlog_mb, 512);
    let img_only = HashMap::from([("DM_VK_MEMLOG".to_owned(), "img=5".to_owned())]);
    cfg_img.apply_env_with(|k| img_only.get(k).cloned());
    assert_eq!(cfg_img.dev.memlog_mb, 0);
    assert_ne!(cfg_img.debug.flags & PN_DBG_MEMLOG_IMG, 0);

    let mut cfg_both = PnEngineConfig::cool_baseline();
    let img_and_mb = HashMap::from([("DM_VK_MEMLOG".to_owned(), "256,img=5".to_owned())]);
    cfg_both.apply_env_with(|k| img_and_mb.get(k).cloned());
    assert_eq!(cfg_both.dev.memlog_mb, 256);
    assert_ne!(cfg_both.debug.flags & PN_DBG_MEMLOG_IMG, 0);

    // 2. Startup-enabled live debug bits must turn off via live controls while non-live startup bits stay on.
    let mut cfg_dbg = PnEngineConfig::cool_baseline();
    let dbg_env = HashMap::from([
        ("DM_VK_PRESENT_TRACE".to_owned(), "1".to_owned()),
        ("DM_VK_BIND_LOG".to_owned(), "0x1234".to_owned()),
        ("DM_VK_VALIDATE".to_owned(), "1".to_owned()),
    ]);
    cfg_dbg.apply_env_with(|k| dbg_env.get(k).cloned());
    let live = PnLiveControls::from_env_with(|k| dbg_env.get(k).cloned());
    let effective0 =
        (cfg_dbg.debug.flags & !PN_DBG_LIVE_MASK) | live.debug_flags.load(Ordering::Acquire);
    assert_ne!(effective0 & PN_DBG_PRESENT_TRACE, 0);
    assert_ne!(effective0 & PN_DBG_BIND_LOG, 0);
    assert_ne!(effective0 & PN_DBG_VK_VALIDATE, 0);

    assert!(live.apply_kv("DM_VK_PRESENT_TRACE", Some("0")));
    assert!(live.apply_kv("DM_VK_BIND_LOG", None));
    let effective1 =
        (cfg_dbg.debug.flags & !PN_DBG_LIVE_MASK) | live.debug_flags.load(Ordering::Acquire);
    assert_eq!(effective1 & PN_DBG_PRESENT_TRACE, 0);
    assert_eq!(effective1 & PN_DBG_BIND_LOG, 0);
    assert_ne!(effective1 & PN_DBG_VK_VALIDATE, 0);

    // 3. pn_rt_config_selftest_frames_env() reads and clamps NXHOST_VK_SELFTEST directly.
    let _guard = PROCESS_ENV_LOCK.lock().unwrap();
    let prev = std::env::var_os("NXHOST_VK_SELFTEST");
    unsafe {
        std::env::set_var("NXHOST_VK_SELFTEST", "12");
    }
    assert_eq!(pn_rt_config_selftest_frames_env(), 12);
    unsafe {
        std::env::set_var("NXHOST_VK_SELFTEST", "-4");
    }
    assert_eq!(pn_rt_config_selftest_frames_env(), 0);
    unsafe {
        match prev {
            Some(v) => std::env::set_var("NXHOST_VK_SELFTEST", v),
            None => std::env::remove_var("NXHOST_VK_SELFTEST"),
        }
    }
}

#[test]
fn pre_init_non_latching_env_helpers_work() {
    let _guard = PROCESS_ENV_LOCK.lock().unwrap();
    let keys = [
        "DM_VK_RED_REPEAT",
        "DM_VK_FORCE_NO_NULL_DESC",
        "DM_LSFG",
        "DM_LSFG_MULT",
        "DM_LSFG_TARGET",
        "DM_LSFG_FLOW",
        "DM_VK_FORCE_SHADOW",
        "DM_VK_FORCE_BCN_FALLBACK",
        "DM_VK_FD_ALIAS",
        "DM_THERMAL_CAP",
        "DM_VK_FORCE_NO_VSTORES",
    ];
    let saved: Vec<(&str, Option<std::ffi::OsString>)> =
        keys.iter().map(|&k| (k, std::env::var_os(k))).collect();

    unsafe {
        for &k in &keys {
            std::env::remove_var(k);
        }
    }

    assert_eq!(pn_rt_config_red_repeat_env(), 1);
    assert!(!pn_rt_config_force_no_null_desc_env());
    assert!(pn_rt_config_fd_alias_env());
    assert!(!pn_rt_config_thermal_cap_env());
    assert!(!pn_rt_config_force_no_vstores_env());

    let (mut on, mut mult, mut target, mut flow) = (true, 99, 99, 99);
    unsafe { pn_rt_config_lsfg_env(&raw mut on, &raw mut mult, &raw mut target, &raw mut flow) };
    assert!(!on);
    assert_eq!((mult, target, flow), (2, 0, 0));
    // vka_rt_lsfg_env reads the live controls instead once one changed (generation > 2): made from
    // the same unset environment they give what it gives, so frame generation keeps its flow (auto, 0)
    let live = PnLiveControls::from_env_with(|_| None);
    assert!(live.apply_kv("DM_VK_CRT", Some("1")));
    for (val, want) in [
        (None, 0),
        (Some("auto"), 0),
        (Some("kgsl"), 1),
        (Some("adpf"), 2),
        (Some("off"), 3),
    ] {
        assert!(live.apply_kv("DM_VK_GPU_FLOOR_VIA", val));
        assert_eq!(
            live.gpu_floor_via.load(Ordering::Acquire),
            want,
            "DM_VK_GPU_FLOOR_VIA={val:?}"
        );
    }
    assert_eq!(live.lsfg_enabled.load(Ordering::Acquire), on);
    assert_eq!(live.lsfg_mult.load(Ordering::Acquire) as i32, mult);
    assert_eq!(live.lsfg_target.load(Ordering::Acquire) as i32, target);
    assert_eq!(live.lsfg_flow_pct.load(Ordering::Acquire) as i32, flow);
    for (val, want) in [
        (None, 0),
        (Some("0"), 0),
        (Some("10"), 25),
        (Some("50"), 50),
        (Some("200"), 100),
    ] {
        assert!(live.apply_kv("DM_LSFG_FLOW", val));
        assert_eq!(
            live.lsfg_flow_pct.load(Ordering::Acquire),
            want,
            "DM_LSFG_FLOW={val:?}"
        );
    }

    let (mut shadow, mut bcn) = (true, true);
    unsafe { pn_rt_config_hal_force_flags_env(&raw mut shadow, &raw mut bcn) };
    assert!(!shadow);
    assert!(!bcn);

    unsafe {
        std::env::set_var("DM_VK_RED_REPEAT", "4");
        std::env::set_var("DM_VK_FORCE_NO_NULL_DESC", "1");
        std::env::set_var("DM_LSFG", "1");
        std::env::set_var("DM_LSFG_MULT", "3");
        std::env::set_var("DM_LSFG_TARGET", "120");
        std::env::set_var("DM_LSFG_FLOW", "75");
        std::env::set_var("DM_VK_FORCE_SHADOW", "1");
        std::env::set_var("DM_VK_FORCE_BCN_FALLBACK", "true");
        std::env::set_var("DM_VK_FD_ALIAS", "0");
        std::env::set_var("DM_THERMAL_CAP", "1");
        std::env::set_var("DM_VK_FORCE_NO_VSTORES", "1");
    }

    assert_eq!(pn_rt_config_red_repeat_env(), 4);
    assert!(pn_rt_config_force_no_null_desc_env());
    assert!(!pn_rt_config_fd_alias_env());
    assert!(pn_rt_config_thermal_cap_env());
    assert!(pn_rt_config_force_no_vstores_env());
    unsafe { pn_rt_config_lsfg_env(&raw mut on, &raw mut mult, &raw mut target, &raw mut flow) };
    assert!(on);
    assert_eq!((mult, target, flow), (3, 120, 75));
    unsafe { pn_rt_config_hal_force_flags_env(&raw mut shadow, &raw mut bcn) };
    assert!(shadow);
    assert!(bcn);

    // Verify DM_VK_EVENT_GATE=0 disables event gating (maps to event_wait = 2 unless event_wait = 0)
    let mut gate_off = PnEngineConfig::cool_baseline();
    let gate_map = HashMap::from([("DM_VK_EVENT_GATE".to_owned(), "0".to_owned())]);
    gate_off.apply_env_with(|k| gate_map.get(k).cloned());
    assert_eq!(gate_off.dev.event_wait, 2);

    let mut wait_zero = PnEngineConfig::cool_baseline();
    let wait_zero_map = HashMap::from([
        ("DM_VK_EVENT_WAIT".to_owned(), "0".to_owned()),
        ("DM_VK_EVENT_GATE".to_owned(), "0".to_owned()),
    ]);
    wait_zero.apply_env_with(|k| wait_zero_map.get(k).cloned());
    assert_eq!(wait_zero.dev.event_wait, 0);

    unsafe {
        for (k, v) in saved {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
    }
}
