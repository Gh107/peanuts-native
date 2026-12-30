// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use std::sync::atomic::{AtomicBool, AtomicI32};

const BLOCK: u64 = 0x7000_0000;
const PAGES: u64 = 16;
const SWAP: i32 = -2;
const FAILED: i32 = -2;

fn cache() -> ProtCache {
    ProtCache::new(BLOCK, PAGES * PAGE, PAGE).unwrap()
}

fn at(page: u64) -> u64 {
    BLOCK + page * PAGE
}

/// The text of a block whose pages have these protections.
fn text(pages: &[i32]) -> String {
    let mut s = String::from("1000-2000 r-xp 0 0:0 0 /before\n");
    for (i, p) in pages.iter().enumerate().filter(|(_, p)| **p >= 0) {
        let bit = |b, c| if p & b != 0 { c } else { '-' };
        let (lo, hi) = (at(i as u64), at(i as u64 + 1));
        s += &format!(
            "{lo:x}-{hi:x} {}{}{}p 0 0:0 0\n",
            bit(1, 'r'),
            bit(2, 'w'),
            bit(4, 'x')
        );
    }
    s + "7fff0000-7fff1000 rw-p 0 0:0 0 [stack]\n"
}

fn page_of(c: &ProtCache, page: u64) -> Option<i32> {
    let mut out = [PnMemProtRun::default(); 1];
    c.runs(at(page), at(page + 1), &mut out)
        .map(|_| out[0].prot)
}

/// Reads through a [`Reader`] and counts the texts opened.
struct World {
    cache: ProtCache,
    reader: Reader,
    pages: Vec<i32>,
    opened: u32,
}

impl World {
    fn new() -> Self {
        Self {
            cache: cache(),
            reader: Reader::new(),
            pages: vec![3; PAGES as usize],
            opened: 0,
        }
    }
    fn change(&mut self, page: u64, n: u64, prot: i32) {
        self.cache.begin(at(page), n * PAGE, prot);
        self.pages[page as usize..(page + n) as usize].fill(prot);
        self.cache.end(at(page), n * PAGE, prot);
    }
    fn read(&mut self, page: u64, n: u64) -> (Vec<(u64, i32)>, Option<Note>) {
        let (mut out, mut lines) = ([PnMemProtRun::default(); 8], 0);
        let (s, opened) = (text(&self.pages), &mut self.opened);
        let open = || {
            *opened += 1;
            Ok(s.as_bytes())
        };
        let (k, note) = self.reader.runs(
            &self.cache,
            (at(page), at(page + n)),
            &mut out,
            &mut lines,
            open,
            || {},
        );
        assert!(k == 0 || (out[0].lo, out[k - 1].hi) == (at(page), at(page + n)));
        (
            out[..k]
                .iter()
                .map(|r| ((r.hi - r.lo) / PAGE, r.prot))
                .collect(),
            note,
        )
    }
    /// Past the first hits, which are all checked against the text.
    fn settled() -> Self {
        let mut w = Self::new();
        for _ in 0..17 {
            w.read(0, PAGES);
        }
        w.opened = 0;
        w
    }
}

#[test]
fn our_own_changes_need_no_text() {
    let mut w = World::settled();
    w.change(2, 3, 1);
    w.change(4, 1, 3);
    w.change(9, 2, -1);
    w.change(12, 1, 0);
    assert_eq!(
        w.read(0, PAGES).0,
        [(2, 3), (2, 1), (5, 3), (2, -1), (1, 3), (1, 0), (3, 3)]
    );
    assert_eq!(w.opened, 0);
}

