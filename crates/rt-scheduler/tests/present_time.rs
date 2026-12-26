// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! When an image is due (`present_time.rs`).

use rt_scheduler::{
    PN_FG_PHASE_AGAIN_FRAMES, PN_FG_PHASE_CALM_FRAMES, PN_FG_PHASE_EARLY_CALM_FRAMES,
    PN_FG_PHASE_LATCH_NS, PN_FG_PHASE_SPARE_NS, PnFgPhase, PnPresentClock, PnPresentImage,
    PnPresentTime, pn_sched_fg_phase_done, present_pace, present_time,
};

const MS: u64 = 1_000_000;
const S: u64 = 1000 * MS;
const ANCHOR: u64 = 11 * S;
const R60: u64 = 16_715_000;
const R120: u64 = 8_357_500;
/// What Android asked for on the AYN Thor.
const LEAD: u64 = 11_333_333;

fn clock(r: u64) -> PnPresentClock {
    let mut c = PnPresentClock::default();
    (c.panel.period, c.panel.last) = (r, ANCHOR);
    c
}

fn game_frame(r: u64, period: u64, now: u64) -> PnPresentImage {
    PnPresentImage {
        now,
        refresh: r,
        period,
        deadline: LEAD,
        game: true,
        grid_on: true,
        fg_grid_on: true,
        ..PnPresentImage::default()
    }
}

/// A game that queues a frame every `period`, some of them `late_by`. It catches up when late by less
/// than a period, else its beat starts over (`present_pace`). Returns each frame's queueing time and
/// its desired time.
fn play(
    r: u64,
    period: u64,
    frames: u64,
    late_by: impl Fn(u64) -> u64,
) -> Vec<(u64, PnPresentTime)> {
    let mut c = clock(r);
    let mut beat = ANCHOR;
    (0..frames)
        .map(|f| {
            let now = beat + period + late_by(f);
            beat = present_pace(beat, now, period).beat;
            (now, present_time(&mut c, &game_frame(r, period, now)))
        })
        .collect()
}

fn queued_ms(shown: &(u64, PnPresentTime)) -> u64 {
    (shown.1.grid - shown.0) / MS
}

#[test]
fn a_hitch_starts_the_chain_over() {
    let hitch = |f| if f == 100 { 10 * MS } else { 0 };
    let shown = play(R60, R60, 1000, hitch);
    assert_eq!(queued_ms(&shown[99]), 16);
    assert!(shown[100].1.late && shown.iter().filter(|s| s.1.late).count() == 1);
    assert_eq!(queued_ms(&shown[999]), 33, "it stays a refresh deeper");
}

#[test]
fn every_frame_reaches_its_refresh() {
    let jitter = |f: u64| f * 7919 % 13 * MS + if f % 211 == 0 { 40 * MS } else { 0 };
    for (r, period) in [
        (R60, R60),
        (R120, R120),
        (R120, 2 * R120),
        (R60, 2 * R60),
        (R120, 4 * R120),
    ] {
        for (now, at) in play(r, period, 5000, jitter) {
            assert!(at.grid >= now + LEAD.max(r / 2));
        }
    }
}

