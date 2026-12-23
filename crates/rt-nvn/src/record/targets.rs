// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Render targets, clears and copies.
//!
//! **Textures.** A record with textures has a copy of each texture object after its fields, and the replay reads the copies: an
//! NVN command does not depend on the API object once it is recorded, and the game may finalize, free or reuse it before it
//! submits. Unity (Fire Emblem Engage) does so when it changes scenes; with only the object's pointer recorded, the replay read
//! other data (a texture 1869367126 high).

use super::{Named, PnNvnImpl, PnNvnRecSwitch, Switch, host, implementations, log_first, named};
use super::{record, start};
use rt_config::log::log;
use rt_ir::objects::{PnNvnCommandBuffer, PnNvnMemoryPool, PnNvnTexture};
use rt_ir::*;
use rt_texture::format::nvn_block;
use std::ffi::{CStr, c_int};
use std::ptr;

/// `NVNtextureView` as the host packs it, `NVNcopyRegion` (x, y, z, width, height, depth) and `NVNdrawTextureRegion`.
type View = [u16; 8];
type Region = [i32; 6];
type DrawRegion = [f32; 4];

/// In a texture copy's flags: a Downsample (`DM_COPY_RESOLVE`). Everything else treats it as the copy it is.
const RESOLVE: i32 = 0x4000_0000;

/// A record of `T`, zeroed, and room for `n` textures after it.
#[inline(always)]
pub(super) fn record_with<T: Payload>(
    c: &mut PnNvnCommandBuffer,
    op: u32,
    n: usize,
) -> (&mut T, *mut PnNvnTexture) {
    let own = size_of::<T>().next_multiple_of(8);
    let at = start(c, op, own + n * size_of::<PnNvnTexture>());
    // SAFETY: room for both, aligned to 8.
    unsafe {
        at.write_bytes(0, own);
        (&mut *at.cast::<T>(), at.add(own).cast())
    }
}

/// Copies the `k`th texture behind the record: what the record names, 0 for none.
///
/// An object that is invalid now (Unity finalizes a render target and initializes it again between recording and submitting) is
/// named itself and read at submit, when it is usually valid again; the replay checks it then.
///
/// # Safety
/// `copies` must have room for it; `t` must be null or readable.
#[inline(always)]
pub(super) unsafe fn copied(
    copies: *mut PnNvnTexture,
    k: usize,
    t: *const PnNvnTexture,
    caller: u64,
) -> u64 {
    // SAFETY: the caller's contract.
    unsafe {
        let copy = copies.add(k);
        if t.is_null() {
            copy.write_bytes(0, 1);
            return 0;
        }
        copy.copy_from_nonoverlapping(t, 1);
        if (*copy).magic != PnNvnTexture::MAGIC {
            invalid(t, k, caller);
            return t.addr() as u64;
        }
        copy.addr() as u64
    }
}

/// The first 4 with the call and the start of the object, to tell what the game passed. Unity's games come here often, so
/// nothing is looked up for a line that is not written.
#[cold]
#[inline(never)]
unsafe fn invalid(t: *const PnNvnTexture, k: usize, caller: u64) {
    log_first!(
        4,
        "[RED] texture object invalid while recording (uninitialized or already finalized): {t:p} index {k}, call site {}, object start {}; read again at submit",
        call_site(caller),
        // SAFETY: the object can be read.
        unsafe { t.cast::<[u64; 6]>().read_unaligned() }
            .map(|q| format!("{q:x}"))
            .join(" ")
    );
}

fn call_site(caller: u64) -> String {
    let mut site = [0u8; 128];
    // SAFETY: room for the text.
    unsafe { (host().call_site)(caller, site.as_mut_ptr().cast(), site.len()) };
    let site = CStr::from_bytes_until_nul(&site).unwrap_or_default();
    site.to_string_lossy().into_owned()
}

/// A view, if the game gave one.
///
/// # Safety
/// `view` must be null or readable.
#[inline(always)]
unsafe fn set_view(to: &mut View, has: &mut u8, view: *const View) {
    if !view.is_null() {
        // SAFETY: the caller's contract.
        *to = unsafe { view.read_unaligned() };
        *has = 1;
    }
}

