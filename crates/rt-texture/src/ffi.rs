// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The C ABI (`engine/include/pn_texture.h`).

use core::ffi::{CStr, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::astc_spv;
use crate::astc_state::{self, PnAstcDemotePlanIn, PnAstcDemotePreserve};
use crate::format::{self, PnAstcDispatchIn, PnAstcDispatchPlan, PnFormatPlan};
use crate::gpu_writes::{GwKind, PnGwEntryView, PnGwReadCb, PnTexGw};
use crate::hot_tbuf::{self, HotScanOutcome, HotTbufTracker};
use crate::pool;
use crate::region_writes::{self, PnRwDrainItem, PnRwPushResult, PnRwValidateIn, PnTexRwQueue};
use crate::upload::{self, PnUploadIn, PnUploadPart, PnUploadPiece, PnUploadPlan};
use crate::viewlearn::{self, Learned, ViewLearn};
use crate::writeback::{
    self, PnB2tMirrorIn, PnB2tMirrorPlan, PnLinearWbRun, PnMirrorMipIn, PnTexWbQueue,
    PnTiledWbGroupPlan, PnTiledWbKindIn, PnTiledWbLevelIn, PnTiledWbLevelPlan, PnTiledWbPlanIn,
    PnTiledWbPlanOut,
};

/// A device's optimal-tiling `VkFormatFeatureFlags` for a VkFormat.
pub type PnTexFeatsFn = Option<unsafe extern "C" fn(ctx: *mut c_void, vk_format: i32) -> u32>;

/// NVN format `nvn_format`'s plan (`format::plan`) to `*out`: true when it has one. False with
/// `out->vk` the VkFormat this device has no use for (the caller logs it), and false on a null
/// pointer or a panic. `feats(ctx, vk)` answers the device's features for a VkFormat.
///
/// # Safety
/// `out` is null or valid; `feats` may be called with `ctx` any number of times.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_format_plan(
    nvn_format: i32,
    bcn_fallback: bool,
    feats: PnTexFeatsFn,
    ctx: *mut c_void,
    out: *mut PnFormatPlan,
) -> bool {
    // SAFETY: the caller passes null or a valid pointer.
    let Some(out) = (unsafe { out.as_mut() }) else {
        return false;
    };
    *out = PnFormatPlan::default();
    let Some(feats) = feats else {
        return false;
    };
    // SAFETY: the caller's callback, called with its own context.
    let r = catch_unwind(AssertUnwindSafe(|| {
        format::plan(nvn_format, bcn_fallback, |v| unsafe { feats(ctx, v) })
    }));
    match r {
        Ok(Ok(p)) => {
            *out = p;
            true
        }
        Ok(Err(v)) => {
            out.vk = v;
            false
        }
        Err(_) => false,
    }
}

/// The sRGB VkFormat viewing a UNORM one, itself when it has none (`format::srgb_twin`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_srgb_twin(vk_format: i32) -> i32 {
    format::srgb_twin(vk_format)
}

/// The UNORM VkFormat an sRGB one stores, itself otherwise (`format::raw_unorm_twin`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_raw_unorm_twin(vk_format: i32) -> i32 {
    format::raw_unorm_twin(vk_format)
}

/// Bytes per texel of an uncompressed colour VkFormat the textures use, else 0
/// (`format::texel_bytes`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_texel_bytes(vk_format: i32) -> u8 {
    format::texel_bytes(vk_format)
}

/// Whether lossless image compression (UBWC / AFBC) must be disabled for a storage
/// image using `VK_FORMAT_E5B9G9R9_UFLOAT_PACK32` or `VK_FORMAT_R32_UINT` aliased with
/// `RGB9E5` (`format::needs_no_compression`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_needs_no_compression(
    vk_format: i32,
    is_storage: bool,
    has_rgb9e5_alias: bool,
) -> bool {
    format::needs_no_compression(vk_format, is_storage, has_rgb9e5_alias)
}

/// Whether an NVN BC1/BC2/BC3/BC7 texture is eligible for GPU transcoding to ASTC 4x4
/// (`format::bcn_astc_eligible`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_bcn_astc_eligible(
    nvn_format: i32,
    target: u32,
    flags: u32,
    samples: u32,
    is_sparse_pool: bool,
    has_uncomp_alias: bool,
    astc_4x4_ok: bool,
) -> bool {
    format::bcn_astc_eligible(
        nvn_format,
        target,
        flags,
        samples,
        is_sparse_pool,
        has_uncomp_alias,
        astc_4x4_ok,
    )
}

/// Reason an NVN BC1/BC2/BC3/BC7 texture is eligible or skipped for GPU transcoding to ASTC 4x4
/// (`format::bcn_astc_reason`, `PN_TEX_ASTC_*`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_bcn_astc_reason(
    nvn_format: i32,
    target: u32,
    flags: u32,
    samples: u32,
    is_sparse_pool: bool,
    has_uncomp_alias: bool,
    astc_4x4_ok: bool,
) -> u32 {
    let reason = format::bcn_astc_reason(
        nvn_format,
        target,
        flags,
        samples,
        is_sparse_pool,
        has_uncomp_alias,
        astc_4x4_ok,
    );
    format::record_bcn_astc_skip(reason, nvn_format, flags, is_sparse_pool);
    reason as u32
}

/// Formats the lock-free BCn->ASTC flag/format skip histograms into `buf` (NUL-terminated ASCII).
/// Returns bytes written excluding the NUL terminator, or 0 when empty, `buf` is null, or `cap` is 0.
///
/// # Safety
/// `buf` is null or valid for writes of `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_bcn_astc_hist_fmt(buf: *mut c_char, cap: usize) -> usize {
    if buf.is_null() || cap == 0 {
        return 0;
    }
    let summary =
        catch_unwind(AssertUnwindSafe(format::bcn_astc_skip_hist_summary)).unwrap_or_default();
    let bytes = summary.as_bytes();
    let n = bytes.len().min(cap - 1);
    // SAFETY: caller guarantees `buf` is writable for `cap` bytes and `n < cap`.
    unsafe {
        if n > 0 {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), buf.cast::<u8>(), n);
        }
        *buf.add(n) = 0;
    }
    n
}

/// Clears the lock-free BCn->ASTC flag and format skip histograms.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_bcn_astc_hist_reset() {
    format::bcn_astc_skip_hist_reset();
}

/// Returns a pointer to the validated Vulkan 1.1 SPIR-V words for the GPU
/// BCn to ASTC 4x4 transcoder (`variant`: 0 = Path A storage buffer `uvec4`,
/// 1 = Path B `rgba32ui` storage `uimage2D`). Returns null and writes 0 to
/// `*out_words` for invalid variants or on a panic.
///
/// # Safety
/// `out_words` is null or a valid writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_astc_spv(variant: u32, out_words: *mut usize) -> *const u32 {
    let res = catch_unwind(AssertUnwindSafe(|| match variant {
        0 => Some(astc_spv::ASTC_PATH_A_SPV),
        1 => Some(astc_spv::ASTC_PATH_B_SPV),
        _ => None,
    }))
    .ok()
    .flatten();
    match res {
        Some(words) => {
            if let Some(o) = unsafe { out_words.as_mut() } {
                *o = words.len();
            }
            words.as_ptr()
        }
        None => {
            if let Some(o) = unsafe { out_words.as_mut() } {
                *o = 0;
            }
            core::ptr::null()
        }
    }
}

