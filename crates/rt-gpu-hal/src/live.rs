// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The adaptive controller while the game runs (`vka_hal.c` `vka_hal_live_adapt_tick`, every few seconds): it reads
//! the kernel's memory pressure itself (`/proc/pressure/memory`, else the process's major fault rate), steps
//! [`crate::adapt_step`], keeps the advice for the readers that act on it ([`pn_hal_live_cache_trim`],
//! [`pn_hal_live_staging_burst_pct`], [`pn_hal_floor_top`]) and writes the `hal-adapt` log line when the advice
//! changes.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

use crate::adaptive::{
    PN_PSI_UNKNOWN, PnAdaptiveAdvice, PnAdaptiveSample, PnAdaptiveState, PnAdpfPlan, PnMemPressure,
    adapt_init, adapt_step, adpf_plan, mem_thresholds_mb,
};

static TRIM: AtomicU8 = AtomicU8::new(0);
static STAGING: AtomicU32 = AtomicU32::new(100);
static FLOOR_CAP: AtomicU32 = AtomicU32::new(100);

// Single atomic word packing Android onTrimMemory state:
// bits 0..=31: level (i32 as u32), bit 32: urgent flag, bits 33..=63: 31-bit wrapping generation.
const OS_TRIM_URGENT_BIT: u64 = 1u64 << 32;
const OS_TRIM_GEN_SHIFT: u32 = 33;
const OS_TRIM_GEN_MASK: u64 = 0x7FFF_FFFF;
static OS_TRIM_STATE: AtomicU64 = AtomicU64::new(0);

const fn os_trim_advice(level: i32) -> u8 {
    // TRIM_MEMORY_UI_HIDDEN (20) is a routine background notification, not memory pressure.
    if level <= 0 || level == 20 {
        0
    } else if level == 15 || level >= 40 {
        2
    } else {
        1
    }
}

const fn os_trim_is_urgent(level: i32) -> bool {
    level >= 10 && level != 20
}

const fn os_trim_step_down(level: i32) -> i32 {
    if level <= 0 || level == 20 {
        0
    } else if level == 15 || level >= 40 {
        10
    } else {
        0
    }
}

const fn pack_os_trim(level: i32, urgent: bool, generation: u32) -> u64 {
    (level as u32 as u64)
        | if urgent { OS_TRIM_URGENT_BIT } else { 0 }
        | (((generation as u64) & OS_TRIM_GEN_MASK) << OS_TRIM_GEN_SHIFT)
}

const fn unpack_os_trim(word: u64) -> (i32, bool, u32) {
    (
        word as u32 as i32,
        (word & OS_TRIM_URGENT_BIT) != 0,
        ((word >> OS_TRIM_GEN_SHIFT) & OS_TRIM_GEN_MASK) as u32,
    )
}

/// Returns a tear-free `(level, advice, urgent, gen)` snapshot from the single atomic state word.
pub fn os_trim_snapshot() -> (i32, u8, bool, u32) {
    let (level, urgent, generation) = unpack_os_trim(OS_TRIM_STATE.load(Ordering::Acquire));
    (level, os_trim_advice(level), urgent, generation)
}

struct Live {
    state: Option<PnAdaptiveState>,
    faults: Option<(u64, Instant)>,
    logged: Option<(u8, u8, bool, u32, u8, i32, usize)>,
    os_trim_normal_ticks: u8,
    last_os_trim_gen: u32,
    thermal_zones: Vec<PathBuf>,
    thermal_probed: bool,
    thermal_retry_ticks: u8,
}

static LIVE: Mutex<Live> = Mutex::new(Live {
    state: None,
    faults: None,
    logged: None,
    os_trim_normal_ticks: 0,
    last_os_trim_gen: 0,
    thermal_zones: Vec::new(),
    thermal_probed: false,
    thermal_retry_ticks: 0,
});

const OS_TRIM_DECAY_TICKS: u8 = 3;
const MAX_THERMAL_ZONES: usize = 64;
const THERMAL_SCAN_LIMIT: usize = 200;
const THERMAL_RETRY_TICKS: u8 = 6;

fn step_down_os_trim_if_gen(expected_gen: u32) -> i32 {
    let mut cur = OS_TRIM_STATE.load(Ordering::Acquire);
    loop {
        let (level, _, generation) = unpack_os_trim(cur);
        if generation != expected_gen || level == 0 {
            return level;
        }
        let next_level = os_trim_step_down(level);
        let next = pack_os_trim(next_level, false, generation);
        match OS_TRIM_STATE.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return next_level,
            Err(actual) => cur = actual,
        }
    }
}

/// Returns whether a sysfs thermal zone `type` string names an SoC/CPU/GPU die sensor.
pub fn is_soc_thermal_zone_type(zone_type: &str) -> bool {
    let t = zone_type.trim().to_ascii_lowercase();
    if t.contains("trip") {
        return false;
    }
    const EXCLUDE: &[&str] = &[
        "battery", "bms", "chg", "skin", "pmic", "xo", "wifi", "modem", "ddr", "ap_ntc", "ap_cam",
        "ap_usb", "ap_therm",
    ];
    if EXCLUDE.iter().any(|s| t.contains(s)) {
        return false;
    }
    const PREFIXES: &[&str] = &[
        "cpu", "soc", "tsens", "mtktscpu", "gpu", "ap", "big", "little", "prime",
    ];
    PREFIXES.iter().any(|p| t.starts_with(p))
}

fn is_thermal_zone_enabled(mode: Option<&str>) -> bool {
    mode.is_none_or(|m| !m.trim().to_ascii_lowercase().starts_with("disabled"))
}

