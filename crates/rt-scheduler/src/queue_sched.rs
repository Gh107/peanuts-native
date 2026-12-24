// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The order in which the replay worker replays the game's submissions while queues wait for each other: parks, gates
//! and the releases that end a park early (engine/gfx/vk_android/vka_qsched.h says why, and keeps the C side).
//!
//! An unresolved wait parks only its own logical queue. Its later submissions wait behind it; the other queues go on.
//! Once the producer has been replayed, or memory holds the value, the parked queue goes on after it.
//!
//! A word whose parks were released twice in a row by memory, with no signal of the replay to it meanwhile, is set by
//! the CPU: a later wait on it that does not hold is a gate, where the replay goes on and the GPU waits.
//!
//! This side never reads the game's memory and knows no command records: `read`, `run` and the other callbacks are C's.
//! They call back into the scheduler (a wait inside `run` asks [`pn_sched_queue_wait_event`]), so no reference to its
//! state may live across one: [`Sched::with`] and [`Sub::with`] end their borrow before any callback is made.

use std::ffi::c_void;
use std::ptr::{self, NonNull};

use crate::queue_waits::{PnQueueEvent, PnQueueEvents, PnQueueFences};

/// Logical queues with a place of their own.
pub const PN_QUEUE_COUNT: usize = 16;
/// Commits without a signal before every park is released: their completion effects wait for a covering signal.
pub const PN_QUEUE_DEFER_MAX: u32 = 32;
/// Submissions behind one park before every park is released.
pub const PN_QUEUE_BACKLOG_MAX: u32 = 256;
/// Event words whose releases are counted.
pub const PN_QUEUE_GATE_WORDS: usize = 32;
/// Releases by memory in a row that make a word one the CPU sets.
pub const PN_QUEUE_GATE_LEARN: i32 = 2;
/// The count of a banned word: it parks for good.
const GATE_BANNED: i32 = -1_000_000;

/// Why every park was released with its waits passed.
pub const PN_QUEUE_WHY_PRESENT: u32 = 0;
pub const PN_QUEUE_WHY_FORGET: u32 = 1;
pub const PN_QUEUE_WHY_CPU_WAIT: u32 = 2;
pub const PN_QUEUE_WHY_SLOTS: u32 = 3;
pub const PN_QUEUE_WHY_BACKLOG: u32 = 4;
pub const PN_QUEUE_WHY_TIMEOUT: u32 = 5;
pub const PN_QUEUE_WHY_PROG: u32 = 6;
pub const PN_QUEUE_WHYS: usize = 7;

/// What `note` is told.
pub const PN_QUEUE_NOTE_PARKED: i32 = 0;
pub const PN_QUEUE_NOTE_RELEASED: i32 = 1;
pub const PN_QUEUE_NOTE_GATED: i32 = 2;
/// A wait that held when first asked (`pass_*`).
pub const PN_QUEUE_NOTE_PASSED: i32 = 3;
/// Every park released early (`force_why`); no submission.
pub const PN_QUEUE_NOTE_FORCED: i32 = 4;

/// A wait's kind.
pub const PN_QUEUE_WAIT_NONE: i32 = 0;
pub const PN_QUEUE_WAIT_EVENT: i32 = 1;
pub const PN_QUEUE_WAIT_FENCE: i32 = 2;

/// What the scheduler knows of a submission; C keeps its commands behind it, in the same allocation. All zeroes but the
/// first line and `wait_fence` or `w0*` is a new one. A word is an address in the game's memory, never read here.
#[repr(C)]
#[derive(Debug)]
pub struct PnQueueSub {
    pub next: *mut PnQueueSub,
    pub serial: u64,
    /// 0: a queue-level wait for `wait_fence`, no commands.
    pub fence: u64,
    /// The game's frame.
    pub frame: u64,
    pub seq: u64,
    /// `nvnQueueWaitSync`: the fence its queue's later work waits for.
    pub wait_fence: u64,
    /// The wait it is parked at; `wsig`: the replay signalled the word while it was parked.
    pub word: usize,
    pub wfence: u64,
    pub t_park: u64,
    pub wkind: i32,
    pub mode: u32,
    pub value: u32,
    pub wsig: bool,
    /// Part of it has been replayed.
    pub started: bool,
    /// Its first wait when no event signal comes before it: asked before the replay.
    pub w0kind: i32,
    pub w0mode: u32,
    pub w0value: u32,
    pub w0word: usize,
    pub w0fence: u64,
    /// The wait it was gated at last: it passes when the replay reaches it.
    pub gword: usize,
    pub gmode: u32,
    pub gvalue: u32,
    /// The wait asked last: a second ask of the same wait is not counted again.
    pub aword: usize,
    pub amode: u32,
    pub avalue: u32,
}

/// A logical queue's submissions. `head` is parked at its wait, the rest wait behind it.
#[repr(C)]
#[derive(Debug)]
pub struct PnQueueList {
    pub serial: u64,
    pub head: *mut PnQueueSub,
    pub tail: *mut PnQueueSub,
    pub n: u32,
}

/// An event word's releases by memory in a row.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnQueueGateWord {
    pub word: usize,
    pub cpu: i32,
}

