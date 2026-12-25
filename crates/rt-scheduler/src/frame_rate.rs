// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The frame rate presentation follows (`engine/gfx/nvn/nvn_present.c`): how many vsyncs each frame is held.
//!
//! - A game with a frame step (the rewriter's stubs, Tears of the Kingdom 1.4.3, Breath of the Wild 1.9.0) picks no interval.
//!   It is handed each frame's step in whole vsyncs, and presents follow the hold [`PnFrameStep`] decides with it.
//! - A game the host caps through its engine's own limiter follows that cap.
//! - Any other keeps the present interval it sets, or with the display's pacing one frame a vsync.
//!
//! The frame rate the game itself asks for is 30 when its interval has been 2 or more for a full second, otherwise 60, and 60
//! again at once when the interval returns to 1. Intervals of 3 or more have no display mode of their own and run at 30. Without
//! the second it would flap: Mario 1.2.1 picks the interval from the last frame's time (main+0xcfd24), 2 for the frame after a
//! slow one and then 1 again, 123 times in two minutes on an iPhone.

use crate::frame_step::{
    PN_FRAME_STEP_HOLD_MAX, PN_FRAME_STEP_KMINS, PN_FRAME_STEP_MAX, PnFrameProbe, PnFrameStep,
    PnFrameStepGpu,
};
use crate::rate_auto::{self, PN_FPS_LIMIT_AUTO};
use rt_config::env_store::{auto_rates, game_clock, thermal_cap_off};
use rt_config::log::{Lines, log};
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering::Relaxed, Ordering::SeqCst,
};
use std::sync::{LazyLock, Mutex, PoisonError};

const SECOND: u64 = 1_000_000_000;
/// How long the device must be fair or better before heat no longer holds 30 fps, so that it does not flap.
const CALM: u64 = 30 * SECOND;
/// A thermal state that holds 30 fps ("serious").
const SERIOUS: i32 = 2;
/// The changes of the hold, and of the game's own step, that are logged.
const LOGGED: u32 = 40;
/// A frame this far back has its GPU time in.
const GPU_BEHIND: u64 = 8;
/// How many presents apart game time is compared with real time.
const TIME_LINE: u64 = 1800;

/// What the host knows and the player sets. The calls are made from the threads that acquire and present.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnRateHost {
    /// The monotonic clock, ns.
    pub now: extern "C" fn() -> u64,
    /// Whether heat holds 30 fps (`DM_THERMAL_CAP`), and the thermal state.
    pub thermal_cap: extern "C" fn() -> bool,
    pub thermal: extern "C" fn() -> i32,
    /// A movie is playing.
    pub movie: extern "C" fn() -> i32,
    /// The frame limit the frame step holds: 60, 30, 20, or 0.
    pub limit_step: extern "C" fn() -> i32,
    /// The player's cap, and a number that moves with it.
    pub target: extern "C" fn() -> i32,
    pub target_gen: extern "C" fn() -> i32,
    /// Whether the host writes the cap into an engine's limiter, and whether that is only a floor or a step count.
    pub engine: extern "C" fn() -> i32,
    pub engine_floor: extern "C" fn() -> i32,
    /// Whether late frames may be held longer than the cap's vsyncs.
    pub holds: extern "C" fn() -> bool,
    /// The GPU time of a frame in ms, negative when not known.
    pub gpu_ms: extern "C" fn(frame: u64) -> f64,
}

/// A present, for the frame step.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnRatePresent {
    /// The window's count of presents, and the frame's number.
    pub present: u64,
    pub frame: u64,
    /// When the frame started (0: not known), and how long its acquire waited for its time. ns.
    pub start: u64,
    pub waited: u64,
}

/// The state page the frame step's stubs read (`engine/host/hle.h` `dm_fps_state`).
#[repr(C)]
#[derive(Default)]
struct Page {
    /// The target's frame rate, an `f32`. 0: the frame step is off.
    rate: AtomicU32,
    /// The stubs' copy of whether a movie plays.
    movie: AtomicU32,
    _scale: [u32; 6],
    /// The next frame's step, and the step the game fixes itself (0: none).
    step: AtomicU32,
    fixed: AtomicU32,
    _calls: [u32; 2],
    /// The vsyncs the stubs stepped the game by.
    stepped: AtomicU64,
    _tail: u32,
    /// 1: hooks on the elapsed time pace the game instead of whole steps.
    elapsed: AtomicU32,
}
const _: () = assert!(
    std::mem::offset_of!(Page, step) == 0x20
        && std::mem::offset_of!(Page, stepped) == 0x30
        && std::mem::offset_of!(Page, elapsed) == 0x3c
);