/// Validates and plans a GPU BCn-to-ASTC 4x4 compute dispatch (`format::plan_astc_dispatch`).
/// Returns `false` and zeroes `*out` on invalid input, null pointers, or a panic.
///
/// # Safety
/// `input` and `out` are null or valid, aligned pointers for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_astc_dispatch_plan(
    input: *const PnAstcDispatchIn,
    out: *mut PnAstcDispatchPlan,
) -> bool {
    // SAFETY: caller passes null or a valid writable pointer.
    let Some(out) = (unsafe { out.as_mut() }) else {
        return false;
    };
    *out = PnAstcDispatchPlan::default();
    // SAFETY: caller passes null or a valid readable pointer.
    let Some(input) = (unsafe { input.as_ref() }) else {
        return false;
    };
    match catch_unwind(AssertUnwindSafe(|| format::plan_astc_dispatch(input))) {
        Ok(Some(plan)) => {
            *out = plan;
            true
        }
        _ => false,
    }
}

/// Composes a guest `VkComponentSwizzle` mapping over the canonical ASTC-transcoded layout for
/// `nvn_fmt` (`0x49` BC4_UNORM, `0x4B` BC5_UNORM; passthrough otherwise).
///
/// # Safety
/// `guest_swz` and `out_swz` must be null or valid pointers to 4 `u8` entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_astc_swizzle(
    nvn_fmt: i32,
    guest_swz: *const u8,
    out_swz: *mut u8,
) -> bool {
    if guest_swz.is_null() || out_swz.is_null() {
        return false;
    }
    let res = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: caller guarantees both pointers address 4 bytes.
        let src = unsafe { core::slice::from_raw_parts(guest_swz, 4) };
        let out = format::astc_compose_swizzle(nvn_fmt, [src[0], src[1], src[2], src[3]]);
        unsafe {
            core::ptr::copy_nonoverlapping(out.as_ptr(), out_swz, 4);
        }
        true
    }));
    res.unwrap_or(false)
}

/// Returns `true` when viewing an ASTC-transcoded BC4/BC5 image crosses UNORM/SNORM signedness.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_astc_view_sign_mismatch(img_nvn_fmt: i32, view_nvn_fmt: i32) -> bool {
    format::astc_view_sign_mismatch(img_nvn_fmt, view_nvn_fmt)
}

fn write_c_buf(text: &str, out: *mut c_char, cap: usize) -> usize {
    if out.is_null() || cap == 0 {
        return 0;
    }
    let bytes = text.as_bytes();
    let n = bytes.len().min(cap - 1);
    // SAFETY: caller guarantees `out` is writable for `cap` bytes and `n < cap`.
    unsafe {
        if n > 0 {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast::<u8>(), n);
        }
        *out.add(n) = 0;
    }
    n
}

/// Inserts `addr` into the fail-closed ASTC demotion blacklist (`ASTC_BL_CAP`).
/// Returns `true` once when the table transitions to full.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_astc_bl_add(addr: u64) -> bool {
    catch_unwind(AssertUnwindSafe(|| astc_state::bl_add(addr))).unwrap_or(false)
}

/// Returns `true` when `addr` is blacklisted or the table is full (fail-closed).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_astc_bl_has(addr: u64) -> bool {
    catch_unwind(AssertUnwindSafe(|| astc_state::bl_has(addr))).unwrap_or(true)
}

/// Clears the global ASTC demotion blacklist (for unit tests).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_astc_bl_reset() {
    let _ = catch_unwind(AssertUnwindSafe(astc_state::bl_reset));
}

/// Records a skipped BCn->ASTC transcode decision for `reason`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_astc_note_skip(reason: u32) {
    let _ = catch_unwind(AssertUnwindSafe(|| astc_state::note_skip(reason)));
}

/// Records an accepted BCn->ASTC transcode decision.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_astc_note_ok(is_vpool: bool, saved_bytes: u64) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        astc_state::note_ok(is_vpool, saved_bytes)
    }));
}

/// Formats the BCn->ASTC summary string into `out` once `decisions >= 64` (one-shot latch).
///
/// # Safety
/// `out` is null or valid for writes of `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_astc_summary_due(out: *mut c_char, cap: usize) -> bool {
    if out.is_null() || cap == 0 {
        return false;
    }
    let Some(msg) = catch_unwind(AssertUnwindSafe(astc_state::summary_due))
        .ok()
        .flatten()
    else {
        return false;
    };
    write_c_buf(&msg, out, cap);
    true
}

/// Formats the current BCn->ASTC summary string into `out` when any decision occurred.
/// Returns bytes written excluding the NUL terminator.
///
/// # Safety
/// `out` is null or valid for writes of `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_astc_summary_fmt(out: *mut c_char, cap: usize) -> usize {
    if out.is_null() || cap == 0 {
        return 0;
    }
    let Some(msg) = catch_unwind(AssertUnwindSafe(astc_state::summary_fmt))
        .ok()
        .flatten()
    else {
        return 0;
    };
    write_c_buf(&msg, out, cap)
}

/// Plans how a demoted GPU-owned ASTC image preserves its previous content.
///
/// # Safety
/// `inp` is null or a valid, aligned pointer for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_astc_demote_plan(
    inp: *const PnAstcDemotePlanIn,
) -> PnAstcDemotePreserve {
    // SAFETY: caller passes null or a valid readable pointer.
    let Some(inp) = (unsafe { inp.as_ref() }) else {
        return PnAstcDemotePreserve::ClearZero;
    };
    catch_unwind(AssertUnwindSafe(|| astc_state::astc_demote_plan(inp)))
        .unwrap_or(PnAstcDemotePreserve::ClearZero)
}

/// The block rows the deswizzler gives a texture level (`nvn_deswizzle_block_rows`), < 0 for none.
pub type PnTexRowsFn = Option<unsafe extern "C" fn(ctx: *mut c_void, level: u32) -> i32>;

/// The parallel upload's plan for `*input` (`upload::plan`), or null when the serial path takes the
/// upload (also on a null pointer or a panic). `rows(ctx, level)` answers the texture level's block
/// rows. Free it with `pn_tex_upload_plan_free`.
///
/// # Safety
/// `input` is null or valid; `rows` may be called with `ctx` any number of times.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_upload_plan_new(
    input: *const PnUploadIn,
    rows: PnTexRowsFn,
    ctx: *mut c_void,
) -> *mut PnUploadPlan {
    // SAFETY: the caller passes null or a valid pointer.
    let (Some(i), Some(rows)) = (unsafe { input.as_ref() }, rows) else {
        return core::ptr::null_mut();
    };
    // SAFETY: the caller's callback, called with its own context.
    match catch_unwind(AssertUnwindSafe(|| {
        upload::plan(i, |lv| unsafe { rows(ctx, lv) })
    })) {
        Ok(Some(p)) => Box::into_raw(Box::new(p)),
        _ => core::ptr::null_mut(),
    }
}

/// The plan's pieces (`*n` of them; null and 0 for a null plan).
///
/// # Safety
/// `plan` is null or from `pn_tex_upload_plan_new` and not freed; `n` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_upload_plan_pieces(
    plan: *const PnUploadPlan,
    n: *mut usize,
) -> *const PnUploadPiece {
    // SAFETY: as documented.
    let (ptr, len) = match unsafe { plan.as_ref() } {
        Some(p) => (p.pieces.as_ptr(), p.pieces.len()),
        None => (core::ptr::null(), 0),
    };
    if let Some(n) = unsafe { n.as_mut() } {
        *n = len;
    }
    ptr
}

/// The plan's parts (`*n` of them; null and 0 for a null plan).
///
/// # Safety
/// `plan` is null or from `pn_tex_upload_plan_new` and not freed; `n` is null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_upload_plan_parts(
    plan: *const PnUploadPlan,
    n: *mut usize,
) -> *const PnUploadPart {
    // SAFETY: as documented.
    let (ptr, len) = match unsafe { plan.as_ref() } {
        Some(p) => (p.parts.as_ptr(), p.parts.len()),
        None => (core::ptr::null(), 0),
    };
    if let Some(n) = unsafe { n.as_mut() } {
        *n = len;
    }
    ptr
}

