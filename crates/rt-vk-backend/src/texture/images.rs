// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A texture's image made: what `rt-texture` plans of it (`new_image`, `sparse`), created with what the driver takes, and
//! bound to memory. Three kinds have no memory of their own: a sparse residency image, whose tiles are bound behind the
//! mapped pages; a zero-shared one, which aliases the zeroed memory of its create info until its first write
//! (`DM_VK_ZSHARE`); and one of an image family, bound to one allocation with the images of other sizes at its address
//! (`DM_VK_IMG_FAMILY`).

use super::vk::*;
use super::{Tex, tex};
use crate::diag::cfmt::{Hex, Ptr};
use rt_config::PnLiveControls;
use rt_ir::objects::{PnNvnTexDesc, PnNvnTexture};
use rt_memory::imgfam::{
    PN_MEM_IF_KEY_MAX, PnMemIfCensus, pn_mem_if_census_len, pn_mem_if_family, pn_mem_if_shape,
};
use rt_memory::zshare::{PN_MEM_ZSHARE_KEY_MAX, pn_mem_zshare_candidate, pn_mem_zshare_max};
use rt_texture::astc_state::{
    PN_TEX_ASTC_SKIP_BL, PN_TEX_ASTC_SKIP_INIT, bl_has, note_ok, note_skip, summary_due,
};
use rt_texture::format::{
    FEAT_STORAGE_IMAGE, PnBcnAstcReason, PnFormatPlan, bcn_astc_skip_hist_summary,
    counted_bcn_astc_reason, d16_array_no_compression, needs_no_compression, raw_unorm_twin,
    rgba8ui_no_compression,
};
use rt_texture::image::{PN_TEX_LISTED, PnTexImg, PnTexMemory, vks_img};
use rt_texture::layout::{flag, target, tiled_levels};
use rt_texture::live_images::{PnTexLive, pn_tex_live_first, pn_tex_live_next};
use rt_texture::new_image::{
    Size, Views, as_astc, aspect, astc_usage, buffer_rows, made_samples, usage,
};
use rt_texture::res_scale::pn_tex_rs_dim;
use rt_texture::sparse::{bytes_from, dense_floor, filled, pn_tex_sparse_drawn, wants_residency};
use rt_texture::views::pn_tex_class_twin;
use std::ffi::{c_int, c_void};
use std::ops::{Deref, DerefMut};
use std::ptr::{from_ref, null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::Relaxed};

const MIB: f64 = 1_048_576.0;
/// Images from this size on may share zeroed memory.
const ZEROED_MIN: u64 = 4 << 20;
/// A BCn texture of a sparse pool larger than this is decoded: its storage is read through the page table.
const ASTC_SPARSE_MAX: u64 = 16 << 20;

/// An image to make. Under the cache's lock.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbNewImage {
    /// The texture: what it is, its storage and its pool.
    pub t: *const PnNvnTexture,
    /// Its format on this device.
    pub f: *const PnFormatPlan,
    /// The texture's level its image starts at.
    pub base: u32,
    /// The live images.
    pub live: *const PnTexLive,
    /// The live descriptions image families are found by.
    pub families: *const PnMemIfCensus,
    /// The factor of a render target scaled by `DM_RES_SCALE`, in quarters; 0: made at the texture's size.
    pub scale: u32,
    /// Its content is zeros and then the GPU's: it may share zeroed memory.
    pub zeroed: bool,
    /// BCn blocks may be encoded as ASTC for it, and are for this device (`DM_VK_BCN_ASTC`).
    pub may_astc: bool,
    pub bcn_as_astc: bool,
    /// A 2x texture's image is made with one sample (`pn_tex_msaa_down`).
    pub msaa_down: bool,
    /// Images must not alias memory on this device; colour images above 64 MB may share zeroed memory.
    pub no_aliasing: bool,
    pub zeroed_big_color: bool,
    /// The memory type of the game's pools.
    pub guest_type: u32,
    /// For the log: the cache's bytes and images.
    pub cache_bytes: u64,
    pub cache_images: i32,
}

/// What making an image added to the cache.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnVkbNewImageBytes {
    /// The bytes that are this image's own.
    pub own: u64,
    /// The bytes allocated for it, counted once for memory it shares.
    pub made: u64,
}

/// What an image asks of the parts of the replay that are C. Each is callable under the cache's lock.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbImageHost {
    /// The newest fence reserved.
    pub fence_last: unsafe extern "C" fn() -> u64,
    /// The serial a pool was initialized with, 0 = it is not live; its flags and whether it is a sparse one, unless null.
    pub pool_live:
        unsafe extern "C" fn(pool: *const c_void, flags: *mut u32, sparse: *mut c_int) -> u64,
    /// The pools finalized so far.
    pub pools_gone: unsafe extern "C" fn() -> u64,
    /// Whether a movie is decoded into these bytes, and the bytes from one row to the next, 0 = not known.
    pub video: unsafe extern "C" fn(mem: *const c_void, len: u64, stride: *mut u32) -> c_int,
    /// Whether these bytes of guest memory lie in one `VkBuffer`; that buffer, `at`'s offset in it and its
    /// device address, each unless null.
    pub placed: unsafe extern "C" fn(
        at: u64,
        len: u64,
        buffer: *mut u64,
        offset: *mut u64,
        address: *mut u64,
    ) -> c_int,
    /// `vkAllocateMemory` and `vkBindImageMemory` for an image: an own run or allocation; the zeroed memory of the images
    /// with this key; the allocation of `whole` bytes the family with this key shares. `fresh`: this call allocated it.
    pub bind_own:
        unsafe extern "C" fn(image: u64, kind: u32, *const c_void, m: *mut PnTexMemory) -> i32,
    pub bind_zeroed: unsafe extern "C" fn(
        image: u64,
        kind: u32,
        needs: *const c_void,
        key: *const c_void,
        key_len: u32,
        m: *mut PnTexMemory,
        fresh: *mut c_int,
    ) -> i32,
    pub bind_family: unsafe extern "C" fn(
        image: u64,
        kind: u32,
        needs: *const c_void,
        whole: u64,
        key: *const c_void,
        key_len: u32,
        m: *mut PnTexMemory,
        fresh: *mut c_int,
        grew: *mut u64,
    ) -> i32,
    /// Allocations images hold.
    pub allocations: unsafe extern "C" fn() -> u64,
    /// So many bytes more are allocated.
    pub grew: unsafe extern "C" fn(bytes: u64),
    /// Sparse residency: whether there is any, its address space taken (0 = full) and given back, an image's tiles (null =
    /// make it dense), how many of its levels are bound by tile, and a line about all of it.
    pub sparse_on: unsafe extern "C" fn() -> c_int,
    pub sparse_take: unsafe extern "C" fn(bytes: u64) -> c_int,
    pub sparse_give: unsafe extern "C" fn(bytes: u64),
    pub sparse_new: unsafe extern "C" fn(
        image: u64,
        kind: u32,
        w: u32,
        h: u32,
        levels: u32,
        layers: u32,
        tile_w: u32,
        tile_h: u32,
        tiled: u32,
    ) -> *mut vks_img,
    pub sparse_tiled: unsafe extern "C" fn(tiles: *const vks_img) -> u32,
    pub sparse_stats: unsafe extern "C" fn(out: *mut std::ffi::c_char, size: usize),
}

