// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The adaptive controller while the game runs (`vka_hal.c` `vka_hal_live_adapt_tick`, every few seconds): it reads
//! the kernel's memory pressure itself (`/proc/pressure/memory`, else the process's major fault rate), steps
//! [`crate::adapt_step`], keeps the advice for the readers that act on it ([`pn_hal_live_cache_trim`],
//! [`pn_hal_live_staging_burst_pct`], [`pn_hal_floor_top`]) and writes the `hal-adapt` log line when the advice
//! changes.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::time::Instant;

use crate::adaptive::{
    PN_PSI_UNKNOWN, PnAdaptiveAdvice, PnAdaptiveSample, PnAdaptiveState, adapt_init, adapt_step,
};

static TRIM: AtomicU8 = AtomicU8::new(0);
static STAGING: AtomicU32 = AtomicU32::new(100);
static FLOOR_CAP: AtomicU32 = AtomicU32::new(100);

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
            .find(|l| l.starts_with(kind))
            .and_then(|l| l.split_whitespace().find_map(|f| f.strip_prefix("avg10=")))
            .and_then(|v| v.parse::<f64>().ok())
            .map_or(PN_PSI_UNKNOWN, |v| {
                (v * 100.0).round().clamp(0.0, (PN_PSI_UNKNOWN - 1) as f64) as u32
            })
    };
    (avg10("some "), avg10("full "))
}

/// The major fault count (field 12) of a `/proc/<pid>/stat` line.
pub fn parse_majflt(stat: &str) -> Option<u64> {
    // the name in parentheses may hold spaces: count from after its last ')'
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(9)?.parse().ok()
}

/// The next HAL start begins with a fresh controller (the device's flow default may differ).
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
    let (some, full) = std::fs::read_to_string("/proc/pressure/memory")
        .map_or((PN_PSI_UNKNOWN, PN_PSI_UNKNOWN), |t| parse_psi(&t));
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

/// The image cache trim the last tick advised: 0 none, 1 Tight (evict to half), 2 Critical (to a quarter); 0 before
/// the first tick.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_live_cache_trim() -> u8 {
    TRIM.load(Ordering::Relaxed)
}

/// The share of the upload burst the last tick allows, 25 to 100 %; 100 before the first tick.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_live_staging_burst_pct() -> u32 {
    STAGING.load(Ordering::Relaxed)
}

/// The GPU clock floor to use, in % of the highest clock: `floor` (`DM_VK_GPU_FLOOR`) clamped to 0..100 and capped by
/// the last tick's thermal advice (Warm 75, Hot 40, Critical 0; 100 before the first tick).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_floor_top(floor: i32) -> i32 {
    floor
        .clamp(0, 100)
        .min(FLOOR_CAP.load(Ordering::Relaxed) as i32)
}
