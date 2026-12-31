// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A BCn texture whose image holds ASTC blocks (`super::super::astc`): the storage's BCn blocks into scratch, then a
//! dispatch for each level of each layer that encodes them, into the image itself or into scratch that is copied. Or, by
//! default, no dispatch: the upload helpers encode them (`rt_texture::astc_blocks`) and the GPU only copies. New textures
//! come many at a time, and the GPU stood still for 0.4 to 0.9 us a block of them (Mali-G57), longer than the frame took.

use super::super::astc::{PnVkbAstcDispatch, pn_vkb_astc_dispatch};
use super::super::vk::*;
use super::super::{PnVkbKeptMemory, Tex, lock, tex};
use super::tracked::pn_mem_vp_copy;
use super::whole::copy_rows;
use super::workers::{Batch, Later, Part, Work};
use super::{Completion, Room};
use rt_ir::objects::PnNvnTexture;
use rt_texture::astc_blocks::encodes;
use rt_texture::format::{nvn_block, vk};
use rt_texture::image::PnTexImg;
use rt_texture::layout::{target, tiled_level};
use rt_texture::linear::is_linear;
use rt_texture::sparse::level_range;
use rt_texture::texown::pn_tex_retire_fence;
use rt_texture::upload::{Rows, row_bytes};
use std::ffi::c_void;
use std::ptr::{from_ref, null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// Blocks one upload batch encodes at most, so that none keeps the GPU for long.
const BATCH_BLOCKS: u64 = 16384;
/// The largest storage of a sparse pool that is gathered whole.
const GATHERED_MAX: u64 = 16 << 20;
/// Scratch the helpers fill with ASTC blocks before they are copied.
const RUN_BYTES: usize = 16 << 20;
/// Bytes of the storage's blocks a helper takes at a time.
const PART_BYTES: usize = 16 << 10;
/// ASTC blocks that are made at once: to hand them out takes as long.
const AT_ONCE: usize = 1 << 10;
/// The most bytes of BCn blocks that wait for the helpers.
const LATER_BYTES: usize = 32 << 20;

/// What the open upload batch copies and is not encoded yet.
static LATER: Mutex<Later> = Mutex::new(Later::new());

/// The blocks encoded in the open upload batch, and which that is.
#[derive(Clone, Copy)]
struct InBatch {
    batch: u64,
    blocks: u64,
}

static IN_BATCH: Mutex<InBatch> = Mutex::new(InBatch {
    batch: 0,
    blocks: 0,
});

unsafe extern "C" fn destroy_view(view: *mut c_void) {
    if let Some(t) = tex() {
        // SAFETY: a view of this device the GPU is done with.
        unsafe { (t.vk.destroy_image_view)(t.device(), view as u64, null()) }
    }
}

/// An encoding under way.
struct Encoding<'a> {
    im: &'a PnTexImg,
    t: &'a PnNvnTexture,
    /// The storage, or a copy of a sparse pool's.
    from: *const u8,
    is_copy: bool,
    cmd: Handle,
    in_batch: bool,
    /// The copies of the encoded blocks into the image, for later: the dispatches need no barrier between them.
    copies: Vec<(u64, BufferImageCopy)>,
    /// What the helpers are to encode, how many levels of layers that is and the bytes it becomes.
    parts: Vec<Part>,
    pieces: usize,
    room: usize,
    /// The storage's blocks, taken out for parts that are encoded while the recording goes on.
    taken: Vec<Vec<u8>>,
}

/// The rows of `all` in parts, each as much as a helper takes at a time.
pub(super) fn in_parts(all: Part) -> impl Iterator<Item = Part> {
    let each = (PART_BYTES / all.rows.pitch).max(1) as u32;
    let (first, end) = (all.rows.y0, all.rows.y1);
    (first..end).step_by(each as usize).map(move |y0| Part {
        rows: Rows {
            y0,
            y1: (y0 + each).min(end),
            ..all.rows
        },
        ..all
    })
}

