// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Driver-agnostic GPU clock floor controller with smooth 60 Hz host-DCVS hysteresis.
//!
//! Keeps driver-specific transport capabilities behind [`PnGpuFloorBackend`] so
//! platform backends (Qualcomm queue hint, KGSL GMU/host DCVS, ADPF, or none)
//! share one hysteresis state machine without coupling driver details into the
//! scheduling loop. [`pn_sched_gpu_floor_beat`] keeps the floor on kernels that apply it only to flagged commands.

use std::panic::{AssertUnwindSafe, catch_unwind};

mod beat;
pub use beat::pn_sched_gpu_floor_beat;

/// Driver-agnostic classification of the active GPU clock floor transport.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnGpuFloorBackend {
    /// Vulkan queue performance hint extension (`VK_QCOM_queue_perf_hint`).
    QcomQueueHint = 0,
    /// Direct KGSL kernel ioctl with GMU DCVS (accepts percentage floor levels).
    KgslGmu = 1,
    /// Direct KGSL kernel ioctl with host DCVS (binary: default governor or highest clock).
    KgslHostDcvs = 2,
    /// Android Dynamic Performance Framework (`ADPF`) session reporting.
    Adpf = 3,
    /// No GPU clock floor backend active.
    None = 4,
}

impl PnGpuFloorBackend {
    /// True when the backend only supports binary highest-clock vs default-governor control.
    #[inline]
    pub const fn is_binary_host_dcvs(self) -> bool {
        matches!(self, Self::KgslHostDcvs)
    }

    /// True when the backend accepts stepped percentage levels (25/50/75/100%).
    #[inline]
    pub const fn supports_stepped_levels(self) -> bool {
        matches!(self, Self::QcomQueueHint | Self::KgslGmu)
    }

    /// True when the backend applies a direct clock floor (as opposed to ADPF hints or off).
    #[inline]
    pub const fn supports_direct_floor(self) -> bool {
        matches!(
            self,
            Self::QcomQueueHint | Self::KgslGmu | Self::KgslHostDcvs
        )
    }

    /// True when the backend requires periodic re-application to keep the kernel constraint alive.
    #[inline]
    pub const fn needs_periodic_refresh(self) -> bool {
        matches!(self, Self::KgslGmu | Self::KgslHostDcvs)
    }

    /// True when the backend pairs with the host-DCVS keep-awake beat thread.
    #[inline]
    pub const fn needs_beat_thread(self) -> bool {
        matches!(self, Self::KgslHostDcvs)
    }

    /// Default `DM_VK_GPU_FLOOR_AUTO` mode for this backend (`-1` when no direct floor exists).
    #[inline]
    pub const fn default_auto_mode(self) -> i32 {
        match self {
            Self::KgslHostDcvs => 1,
            Self::QcomQueueHint | Self::KgslGmu => 0,
            Self::Adpf | Self::None => -1,
        }
    }

    /// Default `DM_VK_GPU_FLOOR_HI` threshold (ms) for this backend.
    #[inline]
    pub const fn default_hi_ms(self) -> f64 {
        if self.is_binary_host_dcvs() { 1.0 } else { 2.0 }
    }

    /// NUL-terminated label returned for floor state diagnostics.
    #[inline]
    pub const fn state_label_cstr(self) -> &'static [u8] {
        match self {
            Self::QcomQueueHint => b"queue hint\0",
            Self::KgslGmu | Self::KgslHostDcvs => b"KGSL\0",
            Self::Adpf => b"ADPF\0",
            Self::None => b"off\0",
        }
    }

    /// NUL-terminated suffix used in `GPU clock floor<suffix>: ...` log lines.
    #[inline]
    pub const fn log_suffix_cstr(self) -> &'static [u8] {
        match self {
            Self::QcomQueueHint => b"\0",
            Self::KgslGmu | Self::KgslHostDcvs => b" (KGSL)\0",
            Self::Adpf => b" (ADPF)\0",
            Self::None => b"\0",
        }
    }
}

/// Clamp a raw GPU floor percentage into `[0, 100]`.
#[inline]
pub const fn clamp_floor_pct(raw: i32) -> i32 {
    if raw < 0 {
        0
    } else if raw > 100 {
        100
    } else {
        raw
    }
}

/// Apply an active FPS cap to a target frame period (ns), returning the longer period.
#[inline]
pub const fn clamp_period_with_cap(period_ns: i64, cap_fps: i32) -> i64 {
    if cap_fps > 0 {
        let cap_ns = 1_000_000_000i64 / (cap_fps as i64);
        if cap_ns > period_ns {
            return cap_ns;
        }
    }
    period_ns
}

/// Compute the 90th-percentile duration in ms from nanosecond samples.
/// Returns `None` when fewer than 20 samples are available.
pub fn p90_ms_from_ns(samples: &mut [u64]) -> Option<f64> {
    let n = samples.len();
    if n < 20 {
        return None;
    }
    samples.sort_unstable();
    Some(samples[n * 9 / 10] as f64 / 1e6)
}

/// Compute the trimmed mean present interval in ms from nanosecond samples.
///
/// Drops the single largest sample (ignoring one-off loading hitches) and caps
/// every remaining sample at `2 * period_ms`. Returns `None` when fewer than
/// 20 samples are available.
pub fn trimmed_present_avg_ms(samples: &mut [u64], period_ms: f64) -> Option<f64> {
    let n = samples.len();
    if n < 20 {
        return None;
    }
    samples.sort_unstable();
    let cap = (period_ms * 2e6) as u64;
    let mut sum: u64 = 0;
    for &x in &samples[..n - 1] {
        sum = sum.wrapping_add(x.min(cap));
    }
    Some((sum as f64) / ((n - 1) as f64) / 1e6)
}

/// Subtract artificial present-order wait time (`DM_VK_PRESENT_IN_ORDER`) from a
/// frame's recording-start-to-GPU-end span, preserving a non-zero valid sample (>= 1 ns).
#[inline]
pub const fn adjust_span_for_order_wait(raw_ns: u64, order_wait_ns: u64) -> u64 {
    if raw_ns == 0 {
        return 0;
    }
    let adj = raw_ns.saturating_sub(order_wait_ns);
    if adj == 0 { 1 } else { adj }
}