/// At "serious" iOS caps the GPU clock to about a third: Breath of the Wild's vistas (about 3,000 G-buffer draws) then took 17
/// to 26 ms a frame and dropped a frame in most windows; a steady 30 instead also lets the device cool.
#[derive(Default)]
struct Heat {
    capped: bool,
    read_at: u64,
    calm_since: Option<u64>,
}

impl Heat {
    /// The state is read once a second.
    fn capped(&mut self, now: u64, thermal: impl FnOnce() -> i32, lines: &mut Lines) -> bool {
        if now.wrapping_sub(self.read_at) < SECOND {
            return self.capped;
        }
        self.read_at = now;
        let state = thermal();
        if state >= SERIOUS {
            self.calm_since = None;
            if !self.capped {
                self.capped = true;
                lines.say(format_args!("[nvn] thermal state {state}: frame rates above 30 (the frame step, a frame limit) hold 30 fps until the device is fair again for {} s (DM_THERMAL_CAP=0 turns this off)", CALM / SECOND));
            }
        } else if self.capped && now - *self.calm_since.get_or_insert(now) >= CALM {
            self.capped = false;
            lines.say(format_args!(
                "[nvn] thermal state {state} for {} s: back to the frame rate cap",
                CALM / SECOND
            ));
        }
        self.capped
    }
}

/// The frame step between presents.
#[derive(Default)]
struct Steps {
    step: PnFrameStep,
    gpu: PnFrameStepGpu,
    cap: i32,
    /// When the last frame started.
    start: u64,
    fixed: i32,
    /// Lines logged about the game's own step and about the hold.
    fixed_lines: u32,
    hold_lines: u32,
    /// Since the last line on game time: when it was, the vsyncs stepped by then, and the frames of each hold.
    since: Option<(u64, u64)>,
    held: [u64; PN_FRAME_STEP_KMINS],
    /// The vsyncs of the game's own steps: the stubs count only the host's.
    fixed_vsyncs: u64,
}

