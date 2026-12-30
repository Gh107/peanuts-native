// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Buffer textures (`NVN_TEXTURE_TARGET_BUFFER`). On NVN one is a typed view of a pool's memory, read through a texture
//! handle; the library's binding records say how a shader takes it:
//!
//! - a texel buffer descriptor (uniform, or storage for an image slot): a `VkBufferView` over the placed guest memory, the
//!   segment's own buffer (`vka_mem.c`), so it reads and writes the memory itself, in GPU order ([`pn_vkb_tbuf_view`]).
//!   Views are made again once a segment's buffer is destroyed.
//! - a sampled image: the translator reads a 1D fetch it cannot tell from a buffer read as 2D rows (`rt_texture::tbuf`), or
//!   as a 1D image. Vulkan cannot sample a buffer through an image descriptor, so the buffer is copied into an image on the
//!   GPU, from the same guest memory, outside the render pass and between full barriers: at its first use in a frame and
//!   again after a GPU write into its memory was recorded ([`pn_vkb_tbuf_wrote`]), so it reads what the work before it
//!   wrote.
//!
//! Unreal Engine 5 reads its per-object data in vertex shaders this way (Orbitals: the title screen's one plane read zeros
//! and was never drawn, the background stayed black). Not done: a buffer texture bound as a storage image (its writes would
//! have to go back to the memory); it reads and writes nothing (logged).

use super::lifetime::cache;
use super::registry::pn_vkb_reg_buffer;
use super::vk::*;
use super::{Tex, lock, tex};
use crate::diag::cfmt::Hex;
use crate::diag::{PN_VKB_READ_COPY, PN_VKB_READ_TEXEL, PN_VKB_READ_TEXEL_RW, pn_vkb_overlap_read};
use rt_texture::format::PnFormatPlan;
use rt_texture::live_images::{pn_tex_live_first, pn_tex_live_next};
use rt_texture::serial_map::pn_tex_map_get;
use rt_texture::tbuf::{
    Extent, Kept, PN_TEX_TBUF_ROW, Shape, extent, img_class_match, img_fits, keep_pass_candidate,
    rows, shape,
};
use rt_texture::texel_buffers::pn_tex_tbuf_img_choice;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::{from_ref, null};
use std::sync::atomic::{
    AtomicI32, AtomicU32, AtomicUsize,
    Ordering::{Relaxed, SeqCst},
};
use std::sync::{LazyLock, Mutex};

/// A buffer texture as the game registered it. A texel buffer has no sRGB decode: it is read in `f.vk`.
#[derive(Default)]
struct BufferTexture {
    addr: u64,
    elems: u32,
    nvn_format: i32,
    f: PnFormatPlan,
}

impl BufferTexture {
    fn size(&self) -> u64 {
        u64::from(self.elems) * u64::from(self.f.bpb)
    }
}

#[derive(PartialEq)]
struct ViewKey {
    buffer: u64,
    offset: u64,
    range: u64,
    format: i32,
}

#[derive(PartialEq)]
struct ImageKey {
    addr: u64,
    elems: u32,
    nvn_format: i32,
    shape: Shape,
}

#[derive(Clone, Copy)]
struct Image {
    image: u64,
    memory: u64,
    view: u64,
    bytes: u64,
    width: u32,
    /// The frame its last copy was recorded in, 0 = none.
    copied: u64,
    laid_out: bool,
    /// The GPU wrote the memory since.
    dirty: bool,
}

#[derive(Default)]
struct Buffers {
    views: Kept<ViewKey, u64, 256>,
    /// The host's `segments` when the views were made.
    segments: u32,
    images: Kept<ImageKey, Image, 256>,
}

static BUFFERS: LazyLock<Mutex<Buffers>> = LazyLock::new(Mutex::default);
/// `images`' length, read without the lock by every GPU write.
static IMAGES: AtomicUsize = AtomicUsize::new(0);

