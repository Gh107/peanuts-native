// Peanuts Native — Vulkan Replay Subsystem Configs & Debug Bitmask
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::ffi::CStr;
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};

use crate::policy::PnEngineConfig;

// ---- Diagnostic / Debug Bitflags (`PnDebugConfig.flags` & `PnLiveControls.debug_flags`) ----

pub const PN_DBG_BOOT_PROF: u64 = 0x0000_0000_0001;
pub const PN_DBG_GUEST_DBG: u64 = 0x0000_0000_0002;
pub const PN_DBG_FS_LOG: u64 = 0x0000_0000_0004;
pub const PN_DBG_RT_LOG: u64 = 0x0000_0000_0008;
pub const PN_DBG_VK_VALIDATE: u64 = 0x0000_0000_0010;
pub const PN_DBG_NANSCAN: u64 = 0x0000_0000_0020;
pub const PN_DBG_STATS_OVERLAY: u64 = 0x0000_0000_0040;
pub const PN_DBG_COMPILE_TRACE: u64 = 0x0000_0000_0080;
pub const PN_DBG_GUEST_FPCR: u64 = 0x0000_0000_0100;
pub const PN_DBG_ZLOG: u64 = 0x0000_0000_0200;
pub const PN_DBG_SB_PEEK: u64 = 0x0000_0000_0400;
pub const PN_DBG_UB_PEEK: u64 = 0x0000_0000_0800;
pub const PN_DBG_TEX_PEEK: u64 = 0x0000_0000_1000;
pub const PN_DBG_RANGE_WATCH: u64 = 0x0000_0000_2000;
pub const PN_DBG_PEEK_DUMP: u64 = 0x0000_0000_4000;
pub const PN_DBG_BIND_LOG: u64 = 0x0000_0000_8000;
pub const PN_DBG_BISECT: u64 = 0x0000_0001_0000;
pub const PN_DBG_SKIP_FS: u64 = 0x0000_0002_0000;
pub const PN_DBG_DRAW_SKIP_KEY: u64 = 0x0000_0004_0000;
pub const PN_DBG_DISPATCH_LOG: u64 = 0x0000_0008_0000;
pub const PN_DBG_DISPATCH_SKIP: u64 = 0x0000_0010_0000;
pub const PN_DBG_DISPATCH_SKIP_KEY: u64 = 0x0000_0020_0000;
pub const PN_DBG_DISP_OBJ: u64 = 0x0000_0040_0000;
pub const PN_DBG_MESH_LOG: u64 = 0x0000_0080_0000;
pub const PN_DBG_SAMP_LOG: u64 = 0x0000_0100_0000;
pub const PN_DBG_SHADER_STATS: u64 = 0x0000_0200_0000;
pub const PN_DBG_TBUF_LOG: u64 = 0x0000_0400_0000;
pub const PN_DBG_SB_WATCH: u64 = 0x0000_0800_0000;
pub const PN_DBG_GMEM_REACH: u64 = 0x0000_1000_0000;
pub const PN_DBG_PROF: u64 = 0x0000_2000_0000;
pub const PN_DBG_ZEROLOG: u64 = 0x0000_4000_0000;
pub const PN_DBG_SHARE_MISS: u64 = 0x0000_8000_0000;
pub const PN_DBG_NANSCAN_DUMP: u64 = 0x0001_0000_0000;
pub const PN_DBG_PRESENT_TRACE: u64 = 0x0002_0000_0000;
pub const PN_DBG_TEST_HANG: u64 = 0x0004_0000_0000;
pub const PN_DBG_XP_TS: u64 = 0x0008_0000_0000;
pub const PN_DBG_TL_POLL: u64 = 0x0010_0000_0000;
pub const PN_DBG_DONE_LAST: u64 = 0x0020_0000_0000;
pub const PN_DBG_GPU_FLOOR_LOG: u64 = 0x0040_0000_0000;
pub const PN_DBG_GPL_PROBE: u64 = 0x0080_0000_0000;
pub const PN_DBG_POOL_SLOT_BIND: u64 = 0x0100_0000_0000;
pub const PN_DBG_EAGER_TEX: u64 = 0x0200_0000_0000;
pub const PN_DBG_TEX_STATS_TABLE: u64 = 0x0400_0000_0000;
pub const PN_DBG_MEMLOG_IMG: u64 = 0x0800_0000_0000;
pub const PN_DBG_PARTLOG: u64 = 0x1000_0000_0000;
pub const PN_DBG_SYNCLOG: u64 = 0x2000_0000_0000;
pub const PN_DBG_RC_LOG: u64 = 0x4000_0000_0000;
pub const PN_DBG_TS_LOG: u64 = 0x8000_0000_0000;
pub const PN_DBG_EVENT_LOG: u64 = 0x0001_0000_0000_0000;
pub const PN_DBG_GPUPROF: u64 = 0x0002_0000_0000_0000;
pub const PN_DBG_GPUPROF_LIST: u64 = 0x0004_0000_0000_0000;
pub const PN_DBG_LSFG_DUMP: u64 = 0x0008_0000_0000_0000;
pub const PN_DBG_TEX_STATS: u64 = 0x0010_0000_0000_0000;
pub const PN_DBG_SHLIB_CHECK: u64 = 0x0020_0000_0000_0000;
pub const PN_DBG_NVN_SHDUMP: u64 = 0x0040_0000_0000_0000;
pub const PN_DBG_NVN_CAPTURE: u64 = 0x0080_0000_0000_0000;

pub const PN_DBG_DRAW_MASK: u64 = PN_DBG_RT_LOG
    | PN_DBG_ZLOG
    | PN_DBG_SB_PEEK
    | PN_DBG_UB_PEEK
    | PN_DBG_TEX_PEEK
    | PN_DBG_RANGE_WATCH
    | PN_DBG_PEEK_DUMP
    | PN_DBG_BIND_LOG
    | PN_DBG_BISECT
    | PN_DBG_SKIP_FS
    | PN_DBG_DRAW_SKIP_KEY
    | PN_DBG_DISPATCH_LOG
    | PN_DBG_DISPATCH_SKIP
    | PN_DBG_DISPATCH_SKIP_KEY
    | PN_DBG_DISP_OBJ
    | PN_DBG_MESH_LOG
    | PN_DBG_SAMP_LOG
    | PN_DBG_SHADER_STATS
    | PN_DBG_TBUF_LOG
    | PN_DBG_SB_WATCH
    | PN_DBG_GMEM_REACH
    | PN_DBG_PROF
    | PN_DBG_NANSCAN_DUMP
    | PN_DBG_XP_TS
    | PN_DBG_TEX_STATS_TABLE;

