// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Textures: their start and end, the ones the CPU fills in place, and texels read and written by the CPU. The builders, the
//! views and the queries: [`crate::textures`].

use super::cmd_memory::dm_guest_write_prepare;
use super::device::{dm_sdk_major, dm_sdk_ounce};
use super::shader_pools::is_data;
use super::{olog, pools};
use crate::device_info::nvn_new_serial;
use crate::flushed_textures::*;
use crate::memory_pools::{PnNvnPoolUse, pn_nvn_pool_used};
use crate::profile::profile;
use crate::record::{PnNvnImpl, implementations, log_first};
use crate::samplers::pn_nvn_sampler_init;
use crate::shader_pools::Kind;
use crate::textures::pn_nvn_texel_read;
use rt_config::log::{Hex, log};
use rt_config::nvn::{texel_buffers, texture_told};
use rt_ir::objects::{
    PnNvnTexDesc, PnNvnTexLayout, PnNvnTexture, PnNvnTextureBuilder, PnNvnTextureView,
};
use rt_texture::format::nvn_block;
use rt_texture::layout::pn_tex_layout;
use rt_texture::write_texels::*;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

unsafe extern "C" {
    // vka_tex.c, vka_tex_sync.c
    fn gpb_tex_init(t: *const PnNvnTexture);
    fn gpb_tex_release(t: *mut PnNvnTexture);
    fn gpb_tex_cpu_written(t: *const PnNvnTexture);
    fn gpb_tex_flushed(t: *const PnNvnTexture);
    fn gpb_tex_write_region(
        t: *const PnNvnTexture,
        level: u32,
        layer: u32,
        region: *const Region,
        from: *const u8,
        row: usize,
        image: usize,
    );
    fn gpb_read_texels(
        t: *const PnNvnTexture,
        level: u32,
        layer: u32,
        region: *const Region,
        to: *mut u8,
        row: usize,
        image: usize,
    );
    safe fn nvn_tex_follow() -> c_int;
    // vka_mem.c
    safe fn gpb_pool_place(at: *const c_void, size: u64, why: *const c_char);
    safe fn vka_mem_tex_pool_deferred(size: u64) -> c_int;
    safe fn vka_mem_tex_pool_defer_note(at: u64, size: u64);
    // vka_gl.c: a game that draws part of its frame with OpenGL (NARUTO X BORUTO Ultimate Ninja STORM CONNECTIONS: Scaleform's
    // UI) names a GL texture for an NVN texture and passes fences between the two. On the console both are one driver.
    /// The GL texture as NVN describes it, its context current on this thread. 0: there is none, or none that can be shared.
    fn nvn_gl_tex_desc(name: u32, d: *mut PnNvnTexDesc) -> c_int;
    /// The NVN texture of that serial shows the GL texture's image, and no longer.
    safe fn nvn_gl_tex_bind(serial: u64, name: u32);
    safe fn nvn_gl_tex_release(serial: u64);
    // rt-horizon host_os/codec_video/pools.rs
    safe fn dm_codec_is_video_mem(mem: *const c_void, size: u64, stride: *mut u32) -> c_int;
    // plat_android.c
    fn plat_mem_read(at: u64, to: *mut c_void, len: usize) -> c_int;
}

/// `NVNtextureFlags` and `NVNtextureTarget`.
const FLAG_LINEAR: i32 = 0x10;
const LINEAR: i32 = FLAG_LINEAR | 0x40;
const TARGET_BUFFER: i32 = 0xA;

/// `NVNcopyRegion`: the corner and the size, in texels.
type Region = [i32; 6];

/// Why a texture's storage is placed, by its format: `vka_mem.c` counts the placements by reason.
fn why(format: i32, plain: &'static CStr, compressed: &'static CStr) -> &'static CStr {
    if nvn_block(format).1 > 1 {
        compressed
    } else {
        plain
    }
}

