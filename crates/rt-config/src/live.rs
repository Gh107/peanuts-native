// Peanuts Native — Atomic Live Controls (Quick-Menu & ctl.txt)
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::ffi::CStr;
use std::os::raw::c_char;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};

use crate::parse::{
    parse_c_bool, parse_c_f32, parse_c_i32, parse_c_u32, parse_dispatch_skip, parse_hex_list,
    parse_opt_f32, parse_u32_clamped_zero,
};
use crate::policy::PnOpModePolicy;
use crate::vulkan::{
    PN_DBG_BIND_LOG, PN_DBG_BISECT, PN_DBG_DISPATCH_LOG, PN_DBG_DISPATCH_SKIP,
    PN_DBG_DISPATCH_SKIP_KEY, PN_DBG_DONE_LAST, PN_DBG_DRAW_SKIP_KEY, PN_DBG_EAGER_TEX,
    PN_DBG_GPL_PROBE, PN_DBG_GPU_FLOOR_LOG, PN_DBG_GPUPROF, PN_DBG_GPUPROF_LIST, PN_DBG_LSFG_DUMP,
    PN_DBG_MEMLOG_IMG, PN_DBG_NANSCAN_DUMP, PN_DBG_PARTLOG, PN_DBG_POOL_SLOT_BIND,
    PN_DBG_PRESENT_TRACE, PN_DBG_PROF, PN_DBG_RT_LOG, PN_DBG_SAMP_LOG, PN_DBG_SB_WATCH,
    PN_DBG_SHADER_STATS, PN_DBG_SKIP_FS, PN_DBG_SYNCLOG, PN_DBG_TBUF_LOG, PN_DBG_TEX_STATS,
    PN_DBG_TEX_STATS_TABLE, PN_DBG_TL_POLL, PN_DBG_XP_TS,
};

/// Lock-free atomic state shared between the Android quick-menu JNI bridge, `rt-vk-backend diag/host/live.rs`, and render/host threads.
///
/// 8-byte atomics precede 4-byte atomics, which precede 1-byte atomics, keeping the C ABI layout hole-free.
#[repr(C)]
#[derive(Debug)]
pub struct PnLiveControls {
    // ---- 64-bit atomic controls (22 fields) ----
    /// Bitmask of currently active live `PN_DBG_*` diagnostic flags.
    pub debug_flags: AtomicU64,
    /// `DM_VK_LOG_FROM`: first frame at which log diagnostics emit (default `0`).
    pub log_from_frame: AtomicU64,
    /// `DM_VK_BISECT`: shader key bitmask.
    pub bisect_mask: AtomicU64,
    /// `DM_VK_BISECT`: shader key masked target value.
    pub bisect_val: AtomicU64,
    /// `DM_VK_DISPATCH_SKIP`: inclusive start dispatch index.
    pub dispatch_skip_from: AtomicU64,
    /// `DM_VK_DISPATCH_SKIP`: inclusive end dispatch index (default `u64::MAX`).
    pub dispatch_skip_to: AtomicU64,
    /// `DM_VK_SKIP_FS`: up to 8 fragment shader keys to skip.
    pub skip_fs_keys: [AtomicU64; 8],
    /// `DM_VK_TEX_STATS`: up to 8 fragment shader keys to inspect sampled textures.
    pub tex_stats_keys: [AtomicU64; 8],

    // ---- 32-bit atomic controls (159 fields: generation, 22 quick-menu, the Vulkan live controls) ----
    /// Monotonic generation bumped when any control updates, replacing `vka_env_gen`.
    pub generation: AtomicU32,

    /// `DM_LSFG_MULT`: fixed frame multiplier (2..4).
    pub lsfg_mult: AtomicU32,
    /// `DM_LSFG_TARGET`: dynamic target FPS (0 = use `lsfg_mult`).
    pub lsfg_target: AtomicU32,
    /// `DM_LSFG_FLOW`: motion estimation resolution percent (25..100; 0, the default: auto, the GPU HAL's
    /// recommended value, lowered when the device is warm), the same as `pn_rt_config_lsfg_env`.
    pub lsfg_flow_pct: AtomicU32,
    /// `DM_LSFG_MIN_FPS`: minimum base FPS before frame generation pauses (default 30, 0 = none).
    pub lsfg_min_fps: AtomicU32,
    /// `DM_VK_FSR_SHARP`: IEEE-754 f32 bits for RCAS sharpness in stops (default 0.25).
    pub fsr_sharp_stops_bits: AtomicU32,
    /// `DM_VK_FSR3_SHARP`: IEEE-754 f32 bits for FSR 3.1 sharpness (default 0.5).
    pub fsr3_sharp_bits: AtomicU32,
    /// `DM_VK_NDSR`: NDSR variant (default 4).
    pub ndsr_mode: AtomicU32,
    /// `DM_VK_NDSR_SHARP`: IEEE-754 f32 bits for NDSR RCAS stops (default 0.25).
    pub ndsr_sharp_stops_bits: AtomicU32,
    /// `DM_VK_NDSR_INPUT`: 0 = AutoByFormat, 1 = Linear, 2 = Sqrt.
    pub ndsr_input_mode: AtomicU32,
    /// `DM_VK_GSR2_CLARITY`: GSR2 motion clarity step (0..4, default 2).
    pub gsr2_clarity: AtomicU32,
    /// `DM_VK_DLSS_SHARP`: DLSS RCAS sharpness 0..100 (default 15).
    pub dlss_sharp: AtomicU32,
    /// `DM_VK_CRT`: CRT filter mode (0 = off, 1..5).
    pub crt_mode: AtomicU32,
    /// `DM_VK_CRT_LINES`: IEEE-754 f32 bits for scanline count (0.0 = mode default).
    pub crt_lines_bits: AtomicU32,
    /// `DM_VK_PICTURE_SIZE`: picture scale percentage 50..100 (default 100).
    pub picture_size_pct: AtomicU32,
    /// `DM_VK_PICTURE_ASPECT`: packed `(width << 16) | height`, 0 = native/auto.
    pub picture_aspect_packed: AtomicU32,
    /// `DM_DRS`: packed `(min_pct << 16) | max_pct`, 0 = game default.
    pub drs_range_packed: AtomicU32,
    /// `DM_OPMODE`: `PnOpModePolicy` discriminant (`0=Auto`, `1=Handheld`, `2=Docked`).
    pub opmode: AtomicU32,
    /// `DM_RUMBLE_GAIN`: IEEE-754 f32 bits for rumble multiplier 0.0..3.0 (default 1.0).
    pub rumble_gain_bits: AtomicU32,
    /// `DM_PAD_DEADZONE`: IEEE-754 f32 bits for stick radial deadzone (default 0.1).
    pub pad_deadzone_bits: AtomicU32,
    /// `DM_PAD_ANTI_DEADZONE` (left stick): IEEE-754 f32 bits (default 0.0).
    pub pad_anti_deadzone_l_bits: AtomicU32,
    /// `DM_PAD_ANTI_DEADZONE` (right stick): IEEE-754 f32 bits (default 0.0).
    pub pad_anti_deadzone_r_bits: AtomicU32,
    /// `DM_MOTION_SENS`: IEEE-754 f32 bits for phone gyro sensitivity scale (default 1.0).
    pub motion_sens_bits: AtomicU32,

