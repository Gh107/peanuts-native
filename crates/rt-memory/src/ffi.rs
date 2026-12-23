// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The C ABI (`engine/include/pn_memory.h`). Every function checks its pointers and catches panics,
//! or cannot panic (the single rules); a failure answers with the safe value named on each function
//! and never aborts the game.

use core::ffi::{c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};

use crate::bounds::{self, BoundsTable, PnBoundHit};
use crate::bss_fileback::{self, HolePunchSweep, PnBssDecision, PnPunchRange};
use crate::gmem_radix::{GmemRadix, PnRadixRun, PnRadixStats};
use crate::gml_coalesce::{self, PnAliasFlushIn, PnFlushDecision, PnGmlCoalesceCfg, PnGmlRange};
use crate::guest::{
    self, Found, GuestMap, PnChunksExport, PnHoles, PnMemRange, ReleasePlan, Segment,
};
use crate::lifetime::{Lifetimes, PnResHandle, ReleaseError};
use crate::pool_policy::{self, PnPoolKind, PnPoolPlan, PnPoolPolicyCfg, PnPoolState, PnRamTier};
use crate::prot_runs::{self, PnMemProtRun};
use crate::seg_linger::{self, PnSegLingerCfg, PnSegLingerDecision, SegLinger};
use crate::shadow::{MemShadow, PnMemShadowStats};
use crate::strategy::{self, PnMemChoice, PnMemProbe};
use crate::tex_defer::{PnTexDeferRange, TexDefer};
use crate::texlimit::{self, PnEvictCand, PnPruneKept, PnTexLimitCfg, PnTexLimitIn, PsiState};
use crate::trim::{self, Trim};
use crate::vwin::{
    self, PnVwAutoIn, PnVwBind, PnVwCopy, PnVwMirrorPlan, PnVwPiece, PnVwScatter, Refusal, Window,
    Windows,
};

pub const PN_MEM_ABI_VERSION: u32 = 1;
// Literal values, so cbindgen writes them into the header; tests/abi_tests.rs checks they are texlimit's.
pub const PN_MEM_MIB: u64 = 1_048_576;
pub const PN_MEM_TL_KEEP_FRAMES: u64 = 2;
pub const PN_MEM_TL_WS_FRAMES: u64 = 8;
pub const PN_MEM_TL_GPU_FRAMES: u64 = 120;
pub const PN_MEM_TL_FLOOR: u64 = 536_870_912;
pub const PN_MEM_TL_PSI_HOLD: f64 = 10.0;
pub const PN_MEM_TL_PSI_EASE: f64 = 3.0;
pub const PN_MEM_TL_PSI_SHRINK: f64 = 25.0;

fn guard<R>(fallback: R, f: impl FnOnce() -> R) -> R {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_abi_version() -> u32 {
    PN_MEM_ABI_VERSION
}

// ---------- texture cache limit and eviction ----------

/// The switches made safe (`texlimit::cfg_check`). A null `cfg` gives the defaults.
///
/// # Safety
/// `cfg` is null or a valid pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_tl_cfg_check(cfg: *const PnTexLimitCfg) -> PnTexLimitCfg {
    // SAFETY: the caller passes null or a valid pointer.
    let c = unsafe { cfg.as_ref() }.copied().unwrap_or_default();
    guard(PnTexLimitCfg::default(), || texlimit::cfg_check(c))
}

/// The limit in bytes (`texlimit::limit`); the floor on a null pointer or a panic.
///
/// # Safety
/// `input` and `cfg` are null or valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_tl_limit(
    input: *const PnTexLimitIn,
    cfg: *const PnTexLimitCfg,
    pressed: bool,
) -> u64 {
    // SAFETY: the caller passes null or valid pointers.
    let (Some(i), Some(c)) = (unsafe { input.as_ref() }, unsafe { cfg.as_ref() }) else {
        return texlimit::FLOOR;
    };
    guard(texlimit::FLOOR, || {
        let lim = texlimit::limit(i, c, pressed);
        trim_mut(None, |t| t.update(i.trim_level, i.img_bytes, i.ws_bytes))
            .map_or(lim, |cap| lim.min(cap))
    })
}

/// The prune's target (`texlimit::target`); `limit` on a null pointer or a panic.
///
/// # Safety
/// `cfg` is null or a valid pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_tl_target(
    limit: u64,
    ws_bytes: u64,
    cfg: *const PnTexLimitCfg,
    pressed: bool,
) -> u64 {
    // SAFETY: the caller passes null or a valid pointer.
    let Some(c) = (unsafe { cfg.as_ref() }) else {
        return limit;
    };
    guard(limit, || texlimit::target(limit, ws_bytes, c, pressed))
}

/// One step of the pressure hysteresis on `*pressed` (`texlimit::psi_update`); returns the new
/// state. `pressed` is a C `bool`. A null pointer leaves it and
/// answers `false`.
///
/// # Safety
/// `pressed` and `cfg` are null or valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_tl_psi_update(
    pressed: *mut bool,
    cfg: *const PnTexLimitCfg,
    psi: f64,
    mem_total: u64,
    mem_avail: u64,
) -> bool {
    // SAFETY: the caller passes null or valid pointers.
    let (Some(p), Some(c)) = (unsafe { pressed.as_mut() }, unsafe { cfg.as_ref() }) else {
        return false;
    };
    let mut s = PsiState { pressed: *p };
    let now = guard(*p, || {
        texlimit::psi_update(&mut s, c, psi, mem_total, mem_avail)
    });
    *p = now;
    now
}

/// The prune's plan (`texlimit::prune_plan`): at most `out_cap` candidate indices into
/// `cands[..n]`, in the order to take them, to `out`; returns how many (pass `out_cap >= n`). What it
/// keeps of the GPU-written images goes to `*kept`. 0 and nothing kept on a null pointer or a panic.
///
/// # Safety
/// `cands` holds `n` candidates, `out` `out_cap` slots (either may be null with its count 0);
/// `cfg` and `kept` are null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_tl_prune_plan(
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
        let plan =
            texlimit::prune_plan(cands, cur_frame, done_fence, c, pinned, shrink, &mut order);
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

// The rules one by one, for the texture cache's own loops (each a few comparisons; no lock).

/// `texlimit::reserve`; a null `cfg` takes the defaults.
///
/// # Safety
/// `cfg` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_tl_reserve(
    mem_total: u64,
    cfg: *const PnTexLimitCfg,
    pressed: bool,
) -> u64 {
    // SAFETY: the caller passes null or a valid pointer.
    let c = unsafe { cfg.as_ref() }.copied().unwrap_or_default();
    texlimit::reserve(mem_total, &c, pressed)
}

/// `texlimit::skip_ws`; `false` on a null `cfg`.
///
/// # Safety
/// `cfg` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_tl_skip_ws(
    cfg: *const PnTexLimitCfg,
    pinned: bool,
    cur_frame: u64,
    last_frame: u64,
) -> bool {
    // SAFETY: the caller passes null or a valid pointer.
    unsafe { cfg.as_ref() }.is_some_and(|c| texlimit::skip_ws(c, pinned, cur_frame, last_frame))
}

/// `texlimit::guard_ws`; `true` (keep the image) on a null `cfg`.
///
/// # Safety
/// `cfg` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_tl_guard_ws(
    cfg: *const PnTexLimitCfg,
    pinned: bool,
    total_bytes: u64,
    evict_bytes: u64,
    ws_bytes: u64,
) -> bool {
    let keep = Trim {
        level: TRIM_LEVEL.load(Ordering::Relaxed),
        base: 0,
    }
    .keep(ws_bytes, texlimit::keep_bytes(ws_bytes));
    // SAFETY: the caller passes null or a valid pointer.
    unsafe { cfg.as_ref() }
        .is_none_or(|c| texlimit::guard_keep(c, pinned, total_bytes, evict_bytes, keep))
}

// ---------- the HAL's memory advice (trim.rs) ----------

static TRIM: Mutex<Trim> = Mutex::new(Trim { level: 0, base: 0 });
static TRIM_LEVEL: AtomicU32 = AtomicU32::new(0);
static TRIM_LOGGED: AtomicU32 = AtomicU32::new(0);
static BG_PAUSED: AtomicBool = AtomicBool::new(false);

/// Runs `f` on the trim in force; `fallback` when it refuses after a panic.
fn trim_mut<R>(fallback: R, f: impl FnOnce(&mut Trim) -> R) -> R {
    catch_unwind(AssertUnwindSafe(|| {
        let mut t = TRIM.lock().ok()?;
        let r = f(&mut t);
        TRIM_LEVEL.store(t.level, Ordering::Relaxed);
        Some(r)
    }))
    .ok()
    .flatten()
    .unwrap_or(fallback)
}

/// Whether the limit update that went from `old` to `limit` logs its line: the first, a change
/// of 512 MiB or more, or a trim level other than the one last logged.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_tl_log_due(old: u64, limit: u64) -> bool {
    let level = TRIM_LEVEL.load(Ordering::Relaxed);
    let changed = TRIM_LOGGED.swap(level, Ordering::Relaxed) != level;
    old == 0 || old.abs_diff(limit) >= 512 * texlimit::MIB || changed
}

/// `trim::inflight_cap`: the staging bytes the upload batches may hold in flight.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_up_cap(cap_mb: f64, burst_pct: u32) -> f64 {
    guard(cap_mb * 1048576.0, || trim::inflight_cap(cap_mb, burst_pct))
}

/// All pipeline work off the frame's path stops (`on`) or goes on: the app went to the background
/// or came back (`vka_pso_pause`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_bg_pause(on: bool) {
    BG_PAUSED.store(on, Ordering::Relaxed);
}

