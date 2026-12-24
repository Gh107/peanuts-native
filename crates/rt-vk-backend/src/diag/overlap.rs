// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_NVN_OVERLAP_STATS=<frames>`: what `nvnSyncWait` could save if it returned before the GPU is done.
//!
//! A wait could end as soon as its submission is on the queue if the game cannot tell the difference: the GPU writes
//! nothing the game reads, and the guest memory it reads in place can be protected or copied. A submission for which that
//! does not hold is a barrier, and a wait has to go on until the newest barrier up to its fence is done. This counts how
//! often that happens and why, what a frame's submissions read in place, and how much of the game's waiting is left after
//! the last barrier. It changes no wait and nothing that is recorded.
//!
//! What a frame ends with that could run on after the game went on is worked out by [`super::tail`].
//!
//! The replay thread notes what it records; the completion thread notes when a fence is done, the game's threads when
//! they waited.

use super::tail::Tail;
use super::{PN_VKB_DIAG_OVERLAP, PN_VKB_RES_WRITE, PnVkbDiagHost, PnVkbRes, with};
use rt_config::PN_DBG_GPUPROF;
use std::ffi::c_int;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Instant;

/// Classes of [`pn_vkb_overlap_read`], in the order of [`CLASSES`]: a uniform buffer.
pub const PN_VKB_READ_UNIFORM: u32 = 0;
/// A storage buffer; the statistics get it from [`super::pn_vkb_diag_binding`].
pub const PN_VKB_READ_STORAGE: u32 = 1;
pub(super) const STORAGE: u32 = PN_VKB_READ_STORAGE;
/// A vertex stream.
pub const PN_VKB_READ_VERTEX: u32 = 2;
/// An index buffer.
pub const PN_VKB_READ_INDEX: u32 = 3;
/// The arguments of an indirect draw or dispatch.
pub const PN_VKB_READ_INDIRECT: u32 = 4;
/// A texel buffer over guest memory.
pub const PN_VKB_READ_TEXEL: u32 = 5;
/// The source of a copy.
pub const PN_VKB_READ_COPY: u32 = 6;
/// A texel buffer over guest memory that the shader may store into.
pub const PN_VKB_READ_TEXEL_RW: u32 = 7;
/// No read in place: the bytes of a uniform buffer bound as a copy.
pub const PN_VKB_READ_UNIFORM_COPY: u32 = 8;
/// A storage buffer the shader may store into, for [`crate::tail::pn_vkb_tail_bind`].
pub const PN_VKB_READ_STORAGE_RW: u32 = 9;
pub(crate) const CLASSES: [&str; 7] = [
    "uniform",
    "storage (bounded)",
    "vertex",
    "index",
    "indirect",
    "texel",
    "copy source",
];

const EVENT: u32 = 1;
const TIMESTAMP: u32 = 1 << 1;
const REPORT: u32 = 1 << 2;
const WRITE: u32 = 1 << 3;
const STORAGE_BOUNDED: u32 = 1 << 4;
const STORAGE_UNBOUNDED: u32 = 1 << 5;
/// [`pn_vkb_overlap_mark`]: a shader reads guest memory through addresses it computes.
pub const PN_VKB_BARRIER_GMEM: u32 = 1 << 6;
const INDIRECT: u32 = 1 << 7;
/// [`pn_vkb_overlap_mark`]: a mesh draw made with compute passes.
pub const PN_VKB_BARRIER_MESH: u32 = 1 << 8;
const TEXEL: u32 = 1 << 9;
const VIRTUAL: u32 = 1 << 10;
/// [`pn_vkb_overlap_mark`]: the GPU, or the replay, waits for an event or another queue.
pub const PN_VKB_BARRIER_GATE: u32 = 1 << 11;
const SHADOW: u32 = 1 << 12;
/// Reads of memory whose place or size is not known when they are recorded: no copy can take its place.
const NOT_COPIED: u32 = STORAGE_UNBOUNDED | PN_VKB_BARRIER_GMEM | PN_VKB_BARRIER_MESH;
/// Why a submission is a barrier, by bit.
const REASONS: [&str; 13] = [
    "events",
    "timestamps",
    "reports",
    "GPU writes",
    "storage reads, bounded",
    "storage reads, unbounded",
    "global memory",
    "indirect",
    "mesh through compute",
    "texel buffers",
    "virtual pools",
    "gates and parks",
    "shadow pool",
];

/// [`PnVkbEffect::type`]: `NVN_COUNTER_TYPE_TIMESTAMP` and `NVN_COUNTER_TYPE_TIMESTAMP_TOP`.
pub const PN_VKB_TIMESTAMP: u32 = 0;
pub const PN_VKB_TIMESTAMP_TOP: u32 = 0x10;

/// What the CPU does for a submission once the GPU has done it (`pop` in `vka_exec.c`, which lists the kinds).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbEffect {
    pub kind: i32,
    pub mode: u32,
    pub v: u32,
    pub r#type: u32,
    pub addr: u64,
    pub q0: u64,
    pub q1: u64,
}

/// `NVN_COUNTER_TYPE_SAMPLES_PASSED`.
const SAMPLES_PASSED: u32 = 1;

