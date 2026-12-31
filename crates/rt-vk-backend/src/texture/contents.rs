// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What an image holds that does not come from the game's memory: zeros, or what the image it takes the place of held.

use super::buffers::destroy_view;
use super::compute::{End, Kernel, KernelInfo};
use super::vk::*;
use super::{Tex, tex};
use crate::diag::cfmt::Hex;
use rt_texture::astc_state::{PnAstcDemotePlanIn, PnAstcDemotePreserve, astc_demote_plan};
use rt_texture::format::{FEAT_BLIT_DST, FEAT_BLIT_SRC, astc_compose_swizzle, astc_moves_channels};
use rt_texture::image::PnTexImg;
use rt_texture::two_channels_spv::TWO_CHANNELS_SPV;
use rt_texture::upload::is_compressed;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::{from_ref, null};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::Relaxed};

/// Levels of a `VkImage` at most, and of a copy of one.
const LEVELS: u32 = 16;
/// The bytes of a texel of two channels, and of the word the shader writes two of them in.
const TWO_CHANNELS: usize = 2;
const WORD: usize = 4;

/// BC5 images that kept what the GPU wrote (`tex.bc5_keep`).
pub(crate) static UNMIXED: AtomicU32 = AtomicU32::new(0);

pub(crate) fn unmixed() -> u32 {
    UNMIXED.load(Relaxed)
}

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

/// Every level (0 first) of every layer.
fn parts(im: &PnTexImg) -> impl Iterator<Item = (u32, u32)> {
    let layers = im.layers;
    (0..im.levels.min(LEVELS)).flat_map(move |level| (0..layers).map(move |layer| (level, layer)))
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
        let mut marks = None;
        if im.rsc != 0 && to.rsc == 0 {
            crate::exec::note_arm_res_scale_down(self.dev.arm_driver, self.live());
            marks = self.scale_change_begins(im, to, cmd);
        }
        let done = self.rescale_content(im, to, cmd);
        if let Some(after) = marks {
            self.scale_change_ends(after, cmd);
        }
        done
    }

    fn rescale_content(&self, im: &PnTexImg, to: &PnTexImg, cmd: Handle) -> &'static CStr {
        static SAID: AtomicI32 = AtomicI32::new(0);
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

    /// The shader that reads two channels of an image into a buffer: tried once.
    fn two_channels(&self) -> Option<&'static Kernel> {
        static KERNEL: OnceLock<Option<Kernel>> = OnceLock::new();
        let make = || {
            // texels are fetched: only the kind of the descriptor asks for one
            let sampler = SamplerInfo::default();
            let info = KernelInfo {
                code: TWO_CHANNELS_SPV,
                sampler: Vk::make(self.device(), self.vk.create_sampler, &sampler).ok()?,
                writes_image: false,
                constants: size_of::<[u32; 2]>(),
                in_frame: true,
                stop: null(),
            };
            self.make_kernel(&info).ok().map(|(k, _)| k)
        };
        KERNEL.get_or_init(make).as_ref()
    }

    /// Every level and layer of `was`, an ASTC image of BC5 blocks, into `im`, its R8G8 one: G lies in alpha there
    /// ([`astc_compose_swizzle`]). By a compute pass and a buffer: Arm's driver can lose a channel of a pass that draws into
    /// an R8G8 image (`scratch.rs`). false: `im` is as it was.
    fn unmix(&self, im: &PnTexImg, was: &Was, cmd: Handle) -> bool {
        let Some(k) = self.two_channels() else {
            return false;
        };
        if usize::from(im.f.bpb) != TWO_CHANNELS {
            return false;
        }
        let swizzle = astc_compose_swizzle(im.d.format, [0; 4]).map(i32::from);
        let barrier = |line: u32| {
            // SAFETY: the command buffer being recorded.
            unsafe { (self.host.barrier)(cmd, c"contents.rs".as_ptr(), line as c_int) }
        };
        let mut copies = Vec::new();
        barrier(line!());
        self.bind_kernel(cmd, k);
        for (level, layer) in parts(im) {
            let done =
                self.unmix_part(cmd, k, (im, was.image, was.format), (level, layer), swizzle);
            let Some(copy) = done else {
                break;
            };
            copies.push(copy);
        }
        // SAFETY: a note to the replay.
        unsafe { (self.host.pipeline_changed)() };
        if copies.len() != parts(im).count() {
            return false;
        }
        barrier(line!());
        for (buffer, region) in &copies {
            self.copy_in(cmd, *buffer, im, std::slice::from_ref(region));
        }
        UNMIXED.fetch_add(1, Relaxed);
        true
    }

    /// Records a level of a layer into scratch; the copy from there.
    fn unmix_part(
        &self,
        cmd: Handle,
        k: &Kernel,
        (im, image, format): (&PnTexImg, u64, i32),
        (level, layer): (u32, u32),
        swizzle: [i32; 4],
    ) -> Option<(u64, BufferImageCopy)> {
        let extent @ [w, h, _] = size(im, level);
        let row = w.div_ceil((WORD / TWO_CHANNELS) as u32);
        let bytes = row as usize * WORD * h as usize;
        if bytes > self.dev.storage_buffer_range as usize {
            return None;
        }
        let to = self.scratch(bytes, self.dev.storage_buffer_align.max(WORD as u64))?;
        let usage = ViewUsageInfo {
            usage: USAGE_SAMPLED,
            ..Default::default()
        };
        let info = ImageViewInfo {
            next: from_ref(&usage).cast(),
            image,
            view_type: VIEW_2D,
            format,
            swizzle,
            range: Range {
                level,
                layer,
                ..Range::FIRST
            },
            ..Default::default()
        };
        let view = Vk::make(self.device(), self.vk.create_image_view, &info).ok()?;
        // SAFETY: the callback takes the view, once the GPU is past what is being recorded.
        unsafe { (self.host.after)(self.last_fence(), Some(destroy_view), view as *mut c_void) };
        let rows = End::Buffer(BufferPart {
            buffer: to.buffer,
            offset: to.offset,
            range: bytes as u64,
        });
        if !self.bind_buffers(cmd, k, &End::Image(view), &rows) {
            return None;
        }
        self.dispatch(cmd, k, &[w, h], [row.div_ceil(8), h.div_ceil(8)]);
        let region = BufferImageCopy {
            buffer_offset: to.offset,
            row_length: row * (WORD / TWO_CHANNELS) as u32,
            aspect: ASPECT_COLOR,
            level,
            layer,
            layers: 1,
            extent,
            ..Default::default()
        };
        Some((to.buffer, region))
    }

    /// The content of an image that held ASTC blocks and is uncompressed now, when its storage does not have it.
    fn keep_demoted(&self, im: &PnTexImg, was: &Was, cmd: Handle, why: &str) {
        static BLITTED: AtomicBool = AtomicBool::new(false);
        static UNMIXED_SAID: AtomicBool = AtomicBool::new(false);
        static CLEARED: AtomicI32 = AtomicI32::new(0);
        let can = was.has_content && was.image != 0 && im.levels > 0;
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
            moved_channels: astc_moves_channels(im.d.format),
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
        if plan == PnAstcDemotePreserve::ComputeDecode && self.unmix(im, was, cmd) {
            if !UNMIXED_SAID.swap(true, Relaxed) {
                self.log(format!(
                    "astc transcode: preserved gpu-owned {} via compute",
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
