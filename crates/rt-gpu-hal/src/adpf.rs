// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! ADPF performance hint session state machine, capability gating, stale-TID pruning,
//! retry/backoff, shortest-period tracker, and frame report decision policy.
//!
//! Keeps all pure ADPF lifecycle decisions out of `crates/rt-vk-backend/src/diag/host/perf`,
//! leaving only the thin `dlopen`/NDK FFI shell in C.

use std::ffi::{CStr, c_char};
use std::fmt::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;

use crate::adaptive::adpf_plan;
use crate::live::{adpf_legacy_report_ns, floor_cap_pct};

/// Maximum number of threads tracked in one ADPF performance hint session.
pub const PN_ADPF_MAX_TIDS: usize = 16;

/// Default ADPF target work duration (60 Hz = 16.67 ms).
pub const DEFAULT_ADPF_TARGET_NS: i64 = 16_666_667;

/// Maximum consecutive session-creation failures before latching off.
pub const MAX_CREATE_RETRIES: i32 = 6;

/// Retry backoff schedule (ns) indexed by `fail_count - 1` (clamped at the last entry).
const RETRY_BACKOFF_NS: [u64; 6] = [
    2_000_000_000,
    5_000_000_000,
    10_000_000_000,
    20_000_000_000,
    30_000_000_000,
    30_000_000_000,
];

const MAX_FORMAT_TIDS: usize = 64;
const PERIOD_MIN_NS: f64 = 4_000_000.0;
const PERIOD_MAX_NS: f64 = 200_000_000.0;
const PERIOD_STABLE_RUN: u32 = 60;

/// Platform ADPF capabilities probed once via `dlopen`/`dlsym` in `rt-vk-backend diag/host/perf`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnAdpfCaps {
    /// Whether `DM_VK_ADPF` is enabled (1 by default).
    pub enabled: bool,
    /// Whether `APerformanceHint_getManager()` and required core symbols are present.
    pub has_manager: bool,
    /// Whether `APerformanceHint_setThreads` is present (API 34+).
    pub has_threads: bool,
    /// Whether `APerformanceHint_closeSession` is present (API 33+).
    pub has_close: bool,
    /// Whether `APerformanceHint_reportActualWorkDuration2` with GPU duration is present (API 35+).
    pub has_report2: bool,
    /// Whether `APerformanceHint_createSessionUsingConfig` and its setters are present (API 36+).
    pub has_create_cfg: bool,
    /// Whether `APerformanceHint_isFeatureSupported` is present (API 36+).
    pub has_feature_fn: bool,
    /// Value of `APerformanceHint_isFeatureSupported(SESSIONS)` when `has_feature_fn` is true.
    pub feat_sessions: bool,
    /// Value of `APerformanceHint_isFeatureSupported(GRAPHICS_PIPELINE)` when `has_feature_fn` is true.
    pub feat_graphics_pipeline: bool,
    /// Whether `DM_VK_ADPF_PIPELINE` is enabled (1 by default).
    pub pipeline_enabled: bool,
    /// Return value of `APerformanceHint_getPreferredUpdateRateNanos(mgr)` (`-1` if unsupported/missing).
    pub preferred_rate_ns: i64,
    /// Return value of `APerformanceHint_getMaxGraphicsPipelineThreadsCount(mgr)` (`0` if unknown).
    pub max_pipeline_threads: i32,
}

/// Outcome of probing platform ADPF support during init.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnAdpfInitResult {
    /// Turned off explicitly by `DM_VK_ADPF=0`.
    Disabled = 0,
    /// Manager or core NDK entry points missing.
    NoManager = 1,
    /// Manager exists, but the platform Power HAL reports ADPF sessions unsupported.
    Unsupported = 2,
    /// ADPF hint sessions are usable.
    Ready = 3,
}

/// Action requested by [`AdpfState::plan_update`].
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnAdpfActionKind {
    None = 0,
    SetThreads = 1,
    CreateSession = 2,
}

/// Concrete session update action for the thin C NDK shell to execute.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnAdpfAction {
    pub kind: PnAdpfActionKind,
    pub use_pipeline: bool,
    pub nt: i32,
    pub target_ns: i64,
    pub tids: [i32; PN_ADPF_MAX_TIDS],
}

impl Default for PnAdpfAction {
    fn default() -> Self {
        Self {
            kind: PnAdpfActionKind::None,
            use_pipeline: false,
            nt: 0,
            target_ns: DEFAULT_ADPF_TARGET_NS,
            tids: [0; PN_ADPF_MAX_TIDS],
        }
    }
}

