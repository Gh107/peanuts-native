// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! How a texture's storage becomes its image's content: the blocks of a level in both ([`LevelShape`]), the bands a level is
//! read in when only part of it is ([`Bands`]), and the parallel upload's plan ([`plan`]): whether a block-linear texture
//! goes to the upload helper threads, its pieces (a level of a layer each, with its scratch size and copy shape) and the runs
//! of block rows the helpers deswizzle, and decode for a BCn texture the GPU cannot sample.

use crate::deswizzle::{PnTiledLevel, pn_tex_move_tiled};
use crate::format::{PnFormatPlan, nvn_block, vk};
use crate::image::PnTexImg;
use crate::layout::flag::{LINEAR, LINEAR_RENDER_TARGET};
use crate::layout::{target, tiled_level};
use crate::linear::{is_linear, stride};
use rt_ir::objects::{PnNvnTexDesc, PnNvnTexLayout};

/// `VkFormat` is one of ASTC's.
pub fn is_astc(format: i32) -> bool {
    (vk::ASTC_4X4_UNORM_BLOCK..=vk::ASTC_12X12_SRGB_BLOCK).contains(&format)
}

/// ASTC's block of zero texels, a void extent of colour (0, 0, 0, 0): its all-zero block is a reserved mode, the error colour.
pub const ASTC_ZERO: [u8; 16] = [
    0xfc, 0xfd, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0,
];

/// The all-zero blocks of unmapped pages as blocks of zero texels.
pub fn zero_astc_blocks(blocks: &mut [u8]) {
    for block in blocks.chunks_exact_mut(16) {
        let is_zero = |b: &[u8; 16]| u128::from_ne_bytes(*b) == 0;
        if block.first_chunk().is_some_and(is_zero) {
            block.copy_from_slice(&ASTC_ZERO);
        }
    }
}

/// Zero texels, in blocks of ASTC or in any other format. Only written, never read: the memory may not be cached.
pub fn fill_zero_texels(blocks: &mut [u8], astc: bool) {
    if astc {
        for block in blocks.chunks_exact_mut(16) {
            block.copy_from_slice(&ASTC_ZERO);
        }
    } else {
        blocks.fill(0);
    }
}

pub fn is_compressed(f: &PnFormatPlan) -> bool {
    f.bw > 1 || f.bh > 1
}

/// Whether the storage holds BCn blocks and an image of format `f` does not: they are decoded on the CPU.
pub fn is_decoded(d: &PnNvnTexDesc, f: &PnFormatPlan) -> bool {
    crate::bcn::is_bcn_nvn_format(d.format) && !is_compressed(f)
}

/// Blocks across and down, and the bytes of a row of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Blocks {
    pub across: u32,
    pub down: u32,
    pub pitch: usize,
}

/// A level of an image: its texels, and its blocks in the image and in the storage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LevelShape {
    pub w: u32,
    pub h: u32,
    /// Slices of a volume, else 1.
    pub z: u32,
    pub image: Blocks,
    pub stored: Blocks,
}

impl LevelShape {
    /// Image level `at` of `im`, filled from the storage of a texture described by `d`.
    pub fn new(im: &PnTexImg, d: &PnNvnTexDesc, at: u32) -> Self {
        let f = &im.f;
        let (w, h) = (mip(im.w, at), mip(im.h, at));
        let blocks = |bytes: u8, bw: u8, bh: u8| {
            let across = w.div_ceil(bw.max(1).into());
            Blocks {
                across,
                down: h.div_ceil(bh.max(1).into()),
                pitch: across as usize * usize::from(bytes),
            }
        };
        let image = blocks(f.bpb, f.bw, f.bh);
        let stored = if is_decoded(d, f) {
            let (bytes, bw, bh) = nvn_block(d.format);
            blocks(bytes, bw, bh)
        } else {
            image
        };
        LevelShape {
            w,
            h,
            z: if d.target == target::D3 {
                mip(im.depth, at)
            } else {
                1
            },
            image,
            stored,
        }
    }
}