/// Parses a sysfs thermal zone `temp` value (millidegrees or whole degrees C) into tenths of C.
/// Accepts only values in `100..=1250` (10.0 to 125.0 C).
pub fn parse_thermal_temp_tenths(raw: &str) -> Option<i32> {
    let val = raw.trim().parse::<i64>().ok()?;
    let tenths = if val >= 1000 {
        val / 100
    } else if val > 0 {
        val.checked_mul(10)?
    } else {
        return None;
    };
    (100..=1250).contains(&tenths).then_some(tenths as i32)
}

/// Scans `thermal_zone0..200` under `root` and returns up to `64` readable SoC/CPU/GPU `temp` paths.
pub fn discover_soc_thermal_zones_in(root: &Path) -> Vec<PathBuf> {
    let mut zones = Vec::new();
    for i in 0..THERMAL_SCAN_LIMIT {
        let dir = root.join(format!("thermal_zone{i}"));
        let Ok(kind) = std::fs::read_to_string(dir.join("type")) else {
            continue;
        };
        if !is_soc_thermal_zone_type(&kind) {
            continue;
        }
        let mode = std::fs::read_to_string(dir.join("mode")).ok();
        if !is_thermal_zone_enabled(mode.as_deref()) {
            continue;
        }
        let temp_path = dir.join("temp");
        if std::fs::read_to_string(&temp_path)
            .ok()
            .and_then(|s| parse_thermal_temp_tenths(&s))
            .is_some()
        {
            zones.push(temp_path);
            if zones.len() >= MAX_THERMAL_ZONES {
                break;
            }
        }
    }
    zones
}

fn discover_soc_thermal_zones() -> Vec<PathBuf> {
    discover_soc_thermal_zones_in(Path::new("/sys/class/thermal"))
}

/// Formats a single `hal-adapt` diagnostic line, including sensor health (`temp_c`, `zones`)
/// and the effective trim level returned by [`pn_hal_live_cache_trim`].
#[allow(clippy::too_many_arguments)]
pub fn format_hal_adapt_line(
    adv: &PnAdaptiveAdvice,
    temp_c_tenths: i32,
    zone_count: usize,
    avail_mb: u32,
    total_mb: u32,
    os_level: i32,
    some: u32,
    full: u32,
    major_faults: Option<u32>,
) -> String {
    let pct = |v: u32| {
        if v == PN_PSI_UNKNOWN {
            "?".to_string()
        } else {
            format!("{:.2}%", v as f64 / 100.0)
        }
    };
    let effective_trim = adv.cache_trim_level.max(os_trim_advice(os_level));
    let temp_whole = temp_c_tenths / 10;
    let temp_frac = (temp_c_tenths % 10).abs();
    format!(
        "[dm] [vk] hal-adapt: thermal={} temp_c={temp_whole}.{temp_frac} zones={zone_count} mem_pressure={} avail={avail_mb}/{total_mb}MB lsfg_flow={}% pause_lsfg={} trim={effective_trim} os_trim={os_level} psi_some={} psi_full={} major_faults={} staging={}% floor_cap={}%\n",
        adv.thermal_level as u8,
        adv.mem_pressure as u8,
        adv.lsfg_flow_pct,
        adv.pause_lsfg as u8,
        pct(some),
        pct(full),
        match major_faults {
            Some(faults_per_s) => format!("{faults_per_s}/s"),
            None => "-".to_string(),
        },
        adv.staging_burst_pct,
        adv.gpu_floor_cap_pct
    )
}

/// `some` and `full` avg10 of a `/proc/pressure/*` file's text, in hundredths of a percent.
pub fn parse_psi(text: &str) -> (u32, u32) {
    let avg10 = |kind: &str| {
        text.lines()
            .filter_map(|l| l.strip_prefix(kind))
            .find_map(|line| {
                let raw = line
                    .split_whitespace()
                    .find_map(|f| f.strip_prefix("avg10="))?;
                if !raw.as_bytes().first()?.is_ascii_digit() {
                    return None;
                }
                let v = raw.parse::<f64>().ok()?;
                (0.0..=100.0)
                    .contains(&v)
                    .then(|| (v * 100.).round() as u32)
            })
            .unwrap_or(PN_PSI_UNKNOWN)
    };
    (avg10("some "), avg10("full "))
}

fn read_psi() -> (u32, u32) {
    std::fs::read_to_string("/proc/pressure/memory")
        .map_or((PN_PSI_UNKNOWN, PN_PSI_UNKNOWN), |t| parse_psi(&t))
}

/// RAM in bytes (zero when unknown), PSI in percent (-1 when unavailable).
#[repr(C)]
pub struct PnMemorySample {
    pub total: u64,
    pub available: u64,
    pub some: f64,
    pub full: f64,
}

