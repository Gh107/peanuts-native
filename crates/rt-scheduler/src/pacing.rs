// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! When the game's next frame starts, so that it reads input later and waits less in queues.
//! Four options, each off by default. None changes the game's clock, fences or frame order.
//!
//! - `DM_VK_PRESENT_QUEUE_LIMIT`: a frame starts only once the present thread took the last one.
//! - `DM_VK_PRESENT_EARLY`: up to a quarter of the frame limit's wait comes after the present
//!   instead of before it. The next frame still starts at the same time.
//! - `DM_VK_INPUT_PREDICT`: spare time at the end of a frame is slept away before the game's
//!   first input read instead, as far as the last frames say the display copy is still met.
//! - `DM_VK_PRESENT_DRAIN`: a frame starts one refresh later, once, after the display's queue has
//!   stayed too deep ([`crate::drain`]).
//!
//! Another way to less latency, no CPU wait before the copy, is `DM_VK_PRESENT_PREWAIT=0`.

use crate::drain::Drain;

pub const QUEUE_LIMIT: u32 = 1;
pub const EARLY: u32 = 2;
pub const PREDICT: u32 = 4;
pub const DRAIN: u32 = 8;

const RING: usize = 64;
/// Less than this is not worth a sleep.
const LEAST_NS: u64 = 200_000;
/// Frames of spare time in a row before the first sleep.
const WARM: u32 = 8;

fn paced(period: u64) -> bool {
    (5_000_000..=50_000_000).contains(&period)
}

fn near(a: u64, b: u64) -> bool {
    a.abs_diff(b) <= b / 50
}

/// For wake-up jitter and uneven work.
fn guard(period: u64) -> u64 {
    (period / 16).max(500_000)
}

/// Up at once, down slowly.
fn peak(old: u64, new: u64) -> u64 {
    new.max((old * 7 + new) / 8)
}

/// The frame limiter's turn: when the game arrived, the next frame's deadline, its period.
#[derive(Clone, Copy, Default)]
struct Limit {
    arrived: u64,
    next: u64,
    period: u64,
}

impl Limit {
    fn slack(self) -> u64 {
        self.next.saturating_sub(self.period + self.arrived)
    }
}

/// Times are `CLOCK_MONOTONIC` ns, 0 = not yet.
#[derive(Clone, Copy, Default)]
struct Frame {
    ticket: u64,
    start: u64,
    /// The sleep before `start`.
    wait: u64,
    period: u64,
    /// The first read of any input: controllers, touch, motion.
    input: u64,
    limit: Limit,
    presented: u64,
    /// The first submission with draws.
    draw: u64,
    fence: u64,
    /// The GPU finished the game's frame.
    done: u64,
    /// The copy to the display image was submitted, and its present returned.
    copy: u64,
    returned: u64,
    missed: bool,
    /// `DM_VK_PRESENT_DRAIN` was on.
    drain: bool,
}

/// How late a start still leaves the first draw its GPU time before the display copy.
#[derive(Default)]
struct Room {
    to_draw: u64,
    gpu: u64,
    phase: Option<u64>,
}

impl Room {
    fn step(&mut self, f: Frame, prev: Frame, now: u64, period: u64, gpu: u64) -> Option<u64> {
        let age = prev.ticket + 1 - f.ticket;
        let copy_at = f.copy.max(f.done);
        let capped = f.limit.period != 0;
        if gpu == 0
            || !near(f.period, period)
            || f.input < f.start
            || f.input > f.presented
            || f.draw < f.input
            || copy_at < f.draw
            || copy_at > now
            || now - copy_at > 5 * period
            || copy_at - f.start > 3 * period
            || capped != (prev.limit.period != 0)
            // the limiter's schedule went on unbroken since
            || (capped && (f.limit.next + (age - 1) * period).abs_diff(prev.limit.next) > period / 16)
        {
            return None;
        }
        self.to_draw = peak(self.to_draw, f.draw - f.start);
        self.gpu = peak(self.gpu, gpu.min(2 * period));
        // The draw came close to the copy because this frame started later: look again without
        // a sleep before taking that for a saving.
        if f.wait != 0 && copy_at - f.draw < self.gpu {
            return Some(0);
        }
        // A sleep moves the copy too. It must not move the next one's deadline with it.
        let copy_at = copy_at - f.wait;
        let copy = if capped {
            let offset = copy_at
                .checked_sub(f.limit.next - period.min(f.limit.next))?
                .min(period);
            let phase = self
                .phase
                .map_or(offset, |old| offset.min(old + period / 128));
            self.phase = Some(phase);
            f.limit.next + (age - 1) * period + phase
        } else {
            self.phase = None;
            copy_at + age * period
        };
        Some(copy.saturating_sub(self.to_draw + self.gpu + guard(period) + now))
    }
}