/// Frees a plan from `pn_tex_upload_plan_new` (null: nothing).
///
/// # Safety
/// `plan` is null or from `pn_tex_upload_plan_new` and not freed yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_upload_plan_free(plan: *mut PnUploadPlan) {
    if !plan.is_null() {
        // SAFETY: made by Box::into_raw in pn_tex_upload_plan_new.
        drop(unsafe { Box::from_raw(plan) });
    }
}

/// Decodes a part of a BCn texture into its piece (`upload::decode_rows`): true when done. `dst` is
/// the piece; the part writes only its own texel rows (`upload::part_texel_rows`), so the helper
/// threads decode the parts of one piece at the same time.
///
/// # Safety
/// `src` holds `(y1 - y0) * src_pitch` bytes, `dst` `h * dst_pitch` bytes; either may be null (false).
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_tex_bcn_decode_rows(
    nvn_format: i32,
    w: u32,
    h: u32,
    y0: u32,
    y1: u32,
    src: *const u8,
    src_pitch: usize,
    dst: *mut u8,
    dst_pitch: usize,
) -> bool {
    let Some((t0, t1)) = upload::part_texel_rows(h, y0, y1) else {
        return false;
    };
    if src.is_null() || dst.is_null() {
        return false;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the sizes the caller promises; the slice is this part's texel rows only (t1 <= h).
        let s = unsafe { core::slice::from_raw_parts(src, (y1 - y0) as usize * src_pitch) };
        let d = unsafe {
            core::slice::from_raw_parts_mut(
                dst.add(t0 as usize * dst_pitch),
                (t1 - t0) as usize * dst_pitch,
            )
        };
        upload::decode_rows(nvn_format, w, h, y0, y1, s, src_pitch, d, dst_pitch)
    }))
    .unwrap_or(false)
}

/// The texture pool-read rewrite's flags for a module (`pool::flags`): `vtx_bit` when the
/// device's vertex-pipeline modules report their pool reads (`vstores`, unless
/// `DM_VK_FORCE_NO_VSTORES`), `early_bit` always. The switch is read once, at the first call
/// (device init), so every module of a run gets the same answer and no compile thread reads the
/// environment while the control channel may set it.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_pool_fb_flags(vstores: bool, vtx_bit: u32, early_bit: u32) -> u32 {
    static FORCE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let force = *FORCE.get_or_init(|| rt_config::pn_rt_config_force_no_vstores_env());
    pool::flags(vstores, force, vtx_bit, early_bit)
}

// ---------- learned view formats (viewlearn.rs; vka_tex.c vl_*) ----------

static VL: Mutex<Option<ViewLearn>> = Mutex::new(None);

/// Runs `f` on the table (empty until `pn_tex_vl_open`); `fallback` when it refuses after a panic.
fn vl<R>(fallback: R, f: impl FnOnce(&mut ViewLearn) -> R) -> R {
    catch_unwind(AssertUnwindSafe(|| {
        let mut g = VL.lock().ok()?;
        Some(f(g.get_or_insert_with(|| ViewLearn::new(0))))
    }))
    .ok()
    .flatten()
    .unwrap_or(fallback)
}

/// Reads the pairs kept at `path` (`$DM_TEMP/vk_view_formats.txt`; null: none kept across runs)
/// once: the number of pairs, into `*dropped` the lines it left out (the file is written again
/// without them) and into `*unsaved` whether that write failed.
///
/// # Safety
/// `path` is null or a NUL-terminated string; `dropped` and `unsaved` are null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_vl_open(
    path: *const c_char,
    dropped: *mut u32,
    unsaved: *mut bool,
) -> i32 {
    // SAFETY: as documented.
    let p = (!path.is_null())
        .then(|| {
            unsafe { CStr::from_ptr(path) }
                .to_string_lossy()
                .into_owned()
        })
        .filter(|s| !s.is_empty());
    let (n, d, bad) = vl((0, 0, false), |t| {
        t.path = p.map(PathBuf::from);
        let text = t
            .path
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .unwrap_or_default();
        let (n, d) = t.read(&text);
        (n, d, d > 0 && !t.save())
    });
    // SAFETY: as documented.
    if let Some(o) = unsafe { dropped.as_mut() } {
        *o = d as u32;
    }
    // SAFETY: as documented.
    if let Some(o) = unsafe { unsaved.as_mut() } {
        *o = bad;
    }
    n as i32
}

/// The other formats an image of format `a` and size `w` x `h` takes (`img`: also the pairs kept
/// for every size) into `out`, at most `max`: their number.
///
/// # Safety
/// `out` holds `max` values or `max` is 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_vl_formats(
    a: i32,
    w: u32,
    h: u32,
    img: bool,
    out: *mut i32,
    max: i32,
) -> i32 {
    if out.is_null() || max <= 0 {
        return 0;
    }
    let v = vl(Vec::new(), |t| t.formats(a, w, h, img, max as usize));
    // SAFETY: `out` holds `max` >= v.len() values.
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), out, v.len()) };
    v.len() as i32
}

/// Learns `b` as a view of images of format `a` and size `w` x `h` (`run`: for this run only, not
/// written): `PN_TEX_VL_*` (a pair kept across runs is written at once).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_vl_learn(a: i32, b: i32, w: u32, h: u32, run: bool) -> i32 {
    vl(viewlearn::PN_TEX_VL_KNOWN, |t| {
        match t.learn(a, b, w, h, run) {
            Learned::Known => viewlearn::PN_TEX_VL_KNOWN,
            Learned::ImageFull => viewlearn::PN_TEX_VL_IMAGE_FULL,
            Learned::New { evicted } => {
                if !run && !t.save() {
                    viewlearn::PN_TEX_VL_NEW_UNSAVED
                } else if evicted {
                    viewlearn::PN_TEX_VL_NEW_EVICTED
                } else {
                    viewlearn::PN_TEX_VL_NEW
                }
            }
        }
    })
}

// ---------- adaptive hot texel buffer bypass (hot_tbuf.rs; vka_tex.c) ----------

static HOT: Mutex<Option<HotTbufTracker>> = Mutex::new(None);
static HOT_ACTIVE: AtomicUsize = AtomicUsize::new(0);
static HOT_EVER_USED: AtomicBool = AtomicBool::new(false);
static HOT_STATS: Mutex<(u64, u64, u64)> = Mutex::new((0, 0, 0));

fn hot_with<R>(fallback: R, f: impl FnOnce(&mut HotTbufTracker) -> R) -> R {
    catch_unwind(AssertUnwindSafe(|| {
        let mut g = HOT.lock().ok()?;
        let t = g.get_or_insert_with(HotTbufTracker::new);
        let r = f(t);
        HOT_ACTIVE.store(t.active_count(), Ordering::Relaxed);
        Some(r)
    }))
    .ok()
    .flatten()
    .unwrap_or(fallback)
}

/// Callback that uploads rows covering `[lo, hi)` (`reprotect = true` re-arms `PROT_READ`;
/// `lo == 0 && hi == 0 && reprotect` requests re-arming `PROT_READ` without uploading).
pub type PnHotUploadFn =
    Option<unsafe extern "C" fn(ctx: *mut c_void, lo: usize, hi: usize, reprotect: bool) -> bool>;

// Must match engine/gfx/nvn/include/nvn.h:
//   NVN_TEXTURE_TARGET_BUFFER = 0xA
//   NVN_TEXTURE_FLAGS_LINEAR = 0x10 (1 << 4)
//   NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET = 0x40 (1 << 6)
const NVN_TARGET_BUFFER: u32 = 0xA;
const NVN_FLAGS_LINEAR_MASK: u32 = 0x10 | 0x40;

#[inline]
fn hot_shape_ok(
    target: u32,
    flags: u32,
    levels: u32,
    layers: u32,
    depth: u32,
    fmt_kind: u32,
) -> bool {
    levels <= 1
        && layers <= 1
        && depth <= 1
        && fmt_kind < 3
        && (target == NVN_TARGET_BUFFER || (flags & NVN_FLAGS_LINEAR_MASK) != 0)
}

