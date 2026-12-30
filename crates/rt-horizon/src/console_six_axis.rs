// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The six-axis sensor of the console itself, through the calls of SDK 4 (crates/rt-horizon/src/host_os/hid/motion.rs): the handle a game gets for it.
//!
//! The host has no such sensor. A game may set it up, start and stop it, and no states come, as with the later
//! `SevenSixAxisSensor` calls. Those calls do nothing and stay in C.

/// The SDK's own constant: its `GetConsoleSixAxisSensorHandleForVr` stores it (SDK 4.5.0).
const HANDLE: u32 = 0x13;

/// nn::hid::GetSixAxisSensorHandle for a `ConsoleSixAxisSensorHandle`.
///
/// # Safety
///
/// `out` must point to a writable handle (4 bytes).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_console_six_axis_handle(out: *mut u32) {
    // SAFETY: the caller's contract above.
    unsafe { out.write(HANDLE) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_game_gets_the_sdks_own_handle_and_nothing_beside_it_changes() {
        let mut memory = [u32::MAX; 3];
        // SAFETY: the middle one of three.
        unsafe { pn_hz_console_six_axis_handle(&raw mut memory[1]) };
        assert_eq!(memory, [u32::MAX, 0x13, u32::MAX]);
    }
}