    /// `DM_VK_FRAME_RATE_HOLD`: ms hold window for window frame rate (default `5000`).
    pub present_frame_rate_hold_ms: AtomicU32,
    /// `DM_VK_PRESENT_GATE_WAIT`: IEEE-754 f32 bits for ms gate wait (`< 0.0` sentinel = `Turnip ? 30.0 : 0.0`).
    pub present_gate_wait_ms_bits: AtomicU32,
    /// `DM_VK_PRESENT_PREWAIT`: `-1` = auto (`prewait || g_fg_on`), `0` = off, `1` = on.
    pub present_prewait: AtomicI32,
    /// `DM_VK_PRESENT_QUEUE`: with frame generation, present on a queue of its own (`< 0` = the driver's default, on with Turnip). The queue is made with the device: `0` at the start leaves none to switch on.
    pub present_queue: AtomicI32,
    /// `DM_VK_SWAP_RB`: the present swaps red and blue, `-1` = as the profile says (default `-1`).
    pub swap_rb: AtomicI32,
    /// `DM_VK_HANG_S`: IEEE-754 f32 bits for GPU hang timeout in seconds (default `6.0`).
    pub hang_s_bits: AtomicU32,
    /// `DM_VK_UPLOAD_INFLIGHT_MB`: IEEE-754 f32 bits for upload batch inflight cap in MiB (default `256.0`).
    pub upload_inflight_mb_bits: AtomicU32,
    /// `DM_VK_GPU_FLOOR`: target GPU clock floor % (`0..=100`, default `100`).
    pub gpu_floor_pct: AtomicI32,
    /// `DM_VK_GPU_FLOOR_AUTO`: `-1` = the default (`!perf_hint && kg_host ? 1 : 0`), `0` = fixed, `1` = auto, `2` = tail.
    pub gpu_floor_auto: AtomicI32,
    /// `DM_VK_GPU_FLOOR_VIA`: `0` = auto, `1` = kgsl, `2` = adpf, `3` = off.
    pub gpu_floor_via: AtomicU32,
    /// `DM_VK_GPU_FLOOR_PERIOD`: IEEE-754 f32 bits for target period in ms (`0.0` = game shortest).
    pub gpu_floor_period_ms_bits: AtomicU32,
    /// `DM_VK_GPU_FLOOR_HI`: IEEE-754 f32 bits for auto raise hysteresis ms (`< 0.0` sentinel = `host_bin ? 1.0 : 2.0`).
    pub gpu_floor_hi_ms_bits: AtomicU32,
    /// `DM_VK_GPU_FLOOR_LO`: IEEE-754 f32 bits for auto lower hysteresis ms (default `5.0`).
    pub gpu_floor_lo_ms_bits: AtomicU32,
    /// `DM_VK_GPU_FLOOR_OVER`: IEEE-754 f32 bits for host-DCVS raise threshold ms (default `0.5`).
    pub gpu_floor_over_ms_bits: AtomicU32,
    /// `DM_VK_GPU_FLOOR_LOG`: `0` = off, `1` = transitions, `2` = all updates.
    pub gpu_floor_log: AtomicU32,
    /// `PN_GPU_FLOOR_BEAT`: `-1` = policy default (`vka_rt_config_gpu_floor_beat_default()`), `0` = off, `1` = on.
    pub gpu_floor_beat: AtomicI32,
    /// `PN_GPU_FLOOR_BEAT_MS`: beat interval in ms (default `8`).
    pub gpu_floor_beat_ms: AtomicU32,
    /// `DM_VK_PCACHE_SAVE_S`: pipeline cache save interval in seconds (default `20`).
    pub pcache_save_s: AtomicU32,
    /// `DM_VK_PCACHE_SAVE_BIG_S`: large pipeline cache save interval in seconds (default `150`).
    pub pcache_save_big_s: AtomicU32,
    /// `DM_VK_PREWARM_KEEP`: max prewarm keys kept on disk (default `16384`).
    pub prewarm_keep: AtomicU32,
    /// `DM_VK_GPL_GIVEUP`: refused pre-rasterization libs before disabling GPL (default `3`, `0` = never).
    pub gpl_giveup: AtomicI32,
    /// `DM_VK_PSO_SLOTS`: `-1` = auto (`Turnip ? 1 : 4`), else max parallel background compiles.
    pub pso_slots: AtomicI32,
    /// `DM_VK_PUSH_DESC`: `-1` = auto (`!(push_desc_qcom_old_off && qcom_old)`), `0` = off, `1` = on.
    pub push_desc: AtomicI32,
    /// `DM_VK_DRAW`: `-1` = auto (`has_pool`), `0` = off, `1` = on.
    pub draw_mode: AtomicI32,
    /// `DM_VK_PACE_LOG`: pace log interval in ms (default `5000`, `0` = off).
    pub pace_log_ms: AtomicI32,
    /// `DM_VK_PACE_PROF`: draw phase timing sampling period (default `16`, `0` = off).
    pub pace_prof: AtomicI32,
    /// `DM_VK_DYN_FILTER`: `-1` = auto (`!qcom_old`), `0` = off, `1` = filter, `2` = invalidate per pass.
    pub dyn_filter: AtomicI32,
    /// `DM_VK_LRZ_TOUCH`: Adreno LRZ depth touch mode (`0` = off, `1`, `2`).
    pub lrz_touch: AtomicU32,
    /// `DM_VK_TBUF`: buffer texture mode (`0` = off, `1` = all, `2` = read-only).
    pub tbuf_mode: AtomicI32,
    /// `DM_VK_TBUF_COPY`: `-1` = profile `!DM_GAME_TBUF_COPY_OFF`, `0` = in-place, `1` = copy.
    pub tbuf_copy: AtomicI32,
    /// `DM_VK_TBUF_HOT`: IEEE-754 f32 bits for adaptive hot texel buffer bypass (`0` = off default, `1` = 8 MiB cap, `N` = N KiB up to 64 MiB).
    pub tbuf_hot_kb_bits: AtomicU32,
    /// `DM_VK_TBUF_LOG`: max texel buffer diagnostic log lines (default `0`).
    pub tbuf_log_lines: AtomicI32,
    /// `DM_VK_PUSH_DELTA`: `-1` = auto (`Turnip || Qcom`), `0` = full push, `1` = delta.
    pub push_delta: AtomicI32,
    /// `DM_VK_RGBA8UI_PLAIN`: `R8G8B8A8_UINT` images without UBWC, `-1` = auto (Turnip on an Adreno 735 or 750), `0` = compressed, `1` = on any GPU.
    pub rgba8ui_plain: AtomicI32,
    /// `DM_VK_MESH_PREPASS_SKIP`: `-1` = auto (`!memu && Qcom`), `0` = off, `1` = on.
    pub mesh_prepass_skip: AtomicI32,
    /// `DM_VK_DS_CLEAR_PASS`: a whole depth / stencil clear outside a pass, `-1` = auto (`1` on Turnip, `2` on Qualcomm's driver from 512.800 on, else `0`), `0` = image clear, `1` = in a pass of its own, `2` = by that pass's load op.
    pub ds_clear_pass: AtomicI32,
    /// `DM_VK_SCRATCH_DEPTH`: a depth buffer nothing uses for passes into one R11G11B10F, RGBA32F or R8G8 image without one, `-1` = HAL default (`scratch_depth`: Arm's driver), `0` = off, `1` = on.
    pub scratch_depth: AtomicI32,
    /// `DM_VK_OQ_SYSMEM`: occlusion query sysmem feedback mode (`0`, `1`, `2`).
    pub oq_sysmem: AtomicU32,
    /// `DM_VK_IMG_FLOAT`: compute integer storage image floatization (`0`, `1`, `2`; default `2`).
    pub img_float: AtomicU32,
    /// `DM_VK_XP_TS`: bottom-of-pipe timestamp experiment bitmask (default `0`).
    pub xp_ts_mask: AtomicU32,
    /// `DM_VK_LOG_LINES`: `-1` = per-diagnostic default, else explicit line cap.
    pub log_lines_limit: AtomicI32,
    /// `DM_VK_RT_LOG`: target width (`0` = off).
    pub rt_log_w: AtomicU32,
    /// `DM_VK_RT_LOG`: target height (`0` = off).
    pub rt_log_h: AtomicU32,
    /// `DM_VK_RT_LOG_LINES`: max `rt log` lines (default `400`).
    pub rt_log_lines: AtomicI32,
    /// `DM_VK_RANGE_WATCH_FRAMES`: frames followed by `range watch` (default `3`).
    pub range_watch_frames: AtomicU32,
    /// `DM_VK_BISECT`: shader stage (`-1` = off, `0..5`).
    pub bisect_stage: AtomicI32,
    /// `DM_VK_SKIP_FS`: number of valid entries in `skip_fs_keys` (`0..=8`).
    pub skip_fs_count: AtomicU32,
    /// `DM_VK_TEX_FOLLOW`: texture-follow mode (`0`, `1`, `2`; default `1`).
    pub tex_follow_mode: AtomicU32,
    /// `DM_VK_SPARSE_RES` `res_mb`: IEEE-754 f32 bits (default `32.0`).
    pub sparse_res_mb_bits: AtomicU32,
    /// `DM_VK_SPARSE_RES` `dense_mb`: IEEE-754 f32 bits (default `128.0`).
    pub sparse_dense_mb_bits: AtomicU32,
    /// `DM_VK_ZSHARE_MAX_MB`: IEEE-754 f32 bits (`< 0.0` sentinel = `Turnip ? 0 : 32`).
    pub zshare_max_mb_bits: AtomicU32,
    /// `DM_VK_BIGIMG_MB`: IEEE-754 f32 bits for large image threshold in MiB (default `64.0`).
    pub bigimg_mb_bits: AtomicU32,
    /// `DM_VK_TEX_SOFT`: `-1` = profile `DM_GAME_TEX_SOFT`, `0` = off, `1` = on.
    pub tex_soft: AtomicI32,
    /// `DM_VK_TEX_SOFT_LEVELS`: finest mip levels dropped (`1..=3`, default `1`).
    pub tex_soft_levels: AtomicU32,
    /// `DM_VK_IMG_RESERVE_MB`: fixed RAM reserve in MiB (`0` = adaptive).
    pub img_reserve_mb: AtomicU32,
    /// `DM_VK_IMG_PSI` `hold`: IEEE-754 f32 bits (default `10.0`).
    pub img_psi_hold_bits: AtomicU32,
    /// `DM_VK_IMG_PSI` `ease`: IEEE-754 f32 bits (default `3.0`).
    pub img_psi_ease_bits: AtomicU32,
    /// `DM_VK_IMG_PSI` `shrink`: IEEE-754 f32 bits (default `25.0`).
    pub img_psi_shrink_bits: AtomicU32,
    /// `DM_VK_IMG_GPU_ONCE`: `-1` = epoch gate `VkImgGpuOnce`, `0` = off, `1` = on.
    pub img_gpu_once: AtomicI32,
    /// `DM_VK_MEMLOG` `img=<s>`: IEEE-754 f32 bits for periodic image pressure log interval (default `0.0`).
    pub memlog_img_s_bits: AtomicU32,
    /// `DM_VK_IMG_LIMIT_MB`: pinned texture cache limit in MiB (`0` = dynamic).
    pub img_limit_mb: AtomicU32,
    /// `DM_VK_PRUNE_MS`: per-frame eviction time budget in ms (`0` = unbudgeted).
    pub prune_ms: AtomicU32,
    /// `DM_VK_UPLOAD_MT`: helper upload threads (`<= 6`, default `3`, `0` = inline).
    pub upload_mt: AtomicI32,
    /// `DM_VK_UPLOAD_MT_MIN`: minimum upload size in bytes for multi-threaded deswizzle (default `262144`).
    pub upload_mt_min: AtomicU32,
    /// `DM_VK_ASTC_KEEP_MB`: MiB of ASTC blocks kept by the BCn blocks they were made from (`-1` = by the device's memory, `0` = none).
    pub astc_keep_mb: AtomicI32,
    /// `DM_VK_NANSCAN_DUMP`: NVN format parsed from `<hex>x<w>`.
    pub nanscan_dump_fmt: AtomicU32,
    /// `DM_VK_NANSCAN_DUMP`: image width parsed from `<hex>x<w>`.
    pub nanscan_dump_w: AtomicU32,
    /// `DM_VK_IMG_DEAD`: `-1` = epoch gate `VkImgDead`, `0` = off, `1` = on.
    pub img_dead: AtomicI32,
    /// `DM_VK_RAW32`: `-1` = profile `DM_GAME_IMAGE_RAW32`, `0` = off, `1` = on.
    pub raw32: AtomicI32,
    /// `DM_VK_DLSS`: integer upscaler mode (`0` = off, `1..=3` = mode, default `3`).
    pub dlss_mode: AtomicI32,
    /// `DM_VK_REPLAY_NICE`: replay thread POSIX nice value (`-20..=19`, default `-8`).
    pub replay_nice: AtomicI32,
    /// `DM_VK_CHUNK`: draws per submission chunk in `vka_exec.c` (default `150`, `0` = off).
    pub chunk_draws: AtomicI32,
    /// `DM_VK_CHUNK_PASS`: draws per in-pass chunk split in `vka_exec.c` (`-1` = HAL default, `0` = off).
    pub chunk_pass_draws: AtomicI32,
    /// `DM_VK_CHUNK_FIRST`: draws in a submission's first part, doubling each part up to
    /// `DM_VK_CHUNK` (rt-rendergraph `part_draws`; `-1` = HAL default, `0` = off).
    pub chunk_first_draws: AtomicI32,
    /// `DM_VK_SYNCLOG`: remaining sync diagnostic wait events to log (default `0`).
    pub synclog: AtomicI32,
    /// `DM_VK_MESH_EMU_MB`: compute mesh-emulation arena cap in MiB (default `256`).
    pub mesh_emu_mb: AtomicU32,
    /// `DM_VK_ENC_BATCH`: command encoder flush batch size in bytes (default `4096`).
    pub enc_batch: AtomicU32,
    /// `DM_VK_ENC_SPIN`: command encoder WFE spin duration in us (default `200`).
    pub enc_spin_us: AtomicU32,
    /// `DM_VK_ENC_TAIL`: encoder consumer tail update interval in bytes (default `16384`).
    pub enc_tail_every: AtomicU32,
    /// `DM_VK_ENC_THREADS`: command encoder threads (`1`, `2`; `0` = HAL default).
    pub enc_threads: AtomicU32,
    /// `DM_VK_GPUPROF`: profile every Nth frame (`0` = off).
    pub gpuprof_every: AtomicI32,
    /// `DM_VK_GPUPROF_SPLIT`: per-draw pass split stride in profiled frame (`0` = off).
    pub gpuprof_split: AtomicI32,
    /// `DM_VK_PLACE_JOIN_MB`: `-1` = measured cap, `0` = joins off, `1..=2048` = MiB cap.
    pub place_join_mb: AtomicI32,
    /// `DM_VK_COALESCE_PCT`: vm.max_map_count % threshold for segment coalescing (default `40`).
    pub coalesce_pct: AtomicI32,
    /// `DM_VK_MAPS`: memory map monitor (`0` = off, `1` = monitor+compact, `2` = monitor only).
    pub maps_mode: AtomicI32,
    /// `DM_VK_MAPS_HIST`: vm.max_map_count % threshold to log outside-guest map histogram (default `40`).
    pub maps_hist_pct: AtomicI32,
    /// `DM_VK_MAPS_BUDGET`: vm.max_map_count % budget triggering compaction (default `75`).
    pub maps_budget_pct: AtomicI32,
    /// `DM_VK_TEX_STATS`: number of valid fragment keys in `tex_stats_keys` (`0..=8`).
    pub tex_stats_count: AtomicU32,
    /// `DM_VK_TEX_STATS_LINES`: max tex-stats lines logged per value (default `200`).
    pub tex_stats_lines: AtomicI32,
    /// `DM_VK_TEX_STATS_DRAWS`: max matching draws scanned per frame (default `1`).
    pub tex_stats_draws: AtomicU32,
    /// `DM_LSFG_DUMP`: frames to dump from LSFG chain (`0` = off).
    pub lsfg_dump: AtomicI32,
    /// `DM_VK_ADPF_SPAN`: `-1` = auto (`vka_floor_adpf() ? 100 : 0`), `0..=100` = explicit %.
    pub adpf_span_pct: AtomicI32,
    /// `DM_VK_AFF_REPLAY`: CPU affinity bitmask for replay worker (`0` = unchanged).
    pub aff_replay: AtomicU32,
    /// `DM_VK_AFF_ALL`: CPU affinity bitmask for all threads (`0` = unchanged).
    pub aff_all: AtomicU32,
    /// `DM_VK_FSR3_WAVE`: `-1` = auto (`Turnip`), `0` = off, `1` = on.
    pub fsr3_wave: AtomicI32,
    /// `DM_VK_FSR3_OUT`: explicit FSR3 output width (`0` = automatic).
    pub fsr3_out_w: AtomicU32,
    /// `DM_VK_FSR3_OUT`: explicit FSR3 output height (`0` = automatic).
    pub fsr3_out_h: AtomicU32,
    /// `DM_VK_UPSCALE_DEBUG` `jx=` sign multiplier (default `1`).
    pub upscale_debug_jx: AtomicI32,
    /// `DM_VK_UPSCALE_DEBUG` `jy=` sign multiplier (default `1`).
    pub upscale_debug_jy: AtomicI32,
    /// `DM_VK_UPSCALE_DEBUG` `mx=` sign multiplier (default `1`).
    pub upscale_debug_mx: AtomicI32,
    /// `DM_VK_UPSCALE_DEBUG` `my=` sign multiplier (default `1`).
    pub upscale_debug_my: AtomicI32,
    /// `DM_VK_UPSCALE_DEBUG` `mv=` sign multiplier (default `1`).
    pub upscale_debug_mv: AtomicI32,
    /// `DM_VK_UPSCALE_DEBUG` `unjitter=` scale factor (default `1`).
    pub upscale_debug_unjitter: AtomicI32,
    /// `DM_VK_UPSCALE_DEBUG` `reset=` force history reset flag (default `0`).
    pub upscale_debug_reset: AtomicI32,
    /// `DM_VK_GSR2_TUNE`: `-1` = auto preset by resolution ratio, else `0..=7`.
    pub gsr2_tune: AtomicI32,
    /// `DM_VK_SHADOW_CACHED`: shadow pool memory type for new slabs: `-1` = HAL default,
    /// `0` = coherent only, `1` = prefer host-cached (flush/invalidate where not coherent).
    pub shadow_cached: AtomicI32,
    /// `DM_DIRTY_CHUNK`: dirty-page checks skip ranges and 64-page chunks by their newest
    /// generation: `-1` = HAL default, `0` = read every page, `1` = skip.
    pub dirty_chunk: AtomicI32,
    /// `DM_VK_GW_ROWS`: a done GPU write into a buffer texture's storage re-uploads only the
    /// rows it and the pending writes cover: `-1` = HAL default, `0` = whole texture, `1` = rows.
    pub gw_rows: AtomicI32,
    /// `DM_VK_AHB_ALIAS`: on a driver without placed maps or an exportable fd, guest memory pools are
    /// AHardwareBuffers imported as buffer memory and mapped over the guest range, when the startup probe
    /// passes (restart): `-1` = HAL default, `0` = off, `1` = on.
    pub ahb_alias: AtomicI32,
    /// `DM_VK_GSR2_OVR` `vrej=` IEEE-754 f32 bits (`NaN` = unchanged).
    pub gsr2_ovr_vrej_bits: AtomicU32,
    /// `DM_VK_GSR2_OVR` `vlo=` IEEE-754 f32 bits (`NaN` = unchanged).
    pub gsr2_ovr_vlo_bits: AtomicU32,
    /// `DM_VK_GSR2_OVR` `vk=` IEEE-754 f32 bits (`NaN` = unchanged).
    pub gsr2_ovr_vk_bits: AtomicU32,
    /// `DM_VK_GSR2_OVR` `sfcap=` IEEE-754 f32 bits (`NaN` = unchanged).
    pub gsr2_ovr_sfcap_bits: AtomicU32,
    /// `DM_VK_GSR2_OVR` `mvnear=` IEEE-754 f32 bits (`NaN` = unchanged).
    pub gsr2_ovr_mvnear_bits: AtomicU32,
    /// `DM_VK_GSR2_OVR` `boxmotw=` IEEE-754 f32 bits (`NaN` = unchanged).
    pub gsr2_ovr_boxmotw_bits: AtomicU32,
    /// `DM_VK_GSR2_OVR` `bsmov=` IEEE-754 f32 bits (`NaN` = unchanged).
    pub gsr2_ovr_bsmov_bits: AtomicU32,
    /// `DM_VK_GSR2_OVR` `kfov=` IEEE-754 f32 bits (default `1.0`).
    pub gsr2_ovr_kfov_bits: AtomicU32,
    /// `DM_VK_GSR2_OVR` `minlerp=` IEEE-754 f32 bits (default `0.3`).
    pub gsr2_ovr_minlerp_bits: AtomicU32,
    /// `DM_VK_GSR2_OVR` `hmin=` IEEE-754 f32 bits (default `0.1`).
    pub gsr2_ovr_hmin_bits: AtomicU32,
    /// `DM_VK_PSO_PREFETCH` as a mode: `0` = off, `1` = paced background compiles, other = unpaced (default `1`).
    pub pso_prefetch_mode: AtomicI32,
    /// `DM_VK_UB_STATS`: uniform-buffer shadow stats log interval in ms (`<= 0` = off, default `0`).
    pub ub_stats_ms: AtomicI32,
    /// `DM_VK_UB_INC`: `-1` = epoch gate `VkUbInc`, `0` = off, `1` = on.
    pub ub_inc: AtomicI32,
    /// `DM_VK_REUP_SAME`: `-1` = epoch gate `VkReupSame`, `0` = off, `1` = on.
    pub reup_same: AtomicI32,
    /// `DM_VK_UPLOAD_FINITE`: `-1` = epoch gate `VkUploadFinite`, `0` = off, `1` = on.
    pub upload_finite: AtomicI32,
    /// `DM_VK_REUP_LOG`: texture re-upload log interval in ms (`<= 0` = off, default `0`).
    pub reup_log_ms: AtomicI32,
    /// `DM_VK_TS_GAIN`: percentage scale for GPU segment timestamp deltas (`10..=400`, default `100`).
    pub ts_gain_pct: AtomicU32,
    /// `DM_VK_CUBE_EVERY`: cubemap face update stride (`1` = off, `>= 2` draws each face every Nth visit).
    pub cube_every: AtomicU32,
    /// `DM_VK_PSO_MISS_BUDGET_MS`: frame time in ms a frame may spend making pipelines that background threads
    /// were to make, instead of skipping their draws (unset or negative = the HAL's per-backend default, `0` = off).
    pub pso_miss_budget_ms: AtomicI32,
    /// `DM_VK_READBACK_LOG`: non-zero = log the images a companion texture readback looked at, at most every 5 s (default `0`).
    pub readback_log: AtomicI32,
    /// `DM_NVN_OVERLAP_STATS`: frames between two reports of what an early `nvnSyncWait` could save (`<= 0` = off, default `0`).
    pub nvn_overlap_stats: AtomicI32,
    /// `DM_NVN_TAIL_RELEASE`: `nvnSyncWait` returns at the frame's tail (`-1` = not set, as the game's profile says
    /// (`PnDrawConfig::tail_release`), `0` = off, `1` = on, `2` = on and checked, `3` = on with poison, default `-1`).
    pub nvn_tail_release: AtomicI32,
    /// `DM_NVN_RECORD_TWIN`: the replay reads copies of a submission's command records (`0` = off, `1` = on, `2` = on and compared with
    /// the records before the commit, `3` = as `2`, and measures the ways to read them, `-1` = on where the CPU does not cache the
    /// GPU's memory, default `-1`).
    pub nvn_record_twin: AtomicI32,
    /// `DM_VK_TF_PASS`: transform feedback captures share a pass (`0` = off, `1` = on, `2` = on and checked, default `1`).
    pub tf_pass: AtomicI32,

    // ---- Boolean atomic controls (107 fields: 14 quick-menu, the Vulkan live controls) ----
    /// `DM_LSFG`: enable frame generation.
    pub lsfg_enabled: AtomicBool,
    /// `DM_VK_FSR`: FSR 1 EASU/RCAS toggle.
    pub fsr_enabled: AtomicBool,
    /// `DM_VK_DLSS`: DLSS stand-in toggle.
    pub dlss_enabled: AtomicBool,
    /// `DM_VK_PRESENT_NEAREST`: nearest-neighbor present sampling.
    pub present_nearest: AtomicBool,
    /// `DM_VK_PRESENT_SGSR`: Snapdragon Game Super Resolution 1 present pass.
    pub present_sgsr: AtomicBool,
    /// `DM_VK_OVERLAY`: launcher HUD overlay visibility (default `true`).
    pub overlay_visible: AtomicBool,
    /// `DM_VK_STRETCH`: stretch game output to fill window instead of aspect-fitting.
    pub picture_stretch: AtomicBool,
    /// `DM_VK_PRETRANSFORM`: swapchain pre-rotation enabled (default `true`).
    pub pretransform: AtomicBool,
    /// `DM_VK_PRESENT_DEADLINE`: honor Android display presentation deadline lead (default `true`).
    pub present_deadline: AtomicBool,
    /// `DM_DYNAMIC_RESOLUTION`: allow game's dynamic resolution scaling when supported.
    pub dynamic_resolution: AtomicBool,
    /// `DM_RUMBLE`: controller vibration master toggle.
    pub rumble_enabled: AtomicBool,
    /// `DM_PAD_LABELLED`: map face buttons by label instead of physical position.
    pub pad_labelled: AtomicBool,
    /// `DM_MOTION`: master live motion sensor toggle.
    pub motion_enabled: AtomicBool,
    /// `DM_PAD_MOTION`: use gamepad's built-in gyro/accelerometer.
    pub pad_motion_enabled: AtomicBool,

