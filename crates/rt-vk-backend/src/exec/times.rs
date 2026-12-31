// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! When the GPU did what: two timestamps around each part of a submission, for the frame's GPU time, and one at each of the
//! game's timestamp reports, so that a report says when the GPU came to its place and not when the submission ended.
//!
//! A submission takes a slot (the replay's command buffers, [`SLOTS`]), whose queries are reset as it begins. A report's
//! time is read when the submission's effects run, which can be after its slot was reused (a frame may have more
//! submissions than there are slots, and effects may wait for a later signal): a slot keeps the results of its last
//! [`KEPT`] uses, and a report knows its slot's use.

use super::ran::Ran;
use super::vk::{Device, Handle, QueryPoolInfo, STAGE_BOTTOM, STAGE_TOP};
use super::{EXEC, PnVkbExecHost};
use crate::diag::pn_vkb_part_times;
use rt_scheduler::pn_sched_gpu_ts_mode;
use std::ffi::{CStr, c_void};
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release, SeqCst},
};

/// The slots, and the parts one can have at most (`NCHUNK` and the first).
const SLOTS: usize = 16;
const PARTS: u32 = 33;
/// Queries a slot: a top and a bottom a part.
const PER_SLOT: u32 = 2 * PARTS;
/// Reports of one submission that have a time of their own.
pub(super) const REPORTS: u32 = 128;
/// Uses of a slot whose reports' times are kept.
const KEPT: usize = 4;
/// Frames whose times are kept.
const FRAMES: usize = 64;

/// The times one use of a slot had.
#[derive(Debug)]
struct Use {
    number: AtomicU32,
    times: [AtomicU64; REPORTS as usize],
}

#[derive(Debug)]
struct Slot {
    /// Its queries are in use, by a submission of this frame with so many parts.
    timed: AtomicBool,
    frame: AtomicU64,
    parts: AtomicU32,
    /// Counts its uses, and the reports of this one.
    number: AtomicU32,
    reports: AtomicU32,
    /// When this slot's submission began on the host monotonic clock (`ns`).
    begin_ns: AtomicU64,
    kept: [Use; KEPT],
    ran: Ran,
}

/// Flags drivers whose reported `timestampPeriod` makes a single submission's GPU span exceed the
/// host wall time from submission begin to completion by more than 1.5x.
#[inline]
pub(super) fn timestamp_period_suspect(gpu_span_ns: u64, wall_ns: u64) -> bool {
    wall_ns > 2_000_000 && gpu_span_ns > wall_ns.saturating_mul(3) / 2
}

impl Slot {
    /// What the first three parts after `done` ran, of `parts`: a tiled GPU may have begun the vertex work of the ones after
    /// the one it is stuck in.
    #[cold]
    fn name(&self, h: &PnVkbExecHost, what: &str, done: u32, parts: u32) {
        for part in done + 1..=parts.min(done + 3) {
            let ran = self.ran.of(part);
            if !ran.is_empty() {
                h.red(format!("GPU {what}: part {part}{ran}"));
            }
        }
    }
}

/// What a frame's submissions took, in ns on the GPU's clock.
#[derive(Debug)]
struct Frame {
    number: AtomicU64,
    busy: AtomicU64,
    /// From each submission's first part to its last one's end.
    span: AtomicU64,
    /// Submissions whose times are not in yet.
    pending: AtomicI32,
    /// When the replay began to record it, by the host's clock, and which frame that was.
    started: AtomicU64,
    started_number: AtomicU64,
}

/// The replay thread alone changes the slots but for the kept times, which it only replaces.
#[derive(Debug)]
pub(super) struct Times {
    /// -1 before the first submission, then whether the queue has timestamps.
    state: AtomicI32,
    parts: AtomicU64,
    reports: AtomicU64,
    /// -1 before the first submission, then whether reports have their own times.
    segments: AtomicI32,
    slots: [Slot; SLOTS],
    #[cfg(test)]
    slot_count: usize,
    /// The slot in use, and how many of its parts were seen finished.
    slot: AtomicU32,
    seen: AtomicU32,
    /// The top of its first part.
    first_top: AtomicU64,
    /// How long a part must be to be logged, in ms (the bits of an `f64`).
    longest: AtomicU64,
    period_warned: AtomicBool,
    frames: [Frame; FRAMES],
}