#[test]
fn a_call_that_failed_or_was_not_announced_needs_the_text() {
    for announced in [true, false] {
        let mut w = World::settled();
        if announced {
            w.cache.begin(at(5), PAGE, 1);
            w.pages[5] = 0; // (what a failed call leaves is anybody's guess)
            w.cache.end(at(5), PAGE, FAILED);
        } else {
            w.pages[5] = 0;
            w.cache.mark(at(5), PAGE);
        }
        assert_eq!(
            (w.read(6, 4).0, w.opened),
            (vec![(4, 3)], 0),
            "a page beside it"
        );
        assert_eq!(
            (w.read(4, 3).0, w.opened),
            (vec![(1, 3), (1, 0), (1, 3)], 1)
        );
        assert_eq!((w.read(4, 3).0.len(), w.opened), (3, 1), "known again");
    }
}

#[test]
fn a_page_under_change_is_not_answered_from_the_cache() {
    let mut w = World::settled();
    w.cache.begin(at(3), PAGE, 1);
    assert_eq!((w.read(3, 1).0, w.opened), (vec![(1, 3)], 1));
    w.pages[3] = 1;
    assert_eq!((w.read(3, 1).0, w.opened), (vec![(1, 1)], 2));
    w.cache.end(at(3), PAGE, 1);
    assert_eq!((w.read(3, 1).0, w.opened), (vec![(1, 1)], 2));
}

/// The runs were read, the game changed a page, and only then the swap began: it puts the older protection back.
#[test]
fn a_swap_leaves_what_it_put_back_and_not_what_was_known_before() {
    let mut w = World::settled();
    let before = w.pages[7];
    w.change(7, 1, 1);
    w.cache.begin(at(7), PAGE, SWAP);
    w.pages[7] = before;
    w.cache.end(at(7), PAGE, before);
    assert_eq!((w.read(7, 1).0, w.opened), (vec![(1, before)], 0));
}

#[test]
fn a_changing_snapshot_is_not_a_persistent_mismatch() {
    let c = cache();
    let (lo, hi) = (at(0), at(1));
    c.begin(lo, PAGE, 3);
    c.end(lo, PAGE, 3);
    let mut out = [PnMemProtRun::default(); 1];
    assert_eq!(c.runs(lo, hi, &mut out), Some(1));
    let mut next = 1;
    let (n, note) = check(
        &c,
        (lo, hi),
        &mut out,
        1,
        |text| {
            text[0] = PnMemProtRun { lo, hi, prot: 0 };
            c.begin(lo, PAGE, next);
            c.end(lo, PAGE, next);
            next = 4 - next;
            1
        },
        || {},
    );
    assert!(note.is_none());
    assert_eq!((n, out[0].prot), (1, 0));
}

#[test]
fn a_change_nobody_told_of_is_found_by_the_checks_and_ends_the_cache() {
    let mut w = World::new();
    w.read(0, PAGES);
    w.pages[1] = 1;
    let (runs, note) = w.read(0, 4);
    assert_eq!(runs, [(1, 3), (1, 1), (2, 3)]);
    let note = note.unwrap();
    assert!(
        note.red && note.text.contains("differ from /proc/self/maps") && w.reader.off,
        "{}",
        note.text
    );
    w.pages[2] = 0;
    assert_eq!(w.read(0, 4).0, [(1, 3), (1, 1), (1, 0), (1, 3)]);
}

#[test]
fn a_text_that_ends_in_an_error_fills_nothing_and_eight_end_the_cache() {
    struct Broken;
    impl io::Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::Other.into())
        }
    }
    let (c, mut r, s) = (
        cache(),
        Reader::new(),
        format!("{:x}-{:x} rw-p 0 0:0 0\n", at(0), at(2)),
    );
    for i in 1..=8 {
        let open = || Ok(io::BufReader::new(io::Read::chain(s.as_bytes(), Broken)));
        let mut out = [PnMemProtRun::default(); 4];
        let (n, note) = r.runs(&c, (at(0), at(4)), &mut out, &mut 0, open, || {});
        assert_eq!((n, page_of(&c, 0), r.off), (0, None, i == 8));
        assert_eq!(note.is_some_and(|n| n.red), i == 8);
    }
}

