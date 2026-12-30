// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Limit and pressure rules based on igawa6's C implementation (vka_texlimit.h); the superseded-image rule on bryan-era24's dead-image sweep (vka_tex.c).
//! The texture cache's size and eviction policy: the rules `rt-vk-backend` `texture/limit.rs` goes by. How much memory there
//! is and how hard the system stalls on it comes in as values ([`PnTexLimitIn`]).
//!
//! The limit is the most image memory the device can hold without pushing the game or the system
//! out of RAM: the images' own bytes plus what the process could still allocate (the smaller of
//! MemAvailable less a reserve and the image heap's budget less what else uses that heap), never
//! under a floor, and no more than what is not the working set while the system stalls on memory.
//! Eviction is least recently used first, uploadable images before GPU-written ones, and never
//! takes an image used in the current or the previous frame, one that is held, or one whose last
//! submission is not done.
//!
//! The HAL's memory advice (`cache_trim_level` of rt-gpu-hal's adaptive controller and Android's `onTrimMemory`: 0 normal,
//! 1 tight, 2 critical) shrinks the cache further ([`PnTexTrim`]), but only by what is missing until the advice ends
//! ([`PnTexLimitIn::relief`]), and at most to half the images it held since the device left normal memory, at level 2 to a
//! quarter. The base is the most images since the step out of level 0, not the images at each update: a limit of half the
//! images *now* would halve them again at every update until nothing is left, and the images at the step alone may be a
//! loading screen's few. Under a trim level the limit and what the prune keeps are never under the working set (the images
//! the last frames used, [`keep_ws`]; with `DM_VK_IMG_PSI=0` the working set is not kept, as before), but may be under the
//! floor: a game whose images are under it (Hogwarts Legacy on a 7.4 GB Adreno 810 phone: 400 to 540 MiB, with lmkd ending
//! it at 1.7 GB RSS) would otherwise never shrink. Back at level 0 the trim is gone and the cache's own rules decide again.
//!
//! What pressure and advice ask for is given back in steps, an eighth of what is not the working set at each update
//! ([`PnTexLimitState::limit`]). Until 2026-12-23 it went at once: on a Mali-G925 with 3.8 GB available the advice took the
//! limit from 5,183 to 202 MiB, 356 images went in one frame, and the driver crashed eight seconds later. What the
//! device's memory budget and a cap it always has say holds at once. Under the HAL's critical mark ([`PnTexLimitIn::critical`]) what is missing until
//! the advice ends goes at once, too: a phone that swaps makes few frames, and steps would come too late.

use std::sync::atomic::AtomicBool;

pub const MIB: u64 = 1 << 20;
/// An image used in the current or the previous frame stays.
pub const PN_TEX_TL_KEEP_FRAMES: u64 = 2;
/// Under critical trim (`trim=2`), keep images used within the last 4 frames even when PSI is off or limit is pinned.
pub const PN_TEX_TL_TRIM_CRITICAL_KEEP_FRAMES: u64 = 4;
/// An image used in this frame or the `PN_TEX_TL_WS_FRAMES` before it is the scene's working set.
pub const PN_TEX_TL_WS_FRAMES: u64 = 8;
/// A GPU-written image goes only after this many unused frames, and only under hard pressure.
pub const PN_TEX_TL_GPU_FRAMES: u64 = 120;
/// A superseded GPU-written image (replaced by a newer GPU-written image over the same guest memory)
/// goes after this many unused frames when calm, once its fence is done and it is not busy.
pub const PN_TEX_TL_GPU_SUPERSEDED_FRAMES: u64 = 16;
/// Superseded GPU-written image rest frames while pressed or over the cache limit.
pub const PN_TEX_TL_GPU_SUPERSEDED_PRESSED_FRAMES: u64 = 8;
/// Orphaned GPU-written image rest frames while pressed.
pub const PN_TEX_TL_GPU_ORPHAN_PRESSED_FRAMES: u64 = 32;
/// The limit is never under this.
pub const PN_TEX_TL_FLOOR: u64 = 536_870_912; // 512 MiB
/// The 12 GB class: the reserve rules treat MemTotal at or under this differently.
pub const CLASS_12GB: u64 = 12 * 1024 * MIB;
pub const PN_TEX_TL_PSI_HOLD: f64 = 10.0;
pub const PN_TEX_TL_PSI_EASE: f64 = 3.0;
pub const PN_TEX_TL_PSI_SHRINK: f64 = 25.0;
/// Under pressure the cache gives back at most an eighth of what is not the working set per update, at trim level 2 a quarter.
pub const PSI_STEP: u64 = 8;
const CRITICAL_STEP: u64 = 4;
/// A step at least, so that it gets there.
const STEP_MIN: u64 = 32 * MIB;
/// The most frames between two GPU writes of one run, and between the last write and the last use,
/// of an image the game redraws.
pub const REDRAW_FRAMES: u64 = 4;
/// The distinct frames a run of GPU writes needs to count as redrawn.
pub const REDRAW_RUN: u32 = 3;

/// The switches: `DM_VK_IMG_RESERVE_MB` (`mb`), `DM_VK_IMG_PSI` (`psi`, 0 or 1) and its marks.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PnTexLimitCfg {
    pub mb: i32,
    pub psi: i32,
    pub hold: f64,
    pub ease: f64,
    pub shrink: f64,
}

impl Default for PnTexLimitCfg {
    fn default() -> Self {
        Self {
            mb: 0,
            psi: 1,
            hold: PN_TEX_TL_PSI_HOLD,
            ease: PN_TEX_TL_PSI_EASE,
            shrink: PN_TEX_TL_PSI_SHRINK,
        }
    }
}

