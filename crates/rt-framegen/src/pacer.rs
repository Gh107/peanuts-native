// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Closed-loop LSFG frame-generation pacer ported to Rust from
// engine/gfx/vk_android/lsfg/lsfg_pacer.c and retired vka_fg_pace.h (Eden / lsfg-vk).

use core::ffi::c_void;

pub const PN_LSFG_MAX_GENERATIONS: usize = 3;

const INTERVAL_SMOOTHING: f32 = 0.25;
const MINIMUM_BASE_RATE: f32 = 10.0;
const BURST_CADENCE_RATIO: f32 = 3.0;
const BURST_TARGET_RATIO: f32 = 2.0;
const PROBE_THROUGHPUT_TOLERANCE: f32 = 0.95;
const PROBE_BASE_COLLAPSE_RATIO: f32 = 0.70;
const PROBE_MARGINAL_GAIN: f32 = 1.15;
const TARGET_SATISFIED_RATIO: f32 = 0.95;
const UNLOADED_BASE_RETENTION: f32 = 0.75;
const CREDIT_EPSILON: f32 = 1.0e-4;
const MAX_PROBE_FAILURES: u32 = 4;
const STABILIZATION_DURATION: f64 = 1.0;
const PROBE_DURATION: f64 = 1.0;
const DEFICIT_DURATION: f64 = 1.0;
const PROBE_STEP_DELAY: f64 = 0.25;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PnFgPacer {
    pub last_frame: f64,
    pub stable_until: f64,
    pub probe_until: f64,
    pub next_probe: f64,
    pub deficit_since: f64,
    pub smoothed_interval: f32,
    pub output_credit: f32,
    pub probe_base_rate: f32,
    pub unloaded_base_rate: f32,
    pub issued: usize,
    pub probe_previous_limit: usize,
    pub limit: usize,
    pub probe_failures: u32,
    pub burst_streak: u32,
    pub below_since: f64,
    pub min_base: f32,
    pub decoupled: bool,
    pub frame_count: u64,
    pub warm_streak: u32,
    pub prev_ng: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PnFgPaceInput {
    pub capacity: usize,
    pub multiplier: i32,
    pub target_rate: i32,
    pub period_s: f64,
    pub refresh_ns: u64,
    pub now_s: f64,
    pub acq_s: f64,
    pub game_wait_s: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PnFgPaceOutput {
    pub warm: bool,
    pub ng: usize,
    pub capped: bool,
    pub throttled: bool,
    pub interval_s: f64,
    pub hold_s: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct LsfGPlan {
    generations: usize,
    warm: bool,
}

fn probe_backoff(failures: u32) -> f64 {
    match failures {
        1 => 5.0,
        2 => 15.0,
        3 => 30.0,
        _ => 60.0,
    }
}

impl PnFgPacer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        let decoupled = self.decoupled;
        let min_base = self.min_base;
        *self = Self {
            decoupled,
            min_base,
            ..Self::default()
        };
    }

    fn reset_core(&mut self) {
        self.last_frame = 0.0;
        self.stable_until = 0.0;
        self.probe_until = 0.0;
        self.next_probe = 0.0;
        self.deficit_since = 0.0;
        self.smoothed_interval = 0.0;
        self.output_credit = 0.0;
        self.probe_base_rate = 0.0;
        self.unloaded_base_rate = 0.0;
        self.issued = 0;
        self.probe_previous_limit = 0;
        self.limit = 0;
        self.probe_failures = 0;
        self.burst_streak = 0;
        self.below_since = 0.0;
    }

    fn stabilize(&mut self, now: f64) {
        self.stable_until = now + STABILIZATION_DURATION;
        self.probe_until = 0.0;
        self.deficit_since = 0.0;
        self.smoothed_interval = 0.0;
        self.output_credit = 0.0;
    }

    fn defer_evaluations(&mut self, amount: f64) {
        if self.stable_until != 0.0 {
            self.stable_until += amount;
        }
        if self.probe_until != 0.0 {
            self.probe_until += amount;
        }
        if self.next_probe != 0.0 {
            self.next_probe += amount;
        }
        self.deficit_since = 0.0;
    }

    fn update_limit(&mut self, now: f64, base_rate: f32, target_rate: f32, ceiling: usize) {
        self.limit = self.limit.min(ceiling);
        if self.probe_until != 0.0 {
            if now < self.probe_until {
                return;
            }
            self.probe_until = 0.0;
            self.output_credit = 0.0;
            let previous_output =
                target_rate.min(self.probe_base_rate * ((self.probe_previous_limit + 1) as f32));
            let current_output = target_rate.min(base_rate * ((self.limit + 1) as f32));
            let throughput_regressed = current_output < previous_output * PROBE_THROUGHPUT_TOLERANCE;
            let collapsed_for_marginal_gain = base_rate
                < self.probe_base_rate * PROBE_BASE_COLLAPSE_RATIO
                && current_output < previous_output * PROBE_MARGINAL_GAIN;
            let emulation_slowed = if self.decoupled {
                base_rate < self.min_base
            } else {
                self.unloaded_base_rate > 0.0
                    && base_rate < self.unloaded_base_rate * UNLOADED_BASE_RETENTION
            };
            if throughput_regressed || collapsed_for_marginal_gain || emulation_slowed {
                self.limit = self.probe_previous_limit;
                self.probe_failures = (self.probe_failures + 1).min(MAX_PROBE_FAILURES);
                self.next_probe = now + probe_backoff(self.probe_failures);
                self.deficit_since = 0.0;
                return;
            }
            self.probe_failures = 0;
            self.next_probe = now + PROBE_STEP_DELAY;
        }

        if self.decoupled && self.limit > 0 && base_rate < self.min_base {
            if self.below_since == 0.0 {
                self.below_since = now;
            } else if now - self.below_since >= DEFICIT_DURATION {
                self.limit -= 1;
                self.below_since = 0.0;
                self.deficit_since = 0.0;
                self.output_credit = 0.0;
                self.probe_failures = (self.probe_failures + 1).min(MAX_PROBE_FAILURES);
                self.next_probe = now + probe_backoff(self.probe_failures);
            }
            return;
        }
        self.below_since = 0.0;
        if base_rate * ((self.limit + 1) as f32) >= target_rate * TARGET_SATISFIED_RATIO
            || self.limit >= ceiling
        {
            self.deficit_since = 0.0;
            return;
        }
        if self.deficit_since == 0.0 {
            self.deficit_since = now;
            return;
        }
        if now - self.deficit_since < DEFICIT_DURATION {
            return;
        }
        if self.next_probe != 0.0 && now < self.next_probe {
            return;
        }
        self.probe_previous_limit = self.limit;
        self.probe_base_rate = base_rate;
        self.limit += 1;
        self.probe_until = now + PROBE_DURATION;
        self.deficit_since = 0.0;
        self.output_credit = 0.0;
    }

    fn plan_paced(
        &mut self,
        capacity: usize,
        multiplier: i32,
        target_rate: i32,
        now: f64,
        sample_interval: f32,
    ) -> LsfGPlan {
        let mult = multiplier.clamp(2, 4);
        let max_gen = if target_rate != 0 {
            PN_LSFG_MAX_GENERATIONS
        } else {
            (mult - 1) as usize
        };
        let ceiling = capacity.min(max_gen);
        if ceiling == 0 {
            self.reset_core();
            return LsfGPlan::default();
        }
        let previous_generations = self.issued;
        self.issued = 0;
        if self.last_frame == 0.0 {
            self.last_frame = now;
            return LsfGPlan::default();
        }
        let raw_interval = (now - self.last_frame) as f32;
        self.last_frame = now;
        if raw_interval <= 0.0 {
            self.stabilize(now);
            return LsfGPlan::default();
        }
        let target = target_rate as f32;
        let mut min_interval = 0.0f32;
        if self.smoothed_interval > 0.0 {
            let mut burst = BURST_CADENCE_RATIO / self.smoothed_interval;
            if target > 0.0 && target * BURST_TARGET_RATIO > burst {
                burst = target * BURST_TARGET_RATIO;
            }
            if 1.0 / raw_interval > burst {
                self.burst_streak += 1;
                if self.burst_streak < 5 {
                    self.defer_evaluations(raw_interval as f64);
                    self.output_credit = 0.0;
                    return LsfGPlan::default();
                }
                min_interval = 1.0 / burst;
            }
        }
        self.burst_streak = 0;
        if raw_interval > 1.0 / MINIMUM_BASE_RATE {
            self.stabilize(now);
            return LsfGPlan::default();
        }
        let interval = if sample_interval > 0.0 {
            sample_interval
        } else {
            min_interval.max(raw_interval)
        };
        self.smoothed_interval = if self.smoothed_interval > 0.0 {
            self.smoothed_interval + (interval - self.smoothed_interval) * INTERVAL_SMOOTHING
        } else {
            interval
        };
        if previous_generations == 0 {
            let measured = 1.0 / self.smoothed_interval;
            self.unloaded_base_rate = if self.unloaded_base_rate > 0.0 {
                self.unloaded_base_rate + (measured - self.unloaded_base_rate) * INTERVAL_SMOOTHING
            } else {
                measured
            };
        }
        if self.stable_until != 0.0 {
            if now < self.stable_until {
                return LsfGPlan::default();
            }
            self.stable_until = 0.0;
        }
        if target_rate == 0 {
            self.limit = ((mult - 1) as usize).min(ceiling);
            self.output_credit = 0.0;
            self.issued = self.limit;
            return LsfGPlan {
                generations: self.limit,
                warm: self.limit > 0,
            };
        }

        self.update_limit(now, 1.0 / self.smoothed_interval, target, ceiling);
        let allowed = self.limit.min(ceiling);
        let desired_outputs = self.smoothed_interval * target;
        if allowed == 0 || desired_outputs <= 1.0 {
            self.output_credit = 0.0;
            return LsfGPlan::default();
        }
        self.output_credit += desired_outputs;
        let outputs = ((self.output_credit + CREDIT_EPSILON).floor() as usize).max(1);
        let generations = (outputs - 1).min(allowed);
        self.output_credit -= (generations + 1) as f32;
        if self.output_credit < 0.0 {
            self.output_credit = 0.0;
        } else if generations == allowed && self.output_credit >= 1.0 {
            self.output_credit %= 1.0;
        }
        self.issued = generations;
        LsfGPlan {
            generations,
            warm: true,
        }
    }

    pub fn step(&mut self, input: &PnFgPaceInput) -> PnFgPaceOutput {
        let mut out = PnFgPaceOutput::default();
        let rns = input.refresh_ns;
        let acq_thresh = if rns != 0 {
            0.5 * ((rns as f64) / 1e9)
        } else {
            0.004
        };
        out.throttled =
            self.prev_ng > 0 && input.acq_s >= acq_thresh && input.game_wait_s < 0.002;
        let raw_iv = if self.last_frame > 0.0 {
            input.now_s - self.last_frame
        } else {
            0.0
        };
        let deblocked = if raw_iv > input.acq_s {
            raw_iv - input.acq_s
        } else {
            0.0
        };
        let mut cand = input.period_s.max(deblocked);
        if rns != 0
            && (self.decoupled
                || (rns < 10_000_000 && input.period_s * 1e9 <= 1.05 * (rns as f64)))
            && input.period_s * 1e9 < 1.9 * (rns as f64)
        {
            let floor_iv = 2.0 * (rns as f64) / 1e9;
            if cand < floor_iv {
                cand = floor_iv;
            }
        }
        let sample_iv = if out.throttled && cand > 0.0 {
            cand as f32
        } else {
            0.0
        };

        let plan = self.plan_paced(
            input.capacity,
            input.multiplier,
            input.target_rate,
            input.now_s,
            sample_iv,
        );
        let c = self.frame_count;
        self.frame_count = self.frame_count.saturating_add(1);
        out.warm = plan.warm && c + 1 >= 2;
        self.warm_streak = if out.warm { self.warm_streak + 1 } else { 0 };
        let mut ng = if out.warm && self.warm_streak >= 2 {
            plan.generations.min(input.capacity)
        } else {
            0
        };

        if ng > 0 && rns != 0 && input.period_s > 0.0 {
            let gp = (self.smoothed_interval as f64).max(input.period_s);
            let n = gp * 1e9 / (rns as f64);
            let fit = if n < 1.9 {
                0
            } else {
                ((n + 0.1) as usize).saturating_sub(1)
            };
            if ng > fit {
                ng = fit;
                out.capped = true;
                self.issued = ng;
            }
        }

        out.ng = ng;
        self.prev_ng = ng;
        let interval = (self.smoothed_interval as f64).max(input.period_s);
        out.interval_s = interval;
        if ng > 0 {
            out.hold_s = interval / ((ng + 1) as f64);
            if rns != 0 {
                let r = out.hold_s * 1e9 / (rns as f64);
                let w = r.floor();
                let n = r.round();
                if w >= 1.0 && r - w <= 0.15 {
                    out.hold_s = w * (rns as f64) / 1e9;
                } else if n >= 1.0 && n > r && n - r <= 0.02 {
                    out.hold_s = n * (rns as f64) / 1e9;
                }
            }
        }
        out
    }
}

/// Initializes a `PnFgPacer` with zeroed state.
///
/// # Safety
/// `pacer` must be a valid, aligned, non-null pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_fg_pacer_init(pacer: *mut PnFgPacer) {
    if !pacer.is_null() {
        // SAFETY: Caller guarantees `pacer` is valid and aligned.
        unsafe { *pacer = PnFgPacer::new() };
    }
}