/// Result returned to the C shell after executing a `SetThreads` or `CreateSession` action.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnAdpfOutcome {
    /// When true, C should immediately call `plan_update` again (e.g. after pruning dead TIDs).
    pub retry_now: bool,
    /// When true, C must keep the existing live `g_s` handle untouched (replacement failed).
    pub keep_existing: bool,
    /// Emit `[RED]` diagnostic using [`pn_hal_adpf_format_fail_ex`].
    pub log_red: bool,
    /// Emit informational session-creation / recovery line.
    pub log_created: bool,
    /// Emit informational plain fallback line after `createSessionUsingConfig` failed.
    pub log_plain_fallback: bool,
    /// Consecutive initial creation failures (reset to 0 on success).
    pub fail_count: i32,
    /// Maximum retries before latching off.
    pub max_retries: i32,
    /// Non-zero when a session succeeded after this many prior failures.
    pub recovered_after: i32,
    /// Live TID count currently tracked.
    pub nt: i32,
    /// Target work duration (ns).
    pub target_ns: i64,
    /// Whether the active session uses graphics-pipeline mode.
    pub is_pipeline: bool,
}

/// Which NDK reporting call the C shell should invoke for the current frame.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnAdpfReportKind {
    None = 0,
    SpanReport2 = 1,
    GpuReport2 = 2,
    LegacyReport = 3,
}

/// Per-frame target update and duration-reporting decision.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnAdpfFrameDecision {
    pub update_target: bool,
    pub target_ns: i64,
    pub report_kind: PnAdpfReportKind,
    pub span_pct: i32,
    pub report_ns: i64,
}

impl Default for PnAdpfFrameDecision {
    fn default() -> Self {
        Self {
            update_target: false,
            target_ns: DEFAULT_ADPF_TARGET_NS,
            report_kind: PnAdpfReportKind::None,
            span_pct: 0,
            report_ns: 0,
        }
    }
}

/// Tracks the shortest present period requested for 60 consecutive presents (within 2 %).
///
/// A single 120 Hz tick (8.3 ms) during a menu or load must not pin the GPU floor and ADPF
/// target to 8.3 ms for the rest of a 60 Hz session (Super Mario Bros. Wonder fix).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PeriodMinTracker {
    cand_ns: i64,
    run: u32,
}

impl PeriodMinTracker {
    pub const fn new() -> Self {
        Self { cand_ns: 0, run: 0 }
    }

    /// Feeds one present period (seconds) and returns the updated shortest period (ns).
    pub fn step(&mut self, period_s: f64, current_min_ns: i64) -> i64 {
        if !(period_s.is_finite() && period_s > 0.004 && period_s < 0.2) {
            return current_min_ns;
        }
        let p = (period_s * 1e9) as i64;
        if (p as f64) < PERIOD_MIN_NS || (p as f64) > PERIOD_MAX_NS {
            return current_min_ns;
        }
        let tol = self.cand_ns / 50; // 2%
        if self.cand_ns > 0 && p >= self.cand_ns - tol && p <= self.cand_ns + tol {
            self.run = self.run.saturating_add(1);
        } else {
            self.cand_ns = p;
            self.run = 1;
        }
        if self.run >= PERIOD_STABLE_RUN && (current_min_ns == 0 || self.cand_ns < current_min_ns) {
            self.cand_ns
        } else {
            current_min_ns
        }
    }
}

/// Pure ADPF session lifecycle state machine.
#[derive(Clone, Debug)]
pub struct AdpfState {
    caps: PnAdpfCaps,
    usable: bool,
    has_session: bool,
    session_is_pipeline: bool,
    pipeline_refused: bool,
    pipeline_fallback_logs: u8,
    tids: [i32; PN_ADPF_MAX_TIDS],
    nt: usize,
    dirty: bool,
    target_ns: i64,
    fail_count: i32,
    last_fail_nt: usize,
    next_retry_ns: u64,
    frame_started: bool,
    prune_retry_used: bool,
    set_threads_failed: bool,
}

impl Default for AdpfState {
    fn default() -> Self {
        Self::new()
    }
}