#[test]
fn more_runs_than_fit_and_ranges_outside_the_block() {
    let mut w = World::settled();
    for p in (0..PAGES).step_by(2) {
        w.change(p, 1, 1);
    }
    assert_eq!((w.read(0, PAGES).0, w.opened), (vec![], 0));
    let mut out = [PnMemProtRun::default(); 4];
    assert_eq!(w.cache.runs(BLOCK - PAGE, at(1), &mut out), None);
    assert_eq!(w.cache.runs(at(1), at(PAGES + 1), &mut out), None);
    w.cache.begin(BLOCK - 4 * PAGE, 5 * PAGE, 0); // (only the part inside counts)
    w.cache.end(BLOCK - 4 * PAGE, 5 * PAGE, 0);
    w.cache.begin(u64::MAX - 5, 100, 0);
    assert_eq!(
        (page_of(&w.cache, 0), page_of(&w.cache, 1)),
        (Some(0), Some(3))
    );
}

#[test]
fn a_length_is_rounded_up_to_the_systems_page() {
    let c = ProtCache::new(BLOCK, PAGES * PAGE, 4 * PAGE).unwrap();
    c.begin(at(4), 100, 1);
    c.end(at(4), 100, 1);
    assert_eq!(
        [3, 4, 7, 8].map(|p| page_of(&c, p)),
        [None, Some(1), Some(1), None]
    );
}

/// What one thread does to a page.
#[derive(Clone, Copy, Debug)]
enum Does {
    /// Announce, call, settle.
    Sets(i32),
    /// The call fails and leaves the page with another protection than it was to have.
    Fails(i32),
    /// The call, then `mark`.
    Tells(i32),
    /// A swap: announced, two calls (read-only, then the runs it had), settled.
    Swaps(i32),
}

impl Does {
    fn steps(self) -> usize {
        match self {
            Self::Sets(_) | Self::Fails(_) => 3,
            Self::Tells(_) => 2,
            Self::Swaps(_) => 4,
        }
    }
    fn step(self, i: usize, c: &ProtCache, kernel: &mut i32) {
        match (self, i) {
            (Self::Sets(p) | Self::Fails(p), 0) => c.begin(BLOCK, PAGE, p),
            (Self::Swaps(_), 0) => c.begin(BLOCK, PAGE, SWAP),
            (Self::Swaps(_), 1) => *kernel = 1,
            (Self::Fails(_), 1) => *kernel = 0,
            (Self::Sets(p), 1) | (Self::Tells(p), 0) | (Self::Swaps(p), 2) => *kernel = p,
            (Self::Sets(p), _) | (Self::Swaps(p), _) => c.end(BLOCK, PAGE, p),
            (Self::Fails(_), _) => c.end(BLOCK, PAGE, FAILED),
            (Self::Tells(_), _) => c.mark(BLOCK, PAGE),
        }
    }
}

/// Every order the steps of the threads can come in.
fn orders(left: &mut [usize], order: &mut Vec<usize>, each: &mut impl FnMut(&[usize])) {
    if left.iter().all(|&n| n == 0) {
        return each(order);
    }
    for t in 0..left.len() {
        if left[t] > 0 {
            left[t] -= 1;
            order.push(t);
            orders(left, order, each);
            order.pop();
            left[t] += 1;
        }
    }
}