/// Trim levels.
pub const PN_TEX_TRIM_NONE: u32 = 0;
pub const PN_TEX_TRIM_TIGHT: u32 = 1;
pub const PN_TEX_TRIM_CRITICAL: u32 = 2;

/// Minimum image cache caps kept under trim so small boot-time caches do not collapse
/// while 400 to 540 MiB caches still shrink under real memory pressure.
pub const PN_TEX_TRIM_FLOOR_TIGHT: u64 = 192 << 20;
pub const PN_TEX_TRIM_FLOOR_CRIT: u64 = 128 << 20;

/// The trim in force: its level and the image bytes it shrinks from.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTexTrim {
    pub level: u32,
    pub base: u64,
}

impl PnTexTrim {
    /// The advice at a limit update with `img_bytes` of images and a working set of `ws_bytes`:
    /// the least it may bring the cache's limit to, or none at level 0 and while the cache holds no
    /// images yet (a limit of 0 would read as none). Levels above 2 count as 2.
    pub fn update(&mut self, level: u32, img_bytes: u64, ws_bytes: u64) -> Option<u64> {
        let level = level.min(PN_TEX_TRIM_CRITICAL);
        if level == PN_TEX_TRIM_NONE {
            *self = PnTexTrim::default();
            return None;
        }
        self.level = level;
        self.base = self.base.max(img_bytes);
        let part = if level == PN_TEX_TRIM_TIGHT {
            self.base / 2
        } else {
            self.base / 4
        };
        let floor = if level == PN_TEX_TRIM_TIGHT {
            PN_TEX_TRIM_FLOOR_TIGHT
        } else {
            PN_TEX_TRIM_FLOOR_CRIT
        };
        (self.base > 0).then_some(part.max(ws_bytes).max(floor))
    }

    /// What the prune keeps at least: the working set under a trim level, else `keep`
    /// ([`keep_bytes`], never under the floor).
    pub fn keep(&self, ws_bytes: u64, keep: u64) -> u64 {
        if self.level == PN_TEX_TRIM_NONE {
            keep
        } else {
            ws_bytes
        }
    }
}

/// What the cache carries from one update of its limit to the next; zeros at first. The caller's, under its lock.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTexLimitState {
    /// The system stalls on memory ([`psi_update`]: hysteresis, so a spike does not flap the limit).
    pub pressed: bool,
    /// The limit is still above what pressure or advice ask for, or memory is under the critical mark: measured again soon.
    pub falling: bool,
    /// The trim level the last line about the limit was logged at.
    pub logged_level: u32,
    pub trim: PnTexTrim,
}

/// Under critical trim (`trim >= 2`), a limit climb of at least this much logs so rising
/// limits under memory pressure are visible without spamming.
const CRITICAL_TRIM_LOG_STEP: u64 = 256 * MIB;

/// Available RAM headroom above `reserve` at or below which `at_once` may not pull `limit`
/// upward above the previous measured limit.
pub const CRITICAL_CAP_HEADROOM: u64 = 512 * MIB;

impl PnTexLimitState {
    /// The limit in bytes: [`limit`] and what the trim level `i` brings asks for, or a step towards it.
    pub fn limit(&mut self, i: &PnTexLimitIn, c: &PnTexLimitCfg, pressed: bool) -> u64 {
        self.limit_with_prev(i, c, pressed, 0)
    }

    /// Like [`Self::limit`], also preventing `at_once` from pulling the limit upward above
    /// `prev_limit` (when non-zero) under critical trim (`trim >= 2`) or low available RAM
    /// (`avail <= reserve + 512 MiB`). Keeps healthy-RAM behavior (`trim < 2` and ample RAM)
    /// and existing floors (`PN_TEX_TL_FLOOR`, trim floors, `ws_bytes`) intact.
    pub fn limit_with_prev(
        &mut self,
        i: &PnTexLimitIn,
        c: &PnTexLimitCfg,
        pressed: bool,
        prev_limit: u64,
    ) -> u64 {
        let least = self.trim.update(i.trim_level, i.img_bytes, i.ws_bytes);
        let trimmed = least.map_or(u64::MAX, |least| match (i.mem_avail, i.relief) {
            // not known what is missing
            (0, _) | (_, 0) => least,
            (free, relief) => sub(i.img_bytes.saturating_add(free), relief).max(least),
        });
        let asked = limit(i, c, pressed).min(trimmed);
        let calm = PnTexLimitIn {
            hal_cap_bytes: i.hal_cap_calm,
            ..*i
        };
        let holds = limit(&calm, c, false).max(asked);
        let part = if self.trim.level == PN_TEX_TRIM_CRITICAL {
            CRITICAL_STEP
        } else {
            PSI_STEP
        };
        let avail = sub(i.mem_avail, i.fb_bytes);
        let low_avail = i.mem_total != 0
            && i.mem_avail != 0
            && avail <= reserve(i.mem_total, c, pressed).saturating_add(CRITICAL_CAP_HEADROOM);
        let pressure_cap = self.trim.level >= PN_TEX_TRIM_CRITICAL || low_avail;
        let step_from = if pressure_cap && prev_limit != 0 {
            i.img_bytes.min(prev_limit)
        } else {
            i.img_bytes
        };
        let step = (sub(step_from, i.ws_bytes) / part).max(STEP_MIN);
        let critical = i.mem_avail != 0 && i.mem_avail < i.critical;
        let stepped = sub(step_from, step);
        let at_once = if critical {
            // what is missing until the advice ends, and no more: the HAL's cap goes on in steps
            stepped.min(sub(i.img_bytes.saturating_add(i.mem_avail), i.relief))
        } else {
            stepped
        };
        let limit = asked.max(at_once).min(holds);
        self.falling = critical || limit > asked;
        limit
    }

