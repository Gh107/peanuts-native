// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Driver calls that ran out of memory are made again.
//!
//! A queue submission, a wait or a host signal that returns `VK_ERROR_OUT_OF_HOST_MEMORY` or
//! `VK_ERROR_OUT_OF_DEVICE_MEMORY` changed nothing: the semaphores, the fence and the command buffers are as before, so the
//! same call may be made again. The replay did not. A submission that failed once lost a frame's work, an upload batch the
//! first content of its images for good, and a wait ended the game as a lost device. What frees memory is mostly the GPU
//! finishing work, so a short wait helps.
//!
//! Not every submission is one of these: one that waits for the image a swapchain gave is made once. Mesa's drivers take
//! such a semaphore's payload with the call, also with one that fails, and the next would wait for ever. So submissions
//! are made again where the caller says so ([`pn_vkb_submit_again`]), the other calls in the replay's function table.

use rt_pso::compile_guard::say;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

const TIMEOUT: i32 = 2;
/// Before each new try of a call that has to go through, in ms: 62 in all. The queue's lock is held meanwhile.
const TRIES: [u64; 5] = [2, 4, 8, 16, 32];
/// Between two tries of a wait, and how long one without an end is tried when it does nothing but fail.
const PAUSE: Duration = Duration::from_millis(5);
const GIVE_UP: Duration = Duration::from_secs(1);
/// After a call that had no memory to the end, others are made once for this long: a frame makes many of them.
const REST: Duration = Duration::from_secs(1);
/// Lines about it a run.
const LINES: u32 = 8;

/// The GPU is lost: a call on it is not made again (Turnip's `vkSignalSemaphore` faults on a lost device).
static LOST: AtomicBool = AtomicBool::new(false);
/// When a submission failed to the end, and a signal: one that is not made leaves the GPU waiting, so it has its own.
static FAILED: Mutex<Option<Instant>> = Mutex::new(None);
static SIGNAL_FAILED: Mutex<Option<Instant>> = Mutex::new(None);

/// No call is made again from now on.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_no_memory_lost() {
    LOST.store(true, Relaxed);
}

fn no_memory(r: i32) -> bool {
    matches!(r, -1 | -2)
}

#[cold]
fn told(what: &str, r: i32, still: bool, tries: u32) {
    static SAID: AtomicU32 = AtomicU32::new(0);
    if SAID.fetch_add(1, Relaxed) < LINES {
        let (red, how) = match still {
            true => ("[RED] vk: ", "still does"),
            false => ("[vk] ", "does not any more"),
        };
        say(&format!(
            "{red}{what} had no memory ({r}): after {tries} more tries it {how}"
        ));
    }
}

/// `call` until it has memory, five more times at most.
fn again(what: &str, failed: &Mutex<Option<Instant>>, mut call: impl FnMut() -> i32) -> i32 {
    let first = call();
    if !no_memory(first) {
        return first;
    }
    // (not held during the tries: another thread's call would wait for them)
    let last = || failed.lock().unwrap_or_else(PoisonError::into_inner);
    if last().is_some_and(|at| at.elapsed() < REST) {
        return first;
    }
    let mut r = first;
    let mut tries = 0;
    for ms in TRIES {
        std::thread::sleep(Duration::from_millis(ms));
        if LOST.load(Relaxed) {
            break;
        }
        r = call();
        tries += 1;
        if !no_memory(r) {
            break;
        }
    }
    *last() = no_memory(r).then(Instant::now);
    told(what, first, no_memory(r), tries);
    r
}

/// A wait of `timeout` ns, made again with what is left of it: a wait without memory is one that has not ended.
fn wait(what: &str, timeout: u64, mut call: impl FnMut(u64) -> i32) -> i32 {
    let start = Instant::now();
    let first = call(timeout);
    if !no_memory(first) {
        return first;
    }
    let (whole, endless) = (Duration::from_nanos(timeout), timeout == u64::MAX);
    let mut tries = 0;
    let mut r = first;
    let end = loop {
        let left = whole.saturating_sub(start.elapsed());
        if left.is_zero() {
            break TIMEOUT;
        }
        if endless && start.elapsed() >= GIVE_UP {
            break r;
        }
        std::thread::sleep(PAUSE.min(left));
        let left = whole.saturating_sub(start.elapsed());
        r = call(u64::try_from(left.as_nanos()).unwrap_or(u64::MAX));
        tries += 1;
        if !no_memory(r) {
            break r;
        }
    };
    if tries != 0 {
        told(what, first, no_memory(r), tries);
    }
    end
}

