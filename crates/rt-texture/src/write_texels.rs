// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `nvnTextureWriteTexels`: a region of one level written into the texture's storage from the CPU, and the GPU's texture copies
//! that the storage needs as well. (Linear textures: [`crate::linear`].)
//!
//! A region of a block-linear level is written by address, only its bytes, without decoding the level. Metroid Dread's minimap
//! (main+0x160e80) writes one texel at a time: when each call decoded, patched and encoded the whole level, its main thread
//! spent whole frames there after a few minutes (frames stopped from 175 s). A 3D texture still goes the long way.
//!
//! The pages about to be written are named first (`prepare`), only the bytes from the region's first to its last: their write
//! protection goes and they count as written, so the replay uploads them at the next use.

use crate::deswizzle::pn_tex_move_tiled;
use crate::format::nvn_block;
use crate::layout::{mip, target, tiled_level};
use crate::linear::{LinearWrite, Region, Strides, is_linear, write_linear};
use rt_config::log::{Hex, log};
use rt_ir::objects::{PnNvnTexDesc, PnNvnTexLayout};
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::ptr::copy_nonoverlapping;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// `NVN_TEXTURE_FLAGS_VIDEO_DECODE`.
const VIDEO: i32 = 0x2;

/// Said once for each place.
macro_rules! once {
    ($($line:tt)*) => {{
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            log(format_args!($($line)*));
        }
    }};
}

/// A texture's storage and a region of one of its levels.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnTexStored {
    pub d: PnNvnTexDesc,
    pub l: PnNvnTexLayout,
    /// Null: none.
    pub mem: *mut u8,
    pub level: u32,
    pub layer: u32,
    /// The region (`NVNcopyRegion`): its corner and its size, in texels.
    pub at: [i32; 3],
    pub extent: [i32; 3],
}

/// The pages of `n` bytes at `at` are about to be written.
type Prepare = unsafe extern "C" fn(at: *mut c_void, n: usize);

/// What a write did.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnTexWritten {
    /// Nothing, and a log line says why (an empty region of a linear texture needs none).
    Nothing,
    /// The region's bytes and no others.
    Region,
    /// The storage may differ anywhere.
    Storage,
}

/// Room for a decoded level. It is not filled: levels are large, and the decoding or the region writes what is read again.
fn uninit(n: usize) -> Box<[MaybeUninit<u8>]> {
    Box::new_uninit_slice(n)
}

/// Bytes of a block, and its texels across and down.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Block {
    bytes: usize,
    w: i32,
    h: i32,
}

impl Block {
    fn of(format: i32) -> Option<Self> {
        let (bytes, w, h) = nvn_block(format);
        let (bytes, w, h) = (bytes.into(), w.max(1).into(), h.max(1).into());
        (bytes != 0).then_some(Self { bytes, w, h })
    }

    /// The bytes of a row of `w` texels, and the rows of blocks in `h`.
    fn size(&self, w: i32, h: i32) -> (usize, usize) {
        let blocks = |n: i32, of: i32| (n as u32).div_ceil(of as u32) as usize;
        (blocks(w, self.w) * self.bytes, blocks(h, self.h))
    }

    /// The first byte in a row and the first row of the texel `x`, `y`.
    fn place(&self, x: i32, y: i32) -> (usize, usize) {
        ((x / self.w) as usize * self.bytes, (y / self.h) as usize)
    }
}

impl PnTexStored {
    fn slices(&self) -> i32 {
        if self.extent[2] == 0 {
            1
        } else {
            self.extent[2]
        }
    }

    /// The layer of the region's slice `z`.
    fn layer_of(&self, z: i32) -> u32 {
        self.layer.wrapping_add_signed(self.at[2].wrapping_add(z))
    }

