// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The picture drawn into a swapchain image: turned, scaled with FSR 1 or SGSR 1, or with the CRT look.

use super::shaders::{CRT, EASU, RCAS, SGSR, VERTEX};
use super::vk::*;
use super::{Gpu, PN_VKB_PRESENT_SLOTS as SLOTS, PnVkbPresentHost};
use super::{PnVkbPresentPicture as Picture, PnVkbPresentTarget as Target};
use crate::framegen::vk::{
    AllocateInfo, DescriptorPoolInfo, FORMAT_R8G8B8A8_UNORM, Handle, ImageInfo, ImageUse,
    ImageViewInfo, LAYOUT_GENERAL, LAYOUT_UNDEFINED, MEMORY_DEVICE_LOCAL, MemoryRequirements,
    PipelineLayoutInfo, PoolSize, SamplerInfo, SetInfo, SetLayoutBinding, SetLayoutInfo,
    ShaderInfo, USAGE_SAMPLED, WHOLE, WriteSet, make,
};
use crate::pipeline::vk as pipe;
use rt_config::PnLiveControls;
use rt_scheduler::picture_turn::{PnPictureTurn, pn_sched_picture_turn, pn_sched_picture_uv};
use std::ffi::c_void;
use std::ptr::null;
use std::sync::atomic::{AtomicI32, Ordering::Acquire};

const BIND_GRAPHICS: i32 = 0;

/// A step's descriptor sets and pipeline layout, kept for good once made.
#[derive(Clone, Copy, Default)]
pub(super) struct Kit {
    pub set_layout: u64,
    pub layout: u64,
    pub samplers: [u64; 2],
    sets: [u64; 2 * SLOTS],
}

/// Whether a step can be drawn.
#[derive(Clone, Copy, Default, PartialEq)]
enum State {
    #[default]
    NotMade,
    /// Into images of this format.
    Ready(i32),
    Failed,
}

impl Gpu {
    /// One texture for the fragment shader, `constants` bytes for `stage`, `sets` sets and a sampler for each filter.
    fn kit(&self, sets: usize, stage: u32, constants: u32, filters: &[i32]) -> Result<Kit, i32> {
        let (device, vk) = (self.device, &self.vk.base);
        let mut kit = Kit::default();
        let texture = SetLayoutBinding {
            binding: 0,
            descriptor: DESCRIPTOR_TEXTURE,
            count: 1,
            stages: STAGE_FRAGMENT,
            samplers: null(),
        };
        let info = SetLayoutInfo {
            count: 1,
            bindings: &texture,
            ..Default::default()
        };
        kit.set_layout = make(device, vk.create_set_layout, &info)?;
        let range = PushRange {
            stages: stage,
            offset: 0,
            size: constants,
        };
        let info = PipelineLayoutInfo {
            sets: 1,
            set_layouts: &kit.set_layout,
            ranges: 1,
            push: (&raw const range).cast(),
            ..Default::default()
        };
        kit.layout = make(device, self.vk.create_pipeline_layout, &info)?;
        self.sets(kit.set_layout, &mut kit.sets[..sets])?;
        for (made, &filter) in kit.samplers.iter_mut().zip(filters) {
            const CLAMP_TO_EDGE: i32 = 2;
            let info = SamplerInfo {
                mag: filter,
                min: filter,
                wrap: [CLAMP_TO_EDGE; 3],
                max_lod: 0.25,
                ..Default::default()
            };
            *made = make(device, vk.create_sampler, &info)?;
        }
        Ok(kit)
    }

    /// A pool of their own and the sets of it.
    pub(super) fn sets(&self, layout: u64, sets: &mut [u64]) -> Result<(), i32> {
        let count = sets.len() as u32;
        let size = PoolSize {
            descriptor: DESCRIPTOR_TEXTURE,
            count,
        };
        let info = DescriptorPoolInfo {
            sets: count,
            sizes: 1,
            size: &size,
            ..Default::default()
        };
        let pool = make(self.device, self.vk.base.create_descriptor_pool, &info)?;
        let layouts = vec![layout; sets.len()];
        let info = SetInfo {
            pool,
            count,
            layouts: layouts.as_ptr(),
            ..Default::default()
        };
        // SAFETY: the pool has room for as many sets as `sets` has.
        match unsafe { (self.vk.base.allocate_sets)(self.device, &info, sets.as_mut_ptr()) } {
            0 => Ok(()),
            r => Err(r),
        }
    }

    /// The set reads `view` through `sampler`. No frame in flight uses it.
    pub(super) fn point_set(&self, set: u64, sampler: u64, view: u64, layout: i32) {
        self.point_sets(&[(set, sampler, view, layout)]);
    }

