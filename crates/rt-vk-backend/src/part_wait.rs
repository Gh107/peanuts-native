// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The replay thread's wait for the part of a submission it has just handed to the queue (`vka_exec.c` `vka_rp_flush_wait`).

use std::ffi::{CStr, c_char, c_int};

/// `VK_TIMEOUT`.
const TIMEOUT: c_int = 2;

/// After the part was handed to the queue with the result `queued`: waits until `step` does not time out any more, and returns its
/// `VkResult`: 0 = the part is done.
///
/// A step takes as long as the GPU may go without progress. A slow GPU is not a hung one: while `done`, the last fence reached,
/// still moves, there is work before the part, and the wait goes on. Once it stands still for a whole step, or a step fails, it is
/// `stuck`. That is said here, before the caller publishes a fence: as long as the GPU runs, no fence may pass it, as the game would
/// take memory back that the GPU still writes. So a part that did not get into the queue waits for all that did (`idle`, 0 = it
/// did not end).
///
/// # Safety
/// The callbacks may be called by this thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_part_wait(
    queued: c_int,
    step: unsafe extern "C" fn() -> c_int,
    done: unsafe extern "C" fn() -> u64,
    hung: unsafe extern "C" fn() -> c_int,
    idle: unsafe extern "C" fn() -> c_int,
    stuck: unsafe extern "C" fn(r: c_int, what: *const c_char),
) -> c_int {
    const PART: &CStr = c"a wait for the first part of a submission";
    const REST: &CStr = c"a wait for the parts before one that was not queued";
    // SAFETY: the caller's contract.
    unsafe {
        if queued != 0 {
            if hung() == 0 && idle() == 0 {
                stuck(queued, REST.as_ptr());
            }
            return queued;
        }
        let start_before = done();
        let mut before = start_before;
        #[cfg(any(target_os = "android", feature = "c-host"))]
        let t0 = std::time::Instant::now();
        loop {
            let r = step();
            if r == 0 {
                #[cfg(any(target_os = "android", feature = "c-host"))]
                crate::diag::host::perf::slow_wait::note_part(
                    t0.elapsed().as_nanos().min(u64::MAX as u128) as u64,
                    start_before,
                    done(),
                );
                return 0;
            }
            let now = done();
            if r != TIMEOUT || hung() != 0 || now == before {
                #[cfg(any(target_os = "android", feature = "c-host"))]
                crate::diag::host::perf::slow_wait::note_part(
                    t0.elapsed().as_nanos().min(u64::MAX as u128) as u64,
                    start_before,
                    now,
                );
                stuck(r, PART.as_ptr());
                return r;
            }
            before = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// The steps to come, each with the fence reached by its end; that fence; whether another thread found a hang; whether the queue
    /// gets idle, and is asked; the results the GPU was stuck with.
    #[derive(Default)]
    struct Gpu {
        steps: Vec<(c_int, u64)>,
        done: u64,
        hung: c_int,
        idle: c_int,
        asked: u32,
        stuck: Vec<c_int>,
    }

    thread_local!(static GPU: RefCell<Gpu> = RefCell::default());

    unsafe extern "C" fn step() -> c_int {
        GPU.with_borrow_mut(|g| {
            let (r, done) = g.steps.remove(0);
            g.done = done;
            r
        })
    }
    unsafe extern "C" fn done() -> u64 {
        GPU.with_borrow(|g| g.done)
    }
    unsafe extern "C" fn hung() -> c_int {
        GPU.with_borrow(|g| g.hung)
    }
    unsafe extern "C" fn idle() -> c_int {
        GPU.with_borrow_mut(|g| {
            g.asked += 1;
            g.idle
        })
    }
    unsafe extern "C" fn stuck(r: c_int, _: *const c_char) {
        GPU.with_borrow_mut(|g| g.stuck.push(r));
    }

    /// The answer, the times the GPU was stuck and the steps left.
    fn wait(steps: &[(c_int, u64)], hung_too: c_int) -> (c_int, usize, usize) {
        GPU.set(Gpu {
            steps: steps.to_vec(),
            done: 5,
            hung: hung_too,
            ..Default::default()
        });
        // SAFETY: the functions above.
        let r = unsafe { pn_vkb_part_wait(0, step, done, hung, idle, stuck) };
        GPU.with_borrow(|g| {
            assert_eq!(g.asked, 0);
            assert!(g.stuck.iter().all(|&with| with == r));
            (r, g.stuck.len(), g.steps.len())
        })
    }

    #[test]
    fn slow_is_not_hung() {
        assert_eq!(wait(&[(0, 5)], 0), (0, 0, 0));
        // three steps with progress, then done
        assert_eq!(wait(&[(2, 6), (2, 7), (2, 9), (0, 9)], 0), (0, 0, 0));
        // progress, then none for a step
        assert_eq!(wait(&[(2, 6), (2, 6), (0, 7)], 0), (2, 1, 1));
        assert_eq!(wait(&[(2, 5), (0, 5)], 0), (2, 1, 1));
        // the device is lost, or another thread has found the hang
        assert_eq!(wait(&[(-4, 6), (0, 7)], 0), (-4, 1, 1));
        assert_eq!(wait(&[(2, 6), (0, 7)], 1), (2, 1, 1));
    }

    #[test]
    fn a_part_that_is_not_queued_waits_for_those_before() {
        for (hung_too, idle_then, asked, stuck_with) in
            [(0, 1, 1, vec![]), (0, 0, 1, vec![-1]), (1, 0, 0, vec![])]
        {
            GPU.set(Gpu {
                hung: hung_too,
                idle: idle_then,
                ..Default::default()
            });
            // SAFETY: the functions above.
            let r = unsafe { pn_vkb_part_wait(-1, step, done, hung, idle, stuck) };
            GPU.with_borrow(|g| assert_eq!((r, g.asked, &g.stuck), (-1, asked, &stuck_with)));
        }
    }
}
