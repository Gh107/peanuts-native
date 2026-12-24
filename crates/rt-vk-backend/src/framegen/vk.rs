// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The part of Vulkan frame generation uses, named as in `vulkan_core.h` without the prefix (64-bit layout). The
//! functions are the replay's own ([`PnVkbTexFns`]), and a few asked for by name that its table does not carry.

use crate::texture::{PnVkbFn, PnVkbTexFns};
use std::ffi::{CStr, c_char, c_void};
use std::ptr::null;

/// `VkDevice`, `VkPhysicalDevice`, `VkCommandBuffer`; the other handles are 64-bit numbers.
pub type Handle = *mut c_void;

pub const LAYOUT_UNDEFINED: i32 = 0;
pub const LAYOUT_GENERAL: i32 = 1;
pub const MEMORY_DEVICE_LOCAL: u32 = 1;
pub const MEMORY_HOST_VISIBLE_COHERENT: u32 = 2 | 4;
pub const USAGE_TRANSFER_SRC: u32 = 1;
pub const USAGE_TRANSFER_DST: u32 = 2;
pub const USAGE_SAMPLED: u32 = 4;
pub const USAGE_STORAGE: u32 = 8;
pub const BUFFER_UNIFORM: u32 = 0x10;
pub const FEATURE_SAMPLED: u32 = 1;
pub const FEATURE_STORAGE: u32 = 2;
pub const FEATURE_LINEAR: u32 = 0x1000;
pub const DESCRIPTOR_SAMPLER: i32 = 0;
pub const DESCRIPTOR_SAMPLED_IMAGE: i32 = 2;
pub const DESCRIPTOR_STORAGE_IMAGE: i32 = 3;
pub const DESCRIPTOR_UNIFORM_BUFFER: i32 = 6;
pub const STAGE_SHADER_COMPUTE: u32 = 0x20;
pub const BIND_COMPUTE: i32 = 1;
pub const STAGE_COMPUTE: u32 = 0x800;
pub const STAGE_TRANSFER: u32 = 0x1000;
pub const STAGE_BOTTOM: u32 = 0x2000;
pub const STAGE_ALL: u32 = 0x1_0000;
pub const ACCESS_SHADER: u32 = 0x20 | 0x40;
pub const ACCESS_SHADER_WRITE: u32 = 0x40;
pub const ACCESS_TRANSFER_WRITE: u32 = 0x1000;
pub const ACCESS_MEMORY: u32 = 0x1_8000;
pub const QUERY_TIMESTAMP: i32 = 2;
pub const QUERY_64_BIT: u32 = 1;

pub const FORMAT_R8_UNORM: i32 = 9;
pub const FORMAT_R8G8B8A8_UNORM: i32 = 37;
pub const FORMAT_R16_SFLOAT: i32 = 76;
pub const FORMAT_R16G16_SFLOAT: i32 = 83;

macro_rules! structures {
    ($($name:ident = $kind:literal { $($field:ident: $type:ty,)* })*) => {$(
        #[repr(C)]
        pub struct $name {
            pub kind: i32,
            pub next: *const c_void,
            $(pub $field: $type,)*
        }

        impl Default for $name {
            fn default() -> Self {
                // SAFETY: numbers and pointers: all zero is what C leaves out of an initializer.
                Self { kind: $kind, ..unsafe { std::mem::zeroed() } }
            }
        }
    )*};
}

pub(crate) use structures;

