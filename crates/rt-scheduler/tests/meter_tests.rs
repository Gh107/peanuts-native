// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `pn_sched_panel_meter_next` (`DM_VK_FG_GRID`) against a model of Android's compositor: at each
//! refresh it shows the newest image that is due and was queued in time, and drops older ones.

use core::ptr;
use rt_scheduler::{PnPanelGrid, pn_sched_panel_meter_next};

const ANCHOR: u64 = 11_000_000_000;

fn meter(g: &mut PnPanelGrid, r: u64, period: u64, now: u64, lead: u64) -> (u64, bool) {
    let mut late = 0;
    // SAFETY: both pointers are valid locals.
    let t = unsafe { pn_sched_panel_meter_next(g, ANCHOR, r, period, now, lead, &mut late) };
    (t, late != 0)
}

#[derive(Clone, Copy)]
struct Setup {
    /// The panel's real refresh, the driver's figure for it, and the compositor's queue deadline.
    refresh: u64,
    nominal: u64,
    lead: u64,
    /// Refreshes per game frame times ten, and images per game frame.
    tenths: u64,
    images: u64,
}

struct Image {
    queued: u64,
    due: u64,
}

/// Queue `frames` game frames, each with its generated images right before it. `stall` delays one.
fn queue(s: Setup, frames: u64, stall: u64, metered: bool) -> Vec<Image> {
    let interval = s.refresh * s.tenths / 10;
    let hold = s.nominal * s.tenths / 10 / s.images;
    let (mut grid, mut last, mut out) = (PnPanelGrid::default(), 0u64, Vec::new());
    for f in 0..frames {
        // The game's frames come 0 to 1 ms after their slot
        let mut now = ANCHOR + 1_000_000 + f * interval + (f * 7919 % 11) * 100_000;
        if f == frames / 2 {
            now += stall;
        }
        // A game that catches up queues its late frames right behind each other
        now = now.max(out.last().map_or(0, |i: &Image| i.queued + 500_000));
        grid.before = 0;
        for _ in 0..s.images {
            let due = if metered {
                meter(&mut grid, s.refresh, hold, now, s.lead).0 - s.refresh / 2
            } else {
                // The rule without the switch (vka_present.c, the chain of last desired time plus hold)
                last = if last == 0 {
                    now
                } else {
                    (last + hold.max(s.nominal)).max(now)
                };
                last - s.nominal / 2
            };
            out.push(Image { queued: now, due });
            now += 500_000;
        }
    }
    out
}

/// The refresh each image was shown at, `None` for one the compositor dropped.
fn compose(s: Setup, images: &[Image]) -> Vec<Option<u64>> {
    let mut shown = vec![None; images.len()];
    let (mut next, mut v) = (0, 0);
    while next < images.len() {
        let at = ANCHOR + v * s.refresh;
        let ready = images[next..]
            .iter()
            .take_while(|i| i.due <= at && i.queued + s.lead <= at)
            .count();
        if ready > 0 {
            next += ready;
            shown[next - 1] = Some(v);
        }
        v += 1;
    }
    shown
}

const THOR_60: Setup = Setup {
    refresh: 16_728_000,
    nominal: 16_666_666,
    lead: 16_666_667,
    tenths: 20,
    images: 2,
};
const THOR_120: Setup = Setup {
    refresh: 8_437_500,
    nominal: 8_333_333,
    lead: 11_333_333,
    tenths: 20,
    images: 2,
};

#[test]
fn every_image_is_shown_where_the_old_chain_drops_generated_ones() {
    for (name, s) in [
        ("30 to 60 on 60 Hz", THOR_60),
        ("60 to 120 on 120 Hz", THOR_120),
        (
            "30 to 60 on 120 Hz",
            Setup {
                tenths: 40,
                ..THOR_120
            },
        ),
        (
            "30 to 120 on 120 Hz",
            Setup {
                tenths: 40,
                images: 4,
                ..THOR_120
            },
        ),
        (
            "50 to 100 on 120 Hz",
            Setup {
                tenths: 24,
                ..THOR_120
            },
        ),
        (
            "40 to 80 on 120 Hz",
            Setup {
                tenths: 30,
                ..THOR_120
            },
        ),
    ] {
        let shown = compose(s, &queue(s, 600, 0, true));
        assert!(
            shown.iter().all(Option::is_some),
            "{name}: an image was dropped"
        );
        let steps: Vec<u64> = shown
            .windows(2)
            .map(|w| w[1].unwrap() - w[0].unwrap())
            .collect();
        let (min, max) = (steps.iter().min().unwrap(), steps.iter().max().unwrap());
        let even = s.tenths % (10 * s.images) == 0;
        assert!(
            max - min <= u64::from(!even),
            "{name}: holds of {min} to {max} refreshes"
        );
    }
    for s in [THOR_60, THOR_120] {
        let old = compose(s, &queue(s, 600, 0, false));
        let dropped = old.iter().step_by(2).filter(|i| i.is_none()).count();
        assert!(
            dropped > 100,
            "the old chain dropped only {dropped} of 600 generated images"
        );
    }
}

