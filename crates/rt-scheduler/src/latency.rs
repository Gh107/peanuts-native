// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_VK_LATENCY`: how long input takes to reach the screen, measured while someone plays.
//!
//! `1` only measures. `2` also compares the present thread's CPU wait for the game's frame
//! (`DM_VK_PRESENT_PREWAIT`) with leaving it out, `3` to `5` the options of [`crate::pacing`]
//! one at a time, `6` all four at once, `7` the wait with the copy in the queue's order
//! (`DM_VK_PRESENT_ORDER`, [`crate::present_policy`]). Play is uneven, so no two long averages are
//! compared: the setting changes every few seconds, in random order, and each stretch is compared
//! only with the one beside it. The C side passes tickets and `CLOCK_MONOTONIC` times.

use crate::drain;
use crate::pacing::{DRAIN, EARLY, PREDICT, Pacer, QUEUE_LIMIT};
use std::collections::VecDeque;
use std::ffi::c_char;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

const MS: u64 = 1_000_000;
/// After a change of setting, the frames still queued under the old one and the display's phase.
const SETTLE_NS: u64 = 1000 * MS;
const STRETCH_NS: u64 = 3000 * MS;
/// A longer gap is a loading screen or a pause. It ends the pair and is counted.
const PAUSE_NS: u64 = 500 * MS;
/// Display times arrive some frames late.
const LAG: u64 = 32;
const RING: usize = 128;
const MIN_FRAMES: usize = 30;
const MIN_INPUTS: usize = 5;
/// The only counts of pairs at which a result is given. Each look gets a quarter of the 5 %
/// error, so looking again does not turn noise into a result.
const LOOKS: [usize; 4] = [15, 30, 60, 120];
const LOOK_ERROR: f64 = 0.05 / LOOKS.len() as f64;
/// A range within this of zero is no difference anybody needs to wait for.
const SAME_MS: f64 = 0.5;
/// This many unusable pairs in a row, for the same reason, end the comparison.
const GIVE_UP: u32 = 10;
/// A stick has moved once an axis is this far from where it was last counted (of 32767).
const STICK_STEP: i32 = 4096;

#[derive(Clone, Copy, Default)]
struct Frame {
    ticket: u64,
    /// The first controller read since the present before, 0 = none.
    read: u64,
    /// The oldest press or stick move those reads picked up, 0 = none.
    input: u64,
    queued: u64,
    shown: u64,
    pair: u64,
    side: usize,
    settled: bool,
    /// The compared option had something to do: a CPU wait to leave out, a wait or sleep of its own.
    usable: bool,
    draws: u64,
}

/// One setting's frames in a pair: side 0 is without the compared option, side 1 with it.
#[derive(Default)]
struct Side {
    read: Vec<f64>,
    input: Vec<f64>,
    queue: Vec<f64>,
    draws: Vec<f64>,
    usable: usize,
    frames: usize,
}

#[derive(Default)]
struct Pair {
    id: u64,
    sides: [Side; 2],
}

/// Over the whole run, pairs that were not used included.
#[derive(Clone, Copy, Default)]
struct Bad {
    stutters: u32,
    pauses: u32,
    untimed: u32,
}

