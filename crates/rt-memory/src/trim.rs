// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The HAL's memory advice applied: `cache_trim_level` of rt-gpu-hal's adaptive controller (0
//! normal, 1 tight, 2 critical; `pn_hal_live_cache_trim`) shrinks the image cache and holds the
//! background pipeline work.
//!
//! - Level 1: the cache's limit is half the most images it held since the device left normal
//!   memory.
//! - Level 2: a quarter of them, and the pipeline work done ahead (prewarm, optimizer, compute
//!   warm, prefetch; not the prewarm the start counts and waits for) waits between pipelines
//!   ([`bg_hold`]), as all of it does while the app is in the background. The work a frame waits for (the asynchronous builds, the pipeline gate, the
//!   compute lane) never waits for a trim level: a draw that needs its pipeline would wait for it.
//!
//! The base is the most images since the step out of level 0, not the images at each update: a
//! limit of half the images *now* would halve them again at every update until nothing is left,
//! and the images at the step alone may be a loading screen's few. Under a trim level the cache's
//! limit and what the prune keeps are never under its working set (the images the last frames
//! used, `texlimit::keep_ws`; with `DM_VK_IMG_PSI=0` the working set is not kept, as before), but
//! may be under `texlimit::FLOOR`: a game whose images are under the floor (Hogwarts Legacy on a 7.4 GB Adreno
//! 810 phone: 400 to 540 MiB, with lmkd ending it at 1.7 GB RSS) would otherwise never shrink.
//! Back at level 0 the trim is gone and the cache's own rules decide again.
//!
//! `staging_burst_pct` (25 to 100) scales what the upload batches may hold in flight
//! (`DM_VK_UPLOAD_INFLIGHT_MB`, `vka_dev.c` `vka_up_throttle`): [`inflight_cap`].

/// Trim levels.
pub const PN_MEM_TRIM_NONE: u32 = 0;
pub const PN_MEM_TRIM_TIGHT: u32 = 1;
pub const PN_MEM_TRIM_CRITICAL: u32 = 2;

/// Minimum image cache caps kept under trim so small boot-time caches do not collapse
/// while 400 to 540 MiB caches still shrink under real memory pressure.
pub const PN_MEM_TRIM_FLOOR_TIGHT: u64 = 192 << 20;
pub const PN_MEM_TRIM_FLOOR_CRIT: u64 = 128 << 20;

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

/// The trim in force: its level and the image bytes it shrinks from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trim {
    pub level: u32,
    pub base: u64,
}

impl Trim {
    /// The advice at a limit update with `img_bytes` of images and a working set of `ws_bytes`:
    /// the cap on the cache's limit, or none at level 0 and while the cache holds no images yet
    /// (a cap of 0 would read as no limit). Levels above 2 count as 2.
    pub fn update(&mut self, level: u32, img_bytes: u64, ws_bytes: u64) -> Option<u64> {
        let level = level.min(PN_MEM_TRIM_CRITICAL);
        if level == PN_MEM_TRIM_NONE {
            *self = Trim::default();
            return None;
        }
        self.level = level;
        self.base = self.base.max(img_bytes);
        let part = if level == PN_MEM_TRIM_TIGHT {
            self.base / 2
        } else {
            self.base / 4
        };
        let floor = if level == PN_MEM_TRIM_TIGHT {
            PN_MEM_TRIM_FLOOR_TIGHT
        } else {
            PN_MEM_TRIM_FLOOR_CRIT
        };
        (self.base > 0).then_some(part.max(ws_bytes).max(floor))
    }

    /// What the prune keeps at least: the working set under a trim level, else `keep`
    /// (`texlimit::keep_bytes`, never under the floor).
    pub fn keep(&self, ws_bytes: u64, keep: u64) -> u64 {
        if self.level == PN_MEM_TRIM_NONE {
            keep
        } else {
            ws_bytes
        }
    }
}

/// Whether pipeline work waits now: all of it while the app is in the background (`paused`), the
/// work done ahead (`ahead`) also at trim level 2 (the HAL's live value, `trim_level`).
pub fn bg_hold(paused: bool, ahead: bool, trim_level: u32) -> bool {
    paused || (ahead && trim_level >= PN_MEM_TRIM_CRITICAL)
}
