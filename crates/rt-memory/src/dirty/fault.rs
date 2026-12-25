// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The part of the tracker that runs in the fault signal.
//!
//! **The rule of this file:** any of it may run in a signal handler that interrupted any other code, the allocator and a holder
//! of any lock included. So there are only atomics, `mprotect`, `clock_gettime` and `sched_yield` here: no lock, no allocation,
//! no log line, and no way to a panic (no indexing, no `unwrap`, no formatting). `tests/test_dirty_fault_path.py` checks that in
//! the compiled code.
//!
//! **A page's state and its protection.** Who changes a protection sets the state to [`BUSY`] first and the final state only
//! after `mprotect` is done; others wait. So a page that is [`NONE`] is always writable, one that is [`PROTECTED`] always
//! read-only. Before, protecting was "note it, then `mprotect`". In between, another thread's release before a write (a movie
//! decoder writing a frame, a file read) could set the state back, and the `mprotect` then left a read-only page with the state
//! of a writable one: a game thread that wrote it was sent back to the write forever, and a system call that read into it failed
//! with EFAULT.
//!
//! **There is one way back to writable:** [`Range::make_writable`]. What a write must wait for goes there, and what a page has to
//! remember for it beside its state goes to [`Pages`].

use super::index::over;
use libc::{PROT_READ, PROT_WRITE, c_int};
use std::ops::Range as Span;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicPtr, AtomicU8, AtomicU32, AtomicU64, AtomicUsize,
    Ordering::Acquire, Ordering::Relaxed, Ordering::SeqCst,
};

pub(super) const NONE: u8 = 0;
pub(super) const PROTECTED: u8 = 1;
/// A thread is changing the page's protection: one `mprotect` at most, and a few atomics.
pub(super) const BUSY: u8 = 2;
/// The longest wait for a busy page. The fault is then not claimed, and the crash report says why.
pub(super) const BUSY_MS: u64 = 2000;

/// The generation of a page whose protection failed: it is writable and never faults, so no write to it is seen. It is above
/// every stamp: each texture over it counts as written at every check, until a later protection succeeds and stamps it.
pub(super) const UNSEEN: u64 = u64::MAX;

/// Pages of a chunk that has a bound of its own for their generations.
pub(super) const CHUNK: usize = 1 << CHUNK_SHIFT;
pub(super) const CHUNK_SHIFT: u32 = 6;

/// What is kept of each page of a range. It is never freed: a handler may still read an old one.
#[derive(Default)]
pub(super) struct Pages {
    pub state: &'static [AtomicU8],
    /// Whether it was ever protected.
    pub ever: &'static [AtomicBool],
    /// The clock at its last write; 0: none was seen.
    pub written: &'static [AtomicU64],
    /// By chunk: the latest of `written`, or more. Raised with every stamp, before the page counts as writable, and never lowered, so
    /// a check whose stamp is at or past it can skip the chunk.
    pub latest: &'static [AtomicU64],
}

static NO_PAGES: Pages = Pages {
    state: &[],
    ever: &[],
    written: &[],
    latest: &[],
};

/// A memory pool, by whole host pages.
///
/// Pools are aligned to 4 KB only and host pages may have 16: neighbours share their first and last page. So a texture is tracked
/// by a range that holds all of it, a write releases and stamps its page in every range, and a pool's end is found by its
/// exact start. Before, the first range with the address was taken: two of Super Mario Bros. Wonder's textures, in a pool that
/// shares its first page with a small one, counted as untracked and were uploaded at every use, about 6 MB a frame.
#[derive(Default)]
pub(super) struct Range {
    pub base: AtomicUsize,
    pub end: AtomicUsize,
    /// The pool's own start and size.
    pub pool: AtomicUsize,
    pub size: AtomicUsize,
    pub pages: AtomicPtr<Pages>,
    pub live: AtomicBool,
    /// Its place among the ranges, the same for ever.
    pub slot: AtomicUsize,
    /// A protection in it failed (said once).
    pub failed: AtomicBool,
    /// The clock when the range began. A stamp from before counts as written: the pages' generations started at 0 then, and the game
    /// may have written the memory between two pools without a fault.
    pub born: AtomicU64,
    /// As [`Pages::latest`], for the whole range.
    pub latest: AtomicU64,
}

/// The ranges, in blocks that are never moved or freed. A pool past the end is not tracked: its textures count as written.
/// Breath of the Wild has 4,006 pools in its first shrine. An ended range's slot is used again.
pub(super) const BLOCK: usize = 1024;
pub(super) static BLOCKS: [AtomicPtr<Range>; 256] =
    [const { AtomicPtr::new(std::ptr::null_mut()) }; 256];
