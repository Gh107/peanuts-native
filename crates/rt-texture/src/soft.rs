// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Images that start at a finer texture level than 0 (`vka_img.base`): a sparse texture's unmapped levels (`vka_tex.c`
//! `sparse_base`) and soft textures (profile `tex_soft`; `DM_VK_TEX_SOFT` overrides).
//!
//! A soft texture is a large block-compressed texture the game loaded from its files, kept without its finest level. Its
//! image is that of level 1: half the size each way, one level less, sampled through the same normalized coordinates (the
//! level of detail is one lower, which is the level the image numbers from 0), so about three quarters of its bytes go.
//! Ported from plumber-racer-2 (MIT, copyright seedds: `nvn_mtl.m` tex_soft, tex_soft_level, soft_harden), where it made
//! Mario Kart World's race fit an iPhone 18 Pro.
//!
//! A texture the game copies from, or copies into at its finest level, goes whole for good ([`PnTexWhole`], keyed by its
//! storage): the game copies source textures into its terrain arrays, and with that copy skipped Mario Kart World's road
//! was purple.

use std::alloc::{Layout, alloc_zeroed, dealloc};

/// What decides whether a texture may be soft.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnTexSoftIn {
    pub w: u32,
    pub h: u32,
    pub levels: u32,
    pub samples: u32,
    /// The format's block width.
    pub block_w: u32,
    /// A packaged layout: content from the game's files.
    pub has_layout: bool,
    pub has_mem: bool,
    /// Target 2D or 2D array.
    pub is_2d: bool,
    /// In a sparse virtual pool: it follows the game's mappings.
    pub sparse_pool: bool,
    pub linear: bool,
}

/// The storage addresses of textures that go whole. All zero is the empty set; 0 is never a key.
#[repr(C)]
pub struct PnTexWhole {
    pub k: *mut u64,
    /// A power of two or 0. At least half the slots are empty, so a probe ends.
    pub cap: usize,
    pub n: usize,
}

/// The slot of `key`, or the empty one where it would go. `keys` is not empty and has an empty slot.
fn slot(keys: &[u64], key: u64) -> usize {
    let mask = keys.len() - 1;
    let mut i = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 17) as usize & mask;
    while keys[i] != 0 && keys[i] != key {
        i = (i + 1) & mask;
    }
    i
}

impl PnTexWhole {
    fn keys(&self) -> &[u64] {
        if self.cap == 0 {
            return &[];
        }
        // SAFETY: `k` holds `cap` keys.
        unsafe { std::slice::from_raw_parts(self.k, self.cap) }
    }

    fn has(&self, key: u64) -> bool {
        let keys = self.keys();
        key != 0 && !keys.is_empty() && keys[slot(keys, key)] == key
    }

    /// Doubles the table. false: no memory, it stays as it was.
    fn grow(&mut self) -> bool {
        let cap = if self.cap != 0 { self.cap * 2 } else { 256 };
        let Ok(layout) = Layout::array::<u64>(cap) else {
            return false;
        };
        // SAFETY: `cap` is not 0.
        let new = unsafe { alloc_zeroed(layout) }.cast::<u64>();
        if new.is_null() {
            return false;
        }
        // SAFETY: `cap` zeroed keys, just made.
        let to = unsafe { std::slice::from_raw_parts_mut(new, cap) };
        for &key in self.keys().iter().filter(|&&key| key != 0) {
            to[slot(to, key)] = key;
        }
        if let (true, Ok(layout)) = (self.cap != 0, Layout::array::<u64>(self.cap)) {
            // SAFETY: made here with this layout.
            unsafe { dealloc(self.k.cast(), layout) };
        }
        self.k = new;
        self.cap = cap;
        true
    }

    fn add(&mut self, key: u64) -> bool {
        if key == 0 || self.has(key) || ((self.n + 1) * 2 > self.cap && !self.grow()) {
            return false;
        }
        let i = slot(self.keys(), key);
        // SAFETY: `i` is below `cap`.
        unsafe { *self.k.add(i) = key };
        self.n += 1;
        true
    }
}