pub const PN_DBG_TEX_MASK: u64 = PN_DBG_SAMP_LOG
    | PN_DBG_ZEROLOG
    | PN_DBG_SHARE_MISS
    | PN_DBG_NANSCAN_DUMP
    | PN_DBG_XP_TS
    | PN_DBG_POOL_SLOT_BIND
    | PN_DBG_EAGER_TEX
    | PN_DBG_MEMLOG_IMG;

pub const PN_DBG_PRESENT_MASK: u64 = PN_DBG_PRESENT_TRACE | PN_DBG_TEST_HANG;
pub const PN_DBG_DEV_MASK: u64 =
    PN_DBG_VK_VALIDATE | PN_DBG_COMPILE_TRACE | PN_DBG_GUEST_FPCR | PN_DBG_TL_POLL | PN_DBG_DONE_LAST | PN_DBG_GPU_FLOOR_LOG;
pub const PN_DBG_PSO_MASK: u64 = PN_DBG_GPL_PROBE;

/// Bitmask of all `PN_DBG_*` flags controlled dynamically via `PnLiveControls`.
///
/// Startup-only bits outside this mask stay controlled by `PnEngineConfig::debug.flags`,
/// while live-controlled bits resolve exclusively from `PnLiveControls::debug_flags`.
pub const PN_DBG_LIVE_MASK: u64 = PN_DBG_PRESENT_TRACE
    | PN_DBG_TL_POLL
    | PN_DBG_DONE_LAST
    | PN_DBG_GPU_FLOOR_LOG
    | PN_DBG_GPL_PROBE
    | PN_DBG_PROF
    | PN_DBG_TBUF_LOG
    | PN_DBG_DISPATCH_LOG
    | PN_DBG_SAMP_LOG
    | PN_DBG_SHADER_STATS
    | PN_DBG_SB_WATCH
    | PN_DBG_XP_TS
    | PN_DBG_RT_LOG
    | PN_DBG_BISECT
    | PN_DBG_DISPATCH_SKIP
    | PN_DBG_SKIP_FS
    | PN_DBG_MEMLOG_IMG
    | PN_DBG_EAGER_TEX
    | PN_DBG_NANSCAN_DUMP
    | PN_DBG_POOL_SLOT_BIND
    | PN_DBG_DRAW_SKIP_KEY
    | PN_DBG_BIND_LOG
    | PN_DBG_DISPATCH_SKIP_KEY
    | PN_DBG_TEX_STATS_TABLE
    | PN_DBG_PARTLOG
    | PN_DBG_SYNCLOG
    | PN_DBG_GPUPROF
    | PN_DBG_GPUPROF_LIST
    | PN_DBG_LSFG_DUMP
    | PN_DBG_TEX_STATS;

/// Ordered list of the 22 `auto_defaults.rs` keys whose env presence is recorded in `PnVulkanDevConfig::auto_env_set_mask`.
pub const AUTO_ENV_KEYS: [&str; 23] = [
    "DM_VK_MESH",
    "DM_VK_VIN_DYN",
    "DM_VK_PREWARM",
    "DM_VK_DYN_FILTER",
    "DM_VK_DEPTH_ONLY_BLEND",
    "DM_VK_DESC_LOCK",
    "DM_VK_PSO_SLOTS",
    "DM_VK_PRESENT_GATE_WAIT",
    "DM_VK_ZSHARE_MAX_MB",
    "DM_VK_FSR3_WAVE",
    "DM_VK_SUBGROUP_GS",
    "DM_VK_SHUFFLE_LDS",
    "DM_VK_QUAD_SHFL",
    "DM_VK_CS_WARM",
    "DM_VK_PUSH_DELTA",
    "DM_VK_ONE_LANE",
    "DM_VK_GS_FILL",
    "DM_VK_IMG_DECL",
    "DM_VK_VIN_SCALED_CVT",
    "DM_VK_SUBGROUP_PIN",
    "DM_VK_MESH_PREPASS_SKIP",
    "DM_VK_PUSH_DESC",
    "DM_VK_PRESENT_QUEUE",
];

/// Returns the bit index in `auto_env_set_mask` if `key` is a `auto_defaults.rs` switch.
#[inline]
pub fn auto_env_key_bit(key: &str) -> Option<u32> {
    AUTO_ENV_KEYS
        .iter()
        .position(|&k| k == key)
        .map(|idx| 1u32 << (idx as u32))
}