/// A level of a layer, in texels and in blocks of 16.
#[derive(Clone, Copy)]
struct Slice {
    level: u32,
    layer: u32,
    w: u32,
    h: u32,
    across: u32,
    down: u32,
    /// Bytes of a row of the storage's blocks.
    pitch: usize,
}

impl Encoding<'_> {
    /// Whether the storage has the slice's blocks.
    fn has(&self, s: &Slice) -> bool {
        let (d, l) = (&self.t.d, &self.t.L);
        if is_linear(d) {
            let row = row_bytes(self.im, d, l, s.pitch);
            let end = u64::from(s.down.max(1) - 1) * row as u64 + s.pitch as u64;
            return (!self.is_copy && l.size == 0) || s.down == 0 || end <= l.size;
        }
        if !self.is_copy {
            return true;
        }
        let (at, n) = level_range(d, l, s.level + self.im.base, s.layer);
        let size = (s.pitch * s.down as usize) as u64;
        at <= l.size && n <= l.size - at && size <= n
    }

    fn rows(&self, s: &Slice, y0: u32, y1: u32) -> Rows {
        Rows {
            level: tiled_level(&self.t.d, &self.t.L, s.level + self.im.base, s.layer),
            y0,
            y1,
            pitch: s.pitch,
        }
    }

    /// The slice's BCn blocks to `to`.
    fn take(&self, s: &Slice, to: *mut u8) -> bool {
        if !self.has(s) {
            return false;
        }
        if is_linear(&self.t.d) {
            let row = row_bytes(self.im, &self.t.d, &self.t.L, s.pitch);
            // SAFETY: the rows lie in the storage; scratch for them.
            unsafe { copy_rows(self.from, row, to, s.pitch, 0..s.down) };
            return true;
        }
        // SAFETY: the storage has the level; scratch for its rows.
        unsafe { self.rows(s, 0, u32::MAX).take(self.from, to) }
    }

    /// The copy of a slice's ASTC blocks from scratch into the image.
    fn copy(&mut self, s: &Slice, from: &PnVkbKeptMemory) {
        let region = BufferImageCopy {
            buffer_offset: from.offset,
            row_length: s.across * 4,
            image_height: s.down * 4,
            aspect: self.im.aspect,
            level: s.level,
            layer: s.layer,
            layers: 1,
            extent: [s.w, s.h, 1],
            ..Default::default()
        };
        self.copies.push((from.buffer, region));
    }
}

