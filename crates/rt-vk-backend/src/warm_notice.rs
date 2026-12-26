// SPDX-License-Identifier: GPL-3.0-only
//! The "Preparing graphics" notice (`dev.peanuts.ui.WarmNotice`; `app/README.md`, "In-game notices"). With `DM_VK_PSO_ASYNC` a draw or dispatch
//! whose pipeline the cache lacks is skipped until a background thread has made it (`vka_pso.c`). On a game's first run that can be most of the 3D
//! scene for a minute: EA SPORTS FC 27 on an AYN Thor (Turnip) showed a black pitch with only the HUD while 517 pipelines were made in the
//! background, and the only word on screen was the skipped-work notice blaming the GPU driver. Those skips are counted apart from the driver's
//! refusals (`vka_draw.c`, `g_skip_warm`), and this says while they happen.

use core::ffi::c_int;

/// Frames in a window: half a second at 60.
const WINDOW: u64 = 30;

/// The notice's window and what it shows. All zeros at first.
#[repr(C)]
#[derive(Default)]
pub struct PnVkbWarmNotice {
    /// The frame the window began at; 0 = none has.
    pub f0: u64,
    /// The counter of skipped draws at the window's start.
    pub warm0: u64,
    /// The pipelines the notice names; 0 = no notice.
    pub shown: c_int,
}

impl PnVkbWarmNotice {
    fn step(&mut self, frame: u64, warm: u64, waiting: c_int) -> c_int {
        if self.f0 == 0 {
            (self.f0, self.warm0) = (frame.max(1), warm);
        } else if frame >= self.f0.saturating_add(WINDOW) {
            self.shown = if warm == self.warm0 {
                0
            } else {
                waiting.max(0)
            };
            (self.f0, self.warm0) = (frame, warm);
        }
        self.shown
    }
}

/// Called each frame with `warm`, the draws and dispatches skipped so far because their pipeline is being made in the background, and `waiting`,
/// the pipelines queued or being made now. At the end of each window the notice shows when that window skipped draws this way and pipelines still
/// wait, and hides otherwise: all are made, or nothing on screen lacks one. The pipelines to name, 0 = no notice.
///
/// # Safety
/// `s` is null or valid and not used by another thread meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_warm_notice(
    s: *mut PnVkbWarmNotice,
    frame: u64,
    warm: u64,
    waiting: c_int,
) -> c_int {
    unsafe { s.as_mut() }.map_or(0, |s| s.step(frame, warm, waiting))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A notice whose first window began at frame 100 with nothing skipped.
    fn begun() -> PnVkbWarmNotice {
        let mut s = PnVkbWarmNotice::default();
        assert_eq!(
            s.step(100, 0, 50),
            0,
            "the first frame only starts a window"
        );
        assert_eq!(s.f0, 100);
        s
    }

    #[test]
    fn shows_at_the_end_of_a_window_that_skipped_draws() {
        let mut s = begun();
        for f in 101..100 + WINDOW {
            assert_eq!(s.step(f, 20 * f, 50), 0, "not before the window ends");
        }
        assert_eq!(s.step(100 + WINDOW, 9999, 50), 50);
        for f in 101 + WINDOW..100 + 2 * WINDOW {
            assert_eq!(s.step(f, 9999, 40), 50, "the same within the next window");
        }
    }

    #[test]
    fn hides_once_nothing_on_screen_lacks_a_pipeline() {
        let mut s = begun();
        assert_eq!(s.step(100 + WINDOW, 7, 50), 50);
        assert_eq!(s.step(100 + 2 * WINDOW, 7, 40), 0, "40 wait, no draw did");
        assert_eq!(s.step(100 + 3 * WINDOW, 8, 40), 40, "and again");
    }

    #[test]
    fn hides_once_every_pipeline_is_made() {
        for none in [0, -3] {
            let mut s = begun();
            assert_eq!(s.step(100 + WINDOW, 7, 50), 50);
            assert_eq!(s.step(100 + 2 * WINDOW, 12, none), 0);
        }
    }

    #[test]
    fn frame_0_begins_a_window_too() {
        let mut s = PnVkbWarmNotice::default();
        s.step(0, 0, 9);
        assert_eq!(s.f0, 1);
        assert_eq!(s.step(WINDOW, 5, 9), 0);
        assert_eq!(s.step(WINDOW + 1, 5, 9), 9);
    }

    #[test]
    fn no_state_no_notice() {
        assert_eq!(
            unsafe { pn_vkb_warm_notice(core::ptr::null_mut(), 500, 9, 9) },
            0
        );
    }
}