/// Startup Vulkan device, timeline, and GPU-floor configuration (`vka_dev.c`).
///
/// Fields with `-1` default represent driver-probed / `auto_defaults.rs` sentinels.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnVulkanDevConfig {
    /// `DM_VK_DESC_LOCK`: `-1` = auto (the HAL's `desc_lock`), `0` = off, `1` = on.
    pub desc_lock: i32,
    /// `DM_VK_PUSH_STORAGE`: `-1` = auto (Qualcomm's driver before 512.800), `0` = off, `1` = on, `2` = check mode.
    pub push_storage: i32,
    /// `DM_VK_FILL_SPLIT`: `-1` = auto (the HAL's `fill_split`), `0` = off, `1` = on.
    pub fill_split: i32,
    /// `DM_VK_MESH`: `-1` = auto (`!(mesh_ext && driver_id == QCOM)`), `0` = off, `1` = on.
    pub mesh: i32,
    /// `DM_VK_MESH_EMU`: `-1` = auto (`!V.task`), `0` = off, `1` = on.
    pub mesh_emu: i32,
    /// `DM_VK_VIN_DYN`: `-1` = auto (off where the HAL's `vin_dyn_off`), `0` = off, `1` = on.
    pub vin_dyn: i32,
    /// `DM_VK_VIN_SCALED_CVT`: `-1` = auto (`driver_id == QCOM`), `0` = off, `1` = on.
    pub vin_scaled_cvt: i32,
    /// `DM_VK_TL_HOST`: `-1` = auto (probe), `0` = GPU signals, `1` = host signals.
    pub tl_host: i32,
    /// `DM_VK_EVENT_WAIT`: default `1` (`0` = pass, `2` = park, `3` = no host event).
    pub event_wait: i32,
    /// `DM_VK_MEMLOG`: MiB allocation step for memory log (default `512`, `0` = off).
    pub memlog_mb: u32,
    /// Bitmask of `AUTO_ENV_KEYS` explicitly non-empty in the startup environment.
    pub auto_env_set_mask: u32,
    /// `DM_VK_RED_REPEAT`: repeat count per `VRED_ONCE` site (default `1`).
    pub red_repeat: i32,
    /// `DM_LONGFRAME_THREADS`: thread-sampler polling period in ms (default `250`, `0` = off).
    pub longframe_threads_ms: u32,
    /// `DM_VK_WORKER_FRAMES`: max frames game runs ahead of replay worker (default `1`).
    pub worker_frames: u32,
    /// `DM_VK_QS_TRACE`: queue-scheduler ring size in events (default `512`, max `65536`, `0` = off).
    pub qs_trace: u32,
    /// `DM_VK_EVENT_LOG`: max GPU-wait park/release log lines (default `0`).
    pub event_log: i32,
    /// `DM_VK_VALIDATE`: enable Khronos validation layer if installed (default `false`).
    pub validate: bool,
    /// `DM_VK_GUEST_FPCR`: keep guest FPCR instead of setting host FPCR 0 (default `false`).
    pub guest_fpcr: bool,
    /// `DM_VK_COMPILE_TRACE`: log driver module/pipeline compile durations (default `false`).
    pub compile_trace: bool,
    /// `DM_VK_DEVICE_FAULT`: enable `VK_EXT_device_fault` if supported (default `true`).
    pub device_fault: bool,
    /// Whether `DM_VK_DEVICE_FAULT` was explicitly present in startup env (for fault log formatting).
    pub device_fault_env_set: bool,
    /// `DM_VK_XFB`: enable `VK_EXT_transform_feedback` if supported (default `true`).
    pub xfb: bool,
    /// `DM_VK_FB_LOOP`: enable `VK_EXT_attachment_feedback_loop_*` if supported (default `true`).
    pub fb_loop: bool,
    /// `DM_VK_UBWC_RAWVIEW`: enable `VK_EXT_image_compression_control` if supported (default `true`).
    pub ubwc_rawview: bool,
    /// `DM_VK_RC_GPU`: enable `VK_EXT_conditional_rendering` (default `false`).
    pub rc_gpu: bool,
    /// `DM_VK_TU_FLUSHALL`: whether Turnip `TU_DEBUG=flushall` diagnostic logging is enabled (default `false`).
    pub tu_flushall: bool,
    /// `DM_VK_IR3_NOPREAMBLE`: set at all (any value), log the `IR3_SHADER_DEBUG` Turnip got (default `false`).
    pub ir3_nopreamble: bool,
    /// `DM_VK_GPL`: enable `VK_EXT_graphics_pipeline_library` (default `true`).
    pub gpl: bool,
    /// `DM_VK_GATE_EVENT`: use host VkEvent for CPU-waited gates (default `true`; `0` aliases `event_wait=3`).
    pub gate_event: bool,
    /// `DM_VK_GPU_FLOOR_KGSL`: allow KGSL power constraint floor (default `true`).
    pub gpu_floor_kgsl: bool,
    /// `DM_VK_FORCE_SHADOW`: force shadow buffer pool strategy in HAL (default `false`).
    pub force_shadow: bool,
    /// `DM_VK_FORCE_BCN_FALLBACK`: force software BCn decoding in HAL (default `false`).
    pub force_bcn_fallback: bool,
    /// `DM_VK_FORCE_NO_NULL_DESC`: force 1x1 dummy descriptor fallback in LSFG (default `false`).
    pub force_no_null_desc: bool,
    /// `DM_VK_ADPF`: enable Android ADPF performance hint session (default `true`).
    pub adpf_enabled: bool,
    /// `DM_VK_ADPF_PIPELINE`: mark ADPF session as graphics pipeline (default `true`).
    pub adpf_pipeline: bool,
    /// `DM_VK_WORKER`: enable async command replay worker thread (default `true`).
    pub worker_enabled: bool,
    /// `DM_VK_ROBUST_BUFFER`: `-1` = the HAL's per-backend default (`robust_buffer_access`), `0` = off,
    /// `1` = `robustBufferAccess` on where the device has it (a read past a buffer returns zero).
    pub robust_buffer: i32,
    /// `DM_COMPAT`: the fix table of the signed kits applies (default `true`; `0` = no row applies).
    pub compat: bool,
    /// `DM_VK_MESH_PAYLOAD_DIRECT`: read mesh task payloads directly from the arena instead of copying via workgroup memory (default `false`).
    pub mesh_payload_direct: bool,
}

impl Default for PnVulkanDevConfig {
    fn default() -> Self {
        Self {
            desc_lock: -1,
            push_storage: -1,
            fill_split: -1,
            mesh: -1,
            mesh_emu: -1,
            vin_dyn: -1,
            vin_scaled_cvt: -1,
            tl_host: -1,
            event_wait: 1,
            memlog_mb: 512,
            auto_env_set_mask: 0,
            red_repeat: 1,
            longframe_threads_ms: 250,
            worker_frames: 1,
            qs_trace: 512,
            event_log: 0,
            validate: false,
            guest_fpcr: false,
            compile_trace: false,
            device_fault: true,
            device_fault_env_set: false,
            xfb: true,
            fb_loop: true,
            ubwc_rawview: true,
            rc_gpu: false,
            tu_flushall: false,
            ir3_nopreamble: false,
            gpl: true,
            gate_event: true,
            gpu_floor_kgsl: true,
            force_shadow: false,
            force_bcn_fallback: false,
            force_no_null_desc: false,
            adpf_enabled: true,
            adpf_pipeline: true,
            worker_enabled: true,
            robust_buffer: -1,
            compat: true,
            mesh_payload_direct: false,
        }
    }
}

/// Startup presentation configuration (`vka_present.c`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnPresentConfig {
    /// `NXHOST_VK_SELFTEST`: selftest frame count (default `0`).
    pub selftest_frames: i32,
    /// `DM_VK_TEST_HANG`: hang test mode (`0` = off, `1` = next fence, `2` = unreachable).
    pub test_hang_mode: i32,
    /// `DM_VK_TEST_HANG`: present ticket at which to trigger hang test (default `600`).
    pub test_hang_at: i32,
    /// `DM_FPS`: `30` or `60` when explicitly pinned, else `0` (`mtl_fps_target` falls back to `60`).
    pub dm_fps: i32,
    /// `DM_VK_PRESENT_TL_NO_PREWAIT`: skip CPU prewait under host-signalled timelines (default `false`).
    pub tl_no_prewait: bool,
    /// `DM_VK_MAILBOX`: opt-in `VK_PRESENT_MODE_MAILBOX_KHR` swapchain mode when supported (default `false`).
    pub mailbox: bool,
    /// `DM_VK_PRESENT_SCALE`: `false` = off/default (leave swapchain/target sizing untouched),
    /// `true` = `device` (clamp oversized guest swapchain/crop to surface dimensions, never upscaling beyond panel size).
    pub present_scale_device: bool,
    /// `DM_VK_LATENCY`: `1` measures input to screen times, `2` to `7` also compare a way to less of it (default `0`: off).
    pub latency: u32,
    /// The options of rt-scheduler's `pacing`, a bit each: `DM_VK_PRESENT_QUEUE_LIMIT` 1, `DM_VK_PRESENT_EARLY` 2, `DM_VK_INPUT_PREDICT` 4, `DM_VK_PRESENT_DRAIN` 8; `DM_VK_PRESENT_ORDER` 16 is `present_policy`'s (default `0`: off).
    pub pacing: u32,
}