/// Two threads change one page while a third reads the text: in no order of their steps does the cache end up knowing a
/// protection the page does not have, and it always knows it when the threads never met.
#[test]
fn no_order_of_two_changes_and_a_read_leaves_a_stale_page() {
    let kinds = [
        Does::Sets(0),
        Does::Sets(1),
        Does::Sets(3),
        Does::Fails(1),
        Does::Tells(1),
        Does::Tells(3),
        Does::Swaps(3),
        Does::Swaps(1),
    ];
    let (mut tried, mut known) = (0u32, 0u32);
    for known_before in [false, true] {
        for a in kinds {
            for b in kinds {
                let mut left = [a.steps(), b.steps(), 3];
                orders(&mut left, &mut Vec::new(), &mut |order| {
                    let (c, mut kernel, mut seen, mut done) = (cache(), 3, 0, [0; 3]);
                    if known_before {
                        c.begin(BLOCK, PAGE, 3);
                        c.end(BLOCK, PAGE, 3);
                    }
                    for &t in order {
                        match (t, done[t]) {
                            (0, i) => a.step(i, &c, &mut kernel),
                            (1, i) => b.step(i, &c, &mut kernel),
                            (_, 0) => c.read_begins(),
                            (_, 1) => seen = kernel,
                            _ => c.fill(BLOCK, BLOCK + PAGE, seen),
                        }
                        done[t] += 1;
                    }
                    let has = page_of(&c, 0);
                    assert!(
                        has.is_none_or(|p| p == kernel),
                        "{a:?}, {b:?}, a read (2) in the order {order:?}: cached {has:?}, the page has {kernel}"
                    );
                    // Changes that never met, neither of them failed or told of late: no text is needed
                    let apart = [0, 1].map(|t| {
                        let mut at = order
                            .iter()
                            .enumerate()
                            .filter(|(_, o)| **o == t)
                            .map(|(i, _)| i);
                        (at.next().unwrap(), at.next_back().unwrap())
                    });
                    let settled = |d: Does| matches!(d, Does::Sets(_) | Does::Swaps(_));
                    let last = if apart[0].1 < apart[1].0 {
                        Some(b)
                    } else if apart[1].1 < apart[0].0 {
                        Some(a)
                    } else {
                        None
                    };
                    assert!(
                        !last.is_some_and(settled) || has.is_some(),
                        "{a:?}, {b:?}, order {order:?}: not known"
                    );
                    (tried, known) = (tried + 1, known + u32::from(has.is_some()));
                });
            }
        }
    }
    assert!(
        tried > 100_000 && known > 0,
        "{known} of {tried} orders end with the page known"
    );
}

/// The same with threads: some change pages, one reads; whenever all have stopped, what is known is what the pages have.
#[test]
fn threads_that_change_and_read_leave_no_stale_page() {
    let (c, stop) = (cache(), AtomicBool::new(false));
    let kernel: Vec<AtomicI32> = (0..PAGES).map(|_| AtomicI32::new(3)).collect();
    let mut known = 0;
    for round in 0..300u64 {
        stop.store(false, SeqCst);
        std::thread::scope(|s| {
            let changers: Vec<_> = (0..3u64)
                .map(|t| {
                    let (c, kernel) = (&c, &kernel);
                    s.spawn(move || {
                        let mut x = round * 31 + t * 7 + 1;
                        for _ in 0..60 {
                            x = x
                                .wrapping_mul(6_364_136_223_846_793_005)
                                .wrapping_add(1_442_695_040_888_963_407);
                            let (page, n, prot) = (
                                (x >> 33) % PAGES,
                                1 + (x >> 40) % 3,
                                [0, 1, 3][(x >> 50) as usize % 3],
                            );
                            c.begin(at(page), n * PAGE, prot);
                            for k in kernel.iter().skip(page as usize).take(n as usize) {
                                k.store(prot, SeqCst);
                            }
                            c.end(at(page), n * PAGE, prot);
                        }
                    })
                })
                .collect();
            s.spawn(|| {
                let mut r = Reader::new();
                while !stop.load(SeqCst) {
                    let open = || {
                        Ok(io::Cursor::new(text(
                            &kernel.iter().map(|k| k.load(SeqCst)).collect::<Vec<_>>(),
                        )))
                    };
                    r.runs(
                        &c,
                        (at(0), at(PAGES)),
                        &mut [PnMemProtRun::default(); 16],
                        &mut 0,
                        open,
                        std::thread::yield_now,
                    );
                    assert!(!r.off, "a difference that stayed");
                }
            });
            for h in changers {
                h.join().unwrap();
            }
            stop.store(true, SeqCst);
        });
        for p in 0..PAGES {
            let has = page_of(&c, p);
            assert!(
                has.is_none_or(|h| h == kernel[p as usize].load(SeqCst)),
                "round {round}, page {p}: {has:?}"
            );
            known += u32::from(has.is_some());
        }
    }
    assert!(known > 0);
}

