// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! When an image should go on screen: the desired time a present hands to Android
//! (`engine/gfx/vk_android/vka_present.c`, the present thread).

use crate::meter_lead::{PnMeterLead, pn_sched_meter_lead, pn_sched_meter_queued};
use crate::panel::{
    PnPanel, PnPanelGrid, pn_sched_panel_grid_next_deadline, pn_sched_panel_meter_next,
};

const S: u64 = 1_000_000_000;

/// Minimum time an image must finish on the GPU before the refresh that shows it (3 ms).
pub const PN_FG_PHASE_LATCH_NS: u64 = 3_000_000;
/// Spare margin left when pulling the metered framegen timeline earlier (4 ms).
pub const PN_FG_PHASE_SPARE_NS: u64 = 4_000_000;
/// Consecutive calm game frames before pulling the timeline one refresh earlier.
pub const PN_FG_PHASE_CALM_FRAMES: u32 = 300;
/// Shorter calm stretch allowed when images finish far too early (over 2.5 refreshes ahead).
pub const PN_FG_PHASE_EARLY_CALM_FRAMES: u32 = 90;
/// A late image within one refresh shifts the timeline only if another was late within this many game frames.
pub const PN_FG_PHASE_AGAIN_FRAMES: u32 = 60;
const SINCE_MAX: u32 = 1 << 20;

/// GPU-completion lateness phase tracker for metered frame generation (`DM_VK_FG_GRID`).
///
/// Tracks whether the first image of each game frame finished with at least [`PN_FG_PHASE_LATCH_NS`]
/// before its assigned refresh. Late completions push the timeline later in whole refreshes; a calm
/// stretch with [`PN_FG_PHASE_SPARE_NS`] of extra headroom pulls it back by one refresh. All zero is
/// a valid start.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PnFgPhase {
    /// Refresh timestamp assigned to this game frame's first image (`0`: none recorded yet).
    pub first: u64,
    /// Worst (least negative) `done + LATCH - first` seen during the current calm stretch.
    pub worst_late: i64,
    /// Game frames accumulated in the current calm stretch.
    pub calm: u32,
    /// Game frames elapsed since the last late first image.
    pub since: u32,
    /// Non-zero once `worst_late` holds a sample in the current calm stretch.
    pub has_worst: u8,
    /// Non-zero once `on_done` or `reset` has initialized `since`.
    pub initialized: u8,
    /// Diagnostic counters for timeline shifts (preserved across [`Self::reset`]).
    pub moved_later: u32,
    pub moved_earlier: u32,
}

impl PnFgPhase {
    /// Resets transient state while preserving shift counters.
    pub fn reset(&mut self) {
        let (later, earlier) = (self.moved_later, self.moved_earlier);
        *self = Self {
            since: SINCE_MAX,
            initialized: 1,
            moved_later: later,
            moved_earlier: earlier,
            ..Self::default()
        };
    }

    /// Records the refresh assigned to the current game frame's first image.
    pub fn record_first(&mut self, refresh_ts: u64) {
        self.first = refresh_ts;
    }

    /// Feeds the GPU completion time of the current game frame's first image.
    ///
    /// Returns the signed timeline adjustment in ns (`> 0` later, `< 0` earlier, `0` unchanged).
    pub fn on_done(&mut self, done_ns: u64, refresh_ns: u64) -> i64 {
        if self.first == 0 || refresh_ns == 0 {
            return 0;
        }
        let r = i128::from(refresh_ns);
        let late =
            i128::from(done_ns) + i128::from(PN_FG_PHASE_LATCH_NS) - i128::from(self.first);
        // Zero-initialized `since` represents "no prior late image yet" (same as `reset`).
        if self.initialized == 0 {
            self.since = SINCE_MAX;
            self.initialized = 1;
        }
        self.since = self.since.saturating_add(1).min(SINCE_MAX);
        if late > 0 {
            let shift = if late > r || self.since <= PN_FG_PHASE_AGAIN_FRAMES {
                let steps = (late + r - 1) / r;
                self.moved_later = self.moved_later.saturating_add(1);
                (steps * r).clamp(i64::MIN as i128, i64::MAX as i128) as i64
            } else {
                0
            };
            self.since = 0;
            self.calm = 0;
            self.has_worst = 0;
            self.worst_late = 0;
            return shift;
        }
        let late_i64 = late.clamp(i64::MIN as i128, i64::MAX as i128) as i64;
        if self.has_worst == 0 || late_i64 > self.worst_late {
            self.worst_late = late_i64;
            self.has_worst = 1;
        }
        self.calm = self.calm.saturating_add(1);
        let worst = i128::from(self.worst_late);
        let very_early = self.calm >= PN_FG_PHASE_EARLY_CALM_FRAMES && worst * 2 < -5 * r;
        if self.calm >= PN_FG_PHASE_CALM_FRAMES || very_early {
            let shift = if worst < -(r + i128::from(PN_FG_PHASE_SPARE_NS)) {
                self.moved_earlier = self.moved_earlier.saturating_add(1);
                (-r).clamp(i64::MIN as i128, i64::MAX as i128) as i64
            } else {
                0
            };
            self.calm = 0;
            self.has_worst = 0;
            self.worst_late = 0;
            return shift;
        }
        0
    }
}

fn apply_phase_shift(grid: &mut PnPanelGrid, shift: i64) {
    if shift > 0 {
        let delta = shift as u64;
        if grid.last != 0 {
            grid.last = grid.last.saturating_add(delta);
        }
        if grid.ideal != 0 {
            grid.ideal = grid.ideal.saturating_add(delta);
        }
    } else if shift < 0 {
        let delta = shift.unsigned_abs();
        if grid.last != 0 {
            grid.last = grid.last.saturating_sub(delta);
        }
        if grid.ideal != 0 {
            grid.ideal = grid.ideal.saturating_sub(delta);
        }
    }
}

/// What the present thread knows about the display. All zero is a valid start.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PnPresentClock {
    pub panel: PnPanel,
    pub grid: PnPanelGrid,
    /// How long before a refresh frame generation's images must be queued, learned.
    pub lead: PnMeterLead,
    /// GPU-completion lateness phase adjustment for metered frame generation.
    pub phase: PnFgPhase,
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
            if clock.grid.before == 1 {
                clock.phase.record_first(at.grid);
            }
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

/// Record GPU completion of the current game frame's first image and shift the metered timeline
/// if it finished past `first - PN_FG_PHASE_LATCH_NS` or stayed early through a calm stretch.
///
/// Returns the signed shift applied in ns (`0` if unchanged or `clock` is null).
///
/// # Safety
/// `clock` must be null or point to a valid, writable [`PnPresentClock`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_fg_phase_done(
    clock: *mut PnPresentClock,
    done_ns: u64,
    refresh_ns: u64,
) -> i64 {
    // SAFETY: the caller keeps the contract above.
    let Some(clock) = (unsafe { clock.as_mut() }) else {
        return 0;
    };
    let shift = clock.phase.on_done(done_ns, refresh_ns);
    apply_phase_shift(&mut clock.grid, shift);
    shift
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