impl AdpfState {
    pub const fn new() -> Self {
        Self {
            caps: PnAdpfCaps {
                enabled: false,
                has_manager: false,
                has_threads: false,
                has_close: false,
                has_report2: false,
                has_create_cfg: false,
                has_feature_fn: false,
                feat_sessions: false,
                feat_graphics_pipeline: false,
                pipeline_enabled: false,
                preferred_rate_ns: 0,
                max_pipeline_threads: 0,
            },
            usable: false,
            has_session: false,
            session_is_pipeline: false,
            pipeline_refused: false,
            pipeline_fallback_logs: 0,
            tids: [0; PN_ADPF_MAX_TIDS],
            nt: 0,
            dirty: false,
            target_ns: DEFAULT_ADPF_TARGET_NS,
            fail_count: 0,
            last_fail_nt: 0,
            next_retry_ns: 0,
            frame_started: false,
            prune_retry_used: false,
            set_threads_failed: false,
        }
    }

    /// Initializes the state machine from probed platform capabilities.
    pub fn init(&mut self, caps: PnAdpfCaps) -> PnAdpfInitResult {
        *self = Self::new();
        self.caps = caps;
        if !caps.enabled {
            return PnAdpfInitResult::Disabled;
        }
        if !caps.has_manager {
            return PnAdpfInitResult::NoManager;
        }
        // Gate on Power HAL capability queries before attempting doomed createSession calls.
        let hal_unsupported = (caps.has_feature_fn && !caps.feat_sessions)
            || (!caps.has_feature_fn && caps.preferred_rate_ns < 0);
        if hal_unsupported {
            return PnAdpfInitResult::Unsupported;
        }
        self.usable = true;
        PnAdpfInitResult::Ready
    }

    pub fn is_usable(&self) -> bool {
        self.usable
    }

    pub fn has_session(&self) -> bool {
        self.has_session
    }

    pub fn target_ns(&self) -> i64 {
        self.target_ns
    }

    pub fn tids(&self) -> &[i32] {
        &self.tids[..self.nt]
    }

    /// Whether a graphics-pipeline config session can be attempted for `nt` threads.
    pub fn can_use_pipeline(&self, nt: usize) -> bool {
        if !self.caps.pipeline_enabled || !self.caps.has_create_cfg || self.pipeline_refused {
            return false;
        }
        if self.caps.has_feature_fn && !self.caps.feat_graphics_pipeline {
            return false;
        }
        if self.caps.max_pipeline_threads > 0 && (nt as i32) > self.caps.max_pipeline_threads {
            return false;
        }
        true
    }

    /// Removes exited/dead TIDs in-place using `is_alive`. Returns the count pruned.
    pub fn prune_dead(&mut self, is_alive: impl Fn(i32) -> bool) -> usize {
        let mut write = 0usize;
        for read in 0..self.nt {
            let tid = self.tids[read];
            if tid > 0 && is_alive(tid) {
                self.tids[write] = tid;
                write += 1;
            }
        }
        let removed = self.nt - write;
        for slot in &mut self.tids[write..self.nt] {
            *slot = 0;
        }
        self.nt = write;
        if removed > 0 && self.nt > 0 {
            self.dirty = true;
        }
        removed
    }

    /// Registers a thread ID participating in frame work. Returns `true` if the TID is in the table.
    pub fn register_tid(&mut self, tid: i32, is_alive: impl Fn(i32) -> bool) -> bool {
        if tid <= 0 {
            return false;
        }
        if self.tids[..self.nt].contains(&tid) {
            return true;
        }
        if self.nt >= PN_ADPF_MAX_TIDS {
            let _ = self.prune_dead(is_alive);
        }
        if self.nt >= PN_ADPF_MAX_TIDS {
            return false;
        }
        self.tids[self.nt] = tid;
        self.nt += 1;
        self.dirty = true;
        // If early 1-thread creation failed before more threads joined, allow an immediate retry.
        if !self.has_session && self.fail_count == 1 && self.nt > self.last_fail_nt {
            self.next_retry_ns = 0;
        }
        true
    }

    /// Signals that the frame loop has started presenting.
    ///
    /// Clears early startup backoff once so a session that failed during device init
    /// (with only 1 thread before the Activity/Surface settled) retries immediately.
    pub fn note_frame_started(&mut self) {
        if self.frame_started {
            return;
        }
        self.frame_started = true;
        if self.usable && !self.has_session && self.nt > 0 && self.fail_count > 0 && self.fail_count < MAX_CREATE_RETRIES {
            self.next_retry_ns = 0;
            self.dirty = true;
        }
    }

