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
use super::{PnVkbSpirv, host as exec_host};
use crate::texture::pn_vkb_tex_image_features;
use crate::texture::vk::{ImageBlit, Layers};
use rt_config::PnLiveControls;
use rt_ir::objects::PnNvnTexture;
use rt_ir::{DLSS_COLOR, DLSS_DEPTH, DLSS_MOTION, DLSS_OUTPUT, PDlss};
use rt_rendergraph::t2t_path::{PnRgRectPair, pn_rg_clamp_rect_pair};
use rt_texture::format::{
    FEAT_BLIT_DST, FEAT_BLIT_SRC, FEAT_SAMPLED_IMAGE, FEAT_STORAGE_IMAGE,
    vk::{
        R8_UNORM, R8G8B8A8_UNORM, R16_SFLOAT, R16_SNORM, R16G16_SFLOAT, R16G16B16A16_SFLOAT,
        R32_SFLOAT, R32_UINT, R32G32B32A32_SFLOAT,
    },
};
use rt_texture::image::PnTexImg;
use std::ffi::{CStr, c_int, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

const HERE: &CStr = c"upscale.rs";
const USAGE_SAMPLED: u32 = 4;
/// `VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT`.
const FILTER_LINEAR: u32 = 0x1000;
/// `DM_VK_DLSS`.
const BILINEAR: i32 = 1;
const FSR1: i32 = 2;
const GSR2: i32 = 3;
const FSR3: i32 = 4;

/// The upscalers of `vka_dlss.c` and `diag/host/fsr3.rs`. Each writes the output's rectangle of `at` from the input's, outside a pass; 0 =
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

// ---------------------------------------------------------------------------
// DLSS stand-in upscaler orchestration (FSR 1 + Snapdragon GSR2 3-pass + copy)
// moved from `engine/gfx/vk_android/vka_dlss.c`. Only GSR2 still comes from the host.
// ---------------------------------------------------------------------------

/// Compute pipeline indices for the DLSS stand-in passes.
pub const PN_VKB_DLSS_PIPE_PREP: usize = 0;
pub const PN_VKB_DLSS_PIPE_EASU: usize = 1;
pub const PN_VKB_DLSS_PIPE_RCAS: usize = 2;
pub const PN_VKB_DLSS_PIPE_GCONV: usize = 3;
pub const PN_VKB_DLSS_PIPE_GACT: usize = 4;
pub const PN_VKB_DLSS_PIPE_GUP: usize = 5;
pub const PN_VKB_DLSS_PIPE_COPY: usize = 6;
pub const PN_VKB_DLSS_NPIPE: usize = 7;

fn dlss_shaders(gsr2: [PnVkbSpirv; 3]) -> [PnVkbSpirv; PN_VKB_DLSS_NPIPE] {
    use super::dlss_shaders::{COPY, EASU, PREP, RCAS};
    let [convert, activate, upscale] = gsr2;
    [
        PnVkbSpirv::from_words(&PREP),
        PnVkbSpirv::from_words(&EASU),
        PnVkbSpirv::from_words(&RCAS),
        convert,
        activate,
        upscale,
        PnVkbSpirv::from_words(&COPY),
    ]
}

/// Work-image slot indices owned by C's `vka_dlss.c`.
pub const PN_VKB_DLSS_W_T: u32 = 0;
pub const PN_VKB_DLSS_W_E: u32 = 1;
pub const PN_VKB_DLSS_W_R: u32 = 2;
pub const PN_VKB_DLSS_W_YCC: u32 = 3;
pub const PN_VKB_DLSS_W_MDC: u32 = 4;
pub const PN_VKB_DLSS_W_MDA0: u32 = 5;
pub const PN_VKB_DLSS_W_MDA1: u32 = 6;
pub const PN_VKB_DLSS_W_LUMA0: u32 = 7;
pub const PN_VKB_DLSS_W_LUMA1: u32 = 8;
pub const PN_VKB_DLSS_W_H0: u32 = 9;
pub const PN_VKB_DLSS_W_H1: u32 = 10;
pub const PN_VKB_DLSS_W_COUNT: u32 = 11;

/// Snapdragon GSR2 3-pass tuning parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
struct GTune {
    name: &'static str,
    motw: f32,
    boxmotw: f32,
    hscale: f32,
    boxtol3: f32,
    mlo: f32,
    mhi: f32,
    hsmov: f32,
    afmot: f32,
    bsmov: f32,
    hcr: f32,
    sfcap: f32,
    vrej: f32,
    vlo: f32,
    vk: f32,
    mvnear: f32,
}

const G_CLARITY0: usize = 3;

const G_TUNES: [GTune; 8] = [
    GTune {
        name: "m1",
        motw: 0.05,
        boxmotw: 0.12,
        hscale: 1.25,
        boxtol3: 0.03,
        mlo: 2.0,
        mhi: 8.0,
        hsmov: -1.0,
        afmot: 0.0,
        bsmov: 0.0,
        hcr: 2.0,
        sfcap: 20.0,
        vrej: 0.0,
        vlo: 0.0,
        vk: 0.0,
        mvnear: 0.0,
    },
    GTune {
        name: "r3",
        motw: 0.03,
        boxmotw: 0.02,
        hscale: 1.25,
        boxtol3: 0.03,
        mlo: 0.0,
        mhi: 0.0,
        hsmov: -1.0,
        afmot: 0.0,
        bsmov: 0.0,
        hcr: 0.0,
        sfcap: 20.0,
        vrej: 0.0,
        vlo: 0.0,
        vk: 0.0,
        mvnear: 0.0,
    },
    GTune {
        name: "up",
        motw: 0.05,
        boxmotw: 0.05,
        hscale: 1.0,
        boxtol3: 0.05,
        mlo: 0.0,
        mhi: 0.0,
        hsmov: -1.0,
        afmot: 0.0,
        bsmov: 0.0,
        hcr: 0.0,
        sfcap: 20.0,
        vrej: 0.0,
        vlo: 0.0,
        vk: 0.0,
        mvnear: 0.0,
    },
    GTune {
        name: "c0",
        motw: 0.05,
        boxmotw: 0.15,
        hscale: 1.25,
        boxtol3: 0.03,
        mlo: 2.0,
        mhi: 8.0,
        hsmov: -1.0,
        afmot: 0.0,
        bsmov: 0.5,
        hcr: 2.0,
        sfcap: 12.0,
        vrej: 0.0,
        vlo: 0.0,
        vk: 0.0,
        mvnear: 1.0,
    },
    GTune {
        name: "c1",
        motw: 0.05,
        boxmotw: 0.20,
        hscale: 1.25,
        boxtol3: 0.03,
        mlo: 2.0,
        mhi: 8.0,
        hsmov: -1.0,
        afmot: 0.0,
        bsmov: 0.75,
        hcr: 2.0,
        sfcap: 8.0,
        vrej: 0.25,
        vlo: 0.5,
        vk: 1.0,
        mvnear: 1.0,
    },
    GTune {
        name: "m2",
        motw: 0.05,
        boxmotw: 0.30,
        hscale: 1.25,
        boxtol3: 0.03,
        mlo: 2.0,
        mhi: 8.0,
        hsmov: -1.0,
        afmot: 0.0,
        bsmov: 1.0,
        hcr: 2.0,
        sfcap: 4.0,
        vrej: 0.5,
        vlo: 0.5,
        vk: 1.0,
        mvnear: 1.0,
    },
    GTune {
        name: "c3",
        motw: 0.05,
        boxmotw: 0.50,
        hscale: 1.25,
        boxtol3: 0.03,
        mlo: 2.0,
        mhi: 8.0,
        hsmov: -1.0,
        afmot: 0.0,
        bsmov: 1.0,
        hcr: 2.0,
        sfcap: 2.0,
        vrej: 0.9,
        vlo: 0.5,
        vk: 1.0,
        mvnear: 1.0,
    },
    GTune {
        name: "c4",
        motw: 0.05,
        boxmotw: 0.50,
        hscale: 1.25,
        boxtol3: 0.03,
        mlo: 2.0,
        mhi: 8.0,
        hsmov: -1.0,
        afmot: 0.0,
        bsmov: 1.0,
        hcr: 2.0,
        sfcap: 2.0,
        vrej: 1.0,
        vlo: 0.75,
        vk: 0.75,
        mvnear: 1.0,
    },
];

#[inline]
fn ovr(v: f32, o: f32) -> f32 {
    if o.is_nan() { v } else { o }
}

/// Snapshot of the live controls consumed by one DLSS stand-in evaluation.
#[derive(Clone, Copy, Debug)]
struct DlssControls {
    sharp: f32,
    jsx: f32,
    jsy: f32,
    unjitter: f32,
    mv_sign: f32,
    tune_idx: i32,
    clarity: i32,
    ovr_vrej: f32,
    ovr_vlo: f32,
    ovr_vk: f32,
    ovr_sfcap: f32,
    ovr_mvnear: f32,
    ovr_boxmotw: f32,
    ovr_bsmov: f32,
    kfov: f32,
    minlerp: f32,
    hmin: f32,
}

fn read_controls(live: Option<&PnLiveControls>) -> DlssControls {
    let raw_sharp = live.map_or(15u32, |l| l.dlss_sharp.load(Relaxed)) as f32;
    let sharp = raw_sharp.clamp(0.0, 100.0) / 100.0;
    let raw_cl = live.map_or(2u32, |l| l.gsr2_clarity.load(Relaxed)) as i32;
    let fbits = |f: fn(&PnLiveControls) -> f32, def: f32| live.map_or(def, f);
    DlssControls {
        sharp,
        jsx: live.map_or(1, |l| l.upscale_debug_jx.load(Relaxed)) as f32,
        jsy: live.map_or(1, |l| l.upscale_debug_jy.load(Relaxed)) as f32,
        unjitter: live.map_or(1, |l| l.upscale_debug_unjitter.load(Relaxed)) as f32,
        mv_sign: live.map_or(1, |l| l.upscale_debug_mv.load(Relaxed)) as f32,
        tune_idx: live.map_or(-1, |l| l.gsr2_tune.load(Relaxed)),
        clarity: raw_cl.clamp(0, 4),
        ovr_vrej: fbits(
            |l| f32::from_bits(l.gsr2_ovr_vrej_bits.load(Relaxed)),
            f32::NAN,
        ),
        ovr_vlo: fbits(
            |l| f32::from_bits(l.gsr2_ovr_vlo_bits.load(Relaxed)),
            f32::NAN,
        ),
        ovr_vk: fbits(
            |l| f32::from_bits(l.gsr2_ovr_vk_bits.load(Relaxed)),
            f32::NAN,
        ),
        ovr_sfcap: fbits(
            |l| f32::from_bits(l.gsr2_ovr_sfcap_bits.load(Relaxed)),
            f32::NAN,
        ),
        ovr_mvnear: fbits(
            |l| f32::from_bits(l.gsr2_ovr_mvnear_bits.load(Relaxed)),
            f32::NAN,
        ),
        ovr_boxmotw: fbits(
            |l| f32::from_bits(l.gsr2_ovr_boxmotw_bits.load(Relaxed)),
            f32::NAN,
        ),
        ovr_bsmov: fbits(
            |l| f32::from_bits(l.gsr2_ovr_bsmov_bits.load(Relaxed)),
            f32::NAN,
        ),
        kfov: fbits(|l| f32::from_bits(l.gsr2_ovr_kfov_bits.load(Relaxed)), 1.0),
        minlerp: fbits(
            |l| f32::from_bits(l.gsr2_ovr_minlerp_bits.load(Relaxed)),
            0.3,
        ),
        hmin: fbits(|l| f32::from_bits(l.gsr2_ovr_hmin_bits.load(Relaxed)), 0.1),
    }
}

fn resolve_gsr2_tune(ctl: &DlssControls) -> (usize, i32, GTune, f32) {
    let cl = ctl.clarity.clamp(0, 4);
    let ti = if ctl.tune_idx >= 0 && (ctl.tune_idx as usize) < G_TUNES.len() {
        ctl.tune_idx as usize
    } else {
        G_CLARITY0 + cl as usize
    };
    let mut t = G_TUNES[ti];
    t.vrej = ovr(t.vrej, ctl.ovr_vrej);
    t.vlo = ovr(t.vlo, ctl.ovr_vlo);
    t.vk = ovr(t.vk, ctl.ovr_vk);
    t.sfcap = ovr(t.sfcap, ctl.ovr_sfcap);
    t.mvnear = ovr(t.mvnear, ctl.ovr_mvnear);
    t.boxmotw = ovr(t.boxmotw, ctl.ovr_boxmotw);
    t.bsmov = ovr(t.bsmov, ctl.ovr_bsmov);
    let hsmov = if t.hsmov < 0.0 { t.hscale } else { t.hsmov };
    (ti, cl, t, hsmov)
}

fn gsr2_sig(ctl: &DlssControls, ti: usize, cl: i32, t: &GTune) -> [f32; 20] {
    [
        ctl.mv_sign,
        ctl.jsx,
        ctl.jsy,
        ctl.kfov,
        ctl.minlerp,
        ctl.hmin,
        ti as f32,
        ctl.sharp,
        0.0,
        cl as f32,
        t.sfcap,
        t.vrej,
        t.vlo,
        t.vk,
        t.mvnear,
        t.boxmotw,
        t.bsmov,
        0.0,
        0.0,
        0.0,
    ]
}

fn sig_bits_eq(a: &[f32; 20], b: &[f32; 20]) -> bool {
    a.iter()
        .zip(b.iter())
        .all(|(x, y)| x.to_bits() == y.to_bits())
}

/// 128-byte push constants for `P_COPY` (`dlss_copy.comp`).
#[allow(clippy::too_many_arguments)]
fn build_copy_pc(
    sx: i32,
    sy: i32,
    iw: i32,
    ih: i32,
    tw: u32,
    th: u32,
    ow: i32,
    oh: i32,
    enc: i32,
) -> [u32; 32] {
    let mut pc = [0u32; 32];
    pc[0] = (sx as f32).to_bits();
    pc[1] = (sy as f32).to_bits();
    pc[2] = (iw as f32 / ow as f32).to_bits();
    pc[3] = (ih as f32 / oh as f32).to_bits();
    pc[4] = (1.0f32 / tw as f32).to_bits();
    pc[5] = (1.0f32 / th as f32).to_bits();
    pc[6] = ow as u32;
    pc[7] = oh as u32;
    pc[8] = enc as u32;
    pc
}

/// 128-byte push constants for `P_GCONV` and `P_GACT` (`gsr2_convert.comp`, `gsr2_activate.comp`).
#[allow(clippy::too_many_arguments)]
fn build_gsr2_pc3(
    iw: i32,
    ih: i32,
    sx: i32,
    sy: i32,
    mv: [f32; 2],
    sg: f32,
    kfov: f32,
    rst: f32,
    t: &GTune,
) -> [u32; 32] {
    let mvs0 = (if mv[0] != 0.0 { mv[0] } else { 1.0 }) / iw as f32 * sg;
    let mvs1 = (if mv[1] != 0.0 { mv[1] } else { 1.0 }) / ih as f32 * sg;
    let mut pc = [0u32; 32];
    pc[0] = (iw as f32).to_bits();
    pc[1] = (ih as f32).to_bits();
    pc[2] = (1.0f32 / iw as f32).to_bits();
    pc[3] = (1.0f32 / ih as f32).to_bits();
    pc[4] = mvs0.to_bits();
    pc[5] = mvs1.to_bits();
    pc[6] = kfov.to_bits();
    pc[7] = rst.to_bits();
    pc[8] = sx as u32;
    pc[9] = sy as u32;
    pc[10] = t.vrej.to_bits();
    pc[11] = t.vlo.to_bits();
    pc[12] = t.vk.to_bits();
    pc
}

/// 128-byte push constants for `P_GUP` (`gsr2_upscale.comp`).
#[allow(clippy::too_many_arguments)]
fn build_gsr2_pc1(
    iw: i32,
    ih: i32,
    ow: i32,
    oh: i32,
    jx: f32,
    jy: f32,
    minlerp: f32,
    rst: f32,
    hmin: f32,
    t: &GTune,
) -> [u32; 32] {
    let area = (ow as f32 * oh as f32) / (iw as f32 * ih as f32);
    let sr = area * area * area;
    let sf = if sr < t.sfcap { sr } else { t.sfcap };
    let mrcp = if t.mhi > t.mlo {
        1.0f32 / (t.mhi - t.mlo)
    } else {
        0.0
    };
    let hsmov = if t.hsmov < 0.0 { t.hscale } else { t.hsmov };
    let mut pc = [0u32; 32];
    pc[0] = (iw as f32).to_bits();
    pc[1] = (ih as f32).to_bits();
    pc[2] = (ow as f32).to_bits();
    pc[3] = (oh as f32).to_bits();
    pc[4] = (1.0f32 / iw as f32).to_bits();
    pc[5] = (1.0f32 / ih as f32).to_bits();
    pc[6] = (1.0f32 / ow as f32).to_bits();
    pc[7] = (1.0f32 / oh as f32).to_bits();
    pc[8] = jx.to_bits();
    pc[9] = jy.to_bits();
    pc[10] = (ow as f32 / iw as f32).to_bits();
    pc[11] = sf.to_bits();
    pc[12] = minlerp.to_bits();
    pc[13] = rst.to_bits();
    pc[14] = 1u32;
    pc[15] = 1u32;
    pc[16] = hmin.to_bits();
    pc[17] = t.motw.to_bits();
    pc[18] = t.boxtol3.to_bits();
    pc[19] = t.boxmotw.to_bits();
    pc[20] = t.hscale.to_bits();
    pc[21] = t.mlo.to_bits();
    pc[22] = mrcp.to_bits();
    pc[23] = hsmov.to_bits();
    pc[24] = t.afmot.to_bits();
    pc[25] = t.bsmov.to_bits();
    pc[26] = t.hcr.to_bits();
    pc[27] = t.mvnear.to_bits();
    pc
}

/// 128-byte push constants for `P_PREP` (`dlss_prep.comp`).
fn build_fsr1_prep_pc(iw: i32, ih: i32, sx: i32, sy: i32) -> [u32; 32] {
    let mut pc = [0u32; 32];
    pc[0] = iw as u32;
    pc[1] = ih as u32;
    pc[2] = sx as u32;
    pc[3] = sy as u32;
    pc[4] = 1u32;
    pc
}

/// 128-byte push constants for `P_EASU` (`dlss_easu.comp`).
fn build_fsr1_easu_pc(
    iw: i32,
    ih: i32,
    ow: i32,
    oh: i32,
    jx: f32,
    jy: f32,
    unjitter: f32,
) -> [u32; 32] {
    let sxr = iw as f32 / ow as f32;
    let syr = ih as f32 / oh as f32;
    let rw = 1.0f32 / iw as f32;
    let rh = 1.0f32 / ih as f32;
    let easu: [f32; 16] = [
        sxr,
        syr,
        0.5 * sxr - 0.5 + jx * unjitter,
        0.5 * syr - 0.5 + jy * unjitter,
        rw,
        rh,
        rw,
        -rh,
        -rw,
        2.0 * rh,
        rw,
        2.0 * rh,
        0.0,
        4.0 * rh,
        0.0,
        0.0,
    ];
    let mut pc = [0u32; 32];
    for (i, v) in easu.iter().enumerate() {
        pc[i] = v.to_bits();
    }
    pc[16] = ow as u32;
    pc[17] = oh as u32;
    pc
}

/// 128-byte push constants for `P_RCAS` (`dlss_rcas.comp`).
fn build_rcas_pc(sharp: f32, ow: i32, oh: i32, enc: i32) -> [u32; 32] {
    let mut pc = [0u32; 32];
    pc[0] = sharp.to_bits();
    pc[4] = ow as u32;
    pc[5] = oh as u32;
    pc[6] = 1u32;
    pc[7] = enc as u32;
    pc
}

const _: () = assert!(size_of::<[u32; 32]>() == 128);

/// Thin Vulkan resource primitives and shared SPIR-V slice table supplied by `vka_dlss.c`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbDlssHost {
    /// Snapdragon GSR2 convert, activate and upscale (gsr2/vka_gsr2_spv.h).
    pub gsr2: [PnVkbSpirv; 3],
    /// Whether `VK_KHR_push_descriptor` is enabled on the device.
    pub push_desc: extern "C" fn() -> bool,
    /// Creates descriptor set layout, pipeline layout, nearest/linear samplers, and the `count` compute pipelines; returns `VkResult`.
    pub init: unsafe extern "C" fn(shaders: *const PnVkbSpirv, count: usize) -> c_int,
    /// Returns `VkFormatProperties::optimalTilingFeatures` for `fmt`.
    pub format_features: extern "C" fn(fmt: i32) -> u32,
    /// Ensures work-image `slot` (`PN_VKB_DLSS_W_*`) is `width` x `height` RGBA16F in `GENERAL`.
    /// Returns 2 when newly allocated & cleared, 1 when reused, or negative `VkResult` on failure.
    pub wimg_get: unsafe extern "C" fn(
        cmd: *mut c_void,
        slot: u32,
        width: u32,
        height: u32,
        view: *mut u64,
        img: *mut u64,
    ) -> c_int,
    /// Records one compute pass: 4 combined image samplers (`inputs[i] == 0` repeats `inputs[0]`; `linear[i] != 0` picks linear sampler),
    /// 2 storage outputs (`o1 == 0` repeats `o0`), 128-byte push constants, dispatch `(width + 7) / 8` x `(height + 7) / 8`, dynamic invalidate, barrier.
    pub dpass: unsafe extern "C" fn(
        cmd: *mut c_void,
        pipe: c_int,
        inputs: *const u64,
        linear: *const u8,
        o0: u64,
        o1: u64,
        pc: *const u32,
        width: u32,
        height: u32,
    ),
    /// Records the final 1:1 nearest blit from `src_img` `(0,0,ow,oh)` into `dst` `(dx,dy,ow,oh)` at level `dst_level`, followed by a barrier.
    pub blit: unsafe extern "C" fn(
        cmd: *mut c_void,
        src_img: u64,
        dst: *mut PnTexImg,
        dst_level: u32,
        dx: i32,
        dy: i32,
        ow: i32,
        oh: i32,
    ),
    /// Records a replay barrier (`vka_barrier`).
    pub barrier: unsafe extern "C" fn(cmd: *mut c_void),
    /// Returns a sampled 2D `VkImageView` of `img` in `fmt` (or the image's own view format when 0), or 0 if not sampleable.
    pub src_view:
        unsafe extern "C" fn(img: *mut PnTexImg, level: u32, aspect: u32, fmt: i32) -> u64,
    /// Resolves a texture's live `vka_img *` (`vka_tex_get`), or null if none.
    pub tex_image:
        unsafe extern "C" fn(tex: *const PnNvnTexture, cmd: *mut c_void) -> *mut PnTexImg,
}

