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
    PN_VKB_READ_UNIFORM, PN_VKB_READ_UNIFORM_COPY, PN_VKB_READ_VERTEX, PnVkbDiagHost, PnVkbEffect,
};
use crate::vertex::PnVkbSpan;
use rt_memory::tail::{Held, RangeMap, Writes};
use rt_rendergraph::{
    PN_RG_END_AREA, PN_RG_END_BAR_HAZARD, PN_RG_END_BARRIER, PN_RG_END_CAUSE_MASK, PN_RG_END_CLEAR,
    PN_RG_END_COLOR_STORE, PN_RG_END_DEPTH, PN_RG_END_SPLIT_BETWEEN, PN_RG_END_SPLIT_IN_PASS,
    PN_RG_END_SUBMISSION, PN_RG_END_TARGETS, pn_rg_ub_reset,
};
use rt_scheduler::pn_sched_gpu_ticks_from_ns;
use rt_scheduler::tail as rules;
use rt_scheduler::tail::{AtEnd, Plan, Recorded, Release, Steps, Times, Uncut, Worth, decide};
use std::cell::UnsafeCell;
use std::collections::{HashSet, VecDeque};
use std::ffi::c_void;
use std::hash::{DefaultHasher, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicU64, AtomicUsize,
    Ordering::{self, Relaxed},
};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

/// [`PnVkbDiagHost::tail_never`]: the host signals the timelines, so a cut in a submission cannot be seen.
pub const PN_VKB_TAIL_TIMELINE: u32 = 1 << 18;
/// A virtual pool exists.
pub const PN_VKB_TAIL_VIRTUAL: u32 = 1 << 11;
/// A mod may write the vertices after they are bound.
pub const PN_VKB_TAIL_HOOK: u32 = 1 << 19;
/// The game has mesh draws: the look-ahead for them reads guest memory before the updates that wait are there.
pub const PN_VKB_TAIL_MESH: u32 = 1 << 9;
/// An image was shared with OpenGL, which may write it once the game goes on.
pub const PN_VKB_TAIL_GL: u32 = 1 << 21;
const _: () = assert!(
    PN_VKB_TAIL_TIMELINE == rules::TIMELINE
        && PN_VKB_TAIL_VIRTUAL == rules::VIRTUAL
        && PN_VKB_TAIL_HOOK == rules::HOOK
        && PN_VKB_TAIL_MESH == rules::MESH
        && PN_VKB_TAIL_GL == rules::GL
);

/// [`PnVkbEffect::kind`]: a submission whose tail is known here, by the fence in `addr`.
pub const PN_VKB_EFFECT_TAIL: i32 = 9;
/// [`PnVkbEffect::kind`]: nothing is left to do.
pub const PN_VKB_EFFECT_DONE: i32 = 10;

/// Copies are aligned for every use: no device asks for more for a uniform or storage buffer.
const ALIGN: u64 = 256;
/// What a game whose declared sizes are trusted may still read past them.
const SLACK: u64 = 4096;
/// Submissions of a frame that are told apart by their place in it.
const PLACES: usize = 8;

/// A piece of the replay's scratch memory: the `VkBuffer` and where in it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbCopy {
    pub buffer: u64,
    pub offset: u64,
    pub size: u64,
    /// Where the CPU sees it.
    pub bytes: u64,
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
    /// The first pass after it.
    first: usize,
    /// What spoiled the tail since, and the first pass that did.
    why: u32,
    at: usize,
    /// Bytes copied since, and the time that took in ns.
    spent: u64,
    copying: u64,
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
    /// The draw at hand begins the tail: the part before it is about to end.
    cutting: bool,
    /// The part could not be ended there: no cut in this submission.
    missed: bool,
    /// The replay copies inline updates into place that a tail would hold ([`Recorder::holds`]), and which it did copy: start,
    /// end, and the last pass before. The latest [`UPDATED`], as many as the queue holds.
    could_hold: bool,
    updated: VecDeque<(u64, u64, usize)>,
    /// What the GPU has yet to write that a copy could not hold ([`PnVkbDiagHost::tail_copy`] knows the inline updates).
    writes: Writes,
    /// The types of its timestamp reports.
    reports: Vec<u32>,
    unbounded: bool,
    /// The tail reads the texture pool's descriptors.
    pools: bool,
    /// The GPU times of the passes, by the submission's place, and what it takes to get them.
    timed: [Option<Timed>; PLACES],
    timer: Timer,
    /// The first pass of the last tail that was chosen by them, and its frame.
    chosen: [Option<(usize, u64)>; PLACES],
    /// Bytes copied and the ns that took, the older ones counting less and less.
    copying: (u64, u64),
    /// The bitmap of the IDs that shaders read through the texture pool holds the tail's alone.
    pool_seen: bool,
    /// `DM_NVN_TAIL_RELEASE=3`: what a copy has beyond the declared size is no content of the game's.
    poison: bool,
    /// What the CPU has yet to store for submissions on the queue.
    held: Held,
    /// `DM_NVN_TAIL_RELEASE=2`: the ranges the tail reads are noted, and where guest memory is looked up for the GPU until it is
    /// known what for.
    check: bool,
    watched: Vec<Watched>,
    looks: Vec<Look>,
    /// Places that were logged.
    said: HashSet<usize>,
}

/// The passes of a submission, timed in `frame`.
struct Timed {
    frame: u64,
    passes: usize,
    /// The GPU's work from each pass on, in ns.
    after: Vec<u64>,
}

/// Frames for which the times hold, and at least between two that are timed: that one is recorded without the encoder's thread
/// and writes a timestamp at each barrier.
const TIMES_HOLD: u64 = 3600;
const TIMES_PAUSE: u64 = 300;
/// Frames for which a tail chosen by the times stays where it is in frames with another number of passes.
const CHOICE_HOLDS: u64 = 600;
/// Copied bytes after which the older ones count half.
const COPIED: u64 = 8 << 20;
/// What `DM_NVN_TAIL_RELEASE=3` fills with: as a number 3.4e38, and as an index far out of every range.
const POISON: u8 = 0x7F;

#[derive(Default)]
struct Timer {
    /// The next frame is to be timed; not before `next`.
    wanted: bool,
    next: u64,
    stamps: Vec<Stamp>,
}

/// A timestamp the replay writes in a timed frame (`vka_gprof.c`).
#[derive(Clone, Copy)]
struct Stamp {
    place: usize,
    /// The passes before it, in its submission.
    passes: usize,
    /// It is the submission's first.
    first: bool,
    /// The GPU did not work since the stamp before: it waited for a submission, or a part of one.
    gap: bool,
}

impl Timer {
    /// The timed frame is done, with these `times` in ticks of `tick_ns`.
    fn done(&mut self, times: &[u64], tick_ns: f64, frame: u64) -> Vec<(usize, Timed)> {
        let mut found: Vec<(usize, Timed)> = Vec::new();
        for (i, stamp) in self.stamps.iter().enumerate().take(times.len()) {
            if stamp.first {
                let timed = Timed {
                    frame,
                    passes: 0,
                    after: vec![0],
                };
                found.push((stamp.place, timed));
            }
            let Some((_, timed)) = found.last_mut() else {
                continue;
            };
            timed.passes = stamp.passes;
            timed.after.resize(stamp.passes + 1, 0);
            if !stamp.gap && i > 0 {
                let ns = times[i].saturating_sub(times[i - 1]) as f64 * tick_ns;
                for after in &mut timed.after {
                    *after += ns as u64;
                }
            }
        }
        self.stamps.clear();
        found
    }
}

/// Guest memory was looked up for the GPU while a tail was recorded.
#[derive(Clone, Copy)]
struct Look {
    addr: u64,
    len: u64,
    /// The return address of the lookup.
    from: usize,
}

/// Copied updates kept.
const UPDATED: usize = rt_rendergraph::PN_RG_UB_MAX;
/// Lookups kept of a tail.
const LOOKS: usize = 4096;

/// A range of guest memory that a tail reads, as a copy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Watched {
    addr: u64,
    len: u64,
    class: u32,
    /// The pass that reads it first, counted in its submission.
    pass: usize,
    /// Where the CPU sees the copy; 0 = nowhere.
    copy: u64,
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
    frame: u64,
    place: usize,
    /// The types of its timestamp reports, and how many come before the cut.
    reports: Vec<u32>,
    before_cut: usize,
    release: Release,
    stores: Vec<Store>,
    released: Option<Instant>,
    /// Its reports would have spanned too little at the cut.
    late: bool,
    watched: Vec<Watched>,
    /// The times its reports were given at the cut, in ns.
    guess: Vec<u64>,
}