/// What `DM_VK_LATENCY` compares: the two sides' names, the result's words, the pacing options.
struct Compared {
    sides: [&'static str; 2],
    with: &'static str,
    /// Leaves the CPU wait out.
    wait: bool,
    options: u32,
}

const fn option(with: &'static str, wait: bool, options: u32) -> Compared {
    Compared {
        sides: ["off", "on"],
        with,
        wait,
        options,
    }
}

/// From `DM_VK_LATENCY=2` on.
const COMPARED: [Compared; 6] = [
    Compared {
        sides: ["wait", "no wait"],
        ..option("without the wait", true, 0)
    },
    option("with the queue limit", false, QUEUE_LIMIT),
    option("with the early handoff", false, EARLY),
    option("with input prediction", false, PREDICT),
    option("with all four", true, QUEUE_LIMIT | EARLY | PREDICT),
    Compared {
        sides: ["wait", "order"],
        ..option("in the queue's order", true, 0)
    },
];
pub const MODES: u32 = 1 + COMPARED.len() as u32;

pub struct Latency {
    hud_only: bool,
    latest_shown: u64,
    latest_delay: u64,
    compared: Option<&'static Compared>,
    rng: u64,
    ring: Box<[Frame; RING]>,
    // the game's side
    pads: [(u64, [i32; 4], u64); 9],
    read: u64,
    input: u64,
    last: u64,
    limit: i32,
    pair: u64,
    first: usize,
    half: usize,
    began: u64,
    broken: Vec<u64>,
    // the report's side
    retired: u64,
    open: Pair,
    prev: (u64, u64),
    gaps: VecDeque<u64>,
    bad: [Bad; 2],
    diffs: [Vec<f64>; 3],
    skipped: [u32; 4],
    streak: (usize, u32),
    done: Option<String>,
    lines: u32,
}

const REASONS: [&str; 4] = [
    "interrupted",
    "too few frames with a controller read and a display time",
    "the scene's draws changed",
    "the option had nothing to do",
];

fn percentile(v: &mut [f64], p: usize) -> Option<f64> {
    v.sort_unstable_by(f64::total_cmp);
    v.get(v.len() * p / 100).copied()
}

/// The median of `v` and the range it lies in, for the given chance of error, from the values'
/// order alone: uneven play has no neat distribution to assume. `None`: too few values.
pub fn median_range(v: &[f64], error: f64) -> Option<(f64, f64, f64)> {
    let mut v = v.to_vec();
    v.sort_unstable_by(f64::total_cmp);
    let n = v.len();
    let mut chance = 0.5f64.powi(n as i32);
    let mut below = 0.0;
    let mut k = 0;
    while k < n / 2 && below + chance <= error / 2.0 {
        below += chance;
        chance *= (n - k) as f64 / (k + 1) as f64;
        k += 1;
    }
    (k > 0).then(|| ((v[(n - 1) / 2] + v[n / 2]) / 2.0, v[k - 1], v[n - k]))
}

impl Latency {
    pub fn new(mode: u32, seed: u64) -> Self {
        let mut l = Latency {
            hud_only: false,
            latest_shown: 0,
            latest_delay: 0,
            compared: (mode as usize).checked_sub(2).and_then(|i| COMPARED.get(i)),
            rng: seed | 1,
            ring: Box::new([Frame::default(); RING]),
            pads: Default::default(),
            read: 0,
            input: 0,
            last: 0,
            limit: 0,
            pair: 0,
            first: 0,
            half: 0,
            began: 0,
            broken: Vec::new(),
            retired: 0,
            open: Pair::default(),
            prev: (0, 0),
            gaps: VecDeque::new(),
            bad: Default::default(),
            diffs: Default::default(),
            skipped: [0; 4],
            streak: (0, 0),
            done: None,
            lines: 0,
        };
        l.next_pair(0);
        l
    }

    fn comparing(&self) -> bool {
        self.compared.is_some() && self.done.is_none()
    }

    fn next_pair(&mut self, now: u64) {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.pair += 1;
        self.first = (self.rng >> 40) as usize & 1;
        self.half = 0;
        self.began = now;
    }

    fn side(&self) -> usize {
        if self.comparing() {
            self.first ^ self.half
        } else {
            0
        }
    }

    /// The pacing options of the coming frame: the player's own, but for the compared ones. No
    /// hold falls into a comparison: what it brings stays for the stretches after it.
    pub fn options(&self, own: u32) -> u32 {
        match self.compared {
            Some(c) if self.done.is_none() => {
                own & !(c.options | DRAIN) | if self.side() == 1 { c.options } else { 0 }
            }
            _ => own,
        }
    }