/// Why there is no residency image.
type CreateResult = Result<(Option<(u32, u32)>, bool), Option<Refused>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Refused {
    /// Its address space, so many bytes, is not free: a coarser start may fit.
    Full(u64),
    /// The driver took it back at the last step; another time it may not.
    Now,
    /// The format has no sparse residency at this shape.
    Never,
}

unsafe extern "C" {
    fn calloc(n: usize, size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
}

/// An image being made, from C's heap: the cache gives it back there. Dropped, it leaves nothing behind.
struct Draft<'a> {
    im: *mut PnTexImg,
    t: &'a Tex,
}

impl<'a> Draft<'a> {
    fn new(t: &'a Tex) -> Option<Self> {
        // SAFETY: a plain allocation; every field of an image may be all zero.
        let im = unsafe { calloc(1, size_of::<PnTexImg>()) }.cast::<PnTexImg>();
        (!im.is_null()).then_some(Draft { im, t })
    }

    fn done(self) -> *mut PnTexImg {
        let im = self.im;
        std::mem::forget(self);
        im
    }
}

impl Deref for Draft<'_> {
    type Target = PnTexImg;
    fn deref(&self) -> &PnTexImg {
        // SAFETY: this one's alone until it is done.
        unsafe { &*self.im }
    }
}

impl DerefMut for Draft<'_> {
    fn deref_mut(&mut self) -> &mut PnTexImg {
        // SAFETY: as above.
        unsafe { &mut *self.im }
    }
}

impl Drop for Draft<'_> {
    fn drop(&mut self) {
        // SAFETY: nothing else knows this image, and nothing is bound to it.
        unsafe {
            if !self.img.is_null() {
                super::park::park_take_plain(self.img as u64);
                (self.t.vk.destroy_image)(self.t.device(), self.img as u64, null());
            }
            free(self.im.cast());
        }
    }
}

/// The create info's parts beside the image's fields.
struct Plan {
    /// `VkImageCreateFlags`.
    flags: u32,
    /// `VkImageType`.
    kind: i32,
    views: Views,
    /// Made without lossless compression (`VK_EXT_image_compression_control`).
    plain: bool,
}

/// The next `n`th time, for a line said at first and then at each power of two.
fn nth(said: &AtomicU32) -> Option<u32> {
    let n = said.fetch_add(1, Relaxed) + 1;
    (n <= 8 || n.is_power_of_two()).then_some(n)
}

impl Tex {
    fn live_f32(&self, of: fn(&PnLiveControls) -> &AtomicU32, default: f32) -> f64 {
        let bits = self.live().map(|l| of(l).load(Relaxed));
        f64::from(bits.map_or(default, f32::from_bits))
    }

    fn live_bool(&self, of: fn(&PnLiveControls) -> &AtomicBool, default: bool) -> bool {
        self.live().map_or(default, |l| of(l).load(Relaxed))
    }

    /// Whether the pool of `t` is a sparse one, and its flags.
    fn pool_of(&self, pool: *const c_void) -> (bool, u32) {
        let (mut flags, mut sparse) = (0, 0);
        // SAFETY: a plain query about an address.
        let live = !pool.is_null()
            && unsafe { (self.host.images.pool_live)(pool, &mut flags, &mut sparse) } != 0;
        (live && sparse != 0, flags)
    }

    fn sparse_line(&self) -> String {
        let mut line = [0u8; 256];
        // SAFETY: room for the line, which ends in a zero.
        unsafe { (self.host.images.sparse_stats)(line.as_mut_ptr().cast(), line.len()) };
        let end = line.iter().position(|&b| b == 0).unwrap_or(line.len());
        String::from_utf8_lossy(&line[..end]).into_owned()
    }

    /// The image of a texture from a level on: a residency image when it is to have one. One that does not fit the sparse
    /// address space starts at a coarser level, whose finer ones are sampled from it, down to where it is to have none; then
    /// a dense one from there. Null: there is none.
    fn new_image(&self, a: &PnVkbNewImage, bytes: &mut PnVkbNewImageBytes) -> *mut PnTexImg {
        // SAFETY: as `pn_vkb_tex_image_new` documents.
        let (t, f) = unsafe { (&*a.t, &*a.f) };
        let (d, l) = (&t.d, &t.L);
        let base = a.base;
        let in_sparse = !t.mem.is_null() && self.pool_of(t.pool.cast()).0;
        let is_filled = in_sparse && filled(d, f.kind);
        let is_drawn = in_sparse && pn_tex_sparse_drawn(d, f.kind);
        let least = self.live_f32(|l| &l.sparse_res_mb_bits, 32.0) * MIB;
        let (mut level, mut asked, mut refused) = (base, 0, None);
        // SAFETY: a plain query.
        let residency = unsafe { (self.host.images.sparse_on)() } != 0;
        while residency
            && (is_filled || (level == 0 && is_drawn))
            && wants_residency(d, l, level, least)
        {
            match self.make(a, level, true, bytes) {
                Ok(mut im) => {
                    im.bfloor = if level > base { level } else { 0 };
                    im.bneed = asked;
                    if level > base {
                        static SAID: AtomicI32 = AtomicI32::new(0);
                        self.red(&SAID, 16, || {
                            format!(
                                "sparse texture serial {} {}x{} layers {} format {}: levels {base}-{} left out, the sparse address space is full ({})",
                                t.serial,
                                d.width,
                                d.height,
                                im.layers,
                                Hex(u64::from(d.format as u32)),
                                level - 1,
                                self.sparse_line()
                            )
                        });
                    }
                    return im.done();
                }
                Err(why) => {
                    refused = why;
                    if let Some(Refused::Full(bytes)) = why {
                        asked = bytes;
                    }
                    // Refused for another reason, or drawn into at level 0: no coarser start helps.
                    if !matches!(why, Some(Refused::Full(_))) || !is_filled {
                        level = base;
                        break;
                    }
                    level += 1;
                }
            }
        }
        let cap = self.live_f32(|l| &l.sparse_dense_mb_bits, 128.0) * MIB;
        let start = if is_filled {
            dense_floor(d, l, level, cap)
        } else {
            level
        };
        let capped = start > level;
        if capped {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.red(&SAID, 16, || {
                format!(
                    "sparse texture serial {} {}x{} layers {} format {}: no residency image; dense from level {start} (levels {level}-{} left out: {:.0} MiB from level {level}, {:.0} MiB from level {start}, DM_VK_SPARSE_RES dense_mb=)",
                    t.serial,
                    d.width,
                    d.height,
                    l.layers,
                    Hex(u64::from(d.format as u32)),
                    start - 1,
                    bytes_from(d, l, level) as f64 / MIB,
                    bytes_from(d, l, start) as f64 / MIB
                )
            });
        }
        let Ok(mut im) = self.make(a, start, false, bytes) else {
            return null_mut();
        };
        im.bfloor = if start > base { start } else { 0 };
        im.bneed = asked;
        // Not when residency may be had the next time: a finer start tries it again then.
        im.dcap = u8::from(capped && refused != Some(Refused::Now));
        if start > base && !capped {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.red(&SAID, 16, || {
                format!(
                    "sparse texture serial {} {}x{} format {}: dense from level {start} (levels {base}-{} left out: the sparse address space is full)",
                    t.serial,
                    d.width,
                    d.height,
                    Hex(u64::from(d.format as u32)),
                    start - 1
                )
            });
        }
        im.done()
    }

