// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_NVN_TAIL_RELEASE`: the game goes on where its frame's tail begins, while the GPU still runs the tail.
//!
//! [`rt_scheduler::tail`] decides, [`rt_memory::tail`] keeps the ranges; here is what the replay asks and tells while it
//! records. It names each pass and each access to guest memory, at the same places as for the statistics
//! ([`crate::diag`]). Once a submission is cut, small ranges are bound as copies ([`pn_vkb_tail_bind`]) and the game's
//! inline updates wait in their queue ([`pn_vkb_tail_live`]), so that the GPU needs nothing of the game's memory anymore.
//! With the fence it is decided ([`pn_vkb_tail_commit`]): the updates become the CPU's, or the GPU copies them after all.
//!
//! The completion thread calls [`pn_vkb_tail_release`] when the GPU reaches the cut, and with the effects of the end
//! ([`pn_vkb_tail_end`]). What the CPU stores for the GPU is the game's memory: it is written once, before the game goes on.
//!
//! One thread records. What it notes for each draw is its own and takes no lock.
//!
//! With `DM_NVN_TAIL_RELEASE=2` the guest's ranges that a released tail reads as copies are hashed at the release and at the
//! end ([`Watched`]): a change shows where the game would have spoiled the picture without them. The guessed reports are
//! compared with the measured ones.

use crate::diag::{
    CLASSES, PN_VKB_BARRIER_GATE, PN_VKB_BARRIER_GMEM, PN_VKB_BARRIER_MESH, PN_VKB_DIAG_TAIL,
    PN_VKB_OP_CAPTURE, PN_VKB_OP_PASS, PN_VKB_OP_UPDATE, PN_VKB_READ_COPY, PN_VKB_READ_INDIRECT,
    PN_VKB_READ_STORAGE, PN_VKB_READ_STORAGE_RW, PN_VKB_READ_TEXEL, PN_VKB_READ_TEXEL_RW,
    PN_VKB_READ_UNIFORM, PN_VKB_READ_VERTEX, PnVkbDiagHost, PnVkbEffect,
};
use crate::vertex::PnVkbSpan;
use rt_memory::tail::{Held, RangeMap, Writes};
use rt_rendergraph::{
    PN_RG_END_AREA, PN_RG_END_BAR_HAZARD, PN_RG_END_BARRIER, PN_RG_END_CAUSE_MASK, PN_RG_END_CLEAR,
    PN_RG_END_COLOR_STORE, PN_RG_END_DEPTH, PN_RG_END_SUBMISSION, PN_RG_END_TARGETS,
    pn_rg_ub_reset,
};
use rt_scheduler::pn_sched_gpu_ticks_from_ns;
use rt_scheduler::tail as rules;
use rt_scheduler::tail::{AtEnd, Plan, Recorded, Release, Steps, Times, decide};
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::hash::{DefaultHasher, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

/// [`PnVkbDiagHost::tail_never`]: the host signals the timelines, so a cut in a submission cannot be seen.
pub const PN_VKB_TAIL_TIMELINE: u32 = 1 << 18;
/// A virtual pool exists.
pub const PN_VKB_TAIL_VIRTUAL: u32 = 1 << 11;
/// A mod may write the vertices after they are bound.
pub const PN_VKB_TAIL_HOOK: u32 = 1 << 19;
const _: () = assert!(
    PN_VKB_TAIL_TIMELINE == rules::TIMELINE
        && PN_VKB_TAIL_VIRTUAL == rules::VIRTUAL
        && PN_VKB_TAIL_HOOK == rules::HOOK
);

/// [`PnVkbEffect::kind`]: a submission whose tail is known here, by the fence in `addr`.
pub const PN_VKB_EFFECT_TAIL: i32 = 9;
/// [`PnVkbEffect::kind`]: nothing is left to do.
pub const PN_VKB_EFFECT_DONE: i32 = 10;

/// Copies are aligned for every use: no device asks for more for a uniform or storage buffer.
const ALIGN: u64 = 256;
/// Submissions of a frame that are told apart by their place in it.
const PLACES: usize = 8;

/// A piece of the replay's scratch memory: the `VkBuffer` and where in it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbCopy {
    pub buffer: u64,
    pub offset: u64,
}

/// What the CPU can do in the game's memory for the GPU. Each store is announced to whoever follows the game's writes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbGuest {
    pub store: unsafe extern "C" fn(addr: u64, bytes: *const c_void, len: usize),
    /// Stores an event's effect (kind 1).
    pub event: unsafe extern "C" fn(e: *const PnVkbEffect),
    /// Stores a timestamp report of this time, in the game's ticks.
    pub report: unsafe extern "C" fn(addr: u64, ticks: u64),
    /// The GPU time of the report with a query and its slot's use ([`PnVkbEffect::v`], [`PnVkbEffect::q0`]); 0 = none yet.
    pub ticks: unsafe extern "C" fn(query: u32, usage: u32) -> u64,
}

/// Where the submission was cut.
struct Cut {
    /// The value its first part signals, and the reports before it.
    value: u64,
    reports: usize,
    /// What spoiled the tail since.
    why: u32,
    /// Bytes copied since.
    spent: u64,
}

#[derive(Default)]
struct Recorder {
    /// The frame the game made the submission in, and its place there.
    frame: u64,
    place: usize,
    plans: [Plan; PLACES],
    steps: Steps,
    /// The step that read a range last.
    read: RangeMap<usize>,
    copies: RangeMap<PnVkbCopy>,
    /// The operation at hand (`PN_VKB_OP_*`).
    op: u32,
    /// What spoils the submission, noted anywhere in it.
    anywhere: u32,
    cut: Option<Cut>,
    /// What the GPU has yet to write that a copy could not hold ([`PnVkbDiagHost::tail_copy`] knows the inline updates).
    writes: Writes,
    /// The types of its timestamp reports.
    reports: Vec<u32>,
    unbounded: bool,
    /// The last pass that spoiled a tail, and why.
    ending: (usize, u32),
    /// What the CPU has yet to store for submissions on the queue.
    held: Held,
    /// `DM_NVN_TAIL_RELEASE=2`: the ranges the tail reads are noted.
    check: bool,
    watched: Vec<Watched>,
}

/// A range of guest memory that a tail reads, as a copy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Watched {
    addr: u64,
    len: u64,
    class: u32,
    /// The pass that reads it first, counted in its submission.
    pass: usize,
    /// Its bytes at the release; None: not readable.
    hash: Option<u64>,
}

/// An inline update the CPU stores.
struct Store {
    addr: u64,
    bytes: Vec<u8>,
}

/// A submission between its commit and its end.
struct Pending {
    fence: u64,
    place: usize,
    /// The types of its timestamp reports, and how many come before the cut.
    reports: Vec<u32>,
    before_cut: usize,
    release: Release,
    stores: Vec<Store>,
    released: Option<Instant>,
    watched: Vec<Watched>,
    /// The times its reports were given at the cut, in ns.
    guess: Vec<u64>,
}

/// What the recording and the completion thread share, once or twice a submission.
#[derive(Default)]
struct Shared {
    pending: Vec<Pending>,
    times: [Times; PLACES],
    /// The latest time the game has read from a report, in ns.
    reported: u64,
    stats: Stats,
}

#[derive(Default)]
struct Stats {
    first: u64,
    subs: u64,
    cut: u64,
    released: u64,
    copied: u64,
    updates: u64,
    /// The time from the releases to the submissions' ends, in ns: all, and the longest.
    early: u64,
    most: u64,
    /// Waits of the replay for a release, and for an end, with their time in ns.
    waits: [(u64, u64); 2],
    /// Submissions that were cut and waited all the same, and those whose last pass needs guest memory, by reason.
    kept: [u64; rules::WHY.len()],
    ending: [u64; rules::WHY.len()],
    /// Checked: ranges, those that changed, and how far off the guessed reports were, in ns.
    ranges: u64,
    changed: u64,
    errors: Vec<u64>,
}

