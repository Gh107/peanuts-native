// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/gfx/vk_android/vka_capture.c.
//! The images of the textures a frame can reach, as the GPU has them. An image that follows its storage is made again from the
//! pool's bytes at replay, and its texture is marked as one the CPU writes; every other one is read back, a video frame too:
//! the pool's bytes at the capture are not what the GPU sampled.

use super::objects::TextureOf;
use super::{Capture, Plain, plain};
use rt_ir::objects::PnNvnTexture;
use rt_texture::format::vk;
use rt_texture::image::PnTexImg;
use std::collections::HashMap;
use std::ffi::CStr;

/// The live images looked at.
const LIVE: usize = 16384;
/// `NVN_TEXTURE_TARGET_3D`.
const TARGET_3D: i32 = 2;
/// The file's `CAP_TK_CPU`.
const CPU_WRITTEN: u32 = 2;

/// A subresource of an image as a capture stores it, rows packed.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PnVkbCapSub {
    pub level: u32,
    pub slice: u32,
    pub w: u32,
    pub h: u32,
    pub d: u32,
    /// 0 colour or depth, 1 stencil.
    pub plane: u32,
    /// Bytes per row, per slice and in all.
    pub row: u64,
    pub img: u64,
    pub bytes: u64,
}

/// A plane of an image.
struct Block {
    /// Per block, 0 = not known.
    bytes: u32,
    width: u32,
    height: u32,
    /// `VkImageAspectFlags`.
    aspect: u32,
}

/// `cap_tpix` and `cap_tknd` in the file.
#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::diag) struct ContentsHead {
    pub texture: PnNvnTexture,
    pub format: u32,
    pub target: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub levels: u32,
    pub layers: u32,
    pub samples: u32,
    pub subs: u32,
    /// 1 = the GPU wrote it.
    pub gpu: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::diag) struct KindRow {
    pub texture: PnNvnTexture,
    pub kind: u32,
    pub pad: u32,
}

// SAFETY: no gap between the fields.
unsafe impl Plain for PnVkbCapSub {}
// SAFETY: as above.
unsafe impl Plain for ContentsHead {}
// SAFETY: as above.
unsafe impl Plain for KindRow {}

#[derive(Clone, Copy, PartialEq)]
enum Seen {
    /// It had no image, and no record named it.
    NoImage,
    Done,
}

#[derive(Default)]
pub(super) struct Images {
    /// The textures looked at, by serial.
    seen: HashMap<u64, Seen>,
    /// The images read back, each with its upload count then.
    read: HashMap<*mut PnTexImg, u16>,
}

fn block(im: &PnTexImg, plane: u32) -> Block {
    const COLOR: u32 = 1;
    const DEPTH: u32 = 2;
    const STENCIL: u32 = 4;
    let f = &im.f;
    let (aspect, bytes) = match (f.kind, plane) {
        (3, 0) => (DEPTH, if f.vk == vk::D16_UNORM { 2 } else { 4 }),
        (4, 0) => (STENCIL, 1),
        // the depth of D24S8 and D32S8 copies as 4 bytes a texel
        (5, 0) => (DEPTH, 4),
        (5, _) => (STENCIL, 1),
        (3 | 4, _) => (0, 0),
        (_, 0) => (COLOR, f.bpb),
        _ => (COLOR, 0),
    };
    let colour = aspect == COLOR;
    let side = |n: u8| if colour { n.max(1).into() } else { 1 };
    Block {
        bytes: bytes.into(),
        width: side(f.bw),
        height: side(f.bh),
        aspect,
    }
}

/// Its subresources, planes first, then levels, then layers; none for an image that cannot be read back: a multisampled one,
/// or a format without a known block.
fn subresources(im: &PnTexImg) -> Vec<PnVkbCapSub> {
    if im.game_samples() > 1 || im.img.is_null() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for plane in 0..if im.f.kind == 5 { 2 } else { 1 } {
        let b = block(im, plane);
        if b.bytes == 0 {
            return Vec::new();
        }
        for level in 0..im.levels.max(1) {
            let size = |n: u32| n.checked_shr(level).unwrap_or(0).max(1);
            let (w, h) = (size(im.w), size(im.h));
            let d = if im.d.target == TARGET_3D {
                size(im.depth)
            } else {
                1
            };
            let row = u64::from(w.div_ceil(b.width)) * u64::from(b.bytes);
            let img = row * u64::from(h.div_ceil(b.height));
            let bytes = img * u64::from(d);
            out.extend((0..im.layers.max(1)).map(|slice| PnVkbCapSub {
                level,
                slice,
                w,
                h,
                d,
                plane,
                row,
                img,
                bytes,
            }));
        }
    }
    out
}