/// The scheduler. All zeroes and the callbacks is a new one; one thread uses it.
#[repr(C)]
#[derive(Debug)]
pub struct PnQueueSched {
    pub q: [PnQueueList; PN_QUEUE_COUNT],
    pub nq: u32,
    pub fences: PnQueueFences,
    pub events: PnQueueEvents,
    pub gw: [PnQueueGateWord; PN_QUEUE_GATE_WORDS],
    pub ngw: u32,
    pub ngw_next: u32,
    pub seq: u64,
    /// The submission being replayed.
    pub cur: *mut PnQueueSub,
    /// Every wait passes: a release in progress.
    pub force: bool,
    /// Replays a submission from its start or where it was cut, commits it, and says whether it parked at a wait.
    pub run: Option<unsafe extern "C" fn(ctx: *mut c_void, sub: *mut PnQueueSub) -> bool>,
    /// Gives a submission's memory back.
    pub release: Option<unsafe extern "C" fn(ctx: *mut c_void, sub: *mut PnQueueSub)>,
    /// The event word in the game's memory.
    pub read: Option<unsafe extern "C" fn(ctx: *mut c_void, word: usize) -> u32>,
    /// The last fence completed (its effects landed).
    pub done: Option<unsafe extern "C" fn(ctx: *mut c_void) -> u64>,
    /// Nanoseconds.
    pub now: Option<unsafe extern "C" fn(ctx: *mut c_void) -> u64>,
    /// A park ran past `park_ns`: told before its release.
    pub timeout: Option<unsafe extern "C" fn(ctx: *mut c_void, sub: *const PnQueueSub)>,
    /// Optional: `PN_QUEUE_NOTE_*`.
    pub note: Option<unsafe extern "C" fn(ctx: *mut c_void, what: i32, sub: *const PnQueueSub)>,
    /// Optional: true when the GPU waits for a CPU event that does not hold, so the replay goes on; false parks.
    pub gate: Option<
        unsafe extern "C" fn(
            ctx: *mut c_void,
            sub: *mut PnQueueSub,
            word: usize,
            mode: u32,
            value: u32,
        ) -> bool,
    >,
    pub ctx: *mut c_void,
    /// The longest park, 0 for no limit.
    pub park_ns: u64,
    pub n_park: u64,
    /// Parks before any of the submission.
    pub n_whole: u64,
    pub n_release: u64,
    pub n_gate: u64,
    pub n_force: [u64; PN_QUEUE_WHYS],
    /// Waits that held when first asked, by a signal still queued from the waiting submission's frame or a later one.
    pub n_pass_queued: u64,
    /// The same by one queued in an earlier frame.
    pub n_pass_old: u64,
    /// The same by the word in memory.
    pub n_pass_mem: u64,
    pub pass_word: usize,
    pub pass_mode: u32,
    pub pass_value: u32,
    /// 1 queued, 2 queued in an earlier frame, 3 memory.
    pub pass_src: u32,
    pub force_why: u32,
}

/// `NVNeventWaitMode`: 0 is equality, else `cur` is at or past `target` with wrapping.
pub fn wait_holds(cur: u32, mode: u32, target: u32) -> bool {
    if mode == 0 {
        cur == target
    } else {
        cur.wrapping_sub(target) < 0x8000_0000
    }
}

impl PnQueueSched {
    fn queues(&self) -> &[PnQueueList] {
        &self.q[..(self.nq as usize).min(PN_QUEUE_COUNT)]
    }

    fn parked(&self) -> bool {
        self.queues().iter().any(|q| !q.head.is_null())
    }

    /// The place of queue `serial`: its own, an idle one, a new one; `None` when every place is parked.
    fn queue_of(&mut self, serial: u64) -> Option<usize> {
        if let Some(i) = self.queues().iter().position(|q| q.serial == serial) {
            return Some(i);
        }
        let i = match self.queues().iter().position(|q| q.head.is_null()) {
            Some(i) => i,
            None if self.queues().len() < PN_QUEUE_COUNT => {
                self.nq += 1;
                self.queues().len() - 1
            }
            None => return None,
        };
        self.q[i] = PnQueueList {
            serial,
            head: ptr::null_mut(),
            tail: ptr::null_mut(),
            n: 0,
        };
        Some(i)
    }

    fn gate_words(&self) -> &[PnQueueGateWord] {
        &self.gw[..(self.ngw as usize).min(PN_QUEUE_GATE_WORDS)]
    }

    fn gate_word(&self, word: usize) -> Option<usize> {
        self.gate_words().iter().position(|g| g.word == word)
    }

    /// The CPU sets `word`.
    pub fn cpu_event(&self, word: usize) -> bool {
        self.gate_word(word)
            .is_some_and(|i| self.gw[i].cpu >= PN_QUEUE_GATE_LEARN)
    }

    /// Gates on `word` ran out of their time: it parks for good.
    pub fn gate_ban(&mut self, word: usize) {
        if let Some(i) = self.gate_word(word) {
            self.gw[i].cpu = GATE_BANNED;
        }
    }

    /// A park on `word` ended: a release by memory counts, any other starts the count again.
    fn gate_learn(&mut self, word: usize, by_memory: bool) {
        let i = match self.gate_word(word) {
            Some(i) => i,
            None if !by_memory => return,
            None => {
                let i = if self.gate_words().len() < PN_QUEUE_GATE_WORDS {
                    self.ngw += 1;
                    self.ngw as usize - 1
                } else {
                    let oldest = self.ngw_next as usize % PN_QUEUE_GATE_WORDS;
                    self.ngw_next = self.ngw_next.wrapping_add(1);
                    oldest
                };
                self.gw[i] = PnQueueGateWord { word, cpu: 0 };
                i
            }
        };
        self.gw[i].cpu = if by_memory { self.gw[i].cpu + 1 } else { 0 };
    }
}

/// A submission C handed over, alive until `release`.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Sub(NonNull<PnQueueSub>);

impl Sub {
    /// `f` makes no callback and does not touch the same submission another way.
    fn with<R>(self, f: impl FnOnce(&mut PnQueueSub) -> R) -> R {
        // SAFETY: the submission is alive (the entry points' contract) and the borrow ends before any callback.
        f(unsafe { &mut *self.0.as_ptr() })
    }

