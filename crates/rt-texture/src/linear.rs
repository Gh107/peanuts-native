// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Linear textures in the game's memory: a row's bytes, and `nvnTextureWriteTexels` into them.

use crate::format::nvn_block;
use crate::layout::{LINEAR, LINEAR_RENDER_TARGET, target};
use rt_ir::objects::{PnNvnTexDesc, PnNvnTexLayout};
use std::ffi::{c_int, c_void};
use std::ptr;

pub(crate) fn linear(d: &PnNvnTexDesc) -> bool {
    d.flags & (LINEAR | LINEAR_RENDER_TARGET) != 0
}

pub(crate) fn stride(d: &PnNvnTexDesc, l: &PnNvnTexLayout, fallback: usize) -> usize {
    if d.stride != 0 {
        d.stride as usize
    } else if d.height != 0 && linear(d) {
        (l.layer_size / u64::from(d.height)) as usize
    } else {
        fallback
    }
}

/// The bytes from one row to the next of a linear texture: the game's stride, or the layout's. For any other texture
/// `fallback`.
///
/// # Safety
/// `d` and `l` must point to a description and its layout.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_linear_stride(
    d: *const PnNvnTexDesc,
    l: *const PnNvnTexLayout,
    fallback: usize,
) -> usize {
    // SAFETY: the caller's contract.
    unsafe { stride(&*d, &*l, fallback) }
}

/// What became of a region to write.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnTexLinearWrite {
    /// The region is empty.
    Empty = 0,
    Written = 1,
    /// Not a region of a linear 2D texture with one texel per block.
    BadRegion = -1,
    /// The rows of the storage or of the source are too short for it, or it ends past the storage.
    BadStride = -2,
}

/// A region in texels.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnTexRegion {
    pub level: u32,
    pub layer: u32,
    pub x: c_int,
    pub y: c_int,
    pub z: c_int,
    pub width: c_int,
    pub height: c_int,
    pub depth: c_int,
}

/// The rows of both sides: bytes from one to the next.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTexStrides {
    pub storage: usize,
    pub source: usize,
}

/// Where a region lies: its first byte in the storage and the bytes of a row. `strides` has the source's, 0 for tightly packed
/// rows, and takes both once the region is one.
fn place(
    d: &PnNvnTexDesc,
    l: &PnNvnTexLayout,
    r: &PnTexRegion,
    strides: &mut PnTexStrides,
) -> Result<(usize, usize), PnTexLinearWrite> {
    use PnTexLinearWrite::{BadRegion, BadStride, Empty};
    let (texel, bw, bh) = nvn_block(d.format);
    let texel = usize::from(texel);
    let one = d.target == target::D2 && r.level == 0 && r.layer == 0 && r.z == 0 && r.depth <= 1;
    // Within the texture, and how much of it.
    let within = |at: c_int, n: c_int, size: u32| {
        let (at, n) = (usize::try_from(at).ok()?, usize::try_from(n).ok()?);
        (at + n <= size as usize).then_some((at, n))
    };
    let (Some((x, width)), Some((y, height))) = (
        within(r.x, r.width, d.width),
        within(r.y, r.height, d.height),
    ) else {
        return Err(BadRegion);
    };
    if texel == 0 || (bw, bh) != (1, 1) || !linear(d) || !one || r.depth < 0 {
        return Err(BadRegion);
    }
    if width == 0 || height == 0 {
        return Err(Empty);
    }
    let (row, left) = (width * texel, x * texel);
    strides.storage = stride(d, l, 0);
    if strides.source == 0 {
        strides.source = row;
    }
    let start = y * strides.storage + left;
    let end = start + (height - 1) * strides.storage + row;
    if left + row > strides.storage || strides.source < row || end as u64 > l.size {
        return Err(BadStride);
    }
    Ok((start, row))
}

/// Copies a region's texels from `from`, whose rows are `strides.source` bytes apart (0: tightly packed), into a linear
/// texture's storage. `prepare`, which may be null, is called with the bytes about to be written. `strides` takes both once
/// the region is one.
///
/// # Safety
/// `d` and `l` must point to a description and its layout, `storage` to `l.size` writable bytes, `from` to the region's rows,
/// and `strides` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_write_linear(
    d: *const PnNvnTexDesc,
    l: *const PnNvnTexLayout,
    region: PnTexRegion,
    storage: *mut u8,
    from: *const u8,
    strides: *mut PnTexStrides,
    prepare: Option<unsafe extern "C" fn(at: *mut c_void, n: usize)>,
) -> PnTexLinearWrite {
    // SAFETY: the caller's contract.
    let (d, l, strides) = unsafe { (&*d, &*l, &mut *strides) };
    let (start, row) = match place(d, l, &region, strides) {
        Ok(at) => at,
        Err(done) => return done,
    };
    let rows = region.height as usize;
    // SAFETY: the caller's contract; `place` keeps the region inside the storage.
    unsafe {
        let to = storage.add(start);
        if let Some(prepare) = prepare {
            prepare(to.cast(), (rows - 1) * strides.storage + row);
        }
        for y in 0..rows {
            ptr::copy_nonoverlapping(
                from.add(y * strides.source),
                to.add(y * strides.storage),
                row,
            );
        }
    }
    PnTexLinearWrite::Written
}