/// It is made again from the pool's bytes.
fn follows_storage(im: &PnTexImg) -> bool {
    im.track != 0 && im.gpu_owned == 0 && im.is_video == 0
}

impl Capture {
    /// The image of a texture the frame can reach; `recorded`: a record names it, else it is only registered. A texture without
    /// an image that would share a live one's at its first use takes that image's content. Read once per capture: what the CPU
    /// writes between two submissions is in [`Self::read_uploaded_again`].
    pub(super) fn read_texture(&mut self, t: &PnNvnTexture, recorded: bool) {
        if self.images_done || t.serial == 0 || t.magic != PnNvnTexture::MAGIC {
            return;
        }
        let seen = self.images.seen.get(&t.serial).copied();
        if seen == Some(Seen::Done) || (seen.is_some() && !recorded) {
            return;
        }
        // SAFETY: a query; the image is held until its release.
        let mut im = unsafe { (self.h.image)(t.serial) };
        let mut shared = false;
        if im.is_null() && recorded {
            // SAFETY: as above.
            im = unsafe { (self.h.shared)(t) };
            shared = !im.is_null();
        }
        let now = if im.is_null() && !recorded {
            Seen::NoImage
        } else {
            Seen::Done
        };
        self.images.seen.insert(t.serial, now);
        // SAFETY: held.
        let state = unsafe { im.as_ref() }.map(|im| (follows_storage(im), im.inited != 0));
        let follows = state.is_some_and(|(follows, _)| follows);
        // SAFETY: a query.
        let early = || unsafe { (self.h.cpu_written)(t.serial) != 0 };
        if seen.is_none() && ((follows && !shared) || early()) {
            let mut row = KindRow {
                texture: *t,
                kind: CPU_WRITTEN,
                pad: 0,
            };
            self.encode_texture(&mut row.texture, TextureOf::Kind);
            self.objects.kind_rows.extend_from_slice(plain(&[row]));
        }
        if let Some((follows, inited)) = state {
            if inited && !follows {
                self.read_image(t, im);
            }
            // SAFETY: held since the query.
            unsafe { (self.h.release)(im) };
        }
    }

    /// The images already read back whose storage was uploaded into them again since.
    pub(super) fn read_uploaded_again(&mut self) {
        let mut live = vec![std::ptr::null_mut(); LIVE];
        // SAFETY: room for as many as it says.
        let n = unsafe { (self.h.live)(live.as_mut_ptr(), LIVE as i32) };
        for im in live.into_iter().take(n.max(0) as usize) {
            // SAFETY: held until its release.
            let i = unsafe { &*im };
            let again = self
                .images
                .read
                .get(&im)
                .is_some_and(|gen_| *gen_ != i.cap_gen);
            if again && i.inited != 0 && !follows_storage(i) {
                let t = PnNvnTexture {
                    magic: PnNvnTexture::MAGIC,
                    d: i.d,
                    has_layout: 0,
                    modes: 0,
                    swz: 0,
                    L: i.L,
                    mem: i.mem.cast_mut(),
                    pool: i.pool.cast_mut().cast(),
                    off: 0,
                    layout: [0; 8],
                    serial: i.serial,
                };
                self.read_image(&t, im);
            }
            // SAFETY: held by `live`.
            unsafe { (self.h.release)(im) };
        }
    }