impl Times {
    pub const fn new() -> Self {
        Self::with_slot_count(SLOTS)
    }

    #[cfg(test)]
    pub(super) const fn with_slots(slot_count: usize) -> Self {
        Self::with_slot_count(slot_count)
    }

    const fn with_slot_count(
        #[cfg_attr(not(test), allow(unused_variables))] slot_count: usize,
    ) -> Self {
        Self {
            state: AtomicI32::new(-1),
            parts: AtomicU64::new(0),
            reports: AtomicU64::new(0),
            segments: AtomicI32::new(-1),
            slots: [const {
                Slot {
                    timed: AtomicBool::new(false),
                    frame: AtomicU64::new(0),
                    parts: AtomicU32::new(0),
                    number: AtomicU32::new(0),
                    reports: AtomicU32::new(0),
                    begin_ns: AtomicU64::new(0),
                    kept: [const {
                        Use {
                            number: AtomicU32::new(0),
                            times: [const { AtomicU64::new(0) }; REPORTS as usize],
                        }
                    }; KEPT],
                    ran: Ran::new(),
                }
            }; SLOTS],
            #[cfg(test)]
            slot_count,
            slot: AtomicU32::new(0),
            seen: AtomicU32::new(0),
            first_top: AtomicU64::new(0),
            longest: AtomicU64::new(200f64.to_bits()),
            period_warned: AtomicBool::new(false),
            frames: [const {
                Frame {
                    number: AtomicU64::new(0),
                    busy: AtomicU64::new(0),
                    span: AtomicU64::new(0),
                    pending: AtomicI32::new(0),
                    started: AtomicU64::new(0),
                    started_number: AtomicU64::new(0),
                }
            }; FRAMES],
        }
    }

    #[inline]
    fn slot_count(&self) -> usize {
        #[cfg(test)]
        {
            self.slot_count
        }
        #[cfg(not(test))]
        {
            SLOTS
        }
    }

    fn slot(&self, k: u32) -> &Slot {
        &self.slots[k as usize % self.slot_count()]
    }

    fn frame(&self, f: u64) -> &Frame {
        &self.frames[(f % FRAMES as u64) as usize]
    }

    /// Whether there are timestamps, decided at the first submission.
    fn on(&self, h: &PnVkbExecHost, d: &Device) -> bool {
        let state = self.state.load(Relaxed);
        if state >= 0 {
            return state == 1;
        }
        let made = self.make(h, d);
        self.state.store(made.into(), Relaxed);
        made
    }

    #[cold]
    fn make(&self, h: &PnVkbExecHost, d: &Device) -> bool {
        if d.d.tick_ns <= 0.0 {
            h.log("GPU time: the queue has no timestamps (optional hardware feature unavailable; GPU timing disabled)".into());
            return false;
        }
        let ready =
            d.own.cmd_reset.is_some() && d.own.cmd_time.is_some() && d.own.results.is_some();
        let pool = ready.then(|| {
            d.pool(
                QueryPoolInfo::TIMESTAMP,
                self.slot_count() as u32 * PER_SLOT,
            )
        });
        let Some(Ok(pool)) = pool else {
            h.red("GPU time: no timestamp query pool".into());
            return false;
        };
        self.parts.store(pool, Relaxed);
        h.log(format!(
            "GPU time: timestamps at {:.2} ns a tick",
            d.d.tick_ns
        ));
        true
    }

