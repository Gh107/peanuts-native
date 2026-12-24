// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What stands in for NVN2's DLSS (`OP_DLSS`): the network has no Vulkan counterpart, so the replay writes the output texture
//! with an upscaler of its own, and the game's post chain reads a picture (Fire Emblem Fortune's Weave's 3D was black with the
//! evaluation dropped).
//!
//! `DM_VK_DLSS` (live) picks it: 4 = FSR 3.1, 3 = Snapdragon GSR2 in three passes (the default), 2 = FSR 1 with the jitter taken
//! out, 1 = a bilinear blit of the input rectangle to the output's (also what the others fall back to), 0 leaves the output
//! unwritten.
//!
//! The colour's and the output's sRGB-ness is the textures' (their NVN formats), not their images': the replay stores an sRGB
//! texture as its UNORM twin, and one image may be shared by a texture and its twin. An sRGB input is read through its decoding
//! view and an sRGB output written encoded, as DLSS reads and writes them on the console. A blit, which moves the stored values as
//! they are, is used only where both textures agree.

use super::clears::{PN_VKB_CLEAR_UNSCALED, format, image_level, level_size};
use super::copies::{Address, Copying, PN_VKB_UNSCALE_STANDIN, Scale, copying, some};
use super::vk::*;
use crate::texture::pn_vkb_tex_image_features;
use crate::texture::vk::{ImageBlit, Layers};
use rt_ir::objects::PnNvnTexture;
use rt_ir::{DLSS_COLOR, DLSS_DEPTH, DLSS_MOTION, DLSS_OUTPUT, PDlss};
use rt_rendergraph::t2t_path::{PnRgRectPair, pn_rg_clamp_rect_pair};
use rt_texture::image::PnTexImg;
use std::ffi::{CStr, c_int, c_void};
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::Relaxed};

const HERE: &CStr = c"upscale.rs";
const USAGE_SAMPLED: u32 = 4;
/// `VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT`.
const FILTER_LINEAR: u32 = 0x1000;
/// `DM_VK_DLSS`.
const BILINEAR: i32 = 1;
const FSR1: i32 = 2;
const GSR2: i32 = 3;
const FSR3: i32 = 4;

/// The upscalers of `vka_dlss.c` and `vka_fsr3.c`. Each writes the output's rectangle of `at` from the input's, outside a pass; 0 =
/// not done. `format`: the view that reads the input as the game's texture does, 0 = the image's own. `encoded`: the output is
/// sRGB. `record`: the evaluation (`p_dlss`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbUpscaleHost {
    /// FSR 3.1, with the images of the depth and the motion (null = there is none).
    pub fsr3: unsafe extern "C" fn(
        cmd: *mut c_void,
        record: *const c_void,
        from: *mut PnTexImg,
        format: i32,
        to: *mut PnTexImg,
        encoded: c_int,
        depth: *mut PnTexImg,
        motion: *mut PnTexImg,
        at: *const PnRgRectPair,
    ) -> c_int,
    /// GSR2 or FSR 1, by `mode` (`DM_VK_DLSS`), from and into a level.
    pub run: unsafe extern "C" fn(
        cmd: *mut c_void,
        record: *const c_void,
        mode: c_int,
        from: *mut PnTexImg,
        from_level: u32,
        format: i32,
        to: *mut PnTexImg,
        to_level: u32,
        encoded: c_int,
        at: *const PnRgRectPair,
    ) -> c_int,
    /// The bilinear scale through a decoding view of a level that is `width` x `height`, encoded for an sRGB output.
    pub scale: unsafe extern "C" fn(
        cmd: *mut c_void,
        view: u64,
        width: u32,
        height: u32,
        to: *mut PnTexImg,
        to_level: u32,
        encoded: c_int,
        at: *const PnRgRectPair,
    ) -> c_int,
}

static UPSCALE: OnceLock<PnVkbUpscaleHost> = OnceLock::new();

