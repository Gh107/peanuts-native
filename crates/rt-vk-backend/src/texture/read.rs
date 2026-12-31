// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `nvnTextureReadTexels`. What the GPU wrote (a render target, a copy's destination, a shader image) is copied back from
//! the texture's image, once the queue is idle; anything else is in its storage and read there
//! ([`rt_texture::read_texels`]). The game has waited for the GPU, as NVN asks it to.

use super::vk::*;
use super::{Tex, lock, tex};
use crate::diag::cfmt::Hex;
use crate::readback::{Completion, Readback};
use rt_texture::read_texels::{Out, Plan, PnTexRead};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// A texture's image a region is read from, held until it is given back.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnVkbTexReadImage {
    /// `VkFormat`.
    pub format: i32,
    /// The texture's level in the image, and the image's layers.
    pub level: u32,
    pub layers: u32,
    /// The GPU wrote it: the storage does not have its content.
    pub gpu_written: bool,
    /// It holds the level in the texture's own bytes: one sample, colour, not a substituted format.
    pub same_bytes: bool,
}

/// `VkBufferImageCopy`s in one read: more slices are read from the storage.
const MAX_SLICES: usize = 64;

/// What one read after another uses, made at the first and grown.
struct Reader {
    pool: u64,
    cmd: Handle,
    fence: u64,
    buffer: u64,
    memory: u64,
    map: *const u8,
    size: u64,
    scratch: Scratch,
}

// SAFETY: a command buffer and a mapping, used by one thread at a time: the holder of READER.
unsafe impl Send for Reader {}

/// An image of the texture's own size that a scaled one is read through.
#[derive(Clone, Copy)]
struct Scratch {
    image: u64,
    memory: u64,
    format: i32,
    width: u32,
    height: u32,
}

struct HeldImage {
    image: *mut c_void,
    release: unsafe extern "C" fn(*mut c_void),
}

// SAFETY: the host's texture reference can be released by any thread.
unsafe impl Send for HeldImage {}

impl Drop for HeldImage {
    fn drop(&mut self) {
        // SAFETY: one reference from hold_image, moved into READER if the wait fails.
        unsafe { (self.release)(self.image) }
    }
}

static READER: Mutex<Readback<Reader, HeldImage>> = Mutex::new(Readback::new(Reader {
    pool: 0,
    cmd: null_mut(),
    fence: 0,
    buffer: 0,
    memory: 0,
    map: null(),
    size: 0,
    scratch: Scratch {
        image: 0,
        memory: 0,
        format: 0,
        width: 0,
        height: 0,
    },
}));

/// The first of `types` with one of `wants`' properties, in their order.
fn memory_type(t: &Tex, types: u32, wants: &[u32]) -> Result<u32, i32> {
    let ask = |want: &u32| {
        // SAFETY: a plain query.
        Some(unsafe { (t.host.memory_type)(types, *want, 0) }).filter(|ty| *ty != !0)
    };
    wants.iter().find_map(ask).ok_or(OUT_OF_DEVICE_MEMORY)
}

impl Scratch {
    fn free(&mut self, t: &Tex) {
        // SAFETY: made by this device, and no read is under way: the holder of READER waits for its copy.
        unsafe {
            if self.image != 0 {
                (t.vk.destroy_image)(t.device(), self.image, null());
            }
            if self.memory != 0 {
                (t.vk.free_memory)(t.device(), self.memory, null());
            }
        }
        (self.image, self.memory) = (0, 0);
    }

    fn fill(&mut self, t: &Tex) -> Result<(), i32> {
        let info = ImageInfo {
            image_type: 1,
            format: self.format,
            extent: [self.width, self.height, 1],
            levels: 1,
            layers: 1,
            samples: 1,
            usage: USAGE_TRANSFER_SRC | USAGE_TRANSFER_DST,
            ..Default::default()
        };
        self.image = Vk::make(t.device(), t.vk.create_image, &info)?;
        let mut need = MemoryRequirements::default();
        // SAFETY: an image of this device.
        unsafe { (t.vk.image_requirements)(t.device(), self.image, &mut need) };
        let info = AllocateInfo {
            size: need.size,
            memory_type: memory_type(t, need.types, &[MEMORY_DEVICE_LOCAL])?,
            ..Default::default()
        };
        self.memory = Vk::make(t.device(), t.vk.allocate_memory, &info)?;
        // SAFETY: both made just now, for each other.
        match unsafe { (t.vk.bind_image_memory)(t.device(), self.image, self.memory, 0) } {
            0 => Ok(()),
            r => Err(r),
        }
    }