    /// A controller's state arrived: a new press, or a stick that moved, starts the clock.
    pub fn pad(&mut self, source: usize, buttons: u64, at: [i32; 4], now: u64) {
        let Some((held, sticks, since)) = self.pads.get_mut(source) else {
            return;
        };
        let moved = (0..4).any(|i| (at[i] - sticks[i]).abs() >= STICK_STEP);
        if (buttons & !*held & 0xffff != 0 || moved) && *since == 0 {
            *since = now;
        }
        *held = buttons;
        if moved {
            *sticks = at;
        }
    }

    /// The game reads these players' controllers (bit per player; player 1's include the
    /// on-screen controls).
    pub fn poll(&mut self, players: u32, now: u64) {
        if self.read == 0 {
            self.read = now;
        }
        let sources = players | ((players & 1) * 0x100);
        for (i, (_, _, since)) in self.pads.iter_mut().enumerate() {
            if sources >> i & 1 != 0 && *since != 0 {
                if self.input == 0 || *since < self.input {
                    self.input = *since;
                }
                *since = 0;
            }
        }
    }

    /// The game presents. `draws` counts from the start of the run. `acted`: a pacing option did
    /// something in this frame.
    pub fn present(&mut self, ticket: u64, draws: u64, limit: i32, acted: bool, now: u64) {
        // The overlay may start mid-run. It needs only the input-to-present association,
        // without diagnostic comparison windows or a backlog of tickets to retire.
        if self.hud_only {
            self.ring[ticket as usize % RING] = Frame {
                ticket,
                input: std::mem::take(&mut self.input),
                ..Frame::default()
            };
            return;
        }
        let gap = now.saturating_sub(self.last);
        if self.last == 0 {
            self.began = now;
        } else if gap > PAUSE_NS || limit != self.limit {
            if gap > PAUSE_NS {
                self.bad[self.side()].pauses += 1;
            }
            self.broken.push(self.pair);
            self.next_pair(now);
        } else if now.saturating_sub(self.began) >= SETTLE_NS + STRETCH_NS {
            if self.half == 0 {
                self.half = 1;
                self.began = now;
            } else {
                self.next_pair(now);
            }
        }
        self.last = now;
        self.limit = limit;
        self.ring[ticket as usize % RING] = Frame {
            ticket,
            read: std::mem::take(&mut self.read),
            input: std::mem::take(&mut self.input),
            pair: self.pair,
            side: self.side(),
            settled: now.saturating_sub(self.began) >= SETTLE_NS,
            usable: acted && self.compared.is_some_and(|c| c.options != 0),
            draws,
            ..Frame::default()
        };
    }

    fn frame(&mut self, ticket: u64) -> Option<&mut Frame> {
        let f = &mut self.ring[ticket as usize % RING];
        (ticket != 0 && f.ticket == ticket).then_some(f)
    }

    /// Whether this frame's CPU wait stays. `usable`: it would wait, and nothing else decides.
    pub fn wait(&mut self, ticket: u64, usable: bool) -> bool {
        if !self.compared.is_some_and(|c| c.wait) {
            return true;
        }
        let Some(f) = self.frame(ticket) else {
            return true;
        };
        f.usable |= usable;
        !(usable && f.side == 1)
    }

    pub fn queued(&mut self, ticket: u64, now: u64) {
        if let Some(f) = self.frame(ticket) {
            f.queued = now;
        }
    }

    /// The display showed present `id` (the ticket's low 32 bits).
    pub fn shown(&mut self, id: u32, at: u64) {
        let f = &mut self.ring[id as usize % RING];
        if id != 0 && f.ticket as u32 == id {
            f.shown = at;
            if f.input != 0 && at > f.input && at > self.latest_shown {
                self.latest_shown = at;
                self.latest_delay = at - f.input;
            }
        }
    }

