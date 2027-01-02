// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the CPU wrote since the GPU's copy of it was made (`engine/gfx/nvn/nvn_dirty.h` has the names the C side uses).
//!
//! A texture's descriptor points to pool memory, and on the Switch the GPU reads what is there at each use; games write streamed
//! assets into storage that is still sampled, without a word to NVN. So the pages of a texture are made read-only after its
//! upload. The game's first write faults ([`fault`]), which releases the page and notes the clock. Before a use, a page written
//! after the upload's stamp means a new upload.
//!
//! An upload takes its stamp first ([`pn_mem_dirty_now`]), then protects, then reads: a write in between has a later generation.
//! With the stamp taken after protecting, that write and all later ones to the page would be missed.
//!
//! - [`fault`]: the pages and ranges, and what runs in the fault signal.
//! - `index`: the ranges by address.
//! - `host`: the switches and the hooks, in a host only.
//! - `report`: the crash report, `DM_DIRTY_FAULT_SITES` and the diagnosis of one texture.

mod fault;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-dirty"))]
pub mod host;
mod index;
mod report;
#[cfg(test)]
mod tests;

pub use report::*;

use fault::{BLOCK_MASK, BLOCKS, BUSY, CALLS, CHUNK, CHUNK_SHIFT, CLOCK, NONE, PAGE_SHIFT};
use fault::{PROTECTED, Pages, Range, UNSEEN, change, find_range, for_each_live};
use libc::{PROT_READ, PROT_WRITE, c_int};
use rt_config::log::log;
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_void};
use std::ops::{Deref, DerefMut};
use std::sync::OnceLock;
use std::sync::atomic::{
    AtomicBool, AtomicU8, AtomicU64, Ordering::Acquire, Ordering::Relaxed, Ordering::Release,
    Ordering::SeqCst,
};

/// How the tracker works, from the switches.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnMemDirtySetup {
    /// `DM_DIRTY_BLOCK_KB`: the blocks protections change in, a power of 2 above the page size; others: by the page.
    pub block_kb: usize,
    /// `DM_DIRTY_BLOCK_AT`: the blocks start when this many separate regions have been protected for the first time; 0: at once.
    /// Regions, not pages: a large texture is many pages and one split, and Donkey Kong Bananza passes 16,384 pages at its title
    /// with 4,000 textures. A game that never gets there stays by the page, with no extra upload.
    pub block_at: u64,
    /// `DM_DIRTY_FAULT_RUN_KB`: what a fault releases at most each way beside its page.
    pub fault_run_kb: usize,
    /// `DM_DIRTY_FAULT_SITES`.
    pub fault_sites: bool,
    /// `DM_DIRTY_CHUNK`: whether checks skip a range or a chunk by its bound. The answers are the same; it is there to be measured.
    pub skip_chunks: extern "C" fn() -> c_int,
}

static SKIP_CHUNKS: OnceLock<extern "C" fn() -> c_int> = OnceLock::new();

/// What only the holder of the lock uses.
struct Regions {
    /// Regions protected for the first time, and at how many the blocks start.
    first: u64,
    block_at: u64,
    /// The mask of the blocks to come.
    block_mask: usize,
    full: bool,
}

/// The lock over the ranges' lives and every protection; the fault path never takes it. Not a `std` one: [`pn_mem_dirty_hold`]
/// returns with it held.
struct Lock {
    mutex: UnsafeCell<libc::pthread_mutex_t>,
    regions: UnsafeCell<Regions>,
}

// SAFETY: `regions` is only reached through `Held`.
unsafe impl Sync for Lock {}

static LOCK: Lock = Lock {
    mutex: UnsafeCell::new(libc::PTHREAD_MUTEX_INITIALIZER),
    regions: UnsafeCell::new(Regions {
        first: 0,
        block_at: 0,
        block_mask: 0,
        full: false,
    }),
};

struct Held(());

impl Lock {
    fn lock(&self) -> Held {
        // SAFETY: a mutex that is never moved.
        unsafe { libc::pthread_mutex_lock(self.mutex.get()) };
        Held(())
    }
}

impl Deref for Held {
    type Target = Regions;
    fn deref(&self) -> &Regions {
        // SAFETY: the lock is held.
        unsafe { &*LOCK.regions.get() }
    }
}

impl DerefMut for Held {
    fn deref_mut(&mut self) -> &mut Regions {
        // SAFETY: the lock is held, by this thread alone.
        unsafe { &mut *LOCK.regions.get() }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: this thread holds it.
        unsafe { libc::pthread_mutex_unlock(LOCK.mutex.get()) };
    }
}

/// `n` zeros that stay as long as the process. The allocator hands out large ones without touching them.
fn zeros<T: Copy + Default>(n: usize) -> *mut T {
    vec![T::default(); n].leak().as_mut_ptr()
}

