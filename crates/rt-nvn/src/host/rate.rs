// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The frame rate presentation follows (`rt-scheduler` `frame_rate`): its switches and what it asks the host, and the acquiring
//! thread's waits and deadline.

use super::now_ns;
use crate::profile::profile;
use rt_config::log::log;
use rt_config::nvn::{deadline_declared, frames_held, present_every_tick, present_hz};
use rt_config::pn_rt_config_thermal_cap_env;
use rt_scheduler::frame_rate::*;
use std::ffi::c_int;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering::Relaxed};
use std::sync::{Once, OnceLock};

/// `plat.h` `plat_timebase_t`.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Timebase {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    // loader.c: the frame step's state page, null for a game without one
    static dm_fps_state: *mut u8;
    // rt-horizon host_os/fps_lock.rs
    safe fn dm_fps_lock_engine() -> c_int;
    safe fn dm_fps_lock_floor() -> c_int;
    safe fn dm_fps_limit_step() -> c_int;
    safe fn dm_fps_target() -> c_int;
    safe fn dm_fps_target_gen() -> c_int;
    safe fn dm_fps_hold60() -> c_int;
    // rt-horizon host_os/movie.rs, hle_thread.c
    safe fn dm_movie_playing() -> c_int;
    safe fn dm_thread_native_wait(entering: c_int);
    // rt-vk-backend diag/host/perf: the thread joins the replay's ADPF performance hint session at display priority
    pub(super) safe fn dm_thermal_now() -> c_int;
    safe fn dm_perf_time_constraint(period: u64);
    // vka_exec.c, vka_present.c
    pub(super) safe fn gpb_gpu_ms(frame: u64) -> f64;
    safe fn gpb_display_hz() -> c_int;
    // plat_android.c
    fn plat_timebase(timebase: *mut Timebase);
    safe fn plat_abs_time() -> u64;
    safe fn plat_wait_until(at: u64);
}

/// `DM_THERMAL_CAP`, or a profile's `thermal_cap`.
extern "C" fn heat_caps() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| pn_rt_config_thermal_cap_env())
}

/// Whether late frames may raise the hold above the cap's vsyncs (`fps_hold`, `DM_FPS_HOLD`). Off for a game whose updates do not
/// wait for the presents and step by the cap whatever the hold (Age of Calamity): holding frames there only paces the screen, and
/// an iPhone lowers the GPU clock to the longer hold, so frames got slower and the hold never came back (battle GPU 10 to 41 ms at
/// the same draws, 20 fps at thermal state 0). Off, each frame is shown as soon as it is ready; so it is with the launcher's Hold 60
/// fps, which can change while the game runs.
extern "C" fn frames_may_be_held() -> bool {
    static AT_60: AtomicI32 = AtomicI32::new(-1);
    let at_60 = dm_fps_hold60();
    let before = AT_60.swap(at_60, Relaxed);
    if at_60 != before && (before >= 0 || at_60 != 0) {
        let (on, then) = if at_60 != 0 {
            (
                "on",
                "are shown as soon as they are ready, late time paid back one extra step a frame",
            )
        } else {
            ("off", "may be held longer than the cap's vsyncs again")
        };
        log(format_args!(
            "[nvn] frame step: hold 60 fps {on}: frames {then}"
        ));
    }
    if at_60 != 0 {
        return false;
    }
    static HELD: OnceLock<bool> = OnceLock::new();
    *HELD.get_or_init(|| {
        let set = frames_held();
        let held = set.unwrap_or(profile().hold_frames);
        if !held {
            log(format_args!(
                "[nvn] frame step: frames are not held longer than the cap's vsyncs ({})",
                if set.is_some() {
                    "DM_FPS_HOLD"
                } else {
                    "game profile fps_hold"
                }
            ));
        }
        held
    })
}

static HOST: PnRateHost = PnRateHost {
    now: now_ns,
    thermal_cap: heat_caps,
    thermal: dm_thermal_now,
    movie: dm_movie_playing,
    limit_step: dm_fps_limit_step,
    target: dm_fps_target,
    target_gen: dm_fps_target_gen,
    engine: dm_fps_lock_engine,
    engine_floor: dm_fps_lock_floor,
    holds: frames_may_be_held,
    gpu_ms: gpb_gpu_ms,
};

fn page() -> *mut u8 {
    // SAFETY: set before the game runs.
    unsafe { dm_fps_state }
}

/// Whether heat holds rates above 30 at 30: a frame limit (`rt-horizon host_os/fps_lock/limit.rs`), and what the panel says of it (`rt-horizon host_os/launcher.rs`).
#[unsafe(no_mangle)]
extern "C" fn dm_thermal_capped() -> c_int {
    // SAFETY: the host.
    unsafe { pn_sched_rate_hot(&HOST) }.into()
}

/// The game's own frame rate: 60, 30 on present interval 2, or the host's cap.
#[unsafe(no_mangle)]
extern "C" fn nvn_game_fps() -> c_int {
    // SAFETY: the host and the state page.
    unsafe { pn_sched_rate_fps(&HOST, page()) }
}

