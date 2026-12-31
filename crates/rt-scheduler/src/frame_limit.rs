// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rule is based on igawa6's C implementation in engine/host/fps_pace.h.
//! The host frame limiter's schedule (`rt-horizon host_os/fps_lock/limit.rs` `wait`): when a frame that came at `now` goes on, and the
//! deadline of the one after it. The rate, the panel's tick, the clock and the wait stay in C.
//!
//! A deadline more than a period ahead is the lead a longer period left: the cap raised from 30 to 45 or 60, or a 30 fps
//! movie over. It is cut to one period. Kept, it outran the frames for good: each frame moved it on a whole period and came
//! sooner than that, so no frame waited again and the cap was lost until a long stall.

/// Until when the frame at `now` waits (0: not at all), and the deadline of the next. `next`: this frame's deadline, 0 with
/// no schedule yet.
pub fn limit_next(next: u64, now: u64, period: u64) -> (u64, u64) {
    let next = next.min(now.saturating_add(period));
    if next > now {
        return (next, next + period);
    }
    // the phase is kept through a small lateness; a long frame starts a new schedule
    let on_phase = next != 0 && now - next < period / 2;
    (0, if on_phase { next } else { now } + period)
}

/// Until when the frame at `now` waits, 0 = not at all. `next` is its deadline (0: no schedule yet) and becomes the next
/// frame's, a `period` later. All in ns of one clock.
///
/// # Safety
/// `next` points to a writable `u64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_limit_next(next: *mut u64, now: u64, period: u64) -> u64 {
    // SAFETY: the caller's contract.
    let next = unsafe { &mut *next };
    let wake;
    (wake, *next) = limit_next(*next, now, period);
    wake
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;
    const START: u64 = 1000 * MS;
    const fn fps(rate: u64) -> u64 {
        1000 * MS / rate
    }

    /// A game on a clock of its own: each frame works, then waits as it is told.
    struct Game {
        now: u64,
        next: u64,
    }

    impl Game {
        fn new() -> Self {
            Self {
                now: START,
                next: 0,
            }
        }

        /// `frames` frames of `work` ns each; the mean time of one, in ns.
        fn run(&mut self, period: u64, work: u64, frames: u64) -> u64 {
            let start = self.now;
            for _ in 0..frames {
                self.now += work;
                let wake;
                (wake, self.next) = limit_next(self.next, self.now, period);
                assert!(wake == 0 || wake > self.now, "a wait into the past");
                assert!(wake <= self.now + period, "a wait of over a period");
                self.now = self.now.max(wake);
            }
            (self.now - start) / frames
        }
    }

    #[track_caller]
    fn holds(mean: u64, period: u64) {
        assert!(
            mean.abs_diff(period) * 100 < period,
            "{mean} ns a frame, not {period}"
        );
    }

    #[test]
    fn the_first_frame_starts_the_schedule_without_a_wait() {
        assert_eq!(limit_next(0, START, 10 * MS), (0, START + 10 * MS));
    }

    #[test]
    fn an_early_frame_waits_for_its_deadline() {
        let due = START + 3 * MS;
        assert_eq!(limit_next(due, START, 10 * MS), (due, due + 10 * MS));
        // a whole period ahead is not yet too far
        let due = START + 10 * MS;
        assert_eq!(limit_next(due, START, 10 * MS), (due, due + 10 * MS));
    }

    #[test]
    fn a_deadline_further_than_a_period_is_cut_to_one() {
        let due = START + 10 * MS;
        assert_eq!(limit_next(due + 1, START, 10 * MS), (due, due + 10 * MS));
        assert_eq!(limit_next(due * 9, START, 10 * MS), (due, due + 10 * MS));
    }

    #[test]
    fn a_little_late_keeps_the_phase_and_half_a_period_starts_over() {
        let period = 10 * MS;
        assert_eq!(limit_next(START, START, period), (0, START + period));
        let now = START + 5 * MS - 1;
        assert_eq!(limit_next(START, now, period), (0, START + period));
        let now = START + 5 * MS;
        assert_eq!(limit_next(START, now, period), (0, now + period));
    }

    /// Issue #887: a 45 fps cap after a 30 fps movie ran at 80 fps and more.
    #[test]
    fn a_raised_cap_holds_the_new_rate() {
        let mut game = Game::new();
        holds(game.run(fps(45), 8 * MS, 200), fps(45));
        for (from, to, work) in [(30, 45, 8), (60, 45, 5), (30, 60, 5), (30, 120, 2)] {
            game.run(fps(from), work * MS, 100);
            holds(game.run(fps(to), work * MS, 300), fps(to));
        }
    }

    #[test]
    fn a_lowered_cap_and_a_long_frame_hold_too() {
        let mut game = Game::new();
        game.run(fps(45), 100 * MS, 1);
        holds(game.run(fps(30), 8 * MS, 200), fps(30));
    }

    #[test]
    fn a_game_slower_than_the_cap_never_waits() {
        let mut game = Game::new();
        assert_eq!(game.run(fps(60), 40 * MS, 100), 40 * MS);
    }

    #[test]
    fn the_c_entry_gives_both() {
        let mut next = START + 3 * MS;
        // SAFETY: `next` is a live u64.
        let wake = unsafe { pn_sched_limit_next(&mut next, START, 10 * MS) };
        assert_eq!((wake, next), (START + 3 * MS, START + 13 * MS));
    }
}
