// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The part of a texture the CPU or the GPU wrote: rows of a linear or a buffer texture, bands of a block-linear one.

use super::super::vk::*;
use super::super::{Tex, tex};
use super::encoded::in_parts;
use super::tracked::pn_mem_dirty_since_span;
use super::whole::copy_rows;
use super::workers::{Part, Work};
use super::{Completion, UploadError, rows_region};
use rt_ir::objects::PnNvnTexDesc;
use rt_ir::objects::PnNvnTexture;
use rt_texture::format::nvn_block;
use rt_texture::image::PnTexImg;
use rt_texture::layout::{target, tiled_level};
use rt_texture::sparse::level_range;
use rt_texture::upload::{Bands, LevelShape, Rows, has_bands, pn_tex_takes_bands, row_bytes};
use std::ffi::c_void;

/// The most bytes of a buffer texture in one copy.
const BUFFER_PIECE: usize = 4 << 20;
/// The smallest storage of BCn blocks whose bands are encoded one by one.
const ENCODED_MIN: u64 = 64 << 10;

impl Tex {
    /// Block rows of level 0. Count padded bytes separately from completion.
    pub(super) fn upload_rows(
        &self,
        im: &PnTexImg,
        t: &PnNvnTexture,
        cmd: Handle,
        [y0, y1]: [u32; 2],
    ) -> (u64, Completion) {
        let pitch = LevelShape::new(im, &t.d, 0).image.pitch;
        if t.d.target == target::BUFFER {
            let size = t.L.size as usize;
            let at = (y0 as usize * pitch).min(size);
            let mut bytes = 0;
            // SAFETY: the storage from the first row on.
            let complete = unsafe {
                self.buffer_rows(im, cmd, t.mem.add(at), size - at, [y0, y1], &mut bytes)
            };
            return (bytes, complete);
        }
        let size = pitch * (y1 - y0) as usize;
        let row = row_bytes(im, &t.d, &t.L, pitch);
        if row < pitch {
            return (0, Err(UploadError::Invalid));
        }
        let Some(s) = self.scratch(size, 16) else {
            return (0, Err(UploadError::NoMemory));
        };
        // SAFETY: the storage has the rows, the scratch room for them.
        unsafe {
            copy_rows(t.mem, row, s.ptr, pitch, y0..y1);
            self.keep_finite(t, s.ptr, size);
        }
        let shape = LevelShape::new(im, &t.d, 0);
        self.copy_in(
            cmd,
            s.buffer,
            im,
            &[rows_region(im, &s, &shape, [0, 0], [y0, y1])],
        );
        (size as u64, Ok(()))
    }

    /// Rows `[y0, y1)` of a buffer texture from `from`, which has `len` bytes from row `y0` on: the last row's part past
    /// them is zeros (the storage holds exactly the elements). Count every recorded piece in `bytes`.
    ///
    /// # Safety
    /// `from` has `len` bytes.
    unsafe fn buffer_rows(
        &self,
        im: &PnTexImg,
        mut cmd: Handle,
        from: *const u8,
        len: usize,
        [y0, y1]: [u32; 2],
        bytes: &mut u64,
    ) -> Completion {
        let pitch = im.w as usize * usize::from(im.f.bpb);
        let step = BUFFER_PIECE.checked_div(pitch).unwrap_or(1).max(1) as u32;
        let end = y1.min(im.h);
        let mut at = y0;
        while at < end {
            let next = end.min(at + step);
            let size = pitch * (next - at) as usize;
            let s = self.scratch(size, 16).ok_or(UploadError::NoMemory)?;
            let start = (at - y0) as usize * pitch;
            let there = len.saturating_sub(start).min(size);
            // SAFETY: what is left of the storage, and scratch for the whole rows.
            unsafe {
                if there != 0 {
                    std::ptr::copy_nonoverlapping(from.add(start), s.ptr, there);
                }
                s.ptr.add(there).write_bytes(0, size - there);
            }
            let region = BufferImageCopy {
                buffer_offset: s.offset,
                row_length: im.w,
                image_height: next - at,
                aspect: im.aspect,
                layers: 1,
                offset: [0, at as i32, 0],
                extent: [im.w, next - at, 1],
                ..Default::default()
            };
            self.copy_in(cmd, s.buffer, im, &[region]);
            *bytes += size as u64;
            cmd = self.go_on(cmd).ok_or(UploadError::Interrupted)?;
            at = next;
        }
        Ok(())
    }

    /// Rows of a level to `to`, as the image has them: taken out of the storage, or encoded as ASTC as well.
    ///
    /// # Safety
    /// The storage has the rows, `to` room for them.
    unsafe fn band(
        &self,
        im: &PnTexImg,
        t: &PnNvnTexture,
        shape: &LevelShape,
        rows: Rows,
        to: *mut u8,
    ) -> Completion {
        if im.astc_transcode == 0 {
            // SAFETY: the caller's contract.
            return unsafe { rows.take(t.mem, to) }
                .then_some(())
                .ok_or(UploadError::Invalid);
        }
        let (block, ..) = nvn_block(t.d.format);
        let pitch = shape.image.pitch;
        let all = Part {
            rows: Rows {
                pitch: shape.image.across as usize * usize::from(block),
                ..rows
            },
            from: t.mem,
            to: to.wrapping_sub(rows.y0 as usize * pitch),
            pitch,
            piece: 0,
            work: Work::Encoded {
                format: t.d.format,
                size: [shape.w, shape.h],
                linear: None,
            },
        };
        let room = (rows.y1 - rows.y0) as usize * pitch;
        // SAFETY: the parts have different rows; the caller's contract.
        unsafe { self.encode_parts(in_parts(all).collect(), 1, room) }
    }

