// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Rust-owned frame-generation phase-done fence tracking and live-toggle swapchain renewal policy.
//!
//! Each present slot (`0..PN_VKB_PRESENT_SLOTS`) records its submitted fence, a monotonic
//! generation token, and whether it carries the current game frame's first image (`fg_k0`).
//! Completion validation rejects unsubmitted slots, stale generations after slot reuse or reset,
//! duplicate reports, and older fence values so `pn_sched_fg_phase_done` never observes a false or
//! premature completion.

use super::PN_VKB_PRESENT_SLOTS;
use rt_scheduler::present_time::{PnPresentClock, pn_sched_fg_phase_done};
use std::ffi::c_int;
use std::sync::{Mutex, PoisonError};

/// Per-slot state for frame-generation phase-done fence validation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FgSlotState {
    pub fence: u64,
    pub generation: u64,
    pub submitted: bool,
    pub is_first_image: bool,
    pub phase_reported: bool,
}

/// Validates per-slot `fg_phase_done` completions and tracks the active `fg_k0` fence token.
#[derive(Debug)]
pub(crate) struct FgPhaseSlots {
    slots: [FgSlotState; PN_VKB_PRESENT_SLOTS],
    next_gen: u64,
    epoch: u64,
    last_completed_fence: u64,
    fg_k0_slot: Option<u32>,
    fg_k0_fence: u64,
    fg_k0_gen: u64,
}

impl Default for FgPhaseSlots {
    fn default() -> Self {
        Self::new()
    }
}

impl FgPhaseSlots {
    pub(crate) const fn new() -> Self {
        Self {
            slots: [FgSlotState {
                fence: 0,
                generation: 0,
                submitted: false,
                is_first_image: false,
                phase_reported: false,
            }; PN_VKB_PRESENT_SLOTS],
            next_gen: 1,
            epoch: 1,
            last_completed_fence: 0,
            fg_k0_slot: None,
            fg_k0_fence: 0,
            fg_k0_gen: 0,
        }
    }

    /// Current reset epoch (incremented on every [`Self::reset`]).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Highest validated completed fence in the current epoch.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn last_completed_fence(&self) -> u64 {
        self.last_completed_fence
    }

    /// Active `(slot, fence, generation)` for `fg_k0`, if one is pending completion.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn active_k0(&self) -> Option<(u32, u64, u64)> {
        self.fg_k0_slot
            .map(|slot| (slot, self.fg_k0_fence, self.fg_k0_gen))
    }

    /// Clears all pending slot states and advances the epoch so stale tokens cannot match.
    pub(crate) fn reset(&mut self) {
        self.slots = [FgSlotState::default(); PN_VKB_PRESENT_SLOTS];
        self.fg_k0_slot = None;
        self.fg_k0_fence = 0;
        self.fg_k0_gen = 0;
        self.last_completed_fence = 0;
        self.epoch = self.alloc_nonzero(self.epoch);
        // Advance `next_gen` rather than resetting to 1 so pre-reset tokens cannot collide.
        self.next_gen = self.alloc_nonzero(self.next_gen);
    }

    fn alloc_gen(&mut self) -> u64 {
        let g = self.next_gen;
        self.next_gen = self.alloc_nonzero(g);
        g
    }

    fn alloc_nonzero(&self, current: u64) -> u64 {
        let next = current.wrapping_add(1);
        if next == 0 { 1 } else { next }
    }

    /// Records the submission result for `slot`.
    ///
    /// Returns the non-zero generation token assigned to the submitted slot, or `0` when
    /// `slot` is out of range or `submitted` is false.
    pub(crate) fn record_slot(
        &mut self,
        slot: u32,
        fence: u64,
        submitted: bool,
        is_first_image: bool,
    ) -> u64 {
        let idx = slot as usize;
        if idx >= PN_VKB_PRESENT_SLOTS {
            return 0;
        }
        if !submitted {
            self.slots[idx] = FgSlotState::default();
            if self.fg_k0_slot == Some(slot) {
                self.fg_k0_slot = None;
                self.fg_k0_fence = 0;
                self.fg_k0_gen = 0;
            }
            return 0;
        }
        let generation = self.alloc_gen();
        self.slots[idx] = FgSlotState {
            fence,
            generation,
            submitted: true,
            is_first_image,
            phase_reported: false,
        };
        if is_first_image {
            self.fg_k0_slot = Some(slot);
            self.fg_k0_fence = fence;
            self.fg_k0_gen = generation;
        } else if self.fg_k0_slot == Some(slot) {
            // This slot was reused for a later image before its old `fg_k0` reported done.
            self.fg_k0_slot = None;
            self.fg_k0_fence = 0;
            self.fg_k0_gen = 0;
        }
        generation
    }

    /// Validates that `slot` with generation `expected_gen` is the active `fg_k0` submission and
    /// that `fence_done` proves completion without accepting stale, unsubmitted, duplicate, or
    /// older fence numbers.
    pub(crate) fn validate_k0_done(
        &mut self,
        slot: u32,
        expected_gen: u64,
        fence_done: u64,
        wait_ok: bool,
    ) -> Option<u64> {
        if !wait_ok || expected_gen == 0 || fence_done == 0 {
            return None;
        }
        let idx = slot as usize;
        if idx >= PN_VKB_PRESENT_SLOTS {
            return None;
        }
        if self.fg_k0_slot != Some(slot) || self.fg_k0_gen != expected_gen {
            return None;
        }
        let st = &mut self.slots[idx];
        if !st.submitted || !st.is_first_image || st.phase_reported {
            return None;
        }
        if st.generation != expected_gen || st.fence == 0 || st.fence != self.fg_k0_fence {
            return None;
        }
        if fence_done < st.fence {
            return None;
        }
        if self.last_completed_fence != 0 && st.fence < self.last_completed_fence {
            return None;
        }
        let completed = st.fence;
        st.phase_reported = true;
        self.last_completed_fence = self.last_completed_fence.max(completed);
        self.fg_k0_slot = None;
        self.fg_k0_fence = 0;
        self.fg_k0_gen = 0;
        Some(completed)
    }

    /// Validates `fg_k0` completion and, when valid, consumes the pending token even if `clock`
    /// is `None` so duplicate notifications stay rejected; forwards to [`pn_sched_fg_phase_done`]
    /// only when a clock is provided.
    #[allow(clippy::too_many_arguments)]
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn on_k0_wait_done(
        &mut self,
        slot: u32,
        expected_gen: u64,
        fence_done: u64,
        wait_ok: bool,
        done_ns: u64,
        refresh_ns: u64,
        clock: Option<&mut PnPresentClock>,
    ) -> i64 {
        let Some(_completed) = self.validate_k0_done(slot, expected_gen, fence_done, wait_ok)
        else {
            return 0;
        };
        let Some(clock) = clock else {
            return 0;
        };
        // SAFETY: `clock` is a valid exclusive mutable reference.
        unsafe { pn_sched_fg_phase_done(clock, done_ns, refresh_ns) }
    }
}