impl Pages {
    fn new(n: usize) -> &'static Self {
        // SAFETY: an atomic has the size, alignment and zero of its number (`false` is 0), and nobody else has the memory.
        let pages = unsafe {
            let (state, ever) = (zeros::<u8>(n), zeros::<u8>(n));
            let chunks = n.div_ceil(CHUNK);
            Self {
                state: std::slice::from_raw_parts(state.cast::<AtomicU8>(), n),
                ever: std::slice::from_raw_parts(ever.cast::<AtomicBool>(), n),
                written: std::slice::from_raw_parts(zeros::<u64>(n).cast::<AtomicU64>(), n),
                latest: std::slice::from_raw_parts(zeros::<u64>(chunks).cast(), chunks),
            }
        };
        Box::leak(Box::new(pages))
    }

    /// As new, for the first `n` pages.
    fn clear(&self, n: usize) {
        self.state
            .iter()
            .take(n)
            .for_each(|s| s.store(NONE, Relaxed));
        self.ever
            .iter()
            .take(n)
            .for_each(|e| e.store(false, Relaxed));
        self.written
            .iter()
            .take(n)
            .for_each(|w| w.store(0, Relaxed));
        let chunks = self.latest.iter().take(n.div_ceil(CHUNK));
        chunks.for_each(|l| l.store(0, Relaxed));
    }
}

/// The live range that holds all of `[at, at + len)`; of several the one in the first slot, so that a texture's protection and
/// its checks agree.
#[inline(never)] // or every check through a kept range pays for the search
fn find(at: usize, len: usize) -> Option<&'static Range> {
    let mut found: Option<&'static Range> = None;
    index::over(at, at.saturating_add(len.max(1)), |r| {
        let slot = |r: &Range| r.slot.load(Relaxed);
        if r.holds(at, len) && found.is_none_or(|f| slot(r) < slot(f)) {
            found = Some(r);
        }
    });
    found
}

/// The range a caller kept, if it is still the one: a slot used again for another pool over the same memory is as good.
///
/// # Safety
/// `kept` must be null or from [`pn_mem_dirty_span`].
unsafe fn kept(kept: *const c_void, at: usize, len: usize) -> Option<&'static Range> {
    // SAFETY: the caller's contract; a range stays where it is.
    let kept = unsafe { kept.cast::<Range>().as_ref() };
    kept.filter(|r| r.live.load(Acquire) && r.holds(at, len))
        .or_else(|| find(at, len))
}

/// Splits `[at, at + len)`, which no single range holds, over the pools that lie side by side under it, front to back: `each`
/// gets a range and its part, and ends the walk with false. Whether it came to the end; a hole ends it.
///
/// After nxnative's `nvn_dirty_since_cached` (`dm/gfx/nvn/nvn_dirty.c`).
fn side_by_side(
    at: usize,
    len: usize,
    mut each: impl FnMut(&'static Range, usize, usize) -> bool,
) -> bool {
    let Some(end) = at.checked_add(len) else {
        return false;
    };
    let mut from = at;
    while from < end {
        // Of pools that share a page the one that reaches farthest, then as in `find`: protection and checks agree.
        let mut here: Option<&'static Range> = None;
        let rank = |r: &Range| (r.end(), std::cmp::Reverse(r.slot.load(Relaxed)));
        index::over(from, from + 1, |r| {
            if r.holds(from, 1) && here.is_none_or(|h| rank(h) < rank(r)) {
                here = Some(r);
            }
        });
        let Some(range) = here else { return false };
        let to = range.end().min(end);
        if to <= from || !each(range, from, to) {
            return false;
        }
        from = to;
    }
    true
}

/// A walk across several pools needs one consistent version of the index.
fn clean_side_by_side(at: usize, len: usize, stamp: u64) -> bool {
    loop {
        let version = index::changes();
        if version & 1 != 0 {
            std::hint::spin_loop();
            continue;
        }
        let clean = side_by_side(at, len, |range, from, to| {
            let (first, last) = (range.page_of(from), range.page_of(to - 1));
            stamp >= range.born.load(Relaxed) && written(range, first, last, stamp, false).is_none()
        });
        std::sync::atomic::fence(Acquire);
        if version == index::changes() {
            return clean;
        }
    }
}

/// A range's unused slot.
fn slot(held: &mut Held) -> Option<&'static Range> {
    if let Some(ended) = find_range(|r| !r.live.load(Acquire)) {
        return Some(ended);
    }
    let used = fault::USED.load(SeqCst);
    let Some(block) = BLOCKS.get(used / fault::BLOCK) else {
        held.full = true;
        return None;
    };
    if block.load(Acquire).is_null() {
        let mut ranges = Vec::new();
        ranges.resize_with(fault::BLOCK, Range::default);
        for (slot, range) in (used..).zip(&ranges) {
            range.slot.store(slot, Relaxed);
        }
        block.store(ranges.leak().as_mut_ptr(), Release);
    }
    fault::USED.store(used + 1, SeqCst);
    find_range(|r| !r.live.load(Acquire))
}