    /// Whether reports have times of their own, decided at the first submission.
    fn segments(&self, h: &PnVkbExecHost) -> bool {
        let on = self.segments.load(Relaxed);
        if on >= 0 {
            return on == 1;
        }
        let mut profile = 0;
        // SAFETY: null or the switch's text.
        let mode = unsafe { pn_sched_gpu_ts_mode((h.report_times)(&mut profile), profile) };
        // SAFETY: a static text.
        let from = unsafe { CStr::from_ptr(mode.from) }.to_string_lossy();
        let what = if mode.segment {
            "GPU time of their place in the submission"
        } else {
            "one time for the whole submission"
        };
        h.log(format!(
            "counter timestamps: {what} ({from}; DM_NVN_GPU_TS=segment / submission)"
        ));
        self.segments.store(mode.segment.into(), Relaxed);
        mode.segment
    }

    fn write(&self, d: &Device, cmd: Handle, pool: &AtomicU64, query: u32, top: bool) {
        if let Some(write) = d.own.cmd_time {
            let stage = if top { STAGE_TOP } else { STAGE_BOTTOM };
            // SAFETY: the replay's command buffer, being recorded, and a query of the pool.
            unsafe { write(cmd, stage, pool.load(Relaxed), query) }
        }
    }

    fn cmd_reset(&self, d: &Device, cmd: Handle, pool: &AtomicU64, first: u32, count: u32) {
        if let Some(reset) = d.own.cmd_reset {
            // SAFETY: as `write`.
            unsafe { reset(cmd, pool.load(Relaxed), first, count) }
        }
    }

    /// A submission of `frame` begins in slot `k` and command buffer `cmd`.
    pub fn begin(&self, h: &PnVkbExecHost, d: &Device, cmd: Handle, k: u32, frame: u64) {
        if !self.on(h, d) {
            return;
        }
        self.cmd_reset(d, cmd, &self.parts, k * PER_SLOT, PER_SLOT);
        self.write(d, cmd, &self.parts, k * PER_SLOT, true);
        let s = self.slot(k);
        s.frame.store(frame, Relaxed);
        s.parts.store(1, Relaxed);
        s.ran.begin();
        s.timed.store(true, Release);
        self.seen.store(0, Relaxed);
        let f = self.frame(frame);
        if f.number.load(SeqCst) != frame {
            f.number.store(frame, SeqCst);
            f.busy.store(0, SeqCst);
            f.pending.store(0, SeqCst);
            f.span.store(0, SeqCst);
        }
        f.pending.fetch_add(1, SeqCst);
        self.slot.store(k, Relaxed);
        s.reports.store(0, Relaxed);
        s.number.fetch_add(1, SeqCst);
        if self.segments(h) && self.reports.load(Relaxed) == 0 {
            match d.pool(QueryPoolInfo::TIMESTAMP, self.slot_count() as u32 * REPORTS) {
                Ok(pool) => self.reports.store(pool, Relaxed),
                Err(_) => {
                    self.segments.store(0, Relaxed);
                    h.red(
                        "segment timestamps: no query pool: one time for the whole submission"
                            .into(),
                    );
                }
            }
        }
        if self.reports.load(Relaxed) != 0 {
            self.cmd_reset(d, cmd, &self.reports, k * REPORTS, REPORTS);
        }
    }

    /// The work of slot `k` is done: its parts' times go to its frame.
    #[cfg(test)]
    pub fn slot_done(&self, h: &PnVkbExecHost, d: &Device, k: u32) {
        let _ = self.slot_done_span(h, d, k);
    }

    fn slot_done_checked(&self, h: &PnVkbExecHost, d: &Device, k: u32) {
        let Some((tick, span_ns)) = self.slot_done_span(h, d, k) else {
            return;
        };
        let begin_ns = self.slot(k).begin_ns.load(Relaxed);
        let wall_ns = if begin_ns != 0 {
            (h.now)().saturating_sub(begin_ns)
        } else {
            0
        };
        if timestamp_period_suspect(span_ns, wall_ns) && !self.period_warned.swap(true, Relaxed) {
            h.red(format!(
                "GPU time: timestampPeriod {tick:.2} ns looks too high (GPU span {:.1} ms vs wall {:.1} ms)",
                span_ns as f64 / 1e6,
                wall_ns as f64 / 1e6
            ));
        }
    }

