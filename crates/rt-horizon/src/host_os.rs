// SPDX-License-Identifier: GPL-3.0-only
//! What the host gives every module of the game beside the services: the guest object table ([`objmap`]), the clocks and the
//! suspended application ([`guest_clock`]), the entropy ([`entropy`]), the environment ([`game_env`]) and the
//! hardware Opus decoders ([`opus`]).
//!
//! It calls back into the C host, and C calls it by the names `dm.h` declares. Only the Android host holds it: the host
//! tests bring clocks and tables of their own under the same names. The feature `c-host` links it for the comparison with
//! the C it was ported from (`tests/test_host_os_old_c.py`).

mod entropy;
/// cbindgen:ignore
#[cfg(target_os = "android")]
mod friends;
mod game_env;
/// cbindgen:ignore
#[cfg(target_os = "android")]
mod glslc;
#[cfg(any(target_os = "android", feature = "c-host"))]
mod guest_clock;
/// cbindgen:ignore
#[cfg(target_os = "android")]
mod mii;
/// cbindgen:ignore
#[cfg(target_os = "android")]
mod nv;
/// cbindgen:ignore
#[cfg(target_os = "android")]
mod nvdrv;
mod objmap;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-opus"))]
mod opus;
/// cbindgen:ignore
#[cfg(target_os = "android")]
mod sdkinit;
/// cbindgen:ignore
#[cfg(target_os = "android")]
mod vi;

#[cfg(any(target_os = "android", feature = "c-host"))]
use std::ffi::c_int;
use std::ffi::{c_char, c_void};
use std::sync::{Mutex, MutexGuard, PoisonError};

unsafe extern "C" {
    fn guest_sym(name: *const c_char) -> *mut c_void;
}

#[cfg(any(target_os = "android", feature = "c-host"))]
unsafe extern "C" {
    /// `plat.h`: the monotonic clock in its own unit.
    safe fn plat_abs_time() -> u64;
    fn plat_timebase(timebase: *mut guest_clock::Timebase);
    /// `crash.c`: the stall watchdog sees a present.
    safe fn crash_watch_frame();
    /// `loader.c`: whether the SDK was built for the Switch 2.
    safe fn dm_sdk_ounce() -> c_int;
    // hle_thread.c
    safe fn dm_guest_clock_advanced();
    safe fn pn_in_host_work() -> c_int;
    safe fn dm_is_guest_thread() -> c_int;
}

/// `hle_ent` of `hle.h`: what an import no module defines binds to.
#[repr(C)]
struct HleEntry {
    name: *const c_char,
    function: *const c_void,
}

/// `hle_force_ent` of `hle.h`: what every reference to a name binds to, whatever the modules define.
#[repr(C)]
struct ForceEntry {
    name: *const c_char,
    function: *const c_void,
    why: *const c_char,
}

/// Entries for the section, each `name => function, why;`.
#[cfg(target_os = "android")]
macro_rules! takeovers {
    ($($name:literal => $function:path, $why:literal;)*) => {
        [$(super::ForceEntry {
            name: $name.as_ptr(),
            function: $function as *const std::ffi::c_void,
            why: $why.as_ptr(),
        }),*]
    };
}
#[cfg(target_os = "android")]
use takeovers;

// SAFETY: literals and functions, never written.
unsafe impl Sync for HleEntry {}
// SAFETY: as above.
unsafe impl Sync for ForceEntry {}

// The loader reads both sections as arrays (plat.h plat_table), next to the entries of the C files.
#[used]
#[cfg_attr(target_vendor = "apple", unsafe(link_section = "__DATA,swhle"))]
#[cfg_attr(not(target_vendor = "apple"), unsafe(link_section = "swhle"))]
static IMPORTS: [HleEntry; 1] = [HleEntry {
    name: c"getentropy".as_ptr(),
    function: entropy::getentropy as *const c_void,
}];

#[used]
#[cfg_attr(target_vendor = "apple", unsafe(link_section = "__DATA,swforce"))]
#[cfg_attr(not(target_vendor = "apple"), unsafe(link_section = "swforce"))]
static TAKEOVERS: [ForceEntry; 2] = [
    // The SDK's own getentropy fills through this one, which opens the csrng service: InitializeCsrng, sm::Initialize, and
    // the game aborted there (Unicorn Overlord, SDK 16.2.4: std::random_device at nnMain; Pokémon Legends: Z-A, SDK 19,
    // calls it first thing in nnMain). The call goes through the sdk's PLT, so the takeover reaches it.
    ForceEntry {
        name: c"_ZN2nn6crypto36GenerateCryptographicallyRandomBytesEPvm".as_ptr(),
        function: entropy::csrng_bytes as *const c_void,
        why: c"csrng service; host entropy (the getentropy stream)".as_ptr(),
    },
    ForceEntry {
        name: c"getenv".as_ptr(),
        function: game_env::guest_getenv as *const c_void,
        why: c"the game profile's game_env answers its names; the SDK's own getenv (an empty environ on Horizon) the rest"
            .as_ptr(),
    },
];

/// Called before the modules are loaded, with the profile's `game_env`.
///
/// C has to call something of this file: that takes it out of the archive, and the two tables above with it.
///
/// # Safety
/// `profile_env` is a C string that stays valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_host_os_init(profile_env: *const c_char) {
    game_env::set_profile(profile_env);
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// pn_net.c consults this separate table only when online. The ordinary swforce entry
// must remain available for every other service and for offline play.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
#[unsafe(link_section = "pnforce")]
/// cbindgen:ignore
static pn_npns_force: ForceEntry = ForceEntry {
    name: crate::npns::CONNECT.as_ptr(),
    function: crate::npns::connect as *const c_void,
    why: c"online: npns:u, push notifications that never arrive".as_ptr(),
};