/// Configuration snapshot passed to [`PnGpuFloorController::step`] on each frame.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PnGpuFloorConfig {
    pub backend: PnGpuFloorBackend,
    pub top_pct: i32,
    pub period_ms: f64,
    pub hi_ms: f64,
    /// Negative means unset (use default 5.0 ms / 20% of period for GPU drop).
    pub lo_ms_env: f64,
    /// Negative means unset (use `min(period_ms * 0.03, 0.5)`).
    pub over_ms_env: f64,
    /// Enable 6-frame raise debounce, 65% GPU busy bar, and 600-frame backoff window
    /// on host-DCVS backends (`DM_VK_GPU_FLOOR_SMOOTH`).
    pub smooth_hysteresis: bool,
    /// Enable CPU-bound guard and thermal-throttle cap (`DM_VK_GPU_FLOOR_CPU_GUARD`).
    pub cpu_guard: bool,
}

/// Per-frame timing observations passed to [`PnGpuFloorController::step`].
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PnGpuFloorSample {
    pub frame: u64,
    /// 90th-percentile recording-start-to-GPU-end span (ms), valid when `has_span_p90` is true.
    pub span_p90_ms: f64,
    /// 90th-percentile pure GPU time (ms), valid when `has_gpu_p90` is true.
    pub gpu_p90_ms: f64,
    /// Trimmed mean present-to-present interval (ms), valid when `has_present_avg` is true.
    pub present_avg_ms: f64,
    pub has_span_p90: bool,
    pub has_gpu_p90: bool,
    pub has_present_avg: bool,
    /// True when the phone is holding its main CPU cluster below 65 % of max clock.
    pub cpu_throttled: bool,
}

impl PnGpuFloorSample {
    pub const fn new(
        frame: u64,
        span_p90_ms: Option<f64>,
        gpu_p90_ms: Option<f64>,
        present_avg_ms: Option<f64>,
    ) -> Self {
        Self {
            frame,
            span_p90_ms: match span_p90_ms {
                Some(v) => v,
                None => 0.0,
            },
            gpu_p90_ms: match gpu_p90_ms {
                Some(v) => v,
                None => 0.0,
            },
            present_avg_ms: match present_avg_ms {
                Some(v) => v,
                None => 0.0,
            },
            has_span_p90: span_p90_ms.is_some(),
            has_gpu_p90: gpu_p90_ms.is_some(),
            has_present_avg: present_avg_ms.is_some(),
            cpu_throttled: false,
        }
    }
}

/// Result of a single [`PnGpuFloorController::step`] evaluation.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PnGpuFloorDecision {
    pub cur_pct: i32,
    pub prev_pct: i32,
    pub changed: bool,
    pub span_p90_ms: f64,
    pub period_ms: f64,
}

/// Aggregated statistics snapshot returned by [`PnGpuFloorController::take_stats`].
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PnGpuFloorStats {
    pub total_frames: u64,
    pub bucket_pcts: [f64; 5],
    pub avg_p90_ms: f64,
}

impl PnGpuFloorStats {
    /// Format the human-readable summary matching `vka_floor_stats`.
    pub fn format_line(&self) -> String {
        format!(
            "GPU clock floor (auto): frames at 0/25/50/75/100 %: {:.0}/{:.0}/{:.0}/{:.0}/{:.0} %; recording start to GPU end p90 {:.1} ms on average",
            self.bucket_pcts[0],
            self.bucket_pcts[1],
            self.bucket_pcts[2],
            self.bucket_pcts[3],
            self.bucket_pcts[4],
            self.avg_p90_ms,
        )
    }
}

/// Stateful hysteresis controller for automatic GPU clock floor scaling.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PnGpuFloorController {
    pub cur: i32,
    pub last_f: u64,
    pub changed_f: u64,
    pub hold_until: u64,
    pub backoff: u64,
    pub lowered_f: u64,
    pub gpu_tight: u32,
    pub over_streak: u32,
    pub frame_buckets: [u64; 5],
    pub p90_sum: f64,
    pub p90_n: u64,
    pub cpu_capped: bool,
}

impl Default for PnGpuFloorController {
    fn default() -> Self {
        Self::new()
    }
}

impl PnGpuFloorController {
    pub const fn new() -> Self {
        Self {
            cur: -1,
            last_f: 0,
            changed_f: 0,
            hold_until: 0,
            backoff: 300,
            lowered_f: 0,
            gpu_tight: 0,
            over_streak: 0,
            frame_buckets: [0; 5],
            p90_sum: 0.0,
            p90_n: 0,
            cpu_capped: false,
        }
    }

    #[inline]
    pub const fn current_pct(&self) -> i32 {
        self.cur
    }

    #[inline]
    pub const fn backoff_frames(&self) -> u64 {
        self.backoff
    }

    #[inline]
    pub const fn gpu_tight_streak(&self) -> u32 {
        self.gpu_tight
    }