/// What the recording and the completion thread share, once or twice a submission.
#[derive(Default)]
struct Shared {
    pending: Vec<Pending>,
    times: [Times; PLACES],
    /// The last frame whose game went on at the cut.
    released: [u64; PLACES],
    stats: Stats,
}

#[derive(Default)]
struct Stats {
    first: u64,
    subs: u64,
    cut: u64,
    released: u64,
    /// Of those, the ones later than the cut, for their reports.
    late: u64,
    copied: u64,
    /// The time the copies took, in ns.
    copying: u64,
    updates: u64,
    /// The time from the releases to the submissions' ends, in ns: all, and the longest.
    early: u64,
    most: u64,
    /// Waits of the replay for a release, and for an end, with their time in ns.
    waits: [(u64, u64); 2],
    /// Submissions that were cut and waited all the same, and those whose last pass needs guest memory, by reason.
    kept: [u64; rules::WHY.len()],
    ending: [u64; rules::WHY.len()],
    /// Why submissions were not cut, and the last tail seen.
    uncut: [u64; rules::UNCUT.len()],
    tail: Option<Seen>,
    /// The last cut that failed: the first pass after it, the pass that spoiled it, and all passes.
    failed: Option<(usize, usize, usize)>,
    /// Lookups of guest memory in released tails that no binding and no spoiled tail explains.
    unexplained: u64,
    /// Checked: ranges, those that changed, and how far off the guessed reports were, in ns.
    ranges: u64,
    changed: u64,
    /// Copies that were not what the game's memory held.
    wrong: u64,
    /// Released tails whose reads of the texture pool were looked through, and texture IDs read unannounced.
    pool_seen: u64,
    pool_reads: u64,
    errors: Vec<u64>,
}

/// Where a tail began: its first pass of all, the bytes to copy, and why not a pass earlier, with the bytes that would take.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Seen {
    first: usize,
    passes: usize,
    bytes: u64,
    before: u32,
    over: u64,
    /// The GPU's work in the tail, and what the pass before it would add, in ns; 0: not timed.
    work: u64,
    more: u64,
}

/// Errors kept between two lines.
const ERRORS: usize = 1 << 16;

/// Frames between two lines about it all.
const EVERY: u64 = 600;

