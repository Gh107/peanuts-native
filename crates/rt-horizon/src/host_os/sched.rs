// SPDX-License-Identifier: GPL-3.0-only
//! The audio renderer's timing rules and the concealment of underruns, which are `rt-scheduler`'s (`audio.rs`, `conceal.rs`,
//! `audio_follow.rs`), by their C names: a runtime crate depends on no other one (`scripts/check_crate_layers.py`).

use std::ffi::c_int;

/// The most blocks the depth rule keeps in flight.
pub(super) const DEPTH_MAX: usize = 16;
/// The renderer runs 0.5 % fast, so that the sound card stays the master.
pub(super) const RENDER_STEP_NS: u64 = 5_000_000 - 5_000_000 / 200;

#[repr(C)]
#[derive(Default)]
pub(super) struct Depth([u32; 7]);

#[repr(C)]
#[derive(Default)]
pub(super) struct Conceal {
    last: [i16; 8],
    ramp_in: u32,
    out_pos: u32,
}

#[repr(C)]
#[derive(Default)]
pub(super) struct GapStats([u64; 5]);

#[repr(C)]
#[derive(Default)]
pub(super) struct GapReport {
    pub frames: u64,
    pub gap_max_ms: f64,
    pub lock_mean_ms: f64,
    pub lock_max_ms: f64,
}

#[repr(C)]
#[derive(Default)]
pub(super) struct UpdateInput {
    pub effects: i32,
    /// `DM_AUDREN_WAIT`: -1 unset, 0 off, 1 on.
    pub wait_env: i32,
    pub updated: bool,
    pub nothing_rendered_since: bool,
    pub waited_for_frame: bool,
    pub waited_for_room: bool,
    pub queue_len: u32,
    pub queue_cap: u32,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // the rule makes them
pub(super) enum UpdateStep {
    Pass,
    WaitForFrame,
    WaitForRoom,
    CatchUpQueued,
    CatchUpDropped,
}

unsafe extern "C" {
    pub(super) safe fn pn_sched_audio_deadline(next: u64, now: u64, depth: u32, held: bool) -> u64;
    pub(super) safe fn pn_sched_audio_update_step(input: &UpdateInput) -> UpdateStep;
    /// -1000 for no change, else the nice value to set.
    pub(super) safe fn pn_sched_audio_update_boost(on: bool, known: bool, nice: i32) -> i32;
    pub(super) safe fn pn_sched_audio_update_unboost(known: bool, nice: i32) -> bool;
    pub(super) safe fn pn_sched_audio_depth_window(depth: &mut Depth, underruns: u32) -> u32;
    pub(super) safe fn pn_sched_audio_depth_in_effect(on: bool, blocks: u32) -> u32;
    pub(super) safe fn pn_sched_audio_feed_target(
        switch: i32,
        host_out: bool,
        low_latency: bool,
        burst: i32,
        rate: i32,
    ) -> u32;
    pub(super) safe fn pn_sched_audio_gap_lock_wait(stats: &mut GapStats, ns: u64);
    pub(super) safe fn pn_sched_audio_gap_appended(stats: &mut GapStats, now: u64);
    pub(super) safe fn pn_sched_audio_gap_report(
        stats: &mut GapStats,
        window: u64,
        out: &mut GapReport,
    ) -> bool;
    /// `samples` holds `data` frames, then `gap` zeroed ones.
    pub(super) fn pn_sched_audio_conceal_fill(
        conceal: *mut Conceal,
        samples: *mut i16,
        data: u64,
        gap: u64,
        channels: u32,
    );
    /// Stretches `n` stereo frames of `samples` (room for `cap`) to the game's pace; the frames there are then.
    pub(super) fn pn_audio_follow(
        renderer: c_int,
        samples: *mut i16,
        n: c_int,
        cap: c_int,
        now: u64,
    ) -> c_int;
}

#[cfg(test)]
#[test]
fn the_layouts_are_the_schedulers() {
    use rt_scheduler::{audio::*, conceal::PnAudioConceal};
    use std::mem::offset_of;
    assert_eq!(size_of::<Depth>(), size_of::<PnAudioDepth>());
    assert_eq!(size_of::<Conceal>(), size_of::<PnAudioConceal>());
    assert_eq!(
        offset_of!(Conceal, ramp_in),
        offset_of!(PnAudioConceal, ramp_in)
    );
    assert_eq!(
        offset_of!(Conceal, out_pos),
        offset_of!(PnAudioConceal, out_pos)
    );
    assert_eq!(size_of::<GapStats>(), size_of::<PnAudioGapStats>());
    assert_eq!(size_of::<GapReport>(), size_of::<PnAudioGapReport>());
    assert_eq!(size_of::<UpdateInput>(), size_of::<PnAudioUpdateInput>());
    assert_eq!(
        offset_of!(UpdateInput, queue_cap),
        offset_of!(PnAudioUpdateInput, queue_cap)
    );
    assert_eq!(
        offset_of!(UpdateInput, waited_for_room),
        offset_of!(PnAudioUpdateInput, waited_for_room)
    );
    assert_eq!(
        UpdateStep::CatchUpDropped as i32,
        PnAudioUpdateStep::CatchUpDropped as i32
    );
    assert_eq!(DEPTH_MAX as u32, PN_AUDIO_DEPTH_DEFAULT_MAX);
    assert_eq!(RENDER_STEP_NS, PN_AUDIO_RENDER_STEP_NS as u64);
    assert_eq!(super::native::AUDIO_NICE, PN_AUDIO_RENDER_NICE);
}
