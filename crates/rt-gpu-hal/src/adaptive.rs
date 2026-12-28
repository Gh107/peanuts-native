// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Dynamic thermal and memory-pressure adaptive controller with pure integer math and hysteresis.

use std::ffi::{CStr, c_char};
use std::fmt::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PnThermalLevel {
    Cool = 0,
    Warm = 1,
    Hot = 2,
    Critical = 3,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PnMemPressure {
    Normal = 0,
    Tight = 1,
    Critical = 2,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnAdaptiveSample {
    /// SoC / GPU temperature in tenths of degrees Celsius (`<= 0` means unavailable).
    pub temp_c_tenths: i32,
    /// Android `PowerManager` thermal status (`0=none, 1=light, 2=moderate, 3=severe, 4=critical, 5=emergency`).
    pub android_thermal_status: u8,
    /// Available RAM in MiB (`0` means unknown).
    pub avail_ram_mb: u32,
    /// Total RAM in MiB (`0` means unknown).
    pub total_ram_mb: u32,
    /// Observed frame time in tenths of milliseconds.
    pub frame_ms_tenths: u32,
    /// Target frame time in tenths of milliseconds.
    pub target_frame_ms_tenths: u32,
    /// `/proc/pressure/memory` `some` avg10 in hundredths of a percent ([`PN_PSI_UNKNOWN`]: unreadable; `0` also when no
    /// one fills it in).
    pub psi_some_x100: u32,
    /// `/proc/pressure/memory` `full` avg10 in hundredths of a percent ([`PN_PSI_UNKNOWN`]: unreadable).
    pub psi_full_x100: u32,
    /// The process's major page faults per second since the last sample; read only where PSI is unknown.
    pub major_faults_per_s: u32,
}

/// A PSI value the kernel does not give (no `/proc/pressure/memory`, or not readable for an app).
pub const PN_PSI_UNKNOWN: u32 = u32::MAX;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnAdaptiveState {
    pub thermal_level: PnThermalLevel,
    pub mem_pressure: PnMemPressure,
    pub base_flow_pct: u32,
    pub consecutive_cool_ticks: u8,
    pub consecutive_relief_ticks: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnAdaptiveAdvice {
    pub thermal_level: PnThermalLevel,
    pub mem_pressure: PnMemPressure,
    pub lsfg_flow_pct: u32,
    pub staging_burst_pct: u32,
    pub cache_trim_level: u8,
    pub gpu_floor_cap_pct: u32,
    pub pause_lsfg: bool,
}

const TEMP_WARM_TENTHS: i32 = 650;
const TEMP_HOT_TENTHS: i32 = 750;
const TEMP_CRIT_TENTHS: i32 = 850;
const TEMP_HYST_TENTHS: i32 = 40;
const HYST_TICKS: u8 = 3;

const MEM_TIGHT_MIN_MB: u32 = 768;
const MEM_CRIT_MIN_MB: u32 = 384;
const MEM_HYST_MIN_MB: u32 = 250;
/// Phones sold with 8 GB (MemTotal from 6144 to under 8192 MiB: 7,391 on one; a 6 GB phone reports under 6144): lmkd killed Hogwarts
/// Legacy on such a phone while MemAvailable read 692 to 760 MB, the kernel swapping, so Tight and Critical start
/// higher there. Smaller phones keep the shares (8 % and 4 %): fixed floors this high would hold a 4 GB phone at
/// Critical. Proposals to calibrate with the first logs that carry PSI, not measured thresholds.
const SMALL_RAM_FROM_MB: u32 = 6144;
const SMALL_RAM_BELOW_MB: u32 = 8192;
const SMALL_TIGHT_MIN_MB: u32 = 1280;
const SMALL_CRIT_MIN_MB: u32 = 800;
/// PSI `some` avg10 that enters Tight and Critical, and `full` avg10 that enters Critical (hundredths of a percent).
const PSI_SOME_TIGHT: u32 = 1000;
const PSI_SOME_CRIT: u32 = 2000;
const PSI_FULL_CRIT: u32 = 1000;
/// Major faults per second that enter Tight and Critical where PSI is unknown (Hogwarts Legacy's swapping phases:
/// about 1,200 a second; its quiet start: about 55).
const FAULTS_TIGHT: u32 = 300;
const FAULTS_CRIT: u32 = 1000;

fn thermal_level_from_sample(sample: &PnAdaptiveSample) -> PnThermalLevel {
    let from_temp = if sample.temp_c_tenths <= 0 {
        PnThermalLevel::Cool
    } else if sample.temp_c_tenths >= TEMP_CRIT_TENTHS {
        PnThermalLevel::Critical
    } else if sample.temp_c_tenths >= TEMP_HOT_TENTHS {
        PnThermalLevel::Hot
    } else if sample.temp_c_tenths >= TEMP_WARM_TENTHS {
        PnThermalLevel::Warm
    } else {
        PnThermalLevel::Cool
    };

    let from_status = match sample.android_thermal_status {
        0 => PnThermalLevel::Cool,
        1 | 2 => PnThermalLevel::Warm,
        3 => PnThermalLevel::Hot,
        _ => PnThermalLevel::Critical,
    };

    if from_status > from_temp {
        from_status
    } else {
        from_temp
    }
}

fn can_step_down_thermal(current: PnThermalLevel, sample: &PnAdaptiveSample) -> bool {
    let t = sample.temp_c_tenths;
    let s = sample.android_thermal_status;
    match current {
        PnThermalLevel::Critical => (t <= 0 || t <= TEMP_CRIT_TENTHS - TEMP_HYST_TENTHS) && s < 4,
        PnThermalLevel::Hot => (t <= 0 || t <= TEMP_HOT_TENTHS - TEMP_HYST_TENTHS) && s < 3,
        PnThermalLevel::Warm => (t <= 0 || t <= TEMP_WARM_TENTHS - TEMP_HYST_TENTHS) && s == 0,
        PnThermalLevel::Cool => false,
    }
}

fn step_down_thermal(level: PnThermalLevel) -> PnThermalLevel {
    match level {
        PnThermalLevel::Critical => PnThermalLevel::Hot,
        PnThermalLevel::Hot => PnThermalLevel::Warm,
        PnThermalLevel::Warm | PnThermalLevel::Cool => PnThermalLevel::Cool,
    }
}

fn update_thermal(state: &mut PnAdaptiveState, sample: &PnAdaptiveSample) {
    let target = thermal_level_from_sample(sample);
    if target > state.thermal_level {
        state.thermal_level = target;
        state.consecutive_cool_ticks = 0;
        return;
    }
    if target < state.thermal_level && can_step_down_thermal(state.thermal_level, sample) {
        state.consecutive_cool_ticks = state.consecutive_cool_ticks.saturating_add(1);
        if state.consecutive_cool_ticks >= HYST_TICKS {
            state.thermal_level = step_down_thermal(state.thermal_level);
            state.consecutive_cool_ticks = 0;
        }
    } else {
        state.consecutive_cool_ticks = 0;
    }
}

/// MemAvailable in MiB that enters Tight and Critical, and how far above that each ends.
pub fn mem_thresholds_mb(total_ram_mb: u32) -> (u32, u32, u32) {
    let pct_8 = (total_ram_mb.saturating_mul(8)) / 100;
    let pct_4 = (total_ram_mb.saturating_mul(4)) / 100;
    let small = (SMALL_RAM_FROM_MB..SMALL_RAM_BELOW_MB).contains(&total_ram_mb);
    let mid_12g = (10_240..=14_336).contains(&total_ram_mb);
    let (tight_min, crit_min) = if small {
        (SMALL_TIGHT_MIN_MB, SMALL_CRIT_MIN_MB)
    } else {
        (MEM_TIGHT_MIN_MB, MEM_CRIT_MIN_MB)
    };
    let tight_pct = if mid_12g {
        (total_ram_mb.saturating_mul(10)) / 100
    } else {
        pct_8
    };
    let tight_enter = if tight_pct > tight_min {
        tight_pct
    } else {
        tight_min
    };
    let crit_enter = if pct_4 > crit_min { pct_4 } else { crit_min };
    let margin = if pct_4 > MEM_HYST_MIN_MB { pct_4 } else { MEM_HYST_MIN_MB };
    (tight_enter, crit_enter, margin)
}

/// The pressure the kernel reports: from PSI, or from the major fault rate where PSI is unknown.
fn stall_pressure(sample: &PnAdaptiveSample) -> PnMemPressure {
    let (some, full) = (sample.psi_some_x100, sample.psi_full_x100);
    if some != PN_PSI_UNKNOWN || full != PN_PSI_UNKNOWN {
        let (some, full) = (if some == PN_PSI_UNKNOWN { 0 } else { some }, if full == PN_PSI_UNKNOWN { 0 } else { full });
        if some >= PSI_SOME_CRIT || full >= PSI_FULL_CRIT {
            PnMemPressure::Critical
        } else if some >= PSI_SOME_TIGHT {
            PnMemPressure::Tight
        } else {
            PnMemPressure::Normal
        }
    } else if sample.avail_ram_mb == 0 {
        if sample.major_faults_per_s >= FAULTS_CRIT {
            PnMemPressure::Critical
        } else if sample.major_faults_per_s >= FAULTS_TIGHT {
            PnMemPressure::Tight
        } else {
            PnMemPressure::Normal
        }
    } else {
        // Gate the major-fault fallback on low available RAM so cold file-backed page-ins with
        // plenty of free RAM do not trigger false memory pressure.
        let (tight_enter, _, margin) = mem_thresholds_mb(sample.total_ram_mb);
        let tight_band = tight_enter.saturating_add(margin);
        let avail = sample.avail_ram_mb;
        if sample.major_faults_per_s >= FAULTS_CRIT {
            if avail <= tight_enter {
                PnMemPressure::Critical
            } else if avail <= tight_band {
                PnMemPressure::Tight
            } else {
                PnMemPressure::Normal
            }
        } else if sample.major_faults_per_s >= FAULTS_TIGHT && avail <= tight_band {
            PnMemPressure::Tight
        } else {
            PnMemPressure::Normal
        }
    }
}

fn update_mem_pressure(state: &mut PnAdaptiveState, sample: &PnAdaptiveSample) {
    let stall = stall_pressure(sample);
    // (MemAvailable unknown and no stall: nothing to go by, unless a stall raised the level; then the stall alone lets it
    // down, and with neither MemAvailable nor PSI nor the fault count readable it relaxes over six ticks)
    if sample.avail_ram_mb == 0 && stall == PnMemPressure::Normal && state.mem_pressure == PnMemPressure::Normal {
        state.consecutive_relief_ticks = 0;
        return;
    }
    let (tight_enter, crit_enter, margin) = mem_thresholds_mb(sample.total_ram_mb);
    // (MemAvailable unknown: the stall alone decides)
    let avail = if sample.avail_ram_mb == 0 { u32::MAX } else { sample.avail_ram_mb };

    if avail <= crit_enter || stall == PnMemPressure::Critical {
        state.mem_pressure = PnMemPressure::Critical;
        state.consecutive_relief_ticks = 0;
        return;
    }
    if (avail <= tight_enter || stall == PnMemPressure::Tight) && state.mem_pressure < PnMemPressure::Tight {
        state.mem_pressure = PnMemPressure::Tight;
        state.consecutive_relief_ticks = 0;
        return;
    }

    match state.mem_pressure {
        PnMemPressure::Critical => {
            if avail >= crit_enter.saturating_add(margin) && stall < PnMemPressure::Critical {
                state.consecutive_relief_ticks = state.consecutive_relief_ticks.saturating_add(1);
                if state.consecutive_relief_ticks >= HYST_TICKS {
                    state.mem_pressure = PnMemPressure::Tight;
                    state.consecutive_relief_ticks = 0;
                }
            } else {
                state.consecutive_relief_ticks = 0;
            }
        }
        PnMemPressure::Tight => {
            if avail >= tight_enter.saturating_add(margin) && stall == PnMemPressure::Normal {
                state.consecutive_relief_ticks = state.consecutive_relief_ticks.saturating_add(1);
                if state.consecutive_relief_ticks >= HYST_TICKS {
                    state.mem_pressure = PnMemPressure::Normal;
                    state.consecutive_relief_ticks = 0;
                }
            } else {
                state.consecutive_relief_ticks = 0;
            }
        }
        PnMemPressure::Normal => {
            state.consecutive_relief_ticks = 0;
        }
    }
}

pub fn adapt_init(base_flow_pct: u32) -> PnAdaptiveState {
    PnAdaptiveState {
        thermal_level: PnThermalLevel::Cool,
        mem_pressure: PnMemPressure::Normal,
        base_flow_pct: if base_flow_pct > 100 { 100 } else { base_flow_pct },
        consecutive_cool_ticks: 0,
        consecutive_relief_ticks: 0,
    }
}

pub fn adapt_step(state: &mut PnAdaptiveState, sample: &PnAdaptiveSample) -> PnAdaptiveAdvice {
    update_thermal(state, sample);
    update_mem_pressure(state, sample);

    let pause_lsfg = state.thermal_level == PnThermalLevel::Critical
        || state.mem_pressure == PnMemPressure::Critical;

    let lsfg_flow_pct = if pause_lsfg {
        0
    } else {
        match state.thermal_level {
            PnThermalLevel::Cool => state.base_flow_pct,
            PnThermalLevel::Warm => state.base_flow_pct.saturating_mul(85) / 100,
            PnThermalLevel::Hot => state.base_flow_pct.saturating_mul(65) / 100,
            PnThermalLevel::Critical => 0,
        }
    };

    let staging_burst_pct = if pause_lsfg {
        25
    } else if state.thermal_level == PnThermalLevel::Hot {
        50
    } else if state.thermal_level == PnThermalLevel::Warm
        || state.mem_pressure == PnMemPressure::Tight
    {
        75
    } else {
        100
    };

    let cache_trim_level = match state.mem_pressure {
        PnMemPressure::Normal => 0,
        PnMemPressure::Tight => 1,
        PnMemPressure::Critical => 2,
    };

    let gpu_floor_cap_pct = match state.thermal_level {
        PnThermalLevel::Cool => 100,
        PnThermalLevel::Warm => 75,
        PnThermalLevel::Hot => 40,
        PnThermalLevel::Critical => 0,
    };

    PnAdaptiveAdvice {
        thermal_level: state.thermal_level,
        mem_pressure: state.mem_pressure,
        lsfg_flow_pct,
        staging_burst_pct,
        cache_trim_level,
        gpu_floor_cap_pct,
        pause_lsfg,
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnAdpfPlan {
    pub span_pct: i32,
    pub target_ns: i64,
    pub suppress_report: bool,
}

/// Computes the ADPF span percentage, work duration target (ns), and report suppression flag.
///
/// Android ADPF boosts clocks when actual work exceeds `target_ns`, so thermal relief on the
/// ADPF transport stretches (increases) `target_ns` inversely with `adpf_floor_pct`.
pub fn adpf_plan(
    shortest_period_ns: i64,
    present_period_ns: i64,
    adpf_floor_pct: i32,
    adpf_transport: bool,
    explicit_span_pct: i32,
    has_gpu_report: bool,
    thermal_cap_pct: i32,
) -> PnAdpfPlan {
    let shortest = if shortest_period_ns > 0 {
        shortest_period_ns
    } else {
        16_666_667
    };
    let present = if present_period_ns > 0 {
        present_period_ns
    } else {
        16_666_667
    };
    let passthrough = || {
        let span_pct = if has_gpu_report && explicit_span_pct > 0 {
            explicit_span_pct.clamp(1, 100)
        } else {
            0
        };
        let target_ns = if span_pct > 0 {
            (shortest.saturating_mul(span_pct as i64) / 100).max(1)
        } else {
            present
        };
        PnAdpfPlan {
            span_pct,
            target_ns,
            suppress_report: false,
        }
    };
    if !adpf_transport {
        return passthrough();
    }
    if thermal_cap_pct == 0 {
        let floor_ns = shortest.saturating_mul(3).min(100_000_000);
        return PnAdpfPlan {
            span_pct: 0,
            target_ns: present.max(floor_ns),
            suppress_report: true,
        };
    }
    if adpf_floor_pct <= 0 {
        return passthrough();
    }
    let span_pct = if !has_gpu_report {
        0
    } else if explicit_span_pct >= 0 {
        explicit_span_pct.clamp(0, 100)
    } else {
        100
    };
    let base_ns = (if span_pct > 0 {
        shortest.saturating_mul(span_pct as i64) / 100
    } else {
        present
    })
    .max(1_000_000);
    let floor = adpf_floor_pct.min(100) as i64;
    let target_ns = (base_ns.saturating_mul(100) / floor).clamp(4_000_000, 100_000_000);
    PnAdpfPlan {
        span_pct,
        target_ns,
        suppress_report: false,
    }
}

/// Initializes an adaptive thermal and memory-pressure controller state.
///
/// # Safety
/// `state` must be a valid, aligned, writable pointer when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_adapt_init(state: *mut PnAdaptiveState, base_flow_pct: u32) {
    if state.is_null() {
        return;
    }
    // SAFETY: Caller guarantees `state` is valid and writable.
    unsafe { *state = adapt_init(base_flow_pct) };
}

/// Advances the adaptive controller by one telemetry sample and writes advice to `out`.
///
/// # Safety
/// `state`, `sample`, and `out` must be valid, aligned, non-null pointers when returning `true`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_adapt_step(
    state: *mut PnAdaptiveState,
    sample: *const PnAdaptiveSample,
    out: *mut PnAdaptiveAdvice,
) -> bool {
    if state.is_null() || sample.is_null() || out.is_null() {
        return false;
    }
    // SAFETY: Caller guarantees valid, aligned pointers for the duration of this call.
    let st = unsafe { &mut *state };
    let smp = unsafe { &*sample };
    let advice = adapt_step(st, smp);
    unsafe { *out = advice };
    true
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnHalAdpfPolicy {
    pub target_ns: i64,
    pub skip_update: bool,
}

const DEFAULT_ADPF_TARGET_NS: i64 = 16_666_667;
const MAX_FORMAT_TIDS: usize = 64;

/// Evaluates the ADPF session update policy: retry latch (`fail_count >= 2`),
/// leak guard when a live session has neither `closeSession` nor `setThreads`,
/// and clamping `target_ns <= 0` to 60 Hz (`16_666_667` ns).
pub fn adpf_session_policy(
    fail_count: i32,
    has_session: bool,
    has_close: bool,
    has_threads: bool,
    target_ns: i64,
) -> PnHalAdpfPolicy {
    let target_ns = if target_ns <= 0 {
        DEFAULT_ADPF_TARGET_NS
    } else {
        target_ns
    };
    let skip_update = fail_count >= 2 || (has_session && !has_close && !has_threads);
    PnHalAdpfPolicy {
        target_ns,
        skip_update,
    }
}

/// C ABI of [`adpf_session_policy`].
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_adpf_session_policy(
    fail_count: i32,
    has_session: bool,
    has_close: bool,
    has_threads: bool,
    target_ns: i64,
) -> PnHalAdpfPolicy {
    adpf_session_policy(fail_count, has_session, has_close, has_threads, target_ns)
}

/// Maps Android `AThermal_getCurrentThermalStatus` onto the iOS thermal scale
/// (`-1` unavailable, `0` nominal, `1` fair, `2` serious, `3` critical).
pub fn thermal_scale(status: i32) -> f64 {
    if status < 0 {
        -1.0
    } else if status >= 4 {
        3.0
    } else if status == 3 {
        2.0
    } else if status >= 1 {
        1.0
    } else {
        0.0
    }
}

/// C ABI of [`thermal_scale`].
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_thermal_scale(status: i32) -> f64 {
    thermal_scale(status)
}

/// Formats an ADPF session creation failure diagnostic message.
#[allow(clippy::too_many_arguments)]
pub fn adpf_format_fail(
    api: i32,
    soc: &str,
    tids: &[i32],
    nt: i32,
    target_ns: i64,
    err: i32,
    err_str: &str,
    has_threads: bool,
    has_report2: bool,
    has_create_cfg: bool,
    has_close: bool,
) -> String {
    let soc_clean = if soc.is_empty() { "unknown" } else { soc };
    let err_clean = if err_str.is_empty() { "none" } else { err_str };
    let mut msg = String::with_capacity(224);
    let _ = write!(
        msg,
        "ADPF session of {nt} threads not made (api={api} soc={soc_clean} tids=["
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
        "] target_ms={target_ms:.2} errno={err} ({err_clean}) sym=threads:{}/report2:{}/create_cfg:{}/close:{})",
        u8::from(has_threads),
        u8::from(has_report2),
        u8::from(has_create_cfg),
        u8::from(has_close),
    );
    msg
}

unsafe fn cstr_or_empty(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: Non-null pointers are NUL-terminated per C ABI contract.
    unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned()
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

/// Formats an ADPF session creation failure into `out` (null-safe, truncation-safe, always
/// NUL-terminated when `cap > 0`, unwind-safe). Returns bytes written excluding the NUL byte.
///
/// # Safety
/// `out` must be null or writable for `cap` bytes. `soc` and `err_str` must be null or
/// NUL-terminated. When `tids` is non-null and `nt > 0`, `tids` must point to at least
/// `min(nt, 64)` readable `i32` entries.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_hal_adpf_format_fail(
    out: *mut c_char,
    cap: usize,
    api: i32,
    soc: *const c_char,
    tids: *const i32,
    nt: i32,
    target_ns: i64,
    err: i32,
    err_str: *const c_char,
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
            // SAFETY: Caller guarantees at least `min(nt, 64)` readable `i32` values.
            unsafe { std::slice::from_raw_parts(tids, count) }
        };
        let msg = adpf_format_fail(
            api,
            &soc_s,
            tid_slice,
            nt,
            target_ns,
            err,
            &err_s,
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

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnHalThreadSample {
    pub tid: i32,
    pub ns: u64,
}

/// Selects up to 3 busiest threads between `base` and `now` by CPU delta (descending).
pub fn top3_busiest(
    base: &[PnHalThreadSample],
    now: &[PnHalThreadSample],
) -> ([PnHalThreadSample; 3], usize) {
    let mut top = [PnHalThreadSample::default(); 3];
    for cur in now {
        let prev = base
            .iter()
            .find(|b| b.tid == cur.tid)
            .map_or(0, |b| b.ns);
        let d = cur.ns.saturating_sub(prev);
        for k in 0..3 {
            if d > top[k].ns {
                for m in (k + 1..3).rev() {
                    top[m] = top[m - 1];
                }
                top[k] = PnHalThreadSample { tid: cur.tid, ns: d };
                break;
            }
        }
    }
    let count = top.iter().take_while(|e| e.ns > 0).count();
    (top, count)
}

/// Selects up to 3 busiest threads between `base` and `now` snapshots and writes their thread IDs
/// and CPU deltas (ns) into `out_tids` and `out_deltas_ns`. Returns the count written (`0..=3`).
///
/// # Safety
/// When `base_n > 0` (`now_n > 0`), `base` (`now`) must point to that many readable
/// `PnHalThreadSample` entries. Non-null `out_tids` and `out_deltas_ns` must each have room for
/// at least 3 elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_top3_busiest(
    base: *const PnHalThreadSample,
    base_n: usize,
    now: *const PnHalThreadSample,
    now_n: usize,
    out_tids: *mut i32,
    out_deltas_ns: *mut u64,
) -> usize {
    let res = catch_unwind(AssertUnwindSafe(|| {
        if now.is_null() || now_n == 0 {
            return 0;
        }
        let base_slice = if base.is_null() || base_n == 0 {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(base, base_n) }
        };
        let now_slice = unsafe { std::slice::from_raw_parts(now, now_n) };
        let (top, count) = top3_busiest(base_slice, now_slice);
        for (k, entry) in top[..count].iter().enumerate() {
            if !out_tids.is_null() {
                unsafe { *out_tids.add(k) = entry.tid };
            }
            if !out_deltas_ns.is_null() {
                unsafe { *out_deltas_ns.add(k) = entry.ns };
            }
        }
        count
    }));
    res.unwrap_or(0)
}

fn parse_leading_u64(text: &str) -> Option<u64> {
    let trimmed = text.trim_start();
    let end = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    if end == 0 {
        None
    } else {
        trimmed[..end].parse::<u64>().ok()
    }
}

fn read_sysfs_u64(path: &str) -> Option<u64> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| parse_leading_u64(&s))
}

/// Formats `"now/cap"` MHz of each readable cpufreq policy (`policy0..policy15`) into `out`.
/// Writes `"not readable"` when none is available.
///
/// # Safety
/// `out` must be null or writable for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_pace_cpu(out: *mut c_char, cap: usize) {
    if out.is_null() || cap == 0 {
        return;
    }
    let res = catch_unwind(AssertUnwindSafe(|| {
        let mut buf = String::new();
        for k in 0..16 {
            let cur_path = format!("/sys/devices/system/cpu/cpufreq/policy{k}/scaling_cur_freq");
            let Ok(cur_text) = std::fs::read_to_string(&cur_path) else {
                continue;
            };
            let cur = parse_leading_u64(&cur_text).unwrap_or(0);
            let max_path = format!("/sys/devices/system/cpu/cpufreq/policy{k}/scaling_max_freq");
            let max = read_sysfs_u64(&max_path).unwrap_or(0);
            if !buf.is_empty() {
                buf.push(' ');
            }
            let _ = write!(buf, "{}/{}", cur / 1000, max / 1000);
        }
        if buf.is_empty() {
            buf.push_str("not readable");
        }
        unsafe { copy_cstr_truncated(&buf, out, cap) };
    }));
    if res.is_err() {
        unsafe { *out = 0 };
    }
}