    /// Writes the region of one layer, from rows `row` bytes apart. False: nothing is written; the region is not in the level, or
    /// the level is not block-linear.
    ///
    /// # Safety
    /// The storage is what the fields say, and `from` has the region's rows.
    unsafe fn write_layer(
        &self,
        block: Block,
        layer: u32,
        from: *const u8,
        row: usize,
        prepare: Prepare,
    ) -> bool {
        let level = tiled_level(&self.d, &self.l, self.level, layer);
        let ([x, y, _], [w, h, _]) = (self.at, self.extent);
        if level.bpb == 0 || [x, y, w, h].iter().any(|&n| n < 0) {
            return false;
        }
        let ((left, top), (bytes, rows)) = (block.place(x, y), block.size(w, h));
        if left + bytes > level.row_bytes as usize || top + rows > level.rows as usize {
            return false;
        }
        if bytes == 0 || rows == 0 {
            return true;
        }
        let offset = |x: usize, y: usize| level.base + level.offset(x as u32, y as u32, 0);
        // The bytes of one row inside 16 of a GOB lie together, a single texel's always.
        let together = rows == 1 && left / 16 == (left + bytes - 1) / 16;
        let first = offset(left, top);
        let end = if together {
            first + bytes as u64
        } else {
            offset(left + bytes - 1, top + rows - 1) + 1
        };
        if end < first || end > self.l.size {
            return false;
        }
        // SAFETY: inside the storage, as every offset is between the first and the last; the caller's contract for the rest.
        unsafe {
            let to = self.mem.add(first as usize);
            prepare(to.cast(), (end - first) as usize);
            if together {
                copy_nonoverlapping(from, to, bytes);
                return true;
            }
            for y in 0..rows {
                let from = from.add(y * row);
                let mut x = 0;
                while x < bytes {
                    let n = (16 - (left + x) % 16).min(bytes - x);
                    let to = self.mem.add(offset(left + x, top + y) as usize);
                    copy_nonoverlapping(from.add(x), to, n);
                    x += n;
                }
            }
        }
        true
    }

    /// The level in texels.
    fn level_size(&self) -> [u32; 3] {
        let depth = if self.d.target == target::D3 {
            self.d.depth
        } else {
            1
        };
        [self.d.width, self.d.height, depth].map(|n| mip(n.into(), self.level) as u32)
    }

    /// Whether the region, in whole blocks, is inside the level, and a 3D one inside its depth.
    fn inside(&self, block: Block, level: [u32; 3]) -> bool {
        let ([x, y, z], [w, h, depth]) = (self.at, self.extent);
        let fits = |at: i32, n: i32, of: i32, size: u32| {
            let (at, n, of) = (at as u64, n as u64, of as u64);
            at / of + n.div_ceil(of) <= u64::from(size).div_ceil(of)
        };
        let slices = i64::from(z) + i64::from(self.slices());
        [x, y, z, w, h, depth].iter().all(|&n| n >= 0)
            && fits(x, w, block.w, level[0])
            && fits(y, h, block.h, level[1])
            && (self.d.target != target::D3 || slices <= level[2].into())
    }

    /// Decodes the level, puts the region in, and encodes it again.
    ///
    /// # Safety
    /// As for [`Self::write_layer`], with slices `slice` bytes apart.
    unsafe fn write_whole_level(
        &self,
        block: Block,
        level: [u32; 3],
        from: *const u8,
        (row, slice): (usize, usize),
        prepare: Prepare,
    ) -> PnTexWritten {
        let is_3d = self.d.target == target::D3;
        let ([x, y, z], [w, h, _]) = (self.at, self.extent);
        let (pitch, level_rows) = block.size(level[0] as i32, level[1] as i32);
        let ((left, top), (bytes, rows)) = (block.place(x, y), block.size(w, h));
        let mut linear = uninit(pitch * level_rows * level[2] as usize);
        // SAFETY: the storage.
        unsafe { prepare(self.mem.cast(), self.l.size as usize) };
        // Every texel is written: the old ones need no decoding (movies write whole frames). Either way each byte that is encoded
        // was written into `linear` first.
        let all = !is_3d && x == 0 && y == 0 && (w as u32, h as u32) == (level[0], level[1]);
        let slices = self.slices();
        for at in 0..slices {
            let layer = if is_3d { 0 } else { self.layer_of(at) };
            let tiled = tiled_level(&self.d, &self.l, self.level, layer);
            // SAFETY: a level of the storage, and room for its rows; the region is inside it.
            unsafe {
                let mut code = |decode| {
                    let to = linear.as_mut_ptr().cast();
                    pn_tex_move_tiled(tiled, self.mem, to, pitch, decode, 0, u32::MAX) == 0
                };
                if (!is_3d || at == 0) && !all && !code(true) {
                    once!(
                        "[nvn] [RED] WriteTexels deswizzle failed (format {} target {})",
                        Hex(u64::from(self.d.format as u32)),
                        self.d.target
                    );
                    return PnTexWritten::Nothing;
                }
                let first = if is_3d { (z + at) as usize } else { 0 } * pitch * level_rows;
                for y in 0..rows {
                    let to = &mut linear[first + (top + y) * pitch + left..][..bytes];
                    let from = from.add(at as usize * slice + y * row);
                    copy_nonoverlapping(from, to.as_mut_ptr().cast(), bytes);
                }
                if !is_3d || at == slices - 1 {
                    let to = linear.as_mut_ptr().cast();
                    pn_tex_move_tiled(tiled, self.mem, to, pitch, false, 0, u32::MAX);
                }
            }
        }
        PnTexWritten::Storage
    }