/// The texture gets the GL texture's attributes: the console's driver takes them from it, and the game sets none.
unsafe extern "C" fn set_gl_name(b: &mut PnNvnTextureBuilder, name: u32) {
    b.gl_name = 0;
    let mut d = b.d;
    // SAFETY: room for the description.
    if name != 0 && unsafe { nvn_gl_tex_desc(name, &mut d) } != 0 {
        (b.d, b.gl_name) = (d, name);
    }
}

/// The textures the CPU fills in place. A profile's upload can replace content of the GPU; follow mode looks for the GPU's writes
/// first, and mode 2 goes without the profile's key.
pub(super) fn route() -> PnNvnFlushRoute {
    let mode = nvn_tex_follow();
    pn_nvn_ft_route(mode, (profile().flushed_textures && mode < 2).into())
}

/// The CPU flushed `size` bytes at `at`.
pub(super) fn flushed(at: *const u8, size: u64) {
    let mark = match route() {
        PnNvnFlushRoute::Off => return,
        PnNvnFlushRoute::CpuWritten => gpb_tex_cpu_written,
        PnNvnFlushRoute::Follow => gpb_tex_flushed,
    };
    // SAFETY: the replay's marks do not come back here.
    unsafe { pn_nvn_ft_flush(at.addr() as u64, size, mark) };
}

/// Whether the texture is registered and waits for a flush.
#[unsafe(no_mangle)]
extern "C" fn nvn_ft_tracked(serial: u64) -> c_int {
    (route() != PnNvnFlushRoute::Off && pn_nvn_ft_has(serial)).into()
}

/// # Safety
/// As for [`pn_nvn_ft_stats`].
#[unsafe(no_mangle)]
unsafe extern "C" fn nvn_ft_stats(registered: *mut u64, marks: *mut u64) {
    // SAFETY: the caller's contract.
    unsafe { pn_nvn_ft_stats(registered, marks) };
}

fn layout(d: &PnNvnTexDesc) -> PnNvnTexLayout {
    let mut l = PnNvnTexLayout::default();
    // SAFETY: a description, and room for its layout.
    unsafe { pn_tex_layout(d, dm_sdk_ounce() != 0, &mut l) };
    l
}

/// `DM_NVN_TEXINFO`: which textures of a size share storage and how they differ, render targets too, at most 200 lines.
fn tell(t: &PnNvnTexture) {
    static TOLD: OnceLock<Option<(u32, u32)>> = OnceLock::new();
    static LINES: AtomicU32 = AtomicU32::new(0);
    let d = &t.d;
    if *TOLD.get_or_init(texture_told) != Some((d.width, d.height))
        || LINES.load(Relaxed) >= 200
        || LINES.fetch_add(1, Relaxed) >= 200
    {
        return;
    }
    // SAFETY: null or the game's pool.
    let pool = unsafe { t.pool.as_ref() };
    let (mem, size, flags) = pool.map_or((null_mut(), 0, 0), |p| (p.mem, p.size, p.flags));
    log(format_args!(
        "[nvn] TEXINFO init ser={} mem={:p} pool={:p}(mem {mem:p} size {} flags {}) off={} target={} format={} flags={} samples={} {}x{}x{} levels={} stride={} size={}",
        t.serial,
        t.mem,
        t.pool,
        Hex(size),
        Hex(flags.into()),
        Hex(t.off as u64),
        d.target,
        Hex(u64::from(d.format as u32)),
        Hex(u64::from(d.flags as u32)),
        d.samples,
        d.width,
        d.height,
        d.depth,
        d.levels,
        d.stride,
        Hex(t.L.size)
    ));
}

