// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! All of a texture: every level and layer taken out of the block-linear storage, or copied by rows from a linear one, then
//! one copy for each.

use super::super::vk::*;
use super::super::{Tex, tex};
use super::workers::{Batch, Part, Work};
use super::{Completion, Room, UploadError, rows_region};
use crate::diag::cfmt::{Hex, Ptr};
use rt_config::{PnConfigStrId, pn_rt_config_str};
use rt_ir::objects::PnNvnTexture;
use rt_texture::format::nvn_block;
use rt_texture::image::PnTexImg;
use rt_texture::layout::{target, tiled_level};
use rt_texture::linear::is_linear;
use rt_texture::upload::{
    LevelShape, Rows, UploadIn, UploadPlan, block_rows, fill_zero_texels, is_astc, is_decoded,
    plan, row_bytes,
};
use std::ffi::{CStr, c_void};
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// `DM_VK_NANSCAN_DUMP` among the debug switches.
const DUMPS_NAN: u64 = 1 << 32;

impl Tex {
    /// Byte counts alone cannot distinguish partial recording from a complete upload.
    fn upload(&self, im: &PnTexImg, t: &PnNvnTexture, cmd: Handle) -> (u64, Completion) {
        static DEPTH: AtomicI32 = AtomicI32::new(0);
        static LEVELS: AtomicI32 = AtomicI32::new(0);
        let d = &t.d;
        if d.target == target::BUFFER {
            return self.upload_rows(im, t, cmd, [0, im.h]);
        }
        // a sparse pool's storage is read through its page table, never at its address
        if im.vpool.is_null()
            && let Some(bytes) = self.upload_threaded(im, t, cmd)
        {
            return bytes;
        }
        if im.f.kind >= 3 {
            self.red_once(&DEPTH, || {
                format!(
                    "depth / stencil textures are not uploaded from guest memory yet (format {})",
                    Hex(u64::from(d.format as u32))
                )
            });
            // Unsupported format. No staging failure to retry.
            return (0, Err(UploadError::Invalid));
        }
        let by_rows = im.is_video != 0 || is_linear(d);
        if by_rows && (im.levels > 1 || im.layers > 1 || d.target == target::D3) {
            self.red_once(&LEVELS, || {
                format!(
                    "linear texture with levels or layers (format {} {}x{}): only level 0 uploaded",
                    Hex(u64::from(d.format as u32)),
                    d.width,
                    d.height
                )
            });
        }
        if !im.vpool.is_null() {
            // a GPU-written one's content is the GPU's
            return (
                0,
                if im.vbind != 0 {
                    Ok(())
                } else {
                    self.upload_mapped(im, cmd, None, false)
                },
            );
        }
        let mut bytes = 0;
        let result = self.upload_pieces(im, t, cmd, by_rows, &mut bytes);
        (bytes, result)
    }

