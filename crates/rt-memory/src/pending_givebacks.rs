// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Segments taken out of the placed-memory table and not yet given back (`vka_mem.c` "Ranges detached and not yet given
//! back").
//!
//! A give-back (`vka_mem.c` `unplace`) runs without the table's lock: it waits for the GPU, reads the range's protections,
//! copies its pages and maps anonymous memory back over it. Two callers must not touch the range meanwhile: a placement
//! over it (`cover`), and the host giving the range back (`vka_mem_release`, then `hle_svc.c` `guest_release` maps
//! inaccessible pages there), which would leave the give-back reading pages the host has just made inaccessible (#1334:
//! SIGSEGV in `unplace`) or mapping read-write pages over memory the guest has given back. Both wait here for the give-backs
//! over their range.
//!
//! The list has its own lock, held only inside the calls below: a give-back ends ([`pn_mem_pend_done`]) with no other lock
//! held, so a waiter may hold any lock the give-back does not take. No fault or signal handler comes here.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

struct Pending {
    ranges: Mutex<Vec<(u64, u64)>>,
    ended: Condvar,
}

fn over(ranges: &[(u64, u64)], lo: u64, hi: u64) -> bool {
    ranges.iter().any(|r| r.0 < hi && lo < r.1)
}

impl Pending {
    const fn new() -> Self {
        Self {
            ranges: Mutex::new(Vec::new()),
            ended: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<(u64, u64)>> {
        self.ranges.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn busy(&self, lo: u64, hi: u64) -> bool {
        over(&self.lock(), lo, hi)
    }

    fn add(&self, lo: u64, hi: u64) -> bool {
        let mut ranges = self.lock();
        let room = ranges.try_reserve(1).is_ok();
        if room {
            ranges.push((lo, hi));
        }
        room
    }

    fn done(&self, lo: u64, hi: u64) {
        let mut ranges = self.lock();
        if let Some(i) = ranges.iter().position(|&r| r == (lo, hi)) {
            ranges.swap_remove(i);
        }
        self.ended.notify_all();
    }

    fn wait(&self, lo: u64, hi: u64) {
        let ended = self.ended.wait_while(self.lock(), |r| over(r, lo, hi));
        drop(ended.unwrap_or_else(PoisonError::into_inner));
    }
}

static PENDING: Pending = Pending::new();

/// Whether a give-back over some byte of `[lo, hi)` has not ended.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pend_busy(lo: u64, hi: u64) -> bool {
    PENDING.busy(lo, hi)
}

/// `[lo, hi)` is being given back (the segment left the table). The caller holds `g_pl`: a range becomes pending only under
/// it. False: no memory for the entry, nobody will wait for this give-back.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pend_add(lo: u64, hi: u64) -> bool {
    PENDING.add(lo, hi)
}

/// The give-back of `[lo, hi)` ended: its waiters go on.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pend_done(lo: u64, hi: u64) {
    PENDING.done(lo, hi);
}

/// Returns once no give-back over `[lo, hi)` is left. The caller holds no lock a give-back takes (`vka_mem.c`: not `g_pl`,
/// not `g_rw`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pend_wait(lo: u64, hi: u64) {
    PENDING.wait(lo, hi);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn a_range_is_busy_until_every_give_back_over_it_ended() {
        let p = Pending::new();
        assert!(!p.busy(0, u64::MAX));
        // A pool's own entry and its segment's (gpb_pool_del's job, detach), and the same range twice.
        assert!(p.add(0x1000, 0x5000) && p.add(0x2000, 0x3000) && p.add(0x2000, 0x3000));
        assert!(p.busy(0x4fff, 0x9000) && p.busy(0, 0x1001));
        assert!(!p.busy(0x5000, 0x9000) && !p.busy(0, 0x1000));
        p.done(0x1000, 0x5000);
        p.done(0x2000, 0x2fff);
        p.done(0x2000, 0x3000);
        assert!(p.busy(0x2000, 0x3000));
        p.done(0x2000, 0x3000);
        assert!(!p.busy(0, u64::MAX));
        p.wait(0, u64::MAX);
    }

    /// #1334. Thread F finalizes a pool (`gpb_pool_del`): its segment leaves the table under `g_pl`, which is dropped, and
    /// `unplace` reads the range's pages; at its end `holes_gone` takes `g_pl` again. The other thread is the game's
    /// UnmapPhysicalMemory (`vka_mem_release`): it finds no segment, and then the host makes the range inaccessible. F
    /// starts to read only once the release is under way, and gives it 100 ms to go wrong. Returns whether F read a range
    /// the host had already taken (the crash).
    fn release_during_a_give_back(waits: bool) -> bool {
        const LO: u64 = 0x4000_0000;
        const HI: u64 = 0x4000_4000;
        let shared = Arc::new((Pending::new(), Mutex::new(()), AtomicBool::new(true)));
        let (detached, is_detached) = mpsc::channel();
        let (releasing, is_releasing) = mpsc::channel();
        let (read, was_read) = mpsc::channel();

        let s = Arc::clone(&shared);
        let finalize = thread::spawn(move || {
            let (pending, g_pl, accessible) = &*s;
            {
                let _g = g_pl.lock().unwrap();
                assert!(pending.add(LO, HI));
            }
            detached.send(()).unwrap();
            is_releasing.recv().unwrap();
            thread::sleep(Duration::from_millis(100));
            read.send(accessible.load(SeqCst)).unwrap();
            drop(g_pl.lock().unwrap());
            pending.done(LO, HI);
        });
        let s = Arc::clone(&shared);
        let (released, is_released) = mpsc::channel();
        let release = thread::spawn(move || {
            let (pending, g_pl, accessible) = &*s;
            is_detached.recv().unwrap();
            let mut g = g_pl.lock().unwrap();
            releasing.send(()).unwrap();
            while waits && pending.busy(LO, HI) {
                drop(g);
                pending.wait(LO, HI);
                g = g_pl.lock().unwrap();
            }
            drop(g);
            accessible.store(false, SeqCst);
            released.send(()).unwrap();
        });
        let readable = was_read.recv_timeout(Duration::from_secs(10)).unwrap();
        // A wait that never ends fails here: the joins would hang.
        is_released.recv_timeout(Duration::from_secs(10)).unwrap();
        finalize.join().unwrap();
        release.join().unwrap();
        assert!(!shared.0.busy(LO, HI));
        !readable
    }

    #[test]
    fn a_release_waits_for_the_give_back_over_its_range() {
        // The old order must crash, or the staging no longer shows the race.
        assert!(release_during_a_give_back(false));
        assert!(!release_during_a_give_back(true));
    }

    #[test]
    fn a_waiter_sleeps_through_the_end_of_other_give_backs() {
        let p = Arc::new(Pending::new());
        assert!(p.add(0x1000, 0x2000) && p.add(0x8000, 0x9000));
        let (woke, is_awake) = mpsc::channel();
        let q = Arc::clone(&p);
        let waiter = thread::spawn(move || {
            q.wait(0x1800, 0x4000);
            woke.send(()).unwrap();
        });
        p.done(0x8000, 0x9000);
        assert!(is_awake.recv_timeout(Duration::from_millis(50)).is_err());
        p.done(0x1000, 0x2000);
        is_awake.recv_timeout(Duration::from_secs(10)).unwrap();
        waiter.join().unwrap();
    }
}
