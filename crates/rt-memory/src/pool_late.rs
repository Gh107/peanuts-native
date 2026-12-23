// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Asks for placed memory that could not be answered at once (`vka_mem.c` `pool_need`), to be asked again.
//!
//! Two kinds. The replay thread met a range that another thread is giving back: that thread waits for the GPU, maybe for the
//! very submission the replay thread is recording, so the replay thread cannot wait for it. Or there was no memory. The replay
//! thread asks both again when a submission begins, those of the second kind less and less often while they fail.

use rt_config::log::log;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

/// Asks kept. One more is dropped; it comes again with the next draw that needs it, as most do.
const MOST: usize = 64;
/// The longest an ask that finds no memory is left alone, in submissions, as a power of two.
const PATIENCE: u32 = 10;

/// An ask for `[lo, hi)`; `join`: in one piece.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnLateAsk {
    pub lo: u64,
    pub hi: u64,
    pub join: bool,
}

struct LateAsks {
    /// With whether it waits for a give-back.
    asks: Vec<(PnLateAsk, bool)>,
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

    fn push(&mut self, ask: PnLateAsk, given_back: bool) {
        let same = |(a, _): &&mut (PnLateAsk, bool)| (a.lo, a.hi) == (ask.lo, ask.hi);
        if let Some((old, waits)) = self.asks.iter_mut().find(same) {
            old.join |= ask.join;
            *waits = given_back;
        } else if self.asks.len() < MOST {
            self.asks.push((ask, given_back));
        }
    }

    fn blocked(&self) -> bool {
        self.asks.iter().any(|a| a.1)
    }

    /// A submission begins: the asks to repeat now go to `out`, the oldest first; how many.
    fn due(&mut self, out: &mut [PnLateAsk]) -> usize {
        let no_memory = self.asks.iter().any(|a| !a.1);
        if !no_memory {
            (self.failed, self.wait) = (0, 0);
        }
        let all = self.wait == 0;
        self.wait = self.wait.saturating_sub(1);
        let mut n = 0;
        self.asks.retain(|&(ask, given_back)| {
            let now = (all || given_back) && n < out.len();
            if now {
                out[n] = ask;
                n += 1;
            }
            !now
        });
        if all && no_memory {
            self.failed = (self.failed + 1).min(PATIENCE);
            self.wait = (1 << self.failed) - 1;
        }
        n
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

/// `[lo, hi)` is not placed, or not all of it: it is asked for again later. `given_back`: because another thread is giving
/// memory back there; else there was no memory.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_late_push(lo: u64, hi: u64, join: bool, given_back: bool) {
    static SAID: Mutex<u32> = Mutex::new(0);
    let Ok(mut asks) = ASKS.lock() else { return };
    asks.push(PnLateAsk { lo, hi, join }, given_back);
    changed(&asks);
    drop(asks);
    let Ok(mut said) = SAID.lock() else { return };
    if given_back && *said < 8 {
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

/// A submission begins: up to `n` asks to repeat now, into `out`; how many. They are no longer kept.
///
/// # Safety
/// `out` must have room for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_late_due(out: *mut PnLateAsk, n: usize) -> usize {
    if !ANY.load(Ordering::Acquire) || out.is_null() {
        return 0;
    }
    let Ok(mut asks) = ASKS.lock() else { return 0 };
    // SAFETY: the caller's contract.
    let due = asks.due(unsafe { std::slice::from_raw_parts_mut(out, n) });
    changed(&asks);
    due
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(lo: u64) -> PnLateAsk {
        PnLateAsk {
            lo,
            hi: lo + 0x1000,
            join: false,
        }
    }

    #[test]
    fn what_waits_for_a_give_back_is_due_at_every_submission() {
        let mut asks = LateAsks::new();
        let mut out = [PnLateAsk::default(); 2];
        assert_eq!(asks.due(&mut out), 0);
        for lo in [0x3000, 0x1000, 0x2000] {
            asks.push(ask(lo), true);
        }
        asks.push(
            PnLateAsk {
                join: true,
                ..ask(0x3000)
            },
            true,
        );
        assert!(asks.blocked());
        assert_eq!(
            (asks.due(&mut out), out[0].lo, out[0].join),
            (2, 0x3000, true)
        );
        assert_eq!((asks.due(&mut out), out[0].lo), (1, 0x2000));
        assert!(!asks.blocked());
        for i in 0..100 {
            asks.push(ask(i << 12), true);
        }
        assert_eq!(asks.asks.len(), MOST);
    }

    #[test]
    fn what_found_no_memory_waits_longer_each_time() {
        let mut asks = LateAsks::new();
        let mut out = [PnLateAsk::default(); 4];
        asks.push(ask(0), false);
        let mut rounds = Vec::new();
        for submission in 0..5000 {
            asks.push(ask(0x1000), true);
            let n = asks.due(&mut out);
            assert_eq!(out[n - 1], ask(0x1000), "the other kind does not wait");
            if n == 2 {
                rounds.push(submission);
                asks.push(ask(0), false);
            }
        }
        assert_eq!(rounds[..5], [0, 2, 6, 14, 30]);
        let last = rounds.len() - 1;
        assert_eq!(rounds[last] - rounds[last - 1], 1 << PATIENCE);
        // Once there was memory it begins anew.
        asks.asks.clear();
        asks.due(&mut out);
        asks.push(ask(0), false);
        assert_eq!(asks.due(&mut out), 1);
    }
}