    /// As [`pn_tex_write_texels`], for a linear texture.
    ///
    /// # Safety
    /// As there.
    unsafe fn write_linear(
        &self,
        block: Block,
        from: *const u8,
        row: usize,
        prepare: Prepare,
    ) -> PnTexWritten {
        let mut strides = Strides {
            storage: 0,
            source: row,
        };
        let ([x, y, z], [width, height, _]) = (self.at, self.extent);
        let region = Region {
            level: self.level,
            layer: self.layer,
            x,
            y,
            z,
            width,
            height,
            depth: self.slices(),
        };
        // SAFETY: the caller's contract.
        let done = unsafe {
            write_linear(
                &self.d,
                &self.l,
                region,
                self.mem,
                from,
                &mut strides,
                prepare,
            )
        };
        let wide = |texels: i32| (texels as usize).wrapping_mul(block.bytes);
        match done {
            LinearWrite::BadRegion => once!(
                "[nvn] [RED] WriteTexels: invalid region for linear texture format {} target {}",
                Hex(u64::from(self.d.format as u32)),
                self.d.target
            ),
            LinearWrite::BadStride => once!(
                "[nvn] [RED] WriteTexels: invalid linear texture stride (source {}, storage {}, write {} at {})",
                strides.source,
                strides.storage,
                wide(width),
                wide(x)
            ),
            LinearWrite::Empty => {}
            LinearWrite::Written => {
                if self.d.flags & VIDEO != 0 {
                    once!(
                        "[nvn] WriteTexels: wrote a linear video texture ({}x{}, stride {})",
                        self.d.width,
                        self.d.height,
                        strides.storage
                    );
                }
                return PnTexWritten::Storage;
            }
        }
        PnTexWritten::Nothing
    }
}

/// Writes a region from rows `*row` and slices `*slice` bytes apart (0: tightly packed); both take what was used.
///
/// # Safety
/// `to` must be a texture's storage and its description, `from` must have the region's texels, and `row` and `slice` be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_write_texels(
    to: *const PnTexStored,
    from: *const u8,
    row: *mut usize,
    slice: *mut usize,
    prepare: unsafe extern "C" fn(at: *mut c_void, n: usize),
) -> PnTexWritten {
    // SAFETY: the caller's contract.
    let (t, row, slice) = unsafe { (&*to, &mut *row, &mut *slice) };
    if t.mem.is_null() {
        log(format_args!("[RED] WriteTexels: texture has no storage"));
        return PnTexWritten::Nothing;
    }
    let format = Hex(u64::from(t.d.format as u32));
    let Some(block) = Block::of(t.d.format) else {
        once!("[nvn] [RED] WriteTexels: unknown format {format}");
        return PnTexWritten::Nothing;
    };
    if is_linear(&t.d) {
        // SAFETY: the caller's contract.
        return unsafe { t.write_linear(block, from, *row, prepare) };
    }
    let level = t.level_size();
    if !t.inside(block, level) {
        once!(
            "[nvn] [RED] WriteTexels: region {},{},{} {}x{}x{} is outside level {} ({}x{}x{}, format {format}), not written",
            t.at[0],
            t.at[1],
            t.at[2],
            t.extent[0],
            t.extent[1],
            t.extent[2],
            t.level,
            level[0],
            level[1],
            level[2]
        );
        return PnTexWritten::Nothing;
    }
    let (bytes, rows) = block.size(t.extent[0], t.extent[1]);
    if *row == 0 {
        *row = bytes;
    }
    if *slice == 0 {
        *slice = *row * rows;
    }
    // SAFETY: the caller's contract, for each layer.
    unsafe {
        let layer = |z: i32| {
            let from = from.add(z as usize * *slice);
            t.write_layer(block, t.layer_of(z), from, *row, prepare)
        };
        if t.d.target != target::D3 && (0..t.slices()).all(layer) {
            return PnTexWritten::Region;
        }
        t.write_whole_level(block, level, from, (*row, *slice), prepare)
    }
}

