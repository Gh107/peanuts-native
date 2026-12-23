// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Asks for placed memory that could not be answered at once (`vka_mem.c` `pool_need`), to be asked again.
//!
//! Two kinds. The replay thread met a range that another thread is giving back: that thread waits for the GPU, maybe for the
//! very submission the replay thread is recording, so the replay thread cannot wait for it. Or there was no memory. The replay
//! thread asks both again when a submission begins, those of the second kind less and less often while they fail. Nobody
//! else tries a pool that found no memory: each try is an allocation that fails, and the game asks for a pool's addresses
//! many times.

use rt_config::log::log;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

/// Asks kept that wait for a give-back; one more takes the place of the oldest. They are the replay thread's, whose next draw
/// there asks again. The others are all kept, as the game may ask only once: one for each pool, or for each piece of one that is
/// placed by parts.
const MOST: usize = 64;
/// Asks repeated at one submission.
const ROUND: usize = 16;
/// The longest an ask that finds no memory is left alone, in submissions, as a power of two.
const PATIENCE: u32 = 10;

/// Why an ask is put off.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnLateWhy {
    /// Another thread is giving memory back there.
    GiveBack = 0,
    /// It found no memory.
    NoMemory = 1,
    /// Its pool found none before, so it was not tried.
    PoolWaits = 2,
}

/// An ask for `[lo, hi)`; `join`: in one piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ask {
    lo: u64,
    hi: u64,
    join: bool,
    give_back: bool,
}

struct LateAsks {
    asks: Vec<Ask>,
    /// Rounds in a row that found no memory, and the submissions left until the next one.
    failed: u32,
    wait: u32,
}

impl LateAsks {
    const fn new() -> Self {
        Self {
            asks: Vec::new(),
            failed: 0,
            wait: 0,
        }
    }

    fn push(&mut self, lo: u64, hi: u64, join: bool, why: PnLateWhy) {
        let give_back = why == PnLateWhy::GiveBack;
        // Those of one round lengthen the wait once.
        if why == PnLateWhy::NoMemory && self.wait == 0 {
            self.failed = (self.failed + 1).min(PATIENCE);
            self.wait = (1 << self.failed) - 1;
        }
        if let Some(old) = self.asks.iter_mut().find(|a| (a.lo, a.hi) == (lo, hi)) {
            (old.join, old.give_back) = (old.join | join, give_back);
            return;
        }
        if give_back && self.asks.iter().filter(|a| a.give_back).count() == MOST {
            let oldest = self.asks.iter().position(|a| a.give_back);
            oldest.map(|i| self.asks.remove(i));
        }
        self.asks.push(Ask {
            lo,
            hi,
            join,
            give_back,
        });
    }

    fn blocked(&self) -> bool {
        self.asks.iter().any(|a| a.give_back)
    }

    /// A submission begins: the asks to repeat now, the oldest first.
    fn due(&mut self) -> Vec<Ask> {
        let all = self.wait == 0;
        self.wait = self.wait.saturating_sub(1);
        let mut due = Vec::new();
        self.asks.retain(|&ask| {
            let now = (all || ask.give_back) && due.len() < ROUND;
            if now {
                due.push(ask);
            }
            !now
        });
        due
    }
}

/// Repeats what is due. The wait begins anew once a round of all asks found memory, or none is left.
fn round(asks: &Mutex<LateAsks>, mut ask: impl FnMut(Ask)) {
    let Ok(mut held) = asks.lock() else { return };
    let all = held.wait == 0;
    let due = held.due();
    changed(&held);
    drop(held);
    due.into_iter().for_each(&mut ask);
    let Ok(mut held) = asks.lock() else { return };
    if all && held.wait == 0 || held.asks.is_empty() {
        (held.failed, held.wait) = (0, 0);
    }
}

static ASKS: Mutex<LateAsks> = Mutex::new(LateAsks::new());
/// Whether there are any, and whether one waits for a give-back.
static ANY: AtomicBool = AtomicBool::new(false);
static BLOCKED: AtomicBool = AtomicBool::new(false);

fn changed(asks: &MutexGuard<LateAsks>) {
    ANY.store(!asks.asks.is_empty(), Ordering::Release);
    BLOCKED.store(asks.blocked(), Ordering::Release);
}

/// `[lo, hi)` is not placed, or not all of it: it is asked for again later.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_late_push(lo: u64, hi: u64, join: bool, why: PnLateWhy) {
    static SAID: Mutex<u32> = Mutex::new(0);
    let Ok(mut asks) = ASKS.lock() else { return };
    asks.push(lo, hi, join, why);
    changed(&asks);
    drop(asks);
    let Ok(mut said) = SAID.lock() else { return };
    if why == PnLateWhy::GiveBack && *said < 8 {
        *said += 1;
        log(format_args!(
            "[vk] pool memory {lo:#x}+{:#x}: another thread is giving memory back there, so the replay thread asks for it again at its next submission",
            hi - lo
        ));
    }
}

/// Whether an ask waits for a give-back.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_late_blocked() -> bool {
    BLOCKED.load(Ordering::Acquire)
}