/// The GPU gets the storage of a texture that it reads or writes there itself.
fn place(t: &PnNvnTexture) {
    let (d, size) = (&t.d, t.L.size);
    if is_data(Kind::Texture, t.mem.addr() as u64, size) {
        let why = why(
            d.format,
            c"a texture in a shader-code pool",
            c"a texture in a shader-code pool, block-compressed",
        );
        // In parts, never joined.
        gpb_pool_place(t.mem.cast(), size, why.as_ptr());
    }
    if d.flags & LINEAR != 0 {
        // Its GPU content is copied back into the storage.
        pools::need(t.mem, size, c"a linear texture");
    }
    static BOUND: OnceLock<bool> = OnceLock::new();
    if d.target == TARGET_BUFFER && *BOUND.get_or_init(texel_buffers) {
        // A texel buffer view over it, or rows copied from it (`rt-vk-backend` `texture/buffers.rs`).
        let bytes = u64::from(d.width) * u64::from(nvn_block(d.format).0);
        pools::need(t.mem, bytes.max(size), c"a buffer texture");
    }
}

pub(super) unsafe extern "C" fn initialize(o: *mut PnNvnTexture, b: &PnNvnTextureBuilder) -> u8 {
    // SAFETY: the game's object.
    let (magic, old) = unsafe { ((*o).magic, (*o).serial) };
    if magic == PnNvnTexture::MAGIC && old != 0 {
        // Super Mario Bros. Wonder initializes its transient render targets on the same objects every frame and never finalizes
        // them. Every one was a new image once, and GPU memory grew by about 13 MB a frame.
        log_first!(
            1,
            "[nvn] TextureInitialize on a texture object that is still live (no Finalize): releasing the old host texture (first case ser={old})"
        );
        nvn_gl_tex_release(old);
        // SAFETY: the game's object.
        unsafe { gpb_tex_release(o) };
    }
    // SAFETY: null or the game's pool.
    let storage = unsafe { b.pool.as_ref() }.map_or(null_mut(), |pool| pool.mem);
    let mut t = PnNvnTexture {
        magic: PnNvnTexture::MAGIC,
        d: b.d,
        has_layout: b.has_layout,
        modes: b.modes,
        swz: b.swz,
        L: layout(&b.d),
        mem: if storage.is_null() {
            null_mut()
        } else {
            storage.wrapping_offset(b.off as isize)
        },
        pool: b.pool,
        off: b.off,
        layout: b.layout,
        serial: 0,
    };
    let stored = !t.mem.is_null();
    let mut stride = 0;
    if stored
        && t.d.flags & LINEAR == 0
        && dm_codec_is_video_mem(t.mem.cast(), t.L.size, &mut stride) != 0
    {
        t.d.flags |= FLAG_LINEAR;
        if t.d.stride == 0 {
            t.d.stride = if stride != 0 { stride } else { 7680 };
        }
        t.L = layout(&t.d);
    }
    t.serial = nvn_new_serial();
    // SAFETY: the game's object. All of it, as the game may compare or hash it.
    unsafe {
        o.write_bytes(0, 1);
        o.write(t);
        gpb_tex_init(o);
    }
    if b.gl_name != 0 {
        // No storage: the image is the GL texture's.
        nvn_gl_tex_bind(t.serial, b.gl_name);
    }
    if stored {
        // SAFETY: the game's pool.
        unsafe { pn_nvn_pool_used(t.pool, PnNvnPoolUse::Texture, t.off, t.L.size) };
        place(&t);
    }
    tell(&t);
    if stored && !b.pkg_data.is_null() {
        // `SetPackagedTextureData`. A linear texture lies in the pool itself and reads what was copied in.
        // SAFETY: the game gives the texture's bytes, and the storage takes them.
        unsafe {
            std::ptr::copy(b.pkg_data.cast::<u8>(), t.mem, t.L.size as usize);
            if t.d.flags & LINEAR == 0 {
                gpb_tex_cpu_written(o);
            }
        }
    }
    olog!(
        "Texture {o:p} {}x{}x{} lv{} fmt={} tgt={} flags={} size={}",
        t.d.width,
        t.d.height,
        t.d.depth,
        t.d.levels,
        Hex(u64::from(t.d.format as u32)),
        t.d.target,
        Hex(u64::from(t.d.flags as u32)),
        Hex(t.L.size)
    );
    if route() != PnNvnFlushRoute::Off {
        // SAFETY: the game's object.
        unsafe { pn_nvn_ft_add(o) };
    }
    1
}

