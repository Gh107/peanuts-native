// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Draws of the replay's own over a rectangle: a triangle over the whole viewport, made by the present's rotation vertex
//! shader, cut by the scissor. They do what Vulkan's clears cannot, which write every bit and every channel.

use super::vk::{
    Attachment, Device, FRONT_AND_BACK, Handle, LAYOUT_GENERAL, RenderingInfo, STAGE_PIXEL,
    STAGE_VERTEX,
};
use crate::facts::PnVkbRect;
use crate::pipeline::vk::{
    BlendTarget, ColorBlend, DepthStencil, Dynamic, Graphics, InputAssembly, Multisample,
    Rasterization, Rendering, Stage, VertexInput, Viewport,
};
use std::ffi::c_int;
use std::ptr::null;
use std::sync::{Mutex, MutexGuard, PoisonError};

const TRIANGLES: u32 = 3;
const ALWAYS: u32 = 7;
/// Viewport, scissor, and the stencil's write mask and reference.
const DYNAMIC: [u32; 4] = [0, 1, 7, 8];
/// `VkStencilOpState`: replaces wherever it draws; the write mask and the reference are set at the draw.
const REPLACE: [u32; 7] = [2, 2, 2, ALWAYS, 0xff, 0, 0];
/// The vertex shader's matrix and offset; the pixel shaders' value lies at 32.
const PLACE: usize = 6 * 4;
const PLACE_AND_VALUE: usize = 12 * 4;

/// What such a pipeline draws into, as Vulkan formats (0: none).
#[derive(Clone, Copy)]
pub(super) enum Target<'a> {
    Color(i32, &'a BlendTarget),
    /// The depth is written everywhere.
    Depth(i32),
    /// The stencil alone, of an attachment that may also have a depth.
    Stencil {
        depth: i32,
        stencil: i32,
    },
}

/// The pipeline: `vertex` is the triangle, without a pixel shader where `pixel` is 0.
pub(super) fn pipeline(
    d: &Device,
    layout: u64,
    (vertex, pixel): (u64, u64),
    samples: u32,
    into: Target<'_>,
) -> Result<u64, i32> {
    let stage = |stage, module| Stage {
        s_type: 18,
        p_next: null(),
        flags: 0,
        stage,
        module,
        p_name: c"main".as_ptr(),
        p_spec: null(),
    };
    let stages = [stage(STAGE_VERTEX, vertex), stage(STAGE_PIXEL, pixel)];
    let (color, depth, stencil) = match into {
        Target::Color(f, blend) => (Some((f as u32, blend)), 0, 0),
        Target::Depth(f) => (None, f as u32, 0),
        Target::Stencil { depth, stencil } => (None, depth as u32, stencil as u32),
    };
    let input = VertexInput::default();
    let assembly = InputAssembly {
        topology: TRIANGLES,
        ..Default::default()
    };
    let viewport = Viewport {
        viewport_count: 1,
        scissor_count: 1,
        ..Default::default()
    };
    let rasterization = Rasterization {
        line_width: 1.0,
        ..Default::default()
    };
    let multisample = Multisample {
        samples,
        ..Default::default()
    };
    let depth_only = u32::from(stencil == 0);
    let tests = DepthStencil {
        test: depth_only,
        write: depth_only,
        compare: ALWAYS,
        stencil_test: 1 - depth_only,
        front: REPLACE,
        back: REPLACE,
        ..Default::default()
    };
    let blend = ColorBlend {
        count: color.is_some().into(),
        targets: color.map_or(null(), |(_, blend)| blend),
        ..Default::default()
    };
    let dynamic = Dynamic {
        count: if stencil != 0 { 4 } else { 2 },
        states: DYNAMIC.as_ptr(),
        ..Default::default()
    };
    let format = color.map_or(0, |(f, _)| f);
    let rendering = Rendering {
        color_count: blend.count,
        colors: if color.is_some() { &format } else { null() },
        depth,
        stencil,
        ..Default::default()
    };
    d.pipeline(&Graphics {
        next: (&raw const rendering).cast(),
        stage_count: if pixel != 0 { 2 } else { 1 },
        stages: stages.as_ptr(),
        input: &input,
        assembly: &assembly,
        viewport: &viewport,
        rasterization: &rasterization,
        multisample: &multisample,
        depth_stencil: if color.is_some() { null() } else { &tests },
        blend: &blend,
        dynamic: &dynamic,
        layout,
        ..Default::default()
    })
}

