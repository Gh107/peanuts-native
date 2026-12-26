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
    FEAT_BLIT_DST, FEAT_BLIT_SRC, FEAT_STORAGE_IMAGE, vk::R16G16B16A16_SFLOAT,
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

// ---------------------------------------------------------------------------
// DLSS stand-in upscaler orchestration (FSR 1 + Snapdragon GSR2 3-pass + copy)
// moved from `engine/gfx/vk_android/vka_dlss.c`. Shader SPIR-V blobs stay in C
// (`vka_dlss_fsr.h`, `gsr2/vka_gsr2_spv.h`) and arrive via `PnVkbDlssHost`.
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
    /// Compiled SPIR-V words/bytes for `PN_VKB_DLSS_PIPE_*`, kept in C headers (`vka_dlss_fsr.h`, `gsr2/vka_gsr2_spv.h`).
    pub shaders: [PnVkbSpirv; PN_VKB_DLSS_NPIPE],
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
        // SAFETY: `host.shaders` holds `PN_VKB_DLSS_NPIPE` entries pointing at static SPIR-V arrays in C.
        let r = unsafe { (host.init)(host.shaders.as_ptr(), host.shaders.len()) };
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

    fn fake_host() -> PnVkbDlssHost {
        let empty = PnVkbSpirv {
            words: null(),
            bytes: 0,
        };
        PnVkbDlssHost {
            shaders: [empty; PN_VKB_DLSS_NPIPE],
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
        assert_eq!(pc3[4], (1.0f32 / 640.0f32 * -1.0f32).to_bits());
        assert_eq!(pc3[5], (-2.0f32 / 360.0f32 * -1.0f32).to_bits());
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
}
