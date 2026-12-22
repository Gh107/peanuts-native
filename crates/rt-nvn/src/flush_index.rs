// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The registered textures by address (`engine/gfx/nvn/nvn_texture.c` `g_ft`), so a flush of CPU-written memory tests the
//! textures near it instead of every registered one: DOOM Eternal registers about 13,000 and flushes from its job threads,
//! which spent most of their time in `ft_flush`, one at a time.
//!
//! The positions are those of the caller's list, kept in step with it: [`pn_nvn_fi_add`] appends, [`pn_nvn_fi_remove`] puts
//! the last entry in the place of the one that leaves. Each 64 KiB cell holds the positions of the textures that touch it;
//! a texture over 16 MiB (or an empty one) is in a list every lookup goes through. Not thread safe: the caller's lock
//! covers it.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

const CELL_SHIFT: u32 = 16;
const MAX_CELLS: u64 = 256;

/// Cell numbers come from guest addresses: one multiplication spreads them.
#[derive(Default)]
struct CellHasher(u64);

impl Hasher for CellHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, _: &[u8]) {
        unreachable!("a cell number is a u64")
    }

    fn write_u64(&mut self, cell: u64) {
        self.0 = cell.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(32);
    }
}

/// A texture's memory: `[lo, hi)`.
#[derive(Clone, Copy)]
struct Span {
    lo: u64,
    hi: u64,
}

impl Span {
    fn overlaps(self, a: u64, b: u64) -> bool {
        self.lo < b && a < self.hi
    }

    /// The first and last cell that hold it; none: it is in the wide list.
    fn cells(self) -> Option<(u64, u64)> {
        if self.hi <= self.lo {
            return None;
        }
        let (first, last) = (self.lo >> CELL_SHIFT, (self.hi - 1) >> CELL_SHIFT);
        (last - first < MAX_CELLS).then_some((first, last))
    }
}

/// The index over the registered textures.
#[derive(Default)]
pub struct PnNvnFlushIndex {
    spans: Vec<Span>,
    /// An emptied cell keeps its list for the next texture there, until the table has to grow.
    cells: HashMap<u64, Vec<u32>, BuildHasherDefault<CellHasher>>,
    wide: Vec<u32>,
    /// The last lookup's answer.
    found: Vec<u32>,
}

fn drop_position(list: &mut Vec<u32>, i: u32) {
    if let Some(k) = list.iter().rposition(|&x| x == i) {
        list.swap_remove(k);
    }
}

impl PnNvnFlushIndex {
    fn insert(&mut self, i: u32, span: Span) {
        let Some((first, last)) = span.cells() else {
            self.wide.push(i);
            return;
        };
        for cell in first..=last {
            if self.cells.len() == self.cells.capacity() {
                self.cells.retain(|_, list| !list.is_empty());
                self.cells.reserve(self.cells.len() + 1);
            }
            self.cells.entry(cell).or_default().push(i);
        }
    }

    fn unlink(&mut self, i: u32, span: Span) {
        let Some((first, last)) = span.cells() else {
            drop_position(&mut self.wide, i);
            return;
        };
        for cell in first..=last {
            if let Some(list) = self.cells.get_mut(&cell) {
                drop_position(list, i);
            }
        }
    }

    fn add(&mut self, span: Span) {
        self.insert(self.spans.len() as u32, span);
        self.spans.push(span);
    }

    fn remove(&mut self, i: usize) {
        let Some(&span) = self.spans.get(i) else {
            return;
        };
        self.unlink(i as u32, span);
        let last = self.spans.len() - 1;
        if i != last {
            let moved = self.spans[last];
            self.unlink(last as u32, moved);
            self.insert(i as u32, moved);
        }
        self.spans.swap_remove(i);
    }

    /// The positions of the textures that overlap `[a, b)`, highest first.
    fn find(&mut self, a: u64, b: u64) -> &[u32] {
        let Self {
            spans,
            cells,
            wide,
            found,
        } = self;
        found.clear();
        let (first, last) = (a >> CELL_SHIFT, b.wrapping_sub(1) >> CELL_SHIFT);
        if b <= a || last - first >= spans.len() as u64 {
            // The range wraps, or has more cells than there are textures (all of memory): every texture is tested.
            let all = 0..spans.len() as u32;
            found.extend(all.rev().filter(|&i| spans[i as usize].overlaps(a, b)));
            return found;
        }
        found.extend(wide.iter().filter(|&&i| spans[i as usize].overlaps(a, b)));
        for cell in first..=last {
            // A texture in several of the range's cells is taken from the first of them.
            let list = cells.get(&cell).map_or(&[][..], Vec::as_slice);
            found.extend(list.iter().filter(|&&i| {
                let span = spans[i as usize];
                cell == first.max(span.lo >> CELL_SHIFT) && span.overlaps(a, b)
            }));
        }
        found.sort_unstable_by(|x, y| y.cmp(x));
        found
    }
}

