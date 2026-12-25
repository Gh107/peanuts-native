// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the GPU wrote into an uncompressed image goes into the block-compressed images over the same storage, too: a texel
//! of the one is a block of the other. Unreal's virtual textures are written that way, tile by tile, into a pool of many MiB,
//! so the parts written are told apart. This says which images those are and what a copy between them covers.

use crate::format::nvn_block;
use crate::image::PnTexImg;
use crate::upload::is_compressed;

/// Images that wait for a copy into their block-compressed alias, and the parts of one told apart.
pub const PN_TEX_ALIAS_COPIES: usize = 64;
pub const PN_TEX_ALIAS_RECTS: usize = 8;
/// Levels of a copy at most.
const LEVELS: u32 = 16;

/// A part of an image that a copy into its alias is due for.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnTexAliasRect {
    pub lv: u32,
    pub l0: u32,
    pub nl: u32,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl PnTexAliasRect {
    fn holds(&self, o: &PnTexAliasRect) -> bool {
        let spans = |at: u32, n: u32, o_at: u32, o_n: u32| {
            at <= o_at && u64::from(at) + u64::from(n) >= u64::from(o_at) + u64::from(o_n)
        };
        (self.lv, self.l0, self.nl) == (o.lv, o.l0, o.nl)
            && spans(self.x, self.w, o.x, o.w)
            && spans(self.y, self.h, o.y, o.h)
    }
}

/// An image that waits for a copy into its alias, with a reference to it; null = taken back. `full`: all of it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnTexAliasCopy {
    pub im: *mut PnTexImg,
    pub full: u8,
    pub nrect: u8,
    pub r: [PnTexAliasRect; PN_TEX_ALIAS_RECTS],
}

/// A piece of a copy: where it lies in the texels of either image, and its size in those of the uncompressed one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AliasRegion {
    pub level: u32,
    pub layer: u32,
    pub layers: u32,
    pub from: [u32; 2],
    pub to: [u32; 2],
    pub extent: [u32; 2],
}

fn level_size(im: &PnTexImg, level: u32) -> [u32; 2] {
    [im.w, im.h].map(|n| (n >> level).max(1))
}

/// The size of level `level` of `from`, when a texel of it is a block of that level of `to`.
fn level_fits(from: &PnTexImg, to: &PnTexImg, level: u32) -> Option<[u32; 2]> {
    let (size, [w, h]) = (level_size(from, level), level_size(to, level));
    (size == [w.div_ceil(to.f.bw.into()), h.div_ceil(to.f.bh.into())]).then_some(size)
}

impl PnTexAliasCopy {
    /// `im` waits, for `part` or for all of it.
    pub fn new(im: *mut PnTexImg, part: Option<&PnTexAliasRect>) -> Self {
        // SAFETY: integers and a pointer.
        let mut copy: Self = unsafe { std::mem::zeroed() };
        copy.im = im;
        copy.add(part);
        copy
    }

    /// It waits for `part`, too, or for all of it.
    pub fn add(&mut self, part: Option<&PnTexAliasRect>) {
        let known = usize::from(self.nrect);
        match part {
            _ if self.full != 0 => {}
            Some(part) if self.r[..known].iter().any(|r| r.holds(part)) => {}
            Some(part) if known < PN_TEX_ALIAS_RECTS => {
                self.r[known] = *part;
                self.nrect += 1;
            }
            _ => self.full = 1,
        }
    }

    /// The copy from `from` into its alias `to`.
    pub fn regions(&self, from: &PnTexImg, to: &PnTexImg) -> impl Iterator<Item = AliasRegion> {
        let (parts, levels) = match self.full {
            0 => (&self.r[..self.nrect.into()], 0),
            _ => (&[][..], from.levels.min(LEVELS)),
        };
        let block = [to.f.bw, to.f.bh].map(u32::from);
        let part = move |r: &PnTexAliasRect| {
            let layers = from.layers.min(to.layers);
            if r.lv >= from.levels.min(to.levels)
                || r.nl == 0
                || r.l0.checked_add(r.nl).is_none_or(|end| end > layers)
            {
                return None;
            }
            let [w, h] = level_fits(from, to, r.lv)?;
            (r.x < w && r.y < h && r.w != 0 && r.h != 0).then(|| AliasRegion {
                level: r.lv,
                layer: r.l0,
                layers: r.nl,
                from: [r.x, r.y],
                to: [r.x * block[0], r.y * block[1]],
                extent: [r.w.min(w - r.x), r.h.min(h - r.y)],
            })
        };
        let whole = move |level| {
            level_fits(from, to, level).map(|extent| AliasRegion {
                level,
                layer: 0,
                layers: from.layers,
                from: [0; 2],
                to: [0; 2],
                extent,
            })
        };
        parts
            .iter()
            .filter_map(part)
            .chain((0..levels).map_while(whole))
    }
}

/// Whether both see the same storage with as many levels and layers, and a texel of `from` is a block of `bw` x `bh` texels
/// of `to`.
fn overlay(from: &PnTexImg, to: &PnTexImg, [bw, bh]: [u8; 2]) -> bool {
    !std::ptr::eq(from, to)
        && !from.mem.is_null()
        && from.mem == to.mem
        && !is_compressed(&from.f)
        && (from.levels, from.layers) == (to.levels, to.layers)
        && [from.w, from.h] == [to.w.div_ceil(bw.into()), to.h.div_ceil(bh.into())]
}

