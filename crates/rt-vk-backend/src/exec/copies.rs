// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Copies between buffers, and between a buffer and a texture, on the GPU's timeline.
//!
//! What a copy writes into guest memory is told to those who follow it: the textures' uploads (`gpu_*`), and the shadowed
//! pools (`shadow_*`). A texture whose image holds decoded blocks takes its copies through the CPU's decoder.

use super::clears::{
    PN_VKB_CLEAR_UNSCALED, PnVkbClearHost, image_level, level_size, record_view, slices,
};
use super::vk::*;
use super::{PnVkbExecHost, Site};
use crate::diag::{self, PN_VKB_DIAG_ACCESS, PN_VKB_READ_COPY, pn_vkb_overlap_read};
use crate::facts::PnVkbRect;
use crate::texture::vk::{BufferCopy, BufferImageCopy};
use rt_ir::objects::{PnNvnTexture, PnNvnTextureView};
use rt_ir::{PCopyB2t, PCopyT2t};
use rt_rendergraph::{PN_RG_END_WORK, pn_rg_refusal_count};
use rt_texture::bcn::is_bcn_nvn_format;
use rt_texture::image::PnTexImg;
use rt_texture::layout::pn_tex_block;
use rt_texture::transfer::copy_batches;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fmt;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::Relaxed};

/// Bytes the CPU can write in a buffer, until the submission being recorded is done (`vka_span`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbScratch {
    pub buffer: u64,
    pub bytes: *mut u8,
    pub offset: u64,
}

/// How a copy uses the image it asks for ([`PnVkbCopyHost::image`]).
pub const PN_VKB_COPY_INTO: c_int = 0;
/// As the first, and it is not made as ASTC.
pub const PN_VKB_COPY_INTO_PLAIN: c_int = 1;
pub const PN_VKB_COPY_FROM: c_int = 2;

/// Why a scaled image is made 1x ([`PnVkbCopyHost::unscale`]): a buffer is copied into it, or it into a buffer; it is resolved
/// into an image that is not scaled; it is copied to or from one, and a blit cannot convert it; an upscaler reads or writes it.
pub const PN_VKB_UNSCALE_INTO: u32 = 0;
pub const PN_VKB_UNSCALE_FROM: u32 = 1;
pub const PN_VKB_UNSCALE_RESOLVE: u32 = 2;
pub const PN_VKB_UNSCALE_KIND: u32 = 3;
pub const PN_VKB_UNSCALE_STANDIN: u32 = 4;

/// What a copy needs of the replay beside [`PnVkbClearHost`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbCopyHost {
    /// Where the GPU has guest memory: the bytes from `addr` on that lie in one buffer, at most `len`; 0 = none.
    pub gpu_run:
        unsafe extern "C" fn(addr: u64, len: u64, buffer: *mut u64, offset: *mut u64) -> u64,
    /// Memory for this submission; 0 = there is none.
    pub scratch: unsafe extern "C" fn(bytes: u64, align: u64, out: *mut PnVkbScratch) -> c_int,
    /// The GPU's writes into guest memory, for the textures over it: a copy, a fill, bytes the CPU has, and unknown ones.
    pub gpu_copies: unsafe extern "C" fn(from: u64, to: u64, bytes: u64),
    pub gpu_fills: unsafe extern "C" fn(to: u64, bytes: u64, value: u32),
    pub gpu_updates: unsafe extern "C" fn(to: u64, bytes: u64, data: *const c_void),
    pub gpu_writes: unsafe extern "C" fn(to: u64, bytes: u64),
    /// Guest memory as the GPU sees it at this point of the queue; 0 = the GPU wrote something there the CPU does not know.
    pub read_as_gpu: unsafe extern "C" fn(addr: u64, bytes: u64, out: *mut c_void) -> c_int,
    /// Guest memory as it is now; 0 = it cannot be read.
    pub read_now: unsafe extern "C" fn(addr: u64, bytes: u64, out: *mut c_void) -> c_int,
    /// The GPU reads, or writes, guest memory whose pool is shadowed.
    pub shadow_reads: unsafe extern "C" fn(addr: u64, bytes: u64),
    pub shadow_writes: unsafe extern "C" fn(addr: u64, bytes: u64),
    /// A texture's image for a copy (`PN_VKB_COPY_*`), made at its first use; null = it has none.
    pub image: unsafe extern "C" fn(
        tex: *const PnNvnTexture,
        cmd: *mut c_void,
        for_copy: c_int,
    ) -> *mut PnTexImg,
    /// Makes an image that is ASTC one of plain texels, for a reason; 0 = not now.
    pub make_plain:
        unsafe extern "C" fn(image: *mut PnTexImg, cmd: *mut c_void, why: *const c_char) -> c_int,
    /// Makes a scaled image one of the texture's size, for a reason (`PN_VKB_UNSCALE_*`); 0 = not now (`DM_RES_SCALE`).
    pub unscale: unsafe extern "C" fn(image: *mut PnTexImg, cmd: *mut c_void, why: u32) -> c_int,
    /// Makes an image a scaled one; 0 or less = not now, or never.
    pub scale: unsafe extern "C" fn(image: *mut PnTexImg, cmd: *mut c_void) -> c_int,
    /// Fills in what the image leaves out, before a copy into its `level`, or out of it (-1).
    pub complete: unsafe extern "C" fn(image: *mut PnTexImg, level: c_int, cmd: *mut c_void),
    /// The same bytes into a layer of the texture's own storage: 0 = it takes none.
    pub mirror: unsafe extern "C" fn(
        cmd: *mut c_void,
        image: *const PnTexImg,
        tex: *const PnNvnTexture,
        level: u32,
        layer: u32,
        region: *const [i32; 6],
        buffer: u64,
        offset: u64,
        row: usize,
        bytes: usize,
    ) -> c_int,
    /// A copy between textures (its record) that takes a whole level, into the destination's storage, too; 0 = it is not one.
    pub mirror_copy:
        unsafe extern "C" fn(copy: *const c_void, from: *mut PnTexImg, to: *mut PnTexImg) -> c_int,
    /// The GPU writes a rectangle of some layers of a level; `line` of `file` says where.
    pub written_part: unsafe extern "C" fn(
        image: *mut PnTexImg,
        level: u32,
        layer: u32,
        layers: u32,
        rect: *const PnVkbRect,
        file: *const c_char,
        line: c_int,
    ),
    /// Brings a new colour image into the layout every image is in.
    pub lay_out: unsafe extern "C" fn(cmd: *mut c_void, image: u64),
    /// Decodes a slice of blocks of an `NVNformat` into texels; 0 = it could not.
    pub decode: unsafe extern "C" fn(
        nvn: c_int,
        width: u32,
        height: u32,
        blocks: *const u8,
        block_row: usize,
        texels: *mut u8,
        texel_row: usize,
    ) -> c_int,
    /// A pass is open.
    pub pass_open: unsafe extern "C" fn() -> c_int,
    /// Records the uniform updates that wait.
    pub flush_updates: unsafe extern "C" fn(),
    /// Submits what is recorded, waits for it and opens the next command buffer; 0 = it did not get there.
    pub submit_and_wait: unsafe extern "C" fn() -> c_int,
    /// Counters of the copies through the decoder (`VKA_SWBCN_*`).
    pub decoded: *const AtomicU64,
}

