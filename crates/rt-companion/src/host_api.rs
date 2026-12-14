// Peanuts Native — Core Host API v1 Table
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors

use core::ffi::{c_char, c_void, CStr};
use core::mem::size_of;
use core::ptr::null_mut;

/// ABI version 1 for [`PnCoreHostApi`] and [`crate::PnRuntimeExtension`].
pub const PN_CORE_HOST_API_VERSION_1: u32 = 1;

/// Versioned host capability table exposed by the Horizon/Vulkan host to `rt-companion`
/// and modular native runtime extensions (`PnRuntimeExtension`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnCoreHostApi {
    /// Must equal [`PN_CORE_HOST_API_VERSION_1`].
    pub api_version: u32,
    /// Must equal `sizeof(PnCoreHostApi)` (at least the v1 layout size).
    pub struct_size: u32,
    /// Opaque host context pointer passed back to every host callback.
    pub ctx: *mut c_void,
    /// Copies `len` guest bytes at `addr` into `out_buf`. Returns non-zero (`1`) on success, `0` on fault/unmapped.
    pub mem_read: Option<
        unsafe extern "C" fn(ctx: *mut c_void, addr: u64, out_buf: *mut u8, len: usize) -> i32,
    >,
    /// Writes `len` bytes from `data` to guest `addr`. Returns non-zero (`1`) on success, `0` on failure.
    pub mem_write: Option<
        unsafe extern "C" fn(ctx: *mut c_void, addr: u64, data: *const u8, len: usize) -> i32,
    >,
    /// Emits a structured diagnostic line (`level`: 0=trace .. 5=critical).
    pub log_line: Option<
        unsafe extern "C" fn(ctx: *mut c_void, level: i32, tag: *const c_char, msg: *const c_char),
    >,
    /// Returns the total number of presented game frames.
    pub frame_count: Option<unsafe extern "C" fn(ctx: *mut c_void) -> u64>,
    /// Returns battery percentage (`0..=100`), or `-1` if unavailable; writes `0`/`1` into `out_charging` when non-null.
    pub battery_pct: Option<unsafe extern "C" fn(ctx: *mut c_void, out_charging: *mut i32) -> i32>,
    /// Returns `1` if `rel_path` exists in the active RomFS / layered mod VFS, `0` otherwise.
    pub romfs_exists: Option<unsafe extern "C" fn(ctx: *mut c_void, rel_path: *const c_char) -> i32>,
}

// SAFETY: Host callback functions and context pointers registered into PnCoreHostApi
// are contractually thread-safe and live for the lifetime of the active companion session.
unsafe impl Send for PnCoreHostApi {}
// SAFETY: Shared read-only snapshots of PnCoreHostApi are safe to dispatch across threads.
unsafe impl Sync for PnCoreHostApi {}

impl Default for PnCoreHostApi {
    fn default() -> Self {
        Self::v1_empty()
    }
}

impl PnCoreHostApi {
    /// Constructs a zero-callback v1 [`PnCoreHostApi`] descriptor ready for host binding.
    pub const fn v1_empty() -> Self {
        Self {
            api_version: PN_CORE_HOST_API_VERSION_1,
            struct_size: size_of::<Self>() as u32,
            ctx: null_mut(),
            mem_read: None,
            mem_write: None,
            log_line: None,
            frame_count: None,
            battery_pct: None,
            romfs_exists: None,
        }
    }

    /// Returns `true` when `api_version` and `struct_size` match v1 ABI expectations.
    pub const fn is_valid(&self) -> bool {
        self.api_version == PN_CORE_HOST_API_VERSION_1
            && self.struct_size >= size_of::<Self>() as u32
    }

    /// Reads guest memory into `buf` via `mem_read`, returning `false` when unbound or on read failure.
    pub fn read_bytes(&self, addr: u64, buf: &mut [u8]) -> bool {
        if buf.is_empty() {
            return true;
        }
        let Some(read_fn) = self.mem_read else {
            return false;
        };
        // SAFETY: `buf` is valid writable memory of `buf.len()` bytes for the duration of the call.
        unsafe { read_fn(self.ctx, addr, buf.as_mut_ptr(), buf.len()) != 0 }
    }

    /// Writes `data` to guest memory via `mem_write`, returning `false` when unbound or on write failure.
    pub fn write_bytes(&self, addr: u64, data: &[u8]) -> bool {
        if data.is_empty() {
            return true;
        }
        let Some(write_fn) = self.mem_write else {
            return false;
        };
        // SAFETY: `data` is valid readable memory of `data.len()` bytes for the duration of the call.
        unsafe { write_fn(self.ctx, addr, data.as_ptr(), data.len()) != 0 }
    }

    /// Emits a log line through `log_line` if bound.
    pub fn log(&self, level: i32, tag: &CStr, msg: &CStr) {
        if let Some(log_fn) = self.log_line {
            // SAFETY: `tag` and `msg` are valid NUL-terminated C strings.
            unsafe { log_fn(self.ctx, level, tag.as_ptr(), msg.as_ptr()) };
        }
    }

    /// Queries the host presented frame count, returning `0` if unbound.
    pub fn frames(&self) -> u64 {
        let Some(frame_fn) = self.frame_count else {
            return 0;
        };
        // SAFETY: Host context and function pointer follow PnCoreHostApi contract.
        unsafe { frame_fn(self.ctx) }
    }

    /// Queries `(battery_pct, is_charging)` from the host, returning `(-1, false)` if unbound.
    pub fn battery(&self) -> (i32, bool) {
        let Some(bat_fn) = self.battery_pct else {
            return (-1, false);
        };
        let mut charging: i32 = 0;
        // SAFETY: `charging` is a valid aligned `i32` on the stack.
        let pct = unsafe { bat_fn(self.ctx, &mut charging) };
        if !(0..=100).contains(&pct) {
            (-1, false)
        } else {
            (pct, charging != 0)
        }
    }

    /// Checks whether `rel_path` exists in the host RomFS, returning `false` if unbound.
    pub fn has_romfs_path(&self, rel_path: &CStr) -> bool {
        let Some(exists_fn) = self.romfs_exists else {
            return false;
        };
        // SAFETY: `rel_path` is a valid NUL-terminated C string.
        unsafe { exists_fn(self.ctx, rel_path.as_ptr()) != 0 }
    }
}

/// Returns a clean v1 [`PnCoreHostApi`] struct with `api_version = 1` and `struct_size` populated.
#[unsafe(no_mangle)]
pub extern "C" fn pn_core_host_api_v1() -> PnCoreHostApi {
    PnCoreHostApi::v1_empty()
}

/// Validates a [`PnCoreHostApi`] pointer for non-nullness, v1 version, and sufficient struct size.
///
/// # Safety
/// `api` must either be null or point to a readable, aligned [`PnCoreHostApi`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_core_host_api_validate(api: *const PnCoreHostApi) -> bool {
    if api.is_null() {
        return false;
    }
    // SAFETY: Caller guarantees `api` points to a valid `PnCoreHostApi`.
    let table = unsafe { &*api };
    table.is_valid()
}
