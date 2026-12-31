// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Rectangles drawn out of a texture: a triangle over the whole viewport ([`super::rect`]) whose texture coordinates are an
//! affine map onto the source rectangle, so a mirror is a negative scale.
//!
//! A scaled or mirrored depth copy into a format the driver has no blit destination for is drawn so (`T2T_DEPTH_DRAW`), and
//! a depth resolve: a pixel shader samples the source level (nearest, as the blit) and writes the depth, the test ALWAYS.
//! Mario Tennis Fever fills level 1 of its 7168x7168 static shadow map with a scaled copy of level 0; blitted on a driver
//! without BLIT_DST for D32, that level stayed unwritten and shadows beyond about 50 units were lost. A stencil has a draw
//! for each bit. And NVN's DrawTexture is one, in a pass for each colour target.

use super::clears::{
    PN_VKB_CLEAR_UNSCALED, PnVkbClearHost, PnVkbTargets, level_size, record_view, scissored,
    target_part, view_format,
};
use super::copies::{Address, Copying};
use super::vk::*;
use super::{EXEC, PnVkbExecHost, queries, rect};
use crate::facts::PnVkbRect;
use crate::state::{Color, PnVkbState};
use crate::texture::vk::{
    ImageUse, Layers, SamplerInfo, SetLayoutBinding, SetLayoutInfo, WriteSet,
};
use rt_ir::objects::PnNvnTexture;
use rt_ir::{PDrawTex, PScissor, PSetRt};
use rt_rendergraph::draw_texture::pn_rg_draw_axis;
use rt_rendergraph::pn_rg_t2t_stencil_spv;
use rt_texture::image::PnTexImg;
use rt_texture::res_scale::pn_tex_rs_region;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::null;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

const HERE: &CStr = c"sampled.rs";
const BOTH_STAGES: u32 = STAGE_VERTEX | STAGE_PIXEL;
const USAGE_SAMPLED: u32 = 4;
/// `VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER`.
const SAMPLED_IMAGE: i32 = 1;
/// The map's matrix and offset, and the stencil draws' bit behind them.
const MAP: u32 = 6 * 4;
const MAP_AND_BIT: u32 = 7 * 4;
/// `VkAttachmentLoadOp`, `VkAttachmentStoreOp`.
const LOAD: i32 = 0;
const DONT_CARE: i32 = 2;
const STORE: i32 = 0;
const STORE_NONE: i32 = 1_000_301_000;

/// `DrawTexture` was recorded (or had nothing to draw).
pub const PN_VKB_TEXTURE_DRAWN: u32 = 16;

/// What DrawTexture samples: `vka_draw_source`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbDrawSource {
    pub image: u64,
    /// The view's `VkImageSubresourceRange`: aspects, level and levels, layer and layers.
    pub range: [u32; 5],
    pub sampler: u64,
    pub size: [u32; 2],
}

/// What these draws need of the replay beside [`PnVkbClearHost`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbSampledHost {
    /// A descriptor set for this submission; 0 = there is none.
    pub descriptor_set: unsafe extern "C" fn(layout: u64) -> u64,
    /// The view and the sampler behind two IDs of the pools; 0 = the texture has no colour view of two dimensions.
    pub source: unsafe extern "C" fn(
        texture: c_int,
        sampler: c_int,
        cmd: *mut c_void,
        out: *mut PnVkbDrawSource,
    ) -> u64,
    /// The view of one layer of a level as a colour target; 0 = there is none.
    pub target:
        unsafe extern "C" fn(image: *mut PnTexImg, format: i32, level: u32, layer: u32) -> u64,
    /// The GPU writes a level of the image as a colour target; `line` of `file` says where.
    pub written:
        unsafe extern "C" fn(image: *mut PnTexImg, level: c_int, file: *const c_char, line: c_int),
    /// Around a draw under the render condition the GPU decides.
    pub condition_begin: unsafe extern "C" fn(),
    pub condition_end: unsafe extern "C" fn(),
}

static SAMPLED: OnceLock<PnVkbSampledHost> = OnceLock::new();

/// Hands over what these draws need of the replay. The first call counts.
///
/// # Safety
///
/// `s` points to it; the callbacks stay callable from the replay thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_sampled_host(s: *const PnVkbSampledHost) {
    // SAFETY: as documented.
    if let Some(s) = unsafe { s.as_ref() } {
        let _ = SAMPLED.set(*s);
    }
}