// SAFETY: functions, and counters that are atomics of the process.
unsafe impl Send for PnVkbCopyHost {}
// SAFETY: as above.
unsafe impl Sync for PnVkbCopyHost {}

/// `VKA_SWBCN_*`.
const DECODED: usize = 0;
const WAITED: usize = 1;
const INTO_BUFFER: usize = 2;
pub(super) const TEXELS: usize = 3;
const NOT_MIRRORED: usize = 5;

const HERE: &CStr = c"copies.rs";
const D16: i32 = 124;
const D32F: i32 = 126;
const S8: i32 = 127;
const TARGET_3D: i32 = 2;
/// Buffer or buffer-image regions in one command. Larger arrays use consecutive batches.
const REGIONS: usize = 64;
/// Bytes a copy takes through the CPU at most, and texels decoded from them.
const CPU_BYTES: u64 = 64 << 20;
const DECODED_BYTES: u64 = 128 << 20;

/// C's `%#llx`.
pub(super) struct Address(pub u64);

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            0 => f.write_str("0"),
            a => write!(f, "{a:#x}"),
        }
    }
}

/// The scale of the images that have one (`DM_RES_SCALE`), in quarters.
#[derive(Clone, Copy, Default)]
pub(super) struct Scale {
    pub scaled: bool,
    pub scale: u32,
}

pub(super) struct Copying<'a> {
    pub h: &'a PnVkbExecHost,
    pub c: &'a PnVkbClearHost,
    pub p: &'a PnVkbCopyHost,
    pub d: &'a Device,
    pub t: Scale,
}

/// The samples the game gave the texture; its image may have fewer.
pub(super) fn game_samples(im: &PnTexImg) -> u32 {
    if im.d.samples > 1 {
        im.d.samples as u32
    } else {
        im.samples
    }
}

/// A buffer and an offset in it.
type Place = (u64, u64);

/// Pack or unpack the rows of a bounced copy. Scratch is separate from guest RAM.
/// Keep each layer independent (its stride can be short), and leave overlapping
/// rows or two slices of the same buffer as separate commands.
fn copy_rows(
    guest: Place,
    tight: Place,
    [bytes, rows, layers]: [u64; 3],
    (row, layer): (u64, u64),
    into: bool,
    mut emit: impl FnMut(u64, u64, &[BufferCopy]),
) {
    let (src, dst) = if into {
        (guest.0, tight.0)
    } else {
        (tight.0, guest.0)
    };
    let span = row.checked_mul(rows - 1).and_then(|n| n.checked_add(bytes));
    let mut regions = [const {
        BufferCopy {
            from: 0,
            to: 0,
            size: 0,
        }
    }; REGIONS];
    for z in 0..layers {
        let base = guest.1.wrapping_add(z.wrapping_mul(layer));
        let limit =
            if src != dst && row >= bytes && span.is_some_and(|n| base.checked_add(n).is_some()) {
                REGIONS
            } else {
                1
            };
        let mut n = 0;
        for y in 0..rows {
            let at = base.wrapping_add(y.wrapping_mul(row));
            let packed = tight.1 + (z * rows + y) * bytes;
            let (from, to) = if into { (at, packed) } else { (packed, at) };
            regions[n] = BufferCopy {
                from,
                to,
                size: bytes,
            };
            n += 1;
            if n == limit || y + 1 == rows {
                emit(src, dst, &regions[..n]);
                n = 0;
            }
        }
    }
}

/// The first, and then every 2^k-th.
pub(super) fn some(n: u64) -> bool {
    n.is_power_of_two()
}

