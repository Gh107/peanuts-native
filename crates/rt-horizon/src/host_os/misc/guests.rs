// SPDX-License-Identifier: GPL-3.0-only
//! nn::streamplay: GameShare and GameChat streaming (Switch 2 SDKs). Donkey Kong Bananza initializes it at boot (main+0x5471c0) through the stpl:u
//! service, which the host does not serve. The host streams to nobody: the library is ready, no session is open and no guest is connected, so
//! every guest pad, sensor, vibration and mouse query has nothing to report. Opening a session (OpenSessionWithMatchmakeSupport,
//! StartStreaming) is a player's action and stays unhooked: it would reach the service.
//!
//! Guest displays are per guest: CreateIndividualDisplays only starts vi2 and the guest device resources for them. Pokémon Pokopia creates one at
//! boot (main+0x11321b8), before any session, and keeps the window handle for the session it may open (main+0x1133660); with no guest there
//! is no display, and the handle stays unused.

use super::Event;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

/// One page: the host keeps no state in it.
pub extern "C" fn memory_size() -> u32 {
    0x1000
}

/// The connection state never changes, so its event is never signalled.
pub extern "C" fn state_event() -> *mut c_void {
    static EVENT: Event = Event::new();
    EVENT.bind();
    EVENT.guest()
}

// What the game set, for its getters
static STYLES: AtomicU32 = AtomicU32::new(0);
static HOLD: AtomicU32 = AtomicU32::new(0);

pub extern "C" fn set_styles(styles: u32) {
    STYLES.store(styles, SeqCst);
}
pub extern "C" fn styles() -> u32 {
    STYLES.load(SeqCst)
}
pub extern "C" fn set_hold(hold: u32) {
    HOLD.store(hold, SeqCst);
}
pub extern "C" fn hold() -> u32 {
    HOLD.load(SeqCst)
}
