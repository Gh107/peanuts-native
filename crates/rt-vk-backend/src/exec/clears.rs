// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Clears of textures: the bound targets' (`ClearColor`, `ClearDepthStencil`) and any other's (`ClearTexture`).
//!
//! A clear of a bound target goes into the render pass over it where it can: a title screen's 63 draws took 59 passes when
//! each clear and rebinding ended the pass. `DM_VK_PASS_CLEARS=0` keeps them all outside. Outside a pass, a clear of a whole
//! level is the image's, any other a pass of its own. A clear that leaves channels or stencil bits as they are is a draw
//! ([`super::rect`]), since Vulkan's clears write all of them.

use super::rect::{self, Refused, Value};
use super::vk::*;
use super::{EXEC, PnVkbExecHost};
use crate::facts::PnVkbRect;
use crate::texture::pn_vkb_tex_format;
use rt_ir::objects::{PnNvnTexture, PnNvnTextureView};
use rt_ir::{PClearColor, PClearDs, PClearTex, PScissor, PSetRt};
use rt_rendergraph::{PN_RG_END_CLEAR, pn_rg_clear_load_ops, pn_rg_color_clear_value};
use rt_texture::format::PnFormatPlan;
use rt_texture::image::PnTexImg;
use rt_texture::res_scale::{pn_tex_rs_region, pn_tex_rs_span};
use rt_texture::soft::pn_tex_image_level;
use rt_texture::views::pn_tex_channel_mask;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

const HERE: &CStr = c"clears.rs";
/// `VK_FORMAT_D16_UNORM`, `VK_FORMAT_D32_SFLOAT`.
const D16: i32 = 124;
const D32F: i32 = 126;
/// `NVN_TEXTURE_TARGET_3D`.
const TARGET_3D: i32 = 2;

/// A clear of a level's rectangle, as the pass it may go into takes it (`vka_pclear`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbClear {
    /// The bound colour target, -1: the depth and stencil one.
    pub target: c_int,
    pub image: *mut PnTexImg,
    pub format: i32,
    pub aspects: u32,
    pub level: u32,
    pub layer: u32,
    pub layers: u32,
    pub rect: PnVkbRect,
    /// The rectangle is the whole level.
    pub whole: c_int,
    /// The value outside a pass, and inside one, where an sRGB view encodes it.
    pub outside: PnVkbClearValue,
    pub inside: PnVkbClearValue,
}

/// What a clear needs of the replay.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbClearHost {
    /// The command buffer being recorded, null = none. The ends of a pass may leave none.
    pub cmd: unsafe extern "C" fn() -> *mut c_void,
    /// Ends the open pass, for a cause (`PN_RG_END_*`).
    pub end_pass: unsafe extern "C" fn(cause: u32),
    /// Before a clear of the bound targets: a pass over others, and clears that wait for one, end.
    pub prepare: unsafe extern "C" fn(),
    /// Brings the bound targets to one scale; below 0 it cannot be done now (`DM_RES_SCALE`).
    pub rescale: unsafe extern "C" fn() -> c_int,
    /// Takes a clear of a bound target into the pass over them; 0 = it has to be made outside.
    pub in_pass: unsafe extern "C" fn(clear: *const PnVkbClear) -> c_int,
    /// A texture's image, made at its first use; null = it has none.
    pub image: unsafe extern "C" fn(tex: *const PnNvnTexture, cmd: *mut c_void) -> *mut PnTexImg,
    /// Gives an image that shares the memory of zeros its own.
    pub own: unsafe extern "C" fn(image: *mut PnTexImg, cmd: *mut c_void),
    /// A view of an image; 0 = there is none.
    pub view: unsafe extern "C" fn(
        image: *mut PnTexImg,
        format: i32,
        kind: i32,
        aspects: u32,
        level: u32,
        levels: u32,
        layer: u32,
        layers: u32,
    ) -> u64,
    /// The GPU writes the image; `line` of `file` says where.
    pub written: unsafe extern "C" fn(image: *mut PnTexImg, file: *const c_char, line: c_int),
    /// An operation is recorded, before the barrier that ends it: the statistics count it to that barrier.
    pub operation: unsafe extern "C" fn(),
    /// The image is cleared as a colour target through a view that is sRGB or not (texture readback).
    pub as_target: unsafe extern "C" fn(image: *mut PnTexImg, srgb: bool),
    /// A full memory barrier, and one from a stage and its accesses to everything after it.
    pub barrier: unsafe extern "C" fn(cmd: *mut c_void, file: *const c_char, line: c_int),
    pub barrier_from: unsafe extern "C" fn(
        cmd: *mut c_void,
        stage: u32,
        access: u32,
        file: *const c_char,
        line: c_int,
    ),
    /// Around a pass that only clears the image: before it, and its barrier from a stage and its accesses to everything.
    pub clear_only: unsafe extern "C" fn(cmd: *mut c_void, image: *const PnTexImg),
    pub clear_end:
        unsafe extern "C" fn(cmd: *mut c_void, stage: u32, access: u32, image: *const PnTexImg),
    /// Another pipeline was bound: the draws set all of their state again.
    pub pipeline_changed: unsafe extern "C" fn(),
}