impl Tex {
    /// Encodes all of the texture; `cmd` becomes what to go on in. The bytes of the ASTC blocks, None: it was cut short.
    fn encode(&self, im: &PnTexImg, t: &PnNvnTexture, cmd: &mut Handle) -> Option<u64> {
        let d = &t.d;
        let (block, bw, bh) = nvn_block(d.format);
        if im.astc_transcode == 0
            || cmd.is_null()
            || d.target == target::D3
            || im.is_video != 0
            || im.vbind != 0
            || !im.rs.is_null()
            || (bw, bh) != (4, 4)
            || block == 0
        {
            return None;
        }
        let (levels, layers) = if is_linear(d) {
            (1, 1)
        } else {
            (im.levels, im.layers)
        };
        let total = levels * layers;
        if total == 0 || t.mem.is_null() {
            return None;
        }
        let mut gathered = Room::default();
        let mut from = t.mem.cast_const();
        if !im.vpool.is_null() {
            if t.L.size == 0 || t.L.size > GATHERED_MAX {
                return None;
            }
            let copy = gathered.of(t.L.size as usize)?;
            // SAFETY: room for the storage's bytes.
            unsafe { pn_mem_vp_copy(im.vpool.cast(), copy.cast(), t.mem.addr() as u64, t.L.size) };
            from = copy;
        }
        let mut e = Encoding {
            im,
            t,
            from,
            is_copy: !im.vpool.is_null(),
            cmd: *cmd,
            // SAFETY: the command buffer being recorded.
            in_batch: unsafe { (self.host.upload.is_batch)(*cmd) } != 0,
            copies: Vec::new(),
            parts: Vec::new(),
            pieces: 0,
            room: 0,
            taken: Vec::new(),
        };
        let on_cpu = self.converts_bcn();
        if on_cpu {
            self.room_to_keep();
            if !encodes(d.format) {
                return None;
            }
        }
        self.this_batch();
        let mut bytes = 0;
        for i in 0..total {
            let level = i / layers;
            let side = |n: u32| n.checked_shr(level).unwrap_or(0).max(1);
            let (w, h) = (side(im.w), side(im.h));
            let s = Slice {
                level,
                layer: i % layers,
                w,
                h,
                across: w.div_ceil(4),
                down: h.div_ceil(4),
                pitch: w.div_ceil(4) as usize * usize::from(block),
            };
            if is_linear(d) && row_bytes(im, d, &t.L, s.pitch) < s.pitch {
                return None;
            }
            let blocks = u64::from(s.across) * u64::from(s.down);
            if on_cpu {
                self.hand_out(&mut e, &s)?;
                if e.room >= RUN_BYTES || i + 1 == total {
                    self.run_parts(&mut e)?;
                    self.copy_encoded(&mut e, false);
                    // null when there is nothing to go on in: what was recorded in is sent
                    e.cmd = self.go_on(e.cmd).unwrap_or(null_mut());
                    *cmd = e.cmd;
                    if e.cmd.is_null() && i + 1 < total {
                        return None;
                    }
                    // SAFETY: a plain query; it may be the submission from here on, which nobody settles for
                    e.in_batch = unsafe { (self.host.upload.is_batch)(e.cmd) } != 0;
                }
                bytes += blocks * 16;
                continue;
            }
            if e.in_batch && self.is_full(blocks) {
                self.copy_encoded(&mut e, true);
                self.next_batch(&mut e, cmd)?;
            }
            self.encode_slice(&mut e, &s, i + 1 == total)?;
            bytes += blocks * 16;
            if e.in_batch {
                lock(&IN_BATCH).blocks += blocks;
            }
        }
        if on_cpu {
            return Some(bytes);
        }
        self.copy_encoded(&mut e, false);
        if e.in_batch && lock(&IN_BATCH).blocks >= BATCH_BLOCKS {
            // done, whether or not there is something to go on in
            let _ = self.next_batch(&mut e, cmd);
        }
        Some(bytes)
    }

    /// One level of a layer, for the helpers.
    fn hand_out(&self, e: &mut Encoding, s: &Slice) -> Option<()> {
        if !e.has(s) {
            return None;
        }
        let pitch = s.across as usize * 16;
        let size = pitch * s.down as usize;
        let to = self.scratch(size, 16)?;
        let d = &e.t.d;
        let mut linear = is_linear(d).then(|| row_bytes(e.im, d, &e.t.L, s.pitch));
        let mut from = e.from;
        if e.in_batch && self.threads() > 0 {
            // the storage is read now, as always: the game may write it, or give its pool back, before the helpers come to it
            let mut blocks: Vec<u8> = Vec::new();
            let size = s.pitch * s.down as usize;
            blocks.try_reserve_exact(size).ok()?;
            if !e.take(s, blocks.as_mut_ptr()) {
                return None;
            }
            // SAFETY: all of them were written.
            unsafe { blocks.set_len(size) };
            (from, linear) = (blocks.as_ptr(), Some(s.pitch));
            e.taken.push(blocks);
        }
        let all = Part {
            rows: e.rows(s, 0, s.down),
            from,
            to: to.ptr,
            pitch,
            piece: e.pieces,
            work: Work::Encoded {
                format: d.format,
                size: [s.w, s.h],
                linear,
            },
        };
        e.parts.extend(in_parts(all));
        e.pieces += 1;
        e.room += size;
        e.copy(s, &to);
        Some(())
    }

