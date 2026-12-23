// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The passes of LSFG 4 for many sizes: what runs side by side never touches the same image, and nothing is read that no
//! pass has written.

use rt_framegen::lsfg4::{
    AutoFlow, Constants, Format, Measured, NOTHING, OUTPUT, Part, Pass, Plan, flow_for, groups,
};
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
        // one pass may name an image for what nobody needs more than once
        for i in used(&p.writes).collect::<HashSet<_>>() {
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
            // the first frame in bank 0, then four pairs as one stream: the banks change with every frame, and nothing but
            // the passes' own barriers stands between two of them
            let mut ready = HashSet::from([plan.frames[0], plan.frames[1], plan.past]);
            let mut stream = plan.prepare[0].clone();
            for bank in [1, 0, 1, 0] {
                stream.extend_from_slice(&plan.prepare[bank]);
                stream.extend_from_slice(&plan.compare[bank]);
                stream.push(plan.generate[bank].clone());
            }
            check(&stream, &mut ready);
            for p in plan.prepare.iter().chain(&plan.compare).flatten() {
                assert!(p.cover[0] > 0 && !p.writes.is_empty() && !p.writes.contains(&NOTHING));
                let mut ids = used(&p.reads).chain(used(&p.writes));
                assert!(ids.all(|i| (i as usize) < plan.images.len()));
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

fn at(pair_ms: f64) -> Measured {
    Measured {
        pair_ms,
        each_ms: 0.25,
        generated: 1.0,
    }
}

/// Plays `times` (a pair's milliseconds at 25, 35, 50, 75 and 100 %) until the choice stays.
fn settles(times: [f64; 5], each_ms: f64, generated: f64, frame_ms: f64) -> u32 {
    let mut auto = AutoFlow::default();
    let step = |percent| [25, 35, 50, 75, 100].iter().position(|p| *p == percent);
    let measure = |auto: &AutoFlow| Measured {
        pair_ms: times[step(auto.percent()).unwrap()],
        each_ms,
        generated,
    };
    for _ in 0..12 {
        auto.measured(measure(&auto), frame_ms);
    }
    assert!(!auto.measured(measure(&auto), frame_ms), "and it does stay");
    auto.percent()
}

#[test]
fn the_motion_takes_what_fits_a_fifth_of_a_frame() {
    // an AYN Thor (Adreno 740) on 2026-12-23, Turnip T30, 1920x1080: in Mario Kart 8 at 25 and 50 %, 35 % between them,
    // the others reckoned; 1280x720 as without a game, a quarter more for the lower clock in one
    let full = [4.6, 6.3, 9.8, 19.0, 33.0];
    let hd = [1.94, 2.65, 4.18, 7.75, 13.1].map(|t| t * 1.3);
    let (thirty, forty, sixty) = (1000.0 / 30.0, 1000.0 / 40.0, 1000.0 / 60.0);
    for frame in [thirty, forty, sixty] {
        assert_eq!(settles(full, 0.85, 1.0, frame), 25);
    }
    assert_eq!(settles(hd, 0.35, 1.0, thirty), 50);
    assert_eq!(settles(hd, 0.35, 1.0, forty), 35);
    assert_eq!(settles(hd, 0.35, 1.0, sixty), 25);
    // a fast and a slow GPU
    assert_eq!(settles(hd.map(|t| t / 8.0), 0.1, 3.0, thirty), 100);
    assert_eq!(settles(hd.map(|t| t * 9.0), 2.0, 1.0, thirty), 25);

    // small pictures: no less than the pyramid needs
    assert_eq!(flow_for([1280, 720], 25), 25);
    assert_eq!(flow_for([640, 360], 25), 36);
    assert!(Plan::new([640, 360], flow_for([640, 360], 25)).is_some());
    assert_eq!(flow_for([100, 60], 25), 100);
}

#[test]
fn a_step_that_was_too_much_is_tried_again_later_and_later() {
    let frame = 1000.0 / 30.0; // 64 of them take 2.1 s
    let mut auto = AutoFlow::default();
    let mut tries = Vec::new();
    for n in 0..300 {
        // 35 % looks cheap from below and is not
        let m = at(if auto.percent() == 25 { 3.0 } else { 20.0 });
        if auto.measured(m, frame) && auto.percent() == 35 {
            tries.push(n);
        }
    }
    let waits: Vec<i32> = tries.windows(2).map(|w| (w[1] - w[0]) * 64 / 30).collect();
    assert_eq!(tries[0], 0);
    for (wait, seconds) in waits.iter().zip([30, 60, 120, 240, 240]) {
        assert!((seconds..seconds + 7).contains(wait), "{waits:?}");
    }
}

#[test]
fn a_game_that_fills_the_gpu_gets_the_least() {
    // 28 ms of its own for a frame, and every millisecond of LSFG 4 on top
    let own = 28.0;
    let play = |auto: &mut AutoFlow, times: [f64; 3], each_ms: f64| {
        let i = [25, 35, 50].iter().position(|p| *p == auto.percent());
        let m = Measured {
            pair_ms: times[i.unwrap()],
            each_ms,
            generated: 1.0,
        };
        let frame_ms = own + m.pair_ms + each_ms;
        auto.measured(m, frame_ms);
        frame_ms
    };
    // 1920x1080 on an Adreno 740: it stays where it starts
    let mut auto = AutoFlow::default();
    for _ in 0..200 {
        let frame_ms = play(&mut auto, [4.6, 6.3, 9.8], 0.85);
        assert_eq!((auto.percent(), frame_ms), (25, 33.45));
    }
    // 1280x720: 50 % fits its share and costs the game more than 5 %, so it is only tried now and then
    let (mut auto, mut tried) = (AutoFlow::default(), 0);
    for _ in 0..200 {
        play(&mut auto, [2.5, 3.4, 5.4], 0.35);
        tried += i32::from(auto.percent() == 50);
    }
    assert_eq!(auto.percent(), 35);
    assert!((1..=6).contains(&tried), "{tried}");
}

#[test]
fn a_game_that_gets_slower_by_itself_does_not_hold_the_choice_down() {
    // Mario Kart 8 loads at more than 60 frames a second and is held to 30 then: the choice goes by the frames there are
    let mut auto = AutoFlow::default();
    let hd = |auto: &AutoFlow| at([2.5, 3.4, 5.4][(auto.percent() as usize - 25) / 10]);
    assert!(!auto.measured(hd(&auto), 15.0));
    for _ in 0..40 {
        auto.measured(hd(&auto), 1000.0 / 30.0);
    }
    assert_eq!(auto.percent(), 50);
}

#[test]
fn more_than_its_share_at_the_lowest_step_is_said_once() {
    let (thirty, sixty) = (1000.0 / 30.0, 1000.0 / 60.0);
    let mut auto = AutoFlow::default();
    assert_eq!(auto.over(at(5.2), thirty), None);
    assert_eq!(auto.over(at(5.2), sixty), Some(sixty * 0.2));
    assert_eq!(auto.over(at(5.2), sixty), None);
    auto.resized();
    assert!(auto.over(at(5.2), sixty).is_some());
    // a higher step goes down first
    let mut auto = AutoFlow::default();
    assert!(auto.measured(at(1.0), thirty));
    assert_eq!(auto.over(at(9.0), thirty), None);
}

#[test]
fn the_small_first_programs_words_are_its_sources() {
    use sha2::{Digest, Sha256};
    let source = include_str!("../shaders/pyramid.comp").replace('\r', "");
    let hash: String = Sha256::digest(source.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        hash,
        rt_framegen::pyramid_spv::PYRAMID_SOURCE,
        "shaders/pyramid.comp changed: make the words in src/pyramid_spv.rs again (its header says how)"
    );
}

#[test]
fn the_small_first_program_binds_what_the_original_does() {
    use rt_framegen::pyramid_spv::{PYRAMID_GROUP, PYRAMID_SPV};
    let (mut bindings, mut group) = (Vec::new(), None);
    let mut at = 5;
    while at < PYRAMID_SPV.len() {
        let (op, length) = (PYRAMID_SPV[at] & 0xffff, (PYRAMID_SPV[at] >> 16) as usize);
        let words = &PYRAMID_SPV[at + 1..at + length];
        match (op, words) {
            (71, [_, 33, slot]) => bindings.push(*slot),
            (71, [_, 34, set]) => assert_eq!(*set, 0),
            (16, [_, 17, x, y, z]) => group = Some([*x, *y, *z]),
            _ => {}
        }
        at += length;
    }
    // constants, sampler, texture and eight images, less the copy of the frame nobody reads
    bindings.sort_unstable();
    assert_eq!(bindings, [0, 1, 2, 4, 5, 6, 7, 8, 9, 10]);
    assert_eq!(group, Some(PYRAMID_GROUP));
}