/// Decides whether a live Frame Generation state transition requires swapchain renewal.
///
/// `prev_fg_on`: `< 0` when unknown (initial frame), `0` when previously off, `> 0` when
/// previously on.
pub fn fg_live_toggle_needs_renew(
    prev_fg_on: i32,
    fg_on: bool,
    has_own_queue: bool,
    pq_wanted: bool,
) -> bool {
    if fg_on && !has_own_queue && pq_wanted {
        return true;
    }
    if prev_fg_on < 0 {
        return false;
    }
    let was_on = prev_fg_on > 0;
    if was_on == fg_on {
        return fg_on && has_own_queue && !pq_wanted;
    }
    // Turning FG off while holding a dedicated present queue renews cleanly back to shared queue.
    if !fg_on && has_own_queue {
        return true;
    }
    // Turning FG on when the queue preference differs from the current swapchain triggers renew.
    fg_on && has_own_queue != pq_wanted
}

/// Tracks previous Frame Generation state across presents to detect live toggles cleanly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FgToggleTracker {
    prev_fg_on: Option<bool>,
}

impl FgToggleTracker {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) const fn new() -> Self {
        Self { prev_fg_on: None }
    }

    /// Evaluates whether the swapchain must be renewed for the current frame.
    ///
    /// Returns `(needs_renew, toggled)`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn update(
        &mut self,
        fg_on: bool,
        has_own_queue: bool,
        pq_wanted: bool,
    ) -> (bool, bool) {
        let prev = match self.prev_fg_on {
            None => -1,
            Some(false) => 0,
            Some(true) => 1,
        };
        let toggled = self.prev_fg_on.is_some_and(|was| was != fg_on);
        let renew = fg_live_toggle_needs_renew(prev, fg_on, has_own_queue, pq_wanted);
        self.prev_fg_on = Some(fg_on);
        (renew, toggled)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn reset(&mut self) {
        self.prev_fg_on = None;
    }
}

static FG_SLOTS: Mutex<FgPhaseSlots> = Mutex::new(FgPhaseSlots::new());

fn fg_slots() -> std::sync::MutexGuard<'static, FgPhaseSlots> {
    FG_SLOTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Returns whether a live Frame Generation transition requires swapchain renewal.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_fg_live_toggle_needs_renew(
    prev_fg_on: c_int,
    fg_on: bool,
    has_own_queue: bool,
    pq_wanted: bool,
) -> bool {
    fg_live_toggle_needs_renew(prev_fg_on, fg_on, has_own_queue, pq_wanted)
}

