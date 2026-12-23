// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The pipelines the driver makes now, on any thread. The watchdog names them, so that a stop inside the driver's compiler
//! says which shaders (a backtrace ends in the stripped driver), and a background compile waits for some of them ([`hold`]).
//! One that took long is remembered ([`crate::heavy`]).

use crate::compile_guard::thread;
use crate::heavy::pn_heavy_has;
use crate::prep_guard::now_ns;
use crate::pso_gate::PN_PSO_GATE_HEAVY_MS;
use std::ffi::{CStr, c_char};
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering::*};

/// Builds listed at once; one more is simply not listed.
/// cbindgen:ignore
pub const MOST: usize = 16;
const CLAIMED: u32 = u32::MAX;
const LONG_NS: u64 = PN_PSO_GATE_HEAVY_MS as u64 * 1_000_000;

struct Slot {
    /// 0: free.
    thread: AtomicU32,
    since: AtomicU64,
    what: AtomicPtr<c_char>,
    /// The pre-rasterization or compute shader, and the pixel shader; 0 for none.
    shaders: [AtomicU64; 2],
}

static SLOTS: [Slot; MOST] = [const {
    Slot {
        thread: AtomicU32::new(0),
        since: AtomicU64::new(0),
        what: AtomicPtr::new(std::ptr::null_mut()),
        shaders: [const { AtomicU64::new(0) }; 2],
    }
}; MOST];

/// A build under way or done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Build {
    pub what: &'static CStr,
    pub thread: u32,
    pub shaders: [u64; 2],
    pub ns: u64,
}

impl Slot {
    fn read(&self) -> Option<Build> {
        let thread = self.thread.load(Acquire);
        if thread == 0 || thread == CLAIMED {
            return None;
        }
        let what = self.what.load(Relaxed);
        Some(Build {
            // SAFETY: [`begin`] stored a string that lives as long as the process.
            what: unsafe { CStr::from_ptr(what) },
            thread,
            shaders: [0, 1].map(|i| self.shaders[i].load(Relaxed)),
            ns: now_ns().saturating_sub(self.since.load(Relaxed)),
        })
    }
}

/// This thread is about to have the driver make `what`; the token for [`end`].
pub fn begin(what: &'static CStr, shaders: [u64; 2]) -> Option<usize> {
    let free = |s: &Slot| {
        s.thread
            .compare_exchange(0, CLAIMED, Acquire, Relaxed)
            .is_ok()
    };
    let i = SLOTS.iter().position(free)?;
    let s = &SLOTS[i];
    s.what.store(what.as_ptr().cast_mut(), Relaxed);
    for (to, key) in s.shaders.iter().zip(shaders) {
        to.store(key, Relaxed);
    }
    s.since.store(now_ns(), Relaxed);
    s.thread.store(thread(), Release);
    Some(i)
}

/// It is made. Answers with the build when it took long and its shader is not remembered for that yet.
pub fn end(token: Option<usize>) -> Option<(Build, u64)> {
    let s = SLOTS.get(token?)?;
    let b = s.read();
    s.thread.store(0, Release);
    let b = b.filter(|b| b.ns >= LONG_NS)?;
    let key = b.shaders.into_iter().find(|k| *k != 0)?;
    (!pn_heavy_has(key)).then_some((b, key))
}

/// Those under way.
pub fn now() -> impl Iterator<Item = Build> {
    SLOTS.iter().filter_map(Slot::read)
}

/// Whether a compile of shader `key` waits for one under way: one of the same shader (the driver would compile it twice),
/// or a known long one while this is one too. `any_long`: also for any that has run long already.
pub fn hold(key: u64, any_long: bool) -> bool {
    let long = |k: u64| k != 0 && pn_heavy_has(k);
    let mine = long(key);
    now().any(|b| {
        any_long && b.ns >= LONG_NS
            || key != 0 && b.shaders.contains(&key)
            || mine && b.shaders.into_iter().any(long)
    })
}
