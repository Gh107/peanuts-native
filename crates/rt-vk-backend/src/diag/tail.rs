// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The tail of a frame, for `DM_NVN_OVERLAP_STATS` ([`super::overlap`]): what the GPU does after the last pass, dispatch
//! or copy that touches guest memory. A game could go on once the tail starts, while the GPU still runs it.
//!
//! The replay names each pass, dispatch and copy as it records it, and what it reads and writes of guest memory. At the
//! frame's end the operations are walked from the last one back: one that writes guest memory, or reads some that cannot
//! be copied, ends the walk, and so does one that reads more in place than the budget for copies has left. Every few
//! frames two in a row are timed with the timestamps of `DM_VK_GPUPROF` (`vka_gprof.c`), which give the tail's GPU time
//! and what a game's timestamp reports in it would have read, had they been guessed from the frame before.

use super::PnVkbDiagHost;
use super::overlap::{CLASSES, PAGE, Pages, PnVkbEffect};
use rt_ir::{
    OP_CLEAR_BUF, OP_COPY_B2B, OP_COPY_B2T, OP_COPY_T2B, OP_COPY_T2T, OP_DLSS, OP_RENDER_COND,
    OP_TF_STATE, OP_UPDATE_UB,
};
use std::collections::HashSet;

/// Operations of [`super::pn_vkb_overlap_op`]: a render pass begins.
pub const PN_VKB_OP_PASS: u32 = 0;
/// A dispatch of the game.
pub const PN_VKB_OP_DISPATCH: u32 = 1;
/// A copy, a fill or an upscale of the game, outside a pass.
const COPY: u32 = 2;
/// Inline updates of buffers, copied to where they belong.
pub const PN_VKB_OP_UPDATE: u32 = 3;
/// What transform feedback captured, copied out. Counts only if something is written.
pub const PN_VKB_OP_CAPTURE: u32 = 4;
/// Texture contents copied back into their storage. Counts only if something is written.
pub const PN_VKB_OP_WRITEBACK: u32 = 5;

/// Where a write comes from; the first ones by what is recorded ([`source`]).
const SOURCES: [&str; 6] = [
    "storage",
    "copies",
    "updates",
    "transform feedback",
    "texture write-back",
    "query results",
];
const QUERY: usize = 5;
/// The pools written to, by what the CPU can do with them (`NVN_MEMORY_POOL_FLAGS_CPU_*`).
const POOLS: [&str; 4] = ["no access", "uncached", "cached", "in no pool"];
/// The CPU cannot see what is written there.
const HIDDEN: usize = 0;

fn source(kind: u32) -> usize {
    match kind {
        PN_VKB_OP_PASS | PN_VKB_OP_DISPATCH => 0,
        COPY => 1,
        PN_VKB_OP_UPDATE => 2,
        PN_VKB_OP_CAPTURE => 3,
        _ => 4,
    }
}

/// What may be copied instead of read in place, in bytes, and whether writes the CPU cannot see end the walk.
const TAILS: [(u64, bool); 4] = [
    (0, true),
    (64 << 10, true),
    (256 << 10, true),
    (256 << 10, false),
];
/// The tail whose start and reports are described.
const SHOWN: usize = 2;

/// Operations and ranges kept of a frame. One with more is left out of the averages, and counted.
const OPS: usize = 8192;
const READS: usize = 65536;
/// Slots, a power of two, of the filter for ranges an operation reads again.
const SEEN: usize = 4096;
/// Differences kept between two reports.
const ERRORS: usize = 4096;
/// Frames timed in one go: a report's guess needs the frame before.
const SPAN: u32 = 2;

#[derive(Clone, Copy, Default)]
struct Op {
    kind: u32,
    /// Its first range in [`Frame::reads`]; they end where the next operation's begin.
    reads: usize,
    /// Reads guest memory that no copy could replace.
    fixed: bool,
    /// Writes guest memory the CPU can read, and other guest memory.
    seen: bool,
    hidden: bool,
    writes: [(u32, u64); POOLS.len()],
    /// The stamps there were when its work was recorded. A dispatch is named before that.
    recorded: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Range {
    addr: u64,
    len: u64,
}

#[derive(Clone, Copy)]
struct Report {
    r#type: u32,
    timestamp: bool,
    /// The operations before it.
    ops: usize,
    /// Its query and the query slot's use, which no other report has; its time in ticks, 0 = none yet.
    query: (u32, u64),
    ticks: u64,
}

/// What was recorded of a frame.
#[derive(Default)]
struct Frame {
    number: u64,
    ops: Vec<Op>,
    reads: Vec<Range>,
    reports: Vec<Report>,
    lost: bool,
}

impl Frame {
    fn reads_of(&self, op: usize) -> &[Range] {
        let end = self.ops.get(op + 1).map_or(self.reads.len(), |o| o.reads);
        &self.reads[self.ops[op].reads..end]
    }