fn memory_sample(text: &str, psi: (u32, u32)) -> PnMemorySample {
    let bytes = |key: &str| {
        text.lines()
            .find_map(|line| {
                let mut fields = line.strip_prefix(key)?.split_whitespace();
                let kb = fields.next()?.parse::<u64>().ok()?;
                if fields.next()? != "kB" {
                    return None;
                }
                kb.checked_mul(1024)
            })
            .unwrap_or(0)
    };
    let percent = |v| {
        if v == PN_PSI_UNKNOWN {
            -1.0
        } else {
            f64::from(v) / 100.0
        }
    };
    PnMemorySample {
        total: bytes("MemTotal:"),
        available: bytes("MemAvailable:"),
        some: percent(psi.0),
        full: percent(psi.1),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_memory_sample(pressure: bool) -> PnMemorySample {
    let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let psi = if pressure {
        read_psi()
    } else {
        (PN_PSI_UNKNOWN, PN_PSI_UNKNOWN)
    };
    memory_sample(&text, psi)
}

#[test]
fn kernel_memory_units() {
    for invalid in ["NaN", "-1", "inf", "101", "1e400"] {
        let line = format!("some avg10={invalid}");
        assert_eq!(parse_psi(&line).0, PN_PSI_UNKNOWN);
        assert_eq!(parse_psi(&format!("{line}\nsome avg10=2.50")).0, 250);
    }
    let m = memory_sample(
        "MemAvailable: 1025 kB\nMemTotal: 4096 kB\n",
        parse_psi("some avg10=1.25 total=100"),
    );
    assert_eq!(
        (m.total, m.available, m.some, m.full),
        (4194304, 1049600, 1.25, -1.0)
    );
    let m = memory_sample(
        "MemTotal: 18446744073709551615 kB\nMemAvailable: 5 MB",
        parse_psi(""),
    );
    assert_eq!((m.total, m.available, m.some, m.full), (0, 0, -1.0, -1.0));
}

/// The major fault count (field 12) of a `/proc/<pid>/stat` line.
pub fn parse_majflt(stat: &str) -> Option<u64> {
    // the name in parentheses may hold spaces: count from after its last ')'
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(9)?.parse().ok()
}

/// The next HAL start begins with a fresh controller (the device's flow default may differ).
/// OS trim state (`pn_hal_os_trim`) persists across HAL resets until cleared with `pn_hal_os_trim(0)`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_live_reset() {
    if let Ok(mut l) = LIVE.lock() {
        *l = Live {
            state: None,
            faults: None,
            logged: None,
            os_trim_normal_ticks: 0,
            last_os_trim_gen: 0,
            thermal_zones: Vec::new(),
            thermal_probed: false,
            thermal_retry_ticks: 0,
        };
    }
    // A new device starts its five-second interval with its own first frame.
    if let Ok(mut last) = LAST_TICK.lock() {
        *last = None;
    }
    crate::heat::reset();
    crate::adaptive::publish_backoff_sample(crate::adaptive::PnBackoffSample::default());
    TRIM.store(0, Ordering::Relaxed);
    STAGING.store(100, Ordering::Relaxed);
    FLOOR_CAP.store(100, Ordering::Relaxed);
}

/// Effective Android thermal status combining the platform status with early headroom
/// (`near_severe` -> at least 3 / Hot) and silent main-cluster CPU throttling
/// (`cores_held` -> at least 2 / Warm, unless `DM_THERMAL_CAP=0`).
pub fn effective_thermal_status(
    thermal_status: i32,
    near_severe: bool,
    cores_held: bool,
    ignored: bool,
) -> u8 {
    let floor = if near_severe {
        3
    } else if cores_held && !ignored {
        2
    } else {
        0
    };
    thermal_status.clamp(floor, 5) as u8
}

/// One tick: Android's thermal status, MemAvailable and MemTotal (MiB, 0 unknown), the frame time and its target
/// (tenths of ms; [`crate::adapt_step`] does not use them, the caller passes 0), and the frame generation flow the device starts at. Writes the advice to `out` (when not null) and
/// returns true.
///
/// # Safety
/// `out` is null or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_live_step(
    thermal_status: i32,
    avail_mb: u32,
    total_mb: u32,
    frame_ms_tenths: u32,
    target_frame_ms_tenths: u32,
    base_flow_pct: u32,
    out: *mut PnAdaptiveAdvice,
) -> bool {
    let (some, full) = read_psi();
    let majflt = if some == PN_PSI_UNKNOWN && full == PN_PSI_UNKNOWN {
        std::fs::read_to_string("/proc/self/stat")
            .ok()
            .as_deref()
            .and_then(parse_majflt)
    } else {
        None
    };
    let Ok(mut l) = LIVE.lock() else { return false };
    let now = Instant::now();
    let faults_per_s = match (majflt, l.faults) {
        (Some(n), Some((was, at))) => {
            let s = now.duration_since(at).as_secs_f64();
            if s > 0.0 {
                (n.saturating_sub(was) as f64 / s).min(u32::MAX as f64) as u32
            } else {
                0
            }
        }
        _ => 0,
    };
    l.faults = majflt.map(|n| (n, now));
    if !l.thermal_probed || l.thermal_retry_ticks >= THERMAL_RETRY_TICKS {
        l.thermal_zones = discover_soc_thermal_zones();
        l.thermal_probed = true;
        l.thermal_retry_ticks = 0;
    }
    let zone_count = l.thermal_zones.len();
    let temp_c_tenths = l
        .thermal_zones
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .filter_map(|s| parse_thermal_temp_tenths(&s))
        .max()
        .unwrap_or(0);
    if zone_count == 0 || temp_c_tenths == 0 {
        l.thermal_retry_ticks = l.thermal_retry_ticks.saturating_add(1);
    } else {
        l.thermal_retry_ticks = 0;
    }
    let sample = PnAdaptiveSample {
        // Only logged: the hottest of all CPU and GPU sensors peaks over 90 degrees while Android's status is still 0.
        temp_c_tenths: 0,
        // (about to throttle counts as severe; main cores held counts as moderate/Warm unless ignored)
        android_thermal_status: effective_thermal_status(
            thermal_status,
            crate::heat::near_severe(),
            crate::heat::cores_held(),
            crate::heat::is_ignored(),
        ),
        avail_ram_mb: avail_mb,
        total_ram_mb: total_mb,
        frame_ms_tenths,
        target_frame_ms_tenths,
        psi_some_x100: some,
        psi_full_x100: full,
        major_faults_per_s: faults_per_s,
    };
    let state = l.state.get_or_insert_with(|| adapt_init(base_flow_pct));
    let adv = adapt_step(state, &sample);
    let (tight_enter, _, mem_margin) = mem_thresholds_mb(total_mb);
    let tight_exit = tight_enter.saturating_add(mem_margin);
    let (mut os_level, _, os_gen) = unpack_os_trim(OS_TRIM_STATE.load(Ordering::Acquire));
    if os_level > 0 {
        if os_gen != l.last_os_trim_gen
            || adv.mem_pressure != PnMemPressure::Normal
            || (avail_mb > 0 && avail_mb < tight_exit)
        {
            l.os_trim_normal_ticks = 0;
            l.last_os_trim_gen = os_gen;
        } else {
            l.os_trim_normal_ticks = l.os_trim_normal_ticks.saturating_add(1);
            if l.os_trim_normal_ticks >= OS_TRIM_DECAY_TICKS {
                os_level = step_down_os_trim_if_gen(os_gen);
                l.os_trim_normal_ticks = 0;
            }
        }
    } else {
        l.os_trim_normal_ticks = 0;
        l.last_os_trim_gen = os_gen;
    }
    TRIM.store(adv.cache_trim_level, Ordering::Relaxed);
    STAGING.store(adv.staging_burst_pct, Ordering::Relaxed);
    FLOOR_CAP.store(adv.gpu_floor_cap_pct, Ordering::Relaxed);
    let effective_trim = adv.cache_trim_level.max(os_trim_advice(os_level));
    crate::adaptive::publish_backoff_sample(crate::adaptive::PnBackoffSample {
        temp_c_tenths,
        android_thermal_status: sample.android_thermal_status,
        mem_pressure: effective_trim,
    });
    let key = (
        adv.thermal_level as u8,
        adv.mem_pressure as u8,
        adv.pause_lsfg,
        adv.lsfg_flow_pct,
        effective_trim,
        os_level,
        zone_count,
    );
    if l.logged != Some(key) {
        l.logged = Some(key);
        // one write, so the line does not mix with the C lines other threads write
        let line = format_hal_adapt_line(
            &adv,
            temp_c_tenths,
            zone_count,
            avail_mb,
            total_mb,
            os_level,
            some,
            full,
            majflt.is_some().then_some(faults_per_s),
        );
        use std::io::Write as _;
        let _ = std::io::stderr().write_all(line.as_bytes());
    }
    if !out.is_null() {
        // SAFETY: the caller passes null or a writable advice.
        unsafe { *out = adv };
    }
    true
}