    /// `DM_LSFG_GEN_PREWAIT`: generated frames carry game frame timeline fence (default `true`).
    pub lsfg_gen_prewait: AtomicBool,
    /// `DM_VK_FRAME_RATE`: call `ANativeWindow_setFrameRate` (default `true`).
    pub present_frame_rate: AtomicBool,
    /// `DM_VK_PRESENT_GRID`: align desired present timestamps to panel refresh grid (default `true`).
    pub present_grid: AtomicBool,
    /// `DM_VK_FG_GRID`: generated frames and the game frames between them each get their own refresh of the measured panel grid (default `false`).
    pub fg_grid: AtomicBool,
    /// `DM_VK_ACQ_CPU_WAIT`: the present thread waits on the CPU until the acquired swapchain image is free, before its copy goes to the queue (default `false`).
    pub acq_cpu_wait: AtomicBool,
    /// `DM_VK_PRESENT_TRACE`: log display timing feedback per present (default `false`).
    pub present_trace: AtomicBool,
    /// `DM_VK_PRESENT_BY_STORAGE`: pin live window image by storage on game thread (default `true`).
    pub present_by_storage: AtomicBool,
    /// `DM_VK_PACE_PANEL`: pace acquire on measured panel refresh (default `true`).
    pub pace_panel: AtomicBool,
    /// `DM_VK_HANG_EXIT`: shut down host on GPU hang (default `true`).
    pub hang_exit: AtomicBool,
    /// `DM_VK_TL_POLL`: poll timeline counter instead of `vkWaitSemaphores` (default `false`).
    pub tl_poll: AtomicBool,
    /// `DM_VK_DONE_LAST`: wait for last queued fence instead of next (default `false`).
    pub done_last: AtomicBool,
    /// `DM_VK_GPU_FLOOR_ADPF`: allow ADPF GPU clock floor fallback (default `true`).
    pub gpu_floor_adpf: AtomicBool,
    /// `DM_VK_GPU_FLOOR_SMOOTH`: smooth 60 Hz host-DCVS hysteresis (default `false`).
    pub gpu_floor_smooth: AtomicBool,
    /// `DM_VK_GPU_FLOOR_CPU_GUARD`: raise host-DCVS busy bar to 60 %, skip stepped late jumps on CPU-bound frames, and cap GPU floor while main CPU cores are thermally held (default `true`).
    pub gpu_floor_cpu_guard: AtomicBool,
    /// `DM_VK_GPL_PROBE`: probe refused pre-rasterization GPLs (default `false`).
    pub gpl_probe: AtomicBool,
    /// `DM_VK_GPL_OPT`: build optimized pipelines in background for linked GPLs (default `true`).
    pub gpl_opt: AtomicBool,
    /// `DM_VK_PSO_PREFETCH`: compile newly discovered program parts in background (default `true`).
    pub pso_prefetch: AtomicBool,
    /// `DM_VK_PSO_FIRST_ATLAS`: build pipelines synchronously on first-frame square pow2 (`>= 256`) colour atlases (default `false`, opt-in).
    pub pso_first_atlas: AtomicBool,
    /// `DM_VK_CS_ASYNC`: build missing compute pipelines asynchronously (default `true`).
    pub cs_async: AtomicBool,
    /// `DM_VK_CS_ASYNC_RETYPE`: also build retyped compute pipelines asynchronously (default `true`).
    pub cs_async_retype: AtomicBool,
    /// `DM_VK_PSO_ORDER`: the missing pipeline most draws are skipped for, for its time, is made first (default `true`), else the one that takes least.
    pub pso_order: AtomicBool,
    /// `DM_VK_SKIP_NDVE`: skip NDVE compute shaders (default `true`).
    pub skip_ndve: AtomicBool,
    /// `DM_VK_TBUF_STATIC`: detect static read-only texel buffers for in-place views (default `true`).
    pub tbuf_static: AtomicBool,
    /// `DM_VK_PROF`: time every draw phase (default `false`).
    pub prof: AtomicBool,
    /// `DM_VK_PASS_KEEP`: keep pass open across target changes until next draw differs (default `true`).
    pub pass_keep: AtomicBool,
    /// `DM_VK_VB_FILTER`: filter redundant vertex/index buffer binds (default `true`).
    pub vb_filter: AtomicBool,
    /// `DM_VK_VIN_SKIP`: memoize vertex input state across draws (default `true`).
    pub vin_skip: AtomicBool,
    /// `DM_VK_VATTR_CLEAR`: clear trailing vertex attributes on bind (default `true`).
    pub vattr_clear: AtomicBool,
    /// `DM_VK_UB_DEFER`: defer inline uniform updates inside render pass (default `true`).
    pub ub_defer: AtomicBool,
    /// `DM_VK_UB_DEFER_OUTSIDE`: defer inline uniform updates outside render pass (default `true`).
    pub ub_defer_outside: AtomicBool,
    /// `DM_VK_BC_RT`: render into block-compressed color targets via uncompressed shadow (default `true`).
    pub bc_rt: AtomicBool,
    /// `DM_VK_RP_AREA`: bound huge render-pass area to scissor when safe (default `true`).
    pub rp_area: AtomicBool,
    /// `DM_VK_DS_PASS`: re-emit depth/stencil dynamic state on each new pass (default `true`).
    pub ds_pass: AtomicBool,
    /// `DM_VK_BAR_KEEP`: defer barriers inside open pass when no memory write occurred (default `true`).
    pub bar_keep: AtomicBool,
    /// `DM_VK_RD_GW`: include pending GPU writes when resolving uniform address reads (default `true`).
    pub rd_gw: AtomicBool,
    /// `DM_VK_DRV_MEMO`: reuse driver segment scratch spans when unchanged (default `true`).
    pub drv_memo: AtomicBool,
    /// `DM_VK_DRV_STAMP`: skip driver segment refill via stamp comparison (default `true`).
    pub drv_stamp: AtomicBool,
    /// `DM_VK_BIND_REUSE`: stage-level descriptor reuse cache (default `false`).
    pub bind_reuse: AtomicBool,
    /// `DM_VK_INSTANCE`: merge consecutive identical direct draws with contiguous `firstInstance` (default `false`).
    pub instance_coalesce: AtomicBool,
    /// `DM_VK_TBUF_GW`: track storage texel buffer writes across reads (default `true`).
    pub tbuf_gw: AtomicBool,
    /// `DM_VK_SB_GW`: track sized storage buffer writes as texel-buffer writes (default `true`).
    pub sb_gw: AtomicBool,
    /// `DM_VK_TEXU_ELEM`: index uniform handle arrays by `base + 8k` (default `true`).
    pub texu_elem: AtomicBool,
    /// `DM_VK_CS_IMG_ALIAS`: copy aliased read-only compute storage images to scratch (default `false`).
    pub cs_img_alias: AtomicBool,
    /// `DM_VK_TABLE_PREMAKE`: pre-create pool-table textures on draw (default `true`).
    pub table_premake: AtomicBool,
    /// `DM_VK_TBUF_KEEP_PASS`: a new buffer texture read as an image is made without ending the render pass (default `false`).
    pub tbuf_keep_pass: AtomicBool,
    /// `DM_VK_VEGETATION`: full vegetation (`true`) vs profile cut (`false`; default `true`).
    pub vegetation: AtomicBool,
    /// `DM_VK_ARM_RES_ATOMIC`: on Arm's driver, suppress mid-submission chunk splitting after a `res scale: down` target swap (default `true`).
    pub arm_res_atomic: AtomicBool,
    /// `DM_VK_MESH_PREPASS_DEPTH`: draw cut mesh prepass depth in colour pass (default `true`).
    pub mesh_prepass_depth: AtomicBool,
    /// `DM_VK_MESH_PREPASS_SIDE`: run cut mesh prepass with rasterizer discard when writing memory (default `true`).
    pub mesh_prepass_side: AtomicBool,
    /// `DM_VK_MDI_GPU`: use GPU `vkCmdDraw*IndirectCount` (default `true`).
    pub mdi_gpu: AtomicBool,
    /// `DM_VK_DLOOP_KEEP`: keep pass open on depth feedback loops without extension (default `false`).
    pub dloop_keep: AtomicBool,
    /// `DM_VK_DEPTH_FEEDBACK_SPLIT`: split pass before depth-sampling draw after depth write (default `true`).
    pub depth_feedback_split: AtomicBool,
    /// `DM_VK_BLEND_COPY`: draw ONE/ZERO/ADD attachments unblended to strip NaNs (default `true`).
    pub blend_copy: AtomicBool,
    /// `DM_VK_IMG_RETYPE`: retype compute float storage images matching integer textures (default `true`).
    pub img_retype: AtomicBool,
    /// `DM_VK_DISPATCH_LOG`: log each dispatch per frame (default `false`).
    pub dispatch_log: AtomicBool,
    /// `DM_VK_DISPATCH_ORDER`: emit full barrier after every dispatch (default `false`).
    pub dispatch_order: AtomicBool,
    /// `DM_VK_SAMP_LOG`: log sampler registrations and pool base changes (default `false`).
    pub samp_log: AtomicBool,
    /// `DM_VK_SHADER_STATS`: log top shaders every 2s (default `false`).
    pub shader_stats: AtomicBool,
    /// `DM_VK_SB_WATCH`: log readers of peeked storage buffers (default `false`).
    pub sb_watch: AtomicBool,
    /// `DM_VK_DISPATCH_SKIP`: skip dispatch range active (default `false`).
    pub dispatch_skip_active: AtomicBool,
    /// `DM_VK_BAR_SCOPED`: use stage/access-scoped barriers (default `true`).
    pub bar_scoped: AtomicBool,
    /// `DM_VK_UBWC`: preserve Adreno UBWC format lists on colour images (default `true`).
    pub ubwc: AtomicBool,
    /// `DM_VK_ZSHARE`: alias zero-init large GPU images (default `true`).
    pub zshare: AtomicBool,
    /// `DM_VK_TEX_TRACK`: track CPU writes to texture storage (default `true`).
    pub tex_track: AtomicBool,
    /// `DM_VK_BANDS`: upload only dirty block bands on 2D textures (default `true`).
    pub bands: AtomicBool,
    /// `DM_VK_IMG_PSI`: Linux PSI memory-pressure cache policy (default `true`).
    pub img_psi_enabled: AtomicBool,
    /// `DM_VK_EAGER_TEX`: eagerly create/upload textures on descriptor slot write (default `false`).
    pub eager_tex: AtomicBool,
    /// `DM_VK_NANSCAN_DUMP`: whether ASTC dump pattern is active (default `false`).
    pub nanscan_dump_active: AtomicBool,
    /// `DM_VK_B2T_MIRROR`: mirror whole-level B2T copies into block-linear storage (default `true`).
    pub b2t_mirror: AtomicBool,
    /// `DM_VK_IMG_IDLE_WB`: opt-in two-phase idle GPU-written texture write-back before eviction (default `false`).
    pub img_idle_wb: AtomicBool,
    /// `DM_VK_VPOOL_SPILL`: opt-in lossless async unlinked-file spill and restore of resting virtual-pool color targets (default `false`).
    pub vpool_spill: AtomicBool,
    /// `DM_VK_MEMU_ARG_ALIGN`: use the 16-byte aligned copy of indirect mesh dispatch arguments (default `true`).
    pub memu_arg_align: AtomicBool,
    /// `DM_VK_TILED_WB`: write back rendered mips into block-linear storage (default `1`; `2` = by the CPU where another thread is
    /// giving the storage back).
    pub tiled_wb: AtomicI32,
    /// `DM_VK_CUBE_VIEW_FIX`: interpret cube view layer counts as cubes when needed (default `true`).
    pub cube_view_fix: AtomicBool,
    /// `DM_VK_IMG_UPGRADE`: upgrade textures bound to storage image slots (default `true`).
    pub img_upgrade: AtomicBool,
    /// `DM_VK_VIEW_RELIST`: remake images when sampled in an unlisted compatible format (default `true`).
    pub view_relist: AtomicBool,
    /// `DM_VK_VIEW_LEARN`: learn and persist cross-format view pairs (default `true`).
    pub view_learn: AtomicBool,
    /// `DM_VK_TEX_MEMO`: memoize texture/sampler slot lookups on recording thread (default `true`).
    pub tex_memo: AtomicBool,
    /// `DM_VK_POOL_SLOT_BIND`: write per-draw view into pool slot directly (default `false`).
    pub pool_slot_bind: AtomicBool,
    /// `DM_VK_GW_SORT_KEEP`: keep sorted live image list across submissions (default `true`).
    pub gw_sort_keep: AtomicBool,
    /// `DM_VK_ROWS`: upload only dirty row span on tracked linear 2D textures (default `true`).
    pub rows: AtomicBool,
    /// `DM_VK_STATS`: log replay statistics every 300 frames (default `true`).
    pub vk_stats: AtomicBool,
    /// `DM_VK_OQ_SPLIT_PASS`: split render pass on occlusion query boundaries (default `false`).
    pub oq_split_pass: AtomicBool,
    /// `DM_VK_PARTLOG`: log submission part timings and depth state (default `false`).
    pub partlog: AtomicBool,
    /// `DM_VK_PASS_CLEARS`: coalesce guest clears inside active render passes (default `true`).
    pub pass_clears: AtomicBool,
    /// `DM_VK_RC_QUERY_MEM`: read non-timestamp report counters from guest memory (default `false`).
    pub rc_query_mem: AtomicBool,
    /// `DM_VK_MESH_EMU_BAR`: continue mesh-emu look-ahead across intra-pass game barriers (default `true`).
    pub mesh_emu_bar: AtomicBool,
    /// `DM_VK_ENC`: record Vulkan command calls on dedicated encoder thread (default `true`).
    pub enc_enabled: AtomicBool,
    /// `DM_VK_BAR_NARROW`: narrow compute-to-compute game barriers outside passes (default `true`).
    pub bar_narrow: AtomicBool,
    /// `DM_VK_GPUPROF_LIST`: list all timestamped steps in order inside `DM_VK_GPUPROF` (default `false`).
    pub gpuprof_list: AtomicBool,
    /// `DM_VK_MAPS` `cache=` option: cache map text parses across monitor ticks (default `true`).
    pub maps_cache: AtomicBool,
    /// `DM_VK_UNPLACE_REMAP`: experimental double-map probe on unplace free (default `false`).
    pub unplace_remap: AtomicBool,
    /// `DM_VK_IMGMEM`: suballocate non-dedicated images inside pooled device blocks (default `true`).
    pub imgmem: AtomicBool,
    /// `DM_VK_FORCE_NO_NULL_DESC`: force 1x1 dummy descriptor fallback in LSFG (default `false`).
    pub force_no_null_desc: AtomicBool,
    /// `DM_VK_FG_REFRESH_CAP`: cap LSFG target rate to reported display refresh (default `true`).
    pub fg_refresh_cap: AtomicBool,
    /// `DM_VK_ADPF_GPU`: include GPU work duration in ADPF frame reports (default `true`).
    pub adpf_gpu: AtomicBool,
    /// `DM_VK_UBM_HASH`: 512-slot hashed uniform shadow memo instead of the 8-slot scan (default `true`).
    pub ubm_hash: AtomicBool,
    /// `DM_VK_GAR_MEMO`: memoize the replay thread's GPU address range translations (default `true`).
    pub gar_memo: AtomicBool,
    /// `DM_VK_BG_TRIM`: evict safe non-pinned idle GPU images when the app goes to background on `TRIM_MEMORY_UI_HIDDEN` / `TRIM_MEMORY_BACKGROUND` (default `true`).
    pub bg_trim: AtomicBool,
    /// `DM_VK_IMG_COLD`: images from storage that nothing used for 600 frames go although the cache is under its limit (default `false`).
    pub img_cold: AtomicBool,
    /// `DM_VK_TEX_WRITE_OWNED`: a `WriteTexels` into a texture whose content is the GPU's reaches its image too, the written region only (default `false`).
    pub tex_write_owned: AtomicBool,
    /// `DM_VK_WATCHDOG`: IEEE-754 f32 bits for the stall watchdog's threshold in seconds; `0` = off (default `0.0`).
    pub watchdog_s_bits: AtomicU32,
    /// `DM_VK_RG_SHADOW`: plan each submission's passes in the render graph next to the replay and count where the two end passes differently (default `false`).
    pub rg_shadow: AtomicBool,
    /// `DM_VK_MEM_SHADOW`: the texture cache tells `crates/rt-memory` about its views and images, which follows their lifetime and counts where it differs (default `false`).
    pub mem_shadow: AtomicBool,
    /// Opt-in Maxwell constant buffer rounding.
    pub ub_round: AtomicBool,
    /// Opt-in Vulkan DrawTexture replay.
    pub draw_texture: AtomicBool,
    /// `DM_VK_UB_SLOT_MEMO`: opt-in contiguous uniform range memo by shader stage and register (default `false`).
    pub ub_slot_memo: AtomicBool,
    /// `DM_VK_ENC_BINDS`: opt-in redundant Vulkan encoder bind filtering (default `false`).
    pub enc_binds: AtomicBool,
    /// `DM_VK_VMIRROR`: a storage buffer in an NVN virtual pool across several runs of physical memory, where no sparse window can be made (no sparse binding, a sparse buffer that refuses the guest memory, or `DM_VK_VWIN=0`), is bound as a mirror buffer the runs are copied into before the commands that read it (`crates/rt-memory` vwin): `-1` = auto (on when the device lacks sparse binding/buffer support), `0` = off, `1` = on.
    pub vmirror: AtomicI32,
    /// `DM_VK_MEM_LIFETIME`: `crates/rt-memory`'s lifetime table decides with the texture cache: an image is destroyed no earlier than the table's retire fence, and a view of an image the table released is not handed out: `-1` = HAL default (`mem_lifetime`), `0` = off, `1` = on.
    pub mem_lifetime: AtomicI32,
    /// `DM_VK_DEPTH_OFF_OP`: the depth compare op a draw with depth testing off gets: `-1` the default (`ALWAYS`), `0` the game's own op (as before 0.1.5), `1` `ALWAYS`.
    pub depth_off_op: AtomicI32,
    /// `DM_VK_DEPTH_EQ_RELAX`: relax `NVN_DEPTH_FUNC_EQUAL` to `NVN_DEPTH_FUNC_LEQUAL` for non-depth-writing draws: `-1` = HAL default (`depth_eq_relax`), `0` = off, `1` = on.
    pub depth_eq_relax: AtomicI32,
    /// `DM_VK_RG_RULES`: the render graph's rules the replay applies (`PN_RG_RULE_*` bits of `pn_rendergraph.h`; applied today: L2, queued clears folded into the load op, B1, the inline update copy's barrier taken by the pass end's, B2, inline updates deferred past a pass end a draw causes, and B3, a pass end's barrier left pending for the command after it): `-1` = the default, B1, B2 and B3 on every GPU (`pn_rg_rules`), `0` = none.
    pub rg_rules: AtomicI32,
    /// `DM_VK_UPLOAD_MT_BCN`: the upload helper threads (`DM_VK_UPLOAD_MT`) also take big BCn textures that the GPU cannot sample, each deswizzling and decoding its rows on the CPU: `-1` = HAL default (`upload_mt_bcn`), `0` = off (the replay thread decodes them alone), `1` = on.
    pub upload_mt_bcn: AtomicI32,
}