/// The queue's targets, where a clear goes and how far.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbTargets {
    /// The records that set them ([`PSetRt`], [`PScissor`]). Null: none are bound; no scissor is set.
    pub targets: *const c_void,
    pub scissor: *const c_void,
    /// `DM_RES_SCALE`: images may be scaled, by so many quarters.
    pub scaled: bool,
    pub scale: u32,
    /// `DM_VK_RC_LOG`: a clear of a 3D texture is logged, in this frame.
    pub log: bool,
    pub frame: u64,
}

/// What a clear did, for the replay's counters: it went into the open pass; it was left out as its targets could not be
/// brought to one scale; it logged a line for [`PnVkbTargets::log`].
pub const PN_VKB_CLEARED_IN_PASS: u32 = 1;
pub const PN_VKB_CLEAR_UNSCALED: u32 = 2;
pub const PN_VKB_CLEAR_LOGGED: u32 = 4;

/// Where a render target's view, or a clear's, lies in an image.
struct Part {
    level: u32,
    layer: u32,
    layers: u32,
}

/// The layers of a level: a 3D texture's slices.
pub(super) fn slices(im: &PnTexImg, level: u32) -> u32 {
    if im.d.target == TARGET_3D {
        (im.depth >> level).max(1)
    } else {
        im.layers
    }
}

pub(super) fn level_size(im: &PnTexImg, level: u32) -> (u32, u32) {
    ((im.w >> level).max(1), (im.h >> level).max(1))
}

/// The texture's level as one of the image's, None where the image leaves it out.
pub(super) fn image_level(im: &PnTexImg, mut level: u32) -> Option<u32> {
    // SAFETY: a level of its own.
    let held = unsafe { pn_tex_image_level(im.base, im.levels - im.lvk, &mut level) };
    held.then(|| level + im.lvk)
}

/// The level and the layers a render target's view names, cut to what the level has.
fn target_part(im: &PnTexImg, v: Option<&PnNvnTextureView>) -> Option<Part> {
    let set = |bit| v.filter(|v| v.set & bit != 0);
    let level = set(PnNvnTextureView::LEVELS).map_or(0, |v| v.base_level.into());
    let layers = set(PnNvnTextureView::LAYERS);
    let layer: u32 = layers.map_or(0, |v| v.min_layer.into());
    let level = image_level(im, level)?;
    let left = slices(im, level).saturating_sub(layer);
    let asked = layers.map_or(0, |v| v.layers.into());
    let layers = if asked == 0 { left } else { left.min(asked) };
    (level < im.levels && layers != 0).then_some(Part {
        level,
        layer,
        layers,
    })
}

pub(super) fn format(nvn: i32) -> Option<PnFormatPlan> {
    let mut f = std::mem::MaybeUninit::uninit();
    // SAFETY: a result of its own, written when there is one.
    unsafe { (pn_vkb_tex_format(nvn, f.as_mut_ptr()) != 0).then(|| f.assume_init()) }
}

/// The format a view of `t` has.
fn view_format(t: &PnNvnTexture, v: Option<&PnNvnTextureView>) -> Option<PnFormatPlan> {
    let own = v.filter(|v| v.set & PnNvnTextureView::FORMAT != 0);
    format(own.map_or(t.d.format, |v| v.format.into()))
}

fn color_value(f: &PnFormatPlan, srgb: bool, rgba: &[f32; 4]) -> PnVkbClearValue {
    let mut out = [0; 4];
    // SAFETY: four values in, four out.
    unsafe { pn_rg_color_clear_value(f.kind, srgb, rgba.as_ptr(), out.as_mut_ptr()) };
    out
}

pub(super) fn record_view(words: &[u16; 8], has: u8) -> Option<PnNvnTextureView> {
    // SAFETY: a record's view is the object's bytes, integers all of them.
    (has != 0).then(|| unsafe { std::mem::transmute::<[u16; 8], PnNvnTextureView>(*words) })
}

/// The scissor in the pixels of the image's level: None when it leaves nothing, and whether it leaves some of it out.
pub(super) fn scissored(
    im: &PnTexImg,
    level: u32,
    scissor: Option<&PScissor>,
    scale: u32,
) -> (PnVkbRect, bool) {
    let (w, h) = level_size(im, level);
    let whole = PnVkbRect {
        x: 0,
        y: 0,
        width: w,
        height: h,
    };
    let Some(s) = scissor else {
        return (whole, false);
    };
    let side = |from: i32, size: i32, most: u32| {
        let mut a = i64::from(from.max(0));
        let mut b = i64::from(from) + i64::from(size);
        if im.rsc != 0 {
            // SAFETY: values of its own.
            unsafe { pn_tex_rs_span(&mut a, &mut b, scale) };
        }
        (a, b.min(most.into()))
    };
    let ((x0, x1), (y0, y1)) = (side(s.x, s.w, w), side(s.y, s.h, h));
    if x1 <= x0 || y1 <= y0 {
        return (
            PnVkbRect {
                width: 0,
                height: 0,
                ..whole
            },
            true,
        );
    }
    let rect = PnVkbRect {
        x: x0 as i32,
        y: y0 as i32,
        width: (x1 - x0) as u32,
        height: (y1 - y0) as u32,
    };
    (rect, rect != whole)
}