/// The controller's own clock: a tick every [`TICK`], whatever the pace log does.
pub const TICK: std::time::Duration = std::time::Duration::from_secs(5);
static LAST_TICK: Mutex<Option<Instant>> = Mutex::new(None);

/// Whether a tick is due at `now` after the last one at `*last` (the first call starts the clock: the first tick comes
/// one [`TICK`] after the first frame, as the pace report's did); records the tick when due.
pub fn due_at(last: &mut Option<Instant>, now: Instant) -> bool {
    match *last {
        None => {
            *last = Some(now);
            false
        }
        Some(t) if now.duration_since(t) >= TICK => {
            *last = Some(now);
            true
        }
        _ => false,
    }
}

/// Called every frame (`rt-vk-backend diag/host/perf` `pace_tick`): whether the adaptive HAL's tick is due now.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_live_due() -> bool {
    LAST_TICK
        .lock()
        .is_ok_and(|mut l| due_at(&mut l, Instant::now()))
}

static LIVE_INITED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static LIVE_RAM_TOTAL_MB: AtomicU32 = AtomicU32::new(8192);
static LIVE_BASE_FLOW: AtomicU32 = AtomicU32::new(50);
static LIVE_LSFG_FLOW: AtomicU32 = AtomicU32::new(0);
static LIVE_LSFG_PAUSED: AtomicU32 = AtomicU32::new(0);
static LIVE_THERMAL_LVL: AtomicU32 = AtomicU32::new(0);

/// C-ABI `vka_adapt_state_t` (`vka_hal.h`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkaAdaptState {
    pub thermal_level: u8,
    pub mem_pressure: u8,
    pub base_flow_pct: u32,
    pub consecutive_cool_ticks: u8,
    pub consecutive_relief_ticks: u8,
}

/// C-ABI `vka_adapt_sample_t` (`vka_hal.h`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkaAdaptSample {
    pub temp_c_tenths: i32,
    pub android_thermal_status: u8,
    pub avail_ram_mb: u32,
    pub total_ram_mb: u32,
    pub frame_ms_tenths: u32,
    pub target_frame_ms_tenths: u32,
}

/// C-ABI `vka_adapt_advice_t` (`vka_hal.h`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkaAdaptAdvice {
    pub thermal_level: u8,
    pub mem_pressure: u8,
    pub lsfg_flow_pct: u32,
    pub staging_burst_pct: u32,
    pub cache_trim_level: u8,
    pub gpu_floor_cap_pct: u32,
    pub pause_lsfg: core::ffi::c_int,
}

/// Sets the initialized HAL defaults consumed by the live adaptive controller (`vka_hal.c`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_live_set_defaults(recommended_flow_pct: u32, ram_total_mb: u32) {
    LIVE_RAM_TOTAL_MB.store(
        if ram_total_mb != 0 {
            ram_total_mb
        } else {
            8192
        },
        Ordering::Release,
    );
    LIVE_BASE_FLOW.store(recommended_flow_pct, Ordering::Release);
    LIVE_LSFG_FLOW.store(recommended_flow_pct, Ordering::Release);
    LIVE_LSFG_PAUSED.store(0, Ordering::Release);
    LIVE_INITED.store(true, Ordering::Release);
}

