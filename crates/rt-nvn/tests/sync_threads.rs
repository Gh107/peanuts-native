// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Syncs with threads of their own: a GPU that gets done with the fences, and the game's threads, which wait for them, fence them
//! again and finalize them meanwhile. (`old_c/sync` compares every answer with the old C, on one thread.)

use rt_ir::objects::PnNvnSync;
use rt_nvn::syncs::*;
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

const ALREADY: c_int = 0;
const SATISFIED: c_int = 1;
const EXPIRED: c_int = 2;
const FAILED: c_int = 3;
const ENDLESS: u64 = u64::MAX;

/// The last fence given out, the last one released at a frame's tail, and the last one the GPU is through with.
struct Marks {
    last: u64,
    released: u64,
    done: u64,
}

static MARKS: Mutex<Marks> = Mutex::new(Marks {
    last: 0,
    released: 0,
    done: 0,
});
static MOVED: Condvar = Condvar::new();
/// Threads that are blocked now.
static BLOCKED: AtomicU32 = AtomicU32::new(0);

fn marks() -> MutexGuard<'static, Marks> {
    MARKS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn wait_until(reached: impl Fn(&Marks) -> bool, timeout: u64) -> c_int {
    let mut m = marks();
    if timeout != 0 {
        BLOCKED.fetch_add(1, Relaxed);
        // The host's longest wait (`vka_dev.c` wait_mark) is an hour.
        let most = Duration::from_nanos(timeout.min(3_600_000_000_000));
        m = MOVED
            .wait_timeout_while(m, most, |m| !reached(m))
            .unwrap_or_else(PoisonError::into_inner)
            .0;
        BLOCKED.fetch_sub(1, Relaxed);
    }
    reached(&m).into()
}

extern "C" fn last_fence() -> u64 {
    marks().last
}
extern "C" fn wait(fence: u64, timeout: u64) -> c_int {
    wait_until(|m| m.released.max(m.done) >= fence, timeout)
}
extern "C" fn wait_acquired(fence: u64, timeout: u64) -> c_int {
    wait_until(|m| m.done >= fence, timeout)
}
extern "C" fn finish() {}
unsafe extern "C" fn queue_wait(_: *const c_void, _: *const PnNvnSync) {}
extern "C" fn event_written() {}
unsafe extern "C" fn gl_fence(_: *const c_void) -> u64 {
    0
}
extern "C" fn gl_wait(_: u64, _: u64) -> c_int {
    1
}
extern "C" fn gl_free(_: u64) {}
extern "C" fn gl_sync(_: u64, _: u32) -> u64 {
    0
}

/// The marks are one for all tests: one test at a time.
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let host = PnNvnSyncHost {
        last_fence,
        wait,
        wait_acquired,
        finish,
        queue_wait,
        event_written,
        gl_fence,
        gl_wait,
        gl_free,
        gl_sync,
    };
    // SAFETY: it is copied.
    unsafe { pn_nvn_sync_setup(&host) };
    one
}

fn submit() -> u64 {
    let mut m = marks();
    m.last += 1;
    m.last
}

fn moved(to: impl FnOnce(&mut Marks)) {
    to(&mut marks());
    MOVED.notify_all();
}

/// A sync where several threads get at it, as the game's memory.
#[repr(C)]
struct Shared(AtomicU32, AtomicU32, AtomicU64);

impl Shared {
    fn new(fenced: u32, fence: u64) -> Self {
        Self(PnNvnSync::MAGIC.into(), fenced.into(), fence.into())
    }

    fn at(&self) -> *mut PnNvnSync {
        const { assert!(size_of::<Shared>() == size_of::<PnNvnSync>()) };
        (&raw const *self).cast_mut().cast()
    }

    fn wait(&self, timeout: u64) -> c_int {
        // SAFETY: the object lives as long as the test.
        unsafe { pn_nvn_sync_wait(self.at(), timeout, 0) }
    }
}

fn until_blocked(threads: u32) {
    while BLOCKED.load(Relaxed) < threads {
        thread::yield_now();
    }
}

#[test]
fn only_a_submissions_wait_ends_at_the_frames_tail() {
    let _alone = alone();
    let fence = submit();
    let submission = Shared::new(PnNvnSync::SUBMISSION, fence);
    let acquire = Shared::new(PnNvnSync::ACQUIRE, fence);
    thread::scope(|s| {
        let first = s.spawn(|| submission.wait(ENDLESS));
        let second = s.spawn(|| acquire.wait(ENDLESS));
        until_blocked(2);
        moved(|m| m.released = fence);
        assert_eq!(first.join().unwrap(), SATISFIED);
        assert_eq!(submission.wait(0), ALREADY);
        assert_eq!(acquire.wait(1_000_000), EXPIRED, "the GPU still reads");
        assert!(!second.is_finished());
        moved(|m| m.done = fence);
        assert_eq!(second.join().unwrap(), SATISFIED);
        assert_eq!(acquire.wait(ENDLESS), ALREADY);
    });
}