/// The block rows the storage has at a texture level; None: it is not block-linear, or has no such level.
pub fn block_rows(d: &PnNvnTexDesc, l: &PnNvnTexLayout, level: u32) -> Option<u32> {
    let level = tiled_level(d, l, level, 0);
    (level.bpb != 0).then_some(level.rows)
}

/// The most bytes of a run of bands, but for a band larger than that.
const RUN: usize = 16 << 20;

/// A level's bands: one row of GOB blocks each, which is one range of its storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bands {
    /// Block rows of a band, and its bytes of storage; 0 bytes: the level is one band, all of it.
    pub rows: u32,
    pub bytes: u64,
    pub n: u32,
    /// Block rows of the level, and bytes of one.
    down: u32,
    pitch: usize,
}

impl Bands {
    /// Of texture level `level`, whose storage has `stored` blocks. A volume's is one band.
    pub fn new(d: &PnNvnTexDesc, l: &PnNvnTexLayout, level: u32, stored: &Blocks) -> Self {
        let of = tiled_level(d, l, level, 0);
        let split = (d.target != target::D3 && of.rows == stored.down).then(|| of.bands());
        let (rows, bytes) = split.flatten().unwrap_or((stored.down, 0));
        let n = if bytes == 0 {
            1
        } else {
            stored.down.div_ceil(rows)
        };
        Bands {
            rows,
            bytes,
            n,
            down: stored.down,
            pitch: stored.pitch,
        }
    }

    /// Where band `k` of a level of `len` bytes starts in it, and its bytes.
    pub fn range(&self, k: u32, len: u64) -> (u64, u64) {
        if self.bytes == 0 {
            return (0, len);
        }
        let at = u64::from(k) * self.bytes;
        (at, len.saturating_sub(at).min(self.bytes))
    }

    /// Scan only bands touching the dirty byte bounds, testing each whole band
    /// once. Keep the same staging limit as run(), without a state vector.
    pub fn dirty_runs(
        &self,
        len: u64,
        bounds: std::ops::Range<u64>,
        mut dirty: impl FnMut(u64, u64) -> bool,
    ) -> impl Iterator<Item = (u32, u32)> {
        let bytes = if self.bytes == 0 {
            len.max(1)
        } else {
            self.bytes
        };
        let end = bounds.end.min(len).div_ceil(bytes).min(u64::from(self.n)) as u32;
        let mut next = if bounds.is_empty() || bounds.start >= len {
            end
        } else {
            (bounds.start / bytes).min(u64::from(end)) as u32
        };
        std::iter::from_fn(move || {
            let mut first = None;
            while next < end {
                let k = next;
                if let Some(start) = first
                    && !self.fits_run(start, k + 1)
                {
                    return Some((start, k));
                }
                next += 1;
                let (at, n) = self.range(k, len);
                if dirty(at, n) {
                    first.get_or_insert(k);
                } else if let Some(start) = first {
                    return Some((start, k));
                }
            }
            first.map(|start| (start, end))
        })
    }

    /// The end of the run of bands in one state that starts at `k`: at most 16 MiB of blocks.
    pub fn run(&self, states: &[u8], k: u32) -> u32 {
        let mut end = k + 1;
        while end < self.n
            && self.fits_run(k, end + 1)
            && states[end as usize] == states[k as usize]
        {
            end += 1;
        }
        end
    }

    // The staging copy contains only live rows. In particular the last
    // band need not include the padding up to a full storage band.
    // Callers always accept the first band, even if it alone exceeds RUN.
    fn fits_run(&self, start: u32, end: u32) -> bool {
        let (lo, hi) = self.block_rows(start, end);
        ((hi - lo) as usize).saturating_mul(self.pitch) <= RUN
    }

    /// The block rows of bands `[k, end)`.
    pub fn block_rows(&self, k: u32, end: u32) -> (u32, u32) {
        (k * self.rows, end.saturating_mul(self.rows).min(self.down))
    }
}

