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
const REPORT_LAG: u64 = 16;
const RING: usize = 256;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnLatencySelection {
    pub block: u64,
    pub mask: u8,
    pub mode: u8,
    pub predictor: u8,
    pub keep: bool,
}

// Manual settings apply immediately. Only comparisons have a warm-up and settling window.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_selection(
    id: u8,
    ticket: u64,
    reporting: bool,
) -> PnLatencySelection {
    let mut s = PnLatencySelection::default();
    let (mask, predictor) = match id {
        1..=3 => (0, [0, 0, 4, 3][id as usize]),
        4..=10 => (id - 3, 0),
        13..=26 => (1 + (id - 13) % 7, if id < 20 { 3 } else { 4 }),
        29..=196 => (8 + (id - 29) % 56, [0, 3, 4][((id - 29) / 56) as usize]),
        11 | 12 | 27 | 28 => {
            let ticket = if reporting {
                ticket.saturating_sub(REPORT_LAG)
            } else {
                ticket
            };
            let Some(offset) = ticket.checked_sub(30 * WINDOW + 1) else {
                return PnLatencySelection { mode: 1, ..s };
            };
            let block = offset / (3 * WINDOW);
            s.block = block + 1;
            s.keep = offset % (3 * WINDOW) >= WINDOW;
            let count = match id {
                11 => 8,
                12 => 24,
                27 => 9,
                _ => 192,
            };
            let i = block % (2 * count);
            let step = i.min(2 * count - 1 - i) as usize;
            if id == 27 {
                ([0, 4, 12, 28, 20, 52, 60, 44, 36][step], 0)
            } else {
                // Reverse alternate predictor triples to change one factor per step.
                let g = if id == 11 { step } else { step / 3 };
                let mask = if id == 28 {
                    (g ^ (g >> 1)) as u8
                } else {
                    [0, 4, 5, 1, 3, 7, 6, 2][g]
                };
                let pred = if id == 11 {
                    0
                } else {
                    [0, 3, 4, 4, 3, 0][step % 6]
                };
                (mask, pred)
            }
        }
        _ => return s,
    };
    s.mask = mask;
    s.predictor = predictor;
    s.mode = match mask & 7 {
        0 if matches!(id, 2 | 3) => id,
        0 => 1,
        bits => 3 + bits,
    };
    s
}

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
    inputs: Inputs,
    draw: u64,
    draw_parts: u32,
    sample: u64,
    reserve: u64,
    submit: u64,
    returned: u64,
    present: Option<(u64, u64, bool, bool)>,
    feedback: Option<(u64, u64)>,
    copy_duration: Option<u64>,
    copy_begin: u64,
    copy_end: u64,
    game_end: u64,
    deviation: u64,
    shown: u64,
    period: u64,
    wait: u64,
    overshoot: u64,
    queue_wait: u64,
    producer: Option<std::thread::ThreadId>,
    gpu_age: Option<u64>,
    acquire: u64,
    gpu_wait: u64,
    gpu: u64,
    pending: u32,
    limit: Limit,
    decision: &'static str,
    advance_decision: &'static str,
    predictor: u8,
    missed_at_begin: bool,
    render_room: Option<u64>,
    advance: u64,
    phase: bool,
    input_shift: bool,
    tight: bool,
    mask: u8,
}

// Predict when the first draw must reach Vulkan to leave GPU time before
// the copy. The presentation thread typically trails the producer by a ticket.
// Bound the prediction by both the observed copy phase and the host limit.
#[derive(Default)]
struct SubmissionPacer {
    gpu_wait: bool,
    to_draw: u64,
    v3_offset: u64,
    gpu: u64,
    copy_offset: Option<u64>,
    period: u64,
}

impl SubmissionPacer {
    // V7 queues the copy before rendering finishes. Its calibrated execution
    // time retires when the presenter reuses the slot three tickets later.
    fn observation(h: &History, period: u64) -> Option<Frame> {
        let done = h.ring[h.done as usize % RING];
        if !matches!(done.present, Some((_, _, _, true))) {
            return Some(done);
        }
        for lag in 0..=3 {
            let id = h.done.checked_sub(lag)?;
            let f = h.ring[id as usize % RING];
            if f.ticket != id || !matches!(f.present, Some((_, _, _, true))) {
                return None;
            }
            if f.copy_begin == 0 {
                continue;
            }
            if f.copy_begin < f.draw
                || f.copy_begin - f.draw > period
                || f.limit.period != done.limit.period
                || (f.limit.period != 0
                    && (f.limit.next + lag * period).abs_diff(done.limit.next) > period / 16)
            {
                return None;
            }
            return Some(f);
        }
        None
    }

