// SPDX-License-Identifier: GPL-3.0-only
//! The dynamic interval controller of sead, Nintendo's framework (a floor row's object; Donkey Kong Bananza main+0x204a18): it picks the present
//! interval by how long frames take, and the game steps its world by the interval it picked.
//!
//! A cap is a floor of its interval, which does not fix the rate: the game still raises its interval when frames run long, so that presentation keeps
//! following it. 60 writes 1, the controller's own floor.

use super::limit::limit_now;
use super::{Own, PRESENTS, Text, dm_fps_target, limiters, log, profile, read, write_32};
use crate::fps_lock::pn_hz_sead_rate;
use libc::timespec;
use rt_config::env_store;
use rt_config::log::Hex;
use std::ffi::c_int;
use std::sync::OnceLock;
use std::sync::atomic::{
    AtomicI32, AtomicU32,
    Ordering::{Relaxed, SeqCst},
};

/// `dm.h`: the observation gate the rewriter puts on the controller's sdiv of 60 by its interval, in the main of a game whose profile opts in
/// (`fps_decouple sead`; `packer/nso_code.py` sead_find: found by its code, no build ID; a profile's OBS row names it for a build).
const OBS_SEAD_RATE: c_int = 27;

unsafe extern "C" {
    // gates.rs
    fn gate_obs_set(gate: c_int, called: unsafe extern "C" fn(regs: *mut u64, param: c_int));
    fn gate_obs_present(gate: c_int) -> c_int;
}

/// Once, before the modules are loaded.
pub fn attach() {
    // SAFETY: the gate's own callback.
    unsafe { gate_obs_set(OBS_SEAD_RATE, gate) };
}
pub fn gated() -> bool {
    // SAFETY: any number.
    unsafe { gate_obs_present(OBS_SEAD_RATE) != 0 }
}

fn monotonic() -> timespec {
    let mut now = timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: room for it.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    now
}
fn seconds(now: &timespec, before: &timespec) -> f64 {
    (now.tv_sec - before.tv_sec) as f64 + (now.tv_nsec - before.tv_nsec) as f64 / 1e9
}

// ---------- Decoupling the game's speed from its present interval ----------

/// On or off: the launcher's "Full game speed at low frame rates" (game settings, and the in-game panel live), else `DM_FPS_DECOUPLE` at the first frame
/// (default on). Read at every frame, so that a change applies at the next one.
static DECOUPLED: AtomicI32 = AtomicI32::new(-1);

#[unsafe(no_mangle)]
pub extern "C" fn nxhost_fps_decouple_set(on: c_int) {
    DECOUPLED.store((on != 0).into(), SeqCst);
    log(format_args!(
        "main: frame rate decoupling {} (the launcher's in-game panel)",
        if on != 0 { "on" } else { "off" }
    ));
}

fn decoupled() -> bool {
    let on = DECOUPLED.load(SeqCst);
    if on >= 0 {
        return on != 0;
    }
    let on = env_store::fps_decoupled();
    let first = DECOUPLED.compare_exchange(-1, on.into(), SeqCst, SeqCst);
    if first.is_ok() && !on {
        log(format_args!(
            "main: frame rate decoupling off (DM_FPS_DECOUPLE=0)"
        ));
    }
    DECOUPLED.load(SeqCst) != 0
}

/// Whether the game's speed follows its measured frame rate: frame generation's pacer then takes any base rate above its floor (a slower base does not slow
/// the game), where a game held by the limiter alone steps as it would at that rate.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_fps_decoupled() -> c_int {
    limiters();
    (gated() && decoupled()).into()
}

const NEVER: timespec = timespec {
    tv_sec: 0,
    tv_nsec: 0,
};

struct Measured {
    controller: u64,
    /// The rounding error of the steps so far.
    debt: f64,
    presents: u32,
    last: timespec,
    told: bool,
    // for the line every 10 seconds
    game: f64,
    wall: f64,
    frames: u32,
    last_line: timespec,
}
static MEASURED: Own<Measured> = Own::new(Measured {
    controller: 0,
    debt: 0.0,
    presents: 0,
    last: NEVER,
    told: false,
    game: 0.0,
    wall: 0.0,
    frames: 0,
    last_line: NEVER,
});