/// The spare time itself: what the game waited in the frame limiter, or with no limit what it is
/// ahead of the display.
#[derive(Default)]
struct Spare {
    work: u64,
    guard: u64,
    good: u32,
}

impl Spare {
    fn capped(&mut self, prev: Frame, now: u64, p: u64) -> Option<u64> {
        let l = prev.limit;
        let cost = l.arrived.saturating_sub(prev.start);
        if !near(l.period, p) || cost == 0 || cost > p || l.next <= now || l.next - now > p {
            return None;
        }
        self.work = peak(self.work, cost);
        let budget = (l.next - now).saturating_sub(self.work + guard(p));
        // the last sleep, longer by at most a sixteenth of a frame of what the limiter still saw
        let shift = (prev.wait + l.slack().min(p / 16)).min(budget).min(p / 2);
        if shift < LEAST_NS || l.slack() == 0 {
            self.good = 0;
            return Some(0);
        }
        self.good += 1;
        Some(if self.good < WARM { 0 } else { shift })
    }

    fn uncapped(&mut self, prev: Frame, last: Frame, now: u64, p: u64, gpu: u64) -> Option<u64> {
        let cost = prev.presented.saturating_sub(prev.start).max(gpu);
        if now.saturating_sub(prev.start) > 3 * p || cost == 0 || cost > 2 * p {
            return None;
        }
        self.work = peak(self.work, cost);
        if cost >= p - guard(p) {
            return None;
        }
        if self.guard == 0 {
            self.guard = p / 3;
        }
        self.guard = (self.guard - p / 128).max(guard(p));
        self.good += 1;
        let pending = prev.ticket - last.ticket;
        if self.good < WARM
            || pending == 0
            || last.returned == 0
            || now.saturating_sub(last.returned) > 2 * p
        {
            return Some(0);
        }
        let need = self.work + self.guard;
        // at most an eighth of a period later than the last start
        let target = (last.returned + p * pending.min(2))
            .min(prev.start + p + p / 8 + need)
            .min(now + p);
        let shift = target.saturating_sub(need + now);
        Some(if shift < LEAST_NS { 0 } else { shift })
    }
}

pub struct Pacer {
    ring: [Frame; RING],
    next: Frame,
    /// The last present's ticket, and the last one through the present thread.
    presented: u64,
    returned: u64,
    /// The replay's side: the frame it records, the draws at its start, its first submission.
    draws: (u64, u64),
    draw: u64,
    shown: (u32, u64),
    missed: bool,
    room: Room,
    spare: Spare,
    pub drain: Drain,
    /// The hold that began, then what the frame limiter still has to move by.
    holding: u64,
    slip: u64,
}

impl Default for Pacer {
    fn default() -> Self {
        Pacer {
            ring: [Frame::default(); RING],
            next: Frame::default(),
            presented: 0,
            returned: 0,
            draws: (0, 0),
            draw: 0,
            shown: (0, 0),
            missed: false,
            room: Room::default(),
            spare: Spare::default(),
            drain: Drain::default(),
            holding: 0,
            slip: 0,
        }
    }
}

impl Pacer {
    fn at(&self, ticket: u64) -> Frame {
        let f = self.ring[ticket as usize % RING];
        if f.ticket == ticket {
            f
        } else {
            Frame::default()
        }
    }

    fn frame(&mut self, ticket: u64) -> Option<&mut Frame> {
        let f = &mut self.ring[ticket as usize % RING];
        (ticket != 0 && f.ticket == ticket).then_some(f)
    }

    /// The game got its image and begins a frame. `gpu`: a recent frame's GPU time. Returns how
    /// long to sleep first, 0 = not at all; `started` then says when the frame did begin.
    pub fn acquire(&mut self, now: u64, period: u64, gpu: u64, options: u32) -> u64 {
        if self.next.start != 0 {
            return 0; // a second image in the same frame
        }
        let prev = self.at(self.presented);
        // the limiter's period is the one the game runs at
        let period = if prev.limit.period != 0 {
            prev.limit.period
        } else {
            period
        };
        self.next.start = now;
        self.next.period = period;
        self.next.missed = self.missed;
        self.next.drain = options & DRAIN != 0;
        if !self.next.drain {
            self.drain.interrupt();
        } else if paced(period) {
            self.holding = self.drain.hold(now, period);
            if self.holding != 0 {
                self.restart();
                return self.holding;
            }
        }
        // Input that was read already would only get older.
        if options & PREDICT == 0
            || self.next.input != 0
            || !paced(period)
            || std::mem::take(&mut self.missed)
            || prev.start == 0
            || !near(prev.period, period)
        {
            self.restart();
            return 0;
        }
        let whole = (0..5)
            .map(|lag| self.at(prev.ticket.saturating_sub(lag)))
            .find(|f| f.start != 0 && f.copy != 0 && (f.fence == 0 || f.done != 0));
        let last = self.at(self.returned);
        let shift = if prev.limit.period != 0 {
            self.spare.capped(prev, now, period)
        } else {
            self.spare.uncapped(prev, last, now, period, gpu)
        };
        let Some(shift) = shift else {
            self.restart();
            return 0;
        };
        let room = whole.and_then(|f| self.room.step(f, prev, now, period, gpu));
        let shift = shift.min(room.unwrap_or(0));
        if shift < LEAST_NS { 0 } else { shift }
    }