// The callbacks take what they are given here: live images, the command buffer being recorded.
impl Copying<'_> {
    pub(super) fn cmd(&self) -> Handle {
        // SAFETY: a plain query.
        unsafe { (self.c.cmd)() }
    }

    pub(super) fn barrier(&self, (file, line): Site) {
        // SAFETY: outside a pass.
        unsafe { (self.c.barrier)(self.cmd(), file.as_ptr(), line as c_int) }
    }

    /// Counts what was recorded, before the barrier that ends it.
    pub(super) fn operation(&self) {
        // SAFETY: on the replay thread.
        unsafe { (self.c.operation)() }
    }

    /// The bytes of `addr..addr + len` that lie in one buffer, and where.
    fn run(&self, addr: u64, len: u64) -> (u64, Place) {
        let (mut buffer, mut offset) = (0, 0);
        // SAFETY: results of its own.
        let n = unsafe { (self.p.gpu_run)(addr, len, &mut buffer, &mut offset) };
        (n, (buffer, offset))
    }

    /// Where all of it lies in one buffer.
    pub(super) fn whole(&self, addr: u64, len: u64) -> Option<Place> {
        let (n, place) = if len == 0 {
            return None;
        } else {
            self.run(addr, len)
        };
        (n == len).then_some(place)
    }

    pub(super) fn scratch(&self, bytes: u64, align: u64) -> Option<PnVkbScratch> {
        let mut out = PnVkbScratch {
            buffer: 0,
            bytes: std::ptr::null_mut(),
            offset: 0,
        };
        // SAFETY: a result of its own.
        (unsafe { (self.p.scratch)(bytes, align, &mut out) } != 0).then_some(out)
    }

    /// Scratch memory the CPU can write.
    fn staging(&self, bytes: u64, align: u64) -> Option<PnVkbScratch> {
        self.scratch(bytes, align).filter(|s| !s.bytes.is_null())
    }

    pub(super) fn copy(&self, (from, from_at): Place, (to, to_at): Place, bytes: u64) {
        let f = &self.d.fns;
        let c = BufferCopy {
            from: from_at,
            to: to_at,
            size: bytes,
        };
        // SAFETY: buffers the replay has, outside a pass.
        unsafe { call!(f.copy_buffer(self.cmd(), from, to, 1, &c)) }
    }

    fn diag_read(&self, addr: u64, bytes: u64) {
        if diag::on(PN_VKB_DIAG_ACCESS) {
            pn_vkb_overlap_read(PN_VKB_READ_COPY, addr, bytes);
        }
    }

    #[cold]
    fn red_few(&self, said: &AtomicI32, line: impl FnOnce() -> String) {
        if said.fetch_add(1, Relaxed) < 8 {
            self.h.red(line());
        }
    }

    pub(super) fn count(&self, which: usize) -> u64 {
        // SAFETY: the counters live as long as the process, and there are more than `which`.
        unsafe { (*self.p.decoded.add(which)).fetch_add(1, Relaxed) }
    }

    fn buffers(&self, mut from: u64, mut to: u64, mut n: u64) {
        // SAFETY: plain notes.
        unsafe {
            (self.p.gpu_copies)(from, to, n);
            (self.p.shadow_reads)(from, n);
        }
        self.diag_read(from, n);
        // SAFETY: as above.
        unsafe { (self.p.shadow_writes)(to, n) };
        while n != 0 {
            let ((a, source), (b, target)) = (self.run(from, n), self.run(to, n));
            let k = a.min(b);
            if k == 0 {
                static SAID: AtomicI32 = AtomicI32::new(0);
                self.red_few(&SAID, || {
                    let which = if a != 0 {
                        "the destination"
                    } else {
                        "the source"
                    };
                    format!(
                        "buffer copy {} → {} ({n} bytes): {which} is not in placed guest RAM",
                        Address(from),
                        Address(to)
                    )
                });
                return;
            }
            self.copy(source, target, k);
            (from, to, n) = (from.wrapping_add(k), to.wrapping_add(k), n - k);
        }
    }

    fn fill(&self, mut to: u64, mut n: u64, value: u32) {
        // SAFETY: plain notes.
        unsafe {
            (self.p.gpu_fills)(to, n, value);
            (self.p.shadow_writes)(to, n);
        }
        if (to | n) & 3 != 0 {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!(
                    "buffer fill at {} of {n} bytes is not 4-byte aligned",
                    Address(to)
                )
            });
            return;
        }
        let f = &self.d.fns;
        while n != 0 {
            let (k, (buffer, at)) = self.run(to, n);
            if k == 0 {
                static SAID: AtomicI32 = AtomicI32::new(0);
                self.h.red_once(&SAID, || {
                    format!("buffer fill at {} is not in placed guest RAM", Address(to))
                });
                return;
            }
            // SAFETY: a buffer the replay has, outside a pass.
            unsafe { call!(f.fill_buffer(self.cmd(), buffer, at, k & !3, value)) };
            (to, n) = (to.wrapping_add(k), n - k);
        }
    }

    /// Bytes of the record's, in the GPU's order: through scratch memory.
    fn update(&self, data: &[u8], to: u64) {
        let n = data.len() as u64;
        // SAFETY: plain notes; the bytes outlive the call.
        unsafe {
            (self.p.gpu_updates)(to, n, data.as_ptr().cast());
            (self.p.shadow_writes)(to, n);
        }
        if n == 0 {
            return;
        }
        let Some(s) = self.scratch(n, 16) else {
            return;
        };
        // SAFETY: the scratch memory has room for them.
        unsafe { s.bytes.copy_from_nonoverlapping(data.as_ptr(), data.len()) };
        let mut done = 0;
        while done < n {
            let at = to.wrapping_add(done);
            let (k, target) = self.run(at, n - done);
            if k == 0 {
                static SAID: AtomicI32 = AtomicI32::new(0);
                self.h.red_once(&SAID, || {
                    format!(
                        "inline buffer update at {} is not in placed guest RAM",
                        Address(at)
                    )
                });
                return;
            }
            self.copy((s.buffer, s.offset + done), target, k);
            done += k;
        }
    }

    /// The one aspect a copy with a buffer moves; None for packed depth and stencil, which NVN interleaves.
    fn aspect(&self, im: &PnTexImg, what: &str) -> Option<u32> {
        match im.f.vk {
            _ if im.f.kind < 3 => Some(ASPECT_COLOR),
            D16 | D32F => Some(ASPECT_DEPTH),
            S8 => Some(ASPECT_STENCIL),
            _ => {
                static SAID: AtomicI32 = AtomicI32::new(0);
                self.h.red_once(&SAID, || {
                    format!(
                        "{what} of a packed depth-stencil texture (format {:#x}) is not on Vulkan yet: NVN's buffer layout interleaves what Vulkan copies by aspect",
                        im.d.format
                    )
                });
                None
            }
        }
    }

    pub(super) fn image(&self, t: &PnNvnTexture, how: c_int) -> *mut PnTexImg {
        // SAFETY: a texture a record names lives until the replay is past it.
        unsafe { (self.p.image)(t, self.cmd(), how) }
    }

    /// The texture's image with the texels the texture has, None when the copy has to be left out.
    fn plain_image(&self, t: &PnNvnTexture, into: bool) -> Option<*mut PnTexImg> {
        let how = |plain| match into {
            true if plain => PN_VKB_COPY_INTO_PLAIN,
            true => PN_VKB_COPY_INTO,
            false => PN_VKB_COPY_FROM,
        };
        let image = self.image(t, how(true));
        // SAFETY: null or a live image.
        let im = unsafe { image.as_ref() }?;
        if into {
            // SAFETY: a live image.
            unsafe { (self.c.own)(image, self.cmd()) };
        }
        if im.astc_transcode == 0 {
            return Some(image);
        }
        if !into && is_bcn_nvn_format(im.d.format) {
            self.count(INTO_BUFFER);
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!(
                    "astc transcode: copy_t2b of BCn format {:#x} refused (no ASTC-to-BCn encoder)",
                    im.d.format
                )
            });
            return None;
        }
        let why: &CStr = if into { c"copy_b2t" } else { c"copy_t2b" };
        let named = || why.to_str().unwrap_or_default();
        // SAFETY: a live image, outside a pass.
        if unsafe { (self.p.make_plain)(image, self.cmd(), why.as_ptr()) } == 0 {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!(
                    "astc transcode: {} {:#x} demote failed: skipped",
                    named(),
                    t.d.format
                )
            });
            return None;
        }
        let image = self.image(t, how(false));
        // SAFETY: null or a live image.
        if unsafe { image.as_ref() }.is_none_or(|im| im.astc_transcode != 0 || im.inited == 0) {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!(
                    "astc transcode: {} {:#x} still transcoded or uninitialized after demote: skipped",
                    named(),
                    t.d.format
                )
            });
            return None;
        }
        Some(image)
    }

    /// Between a buffer in guest memory and a texture. Rows are `row_stride` bytes apart and layers `image_stride`, tight
    /// where those are 0. 0, or [`PN_VKB_CLEAR_UNSCALED`].
    fn texture(&self, c: &PCopyB2t, into: bool, (row_stride, image_stride): (u64, u64)) -> u32 {
        // SAFETY: null or a texture the record names.
        let Some(t) = (unsafe { (c.tex as *const PnNvnTexture).as_ref() }) else {
            return 0;
        };
        let Some(image) = self.plain_image(t, into) else {
            return 0;
        };
        // SAFETY: a live image.
        let im = unsafe { &*image };
        let why = if into {
            PN_VKB_UNSCALE_INTO
        } else {
            PN_VKB_UNSCALE_FROM
        };
        // the buffer's texels are the texture's size, so a scaled image is made 1x first, and stays so
        // SAFETY: a live image, outside a pass.
        if im.rsc != 0 && unsafe { (self.p.unscale)(image, self.cmd(), why) } == 0 {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!(
                    "res scale: a buffer copy with scaled texture serial {} was left out (it could not be made 1x then)",
                    im.serial
                )
            });
            return PN_VKB_CLEAR_UNSCALED;
        }
        let what = if into {
            "buffer → texture copy"
        } else {
            "texture → buffer copy"
        };
        let Some(aspect) = self.aspect(im, what) else {
            return 0;
        };
        if game_samples(im) > 1 {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h
                .red_once(&SAID, || "buffer copy of a multisampled texture".into());
            return 0;
        }
        let v = record_view(&c.view, c.has_view);
        let set = |bit| v.as_ref().filter(|v| v.set & bit != 0);
        let game_level: u32 = set(PnNvnTextureView::LEVELS).map_or(0, |v| v.base_level.into());
        let first: u32 = set(PnNvnTextureView::LAYERS).map_or(0, |v| v.min_layer.into());
        let written = if into { game_level as c_int } else { -1 };
        // SAFETY: a live image, outside a pass.
        unsafe { (self.p.complete)(image, written, self.cmd()) };
        let Some(level) = image_level(im, game_level) else {
            return 0;
        };
        let [x, y, z, width, height, depth] = c.r;
        if width <= 0 || height <= 0 {
            return 0;
        }
        let r = Region {
            image,
            t,
            aspect,
            level,
            game_level,
            first,
            volume: im.depth > 1 || t.d.target == TARGET_3D,
            layers: depth.max(1) as u32,
            strides: (row_stride, image_stride),
            c,
        };
        let f = &im.f;
        if is_bcn_nvn_format(im.d.format) && f.bw == 1 && f.bh == 1 {
            // the buffer holds blocks, the image decoded texels
            return if into {
                self.decoded(&r)
            } else {
                self.refuse_blocks(im.d.format);
                0
            };
        }
        let available = slices(im, level);
        let Some(batches) = copy_batches(first, z, r.layers, available, r.volume, REGIONS) else {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || format!(
                "{what}: view layer {first}, z {z} and {} slices exceed level {level} with {available} slices", r.layers
            ));
            return 0;
        };
        let (bw, bh, bpb) = (u64::from(f.bw), u64::from(f.bh), u64::from(f.bpb));
        let row_bytes = (width as u64).div_ceil(bw) * bpb;
        let rows = (height as u64).div_ceil(bh);
        let mut row = if row_stride != 0 {
            row_stride
        } else {
            row_bytes
        };
        let mut layer_bytes = if image_stride != 0 {
            image_stride
        } else {
            row.wrapping_mul(rows)
        };
        if row % bpb != 0 {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!("buffer copy row stride {row} is not a whole number of {bpb}-byte blocks")
            });
            return 0;
        }
        let layers = u64::from(r.layers);
        let span = layer_bytes
            .wrapping_mul(layers - 1)
            .wrapping_add(row.wrapping_mul(rows - 1))
            .wrapping_add(row_bytes);
        // a whole block and a multiple of 4
        let align = match (aspect, bpb % 4, bpb % 2) {
            (ASPECT_COLOR, 0, _) => bpb,
            (ASPECT_COLOR, _, 0) => 2 * bpb,
            (ASPECT_COLOR, ..) => 4 * bpb,
            _ => 4,
        };
        let mut staged = false;
        let guest = match self.whole(c.src, span) {
            Some(place) => place,
            None => {
                let Some(place) = into.then(|| self.stage(c.src, span, align * 16)).flatten()
                else {
                    static SAID: AtomicI32 = AtomicI32::new(0);
                    self.red_few(&SAID, || {
                        let end = if into {
                            "buffer → texture copy source"
                        } else {
                            "texture → buffer copy destination"
                        };
                        format!(
                            "{end} at {} ({span} bytes) is not in placed guest RAM",
                            Address(c.src)
                        )
                    });
                    return 0;
                };
                staged = true;
                place
            }
        };
        // Vulkan wants block-aligned offsets, and layers a whole number of rows apart
        let bounce = guest.1 % align != 0 || layer_bytes % row != 0;
        let mut place = guest;
        let f = &self.d.fns;
        let strides = (row, layer_bytes);
        let guest_rows = |tight| {
            copy_rows(
                guest,
                tight,
                [row_bytes, rows, layers],
                strides,
                into,
                |src, dst, batch| {
                    // SAFETY: the whole guest span and scratch are live, outside a pass.
                    unsafe {
                        call!(f.copy_buffer(
                            self.cmd(),
                            src,
                            dst,
                            batch.len() as u32,
                            batch.as_ptr()
                        ))
                    }
                },
            );
        };
        if bounce {
            let bytes = (row_bytes * rows).wrapping_mul(layers);
            let Some(s) = self.scratch(bytes, align * 16) else {
                return 0;
            };
            place = (s.buffer, s.offset);
            if into {
                guest_rows(place);
                self.barrier((HERE, line!()));
            }
            (row, layer_bytes) = (row_bytes, row_bytes * rows);
        }
        let mut regions = [BufferImageCopy::default(); REGIONS];
        if into {
            if !staged {
                self.diag_read(c.src, span);
            }
        } else {
            // SAFETY: plain notes for the entire destination, once per copy.
            unsafe {
                (self.p.gpu_writes)(c.src, span);
                (self.p.shadow_writes)(c.src, span);
            }
        }
        for batch in batches {
            let count = batch.len();
            for (region, i) in regions.iter_mut().zip(batch) {
                *region = BufferImageCopy {
                    buffer_offset: place.1.wrapping_add(u64::from(i).wrapping_mul(layer_bytes)),
                    row_length: (row / bpb * bw) as u32,
                    image_height: (layer_bytes / row * bh) as u32,
                    aspect,
                    level,
                    layer: r.layer(i),
                    layers: 1,
                    offset: [x, y, if r.volume { z } else { 0 }],
                    extent: [
                        width as u32,
                        height as u32,
                        if r.volume { r.layers } else { 1 },
                    ],
                };
            }
            // SAFETY: both resources are live, outside a pass. Each batch fits the region array.
            unsafe {
                if into {
                    call!(f.copy_buffer_to_image(
                        self.cmd(),
                        place.0,
                        im.img as u64,
                        LAYOUT_GENERAL,
                        count as u32,
                        regions.as_ptr()
                    ));
                } else {
                    call!(f.copy_image_to_buffer(
                        self.cmd(),
                        im.img as u64,
                        LAYOUT_GENERAL,
                        place.0,
                        count as u32,
                        regions.as_ptr()
                    ));
                }
            }
        }
        if into {
            // SAFETY: a live image, after all of its regions.
            unsafe { (self.c.written)(image, HERE.as_ptr(), line!() as c_int) };
            self.mirror(&r, place, layer_bytes, row, row.wrapping_mul(rows));
        } else if bounce {
            self.barrier((HERE, line!()));
            guest_rows(place);
        }
        self.operation();
        self.barrier((HERE, line!()));
        0
    }

    /// Guest memory that is in no buffer, read by the CPU into scratch memory.
    fn stage(&self, addr: u64, bytes: u64, align: u64) -> Option<Place> {
        if bytes > CPU_BYTES {
            return None;
        }
        let s = self.staging(bytes, align)?;
        // SAFETY: the scratch memory has room for them.
        if unsafe { (self.p.read_now)(addr, bytes, s.bytes.cast()) } == 0 {
            return None;
        }
        static SAID: AtomicI32 = AtomicI32::new(0);
        if SAID.fetch_add(1, Relaxed) < 8 {
            self.h.log(format!(
                "buffer -> texture copy: staged {bytes} bytes from unplaced/virtual source {}",
                Address(addr)
            ));
        }
        Some((s.buffer, s.offset))
    }

    /// The copied layers into the texture's own storage, until one is not taken.
    fn mirror(&self, r: &Region<'_>, (buffer, offset): Place, apart: u64, row: u64, bytes: u64) {
        if r.volume {
            return;
        }
        for i in 0..r.layers {
            let at = offset.wrapping_add(u64::from(i).wrapping_mul(apart));
            let (layer, region) = (r.layer(i), &raw const r.c.r);
            // SAFETY: a live image and texture, a buffer of the replay's, outside a pass.
            let took = unsafe {
                (self.p.mirror)(
                    self.cmd(),
                    r.image,
                    r.t,
                    r.game_level,
                    layer,
                    region,
                    buffer,
                    at,
                    row as usize,
                    bytes as usize,
                )
            };
            if took == 0 {
                break;
            }
        }
    }

    /// Blocks out of an image of decoded texels would need an encoder.
    #[cold]
    fn refuse_blocks(&self, nvn: i32) {
        self.count(INTO_BUFFER);
        let n = pn_rg_refusal_count(0x10000 | nvn as u32);
        if some(n) {
            self.h.red(format!(
                "texture → buffer copy of software-decoded BCn texture format {nvn:#x}: not done (the image holds decoded texels, the buffer wants blocks; {n} so far)"
            ));
        }
    }
}

