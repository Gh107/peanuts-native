// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The guest owns Vulkan handles. The present thread holds the window mutex
//! while invalidating a generation and draining calls already in the driver.

#[repr(C)]
#[derive(Default)]
pub struct PnVkbGuestWindow {
    pub epoch: u64,
    pub users: u32,
    pub available: bool,
}

/// Reject new calls before waiting for the old window's users.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_guest_window_invalidate(window: &mut PnVkbGuestWindow) {
    window.available = false;
    window.epoch = window.epoch.wrapping_add(1);
}

/// A successful entry is paired with a leave under the same window mutex.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_guest_window_enter(window: &mut PnVkbGuestWindow, epoch: u64) -> bool {
    if !window.available || epoch == 0 || epoch != window.epoch {
        return false;
    }
    window.users = window.users.wrapping_add(1);
    true
}

#[test]
fn replaced_window_rejects_old_surfaces_and_swapchains() {
    let mut w = PnVkbGuestWindow::default();
    pn_vkb_guest_window_invalidate(&mut w);
    w.available = true;
    let old = w.epoch;
    assert!(!pn_vkb_guest_window_enter(&mut w, 0));
    assert!(pn_vkb_guest_window_enter(&mut w, old));
    pn_vkb_guest_window_invalidate(&mut w);
    assert!(!pn_vkb_guest_window_enter(&mut w, old));
    assert_eq!(w.users, 1);
    w.users -= 1;
    let draining = w.epoch;
    assert!(!pn_vkb_guest_window_enter(&mut w, draining));
    pn_vkb_guest_window_invalidate(&mut w);
    w.available = true;
    assert!(!pn_vkb_guest_window_enter(&mut w, old));
    let current = w.epoch;
    assert!(pn_vkb_guest_window_enter(&mut w, current));
    assert_eq!(w.users, 1);
}
