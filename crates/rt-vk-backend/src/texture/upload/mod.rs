// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A texture's storage in guest memory copied into its image: through memory the GPU copies from (`scratch`), which the
//! CPU fills. All of it, on several threads when it is large ([`whole`]); encoded as ASTC ([`encoded`]); or a part: the
//! rows of a linear texture, the bands of a block-linear one that were written ([`parts`]), and what of a sparse pool's
//! texture is mapped ([`mapped`]). What the pieces are is `rt-texture`'s (`upload`).
//!
//! Everything here is called under the cache's lock, on the thread that records `cmd`. `cmd` may be an upload batch: after
//! a copy it may have been sent, and the next one goes on in another (`go_on`).

mod encoded;
mod kept;
mod mapped;
mod parts;
pub(super) mod tracked;
mod whole;
mod workers;

pub use encoded::*;
pub(super) use kept::forget_encoded;
pub use mapped::*;
pub use parts::*;
pub use tracked::pn_vkb_tex_edges;
pub use whole::*;

use super::vk::*;
use super::{PnVkbKeptMemory, Tex};
use crate::diag::cfmt::Hex;
use rt_config::epochs::PnEpochGateId;
use rt_ir::objects::PnNvnTexture;
use rt_texture::finite;
use rt_texture::image::PnTexImg;
use rt_texture::upload::LevelShape;
use std::ffi::{c_char, c_int, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// A short copy is never a successful upload, even if the last piece was recorded.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum UploadError {
    NoMemory,
    Interrupted,
    Invalid,
}

type Completion = Result<(), UploadError>;

impl Tex {
    fn finish_upload(&self, im: &mut PnTexImg, result: Completion) -> bool {
        if let Err(error) = result {
            self.upload_failed(im, error);
            return false;
        }
        true
    }
}

/// The replay could not prepare storage or an image for the transfer.
/// Called with exclusive access to the image under the cache lock.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tex_upload_starved(im: &mut PnTexImg) -> bool {
    if let Some(x) = super::tex() {
        x.upload_failed(im, UploadError::NoMemory);
    }
    false
}

/// What an upload asks of the replay's C.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbUploadHost {
    /// Memory the GPU copies from in what is being recorded; 0 = there is none.
    pub scratch: unsafe extern "C" fn(bytes: u64, align: u64, out: *mut PnVkbKeptMemory) -> c_int,
    /// After a copy: what to go on recording in. `cmd` itself; or the next upload batch, when it was one and is full; null =
    /// the GPU hangs, the upload stops.
    pub go_on: unsafe extern "C" fn(cmd: *mut c_void) -> *mut c_void,
    /// Whether `cmd` is the open upload batch; how many were sent; and this one sent: what to go on in, or null.
    pub is_batch: unsafe extern "C" fn(cmd: *mut c_void) -> c_int,
    pub batches: unsafe extern "C" fn() -> u64,
    pub next_batch: unsafe extern "C" fn() -> *mut c_void,
    /// A tile of a sparse residency image is to have memory, or none; whether it has.
    pub tile: unsafe extern "C" fn(
        tiles: *mut rt_texture::image::vks_img,
        level: u32,
        layer: u32,
        x: u32,
        y: u32,
        want: c_int,
    ) -> c_int,
    pub tile_bound: unsafe extern "C" fn(
        tiles: *mut rt_texture::image::vks_img,
        level: u32,
        layer: u32,
        x: u32,
        y: u32,
    ) -> c_int,
    /// `DM_VK_NANSCAN` is on.
    pub nan_scan: unsafe extern "C" fn() -> c_int,
    /// Whether the helper threads decode BCn, or encode it as ASTC, on this device unless `DM_VK_UPLOAD_MT_BCN` says otherwise.
    pub decodes_threaded: unsafe extern "C" fn() -> c_int,
    /// The calling thread, called `name`, computes for the replay from now on.
    pub helper: unsafe extern "C" fn(name: *const c_char),
}

/// Bytes of the CPU's own, not cleared.
#[derive(Default)]
struct Room(Vec<u8>);

impl Room {
    /// Room for `n` bytes with anything in it; None: there is no memory.
    fn of(&mut self, n: usize) -> Option<*mut u8> {
        self.0.clear();
        self.0.try_reserve_exact(n).ok()?;
        Some(self.0.as_mut_ptr())
    }
}

impl Tex {
    pub(super) fn scratch(&self, bytes: usize, align: u64) -> Option<PnVkbKeptMemory> {
        let mut out = PnVkbKeptMemory {
            buffer: 0,
            offset: 0,
            ptr: null_mut(),
        };
        // SAFETY: room for the answer.
        let ok = unsafe { (self.host.upload.scratch)(bytes as u64, align, &mut out) };
        (ok != 0).then_some(out)
    }