fn add(pool: usize, size: usize) {
    let mut held = LOCK.lock();
    let said = held.full;
    let Some(range) = slot(&mut held) else {
        drop(held);
        if !said {
            let most = BLOCKS.len() * fault::BLOCK;
            log(format_args!(
                "[RED] dirty-page tracking ranges are full ({most}), pool {pool:#x} not tracked"
            ));
        }
        return;
    };
    let page = 1usize << PAGE_SHIFT.load(Relaxed);
    let base = pool & !(page - 1);
    let end = (pool + size).next_multiple_of(page);
    let n = (end - base) / page;
    let pages = range.pages();
    if pages.state.len() < n {
        range
            .pages
            .store(std::ptr::from_ref(Pages::new(n)).cast_mut(), Release);
    } else {
        pages.clear(n);
    }
    range.base.store(base, Relaxed);
    range.end.store(end, Relaxed);
    range.pool.store(pool, Relaxed);
    range.size.store(size, Relaxed);
    range.latest.store(0, SeqCst);
    range.failed.store(false, SeqCst);
    range.born.store(CLOCK.fetch_add(1, SeqCst) + 1, Relaxed);
    CLOCK.fetch_add(1, SeqCst); // stamps from now on are past it
    range.live.store(true, Release);
    index::insert(range);
}

/// What went wrong while protecting: the failed calls, the first one's error and pages, and the pages that stayed read-only.
#[derive(Default)]
struct Failed {
    calls: u32,
    error: c_int,
    at: usize,
    len: usize,
    stuck: u32,
}

impl Range {
    /// Protects a run of pages this thread holds as [`BUSY`].
    ///
    /// Where that fails (ENOMEM at `vm.max_map_count`) a part may be read-only already, so the run is made writable again, and its
    /// pages get [`UNSEEN`]: their textures count as written at every check instead of keeping their first upload. The clock moves
    /// so that the next check runs. A page that cannot be made writable again stays protected; its first write faults.
    fn protect_run(&self, first: usize, end: usize, failed: &mut Failed) {
        let (at, len) = (self.address(first), self.address(end) - self.address(first));
        let written = &self.pages().written[first..end];
        let error = change(at, len, PROT_READ);
        if error == 0 {
            for (page, written) in (first..end).zip(written) {
                if written.load(SeqCst) == UNSEEN {
                    self.stamp(page); // one more upload, then tracked as any other
                }
                self.set_state(page, PROTECTED);
            }
            return;
        }
        let writable = change(at, len, PROT_READ | PROT_WRITE) == 0;
        for page in first..end {
            let size = self.address(page + 1) - self.address(page);
            let writable =
                writable || change(self.address(page), size, PROT_READ | PROT_WRITE) == 0;
            self.set_written(page, UNSEEN);
            self.set_state(page, if writable { NONE } else { PROTECTED });
            failed.stuck += u32::from(!writable);
        }
        CLOCK.fetch_add(1, SeqCst);
        if failed.calls == 0 {
            (failed.error, failed.at, failed.len) = (error, at, len);
        }
        failed.calls += 1;
    }

    /// Protects the pages `first..=last`, with one `mprotect` for each run of writable ones: page by page the first upload of large
    /// textures made thousands of calls a frame.
    ///
    /// Pages that are protected end a run. A busy one is waited for, after the run so far is done, and looked at again: a release
    /// in progress leaves it writable with a generation the caller's stamp may cover, so passed over, its later writes would
    /// never fault.
    fn protect(&self, first: usize, last: usize, held: &mut Held, failed: &mut Failed) -> bool {
        let ever = &self.pages().ever;
        let (mut run, mut fresh, mut blocks) = (None, false, false);
        let mut page = first;
        while page <= last + 1 {
            let took = if page <= last {
                self.take(page, NONE)
            } else {
                Err(NONE)
            };
            if took.is_ok() {
                run.get_or_insert(page);
                let new = !ever[page].swap(true, Relaxed);
                if new && !fresh {
                    blocks |= held.first_protected();
                }
                fresh = new;
            } else {
                fresh = false;
                if let Some(start) = run.take() {
                    self.protect_run(start, page, failed);
                }
                if took == Err(BUSY) && self.wait(page) {
                    continue;
                }
            }
            page += 1;
        }
        blocks
    }
}

