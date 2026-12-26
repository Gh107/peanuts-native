// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Pure live-crop geometry resolution and zero-idle global state for secondary-screen live crops.
//!
//! `vka_present.c` is at its line ceiling, so this module provides the validated math and lock-free
//! active flag ready for a Rust present path or future hook without touching any C source file.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

/// Normalized live-crop rectangle (`[0.0, 1.0]` UV space) passed across the C ABI.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PnVkbLiveCropRect {
    /// Non-zero when the live crop is enabled.
    pub enabled: u32,
    /// Left edge in normalized source coordinates (`[0.0, 1.0]`).
    pub x: f32,
    /// Top edge in normalized source coordinates (`[0.0, 1.0]`).
    pub y: f32,
    /// Width in normalized source coordinates (`> 0.0`).
    pub w: f32,
    /// Height in normalized source coordinates (`> 0.0`).
    pub h: f32,
    /// Non-zero to letterbox/pillarbox preserving aspect ratio; `0` to stretch to fill.
    pub aspect_fit: u32,
}

impl PnVkbLiveCropRect {
    /// Disabled default rectangle.
    pub const fn disabled() -> Self {
        Self {
            enabled: 0,
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
            aspect_fit: 1,
        }
    }
}

/// Resolved pixel-space source crop and destination placement rectangles (`[x, y, w, h]`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnVkbCropBlit {
    /// Source rectangle in texels (`[x, y, w, h]`).
    pub src_part: [i32; 4],
    /// Destination rectangle in target pixels (`[x, y, w, h]`).
    pub dst_place: [i32; 4],
}

static LIVE_CROP_ACTIVE: AtomicBool = AtomicBool::new(false);
static LIVE_CROP: Mutex<PnVkbLiveCropRect> = Mutex::new(PnVkbLiveCropRect::disabled());

/// Clamps a normalized crop rect into `[0.0, 1.0]` using `f64` to avoid `f32` sum overflow.
fn clamp_normalized(rect: PnVkbLiveCropRect) -> Option<(f64, f64, f64, f64)> {
    if rect.enabled == 0 {
        return None;
    }
    if !rect.x.is_finite() || !rect.y.is_finite() || !rect.w.is_finite() || !rect.h.is_finite() {
        return None;
    }
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return None;
    }
    let x0 = f64::from(rect.x).clamp(0.0, 1.0);
    let y0 = f64::from(rect.y).clamp(0.0, 1.0);
    let x1 = (f64::from(rect.x) + f64::from(rect.w)).clamp(0.0, 1.0);
    let y1 = (f64::from(rect.y) + f64::from(rect.h)).clamp(0.0, 1.0);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some((x0, y0, x1, y1))
}

/// Resolves a normalized live-crop rectangle into pixel-space source and destination rects.
///
/// Returns `None` when disabled, containing non-finite or non-positive dimensions, when any input
/// extent is zero or exceeds `i32::MAX`, or when the clamped crop has zero area.
pub fn resolve_crop(
    rect: PnVkbLiveCropRect,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    bottom_up: bool,
) -> Option<PnVkbCropBlit> {
    let max_i32 = i32::MAX as u32;
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return None;
    }
    if src_w > max_i32 || src_h > max_i32 || dst_w > max_i32 || dst_h > max_i32 {
        return None;
    }

    let (x0, y0, x1, y1) = clamp_normalized(rect)?;

    let src_w_i64 = i64::from(src_w);
    let src_h_i64 = i64::from(src_h);
    let sx = (x0 * src_w_i64 as f64).floor() as i64;
    let sy_top = (y0 * src_h_i64 as f64).floor() as i64;
    let ex = (x1 * src_w_i64 as f64).ceil() as i64;
    let ey_top = (y1 * src_h_i64 as f64).ceil() as i64;

    let sx = sx.clamp(0, src_w_i64 - 1);
    let sy_top = sy_top.clamp(0, src_h_i64 - 1);
    let ex = ex.clamp(sx + 1, src_w_i64);
    let ey_top = ey_top.clamp(sy_top + 1, src_h_i64);

    let sw = ex - sx;
    let sh = ey_top - sy_top;
    let sy = if bottom_up {
        src_h_i64 - (sy_top + sh)
    } else {
        sy_top
    };

    let dst_w_i64 = i64::from(dst_w);
    let dst_h_i64 = i64::from(dst_h);
    let dst_place = if rect.aspect_fit != 0 {
        let crop_aspect = sw as f64 / sh as f64;
        let dst_aspect = dst_w_i64 as f64 / dst_h_i64 as f64;
        let (fit_w, fit_h) = if crop_aspect > dst_aspect {
            let w = dst_w_i64;
            let h = (dst_w_i64 as f64 / crop_aspect).round() as i64;
            (w, h.clamp(1, dst_h_i64))
        } else {
            let h = dst_h_i64;
            let w = (dst_h_i64 as f64 * crop_aspect).round() as i64;
            (w.clamp(1, dst_w_i64), h)
        };
        let dx = (dst_w_i64 - fit_w) / 2;
        let dy = (dst_h_i64 - fit_h) / 2;
        [dx as i32, dy as i32, fit_w as i32, fit_h as i32]
    } else {
        [0, 0, dst_w as i32, dst_h as i32]
    };

    Some(PnVkbCropBlit {
        src_part: [sx as i32, sy as i32, sw as i32, sh as i32],
        dst_place,
    })
}

