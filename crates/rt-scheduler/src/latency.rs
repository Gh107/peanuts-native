// SPDX-License-Identifier: GPL-3.0-only
//! Predict the next FIFO handoff from completed presents. Only spend slack when
//! the producer is ahead. Never change the game's clock, fences or frame order.

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnLatency {
    pub period_ns: u64,
    pub work_ns: u64,
    pub guard_ns: u64,
    pub samples: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnLatencyInput {
    pub now_ns: u64,
    pub period_ns: u64,
    pub previous_start_ns: u64,
    pub production_ns: u64,
    pub gpu_ns: u64,
    pub returned_ns: u64,
    pub pending: u32,
    pub missed: bool,
}

impl PnLatency {
    /// An absolute monotonic wake time, or zero to start immediately.
    pub fn step(&mut self, i: PnLatencyInput) -> u64 {
        let p = i.period_ns;
        if !(5_000_000..=50_000_000).contains(&p)
            || self.period_ns.abs_diff(p) > p / 50
            || i.previous_start_ns == 0
            || i.now_ns <= i.previous_start_ns
            || i.now_ns - i.previous_start_ns > 3 * p
            || i.production_ns == 0
            || i.production_ns > 2 * p
        {
            *self = Self {
                period_ns: p,
                ..Self::default()
            };
            return 0;
        }
        // CPU and GPU can overlap between frames. Budget for the slower stage,
        // react immediately to spikes and decay conservatively after them.
        let cost = i.production_ns.max(i.gpu_ns).min(2 * p);
        self.work_ns = cost.max((self.work_ns * 7 + cost) / 8);
        self.samples = self.samples.saturating_add(1);
        let floor = (p / 16).max(500_000);
        if i.missed || cost >= p - floor {
            self.guard_ns = p / 3;
            self.samples = 0;
            return 0;
        }
        self.guard_ns = self.guard_ns.saturating_sub(p / 128).max(floor);
        // A return is a queue handoff, never evidence of scanout. If the
        // consumer caught up or feedback stalled, leave pacing to the game.
        if self.samples < 8
            || i.pending == 0
            || i.returned_ns == 0
            || i.returned_ns > i.now_ns
            || i.now_ns - i.returned_ns > 2 * p
        {
            return 0;
        }
        // Allow at most an eighth of a period of phase adjustment per frame.
        // A hard previous_start + period ceiling would pin an already paced
        // producer to its original phase forever, even with a full FIFO.
        let target = i
            .returned_ns
            .saturating_add(p * u64::from(i.pending.min(2)))
            .saturating_sub(self.work_ns + self.guard_ns)
            .min(i.previous_start_ns.saturating_add(p + p / 8))
            .min(
                i.now_ns
                    .saturating_add(p.saturating_sub(self.work_ns + self.guard_ns)),
            );
        if target.saturating_sub(i.now_ns) < 200_000 {
            0
        } else {
            target
        }
    }
}

use std::cell::RefCell;
use std::ffi::{CString, c_char};
use std::fmt::Write;
use std::sync::{LazyLock, Mutex, MutexGuard};

const WINDOW: u64 = 120;
const LAG: u64 = 16;
const RING: usize = 256;

/// Capacity of the standalone benchmark's draw command buffer.
pub const PN_LATENCY_MAX_DRAWS: u32 = 64;

/// Same workload for both drivers and both scheduling modes. The first draw
/// must stay unchanged for the ordinary graphics self-test readback checks.
#[repr(C)]
pub struct PnLatencyScene {
    pub draws: u32,
    pub instances: u32,
    pub green: bool,
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_scene(frame: u32) -> PnLatencyScene {
    let (draws, instances) = match frame {
        240..360 => (PN_LATENCY_MAX_DRAWS, 1),
        360..480 => (1, 64),
        480..600 if frame % 15 == 0 => (1, 128),
        _ => (1, 1),
    };
    PnLatencyScene {
        draws,
        instances,
        green: frame / 30 % 2 == 1,
    }
}

#[derive(Clone, Copy, Default)]
struct Frame {
    ticket: u64,
    frame: u64,
    start: u64,
    first_poll: u64,
    draw: u64,
    sample: u64,
    reserve: u64,
    submit: u64,
    returned: u64,
    shown: u64,
    period: u64,
    wait: u64,
    acquire: u64,
    gpu_wait: u64,
    gpu: u64,
    pending: u32,
    limit: Limit,
    decision: &'static str,
    render_room: Option<u64>,
}

// Predict when the first draw must reach Vulkan to leave GPU time before
// the copy. The presentation thread typically trails the producer by a ticket.
// Bound the prediction by both the observed copy phase and the host limit.
#[derive(Default)]
struct SubmissionPacer {
    poll_offset: u64,
    poll_draw: u64,
    gpu: u64,
    copy_offset: Option<u64>,
    period: u64,
}

impl SubmissionPacer {
    fn room(&mut self, f: Frame, ticket: u64, now: u64, period: u64, gpu: u64) -> Option<u64> {
        let age = ticket.checked_sub(f.ticket)?;
        if !(1..=3).contains(&age)
            || f.ticket == 0
            || f.start == 0
            || f.period.abs_diff(period) > period / 50
            || f.first_poll < f.start
            || f.first_poll > f.reserve
            || f.draw < f.first_poll
            || f.submit < f.draw
            || f.submit > now
            || now - f.submit > 2 * period
            || gpu == 0
            || f.submit - f.start > 3 * period
            || (f.limit.period != 0 && f.limit.period.abs_diff(period) > period / 50)
        {
            return None;
        }
        if self.period.abs_diff(period) > period / 50 {
            *self = Self {
                period,
                ..Self::default()
            };
        }
        // Learn the two stages independently. A later poll or slower replay
        // consumes headroom immediately. Reclaim it gradually after a spike.
        let peak = |old: u64, new: u64| new.max((old * 7 + new) / 8);
        self.poll_offset = peak(self.poll_offset, f.first_poll - f.start);
        self.poll_draw = peak(self.poll_draw, f.draw - f.first_poll);
        self.gpu = peak(self.gpu, gpu.min(2 * period));
        // If a shifted draw arrived too close to the copy, its measured
        // poll-to-draw time may include less queueing only because we waited.
        // Reobserve without a shift before spending that apparent saving.
        if f.wait != 0 && f.submit - f.draw < self.gpu {
            return Some(0);
        }
        let copy = if f.limit.period == 0 {
            self.copy_offset = None;
            f.submit + age * period
        } else {
            let offset = f
                .submit
                .checked_sub(f.limit.next.checked_sub(f.limit.period)?)?
                .min(period);
            // A late submission must not buy another full delay on the next frame.
            let phase = self
                .copy_offset
                .map_or(offset, |old| offset.min(old + period / 128));
            self.copy_offset = Some(phase);
            f.limit.next + (age - 1) * period + phase
        };
        let latest_poll =
            copy.saturating_sub(self.poll_draw + self.gpu + (period / 16).max(500_000));
        Some(latest_poll.saturating_sub(now + self.poll_offset))
    }
}

#[derive(Clone, Copy, Default)]
struct Limit {
    arrived: u64,
    next: u64,
    period: u64,
}

impl Limit {
    fn slack(self) -> u64 {
        self.next
            .saturating_sub(self.period)
            .saturating_sub(self.arrived)
    }
}

// The host cap already has a deadline. Move a portion of its wait to before
// the input read, leaving the original limiter in charge of the final handoff.
// A capped producer can have spare time even with an empty present queue.
#[derive(Default)]
struct CapPacer {
    period: u64,
    work: u64,
    good: u32,
}

impl CapPacer {
    fn step(&mut self, prev: Frame, now: u64, p: u64, missed: bool) -> (u64, &'static str) {
        let l = prev.limit;
        let cost = l.arrived.saturating_sub(prev.start);
        if !(5_000_000..=50_000_000).contains(&p)
            || l.period.abs_diff(p) > p / 50
            || prev.start == 0
            || cost == 0
            || cost > p
            || l.arrived > prev.reserve
            || prev.reserve > now
            || l.next <= now
            || l.next - now > p
            || missed
        {
            *self = Self::default();
            return (0, "reset");
        }
        if self.period.abs_diff(p) > p / 50 {
            *self = Self {
                period: p,
                ..Self::default()
            };
        }
        // React to spikes immediately. Keep a guard for wake jitter and
        // variation in CPU work. GPU execution overlaps this CPU interval.
        self.work = cost.max((self.work * 7 + cost) / 8);
        let guard = (p / 16).max(500_000);
        let budget = (l.next - now).saturating_sub(self.work + guard);
        // Never add a new wait on top of the previous one. Restore only
        // the slack seen at the limiter, increasing at most 1/16 frame.
        let shift = (prev.wait + l.slack().min(p / 16)).min(budget).min(p / 2);
        if shift < 200_000 || l.slack() == 0 {
            self.good = 0;
            return (0, "busy");
        }
        self.good = self.good.saturating_add(1);
        if self.good < 8 {
            return (0, "warm");
        }
        (now + shift, "shift")
    }
}

struct History {
    controller: PnLatency,
    cap: CapPacer,
    submission: SubmissionPacer,
    draws: [(u64, u64); RING],
    ring: [Frame; RING],
    next: Frame,
    reserved: u64,
    done: u64,
    gpu: u64,
    last_shown: Option<(u64, u64)>,
    missed: bool,
    generating: bool,
}

static HISTORY: LazyLock<Mutex<History>> = LazyLock::new(|| {
    Mutex::new(History {
        controller: PnLatency::default(),
        cap: CapPacer::default(),
        submission: SubmissionPacer::default(),
        draws: [(0, 0); RING],
        ring: [Frame::default(); RING],
        next: Frame::default(),
        reserved: 0,
        done: 0,
        gpu: 0,
        last_shown: None,
        missed: false,
        generating: false,
    })
});
// One short critical section for the poll pair. Never hold the presentation
// history lock on a controller read or sleep inside the HID path.
static POLLS: Mutex<(u64, u64)> = Mutex::new((0, 0));

fn history() -> MutexGuard<'static, History> {
    HISTORY.lock().unwrap_or_else(|e| e.into_inner())
}

/// First and last player-one reads between reservations. Neither proves
/// the game consumed that sample for this frame.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_sample(now: u64) {
    let mut polls = POLLS.lock().unwrap_or_else(|e| e.into_inner());
    if polls.0 == 0 || now < polls.0 {
        polls.0 = now;
    }
    polls.1 = polls.1.max(now);
}