    fn point_sets(&self, uses: &[(u64, u64, u64, i32)]) {
        let mut images = [ImageUse::default(); 2];
        let mut writes = [WriteSet::default(), WriteSet::default()];
        for (i, &(set, sampler, view, layout)) in uses.iter().enumerate() {
            images[i] = ImageUse {
                sampler,
                view,
                layout,
            };
            writes[i] = WriteSet {
                set,
                count: 1,
                descriptor: DESCRIPTOR_TEXTURE,
                images: &raw const images[i],
                ..Default::default()
            };
        }
        // SAFETY: as many writes as `uses`, each to a set of this module; what they point to outlives the call.
        unsafe {
            (self.vk.base.update_sets)(self.device, uses.len() as u32, writes.as_ptr(), 0, null())
        }
    }

    /// A triangle over the viewport, written as it is or (`blend`) premultiplied over what is there.
    pub(super) fn pipeline(
        &self,
        [vertex, fragment]: [&[u32]; 2],
        format: i32,
        layout: u64,
        blend: bool,
    ) -> Result<u64, i32> {
        let mut modules = [0u64; 2];
        let made = self.pipeline_of([vertex, fragment], &mut modules, format, layout, blend);
        for module in modules {
            if module != 0 {
                // SAFETY: made below, and the pipeline does not need it any more.
                unsafe { (self.vk.destroy_shader)(self.device, module, null()) }
            }
        }
        made
    }

    fn pipeline_of(
        &self,
        code: [&[u32]; 2],
        modules: &mut [u64; 2],
        format: i32,
        layout: u64,
        blend: bool,
    ) -> Result<u64, i32> {
        for (module, code) in modules.iter_mut().zip(code) {
            let info = ShaderInfo {
                size: size_of_val(code),
                code: code.as_ptr(),
                ..Default::default()
            };
            *module = make(self.device, self.vk.base.create_shader, &info)?;
        }
        const STAGE_INFO: u32 = 18;
        let stage = |stage, module| pipe::Stage {
            s_type: STAGE_INFO,
            p_next: null(),
            flags: 0,
            stage,
            module,
            p_name: c"main".as_ptr(),
            p_spec: null(),
        };
        let stages = [
            stage(STAGE_VERTEX, modules[0]),
            stage(STAGE_FRAGMENT, modules[1]),
        ];
        let input = pipe::VertexInput::default();
        const TRIANGLES: u32 = 3;
        let assembly = pipe::InputAssembly {
            topology: TRIANGLES,
            ..Default::default()
        };
        let viewport = pipe::Viewport {
            viewport_count: 1,
            scissor_count: 1,
            ..Default::default()
        };
        let rasterization = pipe::Rasterization {
            line_width: 1.0,
            ..Default::default()
        };
        let multisample = pipe::Multisample {
            samples: 1,
            ..Default::default()
        };
        const ONE: u32 = 1;
        const ONE_MINUS_SOURCE_ALPHA: u32 = 7;
        let target: pipe::BlendTarget = if blend {
            let (from, to) = (ONE, ONE_MINUS_SOURCE_ALPHA);
            [1, from, to, 0, from, to, 0, 0xf]
        } else {
            [0, 0, 0, 0, 0, 0, 0, 0xf]
        };
        let blend = pipe::ColorBlend {
            count: 1,
            targets: &target,
            ..Default::default()
        };
        const VIEWPORT_AND_SCISSOR: [u32; 2] = [0, 1];
        let dynamic = pipe::Dynamic {
            count: 2,
            states: VIEWPORT_AND_SCISSOR.as_ptr(),
            ..Default::default()
        };
        let format = format as u32;
        let rendering = pipe::Rendering {
            color_count: 1,
            colors: &format,
            ..Default::default()
        };
        let info = pipe::Graphics {
            next: (&raw const rendering).cast(),
            stage_count: 2,
            stages: stages.as_ptr(),
            input: &input,
            assembly: &assembly,
            viewport: &viewport,
            rasterization: &rasterization,
            multisample: &multisample,
            blend: &blend,
            dynamic: &dynamic,
            layout,
            ..Default::default()
        };
        let mut made = 0;
        // SAFETY: one description, which lives with all it points to until the call is over.
        match unsafe {
            (self.vk.create_graphics_pipelines)(self.device, 0, 1, &info, null(), &mut made)
        } {
            0 => Ok(made),
            r => Err(r),
        }
    }

    /// A one-texture pass's pipeline, `step` for the log.
    fn scaler_pipeline(&self, step: &str, code: &[u32], format: i32, layout: u64) -> Option<u64> {
        self.pipeline([&VERTEX, code], format, layout, false)
            .map_err(|r| self.red(format!("{step}: pipeline for format {format}: {r}")))
            .ok()
    }

    pub(super) fn destroy_pipeline(&self, pipeline: u64) {
        // SAFETY: made here, and nothing in flight uses it.
        unsafe { (self.vk.destroy_pipeline)(self.device, pipeline, null()) }
    }

    /// A pass into `view`, `area` of it: `load` says what becomes of what is there.
    pub(super) fn begin_pass(&self, cmd: Handle, view: u64, area: Rect, load: i32) {
        let color = Attachment {
            view,
            layout: LAYOUT_COLOR,
            load,
            clear: if load == CLEAR { BLACK } else { [0.0; 4] },
            ..Default::default()
        };
        let info = Rendering {
            area,
            layers: 1,
            colors: 1,
            color: &color,
            ..Default::default()
        };
        // SAFETY: a command buffer that is being recorded; the description outlives the call.
        unsafe { (self.vk.begin_rendering)(cmd, &info) }
    }