/// Latest adaptive telemetry snapshot published by `pn_hal_live_step` for background workers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnBackoffSample {
    pub temp_c_tenths: i32,
    pub android_thermal_status: u8,
    pub mem_pressure: u8,
}

/// Packed latest adaptive telemetry snapshot published by `pn_hal_live_step`.
static LATEST_BACKOFF: AtomicU64 = AtomicU64::new(0);

/// Publishes the live gameplay thermal and memory-pressure snapshot atomically (no torn reads).
pub(crate) fn publish_backoff_sample(sample: PnBackoffSample) {
    let packed = (sample.temp_c_tenths as u32 as u64)
        | ((sample.android_thermal_status as u64) << 32)
        | ((sample.mem_pressure as u64) << 40);
    LATEST_BACKOFF.store(packed, Ordering::Relaxed);
}

/// Returns the most recent thermal and memory-pressure snapshot observed by `pn_hal_live_step`.
pub fn latest_backoff_sample() -> PnBackoffSample {
    let packed = LATEST_BACKOFF.load(Ordering::Relaxed);
    PnBackoffSample {
        temp_c_tenths: (packed & 0xffff_ffff) as u32 as i32,
        android_thermal_status: ((packed >> 32) & 0xff) as u8,
        mem_pressure: ((packed >> 40) & 0xff) as u8,
    }
}

