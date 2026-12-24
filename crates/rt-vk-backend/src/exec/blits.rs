// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Copies from a texture to a texture: `CopyTextureToTexture`, and `Downsample`, which is recorded as one.
//!
//! A copy goes by the formats of the two textures the game names, not by their images'. A texture may be a view of an image
//! of another format; judged by the images, a copy between two R11G11B10 textures, one of them in the memory of an R32 float
//! image, was one that converts, and Super Mario Odyssey's water and crystal drew flat bright green (issue #21).

use super::clears::{
    PN_VKB_CLEAR_UNSCALED, format as view_format_of, image_level, level_size, record_view,
};
use super::copies::{
    Copying, PN_VKB_COPY_FROM, PN_VKB_COPY_INTO, PN_VKB_UNSCALE_KIND, PN_VKB_UNSCALE_RESOLVE,
    TEXELS, game_samples, some,
};
use super::vk::*;
use crate::facts::PnVkbRect;
use crate::texture::vk::{ImageBlit, ImageCopy, Layers};
use crate::texture::{conversion_image, pn_vkb_tex_image_features};
use rt_ir::PCopyT2t;
use rt_ir::objects::{PnNvnTexture, PnNvnTextureView};
use rt_rendergraph::pn_rg_refusal_count;
use rt_rendergraph::t2t_path::*;
use rt_texture::bcn::is_bcn_nvn_format;
use rt_texture::format::PnFormatPlan;
use rt_texture::image::PnTexImg;
use rt_texture::layout::pn_tex_block;
use rt_texture::res_scale::pn_tex_rs_region;
use std::ffi::{CStr, c_int};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

const HERE: &CStr = c"blits.rs";
/// `DM_COPY_RESOLVE`: the copy is a `Downsample`; and `NVNcopyFlags`.
const RESOLVE: i32 = 0x4000_0000;
const LINEAR: i32 = 1;
const MIRROR_X: i32 = 4;
const MIRROR_Y: i32 = 8;
const MIRROR: i32 = MIRROR_X | MIRROR_Y | 0x10;
/// `VkFormatFeatureFlagBits`.
const BLIT_DST: u32 = 0x800;
const FILTER_LINEAR: u32 = 0x1000;

/// A copy brought an image of another scale to the target's by converting it, for the statistics (`DM_RES_SCALE`).
pub const PN_VKB_COPY_RESCALED: u32 = 8;

/// Images copies are converted through, at most: then a copy is made without the conversion.
const CONVERSIONS: usize = 8;

/// Each serves every copy it is large enough for, as the replay orders each transfer after the one before.
#[derive(Debug)]
struct Conversion {
    image: u64,
    format: i32,
    width: u32,
    height: u32,
}

static KEPT: Mutex<Vec<Conversion>> = Mutex::new(Vec::new());

/// `VkImageSubresourceLayers`, as the callbacks take it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbLayers {
    pub aspect: u32,
    pub level: u32,
    pub layer: u32,
    pub layers: u32,
}

impl From<PnVkbLayers> for Layers {
    fn from(l: PnVkbLayers) -> Self {
        Self {
            aspect: l.aspect,
            level: l.level,
            layer: l.layer,
            layers: l.layers,
        }
    }
}

/// The one level and layer of a conversion's image.
const PLAIN: PnVkbLayers = PnVkbLayers {
    aspect: ASPECT_COLOR,
    level: 0,
    layer: 0,
    layers: 1,
};

/// `NVNcopyRegion`.
type Box3 = [i32; 6];

/// One texture of a copy.
struct Side<'a> {
    t: &'a PnNvnTexture,
    image: *mut PnTexImg,
    /// The texture's format, which the copy goes by, and whether the image has another.
    f: PnFormatPlan,
    other: bool,
}

impl Side<'_> {
    fn im(&self) -> &PnTexImg {
        // SAFETY: a live image.
        unsafe { &*self.image }
    }

    fn vk(&self) -> u64 {
        self.im().img as u64
    }

    /// The format a conversion's image has for this side: an sRGB texture's own, not the twin its image holds.
    fn converted(&self) -> i32 {
        if self.f.srgb != 0 {
            self.f.view
        } else {
            self.f.vk
        }
    }

    /// The bytes of a block, where the image holds the texels the CPU decoded from the texture's blocks.
    fn decoded(&self) -> Option<u8> {
        let nvn = self.t.d.format;
        let decoded = is_bcn_nvn_format(nvn) && self.im().f.bw == 1;
        // SAFETY: the format alone is asked for.
        decoded
            .then(|| unsafe { pn_tex_block(nvn, std::ptr::null_mut(), std::ptr::null_mut()) } as u8)
    }
}

