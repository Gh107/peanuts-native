// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The host's side of the companion runtime's smaller services (`rt/shim/shim_services.cpp` calls them by their C names, weakly):
//! the battery ("@device.battery_pct", "@device.charging"), running frame totals ("@perf.fps", "@perf.frametime_ms") and add-on
//! content that is a .nup or a dump ("aoc:"). Nothing here runs on the game's frame path: the tick thread asks about once a
//! second (battery), twice a second (totals) or once (add-on content).

use super::c::{self, PnRtRomfs, now_ns};
use super::text::{Text, find};
use crate::nup;
use crate::registry::pn_companion_is_active;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::os::unix::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering::SeqCst};
use std::sync::{Mutex, PoisonError};

unsafe extern "C" {
    // vka_exec.c: the replay's frame number, and a frame's GPU time in ms, negative while it is not in (or no longer)
    safe fn vka_frame() -> u64;
    safe fn gpb_gpu_ms(frame: u64) -> f64;
}

// ---- battery ----

/// A reading the app pushed is believed this long. Older (the app's loop stopped), the kernel's files are asked.
const FRESH_NS: u64 = 60_000_000_000;
/// Nothing was pushed.
const NEVER: i32 = -2;

/// Percent (-1: the device has no battery), charging, and when it was pushed.
static PERCENT: AtomicI32 = AtomicI32::new(NEVER);
static CHARGING: AtomicBool = AtomicBool::new(false);
static PUSHED_NS: AtomicU64 = AtomicU64::new(0);

/// The app knows the battery from Android's sticky broadcast and pushes it: 0 to 100, or below 0 for a device without one.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub fn push_battery(percent: i32, charging: bool) {
    PERCENT.store(percent.clamp(-1, 100), SeqCst);
    CHARGING.store(charging, SeqCst);
    PUSHED_NS.store(now_ns(), SeqCst);
}

fn is_fresh(percent: i32, pushed_ns: u64, now_ns: u64) -> bool {
    percent != NEVER && now_ns.wrapping_sub(pushed_ns) < FRESH_NS
}

/// The kernel's two lines: the level, and whether it charges or is full, as the emulator's Android side counts it.
fn parse_battery(capacity: &str, status: Option<&str>) -> Option<(i32, bool)> {
    let digits = capacity.trim_start().split(|c: char| !c.is_ascii_digit());
    let percent = digits.into_iter().next()?.parse().ok()?;
    (0..=100)
        .contains(&percent)
        .then_some((percent, matches!(status, Some("Charging" | "Full"))))
}

/// Percent and charging, `None` for a device without a battery or one the system does not let an app read.
fn battery() -> Option<(i32, bool)> {
    let pushed = PERCENT.load(SeqCst);
    if is_fresh(pushed, PUSHED_NS.load(SeqCst), now_ns()) {
        return (pushed >= 0).then(|| (pushed, CHARGING.load(SeqCst)));
    }
    let line = |file: &str| {
        let text =
            std::fs::read_to_string(format!("/sys/class/power_supply/battery/{file}")).ok()?;
        text.lines().next().map(str::to_owned)
    };
    parse_battery(&line("capacity")?, line("status").as_deref())
}

/// # Safety
/// Two variables.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_host_power(percent: *mut c_int, charging: *mut c_int) -> c_int {
    let active = pn_companion_is_active() != 0;
    let now = if active { battery() } else { Some((-1, false)) };
    if let Some((level, charges)) = now {
        // SAFETY: per contract.
        unsafe {
            *percent = level;
            *charging = charges.into();
        }
    }
    (active && now.is_some()).into()
}

// ---- frame totals ----

/// The replay keeps the GPU times of this many frames, and has one about [`LATE`] frames after its frame.
const RING: u64 = 64;
const LATE: u64 = 9;

/// The frames whose GPU time came in, and its sum.
struct Totals {
    next: u64,
    frames: u64,
    sum_ns: i64,
}