/// The battery's power in mW as the session report averages it (`dev.peanuts.ingame.Session`), 0: not known.
static POWER_MW: AtomicI32 = AtomicI32::new(0);

/// Keeps the power for the pace line; not known while the battery charges (NaN).
pub fn set_power_watts(watts: f32) {
    let mw = if watts > 0.0 { (watts * 1000.0) as i32 } else { 0 };
    POWER_MW.store(mw, Ordering::Relaxed);
}

/// # Safety
/// The VM calls it; the environment and the class are not used.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_Bridge_power(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    watts: f32,
) {
    set_power_watts(watts);
}

/// Formats the end of the pace line into `out`: `"now/cap"` MHz of the GPU from KGSL or devfreq sysfs nodes
/// (`"not readable"` when neither is available), then `"; power 5.3 W"` when it is known.
///
/// # Safety
/// `out` must be null or writable for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_pace_gpu(out: *mut c_char, cap: usize) {
    if out.is_null() || cap == 0 {
        return;
    }
    let res = catch_unwind(AssertUnwindSafe(|| {
        const PAIRS: [(&str, &str); 2] = [
            (
                "/sys/class/kgsl/kgsl-3d0/gpuclk",
                "/sys/class/kgsl/kgsl-3d0/max_gpuclk",
            ),
            (
                "/sys/class/kgsl/kgsl-3d0/devfreq/cur_freq",
                "/sys/class/kgsl/kgsl-3d0/devfreq/max_freq",
            ),
        ];
        let mut msg = "not readable".to_string();
        for (cur_p, max_p) in PAIRS {
            if let Some(cur) = read_sysfs_u64(cur_p)
                && cur > 0
            {
                let max = read_sysfs_u64(max_p).unwrap_or(0);
                msg = format!("{}/{}", cur / 1_000_000, max / 1_000_000);
                break;
            }
        }
        let mw = POWER_MW.load(Ordering::Relaxed);
        if mw > 0 {
            let _ = write!(msg, "; power {:.1} W", f64::from(mw) / 1000.0);
        }
        unsafe { copy_cstr_truncated(&msg, out, cap) };
    }));
    if res.is_err() {
        unsafe { *out = 0 };
    }
}