/// Pipelines made once per kind of target, at most `most` of them.
#[derive(Debug)]
struct Made<K> {
    layout: u64,
    shaders: Vec<u64>,
    pipelines: Vec<(K, u64)>,
    /// Its layout or its shaders could not be made: not tried again.
    failed: bool,
}

impl<K: Copy + PartialEq> Made<K> {
    const fn new() -> Self {
        Self {
            layout: 0,
            shaders: Vec::new(),
            pipelines: Vec::new(),
            failed: false,
        }
    }

    /// The pipeline for `key`, 0 = there is none.
    fn get(&mut self, key: K, most: usize, make: impl FnOnce(&Self) -> Option<u64>) -> u64 {
        if let Some((_, p)) = self.pipelines.iter().find(|(k, _)| *k == key) {
            return *p;
        }
        if self.failed || self.pipelines.len() == most {
            return 0;
        }
        let Some(p) = make(self) else {
            return 0;
        };
        self.pipelines.push((key, p));
        p
    }
}

/// The replay thread alone uses them.
#[derive(Debug)]
pub(super) struct Rects {
    /// By format and samples.
    stencil: Mutex<Made<(i32, u32)>>,
    /// By format, samples, channels and numeric class.
    color: Mutex<Made<(i32, u32, u32, u8)>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the pipelines say when they cannot be made: which, and the `VkResult`.
pub(super) enum Refused {
    Setup(i32),
    Pipeline(i32),
}

impl Rects {
    pub const fn new() -> Self {
        Self {
            stencil: Mutex::new(Made::new()),
            color: Mutex::new(Made::new()),
        }
    }

    /// The pipeline that writes the reference into the stencil of `format`; 0 = none. (layout, pipeline)
    pub fn stencil(
        &self,
        d: &Device,
        (format, depth): (i32, i32),
        samples: u32,
        refused: impl Fn(Refused),
    ) -> (u64, u64) {
        let mut made = lock(&self.stencil);
        if made.layout == 0 && made.pipelines.is_empty() {
            let shaders = d
                .layout(STAGE_VERTEX, PLACE as u32)
                .and_then(|layout| Ok((layout, d.shader(&d.d.triangle)?)));
            match shaders {
                Ok((layout, vertex)) => {
                    made.layout = layout;
                    made.shaders = vec![vertex];
                }
                Err(r) => {
                    refused(Refused::Setup(r));
                    return (0, 0);
                }
            }
        }
        let p = made.get((format, samples), 8, |m| {
            let into = Target::Stencil {
                depth,
                stencil: format,
            };
            let made = pipeline(d, m.layout, (m.shaders[0], 0), samples, into);
            made.map_err(|r| refused(Refused::Pipeline(r))).ok()
        });
        (made.layout, p)
    }