/// How depth is copied: a pixel shader each.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Depth {
    Copied,
    /// Sample 0 of a multisampled source.
    Resolved,
    Stencil,
}

/// Made at the first use and kept.
#[derive(Debug)]
struct Kept {
    set_layout: u64,
    layout: u64,
    triangle: u64,
    nearest: u64,
    /// The pixel shaders, by [`Depth`].
    depth: [u64; 3],
    color: u64,
    /// By format and kind, at most 16.
    depths: Vec<((i32, Depth), u64)>,
    /// By format, samples and channels.
    colors: Vec<((i32, u32, u32), u64)>,
}

/// The replay thread alone uses them.
#[derive(Debug)]
pub(super) struct Sampled(Mutex<Kept>);

/// A pipeline to draw with, and what it was made with.
struct Ready {
    set_layout: u64,
    layout: u64,
    nearest: u64,
    pipeline: u64,
}

fn once(made: &mut u64, make: impl FnOnce() -> Result<u64, i32>) -> Result<(), i32> {
    if *made == 0 {
        *made = make()?;
    }
    Ok(())
}

impl Kept {
    /// The layouts and the triangle: all of them or none.
    fn setup(&mut self, d: &Device) -> Result<(), i32> {
        if self.triangle != 0 {
            return Ok(());
        }
        let mut make = || {
            let b = SetLayoutBinding {
                binding: 0,
                kind: SAMPLED_IMAGE,
                count: 1,
                stages: STAGE_PIXEL,
                samplers: null(),
            };
            self.set_layout = d.set_layout(&SetLayoutInfo {
                // VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR
                flags: d.d.push_descriptors.into(),
                count: 1,
                bindings: &b,
                ..Default::default()
            })?;
            self.layout = d.layout_with(&[self.set_layout], BOTH_STAGES, MAP_AND_BIT)?;
            self.triangle = d.shader(&super::TRIANGLE)?;
            Ok(())
        };
        let made = make();
        if made.is_err() {
            d.drop_layouts(self.layout, self.set_layout);
            (self.layout, self.set_layout) = (0, 0);
        }
        made
    }

    fn ready(&self, pipeline: u64) -> Ready {
        Ready {
            set_layout: self.set_layout,
            layout: self.layout,
            nearest: self.nearest,
            pipeline,
        }
    }

    fn depth(
        &mut self,
        d: &Device,
        format: i32,
        kind: Depth,
        refused: impl Fn(i32),
    ) -> Option<Ready> {
        if let Some((_, p)) = self.depths.iter().find(|(k, _)| *k == (format, kind)) {
            return Some(self.ready(*p));
        }
        if self.depths.len() == 16 {
            return None;
        }
        let mut make = || {
            self.setup(d)?;
            let [copy, resolve, stencil] = &mut self.depth;
            if self.nearest == 0 {
                once(copy, || d.shader(&super::clear_shaders::COPY))?;
                once(resolve, || d.shader(&super::clear_shaders::RESOLVE))?;
                self.nearest = d.sampler(&SamplerInfo {
                    // VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE
                    wrap: [2; 3],
                    ..Default::default()
                })?;
            }
            if kind == Depth::Stencil {
                once(stencil, || {
                    let mut bytes = 0;
                    // SAFETY: a result of its own.
                    let words = unsafe { pn_rg_t2t_stencil_spv(&mut bytes) };
                    d.shader(&super::PnVkbSpirv { words, bytes })
                })?;
            }
            let into = if kind == Depth::Stencil {
                rect::Target::Stencil {
                    depth: format,
                    stencil: format,
                }
            } else {
                rect::Target::Depth(format)
            };
            let shaders = (self.triangle, self.depth[kind as usize]);
            rect::pipeline(d, self.layout, shaders, 1, into)
        };
        let p = make().map_err(refused).ok()?;
        self.depths.push(((format, kind), p));
        Some(self.ready(p))
    }

    fn color(&mut self, d: &Device, key: (i32, u32, u32), refused: impl Fn(i32)) -> Option<Ready> {
        if let Some((_, p)) = self.colors.iter().find(|(k, _)| *k == key) {
            return Some(self.ready(*p));
        }
        let (format, samples, channels) = key;
        let mut make = || {
            self.setup(d)?;
            once(&mut self.color, || d.shader(&super::TURN))?;
            let blend = [0, 0, 0, 0, 0, 0, 0, channels];
            let shaders = (self.triangle, self.color);
            let into = rect::Target::Color(format, &blend);
            rect::pipeline(d, self.layout, shaders, samples, into)
        };
        let p = make().map_err(refused).ok()?;
        self.colors.push((key, p));
        Some(self.ready(p))
    }
}