    /// Piece by piece on this thread. Only a batch interruption reports a partial byte count.
    fn upload_pieces(
        &self,
        im: &PnTexImg,
        t: &PnNvnTexture,
        mut cmd: Handle,
        by_rows: bool,
        recorded: &mut u64,
    ) -> Completion {
        static SAID: AtomicI32 = AtomicI32::new(0);
        let d = &t.d;
        let decoded = is_decoded(d, &im.f);
        let (levels, layers) = if by_rows {
            (1, 1)
        } else {
            (im.levels, im.layers)
        };
        let mut blocks = Room::default();
        let mut bytes = 0;
        for level in 0..levels {
            let shape = LevelShape::new(im, d, level);
            let (image, stored) = (shape.image, shape.stored);
            let row = self
                .linear_row(im, t, by_rows, stored.pitch)
                .ok_or(UploadError::Invalid)?;
            let size = image.pitch * image.down as usize * shape.z as usize;
            for layer in 0..layers {
                let s = self.scratch(size, 16).ok_or(UploadError::NoMemory)?;
                let to = if decoded {
                    blocks
                        .of(stored.pitch * stored.down as usize * shape.z as usize)
                        .ok_or(UploadError::NoMemory)?
                } else {
                    s.ptr
                };
                if by_rows {
                    // the layout has room for one slice of a linear volume: the others are zeros
                    let slice = stored.pitch * stored.down as usize;
                    // SAFETY: the storage has the rows, and `to` room for `z` slices of them.
                    let others = unsafe {
                        copy_rows(t.mem, row, to, stored.pitch, 0..stored.down);
                        std::slice::from_raw_parts_mut(
                            to.add(slice),
                            slice * (shape.z as usize - 1),
                        )
                    };
                    fill_zero_texels(others, is_astc(im.f.vk));
                } else {
                    let all = Rows {
                        level: tiled_level(d, &t.L, level + im.base, layer),
                        y0: 0,
                        y1: u32::MAX,
                        pitch: stored.pitch,
                    };
                    // SAFETY: the storage has the level; `to` has room for all its rows.
                    if !unsafe { all.take(t.mem, to) } {
                        self.not_taken_out(t);
                        return Err(UploadError::Invalid);
                    }
                }
                if decoded {
                    let size = [shape.w, shape.h, shape.z];
                    // SAFETY: the blocks just taken out, and scratch of the level's texels.
                    unsafe { self.decode(d.format, size, to, stored.pitch, s.ptr, image.pitch) };
                }
                if (0x79..=0x94).contains(&d.format) && self.scans_nan() {
                    // SAFETY: the piece just filled.
                    let piece = unsafe { std::slice::from_raw_parts(s.ptr, size) };
                    self.scan_zero_blocks(im, t, &shape, [level, layer], piece);
                }
                // SAFETY: the piece just filled.
                unsafe { self.keep_finite(t, s.ptr, size) };
                let region = rows_region(im, &s, &shape, [level, layer], [0, image.down]);
                self.copy_in(cmd, s.buffer, im, &[region]);
                bytes += size as u64;
                cmd = match self.go_on(cmd) {
                    Some(cmd) => cmd,
                    None => {
                        *recorded = bytes;
                        return Err(UploadError::Interrupted);
                    }
                };
            }
        }
        if SAID.fetch_add(1, Relaxed) < 4 {
            self.log(format!(
                "texture serial {} {}x{} format {}: {bytes} bytes uploaded from guest memory",
                t.serial,
                im.w,
                im.h,
                Hex(u64::from(d.format as u32))
            ));
        }
        *recorded = bytes;
        Ok(())
    }

    /// The bytes from one row of a linear storage to the next; None when a row does not fit.
    fn linear_row(
        &self,
        im: &PnTexImg,
        t: &PnNvnTexture,
        by_rows: bool,
        pitch: usize,
    ) -> Option<usize> {
        static SAID: AtomicI32 = AtomicI32::new(0);
        let row = if by_rows {
            row_bytes(im, &t.d, &t.L, pitch)
        } else {
            pitch
        };
        if row < pitch {
            self.red_once(&SAID, || {
                format!(
                    "texture serial {}: linear upload stride {row} is smaller than row size {pitch}",
                    t.serial
                )
            });
            return None;
        }
        Some(row)
    }

    pub(super) fn not_taken_out(&self, t: &PnNvnTexture) {
        static SAID: AtomicI32 = AtomicI32::new(0);
        self.red_once(&SAID, || {
            format!(
                "texture serial {} format {} target {}: no CPU deswizzle",
                t.serial,
                Hex(u64::from(t.d.format as u32)),
                t.d.target
            )
        });
    }