trait DlssLog {
    fn log(&self, line: &str);
    fn red(&self, line: &str);
    fn red_once(&self, flag: &AtomicI32, line: impl FnOnce() -> String);
}

struct ExecDlssLog;

impl DlssLog for ExecDlssLog {
    fn log(&self, line: &str) {
        if let Some(h) = exec_host() {
            h.log(line.to_owned());
        }
    }

    fn red(&self, line: &str) {
        if let Some(h) = exec_host() {
            h.red(line.to_owned());
        }
    }

    fn red_once(&self, flag: &AtomicI32, line: impl FnOnce() -> String) {
        if let Some(h) = exec_host() {
            h.red_once(flag, line);
        }
    }
}

struct DlssState {
    state: i32,
    blit_ok: bool,
    blit_fmt: i32,
    m: usize,
    hc: usize,
    lmode: i32,
    n: u64,
    lsig: [f32; 20],
}

impl DlssState {
    const fn new() -> Self {
        Self {
            state: 0,
            blit_ok: false,
            blit_fmt: 0,
            m: 0,
            hc: 0,
            lmode: 0,
            n: 0,
            lsig: [0.0; 20],
        }
    }

    fn ready(&mut self, host: &PnVkbDlssHost, log: &impl DlssLog) -> bool {
        if self.state != 0 {
            return self.state > 0;
        }
        self.state = -1;
        if !(host.push_desc)() {
            log.red("DLSS stand-in: no push descriptors: the bilinear blit instead");
            return false;
        }
        let shaders = dlss_shaders(host.gsr2);
        // SAFETY: init consumes the table synchronously and all shader words are static.
        let r = unsafe { (host.init)(shaders.as_ptr(), shaders.len()) };
        if r != 0 {
            log.red(&format!(
                "DLSS stand-in: pipelines {r}: the bilinear blit instead"
            ));
            return false;
        }
        let features = (host.format_features)(R16G16B16A16_SFLOAT);
        if features & FEAT_STORAGE_IMAGE == 0 || features & FEAT_BLIT_SRC == 0 {
            log.red("DLSS stand-in: RGBA16F is no storage image / blit source here: the bilinear blit instead");
            return false;
        }
        log.log("DLSS stand-in: FSR 1 and Snapdragon GSR2 3-pass pipelines ready (GSR2: BSD-3-Clause, engine/gfx/vk_android/gsr2/LICENSE)");
        self.state = 1;
        true
    }

    fn blit_dst_ok(&mut self, host: &PnVkbDlssHost, fmt: i32, log: &impl DlssLog) -> bool {
        if self.blit_fmt != fmt {
            let features = (host.format_features)(fmt);
            self.blit_fmt = fmt;
            self.blit_ok = features & FEAT_BLIT_DST != 0;
            if !self.blit_ok {
                log.red(&format!(
                    "DLSS stand-in: the output's VkFormat {fmt} is no blit destination: the bilinear blit instead"
                ));
            }
        }
        self.blit_ok
    }

    fn wimg_get(
        host: &PnVkbDlssHost,
        cmd: *mut c_void,
        slot: u32,
        w: u32,
        h: u32,
        log: &impl DlssLog,
    ) -> Option<(i32, u64, u64)> {
        static SAID: AtomicI32 = AtomicI32::new(0);
        let (mut view, mut img) = (0u64, 0u64);
        // SAFETY: `cmd` is the active command buffer; `view` and `img` are valid out pointers.
        let rc = unsafe { (host.wimg_get)(cmd, slot, w, h, &mut view, &mut img) };
        if rc <= 0 {
            log.red_once(&SAID, || format!("DLSS stand-in: work image {w}x{h}: {rc}"));
            return None;
        }
        Some((rc, view, img))
    }