impl PnVkbEffect {
    /// What a report of a counter that the replay does not count writes, at `ticks`: 0, and for samples passed 1, so that what
    /// a game culls by them stays visible.
    pub(crate) fn uncounted(&self, ticks: u64) -> [u64; 2] {
        [u64::from(self.r#type == SAMPLES_PASSED), ticks]
    }

    pub(crate) fn is_timestamp(&self) -> bool {
        matches!(self.r#type, PN_VKB_TIMESTAMP | PN_VKB_TIMESTAMP_TOP)
    }

    /// The barrier it makes; the replay's own bookkeeping makes none.
    fn reason(&self) -> u32 {
        match self.kind {
            1 => EVENT,
            2 if self.is_timestamp() => TIMESTAMP,
            2 => REPORT,
            5 if self.addr != 0 => REPORT,
            _ => 0,
        }
    }
}

pub(super) const PAGE: u64 = 4096;
/// Pages of one [`Pages`] slot: a word of bits.
const SPAN: u64 = 64;
/// Slots, a power of two: 2 GiB of whole spans.
const SLOTS: usize = 8192;
/// Slots looked at for a span before its pages are counted as missed.
const PROBES: usize = 32;

#[derive(Clone, Copy, Default)]
struct Slot {
    /// The span's number + 1; 0 = free.
    key: u64,
    pages: [u64; CLASSES.len()],
}

/// Guest pages of one frame by class: those it reads in place, or by pool those it writes. Its size is fixed: what does not fit is counted, not kept.
pub(super) struct Pages {
    slots: Box<[Slot]>,
    pub count: [u64; CLASSES.len()],
    /// Pages of any class, each once.
    all: u64,
    missed: u64,
}

impl Pages {
    pub fn new() -> Self {
        Pages {
            slots: vec![Slot::default(); SLOTS].into(),
            count: [0; CLASSES.len()],
            all: 0,
            missed: 0,
        }
    }

    pub fn add(&mut self, class: u32, addr: u64, len: u64) {
        let class = class as usize;
        if len == 0 || class >= CLASSES.len() {
            return;
        }
        let mut page = addr / PAGE;
        let last = addr.saturating_add(len - 1) / PAGE;
        if (last - page) / SPAN >= SLOTS as u64 {
            self.missed += last - page + 1;
            return;
        }
        while page <= last {
            let span = page / SPAN;
            let end = last.min(span * SPAN + SPAN - 1);
            let bits = (u64::MAX >> (SPAN - 1 - (end - page))) << (page % SPAN);
            if let Some(slot) = self.slot(span) {
                let before = slot.pages.iter().fold(0, |all, p| all | p);
                let new = bits & !slot.pages[class];
                slot.pages[class] |= bits;
                self.count[class] += u64::from(new.count_ones());
                self.all += u64::from((bits & !before).count_ones());
            } else {
                self.missed += u64::from(bits.count_ones());
            }
            page = end + 1;
        }
    }

    fn slot(&mut self, span: u64) -> Option<&mut Slot> {
        let key = span + 1;
        let first = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as usize;
        let i = (0..PROBES)
            .map(|i| (first + i) % SLOTS)
            .find(|i| self.slots[*i].key == key || self.slots[*i].key == 0)?;
        self.slots[i].key = key;
        Some(&mut self.slots[i])
    }

    pub fn clear(&mut self) {
        self.slots.fill(Slot::default());
        self.count = [0; CLASSES.len()];
        (self.all, self.missed) = (0, 0);
    }
}

/// Submissions that are remembered, by fence.
const SUBS: usize = 1024;

#[derive(Clone, Copy, Default)]
struct Sub {
    fence: u64,
    reasons: u32,
    /// When it was handed to the queue and when it was done, in ns; 0 = not yet.
    queued: u64,
    done: u64,
    waited: bool,
}

/// The sums since the last report.
#[derive(Default)]
struct Sums {
    subs: u64,
    barriers: u64,
    /// Fences waited for the first time, and waits for a fence no newer than one waited for before.
    waited: u64,
    again: u64,
    /// Waited fences with no barrier since the one before, and those with none but bounded storage reads.
    free: u64,
    free_bounded: u64,
    /// Waited fences by reason, and those with only that one.
    with: [u64; REASONS.len()],
    alone: [u64; REASONS.len()],
    blocked: u64,
    /// The part of `blocked` after the last barrier was done, and the same if bounded storage reads were none.
    late: u64,
    late_bounded: u64,
    /// From the queue to done, over `timed` waited fences.
    gpu: u64,
    timed: u64,
    pages: [u64; CLASSES.len()],
    all: u64,
    missed: u64,
    copied: u64,
}

struct State {
    /// The first frame of the report, and the one being replayed.
    first: u64,
    frame: u64,
    pages: Pages,
    subs: Box<[Sub]>,
    /// The reasons of the submission being recorded, until its fence is known.
    open: u32,
    /// The fence it is being committed with.
    committing: Option<u64>,
    /// The newest fence the game has waited for.
    waited: u64,
    sums: Sums,
    tail: Tail,
}

#[derive(Default)]
pub(super) struct Overlap(Option<Box<State>>);

impl Overlap {
    fn begin(&mut self, h: &PnVkbDiagHost) {
        let frames = h.live().map_or(0, |l| l.nvn_overlap_stats.load(Relaxed));
        let frame = h.sub_frame();
        let s = self.0.get_or_insert_with(|| {
            Box::new(State {
                first: frame,
                frame,
                pages: Pages::new(),
                subs: vec![Sub::default(); SUBS].into(),
                open: 0,
                committing: None,
                waited: 0,
                sums: Sums::default(),
                tail: Tail::new(frame),
            })
        });
        (s.open, s.committing) = (0, None);
        s.tail.begin();
        // a parked submission of an earlier frame goes on in the frame that is replayed by now
        if frame > s.frame {
            s.end_frame();
            s.tail.end_frame(frame);
            s.frame = frame;
        }
        if frame.saturating_sub(s.first) >= u64::try_from(frames).unwrap_or(0).max(1) {
            s.report(h);
            s.first = frame;
        }
    }

    pub fn binding(&mut self, h: &PnVkbDiagHost, r: &PnVkbRes, storage: bool) {
        let (Some(s), true) = (&mut self.0, storage) else {
            return;
        };
        // bound to the end of its segment either way (DM_VK_SB_UNBOUNDED): the size is the one the game gave
        s.read(h, STORAGE, r.addr, r.size);
        s.note(if r.size == 0 {
            STORAGE_UNBOUNDED
        } else {
            STORAGE_BOUNDED
        });
        if r.flags & PN_VKB_RES_WRITE != 0 {
            s.note(WRITE);
        }
    }

    /// The submission being recorded gets its fence; what is noted from here on still belongs to it. True: tell when it is done.
    pub fn commit(&mut self, h: &PnVkbDiagHost, fence: u64) -> bool {
        let Some(s) = &mut self.0 else {
            return false;
        };
        let sub = &mut s.subs[fence as usize % SUBS];
        // a submission cut at a wait is committed in parts, all with its one fence
        if sub.fence != fence {
            *sub = Sub {
                fence,
                ..Sub::default()
            };
        }
        s.committing = Some(fence);
        s.note(s.open);
        // SAFETY: a plain query.
        if h.shadow_on.is_some_and(|f| unsafe { f() != 0 }) {
            s.note(SHADOW);
        }
        true
    }

    fn queued(&mut self, fence: u64, now: u64) {
        let Some(s) = &mut self.0 else {
            return;
        };
        s.committing = None;
        s.tail.queued();
        s.sums.subs += 1;
        if let Some(sub) = s.sub(fence) {
            sub.queued = now;
            let barrier = sub.reasons != 0;
            s.sums.barriers += u64::from(barrier);
        }
    }

    pub fn done(&mut self, fence: u64, now: u64) {
        if let Some(s) = &mut self.0
            && let Some(sub) = s.sub(fence)
            && sub.done == 0
        {
            sub.done = now;
            s.time(fence);
        }
    }

    /// A game's thread waited `blocked` ns for `fence`, until `now`; `ok`: it is done.
    fn wait(&mut self, fence: u64, blocked: u64, ok: bool, now: u64) {
        let Some(s) = &mut self.0 else {
            return;
        };
        let from = now.saturating_sub(blocked);
        s.sums.blocked += blocked;
        s.sums.late += s.after_barriers(fence, 0, from, now);
        s.sums.late_bounded += s.after_barriers(fence, STORAGE_BOUNDED, from, now);
        if !ok {
            return;
        }
        if fence <= s.waited {
            s.sums.again += 1;
            return;
        }
        let since = s.waited.max(fence.saturating_sub(SUBS as u64)) + 1;
        s.waited = fence;
        let reasons = (since..=fence)
            .filter_map(|f| s.sub(f).map(|sub| sub.reasons))
            .reduce(|all, r| all | r);
        // none of them known: committed before the switch went on
        let Some(reasons) = reasons else {
            return;
        };
        s.sums.waited += 1;
        s.sums.free += u64::from(reasons == 0);
        s.sums.free_bounded += u64::from(reasons & !STORAGE_BOUNDED == 0);
        for i in 0..REASONS.len() {
            s.sums.with[i] += u64::from(reasons & 1 << i != 0);
            s.sums.alone[i] += u64::from(reasons == 1 << i);
        }
        if let Some(sub) = s.sub(fence) {
            sub.waited = true;
        }
        s.time(fence);
    }
}

impl State {
    fn sub(&mut self, fence: u64) -> Option<&mut Sub> {
        let sub = &mut self.subs[fence as usize % SUBS];
        (fence != 0 && sub.fence == fence).then_some(sub)
    }

    fn note(&mut self, reasons: u32) {
        match self.committing.and_then(|f| self.sub(f)) {
            Some(sub) => sub.reasons |= reasons,
            None => self.open |= reasons,
        }
        if reasons & NOT_COPIED != 0 {
            self.tail.fixed();
        }
    }

    fn read(&mut self, h: &PnVkbDiagHost, class: u32, addr: u64, len: u64) {
        self.pages.add(class, addr, len);
        self.tail.read(class, addr, len);
        self.place(h, addr);
    }

    fn write(&mut self, h: &PnVkbDiagHost, addr: u64, len: u64) {
        if len == 0 {
            return;
        }
        self.note(WRITE);
        self.tail.write(h, addr, len);
        self.place(h, addr);
    }

    /// Memory of a virtual pool can be given other pages behind the same address, whatever protects those it has now.
    fn place(&mut self, h: &PnVkbDiagHost, addr: u64) {
        let mut physical = 0;
        // SAFETY: `physical` is writable; the host looks the address up.
        if h.sparse_run
            .is_some_and(|f| unsafe { f(addr, 1, &mut physical) != 0 })
        {
            self.note(VIRTUAL);
        }
    }

    /// The time in `from..to` after `fence` was on the queue and the newest barrier up to it was done. `ignored`: reasons
    /// that count as none.
    fn after_barriers(&mut self, fence: u64, ignored: u32, from: u64, to: u64) -> u64 {
        let Some(queued) = self.sub(fence).map(|s| s.queued).filter(|q| *q != 0) else {
            return 0;
        };
        let first = fence.saturating_sub(SUBS as u64 - 1);
        let barrier = (first..=fence)
            .rev()
            .filter_map(|f| self.sub(f).copied())
            .find(|s| s.reasons & !ignored != 0);
        let release = match barrier {
            // the wait's own fence: nothing is left once it is done
            Some(b) if b.done == 0 || b.fence == fence => return 0,
            Some(b) => queued.max(b.done),
            None => queued,
        };
        to.saturating_sub(release.max(from))
    }

    /// The GPU time of a waited fence, once it is both waited for and done.
    fn time(&mut self, fence: u64) {
        let Some(sub) = self.sub(fence).copied() else {
            return;
        };
        if sub.waited && sub.done != 0 && sub.queued != 0 {
            self.sums.gpu += sub.done.saturating_sub(sub.queued);
            self.sums.timed += 1;
        }
    }

    fn end_frame(&mut self) {
        for (sum, n) in self.sums.pages.iter_mut().zip(self.pages.count) {
            *sum += n;
        }
        self.sums.all += self.pages.all;
        self.sums.missed += self.pages.missed;
        self.pages.clear();
    }

    fn report(&mut self, h: &PnVkbDiagHost) {
        let s = std::mem::take(&mut self.sums);
        let frames = self.frame - self.first;
        let a_frame = |n: u64| n as f64 / frames as f64;
        let ms = |ns: u64| a_frame(ns) / 1e6;
        let mb = |pages: u64| a_frame(pages * PAGE) / 1e6;
        let share = |n: u64| 100.0 * n as f64 / s.waited.max(1) as f64;
        let mut reasons: Vec<String> = Vec::new();
        for (i, name) in REASONS.iter().enumerate().filter(|(i, _)| s.with[*i] != 0) {
            let (with, alone) = (a_frame(s.with[i]), a_frame(s.alone[i]));
            reasons.push(format!("{name} {with:.2} ({alone:.2})"));
        }
        if reasons.is_empty() {
            reasons.push("none".into());
        }
        h.log(format!(
            "overlap up to frame {}, a frame over {frames}: {:.1} submissions, {:.1} with a barrier; {:.2} fences waited for ({:.2} waits for an older one), done {:.2} ms after they are queued; the game waits {:.2} ms, {:.2} ms of it after the last barrier ({:.2} ms if bounded storage reads were none); {:.0}% of the fences with no barrier since the one before ({:.0}%); with a barrier (with only that one): {}",
            self.frame,
            a_frame(s.subs),
            a_frame(s.barriers),
            a_frame(s.waited),
            a_frame(s.again),
            s.gpu as f64 / s.timed.max(1) as f64 / 1e6,
            ms(s.blocked),
            ms(s.late),
            ms(s.late_bounded),
            share(s.free),
            share(s.free_bounded),
            reasons.join(", ")
        ));
        let classes: Vec<String> = CLASSES
            .iter()
            .zip(s.pages)
            .map(|(name, pages)| format!("{name} {:.2}", mb(pages)))
            .collect();
        let reads = format!(
            "read in place {:.2} MB of pages ({}; {:.0} pages not counted), uniforms copied {:.2} MB",
            mb(s.all),
            classes.join(", "),
            a_frame(s.missed),
            a_frame(s.copied) / 1e6
        );
        for line in self.tail.lines(self.frame, frames, &reads) {
            h.log(line);
        }
    }
}

/// Nanoseconds on one clock for every thread; never 0.
pub(super) fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let ns = START.get_or_init(Instant::now).elapsed().as_nanos();
    u64::try_from(ns).unwrap_or(u64::MAX).max(1)
}

static ON: AtomicBool = AtomicBool::new(false);

/// A shorter wait of the game's, in ns, is none: the fence was done.
const BLOCKED: u64 = 100_000;

/// A submission begins with these diagnostics on.
pub(super) fn begin(mask: u32) {
    if mask & PN_VKB_DIAG_OVERLAP != 0 {
        ON.store(true, Relaxed);
        with(|h, d| d.overlap.begin(h));
    } else if ON.load(Relaxed) {
        ON.store(false, Relaxed);
        with(|_, d| d.overlap = Overlap::default());
    }
}

/// The GPU will read `len` bytes at `addr` in place (`PN_VKB_READ_*`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_overlap_read(class: u32, addr: u64, len: u64) {
    crate::tail::read(class, addr, len);
    if !ON.load(Relaxed) {
        return;
    }
    with(|h, d| {
        let Some(s) = &mut d.overlap.0 else {
            return;
        };
        let class = match class {
            PN_VKB_READ_UNIFORM_COPY => {
                s.sums.copied += len;
                return;
            }
            PN_VKB_READ_TEXEL_RW => {
                s.write(h, addr, len);
                PN_VKB_READ_TEXEL
            }
            c => c,
        };
        s.read(h, class, addr, len);
        match class {
            PN_VKB_READ_INDIRECT => s.note(INDIRECT),
            PN_VKB_READ_TEXEL => s.note(TEXEL),
            _ => {}
        }
    });
}

/// An indirect draw: its arguments are at `args`, or `draws` of them `stride` bytes apart with their number at `count`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_overlap_args(args: u64, count: u64, draws: u32, stride: u32) {
    pn_vkb_overlap_read(PN_VKB_READ_INDIRECT, args, args_len(draws, stride));
    if draws != 0 {
        pn_vkb_overlap_read(PN_VKB_READ_INDIRECT, count, 4);
    }
}