impl Range {
    /// The page may have been written without this range's knowledge.
    fn written_unseen(&self, page: usize) {
        let written = self.pages().written.get(page);
        if written.is_some_and(|w| w.load(SeqCst) != UNSEEN) {
            self.stamp(page);
        }
    }
}

impl Range {
    /// The pages of this pool, which ends, that could not be made writable: each live range that shares one has it as protected
    /// from now on, so its next write is released there. A range that had seen a write to the page would claim that fault as dealt
    /// with already, and the write would run into it forever. The lock must be held.
    fn hand_over(&self) {
        let size = 1usize << PAGE_SHIFT.load(Relaxed);
        for page in 0..self.page_of(self.end()) {
            // Held as busy: a fault of another thread that has passed the other ranges waits here.
            if self.state(page) == NONE || !self.take_from(page, PROTECTED) {
                continue;
            }
            let at = self.address(page);
            for_each_live(|other| {
                let shared = !std::ptr::eq(other, self) && other.holds(at, size);
                let page = other.page_of(at);
                if shared && other.take_from(page, NONE) {
                    // Sets no more than the state, unless another range's release has made the page writable just now.
                    other.protect_run(page, page + 1, &mut Failed::default());
                }
            });
            self.stamp(page);
            self.set_state(page, NONE);
        }
    }

    /// As [`Range::take`], after waiting for a thread that has the page busy.
    fn take_from(&self, page: usize, from: u8) -> bool {
        loop {
            match self.take(page, from) {
                Ok(()) => return true,
                Err(BUSY) if self.wait(page) => {}
                Err(_) => return false,
            }
        }
    }
}

impl Regions {
    /// One more region: whether the blocks start with it.
    fn first_protected(&mut self) -> bool {
        self.first += 1;
        let start = self.first == self.block_at
            && self.block_mask != 0
            && self.block_mask != BLOCK_MASK.load(SeqCst);
        if start {
            BLOCK_MASK.store(self.block_mask, SeqCst);
        }
        start
    }
}

/// Index generation for callers that cache [`pn_mem_dirty_span`] results across syncs.
///
/// Odd while an index update is in progress; increments by 2 on every add or remove.
pub fn changes() -> usize {
    index::changes()
}

pub(crate) fn protect(at: usize, len: usize) {
    // The range must live until the last `mprotect`: its end makes the pages writable under the same lock. Before, a pool that ended
    // between the search and the first page was left read-only with nobody to release it.
    let mut held = LOCK.lock();
    if len == 0 {
        return;
    }
    let (mut failed, mut blocks, mut red) = (Failed::default(), false, None);
    let mut part = |range: &'static Range, from: usize, to: usize| {
        let calls = failed.calls;
        let (first, last) = range.blocks(from, to);
        blocks |= range.protect(first, last, &mut held, &mut failed);
        if failed.calls > calls && !range.failed.swap(true, SeqCst) {
            red.get_or_insert([&range.pool, &range.base, &range.end].map(|a| a.load(Relaxed)));
        }
        true
    };
    if let Some(range) = find(at, len) {
        part(range, at, at + len);
    } else if side_by_side(at, len, |_, _, _| true) {
        // All the pools under it, or with a hole none: such a span counts as written at every check anyway.
        side_by_side(at, len, part);
    }
    let (regions, mask) = (held.first, held.block_mask);
    drop(held);
    // Log lines take stderr's lock, which a thread that waits for the tracker may hold.
    if blocks {
        log(format_args!(
            "dirty-page tracking: {regions} regions protected so far, from now on in blocks of {} KiB",
            (mask + 1) >> 10
        ));
    }
    if let Some(of) = red {
        report::failed(&failed, of);
    }
    report::stuck();
}

/// Protects `[at, at + len)` using a previously resolved `span` from [`pn_mem_dirty_span`], avoiding a second `find()`.
///
/// Returns the clock value taken before protecting, or `None` if the span is untracked or any `mprotect` failed.
///
/// # Safety
/// `span` must be null or from [`pn_mem_dirty_span`].
pub unsafe fn protect_span(span: *const c_void, at: *const c_void, len: usize) -> Option<u64> {
    if len == 0 {
        return Some(pn_mem_dirty_now());
    }
    let addr = at.addr();
    let _end = addr.checked_add(len)?;
    let mut ok = [false];
    // SAFETY: forwarded from caller's contract.
    let stamp = unsafe { protect_spans(span, &[(addr, len)], &mut ok) }?;
    ok[0].then_some(stamp)
}

