// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The adaptive controller while the game runs (`vka_hal.c` `vka_hal_live_adapt_tick`, every few seconds): it reads
//! the kernel's memory pressure itself (`/proc/pressure/memory`, else the process's major fault rate), steps
//! [`crate::adapt_step`], keeps the advice for the readers that act on it ([`pn_hal_live_cache_trim`],
//! [`pn_hal_live_staging_burst_pct`], [`pn_hal_floor_top`]) and writes the `hal-adapt` log line when the advice
//! changes.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

use crate::adaptive::{
    PN_PSI_UNKNOWN, PnAdaptiveAdvice, PnAdaptiveSample, PnAdaptiveState, PnAdpfPlan, adapt_init,
    adapt_step, adpf_plan,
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
    if level <= 0 {
        0
    } else if level == 15 || level >= 40 {
        2
    } else {
        1
    }
}

const fn os_trim_is_urgent(level: i32) -> bool {
    level >= 10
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
    logged: Option<(u8, u8, bool, u32)>,
}

static LIVE: Mutex<Live> = Mutex::new(Live {
    state: None,
    faults: None,
    logged: None,
});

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
        };
    }
    TRIM.store(0, Ordering::Relaxed);
    STAGING.store(100, Ordering::Relaxed);
    FLOOR_CAP.store(100, Ordering::Relaxed);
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
    let sample = PnAdaptiveSample {
        temp_c_tenths: 0,
        android_thermal_status: thermal_status.clamp(0, 5) as u8,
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
    TRIM.store(adv.cache_trim_level, Ordering::Relaxed);
    STAGING.store(adv.staging_burst_pct, Ordering::Relaxed);
    FLOOR_CAP.store(adv.gpu_floor_cap_pct, Ordering::Relaxed);
    let key = (
        adv.thermal_level as u8,
        adv.mem_pressure as u8,
        adv.pause_lsfg,
        adv.lsfg_flow_pct,
    );
    if l.logged != Some(key) {
        l.logged = Some(key);
        let pct = |v: u32| {
            if v == PN_PSI_UNKNOWN {
                "?".to_string()
            } else {
                format!("{:.2}%", v as f64 / 100.0)
            }
        };
        // one write, so the line does not mix with the C lines other threads write
        let line = format!(
            "[dm] [vk] hal-adapt: thermal={} mem_pressure={} avail={avail_mb}/{total_mb}MB lsfg_flow={}% pause_lsfg={} trim={} psi_some={} psi_full={} major_faults={} staging={}% floor_cap={}%\n",
            adv.thermal_level as u8,
            adv.mem_pressure as u8,
            adv.lsfg_flow_pct,
            adv.pause_lsfg as u8,
            adv.cache_trim_level,
            pct(some),
            pct(full),
            if majflt.is_some() {
                format!("{faults_per_s}/s")
            } else {
                "-".to_string()
            },
            adv.staging_burst_pct,
            adv.gpu_floor_cap_pct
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

/// Called every frame (`vka_perf.c` `pace_tick`): whether the adaptive HAL's tick is due now.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_live_due() -> bool {
    LAST_TICK
        .lock()
        .is_ok_and(|mut l| due_at(&mut l, Instant::now()))
}

/// Records Android `ComponentCallbacks2.onTrimMemory(level)` in a single lock-free atomic word.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_os_trim(level: i32) {
    let stored_level = if level <= 0 { 0 } else { level };
    let urgent = os_trim_is_urgent(stored_level);
    let mut cur = OS_TRIM_STATE.load(Ordering::Acquire);
    loop {
        let (_, _, generation) = unpack_os_trim(cur);
        let next_gen = if stored_level >= 5 {
            generation.wrapping_add(1)
        } else {
            generation
        };
        let next = pack_os_trim(stored_level, urgent, next_gen);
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
/// the last tick's thermal advice (Warm 75, Hot 40, Critical 0; 100 before the first tick).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_floor_top(floor: i32) -> i32 {
    floor
        .clamp(0, 100)
        .min(FLOOR_CAP.load(Ordering::Relaxed) as i32)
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