    /// A pinned limit replaces the rules: nothing they measured stays.
    pub fn pin(&mut self) {
        // A previous trim also affects the prune floor, protected frames and
        // the high-water mark used when automatic budgeting resumes.
        *self = Self::default();
    }

    /// What a prune brings the images to ([`target`]): without a margin while the limit falls in steps.
    pub fn target(&self, limit: u64, ws_bytes: u64, c: &PnTexLimitCfg) -> u64 {
        if self.falling {
            return ws_bytes.max(limit);
        }
        target(limit, ws_bytes, c, self.pressed)
    }

    /// Whether the limit is to be measured again, `frames` and `ns` after the last time: 60 frames or a second, a quarter of
    /// both under pressure and while it falls. A device short of memory makes few frames a second.
    pub fn due(&self, frames: u64, ns: u64) -> bool {
        let part = if self.pressed || self.falling { 4 } else { 1 };
        frames >= 60 / part || ns >= 1_000_000_000 / part
    }

    /// Whether the measurement that went from `old` to `limit` logs its line: the first, a change of 512 MiB or more, a
    /// trim level other than the one last logged, or a climb of at least 256 MiB under critical trim (`trim >= 2`).
    pub fn log_due(&mut self, old: u64, limit: u64) -> bool {
        let level = self.trim.level;
        let changed = std::mem::replace(&mut self.logged_level, level) != level;
        let crit_climb =
            level >= PN_TEX_TRIM_CRITICAL && limit > old && limit - old >= CRITICAL_TRIM_LOG_STEP;
        old == 0 || old.abs_diff(limit) >= 512 * MIB || changed || crit_climb
    }
}

/// The cache's limit as it was last measured, and what it has cost since the start. All zero before the first measurement.
#[repr(C)]
#[derive(Debug, Default)]
pub struct PnTexBudget {
    /// In bytes, 0 = not measured yet, and the working set it was measured with.
    pub limit: u64,
    pub ws: u64,
    /// The frame and the time (`CLOCK_MONOTONIC`, nanoseconds) of the measurement.
    pub measured: u64,
    pub measured_ns: u64,
    pub state: PnTexLimitState,
    /// `state.pressed`, read without the lock.
    pub pressed: AtomicBool,
    /// The pressure rule gives memory back: GPU-written images may go, too.
    pub shrink: bool,
    /// `DM_VK_IMG_LIMIT_MB` replaces the rule, its working set and its guard.
    pub pinned: bool,
    /// The last prune ran out of its frame's time: it goes on. Also as the last one that evicted something ended.
    pub more: bool,
    pub cut: bool,
    /// Images made and evicted, GPU-written ones evicted, and those drawn once that the last pressed prune kept: how many
    /// and their bytes. An eviction that a scene undoes by asking for the same texture again is the cost the limit weighs.
    pub made_n: u64,
    pub made_bytes: u64,
    pub gone_n: u64,
    pub gone_bytes: u64,
    pub gpu_gone_n: u64,
    pub gpu_gone_bytes: u64,
    pub once_n: u64,
    pub once_bytes: u64,
    /// The frame that had nothing to evict, and none unused for long.
    pub dry: u64,
    pub cold_dry: u64,
    /// The time the prunes of a frame took, in nanoseconds.
    pub spent_frame: u64,
    pub spent_ns: u64,
    /// When dead images are looked for again, by the frame.
    pub sweep_at: u64,
    /// The bytes the line about a cache over its limit named last.
    pub over_said: u64,
    /// `DM_VK_MEMLOG` `img=`: when the next line is due, and the first four counts at the last one.
    pub tell_at: u64,
    pub told: [u64; 4],
}

/// What the limit is measured from (0 = not known, `psi_some10 < 0` = not known).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PnTexLimitIn {
    pub mem_total: u64,
    pub mem_avail: u64,
    pub heap_size: u64,
    pub heap_budget: u64,
    pub heap_usage: u64,
    pub img_bytes: u64,
    pub ws_bytes: u64,
    pub psi_some10: f64,
    /// The most the HAL gives this device's images now, and with memory to spare (0 = no matter).
    pub hal_cap_bytes: u64,
    pub hal_cap_calm: u64,
    /// The `mem_avail` at which the HAL's memory advice ends.
    pub relief: u64,
    /// The `mem_avail` under which that advice is critical (0 = no matter).
    pub critical: u64,
    /// The HAL's `cache_trim_level` (0, 1, 2; [`PnTexTrim`]), applied by [`PnTexLimitState::limit`].
    pub trim_level: u32,
    /// The file-backed copies of guest memory pools, which MemAvailable counts as free: taken off `mem_avail`.
    pub fb_bytes: u64,
}

fn mark_ok(v: f64) -> bool {
    v > 0.0 && v < 1e9
}

/// The values an env switch gave, made safe: a mark that is not a finite positive percent, or an
/// ease mark at or above the hold mark, falls back to the default; `psi` is 0 or 1.
pub fn cfg_check(mut c: PnTexLimitCfg) -> PnTexLimitCfg {
    if c.psi != 0 && c.psi != 1 {
        c.psi = 1;
    }
    if !mark_ok(c.hold) {
        c.hold = PN_TEX_TL_PSI_HOLD;
    }
    if !mark_ok(c.ease) {
        c.ease = PN_TEX_TL_PSI_EASE;
    }
    if !mark_ok(c.shrink) {
        c.shrink = PN_TEX_TL_PSI_SHRINK;
    }
    if c.ease >= c.hold {
        c.hold = PN_TEX_TL_PSI_HOLD;
        c.ease = PN_TEX_TL_PSI_EASE;
    }
    c
}

pub fn sub(a: u64, b: u64) -> u64 {
    a.saturating_sub(b)
}