impl Default for PnPresentConfig {
    fn default() -> Self {
        Self {
            selftest_frames: 0,
            test_hang_mode: 0,
            test_hang_at: 600,
            dm_fps: 0,
            tl_no_prewait: false,
            mailbox: false,
            present_scale_device: false,
            latency: 0,
            pacing: 0,
        }
    }
}

/// Startup pipeline cache, prewarm, async PSO, and compute-lane configuration (`vka_pso.c`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnPsoConfig {
    /// `DM_VK_PCACHE_KEEP`: max stale shader % before discarding pipeline cache (default `50`).
    pub pcache_keep_pct: i32,
    /// `DM_VK_PREWARM`: `-1` = auto (the HAL's `prewarm_threads`: 0 or 4), `0` = off, `1..=4` threads.
    pub prewarm: i32,
    /// `DM_VK_PREWARM_MAX`: max pipelines compiled by prewarm threads (default `16384` on >= 8 GiB RAM,
    /// `8192` on 6..8 GiB, `4096` below 6 GiB unless explicitly overridden).
    pub prewarm_max: u32,
    /// `DM_VK_PREWARM_MEM_MB`: MemAvailable threshold for extra prewarm threads (default `2048`).
    pub prewarm_mem_mb: u32,
    /// `DM_VK_PREWARM_WAIT_S`: the longest a start waits for a list of earlier runs that does not say what they used
    /// (default `60`, `0` = not at all).
    pub prewarm_wait_s: u32,
    /// `DM_VK_PREWARM_WHY`: diagnostic log limit for prewarm misses (default `64`).
    pub prewarm_why: i32,
    /// `DM_VK_DEPTH_ONLY_BLEND`: `-1` = auto (the HAL's `depth_only_blend`), `0` = off, `1` = on.
    pub depth_only_blend: i32,
    /// `DM_VK_GS_FIXED_TOPOLOGY`: `-1` = auto (the HAL's `fixed_topology_gs`), `0` = off, `1` = on.
    pub gs_fixed_topology: i32,
    /// `DM_VK_CS_WARM`: `-1` = auto (`Turnip`), `0` = off, `1` = on.
    pub cs_warm: i32,
    /// `DM_VK_CS_WARM` `max=` option: max compute shaders to warm (default `256`).
    pub cs_warm_max: i32,
    /// `DM_VK_CS_WARM` `stop=` option: stop threshold in ms (default `1000`).
    pub cs_warm_stop_ms: u32,
    /// `DM_VK_PSO_ASYNC`: async graphics PSO threads (`0..=4`, default `0`).
    pub pso_async: i32,
    /// `DM_VK_PSO_PREP`: shader parts pre-compilation (`0` = off, `1` = auto/on, `2` = force, default `1`).
    pub pso_prep: i32,
    /// `DM_VK_PSO_PREP_DEPTH0`: `-1` = auto cascade, `0` = GL near=-w, `1` = zero near=0.
    pub pso_prep_depth0: i32,
    /// `DM_VK_PSO_PARTS_KEEP_MB`: max parts cache size to keep across updates (default `640`).
    pub pso_parts_keep_mb: u32,
    /// `DM_VK_PSO_PREP_MIN_AVAIL_MB`: stop preparing under this MemAvailable MiB (default `1024`).
    pub pso_prep_min_avail_mb: u32,
    /// `DM_VK_PSO_PREP_THREADS`: preparing worker count (`1..=8`, default `4`).
    pub pso_prep_threads: i32,
    /// `DM_VK_CS_LANE`: compute async lane threads (`<= 2`, default `2`, `0` = disabled).
    pub cs_lane: i32,
    /// `DM_VK_CS_LANE` `mem=` option: MemAvailable floor in MiB (default `1024`).
    pub cs_lane_mem_mb: u32,
    /// `DM_VK_PCACHE=0`: pipeline cache file disabled (default `false`).
    pub pcache_disabled: bool,
    /// `DM_VK_PREWARM_SEED`: include compiled-in profile seed keys (default `true`).
    pub prewarm_seed: bool,
    /// `PN_SHADERWATCH`: Smoother-next-start hot-pipeline tracking enabled (default `false`).
    pub shaderwatch: bool,
    /// `DM_VK_PSO_LINK_NOW`: link cached shader parts synchronously on frame miss (default `true`).
    pub pso_link_now: bool,
    /// `DM_VK_PSO_CAREFUL`: a pipeline left out because the driver's compiler crashed in it is made once more without optimization and with its constants set (default `true`).
    pub pso_careful: bool,
    /// `DM_VK_PSO_CONTAIN`: with a driver known to crash in its compiler, a crash there ends the one compile, not the game (default `true`).
    pub pso_contain: bool,
    /// `DM_VK_PSO_PREP_COVER`: include pixel-input cover pairs in prepare step (default `true`).
    pub pso_prep_cover: bool,
    /// `DM_VK_PSO_PARTS_DELTA`: write runtime parts to `.parts.delta` (default `true`).
    pub pso_parts_delta: bool,
    /// `DM_VK_PSO_PREP_GUARD`: track `.inflight`/`.skip` guard files (default `true`).
    pub pso_prep_guard: bool,
    /// `DM_VK_PSO_PREP_STUCK_S`: a preparing-step thread compiling one program for longer than this many seconds no
    /// longer holds the step: the program is left out (`.skip`) and the step goes on (default `90`; `0` = never).
    pub pso_prep_stuck_s: u32,
    /// `DM_GLSLC_CAPTURE`: non-empty runtime GLSLC capture directory set (disables prewarm/pcache).
    pub glslc_capture: bool,
    /// `DM_VK_ADAPT`: the engine adapts to what the driver does on this device (`crates/rt-gpu-hal` `guard`: a start that
    /// follows a death inside the startup prewarm runs it a step lower): `1` = on (default), `0` = off.
    pub adapt: i32,
}

impl Default for PnPsoConfig {
    fn default() -> Self {
        Self {
            pcache_keep_pct: 50,
            prewarm: -1,
            prewarm_max: 16384,
            prewarm_mem_mb: 2048,
            prewarm_wait_s: 60,
            prewarm_why: 64,
            depth_only_blend: -1,
            gs_fixed_topology: -1,
            cs_warm: -1,
            cs_warm_max: 256,
            cs_warm_stop_ms: 1000,
            pso_async: 0,
            pso_prep: 1,
            pso_prep_depth0: -1,
            pso_parts_keep_mb: 640,
            pso_prep_min_avail_mb: 1024,
            pso_prep_threads: 4,
            cs_lane: 2,
            cs_lane_mem_mb: 1024,
            pcache_disabled: false,
            prewarm_seed: true,
            shaderwatch: false,
            pso_link_now: true,
            pso_careful: true,
            pso_contain: true,
            pso_prep_cover: true,
            pso_parts_delta: true,
            pso_prep_guard: true,
            pso_prep_stuck_s: 90,
            glslc_capture: false,
            adapt: 1,
        }
    }
}