impl Steps {
    fn last_line(&mut self) -> &'static str {
        self.hold_lines += 1;
        if self.hold_lines == LOGGED {
            "; further changes only counted below"
        } else {
            ""
        }
    }

    /// Once per present, before its period is taken: the time since the last frame's start and the frame's cost decide this
    /// frame's hold, which it returns, and the next frame's step.
    ///
    /// The cost is the longer of the CPU's time (between the frames' starts, without the wait for its time) and the GPU's (of the
    /// latest frame that has one), in vsyncs.
    fn next(&mut self, host: &PnRateHost, page: &Page, cap: i32, p: &PnRatePresent) -> i32 {
        const VSYNC: f64 = 1e9 / 60.0;
        let start = if p.start != 0 { p.start } else { (host.now)() };
        let shown = match std::mem::replace(&mut self.start, start) {
            0 => 0.0,
            last => start.wrapping_sub(last) as f64 / VSYNC,
        };
        let mut late = (p.frame.saturating_sub(8)..p.frame).rev();
        let gpu = late
            .find_map(|f| Some((host.gpu_ms)(f)).filter(|&ms| ms >= 0.0))
            .map_or(0.0, |ms| ms * 1e6 / VSYNC);
        let cost = (shown - p.waited as f64 / VSYNC).max(gpu);
        let kmin = 60 / cap;
        let kmax = match (host.holds)() {
            false => kmin,
            true if kmin >= 2 => 2,
            true => PN_FRAME_STEP_MAX,
        };
        let was = self.step.clone();
        let fixed = page.fixed.load(Relaxed) as i32;
        let k = if was.k != 0 { was.k } else { kmin };
        // Not when hot: the clock is low for that.
        let slowed = self.gpu.slowed(gpu, k, kmin, was.probe) && (host.thermal)() < SERIOUS;
        let next = self.step.next(shown, cost, kmin, kmax, fixed, slowed);
        page.step.store(next as u32, Relaxed);
        self.held[self.step.k as usize] += 1;
        if fixed != 0 {
            self.fixed_vsyncs += next as u64;
        }
        let present = p.present;
        if fixed != self.fixed && self.fixed_lines < LOGGED {
            self.fixed_lines += 1;
            if fixed != 0 {
                log(format_args!(
                    "[nvn] frame step: the game fixes its own step at {fixed} vsyncs at present {present}"
                ));
            } else {
                log(format_args!(
                    "[nvn] frame step: the game hands the step back to the host at present {present}"
                ));
            }
        }
        self.fixed = fixed;
        if was.k != 0 && self.step.k != was.k && self.hold_lines < LOGGED {
            let end = self.last_line();
            let s = &self.step;
            let why = if fixed != 0 {
                "the game's own step".into()
            } else if was.kmin > PN_FRAME_STEP_MAX {
                "the game's own step ended".into()
            } else if kmin != was.kmin {
                "the cap changed".into()
            } else if s.k > was.k {
                "3 late frames".into()
            } else if s.probes != was.probes {
                let mut why = String::from("probe");
                if slowed {
                    let times = self.gpu.cur / self.gpu.ref_at[kmin as usize];
                    why += &format!(", GPU {times:.2}× its time at hold {kmin}");
                }
                if s.same_cost() {
                    let times = s.ccur / s.cref;
                    why += &format!(", cost {times:.2}× the cost that held hold {kmin}");
                }
                why
            } else {
                String::from("trial")
            };
            // What a probe compares the longer hold's cost with.
            let held = if s.k > was.k && s.cref > 0.0 {
                format!("; hold {kmin} held at {:.2}", s.cref)
            } else {
                String::new()
            };
            log(format_args!(
                "[nvn] frame step: hold {} → {} vsyncs at present {present} ({why}; cost {cost:.2} vsyncs, GPU {gpu:.2}{held}){end}",
                was.k, s.k
            ));
        }
        if self.hold_lines < LOGGED {
            let ran = was.probe == PnFrameProbe::Running && self.step.probe != was.probe;
            let ended = was.probe == PnFrameProbe::Held && self.step.probe == PnFrameProbe::None;
            if ran && fixed == 0 {
                // Whether the clock was raised for the shorter deadline.
                let held = self.step.probe == PnFrameProbe::Held;
                let how = if held { "held" } else { "failed" };
                let end = self.last_line();
                log(format_args!(
                    "[nvn] frame step: the probe {how} at present {present}{end}"
                ));
            } else if ended && self.step.failed != was.failed {
                let (seconds, end) = (PN_FRAME_STEP_HOLD_MAX / 60.0, self.last_line());
                log(format_args!(
                    "[nvn] frame step: the run at hold {kmin} after the probe lasted under {seconds:.0} s, counted as a failed probe{end}"
                ));
            }
        }
        if present % TIME_LINE == 0 {
            self.time_line((host.now)(), page.stepped.load(Relaxed));
        }
        self.step.k
    }

    /// Game time against real time: 1.000 is normal speed, less when a device cannot hold 20 fps or after long stalls.
    fn time_line(&mut self, now: u64, stubs: u64) {
        let vsyncs = stubs + self.fixed_vsyncs;
        let (held, s) = (std::mem::take(&mut self.held), &self.step);
        if let Some((then, before)) = self.since.replace((now, vsyncs)) {
            let game = vsyncs.wrapping_sub(before) as f64 / 60.0;
            let real = (now - then) as f64 / 1e9;
            log(format_args!(
                "[nvn] frame step: game time {game:.2} s in {real:.2} s ({:.3} of real time); held 1 / 2 / 3 vsyncs {} / {} / {} frames, {} late, {} vsyncs paid back, {:.0} dropped, {} up / {} down ({} probes, {} failed trials)",
                game / real,
                held[1],
                held[2],
                held[3],
                s.late,
                s.paid,
                s.dropped,
                s.ups,
                s.downs,
                s.probes,
                s.failed
            ));
        }
    }
}

/// The cap presentation follows (0: none), and whether the frame step holds it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cap {
    fps: i32,
    stepped: bool,
}

#[derive(Default)]
struct Rate {
    /// The vsyncs a second (0: presents are not paced), and whether each frame is one of them whatever the game's interval.
    hz: AtomicI32,
    display: AtomicBool,
    /// The game's interval, and since when it is 2 or more (0: it is not).
    interval: AtomicI32,
    slow_since: AtomicU64,
    /// The frame step's hold; 0: not decided yet.
    hold: AtomicI32,
    /// The engine limiter's cap with the target's number it was read at: `KNOWN | number << 8 | cap`.
    engine_cap: AtomicU64,
    heat: Mutex<Heat>,
    steps: Mutex<Steps>,
}

const KNOWN: u64 = 1 << 63;