    fn ptr(self) -> *mut PnQueueSub {
        self.0.as_ptr()
    }
}

/// The scheduler behind C's pointer.
#[derive(Clone, Copy)]
struct Sched(NonNull<PnQueueSched>);

impl Sched {
    /// # Safety
    ///
    /// `sc` must be null or point to a `PnQueueSched` only the calling thread uses, whose submissions and callbacks are
    /// valid, for as long as the result is used.
    unsafe fn new(sc: *mut PnQueueSched) -> Option<Self> {
        NonNull::new(sc).map(Self)
    }

    /// `f` makes no callback and does not touch the state another way.
    fn with<R>(self, f: impl FnOnce(&mut PnQueueSched) -> R) -> R {
        // SAFETY: `new`'s contract, and the borrow ends before any callback.
        f(unsafe { &mut *self.0.as_ptr() })
    }

    fn done(self) -> u64 {
        let (f, ctx) = self.with(|sc| (sc.done, sc.ctx));
        // SAFETY: C's callback with C's context; no borrow of the state is alive.
        f.map_or(0, |f| unsafe { f(ctx) })
    }

    fn now(self) -> u64 {
        let (f, ctx) = self.with(|sc| (sc.now, sc.ctx));
        // SAFETY: as in `done`.
        f.map_or(0, |f| unsafe { f(ctx) })
    }

    fn read(self, word: usize) -> u32 {
        let (f, ctx) = self.with(|sc| (sc.read, sc.ctx));
        // SAFETY: as in `done`; `word` is an address C gave.
        f.map_or(0, |f| unsafe { f(ctx, word) })
    }

    fn note(self, what: i32, sub: Option<Sub>) {
        let (f, ctx) = self.with(|sc| (sc.note, sc.ctx));
        if let Some(f) = f {
            // SAFETY: as in `done`; `sub` is alive or null.
            unsafe { f(ctx, what, sub.map_or(ptr::null(), |s| s.ptr().cast_const())) }
        }
    }

    /// The submission being replayed, when its waits count.
    fn waiting(self) -> Option<Sub> {
        self.with(|sc| if sc.force { None } else { NonNull::new(sc.cur) })
            .map(Sub)
    }

    fn find(self, word: usize) -> Option<PnQueueEvent> {
        self.with(|sc| sc.events.find(word).copied())
    }

    /// The value a wait on `word` sees: the last replayed signal's until its fence completes, then memory's.
    fn value(self, word: usize) -> u32 {
        match self.find(word) {
            Some(e) if e.fence > self.done() => e.value,
            _ => self.read(word),
        }
    }

    fn commit(self, fence: u64, last: bool) -> u64 {
        let done = self.done();
        self.with(|sc| {
            sc.events.sample_peak(done);
            sc.fences.commit(fence, last)
        })
    }

    /// The lowest fence a park holds back, `u64::MAX` for none.
    fn park_min(self) -> u64 {
        self.with(|sc| {
            let mut lowest = sc.fences.lowest_deferred();
            for q in sc.queues() {
                let mut at = NonNull::new(q.head).map(Sub);
                while let Some(s) = at {
                    let (fence, next) = s.with(|s| (s.fence, s.next));
                    if fence != 0 {
                        lowest = lowest.min(fence);
                    }
                    at = NonNull::new(next).map(Sub);
                }
            }
            lowest
        })
    }

    /// A signal replayed: mode 1 adds to the word, any other writes it.
    fn signal(self, word: usize, mode: u32, value: u32) {
        let Some(cur) = self.with(|sc| NonNull::new(sc.cur)).map(Sub) else {
            return;
        };
        let (fence, frame) = cur.with(|s| (s.fence, s.frame));
        if fence == 0 {
            return;
        }
        self.with(|sc| {
            for q in sc.queues() {
                if let Some(head) = NonNull::new(q.head) {
                    Sub(head).with(|h| h.wsig |= h.wkind == PN_QUEUE_WAIT_EVENT && h.word == word);
                }
            }
        });
        let value = if mode == 1 {
            self.value(word).wrapping_add(value)
        } else {
            value
        };
        let event = PnQueueEvent {
            word,
            fence,
            frame,
            value,
        };
        let done = self.done();
        self.with(|sc| sc.events.signal(event, done));
    }

    /// Whether the wait of the submission being replayed holds; false parks it there.
    fn wait_event(self, word: usize, mode: u32, value: u32) -> bool {
        let Some(s) = self.waiting() else {
            return true;
        };
        let wait = (word, mode, value);
        let again = s.with(|s| {
            let again = (s.aword, s.amode, s.avalue) == wait;
            (s.aword, s.amode, s.avalue) = wait;
            again
        });
        if wait_holds(self.value(word), mode, value) {
            if !again {
                self.passed(s, wait);
            }
            return true;
        }
        let (gated, fence) = s.with(|s| ((s.gword, s.gmode, s.gvalue) == wait, s.fence));
        if gated {
            return true;
        }
        if fence != 0 && self.with(|sc| sc.cpu_event(word)) && self.gate(s, wait) {
            s.with(|s| (s.gword, s.gmode, s.gvalue) = wait);
            self.with(|sc| sc.n_gate += 1);
            if self.with(|sc| sc.note.is_some()) {
                s.with(|s| {
                    s.wkind = PN_QUEUE_WAIT_EVENT;
                    (s.word, s.mode, s.value) = wait;
                });
                self.note(PN_QUEUE_NOTE_GATED, Some(s));
                s.with(|s| s.wkind = PN_QUEUE_WAIT_NONE);
            }
            return true;
        }
        let now = self.now();
        s.with(|s| {
            s.wkind = PN_QUEUE_WAIT_EVENT;
            (s.word, s.mode, s.value) = wait;
            s.wsig = false;
            s.t_park = now;
        });
        false
    }