    #[allow(clippy::too_many_arguments)]
    fn scale(
        &mut self,
        host: &PnVkbDlssHost,
        cmd: *mut c_void,
        input: u64,
        sx: i32,
        sy: i32,
        iw: i32,
        ih: i32,
        tw: u32,
        th: u32,
        d: *mut PnTexImg,
        dl: u32,
        dx: i32,
        dy: i32,
        ow: i32,
        oh: i32,
        enc: i32,
        log: &impl DlssLog,
    ) -> bool {
        if input == 0 || !self.ready(host, log) {
            return false;
        }
        // SAFETY: `d` is a live destination image.
        let (d_kind, d_vk) = unsafe { ((*d).f.kind, (*d).f.vk) };
        if d_kind != 0 || !self.blit_dst_ok(host, d_vk, log) {
            return false;
        }
        let Some((_, r_view, r_img)) =
            Self::wimg_get(host, cmd, PN_VKB_DLSS_W_R, ow as u32, oh as u32, log)
        else {
            return false;
        };
        // SAFETY: `cmd` is the active command buffer; `r_view`, `r_img`, and `d` are live.
        unsafe {
            (host.barrier)(cmd);
            let pc = build_copy_pc(sx, sy, iw, ih, tw, th, ow, oh, enc);
            let inputs = [input, 0, 0, 0];
            let linear = [1u8, 0, 0, 0];
            (host.dpass)(
                cmd,
                PN_VKB_DLSS_PIPE_COPY as c_int,
                inputs.as_ptr(),
                linear.as_ptr(),
                r_view,
                0,
                pc.as_ptr(),
                ow as u32,
                oh as u32,
            );
            (host.blit)(cmd, r_img, d, dl, dx, dy, ow, oh);
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn run(
        &mut self,
        host: &PnVkbDlssHost,
        live: Option<&PnLiveControls>,
        cmd: *mut c_void,
        o: &PDlss,
        mut mode: i32,
        s: *mut PnTexImg,
        sl: u32,
        sfmt: i32,
        sx: i32,
        sy: i32,
        iw: i32,
        ih: i32,
        d: *mut PnTexImg,
        dl: u32,
        enc: i32,
        dx: i32,
        dy: i32,
        ow: i32,
        oh: i32,
        log: &impl DlssLog,
    ) -> i32 {
        static SAID_DST: AtomicI32 = AtomicI32::new(0);
        static SAID_CV: AtomicI32 = AtomicI32::new(0);
        static SAID_GUIDE: AtomicI32 = AtomicI32::new(0);
        static SAID_RECT: AtomicI32 = AtomicI32::new(0);

        if !(2..=3).contains(&mode) || !self.ready(host, log) {
            return 0;
        }
        // SAFETY: `d` and `s` are live images.
        let (d_kind, d_vk, s_vk, s_w, s_h) =
            unsafe { ((*d).f.kind, (*d).f.vk, (*s).f.vk, (*s).w, (*s).h) };
        if d_kind != 0 {
            log.red_once(&SAID_DST, || {
                format!("DLSS stand-in: an integer or depth output (VkFormat {d_vk}): the bilinear path instead")
            });
            return 0;
        }
        if !self.blit_dst_ok(host, d_vk, log) {
            return 0;
        }
        // SAFETY: `s` is a live colour image.
        let cv = unsafe { (host.src_view)(s, sl, ASPECT_COLOR, sfmt) };
        if cv == 0 {
            log.red_once(&SAID_CV, || {
                format!("DLSS stand-in: no sampled view of the input colour (VkFormat {s_vk}): the bilinear blit instead")
            });
            return 0;
        }

        let ctl = read_controls(live);
        let jx = o.jitter[0] * ctl.jsx;
        let jy = o.jitter[1] * ctl.jsy;
        let mut how = "";
        let mut r_img_out = 0u64;

        if mode == GSR2 {
            let dt = o.tex[DLSS_DEPTH as usize] as *const PnNvnTexture;
            let mt = o.tex[DLSS_MOTION as usize] as *const PnNvnTexture;
            // SAFETY: null or live texture pointers from the record.
            let di = if !dt.is_null() {
                unsafe { (host.tex_image)(dt, cmd) }
            } else {
                null_mut()
            };
            let mi = if !mt.is_null() {
                unsafe { (host.tex_image)(mt, cmd) }
            } else {
                null_mut()
            };
            let dv = if !di.is_null() {
                // SAFETY: `di` is a live image.
                let img = unsafe { &*di };
                if img.aspect & ASPECT_DEPTH != 0 {
                    image_level(img, 0)
                        .map_or(0, |lv| unsafe { (host.src_view)(di, lv, ASPECT_DEPTH, 0) })
                } else {
                    0
                }
            } else {
                0
            };
            let mv = if !mi.is_null() {
                // SAFETY: `mi` is a live image.
                let img = unsafe { &*mi };
                if img.aspect & ASPECT_COLOR != 0 {
                    image_level(img, 0)
                        .map_or(0, |lv| unsafe { (host.src_view)(mi, lv, ASPECT_COLOR, 0) })
                } else {
                    0
                }
            } else {
                0
            };
            if dv == 0 || mv == 0 {
                log.red_once(&SAID_GUIDE, || {
                    format!(
                        "DLSS stand-in: GSR2 without a sampled depth ({}) or motion ({}) image: FSR 1 instead",
                        if dv != 0 { "ok" } else { "none" },
                        if mv != 0 { "ok" } else { "none" }
                    )
                });
                mode = FSR1;
            } else {
                if o.base[DLSS_DEPTH as usize] != [0, 0] || o.base[DLSS_MOTION as usize] != [0, 0] {
                    log.red_once(&SAID_RECT, || {
                        "DLSS stand-in: depth / motion rectangles away from the origin: read from the origin".into()
                    });
                }
                let (rw, rh, out_w, out_h) = (iw as u32, ih as u32, ow as u32, oh as u32);
                let Some((_, ycc_v, _)) = Self::wimg_get(host, cmd, PN_VKB_DLSS_W_YCC, rw, rh, log)
                else {
                    return 0;
                };
                let Some((_, mdc_v, _)) = Self::wimg_get(host, cmd, PN_VKB_DLSS_W_MDC, rw, rh, log)
                else {
                    return 0;
                };
                let mut f = false;
                let mut mda_v = [0u64; 2];
                let mut luma_v = [0u64; 2];
                let mut h_v = [0u64; 2];
                for k in 0..2 {
                    let Some((g, v, _)) =
                        Self::wimg_get(host, cmd, PN_VKB_DLSS_W_MDA0 + k as u32, rw, rh, log)
                    else {
                        return 0;
                    };
                    f |= g == 2;
                    mda_v[k] = v;
                    let Some((g, v, _)) =
                        Self::wimg_get(host, cmd, PN_VKB_DLSS_W_LUMA0 + k as u32, rw, rh, log)
                    else {
                        return 0;
                    };
                    f |= g == 2;
                    luma_v[k] = v;
                    let Some((g, v, _)) =
                        Self::wimg_get(host, cmd, PN_VKB_DLSS_W_H0 + k as u32, out_w, out_h, log)
                    else {
                        return 0;
                    };
                    f |= g == 2;
                    h_v[k] = v;
                }
                let Some((_, e_v, _)) =
                    Self::wimg_get(host, cmd, PN_VKB_DLSS_W_E, out_w, out_h, log)
                else {
                    return 0;
                };
                let Some((_, r_v, r_i)) =
                    Self::wimg_get(host, cmd, PN_VKB_DLSS_W_R, out_w, out_h, log)
                else {
                    return 0;
                };
                r_img_out = r_i;
                if self.lmode != GSR2 {
                    f = true;
                }
                // SAFETY: `cmd` is the active command buffer.
                unsafe { (host.barrier)(cmd) };
                if self.lmode != GSR2 {
                    // SAFETY: `di` and `mi` are non-null live images.
                    let (d_fmt, d_w, d_h) = unsafe { ((*di).f.vk, (*di).w, (*di).h) };
                    let (m_fmt, m_w, m_h) = unsafe { ((*mi).f.vk, (*mi).w, (*mi).h) };
                    let flags = if o.flags == 0 {
                        "0".to_owned()
                    } else {
                        format!("{:#x}", o.flags)
                    };
                    log.log(&format!(
                        "DLSS stand-in: GSR2 depth VkFormat {d_fmt} {d_w}x{d_h}, motion VkFormat {m_fmt} {m_w}x{m_h}, colour VkFormat {s_vk} {s_w}x{s_h}, mv scale {:.1} {:.1}, flags {flags}",
                        o.mv[0], o.mv[1]
                    ));
                }
                let (ti, cl, tune, _hsmov) = resolve_gsr2_tune(&ctl);
                let sig = gsr2_sig(&ctl, ti, cl, &tune);
                if !sig_bits_eq(&sig, &self.lsig) || self.lmode != GSR2 {
                    self.lsig = sig;
                    log.log(&format!(
                        "DLSS stand-in: GSR2 3-pass, tune {} (clarity {cl}; motw {:.2} boxmotw {:.2} bsmov {:.2} hscale {:.2} boxtol {:.2} ramp {:.0}..{:.0} hcr {:.0} sfcap {:.0} vrej {:.2}/{:.2}/{:.2} mvnear {:.0}), RCAS {:.0}, signs: motion {:+.0}, jitter x {:+.0} y {:+.0}; Kfov {:.2}, min lerp {:.2}, hmin {:.2}",
                        tune.name,
                        tune.motw,
                        tune.boxmotw,
                        tune.bsmov,
                        tune.hscale,
                        tune.boxtol3,
                        tune.mlo,
                        tune.mhi,
                        tune.hcr,
                        tune.sfcap,
                        tune.vrej,
                        tune.vlo,
                        tune.vk,
                        tune.mvnear,
                        ctl.sharp * 100.0,
                        ctl.mv_sign,
                        ctl.jsx,
                        ctl.jsy,
                        ctl.kfov,
                        ctl.minlerp,
                        ctl.hmin
                    ));
                }
                let rst = if o.reset != 0 || f { 1.0 } else { 0.0 };
                let pc3 = build_gsr2_pc3(iw, ih, sx, sy, o.mv, ctl.mv_sign, ctl.kfov, rst, &tune);
                let m = self.m ^ 1;
                let near4 = [0u8; 4];
                // SAFETY: all views and `cmd` are live.
                unsafe {
                    let in_conv = [dv, cv, mv, dv];
                    (host.dpass)(
                        cmd,
                        PN_VKB_DLSS_PIPE_GCONV as c_int,
                        in_conv.as_ptr(),
                        near4.as_ptr(),
                        ycc_v,
                        mda_v[m],
                        pc3.as_ptr(),
                        rw,
                        rh,
                    );
                    let in_act = [luma_v[m ^ 1], mda_v[m], ycc_v, mda_v[m ^ 1]];
                    (host.dpass)(
                        cmd,
                        PN_VKB_DLSS_PIPE_GACT as c_int,
                        in_act.as_ptr(),
                        near4.as_ptr(),
                        mdc_v,
                        luma_v[m],
                        pc3.as_ptr(),
                        rw,
                        rh,
                    );
                }
                self.m = m;
                let cur = self.hc ^ 1;
                let pc1 = build_gsr2_pc1(iw, ih, ow, oh, jx, jy, ctl.minlerp, rst, ctl.hmin, &tune);
                let up_lin = [1u8, 1, 0, 0];
                // SAFETY: all views and `cmd` are live.
                unsafe {
                    let in_up = [h_v[self.hc], mdc_v, ycc_v, ycc_v];
                    (host.dpass)(
                        cmd,
                        PN_VKB_DLSS_PIPE_GUP as c_int,
                        in_up.as_ptr(),
                        up_lin.as_ptr(),
                        h_v[cur],
                        e_v,
                        pc1.as_ptr(),
                        out_w,
                        out_h,
                    );
                    let pc_rcas = build_rcas_pc(ctl.sharp, ow, oh, enc);
                    let in_rcas = [e_v, 0, 0, 0];
                    (host.dpass)(
                        cmd,
                        PN_VKB_DLSS_PIPE_RCAS as c_int,
                        in_rcas.as_ptr(),
                        near4.as_ptr(),
                        r_v,
                        0,
                        pc_rcas.as_ptr(),
                        out_w,
                        out_h,
                    );
                }
                self.hc = cur;
                how = "GSR2 3-pass + RCAS";
            }
        }

        if mode == FSR1 {
            let (rw, rh, out_w, out_h) = (iw as u32, ih as u32, ow as u32, oh as u32);
            let Some((_, t_v, _)) = Self::wimg_get(host, cmd, PN_VKB_DLSS_W_T, rw, rh, log) else {
                return 0;
            };
            let Some((_, e_v, _)) = Self::wimg_get(host, cmd, PN_VKB_DLSS_W_E, out_w, out_h, log)
            else {
                return 0;
            };
            let Some((_, r_v, r_i)) = Self::wimg_get(host, cmd, PN_VKB_DLSS_W_R, out_w, out_h, log)
            else {
                return 0;
            };
            r_img_out = r_i;
            // SAFETY: `cmd` is the active command buffer.
            unsafe { (host.barrier)(cmd) };
            let un = ctl.unjitter;
            if self.lmode != FSR1
                || self.lsig[8] != un
                || self.lsig[7] != ctl.sharp
                || self.lsig[1] != ctl.jsx
                || self.lsig[2] != ctl.jsy
            {
                self.lsig[8] = un;
                self.lsig[7] = ctl.sharp;
                self.lsig[1] = ctl.jsx;
                self.lsig[2] = ctl.jsy;
                log.log(&format!(
                    "DLSS stand-in: FSR 1 (EASU + RCAS {:.0}), un-jitter x{un:.2} (jitter signs x {:+.0} y {:+.0})",
                    ctl.sharp * 100.0,
                    ctl.jsx,
                    ctl.jsy
                ));
            }
            let pp = build_fsr1_prep_pc(iw, ih, sx, sy);
            let pe = build_fsr1_easu_pc(iw, ih, ow, oh, jx, jy, un);
            let pr = build_rcas_pc(ctl.sharp, ow, oh, enc);
            let near4 = [0u8; 4];
            let easu_lin = [1u8, 0, 0, 0];
            // SAFETY: all views and `cmd` are live.
            unsafe {
                let in_prep = [cv, 0, 0, 0];
                (host.dpass)(
                    cmd,
                    PN_VKB_DLSS_PIPE_PREP as c_int,
                    in_prep.as_ptr(),
                    near4.as_ptr(),
                    t_v,
                    0,
                    pp.as_ptr(),
                    rw,
                    rh,
                );
                let in_easu = [t_v, 0, 0, 0];
                (host.dpass)(
                    cmd,
                    PN_VKB_DLSS_PIPE_EASU as c_int,
                    in_easu.as_ptr(),
                    easu_lin.as_ptr(),
                    e_v,
                    0,
                    pe.as_ptr(),
                    out_w,
                    out_h,
                );
                let in_rcas = [e_v, 0, 0, 0];
                (host.dpass)(
                    cmd,
                    PN_VKB_DLSS_PIPE_RCAS as c_int,
                    in_rcas.as_ptr(),
                    near4.as_ptr(),
                    r_v,
                    0,
                    pr.as_ptr(),
                    out_w,
                    out_h,
                );
            }
            how = "FSR 1 EASU + RCAS";
        }

        // SAFETY: `r_img_out` and `d` are live images, `cmd` is the active command buffer.
        unsafe { (host.blit)(cmd, r_img_out, d, dl, dx, dy, ow, oh) };
        self.lmode = mode;
        self.n += 1;
        if self.n == 1 || (self.n.is_power_of_two() && self.n <= 4096) || self.n % 18000 == 0 {
            log.log(&format!(
                "DLSS stand-in ({how}): {iw}x{ih} → {ow}x{oh}, reset {}, jitter {:.3} {:.3} ({} evaluations)",
                o.reset, o.jitter[0], o.jitter[1], self.n
            ));
        }
        mode
    }
}

static DLSS: Mutex<DlssState> = Mutex::new(DlssState::new());

/// Initializes the DLSS stand-in pipelines if not already done; returns 1 when ready, 0 otherwise.
///
/// # Safety
///
/// `h` points to valid Vulkan primitives and static SPIR-V descriptors for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_upscale_ready(h: *const PnVkbDlssHost) -> c_int {
    // SAFETY: as documented.
    let Some(h) = (unsafe { h.as_ref() }) else {
        return 0;
    };
    let mut state = DLSS.lock().unwrap_or_else(PoisonError::into_inner);
    c_int::from(state.ready(h, &ExecDlssLog))
}

/// Bilinear scaling copy with optional sRGB encoding through work image `r`; returns 1 on success, 0 otherwise.
///
/// # Safety
///
/// `h` points to valid Vulkan primitives, `cmd` is the active command buffer outside a render pass, and `d` is a live destination image.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_upscale_scale(
    h: *const PnVkbDlssHost,
    cmd: *mut c_void,
    input: u64,
    sx: c_int,
    sy: c_int,
    iw: c_int,
    ih: c_int,
    tw: u32,
    th: u32,
    d: *mut PnTexImg,
    dl: u32,
    dx: c_int,
    dy: c_int,
    ow: c_int,
    oh: c_int,
    enc: c_int,
) -> c_int {
    // SAFETY: as documented.
    let Some(h) = (unsafe { h.as_ref() }) else {
        return 0;
    };
    if d.is_null() {
        return 0;
    }
    let mut state = DLSS.lock().unwrap_or_else(PoisonError::into_inner);
    c_int::from(state.scale(
        h,
        cmd,
        input,
        sx,
        sy,
        iw,
        ih,
        tw,
        th,
        d,
        dl,
        dx,
        dy,
        ow,
        oh,
        enc,
        &ExecDlssLog,
    ))
}

/// Runs the DLSS stand-in upscaler (`mode` 2 = FSR 1, 3 = Snapdragon GSR2 3-pass); returns the mode executed or 0.
///
/// # Safety
///
/// `h` points to valid Vulkan primitives, `cmd` is the active command buffer outside a render pass, `o` is a live `PDlss`, and `s`/`d` are live images.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_upscale_run(
    h: *const PnVkbDlssHost,
    cmd: *mut c_void,
    o: *const c_void,
    mode: c_int,
    s: *mut PnTexImg,
    sl: u32,
    sfmt: i32,
    sx: c_int,
    sy: c_int,
    iw: c_int,
    ih: c_int,
    d: *mut PnTexImg,
    dl: u32,
    enc: c_int,
    dx: c_int,
    dy: c_int,
    ow: c_int,
    oh: c_int,
) -> c_int {
    // SAFETY: as documented.
    let (Some(h), Some(o)) = (unsafe { h.as_ref() }, unsafe { o.cast::<PDlss>().as_ref() }) else {
        return 0;
    };
    if s.is_null() || d.is_null() {
        return 0;
    }
    let live = exec_host().and_then(|eh| eh.live());
    let mut state = DLSS.lock().unwrap_or_else(PoisonError::into_inner);
    state.run(
        h,
        live,
        cmd,
        o,
        mode,
        s,
        sl,
        sfmt,
        sx,
        sy,
        iw,
        ih,
        d,
        dl,
        enc,
        dx,
        dy,
        ow,
        oh,
        &ExecDlssLog,
    )
}

// ---------------------------------------------------------------------------
// FSR 3.1 temporal upscaler orchestration (resource sizing, pyramid/mip counts,
// history/frame/jitter/exposure/reset state, recreate triggers, UBO packing,
// Lanczos-2 LUT, wave/quad selection, and dispatch workgroup planning) moved
// from C. The replay records the Vulkan work in diag/host/fsr3.rs.
// The SDK shader headers are converted to Rust arrays at build time.
// ---------------------------------------------------------------------------

/// `VK_IMAGE_USAGE_TRANSFER_DST_BIT`.
const USAGE_TRANSFER_DST: u32 = 0x0000_0002;
/// `VK_IMAGE_USAGE_STORAGE_BIT`.
const USAGE_STORAGE: u32 = 0x0000_0008;
/// `VK_FORMAT_FEATURE_STORAGE_IMAGE_ATOMIC_BIT`.
const FEAT_STORAGE_IMAGE_ATOMIC: u32 = 0x0000_0004;

/// FSR 3.1 compute pass indices (matching `KINDS` and `shaders` in `diag/fsr3_shaders.rs`).
pub const PN_VKB_FSR3_PASS_PREP: usize = 0;
pub const PN_VKB_FSR3_PASS_LUMA: usize = 1;
pub const PN_VKB_FSR3_PASS_SCP: usize = 2;
pub const PN_VKB_FSR3_PASS_SC: usize = 3;
pub const PN_VKB_FSR3_PASS_REACT: usize = 4;
pub const PN_VKB_FSR3_PASS_INSTAB: usize = 5;
pub const PN_VKB_FSR3_PASS_ACC: usize = 6;
pub const PN_VKB_FSR3_PASS_ACCS: usize = 7;
pub const PN_VKB_FSR3_PASS_RCAS: usize = 8;
pub const PN_VKB_FSR3_NPASS: usize = 9;