/// Errors kept between two lines.
const ERRORS: usize = 1 << 16;

/// Frames between two lines about it all.
const EVERY: u64 = 600;

/// [RED] lines about changed ranges so far.
static CHANGED: AtomicI32 = AtomicI32::new(0);
static SHARED: Mutex<Option<Shared>> = Mutex::new(None);

fn shared<T>(f: impl FnOnce(&mut Shared) -> T) -> T {
    let mut s = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
    f(s.get_or_insert_default())
}

struct Shelf(UnsafeCell<Option<Box<Recorder>>>);
// SAFETY: only the recording thread takes it out (`recorder`), and submissions are recorded one after the other.
unsafe impl Sync for Shelf {}
static RECORDER: Shelf = Shelf(UnsafeCell::new(None));
static ON: AtomicBool = AtomicBool::new(false);
/// The thread that records, as the address of a byte of its own.
static THREAD: AtomicUsize = AtomicUsize::new(0);
/// The frame the game last had to wait for a fence in, + 1; 0 = never.
static WAITED: AtomicU64 = AtomicU64::new(0);
/// The last value given to a cut.
static CUTS: AtomicU64 = AtomicU64::new(0);

fn this_thread() -> usize {
    thread_local!(static ME: u8 = const { 0 });
    ME.with(|me| std::ptr::from_ref(me).addr())
}

/// The recorder, on the recording thread while the switch is on.
fn recorder() -> Option<&'static mut Recorder> {
    if !ON.load(Relaxed) || THREAD.load(Relaxed) != this_thread() {
        return None;
    }
    // SAFETY: this thread records, and no caller keeps the reference beyond its call.
    unsafe { (*RECORDER.0.get()).as_deref_mut() }
}

/// A submission begins on this thread.
pub(crate) fn begin(h: &PnVkbDiagHost, mask: u32) {
    let on = mask & PN_VKB_DIAG_TAIL != 0;
    if !on && !ON.load(Relaxed) {
        return;
    }
    THREAD.store(this_thread(), Relaxed);
    ON.store(on, Relaxed);
    // SAFETY: as `recorder`.
    let shelf = unsafe { &mut *RECORDER.0.get() };
    if on {
        shelf.get_or_insert_default().begin(h);
    } else {
        if let Some(r) = shelf {
            r.clear_of_held(h, 0, u64::MAX);
        }
        *shelf = None;
    }
}

impl Recorder {
    fn begin(&mut self, h: &PnVkbDiagHost) {
        let frame = h.sub_frame();
        self.place = if frame == self.frame {
            (self.place + 1).min(PLACES - 1)
        } else {
            0
        };
        self.frame = frame;
        self.writes.forget(h.done());
        self.steps.clear();
        self.read.clear();
        self.copies.clear();
        self.reports.clear();
        self.watched.clear();
        self.check = h
            .live()
            .is_some_and(|l| l.nvn_tail_release.load(Relaxed) > 1);
        self.op = PN_VKB_OP_PASS;
        self.cut = None;
        self.ending = (0, 0);
        self.unbounded = h.cfg().is_none_or(|c| c.draw.sb_unbounded);
        // SAFETY: plain queries.
        self.anywhere = h.tail_never.map_or(0, |f| unsafe { f() });
        // SAFETY: as above.
        if h.shadow_on.is_some_and(|f| unsafe { f() != 0 }) {
            self.anywhere |= rules::SHADOW;
        }
        if h.live().is_some_and(|l| l.done_last.load(Relaxed)) {
            self.anywhere |= rules::TIMELINE;
        }
    }

    /// What is recorded now cannot be in a tail.
    fn spoil(&mut self, why: u32) {
        self.steps.block();
        if self.ending.0 != self.steps.passes() {
            self.ending = (self.steps.passes(), 0);
        }
        self.ending.1 |= why;
        self.anywhere |= why;
        if let Some(cut) = &mut self.cut {
            cut.why |= why;
        }
    }

    fn live(&self) -> bool {
        self.cut.as_ref().is_some_and(|c| c.why == 0)
    }

    /// Submissions on the queue left it to the CPU to write what is about to be read or written: it has to come first.
    fn clear_of_held(&mut self, h: &PnVkbDiagHost, addr: u64, len: u64) {
        if self.held.is_empty() {
            return;
        }
        let fence = self.held.fence();
        if h.released() < fence {
            if !self.held.overlaps(addr, len) {
                return;
            }
            let start = Instant::now();
            h.tail_wait(fence);
            waited_for(0, start);
            for p in &mut self.plans {
                p.failed(self.frame);
            }
            shared(|s| s.stats.kept[rules::READER.trailing_zeros() as usize] += 1);
        }
        self.held.clear();
    }

    fn write(&mut self, h: &PnVkbDiagHost, addr: u64, len: u64) {
        self.clear_of_held(h, addr, len);
        if self.op != PN_VKB_OP_UPDATE {
            self.writes.add(addr, len);
        }
        if self.op == PN_VKB_OP_CAPTURE {
            self.spoil(rules::CAPTURE);
        } else if self.op != PN_VKB_OP_UPDATE || self.cut.is_some() {
            // in a tail the updates would have been kept: before it they are what the CPU could have stored
            self.spoil(rules::WRITE);
        }
    }

    fn bind(
        &mut self,
        h: &PnVkbDiagHost,
        class: u32,
        addr: u64,
        len: u64,
        align: u64,
    ) -> Option<PnVkbCopy> {
        if class == PN_VKB_READ_UNIFORM
            && align <= ALIGN
            && self.held.overlaps(addr, len)
            && h.released() < self.held.fence()
            && !self.writes.overlap(addr, len, h.done())
        {
            // the replay knows the bytes the CPU will store: a copy with them, instead of a wait
            let copy = h.tail_copy(addr, len, ALIGN);
            if copy.is_some() {
                return copy;
            }
        }
        self.clear_of_held(h, addr, len);
        if class == PN_VKB_READ_STORAGE_RW {
            self.writes.add(addr, len);
            self.spoil(rules::WRITE);
            return None;
        }
        if class == PN_VKB_READ_STORAGE && self.unbounded {
            self.spoil(rules::PAST_END);
            return None;
        }
        let before = self.read.put(addr, len, self.steps.passes());
        self.steps.read(len, before);
        if !self.live() {
            return None;
        }
        let copy = self.copies.get(addr, len);
        if copy.is_some() {
            return copy;
        }
        let made = if self.writes.overlap(addr, len, h.done()) {
            Err(rules::NOT_DONE)
        } else if align > ALIGN {
            Err(rules::NO_COPY)
        } else {
            self.copy(h, class, addr, len)
        };
        match made {
            Ok(span) => Some(span),
            Err(why) => {
                self.spoil(why);
                None
            }
        }
    }

    fn copy(
        &mut self,
        h: &PnVkbDiagHost,
        class: u32,
        addr: u64,
        len: u64,
    ) -> Result<PnVkbCopy, u32> {
        let cut = self.cut.as_mut().ok_or(rules::NO_CUT)?;
        if cut.spent + len > rules::BUDGET_BYTES {
            return Err(rules::BUDGET);
        }
        let span = h.tail_copy(addr, len, ALIGN).ok_or(rules::NO_COPY)?;
        cut.spent += len;
        self.copies.put(addr, len, span);
        if self.check {
            self.watched.push(Watched {
                addr,
                len,
                class,
                pass: self.steps.passes(),
                hash: None,
            });
        }
        Ok(span)
    }

