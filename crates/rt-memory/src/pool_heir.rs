// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Which pool takes a placed segment that would leave the GPU (`vka_mem.c`).
//!
//! A pool is placed when the GPU is first given an address in it. Where a segment of another pool, or of one that has ended,
//! lies there already, the answer is "placed", and the pool holds nothing. So before such a segment goes, a live pool over it
//! takes it: Kirby and the Forgotten Land makes and ends small pools at any 4 KiB page all the time, several of them in one
//! segment, and its shots were invisible when the memory under them had gone (4.6 million vertex streams read zeros).

use crate::guest::PnHoles;
use std::ffi::{c_int, c_void};

/// The caller's pools (`vka_mem.c` `g_pool`): `n` entries, `stride` bytes apart. Each starts with its start and its size (two
/// `uint64_t`) and has two `int`s: at `lazy_off`, not 0 while it is not wholly placed (one that is holds all of its segments),
/// and at `told_off`, not 0 once it was told that memory which only lingers is placed.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnPoolTable {
    pub pools: *const c_void,
    pub stride: usize,
    pub lazy_off: usize,
    pub told_off: usize,
    pub n: i32,
}

/// The first pool that needs the segment `[lo, hi)`, by its index; -1: none. `told`: only one that was told so while the segment
/// lingered; any other asks again and finds it lingering. Memory the host gave back (`holes`) is nobody's: a pool that lies
/// in it alone was not told that it is placed.
///
/// # Safety
/// `pools` must be as [`PnPoolTable`] says and not change meanwhile; `holes` must be null or valid.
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
    let needs = |&i: &i32| {
        // SAFETY: the caller's contract, for an entry of the table.
        let ([mem, size], lazy, was_told) = unsafe {
            let pool = pools.pools.byte_add(i as usize * pools.stride);
            let flag = |off| pool.byte_add(off).cast::<c_int>().read() != 0;
            (
                pool.cast::<[u64; 2]>().read(),
                flag(pools.lazy_off),
                flag(pools.told_off),
            )
        };
        let (from, to) = (mem.max(lo), mem.saturating_add(size).min(hi));
        lazy && (was_told || !told)
            && from < to
            && !holes.is_some_and(|holes| holes.covers(from, to))
    };
    (0..pools.n).find(needs).unwrap_or(-1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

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
            n: pools.len() as i32,
        };
        // SAFETY: the table is `pools`.
        unsafe { pn_mem_pool_heir(table, holes, 0x10000, 0x20000, told) }
    }

    #[test]
    fn a_pool_not_wholly_placed_takes_what_lies_under_it() {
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
}