/// `nvnCommandBufferSetRenderTargets`.
///
/// # Safety
/// As the game's call: `n` colours and their views, each of the arrays and entries null or readable. `caller` is that call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_rec_targets(
    c: *mut PnNvnCommandBuffer,
    n: c_int,
    colors: *const *const PnNvnTexture,
    views: *const *const [u16; 8],
    depth: *const PnNvnTexture,
    depth_view: *const [u16; 8],
    caller: u64,
) {
    if !(0..=8).contains(&n) {
        log(format_args!("[RED] SetRenderTargets count {n}"));
    }
    let n = n.clamp(0, 8) as usize;
    // SAFETY: the caller's contract.
    unsafe {
        let (r, copies) = record_with::<PSetRt>(&mut *c, OP_SET_RT, n + 1);
        r.n = n as i32;
        for i in 0..n {
            let color = if colors.is_null() {
                ptr::null()
            } else {
                *colors.add(i)
            };
            r.color[i] = copied(copies, i, color, caller);
            if !views.is_null() {
                set_view(&mut r.cview[i], &mut r.has_cview[i], *views.add(i));
            }
        }
        r.depth = copied(copies, n, depth, caller);
        set_view(&mut r.dview, &mut r.has_dview, depth_view);
    }
}

#[inline(always)]
fn clear(c: &mut PnNvnCommandBuffer, index: c_int, rgba: [f32; 4], mask: c_int) {
    let r = record::<PClearColor>(c, OP_CLEAR_COLOR);
    (r.index, r.mask, r.rgba) = (index, mask, rgba);
}

unsafe extern "C" fn clear_color(
    c: &mut PnNvnCommandBuffer,
    index: c_int,
    rgba: *const [f32; 4],
    mask: c_int,
) {
    // SAFETY: the game gives four.
    clear(c, index, unsafe { rgba.read_unaligned() }, mask);
}

/// Clears of integer targets (Paper Mario: The Thousand-Year Door) are recorded as floats, which the replay converts to the
/// target's type: exact up to 2^24 in magnitude, and 0xffffffff rounds to 2^32, which converts back to it.
unsafe extern "C" fn clear_color_int(
    c: &mut PnNvnCommandBuffer,
    index: c_int,
    rgba: *const [i32; 4],
    mask: c_int,
) {
    // SAFETY: the game gives four.
    let rgba = unsafe { rgba.read_unaligned() };
    clear(c, index, rgba.map(|v| v as f32), mask);
}

/// As [`clear_color_int`].
unsafe extern "C" fn clear_color_uint(
    c: &mut PnNvnCommandBuffer,
    index: c_int,
    rgba: *const [u32; 4],
    mask: c_int,
) {
    // SAFETY: the game gives four.
    let rgba = unsafe { rgba.read_unaligned() };
    clear(c, index, rgba.map(|v| v as f32), mask);
}

unsafe extern "C" fn clear_depth_stencil(
    c: &mut PnNvnCommandBuffer,
    depth: f32,
    depth_mask: u32,
    stencil: c_int,
    stencil_mask: c_int,
) {
    let r = record::<PClearDs>(c, OP_CLEAR_DS);
    (r.depth, r.depth_mask) = (depth, (depth_mask & 0xff) as i32);
    (r.stencil, r.stencil_mask) = (stencil, stencil_mask);
}

/// `nvnCommandBufferClearTexture`, or `ClearTextureui`: a region with the given value, by the channels of `mask`.
///
/// # Safety
/// As the game's call: `view` null or readable, the others readable. `caller` is that call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_rec_clear_texture(
    c: *mut PnNvnCommandBuffer,
    texture: *const PnNvnTexture,
    view: *const [u16; 8],
    region: *const [i32; 6],
    value: *const [u32; 4],
    is_uint: bool,
    mask: c_int,
    caller: u64,
) {
    // SAFETY: the caller's contract.
    unsafe {
        let (r, copies) = record_with::<PClearTex>(&mut *c, OP_CLEAR_TEX, 1);
        r.tex = copied(copies, 0, texture, caller);
        set_view(&mut r.view, &mut r.has_view, view);
        r.r = region.read_unaligned();
        (r.mask, r.is_uint, r.c) = (mask, is_uint.into(), value.read_unaligned());
    }
}

