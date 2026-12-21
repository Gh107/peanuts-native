// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The C ABI (`engine/include/pn_texture.h`).

use core::ffi::{CStr, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Mutex;

use crate::astc_spv;
use crate::format::{self, PnFormatPlan};
use crate::pool;
use crate::upload::{self, PnUploadIn, PnUploadPart, PnUploadPiece, PnUploadPlan};
use crate::viewlearn::{self, Learned, ViewLearn};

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