    /// Evaluate one frame and update hysteresis, backoff, and frame-bucket stats.
    pub fn step(&mut self, cfg: PnGpuFloorConfig, sample: PnGpuFloorSample) -> PnGpuFloorDecision {
        let top = clamp_floor_pct(cfg.top_pct);
        if self.cur < 0 || self.cur > top {
            self.cur = top;
        }
        let f = sample.frame;
        if f == self.last_f {
            return PnGpuFloorDecision {
                cur_pct: self.cur,
                prev_pct: self.cur,
                changed: false,
                span_p90_ms: if sample.has_span_p90 {
                    sample.span_p90_ms
                } else {
                    0.0
                },
                period_ms: cfg.period_ms,
            };
        }
        self.last_f = f;

        if !sample.has_span_p90 {
            return PnGpuFloorDecision {
                cur_pct: self.cur,
                prev_pct: self.cur,
                changed: false,
                span_p90_ms: 0.0,
                period_ms: cfg.period_ms,
            };
        }
        let p90 = sample.span_p90_ms;

        let per = cfg.period_ms;
        let has_gpu = sample.has_gpu_p90;
        let gp90 = if has_gpu { sample.gpu_p90_ms } else { 0.0 };
        let has_pres = sample.has_present_avg;
        let pres_avg = if has_pres { sample.present_avg_ms } else { 0.0 };

        let was = self.cur;
        self.p90_sum += p90;
        self.p90_n = self.p90_n.wrapping_add(1);

        let host_bin = cfg.backend.is_binary_host_dcvs();
        let cpu_guard = cfg.cpu_guard;
        self.cpu_capped = if cpu_guard && sample.cpu_throttled && has_gpu {
            if self.cpu_capped {
                gp90 < per * 0.80
            } else {
                gp90 < per * 0.72
            }
        } else {
            false
        };
        let eff_top = if self.cpu_capped {
            if host_bin { 0 } else { top.min(50) }
        } else {
            top
        };
        let lo = if cfg.lo_ms_env >= 0.0 {
            cfg.lo_ms_env
        } else {
            5.0
        };
        let over = if cfg.over_ms_env >= 0.0 {
            cfg.over_ms_env
        } else {
            (per * 0.03).min(0.5)
        };
        let gpu_lo = if cfg.lo_ms_env >= 0.0 {
            lo
        } else {
            lo.min(per * 0.20)
        };
        let gpu_hi = (per * 0.06).min(1.0);

        if host_bin && self.cur == 0 && has_gpu && p90 > per + over && gp90 > per - gpu_hi {
            self.gpu_tight = self.gpu_tight.wrapping_add(1);
        } else {
            self.gpu_tight = 0;
        }

        let gpu_busy_ratio = if cfg.smooth_hysteresis {
            0.65
        } else if cpu_guard {
            0.60
        } else {
            0.40
        };
        let gpu_busy_enough = !has_gpu || gp90 >= per * gpu_busy_ratio;
        let host_over_raw =
            p90 > per + over && (!has_pres || pres_avg > per + over) && gpu_busy_enough;
        if host_bin && cfg.smooth_hysteresis && self.cur == 0 && host_over_raw {
            self.over_streak = self.over_streak.wrapping_add(1);
        } else {
            self.over_streak = 0;
        }
        let host_raise = if cfg.smooth_hysteresis {
            (p90 > per + over && self.gpu_tight >= 60) || self.over_streak >= 6
        } else {
            p90 > per + over
                && (((!has_pres || pres_avg > per + over) && gpu_busy_enough)
                    || self.gpu_tight >= 60)
        };
        let host_drop = p90 < per - lo
            || (has_gpu
                && gp90 < per - gpu_lo
                && if has_pres {
                    pres_avg <= per + over
                } else {
                    p90 <= per + over
                });

        let min_hold: u64 = if host_bin && self.changed_f > 0 {
            180
        } else {
            60
        };
        let fail_win: u64 = if host_bin {
            if cfg.smooth_hysteresis { 600 } else { 180 }
        } else {
            300
        };

        // A floor in steps: the span may be longer than the period of a game that holds its rate (recording and GPU overlap),
        // so the GPU's own time says how much clock is left over. A step lower is taken only where that time, stretched to
        // the lower clock, still fits. (The governor may run above the floor: the time counts as the highest clock's.) The last step stays: a GPU woken by its governor alone takes several times as long for
        // the first frames of a heavy scene.
        let load = if has_gpu { gp90 } else { p90 };
        let lower = (self.cur - 25).max(top.min(25));
        let fits_lower = has_pres && load * f64::from(top) <= (per - cfg.hi_ms) * f64::from(lower);
        if !host_bin {
            // (0 after a critical temperature: the last step again once the cap allows it)
            self.cur = self.cur.max(eff_top.min(25));
        }
        // A late game may be one that waits for its own GPU end: every bit of clock counts, however short the GPU's time
        // (unless cpu_guard holds back clearly CPU-bound frames so GPU heat does not deepen CPU throttling).
        let late = has_pres && pres_avg > per + over;
        let cpu_bound_late = cpu_guard && has_gpu && gp90 < per * 0.55;
        let stepped_late_jump = !host_bin && late && !cpu_bound_late;

        if self.cur > eff_top || host_raise || stepped_late_jump {
            self.cur = eff_top;
        } else if host_bin {
            if self.cur > 0
                && host_drop
                && f.wrapping_sub(self.changed_f) >= min_hold
                && f >= self.hold_until
            {
                self.cur = 0;
                self.lowered_f = f;
            }
        } else if load > per - cfg.hi_ms {
            self.cur = (self.cur + 25).min(eff_top);
        } else if self.cur > lower
            && fits_lower
            && f.wrapping_sub(self.changed_f) >= 60
            && f >= self.hold_until
        {
            self.cur = lower;
            self.lowered_f = f;
        }

        if self.cur > was && self.lowered_f != 0 && f.wrapping_sub(self.lowered_f) < fail_win {
            self.hold_until = f.wrapping_add(self.backoff);
            self.backoff = self.backoff.wrapping_mul(2).min(4800);
            self.lowered_f = 0;
        }
        if self.lowered_f != 0 && f.wrapping_sub(self.lowered_f) > 600 {
            self.backoff = 300;
            self.lowered_f = 0;
        }

        let changed = self.cur != was;
        if changed {
            self.changed_f = f;
        }

        let bucket = ((self.cur / 25).clamp(0, 4)) as usize;
        self.frame_buckets[bucket] = self.frame_buckets[bucket].wrapping_add(1);

        PnGpuFloorDecision {
            cur_pct: self.cur,
            prev_pct: was,
            changed,
            span_p90_ms: p90,
            period_ms: per,
        }
    }

    /// Snapshot and reset the accumulated frame histogram and average p90 span.
    pub fn take_stats(&mut self) -> Option<PnGpuFloorStats> {
        let mut total: u64 = 0;
        for &c in &self.frame_buckets {
            total = total.wrapping_add(c);
        }
        if total == 0 {
            return None;
        }
        let mut pcts = [0.0; 5];
        for (pct, &count) in pcts.iter_mut().zip(self.frame_buckets.iter()) {
            *pct = 100.0 * (count as f64) / (total as f64);
        }
        let avg_p90_ms = if self.p90_n != 0 {
            self.p90_sum / (self.p90_n as f64)
        } else {
            0.0
        };
        self.p90_sum = 0.0;
        self.p90_n = 0;
        self.frame_buckets = [0; 5];
        Some(PnGpuFloorStats {
            total_frames: total,
            bucket_pcts: pcts,
            avg_p90_ms,
        })
    }
}