    fn slot_done_span(&self, h: &PnVkbExecHost, d: &Device, k: u32) -> Option<(f64, u64)> {
        let s = self.slot(k);
        if !s.timed.replace(false) {
            return None;
        }
        let parts = s.parts.load(Relaxed).clamp(1, PARTS);
        let frame = s.frame.load(Relaxed);
        let mut t = [[0; 1]; PER_SLOT as usize];
        let t = &mut t[..2 * parts as usize];
        let ok = d.results(self.parts.load(Relaxed), k * PER_SLOT, t, 0) == 0;
        let f = self.frame(frame);
        if f.number.load(SeqCst) != frame {
            return None;
        }
        let mut out = None;
        let (first, last) = (t[0][0], t[t.len() - 1][0]);
        if ok && last > first {
            let tick = d.d.tick_ns;
            // SAFETY: two times a part.
            let p = unsafe { pn_vkb_part_times(t.as_ptr().cast(), parts) };
            // A part's GPU time is what a driver's long-command watchdog sees (the kernel ends a submission that runs too
            // long and the device is lost): the longest ones are logged
            let ms = p.longest as f64 * tick / 1e6;
            if ms >= f64::from_bits(self.longest.load(Relaxed)) {
                self.longest.store((ms * 1.25).to_bits(), Relaxed);
                h.log(format!(
                    "GPU time: a part ran {ms:.1} ms (part {} of {parts} of a submission of frame {frame}; the longest so far){}",
                    p.which + 1,
                    s.ran.of(p.which + 1)
                ));
            }
            f.busy.fetch_add((p.busy as f64 * tick) as u64, SeqCst);
            let ns = |t: u64| (t as f64 * tick) as u64;
            f.span.fetch_add(ns(last) - ns(first), SeqCst);
            out = Some((tick, ((last - first) as f64 * tick) as u64));
        }
        f.pending.fetch_sub(1, SeqCst);
        out
    }

    /// Slot `k` is used again: the times of its reports are read before its queries are reset.
    pub fn keep(&self, d: &Device, k: u32) {
        let s = self.slot(k);
        let (number, reports) = (s.number.load(SeqCst), s.reports.load(Relaxed));
        let pool = self.reports.load(Relaxed);
        if pool == 0 || number == 0 || reports == 0 {
            return;
        }
        let kept = &s.kept[number as usize % KEPT];
        kept.number.store(0, SeqCst);
        for i in 0..reports.min(REPORTS) {
            let mut t = [[0; 1]];
            let ok = d.results(pool, k * REPORTS + i, &mut t, 0) == 0;
            kept.times[i as usize].store(if ok { t[0][0] } else { 0 }, SeqCst);
        }
        kept.number.store(number, SeqCst);
        s.reports.store(0, Relaxed);
    }

    /// The GPU time of the report with this query, recorded in its slot's use `number`; 0 = there is none.
    pub fn report(&self, d: &Device, query: u32, number: u32) -> u64 {
        let s = self.slot(query / REPORTS);
        let kept = || {
            let mut uses = s.kept.iter();
            let one = uses.find(|u| u.number.load(SeqCst) == number)?;
            Some(one.times[(query % REPORTS) as usize].load(SeqCst))
        };
        kept().unwrap_or_else(|| {
            let mut t = [[0; 1]];
            let ours = s.number.load(SeqCst) == number;
            if ours && d.results(self.reports.load(Relaxed), query, &mut t, 0) == 0 {
                // (reused meanwhile)
                return kept().unwrap_or(t[0][0]);
            }
            0
        })
    }