    /// The helpers and this thread encode what was handed out. None: some of it cannot be.
    fn run_parts(&self, e: &mut Encoding) -> Option<()> {
        let parts = std::mem::take(&mut e.parts);
        let (pieces, room) = (std::mem::take(&mut e.pieces), std::mem::take(&mut e.room));
        let taken = std::mem::take(&mut e.taken);
        if taken.is_empty() || room < AT_ONCE {
            // SAFETY: the storage, its copy or what was taken out of it stays while this runs, and the scratch is this upload's.
            return unsafe { self.encode_parts(parts, pieces, room) }.ok();
        }
        let bytes = taken.iter().map(Vec::len).sum::<usize>();
        // SAFETY: the parts read `taken`; the scratch is this upload's until its batch is sent, before which it is settled.
        let batch = unsafe { Batch::new(parts, pieces, taken) };
        let mut later = lock(&LATER);
        if later.bytes() + bytes > LATER_BYTES {
            self.settle(&mut later);
        }
        match later.add(batch, bytes, self.threads(), self.host.upload.helper) {
            Ok(()) => Some(()),
            Err(batch) => {
                let bad = batch.run(0, self.host.upload.helper);
                bad.into_iter().collect::<Completion>().ok()
            }
        }
    }

    fn threads(&self) -> i32 {
        self.live().map_or(3, |l| l.upload_mt.load(Relaxed))
    }

    fn settle(&self, later: &mut Later) {
        static SAID: AtomicI32 = AtomicI32::new(0);
        let bad = later.settle();
        if bad != 0 {
            self.red_once(&SAID, || {
                format!("{bad} levels of new textures could not be encoded as ASTC")
            });
        }
    }

    /// `pieces` pieces, of `room` bytes of ASTC blocks in all, encoded by the helpers and this thread.
    ///
    /// # Safety
    /// As for [`Batch::new`], while this runs.
    pub(super) unsafe fn encode_parts(
        &self,
        parts: Vec<Part>,
        pieces: usize,
        room: usize,
    ) -> Completion {
        let least = self
            .live()
            .map_or(256 << 10, |l| l.upload_mt_min.load(Relaxed));
        // a block that has to be fitted takes far longer than one that is only taken out: 256 KiB of them are 14 ms on one
        // thread of a T820, in a frame that may have 16
        let least = least as usize / 8;
        let helpers = if room < least { 0 } else { self.threads() };
        // SAFETY: the caller's contract.
        let batch = unsafe { Batch::new(parts, pieces, Vec::new()) };
        batch
            .run(helpers, self.host.upload.helper)
            .into_iter()
            .collect()
    }

    /// One level of a layer; `last`: what comes next reads the results.
    fn encode_slice(&self, e: &mut Encoding, s: &Slice, last: bool) -> Option<()> {
        let im = e.im;
        let align = self.dev.storage_buffer_align.max(16);
        let size = s.pitch * s.down as usize;
        let from = self.scratch(size, align)?;
        if !e.take(s, from.ptr) {
            return None;
        }
        let mut q = PnVkbAstcDispatch {
            src: from.buffer,
            src_off: from.offset,
            src_size: size as u64,
            dst: 0,
            dst_off: 0,
            dst_view: 0,
            nvn_format: e.t.d.format,
            width: s.w,
            height: s.h,
            row_blocks: s.across,
            barrier: last,
        };
        if self.dev.astc_image && im.usage & USAGE_STORAGE != 0 {
            let view = self.block_view(im, s)?;
            q.dst_view = view;
            // SAFETY: scratch and a view of this device.
            let done = unsafe { pn_vkb_astc_dispatch(e.cmd, &q) };
            // SAFETY: the callback takes the view.
            unsafe {
                let fence = pn_tex_retire_fence(
                    (self.host.retire_fence)(),
                    (self.host.images.fence_last)(),
                );
                (self.host.after)(fence, Some(destroy_view), view as *mut c_void);
            }
            return done.then_some(());
        }
        let blocks = s.across as usize * s.down as usize;
        let to = self.scratch(blocks * 16, align)?;
        (q.dst, q.dst_off) = (to.buffer, to.offset);
        // SAFETY: scratch of this device.
        if !unsafe { pn_vkb_astc_dispatch(e.cmd, &q) } {
            return None;
        }
        e.copy(s, &to);
        Some(())
    }