/// `DM_PRESENT_HZ` and `DM_PRESENT_INTERVAL`, at a window's first use; `interval` is the one the game set.
///
/// Presents are held to 60 Hz: the adaptive way stepped down at frame 60 in 24 of 24 logs of real devices and never came back up.
/// Without a limit is for profiling only: some games' logic counts frames (with the same save it made 4,181 SaveIndicatorPanel
/// entries, and 0 at 60 fps, which is right).
///
/// Whether frames follow the interval the game sets depends on whether its logic counts frames, so it is the profile's key. With
/// one frame a tick instead, the message streams of the two ways matched message by message with the same save and input before the
/// character select (r9 game, display 60 three times, display 120 twice; the save indicator left out as a timing race).
pub(super) fn configure(interval: c_int) {
    static CONFIGURED: Once = Once::new();
    CONFIGURED.call_once(|| {
        let window = gpb_display_hz() > 0;
        let hz = present_hz().unwrap_or(60);
        if hz == 0 {
            log(format_args!(
                "[nvn] [WARNING] DM_PRESENT_HZ=0: frame rate uncapped, frame pacing unlike the device, UI logic may drift (for profiling only, not for verdicts / cross-checks)"
            ));
        }
        let set = present_every_tick();
        let every_tick = set.unwrap_or(profile().every_tick);
        pn_sched_rate_config(hz, every_tick);
        log(format_args!(
            "[nvn] present tick {hz} Hz, interval mode {} ({}; present interval set by the game {interval}; {})",
            if every_tick {
                "display (one frame per tick, a cut)"
            } else {
                "game (original semantics)"
            },
            if set.is_some() {
                "DM_PRESENT_INTERVAL"
            } else {
                "game profile present_interval"
            },
            if window {
                "window, fixed 60 Hz"
            } else {
                "no window, fixed 60 Hz"
            }
        ));
    });
}

/// The vsyncs a frame is held, by the interval the game set.
pub(super) fn vsyncs(interval: c_int) -> c_int {
    // SAFETY: the host and the state page.
    unsafe { pn_sched_rate_interval(&HOST, page(), interval) }
}

/// The time from a present to the next, in ns; 0: no limit.
pub(super) fn period(interval: c_int) -> u64 {
    configure(interval);
    // SAFETY: as above.
    unsafe { pn_sched_rate_period(&HOST, page(), interval) }
}

/// A present, for the frame step. Whether Auto chose another rate.
pub(super) fn presented(present: &PnRatePresent) -> bool {
    // SAFETY: as above.
    unsafe { pn_sched_rate_present(&HOST, page(), present) }
}

/// The acquiring thread's deadline: said again when it changes, also while the thread is constantly late.
pub(super) fn declare_deadline(interval: c_int, period: u64) {
    static DECLARED: AtomicU64 = AtomicU64::new(0);
    // SAFETY: as above.
    let deadline = unsafe { pn_sched_rate_deadline(&HOST, page(), interval, period) };
    if deadline == 0 || DECLARED.swap(deadline, Relaxed) == deadline {
        return;
    }
    // `DM_RT=0` leaves the thread its standard policy, to compare the power: the declaration is how the performance controller
    // learns the deadline, and it may hold the clock up for it.
    static ALLOWED: OnceLock<bool> = OnceLock::new();
    let allowed = *ALLOWED.get_or_init(|| {
        let allowed = deadline_declared();
        if !allowed {
            log(format_args!(
                "[nvn] DM_RT=0: the present thread gets no time-constraint policy (QoS only)"
            ));
        }
        allowed
    });
    if !allowed {
        return;
    }
    dm_perf_time_constraint(deadline);
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        log(format_args!(
            "[nvn] present thread: ADPF performance hint session and display priority in place of the time-constraint policy (period {:.3} ms)",
            deadline as f64 / 1e6
        ));
    }
}

pub(super) fn timebase() -> Timebase {
    static TIMEBASE: OnceLock<Timebase> = OnceLock::new();
    *TIMEBASE.get_or_init(|| {
        let mut timebase = Timebase { numer: 1, denom: 1 };
        // SAFETY: room for it.
        unsafe { plat_timebase(&mut timebase) };
        timebase
    })
}

impl Timebase {
    pub(super) fn ns_per_tick(self) -> f64 {
        f64::from(self.numer) / f64::from(self.denom)
    }
}

/// A wait of the host's in a call of the game: its thread cannot come back to game code from it while a stop of all threads holds
/// (`dm_guest_stop_all`), so the stop need not wait it out. Without it a 30 fps game's pacing sleep of 33 ms outlasted the stop's
/// limit of 25 ms every time the companion wrote with the game stopped.
pub(super) fn native_wait<R>(wait: impl FnOnce() -> R) -> R {
    dm_thread_native_wait(1);
    let done = wait();
    dm_thread_native_wait(0);
    done
}

/// Until `at` on the clock of [`now_ns`].
pub(super) fn sleep_until(at: u64) {
    let Some(left) = at.checked_sub(now_ns()).filter(|&left| left > 0) else {
        return;
    };
    let timebase = timebase();
    native_wait(|| {
        let ticks = left * u64::from(timebase.denom) / u64::from(timebase.numer);
        plat_wait_until(plat_abs_time() + ticks);
    });
}
