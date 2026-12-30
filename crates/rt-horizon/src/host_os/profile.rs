// SPDX-License-Identifier: GPL-3.0-only
//! What the game's profile says to the services: the operation mode it starts in, and its version. `main.c` hands it over once, before the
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

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnAppProfile {
    /// The operation mode at the start: 0 handheld, 1 docked.
    pub opmode: i32,
    /// `perf_mode boost`: the performance mode is Boost in every operation mode.
    pub perf_boost: bool,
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
}

const NONE: PnAppProfile = PnAppProfile {
    opmode: 0,
    perf_boost: false,
    display_versions: std::ptr::null(),
    ndisplay_versions: 0,
};

pub(super) fn profile() -> &'static PnAppProfile {
    PROFILE.get().unwrap_or(&NONE)
}

impl PnAppProfile {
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