type Handle = *mut c_void;
type Submit = unsafe extern "C" fn(Handle, u32, *const c_void, u64) -> i32;
type Fences = unsafe extern "C" fn(Handle, u32, *const u64, u32, u64) -> i32;
type Semaphores = unsafe extern "C" fn(Handle, *const c_void, u64) -> i32;
type Signal = unsafe extern "C" fn(Handle, *const c_void) -> i32;

/// The functions the wrappers go to, each stored before its wrapper is in the table.
static BIND: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static FENCES: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SEMAPHORES: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SIGNAL: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// One submission with `submit` (`vkQueueSubmit`), made again while it has no memory. It waits for no semaphore whose payload
/// was imported for a time, as a swapchain's image has.
///
/// # Safety
/// `submit` is the table's function; the rest are its arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_submit_again(
    submit: *const c_void,
    queue: *mut c_void,
    info: *const c_void,
    fence: u64,
) -> i32 {
    // SAFETY: the function of this type, with the caller's arguments.
    let submit = unsafe { std::mem::transmute::<*const c_void, Submit>(submit) };
    again("vkQueueSubmit", &FAILED, || unsafe {
        submit(queue, 1, info, fence)
    })
}

unsafe extern "C" fn bind(q: Handle, n: u32, info: *const c_void, fence: u64) -> i32 {
    // SAFETY: the function of this type, with the caller's arguments.
    let real = unsafe { std::mem::transmute::<Handle, Submit>(BIND.load(Relaxed)) };
    again("vkQueueBindSparse", &FAILED, || unsafe {
        real(q, n, info, fence)
    })
}

unsafe extern "C" fn fences(d: Handle, n: u32, f: *const u64, all: u32, ns: u64) -> i32 {
    // SAFETY: as `bind`.
    let real = unsafe { std::mem::transmute::<Handle, Fences>(FENCES.load(Relaxed)) };
    wait("vkWaitForFences", ns, |ns| unsafe {
        real(d, n, f, all, ns)
    })
}

unsafe extern "C" fn semaphores(d: Handle, info: *const c_void, ns: u64) -> i32 {
    // SAFETY: as `bind`.
    let real = unsafe { std::mem::transmute::<Handle, Semaphores>(SEMAPHORES.load(Relaxed)) };
    wait("vkWaitSemaphores", ns, |ns| unsafe { real(d, info, ns) })
}

unsafe extern "C" fn signal(d: Handle, info: *const c_void) -> i32 {
    // SAFETY: as `bind`.
    let real = unsafe { std::mem::transmute::<Handle, Signal>(SIGNAL.load(Relaxed)) };
    again("vkSignalSemaphore", &SIGNAL_FAILED, || unsafe {
        real(d, info)
    })
}