/// The slots in use. A block is published before a slot in it counts.
pub(super) static USED: AtomicUsize = AtomicUsize::new(0);

/// The host's page size as a power of 2; 0: no pool yet.
pub(super) static PAGE_SHIFT: AtomicU32 = AtomicU32::new(0);
/// Protections change in blocks of this many bytes, less 1 (`DM_DIRTY_BLOCK_KB`; 0: by the page).
///
/// Android's GPU memory is mapped by the kernel's driver, and such maps never join again once `mprotect` split them. Page by page
/// that left a map per page ever protected: Mario Kart World reached the system's limit of 65,530 (39,726 of them single pages
/// of `/kgsl-3d0`), and from then on every allocation failed. In blocks, splits only fall on the blocks' ends. The cost is on
/// the safe side: a write stamps its whole block, so a texture beside the written one may be uploaded again.
pub(super) static BLOCK_MASK: AtomicUsize = AtomicUsize::new(0);
/// The most pages a fault releases each way beside the faulting one (`DM_DIRTY_FAULT_RUN_KB`).
///
/// A page made writable in the middle of a read-only stretch leaves two more maps, see above: Kirby and the Forgotten Land
/// overwrites hundreds of MiB of texture storage when it loads an area (60,864 faults in 10 s) and passed the limit. A whole run
/// is the stretch of one protection, so its release splits nothing. The bound is for a write beside many textures.
pub(super) static FAULT_RUN: AtomicUsize = AtomicUsize::new(256);

/// The clock of the generations.
pub(super) static CLOCK: AtomicU64 = AtomicU64::new(1);
/// The pages released by faults, and before the host's writes.
pub(super) static FAULTED: AtomicU64 = AtomicU64::new(0);
pub(super) static PREPARED: AtomicU64 = AtomicU64::new(0);
/// A page whose wait took too long; 0: none.
pub(super) static STUCK: AtomicUsize = AtomicUsize::new(0);

/// This module's `mprotect` calls, their pages and time, and the failed ones with the last one's arguments.
pub(super) struct Calls {
    pub calls: AtomicU64,
    pub pages: AtomicU64,
    pub ns: AtomicU64,
    pub failed: AtomicU64,
    pub errno: AtomicI32,
    pub at: AtomicUsize,
    pub len: AtomicUsize,
    pub protection: AtomicI32,
}

pub(super) static CALLS: Calls = Calls {
    calls: AtomicU64::new(0),
    pages: AtomicU64::new(0),
    ns: AtomicU64::new(0),
    failed: AtomicU64::new(0),
    errno: AtomicI32::new(0),
    at: AtomicUsize::new(0),
    len: AtomicUsize::new(0),
    protection: AtomicI32::new(0),
};

/// `DM_DIRTY_FAULT_SITES`: the code that writes into protected storage.
#[derive(Default)]
pub(super) struct Site {
    /// The instruction and its return address.
    pub pc: AtomicU64,
    pub lr: AtomicU64,
    pub faults: AtomicU64,
    /// The pages its faults released.
    pub pages: AtomicU64,
}

pub(super) static SITES: [Site; 512] = [const {
    Site {
        pc: AtomicU64::new(0),
        lr: AtomicU64::new(0),
        faults: AtomicU64::new(0),
        pages: AtomicU64::new(0),
    }
}; 512];
pub(super) static SITES_ON: AtomicBool = AtomicBool::new(false);
/// Faults that found no place in the table.
pub(super) static SITES_LOST: AtomicU64 = AtomicU64::new(0);

pub(super) fn note_site(pc: u64, lr: u64, pages: usize) {
    let first = ((pc >> 2).wrapping_mul(2_654_435_761) as u32) as usize;
    let near = (first..first + 32).filter_map(|i| SITES.get(i % SITES.len()));
    for site in near {
        let taken = site.pc.compare_exchange(0, pc, SeqCst, Relaxed);
        if taken.is_ok() {
            site.lr.store(lr, Relaxed);
        }
        if taken.is_ok() || taken == Err(pc) {
            site.faults.fetch_add(1, Relaxed);
            site.pages.fetch_add(pages as u64, Relaxed);
            return;
        }
    }
    SITES_LOST.fetch_add(1, Relaxed);
}