pub(super) unsafe extern "C" fn destroy_view(view: *mut c_void) {
    if let Some(t) = tex() {
        // SAFETY: a view of this device the GPU is done with.
        unsafe { (t.vk.destroy_buffer_view)(t.device(), view as u64, null()) }
    }
}

/// Lets go of what of an image was made.
fn destroy(t: &Tex, x: &Image) {
    for (made, destroy) in [
        (x.view, t.vk.destroy_image_view),
        (x.image, t.vk.destroy_image),
        (x.memory, t.vk.free_memory),
    ] {
        if made != 0 {
            // SAFETY: made by this device, in use by nothing.
            unsafe { destroy(t.device(), made, null()) }
        }
    }
}

unsafe extern "C" fn destroy_image(image: *mut c_void) {
    // SAFETY: the box `retire_image` gave up.
    let image = unsafe { Box::from_raw(image.cast::<Image>()) };
    if let Some(t) = tex() {
        destroy(t, &image);
    }
}

fn retire_image(t: &Tex, x: Image) {
    t.retire(destroy_image, Box::into_raw(Box::new(x)).cast());
}

/// `DM_VK_TBUF` (live, A/B): 1 (default) binds buffer textures as above, 2 leaves the storage texel buffers unbound (shaders
/// read buffer textures but write none), 0 binds none.
fn mode(t: &Tex) -> i32 {
    t.live().map_or(1, |l| l.tbuf_mode.load(Relaxed))
}

/// Buffer texture `id` into `b`: in place, a copy of what the host just wrote field by field would stall every binding.
fn texture(t: &Tex, id: i32, b: &mut BufferTexture) -> bool {
    static ODD: AtomicI32 = AtomicI32::new(0);
    // SAFETY: there is room for all.
    let known = unsafe { pn_vkb_reg_buffer(id, &mut b.addr, &mut b.elems, &mut b.nvn_format) };
    if !known || b.elems == 0 {
        return false;
    }
    let Some(f) = t.format(b.nvn_format) else {
        return false;
    };
    b.f = f;
    if (b.f.bw, b.f.bh) != (1, 1) || b.f.kind >= 3 || b.f.bpb == 0 {
        t.red_once(&ODD, || {
            format!(
                "buffer texture of NVN format {}: not a plain colour format, not bound",
                Hex(b.nvn_format as u32 as u64)
            )
        });
        return false;
    }
    true
}

/// The `VkBuffer` over the first `len` bytes of `b` and their offset in it, None when no buffer holds them all.
fn placed(t: &Tex, b: &BufferTexture, len: u64) -> Option<(u64, u64)> {
    let (mut buffer, mut offset) = (0, 0);
    // SAFETY: room for a handle and an offset.
    let run = unsafe { (t.host.gpu_run)(b.addr, len, &mut buffer, &mut offset) };
    (run >= len).then_some((buffer, offset))
}

fn not_placed(t: &Tex, id: i32, b: &BufferTexture, bound_as: &str) {
    static SAID: AtomicI32 = AtomicI32::new(0);
    t.red(&SAID, 8, || {
        let mut text = [0 as c_char; 400];
        // SAFETY: the host writes a NUL-terminated text of at most this size.
        let text = unsafe {
            (t.host.describe_memory)(b.addr, text.as_mut_ptr(), text.len());
            CStr::from_ptr(text.as_ptr()).to_string_lossy()
        };
        format!(
            "buffer texture ID {id} ({} elements, format {}) at {}: its {} bytes are not in placed guest memory, it is not bound as a {bound_as} ({text})",
            b.elems,
            Hex(b.nvn_format as u32 as u64),
            Hex(b.addr),
            b.size()
        )
    });
}

