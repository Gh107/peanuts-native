// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Whose turn it is in a driver's compiler that must not have two threads inside (`compile_lock` in rt-gpu-hal's
//! `defaults.rs`: Arm's r49, Samsung's). The calls themselves are held in rt-vk-backend's `pipeline/compile.rs`.
//!
//! **Who goes first:** a thread under nice 1 (the frame path, the present, one a waiting frame raised) before the
//! background threads, so the frame waits for the one compile that is running, whose thread is raised meanwhile.
//!
//! **A hang:** the thread inside that was waited for too long is given up, and from then on everyone passes until it is
//! back. Of several inside it is always the one that has been there longest.

use std::ffi::c_int;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::compile_guard;

/// A compile the others have waited for this long hangs: they go on beside it. Twice the longest healthy one known
/// (a program that took 40 s on a phone), and the preparing step's own measure (`DM_VK_PSO_PREP_STUCK_S`).
pub const HANG: Duration = Duration::from_secs(90);
/// How often a waiting thread looks: for a turn, for its own raised priority, and at the clock.
const LOOK: Duration = Duration::from_millis(50);

struct State {
    /// The threads in the driver, the longest one first: one, but for those let in beside a hang.
    inside: Vec<Inside>,
    /// Of them, the ones given up. While there is one, nobody waits.
    stuck: usize,
    /// The last pass given, and the last of the passes given up.
    last: u64,
    given_up: u64,
    /// How long the first thread inside has been waited for, as the waiting threads saw it: a look adds the time since
    /// the one before, but no more than two looks' worth. Android freezes a process in the background with its clocks
    /// running, and a frozen compile is not a hanging one.
    waited: Duration,
    seen: Option<Instant>,
    /// Threads waiting that go before the background ones.
    urgent: u32,
}

/// A thread inside: its pass, its own nice value, and whether a waiting thread raised it.
struct Inside {
    id: u64,
    thread: u32,
    nice: c_int,
    raised: bool,
}

impl State {
    fn restart_clock(&mut self) {
        (self.waited, self.seen) = (Duration::ZERO, None);
    }

    /// A look at the clock by a thread that waits, or skips work instead; true once that has lasted `hang`.
    fn look(&mut self, now: Instant, hang: Duration) -> bool {
        if let Some(seen) = self.seen {
            self.waited += now.saturating_duration_since(seen).min(2 * LOOK);
        }
        self.seen = Some(now);
        self.waited >= hang
    }

    fn give_up(&mut self) {
        (self.stuck, self.given_up) = (self.inside.len(), self.last);
    }

    /// Whether a thread would wait now; the first thread inside when this look found that it hangs.
    fn taken(&mut self, hang: Duration) -> (bool, Option<u32>) {
        let Some(first) = self.inside.first().filter(|_| self.stuck == 0) else {
            return (false, None);
        };
        let thread = first.thread;
        if !self.look(Instant::now(), hang) {
            return (true, None);
        }
        self.give_up();
        (false, Some(thread))
    }
}

/// The lock: one inside, urgent threads first.
pub struct OneAtATime {
    state: Mutex<State>,
    free: Condvar,
}

impl Default for OneAtATime {
    fn default() -> Self {
        Self::new()
    }
}

/// The right to be inside, given back when dropped.
pub struct Pass<'a> {
    lock: &'a OneAtATime,
    id: u64,
    /// The thread inside that this one found to hang (told once per hang).
    pub found_hang: Option<u32>,
    /// Let in while another is still inside.
    pub beside: bool,
    /// It had to wait for its turn.
    pub waited: bool,
}

