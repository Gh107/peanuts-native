// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on igawa6's graphics suspend gate in engine/gfx/nvn/nvn_present.c.
//! NVN and Vulkan share admission to the GPU. The host closes this gate before
//! draining the GPU, leaving the submission lock and thread work counters in C.

use std::sync::{Condvar, Mutex};

struct State {
    suspended: bool,
    active: usize,
}

struct Gate {
    state: Mutex<State>,
    changed: Condvar,
}

impl Gate {
    const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                suspended: false,
                active: 0,
            }),
            changed: Condvar::new(),
        }
    }

    fn enter(&self) {
        let state = self.state.lock().unwrap();
        self.changed
            .wait_while(state, |s| s.suspended)
            .unwrap()
            .active += 1;
    }

    fn leave(&self) {
        let mut state = self.state.lock().unwrap();
        state.active -= 1;
        if state.active == 0 {
            self.changed.notify_all();
        }
    }

    fn suspend(&self, on: bool) {
        let mut state = self.state.lock().unwrap();
        state.suspended = on;
        if on {
            drop(self.changed.wait_while(state, |s| s.active != 0).unwrap());
        } else {
            self.changed.notify_all();
        }
    }
}

static GATE: Gate = Gate::new();

/// Admit a submit or present once graphics are running.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_gfx_enter() {
    GATE.enter();
}

/// Release one admission after a submit or present.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_gfx_leave() {
    GATE.leave();
}

/// Close admission and wait for admitted callers to leave, or reopen admission.
/// The lifecycle thread serializes suspend and resume.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_gfx_suspend(on: bool) {
    GATE.suspend(on);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn suspend_waits_for_all_callers_then_resume_admits_again() {
        let gate = Gate::new();
        gate.enter();
        gate.enter();
        thread::scope(|scope| {
            let suspending = scope.spawn(|| gate.suspend(true));
            while !gate.state.lock().unwrap().suspended {
                thread::yield_now();
            }
            gate.leave();
            assert!(!suspending.is_finished());
            let entrant = scope.spawn(|| {
                gate.enter();
                gate.leave();
            });
            gate.leave();
            suspending.join().unwrap();
            assert_eq!(gate.state.lock().unwrap().active, 0);
            assert!(!entrant.is_finished());
            gate.suspend(false);
            entrant.join().unwrap();
        });
        gate.suspend(true);
        gate.suspend(false);
    }
}
