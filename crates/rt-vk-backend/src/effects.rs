// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the CPU does for a submission once the GPU has done it ([`PnVkbEffect`]), from its commit to its fence.
//!
//! A commit without a timeline signal keeps its effects here, in the order they were recorded. They go with the first
//! signal that covers its fence, so they land only after their GPU work.

use crate::diag::PnVkbEffect;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Commits that may wait for a signal; the queue scheduler keeps it to fewer (`vka_qsched.h` `QS_DEFER_MAX`).
const COMMITS: usize = 64;

struct Kept {
    fence: u64,
    effects: Vec<PnVkbEffect>,
}

static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

fn kept() -> MutexGuard<'static, Vec<Kept>> {
    KEPT.lock().unwrap_or_else(PoisonError::into_inner)
}

fn keep(kept: &mut Vec<Kept>, fence: u64, effects: &[PnVkbEffect]) -> bool {
    if effects.is_empty() {
        return true;
    }
    let room = kept.len() < COMMITS;
    if room {
        let effects = effects.to_vec();
        kept.push(Kept { fence, effects });
    }
    room
}

fn due(kept: &[Kept], signal: u64) -> usize {
    let covered = kept.iter().filter(|k| k.fence <= signal);
    covered.map(|k| k.effects.len()).sum()
}

fn take(kept: &mut Vec<Kept>, signal: u64) -> Vec<PnVkbEffect> {
    let mut all = Vec::with_capacity(due(kept, signal));
    kept.retain(|k| {
        let covered = k.fence <= signal;
        if covered {
            all.extend_from_slice(&k.effects);
        }
        !covered
    });
    all
}

/// The commit with `fence` signals nothing: its effects wait. False: no room, they are lost.
///
/// # Safety
///
/// `effects` holds `count` of them; it may be null when there are none.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_carry_keep(
    fence: u64,
    effects: *const PnVkbEffect,
    count: usize,
) -> bool {
    if effects.is_null() {
        return true;
    }
    // SAFETY: as documented.
    keep(&mut kept(), fence, unsafe {
        std::slice::from_raw_parts(effects, count)
    })
}

/// How many effects wait for a signal of `signal`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_carry_due(signal: u64) -> usize {
    due(&kept(), signal)
}

/// Writes the effects that wait for `signal` to `out`, the oldest commit's first, and forgets them.
///
/// # Safety
///
/// `out` has room for as many as [`pn_vkb_carry_due`] just said.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_carry_take(signal: u64, out: *mut PnVkbEffect) {
    let all = take(&mut kept(), signal);
    if !out.is_null() {
        // SAFETY: as documented.
        unsafe { std::ptr::copy_nonoverlapping(all.as_ptr(), out, all.len()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn effects(values: &[u32]) -> Vec<PnVkbEffect> {
        let one = |v: &u32| PnVkbEffect {
            v: *v,
            ..PnVkbEffect::default()
        };
        values.iter().map(one).collect()
    }

    #[test]
    fn effects_go_with_the_first_signal_that_covers_them_in_order() {
        let mut k = Vec::new();
        assert!(keep(&mut k, 1, &effects(&[1, 2])));
        assert!(keep(&mut k, 2, &[]), "an empty one takes no room");
        assert!(keep(&mut k, 3, &effects(&[3])));
        assert!(keep(&mut k, 5, &effects(&[4])));
        assert_eq!((k.len(), due(&k, 0), due(&k, 4)), (3, 0, 3));
        let values = |e: Vec<PnVkbEffect>| e.iter().map(|e| e.v).collect::<Vec<_>>();
        assert_eq!(values(take(&mut k, 4)), [1, 2, 3]);
        assert_eq!(values(take(&mut k, 4)), [0; 0]);
        assert_eq!(values(take(&mut k, 5)), [4]);
    }

    #[test]
    fn more_than_the_scheduler_ever_defers_is_refused() {
        let mut k = Vec::new();
        for fence in 0..COMMITS as u64 {
            assert!(keep(&mut k, fence, &effects(&[0])));
        }
        assert!(!keep(&mut k, 99, &effects(&[0])));
        assert_eq!(due(&k, 99), COMMITS);
    }
}
