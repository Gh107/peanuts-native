// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The parallel texture upload's plan (`vka_tex.c upload_mt`): whether a block-linear texture goes
//! to the upload helper threads, its pieces (a level of a layer each, with its scratch size and
//! copy shape) and the runs of block rows the helpers deswizzle, and decode for a BCn texture the
//! GPU cannot sample.

/// A texture upload as the texture cache sees it. Sizes are the image's (a CPU-decoded BCn texture
/// has the decoded format's block: 1x1 and its bytes per texel).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnUploadIn {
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
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnUploadPiece {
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
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnUploadPart {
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
pub struct PnUploadPlan {
    pub pieces: Vec<PnUploadPiece>,
    pub parts: Vec<PnUploadPart>,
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
/// cannot deswizzle, `< 0`, leaves the upload to the serial path, which reports it).
pub fn plan(i: &PnUploadIn, mut rows: impl FnMut(u32) -> i32) -> Option<PnUploadPlan> {
    if i.refused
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
    let total: u64 = (0..i.levels)
        .map(|lv| {
            let (w, h) = (mip(i.w, lv), mip(i.h, lv));
            u64::from(w.div_ceil(u32::from(i.bw)))
                * u64::from(i.bpb)
                * u64::from(h.div_ceil(u32::from(i.bh)))
                * u64::from(z_of(lv))
                * u64::from(i.layers)
        })
        .sum();
    if total < u64::from(i.min_bytes.max(1)) || i.threads <= 0 || (i.bcn && total > BCN_MAX_BYTES) {
        return None;
    }
    let mut p = PnUploadPlan::default();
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
        if u32::try_from(rows(lv + i.base)).ok() != Some(sby) {
            return None;
        }
        let per = u32::try_from(PART_BYTES.div_ceil(spitch * u64::from(z)))
            .unwrap_or(u32::MAX)
            .max(1);
        for ly in 0..i.layers {
            let piece = p.pieces.len() as u32;
            p.pieces.push(PnUploadPiece {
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
                p.parts.push(PnUploadPart {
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
    let (t0, t1) = (y0.saturating_mul(4), y1.saturating_mul(4).min(h));
    (t1 > t0).then_some((t0, t1))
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
    if src.len() < (y1 - y0) as usize * src_pitch || dst.len() < (t1 - t0) as usize * dst_pitch {
        return false;
    }
    crate::bcn::decode_surface(nvn_format, w, t1 - t0, 1, src, src_pitch, dst, dst_pitch)
}