#[test]
fn frame_generation_on_the_grid_and_off_it() {
    let frame = |now| PnPresentImage {
        framegen: true,
        limit: 30,
        ..game_frame(R120, 2 * R120, now)
    };
    // its images keep their own hold; a game frame without any is held to the limit
    for (generated, holds) in [(true, 2), (false, 4)] {
        let mut c = clock(R120);
        let image = |now| PnPresentImage {
            generated,
            ..frame(now)
        };
        let first = present_time(&mut c, &image(ANCHOR + MS));
        c.grid.before = 0;
        let next = present_time(&mut c, &image(ANCHOR + MS + holds * R120));
        assert_eq!(next.grid, first.grid + holds * R120);
        // the learned lead hears of each one with the time it asks for
        assert_eq!(c.lead.count, 2);
        assert_eq!(c.lead.pending[1].desired, next.want);
        assert_eq!(next.lead, c.lead.lead);
    }
    // DM_VK_FG_GRID=0: one hold after the image before, at least a refresh
    for (period, step) in [(2 * R120, 2 * R120), (R120 / 2, R120)] {
        let mut c = clock(R120);
        let image = |now| PnPresentImage {
            generated: true,
            fg_grid_on: false,
            period,
            ..frame(now)
        };
        let first = present_time(&mut c, &image(ANCHOR));
        let next = present_time(&mut c, &image(ANCHOR + MS));
        assert_eq!((first.grid, next.grid, c.lead.count), (0, 0, 0));
        assert_eq!((next.want - first.want, next.period), (step, step));
    }
    // DM_VK_PRESENT_GRID=0, and frame generation off with its grid on: no meter
    let mut c = clock(R120);
    let off = PnPresentImage {
        grid_on: false,
        ..game_frame(R120, 2 * R120, ANCHOR)
    };
    assert_eq!(present_time(&mut c, &off).grid, 0);
    assert_ne!(
        present_time(&mut c, &game_frame(R120, 2 * R120, ANCHOR)).grid,
        0
    );
    assert_eq!(c.lead.count, 0);
}

#[test]
fn a_time_without_a_grid_and_none_at_all() {
    // not measured yet: a 30 fps game is due one period after the frame before
    let mut c = PnPresentClock::default();
    let at = present_time(&mut c, &game_frame(R60, 2 * R60, ANCHOR));
    assert_eq!((at.want, at.grid), (ANCHOR - R60 / 2, 0));
    let at = present_time(&mut c, &game_frame(R60, 2 * R60, ANCHOR + MS));
    assert_eq!(at.want, ANCHOR + 2 * R60 - R60 / 2);
    // and one frame a refresh goes out at once
    let at = present_time(&mut c, &game_frame(R60, R60, ANCHOR + 2 * MS));
    assert_eq!((at.want, c.last_desired), (0, 0));
    // the limit is the hold: a 120 fps period at a limit of 30 stays four refreshes
    let mut c = clock(R120);
    let ask = |now| PnPresentImage {
        limit: 30,
        ..game_frame(R120, R120, now)
    };
    let first = present_time(&mut c, &ask(ANCHOR + MS));
    let next = present_time(&mut c, &ask(ANCHOR + 34 * MS));
    assert_eq!(next.grid, first.grid + 4 * R120);
}

#[test]
fn the_frame_limit_counts_while_frame_generation_makes_nothing() {
    let shown = |generated, game, limit| {
        let image = PnPresentImage {
            framegen: true,
            generated,
            game,
            limit,
            fg_grid_on: false,
            ..game_frame(R120, 8_333_333, 5 * S)
        };
        let mut c = clock(R120);
        present_time(&mut c, &image);
        let next = present_time(&mut c, &image);
        next.want - (image.now - R120 / 2)
    };
    // the game declares the 120 Hz tick and is held to 60 fps
    assert_eq!(shown(false, true, 60), S / 60);
    assert_eq!(shown(false, true, 0), R120);
    assert_eq!(shown(false, true, 240), R120, "never under a refresh");
    assert_eq!(shown(true, true, 60), R120, "the pair's own hold");
    assert_eq!(shown(true, false, 60), R120);
}

