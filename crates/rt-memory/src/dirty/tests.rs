// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! With real pages and a real fault handler. The tests share the tracker, as the process's threads do; each has pools of its own.

use super::fault::{FAULT_RUN, Site, errno, note_site};
use super::*;
use std::cell::{Cell, RefCell};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, Once, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

const RW: c_int = PROT_READ | PROT_WRITE;

/// What a write to a protected page raises.
const FAULT: c_int = if cfg!(target_os = "macos") {
    libc::SIGBUS
} else {
    libc::SIGSEGV
};

#[derive(Clone, Copy, PartialEq)]
enum Fail {
    Nothing,
    /// Fails without an effect.
    Whole,
    /// Changes the first page, then fails, as Linux may.
    Partly,
    /// Fails strictly inside `[from, to)`, as Linux does where a map would have to split and the process has no map left.
    Inside(usize, usize),
}

type Before = Box<dyn FnOnce()>;

thread_local! {
    /// Which protection fails, and how.
    static FAIL: Cell<(Fail, c_int)> = const { Cell::new((Fail::Nothing, 0)) };
    /// Runs before this thread's next `mprotect` to read-only.
    static BEFORE: RefCell<Option<Before>> = const { RefCell::new(None) };
}

/// The tracker's `mprotect` in these tests.
pub(super) unsafe fn mprotect(at: *mut c_void, len: usize, protection: c_int) -> c_int {
    let (fail, of) = FAIL.get();
    if protection == PROT_READ
        && let Some(before) = BEFORE.take()
    {
        before();
    }
    // SAFETY: the caller's contract.
    unsafe {
        let inside = |from, to| at.addr() > from && at.addr() + len < to;
        if fail == Fail::Nothing
            || protection != of
            || matches!(fail, Fail::Inside(from, to) if !inside(from, to))
        {
            return libc::mprotect(at, len, protection);
        }
        if fail == Fail::Partly && len > page() {
            libc::mprotect(at, page(), protection);
        }
        *errno() = libc::ENOMEM;
    }
    -1
}

fn page() -> usize {
    // SAFETY: a question.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
}

extern "C" fn skip_chunks() -> c_int {
    // Every other check, so that both ways are used.
    static N: AtomicUsize = AtomicUsize::new(0);
    (N.fetch_add(1, Ordering::Relaxed) % 2) as c_int
}

extern "C" fn on_segv(_: c_int, info: *mut libc::siginfo_t, _: *mut c_void) {
    // SAFETY: the kernel's.
    let at = unsafe { (*info).si_addr() };
    if !pn_mem_dirty_fault(at, 0, 0) {
        // SAFETY: the write faults again, and the process ends.
        unsafe { libc::signal(FAULT, libc::SIG_DFL) };
    }
}

fn start() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let setup = PnMemDirtySetup {
            block_kb: 64,
            block_at: u64::MAX,
            fault_run_kb: 0,
            fault_sites: false,
            skip_chunks,
        };
        // SAFETY: a handler for the process.
        unsafe {
            pn_mem_dirty_start(&setup);
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_segv as *const () as usize;
            action.sa_flags = libc::SA_SIGINFO;
            libc::sigaction(FAULT, &action, ptr::null_mut());
        }
    });
}

/// Memory of whole pages, and a pool over a part of it.
struct Memory {
    at: *mut u8,
    pages: usize,
}

impl Memory {
    fn new(pages: usize) -> Self {
        start();
        let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
        // SAFETY: new memory.
        let at = unsafe { libc::mmap(ptr::null_mut(), pages * page(), RW, flags, -1, 0) };
        assert_ne!(at, libc::MAP_FAILED);
        Self {
            at: at.cast(),
            pages,
        }
    }

    fn pool(pages: usize) -> Self {
        let memory = Self::new(pages);
        pn_mem_dirty_add(memory.at.cast(), pages * page());
        memory
    }

    fn page(&self, i: usize) -> *mut c_void {
        self.at.wrapping_add(i * page()).cast()
    }

    fn protect(&self, first: usize, pages: usize) -> u64 {
        let stamp = pn_mem_dirty_now();
        pn_mem_dirty_protect(self.page(first), pages * page());
        stamp
    }

    /// As the game: through the fault handler where the page is protected.
    fn write(&self, i: usize) {
        // SAFETY: this memory's.
        unsafe { self.page(i).cast::<u8>().write_volatile(1) };
    }

    fn since(&self, first: usize, pages: usize, stamp: u64) -> bool {
        pn_mem_dirty_since(self.page(first), pages * page(), stamp) != 0
    }

    fn range(&self) -> &'static Range {
        find(self.at.addr(), page()).unwrap()
    }

    fn states(&self) -> Vec<u8> {
        (0..self.pages).map(|i| self.range().state(i)).collect()
    }

    /// Whether the kernel can write the page: a system call fails there instead of faulting.
    fn writable(&self, i: usize) -> bool {
        // SAFETY: a byte of this memory, from a file of zeros.
        unsafe {
            let zero = libc::open(c"/dev/zero".as_ptr(), libc::O_RDONLY);
            let read = libc::read(zero, self.page(i), 1);
            libc::close(zero);
            read == 1
        }
    }
}

