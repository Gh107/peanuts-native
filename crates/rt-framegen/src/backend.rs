// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Frame generation backend selection and ZeroFG scheduling helpers ported from
// engine/gfx/vk_android/vka_fg_backend.h.

use core::ffi::{CStr, c_char};

pub const PN_FG_BACKEND_LSFG: i32 = 0;
pub const PN_FG_BACKEND_ZEROFG: i32 = 1;
/// LSFG 4, from the same `Lossless.dll` as LSFG 3.1 (`LSFG`).
pub const PN_FG_BACKEND_LSFG4: i32 = 2;
pub const PN_FG_NBACKENDS: usize = 3;

pub const PN_FG_ASK_AUTO: i32 = 0;
pub const PN_FG_ASK_LSFG: i32 = 1;
pub const PN_FG_ASK_ZEROFG: i32 = 2;
pub const PN_FG_ASK_UNKNOWN: i32 = 3;
pub const PN_FG_ASK_LSFG4: i32 = 4;

pub const PN_FG_ZFG_SLOTS: usize = 2;
pub const PN_FG_ZFG_GENS: usize = 3;
pub const PN_FG_ZFG_CONTEXTS: usize = PN_FG_ZFG_SLOTS * PN_FG_ZFG_GENS;
pub const PN_FG_ZFG_MAX_CONTEXTS: usize = 8;

const VK_API_VERSION_1_3: u32 = (1 << 22) | (3 << 12);
const VK_API_VERSION_1_4: u32 = (1 << 22) | (4 << 12);

/// Parses `DM_FG_BACKEND` bytes (`"auto"`, `"lsfg"`, `"zerofg"`, `"lsfg4"`; empty -> auto; else unknown).
pub fn backend_ask_bytes(raw: &[u8]) -> i32 {
    match raw {
        b"" | b"auto" => PN_FG_ASK_AUTO,
        b"lsfg" => PN_FG_ASK_LSFG,
        b"zerofg" => PN_FG_ASK_ZEROFG,
        b"lsfg4" => PN_FG_ASK_LSFG4,
        _ => PN_FG_ASK_UNKNOWN,
    }
}

/// Parses `DM_FG_BACKEND` (`None` or empty -> auto; `"auto"`, `"lsfg"`, `"zerofg"`; else unknown).
pub fn backend_ask(env: Option<&str>) -> i32 {
    match env {
        None => PN_FG_ASK_AUTO,
        Some(s) => backend_ask_bytes(s.as_bytes()),
    }
}

/// Returns the ordered list of backends to try and how many entries are valid.
///
/// An explicit backend request (`lsfg`, `zerofg` or `lsfg4`) never falls back to another backend.
/// `auto` and `unknown` try LSFG 3.1 first, then ZeroFG: LSFG 4 runs only for a player who chose it.
pub fn backend_order(ask: i32, built: &[bool; PN_FG_NBACKENDS]) -> ([i32; PN_FG_NBACKENDS], usize) {
    let wanted: &[i32] = match ask {
        PN_FG_ASK_LSFG => &[PN_FG_BACKEND_LSFG],
        PN_FG_ASK_ZEROFG => &[PN_FG_BACKEND_ZEROFG],
        PN_FG_ASK_LSFG4 => &[PN_FG_BACKEND_LSFG4],
        _ => &[PN_FG_BACKEND_LSFG, PN_FG_BACKEND_ZEROFG],
    };
    let mut order = [0i32; PN_FG_NBACKENDS];
    let mut n = 0usize;
    for &b in wanted.iter().filter(|&&b| built[b as usize]) {
        order[n] = b;
        n += 1;
    }
    (order, n)
}

/// Whether a backend that fails after it was picked gives way to the next one: only where the player named none.
#[unsafe(no_mangle)]
pub extern "C" fn pn_fg_backend_gives_way(ask: i32) -> bool {
    ask == PN_FG_ASK_AUTO || ask == PN_FG_ASK_UNKNOWN
}

/// Returns the canonical name for a backend id (`"lsfg"`, `"zerofg"`, `"lsfg4"`, or `"none"`).
pub const fn backend_name(backend: i32) -> &'static str {
    match backend {
        PN_FG_BACKEND_LSFG => "lsfg",
        PN_FG_BACKEND_ZEROFG => "zerofg",
        PN_FG_BACKEND_LSFG4 => "lsfg4",
        _ => "none",
    }
}

/// Returns the canonical name for a backend request value (`"lsfg"`, `"zerofg"`, `"lsfg4"`, or `"auto"`).
pub const fn ask_name(ask: i32) -> &'static str {
    match ask {
        PN_FG_ASK_LSFG => "lsfg",
        PN_FG_ASK_ZEROFG => "zerofg",
        PN_FG_ASK_LSFG4 => "lsfg4",
        _ => "auto",
    }
}

/// Computes the backend state once frame generation is turned off:
/// a failure (`< 0`) resets to `0` so the next enable retries; a ready backend stays loaded.
pub const fn state_when_off(state: i32) -> i32 {
    if state < 0 { 0 } else { state }
}

/// Returns `true` when a live backend choice differs from the current one and should trigger a reload.
///
/// Negative values or `PN_FG_ASK_UNKNOWN` never switch.
pub const fn backend_switch(live: i32, cur: i32) -> bool {
    if live < 0 || live == PN_FG_ASK_UNKNOWN || cur < 0 {
        return false;
    }
    live != cur
}

/// Returns the distinct ZeroFG frame context index for `(slot, gen_idx)`.
pub const fn zfg_context(slot: u32, gen_idx: usize) -> u32 {
    slot.wrapping_mul(PN_FG_ZFG_GENS as u32)
        .wrapping_add(gen_idx as u32)
}