/// A clear being recorded.
struct Clearing<'a> {
    h: &'a PnVkbExecHost,
    c: &'a PnVkbClearHost,
    d: &'a Device,
    rects: &'a rect::Rects,
    t: PnVkbTargets,
}

// The callbacks take what they are given here: live images, the command buffer being recorded.
impl Clearing<'_> {
    fn cmd(&self) -> Handle {
        // SAFETY: a plain query.
        unsafe { (self.c.cmd)() }
    }

    fn end_pass(&self) -> Option<Handle> {
        // SAFETY: on the replay thread, as every clear.
        unsafe { (self.c.end_pass)(PN_RG_END_CLEAR) };
        Some(self.cmd()).filter(|c| !c.is_null())
    }

    fn written(&self, im: *mut PnTexImg, line: u32) {
        // SAFETY: a live image.
        unsafe {
            (self.c.written)(im, HERE.as_ptr(), line as c_int);
            (self.c.operation)();
        }
    }

    fn barrier(&self, cmd: Handle, line: u32) {
        // SAFETY: outside a pass.
        unsafe { (self.c.barrier)(cmd, HERE.as_ptr(), line as c_int) }
    }

    fn image(&self, t: *const PnNvnTexture) -> *mut PnTexImg {
        // SAFETY: a texture a record names lives until the replay is past it.
        unsafe { (self.c.image)(t, self.cmd()) }
    }

    fn view(&self, im: *mut PnTexImg, f: i32, aspects: u32, p: &Part, all: bool) -> u64 {
        let (kind, layers) = if all && p.layers > 1 {
            (VIEW_2D_ARRAY, p.layers)
        } else {
            (VIEW_2D, 1)
        };
        // SAFETY: a live image.
        unsafe { (self.c.view)(im, f, kind, aspects, p.level, 1, p.layer, layers) }
    }

    fn scissor(&self) -> Option<&PScissor> {
        // SAFETY: null or the queue's.
        unsafe { self.t.scissor.cast::<PScissor>().as_ref() }
    }

    /// A clear of part of a level: a pass over the attachment that clears the rectangle. `by_load`: a whole depth or stencil
    /// level, by the pass's load operations.
    fn in_own_pass(
        &self,
        c: &PnVkbClear,
        format: i32,
        aspects: u32,
        value: &PnVkbClearValue,
        by_load: bool,
    ) -> bool {
        // SAFETY: a live image.
        let im = unsafe { &*c.image };
        let color = aspects == ASPECT_COLOR;
        if im.usage & if color { USAGE_COLOR } else { USAGE_DEPTH } == 0 {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!(
                    "partial clear of a texture that cannot be an attachment (serial {} format {:#x})",
                    im.serial, im.d.format
                )
            });
            return false;
        }
        let part = Part {
            level: c.level,
            layer: c.layer,
            layers: c.layers,
        };
        let view = self.view(c.image, format, im.aspect, &part, true);
        if view == 0 {
            return false;
        }
        let (w, h) = level_size(im, c.level);
        let a = Attachment {
            view,
            layout: LAYOUT_GENERAL,
            clear: *value,
            ..Default::default()
        };
        let (mut depth, mut stencil) = (a, a);
        // SAFETY: results of its own; `VkAttachmentLoadOp`s.
        unsafe {
            let (d, s) = (&raw mut depth.load, &raw mut stencil.load);
            pn_rg_clear_load_ops(by_load, aspects, d.cast(), s.cast());
        }
        let on = |a: &Attachment, yes| if yes { &raw const *a } else { std::ptr::null() };
        let i = RenderingInfo {
            area: PnVkbRect {
                x: 0,
                y: 0,
                width: w,
                height: h,
            },
            layers: c.layers,
            color_count: color.into(),
            colors: on(&a, color),
            depth: on(&depth, im.aspect & ASPECT_DEPTH != 0),
            stencil: on(&stencil, im.aspect & ASPECT_STENCIL != 0),
            ..Default::default()
        };
        let attachment = ClearAttachment {
            aspect: aspects,
            color: 0,
            value: *value,
        };
        let rect = ClearRect {
            rect: c.rect,
            layer: 0,
            layers: c.layers,
        };
        let (cmd, f) = (self.cmd(), &self.d.fns);
        // SAFETY: the replay's own commands, outside a pass; the image is live.
        unsafe {
            (self.c.clear_only)(cmd, c.image);
            call!(f.begin_rendering(cmd, &i));
            if !by_load {
                call!(f.clear_attachments(cmd, 1, &attachment, 1, &rect));
            }
            call!(f.end_rendering(cmd));
        }
        true
    }

    fn whole_depth(&self, c: &PnVkbClear, aspects: u32, value: &PnVkbClearValue) {
        let range = Range {
            aspect: aspects,
            level: c.level,
            levels: 1,
            layer: c.layer,
            layers: c.layers,
        };
        let f = &self.d.fns;
        // SAFETY: the replay's own command, outside a pass; the image is live.
        unsafe {
            call!(f.clear_depth_image(
                self.cmd(),
                (*c.image).img as u64,
                LAYOUT_GENERAL,
                value,
                1,
                &range
            ));
        }
    }

    fn whole_color(&self, im: &PnTexImg, p: &Part, value: &PnVkbClearValue) {
        let volume = im.d.target == TARGET_3D;
        let range = Range {
            aspect: ASPECT_COLOR,
            level: p.level,
            levels: 1,
            layer: if volume { 0 } else { p.layer },
            layers: if volume { 1 } else { p.layers },
        };
        let f = &self.d.fns;
        // SAFETY: as `whole_depth`.
        unsafe {
            call!(f.clear_color_image(self.cmd(), im.img as u64, LAYOUT_GENERAL, value, 1, &range));
        }
    }

    /// The clear on the image, outside any pass, and its barrier.
    fn outside(&self, c: &PnVkbClear) {
        // SAFETY: a live image.
        let im = unsafe { &*c.image };
        // A whole depth or stencil clear: 0 an image clear, 1 a pass of its own (Turnip's image clear can leave another value
        // than asked for), 2 by that pass's load operation (Qualcomm's image clear leaves the low-resolution depth of the
        // pass before): peanuts-docs/reference/rendering.md
        let how = if c.whole != 0 {
            let live = self.h.live().map_or(-1, |l| l.ds_clear_pass.load(Relaxed));
            if live >= 0 {
                live
            } else {
                self.d.d.depth_clear
            }
        } else {
            1
        };
        let depth = |aspects, format, value: &PnVkbClearValue| {
            let passed = how != 0 && self.in_own_pass(c, format, aspects, value, how == 2);
            let whole = how == 0 || (!passed && c.whole != 0);
            if whole {
                self.whole_depth(c, aspects, value);
            }
            (passed, whole)
        };
        // a colour clear through a colour view of a depth texture is a depth clear to the red value
        if c.target >= 0 && im.f.kind == 3 && matches!(im.f.vk, D16 | D32F) {
            let red = f32::from_bits(c.outside[0]);
            // (a NaN clears to 0)
            let z = if red > 0.0 { red.min(1.0) } else { 0.0 };
            let (passed, whole) = depth(ASPECT_DEPTH, im.f.vk, &[z.to_bits(), 0, 0, 0]);
            if whole {
                self.barrier_from(STAGE_TRANSFER, ACCESS_TRANSFER_WRITE, line!());
            } else if passed {
                self.clear_end(STAGE_DEPTH_TESTS, ACCESS_DEPTH_WRITE, c.image);
            }
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.log_first(&SAID, || {
                format!(
                    "depth texture cleared through a colour view: serial {} VkFormat {} {}x{} level {} layers {}+{} {} depth {}",
                    im.serial, im.f.vk, im.w, im.h, c.level, c.layer, c.layers,
                    if c.whole != 0 { "whole" } else { "part" },
                    general(z.into())
                )
            });
            return;
        }
        let (passed, whole) = if c.target >= 0 {
            // (some of a 3D texture's slices: through a 2D array view of them)
            let some = im.d.target == TARGET_3D && (c.layer != 0 || c.layers < slices(im, c.level));
            if c.whole != 0 && c.format == im.f.vk && !some {
                let part = Part {
                    level: c.level,
                    layer: c.layer,
                    layers: c.layers,
                };
                self.whole_color(im, &part, &c.outside);
                (false, true)
            } else {
                (
                    self.in_own_pass(c, c.format, ASPECT_COLOR, &c.outside, false),
                    false,
                )
            }
        } else {
            let done = depth(c.aspects, im.f.vk, &c.outside);
            static SAID: AtomicI32 = AtomicI32::new(0);
            if c.whole != 0 {
                self.log_first(&SAID, || {
                    format!(
                        "whole depth / stencil clear outside a pass: serial {} VkFormat {} {}x{} depth {} stencil {}, DM_VK_DS_CLEAR_PASS {how}",
                        im.serial, im.f.vk, im.w, im.h,
                        general(f32::from_bits(c.outside[0]).into()), c.outside[1]
                    )
                });
            }
            (done.0, !done.0 && c.whole != 0)
        };
        if whole {
            self.barrier_from(STAGE_TRANSFER, ACCESS_TRANSFER_WRITE, line!());
        } else if passed {
            let stages = STAGE_COLOR_OUTPUT | STAGE_DEPTH_TESTS;
            self.clear_end(stages, ACCESS_COLOR_WRITE | ACCESS_DEPTH_WRITE, c.image);
        }
    }

    fn barrier_from(&self, stage: u32, access: u32, line: u32) {
        // SAFETY: outside a pass.
        unsafe { (self.c.barrier_from)(self.cmd(), stage, access, HERE.as_ptr(), line as c_int) }
    }

    fn clear_end(&self, stage: u32, access: u32, im: *const PnTexImg) {
        // SAFETY: outside a pass; a live image.
        unsafe { (self.c.clear_end)(self.cmd(), stage, access, im) }
    }

    #[cold]
    fn log_first(&self, said: &AtomicI32, line: impl FnOnce() -> String) {
        if said.fetch_add(1, Relaxed) < 4 {
            self.h.log(line());
        }
    }

    /// Into the pass over the targets, else outside it: [`PN_VKB_CLEARED_IN_PASS`] or 0. The pass is ended in the second case.
    fn pass_or_end(&self, c: &PnVkbClear) -> u32 {
        let on = self.h.live().is_none_or(|l| l.pass_clears.load(Relaxed));
        // SAFETY: a clear of a bound target.
        if on && unsafe { (self.c.in_pass)(c) } != 0 {
            return PN_VKB_CLEARED_IN_PASS;
        }
        self.end_pass();
        0
    }

    /// A stencil clear with a write mask (agl clears single stencil bits it uses as masks): the triangle with a stencil test
    /// that always passes and replaces with the clear's value; the depth stays.
    fn stencil_bits(&self, im: *mut PnTexImg, p: &Part, rect: PnVkbRect, mask: u32, value: u32) {
        // SAFETY: a live image.
        let i = unsafe { &*im };
        let has_depth = i.aspect & ASPECT_DEPTH != 0;
        let formats = (i.f.vk, if has_depth { i.f.vk } else { 0 });
        let pipeline = self.rects.stencil(self.d, formats, i.samples, |r| {
            static SAID: AtomicI32 = AtomicI32::new(0);
            match r {
                Refused::Setup(r) => {
                    static SAID: AtomicI32 = AtomicI32::new(0);
                    self.h.red_once(&SAID, || {
                        format!("masked stencil clear: layout / shader {r}")
                    });
                }
                Refused::Pipeline(r) => self.h.red_once(&SAID, || {
                    format!("masked stencil clear pipeline (format {}): {r}", i.f.vk)
                }),
            }
        });
        if pipeline.1 == 0 || i.usage & USAGE_DEPTH == 0 {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!("stencil clear with write mask {mask:#x}: no pipeline, stencil left")
            });
            return;
        }
        self.layers(
            im,
            i.f.vk,
            i.aspect,
            p,
            rect,
            pipeline,
            &Value::Stencil { mask, value },
        );
    }

    /// A colour clear that leaves channels as they are (Persona 5 Royal clears only the alpha of a texture before its battle
    /// party HUD, which then draws against that alpha): the triangle with a pixel shader that writes the clear's value, under
    /// the clear's channels as the write mask, without blending. False: it is not done.
    fn channels(
        &self,
        im: *mut PnTexImg,
        f: &PnFormatPlan,
        p: &Part,
        rect: PnVkbRect,
        mask: u32,
        value: &PnVkbClearValue,
    ) {
        let mask = mask & 0xf;
        if mask == 0 {
            return;
        }
        // SAFETY: a live image.
        let i = unsafe { &*im };
        let pipeline = if i.usage & USAGE_COLOR != 0 {
            self.rects
                .color(self.d, f.vk, i.samples, mask, f.kind, |r| {
                    static SAID: AtomicI32 = AtomicI32::new(0);
                    match r {
                        Refused::Setup(r) => {
                            self.h
                                .red(format!("masked colour clear: layout / shaders {r}"));
                        }
                        Refused::Pipeline(r) => self.h.red_once(&SAID, || {
                            format!(
                                "masked colour clear pipeline (format {} mask {mask:#x}): {r}",
                                f.vk
                            )
                        }),
                    }
                })
        } else {
            (0, 0)
        };
        if pipeline.1 == 0 {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!(
                    "colour clear with channel mask {mask:#x} (serial {} format {}): no pipeline or not an attachment: skipped",
                    i.serial, f.vk
                )
            });
            return;
        }
        if !self.layers(
            im,
            f.vk,
            ASPECT_COLOR,
            p,
            rect,
            pipeline,
            &Value::Color(*value),
        ) {
            return;
        }
        static SAID: AtomicI32 = AtomicI32::new(0);
        if SAID.swap(1, Relaxed) == 0 {
            let (w, h) = level_size(i, p.level);
            self.h.log(format!(
                "colour clear with channel mask {mask:#x} drawn: serial {} {w}x{h} format {}, rect {},{} {}x{}",
                i.serial, f.vk, rect.x, rect.y, rect.width, rect.height
            ));
        }
    }

    /// Draws a value into each layer, one at a time: the vertex shader writes no layer. False: a view was missing.
    #[allow(clippy::too_many_arguments)]
    fn layers(
        &self,
        im: *mut PnTexImg,
        format: i32,
        aspects: u32,
        p: &Part,
        rect: PnVkbRect,
        pipeline: (u64, u64),
        value: &Value,
    ) -> bool {
        // SAFETY: a live image.
        let i = unsafe { &*im };
        let mut all = true;
        for layer in p.layer..p.layer + p.layers {
            let one = Part {
                level: p.level,
                layer,
                layers: 1,
            };
            let view = self.view(im, format, aspects, &one, false);
            if view == 0 {
                all = false;
                break;
            }
            let has_depth = i.aspect & ASPECT_DEPTH != 0;
            let size = level_size(i, p.level);
            rect::draw(
                self.d,
                self.cmd(),
                pipeline,
                view,
                has_depth,
                size,
                rect,
                value,
            );
        }
        // SAFETY: on the replay thread.
        unsafe { (self.c.pipeline_changed)() };
        all
    }

    /// The bound targets for a clear, once their images are at one scale: None leaves the clear out.
    fn targets(&self) -> Result<Option<&PSetRt>, u32> {
        // SAFETY: on the replay thread.
        unsafe { (self.c.prepare)() };
        if self.cmd().is_null() {
            return Err(0);
        }
        // SAFETY: null or the queue's targets.
        Ok(unsafe { self.t.targets.cast::<PSetRt>().as_ref() })
    }

    fn at_one_scale(&self) -> bool {
        // SAFETY: on the replay thread.
        !self.t.scaled || unsafe { (self.c.rescale)() } >= 0
    }

    fn color(&self, c: &PClearColor) -> u32 {
        let rt = match self.targets() {
            Ok(rt) => rt,
            Err(r) => return r,
        };
        let bound = rt.and_then(|rt| {
            let i = usize::try_from(c.index)
                .ok()
                .filter(|i| *i < 8 && c.index < rt.n)?;
            // SAFETY: null or a texture the queue has bound.
            let t = unsafe { (rt.color[i] as *const PnNvnTexture).as_ref() }?;
            Some((t, record_view(&rt.cview[i], rt.has_cview[i])))
        });
        let Some((t, v)) = bound else {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!("color clear of target {}, which is not bound", c.index)
            });
            return 0;
        };
        if c.mask == 0 {
            return 0;
        }
        if !self.at_one_scale() {
            return PN_VKB_CLEAR_UNSCALED;
        }
        let image = self.image(t);
        // SAFETY: null or a live image.
        let Some(im) = (unsafe { image.as_ref() }) else {
            return 0;
        };
        let Some(f) = view_format(t, v.as_ref()) else {
            return 0;
        };
        if f.kind >= 3 {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!("color clear of a depth texture (format {:#x})", t.d.format)
            });
            return 0;
        }
        // (before the clear, which may also become the next pass's load operation)
        // SAFETY: a live image.
        unsafe { (self.c.own)(image, self.cmd()) };
        let Some(p) = target_part(im, v.as_ref()) else {
            return 0;
        };
        let (rect, cut) = scissored(im, p.level, self.scissor(), self.t.scale);
        if rect.width == 0 {
            return 0;
        }
        let clear = PnVkbClear {
            target: c.index,
            image,
            format: f.vk,
            aspects: ASPECT_COLOR,
            level: p.level,
            layer: p.layer,
            layers: p.layers,
            rect,
            whole: (!cut).into(),
            outside: color_value(&f, f.srgb != 0, &c.rgba),
            // (in a pass the attachment is the sRGB view: the colour stays linear)
            inside: color_value(&f, false, &c.rgba),
        };
        // SAFETY: a live image. A colour clear counts as a use as a colour target, as a pass does
        unsafe { (self.c.as_target)(image, f.srgb != 0) };
        self.written(image, line!());
        let has = pn_tex_channel_mask(f.view);
        if c.mask as u32 & has != has {
            if self.end_pass().is_some() {
                self.channels(image, &f, &p, rect, c.mask as u32, &clear.outside);
                self.barrier(self.cmd(), line!());
            }
            return 0;
        }
        let mut did = self.pass_or_end(&clear);
        if self.cmd().is_null() {
            return did;
        }
        let in_pass = did & PN_VKB_CLEARED_IN_PASS != 0;
        if !in_pass {
            self.outside(&clear);
        }
        if self.t.log && im.d.target == TARGET_3D {
            did |= PN_VKB_CLEAR_LOGGED;
            let [r, g, b, a] = c.rgba.map(|v| general(v.into()));
            self.h.log(format!(
                "rc 3d clear: frame {} serial {} {}x{}x{} fmt {:#x} level {} slices {}+{} of {}, {}, {}, rgba {r} {g} {b} {a}",
                self.t.frame, im.serial, im.w, im.h, slices(im, 0), t.d.format, p.level, p.layer, p.layers,
                slices(im, p.level),
                if cut { "scissored" } else { "whole" },
                if in_pass { "in the pass" } else { "outside" },
            ));
        }
        did
    }

    fn depth(&self, c: &PClearDs) -> u32 {
        let rt = match self.targets() {
            Ok(rt) => rt,
            Err(r) => return r,
        };
        // SAFETY: null or a texture the queue has bound.
        let bound =
            rt.and_then(|rt| Some((rt, unsafe { (rt.depth as *const PnNvnTexture).as_ref() }?)));
        let Some((rt, t)) = bound else {
            return 0;
        };
        if !self.at_one_scale() {
            return PN_VKB_CLEAR_UNSCALED;
        }
        let image = self.image(t);
        // SAFETY: null or a live image.
        let Some(im) = (unsafe { image.as_ref() }).filter(|im| im.f.kind >= 3) else {
            return 0;
        };
        // SAFETY: a live image.
        unsafe { (self.c.own)(image, self.cmd()) };
        let (bits, value) = (c.stencil_mask as u32 & 0xff, c.stencil as u32 & 0xff);
        let has = |aspect| im.aspect & aspect;
        let mut aspects = if c.depth_mask != 0 {
            has(ASPECT_DEPTH)
        } else {
            0
        };
        if bits == 0xff {
            aspects |= has(ASPECT_STENCIL);
        }
        let masked = bits != 0 && bits != 0xff && has(ASPECT_STENCIL) != 0;
        if aspects == 0 && !masked {
            return 0;
        }
        let Some(p) = target_part(im, record_view(&rt.dview, rt.has_dview).as_ref()) else {
            return 0;
        };
        let (rect, cut) = scissored(im, p.level, self.scissor(), self.t.scale);
        if rect.width == 0 {
            return 0;
        }
        let clear_value = [c.depth.to_bits(), value, 0, 0];
        let clear = PnVkbClear {
            target: -1,
            image,
            format: im.f.vk,
            aspects,
            level: p.level,
            layer: p.layer,
            layers: p.layers,
            rect,
            whole: (!cut).into(),
            outside: clear_value,
            inside: clear_value,
        };
        if masked {
            if self.end_pass().is_none() {
                return 0;
            }
            self.stencil_bits(image, &p, rect, bits, value);
            self.written(image, line!());
            self.barrier(self.cmd(), line!());
            if aspects == 0 {
                return 0;
            }
            self.outside(&clear);
            self.written(image, line!());
            return 0;
        } else if self.pass_or_end(&clear) != 0 {
            self.written(image, line!());
            return PN_VKB_CLEARED_IN_PASS;
        } else if self.cmd().is_null() {
            return 0;
        }
        self.outside(&clear);
        self.written(image, line!());
        0
    }

    fn texture(&self, c: &PClearTex) -> u32 {
        // SAFETY: null or a texture the record names.
        let Some(t) = (unsafe { (c.tex as *const PnNvnTexture).as_ref() }) else {
            return 0;
        };
        let v = record_view(&c.view, c.has_view);
        let image = self.image(t);
        // SAFETY: null or a live image.
        let Some(im) = (unsafe { image.as_ref() }) else {
            return 0;
        };
        let Some(f) = view_format(t, v.as_ref()) else {
            return 0;
        };
        if f.kind >= 3 {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!(
                    "ClearTexture of a depth / stencil texture (format {:#x})",
                    t.d.format
                )
            });
            return 0;
        }
        if c.mask & 0xf == 0 {
            return 0;
        }
        // SAFETY: a live image.
        unsafe { (self.c.own)(image, self.cmd()) };
        let set = |bit| v.as_ref().filter(|v| v.set & bit != 0);
        let [mut x, mut y, z, mut w, mut h, depth] = c.r;
        let Some(level) = image_level(
            im,
            set(PnNvnTextureView::LEVELS).map_or(0, |v| v.base_level.into()),
        ) else {
            return 0;
        };
        let first = set(PnNvnTextureView::LAYERS).map_or(0, |v| v.min_layer.into());
        let layer = u32::wrapping_add(first, z as u32);
        let all = slices(im, level);
        if layer >= all {
            return 0;
        }
        let p = Part {
            level,
            layer,
            layers: (all - layer).min(depth.max(1) as u32),
        };
        let volume = im.d.target == TARGET_3D;
        let (lw, lh) = level_size(im, level);
        if im.rsc != 0 {
            // SAFETY: values of its own.
            let inside = unsafe {
                pn_tex_rs_region(&mut x, &mut w, im.d.width, self.t.scale) != 0
                    && pn_tex_rs_region(&mut y, &mut h, im.d.height, self.t.scale) != 0
            };
            if !inside {
                return 0;
            }
        }
        let value = if c.is_uint != 0 {
            c.c
        } else {
            color_value(&f, f.srgb != 0, &c.c.map(f32::from_bits))
        };
        let has = pn_tex_channel_mask(f.view);
        if c.mask as u32 & has != has {
            if volume {
                static SAID: AtomicI32 = AtomicI32::new(0);
                self.h.red_once(&SAID, || {
                    format!("ClearTexture with channel mask {:#x} of a 3D texture is not on Vulkan yet: skipped", c.mask)
                });
                return 0;
            }
            if self.end_pass().is_none() {
                return 0;
            }
            let side = |from: i32, size: i32, most: u32| {
                let to = (i64::from(from) + i64::from(size)).min(most.into());
                (from.max(0), to - i64::from(from.max(0)))
            };
            let ((x, w), (y, h)) = (side(x, w, lw), side(y, h, lh));
            if w <= 0 || h <= 0 {
                return 0;
            }
            let (w, h) = (w as u32, h as u32);
            self.channels(
                image,
                &f,
                &p,
                PnVkbRect {
                    x,
                    y,
                    width: w,
                    height: h,
                },
                c.mask as u32,
                &value,
            );
            self.written(image, line!());
            self.barrier(self.cmd(), line!());
            return 0;
        }
        let covers = x == 0 && y == 0 && w as u32 >= lw && h as u32 >= lh;
        if covers && f.vk == im.f.vk && (!volume || (p.layer == 0 && p.layers == all)) {
            self.whole_color(im, &p, &value);
        } else {
            let part = PnVkbClear {
                target: 0,
                image,
                format: f.vk,
                aspects: ASPECT_COLOR,
                level: p.level,
                layer: p.layer,
                layers: p.layers,
                rect: PnVkbRect {
                    x,
                    y,
                    width: w as u32,
                    height: h as u32,
                },
                whole: 0,
                outside: value,
                inside: value,
            };
            self.in_own_pass(&part, f.vk, ASPECT_COLOR, &value, false);
        }
        let mut did = 0;
        if self.t.log && volume {
            did |= PN_VKB_CLEAR_LOGGED;
            let own = if f.vk == im.f.vk {
                "own format"
            } else {
                "view format"
            };
            let [r, g, b, a] = value;
            self.h.log(format!(
                "rc 3d cleartexture: frame {} serial {} {}x{}x{} fmt {:#x} level {} slices {}+{} of {all}, rect {x},{y} {w}x{h}, {own}, value {r:08x} {g:08x} {b:08x} {a:08x}",
                self.t.frame, im.serial, im.w, im.h, slices(im, 0), t.d.format, p.level, p.layer, p.layers,
            ));
        }
        self.written(image, line!());
        self.barrier(self.cmd(), line!());
        did
    }
}