#[test]
fn a_wait_ends_with_its_timeout() {
    let _alone = alone();
    let fence = submit();
    for fenced in [PnNvnSync::SUBMISSION, PnNvnSync::ACQUIRE] {
        let sync = Shared::new(fenced, fence);
        assert_eq!(sync.wait(0), EXPIRED);
        let from = Instant::now();
        assert_eq!(sync.wait(5_000_000), EXPIRED);
        assert!(from.elapsed() >= Duration::from_millis(5));
    }
    let never = Shared::new(PnNvnSync::UNFENCED, 0);
    assert_eq!(never.wait(0), FAILED, "a poll");
    assert_eq!(never.wait(1), FAILED);
    assert_eq!(never.wait(ENDLESS), FAILED);
    moved(|m| m.done = fence);
}

#[test]
fn a_wait_goes_on_when_its_sync_is_finalized_or_signaled() {
    let _alone = alone();
    let fence = submit();
    let sync = Shared::new(PnNvnSync::SUBMISSION, fence);
    thread::scope(|s| {
        let waiting = s.spawn(|| sync.wait(ENDLESS));
        until_blocked(1);
        // The host marks it signaled, the game finalizes it: who waits already waits for the fence it had.
        // SAFETY: the object lives as long as the test.
        assert_eq!(unsafe { nvn_host_signal_sync(sync.at().cast()) }, 0);
        sync.0.store(0, Relaxed);
        assert_eq!(sync.wait(0), ALREADY);
        thread::sleep(Duration::from_millis(5));
        assert!(!waiting.is_finished());
        moved(|m| m.done = fence);
        assert_eq!(waiting.join().unwrap(), SATISFIED);
    });
}

#[test]
fn many_threads_find_their_fences_done() {
    const ROUNDS: u32 = 3000;
    let _alone = alone();
    let (stop, common) = (AtomicBool::new(false), Shared::new(0, 0));
    thread::scope(|s| {
        // The GPU: always a little behind, with the tail ahead of the end.
        s.spawn(|| {
            while !stop.load(Relaxed) {
                moved(|m| m.released = m.last);
                thread::yield_now();
                moved(|m| m.done = m.released.max(m.done));
            }
        });
        let game: Vec<_> = (0..4)
            .map(|k| {
                let common = &common;
                s.spawn(move || {
                    for round in 0..ROUNDS {
                        let own = Shared::new(PnNvnSync::UNFENCED, 0);
                        let fence = submit();
                        // SAFETY: both objects live as long as the threads.
                        unsafe { pn_nvn_sync_fence(std::ptr::null(), own.at(), 0) };
                        let after = own.2.load(Relaxed);
                        assert!(after >= fence);
                        if round % 3 == 0 {
                            // SAFETY: as above.
                            unsafe { pn_nvn_sync_acquired(own.at(), after) };
                        }
                        // SAFETY: as above.
                        assert_eq!(unsafe { pn_nvn_sync_known(own.at()) }, after);
                        assert!(matches!(own.wait(ENDLESS), ALREADY | SATISFIED));
                        let m = marks();
                        let mark = if round % 3 == 0 {
                            m.done
                        } else {
                            m.released.max(m.done)
                        };
                        assert!(mark >= after, "{mark} of {after}");
                        drop(m);
                        // One that all of them fence, finalize and wait for.
                        // SAFETY: as above.
                        match (round + k) % 4 {
                            0 => unsafe { pn_nvn_sync_fence(std::ptr::null(), common.at(), 0) },
                            1 => common.0.store(0, Relaxed),
                            2 => common.1.store(PnNvnSync::UNFENCED, Relaxed),
                            _ => assert!(matches!(
                                common.wait(ENDLESS),
                                ALREADY | SATISFIED | FAILED
                            )),
                        }
                    }
                })
            })
            .collect();
        for thread in game {
            thread.join().unwrap();
        }
        stop.store(true, Relaxed);
    });
}

/// A queue's next fence comes after the fence the queue waits for: the wait raises the queue's last fence, and never lowers it.
#[test]
fn a_wait_of_the_queue_counts_for_its_next_fence() {
    let _one = alone();
    let mut own = 3;
    for (fence, after) in [(7, 7), (5, 7)] {
        let sync = Shared::new(PnNvnSync::SUBMISSION, fence);
        // SAFETY: both are there.
        let passed = unsafe { pn_nvn_sync_queue_wait(std::ptr::null(), &mut own, sync.at(), 0) };
        assert_eq!((passed, own), (1, after));
    }
}
