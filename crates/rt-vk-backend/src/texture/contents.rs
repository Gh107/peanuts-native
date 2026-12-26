// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What an image holds that does not come from the game's memory: zeros, or what the image it takes the place of held.

use super::vk::*;
use super::{Tex, tex};
use crate::diag::cfmt::Hex;
use rt_texture::astc_state::{PnAstcDemotePlanIn, PnAstcDemotePreserve, astc_demote_plan};
use rt_texture::format::{FEAT_BLIT_DST, FEAT_BLIT_SRC};
use rt_texture::image::PnTexImg;
use rt_texture::upload::is_compressed;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::Relaxed};

/// Levels of a `VkImage` at most, and of a copy of one.
const LEVELS: u32 = 16;
/// `NVN_FORMAT_RGTC2_UNORM`: its two channels lie elsewhere in an ASTC image, a blit would not bring them back.
const BC5_UNORM: i32 = 0x4b;

/// A level of all layers.
fn layers(im: &PnTexImg, level: u32) -> Layers {
    Layers {
        aspect: im.aspect,
        level,
        layer: 0,
        layers: im.layers,
    }
}

fn size(im: &PnTexImg, level: u32) -> [u32; 3] {
    [im.w, im.h, im.depth].map(|n| n.checked_shr(level).unwrap_or(0).max(1))
}

/// A level's box from its origin, for a blit.
fn whole(im: &PnTexImg, level: u32) -> [[i32; 3]; 2] {
    let [w, h, _] = size(im, level);
    [[0; 3], [w as i32, h as i32, 1]]
}

impl Tex {
    /// Every level and layer to zeros.
    fn clear(&self, im: &PnTexImg, cmd: Handle) {
        let range = Range {
            aspect: im.aspect,
            ..Range::WHOLE
        };
        let image = im.img as u64;
        // four floats for a colour, a float and an integer for depth and stencil: zeros
        let zero = [0u32; 4];
        // SAFETY: the command buffer being recorded; an image in the general layout.
        unsafe {
            if im.f.kind >= 3 {
                let zero = zero.as_ptr().cast();
                (self.vk.cmd_clear_depth_image)(cmd, image, LAYOUT_GENERAL, zero, 1, &range);
            } else {
                (self.vk.cmd_clear_color_image)(cmd, image, LAYOUT_GENERAL, &zero, 1, &range);
            }
        }
    }

    fn blit(&self, cmd: Handle, [from, to]: [u64; 2], regions: &[ImageBlit], linear: bool) {
        // SAFETY: as `clear`.
        unsafe {
            (self.vk.cmd_blit_image)(
                cmd,
                from,
                LAYOUT_GENERAL,
                to,
                LAYOUT_GENERAL,
                regions.len() as u32,
                regions.as_ptr(),
                i32::from(linear),
            );
        }
    }

    fn copy(&self, im: &PnTexImg, to: &PnTexImg, cmd: Handle) {
        let regions: Vec<_> = (0..im.levels.min(LEVELS))
            .map(|level| ImageCopy {
                from: layers(im, level),
                from_at: [0; 3],
                to: layers(im, level),
                to_at: [0; 3],
                extent: size(im, level),
            })
            .collect();
        // SAFETY: as `clear`; two images of one shape.
        unsafe {
            (self.vk.cmd_copy_image)(
                cmd,
                im.img as u64,
                LAYOUT_GENERAL,
                to.img as u64,
                LAYOUT_GENERAL,
                regions.len() as u32,
                regions.as_ptr(),
            );
        }
    }

