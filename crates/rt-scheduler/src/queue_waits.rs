// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the replay worker knows of its fences and event words while queues are parked at GPU waits
//! (engine/gfx/vk_android/vka_qsched.h, which keeps the parks, the gates and the order of the replay).
//!
//! Fences stay one timeline, reserved in submission order. A submission replayed while a lower fence is parked is
//! handed to the queue without a signal; the next one after which every fence up to some value has been handed over
//! signals that value.
//!
//! An event word a replayed signal is in flight for has the signal's value for a later wait, until the signal's fence
//! completes. Every such word is kept: a table of 256 let a wait on a word past it see memory (the last time's value)
//! and pass before its producer had run. This side never reads the game's memory: C reads a word that has no signal in
//! flight.

use std::ptr;

/// Fences above the lowest one still held back that are remembered as handed over.
pub const PN_QUEUE_FENCE_MARKS: usize = 256;
/// Commits without a signal that are remembered.
pub const PN_QUEUE_FENCE_DEFERRED: usize = 64;
/// The event table's first size.
const EVENTS_MIN: u32 = 256;

/// The fences handed to the queue. All zeroes is a new timeline.
#[repr(C)]
#[derive(Clone, Debug)]
pub struct PnQueueFences {
    /// Every fence up to this one has been handed to the queue whole.
    pub lo: u64,
    /// The highest fence signalled.
    pub sig: u64,
    /// Fences above `lo` handed over whole.
    pub mark: [u64; PN_QUEUE_FENCE_MARKS],
    /// The fences of the commits no signal covers yet, one per commit.
    pub deferred: [u64; PN_QUEUE_FENCE_DEFERRED],
    pub nmark: u32,
    pub ndeferred: u32,
}

impl Default for PnQueueFences {
    fn default() -> Self {
        Self {
            lo: 0,
            sig: 0,
            mark: [0; PN_QUEUE_FENCE_MARKS],
            deferred: [0; PN_QUEUE_FENCE_DEFERRED],
            nmark: 0,
            ndeferred: 0,
        }
    }
}

impl PnQueueFences {
    fn marks(&self) -> &[u64] {
        &self.mark[..(self.nmark as usize).min(PN_QUEUE_FENCE_MARKS)]
    }

    fn deferred(&self) -> &[u64] {
        &self.deferred[..(self.ndeferred as usize).min(PN_QUEUE_FENCE_DEFERRED)]
    }

    /// Whether the submission of `fence` has been handed to the queue whole.
    pub fn whole(&self, fence: u64) -> bool {
        fence <= self.lo || self.marks().contains(&fence)
    }

    /// A commit of `fence` (`last`: its submission's last part, else the part before a wait). Returns the timeline
    /// value its submit signals, 0 for none yet.
    pub fn commit(&mut self, fence: u64, last: bool) -> u64 {
        if last && !self.whole(fence) {
            let n = self.marks().len();
            if n < PN_QUEUE_FENCE_MARKS {
                self.mark[n] = fence;
                self.nmark = n as u32 + 1;
            }
            while let Some(i) = self.marks().iter().position(|&m| m == self.lo + 1) {
                self.lo += 1;
                self.nmark -= 1;
                self.mark[i] = self.mark[self.nmark as usize];
            }
        }
        if last && self.lo >= fence && self.lo > self.sig {
            self.sig = self.lo;
            let mut kept = 0;
            for i in 0..self.deferred().len() {
                if self.deferred[i] > self.sig {
                    self.deferred[kept] = self.deferred[i];
                    kept += 1;
                }
            }
            self.ndeferred = kept as u32;
            return self.sig;
        }
        let n = self.deferred().len();
        if n < PN_QUEUE_FENCE_DEFERRED {
            self.deferred[n] = fence;
            self.ndeferred = n as u32 + 1;
        }
        0
    }

    /// The lowest fence of the commits no signal covers yet, `u64::MAX` for none.
    pub fn lowest_deferred(&self) -> u64 {
        self.deferred().iter().copied().min().unwrap_or(u64::MAX)
    }
}

/// An event word as the replay leaves it, until `fence` completes. `word` 0 is an empty slot.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnQueueEvent {
    /// The word's address in the game's memory; never read here.
    pub word: usize,
    pub fence: u64,
    /// The game's frame of the submission that replayed the signal.
    pub frame: u64,
    pub value: u32,
}

/// The words a replayed signal is in flight for: open addressing by word, no deletions (completed words go at a
/// rebuild). All zeroes is an empty table; `pn_sched_queue_events_free` gives its memory back.
#[repr(C)]
#[derive(Debug)]
pub struct PnQueueEvents {
    /// `cap` slots, allocated and freed by Rust; null while `cap` is 0.
    pub slots: *mut PnQueueEvent,
    /// 0 or a power of two.
    pub cap: u32,
    /// The words in the table, the completed ones too.
    pub n: u32,
    /// The most words in flight at a commit.
    pub peak: u32,
}

impl Default for PnQueueEvents {
    fn default() -> Self {
        Self {
            slots: ptr::null_mut(),
            cap: 0,
            n: 0,
            peak: 0,
        }
    }
}

