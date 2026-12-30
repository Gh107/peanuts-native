// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the replay tells the platform and the log about its time: the ADPF hint session ([`hint`]), the pace lines ([`pace`]) and
//! what a long frame waited for ([`long_frame`]).

mod hint;
mod long_frame;
mod pace;

use super::replay::{vka_frame, vka_rt_cfg, vka_rt_live};
use super::{lock, red, say, text};
use rt_config::{PnEngineConfig, PnLiveControls};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::OnceLock;

unsafe extern "C" {
    // vka_dev.c
    safe fn vka_floor_adpf() -> c_int;
    safe fn vka_floor_kgsl() -> c_int;
    safe fn vka_floor_period_ns() -> i64;
    safe fn vka_floor_span_of(frame: u64) -> u64;
    safe fn vka_cap_period_clamp(ns: i64) -> i64;
    // vka_worker.c
    fn vka_worker_waits(room_ns: *mut u64, sub_ns: *mut u64);
    safe fn vka_worker_sub_cpu() -> u64;
}

fn config() -> Option<&'static PnEngineConfig> {
    // SAFETY: the process's configuration, which stays, or null.
    unsafe { vka_rt_cfg().as_ref() }
}

fn live() -> Option<&'static PnLiveControls> {
    // SAFETY: the process's controls, which stay, or null; every field is atomic.
    unsafe { vka_rt_live().as_ref() }
}

/// A clock's nanoseconds.
fn clock(id: libc::clockid_t) -> i64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: room for the answer.
    unsafe { libc::clock_gettime(id, &mut t) };
    t.tv_sec * 1_000_000_000 + t.tv_nsec
}

fn monotonic() -> u64 {
    clock(libc::CLOCK_MONOTONIC) as u64
}

/// The platform's library; `None` off Android.
fn platform() -> Option<*mut c_void> {
    // SAFETY: a library's name.
    let library = unsafe { libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW) };
    (!library.is_null()).then_some(library)
}

/// A function of a library, looked up at run time as an older platform has not all of them.
///
/// # Safety
///
/// `F` is the function pointer type of that name.
unsafe fn function<F: Copy>(library: *mut c_void, name: &CStr) -> Option<F> {
    const { assert!(size_of::<F>() == size_of::<*mut c_void>()) };
    // SAFETY: an open library; the caller's type.
    unsafe {
        let f = libc::dlsym(library, name.as_ptr());
        (!f.is_null()).then(|| std::mem::transmute_copy(&f))
    }
}

/// The start of a small file, up to `most` bytes, as a string.
fn start_of(path: &str, most: u64) -> Option<CString> {
    use std::io::Read;
    let mut read = vec![];
    let file = std::fs::File::open(path).ok()?;
    file.take(most).read_to_end(&mut read).ok()?;
    read.truncate(read.iter().position(|c| *c == 0).unwrap_or(read.len()));
    CString::new(read).ok()
}

/// What a C function writes into `size` bytes.
fn written(size: usize, write: impl FnOnce(*mut c_char, usize)) -> String {
    let mut b = vec![0; size];
    write(b.as_mut_ptr(), size);
    // SAFETY: a string then, or the zeroes.
    unsafe { text(b.as_ptr()) }
}

/// Puts a text into a caller's `n` bytes, cut to them.
///
/// # Safety
///
/// `out` has `n` bytes.
unsafe fn put(out: *mut c_char, n: usize, said: &str) {
    if n == 0 {
        return;
    }
    let kept = said.len().min(n - 1);
    // SAFETY: the caller's.
    unsafe {
        out.copy_from_nonoverlapping(said.as_ptr().cast(), kept);
        out.add(kept).write(0);
    }
}

fn ms(ns: u64) -> f64 {
    ns as f64 / 1e6
}
