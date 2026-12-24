// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The frame rate the window is given (`ANativeWindow_setFrameRate`) and the panel's refresh period as the driver reads it.
//!
//! A 60 fps game on a 120 Hz panel lets the system pick 60 Hz, or keep 120 Hz and show each frame twice; display timing holds
//! each image for its period either way. The window's rate is the highest the game used within `DM_VK_FRAME_RATE_HOLD` ms: up at
//! once, down only when the lower rate has held that long. Donkey Kong Bananza's controller switches its interval between 1 and 2
//! every few seconds on the phone; following each switch sent an LTPO panel to 30 Hz and back, 24 to 46 times in three minutes, and
//! the first frames at 60 after each were shown at 30 Hz until the panel came back up. With the panel held at 60 Hz a 30 fps
//! stretch is shown by display timing, each image for two refreshes.

use crate::panel::pn_sched_panel_same_mode;

/// After a new window rate the refresh period is read at every 30th present, 300 presents long.
const READ_EVERY: u32 = 30;
const READ_FOR: u32 = 300;
/// While frame generation runs it is read on: the panel may change by itself (LTPO, heat).
const READ_EVERY_LATER: u32 = 240;

/// Belongs to the present thread. All zero at the start.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnWindowRate {
    /// The panel's refresh period in ns, 0 = not known.
    pub refresh: u64,
    /// The rate the window was given last, 0 = none yet.
    pub fps: i32,
    /// Presents since the panel may have changed its rate, 0 = settled.
    pub reads: u32,
    /// The highest rate within the hold, and when the game last ran at it.
    top: i32,
    top_at: u64,
    later: u32,
}

impl PnWindowRate {
    /// The rate to give the window for a game frame that is shown for `period` seconds, None = it has that rate.
    pub fn vote(&mut self, period: f64, hold_ms: u32, now: u64) -> Option<i32> {
        if period <= 0.0 {
            return None;
        }
        let fps = (1.0 / period + 0.5) as i32;
        if !(10..=240).contains(&fps) {
            return None;
        }
        let hold = u64::from(hold_ms) * 1_000_000;
        if fps >= self.top || hold == 0 || now.wrapping_sub(self.top_at) > hold {
            self.top = fps;
            self.top_at = now;
        }
        if self.top == self.fps {
            return None;
        }
        self.fps = self.top;
        self.reads = 1;
        Some(self.top)
    }

    /// Whether the driver is asked for the refresh period at this present.
    pub fn read_due(&mut self, frame_generation: bool) -> bool {
        if self.reads != 0 {
            self.reads += 1;
            return self.reads % READ_EVERY == 0;
        }
        if !frame_generation {
            return false;
        }
        self.later = self.later.wrapping_add(1);
        self.later % READ_EVERY_LATER == 0
    }

    /// What the driver answered, 0 = nothing. true = another panel mode: the chain of desired times starts anew. A reading of the
    /// same mode is the same refresh, the driver's estimate drifts by 0.01 to 0.02 Hz.
    pub fn read(&mut self, refresh: u64) -> bool {
        let mut changed = false;
        if refresh != 0 && refresh != self.refresh {
            changed = pn_sched_panel_same_mode(self.refresh, refresh) == 0;
            self.refresh = refresh;
        }
        if self.reads > READ_FOR {
            self.reads = 0;
        }
        changed
    }
}

/// [`PnWindowRate::vote`]; 0 = the window has that rate.
///
/// # Safety
///
/// `rate` is null or points to the present thread's own.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_window_rate(
    rate: *mut PnWindowRate,
    period: f64,
    hold_ms: u32,
    now: u64,
) -> i32 {
    // SAFETY: as documented.
    unsafe { rate.as_mut() }
        .and_then(|r| r.vote(period, hold_ms, now))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    #[test]
    fn up_at_once_and_down_after_the_hold() {
        let mut r = PnWindowRate::default();
        assert_eq!(r.vote(1.0 / 30.0, 5000, 10_000 * MS), Some(30));
        assert_eq!(r.vote(1.0 / 60.0, 5000, 10_010 * MS), Some(60));
        assert_eq!(r.vote(1.0 / 30.0, 5000, 15_010 * MS), None);
        assert_eq!(r.vote(1.0 / 30.0, 5000, 15_011 * MS), Some(30));
        assert_eq!(r.reads, 1);
    }

    #[test]
    fn no_hold_follows_every_change() {
        let mut r = PnWindowRate::default();
        for fps in [60, 30, 60, 20] {
            assert_eq!(r.vote(1.0 / f64::from(fps), 0, 1), Some(fps));
        }
    }

    #[test]
    fn rates_no_panel_has_are_not_given() {
        let mut r = PnWindowRate::default();
        for period in [0.0, -1.0, 1.0, 1.0 / 9.4, 1.0 / 300.0, f64::NAN, 1e-300] {
            assert_eq!(r.vote(period, 5000, 1), None, "{period}");
        }
        assert_eq!(r, PnWindowRate::default());
    }

    #[test]
    fn the_period_is_read_until_the_panel_has_settled() {
        let mut r = PnWindowRate {
            refresh: 16_666_667,
            reads: 1,
            ..Default::default()
        };
        let mut at = vec![];
        for present in 2..1000 {
            if r.read_due(false) {
                at.push(present);
                assert!(!r.read(16_670_000));
            }
        }
        assert_eq!(at, (1..=11).map(|n| n * 30).collect::<Vec<_>>());
        assert_eq!((r.reads, r.refresh), (0, 16_670_000));
        assert_eq!((0..960).filter(|_| r.read_due(true)).count(), 4);
        assert!(r.read(8_333_333));
        assert!(!r.read(0));
        assert_eq!(r.refresh, 8_333_333);
    }
}