impl Sampled {
    pub const fn new() -> Self {
        Self(Mutex::new(Kept {
            set_layout: 0,
            layout: 0,
            triangle: 0,
            nearest: 0,
            depth: [0; 3],
            color: 0,
            depths: Vec::new(),
            colors: Vec::new(),
        }))
    }

    fn with<T>(&self, f: impl FnOnce(&mut Kept) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Begins the pass and sets everything but the draw over its area; false: there was no descriptor set, and nothing is recorded.
fn begin(
    d: &Device,
    s: &PnVkbSampledHost,
    cmd: Handle,
    pass: &RenderingInfo,
    ready: &Ready,
    (sampler, view): (u64, u64),
    map: &[f32; 6],
) -> bool {
    let rect = &pass.area;
    let image = ImageUse {
        sampler,
        view,
        layout: LAYOUT_GENERAL,
    };
    let mut write = WriteSet {
        count: 1,
        kind: SAMPLED_IMAGE,
        images: &image,
        ..Default::default()
    };
    let f = &d.fns;
    let push = d.d.push_descriptors;
    // SAFETY: the replay's own objects.
    unsafe {
        if !push {
            write.set = (s.descriptor_set)(ready.set_layout);
            if write.set == 0 {
                return false;
            }
            call!(f.update_sets(d.d.device, 1, &write, 0, null()));
        }
    }
    let viewport = [
        rect.x as f32,
        rect.y as f32,
        rect.width as f32,
        rect.height as f32,
        0.0,
        1.0,
    ];
    // SAFETY: the replay's own commands, for the command buffer it records, outside a pass.
    unsafe {
        call!(f.begin_rendering(cmd, pass));
        call!(f.bind_pipeline(cmd, 0, ready.pipeline));
        if push {
            call!(f.push_sets(cmd, 0, ready.layout, 0, 1, &write));
        } else {
            call!(f.bind_sets(cmd, 0, ready.layout, 0, 1, &write.set, 0, null()));
        }
        let map = map.as_ptr().cast();
        call!(f.push_constants(cmd, ready.layout, BOTH_STAGES, 0, MAP, map));
        call!(f.set_viewport(cmd, 0, 1, &viewport));
        call!(f.set_scissor(cmd, 0, 1, rect));
    }
    true
}

// The callbacks take what they are given here: live images, the command buffer being recorded.
impl Copying<'_> {
    /// Copies depth, or the stencil, by a draw that samples the source: a rectangle's corners (x, y of the first and of the
    /// last, swapped where the copy mirrors) into a rectangle. False: not done.
    pub(super) fn draw_depth(
        &self,
        (from, to): (*mut PnTexImg, *mut PnTexImg),
        (part, into): (&Layers, &Layers),
        [x0, y0, x1, y1]: [i32; 4],
        rect: PnVkbRect,
        stencil: bool,
    ) -> bool {
        // SAFETY: live images.
        let (s, d) = unsafe { (&*from, &*to) };
        let Some(host) = SAMPLED.get() else {
            return false;
        };
        if s.usage & USAGE_SAMPLED == 0 || d.usage & USAGE_DEPTH == 0 || s.depth > 1 || d.depth > 1
        {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!(
                    "scaled depth copy (serial {} → {}): the source cannot be sampled or the destination cannot be a depth attachment: not done",
                    s.serial, d.serial
                )
            });
            return false;
        }
        if s.img == d.img && part.level == into.level {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                "scaled depth copy within one level of one image: not done".into()
            });
            return false;
        }
        let kind = match (stencil, s.samples > 1) {
            (true, _) => Depth::Stencil,
            (false, true) => Depth::Resolved,
            (false, false) => Depth::Copied,
        };
        let ready = EXEC.sampled.with(|k| {
            k.depth(self.d, d.f.vk, kind, |r| {
                static SAID: AtomicI32 = AtomicI32::new(0);
                self.h
                    .red_once(&SAID, || format!("scaled depth/stencil copy pipeline: {r}"));
            })
        });
        let Some(ready) = ready else {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!(
                    "scaled depth/stencil copy (format {}): no pipeline (push descriptors: {}): not done",
                    d.f.vk,
                    c_int::from(self.d.d.push_descriptors)
                )
            });
            return false;
        };
        let (w, h) = level_size(s, part.level);
        let (w, h) = (w as f32, h as f32);
        let map = [
            x1.wrapping_sub(x0) as f32 / w,
            0.0,
            0.0,
            y1.wrapping_sub(y0) as f32 / h,
            x0 as f32 / w,
            y0 as f32 / h,
        ];
        let (format, aspect, target) = if stencil {
            (s.f.vk, ASPECT_STENCIL, d.aspect)
        } else {
            let own = if s.f.view != 0 { s.f.view } else { s.f.vk };
            (own, ASPECT_DEPTH, ASPECT_DEPTH)
        };
        self.barrier((HERE, line!()));
        let f = &self.d.fns;
        for i in 0..into.layers {
            // SAFETY: live images; the replay's own commands, outside a pass.
            unsafe {
                let view = |im, format, aspects, l: &Layers| {
                    (self.c.view)(
                        im,
                        format,
                        VIEW_2D,
                        aspects,
                        l.level,
                        1,
                        l.layer.wrapping_add(i),
                        1,
                    )
                };
                let source = view(from, format, aspect, part);
                let a = Attachment {
                    view: view(to, d.f.vk, target, into),
                    layout: LAYOUT_GENERAL,
                    ..Default::default()
                };
                let pass = RenderingInfo {
                    area: rect,
                    layers: 1,
                    depth: &a,
                    stencil: if stencil { &a } else { null() },
                    ..Default::default()
                };
                let sampled = (ready.nearest, source);
                let views = source != 0 && a.view != 0;
                let cmd = self.cmd();
                if !views || !begin(self.d, host, cmd, &pass, &ready, sampled, &map) {
                    if i > 0 {
                        (self.c.pipeline_changed)();
                    }
                    return false;
                }
                if stencil {
                    let clear = ClearAttachment {
                        aspect: ASPECT_STENCIL,
                        color: 0,
                        value: [0; 4],
                    };
                    let all = ClearRect {
                        rect,
                        layer: 0,
                        layers: 1,
                    };
                    call!(f.clear_attachments(cmd, 1, &clear, 1, &all));
                    for bit in (0..8).map(|b| 1u32 << b) {
                        let at = (&raw const bit).cast();
                        call!(f.push_constants(cmd, ready.layout, BOTH_STAGES, MAP, 4, at));
                        call!(f.set_stencil_write_mask(cmd, FRONT_AND_BACK, bit));
                        call!(f.set_stencil_reference(cmd, FRONT_AND_BACK, bit));
                        call!(f.draw(cmd, 3, 1, 0, 0));
                    }
                } else {
                    call!(f.draw(cmd, 3, 1, 0, 0));
                }
                call!(f.end_rendering(cmd));
            }
        }
        // SAFETY: a plain note: its pipeline replaced the draws' state.
        unsafe { (self.c.pipeline_changed)() };
        // the first copy of each kind
        static LOGGED: [AtomicBool; 3] = [const { AtomicBool::new(false) }; 3];
        if !LOGGED[kind as usize].swap(true, Relaxed) {
            let what = match kind {
                Depth::Stencil => "scaled stencil copy drawn",
                Depth::Resolved => "depth resolve drawn",
                Depth::Copied => "scaled depth copy drawn (format has no BLIT_DST)",
            };
            self.h.log(format!(
                "{what} (format {}): serial {} level {} → serial {} level {}, {}x{}",
                d.f.vk, s.serial, part.level, d.serial, into.level, rect.width, rect.height
            ));
        }
        true
    }
}