    pub(super) fn end_pass(&self, cmd: Handle) {
        // SAFETY: after `begin_pass`.
        unsafe { (self.vk.end_rendering)(cmd) }
    }

    pub(super) fn bind(&self, cmd: Handle, pipeline: u64, layout: u64, set: u64) {
        // SAFETY: objects of this module, in a command buffer that is being recorded.
        unsafe {
            (self.vk.bind_pipeline)(cmd, BIND_GRAPHICS, pipeline);
            (self.vk.bind_sets)(cmd, BIND_GRAPHICS, layout, 0, 1, &set, 0, null());
        }
    }

    /// The triangle, with the constants of `stage`.
    pub(super) fn triangle<T>(
        &self,
        cmd: Handle,
        layout: u64,
        stage: u32,
        constants: &T,
        viewport: Viewport,
        scissor: Rect,
    ) {
        let bytes: *const c_void = (&raw const *constants).cast();
        // SAFETY: inside a pass, with a pipeline of `layout`; `T` is what its shader reads there.
        unsafe {
            (self.vk.push_constants)(cmd, layout, stage, 0, size_of::<T>() as u32, bytes);
            (self.vk.set_viewport)(cmd, 0, 1, &viewport);
            (self.vk.set_scissor)(cmd, 0, 1, &scissor);
            (self.vk.draw)(cmd, 3, 1, 0, 0);
        }
    }

    /// One pass into the viewport of the target, black around it, the image left ready to present.
    fn one_pass<T>(
        &self,
        target: &Target,
        pipeline: u64,
        layout: u64,
        set: u64,
        constants: &T,
        viewport: Viewport,
    ) {
        let (cmd, all) = (target.cmd, whole(target));
        self.image_barrier(cmd, target.image, LAYOUT_UNDEFINED, LAYOUT_COLOR);
        self.begin_pass(cmd, target.view, all, CLEAR);
        self.bind(cmd, pipeline, layout, set);
        self.triangle(cmd, layout, STAGE_FRAGMENT, constants, viewport, all);
        self.end_pass(cmd);
        self.image_barrier(cmd, target.image, LAYOUT_COLOR, LAYOUT_PRESENT);
    }
}

const BLACK: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// All of the target.
fn whole(target: &Target) -> Rect {
    Rect {
        at: [0, 0],
        size: [target.width, target.height],
    }
}

/// Where the picture's place lands on the target.
fn turn(target: &Target, picture: &Picture) -> (PnPictureTurn, Viewport) {
    let [x, y, w, h] = picture.place;
    let (width, height) = (target.width as i32, target.height as i32);
    let t = pn_sched_picture_turn(target.turn, width, height, x, y, w, h);
    let [vx, vy, vw, vh] = t.viewport;
    (t, [vx, vy, vw, vh, 0.0, 1.0])
}

/// The view the picture is sampled through, 0 = it has none.
fn view(host: &PnVkbPresentHost, picture: &Picture, swap_rb: bool) -> u64 {
    // SAFETY: an image the caller holds.
    unsafe { (host.view)(picture.image, picture.format, swap_rb) }
}

/// The part of the texture that is shown, in texture coordinates: x, y, width, height, from the picture's upper-left.
fn part(picture: &Picture) -> [f32; 4] {
    let [x, y, w, h] = picture.part;
    let (tw, th) = (picture.width as f32, picture.height as f32);
    let uv = [x as f32 / tw, y as f32 / th, w as f32 / tw, h as f32 / th];
    if picture.bottom_up {
        [uv[0], (y + h) as f32 / th, uv[2], -uv[3]]
    } else {
        uv
    }
}

/// The copy of the picture for a pre-rotated image, for one with red and blue swapped and for a texture whose own format
/// a blit cannot read. The launcher's overlay is drawn with its shaders and its layout.
#[derive(Default)]
pub(super) struct Turned {
    state: State,
    pub kit: Kit,
    pipeline: u64,
    // A failed wait leaves at most one reusable pipeline per inactive surface format.
    pending: Vec<(i32, u64)>,
}

/// The constants of `rot.vert`: texture coordinates from the viewport's own 0 to 1.
pub(super) type TurnConstants = [f32; 6];

/// The shaders of the turned copy.
///
/// # Safety
///
/// `host` is the one [`super::pn_vkb_present_new`] was given.
unsafe fn turn_code(host: &PnVkbPresentHost) -> [&'static [u32]; 2] {
    // SAFETY: as documented there.
    let code = |at: *const u32, size: usize| unsafe {
        std::slice::from_raw_parts(at, size / size_of::<u32>())
    };
    [
        code(host.turn_vertex, host.turn_vertex_size),
        code(host.turn_fragment, host.turn_fragment_size),
    ]
}