/// What RAM keeps free for the game's own growth, the rest of the process and the system: a pinned
/// `mb`, or a 32nd (at least 512 MiB), an eighth on the 12 GB class while pressed. With `psi` off
/// the eighth is permanent on that class, with no floor (the rule before the pressure term).
pub fn reserve(mem_total: u64, c: &PnTexLimitCfg, pressed: bool) -> u64 {
    let small = (mem_total / 32).max(512 * MIB);
    if c.mb > 0 {
        return (c.mb as u64) << 20;
    }
    if c.psi == 0 {
        return if mem_total != 0 && mem_total <= CLASS_12GB {
            mem_total / 8
        } else {
            small
        };
    }
    if pressed && mem_total != 0 && mem_total <= CLASS_12GB {
        let big = mem_total / 8;
        if big > small {
            return big;
        }
    }
    small
}

/// Enter pressure at `hold`; leave it under `ease` and only with the reserve plus 256 MiB free.
/// `psi < 0` (not known) keeps the state.
pub fn psi_update(
    s: &mut PnTexLimitState,
    c: &PnTexLimitCfg,
    psi: f64,
    mem_total: u64,
    mem_avail: u64,
) -> bool {
    if c.psi == 0 {
        s.pressed = false;
        return false;
    }
    if psi < 0.0 {
        return s.pressed;
    }
    if !s.pressed {
        if psi >= c.hold {
            s.pressed = true;
        }
        return s.pressed;
    }
    if psi < c.ease && mem_avail >= reserve(mem_total, c, false) + 256 * MIB {
        s.pressed = false;
    }
    s.pressed
}

/// Past the shrink mark the cache gives back an eighth of what is not the working set, never under
/// the floor.
pub fn pressure_limit(lim: u64, i: &PnTexLimitIn, c: &PnTexLimitCfg, pressed: bool) -> u64 {
    if !pressed || i.psi_some10 < c.shrink || i.img_bytes <= i.ws_bytes {
        return lim;
    }
    let l = i.img_bytes - (i.img_bytes - i.ws_bytes) / PSI_STEP;
    lim.min(l).max(PN_TEX_TL_FLOOR)
}

/// The limit in bytes; the floor when nothing is known.
pub fn limit(i: &PnTexLimitIn, c: &PnTexLimitCfg, pressed: bool) -> u64 {
    let mut lim = u64::MAX;
    let mut bounded = false;
    if i.mem_total != 0 && i.mem_avail != 0 {
        let avail = sub(i.mem_avail, i.fb_bytes);
        lim = lim.min(
            i.img_bytes
                .saturating_add(sub(avail, reserve(i.mem_total, c, pressed))),
        );
        bounded = true;
    }
    if i.heap_budget != 0 {
        let other = sub(i.heap_usage, i.img_bytes);
        lim = lim.min(sub(i.heap_budget - i.heap_budget / 16, other));
        bounded = true;
    } else if i.heap_size != 0 {
        lim = lim.min(i.heap_size / 2);
        bounded = true;
    }
    if !bounded || lim < PN_TEX_TL_FLOOR {
        lim = PN_TEX_TL_FLOOR;
    }
    if c.psi != 0 {
        lim = pressure_limit(lim, i, c, pressed);
    }
    if i.hal_cap_bytes != 0 {
        let cap = i.hal_cap_bytes.max(PN_TEX_TL_FLOOR).max(i.ws_bytes);
        lim = lim.min(cap);
    }
    lim
}

/// Prune down to this once over the limit: a 16th's margin, none while pressed under the shipped
/// policy, never under the working set.
pub fn target(limit: u64, ws_bytes: u64, c: &PnTexLimitCfg, pressed: bool) -> u64 {
    let t = if c.psi == 1 && pressed {
        limit
    } else {
        limit - limit / 16
    };
    ws_bytes.max(t)
}

pub fn keep_bytes(ws_bytes: u64) -> u64 {
    ws_bytes.max(PN_TEX_TL_FLOOR)
}

/// Whether the working set is protected: by the shipped policy and not under a pinned limit.
pub fn ws_active(c: &PnTexLimitCfg, pinned: bool) -> bool {
    c.psi == 1 && !pinned
}

pub fn keep_ws(cur_frame: u64, last_frame: u64) -> bool {
    last_frame != 0 && cur_frame >= last_frame && cur_frame - last_frame <= PN_TEX_TL_WS_FRAMES
}

pub fn skip_ws(c: &PnTexLimitCfg, pinned: bool, cur_frame: u64, last_frame: u64) -> bool {
    ws_active(c, pinned) && keep_ws(cur_frame, last_frame)
}

/// Whether taking `evict_bytes` out would leave less than the policy keeps.
pub fn guard_ws(
    c: &PnTexLimitCfg,
    pinned: bool,
    total_bytes: u64,
    evict_bytes: u64,
    ws_bytes: u64,
) -> bool {
    guard_keep(c, pinned, total_bytes, evict_bytes, keep_bytes(ws_bytes))
}

/// `guard_ws` with what the prune keeps given ([`PnTexTrim::keep`] under a trim level).
pub fn guard_keep(
    c: &PnTexLimitCfg,
    pinned: bool,
    total_bytes: u64,
    evict_bytes: u64,
    keep: u64,
) -> bool {
    ws_active(c, pinned) && sub(total_bytes, evict_bytes) < keep
}

pub fn prune_due(total: u64, limit: u64, target: u64, more: bool) -> bool {
    limit != 0 && (total > limit || (more && total > target))
}

/// Whether the eviction loop stops before candidate `k`: the clock is read every 8 evictions and
/// the first is always made.
pub fn budget_spent(budget_ns: u64, k: u32, spent_ns: u64) -> bool {
    budget_ns != 0 && k != 0 && k & 7 == 0 && spent_ns >= budget_ns
}

