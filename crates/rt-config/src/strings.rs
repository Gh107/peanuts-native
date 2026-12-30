// Peanuts Native — Startup & Live Configuration String Table
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{LazyLock, Mutex};

/// Startup & live environment string identifiers exposed via `pn_rt_config_str` / `pn_rt_config_live_str`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PnConfigStrId {
    Temp = 0,
    Home = 1,
    TuDebug = 2,
    GlslcCapture = 3,
    ProfilePairs = 4,
    ProfilePrograms = 5,
    ProfileManifest = 6,
    Pcache = 7,
    PrewarmFile = 8,
    PeekDump = 9,
    DrawSkipKey = 10,
    BindLog = 11,
    DispatchSkipKey = 12,
    TexStatsTable = 13,
    SbPeek = 14,
    UbPeek = 15,
    TexPeek = 16,
    RangeWatch = 17,
    DispObj = 18,
    Bisect = 19,
    SkipFs = 20,
    DispatchSkip = 21,
    NanscanDump = 22,
    RtLog = 23,
    PictureAspect = 24,
    NdsrInput = 25,
    GpuFloorVia = 26,
    Prewarm = 27,
    Driver = 28,
    Ctl = 29,
    NvnGpuTs = 30,
    PlaceJoinMb = 31,
    MemFilebackKinds = 32,
    TmpDir = 33,
    ShlibMods = 34,
    Shlib = 35,
    ShlibCheck = 36,
    NvnShdump = 37,
    SpvOverride = 38,
    NvnCapture = 39,
    BuildCommit = 40,
    TexStats = 41,
    LsfgDll = 42,
    Fsr3Out = 43,
    GuestVulkan = 44,
    OneLane = 45,
    Ir3ShaderDebug = 46,
    ResScale = 47,
    ResScalePot = 48,
    CompatSkip = 49,
    CapsOff = 50,
}

pub const CONFIG_STR_COUNT: usize = 51;

impl PnConfigStrId {
    pub const ALL: [Self; CONFIG_STR_COUNT] = [
        Self::Temp,
        Self::Home,
        Self::TuDebug,
        Self::GlslcCapture,
        Self::ProfilePairs,
        Self::ProfilePrograms,
        Self::ProfileManifest,
        Self::Pcache,
        Self::PrewarmFile,
        Self::PeekDump,
        Self::DrawSkipKey,
        Self::BindLog,
        Self::DispatchSkipKey,
        Self::TexStatsTable,
        Self::SbPeek,
        Self::UbPeek,
        Self::TexPeek,
        Self::RangeWatch,
        Self::DispObj,
        Self::Bisect,
        Self::SkipFs,
        Self::DispatchSkip,
        Self::NanscanDump,
        Self::RtLog,
        Self::PictureAspect,
        Self::NdsrInput,
        Self::GpuFloorVia,
        Self::Prewarm,
        Self::Driver,
        Self::Ctl,
        Self::NvnGpuTs,
        Self::PlaceJoinMb,
        Self::MemFilebackKinds,
        Self::TmpDir,
        Self::ShlibMods,
        Self::Shlib,
        Self::ShlibCheck,
        Self::NvnShdump,
        Self::SpvOverride,
        Self::NvnCapture,
        Self::BuildCommit,
        Self::TexStats,
        Self::LsfgDll,
        Self::Fsr3Out,
        Self::GuestVulkan,
        Self::OneLane,
        Self::Ir3ShaderDebug,
        Self::ResScale,
        Self::ResScalePot,
        Self::CompatSkip,
        Self::CapsOff,
    ];