/// Protects multiple `[addr, addr + len)` ranges using a previously resolved `span`, taking `LOCK` once.
///
/// Takes ONE `stamp = pn_mem_dirty_now()` before locking so any concurrent release bumps the clock past `stamp`.
/// Strictly contiguous ranges (`prev_end == cur_addr`) are coalesced into one `range.protect()` call; gaps are never
/// bridged. Writes `true` into `ok[i]` only when every `mprotect` covering input range `i` succeeded (so a failure in one
/// non-adjacent chunk does not clear `stamp` for another). Returns `Some(stamp)` when all ranges were tracked.
///
/// # Safety
/// `span` must be null or from [`pn_mem_dirty_span`].
pub unsafe fn protect_spans(
    span: *const c_void,
    ranges: &[(usize, usize)],
    ok: &mut [bool],
) -> Option<u64> {
    assert_eq!(ranges.len(), ok.len());
    if ranges.is_empty() {
        return Some(pn_mem_dirty_now());
    }
    let stamp = pn_mem_dirty_now();
    ok.fill(false);
    let mut held = LOCK.lock();
    let (mut failed, mut blocks, mut red) = (Failed::default(), false, None);
    let mut tracked_any = false;
    let mut all_tracked = true;
    let mut i = 0;
    while i < ranges.len() {
        let (start, mut len) = ranges[i];
        let mut end = start.checked_add(len)?;
        let group_start = i;
        i += 1;
        while i < ranges.len() && ranges[i].0 == end {
            len = len.checked_add(ranges[i].1)?;
            end = start.checked_add(len)?;
            i += 1;
        }
        let group_calls_before = failed.calls;
        let mut group_tracked = true;
        if len > 0 {
            let mut part = |range: &'static Range, from: usize, to: usize| {
                let calls = failed.calls;
                let (first, last) = range.blocks(from, to);
                blocks |= range.protect(first, last, &mut held, &mut failed);
                if failed.calls > calls && !range.failed.swap(true, SeqCst) {
                    red.get_or_insert(
                        [&range.pool, &range.base, &range.end].map(|a| a.load(Relaxed)),
                    );
                }
                true
            };
            // SAFETY: `span` is validated under `LOCK` so the range cannot end before protecting finishes.
            group_tracked = if let Some(range) = unsafe { kept(span, start, len) } {
                part(range, start, end);
                true
            } else if side_by_side(start, len, |_, _, _| true) {
                side_by_side(start, len, part);
                true
            } else {
                false
            };
        }
        if group_tracked {
            tracked_any = true;
            let succeeded = failed.calls == group_calls_before;
            ok[group_start..i].fill(succeeded);
        } else {
            all_tracked = false;
        }
    }
    let (regions, mask) = (held.first, held.block_mask);
    drop(held);
    if blocks {
        log(format_args!(
            "dirty-page tracking: {regions} regions protected so far, from now on in blocks of {} KiB",
            (mask + 1) >> 10
        ));
    }
    if let Some(of) = red {
        report::failed(&failed, of);
    }
    report::stuck();
    (tracked_any && all_tracked).then_some(stamp)
}

/// Returns the per-range latest write generation for `[at, at + len)` through a kept `span`.
///
/// Every write to `pages.written` in `dirty` goes through `Range::set_written()` with `SeqCst` ordering (storing `pages.written`
/// before `pages.latest` and `Range::latest`), or `Pages::clear()` on range reuse under `LOCK` (which bumps [`changes`]).
/// Returns `None` if `[at, at + len)` is not covered by a single live range or if any protection failure (`UNSEEN`) was recorded
/// on that range, so callers never falsely fast-skip an unseen range.
///
/// # Safety
/// `span` must be null or from [`pn_mem_dirty_span`].
pub unsafe fn latest_since_span(span: *const c_void, at: *const c_void, len: usize) -> Option<u64> {
    if len == 0 {
        return Some(0);
    }
    let addr = at.addr();
    addr.checked_add(len)?;
    // SAFETY: the caller's contract.
    let range = unsafe { kept(span, addr, len) }?;
    let latest = range.latest.load(Acquire);
    (latest != UNSEEN).then_some(latest)
}

/// Whether a page of `[at, at + len)` was written after `stamp`; memory that is not tracked counts as written.
pub(crate) fn since(at: usize, len: usize, stamp: u64) -> bool {
    // SAFETY: null.
    unsafe {
        pn_mem_dirty_since_span(
            std::ptr::null(),
            std::ptr::without_provenance(at),
            len,
            stamp,
        ) != 0
    }
}

