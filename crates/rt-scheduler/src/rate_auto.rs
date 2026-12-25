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
//! Rates are 60 and those below it that hold every frame for a whole number of the refreshes presents are paced at
//! (`DM_PRESENT_HZ`): 30 at 60 Hz, 40 and 30 at 120 Hz. Down
//! after ten seconds of play below 95 % of the rate, up only where the GPU's time leaves room, each failed try twice as far from
//! the next. Once in a run, after ten minutes, a higher rate is tried whatever the GPU's time says: where a governor lowers the
//! clock with the rate, it would say "no room" for good. Loading, films, heat, scenes the game itself holds at 30 and the first
//! seconds are no play; neither is a stretch of less than five seconds between two frames of more than 100 ms, so a game that
//! hitches that often keeps its rate.
//!
//! Only a game that runs right at lower rates may leave 60, and only the launcher knows which do (`DM_FPS_AUTO_RATES`, from the
//! profile): others would play in slow motion. Without that word the profile's own limit stays. `Rate::present` has the rest of
//! the conditions.
//!
//! A phone about to throttle (`rt-gpu-hal` `heat.rs`) gets the next lower rate, another one after half a minute, and no higher
//! one until it has cooled down. What it runs at then is not kept.
//!
//! The rate a game ran at longest is kept for this GPU and driver build (`rt-gpu-hal` `guard.rs`): the next start begins there,
//! the first one at the limit its profile recommends (30 in heavy games).

use rt_config::env_store::auto_rates;
use rt_config::log::log;
use rt_gpu_hal::guard::{learn_rate, learned_rate};
use rt_gpu_hal::heat::near_severe;
use rt_gpu_hal::scale::auto_scale;
use std::ffi::c_char;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::Relaxed};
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
/// What the rate kept from earlier starts counts for: one visit to the title screen does not replace it. And the play
/// another one needs before it is kept.
const KEPT: u64 = 120 * S;
const WORTH: u64 = 60 * S;
/// The share of the rate that must arrive, and the share of a frame the GPU may take at a lower rate, in percent.
const HELD: u64 = 95;
const ROOM: u64 = 85;
/// The share it may take of a higher rate's frame before that is tried, and above the limit the profile recommends: with
/// `ROOM` for both, logged runs swung more often at about the same mean rate.
const RESERVE: u64 = 70;
const RESERVE_ABOVE: u64 = 60;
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
/// The limit the profile recommends: where a game begins that was not played before.
static OWN: AtomicI32 = AtomicI32::new(HIGHEST as i32);
/// The main has a frame step or its memory rows, and whether those hold a lower rate now.
static CLOCKED: AtomicBool = AtomicBool::new(false);
static HELD_LOWER: AtomicBool = AtomicBool::new(false);
/// The limit in force, 0 = none, and whether a thermal cap holds Auto at 30.
static LIMIT: AtomicI32 = AtomicI32::new(0);
static CAPPED: AtomicBool = AtomicBool::new(false);
static AUTO: Mutex<Auto> = Mutex::new(Auto::new());
/// [`Auto::rate`] for the threads that ask for the limit.
static RATE: AtomicU32 = AtomicU32::new(HIGHEST);

/// The rate that holds now; where no lower rate is known to be right (`DM_FPS_AUTO_RATES`), the profile's `own` limit.
pub(crate) fn rate(own: i32) -> i32 {
    if auto_rates().is_empty() {
        own
    } else {
        RATE.load(Relaxed) as i32
    }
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

/// What a change goes by, for its log line.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Why {
    /// The frames that arrived in a hundred seconds at the rate before, and the GPU's time for one.
    Slow(u64, Option<u64>),
    Room(Option<u64>),
    Once,
    Heat,
    Panel,
}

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
    /// The play since the rate last went up, `None`: it did not, or that is settled.
    raised: Option<u64>,
    /// The last change, and how long a rate is kept before a higher one is tried.
    changed: u64,
    patience: u64,
    why: Why,
    /// The GPU keeps the rate under 60, for the launcher.
    gpu_low: bool,
    /// The phone is about to throttle.
    hot: bool,
    /// The one try without room on the GPU is made.
    tried: bool,
    /// The rates below 60 the game runs right at, each from and to.
    allowed: &'static [(u32, u32)],
    /// The limit the profile recommends, the rate kept from earlier starts (0 = none), and the play at each of `rates`.
    own: u32,
    kept_rate: u32,
    played: [u64; RATES],
}