    /// The plan of a large block-linear texture for the helpers, None when it is not one.
    fn threaded_plan(&self, im: &PnTexImg, t: &PnNvnTexture, threads: i32) -> Option<UploadPlan> {
        let (d, f) = (&t.d, &im.f);
        let live = self.live();
        let bcn = is_decoded(d, f);
        let input = UploadIn {
            w: im.w,
            h: im.h,
            depth: im.depth,
            levels: im.levels,
            layers: im.layers,
            base: im.base,
            min_bytes: live.map_or(256 << 10, |l| l.upload_mt_min.load(Relaxed)),
            threads,
            bw: f.bw,
            bh: f.bh,
            bpb: f.bpb,
            bcn_bpb: if bcn { nvn_block(d.format).0 } else { 0 },
            is3d: d.target == target::D3,
            bcn,
            bcn_mt: self.converts_bcn(),
            refused: im.is_video != 0 || is_linear(d) || f.kind >= 3 || self.scans_nan(),
        };
        plan(&input, |level| block_rows(d, &t.L, level))
    }

    /// A large block-linear texture, its pieces taken out (and decoded) by the helpers and this thread, then copied in the
    /// same order as piece by piece. None: it goes that way.
    fn upload_threaded(
        &self,
        im: &PnTexImg,
        t: &PnNvnTexture,
        cmd: Handle,
    ) -> Option<(u64, Completion)> {
        static SAID: AtomicI32 = AtomicI32::new(0);
        let d = &t.d;
        let threads = self.live().map_or(3, |l| l.upload_mt.load(Relaxed));
        let plan = self.threaded_plan(im, t, threads)?;
        // without scratch for all of them, the pieces before the one that has none, and all another time
        let spans: Vec<_> = plan
            .pieces
            .iter()
            .map_while(|p| self.scratch(p.bytes as usize, 16))
            .collect();
        let parts = plan
            .backed_parts(spans.len())
            .iter()
            .map(|p| {
                let piece = &plan.pieces[p.piece as usize];
                Part {
                    rows: Rows {
                        level: tiled_level(d, &t.L, piece.level + im.base, piece.layer),
                        y0: p.y0,
                        y1: p.y1,
                        pitch: p.src_pitch as usize,
                    },
                    from: t.mem,
                    to: spans[p.piece as usize].ptr,
                    pitch: piece.pitch as usize,
                    piece: p.piece as usize,
                    work: if p.decode {
                        Work::Decoded(d.format, [piece.w, piece.h])
                    } else {
                        Work::Kept
                    },
                }
            })
            .collect();
        // SAFETY: the storage stays while this runs, and the scratch spans are this upload's.
        let batch = unsafe { Batch::new(parts, spans.len(), Vec::new()) };
        let results = batch.run(threads, self.host.upload.helper);
        let invalid = results.contains(&Err(UploadError::Invalid));
        if invalid {
            self.red_once(&SAID, || {
                format!(
                    "texture serial {} format {} target {}: no CPU deswizzle (or BCn decode)",
                    t.serial,
                    Hex(u64::from(d.format as u32)),
                    d.target
                )
            });
        }
        let mut bytes = 0;
        // as piece by piece, a piece that failed ends the upload there
        let good = plan.pieces.iter().zip(&spans).zip(&results);
        for ((piece, s), _) in good.take_while(|(_, result)| result.is_ok()) {
            let shape = LevelShape::new(im, d, piece.level);
            let at = [piece.level, piece.layer];
            // SAFETY: the piece the helpers filled; they are done.
            unsafe { self.keep_finite(t, s.ptr, piece.bytes as usize) };
            let region = rows_region(im, s, &shape, at, [0, piece.by]);
            self.copy_in(cmd, s.buffer, im, &[region]);
            bytes += piece.bytes;
        }
        let result = if invalid {
            Err(UploadError::Invalid)
        } else if spans.len() < plan.pieces.len() || results.iter().any(Result::is_err) {
            Err(UploadError::NoMemory)
        } else {
            Ok(())
        };
        Some((bytes, result))
    }