/// The `VkBufferView` of buffer texture `id` over its guest memory; 0 = none (logged). `writes`: a storage texel buffer, whose
/// memory the shader may store into.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tbuf_view(id: c_int, writes: bool) -> u64 {
    static CUT: AtomicI32 = AtomicI32::new(0);
    static UNALIGNED: AtomicI32 = AtomicI32::new(0);
    static NO_USE: AtomicI32 = AtomicI32::new(0);
    static FAILED: AtomicI32 = AtomicI32::new(0);
    static FIRST: AtomicI32 = AtomicI32::new(0);
    let Some(t) = tex() else {
        return 0;
    };
    let mode = mode(t);
    if mode == 0 || writes && mode == 2 {
        return 0;
    }
    let mut b = BufferTexture::default();
    if !texture(t, id, &mut b) {
        return 0;
    }
    let max = t.dev.max_texel_elements;
    if max < b.elems {
        t.red(&CUT, 4, || {
            format!(
                "buffer texture ID {id}: {} elements, the device's texel buffers hold {max}: the rest reads as zero",
                b.elems
            )
        });
    }
    let range = u64::from(b.elems.min(max)) * u64::from(b.f.bpb);
    let Some((buffer, offset)) = placed(t, &b, range) else {
        not_placed(t, id, &b, "texel buffer");
        return 0;
    };
    let align = t.dev.texel_buffer_align;
    if align > 1 && offset % align != 0 {
        t.red(&UNALIGNED, 8, || {
            format!(
                "buffer texture ID {id} at {}: offset {} in its segment is not a multiple of the device's texel buffer alignment {align}: not bound",
                Hex(b.addr),
                Hex(offset)
            )
        });
        return 0;
    }
    let need = if writes {
        FEATURE_STORAGE_TEXEL_BUFFER
    } else {
        FEATURE_UNIFORM_TEXEL_BUFFER
    };
    if t.buffer_features(b.f.vk) & need == 0 {
        t.red(&NO_USE, 8, || {
            format!(
                "buffer texture ID {id}: VkFormat {} is not a {} texel buffer format on this device: not bound",
                b.f.vk,
                if writes { "storage" } else { "uniform" }
            )
        });
        return 0;
    }
    // before the lock: it may wait for a submission (`crate::tail`)
    let class = if writes {
        PN_VKB_READ_TEXEL_RW
    } else {
        PN_VKB_READ_TEXEL
    };
    pn_vkb_overlap_read(class, b.addr, range);
    if writes {
        // images over the memory are uploaded again
        // SAFETY: a plain note.
        unsafe { (t.host.gpu_writes)(b.addr, range) }
    }
    let now = t.frame();
    let mut kept = lock(&BUFFERS);
    // SAFETY: the host's counter, which lives as long as the process.
    let segments = unsafe { AtomicU32::from_ptr(t.host.segments.cast_mut()) }.load(SeqCst);
    if segments != kept.segments {
        for v in kept.views.drain() {
            t.retire(destroy_view, v as *mut c_void);
        }
        kept.segments = segments;
    }
    let key = ViewKey {
        buffer,
        offset,
        range,
        format: b.f.vk,
    };
    if let Some((view, last)) = kept.views.find(&key) {
        *last = now;
        return *view;
    }
    let info = BufferViewInfo {
        buffer,
        format: b.f.vk,
        offset,
        range,
        ..Default::default()
    };
    match Vk::make(t.device(), t.vk.create_buffer_view, &info) {
        Ok(view) => {
            if let Some(old) = kept.views.put(key, view, now) {
                t.retire(destroy_view, old as *mut c_void);
            }
            if FIRST.fetch_add(1, Relaxed) == 0 {
                t.log(format!(
                    "buffer textures: bound as texel buffers over guest memory (first: texture ID {id}, {} elements, VkFormat {})",
                    b.elems, b.f.vk
                ));
            }
            view
        }
        Err(r) => {
            drop(kept);
            t.red(&FAILED, 8, || {
                format!(
                    "buffer texture ID {id}: vkCreateBufferView (VkFormat {}, {range} bytes) failed ({r}): not bound",
                    b.f.vk
                )
            });
            0
        }
    }
}

/// GPU work that writes guest memory `[addr, addr + len)` was recorded: images of buffer textures over it are copied again at
/// their next use.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tbuf_wrote(addr: u64, len: u64) {
    if IMAGES.load(Relaxed) != 0 {
        mark_dirty(addr, len);
    }
}