/// A copy from a texture to another that the GPU made, made in the destination's storage as well. False: it cannot be (3D, a
/// format mismatch, a region out of range), and the GPU's copy alone stands until the next upload.
///
/// The hardware's copy writes the storage. Where the host uploads a texture from there (a packaged layout, written by the CPU, or
/// waiting for a flush), an upload later has to carry the copied texels. Yoshi's Crafted World's streamer makes a texture again
/// with more levels, copies the resident ones from the old texture on the GPU (Unreal's `RHIAsyncReallocateTexture2D`), and
/// writes the new, finer ones from the CPU. The copied levels held what the pool had there before, and the Yoshis' felt sampled
/// speckles from the moment a level streamed in.
///
/// # Safety
/// `from` and `to` must be textures' storage and their descriptions.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_mirror_copy(
    from: *const PnTexStored,
    to: *const PnTexStored,
    prepare: unsafe extern "C" fn(at: *mut c_void, n: usize),
) -> bool {
    // SAFETY: the caller's contract.
    let (s, t) = unsafe { (&*from, &*to) };
    let (Some(block), Some(into)) = (Block::of(s.d.format), Block::of(t.d.format)) else {
        return false;
    };
    let ([x, y, z], [w, h, _]) = (s.at, s.extent);
    if s.mem.is_null()
        || t.mem.is_null()
        || block != into
        || s.d.target == target::D3
        || t.d.target == target::D3
        || s.level >= s.d.levels
        || t.level >= t.d.levels
        || (w, h) != (t.extent[0], t.extent[1])
        || [x, y, z, t.at[2], w, h].iter().any(|&n| n < 0)
    {
        return false;
    }
    let level = s.level_size();
    let (pitch, level_rows) = block.size(level[0] as i32, level[1] as i32);
    let ((left, top), (bytes, rows)) = (block.place(x, y), block.size(w, h));
    if left + bytes > pitch || top + rows > level_rows {
        return false;
    }
    let mut linear = uninit(pitch * level_rows);
    (0..s.slices()).all(|at| {
        let tiled = tiled_level(&s.d, &s.l, s.level, s.layer_of(at));
        // Past the last row (a 1D texture with a height) nothing is decoded.
        if top + rows > tiled.rows as usize {
            return false;
        }
        // SAFETY: a level of the source's storage, room for its rows, and the region is inside it.
        unsafe {
            let decoded = linear.as_mut_ptr().cast::<u8>();
            pn_tex_move_tiled(tiled, s.mem, decoded, pitch, true, 0, u32::MAX) == 0
                && t.write_layer(
                    block,
                    t.layer_of(at),
                    decoded.add(top * pitch + left),
                    pitch,
                    prepare,
                )
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::layout;

    extern "C" fn prepare(_: *mut c_void, _: usize) {}

    #[test]
    fn a_copy_takes_only_rows_that_are_decoded() {
        let stored = |target, mem: &mut Vec<u8>| {
            let d = PnNvnTexDesc {
                target,
                format: 0x25,
                width: 16,
                height: 4,
                depth: 1,
                levels: 1,
                ..Default::default()
            };
            let l = layout(&d, false);
            mem.resize(l.size as usize, 7);
            PnTexStored {
                d,
                l,
                mem: mem.as_mut_ptr(),
                level: 0,
                layer: 0,
                at: [0; 3],
                extent: [16, 1, 1],
            }
        };
        let (mut a, mut b) = (Vec::new(), Vec::new());
        // A 1D texture with a height: its storage has one row.
        let (mut from, to) = (stored(target::D1, &mut a), stored(target::D2, &mut b));
        // SAFETY: both have their storage.
        assert!(unsafe { pn_tex_mirror_copy(&from, &to, prepare) });
        from.at[1] = 1;
        // SAFETY: as above.
        assert!(!unsafe { pn_tex_mirror_copy(&from, &to, prepare) });
    }
}