    /// The pipeline that writes a push constant of class `kind` into the `channels` of `format`; 0 = none.
    pub fn color(
        &self,
        d: &Device,
        format: i32,
        samples: u32,
        channels: u32,
        kind: u8,
        refused: impl Fn(Refused),
    ) -> (u64, u64) {
        let mut made = lock(&self.color);
        if kind > 2 {
            return (0, 0);
        }
        if made.layout == 0 && !made.failed {
            let set = d
                .layout(STAGE_VERTEX | STAGE_PIXEL, PLACE_AND_VALUE as u32)
                .and_then(|layout| {
                    let codes = std::iter::once(&d.d.triangle).chain(&d.d.fills);
                    let shaders: Result<Vec<u64>, i32> = codes.map(|c| d.shader(c)).collect();
                    Ok((layout, shaders?))
                });
            match set {
                Ok((layout, shaders)) => (made.layout, made.shaders) = (layout, shaders),
                Err(r) => {
                    refused(Refused::Setup(r));
                    made.failed = true;
                }
            }
        }
        let p = made.get((format, samples, channels, kind), 16, |m| {
            let blend = [0, 0, 0, 0, 0, 0, 0, channels];
            let shaders = (m.shaders[0], m.shaders[1 + usize::from(kind)]);
            let made = pipeline(d, m.layout, shaders, samples, Target::Color(format, &blend));
            made.map_err(|r| refused(Refused::Pipeline(r))).ok()
        });
        (made.layout, p)
    }
}

/// What such a draw writes.
pub(super) enum Value {
    /// The bits of the stencil under the mask.
    Stencil {
        mask: u32,
        value: u32,
    },
    Color([u32; 4]),
}

/// Draws the rectangle into one layer of a level of `size`, through `view`.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw(
    d: &Device,
    cmd: Handle,
    (layout, pipeline): (u64, u64),
    view: u64,
    has_depth: bool,
    size: (u32, u32),
    rect: PnVkbRect,
    value: &Value,
) {
    let a = Attachment {
        view,
        layout: LAYOUT_GENERAL,
        ..Default::default()
    };
    let color = matches!(value, Value::Color(_));
    let on = |yes| if yes { &raw const a } else { null() };
    let i = RenderingInfo {
        area: PnVkbRect {
            x: 0,
            y: 0,
            width: size.0,
            height: size.1,
        },
        layers: 1,
        color_count: color.into(),
        colors: on(color),
        depth: on(!color && has_depth),
        stencil: on(!color),
        ..Default::default()
    };
    let mut constants = [0u32; PLACE_AND_VALUE / 4];
    let (stages, bytes) = match value {
        Value::Stencil { .. } => (STAGE_VERTEX, PLACE),
        Value::Color(v) => {
            constants[8..].copy_from_slice(v);
            (STAGE_VERTEX | STAGE_PIXEL, PLACE_AND_VALUE)
        }
    };
    let viewport = [0.0, 0.0, size.0 as f32, size.1 as f32, 0.0, 1.0];
    let f = &d.fns;
    // SAFETY: the replay's own commands, for the command buffer it records, outside a pass.
    unsafe {
        call!(f.begin_rendering(cmd, &i));
        call!(f.bind_pipeline(cmd, 0, pipeline));
        call!(f.push_constants(
            cmd,
            layout,
            stages,
            0,
            bytes as u32,
            constants.as_ptr().cast()
        ));
        call!(f.set_viewport(cmd, 0, 1, &viewport));
        call!(f.set_scissor(cmd, 0, 1, &rect));
        if let Value::Stencil { mask, value } = value {
            call!(f.set_stencil_write_mask(cmd, FRONT_AND_BACK, *mask));
            call!(f.set_stencil_reference(cmd, FRONT_AND_BACK, *value));
        }
        call!(f.draw(cmd, 3, 1, 0, 0));
        call!(f.end_rendering(cmd));
    }
}

/// A pipeline of the replay's that draws the triangle of `vertex` into `color` with `blend`, or into the depth `format` and,
/// where `stencil` is one, the stencil: its `VkResult`.
///
/// # Safety
///
/// `blend` is null or a `VkPipelineColorBlendAttachmentState`, `out` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_rect_pipeline(
    layout: u64,
    vertex: u64,
    pixel: u64,
    samples: u32,
    format: c_int,
    stencil: c_int,
    blend: *const [u32; 8],
    out: *mut u64,
) -> c_int {
    let Some(d) = super::device() else {
        return -3;
    };
    // SAFETY: as documented.
    let into = match unsafe { blend.as_ref() } {
        Some(blend) => Target::Color(format, blend),
        None if stencil != 0 => Target::Stencil {
            depth: format,
            stencil,
        },
        None => Target::Depth(format),
    };
    match pipeline(d, layout, (vertex, pixel), samples, into) {
        Ok(p) => {
            // SAFETY: as documented.
            unsafe { *out = p };
            0
        }
        Err(r) => r,
    }
}