#[inline(never)]
fn mark_dirty(addr: u64, len: u64) {
    for (key, x) in lock(&BUFFERS).images.iter_mut() {
        if addr < key.addr.wrapping_add(x.bytes) && key.addr < addr.wrapping_add(len) {
            x.dirty = true;
        }
    }
}

fn image_key(b: &BufferTexture, shape: Shape) -> ImageKey {
    ImageKey {
        addr: b.addr,
        elems: b.elems,
        nvn_format: b.nvn_format,
        shape,
    }
}

/// The parts of an image, those that could be made; the error is the `VkResult` that ended it.
fn make_parts(
    t: &Tex,
    b: &BufferTexture,
    shape: Shape,
    x: &mut Image,
    height: u32,
) -> Result<(), i32> {
    let rows = shape == Shape::Rows;
    let formats = [b.f.vk, b.f.view];
    let list = FormatListInfo {
        count: 2,
        formats: formats.as_ptr(),
        ..Default::default()
    };
    let twin = b.f.vk != b.f.view;
    let listed = twin && t.live().is_none_or(|l| l.ubwc.load(Relaxed));
    let info = ImageInfo {
        next: if listed {
            from_ref(&list).cast()
        } else {
            null()
        },
        flags: if twin { IMAGE_MUTABLE_FORMAT } else { 0 },
        image_type: rows.into(),
        format: b.f.vk,
        extent: [x.width, height, 1],
        levels: 1,
        layers: 1,
        samples: 1,
        usage: USAGE_SAMPLED | USAGE_TRANSFER_DST,
        ..Default::default()
    };
    x.image = Vk::make(t.device(), t.vk.create_image, &info)?;
    let mut need = MemoryRequirements::default();
    // SAFETY: an image of this device.
    unsafe { (t.vk.image_requirements)(t.device(), x.image, &mut need) };
    let types = [MEMORY_DEVICE_LOCAL, 0].into_iter();
    let memory_type = types
        // SAFETY: a plain query.
        .map(|want| unsafe { (t.host.memory_type)(need.types, want, 0) })
        .find(|ty| *ty != !0)
        .ok_or(OUT_OF_DEVICE_MEMORY)?;
    let info = AllocateInfo {
        size: need.size,
        memory_type,
        ..Default::default()
    };
    x.memory = Vk::make(t.device(), t.vk.allocate_memory, &info)?;
    // SAFETY: both made just now, for each other.
    match unsafe { (t.vk.bind_image_memory)(t.device(), x.image, x.memory, 0) } {
        0 => {}
        r => return Err(r),
    }
    let info = ImageViewInfo {
        image: x.image,
        view_type: rows.into(),
        format: b.f.view,
        range: Range::FIRST,
        ..Default::default()
    };
    x.view = Vk::make(t.device(), t.vk.create_image_view, &info)?;
    Ok(())
}

fn make_image(t: &Tex, id: i32, b: &BufferTexture, shape: Shape) -> Option<Image> {
    static LARGE: AtomicI32 = AtomicI32::new(0);
    static CUT: AtomicI32 = AtomicI32::new(0);
    static FAILED: AtomicI32 = AtomicI32::new(0);
    let (width, height) = match extent(b.elems, shape, t.dev.max_image_1d, t.dev.max_image_2d) {
        Extent::Fits(w, h) => (w, h),
        Extent::Cut(w) => {
            t.red_once(&CUT, || {
                format!(
                    "buffer texture of {} elements read as a 1D image: only its first {w} (the device's 1D images)",
                    b.elems
                )
            });
            (w, 1)
        }
        Extent::TooLarge => {
            t.red_once(&LARGE, || {
                format!(
                    "buffer texture of {} elements read as 2D rows of {PN_TEX_TBUF_ROW}: larger than the device's 2D images, not bound",
                    b.elems
                )
            });
            return None;
        }
    };
    let mut x = Image {
        image: 0,
        memory: 0,
        view: 0,
        bytes: b.size(),
        width,
        copied: 0,
        laid_out: false,
        dirty: true,
    };
    if let Err(r) = make_parts(t, b, shape, &mut x, height) {
        t.red(&FAILED, 8, || {
            format!(
                "buffer texture ID {id} ({} elements, VkFormat {}): its {} image {width}x{height} could not be made ({r}): not bound",
                b.elems,
                b.f.vk,
                if shape == Shape::Rows { "2D" } else { "1D" }
            )
        });
        destroy(t, &x);
        return None;
    }
    Some(x)
}