    /// The parts of slot `k` the GPU has finished, read without waiting at each new part: one that ran long is logged while
    /// the submission is still being recorded ([`Self::slot_done`] reads them all only once its fence is reached, which a
    /// lost device never is).
    pub fn peek(&self, h: &PnVkbExecHost, d: &Device, k: u32, all: bool) {
        let s = self.slot(k);
        let parts = s.parts.load(Relaxed);
        while s.timed.load(Relaxed) && self.seen.load(Relaxed) + 1 < parts {
            let seen = self.seen.load(Relaxed);
            let mut t = [[0; 1]; 2];
            // (VK_NOT_READY: not run yet)
            if d.results(self.parts.load(Relaxed), k * PER_SLOT + 2 * seen, &mut t, 0) != 0 {
                break;
            }
            let [[top], [bottom]] = t;
            let ms = bottom.saturating_sub(top) as f64 * d.d.tick_ns / 1e6;
            if seen == 0 {
                self.first_top.store(top, Relaxed);
            }
            if ms >= 200.0 || all {
                let after = top.wrapping_sub(self.first_top.load(Relaxed));
                h.log(format!(
                    "GPU time: part {} of the submission of frame {} being recorded ran {ms:.1} ms (top to bottom; its top {:.3} s after the first part's; read at {:.3} s){}",
                    seen + 1,
                    s.frame.load(Relaxed),
                    after as f64 * d.d.tick_ns / 1e9,
                    (h.now)() as f64 / 1e9,
                    s.ran.of(seen + 1)
                ));
            }
            self.seen.store(seen + 1, Relaxed);
        }
    }

    /// Another part follows in slot `k`: the queries of this one's bottom and the next one's top, none without room.
    pub fn next_part(&self, k: u32) -> (u32, Option<(u32, u32)>) {
        let s = self.slot(k);
        let part = s.parts.load(Relaxed);
        let room = s.timed.load(Relaxed) && part < PARTS;
        let queries = room.then(|| {
            s.parts.store(part + 1, Relaxed);
            let next = k * PER_SLOT + 2 * part;
            (next - 1, next)
        });
        (part, queries)
    }

    /// What the part being recorded ran, noted with its number.
    fn ran(&self, note: impl FnOnce(&Ran, u32)) {
        let s = self.slot(self.slot.load(Relaxed));
        if s.timed.load(Relaxed) {
            note(&s.ran, s.parts.load(Relaxed));
        }
    }

    /// The last part of slot `k` ends.
    pub fn end(&self, d: &Device, cmd: Handle, k: u32) {
        let s = self.slot(k);
        if s.timed.load(Relaxed) {
            let last = k * PER_SLOT + 2 * s.parts.load(Relaxed) - 1;
            self.write(d, cmd, &self.parts, last, false);
        }
    }

    /// A query for a timestamp report of the submission being recorded, plus its slot's use number.
    /// Runs only on the replay thread, which alone advances `s.number`.
    pub fn report_query_and_use(&self) -> Option<(u32, u32)> {
        let k = self.slot.load(Relaxed);
        let s = self.slot(k);
        let n = s.reports.load(Relaxed);
        (self.reports.load(Relaxed) != 0 && n < REPORTS).then(|| {
            s.reports.store(n + 1, Relaxed);
            (k * REPORTS + n, s.number.load(Relaxed))
        })
    }

    /// A query for a timestamp report of the submission being recorded.
    #[cfg(test)]
    pub fn report_query(&self) -> Option<u32> {
        self.report_query_and_use().map(|(q, _)| q)
    }

    /// Nanoseconds a tick of the reports' times, 0 before there are any, and whether there are.
    pub fn reports_tick(&self, d: Option<&Device>) -> (f64, bool) {
        let on = self.reports.load(Relaxed) != 0;
        (d.filter(|_| on).map_or(0.0, |d| d.d.tick_ns), on)
    }

    pub fn frame_begins(&self, h: &PnVkbExecHost, frame: u64) {
        let f = self.frame(frame);
        if f.started_number.load(SeqCst) != frame {
            f.started.store((h.now)(), SeqCst);
            f.started_number.store(frame, SeqCst);
        }
    }