/// [RED] lines about changed ranges so far.
static LOOKED: AtomicI32 = AtomicI32::new(0);
static WRONG: AtomicI32 = AtomicI32::new(0);
static POOLED: AtomicI32 = AtomicI32::new(0);
static CHANGED: AtomicI32 = AtomicI32::new(0);
/// The latest time the game has read from a report, in ns: also of submissions nothing else is known of here.
static REPORTED: AtomicU64 = AtomicU64::new(0);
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
/// The last submission that may be released and whose tail reads the texture pool's descriptors.
static POOLS: AtomicU64 = AtomicU64::new(0);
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
        // the stamp at its begin came before this
        if let Some(stamp) = self.timer.stamps.last_mut().filter(|s| s.first) {
            stamp.place = self.place;
        }
        self.writes.forget(h.done());
        self.held.forget(h.released());
        self.steps.clear();
        self.read.clear();
        self.copies.clear();
        self.reports.clear();
        self.watched.clear();
        self.looks.clear();
        (self.cutting, self.missed, self.could_hold) = (false, false, false);
        self.updated.clear();
        let switch = h.live().map_or(0, |l| l.nvn_tail_release.load(Relaxed));
        (self.check, self.poison) = (switch == 2, switch == 3);
        self.pool_seen = false;
        self.op = PN_VKB_OP_PASS;
        self.cut = None;
        self.pools = false;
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
        self.steps.block(why);
        self.anywhere |= why;
        self.looks.clear();
        if let Some(cut) = &mut self.cut {
            if cut.why == 0 {
                cut.at = self.steps.passes();
            }
            cut.why |= why;
        }
    }

    fn live(&self) -> bool {
        self.cut.as_ref().is_some_and(|c| c.why == 0)
    }

    /// The submission on the queue that left it to the CPU to write some of a range, and has not been released yet.
    fn holder(&mut self, h: &PnVkbDiagHost, addr: u64, len: u64) -> Option<u64> {
        if self.held.is_empty() {
            return None;
        }
        self.held.forget(h.released());
        self.held.holder(addr, len)
    }

    /// What the CPU has yet to write of a range that is about to be read or written comes first.
    fn clear_of_held(&mut self, h: &PnVkbDiagHost, addr: u64, len: u64) {
        let Some(fence) = self.holder(h, addr, len) else {
            return;
        };
        let start = Instant::now();
        h.tail_wait(fence);
        waited_for(0, start);
        for p in &mut self.plans {
            p.failed(self.frame, None);
        }
        shared(|s| s.stats.kept[rules::READER.trailing_zeros() as usize] += 1);
        self.held.forget(fence);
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
        } else if self.could_hold {
            self.updated.truncate(UPDATED - 1);
            let end = addr.saturating_add(len);
            self.updated.push_front((addr, end, self.steps.passes()));
        }
    }

    fn bind(
        &mut self,
        h: &PnVkbDiagHost,
        class: u32,
        addr: u64,
        len: u64,
        declared: u64,
        align: u64,
    ) -> Option<PnVkbCopy> {
        self.looks.retain(|l| l.addr != addr);
        if class == PN_VKB_READ_UNIFORM
            && align <= ALIGN
            && self.holder(h, addr, len).is_some()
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
        // the bytes that the check compares
        let (mut len, mut compared) = (len, len);
        if class == PN_VKB_READ_STORAGE && self.unbounded {
            if declared == 0 {
                self.spoil(rules::PAST_END);
                return None;
            }
            len = len.min(declared.next_multiple_of(ALIGN).saturating_add(SLACK));
            // the slack may be another's
            compared = len.min(declared);
        }
        let before = self.read.put(addr, len, self.steps.passes());
        // a uniform buffer that waiting updates touch is bound as a copy with them
        let hit = |(lo, hi, _): &&(u64, u64, usize)| addr < *hi && *lo < addr.saturating_add(len);
        let updated = self.updated.iter().find(hit).map(|(.., pass)| *pass);
        match updated.filter(|u| class == PN_VKB_READ_UNIFORM && before.is_none_or(|b| b <= *u)) {
            Some(pass) => self.steps.read_updated(len, pass),
            None => self.steps.read(len, before),
        }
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
            self.copy(h, class, addr, len, compared)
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
        compared: u64,
    ) -> Result<PnVkbCopy, u32> {
        let cut = self.cut.as_mut().ok_or(rules::NO_CUT)?;
        if cut.spent + len > rules::MOST_BYTES {
            return Err(rules::BUDGET);
        }
        let start = Instant::now();
        let span = h.tail_copy(addr, len, ALIGN).ok_or(rules::NO_COPY)?;
        cut.spent += len;
        cut.copying += u64::try_from(start.elapsed().as_nanos()).unwrap_or(0);
        if self.poison && compared < len && span.bytes != 0 {
            // SAFETY: the copy's own bytes, which nothing reads yet.
            unsafe {
                let rest = (span.bytes as *mut u8).add(compared as usize);
                rest.write_bytes(POISON, (len - compared) as usize);
            }
        }
        self.copies.put(addr, len, span);
        if self.check {
            self.watched.push(Watched {
                addr,
                len: compared,
                class,
                pass: self.steps.passes(),
                copy: span.bytes,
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
            // the CPU has read it
            PN_VKB_READ_UNIFORM_COPY => {
                self.looks.retain(|l| l.addr != addr);
                return;
            }
            // `bind` has seen it, but for the indices of an indirect draw
            _ => {
                self.clear_of_held(h, addr, len);
                return;
            }
        };
        self.clear_of_held(h, addr, len);
        if why & rules::WRITE != 0 {
            self.writes.add(addr, len);
        }
        self.spoil(why);
    }

    fn op(&mut self, kind: Option<u32>) {
        self.op = kind.unwrap_or(PN_VKB_OP_PASS);
        self.could_hold &= self.op == PN_VKB_OP_UPDATE;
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

    /// Whether the next pass begins the tail, by the frames before.
    fn near(&self, waited: u64) -> bool {
        self.cut.is_none()
            && !self.missed
            && self.anywhere & rules::ANYWHERE == 0
            && self.plans[self.place].due(self.steps.passes(), self.frame, waited)
    }

    fn due(&mut self, waited: u64) -> bool {
        self.cutting = self.near(waited);
        self.cutting
    }

    fn uncut(&mut self) {
        (self.cutting, self.missed) = (false, true);
    }

    /// Whether the inline updates stay in their queue now, where only a draw, a clear or a barrier follows: a draw tests them
    /// against what it binds, and the others read nothing.
    ///
    /// They do in a tail, at the cut, and before it once the next pass begins the tail. Until then the replay binds a uniform
    /// buffer they touch as a copy; copied to where they belong, they would have the tail read all of that buffer in place.
    fn holds(&mut self, waited: u64) -> bool {
        let held = self.live() || self.cutting || self.near(waited);
        self.could_hold = !held;
        held
    }

    fn cut(&mut self, value: u64) {
        self.cutting = false;
        self.cut = Some(Cut {
            value,
            reports: self.reports.len(),
            first: self.steps.passes() + 1,
            why: 0,
            at: 0,
            spent: 0,
            copying: 0,
        });
    }

    /// The same past a pass, or a part, that ends for `why`.
    fn keeps_updates(&mut self, why: u32, waited: u64) -> bool {
        self.could_hold = false;
        matches!(
            why & PN_RG_END_CAUSE_MASK,
            PN_RG_END_TARGETS
                | PN_RG_END_AREA
                | PN_RG_END_COLOR_STORE
                | PN_RG_END_DEPTH
                | PN_RG_END_BAR_HAZARD
                | PN_RG_END_BARRIER
                | PN_RG_END_CLEAR
                | PN_RG_END_SPLIT_BETWEEN
                | PN_RG_END_SPLIT_IN_PASS
                | PN_RG_END_SUBMISSION
        ) && self.holds(waited)
    }

    fn look(&mut self, addr: u64, len: u64, from: usize) {
        if self.check && self.live() && self.looks.len() < LOOKS {
            self.looks.push(Look { addr, len, from });
        }
    }

    /// The lookups of a tail that is released and that nothing explains: lines for the places not logged yet, and how many.
    fn unexplained(&mut self) -> (Vec<String>, u64) {
        let (mut lines, mut n) = (Vec::new(), 0);
        for l in std::mem::take(&mut self.looks) {
            // an update is looked up when it is kept, and what it touches is bound as a copy
            if self.held.holder(l.addr, l.len).is_some() {
                continue;
            }
            n += 1;
            if self.said.insert(l.from) {
                lines.push(format!(
                    "tail release: {} bytes at {:#x} were looked up for the GPU while a tail was recorded, from {}: neither a copy nor a reason to wait",
                    l.len,
                    l.addr,
                    place(l.from)
                ));
            }
        }
        (lines, n)
    }

    /// The submission gets its fence; `signal` is the value its end signals (0: none), and the fence the game waits for.
    /// Returns what the completion thread has to know of it, and whether to release it.
    fn commit(&mut self, h: &PnVkbDiagHost, s: &mut Shared, c: &Commit) -> (Option<Pending>, bool) {
        self.writes.commit(c.fence);
        let (frame, passes) = (self.frame, self.steps.passes());
        // with other passes than the timed frame's the times say nothing
        let timed = self.timed[self.place].as_ref();
        let timed = timed.filter(|t| t.passes == passes);
        let old = timed.is_none_or(|t| frame >= t.frame + TIMES_HOLD);
        let after = timed.map(|t| &t.after[..]);
        let (bytes, ns) = self.copying;
        let price = rules::price(bytes, ns);
        let mut tail = self.steps.tail(after.map(|after| Worth { after, price }));
        let chosen = &mut self.chosen[self.place];
        if after.is_some() {
            *chosen = tail.map(|(first, _)| (first, frame));
        } else if let Some((first, since)) = *chosen
            && frame < since + CHOICE_HOLDS
            && let Some(bytes) = self.steps.from(first)
        {
            tail = Some((first, bytes));
        }
        let plan = &mut self.plans[self.place];
        plan.paid_off(std::mem::take(&mut s.released[self.place]));
        let never = self.anywhere & rules::ANYWHERE;
        let uncut = if never != 0 {
            Uncut::Never
        } else {
            plan.uncut(frame, c.waited)
        };
        plan.observe(tail.map(|(pass, _)| pass), passes, frame);
        if old && uncut != Uncut::Never && uncut != Uncut::NoWait && frame >= self.timer.next {
            self.timer.wanted |= self.steps.has_choice();
        }
        let (mut before, over) = self.steps.before_tail(tail, after.is_some());
        if let Some((seen, bytes)) = tail {
            let first = plan.first().unwrap_or(seen);
            let from = |pass: usize| after.and_then(|a| a.get(pass)).copied().unwrap_or(0);
            if plan.first() != Some(seen) {
                before = rules::FAILED;
            }
            s.stats.tail = Some(Seen {
                first,
                passes,
                bytes,
                before,
                over,
                work: from(first),
                more: from(first - 1).saturating_sub(from(first)),
            });
        }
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
            s.stats.copying += cut.copying;
            let (bytes, ns) = &mut self.copying;
            (*bytes, *ns) = (*bytes + cut.spent, *ns + cut.copying);
            if *bytes > COPIED {
                (*bytes, *ns) = (*bytes / 2, *ns / 2);
            }
            if why != 0 {
                let spoiled = (cut.why & !rules::ANYWHERE != 0).then_some(cut.at);
                if why == rules::ORDER {
                    // they are known from its end on
                    plan.rest(frame);
                } else {
                    plan.failed(frame, spoiled);
                }
                count(&mut s.stats.kept, why);
                if let Some(at) = spoiled {
                    s.stats.failed = Some((cut.first, at, passes));
                }
            }
        } else {
            s.stats.uncut[uncut as usize] += 1;
            match uncut {
                Uncut::Never => count(&mut s.stats.ending, never),
                Uncut::NoTail => count(&mut s.stats.ending, before),
                _ => {}
            }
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
        if why == 0 && self.pools {
            // for whoever changes a slot, on any thread
            POOLS.store(c.signal, Ordering::Release);
        }
        if why == 0 && self.pool_seen && !self.pools {
            s.stats.pool_seen += 1;
        }
        if why == 0 && self.check {
            let (lines, n) = self.unexplained();
            s.stats.unexplained += n;
            for line in lines {
                crate::diag::red(&LOOKED, 64, || line);
            }
        }
        let known = why == 0 || c.signal != 0 && !self.reports.is_empty();
        let pending = known.then(|| Pending {
            fence: c.signal,
            frame,
            place: self.place,
            reports: self.reports.clone(),
            before_cut: self.cut.as_ref().map_or(0, |c| c.reports),
            release: Release::new(why == 0),
            stores,
            released: None,
            late: false,
            watched: self.watched.clone(),
            guess: Vec::new(),
        });
        (pending, why == 0)
    }
}

/// A code address as an offset in the library it is in, for `addr2line`.
fn place(from: usize) -> String {
    #[cfg(unix)]
    {
        #[repr(C)]
        struct Info {
            file: *const std::ffi::c_char,
            base: *const c_void,
            name: *const std::ffi::c_char,
            at: *const c_void,
        }
        unsafe extern "C" {
            fn dladdr(addr: *const c_void, info: *mut Info) -> std::ffi::c_int;
        }
        // SAFETY: zeros are a value, and dladdr only writes `info`.
        let mut info: Info = unsafe { std::mem::zeroed() };
        // SAFETY: as above.
        if unsafe { dladdr(from as *const c_void, &mut info) } != 0 {
            return format!("the library's +{:#x}", from.wrapping_sub(info.base.addr()));
        }
    }
    format!("{from:#x}")
}

fn count(by: &mut [u64; rules::WHY.len()], why: u32) {
    for (i, n) in by.iter_mut().enumerate() {
        *n += u64::from(why >> i & 1);
    }
}

/// The replay waited since `start` for a release (0; 1 is [`pn_vkb_tail_settled`]'s).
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
    /// [`WAITED`].
    waited: u64,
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
        if self.ranges + self.wrong + self.unexplained + self.pool_seen + self.pool_reads == 0 {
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
            "; checked: {} of {} ranges changed while a tail ran and kept by their copies, {} copies wrong, {} lookups unexplained, {} tails looked through for reads of the texture pool, {} found, {} guessed reports were off by {:.2} ms (half of them), {:.2} ms (95 %), {:.2} ms (all)",
            self.changed,
            self.ranges,
            self.wrong,
            self.unexplained,
            self.pool_seen,
            self.pool_reads,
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
        let kb = |bytes: u64| bytes as f64 / 1024.0;
        let tail = s.tail.map_or("no tail seen".to_owned(), |t| {
            let (first, all) = (t.first, t.passes);
            let mut line = format!(
                "the last tail begins with pass {first} of {all}, {:.1} KB to copy",
                kb(t.bytes)
            );
            if t.work != 0 {
                line += &format!(" for {:.2} ms of the GPU", t.work as f64 / 1e6);
            }
            if t.before != 0 {
                let mut by = [0; rules::WHY.len()];
                count(&mut by, t.before);
                let why = by.iter().zip(rules::WHY).filter(|(n, _)| **n != 0);
                let why: Vec<&str> = why.map(|(_, why)| why).collect();
                line += &format!("; not with pass {}: {}", first - 1, why.join(", "));
                if t.before & (rules::BUDGET | rules::COSTLY) != 0 {
                    line += &format!(" ({:.1} KB", kb(t.over));
                    if t.more != 0 {
                        line += &format!(" for {:.2} ms", t.more as f64 / 1e6);
                    }
                    line.push(')');
                }
            }
            line
        });
        let failed = s.failed.map_or(String::new(), |(first, spoiled, all)| {
            format!(
                "; the last failed cut was before pass {first} of {all}, spoiled in pass {spoiled}"
            )
        });
        let ms = |ns: u64| ns as f64 / 1e6;
        let each = |n: u64, of: u64| if of == 0 { 0.0 } else { n as f64 / of as f64 };
        let reasons = |by: &[u64], names: &[&str]| {
            let named = by.iter().zip(names).filter(|(n, _)| **n != 0);
            let named: Vec<String> = named.map(|(n, why)| format!("{why} {n}")).collect();
            if named.is_empty() {
                "nothing".to_owned()
            } else {
                named.join(", ")
            }
        };
        Some(format!(
            "tail release up to frame {frame}: of {} submissions {} cut and {} released, {:.2} ms before their end ({:.2} at most), {} of them later than the cut for their reports; {:.1} KB copied for each cut in {:.0} us, {:.1} updates held for each release; the replay waited {} times for a release ({:.2} ms) and {} times for the end of a tail that reads the texture pool, to change it ({:.2} ms); not cut: {}; no tail because of: {}; cut but not released: {}; {tail}{failed}{checked}",
            s.subs,
            s.cut,
            s.released,
            ms(s.early) / s.released.max(1) as f64,
            ms(s.most),
            s.late,
            each(s.copied, s.cut) / 1024.0,
            each(s.copying, s.cut) / 1e3,
            each(s.updates, s.released),
            s.waits[0].0,
            ms(s.waits[0].1),
            s.waits[1].0,
            ms(s.waits[1].1),
            reasons(&s.uncut, &rules::UNCUT),
            reasons(&s.ending, &rules::WHY),
            reasons(&s.kept, &rules::WHY),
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
    h.read_bytes(addr, &mut bytes).then(|| hash_of(&bytes))
}

fn hash_of(bytes: &[u8]) -> u64 {
    let mut hash = DefaultHasher::new();
    hash.write(bytes);
    hash.finish()
}

impl Watched {
    fn line(&self, fence: u64, what: &str) -> String {
        format!(
            "tail release: {} bytes at {:#x} ({}), read by pass {} of submission {fence}: {what}",
            self.len, self.addr, CLASSES[self.class as usize], self.pass
        )
    }
}

fn timestamps(effects: &[PnVkbEffect]) -> impl Iterator<Item = &PnVkbEffect> {
    let one = |e: &&PnVkbEffect| e.kind == 2 && e.is_timestamp() && e.v != 0;
    effects.iter().filter(one)
}

/// The GPU has reached the cut of the submission with these `effects`: its updates are stored, then its events and its
/// reports, as of `now` ns. Err: as many ns too early for its reports, or `u64::MAX`: its fence waits for its end.
fn release(
    s: impl Fn(&mut dyn FnMut(&mut Shared)),
    g: &PnVkbGuest,
    hash: Hash,
    effects: &[PnVkbEffect],
    now: u64,
    tick_ns: f64,
    reported: &AtomicU64,
) -> Result<Vec<String>, u64> {
    let (mut taken, mut times, mut left) = (None, Vec::new(), u64::MAX);
    // SAFETY: a plain query; the GPU has done the reports before the cut.
    let ticks = |e: &PnVkbEffect| unsafe { (g.ticks)(e.v, e.q0 as u32) };
    s(&mut |s| {
        taken = s.take(effects);
        let Some(p) = &mut taken else {
            return;
        };
        let t = &s.times[p.place];
        // a submission that ended since may have taught other reports
        if !p.release.may() || !t.known(&p.reports) {
            return;
        }
        if !p.reports.is_empty() {
            let head: Vec<u64> = timestamps(effects).take(p.before_cut).map(ticks).collect();
            match t.predict(&p.reports, &head, tick_ns, reported.load(Relaxed), now) {
                Ok(guess) => times = guess,
                Err(ns) => {
                    (left, p.late) = (ns, true);
                    return;
                }
            }
        }
        if p.release.at_cut() {
            left = 0;
            reported.fetch_max(times.last().copied().unwrap_or(0), Relaxed);
            p.released = Some(Instant::now());
            s.released[p.place] = p.frame;
            s.stats.released += 1;
            s.stats.late += u64::from(p.late);
        }
    });
    let mut p = taken.ok_or(u64::MAX)?;
    let mut lines = Vec::new();
    if left == 0 {
        // a copy may hold an update that is stored below
        let updated = |w: &Watched| {
            let hit = |u: &Store| u.addr < w.addr + w.len && w.addr < u.addr + u.bytes.len() as u64;
            p.stores.iter().any(hit)
        };
        for w in p.watched.iter().filter(|w| w.copy != 0 && !updated(w)) {
            // SAFETY: the copy is the replay's until the submission's end.
            let copy = unsafe { std::slice::from_raw_parts(w.copy as *const u8, w.len as usize) };
            if hash(w.addr, w.len).is_some_and(|memory| memory != hash_of(copy)) {
                lines.push(w.line(p.fence, "is not what its copy holds"));
            }
        }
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
    if left == 0 { Ok(lines) } else { Err(left) }
}

/// The submission with these `effects` has ended; `ticks` are the times of its reports that have one. What was
/// done at its cut is taken out of the effects, and what was not is done or left in them.
fn end(
    s: impl Fn(&mut dyn FnMut(&mut Shared)),
    g: &PnVkbGuest,
    hash: Hash,
    effects: &mut [PnVkbEffect],
    ticks: &[u64],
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
        if at_end == AtEnd::Nothing && !p.watched.is_empty() {
            (fence, watched) = (p.fence, std::mem::take(&mut p.watched));
            if ticks.len() == p.guess.len() {
                s.stats
                    .compare(&p.guess, s.times[p.place].before_last(&p.reports));
            }
        }
        if let Some(at) = p.released {
            let early = u64::try_from(at.elapsed().as_nanos()).unwrap_or(u64::MAX);
            s.stats.early += early;
            s.stats.most = s.stats.most.max(early);
        }
        if at_end == AtEnd::HeldAndEffects {
            s.stats.kept[rules::SPAN.trailing_zeros() as usize] += u64::from(p.late);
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
    let what = "changed while its tail ran, as it may: the copy has what the frame needs";
    changed.iter().map(|w| w.line(fence, what)).collect()
}

/// The frames to time from `frame` on, a submission of which begins: 1 when the plan has a choice, else 0.
pub(crate) fn span(frame: u64) -> u32 {
    let Some(r) = recorder().filter(|r| r.timer.wanted && frame != r.frame) else {
        return 0;
    };
    (r.timer.wanted, r.timer.next) = (false, frame + TIMES_PAUSE);
    1
}

/// Timestamp `index` of the timed frame is written; `kind` as in `pn_vkb_overlap_stamp`.
pub(crate) fn stamp(index: u32, kind: u32) {
    let Some(r) = recorder() else {
        return;
    };
    if index == 0 {
        r.timer.stamps.clear();
    }
    let first = kind == 1;
    r.timer.stamps.push(Stamp {
        place: r.place,
        passes: if first { 0 } else { r.steps.passes() },
        first,
        gap: matches!(kind, 1 | 2),
    });
}

/// The timed frame is done.
pub(crate) fn timed(times: &[u64], tick_ns: f64) {
    if let Some(r) = recorder() {
        for (place, timed) in r.timer.done(times, tick_ns, r.frame) {
            r.timed[place] = Some(timed);
        }
    }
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
    match r.bind(h, PN_VKB_READ_VERTEX, addr, span.size, 0, 4) {
        Some(copy) => PnVkbSpan {
            buf: copy.buffer as *mut c_void,
            at: copy.offset,
            size: span.size,
        },
        None => span,
    }
}

/// Before a draw that begins a pass: whether the frame's tail begins with it, by the frames before. When it does, the replay
/// ends the pass that is open and the part, and calls [`pn_vkb_tail_cut`] or [`pn_vkb_tail_uncut`].
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tail_due() -> bool {
    recorder().is_some_and(|r| r.due(WAITED.load(Relaxed)))
}

/// All that was recorded so far goes to the queue as a part of its own. Returns the value that part signals on the
/// timeline of the cuts, never 0. What is recorded from here on is the tail.
///
/// # Safety
///
/// `cmd` is null or the command buffer that part is recorded into, outside a render pass. `fence` is the submission's, 0 when
/// it has none yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tail_cut(cmd: *mut c_void, fence: u64) -> u64 {
    let value = CUTS.fetch_add(1, Relaxed) + 1;
    if let Some(r) = recorder() {
        r.cut(value);
        // SAFETY: as documented.
        r.pool_seen = r.check && unsafe { crate::texture::tail_begins(cmd, fence) };
    }
    value
}

/// The submission that is about to be committed has a tail that does not read the texture pool, by all that is known, and the
/// bitmap can tell.
pub(crate) fn unmarked_pool() -> bool {
    recorder().is_some_and(|r| r.pool_seen && r.live() && !r.pools)
}

/// The bitmap could not be copied: it cannot tell after all.
pub(crate) fn pool_not_seen() {
    if let Some(r) = recorder() {
        r.pool_seen = false;
    }
}

/// Those texture IDs were read through the pool in such tails: a change of their slots would not have waited.
pub(crate) fn unmarked_reads(ids: &[u32]) {
    let Some(first) = ids.first() else {
        return;
    };
    shared(|s| s.stats.pool_reads += ids.len() as u64);
    crate::diag::red(&POOLED, 64, || {
        format!(
            "tail release: a tail that was not known to read the texture pool read {} textures through it (first: ID {first})",
            ids.len()
        )
    });
}

/// Whether what is recorded is a tail that may still be released: then inline updates stay in their queue.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tail_live() -> bool {
    recorder().is_some_and(|r| r.live())
}

/// The part could not be ended: the submission goes on without a cut.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tail_uncut() {
    if let Some(r) = recorder() {
        r.uncut();
    }
}

/// Whether inline updates stay in their queue now, before a draw, a clear or a barrier: in the tail, and where the next pass
/// begins it.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tail_holds() -> bool {
    recorder().is_some_and(|r| r.holds(WAITED.load(Relaxed)))
}

/// The same past a pass, or a part, that ends for `why` (`PN_RG_END_*`). At the submission's end [`pn_vkb_tail_commit`]
/// decides.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tail_keeps_updates(why: u32) -> bool {
    recorder().is_some_and(|r| r.keeps_updates(why, WAITED.load(Relaxed)))
}

/// With the check on: `len` bytes of guest memory at `addr` were looked up for the GPU, by the code that `from` returns to.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tail_looked(addr: u64, len: u64, from: *const c_void) {
    if let Some(r) = recorder() {
        r.look(addr, len, from.addr());
    }
}

