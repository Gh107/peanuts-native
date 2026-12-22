// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Panel refresh-grid estimation, pacing-period fitting, frame-rate cap voting,
//! and desired-present-time grid chaining for the Android Vulkan present path
//! (`vka_present.c`).

/// Minimum believable refresh period in nanoseconds (5 ms, 200 Hz).
pub const PN_HAL_PANEL_MIN_NS: u64 = 5_000_000;

/// Maximum believable refresh period in nanoseconds (25 ms, 40 Hz).
pub const PN_HAL_PANEL_MAX_NS: u64 = 25_000_000;

/// Unbroken refresh readings required before the first period estimate is exposed.
pub const PN_HAL_PANEL_FIRST: u32 = 32;

/// Refreshes spanned by each estimation block.
pub const PN_HAL_PANEL_BLOCK: u32 = 256;

/// Consecutive off-grid readings that trigger a reset of the current estimate.
pub const PN_HAL_PANEL_BAD: u32 = 8;

/// Maximum refresh count between two samples before treating the interval as a pause.
pub const PN_HAL_PANEL_GAP: u32 = 8;

/// State for estimating the display panel's actual refresh period and phase from
/// `VK_GOOGLE_display_timing` present timestamps.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PnHalPanel {
    /// Driver-reported refresh period (`vkGetRefreshCycleDurationGOOGLE`), in ns.
    pub seed: u64,
    /// Estimated panel refresh period in ns (`0` = no estimate yet).
    pub period: u64,
    /// Newest on-grid actual present timestamp (the grid's phase).
    pub last: u64,
    /// First present timestamp of the current measurement block.
    pub t0: u64,
    /// Refreshes accumulated since `t0`.
    pub n: u32,
    /// Completed blocks measured since the last reset.
    pub blocks: u32,
    /// Consecutive readings that fell off the grid.
    pub bad: u32,
    /// Number of times an active estimate was dropped.
    pub resets: u32,
}

/// State for chaining desired present timestamps on the measured panel grid.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PnHalPanelGrid {
    /// Most recently assigned desired present timestamp on the grid.
    pub last: u64,
}

fn absdiff_impl(a: u64, b: u64) -> u64 {
    a.abs_diff(b)
}

fn reset_impl(p: &mut PnHalPanel, t: u64) {
    p.period = 0;
    p.last = t;
    p.t0 = t;
    p.n = 0;
    p.blocks = 0;
    p.bad = 0;
}

fn same_mode_impl(was_ns: u64, now_ns: u64) -> bool {
    was_ns != 0 && u128::from(absdiff_impl(was_ns, now_ns)) * 100 < u128::from(was_ns) * 3
}

fn fit_impl(period_ns: u64, panel_ns: u64) -> u64 {
    if panel_ns == 0 || period_ns == 0 {
        return period_ns;
    }
    let n = period_ns.saturating_add(panel_ns / 2) / panel_ns;
    if n >= 1 {
        let fitted = n.saturating_mul(panel_ns);
        if u128::from(absdiff_impl(fitted, period_ns)) * 100 <= u128::from(period_ns) * 2 {
            return fitted;
        }
    }
    period_ns
}

fn near_impl(anchor: u64, r: u64, t: u64) -> u64 {
    if r == 0 {
        return anchor;
    }
    if t >= anchor {
        let step = (t - anchor).saturating_add(r / 2) / r;
        anchor.saturating_add(step.saturating_mul(r))
    } else {
        let back = ((anchor - t).saturating_add(r / 2) / r).saturating_mul(r);
        if anchor > back { anchor - back } else { anchor }
    }
}

fn up_impl(anchor: u64, r: u64, t: u64) -> u64 {
    if r == 0 {
        return anchor;
    }
    if t >= anchor {
        let step = (t - anchor).saturating_add(r - 1) / r;
        anchor.saturating_add(step.saturating_mul(r))
    } else {
        anchor - ((anchor - t) / r) * r
    }
}

fn hold_impl(period_ns: u64, r: u64) -> u32 {
    if r == 0 || period_ns == 0 {
        return 0;
    }
    let n = period_ns.saturating_add(r / 2) / r;
    if (1..=64).contains(&n)
        && u128::from(absdiff_impl(n.saturating_mul(r), period_ns)) * 100 <= u128::from(r) * 15
    {
        n as u32
    } else {
        0
    }
}

/// Return the absolute difference `|a - b|`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_panel_absdiff(a: u64, b: u64) -> u64 {
    absdiff_impl(a, b)
}

/// Clear the estimated period and current block state, setting `last` and `t0` to `t`.
/// Does nothing if `p` is null.
///
/// # Safety
/// `p` must be null or point to a valid, writable [`PnHalPanel`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_panel_reset(p: *mut PnHalPanel, t: u64) {
    if p.is_null() {
        return;
    }
    // SAFETY: caller guarantees `p` is valid and writable when non-null.
    reset_impl(unsafe { &mut *p }, t);
}

