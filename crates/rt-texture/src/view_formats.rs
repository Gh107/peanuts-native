// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! An image's format list (`vka_tex.c` `img_create`): the formats its views may take besides its own, as VkFormat values.
//!
//! The list is a property of the VkImage, so it is one record: an image remade in place (`img_storage_upgrade`, `img_own`,
//! `img_rebase`: the new VkImage swapped into the old `vka_img`) takes the new image's list whole with one assignment. A
//! record that kept the old image's list while the new one had more formats said "not listed" for a view the image could
//! take: Ocarina of Time's 960x540 RGBA8 target, bound as an r32ui shader image, was remade with R32_UINT in its list on
//! every bind and still read as unbound ("has no view of shape 0x81 (storage)").

use crate::astc_state::USAGE_STORAGE;
use crate::format::FEAT_STORAGE_IMAGE;
use crate::viewlearn::PN_TEX_VL_PER_IMAGE;

/// An image's format list. All zero: views in the image's own format only.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTexFormats {
    /// Not 0 (`DM_VK_UBWC=0`): `MUTABLE_FORMAT` without a list, views of any format.
    pub any: i32,
    /// The one other format its views may take (its sRGB twin), or 0.
    pub alt: u32,
    /// Further formats: ones textures over the same memory were seen to view it in ([`crate::viewlearn`]).
    pub x: [u32; PN_TEX_VL_PER_IMAGE as usize],
    pub nx: i32,
}

impl PnTexFormats {
    /// The further formats; a count outside the array is clamped.
    fn further(&self) -> &[u32] {
        &self.x[..self.nx.clamp(0, PN_TEX_VL_PER_IMAGE as i32) as usize]
    }

    /// Whether an image of format `own` takes views in `v`.
    pub fn has(&self, own: u32, v: u32) -> bool {
        v != 0 && (v == own || v == self.alt || self.any != 0 || self.further().contains(&v))
    }

    fn entries(&self, own: u32, out: &mut [u32; 2 + PN_TEX_VL_PER_IMAGE as usize]) -> i32 {
        if self.alt == 0 && self.nx == 0 {
            return 0;
        }
        let alt = (self.alt != 0).then_some(self.alt);
        let all = [own].into_iter().chain(alt);
        let mut n = 0;
        for (to, f) in out
            .iter_mut()
            .zip(all.chain(self.further().iter().copied()))
        {
            *to = f;
            n += 1;
        }
        n
    }
}

/// Whether an image of format `own` with the list `l` takes views in `v`.
///
/// # Safety
/// `l` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_formats_has(l: *const PnTexFormats, own: u32, v: u32) -> bool {
    // SAFETY: the caller's contract.
    unsafe { &*l }.has(own, v)
}

/// The `VkImageFormatListCreateInfo` entries (`own` first, no 0 entry): how many of `out` were written. 0: the image needs
/// no list (views in its own format only).
///
/// # Safety
/// `l` must be valid and `out` hold `2 + PN_TEX_VL_PER_IMAGE` entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_formats_entries(
    l: *const PnTexFormats,
    own: u32,
    out: *mut u32,
) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { (*l).entries(own, &mut *out.cast()) }
}