/// The rows of a linear texture that hold bytes `[lo, hi)` of its storage, all of them when none does; None: they cannot be
/// uploaded alone. Donkey Kong Bananza's glyph cache, 1024x8192 R8, was deswizzled and copied whole each time a glyph was
/// rasterized into it. A buffer texture's rows lie back to back.
pub fn written_rows(
    im: &PnTexImg,
    d: &PnNvnTexDesc,
    l: &PnNvnTexLayout,
    lo: u64,
    hi: u64,
) -> Option<(u32, u32)> {
    let is_buffer = d.target == target::BUFFER;
    let by_rows = im.is_video != 0 || is_buffer || is_linear(d);
    let flat = im.levels <= 1 && im.layers <= 1 && im.depth <= 1 && im.f.kind < 3;
    // a storage of BCn blocks for an image that has none is converted whole
    if !by_rows || !flat || im.astc_transcode != 0 || is_decoded(d, &im.f) {
        return None;
    }
    let blocks = LevelShape::new(im, d, 0).image;
    let row = row_bytes(im, d, l, blocks.pitch);
    if row < blocks.pitch || row == 0 {
        return None;
    }
    let end = hi.div_ceil(row as u64).min(blocks.down.into()) as u32;
    let first = lo / row as u64;
    Some(if first < u64::from(end) {
        (first as u32, end)
    } else {
        (0, blocks.down)
    })
}

/// The bytes from one row of a linear texture's storage to the next.
pub fn row_bytes(im: &PnTexImg, d: &PnNvnTexDesc, l: &PnNvnTexLayout, pitch: usize) -> usize {
    if d.target == target::BUFFER {
        pitch
    } else if im.d.stride != 0 {
        im.d.stride as usize
    } else {
        stride(d, l, pitch)
    }
}

/// [`written_rows`] into `y0` and `y1`; false: the whole texture is uploaded.
///
/// # Safety
/// `im`, `d` and `l` must point to an image, a texture's description and its layout; `y0` and `y1` be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_written_rows(
    im: *const PnTexImg,
    d: *const PnNvnTexDesc,
    l: *const PnNvnTexLayout,
    lo: u64,
    hi: u64,
    y0: *mut u32,
    y1: *mut u32,
) -> bool {
    // SAFETY: the caller's contract.
    unsafe {
        let rows = written_rows(&*im, &*d, &*l, lo, hi);
        if let Some(rows) = rows {
            (*y0, *y1) = rows;
        }
        rows.is_some()
    }
}

/// Whether an image whose storage the CPU wrote in part takes the written bands alone: a large block-linear 2D one.
/// Splatoon Raiders keeps an 8192x8192 BC5 texture (85.3 MiB with its levels) in memory beside data the CPU writes every
/// frame: the whole texture was deswizzled and copied 9 to 10 times a frame (850 MB, 255 ms) for a few 64 KiB blocks.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_takes_bands(im: &PnTexImg, d: &PnNvnTexDesc) -> bool {
    im.astc_transcode == 0 && !is_decoded(d, &im.f) && has_bands(im, d) && im.L.size >= 1 << 20
}

/// Whether the image's levels are filled from bands of its storage that can be read one by one ([`Bands`]).
pub fn has_bands(im: &PnTexImg, d: &PnNvnTexDesc) -> bool {
    im.vpool.is_null()
        && im.m.z == 0
        && im.is_video == 0
        && im.f.kind < 3
        && !matches!(d.target, target::D3 | target::BUFFER)
        && im.depth <= 1
        && d.flags & (LINEAR | LINEAR_RENDER_TARGET) == 0
}