/// A binding of `len` bytes of guest memory (`PN_VKB_READ_*`), aligned to `align`: true = bind `out`, a copy, instead.
/// `declared`: the size the game gave a storage buffer, when it may be trusted; else 0.
///
/// # Safety
///
/// `out` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tail_bind(
    class: u32,
    addr: u64,
    len: u64,
    declared: u64,
    align: u64,
    out: *mut PnVkbCopy,
) -> bool {
    let (Some(r), Some(h)) = (recorder(), crate::diag::host()) else {
        return false;
    };
    let span = r.bind(h, class, addr, len, declared, align);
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
        waited: WAITED.load(Relaxed),
    };
    let (known, line) = shared(|s| {
        let (pending, go) = r.commit(h, s, &c);
        if go && let Some(at) = &r.cut {
            // SAFETY: as documented.
            unsafe { *cut = at.value };
        }
        let known = pending.is_some();
        s.pending.extend(pending);
        (known, s.stats.line(r.frame).filter(|_| c.waited != 0))
    });
    if let Some(line) = line {
        crate::diag::log(|| line);
    }
    known
}

/// The GPU has reached the cut of the submission with these effects. 0: the CPU's part of it is done, its reports hold times as
/// of `now` ns, and the game may go on. `UINT64_MAX`: it waits for the end. Else its reports would span too little, for as many
/// ns more: ask again then, unless the end comes first. Reports are measured in ticks of `tick_ns`.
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
) -> u64 {
    if effects.is_null() {
        return u64::MAX;
    }
    // SAFETY: as documented.
    let (effects, guest) = unsafe { (std::slice::from_raw_parts(effects, count), guest.as_ref()) };
    let Some(g) = guest else {
        return u64::MAX;
    };
    catch_unwind(AssertUnwindSafe(|| {
        let hash = |addr, len| hash(crate::diag::host()?, addr, len);
        let lines = release(|f| shared(f), g, &hash, effects, now, tick_ns, &REPORTED)?;
        if !lines.is_empty() {
            shared(|s| s.stats.wrong += lines.len() as u64);
        }
        for line in lines {
            crate::diag::red(&WRONG, 64, || line);
        }
        Ok(0)
    }))
    .unwrap_or(Err(u64::MAX))
    .unwrap_or_else(|left: u64| left)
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
    let known = effects.iter().any(|e| e.kind == PN_VKB_EFFECT_TAIL);
    if let Some(g) = guest.filter(|_| known) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let hash = |addr, len| hash(crate::diag::host()?, addr, len);
            for line in end(|f| shared(f), g, &hash, effects, ticks, tick_ns) {
                if CHANGED.fetch_add(1, Relaxed) < 8 {
                    crate::diag::log(|| line);
                }
            }
        }));
    }
    // what the replay writes now, whatever else is known of the submission
    if effects.iter().any(|e| e.kind == 2 && e.is_timestamp()) {
        REPORTED.fetch_max(now, Relaxed);
    }
}