/// Whether pipeline work waits now (`trim::bg_hold`): `ahead`, work done ahead of the frames;
/// `trim_level`, the HAL's live `cache_trim_level` (`pn_hal_live_cache_trim`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_bg_hold(ahead: bool, trim_level: u32) -> bool {
    trim::bg_hold(BG_PAUSED.load(Ordering::Relaxed), ahead, trim_level)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_tl_prune_due(total: u64, limit: u64, target: u64, more: bool) -> bool {
    texlimit::prune_due(total, limit, target, more)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_tl_budget_spent(budget_ns: u64, k: u32, spent_ns: u64) -> bool {
    texlimit::budget_spent(budget_ns, k, spent_ns)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_tl_evictable(
    cur_frame: u64,
    last_frame: u64,
    holds: bool,
    gpu_owned: bool,
    video_playing: bool,
    fence_pending: bool,
    allow_gpu: bool,
) -> bool {
    texlimit::evictable(
        cur_frame,
        last_frame,
        holds,
        gpu_owned,
        video_playing,
        fence_pending,
        allow_gpu,
    )
}

/// 0 live, 1 orphaned, 2 superseded (`texlimit::dead_kind`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_tl_dead_kind(
    cur_frame: u64,
    last_frame: u64,
    gpu_owned: bool,
    busy: bool,
    fence_pending: bool,
    newer_used: bool,
    owner_gone: bool,
) -> u32 {
    texlimit::dead_kind(
        cur_frame,
        last_frame,
        gpu_owned,
        busy,
        fence_pending,
        newer_used,
        owner_gone,
    )
}

/// A GPU write in `frame` into `*last` / `*run` (`texlimit::gpu_wrote`); nothing on a null pointer.
///
/// # Safety
/// `last` and `run` are null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_tl_gpu_wrote(last: *mut u64, run: *mut u32, frame: u64) {
    // SAFETY: the caller passes null or valid pointers.
    if let (Some(l), Some(r)) = (unsafe { last.as_mut() }, unsafe { run.as_mut() }) {
        texlimit::gpu_wrote(l, r, frame);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_tl_gpu_allow(
    shrink: bool,
    guard: bool,
    last_frame: u64,
    wr_last: u64,
    wr_run: u32,
) -> bool {
    texlimit::gpu_allow(shrink, guard, last_frame, wr_last, wr_run)
}

/// `/proc/pressure/memory`'s avg10 for `key` (`texlimit::psi_field`), -1 when not known or on a
/// null pointer or text that is not UTF-8.
///
/// # Safety
/// `text` and `key` are null or NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_tl_psi_field(text: *const c_char, key: *const c_char) -> f64 {
    if text.is_null() || key.is_null() {
        return -1.0;
    }
    // SAFETY: the caller passes NUL-terminated strings.
    let (t, k) = unsafe {
        (
            core::ffi::CStr::from_ptr(text),
            core::ffi::CStr::from_ptr(key),
        )
    };
    match (t.to_str(), k.to_str()) {
        (Ok(t), Ok(k)) if !k.is_empty() => texlimit::psi_field(t, k),
        _ => -1.0,
    }
}

// ---------- image and view lifetime ----------

/// The table behind a `PnLifetimes *` (payload: what C destroys, e.g. its `vka_img *` or a view).
pub struct PnLifetimes(Mutex<Lifetimes<u64>>);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnLtRelease {
    Ok = 0,
    Stale = 1,
    Pinned = 2,
    Failed = 3,
}

/// Runs `f` on the table under its lock. A panic inside unwinds through the lock and poisons it,
/// so a table left half-changed is refused from then on instead of used.
/// Every caller is an `unsafe extern` export whose contract makes `lt` null or a live table.
fn with<R>(lt: *mut PnLifetimes, fallback: R, f: impl FnOnce(&mut Lifetimes<u64>) -> R) -> R {
    // SAFETY: the caller passes null or a live table.
    let Some(t) = (unsafe { lt.as_ref() }) else {
        return fallback;
    };
    catch_unwind(AssertUnwindSafe(|| {
        let mut g = t.0.lock().ok()?;
        Some(f(&mut g))
    }))
    .ok()
    .flatten()
    .unwrap_or(fallback)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_lt_new() -> *mut PnLifetimes {
    guard(core::ptr::null_mut(), || {
        Box::into_raw(Box::new(PnLifetimes(Mutex::new(Lifetimes::new()))))
    })
}

/// Frees the table. Payloads still live or retiring are dropped without being handed back.
///
/// # Safety
/// `lt` is null or from `pn_mem_lt_new`, and not used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_lt_free(lt: *mut PnLifetimes) {
    if !lt.is_null() {
        // SAFETY: from Box::into_raw in pn_mem_lt_new, freed once.
        drop(unsafe { Box::from_raw(lt) });
    }
}

/// A new resource (`parent`: its image for a view, null handle for an image). The null handle
/// when the parent is not live.
///
/// # Safety
/// `lt` is null or a live table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_lt_create(
    lt: *mut PnLifetimes,
    payload: u64,
    parent: PnResHandle,
) -> PnResHandle {
    with(lt, PnResHandle::NULL, |t| {
        let p = (!parent.is_null()).then_some(parent);
        t.create(payload, p).unwrap_or(PnResHandle::NULL)
    })
}

/// Whether `h` is live.
///
/// # Safety
/// `lt` is null or a live table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_lt_live(lt: *mut PnLifetimes, h: PnResHandle) -> bool {
    with(lt, false, |t| t.is_live(h))
}

/// The payload for GPU work in submission `fence` into `*payload`; `false` (nothing to bind) when
/// `h` is not live.
///
/// # Safety
/// `lt` is null or a live table; `payload` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_lt_use(
    lt: *mut PnLifetimes,
    h: PnResHandle,
    fence: u64,
    payload: *mut u64,
) -> bool {
    with(lt, false, |t| match t.use_at(h, fence) {
        Some(&p) => {
            // SAFETY: the caller passes null or a valid pointer.
            if let Some(out) = unsafe { payload.as_mut() } {
                *out = p;
            }
            true
        }
        None => false,
    })
}

/// # Safety
/// `lt` is null or a live table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_lt_pin(lt: *mut PnLifetimes, h: PnResHandle) -> bool {
    with(lt, false, |t| t.pin(h))
}

/// # Safety
/// `lt` is null or a live table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_lt_unpin(lt: *mut PnLifetimes, h: PnResHandle) -> bool {
    with(lt, false, |t| t.unpin(h))
}

/// Ends `h` (an image with its views); its retire fence goes to `*at` on success.
///
/// # Safety
/// `lt` is null or a live table; `at` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_lt_release(
    lt: *mut PnLifetimes,
    h: PnResHandle,
    recorded: u64,
    at: *mut u64,
) -> PnLtRelease {
    with(lt, PnLtRelease::Failed, |t| match t.release(h, recorded) {
        Ok(f) => {
            // SAFETY: the caller passes null or a valid pointer.
            if let Some(out) = unsafe { at.as_mut() } {
                *out = f;
            }
            PnLtRelease::Ok
        }
        Err(ReleaseError::Stale) => PnLtRelease::Stale,
        Err(ReleaseError::Pinned) => PnLtRelease::Pinned,
    })
}

/// Calls `destroy(ctx, payload)` for every retired resource whose fence `done` has reached, views
/// before their image; returns how many. The callback runs under the table's lock and must not
/// call back into it.
///
/// # Safety
/// `lt` is null or a live table; `destroy` is null or a valid function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_lt_collect(
    lt: *mut PnLifetimes,
    done: u64,
    destroy: Option<unsafe extern "C" fn(ctx: *mut c_void, payload: u64)>,
    ctx: *mut c_void,
) -> usize {
    let Some(d) = destroy else {
        return 0;
    };
    with(lt, 0, |t| {
        t.collect(done, |p| {
            // SAFETY: the caller passes a valid callback and its context.
            unsafe { d(ctx, p) }
        })
    })
}

// ---------- memory strategy ----------

/// The strategy for the probes' results; shadow buffers on a null pointer.
///
/// # Safety
/// `probe` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_choose(probe: *const PnMemProbe) -> PnMemChoice {
    // SAFETY: the caller passes null or a valid pointer.
    let Some(p) = (unsafe { probe.as_ref() }) else {
        return PnMemChoice::ShadowBufferPool;
    };
    guard(PnMemChoice::ShadowBufferPool, || strategy::choose(p))
}

/// Whether the AHardwareBuffer probe should run; `false` on a null pointer.
///
/// # Safety
/// `probe` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_ahb_probe_due(probe: *const PnMemProbe) -> bool {
    // SAFETY: the caller passes null or a valid pointer.
    unsafe { probe.as_ref() }.is_some_and(strategy::ahb_probe_due)
}

/// The index of the AHardwareBuffer handle's fd that holds the buffer's memory
/// ([`strategy::ahb_fd_pick`] with [`strategy::fd_look`]); 0 (the first) on a null pointer, no fds or
/// a panic.
///
/// # Safety
/// `fds` is null or points at `n_fds` fds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_ahb_fd_pick(fds: *const i32, n_fds: i32, min_len: u64) -> i32 {
    if fds.is_null() || n_fds <= 0 {
        return 0;
    }
    // SAFETY: the caller passes n_fds fds.
    let fds = unsafe { core::slice::from_raw_parts(fds, n_fds as usize) };
    guard(0, || {
        strategy::ahb_fd_pick(fds, min_len, strategy::fd_look) as i32
    })
}

// ---------- the texture cache's shadow (DM_VK_MEM_SHADOW) ----------

static SHADOW: Mutex<Option<MemShadow>> = Mutex::new(None);

/// Runs `f` on the process's shadow, made on first use. A panic poisons it: later calls refuse.
fn shadow<R>(fallback: R, f: impl FnOnce(&mut MemShadow) -> R) -> R {
    catch_unwind(AssertUnwindSafe(|| {
        let mut g = SHADOW.lock().ok()?;
        Some(f(g.get_or_insert_with(MemShadow::new)))
    }))
    .ok()
    .flatten()
    .unwrap_or(fallback)
}

/// A view (`view`, the Vulkan handle) of the image `image` (the cache's pointer) was made.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_sh_view(view: u64, image: u64) {
    shadow((), |s| s.view(view, image))
}

/// The view was handed out for GPU work in submission `fence`; `false` when its image was released
/// already (counted).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_sh_use(view: u64, fence: u64) -> bool {
    shadow(true, |s| s.use_view(view, fence))
}

/// The cache let `image` go while `recorded` was being recorded, to be destroyed after `c_fence`.
/// Returns the table's retire fence (`c_fence` for an image it never saw, or on a failure), which
/// the cache takes when it is later (`DM_VK_MEM_LIFETIME`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_sh_release(image: u64, recorded: u64, c_fence: u64) -> u64 {
    shadow(c_fence, |s| s.release(image, recorded, c_fence))
}

/// The cache destroys `image` (and its views) now; `done` is the newest finished submission.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_sh_destroyed(image: u64, done: u64) {
    shadow((), |s| s.destroyed(image, done))
}