/// Callback asking whether guest page `k` starting at `pa0` was written since the image's stamp.
pub type PnPageWrittenFn =
    Option<unsafe extern "C" fn(ctx: *mut c_void, pa0: usize, k: u32) -> bool>;

/// Returns the number of 4 KiB pages spanned by `[mem, mem + size)`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_page_count(mem: *const u8, size: usize) -> u32 {
    if mem.is_null() || size == 0 {
        return 0;
    }
    hot_tbuf::hot_page_span(mem as usize, size).1
}

/// Scans written 4 KiB pages of `[mem, mem + size)` within `[*lo, *hi)` against stored hashes `ph[..np]`.
/// Returns `true` when every written page still matches (skip upload); otherwise narrows `*lo`/`*hi`
/// to the changed page span and returns `false`.
///
/// # Safety
/// `[mem, mem + size)` and `ph[..np]` must be readable; `lo`/`hi` must be valid writable pointers.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_tex_same_scan(
    mem: *const u8,
    size: usize,
    ph: *const u64,
    np: u32,
    written: PnPageWrittenFn,
    ctx: *mut c_void,
    lo: *mut usize,
    hi: *mut usize,
) -> bool {
    let (Some(written), Some(lo), Some(hi)) =
        (written, unsafe { lo.as_mut() }, unsafe { hi.as_mut() })
    else {
        return false;
    };
    if mem.is_null() || ph.is_null() || size == 0 || np == 0 {
        return false;
    }
    let a = mem as usize;
    let (pa0, expect_np) = hot_tbuf::hot_page_span(a, size);
    if expect_np != np {
        return false;
    }
    let k0 = (a.saturating_add(*lo).saturating_sub(pa0) / hot_tbuf::HOT_PAGE_BYTES) as u32;
    let k1 = ((a
        .saturating_add(*hi)
        .saturating_sub(pa0)
        .saturating_add(hot_tbuf::HOT_PAGE_BYTES - 1))
        / hot_tbuf::HOT_PAGE_BYTES)
        .min(np as usize) as u32;
    let hashes = unsafe { core::slice::from_raw_parts(ph, np as usize) };
    let mut c0: Option<u32> = None;
    let mut c1 = 0u32;
    for k in k0..k1 {
        if unsafe { written(ctx, pa0, k) }
            && unsafe { hot_tbuf::hash_guest_page(mem, size, pa0, k) } != hashes[k as usize]
        {
            if c0.is_none() {
                c0 = Some(k);
            }
            c1 = k + 1;
        }
    }
    let Some(first) = c0 else {
        return true;
    };
    let (nlo, nhi) = hot_tbuf::changed_pages_to_byte_span(a, size, pa0, first, c1);
    if nlo > *lo {
        *lo = nlo;
    }
    if nhi < *hi {
        *hi = nhi;
    }
    false
}

/// Fills stored 4 KiB page hashes `ph[..np]` covering `[lo, hi)` of `[mem, mem + size)`.
///
/// # Safety
/// `[mem, mem + size)` must be readable and `ph[..np]` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_same_fill(
    mem: *const u8,
    size: usize,
    lo: usize,
    hi: usize,
    ph: *mut u64,
    np: u32,
) {
    if mem.is_null() || ph.is_null() || size == 0 || np == 0 {
        return;
    }
    let a = mem as usize;
    let (pa0, expect_np) = hot_tbuf::hot_page_span(a, size);
    if expect_np != np {
        return;
    }
    let k0 = (a.saturating_add(lo).saturating_sub(pa0) / hot_tbuf::HOT_PAGE_BYTES) as u32;
    let k1 = ((a
        .saturating_add(hi)
        .saturating_sub(pa0)
        .saturating_add(hot_tbuf::HOT_PAGE_BYTES - 1))
        / hot_tbuf::HOT_PAGE_BYTES)
        .min(np as usize) as u32;
    let hashes = unsafe { core::slice::from_raw_parts_mut(ph, np as usize) };
    for k in k0..k1 {
        hashes[k as usize] = unsafe { hot_tbuf::hash_guest_page(mem, size, pa0, k) };
    }
}

/// 4-lane FNV-1a + fmix64 byte hash (`hot_tbuf::hash_bytes_4lane`).
///
/// # Safety
/// `p` must be null or valid for reads of `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_hash_bytes(p: *const u8, n: usize) -> u64 {
    if p.is_null() || n == 0 {
        return hot_tbuf::hash_bytes_4lane(&[]);
    }
    // SAFETY: caller guarantees `[p, p + n)` is readable.
    hot_tbuf::hash_bytes_4lane(unsafe { core::slice::from_raw_parts(p, n) })
}

/// Hashes page `k` of `[mem, mem + size)` starting at page-aligned `pa0`; never returns 0.
///
/// # Safety
/// `mem` must be null or valid for reads of `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_hash_page(mem: *const u8, size: usize, pa0: usize, k: u32) -> u64 {
    // SAFETY: caller guarantees `[mem, mem + size)` is readable.
    unsafe { hot_tbuf::hash_guest_page(mem, size, pa0, k) }
}

/// Number of buffers currently active in unprotected page-hash mode (lock-free fast path).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_hot_active_count() -> usize {
    HOT_ACTIVE.load(Ordering::Relaxed)
}

/// Records a dirty-page fault upload for `serial` and promotes it directly into unprotected
/// page-hash mode once it reaches `HOT_PROMOTE_STREAK` consecutive frames.
/// Returns `true` when promoted (the caller should upload without re-arming `PROT_READ`).
///
/// # Safety
/// When `eligible` is true, `[mem, mem + size)` must be readable guest memory.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_tex_hot_try_promote(
    serial: u64,
    mem: *const u8,
    size: usize,
    frame: u64,
    env_val: f64,
    target: u32,
    flags: u32,
    levels: u32,
    layers: u32,
    depth: u32,
    fmt_kind: u32,
    eligible: bool,
) -> bool {
    let max_bytes = hot_tbuf::hot_tbuf_max_bytes(env_val);
    if !eligible
        || max_bytes == 0
        || mem.is_null()
        || size == 0
        || size > max_bytes
        || !hot_shape_ok(target, flags, levels, layers, depth, fmt_kind)
    {
        return false;
    }
    HOT_EVER_USED.store(true, Ordering::Relaxed);
    let mem_addr = mem as usize;
    let should = hot_with(false, |t| {
        t.note_fault(serial, mem_addr, size, frame, max_bytes)
    });
    if !should {
        return false;
    }
    let (pa0, np) = hot_tbuf::hot_page_span(mem_addr, size);
    let mut hashes = Vec::with_capacity(np as usize);
    for k in 0..np {
        // SAFETY: caller guarantees `[mem, mem + size)` is readable when `eligible` is true.
        hashes.push(unsafe { hot_tbuf::hash_guest_page(mem, size, pa0, k) });
    }
    let activated = hot_with(false, |t| {
        t.activate(serial, mem_addr, size, frame, pa0, hashes);
        true
    });
    if activated {
        if let Ok(mut st) = HOT_STATS.lock() {
            st.1 += 1;
        }
    }
    activated
}