/// Initializes a `vka_adapt_state_t` (`vka_hal.c`).
///
/// # Safety
///
/// `state` must be null or a valid writable `vka_adapt_state_t`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_hal_adapt_init(state: *mut VkaAdaptState, base_flow_pct: u32) {
    if state.is_null() {
        return;
    }
    let rs = adapt_init(base_flow_pct);
    // SAFETY: `state` is non-null and writable per contract.
    unsafe {
        *state = VkaAdaptState {
            thermal_level: rs.thermal_level as u8,
            mem_pressure: rs.mem_pressure as u8,
            base_flow_pct: rs.base_flow_pct,
            consecutive_cool_ticks: rs.consecutive_cool_ticks,
            consecutive_relief_ticks: rs.consecutive_relief_ticks,
        };
    }
}

/// Advances a `vka_adapt_state_t` by one sample (`vka_hal.c`).
///
/// # Safety
///
/// Non-null pointers must be valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_hal_adapt_step(
    state: *mut VkaAdaptState,
    sample: *const VkaAdaptSample,
    out: *mut VkaAdaptAdvice,
) -> core::ffi::c_int {
    if state.is_null() || sample.is_null() || out.is_null() {
        return 0;
    }
    // SAFETY: all three pointers are non-null and valid per contract.
    let (st, smp) = unsafe { (*state, *sample) };
    if st.thermal_level > crate::adaptive::PnThermalLevel::Critical as u8
        || st.mem_pressure > PnMemPressure::Critical as u8
    {
        return 0;
    }
    let mut rs = PnAdaptiveState {
        thermal_level: match st.thermal_level {
            1 => crate::adaptive::PnThermalLevel::Warm,
            2 => crate::adaptive::PnThermalLevel::Hot,
            3 => crate::adaptive::PnThermalLevel::Critical,
            _ => crate::adaptive::PnThermalLevel::Cool,
        },
        mem_pressure: match st.mem_pressure {
            1 => PnMemPressure::Tight,
            2 => PnMemPressure::Critical,
            _ => PnMemPressure::Normal,
        },
        base_flow_pct: st.base_flow_pct,
        consecutive_cool_ticks: st.consecutive_cool_ticks,
        consecutive_relief_ticks: st.consecutive_relief_ticks,
    };
    let s = PnAdaptiveSample {
        temp_c_tenths: smp.temp_c_tenths,
        android_thermal_status: smp.android_thermal_status,
        avail_ram_mb: smp.avail_ram_mb,
        total_ram_mb: smp.total_ram_mb,
        frame_ms_tenths: smp.frame_ms_tenths,
        target_frame_ms_tenths: smp.target_frame_ms_tenths,
        psi_some_x100: PN_PSI_UNKNOWN,
        psi_full_x100: PN_PSI_UNKNOWN,
        major_faults_per_s: 0,
    };
    let mut adv = std::mem::MaybeUninit::<PnAdaptiveAdvice>::zeroed();
    // SAFETY: valid local pointers.
    if !unsafe { crate::adaptive::pn_hal_adapt_step(&mut rs, &s, adv.as_mut_ptr()) } {
        return 0;
    }
    // SAFETY: `pn_hal_adapt_step` returned true, so `adv` is initialized.
    let adv = unsafe { adv.assume_init() };
    // SAFETY: `state` and `out` are valid writable pointers per contract.
    unsafe {
        *state = VkaAdaptState {
            thermal_level: rs.thermal_level as u8,
            mem_pressure: rs.mem_pressure as u8,
            base_flow_pct: rs.base_flow_pct,
            consecutive_cool_ticks: rs.consecutive_cool_ticks,
            consecutive_relief_ticks: rs.consecutive_relief_ticks,
        };
        *out = VkaAdaptAdvice {
            thermal_level: adv.thermal_level as u8,
            mem_pressure: adv.mem_pressure as u8,
            lsfg_flow_pct: adv.lsfg_flow_pct,
            staging_burst_pct: adv.staging_burst_pct,
            cache_trim_level: adv.cache_trim_level,
            gpu_floor_cap_pct: adv.gpu_floor_cap_pct,
            pause_lsfg: core::ffi::c_int::from(adv.pause_lsfg),
        };
    }
    1
}

/// Runs one live adaptive tick and publishes the resulting frame-gen and thermal state (`vka_hal.c`).
#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_live_adapt_tick(
    android_thermal_status: core::ffi::c_int,
    frame_ms_tenths: u32,
    target_frame_ms_tenths: u32,
) {
    if !LIVE_INITED.load(Ordering::Acquire) {
        return;
    }
    #[cfg(target_os = "android")]
    let (mut total_mb, avail_mb) = {
        let m = pn_hal_memory_sample(false);
        (
            (m.total.saturating_add(524_288) >> 20) as u32,
            (m.available.saturating_add(524_288) >> 20) as u32,
        )
    };
    #[cfg(not(target_os = "android"))]
    let (mut total_mb, avail_mb) = (0u32, 0u32);
    if total_mb == 0 {
        total_mb = LIVE_RAM_TOTAL_MB.load(Ordering::Acquire);
    }
    let base_flow = LIVE_BASE_FLOW.load(Ordering::Acquire);
    let mut adv = std::mem::MaybeUninit::<PnAdaptiveAdvice>::zeroed();
    // SAFETY: valid local output pointer.
    let ok = unsafe {
        pn_hal_live_step(
            android_thermal_status,
            avail_mb,
            total_mb,
            frame_ms_tenths,
            target_frame_ms_tenths,
            base_flow,
            adv.as_mut_ptr(),
        )
    };
    if !ok {
        return;
    }
    // SAFETY: `pn_hal_live_step` returned true, so `adv` is initialized.
    let adv = unsafe { adv.assume_init() };
    if adv.lsfg_flow_pct > 0 {
        LIVE_LSFG_FLOW.store(adv.lsfg_flow_pct, Ordering::Release);
    }
    LIVE_LSFG_PAUSED.store(u32::from(adv.pause_lsfg), Ordering::Release);
    LIVE_THERMAL_LVL.store(adv.thermal_level as u32, Ordering::Release);
}