/// The controller hands the framework a frame rate of 60 / interval (framework+0xe0, through main+0x204c60 in Donkey Kong Bananza v458752), and the game
/// steps its world by that rate: a frame presented late at interval 1 (54 fps on screen) still advanced the world 1/60 s, so that the game ran slow. The
/// framework's own controller for a display that reports VRR (main+0x204640) hands it the measured rate in the same field; this does the same in the
/// interval controller. The gate's number has the dividend N, the divisor M (the interval) and the controller's register C in its upper bits; writing N =
/// rate * M makes the sdiv yield the rate, which the controller stores and hands on as its own. Measured on the Odin 2 Portal (2026-11-05): at interval 1 in
/// a 20 fps area a half-second walk went as far as at the game's own interval 3, where without this it went a third of that.
///
/// The rate is a whole number of frames a second (the field is an int32), the game's time step 1 / rate. It is the time between this frame's start and the
/// last one's (the presents between two calls, so that a frame the controller skips does not count twice), with the rounding error carried to the next
/// frame: at 20.4 fps the rates alternate 20 and 21, so that the steps add up to the time that passed. Between 10 and 60: below 10 fps the game slows down,
/// as on the Switch, and the debt is dropped after a long frame (a load), so that the game does not run ahead to catch up.
fn hand_over(
    s: &mut Measured,
    regs: &mut [u64; 30],
    (n, m, c): (usize, usize, usize),
    now: timespec,
) {
    let interval = regs[m] as i32;
    s.controller = regs[c];
    let presents = PRESENTS.load(SeqCst);
    let frames = presents.wrapping_sub(s.presents);
    s.presents = presents;
    let last = std::mem::replace(&mut s.last, now);
    if last.tv_sec == 0 && last.tv_nsec == 0 {
        s.last_line = now;
        return; // the first frame: its own 60 / interval
    }
    if !(1..=8).contains(&interval) {
        return; // not an interval: the game's own division
    }
    let mut dt = seconds(&now, &last);
    if frames > 1 {
        dt /= f64::from(frames);
    }
    let rate = pn_hz_sead_rate(dt, &mut s.debt);
    regs[n] = u64::from((rate * interval) as u32);
    s.frames += 1;
    s.game += 1.0 / f64::from(rate);
    s.wall += dt * f64::from(frames.max(1));
    if !s.told {
        s.told = true;
        log(format_args!(
            "main: frame rate decoupled from the present interval: sead's controller ({}) hands the game the measured rate (now {rate} fps, interval {interval}) instead of 60 / interval (DM_FPS_DECOUPLE)",
            Hex(s.controller)
        ));
    }
    if seconds(&now, &s.last_line) >= 10.0 {
        // the check of full speed: game time = wall time, whatever the frame rate
        let of_wall = |x: f64| if s.wall > 0.0 { x / s.wall } else { 0.0 };
        log(format_args!(
            "main: sead rate: {:.2} s of game time in {:.2} s ({:.1}%), {} frames, {:.1} fps, rate now {rate}",
            s.game,
            s.wall,
            of_wall(100.0 * s.game),
            s.frames,
            of_wall(s.frames.into())
        ));
        (s.game, s.wall, s.frames, s.last_line) = (0.0, 0.0, 0, now);
    }
}

/// On the game's main thread, once a frame, before the controller's sdiv; `regs` x0 to x29 as the gate saved them.
unsafe extern "C" fn gate(regs: *mut u64, param: c_int) {
    let now = monotonic();
    // SAFETY: the gate's room, this call's alone.
    let regs = unsafe { &mut *regs.cast::<[u64; 30]>() };
    // SAFETY: the game's main thread's, and held only here.
    let s = unsafe { MEASURED.get() };
    let register = |shift: c_int| (param >> shift & 31) as usize;
    let at = (register(0), register(5), register(10));
    let on = decoupled();
    if on {
        if at.0 <= 28 && at.1 <= 28 && at.2 <= 28 {
            hand_over(s, regs, at, now);
        }
        if s.controller != 0 {
            pin(s.controller, pin_wanted(true));
        }
    } else {
        // the game's own 60 / interval; on again, it starts from a fresh measurement
        (s.last, s.debt) = (NEVER, 0.0);
        if at.2 <= 28 && regs[at.2] != 0 {
            pin(regs[at.2], pin_wanted(false));
        }
    }
}