/// Buffer texture `id`, read as an image of shape `dim` (`DMSH_VK_DIM_*`), needs its copy refreshed
/// ([`pn_vkb_tbuf_refresh`], outside a render pass). `id` is a buffer texture's.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tbuf_pending(id: c_int, dim: u8) -> bool {
    let Some(t) = tex().filter(|t| mode(t) != 0) else {
        return false;
    };
    let Some(shape) = shape(dim) else {
        return false;
    };
    let mut b = BufferTexture::default();
    if !texture(t, id, &mut b) {
        return false;
    }
    let mut kept = lock(&BUFFERS);
    kept.images
        .find(&image_key(&b, shape))
        .is_none_or(|(x, _)| x.copied != t.frame() || x.dirty)
}

/// Copies buffer texture `id`'s guest memory into its image of shape `dim`, in command buffer `cmd` outside a render pass.
///
/// # Safety
///
/// `cmd` is null or a command buffer being recorded.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tbuf_refresh(id: c_int, dim: u8, cmd: *mut c_void) {
    static SHAPE: AtomicI32 = AtomicI32::new(0);
    static UNALIGNED: AtomicI32 = AtomicI32::new(0);
    static FIRST: AtomicI32 = AtomicI32::new(0);
    let Some(t) = tex().filter(|_| !cmd.is_null()) else {
        return;
    };
    let mut b = BufferTexture::default();
    if !texture(t, id, &mut b) {
        return;
    }
    let Some(shape) = shape(dim) else {
        t.red_once(&SHAPE, || {
            format!(
                "buffer texture ID {id} read as an image of shape {} (not 1D or 2D): not bound",
                Hex(dim.into())
            )
        });
        return;
    };
    let mut kept = lock(&BUFFERS);
    let key = image_key(&b, shape);
    if kept.images.find(&key).is_none()
        && let Some(x) = make_image(t, id, &b, shape)
    {
        if let Some(old) = kept.images.put(key, x, 0) {
            retire_image(t, old);
        }
        IMAGES.store(kept.images.len(), Relaxed);
    }
    let frame = t.frame();
    let key = image_key(&b, shape);
    let Some((x, last)) = kept
        .images
        .find(&key)
        .filter(|(x, _)| x.copied != frame || x.dirty)
    else {
        return;
    };
    let elems = if shape == Shape::Rows {
        b.elems
    } else {
        x.width
    };
    let bytes = u64::from(elems) * u64::from(b.f.bpb);
    let Some((buffer, offset)) = placed(t, &b, bytes) else {
        drop(kept);
        not_placed(t, id, &b, "sampled image");
        return;
    };
    if offset % u64::from(b.f.bpb) != 0 {
        drop(kept);
        t.red(&UNALIGNED, 8, || {
            format!(
                "buffer texture ID {id} at {}: offset {} in its segment is not a multiple of its texel size ({}): not copied into its image",
                Hex(b.addr),
                Hex(offset),
                b.f.bpb
            )
        });
        return;
    }
    let barrier = |line: u32| {
        // SAFETY: the command buffer being recorded, and a text that lives for good.
        unsafe { (t.host.barrier)(cmd, c"buffers.rs".as_ptr(), line as c_int) }
    };
    barrier(line!()); // the work recorded before (stores into the memory) before the copy reads it
    if !x.laid_out {
        let layout = ImageBarrier::layout(
            x.image,
            LAYOUT_UNDEFINED,
            LAYOUT_GENERAL,
            ACCESS_TRANSFER_WRITE,
        );
        // SAFETY: as above, with one barrier of an image of this device.
        unsafe {
            (t.vk.cmd_pipeline_barrier)(
                cmd,
                STAGE_TOP_OF_PIPE,
                STAGE_TRANSFER,
                0,
                0,
                null(),
                0,
                null(),
                1,
                &layout,
            )
        }
        x.laid_out = true;
    }
    let region = |offset, [length, lines]: [u32; 2], y: u32, extent| BufferImageCopy {
        buffer_offset: offset,
        row_length: length,
        image_height: lines,
        aspect: ASPECT_COLOR,
        layers: 1,
        offset: [0, y as i32, 0],
        extent,
        ..Default::default()
    };
    let mut regions = [BufferImageCopy::default(); 2];
    let mut n = 0;
    match shape {
        Shape::Line => {
            regions[0] = region(offset, [0; 2], 0, [x.width, 1, 1]);
            n = 1;
        }
        Shape::Rows => {
            for r in rows(b.elems, offset, b.f.bpb.into()) {
                let size = [r.width, r.height];
                regions[n] = region(r.offset, size, r.y, [r.width, r.height, 1]);
                n += 1;
            }
        }
    }
    // SAFETY: `n` regions within the buffer's run and the image.
    unsafe {
        (t.vk.cmd_copy_buffer_to_image)(
            cmd,
            buffer,
            x.image,
            LAYOUT_GENERAL,
            n as u32,
            regions.as_ptr(),
        )
    }
    barrier(line!()); // the copy before the reads
    x.copied = frame;
    x.dirty = false;
    *last = frame;
    drop(kept);
    pn_vkb_overlap_read(PN_VKB_READ_COPY, b.addr, bytes); // (after the lock, as above)
    if FIRST.fetch_add(1, Relaxed) == 0 {
        t.log(format!(
            "buffer textures: read as {} images, copied from guest memory on the GPU at their first use in a frame and after GPU writes (first: texture ID {id}, {} elements, VkFormat {})",
            if shape == Shape::Rows {
                "2D (16384-texel rows)"
            } else {
                "1D"
            },
            b.elems,
            b.f.vk
        ));
    }
}