    /// Canonical environment variable name for this string ID.
    #[inline]
    pub const fn env_key(self) -> &'static str {
        match self {
            Self::Temp => "DM_TEMP",
            Self::Home => "HOME",
            Self::TuDebug => "TU_DEBUG",
            Self::GlslcCapture => "DM_GLSLC_CAPTURE",
            Self::ProfilePairs => "DM_PROFILE_PAIRS",
            Self::ProfilePrograms => "DM_PROFILE_PROGRAMS",
            Self::ProfileManifest => "DM_PROFILE_MANIFEST",
            Self::Pcache => "DM_VK_PCACHE",
            Self::PrewarmFile => "DM_VK_PREWARM_FILE",
            Self::PeekDump => "DM_VK_PEEK_DUMP",
            Self::DrawSkipKey => "DM_VK_DRAW_SKIP_KEY",
            Self::BindLog => "DM_VK_BIND_LOG",
            Self::DispatchSkipKey => "DM_VK_DISPATCH_SKIP_KEY",
            Self::TexStatsTable => "DM_VK_TEX_STATS_TABLE",
            Self::SbPeek => "DM_VK_SB_PEEK",
            Self::UbPeek => "DM_VK_UB_PEEK",
            Self::TexPeek => "DM_VK_TEX_PEEK",
            Self::RangeWatch => "DM_VK_RANGE_WATCH",
            Self::DispObj => "DM_VK_DISP_OBJ",
            Self::Bisect => "DM_VK_BISECT",
            Self::SkipFs => "DM_VK_SKIP_FS",
            Self::DispatchSkip => "DM_VK_DISPATCH_SKIP",
            Self::NanscanDump => "DM_VK_NANSCAN_DUMP",
            Self::RtLog => "DM_VK_RT_LOG",
            Self::PictureAspect => "DM_VK_PICTURE_ASPECT",
            Self::NdsrInput => "DM_VK_NDSR_INPUT",
            Self::GpuFloorVia => "DM_VK_GPU_FLOOR_VIA",
            Self::Prewarm => "DM_VK_PREWARM",
            Self::Driver => "DM_VK_DRIVER",
            Self::Ctl => "DM_CTL",
            Self::NvnGpuTs => "DM_NVN_GPU_TS",
            Self::PlaceJoinMb => "DM_VK_PLACE_JOIN_MB",
            Self::MemFilebackKinds => "DM_MEM_FILEBACK_KINDS",
            Self::TmpDir => "TMPDIR",
            Self::ShlibMods => "DM_VK_SHLIB_MODS",
            Self::Shlib => "DM_VK_SHLIB",
            Self::ShlibCheck => "DM_VK_SHLIB_CHECK",
            Self::NvnShdump => "DM_NVN_SHDUMP",
            Self::SpvOverride => "DM_VK_SPV_OVERRIDE",
            Self::NvnCapture => "DM_NVN_CAPTURE",
            Self::BuildCommit => "DM_BUILD_COMMIT",
            Self::TexStats => "DM_VK_TEX_STATS",
            Self::LsfgDll => "DM_LSFG_DLL",
            Self::Fsr3Out => "DM_VK_FSR3_OUT",
            Self::GuestVulkan => "DM_GUEST_VULKAN",
            Self::OneLane => "DM_VK_ONE_LANE",
            Self::Ir3ShaderDebug => "IR3_SHADER_DEBUG",
            Self::ResScale => "DM_RES_SCALE",
            Self::ResScalePot => "DM_RES_SCALE_POT",
            Self::CompatSkip => "DM_COMPAT_SKIP",
            Self::CapsOff => "DM_VK_CAPS_OFF",
        }
    }

    pub const fn is_live(self) -> bool {
        matches!(
            self,
            Self::DrawSkipKey
                | Self::BindLog
                | Self::DispatchSkipKey
                | Self::TexStatsTable
                | Self::Bisect
                | Self::SkipFs
                | Self::DispatchSkip
                | Self::NanscanDump
                | Self::RtLog
                | Self::PictureAspect
                | Self::NdsrInput
                | Self::GpuFloorVia
                | Self::PlaceJoinMb
                | Self::TexStats
                | Self::Fsr3Out
        )
    }

    #[inline]
    pub const fn from_u32(v: u32) -> Option<Self> {
        if (v as usize) < CONFIG_STR_COUNT {
            Some(Self::ALL[v as usize])
        } else {
            None
        }
    }
}

struct StringArena {
    /// Holds all allocated `CString` instances so any pointer handed to C remains valid for process lifetime.
    storage: Vec<CString>,
}

static STARTUP_INIT: AtomicBool = AtomicBool::new(false);
static STARTUP_PTRS: [AtomicPtr<c_char>; CONFIG_STR_COUNT] =
    [const { AtomicPtr::new(ptr::null_mut()) }; CONFIG_STR_COUNT];
static STARTUP_LOCK: LazyLock<Mutex<StringArena>> = LazyLock::new(|| {
    Mutex::new(StringArena {
        storage: Vec::new(),
    })
});

static LIVE_STRINGS: LazyLock<Mutex<[Option<String>; CONFIG_STR_COUNT]>> =
    LazyLock::new(|| Mutex::new([const { None }; CONFIG_STR_COUNT]));

/// Converts a Rust `&str` into a NUL-terminated `CString`, truncating at any interior NUL byte.
/// Empty strings return `None` (matching `vka_env_str` / `getenv` unset semantics).
fn to_nonempty_cstring(val: &str) -> Option<CString> {
    if val.is_empty() {
        return None;
    }
    let clean = match val.as_bytes().iter().position(|&b| b == 0) {
        Some(idx) => &val[..idx],
        None => val,
    };
    if clean.is_empty() {
        return None;
    }
    CString::new(clean).ok()
}