/// A buffer filled with a 32-bit value, in order within the submission.
unsafe extern "C" fn clear_buffer(c: &mut PnNvnCommandBuffer, address: u64, size: u64, value: u32) {
    named(Named::Clear, address, size);
    let r = record::<PClearBuf>(c, OP_CLEAR_BUF);
    (r.addr, r.size, r.value) = (address, size, value);
}

/// Of a pass's targets: recorded so that the replay can count them and a pass planner can read them later. The replay keeps
/// every target's contents, which is right for a discard (undefined afterwards).
unsafe extern "C" fn discard_color(c: &mut PnNvnCommandBuffer, index: c_int) {
    let r = record::<PDiscard>(c, OP_DISCARD);
    (r.index, r.kind) = (index, DISCARD_COLOR);
}

/// As [`discard_color`].
unsafe extern "C" fn discard_depth_stencil(c: &mut PnNvnCommandBuffer) {
    record::<PDiscard>(c, OP_DISCARD).kind = DISCARD_DS;
}

unsafe extern "C" fn copy_buffer_to_buffer(
    c: &mut PnNvnCommandBuffer,
    src: u64,
    dst: u64,
    size: u64,
    _flags: c_int,
) {
    named(Named::Copy, src, size);
    named(Named::Copy, dst, size);
    let r = record::<PCopyB2b>(c, OP_COPY_B2B);
    (r.src, r.dst, r.size) = (src, dst, size);
}

/// The data is copied into the record (the caller may change its own after recording) and written into the buffer at submit.
unsafe extern "C" fn update_uniform_buffer(
    c: &mut PnNvnCommandBuffer,
    buffer: u64,
    _size: u64,
    offset: i64,
    n: usize,
    data: *const u8,
) {
    let dst = buffer.wrapping_add_signed(offset);
    named(Named::Update, dst, n as u64);
    let at = start(c, OP_UPDATE_UB, size_of::<PUpdateUb>() + n);
    // SAFETY: room for the fields and the data; the game gives `n` bytes.
    unsafe {
        at.cast::<[u64; 2]>().write([dst, n as u64]);
        let to = at.add(size_of::<PUpdateUb>());
        to.copy_from_nonoverlapping(data, n);
    }
}

/// The bytes a copy between a buffer and a texture reads or writes in its buffer, as the replay computes them (`vka_exec.c`
/// `copy_bt`): rows `SetCopyRowStride` apart (tightly packed without it), layers or slices `SetCopyImageStride` apart.
///
/// The copy used to name its address with no length, which a shader-code pool reads as the rest of the pool: LEGO CITY
/// UNDERCOVER's 1 MiB texture uploads from its 2 GiB pool asked for 272 MiB across 13 parts, more than one join takes
/// (`DM_VK_PLACE_JOIN_MB`), so every copy that crossed two parts failed and the game drew black. 0 when the format is not known.
fn copy_span(c: &PnNvnCommandBuffer, t: Option<&PnNvnTexture>, region: &Region) -> u64 {
    let (bytes, w, h) = t.map_or((0, 1, 1), |t| nvn_block(t.d.format));
    let [.., width, height, depth] = *region;
    if bytes == 0 || width <= 0 || height <= 0 {
        return 0;
    }
    let blocks = |size: i32, block: u8| (size as u64).div_ceil(u64::from(block.max(1)));
    let or = |stride: i64, tight: u64| if stride > 0 { stride as u64 } else { tight };
    let packed = blocks(width, w) * u64::from(bytes);
    let rows = blocks(height, h);
    let row = or(c.copy_row, packed);
    let image = or(c.copy_img, row.wrapping_mul(rows));
    let layers = image.wrapping_mul(depth.max(1) as u64 - 1);
    layers
        .wrapping_add(row.wrapping_mul(rows - 1))
        .wrapping_add(packed)
}