/// Runs the per-submission hot-buffer scan/upload/demote step for `serial`.
/// Returns `true` if `serial` was handled in hot mode (caller skips normal dirty-page scan).
///
/// # Safety
/// When `eligible && !dead`, `[mem, mem + size)` must be readable guest memory. `upload` may be
/// invoked synchronously with `ctx`.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_tex_hot_prepare(
    serial: u64,
    mem: *const u8,
    size: usize,
    frame: u64,
    env_val: f64,
    target: u32,
    flags: u32,
    levels: u32,
    layers: u32,
    depth: u32,
    fmt_kind: u32,
    eligible: bool,
    dead: bool,
    upload: PnHotUploadFn,
    ctx: *mut c_void,
) -> bool {
    if HOT_ACTIVE.load(Ordering::Relaxed) == 0 {
        return false;
    }
    let is_active = hot_with(false, |t| t.is_active(serial));
    if !is_active {
        return false;
    }
    let max_bytes = hot_tbuf::hot_tbuf_max_bytes(env_val);
    if dead
        || !eligible
        || max_bytes == 0
        || mem.is_null()
        || size == 0
        || size > max_bytes
        || !hot_shape_ok(target, flags, levels, layers, depth, fmt_kind)
    {
        hot_with(false, |t| t.remove(serial));
        if !dead {
            if let Some(up) = upload {
                // SAFETY: caller callback with caller context (hi == 0 -> reprotect only).
                let _ = unsafe { up(ctx, 0, 0, true) };
            }
        }
        return false;
    }
    let mem_addr = mem as usize;
    let (pa0, _) = hot_tbuf::hot_page_span(mem_addr, size);
    let outcome = hot_with(HotScanOutcome::NotActive, |t| {
        t.scan_and_update(serial, mem_addr, size, frame, |k| {
            // SAFETY: caller guarantees `[mem, mem + size)` is readable.
            unsafe { hot_tbuf::hash_guest_page(mem, size, pa0, k) }
        })
    });
    match outcome {
        HotScanOutcome::NotActive => false,
        HotScanOutcome::Unchanged => true,
        HotScanOutcome::Changed { lo, hi } => {
            if let Some(up) = upload {
                // SAFETY: caller callback with caller context.
                if unsafe { up(ctx, lo, hi, false) } {
                    if let Ok(mut st) = HOT_STATS.lock() {
                        st.0 += 1;
                        if st.0 >= 64 && (st.0 & (st.0 - 1)) == 0 {
                            eprintln!(
                                "[dm] [vk] hot texel buffers uploaded without page faults (DM_VK_TBUF_HOT): {} uploads ({} promoted, {} demoted, {} active)",
                                st.0,
                                st.1,
                                st.2,
                                HOT_ACTIVE.load(Ordering::Relaxed)
                            );
                        }
                    }
                    return true;
                }
            }
            hot_with(false, |t| t.remove(serial));
            if let Some(up) = upload {
                // SAFETY: caller callback with caller context.
                let _ = unsafe { up(ctx, 0, 0, true) };
            }
            false
        }
        HotScanOutcome::Demote => {
            if let Some(up) = upload {
                // SAFETY: caller callback with caller context.
                let _ = unsafe { up(ctx, 0, 0, true) };
            }
            let late = hot_with(None, |t| {
                t.diff_without_update(serial, mem_addr, size, |k| {
                    // SAFETY: caller guarantees `[mem, mem + size)` is readable.
                    unsafe { hot_tbuf::hash_guest_page(mem, size, pa0, k) }
                })
            });
            hot_with(false, |t| t.remove(serial));
            if let Ok(mut st) = HOT_STATS.lock() {
                st.2 += 1;
            }
            if let (Some((dlo, dhi)), Some(up)) = (late, upload) {
                // SAFETY: caller callback with caller context.
                let _ = unsafe { up(ctx, dlo, dhi, true) };
            }
            true
        }
    }
}

/// Removes `serial` from the tracker; returns true if it was active.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_hot_remove(serial: u64) -> bool {
    if !HOT_EVER_USED.load(Ordering::Relaxed) {
        return false;
    }
    if HOT_ACTIVE.load(Ordering::Relaxed) == 0 {
        let Ok(mut g) = HOT.lock() else {
            return false;
        };
        return g.as_mut().is_some_and(|t| t.remove(serial));
    }
    hot_with(false, |t| t.remove(serial))
}

// ---------- GPU writes into guest memory (gpu_writes.rs; vka_tex.c) ----------

/// Allocates a new GPU-write ledger (`pn_tex_gw_free` frees it).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_gw_new() -> *mut PnTexGw {
    catch_unwind(AssertUnwindSafe(|| Box::into_raw(Box::new(PnTexGw::new()))))
        .unwrap_or(core::ptr::null_mut())
}

/// Frees a GPU-write ledger allocated by `pn_tex_gw_new` (null: no-op).
///
/// # Safety
/// `gw` must be null or a live pointer returned by `pn_tex_gw_new` with no concurrent users.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_free(gw: *mut PnTexGw) {
    if !gw.is_null() {
        // SAFETY: created by Box::into_raw in pn_tex_gw_new.
        drop(unsafe { Box::from_raw(gw) });
    }
}

/// Frees a byte buffer returned by `pn_tex_gw_content_locked` (null or len 0: no-op).
///
/// # Safety
/// `(ptr, len)` must come from `pn_tex_gw_content_locked` and not yet be freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_buf_free(ptr: *mut u8, len: usize) {
    if !ptr.is_null() && len > 0 {
        // SAFETY: created from Vec::into_boxed_slice in pn_tex_gw_content_locked.
        let slice = core::ptr::slice_from_raw_parts_mut(ptr, len);
        drop(unsafe { Box::from_raw(slice) });
    }
}

/// Frees an entry-view array returned by `pn_tex_gw_drain_done_locked` (null or len 0: no-op).
///
/// # Safety
/// `(ptr, len)` must come from `pn_tex_gw_drain_done_locked` and not yet be freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_views_free(ptr: *mut PnGwEntryView, len: usize) {
    if !ptr.is_null() && len > 0 {
        // SAFETY: created from Vec::into_boxed_slice in pn_tex_gw_drain_done_locked.
        let slice = core::ptr::slice_from_raw_parts_mut(ptr, len);
        drop(unsafe { Box::from_raw(slice) });
    }
}

/// Lock-free count of non-update writes recorded (copies, fills, opaque writes, raw stores).
///
/// # Safety
/// `gw` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_other(gw: *const PnTexGw) -> u64 {
    unsafe { gw.as_ref() }.map_or(0, PnTexGw::other_count)
}

/// Lock-free increment of the non-update write counter (used for zero-length non-update writes).
///
/// # Safety
/// `gw` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_note_other(gw: *const PnTexGw) {
    if let Some(g) = unsafe { gw.as_ref() } {
        g.note_other();
    }
}

/// Lock-free check whether any pending GPU writes are tracked.
///
/// # Safety
/// `gw` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_has(gw: *const PnTexGw) -> bool {
    unsafe { gw.as_ref() }.is_some_and(PnTexGw::has_any)
}

/// Lock-free check whether any storage texel buffer stores are tracked.
///
/// # Safety
/// `gw` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_tbuf_has(gw: *const PnTexGw) -> bool {
    unsafe { gw.as_ref() }.is_some_and(PnTexGw::tbuf_has)
}

/// Lock-free newest GPU write sequence number.
///
/// # Safety
/// `gw` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_seq(gw: *const PnTexGw) -> u64 {
    unsafe { gw.as_ref() }.map_or(0, PnTexGw::seq)
}

/// Lock-free 64-KiB chunk bloom check over `[addr, addr + n)`.
///
/// # Safety
/// `gw` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_may_hit(gw: *const PnTexGw, addr: u64, n: u64) -> bool {
    unsafe { gw.as_ref() }.is_some_and(|g| g.may_hit(addr, n))
}

/// Lock-free 64-KiB chunk bloom check over storage texel buffer stores for `[addr, addr + n)`.
///
/// # Safety
/// `gw` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_tbuf_may_hit(gw: *const PnTexGw, addr: u64, n: u64) -> bool {
    unsafe { gw.as_ref() }.is_some_and(|g| g.tbuf_may_hit(addr, n))
}

/// Lock-free pre-check for `vka_tex_gw_since`: returns true only when the sequence moved,
/// the ledger is non-empty, and the chunk bloom may hit `[addr, addr + n)`.
///
/// # Safety
/// `gw` must be null or valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_since(gw: *const PnTexGw, addr: u64, n: u64, seq: u64) -> bool {
    unsafe { gw.as_ref() }.is_some_and(|g| g.since_may_hit(addr, n, seq))
}