/// A copy between a buffer and a texture, resolved.
struct Region<'a> {
    image: *mut PnTexImg,
    t: &'a PnNvnTexture,
    aspect: u32,
    level: u32,
    /// The level as the game counts them.
    game_level: u32,
    /// The view's first layer.
    first: u32,
    volume: bool,
    layers: u32,
    /// The game's strides of rows and layers, 0 = tight.
    strides: (u64, u64),
    c: &'a PCopyB2t,
}

impl Region<'_> {
    /// The image's layer of the copy's `i`-th; a volume's slices are no layers.
    fn layer(&self, i: u32) -> u32 {
        if self.volume {
            return 0;
        }
        self.first.wrapping_add(self.c.r[2] as u32).wrapping_add(i)
    }
}

/// What a copy of 4x4 blocks reads of its buffer: the span, the bytes from row to row and from slice to slice, and the whole
/// rows and slices the decoder may index, never less than the span. None for a stride that is negative, shorter than a row,
/// or past what 64 bits count.
fn blocks_span(block: u64, [w, h, layers]: [u64; 3], strides: (u64, u64)) -> Option<[u64; 4]> {
    let forward = |stride: u64| (stride <= i64::MAX as u64).then_some(stride);
    let (row, image) = (forward(strides.0)?, forward(strides.1)?);
    let (rows, bytes) = (h.div_ceil(4), w.div_ceil(4) * block);
    let row = if row != 0 { row } else { bytes };
    let all = row.checked_mul(rows)?;
    let image = if image != 0 { image } else { all };
    let last = image.checked_mul(layers - 1)?;
    let span = last.checked_add(all - row)?.checked_add(bytes)?;
    (row >= bytes && span != 0).then_some([span, row, image, last.checked_add(all)?])
}