/// `word`'s slot in `slots`, or the empty one it would take. The table is never full: it is rebuilt at half full.
fn slot_of(slots: &[PnQueueEvent], word: usize) -> usize {
    let mask = slots.len() - 1;
    let mut i = ((word as u64 >> 2).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 40) as usize & mask;
    while slots[i].word != word && slots[i].word != 0 {
        i = (i + 1) & mask;
    }
    i
}

impl PnQueueEvents {
    fn slots(&self) -> &[PnQueueEvent] {
        if self.slots.is_null() {
            return &[];
        }
        // SAFETY: `slots` is null or the `cap` slots `rebuild` allocated.
        unsafe { std::slice::from_raw_parts(self.slots, self.cap as usize) }
    }

    fn slots_mut(&mut self) -> &mut [PnQueueEvent] {
        if self.slots.is_null() {
            return &mut [];
        }
        // SAFETY: as in `slots`, and `self` is borrowed mutably.
        unsafe { std::slice::from_raw_parts_mut(self.slots, self.cap as usize) }
    }

    /// The last signal replayed to `word`, completed or not.
    pub fn find(&self, word: usize) -> Option<&PnQueueEvent> {
        let slots = self.slots();
        if slots.is_empty() || word == 0 {
            return None;
        }
        Some(&slots[slot_of(slots, word)]).filter(|e| e.word == word)
    }

    /// The words whose signal has not completed (`done`: the last fence completed).
    pub fn live(&self, done: u64) -> u32 {
        let live = |e: &&PnQueueEvent| e.word != 0 && e.fence > done;
        self.slots().iter().filter(live).count() as u32
    }

    /// Samples the most words in flight.
    pub fn sample_peak(&mut self, done: u64) {
        if self.n > self.peak {
            self.peak = self.peak.max(self.live(done));
        }
    }

    /// The table again with only the words in flight, grown so that they fill a quarter at most. False without memory:
    /// the old table stays.
    fn rebuild(&mut self, done: u64) -> bool {
        let live = self.live(done);
        self.peak = self.peak.max(live);
        let mut cap = self.cap.max(EVENTS_MIN);
        while (u64::from(live) + 1) * 4 > u64::from(cap) {
            let Some(twice) = cap.checked_mul(2) else {
                return false;
            };
            cap = twice;
        }
        let mut new = Vec::new();
        if new.try_reserve_exact(cap as usize).is_err() {
            return false;
        }
        new.resize(cap as usize, PnQueueEvent::default());
        let mut new = new.into_boxed_slice();
        for e in self.slots() {
            if e.word != 0 && e.fence > done {
                let i = slot_of(&new, e.word);
                new[i] = *e;
            }
        }
        self.free();
        self.slots = Box::into_raw(new).cast();
        self.cap = cap;
        self.n = live;
        true
    }

    /// Notes a replayed signal that leaves `event.value` in `event.word`. Without memory for a new word the signal is
    /// not noted.
    pub fn signal(&mut self, event: PnQueueEvent, done: u64) {
        if event.word == 0 {
            return;
        }
        if self.find(event.word).is_none() {
            if (u64::from(self.n) + 1) * 2 > u64::from(self.cap) && !self.rebuild(done) {
                return;
            }
            self.n += 1;
        }
        let slots = self.slots_mut();
        let i = slot_of(slots, event.word);
        slots[i] = event;
    }

    /// Gives the table's memory back; the peak stays.
    pub fn free(&mut self) {
        if !self.slots.is_null() {
            let slots = ptr::slice_from_raw_parts_mut(self.slots, self.cap as usize);
            // SAFETY: the boxed slice `rebuild` made, with the length it had; nothing keeps it after this.
            drop(unsafe { Box::from_raw(slots) });
        }
        self.slots = ptr::null_mut();
        self.cap = 0;
        self.n = 0;
    }
}

/// [`PnQueueFences::whole`] for the C replay.
///
/// # Safety
///
/// `fences` must be null or point to a `PnQueueFences` that no other thread writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_fence_whole(
    fences: *const PnQueueFences,
    fence: u64,
) -> bool {
    // SAFETY: the caller's contract above.
    unsafe { fences.as_ref() }.is_some_and(|f| f.whole(fence))
}

/// [`PnQueueFences::commit`] for the C replay.
///
/// # Safety
///
/// `fences` must be null or point to a `PnQueueFences` that only the calling thread uses.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_fence_commit(
    fences: *mut PnQueueFences,
    fence: u64,
    last: bool,
) -> u64 {
    // SAFETY: the caller's contract above.
    unsafe { fences.as_mut() }.map_or(0, |f| f.commit(fence, last))
}

/// [`PnQueueFences::lowest_deferred`] for the C replay.
///
/// # Safety
///
/// `fences` must be null or point to a `PnQueueFences` that no other thread writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_fence_lowest_deferred(fences: *const PnQueueFences) -> u64 {
    // SAFETY: the caller's contract above.
    unsafe { fences.as_ref() }.map_or(u64::MAX, PnQueueFences::lowest_deferred)
}