/// Records the submission metadata for present slot `slot`. Returns its generation token (`0` if
/// unsubmitted or out of bounds).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_fg_phase_slot_record(
    slot: u32,
    fence: u64,
    submitted: bool,
    is_first_image: bool,
) -> u64 {
    fg_slots().record_slot(slot, fence, submitted, is_first_image)
}

/// Validates completion of `fg_k0` on `slot` for `expected_gen` and `fence_done`.
/// Returns `true` only when the completion is fresh, valid, and not previously reported.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_fg_phase_slot_complete(
    slot: u32,
    expected_gen: u64,
    fence_done: u64,
    wait_ok: bool,
) -> bool {
    fg_slots()
        .validate_k0_done(slot, expected_gen, fence_done, wait_ok)
        .is_some()
}

/// Resets all per-slot FG phase-done state (e.g. on swapchain recreation or FG teardown).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_fg_phase_slots_reset() {
    fg_slots().reset();
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_scheduler::present_time::PN_FG_PHASE_LATCH_NS;

    #[test]
    fn phase_done_advances_and_rejects_duplicate() {
        let mut s = FgPhaseSlots::new();
        let g0 = s.record_slot(0, 10, true, true);
        assert_ne!(g0, 0);
        assert_eq!(s.active_k0(), Some((0, 10, g0)));

        // Fence not yet reached.
        assert_eq!(s.validate_k0_done(0, g0, 9, true), None);
        // Wait failed.
        assert_eq!(s.validate_k0_done(0, g0, 10, false), None);
        // Valid completion.
        assert_eq!(s.validate_k0_done(0, g0, 10, true), Some(10));
        assert_eq!(s.last_completed_fence(), 10);
        assert_eq!(s.active_k0(), None);
        // Duplicate rejected.
        assert_eq!(s.validate_k0_done(0, g0, 10, true), None);
    }

    #[test]
    fn stale_k0_and_unsubmitted_slot_are_rejected() {
        let mut s = FgPhaseSlots::new();
        // Unsubmitted slot clears state and returns 0.
        assert_eq!(s.record_slot(1, 5, false, true), 0);
        assert_eq!(s.active_k0(), None);

        // First `fg_k0` on slot 1 with fence 20.
        let g1 = s.record_slot(1, 20, true, true);
        // Reused slot 1 for a newer `fg_k0` with fence 22.
        let g2 = s.record_slot(1, 22, true, true);
        assert_ne!(g1, g2);

        // Stale token `g1` must be rejected.
        assert_eq!(s.validate_k0_done(1, g1, 25, true), None);
        // Newer token `g2` completes cleanly.
        assert_eq!(s.validate_k0_done(1, g2, 22, true), Some(22));

        // Slot reused for non-first image cancels old pending `fg_k0`.
        let g3 = s.record_slot(2, 30, true, true);
        let _g4 = s.record_slot(2, 31, true, false);
        assert_eq!(s.active_k0(), None);
        assert_eq!(s.validate_k0_done(2, g3, 40, true), None);

        // Older fence number than `last_completed_fence` (22) is rejected.
        let g_old = s.record_slot(3, 18, true, true);
        assert_eq!(s.validate_k0_done(3, g_old, 25, true), None);

        // Out-of-bounds slot safely rejected.
        assert_eq!(
            s.record_slot(PN_VKB_PRESENT_SLOTS as u32, 99, true, true),
            0
        );
        assert_eq!(
            s.validate_k0_done(PN_VKB_PRESENT_SLOTS as u32, 1, 99, true),
            None
        );
    }

    #[test]
    fn reset_and_generation_wrap_invalidate_previous_tokens() {
        let mut s = FgPhaseSlots::new();
        let before = s.record_slot(0, 50, true, true);
        let epoch0 = s.epoch();
        s.reset();
        assert_ne!(s.epoch(), epoch0);
        assert_eq!(s.last_completed_fence(), 0);
        assert_eq!(s.active_k0(), None);
        assert_eq!(s.validate_k0_done(0, before, 100, true), None);

        // After reset, fence numbering restarting at 1 is accepted.
        let after = s.record_slot(0, 1, true, true);
        assert_ne!(after, before);
        assert_eq!(s.validate_k0_done(0, after, 1, true), Some(1));

        // Generation wraps cleanly skipping 0.
        s.next_gen = u64::MAX;
        let g_max = s.record_slot(4, 2, true, true);
        assert_eq!(g_max, u64::MAX);
        let g_wrapped = s.record_slot(4, 3, true, true);
        assert_eq!(g_wrapped, 1);
        assert_eq!(s.validate_k0_done(4, 0, 10, true), None);
        assert_eq!(s.validate_k0_done(4, g_wrapped, 3, true), Some(3));
    }

    #[test]
    fn on_k0_wait_done_forwards_to_scheduler_once() {
        const R120: u64 = 8_333_333;
        let mut s = FgPhaseSlots::new();
        let mut clock = PnPresentClock::default();
        clock.phase.record_first(100_000_000);

        let g = s.record_slot(0, 7, true, true);
        // Stale fence does not forward.
        assert_eq!(
            s.on_k0_wait_done(0, g, 6, true, 120_000_000, R120, Some(&mut clock)),
            0
        );
        // Valid completion forwards late shift (> R120 + LATCH).
        let shift = s.on_k0_wait_done(
            0,
            g,
            7,
            true,
            100_000_000 + R120 + PN_FG_PHASE_LATCH_NS + 1_000_000,
            R120,
            Some(&mut clock),
        );
        assert!(shift > 0);
        // Duplicate completion returns 0.
        assert_eq!(
            s.on_k0_wait_done(0, g, 7, true, 150_000_000, R120, Some(&mut clock)),
            0
        );
    }

    #[test]
    fn on_k0_wait_done_consumes_token_without_clock() {
        const R120: u64 = 8_333_333;
        let mut s = FgPhaseSlots::new();
        let g = s.record_slot(2, 19, true, true);
        assert_eq!(s.active_k0(), Some((2, 19, g)));

        // Valid completion with no clock still consumes the pending token and records the fence.
        assert_eq!(
            s.on_k0_wait_done(2, g, 19, true, 100_000_000, R120, None),
            0
        );
        assert_eq!(s.active_k0(), None);
        assert_eq!(s.last_completed_fence(), 19);

        // Subsequent notification with a clock must be rejected as a duplicate.
        let mut clock = PnPresentClock::default();
        clock.phase.record_first(100_000_000);
        assert_eq!(
            s.on_k0_wait_done(
                2,
                g,
                19,
                true,
                100_000_000 + R120 + PN_FG_PHASE_LATCH_NS + 1_000_000,
                R120,
                Some(&mut clock),
            ),
            0
        );
    }

    #[test]
    fn live_toggle_renew_transitions() {
        // Initial frame: off -> no renew; on without own queue when wanted -> renew.
        assert!(!fg_live_toggle_needs_renew(-1, false, false, false));
        assert!(!fg_live_toggle_needs_renew(-1, true, false, false));
        assert!(fg_live_toggle_needs_renew(-1, true, false, true));
        assert!(!fg_live_toggle_needs_renew(-1, true, true, true));

        // Steady state: no renew when unchanged and matching.
        assert!(!fg_live_toggle_needs_renew(0, false, false, false));
        assert!(!fg_live_toggle_needs_renew(1, true, true, true));
        assert!(!fg_live_toggle_needs_renew(1, true, false, false));

        // `pq_wanted` flip while FG stays on triggers renewal in both directions.
        assert!(fg_live_toggle_needs_renew(1, true, false, true));
        assert!(fg_live_toggle_needs_renew(1, true, true, false));

        // Off -> On with dedicated present queue wanted -> renew.
        assert!(fg_live_toggle_needs_renew(0, true, false, true));
        // Off -> On with dedicated present queue disabled -> no renew needed.
        assert!(!fg_live_toggle_needs_renew(0, true, false, false));

        // On -> Off while holding dedicated present queue -> renew to release it.
        assert!(fg_live_toggle_needs_renew(1, false, true, false));
        // On -> Off while already on shared queue -> no renew.
        assert!(!fg_live_toggle_needs_renew(1, false, false, false));

        // Tracker sequences.
        let mut t = FgToggleTracker::new();
        assert_eq!(t.update(false, false, false), (false, false));
        assert_eq!(t.update(true, false, true), (true, true));
        assert_eq!(t.update(true, true, true), (false, false));
        assert_eq!(t.update(false, true, false), (true, true));
        assert_eq!(t.update(false, false, false), (false, false));

        t.reset();
        assert_eq!(t.update(true, false, true), (true, false));
    }

    #[test]
    fn c_abi_roundtrip() {
        pn_vkb_fg_phase_slots_reset();
        let g = pn_vkb_fg_phase_slot_record(5, 42, true, true);
        assert_ne!(g, 0);
        assert!(!pn_vkb_fg_phase_slot_complete(5, g, 41, true));
        assert!(pn_vkb_fg_phase_slot_complete(5, g, 42, true));
        assert!(!pn_vkb_fg_phase_slot_complete(5, g, 42, true));
        assert!(pn_vkb_fg_live_toggle_needs_renew(0, true, false, true));
        assert!(pn_vkb_fg_live_toggle_needs_renew(1, false, true, false));
    }
}
