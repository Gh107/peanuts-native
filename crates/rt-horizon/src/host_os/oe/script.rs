// SPDX-License-Identifier: GPL-3.0-only
//! `DM_OE_SCRIPT="focus=3@10,focus=1@20,opmode=0@30,gscale=2@40"`: changes of the console's state without a window, at seconds from the game's first
//! look at its notifications (`gscale=-1` follows the operation mode again). They go with the front end's own.
//!
//! `bg=1` and `bg=0` are the whole way to the background and back, in the order of an app's lifecycle, for the sound's take-over and resume, the
//! guest clock's freeze and the graphics' suspend. To imitate the suspended process too, send the host SIGSTOP and SIGCONT in between.

use super::super::Text;
use super::super::native::{HostThread, sleep_us};
use super::{PN_OE_GFX_SCALE_KEEP, change, die, dm_focus_set};
use crate::oe::{PnOeScriptKind, PnOeScriptStatus, parse_script_entry};
use rt_config::env_store;
use std::ffi::{CString, c_int, c_void};
use std::ptr::null_mut;
use std::sync::Once;

unsafe extern "C" {
    safe fn now_ns() -> u64;
    safe fn guest_clock_freeze_for(reason: c_int, on: c_int);
    safe fn dm_audio_suspend(on: c_int);
    safe fn dm_gfx_suspend(on: c_int);
}

fn background(on: bool) {
    if on {
        dm_focus_set(2);
        dm_focus_set(3);
        dm_audio_suspend(1);
        guest_clock_freeze_for(1, 1);
        dm_gfx_suspend(1);
    } else {
        dm_gfx_suspend(0);
        guest_clock_freeze_for(1, 0);
        dm_audio_suspend(0);
        dm_focus_set(2);
        dm_focus_set(1);
    }
}

extern "C" fn run(_: *mut c_void) -> *mut c_void {
    let start = now_ns();
    let script = env_store::oe_script().unwrap_or_default().to_bytes();
    for entry in script.split(|c| *c == b',').filter(|e| !e.is_empty()) {
        let step = parse_script_entry(entry);
        let shown = CString::new(entry).unwrap_or_default();
        let shown = Text(shown.as_ptr());
        match step.status {
            PnOeScriptStatus::Ok => {}
            PnOeScriptStatus::BadFormat => die(format_args!(
                "DM_OE_SCRIPT entry '{shown}' should be key=value@seconds"
            )),
            PnOeScriptStatus::UnknownKey => die(format_args!(
                "DM_OE_SCRIPT unknown key in '{shown}' (focus / opmode / gscale / bg)"
            )),
        }
        let left = start.wrapping_add(step.at_ns).saturating_sub(now_ns());
        if left > 0 {
            sleep_us((left / 1000) as u32);
        }
        match step.kind {
            PnOeScriptKind::Focus => dm_focus_set(step.value),
            PnOeScriptKind::OpMode => change(step.value, PN_OE_GFX_SCALE_KEEP),
            PnOeScriptKind::GfxScale => change(-1, step.value),
            PnOeScriptKind::Bg => background(step.value != 0),
        }
    }
    null_mut()
}

/// At the first of the calls a game takes its notifications with.
pub fn start() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        if env_store::oe_script().is_none() {
            return;
        }
        match HostThread::start(run, null_mut(), 0) {
            Some(thread) => thread.detach(),
            None => die(format_args!("DM_OE_SCRIPT thread")),
        }
    });
}