/// Minimum mip levels allocated in the FSR 3.1 SPD pyramid texture.
pub const PN_VKB_FSR3_SPD_STORED_MIPS: u32 = 6;
/// Maximum mip count written into `cbSPD`.
const FSR3_SPD_MAX_MIPS: u32 = 12;
/// One constant block per UBO slot (Adreno's `minUniformBufferOffsetAlignment` is 64).
pub const PN_VKB_FSR3_SLOT: u32 = 256;
/// Constant-buffer bytes per evaluation: `cbFSR3Upscaler`, `cbSPD`, `cbRCAS`.
pub const PN_VKB_FSR3_FRAME: u32 = 3 * PN_VKB_FSR3_SLOT;
/// Maximum FSR 3.1 evaluations kept in flight in the constant-buffer ring.
pub const PN_VKB_FSR3_RING: u32 = 16;
/// Byte offset of the 128-entry Lanczos-2 upload table after the constant-buffer ring.
pub const PN_VKB_FSR3_LUT_OFF: u32 = PN_VKB_FSR3_RING * PN_VKB_FSR3_FRAME;
/// Number of `i16` entries in the FSR 3.1 Lanczos-2 filter LUT.
pub const PN_VKB_FSR3_LUT_LEN: usize = 128;
/// Maximum number of compute dispatches in one FSR 3.1 evaluation (8 with sharpening on).
pub const PN_VKB_FSR3_MAX_DISPATCHES: usize = 8;

/// Internal FSR 3.1 storage image formats checked against device capabilities before setup.
const FSR3_STORAGE_FMTS: [i32; 8] = [
    R8_UNORM,
    R16_SFLOAT,
    R8G8B8A8_UNORM,
    R16G16B16A16_SFLOAT,
    R16G16_SFLOAT,
    R32_SFLOAT,
    R32_UINT,
    R32G32B32A32_SFLOAT,
];

/// `cbFSR3Upscaler` uniform block (std140, 148 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PnVkbFsr3Consts {
    pub render_size: [i32; 2],
    pub previous_render_size: [i32; 2],
    pub upscale_size: [i32; 2],
    pub previous_upscale_size: [i32; 2],
    pub max_render_size: [i32; 2],
    pub max_upscale_size: [i32; 2],
    pub device_to_view_depth: [f32; 4],
    pub jitter: [f32; 2],
    pub previous_jitter: [f32; 2],
    pub motion_vector_scale: [f32; 2],
    pub downscale_factor: [f32; 2],
    pub motion_vector_jitter_cancellation: [f32; 2],
    pub tan_half_fov: f32,
    pub jitter_phase_count: f32,
    pub delta_time: f32,
    pub delta_pre_exposure: f32,
    pub view_space_to_meters: f32,
    pub frame_index: f32,
    pub velocity_factor: f32,
    pub reactiveness_scale: f32,
    pub shading_change_scale: f32,
    pub accumulation_added_per_frame: f32,
    pub min_disocclusion_accumulation: f32,
}

const _: () = assert!(size_of::<PnVkbFsr3Consts>() == 148);

/// `cbSPD` uniform block (24 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbFsr3Spd {
    pub mips: u32,
    pub num_work_groups: u32,
    pub work_group_offset: [u32; 2],
    pub render_size: [u32; 2],
}

const _: () = assert!(size_of::<PnVkbFsr3Spd>() == 24);

/// One scheduled FSR 3.1 compute pass and its workgroup dimensions `(gx, gy, 1)`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbFsr3Dispatch {
    pub pass: u32,
    pub gx: u32,
    pub gy: u32,
}

/// Pure inputs for one FSR 3.1 evaluation (no Vulkan handles).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbFsr3EvalInput {
    pub src_x: i32,
    pub src_y: i32,
    pub rw: u32,
    pub rh: u32,
    pub src_w: u32,
    pub src_h: u32,
    pub src_aspect: u32,
    pub src_samples: u32,
    pub src_base: u32,

    pub dst_x: i32,
    pub dst_y: i32,
    pub ow: u32,
    pub oh: u32,
    pub dst_w: u32,
    pub dst_h: u32,
    pub dst_aspect: u32,
    pub dst_samples: u32,
    pub dst_base: u32,
    pub dst_vk_fmt: i32,
    pub dst_usage: u32,
    pub dst_fmt_features: u32,

    pub depth_w: u32,
    pub depth_h: u32,
    pub depth_aspect: u32,
    pub depth_samples: u32,

    pub motion_w: u32,
    pub motion_h: u32,

    pub enc: c_int,
    pub dlss_ready: bool,
    pub reset: u32,
    pub jitter: [f32; 2],
    pub mv: [f32; 2],

    /// Monotonic timestamp in nanoseconds (`CLOCK_MONOTONIC`).
    pub now_ns: u64,
    /// Currently allocated resource metadata (`has_res == false` before first allocation).
    pub has_res: bool,
    pub cur_rw: u32,
    pub cur_rh: u32,
    pub cur_uw: u32,
    pub cur_uh: u32,
    pub cur_out_fmt: i32,
    pub cur_has_out: bool,
}

/// Output sizing and recreation decision resolved before Vulkan views or resources are created.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbFsr3Target {
    pub uw: u32,
    pub uh: u32,
    pub ow: u32,
    pub oh: u32,
    pub out_fmt: i32,
    pub direct: bool,
    pub scaled: bool,
    pub recreate: bool,
    pub spd_levels: u32,
}

/// Full per-evaluation FSR 3.1 execution plan returned to `diag/host/fsr3.rs`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PnVkbFsr3Plan {
    pub first: bool,
    pub reset: bool,
    pub parity: u32,
    pub prev_parity: u32,
    pub sharpen: bool,
    pub ubo_off: u32,
    pub dispatch_count: u32,
    pub dispatches: [PnVkbFsr3Dispatch; PN_VKB_FSR3_MAX_DISPATCHES],
    pub consts: PnVkbFsr3Consts,
    pub spd: PnVkbFsr3Spd,
    pub rcas: [u32; 4],
}

/// Result status codes returned by `pn_vkb_fsr3_resolve_target`.
pub const PN_VKB_FSR3_TARGET_OK: c_int = 0;
pub const PN_VKB_FSR3_TARGET_BAD_GEOMETRY: c_int = 1;
pub const PN_VKB_FSR3_TARGET_BAD_FORMAT: c_int = 2;
pub const PN_VKB_FSR3_TARGET_NO_TRANSFER_DST: c_int = 3;

/// Live control snapshot read by one FSR 3.1 evaluation.
#[derive(Clone, Copy, Debug)]
struct Fsr3Controls {
    out_w: u32,
    out_h: u32,
    debug_reset: bool,
    jx: f32,
    jy: f32,
    mx: f32,
    my: f32,
    sharp: f32,
}

impl Default for Fsr3Controls {
    fn default() -> Self {
        Self {
            out_w: 0,
            out_h: 0,
            debug_reset: false,
            jx: 1.0,
            jy: 1.0,
            mx: 1.0,
            my: 1.0,
            sharp: 0.5,
        }
    }
}

fn read_fsr3_controls(live: Option<&PnLiveControls>) -> Fsr3Controls {
    let Some(l) = live else {
        return Fsr3Controls::default();
    };
    Fsr3Controls {
        out_w: l.fsr3_out_w.load(Relaxed),
        out_h: l.fsr3_out_h.load(Relaxed),
        debug_reset: l.upscale_debug_reset.load(Relaxed) != 0,
        jx: l.upscale_debug_jx.load(Relaxed) as f32,
        jy: l.upscale_debug_jy.load(Relaxed) as f32,
        mx: l.upscale_debug_mx.load(Relaxed) as f32,
        my: l.upscale_debug_my.load(Relaxed) as f32,
        sharp: f32::from_bits(l.fsr3_sharp_bits.load(Relaxed)),
    }
}

/// Pure SPD pyramid storage mip count: `max(floor(log2(max(rw/2, rh/2))) + 1, 6)`.
fn fsr3_spd_storage_levels(rw: u32, rh: u32) -> u32 {
    let hw = rw / 2;
    let hh = rh / 2;
    let m = hw.max(hh);
    let mut levels = 1u32;
    while (1u64 << levels) <= u64::from(m) {
        levels += 1;
    }
    levels.max(PN_VKB_FSR3_SPD_STORED_MIPS)
}

/// Pure SPD `cbSPD.mips` count: `min(floor(log2(max(rw, rh))), 12)`.
fn fsr3_spd_mips(rw: u32, rh: u32) -> u32 {
    let mx = rw.max(rh);
    let mut mips = 0u32;
    while (2u64 << mips) <= u64::from(mx) {
        mips += 1;
    }
    mips.min(FSR3_SPD_MAX_MIPS)
}

/// Pure `DM_VK_FSR3_WAVE` / HAL default / subgroup capability check for quad-shuffle SPD pyramids.
fn fsr3_use_wave_quads(
    wave_cfg: i32,
    hal_wave_default: bool,
    has_quad_ops: bool,
    has_compute_stage: bool,
) -> bool {
    let wave_on = if wave_cfg < 0 {
        hal_wave_default
    } else {
        wave_cfg != 0
    };
    has_quad_ops && has_compute_stage && wave_on
}

/// IEEE-754 binary32 to binary16 conversion (round-to-nearest-even), matching C's `_Float16` cast.
fn f32_to_f16_bits(f: f32) -> u16 {
    let bits = f.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x007f_ffff;
    if exp == 0xff {
        return if mant == 0 {
            sign | 0x7c00
        } else {
            sign | 0x7c00 | ((mant >> 13) as u16).max(1)
        };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = mant | 0x0080_0000;
        let shift = (14 - e) as u32;
        let mut h = (m >> shift) as u16;
        let rem = m & ((1u32 << shift) - 1);
        let half = 1u32 << (shift - 1);
        if rem > half || (rem == half && (h & 1) != 0) {
            h += 1;
        }
        return sign | h;
    }
    let mut h = ((e as u16) << 10) | ((mant >> 13) as u16);
    let rem = mant & 0x1fff;
    if rem > 0x1000 || (rem == 0x1000 && (h & 1) != 0) {
        h += 1;
    }
    sign | h
}

/// Fills FSR 3.1's 128-entry Lanczos-2 filter LUT (`fsr3upscalerCreate`).
fn fsr3_fill_lut(out: &mut [i16]) {
    for (i, slot) in out.iter_mut().take(PN_VKB_FSR3_LUT_LEN).enumerate() {
        let x = 2.0f32 * (i as f32) / 127.0f32;
        let px = std::f32::consts::PI * x;
        let y = if x.abs() < f32::EPSILON {
            1.0f32
        } else {
            (px.sin() / px) * ((0.5f32 * px).sin() / (0.5f32 * px))
        };
        *slot = (y * 32767.0f32).round() as i16;
    }
}

/// Validates FSR 3.1 evaluation inputs, picks output format & live `DM_VK_FSR3_OUT` sizing, and
/// determines direct/scaled/recreate flags and SPD mip depth.
fn fsr3_resolve_target(
    inp: &PnVkbFsr3EvalInput,
    ctl: &Fsr3Controls,
) -> Result<PnVkbFsr3Target, c_int> {
    let (rw, rh, ow, oh) = (inp.rw, inp.rh, inp.ow, inp.oh);
    let dst_end_x = (inp.dst_x as i64) + i64::from(ow);
    let dst_end_y = (inp.dst_y as i64) + i64::from(oh);
    // The half-resolution SPD image needs six distinct mip views, even for a tiny input.
    let min_side = 1 << PN_VKB_FSR3_SPD_STORED_MIPS;
    if rw == 0
        || rh == 0
        || rw.max(rh) < min_side
        || inp.src_x != 0
        || inp.src_y != 0
        || rw != inp.src_w
        || rh != inp.src_h
        || inp.depth_w != rw
        || inp.depth_h != rh
        || inp.motion_w != rw
        || inp.motion_h != rh
        || inp.src_aspect != ASPECT_COLOR
        || inp.dst_aspect != ASPECT_COLOR
        || (inp.depth_aspect & ASPECT_DEPTH) == 0
        || inp.src_samples != 1
        || inp.dst_samples != 1
        || inp.depth_samples != 1
        || inp.src_base != 0
        || inp.dst_base != 0
        || inp.dst_x < 0
        || inp.dst_y < 0
        || ow < rw
        || oh < rh
        || dst_end_x > i64::from(inp.dst_w)
        || dst_end_y > i64::from(inp.dst_h)
    {
        return Err(PN_VKB_FSR3_TARGET_BAD_GEOMETRY);
    }

    let enc = inp.enc != 0;
    let fmt_ok = if enc {
        inp.dlss_ready
    } else {
        inp.dst_fmt_features & FEAT_STORAGE_IMAGE != 0
    };
    if !fmt_ok {
        return Err(PN_VKB_FSR3_TARGET_BAD_FORMAT);
    }

    let out_fmt = if enc {
        R16G16B16A16_SFLOAT
    } else {
        inp.dst_vk_fmt
    };
    let blit_flags = FEAT_BLIT_SRC | FEAT_BLIT_DST | FILTER_LINEAR;
    let (uw, uh) = if ctl.out_w >= rw
        && ctl.out_h >= rh
        && ctl.out_w <= ow
        && ctl.out_h <= oh
        && (enc || (inp.dst_fmt_features & blit_flags) == blit_flags)
    {
        (ctl.out_w, ctl.out_h)
    } else {
        (ow, oh)
    };
    let scaled = uw != ow || uh != oh;
    let direct = !enc
        && !scaled
        && (inp.dst_usage & USAGE_STORAGE) != 0
        && inp.dst_x == 0
        && inp.dst_y == 0
        && uw == inp.dst_w
        && uh == inp.dst_h;
    if !direct && (inp.dst_usage & USAGE_TRANSFER_DST) == 0 {
        return Err(PN_VKB_FSR3_TARGET_NO_TRANSFER_DST);
    }

    let recreate = !inp.has_res
        || inp.cur_rw != rw
        || inp.cur_rh != rh
        || inp.cur_uw != uw
        || inp.cur_uh != uh
        || (!direct && (!inp.cur_has_out || inp.cur_out_fmt != out_fmt));

    Ok(PnVkbFsr3Target {
        uw,
        uh,
        ow,
        oh,
        out_fmt,
        direct,
        scaled,
        recreate,
        spd_levels: fsr3_spd_storage_levels(rw, rh),
    })
}

/// Checks whether a required internal FSR 3.1 format supports all required optimal-tiling features.
fn fsr3_format_supported(fmt: i32, optimal_tiling_features: u32) -> bool {
    if fmt == R16_SNORM {
        return optimal_tiling_features & FEAT_SAMPLED_IMAGE != 0;
    }
    if FSR3_STORAGE_FMTS.contains(&fmt) {
        let mut need = FEAT_SAMPLED_IMAGE | FEAT_STORAGE_IMAGE;
        if fmt == R32_UINT {
            need |= FEAT_STORAGE_IMAGE_ATOMIC;
        }
        return (optimal_tiling_features & need) == need;
    }
    false
}

/// Mutable temporal history and constant-ring state owned by Rust for FSR 3.1.
struct Fsr3State {
    ring: u32,
    first: bool,
    parity: u32,
    prev_rs: [i32; 2],
    prev_us: [i32; 2],
    prev_jitter: [f32; 2],
    phase_count: f32,
    frame_index: f32,
    last_ns: u64,
}

impl Fsr3State {
    const fn new() -> Self {
        Self {
            ring: 0,
            first: true,
            parity: 0,
            prev_rs: [0; 2],
            prev_us: [0; 2],
            prev_jitter: [0.0; 2],
            phase_count: 0.0,
            frame_index: 0.0,
            last_ns: 0,
        }
    }