    /// One image from `base` on, with `residency` or dense; None in the error: there is none at all.
    fn make(
        &self,
        a: &PnVkbNewImage,
        base: u32,
        residency: bool,
        bytes: &mut PnVkbNewImageBytes,
    ) -> Result<Draft<'_>, Option<Refused>> {
        // SAFETY: as `pn_vkb_tex_image_new` documents.
        let (t, own_format) = unsafe { (&*a.t, &*a.f) };
        let mut im = self.describe(t, own_format, base).ok_or(None)?;
        if a.msaa_down {
            self.make_single(t, &mut im);
        }
        let buffer = t.d.target == target::BUFFER;
        let astc_asked = !residency && !buffer && self.choose_astc(a, t, own_format, &mut im);
        let mut plan = self.plan_image(t, &mut im, buffer);
        let tiles = tiled_levels(&t.d);
        if residency {
            self.residency_usage(t, &mut im, &mut plan, tiles.1)
                .map_err(Some)?;
        }
        let line = matches!(t.d.target, target::D1 | target::D1_ARRAY);
        if !residency && plan.kind == IMAGE_2D && !line && size_of_image(&im).is_cubes() {
            plan.flags |= CREATE_CUBES;
        }
        // A 3D texture is drawn into, read and written by slices, all of them layered or one at a time: 2D views of them.
        // Also one that is only sampled or a shader image: a compute pass reads or writes a volume one slice at a time
        // through a view that makes its target 2D (an 8x8x8 one read as unbound without this).
        if plan.kind == IMAGE_3D && im.usage & (USAGE_COLOR | USAGE_SAMPLED | USAGE_STORAGE) != 0 {
            plan.flags |= CREATE_2D_ARRAY_VIEWS;
        }
        let zeroed = self.may_share_zeroed(a, t, own_format, &im, residency);
        if zeroed {
            plan.flags |= CREATE_ALIAS;
        }
        // After the format list, which is learned by the texture's own size.
        if a.scale != 0 {
            (im.w, im.h) = (pn_tex_rs_dim(im.w, a.scale), pn_tex_rs_dim(im.h, a.scale));
            im.rsc = 1;
        }
        let family = (!zeroed && !residency && !buffer)
            .then(|| self.family(a, t, &im))
            .flatten();
        let (family, parked) = self.create(t, &mut im, &mut plan, family, residency, zeroed)?;
        let mut needs = MemoryRequirements::default();
        // SAFETY: the image just made.
        unsafe { (self.vk.image_requirements)(self.device(), im.img as u64, &mut needs) };
        // SAFETY: a plain query.
        let mut kind = unsafe { (self.host.memory_type)(needs.types, MEMORY_DEVICE_LOCAL, 0) };
        if kind == u32::MAX {
            // SAFETY: as above.
            kind = unsafe { (self.host.memory_type)(needs.types, 0, 0) };
        }
        if residency {
            self.bind_tiles(t, &mut im, &needs, kind, tiles)
                .map_err(Some)?;
            return Ok(im);
        }
        if parked {
            *bytes = parked_image_bytes(im.bytes);
        } else if self
            .bind(a, t, &mut im, &plan, &needs, kind, zeroed, family, bytes)
            .is_none()
        {
            self.starved(t.serial);
            return Err(None);
        }
        if astc_asked && im.astc_transcode != 0 {
            let plain = if im.bytes > 0 {
                size_of_image(&im).as_rgba8()
            } else {
                0
            };
            note_ok(!im.vpool.is_null(), plain.saturating_sub(im.bytes));
            self.astc_told();
        }
        self.say_large(t, &im, &needs);
        im.pool_fit = self.fits_pool(a, t, &needs).into();
        self.say_target(&im, &plan, &needs);
        Ok(im)
    }

    /// The image with everything known of it before Vulkan is asked.
    fn describe(&self, t: &PnNvnTexture, f: &PnFormatPlan, base: u32) -> Option<Draft<'_>> {
        static OFF: AtomicI32 = AtomicI32::new(0);
        static SHAPE: AtomicI32 = AtomicI32::new(0);
        let d = &t.d;
        let rows = if d.target == target::BUFFER {
            if self.live().is_some_and(|l| l.tbuf_mode.load(Relaxed) == 0) {
                self.red_once(&OFF, || {
                    format!(
                        "texture buffers are off (DM_VK_TBUF=0; first: serial {})",
                        t.serial
                    )
                });
                return None;
            }
            let rows = (f.kind < 3 && !is_compressed(f))
                .then(|| buffer_rows(d.width, f.bpb))
                .flatten()
                .filter(|&(w, h)| w.max(h) <= self.dev.max_image_2d);
            if rows.is_none() {
                self.red_once(&SHAPE, || {
                    format!(
                        "buffer texture serial {}: {} elements of format {} have no 2D-row image (first case)",
                        t.serial,
                        d.width,
                        Hex(u64::from(d.format as u32))
                    )
                });
                return None;
            }
            rows
        } else {
            None
        };
        let mut im = Draft::new(self)?;
        im.serial = t.serial;
        im.mem = t.mem;
        im.d = *d;
        im.L = t.L;
        im.f = *f;
        im.refs = 1;
        im.last_frame = self.frame();
        let mut stride = 0;
        // SAFETY: plain queries.
        let video = unsafe {
            im.last_fence = (self.host.images.fence_last)();
            (self.host.images.video)(im.mem.cast(), im.L.size, &mut stride)
        };
        if video != 0 {
            im.is_video = 1;
            im.d.flags |= flag::LINEAR;
            if im.d.stride == 0 {
                im.d.stride = if stride != 0 { stride } else { 7680 };
            }
            // before the levels left out: a video frame has one
            let whole = Size::new(d, t.L.layers, 0, rows);
            self.log(format!(
                "video texture serial {} {}x{}: mem={} size={} is_vid={video} vstride={} flags={}",
                im.serial,
                whole.w,
                whole.h,
                Ptr(im.mem.addr() as u64),
                im.L.size,
                im.d.stride,
                Hex(u64::from(im.d.flags as u32))
            ));
        }
        let pool: *const c_void = t.pool.cast();
        if self.pool_of(pool).0 {
            im.vpool = pool;
        }
        im.pool = pool;
        // SAFETY: plain queries; the count first, so a pool that goes in between is seen at the next check.
        unsafe {
            im.pfin = (self.host.images.pools_gone)();
            im.pgen = (self.host.images.pool_live)(pool, null_mut(), null_mut());
        }
        let size = Size::new(d, t.L.layers, base, rows);
        (im.w, im.h, im.depth) = (size.w, size.h, size.depth);
        (im.layers, im.levels, im.samples) = (size.layers, size.levels, size.samples);
        im.base = size.base;
        self.clamp_samples(t, &mut im);
        im.aspect = aspect(f.kind);
        Some(im)
    }

    /// Whether an uncompressed live image lies over the storage: its content would be the blocks'.
    fn has_plain_alias(&self, a: &PnVkbNewImage, mem: *const u8) -> bool {
        if mem.is_null() {
            return false;
        }
        let mut k = 0;
        // SAFETY: the cache's list, under its lock; it holds live images only.
        unsafe {
            let mut o = pn_tex_live_first(a.live, mem, &mut k);
            while let Some(other) = o.as_ref() {
                // (without a table the walk offers every live image)
                if other.mem == mem && !is_compressed(&other.f) {
                    return true;
                }
                o = pn_tex_live_next(a.live, o, mem, &mut k);
            }
        }
        false
    }

    /// Takes the ASTC format for a BCn texture that is to be encoded; whether it was asked at all.
    fn choose_astc(
        &self,
        a: &PnVkbNewImage,
        t: &PnNvnTexture,
        f: &PnFormatPlan,
        im: &mut PnTexImg,
    ) -> bool {
        let d = &t.d;
        let flat = !matches!(d.target, target::D1 | target::D1_ARRAY | target::D3);
        let large = !im.vpool.is_null() && t.L.size > ASTC_SPARSE_MAX;
        if im.is_video != 0
            || !flat
            || a.scale != 0
            || !a.may_astc
            || is_compressed(f)
            || !is_bcn(d.format)
            || large
            || !(a.bcn_as_astc || !self.dev.astc)
        {
            return false;
        }
        let reason = counted_bcn_astc_reason(
            d.format,
            d.target as u32,
            d.flags as u32,
            im.samples,
            !im.vpool.is_null(),
            self.has_plain_alias(a, t.mem),
            self.dev.astc,
        );
        let mem = t.mem.addr() as u64;
        let pool = t.pool.addr() as u64;
        if reason != PnBcnAstcReason::Ok {
            note_skip(reason as u32);
        } else if bl_has(if pool != 0 { pool } else { mem }) || (mem != 0 && bl_has(mem)) {
            note_skip(PN_TEX_ASTC_SKIP_BL);
        } else if !super::pn_vkb_astc_ready() {
            note_skip(PN_TEX_ASTC_SKIP_INIT);
        } else {
            // BC4 and BC5 have no sRGB
            let is_srgb = !matches!(d.format, 0x49 | 0x4B)
                && (f.srgb != 0 || raw_unorm_twin(f.view) != f.view);
            im.f = as_astc(f, is_srgb);
            im.astc_transcode = 1;
            return true;
        }
        self.astc_told();
        true
    }

    /// The summary of the encoder's decisions when it is due.
    fn astc_told(&self) {
        if let Some(line) = summary_due() {
            self.log(line);
            let detail = bcn_astc_skip_hist_summary();
            if !detail.is_empty() {
                self.log(format!("BCn->ASTC skip detail: {detail}"));
            }
        }
    }

    /// The image's usage and the formats its views may take, and what of the create info follows from them.
    fn plan_image(&self, t: &PnNvnTexture, im: &mut PnTexImg, buffer: bool) -> Plan {
        let astc = im.astc_transcode != 0;
        let f = im.f;
        // the texture's own flags: a video frame's are the image's
        let written = t.d.flags & flag::IMAGE != 0;
        im.usage = if astc {
            astc_usage(self.dev.astc_image)
        } else {
            let drawable = !is_compressed(&f) && !is_bcn(im.d.format);
            usage(self.image_features(f.vk), drawable, written)
        };
        // R8G8B8A8_UINT without compression: by the extension, which keeps the list, else without a list as DM_VK_UBWC=0
        let set = self.live().map_or(-1, |l| l.rgba8ui_plain.load(Relaxed));
        let uints = rgba8ui_no_compression(set, self.dev.plain_rgba8ui, f.vk);
        if uints {
            static SAID: AtomicU32 = AtomicU32::new(0);
            if let Some(n) = nth(&SAID) {
                self.log(format!(
                    "RGBA8UI_PLAIN: a {}x{} R8G8B8A8_UINT image made without UBWC ({}); {n} so far",
                    im.w,
                    im.h,
                    if self.dev.compression_control {
                        "compression control"
                    } else {
                        "no format list"
                    }
                ));
            }
        }
        let listed =
            astc || self.live_bool(|l| &l.ubwc, true) && (!uints || self.dev.compression_control);
        let views = if astc {
            Views::astc(self.dev.astc_image)
        } else {
            let learned = if listed && f.kind <= 2 {
                self.view_formats(f.vk, [im.w, im.h], written)
            } else {
                Vec::new()
            };
            let fetched = if buffer {
                pn_tex_class_twin(f.vk, i32::from(f.kind == 0), self.dev.raw_views)
            } else {
                0
            };
            Views::new(&f, !listed, &learned, fetched)
        };
        im.fl = views.formats;
        let raw = !astc && views.n > 1 && f.kind <= 2 && self.dev.raw_views && views.has_raw(f.vk);
        if raw && self.dev.compression_control {
            static SAID: AtomicU32 = AtomicU32::new(0);
            if let Some(n) = nth(&SAID) {
                self.log(format!(
                    "UBWC_RAWVIEW: a {}x{} image of format {} made uncompressed (its view list holds another texel layout); {n} so far",
                    im.w, im.h, f.vk
                ));
            }
        }
        let mut flags = if views.n != 0 || im.fl.any != 0 {
            IMAGE_MUTABLE_FORMAT
        } else {
            0
        };
        if astc && self.dev.astc_image {
            flags |= CREATE_BLOCK_VIEWS | CREATE_EXTENDED_USAGE;
        }
        // Image intent, and no storage use in the texture's own format (RGB9E5, R11G11B10 on some drivers) but in a listed
        // one (R32_UINT): storage use through that view.
        if im.usage & USAGE_STORAGE == 0 && written && listed && f.kind <= 2 {
            let n = im.fl.nx as usize;
            let stores = |x: &u32| self.image_features(*x as i32) & FEAT_STORAGE_IMAGE != 0;
            if im.fl.x[..n].iter().any(stores) {
                im.usage |= USAGE_STORAGE;
                flags |= CREATE_EXTENDED_USAGE;
            }
        }
        let stored = im.usage & USAGE_STORAGE != 0;
        let mixed = needs_no_compression(f.vk, stored, views.has_rgb9e5());
        if mixed && !raw && self.dev.compression_control {
            static SAID: AtomicU32 = AtomicU32::new(0);
            if let Some(n) = nth(&SAID) {
                self.log(format!(
                    "RGB9E5_NOCOMP: a {}x{} image of format {} made uncompressed (mixed R32_UINT/RGB9E5 storage); {n} so far",
                    im.w, im.h, f.vk
                ));
            }
        }
        let shadows = d16_array_no_compression(self.dev.plain_d16, f.vk, im.layers, im.usage);
        if shadows && self.dev.compression_control {
            static SAID: AtomicU32 = AtomicU32::new(0);
            if let Some(n) = nth(&SAID) {
                self.log(format!(
                    "D16_ARRAY_NOCOMP: a {}x{} image of {} layers made uncompressed (a sampled depth array); {n} so far",
                    im.w, im.h, im.layers
                ));
            }
        }
        Plan {
            flags,
            kind: if t.d.target == target::D3 {
                IMAGE_3D
            } else {
                IMAGE_2D
            },
            views,
            plain: (raw || mixed || shadows || uints) && self.dev.compression_control,
        }
    }

    /// Takes the usage the format has with sparse residency at this shape, or says what refuses it.
    fn residency_usage(
        &self,
        t: &PnNvnTexture,
        im: &mut PnTexImg,
        plan: &mut Plan,
        tiled: u32,
    ) -> Result<(), Refused> {
        static SEEN: [AtomicI32; 8] = [const { AtomicI32::new(0) }; 8];
        let f = im.f.vk;
        let flags = plan.flags | CREATE_SPARSE_BINDING | CREATE_SPARSE_RESIDENCY;
        let mut limits = ImageFormatProperties::default();
        // One that is drawn into keeps its attachment and storage use, or is no residency image.
        let sampled = filled(&t.d, im.f.kind);
        if sampled {
            im.usage &= !USAGE_STORAGE;
        }
        let mut ask = |usage| self.image_limits(f, IMAGE_2D, usage, flags, &mut limits);
        let first = ask(im.usage);
        let mut last = first;
        if first != 0 && sampled {
            im.usage &= !USAGE_COLOR;
            last = ask(im.usage);
        }
        let mut n = 0;
        if last == 0 && limits.layers >= im.layers && limits.levels >= im.levels {
            // SAFETY: a plain query for how many there are.
            unsafe {
                (self.vk.sparse_format_properties)(
                    self.dev.physical,
                    f,
                    IMAGE_2D,
                    1,
                    im.usage,
                    0,
                    &mut n,
                    null_mut(),
                );
            }
        }
        plan.flags = flags;
        if n != 0 && tiled > im.base {
            return Ok(());
        }
        // once per format, for eight of them
        let new = SEEN
            .iter()
            .find_map(|s| match s.compare_exchange(0, f, Relaxed, Relaxed) {
                Ok(_) => Some(true),
                Err(had) if had == f => Some(false),
                Err(_) => None,
            });
        if new == Some(true) {
            self.say_red(&format!(
                "VkFormat {f} (serial {}): no sparse residency at {}x{} x{} levels {}: format query {first}/{last} (layers {} levels {}), {n} sparse format properties, usage {}, flags {}{}, NVN tiled levels {tiled} from {}: dense images instead",
                t.serial,
                im.w,
                im.h,
                im.layers,
                im.levels,
                limits.layers,
                limits.levels,
                Hex(im.usage.into()),
                Hex(flags.into()),
                if plan.views.n != 0 { " (format list)" } else { "" },
                im.base
            ));
        }
        Err(Refused::Never)
    }

    fn image_limits(
        &self,
        format: i32,
        kind: i32,
        usage: u32,
        flags: u32,
        limits: &mut ImageFormatProperties,
    ) -> i32 {
        // SAFETY: a plain query with room for its answer.
        unsafe {
            (self.vk.image_format_properties)(
                self.dev.physical,
                format,
                kind,
                0,
                usage,
                flags,
                limits,
            )
        }
    }

    /// Whether the image is to share the zeroed memory of its create info until it is written: a large one of zeros.
    fn may_share_zeroed(
        &self,
        a: &PnVkbNewImage,
        t: &PnNvnTexture,
        f: &PnFormatPlan,
        im: &PnTexImg,
        residency: bool,
    ) -> bool {
        if !a.zeroed {
            return false;
        }
        if a.no_aliasing {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                self.log(
                    "image memory aliasing (zero-shared/family) disabled by HAL quirk".to_owned(),
                );
            }
            return false;
        }
        let most = self.live_f32(|l| &l.zshare_max_mb_bits, -1.0) as i64;
        let shown = flag::LINEAR | flag::LINEAR_RENDER_TARGET | flag::DISPLAY;
        self.live_bool(|l| &l.zshare, true)
            && a.scale == 0
            && pn_mem_zshare_candidate(
                t.L.size,
                ZEROED_MIN,
                pn_mem_zshare_max(f.kind >= 3, a.zeroed_big_color, most),
                residency,
                im.samples,
                t.d.target == target::D3,
                is_compressed(&im.f),
                t.d.flags & shown != 0,
            )
    }

    /// The largest size among the live descriptions at the texture's address, when they are of several: its image shares
    /// their allocation. Only colour, and only where images can be made uncompressed: its aliases of other sizes read and
    /// write the same plain bytes, where a compressed one would read the metadata another size left.
    fn family(&self, a: &PnVkbNewImage, t: &PnNvnTexture, im: &PnTexImg) -> Option<(u32, u32)> {
        let d = &t.d;
        let one = im.levels == 1 && im.layers == 1 && im.samples == 1 && im.base == 0;
        let shape = |pool_flags, sparse| {
            pn_mem_if_shape(
                d.target as u32,
                d.flags as u32,
                d.depth,
                d.levels,
                d.samples as u32,
                d.stride,
                t.has_layout.into(),
                1,
                pool_flags,
                sparse,
            ) != 0
        };
        // SAFETY: the cache's census, under its lock, or null.
        let any = || unsafe { pn_mem_if_census_len(a.families) } != 0;
        if a.no_aliasing
            || a.scale != 0
            || im.is_video != 0
            || im.f.kind > 2
            || !self.dev.compression_control
            || !self.dev.families
            || !any()
            || !one
            || t.pool.is_null()
            || !shape(u32::MAX, 0)
        {
            return None;
        }
        let (mut flags, mut sparse) = (0, 0);
        // SAFETY: a plain query about an address.
        if unsafe { (self.host.images.pool_live)(t.pool.cast(), &mut flags, &mut sparse) } == 0
            || !shape(flags, sparse)
        {
            return None;
        }
        let (mut w, mut h) = (0, 0);
        let pool = t.pool.addr() as u64;
        // SAFETY: as above, with room for the answer.
        let found = unsafe {
            pn_mem_if_family(
                a.families,
                pool,
                t.off,
                d.format as u32,
                im.w,
                im.h,
                &mut w,
                &mut h,
            )
        };
        (found != 0).then_some((w, h))
    }

    /// Creates the image (or reuses a parked exact match), without the usage the driver does not
    /// take; returns the family it may still join and whether the image came from [`super::park`].
    fn create(
        &self,
        t: &PnNvnTexture,
        im: &mut Draft,
        plan: &mut Plan,
        mut family: Option<(u32, u32)>,
        residency: bool,
        zeroed: bool,
    ) -> CreateResult {
        let mut limits = ImageFormatProperties::default();
        for less in [
            USAGE_STORAGE,
            USAGE_COLOR | USAGE_DEPTH,
            USAGE_COLOR | USAGE_DEPTH,
        ] {
            if self.image_limits(im.f.vk, plan.kind, im.usage, plan.flags, &mut limits) == 0 {
                break;
            }
            im.usage &= !less;
        }
        if im.astc_transcode != 0 && im.usage & USAGE_STORAGE == 0 {
            // the encoder writes a buffer that is copied: no view as blocks
            plan.flags &= !(CREATE_BLOCK_VIEWS | CREATE_EXTENDED_USAGE);
            plan.views.n = 2;
        }
        im.cflags = plan.flags;
        im.nvf = plan.views.n;
        im.vf = plan.views.list.map(|f| f as i32);
        if super::park::can_take_parked(
            residency,
            family.is_some(),
            plan.plain,
            zeroed,
            im.depth,
            super::lifetime::lock_free_pressed(),
            super::park::is_enabled(),
        ) {
            let key = super::park::ImageParkKey {
                vk_format: im.f.vk,
                width: im.w,
                height: im.h,
                mips: im.levels,
                layers: im.layers,
                samples: im.samples,
                tiling: 0,
                usage: im.usage,
                flags: plan.flags,
                image_type: plan.kind,
            };
            let view_list = super::park::ImageParkViewList::from_slice(im.nvf, &im.vf);
            if let Some(parked) = super::park::park_try_take(self, &key, &view_list, zeroed, false)
            {
                im.img = parked.img as *mut _;
                im.m = parked.mem;
                im.bytes = parked.bytes;
                return Ok((None, true));
            }
        }
        let size = [im.w, im.h];
        let mut made = self.create_image(im, plan, size, plan.plain || family.is_some());
        if made.is_err() && family.is_some() {
            family = None; // not uncompressed
            made = self.create_image(im, plan, size, plan.plain);
        }
        match made {
            Ok(img) => {
                im.img = img as *mut _;
                if self.dev.compression_control && (plan.plain || family.is_some()) {
                    super::park::park_mark_plain(img);
                }
                Ok((family, false))
            }
            Err(r) if residency => {
                static SAID: AtomicI32 = AtomicI32::new(0);
                self.red_once(&SAID, || {
                    format!(
                        "sparse residency image of serial {}: vkCreateImage {r}: dense images instead",
                        t.serial
                    )
                });
                Err(Some(Refused::Now))
            }
            Err(r) => {
                self.say_red(&format!(
                    "texture serial {} {}x{}x{} format {} (VkFormat {}) levels {} layers {} samples {}: vkCreateImage {r}",
                    t.serial,
                    im.w,
                    im.h,
                    im.depth,
                    Hex(u64::from(t.d.format as u32)),
                    im.f.vk,
                    im.levels,
                    im.layers,
                    im.samples
                ));
                if r == OUT_OF_HOST_MEMORY || r == OUT_OF_DEVICE_MEMORY {
                    self.starved(t.serial);
                }
                Err(None)
            }
        }
    }

    /// `vkCreateImage` for the image at this size; `plain`: without lossless compression.
    fn create_image(
        &self,
        im: &PnTexImg,
        plan: &Plan,
        [w, h]: [u32; 2],
        plain: bool,
    ) -> Result<u64, i32> {
        let control = CompressionInfo {
            flags: COMPRESSION_DISABLED,
            ..Default::default()
        };
        let control: *const c_void = if plain {
            from_ref(&control).cast()
        } else {
            null()
        };
        let list = FormatListInfo {
            next: control,
            count: plan.views.n,
            formats: plan.views.list.as_ptr().cast(),
            ..Default::default()
        };
        let info = ImageInfo {
            next: if plan.views.n != 0 {
                from_ref(&list).cast()
            } else {
                control
            },
            flags: plan.flags,
            image_type: plan.kind,
            format: im.f.vk,
            extent: [w, h, im.depth],
            levels: im.levels,
            layers: im.layers,
            samples: im.samples,
            usage: im.usage,
            layout: LAYOUT_UNDEFINED,
            ..Default::default()
        };
        Vk::make(self.device(), self.vk.create_image, &info)
    }

    /// A residency image's address space and tiles.
    fn bind_tiles(
        &self,
        t: &PnNvnTexture,
        im: &mut PnTexImg,
        needs: &MemoryRequirements,
        kind: u32,
        (tile, tiled): ([u32; 3], u32),
    ) -> Result<(), Refused> {
        let host = &self.host.images;
        // Each tile's memory is a run of 64 KiB.
        if kind == u32::MAX || needs.alignment == 0 || 0x10000 % needs.alignment != 0 {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.red_once(&SAID, || {
                format!(
                    "sparse residency image of serial {}: memory alignment {}, type {kind}: dense images instead",
                    t.serial, needs.alignment
                )
            });
            return Err(Refused::Now);
        }
        // SAFETY: the image just made, and what was taken for it.
        unsafe {
            if (host.sparse_take)(needs.size) == 0 {
                return Err(Refused::Full(needs.size));
            }
            im.rs = (host.sparse_new)(
                im.img as u64,
                kind,
                im.w,
                im.h,
                im.levels,
                im.layers,
                tile[0],
                tile[1],
                tiled - im.base,
            );
            if im.rs.is_null() {
                (host.sparse_give)(needs.size);
                return Err(Refused::Now);
            }
        }
        im.va = needs.size;
        (im.rs_tw, im.rs_th) = (tile[0], tile[1]);
        static SAID: AtomicI32 = AtomicI32::new(0);
        if SAID.fetch_add(1, Relaxed) < 32 {
            self.log(format!(
                "sparse residency image: serial {} {}x{} layers {} levels {}+{} format {}, tiles {}x{}, {} levels by tile, {:.0} MiB of address space ({})",
                t.serial,
                im.w,
                im.h,
                im.layers,
                im.base,
                im.levels,
                Hex(u64::from(t.d.format as u32)),
                tile[0],
                tile[1],
                // SAFETY: the tiles just made.
                unsafe { (host.sparse_tiled)(im.rs) },
                needs.size as f64 / MIB,
                self.sparse_line()
            ));
        }
        Ok(())
    }

    /// The memory of an image that is not one of tiles. None: there is none.
    #[allow(clippy::too_many_arguments)] // one step of `make`
    fn bind(
        &self,
        a: &PnVkbNewImage,
        t: &PnNvnTexture,
        im: &mut PnTexImg,
        plan: &Plan,
        needs: &MemoryRequirements,
        kind: u32,
        zeroed: bool,
        family: Option<(u32, u32)>,
        bytes: &mut PnVkbNewImageBytes,
    ) -> Option<()> {
        let host = &self.host.images;
        let has_type = kind != u32::MAX;
        let zeroed = zeroed && has_type && self.bind_zeroed(t, im, plan, needs, kind, bytes);
        let mut grew = 0;
        let mut joined = false;
        if let Some(largest) = family.filter(|_| has_type) {
            (joined, grew) = self.bind_family(t, im, plan, needs, kind, largest);
        }
        if im.m.dm.is_null() {
            // SAFETY: the image just made, which is bound to nothing yet.
            let r = unsafe {
                let needs = from_ref(needs).cast();
                (host.bind_own)(im.img as u64, kind, needs, &mut im.m)
            };
            if r != 0 {
                self.say_red(&format!(
                    "texture serial {}: {} bytes of image memory not allocated ({r}; {:.0} MiB in {} images, {} image allocations, at most {} allocations)",
                    t.serial,
                    needs.size,
                    a.cache_bytes as f64 / MIB,
                    a.cache_images,
                    // SAFETY: a plain query.
                    unsafe { (host.allocations)() },
                    self.dev.max_allocations
                ));
                return None;
            }
        }
        let allocated = if joined {
            grew
        } else if zeroed {
            if bytes.made != 0 { needs.size } else { 0 }
        } else {
            // a family allocation the table had no room for is this image's own
            im.bytes = if grew != 0 { grew } else { needs.size };
            bytes.own = im.bytes;
            bytes.made = im.bytes;
            im.bytes
        };
        if allocated != 0 {
            // SAFETY: a plain note.
            unsafe { (host.grew)(allocated) };
        }
        Some(())
    }

    /// Binds to the zeroed memory of its create info; whether it shares it. The key: everything two images must have in
    /// common to alias consistently.
    fn bind_zeroed(
        &self,
        t: &PnNvnTexture,
        im: &mut PnTexImg,
        plan: &Plan,
        needs: &MemoryRequirements,
        kind: u32,
        bytes: &mut PnVkbNewImageBytes,
    ) -> bool {
        #[repr(C)]
        struct Key {
            info: [u32; 12],
            views: [u32; PN_TEX_LISTED as usize],
            needs: [u64; 2],
        }
        const { assert!(size_of::<Key>() <= PN_MEM_ZSHARE_KEY_MAX) };
        let key = Key {
            info: [
                plan.flags,
                im.f.vk as u32,
                plan.kind as u32,
                im.w,
                im.h,
                im.depth,
                im.levels,
                im.layers,
                im.samples,
                im.usage,
                kind,
                plan.views.n,
            ],
            views: plan.views.list,
            needs: [needs.size, needs.alignment],
        };
        let mut fresh = 0;
        // SAFETY: the image just made, a key without padding and room for the answers.
        let r = unsafe {
            (self.host.images.bind_zeroed)(
                im.img as u64,
                kind,
                from_ref(needs).cast(),
                from_ref(&key).cast(),
                size_of::<Key>() as u32,
                &mut im.m,
                &mut fresh,
            )
        };
        // Refused, or without room in the table: the image has memory of its own.
        if r != 0 || im.m.z == 0 {
            return false;
        }
        bytes.made = if fresh != 0 { needs.size } else { 0 };
        static SAID: AtomicI32 = AtomicI32::new(0);
        if SAID.fetch_add(1, Relaxed) < 32 {
            self.log(format!(
                "zero-shared image: texture serial {} {}x{} layers {} levels {} format {} flags {}: {:.1} MiB of zeroed memory {} (memory of its own at its first write)",
                t.serial,
                im.w,
                im.h,
                im.layers,
                im.levels,
                Hex(u64::from(t.d.format as u32)),
                Hex(u64::from(t.d.flags as u32)),
                needs.size as f64 / MIB,
                if fresh != 0 {
                    "made for its create info"
                } else {
                    "shared with images of the same create info"
                }
            ));
        }
        true
    }

    /// Binds to its family's allocation, made at its first image as large as the largest of its descriptions needs;
    /// whether it did, and the bytes allocated.
    fn bind_family(
        &self,
        t: &PnNvnTexture,
        im: &mut PnTexImg,
        plan: &Plan,
        needs: &MemoryRequirements,
        kind: u32,
        largest: (u32, u32),
    ) -> (bool, u64) {
        #[repr(C)]
        struct Key {
            pool: [u64; 3],
            info: [u32; 6],
            views: [u32; PN_TEX_LISTED as usize],
        }
        const { assert!(size_of::<Key>() <= PN_MEM_IF_KEY_MAX) };
        let mut whole = needs.size;
        if largest != (im.w, im.h)
            && let Ok(probe) = self.create_image(im, plan, [largest.0, largest.1], true)
        {
            let mut of = MemoryRequirements::default();
            // SAFETY: an image made to be asked.
            unsafe {
                (self.vk.image_requirements)(self.device(), probe, &mut of);
                (self.vk.destroy_image)(self.device(), probe, null());
            }
            if of.types >> kind & 1 != 0 {
                whole = whole.max(of.size);
            }
        }
        let key = Key {
            pool: [t.pool.addr() as u64, im.pgen, t.off as u64],
            info: [
                t.d.format as u32,
                im.f.vk as u32,
                im.usage,
                plan.flags,
                kind,
                plan.views.n,
            ],
            views: plan.views.list,
        };
        let (mut fresh, mut grew) = (0, 0);
        // SAFETY: the image just made, a key without padding and room for the answers.
        let r = unsafe {
            (self.host.images.bind_family)(
                im.img as u64,
                kind,
                from_ref(needs).cast(),
                whole,
                from_ref(&key).cast(),
                size_of::<Key>() as u32,
                &mut im.m,
                &mut fresh,
                &mut grew,
            )
        };
        if r != 0 || im.m.fam == 0 {
            return (false, grew);
        }
        static SAID: AtomicI32 = AtomicI32::new(0);
        if SAID.fetch_add(1, Relaxed) < 32 {
            self.log(format!(
                "image family: texture serial {} {}x{} format {} at pool {} + {}: {} ({:.1} MiB; the family's largest description {}x{}; uncompressed) (DM_VK_IMG_FAMILY)",
                t.serial,
                im.w,
                im.h,
                Hex(u64::from(t.d.format as u32)),
                Ptr(t.pool.addr() as u64),
                Hex(t.off as u64),
                if fresh != 0 {
                    "made the family's allocation"
                } else {
                    "bound to the family's allocation"
                },
                if fresh != 0 { grew } else { needs.size } as f64 / MIB,
                largest.0,
                largest.1
            ));
        }
        (true, grew)
    }

    /// A texture of more samples than the device draws with is made with the most it has: not made, all that is drawn into
    /// it was lost. Its passes and pipelines follow the image's count, a resolve reads all of its samples; a shader that
    /// reads one past the last reads outside the image. The first few are named in the log.
    fn clamp_samples(&self, t: &PnNvnTexture, im: &mut PnTexImg) {
        static SAID: AtomicI32 = AtomicI32::new(0);
        let made = made_samples(im.samples, self.dev.sample_counts);
        if made == im.samples {
            return;
        }
        if SAID.fetch_add(1, Relaxed) < 8 {
            self.log(format!(
                "{}x multisampled texture serial {} {}x{} format {}: its image has {made} samples, the most of this device",
                im.samples,
                t.serial,
                im.w,
                im.h,
                Hex(u64::from(t.d.format as u32))
            ));
        }
        im.samples = made;
    }

    /// A 2x texture's image made with one sample (`DM_VK_MSAA_DOWN`): the first few are named in the log.
    fn make_single(&self, t: &PnNvnTexture, im: &mut PnTexImg) {
        static SAID: AtomicI32 = AtomicI32::new(0);
        im.samples = 1;
        if SAID.fetch_add(1, Relaxed) < 8 {
            self.log(format!(
                "2x multisampled texture serial {} {}x{} format {}: its image has one sample (DM_VK_MSAA_DOWN)",
                t.serial,
                im.w,
                im.h,
                Hex(u64::from(t.d.format as u32))
            ));
        }
    }

    /// Large images, for memory walls (`DM_VK_BIGIMG_MB`).
    fn say_large(&self, t: &PnNvnTexture, im: &PnTexImg, needs: &MemoryRequirements) {
        static SAID: AtomicI32 = AtomicI32::new(0);
        let least = (self.live_f32(|l| &l.bigimg_mb_bits, 64.0) * MIB) as u64;
        if needs.size < least || SAID.fetch_add(1, Relaxed) >= 32 {
            return;
        }
        self.log(format!(
            "large image: texture serial {} {}x{}x{} layers {} levels {} (base {}) samples {} format {} target {} flags {}: {:.1} MiB of image memory (storage {:.1} MiB at {}, pool flags {})",
            t.serial,
            im.w,
            im.h,
            im.depth,
            im.layers,
            im.levels,
            im.base,
            im.samples,
            Hex(u64::from(t.d.format as u32)),
            t.d.target,
            Hex(u64::from(t.d.flags as u32)),
            needs.size as f64 / MIB,
            t.L.size as f64 / MIB,
            Ptr(t.mem.addr() as u64),
            Hex(self.pool_of(t.pool.cast()).1.into())
        ));
    }

    /// Whether the image could be bound on its storage in the pool: the memory type the pools use, a size within the
    /// storage, its offset aligned as the image needs. Only measured (`vka_tex_alias_stats`).
    fn fits_pool(&self, a: &PnVkbNewImage, t: &PnNvnTexture, needs: &MemoryRequirements) -> bool {
        let mut offset = 0;
        !t.mem.is_null()
            && a.guest_type < 32
            && needs.types >> a.guest_type & 1 != 0
            && needs.size <= t.L.size
            // SAFETY: a plain query with room for its answer. No buffer is asked for: the GPU will not read there.
            && unsafe {
                let at = t.mem.addr() as u64;
                (self.host.images.placed)(at, t.L.size.max(1), null_mut(), &mut offset, null_mut())
            } != 0
            && needs.alignment != 0
            && offset % needs.alignment == 0
    }

    /// The first render targets: Adreno's compression shows as room for its metadata.
    fn say_target(&self, im: &PnTexImg, plan: &Plan, needs: &MemoryRequirements) {
        static SAID: AtomicI32 = AtomicI32::new(0);
        let target = im.usage & (USAGE_COLOR | USAGE_DEPTH) != 0;
        if !target
            || im.w < 1024
            || im.levels != 1
            || im.layers != 1
            || SAID.fetch_add(1, Relaxed) >= 6
        {
            return;
        }
        self.log(format!(
            "target {}x{} VkFormat {}{}: {} bytes ({:.2} a texel)",
            im.w,
            im.h,
            im.f.vk,
            if plan.views.n != 0 {
                " (format list)"
            } else if plan.flags != 0 {
                " (mutable)"
            } else {
                ""
            },
            needs.size,
            needs.size as f64 / (f64::from(im.w) * f64::from(im.h))
        ));
    }

    /// Whether the texture `t` of format `f` sees the storage through the live image `im`: one of its shape and storage
    /// whose views take its formats. Textures of one memory and shape are one storage, so a clear through one and a present
    /// through another meet. Not a texture of another format whose list lacks it, which gets an image of its own: shared
    /// without the format its views fell back to the image's (Donkey Kong Bananza's R11G11B10 HDR target over an RGBA8
    /// texture's memory was drawn and sampled as RGBA8). The pair is learned (`learn`; `run`: for this run only), so images
    /// made from then on take it. Not block-compressed ones of two formats: BC1 and BC4 blocks have one size, but no view
    /// reads one as the other.
    pub(super) fn shares(
        &self,
        im: &PnTexImg,
        mem: *const u8,
        d: &PnNvnTexDesc,
        f: &PnFormatPlan,
        learn: bool,
        run: bool,
    ) -> bool {
        let shape = |d: &PnNvnTexDesc| (d.target, d.width, d.height, d.depth, d.levels, d.samples);
        if im.mem != mem || shape(&im.d) != shape(d) {
            return false;
        }
        let own = &im.f;
        if own.vk == f.vk {
            return true;
        }
        let plain = |f: &PnFormatPlan| f.kind <= 2 && !is_compressed(f);
        if !plain(own) || !plain(f) || own.bpb != f.bpb {
            return false;
        }
        let takes = |v: i32| im.fl.has(own.vk as u32, v as u32);
        let (stored, viewed) = (takes(f.vk), takes(f.view));
        if (stored && viewed) || !learn {
            return stored && viewed;
        }
        // by the texture's size, which a scaled image's is not
        let size = if im.rsc != 0 {
            [im.d.width, im.d.height]
        } else {
            [im.w, im.h]
        };
        let mut learned = !stored && self.learn_view(own.vk, f.vk, size, run);
        if !viewed && f.view != f.vk {
            learned |= self.learn_view(own.vk, f.view, size, run);
        }
        self.say_apart(im, f.vk, learned);
        false
    }

    /// Once for each pair of formats, sixteen of them.
    fn say_apart(&self, im: &PnTexImg, other: i32, learned: bool) {
        static SEEN: std::sync::Mutex<Vec<(i32, i32)>> = std::sync::Mutex::new(Vec::new());
        let mut seen = super::lock(&SEEN);
        let pair = (im.f.vk, other);
        if seen.len() == 16 || seen.contains(&pair) {
            return;
        }
        seen.push(pair);
        self.log(format!(
            "textures of VkFormat {} and {other} over the same memory ({}x{}): separate images, the first's format list cannot take the second{}",
            im.f.vk,
            im.w,
            im.h,
            if learned {
                " (learned: images of the first format and this size made from now on, and in the next runs, take it and are shared)"
            } else {
                ""
            }
        ));
    }
}

