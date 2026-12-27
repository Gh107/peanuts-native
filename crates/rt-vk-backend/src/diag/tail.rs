// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The tail of a frame, for `DM_NVN_OVERLAP_STATS` ([`super::overlap`]): what the GPU does after the last pass, dispatch
//! or copy that touches guest memory. A game could go on once the tail starts, while the GPU still runs it.
//!
//! The replay names each pass, dispatch and copy as it records it, and what it reads and writes of guest memory. At the
//! frame's end the operations are walked from the last one back: one that writes guest memory, or reads some that cannot
//! be copied, ends the walk, and so does one that reads more in place than the budget for copies has left. Every few
//! frames two in a row are timed with the timestamps of `DM_VK_GPUPROF` (`gpu_marks.rs`), which give the tail's GPU time
//! and what a game's timestamp reports in it would have read, had they been guessed from the frame before.

use super::PnVkbDiagHost;
use super::overlap::{CLASSES, PAGE, Pages, PnVkbEffect, STORAGE};
use rt_ir::{
    OP_CLEAR_BUF, OP_COPY_B2B, OP_COPY_B2T, OP_COPY_T2B, OP_COPY_T2T, OP_DLSS, OP_FENCE_SYNC,
    OP_RENDER_COND, OP_TF_STATE, OP_UPDATE_UB, OP_WAIT_EVENT, OP_WAIT_SYNC,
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

/// What a tail may leave out of its way.
struct Rule {
    /// What may be copied instead of read in place, in bytes.
    budget: u64,
    /// Whether writes the CPU cannot see end the walk.
    hidden: bool,
    /// Whether the CPU could write the inline updates that allow it ([`Frame::updates`]).
    updates: bool,
}

const fn rule(kib: u64, hidden: bool, updates: bool) -> Rule {
    let budget = kib << 10;
    Rule {
        budget,
        hidden,
        updates,
    }
}

const TAILS: [Rule; 5] = [
    rule(0, true, false),
    rule(64, true, false),
    rule(256, true, false),
    rule(256, false, false),
    rule(256, true, true),
];
/// The tail whose start is described.
const SHOWN: usize = 2;
/// The tail whose reports are compared, and whose blockers are named.
const DEPOSITED: usize = 4;
/// Blockers named, and taken away one after the other.
const CHAIN: usize = 3;
/// The tails, then the last one without its first, its first two and its first three blockers.
const STARTS: usize = TAILS.len() + CHAIN;

/// What becomes of an inline update if the CPU writes it when the game goes on; the later ones are why it cannot.
const FATES: [&str; 5] = [
    "not read again by their submission",
    "read again only where a copy could be bound",
    "written again by the GPU",
    "read again as storage",
    "maybe read again by address",
];
const BOUND: usize = 1;
const REWRITTEN: usize = 2;
const AS_STORAGE: usize = 3;
const BY_ADDRESS: usize = 4;

/// What a frame's commands are listed as, in the order they are recorded. The first ones are the operations' kinds.
const EVENTS: [&str; 13] = [
    "pass",
    "dispatch",
    "copy",
    "copy of updates",
    "transform feedback",
    "texture write-back",
    "update",
    "timestamp",
    "report",
    "event",
    "sync",
    "end of submission",
    "present copy",
];
const UPDATE_RECORD: usize = 6;
const TIMESTAMP: usize = 7;
const REPORT: usize = 8;
const EVENT: usize = 9;
const SYNC: usize = 10;
const END: usize = 11;
const PRESENT: usize = 12;
/// Commands kept, and listed.
const KEPT: usize = 512;
const LISTED: usize = 32;
/// Passes listed with what they read.
const PASSES: usize = 8;

/// Operations and ranges kept of a frame. One with more is left out of the averages, and counted.
const OPS: usize = 8192;
const READS: usize = 65536;
const WRITES: usize = 8192;
/// Slots, a power of two, of the filter for ranges an operation reads again.
const SEEN: usize = 4096;
/// Differences kept between two reports.
const ERRORS: usize = 4096;
/// Frames timed in one go: a report's guess needs the frame before.
const SPAN: u32 = 2;

#[derive(Clone, Copy, Default)]
struct Op {
    kind: u32,
    /// Its submission, counted in the frame.
    sub: u32,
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

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
struct Range {
    addr: u64,
    len: u64,
}

impl Range {
    fn end(self) -> u64 {
        self.addr.saturating_add(self.len)
    }
}

/// A range read in place, with its place in [`CLASSES`].
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Read {
    range: Range,
    class: u32,
}

/// Bytes by class.
type Bytes = [u64; CLASSES.len()];

/// What ends a walk, and what it reads that nothing after it does.
#[derive(Clone, Copy)]
struct Blocker {
    op: usize,
    reads: Bytes,
}

/// What a frame's walks found.
struct Found {
    starts: [usize; STARTS],
    /// The stamps there were once the operation before each start was recorded.
    from: [usize; STARTS],
    chain: Vec<Blocker>,
    /// Inline updates by what becomes of them.
    fates: [u64; FATES.len()],
}

/// A command in a frame's order: its place in [`EVENTS`], and its number (a pass) or how many in a row.
#[derive(Clone, Copy)]
struct Event {
    what: usize,
    n: u64,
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
    reads: Vec<Read>,
    /// What each operation writes, in order.
    writes: Vec<(usize, Range)>,
    reports: Vec<Report>,
    events: Vec<Event>,
    subs: u32,
    lost: bool,
}

impl Frame {
    fn reads_of(&self, op: usize) -> &[Read] {
        let end = self.ops.get(op + 1).map_or(self.reads.len(), |o| o.reads);
        &self.reads[self.ops[op].reads..end]
    }

    /// What operation `op` reads that is not in `copied` yet, and now is: the bytes, and the ranges into `new`.
    fn take(&self, op: usize, copied: &mut HashSet<Range>, new: &mut Vec<Range>) -> Bytes {
        let mut bytes = Bytes::default();
        new.clear();
        for r in self.reads_of(op) {
            if copied.insert(r.range) {
                bytes[r.class as usize] += r.range.len;
                new.push(r.range);
            }
        }
        bytes
    }

    /// The operations that end the walk back from the frame's end: the first one, then with each one before taken away,
    /// `n` at most. `deposited`: the operations the CPU could do ([`Frame::updates`]).
    fn walk(&self, rule: &Rule, deposited: &[bool], n: usize) -> Vec<Blocker> {
        let (mut copied, mut new) = (HashSet::new(), Vec::new());
        let mut spent = 0;
        let mut found = Vec::new();
        for (i, op) in self.ops.iter().enumerate().rev() {
            let reads = self.take(i, &mut copied, &mut new);
            let bytes: u64 = reads.iter().sum();
            let writes = op.seen || op.hidden && rule.hidden;
            let writes = writes && !(rule.updates && deposited[i]);
            if op.fixed || writes || spent + bytes > rule.budget {
                found.push(Blocker { op: i, reads });
                if found.len() == n {
                    break;
                }
                for r in &new {
                    copied.remove(r);
                }
            } else {
                spent += bytes;
            }
        }
        found
    }

    /// The operations that only write inline updates the CPU could write itself when the game goes on, and what becomes
    /// of each update.
    ///
    /// The game goes on before the tail is done, so the CPU writes while the tail runs. Later work of the submission must
    /// not need the GPU's own copy there, nor write the same bytes: the CPU's would be the older ones. What the tail read
    /// before the update is copied by the budget, like all it reads.
    fn updates(&self) -> (Vec<bool>, [u64; FATES.len()]) {
        struct Update {
            range: Range,
            op: usize,
            fate: usize,
        }
        let is_update = |op: usize| self.ops[op].kind == PN_VKB_OP_UPDATE;
        let updates = self.writes.iter().filter(|(op, _)| is_update(*op));
        let mut updates: Vec<Update> = updates
            .map(|(op, range)| Update {
                range: *range,
                op: *op,
                fate: 0,
            })
            .collect();
        updates.sort_by_key(|u| u.range.addr);
        let longest = updates.iter().map(|u| u.range.len).max().unwrap_or(0);
        let mut later = |range: Range, op: usize, fate: usize| {
            let lo = range.addr.saturating_sub(longest);
            let first = updates.partition_point(|u| u.range.addr < lo);
            let near = updates[first..].iter_mut();
            for u in near.take_while(|u| u.range.addr < range.end()) {
                let same = self.ops[u.op].sub == self.ops[op].sub;
                if u.range.end() > range.addr && u.op < op && same {
                    u.fate = u.fate.max(fate);
                }
            }
        };
        for op in 0..self.ops.len() {
            for r in self.reads_of(op) {
                let storage = r.class == STORAGE;
                later(r.range, op, if storage { AS_STORAGE } else { BOUND });
            }
        }
        for (op, range) in self.writes.iter().filter(|(op, _)| !is_update(*op)) {
            later(*range, *op, REWRITTEN);
        }
        // the last operation of each submission that reads by address
        let mut by_address = vec![0; self.subs as usize + 1];
        for (i, op) in self.ops.iter().enumerate().filter(|(_, op)| op.fixed) {
            by_address[op.sub as usize] = i;
        }
        let mut deposited: Vec<bool> = (0..self.ops.len()).map(is_update).collect();
        let mut fates = [0; FATES.len()];
        for u in &mut updates {
            if by_address[self.ops[u.op].sub as usize] > u.op {
                u.fate = BY_ADDRESS;
            }
            deposited[u.op] &= u.fate <= BOUND;
            fates[u.fate] += 1;
        }
        (deposited, fates)
    }

    fn find(&self) -> Found {
        let (deposited, fates) = self.updates();
        let mut starts = [0; STARTS];
        let mut chain = Vec::new();
        let after = |b: Option<&Blocker>| b.map_or(0, |b| b.op + 1);
        for (i, rule) in TAILS.iter().enumerate() {
            chain = self.walk(rule, &deposited, if i == DEPOSITED { CHAIN + 1 } else { 1 });
            starts[i] = after(chain.first());
        }
        for i in 1..=CHAIN {
            starts[DEPOSITED + i] = after(chain.get(i));
        }
        chain.truncate(CHAIN);
        Found {
            starts,
            from: starts.map(|t| t.checked_sub(1).map_or(0, |i| self.ops[i].recorded)),
            chain,
            fates,
        }
    }

    fn event(&mut self, what: usize) {
        let pass = what == PN_VKB_OP_PASS as usize;
        match self.events.last_mut() {
            Some(last) if last.what == what && !pass => last.n += 1,
            _ => {
                let n = if pass { self.passes(self.ops.len()) } else { 1 };
                self.events.push(Event { what, n });
            }
        }
        if self.events.len() > KEPT {
            self.events.drain(..KEPT / 2);
        }
    }

    fn clear(&mut self, number: u64) {
        self.ops.clear();
        self.reads.clear();
        self.writes.clear();
        self.reports.clear();
        self.events.clear();
        (self.number, self.subs, self.lost) = (number, 0, false);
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

/// A timed frame's end: its tails and what its reports say.
struct Timed {
    number: u64,
    found: Found,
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
    fates: [u64; FATES.len()],
    /// Timed frames, the ticks of each tail and of the frame in ms, and those whose last tail has no timestamp of its own.
    timed: u64,
    tail_ms: [f64; STARTS],
    frame_ms: f64,
    late: u64,
    /// Timed frames in a row whose tails hold other reports.
    changed: u64,
    errors: Vec<f64>,
}

pub(super) struct Tail {
    frame: Frame,
    /// The last whole frame, and what blocks its last tail.
    shown: Frame,
    chain: Vec<Blocker>,
    /// The filter of ranges the current operation has read.
    seen: Box<[(usize, Read)]>,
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
            shown: Frame::default(),
            chain: Vec::new(),
            seen: vec![(0, Read::default()); SEEN].into(),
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
        self.frame.subs += 1;
    }

    /// The submission has been handed to the queue.
    pub fn queued(&mut self) {
        self.frame.event(END);
    }

    /// The frame's picture is handed to the present thread, which copies it.
    pub fn present(&mut self) {
        self.frame.event(PRESENT);
    }

    /// The CPU will signal an event once the submission is done.
    pub fn signal(&mut self) {
        self.frame.event(EVENT);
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
            OP_UPDATE_UB => {
                self.frame.event(UPDATE_RECORD);
                self.pending = Some(PN_VKB_OP_UPDATE);
            }
            OP_FENCE_SYNC | OP_WAIT_SYNC | OP_WAIT_EVENT => self.frame.event(SYNC),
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
            sub: self.frame.subs,
            reads: self.frame.reads.len(),
            fixed: std::mem::take(&mut self.fixed),
            recorded: if kind == PN_VKB_OP_DISPATCH {
                usize::MAX
            } else {
                0
            },
            ..Op::default()
        });
        self.frame.event(kind as usize);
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

    pub fn read(&mut self, class: u32, addr: u64, len: u64) {
        if len == 0 || self.current().is_none() {
            return;
        }
        let range = Range { addr, len };
        let r = Read { range, class };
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
        let op = self.frame.ops.len() - 1;
        if self.frame.writes.len() == WRITES {
            self.frame.lost = true;
        } else {
            self.frame.writes.push((op, Range { addr, len }));
        }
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
        let what = if e.is_timestamp() { TIMESTAMP } else { REPORT };
        self.frame.event(what);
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

    /// Whether the frame is one of those that are timed.
    fn in_span(&self) -> bool {
        let number = self.frame.number;
        number < self.until && number + u64::from(SPAN) >= self.until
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
        if frame.lost {
            self.sums.lost += 1;
            self.frame.clear(number);
        } else {
            let found = frame.find();
            self.sums.add(frame, &found);
            self.chain.clone_from(&found.chain);
            if self.in_span() {
                self.timed.push(Timed {
                    number: self.frame.number,
                    found,
                    reports: self.frame.reports.clone(),
                });
            }
            std::mem::swap(&mut self.frame, &mut self.shown);
            self.frame.clear(number);
        }
        self.seen.fill((0, Read::default()));
    }

    /// The timestamps are there: `times` in ticks of `ns`.
    pub fn times(&mut self, times: &[u64], ns: f64) {
        // the last timed frame may not have ended here yet
        if !self.frame.lost && self.in_span() {
            self.timed.push(Timed {
                number: self.frame.number,
                found: self.frame.find(),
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
                .filter(|r| r.ticks != 0 && r.ops > timed.found.starts[DEPOSITED])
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

    /// Adds a timed frame's work and its tails'. Returns the time the last tail starts at, and whether that is where it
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
            let (ops, from) = (timed.found.starts[tail], timed.found.from[tail]);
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
        let tails = std::array::from_fn::<_, STARTS, _>(|t| work(start(t).0));
        let shown = start(DEPOSITED);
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

    /// What the frames since the last report wrote, their tail, and of the last whole frame what blocks the tail, what its
    /// last passes read and the order of its last commands: a line each. `reads`: the text of what the frames read.
    pub fn lines(&mut self, frame: u64, frames: u64, reads: &str) -> [String; 5] {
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
        let each = |n: &[f64], digits: usize| -> String {
            let n: Vec<String> = n.iter().map(|n| format!("{n:.digits$}")).collect();
            n.join(" / ")
        };
        let time = if s.timed == 0 {
            "no GPU times".to_owned()
        } else {
            let n = s.timed as f64;
            format!(
                "{} of {:.1} ms GPU ({} frames timed, {} of them from the next timestamp on)",
                each(&s.tail_ms.map(|ms| ms / n)[..TAILS.len()], 1),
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
            "overlap tail up to frame {frame}: budget 0 / 64 / 256 KiB / 256 KiB and writes the CPU cannot see ignored / 256 KiB and inline updates left to the CPU: starts after pass {} of {:.0}, {time}; written at the 256 KiB one's start: {}; reports a frame {:.1} ({:.1} timestamps, {:.1} in the last tail), in the order of the frame before in {:.0}%, {errors}{}",
            each(&s.before.map(|n| n as f64 / known), 0),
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
        let [updates, passes, order] = self.last_frame(&s, frame);
        [memory, tail, updates, passes, order]
    }

    fn last_frame(&self, s: &Sums, frame: u64) -> [String; 3] {
        let f = &self.shown;
        let known = s.frames.max(1) as f64;
        let fates: Vec<String> = FATES
            .iter()
            .zip(s.fates)
            .map(|(name, n)| format!("{:.1} {name}", n as f64 / known))
            .collect();
        let could = s.fates[..=BOUND].iter().sum::<u64>() as f64 / known;
        let all = f.passes(f.ops.len());
        let mut chain: Vec<String> = Vec::new();
        for (i, b) in self.chain.iter().enumerate() {
            let ms = s.tail_ms[DEPOSITED + i + 1] - s.tail_ms[DEPOSITED + i];
            let gain = match s.timed {
                0 => "no GPU time".to_owned(),
                n => format!("{:.1} ms more without it", ms / n as f64),
            };
            chain.push(format!("{}. {}: {gain}", i + 1, f.describe(b)));
        }
        if chain.is_empty() {
            chain.push("nothing".into());
        }
        let updates = format!(
            "overlap updates up to frame {frame}: {:.1} a frame, {could:.1} could be left to the CPU ({}); the others: {}; what then still blocks the 256 KiB tail, in frame {} of {all} passes: {}",
            s.fates.iter().sum::<u64>() as f64 / known,
            fates[..=BOUND].join(", "),
            fates[BOUND + 1..].join(", "),
            f.number,
            chain.join("; ")
        );
        let (mut copied, mut new) = (HashSet::new(), Vec::new());
        let (mut sum, mut pass) = (0, all);
        let mut passes = Vec::new();
        for (i, op) in f.ops.iter().enumerate().rev() {
            let bytes = f.take(i, &mut copied, &mut new);
            sum += bytes.iter().sum::<u64>();
            if op.kind == PN_VKB_OP_PASS {
                let list = classes(&bytes);
                passes.push(format!("{pass}: {list} ({:.1})", sum as f64 / 1e3));
                pass -= 1;
            }
            if passes.len() == PASSES {
                break;
            }
        }
        let passes = format!(
            "overlap passes up to frame {frame}: the last ones of frame {}, KB read in place that nothing after them reads (all from there on): {}",
            f.number,
            passes.join("; ")
        );
        let first = f.events.len().saturating_sub(LISTED);
        let order: Vec<String> = f.events[first..]
            .iter()
            .map(|e| match (e.what, e.n) {
                (0, n) => format!("pass {n}"),
                (what, 1) => EVENTS[what].to_owned(),
                (what, n) => format!("{} x{n}", EVENTS[what]),
            })
            .collect();
        let order = format!(
            "overlap order up to frame {frame}: the last commands of frame {}: {}",
            f.number,
            order.join(", ")
        );
        [updates, passes, order]
    }
}

/// Bytes by class in KB, those that are none left out.
fn classes(bytes: &Bytes) -> String {
    let some = CLASSES.iter().zip(bytes).filter(|(_, n)| **n != 0);
    let some: Vec<String> = some
        .map(|(name, n)| format!("{name} {:.1}", *n as f64 / 1e3))
        .collect();
    if some.is_empty() {
        "nothing".into()
    } else {
        some.join(" + ")
    }
}

impl Frame {
    fn describe(&self, b: &Blocker) -> String {
        let op = &self.ops[b.op];
        let pass = self.passes(b.op + 1);
        let mut why = Vec::new();
        let writes = op.writes.iter();
        let (n, bytes) = writes.fold((0, 0), |sum, w| (sum.0 + w.0, sum.1 + w.1));
        if n != 0 {
            why.push(format!("{n} writes, {bytes} B"));
        }
        if op.fixed {
            why.push("reads by address".to_owned());
        }
        if b.reads.iter().any(|n| *n != 0) {
            why.push(format!("reads KB {}", classes(&b.reads)));
        }
        let name = match op.kind {
            PN_VKB_OP_PASS => format!("pass {pass}"),
            kind => format!("{} after pass {pass}", EVENTS[kind as usize]),
        };
        format!("{name} ({})", why.join(", "))
    }
}

impl Sums {
    fn add(&mut self, frame: &Frame, found: &Found) {
        self.frames += 1;
        for (sum, tail) in self.before.iter_mut().zip(&found.starts) {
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
        for (sum, n) in self.fates.iter_mut().zip(found.fates) {
            *sum += n;
        }
        let compared = found.starts[DEPOSITED];
        self.in_tail += frame.reports.iter().filter(|r| r.ops > compared).count() as u64;
        let shown = found.starts[SHOWN];
        if let Some(i) = shown.checked_sub(1) {
            let op = &frame.ops[i];
            for (pool, (n, bytes)) in op.writes.iter().enumerate() {
                self.last_writes[source(op.kind)].0 += u64::from(*n);
                self.last_writes[source(op.kind)].1 += bytes;
                self.last_pools[pool] += u64::from(*n);
            }
            self.last_reads += frame.reads_of(i).iter().map(|r| r.range.len).sum::<u64>();
            self.last_fixed += u64::from(op.fixed);
        }
    }
}

const _: () = assert!(POOLS.len() <= CLASSES.len() && PAGE == 4096);
const _: () = assert!(PRESENT == EVENTS.len() - 1 && DEPOSITED == TAILS.len() - 1);

#[cfg(test)]
mod tests {
    use super::super::overlap::{PN_VKB_READ_UNIFORM, PN_VKB_READ_VERTEX};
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
        t.read(PN_VKB_READ_VERTEX, 0x1000, 200 << 10);
        t.op(PN_VKB_OP_DISPATCH);
        t.op(PN_VKB_OP_PASS);
        t.read(PN_VKB_READ_VERTEX, 0x1000, 60 << 10);
        // the same range again, in this operation and in a later one: one copy
        t.read(PN_VKB_READ_VERTEX, 0x1000, 60 << 10);
        t.op(PN_VKB_OP_PASS);
        t.read(PN_VKB_READ_VERTEX, 0x1000, 60 << 10);
        t.op(PN_VKB_OP_PASS);
        assert_eq!(t.frame.reads.len(), 3);
        // 60 KiB for the last two readers, 200 more for the second pass: over 256 KiB
        assert_eq!(t.frame.find().starts[..4], [5, 2, 2, 2]);
        assert_eq!(t.frame.passes(5), 4);
        t.fixed();
        assert_eq!(
            t.frame.find().starts[..4],
            [6; 4],
            "nothing is left after the last one"
        );
        assert_eq!(Frame::default().find().starts[..4], [0; 4]);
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
        assert_eq!(t.frame.find().starts[..4], [3, 3, 3, 1]);
        t.write(&h, 0x5000, 1);
        assert_eq!(
            t.frame.find().starts[..4],
            [4; 4],
            "memory of no known pool is seen"
        );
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
            t.read(PN_VKB_READ_VERTEX, i, 1);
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
        t.read(PN_VKB_READ_VERTEX, 0x1000, 1024);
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
        assert_eq!(s.tail_ms[..4], [400.0, 600.0, 600.0, 600.0]);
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
        assert_eq!(t.sums.tail_ms[..TAILS.len()], [60.0; TAILS.len()]);
        assert_eq!(
            t.sums.tail_ms[STARTS - 1],
            90.0,
            "all of it without its blocker"
        );
        // a frame that touches nothing is all tail
        assert_eq!(t.span(20, 60), 2);
        t.stamp(0, 1, 20);
        t.end_frame(20);
        t.op(PN_VKB_OP_PASS);
        t.stamp(1, 3, 20);
        t.end_frame(21);
        t.sums = Sums::default();
        t.times(&[10, 30], 1e6);
        assert_eq!((t.sums.tail_ms, t.sums.late), ([20.0; STARTS], 0));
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
    fn an_update_the_gpu_needs_later_stays_with_the_gpu() {
        let (_w, h, mut t) = world();
        let update = |t: &mut Tail, at: u64| {
            t.op(PN_VKB_OP_UPDATE);
            t.write(&h, CACHED + at, 64);
        };
        t.begin();
        // read before it, or in the submission after it: nothing needs it any more
        t.op(PN_VKB_OP_PASS);
        t.read(STORAGE, CACHED, 64);
        update(&mut t, 0);
        t.op(PN_VKB_OP_PASS);
        t.read(PN_VKB_READ_UNIFORM, CACHED + 64, 64);
        t.begin();
        t.op(PN_VKB_OP_PASS);
        t.read(STORAGE, CACHED, 64);
        assert_eq!(t.frame.updates().1, [1, 0, 0, 0, 0]);
        // each reason, the last byte of the update being enough
        update(&mut t, 0x100);
        update(&mut t, 0x200);
        update(&mut t, 0x300);
        update(&mut t, 0x300);
        t.op(PN_VKB_OP_PASS);
        t.read(PN_VKB_READ_UNIFORM, CACHED + 0x13F, 1);
        t.read(STORAGE, CACHED + 0x23F, 1);
        t.write(&h, CACHED + 0x33F, 1);
        let (deposited, fates) = t.frame.updates();
        assert_eq!(fates, [1, 1, 2, 1, 0]);
        assert_eq!(deposited[4..], [true, false, false, false, false]);
        t.fixed();
        assert_eq!(t.frame.updates().1, [1, 0, 0, 0, 4]);
    }

    #[test]
    fn updates_left_to_the_cpu_do_not_end_the_last_tail() {
        let (_w, h, mut t) = world();
        t.begin();
        t.op(PN_VKB_OP_DISPATCH);
        t.fixed();
        t.op(PN_VKB_OP_PASS);
        t.read(PN_VKB_READ_VERTEX, 0x1000, 300 << 10);
        t.read(PN_VKB_READ_UNIFORM, 0x9_0000, 512);
        t.op(PN_VKB_OP_PASS);
        t.write(&h, CACHED, 16);
        t.op(PN_VKB_OP_PASS);
        t.read(PN_VKB_READ_UNIFORM, 0x9_0000, 512);
        t.op(PN_VKB_OP_UPDATE);
        t.write(&h, CACHED + 64, 64);
        let f = t.frame.find();
        assert_eq!(f.starts, [5, 5, 5, 5, 3, 2, 1, 0]);
        let chain: Vec<String> = f.chain.iter().map(|b| t.frame.describe(b)).collect();
        assert_eq!(
            chain,
            [
                "pass 2 (1 writes, 16 B)",
                "pass 1 (reads KB vertex 307.2)",
                "dispatch after pass 0 (reads by address)"
            ],
            "the uniform buffer is paid for by the last pass"
        );
    }

    #[test]
    fn the_lines() {
        let (_w, h, mut t) = world();
        for frame in 2..4 {
            t.op(PN_VKB_OP_PASS);
            t.read(PN_VKB_READ_VERTEX, 0x1000, 2000);
            t.record(OP_UPDATE_UB, &h);
            t.write(&h, NO_ACCESS, 3200);
            t.op(PN_VKB_OP_PASS);
            t.report(&h, &effect(0, 1, 1));
            t.end_frame(frame);
        }
        t.sums.timed = 2;
        t.sums.frame_ms = 34.4;
        t.sums.tail_ms = [10.2, 12.6, 12.6, 20.0, 16.0, 21.0, 34.0, 34.0];
        t.sums.errors = vec![0.3, 0.1, 0.2];
        let [memory, tail, updates, passes, order] = t.lines(3, 2, "READS");
        assert_eq!(
            memory,
            "overlap memory up to frame 3, a frame over 2: READS; written: updates 1.0 (3.2 KB), query results 1.0 (0.0 KB); in pools with CPU access: no access 1.0 (3.2 KB, 1.0 pages), cached 1.0 (0.0 KB, 1.0 pages); passes 2.0 (1.0 read, 0.0 write, 1.0 neither), dispatches 0.0 (0.0 read, 0.0 write, 0.0 neither), copies 1.0 (0.0 read, 1.0 write, 0.0 neither)"
        );
        assert_eq!(
            tail,
            "overlap tail up to frame 3: budget 0 / 64 / 256 KiB / 256 KiB and writes the CPU cannot see ignored / 256 KiB and inline updates left to the CPU: starts after pass 1 / 1 / 1 / 0 / 0 of 2, 5.1 / 6.3 / 6.3 / 10.0 / 8.0 of 17.2 ms GPU (2 frames timed, 0 of them from the next timestamp on); written at the 256 KiB one's start: updates 1.0 (3.2 KB), pool no access; reports a frame 1.0 (1.0 timestamps, 1.0 in the last tail), in the order of the frame before in 50%, guessed from the frame before off by 0.200 ms p50, 0.300 p95, 0.300 at most (3 compared, 0 times other reports)"
        );
        assert_eq!(
            updates,
            "overlap updates up to frame 3: 1.0 a frame, 1.0 could be left to the CPU (1.0 not read again by their submission, 0.0 read again only where a copy could be bound); the others: 0.0 written again by the GPU, 0.0 read again as storage, 0.0 maybe read again by address; what then still blocks the 256 KiB tail, in frame 2 of 2 passes: nothing"
        );
        assert_eq!(
            passes,
            "overlap passes up to frame 3: the last ones of frame 2, KB read in place that nothing after them reads (all from there on): 2: nothing (0.0); 1: vertex 2.0 (2.0)"
        );
        assert_eq!(
            order,
            "overlap order up to frame 3: the last commands of frame 2: pass 1, update, copy of updates, pass 2, timestamp"
        );
        t.op(PN_VKB_OP_PASS);
        t.fixed();
        for _ in 0..2 {
            t.record(OP_UPDATE_UB, &h);
        }
        t.record(OP_FENCE_SYNC, &h);
        t.signal();
        t.queued();
        t.present();
        t.end_frame(4);
        t.sums.timed = 2;
        t.sums.tail_ms[DEPOSITED + 1] = 5.0;
        let [_, _, updates, _, order] = t.lines(4, 1, "");
        assert!(updates.ends_with("passes: 1. pass 1 (reads by address): 2.5 ms more without it"));
        assert!(
            order.ends_with(": pass 1, update x2, sync, event, end of submission, present copy")
        );
        let [_, empty, ..] = t.lines(5, 2, "");
        assert!(empty.contains("no GPU times; written at the 256 KiB one's start: nothing;"));
        assert!(empty.ends_with("no two frames to compare"));
    }
}