/// Whether an image may be evicted now: not held, not a playing video's, its last submission done,
/// unused for `PN_TEX_TL_KEEP_FRAMES`; a GPU-written one only with `allow_gpu` and after `PN_TEX_TL_GPU_FRAMES`.
pub fn evictable(
    cur_frame: u64,
    last_frame: u64,
    holds: bool,
    gpu_owned: bool,
    video_playing: bool,
    fence_pending: bool,
    allow_gpu: bool,
) -> bool {
    evictable_with_keep(
        cur_frame,
        last_frame,
        holds,
        gpu_owned,
        video_playing,
        fence_pending,
        allow_gpu,
        PN_TEX_TL_KEEP_FRAMES,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn evictable_with_keep(
    cur_frame: u64,
    last_frame: u64,
    holds: bool,
    gpu_owned: bool,
    video_playing: bool,
    fence_pending: bool,
    allow_gpu: bool,
    keep_frames: u64,
) -> bool {
    if holds || video_playing || fence_pending || last_frame == 0 || cur_frame <= last_frame {
        return false;
    }
    if gpu_owned {
        return allow_gpu && cur_frame - last_frame >= PN_TEX_TL_GPU_FRAMES;
    }
    cur_frame - last_frame >= keep_frames
}

/// 0 = live, 1 = orphaned, 2 = superseded (a dead GPU-written image). An image is not orphaned while a texture pool that is
/// alive has a texture of it (`registered`): a game may copy a texture object, register the copy and reuse the first one's
/// memory, and shaders go on reading the image by its texture ID.
#[allow(clippy::too_many_arguments)]
pub fn dead_kind(
    cur_frame: u64,
    last_frame: u64,
    gpu_owned: bool,
    busy: bool,
    fence_pending: bool,
    newer_used: bool,
    owner_gone: bool,
    registered: bool,
) -> u32 {
    dead_kind_with_age(
        cur_frame,
        last_frame,
        gpu_owned,
        busy,
        fence_pending,
        newer_used,
        owner_gone,
        registered,
        PN_TEX_TL_GPU_FRAMES,
        PN_TEX_TL_GPU_FRAMES,
    )
}

/// Same safety guards as [`dead_kind`], with separate rest-frame ages for superseded (`newer_used`)
/// and orphaned (`owner_gone && !registered`) GPU-written images.
#[allow(clippy::too_many_arguments)]
pub fn dead_kind_with_age(
    cur_frame: u64,
    last_frame: u64,
    gpu_owned: bool,
    busy: bool,
    fence_pending: bool,
    newer_used: bool,
    owner_gone: bool,
    registered: bool,
    superseded_frames: u64,
    orphan_frames: u64,
) -> u32 {
    if !gpu_owned || busy || fence_pending || last_frame == 0 || cur_frame <= last_frame {
        return 0;
    }
    let age = cur_frame - last_frame;
    if newer_used && age >= superseded_frames {
        2
    } else if owner_gone && !registered && age >= orphan_frames {
        1
    } else {
        0
    }
}

/// A GPU write in `frame` (0: not counted): the newest frame written and the run of close frames.
pub fn gpu_wrote(last: &mut u64, run: &mut u32, frame: u64) {
    if frame == 0 || frame == *last {
        return;
    }
    if *last != 0 && frame > *last && frame - *last <= REDRAW_FRAMES {
        if *run < 255 {
            *run += 1;
        }
    } else {
        *run = 1;
    }
    *last = frame;
}

pub fn gpu_redrawn(last_frame: u64, wr_last: u64, wr_run: u32) -> bool {
    wr_last != 0 && wr_run >= REDRAW_RUN && last_frame <= wr_last.wrapping_add(REDRAW_FRAMES)
}

pub fn gpu_allow(shrink: bool, guard: bool, last_frame: u64, wr_last: u64, wr_run: u32) -> bool {
    shrink && (!guard || gpu_redrawn(last_frame, wr_last, wr_run))
}

/// Eviction order: uploadable before GPU-only, then least recently used first.
pub fn order(gpu_a: bool, last_a: u64, gpu_b: bool, last_b: u64) -> core::cmp::Ordering {
    gpu_a.cmp(&gpu_b).then(last_a.cmp(&last_b))
}

/// `/proc/pressure/memory`'s text into a percentage: the avg10 of the line that starts with `key`,
/// or -1 when the line or a figure is not there. The number must start right after the key, be a
/// plain decimal (digits, optional fraction and exponent) and end at a space, a line end or the
/// end of the text; a figure past 100 is not a percentage. Unlike the C reader's `strtod` it
/// takes no hexadecimal figure and does not stop at an embedded NUL; the kernel writes neither.
pub fn psi_field(b: &str, key: &str) -> f64 {
    let bytes = b.as_bytes();
    let mut from = 0;
    while let Some(rel) = b[from..].find(key) {
        let s = from + rel;
        from = s + key.len();
        if s != 0 && bytes[s - 1] != b'\n' {
            continue;
        }
        let num = &bytes[from..];
        let mut n = 0;
        while n < num.len() && num[n].is_ascii_digit() {
            n += 1;
        }
        if n == 0 {
            continue;
        }
        if n < num.len() && num[n] == b'.' {
            n += 1;
            while n < num.len() && num[n].is_ascii_digit() {
                n += 1;
            }
        }
        if n < num.len() && (num[n] == b'e' || num[n] == b'E') {
            let mut m = n + 1;
            if m < num.len() && (num[m] == b'+' || num[m] == b'-') {
                m += 1;
            }
            let d = m;
            while m < num.len() && num[m].is_ascii_digit() {
                m += 1;
            }
            if m > d {
                n = m;
            }
        }
        if n < num.len() && !matches!(num[n], b' ' | b'\n' | b'\r') {
            continue;
        }
        let Ok(v) = core::str::from_utf8(&num[..n]).unwrap_or("").parse::<f64>() else {
            continue;
        };
        if !(0.0..=100.0).contains(&v) {
            continue;
        }
        return v;
    }
    -1.0
}

pub const PSI_SOME: &str = "some avg10=";
pub const PSI_FULL: &str = "full avg10=";

/// One image the prune may look at, as the replay knows it. The flags are C `bool` (0 or 1 only).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnEvictCand {
    pub last_frame: u64,
    pub last_fence: u64,
    pub bytes: u64,
    /// Held from outside the recording thread, region writes or a redo upload pending.
    pub holds: bool,
    pub gpu_owned: bool,
    /// A playing video's image.
    pub video: bool,
    /// A level child's parent (its children see its image).
    pub has_kids: bool,
    /// Named by a live texture pool slot this frame (`DM_VK_EAGER_TEX=1` only).
    pub pool_keep: bool,
    /// The pressure door for this GPU-written image (`gpu_allow`).
    pub gpu_allow: bool,
}

/// What the prune keeps of the GPU-written images it looked at (the ctl stats and the memory log).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnPruneKept {
    /// GPU-written images that are no candidate (kept whatever the limit), and their bytes.
    pub gpu_kept_n: u64,
    pub gpu_kept_bytes: u64,
    /// Of those, the ones the pressure door would take but the drawn-once guard keeps
    /// (`DM_VK_IMG_GPU_ONCE`); counted only while the policy is pressed past its shrink mark.
    pub once_n: u64,
    pub once_bytes: u64,
}

