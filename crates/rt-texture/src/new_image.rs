// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a texture's image is made as: its size, the formats its views may take, and what it may be used for.

use crate::format::{
    FEAT_DEPTH_STENCIL_ATTACHMENT, FEAT_SAMPLED_IMAGE, FEAT_STORAGE_IMAGE, PnFormatPlan,
    raw_unorm_twin, srgb_twin, vk,
};
use crate::image::PN_TEX_LISTED;
use crate::layout::target;
use crate::view_formats::PnTexFormats;
use rt_ir::objects::PnNvnTexDesc;

/// `VkFormatFeatureFlagBits`, `VkImageUsageFlagBits` and `VkImageAspectFlagBits`.
const FEAT_COLOR_ATTACHMENT: u32 = 0x80;
const USAGE_TRANSFER: u32 = 1 | 2;
const USAGE_SAMPLED: u32 = 4;
const USAGE_STORAGE: u32 = 8;
const USAGE_COLOR_ATTACHMENT: u32 = 0x10;
const USAGE_DEPTH_STENCIL_ATTACHMENT: u32 = 0x20;
const ASPECTS: [u32; 6] = [1, 1, 1, 2, 4, 2 | 4];

/// Elements in a row of a buffer texture's image: the shape the translator reads every 1D integer fetch in, `(x & 0x3FFF,
/// x >> 14)`. KTGL's light and decal lists are read that way (Three Houses: 1,052,640 RGBA32F elements, 65 rows). The rows
/// lie back to back in the storage, the last one ending at its end.
const ROW: u32 = 16384;

/// An image's size in texels, and which of the texture's levels it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub w: u32,
    pub h: u32,
    pub depth: u32,
    pub layers: u32,
    pub levels: u32,
    pub samples: u32,
    /// The texture's level that is the image's level 0.
    pub base: u32,
}

/// The width and height of the image of a buffer texture; None: it has none.
pub fn buffer_rows(elements: u32, bytes: u8) -> Option<(u32, u32)> {
    (elements != 0 && bytes != 0).then(|| (elements.min(ROW), elements.div_ceil(ROW)))
}

/// Whether the image of a texture of `samples` samples is made with one (`mode`, `DM_VK_MSAA_DOWN`: 0 never, 1 where the
/// device has no 2x targets, 2 everywhere, to try it on a device that has them). `counts`: the sample counts the device
/// draws colour and depth with. Only 2x: 1x, 4x and 8x are drawn as they are.
pub fn msaa_down(samples: i32, mode: i32, counts: u32) -> bool {
    samples == 2 && (mode == 2 || mode == 1 && counts & 2 == 0)
}

/// The samples the image of a texture of `samples` is made with: as many where the device has them, else the most it has
/// below that, 2 or more (NVN has 2, 4, 8 and 16). `counts`: as for [`msaa_down`]; 0: not known. 2x is `msaa_down`'s, and
/// a count with nothing below it stays as it is: a multisampled binding cannot read an image of one sample.
pub fn made_samples(samples: u32, counts: u32) -> u32 {
    if samples <= 2 || !samples.is_power_of_two() || counts & samples != 0 {
        return samples;
    }
    let below = counts & (samples - 1) & !1;
    if below == 0 {
        samples
    } else {
        1 << below.ilog2()
    }
}

impl Size {
    /// The image of a texture with `layers` from level `base` on. A 1D texture's is one row high: the translator declares
    /// every such read as a 2D one, and Vulkan has no 2D view of a 1D image. `rows`: a buffer texture's.
    pub fn new(d: &PnNvnTexDesc, layers: u32, base: u32, rows: Option<(u32, u32)>) -> Self {
        let samples = if d.samples > 1 { d.samples as u32 } else { 1 };
        if let Some((w, h)) = rows {
            return Size {
                w,
                h,
                depth: 1,
                layers: 1,
                levels: 1,
                samples,
                base: 0,
            };
        }
        let volume = d.target == target::D3;
        let line = matches!(d.target, target::D1 | target::D1_ARRAY);
        let levels = d.levels.max(1);
        let base = if volume || base >= levels { 0 } else { base };
        let side = |n: u32| n.max(1).checked_shr(base).unwrap_or(0).max(1);
        Size {
            w: side(d.width),
            h: side(if line { 1 } else { d.height }),
            depth: if volume { d.depth.max(1) } else { 1 },
            layers: if volume { 1 } else { layers.max(1) },
            levels: levels - base,
            samples,
            base,
        }
    }

    /// Whether views of six layers may be cubes.
    pub fn is_cubes(&self) -> bool {
        self.w == self.h && self.layers >= 6 && self.layers % 6 == 0 && self.samples == 1
    }

    /// Bytes it would take as RGBA8.
    pub fn as_rgba8(&self) -> u64 {
        let side = |n: u32, level| u64::from(n.checked_shr(level).unwrap_or(0).max(1));
        (0..self.levels)
            .map(|k| side(self.w, k) * side(self.h, k) * 4 * u64::from(self.layers))
            .sum()
    }
}

