// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! How much the images may take, and which go: `rt_texture::texlimit`'s rules with what the device, the system and the
//! images say now. The limit is measured every 60 frames or second, whichever is first, and four times as often
//! under memory pressure or while it falls.
//!
//! The caller of everything here holds the cache's lock, unless it says otherwise.

use super::lifetime::{cache, lock_free_pressed};
use super::pool::{LIGHTMAP_PROTECT_MAX_BYTES, is_baked_lightmap_desc, zeroed};
use super::{Tex, tex};
use crate::diag::cfmt::Hex;
use rt_config::epochs::PnEpochGateId;
use rt_gpu_hal::adaptive::mem_thresholds_mb;
use rt_gpu_hal::live::PnMemorySample;
use rt_memory::shadow::{PN_MEM_SH_DROP_DEAD, PN_MEM_SH_DROP_PRESSURE};
use rt_memory::{pn_mem_sh_gpu_dropped, pn_mem_sh_line, pn_mem_sh_tick};
use rt_texture::cache::PnTexCache;
use rt_texture::census::{
    Around, Now, alias_line, census, pressure_takes, top_resting_written_lines, way_back_line,
};
use rt_texture::content::PnTexContent;
use rt_texture::image::PnTexImg;
use rt_texture::live_images::{pn_tex_live_first, pn_tex_live_next};
use rt_texture::pn_tex_own_get;
use rt_texture::serial_map::pn_tex_map_get;
use rt_texture::texlimit::*;
use rt_texture::writeback::{
    PnTiledWbGroupPlan, PnTiledWbInvalid, PnTiledWbLevelIn, PnTiledWbLevelPlan, PnTiledWbPlanIn,
    plan_tiled_wb, tiled_wb_invalid_reason,
};
use std::ffi::{CStr, c_char, c_int};
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Mutex, OnceLock, PoisonError};

/// Frames between two looks at the dead images.
const SWEEP_FRAMES: u64 = 60;
/// Frames to skip before another proactive dead-image sweep over the cache limit
/// when the previous proactive sweep found no dead images.
const PROACTIVE_BACKOFF_FRAMES: u64 = 10;
/// On Arm's driver, cap non-urgent dead-image sweeps so a 200-image burst does not hit mid-race.
const ARM_DEAD_SWEEP_CAP: usize = 16;

fn sweep_dead_cap(arm_driver: bool, force: bool, count: usize) -> usize {
    if arm_driver && !force {
        count.min(ARM_DEAD_SWEEP_CAP)
    } else {
        count
    }
}

fn keeps_named_image(pressed: bool, urgent: bool) -> bool {
    !pressed && !urgent
}

fn checks_registered(gone: bool, newer_fast: bool, pressed: bool, urgent: bool) -> bool {
    (gone && keeps_named_image(pressed, urgent)) || (newer_fast && !urgent)
}

/// Maximum total bytes of pool-named baked lightmaps protected simultaneously under mild/moderate pressure.
const LIGHTMAP_PROTECT_TOTAL_MAX: u64 = 128 * 1024 * 1024;
/// The same while memory is critical, one image and all together: small ones stay. They are made whenever their pool slot is
/// written (`DM_VK_LIGHT_ATLAS_PREFETCH`), so evicting them only had them made again a few frames later, for as long as the game
/// ran (Mario Kart 8 Deluxe on a phone with 8 GB: 241 images of 2.8 MiB in all, 10 ms a frame).
const LIGHTMAP_CRITICAL_MAX_BYTES: u64 = 256 * 1024;
const LIGHTMAP_CRITICAL_TOTAL_MAX: u64 = 16 * 1024 * 1024;

/// The most bytes of one protected baked lightmap, and of all of them, at a trim level.
fn lightmap_caps(trim_level: u32) -> (u64, u64) {
    if trim_level < PN_TEX_TRIM_CRITICAL {
        (LIGHTMAP_PROTECT_MAX_BYTES, LIGHTMAP_PROTECT_TOTAL_MAX)
    } else {
        (LIGHTMAP_CRITICAL_MAX_BYTES, LIGHTMAP_CRITICAL_TOTAL_MAX)
    }
}

/// Maximum frames between background `mark_registered` refreshes when `DM_VK_EAGER_TEX=0`.
const LIGHTMAP_MARK_INTERVAL_FRAMES: u64 = 60;
static LAST_LM_MARK_FRAME: AtomicU64 = AtomicU64::new(0);

#[allow(clippy::too_many_arguments)]
fn protects_pool_lightmap(
    urgent: bool,
    trim_level: u32,
    pool_frame: u64,
    frame: u64,
    gpu_owned: bool,
    is_child: bool,
    bytes: u64,
    has_mem: bool,
    desc: &rt_ir::objects::PnNvnTexDesc,
) -> bool {
    !urgent
        && !gpu_owned
        && !is_child
        && pool_frame != 0
        && frame.saturating_sub(pool_frame) <= LIGHTMAP_MARK_INTERVAL_FRAMES
        && bytes <= lightmap_caps(trim_level).0
        && is_baked_lightmap_desc(false, has_mem, desc)
}

fn proactive_sweep_due(next_at: u64, frame: u64) -> bool {
    frame != 0 && (frame >= next_at || next_at.saturating_sub(frame) > PROACTIVE_BACKOFF_FRAMES)
}

fn next_proactive_frame(frame: u64, found_dead: bool) -> u64 {
    if found_dead {
        frame.saturating_add(1)
    } else {
        frame.saturating_add(PROACTIVE_BACKOFF_FRAMES)
    }
}

/// Whether the proactive dead GPU-written image sweep runs eagerly after `measure()`.
///
/// Always respects explicit `DM_VK_IMG_DEAD=0` (count-only mode) and the 10-frame backoff when
/// the previous proactive sweep found nothing dead. In addition to the legacy default-off
/// over-limit trigger (`switch < 0 && !gate_on`), fires eagerly when:
/// - `trim_level >= PN_TEX_TRIM_CRITICAL` (even before `total` crosses `limit`), or
/// - `trim_level >= PN_TEX_TRIM_TIGHT && limit != 0 && total > limit`.
///
/// `sweep_dead` still enforces every `holds`, `busy`, `last_fence`, `PN_TEX_TL_GPU_FRAMES`, and
/// `registered` safety guard.
fn eager_dead_sweep_due(
    switch: i32,
    gate_on: bool,
    trim_level: u32,
    limit: u64,
    total: u64,
    next_at: u64,
    frame: u64,
) -> bool {
    if switch == 0 || !proactive_sweep_due(next_at, frame) {
        return false;
    }
    let over_limit = limit != 0 && total > limit;
    let default_over_limit = over_limit && switch < 0 && !gate_on;
    let pressure_eager =
        trim_level >= PN_TEX_TRIM_CRITICAL || (trim_level >= PN_TEX_TRIM_TIGHT && over_limit);
    default_over_limit || pressure_eager
}

/// Next frame eligible for a proactive dead-image sweep over the cache limit.
static PROACTIVE_SWEEP_AT: AtomicU64 = AtomicU64::new(0);
/// Cumulative dead GPU-written image evictions, independent of the 64-line log cap.
static DEAD_EVICTED_N: AtomicU64 = AtomicU64::new(0);
static DEAD_EVICTED_BYTES: AtomicU64 = AtomicU64::new(0);
static DEAD_SUPERSEDED_EVICTED_N: AtomicU64 = AtomicU64::new(0);
static DEAD_ORPHAN_EVICTED_N: AtomicU64 = AtomicU64::new(0);

/// Snapshot of cumulative dead GPU-written image evictions:
/// `(images, bytes, superseded, orphaned)`.
pub fn dead_evicted_totals() -> (u64, u64, u64, u64) {
    (
        DEAD_EVICTED_N.load(Relaxed),
        DEAD_EVICTED_BYTES.load(Relaxed),
        DEAD_SUPERSEDED_EVICTED_N.load(Relaxed),
        DEAD_ORPHAN_EVICTED_N.load(Relaxed),
    )
}

#[derive(Default)]
struct DeadSweep {
    marked: Option<usize>,
    found_dead: bool,
}
/// What sweeps gave back because the images were too many, and when: the GPU is done with it a few frames later.
static GOING: AtomicU64 = AtomicU64::new(0);
static GOING_AT: AtomicU64 = AtomicU64::new(0);
const GOING_FRAMES: u64 = 8;

fn going(frame: u64) -> u64 {
    let fresh = frame.saturating_sub(GOING_AT.load(Relaxed)) < GOING_FRAMES;
    if fresh { GOING.load(Relaxed) } else { 0 }
}
/// `DM_VK_IMG_COLD`: frames an image is unused before it goes although the cache is under its limit, and the time a frame gives
/// to that. Off: that the CPU wrote a texture is known up to its first use only, so one made again can start empty.
const COLD_FRAMES: u64 = 600;
const COLD_NS: u64 = 2_000_000;
/// Raised per-frame eviction budget (64 ms) while over limit under critical trim (`trim >= 2`),
/// so small `DM_VK_PRUNE_MS` caps (e.g. 4 ms) cannot starve reclamation ahead of Android LMK.
const CRITICAL_TRIM_PRUNE_NS: u64 = 64_000_000;

/// Effective per-frame prune time budget in nanoseconds (`0` = unbudgeted).
///
/// - Cold prunes (under limit) always keep `COLD_NS` (or a smaller configured cap).
/// - `urgent` prunes (OS `onTrimMemory`, starved-texture retry) bypass the cap completely so
///   evictable images are reclaimed immediately before Android LMK shoots the process.
/// - Non-urgent prunes over limit under critical trim (`trim_level >= 2`, unpinned) raise small
///   caps to at least `CRITICAL_TRIM_PRUNE_NS` without stalling steady-state or light games.
fn prune_time_budget_ns(
    configured_ns: u64,
    urgent: bool,
    trim_level: u32,
    pinned: bool,
    over_limit: bool,
    cold: bool,
) -> u64 {
    if cold {
        return if configured_ns != 0 {
            configured_ns.min(COLD_NS)
        } else {
            COLD_NS
        };
    }
    if configured_ns == 0 || urgent {
        return 0;
    }
    if !pinned && trim_level >= PN_TEX_TRIM_CRITICAL && over_limit {
        return configured_ns.max(CRITICAL_TRIM_PRUNE_NS);
    }
    configured_ns
}

/// Baseline limit passed to [`PnTexLimitState::log_due`]: compare against the last logged limit
/// rather than only the previous measurement so gradual climbs under `trim >= 2` are visible.
fn last_logged_limit(old: u64, prev_logged: u64) -> u64 {
    match (old, prev_logged) {
        (0, _) => 0,
        (old, 0) => old,
        (_, prev) => prev,
    }
}
/// `DM_VK_IMG_IDLE_WB`: opt-in two-phase idle GPU-written texture write-back.
const IDLE_WB_SWEEP_FRAMES: u64 = 60;
const IDLE_WB_CAP: usize = 8;
const IDLE_WB_MAX_PENDING: usize = 128;
const IDLE_WB_LEVELS: usize = u32::BITS as usize;
const IDLE_WB_LAYERS: u32 = u32::BITS;