    /// The present thread is through with `ticket`. Returns the lines to log, mostly none.
    pub fn report(&mut self, ticket: u64) -> Option<String> {
        if self.hud_only {
            return None;
        }
        let mut out = None;
        while self.retired + LAG < ticket {
            self.retired += 1;
            let f = self.ring[self.retired as usize % RING];
            if f.ticket != self.retired {
                continue;
            }
            if f.pair != self.open.id {
                let next = Pair {
                    id: f.pair,
                    ..Pair::default()
                };
                let pair = std::mem::replace(&mut self.open, next);
                if pair.id != 0 {
                    let line = self.close(pair);
                    out = Some(out.map_or(line.clone(), |o: String| o + "; " + &line));
                }
            }
            self.retire(f);
        }
        out
    }

    fn retire(&mut self, f: Frame) {
        let ms =
            |to: u64, from: u64| (from != 0 && to > from).then(|| (to - from) as f64 / MS as f64);
        let (last_shown, last_draws) = self.prev;
        if f.shown == 0 {
            self.bad[f.side].untimed += 1;
        } else if last_shown != 0 && f.shown > last_shown {
            let gap = f.shown - last_shown;
            if gap <= PAUSE_NS {
                // against the pace just before it, whatever that was
                let mut usual: Vec<_> = self.gaps.iter().copied().collect();
                usual.sort_unstable();
                if usual.len() >= 8 && gap * 2 > usual[usual.len() / 2] * 3 {
                    self.bad[f.side].stutters += 1;
                }
                self.gaps.push_back(gap);
                if self.gaps.len() > 31 {
                    self.gaps.pop_front();
                }
            }
        }
        self.prev = (f.shown, f.draws);
        if !f.settled {
            return;
        }
        let s = &mut self.open.sides[f.side];
        s.frames += 1;
        s.usable += usize::from(f.usable);
        s.read.extend(ms(f.shown, f.read));
        s.input.extend(ms(f.shown, f.input));
        s.queue.extend(ms(f.shown, f.queued));
        s.draws.push(f.draws.saturating_sub(last_draws) as f64);
    }

    fn close(&mut self, mut pair: Pair) -> String {
        let broken = self.broken.contains(&pair.id);
        self.broken.retain(|&id| id > pair.id);
        let mut line = String::from("latency:");
        let compared = self.compared.unwrap_or(&COMPARED[0]);
        let mut p50 = [[None; 2]; 3];
        for (i, s) in pair.sides.iter_mut().enumerate() {
            if s.frames == 0 {
                continue;
            }
            // Without a comparison the wait is as the player set it: no side to name.
            if let Some(c) = self.compared {
                let _ = write!(line, " [{}]", c.sides[i]);
            }
            let _ = write!(line, " frames={}", s.frames);
            for (k, (name, v)) in [("read", &mut s.read), ("input", &mut s.input)]
                .into_iter()
                .enumerate()
            {
                if let (Some(mid), Some(high)) = (percentile(v, 50), percentile(v, 95)) {
                    let _ = write!(line, " {name}_shown={mid:.1}/{high:.1}/{}", v.len());
                    if v.len() >= [MIN_FRAMES, MIN_INPUTS][k] {
                        p50[k][i] = Some(mid);
                        if k == 0 {
                            p50[2][i] = Some(high);
                        }
                    }
                }
            }
            if let Some(q) = percentile(&mut s.queue, 50) {
                let _ = write!(line, " queue_shown={q:.1}");
            }
        }
        if !self.comparing() {
            self.lines += 1;
            if let Some(done) = self.done.as_ref().filter(|_| self.lines % 8 == 0) {
                let _ = write!(line, "; {done}");
            }
            return line;
        }

        let [a, b] = &mut pair.sides;
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
        let (da, db) = (mean(&a.draws), mean(&b.draws));
        // The CPU wait is there on both sides, nearly always. A pacing option acts on its own
        // side, and only where there is time to gain.
        let unused = if compared.options == 0 {
            [a, b].iter().any(|s| s.usable * 10 < s.frames * 9)
        } else {
            b.usable * 10 < b.frames
        };
        let reason = if broken {
            Some(0)
        } else if p50[0].contains(&None) {
            Some(1)
        } else if da.max(db) > da.min(db) * 1.25 + 1.0 {
            Some(2)
        } else if unused {
            Some(3)
        } else {
            None
        };
        if let Some(r) = reason {
            self.skipped[r] += 1;
            let _ = write!(line, " not used: {}", REASONS[r]);
            // Interruptions and scene changes are play. The other two are about the device.
            if r == 1 || r == 3 {
                self.streak = (
                    r,
                    if self.streak.0 == r {
                        self.streak.1 + 1
                    } else {
                        1
                    },
                );
                if self.streak.1 == GIVE_UP {
                    let n = self.diffs[0].len();
                    self.finish(
                        &mut line,
                        format!("no result: {} ({n} pairs used)", REASONS[r]),
                    );
                }
            }
            return line;
        }
        self.streak = (0, 0);
        for (k, [a, b]) in p50.into_iter().enumerate() {
            if let (Some(a), Some(b)) = (a, b) {
                self.diffs[k].push(b - a);
            }
        }
        let n = self.diffs[0].len();
        let Some((mid, low, high)) = median_range(&self.diffs[0], LOOK_ERROR) else {
            return line;
        };
        let last = n == LOOKS[LOOKS.len() - 1];
        let verdict = if !LOOKS.contains(&n) {
            None
        } else if high < 0.0 {
            Some(format!("faster {}", compared.with))
        } else if low > 0.0 {
            Some(format!("slower {}", compared.with))
        } else if last || (low > -SAME_MS && high < SAME_MS) {
            Some("no clear difference".into())
        } else {
            None
        };
        if let Some(v) = verdict {
            self.finish(&mut line, format!("result: {v}"));
        } else if n % 5 == 0 {
            let _ = write!(
                line,
                "; so far, not a result: {mid:+.1} ms ({low:+.1} to {high:+.1}) over {n} pairs"
            );
        }
        line
    }