/// Block formats that decode alike: an sRGB one as its UNORM twin, BC1 RGB as BC1 RGBA (they differ in the punch-through
/// texels alone, and the copied texels keep the source's alpha there).
fn decode_class(nvn: i32) -> i32 {
    match nvn {
        0x45..=0x48 => decode_class(nvn - 4),
        0x4e => 0x4d,
        0x41 => 0x42,
        f => f,
    }
}

fn is_color(f: &PnFormatPlan) -> bool {
    f.kind < 3
}

/// A rectangle's corners, those the copy mirrors swapped.
#[derive(Clone, Copy)]
struct Corners {
    x: [i32; 2],
    y: [i32; 2],
}

impl Corners {
    fn of(r: &Box3, flags: i32) -> Self {
        let side = |from: i32, size: i32, mirrored: bool| {
            let to = from.wrapping_add(size);
            if mirrored { [to, from] } else { [from, to] }
        };
        Self {
            x: side(r[0], r[3], flags & MIRROR_X != 0),
            y: side(r[1], r[4], flags & MIRROR_Y != 0),
        }
    }

    /// Moved so that the rectangle begins at the image's origin.
    fn at_origin(self, r: &Box3) -> Self {
        Self {
            x: self.x.map(|x| x.wrapping_sub(r[0])),
            y: self.y.map(|y| y.wrapping_sub(r[1])),
        }
    }

    fn boxed(self) -> [[i32; 3]; 2] {
        [[self.x[0], self.y[0], 0], [self.x[1], self.y[1], 1]]
    }
}

fn rect(r: &Box3) -> PnVkbRect {
    PnVkbRect {
        x: r[0],
        y: r[1],
        width: r[3] as u32,
        height: r[4] as u32,
    }
}

/// Both texture's formats, as the log lines name them.
fn names(c: &(Side<'_>, Side<'_>)) -> String {
    format!("{:#x} → {:#x}", c.0.t.d.format, c.1.t.d.format)
}

macro_rules! refuse {
    ($x:expr, $($text:tt)*) => {{
        static SAID: AtomicI32 = AtomicI32::new(0);
        $x.h.red_once(&SAID, || format!($($text)*));
        return None;
    }};
}

macro_rules! once {
    ($x:expr, $($text:tt)*) => {{
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            $x.h.log(format!($($text)*));
        }
    }};
}