    /// The bands with a page written after `stamp` among bytes `[lo, hi)` of the storage, in runs.
    fn upload_bands(
        &self,
        im: &PnTexImg,
        t: &PnNvnTexture,
        mut cmd: Handle,
        [lo, hi]: [u64; 2],
        stamp: u64,
    ) -> Result<u64, UploadError> {
        let (d, l) = (&t.d, &im.L);
        let mut bytes = 0;
        for level in 0..im.levels {
            let shape = LevelShape::new(im, d, level);
            // image level 0 is texture level `base`, a soft texture's
            let of = level + im.base;
            let bands = Bands::new(d, l, of, &shape.stored);
            for layer in 0..im.layers {
                let (start, len) = level_range(d, l, of, layer);
                if len == 0 || start + len <= lo || start >= hi {
                    continue;
                }
                let bounds = lo.saturating_sub(start)..hi - start;
                let runs = bands.dirty_runs(len, bounds, |at, n| {
                    let page = t.mem.wrapping_add((start + at) as usize).cast();
                    // SAFETY: the span the image keeps.
                    unsafe { pn_mem_dirty_since_span(im.span, page, n as usize, stamp) != 0 }
                });
                for (k, end) in runs {
                    let (y0, y1) = bands.block_rows(k, end);
                    let size = (y1 - y0) as usize * shape.image.pitch;
                    let s = self.scratch(size, 16).ok_or(UploadError::NoMemory)?;
                    let rows = Rows {
                        level: tiled_level(d, &t.L, of, layer),
                        y0,
                        y1,
                        pitch: shape.image.pitch,
                    };
                    // SAFETY: the storage, and scratch for these rows.
                    if let Err(error) = unsafe { self.band(im, t, &shape, rows, s.ptr) } {
                        if error == UploadError::Invalid {
                            self.not_taken_out(t);
                        }
                        return Err(error);
                    }
                    // SAFETY: the rows just taken out.
                    unsafe { self.keep_finite(t, s.ptr, size) };
                    let region = rows_region(im, &s, &shape, [level, layer], [y0, y1]);
                    self.copy_in(cmd, s.buffer, im, &[region]);
                    bytes += size as u64;
                    cmd = self.go_on(cmd).ok_or(UploadError::Interrupted)?;
                }
            }
        }
        Ok(bytes)
    }
}

/// Block rows `[y0, y1)` of the texture `t`, a linear or a buffer texture of one level and layer
/// (`pn_tex_written_rows`), into its image: the bytes copied.
///
/// # Safety
///
/// As for [`super::pn_vkb_tex_upload`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_upload_rows(
    im: *const PnTexImg,
    t: *const PnNvnTexture,
    cmd: *mut c_void,
    y0: u32,
    y1: u32,
) -> u64 {
    // SAFETY: as documented.
    let (im, t) = unsafe { (&*im, &*t) };
    tex().map_or(0, |x| x.upload_rows(im, t, cmd, [y0, y1]).0)
}

/// Rows `[y0, y1)` of a buffer texture's image from `from`, `len` bytes that start with row `y0`. false: they are not all
/// copied; `bytes`: what is, is added.
///
/// # Safety
///
/// `from` has `len` bytes, `bytes` is writable; else as for [`super::pn_vkb_tex_upload`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_upload_elements(
    im: *mut PnTexImg,
    cmd: *mut c_void,
    from: *const u8,
    len: usize,
    y0: u32,
    y1: u32,
    bytes: *mut u64,
) -> bool {
    // SAFETY: as documented.
    let im = unsafe { &mut *im };
    let Some(x) = tex() else { return false };
    // SAFETY: as documented.
    let result = unsafe { x.buffer_rows(im, cmd, from, len, [y0, y1], &mut *bytes) };
    x.finish_upload(im, result)
}

/// Whether an image whose storage the CPU wrote in part takes the written bands alone: as `pn_tex_takes_bands` has it, or one
/// of ASTC blocks that the CPU encodes. The GPU encodes a texture whole.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tex_takes_bands(im: &PnTexImg, d: &PnNvnTexDesc) -> bool {
    let encoded = im.astc_transcode != 0 && im.L.size >= ENCODED_MIN && has_bands(im, d);
    pn_tex_takes_bands(im, d) || encoded && tex().is_some_and(|t| t.converts_bcn())
}

/// The bands of the texture `t` (`pn_vkb_tex_takes_bands`) the CPU wrote after `stamp`, all of them among bytes `[lo, hi)` of
/// its storage, into its image. false: it was cut short; `bytes`: those copied.
///
/// # Safety
///
/// As for [`super::pn_vkb_tex_upload`]; `bytes` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_upload_bands(
    im: *mut PnTexImg,
    t: *const PnNvnTexture,
    cmd: *mut c_void,
    lo: u64,
    hi: u64,
    stamp: u64,
    bytes: *mut u64,
) -> bool {
    // SAFETY: as documented.
    let (im, t) = unsafe { (&mut *im, &*t) };
    let Some(x) = tex() else { return false };
    let result = x.upload_bands(im, t, cmd, [lo, hi], stamp);
    // SAFETY: as documented.
    unsafe { *bytes = result.as_ref().copied().unwrap_or(0) };
    x.finish_upload(im, result.map(|_| ()))
}