/// The last signal replayed to the word at address `word`, completed or not; null for none. It holds until the next
/// `pn_sched_queue_event_signal` or `pn_sched_queue_events_free`.
///
/// # Safety
///
/// `events` must be null or point to a `PnQueueEvents` that no other thread writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_event_find(
    events: *const PnQueueEvents,
    word: usize,
) -> *const PnQueueEvent {
    // SAFETY: the caller's contract above.
    unsafe { events.as_ref() }
        .and_then(|e| e.find(word))
        .map_or(ptr::null(), ptr::from_ref)
}

/// [`PnQueueEvents::signal`] for the C replay.
///
/// # Safety
///
/// `events` must be null or point to a `PnQueueEvents` that only the calling thread uses.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_event_signal(
    events: *mut PnQueueEvents,
    event: PnQueueEvent,
    done: u64,
) {
    // SAFETY: the caller's contract above.
    if let Some(e) = unsafe { events.as_mut() } {
        e.signal(event, done);
    }
}

/// [`PnQueueEvents::sample_peak`] for the C replay.
///
/// # Safety
///
/// `events` must be null or point to a `PnQueueEvents` that only the calling thread uses.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_events_peak(events: *mut PnQueueEvents, done: u64) {
    // SAFETY: the caller's contract above.
    if let Some(e) = unsafe { events.as_mut() } {
        e.sample_peak(done);
    }
}

/// [`PnQueueEvents::free`] for the C replay.
///
/// # Safety
///
/// `events` must be null or point to a `PnQueueEvents` that only the calling thread uses.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_queue_events_free(events: *mut PnQueueEvents) {
    // SAFETY: the caller's contract above.
    if let Some(e) = unsafe { events.as_mut() } {
        e.free();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(word: usize, value: u32, fence: u64) -> PnQueueEvent {
        PnQueueEvent {
            word,
            fence,
            frame: 0,
            value,
        }
    }

    #[test]
    fn a_fence_is_signalled_once_every_lower_one_is_handed_over() {
        let mut f = PnQueueFences::default();
        assert_eq!(f.commit(1, false), 0, "the part before a wait");
        assert_eq!(f.commit(2, true), 0, "fence 1 is parked");
        assert!(f.whole(2) && !f.whole(1));
        assert_eq!(f.lowest_deferred(), 1);
        assert_eq!(f.commit(1, true), 2, "covers both");
        assert!(f.whole(1) && f.lo == 2 && f.ndeferred == 0);
        assert_eq!(f.lowest_deferred(), u64::MAX);
        assert_eq!(f.commit(3, true), 3);
    }

    #[test]
    fn a_signal_leaves_the_deferred_commits_above_it() {
        let mut f = PnQueueFences::default();
        assert_eq!(f.commit(2, false), 0);
        assert_eq!(f.commit(3, true), 0);
        assert_eq!(f.commit(1, true), 1, "2 is still parked");
        assert_eq!((f.ndeferred, f.lowest_deferred()), (2, 2));
        assert_eq!(f.commit(2, true), 3);
        assert_eq!(f.ndeferred, 0);
    }

    #[test]
    fn full_lists_drop_what_they_cannot_hold() {
        let mut f = PnQueueFences::default();
        for fence in 2..400 {
            assert_eq!(f.commit(fence, true), 0);
        }
        assert_eq!(f.nmark as usize, PN_QUEUE_FENCE_MARKS);
        assert_eq!(f.ndeferred as usize, PN_QUEUE_FENCE_DEFERRED);
        assert!(f.whole(257) && !f.whole(258));
        // no place for fence 1 either: the scheduler releases every park long before (QS_DEFER_MAX commits)
        assert_eq!(f.commit(1, true), 0);
    }

    #[test]
    fn every_word_in_flight_is_found_past_the_first_table() {
        let mut t = PnQueueEvents::default();
        assert!(t.find(4).is_none());
        for i in 1..=3000 {
            t.signal(event(i * 4, i as u32, 1), 0);
        }
        assert!((1..=3000).all(|i| t.find(i * 4).is_some_and(|e| e.value == i as u32)));
        assert!(t.find(3001 * 4).is_none());
        t.sample_peak(0);
        assert_eq!((t.n, t.peak), (3000, 3000));
        t.free();
        assert!(t.find(4).is_none() && t.cap == 0 && t.peak == 3000);
    }

    #[test]
    fn a_rebuild_drops_the_completed_words() {
        let mut t = PnQueueEvents::default();
        for i in 1..=128 {
            t.signal(event(i * 4, 1, i as u64), 0);
        }
        assert_eq!((t.cap, t.n), (256, 128));
        t.signal(event(4000, 7, 200), 100);
        assert_eq!((t.cap, t.n, t.peak), (256, 29, 28));
        assert!(t.find(400).is_none() && t.find(404).is_some());
        t.signal(event(4000, 8, 201), 100);
        assert_eq!((t.n, t.find(4000).unwrap().value), (29, 8));
        t.free();
    }
}
