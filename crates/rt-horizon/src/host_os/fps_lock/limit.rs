// SPDX-License-Identifier: GPL-3.0-only
//! The host's frame limiter: it holds the game to at most a limit's frames a second, waiting on the game's thread before the present until 1 / limit after
//! the previous frame's deadline; a frame that comes late starts a new schedule. For games whose speed follows the measured frame rate
//! ([`super::sead`]) it is the frame rate cap: with the present interval no longer pacing the game (`DM_PRESENT_INTERVAL=display`) the game runs as
//! fast as it can. For any other game it is a cap below the game's own rate: the game keeps its present interval, so that it is right only for one whose
//! logic steps by the time between frames; a steady frame time and less heat in place of a rate that wanders below the game's own.

use super::{General, dm_fps_lock_engine, dm_fps_lock_floor};
use super::{
    Own, PnFpsKind, Row, Text, Written, dm_fps_limit_state, dm_fps_state, dm_fps_target, limiters,
    log, memory, profile, read_i32, write_32,
};
use crate::fps_lock::{pn_hz_fps_limit_step, pn_hz_fps_steps, pn_hz_fps_steps_cap};
use rt_config::env_store;
use std::ffi::c_int;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicU32,
    Ordering::{Relaxed, SeqCst},
};

unsafe extern "C" {
    // plat.h: the platform's monotonic clock and sleep
    safe fn plat_abs_time() -> u64;
    safe fn plat_wait_until(time: u64);
    /// `movie.rs`: a movie handed out a picture in the last half second.
    safe fn dm_movie_playing() -> c_int;
    /// rt-nvn `host/rate.rs`. Sampled whatever the limit, so that its 30 calm seconds also count while the limit is 30 or less.
    safe fn dm_thermal_capped() -> c_int;
    /// rt-vk-backend: a period that is a whole division of the panel's rate, in the panel's measured refreshes (60 on a 59.83 Hz panel: 16.71 ms).
    safe fn vka_panel_tick(period: u64) -> u64;
    // rt-scheduler
    safe fn pn_sched_rate_limit(
        limit: c_int,
        own: c_int,
        hot: bool,
        one_vsync: bool,
        clocked: bool,
    ) -> c_int;
    safe fn pn_sched_rate_held(limit: c_int) -> c_int;
    safe fn pn_sched_rate_chosen(limit: c_int, own: c_int) -> c_int;
    safe fn pn_sched_limit_next(next: &mut u64, now: u64, period: u64) -> u64;
    safe fn pn_sched_latency_on() -> bool;
    safe fn pn_sched_latency_limit(now: u64, next: &mut u64, period: u64, wake: u64) -> u64;
}

// ---------- The frame step's state page (`hle.h`) ----------

pub fn step_page() -> *mut u8 {
    // SAFETY: loader.c's.
    unsafe { &dm_fps_state }.load(Relaxed)
}
/// The word at `at` of the page.
///
/// # Safety
/// There is a page.
unsafe fn step_word(at: usize) -> &'static AtomicU32 {
    // SAFETY: the caller's contract; the page stays mapped.
    unsafe { AtomicU32::from_ptr(step_page().add(at).cast()) }
}
/// The game steps by elapsed time.
fn elapsed_step() -> bool {
    // SAFETY: there is one.
    !step_page().is_null() && unsafe { step_word(0x3c) }.load(Relaxed) == 1
}

// ---------- The limit ----------

/// The launcher's in-game panel while the game runs, else (-1) `DM_FPS_LIMIT` (the launcher's choice at the start, or the player's own line), else the
/// profile's `fps_limit`; 0 none, 1 Auto (rt-scheduler `rate_auto.rs`).
static LIMIT: AtomicI32 = AtomicI32::new(-1);
static LIMIT_GEN: AtomicU32 = AtomicU32::new(0);

#[unsafe(no_mangle)]
pub extern "C" fn nxhost_fps_limit_set(fps: c_int) {
    LIMIT.store(fps.max(-1), SeqCst);
    LIMIT_GEN.fetch_add(1, SeqCst);
    log(format_args!(
        "main: frame limit {fps} fps{}",
        match fps {
            1.. => "",
            0 => " (none)",
            _ => " (as at the start)",
        }
    ));
    dm_fps_step_fold();
}