/// Returns the active adaptive LSFG flow percentage (`vka_hal.c`).
#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_live_lsfg_flow_pct() -> u32 {
    let f = LIVE_LSFG_FLOW.load(Ordering::Acquire);
    if f != 0 {
        f
    } else {
        LIVE_BASE_FLOW.load(Ordering::Acquire)
    }
}

/// Returns `1` when adaptive thermal/memory policy paused LSFG (`vka_hal.c`).
#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_live_lsfg_paused() -> core::ffi::c_int {
    core::ffi::c_int::from(LIVE_LSFG_PAUSED.load(Ordering::Acquire) != 0)
}

/// Returns the active adaptive thermal level (`vka_hal.c`).
#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_live_thermal() -> u8 {
    LIVE_THERMAL_LVL.load(Ordering::Acquire) as u8
}

/// Records Android `ComponentCallbacks2.onTrimMemory(level)` in a single lock-free atomic word.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_os_trim(level: i32) {
    let stored_level = if level <= 0 { 0 } else { level };
    let urgent = os_trim_is_urgent(stored_level);
    let mut cur = OS_TRIM_STATE.load(Ordering::Acquire);
    loop {
        let (cur_level, pending, generation) = unpack_os_trim(cur);
        // TRIM_MEMORY_UI_HIDDEN (20) is not memory pressure; do not overwrite an active latch.
        if stored_level == 20 && os_trim_advice(cur_level) > 0 {
            return;
        }
        let next_gen = if stored_level >= 5 {
            generation.wrapping_add(1)
        } else {
            generation
        };
        // A milder pressure callback before the next texture drain changes the
        // advice, but must not cancel the outstanding request to trim now.
        let request = urgent || (pending && stored_level > 0);
        let next = pack_os_trim(stored_level, request, next_gen);
        match OS_TRIM_STATE.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => break,
            Err(actual) => cur = actual,
        }
    }
}

/// Consumes the pending urgent OS trim flag, returning `true` once per urgent notification.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_os_trim_take_urgent() -> bool {
    let mut cur = OS_TRIM_STATE.load(Ordering::Acquire);
    loop {
        if (cur & OS_TRIM_URGENT_BIT) == 0 {
            return false;
        }
        let next = cur & !OS_TRIM_URGENT_BIT;
        match OS_TRIM_STATE.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return true,
            Err(actual) => cur = actual,
        }
    }
}

/// Returns the last recorded Android `onTrimMemory` level (0 when none or cleared).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_os_trim_level() -> i32 {
    unpack_os_trim(OS_TRIM_STATE.load(Ordering::Acquire)).0
}

/// Returns the monotonic 31-bit wrapping generation counter incremented for each
/// `onTrimMemory(level >= 5)`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_os_trim_gen() -> u32 {
    unpack_os_trim(OS_TRIM_STATE.load(Ordering::Acquire)).2
}

/// The image cache trim the last tick or OS trim advised: 0 none, 1 Tight (evict to half),
/// 2 Critical (to a quarter); 0 before the first tick.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_live_cache_trim() -> u8 {
    let level = unpack_os_trim(OS_TRIM_STATE.load(Ordering::Acquire)).0;
    TRIM.load(Ordering::Relaxed).max(os_trim_advice(level))
}

/// The share of the upload burst the last tick and OS trim allow, 25 to 100 %; 100 before the
/// first tick.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_live_staging_burst_pct() -> u32 {
    let base = STAGING.load(Ordering::Relaxed);
    let level = unpack_os_trim(OS_TRIM_STATE.load(Ordering::Acquire)).0;
    match os_trim_advice(level) {
        a if a >= 2 => base.min(25),
        1 => base.min(75),
        _ => base,
    }
}

/// The GPU clock floor to use, in % of the highest clock: `floor` (`DM_VK_GPU_FLOOR`) clamped to 0..100 and capped by
/// the last tick's thermal advice (Warm 75, Hot 40, Critical 0; 100 before the first tick). A kernel that takes the
/// highest clock only (`highest_only`, host DCVS) gets that for every floor above 0, so the answer is 100 there: with
/// 75 and 40 the log named a floor that nothing had asked for.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_floor_top(floor: i32, highest_only: bool) -> i32 {
    let top = floor
        .clamp(0, 100)
        .min(FLOOR_CAP.load(Ordering::Relaxed) as i32);
    if highest_only && top > 0 { 100 } else { top }
}

/// The latest adaptive controller thermal cap for GPU clock floor (0..=100).
pub(crate) fn floor_cap_pct() -> i32 {
    FLOOR_CAP.load(Ordering::Relaxed) as i32
}

/// Computes the live ADPF span percentage, target duration (ns), and report suppression flag
/// using the latest adaptive controller thermal cap (`FLOOR_CAP`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_adpf_plan(
    shortest_period_ns: i64,
    present_period_ns: i64,
    adpf_floor_pct: i32,
    adpf_transport: bool,
    explicit_span_pct: i32,
    has_gpu_report: bool,
) -> PnAdpfPlan {
    adpf_plan(
        shortest_period_ns,
        present_period_ns,
        adpf_floor_pct,
        adpf_transport,
        explicit_span_pct,
        has_gpu_report,
        FLOOR_CAP.load(Ordering::Relaxed) as i32,
    )
}