impl Rate {
    /// Acquire, present and the display's configuration ask on different threads. The clock is read with the lock held, so that
    /// samples cannot arrive out of order.
    fn hot(&self, host: &PnRateHost) -> bool {
        if !(host.thermal_cap)() {
            return false;
        }
        let mut lines = Lines::new();
        let mut heat = self.heat.lock().unwrap_or_else(PoisonError::into_inner);
        let capped = heat.capped((host.now)(), || (host.thermal)(), &mut lines);
        drop(heat);
        lines.write();
        capped
    }

    /// The cap the frame step holds; 0: the game has none, or it is off.
    fn step_cap(&self, host: &PnRateHost, page: Option<&Page>) -> i32 {
        let Some(page) = page.filter(|p| p.elapsed.load(Relaxed) != 1) else {
            return 0;
        };
        let rate = f32::from_bits(page.rate.load(Relaxed));
        if rate <= 0.0 {
            return 0;
        }
        // Movies and a 30 fps target still need the samples: heat must reset the calm time, and cooling meanwhile counts.
        let hot = self.hot(host);
        if (host.movie)() != 0 {
            return 30; // its player takes a picture per game frame, paced for the Switch's 30
        }
        // The state page says 30 for a limit of 20, the lowest rate the stubs know.
        let cap = if rate <= 30.0 || hot { 30 } else { 60 };
        match (host.limit_step)() {
            0 => cap,
            limit => limit.min(cap),
        }
    }

    /// The cap of a game without a state page: an engine's limiter that the host writes. Without one nothing makes the game follow
    /// a cap, and a game with a fixed step, presented at a cap it does not step by, runs fast or slow.
    ///
    /// Presentation holds whole vsyncs only (60, 30, 20, 15); 40 and 45 are left to a limiter that paces itself. A floor (sead's
    /// dynamic interval controller) or a step count does not fix the rate: the interval the game sets stays.
    fn engine_cap(&self, host: &PnRateHost) -> i32 {
        let number = (host.target_gen)();
        let known = self.engine_cap.load(SeqCst);
        if known & KNOWN != 0 && (known >> 8) as u32 == number as u32 {
            return known as u8 as i32;
        }
        let target = (host.target)();
        let wanted = if (1..=60).contains(&target) && 60 % target == 0 {
            target
        } else {
            0
        };
        let cap = if wanted == 0 || (host.engine)() != 0 {
            wanted
        } else {
            0
        };
        self.engine_cap
            .store(KNOWN | u64::from(number as u32) << 8 | cap as u64, SeqCst);
        if cap != wanted {
            if (host.engine_floor)() != 0 {
                log(format_args!(
                    "[nvn] present cap {wanted} fps: the game's frame-rate controller holds it (a floor or a step count the host writes, hle_fpslock.c), so presentation follows the interval the game sets"
                ));
            } else {
                log(format_args!(
                    "[nvn] present cap {wanted} fps not applied: this main has neither a frame step nor an engine frame limit the host writes that fixes the rate, so the game's own present interval stays"
                ));
            }
        } else if known != 0 {
            let what = if cap != 0 {
                " fps"
            } else {
                " (the game's own interval)"
            };
            log(format_args!("[nvn] present cap now {cap}{what}"));
        }
        cap
    }

    fn cap(&self, host: &PnRateHost, page: Option<&Page>) -> Cap {
        let fps = match page {
            Some(_) => self.step_cap(host, page),
            None => self.engine_cap(host),
        };
        let stepped = page.is_some() && fps != 0;
        Cap { fps, stepped }
    }

    fn fps(&self, host: &PnRateHost, page: Option<&Page>) -> i32 {
        let cap = self.cap(host, page);
        if cap.fps != 0 {
            // The game may fix its own step at 1 under a 30 cap (Breath of the Wild's override).
            let ahead = cap.fps == 30 && cap.stepped && self.hold.load(SeqCst) == 1;
            return if ahead { 60 } else { cap.fps };
        }
        let since = self.slow_since.load(SeqCst);
        let follows = self.hz.load(Relaxed) > 0 && !self.display.load(Relaxed);
        if follows && since != 0 && (host.now)().saturating_sub(since) >= SECOND {
            30
        } else {
            60
        }
    }

    /// The vsyncs a frame is held.
    fn interval(&self, host: &PnRateHost, page: Option<&Page>, game: i32) -> i32 {
        let cap = self.cap(host, page);
        let hold = self.hold.load(SeqCst);
        if cap.fps == 0 {
            return if self.display.load(Relaxed) {
                1
            } else {
                game.max(1)
            };
        }
        if cap.stepped && hold != 0 {
            hold
        } else {
            60 / cap.fps
        }
    }

