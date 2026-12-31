// SPDX-License-Identifier: GPL-3.0-only
//! What the game's profile says to the services: the operation mode it starts in, its frame rate and its version. `main.c` hands it over once, before the
//! modules are loaded. A call of the launcher's that comes earlier finds zeros, as in a profile that is not loaded yet.

use std::ffi::{CStr, c_char};
use std::sync::OnceLock;

/// `dm_pf_display_version_t` of `profile_rt.h`: the version a build of main is, both as C strings.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnDisplayVersion {
    pub build: [c_char; 48],
    pub version: [c_char; 16],
}

/// `dm_pf_fps_steps_t` of `profile_rt.h`: a framework that runs a whole number of steps a frame (`fps_lock.rs`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnFpsStepsRow {
    pub build: [c_char; 48],
    /// The global pointer in main.
    pub ptr_off: u64,
    /// The places of its two fields.
    pub mode: u32,
    pub count: u32,
    pub nderef: u32,
    pub deref: [u64; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnAppProfile {
    /// The operation mode at the start: 0 handheld, 1 docked.
    pub opmode: i32,
    /// `perf_mode boost`: the performance mode is Boost in every operation mode.
    pub perf_boost: bool,
    /// `fps_target`: the cap of the game's own engine limit, 0 for the game's own.
    pub fps_target: i32,
    /// `fps_limit`: the host's frame limiter, 0 none, 1 Auto.
    pub fps_limit: i32,
    /// `present_interval display`: one frame a tick of the host's, whatever interval the game asks for.
    pub present_display: bool,
    /// The Unreal variable of the frame limit; NULL for none.
    pub ue_fps_cvar: *const c_char,
    /// `nfps_steps` of them, NULL for none.
    pub fps_steps: *const PnFpsStepsRow,
    pub nfps_steps: u32,
    /// `ndisplay_versions` of them, NULL for none.
    pub display_versions: *const PnDisplayVersion,
    pub ndisplay_versions: u32,
}
// SAFETY: the lists are the loaded profile's, which stays and does not change.
unsafe impl Send for PnAppProfile {}
// SAFETY: as above.
unsafe impl Sync for PnAppProfile {}

static PROFILE: OnceLock<PnAppProfile> = OnceLock::new();

/// # Safety
/// The lists have the lengths given, and stay.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_app_profile(profile: &PnAppProfile) {
    let _ = PROFILE.set(*profile);
    super::fps_lock::attach();
}

const NONE: PnAppProfile = PnAppProfile {
    opmode: 0,
    perf_boost: false,
    fps_target: 0,
    fps_limit: 0,
    present_display: false,
    ue_fps_cvar: std::ptr::null(),
    fps_steps: std::ptr::null(),
    nfps_steps: 0,
    display_versions: std::ptr::null(),
    ndisplay_versions: 0,
};

pub(super) fn profile() -> &'static PnAppProfile {
    PROFILE.get().unwrap_or(&NONE)
}

impl PnAppProfile {
    pub(super) fn ue_fps_cvar(&self) -> &'static CStr {
        if self.ue_fps_cvar.is_null() {
            return c"";
        }
        // SAFETY: the contract of `pn_hz_app_profile`.
        unsafe { CStr::from_ptr(self.ue_fps_cvar) }
    }

    pub(super) fn fps_steps(&self) -> &'static [PnFpsStepsRow] {
        if self.fps_steps.is_null() {
            return &[];
        }
        // SAFETY: as above.
        unsafe { std::slice::from_raw_parts(self.fps_steps, self.nfps_steps as usize) }
    }

    /// The version of the build, the last row's when it has several.
    pub(super) fn display_version(&self, build: &CStr) -> Option<&'static CStr> {
        if self.display_versions.is_null() {
            return None;
        }
        // SAFETY: the contract of `pn_hz_app_profile`; the loader checked that the strings end.
        unsafe {
            let rows =
                std::slice::from_raw_parts(self.display_versions, self.ndisplay_versions as usize);
            rows.iter()
                .rfind(|row| CStr::from_ptr(row.build.as_ptr()) == build)
                .map(|row| CStr::from_ptr(row.version.as_ptr()))
        }
    }
}