    /// A view of a level of a layer as its blocks, four 32-bit words each.
    fn block_view(&self, im: &PnTexImg, s: &Slice) -> Option<u64> {
        let usage = ViewUsageInfo {
            usage: USAGE_STORAGE,
            ..Default::default()
        };
        let info = ImageViewInfo {
            next: from_ref(&usage).cast(),
            image: im.img as u64,
            view_type: VIEW_2D,
            format: vk::R32G32B32A32_UINT,
            range: Range {
                level: s.level,
                layer: s.layer,
                ..Range::FIRST
            },
            ..Default::default()
        };
        Vk::make(self.device(), self.vk.create_image_view, &info)
            .ok()
            .filter(|&v| v != 0)
    }

    /// The copies recorded; `wait`: after a barrier for the dispatches, whose last one had none.
    fn copy_encoded(&self, e: &mut Encoding, wait: bool) {
        if e.copies.is_empty() {
            return;
        }
        if wait {
            // SAFETY: the command buffer being recorded.
            unsafe { (self.host.barrier)(e.cmd, c"encoded.rs".as_ptr(), line!() as i32) };
        }
        for (buffer, region) in e.copies.drain(..) {
            self.copy_in(e.cmd, buffer, e.im, &[region]);
        }
    }

    /// Notes which upload batch is open.
    fn this_batch(&self) {
        // SAFETY: a plain query.
        let batch = unsafe { (self.host.upload.batches)() };
        let mut now = lock(&IN_BATCH);
        if now.batch != batch {
            *now = InBatch { batch, blocks: 0 };
        }
    }

    /// Whether the batch has blocks and no room for so many more.
    fn is_full(&self, more: u64) -> bool {
        let blocks = lock(&IN_BATCH).blocks;
        blocks != 0 && blocks + more > BATCH_BLOCKS
    }

    /// Sends the batch and goes on in the next; None: there is nothing to go on in.
    fn next_batch(&self, e: &mut Encoding, cmd: &mut Handle) -> Option<()> {
        // SAFETY: the batch being recorded is not used after this.
        unsafe {
            e.cmd = (self.host.upload.next_batch)();
            *lock(&IN_BATCH) = InBatch {
                batch: (self.host.upload.batches)(),
                blocks: 0,
            };
            e.in_batch = (self.host.upload.is_batch)(e.cmd) != 0;
        }
        *cmd = e.cmd;
        (!e.cmd.is_null()).then_some(())
    }
}

/// The upload batch that was open is about to be sent: waits until what it copies is encoded, then `vkEndCommandBuffer`; its
/// `VkResult`.
///
/// # Safety
///
/// `cmd` is that batch, being recorded by this thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_batch_end(cmd: *mut c_void) -> i32 {
    let Some(t) = tex() else {
        return -3; // VK_ERROR_INITIALIZATION_FAILED
    };
    t.settle(&mut lock(&LATER));
    // SAFETY: as documented.
    unsafe { (t.vk.end_command_buffer)(cmd) }
}

/// All of the texture `t`, whose storage holds BCn blocks, into its image as ASTC blocks. `cmd` is what is being recorded,
/// and becomes what to go on in; `bytes` takes the size of the blocks. false: it was not or not all encoded.
///
/// # Safety
///
/// As for [`super::pn_vkb_tex_upload`]; `cmd` and `bytes` are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_encode(
    im: *const PnTexImg,
    t: *const PnNvnTexture,
    cmd: *mut *mut c_void,
    bytes: *mut u64,
) -> bool {
    // SAFETY: as documented.
    unsafe {
        let done = tex().and_then(|x| x.encode(&*im, &*t, &mut *cmd));
        if let Some(n) = done {
            *bytes = n;
        }
        // The caller may still complete the transfer into a demoted image.
        // Only the final outcome determines whether to queue the texture.
        done.is_some()
    }
}
