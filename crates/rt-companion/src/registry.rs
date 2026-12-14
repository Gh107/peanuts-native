// Peanuts Native — Zero-Idle RuntimeExtension Registry
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors

use core::ffi::{c_char, c_void, CStr};
use core::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;

use crate::host_api::{PnCoreHostApi, PN_CORE_HOST_API_VERSION_1};

/// Maximum number of simultaneous modular extensions registered in `rt-companion`.
pub const PN_COMPANION_MAX_EXTENSIONS: usize = 32;

/// Maximum byte length (excluding NUL) of an extension's name.
pub const PN_EXT_NAME_MAX: usize = 64;

/// Status codes returned by the `pn_companion_*` C ABI functions.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnCompanionStatus {
    Ok = 0,
    InvalidArg = -1,
    InvalidVersion = -2,
    InvalidName = -3,
    DuplicateExtension = -4,
    RegistryFull = -5,
    InitFailed = -6,
}

/// Modular runtime extension descriptor registered against [`PnCoreHostApi`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnRuntimeExtension {
    /// Must be `>= sizeof(PnRuntimeExtension)`.
    pub struct_size: u32,
    /// Must equal [`PN_CORE_HOST_API_VERSION_1`].
    pub api_version: u32,
    /// NUL-terminated ASCII identifier (e.g. `"companion"`, `"mk8_cups"`).
    pub name: *const c_char,
    /// Whether this extension is enabled; disabled extensions consume zero tick cycles.
    pub enabled: bool,
    /// Opaque extension state pointer forwarded to callbacks.
    pub user_data: *mut c_void,
    /// Optional init hook invoked once when host API + extension are both enabled. Return `0` on success.
    pub on_init: Option<
        unsafe extern "C" fn(user_data: *mut c_void, host: *const PnCoreHostApi) -> i32,
    >,
    /// Optional per-frame tick hook invoked only when `pn_companion_is_active() != 0`.
    pub on_tick: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            host: *const PnCoreHostApi,
            frame_number: u64,
        ),
    >,
    /// Optional named anchor hit hook for `.pnk` `anchors.toml` bindings.
    pub on_anchor_hit: Option<
        unsafe extern "C" fn(user_data: *mut c_void, anchor_name: *const c_char, addr: u64),
    >,
    /// Optional shutdown hook invoked by `pn_companion_reset`.
    pub on_shutdown: Option<unsafe extern "C" fn(user_data: *mut c_void)>,
}

// SAFETY: Registered extensions follow the Core v2 Send + Sync RuntimeExtension contract.
unsafe impl Send for PnRuntimeExtension {}
// SAFETY: Extension descriptor pointers/callbacks are safe to dispatch across threads.
unsafe impl Sync for PnRuntimeExtension {}

#[derive(Clone, Copy)]
struct RegisteredEntry {
    name_buf: [u8; PN_EXT_NAME_MAX],
    name_len: u8,
    enabled: bool,
    initialized: bool,
    user_data: *mut c_void,
    on_init: Option<
        unsafe extern "C" fn(user_data: *mut c_void, host: *const PnCoreHostApi) -> i32,
    >,
    on_tick: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            host: *const PnCoreHostApi,
            frame_number: u64,
        ),
    >,
    on_shutdown: Option<unsafe extern "C" fn(user_data: *mut c_void)>,
}

// SAFETY: RegisteredEntry stores Send + Sync callback descriptors from PnRuntimeExtension.
unsafe impl Send for RegisteredEntry {}
// SAFETY: RegisteredEntry is accessed under Mutex protection.
unsafe impl Sync for RegisteredEntry {}

impl RegisteredEntry {
    const fn empty() -> Self {
        Self {
            name_buf: [0u8; PN_EXT_NAME_MAX],
            name_len: 0,
            enabled: false,
            initialized: false,
            user_data: core::ptr::null_mut(),
            on_init: None,
            on_tick: None,
            on_shutdown: None,
        }
    }

    fn name_bytes(&self) -> &[u8] {
        &self.name_buf[..self.name_len as usize]
    }
}

struct RegistryInner {
    host_initialized: bool,
    companion_enabled: bool,
    host_api: PnCoreHostApi,
    entries: [RegisteredEntry; PN_COMPANION_MAX_EXTENSIONS],
    count: usize,
}

