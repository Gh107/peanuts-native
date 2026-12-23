// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The learned lead (`meter_lead.rs`) with the metering rule against a compositor whose real queue
//! deadline is not the one the display reports.

use core::ptr;
use rt_scheduler::{
    PN_METER_PENDING, PnMeterLead, PnPanelGrid, pn_sched_meter_lead, pn_sched_meter_queued,
    pn_sched_meter_shown, pn_sched_panel_meter_next,
};

const ANCHOR: u64 = 11_000_000_000;
const R: u64 = 8_325_000;
const REPORTED: u64 = 11_333_333;

struct Run {
    lead: u64,
    lost: usize,
    /// Average time from queueing to showing of the last game frames, ns.
    delay: u64,
}

/// 60 to 120 fps for `frames` game frames; the compositor needs `needs(frame)` ns.
fn run(l: &mut PnMeterLead, frames: u64, needs: impl Fn(u64) -> u64) -> Run {
    let (mut g, mut queued, mut v) = (
        PnPanelGrid::default(),
        Vec::<(u64, u64, u64, bool)>::new(),
        0,
    );
    let (mut lost, mut delay, mut n, mut gpu) = (0, 0, 0, 0);
    for f in 0..frames {
        // The game's clock is not the panel's, so its frames pass every point of a refresh
        let now = ANCHOR + 1_000_000 + f * (2 * R + 3_000) + (f * 7919 % 11) * 40_000;
        while ANCHOR + v * R <= now {
            let at = ANCHOR + v * R;
            let ready = queued
                .iter()
                .take_while(|i| i.1 <= at && i.0 + i.2 <= at)
                .count();
            if ready > 0 {
                let i = queued[ready - 1];
                lost += ready - 1;
                queued.drain(..ready);
                // SAFETY: a valid local.
                unsafe { pn_sched_meter_shown(l, i.1, at, at, at - i.0 - i.2) };
                if i.3 && f > frames - 1000 {
                    delay += at - i.0;
                    n += 1;
                }
            }
            v += 1;
        }
        for i in 0..2u32 {
            let at = now + u64::from(i) * 400_000;
            g.before = i;
            // SAFETY: valid locals; `late` may be null.
            let due = unsafe {
                let lead = pn_sched_meter_lead(l, REPORTED, R);
                pn_sched_panel_meter_next(&mut g, ANCHOR, R, R, at, lead, ptr::null_mut()) - R / 2
            };
            // SAFETY: a valid local.
            unsafe { pn_sched_meter_queued(l, due, at) };
            // The GPU works in order: an image is ready no earlier than the one before it
            gpu = (at + needs(f)).max(gpu);
            queued.push((at, due, gpu - at, i == 1));
        }
    }
    Run {
        lead: l.lead,
        lost,
        delay: delay / n,
    }
}

#[test]
fn a_compositor_that_needs_less_is_learned() {
    let mut l = PnMeterLead::default();
    let learned = run(&mut l, 6000, |_| 4_000_000);
    assert_eq!(learned.lead, R / 2);
    assert!(learned.lost <= 4, "{} images lost", learned.lost);
    // Against the same compositor with the display's figure kept
    let mut fixed = PnMeterLead {
        lead: REPORTED,
        reported: REPORTED,
        refresh: R,
        run: u32::MAX,
        ..Default::default()
    };
    let kept = run(&mut fixed, 6000, |_| 4_000_000);
    assert!(
        kept.lead == REPORTED && kept.delay > learned.delay + 6_000_000,
        "{} against {} ns",
        kept.delay,
        learned.delay
    );
}

#[test]
fn a_compositor_that_needs_the_reported_time_loses_few_images() {
    for needs in [7_000_000, 9_000_000, 11_300_000] {
        // Ten minutes
        let ran = run(&mut PnMeterLead::default(), 36_000, |_| needs);
        assert!(
            ran.lost <= 60,
            "needs {needs}: {} of 72000 images lost",
            ran.lost
        );
        assert!(
            ran.lead + 1_000_000 >= needs,
            "needs {needs}: lead {}",
            ran.lead
        );
    }
}

#[test]
fn a_compositor_that_becomes_slower_is_followed() {
    let ran = run(&mut PnMeterLead::default(), 12_000, |f| {
        if f < 6000 { 4_000_000 } else { 9_000_000 }
    });
    assert!(ran.lost <= 60, "{} images lost", ran.lost);
    assert!(ran.lead >= 8_000_000);
}

#[test]
fn a_spike_of_the_gpu_does_not_raise_the_lead() {
    // 25 ms of GPU work in one game frame every ten seconds: beyond any lead there is
    let ran = run(&mut PnMeterLead::default(), 36_000, |f| {
        if f % 600 == 599 {
            25_000_000
        } else {
            4_000_000
        }
    });
    assert_eq!(ran.lead, R / 2);
}

#[test]
fn a_gpu_that_stays_slow_gets_all_the_lead_there_is() {
    let ran = run(&mut PnMeterLead::default(), 12_000, |f| {
        if f < 6000 { 4_000_000 } else { 13_000_000 }
    });
    assert!(ran.lead + 1_000_000 >= REPORTED, "lead {}", ran.lead);
}