/// The range of the pool that starts there. Where pools share a page, [`find`] gives the one whose slot comes first, and which slot
/// a pool gets depends on the pools other tests have ended.
fn range_of(pool: *const c_void) -> &'static Range {
    find_range(|r| r.live.load(SeqCst) && r.pool.load(Relaxed) == pool.addr()).unwrap()
}

impl Drop for Memory {
    fn drop(&mut self) {
        pn_mem_dirty_remove(self.at.cast(), self.pages * page());
        // The next test's memory may be at the same place.
        let (at, end) = (self.page(0).addr(), self.page(self.pages).addr());
        let left = find_range(|r| r.live.load(SeqCst) && r.base() < end && at < r.end());
        assert!(thread::panicking() || left.is_none(), "a pool is left");
        // SAFETY: nobody uses it any more.
        unsafe { libc::munmap(self.at.cast(), self.pages * page()) };
    }
}

/// The failures are counted for the process: whoever makes some, or reads the count twice, does it alone.
fn failures() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn failing<T>(how: Fail, protection: c_int, run: impl FnOnce() -> T) -> T {
    let _alone = failures();
    FAIL.set((how, protection));
    let made = run();
    FAIL.set((Fail::Nothing, 0));
    made
}

#[test]
fn dirty_bounds_include_the_first_hit_once_and_clip_the_last_page() {
    let m = Memory::pool(4);
    let stamp = m.protect(0, 4);
    let bounds = |first, len| {
        let (mut lo, mut hi) = (0, 0);
        // SAFETY: both outputs are writable and the pool covers the query.
        let found = unsafe {
            pn_mem_dirty_bounds_since(ptr::null(), m.page(first), len, stamp, &mut lo, &mut hi)
        };
        (found, lo, hi)
    };
    m.write(1);
    assert_eq!(bounds(1, 17), (1, 0, 17));
    assert_eq!(bounds(0, 4 * page()), (1, page(), 2 * page()));
    m.write(3);
    assert_eq!(bounds(0, 3 * page() + 7), (1, page(), 3 * page() + 7));
}

#[test]
fn a_write_is_seen_and_ends_the_protection_of_its_page() {
    let m = Memory::pool(4);
    let stamp = m.protect(0, 4);
    assert!(!m.since(0, 4, stamp));
    m.write(2);
    assert_eq!(m.states(), [PROTECTED, PROTECTED, NONE, PROTECTED]);
    assert_eq!(
        [0, 1, 2, 3].map(|i| m.since(i, 1, stamp)),
        [false, false, true, false]
    );
    assert!(!m.since(0, 4, pn_mem_dirty_now()));
    // SAFETY: room for both.
    unsafe {
        let (mut lo, mut hi) = (0, 0);
        let at = m.page(0).wrapping_byte_add(8);
        let len = 4 * page() - 8;
        let found = pn_mem_dirty_bounds_since(ptr::null(), at, len, stamp, &mut lo, &mut hi);
        assert_eq!((found, lo, hi), (1, 2 * page() - 8, 3 * page() - 8));
    }
}

#[test]
fn a_stamp_taken_after_the_protection_misses_a_write_during_the_upload() {
    let m = Memory::pool(1);
    let before = m.protect(0, 1);
    m.write(0);
    let after = pn_mem_dirty_now();
    m.write(0); // no fault: the page is writable
    assert_eq!(
        [before, after].map(|stamp| m.since(0, 1, stamp)),
        [true, false]
    );
}

#[test]
fn a_host_write_waits_for_a_protection_in_progress() {
    let m = Memory::pool(2);
    let at = m.page(0).addr();
    let (ready, done) = (mpsc::channel(), mpsc::channel());
    let writer = thread::spawn(move || {
        ready.1.recv().unwrap();
        pn_mem_dirty_before_write(ptr::without_provenance_mut(at), 16);
        let _ = done.0.send(());
    });
    let go = ready.0;
    // The state says busy and the `mprotect` has not landed: the writer comes in, and must still wait after 50 ms.
    BEFORE.set(Some(Box::new(move || {
        go.send(()).unwrap();
        assert!(done.1.recv_timeout(Duration::from_millis(50)).is_err());
    })));
    let stamp = m.protect(0, 2);
    writer.join().unwrap();
    assert_eq!(m.states(), [NONE, PROTECTED]);
    assert!(m.writable(0) && !m.writable(1));
    assert!(m.since(0, 1, stamp));
}