    /// Counts a wait that held when first asked, by what it held.
    fn passed(self, s: Sub, (word, mode, value): (usize, u32, u32)) {
        let frame = s.with(|s| s.frame);
        let src = match self.find(word) {
            Some(e) if e.fence > self.done() => 1 + u32::from(e.frame < frame),
            _ => 3,
        };
        self.with(|sc| {
            match src {
                1 => sc.n_pass_queued += 1,
                2 => sc.n_pass_old += 1,
                _ => sc.n_pass_mem += 1,
            }
            if sc.note.is_some() {
                sc.pass_word = word;
                sc.pass_mode = mode;
                sc.pass_value = value;
                sc.pass_src = src;
            }
        });
        self.note(PN_QUEUE_NOTE_PASSED, Some(s));
    }

    fn gate(self, s: Sub, (word, mode, value): (usize, u32, u32)) -> bool {
        let (f, ctx) = self.with(|sc| (sc.gate, sc.ctx));
        // SAFETY: as in `done`; `s` is alive.
        f.is_some_and(|f| unsafe { f(ctx, s.ptr(), word, mode, value) })
    }

    /// Whether `fence`'s submission has been handed over as far as the submission being replayed cares; false parks it.
    fn wait_fence(self, fence: u64) -> bool {
        let Some(s) = self.waiting() else {
            return true;
        };
        let own = s.with(|s| s.fence);
        if fence == 0 || (own != 0 && fence >= own) || self.with(|sc| sc.fences.whole(fence)) {
            return true;
        }
        let now = self.now();
        s.with(|s| {
            s.wkind = PN_QUEUE_WAIT_FENCE;
            s.wfence = fence;
            s.t_park = now;
        });
        false
    }

    /// The wait `s` is parked at holds now.
    fn released(self, s: Sub) -> bool {
        let (kind, word, mode, value, fence) =
            s.with(|s| (s.wkind, s.word, s.mode, s.value, s.wfence));
        match kind {
            PN_QUEUE_WAIT_EVENT => wait_holds(self.value(word), mode, value),
            PN_QUEUE_WAIT_FENCE => self.with(|sc| sc.fences.whole(fence)),
            _ => true,
        }
    }

    /// Whether a store from outside released `s`, not the replay's own signal. A replayed signal that has completed
    /// with its value still in memory is the GPU's write; one that memory has since overwritten is not.
    fn released_by_memory(self, s: Sub) -> bool {
        let (signalled, word) = s.with(|s| (s.wsig, s.word));
        !signalled
            || self
                .find(word)
                .is_some_and(|e| e.fence <= self.done() && self.read(word) != e.value)
    }

    fn learn(self, s: Sub, by_memory: bool) {
        let word = s.with(|s| s.word);
        self.with(|sc| sc.gate_learn(word, by_memory));
    }

    /// Takes queue `q`'s first submission off its list.
    fn pop(self, q: usize) -> Option<Sub> {
        self.with(|sc| {
            let q = &mut sc.q[q];
            let s = Sub(NonNull::new(q.head)?);
            q.head = s.with(|s| std::mem::replace(&mut s.next, ptr::null_mut()));
            if q.head.is_null() {
                q.tail = ptr::null_mut();
            }
            q.n -= 1;
            Some(s)
        })
    }

    /// Room for one more commit. Asked before a submission is taken off its queue's list, so that a release keeps each
    /// queue's order; false: it released everything.
    fn room(self) -> bool {
        if self.with(|sc| sc.force || sc.fences.ndeferred < PN_QUEUE_DEFER_MAX) {
            return true;
        }
        self.force_all(PN_QUEUE_WHY_SLOTS);
        false
    }

    /// Replays `s`, with nothing of its queue parked ahead of it. True when it parked and became its queue's head.
    fn run_one(self, q: Option<usize>, s: Sub) -> bool {
        self.with(|sc| sc.cur = s.ptr());
        let (fence, wait_fence, started, w0) = s.with(|s| {
            s.wkind = PN_QUEUE_WAIT_NONE;
            let w0 = (s.w0kind, s.w0word, s.w0mode, s.w0value, s.w0fence);
            (s.fence, s.wait_fence, s.started, w0)
        });
        let parked = if fence == 0 {
            !self.wait_fence(wait_fence)
        } else if !started && !self.first_wait_holds(w0) {
            self.with(|sc| sc.n_whole += 1);
            true
        } else {
            s.with(|s| s.started = true);
            let (run, ctx) = self.with(|sc| (sc.run, sc.ctx));
            // SAFETY: as in `done`; `s` is alive.
            run.is_some_and(|f| unsafe { f(ctx, s.ptr()) })
        };
        self.with(|sc| sc.cur = ptr::null_mut());
        if let (true, Some(q)) = (parked, q) {
            self.with(|sc| {
                sc.n_park += 1;
                let q = &mut sc.q[q];
                s.with(|s| s.next = q.head);
                q.head = s.ptr();
                if q.tail.is_null() {
                    q.tail = s.ptr();
                }
                q.n += 1;
            });
            self.note(PN_QUEUE_NOTE_PARKED, Some(s));
            return true;
        }
        let (release, ctx) = self.with(|sc| (sc.release, sc.ctx));
        if let Some(f) = release {
            // SAFETY: as in `done`; no list holds `s` any more and it is not used after this.
            unsafe { f(ctx, s.ptr()) }
        }
        false
    }

    /// Asked before any of a submission is replayed: one that does not hold parks it whole, with no cut or extra commit.
    fn first_wait_holds(
        self,
        (kind, word, mode, value, fence): (i32, usize, u32, u32, u64),
    ) -> bool {
        match kind {
            PN_QUEUE_WAIT_NONE => true,
            PN_QUEUE_WAIT_EVENT => self.wait_event(word, mode, value),
            _ => self.wait_fence(fence),
        }
    }