/// Whether a texture may be soft: a packaged layout, 2D or 2D array, single-sampled, not linear, not in a sparse virtual
/// pool, three levels or more, at least 512 texels on its long side and 256 on its short one, and a block-compressed format
/// (block width 2 or more).
///
/// # Safety
/// `t` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_soft_candidate(t: *const PnTexSoftIn) -> bool {
    // SAFETY: the caller's contract.
    let t = unsafe { &*t };
    t.has_layout
        && t.has_mem
        && t.is_2d
        && !t.sparse_pool
        && !t.linear
        && t.samples <= 1
        && t.levels >= 3
        && t.w.max(t.h) >= 512
        && t.w.min(t.h) >= 256
        && t.block_w >= 2
}

/// First mip to keep for a soft candidate. DM_VK_TEX_SOFT_LEVELS defaults to one.
/// Leave at least two levels in the image, even for a short chain.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_soft_levels(levels: u32, requested: u32) -> u32 {
    if levels < 3 {
        return 0;
    }
    requested.clamp(1, 3).min(levels - 2)
}

/// Texture level `*lv` as a level of an image that starts at texture level `base` and has `n` levels. false: the image does
/// not hold it (a soft texture's level 0, a sparse texture's unmapped levels).
///
/// # Safety
/// `lv` must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_image_level(base: u32, n: u32, lv: *mut u32) -> bool {
    // SAFETY: the caller's contract.
    let lv = unsafe { &mut *lv };
    if *lv < base {
        return false;
    }
    *lv -= base;
    *lv < n
}

/// A view's texture levels `[l0, l0 + nl)` as the image's. A view that starts at a left-out level starts at the image's
/// level 0 (the finest data there is), with the left-out levels cut off its count; at least one level is left.
///
/// # Safety
/// `l0` and `nl` must be valid and not the same.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_image_levels(base: u32, l0: *mut u32, nl: *mut u32) {
    // SAFETY: the caller's contract.
    let (l0, nl) = unsafe { (&mut *l0, &mut *nl) };
    if *l0 < base {
        *nl = nl.saturating_sub(base - *l0).max(1);
        *l0 = 0;
    } else {
        *l0 -= base;
    }
}

/// The bytes a soft texture leaves out: its level 0 in every layer (NVN storage bytes, which the image's size is close to).
/// `level1`: where level 1 starts in a layer.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_soft_saved(level1: u64, layers: u32) -> u64 {
    level1.wrapping_mul(u64::from(layers.max(1)))
}

/// Whether the texture whose storage starts at `key` goes whole.
///
/// # Safety
/// `s` must point to a [`PnTexWhole`] no other thread uses meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_whole_has(s: *const PnTexWhole, key: u64) -> bool {
    // SAFETY: the caller's contract.
    unsafe { &*s }.has(key)
}