#[test]
fn a_protection_waits_for_a_release_in_progress() {
    let m = Memory::pool(1);
    m.protect(0, 1);
    let range = m.range();
    range.take(0, PROTECTED).unwrap();
    // SAFETY: what a release does before the generation and the state.
    unsafe { libc::mprotect(m.page(0), page(), RW) };
    range.set_written(0, CLOCK.fetch_add(1, SeqCst) + 1);
    let other = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        range.set_state(0, NONE);
    });
    let stamp = m.protect(0, 1);
    other.join().unwrap();
    assert_eq!(m.states(), [PROTECTED]);
    assert!(!m.since(0, 1, stamp));
    m.write(0);
    assert!(m.since(0, 1, stamp));
}

#[test]
fn a_pool_does_not_end_while_it_is_being_protected() {
    let m = Memory::pool(1);
    let at = m.page(0).addr();
    let (go, ready) = mpsc::channel();
    let end = thread::spawn(move || {
        ready.recv().unwrap();
        pn_mem_dirty_remove(ptr::without_provenance(at), page());
    });
    BEFORE.set(Some(Box::new(move || {
        go.send(()).unwrap();
        thread::sleep(Duration::from_millis(50));
    })));
    m.protect(0, 1);
    end.join().unwrap();
    assert!(m.writable(0));
    assert!(pn_mem_dirty_span(m.page(0), 1).is_null());
}

#[test]
fn a_release_moves_the_clock_again_after_the_generation() {
    let m = Memory::pool(1);
    m.protect(0, 1);
    let before = CLOCK.load(SeqCst);
    m.range().stamp(0);
    let written = m.range().pages().written[0].load(SeqCst);
    assert!(written > before && pn_mem_dirty_now() > written);
}

#[test]
fn pages_whose_protection_failed_count_as_written_until_one_succeeds() {
    let m = Memory::pool(4);
    for how in [Fail::Whole, Fail::Partly] {
        let stamp = failing(how, PROT_READ, || m.protect(0, 4));
        assert_eq!(m.states(), [NONE; 4]);
        assert!((0..4).all(|i| m.writable(i)));
        assert!(m.since(0, 4, stamp) && m.since(3, 1, pn_mem_dirty_now()));
        let stamp = m.protect(0, 4);
        assert_eq!(m.states(), [PROTECTED; 4]);
        assert!(m.since(0, 4, stamp), "one more upload");
        let stamp = pn_mem_dirty_now();
        assert!(!m.since(0, 4, stamp));
        m.write(1);
        assert!(m.since(0, 4, stamp));
        pn_mem_dirty_before_write(m.page(0), 4 * page());
    }
}

#[test]
fn pages_whose_release_failed_stay_protected() {
    let m = Memory::pool(4);
    let stamp = m.protect(0, 4);
    let release = |i| pn_mem_dirty_before_write(m.page(i), 16);
    failing(Fail::Whole, RW, || release(1));
    assert_eq!(m.states(), [PROTECTED; 4]);
    assert!(!m.writable(1) && !m.since(0, 4, stamp));
    failing(Fail::Whole, RW, || {
        assert!(
            !pn_mem_dirty_fault(m.page(1), 0, 0),
            "not claimed: no endless fault"
        );
    });
    release(1);
    assert!(m.writable(1) && m.since(1, 1, stamp));
    assert_eq!(m.states(), [PROTECTED, NONE, PROTECTED, PROTECTED]);
}

#[test]
fn a_page_whose_map_cannot_be_split_is_released_with_all_around_it() {
    let pages = 2 * FAULT_RUN.load(Relaxed) + 9;
    let m = Memory::pool(pages);
    let no_map_left = Fail::Inside(m.page(0).addr(), m.page(pages).addr());
    let stamp = m.protect(0, pages);
    failing(no_map_left, RW, || {
        assert!(pn_mem_dirty_fault(m.page(pages / 2), 0, 0), "not a crash");
    });
    assert!(m.writable(pages / 2) && m.since(pages / 2, 1, stamp));
    assert_eq!(m.states(), vec![NONE; pages]);
    let stamp = m.protect(0, pages);
    failing(no_map_left, RW, || {
        pn_mem_dirty_before_write(m.page(pages / 2), 16);
    });
    assert!(m.writable(pages / 2) && m.since(pages / 2, 1, stamp));
}

#[test]
fn pools_that_share_a_page_are_released_and_ended_apart() {
    let m = Memory::new(3);
    let size = page();
    // The first pool ends inside page 0, the second one begins there.
    let (a, b) = (m.page(0), m.page(1).wrapping_byte_sub(1024));
    pn_mem_dirty_add(a, size - 1024);
    pn_mem_dirty_add(b, 2 * size);
    let texture = size + 512;
    let protect = || {
        let stamp = pn_mem_dirty_now();
        pn_mem_dirty_protect(b, texture);
        stamp
    };
    let written = |stamp| pn_mem_dirty_since(b, texture, stamp) != 0;
    let stamp = protect();
    assert!(!written(stamp));
    m.write(0); // the first pool's part
    assert!(written(stamp));
    let stamp = protect();
    pn_mem_dirty_before_write(a, 32);
    assert!(written(stamp));
    pn_mem_dirty_remove(b, 2 * size);
    assert!(!pn_mem_dirty_span(a, size - 1024).is_null());
    assert!(pn_mem_dirty_span(b, texture).is_null());
    assert!(written(pn_mem_dirty_now()), "not tracked");
    pn_mem_dirty_remove(a, size - 1024);
}