    /// The whole content of an image, unless the file has it as it is now.
    fn read_image(&mut self, t: &PnNvnTexture, image: *mut PnTexImg) {
        // SAFETY: the caller holds it.
        let im = unsafe { &*image };
        if self.images.read.insert(image, im.cap_gen) == Some(im.cap_gen) {
            return;
        }
        let subs = subresources(im);
        if subs.is_empty() {
            self.counts.images_skipped += 1;
            if self.counts.images_skipped <= 8 {
                self.red(&format!(
                    "texture ser={} {}x{} VkFormat {} samples {}: content not captured ({})",
                    t.serial,
                    im.w,
                    im.h,
                    im.f.vk,
                    im.samples,
                    match im.samples {
                        ..=1 => "a format the capture cannot read back",
                        _ => "multisampled",
                    }
                ));
            }
            return;
        }
        let mut head = ContentsHead {
            texture: *t,
            format: im.f.vk as u32,
            target: im.d.target as u32,
            width: im.w,
            height: im.h,
            depth: im.depth,
            levels: im.levels,
            layers: im.layers,
            samples: im.samples,
            subs: subs.len() as u32,
            gpu: u32::from(im.gpu_owned != 0),
        };
        let total: u64 = subs.iter().map(|s| s.bytes).sum();
        let mut pixels = vec![0; total as usize];
        // SAFETY: the image is held, and `pixels` has room for its subresources.
        let wrong = unsafe { (self.h.read)(image, subs.as_ptr(), head.subs, pixels.as_mut_ptr()) };
        if !wrong.is_null() {
            // SAFETY: a text of the host's.
            let why = unsafe { CStr::from_ptr(wrong) }.to_string_lossy();
            self.fail(&why);
            return;
        }
        self.encode_texture(&mut head.texture, TextureOf::Contents);
        let head = [head];
        let parts = [plain(&head), plain(&subs), &pixels];
        let n: usize = parts.iter().map(|p| p.len()).sum();
        // SAFETY: the chunk's bytes, as many as it is said to have.
        unsafe {
            (self.h.begin)(u32::from_le_bytes(*b"TPIX"), self.submit, n as u64);
            for p in parts {
                (self.h.bytes)(p.as_ptr().cast(), p.len());
            }
        }
        self.counts.image_bytes += total;
        self.counts.images += 1;
    }
}

/// An image's subresources as a capture stores them, at most `room` of them into `out`. Returns how many there are, 0 = it
/// cannot be read back; `total` gets their bytes.
///
/// # Safety
///
/// `image` is null or an image, `out` has `room` entries, `total` is null or writable.
pub unsafe fn pn_vkb_cap_subs(
    image: *const PnTexImg,
    out: *mut PnVkbCapSub,
    room: u32,
    total: *mut u64,
) -> u32 {
    // SAFETY: as documented.
    let subs = unsafe { image.as_ref() }.map_or(Vec::new(), subresources);
    if !out.is_null() {
        // SAFETY: as documented.
        unsafe { out.copy_from_nonoverlapping(subs.as_ptr(), subs.len().min(room as usize)) };
    }
    // SAFETY: as documented.
    if let Some(total) = unsafe { total.as_mut() } {
        *total = subs.iter().map(|s| s.bytes).sum();
    }
    subs.len() as u32
}

/// A plane's `VkImageAspectFlags`, for copies between the image and a buffer.
///
/// # Safety
///
/// `image` is an image.
pub unsafe fn pn_vkb_cap_aspect(image: *const PnTexImg, plane: u32) -> u32 {
    // SAFETY: as documented.
    block(unsafe { &*image }, plane).aspect
}

/// Bytes of staging storage for the first count image copies. Each subresource
/// is padded separately to 16 bytes, unlike the packed payload on disk.
///
/// # Safety
/// A non-null subs must point to count readable subresource records.
pub unsafe fn pn_vkb_cap_staging_bytes(subs: *const PnVkbCapSub, count: u32) -> u64 {
    if count == 0 || subs.is_null() {
        return 0;
    }
    // SAFETY: the caller supplies the array built by pn_vkb_cap_subs.
    let copies = unsafe { std::slice::from_raw_parts(subs, count as usize) };
    copies.iter().fold(0u64, |offset, sub| {
        offset.wrapping_add(sub.bytes.wrapping_add(15) & !15)
    })
}

#[test]
fn capture_staging_pads_each_subresource() {
    let subs = [1, 16, 17, 0, 1u64 << 32].map(|bytes| PnVkbCapSub {
        bytes,
        ..Default::default()
    });
    for (n, want) in [0, 16, 32, 64, 64, (1u64 << 32) + 64]
        .into_iter()
        .enumerate()
    {
        // SAFETY: every prefix fits within the five records.
        assert_eq!(
            unsafe { pn_vkb_cap_staging_bytes(subs.as_ptr(), n as u32) },
            want
        );
    }
    // SAFETY: an empty table needs no storage.
    assert_eq!(unsafe { pn_vkb_cap_staging_bytes(std::ptr::null(), 0) }, 0);
}
