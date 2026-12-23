// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Which pool takes a placed segment that would leave the GPU (`vka_mem.c`).
//!
//! A pool is placed when the GPU is first given an address in it. Where a segment of another pool, or of one that has ended,
//! lies there already, the answer is "placed", and the pool holds nothing. So before such a segment goes, a live pool over it
//! takes it: Kirby and the Forgotten Land makes and ends small pools at any 4 KiB page all the time, several of them in one
//! segment, and its shots were invisible when the memory under them had gone (4.6 million vertex streams read zeros).
//!
//! A game can have thousands of pools (Breath of the Wild 4,000), and this is asked under the lock that every lookup of the
//! replay takes: so the pools are found by address.

use crate::guest::PnHoles;
use std::collections::BTreeMap;
use std::ffi::{c_int, c_void};
use std::sync::Mutex;

/// The caller's pools (`vka_mem.c` `g_pool`), `stride` bytes apart. Each has two `int`s: at `lazy_off`, not 0 while it is not
/// wholly placed (one that is holds all of its segments), and at `told_off`, not 0 once it was told that memory which only
/// lingers is placed.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnPoolTable {
    pub pools: *const c_void,
    pub stride: usize,
    pub lazy_off: usize,
    pub told_off: usize,
}

/// The pools by address: for each power of two, those whose size lies between it and the next, by their start and their entry
/// in the caller's table. So the pools of one class that reach a range start less than twice the class before it.
struct PoolIndex {
    by_size: [BTreeMap<(u64, i32), u64>; 64],
}

impl PoolIndex {
    const fn new() -> Self {
        Self {
            by_size: [const { BTreeMap::new() }; 64],
        }
    }

    /// Entry `i` is the pool `[mem, mem + size)`. One of no bytes lies over nothing.
    fn put(&mut self, i: i32, mem: u64, size: u64) {
        if let Some(class) = size.checked_ilog2() {
            self.by_size[class as usize].insert((mem, i), size);
        }
    }

    fn take(&mut self, i: i32, mem: u64, size: u64) {
        if let Some(class) = size.checked_ilog2() {
            self.by_size[class as usize].remove(&(mem, i));
        }
    }

    /// The pools over `[lo, hi)`: their entries, starts and sizes.
    fn over(&self, lo: u64, hi: u64) -> impl Iterator<Item = (i32, u64, u64)> {
        let used = self
            .by_size
            .iter()
            .enumerate()
            .filter(|(_, m)| !m.is_empty());
        used.flat_map(move |(class, pools)| {
            let from = lo.saturating_sub(u64::MAX >> (63 - class));
            pools
                .range((from, 0)..(hi.max(from), 0))
                .map(|(&(mem, i), &size)| (i, mem, size))
                .filter(move |&(_, mem, size)| mem.saturating_add(size) > lo)
        })
    }
}

static POOLS: Mutex<PoolIndex> = Mutex::new(PoolIndex::new());

/// Entry `i` of the caller's table is a new pool.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pool_came(i: i32, mem: u64, size: u64) {
    if let Ok(mut pools) = POOLS.lock() {
        pools.put(i, mem, size);
    }
}

/// The pool in entry `i` has ended, and the one in the last entry, `last`, has moved there (`last` may be `i`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pool_left(
    i: i32,
    mem: u64,
    size: u64,
    last: i32,
    last_mem: u64,
    last_size: u64,
) {
    if let Ok(mut pools) = POOLS.lock() {
        pools.take(i, mem, size);
        if last != i {
            pools.take(last, last_mem, last_size);
            pools.put(i, last_mem, last_size);
        }
    }
}

/// Whether a pool the game has not ended lies over `[lo, hi)`; the first one's start and size go to `mem` and `size`.
///
/// # Safety
/// Both must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_pool_over(lo: u64, hi: u64, mem: *mut u64, size: *mut u64) -> bool {
    let first = POOLS.lock().ok().and_then(|p| p.over(lo, hi).min());
    if let Some((_, start, bytes)) = first {
        for (to, value) in [(mem, start), (size, bytes)] {
            // SAFETY: the caller's contract.
            if let Some(to) = unsafe { to.as_mut() } {
                *to = value;
            }
        }
    }
    first.is_some()
}