/// `VkImageAspectFlags` of a format's image.
pub fn aspect(kind: u8) -> u32 {
    ASPECTS.get(usize::from(kind)).copied().unwrap_or(1)
}

/// The format plan of a BCn texture (`f`) encoded as ASTC; `is_srgb`: its views are.
pub fn as_astc(f: &PnFormatPlan, is_srgb: bool) -> PnFormatPlan {
    PnFormatPlan {
        vk: vk::ASTC_4X4_UNORM_BLOCK,
        view: if is_srgb {
            vk::ASTC_4X4_SRGB_BLOCK
        } else {
            vk::ASTC_4X4_UNORM_BLOCK
        },
        kind: 0,
        srgb: is_srgb.into(),
        bpb: 16,
        bw: 4,
        bh: 4,
        ..*f
    }
}

/// The usage a format with these features gives an image. `drawable`: not a block-compressed texture; `written`: the game
/// binds it as a shader image.
pub fn usage(feats: u32, drawable: bool, written: bool) -> u32 {
    let when = |on: bool, usage: u32| if on { usage } else { 0 };
    USAGE_TRANSFER
        | when(feats & FEAT_SAMPLED_IMAGE != 0, USAGE_SAMPLED)
        | when(
            feats & FEAT_COLOR_ATTACHMENT != 0 && drawable,
            USAGE_COLOR_ATTACHMENT,
        )
        | when(
            feats & FEAT_DEPTH_STENCIL_ATTACHMENT != 0,
            USAGE_DEPTH_STENCIL_ATTACHMENT,
        )
        | when(feats & FEAT_STORAGE_IMAGE != 0 && written, USAGE_STORAGE)
}

/// The usage of an image whose BCn blocks are encoded as ASTC; `by_shader`: the encoder writes the image itself.
pub fn astc_usage(by_shader: bool) -> u32 {
    let written = if by_shader { USAGE_STORAGE } else { 0 };
    USAGE_TRANSFER | USAGE_SAMPLED | written
}

/// The formats an image's views may take, as it keeps them and as `VkImageFormatListCreateInfo` takes them, the image's own
/// first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Views {
    pub formats: PnTexFormats,
    /// Zeros after the `n` there are: all of it keys framebuffers.
    pub list: [u32; PN_TEX_LISTED as usize],
    /// 0: no list, views in the image's own format only (or in any, `formats.any`).
    pub n: u32,
}

impl Views {
    /// Only an 8-bit, BCn or ASTC UNORM image as its sRGB twin, and the formats learned for it: a list keeps Adreno's
    /// compression on the image, where a bare `MUTABLE_FORMAT` does not. `any`: views of any format and no compression
    /// (`DM_VK_UBWC=0`). `fetched`: the format of the shader's class for a buffer texture, 0 = none; the translator declares
    /// a fetched texture float when it has no answer about its type, and KTGL takes the bits back as integers.
    pub fn new(f: &PnFormatPlan, any: bool, learned: &[i32], fetched: i32) -> Self {
        let plain = f.kind <= 2;
        let mut v = Views::default();
        if any {
            v.formats.any = plain.into();
        } else {
            v.formats.alt = twin(f) as u32;
        }
        let takes = |v: &mut Views, format: i32| {
            let n = v.formats.nx as usize;
            if let Some(to) = v.formats.x.get_mut(n) {
                *to = format as u32;
                v.formats.nx += 1;
            }
        };
        if plain {
            for format in learned {
                takes(&mut v, *format);
            }
        }
        if plain && !any && fetched != 0 && !v.formats.has(f.vk as u32, fetched as u32) {
            takes(&mut v, fetched);
        }
        if !any {
            v.n = v.formats.entries(f.vk as u32, &mut v.list) as u32;
        }
        v
    }

    /// Of an image encoded as ASTC; `by_shader`: written as blocks of four 32-bit words.
    pub fn astc(by_shader: bool) -> Self {
        let mut v = Views::default();
        v.formats.alt = vk::ASTC_4X4_SRGB_BLOCK as u32;
        let list = [
            vk::ASTC_4X4_UNORM_BLOCK,
            vk::ASTC_4X4_SRGB_BLOCK,
            vk::R32G32B32A32_UINT,
        ];
        v.n = if by_shader { 3 } else { 2 };
        for (to, format) in v.list.iter_mut().zip(list).take(v.n as usize) {
            *to = format as u32;
        }
        v
    }

    pub fn listed(&self) -> &[u32] {
        &self.list[..self.n as usize]
    }

    /// Whether a view has another texel layout than the image's own, not only the twin's: A2B10G10R10 with R32_UINT, a
    /// shader reading the raw bits. Turnip on a7xx keeps the compression whatever the view formats, and the R32_UINT view
    /// read compressed blocks (Xenoblade Chronicles: Definitive Edition's Colony 9 roads).
    pub fn has_raw(&self, own: i32) -> bool {
        self.listed().iter().any(|&f| {
            let f = f as i32;
            f != own && f != srgb_twin(own) && f != raw_unorm_twin(own) && srgb_twin(f) != own
        })
    }