/// LEGO CITY UNDERCOVER moves texture storage with GPU buffer copies, so a copy from a buffer to a texture is mirrored into the
/// texture's storage on the GPU (`vka_tex_sync.c` `vka_tex_b2t_mirror`). A lazily placed pool places only what a command names,
/// and the copy names its source buffer alone: the destination's storage is asked for here, in one piece, so that the replay
/// finds it placed. Only for what the mirror takes: block-linear, like a 2D texture, in a pool the CPU can access.
fn place_mirrored(t: &PnNvnTexture) {
    static ON: Switch = Switch::new(PnNvnRecSwitch::MirrorCopies);
    /// `IMAGE`, `COMPRESSIBLE`, `LINEAR`, `SPARSE` and `LINEAR_RENDER_TARGET`.
    const NOT_MIRRORED: i32 = 0x4 | 0x8 | 0x10 | 0x20 | 0x40;
    /// `2D`, `2D_ARRAY`, `CUBEMAP` and `CUBEMAP_ARRAY`.
    const LIKE_2D: [i32; 4] = [1, 4, 8, 9];
    /// `CPU_NO_ACCESS` and `VIRTUAL`.
    const NO_STORAGE: u32 = 0x1 | 0x200;
    if !ON.on() || t.mem.is_null() || t.L.size == 0 || t.d.samples > 1 {
        return;
    }
    // SAFETY: null, or the pool of a texture the game copies into.
    let pool: Option<&PnNvnMemoryPool> = unsafe { t.pool.as_ref() };
    if pool.is_none_or(|p| p.flags & NO_STORAGE != 0)
        || t.d.flags & NOT_MIRRORED != 0
        || !LIKE_2D.contains(&t.d.target)
    {
        return;
    }
    let why = if nvn_block(t.d.format).1 > 1 {
        c"the storage of a buffer -> texture copy's destination, block-compressed"
    } else {
        c"the storage of a buffer -> texture copy's destination"
    };
    (host().place)(t.mem.cast(), t.L.size, why.as_ptr());
}

/// `nvnCommandBufferCopyBufferToTexture`, or `CopyTextureToBuffer`: `buffer` is the source, or the destination.
///
/// # Safety
/// As the game's call: `texture` and `view` null or readable, `region` readable. `caller` is that call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_rec_copy_buffer(
    c: *mut PnNvnCommandBuffer,
    to_texture: bool,
    buffer: u64,
    texture: *const PnNvnTexture,
    view: *const [u16; 8],
    region: *const [i32; 6],
    flags: c_int,
    caller: u64,
) {
    // SAFETY: the caller's contract.
    unsafe {
        let (c, t, region) = (&mut *c, texture.as_ref(), region.read_unaligned());
        named(Named::Copy, buffer, copy_span(c, t, &region));
        let op = if to_texture {
            t.into_iter().for_each(place_mirrored);
            OP_COPY_B2T
        } else {
            OP_COPY_T2B
        };
        let (r, copies) = record_with::<PCopyB2t>(c, op, 1);
        (r.src, r.tex) = (buffer, copied(copies, 0, texture, caller));
        set_view(&mut r.view, &mut r.has_view, view);
        (r.r, r.flags) = (region, flags);
    }
}

/// `nvnCommandBufferCopyTextureToTexture`.
///
/// # Safety
/// As the game's call: the views null or readable, the others readable. `caller` is that call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_rec_copy_texture(
    c: *mut PnNvnCommandBuffer,
    src: *const PnNvnTexture,
    src_view: *const [u16; 8],
    src_region: *const [i32; 6],
    dst: *const PnNvnTexture,
    dst_view: *const [u16; 8],
    dst_region: *const [i32; 6],
    flags: c_int,
    caller: u64,
) {
    // SAFETY: the caller's contract.
    unsafe {
        let r = copy_textures(&mut *c, (src, src_view), (dst, dst_view), caller);
        (r.sr, r.dr) = (src_region.read_unaligned(), dst_region.read_unaligned());
        r.flags = flags;
    }
}