pub(super) fn errno() -> *mut c_int {
    // SAFETY: the thread's own.
    #[cfg(target_os = "android")]
    unsafe {
        libc::__errno()
    }
    // SAFETY: as above.
    #[cfg(target_os = "macos")]
    unsafe {
        libc::__error()
    }
    // SAFETY: as above.
    #[cfg(not(any(target_os = "android", target_os = "macos")))]
    unsafe {
        libc::__errno_location()
    }
}

/// The monotonic clock, ns.
pub(super) fn now() -> u64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: room for the time.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    (t.tv_sec as u64)
        .wrapping_mul(1_000_000_000)
        .wrapping_add(t.tv_nsec as u64)
}

#[cfg(test)]
use super::tests::mprotect;
#[cfg(not(test))]
use libc::mprotect;

/// 0, or the error. The thread's `errno` stays as it was: the interrupted code may be reading it.
///
/// A page's state follows what this did, not what was asked. Until 2026-11-09 a failure was only counted and the pages were
/// marked protected anyway: they never faulted, every later write was missed, and their textures kept their first upload.
pub(super) fn change(at: usize, len: usize, protection: c_int) -> c_int {
    let errno = errno();
    let start = now();
    // SAFETY: `errno` is the thread's. The pages are a live pool's, whose memory the game lets the graphics layer watch.
    let error = unsafe {
        let before = *errno;
        let done = mprotect(std::ptr::with_exposed_provenance_mut(at), len, protection);
        let error = match (done, *errno) {
            (0, _) => 0,
            (_, 0) => -1,
            (_, error) => error,
        };
        *errno = before;
        error
    };
    if error != 0 {
        CALLS.errno.store(error, SeqCst);
        CALLS.at.store(at, SeqCst);
        CALLS.len.store(len, SeqCst);
        CALLS.protection.store(protection, SeqCst);
        CALLS.failed.fetch_add(1, SeqCst);
    }
    CALLS.ns.fetch_add(now().wrapping_sub(start), Relaxed);
    CALLS.calls.fetch_add(1, Relaxed);
    let pages = len >> PAGE_SHIFT.load(Relaxed);
    CALLS.pages.fetch_add(pages as u64, Relaxed);
    error
}