    fn at_least(&mut self, t: &Tex, format: i32, [width, height]: [u32; 2]) -> Option<u64> {
        static FAILED: AtomicI32 = AtomicI32::new(0);
        let fits = self.format == format && self.width >= width && self.height >= height;
        if self.image != 0 && fits {
            return Some(self.image);
        }
        self.free(t);
        *self = Scratch {
            image: 0,
            memory: 0,
            format,
            width,
            height,
        };
        if let Err(r) = self.fill(t) {
            t.red_once(&FAILED, || {
                format!(
                    "res scale: no 1x scratch image {width}x{height} of VkFormat {format} for a texel read ({r}): the read falls back to the texture's storage"
                )
            });
            self.free(t);
            return None;
        }
        Some(self.image)
    }
}

impl Reader {
    /// The command buffer and the fence.
    fn ready(&mut self, t: &Tex) -> bool {
        if self.pool == 0 {
            let info = CommandPoolInfo {
                flags: POOL_RESET_COMMAND_BUFFER,
                family: t.dev.queue_family,
                ..Default::default()
            };
            self.pool = Vk::make(t.device(), t.vk.create_command_pool, &info).unwrap_or(0);
        }
        if self.pool != 0 && self.cmd.is_null() {
            let info = CommandBufferInfo {
                pool: self.pool,
                count: 1,
                ..Default::default()
            };
            // SAFETY: room for the one it makes.
            let r = unsafe { (t.vk.allocate_command_buffers)(t.device(), &info, &mut self.cmd) };
            if r != 0 {
                self.cmd = null_mut();
            }
        }
        if self.fence == 0 {
            let info = FenceInfo::default();
            self.fence = Vk::make(t.device(), t.vk.create_fence, &info).unwrap_or(0);
        }
        !self.cmd.is_null() && self.fence != 0
    }

    /// The buffer the GPU copies into, of `size` bytes or more.
    fn room(&mut self, t: &Tex, size: u64) -> bool {
        if self.size >= size {
            return true;
        }
        self.free_buffer(t);
        self.make_buffer(t, size).is_ok() || {
            self.free_buffer(t);
            false
        }
    }

    fn free_buffer(&mut self, t: &Tex) {
        // SAFETY: made by this device, and no read is under way.
        unsafe {
            if self.buffer != 0 {
                (t.vk.destroy_buffer)(t.device(), self.buffer, null());
            }
            if self.memory != 0 {
                (t.vk.free_memory)(t.device(), self.memory, null());
            }
        }
        (self.buffer, self.memory, self.size) = (0, 0, 0);
    }

    fn make_buffer(&mut self, t: &Tex, size: u64) -> Result<(), i32> {
        let info = BufferInfo {
            size,
            usage: BUFFER_TRANSFER_DST,
            ..Default::default()
        };
        self.buffer = Vk::make(t.device(), t.vk.create_buffer, &info)?;
        let mut need = MemoryRequirements::default();
        // SAFETY: a buffer of this device.
        unsafe { (t.vk.buffer_requirements)(t.device(), self.buffer, &mut need) };
        let host = MEMORY_HOST_VISIBLE | MEMORY_HOST_COHERENT;
        let info = AllocateInfo {
            size: need.size,
            memory_type: memory_type(t, need.types, &[host | MEMORY_HOST_CACHED, host])?,
            ..Default::default()
        };
        self.memory = Vk::make(t.device(), t.vk.allocate_memory, &info)?;
        let mut map = null_mut();
        // SAFETY: both made just now, for each other; the memory is host visible and stays mapped.
        unsafe {
            match (t.vk.bind_buffer_memory)(t.device(), self.buffer, self.memory, 0) {
                0 => {}
                r => return Err(r),
            }
            match (t.vk.map_memory)(t.device(), self.memory, 0, WHOLE_SIZE, 0, &mut map) {
                0 => {}
                r => return Err(r),
            }
        }
        (self.map, self.size) = (map.cast_const().cast(), size);
        Ok(())
    }

