// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The skipped-work warning (`DM_VK_SKIP_WARN`; `app/README.md`, "In-game notices"): when the replay skips a large share
//! of a game's draws and dispatches for causes that point to the GPU or its driver, the player is told once per run that
//! another driver may draw the picture.
//!
//! Only causes of the device count: a pipeline or module the driver refused, a feature the device lacks. Skips the game or
//! a profile asks for (render conditions, empty draws, cuts) and ones of the replay's own state never do. The replay counts
//! (`vka_draw.c`) and hands the counters over once per frame (`vka_exec.c`, `skipwarn_frame`).

use core::ffi::{c_char, c_int};
use std::io::Write;

/// Mesh draws on a device without `VK_EXT_mesh_shader`.
pub const PN_VKB_SKIP_MESH: usize = 0;
/// Shaders that were refused or are missing.
pub const PN_VKB_SKIP_SHADER: usize = 1;
/// Pipelines the driver refused.
pub const PN_VKB_SKIP_PIPELINE: usize = 2;
/// Features the device lacks.
pub const PN_VKB_SKIP_FEATURE: usize = 3;
/// How many causes there are.
pub const PN_VKB_SKIP_CAUSES: usize = 4;

/// Frames in a window.
pub const PN_VKB_SKIP_WINDOW: u64 = 300;
/// No window counts before this frame.
pub const PN_VKB_SKIP_FIRST: u64 = 900;
/// The share (%) that warns where the configuration names none.
pub const PN_VKB_SKIP_DEFAULT_PCT: i32 = 5;

/// Fewer draws and dispatches than this in a window (a loading screen) say nothing.
const MIN_WORK: u64 = 200;
/// The most causes a warning names.
const NAMED: usize = 3;
/// By `PN_VKB_SKIP_*`. The launcher knows the first by its text (`SkipNotice.java`, `noMesh`).
const NAMES: [&str; PN_VKB_SKIP_CAUSES] = [
    "mesh draws without VK_EXT_mesh_shader",
    "shaders refused",
    "pipelines not made",
    "features the device lacks",
];

/// The warning's window and, once it fired, what it says. All zeros at first.
#[repr(C)]
pub struct PnVkbSkipWarn {
    /// The frame the window began at; 0 = none has.
    pub f0: u64,
    /// The counter of draws and dispatches that ran, at the window's start.
    pub work0: u64,
    /// The counter of skips with other causes, at the window's start.
    pub other0: u64,
    /// The counters of the device's skips by cause, at the window's start.
    pub dev0: [u64; PN_VKB_SKIP_CAUSES],
    /// Windows in a row over the threshold.
    pub strikes: c_int,
    /// Whether the warning came.
    pub fired: c_int,
    /// The share (%) that warned.
    pub pct: c_int,
    /// The largest cause of the warning (`PN_VKB_SKIP_*`), the first one named.
    pub largest: c_int,
    /// What the warning names, the largest cause first: `<cause> <skips>`, separated by commas.
    pub causes: [c_char; 224],
}

impl PnVkbSkipWarn {
    fn begin(&mut self, frame: u64, work: u64, dev: &[u64; PN_VKB_SKIP_CAUSES], other: u64) {
        self.f0 = frame;
        self.work0 = work;
        self.other0 = other;
        self.dev0 = *dev;
    }

    /// Writes the causes of a window's skips, the largest first and the earlier one of two equals.
    fn name(&mut self, mut skips: [u64; PN_VKB_SKIP_CAUSES]) {
        let mut text = [0u8; 224];
        let mut left = &mut text[..223]; // the last byte stays the NUL
        for n in 0..NAMED {
            let mut most = 0;
            for (cause, &count) in skips.iter().enumerate() {
                if count > skips[most] {
                    most = cause;
                }
            }
            if skips[most] == 0 {
                break;
            }
            if n == 0 {
                self.largest = most as c_int;
            }
            let comma = if n == 0 { "" } else { ", " };
            // The three longest names with the largest numbers fit (test); a full buffer would cut the text
            let _ = write!(left, "{comma}{} {}", NAMES[most], skips[most]);
            skips[most] = 0;
        }
        self.causes = text.map(|b| b as c_char);
    }

