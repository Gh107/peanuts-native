// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The passes of LSFG 4 for many sizes: what runs side by side never touches the same image, and nothing is read that no
//! pass has written.

use rt_framegen::lsfg4::{Constants, Format, NOTHING, OUTPUT, Part, Pass, Plan, groups};
use std::collections::HashSet;

const SIZES: [[u32; 2]; 5] = [
    [1280, 720],
    [1920, 1080],
    [1024, 768],
    [960, 540],
    [2560, 1440],
];

fn used(ids: &[u32]) -> impl Iterator<Item = u32> + '_ {
    ids.iter().copied().filter(|&i| i != NOTHING && i != OUTPUT)
}

/// Runs `passes` as a GPU may: between two barriers in any order. `ready`: what has been written before.
fn check(passes: &[Pass], ready: &mut HashSet<u32>) {
    assert!(passes[0].barrier);
    let (mut reads, mut writes) = (HashSet::new(), HashSet::new());
    for p in passes {
        if p.barrier {
            ready.extend(writes.drain());
            reads.clear();
        }
        for i in used(&p.reads) {
            assert!(ready.contains(&i), "{p:?} reads {i} before it is written");
            assert!(!writes.contains(&i), "{p:?} reads {i} while it is written");
            reads.insert(i);
        }
        for i in used(&p.writes) {
            assert!(!reads.contains(&i), "{p:?} writes {i} while it is read");
            assert!(writes.insert(i), "{p:?} writes {i} beside another pass");
        }
    }
    ready.extend(writes);
}

#[test]
fn passes_side_by_side_never_share_an_image() {
    for size in SIZES {
        for flow in [25, 50, 75, 100] {
            let Some(plan) = Plan::new(size, flow) else {
                assert!(size[0].min(size[1]) * flow / 100 < 128);
                continue;
            };
            // the first frame in bank 0, then two pairs
            let mut ready = HashSet::from([plan.frames[0], plan.frames[1], plan.past]);
            check(&plan.prepare[0], &mut ready);
            for bank in [1, 0] {
                check(&plan.prepare[bank], &mut ready);
                check(&plan.compare[bank], &mut ready);
                check(&[plan.generate[bank].clone()], &mut ready);
            }
            for p in plan.prepare.iter().chain(&plan.compare).flatten() {
                assert!(used(&p.writes).count() > 0 && p.cover[0] > 0);
                assert!(
                    used(&p.reads)
                        .chain(used(&p.writes))
                        .all(|i| (i as usize) < plan.images.len())
                );
            }
        }
    }
}

#[test]
fn a_pair_at_720p() {
    let plan = Plan::new([1280, 720], 50).unwrap();
    let count = |passes: &[Pass]| (passes.len(), passes.iter().filter(|p| p.barrier).count());
    // seven levels; in the order they are written down every pass would wait for the one before
    assert_eq!(count(&plan.prepare[0]), (1 + 7 * 6, 7));
    assert_eq!(
        count(&plan.compare[0]),
        (5 + 7 * 2 * 13 + 3 * 2 * 6 + 1, 7 * 7 + 6 + 1)
    );

    let pyramid = &plan.prepare[1][0];
    assert_eq!((pyramid.program, pyramid.reads[0]), (401, plan.frames[1]));
    assert_eq!(groups(pyramid, [32, 32, 1]), [10, 6]);
    let last = plan.compare[0].last().unwrap();
    assert_eq!(
        (last.part, groups(last, [16, 16, 1])),
        (Part::Merge, [10, 6])
    );
    let g = &plan.generate[1];
    assert_eq!((g.reads.len(), groups(g, [16, 16, 1])), (13, [80, 45]));
    assert_eq!(g.reads[..2], [plan.frames[0], plan.frames[1]]);

    let bytes = |f| match f {
        Format::Rgba8 | Format::Rg16f => 4,
        Format::R16f => 2,
        Format::R8 => 1,
    };
    let all: u32 = plan
        .images
        .iter()
        .map(|i| i.size[0] * i.size[1] * bytes(i.format))
        .sum();
    assert!(all < 24 << 20, "{all} bytes");
}

#[test]
fn sizes_it_cannot_take() {
    assert!(Plan::new([1280, 720], 24).is_none());
    assert!(Plan::new([1280, 720], 101).is_none());
    assert!(Plan::new([640, 360], 25).is_none());
    assert!(Plan::new([5000, 720], 50).is_none());
    // a pyramid deeper than its first program makes
    let deep = Plan::new([1920, 1080], 100).unwrap();
    assert!(deep.prepare[0].iter().any(|p| p.program == 402));
}

#[test]
fn the_constant_block_is_the_programs() {
    let c = Constants::new(50, 0.25);
    // SAFETY: eight 32-bit numbers.
    let words: [u32; 8] = unsafe { std::mem::transmute(c) };
    let (scale, phase) = (2f32.to_bits(), 0.25f32.to_bits());
    assert_eq!(words, [0, 0, 0, 0, scale, phase, 0, 0]);
}