impl Copying<'_> {
    /// Into a texture whose image holds decoded texels: the blocks are read as the GPU sees them at this point of the queue,
    /// decoded by the CPU and uploaded.
    fn decoded(&self, r: &Region<'_>) -> u32 {
        // SAFETY: a live image.
        let im = unsafe { &*r.image };
        let (nvn, src) = (im.d.format, r.c.src);
        let [x, y, z, width, height, _] = r.c.r;
        macro_rules! refuse {
            ($($text:tt)*) => {{
                static SAID: AtomicI32 = AtomicI32::new(0);
                self.h.red_once(&SAID, || format!($($text)*));
                return 0;
            }};
        }
        let (mut bw, mut bh) = (0, 0);
        // SAFETY: results of its own.
        let block = unsafe { pn_tex_block(nvn, &mut bw, &mut bh) };
        if block <= 0 || bw != 4 || bh != 4 {
            refuse!(
                "buffer → texture copy: software-decoded BCn format {nvn:#x} has no 4x4 block size"
            );
        }
        let (lw, lh) = level_size(im, r.level);
        let on_a_block = x >= 0 && y >= 0 && z >= 0 && x % 4 == 0 && y % 4 == 0;
        if !on_a_block || x as u32 >= lw || y as u32 >= lh {
            refuse!(
                "buffer → texture copy into software-decoded BCn format {nvn:#x}: region {x},{y},{z} is not on a block inside the {lw}x{lh} level"
            );
        }
        // The buffer is laid out for the region as the game gave it; the image takes only the level's own texels (NVN lets
        // a 4x4 region cover a 2x2 level, Vulkan does not)
        let (w, h) = (
            (width as u32).min(lw - x as u32),
            (height as u32).min(lh - y as u32),
        );
        let (first, layers, all) = (
            if r.volume { 0 } else { r.first },
            r.layers,
            slices(im, r.level),
        );
        if u64::from(first) + z as u64 + u64::from(layers) > all.into() {
            refuse!(
                "buffer → texture copy into software-decoded BCn format {nvn:#x}: slices {first}+{z}+{layers} beyond the level's {all}"
            );
        }
        let count = u64::from(layers);
        let size = [width as u64, height as u64, count];
        let spans = blocks_span(block as u64, size, r.strides);
        // (the bytes past the span are zeros)
        let [span, row, image, need] = spans.unwrap_or([0; 4]);
        let texel_row = u64::from(w) * u64::from(im.f.bpb);
        let slice = (texel_row * u64::from(h)).next_multiple_of(16);
        let texels = slice.wrapping_mul(count);
        if spans.is_none() || need > CPU_BYTES || texels > DECODED_BYTES {
            refuse!(
                "buffer → texture copy into software-decoded BCn format {nvn:#x}: {width}x{height}x{layers} region, row {row}, image {image}: {span} source bytes not decoded"
            );
        }
        let mut own = Vec::<u8>::new();
        if own.try_reserve_exact(need as usize).is_err() {
            refuse!(
                "buffer → texture copy into software-decoded BCn: no memory for {need} source bytes"
            );
        }
        // SAFETY: there is room for `need`, which is no less than the span.
        let known = unsafe {
            let past = own.as_mut_ptr().add(span as usize);
            past.write_bytes(0, (need - span) as usize);
            (self.p.read_as_gpu)(src, span, own.as_mut_ptr().cast()) != 0
        };
        let blocks = if known {
            own.as_ptr()
        } else {
            // A GPU write that is not in the recorded transfers (a shader's store, a texture → buffer copy) lies over the
            // source: read it back once that work is done
            let place = self.whole(src, span);
            let places = place.and_then(|from| Some((from, self.staging(need, 16)?)));
            let Some((from, back)) = places else {
                static SAID: AtomicI32 = AtomicI32::new(0);
                self.red_few(&SAID, || {
                    format!(
                        "buffer → texture copy source at {} ({span} bytes) for software-decoded BCn format {nvn:#x}: written by the GPU and not in placed guest RAM: not copied",
                        Address(src)
                    )
                });
                return 0;
            };
            // The wait submits the command buffer as it stands: no pass open, no clear or uniform update waiting (the
            // replay's order before a copy; kept if that changes)
            // SAFETY: on the replay thread.
            unsafe {
                if (self.p.pass_open)() != 0 {
                    static SAID: AtomicI32 = AtomicI32::new(0);
                    self.h.red_once(&SAID, || {
                        "buffer → texture copy into software-decoded BCn: a render pass was still open before the wait for its source: ended here".into()
                    });
                }
                (self.c.end_pass)(PN_RG_END_WORK);
                (self.p.flush_updates)();
            }
            self.barrier((HERE, line!()));
            self.copy(from, (back.buffer, back.offset), span);
            // SAFETY: on the replay thread, outside a pass.
            if unsafe { (self.p.submit_and_wait)() } == 0 {
                refuse!(
                    "buffer → texture copy into software-decoded BCn format {nvn:#x}: the wait for its GPU-written source failed"
                );
            }
            if self.count(WAITED) < 8 {
                self.h.log(format!(
                    "sw-bcn copy waited for GPU source: {} ({span} bytes) format {nvn:#x} level {}",
                    Address(src),
                    r.level
                ));
            }
            // SAFETY: the scratch memory has `need` bytes, and the GPU is done with it.
            unsafe {
                back.bytes
                    .add(span as usize)
                    .write_bytes(0, (need - span) as usize)
            };
            back.bytes.cast_const()
        };
        let Some(made) = self.staging(texels, 16) else {
            refuse!(
                "buffer → texture copy into software-decoded BCn: no staging for {texels} decoded bytes"
            );
        };
        for i in 0..count {
            // SAFETY: `blocks` has `need` bytes and `made` room for `texels`, whole slices of both.
            let done = unsafe {
                let from = blocks.add((i * image) as usize);
                let to = made.bytes.add((i * slice) as usize);
                (self.p.decode)(nvn, w, h, from, row as usize, to, texel_row as usize)
            };
            if done == 0 {
                refuse!(
                    "buffer → texture copy into software-decoded BCn: decode failed for NVN format {nvn:#x}"
                );
            }
        }
        let f = &self.d.fns;
        for i in 0..layers {
            let region = BufferImageCopy {
                buffer_offset: made.offset + u64::from(i) * slice,
                aspect: r.aspect,
                level: r.level,
                layer: r.layer(i),
                layers: 1,
                offset: [x, y, if r.volume { z + i as i32 } else { 0 }],
                extent: [w, h, 1],
                ..Default::default()
            };
            // SAFETY: a live image and a buffer of the replay's, outside a pass.
            unsafe {
                call!(f.copy_buffer_to_image(
                    self.cmd(),
                    made.buffer,
                    im.img as u64,
                    LAYOUT_GENERAL,
                    1,
                    &region
                ));
            }
        }
        // SAFETY: a live image.
        unsafe { (self.c.written)(r.image, HERE.as_ptr(), line!() as c_int) };
        self.operation();
        self.count(DECODED);
        // The same blocks into the texture's own storage, in the queue's order; that reads the copy's source buffer
        if !r.volume {
            if let Some(place) = self.whole(src, span) {
                self.diag_read(src, span);
                self.mirror(
                    r,
                    place,
                    image,
                    row,
                    span.wrapping_sub(image.wrapping_mul(count - 1)),
                );
            } else {
                // (decoded from what the CPU read alone: the storage keeps what it held)
                let n = self.count(NOT_MIRRORED) + 1;
                if some(n) {
                    self.h.log(format!(
                        "buffer → texture copy into software-decoded BCn format {nvn:#x}: source {} not in placed guest RAM, its storage not mirrored ({n} so far)",
                        Address(src)
                    ));
                }
            }
        }
        self.barrier((HERE, line!()));
        0
    }
}