impl Totals {
    /// Adds the frames up to `LATE` before `frame` whose time is in. Frames the ring has already dropped (a step came late) are
    /// passed over, never counted with another frame's time.
    fn step(&mut self, frame: u64, gpu_ms: impl Fn(u64) -> f64) {
        if frame < self.next {
            self.next = 0; // (the counter never goes back; a guard, not a case)
        }
        let Some(end) = (frame + 1).checked_sub(LATE) else {
            return;
        };
        for f in self.next.max(end.saturating_sub(RING - LATE))..end {
            let ms = gpu_ms(f);
            if ms >= 0.0 {
                self.sum_ns += (ms * 1e6) as i64;
                self.frames += 1;
            }
        }
        self.next = self.next.max(end);
    }
}

/// The game's frames, and the time a frame took: on the emulator without its waits. The nearest the host measures is the GPU's
/// busy time a frame, so the system's frames are the ones whose time came in. A driver without timestamps counts none, and no
/// frame time is published then.
///
/// # Safety
/// Three variables.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_host_perf_totals(game: *mut u64, system: *mut u64, time_ns: *mut i64) {
    static TOTALS: Mutex<Totals> = Mutex::new(Totals {
        next: 0,
        frames: 0,
        sum_ns: 0,
    });
    let now = if pn_companion_is_active() != 0 {
        let mut totals = TOTALS.lock().unwrap_or_else(PoisonError::into_inner);
        let frame = vka_frame();
        totals.step(frame, |f| gpb_gpu_ms(f));
        (frame, totals.frames, totals.sum_ns)
    } else {
        (0, 0, 0)
    };
    // SAFETY: per contract.
    unsafe { (*game, *system, *time_ns) = now };
}

// ---- the table for extensions ----

pub unsafe extern "C" fn api_frames(_: *mut c_void) -> u64 {
    vka_frame()
}

pub unsafe extern "C" fn api_battery(_: *mut c_void, charging: *mut i32) -> i32 {
    let (percent, charges) = battery().unwrap_or((-1, false));
    if !charging.is_null() {
        // SAFETY: the table's contract.
        unsafe { *charging = charges.into() };
    }
    percent
}

// ---- add-on content ----

/// What the host's own mount makes of add-on content `index` of the folder (`hle_fs.c`): `<index>.nup` or `<index>.nsp`, a file,
/// a link to an open file (`fd:<n>/<name>`), or a complete link of a picked dump. `None`: neither, or it does not fit.
fn add_on_spec(folder: &[u8], index: i32) -> Option<Vec<u8>> {
    let found = ["nup", "nsp"].into_iter().find_map(|kind| {
        let dump = kind == "nsp";
        let spec = |file: &[u8]| {
            let tail = format!("{}aoc/{index}", if dump { "|" } else { ":" });
            [if dump { &b"nsp:"[..] } else { b"" }, file, tail.as_bytes()].concat()
        };
        let file = [folder, format!("/{index}.{kind}").as_bytes()].concat();
        let at = super::package::path(&file);
        if at.is_file() {
            return Some(spec(&file));
        }
        let link = at.read_link().ok()?;
        let link = link.as_os_str().as_bytes();
        let picked = format!("|aoc/{index}|pick/");
        if link.starts_with(b"fd:") && link.len() > 3 {
            Some(spec(link))
        } else if dump && link.starts_with(b"nsp:") && find(link, picked.as_bytes()).is_some() {
            Some(link.to_owned())
        } else {
            None
        }
    });
    found.filter(|spec| spec.len() < 1300)
}

