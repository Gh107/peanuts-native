// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The Vulkan structures and numbers a pipeline is made with (64-bit layout), named as in `vulkan_core.h` without the
//! prefix. The harness of `vka_pso.c` reads all of them through the header's own.

pub use rt_pso::relay_cache::PnPsoStageInfo as Stage;
use std::ffi::c_void;
use std::ptr::null;

macro_rules! structures {
    ($($(#[$doc:meta])* $name:ident = $kind:expr, { $($field:ident: $type:ty,)* })*) => {$(
        $(#[$doc])*
        #[repr(C)]
        #[derive(Clone, Copy, Debug)]
        pub struct $name {
            pub s_type: u32,
            pub next: *const c_void,
            $(pub $field: $type,)*
        }

        impl Default for $name {
            fn default() -> Self {
                // SAFETY: numbers and pointers, for which 0 is a value.
                Self { s_type: $kind, ..unsafe { std::mem::zeroed() } }
            }
        }
    )*};
}

structures! {
    PinnedSize = 1_000_225_001, { size: u32, }
    VertexInput = 19, {
        flags: u32, binding_count: u32, bindings: *const VertexBinding,
        attribute_count: u32, attributes: *const VertexAttribute,
    }
    VertexDivisors = 1_000_190_001, { count: u32, divisors: *const VertexDivisor, }
    InputAssembly = 20, { flags: u32, topology: u32, restart: u32, }
    Tessellation = 21, { flags: u32, points: u32, }
    DomainOrigin = 1_000_117_003, { origin: u32, }
    Viewport = 22, {
        flags: u32, viewport_count: u32, viewports: *const c_void,
        scissor_count: u32, scissors: *const c_void,
    }
    Rasterization = 23, {
        flags: u32, depth_clamp: u32, discard: u32, polygon: u32, cull: u32, front: u32,
        bias: u32, bias_constant: f32, bias_clamp: f32, bias_slope: f32, line_width: f32,
    }
    Multisample = 24, {
        flags: u32, samples: u32, shading: u32, min_shading: f32, mask: *const u32,
        alpha_to_coverage: u32, alpha_to_one: u32,
    }
    DepthStencil = 25, {
        flags: u32, test: u32, write: u32, compare: u32, bounds_test: u32, stencil_test: u32,
        front: [u32; 7], back: [u32; 7], min_bounds: f32, max_bounds: f32,
    }
    ColorBlend = 26, {
        flags: u32, logic: u32, logic_op: u32, count: u32, targets: *const BlendTarget,
        constants: [f32; 4],
    }
    Dynamic = 27, { flags: u32, count: u32, states: *const u32, }
    Rendering = 1_000_044_002, {
        view_mask: u32, color_count: u32, colors: *const u32, depth: u32, stencil: u32,
    }
    Graphics = 28, {
        flags: u32, stage_count: u32, stages: *const Stage, input: *const VertexInput,
        assembly: *const InputAssembly, tessellation: *const Tessellation,
        viewport: *const Viewport, rasterization: *const Rasterization,
        multisample: *const Multisample, depth_stencil: *const DepthStencil,
        blend: *const ColorBlend, dynamic: *const Dynamic, layout: u64, pass: u64, subpass: u32,
        base: u64, base_index: i32,
    }
    Compute = 29, { flags: u32, stage: Stage, layout: u64, base: u64, base_index: i32, }
    /// `VkGraphicsPipelineLibraryCreateInfoEXT`
    PartInfo = 1_000_320_002, { flags: u32, }
    /// `VkPipelineLibraryCreateInfoKHR`
    PartList = 1_000_290_000, { count: u32, parts: *const u64, }
    Feedback = 1_000_192_000, { all: *mut Fed, count: u32, stages: *mut Fed, }
    LayoutInfo = 30, {
        flags: u32, set_count: u32, sets: *const u64, range_count: u32, ranges: *const c_void,
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct VertexBinding {
    pub binding: u32,
    pub stride: u32,
    pub per_instance: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct VertexAttribute {
    pub location: u32,
    pub binding: u32,
    pub format: u32,
    pub offset: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct VertexDivisor {
    pub binding: u32,
    pub divisor: u32,
}

/// `VkPipelineColorBlendAttachmentState`: enable; source, target and operation for the colour, then for the alpha; mask.
pub type BlendTarget = [u32; 8];

/// `VkPipelineCreationFeedback`
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Fed {
    pub flags: u32,
    pub ns: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Constant {
    pub id: u32,
    pub offset: u32,
    pub size: usize,
}

/// `VkSpecializationInfo`
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Constants {
    pub count: u32,
    pub entries: *const Constant,
    pub size: usize,
    pub data: *const c_void,
}

/// `VkFormatProperties`
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FormatFeatures {
    pub linear: u32,
    pub optimal: u32,
    pub buffer: u32,
}

pub(super) const STAGE_INFO: u32 = 18;
pub(super) const STAGE_PIXEL: u32 = 0x10;
pub(super) const STAGE_COMPUTE: u32 = 0x20;
pub(super) const LOWER_LEFT: u32 = 1;

/// `VkPipelineCreateFlagBits`
pub(super) const DISPATCH_BASE: u32 = 0x10;
pub(super) const CACHE_ONLY: u32 = 0x100;
/// `VK_PIPELINE_CREATE_DISABLE_OPTIMIZATION_BIT`
pub(super) const UNOPTIMIZED: u32 = 1;
pub(super) const IS_PART: u32 = 0x800;
pub(super) const RETAIN_LINK_INFO: u32 = 0x0080_0000;

/// `VkGraphicsPipelineLibraryFlagBitsEXT`
pub(super) const PART_INPUT: u32 = 1;
pub(super) const PART_VERTEX: u32 = 2;
pub(super) const PART_PIXEL: u32 = 4;
pub(super) const PART_OUTPUT: u32 = 8;

pub(super) const FED_VALID: u32 = 1;
pub(super) const FED_CACHE_HIT: u32 = 2;
pub(super) const CAN_BLEND: u32 = 0x100;
pub(super) const INDEPENDENT_SETS: u32 = 2;

pub(super) const ERROR_INITIALIZATION_FAILED: i32 = -3;
pub(super) const ERROR_FEATURE_NOT_PRESENT: i32 = -8;

pub type CreateGraphics =
    unsafe extern "C" fn(*mut c_void, u64, u32, *const Graphics, *const c_void, *mut u64) -> i32;
pub type CreateCompute =
    unsafe extern "C" fn(*mut c_void, u64, u32, *const Compute, *const c_void, *mut u64) -> i32;
/// `vkDestroyPipeline`, `vkDestroyPipelineLayout`
pub type Destroy = unsafe extern "C" fn(*mut c_void, u64, *const c_void);
pub type CreateLayout =
    unsafe extern "C" fn(*mut c_void, *const LayoutInfo, *const c_void, *mut u64) -> i32;
pub type FormatProperties = unsafe extern "C" fn(*mut c_void, u32, *mut FormatFeatures);

/// A stage of `module`'s "main".
pub fn stage(bit: u32, module: u64) -> Stage {
    Stage {
        s_type: STAGE_INFO,
        p_next: null(),
        flags: 0,
        stage: bit,
        module,
        p_name: c"main".as_ptr(),
        p_spec: null(),
    }
}