    /// Plans the next ADPF session action for the C shell to execute.
    pub fn plan_update(&mut self, now_ns: u64, is_alive: impl Fn(i32) -> bool) -> PnAdpfAction {
        if !self.usable || !self.dirty || self.nt == 0 {
            return PnAdpfAction::default();
        }
        // Always prune exited TIDs before calling into Binder/Power HAL.
        let _ = self.prune_dead(is_alive);
        if self.nt == 0 {
            self.dirty = false;
            return PnAdpfAction::default();
        }
        if self.target_ns <= 0 {
            self.target_ns = DEFAULT_ADPF_TARGET_NS;
        }

        // Existing session path.
        if self.has_session {
            // Leak guard: never recreate when neither setThreads nor closeSession exists.
            if !self.caps.has_threads && !self.caps.has_close {
                self.dirty = false;
                return PnAdpfAction::default();
            }
            // Prefer in-place setThreads unless it already failed or exceeds max_pipeline_threads.
            let exceeds_pipe_cap = self.session_is_pipeline
                && self.caps.max_pipeline_threads > 0
                && (self.nt as i32) > self.caps.max_pipeline_threads;
            if self.caps.has_threads && !self.set_threads_failed && !exceeds_pipe_cap {
                let mut act = PnAdpfAction {
                    kind: PnAdpfActionKind::SetThreads,
                    use_pipeline: self.session_is_pipeline,
                    nt: self.nt as i32,
                    target_ns: self.target_ns,
                    tids: [0; PN_ADPF_MAX_TIDS],
                };
                act.tids[..self.nt].copy_from_slice(&self.tids[..self.nt]);
                return act;
            }
            // Recreate replacement session (keeping old session alive if creation fails).
            if !self.caps.has_close {
                self.dirty = false;
                return PnAdpfAction::default();
            }
            let mut act = PnAdpfAction {
                kind: PnAdpfActionKind::CreateSession,
                use_pipeline: self.can_use_pipeline(self.nt),
                nt: self.nt as i32,
                target_ns: self.target_ns,
                tids: [0; PN_ADPF_MAX_TIDS],
            };
            act.tids[..self.nt].copy_from_slice(&self.tids[..self.nt]);
            return act;
        }

        // No live session yet: enforce retry limit and exponential backoff.
        if self.fail_count >= MAX_CREATE_RETRIES {
            self.dirty = false;
            return PnAdpfAction::default();
        }
        if self.next_retry_ns > 0 && now_ns < self.next_retry_ns {
            return PnAdpfAction::default();
        }
        let mut act = PnAdpfAction {
            kind: PnAdpfActionKind::CreateSession,
            use_pipeline: self.can_use_pipeline(self.nt),
            nt: self.nt as i32,
            target_ns: self.target_ns,
            tids: [0; PN_ADPF_MAX_TIDS],
        };
        act.tids[..self.nt].copy_from_slice(&self.tids[..self.nt]);
        act
    }

    /// Processes the result of executing `APerformanceHint_setThreads`.
    pub fn on_set_threads(&mut self, ok: bool, is_alive: impl Fn(i32) -> bool) -> PnAdpfOutcome {
        if ok {
            self.dirty = false;
            self.set_threads_failed = false;
            self.prune_retry_used = false;
            return PnAdpfOutcome {
                nt: self.nt as i32,
                target_ns: self.target_ns,
                is_pipeline: self.session_is_pipeline,
                ..PnAdpfOutcome::default()
            };
        }

        // First try pruning newly-exited TIDs and retrying setThreads once.
        let pruned = self.prune_dead(is_alive);
        if pruned > 0 && self.nt > 0 && !self.prune_retry_used {
            self.prune_retry_used = true;
            return PnAdpfOutcome {
                retry_now: true,
                keep_existing: true,
                nt: self.nt as i32,
                target_ns: self.target_ns,
                is_pipeline: self.session_is_pipeline,
                ..PnAdpfOutcome::default()
            };
        }

        // Otherwise downgrade graphics-pipeline mode and try safe create-then-close replacement.
        self.prune_retry_used = false;
        self.set_threads_failed = true;
        if self.session_is_pipeline {
            self.pipeline_refused = true;
        }
        let can_recreate = self.caps.has_close && self.nt > 0;
        if !can_recreate {
            self.dirty = false;
            self.set_threads_failed = false;
        }
        PnAdpfOutcome {
            retry_now: can_recreate,
            keep_existing: true,
            nt: self.nt as i32,
            target_ns: self.target_ns,
            is_pipeline: self.session_is_pipeline,
            ..PnAdpfOutcome::default()
        }
    }

