// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Whether a guest thread's run of yields is a wait or a loop that makes progress (engine/host/hle_thread.c `thr_yield`).
//!
//! A yield is known by the caller's callee-saved registers. A poll comes back to the registers of an earlier yield,
//! while a loop that yields between steps of work moves its counters. A poll may yield at more than one place, so the
//! last few different register sets are kept, not only the last two: a loop over three yields otherwise pushes each
//! one out before it comes round again, and spins a core without ever backing off. Two yields: Hades' NetworkPollThread
//! (main+0x27aaa0) yields between its passes (w23 = 0) and once in each pass's wait for the nifm request (w23 = 2,000,
//! its retry count).

/// The different yields of one loop that are remembered.
pub const PN_YIELD_SITES: usize = 4;

/// The latest different yields of a thread's current run, the newest first. All zeroes is an empty one.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnYieldSites {
    pub sig: [u64; PN_YIELD_SITES],
    pub n: u32,
}

impl PnYieldSites {
    /// Notes the yield `sig` and returns whether the loop moved on: the yield follows another one (`same_run`: no
    /// other system call came between) and is none of the last `sites` different ones.
    pub fn moved(&mut self, same_run: bool, sig: u64, sites: u32) -> bool {
        let cap = (sites as usize).clamp(1, PN_YIELD_SITES);
        if !same_run {
            self.n = 0;
        }
        let n = (self.n as usize).min(cap);
        let known = self.sig[..n].iter().position(|&s| s == sig);
        let last = known.unwrap_or(n.min(cap - 1));
        self.sig.copy_within(..last, 1);
        self.sig[0] = sig;
        self.n = n.max(last + 1) as u32;
        same_run && known.is_none()
    }
}

/// [`PnYieldSites::moved`] for the C host.
///
/// # Safety
///
/// `run` must be null or point to a `PnYieldSites` that only the calling thread uses.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_yield_moved(
    run: *mut PnYieldSites,
    same_run: bool,
    sig: u64,
    sites: u32,
) -> bool {
    // SAFETY: the caller's contract above.
    unsafe { run.as_mut() }.is_some_and(|r| r.moved(same_run, sig, sites))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many of `rounds` passes over `ring` count as progress, after the first pass.
    fn moves(ring: &[u64], sites: u32) -> usize {
        let mut run = PnYieldSites::default();
        assert!(!run.moved(false, ring[0], sites));
        for &s in &ring[1..] {
            run.moved(true, s, sites);
        }
        (0..100)
            .flat_map(|_| ring)
            .filter(|&&s| run.moved(true, s, sites))
            .count()
    }

    #[test]
    fn a_poll_over_up_to_four_yields_is_a_wait() {
        for ring in [
            &[1][..],
            &[1, 2],
            &[1, 1, 2],
            &[1, 2, 3],
            &[1, 2, 1, 3],
            &[1, 2, 3, 4],
        ] {
            assert_eq!(moves(ring, 4), 0, "{ring:?}");
        }
        assert_eq!(moves(&[1, 2, 3, 4, 5], 4), 500);
    }

    #[test]
    fn two_sites_match_the_c_rule_where_yields_differ() {
        // the C rule compared with the last two yields; it also counted 1, 1, 2 as progress, as it kept equal ones
        for ring in [&[1][..], &[1, 2], &[1, 2, 3], &[1, 2, 3, 4]] {
            let (mut a, mut b) = (0, 0);
            let mut run = PnYieldSites::default();
            for (i, &s) in ring.iter().cycle().take(200).enumerate() {
                let c = i > 0 && a != s && b != s;
                assert_eq!(run.moved(i > 0, s, 2), c, "{ring:?} at {i}");
                (b, a) = (a, s);
            }
        }
    }

    #[test]
    fn work_between_yields_is_progress() {
        let mut run = PnYieldSites::default();
        assert!(!run.moved(false, 0, 4));
        assert!((1..5000).all(|i| run.moved(true, i, 4)));
    }

    #[test]
    fn another_system_call_starts_a_new_run() {
        let mut run = PnYieldSites::default();
        run.moved(false, 1, 4);
        run.moved(true, 2, 4);
        assert!(!run.moved(false, 3, 4));
        assert!(run.moved(true, 1, 4), "the earlier run is forgotten");
    }
}
