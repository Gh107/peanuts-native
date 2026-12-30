// SPDX-License-Identifier: GPL-3.0-only
//! `nv::`, the glue around the graphics driver. The host stands in for all of NVN (`rt-nvn`), so there is nothing for it to
//! do but to keep the pool the game gives, and what depends on it having been given.

use crate::movie_allocator::{PnMovieAlloc, PnMovieFree, PnMovieRealloc, pn_hz_movie_allocator};
use rt_config::log::log;
use std::ffi::{c_char, c_int, c_void};
use std::sync::{Mutex, PoisonError};

#[cfg(not(test))]
unsafe extern "C" {
    // loader.c
    fn guest_sym(name: *const c_char) -> *mut c_void;
    safe fn dm_sdk_major() -> c_int;
}
#[cfg(test)]
use tests::{dm_sdk_major, guest_sym};

/// The size of the pool of `nv::InitializeGraphics`; none: graphics are not initialised.
static POOL: Mutex<Option<usize>> = Mutex::new(None);

fn pool() -> Option<usize> {
    *POOL.lock().unwrap_or_else(PoisonError::into_inner)
}

fn mib(bytes: usize) -> f64 {
    bytes as f64 / 1_048_576.0
}

fn die(why: std::fmt::Arguments) -> ! {
    log(format_args!("FATAL {why}"));
    std::process::abort()
}

unsafe extern "C" fn set_allocator(
    alloc: PnMovieAlloc,
    free: PnMovieFree,
    realloc: PnMovieRealloc,
    user: *mut c_void,
) {
    // SAFETY: the game's callbacks, which stay.
    if unsafe { pn_hz_movie_allocator(guest_sym, alloc, free, realloc, user) } {
        log(format_args!(
            "nv::SetGraphicsAllocator: also given to the SDK's driver, whose allocator its movie library uses"
        ));
    }
}

extern "C" fn set_devtools_allocator() {}

extern "C" fn initialize(_: *mut c_void, size: usize) {
    *POOL.lock().unwrap_or_else(PoisonError::into_inner) = Some(size);
    log(format_args!(
        "nv::InitializeGraphics: pool {:.2} MB, recorded (the host's graphics layer allocates its own)",
        mib(size)
    ));
}