    fn read(&mut self, h: &PnVkbDiagHost, class: u32, addr: u64, len: u64) {
        let why = match class {
            PN_VKB_READ_INDIRECT => rules::INDIRECT,
            PN_VKB_READ_TEXEL | PN_VKB_READ_COPY => rules::IN_PLACE,
            PN_VKB_READ_TEXEL_RW => rules::IN_PLACE | rules::WRITE,
            // the others come through `bind`, or are copies already
            _ => return,
        };
        self.clear_of_held(h, addr, len);
        if why & rules::WRITE != 0 {
            self.writes.add(addr, len);
        }
        self.spoil(why);
    }

    fn op(&mut self, kind: Option<u32>) {
        self.op = kind.unwrap_or(PN_VKB_OP_PASS);
        if kind == Some(PN_VKB_OP_PASS) {
            self.steps.pass();
        }
    }

    fn mark(&mut self, h: &PnVkbDiagHost, barriers: u32) {
        if barriers & (PN_VKB_BARRIER_GMEM | PN_VKB_BARRIER_MESH) != 0 {
            self.clear_of_held(h, 0, u64::MAX);
            self.writes.add_anywhere();
        }
        for (bit, why) in [
            (PN_VKB_BARRIER_GMEM, rules::GLOBAL_MEMORY),
            (PN_VKB_BARRIER_MESH, rules::MESH),
            (PN_VKB_BARRIER_GATE, rules::GATE),
        ] {
            if barriers & bit != 0 {
                self.spoil(why);
            }
        }
    }

    fn effect(&mut self, e: &PnVkbEffect) {
        match e.kind {
            1 => self.spoil(rules::EVENT),
            2 if e.is_timestamp() && e.v != 0 => self.reports.push(e.r#type),
            2 => self.spoil(rules::REPORT),
            5 if e.addr != 0 => self.spoil(rules::REPORT),
            _ => {}
        }
    }

    fn due(&self, waited: u64) -> bool {
        self.cut.is_none()
            && self.anywhere & rules::ANYWHERE == 0
            && self.plans[self.place].due(self.steps.passes(), self.frame, waited)
    }

    fn cut(&mut self, value: u64) {
        self.cut = Some(Cut {
            value,
            reports: self.reports.len(),
            why: 0,
            spent: 0,
        });
    }

    /// The submission gets its fence; `signal` is the value its end signals (0: none), and the fence the game waits for.
    /// Returns what the completion thread has to know of it, and whether to release it.
    fn commit(&mut self, h: &PnVkbDiagHost, s: &mut Shared, c: &Commit) -> (Option<Pending>, bool) {
        self.writes.commit(c.fence);
        let tail = self.steps.tail();
        let plan = &mut self.plans[self.place];
        plan.observe(tail);
        let why = decide(&Recorded {
            cut: self.cut.is_some(),
            own_signal: c.signal != 0 && !c.carried,
            tail: self.cut.as_ref().map_or(0, |c| c.why),
            anywhere: self.anywhere,
            reports_known: s.times[self.place].known(&self.reports),
        });
        s.stats.subs += 1;
        if let Some(cut) = &self.cut {
            s.stats.cut += 1;
            s.stats.copied += cut.spent;
            if why == 0 {
                plan.paid_off();
            } else {
                plan.failed(self.frame);
                count(&mut s.stats.kept, why);
            }
        } else if tail.is_none() {
            count(&mut s.stats.ending, self.ending.1);
        }
        let stores = if why == 0 {
            h.take_updates()
        } else {
            Vec::new()
        };
        s.stats.updates += stores.len() as u64;
        for u in &stores {
            self.held.add(c.signal, u.addr, u.bytes.len() as u64);
        }
        let known = why == 0 || c.signal != 0 && !self.reports.is_empty();
        let pending = known.then(|| Pending {
            fence: c.signal,
            place: self.place,
            reports: self.reports.clone(),
            before_cut: self.cut.as_ref().map_or(0, |c| c.reports),
            release: Release::new(why == 0),
            stores,
            released: None,
            watched: self.watched.clone(),
            guess: Vec::new(),
        });
        (pending, why == 0)
    }
}

fn count(by: &mut [u64; rules::WHY.len()], why: u32) {
    for (i, n) in by.iter_mut().enumerate() {
        *n += u64::from(why >> i & 1);
    }
}

/// The replay waited since `start` for a release (0), or for an end (1).
fn waited_for(what: usize, start: Instant) {
    let ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    shared(|s| {
        let (n, all) = &mut s.stats.waits[what];
        *n += 1;
        *all += ns;
    });
}

/// How a submission is committed.
struct Commit {
    fence: u64,
    signal: u64,
    /// It carries the effects of commits before it that signalled nothing.
    carried: bool,
}

impl PnVkbDiagHost {
    fn released(&self) -> u64 {
        // SAFETY: a plain query.
        self.released.map_or(u64::MAX, |f| unsafe { f() })
    }

    fn tail_wait(&self, fence: u64) {
        if let Some(f) = self.tail_wait {
            // SAFETY: only waits.
            unsafe { f(fence) }
        }
    }

    /// Takes the inline updates out of their queue, in order.
    fn take_updates(&self) -> Vec<Store> {
        // SAFETY: the host returns null or its queue, which only this thread uses.
        let Some(q) = self.updates.and_then(|f| unsafe { f().as_mut() }) else {
            return Vec::new();
        };
        let n = usize::try_from(q.n).unwrap_or(0).min(q.e.len());
        let stores = q.e[..n].iter().filter(|e| e.n != 0 && !e.data.is_null());
        let stores = stores.map(|e| Store {
            addr: e.dst,
            // SAFETY: an entry holds `n` bytes.
            bytes: unsafe { std::slice::from_raw_parts(e.data, e.n as usize) }.to_vec(),
        });
        let stores = stores.collect();
        // SAFETY: as above.
        unsafe { pn_rg_ub_reset(q) };
        stores
    }
}

impl Stats {
    /// Compares the times of guessed reports with the distances the GPU then measured, each from its last report.
    fn compare(&mut self, guess: &[u64], before_last: &[u64]) {
        let last = guess.last().copied().unwrap_or(0);
        let errors = guess
            .iter()
            .zip(before_last)
            .map(|(g, real)| (last - g).abs_diff(*real));
        let room = ERRORS - self.errors.len();
        self.errors.extend(errors.take(room));
    }

    /// What the check found, for the line.
    fn checked(&mut self) -> String {
        if self.ranges == 0 {
            return String::new();
        }
        self.errors.sort_unstable();
        let at = |percent: usize| {
            let last = self.errors.len().saturating_sub(1);
            self.errors
                .get(last * percent / 100)
                .map_or(0.0, |e| *e as f64 / 1e6)
        };
        format!(
            "; checked: {} of {} ranges changed while a tail ran, {} guessed reports were off by {:.2} ms (half of them), {:.2} ms (95 %), {:.2} ms (all)",
            self.changed,
            self.ranges,
            self.errors.len(),
            at(50),
            at(95),
            at(100)
        )
    }

