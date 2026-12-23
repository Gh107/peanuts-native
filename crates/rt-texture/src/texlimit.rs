// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Limit and pressure rules based on igawa6's C implementation (vka_texlimit.h); the superseded-image rule on bryan-era24's dead-image sweep (vka_tex.c).
//! The texture cache's size and eviction policy, the rules `vka_tex.c` (`img_limit_update`,
//! `vka_tex_prune_locked`, `img_dead_sweep_locked`) calls through `pn_tex_tl_*`. They were the C
//! header `vka_texlimit.h` until it was replaced by this port with the same answers. How much memory there is and how hard
//! the system stalls on it comes in as values ([`PnTexLimitIn`]).
//!
//! The limit is the most image memory the device can hold without pushing the game or the system
//! out of RAM: the images' own bytes plus what the process could still allocate (the smaller of
//! MemAvailable less a reserve and the image heap's budget less what else uses that heap), never
//! under a floor, and no more than what is not the working set while the system stalls on memory.
//! Eviction is least recently used first, uploadable images before GPU-written ones, and never
//! takes an image used in the current or the previous frame, one that is held, or one whose last
//! submission is not done.
//!
//! The HAL's memory advice (`cache_trim_level` of rt-gpu-hal's adaptive controller: 0 normal, 1 tight, 2 critical) shrinks
//! the cache further ([`PnTexTrim`]): at level 1 its limit is half the most images it held since the device left normal memory,
//! at level 2 a quarter. The base is the most images since the step out of level 0, not the images at each update: a limit
//! of half the images *now* would halve them again at every update until nothing is left, and the images at the step alone
//! may be a loading screen's few. Under a trim level the limit and what the prune keeps are never under the working set (the
//! images the last frames used, [`keep_ws`]; with `DM_VK_IMG_PSI=0` the working set is not kept, as before), but may be
//! under the floor: a game whose images are under it (Hogwarts Legacy on a 7.4 GB Adreno 810 phone: 400 to 540 MiB, with
//! lmkd ending it at 1.7 GB RSS) would otherwise never shrink. Back at level 0 the trim is gone and the cache's own rules
//! decide again.

use std::panic::{AssertUnwindSafe, catch_unwind};

pub const MIB: u64 = 1 << 20;
/// An image used in the current or the previous frame stays.
pub const PN_TEX_TL_KEEP_FRAMES: u64 = 2;
/// An image used in this frame or the `PN_TEX_TL_WS_FRAMES` before it is the scene's working set.
pub const PN_TEX_TL_WS_FRAMES: u64 = 8;
/// A GPU-written image goes only after this many unused frames, and only under hard pressure.
pub const PN_TEX_TL_GPU_FRAMES: u64 = 120;
/// The limit is never under this.
pub const PN_TEX_TL_FLOOR: u64 = 536_870_912; // 512 MiB
/// The 12 GB class: the reserve rules treat MemTotal at or under this differently.
pub const CLASS_12GB: u64 = 12 * 1024 * MIB;
pub const PN_TEX_TL_PSI_HOLD: f64 = 10.0;
pub const PN_TEX_TL_PSI_EASE: f64 = 3.0;
pub const PN_TEX_TL_PSI_SHRINK: f64 = 25.0;
/// Under pressure the cache gives back at most an eighth of what is not the working set per update.
pub const PSI_STEP: u64 = 8;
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
    /// the cap on the cache's limit, or none at level 0 and while the cache holds no images yet
    /// (a cap of 0 would read as no limit). Levels above 2 count as 2.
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
    /// The trim level the last line about the limit was logged at.
    pub logged_level: u32,
    pub trim: PnTexTrim,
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
    pub hal_cap_bytes: u64,
    /// The HAL's `cache_trim_level` (0, 1, 2; [`PnTexTrim`]), applied by `pn_tex_tl_limit`.
    pub trim_level: u32,
    /// Bytes reserved by active framebuffers/swapchain allocations subtracted from `mem_avail`.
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
    if holds || video_playing || fence_pending || last_frame == 0 || cur_frame <= last_frame {
        return false;
    }
    if gpu_owned {
        return allow_gpu && cur_frame - last_frame >= PN_TEX_TL_GPU_FRAMES;
    }
    cur_frame - last_frame >= PN_TEX_TL_KEEP_FRAMES
}