fn bit_mask(count: u32) -> u32 {
    if count == 0 {
        0
    } else if count >= u32::BITS {
        u32::MAX
    } else {
        (1u32 << count) - 1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IdleWbKind {
    Linear,
    Tiled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IdleWbPending {
    serial: u64,
    im_addr: usize,
    last_frame: u64,
    wb_fence: u64,
    prev_wb_fence: u64,
    gw_seq: u64,
    expected_levels: u32,
    expected_layers: u32,
    tiled_done_mask: u32,
    tiled_done_layers: u32,
    kind: IdleWbKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IdleWbDecision {
    Wait,
    Complete,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IdleWbCoverFail {
    NotReady,
    Shape,
    Invalid(PnTiledWbInvalid),
    Miss,
    Count,
}

impl IdleWbCoverFail {
    fn reason(self) -> &'static str {
        match self {
            Self::NotReady => "cover_ready",
            Self::Shape => "cover_shape",
            Self::Invalid(why) => match why {
                PnTiledWbInvalid::Geom => "cover_inv_geom",
                PnTiledWbInvalid::Td | PnTiledWbInvalid::Slices | PnTiledWbInvalid::Bpb => {
                    "cover_inv_bpb"
                }
                PnTiledWbInvalid::Range => "cover_inv_range",
                PnTiledWbInvalid::Wg => "cover_inv_wg",
                PnTiledWbInvalid::Stage => "cover_inv_stage",
                PnTiledWbInvalid::Miss => "cover_miss",
                PnTiledWbInvalid::None
                | PnTiledWbInvalid::Align
                | PnTiledWbInvalid::Gobs
                | PnTiledWbInvalid::Groups
                | PnTiledWbInvalid::Other => "cover_inv_other",
            },
            Self::Miss => "cover_miss",
            Self::Count => "cover_count",
        }
    }
}

/// Pure classifier mapping a [`plan_tiled_wb`] result for `n_lv` asked levels to an
/// [`IdleWbCoverFail`]. Checks `miss_mask` before `!valid` so images whose every level
/// missed placement (`count == 0`, `valid == false`) report `Miss` instead of `Invalid`.
fn classify_tiled_wb_plan_out(
    plan: &rt_texture::writeback::PnTiledWbPlanOut,
    n_lv: usize,
    invalid_why: impl FnOnce() -> PnTiledWbInvalid,
) -> Result<(), IdleWbCoverFail> {
    if plan.miss_mask != 0 {
        return Err(IdleWbCoverFail::Miss);
    }
    if !plan.valid {
        return Err(IdleWbCoverFail::Invalid(invalid_why()));
    }
    if plan.n_levels as usize != n_lv {
        return Err(IdleWbCoverFail::Count);
    }
    Ok(())
}

/// Zero-allocation per-sweep skip-reason tally for resting GPU-written images.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct IdleWbSkips {
    frame: u64,
    not_idle: u32,
    waits: u32,
    holds: u32,
    busy: u32,
    rsc: u32,
    fam: u32,
    z: u32,
    tf: u32,
    base: u32,
    special: u32,
    already: u32,
    cap: u32,
    lin_pool: u32,
    kind_lv: u32,
    pflags: u32,
    kind: u32,
    cover: u32,
    cover_ready: u32,
    cover_shape: u32,
    cover_invalid: u32,
    cover_miss: u32,
    cover_count: u32,
    inv_geom: u32,
    inv_bpb: u32,
    inv_range: u32,
    inv_wg: u32,
    inv_stage: u32,
    inv_other: u32,
    wb_due: u32,
    top_serial: u64,
    top_bytes: u64,
    top_reason: &'static str,
    top_is_pflags: bool,
}

impl IdleWbSkips {
    fn note_cover_fail(&mut self, fail: IdleWbCoverFail) {
        self.cover += 1;
        match fail {
            IdleWbCoverFail::NotReady => self.cover_ready += 1,
            IdleWbCoverFail::Shape => self.cover_shape += 1,
            IdleWbCoverFail::Invalid(why) => {
                self.cover_invalid += 1;
                match why {
                    PnTiledWbInvalid::Geom => self.inv_geom += 1,
                    PnTiledWbInvalid::Td | PnTiledWbInvalid::Slices | PnTiledWbInvalid::Bpb => {
                        self.inv_bpb += 1
                    }
                    PnTiledWbInvalid::Range => self.inv_range += 1,
                    PnTiledWbInvalid::Wg => self.inv_wg += 1,
                    PnTiledWbInvalid::Stage => self.inv_stage += 1,
                    PnTiledWbInvalid::None
                    | PnTiledWbInvalid::Align
                    | PnTiledWbInvalid::Gobs
                    | PnTiledWbInvalid::Miss
                    | PnTiledWbInvalid::Groups
                    | PnTiledWbInvalid::Other => self.inv_other += 1,
                }
            }
            IdleWbCoverFail::Miss => self.cover_miss += 1,
            IdleWbCoverFail::Count => self.cover_count += 1,
        }
    }

    /// Tracks the largest skipped resting GPU-written image, preferring non-`pflags` images so
    /// CPU-accessible candidates (e.g. `serial 188`) are never hidden behind virtual-pool targets.
    fn note_top(&mut self, serial: u64, bytes: u64, reason: &'static str, is_pflags: bool) {
        let replace = match (self.top_is_pflags, is_pflags) {
            (true, false) => true,
            (false, true) => false,
            _ => bytes > self.top_bytes,
        };
        if replace || self.top_serial == 0 {
            self.top_serial = serial;
            self.top_bytes = bytes;
            self.top_reason = reason;
            self.top_is_pflags = is_pflags;
        }
    }

    fn format_line(&self) -> String {
        let top = if self.top_serial != 0 {
            format!(
                " (top: serial {} reason={})",
                self.top_serial, self.top_reason
            )
        } else {
            String::new()
        };
        let cover_detail = if self.cover != 0 {
            format!(
                "(r={},s={},i={},m={},c={})",
                self.cover_ready,
                self.cover_shape,
                self.cover_invalid,
                self.cover_miss,
                self.cover_count,
            )
        } else {
            String::new()
        };
        let inv_detail = if self.cover_invalid != 0 {
            format!(
                " inv(g={},b={},r={},w={},t={},o={})",
                self.inv_geom,
                self.inv_bpb,
                self.inv_range,
                self.inv_wg,
                self.inv_stage,
                self.inv_other,
            )
        } else {
            String::new()
        };
        format!(
            "ctl: idle write-back skips (frame {}): not_idle={} waits={} holds={} busy={} rsc={} fam={} z={} tf={} base={} special={} already={} cap={} lin_pool={} kind_lv={} pflags={} kind={} cover={}{cover_detail}{inv_detail} wb_due={}{top}",
            self.frame,
            self.not_idle,
            self.waits,
            self.holds,
            self.busy,
            self.rsc,
            self.fam,
            self.z,
            self.tf,
            self.base,
            self.special,
            self.already,
            self.cap,
            self.lin_pool,
            self.kind_lv,
            self.pflags,
            self.kind,
            self.cover,
            self.wb_due,
        )
    }
}

#[derive(Default)]
struct IdleWbState {
    pending: Vec<IdleWbPending>,
    next_sweep_frame: u64,
    last_skips: IdleWbSkips,
}

static IDLE_WB: Mutex<IdleWbState> = Mutex::new(IdleWbState {
    pending: Vec::new(),
    next_sweep_frame: 0,
    last_skips: IdleWbSkips {
        frame: 0,
        not_idle: 0,
        waits: 0,
        holds: 0,
        busy: 0,
        rsc: 0,
        fam: 0,
        z: 0,
        tf: 0,
        base: 0,
        special: 0,
        already: 0,
        cap: 0,
        lin_pool: 0,
        kind_lv: 0,
        pflags: 0,
        kind: 0,
        cover: 0,
        cover_ready: 0,
        cover_shape: 0,
        cover_invalid: 0,
        cover_miss: 0,
        cover_count: 0,
        inv_geom: 0,
        inv_bpb: 0,
        inv_range: 0,
        inv_wg: 0,
        inv_stage: 0,
        inv_other: 0,
        wb_due: 0,
        top_serial: 0,
        top_bytes: 0,
        top_reason: "",
        top_is_pflags: false,
    },
});
static IDLE_WB_HAS_PENDING: AtomicBool = AtomicBool::new(false);
static IDLE_WB_QUEUED_N: AtomicU64 = AtomicU64::new(0);
static IDLE_WB_DONE_N: AtomicU64 = AtomicU64::new(0);
static IDLE_WB_BYTES: AtomicU64 = AtomicU64::new(0);
static IDLE_WB_CANCELLED_N: AtomicU64 = AtomicU64::new(0);

/// Returns `Some(expected_layer_count)` if a tiled idle write-back entry matches `(serial, im_addr, last_frame)`.
/// Fast-paths on a single atomic load when no idle write-back entries are pending.
pub(super) fn idle_wb_pending_tiled(serial: u64, im_addr: usize, last_frame: u64) -> Option<u32> {
    if !IDLE_WB_HAS_PENDING.load(Acquire) {
        return None;
    }
    let state = IDLE_WB.lock().unwrap_or_else(PoisonError::into_inner);
    state
        .pending
        .iter()
        .find(|e| {
            e.kind == IdleWbKind::Tiled
                && e.serial == serial
                && e.im_addr == im_addr
                && e.last_frame == last_frame
        })
        .map(|e| e.expected_layers.count_ones())
}

/// Records levels actually emitted by `tiled_back` for one `layer` of an in-flight idle write-back entry.
/// For `layer == 0`, `tiled_done_mask` accumulates across split calls; for every layer, its bit in
/// `tiled_done_layers` is set only when ALL `expected_levels` succeeded in that layer.
/// Fast-paths on a single atomic load when no idle write-back entries are pending.
pub(super) fn note_idle_wb_tiled_layer_done(
    serial: u64,
    im_addr: usize,
    last_frame: u64,
    layer: u32,
    done_mask: u32,
    wb_fence: u64,
) {
    if done_mask == 0 || layer >= IDLE_WB_LAYERS || !IDLE_WB_HAS_PENDING.load(Acquire) {
        return;
    }
    let mut state = IDLE_WB.lock().unwrap_or_else(PoisonError::into_inner);
    for entry in &mut state.pending {
        if entry.kind == IdleWbKind::Tiled
            && entry.serial == serial
            && entry.im_addr == im_addr
            && entry.last_frame == last_frame
        {
            if layer == 0 {
                entry.tiled_done_mask |= done_mask;
            }
            if entry.expected_levels != 0
                && ((done_mask & entry.expected_levels) == entry.expected_levels
                    || (layer == 0
                        && (entry.tiled_done_mask & entry.expected_levels)
                            == entry.expected_levels))
            {
                entry.tiled_done_layers |= 1u32 << layer;
            }
            entry.wb_fence = entry.wb_fence.max(wb_fence);
            break;
        }
    }
}

/// Snapshot of cumulative idle write-back totals: `(queued, completed, bytes, cancelled)`.
#[allow(dead_code)]
pub fn idle_wb_totals() -> (u64, u64, u64, u64) {
    (
        IDLE_WB_QUEUED_N.load(Relaxed),
        IDLE_WB_DONE_N.load(Relaxed),
        IDLE_WB_BYTES.load(Relaxed),
        IDLE_WB_CANCELLED_N.load(Relaxed),
    )
}

fn idle_wb_complete_gw_seen(current: u64, queued_gw_seq: u64) -> u64 {
    current.max(queued_gw_seq)
}

fn idle_wb_skips_line() -> String {
    let state = IDLE_WB.lock().unwrap_or_else(PoisonError::into_inner);
    state.last_skips.format_line()
}

fn idle_wb_fence_for_queue(recorded: u64, fence_last: u64) -> u64 {
    recorded.max(fence_last)
}

/// Parses startup `DM_VK_TEX_MIP_WRITEBACK` using `parse_c_bool`-compatible values.
fn parse_tex_mip_writeback(raw: Option<&str>) -> bool {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    matches!(s.to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes")
}

fn tex_mip_writeback_from_env() -> bool {
    static CFG: OnceLock<bool> = OnceLock::new();
    *CFG.get_or_init(|| {
        // SAFETY: static NUL-terminated key owned by this binary; returned pointer is static.
        let ptr =
            unsafe { rt_config::env_store::pn_rt_env_get(c"DM_VK_TEX_MIP_WRITEBACK".as_ptr()) };
        if ptr.is_null() {
            return false;
        }
        // SAFETY: non-null NUL-terminated string owned by `rt_config::env_store`.
        let raw = unsafe { CStr::from_ptr(ptr) }.to_str().ok();
        parse_tex_mip_writeback(raw)
    })
}

fn idle_wb_should_sweep(cfg_enabled: bool, live_idle_wb: bool) -> bool {
    super::write_back::tex_mip_writeback_enabled(cfg_enabled, live_idle_wb)
}

fn idle_wb_allows_linear(live_idle_wb: bool) -> bool {
    live_idle_wb
}

fn idle_wb_tf_blocked(tf: u8) -> bool {
    // Only skip images actively following CPU writes under tex-follow (`im.tf != 0`),
    // not every GPU-owned image registered in `g_tfgw` (`im.tf_in != 0`).
    tf != 0
}

fn idle_wb_can_queue(pending_len: usize, queued_this_sweep: usize, already_pending: bool) -> bool {
    queued_this_sweep < IDLE_WB_CAP && pending_len < IDLE_WB_MAX_PENDING && !already_pending
}

fn idle_wb_next_sweep_frame(frame: u64, cap_hit: bool) -> u64 {
    if cap_hit {
        frame.saturating_add(1)
    } else {
        frame.saturating_add(IDLE_WB_SWEEP_FRAMES)
    }
}

#[allow(clippy::too_many_arguments)]
fn idle_wb_step(
    entry: &IdleWbPending,
    live_match: bool,
    last_frame: u64,
    gpu_owned: bool,
    wb_pending: bool,
    tiled_wb_levels: u32,
    wb_fence_after: u64,
    done: u64,
    busy: bool,
    last_fence: u64,
) -> IdleWbDecision {
    if !live_match || last_frame != entry.last_frame || !gpu_owned {
        return IdleWbDecision::Cancel;
    }
    if wb_pending || done <= entry.wb_fence {
        return IdleWbDecision::Wait;
    }
    if entry.kind == IdleWbKind::Linear && wb_fence_after <= entry.prev_wb_fence {
        return IdleWbDecision::Cancel;
    }
    if entry.kind == IdleWbKind::Tiled
        && (entry.expected_levels == 0
            || entry.tiled_done_mask != entry.expected_levels
            || entry.expected_layers == 0
            || entry.tiled_done_layers != entry.expected_layers)
    {
        return IdleWbDecision::Cancel;
    }
    if tiled_wb_levels != 0 || busy || (last_fence != 0 && done < last_fence) {
        return IdleWbDecision::Cancel;
    }
    IdleWbDecision::Complete
}
/// `PnLiveControls::debug_flags`: `DM_VK_MEMLOG` `img=` and `DM_VK_EAGER_TEX` are in force.
const DEBUG_EAGER: u64 = 1 << 41;
const DEBUG_MEMLOG: u64 = 1 << 43;

/// What the limit asks the replay for. None may be null but `file_backed`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbLimitHost {
    /// `CLOCK_MONOTONIC`, in nanoseconds.
    pub now: unsafe extern "C" fn() -> u64,
    /// The system's memory, with its pressure when asked for.
    pub memory: unsafe extern "C" fn(pressure: bool) -> PnMemorySample,
    /// The heap images are allocated from: its size, and its budget and use when the driver says them, else 0.
    pub image_heap: unsafe extern "C" fn(size: *mut u64, budget: *mut u64, used: *mut u64),
    /// The HAL's advice to shrink the caches, 0 to 2; the most this device's images should take with so much memory
    /// available, 0 = no matter; its budget for them, and the available memory it measured, both in MiB.
    pub trim: unsafe extern "C" fn() -> u8,
    pub cap: unsafe extern "C" fn(available: u64, pressed: c_int) -> u64,
    pub budget_mb: unsafe extern "C" fn() -> u32,
    pub available_mb: unsafe extern "C" fn() -> u32,
    /// The zeroed memory images share, and the families' allocations.
    pub shared_bytes: unsafe extern "C" fn() -> u64,
    /// The bytes of the memory pools' file-backed copies, null = not counted (`DM_VK_IMG_FB_AVAIL=0`).
    pub file_backed: Option<unsafe extern "C" fn() -> u64>,
    /// A movie is playing.
    pub movie: unsafe extern "C" fn() -> c_int,
    /// The default of a rule that newer games have.
    pub gate: unsafe extern "C" fn(gate: PnEpochGateId) -> c_int,
    /// Non-blocking try-lock for the cache's mutex, null = unavailable.
    /// Returns non-zero if acquired; caller releases with `write_back.lock(0)`.
    pub try_lock: Option<unsafe extern "C" fn() -> c_int>,
    /// Returns empty image memory blocks to Vulkan after background trim, null = none.
    pub trim_blocks: Option<unsafe extern "C" fn(drop_all_empty: c_int)>,
    /// Current `PnTexGw::seq` sequence number for idle write-back `gw_seen` monotonicity, null = none.
    pub gw_seq: Option<unsafe extern "C" fn() -> u64>,
}

/// The first `times` calls.
fn some(said: &AtomicU32, times: u32) -> bool {
    said.fetch_add(1, Relaxed) < times
}

/// The plan's input and its order, kept from one prune to the next.
struct Plan {
    images: Vec<PnEvictCand>,
    order: Vec<u32>,
}

static PLAN: Mutex<Plan> = Mutex::new(Plan {
    images: Vec::new(),
    order: Vec::new(),
});

/// Every method that takes the cache needs its lock.
impl Tex {
    /// The switches: `DM_VK_IMG_RESERVE_MB` picks the RAM reserve's rule, `DM_VK_IMG_PSI` the pressure policy and the marks of
    /// its thresholds.
    fn limit_cfg(&self) -> PnTexLimitCfg {
        let Some(live) = self.live() else {
            return PnTexLimitCfg::default();
        };
        let mark = |bits: &AtomicU32| f64::from(f32::from_bits(bits.load(Relaxed)));
        cfg_check(PnTexLimitCfg {
            mb: live.img_reserve_mb.load(Relaxed) as i32,
            psi: live.img_psi_enabled.load(Relaxed).into(),
            hold: mark(&live.img_psi_hold_bits),
            ease: mark(&live.img_psi_ease_bits),
            shrink: mark(&live.img_psi_shrink_bits),
        })
    }

    /// A live switch that is on (1), off (0) or the default of `gate` (-1).
    pub(super) fn gated(&self, switch: i32, gate: PnEpochGateId) -> bool {
        match switch {
            // SAFETY: a plain query.
            ..0 => unsafe { (self.host.limit.gate)(gate) != 0 },
            on => on != 0,
        }
    }

    /// `DM_VK_IMG_GPU_ONCE`: under memory pressure only a GPU-written image that the game draws again may go; off: any that is
    /// unused long enough.
    fn keeps_once(&self) -> bool {
        let switch = self.live().map_or(-1, |l| l.img_gpu_once.load(Relaxed));
        self.gated(switch, PnEpochGateId::VkImgGpuOnce)
    }

    /// The images' memory with that of the ones that wait for the GPU to be destroyed, but for what the last sweep of the dead
    /// ones gave back: it is on its way, and nothing else has to go for it.
    unsafe fn total_bytes(&self, c: *mut PnTexCache, frame: u64) -> u64 {
        // SAFETY: the caller's contract.
        let (images, waiting) = unsafe { (self.image_bytes(c), (*c).retiring.load(Relaxed)) };
        images + waiting.saturating_sub(going(frame))
    }

    /// The images' memory now (including live parked images retained in [`super::park`]).
    pub(super) unsafe fn image_bytes(&self, c: *const PnTexCache) -> u64 {
        // SAFETY: the cache, and a plain query.
        unsafe { (*c).bytes + (self.host.limit.shared_bytes)() + super::park::park_total_bytes() }
    }

    /// Measures the limit, when it is time or `urgent`.
    unsafe fn measure(&self, c: *mut PnTexCache, cfg: &PnTexLimitCfg, frame: u64, urgent: bool) {
        let host = &self.host.limit;
        // SAFETY: the cache, here to the end.
        let (b, retiring) = unsafe { (&mut (*c).budget, (*c).retiring.load(Relaxed)) };
        let pin = self.live().map_or(0, |l| l.img_limit_mb.load(Relaxed));
        let pin = u64::from(pin.min(i32::MAX as u32)) << 20;
        let was_pinned = b.pinned;
        b.pinned = pin != 0;
        // SAFETY: a plain query.
        let now = unsafe { (host.now)() };
        let (frames, ns) = (
            frame.saturating_sub(b.measured),
            now.saturating_sub(b.measured_ns),
        );
        if !urgent && b.limit != 0 && !b.state.due(frames, ns) {
            return;
        }
        (b.measured, b.measured_ns) = (frame, now);
        // SAFETY: plain queries, with room for their answers.
        let mut i = unsafe {
            PnTexLimitIn {
                img_bytes: self.image_bytes(c) + retiring,
                psi_some10: -1.0,
                trim_level: (host.trim)().into(),
                fb_bytes: host.file_backed.map_or(0, |f| f()),
                ..Default::default()
            }
        };
        let was = b.state.pressed && !b.pinned;
        let (mut stalled, mut pressed) = (-1.0, false);
        let limit = if b.pinned {
            // the pinned limit replaces the rule: pressure is not measured, and must not stay
            b.state.pin();
            pin
        } else {
            // SAFETY: as above.
            unsafe {
                let m = (host.memory)(cfg.psi != 0);
                (i.mem_total, i.mem_avail, i.psi_some10) = (m.total, m.available, m.some);
                stalled = m.full;
                (host.image_heap)(&mut i.heap_size, &mut i.heap_budget, &mut i.heap_usage);
                let used = |im: &&*mut PnTexImg| keep_ws(frame, (***im).last_frame);
                if frame != 0 {
                    i.ws_bytes = (*c).live().iter().filter(used).map(|&im| (*im).bytes).sum();
                }
            }
            pressed = psi_update(&mut b.state, cfg, i.psi_some10, i.mem_total, i.mem_avail);
            // SAFETY: as above.
            unsafe {
                i.hal_cap_bytes = (host.cap)(i.mem_avail, pressed.into());
                i.hal_cap_calm = (host.cap)(u64::MAX, 0);
            }
            let (tight, critical, margin) = mem_thresholds_mb((i.mem_total >> 20) as u32);
            i.relief = u64::from(tight + margin) << 20;
            i.critical = u64::from(critical) << 20;
            let prev_limit = if was_pinned { 0 } else { b.limit };
            b.state.limit_with_prev(&i, cfg, pressed, prev_limit)
        };
        self.shadow_line();
        // where the pressure rule gives memory back, GPU-written images may go
        b.shrink = !b.pinned && cfg.psi == 1 && pressed && i.psi_some10 >= cfg.shrink;
        b.pressed.store(pressed, Relaxed);
        let mib = |bytes: u64| bytes as f64 / 1_048_576.0;
        let kept_free = mib(reserve(i.mem_total, cfg, pressed));
        static PRESSED: AtomicU32 = AtomicU32::new(0);
        if pressed != was && some(&PRESSED, 32) {
            self.log(format!(
                "image cache: memory pressure {:.1} % (some avg10): {}, limit {} MiB, images {:.0} MiB (working set {:.0} MiB, MemAvailable {:.0} MiB, reserve {kept_free:.0} MiB)",
                i.psi_some10.max(0.0),
                match pressed {
                    true if i.psi_some10 >= cfg.shrink => "shrinking",
                    true => "holding",
                    false => "eased, the RAM rule again",
                },
                limit >> 20,
                mib(i.img_bytes),
                mib(i.ws_bytes),
                mib(i.mem_avail)
            ));
        }
        let old = std::mem::replace(&mut b.limit, limit);
        b.ws = i.ws_bytes;
        static LIMITS: AtomicU32 = AtomicU32::new(0);
        static LOGGED_LIMIT: AtomicU64 = AtomicU64::new(0);
        let prev_logged = last_logged_limit(old, LOGGED_LIMIT.load(Relaxed));
        if b.state.log_due(prev_logged, limit) && some(&LIMITS, 16) {
            LOGGED_LIMIT.store(limit, Relaxed);
            self.log(if b.pinned {
                format!(
                    "image cache limit {} MiB (DM_VK_IMG_LIMIT_MB; images {:.0} MiB)",
                    limit >> 20,
                    mib(i.img_bytes)
                )
            } else {
                format!(
                    "image cache limit {} MiB: images {:.0} MiB, MemTotal {:.0} MiB, MemAvailable {:.0} MiB (reserve {kept_free:.0}), image heap {:.0} MiB, budget {:.0} MiB, usage {:.0} MiB{} (hal_cap {:.0} MiB, trim level {})",
                    limit >> 20,
                    mib(i.img_bytes),
                    mib(i.mem_total),
                    mib(i.mem_avail),
                    mib(i.heap_size),
                    mib(i.heap_budget),
                    mib(i.heap_usage),
                    if self.dev.memory_budget { "" } else { " (no VK_EXT_memory_budget)" },
                    mib(i.hal_cap_bytes),
                    i.trim_level
                )
            });
        }
        self.tell(b, &i, cfg, pressed, stalled);
    }

    /// `rt-memory`'s counts of the images' lives, every 30 measurements.
    fn shadow_line(&self) {
        if !pn_mem_sh_tick(self.watched().0) {
            return;
        }
        let mut line = [0u8; 1024];
        // SAFETY: room for the line, which ends in a zero.
        let differences = unsafe { pn_mem_sh_line(line.as_mut_ptr().cast(), line.len()) };
        let text = String::from_utf8_lossy(line.split(|&b| b == 0).next().unwrap_or(&[]));
        if differences != 0 {
            self.say_red(&text);
        } else {
            self.log(text.into_owned());
        }
    }

    /// `DM_VK_MEMLOG` `img=<seconds>`: what the limit goes by, and what it has cost since the last line.
    fn tell(
        &self,
        b: &mut PnTexBudget,
        i: &PnTexLimitIn,
        c: &PnTexLimitCfg,
        pressed: bool,
        stalled: f64,
    ) {
        let Some(live) = self.live() else {
            return;
        };
        let every = f64::from(f32::from_bits(live.memlog_img_s_bits.load(Relaxed)));
        if live.debug_flags.load(Relaxed) & DEBUG_MEMLOG == 0 || every <= 0.0 {
            return;
        }
        // SAFETY: a plain query.
        let now = unsafe { (self.host.limit.now)() };
        if now < b.tell_at {
            return;
        }
        b.tell_at = now + (every * 1e9) as u64;
        let mib = |bytes: u64| bytes as f64 / 1_048_576.0;
        let [made_n, made, gone_n, gone] = b.told;
        self.log(format!(
            "image cache pressure: limit {:.0} MiB, images {:.0} MiB (working set {:.0} MiB in {PN_TEX_TL_WS_FRAMES} frames), MemAvailable {:.0} MiB of {:.0} MiB (reserve {:.0}), PSI some avg10 {:.1} % / full {:.1} %; {}; since the last line made {} images ({:.0} MiB), evicted {} ({:.0} MiB); GPU-written: evicted {} ({:.0} MiB) since start, drawn once and kept at the last pressed prune {} ({:.0} MiB)",
            mib(b.limit),
            mib(i.img_bytes),
            mib(i.ws_bytes),
            mib(i.mem_avail),
            mib(i.mem_total),
            mib(reserve(i.mem_total, c, pressed)),
            i.psi_some10.max(0.0),
            stalled.max(0.0),
            if c.psi == 0 {
                "pressure term off (DM_VK_IMG_PSI=0)"
            } else if pressed {
                "under memory pressure: an eighth of RAM reserved, what is not the working set given back from the shrink mark"
            } else {
                "no memory pressure: the RAM rule"
            },
            b.made_n - made_n,
            mib(b.made_bytes - made),
            b.gone_n - gone_n,
            mib(b.gone_bytes - gone),
            b.gpu_gone_n,
            mib(b.gpu_gone_bytes),
            b.once_n,
            mib(b.once_bytes)
        ));
        b.told = [b.made_n, b.made_bytes, b.gone_n, b.gone_bytes];
    }

    /// Images that go before the limit asks for it: GPU-written ones whose storage another image took over, or whose texture is
    /// gone. A GPU-written image is no candidate of the prune, and a texture finds one again only by its storage and shape. Unity
    /// draws its targets at a new size over the same memory (1530x861, 1361x766, ...), so every size made an image, and the old ones
    /// stayed until the GPU ran out of memory (issue #1499). `DM_VK_IMG_DEAD=0`: only counted.
    ///
    /// `force`: bypass the sweep interval and the Arm burst cap.
    /// `urgent`: the system asks for memory or VRAM allocation failed (`feed()`): evict kept named images too, even when
    /// more than 1536 MiB of system RAM is free.
    unsafe fn sweep_dead(
        &self,
        c: *mut PnTexCache,
        frame: u64,
        force: bool,
        urgent: bool,
    ) -> DeadSweep {
        let host = &self.host.limit;
        // SAFETY: the cache, here to the end.
        let b = unsafe { &raw mut (*c).budget };
        // SAFETY: as above.
        unsafe {
            if !force && frame < (*b).sweep_at {
                return DeadSweep::default();
            }
            (*b).sweep_at = frame + SWEEP_FRAMES;
        }
        let switch = self.live().map_or(-1, |l| l.img_dead.load(Relaxed));
        let mut on = self.gated(switch, PnEpochGateId::VkImgDead);
        let mut short = false;
        // SAFETY: a plain query, and the cache.
        let pressed = unsafe {
            // (the stall time alone does not do: not every phone lets the app read it, and `pressed` is then never set)
            (*b).state.pressed || (1..1536).contains(&(host.available_mb)())
        };
        if switch < 0 && !on {
            // SAFETY: the cache, and a plain query.
            short = unsafe {
                // The device's budget is no reason: on a phone of the 8 GB class Super Mario Odyssey is over it whenever it runs.
                // Twice that is, where the limit is gigabytes.
                let budget = u64::from((host.budget_mb)()) << 21;
                let most = match ((*b).limit, budget) {
                    (0, most) | (most, 0) => most,
                    (limit, budget) => limit.min(budget),
                };
                pressed || most != 0 && self.total_bytes(c, frame) > most
            };
            on = short;
        }
        // SAFETY: a plain query.
        let done = unsafe { (self.host.lifetime.done)() };
        let mut dead = Vec::new();
        let mut found = [(0u32, 0u64); 2];
        let mut marked = None;
        let mut pooled = (0u32, 0u64);
        let superseded_frames = if force || pressed {
            PN_TEX_TL_GPU_SUPERSEDED_PRESSED_FRAMES
        } else {
            PN_TEX_TL_GPU_SUPERSEDED_FRAMES
        };
        let orphan_frames = if pressed {
            PN_TEX_TL_GPU_ORPHAN_PRESSED_FRAMES
        } else {
            PN_TEX_TL_GPU_FRAMES
        };
        // SAFETY: the live images.
        for &at in unsafe { (*c).live() } {
            // SAFETY: as above.
            let im = unsafe { &*at };
            let busy = im.holds != 0
                || im.nkids != 0
                || im.linger != 0
                || im.is_video != 0
                || im.rw_pend != 0
                || im.cpu_dirty != 0
                || !im.par.is_null();
            let waits = im.last_fence != 0 && done < im.last_fence;
            let age = if im.last_frame != 0 {
                frame.saturating_sub(im.last_frame)
            } else {
                0
            };
            if im.gpu_owned == 0 || busy || waits || age < superseded_frames {
                continue;
            }
            // SAFETY: as above, and the cache's own tables.
            let (newer_any, newer_fast, gone) = unsafe {
                if age >= PN_TEX_TL_GPU_FRAMES {
                    let newer = self.newer_over(c, at);
                    let gone = !newer && age >= orphan_frames && self.texture_gone(c, im.serial);
                    (newer, false, gone)
                } else {
                    let fast = self.newer_gpu_superseded(c, at);
                    let gone = !fast && age >= orphan_frames && self.texture_gone(c, im.serial);
                    (false, fast, gone)
                }
            };
            let newer = newer_any || newer_fast;
            let (last, size) = (im.last_frame, im.bytes);
            // the walk over the pools' textures is made once, at the first image whose object is gone (or superseded early).
            // Early superseded eviction (< 120 frames) always checks pool registration unless VRAM is urgent, so active
            // shadow/lightmap pool textures are not evicted after 8 frames under normal memory pressure.
            let check_reg = checks_registered(gone, newer_fast, pressed, urgent);
            let registered = check_reg && {
                // SAFETY: the lock is held; it writes the images' `pool_frame`, and `im` is not used after it.
                unsafe {
                    marked.get_or_insert_with(|| self.mark_registered(frame));
                    (*at).pool_frame == frame
                }
            };
            if newer_fast && registered {
                pooled.0 += 1;
                pooled.1 += size;
                continue;
            }
            let kind = dead_kind_with_age(
                frame,
                last,
                true,
                busy,
                waits,
                newer,
                gone,
                registered,
                superseded_frames,
                orphan_frames,
            );
            let (n, bytes) = match kind {
                0 if registered => &mut pooled,
                0 => continue,
                _ => {
                    dead.push((at, kind));
                    &mut found[kind as usize - 1]
                }
            };
            *n += 1;
            *bytes += size;
        }
        if pooled.0 != 0 {
            static KEPT: AtomicU32 = AtomicU32::new(0);
            if some(&KEPT, 16) {
                self.log(format!(
                    "GPU-written images whose texture object is gone, kept because a texture pool still has them: {} ({:.1} MiB)",
                    pooled.0,
                    pooled.1 as f64 / 1_048_576.0
                ));
            }
        }
        if dead.is_empty() {
            return DeadSweep {
                marked,
                found_dead: false,
            };
        }
        let evict_n = sweep_dead_cap(self.dev.arm_driver, force, dead.len());
        let capped = evict_n < dead.len();
        // SAFETY: images found just now that nobody uses; evicting one leaves the others.
        let after = unsafe {
            let before = self.image_bytes(c);
            if on {
                let (mut superseded_n, mut orphan_n) = (0u64, 0u64);
                for &(im, kind) in &dead[..evict_n] {
                    if kind == 1 {
                        orphan_n += 1;
                    } else {
                        superseded_n += 1;
                    }
                    self.evict_written(c, im, frame, PN_MEM_SH_DROP_DEAD);
                }
                if capped {
                    // Drain remaining dead images across subsequent frames instead of waiting SWEEP_FRAMES.
                    (*b).sweep_at = frame + 1;
                }
                let freed = before.saturating_sub(self.image_bytes(c));
                if short && !pressed {
                    GOING.store(going(frame) + freed, Relaxed);
                    GOING_AT.store(frame, Relaxed);
                }
                DEAD_EVICTED_N.fetch_add(evict_n as u64, Relaxed);
                DEAD_EVICTED_BYTES.fetch_add(freed, Relaxed);
                DEAD_SUPERSEDED_EVICTED_N.fetch_add(superseded_n, Relaxed);
                DEAD_ORPHAN_EVICTED_N.fetch_add(orphan_n, Relaxed);
                (*b).gone_n += evict_n as u64;
                (*b).gone_bytes += freed;
            }
            self.image_bytes(c)
        };
        static SAID: AtomicU32 = AtomicU32::new(0);
        if some(&SAID, 64) {
            let mib = |bytes: u64| bytes as f64 / 1_048_576.0;
            let [(orphans, orphaned), (olds, superseded)] = found;
            self.log(format!(
                "dead GPU-written images: {olds} superseded ({:.1} MiB), {orphans} orphaned ({:.1} MiB){}{}; {} live, {:.0} MiB of images (DM_VK_IMG_DEAD={})",
                mib(superseded),
                mib(orphaned),
                match (short, on) {
                    (true, _) => ", evicted (mem pressure)",
                    (_, true) => ", evicted",
                    _ => ", kept",
                },
                if on && capped {
                    ", capped at 16"
                } else {
                    ""
                },
                // SAFETY: as above.
                unsafe { (*c).live().len() },
                mib(after),
                i32::from(on)
            ));
        }
        DeadSweep {
            marked,
            found_dead: true,
        }
    }

    /// Whether another image over the storage of `im` was used after it.
    pub(super) unsafe fn newer_over(&self, c: *mut PnTexCache, im: *mut PnTexImg) -> bool {
        // SAFETY: the live images.
        unsafe {
            let (mem, mut place) = ((*im).mem, 0);
            if mem.is_null() {
                return false;
            }
            let live = &raw const (*c).live;
            let mut other = pn_tex_live_first(live, mem, &mut place);
            while !other.is_null() {
                if other != im && (*other).last_frame > (*im).last_frame {
                    return true;
                }
                other = pn_tex_live_next(live, other, mem, &mut place);
            }
        }
        false
    }

    /// Stricter check for early (< 120 frame) superseded GPU-written eviction: requires another
    /// live GPU-written image over the exact same `mem` pointer with matching format, target,
    /// mip levels, array layers, and sample count (allowing dynamic-res width/height changes).
    pub(super) unsafe fn newer_gpu_superseded(
        &self,
        c: *mut PnTexCache,
        im: *mut PnTexImg,
    ) -> bool {
        // SAFETY: the live images.
        unsafe {
            let cur = &*im;
            let (mem, mut place) = (cur.mem, 0);
            if mem.is_null() {
                return false;
            }
            let live = &raw const (*c).live;
            let mut other = pn_tex_live_first(live, mem, &mut place);
            while !other.is_null() {
                if other != im {
                    let o = &*other;
                    if o.gpu_owned != 0
                        && o.last_frame > cur.last_frame
                        && o.d.format == cur.d.format
                        && o.d.target == cur.d.target
                        && o.levels == cur.levels
                        && o.layers == cur.layers
                        && o.samples == cur.samples
                    {
                        return true;
                    }
                }
                other = pn_tex_live_next(live, other, mem, &mut place);
            }
        }
        false
    }

    /// Whether the texture object `serial` was initialized in holds another now, or nothing.
    unsafe fn texture_gone(&self, c: *const PnTexCache, serial: u64) -> bool {
        // SAFETY: the cache's own table; the query takes any address.
        unsafe {
            let object = pn_tex_own_get((*c).owners, serial);
            object != 0 && (self.host.lifetime.is_texture).is_some_and(|is| is(object, serial) == 0)
        }
    }

    /// Evicts a GPU-written image, whose content is lost; rt-memory's shadow counts why.
    unsafe fn evict_written(&self, c: *mut PnTexCache, im: *mut PnTexImg, frame: u64, why: u32) {
        // SAFETY: an image nobody holds.
        unsafe {
            if !(*im).mem.is_null() && self.watched().0 {
                pn_mem_sh_gpu_dropped((*im).mem.addr() as u64, frame, why);
            }
            self.give_up(c, im);
        }
    }

    /// Whether every layer `0..im.layers` and every mip level `0..im.levels` of a block-linear
    /// candidate can be packed into placed storage, or the exact reason it was rejected.
    fn tiled_wb_covers_all_idle(&self, im: &PnTexImg) -> Result<(), IdleWbCoverFail> {
        if !super::tiled_wb::tiled_wb_ready() {
            return Err(IdleWbCoverFail::NotReady);
        }
        let n_lv = im.levels as usize;
        let n_layers = im.layers;
        if n_lv == 0 || n_lv > IDLE_WB_LEVELS || n_layers == 0 || n_layers > IDLE_WB_LAYERS {
            return Err(IdleWbCoverFail::Shape);
        }
        let mem = im.mem.addr() as u64;
        let limits = PnTiledWbPlanIn {
            im_bpb: im.f.bpb.into(),
            storage_size: im.L.size,
            sb_align: self.dev.storage_buffer_align,
            sb_range: self.dev.storage_buffer_range.into(),
            max_wg_x: self.dev.max_groups,
            is_switch2: im.L.is_switch2,
        };
        let mut asked = [PnTiledWbLevelIn::default(); IDLE_WB_LEVELS];
        let mut plans = [PnTiledWbLevelPlan::default(); IDLE_WB_LEVELS];
        let mut groups = [PnTiledWbGroupPlan::default(); IDLE_WB_LEVELS];
        for layer in 0..n_layers {
            for (lv, slot) in asked[..n_lv].iter_mut().enumerate() {
                *slot = self.level_back((&im.d, &im.L), mem, [lv as u32, layer], im.f.bpb.into());
            }
            let plan = plan_tiled_wb(&limits, &asked[..n_lv], &mut plans, &mut groups);
            if let Err(fail) = classify_tiled_wb_plan_out(&plan, n_lv, || {
                tiled_wb_invalid_reason(&limits, &asked[..n_lv], plans.len())
            }) {
                if let IdleWbCoverFail::Invalid(why) = fail {
                    static INV_LOG: AtomicU32 = AtomicU32::new(0);
                    if some(&INV_LOG, 8) {
                        let lv0 = asked[0];
                        self.log(format!(
                            "idle wb cover invalid ({}): serial {} {}x{} layers={} lv={} layer={} fmt={} im_bpb={} lv_bpb={} td={} slices={} base={} bytes={} storage={} gobs={} sb_range={} max_wg_x={}",
                            why.as_str(),
                            im.serial,
                            im.w,
                            im.h,
                            n_layers,
                            n_lv,
                            layer,
                            Hex(u64::from(im.d.format as u32)),
                            limits.im_bpb,
                            lv0.bpb,
                            lv0.td,
                            lv0.slices,
                            lv0.base,
                            lv0.bytes,
                            limits.storage_size,
                            lv0.gobs,
                            limits.sb_range,
                            limits.max_wg_x,
                        ));
                    }
                }
                return Err(fail);
            }
        }
        Ok(())
    }

    /// Opt-in two-phase idle GPU-written texture write-back (`DM_VK_IMG_IDLE_WB=1`).
    ///
    /// Phase 2 checks previously queued write-backs whose copy submission fence has completed
    /// (`done > entry.wb_fence`) and clears `gpu_owned = 0` so normal LRU/cold eviction can
    /// reclaim the Vulkan image losslessly.
    ///
    /// Phase 1 queues up to `IDLE_WB_CAP` idle GPU-written images per sweep whose full content
    /// can be copied back into placed guest storage.
    unsafe fn sweep_idle_wb(
        &self,
        c: *mut PnTexCache,
        frame: u64,
        mip_wb_cfg: bool,
        live_idle_wb: bool,
    ) {
        let mut state = IDLE_WB.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: a plain query.
        let done = unsafe { (self.host.lifetime.done)() };
        if !state.pending.is_empty() {
            static DONE_LOG: AtomicU32 = AtomicU32::new(0);
            let mut keep = Vec::with_capacity(state.pending.len());
            for entry in state.pending.drain(..) {
                // SAFETY: the cache lock is held.
                let ent = unsafe { pn_tex_map_get(&raw mut (*c).images, entry.serial).as_ref() };
                let im_ptr = ent.map(|e| e.im).filter(|p| !p.is_null());
                let live_match = im_ptr.is_some_and(|p| p.addr() == entry.im_addr);
                let decision = if let (true, Some(at)) = (live_match, im_ptr) {
                    // SAFETY: matched live entry while holding the cache lock.
                    let im = unsafe { &*at };
                    let busy = im.holds != 0
                        || im.nkids != 0
                        || im.rw_pend != 0
                        || im.cpu_dirty != 0
                        || !im.par.is_null();
                    idle_wb_step(
                        &entry,
                        true,
                        im.last_frame,
                        im.gpu_owned != 0,
                        im.wb_pending != 0,
                        im.tiled_wb_levels,
                        im.wb_fence,
                        done,
                        busy,
                        im.last_fence,
                    )
                } else {
                    IdleWbDecision::Cancel
                };
                match decision {
                    IdleWbDecision::Wait => keep.push(entry),
                    IdleWbDecision::Cancel => {
                        IDLE_WB_CANCELLED_N.fetch_add(1, Relaxed);
                    }
                    IdleWbDecision::Complete => {
                        let Some(at) = im_ptr else {
                            IDLE_WB_CANCELLED_N.fetch_add(1, Relaxed);
                            continue;
                        };
                        // SAFETY: matched live, idle, copy-completed image under cache lock.
                        // Set `from_mem = 1` so `restore_early` inserts `serial` into `g_tc.early`
                        // when evicted (even when `im.track == 0` started as `ST_ZERO`), ensuring
                        // recreation re-uploads the written-back bytes via `Rule::CpuWrote`.
                        let (bytes, w, h, fmt) = unsafe {
                            (*at).gpu_owned = 0;
                            (*at).from_mem = 1;
                            (*at).sb_ok = 0;
                            (*c).unfollow_gpu(at);
                            (*at).gw_seen = idle_wb_complete_gw_seen((*at).gw_seen, entry.gw_seq);
                            if (*at).mode == PnTexContent::Zero as u8 {
                                (*at).mode = PnTexContent::Fill as u8;
                            }
                            ((*at).bytes, (*at).w, (*at).h, (*at).d.format as u32)
                        };
                        IDLE_WB_DONE_N.fetch_add(1, Relaxed);
                        IDLE_WB_BYTES.fetch_add(bytes, Relaxed);
                        if some(&DONE_LOG, 16) {
                            self.log(format!(
                                "idle write-back complete: serial {} {}x{} format {} ({:.1} MiB) marked uploadable (DM_VK_IMG_IDLE_WB)",
                                entry.serial,
                                w,
                                h,
                                Hex(u64::from(fmt)),
                                bytes as f64 / 1_048_576.0
                            ));
                        }
                    }
                }
            }
            state.pending = keep;
            IDLE_WB_HAS_PENDING.store(!state.pending.is_empty(), Release);
        }
        if frame < state.next_sweep_frame
            && state.next_sweep_frame.saturating_sub(frame) <= IDLE_WB_SWEEP_FRAMES
        {
            return;
        }
        let mut queued = 0usize;
        let mut cap_hit = false;
        let mut skips = IdleWbSkips {
            frame,
            ..Default::default()
        };
        let gw_seq = self
            .host
            .limit
            .gw_seq
            // SAFETY: a plain query.
            .map_or(0, |f| unsafe { f() });
        // SAFETY: the live images while holding the cache lock.
        for &at in unsafe { (*c).live() } {
            if state.pending.len() >= IDLE_WB_MAX_PENDING {
                break;
            }
            // SAFETY: as above.
            let im = unsafe { &*at };
            if im.gpu_owned == 0 || !im.par.is_null() {
                continue;
            }
            let rest =
                im.last_frame != 0 && frame.saturating_sub(im.last_frame) >= PN_TEX_TL_GPU_FRAMES;
            if !rest {
                skips.not_idle += 1;
                continue;
            }
            if im.last_fence != 0 && done < im.last_fence {
                skips.waits += 1;
                skips.note_top(im.serial, im.bytes, "waits", false);
                continue;
            }
            if im.holds != 0 || im.nkids != 0 || im.linger != 0 {
                skips.holds += 1;
                skips.note_top(im.serial, im.bytes, "holds", false);
                continue;
            }
            if im.rsc != 0 {
                skips.rsc += 1;
                skips.note_top(im.serial, im.bytes, "rsc", false);
                continue;
            }
            if im.is_video != 0
                || im.rw_pend != 0
                || im.cpu_dirty != 0
                || im.wb_pending != 0
                || im.tiled_wb_levels != 0
            {
                skips.busy += 1;
                skips.note_top(im.serial, im.bytes, "busy", false);
                continue;
            }
            if im.m.fam != 0 {
                skips.fam += 1;
                skips.note_top(im.serial, im.bytes, "fam", false);
                continue;
            }
            if im.m.z != 0 {
                skips.z += 1;
                skips.note_top(im.serial, im.bytes, "z", false);
                continue;
            }
            if idle_wb_tf_blocked(im.tf) {
                skips.tf += 1;
                skips.note_top(im.serial, im.bytes, "tf", false);
                continue;
            }
            if im.base != 0 {
                skips.base += 1;
                skips.note_top(im.serial, im.bytes, "base", false);
                continue;
            }
            if im.gl_ahb != 0
                || im.vbind != 0
                || !im.vpool.is_null()
                || !im.rs.is_null()
                || im.astc_transcode != 0
                || im.soft != 0
                || im.pdead != 0
            {
                skips.special += 1;
                skips.note_top(im.serial, im.bytes, "special", false);
                continue;
            }
            let already = state
                .pending
                .iter()
                .any(|e| e.serial == im.serial || e.im_addr == at.addr());
            if !idle_wb_can_queue(state.pending.len(), queued, already) {
                if already {
                    skips.already += 1;
                    skips.note_top(im.serial, im.bytes, "already", false);
                    continue;
                }
                skips.cap += 1;
                if queued >= IDLE_WB_CAP && state.pending.len() < IDLE_WB_MAX_PENDING {
                    cap_hit = true;
                    break;
                }
                continue;
            }
            let kind = if super::write_back::is_linear_back(im)
                && im.levels == 1
                && im.layers == 1
                && im.d.levels <= 1
            {
                if !idle_wb_allows_linear(live_idle_wb) {
                    continue;
                }
                // SAFETY: cache lock is held and `im` is valid.
                if !unsafe { self.is_linear_back_idle(im) } {
                    skips.lin_pool += 1;
                    skips.note_top(im.serial, im.bytes, "lin_pool", true);
                    continue;
                }
                IdleWbKind::Linear
            } else if im.levels == 0
                || im.levels > u32::BITS
                || im.layers == 0
                || im.layers > IDLE_WB_LAYERS
                || im.d.levels != im.levels
            {
                skips.kind_lv += 1;
                skips.note_top(im.serial, im.bytes, "kind_lv", false);
                continue;
            } else {
                // SAFETY: cache lock is held and `im` is valid.
                if !unsafe { self.is_mip_writeback_idle(im, mip_wb_cfg) } {
                    // SAFETY: cache lock is held and `im` is valid.
                    match unsafe { self.check_tiled_back_idle(im) } {
                        super::write_back::IdleWbCheck::Ok => continue,
                        super::write_back::IdleWbCheck::Pool => {
                            skips.pflags += 1;
                            skips.note_top(im.serial, im.bytes, "pflags", true);
                            continue;
                        }
                        super::write_back::IdleWbCheck::Kind => {
                            skips.kind += 1;
                            skips.note_top(im.serial, im.bytes, "kind", false);
                            continue;
                        }
                    }
                }
                if let Err(fail) = self.tiled_wb_covers_all_idle(im) {
                    skips.note_cover_fail(fail);
                    skips.note_top(im.serial, im.bytes, fail.reason(), false);
                    continue;
                }
                IdleWbKind::Tiled
            };
            let (serial, last_frame, prev_wb_fence, levels, layers) =
                (im.serial, im.last_frame, im.wb_fence, im.levels, im.layers);
            // SAFETY: cache lock is held and `at` is a valid live image.
            unsafe {
                (*c).write_back_due(at);
                if (*at).wb_pending == 0 {
                    skips.wb_due += 1;
                    skips.note_top(serial, (*at).bytes, "wb_due", false);
                    continue;
                }
                crate::tail::writes_back();
                let (expected_levels, expected_layers) = if kind == IdleWbKind::Tiled {
                    let mask = bit_mask(levels);
                    (*at).tiled_wb_levels |= mask;
                    (mask, bit_mask(layers))
                } else {
                    (0, 0)
                };
                let wb_fence = idle_wb_fence_for_queue(
                    (*c).recorded.load(Relaxed),
                    (self.host.images.fence_last)(),
                );
                state.pending.push(IdleWbPending {
                    serial,
                    im_addr: at.addr(),
                    last_frame,
                    wb_fence,
                    prev_wb_fence,
                    gw_seq,
                    expected_levels,
                    expected_layers,
                    tiled_done_mask: 0,
                    tiled_done_layers: 0,
                    kind,
                });
                IDLE_WB_HAS_PENDING.store(true, Release);
            }
            IDLE_WB_QUEUED_N.fetch_add(1, Relaxed);
            queued += 1;
        }
        state.last_skips = skips;
        state.next_sweep_frame = idle_wb_next_sweep_frame(frame, cap_hit);
    }

    /// Brings the images under their limit: least recently used first, uploadable before GPU-written ones.
    unsafe fn prune(&self, c: *mut PnTexCache, warned: bool) {
        let host = &self.host.limit;
        let frame = self.frame();
        if frame == 0 {
            return;
        }
        // SAFETY: the cache, here to the end. Dead targets go whatever the cache's size.
        let urgent = unsafe { self.feed(c, frame) } || warned;
        // SAFETY: as above.
        let mut marked = unsafe { self.sweep_dead(c, frame, urgent, urgent) }.marked;
        let mip_wb_cfg = tex_mip_writeback_from_env();
        let live_idle_wb = self.live().is_some_and(|l| l.img_idle_wb.load(Relaxed));
        if idle_wb_should_sweep(mip_wb_cfg, live_idle_wb) {
            // SAFETY: cache lock is held.
            unsafe { self.sweep_idle_wb(c, frame, mip_wb_cfg, live_idle_wb) };
        }
        let vpool_on = self.live().is_some_and(|l| l.vpool_spill.load(Relaxed));
        if vpool_on || super::vpool_spill::has_work() {
            // SAFETY: cache lock is held.
            unsafe { super::vpool_spill::sweep(self, c, frame, vpool_on) };
        }
        let cfg = self.limit_cfg();
        // SAFETY: as above.
        unsafe { self.measure(c, &cfg, frame, urgent) };
        // SAFETY: as above.
        let b = unsafe { &raw mut (*c).budget };
        // SAFETY: as above.
        let (limit, ws, state, pinned, shrink) =
            unsafe { ((*b).limit, (*b).ws, (*b).state, (*b).pinned, (*b).shrink) };
        // SAFETY: as above.
        let mut total = unsafe { self.total_bytes(c, frame) };
        // Over it the dead ones go before the textures below, which the game may need again. Not left to the sweep's turn: these
        // would be back under the limit by then. If a proactive sweep finds nothing dead, skip the next 10 frames.
        let switch = self.live().map_or(-1, |l| l.img_dead.load(Relaxed));
        let gate_on = self.gated(switch, PnEpochGateId::VkImgDead);
        if eager_dead_sweep_due(
            switch,
            gate_on,
            state.trim.level,
            limit,
            total,
            PROACTIVE_SWEEP_AT.load(Relaxed),
            frame,
        ) {
            // SAFETY: as above.
            unsafe {
                let extra = self.sweep_dead(c, frame, true, urgent);
                PROACTIVE_SWEEP_AT.store(next_proactive_frame(frame, extra.found_dead), Relaxed);
                marked = extra.marked.or(marked);
                total = self.total_bytes(c, frame);
            }
        }
        let to = state.target(limit, ws, &cfg);
        // DM_VK_PRUNE_MS: the most time a frame gives to evictions, 0 (the default) = all at once. A prune takes the cache from its
        // limit down a sixteenth, about 900 images in Mario Kart World at a 2300 MiB limit, and that took 0.8 to 1.2 s in one frame on
        // Turnip (Adreno 740; each race lap met one). With a budget the evictions go on in the next frames until the target is reached.
        let set = u64::from(self.live().map_or(0, |l| l.prune_ms.load(Relaxed))) * 1_000_000;
        let mut cold = false;
        // SAFETY: as above, and plain queries.
        let (time, started) = unsafe {
            (*b).more &= set != 0;
            let time = if !prune_due(total, limit, to, (*b).more) {
                (*b).more = false;
                if !self.live().is_some_and(|l| l.img_cold.load(Relaxed))
                    || !cold_due(total, limit, self.dev.memory_budget, pinned)
                    || (*b).cold_dry == frame
                {
                    return;
                }
                cold = true;
                prune_time_budget_ns(set, urgent, state.trim.level, pinned, false, true)
            } else {
                prune_time_budget_ns(set, urgent, state.trim.level, pinned, total > limit, false)
            };
            // dry: this frame had nothing to evict, and a miss after it finds nothing new
            if !cold && !urgent && (*b).dry == frame {
                return;
            }
            let started = if time == 0 {
                0
            } else {
                if (*b).spent_frame != frame {
                    ((*b).spent_frame, (*b).spent_ns) = (frame, 0);
                }
                if (*b).spent_ns >= time {
                    return;
                }
                (host.now)()
            };
            (time, started)
        };
        let budget_bypassed = !cold && set != 0 && time == 0;
        // SAFETY: as above.
        let before = unsafe { (*b).spent_ns };
        // SAFETY: a plain query.
        let spent = || before + (unsafe { (host.now)() } - started);
        // SAFETY: plain queries.
        let (done, movie) = unsafe { ((self.host.lifetime.done)(), (host.movie)() != 0) };
        // A texture shaders read only through the pool is never bound by a draw, so its last frame does not move: evicting it had its
        // slot made again at the next submission, thousands of images a second (Turnip under 1 fps, a crash in Qualcomm's driver).
        // Only with DM_VK_EAGER_TEX=1: without it no image is made for a slot alone.
        let eager = self.live().is_some_and(|l| {
            l.debug_flags.load(Relaxed) & DEBUG_EAGER != 0 && l.eager_tex.load(Relaxed)
        });
        let protect_lightmaps = !urgent;
        let last_lm = LAST_LM_MARK_FRAME.load(Relaxed);
        let refresh_lm = protect_lightmaps
            && (last_lm == 0
                || frame < last_lm
                || frame.saturating_sub(last_lm) >= LIGHTMAP_MARK_INTERVAL_FRAMES);
        let registered = if eager || refresh_lm {
            // SAFETY: the lock is held.
            let count = marked.unwrap_or_else(|| unsafe { self.mark_registered(frame) });
            if refresh_lm {
                LAST_LM_MARK_FRAME.store(frame, Relaxed);
            }
            count
        } else {
            0
        };
        let once = self.keeps_once();
        let mut plan = PLAN.lock().unwrap_or_else(PoisonError::into_inner);
        let Plan { images, order } = &mut *plan;
        images.clear();
        let mut protected_bytes = 0u64;
        // SAFETY: the live images.
        images.extend(unsafe { (*c).live() }.iter().map(|&im| {
            // SAFETY: as above.
            let im = unsafe { &*im };
            let busy = im.last_fence != 0 && done < im.last_fence;
            let lightmap_keep = protects_pool_lightmap(
                urgent,
                state.trim.level,
                im.pool_frame,
                frame,
                im.gpu_owned != 0,
                !im.par.is_null(),
                im.bytes,
                !im.mem.is_null(),
                &im.d,
            ) && protected_bytes.saturating_add(im.bytes)
                <= lightmap_caps(state.trim.level).1;
            if lightmap_keep {
                protected_bytes = protected_bytes.saturating_add(im.bytes);
            }
            PnEvictCand {
                last_frame: im.last_frame,
                last_fence: im.last_fence,
                bytes: im.bytes,
                // region writes or a whole upload queued for it need the image, too
                holds: im.holds != 0 || im.rw_pend != 0 || im.cpu_dirty != 0 || cold && busy,
                gpu_owned: im.gpu_owned != 0,
                video: im.is_video != 0 && movie,
                has_kids: im.nkids != 0,
                pool_keep: (eager && im.pool_frame == frame) || lightmap_keep,
                gpu_allow: im.gpu_owned != 0 && pressure_takes(im, shrink, once),
            }
        }));
        let keep_frames = trim_keep_frames(state.trim.level);
        let kept = if cold {
            cold_plan(images, frame, COLD_FRAMES, order);
            PnPruneKept::default()
        } else {
            prune_plan_with_keep(
                images,
                frame,
                done,
                &cfg,
                pinned,
                shrink,
                keep_frames,
                order,
            )
        };
        // SAFETY: indices into the live images, whose list an eviction changes.
        let picks: Vec<_> = order
            .iter()
            .map(|&k| unsafe { (*c).live()[k as usize] })
            .collect();
        drop(plan);
        if !cold && shrink {
            // SAFETY: the cache.
            unsafe { ((*b).once_n, (*b).once_bytes) = (kept.once_n, kept.once_bytes) };
            static SAID: AtomicU32 = AtomicU32::new(0);
            if kept.once_n != 0 && some(&SAID, 8) {
                self.log(format!(
                    "image cache: under memory pressure, {} GPU-written images the game drew once ({:.1} MiB) kept: made again they would come back empty (DM_VK_IMG_GPU_ONCE)",
                    kept.once_n,
                    kept.once_bytes as f64 / 1_048_576.0
                ));
            }
        }
        // An eviction is whole images, so one can cross what the target respects: it stays when less would be left than the policy
        // keeps. A zero-shared image counts nothing of its own here: its bytes are the shared allocation's.
        let keep = state.trim.keep(ws, keep_bytes(ws));
        let (mut gone, mut freed, mut age, mut cut) = (0u64, 0, 0, false);
        for (k, &im) in picks.iter().enumerate() {
            if !cold && total <= to {
                break;
            }
            if time != 0 && budget_spent(time, k as u32, spent()) {
                cut = true;
                break;
            }
            // SAFETY: a live image: evicting one leaves the others.
            let (image, before) = unsafe { (&*im, self.image_bytes(c)) };
            if !cold && guard_keep(&cfg, pinned, total, image.bytes, keep) {
                continue;
            }
            let (written, last) = (image.gpu_owned != 0, image.last_frame);
            static LOST: AtomicU32 = AtomicU32::new(0);
            if written && some(&LOST, 8) {
                // only under hard pressure: the image comes back empty
                self.say_red(&format!(
                    "image cache: GPU-written image serial {} {}x{} format {} evicted under memory pressure: it is made again empty when the game uses it",
                    image.serial,
                    image.w,
                    image.h,
                    Hex(u64::from(image.d.format as u32))
                ));
            }
            // SAFETY: as above.
            let bytes = unsafe {
                if written {
                    self.evict_written(c, im, frame, PN_MEM_SH_DROP_PRESSURE);
                } else {
                    self.give_up(c, im);
                }
                let bytes = before.saturating_sub(self.image_bytes(c));
                (*b).gpu_gone_n += u64::from(written);
                (*b).gpu_gone_bytes += if written { bytes } else { 0 };
                bytes
            };
            gone += 1;
            freed += bytes;
            total = total.saturating_sub(bytes);
            age = frame - last;
        }
        // SAFETY: the cache.
        let quiet = unsafe {
            if time != 0 {
                (*b).spent_ns = spent();
                if !cold {
                    (*b).more = cut;
                }
            } else if !cold {
                (*b).more = false;
            }
            if cold && gone == 0 && !cut {
                (*b).cold_dry = frame;
            }
            (*b).gone_n += gone;
            (*b).gone_bytes += freed;
            // a prune spread over frames is one line, its first; an urgent bypass clears cut and logs what it freed
            let was_cut = std::mem::replace(&mut (*b).cut, cut);
            gone != 0 && !budget_bypassed && was_cut
        };
        let mib = |bytes: u64| bytes as f64 / 1_048_576.0;
        static PRUNES: AtomicU32 = AtomicU32::new(0);
        if gone != 0 && !quiet && some(&PRUNES, 128) {
            // the slots of the images evicted here are written at the next submission: the next line counts them
            let slots = match zeroed() {
                0 => String::new(),
                n => format!("; {n} pool slots of images that went given zeros since the start"),
            };
            self.log(format!(
                "image cache pruned{}: evicted {gone} images unused for {age}+ frames ({:.1} MiB freed, {} live remaining, {:.1} MiB, limit {:.0} MiB){slots}{}",
                if cold { " (cold)" } else { "" },
                mib(freed),
                // SAFETY: the cache.
                unsafe { (*c).live().len() },
                mib(total),
                mib(limit),
                if cut {
                    "; the frame's budget is spent, the rest in the next frames (DM_VK_PRUNE_MS)"
                } else if budget_bypassed {
                    "; urgent, DM_VK_PRUNE_MS bypassed"
                } else {
                    ""
                }
            ));
        }
        if cold || total <= limit || cut {
            return;
        }
        // What is left is in use: kept over the limit, said when the excess first appears and each time it grows by 256 MiB.
        static OVER: AtomicU32 = AtomicU32::new(0);
        // SAFETY: the cache.
        let grown = unsafe {
            (*b).dry = frame;
            total >= (*b).over_said + 256 * MIB
        };
        if grown && some(&OVER, 8) {
            // SAFETY: as above.
            unsafe { (*b).over_said = total };
            self.log(format!(
                "image cache over its limit: {:.0} MiB of images, limit {:.0} MiB; the rest was used in the last {PN_TEX_TL_KEEP_FRAMES} frames, is held, is named by a texture pool slot ({registered} images) or is GPU-written ({} images, {:.0} MiB: its content cannot be uploaded again), so it stays",
                mib(total),
                mib(limit),
                kept.gpu_kept_n,
                mib(kept.gpu_kept_bytes)
            ));
        }
    }

    unsafe fn images<'a>(&self, c: *const PnTexCache) -> impl Iterator<Item = &'a PnTexImg> {
        // SAFETY: the live images, while the caller holds the lock.
        unsafe { (*c).live().iter().map(|&im| &*im) }
    }

    unsafe fn stats_line(&self, c: *const PnTexCache) -> String {
        let cfg = self.limit_cfg();
        // SAFETY: the cache, and plain queries.
        let (b, m, bytes, n) = unsafe {
            let m = (self.host.limit.memory)(cfg.psi != 0);
            (&(*c).budget, m, self.image_bytes(c), (*c).live().len())
        };
        let pressed = b.state.pressed;
        let mib = |bytes: u64| bytes as f64 / 1_048_576.0;
        format!(
            "texture cache: limit {:.0} MiB, images {:.0} MiB in {n} (working set {:.0} MiB), MemAvailable {:.0} of {:.0} MiB (reserve {:.0}, {}), PSI some avg10 {:.1} % / full {:.1} % ({}); made {} images ({:.0} MiB), evicted {} ({:.0} MiB); GPU-written evicted {} ({:.0} MiB), drawn once kept {} ({:.0} MiB)",
            mib(b.limit),
            mib(bytes),
            mib(b.ws),
            mib(m.available),
            mib(m.total),
            mib(reserve(m.total, &cfg, pressed)),
            if cfg.mb > 0 {
                "DM_VK_IMG_RESERVE_MB"
            } else if cfg.psi == 0 {
                "an eighth: no pressure term"
            } else if pressed {
                "an eighth: under pressure"
            } else {
                "a 32nd: no pressure"
            },
            m.some.max(0.0),
            m.full.max(0.0),
            if cfg.psi == 0 {
                "pressure term off"
            } else if pressed {
                "pressed"
            } else {
                "the RAM rule"
            },
            b.made_n,
            mib(b.made_bytes),
            b.gone_n,
            mib(b.gone_bytes),
            b.gpu_gone_n,
            mib(b.gpu_gone_bytes),
            b.once_n,
            mib(b.once_bytes)
        )
    }
}

/// `line` as a C text of at most `size` bytes.
unsafe fn write_line(line: &str, out: *mut c_char, size: usize) {
    if size == 0 {
        return;
    }
    let n = line.len().min(size - 1);
    // SAFETY: the caller has `size` bytes there.
    unsafe {
        std::ptr::copy_nonoverlapping(line.as_ptr().cast(), out, n);
        *out.add(n) = 0;
    }
}

fn trim_keep_frames(trim_level: u32) -> u64 {
    if trim_level >= PN_TEX_TRIM_CRITICAL {
        PN_TEX_TL_TRIM_CRITICAL_KEEP_FRAMES
    } else {
        PN_TEX_TL_KEEP_FRAMES
    }
}

fn draw_hard_cap_exceeded(limit: u64, total: u64) -> bool {
    limit != 0 && total > limit.saturating_add(limit / 4)
}

/// Defers non-urgent per-draw pruning out of `vka_tex_get` unless image memory exceeds the
/// measured limit by more than 25% (hard cap); regular pruning runs in `vka_tex_prepare`.
///
/// # Safety
/// The caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_prune_draw() {
    let Some(t) = tex() else {
        return;
    };
    // SAFETY: the caller holds the cache's lock.
    let over_hard_cap = unsafe {
        let c = cache();
        let limit = (*c).budget.limit;
        let total = t.total_bytes(c, t.frame());
        draw_hard_cap_exceeded(limit, total)
    };
    if over_hard_cap {
        // SAFETY: the caller holds the cache's lock.
        unsafe { pn_vkb_tex_prune(false) };
    }
}

/// Images go when they are dead or the cache is over its limit, and lingering ones that are over while more linger than a
/// frame leaves to the next: every submission starts with this. `urgent`: the system asks for memory, the limit is measured now
/// and no more linger than that, used or not.
///
/// Collects retired image handles under the cache's lock (`g_tmu`), releases it, and only then
/// dispatches `host.after` / `vkDestroyImageView` / `vkDestroyImage` / `vkFreeMemory` so
/// `g_tmu -> g_desc_mu` serialization never stalls `vk-enc`.
///
/// # Safety
/// The caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_prune(urgent: bool) {
    if let Some(t) = tex() {
        let scope = super::lifetime::DeferredDestroyScope::enter();
        // SAFETY: the caller's contract.
        let expired_park = unsafe {
            t.slots_catch_up();
            let c = cache();
            if (*c).lingers_beyond() {
                t.linger_prune(c);
                while urgent && let Some(im) = (*c).linger_shed(t.frame()) {
                    t.unref(c, im);
                }
            }
            t.prune(c, urgent);
            let frame = t.frame();
            let b = &(*c).budget;
            let trim_or_over = b.state.trim.level >= PN_TEX_TRIM_TIGHT
                || (b.limit != 0 && t.total_bytes(c, frame) > b.limit);
            super::park::park_sweep_take(frame, urgent || lock_free_pressed() || trim_or_over)
        };
        let deferred = scope.take();
        if !deferred.is_empty() || !expired_park.is_empty() {
            struct Relock(unsafe extern "C" fn(c_int));
            impl Drop for Relock {
                fn drop(&mut self) {
                    // SAFETY: re-acquires `g_tmu` before returning to the caller.
                    unsafe { (self.0)(1) };
                }
            }
            let lock_fn = t.host.write_back.lock;
            // SAFETY: caller holds `g_tmu`; release it before calling `host.after` or destroying
            // Vulkan handles so `g_tmu -> g_desc_mu` never blocks `vk-enc`.
            unsafe { lock_fn(0) };
            let _relock = Relock(lock_fn);
            for (fence, im) in deferred {
                // SAFETY: `im` was unlinked from the cache and has zero remaining references.
                unsafe {
                    (t.host.after)(
                        fence,
                        Some(super::lifetime::pn_vkb_tex_image_destroy),
                        im.cast(),
                    );
                }
            }
            super::park::park_destroy_list(t, expired_park);
        }
    }
}

/// The images' bytes; `n`: how many there are, `written`: the bytes of those the GPU wrote (render targets, copy and storage
/// destinations). The rest was filled from storage that stays in its memory pool: those bytes are held twice.
///
/// # Safety
/// The caller holds the cache's lock; `n` and `written` are null or have room for their answer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_bytes(n: *mut c_int, written: *mut u64) -> u64 {
    let Some(t) = tex() else {
        return 0;
    };
    let c = cache();
    // SAFETY: the caller's contract.
    unsafe {
        if let Some(n) = n.as_mut() {
            *n = (*c).live().len() as c_int;
        }
        if let Some(written) = written.as_mut() {
            *written = t
                .images(c)
                .filter(|im| im.gpu_owned != 0)
                .map(|im| im.bytes)
                .sum();
        }
        t.image_bytes(c)
    }
}