// ---------- The controller's longest interval, held at 1 ----------

/// Whether it is held. Wherever presentation follows the host's tick (`DM_PRESENT_INTERVAL=display`, the Android default of the profiles that set it) with no
/// cap, a frame lasts 1/60 s on screen whatever interval the game picked, so that the game must not step 1/30 s for it: that was the phases of double speed of
/// #207 (Donkey Kong Bananza; the controller flips 1 <-> 2 after a few late frames). This holds whether or not decoupling is on: that only changes the step's
/// dividend, the pin keeps it from being the interval's. Left free: a cap, where its interval is the right step, and, with decoupling off, a limit
/// below 60 (the limiter then holds the presents to 30 or 40 and the game's own 60 / interval at its longer interval is the right step; interval 1 would run
/// it slow). With decoupling on, the measured rate is the step whatever the limit.
pub fn pin_wanted(decoupled: bool) -> bool {
    static EVERY_TICK: OnceLock<bool> = OnceLock::new();
    let every_tick = *EVERY_TICK
        .get_or_init(|| rt_config::nvn::present_every_tick().unwrap_or(profile().present_display));
    if !every_tick || dm_fps_target() != 0 {
        return false;
    }
    let limit = limit_now();
    decoupled || limit == 0 || limit >= 60
}

/// Without a cap the controller kept the game's tuning: two late frames moved it to a longer interval, six frames later it tried the shortest again. Each
/// switch back to interval 1 let the game start its next frame without waiting: two frames of GPU work queued, the one after waited up to about 100 ms, and
/// the decoupling took one 60 fps measurement: a hitch about once a second (Donkey Kong Bananza at 1080p, 2026-11-05). Here the interval does not pace the
/// game (the GPU or the limiter does: 19 to 20 fps at interval 1 and 3 alike), so that its longest interval (+0x04) is held at 1 and the controller never
/// switches; the game's own longest comes back with a cap that needs it. Where the interval paces the presents, interval 1 would trade a steady 30 for an
/// uneven rate.
pub fn pin(controller: u64, on: bool) {
    /// The game's own longest, 0 for none kept.
    static OWN: AtomicI32 = AtomicI32::new(0);
    static TOLD: AtomicU32 = AtomicU32::new(0);
    let Some(range) = read::<8>(controller).map(u64::from_ne_bytes) else {
        return;
    };
    let (shortest, longest) = (range as i32, (range >> 32) as i32);
    if shortest < 1 || !(1..=8).contains(&longest) {
        return;
    }
    let own = OWN.load(Relaxed);
    // SAFETY: the controller's field, just read.
    unsafe {
        if on && longest != 1 {
            OWN.store(longest, Relaxed);
            write_32(controller + 4, 1);
            if TOLD.fetch_add(1, Relaxed) < 4 {
                log(format_args!(
                    "main: frame-rate controller held at interval 1 (its longest was {longest}): the GPU or the frame limiter paces the game "
                ));
            }
        } else if !on && own != 0 && longest == 1 {
            write_32(controller + 4, own as u32);
            log(format_args!(
                "main: frame-rate controller's longest interval back to {own}"
            ));
            OWN.store(0, Relaxed);
        }
    }
}

// ---------- The controller at a cap of 60 ----------

struct Tuning {
    /// The presents' real interval, smoothed over about 30 of them.
    frame: f32,
    last: timespec,
    /// The game's own count of late frames.
    own_patience: i32,
    told: u32,
    /// Above the floor since then.
    slow: Option<timespec>,
    retries: u32,
}
static TUNING: Own<Tuning> = Own::new(Tuning {
    frame: 0.0,
    last: NEVER,
    own_patience: 0,
    told: 0,
    slow: None,
    retries: 0,
});