    /// The first operation of each tail; the number of operations when it is empty.
    fn tails(&self) -> [usize; TAILS.len()] {
        let mut start = [None; TAILS.len()];
        let mut copied = HashSet::new();
        let mut bytes = 0;
        for (i, op) in self.ops.iter().enumerate().rev() {
            for r in self.reads_of(i) {
                if copied.insert(*r) {
                    bytes += r.len;
                }
            }
            for (start, (budget, hidden_counts)) in start.iter_mut().zip(TAILS) {
                let ends = op.fixed || op.seen || op.hidden && hidden_counts || bytes > budget;
                if ends && start.is_none() {
                    *start = Some(i + 1);
                }
            }
            if start.iter().all(Option::is_some) {
                break;
            }
        }
        start.map(|s| s.unwrap_or(0))
    }

    /// The stamps there were once the operation before each tail was recorded.
    fn recorded(&self, tails: &[usize; TAILS.len()]) -> [usize; TAILS.len()] {
        tails.map(|t| t.checked_sub(1).map_or(0, |i| self.ops[i].recorded))
    }

    fn passes(&self, before: usize) -> u64 {
        let ops = self.ops[..before].iter();
        ops.filter(|o| o.kind == PN_VKB_OP_PASS).count() as u64
    }
}

/// A timestamp of the timed frames.
#[derive(Clone, Copy)]
struct Stamp {
    frame: u64,
    /// The frame's operations named before it.
    ops: usize,
    /// The time since the stamp before is no work: the GPU waited for a submission or a part of one.
    gap: bool,
}

/// A timed frame's end: its tails, the first stamp each may start at, and what its reports say.
struct Timed {
    number: u64,
    tails: [usize; TAILS.len()],
    from: [usize; TAILS.len()],
    reports: Vec<Report>,
}

/// Operations of one kind: all, those that read and those that write guest memory in place, those that do neither.
#[derive(Clone, Copy, Default)]
struct Tally {
    all: u64,
    reads: u64,
    writes: u64,
    neither: u64,
}

#[derive(Default)]
struct Sums {
    /// Frames whose tail is known, and those with more operations than are kept.
    frames: u64,
    lost: u64,
    kinds: [Tally; 3],
    before: [u64; TAILS.len()],
    writes: [(u64, u64); SOURCES.len()],
    pools: [(u64, u64); POOLS.len()],
    pages: [u64; POOLS.len()],
    /// The operation the shown tail starts after: its writes by source and pool, the bytes it reads in place, and how
    /// often it reads what cannot be copied.
    last_writes: [(u64, u64); SOURCES.len()],
    last_pools: [u64; POOLS.len()],
    last_reads: u64,
    last_fixed: u64,
    reports: u64,
    timestamps: u64,
    in_tail: u64,
    same_order: u64,
    /// Timed frames, the ticks of each tail and of the frame in ms, and those whose shown tail has no timestamp of its own.
    timed: u64,
    tail_ms: [f64; TAILS.len()],
    frame_ms: f64,
    late: u64,
    /// Timed frames in a row whose tails hold other reports.
    changed: u64,
    errors: Vec<f64>,
}

pub(super) struct Tail {
    frame: Frame,
    /// The filter of ranges the current operation has read.
    seen: Box<[(usize, Range)]>,
    written: Pages,
    /// What the next write belongs to when no operation has been named for it yet.
    pending: Option<u32>,
    /// The next operation reads guest memory by address.
    fixed: bool,
    /// The last pool asked for: its range and its place in [`POOLS`].
    pool: (u64, u64, usize),
    /// The types of the last frame's reports, in order.
    order: Vec<u32>,
    next: u64,
    until: u64,
    stamps: Vec<Stamp>,
    timed: Vec<Timed>,
    sums: Sums,
}

impl Tail {
    pub fn new(frame: u64) -> Self {
        Tail {
            frame: Frame {
                number: frame,
                ..Frame::default()
            },
            seen: vec![(0, Range { addr: 0, len: 0 }); SEEN].into(),
            written: Pages::new(),
            pending: None,
            fixed: false,
            pool: (0, 0, 0),
            order: Vec::new(),
            next: frame + 1,
            until: 0,
            stamps: Vec::new(),
            timed: Vec::new(),
            sums: Sums::default(),
        }
    }

    /// A submission begins.
    pub fn begin(&mut self) {
        (self.pending, self.fixed) = (None, false);
        // a pool can go and another take its place
        self.pool = (0, 0, 0);
    }

    pub fn op(&mut self, kind: u32) {
        if matches!(kind, PN_VKB_OP_CAPTURE | PN_VKB_OP_WRITEBACK) {
            self.pending = Some(kind);
        } else {
            self.push(kind);
        }
    }