#[cfg(test)]
pub(crate) static BACKOFF_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod backoff_tests {
    use super::*;

    #[test]
    fn backoff_sample_pack_round_trip() {
        let _guard = BACKOFF_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let s = PnBackoffSample {
            temp_c_tenths: 947,
            android_thermal_status: 3,
            mem_pressure: 2,
        };
        publish_backoff_sample(s);
        assert_eq!(latest_backoff_sample(), s);

        let neg = PnBackoffSample {
            temp_c_tenths: -5,
            android_thermal_status: 0,
            mem_pressure: 1,
        };
        publish_backoff_sample(neg);
        assert_eq!(latest_backoff_sample(), neg);
        publish_backoff_sample(PnBackoffSample::default());
    }

    #[test]
    fn mem_thresholds_tightens_12gb_class_to_ten_percent() {
        let (tight_12, crit_12, _) = mem_thresholds_mb(11_264);
        assert_eq!(tight_12, 1_126);
        assert_eq!(crit_12, 450);
        let (tight_12b, _, _) = mem_thresholds_mb(12_288);
        assert_eq!(tight_12b, 1_228);
        let (tight_16, crit_16, _) = mem_thresholds_mb(16_384);
        assert_eq!(tight_16, 1_310);
        assert_eq!(crit_16, 655);
        let (tight_8, crit_8, _) = mem_thresholds_mb(7_391);
        assert_eq!(tight_8, 1_280);
        assert_eq!(crit_8, 800);
    }
}