/// The first of the pages `first..=last` with a generation after `stamp`, or the last one.
fn written(range: &Range, first: usize, last: usize, stamp: u64, back: bool) -> Option<usize> {
    let pages = range.pages();
    // For a single page its stamp answers the question directly. Avoid the live
    // setting callback and both summary loads for small texture bands.
    if first == last {
        return pages
            .written
            .get(first)
            .filter(|w| w.load(SeqCst) > stamp)
            .map(|_| first);
    }
    if SKIP_CHUNKS.get().is_none_or(|skip| skip() == 0) {
        return newer(pages.written, first, last, stamp, back);
    }
    if range.latest.load(SeqCst) <= stamp {
        return None;
    }
    let chunk = |c: usize| {
        let start = c << CHUNK_SHIFT;
        if pages.latest.get(c)?.load(SeqCst) <= stamp {
            return None;
        }
        let (first, last) = (start.max(first), (start + CHUNK - 1).min(last));
        newer(pages.written, first, last, stamp, back)
    };
    let mut chunks = first >> CHUNK_SHIFT..=last >> CHUNK_SHIFT;
    if back {
        chunks.rev().find_map(chunk)
    } else {
        chunks.find_map(chunk)
    }
}

fn newer(of: &[AtomicU64], first: usize, last: usize, stamp: u64, back: bool) -> Option<usize> {
    let mut of = of.get(first..=last)?.iter();
    let newer = move |w: &AtomicU64| w.load(SeqCst) > stamp;
    let at = if back {
        of.rposition(newer)
    } else {
        of.position(newer)
    };
    at.map(|i| first + i)
}

/// Before the first pool.
///
/// # Safety
/// `setup` must point to it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_dirty_start(setup: *const PnMemDirtySetup) {
    // SAFETY: the caller's contract.
    let setup = unsafe { *setup };
    // SAFETY: a question.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
    let mut held = LOCK.lock();
    let block = setup.block_kb << 10;
    if block > page && block.is_power_of_two() {
        held.block_mask = block - 1;
    }
    held.block_at = setup.block_at;
    if setup.block_at == 0 {
        BLOCK_MASK.store(held.block_mask, SeqCst);
    }
    fault::FAULT_RUN.store((setup.fault_run_kb << 10) / page, Relaxed);
    fault::SITES_ON.store(setup.fault_sites, Relaxed);
    let _ = SKIP_CHUNKS.set(setup.skip_chunks);
    PAGE_SHIFT.store(page.trailing_zeros(), SeqCst);
}

/// A pool begins.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_dirty_add(pool: *const c_void, size: usize) {
    add(pool.addr(), size);
}

/// A pool ends: its pages are writable again, as the game may use the memory for anything.
///
/// A new pool may live over the memory already. The one that ends is found by its start and size, and of two alike the older. Until
/// now either range may have been the one that tracked a texture there, so the other one takes all of the memory they share as
/// written: its textures are uploaded once more. Without that they would be clean by a range that has seen no write.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_dirty_remove(pool: *const c_void, size: usize) {
    let _held = LOCK.lock();
    let mut ended: Option<&Range> = None;
    for_each_live(|r| {
        let same = r.pool.load(Relaxed) == pool.addr() && r.size.load(Relaxed) == size;
        if same && ended.is_none_or(|e| r.born.load(Relaxed) < e.born.load(Relaxed)) {
            ended = Some(r);
        }
    });
    let Some(ended) = ended else { return };
    let failed = CALLS.failed.load(SeqCst);
    fault::before_host_write(ended.base(), ended.end() - ended.base());
    if CALLS.failed.load(SeqCst) != failed {
        ended.hand_over();
    }
    ended.live.store(false, Release);
    index::remove(ended);
    for_each_live(|r| {
        let own = r.pool.load(Relaxed);
        let start = own.max(pool.addr());
        let end = (own + r.size.load(Relaxed)).min(pool.addr() + size);
        if start < end {
            for page in r.page_of(start)..=r.page_of(end - 1) {
                r.written_unseen(page);
            }
        }
    });
}

/// A write fault, for the signal handler: whether the write can run again. `pc` is the instruction and `lr` its return address (0:
/// not known), for `DM_DIRTY_FAULT_SITES`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_dirty_fault(at: *const c_void, pc: u64, lr: u64) -> bool {
    fault::on_write_fault(at.addr(), pc, lr)
}

/// Before the host writes `[at, at + len)`: its pages are released.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_dirty_before_write(at: *mut c_void, len: usize) {
    fault::before_host_write(at.addr(), len);
}

/// Protects the pages of `[at, at + len)`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_dirty_protect(at: *const c_void, len: usize) {
    protect(at.addr(), len);
}

/// Releases the whole blocks inside `[at, at + len)`, the storage of a texture that is gone: the allocator's next use does not fault
/// there, nor release a live neighbour's pages with its run.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_dirty_unprotect_unused(at: *const c_void, len: usize) {
    let at = at.addr();
    if at == 0 || len == 0 || PAGE_SHIFT.load(Relaxed) == 0 {
        return;
    }
    let _held = LOCK.lock();
    let Some(range) = find(at, len) else { return };
    let page = 1usize << PAGE_SHIFT.load(Relaxed);
    let block = (BLOCK_MASK.load(SeqCst) + 1).max(page);
    let first = at.next_multiple_of(block).max(range.base());
    let end = ((at + len) & !(block - 1)).min(range.end());
    if first < end {
        range.release(range.page_of(first), range.page_of(end - 1), None);
    }
}

