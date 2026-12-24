// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The frame rate "Auto": the highest rate the device holds, found by what it delivers.
//!
//! For a game whose speed does not follow its frame rate a steady 30 looks calmer than a rate that wanders between 45 and 55.
//! Which rates a device holds depends on the scene, the heat and the driver, so no list of devices can say it. The thresholds
//! come from logs of two devices, a Mali-G57 and an Adreno 740:
//!
//! - **The delivered rate tells, single frames do not.** Where 60 was held it was 59.2 or more in every five seconds, though
//!   one frame in twenty took up to 20.5 ms; where it was not, 55.0 at the most.
//! - **The GPU's time for a frame hardly depends on the rate**: 16.2 ms at 30 and 15.7 at 60 in one scene, 7 and 7 on the
//!   other device. So it says at 30 already that 60 cannot be held.
//!
//! Rates are 60 and those below it that hold every frame for a whole number of refreshes: 30 at 60 Hz, 40 and 30 at 120 Hz. Down
//! after ten seconds of play below 95 % of the rate, up only where the GPU's time leaves room, each failed try twice as far from
//! the next. Loading, films, heat, scenes the game itself holds at 30 and the first seconds are no play. A game that is only
//! right at its own rates stays at 60 (`Rate::present` says which that is).

use rt_config::log::log;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

const S: u64 = 1_000_000_000;
const MS: u64 = 1_000_000;
/// The play a look needs, and how long a stretch without a pause must be to count: loading comes in short ones.
const LOOK: u64 = 10 * S;
const STRETCH: u64 = 5 * S;
/// The game's start, and what follows a pause: caches fill, scenes fade in.
const START: u64 = 10 * S;
const SETTLE: u64 = 2 * S;
/// A longer frame is loading or a pause.
const PAUSE: u64 = 100 * MS;
/// A higher rate is tried this long after the last change, and up to `PATIENCE_MOST` when tries fail.
const PATIENCE: u64 = 30 * S;
const PATIENCE_MOST: u64 = 600 * S;
/// A rate held this long was right to try.
const PROVEN: u64 = 60 * S;
/// The share of the rate that must arrive, and the share of a frame the GPU may take, in percent.
const HELD: u64 = 95;
const ROOM: u64 = 85;
const HIGHEST: u32 = 60;
const LOWEST: u32 = 30;
const RATES: usize = 5;
/// GPU times are counted in steps of half a millisecond.
const STEP: u64 = MS / 2;
const STEPS: usize = 100;

/// The frame limit that means "Auto" (`DM_FPS_LIMIT=1`): no game is held to one frame a second.
pub const PN_FPS_LIMIT_AUTO: i32 = 1;

static ON: AtomicBool = AtomicBool::new(false);
/// Auto was left: its last rate may still stand where the rate is kept for the game.
static LEFT: AtomicBool = AtomicBool::new(false);
/// The main has a frame step or memory rows for its clock.
static CLOCKED: AtomicBool = AtomicBool::new(false);
static AUTO: Mutex<Auto> = Mutex::new(Auto::new());
/// [`Auto::rate`] for the threads that ask for the limit.
static RATE: AtomicU32 = AtomicU32::new(HIGHEST);

/// The rate that holds now.
pub(crate) fn rate() -> i32 {
    RATE.load(Relaxed) as i32
}

/// Frames, their time, and how many had which GPU time.
#[derive(Clone, Copy)]
struct Look {
    frames: u64,
    time: u64,
    gpu: [u16; STEPS],
}

const NOTHING: Look = Look {
    frames: 0,
    time: 0,
    gpu: [0; STEPS],
};

struct Auto {
    /// The rate that holds, 0 = none yet.
    rate: u32,
    /// The refresh rate the rates below belong to, and they: highest first, 0 = no more.
    panel: u32,
    rates: [u32; RATES],
    /// The last frame, and until when nothing counts.
    last: u64,
    quiet: u64,
    /// The play looked at, and what of it was there before this stretch began.
    look: Look,
    kept: Look,
    /// When the rate last went up, 0 = it did not, or that is settled.
    raised: u64,
    /// The last change, and how long a rate is kept before a higher one is tried.
    changed: u64,
    patience: u64,
}

/// The rates of a panel of `hz`, highest first. A panel that goes down with the game (LTPO) can go up with it again.
fn rates(mut hz: u32) -> [u32; RATES] {
    while (LOWEST / 2..HIGHEST * 3 / 4).contains(&hz) {
        hz *= 2;
    }
    let mut all = [0; RATES];
    all[0] = HIGHEST;
    let whole = (1..=8).map(|n| (hz + n / 2) / n);
    // a panel of 59 or 57 Hz has no second rate just below 60
    let fits = whole.filter(|r| (LOWEST..HIGHEST - 4).contains(r));
    for (to, rate) in all[1..].iter_mut().zip(fits) {
        *to = rate;
    }
    if all[1] == 0 {
        all[1] = LOWEST;
    }
    all
}