/// Computes the work duration (ns) to report via Android API 33/34's legacy
/// `APerformanceHint_reportActualWorkDuration` (which lacks a GPU duration field).
///
/// When a heavy frame serializes CPU and GPU work beyond `target_ns`, reporting only the
/// present thread's `cpu_ns` leaves CPU clocks throttled; this returns the bounded combined
/// duration (capped by `wall_ns` when `wall_ns > cpu_ns`, and by `2 * target_ns`), while
/// leaving light, idle, and loading-stall frames at exact `cpu_ns`.
pub fn adpf_legacy_report_ns(cpu_ns: i64, wall_ns: i64, gpu_ns: i64, target_ns: i64) -> i64 {
    if cpu_ns <= 0 {
        return 0;
    }
    if target_ns <= 0 || gpu_ns <= 0 {
        return cpu_ns;
    }
    if cpu_ns < target_ns / 8 || wall_ns <= 0 || wall_ns > target_ns.saturating_mul(4) {
        return cpu_ns;
    }
    let combined = cpu_ns.saturating_add(gpu_ns);
    if combined <= target_ns {
        return cpu_ns;
    }
    let effective = if wall_ns > cpu_ns {
        combined.min(wall_ns)
    } else {
        combined
    };
    effective.min(target_ns.saturating_mul(2)).max(cpu_ns)
}

