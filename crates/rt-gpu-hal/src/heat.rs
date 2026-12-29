// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the phone does about its heat: whether it is about to throttle, and what it lets its main cores run at.
//!
//! - **About to throttle**: Android's headroom is 1.0 where it calls the thermal status severe. In runs of testers' phones
//!   the frame rate gave way before the status said so: a Mali-G710 phone went from 60 to 34 fps while the headroom climbed
//!   from 0.79 to 0.95 at status 1, and to 20 at status 3. A phone that stays below 0.95 holds what it does, up to 0.94 for
//!   minutes. So 0.95 counts as severe, until the headroom has been under 0.88 for a minute.
//! - **Main cores held**: some phones lower the clock their cores may reach and still report status 0 (2,803 to 1,113 MHz in
//!   five minutes on an Adreno 735 phone). Exposed via [`cores_held`] / [`pn_hal_cores_held`] so the GPU clock floor can
//!   avoid deepening CPU thermal throttling while GPU load is modest, and feeding [`crate::live::effective_thermal_status`]
//!   so silent main-cluster throttling escalates the adaptive controller to at least `Warm` (status 2) unless `DM_THERMAL_CAP=0`.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Android's status "severe".
const SEVERE: i32 = 3;
const NEAR: f32 = 0.95;
const CALM: f32 = 0.88;
/// Ticks of [`crate::live::TICK`], 5 s: a minute.
const CALM_TICKS: u8 = 12;
/// The share of their highest clock under which the main cores count as held, in percent (the overlay's red), and from
/// which they no longer do; with the ticks each needs.
const HELD: u64 = 65;
const FREE: u64 = 75;
const HELD_TICKS: u8 = 2;
const FREE_TICKS: u8 = 3;

static NEAR_SEVERE: AtomicBool = AtomicBool::new(false);
static CORES_HELD: AtomicBool = AtomicBool::new(false);
static IGNORE: AtomicBool = AtomicBool::new(false);
static WATCH: Mutex<Watch> = Mutex::new(Watch {
    heat: Heat::new(),
    cores: Cores::new(),
    main: None,
});

struct Watch {
    heat: Heat,
    cores: Cores,
    /// The main cores' folder and highest clock (kHz), once looked for.
    main: Option<Option<(PathBuf, u64)>>,
}

/// Whether the phone is about to throttle.
#[derive(Debug, Default)]
pub struct Heat {
    near: bool,
    calm: u8,
}

impl Heat {
    pub const fn new() -> Self {
        Self {
            near: false,
            calm: 0,
        }
    }

    /// One tick. `headroom`: NaN where the phone gives none, then the status decides alone.
    pub fn step(&mut self, status: i32, headroom: f32) -> bool {
        if status >= SEVERE || headroom >= NEAR {
            (self.near, self.calm) = (true, 0);
        } else if headroom >= CALM {
            self.calm = 0;
        } else {
            self.calm = self.calm.saturating_add(1);
            self.near &= self.calm < CALM_TICKS;
        }
        self.near
    }
}

/// Whether the phone holds its main cores down.
#[derive(Debug, Default)]
pub struct Cores {
    held: bool,
    ticks: u8,
}

impl Cores {
    pub const fn new() -> Self {
        Self {
            held: false,
            ticks: 0,
        }
    }

    /// One tick with the clock they may reach and their highest (0 = not readable).
    pub fn step(&mut self, may: u64, highest: u64) -> bool {
        let (other, needs) = if self.held {
            (may * 100 >= highest * FREE, FREE_TICKS)
        } else {
            (may != 0 && may * 100 < highest * HELD, HELD_TICKS)
        };
        self.ticks = if other { self.ticks + 1 } else { 0 };
        if self.ticks == needs {
            (self.held, self.ticks) = (!self.held, 0);
        }
        self.held
    }
}

fn number(path: &Path) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// The main cores under `root`: the group with the most cores, of two equal ones the slower, as the overlay picks it.
pub fn main_cores(root: &Path) -> Option<(PathBuf, u64)> {
    let groups = std::fs::read_dir(root).ok()?.flatten().map(|e| e.path());
    let groups = groups.filter_map(|dir| {
        let highest = number(&dir.join("cpuinfo_max_freq")).filter(|&f| f != 0)?;
        let cores = std::fs::read_to_string(dir.join("related_cpus"))
            .map_or(1, |t| t.split_whitespace().count());
        Some((cores, std::cmp::Reverse(highest), dir))
    });
    groups.max().map(|(_, highest, dir)| (dir, highest.0))
}

/// Whether the phone is about to throttle or already does, as of the last tick.
pub fn near_severe() -> bool {
    NEAR_SEVERE.load(Relaxed)
}