    /// The replay runs a record of a command list.
    pub fn record(&mut self, op: u32, h: &PnVkbDiagHost) {
        self.pending = None;
        match op {
            OP_COPY_B2B | OP_COPY_B2T | OP_COPY_T2B | OP_COPY_T2T | OP_CLEAR_BUF | OP_DLSS => {
                self.push(COPY);
            }
            // copied now, or later by a pass's end
            OP_UPDATE_UB => self.pending = Some(PN_VKB_OP_UPDATE),
            OP_TF_STATE => self.pending = Some(PN_VKB_OP_CAPTURE),
            // a predicate the GPU reads before the next work (DM_VK_RC_GPU)
            OP_RENDER_COND => self.fixed |= h.cfg().is_some_and(|c| c.dev.rc_gpu),
            _ => {}
        }
    }

    fn push(&mut self, kind: u32) {
        self.pending = None;
        if self.frame.ops.len() == OPS {
            self.frame.lost = true;
            return;
        }
        self.frame.ops.push(Op {
            kind,
            reads: self.frame.reads.len(),
            fixed: std::mem::take(&mut self.fixed),
            recorded: if kind == PN_VKB_OP_DISPATCH {
                usize::MAX
            } else {
                0
            },
            ..Op::default()
        });
    }

    /// The dispatch named last is recorded.
    pub fn dispatched(&mut self) {
        if let Some(op) = self.frame.ops.last_mut() {
            op.recorded = self.stamps.len();
        }
    }

    /// The operation being recorded. What comes before a frame's first one gets one of its own.
    fn current(&mut self) -> Option<&mut Op> {
        if self.frame.ops.is_empty() {
            self.push(COPY);
        }
        self.frame.ops.last_mut()
    }

    /// It reads guest memory that cannot be copied for it.
    pub fn fixed(&mut self) {
        if let Some(op) = self.current() {
            op.fixed = true;
        }
    }

    pub fn read(&mut self, addr: u64, len: u64) {
        if len == 0 || self.current().is_none() {
            return;
        }
        let r = Range { addr, len };
        let op = self.frame.ops.len();
        let hash = (addr ^ len << 40).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32;
        let seen = &mut self.seen[hash as usize % SEEN];
        if *seen == (op, r) {
            return;
        }
        *seen = (op, r);
        if self.frame.reads.len() == READS {
            self.frame.lost = true;
        } else {
            self.frame.reads.push(r);
        }
    }

    pub fn write(&mut self, h: &PnVkbDiagHost, addr: u64, len: u64) {
        if let Some(kind) = self.pending {
            self.push(kind);
        }
        let pool = self.pool(h, addr);
        self.written.add(pool as u32, addr, len);
        let Some(op) = self.current() else {
            return;
        };
        op.writes[pool].0 += 1;
        op.writes[pool].1 += len;
        if pool == HIDDEN {
            op.hidden = true;
        } else {
            op.seen = true;
        }
        let source = source(op.kind);
        self.count(source, pool, len);
    }

    fn count(&mut self, source: usize, pool: usize, len: u64) {
        for sum in [&mut self.sums.writes[source], &mut self.sums.pools[pool]] {
            sum.0 += 1;
            sum.1 += len;
        }
    }

    fn pool(&mut self, h: &PnVkbDiagHost, addr: u64) -> usize {
        if !(self.pool.0..self.pool.1).contains(&addr) {
            let (mut lo, mut flags) = (0, 0);
            let size = h.pool_at.map_or(0, |f| {
                // SAFETY: both results are writable; the host looks the address up.
                unsafe { f(addr, &mut lo, &mut flags) }
            });
            if size == 0 {
                return 3;
            }
            let class = match flags {
                f if f & 1 != 0 => HIDDEN,
                f if f & 2 != 0 => 1,
                _ => 2,
            };
            self.pool = (lo, lo.saturating_add(size), class);
        }
        self.pool.2
    }

    /// The CPU will write a report once the submission is done.
    pub fn report(&mut self, h: &PnVkbDiagHost, e: &PnVkbEffect) {
        let pool = self.pool(h, e.addr);
        self.written.add(pool as u32, e.addr, 16);
        self.count(QUERY, pool, 16);
        self.frame.reports.push(Report {
            r#type: e.r#type,
            timestamp: e.is_timestamp(),
            ops: self.frame.ops.len(),
            query: (e.v, e.q0),
            ticks: 0,
        });
    }