// Keep the old format and handle together until earlier presents finish.
pub(super) fn retire_pipeline(
    pipeline: &mut u64,
    idle: impl FnOnce() -> bool,
    destroy: impl FnOnce(u64),
) -> bool {
    if *pipeline != 0 {
        if !idle() {
            return false;
        }
        destroy(std::mem::take(pipeline));
    }
    true
}

#[test]
fn format_change_retries_after_a_failed_wait() {
    let mut pipeline = 42;
    let mut dropped = Vec::new();
    for idle in [false, true, true] {
        assert_eq!(
            retire_pipeline(&mut pipeline, || idle, |p| dropped.push(p)),
            idle
        );
        assert_eq!(pipeline, if idle { 0 } else { 42 });
        assert_eq!(dropped.len(), usize::from(idle));
    }
    assert_eq!(dropped, [42]);
}

#[test]
fn rotation_keeps_in_flight_formats_until_a_successful_wait() {
    let mut turned = Turned {
        pipeline: 10,
        ..Default::default()
    };
    let mut dropped = Vec::new();
    assert_eq!(turned.change_format(1, 2, false, |p| dropped.push(p)), None);
    turned.pipeline = 20;
    for _ in 0..4 {
        turned.pipeline = turned
            .change_format(2, 1, false, |p| dropped.push(p))
            .unwrap();
        assert_eq!(turned.pipeline, 10);
        turned.pipeline = turned
            .change_format(1, 2, false, |p| dropped.push(p))
            .unwrap();
        assert_eq!(turned.pipeline, 20);
        assert_eq!(turned.pending.len(), 1);
    }
    assert!(dropped.is_empty());
    assert_eq!(turned.change_format(2, 3, true, |p| dropped.push(p)), None);
    assert_eq!(dropped, [20, 10]);
    assert!(turned.pending.is_empty());
}

#[test]
fn rotation_reuses_the_requested_format_when_the_queue_recovers() {
    let mut turned = Turned {
        pipeline: 30,
        pending: vec![(1, 10), (2, 20)],
        ..Default::default()
    };
    let mut dropped = Vec::new();
    let reuse = turned.change_format(3, 1, true, |p| dropped.push(p));
    assert_eq!(reuse, Some(10));
    assert_eq!(dropped, [30, 20]);
    assert!(turned.pending.is_empty());
}

impl Turned {
    // Swapchain creation uses readiness to choose the surface transform. A failed wait
    // prevents destruction, but it must not change rotation or the swapchain extent.
    fn change_format(
        &mut self,
        old: i32,
        new: i32,
        idle: bool,
        mut destroy: impl FnMut(u64),
    ) -> Option<u64> {
        let pipeline = std::mem::take(&mut self.pipeline);
        // A completed wait also makes the inactive handles safe to destroy.
        // Take the one we need first so recovery never recompiles it.
        let reuse = self
            .pending
            .iter()
            .position(|&(f, _)| f == new)
            .map(|i| self.pending.swap_remove(i).1);
        if idle {
            destroy(pipeline);
            for (_, handle) in self.pending.drain(..) {
                destroy(handle);
            }
        } else {
            self.pending.push((old, pipeline));
        }
        reuse
    }

    pub fn failed(&self) -> bool {
        self.state == State::Failed
    }

    pub fn ready(&mut self, gpu: &Gpu, host: &PnVkbPresentHost, format: i32) -> bool {
        match self.state {
            State::Ready(f) if f == format => return true,
            State::Failed => return false,
            State::NotMade => {
                let constants = size_of::<TurnConstants>() as u32;
                match gpu.kit(SLOTS, STAGE_VERTEX, constants, &[NEAREST, LINEAR]) {
                    Ok(kit) => self.kit = kit,
                    Err(r) => {
                        gpu.red(format!(
                            "pre-rotation: descriptor set, layout or sampler: {r}"
                        ));
                        self.state = State::Failed;
                        return false;
                    }
                }
            }
            State::Ready(old) => {
                if let Some(handle) =
                    self.change_format(old, format, gpu.queue_idle(), |p| gpu.destroy_pipeline(p))
                {
                    self.pipeline = handle;
                    self.state = State::Ready(format);
                    return true;
                }
            }
        }
        match self.pipeline(gpu, host, format, false) {
            Ok(made) => {
                self.pipeline = made;
                self.state = State::Ready(format);
                true
            }
            Err(r) => {
                gpu.red(format!(
                    "pre-rotation: pipeline for format {format}: {r}; the compositor rotates"
                ));
                self.state = State::Failed;
                false
            }
        }
    }

    /// With the kit there: a pipeline that writes the picture as it is, or (`blend`) premultiplied over the image.
    pub fn pipeline(
        &self,
        gpu: &Gpu,
        host: &PnVkbPresentHost,
        format: i32,
        blend: bool,
    ) -> Result<u64, i32> {
        // SAFETY: the host of the present's steps.
        gpu.pipeline(unsafe { turn_code(host) }, format, self.kit.layout, blend)
    }