/// Records a GPU write into guest memory (caller holds `g_tmu`).
///
/// # Safety
/// `gw` must be valid with `g_tmu` held; for `GwKind::Update`, `data` must be null or readable for `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_add(
    gw: *mut PnTexGw,
    kind: u32,
    dst: u64,
    n: u64,
    src: u64,
    value: u32,
    data: *const u8,
) {
    let (Some(g), Some(k)) = (unsafe { gw.as_ref() }, GwKind::from_u32(kind)) else {
        return;
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let slice = if k == GwKind::Update && !data.is_null() {
            usize::try_from(n)
                .ok()
                .map(|sz| unsafe { core::slice::from_raw_parts(data, sz) })
        } else {
            None
        };
        unsafe { g.add_locked(k, dst, n, src, value, slice) };
    }));
}

/// Records a fenced opaque write (for raw global memory write log entries/pages; caller holds `g_tmu`).
/// Returns `true` when appended, `false` when coalesced away, zero-length, or overflowed.
///
/// # Safety
/// `gw` must be valid with `g_tmu` held.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_add_opaque_fenced(
    gw: *mut PnTexGw,
    dst: u64,
    n: u64,
    fence: u64,
    coalesce_window: usize,
) -> bool {
    let Some(g) = (unsafe { gw.as_ref() }) else {
        return false;
    };
    catch_unwind(AssertUnwindSafe(|| unsafe {
        g.add_opaque_fenced_locked(dst, n, fence, coalesce_window)
    }))
    .unwrap_or(false)
}

/// Marks unfenced, unqueued tail writes as submitted in a chunk part (caller holds `g_tmu`).
///
/// # Safety
/// `gw` must be valid with `g_tmu` held.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_part(gw: *mut PnTexGw) {
    if let Some(g) = unsafe { gw.as_ref() } {
        let _ = catch_unwind(AssertUnwindSafe(|| unsafe { g.part_locked() }));
    }
}

/// Assigns `fence` to all unfenced tail writes (caller holds `g_tmu`).
///
/// # Safety
/// `gw` must be valid with `g_tmu` held.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_commit(gw: *mut PnTexGw, fence: u64) {
    if let Some(g) = unsafe { gw.as_ref() } {
        let _ = catch_unwind(AssertUnwindSafe(|| unsafe { g.commit_locked(fence) }));
    }
}

/// Checks whether a storage texel buffer store over `[addr, addr + n)` is pending as of the
/// last `pn_tex_gw_drain_done_locked` snapshot (caller holds `g_tmu`).
///
/// # Safety
/// `gw` must be valid with `g_tmu` held.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_tbuf_pending_locked(
    gw: *mut PnTexGw,
    addr: u64,
    n: u64,
) -> bool {
    let Some(g) = (unsafe { gw.as_ref() }) else {
        return false;
    };
    catch_unwind(AssertUnwindSafe(|| unsafe {
        g.tbuf_pending_locked(addr, n)
    }))
    .unwrap_or(true)
}

/// Checks whether any write with sequence > `seq` overlaps `[addr, addr + n)` (caller holds `g_tmu`).
///
/// # Safety
/// `gw` must be valid with `g_tmu` held.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_since_locked(
    gw: *mut PnTexGw,
    addr: u64,
    n: u64,
    seq: u64,
) -> bool {
    let Some(g) = (unsafe { gw.as_ref() }) else {
        return false;
    };
    catch_unwind(AssertUnwindSafe(|| unsafe { g.since_locked(addr, n, seq) })).unwrap_or(true)
}

/// Checks whether any pending entry overlaps `[addr, addr + n)` (or, when `check_copy_src` is
/// true, whether any pending `Copy` reads from it; caller holds `g_tmu`).
///
/// # Safety
/// `gw` must be valid with `g_tmu` held.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_overlaps_range_locked(
    gw: *mut PnTexGw,
    addr: u64,
    n: u64,
    check_copy_src: bool,
) -> bool {
    let Some(g) = (unsafe { gw.as_ref() }) else {
        return false;
    };
    catch_unwind(AssertUnwindSafe(|| unsafe {
        g.overlaps_range_locked(addr, n, check_copy_src)
    }))
    .unwrap_or(true)
}

/// Extends `*lo`/`*hi` and lowers `*cap` across all pending entries overlapping `[a, a + size)`
/// (caller holds `g_tmu`).
///
/// # Safety
/// `gw` must be valid with `g_tmu` held; `lo`, `hi`, and `cap` must be valid writable pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_rows_extend_locked(
    gw: *const PnTexGw,
    a: u64,
    size: u64,
    done: u64,
    lo: *mut u64,
    hi: *mut u64,
    cap: *mut u64,
) {
    let (Some(g), Some(lo), Some(hi), Some(cap)) = (
        unsafe { gw.as_ref() },
        unsafe { lo.as_mut() },
        unsafe { hi.as_mut() },
        unsafe { cap.as_mut() },
    ) else {
        return;
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let (nlo, nhi, ncap) = unsafe { g.rows_extend_locked(a, size, done, *lo, *hi, *cap) };
        *lo = nlo;
        *hi = nhi;
        *cap = ncap;
    }));
}

/// Applies pending writes newest-first over `out` (or validates readability when `out` is null;
/// caller holds `g_tmu`).
///
/// # Safety
/// `gw` must be valid with `g_tmu` held; `out` is null or writable for `n` bytes; `out_scanned`
/// is null or writable.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_tex_gw_overlay_locked(
    gw: *mut PnTexGw,
    addr: u64,
    n: u64,
    done: u64,
    out: *mut u8,
    read_cb: PnGwReadCb,
    ctx: *mut c_void,
    out_scanned: *mut usize,
) -> bool {
    let Some(g) = (unsafe { gw.as_ref() }) else {
        return false;
    };
    let res = catch_unwind(AssertUnwindSafe(|| {
        let slice = if !out.is_null() {
            let Ok(sz) = usize::try_from(n) else {
                return (false, 0);
            };
            Some(unsafe { core::slice::from_raw_parts_mut(out, sz) })
        } else {
            None
        };
        unsafe {
            g.overlay_locked(addr, n, done, slice, |src, len, dst| {
                if let Some(cb) = read_cb {
                    cb(ctx, src, len, dst.as_mut_ptr())
                } else {
                    false
                }
            })
        }
    }))
    .unwrap_or((false, 0));
    if let Some(s) = unsafe { out_scanned.as_mut() } {
        *s = res.1;
    }
    res.0
}

/// Reconstructs `[addr, addr + n)` oldest-first with pending writes applied over a copy filled
/// by `base_read_cb` (caller holds `g_tmu`). Returns a Rust-allocated buffer of `*out_len` bytes
/// (free with `pn_tex_gw_buf_free`), or null when no non-opaque pending write overlapped.
///
/// # Safety
/// `gw` must be valid with `g_tmu` held; `out_seen` and `out_len` must be valid writable pointers.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_tex_gw_content_locked(
    gw: *mut PnTexGw,
    addr: u64,
    n: u64,
    done: u64,
    base_read_cb: PnGwReadCb,
    copy_read_cb: PnGwReadCb,
    ctx: *mut c_void,
    out_seen: *mut u64,
    out_len: *mut usize,
) -> *mut u8 {
    if let Some(l) = unsafe { out_len.as_mut() } {
        *l = 0;
    }
    let Some(g) = (unsafe { gw.as_ref() }) else {
        if let Some(s) = unsafe { out_seen.as_mut() } {
            *s = 0;
        }
        return core::ptr::null_mut();
    };
    let (buf, seen) = catch_unwind(AssertUnwindSafe(|| unsafe {
        g.content_locked(
            addr,
            n,
            done,
            |a, len, dst| {
                if let Some(cb) = base_read_cb {
                    cb(ctx, a, len, dst.as_mut_ptr())
                } else {
                    false
                }
            },
            |a, len, dst| {
                if let Some(cb) = copy_read_cb {
                    cb(ctx, a, len, dst.as_mut_ptr())
                } else {
                    false
                }
            },
        )
    }))
    .unwrap_or((None, 0));
    if let Some(s) = unsafe { out_seen.as_mut() } {
        *s = seen;
    }
    match buf {
        Some(v) if !v.is_empty() => {
            let boxed = v.into_boxed_slice();
            let len = boxed.len();
            let ptr = Box::into_raw(boxed).cast::<u8>();
            if let Some(l) = unsafe { out_len.as_mut() } {
                *l = len;
            }
            ptr
        }
        _ => core::ptr::null_mut(),
    }
}