/// 0 = live, 1 = orphaned, 2 = superseded (a dead GPU-written image).
pub fn dead_kind(
    cur_frame: u64,
    last_frame: u64,
    gpu_owned: bool,
    busy: bool,
    fence_pending: bool,
    newer_used: bool,
    owner_gone: bool,
) -> u32 {
    if !gpu_owned
        || busy
        || fence_pending
        || last_frame == 0
        || cur_frame <= last_frame
        || cur_frame - last_frame < PN_TEX_TL_GPU_FRAMES
    {
        return 0;
    }
    if newer_used {
        2
    } else if owner_gone {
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

/// The prune's plan (`vka_tex.c vka_tex_prune_locked`): the images that may be evicted now, in the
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
    out.clear();
    let mut kept = PnPruneKept::default();
    for (i, e) in cands.iter().enumerate() {
        if e.pool_keep || e.has_kids || skip_ws(c, pinned, cur_frame, e.last_frame) {
            continue;
        }
        let fence_pending = e.last_fence != 0 && done_fence < e.last_fence;
        if evictable(
            cur_frame,
            e.last_frame,
            e.holds,
            e.gpu_owned,
            e.video,
            fence_pending,
            e.gpu_owned && e.gpu_allow,
        ) {
            out.push(i as u32);
        } else if e.gpu_owned {
            kept.gpu_kept_n += 1;
            kept.gpu_kept_bytes += e.bytes;
            if shrink
                && evictable(
                    cur_frame,
                    e.last_frame,
                    e.holds,
                    true,
                    e.video,
                    fence_pending,
                    true,
                )
            {
                kept.once_n += 1;
                kept.once_bytes += e.bytes;
            }
        }
    }
    out.sort_by(|&a, &b| {
        let (x, y) = (&cands[a as usize], &cands[b as usize]);
        order(x.gpu_owned, x.last_frame, y.gpu_owned, y.last_frame)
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

/// Whether proactive cold-texture pruning should run while below the reactive limit.
/// Returns `1` iff `pinned == 0 && limit_bytes > 0 && (has_mem_budget == 0 || total_bytes > 75% of limit_bytes)`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tl_cold_due(
    total_bytes: u64,
    limit_bytes: u64,
    has_mem_budget: i32,
    pinned: i32,
) -> i32 {
    if pinned != 0 || limit_bytes == 0 {
        return 0;
    }
    if has_mem_budget == 0 {
        return 1;
    }
    let threshold = ((u128::from(limit_bytes) * 3) / 4) as u64;
    i32::from(total_bytes > threshold)
}

/// Picks up to `max_pick` cold, uploadable, evictable candidates unused for at least `cold_frames`
/// frames, ordered oldest `last_frame` first (deterministic tie-break by index).
/// Writes selected indices to `out_order` and returns the count written.
///
/// # Safety
/// When `n > 0`, `cands` must be valid for reads of `n` elements.
/// When `max_pick > 0`, `out_order` must be valid for writes of `max_pick` elements.
#[unsafe(no_mangle)]
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub extern "C" fn pn_tex_tl_cold_plan(
    cands: *const PnEvictCand,
    n: u32,
    cur_frame: u64,
    cold_frames: u64,
    max_pick: u32,
    out_order: *mut u32,
) -> u32 {
    if cands.is_null() || out_order.is_null() || n == 0 || max_pick == 0 {
        return 0;
    }
    // SAFETY: caller guarantees `cands` holds `n` readable elements.
    let slice = unsafe { core::slice::from_raw_parts(cands, n as usize) };
    let mut picks: Vec<u32> = Vec::new();
    for (i, e) in slice.iter().enumerate() {
        if e.gpu_owned || e.holds || e.video || e.has_kids || e.pool_keep {
            continue;
        }
        if e.last_frame == 0 || e.last_frame > cur_frame {
            continue;
        }
        if cur_frame - e.last_frame < cold_frames || keep_ws(cur_frame, e.last_frame) {
            continue;
        }
        picks.push(i as u32);
    }
    picks.sort_by(|&a, &b| {
        slice[a as usize]
            .last_frame
            .cmp(&slice[b as usize].last_frame)
            .then_with(|| a.cmp(&b))
    });
    let count = picks.len().min(max_pick as usize);
    if count > 0 {
        // SAFETY: caller guarantees `out_order` holds `max_pick >= count` writable elements.
        unsafe {
            core::slice::from_raw_parts_mut(out_order, count).copy_from_slice(&picks[..count]);
        }
    }
    count as u32
}

// ---------- the C ABI: each is a few comparisons but for the plan, and takes no lock ----------

fn guard<R>(fallback: R, f: impl FnOnce() -> R) -> R {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

/// The switches made safe (`cfg_check`). A null `cfg` gives the defaults.
///
/// # Safety
/// `cfg` is null or a valid pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_tl_cfg_check(cfg: *const PnTexLimitCfg) -> PnTexLimitCfg {
    // SAFETY: the caller passes null or a valid pointer.
    let c = unsafe { cfg.as_ref() }.copied().unwrap_or_default();
    guard(PnTexLimitCfg::default(), || cfg_check(c))
}

/// The limit in bytes ([`limit`]) under the trim level `input` brings, which `state` keeps; the floor on a null pointer or a
/// panic.
///
/// # Safety
/// The pointers are null or valid, `state` the caller's alone.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_tl_limit(
    state: *mut PnTexLimitState,
    input: *const PnTexLimitIn,
    cfg: *const PnTexLimitCfg,
    pressed: bool,
) -> u64 {
    // SAFETY: the caller passes null or valid pointers.
    let (Some(s), Some(i), Some(c)) = (unsafe { (state.as_mut(), input.as_ref(), cfg.as_ref()) })
    else {
        return PN_TEX_TL_FLOOR;
    };
    guard(PN_TEX_TL_FLOOR, || {
        let lim = limit(i, c, pressed);
        s.trim
            .update(i.trim_level, i.img_bytes, i.ws_bytes)
            .map_or(lim, |cap| lim.min(cap))
    })
}

/// The prune's target (`target`); `limit` on a null pointer or a panic.
///
/// # Safety
/// `cfg` is null or a valid pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_tl_target(
    limit: u64,
    ws_bytes: u64,
    cfg: *const PnTexLimitCfg,
    pressed: bool,
) -> u64 {
    // SAFETY: the caller passes null or a valid pointer.
    let Some(c) = (unsafe { cfg.as_ref() }) else {
        return limit;
    };
    guard(limit, || target(limit, ws_bytes, c, pressed))
}

/// One step of the pressure hysteresis ([`psi_update`]); returns `state.pressed`. `false` on a null pointer.
///
/// # Safety
/// The pointers are null or valid, `state` the caller's alone.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_tl_psi_update(
    state: *mut PnTexLimitState,
    cfg: *const PnTexLimitCfg,
    psi: f64,
    mem_total: u64,
    mem_avail: u64,
) -> bool {
    // SAFETY: the caller passes null or valid pointers.
    match unsafe { (state.as_mut(), cfg.as_ref()) } {
        (Some(s), Some(c)) => psi_update(s, c, psi, mem_total, mem_avail),
        _ => false,
    }
}

