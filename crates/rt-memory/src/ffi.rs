// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The C ABI (`engine/include/pn_memory.h`). Every function checks its pointers and catches panics,
//! or cannot panic (the single rules); a failure answers with the safe value named on each function
//! and never aborts the game.

use core::ffi::{c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, RwLock};

use crate::guest::{self, Found, GuestMap, PnHoles, PnMemRange, ReleasePlan, Segment};
use crate::lifetime::{Lifetimes, PnResHandle, ReleaseError};
use crate::shadow::{MemShadow, PnMemShadowStats};
use crate::strategy::{self, PnMemChoice, PnMemProbe};
use crate::texlimit::{self, PnEvictCand, PnPruneKept, PnTexLimitCfg, PnTexLimitIn, PsiState};
use crate::trim::{self, Trim};
use crate::vwin::{PnVwBind, PnVwCopy, PnVwPiece, Window, Windows};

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

/// Runs `f` on the window table, made on first use; `fallback` when it refuses after a panic.
fn vw<R>(fallback: R, f: impl FnOnce(&mut Windows) -> R) -> R {
    catch_unwind(AssertUnwindSafe(|| {
        let mut g = VW.lock().ok()?;
        Some(f(g.get_or_insert_with(Windows::default)))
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
        let n = text.len().min(cap - 1);
        // SAFETY: `buf` holds `cap` > n bytes.
        unsafe {
            core::ptr::copy_nonoverlapping(text.as_ptr(), buf.cast::<u8>(), n);
            *buf.add(n) = 0;
        }
    }
}

/// A window: guest `[lo, hi)`, its buffer, whether it is a mirror, and its pieces now.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVwInfo {
    pub lo: u64,
    pub hi: u64,
    pub buf: u64,
    pub mirror: bool,
    pub pieces: u32,
}

/// The window that holds `[addr, addr + len)` whole, or -1.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_vw_find(addr: u64, len: u64) -> i32 {
    vw(-1, |t| t.find(addr, len).map_or(-1, |i| i as i32))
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
    let r = vw(
        Some("the window table stopped after a panic".to_owned()),
        |t| {
            t.admit(lo, hi, kind)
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

/// The pieces given since `pn_mem_vw_stale` become window `w`'s: the number of sparse binds to
/// queue (`pn_mem_vw_bind`; 0 for a mirror), or -1 when the window cannot take them (why into
/// `why`; it keeps what it had).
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
        Err("the window table stopped after a panic".to_owned()),
        |t| {
            let i = usize::try_from(w)
                .ok()
                .filter(|&i| i < t.wins.len())
                .ok_or("no such window")?;
            match t.commit(i, (gen_seg, gen_sparse)) {
                Ok(()) => Ok(t.binds.len() as i32),
                Err(e) => Err(e.text(&t.wins[i], &t.staged)),
            }
        },
    );
    r.unwrap_or_else(|text| {
        // SAFETY: as documented.
        unsafe { put_text(&text, why, cap) };
        -1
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

/// The `k`th copy of the last `pn_mem_vw_copies` into `*out`; false past the last.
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
