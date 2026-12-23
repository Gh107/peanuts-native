// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the CPU does for a submission once the GPU has done it ([`PnVkbEffect`]), from its commit to its fence.
//!
//! A commit without a timeline signal keeps its effects here, in the order they were recorded. They go with the first
//! signal that covers its fence, so they land only after their GPU work.
//!
//! Render conditions the CPU decides look up the last report to an address here ([`pn_vkb_rc_find`]).

use crate::diag::PnVkbEffect;
use std::collections::HashMap;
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

/// The last report recorded to an address: its submission by number, and what it writes (`RCK_*` in `vka_exec.c`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbRcEntry {
    pub sub: u64,
    pub kind: u32,
}

/// Addresses kept at most: a condition on a report at one past them reads memory.
const REPORTS: usize = 1 << 20;

static REPORTED: Mutex<Option<HashMap<u64, PnVkbRcEntry>>> = Mutex::new(None);

fn reported<T>(f: impl FnOnce(&mut HashMap<u64, PnVkbRcEntry>) -> T) -> T {
    let mut map = REPORTED.lock().unwrap_or_else(PoisonError::into_inner);
    f(map.get_or_insert_default())
}

/// A report to `addr` is recorded in submission `sub`. False: too many addresses, it is not followed.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_rc_note(addr: u64, sub: u64, kind: u32) -> bool {
    addr == 0
        || reported(|map| {
            let room = map.len() < REPORTS || map.contains_key(&addr);
            if room {
                map.insert(addr, PnVkbRcEntry { sub, kind });
            }
            room
        })
}

/// The fences of the latest submissions by number, as (number, fence).
static FENCES: Mutex<[(u64, u64); 64]> = Mutex::new([(0, 0); 64]);

/// Submission `sub` got its `fence`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_rc_fence(sub: u64, fence: u64) {
    let mut fences = FENCES.lock().unwrap_or_else(PoisonError::into_inner);
    fences[sub as usize % 64] = (sub, fence);
}

/// Whether submission `sub` has completed, with `done` the last fence that has: its reports are in memory. One that is 64 or
/// more submissions old has, for the replay reuses its few slots only then.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_rc_done(sub: u64, done: u64) -> bool {
    let fences = FENCES.lock().unwrap_or_else(PoisonError::into_inner);
    let (number, fence) = fences[sub as usize % 64];
    number != sub || fence <= done
}

/// The last report to `addr`; false: none is known.
///
/// # Safety
///
/// `out` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_rc_find(addr: u64, out: *mut PnVkbRcEntry) -> bool {
    let found = reported(|map| map.get(&addr).copied());
    if let Some(e) = found {
        // SAFETY: as documented.
        unsafe { *out = e };
    }
    found.is_some()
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

    #[test]
    fn the_last_report_to_an_address_decides_a_condition() {
        let find = |addr| {
            let mut e = PnVkbRcEntry::default();
            // SAFETY: a result of its own.
            unsafe { pn_vkb_rc_find(addr, &mut e) }.then_some((e.sub, e.kind))
        };
        assert!(pn_vkb_rc_note(0, 1, 1));
        assert_eq!((find(0), find(0x10)), (None, None));
        assert!(pn_vkb_rc_note(0x10, 1, 1) && pn_vkb_rc_note(0x20, 1, 2));
        assert!(pn_vkb_rc_note(0x10, 2, 3));
        assert_eq!((find(0x10), find(0x20)), (Some((2, 3)), Some((1, 2))));
    }

    #[test]
    fn a_submissions_reports_are_there_once_its_fence_is() {
        pn_vkb_rc_fence(5, 100);
        assert!(!pn_vkb_rc_done(5, 99) && pn_vkb_rc_done(5, 100));
        pn_vkb_rc_fence(5 + 64, 200);
        assert!(pn_vkb_rc_done(5, 0), "long done");
        assert!(!pn_vkb_rc_done(69, 199));
    }
}