/// The counts into `*out` (when not null); returns the number of differences.
///
/// # Safety
/// `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_sh_stats(out: *mut PnMemShadowStats) -> u64 {
    let st = shadow(PnMemShadowStats::default(), |s| s.stats);
    // SAFETY: the caller passes null or a valid pointer.
    if let Some(o) = unsafe { out.as_mut() } {
        *o = st;
    }
    st.differences()
}

/// The counts as one log line into `buf` (NUL-terminated, cut to `cap`); returns the number of
/// differences.
///
/// # Safety
/// `buf` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_sh_line(buf: *mut c_char, cap: usize) -> u64 {
    let (line, diff) = shadow((String::new(), 0), |s| (s.line(), s.stats.differences()));
    if !buf.is_null() && cap > 0 {
        let n = line.len().min(cap - 1);
        // SAFETY: `buf` holds `cap` > n bytes.
        unsafe {
            core::ptr::copy_nonoverlapping(line.as_ptr(), buf.cast::<u8>(), n);
            *buf.add(n) = 0;
        }
    }
    diff
}

/// A lookup of `image` found no view of the shape a binding asks for (`reason`: `PN_MEM_SH_SHAPE_*`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_sh_shape_miss(image: u64, reason: u32) {
    shadow((), |s| s.shape_miss(image, reason))
}

/// The cache evicted the GPU-written image over guest storage address `storage` in `frame` (`why`:
/// `PN_MEM_SH_DROP_*`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_sh_gpu_dropped(storage: u64, frame: u64, why: u32) {
    shadow((), |s| s.gpu_dropped(storage, frame, why))
}

/// The cache made a new image over guest storage address `storage` in `frame`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_sh_made(storage: u64, frame: u64) {
    shadow((), |s| s.made(storage, frame))
}

/// The views of image `from` went to image `to`, which holds its old storage and is destroyed
/// after `c_fence` (a swap in place).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_sh_move(from: u64, to: u64, c_fence: u64) {
    shadow((), |s| s.move_views(from, to, c_fence))
}

/// Once per texture limit update, whether the switch is on or not. Off: the shadow forgets
/// everything (made again when next on). On: `true` every 30th call, when the cache logs the line.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_sh_tick(on: bool) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let mut g = SHADOW.lock().ok()?;
        if !on {
            *g = None;
            return Some(false);
        }
        Some(g.get_or_insert_with(MemShadow::new).tick(true))
    }))
    .ok()
    .flatten()
    .unwrap_or(false)
}

/// Forgets everything the shadow followed and its counts (the switch was turned off).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_sh_reset() {
    shadow((), |s| *s = MemShadow::new())
}

/// Enables or disables the `dropped` / `dropped_order` diagnostic archive and diagnostic counters
/// in the process lifetime table while keeping `stale` / `gone` stale-view rejection and fence
/// retirement active.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_sh_set_diag(on: bool) {
    shadow((), |s| s.set_diag(on))
}

/// A hole table (`guest::PnHoles`, once `vka_holes.h`'s `vkh_tab`; the functions below answer as
/// the `vkh_*` ones did); the caller keeps its own locks. Free it with `pn_mem_holes_free`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_holes_new() -> *mut PnHoles {
    Box::into_raw(Box::default())
}

/// # Safety
/// `h` is null or from `pn_mem_holes_new` and not freed yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_holes_free(h: *mut PnHoles) {
    if !h.is_null() {
        // SAFETY: made by Box::into_raw in pn_mem_holes_new.
        drop(unsafe { Box::from_raw(h) });
    }
}

/// The number of holes (`vkh_tab.n`); 0 for a null table.
///
/// # Safety
/// `h` is null or a live table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_holes_len(h: *const PnHoles) -> usize {
    // SAFETY: as documented.
    unsafe { h.as_ref() }.map_or(0, |h| h.len())
}

/// The first hole that ends after `a`, or the number of holes (`vkh_find`).
///
/// # Safety
/// `h` is null or a live table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_holes_find(h: *const PnHoles, a: u64) -> usize {
    // SAFETY: as documented.
    unsafe { h.as_ref() }.map_or(0, |h| h.find(a))
}

/// `[lo, hi)` becomes a hole, joined with those it overlaps or touches (`vkh_add`).
///
/// # Safety
/// `h` is null or a live table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_holes_add(h: *mut PnHoles, lo: u64, hi: u64) {
    // SAFETY: as documented.
    if let Some(h) = unsafe { h.as_mut() } {
        guard((), || h.add(lo, hi));
    }
}

/// No address of `[lo, hi)` is a hole any more (`vkh_cut`).
///
/// # Safety
/// `h` is null or a live table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_holes_cut(h: *mut PnHoles, lo: u64, hi: u64) {
    // SAFETY: as documented.
    if let Some(h) = unsafe { h.as_mut() } {
        guard((), || h.cut(lo, hi));
    }
}

/// The holes, sorted and apart (`*n` of them); valid until the table changes.
///
/// # Safety
/// `h` is null or a live table; `n` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_holes_ranges(
    h: *const PnHoles,
    n: *mut usize,
) -> *const PnMemRange {
    // SAFETY: as documented.
    let r = unsafe { h.as_ref() }.map_or(&[][..], |h| h.ranges());
    if let Some(n) = unsafe { n.as_mut() } {
        *n = r.len();
    }
    r.as_ptr()
}

/// The holes in `[lo, hi)`, clipped to it, in order, as an array of their own in `*out` (null when
/// none; free it with `pn_mem_ranges_free`); returns how many.
///
/// # Safety
/// `h` is null or a live table; `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_holes_copy(
    h: *const PnHoles,
    lo: u64,
    hi: u64,
    out: *mut *mut PnMemRange,
) -> usize {
    // SAFETY: as documented.
    let Some(out) = (unsafe { out.as_mut() }) else {
        return 0;
    };
    *out = core::ptr::null_mut();
    let Some(h) = (unsafe { h.as_ref() }) else {
        return 0;
    };
    let mut i = h.find(lo);
    let mut v = Vec::new();
    while let Some(r) = h.next_hole(lo, hi, &mut i) {
        v.push(r);
    }
    let n = v.len();
    if n > 0 {
        *out = Box::into_raw(v.into_boxed_slice()).cast();
    }
    n
}

/// Frees `n` ranges from `pn_mem_holes_copy` (null: nothing).
///
/// # Safety
/// `p` is null or from `pn_mem_holes_copy` with `n` its count, not freed yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_ranges_free(p: *mut PnMemRange, n: usize) {
    if !p.is_null() && n > 0 {
        // SAFETY: made from a boxed slice of n ranges in pn_mem_holes_copy.
        drop(unsafe { Box::from_raw(core::ptr::slice_from_raw_parts_mut(p, n)) });
    }
}

/// Some address of `[lo, hi)` is a hole (`vkh_over`).
///
/// # Safety
/// `h` is null or a live table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_holes_over(h: *const PnHoles, lo: u64, hi: u64) -> bool {
    // SAFETY: as documented.
    unsafe { h.as_ref() }.is_some_and(|h| h.over(lo, hi))
}

/// Every address of `[lo, hi)` is a hole (`vkh_covers`).
///
/// # Safety
/// `h` is null or a live table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_holes_covers(h: *const PnHoles, lo: u64, hi: u64) -> bool {
    // SAFETY: as documented.
    unsafe { h.as_ref() }.is_some_and(|h| h.covers(lo, hi))
}

/// The bytes in holes (`vkh_bytes`).
///
/// # Safety
/// `h` is null or a live table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_holes_bytes(h: *const PnHoles) -> u64 {
    // SAFETY: as documented.
    unsafe { h.as_ref() }.map_or(0, |h| h.bytes())
}

/// The part of the segment `[slo, shi)` that holds `a` and no hole, into `[*plo, *phi)`
/// (`vkh_piece`); false when `a` is in a hole.
///
/// # Safety
/// `h` is null or a live table; `plo` and `phi` are valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_holes_piece(
    h: *const PnHoles,
    slo: u64,
    shi: u64,
    a: u64,
    plo: *mut u64,
    phi: *mut u64,
) -> bool {
    // SAFETY: as documented.
    let piece = match unsafe { h.as_ref() } {
        Some(h) => h.piece(slo, shi, a),
        None => Some(PnMemRange { lo: slo, hi: shi }),
    };
    put_range(piece, plo, phi)
}

/// The next hole in `[lo, hi)`, clipped to it, into `[*hlo, *hhi)` (`vkh_next_hole`): `*i` starts
/// at `pn_mem_holes_find(h, lo)`; false when there is no more.
///
/// # Safety
/// `h` is null or a live table unchanged since `*i` started; `i`, `hlo` and `hhi` are valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_holes_next_hole(
    h: *const PnHoles,
    lo: u64,
    hi: u64,
    i: *mut usize,
    hlo: *mut u64,
    hhi: *mut u64,
) -> bool {
    // SAFETY: as documented.
    let (Some(h), Some(i)) = (unsafe { h.as_ref() }, unsafe { i.as_mut() }) else {
        return false;
    };
    put_range(h.next_hole(lo, hi, i), hlo, hhi)
}

/// The next part of `[slo, shi)` outside every hole, into `[*plo, *phi)` (`vkh_next_piece`): `*at`
/// starts at `slo` and moves past the part; false when there is no more (`*at` is then `shi`).
///
/// # Safety
/// `h` is null or a live table; `at`, `plo` and `phi` are valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_holes_next_piece(
    h: *const PnHoles,
    slo: u64,
    shi: u64,
    at: *mut u64,
    plo: *mut u64,
    phi: *mut u64,
) -> bool {
    let _ = slo; // (as vkh_next_piece, which starts from *at)
    // SAFETY: as documented.
    let Some(at) = (unsafe { at.as_mut() }) else {
        return false;
    };
    let empty = PnHoles::default();
    let h = unsafe { h.as_ref() }.unwrap_or(&empty);
    put_range(h.next_piece(shi, at), plo, phi)
}