/// The usage a view of the image takes (`vka_view`: `VkImageViewUsageCreateInfo` when it is less than the image's): the
/// image's without storage when the view's format has no storage feature (an sRGB twin; RGB9E5 or R11G11B10 itself on an
/// image whose storage use comes through a listed R32_UINT, `EXTENDED_USAGE`), and with it otherwise, whatever the view's
/// format.
///
/// Storage was left out of every view in another format than the image's own (when the only other format was the sRGB
/// twin), so the R32_UINT views Ocarina of Time binds as shader images over RGB9E5, R11G11B10 and RGBA8 targets had no
/// storage use: the compute pass that packs the scene into RGB9E5 (a335c1db6270c355) wrote nothing on Adreno and the
/// upscaler network sampled R11G11B10 bits as RGB9E5 (false colours).
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_view_usage(img_usage: u32, view_feats: u32) -> u32 {
    if view_feats & FEAT_STORAGE_IMAGE != 0 {
        img_usage
    } else {
        img_usage & !USAGE_STORAGE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RGBA8: u32 = 37;
    const RGBA8_SRGB: u32 = 43;
    const A2B10G10R10: u32 = 64;
    const R16G16_SFLOAT: u32 = 83;
    const R32_UINT: u32 = 98;
    const R32_SFLOAT: u32 = 100;
    const B10G11R11: u32 = 122;
    const E5B9G9R9: u32 = 123;

    fn list(alt: u32, further: &[u32]) -> PnTexFormats {
        let mut l = PnTexFormats {
            alt,
            nx: further.len() as i32,
            ..Default::default()
        };
        l.x[..further.len()].copy_from_slice(further);
        l
    }

    fn entries(l: &PnTexFormats, own: u32) -> Vec<u32> {
        let mut out = [0; 10];
        let n = unsafe { pn_tex_formats_entries(l, own, out.as_mut_ptr()) };
        assert!(out[n as usize..].iter().all(|&f| f == 0));
        out[..n as usize].to_vec()
    }

    #[test]
    fn without_a_list_only_the_own_format() {
        let none = PnTexFormats::default();
        assert!(none.has(RGBA8, RGBA8) && !none.has(RGBA8, R32_UINT) && !none.has(RGBA8, 0));
        assert!(entries(&none, RGBA8).is_empty());
    }

    #[test]
    fn any_takes_every_format_without_a_list() {
        let any = PnTexFormats {
            any: 1,
            ..Default::default()
        };
        assert!(any.has(RGBA8, R32_UINT) && !any.has(RGBA8, 0));
        assert!(entries(&any, RGBA8).is_empty());
    }

    #[test]
    fn entries_are_own_twin_and_learned() {
        let rt = list(RGBA8_SRGB, &[B10G11R11]);
        assert_eq!(entries(&rt, RGBA8), [RGBA8, RGBA8_SRGB, B10G11R11]);
        assert!(rt.has(RGBA8, RGBA8_SRGB) && rt.has(RGBA8, B10G11R11) && !rt.has(RGBA8, R32_UINT));
        assert_eq!(entries(&list(RGBA8_SRGB, &[]), RGBA8), [RGBA8, RGBA8_SRGB]);
        // No twin: no 0 entry.
        let r11 = list(0, &[E5B9G9R9, R32_UINT, R32_SFLOAT]);
        let want = [B10G11R11, E5B9G9R9, R32_UINT, R32_SFLOAT];
        assert_eq!(entries(&r11, B10G11R11), want);
    }

    #[test]
    fn a_remade_image_takes_the_new_list_whole() {
        // Remade with image intent: the new image's list has the learned shader-image format, so a view in R32_UINT is
        // listed after the remake and the next bind does not remake it again.
        let mut im = list(RGBA8_SRGB, &[B10G11R11]);
        assert!(!im.has(RGBA8, R32_UINT));
        im = list(RGBA8_SRGB, &[B10G11R11, R32_UINT]);
        assert!(
            [R32_UINT, B10G11R11, RGBA8_SRGB]
                .iter()
                .all(|&f| im.has(RGBA8, f))
        );
        assert_eq!(
            entries(&im, RGBA8),
            [RGBA8, RGBA8_SRGB, B10G11R11, R32_UINT]
        );
    }

    #[test]
    fn a_count_outside_the_array_is_clamped() {
        let mut bad = list(0, &[1, 2, 3, 4]);
        bad.nx = 13;
        assert_eq!(entries(&bad, 5), [5, 1, 2, 3, 4, 0, 0, 0, 0]);
        assert!(!bad.has(5, 6));
        bad.nx = -1;
        assert_eq!(entries(&bad, 5), [5]);
        assert!(!bad.has(5, 1));
    }

    #[test]
    fn a_fifth_learned_format_is_listed() {
        // EA SPORTS FC 27's RGBA8 target (`PN_TEX_VL_PER_IMAGE`).
        let learned = [R32_UINT, R32_SFLOAT, B10G11R11, R16G16_SFLOAT, A2B10G10R10];
        let fc = list(RGBA8_SRGB, &learned);
        assert!(fc.has(RGBA8, A2B10G10R10));
        assert_eq!(entries(&fc, RGBA8)[2..], learned);
        let full = list(1, &[2, 3, 4, 5, 6, 7, 8, 9]);
        assert_eq!(entries(&full, 10), [10, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
    }

    #[test]
    fn a_view_keeps_storage_when_its_format_has_it() {
        const XFER_SAMPLED_COLOR: u32 = 0x3 | 0x4 | 0x10;
        const F_SAMPLED: u32 = 0x1;
        const F_COLOR: u32 = 0x80;
        let u = XFER_SAMPLED_COLOR | USAGE_STORAGE;
        // An R32_UINT view of an RGB9E5 image, RGB9E5's own view, an sRGB twin's, and an image without storage.
        let word = F_SAMPLED | FEAT_STORAGE_IMAGE | F_COLOR;
        assert_eq!(pn_tex_view_usage(u, word), u);
        assert_eq!(pn_tex_view_usage(u, F_SAMPLED), XFER_SAMPLED_COLOR);
        assert_eq!(
            pn_tex_view_usage(u, F_SAMPLED | F_COLOR),
            XFER_SAMPLED_COLOR
        );
        assert_eq!(pn_tex_view_usage(0x7, FEAT_STORAGE_IMAGE), 0x7);
    }
}