/// A shader of what is recorded reads the texture pool's descriptors (set 1).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tail_pools() {
    if let Some(r) = recorder() {
        r.pools |= r.live();
    }
}

/// The last submission whose end a change of the texture pool's descriptors has to wait for, once it is released.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tail_pool_reader() -> u64 {
    POOLS.load(Ordering::Acquire)
}

/// The replay waited `ns` for the end of [`pn_vkb_tail_pool_reader`]'s submission.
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
            waited: fence,
        }
    }

    fn uniform(r: &mut Recorder, h: &PnVkbDiagHost, addr: u64, len: u64) -> Option<PnVkbCopy> {
        r.bind(h, PN_VKB_READ_UNIFORM, addr, len, 0, 64)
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
        assert!(r.steps.tail(None).is_none());
    }

    #[test]
    fn a_range_is_copied_once_and_the_budget_counts_it_once() {
        let (w, h, mut r) = cut_frame();
        w.copies();
        let a = uniform(&mut r, &h, 0x9000, 512);
        assert!(a.is_some());
        assert_eq!(uniform(&mut r, &h, 0x9000, 512), a);
        let other = r.bind(&h, PN_VKB_READ_VERTEX, 0x9000, 256, 0, 4);
        assert!(other.is_some() && other != a, "another range");
        assert!(r.bind(&h, PN_VKB_READ_INDEX, 0xA000, 64, 0, 2).is_some());
        assert!(
            r.bind(&h, PN_VKB_READ_STORAGE, 0xB000, 64, 0, 256)
                .is_some(),
            "bound with its declared size, so it reads no more"
        );
        assert_eq!(w.copies().len(), 4);
        let spent = r.cut.as_ref().unwrap().spent;
        assert_eq!(spent, 2 * 256 + 512 + 256 + 64 + 64);
        assert!(uniform(&mut r, &h, 0x10_0000, rules::MOST_BYTES - spent).is_some());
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
                r.bind(h, PN_VKB_READ_STORAGE_RW, 0, 4, 0, 4);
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
                r.bind(h, PN_VKB_READ_STORAGE, 0, 4, 0, 4);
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
            assert!(!r.live() && r.steps.tail(None).is_none());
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
                r.bind(h, PN_VKB_READ_STORAGE_RW, 0x6000, 64, 0, 4);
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
        let mut s = Shared::default();
        assert!(!r.commit(&h, &mut s, &own(4)).1);
        assert_eq!(
            s.stats.failed,
            Some((3, 4, 4)),
            "cut before pass 3, spoiled in 4"
        );
        for n in 5..12 {
            frame(&w, &mut r, &h, n);
            assert!(r.cut.is_none());
            r.commit(&h, &mut s, &own(n));
        }
        assert_eq!(s.stats.uncut[Uncut::Paused as usize], 6);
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
                r.bind(h, PN_VKB_READ_VERTEX, 0x8000, 64, 0, 4);
            }),
            (true, |h, r| {
                r.bind(h, PN_VKB_READ_STORAGE_RW, 0x8000, 64, 0, 4);
            }),
            (false, |h, r| {
                let copy = r.bind(h, PN_VKB_READ_UNIFORM, 0x8000, 64, 0, 4);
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
            frame: fence,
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
            late: false,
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
        let last = AtomicU64::new(0);
        assert_eq!(
            release(with, &GUEST, &no_hash, &effects, now, 1.0, &last),
            Ok(Vec::new())
        );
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
        assert!(
            release(with, &GUEST, &no_hash, &effects, now, 1.0, &last).is_err(),
            "once"
        );
        end(
            with,
            &GUEST,
            &no_hash,
            &mut effects,
            &[1000, 3000, 5000],
            1.0,
        );
        assert_eq!(kinds(&effects), [DONE, DONE, DONE, DONE, 3, DONE]);
        assert!(written().is_empty(), "the memory is the game's again");
        let s = shared.borrow();
        assert!(s.pending.is_empty());
        assert_eq!(
            s.times[0].before_last(&[PN_VKB_TIMESTAMP; 3]),
            [4000, 2000, 0],
            "for the next"
        );
        assert_eq!(last.load(Relaxed), now);
    }

    #[test]
    fn an_end_without_a_release_stores_what_was_held() {
        let shared = RefCell::new(Shared::default());
        let with = |f: &mut dyn FnMut(&mut Shared)| f(&mut shared.borrow_mut());
        let last = AtomicU64::new(0);
        let (held, mut effects) = submission(8, true);
        shared.borrow_mut().pending.push(held);
        // its reports are not known (another submission taught others): not released
        assert!(release(with, &GUEST, &no_hash, &effects, 10, 1.0, &last).is_err());
        end(
            with,
            &GUEST,
            &no_hash,
            &mut effects,
            &[1000, 3000, 5000],
            1.0,
        );
        assert_eq!(written(), [(0x8000, vec![4])]);
        assert_eq!(kinds(&effects), [1, 2, 2, 2, 3, DONE], "left to run");

        let (whole, mut effects) = submission(9, false);
        shared.borrow_mut().pending.push(whole);
        assert!(release(with, &GUEST, &no_hash, &effects, 30, 1.0, &last).is_err());
        end(with, &GUEST, &no_hash, &mut effects, &[1000, 3000], 1.0);
        assert!(written().is_empty());
        assert_eq!(kinds(&effects), [1, 2, 2, 2, 3, DONE]);
        assert_eq!(
            shared.borrow().times[0].before_last(&[PN_VKB_TIMESTAMP; 3]),
            [4000, 2000, 0],
            "one of the times was missing: nothing learned"
        );
        // effects of a submission nobody knows here
        end(with, &GUEST, &no_hash, &mut effects, &[], 1.0);
        assert_eq!(kinds(&effects), [1, 2, 2, 2, 3, DONE]);
    }

    #[test]
    fn the_line_says_what_was_released_and_why_not() {
        let mut s = Stats::default();
        assert_eq!(s.line(EVERY - 1), None);
        assert_eq!(s.line(EVERY), None, "the first frames");
        (s.subs, s.cut, s.released, s.late) = (600, 300, 200, 7);
        (s.early, s.most, s.copied, s.updates) = (1_000_000_000, 6_000_000, 300 << 10, 800);
        s.copying = 1_500_000;
        s.waits[1] = (2, 3_000_000);
        count(&mut s.kept, rules::EVENT | rules::WRITE);
        count(&mut s.ending, rules::PAST_END);
        count(&mut s.kept, rules::EVENT);
        s.uncut[Uncut::Paused as usize] = 299;
        s.uncut[Uncut::NoTail as usize] = 1;
        (s.tail, s.failed) = (
            Some(Seen {
                work: 5_500_000,
                more: 100_000,
                ..seen(5, 109 << 10, rules::COSTLY, 481 << 10)
            }),
            Some((5, 9, 27)),
        );
        assert_eq!(
            s.line(2 * EVERY).unwrap(),
            "tail release up to frame 1200: of 600 submissions 300 cut and 200 released, 5.00 ms before their end (6.00 at most), 7 of them later than the cut for their reports; 1.0 KB copied for each cut in 5 us, 4.0 updates held for each release; the replay waited 0 times for a release (0.00 ms) and 2 times for the end of a tail that reads the texture pool, to change it (3.00 ms); not cut: no tail 1, a pause after a cut that failed 299; no tail because of: storage read past its declared size 1; cut but not released: event 2, write to guest memory 1; the last tail begins with pass 5 of 27, 109.0 KB to copy for 5.50 ms of the GPU; not with pass 4: copies that cost more than they win (481.0 KB for 0.10 ms); the last failed cut was before pass 5 of 27, spoiled in pass 9"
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
            copy: 0,
            hash: None,
        };
        let bytes = [2u8; 64];
        pending.watched = vec![
            range(0x1000, PN_VKB_READ_UNIFORM, 5),
            Watched {
                copy: bytes.as_ptr().addr() as u64,
                ..range(0x2000, PN_VKB_READ_VERTEX, 6)
            },
            Watched {
                copy: bytes.as_ptr().addr() as u64,
                ..range(0x4000, PN_VKB_READ_INDEX, 6)
            },
            // `submission` stores an update there
            Watched {
                copy: bytes.as_ptr().addr() as u64,
                ..range(0x7FC8, PN_VKB_READ_VERTEX, 7)
            },
            range(0x3000, PN_VKB_READ_STORAGE, 7),
        ];
        shared.borrow_mut().pending.push(pending);
        let w = World::new();
        let h = w.host();
        w.write_bytes(0x1000, vec![1; 64]);
        w.write_bytes(0x2000, vec![2; 64]);
        w.write_bytes(0x4000, vec![4; 64]);
        w.write_bytes(0x7FC8, vec![4; 64]);
        let look = |addr, len| hash(&h, addr, len);
        let last = AtomicU64::new(0);
        assert_eq!(
            release(with, &GUEST, &look, &effects, 1 << 30, 1.0, &last).unwrap(),
            [
                "tail release: 64 bytes at 0x4000 (index), read by pass 6 of submission 8: is not what its copy holds"
            ]
        );
        w.write_bytes(0x2000, vec![3; 64]);
        let real = [0, 2_500_000, 5_000_000];
        let lines = end(with, &GUEST, &look, &mut effects, &real, 1.0);
        assert_eq!(
            lines,
            [
                "tail release: 64 bytes at 0x2000 (vertex), read by pass 6 of submission 8: changed while its tail ran, as it may: the copy has what the frame needs"
            ],
            "and not the one that cannot be read"
        );
        assert_eq!(
            shared.borrow_mut().stats.checked(),
            "; checked: 1 of 5 ranges changed while a tail ran and kept by their copies, 0 copies wrong, 0 lookups unexplained, 0 tails looked through for reads of the texture pool, 0 found, 3 guessed reports were off by 0.00 ms (half of them), 0.00 ms (95 %), 0.50 ms (all)"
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

    #[test]
    fn reports_that_would_span_too_little_wait() {
        let shared = RefCell::new(Shared::default());
        let with = |f: &mut dyn FnMut(&mut Shared)| f(&mut shared.borrow_mut());
        let learn = || {
            let mut s = shared.borrow_mut();
            s.times[0].learn(&[PN_VKB_TIMESTAMP; 3], &[0, 9_000, 13_900], 1000.0);
        };
        learn();
        // the frame before ended 8.5 ms ago, and this one takes 13.9 ms: 95 % are 13.205
        let last = AtomicU64::new(100_000_000);
        let go = |effects: &[PnVkbEffect], now| {
            release(with, &GUEST, &no_hash, effects, now, 1000.0, &last)
        };
        let (pending, mut effects) = submission(8, true);
        shared.borrow_mut().pending.push(pending);
        assert_eq!(go(&effects, 108_500_000), Err(4_705_000));
        assert!(written().is_empty());
        assert_eq!(go(&effects, 113_204_999), Err(1));
        assert_eq!(go(&effects, 113_205_000), Ok(Vec::new()));
        assert_eq!(last.load(Relaxed), 113_205_000);
        end(with, &GUEST, &no_hash, &mut effects, &[1, 2, 3], 1000.0);
        assert_eq!(kinds(&effects)[1], DONE);
        learn();
        written();
        // the end of the next comes before that
        let (pending, mut effects) = submission(9, true);
        shared.borrow_mut().pending.push(pending);
        assert!(go(&effects, 114_000_000).is_err());
        end(with, &GUEST, &no_hash, &mut effects, &[1, 2, 3], 1000.0);
        assert_eq!(written(), [(0x8000, vec![4])], "its update");
        assert_eq!(kinds(&effects)[1], 2, "its reports are left to the replay");
        // one that may not be released does not wait for that either
        let (pending, effects) = submission(10, false);
        shared.borrow_mut().pending.push(pending);
        learn();
        assert_eq!(go(&effects, 120_000_000), Err(u64::MAX));
        let s = shared.borrow();
        let kept = s.stats.kept[rules::SPAN.trailing_zeros() as usize];
        assert_eq!((s.stats.released, s.stats.late, kept), (1, 1, 1));
        assert_ne!(s.released[0], 0);
    }

    /// A tail of a frame of 27 passes.
    fn seen(first: usize, bytes: u64, before: u32, over: u64) -> Seen {
        Seen {
            first,
            passes: 27,
            bytes,
            before,
            over,
            work: 0,
            more: 0,
        }
    }

    #[test]
    fn only_a_released_tail_that_reads_the_pool_is_waited_for() {
        let (w, h, mut r) = cut_frame();
        r.pools |= r.live();
        let mut s = Shared::default();
        assert!(r.commit(&h, &mut s, &own(4)).1);
        assert_eq!(pn_vkb_tail_pool_reader(), 4);
        // before the cut it does not count, for the GPU has done that at the release
        w.frame(5);
        r.begin(&h);
        r.pools |= r.live();
        assert!(!r.pools);
        frame(&w, &mut r, &h, 6);
        assert!(r.commit(&h, &mut s, &own(6)).1);
        assert_eq!(pn_vkb_tail_pool_reader(), 4);
    }

    #[test]
    fn a_tail_put_off_by_failed_cuts_says_so() {
        let (w, h, mut r) = cut_frame();
        let mut s = Shared::default();
        // spoiled twice in pass 4 of 4: none is left
        for n in 4..40 {
            if n != 4 {
                frame(&w, &mut r, &h, n);
            }
            if r.cut.is_some() {
                r.spoil(rules::EVENT);
            }
            r.commit(&h, &mut s, &own(n));
        }
        assert_eq!(s.stats.failed, Some((3, 4, 4)));
        assert!(s.stats.uncut[Uncut::NoTail as usize] > 0);
        let failed = rules::FAILED.trailing_zeros() as usize;
        assert!(s.stats.ending[failed] > 0);
    }

    /// The post-processing's constants in Mario vs. Donkey Kong: a buffer bound with 64 KiB, of which each pass has a few
    /// bytes updated.
    const CONSTANTS: u64 = 0x100_0000;

    fn copy_updates(w: &World, h: &PnVkbDiagHost, r: &mut Recorder) {
        if w.waiting_updates() != 0 {
            r.op(Some(PN_VKB_OP_UPDATE));
            r.write(h, CONSTANTS, 32);
            w.copy_updates();
        }
    }

    /// What comes between the updates and the draw that reads them.
    #[derive(Clone, Copy, PartialEq)]
    enum Order {
        Nothing,
        /// A barrier or a clear with no pass open: they are copied before it unless the tail holds them.
        Barrier,
    }

    /// A frame as the device's log has it (27 passes; the first, second and fourth draw the level; the reads of the last ones;
    /// the updates and timestamps between them), through the replay's own rules: inline updates wait in their queue over the
    /// ends of passes, and a uniform buffer they touch is bound as a copy the plan does not count.
    fn level_frame(
        w: &World,
        h: &PnVkbDiagHost,
        r: &mut Recorder,
        s: &mut Shared,
        n: u64,
        order: Order,
    ) -> bool {
        w.frame(n);
        r.begin(h);
        for pass in 1..=27 {
            r.op(None);
            if matches!(pass, 1 | 2 | 17 | 18 | 20..=25 | 27) {
                w.updates(&[(CONSTANTS + 32 * pass, &[n as u8; 32])]);
            }
            if order == Order::Barrier && !r.holds(n) {
                copy_updates(w, h, r);
            }
            if r.due(n) {
                if !r.keeps_updates(PN_RG_END_SPLIT_BETWEEN, n) {
                    copy_updates(w, h, r);
                }
                r.cut(n);
            }
            r.op(Some(PN_VKB_OP_PASS));
            if w.updated(CONSTANTS, 0x1_0000) {
                r.read(h, PN_VKB_READ_UNIFORM_COPY, CONSTANTS, 0x1_0000);
            } else {
                uniform(r, h, CONSTANTS, 0x1_0000);
            }
            if matches!(pass, 1 | 2 | 4) {
                r.bind(h, PN_VKB_READ_VERTEX, 0x2000_0000 * pass, 278 << 10, 0, 4);
                r.bind(h, PN_VKB_READ_INDEX, 0x1000_0000 * pass, 94 << 10, 0, 2);
            }
            if pass == 26 {
                uniform(r, h, 0x9000, 8704);
                r.bind(h, PN_VKB_READ_STORAGE, 0x1_9000, 4608, 0, 64);
            }
            r.bind(h, PN_VKB_READ_VERTEX, 0x5000, 96, 0, 4);
            if pass >= 9 {
                r.effect(&PnVkbEffect {
                    kind: 2,
                    v: 1,
                    ..PnVkbEffect::default()
                });
            }
        }
        if !r.live() {
            copy_updates(w, h, r);
        }
        let (_, go) = r.commit(h, s, &own(n));
        copy_updates(w, h, r);
        w.released(n);
        s.times[0].learn(&r.reports, &[0; 19], 1.0);
        go
    }

    #[test]
    fn the_level_frame_is_released_from_its_fourth_time_on() {
        let (w, h, mut r) = world();
        let mut s = Shared::default();
        let gone: Vec<u64> = (1..40)
            .filter(|n| level_frame(&w, &h, &mut r, &mut s, *n, Order::Nothing))
            .collect();
        assert_eq!(gone, (4..40).collect::<Vec<_>>());
        let copied = 8704 + 4608 + 96;
        let level = copied + ((278 + 94) << 10);
        assert_eq!(s.stats.tail, Some(seen(5, copied, rules::BUDGET, level)));
        assert_eq!(s.stats.copied, 36 * (8704 + 4608 + 96));
        assert_eq!(s.stats.updates, 36 * 4, "11 of them, the neighbours in one");
        assert!(w.waits().is_empty());
        assert_eq!(s.stats.uncut[Uncut::NoWait as usize], 0);
        assert_eq!(s.stats.uncut.iter().sum::<u64>(), 3);
    }

    #[test]
    fn a_barrier_before_the_tails_first_draw_leaves_the_updates_waiting() {
        let (w, h, mut r) = world();
        let mut s = Shared::default();
        let gone: Vec<u64> = (1..40)
            .filter(|n| level_frame(&w, &h, &mut r, &mut s, *n, Order::Barrier))
            .collect();
        assert_eq!(gone, (4..40).collect::<Vec<_>>());
        // pass 16 reads what was updated before pass 2; pass 17 is the first after an update that the tail can hold
        let copied = 8704 + 4608 + 96;
        let in_place = copied + 0x1_0000;
        assert_eq!(
            s.stats.tail,
            Some(seen(17, copied, rules::BUDGET, in_place))
        );
        assert_eq!(s.stats.copied, 36 * (8704 + 4608 + 96));
        assert!(w.waits().is_empty());
    }

    /// The stamps of a level frame: a submission's begin, one after each pass, a part before pass 9, and the end.
    fn time_level(r: &mut Recorder, ms: impl Fn(u64) -> u64) {
        let stamp = |passes, first, gap| Stamp {
            place: 0,
            passes,
            first,
            gap,
        };
        let (mut stamps, mut times, mut now) = (vec![stamp(0, true, true)], vec![7], 7);
        for pass in 1..=27 {
            if pass == 9 {
                now += 1_000_000;
                stamps.push(stamp(8, false, true));
                times.push(now);
            }
            now += ms(pass) * 1000;
            stamps.push(stamp(pass as usize, false, false));
            times.push(now);
        }
        r.timer.stamps = stamps;
        let mut found = r.timer.done(&times, 1000.0, r.frame);
        assert_eq!(found.len(), 1);
        let (place, timed) = found.remove(0);
        assert_eq!((place, timed.passes, timed.after.len()), (0, 27, 28));
        let all: u64 = (1..=27).map(&ms).sum();
        assert_eq!(
            timed.after[1],
            all * 1_000_000,
            "without the wait for the part"
        );
        assert_eq!(timed.after[27], ms(27) * 1_000_000);
        assert!(r.timer.stamps.is_empty());
        r.timed[0] = Some(timed);
    }

    #[test]
    fn a_level_frame_whose_passes_are_timed_is_cut_where_it_wins_the_most() {
        let (w, h, mut r) = world();
        let mut s = Shared::default();
        (1..10).for_each(|n| {
            level_frame(&w, &h, &mut r, &mut s, n, Order::Barrier);
        });
        assert_eq!(s.stats.tail.unwrap().first, 17);
        assert!(r.timer.wanted, "64 KB more would do for pass 5");
        // each pass takes a millisecond: worth 77 KB, and also the 372 KB of vertices and indices that pass 4 reads
        time_level(&mut r, |_| 1);
        for n in 10..20 {
            level_frame(&w, &h, &mut r, &mut s, n, Order::Barrier);
        }
        let ms = 1_000_000;
        let copied = 8704 + 4608 + 96 + 0x1_0000;
        let level = (278 + 94) << 10;
        let t = s.stats.tail.unwrap();
        assert_eq!((t.first, t.bytes, t.work), (3, copied + level, 25 * ms));
        // from pass 2 on it would hold the update of the 64 KB
        let over = copied - 0x1_0000 + 2 * level;
        assert_eq!((t.before, t.over), (rules::BUDGET, over));
        // passes 3 and 4 take next to no time: not worth it
        time_level(&mut r, |pass| u64::from(!matches!(pass, 3 | 4)));
        let gone = (20..30)
            .filter(|n| level_frame(&w, &h, &mut r, &mut s, *n, Order::Barrier))
            .count();
        assert!(gone >= 7, "{gone}");
        let t = s.stats.tail.unwrap();
        assert_eq!((t.first, t.bytes, t.work), (5, copied, 23 * ms));
        assert_eq!((t.before, t.over), (rules::COSTLY, copied + level));
        // a frame with another number of passes keeps the tail where it is, for a while
        r.timed[0].as_mut().unwrap().passes = 26;
        level_frame(&w, &h, &mut r, &mut s, 30, Order::Barrier);
        let t = s.stats.tail.unwrap();
        assert_eq!((t.first, t.bytes, t.work), (5, copied, 0));
        level_frame(&w, &h, &mut r, &mut s, 700, Order::Barrier);
        assert_eq!(s.stats.tail.unwrap().bytes, copied - 0x1_0000);
        // and copies that are slow have to win more: 64 KB at 13 MB/s are too dear for twelve passes of a millisecond
        time_level(&mut r, |pass| u64::from(!matches!(pass, 3 | 4)));
        r.copying = (1 << 20, 80 * ms);
        level_frame(&w, &h, &mut r, &mut s, 701, Order::Barrier);
        assert_eq!(s.stats.tail.unwrap().first, 17);
    }

    #[test]
    fn reports_seen_for_the_first_time_make_only_a_short_pause() {
        let (w, h, mut r) = cut_frame();
        let mut s = Shared::default();
        let mut lost = 0;
        // a report more in every second frame, as a game at half its rate may have it
        for n in 4..80 {
            if n != 4 {
                frame(&w, &mut r, &h, n);
            }
            for _ in 0..1 + n % 2 {
                r.effect(&PnVkbEffect {
                    kind: 2,
                    v: 1,
                    ..PnVkbEffect::default()
                });
            }
            let cut = r.cut.is_some();
            let (_, go) = r.commit(&h, &mut s, &own(n));
            lost += u64::from(cut && !go);
            let types = r.reports.clone();
            s.times[0].learn(&types, &vec![0; types.len()], 1.0);
        }
        assert!(lost <= 2, "{lost}");
        assert!(s.stats.uncut[Uncut::Paused as usize] <= 14);
        assert_eq!(s.stats.failed, None);
    }

    #[test]
    fn updates_that_nothing_would_hold_are_read_in_place() {
        let (w, h, mut r) = world();
        w.frame(1);
        r.begin(&h);
        r.op(Some(PN_VKB_OP_PASS));
        // a copy of the game's follows, which may read them
        assert!(!r.keeps_updates(rt_rendergraph::PN_RG_END_WORK, 1));
        w.updates(&[(CONSTANTS, &[1; 32])]);
        copy_updates(&w, &h, &mut r);
        r.op(Some(PN_VKB_OP_PASS));
        uniform(&mut r, &h, CONSTANTS, 0x1_0000);
        uniform(&mut r, &h, 0x9000, 256);
        assert_eq!(r.steps.tail(None), None);
    }

    #[test]
    fn a_cut_that_could_not_be_made_is_not_tried_again() {
        let (w, h, mut r) = cut_frame();
        commit(&mut r, &h, 4);
        w.frame(5);
        r.begin(&h);
        (0..2).for_each(|_| r.op(Some(PN_VKB_OP_PASS)));
        assert!(r.holds(5) && r.due(5) && r.keeps_updates(PN_RG_END_CLEAR, 5));
        r.uncut();
        assert!(!r.due(5) && !r.holds(5));
    }

    #[test]
    fn a_storage_buffer_is_copied_by_the_size_that_is_trusted() {
        let (w, h, mut r) = cut_frame();
        r.unbounded = true;
        r.check = true;
        w.copies();
        let bind = |r: &mut Recorder, run, declared| {
            r.bind(&h, PN_VKB_READ_STORAGE, 0x9000, run, declared, 64)
        };
        let copy = bind(&mut r, 1 << 27, 300).unwrap();
        assert_eq!(copy.size, 512 + 4096);
        assert_eq!(
            bind(&mut r, 1000, 300).unwrap().size,
            1000,
            "no more than there is"
        );
        assert_eq!(w.copies(), [(0x9000, 4608), (0x9000, 1000)]);
        let checked: Vec<u64> = r.watched.iter().map(|w| w.len).collect();
        assert_eq!(checked, [300, 300], "what lies past it may be another's");
        assert_eq!(bind(&mut r, 1 << 27, 0), None);
        assert_eq!(why(&r), rules::PAST_END);
    }

    #[test]
    fn what_lies_past_a_trusted_size_can_be_made_to_show() {
        let mut copies = vec![1u8; 8192];
        for (switch, rest) in [(1, 1), (2, 1), (3, POISON)] {
            let (w, h, mut r) = cut_frame();
            commit(&mut r, &h, 4);
            w.live().nvn_tail_release.store(switch, Relaxed);
            frame(&w, &mut r, &h, 5);
            assert_eq!(r.check, switch == 2);
            r.unbounded = true;
            w.copy_into(&mut copies);
            let copy = r.bind(&h, PN_VKB_READ_STORAGE, 0x9000, 1 << 20, 300, 64);
            assert_eq!(copy.unwrap().size, 512 + 4096);
            assert!(copies[..300].iter().all(|b| *b == 1), "the game's own");
            assert!(copies[300..4608].iter().all(|b| *b == rest), "{switch}");
            assert!(copies[4608..].iter().all(|b| *b == 1), "another's");
            // a uniform buffer is all the game's
            copies.fill(1);
            w.copy_into(&mut copies);
            uniform(&mut r, &h, 0xA000, 300);
            assert!(copies.iter().all(|b| *b == 1));
        }
    }

    #[test]
    fn lookups_that_lead_nowhere_are_named() {
        let (w, h, mut r) = cut_frame();
        w.updates(&[(0x8000, &[1; 64])]);
        r.check = true;
        r.look(0x9000, 64, 0x111);
        uniform(&mut r, &h, 0x9000, 64);
        r.look(0xA000, 64, 0x222);
        r.read(&h, PN_VKB_READ_UNIFORM_COPY, 0xA000, 64);
        r.look(0x8000, 64, 0x333);
        r.look(0xB000, 64, 0x444);
        r.look(0xB100, 64, 0x444);
        let mut s = Shared::default();
        assert!(r.commit(&h, &mut s, &own(4)).1);
        assert_eq!(
            s.stats.unexplained, 2,
            "neither bound, nor read by the CPU, nor updated"
        );
        assert_eq!(r.said.iter().copied().collect::<Vec<_>>(), [0x444]);
        // a tail that is spoiled waits anyway
        let (_w, _h, mut r) = cut_frame();
        r.check = true;
        r.look(0xB000, 64, 0x444);
        r.spoil(rules::IN_PLACE);
        assert!(r.looks.is_empty());
        r.look(0xB000, 64, 0x444);
        assert!(r.looks.is_empty());
    }

    #[test]
    fn a_pass_ends_with_or_without_its_updates() {
        let (_w, _h, mut r) = world();
        assert!(!r.keeps_updates(PN_RG_END_TARGETS, 0), "not in a tail");
        r.cutting = true;
        assert!(r.keeps_updates(PN_RG_END_SPLIT_BETWEEN, 0));
        r.cut(1);
        assert!(r.keeps_updates(PN_RG_END_SUBMISSION | 0x100, 0));
        assert!(
            !r.keeps_updates(rt_rendergraph::PN_RG_END_WORK, 0),
            "a copy may read them"
        );
        r.spoil(rules::WRITE);
        assert!(!r.keeps_updates(PN_RG_END_TARGETS, 0));
    }
}