impl Auto {
    const fn new() -> Self {
        Self {
            rate: 0,
            panel: 0,
            rates: [0; RATES],
            last: 0,
            quiet: 0,
            look: NOTHING,
            kept: NOTHING,
            raised: 0,
            changed: 0,
            patience: PATIENCE,
        }
    }

    fn look_again(&mut self) {
        (self.look, self.kept) = (NOTHING, NOTHING);
    }

    fn change(&mut self, to: u32, now: u64) {
        (self.rate, self.changed) = (to, now);
        self.quiet = self.quiet.max(now + SETTLE);
        self.look_again();
    }

    /// What nine in ten of the look's frames took on the GPU at most. `None`: it was not measured.
    fn gpu_time(&self) -> Option<u64> {
        let all: u64 = self.look.gpu.iter().map(|&n| u64::from(n)).sum();
        let mut left = (all * 9).div_ceil(10);
        if all * 2 < self.look.frames {
            return None;
        }
        let at = self.look.gpu.iter().position(|&n| {
            left = left.saturating_sub(u64::from(n));
            left == 0
        })?;
        Some((at as u64 + 1) * STEP)
    }

    /// The frame limit for the next frame, after one that was handed over at `now`. `gpu`: the time of the last frame the GPU
    /// finished, 0 = not known. `refresh`: the display's refresh period, 0 = not known. `play`: no film, and neither heat nor the
    /// game itself holds another rate.
    fn frame(&mut self, now: u64, gpu: u64, refresh: u64, play: bool) -> u32 {
        let hz = (S + refresh / 2).checked_div(refresh).unwrap_or(60) as u32;
        if self.rate == 0 || hz.abs_diff(self.panel) > 3 {
            if self.rate == 0 {
                (self.rate, self.quiet) = (HIGHEST, now + START);
            }
            (self.panel, self.rates) = (hz, rates(hz));
            // the nearest of the new ones that is not higher
            let near = self.rates.iter().find(|&&r| r != 0 && r <= self.rate);
            let near = *near.unwrap_or(&self.rates[0]);
            (self.raised, self.patience) = (0, PATIENCE);
            self.change(near, now);
        }
        let took = now.saturating_sub(self.last);
        self.last = now;
        if !play {
            self.look_again();
        }
        let stretch = self.look.time - self.kept.time;
        if took > PAUSE || !play {
            if stretch < STRETCH {
                self.look = self.kept;
            }
            self.kept = self.look;
            self.quiet = self.quiet.max(now + SETTLE);
        }
        if now < self.quiet {
            return self.rate;
        }
        self.look.frames += 1;
        self.look.time += took;
        if gpu != 0 {
            self.look.gpu[((gpu / STEP) as usize).min(STEPS - 1)] += 1;
        }
        if self.look.time < LOOK || stretch < STRETCH {
            return self.rate;
        }
        self.judge(now);
        self.look_again();
        self.rate
    }

    fn judge(&mut self, now: u64) {
        let gpu = self.gpu_time();
        let fits = |rate: u32| gpu.is_some_and(|t| t * 100 <= S / u64::from(rate) * ROOM);
        // frames in a hundred seconds, for whole numbers
        let came = self.look.frames * 100 * S / self.look.time;
        let rates = self.rates.iter().copied().filter(|&r| r != 0);
        if came < u64::from(self.rate) * HELD {
            let mut lower = rates.filter(|&r| r < self.rate);
            let holds = |&r: &u32| came >= u64::from(r) * HELD && (gpu.is_none() || fits(r));
            let Some(to) = lower.clone().find(holds).or(lower.next_back()) else {
                return;
            };
            if self.raised != 0 && now - self.raised < PROVEN {
                self.patience = (self.patience * 2).min(PATIENCE_MOST);
            }
            self.raised = 0;
            self.change(to, now);
            return;
        }
        if self.raised != 0 && now - self.raised >= PROVEN {
            (self.raised, self.patience) = (0, PATIENCE);
        }
        let higher = rates.take_while(|&r| r > self.rate).last();
        if let Some(to) = higher.filter(|&r| now - self.changed >= self.patience && fits(r)) {
            self.change(to, now);
            self.raised = now;
        }
    }
}