static COPIES: OnceLock<PnVkbCopyHost> = OnceLock::new();

/// Hands over what a copy needs of the replay. The first call counts.
///
/// # Safety
///
/// `p` points to it; the callbacks stay callable from the replay thread, and the counters live on.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_copy_host(p: *const PnVkbCopyHost) {
    // SAFETY: as documented.
    if let Some(p) = unsafe { p.as_ref() } {
        let _ = COPIES.set(*p);
    }
}

pub(super) fn copying<T: Default>(t: Scale, f: impl FnOnce(&Copying<'_>) -> T) -> T {
    let (Some(h), Some(c), Some(p), Some(d)) = (
        super::host(),
        super::clears::host(),
        COPIES.get(),
        super::device(),
    ) else {
        return T::default();
    };
    f(&Copying { h, c, p, d, t })
}

/// Copies `n` bytes of guest memory on the GPU.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_buffer_copy(from: u64, to: u64, n: u64) {
    copying(Scale::default(), |x| x.buffers(from, to, n));
}

/// Fills `n` bytes of guest memory with a word on the GPU.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_buffer_fill(to: u64, n: u64, value: u32) {
    copying(Scale::default(), |x| x.fill(to, n, value));
}

/// Writes `n` bytes of a record into guest memory on the GPU.
///
/// # Safety
///
/// `data` has `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_buffer_update(data: *const c_void, to: u64, n: u64) {
    let data = if n == 0 {
        &[]
    } else {
        // SAFETY: as documented.
        unsafe { std::slice::from_raw_parts(data.cast::<u8>(), n as usize) }
    };
    copying(Scale::default(), |x| x.update(data, to));
}