/// What a give-back of `[lo, hi)` does to the segment `[slo, shi)` (`vkh_release_plan`):
/// `PN_MEM_HOLE_NONE`, `PN_MEM_HOLE_ADDED` (the part, `[*clo, *chi)`, is a hole now) or
/// `PN_MEM_HOLE_GO` (the segment goes: `part_on` false, or a null table).
///
/// # Safety
/// `h` is null or a live table; `clo` and `chi` are valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_holes_release(
    h: *mut PnHoles,
    slo: u64,
    shi: u64,
    lo: u64,
    hi: u64,
    part_on: bool,
    clo: *mut u64,
    chi: *mut u64,
) -> i32 {
    let part = guest::release_part(slo, shi, lo, hi);
    let _ = put_range(part, clo, chi);
    // SAFETY: as documented.
    let Some(h) = (unsafe { h.as_mut() }) else {
        return if part.is_some() {
            PN_MEM_HOLE_GO
        } else {
            PN_MEM_HOLE_NONE
        };
    };
    guard(PN_MEM_HOLE_GO, || {
        match h.release_plan(slo, shi, lo, hi, part_on) {
            ReleasePlan::None => PN_MEM_HOLE_NONE,
            ReleasePlan::Hole(_) => PN_MEM_HOLE_ADDED,
            ReleasePlan::Go => PN_MEM_HOLE_GO,
        }
    })
}

/// `pn_mem_holes_release`'s answers (`VKH_NONE`, `VKH_HOLE`, `VKH_GO`).
pub const PN_MEM_HOLE_NONE: i32 = 0;
pub const PN_MEM_HOLE_ADDED: i32 = 1;
pub const PN_MEM_HOLE_GO: i32 = 2;

fn put_range(r: Option<PnMemRange>, lo: *mut u64, hi: *mut u64) -> bool {
    let Some(r) = r else {
        return false;
    };
    // SAFETY: the callers' contracts: valid or null pointers.
    if let Some(lo) = unsafe { lo.as_mut() } {
        *lo = r.lo;
    }
    if let Some(hi) = unsafe { hi.as_mut() } {
        *hi = r.hi;
    }
    true
}

static GUEST: RwLock<Option<GuestMap>> = RwLock::new(None);

/// Runs `f` on the guest map, made on first use; `fallback` when it refuses. A panic poisons it:
/// later calls refuse.
fn guest_map_mut<R>(fallback: R, f: impl FnOnce(&mut GuestMap) -> R) -> R {
    catch_unwind(AssertUnwindSafe(|| {
        let mut g = GUEST.write().ok()?;
        Some(f(g.get_or_insert_with(GuestMap::default)))
    }))
    .ok()
    .flatten()
    .unwrap_or(fallback)
}

/// A segment came into the C table (`sg_insert`): guest `[lo, hi)` in buffer `buf` at device
/// address `bda` (0: none), memory `mem`, the host map of its shadow buffer `shadow` (0: none).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_gs_insert(lo: u64, hi: u64, buf: u64, bda: u64, mem: u64, shadow: u64) {
    guest_map_mut((), |g| {
        g.insert(Segment {
            lo,
            hi,
            buf,
            bda,
            mem,
            shadow,
        })
    })
}

/// The C table's `n` segments starting in `[lo, hi)` went (`detach`: one; a join takes several
/// out to put one in). False when the map did not have exactly those, or refuses after a panic:
/// its lookups no longer answer as the table would.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_gs_remove_run(lo: u64, hi: u64, n: u64) -> bool {
    guest_map_mut(false, |g| g.remove_run(lo, hi) as u64 == n)
}

/// Exports sorted, disjoint direct and virtual-pool `[lo, hi) -> bda` chunks from the guest map
/// (walking placed segments directly), writing at most `max` entries into
/// `(out_lo, out_hi, out_bda)` and optional summary metadata into `out_info`.
///
/// # Safety
/// `holes` is null or a live [`PnHoles`] locked by the caller. When `nvr > 0`, `v_lo`, `v_hi`, and
/// `p_lo` must each point to at least `nvr` readable `u64`s. When `max > 0`, `out_lo`, `out_hi`,
/// and `out_bda` must each point to at least `max` writable `u64`s. `out_info` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_gs_export_chunks(
    holes: *const PnHoles,
    v_lo: *const u64,
    v_hi: *const u64,
    p_lo: *const u64,
    nvr: i32,
    out_lo: *mut u64,
    out_hi: *mut u64,
    out_bda: *mut u64,
    max: i32,
    out_info: *mut PnChunksExport,
) -> i32 {
    if max <= 0 || out_lo.is_null() || out_hi.is_null() || out_bda.is_null() {
        if !out_info.is_null() {
            // SAFETY: checked non-null; caller guarantees valid writable pointer.
            unsafe { *out_info = PnChunksExport::default() };
        }
        return 0;
    }
    let cap = max as usize;
    let nv_in = if nvr > 0 && !v_lo.is_null() && !v_hi.is_null() && !p_lo.is_null() {
        nvr as usize
    } else {
        0
    };
    let res = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: as documented.
        let h = unsafe { holes.as_ref() };
        let (vl, vh, pl) = if nv_in > 0 {
            // SAFETY: checked non-null and `nv_in > 0`.
            unsafe {
                (
                    core::slice::from_raw_parts(v_lo, nv_in),
                    core::slice::from_raw_parts(v_hi, nv_in),
                    core::slice::from_raw_parts(p_lo, nv_in),
                )
            }
        } else {
            (&[][..], &[][..], &[][..])
        };
        // SAFETY: checked non-null and `cap > 0`.
        let (olo, ohi, obda) = unsafe {
            (
                core::slice::from_raw_parts_mut(out_lo, cap),
                core::slice::from_raw_parts_mut(out_hi, cap),
                core::slice::from_raw_parts_mut(out_bda, cap),
            )
        };
        let g = GUEST.read().ok()?;
        let Some(map) = g.as_ref() else {
            return Some(PnChunksExport::default());
        };
        Some(map.export_chunks(h, vl, vh, pl, olo, ohi, obda))
    }))
    .ok()
    .flatten()
    .unwrap_or_default();
    if !out_info.is_null() {
        // SAFETY: checked non-null; caller guarantees valid writable pointer.
        unsafe { *out_info = res };
    }
    res.n_out
}

/// A lookup's answer (`pn_mem_gs_lookup`): the part without holes `[lo, hi)` that holds the
/// address, `boff` bytes into its segment's buffer `buf`, its device address `bda` (0: the segment
/// has none), and the segment's `mem` and `shadow`; for an address in no segment, `[lo, hi)` is
/// the gap around it and the rest 0.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnMemGsAnswer {
    pub lo: u64,
    pub hi: u64,
    pub boff: u64,
    pub buf: u64,
    pub bda: u64,
    pub mem: u64,
    pub shadow: u64,
}

/// `pn_mem_gs_lookup`'s answers.
pub const PN_MEM_GS_GAP: u32 = 0;
pub const PN_MEM_GS_PART: u32 = 1;
pub const PN_MEM_GS_HOLE: u32 = 2;

/// Which segment holds guest address `addr`, holes from `holes` (the C table's, read under its lock):
/// `PN_MEM_GS_PART` with the segment and its part in `*answer`, `PN_MEM_GS_GAP` with the gap
/// in `*answer`, or `PN_MEM_GS_HOLE` (also when the map refuses after a panic: nothing to cache).
///
/// # Safety
/// `holes` is null (no holes) or a live table the caller holds the lock of; `answer` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_gs_lookup(
    holes: *const PnHoles,
    addr: u64,
    answer: *mut PnMemGsAnswer,
) -> u32 {
    let empty = PnHoles::default();
    // SAFETY: as documented.
    let h = unsafe { holes.as_ref() }.unwrap_or(&empty);
    let found = catch_unwind(AssertUnwindSafe(|| {
        let g = GUEST.read().ok()?;
        Some(match g.as_ref() {
            Some(m) => m.lookup_found(h, addr),
            None => Found::Gap(PnMemRange {
                lo: 0,
                hi: u64::MAX,
            }),
        })
    }))
    .ok()
    .flatten()
    .unwrap_or(Found::Hole);
    let (k, ans) = match found {
        Found::Part(s, p) => (
            PN_MEM_GS_PART,
            PnMemGsAnswer {
                lo: p.lo,
                hi: p.hi,
                boff: p.lo - s.lo,
                buf: s.buf,
                bda: if s.bda != 0 {
                    s.bda.wrapping_add(p.lo - s.lo)
                } else {
                    0
                },
                mem: s.mem,
                shadow: s.shadow,
            },
        ),
        Found::Gap(r) => (
            PN_MEM_GS_GAP,
            PnMemGsAnswer {
                lo: r.lo,
                hi: r.hi,
                ..Default::default()
            },
        ),
        Found::Hole => (PN_MEM_GS_HOLE, PnMemGsAnswer::default()),
    };
    // SAFETY: as documented.
    if let Some(o) = unsafe { answer.as_mut() } {
        *o = ans;
    }
    k
}

// ---------- windows over a virtual pool (vwin.rs; vka_mem.c vka_vwin_run) ----------

static VW: Mutex<Option<Windows>> = Mutex::new(None);
static VW_DIRTY_COUNT: AtomicU32 = AtomicU32::new(0);
static VW_GATHERED_COUNT: AtomicU32 = AtomicU32::new(0);

/// Runs `f` on the window table, made on first use; `fallback` when it refuses after a panic.
fn vw<R>(fallback: R, f: impl FnOnce(&mut Windows) -> R) -> R {
    catch_unwind(AssertUnwindSafe(|| {
        let mut g = VW.lock().ok()?;
        let t = g.get_or_insert_with(Windows::default);
        let r = f(t);
        VW_DIRTY_COUNT.store(t.dirty_count(), Ordering::Release);
        VW_GATHERED_COUNT.store(t.gathered_count(), Ordering::Release);
        Some(r)
    }))
    .ok()
    .flatten()
    .unwrap_or(fallback)
}

/// `text` into `buf` (NUL-terminated, cut to `cap`).
///
/// # Safety
/// `buf` is null or holds `cap` bytes.
unsafe fn put_text(text: &str, buf: *mut c_char, cap: usize) {
    if !buf.is_null() && cap > 0 {
        let mut n = text.len().min(cap - 1);
        while n > 0 && !text.is_char_boundary(n) {
            n -= 1;
        }
        // SAFETY: `buf` holds `cap` > n bytes.
        unsafe {
            core::ptr::copy_nonoverlapping(text.as_ptr(), buf.cast::<u8>(), n);
            *buf.add(n) = 0;
        }
    }
}

/// A window: guest `[lo, hi)`, its buffer, whether it is a mirror, its piece count, and RW state.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVwInfo {
    pub lo: u64,
    pub hi: u64,
    pub buf: u64,
    pub mirror: bool,
    pub rw_active: bool,
    pub gathered: bool,
    pub dirty: bool,
    pub pieces: u32,
}