/// The scissor in the target's pixels. On a scaled target it takes the draw's own rule for its edges ([`pn_rg_draw_axis`]), so
/// a strip in the last column or row of the game's is not cut away; clears keep the draws' rule.
fn draw_scissor(im: &PnTexImg, level: u32, scissor: Option<&PScissor>, scale: u32) -> PnVkbRect {
    let Some(s) = scissor.filter(|_| im.rsc != 0) else {
        return scissored(im, level, scissor, scale).0;
    };
    let side = |mut from: i32, mut size: i32, most: u32| {
        // SAFETY: values of its own.
        let any = unsafe { pn_tex_rs_region(&mut from, &mut size, most, scale) } != 0;
        any.then_some((from, size as u32))
    };
    let both = side(s.x, s.w, im.d.width).and_then(|x| Some((x, side(s.y, s.h, im.d.height)?)));
    both.map_or(
        PnVkbRect {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        },
        |((x, width), (y, height))| PnVkbRect {
            x,
            y,
            width,
            height,
        },
    )
}

/// Whether nothing of the rectangle (two corners) is inside the scissor. Rectangles apart from each other in the game's pixels
/// can round to one pixel below the native resolution.
fn outside(rect: &[f32; 4], s: &PScissor) -> bool {
    let apart = |a: f32, b: f32, from: i32, size: i32| {
        let (a, b, from) = (f64::from(a), f64::from(b), f64::from(from));
        a.max(b) <= from || a.min(b) >= from + f64::from(size)
    };
    let [x0, y0, x1, y1] = *rect;
    s.w <= 0 || s.h <= 0 || apart(x0, x1, s.x, s.w) || apart(y0, y1, s.y, s.h)
}

