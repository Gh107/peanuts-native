// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! When an image should go on screen: the desired time a present hands to Android
//! (`engine/gfx/vk_android/vka_present.c`, the present thread).

use crate::meter_lead::{PnMeterLead, pn_sched_meter_lead, pn_sched_meter_queued};
use crate::panel::{
    PnPanel, PnPanelGrid, pn_sched_panel_grid_next_deadline, pn_sched_panel_meter_next,
};

const S: u64 = 1_000_000_000;

/// What the present thread knows about the display. All zero is a valid start.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PnPresentClock {
    pub panel: PnPanel,
    pub grid: PnPanelGrid,
    /// How long before a refresh frame generation's images must be queued, learned.
    pub lead: PnMeterLead,
    /// The last image's desired time where the grid gave none.
    pub last_desired: u64,
}

/// One image on its way to the display. Times in ns, `CLOCK_MONOTONIC`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PnPresentImage {
    /// After the GPU, gate and queue waits and the submission: a time chosen before them could be
    /// over by the time the image is queued.
    pub now: u64,
    /// The refresh period the driver tells, `0`: not known.
    pub refresh: u64,
    /// How long the image is to stay.
    pub period: u64,
    /// How long before a refresh Android wants the image (`DM_VK_PRESENT_DEADLINE`), `0`: not known.
    pub deadline: u64,
    /// The frame limit in fps, `0`: none.
    pub limit: i32,
    /// A frame of the game's own, not a generated one.
    pub game: bool,
    /// Frame generation is on, and it made images for this game frame.
    pub framegen: bool,
    pub generated: bool,
    /// `DM_VK_PRESENT_GRID`, `DM_VK_FG_GRID`.
    pub grid_on: bool,
    pub fg_grid_on: bool,
}

/// The image's desired time and how it came about.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PnPresentTime {
    /// Half a refresh before the one the image is meant for, `0`: as soon as possible.
    pub want: u64,
    /// The refresh on the measured grid, `0`: not on it.
    pub grid: u64,
    /// How long the image stays, and the lead it was planned with.
    pub period: u64,
    pub lead: u64,
    /// The chain on the grid started over.
    pub late: bool,
}

/// The desired time of the next image.
///
/// Without frame generation every game frame whose period is a whole number of measured refreshes
/// goes on the grid, one hold after the last (`DM_VK_PRESENT_GRID`), and never faster than the frame
/// limit: a game on the host's 120 Hz tick held to 60 fps declares 8.3 ms, went out untimed and
/// landed 1 and 3 refreshes apart. With frame generation the images go there with `DM_VK_FG_GRID`.
///
/// Without a grid an image that stays longer than one and a half refreshes, and every image of frame
/// generation, is due one period after the one before, at least a refresh: a game frame and its
/// generated ones are handed over back to back, and with a hold under 1.5 refreshes (4x at 25 fps:
/// 10 ms) they went out untimed, two landed in one refresh and the compositor dropped one (on the
/// Portal about 48 of 105 a second). On that chain a late pair starts at `now`: the generated image
/// is due before the first refresh the compositor can reach, and the game frame replaces it. While frame
/// generation is on and makes nothing (warm-up, no steady rate yet, capped) the frame limit counts here, too.
pub fn present_time(clock: &mut PnPresentClock, image: &PnPresentImage) -> PnPresentTime {
    let PnPresentImage { now, refresh, .. } = *image;
    let mut at = PnPresentTime {
        period: image.period,
        lead: image.deadline,
        ..PnPresentTime::default()
    };
    let limit = match image.limit {
        fps @ 1.. => S / u64::from(fps.unsigned_abs()),
        _ => 0,
    };
    if image.framegen {
        at.period = at.period.max(refresh);
        if image.game && !image.generated {
            at.period = at.period.max(limit);
        }
    }
    let r = clock.panel.period;
    let meter = image.framegen && image.fg_grid_on;
    if (meter || (!image.framegen && image.game)) && r != 0 && image.grid_on {
        let mut hold = at.period;
        if !(meter && image.generated) {
            hold = hold.max(limit);
        }
        let (anchor, mut late) = (clock.panel.last, 0);
        // SAFETY: every pointer is to a field or local of ours, alive through the call.
        at.grid = unsafe {
            if meter {
                at.lead = pn_sched_meter_lead(&mut clock.lead, at.lead, r);
                pn_sched_panel_meter_next(&mut clock.grid, anchor, r, hold, now, at.lead, &mut late)
            } else {
                pn_sched_panel_grid_next_deadline(
                    &mut clock.grid,
                    anchor,
                    r,
                    hold,
                    now,
                    at.lead,
                    &mut late,
                )
            }
        };
        at.late = late != 0;
    } else {
        clock.grid.last = 0;
    }
    if at.grid != 0 {
        at.want = at.grid - r / 2;
        clock.last_desired = 0;
        if meter {
            // SAFETY: as above.
            unsafe { pn_sched_meter_queued(&mut clock.lead, at.want, now) };
        }
    } else if refresh != 0 && (at.period > refresh * 3 / 2 || image.framegen) {
        let due = match clock.last_desired {
            0 => now,
            last => now.max(last + at.period),
        };
        clock.last_desired = due;
        at.want = due - refresh / 2;
    } else {
        clock.last_desired = 0;
    }
    at
}

/// [`present_time`] for the C side.
///
/// # Safety
/// `clock` must be null or point to a valid, writable [`PnPresentClock`], `image` be null or point to
/// a valid [`PnPresentImage`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_present_time(
    clock: *mut PnPresentClock,
    image: *const PnPresentImage,
) -> PnPresentTime {
    // SAFETY: the caller keeps the contract above.
    match unsafe { (clock.as_mut(), image.as_ref()) } {
        (Some(clock), Some(image)) => present_time(clock, image),
        _ => PnPresentTime::default(),
    }
}