/// Returns the interpolation phase `(gen_idx + 1) / (gen_count + 1)` between two game frames.
pub const fn zfg_phase(gen_idx: usize, gen_count: usize) -> f32 {
    gen_idx.wrapping_add(1) as f32 / gen_count.wrapping_add(1) as f32
}

/// Returns the ZeroFG ring image slot (`count & 1`) for game frame `count`.
pub const fn zfg_ring(count: u64) -> u32 {
    (count & 1) as u32
}

/// Returns the ZeroFG frame sequence (`count + 1`), strictly increasing and non-zero for normal counts.
pub const fn zfg_sequence(count: u64) -> u64 {
    count.wrapping_add(1)
}

/// Returns the effective Vulkan API version checked against ZeroFG's 1.3 floor:
/// the lower of the instance version clamped to `{1.3, 1.4}` and the physical device version.
pub const fn effective_api(instance_version: u32, device_version: u32) -> u32 {
    let app = if instance_version >= VK_API_VERSION_1_4 {
        VK_API_VERSION_1_4
    } else {
        VK_API_VERSION_1_3
    };
    if app < device_version {
        app
    } else {
        device_version
    }
}

/// Parses `DM_FG_BACKEND` (`"lsfg"`, `"zerofg"`, `"lsfg4"`, or `"auto"`; null/empty -> auto; else unknown).
///
/// # Safety
/// `env` must be null or point to a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_fg_backend_ask(env: *const c_char) -> i32 {
    if env.is_null() {
        return PN_FG_ASK_AUTO;
    }
    // SAFETY: Caller guarantees `env` points to a valid NUL-terminated C string when non-null.
    let bytes = unsafe { CStr::from_ptr(env) }.to_bytes();
    backend_ask_bytes(bytes)
}

/// Computes the ordered list of backends to try into `order[0..PN_FG_NBACKENDS]`.
///
/// Returns how many backends were written (`0` if none are available or either pointer is null).
///
/// # Safety
/// When non-null, `built` must point to at least `PN_FG_NBACKENDS` readable `int32_t` values and
/// `order` must point to at least `PN_FG_NBACKENDS` writable `int32_t` values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_fg_backend_order(ask: i32, built: *const i32, order: *mut i32) -> i32 {
    if built.is_null() || order.is_null() {
        return 0;
    }
    // SAFETY: Caller guarantees `built` has `PN_FG_NBACKENDS` readable elements.
    // Copy flags before writing `order` so aliased buffers remain well-defined.
    let built_flags = unsafe { [*built != 0, *built.add(1) != 0, *built.add(2) != 0] };
    let (out, n) = backend_order(ask, &built_flags);
    for (i, &val) in out.iter().take(n).enumerate() {
        // SAFETY: Caller guarantees `order` has `PN_FG_NBACKENDS` writable elements and `n <= PN_FG_NBACKENDS`.
        unsafe { *order.add(i) = val };
    }
    n as i32
}

/// Returns the NUL-terminated name for a backend id (`"lsfg"`, `"zerofg"`, `"lsfg4"`, or `"none"`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_fg_backend_name(backend: i32) -> *const c_char {
    match backend {
        PN_FG_BACKEND_LSFG => c"lsfg".as_ptr(),
        PN_FG_BACKEND_ZEROFG => c"zerofg".as_ptr(),
        PN_FG_BACKEND_LSFG4 => c"lsfg4".as_ptr(),
        _ => c"none".as_ptr(),
    }
}

/// Returns the NUL-terminated name for a backend request value (`"lsfg"`, `"zerofg"`, `"lsfg4"`, or `"auto"`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_fg_backend_ask_name(ask: i32) -> *const c_char {
    match ask {
        PN_FG_ASK_LSFG => c"lsfg".as_ptr(),
        PN_FG_ASK_ZEROFG => c"zerofg".as_ptr(),
        PN_FG_ASK_LSFG4 => c"lsfg4".as_ptr(),
        _ => c"auto".as_ptr(),
    }
}

/// Computes the backend state once frame generation is turned off.
#[unsafe(no_mangle)]
pub extern "C" fn pn_fg_backend_state_when_off(state: i32) -> i32 {
    state_when_off(state)
}

/// Returns `1` when a live backend choice differs from the current one and should reload, else `0`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_fg_backend_switch(live: i32, cur: i32) -> i32 {
    i32::from(backend_switch(live, cur))
}

/// Returns the ZeroFG frame context index for `(slot, gen_idx)`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_fg_backend_zfg_context(slot: u32, gen_idx: usize) -> u32 {
    zfg_context(slot, gen_idx)
}

/// Returns the ZeroFG interpolation phase `(gen_idx + 1) / (gen_count + 1)`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_fg_backend_zfg_phase(gen_idx: usize, gen_count: usize) -> f32 {
    zfg_phase(gen_idx, gen_count)
}

/// Returns the ZeroFG ring image slot (`count & 1`) for game frame `count`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_fg_backend_zfg_ring(count: u64) -> u32 {
    zfg_ring(count)
}

/// Returns the ZeroFG frame sequence (`count + 1`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_fg_backend_zfg_sequence(count: u64) -> u64 {
    zfg_sequence(count)
}

/// Returns the effective Vulkan API version for ZeroFG's 1.3 floor check.
#[unsafe(no_mangle)]
pub extern "C" fn pn_fg_backend_effective_api(instance_version: u32, device_version: u32) -> u32 {
    effective_api(instance_version, device_version)
}