fn parked_image_bytes(bytes: u64) -> PnVkbNewImageBytes {
    PnVkbNewImageBytes {
        own: bytes,
        made: 0,
    }
}

fn is_compressed(f: &PnFormatPlan) -> bool {
    f.bw > 1 || f.bh > 1
}

/// `NVN_FORMAT_RGB_DXT1` to `NVN_FORMAT_BPTC_UFLOAT`.
fn is_bcn(nvn: i32) -> bool {
    (0x41..=0x50).contains(&nvn)
}

fn size_of_image(im: &PnTexImg) -> Size {
    Size {
        w: im.w,
        h: im.h,
        depth: im.depth,
        layers: im.layers,
        levels: im.levels,
        samples: im.samples,
        base: im.base,
    }
}

/// Makes the image of a texture, from C's heap; null = there is none. `bytes` takes what it added to the cache.
///
/// # Safety
///
/// `a` is what it says, called under the cache's lock; `bytes` has room for the answer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_image_new(
    a: *const PnVkbNewImage,
    bytes: *mut PnVkbNewImageBytes,
) -> *mut PnTexImg {
    // SAFETY: as documented.
    let (a, bytes) = unsafe { (&*a, &mut *bytes) };
    *bytes = PnVkbNewImageBytes::default();
    let im = tex().map_or(null_mut(), |t| t.new_image(a, bytes));
    if !im.is_null() {
        super::lifetime::bump_image_epoch();
    }
    im
}