#[test]
fn a_protection_a_pool_left_behind_does_not_hang_the_next_write() {
    let m = Memory::new(2);
    let half = page() / 2;
    // The first pool has half of page 0 and has seen a write to it; the other one has the rest and page 1.
    let (first, other) = (m.page(0), m.page(0).wrapping_byte_add(half));
    let size = half + page();
    pn_mem_dirty_add(first, half);
    pn_mem_dirty_protect(first, half);
    m.write(0);
    let leave = || {
        pn_mem_dirty_add(other, size);
        pn_mem_dirty_protect(other, size);
        failing(Fail::Whole, RW, || pn_mem_dirty_remove(other, size));
        // It has the page as protected from now on, so the next write is released as any other.
        assert!(!m.writable(0) && find(first.addr(), half).unwrap().state(0) == PROTECTED);
    };
    leave();
    let stamp = pn_mem_dirty_now();
    m.write(0);
    assert!(m.writable(0) && pn_mem_dirty_since(first, half, stamp) != 0);

    // Where the page cannot be made writable, the fault is not claimed: with a pool that ended, and with a live one.
    let claimed = || pn_mem_dirty_fault(first, 0, 0);
    leave();
    assert!(!failing(Fail::Whole, RW, claimed) && claimed());
    pn_mem_dirty_add(other, size);
    pn_mem_dirty_protect(other, size);
    assert!(!failing(Fail::Whole, RW, claimed) && claimed());
    assert!(m.writable(0));
    pn_mem_dirty_remove(other, size);
    pn_mem_dirty_remove(first, half);
}

#[test]
fn a_page_released_while_its_pool_ends_is_not_handed_over() {
    let m = Memory::new(2);
    let half = page() / 2;
    let (first, other) = (m.page(0), m.page(0).wrapping_byte_add(half));
    let size = half + page();
    pn_mem_dirty_add(first, half);
    pn_mem_dirty_add(other, size);
    let ranges = [first, other].map(|pool| range_of(pool));
    pn_mem_dirty_protect(other, size);
    assert_eq!(ranges.map(|r| r.state(0)), [NONE, PROTECTED]);
    // Another thread's release made the page writable, and has not come to this range yet.
    // SAFETY: this memory's.
    unsafe { libc::mprotect(m.page(0), page(), RW) };
    failing(Fail::Whole, PROT_READ, || ranges[1].hand_over());
    assert_eq!(ranges.map(|r| r.state(0)), [NONE; 2]);
    assert!(m.writable(0));
    pn_mem_dirty_remove(other, size);
    pn_mem_dirty_remove(first, half);
}

#[test]
fn a_release_ends_at_the_last_page_there_is() {
    let m = Memory::pool(4);
    m.protect(0, 4);
    // What a fault computes from the start of one pool and the end of another in the same slot.
    m.range().release(1, usize::MAX >> 12, None);
    assert_eq!(m.states(), [PROTECTED, NONE, NONE, NONE]);
    Range::default().release(0, usize::MAX >> 12, None);
}

#[test]
fn a_pool_over_an_earlier_ones_memory_counts_older_stamps_as_written() {
    let m = Memory::pool(200);
    let span = pn_mem_dirty_span(m.page(0), 200 * page());
    let old = m.protect(0, 200);
    m.write(150);
    pn_mem_dirty_remove(m.page(0), 200 * page());
    pn_mem_dirty_add(m.page(0), 200 * page());
    let new = m.protect(0, 200);
    // SAFETY: from `pn_mem_dirty_span`.
    let since =
        |stamp| unsafe { pn_mem_dirty_since_span(span, m.page(0), 200 * page(), stamp) != 0 };
    assert_eq!([old, new].map(since), [true, false]);
    m.write(199);
    assert!(since(new));
}

#[test]
fn an_old_pools_end_leaves_the_new_one_over_its_memory() {
    for (old, new) in [(4, 8), (8, 4), (6, 6)] {
        let m = Memory::new(8);
        let of = |pages: usize| (m.at.cast::<c_void>(), pages * page());
        pn_mem_dirty_add(of(old).0, of(old).1);
        let before = m.protect(0, 2);
        pn_mem_dirty_add(of(new).0, of(new).1);
        // Tracked by the range that is found first: the old pool's, unless a slot before it came free just now.
        let during = m.protect(0, 4);
        pn_mem_dirty_remove(of(old).0, of(old).1);
        assert!(m.since(0, 2, before), "uploaded once more");
        assert!(m.since(0, 4, during), "uploaded once more");
        let range = m.range();
        assert_eq!(
            range.end() - range.base(),
            of(new).1,
            "{old} and {new} pages"
        );
        let stamp = m.protect(0, new);
        assert!(!m.since(0, new, stamp));
        m.write(new - 1);
        assert!(m.since(0, new, stamp));
        pn_mem_dirty_remove(of(new).0, of(new).1);
        assert!(pn_mem_dirty_span(m.page(0), 1).is_null());
    }
}