impl PnLiveControls {
    /// Creates a `PnLiveControls` instance initialized to safe cool defaults.
    pub fn new() -> Self {
        Self {
            debug_flags: AtomicU64::new(0),
            log_from_frame: AtomicU64::new(0),
            bisect_mask: AtomicU64::new(0),
            bisect_val: AtomicU64::new(0),
            dispatch_skip_from: AtomicU64::new(0),
            dispatch_skip_to: AtomicU64::new(u64::MAX),
            skip_fs_keys: [const { AtomicU64::new(0) }; 8],
            tex_stats_keys: [const { AtomicU64::new(0) }; 8],

            generation: AtomicU32::new(1),
            // LSFG (5)
            lsfg_enabled: AtomicBool::new(false),
            lsfg_mult: AtomicU32::new(2),
            lsfg_target: AtomicU32::new(0),
            lsfg_flow_pct: AtomicU32::new(0),
            lsfg_min_fps: AtomicU32::new(30),
            // Upscalers (11)
            fsr_enabled: AtomicBool::new(false),
            fsr_sharp_stops_bits: AtomicU32::new(0.25f32.to_bits()),
            fsr3_sharp_bits: AtomicU32::new(0.5f32.to_bits()),
            ndsr_mode: AtomicU32::new(4),
            ndsr_sharp_stops_bits: AtomicU32::new(0.25f32.to_bits()),
            ndsr_input_mode: AtomicU32::new(0),
            gsr2_clarity: AtomicU32::new(2),
            dlss_enabled: AtomicBool::new(false),
            dlss_sharp: AtomicU32::new(15),
            present_nearest: AtomicBool::new(false),
            present_sgsr: AtomicBool::new(false),
            // Display / CRT / Overlay (8)
            crt_mode: AtomicU32::new(0),
            crt_lines_bits: AtomicU32::new(0.0f32.to_bits()),
            overlay_visible: AtomicBool::new(true),
            picture_stretch: AtomicBool::new(false),
            picture_size_pct: AtomicU32::new(100),
            picture_aspect_packed: AtomicU32::new(0),
            pretransform: AtomicBool::new(true),
            present_deadline: AtomicBool::new(true),
            // DRS / Opmode (3)
            drs_range_packed: AtomicU32::new(0),
            dynamic_resolution: AtomicBool::new(false),
            opmode: AtomicU32::new(PnOpModePolicy::Auto as u32),
            // Input / Motion / Rumble (9)
            rumble_enabled: AtomicBool::new(true),
            rumble_gain_bits: AtomicU32::new(1.0f32.to_bits()),
            pad_deadzone_bits: AtomicU32::new(0.1f32.to_bits()),
            pad_anti_deadzone_l_bits: AtomicU32::new(0.0f32.to_bits()),
            pad_anti_deadzone_r_bits: AtomicU32::new(0.0f32.to_bits()),
            pad_labelled: AtomicBool::new(false),
            motion_enabled: AtomicBool::new(true),
            pad_motion_enabled: AtomicBool::new(true),
            motion_sens_bits: AtomicU32::new(1.0f32.to_bits()),

            // Battle 1 Vulkan live controls
            present_frame_rate_hold_ms: AtomicU32::new(5000),
            present_gate_wait_ms_bits: AtomicU32::new((-1.0f32).to_bits()),
            present_prewait: AtomicI32::new(-1),
            present_queue: AtomicI32::new(-1),
            swap_rb: AtomicI32::new(-1),
            hang_s_bits: AtomicU32::new(6.0f32.to_bits()),
            upload_inflight_mb_bits: AtomicU32::new(256.0f32.to_bits()),
            gpu_floor_pct: AtomicI32::new(100),
            gpu_floor_auto: AtomicI32::new(-1),
            gpu_floor_via: AtomicU32::new(0),
            gpu_floor_period_ms_bits: AtomicU32::new(0.0f32.to_bits()),
            gpu_floor_hi_ms_bits: AtomicU32::new((-1.0f32).to_bits()),
            gpu_floor_lo_ms_bits: AtomicU32::new(5.0f32.to_bits()),
            gpu_floor_over_ms_bits: AtomicU32::new(0.5f32.to_bits()),
            gpu_floor_log: AtomicU32::new(0),
            gpu_floor_beat: AtomicI32::new(-1),
            gpu_floor_beat_ms: AtomicU32::new(8),
            pcache_save_s: AtomicU32::new(20),
            pcache_save_big_s: AtomicU32::new(150),
            prewarm_keep: AtomicU32::new(16384),
            gpl_giveup: AtomicI32::new(3),
            pso_slots: AtomicI32::new(-1),
            push_desc: AtomicI32::new(-1),
            draw_mode: AtomicI32::new(-1),
            pace_log_ms: AtomicI32::new(5000),
            pace_prof: AtomicI32::new(16),
            dyn_filter: AtomicI32::new(-1),
            lrz_touch: AtomicU32::new(0),
            tbuf_mode: AtomicI32::new(1),
            tbuf_copy: AtomicI32::new(-1),
            tbuf_hot_kb_bits: AtomicU32::new(0.0f32.to_bits()),
            tbuf_log_lines: AtomicI32::new(0),
            push_delta: AtomicI32::new(-1),
            rgba8ui_plain: AtomicI32::new(-1),
            mesh_prepass_skip: AtomicI32::new(-1),
            ds_clear_pass: AtomicI32::new(-1),
            scratch_depth: AtomicI32::new(-1),
            oq_sysmem: AtomicU32::new(0),
            img_float: AtomicU32::new(2),
            xp_ts_mask: AtomicU32::new(0),
            log_lines_limit: AtomicI32::new(-1),
            rt_log_w: AtomicU32::new(0),
            rt_log_h: AtomicU32::new(0),
            rt_log_lines: AtomicI32::new(400),
            range_watch_frames: AtomicU32::new(3),
            bisect_stage: AtomicI32::new(-1),
            skip_fs_count: AtomicU32::new(0),
            tex_follow_mode: AtomicU32::new(1),
            sparse_res_mb_bits: AtomicU32::new(32.0f32.to_bits()),
            sparse_dense_mb_bits: AtomicU32::new(128.0f32.to_bits()),
            zshare_max_mb_bits: AtomicU32::new((-1.0f32).to_bits()),
            bigimg_mb_bits: AtomicU32::new(64.0f32.to_bits()),
            tex_soft: AtomicI32::new(-1),
            tex_soft_levels: AtomicU32::new(1),
            img_reserve_mb: AtomicU32::new(0),
            img_psi_hold_bits: AtomicU32::new(10.0f32.to_bits()),
            img_psi_ease_bits: AtomicU32::new(3.0f32.to_bits()),
            img_psi_shrink_bits: AtomicU32::new(25.0f32.to_bits()),
            img_gpu_once: AtomicI32::new(-1),
            memlog_img_s_bits: AtomicU32::new(0.0f32.to_bits()),
            img_limit_mb: AtomicU32::new(0),
            prune_ms: AtomicU32::new(0),
            upload_mt: AtomicI32::new(3),
            upload_mt_min: AtomicU32::new(256 << 10),
            astc_keep_mb: AtomicI32::new(-1),
            nanscan_dump_fmt: AtomicU32::new(0),
            nanscan_dump_w: AtomicU32::new(0),
            img_dead: AtomicI32::new(-1),
            raw32: AtomicI32::new(-1),
            dlss_mode: AtomicI32::new(3),
            replay_nice: AtomicI32::new(-8),
            chunk_draws: AtomicI32::new(-1),
            chunk_pass_draws: AtomicI32::new(-1),
            chunk_first_draws: AtomicI32::new(-1),
            synclog: AtomicI32::new(0),
            mesh_emu_mb: AtomicU32::new(256),
            enc_batch: AtomicU32::new(4096),
            enc_spin_us: AtomicU32::new(200),
            enc_tail_every: AtomicU32::new(16384),
            enc_threads: AtomicU32::new(0),
            gpuprof_every: AtomicI32::new(0),
            gpuprof_split: AtomicI32::new(0),
            place_join_mb: AtomicI32::new(-1),
            coalesce_pct: AtomicI32::new(40),
            maps_mode: AtomicI32::new(1),
            maps_hist_pct: AtomicI32::new(40),
            maps_budget_pct: AtomicI32::new(75),
            tex_stats_count: AtomicU32::new(0),
            tex_stats_lines: AtomicI32::new(200),
            tex_stats_draws: AtomicU32::new(1),
            lsfg_dump: AtomicI32::new(0),
            adpf_span_pct: AtomicI32::new(-1),
            aff_replay: AtomicU32::new(0),
            aff_all: AtomicU32::new(0),
            fsr3_wave: AtomicI32::new(-1),
            fsr3_out_w: AtomicU32::new(0),
            fsr3_out_h: AtomicU32::new(0),
            upscale_debug_jx: AtomicI32::new(1),
            upscale_debug_jy: AtomicI32::new(1),
            upscale_debug_mx: AtomicI32::new(1),
            upscale_debug_my: AtomicI32::new(1),
            upscale_debug_mv: AtomicI32::new(1),
            upscale_debug_unjitter: AtomicI32::new(1),
            upscale_debug_reset: AtomicI32::new(0),
            gsr2_tune: AtomicI32::new(-1),
            shadow_cached: AtomicI32::new(-1),
            dirty_chunk: AtomicI32::new(-1),
            gw_rows: AtomicI32::new(-1),
            ahb_alias: AtomicI32::new(-1),
            gsr2_ovr_vrej_bits: AtomicU32::new(f32::NAN.to_bits()),
            gsr2_ovr_vlo_bits: AtomicU32::new(f32::NAN.to_bits()),
            gsr2_ovr_vk_bits: AtomicU32::new(f32::NAN.to_bits()),
            gsr2_ovr_sfcap_bits: AtomicU32::new(f32::NAN.to_bits()),
            gsr2_ovr_mvnear_bits: AtomicU32::new(f32::NAN.to_bits()),
            gsr2_ovr_boxmotw_bits: AtomicU32::new(f32::NAN.to_bits()),
            gsr2_ovr_bsmov_bits: AtomicU32::new(f32::NAN.to_bits()),
            gsr2_ovr_kfov_bits: AtomicU32::new(1.0f32.to_bits()),
            gsr2_ovr_minlerp_bits: AtomicU32::new(0.3f32.to_bits()),
            gsr2_ovr_hmin_bits: AtomicU32::new(0.1f32.to_bits()),
            pso_prefetch_mode: AtomicI32::new(1),
            ub_stats_ms: AtomicI32::new(0),
            ub_inc: AtomicI32::new(-1),
            ub_round: AtomicBool::new(false),
            bg_trim: AtomicBool::new(true),
            img_cold: AtomicBool::new(false),
            tex_write_owned: AtomicBool::new(false),
            draw_texture: AtomicBool::new(false),
            ub_slot_memo: AtomicBool::new(false),
            enc_binds: AtomicBool::new(false),
            reup_same: AtomicI32::new(-1),
            upload_finite: AtomicI32::new(-1),
            reup_log_ms: AtomicI32::new(0),
            ts_gain_pct: AtomicU32::new(100),
            cube_every: AtomicU32::new(1),
            pso_miss_budget_ms: AtomicI32::new(-1),
            readback_log: AtomicI32::new(0),
            nvn_overlap_stats: AtomicI32::new(0),
            nvn_tail_release: AtomicI32::new(-1),
            nvn_record_twin: AtomicI32::new(-1),
            tf_pass: AtomicI32::new(1),

            lsfg_gen_prewait: AtomicBool::new(true),
            present_frame_rate: AtomicBool::new(true),
            present_grid: AtomicBool::new(true),
            fg_grid: AtomicBool::new(false),
            acq_cpu_wait: AtomicBool::new(false),
            present_trace: AtomicBool::new(false),
            present_by_storage: AtomicBool::new(true),
            pace_panel: AtomicBool::new(true),
            hang_exit: AtomicBool::new(true),
            tl_poll: AtomicBool::new(false),
            done_last: AtomicBool::new(false),
            gpu_floor_adpf: AtomicBool::new(true),
            gpu_floor_smooth: AtomicBool::new(false),
            gpu_floor_cpu_guard: AtomicBool::new(true),
            gpl_probe: AtomicBool::new(false),
            gpl_opt: AtomicBool::new(true),
            pso_prefetch: AtomicBool::new(true),
            pso_first_atlas: AtomicBool::new(false),
            cs_async: AtomicBool::new(true),
            cs_async_retype: AtomicBool::new(true),
            pso_order: AtomicBool::new(true),
            skip_ndve: AtomicBool::new(true),
            tbuf_static: AtomicBool::new(true),
            prof: AtomicBool::new(false),
            pass_keep: AtomicBool::new(true),
            vb_filter: AtomicBool::new(true),
            vin_skip: AtomicBool::new(true),
            vattr_clear: AtomicBool::new(true),
            ub_defer: AtomicBool::new(true),
            ub_defer_outside: AtomicBool::new(true),
            bc_rt: AtomicBool::new(true),
            rp_area: AtomicBool::new(true),
            ds_pass: AtomicBool::new(true),
            bar_keep: AtomicBool::new(true),
            rd_gw: AtomicBool::new(true),
            drv_memo: AtomicBool::new(true),
            drv_stamp: AtomicBool::new(true),
            bind_reuse: AtomicBool::new(false),
            instance_coalesce: AtomicBool::new(false),
            tbuf_gw: AtomicBool::new(true),
            sb_gw: AtomicBool::new(true),
            texu_elem: AtomicBool::new(true),
            cs_img_alias: AtomicBool::new(false),
            table_premake: AtomicBool::new(true),
            tbuf_keep_pass: AtomicBool::new(false),
            vegetation: AtomicBool::new(true),
            arm_res_atomic: AtomicBool::new(true),
            mesh_prepass_depth: AtomicBool::new(true),
            mesh_prepass_side: AtomicBool::new(true),
            mdi_gpu: AtomicBool::new(true),
            dloop_keep: AtomicBool::new(false),
            depth_feedback_split: AtomicBool::new(true),
            blend_copy: AtomicBool::new(true),
            img_retype: AtomicBool::new(true),
            dispatch_log: AtomicBool::new(false),
            dispatch_order: AtomicBool::new(false),
            samp_log: AtomicBool::new(false),
            shader_stats: AtomicBool::new(false),
            sb_watch: AtomicBool::new(false),
            dispatch_skip_active: AtomicBool::new(false),
            bar_scoped: AtomicBool::new(true),
            ubwc: AtomicBool::new(true),
            zshare: AtomicBool::new(true),
            tex_track: AtomicBool::new(true),
            bands: AtomicBool::new(true),
            img_psi_enabled: AtomicBool::new(true),
            eager_tex: AtomicBool::new(false),
            nanscan_dump_active: AtomicBool::new(false),
            b2t_mirror: AtomicBool::new(true),
            img_idle_wb: AtomicBool::new(false),
            vpool_spill: AtomicBool::new(false),
            memu_arg_align: AtomicBool::new(true),
            tiled_wb: AtomicI32::new(1),
            cube_view_fix: AtomicBool::new(true),
            img_upgrade: AtomicBool::new(true),
            view_relist: AtomicBool::new(true),
            view_learn: AtomicBool::new(true),
            tex_memo: AtomicBool::new(true),
            pool_slot_bind: AtomicBool::new(false),
            gw_sort_keep: AtomicBool::new(true),
            rows: AtomicBool::new(true),
            vk_stats: AtomicBool::new(true),
            oq_split_pass: AtomicBool::new(false),
            partlog: AtomicBool::new(false),
            pass_clears: AtomicBool::new(true),
            rc_query_mem: AtomicBool::new(false),
            mesh_emu_bar: AtomicBool::new(true),
            enc_enabled: AtomicBool::new(true),
            bar_narrow: AtomicBool::new(true),
            gpuprof_list: AtomicBool::new(false),
            maps_cache: AtomicBool::new(true),
            unplace_remap: AtomicBool::new(false),
            imgmem: AtomicBool::new(true),
            force_no_null_desc: AtomicBool::new(false),
            fg_refresh_cap: AtomicBool::new(true),
            adpf_gpu: AtomicBool::new(true),
            ubm_hash: AtomicBool::new(true),
            gar_memo: AtomicBool::new(true),
            watchdog_s_bits: AtomicU32::new(0.0f32.to_bits()),
            rg_shadow: AtomicBool::new(false),
            mem_shadow: AtomicBool::new(false),
            vmirror: AtomicI32::new(-1),
            mem_lifetime: AtomicI32::new(-1),
            depth_off_op: AtomicI32::new(-1),
            depth_eq_relax: AtomicI32::new(-1),
            rg_rules: AtomicI32::new(-1),
            upload_mt_bcn: AtomicI32::new(-1),
        }
    }

