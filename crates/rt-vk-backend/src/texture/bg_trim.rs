// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Background GPU image trim: when the app is in background and Android delivers
//! `TRIM_MEMORY_UI_HIDDEN` (20) or `TRIM_MEMORY_BACKGROUND` (40) or higher, evict safe
//! non-pinned uploadable images immediately against the last completed fence so idle
//! graphics memory is returned to the OS instead of staying resident until the next
//! frame's `vka_tex_prepare`.
//!
//! Safety guarantees:
//! - Guarded by live switch `DM_VK_BG_TRIM` (default `true`).
//! - Runs only while the app is in background (`pn_vkb_tex_bg_set(1)`).
//! - Waits for GPU idle (`queue_idle`) before taking the texture lock.
//! - Uses a non-blocking `try_lock` on the texture lock to avoid deadlocking with the
//!   UI or replay thread.
//! - Re-registers evicted texture IDs (`pn_vkb_reg_again`) before forgetting them so
//!   their pool slots rewrite and re-upload cleanly on resume.
//! - Retires evicted images against the last completed fence (`done`), never waiting
//!   for a future submission, and releases empty memory blocks afterwards.

use super::lifetime::cache;
use super::registry::pn_vkb_reg_again;
use super::upload::{forget_encoded, tracked};
use super::{Tex, tex};
use rt_memory::pn_mem_sh_release;
use rt_texture::cache::PnTexCache;
use rt_texture::image::PnTexImg;
use std::ffi::c_int;
use std::sync::atomic::{
    AtomicBool, AtomicI32, Ordering::AcqRel, Ordering::Acquire, Ordering::Relaxed,
    Ordering::Release,
};

/// Android `ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN`.
pub const PN_VKB_TRIM_UI_HIDDEN: i32 = 20;
/// Android `ComponentCallbacks2.TRIM_MEMORY_BACKGROUND`.
pub const PN_VKB_TRIM_BACKGROUND: i32 = 40;

/// Result of one background trim pass.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbBgTrimStats {
    pub evicted: u64,
    pub freed_bytes: u64,
    pub reregistered: u32,
}

static IN_BACKGROUND: AtomicBool = AtomicBool::new(false);
static TRIM_PENDING: AtomicBool = AtomicBool::new(false);
static TRIM_RUNNING: AtomicBool = AtomicBool::new(false);
static LAST_LEVEL: AtomicI32 = AtomicI32::new(0);

/// Returns whether a `ComponentCallbacks2.onTrimMemory` level should trigger background trim.
pub fn should_trim_for_level(level: i32) -> bool {
    level >= PN_VKB_TRIM_UI_HIDDEN
}

/// Pure predicate deciding whether `im` is safe to evict during background trim.
///
/// Intentionally ignores `keep_ws` / `last_frame` so textures used right before Home are
/// released while idle in background.
pub fn bg_trim_can_evict(im: &PnTexImg, pool_gone: bool, movie: bool, done: u64) -> bool {
    if pool_gone {
        return false;
    }
    if im.gpu_owned != 0
        || im.holds != 0
        || im.rw_pend != 0
        || im.cpu_dirty != 0
        || im.nkids != 0
        || !im.par.is_null()
        || im.linger != 0
        || im.gl_ahb != 0
        || im.wb_pending != 0
        || im.mem.is_null()
    {
        return false;
    }
    if im.is_video != 0 && movie {
        return false;
    }
    if im.last_fence != 0 && done < im.last_fence {
        return false;
    }
    true
}