/// The first range for which `is`, the ended ones included.
pub(super) fn find_range(mut is: impl FnMut(&'static Range) -> bool) -> Option<&'static Range> {
    let mut left = USED.load(SeqCst);
    for block in &BLOCKS {
        // SAFETY: null, or a published block, which has `BLOCK` ranges and stays.
        let ranges = unsafe { block.load(Acquire).cast::<[Range; BLOCK]>().as_ref() }?;
        for range in ranges.iter().take(left) {
            if is(range) {
                return Some(range);
            }
        }
        left = left.saturating_sub(BLOCK);
        if left == 0 {
            break;
        }
    }
    None
}

pub(super) fn for_each_live(mut to: impl FnMut(&'static Range)) {
    find_range(|range| {
        if range.live.load(Acquire) {
            to(range);
        }
        false
    });
}

impl Range {
    pub fn base(&self) -> usize {
        self.base.load(Relaxed)
    }

    pub fn end(&self) -> usize {
        self.end.load(Relaxed)
    }

    pub fn pages(&self) -> &'static Pages {
        // SAFETY: null or a leaked one.
        unsafe { self.pages.load(Acquire).as_ref() }.unwrap_or(&NO_PAGES)
    }

    /// Whether it holds all of `[at, at + len)`.
    pub fn holds(&self, at: usize, len: usize) -> bool {
        at >= self.base() && at.wrapping_add(len) <= self.end()
    }

    pub fn page_of(&self, at: usize) -> usize {
        at.wrapping_sub(self.base()) >> PAGE_SHIFT.load(Relaxed)
    }

    pub fn address(&self, page: usize) -> usize {
        self.base().wrapping_add(page << PAGE_SHIFT.load(Relaxed))
    }

    /// The first and last page of `[at, end)` with the rest of their blocks, within the range.
    pub fn blocks(&self, at: usize, end: usize) -> (usize, usize) {
        let mask = BLOCK_MASK.load(SeqCst);
        let page = (1usize << PAGE_SHIFT.load(Relaxed)).wrapping_sub(1);
        let last = end.wrapping_sub(1);
        let first = (at & !page & !mask).max(self.base());
        let last = (last | page | mask).min(self.end().wrapping_sub(1));
        (self.page_of(first), self.page_of(last))
    }

    /// A page's state; [`NONE`] past the end.
    pub fn state(&self, page: usize) -> u8 {
        let state = self.pages().state.get(page);
        state.map_or(NONE, |s| s.load(SeqCst))
    }

    pub fn set_state(&self, page: usize, to: u8) {
        if let Some(state) = self.pages().state.get(page) {
            state.store(to, SeqCst);
        }
    }

    /// Makes the page [`BUSY`] if its state is `from`; otherwise what it is.
    pub fn take(&self, page: usize, from: u8) -> Result<(), u8> {
        let Some(state) = self.pages().state.get(page) else {
            return Err(NONE);
        };
        state
            .compare_exchange(from, BUSY, SeqCst, SeqCst)
            .map(|_| ())
    }

    /// Sets a page's generation, then what bounds it. A check between the two may miss it, so the clock moves once more afterwards
    /// ([`Range::stamp`]): what that check noted does not hold.
    pub fn set_written(&self, page: usize, clock: u64) {
        let pages = self.pages();
        if let Some(written) = pages.written.get(page) {
            written.store(clock, SeqCst);
        }
        if let Some(latest) = pages.latest.get(page >> CHUNK_SHIFT) {
            latest.fetch_max(clock, SeqCst);
        }
        self.latest.fetch_max(clock, SeqCst);
    }

    /// The page was written, or may be from now on.
    pub fn stamp(&self, page: usize) {
        self.set_written(page, CLOCK.fetch_add(1, SeqCst).wrapping_add(1));
        // Once more after the generation is stored: a check may have seen the new clock before it and noted "clean at this clock".
        // The page stays writable until the next upload protects it, so that note must not hold.
        CLOCK.fetch_add(1, SeqCst);
    }

    /// Makes pages writable that this thread holds as [`BUSY`]; false: they are as they were, or partly writable.
    ///
    /// **Every release of a protected page goes through here.** What a write to the page has to wait for (work of the GPU that still
    /// reads it) belongs before the `mprotect`, under this file's rule.
    fn make_writable(&self, pages: Span<usize>) -> bool {
        let at = self.address(pages.start);
        let len = self.address(pages.end).wrapping_sub(at);
        if change(at, len, PROT_READ | PROT_WRITE) != 0 {
            return false;
        }
        for page in pages {
            self.stamp(page);
            self.set_state(page, NONE);
        }
        true
    }

    /// Waits until the page is no longer [`BUSY`]; false: it took too long.
    pub fn wait(&self, page: usize) -> bool {
        let (mut since, mut looks) = (0, 0u32);
        while self.state(page) == BUSY {
            looks = looks.wrapping_add(1);
            if looks & 0x3ff != 0 {
                continue;
            }
            let now = now();
            if since == 0 {
                since = now;
            }
            if now.wrapping_sub(since) > BUSY_MS * 1_000_000 {
                STUCK.store(self.address(page), SeqCst);
                return false;
            }
            // SAFETY: takes nothing.
            unsafe { libc::sched_yield() };
        }
        true
    }

    /// Releases one page. False: it is not the tracker's (never protected), it stayed busy, or it could not be made writable: it
    /// stays [`PROTECTED`] then, and the fault goes to the crash report instead of back to the write forever.
    fn release_page(&self, page: usize, count: Option<&AtomicU64>) -> bool {
        loop {
            match self.take(page, PROTECTED) {
                Ok(()) => {
                    if !self.make_writable(page..page + 1) {
                        self.set_state(page, PROTECTED);
                        return false;
                    }
                    if let Some(count) = count {
                        count.fetch_add(1, SeqCst);
                    }
                    return true;
                }
                // Another thread was protecting it: it still has to be released then.
                Err(BUSY) if self.wait(page) => {}
                Err(BUSY) => return false,
                // Released by another thread between the fault and here: the write runs again.
                Err(_) => {
                    let written = self.pages().written.get(page);
                    return written.is_some_and(|w| w.load(SeqCst) != 0);
                }
            }
        }
    }

    /// Releases the pages `first..=last`, with one `mprotect` for each run of protected ones: a write over a whole texture used to
    /// make a system call per page, about 275 a frame in Link's Awakening. A page another thread is changing is handled alone,
    /// after the run so far is done, so that this thread waits with no busy page of its own.
    ///
    /// There is no way out early by a count of the range's protected pages: with one (#618) LEGO MARVEL Super Heroes drew its streets
    /// as noise in every run, without it in none, and why is open (`peanuts-docs/reference/nvn-objects.md`).
    ///
    /// The range may end and begin again as another pool's while a fault is in here, and `last` be of neither: it is cut at the pages
    /// there are.
    ///
    /// False: a page of them could not be made writable.
    pub fn release(&self, first: usize, last: usize, count: Option<&AtomicU64>) -> bool {
        let Some(most) = self.pages().state.len().checked_sub(1) else {
            return true;
        };
        let last = last.min(most);
        let (mut run, mut all) = (None, true);
        for page in first..=last.wrapping_add(1) {
            let mut state = if page <= last { self.state(page) } else { NONE };
            if state == PROTECTED {
                match self.take(page, PROTECTED) {
                    Ok(()) => {
                        run.get_or_insert(page);
                        continue;
                    }
                    Err(now) => state = now,
                }
            }
            if let Some(start) = run.take() {
                all &= self.release_run(start..page, count);
            }
            if state == BUSY {
                all &= self.release_page(page, count);
            }
        }
        all
    }

    fn release_run(&self, run: Span<usize>, count: Option<&AtomicU64>) -> bool {
        let pages = run.len();
        let mut released = pages;
        if !self.make_writable(run.clone()) {
            // Linux changes a protection map by map, so a part may be writable now: page by page, each with the state it ends up in.
            released = 0;
            for page in run {
                if self.make_writable(page..page + 1) {
                    released += 1;
                } else {
                    self.set_state(page, PROTECTED);
                }
            }
        }
        if let Some(count) = count {
            count.fetch_add(released as u64, SeqCst);
        }
        released == pages
    }

    /// Releases all the protected pages that lie together with `page`, which could not be made writable alone: a change inside a
    /// map splits it, and at the process's limit of maps (`vm.max_map_count`) that fails. The whole run is a map of its own or ends
    /// at a writable one that it joins, so it takes no new map. Pages nobody wrote are uploaded once more for it.
    ///
    /// shortcut: the run ends with the range; where the map goes on in a protected neighbour, its end still splits.
    fn release_whole_run(&self, page: usize, count: Option<&AtomicU64>) {
        let (first, last) = self.run_around(page, page, usize::MAX);
        self.release(first, last, count);
    }

    /// The run of protected pages around `first..=last`, at most `most` more each way.
    fn run_around(&self, first: usize, last: usize, most: usize) -> (usize, usize) {
        let pages = self.page_of(self.end());
        let (mut from, mut to) = (first, last);
        while from > 0 && first - from < most && self.state(from - 1) == PROTECTED {
            from -= 1;
        }
        while to + 1 < pages && to - last < most && self.state(to + 1) == PROTECTED {
            to += 1;
        }
        (from, to)
    }
}

/// A write fault at `at`, by the instruction `pc` with the return address `lr` (0: not known). True: the page is writable now, and
/// the write can run again.
///
/// Every range that shares the page is released: with one left protected, later writes would not fault and be missed there.
///
/// A page that is writable by every range's state and faulted all the same was released by another thread just now: the write runs
/// again. Where a range has it protected and cannot release it (at the process's limit of maps), no other range's state may claim
/// the fault, or the write would run into it forever: it goes to the crash report.
pub(super) fn on_write_fault(at: usize, pc: u64, lr: u64) -> bool {
    let (mut released, mut refused, mut open) = (false, false, false);
    over(at, at.saturating_add(1), |range| {
        let page = range.page_of(at);
        // A page this range never protected releases nothing around it.
        let protected = range.state(page) == PROTECTED;
        if protected {
            let (first, last) = range.blocks(at, at.wrapping_add(1));
            let (first, last) = range.run_around(first, last, FAULT_RUN.load(Relaxed));
            range.release(first, last, Some(&FAULTED));
            if pc != 0 && SITES_ON.load(Relaxed) {
                note_site(pc, lr, last.wrapping_sub(first).wrapping_add(1));
            }
        }
        // Where the run could not be released, the page alone is tried, then all that is protected around it.
        if range.state(page) == PROTECTED && !range.release_page(page, Some(&FAULTED)) {
            range.release_whole_run(page, Some(&FAULTED));
        }
        if !range.release_page(page, Some(&FAULTED)) {
            refused |= range.state(page) != NONE;
        } else if protected {
            released = true;
        } else {
            open = true;
        }
    });
    released || (open && !refused)
}

/// Before the host writes `[at, at + len)`: a system call that writes into a protected page fails instead of faulting.
pub(super) fn before_host_write(at: usize, len: usize) {
    let end = at.saturating_add(len);
    if len == 0 {
        return;
    }
    over(at, end, |range| {
        let (first, last) = range.blocks(at.max(range.base()), end.min(range.end()));
        if !range.release(first, last, Some(&PREPARED)) {
            for page in first..=last {
                if range.state(page) == PROTECTED {
                    range.release_whole_run(page, Some(&PREPARED));
                }
            }
        }
    });
}
