// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The map limit (`hle_svc.c` SetHeapSize, MapPhysicalMemory, GetInfo): a map that would take the process past the
//! application pool fails with ResultLimitReached, as on Horizon, so an SDK that keeps freed pages mapped gives them back
//! (Pokémon Legends: Z-A's startup probe).
//!
//! Which pool: a profile's `app_pool` below the Switch's own 3285 MiB was chosen for address room (a 1 GB pool keeps
//! StandardAllocator's region and Unity's own regions inside the 4.375 GB alias region of the 5 GB block), not because
//! the game uses less: Unity 2022 maps past such a pool (Cult of the Lamb and Castlevania: Belmont's Curse up to 1.76 GB
//! against 1 GB), and with the limit at that pool its allocator crashed on the refused map. So the profile's pool is what
//! the game is told (GetInfo's totals, which size StandardAllocator), and the limit is the pool the console enforces: the
//! larger of the profile's and the Switch's. The game can map no more than on the console, and a probe sized from the
//! reported total still finds the limit. iOS keeps the profile's pool (a phone with less memory to spare and a block of
//! about 6 GB). Profiles at the Switch's pool see no change.

use std::ffi::{CStr, c_char};

/// The application pool of a 4 GB Switch (3285 MiB), game.py's `app_pool` default.
pub const PN_MEM_SWITCH_APP_POOL: u64 = 0xCD50_0000;

/// The stack region Horizon gives a process with a 39-bit address space.
const SWITCH_STACK: u64 = 2 << 30;
/// The profiles' usual `mem_stack`; a smaller one is meant so.
const PROFILE_STACK: u64 = 256 << 20;

/// The size of the guest's stack region: the profile's `mem_stack`, or the Switch's 2 GB where that is larger. The SDK puts
/// each new thread's stack at a random place, tries 512 of them and aborts when none is free
/// (`StackGuardManager::MapAtRandomAddress`): with 256 MB, a game with a few 8 MB workers stopped on a loading screen, or in
/// one boot of five. Only address space grows. iOS, where that is short, keeps the profile's.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_stack_region(profile: u64, ios: bool) -> u64 {
    if ios || profile < PROFILE_STACK {
        profile
    } else {
        profile.max(SWITCH_STACK)
    }
}

/// The pool the limit counts against.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnMapLimitMode {
    /// No limit.
    Off = 0,
    /// The profile's `app_pool` (the limit before 0.1.11).
    Profile = 1,
    /// The larger of the profile's `app_pool` and the Switch's.
    Switch = 2,
}

/// What decided the mode.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnMapLimitFrom {
    Host = 0,
    Profile = 1,
    Env = 2,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnMapLimit {
    /// The pool in bytes; with the limit off the profile's, which [`pn_mem_map_limit_lift`] still uses.
    pub pool: u64,
    pub mode: PnMapLimitMode,
    pub from: PnMapLimitFrom,
}

/// The run's map limit. `profile_on`: the profile's `mem_map_limit`. `env`: `DM_MEM_MAP_LIMIT` (0, 1 or 2; null or
/// anything else is not set), which wins for one run. `ios`: the platform keeps the profile's pool.
///
/// # Safety
/// `env` must be null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_map_limit(
    profile_on: bool,
    env: *const c_char,
    ios: bool,
    app_pool: u64,
    switch_pool: u64,
) -> PnMapLimit {
    // SAFETY: the caller passes null or a C string.
    let env = (!env.is_null()).then(|| unsafe { CStr::from_ptr(env) }.to_bytes());
    let (mode, from) = match env {
        Some(b"0") => (PnMapLimitMode::Off, PnMapLimitFrom::Env),
        Some(b"1") => (PnMapLimitMode::Profile, PnMapLimitFrom::Env),
        Some(b"2") => (PnMapLimitMode::Switch, PnMapLimitFrom::Env),
        _ if !profile_on => (PnMapLimitMode::Off, PnMapLimitFrom::Profile),
        _ if ios => (PnMapLimitMode::Profile, PnMapLimitFrom::Host),
        _ => (PnMapLimitMode::Switch, PnMapLimitFrom::Host),
    };
    let pool = match mode {
        PnMapLimitMode::Switch => app_pool.max(switch_pool),
        _ => app_pool,
    };
    PnMapLimit { pool, mode, from }
}