fn spawn_worker() {
    if TRIM_RUNNING
        .compare_exchange(false, true, AcqRel, Acquire)
        .is_err()
    {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("bg-trim".to_string())
        .spawn(|| {
            while TRIM_PENDING.swap(false, AcqRel) {
                let level = LAST_LEVEL.load(Relaxed);
                if !IN_BACKGROUND.load(Acquire) {
                    break;
                }
                if let Some(t) = tex() {
                    if !t.bg_trim_enabled() {
                        break;
                    }
                    let stats = t.bg_trim_run(level);
                    if stats.evicted == 0 {
                        break;
                    }
                } else {
                    break;
                }
            }
            TRIM_RUNNING.store(false, Release);
        });
    if spawned.is_err() {
        TRIM_RUNNING.store(false, Release);
    }
}

impl Tex {
    fn bg_trim_enabled(&self) -> bool {
        self.live().is_none_or(|l| l.bg_trim.load(Relaxed))
    }

    /// Evicts safe non-pinned uploadable images under the cache's lock, retiring them
    /// immediately against `done` and re-marking their pool slots before forgetting them.
    ///
    /// # Safety
    /// The caller holds the cache's lock and has already confirmed the GPU queue is idle.
    pub(super) unsafe fn bg_trim_locked(&self, c: *mut PnTexCache, done: u64) -> PnVkbBgTrimStats {
        if !self.bg_trim_enabled() {
            return PnVkbBgTrimStats::default();
        }
        // SAFETY: caller holds the cache lock.
        unsafe { self.slots_catch_up() };
        // SAFETY: plain query.
        let movie = unsafe { (self.host.limit.movie)() != 0 };
        let mut picks = Vec::new();
        // SAFETY: caller holds the cache lock; `pool_gone` only updates flags on `at`.
        for &at in unsafe { (*c).live() } {
            let gone = unsafe { self.pool_gone(at) };
            let im = unsafe { &*at };
            if bg_trim_can_evict(im, gone, movie, done) {
                picks.push(at);
            }
        }
        if picks.is_empty() {
            return PnVkbBgTrimStats::default();
        }
        // SAFETY: caller holds the cache lock.
        let before = unsafe { (*c).bytes };
        let mut evicted = 0u64;
        let mut reregistered = 0u32;
        for &im in &picks {
            // Re-mark registered texture IDs while `im` is still in `(*c).images`.
            // SAFETY: caller holds the cache lock and `im` is still live and mapped.
            reregistered = reregistered.saturating_add(unsafe { pn_vkb_reg_again(im) });
            // SAFETY: caller holds the cache lock and `im` passed `bg_trim_can_evict`.
            unsafe {
                (*c).cancel(im);
                (*im).refs = 1;
                (*c).forget(im);
                self.slots_lose(im);
                let mut retire = done;
                let (watched, decides) = self.watched();
                if watched {
                    let said = pn_mem_sh_release(im.addr() as u64, done, done);
                    if decides {
                        retire = retire.max(said);
                    }
                }
                if let Some(pages) = (*c).unfollowed(&*im, tracked::block_bytes()) {
                    tracked::unprotect(pages);
                }
                self.destroy_after(retire, im);
            }
            evicted += 1;
        }
        // SAFETY: caller holds the cache lock.
        let (freed_bytes, remaining, remaining_bytes) = unsafe {
            let freed = before.saturating_sub((*c).bytes);
            (*c).budget.gone_n += evicted;
            (*c).budget.gone_bytes += freed;
            (freed, (*c).live().len(), self.image_bytes(c))
        };
        self.log(format!(
            "background trim: evicted {evicted} images ({:.1} MiB freed, {reregistered} pool slots re-marked, {remaining} live remaining, {:.1} MiB)",
            freed_bytes as f64 / 1_048_576.0,
            remaining_bytes as f64 / 1_048_576.0,
        ));
        PnVkbBgTrimStats {
            evicted,
            freed_bytes,
            reregistered,
        }
    }

    fn bg_trim_run(&self, level: i32) -> PnVkbBgTrimStats {
        if !should_trim_for_level(level) || !self.bg_trim_enabled() || !IN_BACKGROUND.load(Acquire)
        {
            return PnVkbBgTrimStats::default();
        }
        // Wait for GPU idle BEFORE acquiring the texture lock.
        // SAFETY: plain queue-idle query.
        if unsafe { (self.host.queue_idle)() } == 0 {
            self.log("background trim: GPU queue not idle, skipped".to_string());
            return PnVkbBgTrimStats::default();
        }
        // Re-check after waiting for GPU idle in case the app resumed.
        if !IN_BACKGROUND.load(Acquire) || !self.bg_trim_enabled() {
            return PnVkbBgTrimStats::default();
        }
        let Some(try_lock) = self.host.limit.try_lock else {
            return PnVkbBgTrimStats::default();
        };
        // Non-blocking try-lock avoids deadlocking against the replay or UI thread.
        // SAFETY: paired with `write_back.lock(0)` below when it returns non-zero.
        if unsafe { try_lock() } == 0 {
            self.log("background trim: texture lock busy, skipped".to_string());
            return PnVkbBgTrimStats::default();
        }
        let stats = if IN_BACKGROUND.load(Acquire) && self.bg_trim_enabled() {
            // SAFETY: cache lock is held; queue was verified idle above.
            let done = unsafe { (self.host.lifetime.done)() };
            unsafe { self.bg_trim_locked(cache(), done) }
        } else {
            PnVkbBgTrimStats::default()
        };
        // SAFETY: releases the lock acquired by `try_lock`.
        unsafe { (self.host.write_back.lock)(0) };
        if stats.evicted != 0
            && let Some(trim_blocks) = self.host.limit.trim_blocks
        {
            // Return now-empty image memory blocks to Vulkan outside the texture lock.
            // SAFETY: plain call outside the cache lock.
            unsafe { trim_blocks(1) };
        }
        stats
    }
}

/// Updates whether the app is in background (`in_bg != 0`).
///
/// Called by the Android lifecycle shim after `dm_gfx_suspend(1)` completes on `onStop`
/// (`in_bg = 1`), and before resuming on `onStart` (`in_bg = 0`). If a qualifying trim
/// hint arrived while `onStop` was still draining, spawns the background trim worker.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tex_bg_set(in_bg: c_int) {
    let bg = in_bg != 0;
    IN_BACKGROUND.store(bg, Release);
    if !bg {
        TRIM_PENDING.store(false, Release);
        return;
    }
    forget_encoded();
    if TRIM_PENDING.load(Acquire) && tex().is_some_and(Tex::bg_trim_enabled) {
        spawn_worker();
    }
}

/// Schedules a non-blocking background image trim for Android `onTrimMemory(level)`.
///
/// Safe to call from the Android UI thread: never waits for the GPU or the texture lock.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tex_bg_trim_async(level: c_int) {
    if !should_trim_for_level(level) {
        return;
    }
    if tex().is_none_or(|t| !t.bg_trim_enabled()) {
        return;
    }
    LAST_LEVEL.store(level, Relaxed);
    TRIM_PENDING.store(true, Release);
    if IN_BACKGROUND.load(Acquire) {
        spawn_worker();
    }
}

/// Runs one background trim pass synchronously on the caller's thread.
///
/// Returns zero stats if not in background, `level < TRIM_MEMORY_UI_HIDDEN`,
/// `DM_VK_BG_TRIM=0`, the GPU queue is not idle, or the texture lock is busy.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tex_bg_trim(level: c_int) -> PnVkbBgTrimStats {
    tex().map_or_else(PnVkbBgTrimStats::default, |t| t.bg_trim_run(level))
}
