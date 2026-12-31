// SPDX-License-Identifier: GPL-3.0-only
//! The monotonic clock, the clock the guest reads, and the suspended application.
//!
//! Every system counter the guest can read (the `mrs cntpct` gate, svc `GetSystemTick`) goes through [`guest_ns`]. It is
//! [`now_ns`] less the time it was frozen: it stands still while frozen and goes on without a jump.
//!
//! `DM_DETCLOCK=<step ns>` (replay and test runs): from the first present on it advances a fixed step per present instead,
//! so frame N of a run is byte for byte that of another run of the same replay (the client's dt per frame and the server's
//! tick catch-up both follow the present count). Before the first frame it stays the wall clock, for the waits of the boot
//! that poll by time, and it goes on from there.

use super::{
    crash_watch_frame, dm_guest_clock_advanced, dm_is_guest_thread, dm_sdk_ounce, lock,
    plat_abs_time, plat_timebase, pn_in_host_work,
};
use rt_config::env_store::det_clock_step;
use rt_config::log::log;
use std::cell::Cell;
use std::ffi::c_int;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Condvar, Mutex, PoisonError};

/// `plat_timebase_t` of `plat.h`: the platform clock's unit in nanoseconds.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Timebase {
    numer: u32,
    denom: u32,
}

#[unsafe(no_mangle)]
pub extern "C" fn now_ns() -> u64 {
    /// Both halves in one word, 0 until it was asked for.
    static UNIT: AtomicU64 = AtomicU64::new(0);
    let mut unit = UNIT.load(Relaxed);
    if unit == 0 {
        let mut t = Timebase { numer: 0, denom: 0 };
        // SAFETY: a plat_timebase_t to fill.
        unsafe { plat_timebase(&mut t) };
        unit = u64::from(t.denom) << 32 | u64::from(t.numer);
        UNIT.store(unit, Relaxed);
    }
    plat_abs_time().wrapping_mul(unit & 0xffff_ffff) / (unit >> 32)
}

static FROZEN: AtomicBool = AtomicBool::new(false);
static FROZEN_AT: AtomicU64 = AtomicU64::new(0);
/// How long it was frozen so far.
static LAG: AtomicU64 = AtomicU64::new(0);
static BY_PRESENTS: AtomicBool = AtomicBool::new(false);
static PRESENTS_NS: AtomicU64 = AtomicU64::new(0);
static FRAMES: AtomicU64 = AtomicU64::new(0);

fn running_ns() -> u64 {
    now_ns().wrapping_sub(LAG.load(SeqCst))
}

