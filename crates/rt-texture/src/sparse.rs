// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Sparse textures: which of their levels an image holds.
//!
//! A sampled texture of a sparse virtual pool holds what the physical pages mapped behind it hold, and games map only part of
//! it: Mario Kart World's 8192x8192 ASTC 8x8 arrays of 68 layers (1.45 GB each, 12 levels) have 25 to 130 MB mapped at the
//! title, their levels from 2048 or 1024 texels down; 45 such textures were 8.8 GB uploaded in one frame. Vulkan's answer,
//! sparse residency, does not fit them on the Adreno 840: its 3 GiB of sparse address space is under the 6.8 GB they span.
//! So the image holds only the levels where pages are mapped: its level 0 is the texture's finest level with a mapped page in
//! any layer ([`mapped_levels`]). A view or a target of a level left out starts at the image's level 0, the finest data there
//! is. Sampling with an implicit level of detail picks the same texels as with the whole chain, except that the finer levels
//! read the first one; an explicit level, a texel fetch with a level or a size query sees the image's numbering (open).
//!
//! A sparse texture without a residency image is dense from there: Mario Kart World's 8192x8192x68 terrain arrays are 1.45 GB
//! of ASTC 8x8 and 6.08 GB of BC6H each that way, of which the game maps 3 to 12 %. The Adreno 840 gives sparse residency to
//! no block-compressed format, and an uncompressed one would take 8 to 16 times the bytes of each mapped tile. So such an
//! image starts at the first level from which all take at most a set size ([`dense_floor`]).

use crate::content::pn_tex_sparse_filled;
use crate::image::PnTexImg;
use crate::layout::flag::{COMPRESSIBLE, IMAGE, LINEAR, LINEAR_RENDER_TARGET, SPARSE};
use crate::layout::{level_offset, target, tiled_levels};
use rt_ir::objects::{PnNvnTexDesc, PnNvnTexLayout};
use std::ffi::c_void;

/// Whether the content of a sparse pool's texture is its storage; `kind` is its format's.
pub fn filled(d: &PnNvnTexDesc, kind: u8) -> bool {
    pn_tex_sparse_filled(d.target, d.flags as u32, d.samples, kind)
}

/// Whether a sparse pool's texture is one the GPU fills: a render target or a shader image. On the Switch only its mapped
/// 64 KB pages have memory. Mario Kart World 1.8.0 makes ten of them after its first frames (16384x16384 R8, 8192x8192 RG16
/// and R16 terrain targets, 8 to 26 MB mapped each), 3.4 GB as dense images. Its residency image starts at level 0, which
/// the game renders into, and nothing is uploaded.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_sparse_drawn(d: &PnNvnTexDesc, kind: u8) -> bool {
    d.flags & SPARSE != 0
        && d.flags & (COMPRESSIBLE | IMAGE) != 0
        && d.flags & (LINEAR | LINEAR_RENDER_TARGET) == 0
        && d.samples <= 1
        && kind < 3
        && matches!(d.target, target::D2 | target::D2_ARRAY)
}

/// A level of a layer in the storage: where it starts and its bytes.
pub fn level_range(d: &PnNvnTexDesc, l: &PnNvnTexLayout, level: u32, layer: u32) -> (u64, u64) {
    let start = level_offset(d, level);
    let end = if level + 1 < d.levels.max(1) {
        level_offset(d, level + 1)
    } else {
        l.layer_size
    };
    (
        u64::from(layer) * l.layer_size + start,
        end.saturating_sub(start),
    )
}

/// The finest level with a mapped page in any layer, the coarsest when nothing is mapped; and the finest from which every
/// level of every layer is wholly mapped, the coarsest when none is, where views start: the translator drops a sample's clamp
/// of the level and its residency predicate, so a game that clamps to the mapped levels would read the unmapped tiles of a
/// partly mapped one as zeros. 3D textures keep every level, as their depth halves too. `any` and `all`: whether a range of
/// the storage has a mapped page, and only mapped ones.
pub fn mapped_levels(
    d: &PnNvnTexDesc,
    l: &PnNvnTexLayout,
    any: impl Fn(u64, u64) -> bool,
    all: impl Fn(u64, u64) -> bool,
) -> (u32, u32) {
    if d.target == target::D3 {
        return (0, 0);
    }
    let last = d.levels.max(1) - 1;
    let layers = |level| (0..l.layers.max(1)).map(move |layer| level_range(d, l, level, layer));
    let first = (0..last)
        .find(|&level| layers(level).any(|(at, n)| n != 0 && any(at, n)))
        .unwrap_or(last);
    let whole = (first..=last)
        .rev()
        .take_while(|&level| layers(level).all(|(at, n)| n == 0 || all(at, n)))
        .last();
    (first, whole.unwrap_or(last))
}

/// The bytes of storage from a level on, all layers.
pub fn bytes_from(d: &PnNvnTexDesc, l: &PnNvnTexLayout, level: u32) -> u64 {
    l.layer_size.saturating_sub(level_offset(d, level)) * u64::from(l.layers.max(1))
}

/// The finest level from `level` on where a dense image starts: its levels take at most `cap` bytes of storage, which the
/// Vulkan image's size is close to (`DM_VK_SPARSE_RES` `dense_mb=`; 0: no cap).
pub fn dense_floor(d: &PnNvnTexDesc, l: &PnNvnTexLayout, level: u32, cap: f64) -> u32 {
    if cap <= 0.0 || d.target == target::D3 {
        return level;
    }
    let last = d.levels.max(1) - 1;
    (level..last)
        .find(|&level| bytes_from(d, l, level) as f64 <= cap)
        .unwrap_or(level.max(last))
}