    fn period(&self, host: &PnRateHost, page: Option<&Page>, game: i32) -> u64 {
        let asked = game.max(1);
        let was = self.interval.swap(asked, SeqCst);
        if asked < 2 {
            self.slow_since.store(0, SeqCst);
        } else if was < 2 {
            // Never 0, and so up to 1 ns ahead of the clock.
            self.slow_since.store((host.now)() | 1, SeqCst);
        }
        self.vsyncs_ns(self.interval(host, page, game))
    }

    fn vsyncs_ns(&self, vsyncs: i32) -> u64 {
        match self.hz.load(Relaxed) {
            hz if hz > 0 => vsyncs as u64 * SECOND / hz as u64,
            _ => 0,
        }
    }

    /// The period the acquiring thread declares to the system: the present's, except that a hold the frame step raised for late
    /// frames keeps the cap's deadline.
    ///
    /// Declaring the longer hold let the performance controller move the game to the efficiency cores at half the clock (Tears
    /// of the Kingdom on an iPhone: 3.4 to 1.5 GHz, and 65 % to 5 % on performance cores, within 10 frames of a step to 30), where
    /// 60 fps no longer fits and every trial back to it fails. A step the game fixes itself is declared as it is.
    fn deadline(&self, host: &PnRateHost, page: Option<&Page>, game: i32, period: u64) -> u64 {
        let cap = self.step_cap(host, page);
        if period == 0 || cap == 0 || page.is_some_and(|p| p.fixed.load(Relaxed) != 0) {
            return period;
        }
        let least = 60 / cap;
        if self.interval(host, page, game) > least {
            self.vsyncs_ns(least)
        } else {
            period
        }
    }

    fn present(&self, host: &PnRateHost, page: Option<&Page>, p: &PnRatePresent) -> bool {
        let gpu = || (host.gpu_ms)(p.frame.saturating_sub(GPU_BEHIND));
        // Only a game the launcher names lower rates for, presented at every vsync, with the clock its profile names
        let clocked = |p: &Page| p.elapsed.load(Relaxed) == 1;
        let right = self.display.load(Relaxed)
            && !auto_rates().is_empty()
            && page.map_or(
                !game_clock().named && (!game_clock().rows || rate_auto::clocked()),
                clocked,
            );
        let held = || page.is_some_and(|p| p.fixed.load(Relaxed) != 0) || rate_auto::held();
        let play = || (host.movie)() == 0 && !self.hot(host) && !held();
        let hz = self.hz.load(Relaxed);
        let changed = if right {
            rate_auto::frame(|| (host.now)(), gpu, hz, play)
        } else {
            rate_auto::none()
        };
        let Some(page) = page else { return changed };
        page.movie.store((host.movie)() as u32, Relaxed);
        let cap = self.step_cap(host, Some(page));
        let mut steps = self.steps.lock().unwrap_or_else(PoisonError::into_inner);
        let was = std::mem::replace(&mut steps.cap, cap);
        if cap != was {
            let why = match (was, cap) {
                (60, 30) if (host.movie)() != 0 => " (movie playing)",
                (60, 30) if self.hot(host) => " (thermal state serious)",
                _ => "",
            };
            log(format_args!(
                "[nvn] frame step cap {was} → {cap} fps at present {}{why}",
                p.present
            ));
        }
        if cap != 0 {
            self.hold.store(steps.next(host, page, cap, p), SeqCst);
        }
        changed
    }
}

static RATE: LazyLock<Rate> = LazyLock::new(Rate::default);

/// The limit a main can hold, and whether that is another one than was asked for.
fn held_limit(limit: i32, one_vsync: bool, clock_missing: bool) -> (i32, bool) {
    if limit > 0 && limit < 60 && one_vsync && clock_missing {
        (60, true)
    } else {
        (limit.max(0), false)
    }
}