/// Sets the active live-crop rectangle.
///
/// Clears the active crop and returns `false` if `rect` is null, disabled, or invalid.
///
/// # Safety
///
/// `rect` must be null or point to a valid [`PnVkbLiveCropRect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_live_crop_set(rect: *const PnVkbLiveCropRect) -> bool {
    let mut state = LIVE_CROP.lock().unwrap_or_else(PoisonError::into_inner);
    // SAFETY: caller guarantees `rect` is null or readable for one `PnVkbLiveCropRect`.
    let Some(next) = (unsafe { rect.as_ref() }).copied() else {
        *state = PnVkbLiveCropRect::disabled();
        LIVE_CROP_ACTIVE.store(false, Ordering::Release);
        return false;
    };
    if clamp_normalized(next).is_none() {
        *state = PnVkbLiveCropRect::disabled();
        LIVE_CROP_ACTIVE.store(false, Ordering::Release);
        return false;
    }
    *state = next;
    LIVE_CROP_ACTIVE.store(true, Ordering::Release);
    true
}

/// Clears the active live-crop rectangle and disables the fast-path flag.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_live_crop_clear() {
    let mut state = LIVE_CROP.lock().unwrap_or_else(PoisonError::into_inner);
    *state = PnVkbLiveCropRect::disabled();
    LIVE_CROP_ACTIVE.store(false, Ordering::Release);
}

/// Returns whether a valid live-crop rectangle is currently active (single atomic load).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_live_crop_active() -> bool {
    LIVE_CROP_ACTIVE.load(Ordering::Relaxed)
}

