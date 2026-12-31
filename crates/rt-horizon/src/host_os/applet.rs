// SPDX-License-Identifier: GPL-3.0-only
//! A library applet of the system's while its stand-in runs (`DM_APPLET` of `hle.h`).

use super::oe::{dm_applet_enter, dm_applet_leave};
use std::ffi::CStr;

/// It holds the game out of focus until it is dropped, as the applet does on Horizon until it closes.
pub struct Applet;

impl Applet {
    pub fn enter(name: &'static CStr) -> Self {
        // SAFETY: a literal.
        unsafe { dm_applet_enter(name.as_ptr()) };
        Self
    }
}

impl Drop for Applet {
    fn drop(&mut self) {
        dm_applet_leave();
    }
}