    /// Reads the current live-control generation counter.
    #[inline]
    pub fn generation(&self) -> u32 {
        self.generation.load(Ordering::Acquire)
    }

    /// Increments the generation counter after a batch of control updates.
    #[inline]
    pub fn bump_generation(&self) -> u32 {
        self.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Reads `pad_deadzone` as `f32`.
    #[inline]
    pub fn pad_deadzone(&self) -> f32 {
        f32::from_bits(self.pad_deadzone_bits.load(Ordering::Acquire))
    }

    /// Stores `pad_deadzone` as `f32` bits and bumps generation.
    #[inline]
    pub fn set_pad_deadzone(&self, deadzone: f32) {
        self.pad_deadzone_bits
            .store(deadzone.to_bits(), Ordering::Release);
        self.bump_generation();
    }

    #[inline]
    fn set_dbg_flag(&self, bit: u64, on: bool) {
        if on {
            self.debug_flags.fetch_or(bit, Ordering::AcqRel);
        } else {
            self.debug_flags.fetch_and(!bit, Ordering::AcqRel);
        }
    }

    /// Applies one `KEY=VALUE` update (or `None`/`""` to revert to default) to `self`.
    /// Returns `true` if `key` is a known live control.
    pub fn apply_kv(&self, key: &str, val: Option<&str>) -> bool {
        let v = val.map(str::trim).filter(|s| !s.is_empty());
        match key {
            // ---- Quick-menu / original 40 keys ----
            "DM_LSFG" => {
                self.lsfg_enabled
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_LSFG_MULT" => {
                let m = v.and_then(parse_c_u32).unwrap_or(2).clamp(2, 4);
                self.lsfg_mult.store(m, Ordering::Release);
            }
            "DM_LSFG_TARGET" => {
                self.lsfg_target
                    .store(v.and_then(parse_c_u32).unwrap_or(0), Ordering::Release);
            }
            "DM_LSFG_FLOW" => {
                let fl = match v.and_then(parse_c_u32) {
                    Some(0) | None => 0, // auto: the GPU HAL's value (vka_framegen.c)
                    Some(x) => x.clamp(25, 100),
                };
                self.lsfg_flow_pct.store(fl, Ordering::Release);
            }
            "DM_LSFG_MIN_FPS" => {
                self.lsfg_min_fps
                    .store(v.and_then(parse_c_u32).unwrap_or(30), Ordering::Release);
            }
            "DM_VK_FSR" => {
                self.fsr_enabled
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_FSR_SHARP" => {
                let s = v.and_then(parse_c_f32).unwrap_or(0.25);
                self.fsr_sharp_stops_bits
                    .store(s.to_bits(), Ordering::Release);
            }
            "DM_VK_FSR3_SHARP" => {
                let s = v.and_then(parse_c_f32).unwrap_or(0.5);
                self.fsr3_sharp_bits.store(s.to_bits(), Ordering::Release);
            }
            "DM_VK_NDSR" => {
                self.ndsr_mode
                    .store(v.and_then(parse_c_u32).unwrap_or(4), Ordering::Release);
            }
            "DM_VK_NDSR_SHARP" => {
                let s = v.and_then(parse_c_f32).unwrap_or(0.25);
                self.ndsr_sharp_stops_bits
                    .store(s.to_bits(), Ordering::Release);
            }
            "DM_VK_NDSR_INPUT" => {
                let mode = match v.map(|s| s.to_ascii_lowercase()).as_deref() {
                    Some("linear" | "1") => 1,
                    Some("sqrt" | "2") => 2,
                    _ => 0,
                };
                self.ndsr_input_mode.store(mode, Ordering::Release);
            }
            "DM_VK_GSR2_CLARITY" => {
                self.gsr2_clarity
                    .store(v.and_then(parse_c_u32).unwrap_or(2), Ordering::Release);
            }
            "DM_VK_DLSS" => {
                self.dlss_enabled
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
                self.dlss_mode
                    .store(v.and_then(parse_c_i32).unwrap_or(3), Ordering::Release);
            }
            "DM_VK_DLSS_SHARP" => {
                self.dlss_sharp
                    .store(v.and_then(parse_c_u32).unwrap_or(15), Ordering::Release);
            }
            "DM_VK_PRESENT_NEAREST" => {
                self.present_nearest
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_PRESENT_SGSR" => {
                self.present_sgsr
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_CRT" => {
                self.crt_mode
                    .store(v.and_then(parse_c_u32).unwrap_or(0), Ordering::Release);
            }
            "DM_VK_CRT_LINES" => {
                let l = v.and_then(parse_c_f32).unwrap_or(0.0);
                self.crt_lines_bits.store(l.to_bits(), Ordering::Release);
            }
            "DM_VK_OVERLAY" => {
                self.overlay_visible
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_STRETCH" => {
                self.picture_stretch
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_PICTURE_SIZE" => {
                let ps = v.and_then(parse_c_u32).unwrap_or(100).clamp(50, 100);
                self.picture_size_pct.store(ps, Ordering::Release);
            }
            "DM_VK_PICTURE_ASPECT" => {
                let packed = v
                    .and_then(|s| s.split_once(':'))
                    .and_then(|(a, b)| {
                        Some((a.trim().parse::<i32>().ok()?, b.trim().parse::<i32>().ok()?))
                    })
                    .filter(|&(aw, ah)| aw > 0 && ah > 0)
                    .map_or(0, |(aw, ah)| {
                        (((aw as u32) & 0xFFFF) << 16) | ((ah as u32) & 0xFFFF)
                    });
                self.picture_aspect_packed.store(packed, Ordering::Release);
            }
            "DM_VK_PRETRANSFORM" => {
                self.pretransform
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_PRESENT_DEADLINE" => {
                self.present_deadline
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_DRS" => {
                let packed = v
                    .and_then(|s| s.split_once(','))
                    .and_then(|(a, b)| {
                        Some((a.trim().parse::<i32>().ok()?, b.trim().parse::<i32>().ok()?))
                    })
                    .filter(|&(lo, hi)| lo > 0 && hi > 0)
                    .map_or(0, |(lo, hi)| {
                        (((lo as u32) & 0xFFFF) << 16) | ((hi as u32) & 0xFFFF)
                    });
                self.drs_range_packed.store(packed, Ordering::Release);
            }
            "DM_DYNAMIC_RESOLUTION" => {
                self.dynamic_resolution
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_OPMODE" => {
                let op = match v.map(|s| s.to_ascii_lowercase()).as_deref() {
                    Some("handheld" | "1") => 1,
                    Some("docked" | "2") => 2,
                    Some("auto" | "0") | None => 0,
                    Some(other) => parse_c_u32(other).unwrap_or(0),
                };
                self.opmode.store(op, Ordering::Release);
            }
            "DM_RUMBLE" => {
                self.rumble_enabled
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_RUMBLE_GAIN" => {
                self.rumble_gain_bits.store(
                    v.and_then(parse_c_f32).unwrap_or(1.0).to_bits(),
                    Ordering::Release,
                );
            }
            "DM_PAD_DEADZONE" => {
                self.pad_deadzone_bits.store(
                    v.and_then(parse_c_f32).unwrap_or(0.1).to_bits(),
                    Ordering::Release,
                );
            }
            "DM_PAD_ANTI_DEADZONE" => {
                let (l, r) = if let Some(s) = v {
                    let mut it = s.split(',').filter_map(|p| p.trim().parse::<f32>().ok());
                    let first = it.next().unwrap_or(0.0);
                    let second = it.next().unwrap_or(first);
                    (first, second)
                } else {
                    (0.0, 0.0)
                };
                self.pad_anti_deadzone_l_bits
                    .store(l.to_bits(), Ordering::Release);
                self.pad_anti_deadzone_r_bits
                    .store(r.to_bits(), Ordering::Release);
            }
            "DM_PAD_LABELLED" => {
                self.pad_labelled
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_MOTION" => {
                self.motion_enabled
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_PAD_MOTION" => {
                self.pad_motion_enabled
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_MOTION_SENS" => {
                self.motion_sens_bits.store(
                    v.and_then(parse_c_f32).unwrap_or(1.0).to_bits(),
                    Ordering::Release,
                );
            }

            // ---- Present live controls ----
            "DM_LSFG_GEN_PREWAIT" => {
                self.lsfg_gen_prewait
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_FRAME_RATE" => {
                self.present_frame_rate
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_FRAME_RATE_HOLD" => {
                self.present_frame_rate_hold_ms
                    .store(v.and_then(parse_c_u32).unwrap_or(5000), Ordering::Release);
            }
            "DM_VK_PRESENT_GATE_WAIT" => {
                let ms = v.and_then(parse_c_f32).unwrap_or(-1.0);
                self.present_gate_wait_ms_bits
                    .store(ms.to_bits(), Ordering::Release);
            }
            "DM_VK_PRESENT_GRID" => {
                self.present_grid
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_PRESENT_PREWAIT" => {
                self.present_prewait
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_FG_GRID" => {
                self.fg_grid
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_ACQ_CPU_WAIT" => {
                self.acq_cpu_wait
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_SWAP_RB" => {
                self.swap_rb
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_PRESENT_QUEUE" => {
                self.present_queue
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_PRESENT_TRACE" => {
                let on = v.and_then(parse_c_bool).unwrap_or(false);
                self.present_trace.store(on, Ordering::Release);
                self.set_dbg_flag(PN_DBG_PRESENT_TRACE, on);
            }
            "DM_VK_PRESENT_BY_STORAGE" => {
                self.present_by_storage
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_PACE_PANEL" => {
                self.pace_panel
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }

            // ---- Device / GPU floor / Timeline live controls ----
            "DM_VK_HANG_S" => {
                let s = v.and_then(parse_c_f32).unwrap_or(6.0);
                self.hang_s_bits.store(s.to_bits(), Ordering::Release);
            }
            "DM_VK_HANG_EXIT" => {
                self.hang_exit
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_WATCHDOG" => {
                let s = v
                    .and_then(parse_c_f32)
                    .filter(|s| s.is_finite() && *s > 0.0)
                    .unwrap_or(0.0);
                self.watchdog_s_bits.store(s.to_bits(), Ordering::Release);
            }
            "DM_VK_TL_POLL" => {
                let on = v.and_then(parse_c_bool).unwrap_or(false);
                self.tl_poll.store(on, Ordering::Release);
                self.set_dbg_flag(PN_DBG_TL_POLL, on);
            }
            "DM_VK_DONE_LAST" => {
                let on = v.and_then(parse_c_bool).unwrap_or(false);
                self.done_last.store(on, Ordering::Release);
                self.set_dbg_flag(PN_DBG_DONE_LAST, on);
            }
            "DM_VK_UPLOAD_INFLIGHT_MB" => {
                let mb = v.and_then(parse_c_f32).unwrap_or(256.0);
                self.upload_inflight_mb_bits
                    .store(mb.to_bits(), Ordering::Release);
            }
            "DM_VK_GPU_FLOOR" => {
                let s = v.and_then(parse_c_i32).unwrap_or(100).clamp(0, 100);
                self.gpu_floor_pct.store(s, Ordering::Release);
            }
            "DM_VK_GPU_FLOOR_AUTO" => {
                self.gpu_floor_auto
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_GPU_FLOOR_VIA" => {
                let m = match v.map(|s| s.to_ascii_lowercase()).as_deref() {
                    None | Some("auto") => 0,
                    Some("kgsl") => 1,
                    Some("adpf") => 2,
                    _ => 3,
                };
                self.gpu_floor_via.store(m, Ordering::Release);
            }
            "DM_VK_GPU_FLOOR_ADPF" => {
                self.gpu_floor_adpf
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_GPU_FLOOR_PERIOD" => {
                let ms = v.and_then(parse_c_f32).unwrap_or(0.0);
                self.gpu_floor_period_ms_bits
                    .store(ms.to_bits(), Ordering::Release);
            }
            "DM_VK_GPU_FLOOR_HI" => {
                let ms = v.and_then(parse_c_f32).unwrap_or(-1.0);
                self.gpu_floor_hi_ms_bits
                    .store(ms.to_bits(), Ordering::Release);
            }
            "DM_VK_GPU_FLOOR_LO" => {
                let ms = v.and_then(parse_c_f32).unwrap_or(5.0);
                self.gpu_floor_lo_ms_bits
                    .store(ms.to_bits(), Ordering::Release);
            }
            "DM_VK_GPU_FLOOR_OVER" => {
                let ms = v.and_then(parse_c_f32).unwrap_or(0.5);
                self.gpu_floor_over_ms_bits
                    .store(ms.to_bits(), Ordering::Release);
            }
            "DM_VK_GPU_FLOOR_SMOOTH" => {
                self.gpu_floor_smooth
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_GPU_FLOOR_CPU_GUARD" => {
                self.gpu_floor_cpu_guard
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_GPU_FLOOR_LOG" => {
                let lv = v.and_then(parse_c_u32).unwrap_or(0);
                self.gpu_floor_log.store(lv, Ordering::Release);
                self.set_dbg_flag(PN_DBG_GPU_FLOOR_LOG, lv > 0);
            }
            "PN_GPU_FLOOR_BEAT" => {
                self.gpu_floor_beat
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "PN_GPU_FLOOR_BEAT_MS" => {
                self.gpu_floor_beat_ms
                    .store(v.and_then(parse_c_u32).unwrap_or(8), Ordering::Release);
            }

            // ---- PSO live controls ----
            "DM_VK_PCACHE_SAVE_S" => {
                self.pcache_save_s
                    .store(v.and_then(parse_c_u32).unwrap_or(20), Ordering::Release);
            }
            "DM_VK_PCACHE_SAVE_BIG_S" => {
                self.pcache_save_big_s
                    .store(v.and_then(parse_c_u32).unwrap_or(150), Ordering::Release);
            }
            "DM_VK_PREWARM_KEEP" => {
                self.prewarm_keep
                    .store(v.and_then(parse_c_u32).unwrap_or(16384), Ordering::Release);
            }
            "DM_VK_GPL_PROBE" => {
                let on = v.and_then(parse_c_bool).unwrap_or(false);
                self.gpl_probe.store(on, Ordering::Release);
                self.set_dbg_flag(PN_DBG_GPL_PROBE, on);
            }
            "DM_VK_GPL_GIVEUP" => {
                self.gpl_giveup
                    .store(v.and_then(parse_c_i32).unwrap_or(3), Ordering::Release);
            }
            "DM_VK_GPL_OPT" => {
                self.gpl_opt
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_PSO_SLOTS" => {
                self.pso_slots
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_PSO_PREFETCH" => {
                self.pso_prefetch
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
                self.pso_prefetch_mode
                    .store(v.and_then(parse_c_i32).unwrap_or(1), Ordering::Release);
            }
            "DM_VK_PSO_FIRST_ATLAS" => {
                self.pso_first_atlas
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_CS_ASYNC" => {
                self.cs_async
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_CS_ASYNC_RETYPE" => {
                self.cs_async_retype
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_PSO_ORDER" => {
                self.pso_order
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_SKIP_NDVE" => {
                self.skip_ndve
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_PUSH_DESC" => {
                self.push_desc
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }

            // ---- Draw live controls ----
            "DM_VK_DRAW" => {
                let mut m = v.and_then(parse_c_i32).unwrap_or(-1);
                if m > 0 {
                    m = 1;
                }
                self.draw_mode.store(m, Ordering::Release);
            }
            "DM_VK_TBUF_STATIC" => {
                self.tbuf_static
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_PROF" => {
                let on = v.and_then(parse_c_bool).unwrap_or(false);
                self.prof.store(on, Ordering::Release);
                self.set_dbg_flag(PN_DBG_PROF, on);
            }
            "DM_VK_PACE_LOG" => {
                self.pace_log_ms
                    .store(v.and_then(parse_c_i32).unwrap_or(5000), Ordering::Release);
            }
            "DM_VK_PACE_PROF" => {
                self.pace_prof
                    .store(v.and_then(parse_c_i32).unwrap_or(16), Ordering::Release);
            }
            "DM_VK_DYN_FILTER" => {
                self.dyn_filter
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_PASS_KEEP" => {
                self.pass_keep
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_VB_FILTER" => {
                self.vb_filter
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_VIN_SKIP" => {
                self.vin_skip
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_VATTR_CLEAR" => {
                self.vattr_clear
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_UB_DEFER" => {
                self.ub_defer
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_UB_DEFER_OUTSIDE" => {
                self.ub_defer_outside
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_BC_RT" => {
                self.bc_rt
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_RP_AREA" => {
                self.rp_area
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_LRZ_TOUCH" => {
                self.lrz_touch
                    .store(v.and_then(parse_c_u32).unwrap_or(0), Ordering::Release);
            }
            "DM_VK_DS_PASS" => {
                self.ds_pass
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_BAR_KEEP" => {
                self.bar_keep
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_RD_GW" => {
                self.rd_gw
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_DRV_MEMO" => {
                self.drv_memo
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_DRV_STAMP" => {
                self.drv_stamp
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_BIND_REUSE" => {
                self.bind_reuse
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_INSTANCE" => {
                self.instance_coalesce
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_TBUF" => {
                self.tbuf_mode
                    .store(v.and_then(parse_c_i32).unwrap_or(1), Ordering::Release);
            }
            "DM_VK_TBUF_GW" => {
                self.tbuf_gw
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_TBUF_COPY" => {
                self.tbuf_copy
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_TBUF_HOT" => {
                let kb = v.and_then(parse_c_f32).unwrap_or(1.0);
                self.tbuf_hot_kb_bits.store(kb.to_bits(), Ordering::Release);
            }
            "DM_VK_TBUF_LOG" => {
                let n = v.and_then(parse_c_i32).unwrap_or(0);
                self.tbuf_log_lines.store(n, Ordering::Release);
                self.set_dbg_flag(PN_DBG_TBUF_LOG, n > 0);
            }
            "DM_VK_SB_GW" => {
                self.sb_gw
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_TEXU_ELEM" => {
                self.texu_elem
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_CS_IMG_ALIAS" => {
                self.cs_img_alias
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_PUSH_DELTA" => {
                self.push_delta
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_RGBA8UI_PLAIN" => {
                self.rgba8ui_plain
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_DS_CLEAR_PASS" => {
                self.ds_clear_pass
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_SCRATCH_DEPTH" => {
                self.scratch_depth
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_TBUF_KEEP_PASS" => {
                self.tbuf_keep_pass
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_TABLE_PREMAKE" => {
                self.table_premake
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_VEGETATION" => {
                self.vegetation
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_ARM_RES_ATOMIC" => {
                self.arm_res_atomic
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_MESH_PREPASS_SKIP" => {
                self.mesh_prepass_skip
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_MESH_PREPASS_DEPTH" => {
                self.mesh_prepass_depth
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_MESH_PREPASS_SIDE" => {
                self.mesh_prepass_side
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_MDI_GPU" => {
                self.mdi_gpu
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_DLOOP_KEEP" => {
                self.dloop_keep
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_DEPTH_FEEDBACK_SPLIT" => {
                self.depth_feedback_split
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_BLEND_COPY" => {
                self.blend_copy
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_OQ_SYSMEM" => {
                self.oq_sysmem
                    .store(v.and_then(parse_c_u32).unwrap_or(0), Ordering::Release);
            }
            "DM_VK_IMG_RETYPE" => {
                self.img_retype
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_IMG_FLOAT" => {
                self.img_float
                    .store(v.and_then(parse_c_u32).unwrap_or(2), Ordering::Release);
            }
            "DM_VK_DISPATCH_LOG" => {
                let on = v.and_then(parse_c_bool).unwrap_or(false);
                self.dispatch_log.store(on, Ordering::Release);
                self.set_dbg_flag(PN_DBG_DISPATCH_LOG, on);
            }
            "DM_VK_DISPATCH_ORDER" => {
                self.dispatch_order
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_SAMP_LOG" => {
                let on = v.and_then(parse_c_bool).unwrap_or(false);
                self.samp_log.store(on, Ordering::Release);
                self.set_dbg_flag(PN_DBG_SAMP_LOG, on);
            }
            "DM_VK_SHADER_STATS" => {
                let on = v.and_then(parse_c_bool).unwrap_or(false);
                self.shader_stats.store(on, Ordering::Release);
                self.set_dbg_flag(PN_DBG_SHADER_STATS, on);
            }
            "DM_VK_SB_WATCH" => {
                let on = v.and_then(parse_c_bool).unwrap_or(false);
                self.sb_watch.store(on, Ordering::Release);
                self.set_dbg_flag(PN_DBG_SB_WATCH, on);
            }
            "DM_VK_XP_TS" => {
                let mask = v.and_then(parse_c_u32).unwrap_or(0);
                self.xp_ts_mask.store(mask, Ordering::Release);
                self.set_dbg_flag(PN_DBG_XP_TS, mask != 0);
            }
            "DM_VK_LOG_FROM" => {
                self.log_from_frame.store(
                    v.and_then(parse_c_u32).unwrap_or(0) as u64,
                    Ordering::Release,
                );
            }
            "DM_VK_LOG_LINES" => {
                self.log_lines_limit
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_RT_LOG" => {
                let (w, h) = v
                    .and_then(|s| s.split_once('x').or_else(|| s.split_once('X')))
                    .and_then(|(a, b)| {
                        Some((a.trim().parse::<u32>().ok()?, b.trim().parse::<u32>().ok()?))
                    })
                    .unwrap_or((0, 0));
                self.rt_log_w.store(w, Ordering::Release);
                self.rt_log_h.store(h, Ordering::Release);
                self.set_dbg_flag(PN_DBG_RT_LOG, w > 0 && h > 0);
            }
            "DM_VK_RT_LOG_LINES" => {
                self.rt_log_lines
                    .store(v.and_then(parse_c_i32).unwrap_or(400), Ordering::Release);
            }
            "DM_VK_RANGE_WATCH_FRAMES" => {
                self.range_watch_frames
                    .store(v.and_then(parse_c_u32).unwrap_or(3), Ordering::Release);
            }
            "DM_VK_BISECT" => {
                let parsed = v.and_then(|s| {
                    let mut parts = s.split(':');
                    let st = parts.next()?.trim().parse::<i32>().ok()?;
                    let mask =
                        u64::from_str_radix(parts.next()?.trim().trim_start_matches("0x"), 16)
                            .ok()?;
                    let val_hex =
                        u64::from_str_radix(parts.next()?.trim().trim_start_matches("0x"), 16)
                            .ok()?;
                    if (0..8).contains(&st) {
                        Some((st, mask, val_hex))
                    } else {
                        None
                    }
                });
                match parsed {
                    Some((st, mask, val_hex)) => {
                        self.bisect_mask.store(mask, Ordering::Release);
                        self.bisect_val.store(val_hex, Ordering::Release);
                        self.bisect_stage.store(st, Ordering::Release);
                        self.set_dbg_flag(PN_DBG_BISECT, true);
                    }
                    None => {
                        self.bisect_stage.store(-1, Ordering::Release);
                        self.bisect_mask.store(0, Ordering::Release);
                        self.bisect_val.store(0, Ordering::Release);
                        self.set_dbg_flag(PN_DBG_BISECT, false);
                    }
                }
            }
            "DM_VK_DISPATCH_SKIP" => match v.and_then(parse_dispatch_skip) {
                Some((from, to)) => {
                    self.dispatch_skip_from.store(from, Ordering::Release);
                    self.dispatch_skip_to.store(to, Ordering::Release);
                    self.dispatch_skip_active.store(true, Ordering::Release);
                    self.set_dbg_flag(PN_DBG_DISPATCH_SKIP, true);
                }
                None => {
                    self.dispatch_skip_active.store(false, Ordering::Release);
                    self.dispatch_skip_from.store(0, Ordering::Release);
                    self.dispatch_skip_to.store(u64::MAX, Ordering::Release);
                    self.set_dbg_flag(PN_DBG_DISPATCH_SKIP, false);
                }
            },
            "DM_VK_SKIP_FS" => {
                let mut keys = [0u64; 8];
                let count = v.map_or(0, |s| parse_hex_list(s, &mut keys));
                for (i, k) in keys.iter().enumerate() {
                    self.skip_fs_keys[i].store(*k, Ordering::Release);
                }
                self.skip_fs_count.store(count as u32, Ordering::Release);
                self.set_dbg_flag(PN_DBG_SKIP_FS, count > 0);
            }

            // ---- Tex live controls ----
            "DM_VK_BAR_SCOPED" => {
                self.bar_scoped
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_TEX_FOLLOW" => {
                self.tex_follow_mode
                    .store(v.and_then(parse_c_u32).unwrap_or(1), Ordering::Release);
            }
            "DM_VK_SPARSE_RES" => {
                let res_mb = v.and_then(|s| parse_opt_f32(s, "res_mb")).unwrap_or(32.0);
                let dense_mb = v
                    .and_then(|s| parse_opt_f32(s, "dense_mb"))
                    .unwrap_or(128.0);
                self.sparse_res_mb_bits
                    .store(res_mb.to_bits(), Ordering::Release);
                self.sparse_dense_mb_bits
                    .store(dense_mb.to_bits(), Ordering::Release);
            }
            "DM_VK_UBWC" => {
                self.ubwc
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_ZSHARE" => {
                self.zshare
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_ZSHARE_MAX_MB" => {
                let mb = v.and_then(parse_c_f32).unwrap_or(-1.0);
                self.zshare_max_mb_bits
                    .store(mb.to_bits(), Ordering::Release);
            }
            "DM_VK_BIGIMG_MB" => {
                let mb = v.and_then(parse_c_f32).unwrap_or(64.0);
                self.bigimg_mb_bits.store(mb.to_bits(), Ordering::Release);
            }
            "DM_VK_TEX_TRACK" => {
                self.tex_track
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_BANDS" => {
                self.bands
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_TEX_SOFT" => {
                self.tex_soft
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_TEX_SOFT_LEVELS" => {
                let lv = v.and_then(parse_c_u32).unwrap_or(1).clamp(1, 3);
                self.tex_soft_levels.store(lv, Ordering::Release);
            }
            "DM_VK_IMG_RESERVE_MB" => {
                self.img_reserve_mb
                    .store(v.and_then(parse_c_u32).unwrap_or(0), Ordering::Release);
            }
            "DM_VK_IMG_PSI" => {
                let on = v.and_then(parse_c_bool).unwrap_or(true);
                let hold = v.and_then(|s| parse_opt_f32(s, "hold")).unwrap_or(10.0);
                let ease = v.and_then(|s| parse_opt_f32(s, "ease")).unwrap_or(3.0);
                let shrink = v.and_then(|s| parse_opt_f32(s, "shrink")).unwrap_or(25.0);
                self.img_psi_enabled.store(on, Ordering::Release);
                self.img_psi_hold_bits
                    .store(hold.to_bits(), Ordering::Release);
                self.img_psi_ease_bits
                    .store(ease.to_bits(), Ordering::Release);
                self.img_psi_shrink_bits
                    .store(shrink.to_bits(), Ordering::Release);
            }
            "DM_VK_IMG_GPU_ONCE" => {
                self.img_gpu_once
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_REUP_SAME" => {
                self.reup_same.store(
                    v.and_then(parse_c_bool).map_or(-1, i32::from),
                    Ordering::Release,
                );
            }
            "DM_VK_UPLOAD_FINITE" => {
                self.upload_finite.store(
                    v.and_then(parse_c_bool).map_or(-1, i32::from),
                    Ordering::Release,
                );
            }
            "DM_VK_REUP_LOG" => {
                self.reup_log_ms
                    .store(v.and_then(parse_c_i32).unwrap_or(0), Ordering::Release);
            }
            "DM_VK_TS_GAIN" => {
                self.ts_gain_pct.store(
                    v.and_then(parse_c_u32).unwrap_or(100).clamp(10, 400),
                    Ordering::Release,
                );
            }
            "DM_VK_CUBE_EVERY" => {
                self.cube_every.store(
                    v.and_then(parse_c_u32).unwrap_or(1).max(1),
                    Ordering::Release,
                );
            }
            "DM_VK_PSO_MISS_BUDGET_MS" => {
                self.pso_miss_budget_ms.store(
                    v.and_then(parse_c_i32).map_or(-1, |x| x.max(-1)),
                    Ordering::Release,
                );
            }
            "DM_VK_READBACK_LOG" => {
                self.readback_log
                    .store(v.and_then(parse_c_i32).unwrap_or(0), Ordering::Release);
            }
            "DM_NVN_OVERLAP_STATS" => {
                self.nvn_overlap_stats
                    .store(v.and_then(parse_c_i32).unwrap_or(0), Ordering::Release);
            }
            "DM_VK_TF_PASS" => {
                self.tf_pass
                    .store(v.and_then(parse_c_i32).unwrap_or(1), Ordering::Release);
            }
            "DM_NVN_TAIL_RELEASE" => {
                self.nvn_tail_release
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_NVN_RECORD_TWIN" => {
                self.nvn_record_twin
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_GAR_MEMO" => {
                self.gar_memo
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_DEPTH_OFF_OP" => {
                self.depth_off_op
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_DEPTH_EQ_RELAX" => {
                self.depth_eq_relax
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_RG_SHADOW" => {
                self.rg_shadow
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_MEM_SHADOW" => {
                self.mem_shadow
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_VMIRROR" => {
                self.vmirror
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_UPLOAD_MT_BCN" => {
                self.upload_mt_bcn
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_MEM_LIFETIME" => {
                self.mem_lifetime
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_RG_RULES" => {
                self.rg_rules
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_MEMLOG" => {
                let secs = v.and_then(|s| parse_opt_f32(s, "img")).unwrap_or(0.0);
                self.memlog_img_s_bits
                    .store(secs.to_bits(), Ordering::Release);
                self.set_dbg_flag(PN_DBG_MEMLOG_IMG, secs > 0.0);
            }
            "DM_VK_IMG_LIMIT_MB" => {
                self.img_limit_mb
                    .store(v.and_then(parse_c_u32).unwrap_or(0), Ordering::Release);
            }
            "DM_VK_PRUNE_MS" => {
                self.prune_ms
                    .store(v.and_then(parse_c_u32).unwrap_or(0), Ordering::Release);
            }
            "DM_VK_EAGER_TEX" => {
                let on = v.and_then(parse_c_bool).unwrap_or(false);
                self.eager_tex.store(on, Ordering::Release);
                self.set_dbg_flag(PN_DBG_EAGER_TEX, on);
            }
            "DM_VK_UPLOAD_MT" => {
                self.upload_mt
                    .store(v.and_then(parse_c_i32).unwrap_or(3), Ordering::Release);
            }
            "DM_VK_UPLOAD_MT_MIN" => {
                self.upload_mt_min.store(
                    v.and_then(parse_c_u32).unwrap_or(256 << 10),
                    Ordering::Release,
                );
            }
            "DM_VK_ASTC_KEEP_MB" => {
                self.astc_keep_mb
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_NANSCAN_DUMP" => {
                let active = v.is_some();
                let (fmt, w) = v
                    .map(|s| {
                        let clean = s.trim();
                        let no_prefix = clean
                            .strip_prefix("0x")
                            .or_else(|| clean.strip_prefix("0X"))
                            .unwrap_or(clean);
                        let (fmt_s, w_s) = no_prefix
                            .split_once('x')
                            .or_else(|| no_prefix.split_once('X'))
                            .unwrap_or((no_prefix, ""));
                        let fmt = u32::from_str_radix(fmt_s.trim(), 16).unwrap_or(0);
                        let w = parse_u32_clamped_zero(w_s).unwrap_or(0);
                        (fmt, w)
                    })
                    .unwrap_or((0, 0));
                self.nanscan_dump_fmt.store(fmt, Ordering::Release);
                self.nanscan_dump_w.store(w, Ordering::Release);
                self.nanscan_dump_active.store(active, Ordering::Release);
                self.set_dbg_flag(PN_DBG_NANSCAN_DUMP, active);
            }
            "DM_VK_IMG_DEAD" => {
                self.img_dead
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_B2T_MIRROR" => {
                self.b2t_mirror
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_TILED_WB" => {
                self.tiled_wb
                    .store(v.and_then(parse_c_i32).unwrap_or(1), Ordering::Release);
            }
            "DM_VK_CUBE_VIEW_FIX" => {
                self.cube_view_fix
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_IMG_UPGRADE" => {
                self.img_upgrade
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_VIEW_RELIST" => {
                self.view_relist
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_VIEW_LEARN" => {
                self.view_learn
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_TEX_MEMO" => {
                self.tex_memo
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_RAW32" => {
                self.raw32
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_POOL_SLOT_BIND" => {
                let on = v.and_then(parse_c_bool).unwrap_or(false);
                self.pool_slot_bind.store(on, Ordering::Release);
                self.set_dbg_flag(PN_DBG_POOL_SLOT_BIND, on);
            }
            "DM_VK_GW_SORT_KEEP" => {
                self.gw_sort_keep
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_ROWS" => {
                self.rows
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_DRAW_SKIP_KEY" => {
                self.set_dbg_flag(PN_DBG_DRAW_SKIP_KEY, v.is_some());
            }
            "DM_VK_BIND_LOG" => {
                self.set_dbg_flag(PN_DBG_BIND_LOG, v.is_some());
            }
            "DM_VK_DISPATCH_SKIP_KEY" => {
                self.set_dbg_flag(PN_DBG_DISPATCH_SKIP_KEY, v.is_some());
            }
            "DM_VK_TEX_STATS_TABLE" => {
                self.set_dbg_flag(PN_DBG_TEX_STATS_TABLE, v.is_some());
            }
            "DM_VK_STATS" => {
                self.vk_stats
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_OQ_SPLIT_PASS" => {
                self.oq_split_pass
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_REPLAY_NICE" => {
                let want = v.and_then(parse_c_i32).unwrap_or(-8);
                let nice = if !(-20..=19).contains(&want) {
                    -8
                } else {
                    want
                };
                self.replay_nice.store(nice, Ordering::Release);
            }
            "DM_VK_CHUNK" => {
                self.chunk_draws
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_CHUNK_PASS" => {
                self.chunk_pass_draws
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_CHUNK_FIRST" => {
                self.chunk_first_draws
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_PARTLOG" => {
                let on = v.and_then(parse_c_bool).unwrap_or(false);
                self.partlog.store(on, Ordering::Release);
                self.set_dbg_flag(PN_DBG_PARTLOG, on);
            }
            "DM_VK_SYNCLOG" => {
                let n = v.and_then(parse_c_i32).unwrap_or(0);
                self.synclog.store(n, Ordering::Release);
                self.set_dbg_flag(PN_DBG_SYNCLOG, n > 0);
            }
            "DM_VK_PASS_CLEARS" => {
                self.pass_clears
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_RC_QUERY_MEM" => {
                self.rc_query_mem
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_MESH_EMU_MB" => {
                self.mesh_emu_mb
                    .store(v.and_then(parse_c_u32).unwrap_or(256), Ordering::Release);
            }
            "DM_VK_MESH_EMU_BAR" => {
                self.mesh_emu_bar
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_MEMU_ARG_ALIGN" => {
                self.memu_arg_align
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_ENC" => {
                self.enc_enabled
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_ENC_BATCH" => {
                let bt = v.and_then(parse_c_i32).unwrap_or(4096).clamp(0, 1 << 20) as u32;
                self.enc_batch.store(bt, Ordering::Release);
            }
            "DM_VK_ENC_SPIN" => {
                let us = v.and_then(parse_c_i32).unwrap_or(200).clamp(0, 100_000) as u32;
                self.enc_spin_us.store(us, Ordering::Release);
            }
            "DM_VK_ENC_TAIL" => {
                let tb = v.and_then(parse_c_i32).unwrap_or(16384).clamp(0, 1 << 20) as u32;
                self.enc_tail_every.store(tb, Ordering::Release);
            }
            "DM_VK_ENC_THREADS" => {
                let n = v.and_then(parse_c_i32).unwrap_or(0).clamp(0, 2) as u32;
                self.enc_threads.store(n, Ordering::Release);
            }
            "DM_VK_BAR_NARROW" => {
                self.bar_narrow
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_GPUPROF" => {
                let every = v.and_then(parse_c_i32).unwrap_or(0);
                self.gpuprof_every.store(every, Ordering::Release);
                self.set_dbg_flag(PN_DBG_GPUPROF, every > 0);
            }
            "DM_VK_GPUPROF_LIST" => {
                let on = v.and_then(parse_c_bool).unwrap_or(false);
                self.gpuprof_list.store(on, Ordering::Release);
                self.set_dbg_flag(PN_DBG_GPUPROF_LIST, on);
            }
            "DM_VK_GPUPROF_SPLIT" => {
                self.gpuprof_split.store(
                    v.and_then(parse_c_i32).unwrap_or(0).max(0),
                    Ordering::Release,
                );
            }
            "DM_VK_PLACE_JOIN_MB" => {
                let mb = v
                    .and_then(parse_c_i32)
                    .map(|m| if m < 0 { -1 } else { m.min(2048) })
                    .unwrap_or(-1);
                self.place_join_mb.store(mb, Ordering::Release);
            }
            "DM_VK_COALESCE_PCT" => {
                self.coalesce_pct
                    .store(v.and_then(parse_c_i32).unwrap_or(40), Ordering::Release);
            }
            "DM_VK_MAPS" => {
                self.maps_mode
                    .store(v.and_then(parse_c_i32).unwrap_or(1), Ordering::Release);
                let cache = v
                    .and_then(|s| parse_opt_f32(s, "cache"))
                    .is_none_or(|c| c != 0.0);
                self.maps_cache.store(cache, Ordering::Release);
            }
            "DM_VK_MAPS_HIST" => {
                self.maps_hist_pct
                    .store(v.and_then(parse_c_i32).unwrap_or(40), Ordering::Release);
            }
            "DM_VK_MAPS_BUDGET" => {
                self.maps_budget_pct
                    .store(v.and_then(parse_c_i32).unwrap_or(75), Ordering::Release);
            }
            "DM_VK_UNPLACE_REMAP" => {
                self.unplace_remap
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_IMGMEM" => {
                self.imgmem
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_TEX_STATS" => {
                let mut keys = [0u64; 8];
                let count = v.map(|s| parse_hex_list(s, &mut keys)).unwrap_or(0);
                for (slot, val) in self.tex_stats_keys.iter().zip(keys.iter()) {
                    slot.store(*val, Ordering::Release);
                }
                self.tex_stats_count.store(count as u32, Ordering::Release);
                self.set_dbg_flag(PN_DBG_TEX_STATS, count > 0);
            }
            "DM_VK_TEX_STATS_LINES" => {
                self.tex_stats_lines
                    .store(v.and_then(parse_c_i32).unwrap_or(200), Ordering::Release);
            }
            "DM_VK_TEX_STATS_DRAWS" => {
                self.tex_stats_draws
                    .store(v.and_then(parse_c_u32).unwrap_or(1), Ordering::Release);
            }
            "DM_VK_FORCE_NO_NULL_DESC" => {
                self.force_no_null_desc
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_LSFG_DUMP" => {
                let n = v.and_then(parse_c_i32).unwrap_or(0);
                self.lsfg_dump.store(n, Ordering::Release);
                self.set_dbg_flag(PN_DBG_LSFG_DUMP, n > 0);
            }
            "DM_VK_FG_REFRESH_CAP" => {
                self.fg_refresh_cap
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_ADPF_GPU" => {
                self.adpf_gpu
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_UB_STATS" => {
                self.ub_stats_ms
                    .store(v.and_then(parse_c_i32).unwrap_or(0), Ordering::Release);
            }
            "DM_VK_UBM_HASH" => {
                self.ubm_hash
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_BG_TRIM" => {
                self.bg_trim
                    .store(v.and_then(parse_c_bool).unwrap_or(true), Ordering::Release);
            }
            "DM_VK_IMG_COLD" => {
                self.img_cold
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_IMG_IDLE_WB" => {
                self.img_idle_wb
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_VPOOL_SPILL" => {
                self.vpool_spill
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_TEX_WRITE_OWNED" => {
                self.tex_write_owned
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_DRAW_TEXTURE" => {
                self.draw_texture
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_UB_SLOT_MEMO" => {
                self.ub_slot_memo
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_ENC_BINDS" => {
                self.enc_binds
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_UB_ROUND" => {
                self.ub_round
                    .store(v.and_then(parse_c_bool).unwrap_or(false), Ordering::Release);
            }
            "DM_VK_UB_INC" => {
                self.ub_inc.store(
                    v.and_then(parse_c_bool).map_or(-1, i32::from),
                    Ordering::Release,
                );
            }
            "DM_VK_ADPF_SPAN" => {
                let pct = v
                    .and_then(parse_c_i32)
                    .map(|p| if p < 0 { -1 } else { p.clamp(0, 100) })
                    .unwrap_or(-1);
                self.adpf_span_pct.store(pct, Ordering::Release);
            }
            "DM_VK_AFF_REPLAY" => {
                self.aff_replay
                    .store(v.and_then(parse_c_u32).unwrap_or(0), Ordering::Release);
            }
            "DM_VK_AFF_ALL" => {
                self.aff_all
                    .store(v.and_then(parse_c_u32).unwrap_or(0), Ordering::Release);
            }
            "DM_VK_FSR3_WAVE" => {
                let wave = v
                    .and_then(parse_c_i32)
                    .map(|i| i32::from(i != 0))
                    .unwrap_or(-1);
                self.fsr3_wave.store(wave, Ordering::Release);
            }
            "DM_VK_FSR3_OUT" => {
                let (w, h) = v
                    .and_then(|s| s.split_once('x').or_else(|| s.split_once('X')))
                    .and_then(|(a, b)| {
                        let w = a.trim().parse::<u32>().ok()?;
                        let h = b.trim().parse::<u32>().ok()?;
                        Some((w, h))
                    })
                    .unwrap_or((0, 0));
                self.fsr3_out_w.store(w, Ordering::Release);
                self.fsr3_out_h.store(h, Ordering::Release);
            }
            "DM_VK_UPSCALE_DEBUG" => {
                let opt_i = |opt, def| {
                    v.and_then(|s| parse_opt_f32(s, opt))
                        .map(|f| f as i32)
                        .unwrap_or(def)
                };
                self.upscale_debug_jx
                    .store(opt_i("jx", 1), Ordering::Release);
                self.upscale_debug_jy
                    .store(opt_i("jy", 1), Ordering::Release);
                self.upscale_debug_mx
                    .store(opt_i("mx", 1), Ordering::Release);
                self.upscale_debug_my
                    .store(opt_i("my", 1), Ordering::Release);
                self.upscale_debug_mv
                    .store(opt_i("mv", 1), Ordering::Release);
                self.upscale_debug_unjitter
                    .store(opt_i("unjitter", 1), Ordering::Release);
                self.upscale_debug_reset
                    .store(opt_i("reset", 0), Ordering::Release);
            }
            "DM_VK_GSR2_TUNE" => {
                self.gsr2_tune
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_SHADOW_CACHED" => {
                self.shadow_cached
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_DIRTY_CHUNK" => {
                self.dirty_chunk
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_GW_ROWS" => {
                self.gw_rows
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_AHB_ALIAS" => {
                self.ahb_alias
                    .store(v.and_then(parse_c_i32).unwrap_or(-1), Ordering::Release);
            }
            "DM_VK_GSR2_OVR" => {
                let opt_bits = |opt, def: f32| {
                    v.and_then(|s| parse_opt_f32(s, opt))
                        .unwrap_or(def)
                        .to_bits()
                };
                self.gsr2_ovr_vrej_bits
                    .store(opt_bits("vrej", f32::NAN), Ordering::Release);
                self.gsr2_ovr_vlo_bits
                    .store(opt_bits("vlo", f32::NAN), Ordering::Release);
                self.gsr2_ovr_vk_bits
                    .store(opt_bits("vk", f32::NAN), Ordering::Release);
                self.gsr2_ovr_sfcap_bits
                    .store(opt_bits("sfcap", f32::NAN), Ordering::Release);
                self.gsr2_ovr_mvnear_bits
                    .store(opt_bits("mvnear", f32::NAN), Ordering::Release);
                self.gsr2_ovr_boxmotw_bits
                    .store(opt_bits("boxmotw", f32::NAN), Ordering::Release);
                self.gsr2_ovr_bsmov_bits
                    .store(opt_bits("bsmov", f32::NAN), Ordering::Release);
                self.gsr2_ovr_kfov_bits
                    .store(opt_bits("kfov", 1.0), Ordering::Release);
                self.gsr2_ovr_minlerp_bits
                    .store(opt_bits("minlerp", 0.3), Ordering::Release);
                self.gsr2_ovr_hmin_bits
                    .store(opt_bits("hmin", 0.1), Ordering::Release);
            }
            _ => return false,
        }
        true
    }

    /// Synchronizes all live controls from an environment lookup closure without mutating process env.
    pub fn apply_env_with<F>(&self, get: F)
    where
        F: Fn(&str) -> Option<String>,
    {
        for &key in ALL_LIVE_KEYS {
            let val = get(key);
            self.apply_kv(key, val.as_deref());
        }
    }

    /// Constructs a `PnLiveControls` populated from an environment lookup closure.
    pub fn from_env_with<F>(get: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let ctl = Self::new();
        ctl.apply_env_with(get);
        ctl
    }
}

impl Default for PnLiveControls {
    fn default() -> Self {
        Self::new()
    }
}

/// Complete list of all live-mutable environment keys synced into `PnLiveControls`.
pub const ALL_LIVE_KEYS: &[&str] = &[
    "DM_LSFG",
    "DM_LSFG_MULT",
    "DM_LSFG_TARGET",
    "DM_LSFG_FLOW",
    "DM_LSFG_MIN_FPS",
    "DM_VK_FSR",
    "DM_VK_FSR_SHARP",
    "DM_VK_FSR3_SHARP",
    "DM_VK_NDSR",
    "DM_VK_NDSR_SHARP",
    "DM_VK_NDSR_INPUT",
    "DM_VK_GSR2_CLARITY",
    "DM_VK_DLSS",
    "DM_VK_DLSS_SHARP",
    "DM_VK_PRESENT_NEAREST",
    "DM_VK_PRESENT_SGSR",
    "DM_VK_CRT",
    "DM_VK_CRT_LINES",
    "DM_VK_OVERLAY",
    "DM_VK_STRETCH",
    "DM_VK_PICTURE_SIZE",
    "DM_VK_PICTURE_ASPECT",
    "DM_VK_PRETRANSFORM",
    "DM_VK_PRESENT_DEADLINE",
    "DM_DRS",
    "DM_DYNAMIC_RESOLUTION",
    "DM_OPMODE",
    "DM_RUMBLE",
    "DM_RUMBLE_GAIN",
    "DM_PAD_DEADZONE",
    "DM_PAD_ANTI_DEADZONE",
    "DM_PAD_LABELLED",
    "DM_MOTION",
    "DM_PAD_MOTION",
    "DM_MOTION_SENS",
    "DM_LSFG_GEN_PREWAIT",
    "DM_VK_FRAME_RATE",
    "DM_VK_FRAME_RATE_HOLD",
    "DM_VK_PRESENT_GATE_WAIT",
    "DM_VK_PRESENT_GRID",
    "DM_VK_FG_GRID",
    "DM_VK_PRESENT_PREWAIT",
    "DM_VK_ACQ_CPU_WAIT",
    "DM_VK_PRESENT_QUEUE",
    "DM_VK_SWAP_RB",
    "DM_VK_PRESENT_TRACE",
    "DM_VK_PRESENT_BY_STORAGE",
    "DM_VK_PACE_PANEL",
    "DM_VK_HANG_S",
    "DM_VK_HANG_EXIT",
    "DM_VK_WATCHDOG",
    "DM_VK_TL_POLL",
    "DM_VK_DONE_LAST",
    "DM_VK_UPLOAD_INFLIGHT_MB",
    "DM_VK_GPU_FLOOR",
    "DM_VK_GPU_FLOOR_AUTO",
    "DM_VK_GPU_FLOOR_VIA",
    "DM_VK_GPU_FLOOR_ADPF",
    "DM_VK_GPU_FLOOR_PERIOD",
    "DM_VK_GPU_FLOOR_HI",
    "DM_VK_GPU_FLOOR_LO",
    "DM_VK_GPU_FLOOR_OVER",
    "DM_VK_GPU_FLOOR_SMOOTH",
    "DM_VK_GPU_FLOOR_CPU_GUARD",
    "DM_VK_GPU_FLOOR_LOG",
    "PN_GPU_FLOOR_BEAT",
    "PN_GPU_FLOOR_BEAT_MS",
    "DM_VK_PCACHE_SAVE_S",
    "DM_VK_PCACHE_SAVE_BIG_S",
    "DM_VK_PREWARM_KEEP",
    "DM_VK_GPL_PROBE",
    "DM_VK_GPL_GIVEUP",
    "DM_VK_GPL_OPT",
    "DM_VK_PSO_SLOTS",
    "DM_VK_PSO_PREFETCH",
    "DM_VK_PSO_FIRST_ATLAS",
    "DM_VK_CS_ASYNC",
    "DM_VK_CS_ASYNC_RETYPE",
    "DM_VK_PSO_ORDER",
    "DM_VK_SKIP_NDVE",
    "DM_VK_PUSH_DESC",
    "DM_VK_DRAW",
    "DM_VK_DRAW_TEXTURE",
    "DM_VK_UB_SLOT_MEMO",
    "DM_VK_ENC_BINDS",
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
    "DM_VK_BC_RT",
    "DM_VK_RP_AREA",
    "DM_VK_LRZ_TOUCH",
    "DM_VK_DS_PASS",
    "DM_VK_BAR_KEEP",
    "DM_VK_RD_GW",
    "DM_VK_DRV_MEMO",
    "DM_VK_DRV_STAMP",
    "DM_VK_BIND_REUSE",
    "DM_VK_INSTANCE",
    "DM_VK_TBUF",
    "DM_VK_TBUF_GW",
    "DM_VK_TBUF_COPY",
    "DM_VK_TBUF_HOT",
    "DM_VK_TBUF_LOG",
    "DM_VK_SB_GW",
    "DM_VK_TEXU_ELEM",
    "DM_VK_CS_IMG_ALIAS",
    "DM_VK_PUSH_DELTA",
    "DM_VK_DS_CLEAR_PASS",
    "DM_VK_SCRATCH_DEPTH",
    "DM_VK_TABLE_PREMAKE",
    "DM_VK_TBUF_KEEP_PASS",
    "DM_VK_VEGETATION",
    "DM_VK_ARM_RES_ATOMIC",
    "DM_VK_MESH_PREPASS_SKIP",
    "DM_VK_MESH_PREPASS_DEPTH",
    "DM_VK_MESH_PREPASS_SIDE",
    "DM_VK_MDI_GPU",
    "DM_VK_DLOOP_KEEP",
    "DM_VK_DEPTH_FEEDBACK_SPLIT",
    "DM_VK_BLEND_COPY",
    "DM_VK_OQ_SYSMEM",
    "DM_VK_IMG_RETYPE",
    "DM_VK_IMG_FLOAT",
    "DM_VK_DISPATCH_LOG",
    "DM_VK_DISPATCH_ORDER",
    "DM_VK_SAMP_LOG",
    "DM_VK_SHADER_STATS",
    "DM_VK_SB_WATCH",
    "DM_VK_XP_TS",
    "DM_VK_LOG_FROM",
    "DM_VK_LOG_LINES",
    "DM_VK_RT_LOG",
    "DM_VK_RT_LOG_LINES",
    "DM_VK_RANGE_WATCH_FRAMES",
    "DM_VK_BISECT",
    "DM_VK_DISPATCH_SKIP",
    "DM_VK_SKIP_FS",
    "DM_VK_BAR_SCOPED",
    "DM_VK_TEX_FOLLOW",
    "DM_VK_SPARSE_RES",
    "DM_VK_UBWC",
    "DM_VK_RGBA8UI_PLAIN",
    "DM_VK_ZSHARE",
    "DM_VK_ZSHARE_MAX_MB",
    "DM_VK_BIGIMG_MB",
    "DM_VK_TEX_TRACK",
    "DM_VK_BANDS",
    "DM_VK_TEX_SOFT",
    "DM_VK_TEX_SOFT_LEVELS",
    "DM_VK_IMG_RESERVE_MB",
    "DM_VK_IMG_PSI",
    "DM_VK_IMG_GPU_ONCE",
    "DM_VK_MEMLOG",
    "DM_VK_IMG_LIMIT_MB",
    "DM_VK_PRUNE_MS",
    "DM_VK_EAGER_TEX",
    "DM_VK_UPLOAD_MT",
    "DM_VK_UPLOAD_MT_MIN",
    "DM_VK_ASTC_KEEP_MB",
    "DM_VK_NANSCAN_DUMP",
    "DM_VK_IMG_DEAD",
    "DM_VK_B2T_MIRROR",
    "DM_VK_TILED_WB",
    "DM_VK_CUBE_VIEW_FIX",
    "DM_VK_IMG_UPGRADE",
    "DM_VK_VIEW_RELIST",
    "DM_VK_VIEW_LEARN",
    "DM_VK_TEX_MEMO",
    "DM_VK_RAW32",
    "DM_VK_POOL_SLOT_BIND",
    "DM_VK_GW_SORT_KEEP",
    "DM_VK_ROWS",
    "DM_VK_DRAW_SKIP_KEY",
    "DM_VK_BIND_LOG",
    "DM_VK_DISPATCH_SKIP_KEY",
    "DM_VK_TEX_STATS_TABLE",
    "DM_VK_STATS",
    "DM_VK_OQ_SPLIT_PASS",
    "DM_VK_REPLAY_NICE",
    "DM_VK_CHUNK",
    "DM_VK_CHUNK_PASS",
    "DM_VK_CHUNK_FIRST",
    "DM_VK_PARTLOG",
    "DM_VK_SYNCLOG",
    "DM_VK_PASS_CLEARS",
    "DM_VK_RC_QUERY_MEM",
    "DM_VK_MESH_EMU_MB",
    "DM_VK_MESH_EMU_BAR",
    "DM_VK_MEMU_ARG_ALIGN",
    "DM_VK_ENC",
    "DM_VK_ENC_BATCH",
    "DM_VK_ENC_SPIN",
    "DM_VK_ENC_TAIL",
    "DM_VK_ENC_THREADS",
    "DM_VK_BAR_NARROW",
    "DM_VK_GPUPROF",
    "DM_VK_GPUPROF_LIST",
    "DM_VK_GPUPROF_SPLIT",
    "DM_VK_PLACE_JOIN_MB",
    "DM_VK_COALESCE_PCT",
    "DM_VK_MAPS",
    "DM_VK_MAPS_HIST",
    "DM_VK_MAPS_BUDGET",
    "DM_VK_UNPLACE_REMAP",
    "DM_VK_IMGMEM",
    "DM_VK_TEX_STATS",
    "DM_VK_TEX_STATS_LINES",
    "DM_VK_TEX_STATS_DRAWS",
    "DM_VK_FORCE_NO_NULL_DESC",
    "DM_LSFG_DUMP",
    "DM_VK_FG_REFRESH_CAP",
    "DM_VK_ADPF_GPU",
    "DM_VK_ADPF_SPAN",
    "DM_VK_AFF_REPLAY",
    "DM_VK_AFF_ALL",
    "DM_VK_FSR3_WAVE",
    "DM_VK_FSR3_OUT",
    "DM_VK_UPSCALE_DEBUG",
    "DM_VK_GSR2_TUNE",
    "DM_VK_SHADOW_CACHED",
    "DM_DIRTY_CHUNK",
    "DM_VK_GW_ROWS",
    "DM_VK_AHB_ALIAS",
    "DM_VK_GSR2_OVR",
    "DM_VK_UB_STATS",
    "DM_VK_UBM_HASH",
    "DM_VK_UB_INC",
    "DM_VK_UB_ROUND",
    "DM_VK_BG_TRIM",
    "DM_VK_IMG_COLD",
    "DM_VK_IMG_IDLE_WB",
    "DM_VK_VPOOL_SPILL",
    "DM_VK_TEX_WRITE_OWNED",
    "DM_VK_REUP_SAME",
    "DM_VK_REUP_LOG",
    "DM_VK_TS_GAIN",
    "DM_VK_CUBE_EVERY",
    "DM_VK_PSO_MISS_BUDGET_MS",
    "DM_VK_GAR_MEMO",
    "DM_VK_RG_SHADOW",
    "DM_VK_MEM_SHADOW",
    "DM_VK_VMIRROR",
    "DM_VK_MEM_LIFETIME",
    "DM_VK_UPLOAD_MT_BCN",
    "DM_VK_RG_RULES",
    "DM_VK_READBACK_LOG",
    "DM_NVN_OVERLAP_STATS",
    "DM_NVN_TAIL_RELEASE",
    "DM_NVN_RECORD_TWIN",
    "DM_VK_TF_PASS",
    "DM_VK_DEPTH_OFF_OP",
    "DM_VK_DEPTH_EQ_RELAX",
];

/// Initializes `out` in-place with safe cool default `PnLiveControls` (no-op if `out` is null).
///
/// # Safety
///
/// `out` must be either null or a valid, writable, aligned pointer to `PnLiveControls`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_live_controls_init(out: *mut PnLiveControls) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if out.is_null() {
            return;
        }
        unsafe {
            out.write(PnLiveControls::new());
        }
    }));
}