    /// Records the copy of the region's slices into the buffer. false: the image cannot be read now.
    fn record(
        &mut self,
        t: &Tex,
        held: *mut c_void,
        im: &PnVkbTexReadImage,
        r: &PnTexRead,
        p: &Plan,
    ) -> bool {
        let Some((at, extent)) = p.image else {
            return false;
        };
        let cmd = self.cmd;
        let mut copies = [BufferImageCopy::default(); MAX_SLICES];
        for (z, c) in copies.iter_mut().enumerate().take(p.slices) {
            let slice = r.at[2] + z as i32;
            *c = BufferImageCopy {
                buffer_offset: (z * p.row * p.rows) as u64,
                aspect: ASPECT_COLOR,
                level: im.level,
                layer: if p.is_3d { 0 } else { r.layer + slice as u32 },
                layers: 1,
                offset: [at[0], at[1], if p.is_3d { slice } else { 0 }],
                extent: [extent[0], extent[1], 1],
                ..Default::default()
            };
        }
        t.barrier(
            cmd,
            STAGE_ALL,
            STAGE_TRANSFER,
            ACCESS_MEMORY_WRITE,
            ACCESS_TRANSFER_READ,
        );
        // the image's handle, size and scale may change until this is recorded
        let mut rect = [at[0], at[1], extent[0] as i32, extent[1] as i32];
        let mut from = 0;
        // SAFETY: the image is held; the callback writes what it is given room for.
        let scaled = unsafe { (t.host.read_image)(held, rect.as_mut_ptr(), &mut from) };
        if scaled != 0 {
            // one level, one layer: brought to the texture's size, then copied as any other
            let scratch = (scaled > 0 && p.slices == 1)
                .then(|| self.scratch.at_least(t, im.format, extent))
                .flatten();
            if let Some(scratch) = scratch {
                self.shrink(t, from, rect, scratch, im.format, extent);
                from = scratch;
                (copies[0].level, copies[0].layer, copies[0].offset) = (0, 0, [0; 3]);
            } else {
                from = 0;
            }
        }
        if from != 0 {
            // SAFETY: the image is held and the buffer has room for every slice.
            unsafe {
                (t.vk.cmd_copy_image_to_buffer)(
                    cmd,
                    from,
                    LAYOUT_GENERAL,
                    self.buffer,
                    p.slices as u32,
                    copies.as_ptr(),
                );
            }
        }
        // SAFETY: after `read_image`, by the same thread.
        unsafe { (t.host.read_recorded)() };
        t.barrier(
            cmd,
            STAGE_TRANSFER,
            STAGE_HOST,
            ACCESS_TRANSFER_WRITE,
            ACCESS_HOST_READ,
        );
        from != 0
    }

    fn shrink(&self, t: &Tex, from: u64, rect: [i32; 4], to: u64, format: i32, [w, h]: [u32; 2]) {
        let [x, y, rw, rh] = rect;
        let layout = ImageBarrier {
            src_access: ACCESS_MEMORY_WRITE,
            range: Range::WHOLE,
            ..ImageBarrier::layout(to, LAYOUT_UNDEFINED, LAYOUT_GENERAL, ACCESS_MEMORY)
        };
        let blit = ImageBlit {
            from: Layers::FIRST,
            from_box: [[x, y, 0], [x + rw, y + rh, 1]],
            to: Layers::FIRST,
            to_box: [[0; 3], [w as i32, h as i32, 1]],
        };
        let linear = t.image_features(format) & FEATURE_SAMPLED_LINEAR != 0;
        let (cmd, general) = (self.cmd, LAYOUT_GENERAL);
        // SAFETY: both images are this device's and alive until the copy is waited for.
        unsafe {
            (t.vk.cmd_pipeline_barrier)(
                cmd,
                STAGE_ALL,
                STAGE_ALL,
                0,
                0,
                null(),
                0,
                null(),
                1,
                &layout,
            );
            (t.vk.cmd_blit_image)(cmd, from, general, to, general, 1, &blit, linear.into());
        }
        t.barrier(
            cmd,
            STAGE_TRANSFER,
            STAGE_TRANSFER,
            ACCESS_TRANSFER_WRITE,
            ACCESS_TRANSFER_READ,
        );
    }