    /// `run_one` with every wait passed.
    fn run_forced(self, q: Option<usize>, s: Sub) {
        let before = self.with(|sc| std::mem::replace(&mut sc.force, true));
        self.run_one(q, s);
        self.with(|sc| sc.force = before);
    }

    /// Replays queue `q`'s submissions until one parks or none is left.
    fn drain(self, q: usize) {
        while self.with(|sc| !sc.q[q].head.is_null()) {
            if !self.room() {
                return;
            }
            let Some(s) = self.pop(q) else { return };
            if self.run_one(Some(q), s) {
                return;
            }
        }
    }

    fn submit(self, s: Sub) {
        let seq = self.with(|sc| {
            sc.seq += 1;
            sc.seq
        });
        let serial = s.with(|s| {
            s.seq = seq;
            s.next = ptr::null_mut();
            s.serial
        });
        let mut q = self.with(|sc| sc.queue_of(serial));
        if q.is_none() {
            self.force_all(PN_QUEUE_WHY_BACKLOG);
            q = self.with(|sc| sc.queue_of(serial));
        }
        let behind = self.with(|sc| {
            let q = &mut sc.q[q?];
            let tail = Sub(NonNull::new(q.tail)?);
            tail.with(|t| t.next = s.ptr());
            q.tail = s.ptr();
            q.n += 1;
            Some(q.n)
        });
        if let Some(n) = behind {
            if n > PN_QUEUE_BACKLOG_MAX {
                self.force_all(PN_QUEUE_WHY_BACKLOG);
            }
            return;
        }
        self.room();
        if q.is_some() {
            self.run_one(q, s);
        } else {
            self.run_forced(None, s); // not reached: a release leaves every place idle
        }
    }

    /// Parked queues whose wait holds now go on, in turn, until nothing more moves. Returns how many went on.
    fn poll(self) -> u32 {
        let mut n = 0;
        loop {
            let before = n;
            for q in 0..PN_QUEUE_COUNT {
                let head = self.with(|sc| sc.queues().get(q).and_then(|q| NonNull::new(q.head)));
                if let Some(s) = head.map(Sub) {
                    n += u32::from(self.poll_queue(q, s));
                }
            }
            if n == before {
                return n;
            }
        }
    }

    fn poll_queue(self, q: usize, s: Sub) -> bool {
        let event = s.with(|s| s.wkind) == PN_QUEUE_WAIT_EVENT;
        if self.released(s) {
            if event {
                let by_memory = self.released_by_memory(s);
                self.learn(s, by_memory);
            }
            self.with(|sc| sc.n_release += 1);
            self.note(PN_QUEUE_NOTE_RELEASED, Some(s));
            self.drain(q);
            return true;
        }
        let limit = self.with(|sc| sc.park_ns);
        if limit == 0 || self.now().wrapping_sub(s.with(|s| s.t_park)) <= limit {
            return false;
        }
        if !self.room() {
            return true;
        }
        let (timeout, ctx) = self.with(|sc| (sc.timeout, sc.ctx));
        if let Some(f) = timeout {
            // SAFETY: as in `done`; `s` is alive.
            unsafe { f(ctx, s.ptr()) }
        }
        if event {
            self.learn(s, false);
        }
        self.with(|sc| sc.n_force[PN_QUEUE_WHY_TIMEOUT as usize] += 1);
        // The rest of this submission runs with its waits passed, then its queue goes on: a later wait may park it again
        if let Some(s) = self.pop(q) {
            self.run_forced(Some(q), s);
        }
        self.drain(q);
        true
    }

    /// Every parked submission is replayed now in submission order, with its waits passed.
    fn force_all(self, why: u32) {
        if !self.with(|sc| !sc.force && sc.parked()) {
            return;
        }
        self.with(|sc| {
            if let Some(n) = sc.n_force.get_mut(why as usize) {
                *n += 1;
            }
            sc.force_why = why;
        });
        self.note(PN_QUEUE_NOTE_FORCED, None);
        self.with(|sc| sc.force = true);
        while let Some(q) = self.first_parked() {
            let Some(s) = self.pop(q) else { break };
            self.run_one(Some(q), s);
        }
        self.with(|sc| sc.force = false);
    }

    /// The queue whose first submission the game made first.
    fn first_parked(self) -> Option<usize> {
        self.with(|sc| {
            let heads = sc.queues().iter().enumerate();
            heads
                .filter_map(|(i, q)| Some((Sub(NonNull::new(q.head)?).with(|s| s.seq), i)))
                .min()
                .map(|(_, i)| i)
        })
    }
}

/// Takes a submission, or a queue-level wait, in the order the game made them: replays it now, or keeps it behind its
/// queue's park. `release` gives it back.
///
/// # Safety
///
/// `sched` must be null or point to a `PnQueueSched` that only the calling thread uses, with valid callbacks, and not be
/// inside one of them; `sub` must be null or a submission no list holds, alive until `release`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_submit(sched: *mut PnQueueSched, sub: *mut PnQueueSub) {
    // SAFETY: the caller's contract above.
    if let (Some(sc), Some(s)) = (unsafe { Sched::new(sched) }, NonNull::new(sub)) {
        sc.submit(Sub(s));
    }
}

/// Parked queues whose wait holds now go on, and a park past `park_ns` is released with its wait passed. Returns how
/// many went on.
///
/// # Safety
///
/// As for `sched` of [`pn_sched_queue_submit`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_poll(sched: *mut PnQueueSched) -> u32 {
    // SAFETY: the caller's contract above.
    unsafe { Sched::new(sched) }.map_or(0, Sched::poll)
}