/// Releases every page of `[at, at + len)` and protects nothing more until [`pn_mem_dirty_unhold`].
///
/// For a swap of the pages under the tracker (the replay places a pool whose textures are already tracked, `vka_mem.c`): it reads
/// the protections, copies the pages and puts the protections back on the new ones, so a page protected or released meanwhile
/// would end with the wrong one for its state. With none of the range protected, faults and host writes change nothing there.
/// The holder must not wait for a thread that protects.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_dirty_hold(at: *const c_void, len: usize) {
    std::mem::forget(LOCK.lock());
    fault::before_host_write(at.addr(), len);
}

/// After [`pn_mem_dirty_hold`], by the same thread.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_dirty_unhold() {
    drop(Held(()));
}

/// Releases every page of every pool, so that the system can join the maps that `mprotect` split.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_dirty_release_all() {
    let _held = LOCK.lock();
    for_each_live(|range| {
        let pages = range.page_of(range.end());
        if pages > 0 {
            range.release(0, pages - 1, None);
        }
    });
}

/// Protections change in blocks of at least this many bytes from now on (a power of 2), whatever `DM_DIRTY_BLOCK_AT` says; the size in
/// force (0: by the page).
///
/// Blocks only grow. A coarser block's ends are ends of the finer ones too, so new splits only fall there. Pages that are protected
/// stay so until the next change of their block takes all of it.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_dirty_block_at_least(bytes: usize) -> usize {
    let mut held = LOCK.lock();
    let now = pn_mem_dirty_block_bytes();
    let shift = PAGE_SHIFT.load(Relaxed);
    if shift == 0 || bytes <= now || bytes <= 1 << shift || !bytes.is_power_of_two() {
        return now;
    }
    held.block_mask = bytes - 1;
    BLOCK_MASK.store(bytes - 1, SeqCst);
    let regions = held.first;
    drop(held);
    log(format_args!(
        "dirty-page tracking: in blocks of {} KiB from now on ({regions} regions protected so far)",
        bytes >> 10
    ));
    bytes
}

/// The size of the blocks protections change in; 0: by the page.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_dirty_block_bytes() -> usize {
    match BLOCK_MASK.load(SeqCst) {
        0 => 0,
        mask => mask + 1,
    }
}

/// The clock: an upload's stamp, taken before it protects and reads.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_dirty_now() -> u64 {
    CLOCK.load(SeqCst)
}

/// The tracked range that holds `[at, at + len)`, to be kept by a caller that asks often; null: none.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_dirty_span(at: *const c_void, len: usize) -> *const c_void {
    let range = find(at.addr(), len).filter(|_| len > 0);
    range.map_or(std::ptr::null(), |r| std::ptr::from_ref(r).cast())
}

/// Whether `[at, at + len)` was written after `stamp`, or is not tracked: rather one upload too many than old content.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_dirty_since(at: *const c_void, len: usize, stamp: u64) -> c_int {
    c_int::from(since(at.addr(), len, stamp))
}

/// As [`pn_mem_dirty_since`], through a range the caller kept.
///
/// # Safety
/// `span` must be null or from [`pn_mem_dirty_span`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_dirty_since_span(
    span: *const c_void,
    at: *const c_void,
    len: usize,
    stamp: u64,
) -> c_int {
    let at = at.addr();
    if len == 0 {
        return 0;
    }
    if at.checked_add(len).is_none() {
        return 1;
    }
    // SAFETY: the caller's contract.
    let Some(range) = (unsafe { kept(span, at, len) }) else {
        return c_int::from(!clean_side_by_side(at, len, stamp));
    };
    if stamp < range.born.load(Relaxed) {
        return 1;
    }
    let (first, last) = (range.page_of(at), range.page_of(at + len - 1));
    c_int::from(written(range, first, last, stamp, false).is_some())
}

/// The part of `[at, at + len)` written after `stamp`, by pages, as offsets from `at`; 0: none. Memory that is not tracked: all of it.
///
/// # Safety
/// As for [`pn_mem_dirty_since_span`]; `lo` and `hi` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_dirty_bounds_since(
    span: *const c_void,
    at: *const c_void,
    len: usize,
    stamp: u64,
    lo: *mut usize,
    hi: *mut usize,
) -> c_int {
    let at = at.addr();
    // SAFETY: the caller's contract.
    let (lo, hi) = unsafe { (&mut *lo, &mut *hi) };
    (*lo, *hi) = (0, len);
    if len == 0 {
        return 0;
    }
    // SAFETY: the caller's contract.
    let Some(range) = (unsafe { kept(span, at, len) }) else {
        return 1;
    };
    if stamp < range.born.load(Relaxed) {
        return 1;
    }
    let (first, last) = (range.page_of(at), range.page_of(at + len - 1));
    let Some(first) = written(range, first, last, stamp, false) else {
        return 0;
    };
    let last = if first == last {
        first
    } else {
        written(range, first + 1, last, stamp, true).unwrap_or(first)
    };
    *lo = range.address(first).saturating_sub(at);
    *hi = (range.address(last + 1) - at).min(len);
    1
}

