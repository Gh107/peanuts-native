// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_NVN_TAIL_RELEASE`: the game goes on where its frame's tail begins, while the GPU still runs the tail.
//!
//! [`rt_scheduler::tail`] decides, [`rt_memory::tail`] keeps the ranges; here is what the replay asks and tells while it
//! records. It names each pass and each access to guest memory, at the same places as for the statistics
//! ([`crate::diag`]). Once a submission is cut, small ranges are bound as copies ([`pn_vkb_tail_bind`]) and the game's
//! inline updates wait in their queue ([`pn_vkb_tail_live`]), so that the GPU needs nothing of the game's memory anymore.
//!
//! One thread records. What it notes for each draw is its own and takes no lock.

use crate::diag::{
    PN_VKB_BARRIER_GATE, PN_VKB_BARRIER_GMEM, PN_VKB_BARRIER_MESH, PN_VKB_DIAG_TAIL,
    PN_VKB_OP_CAPTURE, PN_VKB_OP_PASS, PN_VKB_OP_UPDATE, PN_VKB_READ_COPY, PN_VKB_READ_INDIRECT,
    PN_VKB_READ_STORAGE, PN_VKB_READ_STORAGE_RW, PN_VKB_READ_TEXEL, PN_VKB_READ_TEXEL_RW,
    PN_VKB_READ_VERTEX, PnVkbDiagHost, PnVkbEffect,
};
use crate::vertex::PnVkbSpan;
use rt_memory::tail::RangeMap;
use rt_rendergraph::{
    PN_RG_END_AREA, PN_RG_END_BAR_HAZARD, PN_RG_END_BARRIER, PN_RG_END_CAUSE_MASK, PN_RG_END_CLEAR,
    PN_RG_END_COLOR_STORE, PN_RG_END_DEPTH, PN_RG_END_SUBMISSION, PN_RG_END_TARGETS,
};
use rt_scheduler::tail as rules;
use rt_scheduler::tail::{Plan, Steps};
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};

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