    fn finish(&mut self, line: &mut String, result: String) {
        let mut s = format!("comparison ended, {result}");
        for (name, d) in ["read_shown", "input_shown", "read_shown p95"]
            .iter()
            .zip(&self.diffs)
        {
            if let Some((mid, low, high)) = median_range(d, LOOK_ERROR) {
                let n = d.len();
                let _ = write!(
                    s,
                    "; {name} {mid:+.1} ms ({low:+.1} to {high:+.1}, {n} pairs)"
                );
            }
        }
        let [a, b] = self.bad;
        let [off, on] = self.compared.unwrap_or(&COMPARED[0]).sides;
        let _ = write!(
            s,
            "; {} / {} over the whole run: stutters {} / {}, pauses {} / {}, frames without a display time {} / {}; pairs not used:",
            off, on, a.stutters, b.stutters, a.pauses, b.pauses, a.untimed, b.untimed
        );
        for (r, n) in REASONS.iter().zip(self.skipped) {
            let _ = write!(s, " {n} {r},");
        }
        s.pop();
        let _ = write!(line, "; {s}");
        self.done = Some(s);
    }
}

// ---- The C side ----

static HUD: AtomicBool = AtomicBool::new(false);
/// `DM_VK_LATENCY` is on, or a pacing option.
static ON: AtomicBool = AtomicBool::new(false);
/// The player's own pacing options.
static OPTIONS: AtomicU32 = AtomicU32::new(0);
/// The rest of the frame limiter's wait, for after the present.
static HANDED: AtomicU64 = AtomicU64::new(0);
static STATE: Mutex<Option<Latency>> = Mutex::new(None);
static PACER: Mutex<Option<Paced>> = Mutex::new(None);

#[derive(Default)]
struct Paced {
    pacer: Pacer,
    /// For the coming frame.
    options: u32,
    acted: bool,
}

fn state() -> MutexGuard<'static, Option<Latency>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn pacer() -> MutexGuard<'static, Option<Paced>> {
    PACER.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether any of it is on: the other calls are for then only.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_on() -> bool {
    ON.load(Relaxed) || HUD.load(Relaxed)
}

/// Latest controller or touch change to actual presentation in ns, zero when stale or unavailable.
pub fn pn_sched_latency_hud(enabled: bool, now: u64) -> u64 {
    let mut current = state();
    if !enabled {
        HUD.store(false, Relaxed);
        if current.as_ref().is_some_and(|l| l.hud_only) {
            *current = None;
        }
        return 0;
    }
    let l = current.get_or_insert_with(|| {
        let mut l = Latency::new(1, now);
        l.hud_only = true;
        l
    });
    HUD.store(true, Relaxed);
    if now >= l.latest_shown && now - l.latest_shown <= 3_000_000_000 {
        l.latest_delay
    } else {
        0
    }
}

/// cbindgen:ignore
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_systemLatency(
    _env: *mut core::ffi::c_void,
    _class: *mut core::ffi::c_void,
    enabled: u8,
    now: i64,
) -> i64 {
    pn_sched_latency_hud(enabled != 0, now as u64) as i64
}

/// Once, before the first present. `mode`: `DM_VK_LATENCY`; `options`: the pacing options that
/// are on; `now` also seeds the order.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_start(mode: u32, options: u32, now: u64) {
    if (1..=MODES).contains(&mode) {
        *state() = Some(Latency::new(mode, now));
    }
    if options != 0 || mode > 2 {
        OPTIONS.store(options, Relaxed);
        *pacer() = Some(Paced::default());
    }
    ON.store(mode != 0 || options != 0, Relaxed);
}

/// The on-screen controls, read with player 1's controller.
pub const PN_LATENCY_TOUCH_PAD: u32 = 8;

/// A controller's new state. `source`: the player from 0, or `PN_LATENCY_TOUCH_PAD`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_pad(
    source: u32,
    buttons: u64,
    lx: i32,
    ly: i32,
    rx: i32,
    ry: i32,
    now: u64,
) {
    if let Some(l) = state().as_mut() {
        l.pad(source as usize, buttons, [lx, ly, rx, ry], now);
    }
}

