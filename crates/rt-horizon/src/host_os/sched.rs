// SPDX-License-Identifier: GPL-3.0-only
//! The output's depth rule and the concealment of underruns, which are `rt-scheduler`'s (`audio.rs`, `conceal.rs`), by their C names: a
//! runtime crate depends on no other one (`scripts/check_crate_layers.py`).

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

unsafe extern "C" {
    pub(super) safe fn pn_sched_audio_depth_window(depth: &mut Depth, underruns: u32) -> u32;
    pub(super) safe fn pn_sched_audio_depth_in_effect(on: bool, blocks: u32) -> u32;
    pub(super) safe fn pn_sched_audio_feed_target(
        switch: i32,
        host_out: bool,
        low_latency: bool,
        burst: i32,
        rate: i32,
    ) -> u32;
    /// `samples` holds `data` frames, then `gap` zeroed ones.
    pub(super) fn pn_sched_audio_conceal_fill(
        conceal: *mut Conceal,
        samples: *mut i16,
        data: u64,
        gap: u64,
        channels: u32,
    );
}

#[cfg(test)]
#[test]
fn the_layouts_are_the_schedulers() {
    use rt_scheduler::{audio::PnAudioDepth, conceal::PnAudioConceal};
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
}