    /// When the replay began to record `frame`, by the host's clock; 0 = not known.
    pub fn frame_began(&self, frame: u64) -> u64 {
        let f = self.frame(frame);
        let known = f.started_number.load(SeqCst) == frame;
        if known { f.started.load(SeqCst) } else { 0 }
    }

    /// How far the GPU got in each slot's submission, when a fence is not reached.
    ///
    /// Parts run in order, so the first part without a result is the one the GPU is stuck in, or the last one it began. The
    /// lines of [`Self::peek`] only say how far it had got while the submission was recorded, a few ms in: a hang in Monster
    /// Hunter Rise read "7 of 20 finished" in one run and "4 of 12" in the next.
    #[cold]
    pub fn stall(&self, h: &PnVkbExecHost, d: &Device) {
        let pool = self.parts.load(Relaxed);
        for (k, s) in (0..).zip(&self.slots) {
            if pool == 0 || !s.timed.load(Relaxed) {
                continue;
            }
            let parts = s.parts.load(Relaxed).min(PARTS);
            let ran = |part: &u32| {
                let mut t = [[0; 1]; 2];
                d.results(pool, k * PER_SLOT + 2 * part, &mut t, 0) == 0
            };
            let done = (0..parts).take_while(ran).count() as u32;
            if done < parts {
                h.red(format!(
                    "GPU stall: slot {k} (frame {}): {done} of {parts} parts have a result; the first without one is part {}",
                    s.frame.load(Relaxed),
                    done + 1
                ));
                s.name(h, "stall", done, parts);
            }
        }
    }

    #[cold]
    pub fn hang(&self, h: &PnVkbExecHost, k: u32) {
        let s = self.slot(k);
        if s.timed.load(Acquire) {
            h.red(format!(
                "GPU hang: the submission being recorded (frame {}) had handed {} parts to the queue, {} of them seen finished",
                s.frame.load(Relaxed),
                s.parts.load(Relaxed).saturating_sub(1),
                self.seen.load(Relaxed)
            ));
            let handed = s.parts.load(Relaxed).saturating_sub(1);
            s.name(h, "hang", self.seen.load(Relaxed), handed);
        }
    }

    /// Where the GPU does not go on: of the oldest submission that is not finished, its frame and what its first part without a
    /// result ran.
    #[cold]
    fn stuck(&self, d: &Device) -> Option<(u64, String)> {
        let pool = self.parts.load(Relaxed);
        let unfinished = |(k, s): (u32, &Slot)| {
            let ran = |part: &u32| {
                let mut t = [[0; 1]; 2];
                d.results(pool, k * PER_SLOT + 2 * part, &mut t, 0) == 0
            };
            let on = pool != 0 && s.timed.load(Relaxed);
            let parts = s.parts.load(Relaxed).min(PARTS);
            let part = (0..parts).filter(|_| on).find(|p| !ran(p))?;
            // (the slots are used in turn)
            let age = u64::from(s.number.load(Relaxed)) * self.slot_count() as u64 + u64::from(k);
            Some((age, s.frame.load(Relaxed), s.ran.of(part + 1)))
        };
        let all = (0..).zip(&self.slots).filter_map(unfinished);
        all.min_by_key(|u| u.0).map(|(_, frame, ran)| (frame, ran))
    }

    /// Of the submission in slot `k`, being recorded: what its first part ran that was handed over and not seen finished; and
    /// the most draws a slot's submission has.
    #[cold]
    fn unseen(&self, k: u32) -> (Option<String>, u32) {
        let s = self.slot(k);
        let handed = s.parts.load(Relaxed).saturating_sub(1);
        let seen = self.seen.load(Relaxed);
        let part = s.timed.load(Acquire) && seen < handed;
        let draws = self.slots.iter().map(|s| s.ran.count()).max();
        (part.then(|| s.ran.of(seen + 1)), draws.unwrap_or(0))
    }

