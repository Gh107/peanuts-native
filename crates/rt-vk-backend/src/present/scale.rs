// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Pure aspect-preserving present/swapchain dimension clamping for `DM_VK_PRESENT_SCALE=device`.
//!
//! Exposes the validated downscaling math and C ABI helper [`pn_vkb_present_scale_clamp`] for
//! clamping oversized guest dimensions to the surface size without upscaling. Note that
//! [`super::swapchain`] keeps the swapchain at the panel's aspect ratio (uniform scale) so
//! Android SurfaceFlinger never stretches the buffer across mismatched window dimensions.

/// Clamps oversized guest swapchain or crop dimensions to the Android surface size while
/// preserving aspect ratio when `device_mode` is enabled (`DM_VK_PRESENT_SCALE=device`).
///
/// Never upscales: if `guest_w <= surface_w && guest_h <= surface_h`, returns `[guest_w, guest_h]`
/// unchanged. Also returns `[guest_w, guest_h]` unchanged when `device_mode` is `false` or when
/// any extent is `0`.
pub fn clamp_present_scale(
    guest_w: u32,
    guest_h: u32,
    surface_w: u32,
    surface_h: u32,
    device_mode: bool,
) -> [u32; 2] {
    if !device_mode || guest_w == 0 || guest_h == 0 || surface_w == 0 || surface_h == 0 {
        return [guest_w, guest_h];
    }
    if guest_w <= surface_w && guest_h <= surface_h {
        return [guest_w, guest_h];
    }
    // Compare guest_w / guest_h vs surface_w / surface_h in u128 to avoid overflow.
    let lhs = u128::from(guest_w) * u128::from(surface_h);
    let rhs = u128::from(surface_w) * u128::from(guest_h);
    if lhs >= rhs {
        let h = ((u128::from(guest_h) * u128::from(surface_w) + u128::from(guest_w) / 2)
            / u128::from(guest_w)) as u32;
        [surface_w, h.clamp(1, surface_h)]
    } else {
        let w = ((u128::from(guest_w) * u128::from(surface_h) + u128::from(guest_h) / 2)
            / u128::from(guest_h)) as u32;
        [w.clamp(1, surface_w), surface_h]
    }
}

/// Computes aspect-preserving target dimensions capped at `(surface_w, surface_h)` when
/// `device_mode` is true (`DM_VK_PRESENT_SCALE=device`).
///
/// Writes the resulting dimensions to `out_w` and `out_h` and returns `true` when the output was
/// clamped down from `(guest_w, guest_h)`. Returns `false` if pointers are null or unchanged.
///
/// # Safety
///
/// `out_w` and `out_h` must be null or valid writable pointers to `u32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_present_scale_clamp(
    guest_w: u32,
    guest_h: u32,
    surface_w: u32,
    surface_h: u32,
    device_mode: bool,
    out_w: *mut u32,
    out_h: *mut u32,
) -> bool {
    if out_w.is_null() || out_h.is_null() {
        return false;
    }
    let [w, h] = clamp_present_scale(guest_w, guest_h, surface_w, surface_h, device_mode);
    // SAFETY: caller guarantees `out_w` and `out_h` are non-null and writable for one `u32`.
    unsafe {
        out_w.write(w);
        out_h.write(h);
    }
    w != guest_w || h != guest_h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_mode_leaves_dimensions_untouched() {
        assert_eq!(
            clamp_present_scale(2560, 1440, 1920, 1080, false),
            [2560, 1440]
        );
        assert_eq!(
            clamp_present_scale(3840, 2160, 1920, 1080, false),
            [3840, 2160]
        );
    }

    #[test]
    fn never_upscales_below_or_equal_to_panel() {
        assert_eq!(
            clamp_present_scale(1280, 720, 1920, 1080, true),
            [1280, 720]
        );
        assert_eq!(
            clamp_present_scale(1920, 1080, 1920, 1080, true),
            [1920, 1080]
        );
        assert_eq!(clamp_present_scale(960, 540, 1920, 1080, true), [960, 540]);
    }

    #[test]
    fn clamps_oot_remake_1440p_and_4k_to_1080p() {
        assert_eq!(
            clamp_present_scale(2560, 1440, 1920, 1080, true),
            [1920, 1080]
        );
        assert_eq!(
            clamp_present_scale(3840, 2160, 1920, 1080, true),
            [1920, 1080]
        );
    }

    #[test]
    fn preserves_aspect_for_wider_and_taller_guests() {
        // 2:1 guest on 16:9 panel -> fit width 1920 -> height 960.
        assert_eq!(
            clamp_present_scale(3000, 1500, 1920, 1080, true),
            [1920, 960]
        );
        // 4:3 guest taller than 16:9 panel -> fit height 1080 -> width 1440.
        assert_eq!(
            clamp_present_scale(1600, 1200, 1920, 1080, true),
            [1440, 1080]
        );
        // Portrait panel / ultrawide guest clamped to >= 1 px.
        assert_eq!(clamp_present_scale(10000, 10, 100, 100, true), [100, 1]);
        assert_eq!(clamp_present_scale(10, 10000, 100, 100, true), [1, 100]);
    }

    #[test]
    fn zero_and_max_extents_are_safe() {
        assert_eq!(clamp_present_scale(0, 1440, 1920, 1080, true), [0, 1440]);
        assert_eq!(clamp_present_scale(2560, 0, 1920, 1080, true), [2560, 0]);
        assert_eq!(clamp_present_scale(2560, 1440, 0, 1080, true), [2560, 1440]);
        assert_eq!(clamp_present_scale(2560, 1440, 1920, 0, true), [2560, 1440]);
        assert_eq!(
            clamp_present_scale(u32::MAX, u32::MAX, 1920, 1080, true),
            [1080, 1080]
        );
    }

    #[test]
    fn ffi_roundtrip_and_null_guards() {
        let mut w = 0u32;
        let mut h = 0u32;
        assert!(!unsafe {
            pn_vkb_present_scale_clamp(2560, 1440, 1920, 1080, true, std::ptr::null_mut(), &mut h)
        });
        assert!(!unsafe {
            pn_vkb_present_scale_clamp(2560, 1440, 1920, 1080, true, &mut w, std::ptr::null_mut())
        });
        assert!(unsafe {
            pn_vkb_present_scale_clamp(2560, 1440, 1920, 1080, true, &mut w, &mut h)
        });
        assert_eq!([w, h], [1920, 1080]);
        assert!(!unsafe {
            pn_vkb_present_scale_clamp(1280, 720, 1920, 1080, true, &mut w, &mut h)
        });
        assert_eq!([w, h], [1280, 720]);
        assert!(!unsafe {
            pn_vkb_present_scale_clamp(2560, 1440, 1920, 1080, false, &mut w, &mut h)
        });
        assert_eq!([w, h], [2560, 1440]);
    }
}
