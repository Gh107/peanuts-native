// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the game's start waits for behind "Preparing shaders": first the pipelines made ahead ([`super::prewarm`]), then the
//! preparing step's shader parts (`pp_prepare` in `vka_pso.c`), with the progress the launcher shows and its Play anyway.
//!
//! The threads that make the list may go on in the background while the preparing step runs. That step drops the shader
//! modules it made, which no build may use meanwhile: it holds those threads back ([`BUILDS`]).

use super::prewarm;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::*};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// How many the start waits for: -1 it is not decided yet, 0 for none (any more).
static TOTAL: AtomicI32 = AtomicI32::new(-1);
static DONE: AtomicU32 = AtomicU32::new(0);
/// The list's records count as progress: while the start waits for them. The preparing step counts its own after that.
static COUNTING: AtomicBool = AtomicBool::new(false);
/// The preparing step is due or runs.
static PREPARING: AtomicBool = AtomicBool::new(false);
/// The background builds made ahead, and Play anyway.
pub static BUILDS: Barrier = Barrier::new();

/// Holds the builds of some threads back between two of them.
pub struct Barrier {
    state: Mutex<State>,
    moved: Condvar,
    /// The player starts the game anyway: nobody is held back or waited for, and what is made ahead for the start ends.
    skip: AtomicBool,
}

struct State {
    held: bool,
    building: u32,
}

/// One build, until it is dropped.
pub struct Building<'a>(&'a Barrier);

impl Barrier {
    const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                held: false,
                building: 0,
            }),
            moved: Condvar::new(),
            skip: AtomicBool::new(false),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_while(&self, busy: impl Fn(&State) -> bool) -> MutexGuard<'_, State> {
        let waits = |s: &mut State| busy(s) && !self.skipped();
        self.moved
            .wait_while(self.lock(), waits)
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns when builds may go on.
    pub fn park(&self) {
        drop(self.wait_while(|s| s.held));
    }

    /// Begins a build once builds may; None: they are held back and the player starts the game anyway.
    pub fn enter(&self) -> Option<Building<'_>> {
        let mut s = self.wait_while(|s| s.held);
        (!s.held).then(|| {
            s.building += 1;
            Building(self)
        })
    }

    fn hold(&self, on: bool) {
        self.lock().held = on;
        self.moved.notify_all();
    }

    /// Waits until none is being built; false: the player starts the game anyway and one still is.
    fn quiet(&self) -> bool {
        self.wait_while(|s| s.building > 0).building == 0
    }

    fn skip(&self) {
        let s = self.lock();
        self.skip.store(true, SeqCst);
        drop(s);
        self.moved.notify_all();
    }

    pub fn skipped(&self) -> bool {
        self.skip.load(SeqCst)
    }
}

impl Drop for Building<'_> {
    fn drop(&mut self) {
        self.0.lock().building -= 1;
        self.0.moved.notify_all();
    }
}

/// Whether the start waits for the list, whose builds then hold back for no draw.
pub fn counting() -> bool {
    COUNTING.load(SeqCst)
}

/// The start waits for `total` of the list's records from now.
pub fn count(total: u32) {
    COUNTING.store(true, SeqCst);
    TOTAL.store(total as i32, SeqCst);
}

/// It no longer does; how many were done meanwhile.
pub fn counted() -> u32 {
    COUNTING.store(false, SeqCst);
    DONE.load(SeqCst)
}

pub fn waits() -> bool {
    TOTAL.load(SeqCst) > 0
}

/// Whether the preparing step is due or runs.
pub fn preparing() -> bool {
    PREPARING.load(SeqCst)
}

/// The game's start begins (`on`), or all it waits for is done.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_start_preparing(on: bool) {
    PREPARING.store(on, SeqCst);
    if !on {
        TOTAL.store(0, SeqCst);
    }
}

/// The start waits for `total` steps from now, none of them done.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_start_count(total: u32) {
    DONE.store(0, SeqCst);
    TOTAL.store(total as i32, SeqCst);
}

/// One of them is done.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_start_step() {
    DONE.fetch_add(1, SeqCst);
}

/// For the launcher: how many the start waits for in the upper half and those done in the lower one; 0: nothing (any more),
/// -1: not decided yet.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_start_progress() -> i64 {
    match TOTAL.load(SeqCst) {
        total @ 1.. => {
            let done = prewarm::first_done().unwrap_or_else(|| DONE.load(SeqCst));
            i64::from(total) << 32 | i64::from(done)
        }
        none => none.into(),
    }
}

/// The player starts the game anyway: what is made ahead of the start stops where it is.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_start_skip() {
    BUILDS.skip();
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_start_skipped() -> bool {
    BUILDS.skipped()
}

/// Holds the builds of the list's threads back between two of them, or lets them go on.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_ahead_hold(on: bool) {
    BUILDS.hold(on);
}

/// Waits until those threads build nothing; false: the player starts the game anyway and one still does.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_ahead_quiet() -> bool {
    BUILDS.quiet()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::thread::{scope, sleep};
    use std::time::Duration;

    fn soon(what: impl Fn() -> bool) {
        for _ in 0..10_000 {
            if what() {
                return;
            }
            sleep(Duration::from_millis(1));
        }
        panic!("never came");
    }

    #[test]
    fn nothing_is_built_while_the_modules_go() {
        let (b, made, dropping) = (Barrier::new(), AtomicUsize::new(0), AtomicBool::new(false));
        scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    for _ in 0..100 {
                        b.park();
                        let building = b.enter().expect("nobody skips");
                        assert!(!dropping.load(SeqCst));
                        sleep(Duration::from_micros(200));
                        assert!(!dropping.load(SeqCst));
                        drop(building);
                        made.fetch_add(1, SeqCst);
                    }
                });
            }
            for round in 0..20 {
                sleep(Duration::from_millis(1));
                b.hold(true);
                assert!(b.quiet());
                dropping.store(true, SeqCst);
                let before = made.load(SeqCst);
                sleep(Duration::from_micros(500));
                // (one that was done but not counted yet)
                assert!(made.load(SeqCst) <= before + 4, "round {round}");
                dropping.store(false, SeqCst);
                b.hold(false);
            }
        });
        assert_eq!((made.load(SeqCst), b.lock().building), (400, 0));
    }

    #[test]
    fn play_anyway_waits_for_nobody() {
        let b = Barrier::new();
        let building = b.enter();
        b.hold(true);
        scope(|s| {
            let waits = s.spawn(|| b.quiet());
            let parked = s.spawn(|| {
                b.park();
                b.enter().is_none()
            });
            sleep(Duration::from_millis(20));
            assert!(!waits.is_finished() && !parked.is_finished());
            b.skip();
            soon(|| waits.is_finished() && parked.is_finished());
            assert!(!waits.join().unwrap(), "one is still being built");
            assert!(parked.join().unwrap());
        });
        drop(building);
        assert!(b.quiet(), "the modules can go all the same");
        b.hold(false);
        assert!(b.enter().is_some());
    }

    #[test]
    fn a_build_that_panics_is_over() {
        let b = Barrier::new();
        let work = std::panic::AssertUnwindSafe(|| {
            let _building = b.enter();
            panic!("in the driver");
        });
        assert!(std::panic::catch_unwind(work).is_err());
        assert!(b.quiet());
    }
}