    /// None: nothing can be recorded any more.
    fn go_on(&self, cmd: Handle) -> Option<Handle> {
        // SAFETY: the command buffer being recorded.
        let next = unsafe { (self.host.upload.go_on)(cmd) };
        (!next.is_null()).then_some(next)
    }

    /// The helpers convert BCn textures the GPU cannot sample (`DM_VK_UPLOAD_MT_BCN`).
    pub(super) fn converts_bcn(&self) -> bool {
        match self.live().map_or(-1, |l| l.upload_mt_bcn.load(Relaxed)) {
            // SAFETY: a plain query.
            ..0 => unsafe { (self.host.upload.decodes_threaded)() != 0 },
            on => on != 0,
        }
    }

    /// Texels taken out of `t`'s storage, before they are copied into its image: a float texture's that are not finite become
    /// 0 (`DM_VK_UPLOAD_FINITE`, [`rt_texture::finite`]).
    ///
    /// # Safety
    /// `texels` has `n` bytes, all written, which nothing else reads or writes meanwhile.
    pub(super) unsafe fn keep_finite(&self, t: &PnNvnTexture, texels: *mut u8, n: usize) {
        if !finite::is_float(t.d.format) {
            return;
        }
        let switch = self.live().map_or(-1, |l| l.upload_finite.load(Relaxed));
        if !self.gated(switch, PnEpochGateId::VkUploadFinite) {
            return;
        }
        // SAFETY: the caller's contract.
        let texels = unsafe { std::slice::from_raw_parts_mut(texels, n) };
        let changed = finite::zero_non_finite(t.d.format, texels);
        if changed != 0 {
            self.say_not_finite(t, changed);
        }
    }

    #[cold]
    fn say_not_finite(&self, t: &PnNvnTexture, changed: u64) {
        static SAID: AtomicI32 = AtomicI32::new(0);
        if SAID.fetch_add(1, Relaxed) < 16 {
            self.log(format!(
                "texture serial {} {}x{} format {}: {changed} non-finite values from its storage set to 0 (DM_VK_UPLOAD_FINITE=0: as stored)",
                t.serial,
                t.d.width,
                t.d.height,
                Hex(u64::from(t.d.format as u32))
            ));
        }
    }

    fn scans_nan(&self) -> bool {
        // SAFETY: a plain query.
        unsafe { (self.host.upload.nan_scan)() != 0 }
    }

    /// Records copies from `buffer` into the image.
    pub(super) fn copy_in(
        &self,
        cmd: Handle,
        buffer: u64,
        im: &PnTexImg,
        regions: &[BufferImageCopy],
    ) {
        // SAFETY: the command buffer being recorded; the regions lie in the buffer and in the image, which is in the general
        // layout.
        unsafe {
            (self.vk.cmd_copy_buffer_to_image)(
                cmd,
                buffer,
                im.img as u64,
                LAYOUT_GENERAL,
                regions.len() as u32,
                regions.as_ptr(),
            );
        }
    }

    /// The texels of BCn blocks, `src` in rows of `src_pitch`, into `to`, in rows of `pitch`.
    ///
    /// # Safety
    /// `src` holds the blocks of `z` slices of `w` x `h` texels, `to` has room for the texels.
    #[allow(clippy::too_many_arguments)] // a surface and its two buffers
    unsafe fn decode(
        &self,
        format: i32,
        [w, h, z]: [u32; 3],
        src: *const u8,
        src_pitch: usize,
        to: *mut u8,
        pitch: usize,
    ) {
        let rows = h.div_ceil(4) as usize * z as usize;
        // SAFETY: the caller's contract.
        let (from, texels) = unsafe {
            (
                std::slice::from_raw_parts(src, rows * src_pitch),
                std::slice::from_raw_parts_mut(to, h as usize * z as usize * pitch),
            )
        };
        rt_texture::bcn::decode_surface(format, w, h, z, from, src_pitch, texels, pitch);
    }
}

/// Block rows `[y0, y1)` of a level of a layer, from `s` into the image.
fn rows_region(
    im: &PnTexImg,
    s: &PnVkbKeptMemory,
    shape: &LevelShape,
    [level, layer]: [u32; 2],
    [y0, y1]: [u32; 2],
) -> BufferImageCopy {
    let (bw, bh) = (u32::from(im.f.bw), u32::from(im.f.bh));
    let top = y0 * bh;
    BufferImageCopy {
        buffer_offset: s.offset,
        row_length: shape.image.across * bw,
        image_height: (y1 - y0) * bh,
        aspect: im.aspect,
        level,
        layer,
        layers: 1,
        offset: [0, top as i32, 0],
        extent: [shape.w, (y1 * bh).min(shape.h) - top, shape.z],
    }
}
