// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Swapchain acquire-timeout recovery and picture-fit rectangle policy for the
//! Android Vulkan present path (`vka_present.c`).

/// Consecutive `VK_TIMEOUT` acquire results before recreating the swapchain.
pub const PN_HAL_ACQ_TIMEOUTS: i32 = 3;

/// `VkPresentModeKHR` value for `VK_PRESENT_MODE_MAILBOX_KHR`.
pub const PN_VK_PRESENT_MODE_MAILBOX_KHR: u32 = 1;

/// `VkPresentModeKHR` value for `VK_PRESENT_MODE_FIFO_KHR`.
pub const PN_VK_PRESENT_MODE_FIFO_KHR: u32 = 2;

/// Select the swapchain present mode (`VkPresentModeKHR`).
///
/// Returns [`PN_VK_PRESENT_MODE_MAILBOX_KHR`] (`1`) only when both requested
/// and supported by the surface; otherwise returns [`PN_VK_PRESENT_MODE_FIFO_KHR`] (`2`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_pick_present_mode(want_mailbox: bool, has_mailbox: bool) -> u32 {
    if want_mailbox && has_mailbox {
        PN_VK_PRESENT_MODE_MAILBOX_KHR
    } else {
        PN_VK_PRESENT_MODE_FIFO_KHR
    }
}

/// Track consecutive `VK_TIMEOUT` results from `vkAcquireNextImageKHR`.
///
/// Resets `*n` to `0` when `timed_out` is `false`. Otherwise increments `*n`
/// (saturating on overflow); once `*n` reaches [`PN_HAL_ACQ_TIMEOUTS`], resets
/// `*n` to `0` and returns `true` so the caller recreates the swapchain.
/// Returns `false` if `n` is null.
///
/// # Safety
/// `n` must be null or point to a valid, writable `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_acq_timeout(n: *mut i32, timed_out: bool) -> bool {
    if n.is_null() {
        return false;
    }
    // SAFETY: caller guarantees `n` is valid and writable when non-null.
    let count = unsafe { &mut *n };
    if !timed_out {
        *count = 0;
        return false;
    }
    *count = count.saturating_add(1);
    if *count < PN_HAL_ACQ_TIMEOUTS {
        return false;
    }
    *count = 0;
    true
}

/// Normalize a picture-size percentage into `[50, 100]`.
///
/// Values `<= 0` or `> 100` mean unset and resolve to `100`; values in
/// `1..50` clamp up to `50`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_fit_size(pct: i32) -> i32 {
    if pct <= 0 || pct > 100 {
        100
    } else if pct < 50 {
        50
    } else {
        pct
    }
}