impl RegistryInner {
    const fn new() -> Self {
        Self {
            host_initialized: false,
            companion_enabled: false,
            host_api: PnCoreHostApi::v1_empty(),
            entries: [RegisteredEntry::empty(); PN_COMPANION_MAX_EXTENSIONS],
            count: 0,
        }
    }

    fn active_entry_count(&self) -> usize {
        self.entries[..self.count]
            .iter()
            .filter(|e| e.enabled)
            .count()
    }

    fn is_active(&self) -> bool {
        self.host_initialized && self.companion_enabled && self.active_entry_count() > 0
    }
}

/// Isolated, lock-free-fast-path extension registry for [`PnCoreHostApi`] and [`PnRuntimeExtension`].
pub struct CompanionRegistry {
    active_fast: AtomicBool,
    count_fast: AtomicU32,
    inner: Mutex<RegistryInner>,
}

impl Default for CompanionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl CompanionRegistry {
    /// Creates an empty, inactive registry with zero idle overhead.
    pub const fn new() -> Self {
        Self {
            active_fast: AtomicBool::new(false),
            count_fast: AtomicU32::new(0),
            inner: Mutex::new(RegistryInner::new()),
        }
    }

    /// Lock-free check: returns `true` iff host is initialized, enabled, and >= 1 extension is active.
    #[inline]
    pub fn is_active(&self) -> bool {
        self.active_fast.load(Ordering::Acquire)
    }

    /// Lock-free count of registered extensions.
    #[inline]
    pub fn extension_count(&self) -> u32 {
        self.count_fast.load(Ordering::Acquire)
    }

    /// Binds `host_api` and sets whether companion/extension dispatch is enabled.
    ///
    /// # Safety
    /// Any callbacks inside `host_api` and any previously registered extensions must remain valid.
    pub unsafe fn init(&self, host_api: PnCoreHostApi, enabled: bool) -> PnCompanionStatus {
        if !host_api.is_valid() {
            return PnCompanionStatus::InvalidVersion;
        }

        let mut pending_inits: [(
            usize,
            *mut c_void,
            unsafe extern "C" fn(*mut c_void, *const PnCoreHostApi) -> i32,
        ); PN_COMPANION_MAX_EXTENSIONS] =
            [(0, core::ptr::null_mut(), dummy_init); PN_COMPANION_MAX_EXTENSIONS];
        let mut pending_len = 0usize;

        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.host_api = host_api;
            guard.host_initialized = true;
            guard.companion_enabled = enabled;
            if enabled {
                for i in 0..guard.count {
                    let entry = &mut guard.entries[i];
                    if entry.enabled && !entry.initialized {
                        if let Some(init_fn) = entry.on_init {
                            pending_inits[pending_len] = (i, entry.user_data, init_fn);
                            pending_len += 1;
                        } else {
                            entry.initialized = true;
                        }
                    }
                }
            }
            self.sync_fast_flags(&guard);
        }

        if enabled && pending_len > 0 {
            let mut any_failed = false;
            let mut results = [0i32; PN_COMPANION_MAX_EXTENSIONS];
            for k in 0..pending_len {
                let (_, ud, init_fn) = pending_inits[k];
                // SAFETY: Caller guarantees extension `on_init` and `host_api` satisfy ABI contracts.
                results[k] = unsafe { init_fn(ud, &host_api) };
                if results[k] != 0 {
                    any_failed = true;
                }
            }
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            for k in 0..pending_len {
                let idx = pending_inits[k].0;
                if idx < guard.count {
                    if results[k] == 0 {
                        guard.entries[idx].initialized = true;
                    } else {
                        guard.entries[idx].enabled = false;
                        guard.entries[idx].initialized = false;
                    }
                }
            }
            self.sync_fast_flags(&guard);
            if any_failed {
                return PnCompanionStatus::InitFailed;
            }
        }

