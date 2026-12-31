// SPDX-License-Identifier: GPL-3.0-only
//! The touch screen and the gestures on it, from the front end's touch points (`host_os/touch.rs`: those no on-screen control takes, and the taps of
//! `DM_KEYS`), in handheld mode as on the Switch, whose screen is out of reach when docked. A game may read touches without checking the mode, so that in
//! console mode the state stays empty. Super Mario Galaxy's pointer is the touch screen in handheld mode.

use super::super::offline::nothing;
use super::super::takeovers;
use super::super::touch::{gesture_fill, touch_fill_n, touch_history};
use super::pad::polled;
use super::{dm_opmode, keys, now_ns};
use std::ffi::{c_int, c_void};

unsafe extern "C" fn read(out: *mut c_void, room: c_int) {
    keys::sync(); // the steps of DM_KEYS due in this frame, their touches
    polled(0);
    let room = if dm_opmode() == 0 { room } else { 0 };
    // SAFETY: the game's state. One count of samples in both modes.
    unsafe { touch_fill_n(out, room, now_ns()) };
}
unsafe extern "C" fn state<const ROOM: c_int>(out: *mut c_void) {
    // SAFETY: the game's.
    unsafe { read(out, ROOM) }
}
/// Every entry asked for, from the last reads, newest first (`touch_history` says why, and has Brotato).
unsafe extern "C" fn states<const ROOM: c_int>(out: *mut c_void, n: c_int) -> c_int {
    // SAFETY: the game's.
    unsafe { touch_history(out, ROOM, n, read) }
}
unsafe extern "C" fn gestures(out: *mut c_void, n: c_int) -> c_int {
    keys::sync();
    if dm_opmode() != 0 {
        return 0;
    }
    // SAFETY: the game's.
    unsafe { gesture_fill(out, n, now_ns()) }
}