impl PnPsoConfig {
    /// Devices strictly below this total RAM (MiB) receive bounded startup prewarm defaults.
    const TIGHT_RAM_MB: u64 = 6144;
    /// Devices strictly below this total RAM (MiB) (and >= 6 GiB) cap startup prewarm at 8192.
    const MID_RAM_MB: u64 = 8192;
    /// Default startup prewarm cap on tight-RAM devices (`< 6 GiB`).
    const LOW_MEM_PREWARM_CAP: u32 = 4096;
    /// Default startup prewarm cap on mid-RAM devices (`6..8 GiB`).
    const MID_MEM_PREWARM_CAP: u32 = 8192;

    /// Returns the effective startup prewarm cap for `total_ram_mb`:
    /// `4096` on `< 6 GiB`, `8192` on `6..8 GiB`, `prewarm_max` (`16384`) on `>= 8 GiB`,
    /// unless `explicit` is set.
    #[inline]
    pub fn effective_prewarm_max(&self, total_ram_mb: u64, explicit: bool) -> u32 {
        if !explicit && total_ram_mb > 0 {
            if total_ram_mb < Self::TIGHT_RAM_MB {
                self.prewarm_max.min(Self::LOW_MEM_PREWARM_CAP)
            } else if total_ram_mb < Self::MID_RAM_MB {
                self.prewarm_max.min(Self::MID_MEM_PREWARM_CAP)
            } else {
                self.prewarm_max
            }
        } else {
            self.prewarm_max
        }
    }

    /// Returns the effective background prefetch mode for `total_ram_mb`, forcing `0` on
    /// `< 6 GiB` devices unless `explicit` is set.
    #[inline]
    pub fn effective_prefetch_mode(
        &self,
        default_mode: i32,
        total_ram_mb: u64,
        explicit: bool,
    ) -> i32 {
        if !explicit && total_ram_mb > 0 && total_ram_mb < Self::TIGHT_RAM_MB {
            0
        } else {
            default_mode
        }
    }
}

/// Startup draw/dispatch replay and diagnostic key-table configuration (`vka_draw.c`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnDrawConfig {
    /// `DM_VK_RANGE_WATCH` guest address (`0` = disabled).
    pub range_watch_addr: u64,
    /// `DM_VK_RANGE_WATCH` byte length (`0` = disabled, else `4..=64` 4-byte aligned).
    pub range_watch_len: i32,
    /// `DM_VK_RS_PAIR_RECHECK`: recheck denied color and depth pairs when downscaling.
    pub rs_pair_recheck: bool,
    /// `DM_VK_COLOR_FEEDBACK_COPY`: snapshot sampled color attachments before writes.
    pub color_feedback_copy: bool,
    /// `DM_VK_CLASSIC_RP`: `-1` = policy default (`gpu.render_pass == ClassicRp`), `0` = dynamic, `1` = classic.
    pub classic_rp: i32,
    /// `DM_VK_ZLOG` `min=` option: minimum depth pass side length in px (default `4096`).
    pub zlog_min_px: i32,
    /// `DM_VK_GMEM_REACH`: MiB scan span for raw global memory pointer reach (default `0` = off).
    pub gmem_reach_mb: i32,
    /// `DM_VK_SHARED_SPILL_MB`: compute shared-memory spill buffer cap in MiB (default `16`).
    pub shared_spill_mb: u32,
    /// Number of valid entries in `disp_obj_keys` (`0..=64`).
    pub disp_obj_nkeys: u32,
    /// Number of valid entries in `sb_peek_keys` (`0..=64`).
    pub sb_peek_nkeys: u32,
    /// Number of valid entries in `sb_peek_words` (`1..=8`, default `1` with `[0] = 0`).
    pub sb_peek_nwords: u32,
    /// Number of valid entries in `ub_peek_keys` (`0..=64`).
    pub ub_peek_nkeys: u32,
    /// Number of valid entries in `ub_peek_words` (`1..=8`, default `1` with `[0] = 0`).
    pub ub_peek_nwords: u32,
    /// Number of valid entries in `tex_peek_keys` (`0..=64`).
    pub tex_peek_nkeys: u32,
    /// Number of valid entries in `draw_skip_keys` (`0..=64`).
    pub draw_skip_nkeys: u32,
    /// `DM_VK_ZLOG`: log large depth passes (default `false`).
    pub zlog: bool,
    /// `DM_VK_SB_UNBOUNDED`: bind storage buffers up to full placed run (default `true`).
    pub sb_unbounded: bool,
    /// `policies.gpu.tail_declared_sizes` of a kit's `runtime.toml`, once the host reads that file; nothing in the app does yet
    /// (default `false`): the frame's tail copies storage buffers by their declared size, as `game.tsv`'s
    /// `tail_declared_sizes on` does through the game's profile.
    pub tail_declared_sizes: bool,
    /// `DM_NVN_TAIL_RELEASE` where nothing sets it (default `false`): `game.tsv`'s `tail_release on`, from the game's profile
    /// (`vka_rt_config.c`), or `policies.gpu.tail_release` of a kit's `runtime.toml` once the host reads that file; nothing in
    /// the app does yet.
    pub tail_release: bool,
    /// `DM_VK_UB_PEEK` `reread=` option: re-read uniform buffers on completion (default `true`).
    pub ub_peek_reread: bool,
    /// `DM_VK_MESH_LOG`: log unique (task, mesh, pixel) shader triples once (default `false`).
    pub mesh_log: bool,
    /// `DM_VK_DISP_OBJ=1`: track dispatch objects across all compute shaders (default `false`).
    pub disp_obj_all: bool,
    /// `DM_VK_TEX_PEEK=all`: log texture bindings for all shaders (default `false`).
    pub tex_peek_all: bool,
    /// `DM_VK_DISP_OBJ` shader keys (`0..disp_obj_nkeys`).
    pub disp_obj_keys: [u64; 64],
    /// `DM_VK_SB_PEEK` shader keys (`0..sb_peek_nkeys`).
    pub sb_peek_keys: [u64; 64],
    /// `DM_VK_SB_PEEK` `words=` offsets (`0..sb_peek_nwords`).
    pub sb_peek_words: [i32; 8],
    /// `DM_VK_UB_PEEK` shader keys (`0..ub_peek_nkeys`).
    pub ub_peek_keys: [u64; 64],
    /// `DM_VK_UB_PEEK` `words=` offsets (`0..ub_peek_nwords`).
    pub ub_peek_words: [i32; 8],
    /// `DM_VK_TEX_PEEK` shader keys (`0..tex_peek_nkeys`).
    pub tex_peek_keys: [u64; 64],
    /// `DM_VK_DRAW_SKIP_KEY` shader keys (`0..draw_skip_nkeys`).
    pub draw_skip_keys: [u64; 64],
}

