// SPDX-License-Identifier: GPL-3.0-only
//! `getenv`: the profile's `game_env`.
//!
//! Horizon gives a program no environment, and the SDK's C library starts with an empty `environ`. A runtime that takes its
//! settings from there runs on defaults for the Switch's 64 GB alias region: Absolum's .NET GC (NativeAOT) reserves 5 times its
//! heap limit as its region range, 3.75 GB, unless `DOTNET_GCRegionRange` says otherwise. `game_env` (`KEY=VALUE`, separated by
//! spaces; `DM_GAME_ENV` overrides it, also from Documents/env.txt) answers its names, the SDK's own `getenv` all others.

use super::guest_sym;
use rt_config::log::log;
use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicPtr, Ordering::SeqCst};

static PROFILE: AtomicPtr<c_char> = AtomicPtr::new(null_mut());

pub fn set_profile(env: *const c_char) {
    PROFILE.store(env.cast_mut(), SeqCst);
}

/// The `KEY=VALUE` strings. The guest keeps pointers into them.
fn entries() -> &'static [CString] {
    static ENTRIES: OnceLock<Vec<CString>> = OnceLock::new();
    ENTRIES.get_or_init(|| {
        let switch = rt_config::env_store::game_env();
        let text = switch.unwrap_or_else(|| match PROFILE.load(SeqCst) {
            p if p.is_null() => c"",
            // SAFETY: pn_hz_host_os_init's string.
            p => unsafe { CStr::from_ptr(p) },
        });
        let words = text.to_bytes().split(|&b| b == b' ');
        let entries: Vec<_> = words
            .filter(|w| w.contains(&b'='))
            .filter_map(|w| CString::new(w).ok())
            .collect();
        if !entries.is_empty() {
            let from = match switch {
                Some(_) => "DM_GAME_ENV",
                None => "game profile game_env",
            };
            let text = text.to_string_lossy();
            log(format_args!("game environment ({from}): {text}"));
        }
        entries
    })
}

pub unsafe extern "C" fn guest_getenv(name: *const c_char) -> *mut c_char {
    let entries = entries();
    if !name.is_null() {
        // SAFETY: the guest's C string.
        let key = unsafe { CStr::from_ptr(name) }.to_bytes();
        let value = |e: &'static CString| e.to_bytes().strip_prefix(key)?.strip_prefix(b"=");
        if !key.is_empty()
            && let Some(value) = entries.iter().find_map(value)
        {
            return value.as_ptr().cast_mut().cast(); // up to the entry's NUL
        }
    }
    static SDKS: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    let mut sdks = SDKS.load(SeqCst);
    if sdks.is_null() {
        // SAFETY: a C string.
        sdks = unsafe { guest_sym(c"getenv".as_ptr()) };
        if sdks.is_null() {
            return null_mut();
        }
        SDKS.store(sdks, SeqCst);
    }
    // SAFETY: the SDK's getenv.
    unsafe {
        let sdks: unsafe extern "C" fn(*const c_char) -> *mut c_char = std::mem::transmute(sdks);
        sdks(name)
    }
}