    /// Processes the result of executing `createSessionUsingConfig` / `createSession`.
    pub fn on_create(
        &mut self,
        created: bool,
        is_pipeline: bool,
        pipeline_attempted_and_failed: bool,
        now_ns: u64,
        is_alive: impl Fn(i32) -> bool,
    ) -> PnAdpfOutcome {
        let mut log_plain_fallback = false;
        if pipeline_attempted_and_failed {
            self.pipeline_refused = true;
            if self.pipeline_fallback_logs < 2 {
                self.pipeline_fallback_logs += 1;
                log_plain_fallback = true;
            }
        }

        if created {
            let recovered_after = self.fail_count;
            self.has_session = true;
            self.session_is_pipeline = is_pipeline;
            self.dirty = false;
            self.fail_count = 0;
            self.last_fail_nt = 0;
            self.next_retry_ns = 0;
            self.prune_retry_used = false;
            self.set_threads_failed = false;
            return PnAdpfOutcome {
                log_created: true,
                log_plain_fallback,
                recovered_after,
                nt: self.nt as i32,
                target_ns: self.target_ns,
                is_pipeline,
                max_retries: MAX_CREATE_RETRIES,
                ..PnAdpfOutcome::default()
            };
        }

        // If replacing an existing live session failed, keep the working session untouched!
        if self.has_session {
            self.dirty = false;
            self.set_threads_failed = false;
            self.prune_retry_used = false;
            return PnAdpfOutcome {
                keep_existing: true,
                log_plain_fallback,
                fail_count: self.fail_count,
                max_retries: MAX_CREATE_RETRIES,
                nt: self.nt as i32,
                target_ns: self.target_ns,
                is_pipeline: self.session_is_pipeline,
                ..PnAdpfOutcome::default()
            };
        }

        // Before consuming retry budget, check if a newly-exited TID caused the failure.
        let pruned = self.prune_dead(is_alive);
        if pruned > 0 && self.nt > 0 && !self.prune_retry_used {
            self.prune_retry_used = true;
            self.next_retry_ns = 0;
            return PnAdpfOutcome {
                retry_now: true,
                log_plain_fallback,
                fail_count: self.fail_count,
                max_retries: MAX_CREATE_RETRIES,
                nt: self.nt as i32,
                target_ns: self.target_ns,
                ..PnAdpfOutcome::default()
            };
        }

        self.prune_retry_used = false;
        self.fail_count = self.fail_count.saturating_add(1);
        self.last_fail_nt = self.nt;
        let idx = ((self.fail_count - 1).max(0) as usize).min(RETRY_BACKOFF_NS.len() - 1);
        self.next_retry_ns = now_ns.saturating_add(RETRY_BACKOFF_NS[idx]);
        if self.fail_count >= MAX_CREATE_RETRIES {
            self.dirty = false;
        }
        // Log [RED] only on first failure and final latch-off (no per-frame spam).
        let log_red = self.fail_count == 1 || self.fail_count == MAX_CREATE_RETRIES;
        PnAdpfOutcome {
            retry_now: false,
            keep_existing: false,
            log_red,
            log_created: false,
            log_plain_fallback,
            fail_count: self.fail_count,
            max_retries: MAX_CREATE_RETRIES,
            recovered_after: 0,
            nt: self.nt as i32,
            target_ns: self.target_ns,
            is_pipeline: false,
        }
    }

    /// Records a target work duration update; returns `true` if a live session needs `H.target`.
    pub fn set_target(&mut self, target_ns: i64) -> bool {
        let clamped = if target_ns <= 0 {
            DEFAULT_ADPF_TARGET_NS
        } else {
            target_ns
        };
        if clamped == self.target_ns {
            return false;
        }
        self.target_ns = clamped;
        self.has_session
    }
}