    /// The line about the frames since the last one, up to `frame`.
    fn line(&mut self, frame: u64) -> Option<String> {
        if frame < self.first + EVERY {
            return None;
        }
        let mut s = std::mem::replace(
            self,
            Stats {
                first: frame,
                ..Stats::default()
            },
        );
        if s.first == 0 || s.subs == 0 {
            return None;
        }
        let checked = s.checked();
        let ms = |ns: u64| ns as f64 / 1e6;
        let each = |n: u64, of: u64| if of == 0 { 0.0 } else { n as f64 / of as f64 };
        let reasons = |by: &[u64]| {
            let named = by.iter().zip(rules::WHY).filter(|(n, _)| **n != 0);
            let named: Vec<String> = named.map(|(n, why)| format!("{why} {n}")).collect();
            if named.is_empty() {
                "nothing".to_owned()
            } else {
                named.join(", ")
            }
        };
        Some(format!(
            "tail release up to frame {frame}: of {} submissions {} cut and {} released, {:.2} ms before their end ({:.2} at most); {:.1} KB copied for each cut, {:.1} updates held for each release; the replay waited {} times for a release ({:.2} ms) and {} times for an end ({:.2} ms); cut but not released: {}; no tail because of: {}{checked}",
            s.subs,
            s.cut,
            s.released,
            ms(s.early) / s.released.max(1) as f64,
            ms(s.most),
            each(s.copied, s.cut) / 1024.0,
            each(s.updates, s.released),
            s.waits[0].0,
            ms(s.waits[0].1),
            s.waits[1].0,
            ms(s.waits[1].1),
            reasons(&s.kept),
            reasons(&s.ending),
        ))
    }
}

impl Shared {
    fn take(&mut self, effects: &[PnVkbEffect]) -> Option<Pending> {
        let e = effects.iter().find(|e| e.kind == PN_VKB_EFFECT_TAIL)?;
        let i = self.pending.iter().position(|p| p.fence == e.addr)?;
        Some(self.pending.remove(i))
    }
}

impl PnVkbGuest {
    fn store_all(&self, stores: &mut Vec<Store>) {
        for u in stores.drain(..) {
            // SAFETY: the update was to be copied there by the GPU: placed guest memory.
            unsafe { (self.store)(u.addr, u.bytes.as_ptr().cast(), u.bytes.len()) }
        }
    }
}

/// The bytes of a range as the CPU sees them.
type Hash<'a> = &'a dyn Fn(u64, u64) -> Option<u64>;

fn hash(h: &PnVkbDiagHost, addr: u64, len: u64) -> Option<u64> {
    let mut bytes = vec![0; usize::try_from(len).ok()?];
    h.read_bytes(addr, &mut bytes).then(|| {
        let mut hash = DefaultHasher::new();
        hash.write(&bytes);
        hash.finish()
    })
}

fn timestamps(effects: &[PnVkbEffect]) -> impl Iterator<Item = &PnVkbEffect> {
    let one = |e: &&PnVkbEffect| e.kind == 2 && e.is_timestamp() && e.v != 0;
    effects.iter().filter(one)
}

/// The GPU has reached the cut of the submission with these `effects`: its updates are stored, then its events and its
/// reports, as of `now` ns. False: its fence waits for its end.
fn release(
    s: impl Fn(&mut dyn FnMut(&mut Shared)),
    g: &PnVkbGuest,
    hash: Hash,
    effects: &[PnVkbEffect],
    now: u64,
    tick_ns: f64,
) -> bool {
    let (mut taken, mut times, mut go) = (None, Vec::new(), false);
    // SAFETY: a plain query; the GPU has done the reports before the cut.
    let ticks = |e: &PnVkbEffect| unsafe { (g.ticks)(e.v, e.q0 as u32) };
    s(&mut |s| {
        taken = s.take(effects);
        let Some(p) = &mut taken else {
            return;
        };
        let t = &s.times[p.place];
        // a submission that ended since may have taught other reports
        go = t.known(&p.reports) && p.release.at_cut();
        if go {
            let head: Vec<u64> = timestamps(effects).take(p.before_cut).map(ticks).collect();
            if !p.reports.is_empty() {
                times = t.predict(&head, tick_ns, s.reported, now);
                s.reported = times.last().copied().unwrap_or(s.reported);
            }
            p.released = Some(Instant::now());
            s.stats.released += 1;
        }
    });
    let Some(mut p) = taken else {
        return false;
    };
    if go {
        // not under the lock: a store may have to wait for whoever follows the game's writes
        g.store_all(&mut p.stores);
        for e in effects.iter().filter(|e| e.kind == 1) {
            // SAFETY: an event of the game's.
            unsafe { (g.event)(e) }
        }
        for (e, ns) in timestamps(effects).zip(&times) {
            // SAFETY: a report of the game's.
            unsafe { (g.report)(e.addr, pn_sched_gpu_ticks_from_ns(*ns)) }
        }
        // from here on only the game writes there: later submissions store theirs after this one's end
        for w in &mut p.watched {
            w.hash = hash(w.addr, w.len);
        }
        p.guess = times;
    }
    let mut p = Some(p);
    s(&mut |s| s.pending.extend(p.take()));
    go
}

/// The submission with these `effects` has ended at `now` ns; `ticks` are the times of its reports that have one. What was
/// done at its cut is taken out of the effects, and what was not is done or left in them.
fn end(
    s: impl Fn(&mut dyn FnMut(&mut Shared)),
    g: &PnVkbGuest,
    hash: Hash,
    effects: &mut [PnVkbEffect],
    ticks: &[u64],
    now: u64,
    tick_ns: f64,
) -> Vec<String> {
    let (mut held, mut watched, mut fence) = (Vec::new(), Vec::new(), 0);
    s(&mut |s| {
        let Some(mut p) = s.take(effects) else {
            return;
        };
        if ticks.len() == p.reports.len() && !ticks.is_empty() {
            s.times[p.place].learn(&p.reports, ticks, tick_ns);
        }
        let at_end = p.release.at_end();
        if at_end != AtEnd::Nothing && !p.reports.is_empty() {
            s.reported = s.reported.max(now);
        }
        if at_end == AtEnd::Nothing && !p.watched.is_empty() {
            (fence, watched) = (p.fence, std::mem::take(&mut p.watched));
            if ticks.len() == p.guess.len() {
                s.stats.compare(&p.guess, s.times[p.place].before_last());
            }
        }
        if let Some(at) = p.released {
            let early = u64::try_from(at.elapsed().as_nanos()).unwrap_or(u64::MAX);
            s.stats.early += early;
            s.stats.most = s.stats.most.max(early);
        }
        if at_end == AtEnd::HeldAndEffects {
            held = std::mem::take(&mut p.stores);
        }
        for e in effects.iter_mut() {
            if e.kind == PN_VKB_EFFECT_TAIL || at_end == AtEnd::Nothing && matches!(e.kind, 1 | 2) {
                e.kind = PN_VKB_EFFECT_DONE;
            }
        }
    });
    g.store_all(&mut held);
    let changed: Vec<&Watched> = watched
        .iter()
        .filter(|w| hash(w.addr, w.len) != w.hash)
        .collect();
    if !watched.is_empty() {
        s(&mut |s| {
            s.stats.ranges += watched.len() as u64;
            s.stats.changed += changed.len() as u64;
        });
    }
    let line = |w: &&Watched| {
        format!(
            "tail release: {} bytes at {:#x} ({}), read by pass {} of submission {fence}, changed while its tail ran: only the copy kept the picture",
            w.len, w.addr, CLASSES[w.class as usize], w.pass
        )
    };
    changed.iter().map(line).collect()
}

/// The GPU will read guest memory in place, other than through [`pn_vkb_tail_bind`].
pub(crate) fn read(class: u32, addr: u64, len: u64) {
    if let (Some(r), Some(h)) = (recorder(), crate::diag::host()) {
        r.read(h, class, addr, len);
    }
}

/// The GPU will write guest memory.
pub(crate) fn write(addr: u64, len: u64) {
    if let (Some(r), Some(h)) = (recorder(), crate::diag::host()) {
        r.write(h, addr, len);
    }
}

/// An operation begins (`PN_VKB_OP_*`), or with None a record of a command list.
pub(crate) fn op(kind: Option<u32>) {
    if let Some(r) = recorder() {
        r.op(kind);
    }
}

pub(crate) fn mark(barriers: u32) {
    if let (Some(r), Some(h)) = (recorder(), crate::diag::host()) {
        r.mark(h, barriers);
    }
}

/// The CPU will do `e` once the GPU is far enough.
pub(crate) fn effect(e: &PnVkbEffect) {
    if let Some(r) = recorder() {
        r.effect(e);
    }
}

/// A thread of the game had to wait for a fence in `frame`.
pub(crate) fn waited(frame: u64) {
    WAITED.store(frame + 1, Relaxed);
}

/// Whether the switch is on.
pub(crate) fn on() -> bool {
    ON.load(Relaxed)
}

/// A vertex stream at `addr` that a draw reads where `span` is, or the copy to bind instead.
pub(crate) fn stream(addr: u64, span: PnVkbSpan) -> PnVkbSpan {
    let (Some(r), Some(h)) = (recorder(), crate::diag::host()) else {
        return span;
    };
    match r.bind(h, PN_VKB_READ_VERTEX, addr, span.size, 4) {
        Some(copy) => PnVkbSpan {
            buf: copy.buffer as *mut c_void,
            at: copy.offset,
            size: span.size,
        },
        None => span,
    }
}

/// Before a draw that may begin a pass: whether the frame's tail begins with it, by the frames before.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tail_due() -> bool {
    recorder().is_some_and(|r| r.due(WAITED.load(Relaxed)))
}