/// The rates of a panel of `hz`, highest first. A panel that goes down with the game (LTPO) can go up with it again.
fn rates(mut hz: u32, allowed: &[(u32, u32)]) -> [u32; RATES] {
    let right = |r: &u32| allowed.iter().any(|(from, to)| (from..=to).contains(&r));
    while (LOWEST / 2..HIGHEST * 3 / 4).contains(&hz) {
        hz *= 2;
    }
    let mut all = [0; RATES];
    all[0] = HIGHEST;
    let whole = (1..=8).map(|n| (hz + n / 2) / n);
    // a panel of 59 or 57 Hz has no second rate just below 60
    let fits = whole.filter(|r| (LOWEST..HIGHEST - 4).contains(r) && right(r));
    for (to, rate) in all[1..].iter_mut().zip(fits) {
        *to = rate;
    }
    if all[1] == 0 && right(&LOWEST) {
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
            raised: None,
            changed: 0,
            patience: PATIENCE,
            why: Why::Panel,
            gpu_low: false,
            hot: false,
            tried: false,
            allowed: &[(LOWEST, HIGHEST)],
            own: HIGHEST,
            kept_rate: 0,
            played: [0; RATES],
        }
    }

    fn place(&self) -> usize {
        self.rates.iter().position(|&r| r == self.rate).unwrap_or(0)
    }

    /// The rate to keep for the next start, when it is another one than before.
    fn learned(&mut self) -> Option<u32> {
        let best = (0..RATES).rev().max_by_key(|&i| self.played[i])?;
        let rate = self.rates[best];
        if self.played[best] < WORTH || rate == self.kept_rate {
            return None;
        }
        self.kept_rate = rate;
        Some(rate)
    }

    fn look_again(&mut self) {
        (self.look, self.kept) = (NOTHING, NOTHING);
    }

    fn change(&mut self, to: u32, now: u64, why: Why) {
        self.gpu_low = to < HIGHEST
            && match why {
                // (frames come late where the CPU is too slow too, and some GPUs then clock down until they fill most of the frame)
                Why::Slow(_, t) => t.is_some_and(|t| t * u64::from(self.rate) > S),
                Why::Heat => false,
                _ => self.gpu_low,
            };
        (self.rate, self.changed, self.why) = (to, now, why);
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
                let kept = self.kept_rate;
                let from = if kept != 0 { kept } else { self.own };
                (self.rate, self.quiet) = (from, now + START);
            }
            (self.panel, self.rates) = (hz, rates(hz, self.allowed));
            // the nearest of the new ones that is not higher, else the lowest
            let near = self.rates.iter().find(|&&r| r != 0 && r <= self.rate);
            let lowest = self.rates.iter().rfind(|&&r| r != 0);
            let near = *near.or(lowest).unwrap_or(&HIGHEST);
            (self.raised, self.patience) = (None, PATIENCE);
            self.change(near, now, Why::Panel);
            self.played = [0; RATES];
            if self.kept_rate == near {
                self.played[self.place()] = KEPT;
            }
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
        if self.hot && play && now - self.changed >= PATIENCE {
            // a step at a time, each with the time to show in the phone's heat
            let lower = self.rates.into_iter().find(|&r| r != 0 && r < self.rate);
            if let Some(to) = lower {
                self.raised = None;
                self.change(to, now, Why::Heat);
            }
        }
        if now < self.quiet {
            return self.rate;
        }
        self.look.frames += 1;
        self.look.time += took;
        self.raised = self.raised.map(|play| play + took);
        if !self.hot {
            self.played[self.place()] += took;
        }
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
        let fits = |rate: u32, room| gpu.is_some_and(|t| t * 100 <= S / u64::from(rate) * room);
        // frames in a hundred seconds, for whole numbers
        let came = self.look.frames * 100 * S / self.look.time;
        let rates = self.rates.iter().copied().filter(|&r| r != 0);
        if came < u64::from(self.rate) * HELD {
            let mut lower = rates.filter(|&r| r < self.rate);
            let holds = |&r: &u32| came >= u64::from(r) * HELD && (gpu.is_none() || fits(r, ROOM));
            let Some(to) = lower.clone().find(holds).or(lower.next_back()) else {
                return;
            };
            if self.raised.is_some_and(|play| play < PROVEN) {
                self.patience = (self.patience * 2).min(PATIENCE_MOST);
            }
            self.raised = None;
            self.change(to, now, Why::Slow(came, gpu));
            return;
        }
        if self.raised.is_some_and(|play| play >= PROVEN) {
            (self.raised, self.patience) = (None, PATIENCE);
            if let Why::Once = self.why {
                // the rate before it was only held because of the GPU's time: the next start begins here, and may try the next one
                self.played = [0; RATES];
                self.tried = false;
            }
        }
        let higher = rates.take_while(|&r| r > self.rate && !self.hot).last();
        let room = |r| if r > self.own { RESERVE_ABOVE } else { RESERVE };
        let held = now - self.changed;
        // At a lower rate some governors clock the GPU down until it fills that frame too, and its time then hides the room
        let once = !self.tried && held >= PATIENCE_MOST;
        if let Some(to) = higher.filter(|&r| once || held >= self.patience && fits(r, room(r))) {
            let once = once && !(held >= self.patience && fits(to, room(to)));
            self.tried |= once;
            self.change(to, now, if once { Why::Once } else { Why::Room(gpu) });
            self.raised = Some(0);
        }
    }
}

