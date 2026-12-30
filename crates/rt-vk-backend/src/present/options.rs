// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Live picture choices. A frame uses the same filter and scaler choices for swapchain
//! renewal, the sampling passes and the fallback blit.

use super::{PnVkbPresent, passes, swapchain};
use rt_config::PnLiveControls;
use std::sync::atomic::Ordering::Acquire;

/// Picture settings for the acquired image. The transform is the swapchain's actual turn,
/// which may differ from what the player requested.
#[repr(C)]
#[derive(Debug, PartialEq, Eq)]
pub struct PnVkbPresentOptions {
    pub size_pct: i32,
    pub quarter_turn: bool,
    pub rotated: bool,
    pub stretch: bool,
    pub nearest: bool,
    pub crt: bool,
    pub sgsr: bool,
    pub fsr: bool,
}

pub(super) fn pretransform(live: Option<&PnLiveControls>) -> bool {
    live.is_none_or(|l| l.pretransform.load(Acquire))
}

/// A change to this setting requires a new swapchain.
///
/// # Safety
/// `live` is null or points to initialized live controls.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_present_pretransform(live: *const PnLiveControls) -> bool {
    // SAFETY: as documented.
    pretransform(unsafe { live.as_ref() })
}

/// Both the launcher and the present thread need the overlay setting, even before a window exists.
///
/// # Safety
/// `live` is null or points to initialized live controls.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_present_overlay_visible(live: *const PnLiveControls) -> bool {
    // SAFETY: as documented.
    unsafe { live.as_ref() }.is_none_or(|l| l.overlay_visible.load(Acquire))
}

// Device scaling suppresses SGSR, including its fallback to FSR. Explicit FSR still wins
// over device scaling. After SGSR fails the draw still tries SGSR first and then FSR.
fn scalers(live: Option<&PnLiveControls>, device: bool, failed: bool) -> (bool, bool) {
    let sgsr = !device && live.is_some_and(|l| l.present_sgsr.load(Acquire));
    let fsr = live.is_some_and(|l| l.fsr_enabled.load(Acquire)) || (sgsr && failed);
    (sgsr, fsr)
}

fn requested(live: Option<&PnLiveControls>, present: Option<&PnVkbPresent>) -> (bool, bool) {
    scalers(
        live,
        present.is_some_and(|p| p.host.scale_device),
        present.is_some_and(|p| p.sgsr.failed()),
    )
}

/// Needed before acquiring the image, to allocate or release FSR resources.
///
/// # Safety
/// `present` is null or the present thread's instance and `live` is null or initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_present_fsr_wanted(
    present: *const PnVkbPresent,
    live: *const PnLiveControls,
) -> bool {
    // SAFETY: both pointers satisfy the contract above.
    unsafe { requested(live.as_ref(), present.as_ref()).1 }
}

/// Read the live choices once for the image being drawn.
///
/// # Safety
/// `present` is null or the present thread's instance and `live` is null or initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_present_options(
    present: *const PnVkbPresent,
    live: *const PnLiveControls,
    turn: u32,
) -> PnVkbPresentOptions {
    // SAFETY: both pointers satisfy the contract above.
    let (present, live) = unsafe { (present.as_ref(), live.as_ref()) };
    let (sgsr, fsr) = requested(live, present);
    PnVkbPresentOptions {
        size_pct: rt_scheduler::pn_sched_fit_size(
            live.map_or(100, |l| l.picture_size_pct.load(Acquire) as i32),
        ),
        quarter_turn: swapchain::quarter(turn),
        rotated: swapchain::turns(turn),
        stretch: live.is_some_and(|l| l.picture_stretch.load(Acquire)),
        nearest: live.is_some_and(|l| l.present_nearest.load(Acquire)),
        crt: passes::crt_mode(live) != 0,
        sgsr,
        fsr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;
    use std::sync::atomic::Ordering::Release;

    #[test]
    fn without_live_controls() {
        // SAFETY: null is allowed for all of these calls.
        unsafe {
            assert!(pn_vkb_present_pretransform(null()));
            assert!(pn_vkb_present_overlay_visible(null()));
            assert!(!pn_vkb_present_fsr_wanted(null(), null()));
            assert_eq!(
                pn_vkb_present_options(null(), null(), 1),
                PnVkbPresentOptions {
                    size_pct: 100,
                    quarter_turn: false,
                    rotated: false,
                    stretch: false,
                    nearest: false,
                    crt: false,
                    sgsr: false,
                    fsr: false,
                }
            );
        }
    }

    #[test]
    fn turn_only_swaps_sides_at_90_and_270() {
        for turn in [0, 1, 2, 4, 8, 16, 32, 64, 128, 256, 6] {
            // SAFETY: null state and live controls are valid.
            let o = unsafe { pn_vkb_present_options(null(), null(), turn) };
            assert_eq!(o.quarter_turn, matches!(turn, 2 | 8));
            assert_eq!(o.rotated, matches!(turn, 2 | 4 | 8));
        }
    }

    #[test]
    fn live_picture_changes() {
        let l = PnLiveControls::default();
        l.overlay_visible.store(false, Release);
        l.pretransform.store(false, Release);
        l.picture_stretch.store(true, Release);
        l.present_nearest.store(true, Release);
        // SAFETY: l lives for the calls and the present pointer may be null.
        unsafe {
            assert!(!pn_vkb_present_pretransform(&l));
            assert!(!pn_vkb_present_overlay_visible(&l));
            for (pct, size, mode) in [
                (0, 100, 0),
                (1, 50, 1),
                (73, 73, 5),
                (101, 100, 6),
                (u32::MAX, 100, u32::MAX),
            ] {
                l.picture_size_pct.store(pct, Release);
                l.crt_mode.store(mode, Release);
                let o = pn_vkb_present_options(null(), &l, 2);
                assert!(o.stretch && o.nearest && o.quarter_turn);
                assert_eq!(o.size_pct, size);
                assert_eq!(o.crt, (1..=5).contains(&mode));
            }
        }
    }

    #[test]
    fn device_scaling_and_sgsr_failure() {
        let l = PnLiveControls::default();
        assert_eq!(scalers(Some(&l), false, true), (false, false));
        l.present_sgsr.store(true, Release);
        assert_eq!(scalers(Some(&l), false, false), (true, false));
        assert_eq!(scalers(Some(&l), false, true), (true, true));
        assert_eq!(scalers(Some(&l), true, true), (false, false));
        l.fsr_enabled.store(true, Release);
        assert_eq!(scalers(Some(&l), true, true), (false, true));
        // SAFETY: null instance, valid live controls.
        unsafe {
            assert!(pn_vkb_present_fsr_wanted(null(), &l));
            let o = pn_vkb_present_options(null(), &l, 1);
            assert!(o.sgsr && o.fsr);
        }
    }
}