/// Return `1` when two driver-reported refresh periods belong to the same panel mode
/// (within 3% of the earlier reading), or `0` otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_panel_same_mode(was_ns: u64, now_ns: u64) -> i32 {
    i32::from(same_mode_impl(was_ns, now_ns))
}

/// Update the panel estimator with a driver-reported refresh period in ns.
///
/// Readings outside [`PN_HAL_PANEL_MIN_NS`]..=[`PN_HAL_PANEL_MAX_NS`] clear the seed and
/// reset the estimate. Same-mode readings keep an existing estimate; when no estimate
/// exists yet, the newer same-mode reading replaces the seed. A mode change resets state.
/// Does nothing if `p` is null.
///
/// # Safety
/// `p` must be null or point to a valid, writable [`PnHalPanel`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_panel_seed(p: *mut PnHalPanel, refresh_ns: u64) {
    if p.is_null() {
        return;
    }
    // SAFETY: caller guarantees `p` is valid and writable when non-null.
    let p = unsafe { &mut *p };
    if !(PN_HAL_PANEL_MIN_NS..=PN_HAL_PANEL_MAX_NS).contains(&refresh_ns) {
        if p.seed != 0 {
            p.seed = 0;
            reset_impl(p, 0);
        }
        return;
    }
    if same_mode_impl(p.seed, refresh_ns) {
        if p.period == 0 {
            p.seed = refresh_ns;
        }
        return;
    }
    p.seed = refresh_ns;
    reset_impl(p, 0);
}

/// Feed one actual present timestamp (in ns, display report order) into the panel estimator.
///
/// Returns `1` when an estimate was dropped at this reading (signaling the caller to poll
/// the driver's refresh period again), or `0` otherwise. Returns `0` if `p` is null.
///
/// # Safety
/// `p` must be null or point to a valid, writable [`PnHalPanel`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_panel_sample(p: *mut PnHalPanel, t: u64) -> i32 {
    if p.is_null() {
        return 0;
    }
    // SAFETY: caller guarantees `p` is valid and writable when non-null.
    let p = unsafe { &mut *p };
    if t == 0 || p.seed == 0 {
        return 0;
    }
    if p.last == 0 {
        p.last = t;
        p.t0 = t;
        p.n = 0;
        return 0;
    }
    if t <= p.last {
        return 0;
    }
    let ref_ns = if p.period != 0 { p.period } else { p.seed };
    let d = t - p.last;
    let k = d.saturating_add(ref_ns / 2) / ref_ns;
    if k > u64::from(PN_HAL_PANEL_GAP) {
        p.last = t;
        p.t0 = t;
        p.n = 0;
        p.bad = 0;
        return 0;
    }
    if k < 1 || absdiff_impl(d, k.saturating_mul(ref_ns)) > ref_ns / 16 {
        p.bad = p.bad.saturating_add(1);
        if p.bad < PN_HAL_PANEL_BAD {
            return 0;
        }
        let had = p.period != 0;
        reset_impl(p, t);
        p.resets = p.resets.saturating_add(u32::from(had));
        return 1;
    }
    p.bad = 0;
    p.last = t;
    p.n = p.n.saturating_add(k as u32);
    if p.n < PN_HAL_PANEL_FIRST {
        return 0;
    }
    let est = (t - p.t0) / u64::from(p.n);
    if !(PN_HAL_PANEL_MIN_NS..=PN_HAL_PANEL_MAX_NS).contains(&est) {
        reset_impl(p, t);
        return 0;
    }
    if p.blocks == 0 {
        p.period = est;
    }
    if p.n < PN_HAL_PANEL_BLOCK {
        return 0;
    }
    if p.blocks != 0 && u128::from(absdiff_impl(est, p.period)) * 200 > u128::from(p.period) {
        reset_impl(p, t);
        p.resets = p.resets.saturating_add(1);
        return 1;
    }
    if p.blocks != 0 {
        p.period = (p.period + est).div_ceil(2);
    }
    p.blocks = p.blocks.saturating_add(1);
    p.t0 = t;
    p.n = 0;
    0
}

/// Fit `period_ns` to the nearest whole number of `panel_ns` refreshes when within 2%,
/// otherwise return `period_ns` unchanged.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_panel_fit(period_ns: u64, panel_ns: u64) -> u64 {
    fit_impl(period_ns, panel_ns)
}

/// Return the pacing clock period in ns: whole panel refreshes via [`pn_hal_panel_fit`]
/// when `panel_ns != 0`, `on != 0`, and `local_play == 0`; otherwise `period_ns`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_panel_tick(
    period_ns: u64,
    panel_ns: u64,
    on: i32,
    local_play: i32,
) -> u64 {
    if panel_ns != 0 && on != 0 && local_play == 0 {
        fit_impl(period_ns, panel_ns)
    } else {
        period_ns
    }
}

/// Return the grid point `anchor + i * r` nearest to `t` (returns `anchor` when `r == 0`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_panel_near(anchor: u64, r: u64, t: u64) -> u64 {
    near_impl(anchor, r, t)
}

/// Return the first grid point `anchor + i * r` at or after `t` (returns `anchor` when `r == 0`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_panel_up(anchor: u64, r: u64, t: u64) -> u64 {
    up_impl(anchor, r, t)
}