/// The window that holds `[addr, addr + len)` whole, or -1.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vw_find(addr: u64, len: u64) -> i32 {
    vw(-1, |t| t.find(addr, len).map_or(-1, |i| i as i32))
}

/// Decides whether a mirror window may be created or used for the current lookup.
/// A null `inp` returns a disabled plan.
///
/// # Safety
/// `inp` is null or a valid pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_vw_decide_mirror(inp: *const PnVwAutoIn) -> PnVwMirrorPlan {
    // SAFETY: caller passes null or a valid pointer.
    let Some(i) = (unsafe { inp.as_ref() }) else {
        return PnVwMirrorPlan::default();
    };
    guard(PnVwMirrorPlan::default(), || vwin::decide_mirror(i))
}

/// May a window of `kind` (`PN_MEM_VW_SPARSE`, `PN_MEM_VW_MIRROR`) over `[lo, hi)` be made under
/// aggregate mirror cap `cap_bytes`? When not, why into `why`.
///
/// # Safety
/// `why` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_vw_admit_cap(
    lo: u64,
    hi: u64,
    kind: u32,
    cap_bytes: u64,
    why: *mut c_char,
    cap: usize,
) -> bool {
    let r = vw(
        Some("the window table stopped after a panic".to_owned()),
        |t| {
            t.admit_with_cap(lo, hi, kind, cap_bytes)
                .err()
                .map(|e| e.text(&Window::default(), &[]))
        },
    );
    if let Some(text) = &r {
        // SAFETY: as documented.
        unsafe { put_text(text, why, cap) };
    }
    r.is_none()
}

/// Checks only the aggregate mirror byte cap (skipping `PN_MEM_VW_MAX`) for in-place demotion of
/// an existing sparse window slot. When refused, writes the reason into `why`.
///
/// # Safety
/// `why` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_vw_admit_mirror_cap(
    lo: u64,
    hi: u64,
    cap_bytes: u64,
    why: *mut c_char,
    cap: usize,
) -> bool {
    let r = vw(
        Some("the window table stopped after a panic".to_owned()),
        |t| {
            t.admit_mirror_cap(lo, hi, cap_bytes)
                .err()
                .map(|e| e.text(&Window::default(), &[]))
        },
    );
    if let Some(text) = &r {
        // SAFETY: as documented.
        unsafe { put_text(text, why, cap) };
    }
    r.is_none()
}

/// May a window of `kind` (`PN_MEM_VW_SPARSE`, `PN_MEM_VW_MIRROR`) over `[lo, hi)` be made? When
/// not, why into `why`.
///
/// # Safety
/// `why` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_vw_admit(
    lo: u64,
    hi: u64,
    kind: u32,
    why: *mut c_char,
    cap: usize,
) -> bool {
    // SAFETY: as documented.
    unsafe { pn_mem_vw_admit_cap(lo, hi, kind, vwin::PN_MEM_VW_MIRROR_CAP, why, cap) }
}

/// Converts failed sparse window `w` in place to a mirror holding `mirror_buf`.
/// Returns the old sparse buffer handle for deferred destruction, or `0` if invalid or already a mirror.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vw_demote_to_mirror(w: i32, mirror_buf: u64) -> u64 {
    vw(None, |t| {
        let i = usize::try_from(w).ok()?;
        t.demote_to_mirror(i, mirror_buf)
    })
    .unwrap_or(0)
}

/// The C side made window `[lo, hi)` of `kind` with buffer `buf`; its index (-1: the table
/// refuses after a panic).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vw_add(lo: u64, hi: u64, kind: u32, buf: u64) -> i32 {
    vw(-1, |t| t.add(lo, hi, kind, buf) as i32)
}

/// Window `w` into `*out`; false when there is none.
///
/// # Safety
/// `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_vw_window(w: i32, out: *mut PnVwInfo) -> bool {
    let info = vw(None, |t| {
        let x = t.wins.get(usize::try_from(w).ok()?)?;
        Some(PnVwInfo {
            lo: x.lo,
            hi: x.hi,
            buf: x.buf,
            mirror: x.mirror,
            rw_active: x.rw_active,
            gathered: x.gathered,
            dirty: x.dirty,
            pieces: x.pieces.len() as u32,
        })
    });
    // SAFETY: as documented.
    match (info, unsafe { out.as_mut() }) {
        (Some(i), Some(o)) => {
            *o = i;
            true
        }
        (Some(_), None) => true,
        _ => false,
    }
}

/// Whether window `w` must look its pieces up again at segment and virtual-pool generations
/// `gen_seg`, `gen_sparse` (`vka_gmem_gen`); when it must, the pieces given next
/// (`pn_mem_vw_piece`) are its new ones.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vw_stale(w: i32, gen_seg: u64, gen_sparse: u64) -> bool {
    vw(true, |t| {
        usize::try_from(w)
            .ok()
            .filter(|&i| i < t.wins.len())
            .is_none_or(|i| t.stale(i, (gen_seg, gen_sparse)))
    })
}

/// A piece of physical memory found behind the window being looked up, in virtual order
/// (`PnVwPiece`'s fields).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vw_piece(v: u64, n: u64, mem: u64, moff: u64, msize: u64, buf: u64) {
    vw((), |t| {
        t.piece(PnVwPiece {
            v,
            n,
            mem,
            moff,
            msize,
            buf,
        })
    })
}

/// Same as `pn_mem_vw_piece`, plus the piece's guest physical start address `phys_addr` for
/// shadow write-back notifications during RW mirror scatter.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vw_piece_phys(
    v: u64,
    n: u64,
    mem: u64,
    moff: u64,
    msize: u64,
    buf: u64,
    phys_addr: u64,
) {
    vw((), |t| {
        t.piece_phys(
            PnVwPiece {
                v,
                n,
                mem,
                moff,
                msize,
                buf,
            },
            phys_addr,
        )
    })
}

/// The pieces given since `pn_mem_vw_stale` become window `w`'s: the number of sparse binds to
/// queue (`pn_mem_vw_bind`; 0 for a mirror), `-2` on a sparse granule alignment refusal, or `-1`
/// on any other refusal (why into `why`; the window keeps what it had).
///
/// # Safety
/// `why` is null or holds `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_vw_commit(
    w: i32,
    gen_seg: u64,
    gen_sparse: u64,
    why: *mut c_char,
    cap: usize,
) -> i32 {
    let r = vw(
        Err((-1, "the window table stopped after a panic".to_owned())),
        |t| {
            let i = usize::try_from(w)
                .ok()
                .filter(|&i| i < t.wins.len())
                .ok_or((-1, "no such window".to_owned()))?;
            match t.commit(i, (gen_seg, gen_sparse)) {
                Ok(()) => Ok(t.binds.len() as i32),
                Err(e) => {
                    let code = if matches!(e, Refusal::Granule(_)) {
                        -2
                    } else {
                        -1
                    };
                    Err((code, e.text(&t.wins[i], &t.staged)))
                }
            }
        },
    );
    r.unwrap_or_else(|(code, text)| {
        // SAFETY: as documented.
        unsafe { put_text(&text, why, cap) };
        code
    })
}

/// The `k`th sparse bind of the last commit into `*out`; false past the last.
///
/// # Safety
/// `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_vw_bind(k: u32, out: *mut PnVwBind) -> bool {
    let b = vw(None, |t| t.binds.get(k as usize).copied());
    // SAFETY: as documented.
    if let (Some(b), Some(o)) = (b, unsafe { out.as_mut() }) {
        *o = b;
    }
    b.is_some()
}

/// The copies mirror `w` needs in upload batch `batch` (`pn_mem_vw_copy`): 0 when it already
/// copied there (or it is a sparse window).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vw_copies(w: i32, batch: u64) -> u32 {
    vw(0, |t| {
        usize::try_from(w)
            .ok()
            .filter(|&i| i < t.wins.len())
            .map_or(0, |i| t.plan_copies(i, batch) as u32)
    })
}

/// Mirror `w`'s copies of `pn_mem_vw_copies(w, batch)` were recorded into upload batch `batch`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vw_copied(w: i32, batch: u64) {
    vw((), |t| {
        if let Some(i) = usize::try_from(w).ok().filter(|&i| i < t.wins.len()) {
            t.copied(i, batch)
        }
    })
}

/// The `k`th copy of the last `pn_mem_vw_copies` or `pn_mem_vw_plan_gather` into `*out`;
/// false past the last.
///
/// # Safety
/// `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_vw_copy(k: u32, out: *mut PnVwCopy) -> bool {
    let c = vw(None, |t| t.copies.get(k as usize).copied());
    // SAFETY: as documented.
    if let (Some(c), Some(o)) = (c, unsafe { out.as_mut() }) {
        *o = c;
    }
    c.is_some()
}

/// Per-window byte cap for RW mirror windows at `tier`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vw_rw_win_cap(tier: PnRamTier) -> u64 {
    vwin::rw_window_cap_for_tier(tier)
}

/// Lock-free check for whether any RW mirror window currently has pending dirty writes.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vw_any_dirty() -> bool {
    VW_DIRTY_COUNT.load(Ordering::Acquire) > 0
}

/// Whether mirror window `w` needs an in-command-buffer gather before its next GPU use.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vw_need_gather(w: i32, is_rw: bool) -> bool {
    vw(false, |t| {
        usize::try_from(w)
            .ok()
            .is_some_and(|i| t.need_gather(i, is_rw))
    })
}

/// Plans an in-command-buffer gather for mirror window `w` into the shared copy list
/// (`pn_mem_vw_copy`); returns the number of copy/zero-fill operations.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vw_plan_gather(w: i32) -> u32 {
    vw(0, |t| {
        usize::try_from(w)
            .ok()
            .filter(|&i| i < t.wins.len())
            .map_or(0, |i| t.plan_gather(i) as u32)
    })
}

/// Marks mirror window `w` as gathered in the current command buffer.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vw_mark_gathered(w: i32) {
    vw((), |t| {
        if let Some(i) = usize::try_from(w).ok().filter(|&i| i < t.wins.len()) {
            t.mark_gathered(i);
        }
    })
}

/// Marks mirror window `w` as RW-active and unions `[addr, addr + len)` into its dirty range.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vw_mark_dirty(w: i32, addr: u64, len: u64) {
    vw((), |t| {
        if let Some(i) = usize::try_from(w).ok().filter(|&i| i < t.wins.len()) {
            t.mark_dirty(i, addr, len);
        }
    })
}