/// All that was recorded so far goes to the queue as a part of its own. Returns the value that part signals on the
/// timeline of the cuts, never 0. What is recorded from here on is the tail.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tail_cut() -> u64 {
    let value = CUTS.fetch_add(1, Relaxed) + 1;
    if let Some(r) = recorder() {
        r.cut(value);
    }
    value
}

/// Whether what is recorded is a tail that may still be released: then inline updates stay in their queue.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tail_live() -> bool {
    recorder().is_some_and(|r| r.live())
}

/// Whether the inline updates of a live tail stay in their queue past a pass that ends for `why` (`PN_RG_END_*`): a draw
/// tests them against what it binds, a clear and a barrier read nothing, and at the end [`pn_vkb_tail_commit`] decides.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tail_keeps_updates(why: u32) -> bool {
    matches!(
        why & PN_RG_END_CAUSE_MASK,
        PN_RG_END_TARGETS
            | PN_RG_END_AREA
            | PN_RG_END_COLOR_STORE
            | PN_RG_END_DEPTH
            | PN_RG_END_BAR_HAZARD
            | PN_RG_END_BARRIER
            | PN_RG_END_CLEAR
            | PN_RG_END_SUBMISSION
    )
}

/// A binding of `len` bytes of guest memory (`PN_VKB_READ_*`), aligned to `align`: true = bind `out`, a copy, instead.
///
/// # Safety
///
/// `out` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tail_bind(
    class: u32,
    addr: u64,
    len: u64,
    align: u64,
    out: *mut PnVkbCopy,
) -> bool {
    let (Some(r), Some(h)) = (recorder(), crate::diag::host()) else {
        return false;
    };
    let span = r.bind(h, class, addr, len, align);
    if let Some(span) = span {
        // SAFETY: as documented.
        unsafe { *out = span };
    }
    span.is_some()
}

/// The submission is recorded and gets its `fence`; `signal` is the timeline value its end signals, 0 = none. `carried`: its
/// effects hold those of earlier commits.
///
/// Returns whether an effect [`PN_VKB_EFFECT_TAIL`] with `signal` has to go with it. In `cut`: the value on the cuts'
/// timeline at which to call [`pn_vkb_tail_release`], 0 = its fence waits for its end; then the inline updates are still in
/// their queue, and the GPU has to copy them.
///
/// # Safety
///
/// `cut` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tail_commit(
    fence: u64,
    signal: u64,
    carried: bool,
    cut: *mut u64,
) -> bool {
    // SAFETY: as documented.
    unsafe { *cut = 0 };
    let (Some(r), Some(h)) = (recorder(), crate::diag::host()) else {
        return false;
    };
    let c = Commit {
        fence,
        signal,
        carried,
    };
    let (known, line) = shared(|s| {
        let (pending, go) = r.commit(h, s, &c);
        if go && let Some(at) = &r.cut {
            // SAFETY: as documented.
            unsafe { *cut = at.value };
        }
        let known = pending.is_some();
        s.pending.extend(pending);
        let waits = WAITED.load(Relaxed) != 0;
        (known, s.stats.line(r.frame).filter(|_| waits))
    });
    if let Some(line) = line {
        crate::diag::log(line);
    }
    known
}

/// The GPU has reached the cut of the submission with these effects. True: the CPU's part of it is done, its reports hold
/// times as of `now` ns, and the game may go on. Reports are measured in ticks of `tick_ns`.
///
/// # Safety
///
/// `effects` holds `count` of them, and `guest` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tail_release(
    effects: *const PnVkbEffect,
    count: usize,
    guest: *const PnVkbGuest,
    now: u64,
    tick_ns: f64,
) -> bool {
    if effects.is_null() {
        return false;
    }
    // SAFETY: as documented.
    let (effects, guest) = unsafe { (std::slice::from_raw_parts(effects, count), guest.as_ref()) };
    let Some(g) = guest else {
        return false;
    };
    catch_unwind(AssertUnwindSafe(|| {
        let hash = |addr, len| hash(crate::diag::host()?, addr, len);
        release(|f| shared(f), g, &hash, effects, now, tick_ns)
    }))
    .unwrap_or(false)
}

/// The submission with these effects has ended at `now` ns, and they are about to run. `ticks` holds the times of its
/// reports that have one. What was done at the cut becomes [`PN_VKB_EFFECT_DONE`].
///
/// # Safety
///
/// `effects` holds `count` of them, `ticks` as many as `known`, and `guest` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tail_end(
    effects: *mut PnVkbEffect,
    count: usize,
    guest: *const PnVkbGuest,
    ticks: *const u64,
    known: usize,
    now: u64,
    tick_ns: f64,
) {
    if effects.is_null() || ticks.is_null() {
        return;
    }
    // SAFETY: as documented.
    let (effects, ticks, guest) = unsafe {
        (
            std::slice::from_raw_parts_mut(effects, count),
            std::slice::from_raw_parts(ticks, known),
            guest.as_ref(),
        )
    };
    if let Some(g) = guest
        && effects.iter().any(|e| e.kind == PN_VKB_EFFECT_TAIL)
    {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let hash = |addr, len| hash(crate::diag::host()?, addr, len);
            for line in end(|f| shared(f), g, &hash, effects, ticks, now, tick_ns) {
                crate::diag::red(&CHANGED, 64, || line);
            }
        }));
    }
}