/// The total GetInfo reports after a memory read: `reported` so far, `used` the used memory this read reports,
/// `app_pool` the profile's, `limit_pool` the limit's. A reported total below the profile's pool (`DM_APP_POOL_MB`) is
/// lifted to it when used memory comes within `margin` of the total: a game that sizes its heap as total - used (Pokémon
/// Brilliant Diamond, Fire Emblem Engage, Super Mario RPG, Chained Echoes) and SetHeapSize, which still refuses past the
/// profile's pool, see the pool they always saw. Only used memory strictly past the profile's pool, which only the larger
/// limit allows (Unity 2022's alias maps), lifts the total to the limit's pool.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_map_limit_lift(
    reported: u64,
    used: u64,
    margin: u64,
    app_pool: u64,
    limit_pool: u64,
) -> u64 {
    if used > app_pool {
        reported.max(app_pool).max(limit_pool)
    } else if used.wrapping_add(margin) > reported {
        reported.max(app_pool)
    } else {
        reported
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    const MB: u64 = 1 << 20;
    const SWITCH: u64 = PN_MEM_SWITCH_APP_POOL;

    #[test]
    fn a_stack_region_as_large_as_the_switchs() {
        assert_eq!(pn_mem_stack_region(0x1000_0000, false), 0x8000_0000);
        assert_eq!(pn_mem_stack_region(0x2800_0000, false), 0x8000_0000);
        assert_eq!(pn_mem_stack_region(0xC000_0000, false), 0xC000_0000);
        assert_eq!(pn_mem_stack_region(0x1000_0000, true), 0x1000_0000);
        assert_eq!(pn_mem_stack_region(0x140_0000, false), 0x140_0000);
    }

    #[test]
    fn who_decides_the_pool() {
        use {PnMapLimitFrom as From, PnMapLimitMode as Mode};
        let check = |profile_on, env: Option<&CStr>, ios, app_pool, mode, from, pool| {
            let v = env.map_or(std::ptr::null(), CStr::as_ptr);
            // SAFETY: null or a C string.
            let limit = unsafe { pn_mem_map_limit(profile_on, v, ios, app_pool, SWITCH) };
            assert_eq!(
                limit,
                PnMapLimit { pool, mode, from },
                "{env:?} {profile_on} {ios}"
            );
        };
        // The default: the larger of the profile's pool and the Switch's.
        check(true, None, false, GB, Mode::Switch, From::Host, SWITCH);
        check(true, None, false, SWITCH, Mode::Switch, From::Host, SWITCH);
        let larger = 0xE000_0000;
        check(true, None, false, larger, Mode::Switch, From::Host, larger);
        // iOS keeps the profile's pool.
        check(true, None, true, GB, Mode::Profile, From::Host, GB);
        // The profile's mem_map_limit off.
        check(false, None, false, GB, Mode::Off, From::Profile, GB);
        check(false, Some(c""), false, GB, Mode::Off, From::Profile, GB);
        check(false, Some(c"x"), false, GB, Mode::Off, From::Profile, GB);
        // DM_MEM_MAP_LIMIT wins over both, for one run.
        check(
            false,
            Some(c"2"),
            false,
            GB,
            Mode::Switch,
            From::Env,
            SWITCH,
        );
        check(true, Some(c"2"), true, GB, Mode::Switch, From::Env, SWITCH);
        check(true, Some(c"1"), false, GB, Mode::Profile, From::Env, GB);
        check(true, Some(c"0"), false, GB, Mode::Off, From::Env, GB);
        // Not a mode: not set.
        check(
            true,
            Some(c"3"),
            false,
            GB,
            Mode::Switch,
            From::Host,
            SWITCH,
        );
        check(
            true,
            Some(c"22"),
            false,
            GB,
            Mode::Switch,
            From::Host,
            SWITCH,
        );
    }

    #[test]
    fn the_reported_total_is_lifted_only_as_far_as_used() {
        let lift = |reported, used, app_pool, limit_pool| {
            pn_mem_map_limit_lift(reported, used, 64 * MB, app_pool, limit_pool)
        };
        // SetHeapSize to total - used: still the profile's pool, also within the margin of it.
        assert_eq!(lift(GB, GB, GB, SWITCH), GB);
        assert_eq!(lift(GB, GB - 32 * MB, GB, SWITCH), GB);
        // Past it, which only the larger limit allows.
        assert_eq!(lift(GB, GB + 4096, GB, SWITCH), SWITCH);
        assert_eq!(lift(GB / 2, GB + 4096, GB, SWITCH), SWITCH);
        // A lower reported total (DM_APP_POOL_MB): lifted to the profile's pool near it, else left alone.
        assert_eq!(lift(GB / 2, GB / 2 - 32 * MB, GB, SWITCH), GB);
        assert_eq!(lift(GB / 2, GB / 4, GB, SWITCH), GB / 2);
        // A profile at the Switch's pool, and the limit off or at the profile's pool.
        assert_eq!(lift(SWITCH / 2, SWITCH - MB, SWITCH, SWITCH), SWITCH);
        assert_eq!(lift(SWITCH, SWITCH + MB, SWITCH, SWITCH), SWITCH);
        assert_eq!(lift(GB / 2, GB / 2, GB, GB), GB);
        assert_eq!(lift(GB, 2 * GB, GB, GB), GB);
    }
}