/// `CopyBufferToTexture` (`into`) and `CopyTextureToBuffer`, with the queue's strides: what it did, as a clear says it.
///
/// # Safety
///
/// `c` is the record; on the replay thread, with a command buffer and no pass open.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_buffer_texture(
    c: *const c_void,
    into: bool,
    row_stride: i64,
    image_stride: i64,
) -> u32 {
    // SAFETY: as documented.
    let c = unsafe { &*c.cast::<PCopyB2t>() };
    copying(Scale::default(), |x| {
        x.texture(c, into, (row_stride as u64, image_stride as u64))
    })
}

/// `CopyTextureToTexture` and `Downsample`: what it did, as a clear says it, and `PN_VKB_COPY_RESCALED`. `scaled`: images may
/// be scaled, by `scale` quarters.
///
/// # Safety
///
/// `c` is the record; on the replay thread, with a command buffer and no pass open.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_texture_copy(c: *const c_void, scaled: bool, scale: u32) -> u32 {
    // SAFETY: as documented.
    let c = unsafe { &*c.cast::<PCopyT2t>() };
    copying(Scale { scaled, scale }, |x| x.between(c))
}

#[cfg(test)]
mod tests {
    use super::{REGIONS, blocks_span, copy_rows};

    #[test]
    fn bounced_rows_keep_offsets_and_padding_in_both_directions() {
        let bytes = 1280 * 4;
        let row = bytes + 128;
        let rows = 720;
        let layer = row * rows + 16;
        for into in [true, false] {
            let mut commands = 0;
            let mut i = 0;
            copy_rows(
                (1, 3),
                (2, 256),
                [bytes, rows, 2],
                (row, layer),
                into,
                |src, dst, batch| {
                    assert_eq!((src, dst), if into { (1, 2) } else { (2, 1) });
                    assert!((1..=REGIONS).contains(&batch.len()));
                    commands += 1;
                    for r in batch {
                        let at = 3 + (i / rows) * layer + (i % rows) * row;
                        let packed = 256 + i * bytes;
                        assert_eq!(
                            (r.from, r.to),
                            if into { (at, packed) } else { (packed, at) }
                        );
                        assert_eq!(r.size, bytes);
                        i += 1;
                    }
                },
            );
            assert_eq!(i, 2 * rows);
            assert_eq!(commands, 24);
        }
    }