/// Adds `key`. false: there already, 0, or no memory.
///
/// # Safety
/// As for [`pn_tex_whole_has`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_tex_whole_add(s: *mut PnTexWhole, key: u64) -> bool {
    // SAFETY: the caller's contract.
    unsafe { &mut *s }.add(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_levels_keep_two_mips() {
        for levels in 0..3 {
            assert_eq!(pn_tex_soft_levels(levels, 1), 0);
        }
        for (levels, expected) in [(3, 1), (4, 2), (5, 3), (u32::MAX, 3)] {
            assert_eq!(pn_tex_soft_levels(levels, u32::MAX), expected);
            assert_eq!(pn_tex_soft_levels(levels, 0), 1);
        }
        assert_eq!(pn_tex_soft_levels(12, 2), 2);
    }

    #[test]
    fn candidates() {
        // A packaged 2048x1024 BC7 texture with 12 levels.
        let bc = PnTexSoftIn {
            w: 2048,
            h: 1024,
            levels: 12,
            samples: 1,
            block_w: 4,
            has_layout: true,
            has_mem: true,
            is_2d: true,
            sparse_pool: false,
            linear: false,
        };
        let ok = |t: PnTexSoftIn| unsafe { pn_tex_soft_candidate(&t) };
        let size = |w, h| ok(PnTexSoftIn { w, h, ..bc });
        assert!(ok(bc));
        assert!(size(512, 256) && size(256, 512));
        assert!(!size(511, 511) && !size(4096, 255) && !size(255, 4096));
        assert!(ok(PnTexSoftIn { levels: 3, ..bc }));
        assert!(!ok(PnTexSoftIn { levels: 2, ..bc }), "one would be left");
        assert!(ok(PnTexSoftIn { samples: 0, ..bc }));
        assert!(!ok(PnTexSoftIn { samples: 4, ..bc }));
        assert!(!ok(PnTexSoftIn { block_w: 1, ..bc }), "uncompressed");
        #[rustfmt::skip]
        let not = [
            PnTexSoftIn { has_layout: false, ..bc },
            PnTexSoftIn { has_mem: false, ..bc },
            PnTexSoftIn { is_2d: false, ..bc },
            PnTexSoftIn { sparse_pool: true, ..bc },
            PnTexSoftIn { linear: true, ..bc },
        ];
        assert!(not.iter().all(|&t| !ok(t)));
    }

    #[test]
    fn texture_levels_as_the_images() {
        let level = |base, n, mut lv| unsafe { pn_tex_image_level(base, n, &mut lv).then_some(lv) };
        // A soft image starts at level 1 and has one level less.
        assert_eq!(level(1, 11, 0), None, "a copy of level 0 is skipped");
        assert_eq!(level(1, 11, 1), Some(0));
        assert_eq!(level(1, 11, 11), Some(10));
        assert_eq!(level(1, 11, 12), None, "past the chain");
        assert_eq!(level(0, 12, 0), Some(0), "a whole image");
        assert_eq!(level(4, 8, 3), None, "a sparse image from level 4");
    }

    #[test]
    fn view_levels_as_the_images() {
        let levels = |base, mut l0, mut nl| {
            unsafe { pn_tex_image_levels(base, &mut l0, &mut nl) };
            (l0, nl)
        };
        assert_eq!(levels(1, 0, 12), (0, 11), "the whole chain");
        assert_eq!(levels(1, 0, 1), (0, 1), "level 0 alone reads level 1");
        assert_eq!(levels(1, 2, 3), (1, 3));
        assert_eq!(levels(4, 0, 2), (0, 1), "one level is left");
        assert_eq!(levels(4, 3, 0), (0, 1));
        assert_eq!(levels(0, 5, 2), (5, 2), "a whole image: unchanged");
    }

    #[test]
    fn bytes_left_out() {
        assert_eq!(pn_tex_soft_saved(4 << 20, 1), 4 << 20);
        assert_eq!(pn_tex_soft_saved(1 << 20, 6), 6 << 20);
        assert_eq!(
            pn_tex_soft_saved(1 << 20, 0),
            1 << 20,
            "no layer count: one"
        );
    }

    #[test]
    fn whole_storage_is_kept_once() {
        let mut s = PnTexWhole {
            k: std::ptr::null_mut(),
            cap: 0,
            n: 0,
        };
        assert!(!s.has(0x1000));
        assert!(s.add(0x1000) && !s.add(0x1000) && s.has(0x1000));
        assert!(!s.add(0) && !s.has(0));
        let key = |k: u64| 0x4000_0000 + k * 0x1_0000;
        assert!((1..=5000).all(|k| s.add(key(k))));
        assert!((1..=5000).all(|k| s.has(key(k))) && s.has(0x1000));
        assert!(!s.has(key(5001)));
        assert_eq!((s.n, s.cap), (5001, 16_384));
    }
}