/// The container stays open as long as the process: the runtime opens "aoc:" once a game and keeps it.
///
/// # Safety
/// A C string, a variable, and a buffer with its size.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_host_aoc_open(
    folder: *const c_char,
    index: c_int,
    out: *mut PnRtRomfs,
    why: *mut c_char,
    cap: usize,
) -> c_int {
    // SAFETY: per contract, and the host's operations, which stay.
    unsafe {
        let spec = add_on_spec(CStr::from_ptr(folder).to_bytes(), index);
        let Some(spec) = spec.and_then(|s| CString::new(s).ok()) else {
            let text = Text::<128>::literal(
                b"neither a .nup nor a dump the host reads (a RomFS image is not read for a companion)",
            );
            libc::snprintf(why, cap, c"%s".as_ptr(), text.c_str().as_ptr());
            return 0;
        };
        let provider = nup::pn_nup_create(
            &c::pn_nup_images,
            spec.as_ptr(),
            0,
            std::ptr::null(),
            why,
            cap,
        );
        if provider.is_null() {
            return 0;
        }
        *out = PnRtRomfs::over(provider);
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn specs_of_add_on_content() {
        let folder = std::env::temp_dir().join(format!("pn-add-ons-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("4")).unwrap();
        for file in ["2.nup", "3.nsp", "5.img"] {
            std::fs::write(folder.join(file), b"x").unwrap();
        }
        let picked = "nsp:/games/a.nsp|aoc/9|pick/1";
        for (to, link) in [
            ("fd:17/Game DLC.nup", "6.nup"),
            ("fd:18/dlc.nsp", "7.nsp"),
            ("/nowhere/x.nup", "8.nup"),
            (picked, "9.nsp"),
            (picked, "10.nsp"),
        ] {
            std::os::unix::fs::symlink(to, folder.join(link)).unwrap();
        }
        let name = folder.to_str().unwrap().to_owned();
        let spec =
            |index| add_on_spec(name.as_bytes(), index).map(|s| String::from_utf8(s).unwrap());
        assert_eq!(spec(2), Some(format!("{name}/2.nup:aoc/2")));
        assert_eq!(spec(3), Some(format!("nsp:{name}/3.nsp|aoc/3")));
        assert_eq!(spec(6).as_deref(), Some("fd:17/Game DLC.nup:aoc/6"));
        assert_eq!(spec(7).as_deref(), Some("nsp:fd:18/dlc.nsp|aoc/7"));
        assert_eq!(spec(9).as_deref(), Some(picked));
        for nothing in [1, 4, 5, 8, 10] {
            assert_eq!(spec(nothing), None);
        }
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(add_on_spec(&[b'x'; 1300], 2), None); // no room: not a cut one
    }

    #[test]
    fn totals_over_the_ring_of_gpu_times() {
        let ring = RefCell::new([(u64::MAX, 0.0); RING as usize]);
        let put = |frames: std::ops::Range<u64>, ms: f64| {
            frames.for_each(|f| ring.borrow_mut()[(f % RING) as usize] = (f, ms));
        };
        // a frame that left the ring has no time
        let gpu_ms = |f: u64| match ring.borrow()[(f % RING) as usize] {
            (frame, ms) if frame == f => ms,
            _ => -1.0,
        };
        let mut totals = Totals {
            next: 0,
            frames: 0,
            sum_ns: 0,
        };
        put(0..5, 2.0);
        totals.step(5, gpu_ms);
        assert_eq!((totals.frames, totals.sum_ns), (0, 0)); // nothing is 9 frames old yet
        put(5..40, 2.0);
        put(20..21, -1.0); // its time never came in
        totals.step(39, gpu_ms);
        assert_eq!(
            (totals.next, totals.frames, totals.sum_ns),
            (31, 30, 60_000_000)
        );
        totals.step(39, gpu_ms); // the same frame again adds nothing
        assert_eq!(totals.frames, 30);
        put(40..400, 4.0); // a step that comes 360 frames late: only what the ring still holds
        totals.step(399, gpu_ms);
        assert_eq!(
            (totals.next, totals.frames, totals.sum_ns),
            (391, 85, 280_000_000)
        );
        totals.step(3, gpu_ms); // a counter that went back: starts over
        assert_eq!((totals.next, totals.frames), (0, 85));
    }

    #[test]
    fn a_battery_that_was_pushed_and_the_kernels_lines() {
        assert!(!is_fresh(NEVER, 0, 5));
        assert!(is_fresh(80, 1000, 1000 + FRESH_NS - 1));
        assert!(!is_fresh(80, 1000, 1000 + FRESH_NS));
        assert!(is_fresh(-1, 1000, 2000)); // "no battery" is a reading too
        assert_eq!(parse_battery("57", Some("Charging")), Some((57, true)));
        assert_eq!(parse_battery("100", Some("Full")), Some((100, true)));
        assert_eq!(parse_battery("3", Some("Discharging")), Some((3, false)));
        assert_eq!(parse_battery("40", None), Some((40, false)));
        for nothing in ["", "101", "-5", "full"] {
            assert_eq!(parse_battery(nothing, Some("Full")), None);
        }
    }
}
