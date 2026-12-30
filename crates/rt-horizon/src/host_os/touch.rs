// SPDX-License-Identifier: GPL-3.0-only
//! The touch screen's entry points for the front end and `host_os/hid/screen.rs`, and its log (`DM_TOUCH_LOG`). What a read gives, the reads
//! before it and the gestures are [`crate::touch`]'s.
//!
//! How a game reads (main 0x1b65260): it clears 16 states, asks for 16 and looks at state 0 only, at the touch count and each point's
//! finger_id, x and y; the panel is 1280x720 (the same function writes the constant 0x2d0_00000500 = 720 << 32 | 1280).

use crate::touch::{
    PnGestureState, PnTouch, pn_hz_gestures_read, pn_hz_touch_history, pn_hz_touch_read,
    pn_hz_touch_set,
};
use rt_config::env_store::touch_log;
use rt_config::log::{Hex, log};
use std::ffi::c_void;
use std::fmt::Write;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering::Relaxed};

const _: () = {
    assert!(size_of::<PnTouch>() == 12); // dm_touch of front.h
    assert!(size_of::<PnGestureState>() == 0x60);
};
/// The most lines of each kind that `DM_TOUCH_LOG=1` writes.
const LINES: u32 = 500;

type Observer = unsafe extern "C" fn(touches: *const PnTouch, n: i32);

/// Set by `host_os/hid/record.rs` for `DM_REC`, which records what the front end pushes.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static dm_touch_observer: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// The front end's touches.
///
/// # Safety
/// As [`dm_touch_script`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_touch_set(touches: *const PnTouch, n: i32) {
    // SAFETY: the caller's contract; the observer is one of host_os/hid.rs's.
    unsafe {
        dm_touch_script(touches, n);
        let observer = dm_touch_observer.load(Relaxed);
        if !observer.is_null() {
            std::mem::transmute::<*mut c_void, Observer>(observer)(touches, n);
        }
    }
}

/// The touches of `DM_KEYS` and `DM_CTL`: the observer does not see them, so that a recording never holds scripted input.
///
/// # Safety
/// `touches` has `n` touches.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_touch_script(touches: *const PnTouch, n: i32) {
    // SAFETY: the caller's contract.
    unsafe { pn_hz_touch_set(touches, n) }
}

/// Fills one `TouchScreenState<max>` (0x10 + 0x28 * max bytes, no points while docked) and gives the points written.
///
/// # Safety
/// `out` has room for it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn touch_fill_n(out: *mut c_void, max: i32, now_ns: u64) -> i32 {
    static LOGGED: AtomicU32 = AtomicU32::new(0);
    // SAFETY: the caller's contract.
    let n = unsafe { pn_hz_touch_read(out, max, now_ns) };
    // Each read with points, and of each point finger_id, x, y and attributes (1 Start, 2 End)
    if touch_log() && n != 0 && LOGGED.load(Relaxed) < LINES {
        let state = out.cast::<u8>().cast_const();
        // SAFETY: the state just written.
        let sample = unsafe { state.cast::<i64>().read_unaligned() };
        let mut line = format!("touch read sample {sample} points {n}");
        for i in 0..n as usize {
            if line.len() >= 216 {
                break;
            }
            // SAFETY: as above, a point of it.
            let [attributes, finger, x, y] = unsafe {
                let point = state.add(0x10 + 0x28 * i + 0x08);
                point.cast::<[i32; 4]>().read_unaligned()
            };
            let _ = write!(line, " | #{finger} ({x},{y}) attribute {attributes}");
        }
        log(format_args!("{line}"));
        if LOGGED.fetch_add(1, Relaxed) + 1 == LINES {
            log(format_args!(
                "DM_TOUCH_LOG reached {LINES} lines, logging stopped"
            ));
        }
    }
    n
}

/// Up to `n` gestures, the newest first (nn::hid::GetGestureStates; first needed by Taiko Risshiden V DX, which takes its taps, pans
/// and swipes only from there), and how many.
///
/// # Safety
/// `out` has room for them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gesture_fill(out: *mut c_void, n: i32, now_ns: u64) -> i32 {
    static LOGGED: AtomicU32 = AtomicU32::new(0);
    let mut added = false;
    // SAFETY: the caller's contract.
    let count = unsafe { pn_hz_gestures_read(out.cast(), n, now_ns, &mut added) };
    if touch_log() && added && LOGGED.load(Relaxed) < LINES {
        LOGGED.fetch_add(1, Relaxed);
        // SAFETY: an entry was added, so the first one was written.
        let s = unsafe { out.cast::<PnGestureState>().read_unaligned() };
        log(format_args!(
            "gesture #{} context {} type {} ({},{}) delta ({},{}) points {} attributes {} direction {}",
            s.sample,
            s.context,
            s.kind,
            s.x,
            s.y,
            s.delta_x,
            s.delta_y,
            s.point_count,
            Hex(s.attributes.into()),
            s.direction
        ));
    }
    count
}

/// GetTouchScreenStates: every entry the game asks for, at most 16, the newest first. `read(state, max)` reads one
/// `TouchScreenState<max>`.
///
/// # Safety
/// `states` has room for them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn touch_history(
    states: *mut c_void,
    max: i32,
    n: i32,
    read: unsafe extern "C" fn(state: *mut c_void, max: i32),
) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { pn_hz_touch_history(states, max, n, read) }
}