/// The bytes of `draws` records (0: one that is no list), each at most an indexed draw's five words.
fn args_len(draws: u32, stride: u32) -> u64 {
    u64::from(draws.saturating_sub(1)) * u64::from(stride) + 20
}

/// The GPU will write `len` bytes of guest memory at `addr`, or up to as many.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_overlap_write(addr: u64, len: u64) {
    crate::tail::write(addr, len);
    if !ON.load(Relaxed) {
        return;
    }
    with(|h, d| {
        if let Some(s) = &mut d.overlap.0 {
            s.write(h, addr, len);
        }
    });
}

/// The replay begins an operation (`PN_VKB_OP_*`): what it reads and writes from here on belongs to it.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_overlap_op(kind: u32) {
    crate::tail::op(Some(kind));
    if !ON.load(Relaxed) {
        return;
    }
    with(|_, d| {
        if let Some(s) = &mut d.overlap.0 {
            s.tail.op(kind);
        }
    });
}

/// The replay hands the frame's picture to the present.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_overlap_present() {
    with(|_, d| {
        if let Some(s) = &mut d.overlap.0 {
            s.tail.present();
        }
    });
}

/// The replay runs a record with op `op` of a command list; a pass that has to end before it has ended.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_overlap_record(op: u32) {
    crate::tail::op(None);
    if !ON.load(Relaxed) {
        return;
    }
    with(|h, d| {
        if let Some(s) = &mut d.overlap.0 {
            s.tail.record(op, h);
        }
    });
}