// The callbacks take what they are given here: live images, the command buffer being recorded.
impl Copying<'_> {
    fn copy_image(&self, from: u64, to: u64, r: &ImageCopy) {
        let f = &self.d.fns;
        // SAFETY: live images, outside a pass.
        unsafe { call!(f.copy_image(self.cmd(), from, LAYOUT_GENERAL, to, LAYOUT_GENERAL, 1, r)) }
    }

    fn blit(&self, from: u64, to: u64, r: &ImageBlit, linear: bool) {
        let f = &self.d.fns;
        // SAFETY: as above.
        unsafe {
            call!(f.blit_image(
                self.cmd(),
                from,
                LAYOUT_GENERAL,
                to,
                LAYOUT_GENERAL,
                1,
                r,
                linear.into()
            ));
        }
    }

    /// An image of `format` and at least that size to convert a copy through, other than `not`, 0 = there is none.
    fn conversion(&self, format: i32, (width, height): (u32, u32), not: u64) -> u64 {
        let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
        let fits = |c: &&Conversion| {
            c.format == format && c.width >= width && c.height >= height && c.image != not
        };
        if let Some(c) = kept.iter().find(fits) {
            return c.image;
        }
        if kept.len() == CONVERSIONS {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!("converting texture copy: no scratch image left for Vulkan format {format} ({width}x{height}): copied without the conversion")
            });
            return 0;
        }
        let made = conversion_image(format, (width, height), |r| {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!("converting texture copy: scratch image of Vulkan format {format} {width}x{height} not made ({r}): copied without the conversion")
            });
        });
        let Some((image, bytes)) = made else {
            return 0;
        };
        // SAFETY: a new image, outside a pass.
        unsafe { (self.p.lay_out)(self.cmd(), image) };
        kept.push(Conversion {
            image,
            format,
            width,
            height,
        });
        self.h.log(format!(
            "converting texture copy: scratch image of Vulkan format {format} {width}x{height} ({:.1} MiB)",
            bytes as f64 / 1_048_576.0
        ));
        image
    }

    fn side<'t>(&self, t: &'t PnNvnTexture, image: *mut PnTexImg) -> Side<'t> {
        // SAFETY: a live image.
        let im = unsafe { &*image };
        // a view of the image's memory in another format of the same blocks
        let own = (t.d.format != im.d.format)
            .then(|| view_format_of(t.d.format))
            .flatten()
            .filter(|f| (f.bpb, f.bw, f.bh) == (im.f.bpb, im.f.bw, im.f.bh));
        let f = own.unwrap_or(im.f);
        Side {
            t,
            image,
            other: f.vk != im.f.vk,
            f,
        }
    }

    /// Both images, plain ones where the copy cannot go between ASTC images as it is.
    fn sides<'t>(
        &self,
        c: &PCopyT2t,
        (src, dst): (&'t PnNvnTexture, &'t PnNvnTexture),
    ) -> Option<(Side<'t>, Side<'t>)> {
        let images = || {
            (
                self.image(src, PN_VKB_COPY_FROM),
                self.image(dst, PN_VKB_COPY_INTO),
            )
        };
        let (mut from, mut to) = images();
        // SAFETY: null or live images.
        let (s, d) = unsafe { (from.as_ref()?, to.as_ref()?) };
        if s.astc_transcode != 0 || d.astc_transcode != 0 {
            let [sx, sy, _, sw, sh, _] = c.sr;
            let [dx, dy, _, dw, dh, _] = c.dr;
            let check = PnRgT2tAstcCheck {
                sx,
                sy,
                sw,
                sh,
                dx,
                dy,
                dw,
                dh,
                flags: c.flags as u32,
                non_plain_mask: (RESOLVE | MIRROR) as u32,
                s_samples: s.samples,
                d_samples: d.samples,
                s_astc: s.astc_transcode,
                d_astc: d.astc_transcode,
                s_srgb: s.f.srgb,
                d_srgb: d.f.srgb,
                s_vk: s.f.vk as u32,
                d_vk: d.f.vk as u32,
                view_mismatch: src.d.format != s.d.format || dst.d.format != d.d.format,
            };
            // SAFETY: a complete check; the reason is a static text.
            let why = unsafe { pn_rg_t2t_astc_demote_why(&check) };
            if !why.is_null() {
                // SAFETY: live images, outside a pass.
                let plain = |image, astc| {
                    astc == 0 || unsafe { (self.p.make_plain)(image, self.cmd(), why) } != 0
                };
                let (s_astc, d_astc) = (s.astc_transcode, d.astc_transcode);
                if !plain(from, s_astc) || (to != from && !plain(to, d_astc)) {
                    refuse!(
                        self,
                        "astc transcode: copy_t2t {:#x} -> {:#x} demote failed ({}): skipped",
                        src.d.format,
                        dst.d.format,
                        // SAFETY: as above.
                        unsafe { CStr::from_ptr(why) }.to_string_lossy()
                    );
                }
                (from, to) = images();
                // SAFETY: null or live images.
                let (s, d) = unsafe { (from.as_ref()?, to.as_ref()?) };
                if [s, d]
                    .iter()
                    .any(|i| i.astc_transcode != 0 || i.inited == 0)
                {
                    refuse!(
                        self,
                        "astc transcode: copy_t2t {:#x} -> {:#x} still transcoded or uninitialized after demote: skipped",
                        src.d.format,
                        dst.d.format
                    );
                }
            }
        }
        // SAFETY: a live image.
        unsafe { (self.c.own)(to, self.cmd()) };
        Some((self.side(src, from), self.side(dst, to)))
    }

    /// The rectangles in the pixels of images that may be scaled, and whether the copy is filtered for it; Err leaves the
    /// copy out. Two rectangles of one size stay a plain copy between two scaled images; an image without the scale takes it
    /// where it can, else the copy converts (float colour), else the scaled one is made 1x.
    fn rescaled(
        &self,
        c: &PCopyT2t,
        (s, d): &(Side<'_>, Side<'_>),
        did: &mut u32,
    ) -> Option<(Box3, Box3, i32)> {
        let (mut sr, mut dr, mut flags) = (c.sr, c.dr, c.flags);
        if !self.t.scaled || (s.im().rsc == 0 && d.im().rsc == 0) {
            return Some((sr, dr, flags));
        }
        let mut same = sr[3] == dr[3] && sr[4] == dr[4];
        if s.im().rsc != d.im().rsc {
            let resolve = flags & RESOLVE != 0 && game_samples(s.im()) > 1 && d.im().samples == 1;
            let (plain, scaled) = if s.im().rsc != 0 { (d, s) } else { (s, d) };
            // SAFETY: a live image, outside a pass.
            if resolve || unsafe { (self.p.scale)(plain.image, self.cmd()) } <= 0 {
                let converts = |x: &Side<'_>| {
                    let i = x.im();
                    i.aspect == ASPECT_COLOR
                        && i.f.kind == 0
                        && i.f.bw == 1
                        && i.samples == 1
                        && i.depth <= 1
                };
                let why = if resolve {
                    PN_VKB_UNSCALE_RESOLVE
                } else {
                    PN_VKB_UNSCALE_KIND
                };
                if !resolve && converts(s) && converts(d) {
                    // (a change of scale is filtered, whatever the game asked of its same-size copy)
                    (same, flags) = (false, flags | LINEAR);
                    *did |= PN_VKB_COPY_RESCALED;
                // SAFETY: a live image, outside a pass.
                } else if unsafe { (self.p.unscale)(scaled.image, self.cmd(), why) } == 0 {
                    *did |= PN_VKB_CLEAR_UNSCALED;
                    refuse!(
                        self,
                        "res scale: a texture copy between scaled serial {} and an unscaled texture was left out (it could not be made 1x then)",
                        scaled.im().serial
                    );
                }
            }
        }
        for (side, r) in [(s, &mut sr), (d, &mut dr)] {
            let i = side.im();
            if i.rsc == 0 {
                continue;
            }
            let [x, y, _, w, h, _] = r;
            // SAFETY: values of its own.
            let inside = unsafe {
                pn_tex_rs_region(x, w, i.d.width, self.t.scale) != 0
                    && pn_tex_rs_region(y, h, i.d.height, self.t.scale) != 0
            };
            if !inside {
                return None;
            }
        }
        if same {
            for i in [3, 4] {
                let least = sr[i].min(dr[i]);
                (sr[i], dr[i]) = (least, least);
            }
        }
        Some((sr, dr, flags))
    }

    /// The copy moves blocks as raw bits into or out of an image of decoded texels, or between formats that decode
    /// differently: neither a copy nor a blit gives what the game wrote.
    fn moves_blocks(&self, (s, d): &(Side<'_>, Side<'_>)) -> bool {
        let raw = |x: &Side<'_>, block: u8| x.f.bw == 1 && x.f.bpb == block;
        let (sf, df) = (s.t.d.format, d.t.d.format);
        let bits = match (s.decoded(), d.decoded()) {
            (Some(block), None) => raw(d, block),
            (None, Some(block)) => raw(s, block),
            (Some(_), Some(_)) => decode_class(sf) != decode_class(df),
            (None, None) => false,
        };
        if bits {
            self.count(TEXELS);
            let n = pn_rg_refusal_count((sf as u32 & 0xff) << 8 | (df as u32 & 0xff));
            if some(n) {
                self.h.red(format!(
                    "texture copy {sf:#x} → {df:#x} moves software-decoded BCn blocks as raw bits: not done (needs a GPU BCn decode or encode; {n} so far)"
                ));
            }
        }
        bits
    }

    /// The part of a rectangle's extent that both levels have; None when there is none.
    fn shared(&self, both: &Both<'_>, w: i32, h: i32) -> Option<(u32, u32)> {
        let (s, d) = (&both.sides.0, &both.sides.1);
        let ((sw, sh), (dw, dh)) = (
            level_size(s.im(), both.from.level),
            level_size(d.im(), both.to.level),
        );
        let (sr, dr, mut rw, mut rh) = (&both.sr, &both.dr, 0, 0);
        // SAFETY: results of its own.
        unsafe {
            pn_rg_t2t_clamp_extent(
                sr[0], sr[1], dr[0], dr[1], w, h, sw, sh, dw, dh, &mut rw, &mut rh,
            )
        }
        .then_some((rw, rh))
    }

    fn depth_draw(&self, both: &Both<'_>, from: Corners, to: PnVkbRect, stencil: bool) -> bool {
        let corners = [from.x[0], from.y[0], from.x[1], from.y[1]];
        let (s, d) = (both.sides.0.image, both.sides.1.image);
        // SAFETY: live images, outside a pass.
        unsafe {
            (self.p.draw_depth)(s, d, &both.from, &both.to, &corners, &to, stencil.into()) != 0
        }
    }

    /// `Downsample`: the part both textures have. A game may resolve a larger target into a smaller texture (Digimon Story
    /// Time Stranger, issue #552); past the destination, Adreno wrote into the image's own tiles.
    fn resolve(&self, both: &Both<'_>) -> Option<()> {
        let (s, d) = (&both.sides.0, &both.sides.1);
        let (si, di) = (s.im(), d.im());
        let (sr, dr) = (&both.sr, &both.dr);
        let Some((w, h)) = self.shared(both, sr[3].min(dr[3]), sr[4].min(dr[4])) else {
            refuse!(
                self,
                "multisample resolve with no region inside both textures: not done"
            );
        };
        if w as i32 != sr[3] || h as i32 != sr[4] {
            once!(
                self,
                "multisample resolve of {}x{} (serial {}, {} samples) into {}x{} (serial {}): the {w}x{h} both have",
                sr[3],
                sr[4],
                si.serial,
                si.samples,
                dr[3],
                dr[4],
                di.serial
            );
        }
        let r = ImageCopy {
            from: both.from.into(),
            from_at: [sr[0], sr[1], 0],
            to: both.to.into(),
            to_at: [dr[0], dr[1], 0],
            extent: [w, h, 1],
        };
        let color = both.from.aspect == ASPECT_COLOR;
        // (a 2x source whose image has one sample: colour texels of one size are copied bit for bit)
        if si.samples == 1 && (si.f.vk == di.f.vk || (color && si.f.bpb == di.f.bpb)) {
            self.copy_image(s.vk(), d.vk(), &r);
        } else if si.samples == 1 && color {
            refuse!(
                self,
                "resolve of a 2x texture made 1x into a format of another texel size ({:#x} to {:#x}): not done",
                s.t.d.format,
                d.t.d.format
            );
        } else if color {
            let f = &self.d.fns;
            // SAFETY: live images, outside a pass; `VkImageResolve` has a copy's fields.
            unsafe {
                call!(f.resolve_image(
                    self.cmd(),
                    s.vk(),
                    LAYOUT_GENERAL,
                    d.vk(),
                    LAYOUT_GENERAL,
                    1,
                    &r
                ));
            }
        } else if both.from.aspect & ASPECT_DEPTH != 0 {
            // (a draw: some drivers skip the resolve of a pass without draws, Adreno 512.676)
            let from = Corners {
                x: [sr[0], sr[0] + w as i32],
                y: [sr[1], sr[1] + h as i32],
            };
            let to = PnVkbRect {
                x: dr[0],
                y: dr[1],
                width: w,
                height: h,
            };
            if !self.depth_draw(both, from, to, false) {
                return None;
            }
        } else {
            refuse!(self, "stencil-only resolve is not on Vulkan yet");
        }
        Some(())
    }

    /// A copy bit for bit, of the part both levels have: NVN clips a copy to them, in Vulkan a region past them is undefined.
    /// Whether the texture's storage has it, too.
    fn plain(&self, both: &Both<'_>, c: &PCopyT2t) -> Option<bool> {
        let (s, d) = (&both.sides.0, &both.sides.1);
        let (sr, dr) = (&both.sr, &both.dr);
        if s.f.vk != d.f.vk {
            once!(
                self,
                "texture copy between formats of one size, {} (Vulkan {} → {}): copied as bits, not converted",
                names(both.sides),
                s.im().f.vk,
                d.im().f.vk
            );
        }
        let Some((w, h)) = self.shared(both, sr[3], sr[4]) else {
            refuse!(
                self,
                "texture copy with no region inside both textures: not done"
            );
        };
        let (sl, dl, layers) = (both.from.level, both.to.level, both.layers as i32);
        let (sd, dd) = (s.im().depth, d.im().depth);
        let [volume_s, volume_d] = both.volumes;
        let depth = pn_rg_t2t_clamp_depth(volume_s, volume_d, sd, sl, dd, dl, sr[2], dr[2], layers);
        if depth == 0 {
            refuse!(
                self,
                "texture copy with no depth region inside both textures: not done"
            );
        }
        if w as i32 != sr[3] || h as i32 != sr[4] {
            let ((sw, sh), (dw, dh)) = (level_size(s.im(), sl), level_size(d.im(), dl));
            once!(
                self,
                "texture copy {}x{} clamped to {w}x{h} (src serial {} {sw}x{sh}, dst serial {} {dw}x{dh})",
                sr[3],
                sr[4],
                s.im().serial,
                d.im().serial
            );
        }
        let r = ImageCopy {
            from: both.from.into(),
            from_at: [sr[0], sr[1], if volume_s { sr[2] } else { 0 }],
            to: both.to.into(),
            to_at: [dr[0], dr[1], if volume_d { dr[2] } else { 0 }],
            extent: [w, h, depth],
        };
        self.copy_image(s.vk(), d.vk(), &r);
        let mut done = PCopyT2t {
            sr: *sr,
            dr: *dr,
            flags: both.flags,
            ..*c
        };
        for r in [&mut done.sr, &mut done.dr] {
            (r[3], r[4]) = (w as i32, h as i32);
        }
        // SAFETY: a complete record and live images.
        Some(unsafe { (self.p.mirror_copy)((&raw const done).cast(), s.image, d.image) != 0 })
    }

    /// A scaled, mirrored or converting copy: a blit, or a draw into a depth format that is no blit destination. True: the
    /// draw.
    fn converting(&self, both: &Both<'_>) -> Option<bool> {
        let (s, d) = (&both.sides.0, &both.sides.1);
        let (sr, dr) = (&both.sr, &both.dr);
        let image_format = d.im().f.vk;
        let color = both.from.aspect == ASPECT_COLOR;
        // one layer of a 2D colour texture is converted through images of the textures' formats
        let single = color && both.volumes == [false; 2] && both.layers == 1;
        let srgb = s.f.srgb != d.f.srgb;
        let written = if single && (d.other || (srgb && d.f.srgb != 0)) {
            d.converted()
        } else {
            image_format
        };
        let blits_into = |f| pn_vkb_tex_image_features(f) & BLIT_DST != 0;
        let path = pn_rg_t2t_path(
            false,
            s.f.kind.into(),
            d.f.kind.into(),
            s.f.bw > 1 || d.f.bw > 1,
            s.im().samples > 1 || d.im().samples > 1,
            blits_into(written),
        );
        if path == PN_RG_T2T_NONE {
            refuse!(
                self,
                "texture copy {} needs a draw (integer, compressed, multisampled, stencil, or into a format that is no blit destination, VkFormat {written})",
                names(both.sides)
            );
        }
        let from = Corners::of(sr, both.flags);
        let depth = both.from.aspect & ASPECT_DEPTH != 0;
        let guard = pn_rg_t2t_ds_draw_guard(path, depth, dr[0], dr[1], dr[3], dr[4]);
        if guard < 0 {
            let why = if guard == -1 {
                "stencil-only depth-stencil draw"
            } else {
                "invalid depth draw rect"
            };
            refuse!(self, "texture copy {} {why}: not done", names(both.sides));
        }
        if guard == 1 {
            let packed = path == PN_RG_T2T_DS_DEPTH_DRAW;
            if packed && pn_rg_t2t_ds_log_once() {
                self.h.log(format!(
                    "scaled depth-stencil copy via depth draw (VkFormat {written}): {}, {}x{}",
                    names(both.sides),
                    dr[3],
                    dr[4]
                ));
            }
            if !self.depth_draw(both, from, rect(dr), false) {
                return None;
            }
            if packed && both.from.aspect & ASPECT_STENCIL != 0 {
                self.depth_draw(both, from, rect(dr), true);
            }
            return Some(true);
        }
        let linear = both.flags & LINEAR != 0
            && color
            && pn_vkb_tex_image_features(s.f.vk) & FILTER_LINEAR != 0;
        let extent = |r: &Box3| (r[3] as u32, r[4] as u32);
        // An sRGB texture's image holds its UNORM twin, so a blit between the images neither decodes nor encodes: the side
        // that is sRGB, and one whose image has another format, goes through an image of the texture's own format
        let (mut through_s, mut through_d) = (0, 0);
        if s.other || d.other {
            let (want_s, want_d) = (
                s.other || (srgb && s.f.srgb != 0),
                d.other || (srgb && d.f.srgb != 0),
            );
            let mut have = single;
            if have && want_s {
                through_s = self.conversion(s.converted(), extent(sr), 0);
                have = through_s != 0;
            }
            if have && want_d {
                through_d = self.conversion(d.converted(), extent(dr), through_s);
                have = through_d != 0;
            }
            if !have {
                (through_s, through_d) = (0, 0);
            }
            once!(
                self,
                "texture copy {} between textures whose images have other formats (Vulkan {} in a {} image → {} in a {image_format} image): {}",
                names(both.sides),
                s.f.vk,
                s.im().f.vk,
                d.f.vk,
                if have {
                    "converted through scratch images of the textures' formats"
                } else {
                    "no scratch image for it: blitted between the images as they are"
                }
            );
        }
        if (through_s, through_d) == (0, 0) {
            let (si, di) = (&s.im().f, &d.im().f);
            if si.srgb != di.srgb && single {
                if di.srgb != 0 {
                    through_d = self.conversion(di.view, extent(dr), 0);
                } else {
                    through_s = self.conversion(si.view, extent(sr), 0);
                }
            }
        }
        // the image itself is written after all: what was asked of the conversion's format is asked of the image's
        if (through_s, through_d) == (0, 0) && written != image_format && !blits_into(image_format)
        {
            refuse!(
                self,
                "texture copy {}: no scratch image for the conversion, and the destination's image (VkFormat {image_format}) is no blit destination: not done",
                names(both.sides)
            );
        }
        let whole = |r: &Box3| [r[3] as u32, r[4] as u32, 1];
        let at = |r: &Box3| [r[0], r[1], 0];
        let (mut source, mut layers, mut corners) = (s.vk(), both.from, from);
        if through_s != 0 {
            let r = ImageCopy {
                from: both.from.into(),
                from_at: at(sr),
                to: PLAIN.into(),
                to_at: [0; 3],
                extent: whole(sr),
            };
            self.copy_image(s.vk(), through_s, &r);
            self.barrier((HERE, line!()));
            (source, layers, corners) = (through_s, PLAIN, from.at_origin(sr));
        }
        let into = |to: PnVkbLayers, to_box| ImageBlit {
            from: layers.into(),
            from_box: corners.boxed(),
            to: to.into(),
            to_box,
        };
        if through_d == 0 {
            let to = Corners::of(dr, 0).boxed();
            self.blit(source, d.vk(), &into(both.to, to), linear);
        } else {
            let to = [[0; 3], [dr[3], dr[4], 1]];
            self.blit(source, through_d, &into(PLAIN, to), linear);
            self.barrier((HERE, line!()));
            let r = ImageCopy {
                from: PLAIN.into(),
                from_at: [0; 3],
                to: both.to.into(),
                to_at: at(dr),
                extent: whole(dr),
            };
            self.copy_image(through_d, d.vk(), &r);
        }
        Some(false)
    }

    /// What it did (`PN_VKB_COPY_RESCALED`, `PN_VKB_CLEAR_UNSCALED`).
    pub(super) fn between(&self, c: &PCopyT2t) -> u32 {
        let mut did = 0;
        // SAFETY: null or textures the record names, which live until the replay is past it.
        let textures = unsafe {
            (c.src as *const PnNvnTexture)
                .as_ref()
                .zip((c.dst as *const PnNvnTexture).as_ref())
        };
        if let Some(textures) = textures {
            // (None: said, or nothing to do)
            let _ = self.between_textures(c, textures, &mut did);
        }
        did
    }

    fn between_textures(
        &self,
        c: &PCopyT2t,
        textures: (&PnNvnTexture, &PnNvnTexture),
        did: &mut u32,
    ) -> Option<()> {
        let sides = self.sides(c, textures)?;
        let place = |words, has| {
            let v = record_view(words, has);
            let set = |bit| v.as_ref().filter(|v| v.set & bit != 0);
            (
                set(PnNvnTextureView::LEVELS).map_or(0, |v| v.base_level.into()),
                set(PnNvnTextureView::LAYERS).map_or(0, |v| v.min_layer.into()),
            )
        };
        let ((sl, sz), (dl, dz)): ((u32, u32), (u32, u32)) =
            (place(&c.sv, c.has_sv), place(&c.dv, c.has_dv));
        // SAFETY: live images, outside a pass.
        unsafe {
            (self.p.complete)(sides.0.image, -1, self.cmd());
            (self.p.complete)(sides.1.image, dl as c_int, self.cmd());
        }
        let sl = image_level(sides.0.im(), sl)?;
        let dl = image_level(sides.1.im(), dl)?;
        let (sr, dr, flags) = self.rescaled(c, &sides, did)?;

        let (si, di) = (sides.0.im(), sides.1.im());
        let planes = if is_color(&si.f) {
            ASPECT_COLOR
        } else {
            ASPECT_DEPTH | ASPECT_STENCIL
        };
        let aspect = si.aspect & planes;
        if (aspect == ASPECT_COLOR) != (di.aspect == ASPECT_COLOR) {
            refuse!(
                self,
                "texture copy between a color and a depth texture (formats {})",
                names(&sides)
            );
        }
        if self.moves_blocks(&sides) {
            return None;
        }
        let layers = sr[5].max(1) as u32;
        let part = |i: &PnTexImg, level, first: u32, r: &Box3| {
            let volume = i.depth > 1;
            PnVkbLayers {
                aspect: aspect & di.aspect,
                level,
                layer: if volume {
                    0
                } else {
                    first.wrapping_add(r[2] as u32)
                },
                layers: if volume { 1 } else { layers },
            }
        };
        let (from, to) = (part(si, sl, sz, &sr), part(di, dl, dz, &dr));
        let past = |p: &PnVkbLayers, i: &PnTexImg| p.layer.wrapping_add(p.layers) > i.layers;
        if past(&from, si) || past(&to, di) {
            refuse!(self, "texture copy layers out of range");
        }
        let both = Both {
            sides: &sides,
            from,
            to,
            volumes: [si.depth > 1, di.depth > 1],
            layers,
            sr,
            dr,
            flags,
        };
        let (sf, df) = (&sides.0.f, &sides.1.f);
        let one_size = sr[3] == dr[3] && sr[4] == dr[4] && flags & MIRROR == 0;
        let one_block = (sf.bpb, sf.bw, sf.bh) == (df.bpb, df.bw, df.bh);
        // NVN converts the texels when the formats differ (Link's Awakening copies its B10G11R11 frame into the RGBA8 window).
        // Bits are copied between equal formats, for depth and stencil, and between integers, which a blit cannot convert
        let integer = |f: &PnFormatPlan| f.kind == 1 || f.kind == 2;
        let as_bits = (sf.vk == df.vk && sf.srgb == df.srgb)
            || from.aspect != ASPECT_COLOR
            || (integer(sf) && integer(df));
        let whole = if flags & RESOLVE != 0 && game_samples(si) > 1 && di.samples == 1 {
            self.resolve(&both)?;
            false
        } else if one_size && si.samples == di.samples && one_block && as_bits {
            if self.plain(&both, c)? {
                // (mirrored into the storage: not a write by the GPU alone)
                self.operation();
                self.barrier((HERE, line!()));
                return Some(());
            }
            false
        } else {
            self.converting(&both)?
        };
        // the rectangle alone, for the images that alias it (Unreal's runtime virtual textures)
        let r = rect(&dr);
        let known = !whole && !both.volumes[1] && r.x >= 0 && r.y >= 0 && dr[3] > 0 && dr[4] > 0;
        let line = line!() as c_int;
        // SAFETY: a live image.
        unsafe {
            if known {
                (self.p.written_part)(
                    sides.1.image,
                    to.level,
                    to.layer,
                    to.layers,
                    &r,
                    HERE.as_ptr(),
                    line,
                );
            } else {
                (self.c.written)(sides.1.image, HERE.as_ptr(), line);
            }
        }
        self.operation();
        self.barrier((HERE, line!()));
        Some(())
    }
}

/// A copy between two textures, resolved: the images' subresources and the rectangles in their pixels.
struct Both<'a> {
    sides: &'a (Side<'a>, Side<'a>),
    from: PnVkbLayers,
    to: PnVkbLayers,
    volumes: [bool; 2],
    layers: u32,
    sr: Box3,
    dr: Box3,
    flags: i32,
}

#[cfg(test)]
mod tests {
    use super::decode_class;

    #[test]
    fn blocks_that_decode_alike_are_one_class() {
        // sRGB formats and their UNORM twins
        for f in 0x41..=0x44 {
            assert_eq!(decode_class(f + 4), decode_class(f));
        }
        assert_eq!(decode_class(0x4e), decode_class(0x4d));
        // BC1 RGB and BC1 RGBA
        assert_eq!(decode_class(0x41), decode_class(0x42));
        // every other format is its own
        let own = [0x42, 0x43, 0x44, 0x49, 0x4a, 0x4b, 0x4c, 0x4d, 0x4f, 0x50];
        for a in own {
            for b in own {
                assert_eq!(decode_class(a) == decode_class(b), a == b);
            }
        }
    }
}