/// The game reads the controllers of these players (a bit each), or other input (0).
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_poll(players: u32, now: u64) {
    if let Some(p) = pacer().as_mut() {
        p.pacer.input(now);
    }
    if players != 0
        && let Some(l) = state().as_mut()
    {
        l.poll(players, now);
    }
}

/// The game asks for the image of its next frame. `apart`: local play or frame generation, which
/// pace themselves. True: hold it until the present thread took the last present.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_hold(apart: bool) -> bool {
    let own = OPTIONS.load(Relaxed);
    let options = state().as_ref().map_or(own, |l| l.options(own));
    pacer().as_mut().is_some_and(|p| {
        p.options = if apart { 0 } else { options };
        p.options & QUEUE_LIMIT != 0
    })
}

/// The game's next frame begins, after a sleep here if input prediction asks for one. `period`:
/// the present period in ns; `frame`: the frame count, for `gpu_ms` (below 0: not known);
/// `held`: the queue limit made it wait.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_acquired(
    now: u64,
    period: u64,
    frame: u64,
    gpu_ms: Option<extern "C" fn(u64) -> f64>,
    held: bool,
) {
    let gpu = gpu_ms.map_or(0, |ms| {
        (frame.saturating_sub(16)..frame)
            .rev()
            .map(|f| ms(f))
            .find(|&ms| ms > 0.0)
            .map_or(0, |ms| (ms * MS as f64) as u64)
    });
    let sleep = {
        let mut p = pacer();
        let Some(p) = p.as_mut() else { return };
        p.acted |= held;
        let options = p.options;
        p.pacer.acquire(now, period, gpu, options)
    };
    if sleep == 0 {
        return;
    }
    let began = Instant::now();
    std::thread::sleep(Duration::from_nanos(sleep));
    if let Some(p) = pacer().as_mut() {
        p.acted = true;
        let slip = p
            .pacer
            .started(sleep, now + began.elapsed().as_nanos() as u64);
        if slip != 0 {
            drain::slip(slip);
        }
    }
}