/// C ABI of [`adpf_legacy_report_ns`].
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_adpf_report_ns(
    cpu_ns: i64,
    wall_ns: i64,
    gpu_ns: i64,
    target_ns: i64,
) -> i64 {
    adpf_legacy_report_ns(cpu_ns, wall_ns, gpu_ns, target_ns)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adaptive::PnThermalLevel;

    #[test]
    fn adpf_legacy_report_ns_behavior() {
        const MS: i64 = 1_000_000;
        let target = 33_333_333;

        // Light game: combined <= target_ns -> exact cpu_ns
        assert_eq!(
            adpf_legacy_report_ns(10 * MS, 16 * MS, 15 * MS, target),
            10 * MS
        );
        assert_eq!(
            adpf_legacy_report_ns(15_000_000, 33_333_333, 18_333_333, target),
            15_000_000
        );

        // Heavy serialized frame (OoT Remake case): cpu=18ms, gpu=26ms, wall=45ms -> 44ms
        assert_eq!(
            adpf_legacy_report_ns(18 * MS, 45 * MS, 26 * MS, target),
            44 * MS
        );
        // Overlapped frame where wall < combined -> capped at wall_ns
        assert_eq!(
            adpf_legacy_report_ns(18 * MS, 36 * MS, 26 * MS, target),
            36 * MS
        );
        // wall <= cpu -> uses combined
        assert_eq!(
            adpf_legacy_report_ns(20 * MS, 18 * MS, 20 * MS, target),
            40 * MS
        );

        // Cap at 2 * target_ns
        assert_eq!(
            adpf_legacy_report_ns(30 * MS, 100 * MS, 50 * MS, target),
            target * 2
        );
        // Extreme overflow-safe values
        assert_eq!(
            adpf_legacy_report_ns(i64::MAX / 2, i64::MAX, i64::MAX / 2 + 1, i64::MAX / 2),
            i64::MAX - 1
        );

        // Idle/menu: cpu < target / 8 -> exact cpu_ns
        assert_eq!(
            adpf_legacy_report_ns(3 * MS, 40 * MS, 35 * MS, target),
            3 * MS
        );
        // Exact boundary: cpu == target / 8 is allowed when combined > target_ns
        let eighth = target / 8;
        assert_eq!(
            adpf_legacy_report_ns(eighth, 45 * MS, 35 * MS, target),
            eighth + 35 * MS
        );
        // Loading stall: wall > 4 * target -> exact cpu_ns
        assert_eq!(
            adpf_legacy_report_ns(18 * MS, target * 4 + 1, 26 * MS, target),
            18 * MS
        );
        // Exact boundary: wall == 4 * target is allowed when combined > target_ns
        assert_eq!(
            adpf_legacy_report_ns(18 * MS, target * 4, 26 * MS, target),
            44 * MS
        );
        // cpu > 2 * target_ns -> returns cpu_ns (never under-reports CPU time)
        assert_eq!(
            adpf_legacy_report_ns(75 * MS, 100 * MS, 20 * MS, target),
            75 * MS
        );

        // Zero and negative inputs
        assert_eq!(adpf_legacy_report_ns(0, 40 * MS, 26 * MS, target), 0);
        assert_eq!(adpf_legacy_report_ns(-5 * MS, 40 * MS, 26 * MS, target), 0);
        assert_eq!(adpf_legacy_report_ns(18 * MS, 40 * MS, 0, target), 18 * MS);
        assert_eq!(adpf_legacy_report_ns(18 * MS, 40 * MS, -1, target), 18 * MS);
        assert_eq!(adpf_legacy_report_ns(18 * MS, 40 * MS, 26 * MS, 0), 18 * MS);
        assert_eq!(
            adpf_legacy_report_ns(18 * MS, 40 * MS, 26 * MS, -1),
            18 * MS
        );
        assert_eq!(adpf_legacy_report_ns(18 * MS, 0, 26 * MS, target), 18 * MS);
        assert_eq!(adpf_legacy_report_ns(18 * MS, -1, 26 * MS, target), 18 * MS);
    }

    #[test]
    fn cores_held_drives_live_step_floor_cap_adpf_and_backoff() {
        let _guard = crate::adaptive::BACKOFF_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pn_hal_live_reset();
        crate::heat::ignore(false);
        crate::heat::set_cores_held_for_test(true);

        let mut adv = std::mem::MaybeUninit::<PnAdaptiveAdvice>::uninit();
        let adv = unsafe {
            assert!(pn_hal_live_step(
                0,
                8000,
                12000,
                0,
                0,
                100,
                adv.as_mut_ptr()
            ));
            adv.assume_init()
        };
        assert_eq!(adv.thermal_level, PnThermalLevel::Warm);
        assert_eq!(adv.gpu_floor_cap_pct, 75);
        assert_eq!(pn_hal_floor_top(100, false), 75);
        assert_eq!(
            crate::adaptive::latest_backoff_sample().android_thermal_status,
            2
        );
        let plan = pn_hal_adpf_plan(16_666_667, 16_666_667, 75, true, -1, true);
        assert_eq!(plan.target_ns, 22_222_222);

        // DM_THERMAL_CAP=0 suppresses cores_held escalation.
        pn_hal_live_reset();
        crate::heat::ignore(true);
        crate::heat::set_cores_held_for_test(true);
        let mut adv2 = std::mem::MaybeUninit::<PnAdaptiveAdvice>::uninit();
        let adv2 = unsafe {
            assert!(pn_hal_live_step(
                0,
                8000,
                12000,
                0,
                0,
                100,
                adv2.as_mut_ptr()
            ));
            adv2.assume_init()
        };
        assert_eq!(adv2.thermal_level, PnThermalLevel::Cool);
        assert_eq!(adv2.gpu_floor_cap_pct, 100);
        crate::heat::ignore(false);
        pn_hal_live_reset();
    }

    #[test]
    fn a_restarted_device_starts_a_fresh_tick_interval() {
        let _guard = crate::adaptive::BACKOFF_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *LAST_TICK.lock().unwrap() = Some(Instant::now() - TICK);
        pn_hal_live_reset();
        assert!(LAST_TICK.lock().unwrap().is_none());
        assert!(!pn_hal_live_due());
        assert!(LAST_TICK.lock().unwrap().is_some());
        pn_hal_live_reset();
    }

    #[test]
    fn a_hot_sensor_alone_takes_nothing_back() {
        let _guard = crate::adaptive::BACKOFF_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let zone = std::env::temp_dir().join(format!("pn-hot-sensor-{}", std::process::id()));
        std::fs::write(&zone, "94300\n").unwrap();
        {
            let mut l = LIVE.lock().unwrap();
            l.thermal_zones = vec![zone.clone()];
            l.thermal_probed = true;
        }
        let step = |status| {
            let mut adv = std::mem::MaybeUninit::<PnAdaptiveAdvice>::uninit();
            // SAFETY: `out` is valid for writes, and true means that it was written.
            unsafe {
                assert!(pn_hal_live_step(
                    status,
                    8000,
                    12000,
                    0,
                    0,
                    75,
                    adv.as_mut_ptr()
                ));
                adv.assume_init()
            }
        };
        let cool = step(0);
        // (not pause_lsfg or the flow: this machine's own memory pressure can change them)
        assert_eq!(
            (cool.thermal_level, cool.gpu_floor_cap_pct),
            (PnThermalLevel::Cool, 100)
        );
        let critical = step(4);
        assert_eq!((critical.pause_lsfg, critical.gpu_floor_cap_pct), (true, 0));
        std::fs::remove_file(&zone).unwrap();
    }

    #[test]
    fn slice2_adapt_and_live_state_transitions() {
        let _guard = crate::adaptive::BACKOFF_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut st = VkaAdaptState {
            thermal_level: 0,
            mem_pressure: 0,
            base_flow_pct: 0,
            consecutive_cool_ticks: 0,
            consecutive_relief_ticks: 0,
        };
        let mut adv = VkaAdaptAdvice {
            thermal_level: 0,
            mem_pressure: 0,
            lsfg_flow_pct: 0,
            staging_burst_pct: 0,
            cache_trim_level: 0,
            gpu_floor_cap_pct: 0,
            pause_lsfg: 0,
        };
        // SAFETY: valid local pointers; null pointers return 0 safely.
        unsafe {
            assert_eq!(
                vka_hal_adapt_step(std::ptr::null_mut(), std::ptr::null(), std::ptr::null_mut()),
                0
            );
            vka_hal_adapt_init(&mut st, 80);
            assert_eq!(st.base_flow_pct, 80);
            let cool = VkaAdaptSample {
                temp_c_tenths: 350,
                android_thermal_status: 0,
                avail_ram_mb: 8000,
                total_ram_mb: 12000,
                frame_ms_tenths: 160,
                target_frame_ms_tenths: 167,
            };
            assert_eq!(vka_hal_adapt_step(&mut st, &cool, &mut adv), 1);
            assert_eq!(adv.pause_lsfg, 0);
            let crit = VkaAdaptSample {
                temp_c_tenths: 950,
                android_thermal_status: 4,
                ..cool
            };
            assert_eq!(vka_hal_adapt_step(&mut st, &crit, &mut adv), 1);
            assert_eq!(adv.pause_lsfg, 1);
            assert_eq!(adv.thermal_level, PnThermalLevel::Critical as u8);
            st.thermal_level = 99;
            assert_eq!(vka_hal_adapt_step(&mut st, &cool, &mut adv), 0);
        }
        pn_hal_live_reset();
        pn_hal_live_set_defaults(75, 12000);
        assert_eq!(vka_hal_live_lsfg_flow_pct(), 75);
        assert_eq!(vka_hal_live_lsfg_paused(), 0);
        vka_hal_live_adapt_tick(4, 0, 0);
        assert_eq!(vka_hal_live_lsfg_paused(), 1);
        assert_eq!(vka_hal_live_thermal(), PnThermalLevel::Critical as u8);
        pn_hal_live_reset();
    }
}