/// Updates the `done` snapshot, removes entries with `0 < fence <= done`, rebuilds span indexes
/// and bloom filters if any were removed, and returns the drained entry views (free with
/// `pn_tex_gw_views_free`). Caller holds `g_tmu`.
///
/// # Safety
/// `gw` must be valid with `g_tmu` held; `out_count` must be non-null and writable (returns
/// null immediately when `out_count` is null so no buffer length can be lost).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_gw_drain_done_locked(
    gw: *mut PnTexGw,
    done: u64,
    out_count: *mut usize,
) -> *mut PnGwEntryView {
    let Some(c) = (unsafe { out_count.as_mut() }) else {
        return core::ptr::null_mut();
    };
    *c = 0;
    let Some(g) = (unsafe { gw.as_ref() }) else {
        return core::ptr::null_mut();
    };
    let drained =
        catch_unwind(AssertUnwindSafe(|| unsafe { g.drain_done_locked(done) })).unwrap_or_default();
    if drained.is_empty() {
        return core::ptr::null_mut();
    }
    let boxed = drained.into_boxed_slice();
    *c = boxed.len();
    Box::into_raw(boxed).cast::<PnGwEntryView>()
}

// ---------- region-write queue (region_writes.rs; vka_tex.c) ----------

/// Allocates a new region-write queue (`pn_tex_rw_free` frees it).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_rw_new() -> *mut PnTexRwQueue {
    Box::into_raw(Box::new(PnTexRwQueue::new()))
}

/// Frees a region-write queue allocated by `pn_tex_rw_new` (null: no-op).
///
/// # Safety
/// `q` must be null or a live pointer returned by `pn_tex_rw_new` with no concurrent users.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_rw_free(q: *mut PnTexRwQueue) {
    if !q.is_null() {
        // SAFETY: allocated by Box::into_raw in pn_tex_rw_new.
        drop(unsafe { Box::from_raw(q) });
    }
}

/// Pending region-write coalesce limit scaled by texture storage size (clamped to 64..=2048).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_rw_coalesce_limit(storage_size: u64) -> u32 {
    region_writes::coalesce_limit(storage_size)
}

/// Number of queued region writes (caller holds `g_tmu`).
///
/// # Safety
/// `q` must be null or valid with `g_tmu` held.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_rw_len(q: *const PnTexRwQueue) -> usize {
    let Some(queue) = (unsafe { q.as_ref() }) else {
        return 0;
    };
    catch_unwind(AssertUnwindSafe(|| unsafe { queue.len() })).unwrap_or(0)
}

/// Validates, checks coalesce limits, repacks per-z-slice rows from `src`, and enqueues
/// all slices atomically (caller holds `g_tmu`).
///
/// # Safety
/// `q` must be null or valid with `g_tmu` held; `input` must be null or valid; when `src`
/// is non-null, all bytes read within `src_cap` must be readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_rw_push(
    q: *mut PnTexRwQueue,
    im_key: u64,
    owner_key: u64,
    input: *const PnRwValidateIn,
    src: *const u8,
    src_cap: usize,
) -> PnRwPushResult {
    let Some(queue) = (unsafe { q.as_ref() }) else {
        return PnRwPushResult::default();
    };
    let Some(inp) = (unsafe { input.as_ref() }) else {
        return PnRwPushResult::default();
    };
    catch_unwind(AssertUnwindSafe(|| unsafe {
        queue.push(im_key, owner_key, inp, src, src_cap)
    }))
    .unwrap_or_default()
}

/// Removes all queued region writes for `im_key`, preserving order of all other entries,
/// and returns how many were removed (caller holds `g_tmu`).
///
/// Must not be called while a drain pass is active (returns `0` as a no-op between
/// `pn_tex_rw_drain_begin` and `pn_tex_rw_drain_end`).
///
/// # Safety
/// `q` must be null or valid with `g_tmu` held.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_rw_cancel(q: *mut PnTexRwQueue, im_key: u64) -> u32 {
    let Some(queue) = (unsafe { q.as_ref() }) else {
        return 0;
    };
    catch_unwind(AssertUnwindSafe(|| unsafe { queue.cancel(im_key) })).unwrap_or(0)
}

/// Returns true if any queued region write matches `(im_key, level)` (and `layer` unless
/// `any_layer`; caller holds `g_tmu`).
///
/// # Safety
/// `q` must be null or valid with `g_tmu` held.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_rw_has_pending(
    q: *const PnTexRwQueue,
    im_key: u64,
    level: u32,
    layer: u32,
    any_layer: bool,
) -> bool {
    let Some(queue) = (unsafe { q.as_ref() }) else {
        return false;
    };
    catch_unwind(AssertUnwindSafe(|| unsafe {
        queue.has_pending(im_key, level, layer, any_layer)
    }))
    .unwrap_or(false)
}

/// Begins a drain pass over queued region writes and resets the overlap tracker (caller holds `g_tmu`).
///
/// # Safety
/// `q` must be null or valid with `g_tmu` held.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_rw_drain_begin(q: *mut PnTexRwQueue) {
    let Some(queue) = (unsafe { q.as_ref() }) else {
        return;
    };
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe { queue.drain_begin() }));
}

/// Yields the next queued region write into `*out` and reports whether it overlaps any copy
/// noted since the last barrier (caller holds `g_tmu`).
///
/// # Safety
/// `q` must be null or valid with `g_tmu` held; `out` must be null or writable.
/// `out->data_ptr` stays valid until `pn_tex_rw_drain_end`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_rw_drain_next(
    q: *mut PnTexRwQueue,
    out: *mut PnRwDrainItem,
) -> bool {
    let Some(queue) = (unsafe { q.as_ref() }) else {
        return false;
    };
    let Some(out_ref) = (unsafe { out.as_mut() }) else {
        return false;
    };
    match catch_unwind(AssertUnwindSafe(|| unsafe { queue.drain_next() })) {
        Ok(Some(item)) => {
            *out_ref = item;
            true
        }
        _ => {
            *out_ref = PnRwDrainItem::default();
            false
        }
    }
}

/// Marks drained item `idx` as copied and records it in the overlap tracker (caller holds `g_tmu`).
///
/// # Safety
/// `q` must be null or valid with `g_tmu` held.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_rw_drain_note_copied(q: *mut PnTexRwQueue, idx: usize) {
    let Some(queue) = (unsafe { q.as_ref() }) else {
        return;
    };
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe { queue.drain_note_copied(idx) }));
}

/// Records a transfer barrier emitted during drain, resetting the overlap tracker (caller holds `g_tmu`).
///
/// # Safety
/// `q` must be null or valid with `g_tmu` held.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_rw_drain_barrier(q: *mut PnTexRwQueue) {
    let Some(queue) = (unsafe { q.as_ref() }) else {
        return;
    };
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe { queue.drain_barrier() }));
}

/// Ends the drain pass, freeing drained payloads and resetting the overlap tracker (caller holds `g_tmu`).
///
/// # Safety
/// `q` must be null or valid with `g_tmu` held; callers must not access any `data_ptr` afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_rw_drain_end(q: *mut PnTexRwQueue) {
    let Some(queue) = (unsafe { q.as_ref() }) else {
        return;
    };
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe { queue.drain_end() }));
}