/// The frames to time from `frame` on, a submission of which begins; 0 = none. Not while `DM_VK_GPUPROF` times its own.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_overlap_span(frame: u64) -> u32 {
    let own = |h: &PnVkbDiagHost| {
        let live = h.live()?;
        Some(live.debug_flags.load(Relaxed) & PN_DBG_GPUPROF != 0)
    };
    if super::host().and_then(own) != Some(false) {
        return 0;
    }
    let frames = with(|h, d| {
        let every = u64::try_from(h.live()?.nvn_overlap_stats.load(Relaxed)).ok()?;
        Some(d.overlap.0.as_mut()?.tail.span(frame, every))
    });
    frames.unwrap_or(0).max(crate::tail::span(frame))
}

/// Timestamp `index` of the timed frames is written: 0 after a barrier, 1 where a submission begins, 2 where a part of one
/// does, 3 at its end.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_overlap_stamp(index: u32, kind: u32) {
    crate::tail::stamp(index, kind);
    with(|h, d| {
        if let Some(s) = &mut d.overlap.0 {
            s.tail.stamp(index as usize, kind, h.sub_frame());
        }
    });
}

/// The timed frames are done: their `count` timestamps, in ticks of `ns_per_tick`.
///
/// # Safety
///
/// `times` is null or holds `count` values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_overlap_times(times: *const u64, count: usize, ns_per_tick: f64) {
    if times.is_null() {
        return;
    }
    // SAFETY: as documented.
    let times = unsafe { std::slice::from_raw_parts(times, count) };
    crate::tail::timed(times, ns_per_tick);
    with(|_, d| {
        if let Some(s) = &mut d.overlap.0 {
            s.tail.times(times, ns_per_tick);
        }
    });
}