    /// After [`Self::ready`].
    pub fn draw(&self, gpu: &Gpu, host: &PnVkbPresentHost, target: &Target, picture: &Picture) {
        let (cmd, all) = (target.cmd, whole(target));
        gpu.image_barrier(cmd, target.image, LAYOUT_UNDEFINED, LAYOUT_COLOR);
        gpu.begin_pass(cmd, target.view, all, CLEAR);
        let from = if picture.image.is_null() {
            0
        } else {
            view(host, picture, picture.swap_rb)
        };
        if from != 0 {
            let set = self.kit.sets[target.slot as usize];
            let sampler = self.kit.samplers[usize::from(picture.linear)];
            gpu.point_set(set, sampler, from, LAYOUT_GENERAL);
            let (t, viewport) = turn(target, picture);
            let [x, y, w, h] = picture.part;
            let (tw, th) = (picture.width as i32, picture.height as i32);
            let mut constants: TurnConstants = [0.0; 6];
            // SAFETY: six numbers in, six out.
            unsafe {
                pn_sched_picture_uv(
                    t.unit.as_ptr(),
                    x,
                    y,
                    w,
                    h,
                    tw,
                    th,
                    picture.bottom_up,
                    constants.as_mut_ptr(),
                );
            }
            gpu.bind(cmd, self.pipeline, self.kit.layout, set);
            gpu.triangle(
                cmd,
                self.kit.layout,
                STAGE_VERTEX,
                &constants,
                viewport,
                all,
            );
        }
        gpu.end_pass(cmd);
        gpu.image_barrier(cmd, target.image, LAYOUT_COLOR, LAYOUT_PRESENT);
    }
}

/// What a scaler of one pass has of its own.
pub(super) trait OnePass {
    /// Its name in the log.
    const NAME: &'static str;
    /// What is shown when its objects cannot be made, and when the picture cannot be sampled.
    const WITHOUT: &'static str;
    const UNSAMPLED: &'static str;
    /// One more line when its pipeline cannot be made.
    const NO_PIPELINE: Option<&'static str>;
    const CODE: &'static [u32];
    fn on(&self, gpu: &Gpu) -> String;
    /// What its shader reads after the turn: the place's width and height, [`part`], then its own.
    fn constants(&self, gpu: &Gpu, picture: &Picture) -> [f32; 14];
}

/// The constants of the one-pass scalers: how a pixel of the target leads back to the place, then floats.
#[repr(C)]
struct ScalerConstants {
    turn: [i32; 6],
    own: [f32; 14],
}

/// A scaler of one pass, made at its first use and again for another swapchain format.
#[derive(Default)]
pub(super) struct Scaler<K> {
    own: K,
    state: State,
    kit: Kit,
    pipeline: u64,
    /// Pictures without a view to sample.
    unsampled: AtomicI32,
}

impl<K: OnePass> Scaler<K> {
    pub fn new(own: K) -> Self {
        Self {
            own,
            state: State::NotMade,
            kit: Kit::default(),
            pipeline: 0,
            unsampled: AtomicI32::new(0),
        }
    }

    pub fn failed(&self) -> bool {
        self.state == State::Failed
    }

    fn ready(&mut self, gpu: &Gpu, format: i32) -> bool {
        match self.state {
            State::Ready(f) if f == format => return true,
            State::Failed => return false,
            State::NotMade => {
                let constants = size_of::<ScalerConstants>() as u32;
                match gpu.kit(SLOTS, STAGE_FRAGMENT, constants, &[LINEAR]) {
                    Ok(kit) => self.kit = kit,
                    Err(r) => {
                        gpu.red(format!(
                            "{}: descriptor set, layout or sampler: {r}; {}",
                            K::NAME,
                            K::WITHOUT
                        ));
                        self.state = State::Failed;
                        return false;
                    }
                }
            }
            State::Ready(_) => {}
        }
        if !retire_pipeline(
            &mut self.pipeline,
            || gpu.queue_idle(),
            |p| gpu.destroy_pipeline(p),
        ) {
            return false;
        }
        let Some(made) = gpu.scaler_pipeline(K::NAME, K::CODE, format, self.kit.layout) else {
            self.state = State::Failed;
            if let Some(line) = K::NO_PIPELINE {
                gpu.red(line.into());
            }
            return false;
        };
        self.pipeline = made;
        self.state = State::Ready(format);
        gpu.log(self.own.on(gpu));
        true
    }

    pub fn draw(
        &mut self,
        gpu: &Gpu,
        host: &PnVkbPresentHost,
        target: &Target,
        picture: &Picture,
    ) -> bool {
        if !self.ready(gpu, target.format) {
            return false;
        }
        let from = view(host, picture, picture.swap_rb);
        if from == 0 {
            gpu.red_once(&self.unsampled, || {
                format!(
                    "{}: window texture serial {} (format {:#x}) has no view to sample: {}",
                    K::NAME,
                    picture.serial,
                    picture.nvn_format,
                    K::UNSAMPLED
                )
            });
            return false;
        }
        gpu.barrier(target.cmd, line!());
        let set = self.kit.sets[target.slot as usize];
        gpu.point_set(set, self.kit.samplers[0], from, LAYOUT_GENERAL);
        let (t, viewport) = turn(target, picture);
        let constants = ScalerConstants {
            turn: t.pixel,
            own: self.own.constants(gpu, picture),
        };
        gpu.one_pass(
            target,
            self.pipeline,
            self.kit.layout,
            set,
            &constants,
            viewport,
        );
        true
    }
}

