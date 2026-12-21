// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Dynamic thermal and memory-pressure adaptive controller with pure integer math and hysteresis.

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

fn mem_thresholds_mb(total_ram_mb: u32) -> (u32, u32, u32) {
    let pct_8 = (total_ram_mb.saturating_mul(8)) / 100;
    let pct_4 = (total_ram_mb.saturating_mul(4)) / 100;
    let small = (SMALL_RAM_FROM_MB..SMALL_RAM_BELOW_MB).contains(&total_ram_mb);
    let (tight_min, crit_min) = if small {
        (SMALL_TIGHT_MIN_MB, SMALL_CRIT_MIN_MB)
    } else {
        (MEM_TIGHT_MIN_MB, MEM_CRIT_MIN_MB)
    };
    let tight_enter = if pct_8 > tight_min { pct_8 } else { tight_min };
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