/// An empty index. It lives as long as the process.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_fi_new() -> *mut PnNvnFlushIndex {
    Box::into_raw(Box::default())
}

/// The texture appended to the caller's list lies in `size` bytes at `mem`.
///
/// # Safety
/// `index` must come from [`pn_nvn_fi_new`], with no other thread using it meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_fi_add(index: *mut PnNvnFlushIndex, mem: u64, size: u64) {
    // SAFETY: the caller's contract.
    unsafe { &mut *index }.add(Span {
        lo: mem,
        hi: mem.wrapping_add(size),
    });
}

/// The texture at position `i` leaves: the last one takes its place, in the caller's list too.
///
/// # Safety
/// As for [`pn_nvn_fi_add`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_fi_remove(index: *mut PnNvnFlushIndex, i: usize) {
    // SAFETY: the caller's contract.
    unsafe { &mut *index }.remove(i);
}

/// The positions of the textures that overlap `[a, b)` and their number, highest first: a caller that removes them in this
/// order moves only entries it has looked at. They stay valid until the next lookup.
///
/// # Safety
/// As for [`pn_nvn_fi_add`]; `index` may be null (nothing registered yet). `n` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_fi_find(
    index: *mut PnNvnFlushIndex,
    a: u64,
    b: u64,
    n: *mut usize,
) -> *const u32 {
    // SAFETY: the caller's contract.
    let found = unsafe { index.as_mut() }.map_or(&[][..], |index| index.find(a, b));
    // SAFETY: as above.
    unsafe { *n = found.len() };
    found.as_ptr()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Random(u64);

    impl Random {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }
    }

    /// A lookup against a test of every texture.
    fn check(index: &mut PnNvnFlushIndex, a: u64, b: u64) -> Vec<u32> {
        let spans = index.spans.iter().enumerate().rev();
        let every: Vec<u32> = spans
            .filter(|(_, s)| s.lo < b && a < s.hi)
            .map(|(i, _)| i as u32)
            .collect();
        assert_eq!(index.find(a, b), every, "[{a:#x}, {b:#x})");
        every
    }

    #[test]
    fn a_flush_finds_what_a_test_of_every_texture_finds() {
        let mut random = Random(0x2545_F491_4F6C_DD1D);
        let mut index = PnNvnFlushIndex::default();
        let (mut flushes, mut found) = (0, 0);
        for _ in 0..60_000 {
            match random.below(10) {
                // Mostly textures of up to 4 MiB in 256 MiB of pools, a few over the 16 MiB of the cells, some empty.
                0..=3 if index.spans.len() < 4096 => {
                    let lo = random.below(256 << 20);
                    let size = match random.below(50) {
                        0 => (16 << 20) + random.below(64 << 20),
                        1 => 0,
                        _ => 1 + random.below(4 << 20),
                    };
                    index.add(Span { lo, hi: lo + size });
                }
                4 | 5 if !index.spans.is_empty() => {
                    let n = index.spans.len();
                    index.remove(random.below(n as u64) as usize);
                    assert_eq!(index.spans.len(), n - 1);
                }
                _ => {
                    let a = random.below(256 << 20);
                    let n = 1 + match random.below(4) {
                        0 => random.below(64 << 20),
                        _ => random.below(256 << 10),
                    };
                    let hits = check(&mut index, a, a + n);
                    for &i in &hits {
                        index.remove(i as usize);
                    }
                    assert!(index.find(a, a + n).is_empty());
                    flushes += 1;
                    found += hits.len();
                }
            }
        }
        assert!(flushes > 20_000 && found > 10_000);
    }

    #[test]
    fn a_flush_of_all_memory_or_a_wrapped_one_finds_the_same() {
        let mut random = Random(0x9E37_79B9_7F4A_7C15);
        let mut index = PnNvnFlushIndex::default();
        for _ in 0..500 {
            let lo = random.below(1 << 39);
            let hi = lo + random.below(32 << 20);
            index.add(Span { lo, hi });
        }
        assert_eq!(check(&mut index, 0, u64::MAX).len(), 500);
        assert!(check(&mut index, 1 << 38, 1 << 39).len() > 100);
        // `a + n` past the end of the address space: only what C's own test of an entry lets through.
        let lo = index.spans[7].lo;
        check(&mut index, lo, lo - 1);
        check(&mut index, 1 << 38, 1 << 37);
        check(&mut index, 0, 0);
    }

    #[test]
    fn nothing_registered_finds_nothing() {
        let mut n = 1;
        // SAFETY: null is allowed.
        unsafe { pn_nvn_fi_find(std::ptr::null_mut(), 0, 1 << 40, &mut n) };
        assert_eq!(n, 0);
        let mut index = PnNvnFlushIndex::default();
        index.remove(0);
        assert!(index.find(0, 1 << 40).is_empty());
    }
}