impl PnVkbDrawSource {
    /// Whether a layer of a level of an image is part of what is sampled.
    fn has(&self, image: u64, level: u32, layer: u32) -> bool {
        let [_, first, levels, sampled, _] = self.range;
        image == self.image && level >= first && level - first < levels && layer == sampled
    }
}

/// A DrawTexture being recorded.
struct Drawing<'a> {
    h: &'a PnVkbExecHost,
    c: &'a PnVkbClearHost,
    s: &'a PnVkbSampledHost,
    d: &'a Device,
    t: PnVkbTargets,
}

/// Its record and what it draws from.
struct Drawn<'a> {
    c: &'a PDrawTex,
    view: u64,
    source: PnVkbDrawSource,
    /// The GPU decides whether it is drawn.
    conditional: bool,
}

// The callbacks take what they are given here: live images, the command buffer being recorded.
impl Drawing<'_> {
    fn cmd(&self) -> Handle {
        // SAFETY: a plain query.
        unsafe { (self.c.cmd)() }
    }

    fn texture(&self, c: &PDrawTex, state: &PnVkbState, conditional: bool) -> u32 {
        // SAFETY: null or the queue's.
        let (rt, scissor) = unsafe {
            (
                self.t.targets.cast::<PSetRt>().as_ref(),
                self.t.scissor.cast::<PScissor>().as_ref(),
            )
        };
        let Some(rt) = rt else {
            return PN_VKB_TEXTURE_DRAWN;
        };
        if !c.d.iter().chain(&c.s).all(|v| v.is_finite()) {
            return 0;
        }
        if c.d[0] == c.d[2] || c.d[1] == c.d[3] || scissor.is_some_and(|s| outside(&c.d, s)) {
            return PN_VKB_TEXTURE_DRAWN;
        }
        // Scaling can replace an image shared with the source: its view is asked for afterwards.
        // SAFETY: on the replay thread.
        if self.t.scaled && unsafe { (self.c.rescale)() } < 0 {
            return PN_VKB_CLEAR_UNSCALED;
        }
        let handle = c.h as u32;
        let id = |id: u32, first: i32, base: i32| {
            let id = id as i32;
            if id != 0 && id >= first { id + base } else { 0 }
        };
        let texture = id(handle & 0xf_ffff, state.b.tex_first, state.b.tex_base);
        let sampler = id(handle >> 20, state.b.samp_first, state.b.samp_base);
        let mut source = PnVkbDrawSource::default();
        // SAFETY: a result of its own.
        let view = unsafe { (self.s.source)(texture, sampler, self.cmd(), &mut source) };
        if view == 0 {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!(
                    "DrawTexture has no sampled 2D colour view or sampler for handle {}",
                    Address(c.h)
                )
            });
            return 0;
        }
        let from = Drawn {
            c,
            view,
            source,
            conditional,
        };
        let (mut complete, mut drawn) = (true, false);
        for i in 0..rt.n.clamp(0, 8) as usize {
            // SAFETY: null or a texture the queue has bound.
            let Some(t) = (unsafe { (rt.color[i] as *const PnNvnTexture).as_ref() }) else {
                continue;
            };
            let channels = state.chmask >> (4 * i) & 0xf;
            if channels == 0 && (!queries::pn_vkb_oq_counting() || drawn) {
                continue;
            }
            if channels != 0 && Color(state.color).blends(i as u32) {
                static SAID: AtomicI32 = AtomicI32::new(0);
                self.h.red_once(&SAID, || {
                    "DrawTexture with blending enabled: drawing without blending".into()
                });
            }
            match self.draw_into(rt, i, t, channels, &from, !drawn) {
                Some(true) => drawn = true,
                Some(false) => {}
                None => complete = false,
            }
        }
        if complete || drawn {
            PN_VKB_TEXTURE_DRAWN
        } else {
            0
        }
    }

    /// Into the `channels` of colour target `i`: whether something was drawn, None where it could not be. `first`: the draw is
    /// the one the sample counter counts.
    fn draw_into(
        &self,
        rt: &PSetRt,
        i: usize,
        t: &PnNvnTexture,
        channels: u32,
        from: &Drawn<'_>,
        first: bool,
    ) -> Option<bool> {
        let v = record_view(&rt.cview[i], rt.has_cview[i]);
        // SAFETY: a texture a record names lives until the replay is past it.
        let image = unsafe { (self.c.image)(t, self.cmd()) };
        // SAFETY: null or a live image.
        let im = unsafe { image.as_ref() }.filter(|im| im.usage & USAGE_COLOR != 0);
        let plain = |f: &rt_texture::format::PnFormatPlan| f.kind == 0 && f.bw == 1 && f.bh == 1;
        let f = im.and_then(|_| view_format(t, v.as_ref())).filter(plain);
        let (Some(im), Some(f)) = (im, f) else {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!(
                    "DrawTexture colour target {i} (format {}) cannot be drawn into",
                    Address(u64::from(t.d.format as u32))
                )
            });
            return None;
        };
        let Some(part) = target_part(im, v.as_ref()) else {
            return Some(false);
        };
        if from.source.has(im.img as u64, part.level, part.layer) {
            static SAID: AtomicI32 = AtomicI32::new(0);
            self.h.red_once(&SAID, || {
                format!("DrawTexture colour target {i} overlaps the sampled view")
            });
            return None;
        }
        // SAFETY: null or the queue's.
        let scissor = unsafe { self.t.scissor.cast::<PScissor>().as_ref() };
        let sc = draw_scissor(im, part.level, scissor, self.t.scale);
        let (w, h) = level_size(im, part.level);
        let scale = if im.rsc != 0 { self.t.scale } else { 0 };
        let axis = |k: usize, size: u32, level: u32, clip: i32, extent: u32| {
            let sides = |p: &[f32; 4]| (f64::from(p[k]), f64::from(p[k + 2]));
            let ((a, b), (u, v)) = (sides(&from.c.d), sides(&from.c.s));
            let sampled = from.source.size[k];
            pn_rg_draw_axis(a, b, u, v, size, level, sampled, scale, clip, extent)
        };
        let x = axis(0, t.d.width, w, sc.x, sc.width);
        let y = axis(1, t.d.height, h, sc.y, sc.height);
        if x.len == 0 || y.len == 0 {
            return Some(false);
        }
        let rect = PnVkbRect {
            x: x.start,
            y: y.start,
            width: x.len,
            height: y.len,
        };
        if channels != 0 {
            // SAFETY: a live image, which may be another's memory no more after it.
            unsafe { (self.c.own)(image, self.cmd()) };
            // SAFETY: as above.
            if unsafe { (*image).m.z } != 0 {
                return None;
            }
        }
        // SAFETY: a live image.
        let target = unsafe { (self.s.target)(image, f.view, part.level, part.layer) };
        if target == 0 {
            return None;
        }
        // SAFETY: as above.
        let samples = unsafe { (*image).samples };
        let ready = EXEC.sampled.with(|k| {
            k.color(self.d, (f.view, samples, channels), |r| {
                static SAID: AtomicI32 = AtomicI32::new(0);
                self.h.red_once(&SAID, || {
                    format!(
                        "DrawTexture pipeline for format {}, samples {samples}, mask {}: {r}",
                        f.view,
                        Address(channels.into())
                    )
                });
            })
        })?;
        // A render condition the GPU decides can drop the draw but not the pass's load operation: the target must then keep its
        // contents.
        let all = PnVkbRect {
            x: 0,
            y: 0,
            width: w,
            height: h,
        };
        let whole = !from.conditional && channels == 0xf && rect == all;
        let a = Attachment {
            view: target,
            layout: LAYOUT_GENERAL,
            load: if whole { DONT_CARE } else { LOAD },
            store: if channels != 0 { STORE } else { STORE_NONE },
            ..Default::default()
        };
        let pass = RenderingInfo {
            area: rect,
            layers: 1,
            color_count: 1,
            colors: &a,
            ..Default::default()
        };
        let map = [x.scale, 0.0, 0.0, y.scale, x.bias, y.bias];
        // SAFETY: outside a pass.
        unsafe { (self.c.barrier)(self.cmd(), HERE.as_ptr(), line!() as c_int) };
        let sampled = (from.source.sampler, from.view);
        let cmd = self.cmd();
        if !begin(self.d, self.s, cmd, &pass, &ready, sampled, &map) {
            return None;
        }
        let vk = &self.d.fns;
        // SAFETY: the replay's own commands, in the pass just begun; a live image.
        unsafe {
            (self.s.condition_begin)();
            // the passes of the targets are one NVN draw for the sample counter
            if first {
                queries::pn_vkb_oq_draw(cmd);
            }
            call!(vk.draw(cmd, 3, 1, 0, 0));
            queries::pn_vkb_oq_pass_end(cmd);
            (self.s.condition_end)();
            call!(vk.end_rendering(cmd));
            (self.c.pipeline_changed)();
            if channels != 0 {
                (self.c.as_target)(image, f.srgb != 0);
                let level = part.level as c_int;
                (self.s.written)(image, level, HERE.as_ptr(), line!() as c_int);
            }
            (self.c.operation)();
            let (stage, access) = (STAGE_COLOR_OUTPUT, ACCESS_COLOR_WRITE);
            (self.c.barrier_from)(cmd, stage, access, HERE.as_ptr(), line!() as c_int);
        }
        Some(true)
    }
}