    fn restart(&mut self) {
        self.room = Room::default();
        self.spare = Spare::default();
    }

    /// The sleep that began at the frame's start ended. Returns how far the host's clocks move.
    pub fn started(&mut self, asked: u64, now: u64) -> u64 {
        self.slip = std::mem::take(&mut self.holding);
        if self.slip != 0 {
            self.next.start = now;
            self.missed = true; // prediction starts over
            return self.slip;
        }
        self.next.wait = now.saturating_sub(self.next.start);
        self.next.start = now;
        self.missed |= self.next.wait > asked + guard(self.next.period);
        0
    }

    pub fn input(&mut self, now: u64) {
        if self.next.input == 0 {
            self.next.input = now;
        }
    }

    /// The frame limiter's turn in a frame that was held: its schedule moves by the hold, or it
    /// would let the game catch up. Returns the next deadline and until when to wait, 0 = not at all.
    pub fn slipped(&mut self, now: u64, period: u64) -> Option<(u64, u64)> {
        let slip = std::mem::take(&mut self.slip);
        let last = self.at(self.presented).limit;
        let due = last.next + slip;
        if slip == 0 || last.period != period || due > now + period || due + period / 2 < now {
            return None;
        }
        Some((due + period, if due > now { due } else { 0 }))
    }

    /// The frame limiter would wait until `wake`. Returns how much of that comes after the present.
    pub fn limit(&mut self, now: u64, next: u64, period: u64, wake: u64, options: u32) -> u64 {
        let l = Limit {
            arrived: now,
            next,
            period,
        };
        let f = &mut self.next;
        f.limit = l;
        if options & EARLY == 0 {
            return 0;
        }
        let missed = std::mem::take(&mut self.missed) || f.missed;
        let (start, input) = (f.start, f.input);
        let prev = self.at(self.presented);
        if missed
            || !paced(period)
            || start == 0
            || input == 0
            // (the period follows the panel's measured refresh, which moves by some ns every few seconds)
            || !near(period, prev.limit.period)
            || next.abs_diff(prev.limit.next + period) > period / 16
            || self.presented - self.returned > 1
        {
            return 0;
        }
        // No two presents closer than a sixteenth less than a period: a scene that gets cheaper at
        // once must not hand over a bunch.
        let deadline = next - period;
        let earliest = prev.presented + period - period / 16;
        let lead = (wake.saturating_sub(now))
            .min(period / 4)
            .min(deadline.saturating_sub(earliest));
        if lead < LEAST_NS { 0 } else { lead }
    }

    pub fn present(&mut self, ticket: u64, now: u64) {
        self.presented = ticket;
        self.slip = 0;
        self.ring[ticket as usize % RING] = Frame {
            ticket,
            presented: now,
            ..std::mem::take(&mut self.next)
        };
    }

    /// The replay submits work. `draws` counts from the start of the run.
    pub fn draw(&mut self, draws: u64, now: u64) {
        if self.draw == 0 && draws > self.draws.0 {
            self.draw = now;
        }
        self.draws.1 = draws;
    }

    /// Everything of `ticket` was submitted, `fence` the last of it.
    pub fn recorded(&mut self, ticket: u64, fence: u64) {
        let draw = std::mem::take(&mut self.draw);
        self.draws.0 = self.draws.1;
        if let Some(f) = self.frame(ticket) {
            f.draw = draw;
            f.fence = fence;
        }
    }

    /// The GPU reached `fence`.
    pub fn done(&mut self, fence: u64, now: u64) {
        for f in &mut self.ring {
            if f.fence != 0 && f.fence <= fence && f.done == 0 {
                f.done = now;
            }
        }
    }

    pub fn copied(&mut self, ticket: u64, submitted: u64, returned: u64) {
        self.returned = ticket;
        if let Some(f) = self.frame(ticket) {
            f.copy = submitted;
            f.returned = returned;
        }
    }

    /// The display showed `id`. `refresh`: the panel's measured period, 0 = not known.
    pub fn shown(&mut self, id: u32, at: u64, refresh: u64) {
        let f = self.at(u64::from(id));
        if f.drain {
            self.drain.shown(f.returned, at, refresh);
        }
        let (last, before) = self.shown;
        if id <= last {
            return;
        }
        self.shown = (id, at);
        let period = self.at(u64::from(id)).period;
        self.missed |= last != 0
            && id == last + 1
            && period != 0
            && at.saturating_sub(before) > period * 3 / 2;
    }
}