/// The dispatch named last is recorded. Asked for every dispatch, so it costs one load while the statistics are off.
pub(super) fn dispatched() {
    if ON.load(Relaxed) {
        with(|_, d| {
            if let Some(s) = &mut d.overlap.0 {
                s.tail.dispatched();
            }
        });
    }
}

/// The GPU times of a finished submission's reports.
pub(super) fn report_times(effects: &[PnVkbEffect], times: &[u64]) {
    if ON.load(Relaxed) {
        with(|_, d| {
            if let Some(s) = &mut d.overlap.0 {
                s.tail.report_times(effects, times);
            }
        });
    }
}

/// The submission being recorded is a barrier for `reasons` (`PN_VKB_BARRIER_*`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_overlap_mark(reasons: u32) {
    crate::tail::mark(reasons);
    if !ON.load(Relaxed) {
        return;
    }
    with(|_, d| {
        if let Some(s) = &mut d.overlap.0 {
            s.note(reasons);
        }
    });
}

/// The CPU will do `e` once the GPU has done the submission being recorded.
///
/// # Safety
///
/// `e` is null or points to the effect.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_overlap_effect(e: *const PnVkbEffect) {
    // SAFETY: as documented.
    let Some(e) = (unsafe { e.as_ref() }) else {
        return;
    };
    crate::tail::effect(e);
    if !ON.load(Relaxed) {
        return;
    }
    let reason = e.reason();
    with(|h, d| {
        if let Some(s) = &mut d.overlap.0 {
            s.note(reason);
            if reason & (TIMESTAMP | REPORT) != 0 {
                s.tail.report(h, e);
            } else if reason == EVENT {
                s.tail.signal();
            }
        }
    });
}