// ---------- mip write-back & storage mirror (writeback.rs; vka_tex.c) ----------

/// Callback returning the contiguous buffer-backed byte span at `addr` (up to `need` bytes).
pub type PnLinearRunFn = Option<
    unsafe extern "C" fn(
        ctx: *mut c_void,
        addr: u64,
        need: u64,
        out_buf: *mut u64,
        out_off: *mut u64,
    ) -> u64,
>;

/// Allocates a new write-back queue (`pn_tex_wb_free` frees it).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_wb_new() -> *mut PnTexWbQueue {
    Box::into_raw(Box::new(PnTexWbQueue::new()))
}

/// Frees a write-back queue allocated by `pn_tex_wb_new` (null: no-op).
///
/// # Safety
/// `q` must be null or a live pointer returned by `pn_tex_wb_new` with no concurrent users.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_wb_free(q: *mut PnTexWbQueue) {
    if !q.is_null() {
        // SAFETY: allocated by Box::into_raw in pn_tex_wb_new.
        drop(unsafe { Box::from_raw(q) });
    }
}

/// Enqueues `im_key` if non-zero and not already pending (caller holds `g_tmu`).
///
/// # Safety
/// `q` must be null or valid with `g_tmu` held.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_wb_queue_push(q: *mut PnTexWbQueue, im_key: u64) -> bool {
    let Some(queue) = (unsafe { q.as_ref() }) else {
        return false;
    };
    catch_unwind(AssertUnwindSafe(|| unsafe { queue.push(im_key) })).unwrap_or(false)
}

/// Cancels `im_key` in place, preserving the order of all other entries (caller holds `g_tmu`).
///
/// # Safety
/// `q` must be null or valid with `g_tmu` held.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_wb_queue_cancel(q: *mut PnTexWbQueue, im_key: u64) -> bool {
    let Some(queue) = (unsafe { q.as_ref() }) else {
        return false;
    };
    catch_unwind(AssertUnwindSafe(|| unsafe { queue.cancel(im_key) })).unwrap_or(false)
}

/// Drains up to `cap` live entries in recording order into `out` (caller holds `g_tmu`).
///
/// # Safety
/// `q` must be null or valid with `g_tmu` held; `out` must be null or writable for `cap` entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_wb_queue_drain(
    q: *mut PnTexWbQueue,
    out: *mut u64,
    cap: usize,
) -> usize {
    let Some(queue) = (unsafe { q.as_ref() }) else {
        return 0;
    };
    if out.is_null() || cap == 0 {
        return 0;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: caller guarantees `out` holds `cap` writable elements.
        let dst = unsafe { core::slice::from_raw_parts_mut(out, cap) };
        unsafe { queue.drain(dst) }
    }))
    .unwrap_or(0)
}

/// Whether a linear texture's GPU writes are copied back into guest storage.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_img_wb_kind(
    flags: u32,
    has_mem: bool,
    samples: u32,
    fmt_kind: u8,
    bw: u8,
    is_bcn_nvn: bool,
) -> bool {
    writeback::img_wb_kind(flags, has_mem, samples, fmt_kind, bw, is_bcn_nvn)
}

/// Whether a block-linear 2D texture qualifies for compute mip write-back.
///
/// # Safety
/// `input` must be null or a valid pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_tiled_wb_kind(input: *const PnTiledWbKindIn) -> bool {
    let Some(inp) = (unsafe { input.as_ref() }) else {
        return false;
    };
    catch_unwind(AssertUnwindSafe(|| writeback::tiled_wb_kind(inp))).unwrap_or(false)
}

/// Validates and groups block-linear write-back mip levels (`writeback::plan_tiled_wb`).
///
/// # Safety
/// Input and output pointers must be null or valid for their documented element counts.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_tex_tiled_wb_plan(
    cfg: *const PnTiledWbPlanIn,
    levels_in: *const PnTiledWbLevelIn,
    n_in: usize,
    out_levels: *mut PnTiledWbLevelPlan,
    levels_cap: usize,
    out_groups: *mut PnTiledWbGroupPlan,
    groups_cap: usize,
    out: *mut PnTiledWbPlanOut,
) -> bool {
    let Some(out_ref) = (unsafe { out.as_mut() }) else {
        return false;
    };
    *out_ref = PnTiledWbPlanOut::default();
    let Some(cfg_ref) = (unsafe { cfg.as_ref() }) else {
        return false;
    };
    if n_in == 0 || levels_in.is_null() || out_levels.is_null() || out_groups.is_null() {
        return false;
    }
    let res = catch_unwind(AssertUnwindSafe(|| {
        let lin = unsafe { core::slice::from_raw_parts(levels_in, n_in) };
        let olv = unsafe { core::slice::from_raw_parts_mut(out_levels, levels_cap) };
        let ogp = unsafe { core::slice::from_raw_parts_mut(out_groups, groups_cap) };
        writeback::plan_tiled_wb(cfg_ref, lin, olv, ogp)
    }));
    match res {
        Ok(plan) => {
            *out_ref = plan;
            plan.valid
        }
        Err(_) => false,
    }
}

/// Validates and plans a buffer-to-texture block-linear storage mirror (`writeback::plan_b2t_mirror`).
///
/// # Safety
/// `input` and `out` must be null or valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_b2t_mirror_plan(
    input: *const PnB2tMirrorIn,
    out: *mut PnB2tMirrorPlan,
) -> bool {
    let Some(out_ref) = (unsafe { out.as_mut() }) else {
        return false;
    };
    *out_ref = PnB2tMirrorPlan::default();
    let Some(inp) = (unsafe { input.as_ref() }) else {
        return false;
    };
    match catch_unwind(AssertUnwindSafe(|| writeback::plan_b2t_mirror(inp))) {
        Ok(plan) => {
            *out_ref = plan;
            plan.reason == writeback::PnB2tSkipReason::Ok
        }
        Err(_) => false,
    }
}

/// Splits a linear texture write-back into contiguous buffer-backed row runs.
/// Returns the run count (`0..=max_runs`) or `-1` on error/refusal.
///
/// # Safety
/// `out` must be null or writable for `max_runs` elements; `run_cb` may be called with `ctx`.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_tex_linear_wb_split(
    mem: u64,
    w: u32,
    h: u32,
    bpb: u32,
    row: usize,
    pgen_ok: bool,
    run_cb: PnLinearRunFn,
    ctx: *mut c_void,
    out: *mut PnLinearWbRun,
    max_runs: usize,
) -> i32 {
    let Some(cb) = run_cb else {
        return -1;
    };
    if out.is_null() || max_runs == 0 {
        return -1;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let dst = unsafe { core::slice::from_raw_parts_mut(out, max_runs) };
        writeback::linear_wb_split(mem, w, h, bpb, row, pgen_ok, dst, |addr, need| {
            let mut buf = 0u64;
            let mut off = 0u64;
            let got = unsafe { cb(ctx, addr, need, &mut buf, &mut off) };
            (got, buf, off)
        })
    }))
    .unwrap_or(-1)
}

/// Validates one side of a texture-to-texture mip copy for guest storage mirroring.
///
/// # Safety
/// `input` must be null or valid; `out_la0` and `out_nz` are null or valid writable pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_mirror_mip_ok(
    input: *const PnMirrorMipIn,
    out_la0: *mut u32,
    out_nz: *mut u32,
) -> bool {
    let Some(inp) = (unsafe { input.as_ref() }) else {
        return false;
    };
    match catch_unwind(AssertUnwindSafe(|| writeback::mirror_mip_ok(inp))) {
        Ok(Some((la0, nz))) => {
            if let Some(p) = unsafe { out_la0.as_mut() } {
                *p = la0;
            }
            if let Some(p) = unsafe { out_nz.as_mut() } {
                *p = nz;
            }
            true
        }
        _ => false,
    }
}
