// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The HAL's memory advice applied to the work around the frame: `cache_trim_level` of rt-gpu-hal's adaptive controller (0
//! normal, 1 tight, 2 critical; `pn_hal_live_cache_trim`). At level 2 the pipeline work done ahead (prewarm, optimizer,
//! compute warm, prefetch; not the prewarm the start counts and waits for) waits between pipelines ([`bg_hold`]), as all of
//! it does while the app is in the background. The work a frame waits for (the asynchronous builds, the pipeline gate, the
//! compute lane) never waits for a trim level: a draw that needs its pipeline would wait for it. What the texture cache
//! gives back under a trim level is `rt-texture`'s (`texlimit`).
//!
//! `staging_burst_pct` (25 to 100) scales what the upload batches may hold in flight
//! (`DM_VK_UPLOAD_INFLIGHT_MB`, `vka_dev.c` `vka_up_throttle`): [`inflight_cap`].

/// The trim level at which work done ahead waits.
pub const PN_MEM_TRIM_CRITICAL: u32 = 2;

/// The bytes of staging the upload batches may hold in flight: `cap_mb` MiB scaled by the HAL's
/// `staging_burst_pct` (0: not known, the whole cap; over 100 counts as 100), never under 16 MiB.
pub fn inflight_cap(cap_mb: f64, burst_pct: u32) -> f64 {
    let pct = if burst_pct == 0 {
        100
    } else {
        burst_pct.min(100)
    };
    let cap = cap_mb.max(0.0) * 1048576.0;
    (cap * f64::from(pct) / 100.0).max(cap.min(16.0 * 1048576.0))
}

/// Whether pipeline work waits now: all of it while the app is in the background (`paused`), the
/// work done ahead (`ahead`) also at trim level 2 (the HAL's live value, `trim_level`).
pub fn bg_hold(paused: bool, ahead: bool, trim_level: u32) -> bool {
    paused || (ahead && trim_level >= PN_MEM_TRIM_CRITICAL)
}