#[test]
fn many_pools_are_tracked_at_once() {
    let pools: Vec<_> = (0..3000).map(|_| Memory::pool(1)).collect();
    let last = pools.last().unwrap();
    let stamp = last.protect(0, 1);
    assert!(!last.since(0, 1, stamp));
    last.write(0);
    assert!(last.since(0, 1, stamp));
}

#[test]
fn unused_storage_is_released_but_not_its_neighbours() {
    let m = Memory::pool(8);
    m.protect(1, 4);
    let at = m.page(2).wrapping_byte_sub(100);
    pn_mem_dirty_unprotect_unused(at, 2 * page() + 200);
    let mut states = [NONE; 8];
    (states[1], states[4]) = (PROTECTED, PROTECTED);
    assert_eq!(m.states(), states);
}

#[test]
fn nothing_is_protected_while_the_tracker_is_held() {
    let m = Memory::pool(2);
    m.protect(0, 2);
    pn_mem_dirty_hold(m.page(0), 2 * page());
    assert_eq!(m.states(), [NONE; 2]);
    let at = m.page(0).addr();
    let other = thread::spawn(move || {
        pn_mem_dirty_protect(ptr::without_provenance(at), page());
    });
    thread::sleep(Duration::from_millis(30));
    assert_eq!(m.states(), [NONE; 2]);
    pn_mem_dirty_unhold();
    other.join().unwrap();
    assert_eq!(m.states(), [PROTECTED, NONE]);
}

#[test]
fn threads_that_protect_write_and_prepare_lose_no_write() {
    const ROUNDS: usize = 3000;
    let m = Memory::pool(4);
    let stamp = pn_mem_dirty_now();
    let at = m.at.expose_provenance();
    let page_at = move |i: usize| at + (i % 4) * page();
    let run =
        |of: fn(usize, usize)| thread::spawn(move || (0..ROUNDS).for_each(|i| of(i, page_at(i))));
    let threads = [
        run(|_, at| pn_mem_dirty_protect(ptr::without_provenance(at), page())),
        // A read-only page that is noted as writable would send this write back here forever.
        // SAFETY: the pool's memory, which outlives the threads.
        run(|_, at| unsafe { ptr::with_exposed_provenance_mut::<u8>(at).write_volatile(1) }),
        run(|i, at| pn_mem_dirty_before_write(ptr::without_provenance_mut(at), 1 + i % 64)),
    ];
    threads.into_iter().for_each(|t| t.join().unwrap());
    pn_mem_dirty_before_write(m.page(0), 4 * page());
    assert_eq!(m.states(), [NONE; 4]);
    assert!((0..4).all(|i| m.writable(i)));
    assert!(m.since(0, 4, stamp));
}

#[test]
fn the_report_names_a_pages_state_and_cuts_at_the_buffers_end() {
    let m = Memory::pool(3);
    let stamp = m.protect(0, 2);
    let span = pn_mem_dirty_span(m.page(0), page());
    let text = |n: usize| {
        let mut to = vec![1u8; n];
        // SAFETY: room for `n` bytes.
        unsafe {
            pn_mem_dirty_debug(
                span,
                m.page(0),
                3 * page(),
                stamp,
                to.as_mut_ptr().cast(),
                n,
            );
        }
        CStr::from_bytes_until_nul(&to)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned()
    };
    let _no_more = failures();
    let whole = text(700);
    assert!(
        whole.contains("(live, ") && whole.contains("3 pages: 2 protected, 1 writable, 0 busy")
    );
    assert_eq!(text(40), whole[..39]);
}

#[test]
fn a_fault_site_counts_its_faults_and_pages() {
    let (pc, lr) = (0x7100_1234_5678, 0x7100_0000_1000);
    note_site(pc, lr, 3);
    note_site(pc, lr, 1);
    let of = |s: &Site| {
        (
            s.lr.load(Relaxed),
            s.faults.load(Relaxed),
            s.pages.load(Relaxed),
        )
    };
    let site = fault::SITES.iter().find(|s| s.pc.load(Relaxed) == pc);
    assert_eq!(site.map(of), Some((lr, 2, 4)));
}

