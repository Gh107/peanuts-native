// Peanuts Native - Thread and clock decisions of the runtime
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The audio update and catch-up rule is based on igawa6's C implementation in engine/host/hle_audren.c.
//
// The decisions behind the runtime's threads and clocks. Mirrored from inline C: the audio
// renderer's update and catch-up rule and its update boost (engine/host/hle_audren.c) and the stall
// watchdog's look and episode rule (engine/gfx/vk_android/vka_dev.c). Moved from C: a present's slot,
// the frame step in whole vsyncs and what GPU timestamps hold. New, with no C counterpart
// yet: the output's block queue depth (engine/host/hle_audio.c keeps a fixed one) and underrun
// concealment (hle_audio.c zero-fills). The C side keeps the threads, locks, waits and calls, and
// asks here: first as a shadow next to its own decisions, compared, then in their place.

pub mod audio;
pub mod conceal;
pub mod frame_step;
pub mod gpu_floor;
pub mod gpu_timestamps;
pub mod present;
pub mod watchdog;

pub use audio::{
    PN_AUDIO_DEPTH_DEFAULT_MAX, PN_AUDIO_DEPTH_DEFAULT_MIN, PN_AUDIO_DEPTH_RAISE_AT,
    PN_AUDIO_DEPTH_SETTLE_WINDOWS, PN_AUDIO_DEPTH_STARTUP_WINDOWS, PN_AUDIO_DEPTH_STEP,
    PN_AUDIO_FRAME_WAIT_MS, PN_AUDIO_RENDER_NICE, PN_AUDIO_ROOM_WAIT_MS, PnAudioDepth,
    PnAudioGapReport, PnAudioGapStats, PnAudioUpdateInput, PnAudioUpdateStep,
    audio_depth_in_effect, audio_update_boost, audio_update_holds, audio_update_step,
    audio_update_unboost, pn_sched_audio_depth_in_effect, pn_sched_audio_depth_init,
    pn_sched_audio_depth_window, pn_sched_audio_gap_appended, pn_sched_audio_gap_lock_wait,
    pn_sched_audio_gap_report, pn_sched_audio_update_boost, pn_sched_audio_update_step,
    pn_sched_audio_update_unboost,
};
pub use conceal::{
    PN_AUDIO_CONCEAL_FRAMES, PN_AUDIO_CONCEAL_MAX_CHANNELS, PnAudioConceal,
    pn_sched_audio_conceal_fill,
};
pub use frame_step::{
    PN_FRAME_STEP_HOLD_MAX, PN_FRAME_STEP_KMINS, PN_FRAME_STEP_MAX, PnFrameProbe, PnFrameShown,
    PnFrameStep, PnFrameStepGpu, pn_sched_frame_step, pn_sched_frame_step_gpu_slowed,
    pn_sched_frame_step_same_cost,
};
pub use gpu_floor::{
    PnGpuFloorBackend, PnGpuFloorConfig, PnGpuFloorController, PnGpuFloorDecision,
    PnGpuFloorSample, PnGpuFloorStats, adjust_span_for_order_wait, clamp_floor_pct,
    clamp_period_with_cap, p90_ms_from_ns, pn_sched_gpu_floor_clamp_period,
    pn_sched_gpu_floor_init, pn_sched_gpu_floor_p90_ms, pn_sched_gpu_floor_step,
    pn_sched_gpu_floor_take_stats, pn_sched_gpu_floor_trimmed_present_avg_ms,
    trimmed_present_avg_ms,
};
pub use gpu_timestamps::{
    PN_GPU_TS_PROFILE_SEGMENT, PN_GPU_TS_PROFILE_SUBMISSION, PnGpuTsMode,
    pn_sched_gpu_ticks_from_ns, pn_sched_gpu_ticks_to_ns, pn_sched_gpu_ts_mode,
    pn_sched_report_value_ts,
};
pub use present::{PnPresentPace, pn_sched_present_pace, present_pace};
pub use watchdog::{
    PN_WATCHDOG_DEFAULT_PERIOD_MS, PN_WATCHDOG_FAST_SLICE_MS, PN_WATCHDOG_IDLE_SLICE_MS,
    PnWatchdog, PnWatchdogAction, PnWatchdogInput, pn_sched_watchdog_look,
    pn_sched_watchdog_slice_ms, watchdog_slice_ms,
};