/// The replay waited `ns` for the end of a released submission, whose tail still used what it had to change.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tail_settled(ns: u64) {
    shared(|s| {
        let (n, all) = &mut s.stats.waits[1];
        *n += 1;
        *all += ns;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diag::testhost::World;
    use crate::diag::{
        PN_VKB_OP_WRITEBACK, PN_VKB_READ_INDEX, PN_VKB_READ_UNIFORM_COPY, PN_VKB_READ_VERTEX,
        PN_VKB_TIMESTAMP,
    };
    use std::cell::RefCell;

    /// A replay whose storage buffers are bound with the size the game gave.
    fn world() -> (World, PnVkbDiagHost, Recorder) {
        let w = World::new();
        w.cfg(|c| c.draw.sb_unbounded = false);
        let h = w.host();
        (w, h, Recorder::default())
    }

    /// Commits as a submission of its own that signals its fence. Returns whether it may be released.
    fn commit(r: &mut Recorder, h: &PnVkbDiagHost, fence: u64) -> bool {
        r.commit(h, &mut Shared::default(), &own(fence)).1
    }

    fn own(fence: u64) -> Commit {
        Commit {
            fence,
            signal: fence,
            carried: false,
        }
    }

    fn uniform(r: &mut Recorder, h: &PnVkbDiagHost, addr: u64, len: u64) -> Option<PnVkbCopy> {
        r.bind(h, PN_VKB_READ_UNIFORM, addr, len, 64)
    }

    /// A frame of four passes: the second reads more than is ever copied, the last two a little.
    fn frame(w: &World, r: &mut Recorder, h: &PnVkbDiagHost, n: u64) {
        w.frame(n);
        r.begin(h);
        for pass in 0..4 {
            if r.due(n) {
                r.cut(n);
            }
            r.op(Some(PN_VKB_OP_PASS));
            let len = if pass == 1 { 1 << 20 } else { 256 };
            uniform(r, h, 0x1000 * pass, len);
            if pass == 2 {
                r.op(Some(PN_VKB_OP_UPDATE));
                if !r.live() {
                    r.write(h, 0x8000, 64);
                }
                r.op(None);
            }
        }
    }

    /// The same frame until it is cut, and what the cut's tail is in the end.
    fn cut_frame() -> (World, PnVkbDiagHost, Recorder) {
        let (w, h, mut r) = world();
        for n in 1..4 {
            frame(&w, &mut r, &h, n);
            assert!(r.cut.is_none(), "not seen often enough in frame {n}");
            commit(&mut r, &h, n);
        }
        frame(&w, &mut r, &h, 4);
        assert!(r.live());
        assert_eq!(r.steps.passes(), 4);
        (w, h, r)
    }

    fn why(r: &Recorder) -> u32 {
        r.cut.as_ref().unwrap().why
    }

    #[test]
    fn the_third_frame_alike_teaches_where_to_cut() {
        let (w, h, mut r) = cut_frame();
        assert_eq!(w.copies(), [(0x2000, 256), (0x3000, 256)]);
        commit(&mut r, &h, 4);
        // the tail was recorded otherwise than before, and begins where it did
        frame(&w, &mut r, &h, 5);
        assert!(r.live());
        // another submission of the same frame has a plan of its own
        r.begin(&h);
        assert_eq!((r.place, r.due(5)), (1, false));
        w.frame(6);
        r.begin(&h);
        assert_eq!(r.place, 0);
    }

    #[test]
    fn a_game_that_never_waits_is_never_cut() {
        let (w, h, mut r) = world();
        for n in 1..20 {
            w.frame(n);
            r.begin(&h);
            r.op(Some(PN_VKB_OP_PASS));
            assert!(!r.due(0));
            commit(&mut r, &h, n);
        }
        r.begin(&h);
        assert!(r.steps.tail().is_none());
    }

    #[test]
    fn a_range_is_copied_once_and_the_budget_counts_it_once() {
        let (w, h, mut r) = cut_frame();
        w.copies();
        let a = uniform(&mut r, &h, 0x9000, 512);
        assert!(a.is_some());
        assert_eq!(uniform(&mut r, &h, 0x9000, 512), a);
        let other = r.bind(&h, PN_VKB_READ_VERTEX, 0x9000, 256, 4);
        assert!(other.is_some() && other != a, "another range");
        assert!(r.bind(&h, PN_VKB_READ_INDEX, 0xA000, 64, 2).is_some());
        assert!(
            r.bind(&h, PN_VKB_READ_STORAGE, 0xB000, 64, 256).is_some(),
            "bound with its declared size, so it reads no more"
        );
        assert_eq!(w.copies().len(), 4);
        let spent = r.cut.as_ref().unwrap().spent;
        assert_eq!(spent, 2 * 256 + 512 + 256 + 64 + 64);
        assert!(uniform(&mut r, &h, 0x10_0000, rules::BUDGET_BYTES - spent).is_some());
        assert_eq!(uniform(&mut r, &h, 0xC000, 1), None);
        assert_eq!((why(&r), r.live()), (rules::BUDGET, false));
        assert_eq!(uniform(&mut r, &h, 0x9000, 512), None, "no copies any more");
    }

    #[test]
    fn each_access_that_cannot_be_taken_over_spoils_the_tail() {
        let effect = |kind, r#type, v, addr| PnVkbEffect {
            kind,
            r#type,
            v,
            addr,
            ..PnVkbEffect::default()
        };
        type Case = (u32, fn(&World, &PnVkbDiagHost, &mut Recorder));
        let cases: [Case; 12] = [
            (rules::WRITE, |_, h, r| {
                r.bind(h, PN_VKB_READ_STORAGE_RW, 0, 4, 4);
            }),
            (rules::WRITE, |_, h, r| {
                r.op(Some(PN_VKB_OP_WRITEBACK));
                r.write(h, 0x8000, 64);
            }),
            (rules::WRITE, |_, h, r| {
                r.op(Some(PN_VKB_OP_UPDATE));
                r.write(h, 0x8000, 64);
            }),
            (rules::CAPTURE, |_, h, r| {
                r.op(Some(PN_VKB_OP_CAPTURE));
                r.write(h, 0x8000, 64);
            }),
            (rules::PAST_END, |_, h, r| {
                r.unbounded = true;
                r.bind(h, PN_VKB_READ_STORAGE, 0, 4, 4);
            }),
            (rules::INDIRECT, |_, h, r| {
                r.read(h, PN_VKB_READ_INDIRECT, 0, 16)
            }),
            (rules::IN_PLACE, |_, h, r| {
                r.read(h, PN_VKB_READ_TEXEL, 0, 16)
            }),
            (rules::IN_PLACE, |_, h, r| {
                r.read(h, PN_VKB_READ_COPY, 0, 16)
            }),
            (rules::GLOBAL_MEMORY, |_, h, r| {
                r.mark(h, PN_VKB_BARRIER_GMEM)
            }),
            (rules::MESH, |_, h, r| r.mark(h, PN_VKB_BARRIER_MESH)),
            (rules::GATE, |_, h, r| r.mark(h, PN_VKB_BARRIER_GATE)),
            (rules::NO_COPY, |w, h, r| {
                w.no_copies();
                uniform(r, h, 0xD000, 16);
            }),
        ];
        for (expected, f) in cases {
            let (w, h, mut r) = cut_frame();
            f(&w, &h, &mut r);
            assert_eq!(why(&r), expected);
            assert!(!r.live() && r.steps.tail().is_none());
        }
        let effects = [
            (rules::EVENT, effect(1, 0, 1, 64)),
            (rules::REPORT, effect(2, 1, 0, 64)),
            (rules::REPORT, effect(2, PN_VKB_TIMESTAMP, 0, 64)),
            (rules::REPORT, effect(5, 1, 0, 64)),
            (0, effect(5, 1, 0, 0)),
            (0, effect(3, 0, 1, 7)),
            (0, effect(2, PN_VKB_TIMESTAMP, 9, 64)),
        ];
        for (expected, e) in effects {
            let (_w, _h, mut r) = cut_frame();
            r.effect(&e);
            assert_eq!(why(&r), expected, "{e:?}");
            assert_eq!(r.reports.len(), usize::from(e.v == 9));
        }
        let (_w, h, mut r) = cut_frame();
        r.read(&h, PN_VKB_READ_UNIFORM_COPY, 0, 16);
        assert!(r.live(), "the CPU has read it already");
    }

    #[test]
    fn a_copy_never_reads_what_the_gpu_has_yet_to_write() {
        type Case = (u64, fn(&PnVkbDiagHost, &mut Recorder));
        // where each is in the way: the writes, and 0x100 for those that may go anywhere
        let cases: [Case; 6] = [
            (0x100, |h, r| r.mark(h, PN_VKB_BARRIER_GMEM)),
            (0x100, |h, r| r.mark(h, PN_VKB_BARRIER_MESH)),
            (0x6010, |h, r| {
                r.op(Some(PN_VKB_OP_WRITEBACK));
                r.write(h, 0x6000, 64);
            }),
            (0x6010, |h, r| {
                r.op(Some(PN_VKB_OP_CAPTURE));
                r.write(h, 0x6000, 64);
            }),
            (0x6010, |h, r| r.read(h, PN_VKB_READ_TEXEL_RW, 0x6000, 64)),
            (0x6010, |h, r| {
                r.bind(h, PN_VKB_READ_STORAGE_RW, 0x6000, 64, 4);
            }),
        ];
        for (at, write) in cases {
            let (w, h, mut r) = cut_frame();
            commit(&mut r, &h, 4);
            w.done(4);
            // before the cut of the same submission
            r.begin(&h);
            write(&h, &mut r);
            r.cut(1);
            assert_eq!(uniform(&mut r, &h, at, 16), None);
            assert_eq!(why(&r), rules::NOT_DONE);
            commit(&mut r, &h, 5);
            // and in the next one until it is done
            r.begin(&h);
            r.cut(2);
            assert_eq!(uniform(&mut r, &h, at, 16), None);
            commit(&mut r, &h, 6);
            w.done(5);
            r.begin(&h);
            r.cut(3);
            assert!(uniform(&mut r, &h, at, 16).is_some());
        }
        let (_w, h, mut r) = cut_frame();
        assert!(
            uniform(&mut r, &h, 0x8000, 64).is_some(),
            "an inline update's bytes are known"
        );
    }

    #[test]
    fn some_submissions_are_never_cut() {
        for never in [
            PN_VKB_TAIL_TIMELINE,
            PN_VKB_TAIL_VIRTUAL,
            PN_VKB_TAIL_HOOK,
            rules::SHADOW,
        ] {
            let (w, h, mut r) = cut_frame();
            commit(&mut r, &h, 4);
            if never == rules::SHADOW {
                w.shadow(true);
            } else {
                w.never(never);
            }
            frame(&w, &mut r, &h, 5);
            assert!(r.cut.is_none() && r.anywhere & never != 0);
        }
        let (w, h, mut r) = cut_frame();
        commit(&mut r, &h, 4);
        w.live().done_last.store(true, Relaxed);
        frame(&w, &mut r, &h, 5);
        assert!(r.cut.is_none());
    }

    #[test]
    fn the_whole_submission_is_waited_for_in_doubt() {
        let try_with = |f: fn(&mut Recorder, &mut Commit)| {
            let (w, h, mut r) = cut_frame();
            w.updates(&[(0x8000, &[1; 64])]);
            let mut c = own(4);
            f(&mut r, &mut c);
            let mut s = Shared::default();
            let (pending, go) = r.commit(&h, &mut s, &c);
            assert_eq!(w.waiting_updates(), usize::from(!go), "the GPU's to copy");
            assert_eq!(r.held.is_empty(), !go);
            let reasons = s.stats.kept;
            (pending, go, reasons)
        };
        let (pending, go, reasons) = try_with(|_, _| {});
        assert!(go && reasons.iter().all(|n| *n == 0));
        assert_eq!(pending.unwrap().stores[0].bytes, [1; 64]);
        type Case = (u32, fn(&mut Recorder, &mut Commit));
        let cases: [Case; 6] = [
            (rules::CARRIED, |_, c| c.carried = true),
            (rules::CARRIED, |_, c| c.signal = 0),
            (rules::WRITE, |r, _| r.spoil(rules::WRITE)),
            (rules::ORDER, |r, _| r.reports.push(0)),
            (rules::GATE, |r, _| r.anywhere |= rules::GATE),
            (rules::EVENT, |r, _| r.spoil(rules::EVENT)),
        ];
        for (why, f) in cases {
            let (_, go, reasons) = try_with(f);
            assert!(!go);
            for (i, n) in reasons.iter().enumerate() {
                assert_eq!(*n, u64::from(why >> i & 1), "{}", rules::WHY[i]);
            }
        }
    }

    #[test]
    fn a_failed_cut_pauses() {
        let (w, h, mut r) = cut_frame();
        r.spoil(rules::EVENT);
        assert!(!commit(&mut r, &h, 4));
        for n in 5..12 {
            frame(&w, &mut r, &h, n);
            assert!(r.cut.is_none());
            commit(&mut r, &h, n);
        }
        frame(&w, &mut r, &h, 12);
        assert!(r.live());
    }

    #[test]
    fn what_the_cpu_has_yet_to_store_comes_first() {
        type Case = (bool, fn(&PnVkbDiagHost, &mut Recorder));
        let cases: [Case; 9] = [
            (false, |h, r| r.write(h, 0x7000, 64)),
            (true, |h, r| r.write(h, 0x803F, 64)),
            (false, |h, r| r.read(h, PN_VKB_READ_COPY, 0x8040, 64)),
            (true, |h, r| r.read(h, PN_VKB_READ_COPY, 0x8000, 64)),
            (true, |h, r| r.mark(h, PN_VKB_BARRIER_GMEM)),
            (true, |h, r| r.mark(h, PN_VKB_BARRIER_MESH)),
            (true, |h, r| {
                r.bind(h, PN_VKB_READ_VERTEX, 0x8000, 64, 4);
            }),
            (true, |h, r| {
                r.bind(h, PN_VKB_READ_STORAGE_RW, 0x8000, 64, 4);
            }),
            (false, |h, r| {
                let copy = r.bind(h, PN_VKB_READ_UNIFORM, 0x8000, 64, 4);
                assert_eq!(copy.is_some(), h.released() < 4, "with the CPU's bytes");
            }),
        ];
        for (waits, f) in cases {
            let (w, h, mut r) = cut_frame();
            w.updates(&[(0x8000, &[1; 64])]);
            assert!(commit(&mut r, &h, 4));
            w.frame(5);
            r.begin(&h);
            f(&h, &mut r);
            assert_eq!(w.waits(), if waits { vec![4] } else { Vec::new() });
            // and never once it is released
            let (w, h, mut r) = cut_frame();
            w.updates(&[(0x8000, &[1; 64])]);
            commit(&mut r, &h, 4);
            w.released(4);
            r.begin(&h);
            f(&h, &mut r);
            assert!(w.waits().is_empty());
        }
    }

    thread_local! {
        /// What the game's memory was written with, in order.
        static WRITTEN: RefCell<Vec<(u64, Vec<u64>)>> = RefCell::default();
    }

    unsafe extern "C" fn store(addr: u64, bytes: *const c_void, len: usize) {
        // SAFETY: the bytes given.
        let bytes = unsafe { std::slice::from_raw_parts(bytes.cast::<u8>(), len) };
        let sum = bytes.iter().map(|b| u64::from(*b)).sum();
        WRITTEN.with(|w| w.borrow_mut().push((addr, vec![sum])));
    }

    unsafe extern "C" fn event(e: *const PnVkbEffect) {
        // SAFETY: the effect given.
        let e = unsafe { &*e };
        WRITTEN.with(|w| w.borrow_mut().push((e.addr, vec![u64::from(e.v)])));
    }

    unsafe extern "C" fn report(addr: u64, ticks: u64) {
        WRITTEN.with(|w| w.borrow_mut().push((addr, vec![ticks])));
    }

    /// The reports' queries count up from 1, 1000 ticks apart.
    unsafe extern "C" fn ticks(query: u32, _usage: u32) -> u64 {
        u64::from(query) * 1000
    }

    const GUEST: PnVkbGuest = PnVkbGuest {
        store,
        event,
        report,
        ticks,
    };

    fn no_hash(_: u64, _: u64) -> Option<u64> {
        None
    }

    fn written() -> Vec<(u64, Vec<u64>)> {
        WRITTEN.with(|w| w.take())
    }

    /// A submission with an event and a report before the cut, an update and two reports after it.
    fn submission(fence: u64, held: bool) -> (Pending, Vec<PnVkbEffect>) {
        let pending = Pending {
            fence,
            place: 0,
            reports: vec![PN_VKB_TIMESTAMP; 3],
            before_cut: 1,
            release: Release::new(held),
            stores: if held {
                vec![Store {
                    addr: 0x8000,
                    bytes: vec![1; 4],
                }]
            } else {
                Vec::new()
            },
            released: None,
            watched: Vec::new(),
            guess: Vec::new(),
        };
        let effect = |kind, v, addr| PnVkbEffect {
            kind,
            v,
            addr,
            ..PnVkbEffect::default()
        };
        let effects = vec![
            effect(1, 7, 0x100),
            effect(2, 1, 0x200),
            effect(2, 3, 0x210),
            effect(2, 5, 0x220),
            effect(3, 1, 9),
            effect(PN_VKB_EFFECT_TAIL, 0, fence),
        ];
        (pending, effects)
    }

    fn kinds(effects: &[PnVkbEffect]) -> Vec<i32> {
        effects.iter().map(|e| e.kind).collect()
    }

    const DONE: i32 = PN_VKB_EFFECT_DONE;

    #[test]
    fn a_release_stores_updates_events_and_guessed_reports_once() {
        let shared = RefCell::new(Shared::default());
        let with = |f: &mut dyn FnMut(&mut Shared)| f(&mut shared.borrow_mut());
        shared.borrow_mut().times[0].learn(&[PN_VKB_TIMESTAMP; 3], &[0, 2000, 5000], 1.0);
        let (pending, mut effects) = submission(8, true);
        shared.borrow_mut().pending.push(pending);
        // 625 ns are 384 of the game's ticks
        let now = 625_000;
        assert!(release(with, &GUEST, &no_hash, &effects, now, 1.0));
        let at = |ns: u64| vec![pn_sched_gpu_ticks_from_ns(ns)];
        assert_eq!(
            written(),
            [
                (0x8000, vec![4]),
                (0x100, vec![7]),
                (0x200, at(now - 5000)),
                (0x210, at(now - 3000)),
                (0x220, at(now)),
            ]
        );
        assert!(!release(with, &GUEST, &no_hash, &effects, now, 1.0), "once");
        end(
            with,
            &GUEST,
            &no_hash,
            &mut effects,
            &[1000, 3000, 5000],
            700_000,
            1.0,
        );
        assert_eq!(kinds(&effects), [DONE, DONE, DONE, DONE, 3, DONE]);
        assert!(written().is_empty(), "the memory is the game's again");
        let s = shared.borrow();
        assert!(s.pending.is_empty());
        assert_eq!(s.times[0].before_last(), [4000, 2000, 0], "for the next");
        assert_eq!(s.reported, now);
    }

    #[test]
    fn an_end_without_a_release_stores_what_was_held() {
        let shared = RefCell::new(Shared::default());
        let with = |f: &mut dyn FnMut(&mut Shared)| f(&mut shared.borrow_mut());
        let (held, mut effects) = submission(8, true);
        shared.borrow_mut().pending.push(held);
        // its reports are not known (another submission taught others): not released
        assert!(!release(with, &GUEST, &no_hash, &effects, 10, 1.0));
        end(
            with,
            &GUEST,
            &no_hash,
            &mut effects,
            &[1000, 3000, 5000],
            20,
            1.0,
        );
        assert_eq!(written(), [(0x8000, vec![4])]);
        assert_eq!(kinds(&effects), [1, 2, 2, 2, 3, DONE], "left to run");
        assert_eq!(shared.borrow().reported, 20);

        let (whole, mut effects) = submission(9, false);
        shared.borrow_mut().pending.push(whole);
        assert!(!release(with, &GUEST, &no_hash, &effects, 30, 1.0));
        end(with, &GUEST, &no_hash, &mut effects, &[1000, 3000], 40, 1.0);
        assert!(written().is_empty());
        assert_eq!(kinds(&effects), [1, 2, 2, 2, 3, DONE]);
        assert_eq!(
            shared.borrow().times[0].before_last(),
            [4000, 2000, 0],
            "one of the times was missing: nothing learned"
        );
        // effects of a submission nobody knows here
        end(with, &GUEST, &no_hash, &mut effects, &[], 50, 1.0);
        assert_eq!(kinds(&effects), [1, 2, 2, 2, 3, DONE]);
    }

    #[test]
    fn the_line_says_what_was_released_and_why_not() {
        let mut s = Stats::default();
        assert_eq!(s.line(EVERY - 1), None);
        assert_eq!(s.line(EVERY), None, "the first frames");
        (s.subs, s.cut, s.released) = (600, 300, 200);
        (s.early, s.most, s.copied, s.updates) = (1_000_000_000, 6_000_000, 300 << 10, 800);
        s.waits[1] = (2, 3_000_000);
        count(&mut s.kept, rules::EVENT | rules::WRITE);
        count(&mut s.ending, rules::PAST_END);
        assert_eq!(
            s.line(2 * EVERY).unwrap(),
            "tail release up to frame 1200: of 600 submissions 300 cut and 200 released, 5.00 ms before their end (6.00 at most); 1.0 KB copied for each cut, 4.0 updates held for each release; the replay waited 0 times for a release (0.00 ms) and 2 times for an end (3.00 ms); cut but not released: event 1, write to guest memory 1; no tail because of: storage read past its declared size 1"
        );
        assert_eq!((s.first, s.subs), (2 * EVERY, 0));
    }

    #[test]
    fn the_check_names_what_the_game_wrote_over() {
        let shared = RefCell::new(Shared::default());
        let with = |f: &mut dyn FnMut(&mut Shared)| f(&mut shared.borrow_mut());
        shared.borrow_mut().times[0].learn(&[PN_VKB_TIMESTAMP; 3], &[0, 2_000_000, 5_000_000], 1.0);
        let (mut pending, mut effects) = submission(8, true);
        let range = |addr, class, pass| Watched {
            addr,
            len: 64,
            class,
            pass,
            hash: None,
        };
        pending.watched = vec![
            range(0x1000, PN_VKB_READ_UNIFORM, 5),
            range(0x2000, PN_VKB_READ_VERTEX, 6),
            range(0x3000, PN_VKB_READ_STORAGE, 7),
        ];
        shared.borrow_mut().pending.push(pending);
        let w = World::new();
        let h = w.host();
        w.write_bytes(0x1000, vec![1; 64]);
        w.write_bytes(0x2000, vec![2; 64]);
        let look = |addr, len| hash(&h, addr, len);
        assert!(release(with, &GUEST, &look, &effects, 1 << 30, 1.0));
        w.write_bytes(0x2000, vec![3; 64]);
        let real = [0, 2_500_000, 5_000_000];
        let lines = end(with, &GUEST, &look, &mut effects, &real, 1 << 31, 1.0);
        assert_eq!(
            lines,
            [
                "tail release: 64 bytes at 0x2000 (vertex), read by pass 6 of submission 8, changed while its tail ran: only the copy kept the picture"
            ],
            "and not the one that cannot be read"
        );
        assert_eq!(
            shared.borrow_mut().stats.checked(),
            "; checked: 1 of 3 ranges changed while a tail ran, 3 guessed reports were off by 0.00 ms (half of them), 0.00 ms (95 %), 0.50 ms (all)"
        );
        assert_eq!(Stats::default().checked(), "");
        written();
    }

    #[test]
    fn only_the_check_notes_the_ranges() {
        let (_w, _h, r) = cut_frame();
        assert!(r.watched.is_empty());
        let (w, h, mut r) = cut_frame();
        commit(&mut r, &h, 4);
        w.live().nvn_tail_release.store(2, Relaxed);
        frame(&w, &mut r, &h, 5);
        let noted: Vec<_> = r.watched.iter().map(|w| (w.addr, w.len, w.pass)).collect();
        assert_eq!(noted, [(0x2000, 256, 3), (0x3000, 256, 4)]);
    }
}