/// Whether the texture `t` of format `f` sees its storage through the live image `im`. `learn`: a pair of formats that
/// keeps them apart is learned, `run`: for this run only.
///
/// # Safety
///
/// `im`, `t` and `f` are what they say; under the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_shares(
    im: *const PnTexImg,
    t: *const PnNvnTexture,
    f: *const PnFormatPlan,
    learn: bool,
    run: bool,
) -> bool {
    // SAFETY: as documented.
    let (im, t, f) = unsafe { (&*im, &*t, &*f) };
    tex().is_some_and(|x| x.shares(im, t.mem, &t.d, f, learn, run))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn can_take_parked_rejects_zeroed_and_ineligible_images() {
        assert!(super::super::park::can_take_parked(
            false, false, false, false, 1, false, true
        ));
        assert!(!super::super::park::can_take_parked(
            true, false, false, false, 1, false, true
        ));
        assert!(!super::super::park::can_take_parked(
            false, true, false, false, 1, false, true
        ));
        assert!(!super::super::park::can_take_parked(
            false, false, true, false, 1, false, true
        ));
        assert!(!super::super::park::can_take_parked(
            false, false, false, true, 1, false, true
        ));
        assert!(!super::super::park::can_take_parked(
            false, false, false, false, 4, false, true
        ));
        assert!(!super::super::park::can_take_parked(
            false, false, false, false, 1, true, true
        ));
        assert!(!super::super::park::can_take_parked(
            false, false, false, false, 1, false, false
        ));
    }

    #[test]
    fn parked_image_bytes_counts_own_without_new_allocation() {
        let out = parked_image_bytes(4 * 1024 * 1024);
        assert_eq!(out.own, 4 * 1024 * 1024);
        assert_eq!(out.made, 0);
    }
}