/// The limit the player set; the rule begins at the highest rate whenever it becomes [`PN_FPS_LIMIT_AUTO`].
pub(crate) fn limit(limit: i32, clocked: bool) {
    CLOCKED.store(clocked, Relaxed);
    let on = limit == PN_FPS_LIMIT_AUTO;
    if ON.load(Relaxed) != on {
        *AUTO.lock().unwrap_or_else(PoisonError::into_inner) = Auto::new();
        RATE.store(HIGHEST, Relaxed);
        ON.store(on, Relaxed);
        LEFT.store(!on, Relaxed);
    }
}

/// In a main without a frame step: its clock is in memory rows, some of which hold cutscenes at 30.
pub(crate) fn clocked() -> bool {
    CLOCKED.load(Relaxed)
}

/// [`Auto::frame`] for the frame presented now. true = the rate is another one from here on.
pub(crate) fn frame(
    now: impl Fn() -> u64,
    gpu: impl Fn() -> f64,
    hz: i32,
    play: impl Fn() -> bool,
) -> bool {
    if !ON.load(Relaxed) {
        return LEFT.load(Relaxed) && LEFT.swap(false, Relaxed);
    }
    let gpu = (gpu().max(0.0) * MS as f64) as u64;
    let refresh = S.checked_div(hz.max(0) as u64).unwrap_or(0);
    let mut auto_ = AUTO.lock().unwrap_or_else(PoisonError::into_inner);
    let rate = auto_.frame(now(), gpu, refresh, play());
    let was = RATE.swap(rate, Relaxed);
    if rate != was {
        log(format_args!("main: frame rate Auto: {was} to {rate} fps"));
    }
    rate != was
}

#[cfg(test)]
mod tests {
    use super::*;

    const R60: u64 = 16_710_000;
    const R120: u64 = 8_355_000;

    /// A scene as a log has it: what 60 delivers there, the GPU's time (p50, p90, ms) and how unevenly frames arrive (ms).
    #[derive(Clone, Copy)]
    struct Scene {
        fps: f64,
        gpu: (f64, f64),
        uneven: f64,
    }
    /// Mali-G57, 2026-12-24: a title screen, a level, and its lightest five seconds.
    const TITLE: Scene = scene(60.0, 5.0, 6.3, 4.0);
    const LEVEL: Scene = scene(52.7, 15.8, 16.9, 4.5);
    const LIGHTEST: Scene = scene(55.0, 15.5, 16.8, 5.5);
    /// Adreno 740, the same day: a race.
    const RACE: Scene = scene(59.8, 7.2, 7.5, 2.5);

    const fn scene(fps: f64, p50: f64, p90: f64, uneven: f64) -> Scene {
        Scene {
            fps,
            gpu: (p50, p90),
            uneven,
        }
    }