    /// The reports of a submission that is done, and the GPU times of those with a query, in order.
    pub fn report_times(&mut self, effects: &[PnVkbEffect], times: &[u64]) {
        let mut times = times.iter();
        for e in effects.iter().filter(|e| e.kind == 2 && e.v != 0) {
            let Some(ticks) = times.next() else {
                return;
            };
            let reports = self.timed.iter_mut().map(|t| &mut t.reports);
            if let Some(r) = reports
                .chain([&mut self.frame.reports])
                .flatten()
                .find(|r| r.query == (e.v, e.q0) && r.ticks == 0)
            {
                r.ticks = *ticks;
            }
        }
    }

    /// The frames to time from `frame` on: 0 = none now. `every`: the frames of a report.
    pub fn span(&mut self, frame: u64, every: u64) -> u32 {
        // from a frame's first submission on
        if frame < self.next || frame <= self.frame.number {
            return 0;
        }
        self.next = frame + (every / 6).max(8);
        self.until = frame + u64::from(SPAN);
        self.stamps.clear();
        self.timed.clear();
        SPAN
    }

    /// Timestamp `index` of the timed frames is written; `kind`: 1 a submission begins, 2 a part of one.
    pub fn stamp(&mut self, index: usize, kind: u32, frame: u64) {
        if index == 0 {
            self.stamps.clear();
        }
        // a frame's first stamps come before its first submission is announced here
        let ops = if frame == self.frame.number {
            self.frame.ops.len()
        } else {
            0
        };
        self.stamps.push(Stamp {
            frame,
            ops,
            gap: matches!(kind, 1 | 2),
        });
    }

