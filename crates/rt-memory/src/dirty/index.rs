// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The live ranges by address, for who looks for those over an address: the fault path, the host before each of its writes, and
//! every check and protection of a texture.
//!
//! Breath of the Wild has 4,000 pools, and a look at each of them was most of what a small write by the host cost: 4 us on a
//! PC. Games hand out command memory hundreds of times a frame, each time with such a look.
//!
//! [`over`] runs in the fault signal, so the rule of [`super::fault`] holds for it. It waits for no one: where the index changes
//! while it looks, it looks at every range instead. [`insert`] and [`remove`] are for the holder of the tracker's lock.

use super::fault::{Range, for_each_live};
use std::sync::atomic::{
    AtomicPtr, AtomicUsize, Ordering::Acquire, Ordering::Relaxed, Ordering::Release, fence,
};

/// The live ranges of one class of sizes, sorted by `base`.
///
/// Classes, because a large pool may lie over many small ones: in one table the search for a small pool behind its start would
/// go through all between them.
#[derive(Default)]
struct Index {
    table: AtomicPtr<Table>,
    len: AtomicUsize,
}

/// A table that became too small stays, as a reader may be in it.
struct Table {
    /// Where the range begins and ends.
    base: Vec<AtomicUsize>,
    end: Vec<AtomicUsize>,
    /// The furthest end of this range and all before it.
    reach: Vec<AtomicUsize>,
    range: Vec<AtomicPtr<Range>>,
}

/// Up to 128 KiB, 4 MiB, 128 MiB, and more: in a class the pools behind a large one's start that end before its end are 32 at
/// most, where pools do not lie over each other.
static CLASSES: [Index; 4] = [const {
    Index {
        table: AtomicPtr::new(std::ptr::null_mut()),
        len: AtomicUsize::new(0),
    }
}; 4];
/// Odd while the index changes; another number after each change.
static CHANGES: AtomicUsize = AtomicUsize::new(0);

/// Version for a reader spanning several calls to `over`. Odd during publication.
pub(super) fn changes() -> usize {
    CHANGES.load(Acquire)
}

fn class_of(range: &Range) -> &'static Index {
    let size = range.end() - range.base();
    &CLASSES[[1 << 17, 1 << 22, 1 << 27].partition_point(|&most| most < size)]
}

// BananaNative 78c2e008 caches repeated host writes. Here even the pre-write
// hook can run in a signal, so use fixed atomic slots instead of thread-local
// storage. Ranges always start and end on pages. Within a page one search
// therefore proves both unique hits and gaps until the next index change.
struct PageHit {
    recent: AtomicUsize,
    sequence: AtomicUsize,
    changes: AtomicUsize,
    page: AtomicUsize,
    range: AtomicPtr<Range>,
}

static HITS: [PageHit; 128] = [const {
    PageHit {
        recent: AtomicUsize::new(0),
        sequence: AtomicUsize::new(0),
        changes: AtomicUsize::new(1),
        page: AtomicUsize::new(0),
        range: AtomicPtr::new(std::ptr::null_mut()),
    }
}; 128];

impl PageHit {
    fn read(&self, page: usize, generation: usize) -> Option<Option<&'static Range>> {
        let seq = self.sequence.load(Acquire);
        if seq & 1 != 0
            || self.page.load(Relaxed) != page
            || self.changes.load(Relaxed) != generation
        {
            return None;
        }
        let range = self.range.load(Relaxed);
        fence(Acquire);
        if self.sequence.load(Relaxed) != seq || CHANGES.load(Relaxed) != generation {
            return None;
        }
        // SAFETY: null (a gap) or a permanent range slot, as in Index::look_up.
        Some(unsafe { range.as_ref() })
    }

    fn remember(&self, page: usize, generation: usize, range: Option<&'static Range>) {
        // A scan of unrelated pages must not evict hot entries or issue a
        // compare-exchange per page. A race on this hint only costs a miss.
        if self.recent.load(Relaxed) != page {
            self.recent.store(page, Relaxed);
            return;
        }
        // Never wait for a publisher interrupted by this very signal.
        let seq = self.sequence.load(Relaxed);
        if seq & 1 != 0
            || self
                .sequence
                .compare_exchange_weak(seq, seq.wrapping_add(1), Acquire, Relaxed)
                .is_err()
        {
            return;
        }
        fence(Release);
        self.page.store(page, Relaxed);
        self.changes.store(generation, Relaxed);
        self.range.store(
            range.map_or(std::ptr::null_mut(), |r| std::ptr::from_ref(r).cast_mut()),
            Relaxed,
        );
        self.sequence.store(seq.wrapping_add(2), Release);
    }
}