fn wall_ns() -> u64 {
    if FROZEN.load(SeqCst) {
        FROZEN_AT.load(SeqCst)
    } else {
        running_ns()
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn guest_ns() -> u64 {
    if BY_PRESENTS.load(SeqCst) {
        PRESENTS_NS.load(SeqCst)
    } else {
        wall_ns()
    }
}

/// The system counter on that clock: 19.2 MHz on the Switch, 31.25 MHz (32 ns a tick) on the Switch 2, whose SDK reads
/// `cntpct_el0` and converts with that rate (`nn::os::GetSystemTickFrequency` answers 0x1dcd650, sdk 20.5.19 Ounce). Read at
/// 19.2 MHz, every span a Switch 2 game measured came out 1.63 times too short and the GPU timestamps of the same clock 1.63
/// times too late: Donkey Kong Bananza's frame-rate controller took its frame for seconds long and held 20 fps.
#[unsafe(no_mangle)]
pub extern "C" fn guest_ticks() -> u64 {
    if dm_sdk_ounce() != 0 {
        guest_ns() / 32
    } else {
        guest_ns().wrapping_mul(12) / 625
    }
}

// Only reads given to the guest count toward DM_YIELD_CLOCK. Host timestamps
// must not turn an ordinary yield into a clock-poll backoff.
thread_local! {
    static READS: Cell<u64> = const { Cell::new(0) };
    static TICKS: [Cell<u64>; 4] = const { [const { Cell::new(0) }; 4] };
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_guest_clock_mode() -> u32 {
    rt_config::env_store::yield_clock_mode()
}

#[unsafe(no_mangle)]
pub extern "C" fn guest_ticks_given() -> u64 {
    let value = guest_ticks();
    if pn_guest_clock_mode() == 0 {
        return value;
    }
    let i = READS.get();
    TICKS.with(|ticks| ticks[i as usize & 3].set(value));
    READS.set(i.wrapping_add(1));
    value
}

/// # Safety
/// The two outputs hold a count and four tick values, respectively.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_guest_clock_reads(reads: *mut u64, ticks: *mut u64) {
    // SAFETY: the caller supplies both output areas.
    unsafe {
        reads.write(READS.get());
        ticks
            .cast::<[u64; 4]>()
            .write(TICKS.with(|t| std::array::from_fn(|i| t[i].get())));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn dm_detclock_enabled() -> c_int {
    (det_clock_step() != 0 && BY_PRESENTS.load(SeqCst)).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn dm_guest_frame() -> u64 {
    FRAMES.load(SeqCst)
}

/// Every present.
#[unsafe(no_mangle)]
pub extern "C" fn dm_guest_frame_tick() {
    crash_watch_frame();
    FRAMES.fetch_add(1, SeqCst);
    let step = det_clock_step();
    if step == 0 {
        return;
    }
    if !BY_PRESENTS.load(SeqCst) {
        PRESENTS_NS.store(wall_ns(), SeqCst);
        BY_PRESENTS.store(true, SeqCst);
        log(format_args!(
            "DM_DETCLOCK: from the first present on, the guest clock advances by presents, step {step} ns"
        ));
    } else if !FROZEN.load(SeqCst) {
        PRESENTS_NS.fetch_add(step, SeqCst);
        dm_guest_clock_advanced();
    }
}

/// One bit for each reason to freeze (0 the test driver's `DM_TICK_HOLD` and the loading screen, 1 the app in the background, 2
/// the system keyboard). The clock runs when all are lifted: back from the background with the keyboard up it stays frozen.
static REASONS: Mutex<u32> = Mutex::new(0);
static FOREGROUND: Condvar = Condvar::new();
static IN_BACKGROUND: AtomicBool = AtomicBool::new(false);
const BACKGROUND: u32 = 1 << 1;

/// A guest read of the system counter waits while the app is in the background.
///
/// Horizon suspends the whole process out of focus. Here the clock is frozen and the guest threads go on until they block, so
/// a guest that read the clock twice saw no time pass: Super Mario Galaxy 2's frame pacing (main+0x5926a8) took 0 for its
/// period, and the next frame's loop that steps by it (main+0x9abd0) never ended. Host work (inside a submit or present, which
/// the graphics suspend waits for) reads the frozen clock, as with the other reasons.
#[unsafe(no_mangle)]
pub extern "C" fn guest_clock_read_wait() {
    if !IN_BACKGROUND.load(SeqCst) || pn_in_host_work() != 0 {
        return;
    }
    let mut reasons = lock(&REASONS);
    while *reasons & BACKGROUND != 0 {
        reasons = FOREGROUND
            .wait(reasons)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn guest_clock_freeze_for(reason: c_int, on: c_int) {
    let bit = 1u32.wrapping_shl(reason as u32);
    let mut reasons = lock(&REASONS);
    if on != 0 {
        *reasons |= bit;
    } else {
        *reasons &= !bit;
    }
    match (*reasons != 0, FROZEN.load(SeqCst)) {
        (true, false) => {
            FROZEN_AT.store(running_ns(), SeqCst);
            FROZEN.store(true, SeqCst);
        }
        (false, true) => {
            LAG.store(now_ns().wrapping_sub(FROZEN_AT.load(SeqCst)), SeqCst);
            FROZEN.store(false, SeqCst);
        }
        _ => {}
    }
    let background = *reasons & BACKGROUND != 0;
    IN_BACKGROUND.store(background, SeqCst);
    if !background {
        FOREGROUND.notify_all(); // the clock runs again: a released read sees it go on
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn guest_clock_freeze(on: c_int) {
    guest_clock_freeze_for(0, on);
}

// The suspended application: paused by the player or on its return, or in the background (nxhost_lifecycle). The frozen clock
// stops only the threads that read it; guest sleeps and timed waits run on host time, so a thread that loops on one, on a yield
// or on a spin gate went on waking hundreds of times a second. Each guest thread stops at its next SVC (gates.rs `gate_dispatch`),
// spin gate (dm_spin_wait) or sleep (dm_guest_sleep_ns) and waits without waking until the suspend ends. Host work under way is
// never stopped. Set after the graphics suspend has drained the GPU's work, lifted before the graphics resume.
static SUSPENDED: AtomicBool = AtomicBool::new(false);
static SUSPEND: Mutex<()> = Mutex::new(());
static RESUMED: Condvar = Condvar::new();

#[unsafe(no_mangle)]
pub extern "C" fn dm_guest_suspend(on: c_int) {
    let _held = lock(&SUSPEND);
    SUSPENDED.store(on != 0, SeqCst);
    if on == 0 {
        RESUMED.notify_all();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn dm_guest_suspended() -> c_int {
    SUSPENDED.load(SeqCst).into()
}

/// Where a guest thread stops. A host thread that runs guest code (the movie decoder calling the game's operator delete,
/// `movie.rs`) is no guest thread of the suspended app and goes on.
#[unsafe(no_mangle)]
pub extern "C" fn dm_guest_suspend_wait() {
    if !SUSPENDED.load(SeqCst) || pn_in_host_work() != 0 || dm_is_guest_thread() == 0 {
        return;
    }
    let mut held = lock(&SUSPEND);
    while SUSPENDED.load(SeqCst) {
        held = RESUMED.wait(held).unwrap_or_else(PoisonError::into_inner);
    }
}