/// The prune's plan (`prune_plan`): at most `out_cap` candidate indices into
/// `cands[..n]`, in the order to take them, to `out`; returns how many (pass `out_cap >= n`). What it
/// keeps of the GPU-written images goes to `*kept`. 0 and nothing kept on a null pointer or a panic.
///
/// # Safety
/// `cands` holds `n` candidates, `out` `out_cap` slots (either may be null with its count 0);
/// `cfg` and `kept` are null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_tl_prune_plan(
    cands: *const PnEvictCand,
    n: usize,
    cur_frame: u64,
    done_fence: u64,
    cfg: *const PnTexLimitCfg,
    pinned: bool,
    shrink: bool,
    out: *mut u32,
    out_cap: usize,
    kept: *mut PnPruneKept,
) -> usize {
    // SAFETY: the caller passes null or valid pointers.
    if let Some(k) = unsafe { kept.as_mut() } {
        *k = PnPruneKept::default();
    }
    let Some(c) = (unsafe { cfg.as_ref() }) else {
        return 0;
    };
    if (n > 0 && cands.is_null()) || (out_cap > 0 && out.is_null()) {
        return 0;
    }
    guard(0, || {
        // SAFETY: `cands` holds `n` candidates (checked non-null when n > 0).
        let cands = if n == 0 {
            &[][..]
        } else {
            unsafe { core::slice::from_raw_parts(cands, n) }
        };
        let mut order = Vec::new();
        let plan = prune_plan(cands, cur_frame, done_fence, c, pinned, shrink, &mut order);
        // SAFETY: the caller passes null or a valid pointer.
        if let Some(k) = unsafe { kept.as_mut() } {
            *k = plan;
        }
        let k = order.len().min(out_cap);
        if k > 0 {
            // SAFETY: `out` has room for `out_cap` >= k values (checked non-null when out_cap > 0).
            unsafe { core::slice::from_raw_parts_mut(out, k) }.copy_from_slice(&order[..k]);
        }
        k
    })
}