    /// `DM_VK_NANSCAN`: the all-zero blocks of an ASTC texture, which are error blocks; and level 0 of the textures
    /// `DM_VK_NANSCAN_DUMP` names written to `DM_TEMP`, 64 of them.
    #[cold]
    fn scan_zero_blocks(
        &self,
        im: &PnTexImg,
        t: &PnNvnTexture,
        shape: &LevelShape,
        [level, layer]: [u32; 2],
        piece: &[u8],
    ) {
        static DUMPED: AtomicI32 = AtomicI32::new(0);
        static SAID: AtomicI32 = AtomicI32::new(0);
        let zeros = piece
            .chunks_exact(16)
            .filter(|b| b.iter().all(|&b| b == 0))
            .count();
        let format = Hex(u64::from(t.d.format as u32));
        let wanted = self.live().is_some_and(|l| {
            l.debug_flags.load(Relaxed) & DUMPS_NAN != 0
                && l.nanscan_dump_active.load(Relaxed)
                && l.nanscan_dump_fmt.load(Relaxed) == t.d.format as u32
                && l.nanscan_dump_w.load(Relaxed) == im.w
        });
        if wanted && (level, layer) == (0, 0) && DUMPED.fetch_add(1, Relaxed) < 64 {
            let dir = pn_rt_config_str(PnConfigStrId::Temp);
            let dir = if dir.is_null() {
                "/data/local/tmp".into()
            } else {
                // SAFETY: a NUL-terminated text that lives as long as the process.
                unsafe { CStr::from_ptr(dir) }.to_string_lossy()
            };
            let path = format!(
                "{dir}/nan-{}-{format}-{}x{}.blk",
                t.serial, shape.w, shape.h
            );
            if std::fs::write(&path, piece).is_ok() {
                self.log(format!(
                    "NaN scan: level 0 of serial {} written to {path}",
                    t.serial
                ));
            }
        }
        if zeros != 0 && SAID.fetch_add(1, Relaxed) < 64 {
            self.log(format!(
                "NaN scan: upload of serial {} format {format} level {level} layer {layer}: {zeros} of {} blocks all zero (storage {})",
                t.serial,
                piece.len() / 16,
                Ptr(t.mem.addr() as u64)
            ));
        }
    }
}

/// Copies rows `rows` of a linear storage, `stride` bytes apart, to `to`, `pitch` bytes apart.
///
/// # Safety
/// `from` has the rows, `to` room for them.
pub(super) unsafe fn copy_rows(
    from: *const u8,
    stride: usize,
    to: *mut u8,
    pitch: usize,
    rows: std::ops::Range<u32>,
) {
    for (i, y) in rows.enumerate() {
        // SAFETY: the caller's contract.
        unsafe {
            std::ptr::copy_nonoverlapping(from.add(y as usize * stride), to.add(i * pitch), pitch)
        };
    }
}

/// All of the texture `t` into its image: the bytes copied, 0 as well when it was cut short.
///
/// # Safety
///
/// `im` is an image in the general layout whose content `t`'s storage is, or a copy of it at `t.mem`; `cmd` is being
/// recorded by this thread, under the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_upload(
    im: *const PnTexImg,
    t: *const PnNvnTexture,
    cmd: *mut c_void,
) -> u64 {
    // SAFETY: as documented.
    let (im, t) = unsafe { (&*im, &*t) };
    tex().map_or(0, |x| x.upload(im, t, cmd).0)
}

/// Record all of a texture (end zero), or its block rows [first, end).
/// Returns true only on completion. Bytes recorded before an interruption
/// still count towards upload statistics.
///
/// # Safety
/// The requirements of pn_vkb_tex_upload apply. The row range is valid
/// for the image and bytes points to a writable counter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_upload_checked(
    im: *mut PnTexImg,
    t: *const PnNvnTexture,
    cmd: *mut c_void,
    first: u32,
    end: u32,
    bytes: *mut u64,
) -> bool {
    // SAFETY: as documented.
    let (im, t, bytes) = unsafe { (&mut *im, &*t, &mut *bytes) };
    let Some(x) = tex() else { return false };
    let (n, complete) = if end == 0 {
        x.upload(im, t, cmd)
    } else {
        x.upload_rows(im, t, cmd, [first, end])
    };
    *bytes += n;
    x.finish_upload(im, complete)
}