impl Default for PnDrawConfig {
    fn default() -> Self {
        Self {
            range_watch_addr: 0,
            range_watch_len: 0,
            rs_pair_recheck: false,
            color_feedback_copy: false,
            classic_rp: -1,
            zlog_min_px: 4096,
            gmem_reach_mb: 0,
            shared_spill_mb: 16,
            disp_obj_nkeys: 0,
            sb_peek_nkeys: 0,
            sb_peek_nwords: 1,
            ub_peek_nkeys: 0,
            ub_peek_nwords: 1,
            tex_peek_nkeys: 0,
            draw_skip_nkeys: 0,
            zlog: false,
            sb_unbounded: true,
            tail_declared_sizes: false,
            tail_release: false,
            ub_peek_reread: true,
            mesh_log: false,
            disp_obj_all: false,
            tex_peek_all: false,
            disp_obj_keys: [0; 64],
            sb_peek_keys: [0; 64],
            sb_peek_words: [0; 8],
            ub_peek_keys: [0; 64],
            ub_peek_words: [0; 8],
            tex_peek_keys: [0; 64],
            draw_skip_keys: [0; 64],
        }
    }
}

/// Startup texture/image cache & descriptor-pool configuration (`vka_tex.c`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnTexConfig {
    /// `DM_VK_SPARSE_PLAIN_ALL`: `-1` = profile `DM_GAME_SPARSE_PLAIN_ALL`, `0` = off, `1` = on.
    pub sparse_plain_all: i32,
    /// `DM_VK_ZEROLOG`: log first N zero-init textures over non-zero memory (default `0`).
    pub zerolog_limit: i32,
    /// `DM_VK_TEX_LINGER_FRESH`: `-1` = epoch gate `VkTexLingerFresh`, `0` = off, `1` = on.
    pub tex_linger_fresh: i32,
    /// `DM_VK_SAMP_SLOTS`: sampler descriptor pool size (default `32768`).
    pub samp_slots: u32,
    /// `DM_VK_IMG_DECL_REMAKE`: `-1` = epoch gate `VkImgDeclRemake`, `0` = off, `1` = on.
    pub img_decl_remake: i32,
    /// `DM_VK_IMG_FAMILY`: share allocations across live resolution variants (default `true`).
    pub img_family: bool,
    /// `DM_VK_SPARSE_PLAIN_TRACK`: track SPARSE block-compressed textures in plain pools (default `true`).
    pub sparse_plain_track: bool,
    /// `DM_VK_TEX_LINGER`: keep GPU-written images briefly past texture finalization (default `true`).
    pub tex_linger: bool,
    /// `DM_VK_POOL_FB`: GPU texture-pool read feedback (default `true`).
    pub pool_fb: bool,
    /// `DM_VK_SHARE_MISS`: log images created while another live image shares storage (default `false`).
    pub share_miss: bool,
    /// `DM_VK_SPARSE_RES`: enable sparse residency for large sparse-pool textures (default `true`).
    pub sparse_res: bool,
    /// `DM_VK_TEX_MIP_WRITEBACK`: opt-in idle mip/tiled write-back for CPU-accessible GPU-painted textures (default `false`).
    pub tex_mip_writeback: bool,
}

impl Default for PnTexConfig {
    fn default() -> Self {
        Self {
            sparse_plain_all: -1,
            zerolog_limit: 0,
            tex_linger_fresh: -1,
            samp_slots: 4096 * 8,
            img_decl_remake: -1,
            img_family: true,
            sparse_plain_track: true,
            tex_linger: true,
            pool_fb: true,
            share_miss: false,
            sparse_res: true,
            tex_mip_writeback: false,
        }
    }
}

/// Startup command-execution & NaN-scanner configuration (`vka_exec.c`, `rt-vk-backend diag/host/nanscan.rs`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnExecConfig {
    /// `DM_VK_NANSCAN_SERIAL`: target image serial for `DM_VK_NANSCAN=2` (`0` = any).
    pub nanscan_serial: u64,
    /// `DM_VK_NANSCAN_FS`: fragment shader key to probe sampled inputs (`0` = off).
    pub nanscan_fs: u64,
    /// `DM_VK_NANSCAN` `from=` option: first frame to scan (`-1` = from frame 0).
    pub nanscan_from_frame: i64,
    /// `DM_VK_SKIP_WARN`: device-skip percentage threshold before warning (`5`, `0` = off).
    pub skip_warn_pct: i32,
    /// `DM_VK_TS_LOG`: submissions of timestamp report diagnostics to log (default `0`).
    pub ts_log: i32,
    /// `DM_VK_RC_LOG`: render-condition diagnostic log line limit (default `0`).
    pub rc_log_lines: i32,
    /// `DM_VK_NANSCAN`: NaN scanner mode (`0` = off, `1` = pass scan, `2` = split & probe).
    pub nanscan_level: i32,
    /// `DM_VK_NANSCAN` `big=` option: IEEE-754 f32 bits for finite-overflow threshold (default `0.0`).
    pub nanscan_big_bits: u32,
    /// `DM_VK_NANSCAN` `lines=` option: max lines logged (`0` = default `200`).
    pub nanscan_lines: i32,
    /// `DM_VK_NANSCAN_STEP`: draws per split under `DM_VK_NANSCAN=2` (default `64`).
    pub nanscan_step: u32,
    /// `DM_VK_NANSCAN_DRAWS`: inclusive start draw index in pass (default `0`).
    pub nanscan_draws_from: u32,
    /// `DM_VK_NANSCAN_DRAWS`: inclusive end draw index in pass (default `u32::MAX`).
    pub nanscan_draws_to: u32,
    /// `DM_VK_OCCLUSION` / `!DM_VK_NO_OCCLUSION`: count samples-passed queries on GPU (default `true`).
    pub occlusion: bool,
    /// `DM_VK_MESH_SCAN_ALWAYS`: look-ahead mesh draw scan even before first mesh draw (default `false`).
    pub mesh_scan_always: bool,
}