/// The prune's plan: the images that may be evicted now, in the
/// order they are taken (uploadable before GPU-written, least recently used first), as indices
/// into `cands` in `out`, and what it keeps of the GPU-written ones. An image a live pool slot
/// names, a level parent and one of the working set are left out before anything is counted.
/// `shrink`: the pressure policy is pressed past its shrink mark (GPU-written images may go). The
/// prune still walks `out` against its target and the working-set guard with the bytes it
/// measures (zero-shared images free nothing of their own).
#[allow(clippy::too_many_arguments)]
pub fn prune_plan(
    cands: &[PnEvictCand],
    cur_frame: u64,
    done_fence: u64,
    c: &PnTexLimitCfg,
    pinned: bool,
    shrink: bool,
    out: &mut Vec<u32>,
) -> PnPruneKept {
    prune_plan_with_keep(
        cands,
        cur_frame,
        done_fence,
        c,
        pinned,
        shrink,
        PN_TEX_TL_KEEP_FRAMES,
        out,
    )
}

/// Like [`prune_plan`], with an explicit minimum age (`keep_frames`) for uploadable images.
#[allow(clippy::too_many_arguments)]
pub fn prune_plan_with_keep(
    cands: &[PnEvictCand],
    cur_frame: u64,
    done_fence: u64,
    c: &PnTexLimitCfg,
    pinned: bool,
    shrink: bool,
    keep_frames: u64,
    out: &mut Vec<u32>,
) -> PnPruneKept {
    out.clear();
    let mut kept = PnPruneKept::default();
    for (i, e) in cands.iter().enumerate() {
        if e.pool_keep || e.has_kids || skip_ws(c, pinned, cur_frame, e.last_frame) {
            continue;
        }
        let fence_pending = e.last_fence != 0 && done_fence < e.last_fence;
        if evictable_with_keep(
            cur_frame,
            e.last_frame,
            e.holds,
            e.gpu_owned,
            e.video,
            fence_pending,
            e.gpu_owned && e.gpu_allow,
            keep_frames,
        ) {
            out.push(i as u32);
        } else if e.gpu_owned {
            kept.gpu_kept_n += 1;
            kept.gpu_kept_bytes += e.bytes;
            if shrink
                && evictable_with_keep(
                    cur_frame,
                    e.last_frame,
                    e.holds,
                    true,
                    e.video,
                    fence_pending,
                    true,
                    keep_frames,
                )
            {
                kept.once_n += 1;
                kept.once_bytes += e.bytes;
            }
        }
    }
    // The input index breaks ties in discovery order, so both sweeps can sort
    // in place without allocating merge buffers while the cache is under pressure.
    out.sort_unstable_by(|&a, &b| {
        let (x, y) = (&cands[a as usize], &cands[b as usize]);
        order(x.gpu_owned, x.last_frame, y.gpu_owned, y.last_frame).then(a.cmp(&b))
    });
    kept
}

/// The candidates alone, in the prune's order (`prune_plan` without what it keeps).
pub fn evict_order(
    cands: &[PnEvictCand],
    cur_frame: u64,
    done_fence: u64,
    c: &PnTexLimitCfg,
    pinned: bool,
    out: &mut Vec<u32>,
) {
    prune_plan(cands, cur_frame, done_fence, c, pinned, false, out);
}

/// Whether images unused for long go although the cache is under its limit, where that is asked for (`DM_VK_IMG_COLD`): always when the driver does not say its memory
/// budget, else from three quarters of the limit on.
pub fn cold_due(total: u64, limit: u64, knows_budget: bool, pinned: bool) -> bool {
    !pinned && limit != 0 && (!knows_budget || total > (u128::from(limit) * 3 / 4) as u64)
}

/// The uploadable images that were not used for `cold_frames`, the longest unused first, as indices into `cands` in `out`.
pub fn cold_plan(cands: &[PnEvictCand], cur_frame: u64, cold_frames: u64, out: &mut Vec<u32>) {
    let cold = |e: &PnEvictCand| {
        let kept = e.gpu_owned || e.holds || e.video || e.has_kids || e.pool_keep;
        !kept
            && e.last_frame != 0
            && e.last_frame <= cur_frame
            && cur_frame - e.last_frame >= cold_frames
            && !keep_ws(cur_frame, e.last_frame)
    };
    out.clear();
    out.extend((0u32..).zip(cands).filter(|(_, e)| cold(e)).map(|(i, _)| i));
    out.sort_unstable_by_key(|&i| (cands[i as usize].last_frame, i));
}