/// Plans scatter copies for all dirty mirror windows, clearing their dirty flags.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vw_plan_scatter_all() -> u32 {
    vw(0, |t| t.plan_scatter_all() as u32)
}

/// Writes the `k`th scatter copy from the last `pn_mem_vw_plan_scatter_all` into `*out`.
///
/// # Safety
/// `out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_vw_scatter(k: u32, out: *mut PnVwScatter) -> bool {
    let s = vw(None, |t| t.scatters.get(k as usize).copied());
    // SAFETY: as documented.
    if let (Some(s), Some(o)) = (s, unsafe { out.as_mut() }) {
        *o = s;
    }
    s.is_some()
}

/// Returns the source mirror buffer handle for the `k`th scatter copy from the last
/// `pn_mem_vw_plan_scatter_all`, or `0` past the last.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vw_scatter_src(k: u32) -> u64 {
    vw(0, |t| t.scatter_srcs.get(k as usize).copied().unwrap_or(0))
}

/// Invalidates the gathered state on all mirror windows (lock-free no-op when none are gathered).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vw_invalidate_gathered() {
    if VW_GATHERED_COUNT.load(Ordering::Acquire) == 0 {
        return;
    }
    vw((), Windows::invalidate_gathered);
}

// ---------- deferred pool materialization and gmem_active policy (pool_policy.rs) ----------

/// Classifies total device RAM in MiB into a [`PnRamTier`]. Unknown (`0`) returns `Mid`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pool_ram_tier(mem_total_mb: u64) -> PnRamTier {
    pool_policy::classify_ram_tier(mem_total_mb)
}

/// Returns true when the RAM tier requires zero-slack allocations (`LowMem`, `< 6 GiB`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pool_zero_slack(tier: PnRamTier) -> bool {
    pool_policy::zero_slack(tier)
}

/// Aligns `requested` to `align` using zero-slack sizing under `LowMem` (saturating arithmetic).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pool_alloc_size(requested: u64, align: u64, tier: PnRamTier) -> u64 {
    pool_policy::allocation_size_with_slack(requested, align, tier)
}

/// Effective minimum pool size in bytes before placing by parts (`16 MiB` granules).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pool_part_min(cfg_mb: u32, env_explicit: bool, tier: PnRamTier) -> u64 {
    pool_policy::effective_part_min_bytes(cfg_mb, env_explicit, tier)
}

/// Minimum cap in MiB for memory pool joins while memory is under pressure.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_join_floor_mb(tier: PnRamTier) -> u64 {
    pool_policy::low_mem_join_floor_mb(tier)
}

/// Effective Unreal `r.Streaming.PoolSize` target in MiB scaled for device RAM.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_ue_texture_pool_mb(
    configured_mb: u32,
    env_explicit: bool,
    total_ram_mb: u64,
) -> u32 {
    pool_policy::effective_ue_texture_pool_mb(configured_mb, env_explicit, total_ram_mb)
}

/// Returns whether any shader has bound `gmem_map` in this session.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pool_gmem_active() -> bool {
    pool_policy::gmem_active()
}

/// Sets the process-global `gmem_active` latch and returns the previous value.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pool_set_gmem_active(active: bool) -> bool {
    pool_policy::set_gmem_active(active)
}

/// Marks `gmem_active` true; returns true only on the first `false -> true` transition.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pool_mark_gmem_active() -> bool {
    pool_policy::mark_gmem_active()
}

/// Decides pool handling at initialization time. A null `cfg` returns a safe deferred plan.
///
/// # Safety
/// `cfg` is null or a valid pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_pool_decide_init(
    kind: PnPoolKind,
    size: u64,
    cfg: *const PnPoolPolicyCfg,
) -> PnPoolPlan {
    // SAFETY: the caller passes null or a valid pointer.
    let Some(c) = (unsafe { cfg.as_ref() }) else {
        return PnPoolPlan::default();
    };
    guard(PnPoolPlan::default(), || {
        pool_policy::decide_init(kind, size, c)
    })
}

/// Decides pool handling at GPU lookup/residency time. A null `cfg` returns a safe deferred plan.
///
/// # Safety
/// `cfg` is null or a valid pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_pool_decide_lookup(
    kind: PnPoolKind,
    state: PnPoolState,
    size: u64,
    is_gmem_bind: bool,
    is_tex_upload_only: bool,
    cfg: *const PnPoolPolicyCfg,
) -> PnPoolPlan {
    // SAFETY: the caller passes null or a valid pointer.
    let Some(c) = (unsafe { cfg.as_ref() }) else {
        return PnPoolPlan::default();
    };
    guard(PnPoolPlan::default(), || {
        pool_policy::decide_lookup(kind, state, size, is_gmem_bind, is_tex_upload_only, c)
    })
}

/// Returns true when a pool in `state` can begin finalization immediately without waiting.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pool_can_finalize(state: PnPoolState) -> bool {
    pool_policy::can_finalize_now(state)
}

/// Returns the state transition when finalization is requested for a pool in `state`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_pool_on_finalize(state: PnPoolState) -> PnPoolState {
    pool_policy::next_on_finalize(state)
}

// ---------- Tier-1 leaf-locked buffer bounds table (bounds.rs) ----------

static BOUNDS: RwLock<Option<BoundsTable>> = RwLock::new(None);

/// Runs `f` on the global bounds table under a write lock (strict leaf lock: no callbacks).
fn bounds_mut<R>(fallback: R, f: impl FnOnce(&mut BoundsTable) -> R) -> R {
    catch_unwind(AssertUnwindSafe(|| {
        let mut g = BOUNDS.write().ok()?;
        Some(f(g.get_or_insert_with(BoundsTable::default)))
    }))
    .ok()
    .flatten()
    .unwrap_or(fallback)
}

/// Inserts or replaces the declared buffer bounds for `handle` covering `[addr, addr + len)`.
/// Strict leaf lock: never acquires host or Vulkan locks.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_bounds_insert(
    handle: u64,
    addr: u64,
    len: u64,
    pool_base: u64,
    generation: u64,
) -> bool {
    bounds_mut(false, |t| {
        t.insert(handle, addr, len, pool_base, generation)
    })
}

/// Removes the buffer bounds recorded for `handle`. Returns true if an entry existed.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_bounds_remove(handle: u64) -> bool {
    bounds_mut(false, |t| t.remove(handle))
}

/// Removes all buffer bounds overlapping `[lo, hi)`. Returns how many were removed.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_bounds_remove_range(lo: u64, hi: u64) -> usize {
    bounds_mut(0, |t| t.remove_range(lo, hi))
}

/// Narrows an address lookup (`max_len == 0` means unknown length) to the tightest live buffer
/// whose generation is at least `min_gen`. Writes the match into `*out` when non-null.
///
/// # Safety
/// `out` is null or a valid writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_bounds_narrow(
    addr: u64,
    max_len: u64,
    min_gen: u64,
    out: *mut PnBoundHit,
) -> bool {
    let hit = catch_unwind(AssertUnwindSafe(|| {
        let g = BOUNDS.read().ok()?;
        g.as_ref()
            .and_then(|t| t.narrow_lookup(addr, max_len, min_gen))
    }))
    .ok()
    .flatten();
    // SAFETY: the caller passes null or a valid writable pointer.
    if let (Some(h), Some(o)) = (hit, unsafe { out.as_mut() }) {
        *o = h;
    }
    hit.is_some()
}

/// Clears all entries from the buffer bounds table.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_bounds_clear() {
    bounds_mut((), |t| t.clear())
}

/// Current number of live entries in the buffer bounds table.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_bounds_len() -> usize {
    catch_unwind(AssertUnwindSafe(|| {
        let g = BOUNDS.read().ok()?;
        Some(g.as_ref().map_or(0, BoundsTable::len))
    }))
    .ok()
    .flatten()
    .unwrap_or(0)
}

/// Total number of entries evicted due to capacity pressure.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_bounds_evictions() -> u64 {
    catch_unwind(AssertUnwindSafe(|| {
        let g = BOUNDS.read().ok()?;
        Some(g.as_ref().map_or(0, BoundsTable::evictions))
    }))
    .ok()
    .flatten()
    .unwrap_or(0)
}

/// Returns true when a pool should be chunked against `max_alloc` or `big_min`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_bounds_should_chunk(pool_size: u64, max_alloc: u64, big_min: u64) -> bool {
    bounds::should_chunk_pool(pool_size, max_alloc, big_min)
}

// ---------- sparse .bss file-backing and aged hole-punch policy (bss_fileback.rs) ----------

static BSS_SWEEP: Mutex<Option<HolePunchSweep>> = Mutex::new(None);

fn bss_sweep_mut<R>(fallback: R, f: impl FnOnce(&mut HolePunchSweep) -> R) -> R {
    catch_unwind(AssertUnwindSafe(|| {
        let mut g = BSS_SWEEP.lock().ok()?;
        Some(f(g.get_or_insert_with(HolePunchSweep::default)))
    }))
    .ok()
    .flatten()
    .unwrap_or(fallback)
}

/// Evaluates whether a sparse module `.bss` region should use an unlinked flash file backing.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_bss_eval(
    size_bytes: u64,
    mem_total_mb: u64,
    free_disk_bytes: u64,
    dirty_est_bytes: u64,
) -> PnBssDecision {
    bss_fileback::evaluate_bss_fileback(size_bytes, mem_total_mb, free_disk_bytes, dirty_est_bytes)
}

/// Returns true when a sparse module `.bss` region should use an unlinked flash file backing.
/// Fails closed when flash free space is unknown (`0`) or below headroom + safety reserve.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_bss_should_fileback(
    size_bytes: u64,
    mem_total_mb: u64,
    free_disk_bytes: u64,
    dirty_est_bytes: u64,
) -> bool {
    bss_fileback::should_fileback_bss(size_bytes, mem_total_mb, free_disk_bytes, dirty_est_bytes)
}

/// Records an unmapped backing-file range `[off, off + len)` for aged hole-punching.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_bss_record_unmap(off: u64, len: u64, now_ms: u64) -> bool {
    bss_sweep_mut(false, |s| s.record_unmap(off, len, now_ms))
}

/// Cancels (removes, trims, or splits) any pending hole overlapping `[off, off + len)`.
/// Returns the number of bytes cancelled.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_bss_cancel_remap(off: u64, len: u64) -> u64 {
    bss_sweep_mut(0, |s| s.cancel_remap(off, len))
}