/// Seconds the game itself takes for a frame, 0 = not known yet. What it took while no frame was generated, unless it has
/// become faster since: the time measured beside generated frames holds their own cost.
///
/// # Safety
/// `pacer` is null or points to an initialized `PnFgPacer`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_fg_pacer_own_interval(pacer: *const PnFgPacer) -> f64 {
    // SAFETY: per contract.
    let Some(p) = (unsafe { pacer.as_ref() }) else {
        return 0.0;
    };
    let now = f64::from(p.smoothed_interval);
    if p.unloaded_base_rate > 0.0 {
        now.min(1.0 / f64::from(p.unloaded_base_rate))
    } else {
        now
    }
}

/// Resets runtime state of a `PnFgPacer` while preserving caller configuration (`decoupled`, `min_base`).
///
/// # Safety
/// `pacer` must be a valid, aligned, non-null pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_fg_pacer_reset(pacer: *mut PnFgPacer) {
    if !pacer.is_null() {
        // SAFETY: Caller guarantees `pacer` is valid and aligned.
        unsafe { (*pacer).reset() };
    }
}

/// Runs one closed-loop pacing step.
///
/// # Safety
/// `pacer`, `input`, and `out` must be valid, aligned, non-null pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_fg_pacer_step(
    pacer: *mut PnFgPacer,
    input: *const PnFgPaceInput,
    out: *mut PnFgPaceOutput,
) -> bool {
    if pacer.is_null() || input.is_null() || out.is_null() {
        return false;
    }
    // SAFETY: Caller guarantees valid aligned pointers for the duration of this call.
    let res = unsafe { (*pacer).step(&*input) };
    // SAFETY: Caller guarantees `out` is writable and aligned.
    unsafe { *out = res };
    true
}