/// Hands over the upscalers. The first call counts.
///
/// # Safety
///
/// `u` points to them, and they stay callable from the replay thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_upscale_host(u: *const PnVkbUpscaleHost) {
    // SAFETY: as documented.
    if let Some(u) = unsafe { u.as_ref() } {
        let _ = UPSCALE.set(*u);
    }
}

/// An image, looked at again each time: the callbacks change them.
fn im<'a>(image: *mut PnTexImg) -> &'a PnTexImg {
    // SAFETY: a live image.
    unsafe { &*image }
}

/// A side of the evaluation, or the whole texture where it says none.
fn side(asked: i32, whole: u32) -> i32 {
    if asked > 0 { asked } else { whole as i32 }
}

macro_rules! red {
    ($x:expr, $($text:tt)*) => {{
        static SAID: AtomicI32 = AtomicI32::new(0);
        $x.h.red_once(&SAID, || format!($($text)*));
    }};
}

/// C's `%.3f`.
fn thousandths(v: f32) -> String {
    if v.is_nan() {
        "nan".into()
    } else {
        format!("{v:.3}")
    }
}

/// Both textures' formats, as the log lines name them.
fn names(from: &PnNvnTexture, to: &PnNvnTexture) -> String {
    let name = |t: &PnNvnTexture| Address(u64::from(t.d.format as u32));
    format!("{} → {}", name(from), name(to))
}