/// The CRT look (`DM_VK_CRT`, live): 1 scanlines, 2 a flat CRT (scanlines, an aperture-grille mask, a light vignette), 3 a
/// curved CRT, 4 a handheld LCD's dot matrix, 5 an LCD's subpixel columns (LCD3x). It replaces the present's scaling step,
/// so it costs one pass over the screen with one filtered sample a pixel.
#[derive(Default)]
pub(super) struct Crt;

/// Of each look: scanlines over the height, their strength, the mask's strength, the curvature; the vignette, the
/// brightness (to make up for the dark between the lines and stripes); 1 the dot matrix, 2 LCD3x (`crt.frag`'s own looks:
/// only the rows and the curvature count; LCD3x's cells are 6 screen pixels on a 1080-line picture, 2 a subpixel column).
/// `CompanionCrt.java` has the same table.
const LOOKS: [[f32; 7]; 6] = [
    [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
    [360.0, 0.55, 0.0, 0.0, 0.0, 1.20, 0.0],
    [270.0, 0.70, 0.30, 0.0, 0.20, 1.40, 0.0],
    [270.0, 0.70, 0.30, 0.035, 0.40, 1.45, 0.0],
    [270.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0],
    [180.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.0],
];

pub(super) fn crt_mode(live: Option<&PnLiveControls>) -> usize {
    let mode = live.map_or(0, |l| l.crt_mode.load(Acquire)) as usize;
    if mode < LOOKS.len() { mode } else { 0 }
}

impl OnePass for Crt {
    const NAME: &'static str = "CRT";
    const WITHOUT: &'static str = "the picture is shown without it";
    const UNSAMPLED: &'static str = "shown without it";
    const NO_PIPELINE: Option<&'static str> = None;
    const CODE: &'static [u32] = &CRT;

    fn on(&self, gpu: &Gpu) -> String {
        format!("CRT look on (DM_VK_CRT={})", crt_mode(gpu.live()))
    }

    fn constants(&self, gpu: &Gpu, picture: &Picture) -> [f32; 14] {
        let look = &LOOKS[crt_mode(gpu.live())];
        let [_, _, w, h] = picture.place;
        // DM_VK_CRT_LINES, 0 = the look's own; at least 3 screen pixels apart, so that they do not alias
        let asked = gpu
            .live()
            .map_or(0.0, |l| f32::from_bits(l.crt_lines_bits.load(Acquire)));
        let mut lines = if asked <= 0.0 { look[0] } else { asked };
        let most = h as f32 / 3.0;
        if lines > most {
            lines = most;
        }
        if lines < 1.0 {
            lines = 1.0;
        }
        // one red, green and blue stripe over 3 pixels, 4 on a dense screen
        let mask = if w >= 2400 || h >= 1400 { 4.0 } else { 3.0 };
        let [u, v, us, vs] = part(picture);
        [
            w as f32, h as f32, u, v, us, vs, lines, look[1], look[2], look[3], look[4], look[5],
            mask, look[6],
        ]
    }
}

/// Snapdragon Game Super Resolution 1 (`DM_VK_PRESENT_SGSR=1`, live): one filtered sample, on edges four gathers, and its
/// own sharpening.
#[derive(Default)]
pub(super) struct Sgsr;

impl OnePass for Sgsr {
    const NAME: &'static str = "SGSR 1";
    const WITHOUT: &'static str = "FSR 1 instead";
    const UNSAMPLED: &'static str = "scaled without it";
    const NO_PIPELINE: Option<&'static str> = Some("SGSR 1: no pipeline: FSR 1 instead");
    const CODE: &'static [u32] = &SGSR;

    fn on(&self, _: &Gpu) -> String {
        "SGSR 1 upscale on (Snapdragon Game Super Resolution 1, BSD-3-Clause)".into()
    }

    fn constants(&self, _: &Gpu, picture: &Picture) -> [f32; 14] {
        let [_, _, w, h] = picture.place;
        let (tw, th) = (picture.width as f32, picture.height as f32);
        let [u, v, us, vs] = part(picture);
        [
            w as f32,
            h as f32,
            u,
            v,
            us,
            vs,
            1.0 / tw,
            1.0 / th,
            tw,
            th,
            0.0,
            0.0,
            0.0,
            0.0,
        ]
    }
}

/// FSR 1 (`DM_VK_FSR=1`, live): EASU into an image of the place's size, then RCAS into the swapchain image.
#[derive(Default)]
pub(super) struct Fsr {
    state: State,
    kit: Kit,
    easu: u64,
    rcas: u64,
    /// EASU into the swapchain image, for no sharpening and no turn; 0 = through RCAS.
    easu_only: u64,
    between: [Between; SLOTS],
}

/// A slot's image between the passes.
#[derive(Clone, Copy, Default)]
struct Between {
    image: u64,
    memory: u64,
    view: u64,
    size: [u32; 2],
}

/// The shaders' constants: EASU's four vectors; RCAS's first and, from word 4 on, the turn.
type FsrConstants = [u32; 16];

/// RCAS's sharpness in stops (`DM_VK_FSR_SHARP`): 0 = the most, each stop halves it, below 0 = no sharpening.
fn sharpness(live: Option<&PnLiveControls>) -> f32 {
    live.map_or(0.25, |l| {
        f32::from_bits(l.fsr_sharp_stops_bits.load(Acquire))
    })
}

impl Fsr {
    fn ready(&mut self, gpu: &Gpu, format: i32) -> bool {
        match self.state {
            State::Ready(f) if f == format => return true,
            State::Failed => return false,
            State::NotMade => {
                let constants = size_of::<FsrConstants>() as u32;
                match gpu.kit(2 * SLOTS, STAGE_FRAGMENT, constants, &[LINEAR]) {
                    Ok(kit) => self.kit = kit,
                    Err(r) => {
                        gpu.red(format!(
                            "FSR: descriptor set, layout or sampler: {r}; the picture is blitted"
                        ));
                        self.state = State::Failed;
                        return false;
                    }
                }
                match gpu.scaler_pipeline("FSR", &EASU, FORMAT_R8G8B8A8_UNORM, self.kit.layout) {
                    Some(easu) => self.easu = easu,
                    None => {
                        self.state = State::Failed;
                        return false;
                    }
                }
            }
            State::Ready(_) => {}
        }
        if !retire_pipeline(
            &mut self.rcas,
            || gpu.queue_idle(),
            |p| gpu.destroy_pipeline(p),
        ) {
            return false;
        }
        if self.easu_only != 0 {
            gpu.destroy_pipeline(std::mem::take(&mut self.easu_only));
        }
        let Some(rcas) = gpu.scaler_pipeline("FSR", &RCAS, format, self.kit.layout) else {
            self.state = State::Failed;
            return false;
        };
        self.rcas = rcas;
        self.easu_only = gpu
            .scaler_pipeline("FSR", &EASU, format, self.kit.layout)
            .unwrap_or(0);
        self.state = State::Ready(format);
        gpu.log(format!(
            "FSR 1 upscale on (RCAS sharpness {:.2} stops)",
            sharpness(gpu.live())
        ));
        true
    }

    /// Only the slot's frames use its image, and the GPU is done with them. Its set is written again before its next use.
    pub fn free(&mut self, gpu: &Gpu, slot: usize) {
        let Some(between) = self.between.get_mut(slot) else {
            return;
        };
        let old = std::mem::take(between);
        let vk = &gpu.vk.base;
        for (destroy, object) in [
            (vk.destroy_image_view, old.view),
            (vk.destroy_image, old.image),
            (vk.free_memory, old.memory),
        ] {
            if object != 0 {
                // SAFETY: made below, and not in use.
                unsafe { destroy(gpu.device, object, null()) }
            }
        }
    }

    /// The slot's image at `size`, made again when that changes.
    fn between(&mut self, gpu: &Gpu, slot: usize, size: [u32; 2]) -> bool {
        static SAID: AtomicI32 = AtomicI32::new(0);
        if self.between[slot].image != 0 && self.between[slot].size == size {
            return true;
        }
        self.free(gpu, slot);
        let made = &mut self.between[slot];
        match gpu.image(
            size,
            USAGE_COLOR | USAGE_SAMPLED,
            [&mut made.image, &mut made.memory, &mut made.view],
        ) {
            Ok(()) => {
                made.size = size;
                true
            }
            Err(r) => {
                let [w, h] = size;
                gpu.red_once(&SAID, || {
                    format!("FSR: intermediate image {w}x{h}: {r}; the picture is blitted")
                });
                false
            }
        }
    }

    pub fn draw(
        &mut self,
        gpu: &Gpu,
        host: &PnVkbPresentHost,
        target: &Target,
        picture: &Picture,
    ) -> bool {
        static SAID: AtomicI32 = AtomicI32::new(0);
        let [dx, dy, dw, dh] = picture.place;
        let (cmd, slot, size) = (target.cmd, target.slot as usize, [dw as u32, dh as u32]);
        if !self.ready(gpu, target.format) || !self.between(gpu, slot, size) {
            return false;
        }
        let from = view(host, picture, false);
        if from == 0 {
            gpu.red_once(&SAID, || {
                format!(
                    "FSR: window texture serial {} (format {:#x}) has no view to sample: blitted",
                    picture.serial, picture.nvn_format
                )
            });
            return false;
        }
        gpu.barrier(cmd, line!());
        let (sampler, between) = (self.kit.samplers[0], self.between[slot]);
        let [first, second] = [self.kit.sets[2 * slot], self.kit.sets[2 * slot + 1]];
        gpu.point_sets(&[
            (first, sampler, from, LAYOUT_GENERAL),
            (second, sampler, between.view, LAYOUT_SHADER_READ),
        ]);
        let easu = easu_constants(picture);
        let layout = self.kit.layout;
        let sharp = sharpness(gpu.live());
        const NO_TURN: [u32; 2] = [0, 1];
        if sharp < 0.0 && self.easu_only != 0 && NO_TURN.contains(&target.turn) {
            // EASU's fragment coordinates start at the place's corner then: its offsets move by it, in output pixels
            let mut moved = easu;
            moved[2] -= dx as f32 * easu[0];
            moved[3] -= dy as f32 * easu[1];
            let viewport = [dx as f32, dy as f32, dw as f32, dh as f32, 0.0, 1.0];
            gpu.one_pass(
                target,
                self.easu_only,
                layout,
                first,
                &moved.map(f32::to_bits),
                viewport,
            );
            return true;
        }
        let all = Rect { at: [0, 0], size };
        gpu.image_barrier(cmd, between.image, LAYOUT_UNDEFINED, LAYOUT_COLOR);
        gpu.begin_pass(cmd, between.view, all, DONT_CARE);
        gpu.bind(cmd, self.easu, layout, first);
        let viewport = [0.0, 0.0, dw as f32, dh as f32, 0.0, 1.0];
        let constants: FsrConstants = easu.map(f32::to_bits);
        gpu.triangle(cmd, layout, STAGE_FRAGMENT, &constants, viewport, all);
        gpu.end_pass(cmd);
        gpu.image_barrier(cmd, between.image, LAYOUT_COLOR, LAYOUT_SHADER_READ);
        // AMD's FsrRcasCon; its half for the 16-bit path (word 1) is not used. A strength of 0 leaves every pixel as EASU
        // made it, and the pass still places and turns it
        let (t, viewport) = turn(target, picture);
        let mut constants: FsrConstants = [0; 16];
        constants[0] = if sharp < 0.0 { 0.0 } else { (-sharp).exp2() }.to_bits();
        for (word, turn) in constants[4..].iter_mut().zip(t.pixel) {
            *word = turn as u32;
        }
        gpu.one_pass(target, self.rcas, layout, second, &constants, viewport);
        true
    }
}

/// AMD's `FsrEasuConOffset` (`ffx_fsr1.h`). For a texture stored bottom-up the rows are read from the bottom: the y scale
/// negated, the offset from the part's top.
fn easu_constants(picture: &Picture) -> [f32; 16] {
    let [cx, cy, cw, ch] = picture.part;
    let [_, _, dw, dh] = picture.place;
    let (sx, sy) = (cw as f32 / dw as f32, ch as f32 / dh as f32);
    let (rw, rh) = (1.0 / picture.width as f32, 1.0 / picture.height as f32);
    let x = 0.5 * sx - 0.5 + cx as f32;
    let (sy, y) = if picture.bottom_up {
        (-sy, (cy + ch) as f32 - 0.5 * sy - 0.5)
    } else {
        (sy, 0.5 * sy - 0.5 + cy as f32)
    };
    [
        sx,
        sy,
        x,
        y,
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
    ]
}

impl Gpu {
    /// An RGBA8 image with memory of its own and a view, into `[image, memory, view]`: what was made before a failure is
    /// left there.
    pub(super) fn image(
        &self,
        [w, h]: [u32; 2],
        usage: u32,
        [image, memory, view]: [&mut u64; 3],
    ) -> Result<(), i32> {
        let (device, vk) = (self.device, &self.vk.base);
        const TWO_DIMENSIONS: i32 = 1;
        let info = ImageInfo {
            dimensions: TWO_DIMENSIONS,
            format: FORMAT_R8G8B8A8_UNORM,
            extent: [w, h, 1],
            levels: 1,
            layers: 1,
            samples: 1,
            usage,
            ..Default::default()
        };
        *image = make(device, vk.create_image, &info)?;
        let mut needs = MemoryRequirements::default();
        // SAFETY: an image of the device and room for the answer.
        unsafe { (vk.image_requirements)(device, *image, &mut needs) };
        *memory = self.allocate(&needs, MEMORY_DEVICE_LOCAL)?;
        // SAFETY: memory of the size and type the image asked for.
        match unsafe { (vk.bind_image_memory)(device, *image, *memory, 0) } {
            0 => {}
            r => return Err(r),
        }
        let info = ImageViewInfo {
            image: *image,
            dimensions: TWO_DIMENSIONS,
            format: FORMAT_R8G8B8A8_UNORM,
            range: WHOLE,
            ..Default::default()
        };
        *view = make(device, vk.create_image_view, &info)?;
        Ok(())
    }

    pub(super) fn allocate(&self, needs: &MemoryRequirements, want: u32) -> Result<u64, i32> {
        // SAFETY: a plain query.
        let memory_type = unsafe { (self.replay.memory_type)(needs.types, want, 0) };
        if memory_type == u32::MAX {
            return Err(OUT_OF_DEVICE_MEMORY);
        }
        let info = AllocateInfo {
            size: needs.size,
            memory_type,
            ..Default::default()
        };
        make(self.device, self.vk.base.allocate_memory, &info)
    }
}