#[test]
fn repeated_page_queries_follow_gaps_shared_pages_and_reused_slots() {
    let m = Memory::new(3);
    let a = m.page(0);
    let b = m.page(1);
    let check = |at: usize, len: usize, expected: usize| {
        for _ in 0..5 {
            let mut count = 0;
            index::over(at, at + len, |_| count += 1);
            assert_eq!(count, expected);
        }
    };
    check(a.addr(), 8, 0);
    pn_mem_dirty_add(a, page());
    check(a.addr() + 7, 8, 1);
    let stamp = m.protect(0, 1);
    pn_mem_dirty_before_write(a, 8);
    assert!(m.since(0, 1, stamp));
    let second = b.wrapping_byte_sub(8);
    pn_mem_dirty_add(second, page());
    check(a.addr(), 8, 2);
    check(b.addr(), 8, 1);
    check(second.addr(), 16, 2);
    pn_mem_dirty_remove(a, page());
    check(a.addr(), 8, 1);
    pn_mem_dirty_remove(second, page());
    pn_mem_dirty_add(b, page());
    check(a.addr(), 8, 0);
    check(b.addr(), 8, 1);
    pn_mem_dirty_remove(b, page());
}

#[test]
fn colliding_page_queries_never_exchange_a_hit_and_a_gap() {
    start();
    let base = 0x40_0000_0000usize;
    let pool = ptr::without_provenance(base);
    pn_mem_dirty_add(pool, page());
    thread::scope(|scope| {
        for (at, expected) in [(base, true), (base + 129 * page(), false)] {
            scope.spawn(move || {
                for _ in 0..50_000 {
                    let mut found = false;
                    index::over(at, at + 8, |_| found = true);
                    assert_eq!(found, expected);
                }
            });
        }
    });
    pn_mem_dirty_remove(pool, page());
}

#[test]
fn the_index_finds_the_ranges_a_look_at_each_finds() {
    start();
    const PAGE: usize = 0x1000;
    let base = 0x30_0000_0000usize; // never written: only searched
    let mut x = 88172645463325252u64;
    let mut random = move |below: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % below as u64) as usize
    };
    let mut pools: Vec<(usize, usize)> = Vec::new();
    for _ in 0..4000 {
        if pools.len() < 700 && random(3) > 0 {
            let size = match random(20) {
                0 => 1 + random(1 << 28),
                _ => 1 + random(1 << 17),
            };
            let pool = (base + random(1 << 16) * PAGE, size);
            pn_mem_dirty_add(ptr::without_provenance(pool.0), pool.1);
            pools.push(pool);
        } else if !pools.is_empty() {
            let pool = pools.swap_remove(random(pools.len()));
            pn_mem_dirty_remove(ptr::without_provenance(pool.0), pool.1);
        }
        let lo = base + random(1 << 28);
        let len = 1 + random(1 << 18);
        let mut found: Vec<usize> = Vec::new();
        super::index::over(lo, lo + len, |r| found.push(r.slot.load(Relaxed)));
        let mut each = Vec::new();
        for_each_live(|r| {
            if r.base() < lo + len && r.end() > lo {
                each.push(r.slot.load(Relaxed));
            }
        });
        assert_eq!(found, each);
        let first = find_range(|r| r.live.load(Acquire) && r.holds(lo, len));
        let slot = |r: &Range| r.slot.load(Relaxed);
        assert_eq!(find(lo, len).map(slot), first.map(slot));
    }
    for pool in pools {
        pn_mem_dirty_remove(ptr::without_provenance(pool.0), pool.1);
    }
}

#[test]
fn a_release_misses_no_page_while_pools_come_and_go() {
    const ROUNDS: usize = 1000;
    let memory = Memory::pool(4);
    thread::scope(|s| {
        s.spawn(|| {
            for i in 0..ROUNDS {
                let pool = ptr::without_provenance(0x20_0000_0000 + (i % 3) * 0x100_0000);
                pn_mem_dirty_add(pool, 0x1000 * (1 + i % 200));
                pn_mem_dirty_remove(pool, 0x1000 * (1 + i % 200));
                // Without a rest it would keep the lock from every other thread.
                thread::sleep(Duration::from_micros(20));
            }
        });
        for i in 0..ROUNDS {
            memory.protect(0, 4);
            assert!(!memory.writable(i % 4));
            pn_mem_dirty_before_write(memory.page(i % 4), page());
            assert!(memory.writable(i % 4), "round {i}");
        }
    });
}