    /// Whether shared-exponent views are among them ([`crate::format::needs_no_compression`]).
    pub fn has_rgb9e5(&self) -> bool {
        self.listed().contains(&(vk::E5B9G9R9_UFLOAT_PACK32 as u32))
    }
}

/// The sRGB twin of a UNORM format or the reverse, 0 = it has none.
fn twin(f: &PnFormatPlan) -> i32 {
    if f.kind != 0 {
        return 0;
    }
    [srgb_twin(f.vk), raw_unorm_twin(f.vk)]
        .into_iter()
        .find(|&t| t != f.vk)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::vk::*;

    #[test]
    fn a_buffer_is_rows_of_16384() {
        assert_eq!(buffer_rows(256, 4), Some((256, 1)));
        assert_eq!(buffer_rows(16384, 16), Some((16384, 1)));
        assert_eq!(buffer_rows(16385, 4), Some((16384, 2)));
        assert_eq!(buffer_rows(1_052_640, 16), Some((16384, 65)));
        assert_eq!(buffer_rows(0, 4), None);
        assert_eq!(buffer_rows(4, 0), None);
    }

    fn texture(target: i32, width: u32, height: u32, levels: u32) -> PnNvnTexDesc {
        PnNvnTexDesc {
            target,
            width,
            height,
            depth: 1,
            levels,
            ..Default::default()
        }
    }

    #[test]
    fn the_levels_left_out_make_it_smaller() {
        let d = texture(target::D2_ARRAY, 8192, 4096, 12);
        let size = Size::new(&d, 68, 3, None);
        assert_eq!((size.w, size.h, size.levels, size.base), (1024, 512, 9, 3));
        // a level the texture has not, and a volume: from the first
        assert_eq!(Size::new(&d, 68, 12, None).base, 0);
        assert_eq!(
            Size::new(&texture(target::D3, 64, 64, 4), 1, 2, None).base,
            0
        );
        // a 1D texture is one row
        assert_eq!(
            Size::new(&texture(target::D1_ARRAY, 64, 6, 1), 6, 0, None).h,
            1
        );
    }

    #[test]
    fn only_2x_is_made_single_sampled() {
        let mali = 0x1d; // 1x, 4x, 8x and 16x
        assert!(msaa_down(2, 1, mali) && msaa_down(2, 2, 0x7f));
        assert!(!msaa_down(2, 0, mali) && !msaa_down(2, 1, 0x7f));
        for samples in [0, 1, 4, 8] {
            assert!(!msaa_down(samples, 1, mali) && !msaa_down(samples, 2, mali));
        }
    }

    #[test]
    fn a_count_the_device_lacks_becomes_the_most_it_has() {
        let turnip = 0b111; // 1x, 2x and 4x
        assert_eq!(
            [1, 2, 4, 8, 16].map(|n| made_samples(n, turnip)),
            [1, 2, 4, 4, 4]
        );
        let mali = 0x1d; // 1x, 4x, 8x and 16x
        assert_eq!(
            [1, 2, 4, 8, 16].map(|n| made_samples(n, mali)),
            [1, 2, 4, 8, 16]
        );
        assert_eq!(made_samples(16, 0b1111), 8);
        assert_eq!(made_samples(8, 0b11), 2);
        for counts in [0, 1] {
            assert_eq!(made_samples(8, counts), 8, "nothing to make it with");
        }
    }

    fn plan(vk: i32) -> PnFormatPlan {
        PnFormatPlan {
            vk,
            view: vk,
            bpb: 4,
            bw: 1,
            bh: 1,
            ..Default::default()
        }
    }

    #[test]
    fn a_view_of_raw_bits_is_seen() {
        let own = plan(R8G8B8A8_UNORM);
        let twin = Views::new(&own, false, &[], 0);
        assert_eq!(twin.listed(), [R8G8B8A8_UNORM as u32, R8G8B8A8_SRGB as u32]);
        assert!(!twin.has_raw(own.vk));
        assert!(Views::new(&own, false, &[R32_UINT], 0).has_raw(own.vk));
        let any = Views::new(&own, true, &[R32_UINT], 0);
        assert!(any.listed().is_empty() && any.formats.any == 1);
    }

    #[test]
    fn a_list_is_never_longer_than_it_can_be() {
        let own = plan(R32G32B32A32_SFLOAT);
        let learned = [98, 99, 100, 101, 102, 103, 104, 105];
        let v = Views::new(&own, false, &learned, R32G32B32A32_UINT);
        assert_eq!(v.formats.nx as usize, learned.len());
        assert!(!v.listed().contains(&(R32G32B32A32_UINT as u32)));
    }
}