/// The cache's limit, what it goes by and what it has cost, for the statistics.
///
/// # Safety
/// The caller holds the cache's lock; `out` has room for `size` bytes, here and below.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_limit_line(out: *mut c_char, size: usize) {
    // SAFETY: the caller's contract.
    let line = tex().map_or(String::new(), |t| unsafe { t.stats_line(cache()) });
    // SAFETY: as above.
    unsafe { write_line(&line, out, size) };
}

/// [`rt_texture::census::alias_line`].
///
/// # Safety
/// As [`pn_vkb_tex_limit_line`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_alias_line(out: *mut c_char, size: usize) {
    // SAFETY: the caller's contract.
    let line = tex().map_or(String::new(), |t| unsafe { alias_line(t.images(cache())) });
    // SAFETY: as above.
    unsafe { write_line(&line, out, size) };
}

/// Logs where the images' memory goes ([`rt_texture::census`]).
///
/// # Safety
/// The caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_census() {
    let Some(t) = tex() else {
        return;
    };
    let c = cache();
    let cfg = t.limit_cfg();
    // SAFETY: the caller's contract.
    let lines = unsafe {
        let now = Now {
            frame: t.frame(),
            done: (t.host.lifetime.done)(),
            cfg: &cfg,
            pinned: (*c).budget.pinned,
            shrink: (*c).budget.shrink,
            once: t.keeps_once(),
        };
        let around = |im: &PnTexImg| {
            let (mut pool_flags, mut sparse) = (0, 0);
            let live = (t.host.images.pool_live)(im.pool, &mut pool_flags, &mut sparse);
            Around {
                newer: t.newer_over(c, std::ptr::from_ref(im).cast_mut()),
                pool_live: im.pgen != 0 && live == im.pgen,
                pool_flags,
                pool_sparse: sparse != 0,
            }
        };
        let mut lines = census(t.images(c), &now);
        lines.push(way_back_line(t.images(c), t.frame(), around));
        lines.extend(top_resting_written_lines(t.images(c), t.frame(), around));
        let (dead_n, dead_bytes, dead_sup, dead_orp) = dead_evicted_totals();
        lines.push(format!(
            "dead GPU-written evicted total: {dead_n} ({:.0} MiB: {dead_sup} superseded, {dead_orp} orphaned)",
            dead_bytes as f64 / 1_048_576.0
        ));
        let mip_wb_cfg = tex_mip_writeback_from_env();
        if t.live().is_some_and(|l| {
            idle_wb_should_sweep(mip_wb_cfg, l.img_idle_wb.load(Relaxed))
                || l.vpool_spill.load(Relaxed)
        }) || mip_wb_cfg
            || super::vpool_spill::has_spilled()
            || super::vpool_spill::has_work()
        {
            let (wb_q, wb_d, wb_b, wb_c) = idle_wb_totals();
            lines.push(format!(
                "ctl: idle write-back total: queued={wb_q}, done={wb_d} ({:.1} MiB), cancelled={wb_c}",
                wb_b as f64 / 1_048_576.0
            ));
            lines.push(idle_wb_skips_line());
            let mut vc = super::vpool_spill::VpoolSpillCensus::default();
            for im in t.images(c) {
                let a = around(im);
                let input = super::vpool_spill::VpoolSpillIn::from_img(
                    im,
                    now.frame,
                    now.done,
                    a.pool_live,
                    a.pool_flags,
                    a.pool_sparse,
                );
                vc.record(im, &input);
            }
            lines.push(vc.format_line());
            if t.live().is_some_and(|l| l.vpool_spill.load(Relaxed))
                || super::vpool_spill::has_spilled()
                || super::vpool_spill::has_work()
            {
                lines.push(super::vpool_spill::stats_line());
            }
        }
        if let Some(inst) = crate::exec::instance::format_stats_line() {
            lines.push(inst);
        }
        lines
    };
    lines.into_iter().for_each(|line| t.log(line));
}