fn chosen() -> c_int {
    let limit = LIMIT.load(SeqCst);
    if limit >= 0 {
        return limit;
    }
    let asked = env_store::fps_limit();
    let limit = asked.unwrap_or(profile().fps_limit).max(0);
    if LIMIT.compare_exchange(-1, limit, SeqCst, SeqCst).is_ok() && limit != 0 {
        let from = if asked.is_some() {
            "DM_FPS_LIMIT"
        } else {
            "game profile fps_limit"
        };
        log(format_args!("main: frame limit {limit} fps ({from})"));
    }
    LIMIT.load(SeqCst)
}

/// The limit in effect. The thermal cap (on Android only for a game that opts in) holds one above 30 at 30, as the player's own choice of 30 would, also
/// one through reviewed memory rows (Hogwarts Legacy). A game without a limit keeps its own rate. The hold logs when it starts and when the device has
/// cooled (a limit lowered to 30 or less while hot logs as itself).
pub fn limit_now() -> c_int {
    static HELD: AtomicBool = AtomicBool::new(false);
    let mut limit = chosen();
    let hot = dm_thermal_capped() != 0;
    let hold = hot && limit > 30;
    if HELD.swap(hold, SeqCst) != hold {
        if hold {
            log(format_args!(
                "main: frame limit {limit} fps held at 30 while the device is hot (thermal cap; DM_THERMAL_CAP=0 turns it off)"
            ));
        } else if !hot {
            log(format_args!(
                "main: frame limit {limit} fps again (thermal cap over)"
            ));
        }
    }
    if hold {
        limit = 30;
    }
    let profile = profile();
    // Auto's rate; a main without the clock its profile names is not held under 60
    let limit = pn_sched_rate_limit(
        limit,
        profile.fps_limit,
        hot,
        profile.present_display,
        !step_page().is_null() || memory::active(),
    );
    memory::effective(limit.max(0))
}

/// The limit as the frame step's cap, in whole vsyncs: 60, 30 or 20 fps, 0 for no limit or no frame step.
///
/// A game with a frame step (the rewriter's stubs, a state page: loader.c) steps its game time by the vsyncs the host hands it each frame (rt-scheduler
/// `frame_rate.rs`). The limiter alone held such a game's frames to the limit while the game went on stepping by its own interval: Ocarina of Time
/// (0400486024DEC000) kept interval 1 (1/60 s a frame) at the profile's 30 fps limit and ran at half speed, and at 25 fps uncapped at 0.4. So a limit
/// between them is held at the whole-vsync rate below it (45 and 40: 30 fps, with game time = real time), and the frame step paces the
/// presents, so that the limiter does not wait as well (its wait would count in the step's cost and look like late frames). Below 20 the limiter waits,
/// as a step of 4 vsyncs is not one the games' own logic uses. A framework's step count ([`steps`]) holds the limit the same way. An elapsed-time step
/// does not quantize the rate.
#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_limit_step() -> c_int {
    let stepped = !step_page().is_null() && !elapsed_step();
    if stepped || limiters().is_some_and(|l| l.steps()) {
        pn_hz_fps_limit_step(limit_now())
    } else {
        0
    }
}