/// The frame limiter would wait from `now` until `wake` (0: not at all), its next deadline is
/// `next`, moved here after a hold. Returns until when to wait before the present;
/// `pn_sched_latency_handed` has the rest.
///
/// # Safety
/// `next` points to a writable `u64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_latency_limit(
    now: u64,
    next: *mut u64,
    period: u64,
    mut wake: u64,
) -> u64 {
    let mut p = pacer();
    let Some(p) = p.as_mut() else { return wake };
    // SAFETY: the caller's contract.
    let next = unsafe { &mut *next };
    if let Some(moved) = p.pacer.slipped(now, period) {
        (*next, wake) = moved;
    }
    let lead = p.pacer.limit(now, *next, period, wake, p.options);
    if lead == 0 {
        return wake;
    }
    p.acted = true;
    HANDED.store(wake, Relaxed);
    wake - lead
}

/// The game's present was handed over: until when its thread still waits, 0 = not at all.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_handed() -> u64 {
    if ON.load(Relaxed) {
        HANDED.swap(0, Relaxed)
    } else {
        0
    }
}

/// The game's present got `ticket`. `draws`: since the start; `limit`: the frame limit.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_present(ticket: u64, draws: u64, limit: i32, now: u64) {
    let acted = pacer().as_mut().is_some_and(|p| {
        p.pacer.present(ticket, now);
        std::mem::take(&mut p.acted)
    });
    if let Some(l) = state().as_mut() {
        l.present(ticket, draws, limit, acted, now);
    }
}

/// The replay handed work to the queue. `draws`: since the start.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_draw(draws: u64, now: u64) {
    if let Some(p) = pacer().as_mut() {
        p.pacer.draw(draws, now);
    }
}

/// The replay handed over all of the frame of `ticket`, `fence` last.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_recorded(ticket: u64, fence: u64) {
    if let Some(p) = pacer().as_mut() {
        p.pacer.recorded(ticket, fence);
    }
}

/// The GPU reached `fence`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_done(fence: u64, now: u64) {
    if let Some(p) = pacer().as_mut() {
        p.pacer.done(fence, now);
    }
}

/// Whether the present thread keeps its CPU wait for this frame. `usable`: it would wait, and no
/// other setting decides that.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_wait(ticket: u64, usable: bool) -> bool {
    state().as_mut().is_none_or(|l| l.wait(ticket, usable))
}

/// The copy of the frame was submitted, and `now` its present returned.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_queued(ticket: u64, submitted: u64, now: u64) {
    if let Some(p) = pacer().as_mut() {
        p.pacer.copied(ticket, submitted, now);
    }
    if let Some(l) = state().as_mut() {
        l.queued(ticket, now);
    }
}

/// The driver's display time for a present. `refresh`: the panel's measured period, 0 = not known.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_shown(id: u32, at: u64, refresh: u64) {
    if let Some(p) = pacer().as_mut() {
        p.pacer.shown(id, at, refresh);
    }
    if let Some(l) = state().as_mut() {
        l.shown(id, at);
    }
}

/// The present thread is through with `ticket`. True: `text` holds a line to log.
///
/// # Safety
/// `text` points to `size` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_latency_report(
    ticket: u64,
    text: *mut c_char,
    size: usize,
) -> bool {
    let note = pacer().as_mut().and_then(|p| p.pacer.drain.note());
    let line = state().as_mut().and_then(|l| l.report(ticket));
    let line = match (line, note) {
        (Some(line), Some(note)) => line + "; " + &note,
        (Some(line), None) | (None, Some(line)) => line,
        (None, None) => return false,
    };
    if text.is_null() || size == 0 {
        return false;
    }
    let n = line.len().min(size - 1); // ASCII
    // SAFETY: the caller's contract; n + 1 <= size.
    unsafe {
        std::ptr::copy_nonoverlapping(line.as_ptr(), text.cast(), n);
        *text.add(n) = 0;
    }
    true
}