/// The memory a pool may count on when it is joined with another: what is available, what the cache leaves of it to the game and
/// the system, and whether memory is under pressure, now or when the limit was last measured. Any thread, without the lock. It reads
/// `/proc`, so the caller keeps the answer a while.
///
/// # Safety
/// Each has room for its answer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_join_memory(
    available: *mut u64,
    reserved: *mut u64,
    pressed: *mut c_int,
) {
    let (mut free, mut keep, mut stalls) = (0, 0, false);
    if let Some(t) = tex() {
        let cfg = t.limit_cfg();
        // SAFETY: a plain query.
        let m = unsafe { (t.host.limit.memory)(cfg.psi != 0) };
        stalls = cfg.psi != 0 && (m.some >= 0.0 && m.some >= cfg.hold || lock_free_pressed());
        free = m.available;
        keep = reserve(m.total, &cfg, stalls);
    }
    // SAFETY: as documented.
    unsafe { (*available, *reserved, *pressed) = (free, keep, stalls.into()) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arm_non_urgent_sweep_dead_is_capped_at_16() {
        assert_eq!(sweep_dead_cap(true, false, 200), 16);
        assert_eq!(sweep_dead_cap(true, false, 16), 16);
        assert_eq!(sweep_dead_cap(true, false, 5), 5);
        assert_eq!(sweep_dead_cap(true, true, 200), 200);
        assert_eq!(sweep_dead_cap(false, false, 200), 200);
        assert_eq!(sweep_dead_cap(false, true, 200), 200);
    }

    #[test]
    fn proactive_sweep_backs_off_10_frames_when_empty() {
        assert!(proactive_sweep_due(0, 100));
        let empty = next_proactive_frame(100, false);
        assert_eq!(empty, 110);
        for f in 100..110 {
            assert!(
                !proactive_sweep_due(empty, f),
                "backoff active at frame {f}"
            );
        }
        assert!(proactive_sweep_due(empty, 110));
        // Backwards frame reset beyond the backoff window is treated as due again.
        assert!(proactive_sweep_due(110, 99));
        assert_eq!(next_proactive_frame(u64::MAX, false), u64::MAX);
        assert_eq!(next_proactive_frame(u64::MAX, true), u64::MAX);
        assert_eq!(next_proactive_frame(110, true), 111);
        assert!(proactive_sweep_due(111, 111));
    }

    #[test]
    fn urgent_does_not_keep_named_dead_images() {
        assert!(keeps_named_image(false, false));
        assert!(!keeps_named_image(true, false));
        assert!(!keeps_named_image(false, true));
        assert!(!keeps_named_image(true, true));
    }

    #[test]
    fn idle_wb_respects_caps_duplicates_and_default_off() {
        assert!(!rt_config::PnLiveControls::new().img_idle_wb.load(Relaxed));
        for q in 0..IDLE_WB_CAP {
            assert!(idle_wb_can_queue(q, q, false));
        }
        assert!(!idle_wb_can_queue(IDLE_WB_CAP, IDLE_WB_CAP, false));
        assert!(!idle_wb_can_queue(IDLE_WB_MAX_PENDING, 0, false));
        assert!(!idle_wb_can_queue(0, 0, true));
        assert_eq!(idle_wb_fence_for_queue(42, 41), 42);
        assert_eq!(idle_wb_fence_for_queue(42, 45), 45);
    }

    #[test]
    fn idle_wb_fence_gating_and_reuse_cancellation() {
        let linear = IdleWbPending {
            serial: 7,
            im_addr: 0x1000,
            last_frame: 100,
            wb_fence: 50,
            prev_wb_fence: 10,
            gw_seq: 33,
            expected_levels: 0,
            expected_layers: 0,
            tiled_done_mask: 0,
            tiled_done_layers: 0,
            kind: IdleWbKind::Linear,
        };
        // Must wait while write-back is still queued or copy submission fence is not yet past wb_fence.
        assert_eq!(
            idle_wb_step(&linear, true, 100, true, true, 0, 50, 60, false, 50),
            IdleWbDecision::Wait
        );
        assert_eq!(
            idle_wb_step(&linear, true, 100, true, false, 0, 50, 49, false, 49),
            IdleWbDecision::Wait
        );
        assert_eq!(
            idle_wb_step(&linear, true, 100, true, false, 0, 50, 50, false, 50),
            IdleWbDecision::Wait
        );
        // Once done > wb_fence and wb_fence advanced for linear copy-back, complete cleanly.
        assert_eq!(
            idle_wb_step(&linear, true, 100, true, false, 0, 50, 51, false, 50),
            IdleWbDecision::Complete
        );
        // Failed linear write-back (wb_fence did not advance) must cancel, never clear gpu_owned.
        assert_eq!(
            idle_wb_step(&linear, true, 100, true, false, 0, 10, 51, false, 50),
            IdleWbDecision::Cancel
        );
        // Reused, evicted, or no-longer-gpu-owned image must cancel.
        assert_eq!(
            idle_wb_step(&linear, true, 101, true, false, 0, 50, 51, false, 50),
            IdleWbDecision::Cancel
        );
        assert_eq!(
            idle_wb_step(&linear, false, 100, true, false, 0, 50, 51, false, 50),
            IdleWbDecision::Cancel
        );
        assert_eq!(
            idle_wb_step(&linear, true, 100, false, false, 0, 50, 51, false, 50),
            IdleWbDecision::Cancel
        );
        // Busy image or leftover tiled_wb_levels must cancel.
        assert_eq!(
            idle_wb_step(&linear, true, 100, true, false, 0, 50, 51, true, 50),
            IdleWbDecision::Cancel
        );
        let tiled = IdleWbPending {
            kind: IdleWbKind::Tiled,
            expected_levels: 0b111,
            expected_layers: 0b1,
            tiled_done_mask: 0,
            tiled_done_layers: 0,
            ..linear
        };
        // Failed tiled write-back (cmd.is_null(), scratch==None, bind_buffers==false, etc.) -> Cancel.
        assert_eq!(
            idle_wb_step(&tiled, true, 100, true, false, 0, 0, 51, false, 50),
            IdleWbDecision::Cancel
        );
        // Partial tiled write-back -> Cancel (never clear gpu_owned).
        let tiled_partial = IdleWbPending {
            tiled_done_mask: 0b011,
            tiled_done_layers: 0b0,
            ..tiled
        };
        assert_eq!(
            idle_wb_step(&tiled_partial, true, 100, true, false, 0, 0, 51, false, 50),
            IdleWbDecision::Cancel
        );
        // Full tiled write-back still waiting on fence -> Wait; past fence -> Complete.
        let tiled_full = IdleWbPending {
            tiled_done_mask: 0b111,
            tiled_done_layers: 0b1,
            ..tiled
        };
        assert_eq!(
            idle_wb_step(&tiled_full, true, 100, true, false, 0, 0, 50, false, 50),
            IdleWbDecision::Wait
        );
        assert_eq!(
            idle_wb_step(&tiled_full, true, 100, true, false, 1, 0, 51, false, 50),
            IdleWbDecision::Cancel
        );
        assert_eq!(
            idle_wb_step(&tiled_full, true, 100, true, false, 0, 0, 51, false, 50),
            IdleWbDecision::Complete
        );
        // Multi-layer tiled write-back: ANY missing layer cancels and keeps gpu_owned=1.
        let multi = IdleWbPending {
            expected_levels: 0b11,
            expected_layers: 0b111,
            tiled_done_mask: 0b11,
            tiled_done_layers: 0b101,
            ..tiled
        };
        assert_eq!(
            idle_wb_step(&multi, true, 100, true, false, 0, 0, 51, false, 50),
            IdleWbDecision::Cancel
        );
        let multi_full = IdleWbPending {
            tiled_done_layers: 0b111,
            ..multi
        };
        assert_eq!(
            idle_wb_step(&multi_full, true, 100, true, false, 0, 0, 51, false, 50),
            IdleWbDecision::Complete
        );
        // Backoff: full pending list does not spin every frame; per-sweep cap drains next frame.
        assert_eq!(idle_wb_next_sweep_frame(100, false), 160);
        assert_eq!(idle_wb_next_sweep_frame(100, true), 101);
    }

    #[test]
    fn idle_wb_multilayer_tracking_and_untracked_eligibility() {
        use rt_texture::writeback::PnTiledWbKindIn;

        // bit_mask handles 0, normal counts, and 32 without shift overflow.
        assert_eq!(bit_mask(0), 0);
        assert_eq!(bit_mask(1), 0b1);
        assert_eq!(bit_mask(6), 0b11_1111);
        assert_eq!(bit_mask(32), u32::MAX);

        // Multi-layer recording helper requires ALL expected levels per layer.
        {
            let mut state = IDLE_WB.lock().unwrap_or_else(PoisonError::into_inner);
            state.pending.clear();
            state.pending.push(IdleWbPending {
                serial: 99,
                im_addr: 0xDEAD_0000,
                last_frame: 50,
                wb_fence: 10,
                prev_wb_fence: 0,
                gw_seq: 0,
                expected_levels: 0b11,
                expected_layers: 0b111,
                tiled_done_mask: 0,
                tiled_done_layers: 0,
                kind: IdleWbKind::Tiled,
            });
            IDLE_WB_HAS_PENDING.store(true, Release);
        }
        assert_eq!(idle_wb_pending_tiled(99, 0xDEAD_0000, 50), Some(3));
        assert_eq!(idle_wb_pending_tiled(99, 0xDEAD_0000, 51), None);
        // Layer 0 gets all mips; layer 1 misses mip 1; layer 2 gets all mips.
        note_idle_wb_tiled_layer_done(99, 0xDEAD_0000, 50, 0, 0b11, 20);
        note_idle_wb_tiled_layer_done(99, 0xDEAD_0000, 50, 1, 0b01, 21);
        note_idle_wb_tiled_layer_done(99, 0xDEAD_0000, 50, 2, 0b11, 22);
        {
            let state = IDLE_WB.lock().unwrap_or_else(PoisonError::into_inner);
            let e = state.pending[0];
            assert_eq!(e.tiled_done_layers, 0b101);
            assert_eq!(e.wb_fence, 22);
            assert_eq!(
                idle_wb_step(&e, true, 50, true, false, 0, 0, 30, false, 15),
                IdleWbDecision::Cancel
            );
            // Completing the missing mip on layer 1 makes all 3 layers complete.
            drop(state);
            note_idle_wb_tiled_layer_done(99, 0xDEAD_0000, 50, 1, 0b11, 23);
            let mut state = IDLE_WB.lock().unwrap_or_else(PoisonError::into_inner);
            let e = state.pending[0];
            assert_eq!(e.tiled_done_layers, 0b111);
            assert_eq!(
                idle_wb_step(&e, true, 50, true, false, 0, 0, 30, false, 15),
                IdleWbDecision::Complete
            );
            state.pending.clear();
            IDLE_WB_HAS_PENDING.store(false, Release);
        }

        // Untracked image (`track: true` passed by is_tiled_back_idle) accepts normal Switch pools
        // (0x0, 0x22, 0x24, 0xa4) and rejects disallowed pool/texture flags.
        let base = PnTiledWbKindIn {
            track: true,
            has_mem: true,
            samples: 1,
            layers: 4,
            target: 0x4, // NVN_TEXTURE_TARGET_2D_ARRAY
            im_w: 64,
            im_h: 64,
            desc_w: 64,
            desc_h: 64,
            fmt_kind: 0,
            bw: 1,
            bh: 1,
            bpb: 4,
            pgen_live_match: true,
            pool_flags: 0x24,
            ..Default::default()
        };
        for ok_pf in [0x0, 0x2, 0x4, 0x22, 0x24, 0xa2, 0xa4] {
            assert!(
                super::super::write_back::idle_tiled_wb_kind_ok(&PnTiledWbKindIn {
                    pool_flags: ok_pf,
                    ..base
                }),
                "pool_flags {ok_pf:#x} should be allowed"
            );
        }
        for bad_pf in [0x1, 0x8, 0x40, 0x100, 0x200, 0x24 | 0x1, 0x24 | 0x200] {
            assert!(
                !super::super::write_back::idle_tiled_wb_kind_ok(&PnTiledWbKindIn {
                    pool_flags: bad_pf,
                    ..base
                }),
                "pool_flags {bad_pf:#x} must be rejected"
            );
            assert!(
                !super::super::write_back::idle_wb_pool_ok(true, false, bad_pf),
                "linear idle wb must reject pool_flags {bad_pf:#x}"
            );
        }
        assert!(super::super::write_back::idle_wb_pool_ok(true, false, 0x24));
        assert!(!super::super::write_back::idle_wb_pool_ok(
            false, false, 0x24
        ));
        assert!(!super::super::write_back::idle_wb_pool_ok(true, true, 0x24));
        assert_eq!(
            super::super::write_back::idle_tiled_wb_kind_check(&PnTiledWbKindIn {
                pool_flags: 0x2a1,
                ..base
            }),
            super::super::write_back::IdleWbCheck::Pool
        );
        assert_eq!(
            super::super::write_back::idle_tiled_wb_kind_check(&PnTiledWbKindIn {
                layers: 64,
                ..base
            }),
            super::super::write_back::IdleWbCheck::Kind
        );
    }

    #[test]
    fn idle_wb_gw_seen_and_skip_tally() {
        assert_eq!(idle_wb_complete_gw_seen(0, 42), 42);
        assert_eq!(idle_wb_complete_gw_seen(50, 42), 50);
        assert_eq!(idle_wb_complete_gw_seen(10, 0), 10);

        // `tf_in` marks membership in `g_tfgw` for all GPU-owned images and must not block
        // idle write-back; only active tex-follow (`tf != 0`) blocks it.
        assert!(!idle_wb_tf_blocked(0));
        assert!(idle_wb_tf_blocked(1));

        let mut skips = IdleWbSkips {
            frame: 600,
            ..Default::default()
        };
        // Larger virtual-pool target must NOT hide a smaller CPU-accessible target (e.g. serial 188).
        skips.pflags += 2;
        skips.note_top(10, 20 << 20, "pflags", true);
        skips.fam += 1;
        skips.note_top(188, 6 << 20, "fam", false);
        skips.note_top(11, 40 << 20, "pflags", true);
        assert_eq!(skips.top_serial, 188);
        assert_eq!(skips.top_reason, "fam");
        let line = skips.format_line();
        assert!(
            line.contains("ctl: idle write-back skips (frame 600):"),
            "{line}"
        );
        assert!(line.contains("fam=1"), "{line}");
        assert!(line.contains("pflags=2"), "{line}");
        assert!(line.contains("(top: serial 188 reason=fam)"), "{line}");
        skips.note_cover_fail(IdleWbCoverFail::Miss);
        skips.note_cover_fail(IdleWbCoverFail::Invalid(PnTiledWbInvalid::Range));
        let with_cover = skips.format_line();
        assert!(
            with_cover.contains("cover=2(r=0,s=0,i=1,m=1,c=0) inv(g=0,b=0,r=1,w=0,t=0,o=0)"),
            "{with_cover}"
        );
        let all_miss = rt_texture::writeback::PnTiledWbPlanOut {
            miss_mask: 1,
            valid: false,
            n_levels: 0,
            ..Default::default()
        };
        assert_eq!(
            classify_tiled_wb_plan_out(&all_miss, 1, || PnTiledWbInvalid::Range),
            Err(IdleWbCoverFail::Miss)
        );
        let wg_fail = rt_texture::writeback::PnTiledWbPlanOut {
            miss_mask: 0,
            valid: false,
            n_levels: 0,
            ..Default::default()
        };
        assert_eq!(
            classify_tiled_wb_plan_out(&wg_fail, 1, || PnTiledWbInvalid::Wg),
            Err(IdleWbCoverFail::Invalid(PnTiledWbInvalid::Wg))
        );
    }

    #[test]
    fn tex_mip_writeback_prune_gate_and_env_parsing() {
        assert!(!parse_tex_mip_writeback(None));
        assert!(!parse_tex_mip_writeback(Some("")));
        assert!(!parse_tex_mip_writeback(Some("0")));
        assert!(!parse_tex_mip_writeback(Some("false")));
        assert!(!parse_tex_mip_writeback(Some("off")));
        assert!(!parse_tex_mip_writeback(Some("no")));
        assert!(!parse_tex_mip_writeback(Some("maybe")));
        for on in ["1", "true", "TRUE", " on ", "Yes"] {
            assert!(
                parse_tex_mip_writeback(Some(on)),
                "expected true for {on:?}"
            );
        }

        // Disabled when both startup DM_VK_TEX_MIP_WRITEBACK and live DM_VK_IMG_IDLE_WB are off.
        assert!(!idle_wb_should_sweep(false, false));
        // Enabled when either startup config or live switch is active.
        assert!(idle_wb_should_sweep(true, false));
        assert!(idle_wb_should_sweep(false, true));
        assert!(idle_wb_should_sweep(true, true));

        // Startup mip write-back alone does not turn on linear idle write-back.
        assert!(!idle_wb_allows_linear(false));
        assert!(idle_wb_allows_linear(true));
    }

    #[test]
    fn prune_time_budget_respects_normal_cap_and_relieves_urgent_or_critical_trim() {
        let cap_4ms = 4_000_000;
        let cap_100ms = 100_000_000;

        // Unbudgeted stays unbudgeted.
        assert_eq!(prune_time_budget_ns(0, false, 0, false, true, false), 0);
        assert_eq!(prune_time_budget_ns(0, true, 2, false, true, false), 0);

        // Cold prune (under limit) keeps COLD_NS cap even under urgent or trim=2.
        assert_eq!(
            prune_time_budget_ns(cap_4ms, false, 0, false, false, true),
            COLD_NS
        );
        assert_eq!(
            prune_time_budget_ns(cap_4ms, true, 2, false, false, true),
            COLD_NS
        );
        assert_eq!(
            prune_time_budget_ns(0, true, 2, false, false, true),
            COLD_NS
        );
        assert_eq!(
            prune_time_budget_ns(1_000_000, false, 0, false, false, true),
            1_000_000
        );

        // Normal non-urgent cap respected under trim=0/1, when not over limit, or when pinned.
        assert_eq!(
            prune_time_budget_ns(cap_4ms, false, PN_TEX_TRIM_NONE, false, true, false),
            cap_4ms
        );
        assert_eq!(
            prune_time_budget_ns(cap_4ms, false, PN_TEX_TRIM_TIGHT, false, true, false),
            cap_4ms
        );
        assert_eq!(
            prune_time_budget_ns(cap_4ms, false, PN_TEX_TRIM_CRITICAL, false, false, false),
            cap_4ms
        );
        assert_eq!(
            prune_time_budget_ns(cap_4ms, false, PN_TEX_TRIM_CRITICAL, true, true, false),
            cap_4ms
        );

        // Critical trim (trim >= 2) while over limit raises small cap without lowering larger cap.
        assert_eq!(
            prune_time_budget_ns(cap_4ms, false, PN_TEX_TRIM_CRITICAL, false, true, false),
            CRITICAL_TRIM_PRUNE_NS
        );
        assert_eq!(
            prune_time_budget_ns(cap_100ms, false, PN_TEX_TRIM_CRITICAL, false, true, false),
            cap_100ms
        );

        // Urgent prune (OS onTrimMemory / starved retry) bypasses DM_VK_PRUNE_MS completely.
        assert_eq!(
            prune_time_budget_ns(cap_4ms, true, PN_TEX_TRIM_NONE, false, true, false),
            0
        );
        assert_eq!(
            prune_time_budget_ns(cap_4ms, true, PN_TEX_TRIM_CRITICAL, false, true, false),
            0
        );
        assert_eq!(
            prune_time_budget_ns(cap_100ms, true, PN_TEX_TRIM_CRITICAL, true, false, false),
            0
        );
    }

    #[test]
    fn urgent_and_critical_trim_reclaim_all_eligible_while_protecting_live_images() {
        let cfg = PnTexLimitCfg::default();
        let frame = 500;
        let done = 40;
        let per_evict_ns = 1_000_000; // 1 ms each: 8 evictions hit DM_VK_PRUNE_MS=4.
        let cap_4ms = 4_000_000;

        // 32 evictable uploadable images + 5 protected images (held, rw_pend, cpu_dirty,
        // GPU-owned without gpu_allow, in-flight fence).
        let mut cands: Vec<PnEvictCand> = (0..32)
            .map(|i| PnEvictCand {
                last_frame: 100 + i,
                last_fence: 10,
                bytes: 16 * MIB,
                ..Default::default()
            })
            .collect();
        let protected_start = cands.len();
        // Simulates limit.rs mapping: holds = im.holds != 0 || im.rw_pend != 0 || im.cpu_dirty != 0 || cold && busy
        cands.extend([
            PnEvictCand {
                last_frame: 50,
                bytes: 16 * MIB,
                holds: true, // im.holds != 0
                ..Default::default()
            },
            PnEvictCand {
                last_frame: 51,
                bytes: 16 * MIB,
                holds: true, // im.rw_pend != 0
                ..Default::default()
            },
            PnEvictCand {
                last_frame: 52,
                bytes: 16 * MIB,
                holds: true, // im.cpu_dirty != 0
                ..Default::default()
            },
            PnEvictCand {
                last_frame: 53,
                bytes: 16 * MIB,
                gpu_owned: true,
                gpu_allow: false,
                ..Default::default()
            },
            PnEvictCand {
                last_frame: 54,
                last_fence: 41, // busy (done < last_fence)
                bytes: 16 * MIB,
                ..Default::default()
            },
        ]);

        let mut order = Vec::new();
        prune_plan(&cands, frame, done, &cfg, false, false, &mut order);
        assert_eq!(order.len(), 32);
        assert!(order.iter().all(|&idx| (idx as usize) < protected_start));

        let run = |time_ns: u64| -> (usize, bool) {
            let mut evicted = 0usize;
            let mut cut = false;
            for k in 0..order.len() {
                let spent_ns = (evicted as u64) * per_evict_ns;
                if time_ns != 0 && budget_spent(time_ns, k as u32, spent_ns) {
                    cut = true;
                    break;
                }
                evicted += 1;
            }
            (evicted, cut)
        };

        // Non-urgent trim=0 stops at k=8 under DM_VK_PRUNE_MS=4.
        let normal = prune_time_budget_ns(cap_4ms, false, PN_TEX_TRIM_NONE, false, true, false);
        assert_eq!(run(normal), (8, true));

        // Critical trim over limit raises budget to 64 ms and reclaims all 32 eligible images.
        let crit = prune_time_budget_ns(cap_4ms, false, PN_TEX_TRIM_CRITICAL, false, true, false);
        assert_eq!(run(crit), (32, false));

        // Urgent bypasses the cap completely and reclaims all 32 eligible images.
        let urg = prune_time_budget_ns(cap_4ms, true, PN_TEX_TRIM_CRITICAL, false, true, false);
        assert_eq!(run(urg), (32, false));

        // Cold prune keeps busy (in-flight fence) images protected too (limit.rs sets `holds` when `cold && busy`).
        let mut cold_cands = cands.clone();
        cold_cands[0].last_fence = 41;
        cold_cands[0].holds = true; // cold && busy
        cold_cands[protected_start + 4].holds = true; // cold && busy for protected fence-pending item
        let mut cold_order = Vec::new();
        cold_plan(&cold_cands, 1000, COLD_FRAMES, &mut cold_order);
        assert!(!cold_order.contains(&0));
        assert!(
            cold_order
                .iter()
                .all(|&idx| (idx as usize) < protected_start)
        );
    }

    #[test]
    fn last_logged_limit_tracks_gradual_critical_trim_climbs() {
        assert_eq!(last_logged_limit(0, 512 * MIB), 0);
        assert_eq!(last_logged_limit(512 * MIB, 0), 512 * MIB);
        assert_eq!(last_logged_limit(700 * MIB, 512 * MIB), 512 * MIB);

        let mut s = PnTexLimitState {
            trim: PnTexTrim {
                level: PN_TEX_TRIM_CRITICAL,
                base: 512 * MIB,
            },
            logged_level: PN_TEX_TRIM_CRITICAL,
            ..Default::default()
        };
        let mut logged_limit = 512 * MIB;
        let mut logged = Vec::new();
        let mut old = 512 * MIB;
        for next_mb in [580u64, 660, 740, 780, 840, 897] {
            let next = next_mb * MIB;
            if s.log_due(last_logged_limit(old, logged_limit), next) {
                logged_limit = next;
                logged.push(next_mb);
            }
            old = next;
        }
        // Gradual climb 512 -> 897 logs once when crossing +256 MiB instead of staying silent.
        assert_eq!(logged, [780]);
    }

    #[test]
    fn eager_dead_sweep_fires_under_tight_over_limit_or_critical_trim() {
        // Healthy trim=0 keeps legacy behavior: only when unset and gate off and over limit.
        assert!(!eager_dead_sweep_due(
            -1,
            true,
            PN_TEX_TRIM_NONE,
            1000,
            1500,
            0,
            100
        ));
        assert!(!eager_dead_sweep_due(
            1,
            true,
            PN_TEX_TRIM_NONE,
            1000,
            1500,
            0,
            100
        ));
        assert!(eager_dead_sweep_due(
            -1,
            false,
            PN_TEX_TRIM_NONE,
            1000,
            1500,
            0,
            100
        ));
        assert!(!eager_dead_sweep_due(
            -1,
            false,
            PN_TEX_TRIM_NONE,
            1000,
            900,
            0,
            100
        ));

        // Tight trim (1) fires eagerly when over limit, even when img_dead gate/switch is ON.
        assert!(eager_dead_sweep_due(
            -1,
            true,
            PN_TEX_TRIM_TIGHT,
            1000,
            1001,
            0,
            100
        ));
        assert!(eager_dead_sweep_due(
            1,
            true,
            PN_TEX_TRIM_TIGHT,
            1000,
            1001,
            0,
            100
        ));
        assert!(!eager_dead_sweep_due(
            1,
            true,
            PN_TEX_TRIM_TIGHT,
            1000,
            1000,
            0,
            100
        ));
        assert!(!eager_dead_sweep_due(
            1,
            true,
            PN_TEX_TRIM_TIGHT,
            0,
            1500,
            0,
            100
        ));

        // Critical trim (2) fires eagerly even before total crosses limit.
        assert!(eager_dead_sweep_due(
            -1,
            true,
            PN_TEX_TRIM_CRITICAL,
            1000,
            800,
            0,
            100
        ));
        assert!(eager_dead_sweep_due(
            1,
            true,
            PN_TEX_TRIM_CRITICAL,
            0,
            0,
            0,
            100
        ));

        // Explicit DM_VK_IMG_DEAD=0 (count-only mode) and backoff window are always honored.
        assert!(!eager_dead_sweep_due(
            0,
            false,
            PN_TEX_TRIM_CRITICAL,
            1000,
            2000,
            0,
            100
        ));
        assert!(!eager_dead_sweep_due(
            1,
            true,
            PN_TEX_TRIM_CRITICAL,
            1000,
            2000,
            105,
            100
        ));
        assert!(eager_dead_sweep_due(
            1,
            true,
            PN_TEX_TRIM_CRITICAL,
            1000,
            2000,
            105,
            105
        ));
    }

    #[test]
    fn eager_dead_sweep_preserves_safety_guards_for_live_and_inflight_images() {
        let cur = 500;
        let old = cur - PN_TEX_TL_GPU_FRAMES;
        // Superseded GPU-written image past rest frames with no busy/fence guards is evicted (kind 2).
        assert_eq!(
            dead_kind(cur, old, true, false, false, true, false, false),
            2
        );
        // Busy (holds/nkids/linger/video/rw_pend/cpu_dirty/par) or in-flight fence is never evicted.
        assert_eq!(
            dead_kind(cur, old, true, true, false, true, false, false),
            0
        );
        assert_eq!(
            dead_kind(cur, old, true, false, true, true, false, false),
            0
        );
        // Too recent (< PN_TEX_TL_GPU_FRAMES) is never evicted.
        assert_eq!(
            dead_kind(cur, old + 1, true, false, false, true, false, false),
            0
        );
        // Orphaned image still referenced by a live texture pool is kept when not pressed/urgent.
        assert!(keeps_named_image(false, false));
        assert_eq!(
            dead_kind(cur, old, true, false, false, false, true, true),
            0
        );
        // Superseded image goes even if registered, once rest + fence + busy guards pass.
        assert_eq!(dead_kind(cur, old, true, false, false, true, true, true), 2);
        // Early superseded eviction checks pool registration unless VRAM is urgent;
        // orphaned eviction skips the check when pressed or urgent.
        assert!(checks_registered(false, true, false, false));
        assert!(checks_registered(false, true, true, false));
        assert!(!checks_registered(false, true, true, true));
        assert!(!checks_registered(false, true, false, true));
        assert!(checks_registered(true, false, false, false));
        assert!(!checks_registered(true, false, true, false));
        assert!(!checks_registered(true, false, false, true));
    }

    #[test]
    fn protects_pool_lightmap_by_trim_level() {
        let bc5 = rt_ir::objects::PnNvnTexDesc {
            target: 0x1,  // 2D
            format: 0x4B, // RGTC2_UNORM
            flags: 0,
            samples: 1,
            width: 512,
            height: 512,
            depth: 1,
            levels: 1,
            stride: 0,
            pkg_block_h: 0,
        };
        let bc6h_arr = rt_ir::objects::PnNvnTexDesc {
            target: 0x4,  // 2D_ARRAY
            format: 0x50, // BPTC_UFLOAT
            depth: 3,
            ..bc5
        };
        let normal_rgba = rt_ir::objects::PnNvnTexDesc {
            format: 0x25,
            ..bc5
        };
        // Protected under normal (0) and tight (1) trim when active in pool and <= 16 MiB.
        assert!(protects_pool_lightmap(
            false,
            PN_TEX_TRIM_NONE,
            100,
            100,
            false,
            false,
            4 << 20,
            true,
            &bc5
        ));
        assert!(protects_pool_lightmap(
            false,
            PN_TEX_TRIM_TIGHT,
            100,
            100,
            false,
            false,
            16 << 20,
            true,
            &bc6h_arr
        ));
        // Under critical trim a small one stays, up to its cap; an urgent prune takes it.
        for (urgent, bytes, kept) in [
            (false, 12 << 10, true),
            (false, LIGHTMAP_CRITICAL_MAX_BYTES, true),
            (false, LIGHTMAP_CRITICAL_MAX_BYTES + 1, false),
            (true, 12 << 10, false),
        ] {
            let trim = PN_TEX_TRIM_CRITICAL;
            let keep =
                protects_pool_lightmap(urgent, trim, 100, 100, false, false, bytes, true, &bc5);
            assert_eq!(keep, kept, "{urgent} {bytes}");
        }
        assert!(lightmap_caps(PN_TEX_TRIM_CRITICAL).1 < lightmap_caps(PN_TEX_TRIM_TIGHT).1);
        // Large ones evictable under critical trim, and any under urgent pressure, oversize, gpu-owned, child, stale frame, or non-lightmap.
        assert!(!protects_pool_lightmap(
            false,
            PN_TEX_TRIM_CRITICAL,
            100,
            100,
            false,
            false,
            4 << 20,
            true,
            &bc5
        ));
        assert!(!protects_pool_lightmap(
            true,
            PN_TEX_TRIM_NONE,
            100,
            100,
            false,
            false,
            4 << 20,
            true,
            &bc5
        ));
        assert!(!protects_pool_lightmap(
            false,
            PN_TEX_TRIM_NONE,
            100,
            100,
            false,
            false,
            (16 << 20) + 1,
            true,
            &bc5
        ));
        assert!(!protects_pool_lightmap(
            false,
            PN_TEX_TRIM_NONE,
            100,
            100,
            true,
            false,
            4 << 20,
            true,
            &bc5
        ));
        assert!(!protects_pool_lightmap(
            false,
            PN_TEX_TRIM_NONE,
            100,
            100,
            false,
            true,
            4 << 20,
            true,
            &bc5
        ));
        assert!(!protects_pool_lightmap(
            false,
            PN_TEX_TRIM_NONE,
            0,
            100,
            false,
            false,
            4 << 20,
            true,
            &bc5
        ));
        assert!(protects_pool_lightmap(
            false,
            PN_TEX_TRIM_NONE,
            40,
            100,
            false,
            false,
            4 << 20,
            true,
            &bc5
        ));
        assert!(!protects_pool_lightmap(
            false,
            PN_TEX_TRIM_NONE,
            39,
            100,
            false,
            false,
            4 << 20,
            true,
            &bc5
        ));
        assert!(!protects_pool_lightmap(
            false,
            PN_TEX_TRIM_NONE,
            100,
            100,
            false,
            false,
            4 << 20,
            false,
            &bc5
        ));
        assert!(!protects_pool_lightmap(
            false,
            PN_TEX_TRIM_NONE,
            100,
            100,
            false,
            false,
            4 << 20,
            true,
            &normal_rgba
        ));
    }

    #[test]
    fn trim2_protects_textures_used_within_last_4_frames_and_draw_hard_cap() {
        assert_eq!(trim_keep_frames(PN_TEX_TRIM_NONE), PN_TEX_TL_KEEP_FRAMES);
        assert_eq!(trim_keep_frames(PN_TEX_TRIM_TIGHT), PN_TEX_TL_KEEP_FRAMES);
        assert_eq!(trim_keep_frames(PN_TEX_TRIM_CRITICAL), 4);

        let cfg = PnTexLimitCfg {
            psi: 0, // even without working-set guard, trim=2 keeps <4-frame-old images
            ..Default::default()
        };
        let cands = [
            PnEvictCand {
                last_frame: 97, // age 3 -> protected under trim=2
                bytes: 4 * MIB,
                ..Default::default()
            },
            PnEvictCand {
                last_frame: 96, // age 4 -> eligible under trim=2
                bytes: 4 * MIB,
                ..Default::default()
            },
        ];
        let mut order = Vec::new();
        prune_plan_with_keep(
            &cands,
            100,
            0,
            &cfg,
            false,
            false,
            trim_keep_frames(PN_TEX_TRIM_CRITICAL),
            &mut order,
        );
        assert_eq!(order, [1]);

        assert!(!draw_hard_cap_exceeded(0, 1_000));
        assert!(!draw_hard_cap_exceeded(1_000, 1_200));
        assert!(draw_hard_cap_exceeded(1_000, 1_251));
    }
}