structures! {
    AllocateInfo = 5 { size: u64, memory_type: u32, }
    QueryPoolInfo = 11 { flags: u32, query: i32, count: u32, statistics: u32, }
    BufferInfo = 12 { flags: u32, size: u64, usage: u32, sharing: i32, families: u32, family: *const u32, }
    ImageInfo = 14 {
        flags: u32, dimensions: i32, format: i32, extent: [u32; 3], levels: u32, layers: u32, samples: u32,
        tiling: i32, usage: u32, sharing: i32, families: u32, family: *const u32, layout: i32,
    }
    ImageViewInfo = 15 { flags: u32, image: u64, dimensions: i32, format: i32, swizzle: [i32; 4], range: Range, }
    ShaderInfo = 16 { flags: u32, size: usize, code: *const u32, }
    ShaderStage = 18 { flags: u32, stage: u32, module: u64, name: *const c_char, constants: *const c_void, }
    ComputePipelineInfo = 29 { flags: u32, stage: ShaderStage, layout: u64, base: u64, base_index: i32, }
    PipelineLayoutInfo = 30 { flags: u32, sets: u32, set_layouts: *const u64, ranges: u32, push: *const c_void, }
    SamplerInfo = 31 {
        flags: u32, mag: i32, min: i32, mip: i32, wrap: [i32; 3], bias: f32, aniso_on: u32, aniso: f32,
        compare_on: u32, compare: i32, min_lod: f32, max_lod: f32, border: i32, unnormalized: u32,
    }
    SetLayoutInfo = 32 { flags: u32, count: u32, bindings: *const SetLayoutBinding, }
    DescriptorPoolInfo = 33 { flags: u32, sets: u32, sizes: u32, size: *const PoolSize, }
    SetInfo = 34 { pool: u64, count: u32, layouts: *const u64, }
    WriteSet = 35 {
        set: u64, binding: u32, element: u32, count: u32, descriptor: i32,
        images: *const ImageUse, buffers: *const BufferPart, texel_views: *const u64,
    }
    ImageBarrier = 45 {
        src_access: u32, dst_access: u32, from: i32, to: i32, src_family: u32, dst_family: u32, image: u64,
        range: Range,
    }
    MemoryBarrier = 46 { src_access: u32, dst_access: u32, }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Range {
    aspect: u32,
    level: u32,
    levels: u32,
    layer: u32,
    layers: u32,
}

/// The one level and layer of a colour image.
pub const WHOLE: Range = Range {
    aspect: 1,
    level: 0,
    levels: 1,
    layer: 0,
    layers: 1,
};

/// Every level and layer of a colour image.
pub const EVERY: Range = Range {
    levels: !0,
    layers: !0,
    ..WHOLE
};

#[repr(C)]
pub struct SetLayoutBinding {
    pub binding: u32,
    pub descriptor: i32,
    pub count: u32,
    pub stages: u32,
    pub samplers: *const u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PoolSize {
    pub descriptor: i32,
    pub count: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ImageUse {
    pub sampler: u64,
    pub view: u64,
    pub layout: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BufferPart {
    pub buffer: u64,
    pub offset: u64,
    pub range: u64,
}

#[repr(C)]
#[derive(Default)]
pub struct MemoryRequirements {
    pub size: u64,
    pub alignment: u64,
    pub types: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct FormatProperties {
    pub linear: u32,
    pub optimal: u32,
    pub buffer: u32,
}

const _: () = {
    assert!(size_of::<AllocateInfo>() == 32);
    assert!(size_of::<QueryPoolInfo>() == 32);
    assert!(size_of::<BufferInfo>() == 56);
    assert!(size_of::<ImageInfo>() == 88);
    assert!(size_of::<ImageViewInfo>() == 80);
    assert!(size_of::<ShaderInfo>() == 40);
    assert!(size_of::<ShaderStage>() == 48);
    assert!(size_of::<ComputePipelineInfo>() == 96);
    assert!(size_of::<PipelineLayoutInfo>() == 48);
    assert!(size_of::<SamplerInfo>() == 80);
    assert!(size_of::<SetLayoutInfo>() == 32);
    assert!(size_of::<DescriptorPoolInfo>() == 40);
    assert!(size_of::<SetInfo>() == 40);
    assert!(size_of::<WriteSet>() == 64);
    assert!(size_of::<ImageBarrier>() == 72);
    assert!(size_of::<MemoryBarrier>() == 24);
    assert!(size_of::<SetLayoutBinding>() == 24);
};

pub type Create<T> = unsafe extern "C" fn(Handle, *const T, *const c_void, *mut u64) -> i32;
pub type Destroy = unsafe extern "C" fn(Handle, u64, *const c_void);
/// `vkGetDeviceProcAddr`
pub type GetProc = unsafe extern "C" fn(Handle, *const c_char) -> PnVkbFn;

macro_rules! functions {
    (table { $($name:ident: $type:ty,)* } named { $($own:ident = $text:literal: $own_type:ty,)* }) => {
        #[derive(Clone, Copy)]
        pub struct Vk {
            $(pub $name: $type,)*
            $(pub $own: $own_type,)*
        }

        impl Vk {
            /// None when one is missing.
            ///
            /// # Safety
            ///
            /// Each function of the table is the Vulkan one it is named after, `get` is `vkGetDeviceProcAddr`.
            pub unsafe fn load(f: &PnVkbTexFns, device: Handle, get: GetProc) -> Option<Self> {
                let named = |name: &CStr| -> PnVkbFn {
                    // SAFETY: as documented, a name that ends in zero.
                    unsafe { get(device, name.as_ptr()) }
                };
                Some(Self {
                    // SAFETY: as documented; function pointers of the C ABI.
                    $($name: unsafe { std::mem::transmute::<unsafe extern "C" fn(), $type>(f.$name?) },)*
                    // SAFETY: Vulkan gives the function it is asked for.
                    $($own: unsafe { std::mem::transmute::<unsafe extern "C" fn(), $own_type>(named($text)?) },)*
                })
            }
        }
    };
}

functions! {
    table {
        format_properties: unsafe extern "C" fn(Handle, i32, *mut FormatProperties),
        create_sampler: Create<SamplerInfo>,
        create_image: Create<ImageInfo>,
        destroy_image: Destroy,
        image_requirements: unsafe extern "C" fn(Handle, u64, *mut MemoryRequirements),
        allocate_memory: Create<AllocateInfo>,
        free_memory: Destroy,
        bind_image_memory: unsafe extern "C" fn(Handle, u64, u64, u64) -> i32,
        create_image_view: Create<ImageViewInfo>,
        destroy_image_view: Destroy,
        create_buffer: Create<BufferInfo>,
        destroy_buffer: Destroy,
        buffer_requirements: unsafe extern "C" fn(Handle, u64, *mut MemoryRequirements),
        bind_buffer_memory: unsafe extern "C" fn(Handle, u64, u64, u64) -> i32,
        map_memory: unsafe extern "C" fn(Handle, u64, u64, u64, u32, *mut *mut c_void) -> i32,
        create_set_layout: Create<SetLayoutInfo>,
        destroy_set_layout: Destroy,
        destroy_pipeline_layout: Destroy,
        destroy_pipeline: Destroy,
        create_pipeline_layout: Create<PipelineLayoutInfo>,
        create_shader: Create<ShaderInfo>,
        destroy_shader: Destroy,
        update_sets: unsafe extern "C" fn(Handle, u32, *const WriteSet, u32, *const c_void),
        create_descriptor_pool: Create<DescriptorPoolInfo>,
        allocate_sets: unsafe extern "C" fn(Handle, *const SetInfo, *mut u64) -> i32,
        cmd_pipeline_barrier: unsafe extern "C" fn(
            Handle, u32, u32, u32, u32, *const MemoryBarrier, u32, *const c_void, u32, *const ImageBarrier,
        ),
        cmd_clear_color_image: unsafe extern "C" fn(Handle, u64, i32, *const [f32; 4], u32, *const Range),
        cmd_bind_pipeline: unsafe extern "C" fn(Handle, i32, u64),
        cmd_bind_sets: unsafe extern "C" fn(Handle, i32, u64, u32, u32, *const u64, u32, *const u32),
        cmd_dispatch: unsafe extern "C" fn(Handle, u32, u32, u32),
    }
    named {
        destroy_descriptor_pool = c"vkDestroyDescriptorPool": Destroy,
        destroy_sampler = c"vkDestroySampler": Destroy,
        create_query_pool = c"vkCreateQueryPool": Create<QueryPoolInfo>,
        destroy_query_pool = c"vkDestroyQueryPool": Destroy,
        query_results = c"vkGetQueryPoolResults": unsafe extern "C" fn(
            Handle, u64, u32, u32, usize, *mut u64, u64, u32,
        ) -> i32,
        cmd_reset_queries = c"vkCmdResetQueryPool": unsafe extern "C" fn(Handle, u64, u32, u32),
        cmd_write_timestamp = c"vkCmdWriteTimestamp": unsafe extern "C" fn(Handle, u32, u64, u32),
    }
}

/// What `create` makes, or its `VkResult`.
pub fn make<T>(device: Handle, create: Create<T>, info: &T) -> Result<u64, i32> {
    let mut made = 0;
    // SAFETY: a creation function of the device, its own info and room for one handle.
    match unsafe { create(device, info, null(), &mut made) } {
        0 => Ok(made),
        r => Err(r),
    }
}