extern "C" fn finalize() {
    *POOL.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

/// Aborts unless graphics are initialised. The SDK's own tests a flag that its `nv::InitializeGraphics` sets: Donkey Kong Bananza (SDK
/// 20.5.19 Ounce) calls it from main+0xe19d04 once gameplay starts, and aborted at sdk+0x57582c.
extern "C" fn init_check() {
    if pool().is_none() {
        die(format_args!(
            "nv::InitCheck: graphics not initialised (nv::InitializeGraphics was not called)"
        ));
    }
}

/// The Switch 2's form of the same check, with the caller's name. `BootGraphicsSystem` sets the SDK's flag, and runs only inside the
/// driver's `nv::InitializeGraphics`: Mario Kart World 1.8.0's `nn::camera::Initialize` (main+0xcdebc0, at boot) aborted at
/// sdk+0x46e8b8.
unsafe extern "C" fn system_check(who: *const u8, n: usize) {
    if pool().is_some() {
        return;
    }
    let who = if who.is_null() {
        &b"?"[..]
    } else {
        // SAFETY: the game's name, which ends before a 0 or at its length.
        unsafe { std::slice::from_raw_parts(who, n.min(64)) }
    };
    let who = who.split(|&b| b == 0).next().unwrap_or_default();
    die(format_args!(
        "{}: the graphics system is not booted (nv::InitializeGraphics was not called)",
        String::from_utf8_lossy(who)
    ));
}

/// `nv::MemoryInfo`: 64-bit counters, of which the first is the pool, the second what is used and the third what is free. Four of them
/// on SDK 10 and older, eight from SDK 11 on: eight on an old SDK wrote over 32 bytes of the caller (Hyrule Warriors: Definitive
/// Edition, SDK 3.5.1). The SDK's own reads the driver's object, which the host never makes: Well Dweller crashed there
/// (sdk+0x4656c8, x0 = 0) while it reported video memory at startup.
unsafe extern "C" fn memory_info(out: *mut u64) {
    let old = (1..=10).contains(&dm_sdk_major());
    // SAFETY: the game's record, by its SDK.
    unsafe {
        out.write_bytes(0, if old { 4 } else { 8 });
        if let Some(size) = pool() {
            out.write(size as u64);
            out.add(2).write(size as u64);
        }
    }
}

extern "C" fn dump_memory_info() {
    log(format_args!(
        "nv::DumpGraphicsMemoryInfo: pool {:.2} MB, 0 used (host graphics layer)",
        mib(pool().unwrap_or(0))
    ));
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
#[unsafe(link_section = "swforce")]
static pn_nv_force: [super::ForceEntry; 8] = super::takeovers![
    c"_ZN2nv20SetGraphicsAllocatorEPFPvmmS0_EPFvS0_S0_EPFS0_S0_mS0_ES0_" => set_allocator,
        c"NVN has been replaced wholesale with a host null device, so the driver glue layer has nothing to do; the SDK's movie library may use the allocator";
    c"_ZN2nv28SetGraphicsDevtoolsAllocatorEPFPvmmS0_EPFvS0_S0_EPFS0_S0_mS0_ES0_" => set_devtools_allocator,
        c"NVN has been replaced wholesale with a host null device, so the driver glue layer has nothing to do";
    c"_ZN2nv18InitializeGraphicsEPvm" => initialize,
        c"NVN has been replaced wholesale with a host null device, so the driver glue layer has nothing to do; pool recorded for nv::GetGraphicsMemoryInfo";
    c"_ZN2nv16FinalizeGraphicsEv" => finalize,
        c"NVN has been replaced wholesale with a host null device, so the driver glue layer has nothing to do";
    c"_ZN2nv9InitCheckEv" => init_check,
        c"NVN has been replaced wholesale with a host null device, so the driver glue layer has nothing to do; nv::InitializeGraphics recorded on the host";
    c"_ZN2nn2gs3sdk30CheckGraphicsSystemInitializedEPKcm" => system_check,
        c"the graphics system's boot is nv::InitializeGraphics, recorded on the host";
    c"_ZN2nv21GetGraphicsMemoryInfoEPNS_10MemoryInfoE" => memory_info,
        c"NVN has been replaced wholesale with a host null device, so the driver glue layer has nothing to do; pool figures from nv::InitializeGraphics, no driver statistics";
    c"_ZN2nv22DumpGraphicsMemoryInfoEv" => dump_memory_info,
        c"NVN has been replaced wholesale with a host null device, so the driver glue layer has nothing to do; the dump goes to the host log";
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

    static SDK: AtomicI32 = AtomicI32::new(0);

    pub(super) fn dm_sdk_major() -> c_int {
        SDK.load(Relaxed)
    }

    pub(super) unsafe extern "C" fn guest_sym(_: *const c_char) -> *mut c_void {
        null_mut()
    }

    #[test]
    fn the_memory_record_is_as_long_as_the_sdks() {
        const GUARD: u64 = 0xa5a5_a5a5_a5a5_a5a5;
        let check = |sdk, counters, size: u64| {
            SDK.store(sdk, Relaxed);
            let mut record = [GUARD; 10];
            // SAFETY: room for the longer one.
            unsafe { memory_info(record.as_mut_ptr().add(1)) };
            let mut wanted = [GUARD; 10];
            wanted[1..=counters].fill(0);
            (wanted[1], wanted[3]) = (size, size);
            assert_eq!(record, wanted, "SDK {sdk}");
        };
        for (sdk, counters) in [(3, 4), (10, 4), (11, 8), (20, 8), (22, 8), (0, 8)] {
            check(sdk, counters, 0);
            initialize(null_mut(), 4096);
            init_check();
            check(sdk, counters, 4096);
            finalize();
            check(sdk, counters, 0);
        }
    }

    #[test]
    fn an_allocator_without_a_movie_library_goes_nowhere() {
        // SAFETY: no callback is called.
        unsafe { set_allocator(None, None, None, null_mut()) };
    }
}