    /// The use of its slot the report with this query belongs to.
    #[cfg(test)]
    pub fn slot_use(&self, query: u32) -> u32 {
        self.slot(query / REPORTS).number.load(SeqCst)
    }

    pub fn write_part(&self, d: &Device, cmd: Handle, query: u32, top: bool) {
        self.write(d, cmd, &self.parts, query, top);
    }

    pub fn write_report(&self, d: &Device, cmd: Handle, query: u32, top: bool) {
        self.write(d, cmd, &self.reports, query, top);
    }

    /// How long the GPU worked on `frame` in ms, and from each submission's first part to its last one's end; -1 while its
    /// times are not in.
    pub fn frame_ms(&self, frame: u64) -> (f64, f64) {
        let f = self.frame(frame);
        if f.number.load(SeqCst) != frame || f.pending.load(SeqCst) != 0 {
            return (-1.0, -1.0);
        }
        let ms = |ns: &AtomicU64| ns.load(SeqCst) as f64 / 1e6;
        (ms(&f.busy), ms(&f.span))
    }
}

/// A flag only the replay thread changes.
trait Replace {
    fn replace(&self, v: bool) -> bool;
}

impl Replace for AtomicBool {
    fn replace(&self, v: bool) -> bool {
        let was = self.load(Relaxed);
        self.store(v, Relaxed);
        was
    }
}

/// Runs `f` once there are the replay's callbacks and its device.
fn with(f: impl FnOnce(&PnVkbExecHost, &Device)) {
    if let (Some(h), Some(d)) = (super::host(), super::device()) {
        f(h, d);
    }
}

/// [`Times::report`] for the effects: `query` as [`pn_vkb_times_report`] gave it.
pub(super) unsafe extern "C" fn report_ticks(query: u32, number: u32) -> u64 {
    match super::device() {
        Some(d) if query != 0 => EXEC.times.report(d, query - 1, number),
        _ => 0,
    }
}

/// The replay begins to record a submission of `frame`: its first one counts.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_frame_begins(frame: u64) {
    if let Some(h) = super::host() {
        EXEC.times.frame_begins(h, frame);
    }
}

/// When that was, by the host's clock; 0 = not known.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_frame_began(frame: u64) -> u64 {
    EXEC.times.frame_began(frame)
}

/// How long the GPU worked on `frame` in ms; -1 = its times are not in yet, or there are none.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_frame_gpu_ms(frame: u64) -> f64 {
    EXEC.times.frame_ms(frame).0
}

/// The same from the start of each submission's first part to its last one's end: more by the time the GPU waited for the
/// recording.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_frame_gpu_span_ms(frame: u64) -> f64 {
    EXEC.times.frame_ms(frame).1
}

/// A submission of `frame` begins in slot `slot`, in command buffer `cmd`, whose queries are reset here.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_times_begin(cmd: *mut c_void, slot: u32, frame: u64) {
    crate::diag::lost_frame(frame);
    // (the submission before in this slot. Without timestamps nothing is counted: then the parts are as large as on the fast path)
    let counted = EXEC.times.state.load(Relaxed) != 0;
    crate::diag::lost_draws(match counted {
        true => EXEC.times.slot(slot).ran.count(),
        false => u32::MAX,
    });
    with(|h, d| {
        EXEC.times.slot(slot).begin_ns.store((h.now)(), Relaxed);
        EXEC.times.begin(h, d, cmd, slot, frame);
    });
}

/// The part being recorded draws with these shaders (0: none), for the lines about a hang and a long part.
pub fn drew(vertex: u64, pixel: u64) {
    EXEC.times.ran(|r, part| r.draw(part, vertex, pixel));
}

/// As [`drew`], for a dispatch.
pub fn dispatched(compute: u64) {
    EXEC.times.ran(|r, part| r.dispatch(part, compute));
}