/// First successful draw submission per replay frame, independent of copy tickets.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_draw(frame: u64, submitted: u64) {
    let mut h = history();
    let slot = &mut h.draws[frame as usize % RING];
    if slot.1 == 0 || frame > slot.0 {
        *slot = (frame, submitted);
    }
}

/// Monotonic arrival at the host limiter and the next frame's absolute deadline.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_limit(arrived: u64, next: u64, period: u64) {
    let mut h = history();
    if h.next.start != 0 {
        h.next.limit = Limit {
            arrived,
            next,
            period,
        };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_begin(now: u64, frame: u64, period: u64, adaptive: bool) -> u64 {
    let mut h = history();
    if h.next.start != 0 {
        return 0;
    } // Multiple texture acquires in one frame.
    let prev = h.ring[h.reserved as usize % RING];
    let pending = h.reserved.saturating_sub(h.done) as u32;
    h.next = Frame {
        start: now,
        frame,
        pending,
        period,
        ..Frame::default()
    };
    // Delaying after the input was read would only make that sample older.
    let sampled = POLLS.lock().unwrap_or_else(|e| e.into_inner()).0 != 0;
    if !adaptive || h.generating || sampled {
        h.next.decision = if sampled { "read" } else { "off" };
        h.controller = PnLatency::default();
        h.cap = CapPacer::default();
        h.submission = SubmissionPacer::default();
        return 0;
    }
    let done = h.ring[h.done as usize % RING];
    let ticket = h.reserved + 1;
    let gpu = h.gpu;
    let room = if (5_000_000..=50_000_000).contains(&period)
        && (done.limit.period == 0) == (prev.limit.period == 0)
        && !h.missed
    {
        h.submission.room(done, ticket, now, period, gpu)
    } else {
        h.submission = SubmissionPacer::default();
        None
    };
    h.next.render_room = room;
    if prev.limit.period != 0 {
        h.controller = PnLatency::default();
        let missed = std::mem::take(&mut h.missed);
        let (target, decision) = h.cap.step(prev, now, period, missed);
        h.next.decision = decision;
        if decision == "reset" {
            h.submission = SubmissionPacer::default();
            return 0;
        }
        if target == 0 {
            return 0;
        }
        let Some(room) = room else {
            h.next.decision = "untracked";
            return 0;
        };
        if room < 200_000 {
            h.next.decision = "render_busy";
            return 0;
        }
        return target.min(now + room);
    }
    h.cap = CapPacer::default();
    h.next.decision = "fifo";
    let input = PnLatencyInput {
        now_ns: now,
        period_ns: period,
        previous_start_ns: prev.start,
        production_ns: prev.reserve.saturating_sub(prev.start),
        gpu_ns: h.gpu,
        returned_ns: h.ring[h.done as usize % RING].returned,
        pending,
        missed: std::mem::take(&mut h.missed),
    };
    let target = h.controller.step(input);
    // Synthetic benchmarks and games without tagged draws keep FIFO pacing.
    match room {
        Some(ns) if target != 0 && ns < 200_000 => {
            h.next.decision = "render_busy";
            0
        }
        Some(ns) => target.min(now + ns),
        None => target,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_woke(start: u64, target: u64, woke: u64) {
    let mut h = history();
    if h.next.start == start {
        h.next.start = woke;
        h.next.wait = woke.saturating_sub(start);
        let guard = if h.next.decision == "shift" {
            (h.next.period / 16).max(500_000)
        } else {
            h.controller.guard_ns
        };
        h.missed |= woke.saturating_sub(target) > guard;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_reserve(id: u64, now: u64) {
    let mut h = history();
    h.reserved = id;
    let (first_poll, sample) =
        std::mem::take(&mut *POLLS.lock().unwrap_or_else(|e| e.into_inner()));
    h.ring[id as usize % RING] = Frame {
        ticket: id,
        reserve: now,
        sample,
        first_poll,
        ..std::mem::take(&mut h.next)
    };
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_submit(id: u64, submit: u64, returned: u64) {
    let mut h = history();
    let frame = h.ring[id as usize % RING].frame;
    let (tag, draw) = h.draws[frame as usize % RING];
    let f = &mut h.ring[id as usize % RING];
    if id != 0 && f.ticket == id {
        if tag == frame && draw >= f.start && draw <= submit {
            f.draw = draw;
        }
        f.submit = submit;
        f.returned = returned;
    }
}

/// Only VK_GOOGLE_display_timing feedback belongs here. A successful return
/// from vkQueuePresentKHR cannot tell us when a frame reached the display.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_shown(id: u32, shown: u64) {
    let mut h = history();
    let f = &mut h.ring[id as usize % RING];
    if id == 0 || f.ticket != u64::from(id) || f.submit == 0 || shown < f.submit {
        return;
    }
    f.shown = shown;
    let period = f.period;
    if let Some((last, time)) = h.last_shown {
        if u64::from(id) <= last {
            return;
        }
        h.missed |= last + 1 == u64::from(id) && late(shown, time, period);
    }
    h.last_shown = Some((u64::from(id), shown));
}

fn late(shown: u64, previous: u64, period: u64) -> bool {
    previous != 0 && period != 0 && shown.saturating_sub(previous) > period.saturating_mul(3) / 2
}

fn summarize(end: u64, frames: &[Frame]) -> String {
    let mut pending = 0;
    let mut slept = 0;
    let mut misses = 0;
    let mut failed = 0;
    let mut previous = 0;
    for f in frames {
        pending += u64::from(f.pending);
        slept += usize::from(f.wait != 0);
        failed += usize::from(f.submit == 0);
        misses += usize::from(late(f.shown, previous, f.period));
        previous = f.shown;
    }
    let mut line = format!(
        "end={end} frames={WINDOW} failed={failed} pending_mean={:.2} slept={slept} misses={misses} p50_ms/p95_ms/n",
        pending as f64 / WINDOW as f64
    );
    let mut values = Vec::with_capacity(frames.len());
    let mut metric = |name: &str, read: fn(&Frame, u64) -> Option<u64>| {
        values.clear();
        let mut prev = 0;
        for f in frames {
            if f.submit != 0 {
                values.extend(read(f, prev));
            }
            prev = f.shown;
        }
        values.sort_unstable();
        let n = values.len();
        let pct = |p: usize| values.get(n * p / 100).map_or(-1., |&v| v as f64 / 1e6);
        let _ = write!(line, " {name}={:.3}/{:.3}/{n}", pct(50), pct(95));
    };
    metric("produce", |f, _| delta(f.reserve, f.start));
    metric("gpu", |f, _| (f.gpu > 0).then_some(f.gpu));
    metric("reserve_submit", |f, _| delta(f.submit, f.reserve));
    metric("acquire", |f, _| Some(f.acquire));
    metric("fence_wait", |f, _| Some(f.gpu_wait));
    metric("submit_return", |f, _| delta(f.returned, f.submit));
    metric("sleep", |f, _| Some(f.wait));
    metric("sample_submit", |f, _| delta(f.submit, f.sample));
    metric("sample_shown", |f, _| delta(f.shown, f.sample));
    metric("display_interval", |f, prev| delta(f.shown, prev));
    metric("cap_slack", |f, _| {
        (f.limit.period != 0).then(|| f.limit.slack())
    });
    metric("pre_cap", |f, _| delta(f.limit.arrived, f.start));
    metric("poll_offset", |f, _| delta(f.first_poll, f.start));
    metric("poll_draw", |f, _| delta(f.draw, f.first_poll));
    metric("poll_submit", |f, _| delta(f.submit, f.first_poll));
    metric("poll_shown", |f, _| delta(f.shown, f.first_poll));
    metric("render_room", |f, _| f.render_room);
    for reason in [
        "shift",
        "busy",
        "warm",
        "reset",
        "read",
        "off",
        "fifo",
        "untracked",
        "render_busy",
    ] {
        let n = frames.iter().filter(|f| f.decision == reason).count();
        let _ = write!(line, " {reason}={n}");
    }
    line
}

fn delta(end: u64, start: u64) -> Option<u64> {
    if start == 0 {
        None
    } else {
        end.checked_sub(start)
    }
}

thread_local! { static REPORT: RefCell<CString> = RefCell::default(); }

/// Called once per real ticket. gpu_ms reads completed timestamp counters only.
/// The returned string, if any, lasts until the next report on this thread.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_complete(
    id: u64,
    generating: bool,
    acquire: u64,
    fence: u64,
    gpu_ms: extern "C" fn(u64) -> f64,
) -> *const c_char {
    let mut h = history();
    h.done = id;
    h.generating = generating;
    let f = &mut h.ring[id as usize % RING];
    f.acquire = acquire;
    f.gpu_wait = fence;
    if f.returned == 0 {
        h.missed = true;
    }
    if id <= LAG {
        return std::ptr::null();
    }
    let end = id - LAG;
    let old = &mut h.ring[end as usize % RING];
    let gpu = if old.start != 0 {
        gpu_ms(old.frame)
    } else {
        0.
    };
    old.gpu = if gpu > 0. && gpu < 1000. {
        (gpu * 1e6) as u64
    } else {
        0
    };
    h.gpu = old.gpu;
    if end % WINDOW != 0 {
        return std::ptr::null();
    }
    let frames: Vec<_> = (end - WINDOW + 1..=end)
        .map(|i| h.ring[i as usize % RING])
        .collect();
    drop(h);
    let line = summarize(end, &frames);
    REPORT.with_borrow_mut(|s| {
        *s = CString::new(line).unwrap_or_default();
        s.as_ptr()
    })
}