/// The frame limit this main can hold at full speed, 0 = none. A game that makes a frame every vsync and whose profile names
/// a clock for its updates (`fps_step_elapsed`) counts frames as it shipped. In a main without that clock, one of a version the
/// profile has no rows for or one prepared before it had them, a limit under 60 would slow the game down by as much, so 60
/// stays. A game that shipped at 30 fps keeps its limit: there 30 is the right speed.
///
/// With [`PN_FPS_LIMIT_AUTO`] it is the rate the device holds (`rate_auto`), 30 at the most while heat holds 30 (`hot`).
/// `own`: the profile's limit (0 = none), where Auto begins in a game not played before.
///
/// `one_vsync`: the profile's `present_interval display`; the launcher says it too, as `DM_FPS_COUNTS_FRAMES`. `clocked`: the
/// main has the state page of a frame step, or memory rows of FPSLocker's.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_rate_limit(
    limit: i32,
    own: i32,
    hot: bool,
    one_vsync: bool,
    clocked: bool,
) -> i32 {
    rate_auto::limit(limit, own, clocked);
    rate_auto::cap(hot && limit == PN_FPS_LIMIT_AUTO);
    let limit = match pn_sched_rate_chosen(limit, own) {
        rate if hot && limit == PN_FPS_LIMIT_AUTO => rate.min(30),
        rate => rate,
    };
    // the launcher's word, from the app's own profile: the pack's may be an older build kit's, which knows of no clock
    let game = game_clock();
    static SAID: AtomicBool = AtomicBool::new(false);
    let (held, raised) = held_limit(
        limit,
        one_vsync || game.counts_frames,
        !clocked && game.named,
    );
    if raised && !SAID.swap(true, Relaxed) {
        log(format_args!(
            "main: frame limit {limit} fps not applied, 60 stays: this main lacks the profile's patch that keeps the game's speed under 60 fps (prepare the game again, or another version)"
        ));
    }
    held
}

/// # Safety
/// `page` must be null or the frame step's state page, 64 bytes at a multiple of 8, there as long as the process.
unsafe fn page_at(page: *mut u8) -> Option<&'static Page> {
    // SAFETY: the caller's contract; every field others write is atomic.
    unsafe { page.cast::<Page>().as_ref() }
}

/// The limit after the game's memory rows had their say, which hold some cutscenes at 30: such a stretch says nothing about
/// what the device holds. Returns it.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_rate_held(limit: i32) -> i32 {
    rate_auto::hold(limit);
    limit
}

/// The rate that `limit` stands for, whatever heat or a main allow: Auto's, or the limit itself.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_rate_chosen(limit: i32, own: i32) -> i32 {
    if limit == PN_FPS_LIMIT_AUTO {
        rate_auto::rate(own)
    } else {
        limit
    }
}

/// `DM_PRESENT_HZ` (0: presents are not paced) and `DM_PRESENT_INTERVAL` (`display`: one frame a vsync).
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_rate_config(hz: i32, display: bool) {
    rt_gpu_hal::heat::ignore(thermal_cap_off());
    RATE.hz.store(hz, Relaxed);
    RATE.display.store(display, Relaxed);
}

/// Whether heat holds the frame rates above 30 at 30.
///
/// # Safety
/// `host` must point to the host's calls.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_rate_hot(host: *const PnRateHost) -> bool {
    // SAFETY: the caller's contract.
    RATE.hot(unsafe { &*host })
}

/// The frame rate the game runs at: its cap, or what its own interval asks for.
///
/// # Safety
/// `host` as for [`pn_sched_rate_hot`]; `page`: null (no frame step) or the state page, 64 bytes at a multiple of 8, there as long
/// as the process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_rate_fps(host: *const PnRateHost, page: *mut u8) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { RATE.fps(&*host, page_at(page)) }
}

/// The vsyncs a frame is held, with the interval `game` set.
///
/// # Safety
/// As for [`pn_sched_rate_fps`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_rate_interval(
    host: *const PnRateHost,
    page: *mut u8,
    game: i32,
) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { RATE.interval(&*host, page_at(page), game) }
}

/// The time a frame is held in ns (0: presents are not paced), with the interval `game` set.
///
/// # Safety
/// As for [`pn_sched_rate_fps`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_rate_period(
    host: *const PnRateHost,
    page: *mut u8,
    game: i32,
) -> u64 {
    // SAFETY: the caller's contract.
    unsafe { RATE.period(&*host, page_at(page), game) }
}

/// The period the acquiring thread declares to the system, for a present's `period`.
///
/// # Safety
/// As for [`pn_sched_rate_fps`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_rate_deadline(
    host: *const PnRateHost,
    page: *mut u8,
    game: i32,
    period: u64,
) -> u64 {
    // SAFETY: the caller's contract.
    unsafe { RATE.deadline(&*host, page_at(page), game, period) }
}