/// C's `%g`.
fn general(v: f64) -> String {
    if v == 0.0 || !v.is_finite() {
        return if v.is_nan() {
            "nan".into()
        } else {
            v.to_string()
        };
    }
    // six digits, rounded; the exponent decides the form
    let text = format!("{v:.5e}");
    let (digits, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let short = |s: &str| {
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_owned()
        } else {
            s.to_owned()
        }
    };
    if (-4..6).contains(&exponent) {
        short(&format!("{v:.*}", (5 - exponent) as usize))
    } else {
        let sign = if exponent < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", short(digits), exponent.abs())
    }
}

static CLEARS: std::sync::OnceLock<PnVkbClearHost> = std::sync::OnceLock::new();

/// Hands over what a clear needs of the replay. The first call counts.
///
/// # Safety
///
/// `c` points to it; the callbacks stay callable from the replay thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_clear_host(c: *const PnVkbClearHost) {
    // SAFETY: as documented.
    if let Some(c) = unsafe { c.as_ref() } {
        let _ = CLEARS.set(*c);
    }
}

/// What the replay handed over for the clears.
pub(super) fn host() -> Option<&'static PnVkbClearHost> {
    CLEARS.get()
}

fn clearing<T: Default>(t: PnVkbTargets, f: impl FnOnce(&Clearing<'_>) -> T) -> T {
    let (Some(h), Some(c), Some(d)) = (super::host(), host(), super::device()) else {
        return T::default();
    };
    f(&Clearing {
        h,
        c,
        d,
        rects: &EXEC.rects,
        t,
    })
}

/// `ClearColor` of a bound target: what it did (`PN_VKB_CLEAR*`).
///
/// # Safety
///
/// `t` is the queue's state and `c` the record; on the replay thread, with a command buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_clear_color(t: *const PnVkbTargets, c: *const c_void) -> u32 {
    // SAFETY: as documented.
    let (t, c) = unsafe { (*t, &*c.cast::<PClearColor>()) };
    clearing(t, |x| x.color(c))
}