    fn room(
        &mut self,
        f: Frame,
        ticket: u64,
        now: u64,
        period: u64,
        gpu: u64,
        v3: bool,
    ) -> Option<u64> {
        let first = if v3 { f.first_poll } else { f.inputs.first };
        let age = ticket.checked_sub(f.ticket)?;
        let gpu_wait = matches!(f.present, Some((_, _, _, true)));
        let copy_at = if gpu_wait { f.copy_begin } else { f.submit };
        let lag = if gpu_wait { 3 } else { 0 };
        if !(1..=3 + lag).contains(&age)
            || f.ticket == 0
            || f.start == 0
            || f.period.abs_diff(period) > period / 50
            || first < f.start
            || first > f.reserve
            || f.draw < first
            || f.submit < f.draw
            || f.submit > now
            || copy_at > now
            || now - copy_at > (2 + lag) * period
            || gpu == 0
            || f.submit - f.start > 3 * period
            || (f.limit.period != 0 && f.limit.period.abs_diff(period) > period / 50)
        {
            return None;
        }
        if self.gpu_wait != gpu_wait || self.period.abs_diff(period) > period / 50 {
            *self = Self {
                gpu_wait,
                period,
                ..Self::default()
            };
        }
        // Keep the poll and replay costs paired. A later poll in a fixed
        // CPU interval shortens the remaining work. Adding independent peaks
        // charged that time twice when the first input source changed.
        let peak = |old: u64, new: u64| new.max((old * 7 + new) / 8);
        if v3 {
            self.v3_offset = peak(self.v3_offset, first - f.start);
            self.to_draw = peak(self.to_draw, f.draw - first);
        } else {
            self.to_draw = peak(self.to_draw, f.draw - f.start);
        }
        self.gpu = peak(self.gpu, gpu.min(2 * period));
        // If a shifted draw arrived too close to the copy, its measured
        // poll-to-draw time may include less queueing only because we waited.
        // Reobserve without a shift before spending that apparent saving.
        if f.wait != 0 && copy_at - f.draw < self.gpu {
            return Some(0);
        }
        // A delayed producer can move GPU execution itself. Never feed that
        // shift back into the next predicted deadline.
        let copy_at = if gpu_wait {
            copy_at.checked_sub(f.wait)?
        } else {
            copy_at
        };
        let copy = if f.limit.period == 0 {
            self.copy_offset = None;
            copy_at + age * period
        } else {
            let offset = copy_at
                .checked_sub(f.limit.next.checked_sub(f.limit.period)?)?
                .min(period);
            // A late submission must not buy another full delay on the next frame.
            let phase = self
                .copy_offset
                .map_or(offset, |old| offset.min(old + period / 128));
            self.copy_offset = Some(phase);
            f.limit.next + (age - 1) * period + phase
        };
        let latest_start =
            copy.saturating_sub(self.to_draw + self.gpu + (period / 16).max(500_000));
        Some(latest_start.saturating_sub(now + self.v3_offset))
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

#[derive(Default)]
struct Pacing {
    observed: u64,
    light: u8,
    tight: bool,
    panel: u64,
    after: u64,
    last_input: u64,
    stable: u8,
    quiet: u8,
}

// Only count fresh pairs. A normal frame can overlap CPU and GPU work,
// but tightening is safe only when even their sum fits with headroom.
impl Pacing {
    fn depth(&mut self, id: u64, cpu: u64, gpu: u64, period: u64, missed: bool) -> bool {
        let work = cpu.saturating_add(gpu);
        if missed || cpu == 0 || gpu == 0 || work >= period * 9 / 10 {
            self.light = 0;
            self.tight = false;
        } else if id != self.observed {
            self.light = if work <= period * 3 / 4 {
                self.light.saturating_add(1)
            } else {
                0
            };
            self.tight |= self.light >= 8;
        }
        self.observed = id;
        self.tight
    }

    // Keep the same display opportunity. Round down to the physical refresh
    // grid and leave a guard for the compositor and wake-up jitter.
    fn phase_room(&self, f: Frame, now: u64, ticket: u64, period: u64) -> Option<u64> {
        let panel = self.panel;
        if !(3_000_000..=33_333_334).contains(&panel)
            || f.ticket <= self.after
            || f.period.abs_diff(period) > period / 50
            || f.start == 0
            || f.copy_end <= f.start
            || f.shown < f.copy_end
            || f.shown > now
            || now - f.shown > 4 * period
            || !(1..=6).contains(&ticket.checked_sub(f.ticket)?)
        {
            return None;
        }
        let opportunity = f
            .shown
            .checked_add((ticket - f.ticket) * period / panel * panel)?;
        let cost = (f.copy_end - f.start).saturating_add(f.wait);
        let guard = (panel / 4).max(500_000) + f.overshoot.min(panel);
        Some(
            opportunity
                .saturating_sub(now)
                .saturating_sub(cost)
                .saturating_sub(guard),
        )
    }

    fn input_ready(&mut self, prev: Frame, before: Frame, all: bool) -> bool {
        let poll = |f: Frame| if all { f.inputs.first } else { f.first_poll };
        let valid = |f: Frame| {
            f.start != 0 && poll(f) >= f.start && f.draw >= poll(f) && f.draw <= f.submit
        };
        if prev.ticket == self.last_input
            || before.ticket <= self.after
            || prev.ticket != before.ticket + 1
        {
            return false;
        }
        self.last_input = prev.ticket;
        if self.quiet > 0 {
            self.quiet -= 1;
            return false;
        }
        let stable = valid(prev)
            && valid(before)
            && (poll(prev) - prev.start).abs_diff(poll(before) - before.start) <= prev.period / 16
            && (prev.draw - poll(prev)).abs_diff(before.draw - poll(before)) <= prev.period / 16;
        // A reader running independently can ignore our shift. Compare its
        // absolute poll cadence with the change in producer delay.
        if prev.input_shift
            && prev.wait > before.wait + 200_000
            && poll(prev).saturating_sub(poll(before)) < prev.period + (prev.wait - before.wait) / 2
        {
            self.quiet = 32;
            self.stable = 0;
        } else if stable {
            self.stable = self.stable.saturating_add(1);
        } else {
            self.stable = 0;
        }
        self.stable >= 6
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_window() {
    let mut h = history();
    h.runtime = Pacing {
        after: h.reserved,
        ..Default::default()
    };
    h.last_shown = None;
    h.missed = true;
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_tight(now: u64, period: u64, mask: u8, predictor: u8) -> bool {
    if mask & 2 != 0 {
        return true;
    }
    if mask & 32 == 0 || !(5_000_000..=50_000_000).contains(&period) {
        return false;
    }
    let mut h = history();
    let id = h.gpu_ticket;
    let f = h.ring[id as usize % RING];
    let gpu = h.gpu;
    let stale = h.missed
        || id <= h.runtime.after
        || f.ticket != id
        || f.mask != mask
        || f.predictor != predictor
        || f.period.abs_diff(period) > period / 50
        || f.start == 0
        || f.returned > now
        || now - f.returned > 3 * period
        || f.pending > 1;
    h.runtime
        .depth(id, f.draw.saturating_sub(f.start), gpu, period, stale)
}

struct History {
    controller: PnLatency,
    cap: CapPacer,
    submission: SubmissionPacer,
    draws: [(u64, u64, u32); RING],
    ring: [Frame; RING],
    next: Frame,
    reserved: u64,
    done: u64,
    gpu: u64,
    gpu_ticket: u64,
    last_shown: Option<(u64, u64)>,
    missed: bool,
    generating: bool,
    runtime: Pacing,
}

static HISTORY: LazyLock<Mutex<History>> = LazyLock::new(|| {
    Mutex::new(History {
        controller: PnLatency::default(),
        cap: CapPacer::default(),
        submission: SubmissionPacer::default(),
        draws: [(0, 0, 0); RING],
        ring: [Frame::default(); RING],
        next: Frame::default(),
        reserved: 0,
        done: 0,
        gpu: 0,
        gpu_ticket: 0,
        last_shown: None,
        missed: false,
        generating: false,
        runtime: Pacing::default(),
    })
});
// The presentation lock is never taken on a HID thread. Preserve V3's
// player-one metrics independently of the earliest read used for pacing.
#[derive(Default, Clone, Copy)]
struct Inputs {
    first: u64,
    pad_first: u64,
    pad_thread: Option<std::thread::ThreadId>,
    pad_last: u64,
    // Latest host change and its first matching poll, per input class.
    changes: [(u64, u64); 5],
    android: (u64, u64, u64),
    overwritten: u32,
}

struct Polls {
    pending: [[(u64, u64); 5]; 8],
    current: Inputs,
}

static POLLS: Mutex<Polls> = Mutex::new(Polls {
    pending: [[(0, 0); 5]; 8],
    current: Inputs {
        first: 0,
        pad_first: 0,
        pad_thread: None,
        pad_last: 0,
        changes: [(0, 0); 5],
        android: (0, 0, 0),
        overwritten: 0,
    },
});

/// Source bits identify physical slots. Kinds are press, sticks, motion,
/// touch and release. Only a read of that source and kind consumes a change.
pub fn pn_sched_latency_input(now: u64, sources: u32, kinds: u32, read: bool) {
    pn_sched_latency_event(now, sources, kinds, read, 0)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_event(
    now: u64,
    sources: u32,
    kinds: u32,
    read: bool,
    origin: u64,
) {
    let mut polls = POLLS.lock().unwrap_or_else(|e| e.into_inner());
    let Polls { pending, current } = &mut *polls;
    if read {
        if current.first == 0 || now < current.first {
            current.first = now;
        }
        if sources & 1 != 0 && kinds & 1 != 0 {
            if current.pad_first == 0 || now < current.pad_first {
                current.pad_first = now;
                current.pad_thread = Some(std::thread::current().id());
            }
            current.pad_last = current.pad_last.max(now);
        }
    }
    for (slot, row) in pending.iter_mut().enumerate() {
        if sources & (1 << slot) == 0 {
            continue;
        }
        for (kind, event) in row.iter_mut().enumerate() {
            if kinds & (1 << kind) == 0 {
                continue;
            }
            if !read {
                if now >= event.0 {
                    if event.1 != 0 {
                        current.overwritten = current.overwritten.saturating_add(1);
                    }
                    let valid = origin != 0 && origin <= now && now - origin <= 250_000_000;
                    *event = (now, if valid { origin } else { 0 });
                }
            } else if event.0 != 0 && event.0 <= now {
                let (arrival, origin) = std::mem::take(event);
                if arrival > current.changes[kind].0 {
                    current.changes[kind] = (arrival, now);
                }
                if origin != 0 && now - origin <= 250_000_000 && arrival > current.android.1 {
                    current.android = (origin, arrival, now);
                }
            }
        }
    }
}

fn history() -> MutexGuard<'static, History> {
    HISTORY.lock().unwrap_or_else(|e| e.into_inner())
}

/// First and last player-one reads between reservations. Neither proves
/// the game consumed that sample for this frame.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_sample(now: u64) {
    pn_sched_latency_input(now, 1, 19, true);
}

/// First successful draw submission per replay frame, independent of copy tickets.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_draw(frame: u64, submitted: u64) {
    let mut h = history();
    let slot = &mut h.draws[frame as usize % RING];
    if slot.1 == 0 || frame > slot.0 {
        *slot = (frame, submitted, 1);
    } else if frame == slot.0 {
        slot.1 = slot.1.min(submitted);
        slot.2 += 1;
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

/// Part of the current cap wait that can follow enqueue. The original
/// absolute deadline still governs when the producer can start again.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_advance() -> u64 {
    let mut h = history();
    let prev = h.ring[h.reserved as usize % RING];
    let l = h.next.limit;
    let p = l.period;
    let missed = std::mem::take(&mut h.missed) || h.next.missed_at_begin;
    // V5 uses observed slack after input and CPU work. The render worker
    // and GPU can finish while the producer waits for the same deadline.
    if h.generating
        || missed
        || !(5_000_000..=50_000_000).contains(&p)
        || h.next.start == 0
        || h.next.period.abs_diff(p) > p / 50
        || prev.limit.period != p
        || l.arrived < h.next.start
        || prev.reserve > l.arrived
        || l.arrived - prev.reserve > 2 * p
        || l.slack() > p
        || l.next != prev.limit.next + p
    {
        h.next.advance_decision = "reset";
        return 0;
    }
    if h.reserved.saturating_sub(h.done) > 1 {
        h.next.advance_decision = "backlog";
        return 0;
    }
    let first = POLLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .current
        .first;
    if first == 0 || first > l.arrived || l.arrived - first > p {
        h.next.advance_decision = "untracked";
        return 0;
    }
    // Limit the lead to a quarter period and avoid bunching successive
    // enqueues when a scene suddenly gets cheaper. Do not bank unused time.
    let deadline = l.next - p;
    let earliest = prev.reserve + p - p / 16;
    let advance = l.slack().min(p / 4).min(deadline.saturating_sub(earliest));
    if advance < 200_000 {
        h.next.advance_decision = "busy";
        return 0;
    }
    h.next.advance_decision = "early";
    h.next.advance = advance;
    advance
}

pub fn pn_sched_latency_begin(now: u64, frame: u64, period: u64, adaptive: bool) -> u64 {
    pn_sched_latency_start(
        now,
        frame,
        period,
        if adaptive { 4 } else { 0 },
        0,
        0,
        false,
    )
}

pub fn pn_sched_latency_begin_v3(now: u64, frame: u64, period: u64) -> u64 {
    pn_sched_latency_start(now, frame, period, 3, 0, 0, false)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_start(
    now: u64,
    frame: u64,
    period: u64,
    predictor: u8,
    mask: u8,
    panel: u64,
    tight: bool,
) -> u64 {
    let v3 = predictor == 3;
    let adaptive = predictor != 0;
    let extra = mask & 24 != 0;
    let mut h = history();
    if h.next.start != 0 {
        return 0;
    } // Multiple texture acquires in one frame.
    let prev = h.ring[h.reserved as usize % RING];
    if prev.predictor != predictor
        || (prev.mask != mask && (prev.mask | mask) & 56 != 0)
        || (extra
            && (panel.abs_diff(h.runtime.panel) > panel / 50
                || prev.period.abs_diff(period) > period / 50))
    {
        h.runtime = Pacing {
            panel,
            after: h.reserved,
            ..Default::default()
        };
        h.controller = PnLatency::default();
        h.cap = CapPacer::default();
        h.submission = SubmissionPacer::default();
    }
    let pending = h.reserved.saturating_sub(h.done) as u32;
    h.next = Frame {
        mask,
        tight,
        start: now,
        producer: Some(std::thread::current().id()),
        predictor,
        missed_at_begin: h.missed,
        gpu_age: (h.gpu_ticket != 0).then(|| h.reserved + 1 - h.gpu_ticket),
        frame,
        pending,
        period,
        ..Frame::default()
    };
    // Delaying after the input was read would only make that sample older.
    let sampled = {
        let polls = POLLS.lock().unwrap_or_else(|e| e.into_inner());
        if v3 || (extra && predictor == 0 && mask & 16 != 0) {
            polls.current.pad_first != 0
        } else {
            polls.current.first != 0
        }
    };
    if !adaptive && mask & 56 != 0 {
        h.missed = false;
    }
    if (!adaptive && !extra) || h.generating || sampled {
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
        SubmissionPacer::observation(&h, period)
            .and_then(|f| h.submission.room(f, ticket, now, period, gpu, v3))
    } else {
        h.submission = SubmissionPacer::default();
        None
    };
    h.next.render_room = room;
    if prev.limit.period != 0 {
        h.controller = PnLatency::default();
        let missed = std::mem::take(&mut h.missed) || h.next.missed_at_begin;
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
        let mut shift = (target - now).min(room);
        // All predictors share the same cap and GPU budget and a single wait.
        if extra {
            let phase = if mask & 8 != 0 {
                h.last_shown.and_then(|(last, _)| {
                    (last.saturating_sub(3)..=last)
                        .rev()
                        .map(|id| h.ring[id as usize % RING])
                        .find(|f| f.copy_end != 0 && f.shown != 0)
                        .and_then(|f| h.runtime.phase_room(f, now, ticket, period))
                })
            } else {
                None
            };
            let before = h.ring[h.done.saturating_sub(1) as usize % RING];
            let input = mask & 16 != 0
                && done.ticket == h.done
                && ticket.saturating_sub(h.done) <= 3
                && h.runtime.input_ready(done, before, predictor == 4);
            if !adaptive && !input && phase.is_none() {
                h.next.decision = "untracked";
                return 0;
            }
            if let Some(ns) = phase {
                shift = shift.min(ns).min(period / 4);
            }
            if input {
                shift = shift.min(period / 8);
            }
            h.next.phase = phase.is_some();
            h.next.input_shift = input;
        }
        if shift < 200_000 {
            h.next.decision = "render_busy";
            return 0;
        }
        return now + shift;
    }
    if !adaptive {
        h.next.decision = "off";
        return 0;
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

/// Time blocked at acquire until the previous ticket entered the presenter.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_queue_wait(ns: u64) {
    let mut h = history();
    h.next.queue_wait += ns;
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
        h.next.overshoot = woke.saturating_sub(target);
        h.missed |= h.next.overshoot > guard;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_reserve(id: u64, now: u64) {
    let mut h = history();
    h.reserved = id;
    NEXT.store(id + 1, Relaxed);
    let inputs = std::mem::take(&mut POLLS.lock().unwrap_or_else(|e| e.into_inner()).current);
    h.ring[id as usize % RING] = Frame {
        ticket: id,
        reserve: now,
        sample: inputs.pad_last,
        first_poll: inputs.pad_first,
        inputs,
        ..std::mem::take(&mut h.next)
    };
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_submit(id: u64, submit: u64, returned: u64) {
    let mut h = history();
    let frame = h.ring[id as usize % RING].frame;
    let (tag, draw, parts) = h.draws[frame as usize % RING];
    let f = &mut h.ring[id as usize % RING];
    if id != 0 && f.ticket == id {
        if tag == frame && draw >= f.start && draw <= submit {
            f.draw = draw;
            f.draw_parts = parts;
        }
        f.submit = submit;
        f.returned = returned;
    }
}

/// V7 changes only the automatic CPU pre-wait. The queue still waits for the submitted value.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_bypass(
    mode: u8,
    override_value: i32,
    host: bool,
    generated: bool,
    local: bool,
    fence: u64,
    queued: u64,
) -> bool {
    (7..=10).contains(&mode)
        && override_value < 0
        && !host
        && !generated
        && !local
        && fence != 0
        && fence <= queued
}

/// CPU timings measured around the shared queue. Keep zero durations distinct from missing samples.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_present(
    id: u64,
    lock: u64,
    call: u64,
    timed: bool,
    bypass: bool,
) {
    let mut h = history();
    let f = &mut h.ring[id as usize % RING];
    if id != 0 && f.ticket == id {
        f.present = Some((lock, call, timed, bypass));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_feedback(id: u32, actual: u64, earliest: u64, margin: u64) {
    let mut h = history();
    let f = &mut h.ring[id as usize % RING];
    if id != 0
        && f.ticket == u64::from(id)
        && actual == f.shown
        && earliest > 0
        && earliest <= actual
    {
        f.feedback = Some((actual - earliest, margin));
    }
}

/// A same-device duration remains usable even without a calibrated host clock.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_duration(id: u64, ns: u64) {
    let mut h = history();
    let f = &mut h.ring[id as usize % RING];
    if id != 0 && f.ticket == id {
        f.copy_duration = Some(ns);
    }
}

/// Both endpoints are calibrated to CLOCK_MONOTONIC. Present may return before or after GPU completion.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_copy(id: u64, begin: u64, end: u64, deviation: u64) {
    let mut h = history();
    let f = &mut h.ring[id as usize % RING];
    if id != 0
        && f.ticket == id
        && begin >= f.start
        && begin > 0
        && end >= begin
        && deviation <= 250_000
    {
        f.copy_begin = begin;
        f.copy_end = end;
        f.deviation = deviation;
    }
}

/// Read the matching replay frame after the usual reporting lag, without waiting for GPU work.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_replay(id: u64, read: extern "C" fn(u64) -> u64) {
    let Some(ticket) = id.checked_sub(REPORT_LAG) else {
        return;
    };
    let mut h = history();
    let f = &mut h.ring[ticket as usize % RING];
    if ticket != 0 && f.ticket == ticket && f.copy_end != 0 {
        let end = read(f.frame);
        if end >= f.start && end <= f.copy_end {
            f.game_end = end;
        }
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
    metric("queue_wait", |f, _| {
        (f.queue_wait != 0).then_some(f.queue_wait)
    });
    metric("draw_submit", |f, _| delta(f.submit, f.draw));
    metric("submit_shown", |f, _| delta(f.shown, f.submit));
    metric("present_lock", |f, _| f.present.map(|p| p.0));
    metric("copy_call", |f, _| f.present.map(|p| p.1));
    metric("return_shown", |f, _| delta(f.shown, f.returned));
    metric("earlier", |f, _| f.feedback.map(|p| p.0));
    // Some Android drivers return a wrapped negative latch margin for queued GPU work.
    metric("margin", |f, _| {
        f.feedback.map(|p| p.1).filter(|&v| v <= i64::MAX as u64)
    });
    metric("draw_gpu_end", |f, _| delta(f.game_end, f.draw));
    metric("gpu_gap", |f, _| delta(f.copy_begin, f.game_end));
    metric("copy_gpu", |f, _| f.copy_duration);
    metric("submit_done", |f, _| delta(f.copy_end, f.submit));
    metric("done_before_submit_return", |f, _| {
        (f.copy_end < f.submit)
            .then(|| delta(f.submit, f.copy_end))
            .flatten()
    });
    metric("done_shown", |f, _| delta(f.shown, f.copy_end));
    metric("cal_error", |f, _| (f.copy_end != 0).then_some(f.deviation));
    metric("overshoot", |f, _| (f.wait != 0).then_some(f.overshoot));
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
    metric("input_shown", |f, _| delta(f.shown, f.inputs.first));
    macro_rules! input_metrics {
        ($kind:literal, $index:literal) => {
            metric(concat!($kind, "_poll"), |f, _| {
                let (event, read) = f.inputs.changes[$index];
                delta(read, event)
            });
            metric(concat!($kind, "_shown"), |f, _| {
                delta(f.shown, f.inputs.changes[$index].0)
            });
        };
    }
    input_metrics!("press", 0);
    input_metrics!("stick", 1);
    input_metrics!("motion", 2);
    input_metrics!("touch", 3);
    input_metrics!("release", 4);
    // Report the actual lead separately from the amount requested. A slow
    // enqueue or a late wake can consume all of the requested advance.
    if frames
        .iter()
        .any(|f| f.mask & 56 != 0 || f.inputs.android.0 != 0)
    {
        metric("event_host", |f, _| {
            delta(f.inputs.android.1, f.inputs.android.0)
        });
        metric("host_read", |f, _| {
            delta(f.inputs.android.2, f.inputs.android.1)
        });
        metric("event_shown", |f, _| delta(f.shown, f.inputs.android.0));
    }
    metric("cap_move", |f, _| (f.advance != 0).then_some(f.advance));
    metric("cap_lead", |f, _| {
        (f.advance != 0).then(|| (f.limit.next - f.limit.period).saturating_sub(f.reserve))
    });
    metric("poll_cap", |f, _| delta(f.limit.arrived, f.first_poll));
    let timed = frames
        .iter()
        .filter(|f| f.present.is_some_and(|p| p.2))
        .count();
    let bypass = frames
        .iter()
        .filter(|f| f.present.is_some_and(|p| p.3))
        .count();
    let _ = write!(line, " timed={timed} bypass={bypass}");
    let cross = frames
        .iter()
        .filter(|f| {
            f.producer.is_some()
                && f.inputs.pad_thread.is_some()
                && f.producer != f.inputs.pad_thread
        })
        .count();
    // Both intervals can overlap on different threads. Count co-occurrence
    // rather than adding them as if they were serial stalls.
    let both = frames
        .iter()
        .filter(|f| f.limit.slack() >= 1_000_000 && f.acquire >= 1_000_000)
        .count();
    let parts: u64 = frames.iter().map(|f| u64::from(f.draw_parts)).sum();
    let missing = frames.iter().filter(|f| f.draw == 0).count();
    let mut ages: Vec<_> = frames.iter().filter_map(|f| f.gpu_age).collect();
    ages.sort_unstable();
    let age = |p: usize| ages.get(ages.len() * p / 100).map_or(-1, |&n| n as i64);
    let _ = write!(
        line,
        " gpu_age_frames={}/{}/{} cross_thread_poll={cross} missing_draw={missing} draw_parts={parts} cap_acquire_1ms={both}",
        age(50),
        age(95),
        ages.len()
    );
    for reason in ["early", "backlog", "busy", "reset", "untracked"] {
        let n = frames
            .iter()
            .filter(|f| f.advance_decision == reason)
            .count();
        let prefix = if matches!(reason, "early" | "backlog") {
            ""
        } else {
            "advance_"
        };
        let _ = write!(line, " {prefix}{reason}={n}");
    }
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
    if frames.iter().any(|f| f.mask & 56 != 0) {
        let _ = write!(
            line,
            " v8_shift={} v9_shift={} v10_tight={}",
            frames.iter().filter(|f| f.phase && f.wait > 0).count(),
            frames
                .iter()
                .filter(|f| f.input_shift && f.wait > 0)
                .count(),
            frames
                .iter()
                .filter(|f| f.tight && f.mask & 34 == 32)
                .count()
        );
    }
    let overwritten: u64 = frames.iter().map(|f| u64::from(f.inputs.overwritten)).sum();
    if overwritten > 0 {
        let _ = write!(line, " overwritten={overwritten}");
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

fn gpu_time(frame: u64, gpu_ms: extern "C" fn(u64) -> f64) -> u64 {
    let ms = gpu_ms(frame);
    if ms > 0. && ms < 1000. {
        (ms * 1e6) as u64
    } else {
        0
    }
}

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
    // Vulkan exposes an atomic snapshot after all timestamp slots retire.
    // Search newest first without waiting on a fence. Display feedback can
    // arrive much later and must never roll the controller back.
    let first = id.saturating_sub(REPORT_LAG).max(1);
    h.gpu = 0;
    h.gpu_ticket = 0;
    for ticket in (first..=id).rev() {
        let candidate = &h.ring[ticket as usize % RING];
        if candidate.ticket != ticket || candidate.returned == 0 || candidate.start == 0 {
            continue;
        }
        let ns = gpu_time(candidate.frame, gpu_ms);
        if ns != 0 {
            h.gpu = ns;
            h.gpu_ticket = ticket;
            break;
        }
    }
    if id <= REPORT_LAG {
        return std::ptr::null();
    }
    let end = id - REPORT_LAG;
    let old = &mut h.ring[end as usize % RING];
    if old.ticket == end && old.start != 0 {
        old.gpu = gpu_time(old.frame, gpu_ms);
    }
    if end % WINDOW != 0 {
        return std::ptr::null();
    }
    let frames: Vec<_> = (end - WINDOW + 1..=end)
        .map(|i| h.ring[i as usize % RING])
        .collect();
    drop(h);
    let mut line = summarize(end, &frames);
    let mode = MODE.load(Relaxed);
    if mode != 0 {
        let trial = selection(mode, id, true);
        let label = if matches!(mode,13..=26|29..=196) {
            mode
        } else {
            trial.mode
        };
        line = format!("mode={label} driver={} {line}", DRIVER.load(Relaxed));
        if matches!(mode, 11 | 12 | 27 | 28 | 197) {
            let _ = write!(
                line,
                " sched={mode} mask={} block={} keep={} predictor={}",
                trial.mask,
                trial.block,
                u8::from(trial.keep),
                trial.predictor
            );
        }
    }
    REPORT.with_borrow_mut(|s| {
        *s = CString::new(line).unwrap_or_default();
        s.as_ptr()
    })
}

use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering::Relaxed};

static MODE: AtomicU8 = AtomicU8::new(0);
static DRIVER: AtomicU32 = AtomicU32::new(0);
static NEXT: AtomicU64 = AtomicU64::new(1);

// Only the isolated self-test enters this schedule. Each 600-frame block
// repeats the same four scenes after a transition window.
fn selection(mode: u8, ticket: u64, reporting: bool) -> PnLatencySelection {
    if mode != 197 {
        return pn_sched_latency_selection(mode, ticket, reporting);
    }
    let id = if reporting {
        ticket.saturating_sub(REPORT_LAG)
    } else {
        ticket
    };
    let block = id.saturating_sub(1) / 600;
    let choice = [1, 7, 23, 2, 2, 23, 7, 1][block.min(7) as usize];
    let mut t = pn_sched_latency_selection(choice, id, false);
    t.mode = choice;
    t.block = block + 1;
    t.keep = id.saturating_sub(1) % 600 >= WINDOW;
    t
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_benchmark(frame: u32) -> PnLatencyScene {
    if frame == 0 && MODE.load(Relaxed) == 12 {
        MODE.store(197, Relaxed);
    }
    pn_sched_latency_scene(frame % 600)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_configure(request: u8, supported: bool, driver: u32) -> u8 {
    let mode = if supported || request == 0 {
        request
    } else {
        1
    };
    DRIVER.store(driver, Relaxed);
    MODE.store(mode, Relaxed);
    mode
}

// Acquire and the limiter precede reservation. The presenter can be several
// tickets behind, so its decisions always use the copy's own ticket instead.
fn producer() -> PnLatencySelection {
    selection(MODE.load(Relaxed), NEXT.load(Relaxed), false)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_early(local: bool) -> u64 {
    if !local && producer().mask & 1 != 0 {
        pn_sched_latency_advance()
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_wait_ticket(latest: u64, local: bool) -> u64 {
    if !local && producer().mask & 2 != 0 {
        latest
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_can_wait() -> bool {
    let mode = MODE.load(Relaxed);
    matches!(mode, 11 | 12 | 27 | 28 | 197) || selection(mode, 1, false).mask & 34 != 0
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_period(period: u64, limit: i32) -> u64 {
    if limit > 0 {
        period.max(1_000_000_000 / limit as u64)
    } else {
        period
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_acquire(
    now: u64,
    frame: u64,
    period: u64,
    local: bool,
    queued: u64,
    panel: u64,
    generating: bool,
    tight: bool,
) -> u64 {
    let t = producer();
    let target = pn_sched_latency_start(
        now,
        frame,
        period,
        if local { 0 } else { t.predictor },
        if local || generating {
            t.mask & 7
        } else {
            t.mask
        },
        panel,
        tight,
    );
    if queued != 0 {
        pn_sched_latency_queue_wait(queued);
    }
    target
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_skip_wait(
    ticket: u64,
    override_value: i32,
    host: bool,
    generated: bool,
    local: bool,
    fence: u64,
    queued: u64,
) -> bool {
    ticket != 0
        && pn_sched_latency_bypass(
            3 + (selection(MODE.load(Relaxed), ticket, false).mask & 7),
            override_value,
            host,
            generated,
            local,
            fence,
            queued,
        )
}

// Preserve startup evidence and sample repeated long frames during comparisons.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_log_long(now: u64) -> bool {
    static LAST: AtomicU64 = AtomicU64::new(0);
    if !matches!(MODE.load(Relaxed), 11 | 12 | 27 | 28) {
        return true;
    }
    let last = LAST.load(Relaxed);
    if last != 0 && now.saturating_sub(last) < 1_000_000_000 {
        return false;
    }
    LAST.store(now, Relaxed);
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_adaptive(now: u64, period: u64) -> bool {
    let t = producer();
    pn_sched_latency_tight(now, period, t.mask, t.predictor)
}

/// Convert a GPU counter to CLOCK_MONOTONIC using the nearest modular delta.
/// Reject stale samples and timestamps outside the host clock range.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_latency_timestamp(
    tick: u64,
    device: u64,
    mask: u64,
    host: u64,
    period: f64,
) -> u64 {
    if host == 0 || tick == 0 || period <= 0.0 {
        return 0;
    }
    let delta = tick.wrapping_sub(device) & mask;
    let before = delta > mask / 2;
    let ticks = if before {
        delta.wrapping_neg() & mask
    } else {
        delta
    };
    let ns = ticks as f64 * period;
    if !ns.is_finite() || ns > 1e9 || ns >= host as f64 {
        return 0;
    }
    if before {
        host - ns as u64
    } else {
        host.checked_add(ns as u64).unwrap_or(0)
    }
}
