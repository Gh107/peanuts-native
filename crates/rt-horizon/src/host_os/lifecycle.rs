// SPDX-License-Identifier: GPL-3.0-only
//! A graceful exit (SIGTERM, a GPU that hangs): audio pauses, the graphics wait for the NVN calls in flight and drain the GPU,
//! then `_exit(0)`, and after 1.5 s without that `_exit(0)` at once. SIGTERM's default action would end the process in about 0.08 s with
//! code 143; this stops the background threads in order and ends with code 0.

use super::Text;
use super::cheats::dm_cheats_exit;
use rt_config::log::log;
use std::ffi::{c_char, c_int, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

type Callback = extern "C" fn(*mut c_void);

unsafe extern "C" {
    safe fn now_ns() -> u64;
    /// `plat.h`: the callback on a host thread, after `ns` or when the signal arrives.
    safe fn plat_after_ns(ns: u64, callback: Callback, context: *mut c_void);
    safe fn plat_on_signal(signal: c_int, callback: Callback, context: *mut c_void);
    /// `hle_sdk16.c`: the game log's pending "last message repeated" (#976); only if its lock is free when asked to try.
    safe fn diag_flush_repeats(try_only: c_int);
    /// `hle_hid.c`: `DM_REC`'s held state and buffered steps.
    safe fn dm_rec_finish();
    safe fn dm_audio_suspend(on: c_int);
    safe fn dm_gfx_suspend(on: c_int);
}

extern "C" fn too_late(_: *mut c_void) {
    log(format_args!(
        "[RED] graceful exit not done in 1.5 seconds, exiting at once"
    ));
    // SAFETY: ends the process.
    unsafe { libc::_exit(0) }
}

extern "C" fn on_sigterm(_: *mut c_void) {
    // SAFETY: a C string.
    unsafe { dm_host_shutdown(c"SIGTERM".as_ptr()) }
}

/// Ends the process; a second call does nothing.
///
/// # Safety
/// `why` is a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_host_shutdown(why: *const c_char) {
    static ONCE: AtomicBool = AtomicBool::new(false);
    if ONCE.swap(true, SeqCst) {
        return;
    }
    let start = now_ns();
    diag_flush_repeats(1);
    log(format_args!("received {}: graceful exit", Text(why)));
    plat_after_ns(1_500_000_000, too_late, null_mut());
    // _exit runs no atexit: the counts of DM_HLECOUNT are written here, and the cheats get no safe mode at the next launch
    crate::hle_count::pn_hz_count_flush();
    dm_rec_finish();
    dm_cheats_exit();
    dm_audio_suspend(1);
    dm_gfx_suspend(1);
    log(format_args!(
        "graceful exit done ({:.3} s)",
        now_ns().wrapping_sub(start) as f64 / 1e9
    ));
    // SAFETY: ends the process.
    unsafe { libc::_exit(0) }
}

/// SIGTERM's default action is not taken: the exit is wrapped up on an ordinary thread.
#[unsafe(no_mangle)]
pub extern "C" fn dm_term_install() {
    plat_on_signal(libc::SIGTERM, on_sigterm, null_mut());
}