        PnCompanionStatus::Ok
    }

    /// Registers a [`PnRuntimeExtension`] descriptor.
    ///
    /// # Safety
    /// `ext` must point to a valid [`PnRuntimeExtension`] whose `name` is a NUL-terminated C string.
    pub unsafe fn register_extension(&self, ext: &PnRuntimeExtension) -> PnCompanionStatus {
        if ext.struct_size < size_of::<PnRuntimeExtension>() as u32 {
            return PnCompanionStatus::InvalidArg;
        }
        if ext.api_version != PN_CORE_HOST_API_VERSION_1 {
            return PnCompanionStatus::InvalidVersion;
        }
        let Some((name_buf, name_len)) = parse_ext_name(ext.name) else {
            return PnCompanionStatus::InvalidName;
        };

        let init_snapshot: Option<(
            PnCoreHostApi,
            unsafe extern "C" fn(*mut c_void, *const PnCoreHostApi) -> i32,
        )> = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.count >= PN_COMPANION_MAX_EXTENSIONS {
                return PnCompanionStatus::RegistryFull;
            }
            let name_slice = &name_buf[..name_len as usize];
            if guard.entries[..guard.count]
                .iter()
                .any(|e| e.name_bytes() == name_slice)
            {
                return PnCompanionStatus::DuplicateExtension;
            }
            if guard.host_initialized && guard.companion_enabled && ext.enabled {
                ext.on_init.map(|f| (guard.host_api, f))
            } else {
                None
            }
        };

        let initialized_now = if let Some((host_api, init_fn)) = init_snapshot {
            // SAFETY: Caller guarantees `ext.on_init` and `ext.user_data` are valid.
            if unsafe { init_fn(ext.user_data, &host_api) } != 0 {
                return PnCompanionStatus::InitFailed;
            }
            true
        } else {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.host_initialized && guard.companion_enabled && ext.enabled && ext.on_init.is_none()
        };

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.count >= PN_COMPANION_MAX_EXTENSIONS {
            return PnCompanionStatus::RegistryFull;
        }
        let name_slice = &name_buf[..name_len as usize];
        if guard.entries[..guard.count]
            .iter()
            .any(|e| e.name_bytes() == name_slice)
        {
            return PnCompanionStatus::DuplicateExtension;
        }

        let idx = guard.count;
        guard.entries[idx] = RegisteredEntry {
            name_buf,
            name_len,
            enabled: ext.enabled,
            initialized: initialized_now,
            user_data: ext.user_data,
            on_init: ext.on_init,
            on_tick: ext.on_tick,
            on_shutdown: ext.on_shutdown,
        };
        guard.count += 1;
        self.sync_fast_flags(&guard);
        PnCompanionStatus::Ok
    }

    /// Zero-idle tick dispatch: returns `0` immediately via one atomic load when inactive.
    /// When active, invokes `on_tick` on each enabled extension and returns the number invoked.
    #[inline]
    pub fn tick_zero_idle(&self, frame_number: u64) -> u32 {
        if !self.active_fast.load(Ordering::Acquire) {
            return 0;
        }
        self.tick_active_slow(frame_number)
    }

    #[cold]
    fn tick_active_slow(&self, frame_number: u64) -> u32 {
        let mut callbacks: [(
            *mut c_void,
            unsafe extern "C" fn(*mut c_void, *const PnCoreHostApi, u64),
        ); PN_COMPANION_MAX_EXTENSIONS] =
            [(core::ptr::null_mut(), dummy_tick); PN_COMPANION_MAX_EXTENSIONS];
        let mut cb_count = 0usize;
        let host_api: PnCoreHostApi;

        {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.is_active() {
                return 0;
            }
            host_api = guard.host_api;
            for entry in &guard.entries[..guard.count] {
                if entry.enabled {
                    if let Some(tick_fn) = entry.on_tick {
                        callbacks[cb_count] = (entry.user_data, tick_fn);
                        cb_count += 1;
                    }
                }
            }
        }

        for &(ud, tick_fn) in &callbacks[..cb_count] {
            // SAFETY: Registered extensions guarantee `on_tick` and `user_data` remain valid until `reset`.
            unsafe { tick_fn(ud, &host_api, frame_number) };
        }
        cb_count as u32
    }

    /// Shuts down all initialized extensions, clears the registry, and restores zero-idle state.
    pub fn reset(&self) {
        let mut shutdowns: [(*mut c_void, unsafe extern "C" fn(*mut c_void));
            PN_COMPANION_MAX_EXTENSIONS] =
            [(core::ptr::null_mut(), dummy_shutdown); PN_COMPANION_MAX_EXTENSIONS];
        let mut shutdown_count = 0usize;

        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            self.active_fast.store(false, Ordering::Release);
            self.count_fast.store(0, Ordering::Release);
            for entry in &guard.entries[..guard.count] {
                if entry.initialized {
                    if let Some(sd) = entry.on_shutdown {
                        shutdowns[shutdown_count] = (entry.user_data, sd);
                        shutdown_count += 1;
                    }
                }
            }
            *guard = RegistryInner::new();
        }

        for &(ud, sd_fn) in &shutdowns[..shutdown_count] {
            // SAFETY: Shutdown callback and user_data were registered for cleanup on reset.
            unsafe { sd_fn(ud) };
        }
    }

    #[inline]
    fn sync_fast_flags(&self, guard: &RegistryInner) {
        self.count_fast.store(guard.count as u32, Ordering::Release);
        self.active_fast
            .store(guard.is_active(), Ordering::Release);
    }
}

