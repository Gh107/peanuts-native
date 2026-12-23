// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! How long before a refresh an image must be queued to be shown at it, learned from the actual
//! present times while frame generation's images follow the panel's grid (`DM_VK_FG_GRID`).
//!
//! `Display.getPresentationDeadlineNanos()` can be far more than the compositor needs: a phone
//! that reports 11.3 ms at 120 Hz showed images queued 4.1 ms ahead. Planning with the reported
//! figure then shows every image a refresh later than needed.
//!
//! The present times also show a display that takes only every second image. On the same phone that
//! state began with a loading stall: every image was shown five refreshes late, one every second
//! refresh, so a 60 fps game stayed at 30 fps. An empty queue did not end it (pauses of about 65 ms
//! left it as it was); two stalls of about 200 ms did.
//!
//! A slow GPU makes images late too, and neither the lead nor a pause helps against that. Android's
//! `earliestPresentTime` less `presentMargin` is when an image could first have been shown: the end of
//! its GPU work and the compositor's own time. From the queueing to there is the lead it needed.

/// Images whose present times are waited for.
pub const PN_METER_PENDING: usize = 16;
/// The lead goes down by this much after a run of images shown on time ...
const STEP_DOWN_NS: u64 = 500_000;
/// ... and up by this much when one was late or dropped.
const STEP_UP_NS: u64 = 2_000_000;
/// Images on time in a row before a step down: about a second at 120 images a second. A miss below
/// the display's figure doubles it, up to about two minutes.
const RUN_FIRST: u32 = 120;
const RUN_MAX: u32 = RUN_FIRST << 7;
/// A present time that never came for an image this old says nothing (a new swapchain).
const STALE_NS: u64 = 500_000_000;
/// A late image that needed more than the display's figure is a spike of the GPU's work: for this
/// long, late images say nothing about the lead, those that waited behind it neither. A GPU that
/// stays slow needs all the lead there is, so later ones count, until none came for `SPIKE_GAP_NS`.
const SPIKE_NS: u64 = 100_000_000;
const SPIKE_GAP_NS: u64 = 1_000_000_000;

/// Images in a row that mean a display at half its rate, not a missed deadline: shown more than two
/// refreshes late, two refreshes after the image before, and ready for the refresh in between.
/// About a second at the 60 images a second it then shows.
const HALF_IMAGES: u32 = 60;
/// The pause that ends it, and the least time to the next one, which doubles with each. It is a
/// visible hitch: after `PAUSES_MAX` of them without `PAUSE_WORKED` images on time none follows.
const PAUSE_NS: u64 = 250_000_000;
const PAUSE_AGAIN_NS: u64 = 2_000_000_000;
const PAUSES_MAX: u32 = 3;
const PAUSE_WORKED: u32 = 600;

/// An image queued with a desired present time.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PnMeterImage {
    pub desired: u64,
    /// The lead it was planned with.
    pub lead: u64,
    /// When it was queued.
    pub queued: u64,
}

/// The learned lead. All zero is a valid start.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PnMeterLead {
    /// The lead in use, `0` before the first image.
    pub lead: u64,
    /// The display's figure and the refresh it was learned for: another one starts over.
    pub reported: u64,
    pub refresh: u64,
    /// Images on time in a row, and how many the next step down takes.
    pub good: u32,
    pub run: u32,
    /// The first and the last image of the GPU's present spike, by their desired times.
    pub spike_from: u64,
    pub spike_last: u64,
    /// The newest actual present time.
    pub shown: u64,
    /// Images in a row shown as by a display at half its rate.
    pub behind: u32,
    /// Pauses so far, the present time before which none follows, and the images on time since.
    pub pauses: u32,
    pub pause_after: u64,
    pub steady: u32,
    pub pending: [PnMeterImage; PN_METER_PENDING],
    pub count: u32,
}

impl PnMeterLead {
    /// Whether a late or dropped image is one of a spike of the GPU's work. `ready` is when it could
    /// first have been shown, `None` when the driver did not tell.
    fn spike(&mut self, image: PnMeterImage, ready: Option<u64>) -> bool {
        if ready.is_some_and(|t| t.saturating_sub(image.queued) > self.reported) {
            if image.desired.saturating_sub(self.spike_last) > SPIKE_GAP_NS {
                self.spike_from = image.desired;
            }
            self.spike_last = image.desired;
        }
        self.spike_from != 0 && image.desired.saturating_sub(self.spike_from) < SPIKE_NS
    }

    fn verdict(&mut self, image: PnMeterImage, on_time: bool) {
        if on_time {
            self.good = self.good.saturating_add(1);
            if self.good >= self.run {
                self.good = 0;
                self.lead = self
                    .lead
                    .saturating_sub(STEP_DOWN_NS)
                    .max(self.refresh / 2)
                    .min(self.reported);
            }
        } else if image.lead >= self.lead {
            // Images planned before the last step up say nothing about the lead in use now
            self.good = 0;
            // At the display's own figure a miss has another cause and says nothing against less
            if self.lead < self.reported {
                self.run = self.run.saturating_mul(2).min(RUN_MAX);
            }
            self.lead = self.lead.saturating_add(STEP_UP_NS).min(self.reported);
        }
    }
}

