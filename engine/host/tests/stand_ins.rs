// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the host files a C test includes name of the rest of the host, for the tests that do not define it themselves (libplat.a, Makefile: a test's own
//! definition is taken first): no modules, no guest Vulkan, no online hook, no gates, no guest address block, a clock that
//! runs. A test that comes to a function which has no such answer stops with its name. And what plat_android.c takes from Bionic: the properties (none is set) and a thread's kernel id.

#[path = "../../../crates/rt-scheduler/src/thread_name.rs"]
mod thread_name;

use std::ffi::{c_char, c_int, c_ulong, c_void};
use std::ptr::{null_mut, write};

unsafe extern "C" {
    fn gettid() -> c_int;
    fn pthread_self() -> c_ulong;
}

macro_rules! not_here {
    ($($name:ident)*) => {$(
        #[unsafe(no_mangle)]
        extern "C" fn $name() {
            eprintln!("{} is not part of this test", stringify!($name));
            std::process::abort();
        }
    )*};
}
not_here!(dm_host_has_pac dm_map_source_overlap dm_movie_playing dm_program_return guest_sym module_sym);

#[unsafe(no_mangle)]
static mut g_mod: *mut c_void = null_mut();
#[unsafe(no_mangle)]
static mut g_nmod: c_int = 0;

#[unsafe(no_mangle)]
extern "C" fn vka_guest_import(_name: *const c_char) -> *mut c_void {
    null_mut()
}

#[unsafe(no_mangle)]
extern "C" fn pn_force_lookup(_name: *const c_char) -> *mut c_void {
    null_mut()
}

#[unsafe(no_mangle)]
extern "C" fn gate_obs_set(_id: c_int, _handler: *const c_void) {}

#[unsafe(no_mangle)]
extern "C" fn guest_clock_read_wait() {}

#[unsafe(no_mangle)]
extern "C" fn dm_guest_as_contains(_address: usize) -> c_int {
    0
}

/// The monotonic clock in nanoseconds.
#[unsafe(no_mangle)]
extern "C" fn now_ns() -> u64 {
    unsafe extern "C" {
        fn clock_gettime(clock: c_int, to: *mut [i64; 2]) -> c_int;
    }
    let mut t = [0; 2];
    // SAFETY: a timespec of a 64-bit computer; clock 1 is the monotonic one.
    unsafe { clock_gettime(1, &mut t) };
    (t[0] * 1_000_000_000 + t[1]) as u64
}

/// # Safety
/// `value` has room for a property (92 bytes).
#[unsafe(no_mangle)]
unsafe extern "C" fn __system_property_get(_name: *const c_char, value: *mut c_char) -> c_int {
    // SAFETY: the caller's room.
    unsafe { write(value, 0) };
    0
}

/// The calling thread's kernel id, 0 for another thread: the tests ask for their own only.
#[unsafe(no_mangle)]
extern "C" fn pthread_gettid_np(thread: c_ulong) -> c_int {
    // SAFETY: they take nothing.
    unsafe { if thread == pthread_self() { gettid() } else { 0 } }
}
