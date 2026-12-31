// SPDX-License-Identifier: GPL-3.0-only
//! The reviewed memory rows of `DM_FPSLOCKER` (FPSLocker's Warehouse entries, checked and gated by build). They go before every other engine limiter, and
//! follow the host's frame limit, not the cap. What a row writes is [`crate::fps_memory`]'s, the step of a game's clock [`crate::fps_pair`]'s.

use super::super::module::modules;
use super::limit::limit_now;
use super::{Own, Text, dm_guest_write_prepare, log, read_into, write_16, write_32};
use crate::fps_memory::{PnFpwMemory, pn_hz_fpw_apply, pn_hz_fpw_effective_cap, pn_hz_fpw_rate_ok};
use crate::fps_pair::{StepFilter, apply_pairs, pair_seconds};
use crate::fps_rows::{PnFpwKind, PnFpwRows, pn_hz_fpw_rows};
use rt_config::env_store;
use std::ffi::c_int;
use std::sync::OnceLock;
use std::sync::atomic::{
    AtomicBool, AtomicU8, AtomicU64,
    Ordering::{Relaxed, Release, SeqCst},
};

unsafe extern "C" {
    safe fn now_ns() -> u64;
    /// loader.c: a plan of FPSLocker's of a module is in effect.
    safe fn dm_fpslocker_plan_active() -> c_int;
}

struct Reviewed {
    rows: PnFpwRows,
    main: u64,
    /// The plan's data page, 0 for none.
    aux: u64,
    /// A row gives the game its step.
    steps: bool,
}
static REVIEWED: OnceLock<Option<Reviewed>> = OnceLock::new();

fn find() -> Option<Reviewed> {
    let spec = env_store::fps_memory_rows()?;
    let mut found = None;
    for m in modules().iter().filter(|m| m.name() == c"main") {
        let mut rows = PnFpwRows::default();
        // SAFETY: C strings, and room for the rows.
        let n = unsafe { pn_hz_fpw_rows(spec.as_ptr(), m.build_id().as_ptr(), &mut rows) };
        if n > 0 {
            log(format_args!(
                "main: reviewed FPS memory rows: {n} reviewed memory rows for build {}",
                Text(m.build_id().as_ptr())
            ));
            let of_rows = &rows.row[..rows.n as usize];
            found = Some(Reviewed {
                steps: of_rows.iter().any(|r| r.kind == PnFpwKind::TimeStepPair),
                rows,
                main: m.base as u64,
                aux: match m.fpslocker_data() {
                    0 => 0,
                    at => m.base as u64 + at,
                },
            });
        } else {
            log(format_args!(
                "[RED] reviewed FPS memory rows: {}; no memory writes applied",
                if n < 0 {
                    "invalid reviewed rows"
                } else {
                    "main build does not match"
                }
            ));
        }
    }
    found
}

/// Whether the rows are in effect.
pub fn active() -> bool {
    matches!(REVIEWED.get(), Some(Some(_)))
}

/// `fps`, or the rate the game runs at now by a flag of its own (a movie, a cutscene).
pub fn effective(fps: c_int) -> c_int {
    let Some(Some(r)) = REVIEWED.get() else {
        return fps;
    };
    pn_hz_fpw_effective_cap(&r.rows, r.main, r.aux, fps, read_into)
}

/// The game time a step row gave the game since it was last taken: the game's present adds, `peanuts.c`'s tick on the present thread takes.
static GIVEN: AtomicU64 = AtomicU64::new(0);
static GIVING: AtomicBool = AtomicBool::new(false);

/// 1 while the rows give the game its frame step.
#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_plan_step_take(ns: &mut u64) -> c_int {
    *ns = GIVEN.swap(0, SeqCst);
    GIVING.load(SeqCst).into()
}

unsafe extern "C" fn write_8(at: u64, value: u8) {
    dm_guest_write_prepare(at as usize, 1);
    // SAFETY: a row's field, just read.
    unsafe { AtomicU8::from_ptr(at as *mut u8) }.store(value, Relaxed);
}
unsafe extern "C" fn row_16(at: u64, value: u16) {
    // SAFETY: as above, aligned.
    unsafe { write_16(at, value) };
}
unsafe extern "C" fn row_32(at: u64, value: u32) {
    // SAFETY: as above.
    unsafe { write_32(at, value) };
}
const MEMORY: PnFpwMemory = PnFpwMemory {
    read: read_into,
    write8: write_8,
    write16: row_16,
    write32: row_32,
};

struct Clock {
    last: u64,
    filter: StepFilter,
    /// The pair the game has, in ns.
    held: u64,
    told: bool,
}
static CLOCK: Own<Clock> = Own::new(Clock {
    last: 0,
    filter: StepFilter::NEW,
    held: 0,
    told: false,
});

/// Whether they, or a plan, took this present.
pub fn tick() -> bool {
    let Some(r) = REVIEWED.get_or_init(find) else {
        return dm_fpslocker_plan_active() != 0;
    };
    // SAFETY: the presenting thread's, and held only here.
    let clock = unsafe { CLOCK.get() };
    let fps = limit_now();
    let now = now_ns();
    let elapsed = match clock.last {
        0 => 0.0,
        last => now.wrapping_sub(last) as f64 / 1e9,
    };
    clock.last = now;
    let mut step = elapsed;
    if r.steps {
        step = match clock.filter.push(elapsed) {
            Some(step) => clock.filter.whole(fps, step),
            None => 0.0,
        };
        // after a pause the game steps by the pair it still has
        let seconds = pair_seconds(&r.rows, fps, step);
        if seconds > 0.0 {
            clock.held = (seconds * 1e9 + 0.5) as u64;
        }
        let giving = clock.held != 0 && pn_hz_fpw_rate_ok(&r.rows, fps);
        if giving {
            GIVEN.fetch_add(clock.held, SeqCst);
        }
        GIVING.store(giving, SeqCst);
    }
    let mut wrote = pn_hz_fpw_apply(&r.rows, r.main, r.aux, fps, elapsed, &MEMORY);
    wrote += apply_pairs(&r.rows, r.main, r.aux, fps, step, read_into, |at, pair| {
        dm_guest_write_prepare(at as usize, 8);
        // SAFETY: the pair's doubleword, just read, aligned.
        unsafe { AtomicU64::from_ptr(at as *mut u64) }.store(pair, Release);
    });
    if wrote != 0 && !clock.told {
        clock.told = true;
        log(format_args!(
            "main: reviewed FPS memory writes applied at {fps} fps; presentation limiter controls the live cap"
        ));
    }
    true
}