/// Computes the target update and report call selection for one frame.
#[allow(clippy::too_many_arguments)]
pub fn decide_frame_report(
    has_session: bool,
    current_target_ns: i64,
    shortest_period_ns: i64,
    present_period_ns: i64,
    adpf_floor_pct: i32,
    adpf_transport: bool,
    explicit_span_pct: i32,
    with_gpu: bool,
    thermal_cap_pct: i32,
    work_ns: i64,
    wall_ns: i64,
    gpu_ns: i64,
    s_start_ns: i64,
    s_total_ns: i64,
) -> PnAdpfFrameDecision {
    let plan = adpf_plan(
        shortest_period_ns,
        present_period_ns,
        adpf_floor_pct,
        adpf_transport,
        explicit_span_pct,
        with_gpu,
        thermal_cap_pct,
    );
    let update_target = has_session && plan.target_ns != current_target_ns;
    let report_kind = if !has_session || plan.suppress_report {
        PnAdpfReportKind::None
    } else if plan.span_pct > 0 {
        if gpu_ns > 0 && s_total_ns > 0 && s_start_ns > 0 {
            PnAdpfReportKind::SpanReport2
        } else {
            PnAdpfReportKind::None
        }
    } else if with_gpu && gpu_ns > 0 && wall_ns > 0 {
        PnAdpfReportKind::GpuReport2
    } else if work_ns > 0 {
        PnAdpfReportKind::LegacyReport
    } else {
        PnAdpfReportKind::None
    };
    let report_ns = if report_kind == PnAdpfReportKind::LegacyReport {
        adpf_legacy_report_ns(work_ns, wall_ns, gpu_ns, plan.target_ns)
    } else {
        0
    };
    PnAdpfFrameDecision {
        update_target,
        target_ns: plan.target_ns,
        report_kind,
        span_pct: plan.span_pct,
        report_ns,
    }
}

/// Formats an extended ADPF session creation failure diagnostic including `pref_rate_ns`,
/// `cfg_rc`, and retry progress (`attempt/max`).
#[allow(clippy::too_many_arguments)]
pub fn adpf_format_fail_ex(
    api: i32,
    soc: &str,
    tids: &[i32],
    nt: i32,
    target_ns: i64,
    pref_rate_ns: i64,
    cfg_rc: i32,
    err: i32,
    err_str: &str,
    attempt: i32,
    max_attempts: i32,
    has_threads: bool,
    has_report2: bool,
    has_create_cfg: bool,
    has_close: bool,
) -> String {
    let soc_clean = if soc.is_empty() { "unknown" } else { soc };
    let err_clean = if err_str.is_empty() { "none" } else { err_str };
    let mut msg = String::with_capacity(288);
    let _ = write!(
        msg,
        "ADPF session of {nt} threads not made (api={api} soc={soc_clean} attempt={attempt}/{max_attempts} tids=["
    );
    let shown = tids.len().min(MAX_FORMAT_TIDS);
    for (i, tid) in tids[..shown].iter().enumerate() {
        if i > 0 {
            msg.push(',');
        }
        let _ = write!(msg, "{tid}");
    }
    if tids.len() > MAX_FORMAT_TIDS {
        msg.push_str(",...");
    }
    let target_ms = target_ns as f64 / 1e6;
    let _ = write!(
        msg,
        "] target_ms={target_ms:.2} pref_rate={pref_rate_ns} cfg_rc={cfg_rc} errno={err} ({err_clean}) sym=threads:{}/report2:{}/create_cfg:{}/close:{})",
        u8::from(has_threads),
        u8::from(has_report2),
        u8::from(has_create_cfg),
        u8::from(has_close),
    );
    msg
}

fn default_tid_alive(tid: i32) -> bool {
    if tid <= 0 {
        return false;
    }
    #[cfg(any(target_os = "android", target_os = "linux"))]
    {
        std::path::Path::new(&format!("/proc/self/task/{tid}")).exists()
    }
    #[cfg(not(any(target_os = "android", target_os = "linux")))]
    {
        true
    }
}

unsafe fn cstr_or_empty(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: Non-null pointers are NUL-terminated per C ABI contract.
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

unsafe fn copy_cstr_truncated(src: &str, out: *mut c_char, cap: usize) -> usize {
    if out.is_null() || cap == 0 {
        return 0;
    }
    let mut len = src.len().min(cap - 1);
    while !src.is_char_boundary(len) {
        len -= 1;
    }
    // SAFETY: `len + 1 <= cap`, `out` is writable for `cap` bytes, and `src` does not alias `out`.
    unsafe {
        std::ptr::copy_nonoverlapping(src.as_ptr(), out.cast::<u8>(), len);
        *out.add(len) = 0;
    }
    len
}

static ADPF: Mutex<AdpfState> = Mutex::new(AdpfState::new());
static PERIOD_MIN: Mutex<PeriodMinTracker> = Mutex::new(PeriodMinTracker::new());

/// Initializes the global ADPF session state machine from probed platform capabilities.
///
/// # Safety
/// `caps` must be null or point to a valid [`PnAdpfCaps`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_adpf_init(caps: *const PnAdpfCaps) -> PnAdpfInitResult {
    if caps.is_null() {
        return PnAdpfInitResult::NoManager;
    }
    // SAFETY: Caller guarantees `caps` is valid when non-null.
    let c = unsafe { *caps };
    ADPF.lock()
        .map_or(PnAdpfInitResult::NoManager, |mut s| s.init(c))
}

