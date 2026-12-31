// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Online play on the host: the network calls of a game that is online, on the phone's own sockets and Mbed TLS.
//!
//! [`sockets`] and [`poll`] are `nn::socket`, [`resolver`] the names (with the DNS redirect to the provider's servers), [`nifm`]
//! the network's state, [`ssl`] `nn::ssl`. [`hooks`] registers all but the last. They call the C host, so a computer has them only
//! with the feature `c-host`, for the tests that bring it.
//!
//! A thread that blocks in one of these calls is in a native wait of the game's thread (`hle_thread.c` `dm_thread_native_wait`): it
//! gives its core up while it waits, and a stop of all threads does not wait for it. The wait is cut into slices of at most 100 ms,
//! each bracketed on its own and with no lock held, so one wait never holds a core, or a stop, for longer than a slice ([`wait`]).

mod hooks;
mod mbed;
mod nifm;
mod poll;
mod resolver;
mod sockets;
pub(crate) mod ssl;

use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::{Mutex, MutexGuard, PoisonError};

#[cfg(target_os = "android")]
pub(crate) use mbed::{fill_random, make_signing_key, sign_sha256};

use libc::pollfd;
use rt_config::log::log;

const RES_OK: u32 = 0;
/// `hle.h` `RES_FAIL`.
const RES_FAIL: u32 = 0x2a2;

unsafe extern "C" {
    /// `loader.c`: the game's or its SDK's definition of a name.
    fn guest_sym(name: *const c_char) -> *mut c_void;
    /// `loader.c`: the module that holds an address, which it only compares; null for none.
    fn module_of(at: *const c_void) -> *const Module;
    /// `hle_thread.c`: the calling thread goes into a wait of the host's (1) or comes back (0).
    safe fn dm_thread_native_wait(entering: c_int);
    /// `rt-horizon` `host_os/system.rs`: the profile's version for main's build, null for a build it does not know.
    #[cfg(target_os = "android")]
    safe fn dm_main_display_version() -> *const c_char;
}

/// The game's version as players see it, for the account's token.
#[cfg(target_os = "android")]
pub(crate) fn display_version() -> Option<&'static str> {
    let version = dm_main_display_version();
    if version.is_null() {
        return None;
    }
    // SAFETY: the profile's, which stays.
    unsafe { CStr::from_ptr(version) }.to_str().ok()
}

/// The first fields of `module_t` (`dm.h`).
#[repr(C)]
struct Module {
    name: [c_char; 16],
    base: *const u8,
}

/// Where the game called from, as module+offset, for the trace.
fn place(at: usize) -> String {
    let at = std::ptr::with_exposed_provenance::<c_void>(at);
    if !at.is_null() {
        // SAFETY: only compared; a module of the loader's stays, and its name is a C string.
        unsafe {
            if let Some(module) = module_of(at).as_ref() {
                let name = CStr::from_ptr(module.name.as_ptr()).to_string_lossy();
                let offset = at.addr().wrapping_sub(module.base.addr());
                return format!("{name}+{offset:#x}");
            }
        }
    }
    format!("{at:p}")
}

/// `PN_NET_TRACE=1`: a line for each call on the game's connections, with the thread first.
macro_rules! trace {
    ($($what:tt)*) => {
        if rt_config::env_store::net_trace() {
            crate::online::host::trace_line(format_args!($($what)*));
        }
    };
}
use trace;

fn trace_line(what: std::fmt::Arguments) {
    // SAFETY: it takes nothing.
    log(format_args!("online: trace [{}] {what}", unsafe {
        libc::gettid()
    }));
}

/// Whether a line that comes often is still to be written: the first `most` times.
macro_rules! first_times {
    ($most:literal) => {{
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < $most
    }};
}
use first_times;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The C library's error of the last call that failed. Android's numbers are the guest's (Linux's).
fn errno() -> c_int {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

/// The C library's words for an error number.
fn error_text(error: c_int) -> String {
    // SAFETY: a C string, copied before another call can change it.
    unsafe { CStr::from_ptr(libc::strerror(error)) }
        .to_string_lossy()
        .into_owned()
}

fn mono_ms() -> i64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: room for the time.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec * 1000 + t.tv_nsec / 1_000_000
}

/// When a wait of `ms` ends, `None` for one with no end.
#[derive(Clone, Copy)]
struct Deadline(Option<i64>);

impl Deadline {
    /// Below 0: no end.
    fn after(ms: i64) -> Self {
        Self((ms >= 0).then(|| mono_ms().saturating_add(ms)))
    }

    /// The next slice: at most `most` ms, 0 once the time has passed.
    fn slice(self, most: i64) -> c_int {
        self.0.map_or(most, |end| (end - mono_ms()).clamp(0, most)) as c_int
    }

    fn passed(self) -> bool {
        self.0.is_some_and(|end| mono_ms() >= end)
    }
}

/// One poll of at most `ms`, in a native wait unless `ms` is 0. An interrupted one is a slice with nothing; an error is its number.
fn poll_slice(fds: &mut [pollfd], ms: c_int) -> Result<c_int, c_int> {
    if ms != 0 {
        dm_thread_native_wait(1);
    }
    // SAFETY: the slice's own length.
    let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
    let error = errno();
    if ms != 0 {
        dm_thread_native_wait(0);
    }
    match ready {
        ..0 if error == libc::EINTR => Ok(0),
        ..0 => Err(error),
        _ => Ok(ready),
    }
}

/// Polls in slices until something is ready or the time has passed (0).
fn wait(fds: &mut [pollfd], until: Deadline) -> Result<c_int, c_int> {
    loop {
        let ready = poll_slice(fds, until.slice(100))?;
        if ready != 0 || until.passed() {
            return Ok(ready);
        }
    }
}

/// [`wait`] for one descriptor: what came, 0 when the time has passed.
fn wait_fd(fd: c_int, events: i16, until: Deadline) -> Result<i16, c_int> {
    let mut p = [pollfd {
        fd,
        events,
        revents: 0,
    }];
    let ready = wait(&mut p, until)?;
    Ok(if ready > 0 { p[0].revents } else { 0 })
}