/// Every parked submission is replayed now in submission order, with its waits passed. `why`: `PN_QUEUE_WHY_*`.
///
/// # Safety
///
/// As for `sched` of [`pn_sched_queue_submit`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_force_all(sched: *mut PnQueueSched, why: u32) {
    // SAFETY: the caller's contract above.
    if let Some(sc) = unsafe { Sched::new(sched) } {
        sc.force_all(why);
    }
}

/// A commit of `fence` (`last`: its submission's last part, else the part before a wait). Returns the timeline value its
/// submit signals, 0 for none yet.
///
/// # Safety
///
/// `sched` must be null or point to a `PnQueueSched` that only the calling thread uses, with valid callbacks. It may be
/// called inside `run`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_commit(
    sched: *mut PnQueueSched,
    fence: u64,
    last: bool,
) -> u64 {
    // SAFETY: the caller's contract above.
    unsafe { Sched::new(sched) }.map_or(0, |sc| sc.commit(fence, last))
}

/// Whether the event wait the replay reached holds; false parks the submission there.
///
/// # Safety
///
/// As for [`pn_sched_queue_commit`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_wait_event(
    sched: *mut PnQueueSched,
    word: usize,
    mode: u32,
    value: u32,
) -> bool {
    // SAFETY: the caller's contract above.
    unsafe { Sched::new(sched) }.is_none_or(|sc| sc.wait_event(word, mode, value))
}

/// Whether the wait for `fence` the replay reached holds; false parks the submission there.
///
/// # Safety
///
/// As for [`pn_sched_queue_commit`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_wait_fence(sched: *mut PnQueueSched, fence: u64) -> bool {
    // SAFETY: the caller's contract above.
    unsafe { Sched::new(sched) }.is_none_or(|sc| sc.wait_fence(fence))
}

/// The replay reached a signal of the event at `word`: mode 1 adds `value`, any other writes it.
///
/// # Safety
///
/// As for [`pn_sched_queue_commit`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_signal(
    sched: *mut PnQueueSched,
    word: usize,
    mode: u32,
    value: u32,
) {
    // SAFETY: the caller's contract above.
    if let Some(sc) = unsafe { Sched::new(sched) } {
        sc.signal(word, mode, value);
    }
}

/// The value a wait on `word` sees now.
///
/// # Safety
///
/// As for [`pn_sched_queue_commit`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_value(sched: *mut PnQueueSched, word: usize) -> u32 {
    // SAFETY: the caller's contract above.
    unsafe { Sched::new(sched) }.map_or(0, |sc| sc.value(word))
}

/// Whether a queue is parked.
///
/// # Safety
///
/// `sched` must be null or point to a `PnQueueSched` that no other thread writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_parked(sched: *const PnQueueSched) -> bool {
    // SAFETY: the caller's contract above.
    unsafe { sched.as_ref() }.is_some_and(PnQueueSched::parked)
}

/// The lowest fence a park holds back, `UINT64_MAX` for none.
///
/// # Safety
///
/// As for [`pn_sched_queue_commit`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_park_min(sched: *mut PnQueueSched) -> u64 {
    // SAFETY: the caller's contract above.
    unsafe { Sched::new(sched) }.map_or(u64::MAX, Sched::park_min)
}

/// [`PnQueueSched::cpu_event`] for C.
///
/// # Safety
///
/// `sched` must be null or point to a `PnQueueSched` that no other thread writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_cpu_event(sched: *const PnQueueSched, word: usize) -> bool {
    // SAFETY: the caller's contract above.
    unsafe { sched.as_ref() }.is_some_and(|sc| sc.cpu_event(word))
}