/// The limit the player set, and the profile's own; the rule begins anew whenever it becomes [`PN_FPS_LIMIT_AUTO`].
pub(crate) fn limit(limit: i32, own: i32, clocked: bool) {
    OWN.store(own, Relaxed);
    CLOCKED.store(clocked, Relaxed);
    let on = limit == PN_FPS_LIMIT_AUTO && !auto_rates().is_empty();
    if ON.load(Relaxed) != on {
        *AUTO.lock().unwrap_or_else(PoisonError::into_inner) = Auto::new();
        RATE.store(HIGHEST, Relaxed);
        ON.store(on, Relaxed);
        LEFT.store(!on, Relaxed);
    }
}

pub(crate) fn clocked() -> bool {
    CLOCKED.load(Relaxed)
}

/// The limit in force; lower than the rate: the game's memory rows hold it.
pub(crate) fn hold(limit: i32) {
    LIMIT.store(limit, Relaxed);
    HELD_LOWER.store(limit > 0 && limit < RATE.load(Relaxed) as i32, Relaxed);
}

/// Whether heat holds Auto's rate at 30, whatever the rule says.
pub(crate) fn cap(hot: bool) {
    CAPPED.store(hot, Relaxed);
}

pub(crate) fn held() -> bool {
    HELD_LOWER.load(Relaxed)
}

/// A frame of a game that is not known to be right at any rate: the profile's limit, whatever an earlier start kept (the game
/// may have another main since). true = the rate is another one from here on.
pub(crate) fn none() -> bool {
    if !ON.load(Relaxed) {
        return LEFT.load(Relaxed) && LEFT.swap(false, Relaxed);
    }
    *AUTO.lock().unwrap_or_else(PoisonError::into_inner) = Auto::new();
    let own = profile_rate(OWN.load(Relaxed));
    RATE.swap(own, Relaxed) != own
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
    let first = auto_.rate == 0;
    if first {
        auto_.allowed = auto_rates();
        (auto_.kept_rate, auto_.own) = (learned_rate(), profile_rate(OWN.load(Relaxed)));
    }
    auto_.hot = near_severe();
    let rate = auto_.frame(now(), gpu, refresh, play());
    let (why, learned) = (auto_.why, auto_.learned());
    drop(auto_);
    if let Some(rate) = learned {
        // (the file's write is not this thread's: it presents)
        let _ = std::thread::Builder::new().spawn(move || learn_rate(rate));
    }
    let was = RATE.swap(rate, Relaxed);
    if rate != was {
        let line = if first {
            format!(
                "starts at {rate} fps, what this game ran at longest here before or its profile recommends"
            )
        } else {
            said(was, rate, why)
        };
        log(format_args!("main: frame rate Auto: {line}"));
    }
    rate != was
}