/// The real calls and the real text.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn what_the_kernel_has_after_threads_of_mprotect() {
    const N: u64 = 256;
    let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
    // SAFETY: a new mapping of this test's own.
    let map = unsafe { libc::mmap(std::ptr::null_mut(), (N * PAGE) as usize, 3, flags, -1, 0) };
    assert_ne!(map, libc::MAP_FAILED);
    let (base, end) = (map as u64, map as u64 + N * PAGE);
    let c = ProtCache::new(base, N * PAGE, PAGE).unwrap();
    let open = || std::fs::File::open("/proc/self/maps").map(io::BufReader::new);
    let mut out = [PnMemProtRun::default(); N as usize];
    let mut known = 0;
    for round in 0..40u64 {
        std::thread::scope(|s| {
            for t in 0..4u64 {
                let c = &c;
                s.spawn(move || {
                    let mut x = round * 131 + t * 17 + 1;
                    for _ in 0..200 {
                        x = x
                            .wrapping_mul(6_364_136_223_846_793_005)
                            .wrapping_add(1_442_695_040_888_963_407);
                        let (lo, prot) = (
                            base + (x >> 33) % (N - 4) * PAGE,
                            [0, 1, 3][(x >> 50) as usize % 3],
                        );
                        let len = (1 + (x >> 40) % 4) * PAGE;
                        c.begin(lo, len, prot);
                        // SAFETY: pages of the mapping above; nobody uses their bytes.
                        let r = unsafe {
                            libc::mprotect(
                                std::ptr::with_exposed_provenance_mut(lo as usize),
                                len as usize,
                                prot,
                            )
                        };
                        c.end(lo, len, if r == 0 { prot } else { FAILED });
                    }
                });
            }
            s.spawn(|| {
                let (mut r, mut out) = (Reader::new(), [PnMemProtRun::default(); N as usize]);
                for _ in 0..20 {
                    r.runs(
                        &c,
                        (base, end),
                        &mut out,
                        &mut 0,
                        open,
                        std::thread::yield_now,
                    );
                    assert!(!r.off, "a difference that stayed");
                }
            });
        });
        let mut n = prot_runs::prot_runs(open().unwrap(), base, end, &mut out, &mut 0);
        for r in &out[..n] {
            for p in (r.lo..r.hi).step_by(PAGE as usize) {
                let mut one = [PnMemProtRun::default(); 1];
                if c.runs(p, p + PAGE, &mut one).is_some() {
                    assert_eq!(one[0].prot, r.prot, "round {round}, page {p:#x}");
                    known += 1;
                }
            }
        }
        n = Reader::new()
            .runs(&c, (base, end), &mut out, &mut 0, open, || {})
            .0;
        assert_eq!(
            c.runs(base, end, &mut [PnMemProtRun::default(); N as usize]),
            Some(n),
            "one read makes every page known"
        );
    }
    assert!(known > 40 * N as usize / 4, "{known}");
    // SAFETY: the mapping above, used no more.
    unsafe { libc::munmap(map, (N * PAGE) as usize) };
}