impl Default for PnExecConfig {
    fn default() -> Self {
        Self {
            nanscan_serial: 0,
            nanscan_fs: 0,
            nanscan_from_frame: -1,
            skip_warn_pct: 5,
            ts_log: 0,
            rc_log_lines: 0,
            nanscan_level: 0,
            nanscan_big_bits: 0.0f32.to_bits(),
            nanscan_lines: 0,
            nanscan_step: 64,
            nanscan_draws_from: 0,
            nanscan_draws_to: u32::MAX,
            occlusion: true,
            mesh_scan_always: false,
        }
    }
}

/// Startup placed-memory & fileback configuration (`vka_mem.c`, `vka_fd_alias.h`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnMemConfig {
    /// `DM_MEM_FILEBACK_RAM_GB`: RAM ceiling in GiB for auto shader fileback (default `9`).
    pub mem_fileback_ram_gb: i64,
    /// `DM_VK_PLACE_PART_MB`: minimum pool size in MiB for partial placement (default `1024`, `0` = whole).
    pub place_part_mb: u32,
    /// `DM_VK_GIVEBACK_ASYNC`: `-1` = profile `DM_GAME_POOL_GIVEBACK_ASYNC`, `0` = sync, `1` = async.
    pub giveback_async: i32,
    /// `DM_MEM_FILEBACK`: `-1` = auto (RAM/kinds/profile), `0` = off, `1` = on.
    pub mem_fileback: i32,
    /// `DM_VK_PLACED`: place guest memory pools on GPU (default `true`).
    pub placed: bool,
    /// `DM_VK_PREFAULT`: prefault newly placed maps before dirty tracking splits them (default `true`).
    pub prefault: bool,
    /// `DM_VK_RELEASE_PART`: track holes inside placed segments on partial release (default `true`).
    pub release_part: bool,
    /// `DM_VK_DEFER_FREE`: defer `vkFreeMemory` on unplace until GPU passes fence (default `false`).
    pub defer_free: bool,
    /// `DM_VK_LC_GLOBAL`: use non-TLS lookup cache on recording thread (default `true`).
    pub lc_global: bool,
    /// `DM_VK_VWIN`: use sparse buffer windows for contiguous virtual-pool buffers (default `true`).
    pub vwin: bool,
    /// `DM_VK_FD_ALIAS`: allow exported-fd CPU alias fallback when placed maps unavailable (default `true`).
    pub fd_alias: bool,
    /// `DM_VK_POOL_BLOCKS`: small pools share blocks where their memory is an AHardwareBuffer's (default `true`).
    pub pool_blocks: bool,
}

impl Default for PnMemConfig {
    fn default() -> Self {
        Self {
            mem_fileback_ram_gb: 9,
            place_part_mb: 1024,
            giveback_async: -1,
            mem_fileback: -1,
            placed: true,
            prefault: true,
            release_part: true,
            defer_free: false,
            lc_global: true,
            vwin: true,
            fd_alias: true,
            pool_blocks: true,
        }
    }
}

/// Startup shader-library & SPIR-V rewrite configuration (`vka_shader.c`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnShaderConfig {
    /// `DM_VK_ONE_LANE`: up to 16 explicit hex shader keys forced to one-lane subgroups.
    pub one_lane_keys: [u64; 16],
    /// `DM_VK_SUBGROUP_PIN`: `-1` = auto (`driver != QCOM`), `0` = off, `1` = all, else stage mask.
    pub subgroup_pin: i32,
    /// `DM_VK_SUBGROUP_GS`: `-1` = auto (`driver != Turnip`), `0` = off, `1` = on.
    pub subgroup_gs: i32,
    /// `DM_VK_SHUFFLE_LDS`: `-1` = auto (`driver == Turnip`), `0` = off, `1` = on.
    pub shuffle_lds: i32,
    /// `DM_VK_I64_ADDR_LOWER`: `-1` = auto (`!has_int64`), `0` = keep, `1` = lower to 32-bit.
    pub i64_addr_lower: i32,
    /// `DM_VK_TEX_DYN`: `-1` = prove c2 source, `0` = refuse all, `1` = allow all.
    pub tex_dyn: i32,
    /// `DM_VK_ONE_LANE`: `0` = profile/driver default, `1` = force profile keys on, `-1` = off.
    pub one_lane_mode: i32,
    /// Number of valid entries in `one_lane_keys` (`0..=16`).
    pub one_lane_nkeys: u32,
    /// `DM_VK_GS_FILL`: `-1` = auto (`driver == QCOM`), `0` = off, `1` = on.
    pub gs_fill: i32,
    /// `DM_VK_QUAD_SHFL`: `-1` = auto (`driver == Turnip`), `0` = off, `1` = on.
    pub quad_shfl: i32,
    /// `DM_VK_HALF_BCAST`: `-1` = HAL default (`half_bcast`), `0` = off, `1` = TS/MS, `2` = all stages.
    pub half_bcast: i32,
    /// `DM_VK_GUARDED_LOG2`: `-1` = HAL default (`guarded_log2`: Arm's driver), `0` = off, `1` = on.
    pub guarded_log2: i32,
    /// `DM_VK_VS_LAYER`: how a vertex shader selects the layer it draws into: `-1` = what the device has, `0` = as the
    /// library has it, `1` = with Vulkan 1.2's capabilities, `2` = through a geometry shader, `3` = not at all: all goes into
    /// the first one.
    pub vs_layer: i32,
    /// `DM_VK_MSAA_DOWN`: 2x textures made and read as 1x: `0` = off, `1` = where the device has no 2x targets, `2` =
    /// everywhere.
    pub msaa_down: i32,
    /// `DM_VK_PRECISE_POS`: `-1` = HAL default (`precise_pos`: Arm's driver), `0` = off, `1` = on.
    pub precise_pos: i32,
    /// `DM_VK_QUAD_DERIV`: `-1` = epoch gate `VkQuadDeriv` (resolved here by `apply_epoch_gates`), `0` = off, `1` = on:
    /// where the fragment stage runs as one lane, a pixel shader's quad shuffles and lane reads go through
    /// fine derivatives.
    pub quad_deriv: bool,
    /// `DM_VK_IMG_DECL`: `-1` = auto (`driver != QCOM`), `0` = off, `1` = on.
    pub img_decl: i32,
    /// `DM_VK_ONE_LANE_BASE`: use base module for one-lane compute shaders (default `true`).
    pub one_lane_base: bool,
    /// `DM_VK_SHLIB_CHECK`: compile-check every shader in library at load (default `false`).
    pub shlib_check: bool,
    /// `DM_VK_TABLE_POOL`: rewrite uniform-table texture arrays to pool set (default `true`).
    pub table_pool: bool,
    /// `DM_VK_CS_IMG_UBO`: rewrite compute UBO_PTR storage image arrays to scalar `IMG_UBO` (default `true`).
    pub cs_img_ubo: bool,
    /// `DM_VK_GMEM_BYPASS`: bypass non-`c[0]` uniform-buffer bounds checks in global-memory helpers (default `true`).
    pub gmem_bypass: bool,
    /// `DM_VK_FOUT_COMPS`: track fragment output component masks (default `true`).
    pub fout_comps: bool,
    /// `DM_VK_GS_CLAIM`: wrap geometry shader memory writes in per-primitive claim (default `true`).
    pub gs_claim: bool,
    /// `DM_VK_DEMOTE_KILL`: a pixel discarded before its shader samples goes on as a helper, as on the console, where the
    /// device can (`crates/rt-pso` demote_kill; default `true`).
    pub demote_kill: bool,
    /// `DM_VK_MEMU_SINK`: sink lookup-helper calls inside compute-form task/mesh blocks to their first use (`crates/rt-pso` memu_sink; default `true`).
    pub memu_sink: bool,
    /// `DM_VK_POOL_RELAY`: on a device without vertex-pipeline stores, a vertex module's texture pool reads are passed
    /// to the pixel stage, which reports them (`crates/rt-pso` relay): `0` = off (default), `1` = on.
    pub pool_relay: i32,
    /// `DM_VK_ALPHA_FREEZE`: a pipeline with the alpha test on takes its pixel module with the test's function folded
    /// in instead of a specialization constant (`crates/rt-pso` relay cache; default `true`).
    pub alpha_freeze: bool,
    /// `DM_VK_SPEC_FOLD`: every stage given a VkSpecializationInfo takes its module with those values folded in (the
    /// vertex stages' GL depth constant too; `crates/rt-pso` relay cache; default `false`).
    pub spec_fold: bool,
    /// `DM_VK_POS_INVARIANT`: every module's position output is decorated `Invariant`, so pipelines sharing a vertex
    /// shader give the same depth (`crates/rt-pso` pos_invariant, in every module the module hook makes; default `false`).
    pub pos_invariant: bool,
    /// The relay cache's bits from the switches above (`pn_pso_relay_init`): value 1 `alpha_freeze`, 2 `spec_fold`,
    /// 4 `pos_invariant`.
    pub fold: i32,
    /// `DM_VK_FS_NAN_ZERO`: up to 32 explicit hex fragment shader keys whose color outputs sanitize NaN/Inf to `0.0`.
    pub fs_nan_zero_keys: [u64; 32],
    /// `DM_VK_FS_NAN_ZERO`: `0` = off (default), `1` = all fragment shaders (`1`/`*`), `2` = explicit `fs_nan_zero_keys`.
    pub fs_nan_zero_mode: i32,
    /// Number of valid entries in `fs_nan_zero_keys` (`0..=32`).
    pub fs_nan_zero_nkeys: u32,
}