/// Resolves the active live crop into `out` when enabled.
///
/// Fast-paths on a single `Relaxed` atomic load without locking when inactive.
///
/// # Safety
///
/// `out` must be null or writable for one [`PnVkbCropBlit`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_live_crop_resolve(
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    bottom_up: bool,
    out: *mut PnVkbCropBlit,
) -> bool {
    if out.is_null() || !LIVE_CROP_ACTIVE.load(Ordering::Relaxed) {
        return false;
    }
    let rect = *LIVE_CROP.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(blit) = resolve_crop(rect, src_w, src_h, dst_w, dst_h, bottom_up) else {
        return false;
    };
    // SAFETY: caller guarantees `out` is non-null and writable for one `PnVkbCropBlit`.
    unsafe { out.write(blit) };
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    // Serialize tests that touch the process-global live-crop state.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn make_rect(x: f32, y: f32, w: f32, h: f32, aspect_fit: u32) -> PnVkbLiveCropRect {
        PnVkbLiveCropRect {
            enabled: 1,
            x,
            y,
            w,
            h,
            aspect_fit,
        }
    }

    #[test]
    fn normal_crop_stretch() {
        let rect = make_rect(0.25, 0.5, 0.5, 0.25, 0);
        let blit = resolve_crop(rect, 1280, 720, 640, 480, false).expect("valid crop");
        assert_eq!(blit.src_part, [320, 360, 640, 180]);
        assert_eq!(blit.dst_place, [0, 0, 640, 480]);
    }

    #[test]
    fn bottom_up_flips_y_cleanly() {
        let rect = make_rect(0.0, 0.0, 0.5, 0.25, 0);
        let top = resolve_crop(rect, 1280, 720, 640, 480, false).expect("top-down");
        let bot = resolve_crop(rect, 1280, 720, 640, 480, true).expect("bottom-up");
        assert_eq!(top.src_part, [0, 0, 640, 180]);
        assert_eq!(bot.src_part, [0, 540, 640, 180]);
    }

    #[test]
    fn clamps_overshoot_and_negative_origin() {
        let rect = make_rect(-0.25, 0.75, 0.5, 0.5, 0);
        let blit = resolve_crop(rect, 1000, 400, 500, 200, false).expect("clamped crop");
        assert_eq!(blit.src_part, [0, 300, 250, 100]);
        assert_eq!(blit.dst_place, [0, 0, 500, 200]);

        let far = make_rect(0.8, 0.0, 0.9, 1.0, 0);
        let blit_far = resolve_crop(far, 1000, 500, 500, 500, false).expect("clamped right");
        assert_eq!(blit_far.src_part, [800, 0, 200, 500]);
    }

    #[test]
    fn rejects_disabled_invalid_and_zero_extents() {
        assert_eq!(
            resolve_crop(PnVkbLiveCropRect::disabled(), 1280, 720, 640, 480, false),
            None
        );
        for bad in [
            make_rect(f32::NAN, 0.0, 0.5, 0.5, 1),
            make_rect(0.0, f32::INFINITY, 0.5, 0.5, 1),
            make_rect(0.0, 0.0, f32::NEG_INFINITY, 0.5, 1),
            make_rect(0.0, 0.0, 0.5, f32::NAN, 1),
            make_rect(0.0, 0.0, 0.0, 0.5, 1),
            make_rect(0.0, 0.0, 0.5, -0.1, 1),
            make_rect(1.0, 0.0, 0.5, 0.5, 1),
            make_rect(-1.0, 0.0, 0.5, 0.5, 1),
            make_rect(0.0, 1.5, 0.5, 0.5, 1),
        ] {
            assert_eq!(resolve_crop(bad, 1280, 720, 640, 480, false), None);
        }

        let ok = make_rect(0.0, 0.0, 0.5, 0.5, 1);
        assert_eq!(resolve_crop(ok, 0, 720, 640, 480, false), None);
        assert_eq!(resolve_crop(ok, 1280, 0, 640, 480, false), None);
        assert_eq!(resolve_crop(ok, 1280, 720, 0, 480, false), None);
        assert_eq!(resolve_crop(ok, 1280, 720, 640, 0, false), None);
    }

    #[test]
    fn rejects_extents_above_i32_max() {
        let ok = make_rect(0.0, 0.0, 1.0, 1.0, 1);
        let over = (i32::MAX as u32) + 1;
        assert_eq!(resolve_crop(ok, over, 720, 640, 480, false), None);
        assert_eq!(resolve_crop(ok, 1280, over, 640, 480, false), None);
        assert_eq!(resolve_crop(ok, 1280, 720, over, 480, false), None);
        assert_eq!(resolve_crop(ok, 1280, 720, 640, over, false), None);
        assert!(resolve_crop(ok, i32::MAX as u32, 720, 640, 480, false).is_some());
    }

    #[test]
    fn aspect_fit_letterboxes_and_pillarboxes() {
        // Wide 2:1 crop (400x200) into square 400x400 target -> letterbox [0, 100, 400, 200].
        let wide = make_rect(0.0, 0.0, 1.0, 0.5, 1);
        let lb = resolve_crop(wide, 400, 400, 400, 400, false).expect("letterbox");
        assert_eq!(lb.dst_place, [0, 100, 400, 200]);

        // Tall 1:2 crop (200x400) into square 400x400 target -> pillarbox [100, 0, 200, 400].
        let tall = make_rect(0.0, 0.0, 0.5, 1.0, 1);
        let pb = resolve_crop(tall, 400, 400, 400, 400, false).expect("pillarbox");
        assert_eq!(pb.dst_place, [100, 0, 200, 400]);

        // Very wide crop into tiny height clamps fit_h >= 1 and stays within dst_h.
        let extreme = make_rect(0.0, 0.0, 1.0, 0.01, 1);
        let ex = resolve_crop(extreme, 1000, 1000, 100, 20, false).expect("clamped min height");
        assert!(ex.dst_place[2] >= 1 && ex.dst_place[3] >= 1);
        assert!(ex.dst_place[0] >= 0 && ex.dst_place[0] + ex.dst_place[2] <= 100);
        assert!(ex.dst_place[1] >= 0 && ex.dst_place[1] + ex.dst_place[3] <= 20);
    }

    #[test]
    fn ffi_set_clear_resolve_roundtrip() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        pn_vkb_live_crop_clear();
        assert!(!pn_vkb_live_crop_active());

        let mut out = PnVkbCropBlit {
            src_part: [0; 4],
            dst_place: [0; 4],
        };
        assert!(!unsafe { pn_vkb_live_crop_resolve(1280, 720, 640, 480, false, &mut out) });
        assert!(!unsafe { pn_vkb_live_crop_set(std::ptr::null()) });
        assert!(!pn_vkb_live_crop_active());

        let rect = make_rect(0.0, 0.0, 0.5, 0.5, 0);
        assert!(unsafe { pn_vkb_live_crop_set(&rect) });
        assert!(pn_vkb_live_crop_active());
        assert!(!unsafe {
            pn_vkb_live_crop_resolve(1280, 720, 640, 480, false, std::ptr::null_mut())
        });
        assert!(unsafe { pn_vkb_live_crop_resolve(1280, 720, 640, 480, false, &mut out) });
        assert_eq!(out.src_part, [0, 0, 640, 360]);
        assert_eq!(out.dst_place, [0, 0, 640, 480]);

        // Disabled rect clears active state and returns false.
        let off = PnVkbLiveCropRect::disabled();
        assert!(!unsafe { pn_vkb_live_crop_set(&off) });
        assert!(!pn_vkb_live_crop_active());

        // Invalid rect clears active state too.
        assert!(unsafe { pn_vkb_live_crop_set(&rect) });
        let invalid = make_rect(0.0, 0.0, f32::NAN, 0.5, 1);
        assert!(!unsafe { pn_vkb_live_crop_set(&invalid) });
        assert!(!pn_vkb_live_crop_active());
    }
}