/// A heap that is the host's malloc has its pools outside the block, and the allocator changes them without a call here.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn pages_outside_the_block_that_went_away_unseen_are_not_mapped() {
    let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
    let ask = |lo: u64, hi: u64, block: u64, size: u64| {
        let mut out = [PnMemProtRun::default(); 4];
        let (mut lines, mut note, mut red) = (0, [0; 512], false);
        // SAFETY: everything pointed to lives here.
        let n = unsafe {
            crate::ffi::pn_mem_prot_cached_runs(
                block,
                size,
                lo,
                hi,
                out.as_mut_ptr(),
                out.len(),
                &raw mut lines,
                note.as_mut_ptr(),
                note.len(),
                &raw mut red,
            )
        };
        assert!(!red);
        out[..n].to_vec()
    };
    let direct = |lo: u64, hi: u64| {
        let mut out = [PnMemProtRun::default(); 4];
        let mut lines = 0;
        // SAFETY: everything pointed to lives here.
        let n = unsafe {
            crate::ffi::pn_mem_prot_runs(lo, hi, out.as_mut_ptr(), out.len(), &raw mut lines)
        };
        out[..n].to_vec()
    };
    let blocks_for = |lo: u64| {
        // A block elsewhere (outside the range), one whose edge the range crosses, and none
        [(BLOCK, PAGES * PAGE), (lo + 0x4000, 0x10000), (0, 0)]
    };

    // Part 1: keep the mapping alive while testing unseen mprotect changes (cannot be reused).
    // SAFETY: a new mapping of this test's own.
    let map = unsafe { libc::mmap(std::ptr::null_mut(), 0x10000, 3, flags, -1, 0) };
    assert_ne!(map, libc::MAP_FAILED);
    let (lo, hi) = (map as u64, map as u64 + 0x10000);
    let one = |prot| [PnMemProtRun { lo, hi, prot }];
    let blocks = blocks_for(lo);
    // Past the first 16 answers of a cache, which are checked against the text
    for (block, size) in blocks.into_iter().cycle().take(60) {
        assert_eq!(ask(lo, hi, block, size), one(3));
    }
    // SAFETY: the mapping above is live and owned by this test.
    assert_eq!(unsafe { libc::mprotect(map, 0x10000, libc::PROT_READ) }, 0);
    for (block, size) in blocks {
        assert_eq!(ask(lo, hi, block, size), one(1), "{block:#x}");
    }
    // SAFETY: the mapping above is live and owned by this test.
    assert_eq!(unsafe { libc::mprotect(map, 0x10000, libc::PROT_NONE) }, 0);
    for (block, size) in blocks {
        assert_eq!(ask(lo, hi, block, size), one(0), "{block:#x}");
    }
    // SAFETY: the mapping above, used no more.
    unsafe { libc::munmap(map, 0x10000) };

    // Part 2: unseen SYS_munmap. Under parallel tests another allocation can reuse the hole
    // immediately after munmap; verify against direct pn_mem_prot_runs and retry up to 6 times.
    let mut saw_unreused_hole = false;
    for _attempt in 0..6 {
        // SAFETY: a new mapping of this test's own.
        let map = unsafe { libc::mmap(std::ptr::null_mut(), 0x10000, 3, flags, -1, 0) };
        assert_ne!(map, libc::MAP_FAILED);
        let (lo, hi) = (map as u64, map as u64 + 0x10000);
        let one = |prot| [PnMemProtRun { lo, hi, prot }];
        let blocks = blocks_for(lo);
        for (block, size) in blocks.into_iter().cycle().take(60) {
            assert_eq!(ask(lo, hi, block, size), one(3));
        }
        // SAFETY: the mapping above, used no more.
        unsafe { libc::syscall(libc::SYS_munmap, map, 0x10000_usize) };
        let mut reused = false;
        for (block, size) in blocks {
            let got = ask(lo, hi, block, size);
            if got != one(-1) {
                if direct(lo, hi) != one(-1) {
                    reused = true;
                    break;
                }
                assert_eq!(got, one(-1), "{block:#x}");
            }
        }
        if !reused && direct(lo, hi) == one(-1) {
            saw_unreused_hole = true;
            break;
        }
    }
    assert!(
        saw_unreused_hole,
        "never observed an un-reused hole after 6 munmap attempts"
    );
}