takeovers! { pn_hle_hid_screen_force:
    c"_ZN2nn3hid21InitializeTouchScreenEv" => nothing, c"connect to the hid touch screen; the host takes touch points from the front end";
    // SDK 18 (Super Mario Galaxy); its own opens the hid service and aborts in sm::Initialize
    c"_ZN2nn3hid21InitializeTouchScreenEii" => nothing, c"connect to the hid touch screen (SDK 18 two-argument version); the host takes touch points from the front end";
    c"_ZN2nn3hid19GetTouchScreenStateILm1EEEvPNS0_16TouchScreenStateIXT_EEE" => state::<1>, c"touch screen current state (touch points only in handheld mode)";
    c"_ZN2nn3hid20GetTouchScreenStatesILm1EEEiPNS0_16TouchScreenStateIXT_EEEi" => states::<1>, c"touch screen states: every entry asked for, newest first (touch points only in handheld mode)";
    c"_ZN2nn3hid19GetTouchScreenStateILm2EEEvPNS0_16TouchScreenStateIXT_EEE" => state::<2>, c"touch screen current state (touch points only in handheld mode)";
    c"_ZN2nn3hid20GetTouchScreenStatesILm2EEEiPNS0_16TouchScreenStateIXT_EEEi" => states::<2>, c"touch screen states: every entry asked for, newest first (touch points only in handheld mode)";
    c"_ZN2nn3hid19GetTouchScreenStateILm3EEEvPNS0_16TouchScreenStateIXT_EEE" => state::<3>, c"touch screen current state (touch points only in handheld mode)";
    c"_ZN2nn3hid20GetTouchScreenStatesILm3EEEiPNS0_16TouchScreenStateIXT_EEEi" => states::<3>, c"touch screen states: every entry asked for, newest first (touch points only in handheld mode)";
    c"_ZN2nn3hid19GetTouchScreenStateILm4EEEvPNS0_16TouchScreenStateIXT_EEE" => state::<4>, c"touch screen current state (touch points only in handheld mode)";
    c"_ZN2nn3hid20GetTouchScreenStatesILm4EEEiPNS0_16TouchScreenStateIXT_EEEi" => states::<4>, c"touch screen states: every entry asked for, newest first (touch points only in handheld mode)";
    c"_ZN2nn3hid19GetTouchScreenStateILm5EEEvPNS0_16TouchScreenStateIXT_EEE" => state::<5>, c"touch screen current state (touch points only in handheld mode)";
    c"_ZN2nn3hid20GetTouchScreenStatesILm5EEEiPNS0_16TouchScreenStateIXT_EEEi" => states::<5>, c"touch screen states: every entry asked for, newest first (touch points only in handheld mode)";
    c"_ZN2nn3hid19GetTouchScreenStateILm6EEEvPNS0_16TouchScreenStateIXT_EEE" => state::<6>, c"touch screen current state (touch points only in handheld mode)";
    c"_ZN2nn3hid20GetTouchScreenStatesILm6EEEiPNS0_16TouchScreenStateIXT_EEEi" => states::<6>, c"touch screen states: every entry asked for, newest first (touch points only in handheld mode)";
    c"_ZN2nn3hid19GetTouchScreenStateILm7EEEvPNS0_16TouchScreenStateIXT_EEE" => state::<7>, c"touch screen current state (touch points only in handheld mode)";
    c"_ZN2nn3hid20GetTouchScreenStatesILm7EEEiPNS0_16TouchScreenStateIXT_EEEi" => states::<7>, c"touch screen states: every entry asked for, newest first (touch points only in handheld mode)";
    c"_ZN2nn3hid19GetTouchScreenStateILm8EEEvPNS0_16TouchScreenStateIXT_EEE" => state::<8>, c"touch screen current state (touch points only in handheld mode)";
    c"_ZN2nn3hid20GetTouchScreenStatesILm8EEEiPNS0_16TouchScreenStateIXT_EEEi" => states::<8>, c"touch screen states: every entry asked for, newest first (touch points only in handheld mode)";
    c"_ZN2nn3hid19GetTouchScreenStateILm9EEEvPNS0_16TouchScreenStateIXT_EEE" => state::<9>, c"touch screen current state (touch points only in handheld mode)";
    c"_ZN2nn3hid20GetTouchScreenStatesILm9EEEiPNS0_16TouchScreenStateIXT_EEEi" => states::<9>, c"touch screen states: every entry asked for, newest first (touch points only in handheld mode)";
    c"_ZN2nn3hid19GetTouchScreenStateILm10EEEvPNS0_16TouchScreenStateIXT_EEE" => state::<10>, c"touch screen current state (touch points only in handheld mode)";
    c"_ZN2nn3hid20GetTouchScreenStatesILm10EEEiPNS0_16TouchScreenStateIXT_EEEi" => states::<10>, c"touch screen states: every entry asked for, newest first (touch points only in handheld mode)";
    c"_ZN2nn3hid19GetTouchScreenStateILm11EEEvPNS0_16TouchScreenStateIXT_EEE" => state::<11>, c"touch screen current state (touch points only in handheld mode)";
    c"_ZN2nn3hid20GetTouchScreenStatesILm11EEEiPNS0_16TouchScreenStateIXT_EEEi" => states::<11>, c"touch screen states: every entry asked for, newest first (touch points only in handheld mode)";
    c"_ZN2nn3hid19GetTouchScreenStateILm12EEEvPNS0_16TouchScreenStateIXT_EEE" => state::<12>, c"touch screen current state (touch points only in handheld mode)";
    c"_ZN2nn3hid20GetTouchScreenStatesILm12EEEiPNS0_16TouchScreenStateIXT_EEEi" => states::<12>, c"touch screen states: every entry asked for, newest first (touch points only in handheld mode)";
    c"_ZN2nn3hid19GetTouchScreenStateILm13EEEvPNS0_16TouchScreenStateIXT_EEE" => state::<13>, c"touch screen current state (touch points only in handheld mode)";
    c"_ZN2nn3hid20GetTouchScreenStatesILm13EEEiPNS0_16TouchScreenStateIXT_EEEi" => states::<13>, c"touch screen states: every entry asked for, newest first (touch points only in handheld mode)";
    c"_ZN2nn3hid19GetTouchScreenStateILm14EEEvPNS0_16TouchScreenStateIXT_EEE" => state::<14>, c"touch screen current state (touch points only in handheld mode)";
    c"_ZN2nn3hid20GetTouchScreenStatesILm14EEEiPNS0_16TouchScreenStateIXT_EEEi" => states::<14>, c"touch screen states: every entry asked for, newest first (touch points only in handheld mode)";
    c"_ZN2nn3hid19GetTouchScreenStateILm15EEEvPNS0_16TouchScreenStateIXT_EEE" => state::<15>, c"touch screen current state (touch points only in handheld mode)";
    c"_ZN2nn3hid20GetTouchScreenStatesILm15EEEiPNS0_16TouchScreenStateIXT_EEEi" => states::<15>, c"touch screen states: every entry asked for, newest first (touch points only in handheld mode)";
    c"_ZN2nn3hid19GetTouchScreenStateILm16EEEvPNS0_16TouchScreenStateIXT_EEE" => state::<16>, c"touch screen current state (touch points only in handheld mode)";
    c"_ZN2nn3hid20GetTouchScreenStatesILm16EEEiPNS0_16TouchScreenStateIXT_EEEi" => states::<16>, c"touch screen states: every entry asked for, newest first (touch points only in handheld mode)";
    c"_ZN2nn3hid17InitializeGestureEv" => nothing, c"connect to the hid gesture recognizer; the host recognizes gestures from the touch points";
    // SDK 20.5.15 (Mega Man Star Force Legacy Collection): the SDK's form without arguments calls this with 1280 and 720, and its own aborts (Result 0xe15)
    c"_ZN2nn3hid17InitializeGestureEii" => nothing, c"connect to the hid gesture recognizer (two-argument version; width and height ignored, gesture_fill works in 1280x720)";
    c"_ZN2nn3hid16GetGestureStatesEPNS0_12GestureStateEi" => gestures, c"gesture states, newest first (handheld mode: recognized from the touch points; console mode: none)";
}