/// The submission with `fence` has been handed to the queue.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_overlap_queued(fence: u64) {
    let now = now();
    with(|_, d| d.overlap.queued(fence, now));
}

/// The clock [`pn_vkb_overlap_wait`] takes a wait's start from.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_overlap_now() -> u64 {
    now()
}

/// A thread of the game has waited for `fence` since `start`; `done`: 1 = the fence is done, 0 = the wait's time ran out.
/// `early`: such a wait may end at the frame's tail ([`crate::tail`]). Returns `done`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_overlap_wait(fence: u64, start: u64, done: c_int, early: bool) -> c_int {
    let now = now();
    let blocked = now.saturating_sub(start);
    if early
        && blocked > BLOCKED
        && let Some(h) = super::host()
    {
        crate::tail::waited(h.frame());
    }
    if !ON.load(Relaxed) {
        return done;
    }
    with(|_, d| d.overlap.wait(fence, blocked, done != 0, now));
    done
}

#[cfg(test)]
mod tests {
    use super::super::testhost::World;
    use super::*;

    const MS: u64 = 1_000_000;

    /// A replay with the switch on, one report every `frames` frames.
    fn world(frames: i32) -> (World, PnVkbDiagHost) {
        let w = World::new();
        w.live().nvn_overlap_stats.store(frames, Relaxed);
        let h = w.host();
        (w, h)
    }

    fn state(o: &mut Overlap) -> &mut State {
        o.0.as_mut().unwrap()
    }

    /// A submission that is a barrier for `reasons`, on the queue and done at these times (ms).
    fn submit(
        o: &mut Overlap,
        h: &PnVkbDiagHost,
        fence: u64,
        reasons: u32,
        queued: u64,
        done: u64,
    ) {
        o.begin(h);
        state(o).note(reasons);
        assert!(o.commit(h, fence));
        o.queued(fence, queued * MS);
        o.done(fence, done * MS);
    }

    fn buffer(addr: u64, size: u64, flags: u8) -> PnVkbRes {
        PnVkbRes {
            addr,
            size,
            flags,
            ..Default::default()
        }
    }

    #[test]
    fn a_page_counts_once_a_class_and_once_in_all() {
        let mut p = Pages::new();
        p.add(PN_VKB_READ_UNIFORM, 0x1000, 256);
        p.add(PN_VKB_READ_UNIFORM, 0x1F00, 256);
        assert_eq!((p.count[0], p.all), (1, 1), "the same page");
        p.add(PN_VKB_READ_UNIFORM, 0x1FFF, 2);
        assert_eq!((p.count[0], p.all), (2, 2), "a byte of the next one");
        p.add(PN_VKB_READ_VERTEX, 0x1000, 0x3000);
        assert_eq!((p.count[2], p.all), (3, 3), "one page is new");
        // whole spans, from the middle of one to the middle of another
        p.add(PN_VKB_READ_INDEX, 0x10_0000 - 0x1000, 0x10_0000);
        assert_eq!(p.count[3], 256);
        p.add(PN_VKB_READ_INDEX, 0x10_0000, 0x1000);
        p.add(PN_VKB_READ_INDEX, 0x5000, 0);
        p.add(99, 0x5000, 1);
        assert_eq!((p.count[3], p.missed), (256, 0));
        p.clear();
        assert_eq!((p.count, p.all), ([0; 7], 0));
        p.add(PN_VKB_READ_INDEX, 0x10_0000, 0x1000);
        assert_eq!(p.count[3], 1, "new again in the next frame");
    }

    #[test]
    fn pages_that_do_not_fit_are_counted() {
        let mut p = Pages::new();
        p.add(PN_VKB_READ_COPY, 0, u64::MAX);
        assert_eq!((p.all, p.missed), (0, 1 << 52), "larger than the set");
        p.add(PN_VKB_READ_COPY, u64::MAX - 1, 100);
        assert_eq!(p.all, 1, "a range past the end of the address space");
        p.clear();
        let n = 2 * SLOTS as u64;
        for i in 0..n {
            p.add(PN_VKB_READ_COPY, i * SPAN * PAGE, 1);
        }
        assert_eq!(p.all + p.missed, n, "each page is counted one way");
        assert!(p.all <= SLOTS as u64 && p.all > SLOTS as u64 * 9 / 10);
        assert_eq!(p.slots.len(), SLOTS);
    }