/// Present times `late` refreshes after the planned one for `images` images from number `from` on,
/// two refreshes apart, each `spare` ns after it was ready.
fn shown_ready(l: &mut PnMeterLead, from: u64, images: u64, late: u64, spare: u64) -> Vec<u64> {
    (from..from + images)
        .map(|i| ANCHOR + i * 2 * R)
        .map(|due| {
            // SAFETY: a valid local.
            unsafe {
                let at = due + late * R;
                pn_sched_meter_queued(l, due - R / 2, due - REPORTED);
                pn_sched_meter_shown(l, due - R / 2, at, at, spare)
            }
        })
        .filter(|wait| *wait != 0)
        .collect()
}

/// The same with images that were ready when they were due.
fn shown(l: &mut PnMeterLead, from: u64, images: u64, late: u64) -> Vec<u64> {
    shown_ready(l, from, images, late, late * R + 1)
}

#[test]
fn a_display_at_half_its_rate_gets_a_few_pauses_and_teaches_nothing() {
    let mut l = PnMeterLead::default();
    // SAFETY: a valid local.
    unsafe { pn_sched_meter_lead(&mut l, REPORTED, R) };
    // A deadline missed by one refresh is something else, and with the display's own figure it
    // does not put off trying less
    assert!(shown(&mut l, 0, 500, 1).is_empty());
    assert_eq!((l.lead, l.run), (REPORTED, 120));
    // Five refreshes late: a pause after 60 images, the next ones 2 s and 4 s later, then no more.
    // The first image has none two refreshes before it
    assert!(shown(&mut l, 999, 60, 5).is_empty());
    assert_eq!(shown(&mut l, 1059, 1, 5), [250_000_000]);
    assert!(shown(&mut l, 1060, 119, 5).is_empty());
    assert_eq!(shown(&mut l, 1179, 5000, 5).len(), 2);
    assert_eq!((l.lead, l.run), (REPORTED, 120));
    // Free again, it learns at once, and may pause again later
    assert!(shown(&mut l, 7000, 600, 0).is_empty());
    assert_eq!(l.lead, REPORTED - 2_500_000);
    assert_eq!(shown(&mut l, 9000, 61, 5).len(), 1);
}

#[test]
fn a_healthy_display_behind_a_slow_gpu_gets_no_pause() {
    let mut l = PnMeterLead::default();
    // SAFETY: a valid local.
    unsafe { pn_sched_meter_lead(&mut l, REPORTED, R) };
    // Two refreshes apart, but shown as soon as the GPU was done, in time for the compositor or
    // (a negative margin) after it had taken the image; and a driver that does not tell
    for spare in [R / 2, 1_000_000u64.wrapping_neg(), 0] {
        assert!(shown_ready(&mut l, 1000, 1000, 5, spare).is_empty());
        assert_eq!((l.behind, l.lead, l.run), (0, REPORTED, 120));
    }
    // Ready long before, but every refresh shows an image: a queue that drains
    for i in 0..1000 {
        let (due, at) = (ANCHOR + i * R, ANCHOR + (i + 5) * R);
        // SAFETY: a valid local.
        unsafe {
            pn_sched_meter_queued(&mut l, due - R / 2, due - REPORTED);
            assert_eq!(pn_sched_meter_shown(&mut l, due - R / 2, at, at, 5 * R), 0);
        }
    }
    assert_eq!(l.behind, 0);
}

#[test]
fn verdicts_and_resets() {
    let mut l = PnMeterLead::default();
    // SAFETY: a valid local, and null pointers are allowed.
    unsafe {
        assert_eq!(pn_sched_meter_lead(ptr::null_mut(), 5, R), 5);
        pn_sched_meter_queued(ptr::null_mut(), 1, 1);
        pn_sched_meter_shown(ptr::null_mut(), 1, 1, 1, 0);
        assert_eq!(pn_sched_meter_lead(&mut l, REPORTED, R), REPORTED);
        l.lead = 5_000_000;
        // An image too old to tell, and one on time
        for d in [100, 200] {
            pn_sched_meter_queued(&mut l, d * R, d * R - 5_000_000);
        }
        // Android could not tell the time: neither on time nor late
        pn_sched_meter_shown(&mut l, 200 * R, 0, 0, 0);
        assert_eq!((l.lead, l.good, l.count), (5_000_000, 0, 1));
        pn_sched_meter_queued(&mut l, 200 * R, 0);
        pn_sched_meter_shown(&mut l, 200 * R, 200 * R + R / 2, 0, 0);
        assert_eq!((l.lead, l.count), (5_000_000, 0));
        // One image dropped and one late: one step, both were planned with the same lead
        for d in [300, 301] {
            pn_sched_meter_queued(&mut l, d * R, d * R - 5_000_000);
        }
        pn_sched_meter_shown(&mut l, 301 * R, 303 * R, 303 * R, 0);
        assert_eq!((l.lead, l.count), (7_000_000, 0));
        // More images than fit, and present times of images it does not know
        for d in 400..430 {
            pn_sched_meter_queued(&mut l, d * R, d * R - 5_000_000);
        }
        assert_eq!(l.count as usize, PN_METER_PENDING);
        pn_sched_meter_shown(&mut l, 1, 1, 1, 0);
        assert_eq!(l.count as usize, PN_METER_PENDING);
        // The measured refresh moves a little; another mode, or no figure, starts over
        assert_eq!(pn_sched_meter_lead(&mut l, REPORTED, R + 5_000), 7_000_000);
        assert_eq!(pn_sched_meter_lead(&mut l, REPORTED, 2 * R), REPORTED);
        assert_eq!((pn_sched_meter_lead(&mut l, 0, R), l.count), (0, 0));
    }
}