/// Returns whether ADPF hint sessions are usable after [`pn_hal_adpf_init`].
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_adpf_is_usable() -> bool {
    ADPF.lock().is_ok_and(|s| s.is_usable())
}

/// Registers a calling thread's TID in the global ADPF session state machine.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_adpf_register_tid(tid: i32) -> bool {
    ADPF.lock()
        .is_ok_and(|mut s| s.register_tid(tid, default_tid_alive))
}

/// Notifies the global ADPF session state machine that frame presentation has begun.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_adpf_note_frame_started() {
    if let Ok(mut s) = ADPF.lock() {
        s.note_frame_started();
    }
}

/// Plans the next ADPF session update action (`None`, `SetThreads`, or `CreateSession`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_adpf_plan_update(now_ns: u64) -> PnAdpfAction {
    ADPF.lock().map_or_else(
        |_| PnAdpfAction::default(),
        |mut s| s.plan_update(now_ns, default_tid_alive),
    )
}

/// Reports the outcome of `APerformanceHint_setThreads` to the global ADPF state machine.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_adpf_on_set_threads(ok: bool) -> PnAdpfOutcome {
    ADPF.lock().map_or_else(
        |_| PnAdpfOutcome::default(),
        |mut s| s.on_set_threads(ok, default_tid_alive),
    )
}

/// Reports the outcome of `createSessionUsingConfig` / `createSession` to the global state machine.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_adpf_on_create(
    created: bool,
    is_pipeline: bool,
    pipeline_attempted_and_failed: bool,
    now_ns: u64,
) -> PnAdpfOutcome {
    ADPF.lock().map_or_else(
        |_| PnAdpfOutcome::default(),
        |mut s| {
            s.on_create(
                created,
                is_pipeline,
                pipeline_attempted_and_failed,
                now_ns,
                default_tid_alive,
            )
        },
    )
}

/// Records a target duration change; returns `true` if a live session needs `updateTargetWorkDuration`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_adpf_set_target(target_ns: i64) -> bool {
    ADPF.lock().is_ok_and(|mut s| s.set_target(target_ns))
}

/// Reads whether a live ADPF session exists and its current target work duration (ns).
///
/// # Safety
/// Non-null output pointers must be valid and writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_adpf_status(out_has_session: *mut bool, out_target_ns: *mut i64) {
    let (have, tgt) = ADPF
        .lock()
        .map_or((false, DEFAULT_ADPF_TARGET_NS), |s| (s.has_session(), s.target_ns()));
    if !out_has_session.is_null() {
        // SAFETY: Caller guarantees non-null pointer is writable.
        unsafe { *out_has_session = have };
    }
    if !out_target_ns.is_null() {
        // SAFETY: Caller guarantees non-null pointer is writable.
        unsafe { *out_target_ns = tgt };
    }
}

/// Updates the shortest stable present period tracker (60 consecutive presents within 2 %).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_adpf_period_min_step(period_s: f64, current_min_ns: i64) -> i64 {
    PERIOD_MIN
        .lock()
        .map_or(current_min_ns, |mut t| t.step(period_s, current_min_ns))
}

/// Evaluates target update and duration report selection for the current frame.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn pn_hal_adpf_frame_decide(
    shortest_period_ns: i64,
    present_period_ns: i64,
    adpf_floor_pct: i32,
    adpf_transport: bool,
    explicit_span_pct: i32,
    with_gpu: bool,
    work_ns: i64,
    wall_ns: i64,
    gpu_ns: i64,
    s_start_ns: i64,
    s_total_ns: i64,
) -> PnAdpfFrameDecision {
    let (has_session, current_target_ns) = ADPF
        .lock()
        .map_or((false, DEFAULT_ADPF_TARGET_NS), |s| (s.has_session(), s.target_ns()));
    let mut dec = decide_frame_report(
        has_session,
        current_target_ns,
        shortest_period_ns,
        present_period_ns,
        adpf_floor_pct,
        adpf_transport,
        explicit_span_pct,
        with_gpu,
        floor_cap_pct(),
        work_ns,
        wall_ns,
        gpu_ns,
        s_start_ns,
        s_total_ns,
    );
    if dec.update_target {
        if let Ok(mut s) = ADPF.lock() {
            dec.update_target = s.set_target(dec.target_ns);
        }
    }
    dec
}