/// Count how many refreshes of `refresh_ms` each of the `n` on-screen intervals `iv_ms` lasted, into
/// `out`: `[0]` no timing (`0` or NaN), `[1..=4]` shown for 1 / 2 / 3 / 4 or more refreshes, `[5]`
/// discarded (negative). Clears `out` first; does nothing more if `iv_ms` is null.
///
/// # Safety
/// `iv_ms` must be null or point to `n` readable `f64`s; `out` must be null or point to 6 writable
/// `u32`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_panel_spread(
    iv_ms: *const f64,
    n: u32,
    refresh_ms: f64,
    out: *mut u32,
) {
    if out.is_null() {
        return;
    }
    // SAFETY: caller guarantees 6 writable `u32`s when non-null.
    let out = unsafe { std::slice::from_raw_parts_mut(out, 6) };
    out.fill(0);
    if iv_ms.is_null() {
        return;
    }
    // SAFETY: caller guarantees `n` readable `f64`s when non-null.
    for &iv in unsafe { std::slice::from_raw_parts(iv_ms, n as usize) } {
        let slot = if iv < 0.0 {
            5
        } else if iv > 0.0 {
            (iv / refresh_ms + 0.5).floor().clamp(1.0, 4.0) as usize
        } else {
            0
        };
        out[slot] += 1;
    }
}

/// Return the frame-rate period to vote for a game capped at `lim` fps on a panel
/// refreshing every `refresh_ns` ns (`0` = unknown).
///
/// When the game runs at its cap (`period * lim < 1.05`) and the cap's period is not
/// within 0.02 refresh of a whole number of refreshes, votes `1.0 / 120.0` (120 Hz).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_panel_cap_vote(period: f64, lim: i32, refresh_ns: u64) -> f64 {
    if lim <= 0 || refresh_ns == 0 || period * f64::from(lim) >= 1.05 {
        return period;
    }
    let r = 1e9 / f64::from(lim) / (refresh_ns as f64);
    let d = r - ((r + 0.5) as i64 as f64);
    if d > 0.02 || d < -0.02 {
        1.0 / 120.0
    } else {
        period
    }
}

/// Return how many refreshes `period_ns` holds an image when within 0.15 refresh of a
/// whole number in `1..=64`, or `0` otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_panel_hold(period_ns: u64, r: u64) -> u32 {
    hold_impl(period_ns, r)
}

/// Advance the desired-present-time chain using the compositor's queue deadline.
///
/// Sets `*late` (when non-null) to `1` if an active chain missed its deadline or drifted
/// more than eight holds ahead and had to restart from `now + max(deadline_ns, r / 2)`,
/// or `0` otherwise. Returns `0` and clears `g->last` when no whole hold fits, `anchor`
/// is `0`, or `g` is null.
///
/// # Safety
/// `g` must be null or point to a valid, writable [`PnHalPanelGrid`].
/// `late` must be null or point to a valid, writable `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_panel_grid_next_deadline(
    g: *mut PnHalPanelGrid,
    anchor: u64,
    r: u64,
    period_ns: u64,
    now: u64,
    deadline_ns: u64,
    late: *mut i32,
) -> u64 {
    if !late.is_null() {
        // SAFETY: caller guarantees `late` is valid and writable when non-null.
        unsafe { *late = 0 };
    }
    if g.is_null() {
        return 0;
    }
    // SAFETY: caller guarantees `g` is valid and writable when non-null.
    let grid = unsafe { &mut *g };
    let hold = hold_impl(period_ns, r);
    if hold == 0 || anchor == 0 {
        grid.last = 0;
        return 0;
    }
    let lead = if deadline_ns > r / 2 {
        deadline_ns
    } else {
        r / 2
    };
    let first = now.saturating_add(lead);
    let hold_r = u64::from(hold).saturating_mul(r);
    let mut t = if grid.last != 0 {
        near_impl(anchor, r, grid.last.saturating_add(hold_r))
    } else {
        0
    };
    if t < first || t > first.saturating_add(8u64.saturating_mul(hold_r)) {
        if !late.is_null() {
            // SAFETY: caller guarantees `late` is valid and writable when non-null.
            unsafe { *late = i32::from(grid.last != 0) };
        }
        t = up_impl(anchor, r, first);
    }
    grid.last = t;
    t
}

/// Advance the desired-present-time chain using the half-refresh fallback lead
/// (`deadline_ns = 0`).
///
/// # Safety
/// `g` must be null or point to a valid, writable [`PnHalPanelGrid`].
/// `late` must be null or point to a valid, writable `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_panel_grid_next(
    g: *mut PnHalPanelGrid,
    anchor: u64,
    r: u64,
    period_ns: u64,
    now: u64,
    late: *mut i32,
) -> u64 {
    // SAFETY: preconditions match `pn_hal_panel_grid_next_deadline`.
    unsafe { pn_hal_panel_grid_next_deadline(g, anchor, r, period_ns, now, 0, late) }
}