impl Default for PnShaderConfig {
    fn default() -> Self {
        Self {
            one_lane_keys: [0; 16],
            subgroup_pin: -1,
            subgroup_gs: -1,
            shuffle_lds: -1,
            i64_addr_lower: -1,
            tex_dyn: -1,
            one_lane_mode: 0,
            one_lane_nkeys: 0,
            gs_fill: -1,
            quad_shfl: -1,
            half_bcast: -1,
            guarded_log2: -1,
            vs_layer: -1,
            msaa_down: 0,
            precise_pos: -1,
            quad_deriv: true,
            img_decl: -1,
            one_lane_base: true,
            shlib_check: false,
            table_pool: true,
            cs_img_ubo: true,
            gmem_bypass: true,
            fout_comps: true,
            gs_claim: true,
            pool_relay: 0,
            demote_kill: true,
            memu_sink: true,
            alpha_freeze: true,
            spec_fold: false,
            pos_invariant: false,
            fold: 1,
            fs_nan_zero_keys: [0; 32],
            fs_nan_zero_mode: 0,
            fs_nan_zero_nkeys: 0,
        }
    }
}

/// Checks whether a `auto_defaults.rs` switch key was explicitly set in startup env (`auto_env_set_mask`).
///
/// # Safety
///
/// `cfg` must be null or a valid aligned pointer to `PnEngineConfig`; `key` must be null or a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rt_config_auto_key_is_set(
    cfg: *const PnEngineConfig,
    key: *const c_char,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if cfg.is_null() || key.is_null() {
            return false;
        }
        let Ok(key_str) = unsafe { CStr::from_ptr(key) }.to_str() else {
            return false;
        };
        let Some(bit) = auto_env_key_bit(key_str) else {
            return false;
        };
        unsafe { ((*cfg).dev.auto_env_set_mask & bit) != 0 }
    }))
    .unwrap_or(false)
}

/// Startup configuration for profile `SED1` SPIR-V shader edit tables (`rt-pso::shader_edits`).
///
/// Read once from `env_store` and cached in a `OnceLock` so shader decode never hits `getenv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileEditsConfig {
    /// `DM_VK_PROFILE_EDITS` (default `true`).
    pub enabled: bool,
    /// `DM_VK_PROFILE_EDITS_OPTIONAL` (default `true`).
    pub optional_enabled: bool,
    /// `DM_VK_PROFILE_EDITS_PATH` (explicit path to `shader_edits.bin`).
    pub path: Option<String>,
    /// `DM_VK_PROFILE_EDITS_OPT_PATH` (explicit path to `shader_edits_optional.bin`).
    pub optional_path: Option<String>,
    /// `DM_PROFILE_PATH` (used for sibling discovery when explicit edit paths are unset).
    pub profile_path: Option<String>,
}

impl Default for ProfileEditsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            optional_enabled: true,
            path: None,
            optional_path: None,
            profile_path: None,
        }
    }
}

impl ProfileEditsConfig {
    pub fn from_env_with<F>(get: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let non_empty = |k: &str| get(k).filter(|s| !s.is_empty());
        let bool_or_true = |k: &str| {
            non_empty(k)
                .and_then(|v| crate::parse::parse_c_bool(&v))
                .unwrap_or(true)
        };
        Self {
            enabled: bool_or_true("DM_VK_PROFILE_EDITS"),
            optional_enabled: bool_or_true("DM_VK_PROFILE_EDITS_OPTIONAL"),
            path: non_empty("DM_VK_PROFILE_EDITS_PATH"),
            optional_path: non_empty("DM_VK_PROFILE_EDITS_OPT_PATH"),
            profile_path: non_empty("DM_PROFILE_PATH"),
        }
    }
}

/// Returns the startup profile shader edits configuration, read once from `env_store`.
pub fn profile_edits_config() -> &'static ProfileEditsConfig {
    static CFG: std::sync::OnceLock<ProfileEditsConfig> = std::sync::OnceLock::new();
    CFG.get_or_init(|| ProfileEditsConfig::from_env_with(crate::env_store::get_var))
}
