// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_VK_LATENCY`: how long input takes to reach the screen, measured while someone plays.
//!
//! `1` only measures. `2` also compares the present thread's CPU wait for the game's frame
//! (`DM_VK_PRESENT_PREWAIT`) with leaving it out. Play is uneven, so no two long averages are
//! compared: the setting changes every few seconds, in random order, and each stretch is compared
//! only with the one beside it. The C side passes tickets and `CLOCK_MONOTONIC` times.

use std::collections::VecDeque;
use std::ffi::c_char;
use std::fmt::Write;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard};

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
    /// The CPU wait was there to be left out.
    usable: bool,
    draws: u64,
}

/// One setting's frames in a pair: side 0 waits, side 1 does not.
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

pub struct Latency {
    compare: bool,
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
    "the wait was not there to leave out",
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
            compare: mode == 2,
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
        self.compare && self.done.is_none()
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

    /// The game presents. `draws` counts from the start of the run.
    pub fn present(&mut self, ticket: u64, draws: u64, limit: i32, now: u64) {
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
        let Some(f) = self.frame(ticket) else {
            return true;
        };
        f.usable = usable;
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
        }
    }

    /// The present thread is through with `ticket`. Returns the lines to log, mostly none.
    pub fn report(&mut self, ticket: u64) -> Option<String> {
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
        let mut p50 = [[None; 2]; 3];
        for (i, s) in pair.sides.iter_mut().enumerate() {
            if s.frames == 0 {
                continue;
            }
            // Without a comparison the wait is as the player set it: no side to name.
            if self.compare {
                let _ = write!(line, " [{}]", ["wait", "no wait"][i]);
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
        let unused = |s: &Side| s.usable * 10 < s.frames * 9;
        let reason = if broken {
            Some(0)
        } else if p50[0].contains(&None) {
            Some(1)
        } else if da.max(db) > da.min(db) * 1.25 + 1.0 {
            Some(2)
        } else if unused(a) || unused(b) {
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
            Some("faster without the wait")
        } else if low > 0.0 {
            Some("slower without the wait")
        } else if last || (low > -SAME_MS && high < SAME_MS) {
            Some("no clear difference")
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
        let _ = write!(
            s,
            "; wait / no wait over the whole run: stutters {} / {}, pauses {} / {}, frames without a display time {} / {}; pairs not used:",
            a.stutters, b.stutters, a.pauses, b.pauses, a.untimed, b.untimed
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

static MODE: AtomicU32 = AtomicU32::new(0);
static STATE: Mutex<Option<Latency>> = Mutex::new(None);

fn state() -> MutexGuard<'static, Option<Latency>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether `DM_VK_LATENCY` is on: the other calls are for then only.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_on() -> bool {
    MODE.load(Relaxed) != 0
}

/// Once, before the first present. `mode`: `DM_VK_LATENCY`; `now` also seeds the order.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_start(mode: u32, now: u64) {
    if matches!(mode, 1 | 2) {
        *state() = Some(Latency::new(mode, now));
        MODE.store(mode, Relaxed);
    }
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

/// The game reads the controllers of these players (a bit each).
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_poll(players: u32, now: u64) {
    if let Some(l) = state().as_mut() {
        l.poll(players, now);
    }
}

/// The game's present got `ticket`. `draws`: since the start; `limit`: the frame limit.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_present(ticket: u64, draws: u64, limit: i32, now: u64) {
    if let Some(l) = state().as_mut() {
        l.present(ticket, draws, limit, now);
    }
}

/// Whether the present thread keeps its CPU wait for this frame. `usable`: it would wait, and no
/// other setting decides that.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_wait(ticket: u64, usable: bool) -> bool {
    state().as_mut().is_none_or(|l| l.wait(ticket, usable))
}

/// The frame went to the presentation engine.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_queued(ticket: u64, now: u64) {
    if let Some(l) = state().as_mut() {
        l.queued(ticket, now);
    }
}

/// The driver's display time for a present.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_shown(id: u32, at: u64) {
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
    let Some(line) = state().as_mut().and_then(|l| l.report(ticket)) else {
        return false;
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