/// Compute the destination rectangle `[x, y, w, h]` for the presented picture
/// within a display of size `ew x eh` from a source crop of size `cw x ch`.
///
/// Fit (the default) preserves the crop's aspect ratio at the largest size that
/// fits inside `ew x eh`; `stretch` fills the whole display; `size_pct` (normalized
/// by [`pn_hal_fit_size`]) then scales the rectangle; and `(place_x, place_y)`
/// place it in the free space in `1/10000` units (`5000` = centred).
/// Does nothing if `out_r` is null.
///
/// # Safety
/// `out_r` must be null or point to at least 4 writable `i32` elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_fit_rect(
    ew: i32,
    eh: i32,
    cw: i32,
    ch: i32,
    stretch: bool,
    size_pct: i32,
    place_x: i32,
    place_y: i32,
    out_r: *mut i32,
) {
    if out_r.is_null() {
        return;
    }
    let cw = if cw <= 0 { 1 } else { cw };
    let ch = if ch <= 0 { 1 } else { ch };
    let pct = pn_hal_fit_size(size_pct);
    let (mut dw, mut dh) = if stretch {
        (ew, eh)
    } else {
        let sx = f64::from(ew) / f64::from(cw);
        let sy = f64::from(eh) / f64::from(ch);
        let s = if sx < sy { sx } else { sy };
        let w = (f64::from(cw) * s + 0.5) as i32;
        let h = (f64::from(ch) * s + 0.5) as i32;
        (w.min(ew), h.min(eh))
    };
    if pct < 100 {
        dw = (i64::from(dw) * i64::from(pct) / 100) as i32;
        dh = (i64::from(dh) * i64::from(pct) / 100) as i32;
    }
    dw = dw.max(1);
    dh = dh.max(1);
    let x = (i64::from(ew - dw) * i64::from(place_x) / 10000) as i32;
    let y = (i64::from(eh - dh) * i64::from(place_y) / 10000) as i32;
    // SAFETY: caller guarantees `out_r` points to at least 4 writable `i32`s when non-null.
    unsafe {
        *out_r = x;
        *out_r.add(1) = y;
        *out_r.add(2) = dw;
        *out_r.add(3) = dh;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Mirrors the nine arguments of `pn_hal_fit_rect`, so each case reads as its C call did.
    #[allow(clippy::too_many_arguments)]
    fn fit(
        ew: i32,
        eh: i32,
        cw: i32,
        ch: i32,
        stretch: bool,
        size_pct: i32,
        place_x: i32,
        place_y: i32,
    ) -> [i32; 4] {
        let mut r = [-1; 4];
        // SAFETY: `r` has 4 writable `i32` elements.
        unsafe {
            pn_hal_fit_rect(ew, eh, cw, ch, stretch, size_pct, place_x, place_y, r.as_mut_ptr());
        }
        r
    }

    #[test]
    fn pick_present_mode_truth_table() {
        assert_eq!(pn_hal_pick_present_mode(false, false), PN_VK_PRESENT_MODE_FIFO_KHR);
        assert_eq!(pn_hal_pick_present_mode(false, true), PN_VK_PRESENT_MODE_FIFO_KHR);
        assert_eq!(pn_hal_pick_present_mode(true, false), PN_VK_PRESENT_MODE_FIFO_KHR);
        assert_eq!(pn_hal_pick_present_mode(true, true), PN_VK_PRESENT_MODE_MAILBOX_KHR);
    }

    #[test]
    fn acq_timeout_null_returns_false() {
        // SAFETY: null pointer is explicitly handled.
        assert!(!unsafe { pn_hal_acq_timeout(core::ptr::null_mut(), false) });
        // SAFETY: null pointer is explicitly handled.
        assert!(!unsafe { pn_hal_acq_timeout(core::ptr::null_mut(), true) });
    }

    #[test]
    fn acq_timeout_non_timeouts_stay_zero() {
        let mut n = 0;
        let mut made = 0;
        for _ in 0..1000 {
            // SAFETY: `n` is a valid mutable local.
            made += i32::from(unsafe { pn_hal_acq_timeout(&mut n, false) });
        }
        assert_eq!(made, 0);
        assert_eq!(n, 0);
    }

    #[test]
    fn acq_timeout_triggers_at_threshold_and_resets() {
        let mut n = 0;
        for i in 1..PN_HAL_ACQ_TIMEOUTS {
            // SAFETY: `n` is a valid mutable local.
            assert!(
                !unsafe { pn_hal_acq_timeout(&mut n, true) },
                "timeout {i} of {PN_HAL_ACQ_TIMEOUTS} should not recreate"
            );
            assert_eq!(n, i);
        }
        // SAFETY: `n` is a valid mutable local.
        assert!(unsafe { pn_hal_acq_timeout(&mut n, true) });
        assert_eq!(n, 0);

        let mut made = 0;
        for _ in 0..(10 * PN_HAL_ACQ_TIMEOUTS) {
            // SAFETY: `n` is a valid mutable local.
            made += i32::from(unsafe { pn_hal_acq_timeout(&mut n, true) });
        }
        assert_eq!(made, 10);
        assert_eq!(n, 0);
    }

    #[test]
    fn acq_timeout_interleaved_success_resets_streak() {
        let mut n = 0;
        let mut made = 0;
        for i in 0..100 {
            let timed_out = i % PN_HAL_ACQ_TIMEOUTS != 0;
            // SAFETY: `n` is a valid mutable local.
            made += i32::from(unsafe { pn_hal_acq_timeout(&mut n, timed_out) });
        }
        assert_eq!(made, 0);

        // Non-timeout resets a near-threshold streak immediately.
        n = PN_HAL_ACQ_TIMEOUTS - 1;
        // SAFETY: `n` is a valid mutable local.
        assert!(!unsafe { pn_hal_acq_timeout(&mut n, false) });
        assert_eq!(n, 0);
        // SAFETY: `n` is a valid mutable local.
        assert!(!unsafe { pn_hal_acq_timeout(&mut n, true) });
        assert_eq!(n, 1);
    }

    #[test]
    fn acq_timeout_saturates_at_i32_max() {
        let mut n = i32::MAX;
        // SAFETY: `n` is a valid mutable local.
        assert!(unsafe { pn_hal_acq_timeout(&mut n, true) });
        assert_eq!(n, 0);
    }

    #[test]
    fn fit_size_clamps_and_normalizes() {
        assert_eq!(pn_hal_fit_size(-10), 100);
        assert_eq!(pn_hal_fit_size(0), 100);
        assert_eq!(pn_hal_fit_size(1), 50);
        assert_eq!(pn_hal_fit_size(40), 50);
        assert_eq!(pn_hal_fit_size(49), 50);
        assert_eq!(pn_hal_fit_size(50), 50);
        assert_eq!(pn_hal_fit_size(75), 75);
        assert_eq!(pn_hal_fit_size(100), 100);
        assert_eq!(pn_hal_fit_size(101), 100);
        assert_eq!(pn_hal_fit_size(120), 100);
    }

    #[test]
    fn fit_rect_picture_fit_parity() {
        // 16:9 on 20:9 display
        assert_eq!(fit(2400, 1080, 1920, 1080, false, 100, 5000, 5000), [240, 0, 1920, 1080]);
        assert_eq!(fit(2400, 1080, 1920, 1080, false, 100, 0, 5000), [0, 0, 1920, 1080]);
        assert_eq!(fit(2400, 1080, 1920, 1080, false, 100, 10000, 5000), [480, 0, 1920, 1080]);

        // 16:9 on 4:3 display
        assert_eq!(fit(1200, 900, 1920, 1080, false, 100, 5000, 5000), [0, 112, 1200, 675]);
        assert_eq!(fit(1200, 900, 1920, 1080, false, 100, 5000, 0), [0, 0, 1200, 675]);
        assert_eq!(fit(1200, 900, 1920, 1080, false, 100, 5000, 10000), [0, 225, 1200, 675]);

        // Stretch fills display at 100%, shrinks at < 100%
        assert_eq!(fit(1200, 900, 1920, 1080, true, 100, 5000, 5000), [0, 0, 1200, 900]);
        assert_eq!(fit(1200, 900, 1920, 1080, true, 50, 5000, 5000), [300, 225, 600, 450]);
        assert_eq!(fit(2400, 1080, 1920, 1080, true, 75, 0, 10000), [0, 270, 1800, 810]);

        // Size percentages: 0, 40, 50, 75, 80, 100, 120
        assert_eq!(fit(2400, 1080, 1920, 1080, false, 0, 5000, 5000), [240, 0, 1920, 1080]);
        assert_eq!(fit(2400, 1080, 1920, 1080, false, 40, 5000, 5000), [720, 270, 960, 540]);
        assert_eq!(fit(2400, 1080, 1920, 1080, false, 50, 5000, 5000), [720, 270, 960, 540]);
        assert_eq!(fit(2400, 1080, 1920, 1080, false, 75, 5000, 5000), [480, 135, 1440, 810]);
        assert_eq!(fit(2400, 1080, 1920, 1080, false, 80, 5000, 5000), [432, 108, 1536, 864]);
        assert_eq!(fit(2400, 1080, 1920, 1080, false, 80, 5000, 0), [432, 0, 1536, 864]);
        assert_eq!(fit(2400, 1080, 1920, 1080, false, 80, 10000, 10000), [864, 216, 1536, 864]);
        assert_eq!(fit(2400, 1080, 1920, 1080, false, 120, 5000, 5000), [240, 0, 1920, 1080]);
    }

    #[test]
    fn fit_rect_degenerate_crop_and_null_out() {
        let r0 = fit(1920, 1080, 0, 0, false, 100, 5000, 5000);
        assert!(r0[2] >= 1 && r0[2] <= 1920);
        assert!(r0[3] >= 1 && r0[3] <= 1080);
        assert_eq!(r0, [420, 0, 1080, 1080]);

        let r_neg = fit(1920, 1080, -16, -9, false, 100, 5000, 5000);
        assert_eq!(r_neg, [420, 0, 1080, 1080]);

        // Zero-sized display clamps output dimensions to at least 1x1.
        let r_zero_disp = fit(0, 0, 1920, 1080, false, 100, 5000, 5000);
        assert_eq!(r_zero_disp[2], 1);
        assert_eq!(r_zero_disp[3], 1);

        // SAFETY: null output pointer is explicitly ignored.
        unsafe {
            pn_hal_fit_rect(2400, 1080, 1920, 1080, false, 100, 5000, 5000, core::ptr::null_mut());
        }
    }

    #[test]
    #[ignore]
    fn print_fit_grid() {
        let views = [(2400, 1080), (1920, 1080), (1200, 900), (2208, 1840), (1080, 2400)];
        let sizes = [100, 95, 80, 50, 10, 0];
        let places = [0, 5000, 10000];
        for &(ew, eh) in &views {
            for st in 0..=1 {
                for &sz in &sizes {
                    for &p in &places {
                        let r = fit(ew, eh, 1920, 1080, st != 0, sz, p, p);
                        println!(
                            "GRID {ew} {eh} {st} {sz} {p} {} {} {} {}",
                            r[0], r[1], r[2], r[3]
                        );
                    }
                }
            }
        }
    }
}