    /// Goes on with frame `number`.
    pub fn end_frame(&mut self, number: u64) {
        let frame = &self.frame;
        for (sum, n) in self.sums.pages.iter_mut().zip(self.written.count) {
            *sum += n;
        }
        self.written.clear();
        let order: Vec<u32> = frame.reports.iter().map(|r| r.r#type).collect();
        self.sums.same_order += u64::from(order == self.order);
        self.order = order;
        self.sums.reports += frame.reports.len() as u64;
        self.sums.timestamps += frame.reports.iter().filter(|r| r.timestamp).count() as u64;
        let tails = frame.tails();
        if frame.lost {
            self.sums.lost += 1;
        } else {
            self.sums.add(frame, &tails);
        }
        let mut done = std::mem::take(&mut self.frame);
        if !done.lost && (done.number < self.until && done.number + u64::from(SPAN) >= self.until) {
            self.timed.push(Timed {
                number: done.number,
                tails,
                from: done.recorded(&tails),
                reports: std::mem::take(&mut done.reports),
            });
        }
        done.ops.clear();
        done.reads.clear();
        done.reports.clear();
        (done.number, done.lost) = (number, false);
        self.frame = done;
        self.seen.fill((0, Range { addr: 0, len: 0 }));
    }

    /// The timestamps are there: `times` in ticks of `ns`.
    pub fn times(&mut self, times: &[u64], ns: f64) {
        // the last timed frame may not have ended here yet
        if !self.frame.lost
            && self.frame.number < self.until
            && self.frame.number + u64::from(SPAN) >= self.until
        {
            let tails = self.frame.tails();
            self.timed.push(Timed {
                number: self.frame.number,
                tails,
                from: self.frame.recorded(&tails),
                reports: self.frame.reports.clone(),
            });
        }
        let mut before: Option<(u64, Vec<(u32, f64)>)> = None;
        for timed in std::mem::take(&mut self.timed) {
            let Some((start, own)) = self.time(&timed, times, ns) else {
                continue;
            };
            self.sums.late += u64::from(!own);
            let reports: Vec<(u32, f64)> = timed
                .reports
                .iter()
                .filter(|r| r.ticks != 0 && r.ops > timed.tails[SHOWN])
                .map(|r| (r.r#type, (r.ticks as f64 - start as f64) * ns / 1e6))
                .collect();
            if let Some((number, last)) = before.take()
                && number + 1 == timed.number
            {
                self.compare(&last, &reports);
            }
            before = Some((timed.number, reports));
        }
        self.stamps.clear();
    }

    /// Adds a timed frame's work and its tails'. Returns the time the shown tail starts at, and whether that is where it
    /// starts and not the next timestamp after it.
    fn time(&mut self, timed: &Timed, times: &[u64], ns: f64) -> Option<(u64, bool)> {
        let n = self.stamps.len().min(times.len());
        let mine: Vec<usize> = (0..n)
            .filter(|i| self.stamps[*i].frame == timed.number)
            .collect();
        let work = |after: usize| -> f64 {
            mine.iter()
                .filter(|i| **i > after && !self.stamps[**i].gap)
                .map(|i| times[*i].saturating_sub(times[i - 1]) as f64 * ns / 1e6)
                .sum()
        };
        let (first, last) = (*mine.first()?, *mine.last()?);
        // the last stamp before the tail's first operation: all work before it is done there
        let start = |tail: usize| {
            let (ops, from) = (timed.tails[tail], timed.from[tail]);
            let own = mine.iter().rev().find(|i| self.stamps[**i].ops == ops);
            let own = own.filter(|i| **i >= from);
            let next = || mine.iter().find(|i| self.stamps[**i].ops > ops);
            match own {
                _ if ops == 0 => (first, true),
                Some(i) => (*i, true),
                None => (next().copied().unwrap_or(last), false),
            }
        };
        let frame = work(first);
        let tails = std::array::from_fn::<_, { TAILS.len() }, _>(|t| work(start(t).0));
        let shown = start(SHOWN);
        self.sums.timed += 1;
        self.sums.frame_ms += frame;
        for (sum, ms) in self.sums.tail_ms.iter_mut().zip(tails) {
            *sum += ms;
        }
        Some((times[shown.0], shown.1))
    }

    fn compare(&mut self, last: &[(u32, f64)], now: &[(u32, f64)]) {
        if !last.iter().map(|r| r.0).eq(now.iter().map(|r| r.0)) {
            self.sums.changed += 1;
            return;
        }
        for (guess, real) in last.iter().zip(now) {
            if self.sums.errors.len() < ERRORS {
                self.sums.errors.push((guess.1 - real.1).abs());
            }
        }
    }

    /// What the frames since the last report wrote, and their tail: a line each. `reads`: the text of what they read.
    pub fn lines(&mut self, frame: u64, frames: u64, reads: &str) -> [String; 2] {
        let mut s = std::mem::take(&mut self.sums);
        let a_frame = |n: u64| n as f64 / frames.max(1) as f64;
        let kb = |n: u64| n as f64 / frames.max(1) as f64 / 1e3;
        let known = s.frames.max(1) as f64;
        let list = |items: Vec<String>| match items.is_empty() {
            true => "nothing".to_owned(),
            false => items.join(", "),
        };
        let counts = |names: &[&str], n: &[(u64, u64)]| -> Vec<String> {
            let items = names.iter().zip(n).filter(|(_, n)| n.0 != 0);
            items
                .map(|(name, n)| format!("{name} {:.1} ({:.1} KB)", a_frame(n.0), kb(n.1)))
                .collect()
        };
        let pools = POOLS
            .iter()
            .zip(s.pools)
            .zip(s.pages)
            .filter(|((_, n), _)| n.0 != 0)
            .map(|((name, n), pages)| {
                format!(
                    "{name} {:.1} ({:.1} KB, {:.1} pages)",
                    a_frame(n.0),
                    kb(n.1),
                    a_frame(pages)
                )
            })
            .collect();
        let kinds: Vec<String> = ["passes", "dispatches", "copies"]
            .iter()
            .zip(s.kinds)
            .map(|(name, t)| {
                let n = |n: u64| n as f64 / known;
                format!(
                    "{name} {:.1} ({:.1} read, {:.1} write, {:.1} neither)",
                    n(t.all),
                    n(t.reads),
                    n(t.writes),
                    n(t.neither)
                )
            })
            .collect();
        let memory = format!(
            "overlap memory up to frame {frame}, a frame over {frames}: {reads}; written: {}; in pools with CPU access: {}; {}",
            list(counts(&SOURCES, &s.writes)),
            list(pools),
            kinds.join(", ")
        );
        let each =
            |n: [f64; TAILS.len()], digits: usize| n.map(|n| format!("{n:.digits$}")).join(" / ");
        let time = if s.timed == 0 {
            "no GPU times".to_owned()
        } else {
            let n = s.timed as f64;
            format!(
                "{} of {:.1} ms GPU ({} frames timed, {} of them from the next timestamp on)",
                each(s.tail_ms.map(|ms| ms / n), 1),
                s.frame_ms / n,
                s.timed,
                s.late
            )
        };
        let mut last = counts(&SOURCES, &s.last_writes);
        let into = POOLS.iter().zip(s.last_pools).filter(|(_, n)| *n != 0);
        let into: Vec<&str> = into.map(|(name, _)| *name).collect();
        if !into.is_empty() {
            last.push(format!("pool {}", into.join(" and ")));
        }
        if s.last_reads != 0 {
            last.push(format!("reads {:.1} KB", kb(s.last_reads)));
        }
        if s.last_fixed != 0 {
            let share = 100.0 * s.last_fixed as f64 / known;
            last.push(format!("reads that cannot be copied in {share:.0}%"));
        }
        s.errors.sort_by(f64::total_cmp);
        let at = |q: f64| s.errors[((s.errors.len() - 1) as f64 * q).round() as usize];
        let errors = if s.errors.is_empty() {
            "no two frames to compare".to_owned()
        } else {
            format!(
                "guessed from the frame before off by {:.3} ms p50, {:.3} p95, {:.3} at most ({} compared, {} times other reports)",
                at(0.5),
                at(0.95),
                at(1.0),
                s.errors.len(),
                s.changed
            )
        };
        let tail = format!(
            "overlap tail up to frame {frame}: budget 0 / 64 / 256 KiB / 256 KiB and writes the CPU cannot see ignored: starts after pass {} of {:.0}, {time}; written there: {}; reports a frame {:.1} ({:.1} timestamps, {:.1} in the 256 KiB tail), in the order of the frame before in {:.0}%, {errors}{}",
            each(s.before.map(|n| n as f64 / known), 0),
            s.kinds[0].all as f64 / known,
            list(last),
            a_frame(s.reports),
            a_frame(s.timestamps),
            s.in_tail as f64 / known,
            100.0 * a_frame(s.same_order),
            match s.lost {
                0 => String::new(),
                n => format!("; {n} frames had more operations than are kept"),
            }
        );
        [memory, tail]
    }
}

impl Sums {
    fn add(&mut self, frame: &Frame, tails: &[usize; TAILS.len()]) {
        self.frames += 1;
        for (sum, tail) in self.before.iter_mut().zip(tails) {
            *sum += frame.passes(*tail);
        }
        for (i, op) in frame.ops.iter().enumerate() {
            // updates, captures and write-backs are copies the replay makes for the game
            let t = &mut self.kinds[op.kind.min(COPY) as usize];
            let (reads, writes) = (
                op.fixed || !frame.reads_of(i).is_empty(),
                op.seen || op.hidden,
            );
            t.all += 1;
            t.reads += u64::from(reads);
            t.writes += u64::from(writes);
            t.neither += u64::from(!reads && !writes);
        }
        let shown = tails[SHOWN];
        self.in_tail += frame.reports.iter().filter(|r| r.ops > shown).count() as u64;
        if let Some(i) = shown.checked_sub(1) {
            let op = &frame.ops[i];
            for (pool, (n, bytes)) in op.writes.iter().enumerate() {
                self.last_writes[source(op.kind)].0 += u64::from(*n);
                self.last_writes[source(op.kind)].1 += bytes;
                self.last_pools[pool] += u64::from(*n);
            }
            self.last_reads += frame.reads_of(i).iter().map(|r| r.len).sum::<u64>();
            self.last_fixed += u64::from(op.fixed);
        }
    }
}

const _: () = assert!(POOLS.len() <= CLASSES.len() && PAGE == 4096);

#[cfg(test)]
mod tests {
    use super::super::testhost::World;
    use super::*;

    const NO_ACCESS: u64 = 0x10_0000;
    const CACHED: u64 = 0x20_0000;

    fn world() -> (World, PnVkbDiagHost, Tail) {
        let w = World::new();
        w.pools(&[(NO_ACCESS, 0x1_0000, 0x21), (CACHED, 0x1_0000, 0x24)]);
        let h = w.host();
        (w, h, Tail::new(1))
    }

    fn effect(r#type: u32, v: u32, q0: u64) -> PnVkbEffect {
        PnVkbEffect {
            kind: 2,
            r#type,
            v,
            q0,
            addr: CACHED,
            ..Default::default()
        }
    }

    #[test]
    fn the_tail_starts_after_the_last_operation_that_touches_guest_memory() {
        let (_w, h, mut t) = world();
        t.op(PN_VKB_OP_PASS);
        t.write(&h, CACHED, 16);
        t.op(PN_VKB_OP_PASS);
        t.read(0x1000, 200 << 10);
        t.op(PN_VKB_OP_DISPATCH);
        t.op(PN_VKB_OP_PASS);
        t.read(0x1000, 60 << 10);
        // the same range again, in this operation and in a later one: one copy
        t.read(0x1000, 60 << 10);
        t.op(PN_VKB_OP_PASS);
        t.read(0x1000, 60 << 10);
        t.op(PN_VKB_OP_PASS);
        assert_eq!(t.frame.reads.len(), 3);
        // 60 KiB for the last two readers, 200 more for the second pass: over 256 KiB
        assert_eq!(t.frame.tails(), [5, 2, 2, 2]);
        assert_eq!(t.frame.passes(5), 4);
        t.fixed();
        assert_eq!(
            t.frame.tails(),
            [6; 4],
            "nothing is left after the last one"
        );
        assert_eq!(Frame::default().tails(), [0; 4]);
    }

    #[test]
    fn a_write_the_cpu_cannot_see_ends_only_the_tails_that_ask() {
        let (_w, h, mut t) = world();
        t.op(PN_VKB_OP_PASS);
        t.write(&h, CACHED + 5, 16);
        t.op(PN_VKB_OP_PASS);
        t.record(OP_UPDATE_UB, &h);
        t.write(&h, NO_ACCESS, 64);
        t.write(&h, NO_ACCESS + 64, 64);
        t.op(PN_VKB_OP_PASS);
        assert_eq!(t.frame.ops[2].kind, PN_VKB_OP_UPDATE);
        assert_eq!(t.frame.tails(), [3, 3, 3, 1]);
        t.write(&h, 0x5000, 1);
        assert_eq!(t.frame.tails(), [4; 4], "memory of no known pool is seen");
        let s = &t.sums;
        assert_eq!((s.writes[0], s.writes[2]), ((2, 17), (2, 128)));
        assert_eq!(s.pools, [(2, 128), (0, 0), (1, 16), (1, 1)]);
        assert_eq!(t.written.count[..4], [1, 0, 1, 1]);
    }

    #[test]
    fn records_name_the_operations_outside_passes() {
        let (w, h, mut t) = world();
        for op in [
            OP_COPY_B2B,
            OP_COPY_B2T,
            OP_COPY_T2B,
            OP_COPY_T2T,
            OP_CLEAR_BUF,
            OP_DLSS,
        ] {
            t.record(op, &h);
        }
        assert_eq!(t.frame.ops.len(), 6);
        // named by what they write, or not at all
        t.record(OP_TF_STATE, &h);
        t.record(rt_ir::OP_DRAW, &h);
        t.op(PN_VKB_OP_WRITEBACK);
        assert_eq!(t.frame.ops.len(), 6);
        t.write(&h, CACHED, 4);
        assert_eq!(t.frame.ops[6].kind, PN_VKB_OP_WRITEBACK);
        t.op(PN_VKB_OP_CAPTURE);
        t.begin();
        t.write(&h, CACHED, 4);
        assert_eq!(
            t.frame.ops.len(),
            7,
            "nothing is pending in a new submission"
        );
        // a predicate the GPU reads before the next work
        t.record(OP_RENDER_COND, &h);
        t.op(PN_VKB_OP_PASS);
        w.cfg(|c| c.dev.rc_gpu = true);
        t.record(OP_RENDER_COND, &h);
        t.op(PN_VKB_OP_PASS);
        t.op(PN_VKB_OP_PASS);
        let fixed: Vec<bool> = t.frame.ops[7..].iter().map(|o| o.fixed).collect();
        assert_eq!(fixed, [false, true, false]);
    }

    #[test]
    fn a_frame_with_too_much_is_left_out() {
        let (_w, _h, mut t) = world();
        for i in 0..=READS as u64 {
            t.read(i, 1);
        }
        assert!(t.frame.lost);
        assert_eq!(t.frame.reads.len(), READS);
        t.end_frame(2);
        assert_eq!((t.sums.lost, t.sums.frames), (1, 0));
        for _ in 0..=OPS {
            t.op(PN_VKB_OP_PASS);
        }
        assert!(t.frame.lost && t.frame.ops.len() == OPS);
        t.end_frame(3);
        t.op(PN_VKB_OP_PASS);
        t.end_frame(4);
        assert_eq!((t.sums.lost, t.sums.frames), (2, 1));
    }

    /// A frame of two passes that touch guest memory (the second only reads 1 KiB) and one that does not, a timestamp
    /// report after each, with the stamps the timer takes: `times` gets their ticks.
    fn timed_frame(
        t: &mut Tail,
        h: &PnVkbDiagHost,
        number: u64,
        times: &mut Vec<u64>,
        at: &[u64; 5],
    ) {
        t.stamp(times.len(), 1, number);
        if number != t.frame.number {
            t.end_frame(number);
        }
        t.begin();
        t.op(PN_VKB_OP_PASS);
        t.write(h, CACHED, 4);
        t.stamp(times.len() + 1, 0, number);
        t.op(PN_VKB_OP_PASS);
        t.read(0x1000, 1024);
        t.stamp(times.len() + 2, 0, number);
        // the next part: the GPU waited for it
        t.stamp(times.len() + 3, 2, number);
        t.op(PN_VKB_OP_PASS);
        t.report(h, &effect(0, number as u32, 7));
        t.stamp(times.len() + 4, 3, number);
        times.extend_from_slice(at);
    }

    #[test]
    fn a_tails_time_is_the_work_after_its_first_stamp() {
        let (_w, h, mut t) = world();
        assert_eq!(t.span(1, 60), 0, "not in the middle of a frame");
        assert_eq!(t.span(2, 60), 2);
        let mut times = Vec::new();
        timed_frame(&mut t, &h, 2, &mut times, &[100, 400, 500, 900, 1100]);
        timed_frame(&mut t, &h, 3, &mut times, &[1200, 1500, 1600, 2000, 2200]);
        // ends of the reports: 700 and 750 ticks after the shown tails start
        t.report_times(
            &[effect(0, 2, 6), effect(0, 2, 7), effect(0, 3, 7)],
            &[9, 1100, 2250],
        );
        t.times(&times, 1e6);
        let s = &t.sums;
        assert_eq!((s.timed, s.late, s.changed), (2, 0, 0));
        assert_eq!(s.frame_ms, 1200.0, "without the wait for the part");
        assert_eq!(s.tail_ms, [400.0, 600.0, 600.0, 600.0]);
        assert_eq!(s.errors, [50.0]);
        assert_eq!(t.span(4, 60), 0, "the next pair comes later");
        assert_eq!(t.span(12, 60), 2);
        assert!(t.timed.is_empty() && t.stamps.is_empty());
    }

    #[test]
    fn a_tail_without_a_stamp_of_its_own_starts_at_the_next() {
        let (_w, h, mut t) = world();
        assert_eq!(t.span(2, 60), 2);
        t.stamp(0, 1, 2);
        t.end_frame(2);
        t.op(PN_VKB_OP_DISPATCH);
        // a barrier before the dispatch: its work is still to come
        t.stamp(1, 0, 2);
        t.write(&h, CACHED, 4);
        t.dispatched();
        t.op(PN_VKB_OP_DISPATCH);
        t.stamp(2, 0, 2);
        t.dispatched();
        t.stamp(3, 3, 2);
        t.end_frame(3);
        t.times(&[10, 20, 40, 100], 1e6);
        assert_eq!((t.sums.timed, t.sums.late), (1, 1));
        assert_eq!(t.sums.tail_ms, [60.0; 4]);
        // a frame that touches nothing is all tail
        assert_eq!(t.span(20, 60), 2);
        t.stamp(0, 1, 20);
        t.end_frame(20);
        t.op(PN_VKB_OP_PASS);
        t.stamp(1, 3, 20);
        t.end_frame(21);
        t.sums = Sums::default();
        t.times(&[10, 30], 1e6);
        assert_eq!((t.sums.tail_ms, t.sums.late), ([20.0; 4], 0));
    }

    #[test]
    fn other_reports_are_not_compared() {
        let (_w, _h, mut t) = world();
        t.compare(&[(0, 1.0), (16, 2.0)], &[(0, 1.5), (16, 1.0)]);
        t.compare(&[(0, 1.0), (16, 2.0)], &[(16, 1.0), (0, 1.5)]);
        t.compare(&[(0, 1.0)], &[(0, 1.0), (0, 1.0)]);
        assert_eq!((t.sums.changed, &t.sums.errors[..]), (2, &[0.5, 1.0][..]));
    }

    #[test]
    fn the_lines() {
        let (_w, h, mut t) = world();
        for frame in 2..4 {
            t.op(PN_VKB_OP_PASS);
            t.read(0x1000, 2000);
            t.record(OP_UPDATE_UB, &h);
            t.write(&h, NO_ACCESS, 3200);
            t.op(PN_VKB_OP_PASS);
            t.report(&h, &effect(0, 1, 1));
            t.end_frame(frame);
        }
        t.sums.timed = 2;
        t.sums.frame_ms = 34.4;
        t.sums.tail_ms = [10.2, 12.6, 12.6, 20.0];
        t.sums.errors = vec![0.3, 0.1, 0.2];
        assert_eq!(
            t.lines(3, 2, "READS"),
            [
                "overlap memory up to frame 3, a frame over 2: READS; written: updates 1.0 (3.2 KB), query results 1.0 (0.0 KB); in pools with CPU access: no access 1.0 (3.2 KB, 1.0 pages), cached 1.0 (0.0 KB, 1.0 pages); passes 2.0 (1.0 read, 0.0 write, 1.0 neither), dispatches 0.0 (0.0 read, 0.0 write, 0.0 neither), copies 1.0 (0.0 read, 1.0 write, 0.0 neither)",
                "overlap tail up to frame 3: budget 0 / 64 / 256 KiB / 256 KiB and writes the CPU cannot see ignored: starts after pass 1 / 1 / 1 / 0 of 2, 5.1 / 6.3 / 6.3 / 10.0 of 17.2 ms GPU (2 frames timed, 0 of them from the next timestamp on); written there: updates 1.0 (3.2 KB), pool no access; reports a frame 1.0 (1.0 timestamps, 1.0 in the 256 KiB tail), in the order of the frame before in 50%, guessed from the frame before off by 0.200 ms p50, 0.300 p95, 0.300 at most (3 compared, 0 times other reports)",
            ]
        );
        let [_, empty] = t.lines(5, 2, "");
        assert!(empty.contains("no GPU times; written there: nothing;"));
        assert!(empty.ends_with("no two frames to compare"));
    }
}