/// `ClearDepthStencil` of the bound target, as [`pn_vkb_clear_color`].
///
/// # Safety
///
/// As there.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_clear_depth(t: *const PnVkbTargets, c: *const c_void) -> u32 {
    // SAFETY: as documented.
    let (t, c) = unsafe { (*t, &*c.cast::<PClearDs>()) };
    clearing(t, |x| x.depth(c))
}

/// `ClearTexture`, outside a pass, as [`pn_vkb_clear_color`].
///
/// # Safety
///
/// As there.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_clear_texture(t: *const PnVkbTargets, c: *const c_void) -> u32 {
    // SAFETY: as documented.
    let (t, c) = unsafe { (*t, &*c.cast::<PClearTex>()) };
    clearing(t, |x| x.texture(c))
}

/// The scissor (null: none) in the pixels of an image's level, into `out`: 1 when it leaves some of the level out. An empty
/// one leaves nothing.
///
/// # Safety
///
/// The image is live, `out` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_scissored(
    im: *const PnTexImg,
    level: u32,
    scissor: *const c_void,
    scale: u32,
    out: *mut PnVkbRect,
) -> c_int {
    // SAFETY: as documented.
    let (rect, cut) = unsafe { scissored(&*im, level, scissor.cast::<PScissor>().as_ref(), scale) };
    // SAFETY: as documented.
    unsafe { *out = rect };
    cut.into()
}

/// A clear a pass did not take after all: on the image, outside any pass, then a barrier.
///
/// # Safety
///
/// `c` is valid with a live image; on the replay thread, with a command buffer and no pass open.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_clear_outside(c: *const PnVkbClear) {
    let none = PnVkbTargets {
        targets: std::ptr::null(),
        scissor: std::ptr::null(),
        scaled: false,
        scale: 0,
        log: false,
        frame: 0,
    };
    // SAFETY: as documented.
    clearing(none, |x| x.outside(unsafe { &*c }));
}

#[cfg(test)]
mod tests {
    use super::general;

    #[test]
    fn a_number_is_written_as_c_writes_it() {
        for (v, text) in [
            (0.0, "0"),
            (1.0, "1"),
            (-2.5, "-2.5"),
            (0.1, "0.1"),
            (1e5, "100000"),
            (1e6, "1e+06"),
            (123_456.7, "123457"),
            (0.000_12, "0.00012"),
            (0.000_012, "1.2e-05"),
            (999_999.5, "1e+06"),
            (f64::INFINITY, "inf"),
        ] {
            assert_eq!(general(v), text);
        }
    }
}