/// Whether the phone is holding its main CPU cluster below 65 % of its max clock (cleared at >= 75 %).
pub fn cores_held() -> bool {
    CORES_HELD.load(Relaxed)
}

/// C entry point returning whether the main CPU cluster is currently thermally held down.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_cores_held() -> bool {
    cores_held()
}

/// The player wants nothing taken back for the headroom (`DM_THERMAL_CAP=0`); Android's own status still counts.
pub fn ignore(on: bool) {
    IGNORE.store(on, Relaxed);
}

/// Whether `DM_THERMAL_CAP=0` is suppressing proactive thermal throttling (`near_severe` / `cores_held`).
pub fn is_ignored() -> bool {
    IGNORE.load(Relaxed)
}

#[cfg(test)]
pub(crate) fn set_cores_held_for_test(held: bool) {
    CORES_HELD.store(held, Relaxed);
}

/// One tick, before [`crate::pn_hal_live_step`]'s: Android's thermal status (-1 unknown) and headroom (NaN unknown). Logs a
/// line when the phone begins or ends to be about to throttle, or to hold its main cores.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_live_heat(status: i32, headroom: f32) {
    let Ok(mut w) = WATCH.lock() else { return };
    let near = w.heat.step(status, headroom) && !IGNORE.load(Relaxed);
    if NEAR_SEVERE.swap(near, Relaxed) != near {
        let what = if near {
            "the phone is about to throttle: from here on a lower GPU clock floor, less for frame generation and uploads, and a step down for the frame rate Auto (DM_THERMAL_CAP=0 turns this off)"
        } else {
            "the phone has cooled down"
        };
        say(&format!(
            "{what} (thermal status {status}, headroom {headroom:.2})"
        ));
    }
    let root = Path::new("/sys/devices/system/cpu/cpufreq");
    let Some((dir, highest)) = w.main.get_or_insert_with(|| main_cores(root)).clone() else {
        return;
    };
    let may = number(&dir.join("scaling_max_freq")).unwrap_or(0);
    let was = w.cores.held;
    let held = w.cores.step(may, highest);
    CORES_HELD.store(w.cores.held, Relaxed);
    if held != was {
        let (may, highest) = (may / 1000, highest / 1000);
        let share = may * 100 / highest.max(1);
        say(&if held {
            format!(
                "the phone holds its main cores at {share} % of their clock ({may} of {highest} MHz), thermal status {status}, headroom {headroom:.2}"
            )
        } else {
            format!(
                "the main cores may run at {share} % of their clock again ({may} of {highest} MHz)"
            )
        });
    }
}

fn say(line: &str) {
    use std::io::Write as _;
    // (one write, so the line does not mix with the C lines other threads write)
    let _ = std::io::stderr().write_all(format!("[dm] [vk] heat: {line}\n").as_bytes());
}

pub(crate) fn reset() {
    if let Ok(mut w) = WATCH.lock() {
        (w.heat, w.cores) = (Heat::new(), Cores::new());
    }
    NEAR_SEVERE.store(false, Relaxed);
    CORES_HELD.store(false, Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cores_held_hysteresis_requires_2_ticks_down_and_3_ticks_up() {
        let mut cores = Cores::new();
        let max = 3_000_000u64;

        // 0 (unreadable) never triggers held.
        assert!(!cores.step(0, max));
        assert!(!cores.step(0, max));

        // Exactly 65 % is not held; below 65 % needs 2 consecutive ticks.
        assert!(!cores.step(max * 65 / 100, max));
        assert!(!cores.step(max * 64 / 100, max));
        assert!(!cores.step(max * 65 / 100, max)); // resets streak
        assert!(!cores.step(max * 60 / 100, max));
        assert!(cores.step(max * 60 / 100, max));

        // Clearing requires 3 consecutive ticks >= 75 %.
        assert!(cores.step(max * 74 / 100, max));
        assert!(cores.step(max * 75 / 100, max));
        assert!(cores.step(max * 75 / 100, max));
        assert!(cores.step(max * 74 / 100, max)); // resets streak
        assert!(cores.step(max * 75 / 100, max));
        assert!(cores.step(max * 80 / 100, max));
        assert!(!cores.step(max * 75 / 100, max));
    }

    #[test]
    fn cores_held_atomic_and_ffi_reflect_state_and_reset() {
        // The live-step tests also set and reset CORES_HELD.
        let _guard = crate::adaptive::BACKOFF_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reset();
        assert!(!cores_held());
        assert!(!pn_hal_cores_held());

        CORES_HELD.store(true, Relaxed);
        assert!(cores_held());
        assert!(pn_hal_cores_held());

        reset();
        assert!(!cores_held());
        assert!(!pn_hal_cores_held());
    }
}