/// Exact 64-bit mask of 4 KiB pages in `[at, at + len)` (relative to `at`) that were written after `stamp`.
///
/// Conservative on untracked spans, ranges registered after `stamp`, overflow, or spans longer than 64 pages (256 KiB): sets all
/// valid page bits (or `!0` when longer than 64 pages).
///
/// # Safety
/// `span` must be null or from [`pn_mem_dirty_span`].
pub unsafe fn mask_since_span(
    span: *const c_void,
    at: *const c_void,
    len: usize,
    stamp: u64,
) -> u64 {
    const SHADOW_PAGE: usize = 4096;
    const MAX_PAGES: usize = 64;
    if len == 0 {
        return 0;
    }
    let at = at.addr();
    let Some(end) = at.checked_add(len) else {
        return !0;
    };
    let count = len.div_ceil(SHADOW_PAGE);
    if count > MAX_PAGES {
        return !0;
    }
    let valid = if count == MAX_PAGES {
        !0
    } else {
        (1u64 << count) - 1
    };
    // SAFETY: the caller's contract.
    let Some(range) = (unsafe { kept(span, at, len) }) else {
        return valid;
    };
    if stamp < range.born.load(Relaxed) || PAGE_SHIFT.load(Relaxed) == 0 {
        return valid;
    }
    let skip_chunks = SKIP_CHUNKS.get().is_some_and(|skip| skip() != 0);
    if skip_chunks && range.latest.load(SeqCst) <= stamp {
        return 0;
    }
    let pages = range.pages();
    let (first, last) = (range.page_of(at), range.page_of(end - 1));
    let mut mask = 0u64;
    let mut hp = first;
    while hp <= last {
        if skip_chunks && hp & (CHUNK - 1) == 0 {
            let chunk_ok = pages
                .latest
                .get(hp >> CHUNK_SHIFT)
                .is_some_and(|l| l.load(SeqCst) <= stamp);
            if chunk_ok {
                hp = (hp + CHUNK).min(last + 1);
                continue;
            }
        }
        let Some(w) = pages.written.get(hp) else {
            return valid;
        };
        if w.load(SeqCst) > stamp {
            let hp_lo = range.address(hp).max(at) - at;
            let hp_hi = range.address(hp + 1).min(end) - at;
            if hp_hi > hp_lo {
                let bit_lo = hp_lo / SHADOW_PAGE;
                let bit_hi = (hp_hi - 1) / SHADOW_PAGE;
                let bits = bit_hi - bit_lo + 1;
                let run = if bits >= MAX_PAGES {
                    !0
                } else {
                    ((1u64 << bits) - 1) << bit_lo
                };
                mask |= run;
            }
        }
        hp += 1;
    }
    mask & valid
}

/// The pages released by the game's write faults, and before the host's writes.
///
/// # Safety
/// The pointers must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_dirty_stats(faults: *mut u64, prepared: *mut u64) {
    // SAFETY: the caller's contract.
    unsafe {
        *faults = fault::FAULTED.load(SeqCst);
        *prepared = fault::PREPARED.load(SeqCst);
    }
}

/// This module's `mprotect` calls, their pages and their time.
///
/// # Safety
/// The pointers must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_dirty_mp_stats(calls: *mut u64, pages: *mut u64, ns: *mut u64) {
    // SAFETY: the caller's contract.
    unsafe {
        *calls = CALLS.calls.load(Relaxed);
        *pages = CALLS.pages.load(Relaxed);
        *ns = CALLS.ns.load(Relaxed);
    }
}

/// How many of them failed, and the last one's `errno`.
///
/// # Safety
/// The pointers must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_dirty_mp_fail(fails: *mut u64, error: *mut c_int) {
    // SAFETY: the caller's contract.
    unsafe {
        *fails = CALLS.failed.load(SeqCst);
        *error = CALLS.errno.load(SeqCst);
    }
}

/// An error's text, as `strerror` has it.
fn error_text(error: c_int) -> &'static str {
    // SAFETY: a C string of the library's.
    let text = unsafe { CStr::from_ptr(libc::strerror(error.max(0))) };
    text.to_str().unwrap_or("?")
}