/// For a device whose GPU clocks up only under steady load (the Odin 2 Portal's Adreno 740 at 401 of 680 MHz). The controller steps to a longer interval after
/// +0x0c late frames in a row (the game's 2) and back only when its cooldown +0x4c, refilled from +0x10, has counted down on frames that fit the shorter
/// interval. At a low clock no frame fits 60, so that once at 30 it stays there and the GPU, now idle half the time, never clocks up: the trap. Two writes
/// break it:
/// - patience: +0x0c late frames before stepping down, as many as 3 seconds (what the GPU governor needs to raise the clock) take at the presents' real rate,
///   kept between the game's own count and 180. Counted in time, not frames: the game steps its logic by the interval, so that late frames at interval 1 run it
///   slow, and 180 frames of a 20 fps scene were 9 s of slow motion;
/// - retry: after 10 seconds above the floor, the cooldown to 0 and the next shorter interval (+0x44) to one step shorter than now, so that the controller
///   tries the next faster rate on its next frame and the GPU gets the load that clocks it up. One step at a time: the same trap holds a light scene at 20 (a
///   2,000-draw area of Donkey Kong Bananza at 475 to 550 MHz), and a jump from 20 straight to 60 failed in heavy ones (8,000 draws).
pub fn tune(controller: u64, cap: c_int, from: Text) {
    const RETRY: i32 = 10;
    const PATIENCE: f32 = 3.0;
    // SAFETY: the presenting thread's, and held only here.
    let t = unsafe { TUNING.get() };
    let now = monotonic();
    if t.last.tv_sec != 0 {
        let dt = seconds(&now, &t.last) as f32;
        if dt > 0.0 && dt < 0.5 {
            t.frame = if t.frame != 0.0 {
                t.frame + (dt - t.frame) / 30.0
            } else {
                dt
            };
        }
    }
    t.last = now;
    // +0x00 to +0x4c
    let Some(held) = read::<0x50>(controller) else {
        return;
    };
    let word = |at: usize| i32::from_ne_bytes(std::array::from_fn(|i| held[at + i]));
    let (floor, late, interval, lower) = (word(0), word(0xc), word(0x40), word(0x44));
    if floor < 1 || !(1..=4).contains(&interval) {
        return; // not set up yet
    }
    // SAFETY: the controller's fields, just read.
    unsafe {
        if cap != 60 {
            // the game's own patience back, for caps that hold a longer interval anyway
            if t.own_patience != 0 && late != t.own_patience {
                write_32(controller + 0xc, t.own_patience as u32);
            }
            t.slow = None;
            return;
        }
        if t.frame > 0.0 && (1..=1000).contains(&late) {
            if t.own_patience == 0 {
                t.own_patience = late;
            }
            let want = (PATIENCE / t.frame + 0.5) as i32;
            let want = want.min(180).max(t.own_patience);
            // a few frames either way is not worth a write
            if want != late && ((want - late).abs() > 4 || want == t.own_patience) {
                write_32(controller + 0xc, want as u32);
                if t.told < 6 {
                    t.told += 1;
                    log(format_args!(
                        "main: frame-rate controller patience {late} → {want} late frames ({PATIENCE:.1} s at {:.1} fps; {from})",
                        1.0 / t.frame
                    ));
                }
            }
        }
        if interval <= floor {
            t.slow = None;
            return;
        }
        let since = *t.slow.get_or_insert(now);
        if seconds(&now, &since) < f64::from(RETRY) {
            return;
        }
        let step = (interval - 1).max(floor);
        write_32(controller + 0x44, step as u32);
        write_32(controller + 0x4c, 0);
        if t.retries < 20 {
            t.retries += 1;
            log(format_args!(
                "main: frame-rate controller at interval {interval} for {RETRY} s: trying interval {step} (was next {lower})"
            ));
        }
        t.slow = Some(now);
    }
}