/// A texture upload as the texture cache sees it. Sizes are the image's (a CPU-decoded BCn texture
/// has the decoded format's block: 1x1 and its bytes per texel).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UploadIn {
    pub w: u32,
    pub h: u32,
    pub depth: u32,
    pub levels: u32,
    pub layers: u32,
    /// The texture level of image level 0 (a soft texture's base).
    pub base: u32,
    /// `DM_VK_UPLOAD_MT_MIN`: the smallest upload in bytes the helpers take.
    pub min_bytes: u32,
    /// `DM_VK_UPLOAD_MT`: the helper threads; 0 or less, none.
    pub threads: i32,
    /// The image format's block width, height and bytes.
    pub bw: u8,
    pub bh: u8,
    pub bpb: u8,
    /// Bytes of a 4x4 block of the storage's BCn format (`bcn`), else 0.
    pub bcn_bpb: u8,
    pub is3d: bool,
    /// BCn the GPU cannot sample: stored as 4x4 blocks, decoded on the CPU.
    pub bcn: bool,
    /// `DM_VK_UPLOAD_MT_BCN`: the helpers take such textures too.
    pub bcn_mt: bool,
    /// Not for the helpers whatever its size: the NaN scan is on, a video frame, a linear texture,
    /// or depth / stencil.
    pub refused: bool,
}

/// One level of one layer: its scratch span's size, and the copy into the image.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UploadPiece {
    /// Scratch bytes (`pitch * by * z`).
    pub bytes: u64,
    /// The image rows' pitch in the scratch span.
    pub pitch: u64,
    /// Image level and layer, the level's size, and its blocks across and down.
    pub level: u32,
    pub layer: u32,
    pub w: u32,
    pub h: u32,
    pub z: u32,
    pub bx: u32,
    pub by: u32,
}

/// A run of the storage's block rows `[y0, y1)` of a piece, all slices of a 3D level in each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UploadPart {
    /// The storage rows' pitch the deswizzler writes (BCn: of the 4x4 blocks).
    pub src_pitch: u64,
    /// Index into the plan's pieces.
    pub piece: u32,
    pub y0: u32,
    pub y1: u32,
    /// The rows are BCn blocks decoded into the piece's texel rows.
    pub decode: bool,
}

/// The plan: pieces in level, then layer order, and the parts of each piece in row order after
/// those of the pieces before it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UploadPlan {
    pub pieces: Vec<UploadPiece>,
    pub parts: Vec<UploadPart>,
}

impl UploadPlan {
    /// Scratch allocation stops at the first missing span. Parts are ordered by
    /// piece, so workers can reserve exactly the jobs that have backing storage.
    pub fn backed_parts(&self, spans: usize) -> &[UploadPart] {
        if spans >= self.pieces.len() {
            return &self.parts;
        }
        let end = self.parts.partition_point(|p| (p.piece as usize) < spans);
        &self.parts[..end]
    }
}

/// The most pieces a parallel upload takes (`levels * layers`).
pub const MAX_PIECES: u32 = 4096;
/// A CPU-decoded BCn texture larger than this decoded goes the serial way, which splits the
/// upload batch after each piece.
pub const BCN_MAX_BYTES: u64 = 64 << 20;
/// A part is at least this many bytes of the storage's rows (rounded up to whole block rows).
pub const PART_BYTES: u64 = 65536;

fn mip(v: u32, lv: u32) -> u32 {
    v.checked_shr(lv).unwrap_or(0).max(1)
}

