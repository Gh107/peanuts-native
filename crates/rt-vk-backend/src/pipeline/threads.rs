// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The threads that make pipelines, under the game's threads: nothing waits for what they make, or its draws are skipped
//! meanwhile. A frame that does wait raises the one it waits for to its own priority, or it would wait for a thread that
//! gets no core. (The optimizer once kept the priority of the thread that queued its first job, the replay thread's: its
//! compiles, 60-130 ms each on Turnip, took the recording's core.)

#![deny(unused_doc_comments)]

use super::make::Host;
use std::ffi::CStr;

/// Starts one; false: it could not be.
pub fn start(host: &'static Host, name: &'static CStr, work: fn(&'static Host)) -> bool {
    let thread = std::thread::Builder::new().name(name.to_string_lossy().into_owned());
    let begin = move || {
        if let Some(f) = host.c.thread {
            // SAFETY: the host's function, a name for the process.
            unsafe { f(name.as_ptr()) };
        }
        stay_back();
        work(host);
    };
    thread.spawn(begin).is_ok()
}

#[cfg(target_os = "android")]
mod nice {
    const PROCESS: i32 = 0;
    const BACKGROUND: i32 = 10;

    unsafe extern "C" {
        /// cbindgen:ignore
        fn getpriority(which: i32, who: u32) -> i32;
        /// cbindgen:ignore
        fn setpriority(which: i32, who: u32, priority: i32) -> i32;
    }

    pub fn stay_back() {
        // SAFETY: this thread's own priority.
        unsafe { setpriority(PROCESS, 0, BACKGROUND) };
    }

    pub fn raise(thread: u32) {
        // SAFETY: this thread's priority, and a thread of this process.
        unsafe { setpriority(PROCESS, thread, getpriority(PROCESS, 0)) };
    }
}

#[cfg(not(target_os = "android"))]
mod nice {
    pub fn stay_back() {}
    pub fn raise(_: u32) {}
}

/// This thread goes (back) under the game's threads.
pub fn stay_back() {
    nice::stay_back();
}

/// `thread` gets this thread's priority; 0: none.
pub fn raise(thread: u32) {
    if thread != 0 {
        nice::raise(thread);
    }
}