/// Populates the immutable startup string table and initial live string table using `get`.
pub fn refresh_strings_with<F>(get: F)
where
    F: Fn(&str) -> Option<String>,
{
    let mut arena = STARTUP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut live = LIVE_STRINGS.lock().unwrap_or_else(|e| e.into_inner());

    for id in PnConfigStrId::ALL {
        let idx = id as usize;
        let mut val = get(id.env_key()).and_then(|s| to_nonempty_cstring(&s));
        if id == PnConfigStrId::Temp
            && let Some(t) = val.as_ref().and_then(|c| c.to_str().ok())
        {
            val = to_nonempty_cstring(&crate::temp_dir::resolve(t, get("TMPDIR").as_deref()));
        }
        match val {
            Some(cs) => {
                let raw = cs.as_ptr().cast_mut();
                if let Ok(s) = cs.to_str() {
                    live[idx] = Some(s.to_owned());
                } else {
                    live[idx] = None;
                }
                arena.storage.push(cs);
                STARTUP_PTRS[idx].store(raw, Ordering::Release);
            }
            None => {
                STARTUP_PTRS[idx].store(ptr::null_mut(), Ordering::Release);
                live[idx] = None;
            }
        }
    }
    STARTUP_INIT.store(true, Ordering::Release);
}

/// Refreshes the startup string table from the single-boundary `env_store` snapshot.
pub fn refresh_strings_from_env() {
    refresh_strings_with(crate::env_store::get_var);
}

/// Re-reads the startup string table from `env_store` when something has read it already (else its first reader
/// does): called when the environment snapshot is refreshed.
pub(crate) fn refresh_strings_if_read() {
    if STARTUP_INIT.load(Ordering::Acquire) {
        refresh_strings_from_env();
    }
}

fn ensure_strings_initialized() {
    if !STARTUP_INIT.load(Ordering::Acquire) {
        refresh_strings_from_env();
    }
}

/// Pure testable container for snapshot string lookups without mutating process globals.
#[derive(Debug, Clone)]
pub struct PnConfigStrTable {
    values: [Option<CString>; CONFIG_STR_COUNT],
}

impl PnConfigStrTable {
    pub fn from_env_with<F>(get: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let mut values: [Option<CString>; CONFIG_STR_COUNT] = [const { None }; CONFIG_STR_COUNT];
        for id in PnConfigStrId::ALL {
            values[id as usize] = get(id.env_key()).and_then(|s| to_nonempty_cstring(&s));
        }
        Self { values }
    }

    pub fn get(&self, id: PnConfigStrId) -> Option<&CStr> {
        self.values[id as usize].as_deref()
    }
}

/// Returns a NUL-terminated startup string for `id`, or `NULL` if unset or empty.
///
/// The returned pointer remains valid for the lifetime of the process and must not be freed.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rt_config_str(id: PnConfigStrId) -> *const c_char {
    catch_unwind(|| {
        ensure_strings_initialized();
        let idx = id as usize;
        if idx >= CONFIG_STR_COUNT {
            return ptr::null();
        }
        STARTUP_PTRS[idx].load(Ordering::Acquire).cast_const()
    })
    .unwrap_or(ptr::null())
}

/// Returns `pn_rt_config_str(id)` if non-null, otherwise returns `fallback`.
///
/// # Safety
///
/// `fallback` may be null or a valid NUL-terminated string pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rt_config_str_or(
    id: PnConfigStrId,
    fallback: *const c_char,
) -> *const c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let p = pn_rt_config_str(id);
        if p.is_null() { fallback } else { p }
    }))
    .unwrap_or(fallback)
}

/// Copies the current live string for `id` into `out` (NUL-terminated if `cap > 0`).
///
/// Returns the byte length of the live string (excluding NUL), or `0` if unset/empty.
///
/// # Safety
///
/// If `out` is non-null, it must point to at least `cap` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rt_config_live_str(
    id: PnConfigStrId,
    out: *mut c_char,
    cap: usize,
) -> usize {
    catch_unwind(AssertUnwindSafe(|| {
        ensure_strings_initialized();
        let idx = id as usize;
        if idx >= CONFIG_STR_COUNT {
            if !out.is_null() && cap > 0 {
                unsafe { *out = 0 };
            }
            return 0;
        }
        let guard = LIVE_STRINGS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = guard[idx].as_deref() else {
            if !out.is_null() && cap > 0 {
                unsafe { *out = 0 };
            }
            return 0;
        };
        let bytes = s.as_bytes();
        if !out.is_null() && cap > 0 {
            let n = bytes.len().min(cap - 1);
            unsafe {
                ptr::copy_nonoverlapping(bytes.as_ptr().cast::<c_char>(), out, n);
                *out.add(n) = 0;
            }
        }
        bytes.len()
    }))
    .unwrap_or(0)
}

/// Updates the live string for `id` (called from `rt-vk-backend diag/host/live.rs` on live `env KEY=VALUE`).
/// Passing `NULL` or `""` clears the live string.
///
/// # Safety
///
/// `val` must be null or a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rt_config_set_live_str(id: PnConfigStrId, val: *const c_char) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        ensure_strings_initialized();
        let idx = id as usize;
        if idx >= CONFIG_STR_COUNT {
            return;
        }
        let next = if val.is_null() {
            None
        } else {
            let s = unsafe { CStr::from_ptr(val) }.to_string_lossy();
            if s.is_empty() {
                None
            } else {
                Some(s.into_owned())
            }
        };
        let mut guard = LIVE_STRINGS.lock().unwrap_or_else(|e| e.into_inner());
        guard[idx] = next;
    }));
}