    fn step(
        &mut self,
        frame: u64,
        work: u64,
        dev: &[u64; PN_VKB_SKIP_CAUSES],
        other: u64,
        threshold_pct: c_int,
    ) -> bool {
        if threshold_pct <= 0 || self.fired != 0 {
            return false;
        }
        if self.f0 == 0 {
            self.begin(frame.max(1), work, dev, other);
            return false;
        }
        if frame < self.f0.wrapping_add(PN_VKB_SKIP_WINDOW) {
            return false;
        }
        let skips: [u64; PN_VKB_SKIP_CAUSES] =
            core::array::from_fn(|i| dev[i].wrapping_sub(self.dev0[i]));
        let skipped = skips.iter().fold(0u64, |sum, &n| sum.wrapping_add(n));
        let all = work
            .wrapping_sub(self.work0)
            .wrapping_add(skipped)
            .wrapping_add(other.wrapping_sub(self.other0));
        let hundredfold = skipped.wrapping_mul(100);
        let over = all >= MIN_WORK && hundredfold > all.wrapping_mul(threshold_pct as u64);
        self.strikes = if over && frame >= PN_VKB_SKIP_FIRST {
            self.strikes + 1
        } else {
            0
        };
        if self.strikes >= 2 {
            self.fired = 1;
            // over: all is not 0
            self.pct = ((hundredfold.wrapping_add(all / 2) / all) as c_int).max(1);
            self.name(skips);
        }
        self.begin(frame, work, dev, other);
        self.fired != 0
    }
}

/// Takes the counters of `frame`, all of them since the start: `work` = draws and dispatches that ran, `dev` = the
/// device's skips by cause (`PN_VKB_SKIP_*`), `other` = every other skip. True once, at the second window in a row whose
/// share of the device's skips in all draws and dispatches attempted is over `threshold_pct` (0 = never), with the
/// share and the causes in `s`. A window with little work says nothing and breaks the row.
///
/// # Safety
/// `s` must point to a `PnVkbSkipWarn` that began as zeros and nothing else writes, `dev` to `PN_VKB_SKIP_CAUSES` counters.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_skip_warn(
    s: *mut PnVkbSkipWarn,
    frame: u64,
    work: u64,
    dev: *const u64,
    other: u64,
    threshold_pct: c_int,
) -> bool {
    // SAFETY: the caller's promise
    let (s, dev) = unsafe { (&mut *s, &*dev.cast::<[u64; PN_VKB_SKIP_CAUSES]>()) };
    s.step(frame, work, dev, other, threshold_pct)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::ffi::CStr;

    fn started() -> PnVkbSkipWarn {
        // SAFETY: integers only, for which zeros are valid
        let mut s: PnVkbSkipWarn = unsafe { core::mem::zeroed() };
        assert!(!s.step(1500, 0, &[0; 4], 0, 5));
        s
    }

    fn text(s: &PnVkbSkipWarn) -> &str {
        // SAFETY: causes ends with a NUL
        unsafe { CStr::from_ptr(s.causes.as_ptr()) }
            .to_str()
            .unwrap()
    }

    #[test]
    fn two_windows_in_a_row_warn_once_with_the_largest_cause_first() {
        let mut s = started();
        assert!(!s.step(1800, 1000, &[100, 50, 300, 0], 0, 5));
        assert!(s.step(2100, 2000, &[200, 100, 600, 0], 0, 5));
        assert_eq!((s.pct, s.largest), (31, PN_VKB_SKIP_PIPELINE as c_int));
        assert_eq!(
            text(&s),
            "pipelines not made 300, mesh draws without VK_EXT_mesh_shader 100, shaders refused 50"
        );
        assert!(!s.step(2400, 2000, &[9000, 100, 600, 0], 0, 5));
    }

    #[test]
    fn a_window_with_little_work_breaks_the_row() {
        let mut s = started();
        assert!(!s.step(1800, 9000, &[1000, 0, 0, 0], 0, 5));
        assert_eq!(s.strikes, 1);
        assert!(!s.step(2100, 9050, &[1050, 0, 0, 0], 0, 5));
        assert_eq!(s.strikes, 0);
    }

    #[test]
    fn the_longest_names_with_the_largest_numbers_fit() {
        let mut s = started();
        s.name([u64::MAX; 4]);
        assert!(text(&s).ends_with(&format!("{} {}", NAMES[2], u64::MAX)));
        s.name([u64::MAX, 0, u64::MAX, u64::MAX]);
        assert!(text(&s).ends_with(&format!("{} {}", NAMES[3], u64::MAX)));
    }
}