impl OneAtATime {
    pub const fn new() -> Self {
        let state = State {
            inside: Vec::new(),
            stuck: 0,
            last: 0,
            given_up: 0,
            waited: Duration::ZERO,
            seen: None,
            urgent: 0,
        };
        Self {
            state: Mutex::new(state),
            free: Condvar::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pass(&self, mut s: MutexGuard<'_, State>, nice: c_int, found_hang: Option<u32>) -> Pass<'_> {
        let beside = !s.inside.is_empty();
        s.last += 1;
        let id = s.last;
        s.inside.push(Inside {
            id,
            thread: compile_guard::thread(),
            nice,
            raised: false,
        });
        if !beside {
            s.restart_clock();
        }
        Pass {
            lock: self,
            id,
            found_hang,
            beside,
            waited: false,
        }
    }

    /// Whether a thread would wait. The caller skips work instead of waiting, so its looks count too: else a hang that
    /// nobody waits for would have it skipped for good. Also the thread this look found to hang.
    pub fn busy(&self, hang: Duration) -> (bool, Option<u32>) {
        let r = self.state().taken(hang);
        if r.1.is_some() {
            self.free.notify_all();
        }
        r
    }

    pub fn try_enter(&self, hang: Duration) -> Option<Pass<'_>> {
        let mut s = self.state();
        let (taken, found) = s.taken(hang);
        if found.is_some() {
            self.free.notify_all();
        }
        (!taken).then(|| self.pass(s, os::nice(), found))
    }

    /// Waits for its turn. A thread inside that was waited for longer than `hang` is given up: from then on everyone
    /// passes, until it comes back after all. `nice` is asked again while it waits: a frame may raise a background
    /// thread.
    pub fn enter(&self, nice: impl Fn() -> c_int, hang: Duration) -> Pass<'_> {
        let mut s = self.state();
        let (mut counted, mut found_hang, mut waited) = (false, None, false);
        loop {
            let me = nice();
            if me <= 0 && !counted {
                s.urgent += 1;
                counted = true;
            }
            if s.stuck > 0 || (s.inside.is_empty() && (counted || s.urgent == 0)) {
                s.urgent -= u32::from(counted);
                let mut pass = self.pass(s, me, found_hang);
                pass.waited = waited;
                return pass;
            }
            if let (_, Some(thread)) = s.taken(hang) {
                found_hang = Some(thread);
                self.free.notify_all();
                continue;
            }
            if counted
                && let Some(first) = s.inside.first_mut()
                && !first.raised
                && me < first.nice
            {
                first.raised = true;
                os::raise(first.thread, me);
            }
            waited = true;
            s = match self.free.wait_timeout(s, LOOK.min(hang)) {
                Ok((s, _)) => s,
                Err(e) => e.into_inner().0,
            };
        }
    }

    /// Thread `tid` hangs in the driver (the preparing step gave it up): nobody needs to find that out by waiting.
    pub fn give_up(&self, tid: u32) {
        let mut s = self.state();
        if s.stuck == 0 && s.inside.first().is_some_and(|i| i.thread == tid) {
            s.give_up();
            self.free.notify_all();
        }
    }
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        let mut s = self.lock.state();
        let at = s.inside.iter().position(|i| i.id == self.id);
        let me = at.map(|at| s.inside.remove(at)); // (nobody raises or gives up a thread that is gone)
        if s.stuck > 0 && self.id <= s.given_up {
            s.stuck -= 1; // back after all: with the last of them the lock holds again
        }
        s.restart_clock();
        drop(s);
        self.lock.free.notify_all();
        if let Some(me) = me.filter(|me| me.raised) {
            os::raise(0, me.nice); // back to its own
        }
    }
}

#[cfg(target_os = "android")]
mod os {
    use std::ffi::c_int;

    /// This thread's nice value (a failure's -1 reads as urgent).
    pub fn nice() -> c_int {
        // SAFETY: no pointers.
        unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) }
    }

    /// Thread `tid` (0: this one) to `nice`.
    pub fn raise(tid: u32, nice: c_int) {
        // SAFETY: no pointers; a thread that is gone is an error nobody needs.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, tid, nice) };
    }
}

#[cfg(not(target_os = "android"))]
mod os {
    use std::ffi::c_int;

    pub fn nice() -> c_int {
        0
    }
    pub fn raise(_: u32, _: c_int) {}
}

/// This thread's nice value.
pub fn nice() -> c_int {
    os::nice()
}

/// The turns of this process's compiles.
pub static TURN: OneAtATime = OneAtATime::new();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frozen_process_does_not_age_the_compile_inside() {
        let lock = OneAtATime::new();
        let _pass = lock.try_enter(HANG);
        let mut s = lock.state();
        let t = Instant::now();
        assert!(!s.look(t, HANG));
        let thawed = t + Duration::from_secs(3600);
        assert!(!s.look(thawed, HANG), "an hour in the background");
        let mut now = thawed;
        let mut looks = 0;
        while !s.look(now, HANG) {
            now += LOOK;
            looks += 1;
        }
        let waited = LOOK * looks;
        assert!(waited > HANG - 3 * LOOK && waited <= HANG, "{waited:?}");
    }
}