/// `reserve`; a null `cfg` takes the defaults.
///
/// # Safety
/// `cfg` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_tl_reserve(
    mem_total: u64,
    cfg: *const PnTexLimitCfg,
    pressed: bool,
) -> u64 {
    // SAFETY: the caller passes null or a valid pointer.
    let c = unsafe { cfg.as_ref() }.copied().unwrap_or_default();
    reserve(mem_total, &c, pressed)
}

/// `skip_ws`; `false` on a null `cfg`.
///
/// # Safety
/// `cfg` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_tl_skip_ws(
    cfg: *const PnTexLimitCfg,
    pinned: bool,
    cur_frame: u64,
    last_frame: u64,
) -> bool {
    // SAFETY: the caller passes null or a valid pointer.
    unsafe { cfg.as_ref() }.is_some_and(|c| skip_ws(c, pinned, cur_frame, last_frame))
}

/// Whether taking `evict_bytes` out would leave less than the cache keeps, at `state`'s trim level; `true` (keep the image) on
/// a null pointer.
///
/// # Safety
/// The pointers are null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_tl_guard_ws(
    state: *const PnTexLimitState,
    cfg: *const PnTexLimitCfg,
    pinned: bool,
    total_bytes: u64,
    evict_bytes: u64,
    ws_bytes: u64,
) -> bool {
    // SAFETY: the caller passes null or valid pointers.
    let (Some(s), Some(c)) = (unsafe { (state.as_ref(), cfg.as_ref()) }) else {
        return true;
    };
    let keep = s.trim.keep(ws_bytes, keep_bytes(ws_bytes));
    guard_keep(c, pinned, total_bytes, evict_bytes, keep)
}

/// Whether the limit update that went from `old` to `limit` logs its line: the first, a change of 512 MiB or more, or a trim
/// level other than the one last logged.
///
/// # Safety
/// `state` is null or valid, and the caller's alone.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_tl_log_due(
    state: *mut PnTexLimitState,
    old: u64,
    limit: u64,
) -> bool {
    // SAFETY: the caller passes null or a valid pointer.
    let changed = unsafe { state.as_mut() }.is_some_and(|s| {
        let level = s.trim.level;
        std::mem::replace(&mut s.logged_level, level) != level
    });
    old == 0 || old.abs_diff(limit) >= 512 * MIB || changed
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tl_prune_due(total: u64, limit: u64, target: u64, more: bool) -> bool {
    prune_due(total, limit, target, more)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tl_budget_spent(budget_ns: u64, k: u32, spent_ns: u64) -> bool {
    budget_spent(budget_ns, k, spent_ns)
}

/// 0 live, 1 orphaned, 2 superseded (`dead_kind`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tl_dead_kind(
    cur_frame: u64,
    last_frame: u64,
    gpu_owned: bool,
    busy: bool,
    fence_pending: bool,
    newer_used: bool,
    owner_gone: bool,
) -> u32 {
    dead_kind(
        cur_frame,
        last_frame,
        gpu_owned,
        busy,
        fence_pending,
        newer_used,
        owner_gone,
    )
}

/// A GPU write in `frame` into `*last` / `*run` (`gpu_wrote`); nothing on a null pointer.
///
/// # Safety
/// `last` and `run` are null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_tl_gpu_wrote(last: *mut u64, run: *mut u32, frame: u64) {
    // SAFETY: the caller passes null or valid pointers.
    if let (Some(l), Some(r)) = (unsafe { last.as_mut() }, unsafe { run.as_mut() }) {
        gpu_wrote(l, r, frame);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_tl_gpu_allow(
    shrink: bool,
    guard: bool,
    last_frame: u64,
    wr_last: u64,
    wr_run: u32,
) -> bool {
    gpu_allow(shrink, guard, last_frame, wr_last, wr_run)
}
