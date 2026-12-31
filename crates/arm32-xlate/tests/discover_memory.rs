// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! What discovery keeps stays small: spans and entries, not each block's IR. Counts every allocation of this test
//! binary while discovery runs on 1 MiB of A32 code made of short blocks.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use arm32_xlate::codegen::{TranslateOptions, translate};
use arm32_xlate::discover::{DiscoverOptions, Image, Reason, Seed, discover};

struct Counting;

static NOW: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: forwards to `System` and only counts sizes.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's layout goes to `System` unchanged.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let now = NOW.fetch_add(layout.size(), Relaxed) + layout.size();
            PEAK.fetch_max(now, Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        // SAFETY: `p` came from `alloc` above with this layout.
        unsafe { System.dealloc(p, layout) };
        NOW.fetch_sub(layout.size(), Relaxed);
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

#[test]
fn discovery_keeps_spans_not_blocks() {
    const BASE: u32 = 0x10_0000;
    // add r0, r0, #1; cmp r0, #7; beq <the next block>: one block and one entry every 12 bytes
    let code: Vec<u8> = (0..(1 << 20) / 12)
        .flat_map(|_| [0xE280_0001u32, 0xE350_0007, 0x0AFF_FFFF])
        .flat_map(u32::to_le_bytes)
        .collect();
    let modules = [Image {
        base: BASE,
        bytes: &code,
        text: 0..code.len() as u32,
    }];
    let seeds = [Seed {
        key: BASE,
        reason: Reason::Entry,
    }];
    let before = NOW.load(Relaxed);
    PEAK.store(before, Relaxed);
    let d = discover(&modules, &seeds, &DiscoverOptions::default());
    let peak = PEAK.load(Relaxed) - before;
    assert_eq!(d.blocks.len(), code.len() / 12);
    // About 5 bytes per byte of code; keeping every block's IR took about 140.
    assert!(
        peak < 8 * code.len(),
        "discovery peaked at {peak} bytes for {} bytes of code",
        code.len()
    );
    let c = translate(&modules, &d, &[], &TranslateOptions { optimize: true }).unwrap();
    assert_eq!((c.entries.len(), c.untranslated.len()), (d.blocks.len(), 0));
}