/// [`PnQueueSched::gate_ban`] for C.
///
/// # Safety
///
/// As for [`pn_sched_queue_commit`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_gate_ban(sched: *mut PnQueueSched, word: usize) {
    // SAFETY: the caller's contract above.
    if let Some(sc) = unsafe { Sched::new(sched) } {
        sc.with(|sc| sc.gate_ban(word));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Clone, Copy)]
    enum Op {
        Draw(u32),
        Signal(usize, u32),
        Wait(usize, u32),
    }

    /// The scheduler with a stand-in replay: `sub` is the first field, as in C's submissions.
    #[repr(C)]
    struct TestSub {
        sub: PnQueueSub,
        ops: Vec<Op>,
        at: usize,
    }

    struct World {
        sched: *mut PnQueueSched,
        memory: HashMap<usize, u32>,
        order: Vec<u32>,
        notes: Vec<i32>,
        done: u64,
        now: u64,
        fence: u64,
        timeouts: u32,
        gates: u32,
        freed: u64,
        made: u64,
    }

    unsafe extern "C" fn run(ctx: *mut c_void, sub: *mut PnQueueSub) -> bool {
        let (w, s) = (ctx.cast::<World>(), sub.cast::<TestSub>());
        // SAFETY: the test's world and submission; no reference lives across a call into the scheduler.
        unsafe {
            let (sched, fence) = ((*w).sched, (*sub).fence);
            loop {
                let ops = &(*s).ops;
                let Some(&op) = ops.get((*s).at) else { break };
                (*s).at += 1;
                match op {
                    Op::Draw(id) => (*w).order.push(id),
                    Op::Signal(word, v) => pn_sched_queue_signal(sched, word, 0, v),
                    Op::Wait(word, v) => {
                        if !pn_sched_queue_wait_event(sched, word, 1, v) {
                            pn_sched_queue_commit(sched, fence, false);
                            return true;
                        }
                    }
                }
            }
            pn_sched_queue_commit(sched, fence, true);
        }
        false
    }
    unsafe extern "C" fn release(ctx: *mut c_void, sub: *mut PnQueueSub) {
        // SAFETY: made by `World::submit`, given back once.
        unsafe {
            (*ctx.cast::<World>()).freed += 1;
            drop(Box::from_raw(sub.cast::<TestSub>()));
        }
    }
    unsafe extern "C" fn read(ctx: *mut c_void, word: usize) -> u32 {
        // SAFETY: the test's world.
        let memory = unsafe { &(*ctx.cast::<World>()).memory };
        memory.get(&word).copied().unwrap_or(0)
    }
    unsafe extern "C" fn done(ctx: *mut c_void) -> u64 {
        // SAFETY: the test's world.
        unsafe { (*ctx.cast::<World>()).done }
    }
    unsafe extern "C" fn now(ctx: *mut c_void) -> u64 {
        // SAFETY: the test's world.
        unsafe { (*ctx.cast::<World>()).now }
    }
    unsafe extern "C" fn timeout(ctx: *mut c_void, _: *const PnQueueSub) {
        // SAFETY: the test's world.
        unsafe { (*ctx.cast::<World>()).timeouts += 1 }
    }
    unsafe extern "C" fn note(ctx: *mut c_void, what: i32, _: *const PnQueueSub) {
        // SAFETY: the test's world.
        unsafe { (*ctx.cast::<World>()).notes.push(what) }
    }
    unsafe extern "C" fn gate(
        ctx: *mut c_void,
        _: *mut PnQueueSub,
        _: usize,
        _: u32,
        _: u32,
    ) -> bool {
        // SAFETY: the test's world.
        unsafe { (*ctx.cast::<World>()).gates += 1 };
        true
    }

    /// A world on the heap that the callbacks reach through one raw pointer.
    struct Test(*mut World);

    impl Test {
        fn new() -> Self {
            // SAFETY: all zeroes is a new scheduler: null pointers, no callbacks, numbers.
            let mut sched: Box<PnQueueSched> = Box::new(unsafe { std::mem::zeroed() });
            sched.run = Some(run);
            sched.release = Some(release);
            sched.read = Some(read);
            sched.done = Some(done);
            sched.now = Some(now);
            sched.timeout = Some(timeout);
            sched.note = Some(note);
            sched.gate = Some(gate);
            sched.park_ns = 1000;
            let world = Box::into_raw(Box::new(World {
                sched: ptr::null_mut(),
                memory: HashMap::new(),
                order: Vec::new(),
                notes: Vec::new(),
                done: 0,
                now: 0,
                fence: 0,
                timeouts: 0,
                gates: 0,
                freed: 0,
                made: 0,
            }));
            sched.ctx = world.cast();
            // SAFETY: just made.
            unsafe { (*world).sched = Box::into_raw(sched) };
            Self(world)
        }

        fn world(&mut self) -> &mut World {
            // SAFETY: alive until `drop`, and no callback runs while this is borrowed.
            unsafe { &mut *self.0 }
        }

        fn sched(&mut self) -> &mut PnQueueSched {
            // SAFETY: as in `world`.
            unsafe { &mut *(*self.0).sched }
        }

        /// A queue-level wait, with no commands.
        fn submit_wait(&mut self, serial: u64, fence: u64) {
            // SAFETY: all zeroes is a new submission.
            let mut sub: PnQueueSub = unsafe { std::mem::zeroed() };
            sub.serial = serial;
            sub.wait_fence = fence;
            self.hand_over(sub, &[]);
        }

        fn hand_over(&mut self, sub: PnQueueSub, ops: &[Op]) {
            self.world().made += 1;
            let s = Box::into_raw(Box::new(TestSub {
                sub,
                ops: ops.to_vec(),
                at: 0,
            }));
            let sched = self.world().sched;
            // SAFETY: a new submission, given back by `release`.
            unsafe { pn_sched_queue_submit(sched, s.cast()) };
        }

        fn submit(&mut self, serial: u64, whole: Option<(usize, u32)>, ops: &[Op]) {
            self.world().fence += 1;
            let fence = self.world().fence;
            // SAFETY: all zeroes is a new submission.
            let mut sub: PnQueueSub = unsafe { std::mem::zeroed() };
            sub.serial = serial;
            sub.fence = fence;
            if let Some((word, value)) = whole {
                sub.w0kind = PN_QUEUE_WAIT_EVENT;
                (sub.w0word, sub.w0mode, sub.w0value) = (word, 1, value);
            }
            self.hand_over(sub, ops);
        }

        fn poll(&mut self) -> u32 {
            let sched = self.world().sched;
            // SAFETY: the test's scheduler.
            unsafe { pn_sched_queue_poll(sched) }
        }

        fn force(&mut self, why: u32) {
            let sched = self.world().sched;
            // SAFETY: the test's scheduler.
            unsafe { pn_sched_queue_force_all(sched, why) }
        }
    }

    impl Drop for Test {
        fn drop(&mut self) {
            self.force(PN_QUEUE_WHY_PRESENT);
            self.sched().events.free();
            let (freed, made) = (self.world().freed, self.world().made);
            assert_eq!(freed, made, "each given back");
            // SAFETY: both made by `new`; nothing uses them after this.
            unsafe {
                drop(Box::from_raw((*self.0).sched));
                drop(Box::from_raw(self.0));
            }
        }
    }

    use Op::{Draw, Signal, Wait};
    const A: usize = 0x1000;

    #[test]
    fn the_predicates_wrap() {
        let equal = |cur, target| wait_holds(cur, 0, target);
        assert!(equal(5, 5) && !equal(6, 5) && !equal(4, 5));
        let reached = |cur, target| wait_holds(cur, 1, target);
        assert!(reached(5, 5) && reached(6, 5) && !reached(4, 5));
        assert!(reached(1, u32::MAX) && !reached(u32::MAX, 1), "it wraps");
        assert!(
            reached(0x7fff_ffff, 0) && !reached(0x8000_0000, 0),
            "half the range"
        );
    }

    #[test]
    fn a_parked_queue_goes_on_after_its_producer() {
        let mut t = Test::new();
        t.submit(5, None, &[Draw(50), Wait(A, 1), Draw(51)]);
        t.submit(5, None, &[Draw(52)]);
        t.submit(1, None, &[Draw(10), Signal(A, 1)]);
        assert_eq!(t.world().order, [50, 10]);
        assert_eq!(t.poll(), 1);
        assert_eq!(t.world().order, [50, 10, 51, 52]);
        assert_eq!(
            t.world().notes,
            [PN_QUEUE_NOTE_PARKED, PN_QUEUE_NOTE_RELEASED]
        );
        assert_eq!((t.sched().fences.sig, t.sched().n_release), (3, 1));
    }

    #[test]
    fn a_wait_for_a_parked_fence_parks_too() {
        let mut t = Test::new();
        t.submit(5, None, &[Wait(A, 1), Draw(50)]);
        t.submit_wait(7, 1);
        t.submit(7, None, &[Draw(70)]);
        assert!(t.world().order.is_empty());
        assert_eq!((t.sched().n_park, t.sched().fences.sig), (2, 0));
        t.world().memory.insert(A, 1);
        assert_eq!(t.poll(), 2);
        assert_eq!(t.world().order, [50, 70]);
        t.submit_wait(7, 0);
        assert!(!t.sched().parked(), "never fenced: it passes");
    }

    #[test]
    fn a_first_wait_parks_the_submission_whole() {
        let mut t = Test::new();
        t.submit(5, Some((A, 1)), &[Draw(50), Wait(A, 1), Draw(51)]);
        assert!(t.world().order.is_empty());
        assert_eq!((t.sched().n_whole, t.sched().fences.ndeferred), (1, 0));
        t.world().memory.insert(A, 1);
        t.poll();
        assert_eq!(t.world().order, [50, 51]);
    }

    #[test]
    fn a_release_replays_in_submission_order() {
        let mut t = Test::new();
        t.submit(5, None, &[Wait(A, 1), Draw(51)]);
        t.submit(6, None, &[Wait(A, 1), Draw(61)]);
        t.submit(5, None, &[Wait(A, 2), Draw(52)]);
        t.force(PN_QUEUE_WHY_PRESENT);
        assert_eq!(t.world().order, [51, 61, 52]);
        assert_eq!(t.sched().n_force[PN_QUEUE_WHY_PRESENT as usize], 1);
        t.force(PN_QUEUE_WHY_PRESENT);
        assert_eq!(t.sched().n_force[PN_QUEUE_WHY_PRESENT as usize], 1);
    }

    #[test]
    fn a_park_past_its_time_is_released() {
        let mut t = Test::new();
        t.submit(5, None, &[Wait(A, 1), Draw(1), Wait(A, 2), Draw(2)]);
        t.world().now = 1000;
        assert_eq!(t.poll(), 0);
        t.world().now = 1001;
        assert_eq!(t.poll(), 1);
        assert_eq!((t.world().order.len(), t.world().timeouts), (2, 1));
    }

    #[test]
    fn too_many_commits_or_submissions_release_every_park() {
        let mut t = Test::new();
        t.submit(5, None, &[Wait(A, 1)]);
        for _ in 0..PN_QUEUE_DEFER_MAX {
            t.submit(1, None, &[Draw(1)]);
        }
        assert_eq!(t.sched().n_force[PN_QUEUE_WHY_SLOTS as usize], 1);
        t.submit(5, None, &[Wait(A, 1)]);
        for _ in 0..PN_QUEUE_BACKLOG_MAX {
            t.submit(5, None, &[]);
        }
        assert_eq!(t.sched().n_force[PN_QUEUE_WHY_BACKLOG as usize], 1);
    }

    #[test]
    fn more_queues_than_places_release_every_park() {
        let mut t = Test::new();
        for serial in 1..=PN_QUEUE_COUNT as u64 {
            t.submit(serial, None, &[Wait(A, 1), Draw(serial as u32)]);
        }
        assert!(t.world().order.is_empty());
        t.submit(99, None, &[Draw(99)]);
        assert_eq!(t.world().order.len(), PN_QUEUE_COUNT + 1);
        assert_eq!(t.world().order.last(), Some(&99));
    }

    #[test]
    fn a_word_memory_releases_twice_is_gated() {
        let mut t = Test::new();
        for value in 1..=2 {
            t.submit(1, None, &[Wait(A, value), Draw(value)]);
            t.world().memory.insert(A, value);
            assert_eq!(t.poll(), 1);
        }
        assert!(t.sched().cpu_event(A));
        t.submit(1, Some((A, 3)), &[Wait(A, 3), Draw(3)]);
        assert_eq!((t.world().order.len(), t.world().gates), (3, 1));
        assert_eq!(t.sched().n_gate, 1, "asked once for both");
        t.sched().gate_ban(A);
        t.submit(1, None, &[Wait(A, 4), Draw(4)]);
        assert!(t.sched().parked(), "banned: it parks");
    }

    #[test]
    fn a_word_the_replay_signals_is_not_learned() {
        let mut t = Test::new();
        for value in 1..=3 {
            t.submit(5, None, &[Wait(A, value)]);
            t.submit(1, None, &[Signal(A, value)]);
            assert_eq!(t.poll(), 1);
            t.world().done = t.world().fence;
            t.world().memory.insert(A, value);
        }
        assert!(!t.sched().cpu_event(A));
    }
}