unsafe extern "C" fn dummy_init(_ud: *mut c_void, _host: *const PnCoreHostApi) -> i32 {
    0
}

unsafe extern "C" fn dummy_tick(_ud: *mut c_void, _host: *const PnCoreHostApi, _frame: u64) {}

unsafe extern "C" fn dummy_shutdown(_ud: *mut c_void) {}

fn parse_ext_name(ptr: *const c_char) -> Option<([u8; PN_EXT_NAME_MAX], u8)> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Caller guarantees `ptr` is a valid NUL-terminated C string.
    let bytes = unsafe { CStr::from_ptr(ptr) }.to_bytes();
    if bytes.is_empty() || bytes.len() > PN_EXT_NAME_MAX {
        return None;
    }
    if !bytes
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
    {
        return None;
    }
    let mut buf = [0u8; PN_EXT_NAME_MAX];
    buf[..bytes.len()].copy_from_slice(bytes);
    Some((buf, bytes.len() as u8))
}

static GLOBAL_COMPANION: CompanionRegistry = CompanionRegistry::new();

/// Initializes the global companion registry with `host` and `enabled`.
/// When `enabled` is `false` and `host` is null, resets to an inactive zero-idle state cleanly.
///
/// # Safety
/// If `host` is non-null, it must point to a valid [`PnCoreHostApi`] whose callbacks remain valid until [`pn_companion_reset`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_companion_init(host: *const PnCoreHostApi, enabled: bool) -> i32 {
    let api = if host.is_null() {
        if enabled {
            return PnCompanionStatus::InvalidArg as i32;
        }
        PnCoreHostApi::v1_empty()
    } else {
        // SAFETY: Caller guarantees `host` is valid and aligned.
        unsafe { *host }
    };
    // SAFETY: Caller upholds callback lifetime contract.
    unsafe { GLOBAL_COMPANION.init(api, enabled) as i32 }
}

/// Resets the global companion registry, shutting down active extensions and returning to zero idle cost.
#[unsafe(no_mangle)]
pub extern "C" fn pn_companion_reset() {
    GLOBAL_COMPANION.reset();
}

/// Registers a [`PnRuntimeExtension`] descriptor with the global companion registry.
///
/// # Safety
/// `ext` must be non-null and point to a valid [`PnRuntimeExtension`] whose `name` is a NUL-terminated ASCII identifier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_companion_register_extension(ext: *const PnRuntimeExtension) -> i32 {
    if ext.is_null() {
        return PnCompanionStatus::InvalidArg as i32;
    }
    // SAFETY: Caller guarantees `ext` is readable and valid for the duration of registration.
    unsafe { GLOBAL_COMPANION.register_extension(&*ext) as i32 }
}

/// Returns the number of registered extensions in the global companion registry.
#[unsafe(no_mangle)]
pub extern "C" fn pn_companion_extension_count() -> u32 {
    GLOBAL_COMPANION.extension_count()
}

/// Returns `1` when at least one extension is active and enabled, or `0` when inactive (zero idle cost).
#[unsafe(no_mangle)]
pub extern "C" fn pn_companion_is_active() -> i32 {
    i32::from(GLOBAL_COMPANION.is_active())
}

/// Dispatches a frame tick to active extensions. Returns `0` immediately with zero work when inactive.
#[unsafe(no_mangle)]
pub extern "C" fn pn_companion_tick_zero_idle(frame_number: u64) -> u32 {
    GLOBAL_COMPANION.tick_zero_idle(frame_number)
}