    #[test]
    fn bounced_rows_never_batch_across_short_layers_or_overlapping_ranges() {
        for (buffer, row, expected) in [(1, 16, 1), (2, 8, 1), (2, 16, 4), (2, 1 << 63, 1)] {
            let mut copied = 0;
            copy_rows(
                (1, 0),
                (buffer, 512),
                [16, 4, 2],
                (row, 16),
                false,
                |_, _, batch| {
                    assert_eq!(batch.len(), expected);
                    copied += batch.len();
                },
            );
            assert_eq!(copied, 8);
        }
    }

    #[test]
    fn a_copy_of_blocks_reads_what_its_strides_say() {
        for (block, size, strides, made) in [
            // tight, of 16 and of 8 bytes a block
            (16, [256, 256, 1], (0, 0), [65536, 1024, 65536, 65536]),
            (8, [256, 256, 1], (0, 0), [32768, 512, 32768, 32768]),
            // part blocks count whole
            (8, [6, 6, 1], (0, 0), [32, 16, 32, 32]),
            (16, [6, 6, 1], (0, 0), [64, 32, 64, 64]),
            // the last row and the last slice end with their blocks
            (
                16,
                [256, 256, 1],
                (4096, 0),
                [4096 * 63 + 1024, 4096, 4096 * 64, 4096 * 64],
            ),
            (
                8,
                [16, 16, 3],
                (0, 1000),
                [2000 + 32 * 3 + 32, 32, 1000, 2128],
            ),
            (8, [16, 16, 3], (0, 0), [128 * 3, 32, 128, 128 * 3]),
        ] {
            assert_eq!(blocks_span(block, size, strides), Some(made));
        }
        for strides in [
            // a row longer than its stride
            (8, 0),
            // backwards, where the span would be past what is allocated
            (-4096_i64 as u64, 8192),
            (0, -8_i64 as u64),
            // more than 64 bits count
            (0, i64::MAX as u64),
            (i64::MAX as u64, 0),
        ] {
            assert_eq!(blocks_span(16, [8, 8, 4], strides), None);
        }
    }
}