/// Formats an extended ADPF session creation failure into `out` (null-safe, truncation-safe,
/// always NUL-terminated when `cap > 0`, unwind-safe).
///
/// # Safety
/// `out` must be null or writable for `cap` bytes. `soc` and `err_str` must be null or
/// NUL-terminated. When `tids` is non-null and `nt > 0`, `tids` must point to at least
/// `min(nt, 64)` readable `i32` entries.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_hal_adpf_format_fail_ex(
    out: *mut c_char,
    cap: usize,
    api: i32,
    soc: *const c_char,
    tids: *const i32,
    nt: i32,
    target_ns: i64,
    pref_rate_ns: i64,
    cfg_rc: i32,
    err: i32,
    err_str: *const c_char,
    attempt: i32,
    max_attempts: i32,
    has_threads: bool,
    has_report2: bool,
    has_create_cfg: bool,
    has_close: bool,
) -> usize {
    if out.is_null() || cap == 0 {
        return 0;
    }
    let res = catch_unwind(AssertUnwindSafe(|| {
        let soc_s = unsafe { cstr_or_empty(soc) };
        let err_s = unsafe { cstr_or_empty(err_str) };
        let tid_slice = if tids.is_null() || nt <= 0 {
            &[][..]
        } else {
            let count = (nt as usize).min(MAX_FORMAT_TIDS);
            // SAFETY: Caller guarantees at least `min(nt, 64)` readable `i32` entries.
            unsafe { std::slice::from_raw_parts(tids, count) }
        };
        let msg = adpf_format_fail_ex(
            api,
            &soc_s,
            tid_slice,
            nt,
            target_ns,
            pref_rate_ns,
            cfg_rc,
            err,
            &err_s,
            attempt,
            max_attempts,
            has_threads,
            has_report2,
            has_create_cfg,
            has_close,
        );
        unsafe { copy_cstr_truncated(&msg, out, cap) }
    }));
    match res {
        Ok(n) => n,
        Err(_) => {
            unsafe { *out = 0 };
            0
        }
    }
}

/// Formats the ADPF feature capability log line into `out` (null-safe, truncation-safe).
///
/// # Safety
/// `out` must be null or writable for `cap` bytes. `flags` must be readable for 6 entries when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_adpf_format_features(
    out: *mut c_char,
    cap: usize,
    flags: *const bool,
    has_report2: bool,
    pref_rate_ns: i64,
    max_pipe_threads: i32,
) -> usize {
    if out.is_null() || cap == 0 || flags.is_null() {
        return 0;
    }
    const NAMES: [&str; 6] = [
        "sessions",
        "power efficiency",
        "surface binding",
        "graphics pipeline",
        "auto CPU",
        "auto GPU",
    ];
    let res = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Caller guarantees 6 readable bools when non-null.
        let vals = unsafe { std::slice::from_raw_parts(flags, 6) };
        let mut msg = String::from("ADPF features: ");
        for (i, (name, &on)) in NAMES.iter().zip(vals.iter()).enumerate() {
            let _ = write!(msg, "{}{} {}", if i > 0 { "," } else { "" }, name, u8::from(on));
        }
        let _ = write!(
            msg,
            "; pref_rate {pref_rate_ns} ns; max_pipe_threads {max_pipe_threads}; report with GPU time {}",
            if has_report2 { "yes" } else { "no" }
        );
        unsafe { copy_cstr_truncated(&msg, out, cap) }
    }));
    match res {
        Ok(n) => n,
        Err(_) => {
            unsafe { *out = 0 };
            0
        }
    }
}

/// Resets global ADPF state (used by tests).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_adpf_reset() {
    if let Ok(mut s) = ADPF.lock() {
        *s = AdpfState::new();
    }
    if let Ok(mut t) = PERIOD_MIN.lock() {
        *t = PeriodMinTracker::new();
    }
}