unsafe extern "C" fn finalize(o: *mut PnNvnTexture) {
    // SAFETY: the game's object.
    unsafe {
        nvn_gl_tex_release((*o).serial);
        gpb_tex_release(o);
        (*o).magic = 0;
    }
}

/// Pool address + offset, the addresses of `nvnMemoryPoolGetBufferAddress` (DRAGON QUEST XI S, Unreal Engine 4.18, asks at start).
unsafe extern "C" fn address(t: &PnNvnTexture) -> u64 {
    // SAFETY: null or the game's pool.
    let Some(pool) = (unsafe { t.pool.as_ref() }) else {
        return 0;
    };
    let at = pool.mem.wrapping_offset(t.off as isize);
    if !pool.mem.is_null() {
        let may_wait = t.d.flags & LINEAR == 0 && t.d.target != TARGET_BUFFER;
        if may_wait && vka_mem_tex_pool_deferred(pool.size) != 0 {
            vka_mem_tex_pool_defer_note(at.addr() as u64, t.L.size);
        } else {
            let why = why(
                t.d.format,
                c"a texture's address",
                c"a texture's address, block-compressed",
            );
            pools::need(at, t.L.size, why);
        }
    }
    at.addr() as u64
}

/// A packaged texture is read from its storage, one the GPU wrote from its image.
unsafe extern "C" fn read_strided(
    t: *const PnNvnTexture,
    view: *const PnNvnTextureView,
    region: *const Region,
    to: *mut u8,
    row: i64,
    image: i64,
) {
    // SAFETY: the game's call.
    unsafe {
        let [.., width, height, _] = *region;
        let (row, image) = (row as usize, image as usize);
        let read = pn_nvn_texel_read((*t).d.format, view, width, height, row, image);
        gpb_read_texels(t, read.level, read.layer, region, to, read.row, read.image);
    }
}

unsafe extern "C" fn read(
    t: *const PnNvnTexture,
    view: *const PnNvnTextureView,
    region: *const Region,
    to: *mut u8,
) {
    // SAFETY: the game's call.
    unsafe { read_strided(t, view, region, to, 0, 0) };
}

/// A region of one level in a texture's storage.
///
/// # Safety
/// Both must point to the game's or the replay's.
unsafe fn stored(t: *const PnNvnTexture, level: u32, layer: u32, r: *const Region) -> PnTexStored {
    // SAFETY: the caller's contract.
    let (t, [x, y, z, width, height, depth]) = unsafe { (&*t, *r) };
    PnTexStored {
        d: t.d,
        l: t.L,
        mem: t.mem,
        level,
        layer,
        at: [x, y, z],
        extent: [width, height, depth],
    }
}

/// `row` and `image` are the source's strides in bytes; 0: tightly packed.
unsafe extern "C" fn write_strided(
    t: *const PnNvnTexture,
    view: *const PnNvnTextureView,
    region: *const Region,
    from: *const u8,
    row: i64,
    image: i64,
) {
    // SAFETY: the game's call.
    unsafe {
        let view = view.as_ref().copied().unwrap_or_default();
        let set = |what: u8, value: u32| if view.set & what != 0 { value } else { 0 };
        let level = set(PnNvnTextureView::LEVELS, view.base_level.into());
        let layer = set(PnNvnTextureView::LAYERS, view.min_layer.into());
        let to = stored(t, level, layer, region);
        let (mut row, mut image) = (row as usize, image as usize);
        match pn_tex_write_texels(&to, from, &mut row, &mut image, dm_guest_write_prepare) {
            PnTexWritten::Region => {
                gpb_tex_write_region(t, level, layer, region, from, row, image);
            }
            PnTexWritten::Storage => gpb_tex_cpu_written(t),
            PnTexWritten::Nothing => {}
        }
    }
}