/// Puts this file's functions in the place of those of the replay's table that are there. Once the table is loaded, before
/// other threads use it.
///
/// # Safety
/// Each points to the table's entry for the function of its name, which is null or a function of that type.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_no_memory_install(
    queue_bind_sparse: *mut *mut c_void,
    wait_for_fences: *mut *mut c_void,
    wait_semaphores: *mut *mut c_void,
    signal_semaphore: *mut *mut c_void,
) {
    let all = [
        (queue_bind_sparse, &BIND, bind as *mut c_void),
        (wait_for_fences, &FENCES, fences as *mut c_void),
        (wait_semaphores, &SEMAPHORES, semaphores as *mut c_void),
        (signal_semaphore, &SIGNAL, signal as *mut c_void),
    ];
    for (entry, real, ours) in all {
        // SAFETY: as documented. (a table set up twice keeps the function it had)
        unsafe {
            if !(*entry).is_null() && *entry != ours {
                real.store(*entry, Relaxed);
                *entry = ours;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[test]
    fn a_call_is_made_again_until_it_has_memory() {
        let calls = |failed: &Mutex<Option<Instant>>, answers: &[i32]| {
            let n = Cell::new(0);
            let r = again("a test", failed, || {
                n.set(n.get() + 1);
                answers[n.get() - 1]
            });
            (r, n.get())
        };
        for (answers, end) in [
            (&[0][..], (0, 1)),
            (&[-4], (-4, 1)),
            (&[-2, -1, 0], (0, 3)),
            (&[-2, -4], (-4, 2)),
            (&[-1; 9], (-1, 6)),
        ] {
            assert_eq!(calls(&Mutex::new(None), answers), end, "{answers:?}");
        }
        let failed = Mutex::new(None);
        assert_eq!(calls(&failed, &[-2; 9]), (-2, 6));
        assert_eq!(
            calls(&failed, &[-2; 9]),
            (-2, 1),
            "the next ones do not hold the frame up"
        );
        assert_eq!(calls(&failed, &[0]), (0, 1));
        *failed.lock().unwrap() = Instant::now().checked_sub(REST);
        assert_eq!(calls(&failed, &[-2, 0]), (0, 2));
        assert_eq!(calls(&failed, &[-2, 0]), (0, 2), "memory is there again");
    }

    #[test]
    fn a_wait_without_memory_goes_on_for_the_rest_of_its_time() {
        let run = |timeout: u64, answers: &[i32]| {
            let asked = RefCell::new(Vec::new());
            let r = wait("a test", timeout, |ns| {
                asked.borrow_mut().push(ns);
                let at = asked.borrow().len() - 1;
                answers.get(at).copied().unwrap_or(-2)
            });
            (r, asked.into_inner())
        };
        const MS: u64 = 1_000_000;
        assert_eq!(run(500 * MS, &[2]), (2, vec![500 * MS]));
        let (r, asked) = run(500 * MS, &[-1, -2, 0]);
        assert_eq!((r, asked.len()), (0, 3));
        assert!(asked.is_sorted_by(|a, b| a > b), "{asked:?}");
        assert_eq!(run(0, &[-1]), (TIMEOUT, vec![0]), "a look");
        assert_eq!(run(20 * MS, &[]).0, TIMEOUT, "its time is over");
        assert_eq!(run(1100 * MS, &[]).0, TIMEOUT, "it takes all of its time");
        assert_eq!(run(u64::MAX, &[-1, -4]).0, -4);
        assert_eq!(run(u64::MAX, &[]).0, -2, "not for ever");
    }

    unsafe extern "C" fn driver(q: Handle, n: u32, _: *const c_void, fence: u64) -> i32 {
        assert_eq!((q as usize, n, fence), (3, 1, 7));
        thread_local!(static CALLS: Cell<i32> = const { Cell::new(0) });
        CALLS.set(CALLS.get() + 1);
        if CALLS.get() % 3 != 0 { -2 } else { 0 }
    }

    #[test]
    fn the_table_gets_the_functions_that_are_there() {
        let mut table = [driver as *mut c_void, Handle::default(), Handle::default()];
        let [bind_at, none, other] = &mut table;
        let mut last = Handle::default();
        for _ in 0..2 {
            // SAFETY: entries of this test, null but the first.
            unsafe { pn_vkb_no_memory_install(bind_at, none, other, &mut last) };
        }
        assert!(none.is_null() && other.is_null() && last.is_null());
        let queue = std::ptr::without_provenance_mut(3);
        // SAFETY: the wrapper of `driver`, and `driver`.
        unsafe {
            let f = std::mem::transmute::<Handle, Submit>(*bind_at);
            assert_eq!(f(queue, 1, std::ptr::null(), 7), 0);
            let r = pn_vkb_submit_again(driver as *const c_void, queue, std::ptr::null(), 7);
            assert_eq!(r, 0);
        }
    }
}