/// The frame rate Auto for the launcher: the rate in force and what keeps it under 60. `limit`: the limit in force (0 = none);
/// under the rule's `rate` the game itself or a thermal cap holds it.
fn shown(rate: u32, limit: i32, capped: bool, near: bool, gpu_low: bool) -> (u32, &'static str) {
    let fps = if limit > 0 {
        rate.min(limit as u32)
    } else {
        rate
    };
    let cause = if fps == HIGHEST {
        ""
    } else if capped || near && fps == rate {
        " heat"
    } else if gpu_low && fps == rate {
        " gpu"
    } else {
        ""
    };
    (fps, cause)
}

/// The lines of [`nxhost_auto_status`]; `quarters`: the resolution scale.
fn status(rate: Option<(u32, &str)>, quarters: Option<u32>) -> String {
    let fps = rate.map(|(fps, cause)| format!("fps={fps}{cause}"));
    let res = quarters.map(|q| {
        let cause = if q < 4 { " gpu" } else { "" };
        format!("res={}{cause}", f64::from(q) / 4.0)
    });
    fps.into_iter().chain(res).collect::<Vec<_>>().join("\n")
}

/// What the automatic settings do now, for the launcher, a line each: `fps=30`, the frame rate Auto, and `res=0.75`, the
/// resolution scale Auto. After a space comes why it is lower, where that is known: `heat` or `gpu`. A setting that is not
/// automatic has no line, nor has the frame rate before the first frame or in a game that has only its own. Returns the length,
/// 0 = no line; 32 bytes hold every text.
///
/// # Safety
///
/// `out` must be null or point to `n` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nxhost_auto_status(out: *mut c_char, n: i32) -> i32 {
    let auto_ = AUTO.lock().unwrap_or_else(PoisonError::into_inner);
    let (rate, gpu_low) = (auto_.rate, auto_.gpu_low);
    drop(auto_);
    let (limit, capped) = (LIMIT.load(Relaxed), CAPPED.load(Relaxed));
    let on = ON.load(Relaxed) && rate != 0;
    let rate = on.then(|| shown(rate, limit, capped, near_severe(), gpu_low));
    let text = status(rate, auto_scale());
    if out.is_null() || n <= 0 {
        return 0;
    }
    let len = text.len().min(n as usize - 1); // ASCII
    // SAFETY: the caller's contract; len + 1 <= n.
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr(), out.cast(), len);
        *out.add(len) = 0;
    }
    len as i32
}

/// Where a game not played before begins: at the profile's limit (0 = none).
fn profile_rate(own: i32) -> u32 {
    match own {
        1.. => (own as u32).clamp(LOWEST, HIGHEST),
        _ => HIGHEST,
    }
}