/// Initializes a [`PnGpuFloorController`] in place.
///
/// # Safety
/// `ctl` is null or points to writable storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_gpu_floor_init(ctl: *mut PnGpuFloorController) {
    // SAFETY: caller guarantees `ctl` is null or valid for writes.
    if let Some(c) = unsafe { ctl.as_mut() } {
        *c = PnGpuFloorController::new();
    }
}

/// Evaluates one frame of the GPU clock floor hysteresis controller.
///
/// Returns `false` if any pointer is null or if evaluation panics.
///
/// # Safety
/// `ctl`, `cfg`, `sample`, and `out` are null or point to valid objects.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_gpu_floor_step(
    ctl: *mut PnGpuFloorController,
    cfg: *const PnGpuFloorConfig,
    sample: *const PnGpuFloorSample,
    out: *mut PnGpuFloorDecision,
) -> bool {
    // SAFETY: caller guarantees pointers are null or valid.
    let (Some(c), Some(cfg), Some(sample), Some(out)) = (
        unsafe { ctl.as_mut() },
        unsafe { cfg.as_ref() },
        unsafe { sample.as_ref() },
        unsafe { out.as_mut() },
    ) else {
        return false;
    };
    match catch_unwind(AssertUnwindSafe(|| c.step(*cfg, *sample))) {
        Ok(decision) => {
            *out = decision;
            true
        }
        Err(_) => false,
    }
}

/// Snapshots and resets the accumulated floor stats into `*out`.
///
/// Returns `true` when at least one frame was recorded, `false` otherwise or on null pointers.
///
/// # Safety
/// `ctl` and `out` are null or point to valid objects.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_gpu_floor_take_stats(
    ctl: *mut PnGpuFloorController,
    out: *mut PnGpuFloorStats,
) -> bool {
    // SAFETY: caller guarantees pointers are null or valid.
    let (Some(c), Some(out)) = (unsafe { ctl.as_mut() }, unsafe { out.as_mut() }) else {
        return false;
    };
    match catch_unwind(AssertUnwindSafe(|| c.take_stats())) {
        Ok(Some(stats)) => {
            *out = stats;
            true
        }
        _ => false,
    }
}

/// Computes the 90th-percentile duration in ms from nanosecond samples (sorts in place).
///
/// Returns `false` when fewer than 20 samples are provided or on null pointers.
///
/// # Safety
/// `samples` must be valid for `len` mutable `u64` elements when `len > 0`; `out_ms` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_gpu_floor_p90_ms(
    samples: *mut u64,
    len: usize,
    out_ms: *mut f64,
) -> bool {
    if samples.is_null() || len < 20 {
        return false;
    }
    // SAFETY: caller guarantees `samples` is valid for `len` mutable elements and `out_ms` is null or writable.
    let Some(out) = (unsafe { out_ms.as_mut() }) else {
        return false;
    };
    let slice = unsafe { core::slice::from_raw_parts_mut(samples, len) };
    match p90_ms_from_ns(slice) {
        Some(v) => {
            *out = v;
            true
        }
        None => false,
    }
}

/// Computes the trimmed mean present interval in ms from nanosecond samples (sorts in place).
///
/// Drops the single largest sample and caps remaining samples at `2 * period_ms`.
/// Returns `false` when fewer than 20 samples are provided or on null pointers.
///
/// # Safety
/// `samples` must be valid for `len` mutable `u64` elements when `len > 0`; `out_ms` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_gpu_floor_trimmed_present_avg_ms(
    samples: *mut u64,
    len: usize,
    period_ms: f64,
    out_ms: *mut f64,
) -> bool {
    if samples.is_null() || len < 20 {
        return false;
    }
    // SAFETY: caller guarantees `samples` is valid for `len` mutable elements and `out_ms` is null or writable.
    let Some(out) = (unsafe { out_ms.as_mut() }) else {
        return false;
    };
    let slice = unsafe { core::slice::from_raw_parts_mut(samples, len) };
    match trimmed_present_avg_ms(slice, period_ms) {
        Some(v) => {
            *out = v;
            true
        }
        None => false,
    }
}