/// The GPU is done with the submission in `slot`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_times_done(slot: u32) {
    with(|h, d| EXEC.times.slot_done_checked(h, d, slot));
}

/// `slot` is about to be used again, its work done.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_times_keep(slot: u32) {
    with(|_, d| EXEC.times.keep(d, slot));
}

/// Writes the time at `query` of the parts into `cmd`: when a part begins (`top`) or ends. `UINT32_MAX`: nothing.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_times_stamp(cmd: *mut c_void, query: u32, top: bool) {
    if query != u32::MAX {
        with(|_, d| EXEC.times.write_part(d, cmd, query, top));
    }
}

/// The part in progress in `slot` ends and another follows: which part it is, from 1, and the queries of its end and of the
/// next one's begin (`UINT32_MAX`: none).
///
/// # Safety
///
/// Both results are valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_times_next_part(slot: u32, end: *mut u32, begin: *mut u32) -> u32 {
    let (part, queries) = EXEC.times.next_part(slot);
    let (e, b) = queries.unwrap_or((u32::MAX, u32::MAX));
    // SAFETY: as documented.
    unsafe {
        *end = e;
        *begin = b;
    }
    part
}

/// Looks at the parts of the submission in `slot` that are finished; a long one is logged, and with `log` each.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_times_peek(slot: u32, log: bool) {
    with(|h, d| EXEC.times.peek(h, d, slot, log));
}

/// The last part of the submission in `slot` ends in `cmd`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_times_end(cmd: *mut c_void, slot: u32) {
    with(|_, d| EXEC.times.end(d, cmd, slot));
}

/// A timestamp report of the submission being recorded: its query plus 1 for [`pn_vkb_times_report_stamp`], and in `number`
/// its slot's use, which its effect names. 0: it takes the submission's time.
///
/// # Safety
///
/// `number` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_times_report(number: *mut u64) -> u32 {
    if let Some((q, use_num)) = EXEC.times.report_query_and_use() {
        // SAFETY: as documented.
        unsafe { *number = use_num.into() };
        q + 1
    } else {
        0
    }
}

/// Writes that report's time into `cmd`, `top`: when the commands before it have begun, not ended.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_times_report_stamp(cmd: *mut c_void, query: u32, top: bool) {
    if query != 0 {
        with(|_, d| EXEC.times.write_report(d, cmd, query - 1, top));
    }
}

/// A fence is not reached: logs how far the GPU got in each slot's submission.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_times_stall() {
    with(|h, d| {
        EXEC.times.stall(h, d);
        crate::texture::scale_changes_stalled();
        let (frame, ran) = EXEC.times.stuck(d).unwrap_or_default();
        crate::diag::lost_stall(frame, ran);
    });
}

/// The GPU hangs: logs how much of the submission in `slot`, still being recorded, it was given and was seen to finish.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_times_hang(slot: u32) {
    if let Some(h) = super::host() {
        EXEC.times.hang(h, slot);
    }
    let (ran, draws) = EXEC.times.unseen(slot);
    crate::diag::lost_part(ran, draws);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_16_do_not_alias() {
        assert_eq!(SLOTS, 16);
        let t = Times::new();
        assert_eq!(t.slot_count(), 16);
        for k in 0..16u32 {
            t.slot(k).frame.store(u64::from(k) + 100, Relaxed);
        }
        for k in 0..16u32 {
            assert_eq!(t.slot(k).frame.load(Relaxed), u64::from(k) + 100);
        }
        assert_eq!(t.slot(16).frame.load(Relaxed), 100);
        assert_eq!(t.slot(24).frame.load(Relaxed), 108);
    }

    #[test]
    fn timestamp_period_suspect_flags_overreported_period() {
        assert!(!timestamp_period_suspect(50_000_000, 1_000_000));
        assert!(!timestamp_period_suspect(30_000_000, 20_000_000));
        assert!(timestamp_period_suspect(31_000_000, 20_000_000));
        assert!(timestamp_period_suspect(49_500_000, 31_600_000));
    }
}