/// Guest bytes occupied by a single-layer compressed upload. A decoded BCn image
/// still occupies compressed storage in the guest even when its host format is RGBA.
pub fn upload_storage(im: &crate::image::PnTexImg) -> Option<std::ops::Range<u64>> {
    if im.mem.is_null() || !im.vpool.is_null() || im.layers != 1 || im.L.size == 0 {
        return None;
    }
    if im.f.bw <= 1 && im.f.bh <= 1 && !crate::bcn::is_bcn_nvn_format(im.d.format) {
        return None;
    }
    let start = im.mem.addr() as u64;
    Some(start..start.checked_add(im.L.size)?)
}

/// Pool reuse can discard an older upload even if texture registrations still
/// refer to it. Keep GPU content, pending work, shared images and this frame's uses.
pub fn overwritten_upload(
    old: &crate::image::PnTexImg,
    new: &std::ops::Range<u64>,
    frame: u64,
) -> bool {
    if old.gpu_owned != 0
        || old.from_mem == 0
        || old.is_video != 0
        || old.nkids != 0
        || !old.par.is_null()
        || old.holds != 0
        || old.rw_pend != 0
        || old.cpu_dirty != 0
        || (frame != 0 && old.last_frame >= frame)
    {
        return false;
    }
    upload_storage(old).is_some_and(|r| r.start < new.end && new.start < r.end)
}

/// The largest storage that is made again as a whole when any of it is written.
const SMALL_UPLOAD: u64 = 256 << 10;