/// The `VkImageView` of the image buffer texture `id` was copied into for shape `dim`, 0 = none was. `format`, when not null,
/// gets the `VkFormat` it is viewed in.
///
/// # Safety
///
/// `format` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tbuf_image_view(id: c_int, dim: u8, format: *mut i32) -> u64 {
    let Some((t, shape)) = tex().zip(shape(dim)) else {
        return 0;
    };
    let mut b = BufferTexture::default();
    if !texture(t, id, &mut b) {
        return 0;
    }
    let mut kept = lock(&BUFFERS);
    let found = kept.images.find(&image_key(&b, shape));
    let Some((x, last)) = found.filter(|(x, _)| x.copied != 0) else {
        return 0;
    };
    *last = t.frame();
    if !format.is_null() {
        // SAFETY: as documented.
        unsafe { *format = b.f.view };
    }
    x.view
}

/// Checks whether buffer texture `id` is a new image whose creation can stay inside the open render pass
/// (`DM_VK_TBUF_KEEP_PASS`), writing its guest address and byte size to `out_addr`/`out_size` when `true`.
///
/// # Safety
///
/// `out_addr` and `out_size` are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tbuf_keep_pass_ok(
    id: c_int,
    out_addr: *mut u64,
    out_size: *mut u64,
) -> bool {
    let Some(t) = tex() else {
        return false;
    };
    if id <= 0 || !t.live().is_some_and(|l| l.tbuf_keep_pass.load(Relaxed)) {
        return false;
    }
    let found = t.asked(id, |r| {
        if r.t.serial == 0
            || r.t.d.target != rt_texture::layout::target::BUFFER
            || r.t.mem.is_null()
            || r.img
            || mode(t) == 0
        {
            return None;
        }
        // SAFETY: the cache lock is held by `t.asked`.
        let has_map = unsafe { !pn_tex_map_get(&raw mut (*cache()).images, r.t.serial).is_null() };
        if has_map {
            return None;
        }
        let fmt = t.format(r.t.d.format);
        if !keep_pass_candidate(
            id,
            r.t.serial,
            r.t.d.target,
            !r.t.mem.is_null(),
            r.img,
            mode(t),
            has_map,
            fmt.map(|f| f.kind),
        ) {
            return None;
        }
        let fmt = fmt?;
        // SAFETY: the cache lock is held by `t.asked`; live images remain valid while walking.
        unsafe {
            let live = &raw mut (*cache()).live;
            let mut k = 0;
            let mut o = pn_tex_live_first(live, r.t.mem, &mut k);
            while let Some(img) = o.as_ref() {
                if img.gpu_owned != 0 || t.shares(img, r.t.mem, &r.t.d, &fmt, false, false) {
                    return None;
                }
                o = pn_tex_live_next(live, o, r.t.mem, &mut k);
            }
        }
        Some((r.t.mem.addr() as u64, r.t.L.size))
    });
    let Some((addr, size)) = found else {
        return false;
    };
    // SAFETY: as documented.
    unsafe {
        if !out_addr.is_null() {
            *out_addr = addr;
        }
        if !out_size.is_null() {
            *out_size = size;
        }
    }
    true
}