// The callbacks take what they are given here: live images, the command buffer being recorded.
impl Copying<'_> {
    /// The image of a texture of the evaluation, null = it has none.
    fn evaluated(&self, t: *const PnNvnTexture) -> *mut PnTexImg {
        // SAFETY: a texture a record names lives until the replay is past it.
        unsafe { (self.c.image)(t, self.cmd()) }
    }

    /// An upscaler works in the texels the game sized its input and output for: whether the image has them now (`DM_RES_SCALE`).
    fn unscaled(&self, image: *mut PnTexImg) -> bool {
        // SAFETY: a live image.
        im(image).rsc == 0
            || unsafe { (self.p.unscale)(image, self.cmd(), PN_VKB_UNSCALE_STANDIN) } != 0
    }

    /// The images of the depth and of the motion, null where the game gave none or it cannot be 1x.
    fn guides(&self, o: &PDlss) -> [*mut PnTexImg; 2] {
        let images = [DLSS_DEPTH, DLSS_MOTION].map(|which| {
            let t = o.tex[which as usize] as *const PnNvnTexture;
            if t.is_null() {
                null_mut()
            } else {
                self.evaluated(t)
            }
        });
        images.map(|image| {
            if self.t.scaled && !image.is_null() && !self.unscaled(image) {
                null_mut()
            } else {
                image
            }
        })
    }

    fn upscaled(&self, to: *mut PnTexImg, line: u32) -> u32 {
        // SAFETY: a live image.
        unsafe { (self.c.written)(to, HERE.as_ptr(), line as c_int) };
        self.operation();
        0
    }

    /// What it did, as a clear says it.
    fn upscale(&self, u: &PnVkbUpscaleHost, o: &PDlss, record: *const c_void) -> u32 {
        let live = self.h.live();
        let mut mode = live.map_or(GSR2, |l| l.dlss_mode.load(Relaxed));
        if mode < BILINEAR {
            return 0;
        }
        let named = |which: i32| o.tex[which as usize] as *const PnNvnTexture;
        // SAFETY: null or a texture that lives until the replay is past the record.
        let both = unsafe { (named(DLSS_COLOR).as_ref(), named(DLSS_OUTPUT).as_ref()) };
        let (Some(ct), Some(ot)) = both else {
            red!(
                self,
                "DLSS evaluation without an input colour or an output texture: skipped"
            );
            return 0;
        };
        let (s, d) = (self.evaluated(ct), self.evaluated(ot));
        if s.is_null() || d.is_null() {
            return 0;
        }
        if self.t.scaled && !(self.unscaled(s) && self.unscaled(d)) {
            return PN_VKB_CLEAR_UNSCALED;
        }
        if im(s).aspect & im(d).aspect & ASPECT_COLOR == 0 || im(d).f.bw > 1 || im(d).samples > 1 {
            red!(
                self,
                "DLSS stand-in: formats {}: no colour input or an output a blit cannot write (compressed, depth or multisampled): the output stays unwritten",
                names(ct, ot)
            );
            return 0;
        }
        // SAFETY: a live image.
        unsafe { (self.c.own)(d, self.cmd()) };
        let (Some(sl), Some(dl)) = (image_level(im(s), 0), image_level(im(d), 0)) else {
            return 0;
        };
        let base = |which: i32| o.base[which as usize];
        let ([sx, sy], [dx, dy]) = (base(DLSS_COLOR), base(DLSS_OUTPUT));
        let asked = PnRgRectPair {
            sx,
            sy,
            iw: side(o.iw, im(s).w),
            ih: side(o.ih, im(s).h),
            dx,
            dy,
            ow: side(o.ow, im(d).w),
            oh: side(o.oh, im(d).h),
        };
        let mut at = asked;
        let (sw, sh, dw, dh) = (im(s).w, im(s).h, im(d).w, im(d).h);
        // SAFETY: rectangles of its own.
        let cut = unsafe { pn_rg_clamp_rect_pair(&mut at, sw, sh, dw, dh) };
        if cut != 0 {
            red!(
                self,
                "DLSS stand-in: rectangles past the textures (input {sx},{sy} {}x{} of {sw}x{sh}, output {dx},{dy} {}x{} of {dw}x{dh}): clamped",
                asked.iw,
                asked.ih,
                asked.ow,
                asked.oh
            );
        }
        if cut < 0 {
            return 0;
        }
        let cf = format(ct.d.format).unwrap_or(im(s).f);
        let of = format(ot.d.format).unwrap_or(im(d).f);
        // the texture's view format over its image, where the image can have it
        let view = if cf.vk == im(s).f.vk { cf.view } else { 0 };
        let decoded = if view != 0 { cf.srgb } else { im(s).f.srgb };
        let encoded = if of.vk == im(d).f.vk {
            of.srgb
        } else {
            im(d).f.srgb
        };
        self.evaluation_note(o, (ct, s, decoded), (ot, d, encoded));
        let differ = decoded != encoded;
        let encoded = c_int::from(encoded);
        if mode == FSR3 {
            let [depth, motion] = self.guides(o);
            let cmd = self.cmd();
            // SAFETY: live images, outside a pass.
            if [base(DLSS_DEPTH), base(DLSS_MOTION)] == [[0; 2]; 2]
                && unsafe { (u.fsr3)(cmd, record, s, view, d, encoded, depth, motion, &at) } != 0
            {
                return self.upscaled(d, line!());
            }
            mode = FSR1;
        }
        let cmd = self.cmd();
        // SAFETY: as above.
        if mode >= FSR1
            && unsafe { (u.run)(cmd, record, mode, s, sl, view, d, dl, encoded, &at) } != 0
        {
            return self.upscaled(d, line!());
        }
        let si = im(s);
        if differ {
            let sampled = si.usage & USAGE_SAMPLED != 0 && si.samples == 1 && si.f.kind == 0;
            let read = if view != 0 { view } else { si.f.view };
            let (w, h) = level_size(si, sl);
            // SAFETY: as above.
            let scaled = unsafe {
                let v = if sampled {
                    (self.c.view)(s, read, VIEW_2D, ASPECT_COLOR, sl, 1, 0, 1)
                } else {
                    0
                };
                (u.scale)(self.cmd(), v, w, h, d, dl, encoded, &at)
            };
            if scaled != 0 {
                return self.upscaled(d, line!());
            }
            red!(
                self,
                "DLSS stand-in: input and output differ in sRGB (NVN formats {}) and the encoding copy cannot run: a blit, whose picture is off in brightness",
                names(ct, ot)
            );
        }
        let (si, di) = (im(s), im(d));
        if matches!(si.f.kind, 1 | 2) || si.f.kind != di.f.kind || si.f.bw > 1 || si.samples > 1 {
            red!(
                self,
                "DLSS stand-in: formats {} cannot be blitted (integer, compressed or multisampled): the output stays unwritten",
                names(ct, ot)
            );
            return 0;
        }
        let part = |level| Layers {
            aspect: ASPECT_COLOR,
            level,
            layer: 0,
            layers: 1,
        };
        let r = ImageBlit {
            from: part(sl),
            from_box: [[at.sx, at.sy, 0], [at.sx + at.iw, at.sy + at.ih, 1]],
            to: part(dl),
            to_box: [[at.dx, at.dy, 0], [at.dx + at.ow, at.dy + at.oh, 1]],
        };
        let linear = pn_vkb_tex_image_features(si.f.vk) & FILTER_LINEAR != 0;
        self.blit(si.img as u64, di.img as u64, &r, linear);
        self.upscaled(d, line!());
        self.barrier((HERE, line!()));
        self.blit_note(o, (ct, s), (ot, d), &at, linear);
        0
    }

    /// What the game hands DLSS, once a change. NGX's feature flags: 1 IsHDR, 2 MVLowRes, 4 MVJittered, 8 DepthInverted, 0x20
    /// DoSharpening, 0x40 AutoExposure.
    fn evaluation_note(
        &self,
        o: &PDlss,
        (ct, s, decoded): (&PnNvnTexture, *mut PnTexImg, u8),
        (ot, d, encoded): (&PnNvnTexture, *mut PnTexImg, u8),
    ) {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let [from, to] = [ct, ot].map(|t| u64::from(t.d.format as u32));
        let now = from << 48 | to << 32 | u64::from(o.flags);
        if LAST.swap(now, Relaxed) == now {
            return;
        }
        let pick = |yes: bool, a, b| if yes { a } else { b };
        self.h.log(format!(
            "DLSS stand-in: colour NVN format {} (VkFormat {}, {}), output NVN format {} (VkFormat {}, {}), flags {} ({}, auto exposure {}), pre-exposure {}",
            Address(from),
            im(s).f.vk,
            pick(decoded != 0, "sRGB: read decoded", "linear"),
            Address(to),
            im(d).f.vk,
            pick(encoded != 0, "sRGB: written encoded", "linear"),
            Address(o.flags.into()),
            pick(o.flags & 1 != 0, "HDR", "LDR"),
            pick(o.flags & 0x40 != 0, "on", "off"),
            thousandths(o.pre_exposure)
        ));
    }

    fn blit_note(
        &self,
        o: &PDlss,
        (ct, s): (&PnNvnTexture, *mut PnTexImg),
        (ot, d): (&PnNvnTexture, *mut PnTexImg),
        at: &PnRgRectPair,
        linear: bool,
    ) {
        static BLITS: AtomicU64 = AtomicU64::new(0);
        let n = BLITS.fetch_add(1, Relaxed) + 1;
        if n > 4096 || !some(n) {
            return;
        }
        let name = |t: &PnNvnTexture| Address(u64::from(t.d.format as u32));
        self.h.log(format!(
            "DLSS stand-in ({}): {}x{} at {},{} of {} {}x{} → {}x{} at {},{} of {} {}x{}, reset {}, jitter {} {} ({n} evaluations)",
            if linear { "bilinear" } else { "nearest" },
            at.iw,
            at.ih,
            at.sx,
            at.sy,
            name(ct),
            im(s).w,
            im(s).h,
            at.ow,
            at.oh,
            at.dx,
            at.dy,
            name(ot),
            im(d).w,
            im(d).h,
            o.reset,
            thousandths(o.jitter[0]),
            thousandths(o.jitter[1])
        ));
    }
}

/// An evaluation of NVN2's DLSS: what it did, as a clear says it. `scaled`: images may be scaled.
///
/// # Safety
///
/// `c` is the record; on the replay thread, with a command buffer and no pass open.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_upscale(c: *const c_void, scaled: bool) -> u32 {
    // SAFETY: as documented.
    let o = unsafe { &*c.cast::<PDlss>() };
    copying(Scale { scaled, scale: 0 }, |x| {
        UPSCALE.get().map_or(0, |u| x.upscale(u, o, c))
    })
}