/// The CPU wrote `written` bytes of an older upload that neither `frame` nor the one before it drew with: most often a
/// streaming pool gives the storage to its next texture. The image goes as with [`overwritten_upload`]; it is made again if it
/// is drawn after all. Large ones the game wrote a part of keep theirs.
pub fn written_at_rest(im: &crate::image::PnTexImg, written: u64, frame: u64) -> bool {
    im.last_frame + 1 < frame
        && (im.L.size <= SMALL_UPLOAD || written >= im.L.size / 2)
        && upload_storage(im).is_some_and(|own| overwritten_upload(im, &own, frame))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_due_catches_critical_trim_climbs_without_spam() {
        let mut s = PnTexLimitState::default();
        // First measurement always logs.
        assert!(s.log_due(0, 512 * MIB));
        // Normal trim level ignores changes under 512 MiB.
        assert!(!s.log_due(512 * MIB, 897 * MIB));
        assert!(s.log_due(512 * MIB, 1024 * MIB));

        // Transitioning to tight (trim=1) logs once, then keeps 512 MiB threshold.
        s.trim.level = PN_TEX_TRIM_TIGHT;
        assert!(s.log_due(512 * MIB, 512 * MIB));
        assert!(!s.log_due(512 * MIB, 897 * MIB));
        assert!(s.log_due(512 * MIB, 1024 * MIB));

        // Transitioning to critical (trim=2) logs once.
        s.trim.level = PN_TEX_TRIM_CRITICAL;
        assert!(s.log_due(512 * MIB, 512 * MIB));
        // Small fluctuations and downward steps under 512 MiB stay quiet.
        assert!(!s.log_due(512 * MIB, 512 * MIB + 255 * MIB));
        assert!(!s.log_due(512 * MIB, 256 * MIB));
        assert!(s.log_due(768 * MIB, 256 * MIB));
        // Meaningful climb under trim=2 (like Wave 31 kokiri 512 -> 897 MiB, +385 MiB) logs.
        assert!(s.log_due(512 * MIB, 768 * MIB));
        assert!(s.log_due(512 * MIB, 897 * MIB));
    }

    #[test]
    fn pressure_cap_blocks_at_once_upward_climb_and_ratchets_down() {
        let cfg = PnTexLimitCfg::default();
        // Kokiri Forest-like 12 GB device under critical trim and low MemAvailable:
        // prev_limit already at 1024 MiB, img_bytes balloons to 1870 MiB.
        let mut s = PnTexLimitState::default();
        let kokiri = PnTexLimitIn {
            mem_total: 11_264 * MIB,
            mem_avail: 600 * MIB,
            img_bytes: 1_870 * MIB,
            ws_bytes: 800 * MIB,
            psi_some10: -1.0,
            hal_cap_bytes: 1_024 * MIB,
            relief: 1_351 * MIB,
            critical: 450 * MIB,
            trim_level: PN_TEX_TRIM_CRITICAL,
            ..Default::default()
        };
        // Without prev_limit (fresh state), stepped = 1870 - (1870-800)/4 = 1602.5 MiB.
        assert_eq!(s.limit(&kokiri, &cfg, false) / MIB, 1_602);
        // With prev_limit = 1024 MiB, at_once must NOT pull limit up to 1603 MiB.
        let capped = s.limit_with_prev(&kokiri, &cfg, false, 1_024 * MIB);
        assert_eq!(capped, 1_024 * MIB);
        assert!(!s.falling);

        // Even when prev_limit started high (1603 MiB) and img_bytes stays stuck at 1870 MiB
        // (or climbs further to 2100 MiB), limit ratchets smoothly down to asked (1024 MiB).
        let mut s = PnTexLimitState::default();
        let mut prev = 1_603 * MIB;
        let growing = PnTexLimitIn {
            img_bytes: 2_100 * MIB,
            ..kokiri
        };
        let mut seq = Vec::new();
        for _ in 0..8 {
            let next = s.limit_with_prev(&growing, &cfg, false, prev);
            assert!(next <= prev, "limit climbed: {prev} -> {next}");
            seq.push(next / MIB);
            prev = next;
        }
        assert_eq!(seq.last(), Some(&1_024));
        assert!(seq[0] < 1_603, "expected downward step from 1603: {seq:?}");

        // Never collapses below safe floors / working set even under critical trim.
        let mut s = PnTexLimitState::default();
        let low_ws = PnTexLimitIn {
            mem_total: 11_264 * MIB,
            mem_avail: 500 * MIB,
            img_bytes: 2_000 * MIB,
            ws_bytes: 1_235 * MIB,
            psi_some10: -1.0,
            hal_cap_bytes: 1_024 * MIB,
            relief: 1_351 * MIB,
            critical: 450 * MIB,
            trim_level: PN_TEX_TRIM_CRITICAL,
            ..Default::default()
        };
        assert_eq!(
            s.limit_with_prev(&low_ws, &cfg, false, 1_024 * MIB),
            1_235 * MIB
        );

        let mut s = PnTexLimitState::default();
        let tiny_cache = PnTexLimitIn {
            mem_total: 7_391 * MIB,
            mem_avail: 400 * MIB,
            img_bytes: 200 * MIB,
            ws_bytes: 0,
            psi_some10: -1.0,
            relief: 1_575 * MIB,
            trim_level: PN_TEX_TRIM_CRITICAL,
            ..Default::default()
        };
        assert!(s.limit_with_prev(&tiny_cache, &cfg, false, 200 * MIB) >= PN_TEX_TRIM_FLOOR_CRIT);

        // Low available RAM (<= reserve + 512 MiB) alone also prevents at_once upward climb
        // at trim < 2, while staying >= PN_TEX_TL_FLOOR (512 MiB).
        let mut s = PnTexLimitState::default();
        let low_ram_trim0 = PnTexLimitIn {
            mem_total: 11_264 * MIB,
            mem_avail: 900 * MIB, // reserve=512, 900 <= 512+512=1024
            img_bytes: 1_870 * MIB,
            ws_bytes: 800 * MIB,
            psi_some10: -1.0,
            hal_cap_bytes: 1_024 * MIB,
            trim_level: PN_TEX_TRIM_NONE,
            ..Default::default()
        };
        assert_eq!(
            s.limit_with_prev(&low_ram_trim0, &cfg, false, 1_024 * MIB),
            1_024 * MIB
        );
        // fb_bytes reducing effective avail below reserve + 512 MiB also triggers the cap.
        let mut s = PnTexLimitState::default();
        let fb_low = PnTexLimitIn {
            mem_avail: 1_400 * MIB,
            fb_bytes: 500 * MIB, // effective avail = 900 <= 1024
            ..low_ram_trim0
        };
        assert_eq!(
            s.limit_with_prev(&fb_low, &cfg, false, 1_024 * MIB),
            1_024 * MIB
        );
    }

    #[test]
    fn healthy_ram_keeps_exact_existing_limit_with_prev() {
        let cfg = PnTexLimitCfg::default();
        // trim < 2 and avail > reserve + 512 MiB: prev_limit has zero effect.
        let healthy = PnTexLimitIn {
            mem_total: 11_264 * MIB,
            mem_avail: 2_500 * MIB, // > 512 + 512 = 1024
            img_bytes: 1_870 * MIB,
            ws_bytes: 800 * MIB,
            psi_some10: -1.0,
            hal_cap_bytes: 1_024 * MIB,
            trim_level: PN_TEX_TRIM_TIGHT,
            relief: 1_351 * MIB,
            ..Default::default()
        };
        let mut a = PnTexLimitState::default();
        let mut b = PnTexLimitState::default();
        let lim_a = a.limit(&healthy, &cfg, false);
        let lim_b = b.limit_with_prev(&healthy, &cfg, false, 1_024 * MIB);
        assert_eq!(lim_a, lim_b);
        assert_eq!(a, b);
    }

    #[test]
    fn dead_kind_with_age_evicts_superseded_sooner_without_weakening_guards() {
        // Superseded calm (16 frames): blocked at 15, evicted as kind 2 at 16.
        assert_eq!(
            dead_kind_with_age(115, 100, true, false, false, true, false, false, 16, 120),
            0
        );
        assert_eq!(
            dead_kind_with_age(116, 100, true, false, false, true, false, false, 16, 120),
            2
        );
        // Superseded pressed (8 frames): blocked at 7, evicted at 8.
        assert_eq!(
            dead_kind_with_age(107, 100, true, false, false, true, false, false, 8, 32),
            0
        );
        assert_eq!(
            dead_kind_with_age(108, 100, true, false, false, true, false, false, 8, 32),
            2
        );
        // Busy or fence-pending never evicts even when superseded and old.
        assert_eq!(
            dead_kind_with_age(250, 100, true, true, false, true, false, false, 8, 32),
            0
        );
        assert_eq!(
            dead_kind_with_age(250, 100, true, false, true, true, false, false, 8, 32),
            0
        );
        // Orphaned still honors orphan_frames (120 calm, 32 pressed) and registered guard.
        assert_eq!(
            dead_kind_with_age(140, 100, true, false, false, false, true, false, 16, 120),
            0
        );
        assert_eq!(
            dead_kind_with_age(132, 100, true, false, false, false, true, false, 8, 32),
            1
        );
        assert_eq!(
            dead_kind_with_age(132, 100, true, false, false, false, true, true, 8, 32),
            0
        );
        // Legacy dead_kind retains 120-frame behavior for superseded images.
        assert_eq!(
            dead_kind(219, 100, true, false, false, true, false, false),
            0
        );
        assert_eq!(
            dead_kind(220, 100, true, false, false, true, false, false),
            2
        );
    }
}