unsafe extern "C" fn write(
    t: *const PnNvnTexture,
    view: *const PnNvnTextureView,
    region: *const Region,
    from: *const u8,
) {
    // SAFETY: the game's call.
    unsafe { write_strided(t, view, region, from, 0, 0) };
}

unsafe extern "C" fn initialize_sampler(s: *mut c_void, b: *const c_void) -> u8 {
    // SAFETY: the game's objects.
    unsafe { pn_nvn_sampler_init(s, b, dm_sdk_major(), dm_sdk_ounce()) };
    1
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnTextureBuilderSetGLTextureName" => set_gl_name,
    c"nvnTextureInitialize" => initialize,
    c"nvnTextureFinalize" => finalize,
    c"nvnTextureGetTextureAddress" => address,
    c"nvnTextureReadTexels" => read,
    c"nvnTextureReadTexelsStrided" => read_strided,
    c"nvnTextureWriteTexels" => write,
    c"nvnTextureWriteTexelsStrided" => write_strided,
    c"nvnSamplerInitialize" => initialize_sampler,
};

/// The GPU's copy between two textures, made in the storage as well. -1: not there.
///
/// # Safety
/// The textures and the regions are the replay's.
#[unsafe(no_mangle)]
unsafe extern "C" fn nvn_tex_mirror_t2t(
    s: *const PnNvnTexture,
    s_level: u32,
    s_layer: u32,
    s_region: *const Region,
    d: *const PnNvnTexture,
    d_level: u32,
    d_layer: u32,
    d_region: *const Region,
) -> c_int {
    // SAFETY: the caller's contract.
    let copied = unsafe {
        let from = stored(s, s_level, s_layer, s_region);
        let to = stored(d, d_level, d_layer, d_region);
        pn_tex_mirror_copy(&from, &to, dm_guest_write_prepare)
    };
    if copied { 0 } else { -1 }
}

/// The movie decoder's output into the client's texture (rt-horizon `host_os/movie.rs`, DecoderMode 2): a whole frame into level 0, as `WriteTexels`
/// does. Gives the texture's format and size, or -1 for an object that is no texture. `from` may be null, to ask only.
///
/// # Safety
/// `texture` may be anything; `from` has `h` rows of `row` bytes; `tw` and `th` are null or writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn nvn_host_write_texture(
    texture: *const PnNvnTexture,
    from: *const u8,
    w: c_int,
    h: c_int,
    row: usize,
    tw: *mut c_int,
    th: *mut c_int,
) -> c_int {
    // What the client gives need not be a pointer: it is read where that can fail.
    let mut magic = 0u32;
    let at = texture.addr() as u64;
    // SAFETY: room for the magic.
    let failed = texture.is_null()
        || !texture.is_aligned()
        || unsafe { plat_mem_read(at, (&raw mut magic).cast(), 4) } != 0;
    if failed || magic != PnNvnTexture::MAGIC {
        return -1;
    }
    // SAFETY: a texture, and the caller's contract.
    unsafe {
        let d = (*texture).d;
        if let Some(tw) = tw.as_mut() {
            *tw = d.width as c_int;
        }
        if let Some(th) = th.as_mut() {
            *th = d.height as c_int;
        }
        if from.is_null() {
            return d.format;
        }
        // The frame has 4 bytes a texel: a row of a wider format would read past its end.
        let (bytes, bw, _) = nvn_block(d.format);
        let blocks = (w.max(0) as usize).div_ceil(usize::from(bw.max(1)));
        if blocks * usize::from(bytes) > row {
            log_first!(
                1,
                "[nvn] [RED] movie: client texture format {} has {bytes} bytes a block, the frame 4 a texel, not written",
                Hex(u64::from(d.format as u32))
            );
            return d.format;
        }
        write_strided(texture, null(), &[0, 0, 0, w, h, 1], from, row as i64, 0);
        d.format
    }
}