/// Whether `to` is a block-compressed image that what is in `from` can be copied into.
pub fn is_alias(from: &PnTexImg, to: &PnTexImg) -> bool {
    to.astc_transcode == 0
        && is_compressed(&to.f)
        && from.f.bpb == to.f.bpb
        && overlay(from, to, [to.f.bw, to.f.bh])
}

/// Whether `to`, whose BCn blocks are encoded as ASTC, holds the blocks of `from`: those go there encoded, no copy does.
pub fn is_encoded_alias(from: &PnTexImg, to: &PnTexImg) -> bool {
    if to.astc_transcode == 0 {
        return false;
    }
    let (bytes, w, h) = nvn_block(to.d.format);
    from.f.bpb == bytes && overlay(from, to, [w.max(1), h.max(1)])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `w` x `h` blocks or texels of 16 bytes over one storage.
    fn image(w: u32, h: u32, block: u8) -> PnTexImg {
        // SAFETY: integers and pointers: all zero is an image of nothing.
        let mut im: PnTexImg = unsafe { std::mem::zeroed() };
        im.mem = std::ptr::without_provenance(0x1000);
        (im.w, im.h, im.levels, im.layers) = (w, h, 3, 2);
        (im.f.bw, im.f.bh, im.f.bpb) = (block, block, 16);
        im
    }

    fn rect(lv: u32, [x, y, w, h]: [u32; 4]) -> PnTexAliasRect {
        PnTexAliasRect {
            lv,
            l0: 0,
            nl: 1,
            x,
            y,
            w,
            h,
        }
    }

    #[test]
    fn a_texel_is_a_block_of_the_alias() {
        let (from, to) = (image(16, 8, 1), image(61, 32, 4));
        assert!(is_alias(&from, &to));
        assert!(!is_alias(&to, &from), "the other way round");
        assert!(!is_alias(&to, &to));
        for change in [
            |im: &mut PnTexImg| im.w = 65,
            |im: &mut PnTexImg| im.levels = 1,
            |im: &mut PnTexImg| im.layers = 1,
            |im: &mut PnTexImg| im.f.bpb = 8,
            |im: &mut PnTexImg| im.mem = std::ptr::without_provenance(0x2000),
            |im: &mut PnTexImg| im.astc_transcode = 1,
        ] {
            let mut other = image(61, 32, 4);
            change(&mut other);
            assert!(!is_alias(&from, &other));
        }
    }

    #[test]
    fn an_encoded_alias_goes_by_the_games_format() {
        let from = image(16, 8, 1);
        let mut to = image(61, 32, 4);
        (to.astc_transcode, to.d.format) = (1, 0x4d); // BC7
        assert!(is_encoded_alias(&from, &to));
        to.d.format = 0x42; // BC1: 8 bytes a block
        assert!(!is_encoded_alias(&from, &to));
        (to.astc_transcode, to.d.format) = (0, 0x4d);
        assert!(!is_encoded_alias(&from, &to));
    }

    #[test]
    fn parts_are_told_apart_until_there_are_too_many() {
        let (from, to) = (image(16, 8, 1), image(64, 32, 4));
        let mut copy = PnTexAliasCopy::new(std::ptr::null_mut(), Some(&rect(0, [4, 2, 4, 4])));
        copy.add(Some(&rect(0, [5, 3, 1, 1])));
        assert_eq!(copy.nrect, 1, "inside the first");
        copy.add(Some(&rect(1, [6, 0, 9, 9])));
        let all: Vec<_> = copy.regions(&from, &to).collect();
        assert_eq!(all.len(), 2);
        assert_eq!((all[0].from, all[0].to), ([4, 2], [16, 8]));
        assert_eq!((all[1].from, all[1].extent), ([6, 0], [2, 4]), "cut");
        for x in 0..7 {
            copy.add(Some(&rect(2, [x, 0, 1, 1])));
        }
        assert_eq!((copy.nrect, copy.full), (8, 1));
        let all: Vec<_> = copy.regions(&from, &to).collect();
        assert_eq!(all.len(), 3, "every level");
        assert_eq!((all[2].extent, all[2].layers), ([4, 2], 2));
    }

    #[test]
    fn parts_outside_are_left_out() {
        let (from, to) = (image(16, 8, 1), image(64, 32, 4));
        let outside = [
            rect(3, [0, 0, 1, 1]),
            rect(0, [16, 0, 1, 1]),
            rect(0, [0, 0, 0, 1]),
            PnTexAliasRect {
                l0: 1,
                nl: 2,
                ..rect(0, [0, 0, 1, 1])
            },
            PnTexAliasRect {
                l0: 1,
                nl: !0,
                ..rect(0, [0, 0, 1, 1])
            },
        ];
        for part in outside {
            let copy = PnTexAliasCopy::new(std::ptr::null_mut(), Some(&part));
            assert_eq!(copy.regions(&from, &to).count(), 0);
        }
    }

    #[test]
    fn levels_end_where_a_texel_is_no_block_any_more() {
        // 5 texels are 2 blocks, and half of them, 2, one block; but half of 2 is 1, and of 10 it is 5, 2 blocks
        let (from, to) = (image(3, 1, 1), image(10, 4, 4));
        let copy = PnTexAliasCopy::new(std::ptr::null_mut(), None);
        assert_eq!(copy.regions(&from, &to).count(), 1);
    }
}