#[test]
fn fg_phase_hysteresis_and_latch_feedback() {
    assert_eq!(PN_FG_PHASE_LATCH_NS, 3 * MS);
    assert_eq!(PN_FG_PHASE_SPARE_NS, 4 * MS);
    assert_eq!(PN_FG_PHASE_CALM_FRAMES, 300);

    // One isolated small miss (<= 1 refresh) is absorbed without shifting the timeline.
    let mut p = PnFgPhase::default();
    p.record_first(ANCHOR);
    assert_eq!(p.on_done(ANCHOR - MS, R120), 0); // late by 2 ms (< 1 refresh)
    assert_eq!(p.moved_later, 0);

    // A second small miss within AGAIN frames shifts later by one refresh.
    p.record_first(ANCHOR);
    assert_eq!(p.on_done(ANCHOR - MS, R120), R120 as i64);
    assert_eq!(p.moved_later, 1);

    // Once past AGAIN frames, a small miss is ignored again.
    for _ in 0..PN_FG_PHASE_AGAIN_FRAMES {
        p.record_first(ANCHOR);
        assert_eq!(p.on_done(ANCHOR - 10 * MS, R120), 0);
    }
    p.record_first(ANCHOR);
    assert_eq!(p.on_done(ANCHOR - MS, R120), 0);
    assert_eq!(p.moved_later, 1);

    // A large miss (> 1 refresh) always shifts later immediately by ceil(late / refresh).
    p.record_first(ANCHOR);
    assert_eq!(p.on_done(ANCHOR + 10 * MS, R120), (2 * R120) as i64);
    assert_eq!(p.moved_later, 2);

    // Early frames without enough spare headroom do NOT pull earlier after 300 calm frames.
    p.reset();
    for _ in 0..PN_FG_PHASE_CALM_FRAMES {
        p.record_first(ANCHOR);
        // late = -R120 - 2 ms (less than SPARE = 4 ms)
        assert_eq!(p.on_done(ANCHOR - R120 - 5 * MS, R120), 0);
    }
    assert_eq!(p.moved_earlier, 0);

    // Early frames with >= SPARE headroom pull earlier by one refresh after 300 calm frames.
    for i in 0..PN_FG_PHASE_CALM_FRAMES {
        p.record_first(ANCHOR);
        let shift = p.on_done(ANCHOR - R120 - 8 * MS, R120);
        if i + 1 < PN_FG_PHASE_CALM_FRAMES {
            assert_eq!(shift, 0);
        } else {
            assert_eq!(shift, -(R120 as i64));
        }
    }
    assert_eq!(p.moved_earlier, 1);

    // Far too early (< -2.5 * refresh) pulls earlier after just 90 calm frames.
    for i in 0..PN_FG_PHASE_EARLY_CALM_FRAMES {
        p.record_first(ANCHOR);
        let shift = p.on_done(ANCHOR - 3 * R120 - 3 * MS, R120);
        if i + 1 < PN_FG_PHASE_EARLY_CALM_FRAMES {
            assert_eq!(shift, 0);
        } else {
            assert_eq!(shift, -(R120 as i64));
        }
    }
    assert_eq!(p.moved_earlier, 2);
}

#[test]
fn present_time_records_first_image_and_c_phase_shifts_grid() {
    let mut c = clock(R120);
    let img = PnPresentImage {
        framegen: true,
        generated: true,
        limit: 30,
        ..game_frame(R120, 2 * R120, ANCHOR + MS)
    };
    let first = present_time(&mut c, &img);
    assert_eq!(c.phase.first, first.grid);
    // Second image in the same game frame must not overwrite `phase.first`.
    let second = present_time(
        &mut c,
        &PnPresentImage {
            generated: false,
            ..img
        },
    );
    assert_eq!(c.phase.first, first.grid);
    assert_ne!(second.grid, first.grid);

    // Large GPU completion miss pushes grid.last and grid.ideal later by exact whole refreshes.
    let (last_before, ideal_before) = (c.grid.last, c.grid.ideal);
    // SAFETY: valid local clock pointer.
    let shift = unsafe { pn_sched_fg_phase_done(&mut c, first.grid + 10 * MS, R120) };
    assert_eq!(shift, (2 * R120) as i64);
    assert_eq!(c.grid.last, last_before + 2 * R120);
    assert_eq!(c.grid.ideal, ideal_before + 2 * R120);
    // Null clock pointer is safe and returns 0.
    // SAFETY: null is documented as safe.
    assert_eq!(
        unsafe { pn_sched_fg_phase_done(std::ptr::null_mut(), 0, R120) },
        0
    );
}
