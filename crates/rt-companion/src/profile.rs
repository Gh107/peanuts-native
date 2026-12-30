// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the game's profile says of the companion's side of the host.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

static PROGRAM_ID: AtomicU64 = AtomicU64::new(0);
static OWN_AUDIO_CLOCK: AtomicBool = AtomicBool::new(false);

/// `main.c`, before the modules are loaded: the profile's `program_id`, which is the title ID in every profile, and
/// whether its `audio_clock` is `own`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_companion_profile(program_id: u64, own_audio_clock: i32) {
    PROGRAM_ID.store(program_id, Relaxed);
    OWN_AUDIO_CLOCK.store(own_audio_clock != 0, Relaxed);
}

/// 0: the profile has none.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn program_id() -> u64 {
    PROGRAM_ID.load(Relaxed)
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn own_audio_clock() -> bool {
    OWN_AUDIO_CLOCK.load(Relaxed)
}