/// Runs a fence wait in bounded steps, stopping once `hung` reports a GPU hang.
///
/// Matches the contract formerly in `vka_fg_pace.h`:
/// - Calls `wait(arg)` repeatedly while it returns `timeout` and `hung()` returns `0`.
/// - Returns `-1` immediately when `wait` is `None`.
/// - When `hung` is `None`, calls `wait(arg)` once and returns its result without retrying on
///   `timeout`, avoiding an unbounded spin when hang state cannot be queried.
///
/// # Safety
/// When non-null, `wait` and `hung` must be valid callable C function pointers safe to invoke
/// (with `arg` passed to `wait`) for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_fg_wait_bounded(
    wait: Option<unsafe extern "C" fn(*mut c_void) -> i32>,
    hung: Option<unsafe extern "C" fn() -> i32>,
    arg: *mut c_void,
    timeout: i32,
) -> i32 {
    let Some(wait_fn) = wait else {
        return -1;
    };
    loop {
        // SAFETY: Caller guarantees `wait_fn` is valid and accepts `arg`.
        let r = unsafe { wait_fn(arg) };
        if r != timeout {
            return r;
        }
        let Some(hung_fn) = hung else {
            return r;
        };
        // SAFETY: Caller guarantees `hung_fn` is valid.
        if unsafe { hung_fn() } != 0 {
            return r;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    const TIMEOUT: i32 = 2;

    struct WaitState {
        calls: i32,
        fail_times: i32,
        final_result: i32,
    }

    thread_local! {
        static HUNG_CALLS: Cell<i32> = const { Cell::new(0) };
        static HUNG_AFTER: Cell<i32> = const { Cell::new(-1) };
    }

    unsafe extern "C" fn fake_wait(arg: *mut c_void) -> i32 {
        // SAFETY: Tests always pass a valid `*mut WaitState`.
        let st = unsafe { &mut *(arg as *mut WaitState) };
        st.calls += 1;
        if st.fail_times >= 0 && st.calls <= st.fail_times {
            TIMEOUT
        } else {
            st.final_result
        }
    }

    unsafe extern "C" fn fake_hung() -> i32 {
        let n = HUNG_CALLS.with(|c| {
            let next = c.get() + 1;
            c.set(next);
            next
        });
        let after = HUNG_AFTER.with(Cell::get);
        i32::from(after >= 0 && n >= after)
    }

    fn reset_hung(after: i32) {
        HUNG_CALLS.with(|c| c.set(0));
        HUNG_AFTER.with(|c| c.set(after));
    }

    #[test]
    fn wait_bounded_immediate_success() {
        reset_hung(-1);
        let mut st = WaitState { calls: 0, fail_times: 0, final_result: 0 };
        let r = unsafe {
            pn_fg_wait_bounded(Some(fake_wait), Some(fake_hung), (&raw mut st).cast(), TIMEOUT)
        };
        assert_eq!(r, 0);
        assert_eq!(st.calls, 1);
        assert_eq!(HUNG_CALLS.with(Cell::get), 0);
    }

    #[test]
    fn wait_bounded_retries_until_success() {
        reset_hung(-1);
        let mut st = WaitState { calls: 0, fail_times: 3, final_result: 0 };
        let r = unsafe {
            pn_fg_wait_bounded(Some(fake_wait), Some(fake_hung), (&raw mut st).cast(), TIMEOUT)
        };
        assert_eq!(r, 0);
        assert_eq!(st.calls, 4);
        assert_eq!(HUNG_CALLS.with(Cell::get), 3);
    }

    #[test]
    fn wait_bounded_stops_on_hang() {
        reset_hung(5);
        let mut st = WaitState { calls: 0, fail_times: 100, final_result: 0 };
        let r = unsafe {
            pn_fg_wait_bounded(Some(fake_wait), Some(fake_hung), (&raw mut st).cast(), TIMEOUT)
        };
        assert_eq!(r, TIMEOUT);
        assert_eq!(st.calls, 5);
        assert_eq!(HUNG_CALLS.with(Cell::get), 5);
    }

    #[test]
    fn wait_bounded_immediate_error() {
        reset_hung(-1);
        let mut st = WaitState { calls: 0, fail_times: 0, final_result: -4 };
        let r = unsafe {
            pn_fg_wait_bounded(Some(fake_wait), Some(fake_hung), (&raw mut st).cast(), TIMEOUT)
        };
        assert_eq!(r, -4);
        assert_eq!(st.calls, 1);
        assert_eq!(HUNG_CALLS.with(Cell::get), 0);
    }

    #[test]
    fn wait_bounded_none_wait_returns_error() {
        reset_hung(-1);
        let r = unsafe { pn_fg_wait_bounded(None, Some(fake_hung), core::ptr::null_mut(), TIMEOUT) };
        assert_eq!(r, -1);
        assert_eq!(HUNG_CALLS.with(Cell::get), 0);
    }

    #[test]
    fn wait_bounded_none_hung_does_not_spin() {
        let mut st = WaitState { calls: 0, fail_times: 100, final_result: 0 };
        let r = unsafe {
            pn_fg_wait_bounded(Some(fake_wait), None, (&raw mut st).cast(), TIMEOUT)
        };
        assert_eq!(r, TIMEOUT);
        assert_eq!(st.calls, 1);

        let mut ok_st = WaitState { calls: 0, fail_times: 0, final_result: 0 };
        let r_ok = unsafe {
            pn_fg_wait_bounded(Some(fake_wait), None, (&raw mut ok_st).cast(), TIMEOUT)
        };
        assert_eq!(r_ok, 0);
        assert_eq!(ok_st.calls, 1);
    }
}