    /// Copies the region out of the image: one submission of its own, waited for.
    fn copy(
        &mut self,
        t: &Tex,
        held: *mut c_void,
        im: &PnVkbTexReadImage,
        r: &PnTexRead,
        p: &Plan,
        out: Out,
    ) -> Completion {
        let slice = p.row * p.rows;
        let begin = BeginInfo {
            flags: ONE_TIME_SUBMIT,
            ..Default::default()
        };
        // SAFETY: the queue is idle and the last read was waited for.
        unsafe {
            if (t.vk.reset_command_buffer)(self.cmd, 0) != 0
                || (t.vk.reset_fences)(t.device(), 1, &self.fence) != 0
                || (t.vk.begin_command_buffer)(self.cmd, &begin) != 0
            {
                return Completion::NotSubmitted;
            }
        }
        let recorded = self.record(t, held, im, r, p);
        // SAFETY: as above; the fence is this submission's.
        unsafe {
            if (t.vk.end_command_buffer)(self.cmd) != 0 || !recorded {
                return Completion::NotSubmitted;
            }
            match Completion::submitted((t.host.submit_and_wait)(self.cmd, self.fence)) {
                Completion::Complete => {}
                other => return other,
            }
        }
        for (z, y) in (0..p.slices).flat_map(|z| (0..p.rows).map(move |y| (z, y))) {
            // SAFETY: the buffer holds the region's rows one after another, `out` has room for them.
            unsafe {
                let from = self.map.add(z * slice + y * p.row);
                from.copy_to_nonoverlapping(out.to.add(z * out.slice + y * out.row), p.row);
            }
        }
        Completion::Complete
    }
}

/// What was read, and from where (None: from nowhere).
fn say(t: &Tex, r: &PnTexRead, from: Option<&str>) {
    static SAID: AtomicI32 = AtomicI32::new(0);
    if SAID.fetch_add(1, Relaxed) >= 8 {
        return;
    }
    let ([x, y, z], [w, h, d]) = (r.at, r.extent);
    t.log(format!(
        "{}ReadTexels: texture serial {} {}x{}x{} target {} format {} flags {} level {} layer {}, region {x},{y},{z} {w}x{h}x{d}: read from its {}{}",
        if from.is_some() { "" } else { "[RED] " },
        r.serial,
        r.d.width,
        r.d.height,
        r.d.depth,
        r.d.target,
        Hex(u64::from(r.d.format as u32)),
        Hex(u64::from(r.d.flags as u32)),
        r.level,
        r.layer,
        from.unwrap_or("nothing readable"),
        if from.is_some() { "" } else { ": zeros" },
    ));
}

/// Reads a region of a texture into `to`: rows of `row` bytes, slices of `slice`. What cannot be read is zeros. Any thread.
///
/// # Safety
///
/// `r` is a texture whose storage is what it says; `to` has room for the region.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_read(
    r: *const PnTexRead,
    to: *mut u8,
    row: usize,
    slice: usize,
) {
    // SAFETY: as documented.
    let r = unsafe { &*r };
    let Some(p) = r.plan() else {
        return;
    };
    let (t, out) = (tex(), Out { to, row, slice });
    let mut im = PnVkbTexReadImage::default();
    let mut from = None;
    let mut told = "storage";
    if let Some(t) = t.filter(|_| p.inside) {
        // SAFETY: the callback writes what it is given room for.
        let held = unsafe { (t.host.hold_image)(r.serial, r.level, &mut im) };
        if !held.is_null() {
            let held = HeldImage {
                image: held,
                release: t.host.drop_image,
            };
            if im.gpu_written {
                told = "storage (the GPU-written image could not be copied back)";
                let first = if p.is_3d {
                    0
                } else {
                    r.layer as usize + r.at[2] as usize
                };
                let fits =
                    p.slices <= MAX_SLICES && (p.is_3d || first + p.slices <= im.layers as usize);
                if im.same_bytes && fits && p.image.is_some() {
                    let mut reader = lock(&READER);
                    let size = (p.row * p.rows * p.slices) as u64;
                    // SAFETY: the host waits for this device's queue.
                    let idle = || unsafe { (t.host.queue_idle)() != 0 };
                    if let Some(buffer) = reader.begin_copy(|b| b.ready(t) && b.room(t, size), idle)
                    {
                        let status = buffer.copy(t, held.image, &im, r, &p, out);
                        if reader.finish(status, held).is_some() {
                            from = Some("image (GPU-written)");
                        }
                    }
                }
            }
        }
    }
    // SAFETY: as documented.
    unsafe {
        if from.is_none() && r.read_storage(&p, out) {
            from = Some(told);
        }
        if from.is_none() {
            p.clear(out);
        }
    }
    if let Some(t) = t {
        say(t, r, from);
    }
}
