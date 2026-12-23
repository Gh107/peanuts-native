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

/// Sorted by `base`. A table that became too small stays, as a reader may be in it.
struct Table {
    /// Where the range begins.
    base: Vec<AtomicUsize>,
    /// The furthest end of this range and all before it.
    reach: Vec<AtomicUsize>,
    range: Vec<AtomicPtr<Range>>,
}

static TABLE: AtomicPtr<Table> = AtomicPtr::new(std::ptr::null_mut());
static LEN: AtomicUsize = AtomicUsize::new(0);
/// Odd while the index changes; another number after each change.
static CHANGES: AtomicUsize = AtomicUsize::new(0);

fn table() -> Option<&'static Table> {
    // SAFETY: null or a leaked one.
    unsafe { TABLE.load(Acquire).as_ref() }
}

/// Every live range over a byte of `[lo, hi)`, by their slots.
pub(super) fn over(lo: usize, hi: usize, mut to: impl FnMut(&'static Range)) {
    let here = |range: &Range| range.base() < hi && range.end() > lo;
    if let Some(found) = look_up(lo, hi) {
        let live = |r: &&Range| r.live.load(Acquire) && here(r);
        found.into_iter().flatten().filter(live).for_each(to);
        return;
    }
    for_each_live(|range| {
        if here(range) {
            to(range);
        }
    });
}

/// The ranges [`over`] is about. `None`: the index changed meanwhile, or there are too many for this.
fn look_up(lo: usize, hi: usize) -> Option<[Option<&'static Range>; 8]> {
    let changes = CHANGES.load(Acquire);
    let mut found = [None; 8];
    if let Some(table) = table() {
        // The first range that begins at or after the end.
        let (mut first, mut end) = (0usize, LEN.load(Relaxed));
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
            // SAFETY: null or a range, which stays where it is.
            let range = unsafe { table.range.get(i)?.load(Acquire).as_ref() }?;
            if range.end() > lo {
                place(&mut found, range)?;
            }
        }
    }
    fence(Acquire);
    (changes & 1 == 0 && CHANGES.load(Relaxed) == changes).then_some(found)
}

/// Puts `range` among the found ones, which are in the order of their slots. `None`: there is no room.
fn place(found: &mut [Option<&'static Range>; 8], range: &'static Range) -> Option<()> {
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

/// The index has `n` ranges now, from the place `from` on these ones.
fn change(table: &Table, from: usize, n: usize, entries: &[*mut Range]) {
    let changes = CHANGES.load(Relaxed);
    CHANGES.store(changes + 1, Relaxed);
    fence(Release);
    let mut reach = match from {
        0 => 0,
        i => table.reach[i - 1].load(Relaxed),
    };
    for (i, &range) in (from..n).zip(entries) {
        // SAFETY: a live range.
        let (base, end) = unsafe { ((*range).base(), (*range).end()) };
        reach = reach.max(end);
        table.base[i].store(base, Relaxed);
        table.reach[i].store(reach, Relaxed);
        table.range[i].store(range, Release);
    }
    LEN.store(n, Relaxed);
    TABLE.store(std::ptr::from_ref(table).cast_mut(), Release);
    CHANGES.store(changes + 2, Release);
}

fn entries(table: &Table, from: usize) -> Vec<*mut Range> {
    let all = &table.range[from..LEN.load(Relaxed)];
    all.iter().map(|r| r.load(Relaxed)).collect()
}

/// `range` is live from now on.
pub(super) fn insert(range: &'static Range) {
    let n = LEN.load(Relaxed);
    let old = table();
    let at = old.map_or(0, |t| {
        t.base[..n].partition_point(|b| b.load(Relaxed) <= range.base())
    });
    let mut moved = vec![std::ptr::from_ref(range).cast_mut()];
    if let Some(old) = old.filter(|t| t.base.len() > n) {
        moved.extend(entries(old, at));
        return change(old, at, n + 1, &moved);
    }
    let room = (2 * n).max(1024);
    let new = Box::leak(Box::new(Table {
        base: (0..room).map(|_| AtomicUsize::new(0)).collect(),
        reach: (0..room).map(|_| AtomicUsize::new(0)).collect(),
        range: (0..room).map(|_| AtomicPtr::default()).collect(),
    }));
    let mut all = old.map_or(Vec::new(), |t| entries(t, 0));
    all.insert(at, moved[0]);
    change(new, 0, n + 1, &all);
}

/// `range` is not live any more.
pub(super) fn remove(range: &'static Range) {
    let Some(table) = table() else { return };
    let all = entries(table, 0);
    if let Some(at) = all.iter().position(|&r| std::ptr::eq(r, range)) {
        change(table, at, all.len() - 1, &all[at + 1..]);
    }
}