/// Refreshes from queueing to showing, averaged over the game frames `from..to`.
fn delay(s: Setup, images: &[Image], shown: &[Option<u64>], from: usize, to: usize) -> f64 {
    let n = s.images as usize;
    let sum: u64 = (from..to)
        .map(|f| f * n + n - 1)
        .map(|i| {
            ANCHOR + shown[i].expect("a game frame was dropped") * s.refresh - images[i].queued
        })
        .sum();
    sum as f64 / (to - from) as f64 / s.refresh as f64
}

#[test]
fn a_stall_adds_no_lasting_delay() {
    for s in [
        THOR_60,
        THOR_120,
        Setup {
            tenths: 24,
            ..THOR_120
        },
        Setup {
            tenths: 40,
            ..THOR_120
        },
        Setup {
            tenths: 40,
            images: 4,
            ..THOR_120
        },
    ] {
        let images = queue(s, 600, 5 * s.refresh, true);
        let shown = compose(s, &images);
        let lost = shown.iter().filter(|i| i.is_none()).count();
        assert!(lost <= 6, "{lost} images lost to a stall of 5 refreshes");
        let (before, after) = (
            delay(s, &images, &shown, 200, 300),
            delay(s, &images, &shown, 400, 600),
        );
        assert!(
            after <= before + 0.1,
            "{before:.2} refreshes of delay before the stall, {after:.2} after it"
        );
    }
}

#[test]
fn jitter_around_a_refresh_drops_no_image() {
    let (r, mut g, mut last) = (8_333_333, PnPanelGrid::default(), 0);
    for f in 0..2000u64 {
        // Every other frame reaches the queue just too late for the refresh the one before it made
        let now = ANCHOR + f * 2 * r + 5_000_000 + (f % 2) * 100_000;
        g.before = 0;
        for _ in 0..2 {
            let t = meter(&mut g, r, r, now, 11_636_666).0;
            assert!(t > last, "frame {f}");
            last = t;
        }
    }
}

#[test]
fn a_fractional_hold_keeps_its_average() {
    let r = 8_333_333;
    let (mut g, mut first, mut last) = (PnPanelGrid::default(), 0, 0);
    for i in 0..1001u64 {
        // 1.2 refreshes an image: 50 to 100 fps on a 120 Hz panel
        let (t, late) = meter(&mut g, r, 10_000_000, ANCHOR + i * 10_000_000, 11_333_333);
        assert!(!late || i == 0);
        assert_eq!((t - ANCHOR) % r, 0);
        assert!(i == 0 || t - last == r || t - last == 2 * r);
        if i == 0 {
            first = t;
        }
        last = t;
    }
    assert!((last - first).abs_diff(10_000_000_000) <= r);
}

#[test]
fn a_chain_far_ahead_restarts_and_bad_input_clears_it() {
    let r = 16_728_000;
    let mut g = PnPanelGrid {
        last: ANCHOR + 100 * r,
        ideal: ANCHOR + 100 * r,
        ..Default::default()
    };
    let (t, late) = meter(&mut g, r, r, ANCHOR + 1, 0);
    assert!(late && t == ANCHOR + r);
    for (r, period) in [(0, 16_666_666), (r, 0)] {
        g.last = ANCHOR;
        assert_eq!(meter(&mut g, r, period, ANCHOR, 0), (0, false));
        assert_eq!(g, PnPanelGrid::default());
    }
    // SAFETY: null pointers are allowed.
    unsafe {
        assert_eq!(
            pn_sched_panel_meter_next(ptr::null_mut(), ANCHOR, r, r, 0, 0, ptr::null_mut()),
            0
        );
        assert!(
            pn_sched_panel_meter_next(&mut g, ANCHOR, r, r, ANCHOR, 0, ptr::null_mut()) > ANCHOR
        );
    }
}

#[test]
fn a_chain_that_starts_over_counts_once_per_game_frame() {
    let (r, mut g) = (8_325_000, PnPanelGrid::default());
    assert!(!meter(&mut g, r, r, ANCHOR + 1, 0).1);
    // Every image of the next two game frames reaches the queue too late for its refresh
    for frame in 1..3 {
        g.before = 0;
        let late = [0, 1, 2].map(|i| meter(&mut g, r, r, ANCHOR + (frame * 30 + i * 5) * r, 0).1);
        assert_eq!(late, [true, false, false]);
    }
    // Only the second image of this one does
    g.before = 0;
    let now = g.last;
    assert!(!meter(&mut g, r, r, now, 0).1);
    assert!(meter(&mut g, r, r, now + 5 * r, 0).1);
}