/// Whether buffer texture `id`, read as an image of shape `dim`, uses the GPU-copied image while `gw_pending` reports
/// unfinished storage-texel-buffer stores over its range (`DM_VK_TBUF_GW`).
///
/// # Safety
///
/// `gw_pending` is a valid callback when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tbuf_img_ask(
    id: c_int,
    dim: u8,
    gw_pending: Option<unsafe extern "C" fn(addr: u64, bytes: u64) -> c_int>,
) -> bool {
    static SEEN: Mutex<([u64; 16], usize)> = Mutex::new(([0; 16], 0));
    let (Some(t), Some(gw_pending)) = (tex(), gw_pending) else {
        return false;
    };
    let sw = t
        .live()
        .is_none_or(|l| l.tbuf_gw.load(Relaxed) && l.tbuf_mode.load(Relaxed) != 0);
    let Some(sh) = shape(dim) else {
        return false;
    };
    if !sw {
        return false;
    }
    let (mut addr, mut elems, mut format) = (0u64, 0u32, 0i32);
    // SAFETY: all three pointers are writable.
    if !unsafe { pn_vkb_reg_buffer(id, &mut addr, &mut elems, &mut format) } || elems == 0 {
        return false;
    }
    let Some(f) = t.format(format) else {
        return false;
    };
    if (f.bw, f.bh) != (1, 1) || f.kind >= 3 || f.bpb == 0 {
        return false;
    }
    let bytes = u64::from(elems) * u64::from(f.bpb);
    let (mut buf, mut off) = (0u64, 0u64);
    // SAFETY: `buf` and `off` are writable.
    let placed = unsafe { (t.host.gpu_run)(addr, bytes, &mut buf, &mut off) } >= bytes;
    // SAFETY: as documented.
    let gw = unsafe { gw_pending(addr, bytes) } != 0;
    let ch = pn_tex_tbuf_img_choice(
        sw,
        true,
        img_class_match(dim, f.kind),
        img_fits(elems, sh, t.dev.max_image_2d),
        gw,
        placed,
        placed && off % u64::from(f.bpb) == 0,
    );
    if gw {
        let mut seen = lock(&SEEN);
        let (addrs, count) = &mut *seen;
        if !addrs[..*count].contains(&addr) && *count < addrs.len() {
            addrs[*count] = addr;
            *count += 1;
            drop(seen);
            t.log(format!(
                "tbuf gw: texture ID {id} ({}, {bytes} bytes) read as an image while GPU stores into it are not done: {}",
                Hex(addr),
                if ch {
                    "through a copy the GPU makes"
                } else {
                    "through the CPU's bytes all the same (the copy cannot be made or read)"
                }
            ));
        }
    }
    ch
}