    /// Plays `parts` of so many seconds, each after a second of loading. Returns the rate in each second.
    fn play(a: &mut Auto, refresh: u64, parts: &[(u64, Scene)]) -> Vec<u32> {
        let mut now = a.last.max(S);
        let (from, mut rate, mut seed) = (now, a.rate.max(60), 7u64);
        let mut all = vec![];
        let mut random = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as f64 / f64::from(1u32 << 31)
        };
        for &(seconds, s) in parts {
            let end = now + seconds * S;
            now += S;
            a.frame(now, 0, refresh, true);
            let mut early = 0.0;
            while now < end {
                // late frames are made up for by the ones after them, as in the logs
                let late = random() * s.uneven;
                let ms = 1000.0 / f64::from(rate).min(s.fps) + late - early;
                early = late;
                now += (ms * 1e6) as u64;
                let gpu = s.gpu.0 + (s.gpu.1 - s.gpu.0) * (random() * 2.0 - 0.8);
                rate = a.frame(now, (gpu * 1e6) as u64, refresh, true);
                let second = ((now - from) / S) as usize;
                all.resize(second + 1, rate);
                all[second] = rate;
            }
        }
        all
    }

    fn share(all: &[u32], rate: u32) -> f64 {
        all.iter().filter(|&&r| r == rate).count() as f64 / all.len() as f64
    }

    #[test]
    fn the_rates_below_60_hold_a_frame_for_whole_refreshes() {
        assert_eq!(rates(60), [60, 30, 0, 0, 0]);
        assert_eq!(rates(120), [60, 40, 30, 0, 0]);
        assert_eq!(rates(90), [60, 45, 30, 0, 0]);
        assert_eq!(rates(144), [60, 48, 36, 0, 0]);
        assert_eq!(rates(165), [60, 55, 41, 33, 0]);
        assert_eq!(rates(59), [60, 30, 0, 0, 0]);
        assert_eq!(rates(30), [60, 30, 0, 0, 0]);
        assert_eq!(rates(1), [60, 30, 0, 0, 0]);
    }

    #[test]
    fn scenes_that_held_60_in_the_logs_keep_it() {
        for s in [TITLE, RACE, scene(59.2, 5.0, 6.3, 4.0)] {
            assert_eq!(share(&play(&mut Auto::new(), R60, &[(1800, s)]), 60), 1.0);
        }
    }

    #[test]
    fn a_level_that_did_not_goes_to_30_and_stays_there() {
        for s in [LEVEL, LIGHTEST] {
            let all = play(&mut Auto::new(), R60, &[(60, TITLE), (1800, s)]);
            let down = all.iter().position(|&r| r == 30).unwrap();
            assert!((70..=85).contains(&down), "{down}");
            assert!(all[down..].iter().all(|&r| r == 30));
        }
    }

    #[test]
    fn the_title_after_the_level_gets_60_back() {
        let all = play(
            &mut Auto::new(),
            R60,
            &[(60, TITLE), (120, LEVEL), (120, TITLE)],
        );
        assert_eq!(all[179], 30);
        let back = 180 + all[180..].iter().position(|&r| r == 60).unwrap();
        assert!(
            back <= 205 && all[back..].iter().all(|&r| r == 60),
            "{back}"
        );
    }

    #[test]
    fn a_rate_goes_up_only_with_room_on_the_gpu() {
        for (p90, up) in [(13.4, true), (15.2, false)] {
            let mut a = Auto::new();
            play(
                &mut a,
                R60,
                &[(60, LEVEL), (120, scene(60.0, p90 - 1.0, p90, 2.0))],
            );
            assert_eq!(a.rate == 60, up, "{p90}");
        }
    }

    #[test]
    fn loading_in_pieces_is_no_slow_level() {
        let loading = scene(22.0, 5.0, 6.0, 2.0);
        for piece in 3..=5 {
            let parts = [(22, TITLE), (piece, loading)].repeat(40);
            assert_eq!(share(&play(&mut Auto::new(), R60, &parts), 60), 1.0);
        }
    }

    #[test]
    fn a_hitch_now_and_then_does_not_hide_a_slow_level() {
        let mut a = Auto::new();
        for _ in 0..12 {
            play(&mut a, R60, &[(11, LEVEL)]); // each part begins with a second of loading
        }
        assert_eq!(a.rate, 30);
    }

    #[test]
    fn what_the_gpu_cannot_explain_is_tried_less_and_less() {
        // the game's own thread is too slow for 60
        let slow = scene(48.0, 6.0, 7.0, 2.0);
        let all = play(&mut Auto::new(), R60, &[(3600, slow)]);
        let tries = all.windows(2).filter(|w| w[1] > w[0]).count();
        assert!((4..=9).contains(&tries), "{tries}");
        assert!(share(&all, 30) > 0.95);
    }

    #[test]
    fn a_120_hz_panel_has_40_in_between() {
        let at = |s| play(&mut Auto::new(), R120, &[(600, s)]);
        assert!(share(&at(LEVEL), 40) > 0.95);
        assert!(share(&at(scene(38.0, 24.0, 26.0, 3.0)), 30) > 0.95);
    }

    #[test]
    fn loading_films_and_the_start_are_no_slow_frames() {
        let mut a = Auto::new();
        let mut now = S;
        for f in 0..4_000u64 {
            now += if f % 100 < 5 { 700 * MS } else { 17 * MS };
            assert_eq!(a.frame(now, 9 * MS, R60, true), 60);
        }
        for _ in 0..4_000 {
            now += 33 * MS;
            assert_eq!(a.frame(now, 9 * MS, R60, false), 60);
        }
        let mut a = Auto::new();
        for f in 1..200 {
            assert_eq!(a.frame(S + f * 50 * MS, 9 * MS, R60, true), 60);
        }
    }

    #[test]
    fn without_the_gpus_time_nothing_goes_up() {
        let mut a = Auto::new();
        play(&mut a, R60, &[(60, LEVEL)]);
        assert_eq!(a.rate, 30);
        for _ in 0..30_000 {
            assert_eq!(a.frame(a.last + 2 * R60, 0, R60, true), 30);
        }
    }

    #[test]
    fn another_panel_mode_goes_on_at_a_rate_it_has() {
        let mut a = Auto::new();
        play(&mut a, R120, &[(60, LEVEL)]);
        assert_eq!(a.rate, 40);
        assert_eq!(a.frame(a.last + 25 * MS, 16 * MS, R60, true), 30);
    }
}
