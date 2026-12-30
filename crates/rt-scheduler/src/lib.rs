// Peanuts Native - Thread and clock decisions of the runtime
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The audio update and catch-up rule is based on igawa6's C implementation in engine/host/hle_audren.c.
//
// The decisions behind the runtime's threads and clocks. Mirrored from inline C: the audio
// renderer's update and catch-up rule and its update boost (rt-horizon host_os/audio_renderer.rs) and the stall
// watchdog's look and episode rule (engine/gfx/vk_android/vka_dev.c). Moved from C: a present's slot,
// the frame rate presentation follows and its frame step in whole vsyncs, the frame limiter's schedule, what GPU timestamps hold, the pace line, the panel's refresh grid, the turn of a pre-rotated picture,
// the acquire and wait policy of a present, the GPU clock floor's beat, the replay's order when queues wait for each other, the class of a guest thread and
// the priority of the recording one, the yield and spin waits of guest threads, which thread has a font engine of the SDK's, the big host stack a take-over runs on, the host's own guest threads, and the sound that follows the game's pace. New: when a fence may
// complete before the GPU is done (tail.rs, asked through rt-vk-backend). New, with no C counterpart
// yet: the output's block queue depth (rt-horizon host_os/audio_out.rs keeps a fixed one) and underrun
// concealment (audio_out.rs zero-fills). The C side keeps the threads, locks, waits and calls, and
// asks here: first as a shadow next to its own decisions, compared, then in their place.

#[cfg(all(any(target_arch = "aarch64", target_arch = "x86_64"), unix))]
#[macro_use]
mod weak;

pub mod audio;
pub mod audio_follow;
#[cfg(any(target_os = "android", test))]
mod audio_voice;
#[cfg(all(target_arch = "aarch64", unix))]
mod big_stack;
pub mod conceal;
pub mod drain;
pub mod font_engines;
/// cbindgen:ignore
#[cfg(any(target_os = "android", target_os = "linux"))]
mod fontll;
pub mod frame_limit;
pub mod frame_rate;
pub mod frame_step;
pub mod gpu_floor;
pub mod gpu_timestamps;
/// cbindgen:ignore
#[cfg(all(any(target_arch = "aarch64", target_arch = "x86_64"), unix))]
mod guest_thread;
pub mod latency;
pub mod meter_lead;
pub mod pace;
pub mod pacing;
pub mod panel;
pub mod picture_turn;
pub mod present;
pub mod present_policy;
pub mod present_time;
pub mod queue_sched;
pub mod queue_waits;
pub mod rate_auto;
/// cbindgen:ignore
pub mod tail;
pub mod thread_name;
pub mod thread_sched;
/// cbindgen:ignore
#[cfg(all(
    unix,
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(test, target_os = "android", target_os = "linux")
))]
mod thread_slots;
pub mod wait_buckets;
pub mod watchdog;
pub mod window_rate;
pub mod yield_sites;
pub mod yield_wait;