/// The lead to plan the next image with: between half a refresh and `reported`, the display's own
/// figure, which it starts from. `0` (no figure, or `DM_VK_PRESENT_DEADLINE=0`) is returned as it is.
///
/// # Safety
/// `l` must be null or point to a valid, writable [`PnMeterLead`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_meter_lead(l: *mut PnMeterLead, reported: u64, r: u64) -> u64 {
    // SAFETY: caller guarantees `l` is valid and writable when non-null.
    let Some(l) = (unsafe { l.as_mut() }) else {
        return reported;
    };
    // The measured refresh moves by a few microseconds; a new panel mode is far more than 1/16
    if reported != l.reported || r.abs_diff(l.refresh) > l.refresh / 16 {
        *l = PnMeterLead {
            lead: reported,
            reported,
            refresh: r,
            run: RUN_FIRST,
            ..Default::default()
        };
    }
    l.lead
}

/// Note an image about to be queued at `now` with the desired present time `desired`.
///
/// # Safety
/// `l` must be null or point to a valid, writable [`PnMeterLead`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_meter_queued(l: *mut PnMeterLead, desired: u64, now: u64) {
    // SAFETY: caller guarantees `l` is valid and writable when non-null.
    let Some(l) = (unsafe { l.as_mut() }) else {
        return;
    };
    let mut n = (l.count as usize).min(PN_METER_PENDING);
    if n == PN_METER_PENDING {
        l.pending.copy_within(1.., 0);
        n -= 1;
    }
    l.pending[n] = PnMeterImage {
        desired,
        lead: l.lead,
        queued: now,
    };
    l.count = n as u32 + 1;
}

/// Take the actual present time of the image queued with `desired`, with the driver's
/// `earliestPresentTime` and `presentMargin` (negative as two's complement). Present times come in
/// the order of the images, so one queued before it without a present time was dropped. An `actual`
/// of `0` is a time Android could not tell and says nothing.
///
/// Returns how long, in ns, the caller pauses before it queues the next image, to end a display at
/// half its rate; `0` almost always.
///
/// # Safety
/// `l` must be null or point to a valid, writable [`PnMeterLead`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_meter_shown(
    l: *mut PnMeterLead,
    desired: u64,
    actual: u64,
    earliest: u64,
    margin: u64,
) -> u64 {
    // SAFETY: caller guarantees `l` is valid and writable when non-null.
    let Some(l) = (unsafe { l.as_mut() }) else {
        return 0;
    };
    let n = (l.count as usize).min(PN_METER_PENDING);
    if actual == 0 {
        if let Some(i) = l.pending[..n].iter().position(|i| i.desired == desired) {
            l.pending.copy_within(i + 1..n, i);
            l.count = n as u32 - 1;
        }
        return 0;
    }
    let ready = (earliest != 0 && (earliest != actual || margin != 0))
        .then(|| earliest.wrapping_sub(margin));
    let apart = actual.saturating_sub(l.shown);
    l.shown = actual;
    let done = l.pending[..n]
        .iter()
        .take_while(|i| i.desired <= desired)
        .count();
    let pending = l.pending;
    // Desired half a refresh before its own, so a refresh after that it missed it. An image one
    // refresh late missed the deadline; one later than that waited behind others
    let late = actual.saturating_sub(desired);
    let behind = late > l.refresh.saturating_mul(2);
    let mut known = false;
    for image in &pending[..done] {
        if image.desired == desired {
            known = true;
            let on_time = late <= l.refresh;
            if !behind && (on_time || !l.spike(*image, ready)) {
                l.verdict(*image, on_time);
            }
        } else if !behind && desired - image.desired < STALE_NS && !l.spike(*image, ready) {
            // The GPU works in order: a dropped image was ready no later than the one shown next
            l.verdict(*image, false);
        }
    }
    l.pending.copy_within(done..n, 0);
    l.count = (n - done) as u32;
    if !known {
        return 0;
    }
    if !behind {
        l.behind = 0;
        l.steady = l.steady.saturating_add(1);
        if l.steady >= PAUSE_WORKED {
            l.pauses = 0;
        }
        return 0;
    }
    l.steady = 0;
    // A GPU that holds the images back also shows them late, but each one as soon as it is ready
    let skipped = apart.abs_diff(l.refresh.saturating_mul(2)) <= l.refresh / 2
        && ready.is_some_and(|t| t.saturating_add(l.refresh) <= actual);
    if !skipped {
        l.behind = 0;
        return 0;
    }
    l.behind = l.behind.saturating_add(1);
    if l.behind < HALF_IMAGES || actual < l.pause_after || l.pauses >= PAUSES_MAX {
        return 0;
    }
    l.behind = 0;
    l.pause_after = actual.saturating_add(PAUSE_AGAIN_NS << l.pauses);
    l.pauses += 1;
    // What is queued now is shown late too and says nothing about the display after the pause
    l.count = 0;
    PAUSE_NS
}