/// The plan for `i`, or `None` when the serial path takes the upload. `rows(level)` is the block
/// row count the deswizzler gives the texture level (a level whose shape it sees otherwise, or
/// cannot deswizzle, leaves the upload to the serial path, which reports it).
pub fn plan(i: &UploadIn, mut rows: impl FnMut(u32) -> Option<u32>) -> Option<UploadPlan> {
    if i.refused
        || i.threads <= 0
        || i.levels == 0
        || i.layers == 0
        || i.w == 0
        || i.h == 0
        || (i.is3d && i.depth == 0)
        || (i.bcn && (i.is3d || i.bcn_bpb == 0 || !i.bcn_mt))
        || i.bw == 0
        || i.bh == 0
        || i.bpb == 0
    {
        return None;
    }
    let npieces = i.levels.checked_mul(i.layers)?;
    if npieces > MAX_PIECES {
        return None;
    }
    if i.bcn && (i.bw != 1 || i.bh != 1) {
        return None; // (decoded into an uncompressed format: 1x1 blocks)
    }
    let z_of = |lv| if i.is3d { mip(i.depth, lv) } else { 1 };
    // Validate the entire scratch requirement before asking for storage rows or building jobs.
    // A wrapped level size would also invalidate the per-piece offsets used by the workers.
    i.base.checked_add(i.levels - 1)?;
    let total = (0..i.levels).try_fold(0u64, |sum, lv| {
        let (w, h) = (mip(i.w, lv), mip(i.h, lv));
        let pitch = u64::from(w.div_ceil(u32::from(i.bw))) * u64::from(i.bpb);
        let bytes = pitch
            .checked_mul(u64::from(h.div_ceil(u32::from(i.bh))))?
            .checked_mul(u64::from(z_of(lv)))?
            .checked_mul(u64::from(i.layers))?;
        sum.checked_add(bytes)
    })?;
    if total < u64::from(i.min_bytes) || (i.bcn && total > BCN_MAX_BYTES) {
        return None;
    }
    let mut p = UploadPlan::default();
    p.pieces.try_reserve_exact(npieces as usize).ok()?;
    for lv in 0..i.levels {
        let (w, h, z) = (mip(i.w, lv), mip(i.h, lv), z_of(lv));
        let (bx, by) = (w.div_ceil(u32::from(i.bw)), h.div_ceil(u32::from(i.bh)));
        let pitch = u64::from(bx) * u64::from(i.bpb);
        // the storage's block rows and pitch: the image's, or the 4x4 BCn blocks decoded into it
        let (sby, spitch) = if i.bcn {
            (
                h.div_ceil(4),
                u64::from(w.div_ceil(4)) * u64::from(i.bcn_bpb),
            )
        } else {
            (by, pitch)
        };
        if rows(lv + i.base) != Some(sby) {
            return None;
        }
        let per = u32::try_from(PART_BYTES.div_ceil(spitch * u64::from(z)))
            .unwrap_or(u32::MAX)
            .max(1);
        // One allocation request per level covers every layer and the short
        // final part. Use the same fallible path as the piece allocation.
        let parts = (sby.div_ceil(per) as usize).checked_mul(i.layers as usize)?;
        p.parts.try_reserve(parts).ok()?;
        for ly in 0..i.layers {
            let piece = p.pieces.len() as u32;
            p.pieces.push(UploadPiece {
                bytes: pitch * u64::from(by) * u64::from(z),
                pitch,
                level: lv,
                layer: ly,
                w,
                h,
                z,
                bx,
                by,
            });
            let mut y = 0;
            while y < sby {
                let y1 = y.saturating_add(per).min(sby);
                p.parts.push(UploadPart {
                    src_pitch: spitch,
                    piece,
                    y0: y,
                    y1,
                    decode: i.bcn,
                });
                y = y1;
            }
        }
    }
    Some(p)
}

/// The texel rows `[4 * y0, min(4 * y1, h))` a part of block rows `[y0, y1)` decodes into (the
/// last block row cut at the level's height); `None` for none.
pub fn part_texel_rows(h: u32, y0: u32, y1: u32) -> Option<(u32, u32)> {
    // Only the final block can extend past the image. Validate the block
    // interval before a worker allocates and deswizzles its source rows.
    if y0 >= y1 || y1 > h.div_ceil(4) {
        return None;
    }
    Some((y0 * 4, y1.saturating_mul(4).min(h)))
}

/// The first block rows of a level of a layer, `[y0, y1)`, in the storage, taken out of it to be decoded or not.
#[derive(Clone, Copy)]
pub struct Rows {
    pub level: PnTiledLevel,
    pub y0: u32,
    pub y1: u32,
    /// Bytes of a row of the storage's blocks, as taken out.
    pub pitch: usize,
}

impl Rows {
    /// Copies them from the storage at `from` to row 0 at `to`. false: a level that is not block-linear.
    ///
    /// # Safety
    /// The storage holds the level, or at least these rows of it; `to` has room for them.
    pub unsafe fn take(&self, from: *const u8, to: *mut u8) -> bool {
        // the copy writes row y at y * pitch
        let to = to.wrapping_sub(self.y0 as usize * self.pitch);
        // SAFETY: the caller's contract; the storage is only read.
        unsafe {
            pn_tex_move_tiled(
                self.level,
                from.cast_mut(),
                to,
                self.pitch,
                true,
                self.y0,
                self.y1,
            ) == 0
        }
    }
}