/// `DrawTexture` of the queue in `state`: what it did ([`PN_VKB_TEXTURE_DRAWN`], `PN_VKB_CLEAR_UNSCALED`). `conditional`: the GPU
/// decides whether it is drawn.
///
/// # Safety
///
/// `t` is the queue's state, `c` the record; on the replay thread, with a command buffer and no pass open.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_draw_texture(
    t: *const PnVkbTargets,
    c: *const c_void,
    state: *const PnVkbState,
    conditional: bool,
) -> u32 {
    let (Some(h), Some(host), Some(s), Some(d)) = (
        super::host(),
        super::clears::host(),
        SAMPLED.get(),
        super::device(),
    ) else {
        return 0;
    };
    // SAFETY: as documented.
    let (t, c, state) = unsafe { (*t, &*c.cast::<PDrawTex>(), &*state) };
    let x = Drawing {
        h,
        c: host,
        s,
        d,
        t,
    };
    x.texture(c, state, conditional)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCISSOR: PScissor = PScissor {
        x: 10,
        y: 20,
        w: 30,
        h: 40,
    };

    #[test]
    fn what_touches_the_scissor_only_with_its_edge_is_outside() {
        for (rect, apart) in [
            ([0.0, 0.0, 100.0, 100.0], false),
            ([0.0, 0.0, 10.0, 100.0], true),
            ([0.0, 0.0, 10.5, 100.0], false),
            // mirrored
            ([10.0, 100.0, 0.0, 0.0], true),
            ([40.0, 0.0, 50.0, 100.0], true),
            ([39.5, 59.5, 50.0, 100.0], false),
            ([10.0, 0.0, 40.0, 20.0], true),
            ([10.0, 60.0, 40.0, 70.0], true),
        ] {
            assert_eq!(outside(&rect, &SCISSOR), apart, "{rect:?}");
        }
        let far = PScissor {
            x: i32::MAX,
            w: i32::MAX,
            ..SCISSOR
        };
        assert!(outside(&[0.0, 0.0, 100.0, 100.0], &far));
        assert!(!outside(&[0.0, 0.0, 3e9, 100.0], &far));
        for empty in [PScissor { w: 0, ..SCISSOR }, PScissor { h: -1, ..SCISSOR }] {
            assert!(outside(&[0.0, 0.0, 100.0, 100.0], &empty));
        }
    }

    #[test]
    fn a_target_overlaps_the_level_and_layer_that_are_sampled() {
        let source = PnVkbDrawSource {
            image: 7,
            range: [ASPECT_COLOR, 2, 3, 1, 1],
            ..Default::default()
        };
        assert!(source.has(7, 2, 1) && source.has(7, 4, 1));
        assert!(!source.has(7, 1, 1) && !source.has(7, 5, 1));
        assert!(!source.has(7, 2, 0) && !source.has(8, 2, 1));
    }
}