/// Initializes `out` in-place with defaults plus process environment overrides (no-op if `out` is null).
///
/// # Safety
///
/// `out` must be either null or a valid, writable, aligned pointer to `PnLiveControls`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_live_controls_from_env(out: *mut PnLiveControls) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if out.is_null() {
            return;
        }
        unsafe {
            out.write(PnLiveControls::from_env_with(crate::env_store::get_var));
        }
    }));
}

/// Synchronizes an already-initialized `PnLiveControls` with current process environment variables.
///
/// # Safety
///
/// `ctl` must be either null or a valid, aligned pointer to a live `PnLiveControls`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_live_controls_sync_env(ctl: *mut PnLiveControls) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if ctl.is_null() {
            return;
        }
        unsafe {
            (*ctl).apply_env_with(crate::env_store::get_var);
            (*ctl).bump_generation();
        }
    }));
}

/// Applies one live `KEY=VALUE` update (or `NULL`/`""` to clear) to `ctl` and bumps generation if matched.
///
/// # Safety
///
/// `ctl` must be null or valid; `key` and `val` must be null or valid NUL-terminated C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_live_controls_apply_kv(
    ctl: *mut PnLiveControls,
    key: *const c_char,
    val: *const c_char,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if ctl.is_null() || key.is_null() {
            return false;
        }
        let Ok(k) = unsafe { CStr::from_ptr(key) }.to_str() else {
            return false;
        };
        let v = if val.is_null() {
            None
        } else {
            Some(
                unsafe { CStr::from_ptr(val) }
                    .to_string_lossy()
                    .into_owned(),
            )
        };
        let matched = unsafe { (*ctl).apply_kv(k, v.as_deref()) };
        if matched {
            unsafe { (*ctl).bump_generation() };
        }
        matched
    }))
    .unwrap_or(false)
}

/// Reads `ctl->debug_flags` atomically. Returns 0 if `ctl` is null.
///
/// # Safety
///
/// `ctl` must be either null or a valid, aligned pointer to a live `PnLiveControls`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_live_controls_debug_flags(ctl: *const PnLiveControls) -> u64 {
    catch_unwind(AssertUnwindSafe(|| {
        if ctl.is_null() {
            return 0;
        }
        unsafe { (*ctl).debug_flags.load(Ordering::Acquire) }
    }))
    .unwrap_or(0)
}

/// Reads `ctl->generation` atomically. Returns 0 if `ctl` is null.
///
/// # Safety
///
/// `ctl` must be either null or a valid, aligned pointer to a live `PnLiveControls`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_live_controls_generation(ctl: *const PnLiveControls) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if ctl.is_null() {
            return 0;
        }
        unsafe { (*ctl).generation() }
    }))
    .unwrap_or(0)
}

/// Live controls compare the whole value. Empty values restore the switch default.
pub fn live_control_bool(bytes: &[u8], fallback: bool) -> bool {
    if bytes.is_empty() {
        return fallback;
    }
    ![b"0".as_slice(), b"false", b"off", b"no"]
        .iter()
        .any(|word| bytes.eq_ignore_ascii_case(word))
}