    fn plan_eval(
        &mut self,
        inp: &PnVkbFsr3EvalInput,
        target: &PnVkbFsr3Target,
        ctl: &Fsr3Controls,
    ) -> PnVkbFsr3Plan {
        if target.recreate {
            self.first = true;
            self.parity = 0;
        }
        let dt_ms = if self.last_ns != 0 {
            ((inp.now_ns as i128 - self.last_ns as i128) as f64 / 1.0e6) as f32
        } else {
            1000.0 / 30.0
        };
        self.last_ns = inp.now_ns;

        let first = self.first;
        let reset = first || inp.reset != 0 || dt_ms > 250.0 || ctl.debug_reset;
        self.first = false;

        let (rw, rh, uw, uh) = (inp.rw, inp.rh, target.uw, target.uh);
        let render_size = [rw as i32, rh as i32];
        let upscale_size = [uw as i32, uh as i32];

        let near_plane = 0.1f32;
        let fov = 60.0f32 * std::f32::consts::PI / 180.0f32;
        let aspect = rw as f32 / rh as f32;
        let cot = (0.5f32 * fov).cos() / (0.5f32 * fov).sin();

        let jitter = [inp.jitter[0] * ctl.jx, inp.jitter[1] * ctl.jy];
        let prev_jitter = if first { jitter } else { self.prev_jitter };
        let mv_scale = [
            inp.mv[0] * ctl.mx / rw as f32,
            inp.mv[1] * ctl.my / rh as f32,
        ];
        let downscale_factor = [rw as f32 / uw as f32, rh as f32 / uh as f32];

        let ratio = uw as f32 / rw as f32;
        let phases = ((8.0f32 * ratio * ratio) as i32) as f32;
        if reset || self.phase_count == 0.0 {
            self.phase_count = phases;
        } else if phases > self.phase_count {
            self.phase_count += 1.0;
        } else if phases < self.phase_count {
            self.phase_count -= 1.0;
        }

        let delta_time = if dt_ms / 1000.0 > 1.0 {
            1.0
        } else if dt_ms < 0.0 {
            0.0
        } else {
            dt_ms / 1000.0
        };
        self.frame_index = if reset { 0.0 } else { self.frame_index + 1.0 };

        let consts = PnVkbFsr3Consts {
            render_size,
            previous_render_size: if first { render_size } else { self.prev_rs },
            upscale_size,
            previous_upscale_size: if first { upscale_size } else { self.prev_us },
            max_render_size: render_size,
            max_upscale_size: upscale_size,
            device_to_view_depth: [
                -f32::EPSILON,
                near_plane,
                1.0f32 / (cot / aspect),
                1.0f32 / cot,
            ],
            jitter,
            previous_jitter: prev_jitter,
            motion_vector_scale: mv_scale,
            downscale_factor,
            motion_vector_jitter_cancellation: [0.0, 0.0],
            tan_half_fov: ((fov * 0.5f32).tan() * aspect).atan().tan(),
            jitter_phase_count: self.phase_count,
            delta_time,
            delta_pre_exposure: 1.0,
            view_space_to_meters: 1.0,
            frame_index: self.frame_index,
            velocity_factor: 1.0,
            reactiveness_scale: 1.0,
            shading_change_scale: 1.0,
            accumulation_added_per_frame: 1.0 / 3.0,
            min_disocclusion_accumulation: -1.0 / 3.0,
        };

        self.prev_rs = render_size;
        self.prev_us = upscale_size;
        self.prev_jitter = jitter;

        let sgx = rw.div_ceil(64);
        let sgy = rh.div_ceil(64);
        let spd = PnVkbFsr3Spd {
            mips: fsr3_spd_mips(rw, rh),
            num_work_groups: sgx * sgy,
            work_group_offset: [0, 0],
            render_size: [rw, rh],
        };

        let clamped_sharp = ctl.sharp.clamp(0.0, 1.0);
        let stops = 2.0f32 - 2.0f32 * clamped_sharp;
        let sx = (-stops).exp2();
        let sharpen = ctl.sharp > 0.0;
        let sx_h = u32::from(f32_to_f16_bits(sx));
        let rcas = [sx.to_bits(), sx_h | (sx_h << 16), 0, 0];

        let slot = self.ring % PN_VKB_FSR3_RING;
        self.ring = self.ring.wrapping_add(1);
        let ubo_off = slot * PN_VKB_FSR3_FRAME;

        let p = self.parity;
        let q = p ^ 1;
        self.parity = q;

        let hw_gx = (rw / 2).div_ceil(8);
        let hh_gy = (rh / 2).div_ceil(8);
        let mut dispatches = [PnVkbFsr3Dispatch::default(); PN_VKB_FSR3_MAX_DISPATCHES];
        dispatches[0] = PnVkbFsr3Dispatch {
            pass: PN_VKB_FSR3_PASS_PREP as u32,
            gx: rw.div_ceil(8),
            gy: rh.div_ceil(8),
        };
        dispatches[1] = PnVkbFsr3Dispatch {
            pass: PN_VKB_FSR3_PASS_LUMA as u32,
            gx: sgx,
            gy: sgy,
        };
        dispatches[2] = PnVkbFsr3Dispatch {
            pass: PN_VKB_FSR3_PASS_SCP as u32,
            gx: sgx,
            gy: sgy,
        };
        dispatches[3] = PnVkbFsr3Dispatch {
            pass: PN_VKB_FSR3_PASS_SC as u32,
            gx: hw_gx,
            gy: hh_gy,
        };
        dispatches[4] = PnVkbFsr3Dispatch {
            pass: PN_VKB_FSR3_PASS_REACT as u32,
            gx: rw.div_ceil(8),
            gy: rh.div_ceil(8),
        };
        dispatches[5] = PnVkbFsr3Dispatch {
            pass: PN_VKB_FSR3_PASS_INSTAB as u32,
            gx: rw.div_ceil(8),
            gy: rh.div_ceil(8),
        };
        dispatches[6] = PnVkbFsr3Dispatch {
            pass: if sharpen {
                PN_VKB_FSR3_PASS_ACCS
            } else {
                PN_VKB_FSR3_PASS_ACC
            } as u32,
            gx: uw.div_ceil(8),
            gy: uh.div_ceil(8),
        };
        let dispatch_count = if sharpen {
            dispatches[7] = PnVkbFsr3Dispatch {
                pass: PN_VKB_FSR3_PASS_RCAS as u32,
                gx: uw.div_ceil(16),
                gy: uh.div_ceil(16),
            };
            8
        } else {
            7
        };

        PnVkbFsr3Plan {
            first,
            reset,
            parity: q,
            prev_parity: p,
            sharpen,
            ubo_off,
            dispatch_count,
            dispatches,
            consts,
            spd,
            rcas,
        }
    }
}

static FSR3_STATE: Mutex<Fsr3State> = Mutex::new(Fsr3State::new());

/// Returns whether FSR 3.1 should select the quad-shuffle SPD pyramid pipelines.
/// Reads `DM_VK_FSR3_WAVE` from live controls when present (`-1` = `hal_wave_default`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_fsr3_use_wave_quads(
    hal_wave_default: bool,
    has_quad_ops: bool,
    has_compute_stage: bool,
) -> bool {
    let wave_cfg = exec_host()
        .and_then(|eh| eh.live())
        .map_or(-1, |l| l.fsr3_wave.load(Relaxed));
    fsr3_use_wave_quads(wave_cfg, hal_wave_default, has_quad_ops, has_compute_stage)
}

/// Returns the SPD pyramid mip count to allocate for render size `rw` x `rh`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_fsr3_spd_storage_levels(rw: u32, rh: u32) -> u32 {
    fsr3_spd_storage_levels(rw, rh)
}

/// Checks whether `fmt` supports all optimal-tiling features FSR 3.1 requires.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_fsr3_format_supported(fmt: i32, optimal_tiling_features: u32) -> bool {
    fsr3_format_supported(fmt, optimal_tiling_features)
}

/// Writes FSR 3.1's 128-entry Lanczos-2 filter LUT into `out`; returns false if `out` is null or too short.
///
/// # Safety
///
/// `out` must point to at least `len` writable `i16` elements when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_fsr3_build_lut(out: *mut i16, len: usize) -> bool {
    if out.is_null() || len < PN_VKB_FSR3_LUT_LEN {
        return false;
    }
    // SAFETY: caller guarantees `out` is valid for `len >= PN_VKB_FSR3_LUT_LEN` writable elements.
    let slice = unsafe { std::slice::from_raw_parts_mut(out, PN_VKB_FSR3_LUT_LEN) };
    fsr3_fill_lut(slice);
    true
}

/// Validates FSR 3.1 inputs, resolves output format / live `DM_VK_FSR3_OUT` sizing, and computes
/// direct/scaled/recreate flags. Returns `PN_VKB_FSR3_TARGET_*`.
///
/// # Safety
///
/// `inp` and `out` must be valid non-null pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_fsr3_resolve_target(
    inp: *const PnVkbFsr3EvalInput,
    out: *mut PnVkbFsr3Target,
) -> c_int {
    // SAFETY: as documented.
    let (Some(inp), Some(out)) = (unsafe { inp.as_ref() }, unsafe { out.as_mut() }) else {
        return PN_VKB_FSR3_TARGET_BAD_GEOMETRY;
    };
    let ctl = read_fsr3_controls(exec_host().and_then(|eh| eh.live()));
    match fsr3_resolve_target(inp, &ctl) {
        Ok(target) => {
            *out = target;
            PN_VKB_FSR3_TARGET_OK
        }
        Err(code) => code,
    }
}