/// A change in words.
fn said(was: u32, rate: u32, why: Why) -> String {
    let gpu = |t: Option<u64>| {
        t.map_or(String::new(), |t| {
            format!(", the GPU takes up to {:.1} ms a frame", t as f64 / 1e6)
        })
    };
    match why {
        Why::Slow(came, t) => format!(
            "{was} to {rate} fps: only {:.1} arrived{}",
            came as f64 / 100.0,
            gpu(t)
        ),
        Why::Room(t) => format!("{was} to {rate} fps, there is room for it{}", gpu(t)),
        Why::Once => format!("{was} to {rate} fps: tried once, {was} held for ten minutes"),
        Why::Heat => format!(
            "{was} to {rate} fps: the phone is about to throttle (DM_THERMAL_CAP=0 turns this off)"
        ),
        Why::Panel => format!("{was} to {rate} fps: the display's refresh rate changed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_launcher_is_told_what_is_automatic_and_why_it_is_lower() {
        assert_eq!(status(None, None), "");
        assert_eq!(status(Some((60, "")), Some(4)), "fps=60\nres=1");
        assert_eq!(status(Some((30, "")), Some(3)), "fps=30\nres=0.75 gpu");
        let longest = status(Some((30, " heat")), Some(3));
        assert_eq!(longest, "fps=30 heat\nres=0.75 gpu");
        assert!(longest.len() < 32);
        // the rule's rate, the limit in force, a thermal cap, the phone about to throttle, the GPU too slow
        assert_eq!(shown(60, 60, false, true, false), (60, ""));
        assert_eq!(shown(30, 30, false, true, true), (30, " heat"));
        assert_eq!(shown(30, 30, false, false, true), (30, " gpu"));
        assert_eq!(shown(30, 0, false, false, false), (30, ""));
        assert_eq!(shown(60, 30, true, false, false), (30, " heat"));
        // a scene the game holds at 30 itself
        assert_eq!(shown(45, 30, false, false, true), (30, ""));
        assert_eq!(shown(60, 30, false, true, false), (30, ""));
        let mut out = [1 as c_char; 8];
        // SAFETY: out has 8 bytes; null is allowed.
        unsafe {
            assert_eq!(nxhost_auto_status(std::ptr::null_mut(), 8), 0);
            assert_eq!(nxhost_auto_status(out.as_mut_ptr(), 0), 0);
            assert_eq!((nxhost_auto_status(out.as_mut_ptr(), 8), out[0]), (0, 0));
        }
    }

    #[test]
    fn the_gpu_is_the_cause_only_where_it_does_not_fit_until_sixty_is_back() {
        let mut a = Auto::new();
        a.rate = 60;
        let slow = |ms: u64| Why::Slow(5000, Some(ms * MS));
        for (to, why, gpu) in [
            (30, slow(17), true),
            (45, Why::Room(None), true),
            (60, Why::Room(None), false),
            (30, slow(15), false),
            (60, Why::Once, false),
            (30, Why::Slow(5000, None), false),
            (60, Why::Room(None), false),
            (45, slow(17), true),
            (30, Why::Heat, false),
        ] {
            a.change(to, 0, why);
            assert_eq!((a.rate, a.gpu_low), (to, gpu), "{why:?}");
        }
    }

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
        let rates = |hz| rates(hz, &[(30, 60)]);
        assert_eq!(rates(60), [60, 30, 0, 0, 0]);
        assert_eq!(rates(120), [60, 40, 30, 0, 0]);
        assert_eq!(rates(90), [60, 45, 30, 0, 0]);
        assert_eq!(rates(144), [60, 48, 36, 0, 0]);
        assert_eq!(rates(165), [60, 55, 41, 33, 0]);
        assert_eq!(rates(59), [60, 30, 0, 0, 0]);
        assert_eq!(rates(30), [60, 30, 0, 0, 0]);
        assert_eq!(rates(1), [60, 30, 0, 0, 0]);
        let some = |hz| super::rates(hz, &[(30, 30), (45, 45)]);
        assert_eq!(
            (some(120), some(90)),
            ([60, 30, 0, 0, 0], [60, 45, 30, 0, 0])
        );
        assert_eq!(super::rates(120, &[]), [60, 0, 0, 0, 0]);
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
            // but for the one try, ten minutes on
            let up = down + 600;
            assert!(all[down..up - 5].iter().all(|&r| r == 30));
            assert_eq!(
                all[up..].iter().filter(|&&r| r == 60).count().div_ceil(20),
                1
            );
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
        for (p90, own, up) in [
            (11.0, 60, true),
            (12.5, 60, false),
            (9.4, 30, true),
            (11.0, 30, false),
        ] {
            let mut a = Auto::new();
            a.own = own;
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
    fn without_the_gpus_time_there_is_one_try() {
        let mut a = Auto::new();
        play(&mut a, R60, &[(60, LEVEL)]);
        assert_eq!(a.rate, 30);
        for _ in 0..15_000 {
            assert_eq!(a.frame(a.last + 2 * R60, 0, R60, true), 30);
        }
        let mut ups = 0;
        for _ in 0..90_000 {
            let was = a.rate;
            a.frame(a.last + 2 * R60, 0, R60, true);
            ups += u32::from(a.rate > was);
        }
        assert_eq!((ups, a.rate), (1, 30));
    }

    #[test]
    fn another_panel_mode_goes_on_at_a_rate_it_has() {
        let mut a = Auto::new();
        play(&mut a, R120, &[(60, LEVEL)]);
        assert_eq!(a.rate, 40);
        assert_eq!(a.frame(a.last + 25 * MS, 16 * MS, R60, true), 30);
    }

    /// Plays the windows of a run (`tests/rate_logs.txt`) at the rule's rate: a scene that did not reach 60 delivers what it
    /// did, any other what the GPU and the recording had time for. Returns the rate after each window, and the share of
    /// windows that reached 95 % of it.
    fn replay(windows: &[Vec<f64>], hz: u64) -> (Vec<u32>, f64) {
        let mut a = Auto::new();
        let (mut now, mut rate, mut seed) = (S, HIGHEST, 7u32);
        let (mut all, mut held) = (vec![], 0);
        let ns = |ms: f64| (ms * 1e6) as u64;
        for w in windows {
            let &[fps, p50, p90, recording, long, long_ms] = w.as_slice() else {
                panic!("{w:?}")
            };
            let can = if fps < 57.0 {
                fps
            } else {
                fps.max(1000.0 / p90.max(recording).max(1.0)).min(60.0)
            };
            let quickest = (5000.0 - long_ms).max(0.0) / (can * 5.0 - long).max(1.0);
            let (end, mut frames) = (now + 5 * S, 0.0);
            for _ in 0..long as u32 {
                now += ns(long_ms / long);
                rate = a.frame(now, ns(p50), S / hz, true);
            }
            while now < end {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let gpu = if seed >> 16 < 52_429 { p50 } else { p90 };
                now += ns(quickest.max(1000.0 / f64::from(rate)));
                frames += 1.0;
                rate = a.frame(now, ns(gpu), S / hz, true);
            }
            held += u32::from(frames / 5.0 >= 0.95 * f64::from(rate));
            all.push(rate);
        }
        let n = all.len() as f64;
        (all, f64::from(held) / n)
    }

    /// The whole point, on runs of testers' phones: a rate that is held instead of one that wanders, and no swinging.
    #[test]
    fn logged_runs_hold_their_rate_far_more_often() {
        let text = include_str!("../tests/rate_logs.txt");
        let (mut before, mut after, mut windows) = (0.0, 0.0, 0.0);
        for run in text.split("\nrun ").skip(1) {
            let (head, lines) = run.split_once('\n').unwrap();
            let (name, hz) = head.split_once(' ').unwrap();
            let all: Vec<Vec<f64>> = lines
                .lines()
                .map(|l| l.split(' ').map(|v| v.parse().unwrap()).collect())
                .collect();
            let n = all.len() as f64;
            let was = all.iter().filter(|w| w[0] >= 57.0).count() as f64 / n;
            let (rates, held) = replay(&all, hz.parse().unwrap());
            let changes = rates.windows(2).filter(|w| w[0] != w[1]).count();
            println!(
                "{name}: held {:.0} % of the time, with Auto {:.0} %; at 60 {:.0} %, {changes} changes in {:.0} min",
                was * 100.0,
                held * 100.0,
                share(&rates, 60) * 100.0,
                n / 12.0
            );
            assert!(held >= was - 0.02, "{name}");
            assert!(was < 0.99 || changes == 0, "{name}: it held 60");
            assert!(changes as f64 <= 2.0 + n / 12.0, "{name}: {changes}");
            (before, after, windows) = (before + was * n, after + held * n, windows + n);
        }
        let (before, after) = (before / windows, after / windows);
        assert!(before < 0.5 && after > 0.8, "{before:.2} {after:.2}");
    }

    #[test]
    fn the_rate_played_at_longest_is_kept_and_the_next_start_begins_there() {
        let mut a = Auto::new();
        play(&mut a, R120, &[(40, TITLE)]);
        assert_eq!(a.learned(), None, "too short to say");
        play(&mut a, R120, &[(60, TITLE)]);
        assert_eq!(a.learned(), Some(60));
        play(&mut a, R120, &[(300, LEVEL)]);
        assert_eq!((a.learned(), a.learned()), (Some(40), None));

        let mut a = Auto::new();
        a.kept_rate = 40;
        assert_eq!(a.frame(S, 0, R120, true), 40);
        // a look at the title screen does not replace it, playing at 60 does
        play(&mut a, R120, &[(100, TITLE)]);
        assert_eq!((a.rate, a.learned()), (60, None));
        play(&mut a, R120, &[(200, TITLE)]);
        assert_eq!(a.learned(), Some(60));

        // the profile's limit, before anything was kept
        let mut a = Auto::new();
        a.own = 30;
        assert_eq!(a.frame(S, 0, R60, true), 30);
        play(&mut a, R60, &[(100, scene(60.0, 16.0, 18.0, 2.0))]);
        assert_eq!((a.rate, a.learned()), (30, Some(30)));

        // the display is another one now
        let mut a = Auto::new();
        a.kept_rate = 40;
        assert_eq!(a.frame(S, 0, R60, true), 30);
    }

    #[test]
    fn a_try_that_holds_is_what_the_next_start_begins_with() {
        // the governor lowers the clock with the rate: the GPU's time fills the frame at 30, and at 60 it has room
        let mut a = Auto::new();
        a.kept_rate = 30;
        play(&mut a, R60, &[(620, scene(60.0, 24.0, 26.0, 2.0))]);
        assert_eq!((a.rate, a.why), (60, Why::Once));
        play(&mut a, R60, &[(150, scene(60.0, 11.0, 12.0, 2.0))]);
        assert_eq!((a.rate, a.learned()), (60, Some(60)));
    }

    #[test]
    fn a_phone_about_to_throttle_gets_a_lower_rate_step_by_step() {
        let mut a = Auto::new();
        play(&mut a, R120, &[(100, TITLE)]);
        assert_eq!(a.learned(), Some(60));
        a.hot = true;
        let all = play(&mut a, R120, &[(300, TITLE)]);
        let first = |rate| all.iter().position(|&r| r == rate).unwrap();
        assert!(first(40) <= 1 && (30..=32).contains(&first(30)));
        assert!(all[first(30)..].iter().all(|&r| r == 30));
        assert!(said(40, 30, a.why).contains("about to throttle"));
        assert_eq!(a.learned(), None, "the next start is a cool one");
        a.hot = false;
        play(&mut a, R120, &[(60, TITLE)]);
        assert_eq!(a.rate, 60);
        // not in a game that is right at 60 only
        a.hot = true;
        for _ in 0..6000 {
            assert_eq!(a.frame(a.last + R60, 5 * MS, R120, false), 60);
        }
    }

    #[test]
    fn a_change_says_why() {
        let mut a = Auto::new();
        play(&mut a, R60, &[(60, LEVEL)]);
        let line = said(60, a.rate, a.why);
        assert!(line.starts_with("60 to 30 fps: only 5"), "{line}");
        assert!(line.contains(", the GPU takes up to 1"), "{line}");
        play(&mut a, R60, &[(60, TITLE)]);
        let line = said(30, a.rate, a.why);
        assert!(line.starts_with("30 to 60 fps, there is room"), "{line}");
    }
}