/// Applies an active FPS cap to a target frame period (ns), returning the longer period.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_gpu_floor_clamp_period(period_ns: i64, cap_fps: i32) -> i64 {
    clamp_period_with_cap(period_ns, cap_fps)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host_cfg(period_ms: f64) -> PnGpuFloorConfig {
        PnGpuFloorConfig {
            backend: PnGpuFloorBackend::KgslHostDcvs,
            top_pct: 100,
            period_ms,
            hi_ms: 1.0,
            lo_ms_env: -1.0,
            over_ms_env: -1.0,
            smooth_hysteresis: false,
            cpu_guard: false,
        }
    }

    fn host_smooth_cfg(period_ms: f64) -> PnGpuFloorConfig {
        PnGpuFloorConfig {
            smooth_hysteresis: true,
            ..host_cfg(period_ms)
        }
    }

    fn stepped_cfg(period_ms: f64) -> PnGpuFloorConfig {
        PnGpuFloorConfig {
            backend: PnGpuFloorBackend::QcomQueueHint,
            top_pct: 100,
            period_ms,
            hi_ms: 2.0,
            lo_ms_env: -1.0,
            over_ms_env: -1.0,
            smooth_hysteresis: false,
            cpu_guard: false,
        }
    }

    #[test]
    fn backend_kind_capabilities_separate_driver_modes() {
        assert!(!PnGpuFloorBackend::QcomQueueHint.is_binary_host_dcvs());
        assert!(PnGpuFloorBackend::QcomQueueHint.supports_stepped_levels());
        assert!(!PnGpuFloorBackend::QcomQueueHint.needs_periodic_refresh());
        assert_eq!(PnGpuFloorBackend::QcomQueueHint.default_auto_mode(), 0);
        assert_eq!(
            PnGpuFloorBackend::QcomQueueHint.state_label_cstr(),
            b"queue hint\0"
        );

        assert!(!PnGpuFloorBackend::KgslGmu.is_binary_host_dcvs());
        assert!(PnGpuFloorBackend::KgslGmu.supports_stepped_levels());
        assert!(PnGpuFloorBackend::KgslGmu.needs_periodic_refresh());
        assert!(!PnGpuFloorBackend::KgslGmu.needs_beat_thread());
        assert_eq!(PnGpuFloorBackend::KgslGmu.default_auto_mode(), 0);

        assert!(PnGpuFloorBackend::KgslHostDcvs.is_binary_host_dcvs());
        assert!(!PnGpuFloorBackend::KgslHostDcvs.supports_stepped_levels());
        assert!(PnGpuFloorBackend::KgslHostDcvs.needs_periodic_refresh());
        assert!(PnGpuFloorBackend::KgslHostDcvs.needs_beat_thread());
        assert_eq!(PnGpuFloorBackend::KgslHostDcvs.default_auto_mode(), 1);
        assert_eq!(PnGpuFloorBackend::KgslHostDcvs.default_hi_ms(), 1.0);

        assert!(!PnGpuFloorBackend::Adpf.supports_direct_floor());
        assert_eq!(PnGpuFloorBackend::Adpf.default_auto_mode(), -1);
        assert_eq!(PnGpuFloorBackend::Adpf.state_label_cstr(), b"ADPF\0");

        assert!(!PnGpuFloorBackend::None.supports_direct_floor());
        assert_eq!(PnGpuFloorBackend::None.state_label_cstr(), b"off\0");
    }

    /// Persona 5 Royal on an Adreno 825 with Turnip, 60 fps on a 120 Hz panel (24 December), a window of its log a
    /// row: frames, fps, GPU busy p90, span p90. The floor aims at 16.7 ms and not at the 2 or 3 refreshes a frame is
    /// shown for, so it is at the top in every late window
    #[test]
    fn a_late_game_on_a_120_hz_panel_gets_the_whole_floor() {
        const LOG: [(u64, f64, f64, f64); 9] = [
            (301, 60.0, 13.2, 18.7),
            (296, 59.1, 12.4, 17.9),
            (197, 39.3, 26.4, 52.6),
            (257, 51.3, 24.6, 46.7),
            (259, 51.8, 24.6, 47.2),
            (233, 46.5, 25.4, 49.0),
            (196, 39.2, 25.5, 50.2),
            (277, 55.2, 17.1, 31.9),
            (244, 48.5, 25.3, 48.5),
        ];
        let (cfg, mut f) = (host_cfg(1000.0 / 60.0), 0);
        let mut ctl = PnGpuFloorController::new();
        for (frames, fps, gpu, span) in LOG {
            let mut top = 0;
            for _ in 0..frames {
                f += 1;
                let sample = PnGpuFloorSample::new(f, Some(span), Some(gpu), Some(1000.0 / fps));
                top += u64::from(ctl.step(cfg, sample).cur_pct == 100);
            }
            if fps < 58.0 {
                assert_eq!(top, frames, "{fps} fps");
            }
        }
    }

    #[test]
    fn p90_ms_requires_20_samples_and_picks_90th_percentile() {
        let mut short = [10_000_000u64; 19];
        assert_eq!(p90_ms_from_ns(&mut short), None);

        let mut v = [0u64; 30];
        for (i, slot) in v.iter_mut().enumerate() {
            *slot = ((30 - i) as u64) * 1_000_000;
        }
        assert_eq!(p90_ms_from_ns(&mut v), Some(28.0));
    }

    #[test]
    fn trimmed_present_avg_drops_single_loading_hitch_and_caps_outliers() {
        let mut short = [33_333_333u64; 19];
        assert_eq!(trimmed_present_avg_ms(&mut short, 33.33), None);

        let mut v = [33_000_000u64; 20];
        v[7] = 500_000_000;
        let avg = trimmed_present_avg_ms(&mut v, 33.33).unwrap();
        assert!((avg - 33.0).abs() < 1e-6, "got {avg}");

        let mut v2 = [33_000_000u64; 20];
        v2[0] = 500_000_000;
        v2[1] = 400_000_000;
        let avg2 = trimmed_present_avg_ms(&mut v2, 33.33).unwrap();
        let expected = (18.0 * 33.0 + 66.66) / 19.0;
        assert!(
            (avg2 - expected).abs() < 1e-3,
            "got {avg2}, expected {expected}"
        );
    }

    #[test]
    fn host_dcvs_steady_30fps_drops_to_zero_and_stays_at_zero() {
        let mut ctl = PnGpuFloorController::new();
        let cfg = host_cfg(33.333);

        for f in 1..60u64 {
            let d = ctl.step(
                cfg,
                PnGpuFloorSample::new(f, Some(15.0), Some(14.0), Some(33.33)),
            );
            assert_eq!(d.cur_pct, 100);
            assert!(!d.changed);
        }
        let d60 = ctl.step(
            cfg,
            PnGpuFloorSample::new(60, Some(15.0), Some(14.0), Some(33.33)),
        );
        assert_eq!(d60.cur_pct, 0);
        assert!(d60.changed);

        for f in 61..300u64 {
            let d = ctl.step(
                cfg,
                PnGpuFloorSample::new(f, Some(28.0), Some(20.0), Some(33.33)),
            );
            assert_eq!(d.cur_pct, 0);
        }
    }

    #[test]
    fn host_dcvs_cpu_bound_overlap_does_not_boost() {
        let mut ctl = PnGpuFloorController::new();
        let cfg = host_cfg(33.333);

        assert_eq!(
            ctl.step(
                cfg,
                PnGpuFloorSample::new(60, Some(15.0), Some(12.0), Some(33.33)),
            )
            .cur_pct,
            0
        );

        for f in 61..200u64 {
            let d = ctl.step(
                cfg,
                PnGpuFloorSample::new(f, Some(42.0), Some(8.0), Some(42.0)),
            );
            assert_eq!(d.cur_pct, 0, "unexpected boost at frame {f}");
            assert_eq!(ctl.gpu_tight_streak(), 0);
        }
    }

    #[test]
    fn host_dcvs_sustained_gpu_tight_boosts_after_60_frames() {
        let mut ctl = PnGpuFloorController::new();
        let cfg = host_cfg(33.333);

        assert_eq!(
            ctl.step(
                cfg,
                PnGpuFloorSample::new(60, Some(14.0), Some(12.0), Some(33.33)),
            )
            .cur_pct,
            0
        );

        for i in 1..60u64 {
            let d = ctl.step(
                cfg,
                PnGpuFloorSample::new(60 + i, Some(35.0), Some(33.0), Some(33.33)),
            );
            assert_eq!(d.cur_pct, 0, "boosted early at streak {i}");
        }
        let d60 = ctl.step(
            cfg,
            PnGpuFloorSample::new(120, Some(35.0), Some(33.0), Some(33.33)),
        );
        assert_eq!(d60.cur_pct, 100);
        assert!(d60.changed);
    }

    #[test]
    fn host_dcvs_backoff_doubles_caps_at_4800_and_resets_after_600_clean_frames() {
        let mut ctl = PnGpuFloorController::new();
        let cfg = host_cfg(16.667);

        let drop_s = |frame| PnGpuFloorSample::new(frame, Some(8.0), Some(7.0), Some(16.67));
        let raise_s = |frame| PnGpuFloorSample::new(frame, Some(20.0), Some(16.0), Some(20.0));

        assert_eq!(ctl.step(cfg, drop_s(60)).cur_pct, 0);
        assert_eq!(ctl.step(cfg, raise_s(70)).cur_pct, 100);
        assert_eq!(ctl.backoff_frames(), 600);

        assert_eq!(ctl.step(cfg, drop_s(369)).cur_pct, 100);
        assert_eq!(ctl.step(cfg, drop_s(370)).cur_pct, 0);
        assert_eq!(ctl.step(cfg, raise_s(380)).cur_pct, 100);
        assert_eq!(ctl.backoff_frames(), 1200);

        assert_eq!(ctl.step(cfg, drop_s(980)).cur_pct, 0);
        assert_eq!(ctl.step(cfg, raise_s(990)).cur_pct, 100);
        assert_eq!(ctl.backoff_frames(), 2400);

        assert_eq!(ctl.step(cfg, drop_s(2190)).cur_pct, 0);
        assert_eq!(ctl.step(cfg, raise_s(2200)).cur_pct, 100);
        assert_eq!(ctl.backoff_frames(), 4800);

        assert_eq!(ctl.step(cfg, drop_s(4600)).cur_pct, 0);
        assert_eq!(ctl.step(cfg, raise_s(4610)).cur_pct, 100);
        assert_eq!(ctl.backoff_frames(), 4800);

        assert_eq!(ctl.step(cfg, drop_s(9410)).cur_pct, 0);
        assert_eq!(ctl.step(cfg, drop_s(10011)).cur_pct, 0);
        assert_eq!(ctl.backoff_frames(), 300);
    }

    /// A game whose frame takes `work` ms of the GPU at its highest clock, on a governor that stays at the floor. `serial`: the
    /// CPU's ms of a game that waits for its own GPU end; else recording and GPU overlap, and the span is longer than the
    /// period. Returns the floor after each frame, and how many frames were late.
    fn play(
        ctl: &mut PnGpuFloorController,
        from: u64,
        frames: u64,
        (per, work, serial): (f64, f64, Option<f64>),
    ) -> (Vec<i32>, u64) {
        let (cfg, mut late, mut all) = (stepped_cfg(per), 0, vec![]);
        let (mut gpu, mut shown, mut span) = (vec![work; 30], vec![per; 30], vec![work; 30]);
        for f in from..from + frames {
            let at = f as usize % 30;
            // (before the first step the floor is the whole one)
            let clock = match ctl.current_pct() {
                ..0 => 100,
                pct => pct.max(25),
            };
            let took = work * 100.0 / f64::from(clock);
            let frame = took + serial.unwrap_or(0.0);
            (gpu[at], shown[at]) = (took, frame.max(per));
            span[at] = took + serial.unwrap_or(12.0);
            late += u64::from(frame > per);
            let p90 = |of: &[f64]| {
                let mut sorted = of.to_vec();
                sorted.sort_by(f64::total_cmp);
                Some(sorted[27])
            };
            let mean = shown.iter().sum::<f64>() / 30.0;
            let sample = PnGpuFloorSample::new(f, p90(&span), p90(&gpu), Some(mean));
            all.push(ctl.step(cfg, sample).cur_pct);
        }
        (all, late)
    }

    #[test]
    fn a_floor_in_steps_goes_down_while_the_game_holds_its_rate() {
        // half of the frame at the highest clock (43 minutes of a run on an Adreno 840): 75 %, and never a late frame
        let mut ctl = PnGpuFloorController::new();
        let (floor, late) = play(&mut ctl, 1, 3600, (16.667, 8.4, None));
        assert_eq!((floor[30], late), (100, 0));
        assert!(floor[70..].iter().all(|&p| p == 75));
        // a menu: as far as its time fits, were it the highest clock's
        let (floor, late) = play(&mut ctl, 4000, 600, (16.667, 2.0, None));
        assert_eq!((floor[599], late), (50, 0));
        // no room: nothing is taken
        let mut ctl = PnGpuFloorController::new();
        let (floor, _) = play(&mut ctl, 1, 3600, (16.667, 12.5, None));
        assert!(floor.iter().all(|&p| p == 100));
        // at a limit of 30 there is twice the time
        let mut ctl = PnGpuFloorController::new();
        let (floor, late) = play(&mut ctl, 1, 3600, (33.333, 12.5, None));
        assert_eq!((floor[3599], late), (75, 0));
        // under a thermal cap of 40 %, then of 0, then without
        let mut ctl = PnGpuFloorController::new();
        let cfg = PnGpuFloorConfig {
            top_pct: 40,
            ..stepped_cfg(16.667)
        };
        for f in 1..400 {
            ctl.step(
                cfg,
                PnGpuFloorSample::new(f, Some(9.0), Some(3.0), Some(16.67)),
            );
        }
        assert_eq!(ctl.current_pct(), 25);
        let off = PnGpuFloorConfig { top_pct: 0, ..cfg };
        for f in 400..800 {
            let slow = PnGpuFloorSample::new(f, Some(28.0), Some(15.9), Some(25.0));
            assert_eq!(ctl.step(off, slow).cur_pct, 0);
        }
        let calm = PnGpuFloorSample::new(800, Some(9.0), Some(3.0), Some(16.67));
        assert_eq!(ctl.step(cfg, calm).cur_pct, 25);
    }

    #[test]
    fn a_floor_in_steps_is_back_at_the_top_when_the_game_is_late() {
        let mut ctl = PnGpuFloorController::new();
        play(&mut ctl, 1, 600, (16.667, 1.5, None));
        assert_eq!(ctl.current_pct(), 25);
        let (floor, late) = play(&mut ctl, 601, 600, (16.667, 12.0, None));
        let top = floor.iter().position(|&p| p == 100).unwrap();
        assert!(top <= 10 && late <= 10, "{top} {late}");
        assert!(floor[top..].iter().all(|&p| p == 100));
        // a game that waits for its own GPU end, 11.5 ms of CPU and 1.5 of GPU: too slow at 25 %, though the GPU is hardly
        // busy. Each try is further from the next
        let mut ctl = PnGpuFloorController::new();
        let (floor, late) = play(&mut ctl, 1, 36_000, (16.667, 1.5, Some(11.5)));
        assert!(late < 400, "{late}");
        let ends = &floor[floor.len() - 4000..];
        assert!(ends.iter().filter(|&&p| p > 25).count() > 3000);
        // late at any clock, as in a game that steps between rates by itself: the highest one stays
        let mut ctl = PnGpuFloorController::new();
        let (floor, _) = play(&mut ctl, 1, 3600, (16.667, 8.0, Some(14.0)));
        assert!(floor[40..].iter().all(|&p| p == 100));
    }

    #[test]
    fn smooth_host_dcvs_ignores_light_menu_and_brief_60hz_jitter() {
        let mut ctl = PnGpuFloorController::new();
        let cfg = host_smooth_cfg(16.667);

        assert_eq!(
            ctl.step(
                cfg,
                PnGpuFloorSample::new(60, Some(9.0), Some(7.7), Some(16.67)),
            )
            .cur_pct,
            0
        );

        for f in 61..120u64 {
            let d = ctl.step(
                cfg,
                PnGpuFloorSample::new(f, Some(20.0), Some(7.7), Some(20.0)),
            );
            assert_eq!(d.cur_pct, 0, "false boost on light menu at frame {f}");
        }

        for f in 120..123u64 {
            let d = ctl.step(
                cfg,
                PnGpuFloorSample::new(f, Some(17.5), Some(12.1), Some(17.5)),
            );
            assert_eq!(d.cur_pct, 0, "boosted on brief jitter at frame {f}");
        }
        assert_eq!(
            ctl.step(
                cfg,
                PnGpuFloorSample::new(123, Some(15.0), Some(12.1), Some(16.67)),
            )
            .cur_pct,
            0
        );
    }

    #[test]
    fn smooth_host_dcvs_boosts_on_sustained_overload_and_backs_off_within_600_frames() {
        let mut ctl = PnGpuFloorController::new();
        let cfg = host_smooth_cfg(16.667);

        assert_eq!(
            ctl.step(
                cfg,
                PnGpuFloorSample::new(60, Some(9.0), Some(8.0), Some(16.67)),
            )
            .cur_pct,
            0
        );

        for i in 0..5u64 {
            let d = ctl.step(
                cfg,
                PnGpuFloorSample::new(310 + i, Some(19.0), Some(14.0), Some(19.0)),
            );
            assert_eq!(d.cur_pct, 0);
        }
        let d6 = ctl.step(
            cfg,
            PnGpuFloorSample::new(315, Some(19.0), Some(14.0), Some(19.0)),
        );
        assert_eq!(d6.cur_pct, 100);
        assert!(d6.changed);
        assert_eq!(ctl.backoff_frames(), 600);
    }

    #[test]
    fn ffi_handles_null_pointers_and_matches_rust_api() {
        let mut ctl = PnGpuFloorController::new();
        let cfg = host_smooth_cfg(16.667);
        let sample = PnGpuFloorSample::new(60, Some(9.0), Some(8.0), Some(16.67));
        let mut decision = PnGpuFloorDecision {
            cur_pct: -1,
            prev_pct: -1,
            changed: false,
            span_p90_ms: 0.0,
            period_ms: 0.0,
        };
        let mut stats = PnGpuFloorStats {
            total_frames: 0,
            bucket_pcts: [0.0; 5],
            avg_p90_ms: 0.0,
        };

        unsafe {
            pn_sched_gpu_floor_init(core::ptr::null_mut());
            pn_sched_gpu_floor_init(&mut ctl);
            assert!(!pn_sched_gpu_floor_step(
                core::ptr::null_mut(),
                &cfg,
                &sample,
                &mut decision
            ));
            assert!(pn_sched_gpu_floor_step(
                &mut ctl,
                &cfg,
                &sample,
                &mut decision
            ));
            assert_eq!(decision.cur_pct, 0);
            assert!(decision.changed);
            assert!(pn_sched_gpu_floor_take_stats(&mut ctl, &mut stats));
            assert_eq!(stats.total_frames, 1);
            assert!(!pn_sched_gpu_floor_take_stats(&mut ctl, &mut stats));
            let mut samples = [16_500_000u64; 20];
            let mut p90 = 0.0f64;
            assert!(pn_sched_gpu_floor_p90_ms(
                samples.as_mut_ptr(),
                samples.len(),
                &mut p90
            ));
            assert!((p90 - 16.5).abs() < 1e-6);
            let mut avg = 0.0f64;
            assert!(pn_sched_gpu_floor_trimmed_present_avg_ms(
                samples.as_mut_ptr(),
                samples.len(),
                16.667,
                &mut avg
            ));
            assert!((avg - 16.5).abs() < 1e-6);
        }
        assert_eq!(pn_sched_gpu_floor_clamp_period(16_666_667, 30), 33_333_333);
    }

    #[test]
    fn cpu_guard_raises_host_dcvs_gpu_busy_ratio_to_0_60() {
        let per = 16.667;
        let mid_gpu = per * 0.50; // between 0.40 and 0.60
        let sample = |frame| PnGpuFloorSample::new(frame, Some(22.0), Some(mid_gpu), Some(22.0));

        // With cpu_guard=false (0.40 ratio), 50 % GPU busy raises to 100 %.
        let mut unguarded = PnGpuFloorController::new();
        let cfg_off = host_cfg(per);
        assert_eq!(
            unguarded
                .step(
                    cfg_off,
                    PnGpuFloorSample::new(60, Some(8.0), Some(6.0), Some(16.67))
                )
                .cur_pct,
            0
        );
        assert_eq!(unguarded.step(cfg_off, sample(61)).cur_pct, 100);

        // With cpu_guard=true (0.60 ratio), 50 % GPU busy stays at 0 %.
        let mut guarded = PnGpuFloorController::new();
        let cfg_on = PnGpuFloorConfig {
            cpu_guard: true,
            ..host_cfg(per)
        };
        assert_eq!(
            guarded
                .step(
                    cfg_on,
                    PnGpuFloorSample::new(60, Some(8.0), Some(6.0), Some(16.67))
                )
                .cur_pct,
            0
        );
        assert_eq!(guarded.step(cfg_on, sample(61)).cur_pct, 0);

        // Above 0.60 GPU busy still raises when cpu_guard=true.
        assert_eq!(
            guarded
                .step(
                    cfg_on,
                    PnGpuFloorSample::new(62, Some(22.0), Some(per * 0.61), Some(22.0))
                )
                .cur_pct,
            100
        );

        // smooth_hysteresis keeps its 0.65 ratio even with cpu_guard=true.
        let mut smooth = PnGpuFloorController::new();
        let cfg_smooth = PnGpuFloorConfig {
            cpu_guard: true,
            ..host_smooth_cfg(per)
        };
        assert_eq!(
            smooth
                .step(
                    cfg_smooth,
                    PnGpuFloorSample::new(60, Some(8.0), Some(6.0), Some(16.67))
                )
                .cur_pct,
            0
        );
        for f in 61..70u64 {
            assert_eq!(
                smooth
                    .step(
                        cfg_smooth,
                        PnGpuFloorSample::new(f, Some(22.0), Some(per * 0.62), Some(22.0))
                    )
                    .cur_pct,
                0
            );
        }
    }

    #[test]
    fn cpu_guard_skips_stepped_late_jump_when_cpu_bound() {
        let per = 16.667;
        let cfg_on = PnGpuFloorConfig {
            cpu_guard: true,
            ..stepped_cfg(per)
        };
        let mut ctl = PnGpuFloorController::new();
        ctl.cur = 25;
        // Late frame (pres_avg > per + over) with gp90 < 0.55 * per: stays at 25 %.
        let d = ctl.step(
            cfg_on,
            PnGpuFloorSample::new(60, Some(24.0), Some(per * 0.45), Some(24.0)),
        );
        assert_eq!(d.cur_pct, 25);

        // Same late frame with gp90 >= 0.55 * per jumps back to 100 %.
        let d2 = ctl.step(
            cfg_on,
            PnGpuFloorSample::new(61, Some(24.0), Some(per * 0.55), Some(24.0)),
        );
        assert_eq!(d2.cur_pct, 100);
    }

    #[test]
    fn cpu_guard_throttled_caps_stepped_at_50_and_drops_host_dcvs_to_0() {
        let per = 16.667;
        let throttled = |f, gp90| PnGpuFloorSample {
            cpu_throttled: true,
            ..PnGpuFloorSample::new(f, Some(22.0), Some(gp90), Some(22.0))
        };

        // Stepped backend (QcomQueueHint & KgslGmu) caps at 50 % below 0.72 * per and stays capped until 0.80 * per.
        for backend in [PnGpuFloorBackend::QcomQueueHint, PnGpuFloorBackend::KgslGmu] {
            let cfg = PnGpuFloorConfig {
                backend,
                cpu_guard: true,
                ..stepped_cfg(per)
            };
            let mut ctl = PnGpuFloorController::new();
            let d1 = ctl.step(cfg, throttled(1, per * 0.60));
            assert_eq!(d1.cur_pct, 50, "{backend:?} should cap to 50 %");
            assert!(d1.changed);

            // Hysteresis band [0.72, 0.80): stays capped at 50 % (no oscillation around 0.75).
            let d_mid = ctl.step(cfg, throttled(2, per * 0.75));
            assert_eq!(
                d_mid.cur_pct, 50,
                "{backend:?} should stay capped inside hysteresis band"
            );
            let d_high_band = ctl.step(cfg, throttled(3, per * 0.79));
            assert_eq!(
                d_high_band.cur_pct, 50,
                "{backend:?} should stay capped below 0.80 * per"
            );

            // Truly GPU-bound (gp90 >= 0.80 * per) exits cap and raises to 100 %.
            let d2 = ctl.step(cfg, throttled(4, per * 0.80));
            assert_eq!(
                d2.cur_pct, 100,
                "{backend:?} should allow 100 % when GPU-bound"
            );

            // Once uncapped, 0.75 * per does not re-enter the cap (entry requires < 0.72 * per).
            let d3 = ctl.step(cfg, throttled(5, per * 0.75));
            assert_eq!(d3.cur_pct, 100, "{backend:?} should not oscillate at 0.75");
        }

        // Host-DCVS backend drops to 0 % below 0.72 * per and stays capped until 0.80 * per.
        let cfg_host = PnGpuFloorConfig {
            cpu_guard: true,
            ..host_cfg(per)
        };
        let mut hctl = PnGpuFloorController::new();
        let hd1 = hctl.step(cfg_host, throttled(1, per * 0.70));
        assert_eq!(hd1.cur_pct, 0);
        assert!(hd1.changed);
        assert_eq!(hctl.step(cfg_host, throttled(2, per * 0.75)).cur_pct, 0);
        assert_eq!(hctl.step(cfg_host, throttled(3, per * 0.79)).cur_pct, 0);

        // Truly GPU-bound (gp90 >= 0.80 * per) can still raise to 100 %.
        let hd2 = hctl.step(cfg_host, throttled(4, per * 0.80));
        assert_eq!(hd2.cur_pct, 100);
        // Once uncapped, 0.75 * per does not re-enter the cap.
        assert_eq!(hctl.step(cfg_host, throttled(5, per * 0.75)).cur_pct, 100);
    }
}