/// Every live range over a byte of `[lo, hi)`, by their slots.
pub(super) fn over(lo: usize, hi: usize, mut to: impl FnMut(&'static Range)) {
    let here = |range: &Range| range.base() < hi && range.end() > lo;
    let generation = CHANGES.load(Acquire);
    let shift = super::fault::PAGE_SHIFT.load(Relaxed);
    let page = lo >> shift;
    let single =
        shift != 0 && generation & 1 == 0 && lo < hi && page == hi.wrapping_sub(1) >> shift;
    let hit = &HITS[(page ^ (page >> 7)) & (HITS.len() - 1)];
    let live = |r: &&Range| r.live.load(Acquire) && here(r);
    if single {
        if let Some(cached) = hit.read(page, generation) {
            if let Some(range) = cached.filter(live) {
                to(range);
            }
            return;
        }
    }
    if let Some(found) = look_up(lo, hi, generation) {
        if single && found[1].is_none() {
            hit.remember(page, generation, found[0]);
        }
        for r in found {
            let Some(r) = r else { break };
            if live(&r) {
                to(r);
            }
        }
        return;
    }
    for_each_live(|range| {
        if here(range) {
            to(range);
        }
    });
}

/// The ranges [`over`] is about. `None`: the index changed meanwhile, or there are too many for this.
fn look_up(lo: usize, hi: usize, changes: usize) -> Option<[Option<&'static Range>; 8]> {
    let mut found = [None; 8];
    for class in &CLASSES {
        class.look_up(lo, hi, &mut found)?;
    }
    fence(Acquire);
    (changes & 1 == 0 && CHANGES.load(Relaxed) == changes).then_some(found)
}

impl Index {
    fn table(&self) -> Option<&'static Table> {
        // SAFETY: null or a leaked one.
        unsafe { self.table.load(Acquire).as_ref() }
    }

    fn look_up(&self, lo: usize, hi: usize, found: &mut [Option<&'static Range>; 8]) -> Option<()> {
        let Some(table) = self.table() else {
            return Some(());
        };
        // The first range that begins at or after the end.
        let (mut first, mut end) = (0usize, self.len.load(Relaxed));
        while first < end {
            let middle = first.midpoint(end);
            if table.base.get(middle)?.load(Relaxed) < hi {
                first = middle.wrapping_add(1);
            } else {
                end = middle;
            }
        }
        for i in (0..first).rev() {
            if table.reach.get(i)?.load(Relaxed) <= lo {
                break;
            }
            if table.end.get(i)?.load(Relaxed) > lo {
                // SAFETY: null or a range, which stays where it is.
                place(found, unsafe {
                    table.range.get(i)?.load(Acquire).as_ref()
                }?)?;
            }
        }
        Some(())
    }
}

/// Puts `range` among the found ones, which are in the order of their slots. `None`: there is no room.
fn place(found: &mut [Option<&'static Range>; 8], range: &'static Range) -> Option<()> {
    if found[0].is_none() {
        found[0] = Some(range);
        return Some(());
    }
    let slot = |r: &Range| r.slot.load(Relaxed);
    let mut next = Some(range);
    for place in found {
        let stays = place.is_some_and(|p| next.is_some_and(|n| slot(p) < slot(n)));
        if !stays {
            std::mem::swap(place, &mut next);
        }
    }
    next.is_none().then_some(())
}

/// Runs a change of the index.
fn change(change: impl FnOnce()) {
    let changes = CHANGES.load(Relaxed);
    CHANGES.store(changes + 1, Relaxed);
    fence(Release);
    change();
    CHANGES.store(changes + 2, Release);
}

impl Table {
    fn new(room: usize) -> &'static Self {
        let numbers = || (0..room).map(|_| AtomicUsize::new(0)).collect();
        Box::leak(Box::new(Self {
            base: numbers(),
            end: numbers(),
            reach: numbers(),
            range: (0..room).map(|_| AtomicPtr::default()).collect(),
        }))
    }

    /// Has the entry of `from` at `i` too.
    fn copy(&self, i: usize, of: &Table, from: usize) {
        self.base[i].store(of.base[from].load(Relaxed), Relaxed);
        self.end[i].store(of.end[from].load(Relaxed), Relaxed);
        self.range[i].store(of.range[from].load(Relaxed), Release);
    }

    /// Makes `reach` right for the `n` entries, of which those before `from` are as they were.
    fn reach(&self, from: usize, n: usize) {
        let mut reach = from
            .checked_sub(1)
            .map_or(0, |i| self.reach[i].load(Relaxed));
        for (end, to) in self.end[from..n].iter().zip(&self.reach[from..n]) {
            reach = reach.max(end.load(Relaxed));
            to.store(reach, Relaxed);
        }
    }
}

/// `range` is live from now on.
pub(super) fn insert(range: &'static Range) {
    let class = class_of(range);
    let n = class.len.load(Relaxed);
    let old = class.table();
    let at = old.map_or(0, |t| {
        t.base[..n].partition_point(|b| b.load(Relaxed) <= range.base())
    });
    let same = old.filter(|t| n < t.base.len());
    let table = same.unwrap_or_else(|| Table::new((2 * n).max(256)));
    // What stays where it is has to be copied into another table only.
    let first = if same.is_some() { at } else { 0 };
    change(|| {
        if let Some(old) = old {
            (at..n).rev().for_each(|i| table.copy(i + 1, old, i));
            (first..at).for_each(|i| table.copy(i, old, i));
        }
        table.base[at].store(range.base(), Relaxed);
        table.end[at].store(range.end(), Relaxed);
        table.range[at].store(std::ptr::from_ref(range).cast_mut(), Release);
        table.reach(first, n + 1);
        class.len.store(n + 1, Relaxed);
        class
            .table
            .store(std::ptr::from_ref(table).cast_mut(), Release);
    });
}

/// `range` is not live any more; it begins and ends where it did.
pub(super) fn remove(range: &'static Range) {
    let class = class_of(range);
    let Some(table) = class.table() else { return };
    let n = class.len.load(Relaxed);
    let first = table.base[..n].partition_point(|b| b.load(Relaxed) < range.base());
    let is = |r: &AtomicPtr<Range>| std::ptr::eq(r.load(Relaxed), range);
    if let Some(i) = table.range[first..n].iter().position(is) {
        change(|| {
            (first + i + 1..n).for_each(|k| table.copy(k - 1, table, k));
            table.reach(first + i, n - 1);
            class.len.store(n - 1, Relaxed);
        });
    }
}