/// The first pool that needs the segment `[lo, hi)`, by its index; -1: none. `told`: only one that was told so while the segment
/// lingered; any other asks again and finds it lingering. Memory the host gave back (`holes`) is nobody's: a pool that lies
/// in it alone was not told that it is placed.
///
/// # Safety
/// `pools` must be as [`PnPoolTable`] says, with the entries [`pn_mem_pool_came`] and [`pn_mem_pool_left`] were told of, and
/// not change meanwhile; `holes` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_pool_heir(
    pools: PnPoolTable,
    holes: *const PnHoles,
    lo: u64,
    hi: u64,
    told: bool,
) -> i32 {
    // SAFETY: the caller's contract.
    let holes = unsafe { holes.as_ref() };
    let needs = |&(i, mem, size): &(i32, u64, u64)| {
        // SAFETY: the caller's contract, for an entry of the table.
        let [lazy, was_told] = [pools.lazy_off, pools.told_off].map(|off| unsafe {
            let at = pools.pools.byte_add(i as usize * pools.stride + off);
            at.cast::<c_int>().read() != 0
        });
        let (from, to) = (mem.max(lo), mem.saturating_add(size).min(hi));
        lazy && (was_told || !told) && !holes.is_some_and(|holes| holes.covers(from, to))
    };
    let Ok(index) = POOLS.lock() else { return -1 };
    let heirs = index.over(lo, hi).filter(needs).map(|o| o.0);
    heirs.min().unwrap_or(-1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    /// The tests share the index: they take turns.
    static TURN: Mutex<()> = Mutex::new(());

    #[repr(C)]
    struct Pool {
        mem: u64,
        size: u64,
        lazy: c_int,
        told: c_int,
    }

    fn heir(pools: &[Pool], holes: &PnHoles, told: bool) -> i32 {
        let table = PnPoolTable {
            pools: pools.as_ptr().cast(),
            stride: size_of::<Pool>(),
            lazy_off: offset_of!(Pool, lazy),
            told_off: offset_of!(Pool, told),
        };
        for (i, pool) in pools.iter().enumerate() {
            pn_mem_pool_came(i as i32, pool.mem, pool.size);
        }
        // SAFETY: the table is `pools`.
        let heir = unsafe { pn_mem_pool_heir(table, holes, 0x10000, 0x20000, told) };
        for (i, pool) in pools.iter().enumerate().rev() {
            pn_mem_pool_left(i as i32, pool.mem, pool.size, i as i32, 0, 0);
        }
        heir
    }

    #[test]
    fn a_pool_not_wholly_placed_takes_what_lies_under_it() {
        let _turn = TURN.lock().unwrap();
        let pool = |mem, size, lazy, told| Pool {
            mem,
            size,
            lazy,
            told,
        };
        let none = PnHoles::default();
        let beside = [pool(0xf000, 0x1000, 1, 1), pool(0x20000, 0x1000, 1, 1)];
        assert_eq!(heir(&beside, &none, false), -1);
        let placed = [pool(0x10000, 0x10000, 0, 1)];
        assert_eq!(heir(&placed, &none, false), -1, "it holds its own");
        let over = [
            pool(0x1f000, 0x3000, 1, 0),
            pool(0xe000, 0x3000, 2, 1),
            pool(0x18000, 0x1000, 1, 1),
        ];
        assert_eq!([false, true].map(|told| heir(&over, &none, told)), [0, 1]);
    }

    #[test]
    fn memory_given_back_is_no_ones() {
        let _turn = TURN.lock().unwrap();
        let pool = [Pool {
            mem: 0x18000,
            size: 0x2000,
            lazy: 1,
            told: 0,
        }];
        let mut holes = PnHoles::default();
        holes.add(0x18000, 0x19000);
        assert_eq!(heir(&pool, &holes, false), 0, "a part of it is placed");
        holes.add(0x19000, 0x1b000);
        assert_eq!(heir(&pool, &holes, false), -1);
    }

    #[test]
    fn the_index_finds_what_a_look_at_every_pool_finds() {
        let mut x = 88172645463325252u64;
        let mut random = move |below: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % below
        };
        let mut index = PoolIndex::new();
        let mut pools: Vec<(u64, u64)> = Vec::new();
        for _ in 0..20_000 {
            if pools.len() < 60 && random(2) == 0 {
                let bits = random(24);
                let size = random(1 << bits);
                let mem = match random(20) {
                    0 => u64::MAX - size,
                    1 => 0,
                    _ => random(1 << 24),
                };
                index.put(pools.len() as i32, mem, size);
                pools.push((mem, size));
            } else if !pools.is_empty() {
                let i = random(pools.len() as u64) as usize;
                let last = pools.len() - 1;
                index.take(i as i32, pools[i].0, pools[i].1);
                if i != last {
                    index.take(last as i32, pools[last].0, pools[last].1);
                    index.put(i as i32, pools[last].0, pools[last].1);
                }
                pools.swap_remove(i);
            }
            let lo = random(1 << 24);
            let bits = random(22);
            let hi = lo + 1 + random(1 << bits);
            let mut found: Vec<_> = index.over(lo, hi).map(|o| o.0).collect();
            found.sort_unstable();
            let looked: Vec<_> = (0..pools.len())
                .filter(|&i| pools[i].0.max(lo) < pools[i].0.saturating_add(pools[i].1).min(hi))
                .map(|i| i as i32)
                .collect();
            assert_eq!(found, looked, "{lo:#x}-{hi:#x} of {pools:x?}");
        }
    }
}