/// In each class of sizes: a pool stays, and is found by every look while one before it comes and goes and moves its entry.
#[test]
fn a_look_misses_no_pool_while_others_of_its_size_come_and_go() {
    start();
    for size in [1usize << 16, 1 << 21, 1 << 26, 1 << 28] {
        let at = |i: usize| 0x100_0000_0000 + i * size;
        let pool = ptr::without_provenance(at(64));
        pn_mem_dirty_add(pool, size);
        // Only in the index: without pages, they are quick to add.
        let others: Vec<&'static Range> = (0..64)
            .map(|i| {
                let range = Range::default();
                range.base.store(at(i), Relaxed);
                range.end.store(at(i + 1), Relaxed);
                &*Box::leak(Box::new(range))
            })
            .collect();
        let locked = |change: fn(&'static Range), of: &[&'static Range]| {
            let _held = LOCK.lock();
            of.iter().for_each(|r| change(r));
        };
        locked(super::index::insert, &others[1..]);
        thread::scope(|s| {
            let changes = s.spawn(|| {
                for _ in 0..5000 {
                    locked(super::index::insert, &others[..1]);
                    locked(super::index::remove, &others[..1]);
                    thread::yield_now();
                }
            });
            while !changes.is_finished() {
                let mut found = false;
                super::index::over(at(64), at(64) + 1, |r| found |= r.base() == at(64));
                assert!(found, "a pool of {size:#x}");
            }
        });
        locked(super::index::remove, &others[1..]);
        pn_mem_dirty_remove(pool, size);
    }
}

struct TestPool<'a>(&'a Memory, usize, usize);

impl<'a> TestPool<'a> {
    fn new(memory: &'a Memory, first: usize, pages: usize) -> Self {
        pn_mem_dirty_add(memory.page(first), pages * page());
        Self(memory, first, pages)
    }
}

impl Drop for TestPool<'_> {
    fn drop(&mut self) {
        pn_mem_dirty_remove(self.0.page(self.1), self.2 * page());
    }
}

#[test]
fn a_span_over_adjacent_pools_is_tracked_as_one() {
    let m = Memory::new(8);
    let _first = TestPool::new(&m, 0, 3);
    let middle = TestPool::new(&m, 3, 2);
    let _last = TestPool::new(&m, 5, 3);
    assert!(pn_mem_dirty_span(m.page(1), 6 * page()).is_null());
    let stamp = m.protect(1, 6);
    assert!(!m.since(1, 6, stamp), "clean over three pools");
    assert!(!m.since(1, 0, 0), "no byte was written");
    // Each pool's page counts, the last one's too.
    for i in [2, 4, 6] {
        let stamp = m.protect(1, 6);
        assert!(!m.since(1, 6, stamp));
        m.write(i);
        assert!(m.since(1, 6, stamp), "page {i}");
    }
    // Outside the span.
    let stamp = m.protect(1, 6);
    m.write(7);
    assert!(!m.since(1, 6, stamp));
    // Another pool over a part of the memory: older stamps count as written.
    drop(middle);
    assert!(m.since(1, 6, stamp), "a hole");
    let _replacement = TestPool::new(&m, 3, 2);
    assert!(m.since(1, 6, stamp), "registered after the stamp");
    assert!(pn_mem_dirty_since(m.page(1), usize::MAX, stamp) != 0);
}

#[test]
fn a_hole_of_one_page_leaves_a_span_written() {
    let m = Memory::new(5);
    let _first = TestPool::new(&m, 0, 2);
    let _last = TestPool::new(&m, 3, 2);
    let stamp = m.protect(0, 5);
    assert!(m.since(0, 5, stamp));
    assert!(m.writable(0), "nothing was protected in vain");
}

#[test]
fn mask_since_span_reports_exact_dirty_pages_and_conservative_fallbacks() {
    const SHADOW_PAGE: usize = 4096;
    let per_host = page() / SHADOW_PAGE;
    let m = Memory::pool(6);
    let span = pn_mem_dirty_span(m.page(0), 6 * page());
    let mask = |at: *const c_void, len: usize, stamp: u64, kept: *const c_void| {
        // SAFETY: `kept` is null or `span` from `pn_mem_dirty_span`.
        unsafe { mask_since_span(kept, at, len, stamp) }
    };
    let stamp = m.protect(0, 6);
    assert_eq!(mask(m.page(0), 0, stamp, span), 0, "empty span");
    assert_eq!(mask(m.page(0), 4 * page(), stamp, span), 0, "clean span");

    // Dirty host pages 0 and 3, leaving host pages 1 and 2 clean.
    m.write(0);
    m.write(3);
    let host_bits = (1u64 << per_host) - 1;
    let expected = host_bits | (host_bits << (3 * per_host));
    assert_eq!(mask(m.page(0), 4 * page(), stamp, span), expected);

    // Unaligned query starting 128 bytes into host page 0 covering 2 * SHADOW_PAGE bytes:
    // on 4 KiB host pages only bit 0 lies on dirty host page 0; on larger host pages both bits do.
    let unaligned = m.page(0).wrapping_byte_add(128);
    let unaligned_expected = if per_host > 1 { 0b11 } else { 0b01 };
    assert_eq!(
        mask(unaligned, 2 * SHADOW_PAGE, stamp, span),
        unaligned_expected
    );

    // Conservative fallbacks: untracked span, stamp older than pool birth, and >256 KiB span.
    assert_eq!(
        mask(
            ptr::without_provenance(0x1000),
            2 * SHADOW_PAGE,
            stamp,
            ptr::null()
        ),
        0b11
    );
    assert_eq!(mask(m.page(0), 2 * SHADOW_PAGE, 0, span), 0b11);
    assert_eq!(mask(m.page(0), 65 * SHADOW_PAGE, stamp, span), !0);
}