/// The frame step's cap in the state page (+0, a float; 0: the stubs run the game's own logic): the cap or the limit's step, whichever is lower. The
/// stubs know 30 and 60 (several compare with 30.0): a 20 fps limit writes 30 there, and rt-scheduler's `frame_rate.rs` takes the 20 from
/// [`dm_fps_limit_step`].
#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_step_fold() {
    // the cap the player chose, before the engine's or the thermal limits
    // SAFETY: loader.c's, null or a word of main's that stays.
    if let Some(told) = unsafe { dm_fps_limit_state.load(Relaxed).as_ref() } {
        let limit = pn_sched_rate_chosen(chosen(), profile().fps_limit);
        told.store(limit as u32, Relaxed);
    }
    if step_page().is_null() {
        return;
    }
    // SAFETY: there is a page.
    let cap = unsafe { step_word(0) };
    if elapsed_step() {
        let limit = limit_now();
        let rate = if limit != 0 { limit } else { dm_fps_target() };
        cap.store((rate as f32).to_bits(), Relaxed);
        return;
    }
    let was = f32::from_bits(cap.load(Relaxed));
    let (target, step) = (dm_fps_target(), dm_fps_limit_step());
    let mut held = if matches!(target, 30 | 60) { target } else { 0 };
    if step != 0 && (held == 0 || step < held) {
        held = step;
    }
    let rate = match held {
        0 => 0.0,
        held => held.max(30) as f32,
    };
    cap.store(rate.to_bits(), Relaxed);
    static TOLD: AtomicU32 = AtomicU32::new(0);
    if (rate != was || step != 0) && TOLD.fetch_add(1, Relaxed) < 16 {
        let limit = limit_now();
        if step != 0 {
            log(format_args!(
                "main: frame limit {limit} fps held by the frame step at {step} fps ({} vsync{} a frame{}; frame rate cap {target})",
                60 / step,
                if step == 60 { "" } else { "s" },
                if limit != step {
                    ", the whole-vsync rate below the limit"
                } else {
                    ""
                }
            ));
        } else {
            log(format_args!(
                "main: frame step cap {} ({})",
                General(rate.into()),
                if rate != 0.0 { "fps" } else { "the game's own" }
            ));
        }
    }
}

/// The rate the limit holds (0: none; a frame-step game's whole-vsync rate): probe.c aims the dynamic resolution at it, frame generation fits its frames
/// to it.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_fps_limit_get() -> c_int {
    match dm_fps_limit_step() {
        0 => limit_now(),
        step => step,
    }
}

/// The effective cap for the pacing of the GPU clock's floor (`vka_dev.c` vka_floor_period_ns); 0: the game's own.
#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_cap_get() -> c_int {
    let limit = nxhost_fps_limit_get();
    if elapsed_step() {
        return if limit > 0 { limit } else { dm_fps_target() };
    }
    let (cap, target) = (limit.max(0), dm_fps_target());
    let stepped = || !step_page().is_null() && matches!(target, 30 | 60);
    let held = target > 0 && (stepped() || dm_fps_lock_engine() != 0 || dm_fps_lock_floor() != 0);
    if held && (cap == 0 || target < cap) {
        target
    } else {
        cap
    }
}

/// Before each present, on its thread.
pub fn wait() {
    struct Schedule {
        next: u64,
        generation: u32,
    }
    static SCHEDULE: Own<Schedule> = Own::new(Schedule {
        next: 0,
        generation: 0,
    });
    let mut limit = pn_sched_rate_held(limit_now());
    // a cinematic of a fixed rate keeps it
    // SAFETY: there is a page.
    let cutscene = || unsafe { step_word(0x24) }.load(Relaxed) != 0;
    let fixed = elapsed_step() && (cutscene() || dm_movie_playing() != 0);
    if fixed {
        limit = 30;
    }
    // SAFETY: the presenting thread's, and held only here.
    let schedule = unsafe { SCHEDULE.get() };
    // a limit set while the game runs starts a new schedule at once
    let generation = LIMIT_GEN.load(SeqCst);
    if generation != schedule.generation {
        (schedule.generation, schedule.next) = (generation, 0);
    }
    if limit == 0 || dm_fps_limit_step() != 0 {
        schedule.next = 0; // none, or the frame step holds it
        return;
    }
    let now = plat_abs_time();
    let mut period = 1_000_000_000 / limit as u64;
    if !fixed {
        period = vka_panel_tick(period);
    }
    let mut wake = pn_sched_limit_next(&mut schedule.next, now, period);
    if !fixed && pn_sched_latency_on() {
        wake = pn_sched_latency_limit(now, &mut schedule.next, period, wake);
    }
    if wake != 0 {
        plat_wait_until(wake);
    }
}

// ---------- A framework's step count ----------

