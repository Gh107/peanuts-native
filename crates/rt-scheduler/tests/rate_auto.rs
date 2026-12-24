// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The frame rate "Auto" as the host feeds it. A process of its own: there is one rule in each.

use rt_scheduler::frame_rate::*;
use std::process::Command;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::Relaxed};

static NOW: AtomicU64 = AtomicU64::new(1_000_000_000);
static MOVIE: AtomicI32 = AtomicI32::new(0);
static ROWS: AtomicI32 = AtomicI32::new(60);

extern "C" fn now() -> u64 {
    NOW.load(Relaxed)
}
extern "C" fn movie() -> i32 {
    MOVIE.load(Relaxed)
}
extern "C" fn no() -> bool {
    false
}
extern "C" fn none() -> i32 {
    0
}
extern "C" fn gpu_ms(_: u64) -> f64 {
    -1.0
}

const HOST: PnRateHost = PnRateHost {
    now,
    thermal_cap: no,
    thermal: none,
    movie,
    limit_step: none,
    target: none,
    target_gen: none,
    engine: none,
    engine_floor: none,
    holds: no,
    gpu_ms,
};

/// The state page (`engine/host/hle.h` `dm_fps_state`).
#[repr(C, align(8))]
struct Page([u32; 16]);

fn page(elapsed: u32, fixed: u32) -> Page {
    let mut page = Page([0; 16]);
    (page.0[0], page.0[0x24 / 4], page.0[0x3c / 4]) = (60f32.to_bits(), fixed, elapsed);
    page
}

fn present(page: &mut Option<Page>, n: u64) -> bool {
    NOW.fetch_add(19_000_000, Relaxed); // 52.6 fps
    let shown = PnRatePresent {
        present: n,
        frame: n,
        start: 0,
        waited: 0,
    };
    let page = page
        .as_mut()
        .map_or(std::ptr::null_mut(), |p| p.0.as_mut_ptr());
    // SAFETY: both point to live values; the page is null or 64 bytes at a multiple of 8.
    unsafe { pn_sched_rate_present(&HOST, page.cast(), &shown) }
}

/// The limit after half a minute of play that is too slow for 60.
fn after(display: bool, clocked: bool, mut page: Option<Page>) -> i32 {
    pn_sched_rate_config(60, display);
    let limit = |of| pn_sched_rate_limit(of, 60, false, display, clocked);
    assert_eq!(limit(1), 60);
    // what the game's memory rows let through
    assert_eq!(pn_sched_rate_held(ROWS.load(Relaxed)), ROWS.load(Relaxed));
    let changed = (1..2000).filter(|&n| present(&mut page, n)).count();
    let at = limit(1);
    assert_eq!((at, changed), (if changed == 1 { 30 } else { 60 }, changed));
    // another choice ends it, and the present after that hands the game's clock the rate again
    assert_eq!(limit(60), 60);
    assert!(present(&mut page, 2000) && !present(&mut page, 2001));
    at
}

#[test]
fn it_goes_down_only_in_a_game_that_is_right_at_any_rate() {
    // what the launcher says is read once a process: with a clock in memory rows
    // the main has to have them, and without its rates the profile's limit stays
    for (name, value) in [("DM_FPSLOCKER", "rows"), ("DM_FPS_AUTO_RATES", "")] {
        let mut other = Command::new(std::env::current_exe().unwrap());
        other.args(["--ignored", "--exact", "in_a_process_of_its_own"]);
        other.env("DM_FPS_AUTO_RATES", "30-60").env(name, value);
        assert!(other.status().unwrap().success(), "{name}={value}");
    }
    // SAFETY: the only test of this process, before anything else reads the environment.
    unsafe { std::env::set_var("DM_FPS_AUTO_RATES", "30,45") };
    assert_eq!(after(true, false, None), 30);
    assert_eq!(after(true, true, Some(page(1, 0))), 30);
    // the rate follows the interval the game sets, whole steps, a scene it holds at 30 itself (a page's, then its rows'), a film
    assert_eq!(after(false, false, None), 60);
    assert_eq!(after(true, true, Some(page(0, 0))), 60);
    assert_eq!(after(true, true, Some(page(1, 1))), 60);
    ROWS.store(30, Relaxed);
    assert_eq!(after(true, false, None), 60);
    ROWS.store(60, Relaxed);
    MOVIE.store(1, Relaxed);
    assert_eq!(after(true, false, None), 60);
    // heat holds what the rule has not lowered, but not the rate the player chose
    assert_eq!(pn_sched_rate_limit(1, 60, true, true, true), 30);
    assert_eq!(pn_sched_rate_chosen(1, 60), 60);
}

#[test]
#[ignore = "run by the test above"]
fn in_a_process_of_its_own() {
    if std::env::var("DM_FPS_AUTO_RATES").unwrap().is_empty() {
        for own in [0, 30, 60] {
            assert_eq!(pn_sched_rate_limit(1, own, false, true, true), own);
            assert_eq!(pn_sched_rate_chosen(1, own), own);
            for n in 1..2000 {
                assert!(!present(&mut None, n));
            }
        }
        return;
    }
    assert_eq!(after(true, false, None), 60);
    assert_eq!(after(true, true, None), 30);
    // a main without its rows, in a game whose profile says 30
    let limit = |clocked| pn_sched_rate_limit(1, 30, false, true, clocked);
    limit(false);
    present(&mut None, 1);
    for n in 2..2000 {
        assert_eq!((limit(false), present(&mut None, n)), (30, false));
    }
}