pub use audio::{
    PN_AUDIO_DEPTH_DEFAULT_MAX, PN_AUDIO_DEPTH_DEFAULT_MIN, PN_AUDIO_DEPTH_RAISE_AT,
    PN_AUDIO_DEPTH_SETTLE_WINDOWS, PN_AUDIO_DEPTH_STARTUP_WINDOWS, PN_AUDIO_DEPTH_STEP,
    PN_AUDIO_FRAME_WAIT_MS, PN_AUDIO_RENDER_NICE, PN_AUDIO_ROOM_WAIT_MS, PnAudioDepth,
    PnAudioGapReport, PnAudioGapStats, PnAudioUpdateInput, PnAudioUpdateStep,
    audio_depth_in_effect, audio_feed_target, audio_update_boost, audio_update_holds,
    audio_update_step, audio_update_unboost, pn_sched_audio_deadline,
    pn_sched_audio_depth_in_effect, pn_sched_audio_depth_init, pn_sched_audio_depth_window,
    pn_sched_audio_feed_target, pn_sched_audio_gap_appended, pn_sched_audio_gap_lock_wait,
    pn_sched_audio_gap_report, pn_sched_audio_update_boost, pn_sched_audio_update_step,
    pn_sched_audio_update_unboost,
};
pub use conceal::{
    PN_AUDIO_CONCEAL_FRAMES, PN_AUDIO_CONCEAL_MAX_CHANNELS, PnAudioConceal,
    pn_sched_audio_conceal_fill,
};
pub use font_engines::{
    PN_FONT_ENGINES, PnFontAnswer, PnFontEngine, PnFontEngines, PnFontRelease, PnFontStep,
    pn_sched_font_ask, pn_sched_font_leave, pn_sched_font_place, pn_sched_font_release,
    pn_sched_font_wait,
};
pub use frame_limit::{limit_next, pn_sched_limit_next};
pub use frame_rate::{
    PnRateHost, PnRatePresent, pn_sched_rate_config, pn_sched_rate_deadline, pn_sched_rate_fps,
    pn_sched_rate_hot, pn_sched_rate_interval, pn_sched_rate_period, pn_sched_rate_present,
};
pub use frame_step::{PnFrameProbe, PnFrameShown, PnFrameStep, PnFrameStepGpu};
pub use gpu_floor::{
    PnGpuFloorBackend, PnGpuFloorConfig, PnGpuFloorController, PnGpuFloorDecision,
    PnGpuFloorSample, PnGpuFloorStats, adjust_span_for_order_wait, clamp_floor_pct,
    clamp_period_with_cap, p90_ms_from_ns, pn_sched_gpu_floor_beat,
    pn_sched_gpu_floor_clamp_period, pn_sched_gpu_floor_init, pn_sched_gpu_floor_p90_ms,
    pn_sched_gpu_floor_step, pn_sched_gpu_floor_take_stats,
    pn_sched_gpu_floor_trimmed_present_avg_ms, trimmed_present_avg_ms,
};
pub use gpu_timestamps::{
    PN_GPU_TS_PROFILE_SEGMENT, PN_GPU_TS_PROFILE_SUBMISSION, PnGpuTsMode,
    pn_sched_gpu_ticks_from_ns, pn_sched_gpu_ticks_to_ns, pn_sched_gpu_ts_mode,
    pn_sched_report_value_ts,
};
pub use meter_lead::{
    PN_METER_PENDING, PnMeterImage, PnMeterLead, pn_sched_meter_lead, pn_sched_meter_queued,
    pn_sched_meter_shown,
};
pub use pace::{
    PN_PACE_MAX_ITV, PN_PACE_N, PnPace, PnPaceThr, pn_sched_pace_frame, pn_sched_pace_gpu_sample,
    pn_sched_pace_interval, pn_sched_pace_intervals, pn_sched_pace_pct, pn_sched_pace_reset,
    pn_sched_pace_schedstat, pn_sched_pace_status, pn_sched_pace_thr_delta, pn_sched_pace_us,
};
pub use panel::{
    PN_PANEL_BAD, PN_PANEL_BLOCK, PN_PANEL_FIRST, PN_PANEL_GAP, PN_PANEL_MAX_NS, PN_PANEL_MIN_NS,
    PnPanel, PnPanelGrid, pn_sched_panel_absdiff, pn_sched_panel_cap_vote, pn_sched_panel_fit,
    pn_sched_panel_grid_next, pn_sched_panel_grid_next_deadline, pn_sched_panel_hold,
    pn_sched_panel_meter_next, pn_sched_panel_near, pn_sched_panel_reset, pn_sched_panel_same_mode,
    pn_sched_panel_sample, pn_sched_panel_seed, pn_sched_panel_spread, pn_sched_panel_tick,
    pn_sched_panel_up,
};
pub use present::{
    PnPresentPace, PnWindowImage, pn_sched_present_pace, pn_sched_window_image, present_pace,
    window_image,
};
pub use present_policy::{
    PN_ACQ_FENCE_NONE, PN_ACQ_FENCE_RESET, PN_ACQ_FENCE_TAKE, PN_ACQ_TIMEOUTS,
    PN_VK_PRESENT_MODE_FIFO_KHR, PN_VK_PRESENT_MODE_MAILBOX_KHR, pn_sched_acq_fence_use,
    pn_sched_acq_timeout, pn_sched_acq_took, pn_sched_acq_wait_note, pn_sched_acq_wait_step,
    pn_sched_acq_wait_text, pn_sched_fit_rect, pn_sched_fit_size, pn_sched_fit_width,
    pn_sched_pick_present_mode, pn_sched_present_prewait,
};
pub use present_time::{
    PN_FG_PHASE_AGAIN_FRAMES, PN_FG_PHASE_CALM_FRAMES, PN_FG_PHASE_EARLY_CALM_FRAMES,
    PN_FG_PHASE_LATCH_NS, PN_FG_PHASE_SPARE_NS, PnFgPhase, PnPresentClock, PnPresentImage,
    PnPresentTime, pn_sched_fg_phase_done, pn_sched_present_time, present_time,
};
pub use rate_auto::PN_FPS_LIMIT_AUTO;
pub use thread_name::pn_sched_thread_name_ascii;
pub use thread_sched::{
    PN_REPLAY_NICE, PN_THREAD_INITIATED, PN_THREAD_INTERACTIVE, PN_THREAD_UTILITY, PnReplayNice,
    PnThreadBands, pn_sched_replay_nice, pn_sched_replay_thread, pn_sched_thread_bands,
    pn_sched_thread_class, pn_sched_thread_lends,
};
pub use watchdog::{
    PN_QCALL_HANG_LOOKS, PN_QCALL_LOOK_STEP_MS, PN_WATCHDOG_DEFAULT_PERIOD_MS,
    PN_WATCHDOG_FAST_SLICE_MS, PN_WATCHDOG_IDLE_SLICE_MS, PnWatchdog, PnWatchdogAction,
    PnWatchdogInput, pn_sched_qcall_check, pn_sched_qcall_install, pn_sched_watchdog_due,
    pn_sched_watchdog_look, pn_sched_watchdog_slice_ms, watchdog_slice_ms,
};
pub use window_rate::{PnWindowRate, pn_sched_window_rate};
pub use yield_sites::{PN_YIELD_SITES, PnYieldSites};
pub use yield_wait::{
    PnClockPoll, PnSpinRules, PnYieldClock, PnYieldStep, PnYieldWait, pn_sched_clock_poll,
    pn_sched_poll_begin, pn_sched_poll_timed_out, pn_sched_poll_woken, pn_sched_spin_begin,
    pn_sched_spin_end, pn_sched_spin_rules, pn_sched_yield_begin, pn_sched_yield_end,
    pn_sched_yield_idle,
};