#[test]
fn changes_latest_and_protect_span_isolate_ranges_and_handle_untracked() {
    let before_gen = changes();
    let a = Memory::pool(2);
    let after_a = changes();
    assert_ne!(
        after_a, before_gen,
        "adding pool A advances index generation"
    );
    let b = Memory::pool(2);
    let after_b = changes();
    assert_ne!(after_b, after_a, "adding pool B advances index generation");

    let span_a = pn_mem_dirty_span(a.page(0), 2 * page());
    let span_b = pn_mem_dirty_span(b.page(0), 2 * page());
    assert!(!span_a.is_null() && !span_b.is_null());

    // Untracked address returns None from protect_span and latest_since_span.
    let untracked = ptr::without_provenance::<c_void>(0x1000);
    // SAFETY: null span for untracked memory.
    unsafe {
        assert_eq!(protect_span(ptr::null(), untracked, page()), None);
        assert_eq!(latest_since_span(ptr::null(), untracked, page()), None);
    }

    // Protect both via protect_span (parity with protect).
    // SAFETY: spans come from `pn_mem_dirty_span`.
    let (stamp_a, stamp_b) = unsafe {
        (
            protect_span(span_a, a.page(0), 2 * page()).expect("A protected"),
            protect_span(span_b, b.page(0), 2 * page()).expect("B protected"),
        )
    };
    // SAFETY: spans are live and single-range.
    let (la0, lb0) = unsafe {
        (
            latest_since_span(span_a, a.page(0), 2 * page()).expect("A latest"),
            latest_since_span(span_b, b.page(0), 2 * page()).expect("B latest"),
        )
    };
    assert!(
        changes() >= after_b,
        "index generation is monotonic across protect_span"
    );

    // Writing A advances A's latest without moving B's latest.
    a.write(0);
    // SAFETY: spans are live.
    let (la1, lb1) = unsafe {
        (
            latest_since_span(span_a, a.page(0), 2 * page()).expect("A latest"),
            latest_since_span(span_b, b.page(0), 2 * page()).expect("B latest"),
        )
    };
    assert!(la1 > la0, "write in A moves A's latest");
    assert_eq!(lb1, lb0, "write in A leaves B's latest unchanged");
    assert!(a.since(0, 2, stamp_a));
    assert!(!b.since(0, 2, stamp_b));

    // Release B first so the next protect_span actually calls mprotect(PROT_READ) and hits the injected failure (marking UNSEEN).
    pn_mem_dirty_before_write(b.page(0), 2 * page());
    let failed = failing(Fail::Whole, PROT_READ, || {
        // SAFETY: live span.
        unsafe { protect_span(span_b, b.page(0), 2 * page()) }
    });
    assert_eq!(failed, None);
    // SAFETY: live span.
    assert_eq!(
        unsafe { latest_since_span(span_b, b.page(0), 2 * page()) },
        None
    );
}

#[test]
fn protect_spans_coalesces_contiguous_skips_gaps_and_isolates_failure() {
    let m = Memory::pool(5);
    let span = pn_mem_dirty_span(m.page(0), 5 * page());
    assert!(!span.is_null());

    // Pages 0+1 contiguous, page 2 gap (must stay writable), pages 3+4 contiguous.
    let ranges = [
        (m.page(0).addr(), page()),
        (m.page(1).addr(), page()),
        (m.page(3).addr(), page()),
        (m.page(4).addr(), page()),
    ];
    let mut ok = [false; 4];
    // SAFETY: live span covering all 5 pages.
    let stamp = unsafe { protect_spans(span, &ranges, &mut ok) };
    assert!(stamp.is_some());
    assert_eq!(ok, [true, true, true, true]);
    assert_eq!(
        m.states(),
        [PROTECTED, PROTECTED, NONE, PROTECTED, PROTECTED]
    );
    assert!(m.writable(2), "gap page must not be bridged or protected");

    // Re-arm page 0 and page 3 while injecting failure strictly on page 3.
    pn_mem_dirty_before_write(m.page(0), 5 * page());
    let split = [(m.page(0).addr(), page()), (m.page(3).addr(), page())];
    let mut ok2 = [false; 2];
    let stamp2 = failing(
        Fail::Inside(m.page(2).addr(), m.page(5).addr()),
        PROT_READ,
        || {
            // SAFETY: live span.
            unsafe { protect_spans(span, &split, &mut ok2) }
        },
    );
    assert!(
        stamp2.is_some(),
        "tracked pool returns stamp with per-range ok"
    );
    assert_eq!(
        ok2,
        [true, false],
        "non-adjacent failure must clear only the failing range"
    );
}