    #[test]
    fn each_effect_has_its_reason() {
        let e = |kind, r#type, addr| {
            PnVkbEffect {
                kind,
                r#type,
                addr,
                ..Default::default()
            }
            .reason()
        };
        assert_eq!(e(1, 0, 8), EVENT);
        assert_eq!(e(2, 0, 8), TIMESTAMP);
        assert_eq!(e(2, 0x10, 8), TIMESTAMP);
        assert_eq!(e(2, 2, 8), REPORT);
        assert_eq!(e(5, 1, 8), REPORT, "samples passed");
        assert_eq!(e(5, 0, 0), 0, "queries counted for no report");
        for kind in [0, 3, 4, 6, 7, 8, 9] {
            assert_eq!(e(kind, 0, 8), 0, "{kind}");
        }
    }

    #[test]
    fn a_wait_looks_at_every_submission_since_the_one_before() {
        let (_w, h) = world(100);
        let mut o = Overlap::default();
        submit(&mut o, &h, 1, EVENT, 1, 2);
        submit(&mut o, &h, 2, 0, 3, 4);
        o.wait(2, 0, true, 5 * MS);
        submit(&mut o, &h, 3, 0, 6, 7);
        o.wait(3, 0, true, 8 * MS);
        submit(&mut o, &h, 4, STORAGE_BOUNDED, 9, 10);
        submit(&mut o, &h, 5, 0, 9, 10);
        o.wait(5, 0, true, 11 * MS);
        o.wait(4, 0, true, 12 * MS);
        o.wait(5, 0, true, 12 * MS);
        submit(&mut o, &h, 6, EVENT | WRITE, 13, 14);
        o.wait(6, 0, false, 13 * MS);
        o.wait(6, 0, true, 15 * MS);
        o.wait(9, 0, true, 15 * MS);
        let s = &state(&mut o).sums;
        assert_eq!((s.subs, s.barriers), (6, 3));
        assert_eq!((s.waited, s.again), (4, 2), "fence 9 is not known");
        assert_eq!((s.free, s.free_bounded), (1, 2));
        assert_eq!((s.with[0], s.alone[0]), (2, 1), "events");
        assert_eq!((s.with[3], s.alone[3]), (1, 0), "writes");
        assert_eq!((s.with[4], s.alone[4]), (1, 1), "bounded storage reads");
    }

    #[test]
    fn what_a_commit_records_belongs_to_its_fence() {
        let (w, h) = world(100);
        let mut o = Overlap::default();
        o.begin(&h);
        state(&mut o).note(EVENT);
        o.commit(&h, 7);
        state(&mut o).note(WRITE);
        o.queued(7, MS);
        assert_eq!(state(&mut o).sub(7).unwrap().reasons, EVENT | WRITE);
        // the rest of a submission cut at a wait has the same fence
        o.begin(&h);
        state(&mut o).note(PN_VKB_BARRIER_GATE);
        o.commit(&h, 7);
        o.queued(7, 2 * MS);
        let sub = *state(&mut o).sub(7).unwrap();
        assert_eq!(sub.reasons, EVENT | WRITE | PN_VKB_BARRIER_GATE);
        assert_eq!(sub.queued, 2 * MS);
        // never handed to the queue: nothing of it reaches the next one
        o.begin(&h);
        state(&mut o).note(EVENT);
        o.commit(&h, 8);
        o.begin(&h);
        w.shadow(true);
        o.commit(&h, 9);
        assert_eq!(state(&mut o).sub(9).unwrap().reasons, SHADOW);
        // the slot of fence 9 taken over
        w.shadow(false);
        o.commit(&h, 9 + SUBS as u64);
        assert!(state(&mut o).sub(9).is_none());
        assert_eq!(state(&mut o).sub(9 + SUBS as u64).unwrap().reasons, 0);
    }

    #[test]
    fn only_the_time_after_the_last_barrier_can_be_saved() {
        let (_w, h) = world(100);
        // the wait's end and length in ms, and what was left of it: with every reason, and without bounded storage reads
        let case = |first: u32, second: u32, end: u64, blocked: u64| {
            let mut o = Overlap::default();
            submit(&mut o, &h, 1, first, 10, 14);
            submit(&mut o, &h, 2, second, 12, 20);
            o.wait(2, blocked * MS, true, end * MS);
            let s = &state(&mut o).sums;
            assert_eq!((s.blocked, s.gpu, s.timed), (blocked * MS, 8 * MS, 1));
            (s.late / MS, s.late_bounded / MS)
        };
        assert_eq!(case(0, 0, 20, 5), (5, 5), "waiting since after the queue");
        assert_eq!(case(0, 0, 20, 15), (8, 8), "since before it");
        assert_eq!(case(EVENT, 0, 20, 15), (6, 6), "a barrier done at 14");
        assert_eq!(case(EVENT, 0, 20, 2), (2, 2), "done long before");
        assert_eq!(case(0, EVENT, 20, 15), (0, 0), "its own fence");
        assert_eq!(case(0, STORAGE_BOUNDED, 20, 15), (0, 8));
        assert_eq!(case(EVENT, STORAGE_BOUNDED, 20, 15), (0, 6));
        assert_eq!(case(0, 0, 0, 0), (0, 0));
    }

    #[test]
    fn a_wait_that_ends_before_its_fence_saves_nothing_it_did_not_see() {
        let (_w, h) = world(100);
        let mut o = Overlap::default();
        o.begin(&h);
        o.commit(&h, 1);
        o.wait(1, 2 * MS, false, 5 * MS);
        o.queued(1, 6 * MS);
        o.wait(1, 3 * MS, false, 8 * MS);
        o.wait(1, 2 * MS, true, 10 * MS);
        o.done(1, 9 * MS);
        o.done(1, 30 * MS);
        let s = &state(&mut o).sums;
        assert_eq!((s.blocked, s.late), (7 * MS, 4 * MS));
        assert_eq!((s.gpu, s.timed), (3 * MS, 1), "done after the wait, once");
    }

    #[test]
    fn storage_bindings_and_virtual_pools() {
        let (w, h) = world(100);
        let mut o = Overlap::default();
        let r = buffer(0x4000, 0x2000, 0);
        o.binding(&h, &r, true);
        assert!(!o.commit(&h, 1), "off");
        let reasons = |o: &mut Overlap, r: PnVkbRes, storage| {
            o.begin(&h);
            o.binding(&h, &r, storage);
            state(o).open
        };
        assert_eq!(reasons(&mut o, r, false), 0, "a uniform buffer");
        assert_eq!(reasons(&mut o, r, true), STORAGE_BOUNDED);
        assert_eq!(state(&mut o).pages.count[1], 2);
        assert_eq!(
            reasons(&mut o, buffer(0x4000, 0, 0), true),
            STORAGE_UNBOUNDED
        );
        assert_eq!(state(&mut o).pages.count[1], 2, "its size is not known");
        let written = buffer(0x4000, 16, PN_VKB_RES_WRITE);
        assert_eq!(reasons(&mut o, written, true), STORAGE_BOUNDED | WRITE);
        w.virtual_from(0x8000);
        assert_eq!(reasons(&mut o, r, true), STORAGE_BOUNDED);
        assert_eq!(
            reasons(&mut o, buffer(0x9000, 16, 0), true),
            STORAGE_BOUNDED | VIRTUAL
        );
    }

    #[test]
    fn a_report_is_an_average_over_its_frames() {
        let (w, h) = world(2);
        let mut o = Overlap::default();
        w.frame(10);
        o.begin(&h);
        let s = state(&mut o);
        s.read(&h, PN_VKB_READ_UNIFORM, 0x1000, 0x2000);
        s.read(&h, PN_VKB_READ_VERTEX, 0x2000, 0x1000);
        s.sums.copied += 500_000;
        o.commit(&h, 1);
        o.queued(1, 10 * MS);
        o.done(1, 14 * MS);
        o.wait(1, 3 * MS, true, 14 * MS);
        w.frame(11);
        submit(&mut o, &h, 2, EVENT | WRITE, 20, 28);
        state(&mut o).read(&h, PN_VKB_READ_UNIFORM, 0x1000, 0x1000);
        o.wait(2, 5 * MS, true, 28 * MS);
        // a parked submission of the frame before does not start a frame of its own
        w.frame(10);
        o.begin(&h);
        assert!(w.log().is_empty());
        w.frame(12);
        o.begin(&h);
        let lines = w.log();
        assert_eq!(lines.len(), 6);
        assert_eq!(
            lines[0],
            "overlap up to frame 12, a frame over 2: 1.0 submissions, 0.5 with a barrier; 1.00 fences waited for (0.00 waits for an older one), done 6.00 ms after they are queued; the game waits 4.00 ms, 1.50 ms of it after the last barrier (1.50 ms if bounded storage reads were none); 50% of the fences with no barrier since the one before (50%); with a barrier (with only that one): events 0.50 (0.00), GPU writes 0.50 (0.00)"
        );
        assert!(lines[1].starts_with(
            "overlap memory up to frame 12, a frame over 2: read in place 0.01 MB of pages (uniform 0.01, storage (bounded) 0.00, vertex 0.00, index 0.00, indirect 0.00, texel 0.00, copy source 0.00; 0 pages not counted), uniforms copied 0.25 MB; written: "
        ));
        assert!(lines[2].starts_with("overlap tail up to frame 12: "));
        w.frame(14);
        o.begin(&h);
        let lines = w.log();
        assert!(
            lines[0].contains(" 0.0 submissions,") && lines[0].ends_with(": none"),
            "the sums start again: {lines:?}"
        );
    }

    #[test]
    fn a_list_of_arguments_ends_with_its_last_record() {
        assert_eq!((args_len(0, 0), args_len(1, 64)), (20, 20));
        assert_eq!(args_len(3, 64), 148);
    }

    #[test]
    fn the_switch_has_its_bit() {
        let (w, h) = world(1);
        assert_eq!(h.mask(), PN_VKB_DIAG_OVERLAP);
        for off in [0, -1] {
            w.live().nvn_overlap_stats.store(off, Relaxed);
            assert_eq!(h.mask(), 0);
        }
    }
}