/// At each present, before its period is taken: the frame step, and the frame rate "Auto". true = Auto chose another rate.
///
/// # Safety
/// As for [`pn_sched_rate_fps`]; `present` must point to the present.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_rate_present(
    host: *const PnRateHost,
    page: *mut u8,
    present: *const PnRatePresent,
) -> bool {
    // SAFETY: the caller's contract.
    unsafe { RATE.present(&*host, page_at(page), &*present) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[derive(Clone, Copy, Default)]
    struct World {
        now: u64,
        cap_off: bool,
        thermal: i32,
        reads: u32,
        movie: i32,
        limit: i32,
        target: i32,
        number: i32,
        engine: i32,
    }

    thread_local!(static WORLD: Cell<World> = Cell::default());

    fn set(change: impl FnOnce(&mut World)) {
        let mut w = WORLD.get();
        change(&mut w);
        WORLD.set(w);
    }

    extern "C" fn thermal() -> i32 {
        set(|w| w.reads += 1);
        WORLD.get().thermal
    }

    const HOST: PnRateHost = {
        extern "C" fn now() -> u64 {
            WORLD.get().now
        }
        extern "C" fn thermal_cap() -> bool {
            !WORLD.get().cap_off
        }
        extern "C" fn movie() -> i32 {
            WORLD.get().movie
        }
        extern "C" fn limit_step() -> i32 {
            WORLD.get().limit
        }
        extern "C" fn target() -> i32 {
            WORLD.get().target
        }
        extern "C" fn target_gen() -> i32 {
            WORLD.get().number
        }
        extern "C" fn engine() -> i32 {
            WORLD.get().engine
        }
        extern "C" fn engine_floor() -> i32 {
            0
        }
        extern "C" fn holds() -> bool {
            true
        }
        extern "C" fn gpu_ms(_: u64) -> f64 {
            -1.0
        }
        PnRateHost {
            now,
            thermal_cap,
            thermal,
            movie,
            limit_step,
            target,
            target_gen,
            engine,
            engine_floor,
            holds,
            gpu_ms,
        }
    };

    fn page(rate: f32) -> Page {
        let page = Page::default();
        page.rate.store(rate.to_bits(), Relaxed);
        page
    }

    fn rate(hz: i32, display: bool) -> Rate {
        let rate = Rate::default();
        rate.hz.store(hz, Relaxed);
        rate.display.store(display, Relaxed);
        rate
    }

    #[test]
    fn heat_holds_30_until_30_calm_seconds() {
        let (r, p) = (rate(60, false), page(60.0));
        let at = |second: u64, thermal, movie| {
            set(|w| (w.now, w.thermal, w.movie) = (second * SECOND, thermal, movie));
            r.fps(&HOST, Some(&p))
        };
        assert_eq!(at(10, 1, 0), 60, "fair");
        assert_eq!(at(12, 2, 0), 30, "serious");
        let reads = WORLD.get().reads;
        assert_eq!(
            (at(12, 0, 0), WORLD.get().reads),
            (30, reads),
            "once a second"
        );
        assert_eq!(at(13, 1, 0), 30, "calm begins");
        assert_eq!([at(14, 2, 1), at(44, 2, 1)], [30, 30], "heat in a movie");
        assert_eq!(at(45, 1, 0), 30);
        assert_eq!([at(74, 1, 0), at(75, 1, 0)], [30, 60], "from the last heat");
        assert_eq!([at(76, 3, 0), at(77, 1, 1), at(107, 1, 1)], [30; 3]);
        assert_eq!(at(107, 1, 0), 60, "cooling in a movie counts");
        at(108, 2, 0);
        p.rate.store(30f32.to_bits(), Relaxed);
        assert_eq!(
            [at(109, 0, 0), at(139, 0, 0)],
            [30, 30],
            "the target's own 30"
        );
        p.rate.store(60f32.to_bits(), Relaxed);
        assert_eq!(at(139, 0, 0), 60, "cooling at a 30 target counts");
    }

    #[test]
    fn heat_is_not_read_without_the_switch_or_a_frame_step() {
        let r = rate(60, false);
        set(|w| (w.now, w.thermal, w.cap_off) = (10 * SECOND, 3, true));
        assert_eq!(r.fps(&HOST, Some(&page(60.0))), 60);
        set(|w| w.cap_off = false);
        assert_eq!(r.fps(&HOST, None), 60);
        assert_eq!(r.fps(&HOST, Some(&page(0.0))), 60, "the frame step is off");
        let hooks = page(60.0);
        hooks.elapsed.store(1, Relaxed);
        assert_eq!(r.fps(&HOST, Some(&hooks)), 60, "hooks on the elapsed time");
        assert_eq!(WORLD.get().reads, 0);
    }

    #[test]
    fn an_engines_limiter_sets_the_interval() {
        let of = |r: &Rate, game| {
            let interval = r.interval(&HOST, None, game);
            (interval, r.period(&HOST, None, game), r.fps(&HOST, None))
        };
        set(|w| (w.target, w.engine) = (30, 1));
        let display = rate(60, true);
        assert_eq!(of(&display, 1), (2, 33_333_333, 30));
        set(|w| (w.target, w.number) = (60, 1));
        assert_eq!(of(&display, 1), (1, 16_666_666, 60), "read again");
        set(|w| w.target = 30);
        assert_eq!(of(&display, 1).0, 1, "the number did not move");
        for target in [0, 40, 45, 120] {
            set(|w| (w.target, w.number) = (target, w.number + 1));
            assert_eq!(of(&display, 2).0, 1, "{target}: the display's pacing");
            assert_eq!(of(&rate(60, false), 2).0, 2, "{target}: the game's");
        }
        assert_eq!(rate(0, false).period(&HOST, None, 2), 0, "not paced");
    }

    #[test]
    fn a_cap_nothing_makes_the_game_follow_is_not_applied() {
        for (target, game) in [(60, 2), (30, 1)] {
            set(|w| w.target = target);
            let r = rate(60, false);
            assert_eq!(
                (r.engine_cap(&HOST), r.interval(&HOST, None, game)),
                (0, game)
            );
            assert_eq!(
                r.interval(&HOST, Some(&page(60.0)), game),
                1,
                "a frame step"
            );
        }
    }

    #[test]
    fn an_interval_of_2_counts_as_30_fps_after_a_second() {
        let r = rate(60, false);
        let at = |ms: u64, game| {
            set(|w| w.now = SECOND + ms * 1_000_000);
            r.period(&HOST, None, game);
            r.fps(&HOST, None)
        };
        assert_eq!([at(0, 2), at(990, 3), at(1001, 2)], [60, 60, 30]);
        assert_eq!([at(1010, 1), at(1020, 2), at(1990, 2)], [60; 3]);
    }

    /// Frames of these lengths, one after the other: the hold after each.
    fn frames(r: &Rate, p: &Page, lengths: impl IntoIterator<Item = u64>) -> Vec<i32> {
        let mut present = 0;
        let mut frame = |ms: u64| {
            set(|w| w.now += ms * 1_000_000);
            present += 1;
            let start = WORLD.get().now;
            let now = PnRatePresent {
                present,
                frame: present,
                start,
                waited: 0,
            };
            r.present(&HOST, Some(p), &now);
            r.hold.load(SeqCst)
        };
        lengths.into_iter().map(&mut frame).collect()
    }

    #[test]
    fn late_frames_raise_the_hold_but_not_the_deadline() {
        let (r, p) = (rate(60, false), page(60.0));
        set(|w| w.now = SECOND);
        assert_eq!(frames(&r, &p, [16, 16, 33, 33, 33]), [1, 1, 1, 1, 2]);
        let page = Some(&p);
        assert_eq!(r.interval(&HOST, page, 1), 2);
        let period = r.period(&HOST, page, 1);
        assert_eq!(period, 33_333_333);
        assert_eq!(r.deadline(&HOST, page, 1, period), 16_666_666);
        p.fixed.store(2, Relaxed);
        assert_eq!(r.deadline(&HOST, page, 1, period), period, "the game's own");
        assert_eq!(p.step.load(Relaxed), 3, "2, and late time paid back");
    }

    #[test]
    fn a_main_without_its_clock_is_not_slowed_down() {
        let held = |limit, one_vsync, clock_missing| held_limit(limit, one_vsync, clock_missing).0;
        assert_eq!([held(30, true, true), held(45, true, true)], [60; 2]);
        assert_eq!([held(30, true, false), held(30, false, true)], [30; 2]);
        assert_eq!([held(60, true, true), held(120, true, true)], [60, 120]);
        assert_eq!([held(0, true, true), held(-1, true, true)], [0; 2]);
    }

    #[test]
    fn a_game_that_steps_by_1_under_a_30_cap_shows_60() {
        let (r, p) = (rate(60, false), page(30.0));
        set(|w| w.now = SECOND);
        frames(&r, &p, [33, 33]);
        assert_eq!(r.fps(&HOST, Some(&p)), 30);
        p.fixed.store(1, Relaxed);
        frames(&r, &p, [16]);
        assert_eq!(r.fps(&HOST, Some(&p)), 60);
    }

    #[test]
    fn a_limit_holds_below_the_cap_only() {
        let (r, p) = (rate(60, false), page(30.0));
        for (limit, cap) in [(0, 30), (60, 30), (20, 20)] {
            set(|w| w.limit = limit);
            assert_eq!(r.step_cap(&HOST, Some(&p)), cap);
        }
    }
}
