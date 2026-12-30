// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the game's profile (`games/<title ID>/game.tsv`) says to the front end. A host has it compiled in or loads it, so C passes
//! it on.

use std::sync::OnceLock;

/// The profile's keys the front end follows.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnNvnProfile {
    /// `app_pool`: a virtual pool larger than the application pool is sparse from the start.
    pub app_pool: u64,
    /// `shader_key_skip`: the control section's bytes a shader key hashes as zeros.
    pub key_skip_offset: usize,
    pub key_skip_length: usize,
    /// `tex_flush_upload`: textures the CPU fills in place are uploaded when their memory is flushed.
    pub flushed_textures: bool,
    /// `render_cond`
    pub render_condition: bool,
    /// `fps_hold`: late frames may be held longer than the cap's vsyncs.
    pub hold_frames: bool,
    /// `present_interval display`: one frame a tick, whatever interval the game sets.
    pub every_tick: bool,
}

static PROFILE: OnceLock<PnNvnProfile> = OnceLock::new();

/// Before the game runs. Without it no key is set.
///
/// # Safety
/// `profile` must point to it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_profile(profile: *const PnNvnProfile) {
    // SAFETY: the caller's contract.
    let _ = PROFILE.set(unsafe { *profile });
}

#[cfg_attr(not(any(target_os = "android", feature = "c-host")), allow(dead_code))]
pub(crate) fn profile() -> PnNvnProfile {
    PROFILE.get().copied().unwrap_or_default()
}