    /// What `im` holds at the size of `to`, when the GPU drew it and its format has blits; else zeros. What was done.
    fn rescale(&self, im: &PnTexImg, to: &PnTexImg, cmd: Handle) -> &'static CStr {
        static SAID: AtomicI32 = AtomicI32::new(0);
        if im.rsc != 0 && to.rsc == 0 {
            crate::exec::note_arm_res_scale_down(self.dev.arm_driver, self.live());
        }
        let feats = self.image_features(im.f.vk);
        let drawn = im.gpu_owned != 0;
        if drawn && feats & FEAT_BLIT_SRC != 0 && feats & FEAT_BLIT_DST != 0 {
            let part = Layers {
                aspect: im.aspect,
                ..Layers::FIRST
            };
            let region = ImageBlit {
                from: part,
                from_box: whole(im, 0),
                to: part,
                to_box: whole(to, 0),
            };
            let linear = im.f.kind == 0 && feats & FEATURE_SAMPLED_LINEAR != 0;
            self.blit(cmd, [im.img as u64, to.img as u64], &[region], linear);
            return if linear {
                c"content blitted (linear)"
            } else {
                c"content blitted (nearest)"
            };
        }
        self.clear(to, cmd);
        if !drawn {
            return c"cleared (nothing drawn into it yet)";
        }
        self.red_once(&SAID, || {
            format!(
                "res scale: texture serial {} {}x{} VkFormat {} changes scale without its content: the device has no blit for the format, the image starts cleared (first case; the game draws it again or a frame shows the gap)",
                im.serial, im.d.width, im.d.height, im.f.vk
            )
        });
        c"CONTENT DROPPED (the format has no blit): cleared"
    }

    /// The content of an image that held ASTC blocks and is uncompressed now, when its storage does not have it.
    fn keep_demoted(&self, im: &PnTexImg, was: &Was, cmd: Handle, why: &str) {
        static BLITTED: AtomicBool = AtomicBool::new(false);
        static CLEARED: AtomicI32 = AtomicI32::new(0);
        let can = was.has_content && was.image != 0 && im.levels > 0 && im.d.format != BC5_UNORM;
        let feats = |format| if can { self.image_features(format) } else { 0 };
        let plan = astc_demote_plan(&PnAstcDemotePlanIn {
            gpu_owned: im.gpu_owned != 0,
            old_inited: was.has_content,
            has_cb: can,
            src_feats: feats(was.format),
            dst_feats: feats(im.f.vk),
            src_usage: was.usage,
            dst_usage: im.usage,
            dst_kind: im.f.kind,
            compute_fallback_ok: false,
        });
        let name = || {
            format!(
                "serial {} {}x{} format {} ({why})",
                im.serial,
                im.w,
                im.h,
                Hex(u64::from(im.d.format as u32))
            )
        };
        if plan == PnAstcDemotePreserve::BlitImage {
            let regions: Vec<_> = (0..im.levels.min(LEVELS))
                .map(|level| {
                    let part = Layers {
                        aspect: ASPECT_COLOR,
                        ..layers(im, level)
                    };
                    let all = whole(im, level);
                    ImageBlit {
                        from: part,
                        from_box: all,
                        to: part,
                        to_box: all,
                    }
                })
                .collect();
            // SAFETY: the command buffer being recorded.
            unsafe { (self.host.barrier)(cmd, c"contents.rs".as_ptr(), line!() as c_int) };
            self.blit(cmd, [was.image, im.img as u64], &regions, false);
            if !BLITTED.swap(true, Relaxed) {
                self.log(format!(
                    "astc transcode: preserved gpu-owned {} via blit",
                    name()
                ));
            }
            return;
        }
        if im.gpu_owned != 0 {
            self.red_once(&CLEARED, || {
                format!(
                    "astc transcode: demoted gpu-owned {}; previous GPU content cleared",
                    name()
                )
            });
        }
        if !is_compressed(&im.f) && im.f.kind < 3 && im.usage & USAGE_TRANSFER_DST != 0 {
            self.clear(im, cmd);
        }
    }
}

/// The `VkImage` an image had before.
struct Was {
    image: u64,
    format: i32,
    usage: u32,
    /// It has content a command can read now.
    has_content: bool,
}

/// Every level and layer of an image that is not block-compressed becomes zero.
///
/// # Safety
///
/// `im` is an image in the general layout; `cmd` is being recorded by this thread, outside a render pass.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_image_clear(im: *const PnTexImg, cmd: *mut c_void) {
    if let Some(t) = tex() {
        // SAFETY: `vka_tex.c` passes a live mutable image under the cache lock in GENERAL layout.
        if unsafe {
            super::vpool_spill::try_restore(t, super::lifetime::cache(), im.cast_mut(), cmd)
        } {
            return;
        }
        // SAFETY: as documented.
        t.clear(unsafe { &*im }, cmd);
    }
}

/// All that `from` holds into `to`, an image of its shape.
///
/// # Safety
///
/// As for [`pn_vkb_tex_image_clear`], for both.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_image_copy(
    from: *const PnTexImg,
    to: *const PnTexImg,
    cmd: *mut c_void,
) {
    if let Some(t) = tex() {
        // SAFETY: as documented.
        unsafe { t.copy(&*from, &*to, cmd) };
    }
}

/// What the GPU drew into `from` at the size of `to` (`DM_RES_SCALE`), or zeros; in words, what was done.
///
/// # Safety
///
/// As for [`pn_vkb_tex_image_clear`], for both; they have one level and layer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_image_rescale(
    from: *const PnTexImg,
    to: *const PnTexImg,
    cmd: *mut c_void,
) -> *const c_char {
    // SAFETY: as documented.
    tex()
        .map_or(c"", |t| unsafe { t.rescale(&*from, &*to, cmd) })
        .as_ptr()
}

/// The content of `im`, which was `image` with ASTC blocks in `format` and is uncompressed now, when its storage does not
/// have it: what the GPU wrote, blitted if it can be, else zeros. `has_content`: `image` has some and can be read now.
/// `why` it is uncompressed, for the log, may be null.
///
/// # Safety
///
/// As for [`pn_vkb_tex_image_clear`]; `image` is in the general layout; `why` is null or a text.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_keep_demoted(
    im: *const PnTexImg,
    image: u64,
    format: i32,
    usage: u32,
    has_content: bool,
    cmd: *mut c_void,
    why: *const c_char,
) {
    let Some(t) = tex() else {
        return;
    };
    let why = if why.is_null() {
        c"fallback"
    } else {
        // SAFETY: as documented.
        unsafe { CStr::from_ptr(why) }
    };
    let was = Was {
        image,
        format,
        usage,
        has_content,
    };
    // SAFETY: as documented.
    t.keep_demoted(unsafe { &*im }, &was, cmd, &why.to_string_lossy());
}