/// Hold 60 fps (`DM_FPS_HOLD60=1` at the start, the launcher's game settings; its in-game panel live): with no cap below 60, where the game's own mode is
/// 0 (2 steps on a frame its work overran: a drop to 30 fps at the first long frame, Mario Kart World's free roam), the host writes mode 1, one step every
/// frame. A long frame then plays slower instead of halving the frame rate. The game's own other modes stay.
static HOLD_60: AtomicI32 = AtomicI32::new(-1);

#[unsafe(no_mangle)]
pub extern "C" fn nxhost_fps_hold60_set(on: c_int) {
    HOLD_60.store((on != 0).into(), SeqCst);
    log(format_args!(
        "main: hold 60 fps {} (the launcher's in-game panel)",
        if on != 0 { "on" } else { "off" }
    ));
}

/// The host's frame step (rt-nvn `host/rate.rs`, a game with FRAME_STEP stubs: Ocarina of Time) takes it as `DM_FPS_HOLD=off`: frames are not held longer
/// than the cap's vsyncs, each shown as soon as it is ready, and a late frame's time is paid back one extra step a frame (game time = real time down to
/// 30 fps) instead of the hold going to 2.
#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_hold60() -> c_int {
    let hold = HOLD_60.load(SeqCst);
    if hold >= 0 {
        return hold;
    }
    let hold = env_store::fps_hold_60();
    let first = HOLD_60.compare_exchange(-1, hold.into(), SeqCst, SeqCst);
    if first.is_ok() && hold {
        log(format_args!(
            "main: hold 60 fps on (DM_FPS_HOLD60=1): one framework step a frame where the game's own mode would drop to 30 fps"
        ));
    }
    HOLD_60.load(SeqCst)
}

/// The cap, and the limit's whole-vsync rate if lower, as a framework's steps a frame. n steps of 1/60 s each frame at 60 / n fps is game time = real time;
/// the framework's present interval follows the count, so that presentation needs nothing more. 1 step (60, or no cap): the game's own mode. 2: the mode
/// that picks 2, the game's own 30 fps form. 3: a mode of none and the count 3 (the game's mode adjustments for 30 fps, made where the mode is 2, then take
/// their 60 fps values). The mode the game had is given back when the cap goes up again; one it sets meanwhile (a scene's setup) is the one given back, and
/// the host's goes in again over it while the cap holds. One frame may run the game's own pick at a change: its frame function reads the mode before the
/// count.
pub fn steps(row: &Row, main: u64, written: &mut Written, target: c_int, from: Text) {
    debug_assert!(row.kind == PnFpsKind::StepsI32);
    let Some(object) = row.object(main) else {
        return; // not made yet
    };
    let (mode, count) = (object + u64::from(row.scale), object + row.field);
    let (Some(mode_now), Some(count_now)) = (read_i32(mode), read_i32(count)) else {
        return;
    };
    let cap = pn_hz_fps_steps_cap(target, limit_now());
    let n = if cap != 0 { 60 / cap } else { 1 };
    let hold = n <= 1 && dm_fps_hold60() != 0;
    let plan = pn_hz_fps_steps(&mut written.steps, mode_now, cap, hold);
    // SAFETY: the framework's fields, just read.
    unsafe {
        if plan.count != 0 && count_now != plan.count {
            write_32(count, plan.count as u32);
        }
        if !plan.restore && plan.mode < 0 {
            return;
        }
        write_32(mode, plan.mode as u32);
    }
    if written.steps_logged >= 16 {
        return;
    }
    written.steps_logged += 1;
    let what = &row.what;
    if plan.restore {
        log(format_args!(
            "main: {what} back to the game's own mode {} ({from})",
            plan.mode
        ));
    } else {
        log(format_args!(
            "main: {what} {n} a frame at {} fps: its mode {mode_now} → {} ({from}{}{})",
            if cap != 0 { cap } else { 60 },
            plan.mode,
            if plan.mode == 1 { ", hold 60 fps" } else { "" },
            if cap != pn_hz_fps_limit_step(target) {
                "; held by the frame limit"
            } else {
                ""
            }
        ));
    }
}
