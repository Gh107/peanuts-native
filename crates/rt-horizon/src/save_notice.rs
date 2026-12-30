// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The player told that the game could not save (`host_os/fs.rs` `front_save_failed`), through the launcher's callback.

use std::ffi::{c_int, c_void};
use std::sync::Mutex;

/// The launcher's callback: its context and the errno of the first write that failed (`ENOSPC`: no space left), negative when the
/// save cannot be written until the game is started again. It is called on the game's thread, inside a Commit or a mount, and returns
/// at once.
pub type PnSaveFailedFn = Option<extern "C" fn(ctx: *mut c_void, err: c_int)>;

struct Told(PnSaveFailedFn, *mut c_void);
// SAFETY: the context is only handed back; the launcher registers one any thread may use.
unsafe impl Send for Told {}

static LAUNCHER: Mutex<Told> = Mutex::new(Told(None, std::ptr::null_mut()));

/// The launcher says whom to tell; NULL for nobody.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_save_failed_callback(f: PnSaveFailedFn, ctx: *mut c_void) {
    *LAUNCHER.lock().unwrap_or_else(|e| e.into_inner()) = Told(f, ctx);
}

/// Tells the launcher, if it asked for it; whether it did.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_save_failed(err: c_int) -> bool {
    let told = LAUNCHER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(f) = told.0 {
        f(told.1, err);
    }
    told.0.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    extern "C" fn note(ctx: *mut c_void, err: c_int) {
        // SAFETY: the test's own integer, which outlives the callback.
        unsafe { *ctx.cast::<c_int>() = err };
    }

    #[test]
    fn the_launcher_is_told_the_errno_while_it_listens() {
        let mut seen: c_int = 0;
        assert!(!pn_hz_save_failed(28));
        nxhost_save_failed_callback(Some(note), (&raw mut seen).cast());
        assert!(pn_hz_save_failed(28));
        assert_eq!(seen, 28);
        nxhost_save_failed_callback(None, ptr::null_mut());
        assert!(!pn_hz_save_failed(5));
        assert_eq!(seen, 28);
    }
}