/// Whether an ask that waits for a give-back is for a byte of `[lo, hi)`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_late_over(lo: u64, hi: u64) -> bool {
    pn_mem_late_blocked()
        && ASKS.lock().is_ok_and(|asks| {
            let mut asks = asks.asks.iter();
            asks.any(|a| a.give_back && a.lo < hi && lo < a.hi)
        })
}

/// A submission begins: `ask` (`pool_need`) is called for what is due now. It may put it off again.
///
/// # Safety
/// `ask` must be callable by this thread with any range that was put off.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_late_round(
    ask: unsafe extern "C" fn(addr: *const c_void, len: u64, why: *const c_char, join: c_int),
) {
    const WHY: &CStr = c"an ask put off";
    if !ANY.load(Ordering::Acquire) {
        return;
    }
    round(&ASKS, |a| {
        let at = std::ptr::with_exposed_provenance(a.lo as usize);
        // SAFETY: the caller's contract.
        unsafe { ask(at, a.hi - a.lo, WHY.as_ptr(), a.join.into()) };
    });
}

#[cfg(test)]
mod tests {
    use super::PnLateWhy::{GiveBack, NoMemory, PoolWaits};
    use super::*;

    fn push(asks: &mut LateAsks, lo: u64, why: PnLateWhy) {
        asks.push(lo, lo + 0x1000, false, why);
    }

    #[test]
    fn what_waits_for_a_give_back_is_due_at_every_submission() {
        let mut asks = LateAsks::new();
        assert!(asks.due().is_empty());
        for lo in [0x3000, 0x1000, 0x2000] {
            push(&mut asks, lo, GiveBack);
        }
        asks.push(0x3000, 0x4000, true, GiveBack);
        assert!(asks.blocked());
        let due = asks.due();
        assert_eq!((due.len(), due[0].lo, due[0].join), (3, 0x3000, true));
        assert!(!asks.blocked());
    }

    #[test]
    fn a_game_s_ask_is_never_dropped() {
        let mut asks = LateAsks::new();
        for i in 0..100 {
            push(&mut asks, i << 12, NoMemory);
        }
        for i in 100..200 {
            push(&mut asks, i << 12, GiveBack);
        }
        let (given, others): (Vec<&Ask>, Vec<&Ask>) = asks.asks.iter().partition(|a| a.give_back);
        assert_eq!((given.len(), others.len()), (MOST, 100));
        assert_eq!(
            given[0].lo,
            (200 - MOST as u64) << 12,
            "the oldest have gone"
        );
    }

    /// The asks that `rounds` rounds repeat, by round; those that `fails` are put off again.
    fn rounds(asks: &Mutex<LateAsks>, rounds: usize, fails: impl Fn(u64) -> bool) -> Vec<Vec<u64>> {
        let one = |_| {
            let mut repeated = Vec::new();
            round(asks, |a| {
                repeated.push(a.lo);
                if fails(a.lo) {
                    let why = if a.give_back { GiveBack } else { NoMemory };
                    push(&mut asks.lock().unwrap(), a.lo, why);
                }
            });
            repeated
        };
        (0..rounds).map(one).collect()
    }

    #[test]
    fn what_found_no_memory_waits_longer_each_time() {
        let asks = Mutex::new(LateAsks::new());
        for (lo, why) in [(0, NoMemory), (0x1000, GiveBack), (0x2000, PoolWaits)] {
            push(&mut asks.lock().unwrap(), lo, why);
        }
        let by_round = rounds(&asks, 5000, |_| true);
        assert!(
            by_round.iter().all(|r| r.contains(&0x1000)),
            "it does not wait"
        );
        let with = |lo| {
            let has = move |(i, r): (usize, &Vec<u64>)| r.contains(&lo).then_some(i);
            by_round
                .iter()
                .enumerate()
                .filter_map(has)
                .collect::<Vec<_>>()
        };
        assert_eq!(with(0)[..4], [1, 5, 13, 29]);
        assert_eq!(with(0), with(0x2000));
        let last: Vec<_> = with(0).into_iter().rev().take(2).collect();
        assert_eq!(last[0] - last[1], 1 << PATIENCE);
    }

    #[test]
    fn after_memory_was_found_a_failure_is_tried_again_soon() {
        for more in [0, 40] {
            let asks = Mutex::new(LateAsks::new());
            push(&mut asks.lock().unwrap(), 0, NoMemory);
            rounds(&asks, 300, |_| true);
            assert!(asks.lock().unwrap().failed > 5);
            for i in 1..=more {
                push(&mut asks.lock().unwrap(), i << 20, PoolWaits);
            }
            // The next round of all finds memory, whether or not it empties the list.
            while !rounds(&asks, 1, |_| false)[0].contains(&0) {}
            assert_eq!(asks.lock().unwrap().asks.is_empty(), more == 0);
            push(&mut asks.lock().unwrap(), 0, NoMemory);
            let held = asks.lock().unwrap();
            assert_eq!((held.failed, held.wait), (1, 1));
        }
    }
}