/// Whether a sparse texture is to have a residency image from `level` on: a 2D one with tiled levels there that takes at
/// least `least` bytes dense. Smaller ones cost more in the tiles' bookkeeping and binds than they save.
pub fn wants_residency(d: &PnNvnTexDesc, l: &PnNvnTexLayout, level: u32, least: f64) -> bool {
    let (tile, levels) = tiled_levels(d);
    matches!(d.target, target::D2 | target::D2_ARRAY)
        && d.samples <= 1
        && levels > level
        && tile[2] == 1
        && bytes_from(d, l, level) as f64 >= least
}

/// [`level_range`]: where it starts, and its bytes into `bytes`.
///
/// # Safety
/// `d` and `l` must point to a description and its layout, `bytes` be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_level_range(
    d: *const PnNvnTexDesc,
    l: *const PnNvnTexLayout,
    level: u32,
    layer: u32,
    bytes: *mut u64,
) -> u64 {
    // SAFETY: the caller's contract.
    unsafe {
        let (at, n) = level_range(&*d, &*l, level, layer);
        *bytes = n;
        at
    }
}

/// [`mapped_levels`] of the texture at `mem` in the sparse pool `pool`, the second into `whole`.
///
/// # Safety
/// `d` and `l` must point to a description and its layout, `whole` be writable, `any` and `all` take ranges of the pool.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_mapped_levels(
    d: *const PnNvnTexDesc,
    l: *const PnNvnTexLayout,
    pool: *const c_void,
    mem: *const u8,
    any: unsafe extern "C" fn(*const c_void, u64, u64) -> i32,
    all: unsafe extern "C" fn(*const c_void, u64, u64) -> i32,
    whole: *mut u32,
) -> u32 {
    let mem = mem.addr() as u64;
    // SAFETY: the caller's contract.
    unsafe {
        let ask = |f: unsafe extern "C" fn(*const c_void, u64, u64) -> i32| {
            move |at, n| f(pool, mem + at, n) != 0
        };
        let (first, from) = mapped_levels(&*d, &*l, ask(any), ask(all));
        *whole = from;
        first
    }
}

/// [`dense_floor`], with the cap in MiB.
///
/// # Safety
/// `d` and `l` must point to a description and its layout.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_dense_floor(
    d: *const PnNvnTexDesc,
    l: *const PnNvnTexLayout,
    level: u32,
    cap_mib: f32,
) -> u32 {
    // SAFETY: the caller's contract.
    unsafe { dense_floor(&*d, &*l, level, f64::from(cap_mib) * 1_048_576.0) }
}

/// Whether the image of a sparse texture is made again from level `base` on, the finest that is mapped now: when that is finer
/// than its first level, or two or more coarser. Not a volume's, and not one that has level children: they show the `VkImage`
/// it has now, which would go under them. Those see the levels it has until the last one ends.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_starts_elsewhere(im: &PnTexImg, base: u32) -> bool {
    let moved = base < im.base || base >= im.base.saturating_add(2);
    moved && im.nkids == 0 && im.d.target != target::D3
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::pn_tex_layout;

    fn terrain() -> (PnNvnTexDesc, PnNvnTexLayout) {
        let d = PnNvnTexDesc {
            target: target::D2_ARRAY,
            format: 0x25,
            flags: SPARSE,
            width: 2048,
            height: 2048,
            depth: 4,
            levels: 12,
            ..Default::default()
        };
        let mut l = PnNvnTexLayout::default();
        // SAFETY: a description and room for its layout.
        unsafe { pn_tex_layout(&d, false, &mut l) };
        (d, l)
    }

    #[test]
    fn starts_where_pages_are_mapped() {
        let (d, l) = terrain();
        let nothing = mapped_levels(&d, &l, |_, _| false, |_, _| false);
        assert_eq!(nothing, (11, 11));
        assert_eq!(mapped_levels(&d, &l, |_, _| true, |_, _| true), (0, 0));
        // level 2 of layer 3 in part, all from level 5 on
        let part = level_range(&d, &l, 2, 3).0;
        let whole = level_offset(&d, 5);
        let some = mapped_levels(
            &d,
            &l,
            |at, n| (at..at + n).contains(&part) || at % l.layer_size >= whole,
            |at, _| at % l.layer_size >= whole,
        );
        assert_eq!(some, (2, 5));
    }

    #[test]
    fn a_dense_one_leaves_out_what_is_past_the_cap() {
        let (d, l) = terrain();
        let all = bytes_from(&d, &l, 0) as f64;
        assert_eq!(dense_floor(&d, &l, 0, all), 0);
        assert_eq!(dense_floor(&d, &l, 0, all - 1.0), 1);
        assert_eq!(dense_floor(&d, &l, 0, 1.0), 11);
        assert_eq!(dense_floor(&d, &l, 0, 0.0), 0);
        assert!(wants_residency(&d, &l, 0, all));
        assert!(!wants_residency(&d, &l, 0, all + 1.0));
        assert!(!wants_residency(&d, &l, 11, 0.0));
    }

    #[test]
    fn an_image_with_level_children_keeps_its_first_level() {
        // SAFETY: integers and pointers: all zero is an image of nothing.
        let mut im: PnTexImg = unsafe { std::mem::zeroed() };
        (im.base, im.d.target) = (2, target::D2);
        let starts = |im: &PnTexImg| [0, 1, 2, 3, 4, 9].map(|b| pn_tex_starts_elsewhere(im, b));
        assert_eq!(starts(&im), [true, true, false, false, true, true]);
        im.nkids = 1;
        assert_eq!(starts(&im), [false; 6]);
        (im.nkids, im.d.target) = (0, target::D3);
        assert_eq!(starts(&im), [false; 6]);
    }
}