/// Drains up to `out_cap` aged pending hole-punch ranges at `now_ms` into `out`.
/// Returns how many ranges were written. Safe when `out` is null or `out_cap == 0`.
///
/// # Safety
/// `out` is null or points to at least `out_cap` writable [`PnPunchRange`] slots.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_bss_drain_aged(
    now_ms: u64,
    out: *mut PnPunchRange,
    out_cap: usize,
) -> usize {
    if out.is_null() || out_cap == 0 {
        return 0;
    }
    bss_sweep_mut(0, |s| {
        let mut drained = Vec::new();
        let n = s.drain_aged(now_ms, &mut drained);
        if n > out_cap {
            // Put overflow entries back with an immediate-eligible timestamp so none are lost.
            for extra in drained.drain(out_cap..) {
                let _ = s.record_unmap(extra.off, extra.len, now_ms.wrapping_sub(s.age_ms()));
            }
        }
        let k = drained.len().min(out_cap);
        if k > 0 {
            // SAFETY: caller guarantees `out` has room for `out_cap >= k` elements.
            unsafe { core::slice::from_raw_parts_mut(out, k) }.copy_from_slice(&drained[..k]);
        }
        k
    })
}

/// Total bytes across all pending hole-punch ranges.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_bss_pending_bytes() -> u64 {
    bss_sweep_mut(0, |s| s.pending_bytes())
}

/// Updates the idle age threshold (in milliseconds) before pending holes are punched.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_bss_set_age_ms(age_ms: u64) {
    bss_sweep_mut((), |s| s.set_age_ms(age_ms))
}

// ---------- 3-level gmem_map radix page table (gmem_radix.rs) ----------

/// Opaque handle behind `PnGmemRadix *`.
pub struct PnGmemRadix(RwLock<GmemRadix>);

fn radix_read<R>(r: *const PnGmemRadix, fallback: R, f: impl FnOnce(&GmemRadix) -> R) -> R {
    // SAFETY: callers pass null or a live handle created by `pn_mem_radix_new`.
    let Some(table) = (unsafe { r.as_ref() }) else {
        return fallback;
    };
    catch_unwind(AssertUnwindSafe(|| {
        let g = table.0.read().ok()?;
        Some(f(&g))
    }))
    .ok()
    .flatten()
    .unwrap_or(fallback)
}

fn radix_write<R>(r: *mut PnGmemRadix, fallback: R, f: impl FnOnce(&mut GmemRadix) -> R) -> R {
    // SAFETY: callers pass null or a live handle created by `pn_mem_radix_new`.
    let Some(table) = (unsafe { r.as_ref() }) else {
        return fallback;
    };
    catch_unwind(AssertUnwindSafe(|| {
        let mut g = table.0.write().ok()?;
        Some(f(&mut g))
    }))
    .ok()
    .flatten()
    .unwrap_or(fallback)
}

/// Allocates a new 3-level (`9+9+9`) radix page table with fallback address `sink_addr`.
/// Free it with `pn_mem_radix_free`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_radix_new(sink_addr: u64) -> *mut PnGmemRadix {
    guard(core::ptr::null_mut(), || {
        Box::into_raw(Box::new(PnGmemRadix(RwLock::new(GmemRadix::new(
            sink_addr,
        )))))
    })
}

/// Frees a radix page table created by `pn_mem_radix_new`. Safe on null.
///
/// # Safety
/// `r` is null or from `pn_mem_radix_new`, and not used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_radix_free(r: *mut PnGmemRadix) {
    if !r.is_null() {
        // SAFETY: created by `Box::into_raw` in `pn_mem_radix_new`, freed once.
        drop(unsafe { Box::from_raw(r) });
    }
}

/// Returns the configured sink address, or `0` for a null handle.
///
/// # Safety
/// `r` is null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_radix_sink(r: *const PnGmemRadix) -> u64 {
    radix_read(r, 0, GmemRadix::sink_addr)
}

/// Updates the sink address returned by `*_or_sink` lookups. No-op on null.
///
/// # Safety
/// `r` is null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_radix_set_sink(r: *mut PnGmemRadix, sink_addr: u64) {
    radix_write(r, (), |t| t.set_sink_addr(sink_addr))
}

/// Maps page-aligned `[guest_lo, guest_hi)` linearly starting at `bda_base`.
/// Returns `false` on null handle or malformed/out-of-range arguments.
///
/// # Safety
/// `r` is null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_radix_map(
    r: *mut PnGmemRadix,
    guest_lo: u64,
    guest_hi: u64,
    bda_base: u64,
) -> bool {
    radix_write(r, false, |t| t.map_range(guest_lo, guest_hi, bda_base))
}

/// Unmaps page-aligned `[guest_lo, guest_hi)` and prunes empty tables.
/// Returns the count of pages removed (`0` on null or malformed input).
///
/// # Safety
/// `r` is null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_radix_unmap(
    r: *mut PnGmemRadix,
    guest_lo: u64,
    guest_hi: u64,
) -> u64 {
    radix_write(r, 0, |t| t.unmap_range(guest_lo, guest_hi))
}

/// Page-aligned guest-to-BDA lookup; writes the BDA to `*out_bda` when non-null and mapped.
/// Returns `false` on null handle, unmapped, misaligned, or out-of-range addresses.
///
/// # Safety
/// `r` is null or a live handle; `out_bda` is null or valid writable storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_radix_lookup(
    r: *const PnGmemRadix,
    guest_addr: u64,
    out_bda: *mut u64,
) -> bool {
    let hit = radix_read(r, None, |t| t.lookup(guest_addr));
    // SAFETY: caller passes null or a valid writable pointer.
    if let (Some(bda), Some(o)) = (hit, unsafe { out_bda.as_mut() }) {
        *o = bda;
    }
    hit.is_some()
}

/// Page-aligned lookup returning the configured sink address on miss or invalid input (`0` on null handle).
///
/// # Safety
/// `r` is null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_radix_lookup_or_sink(
    r: *const PnGmemRadix,
    guest_addr: u64,
) -> u64 {
    radix_read(r, 0, |t| t.lookup_or_sink(guest_addr))
}

/// Byte-granular guest-to-BDA lookup; writes the BDA to `*out_bda` when non-null and mapped.
///
/// # Safety
/// `r` is null or a live handle; `out_bda` is null or valid writable storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_radix_lookup_byte(
    r: *const PnGmemRadix,
    guest_addr: u64,
    out_bda: *mut u64,
) -> bool {
    let hit = radix_read(r, None, |t| t.lookup_byte(guest_addr));
    // SAFETY: caller passes null or a valid writable pointer.
    if let (Some(bda), Some(o)) = (hit, unsafe { out_bda.as_mut() }) {
        *o = bda;
    }
    hit.is_some()
}

/// Byte-granular lookup returning the configured sink address on miss or invalid input (`0` on null handle).
///
/// # Safety
/// `r` is null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_radix_lookup_byte_or_sink(
    r: *const PnGmemRadix,
    guest_addr: u64,
) -> u64 {
    radix_read(r, 0, |t| t.lookup_byte_or_sink(guest_addr))
}

/// Exports sorted contiguous mapped runs into `out` (up to `out_cap` slots).
/// Writes the total run count into `*total_out` when non-null; returns the number of runs written.
/// Passing `out == NULL` or `out_cap == 0` queries the total count without copying.
///
/// # Safety
/// `r` is null or a live handle; `out` is null or holds `out_cap` slots; `total_out` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_radix_export_runs(
    r: *const PnGmemRadix,
    out: *mut PnRadixRun,
    out_cap: usize,
    total_out: *mut usize,
) -> usize {
    // SAFETY: caller passes null or valid writable pointer.
    if let Some(tot) = unsafe { total_out.as_mut() } {
        *tot = 0;
    }
    radix_read(r, 0, |t| {
        let mut runs = Vec::new();
        let total = t.export_flat_runs(&mut runs);
        // SAFETY: caller passes null or valid writable pointer.
        if let Some(tot) = unsafe { total_out.as_mut() } {
            *tot = total;
        }
        if out.is_null() || out_cap == 0 {
            return 0;
        }
        let k = total.min(out_cap);
        if k > 0 {
            // SAFETY: caller guarantees `out` has room for `out_cap >= k` elements.
            unsafe { core::slice::from_raw_parts_mut(out, k) }.copy_from_slice(&runs[..k]);
        }
        k
    })
}

/// Writes radix occupancy and memory counters into `*out`. Returns `false` on null handle or `out`.
///
/// # Safety
/// `r` is null or a live handle; `out` is null or valid writable storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_radix_stats(r: *const PnGmemRadix, out: *mut PnRadixStats) -> bool {
    // SAFETY: caller passes null or a valid writable pointer.
    let Some(o) = (unsafe { out.as_mut() }) else {
        return false;
    };
    let st = radix_read(r, None, |t| Some(t.stats()));
    if let Some(s) = st {
        *o = s;
        true
    } else {
        false
    }
}

/// Clears all mappings and frees every allocated mid and leaf table. No-op on null.
///
/// # Safety
/// `r` is null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_radix_clear(r: *mut PnGmemRadix) {
    radix_write(r, (), GmemRadix::clear)
}

// ---------- guest-memory range coalescing and alias flush skip (gml_coalesce.rs) ----------

/// Sorts, deduplicates, and coalesces `n` intervals from `input` into `out` (up to `out_cap`).
/// A null `cfg` uses [`PnGmlCoalesceCfg::default`]. Writes the total coalesced count into
/// `*total_out` when non-null; passing `out == NULL` or `out_cap == 0` queries the total without
/// copying. Returns the number of ranges written (`0` on null `input` or panic).
///
/// # Safety
/// `input` holds `n` ranges (or is null when `n == 0`); `cfg` and `total_out` are null or valid;
/// `out` holds `out_cap` slots (or is null when `out_cap == 0`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_gml_coalesce(
    input: *const PnGmlRange,
    n: usize,
    cfg: *const PnGmlCoalesceCfg,
    out: *mut PnGmlRange,
    out_cap: usize,
    total_out: *mut usize,
) -> usize {
    // SAFETY: caller passes null or valid writable pointer.
    if let Some(tot) = unsafe { total_out.as_mut() } {
        *tot = 0;
    }
    if n == 0 || input.is_null() {
        return 0;
    }
    guard(0, || {
        // SAFETY: `input` is non-null and holds `n` valid `PnGmlRange` values.
        let ranges = unsafe { core::slice::from_raw_parts(input, n) };
        // SAFETY: `cfg` is null or a valid pointer.
        let cfg_val = unsafe { cfg.as_ref() }.copied().unwrap_or_default();
        let mut merged = Vec::new();
        let total = gml_coalesce::coalesce_ranges(ranges, &cfg_val, &mut merged);
        // SAFETY: caller passes null or valid writable pointer.
        if let Some(tot) = unsafe { total_out.as_mut() } {
            *tot = total;
        }
        if out.is_null() || out_cap == 0 {
            return 0;
        }
        let k = total.min(out_cap);
        if k > 0 {
            // SAFETY: caller guarantees `out` has room for `out_cap >= k` elements.
            unsafe { core::slice::from_raw_parts_mut(out, k) }.copy_from_slice(&merged[..k]);
        }
        k
    })
}