/// `nvnCommandBufferDownsample`, or `DownsampleTextureView`: a multisample texture resolved into one with a single sample, whole.
///
/// # Safety
/// As the game's call: the views null or readable, the textures readable. `caller` is that call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_rec_downsample(
    c: *mut PnNvnCommandBuffer,
    src: *const PnNvnTexture,
    src_view: *const [u16; 8],
    dst: *const PnNvnTexture,
    dst_view: *const [u16; 8],
    caller: u64,
) {
    // SAFETY: the caller's contract.
    unsafe {
        let r = copy_textures(&mut *c, (src, src_view), (dst, dst_view), caller);
        let whole = |t: *const PnNvnTexture| {
            t.as_ref().map_or([0; 6], |t| {
                [0, 0, 0, t.d.width as i32, t.d.height as i32, 1]
            })
        };
        (r.sr, r.dr, r.flags) = (whole(src), whole(dst), RESOLVE);
    }
}

type Viewed = (*const PnNvnTexture, *const View);

/// # Safety
/// The textures and views must be null or readable.
unsafe fn copy_textures(
    c: &mut PnNvnCommandBuffer,
    src: Viewed,
    dst: Viewed,
    caller: u64,
) -> &mut PCopyT2t {
    let (r, copies) = record_with::<PCopyT2t>(c, OP_COPY_T2T, 2);
    // SAFETY: the caller's contract.
    unsafe {
        r.src = copied(copies, 0, src.0, caller);
        r.dst = copied(copies, 1, dst.0, caller);
        set_view(&mut r.sv, &mut r.has_sv, src.1);
        set_view(&mut r.dv, &mut r.has_dv, dst.1);
    }
    r
}

/// A textured rectangle into the bound colour targets: Streets of Rage 4 draws its movie frames into its scene target this way,
/// from a second texture pool. Only the handle's lower 32 bits reach the GPU. The Android replay resolves its IDs in the pools
/// bound then; for the others they are moved to the pools this command buffer bound.
unsafe extern "C" fn draw_texture(
    c: &mut PnNvnCommandBuffer,
    handle: u64,
    dst: *const DrawRegion,
    src: *const DrawRegion,
) {
    let handle = u64::from(handle as u32);
    let moved = |id: u64, base: i32| {
        if id == 0 {
            0
        } else {
            id.wrapping_add_signed(base.into())
        }
    };
    let h = if cfg!(target_os = "android") {
        handle
    } else {
        moved(handle & 0xf_ffff, c.tex_base) | moved(handle >> 20, c.samp_base) << 20
    };
    let r = record::<PDrawTex>(c, OP_DRAW_TEX);
    // SAFETY: the game gives both.
    (r.h, r.d, r.s) = unsafe { (h, dst.read_unaligned(), src.read_unaligned()) };
}

unsafe extern "C" fn set_copy_row_stride(c: &mut PnNvnCommandBuffer, stride: i64) {
    c.copy_row = stride;
    record::<PCopyStride>(c, OP_COPY_STRIDE).stride = stride;
}

/// Link's Awakening.
unsafe extern "C" fn set_copy_image_stride(c: &mut PnNvnCommandBuffer, stride: i64) {
    c.copy_img = stride;
    let r = record::<PCopyStride>(c, OP_COPY_STRIDE);
    (r.stride, r.image) = (stride, 1);
}

pub(super) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnCommandBufferClearColor" => clear_color,
    c"nvnCommandBufferClearColori" => clear_color_int,
    c"nvnCommandBufferClearColorui" => clear_color_uint,
    c"nvnCommandBufferClearDepthStencil" => clear_depth_stencil,
    c"nvnCommandBufferClearBuffer" => clear_buffer,
    c"nvnCommandBufferDiscardColor" => discard_color,
    c"nvnCommandBufferDiscardDepthStencil" => discard_depth_stencil,
    c"nvnCommandBufferCopyBufferToBuffer" => copy_buffer_to_buffer,
    c"nvnCommandBufferUpdateUniformBuffer" => update_uniform_buffer,
    c"nvnCommandBufferDrawTexture" => draw_texture,
    c"nvnCommandBufferSetCopyRowStride" => set_copy_row_stride,
    c"nvnCommandBufferSetCopyImageStride" => set_copy_image_stride,
};