/// Decodes a part of a BCn texture: `src` holds its block rows `[y0, y1)` (`src_pitch` bytes each),
/// `dst` its texel rows (`part_texel_rows`, `dst_pitch` bytes each). False when a size does not fit
/// or the format is no BCn one.
#[allow(clippy::too_many_arguments)]
pub fn decode_rows(
    nvn_format: i32,
    w: u32,
    h: u32,
    y0: u32,
    y1: u32,
    src: &[u8],
    src_pitch: usize,
    dst: &mut [u8],
    dst_pitch: usize,
) -> bool {
    let Some((t0, t1)) = part_texel_rows(h, y0, y1) else {
        return false;
    };
    // With a valid interval the decoder sees exactly y1 - y0 block rows.
    // Its checked layout handles both pitches, including zero for tight rows.
    crate::bcn::decode_surface(nvn_format, w, t1 - t0, 1, src, src_pitch, dst, dst_pitch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::layout;

    /// A 4096x4096 texture of one level and an image of it in `f`.
    fn image(format: i32, flags: i32, f: PnFormatPlan) -> (PnNvnTexDesc, PnTexImg) {
        let d = PnNvnTexDesc {
            target: target::D2,
            format,
            flags,
            width: 4096,
            height: 4096,
            depth: 1,
            levels: 1,
            ..Default::default()
        };
        // SAFETY: integers and pointers: all zero is an image of nothing.
        let mut im: PnTexImg = unsafe { std::mem::zeroed() };
        (im.d, im.L, im.f) = (d, layout(&d, false), f);
        (im.w, im.h, im.depth, im.levels, im.layers) = (4096, 4096, 1, 1, 1);
        (d, im)
    }

    const BLOCKS: PnFormatPlan = PnFormatPlan {
        vk: vk::BC1_RGBA_UNORM_BLOCK,
        view: vk::BC1_RGBA_UNORM_BLOCK,
        kind: 0,
        srgb: 0,
        bpb: 8,
        bw: 4,
        bh: 4,
        decode: crate::format::PnTexDecode::Native,
    };
    const TEXELS: PnFormatPlan = PnFormatPlan {
        vk: vk::R8G8B8A8_UNORM,
        view: vk::R8G8B8A8_UNORM,
        bpb: 4,
        bw: 1,
        bh: 1,
        ..BLOCKS
    };

    #[test]
    fn blocks_of_another_kind_are_uploaded_whole() {
        for flags in [0, LINEAR] {
            let (d, im) = image(0x42, flags, BLOCKS);
            let rows = |im: &PnTexImg| written_rows(im, &d, &im.L, 0, 5000).is_some();
            assert_eq!(
                (rows(&im), pn_tex_takes_bands(&im, &d)),
                (flags != 0, flags == 0)
            );
            // decoded on the CPU, and encoded as ASTC, whose blocks have the size of BCn's
            let (_, decoded) = image(0x42, flags, TEXELS);
            let mut encoded = im;
            encoded.astc_transcode = 1;
            for im in [decoded, encoded] {
                assert!(!rows(&im) && !pn_tex_takes_bands(&im, &d));
                assert_eq!(has_bands(&im, &d), flags == 0);
            }
        }
    }

    #[test]
    fn zero_texels_of_astc_are_no_error_blocks() {
        let mut blocks = [0u8; 48];
        blocks[20] = 7;
        zero_astc_blocks(&mut blocks);
        assert_eq!(
            (&blocks[..16], &blocks[32..]),
            (&ASTC_ZERO[..], &ASTC_ZERO[..])
        );
        assert_eq!((blocks[16], blocks[20]), (0, 7));
        fill_zero_texels(&mut blocks, true);
        assert_eq!(blocks[16..32], ASTC_ZERO);
        fill_zero_texels(&mut blocks, false);
        assert_eq!(blocks, [0; 48]);
    }

    #[test]
    fn written_bytes_are_whole_rows() {
        let (d, im) = image(0x25, LINEAR, TEXELS);
        let row = 4096 * 4;
        let rows = |lo, hi| written_rows(&im, &d, &im.L, lo, hi);
        assert_eq!(rows(row, row + 1), Some((1, 2)));
        assert_eq!(rows(row - 1, 3 * row), Some((0, 3)));
        // past the last row: all of them
        assert_eq!(rows(5000 * row, 5001 * row), Some((0, 4096)));
    }

    #[test]
    fn dirty_runs_match_the_full_band_scan() {
        for bytes in [0, 512, 2 << 20, 32 << 20] {
            let bands = Bands {
                rows: 1,
                bytes,
                n: if bytes == 0 { 1 } else { 32 },
                down: 32,
                pitch: bytes as usize,
            };
            let len = if bytes == 0 { 4096 } else { 32 * bytes - 1 };
            for lo in [0, 1, len / 3, len - 1, len] {
                for hi in [lo, lo + 1, len, len + 1] {
                    for mask in [0, 1, 0x55555555, 0xf1c00fff, u32::MAX] {
                        let mut states = [0u8; 32];
                        for k in 0..bands.n {
                            let (at, n) = bands.range(k, len);
                            states[k as usize] = u8::from(
                                lo < hi && at < hi && at + n > lo && mask & (1u32 << k) != 0,
                            );
                        }
                        let mut expected = Vec::new();
                        let mut k = 0;
                        while k < bands.n {
                            let end = bands.run(&states, k);
                            if states[k as usize] != 0 {
                                expected.push((k, end));
                            }
                            k = end;
                        }
                        let runs = bands.dirty_runs(len, lo..hi, |at, n| {
                            assert!(n > 0 && at < hi && at + n > lo);
                            mask & (1u32 << (at / bytes.max(1))) != 0
                        });
                        assert_eq!(runs.collect::<Vec<_>>(), expected);
                    }
                }
            }
        }
    }

    #[test]
    fn short_final_band_fits_exact_staging_budget() {
        // Five 3 MiB bands and one 1 MiB tail. A second live tail row
        // would need another staging allocation.
        for (down, expected) in [(16, vec![(0, 6)]), (17, vec![(0, 5), (5, 6)])] {
            let b = Bands {
                rows: 3,
                bytes: 3 << 20,
                n: 6,
                down,
                pitch: 1 << 20,
            };
            let len = b.bytes * u64::from(b.n);
            assert_eq!(b.run(&[1; 6], 0), expected[0].1);
            let runs = b.dirty_runs(len, 0..len, |_, _| true);
            assert_eq!(runs.collect::<Vec<_>>(), expected);
            assert_eq!(b.block_rows(5, 6), (15, down));
        }
    }

    #[test]
    fn a_run_ends_with_its_state_or_after_16_mib() {
        let (d, im) = image(0x25, 0, TEXELS);
        let shape = LevelShape::new(&im, &d, 0);
        let bands = Bands::new(&d, &im.L, 0, &shape.stored);
        // 128 rows of 16 KiB
        assert_eq!((bands.rows, bands.n, bands.bytes), (128, 32, 2 << 20));
        let mut states = [1; 32];
        assert_eq!(bands.run(&states, 0), 8);
        states[3] = 0;
        assert_eq!((bands.run(&states, 0), bands.run(&states, 3)), (3, 4));
        assert_eq!(bands.run(&states, 30), 32);
        assert_eq!(bands.range(31, im.L.size), (62 << 20, 2 << 20));
        assert_eq!(bands.block_rows(30, 32), (3840, 4096));
        // a volume is not split
        let volume = PnNvnTexDesc {
            target: target::D3,
            depth: 8,
            ..d
        };
        let bands = Bands::new(&volume, &layout(&volume, false), 0, &shape.stored);
        assert_eq!((bands.n, bands.rows, bands.bytes), (1, 4096, 0));
    }
}