/// Saturating total byte count across `n` intervals in `ranges` (`0` on null or `n == 0`).
///
/// # Safety
/// `ranges` holds `n` values (or is null when `n == 0`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_gml_total_bytes(ranges: *const PnGmlRange, n: usize) -> u64 {
    if n == 0 || ranges.is_null() {
        return 0;
    }
    guard(0, || {
        // SAFETY: `ranges` is non-null and holds `n` values.
        let slice = unsafe { core::slice::from_raw_parts(ranges, n) };
        gml_coalesce::total_bytes(slice)
    })
}

/// Returns true when `strategy` backs guest memory coherently and supports alias flush skipping.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_gml_strategy_supports_flush_skip(strategy: PnMemChoice) -> bool {
    gml_coalesce::strategy_supports_alias_flush_skip(strategy)
}

/// Decides whether an alias flush can be skipped safely (`Flush` on null input or panic).
///
/// # Safety
/// `input` is null or a valid pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_gml_decide_alias_flush(
    input: *const PnAliasFlushIn,
) -> PnFlushDecision {
    // SAFETY: caller passes null or a valid pointer.
    let Some(inp) = (unsafe { input.as_ref() }) else {
        return PnFlushDecision::Flush;
    };
    guard(PnFlushDecision::Flush, || {
        gml_coalesce::decide_alias_flush(inp)
    })
}

// ---------- deferred texture-pool address coalescing (tex_defer.rs) ----------

static TEX_DEFER: Mutex<Option<TexDefer>> = Mutex::new(None);
static TEX_DEFER_ANY: AtomicBool = AtomicBool::new(false);

fn tex_defer_mut<R>(fallback: R, f: impl FnOnce(&mut TexDefer) -> R) -> R {
    catch_unwind(AssertUnwindSafe(|| {
        let mut g = TEX_DEFER.lock().ok()?;
        let q = g.get_or_insert_with(TexDefer::new);
        let r = f(q);
        TEX_DEFER_ANY.store(!q.is_empty(), Ordering::Release);
        Some(r)
    }))
    .ok()
    .flatten()
    .unwrap_or(fallback)
}

/// Inserts `[lo, hi)` into the deferred texture-pool interval set, coalescing overlaps and
/// touching neighbors. Returns `false` on capacity overflow (or lock failure).
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_tex_defer_push(lo: u64, hi: u64) -> bool {
    tex_defer_mut(false, |q| q.push(lo, hi))
}

/// Lock-free hint indicating whether any deferred texture-pool ranges may be queued.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_tex_defer_any() -> bool {
    TEX_DEFER_ANY.load(Ordering::Acquire)
}

/// Drains up to `out_cap` queued deferred texture-pool ranges into `out`.
/// Returns how many ranges were written (`0` when empty or on null `out` / zero `out_cap`).
///
/// # Safety
/// `out` is null or points to at least `out_cap` writable [`PnTexDeferRange`] slots.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_tex_defer_drain(
    out: *mut PnTexDeferRange,
    out_cap: usize,
) -> usize {
    if out.is_null() || out_cap == 0 {
        return 0;
    }
    tex_defer_mut(0, |q| {
        // SAFETY: caller guarantees `out` has room for `out_cap` writable slots.
        let slice = unsafe { core::slice::from_raw_parts_mut(out, out_cap) };
        q.drain(slice)
    })
}

/// Clears all queued deferred texture-pool ranges.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_tex_defer_clear() {
    tex_defer_mut((), TexDefer::clear);
}

/// The protections of `[lo, hi)` as `/proc/self/maps` has them, in order and without a gap, into `out`; how many runs, or 0
/// when the text could not be read or there are more than `max`. `lines` counts the lines read.
///
/// # Safety
/// `out` points to `max` runs and `lines` to a counter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_prot_runs(
    lo: u64,
    hi: u64,
    out: *mut PnMemProtRun,
    max: usize,
    lines: *mut u64,
) -> usize {
    // SAFETY: as documented.
    let (out, total) = unsafe {
        (
            core::slice::from_raw_parts_mut(out, max),
            AtomicU64::from_ptr(lines),
        )
    };
    let Ok(f) = std::fs::File::open("/proc/self/maps") else {
        return 0;
    };
    let mut read = 0;
    let n = prot_runs::prot_runs(std::io::BufReader::new(f), lo, hi, out, &mut read);
    total.fetch_add(read, Ordering::Relaxed);
    n
}

/// One line of `/proc/self/maps` as a run into `out`; false: it is not such a line.
///
/// # Safety
/// `text` is NUL-terminated, `out` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_prot_line(text: *const c_char, out: *mut PnMemProtRun) -> bool {
    // SAFETY: as documented.
    let run = prot_runs::line(unsafe { core::ffi::CStr::from_ptr(text) }.to_bytes());
    if let Some(r) = run {
        // SAFETY: as documented.
        unsafe { *out = r };
    }
    run.is_some()
}

// ---------- placed-segment linger cache (seg_linger.rs) ----------

static SEG_LINGER: Mutex<Option<SegLinger>> = Mutex::new(None);
/// How many segments linger, so that a lookup takes no lock while none does.
static LINGERING: AtomicU32 = AtomicU32::new(0);

fn seg_linger_mut<R>(fallback: R, f: impl FnOnce(&mut SegLinger) -> R) -> R {
    catch_unwind(AssertUnwindSafe(|| {
        let mut g = SEG_LINGER.lock().ok()?;
        let l = g.get_or_insert_with(SegLinger::new);
        let r = f(l);
        LINGERING.store(l.stats().3, Ordering::Release);
        Some(r)
    }))
    .ok()
    .flatten()
    .unwrap_or(fallback)
}

/// Records that placed segment `[lo, hi)` dropped `refs 1 -> 0` at `now_ns`.
/// Strict leaf lock: never acquires host or Vulkan locks.
///
/// # Safety
/// `cfg` is null or valid; `evict_lo_out` is null or points to `evict_cap` writable `u64` slots.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_linger_on_release(
    lo: u64,
    hi: u64,
    now_ns: u64,
    cfg: *const PnSegLingerCfg,
    evict_lo_out: *mut u64,
    evict_cap: usize,
) -> PnSegLingerDecision {
    // SAFETY: caller passes null or a valid config pointer.
    let c = unsafe { cfg.as_ref() }.copied().unwrap_or_default();
    seg_linger_mut(PnSegLingerDecision::default(), |l| {
        // SAFETY: caller passes null/0 or a valid slice of `evict_cap` slots.
        let out = if evict_lo_out.is_null() || evict_cap == 0 {
            &mut [][..]
        } else {
            unsafe { core::slice::from_raw_parts_mut(evict_lo_out, evict_cap) }
        };
        l.on_release(lo, hi, now_ns, &c, out)
    })
}

/// Claims a lingering segment whose reference count just transitioned `0 -> 1`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_linger_claim(lo: u64) -> bool {
    seg_linger_mut(false, |l| l.claim(lo))
}

/// Whether a lingering segment overlaps `[lo, hi)`: it is placed, but no pool holds it, so a pool made over it since must
/// take it before the GPU is given an address there.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_linger_over(lo: u64, hi: u64) -> bool {
    LINGERING.load(Ordering::Acquire) != 0 && seg_linger_mut(true, |l| l.over(lo, hi))
}

/// Returns `true` when a lingering (`refs == 0`) segment `[seg_lo, seg_hi)` overlaps
/// `[req_lo, req_hi)` and does not match it exactly.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_linger_evict_for_cover(
    seg_lo: u64,
    seg_hi: u64,
    req_lo: u64,
    req_hi: u64,
) -> bool {
    seg_linger::should_evict_for_cover(seg_lo, seg_hi, req_lo, req_hi)
}

/// Removes all lingering entries overlapping `[lo, hi)`. Returns how many were removed.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_linger_remove_range(lo: u64, hi: u64) -> usize {
    seg_linger_mut(0, |l| l.remove_range(lo, hi))
}

/// Sweeps expired lingering entries (or all entries under urgent trim / high map pressure).
/// Returns how many victim start addresses were written into `evict_lo_out`.
///
/// # Safety
/// `evict_lo_out` is null or points to `evict_cap` writable `u64` slots.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_linger_sweep(
    now_ns: u64,
    trim_level: i32,
    map_pressure_pct: u32,
    evict_lo_out: *mut u64,
    evict_cap: usize,
) -> usize {
    if evict_lo_out.is_null() || evict_cap == 0 {
        return 0;
    }
    seg_linger_mut(0, |l| {
        // SAFETY: caller guarantees `evict_lo_out` holds `evict_cap` writable slots.
        let out = unsafe { core::slice::from_raw_parts_mut(evict_lo_out, evict_cap) };
        l.sweep(now_ns, trim_level, map_pressure_pct, out)
    })
}

/// Writes current linger cache counters into any non-null output pointers.
///
/// # Safety
/// Each pointer is null or valid writable storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_linger_stats(
    hits: *mut u64,
    misses: *mut u64,
    bytes: *mut u64,
    count: *mut u32,
) {
    let (h, m, b, c) = seg_linger_mut((0, 0, 0, 0), |l| l.stats());
    // SAFETY: caller passes null or valid writable pointers.
    if let Some(o) = unsafe { hits.as_mut() } {
        *o = h;
    }
    if let Some(o) = unsafe { misses.as_mut() } {
        *o = m;
    }
    if let Some(o) = unsafe { bytes.as_mut() } {
        *o = b;
    }
    if let Some(o) = unsafe { count.as_mut() } {
        *o = c;
    }
}
