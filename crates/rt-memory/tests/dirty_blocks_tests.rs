// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Protections in blocks: the memory maps a pool is split into. In a process of its own, as the size of the blocks is the process's.
#![cfg(target_os = "linux")]

use rt_memory::dirty::{
    PnMemDirtySetup, pn_mem_dirty_add, pn_mem_dirty_before_write, pn_mem_dirty_block_at_least,
    pn_mem_dirty_block_bytes, pn_mem_dirty_now, pn_mem_dirty_protect, pn_mem_dirty_since,
    pn_mem_dirty_start,
};
use std::ffi::{c_int, c_void};

extern "C" fn skip_chunks() -> c_int {
    1
}

/// Where the maps inside `[at, at + len)` begin, from `at`.
fn splits(at: usize, len: usize) -> Vec<usize> {
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
    let starts = maps
        .lines()
        .filter_map(|l| usize::from_str_radix(l.split('-').next()?, 16).ok());
    starts
        .filter(|s| (at + 1..at + len).contains(s))
        .map(|s| s - at)
        .collect()
}

/// Small textures all over a pool, uploaded and written: page by page nearly every page ends as a map of its own, and the kernel's
/// driver never joins them again. In blocks, no split falls inside a block.
#[test]
fn blocks_bound_the_splits_and_no_write_is_missed() {
    const PAGE: usize = 4096;
    const LEN: usize = 16 << 20;
    const BLOCK: usize = 256 << 10;
    let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
    // SAFETY: new memory, with room to begin at a block's start.
    let memory = unsafe {
        let access = libc::PROT_READ | libc::PROT_WRITE;
        libc::mmap(std::ptr::null_mut(), LEN + BLOCK, access, flags, -1, 0)
    };
    assert_ne!(memory, libc::MAP_FAILED);
    let start = memory.addr().next_multiple_of(BLOCK);
    let setup = PnMemDirtySetup {
        block_kb: 64,
        block_at: 1000,
        fault_run_kb: 128,
        fault_sites: false,
        skip_chunks,
    };
    // SAFETY: it lives.
    unsafe { pn_mem_dirty_start(&setup) };
    pn_mem_dirty_add(start as *const c_void, LEN);

    let play = |frames: usize| {
        let mut random = 88_172_645_463_325_252_u64;
        for _ in 0..frames {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            let at = start + (random as usize % (LEN / PAGE / 2)) * 2 * PAGE;
            let stamp = pn_mem_dirty_now();
            pn_mem_dirty_protect(at as *const c_void, PAGE);
            let written = || pn_mem_dirty_since(at as *const c_void, PAGE, stamp) != 0;
            assert!(!written());
            if random % 5 < 2 {
                pn_mem_dirty_before_write(at as *mut c_void, 16);
                assert!(written());
            }
        }
    };
    play(900);
    assert_eq!(pn_mem_dirty_block_bytes(), 0);
    assert!(splits(start, LEN).len() > 700, "page by page");

    play(4000);
    assert_eq!(
        pn_mem_dirty_block_bytes(),
        64 << 10,
        "from the 1,000th region on"
    );
    pn_mem_dirty_before_write(start as *mut c_void, LEN);
    assert_eq!(splits(start, LEN), [], "all writable again");
    play(4000);
    let made = splits(start, LEN);
    assert!(!made.is_empty() && made.iter().all(|s| s % (64 << 10) == 0));

    assert_eq!(pn_mem_dirty_block_at_least(BLOCK), BLOCK);
    assert_eq!(
        pn_mem_dirty_block_at_least(128 << 10),
        BLOCK,
        "blocks only grow"
    );
    assert_eq!(
        pn_mem_dirty_block_at_least(BLOCK + 1),
        BLOCK,
        "a power of 2"
    );
    pn_mem_dirty_before_write(start as *mut c_void, LEN);
    play(4000);
    assert!(splits(start, LEN).iter().all(|s| s % BLOCK == 0));
}