/// Where the submission was cut.
struct Cut {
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
    /// The last submission whose shaders may have written anywhere.
    by_address: u64,
    /// The types of its timestamp reports.
    reports: Vec<u32>,
    unbounded: bool,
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
        self.steps.clear();
        self.read.clear();
        self.copies.clear();
        self.reports.clear();
        self.op = PN_VKB_OP_PASS;
        self.cut = None;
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
        self.anywhere |= why;
        if let Some(cut) = &mut self.cut {
            cut.why |= why;
        }
    }

    fn live(&self) -> bool {
        self.cut.as_ref().is_some_and(|c| c.why == 0)
    }

    fn write(&mut self) {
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
        if class == PN_VKB_READ_STORAGE_RW {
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
        let made = if self.by_address > h.done() {
            Err(rules::NOT_DONE)
        } else if align > ALIGN {
            Err(rules::NO_COPY)
        } else {
            self.copy(h, addr, len)
        };
        match made {
            Ok(span) => Some(span),
            Err(why) => {
                self.spoil(why);
                None
            }
        }
    }

    fn copy(&mut self, h: &PnVkbDiagHost, addr: u64, len: u64) -> Result<PnVkbCopy, u32> {
        let cut = self.cut.as_mut().ok_or(rules::NO_CUT)?;
        if cut.spent + len > rules::BUDGET_BYTES {
            return Err(rules::BUDGET);
        }
        let span = h.tail_copy(addr, len, ALIGN).ok_or(rules::NO_COPY)?;
        cut.spent += len;
        self.copies.put(addr, len, span);
        Ok(span)
    }

    fn read(&mut self, class: u32) {
        self.spoil(match class {
            PN_VKB_READ_INDIRECT => rules::INDIRECT,
            PN_VKB_READ_TEXEL | PN_VKB_READ_COPY => rules::IN_PLACE,
            PN_VKB_READ_TEXEL_RW => rules::IN_PLACE | rules::WRITE,
            // the others come through `bind`, or are copies already
            _ => return,
        });
    }

    fn op(&mut self, kind: Option<u32>) {
        self.op = kind.unwrap_or(PN_VKB_OP_PASS);
        if kind == Some(PN_VKB_OP_PASS) {
            self.steps.pass();
        }
    }

    fn mark(&mut self, barriers: u32) {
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

    fn cut(&mut self) {
        self.cut = Some(Cut { why: 0, spent: 0 });
    }

    fn commit(&mut self, fence: u64) {
        let tail = self.steps.tail();
        self.plans[self.place].observe(tail);
        if self.anywhere & rules::GLOBAL_MEMORY != 0 {
            self.by_address = fence;
        }
    }
}

/// The GPU will read guest memory in place, other than through [`pn_vkb_tail_bind`].
pub(crate) fn read(class: u32) {
    if let Some(r) = recorder() {
        r.read(class);
    }
}

/// The GPU will write guest memory.
pub(crate) fn write() {
    if let Some(r) = recorder() {
        r.write();
    }
}

/// An operation begins (`PN_VKB_OP_*`), or with None a record of a command list.
pub(crate) fn op(kind: Option<u32>) {
    if let Some(r) = recorder() {
        r.op(kind);
    }
}

pub(crate) fn mark(barriers: u32) {
    if let Some(r) = recorder() {
        r.mark(barriers);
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
    if let Some(r) = recorder() {
        r.cut();
    }
    CUTS.fetch_add(1, Relaxed) + 1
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

/// The submission is recorded and gets its fence.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tail_commit(fence: u64) {
    if let Some(r) = recorder() {
        r.commit(fence);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diag::testhost::World;
    use crate::diag::{
        PN_VKB_OP_WRITEBACK, PN_VKB_READ_INDEX, PN_VKB_READ_UNIFORM, PN_VKB_READ_UNIFORM_COPY,
        PN_VKB_TIMESTAMP,
    };

    /// A replay whose storage buffers are bound with the size the game gave.
    fn world() -> (World, PnVkbDiagHost, Recorder) {
        let w = World::new();
        w.cfg(|c| c.draw.sb_unbounded = false);
        let h = w.host();
        (w, h, Recorder::default())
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
                r.cut();
            }
            r.op(Some(PN_VKB_OP_PASS));
            let len = if pass == 1 { 1 << 20 } else { 256 };
            uniform(r, h, 0x1000 * pass, len);
            if pass == 2 {
                r.op(Some(PN_VKB_OP_UPDATE));
                if !r.live() {
                    r.write();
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
            r.commit(n);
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
        r.commit(4);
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
            r.commit(n);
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
            (rules::WRITE, |_, _, r| {
                r.op(Some(PN_VKB_OP_WRITEBACK));
                r.write();
            }),
            (rules::WRITE, |_, _, r| {
                r.op(Some(PN_VKB_OP_UPDATE));
                r.write();
            }),
            (rules::CAPTURE, |_, _, r| {
                r.op(Some(PN_VKB_OP_CAPTURE));
                r.write();
            }),
            (rules::PAST_END, |_, h, r| {
                r.unbounded = true;
                r.bind(h, PN_VKB_READ_STORAGE, 0, 4, 4);
            }),
            (rules::INDIRECT, |_, _, r| r.read(PN_VKB_READ_INDIRECT)),
            (rules::IN_PLACE, |_, _, r| r.read(PN_VKB_READ_TEXEL)),
            (rules::IN_PLACE, |_, _, r| r.read(PN_VKB_READ_COPY)),
            (rules::GLOBAL_MEMORY, |_, _, r| r.mark(PN_VKB_BARRIER_GMEM)),
            (rules::MESH, |_, _, r| r.mark(PN_VKB_BARRIER_MESH)),
            (rules::GATE, |_, _, r| r.mark(PN_VKB_BARRIER_GATE)),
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
        let (_w, _h, mut r) = cut_frame();
        r.read(PN_VKB_READ_UNIFORM_COPY);
        assert!(r.live(), "the CPU has read it already");
    }

    #[test]
    fn a_copy_never_reads_past_shaders_that_write_anywhere() {
        let (w, h, mut r) = cut_frame();
        r.commit(4);
        r.begin(&h);
        r.mark(PN_VKB_BARRIER_GMEM);
        r.commit(5);
        assert_eq!(r.by_address, 5);
        r.begin(&h);
        r.cut();
        w.done(4);
        assert_eq!(uniform(&mut r, &h, 0, 16), None);
        assert_eq!(why(&r), rules::NOT_DONE);
        r.begin(&h);
        r.cut();
        w.done(5);
        assert!(uniform(&mut r, &h, 0, 16).is_some());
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
            r.commit(4);
            if never == rules::SHADOW {
                w.shadow(true);
            } else {
                w.never(never);
            }
            frame(&w, &mut r, &h, 5);
            assert!(r.cut.is_none() && r.anywhere & never != 0);
        }
        let (w, h, mut r) = cut_frame();
        r.commit(4);
        w.live().done_last.store(true, Relaxed);
        frame(&w, &mut r, &h, 5);
        assert!(r.cut.is_none());
    }
}