/// Advances FSR 3.1 temporal state and produces the constant blocks and pass dispatch plan for one
/// evaluation. Call only after Vulkan views and resources are ready.
///
/// # Safety
///
/// `inp`, `target`, and `out` must be valid non-null pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_fsr3_plan_eval(
    inp: *const PnVkbFsr3EvalInput,
    target: *const PnVkbFsr3Target,
    out: *mut PnVkbFsr3Plan,
) -> bool {
    // SAFETY: as documented.
    let (Some(inp), Some(target), Some(out)) = (
        unsafe { inp.as_ref() },
        unsafe { target.as_ref() },
        unsafe { out.as_mut() },
    ) else {
        return false;
    };
    let ctl = read_fsr3_controls(exec_host().and_then(|eh| eh.live()));
    let mut state = FSR3_STATE.lock().unwrap_or_else(PoisonError::into_inner);
    *out = state.plan_eval(inp, target, &ctl);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::ptr::null;

    #[derive(Clone, Debug, PartialEq)]
    struct RecordedPass {
        pipe: i32,
        inputs: [u64; 4],
        linear: [u8; 4],
        o0: u64,
        o1: u64,
        pc: [u32; 32],
        w: u32,
        h: u32,
    }

    #[derive(Clone, Debug, PartialEq)]
    struct RecordedBlit {
        src_img: u64,
        dst_level: u32,
        dx: i32,
        dy: i32,
        ow: i32,
        oh: i32,
    }

    #[derive(Default)]
    struct FakeDlss {
        push_desc: bool,
        init_rc: i32,
        features_rgba16f: u32,
        features_other: u32,
        fail_wimg_slot: Option<u32>,
        wimg_sizes: [(u32, u32); PN_VKB_DLSS_W_COUNT as usize],
        wimg_calls: Vec<(u32, u32, u32)>,
        barriers: usize,
        passes: Vec<RecordedPass>,
        blits: Vec<RecordedBlit>,
        init_count: usize,
        no_color_view: bool,
        depth_img: usize,
        motion_img: usize,
    }

    thread_local! {
        static FAKE: RefCell<FakeDlss> = RefCell::new(FakeDlss::default());
    }

    extern "C" fn fake_push_desc() -> bool {
        FAKE.with(|f| f.borrow().push_desc)
    }

    unsafe extern "C" fn fake_init(_shaders: *const PnVkbSpirv, count: usize) -> c_int {
        FAKE.with(|f| {
            let mut f = f.borrow_mut();
            f.init_count += 1;
            if count != PN_VKB_DLSS_NPIPE {
                -1
            } else {
                f.init_rc
            }
        })
    }

    extern "C" fn fake_format_features(fmt: i32) -> u32 {
        FAKE.with(|f| {
            let f = f.borrow();
            if fmt == 97 {
                f.features_rgba16f
            } else {
                f.features_other
            }
        })
    }

    unsafe extern "C" fn fake_wimg_get(
        _cmd: *mut c_void,
        slot: u32,
        w: u32,
        h: u32,
        view: *mut u64,
        img: *mut u64,
    ) -> c_int {
        FAKE.with(|f| {
            let mut f = f.borrow_mut();
            f.wimg_calls.push((slot, w, h));
            if f.fail_wimg_slot == Some(slot) {
                return -2;
            }
            let idx = slot as usize;
            let status = if f.wimg_sizes[idx] == (w, h) { 1 } else { 2 };
            f.wimg_sizes[idx] = (w, h);
            // SAFETY: valid out pointers in test.
            unsafe {
                *view = 0x1000 + u64::from(slot);
                *img = 0x2000 + u64::from(slot);
            }
            status
        })
    }

    unsafe extern "C" fn fake_dpass(
        _cmd: *mut c_void,
        pipe: c_int,
        inputs: *const u64,
        linear: *const u8,
        o0: u64,
        o1: u64,
        pc: *const u32,
        w: u32,
        h: u32,
    ) {
        // SAFETY: caller passes fixed-size arrays.
        let (inputs, linear, pc) = unsafe {
            (
                *(inputs as *const [u64; 4]),
                *(linear as *const [u8; 4]),
                *(pc as *const [u32; 32]),
            )
        };
        FAKE.with(|f| {
            f.borrow_mut().passes.push(RecordedPass {
                pipe,
                inputs,
                linear,
                o0,
                o1,
                pc,
                w,
                h,
            });
        });
    }

    unsafe extern "C" fn fake_blit(
        _cmd: *mut c_void,
        src_img: u64,
        _dst: *mut PnTexImg,
        dst_level: u32,
        dx: i32,
        dy: i32,
        ow: i32,
        oh: i32,
    ) {
        FAKE.with(|f| {
            f.borrow_mut().blits.push(RecordedBlit {
                src_img,
                dst_level,
                dx,
                dy,
                ow,
                oh,
            });
        });
    }

    unsafe extern "C" fn fake_barrier(_cmd: *mut c_void) {
        FAKE.with(|f| f.borrow_mut().barriers += 1);
    }

    unsafe extern "C" fn fake_src_view(
        img: *mut PnTexImg,
        _level: u32,
        aspect: u32,
        fmt: i32,
    ) -> u64 {
        FAKE.with(|f| {
            let f = f.borrow();
            if aspect == ASPECT_COLOR && fmt != 0 && f.no_color_view {
                return 0;
            }
            if img.is_null() {
                0
            } else if aspect == ASPECT_DEPTH {
                0x3001
            } else if fmt != 0 || (img as usize) != f.motion_img {
                0x3000
            } else {
                0x3002
            }
        })
    }

    unsafe extern "C" fn fake_tex_image(
        tex: *const PnNvnTexture,
        _cmd: *mut c_void,
    ) -> *mut PnTexImg {
        FAKE.with(|f| {
            let f = f.borrow();
            match tex as usize {
                1 => f.depth_img as *mut PnTexImg,
                2 => f.motion_img as *mut PnTexImg,
                _ => null_mut(),
            }
        })
    }

    #[test]
    fn dlss_pipeline_slots_and_byte_counts() {
        use super::super::dlss_shaders::{COPY, EASU, PREP, RCAS};
        let gsr2 = [
            PnVkbSpirv::from_words(&[1]),
            PnVkbSpirv::from_words(&[2]),
            PnVkbSpirv::from_words(&[3]),
        ];
        let table = dlss_shaders(gsr2);
        for (i, words) in [
            (PN_VKB_DLSS_PIPE_PREP, &PREP[..]),
            (PN_VKB_DLSS_PIPE_EASU, &EASU[..]),
            (PN_VKB_DLSS_PIPE_RCAS, &RCAS[..]),
            (PN_VKB_DLSS_PIPE_COPY, &COPY[..]),
        ] {
            assert_eq!(table[i].words, words.as_ptr());
            assert_eq!(table[i].bytes, size_of_val(words));
            assert_eq!(words[0], 0x07230203);
        }
        for (i, code) in [
            PN_VKB_DLSS_PIPE_GCONV,
            PN_VKB_DLSS_PIPE_GACT,
            PN_VKB_DLSS_PIPE_GUP,
        ]
        .into_iter()
        .zip(gsr2)
        {
            assert_eq!(table[i].words, code.words);
        }
    }

    fn fake_host() -> PnVkbDlssHost {
        let empty = PnVkbSpirv {
            words: null(),
            bytes: 0,
        };
        PnVkbDlssHost {
            gsr2: [empty; 3],
            push_desc: fake_push_desc,
            init: fake_init,
            format_features: fake_format_features,
            wimg_get: fake_wimg_get,
            dpass: fake_dpass,
            blit: fake_blit,
            barrier: fake_barrier,
            src_view: fake_src_view,
            tex_image: fake_tex_image,
        }
    }

    struct CaptureLog {
        logs: RefCell<Vec<String>>,
        reds: RefCell<Vec<String>>,
    }

    impl CaptureLog {
        fn new() -> Self {
            Self {
                logs: RefCell::new(Vec::new()),
                reds: RefCell::new(Vec::new()),
            }
        }
    }

    impl DlssLog for CaptureLog {
        fn log(&self, line: &str) {
            self.logs.borrow_mut().push(line.to_owned());
        }

        fn red(&self, line: &str) {
            self.reds.borrow_mut().push(line.to_owned());
        }

        fn red_once(&self, _flag: &AtomicI32, line: impl FnOnce() -> String) {
            self.reds.borrow_mut().push(line());
        }
    }

    fn make_img(vk: i32, kind: u8, aspect: u32, w: u32, h: u32) -> PnTexImg {
        // SAFETY: `PnTexImg` is a `repr(C)` struct of integers, pointers, and POD sub-structs.
        let mut im: PnTexImg = unsafe { std::mem::zeroed() };
        im.f.vk = vk;
        im.f.kind = kind;
        im.aspect = aspect;
        im.w = w;
        im.h = h;
        im.levels = 1;
        im.samples = 1;
        im
    }

    fn make_dlss(depth: u64, motion: u64, reset: u32, jitter: [f32; 2], mv: [f32; 2]) -> PDlss {
        // SAFETY: POD `repr(C)` record.
        let mut o: PDlss = unsafe { std::mem::zeroed() };
        o.tex[DLSS_DEPTH as usize] = depth;
        o.tex[DLSS_MOTION as usize] = motion;
        o.reset = reset;
        o.jitter = jitter;
        o.mv = mv;
        o.flags = 0x4b;
        o
    }

    fn reset_fake(d_img: usize, m_img: usize) {
        FAKE.with(|f| {
            *f.borrow_mut() = FakeDlss {
                push_desc: true,
                init_rc: 0,
                features_rgba16f: 0x0000_0002 | 0x0000_0400, // STORAGE_IMAGE | BLIT_SRC
                features_other: 0x0000_0800,                 // BLIT_DST
                depth_img: d_img,
                motion_img: m_img,
                ..FakeDlss::default()
            };
        });
    }

    #[test]
    fn dlss_push_constants_are_bit_exact() {
        let live = PnLiveControls::new();
        live.dlss_sharp.store(25, Relaxed);
        live.gsr2_clarity.store(3, Relaxed); // c3 (index 6)
        live.gsr2_ovr_vrej_bits.store(0.75f32.to_bits(), Relaxed);
        live.gsr2_ovr_sfcap_bits.store(6.0f32.to_bits(), Relaxed);
        live.gsr2_ovr_kfov_bits.store(1.25f32.to_bits(), Relaxed);
        live.gsr2_ovr_minlerp_bits.store(0.4f32.to_bits(), Relaxed);
        live.gsr2_ovr_hmin_bits.store(0.2f32.to_bits(), Relaxed);
        live.upscale_debug_mv.store(-1, Relaxed);
        live.upscale_debug_jx.store(-1, Relaxed);
        live.upscale_debug_jy.store(1, Relaxed);
        live.upscale_debug_unjitter.store(2, Relaxed);

        let ctl = read_controls(Some(&live));
        assert_eq!(ctl.sharp.to_bits(), 0.25f32.to_bits());
        assert_eq!(ctl.clarity, 3);
        let (ti, cl, tune, hsmov) = resolve_gsr2_tune(&ctl);
        assert_eq!((ti, cl, tune.name), (6, 3, "c3"));
        assert_eq!(tune.vrej.to_bits(), 0.75f32.to_bits());
        assert_eq!(tune.vlo.to_bits(), 0.5f32.to_bits()); // NaN keeps row value
        assert_eq!(tune.vk.to_bits(), 1.0f32.to_bits());
        assert_eq!(tune.sfcap.to_bits(), 6.0f32.to_bits());
        assert_eq!(hsmov.to_bits(), tune.hscale.to_bits()); // hsmov < 0 -> hscale

        // copy pc (128 bytes)
        let copy = build_copy_pc(10, 20, 640, 360, 1280, 720, 1280, 720, 1);
        assert_eq!(copy[0], 10.0f32.to_bits());
        assert_eq!(copy[1], 20.0f32.to_bits());
        assert_eq!(copy[2], (640.0f32 / 1280.0f32).to_bits());
        assert_eq!(copy[3], (360.0f32 / 720.0f32).to_bits());
        assert_eq!(copy[4], (1.0f32 / 1280.0f32).to_bits());
        assert_eq!(copy[5], (1.0f32 / 720.0f32).to_bits());
        assert_eq!((copy[6], copy[7], copy[8]), (1280, 720, 1));
        assert!(copy[9..].iter().all(|&w| w == 0));

        // gsr2 pc3 with mv[0] == 0.0 -> falls back to 1.0
        let pc3 = build_gsr2_pc3(640, 360, 4, 8, [0.0, -2.0], -1.0, 1.25, 1.0, &tune);
        assert_eq!(pc3[0], 640.0f32.to_bits());
        assert_eq!(pc3[1], 360.0f32.to_bits());
        assert_eq!(pc3[2], (1.0f32 / 640.0f32).to_bits());
        assert_eq!(pc3[3], (1.0f32 / 360.0f32).to_bits());
        assert_eq!(pc3[4], (-1.0f32 / 640.0f32).to_bits());
        assert_eq!(pc3[5], (2.0f32 / 360.0f32).to_bits());
        assert_eq!(pc3[6], 1.25f32.to_bits());
        assert_eq!(pc3[7], 1.0f32.to_bits());
        assert_eq!((pc3[8], pc3[9]), (4, 8));
        assert_eq!(pc3[10], 0.75f32.to_bits());
        assert_eq!(pc3[11], 0.5f32.to_bits());
        assert_eq!(pc3[12], 1.0f32.to_bits());
        assert!(pc3[13..].iter().all(|&w| w == 0));

        // gsr2 pc1 (area^3 = 64 > sfcap=6 -> clamped to 6.0)
        let pc1 = build_gsr2_pc1(640, 360, 1280, 720, -0.25, 0.125, 0.4, 0.0, 0.2, &tune);
        assert_eq!(pc1[0], 640.0f32.to_bits());
        assert_eq!(pc1[1], 360.0f32.to_bits());
        assert_eq!(pc1[2], 1280.0f32.to_bits());
        assert_eq!(pc1[3], 720.0f32.to_bits());
        assert_eq!(pc1[4], (1.0f32 / 640.0f32).to_bits());
        assert_eq!(pc1[5], (1.0f32 / 360.0f32).to_bits());
        assert_eq!(pc1[6], (1.0f32 / 1280.0f32).to_bits());
        assert_eq!(pc1[7], (1.0f32 / 720.0f32).to_bits());
        assert_eq!(pc1[8], (-0.25f32).to_bits());
        assert_eq!(pc1[9], 0.125f32.to_bits());
        assert_eq!(pc1[10], (1280.0f32 / 640.0f32).to_bits());
        assert_eq!(pc1[11], 6.0f32.to_bits());
        assert_eq!(pc1[12], 0.4f32.to_bits());
        assert_eq!(pc1[13], 0.0f32.to_bits());
        assert_eq!((pc1[14], pc1[15]), (1, 1));
        assert_eq!(pc1[16], 0.2f32.to_bits());
        assert_eq!(pc1[17], tune.motw.to_bits());
        assert_eq!(pc1[18], tune.boxtol3.to_bits());
        assert_eq!(pc1[19], tune.boxmotw.to_bits());
        assert_eq!(pc1[20], tune.hscale.to_bits());
        assert_eq!(pc1[21], tune.mlo.to_bits());
        assert_eq!(pc1[22], (1.0f32 / (tune.mhi - tune.mlo)).to_bits());
        assert_eq!(pc1[23], tune.hscale.to_bits());
        assert_eq!(pc1[24], tune.afmot.to_bits());
        assert_eq!(pc1[25], tune.bsmov.to_bits());
        assert_eq!(pc1[26], tune.hcr.to_bits());
        assert_eq!(pc1[27], tune.mvnear.to_bits());
        assert!(pc1[28..].iter().all(|&w| w == 0));

        // mhi <= mlo -> mrcp == 0.0 (r3 / up rows)
        let pc1_r3 = build_gsr2_pc1(640, 360, 1280, 720, 0.0, 0.0, 0.3, 0.0, 0.1, &G_TUNES[1]);
        assert_eq!(pc1_r3[22], 0.0f32.to_bits());

        // fsr1 prep & easu & rcas
        let pp = build_fsr1_prep_pc(640, 360, 2, 6);
        assert_eq!(&pp[..5], &[640, 360, 2, 6, 1]);
        assert!(pp[5..].iter().all(|&w| w == 0));

        let sxr = 640.0f32 / 1280.0f32;
        let syr = 360.0f32 / 720.0f32;
        let rw = 1.0f32 / 640.0f32;
        let rh = 1.0f32 / 360.0f32;
        let pe = build_fsr1_easu_pc(640, 360, 1280, 720, 0.25, -0.5, 2.0);
        assert_eq!(pe[0], sxr.to_bits());
        assert_eq!(pe[1], syr.to_bits());
        assert_eq!(pe[2], (0.5f32 * sxr - 0.5f32 + 0.5f32).to_bits());
        assert_eq!(pe[3], (0.5f32 * syr - 0.5f32 - 1.0f32).to_bits());
        assert_eq!(pe[4], rw.to_bits());
        assert_eq!(pe[5], rh.to_bits());
        assert_eq!(pe[6], rw.to_bits());
        assert_eq!(pe[7], (-rh).to_bits());
        assert_eq!(pe[8], (-rw).to_bits());
        assert_eq!(pe[9], (2.0f32 * rh).to_bits());
        assert_eq!(pe[10], rw.to_bits());
        assert_eq!(pe[11], (2.0f32 * rh).to_bits());
        assert_eq!(pe[12], 0.0f32.to_bits());
        assert_eq!(pe[13], (4.0f32 * rh).to_bits());
        assert_eq!((pe[14], pe[15], pe[16], pe[17]), (0, 0, 1280, 720));
        assert!(pe[18..].iter().all(|&w| w == 0));

        let pr = build_rcas_pc(0.25, 1280, 720, 1);
        assert_eq!(pr[0], 0.25f32.to_bits());
        assert_eq!(&pr[1..4], &[0, 0, 0]);
        assert_eq!(&pr[4..8], &[1280, 720, 1, 1]);
        assert!(pr[8..].iter().all(|&w| w == 0));

        // sig_bits_eq matches C memcmp (distinguishes -0.0 and +0.0)
        let mut a = [0.0f32; 20];
        let mut b = [0.0f32; 20];
        assert!(sig_bits_eq(&a, &b));
        b[0] = -0.0;
        assert!(!sig_bits_eq(&a, &b));
        a[0] = -0.0;
        assert!(sig_bits_eq(&a, &b));
    }

    #[test]
    fn dlss_tunes_clamp_and_override_matrix() {
        let live = PnLiveControls::new();
        live.dlss_sharp.store(250, Relaxed); // clamped to 100 -> 1.0
        live.gsr2_clarity.store(9, Relaxed); // clamped to 4 -> c4 (index 7)
        live.gsr2_tune.store(99, Relaxed); // out of range -> clarity row
        let ctl = read_controls(Some(&live));
        assert_eq!(ctl.sharp, 1.0);
        let (ti, cl, tune, _) = resolve_gsr2_tune(&ctl);
        assert_eq!((ti, cl, tune.name), (7, 4, "c4"));
        assert_eq!(tune.vrej, 1.0);
        assert_eq!(tune.vlo, 0.75);
        assert_eq!(tune.vk, 0.75);

        // Explicit tune index overrides clarity.
        for (idx, name) in [
            (0, "m1"),
            (1, "r3"),
            (2, "up"),
            (3, "c0"),
            (4, "c1"),
            (5, "m2"),
            (6, "c3"),
            (7, "c4"),
        ] {
            live.gsr2_tune.store(idx, Relaxed);
            let ctl = read_controls(Some(&live));
            let (ti, _, t, _) = resolve_gsr2_tune(&ctl);
            assert_eq!((ti, t.name), (idx as usize, name));
        }

        assert_eq!(ovr(2.0, f32::NAN), 2.0);
        assert_eq!(ovr(2.0, 5.0), 5.0);
    }

    #[test]
    fn dlss_gsr2_sequence_ping_pong_reset_and_fallback() {
        let mut s = make_img(37, 0, ASPECT_COLOR, 640, 360);
        let mut d = make_img(37, 0, ASPECT_COLOR, 1280, 720);
        let mut z = make_img(126, 3, ASPECT_DEPTH, 640, 360);
        let mut mv = make_img(83, 0, ASPECT_COLOR, 640, 360);
        reset_fake(&raw mut z as usize, &raw mut mv as usize);
        let host = fake_host();
        let log = CaptureLog::new();
        let mut st = DlssState::new();
        let o = make_dlss(1, 2, 0, [0.25, -0.5], [1.0, -1.0]);

        // 1st GSR2 evaluation: history images newly created -> reset=1.0, m flips 0->1, hc flips 0->1
        let ret = st.run(
            &host,
            None,
            null_mut(),
            &o,
            GSR2,
            &raw mut s,
            0,
            0,
            0,
            0,
            640,
            360,
            &raw mut d,
            0,
            1,
            0,
            0,
            1280,
            720,
            &log,
        );
        assert_eq!(ret, GSR2);
        assert_eq!((st.lmode, st.m, st.hc, st.n), (GSR2, 1, 1, 1));
        FAKE.with(|f| {
            let f = f.borrow();
            let pipes: Vec<i32> = f.passes.iter().map(|p| p.pipe).collect();
            assert_eq!(
                pipes,
                vec![
                    PN_VKB_DLSS_PIPE_GCONV as i32,
                    PN_VKB_DLSS_PIPE_GACT as i32,
                    PN_VKB_DLSS_PIPE_GUP as i32,
                    PN_VKB_DLSS_PIPE_RCAS as i32,
                ]
            );
            assert_eq!(f.passes[0].pc[7], 1.0f32.to_bits()); // reset=1
            assert_eq!(f.passes[2].pc[13], 1.0f32.to_bits());
            assert_eq!(f.passes[0].linear, [0, 0, 0, 0]);
            assert_eq!(f.passes[1].linear, [0, 0, 0, 0]);
            assert_eq!(f.passes[2].linear, [1, 1, 0, 0]);
            assert_eq!(f.passes[3].linear, [0, 0, 0, 0]);
            assert_eq!(f.passes[3].pc[7], 1); // enc=1
            // m=1 -> mda1, luma1 written; hc=1 -> h1 written
            assert_eq!(f.passes[0].o1, 0x1000 + u64::from(PN_VKB_DLSS_W_MDA1));
            assert_eq!(f.passes[1].o1, 0x1000 + u64::from(PN_VKB_DLSS_W_LUMA1));
            assert_eq!(f.passes[2].o0, 0x1000 + u64::from(PN_VKB_DLSS_W_H1));
            assert_eq!(f.blits.len(), 1);
            assert_eq!(f.blits[0].src_img, 0x2000 + u64::from(PN_VKB_DLSS_W_R));
        });

        // 2nd GSR2 evaluation: steady state -> reset=0.0, m flips 1->0, hc flips 1->0
        FAKE.with(|f| {
            f.borrow_mut().passes.clear();
            f.borrow_mut().blits.clear();
        });
        let ret = st.run(
            &host,
            None,
            null_mut(),
            &o,
            GSR2,
            &raw mut s,
            0,
            0,
            0,
            0,
            640,
            360,
            &raw mut d,
            0,
            0,
            0,
            0,
            1280,
            720,
            &log,
        );
        assert_eq!(ret, GSR2);
        assert_eq!((st.lmode, st.m, st.hc, st.n), (GSR2, 0, 0, 2));
        FAKE.with(|f| {
            let f = f.borrow();
            assert_eq!(f.passes[0].pc[7], 0.0f32.to_bits());
            assert_eq!(f.passes[2].pc[13], 0.0f32.to_bits());
            assert_eq!(f.passes[0].o1, 0x1000 + u64::from(PN_VKB_DLSS_W_MDA0));
            assert_eq!(f.passes[1].o1, 0x1000 + u64::from(PN_VKB_DLSS_W_LUMA0));
            assert_eq!(f.passes[2].o0, 0x1000 + u64::from(PN_VKB_DLSS_W_H0));
            assert_eq!(f.passes[3].pc[7], 0); // enc=0
        });

        // Missing depth triggers GSR2 -> FSR 1 fallback and returns FSR1 (2).
        FAKE.with(|f| {
            f.borrow_mut().passes.clear();
            f.borrow_mut().blits.clear();
        });
        let o_no_depth = make_dlss(0, 2, 0, [0.5, 0.25], [1.0, 1.0]);
        let ret = st.run(
            &host,
            None,
            null_mut(),
            &o_no_depth,
            GSR2,
            &raw mut s,
            0,
            0,
            0,
            0,
            640,
            360,
            &raw mut d,
            0,
            0,
            0,
            0,
            1280,
            720,
            &log,
        );
        assert_eq!(ret, FSR1);
        assert_eq!(st.lmode, FSR1);
        FAKE.with(|f| {
            let f = f.borrow();
            let pipes: Vec<i32> = f.passes.iter().map(|p| p.pipe).collect();
            assert_eq!(
                pipes,
                vec![
                    PN_VKB_DLSS_PIPE_PREP as i32,
                    PN_VKB_DLSS_PIPE_EASU as i32,
                    PN_VKB_DLSS_PIPE_RCAS as i32,
                ]
            );
            assert_eq!(f.passes[0].linear, [0, 0, 0, 0]);
            assert_eq!(f.passes[1].linear, [1, 0, 0, 0]);
            assert_eq!(f.passes[2].linear, [0, 0, 0, 0]);
        });

        // Switching back from FSR 1 to GSR2 forces reset=1.0 even though work images already match.
        FAKE.with(|f| f.borrow_mut().passes.clear());
        let ret = st.run(
            &host,
            None,
            null_mut(),
            &o,
            GSR2,
            &raw mut s,
            0,
            0,
            0,
            0,
            640,
            360,
            &raw mut d,
            0,
            0,
            0,
            0,
            1280,
            720,
            &log,
        );
        assert_eq!(ret, GSR2);
        FAKE.with(|f| {
            let f = f.borrow();
            assert_eq!(f.passes[0].pc[7], 1.0f32.to_bits());
            assert_eq!(f.passes[2].pc[13], 1.0f32.to_bits());
        });
    }

    #[test]
    fn dlss_scale_enc_and_error_paths() {
        let mut d = make_img(37, 0, ASPECT_COLOR, 1280, 720);
        reset_fake(0, 0);
        let host = fake_host();
        let log = CaptureLog::new();
        let mut st = DlssState::new();

        for enc in [0, 1] {
            FAKE.with(|f| {
                f.borrow_mut().passes.clear();
                f.borrow_mut().blits.clear();
            });
            assert!(st.scale(
                &host,
                null_mut(),
                0x5000,
                4,
                8,
                640,
                360,
                640,
                360,
                &raw mut d,
                2,
                16,
                24,
                1280,
                720,
                enc,
                &log,
            ));
            FAKE.with(|f| {
                let f = f.borrow();
                assert_eq!(f.passes.len(), 1);
                assert_eq!(f.passes[0].pipe, PN_VKB_DLSS_PIPE_COPY as i32);
                assert_eq!(f.passes[0].inputs, [0x5000, 0, 0, 0]);
                assert_eq!(f.passes[0].linear, [1, 0, 0, 0]);
                assert_eq!(f.passes[0].pc[8], enc as u32);
                assert_eq!(f.blits.len(), 1);
                assert_eq!(
                    f.blits[0],
                    RecordedBlit {
                        src_img: 0x2000 + u64::from(PN_VKB_DLSS_W_R),
                        dst_level: 2,
                        dx: 16,
                        dy: 24,
                        ow: 1280,
                        oh: 720,
                    }
                );
            });
        }

        // Zero input view or integer destination fails cleanly.
        assert!(!st.scale(
            &host,
            null_mut(),
            0,
            0,
            0,
            640,
            360,
            640,
            360,
            &raw mut d,
            0,
            0,
            0,
            1280,
            720,
            0,
            &log,
        ));
        let mut int_dst = make_img(99, 1, ASPECT_COLOR, 1280, 720);
        assert!(!st.scale(
            &host,
            null_mut(),
            0x5000,
            0,
            0,
            640,
            360,
            640,
            360,
            &raw mut int_dst,
            0,
            0,
            0,
            1280,
            720,
            0,
            &log,
        ));

        // Work image failure returns 0 without mutating lmode/m/hc/n.
        FAKE.with(|f| f.borrow_mut().fail_wimg_slot = Some(PN_VKB_DLSS_W_R));
        let mut s = make_img(37, 0, ASPECT_COLOR, 640, 360);
        let o = make_dlss(0, 0, 0, [0.0, 0.0], [1.0, 1.0]);
        assert_eq!(
            st.run(
                &host,
                None,
                null_mut(),
                &o,
                FSR1,
                &raw mut s,
                0,
                0,
                0,
                0,
                640,
                360,
                &raw mut d,
                0,
                0,
                0,
                0,
                1280,
                720,
                &log,
            ),
            0
        );
        assert_eq!((st.lmode, st.m, st.hc, st.n), (0, 0, 0, 0));
    }

    #[test]
    fn dlss_ready_checks_push_desc_init_and_rgba16f() {
        let host = fake_host();
        let log = CaptureLog::new();

        reset_fake(0, 0);
        FAKE.with(|f| f.borrow_mut().push_desc = false);
        let mut st = DlssState::new();
        assert!(!st.ready(&host, &log));
        assert!(!st.ready(&host, &log)); // cached failure
        assert_eq!(FAKE.with(|f| f.borrow().init_count), 0);

        reset_fake(0, 0);
        FAKE.with(|f| f.borrow_mut().init_rc = -4);
        let mut st = DlssState::new();
        assert!(!st.ready(&host, &log));
        assert_eq!(FAKE.with(|f| f.borrow().init_count), 1);

        reset_fake(0, 0);
        FAKE.with(|f| f.borrow_mut().features_rgba16f = 0x0000_0002); // STORAGE_IMAGE only
        let mut st = DlssState::new();
        assert!(!st.ready(&host, &log));

        reset_fake(0, 0);
        FAKE.with(|f| f.borrow_mut().features_rgba16f = 0x0000_0400); // BLIT_SRC only
        let mut st = DlssState::new();
        assert!(!st.ready(&host, &log));

        reset_fake(0, 0);
        FAKE.with(|f| f.borrow_mut().features_rgba16f = 0x0000_0020 | 0x0000_0400); // wrong bit (0x20), must reject
        let mut st = DlssState::new();
        assert!(!st.ready(&host, &log));

        reset_fake(0, 0);
        FAKE.with(|f| f.borrow_mut().features_rgba16f = 0x0000_0002 | 0x0000_0400); // STORAGE_IMAGE | BLIT_SRC
        let mut st = DlssState::new();
        assert!(st.ready(&host, &log));
        assert!(st.ready(&host, &log)); // cached success
        assert_eq!(FAKE.with(|f| f.borrow().init_count), 1);
    }

    fn base_fsr3_input() -> PnVkbFsr3EvalInput {
        PnVkbFsr3EvalInput {
            src_x: 0,
            src_y: 0,
            rw: 960,
            rh: 540,
            src_w: 960,
            src_h: 540,
            src_aspect: ASPECT_COLOR,
            src_samples: 1,
            src_base: 0,
            dst_x: 0,
            dst_y: 0,
            ow: 1920,
            oh: 1080,
            dst_w: 1920,
            dst_h: 1080,
            dst_aspect: ASPECT_COLOR,
            dst_samples: 1,
            dst_base: 0,
            dst_vk_fmt: R16G16B16A16_SFLOAT,
            dst_usage: USAGE_STORAGE | USAGE_TRANSFER_DST,
            dst_fmt_features: FEAT_STORAGE_IMAGE | FEAT_BLIT_SRC | FEAT_BLIT_DST | FILTER_LINEAR,
            depth_w: 960,
            depth_h: 540,
            depth_aspect: ASPECT_DEPTH,
            depth_samples: 1,
            motion_w: 960,
            motion_h: 540,
            enc: 0,
            dlss_ready: true,
            reset: 0,
            jitter: [0.25, -0.125],
            mv: [960.0, -540.0],
            now_ns: 1_000_000_000,
            has_res: false,
            cur_rw: 0,
            cur_rh: 0,
            cur_uw: 0,
            cur_uh: 0,
            cur_out_fmt: 0,
            cur_has_out: false,
        }
    }

    #[test]
    fn fsr3_ubo_layout_respects_adreno_alignment() {
        assert_eq!(PN_VKB_FSR3_SLOT, 256);
        assert_eq!(PN_VKB_FSR3_SLOT % 64, 0);
        assert_eq!(size_of::<PnVkbFsr3Consts>(), 148);
        assert!(size_of::<PnVkbFsr3Consts>() <= PN_VKB_FSR3_SLOT as usize);
        assert_eq!(size_of::<PnVkbFsr3Spd>(), 24);
        assert!(size_of::<PnVkbFsr3Spd>() <= PN_VKB_FSR3_SLOT as usize);
        assert!(size_of::<[u32; 4]>() <= PN_VKB_FSR3_SLOT as usize);
        assert_eq!(PN_VKB_FSR3_FRAME, 3 * PN_VKB_FSR3_SLOT);
        assert_eq!(PN_VKB_FSR3_RING, 16);
        assert_eq!(PN_VKB_FSR3_LUT_OFF, PN_VKB_FSR3_RING * PN_VKB_FSR3_FRAME);
        assert_eq!(PN_VKB_FSR3_LUT_OFF % 64, 0);
        assert_eq!(PN_VKB_FSR3_LUT_LEN * size_of::<i16>(), 256);

        let mut st = Fsr3State::new();
        let inp = base_fsr3_input();
        let ctl = Fsr3Controls::default();
        let tgt = fsr3_resolve_target(&inp, &ctl).unwrap();
        for i in 0..=PN_VKB_FSR3_RING {
            let plan = st.plan_eval(&inp, &tgt, &ctl);
            let expected = (i % PN_VKB_FSR3_RING) * PN_VKB_FSR3_FRAME;
            assert_eq!(plan.ubo_off, expected);
            assert_eq!(plan.ubo_off % 64, 0);
            assert!(plan.ubo_off + PN_VKB_FSR3_FRAME <= PN_VKB_FSR3_LUT_OFF);
        }
    }

    #[test]
    fn fsr3_wave_quad_selection_matrix() {
        // Auto (-1): follows HAL default (Turnip on, Qualcomm/others off) when hardware reports quad+compute.
        assert!(fsr3_use_wave_quads(-1, true, true, true));
        assert!(!fsr3_use_wave_quads(-1, false, true, true));
        // Explicit override DM_VK_FSR3_WAVE=0/1.
        assert!(!fsr3_use_wave_quads(0, true, true, true));
        assert!(fsr3_use_wave_quads(1, false, true, true));
        // Missing quad ops or compute stage forces wave-free even with DM_VK_FSR3_WAVE=1.
        assert!(!fsr3_use_wave_quads(-1, true, false, true));
        assert!(!fsr3_use_wave_quads(-1, true, true, false));
        assert!(!fsr3_use_wave_quads(1, true, false, true));
        assert!(!fsr3_use_wave_quads(1, true, true, false));
        assert!(!fsr3_use_wave_quads(1, false, false, false));
    }

    #[test]
    fn fsr3_spd_mip_and_storage_level_sizing() {
        // Small sizes clamp storage mip count to F3_SPD_STORED_MIPS (6).
        assert_eq!(fsr3_spd_storage_levels(1, 1), 6);
        assert_eq!(fsr3_spd_storage_levels(64, 64), 6);
        assert_eq!(fsr3_spd_storage_levels(127, 127), 6);
        assert_eq!(fsr3_spd_storage_levels(128, 72), 7);
        assert_eq!(fsr3_spd_storage_levels(960, 540), 9); // hw=480 -> floor(log2(480))+1 = 9
        assert_eq!(fsr3_spd_storage_levels(1280, 720), 10); // hw=640 -> 10
        assert_eq!(fsr3_spd_storage_levels(1920, 1080), 10); // hw=960 -> 10
        assert_eq!(fsr3_spd_storage_levels(3840, 2160), 11); // hw=1920 -> 11

        // cbSPD.mips: min(floor(log2(max(rw, rh))), 12).
        assert_eq!(fsr3_spd_mips(1, 1), 0);
        assert_eq!(fsr3_spd_mips(2, 1), 1);
        assert_eq!(fsr3_spd_mips(960, 540), 9);
        assert_eq!(fsr3_spd_mips(1280, 720), 10);
        assert_eq!(fsr3_spd_mips(1920, 1080), 10);
        assert_eq!(fsr3_spd_mips(4096, 2160), 12);
        assert_eq!(fsr3_spd_mips(16384, 8192), 12);
    }

    #[test]
    fn fsr3_format_support_matrix() {
        let ss = FEAT_SAMPLED_IMAGE | FEAT_STORAGE_IMAGE;
        for fmt in FSR3_STORAGE_FMTS {
            if fmt == R32_UINT {
                assert!(!fsr3_format_supported(fmt, ss));
                assert!(fsr3_format_supported(fmt, ss | FEAT_STORAGE_IMAGE_ATOMIC));
            } else {
                assert!(!fsr3_format_supported(fmt, FEAT_SAMPLED_IMAGE));
                assert!(!fsr3_format_supported(fmt, FEAT_STORAGE_IMAGE));
                assert!(fsr3_format_supported(fmt, ss));
            }
        }
        assert!(fsr3_format_supported(R16_SNORM, FEAT_SAMPLED_IMAGE));
        assert!(!fsr3_format_supported(R16_SNORM, FEAT_STORAGE_IMAGE));
        assert!(!fsr3_format_supported(9999, u32::MAX));
    }

    #[test]
    fn fsr3_rejects_a_pyramid_too_small_for_six_mips() {
        let ctl = Fsr3Controls::default();
        for (w, h) in [(63, 63), (64, 32), (32, 64)] {
            let input = PnVkbFsr3EvalInput {
                rw: w,
                src_w: w,
                depth_w: w,
                motion_w: w,
                rh: h,
                src_h: h,
                depth_h: h,
                motion_h: h,
                ..base_fsr3_input()
            };
            let result = fsr3_resolve_target(&input, &ctl);
            if w.max(h) < 64 {
                assert_eq!(result, Err(PN_VKB_FSR3_TARGET_BAD_GEOMETRY));
            } else {
                assert_eq!(result.unwrap().spd_levels, 6);
            }
        }
    }

    #[test]
    fn fsr3_resolve_target_validation_scaling_and_recreate() {
        let ctl = Fsr3Controls::default();
        let inp = base_fsr3_input();
        let tgt = fsr3_resolve_target(&inp, &ctl).unwrap();
        assert_eq!(tgt.uw, 1920);
        assert_eq!(tgt.uh, 1080);
        assert_eq!(tgt.out_fmt, R16G16B16A16_SFLOAT);
        assert!(tgt.direct);
        assert!(!tgt.scaled);
        assert!(tgt.recreate);
        assert_eq!(tgt.spd_levels, 9);

        // Matching allocated resource suppresses recreate.
        let mut steady = inp;
        steady.has_res = true;
        steady.cur_rw = 960;
        steady.cur_rh = 540;
        steady.cur_uw = 1920;
        steady.cur_uh = 1080;
        steady.cur_out_fmt = R16G16B16A16_SFLOAT;
        steady.cur_has_out = false;
        assert!(!fsr3_resolve_target(&steady, &ctl).unwrap().recreate);

        // Non-direct output requires cur_has_out and matching cur_out_fmt.
        let mut subrect = steady;
        subrect.dst_x = 16;
        subrect.dst_w = 1936;
        let t_sub = fsr3_resolve_target(&subrect, &ctl).unwrap();
        assert!(!t_sub.direct);
        assert!(t_sub.recreate);
        subrect.cur_has_out = true;
        assert!(!fsr3_resolve_target(&subrect, &ctl).unwrap().recreate);
        subrect.cur_out_fmt = R8G8B8A8_UNORM;
        assert!(fsr3_resolve_target(&subrect, &ctl).unwrap().recreate);

        // sRGB encoded output switches out_fmt to RGBA16F and requires dlss_ready.
        let mut enc_in = steady;
        enc_in.enc = 1;
        enc_in.dst_vk_fmt = R8G8B8A8_UNORM;
        enc_in.dst_fmt_features = 0;
        let t_enc = fsr3_resolve_target(&enc_in, &ctl).unwrap();
        assert!(!t_enc.direct);
        assert_eq!(t_enc.out_fmt, R16G16B16A16_SFLOAT);
        enc_in.dlss_ready = false;
        assert_eq!(
            fsr3_resolve_target(&enc_in, &ctl),
            Err(PN_VKB_FSR3_TARGET_BAD_FORMAT)
        );

        // Non-sRGB without storage feature fails BAD_FORMAT.
        let mut no_st = inp;
        no_st.dst_fmt_features = 0;
        assert_eq!(
            fsr3_resolve_target(&no_st, &ctl),
            Err(PN_VKB_FSR3_TARGET_BAD_FORMAT)
        );

        // Non-direct without TRANSFER_DST fails NO_TRANSFER_DST.
        assert_eq!(USAGE_STORAGE, 0x0000_0008);
        let mut no_td = inp;
        no_td.dst_x = 8;
        no_td.dst_w = 1928;
        no_td.dst_usage = USAGE_STORAGE;
        assert_eq!(
            fsr3_resolve_target(&no_td, &ctl),
            Err(PN_VKB_FSR3_TARGET_NO_TRANSFER_DST)
        );

        // DM_VK_FSR3_OUT override applies when rw <= fw <= ow and blit supported.
        let ctl_out = Fsr3Controls {
            out_w: 1280,
            out_h: 960,
            ..Fsr3Controls::default()
        };
        let t_out = fsr3_resolve_target(&steady, &ctl_out).unwrap();
        assert_eq!(
            (t_out.uw, t_out.uh, t_out.scaled, t_out.direct),
            (1280, 960, true, false)
        );
        assert!(t_out.recreate);

        // DM_VK_FSR3_OUT ignored when blit unsupported (unless enc=1) or out of bounds.
        let mut no_blit = steady;
        no_blit.dst_fmt_features = FEAT_STORAGE_IMAGE;
        let t_nb = fsr3_resolve_target(&no_blit, &ctl_out).unwrap();
        assert_eq!(
            (t_nb.uw, t_nb.uh, t_nb.scaled, t_nb.direct),
            (1920, 1080, false, true)
        );

        let ctl_too_big = Fsr3Controls {
            out_w: 2560,
            out_h: 1440,
            ..Fsr3Controls::default()
        };
        assert!(!fsr3_resolve_target(&steady, &ctl_too_big).unwrap().scaled);

        // Geometry rejection cases.
        let mut bad = inp;
        bad.rw = 0;
        assert_eq!(
            fsr3_resolve_target(&bad, &ctl),
            Err(PN_VKB_FSR3_TARGET_BAD_GEOMETRY)
        );
        let mut bad = inp;
        bad.src_x = 1;
        assert_eq!(
            fsr3_resolve_target(&bad, &ctl),
            Err(PN_VKB_FSR3_TARGET_BAD_GEOMETRY)
        );
        let mut bad = inp;
        bad.depth_w = 480;
        assert_eq!(
            fsr3_resolve_target(&bad, &ctl),
            Err(PN_VKB_FSR3_TARGET_BAD_GEOMETRY)
        );
        let mut bad = inp;
        bad.motion_h = 270;
        assert_eq!(
            fsr3_resolve_target(&bad, &ctl),
            Err(PN_VKB_FSR3_TARGET_BAD_GEOMETRY)
        );
        let mut bad = inp;
        bad.ow = 800;
        assert_eq!(
            fsr3_resolve_target(&bad, &ctl),
            Err(PN_VKB_FSR3_TARGET_BAD_GEOMETRY)
        );
        let mut bad = inp;
        bad.depth_aspect = ASPECT_COLOR;
        assert_eq!(
            fsr3_resolve_target(&bad, &ctl),
            Err(PN_VKB_FSR3_TARGET_BAD_GEOMETRY)
        );
        let mut bad = inp;
        bad.dst_x = 10;
        assert_eq!(
            fsr3_resolve_target(&bad, &ctl),
            Err(PN_VKB_FSR3_TARGET_BAD_GEOMETRY)
        );
    }

    #[test]
    fn fsr3_f16_and_lanczos_lut() {
        assert_eq!(f32_to_f16_bits(0.0), 0x0000);
        assert_eq!(f32_to_f16_bits(-0.0), 0x8000);
        assert_eq!(f32_to_f16_bits(1.0), 0x3c00);
        assert_eq!(f32_to_f16_bits(0.5), 0x3800);
        assert_eq!(f32_to_f16_bits(0.25), 0x3400);
        assert_eq!(f32_to_f16_bits(f32::INFINITY), 0x7c00);
        assert_eq!(f32_to_f16_bits(f32::NEG_INFINITY), 0xfc00);
        assert_eq!(f32_to_f16_bits(100_000.0), 0x7c00);
        assert_eq!(f32_to_f16_bits(f32::from_bits(0x3f80_1000)), 0x3c00); // exact tie, round to even
        assert_eq!(f32_to_f16_bits(f32::from_bits(0x3f80_3000)), 0x3c02); // exact tie, round up to even
        assert_eq!(f32_to_f16_bits(f32::from_bits(0x3380_0000)), 0x0001); // smallest positive subnormal
        assert_eq!(f32_to_f16_bits(1.0e-10), 0x0000); // underflow
        assert!(
            (f32_to_f16_bits(f32::NAN) & 0x7c00) == 0x7c00
                && (f32_to_f16_bits(f32::NAN) & 0x03ff) != 0
        );

        let mut lut = [0i16; PN_VKB_FSR3_LUT_LEN];
        fsr3_fill_lut(&mut lut);
        assert_eq!(lut[0], 32767);
        assert_eq!(lut[127], 0);
        assert!(lut[63] > 0 && lut[64] < 0); // zero crossing at x=1 (index ~63.5)
        assert!(lut.iter().any(|&v| v < 0)); // negative Lanczos lobe in (1, 2)
        // Null/short guard on C entry point.
        assert!(!unsafe { pn_vkb_fsr3_build_lut(null_mut(), PN_VKB_FSR3_LUT_LEN) });
        assert!(!unsafe { pn_vkb_fsr3_build_lut(lut.as_mut_ptr(), PN_VKB_FSR3_LUT_LEN - 1) });
    }

    #[test]
    fn fsr3_plan_eval_history_reset_phase_and_dispatches() {
        let mut st = Fsr3State::new();
        let mut inp = base_fsr3_input();
        let mut ctl = Fsr3Controls {
            sharp: 0.5,
            jx: -1.0,
            jy: 1.0,
            mx: 1.0,
            my: -1.0,
            ..Fsr3Controls::default()
        };
        let tgt = fsr3_resolve_target(&inp, &ctl).unwrap();

        // 1st evaluation: first=true, reset=true, parity 0->1, dt=1000/30ms, sharpen=true (8 passes).
        let p1 = st.plan_eval(&inp, &tgt, &ctl);
        assert!(p1.first && p1.reset);
        assert_eq!((p1.prev_parity, p1.parity), (0, 1));
        assert_eq!(p1.consts.frame_index, 0.0);
        assert_eq!(p1.consts.jitter_phase_count, 32.0); // 8 * 2 * 2
        assert_eq!(p1.consts.previous_render_size, [960, 540]);
        assert_eq!(p1.consts.previous_upscale_size, [1920, 1080]);
        assert_eq!(p1.consts.jitter, [-0.25, -0.125]);
        assert_eq!(p1.consts.previous_jitter, [-0.25, -0.125]);
        assert_eq!(p1.consts.motion_vector_scale, [1.0, 1.0]);
        assert_eq!(p1.consts.downscale_factor, [0.5, 0.5]);
        assert!((p1.consts.delta_time - (1.0 / 30.0)).abs() < 1e-6);
        assert_eq!(p1.consts.accumulation_added_per_frame, 1.0 / 3.0);
        assert_eq!(p1.consts.min_disocclusion_accumulation, -1.0 / 3.0);
        assert_eq!(p1.spd.mips, 9);
        assert_eq!(p1.spd.num_work_groups, 15 * 9); // ceil(960/64)*ceil(540/64)
        assert_eq!(p1.spd.render_size, [960, 540]);
        assert!(p1.sharpen);
        assert_eq!(p1.rcas[0], 0.5f32.to_bits()); // exp2(-(2 - 2*0.5)) = 0.5
        assert_eq!(p1.rcas[1], 0x3800_3800);
        assert_eq!(p1.dispatch_count, 8);
        assert_eq!(
            &p1.dispatches[..8],
            &[
                PnVkbFsr3Dispatch {
                    pass: PN_VKB_FSR3_PASS_PREP as u32,
                    gx: 120,
                    gy: 68
                },
                PnVkbFsr3Dispatch {
                    pass: PN_VKB_FSR3_PASS_LUMA as u32,
                    gx: 15,
                    gy: 9
                },
                PnVkbFsr3Dispatch {
                    pass: PN_VKB_FSR3_PASS_SCP as u32,
                    gx: 15,
                    gy: 9
                },
                PnVkbFsr3Dispatch {
                    pass: PN_VKB_FSR3_PASS_SC as u32,
                    gx: 60,
                    gy: 34
                },
                PnVkbFsr3Dispatch {
                    pass: PN_VKB_FSR3_PASS_REACT as u32,
                    gx: 120,
                    gy: 68
                },
                PnVkbFsr3Dispatch {
                    pass: PN_VKB_FSR3_PASS_INSTAB as u32,
                    gx: 120,
                    gy: 68
                },
                PnVkbFsr3Dispatch {
                    pass: PN_VKB_FSR3_PASS_ACCS as u32,
                    gx: 240,
                    gy: 135
                },
                PnVkbFsr3Dispatch {
                    pass: PN_VKB_FSR3_PASS_RCAS as u32,
                    gx: 120,
                    gy: 68
                },
            ]
        );

        // 2nd evaluation (+16 ms, no recreate, sharp=0): steady state, parity 1->0, 7 passes with P_ACC.
        inp.has_res = true;
        inp.cur_rw = 960;
        inp.cur_rh = 540;
        inp.cur_uw = 1920;
        inp.cur_uh = 1080;
        inp.cur_out_fmt = R16G16B16A16_SFLOAT;
        inp.now_ns += 16_000_000;
        inp.jitter = [0.5, 0.25];
        ctl.sharp = 0.0;
        let tgt2 = fsr3_resolve_target(&inp, &ctl).unwrap();
        assert!(!tgt2.recreate);
        let p2 = st.plan_eval(&inp, &tgt2, &ctl);
        assert!(!p2.first && !p2.reset);
        assert_eq!((p2.prev_parity, p2.parity), (1, 0));
        assert_eq!(p2.consts.frame_index, 1.0);
        assert_eq!(p2.consts.previous_jitter, [-0.25, -0.125]);
        assert_eq!(p2.consts.jitter, [-0.5, 0.25]);
        assert!((p2.consts.delta_time - 0.016).abs() < 1e-6);
        assert!(!p2.sharpen);
        assert_eq!(p2.rcas[0], 0.25f32.to_bits());
        assert_eq!(p2.rcas[1], 0x3400_3400);
        assert_eq!(p2.dispatch_count, 7);
        assert_eq!(p2.dispatches[6].pass, PN_VKB_FSR3_PASS_ACC as u32);

        // dt > 250 ms triggers reset and delta_time clamps at 1.0 for > 1000 ms.
        inp.now_ns += 1_500_000_000;
        let p3 = st.plan_eval(&inp, &tgt2, &ctl);
        assert!(!p3.first && p3.reset);
        assert_eq!(p3.consts.frame_index, 0.0);
        assert_eq!(p3.consts.delta_time, 1.0);

        // Backwards clock jump clamps delta_time to 0.0 without reset.
        inp.now_ns -= 10_000_000;
        let p4 = st.plan_eval(&inp, &tgt2, &ctl);
        assert!(!p4.reset);
        assert_eq!(p4.consts.delta_time, 0.0);
        assert_eq!(p4.consts.frame_index, 1.0);

        // Debug reset flag forces reset.
        inp.now_ns += 16_000_000;
        ctl.debug_reset = true;
        let p5 = st.plan_eval(&inp, &tgt2, &ctl);
        assert!(p5.reset);
        assert_eq!(p5.consts.frame_index, 0.0);

        // Smooth phase_count step by -1 when upscale ratio shrinks without reset.
        ctl.debug_reset = false;
        ctl.out_w = 1280;
        ctl.out_h = 720;
        let mut t_shrink = fsr3_resolve_target(&inp, &ctl).unwrap();
        t_shrink.recreate = false; // test phase stepping directly without reset
        inp.now_ns += 16_000_000;
        let p6 = st.plan_eval(&inp, &t_shrink, &ctl);
        assert!(!p6.reset);
        assert_eq!(p6.consts.jitter_phase_count, 31.0); // stepped down from 32 -> 31 toward 14

        // Recreate forces first=true, reset=true, parity reset to 0->1.
        let mut t_rec = t_shrink;
        t_rec.recreate = true;
        inp.now_ns += 16_000_000;
        let p7 = st.plan_eval(&inp, &t_rec, &ctl);
        assert!(p7.first && p7.reset);
        assert_eq!((p7.prev_parity, p7.parity), (0, 1));
        assert_eq!(p7.consts.frame_index, 0.0);
        assert_eq!(p7.consts.jitter_phase_count, 14.0); // (int)(8 * (1280/960)^2) = 14
    }
}
