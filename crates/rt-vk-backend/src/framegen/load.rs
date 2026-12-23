// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Loading beside the game: a DLL to read, programs to translate and, for LSFG 4, pipelines to make take from tens of
//! milliseconds to seconds, and the present waits for nobody. A thread does it once, the present asks how far it is.

use super::lock;
use std::ffi::{c_char, c_int};
use std::sync::Mutex;

/// What there is of something that is loaded.
pub enum Loading<T> {
    Not,
    Running,
    Failed(String),
    Ready(T),
}

/// Runs `open` on a thread of its own where `loading` is neither running nor ready. A failure is tried again; `Err`:
/// there is no thread.
pub fn start<T: Send + 'static>(
    loading: &'static Mutex<Loading<T>>,
    open: fn() -> Result<T, String>,
) -> Result<(), String> {
    let mut now = lock(loading);
    if matches!(*now, Loading::Running | Loading::Ready(_)) {
        return Ok(());
    }
    let run = move || {
        let done = std::panic::catch_unwind(open)
            .unwrap_or_else(|_| Err("LSFG could not be loaded: an error of this app".into()));
        *lock(loading) = match done {
            Ok(it) => Loading::Ready(it),
            Err(why) => Loading::Failed(why),
        };
    };
    let thread = std::thread::Builder::new().name("fg-load".into());
    thread
        .spawn(run)
        .map_err(|e| format!("LSFG could not be loaded: no thread ({e})"))?;
    *now = Loading::Running;
    Ok(())
}

/// `text` into the caller's `size` bytes, ended by a zero.
///
/// # Safety
///
/// `to` is null or has `size` writable bytes.
pub unsafe fn say(to: *mut c_char, size: c_int, text: &str) {
    if to.is_null() || size <= 0 {
        return;
    }
    let n = text.len().min(size as usize - 1);
    // SAFETY: as documented.
    unsafe {
        to.copy_from_nonoverlapping(text.as_ptr().cast(), n);
        *to.add(n) = 0;
    }
}
