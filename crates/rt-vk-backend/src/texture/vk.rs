// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The part of Vulkan the textures use: `vulkan_core.h`'s structures and numbers, and the device's functions as the
//! replay's own table holds them (`vka.h` `vk`), with everything it put around the driver's.

use std::ffi::{c_char, c_void};
use std::ptr::null;

/// A Vulkan function without its type (`PFN_vkVoidFunction`).
pub type PnVkbFn = Option<unsafe extern "C" fn()>;

/// A dispatchable handle: `VkDevice`, `VkPhysicalDevice`, `VkCommandBuffer`. The others are 64-bit numbers here.
pub(super) type Handle = *mut c_void;

pub(super) const LAYOUT_UNDEFINED: i32 = 0;
pub(super) const LAYOUT_GENERAL: i32 = 1;
pub(super) const ASPECT_COLOR: u32 = 1;
pub(super) const ASPECT_DEPTH: u32 = 2;
pub(super) const OUT_OF_DEVICE_MEMORY: i32 = -2;
pub(super) const MEMORY_DEVICE_LOCAL: u32 = 1;
pub(super) const MEMORY_HOST_VISIBLE: u32 = 2;
pub(super) const MEMORY_HOST_COHERENT: u32 = 4;
pub(super) const MEMORY_HOST_CACHED: u32 = 8;
pub(super) const MEMORY_LAZILY_ALLOCATED: u32 = 0x10;
pub(super) const WHOLE_SIZE: u64 = !0;
pub(super) const BUFFER_TRANSFER_SRC: u32 = 1;
pub(super) const BUFFER_TRANSFER_DST: u32 = 2;
pub(super) const POOL_RESET_COMMAND_BUFFER: u32 = 2;
pub(super) const ONE_TIME_SUBMIT: u32 = 1;
pub(super) const FEATURE_SAMPLED_LINEAR: u32 = 0x1000;
pub(super) const DESCRIPTOR_SAMPLER: i32 = 0;
pub(super) const DESCRIPTOR_SAMPLED_IMAGE: i32 = 2;
pub(super) const DESCRIPTOR_STORAGE_IMAGE: i32 = 3;
pub(super) const DESCRIPTOR_STORAGE_BUFFER: i32 = 7;
/// `VK_SHADER_STAGE_COMPUTE_BIT`.
pub(super) const STAGE_SHADER_COMPUTE: u32 = 0x20;
/// `VK_SHADER_STAGE_ALL`.
pub(super) const STAGE_SHADER_ALL: u32 = 0x7fff_ffff;
pub(super) const SET_LAYOUT_PUSH: u32 = 1;
pub(super) const SET_LAYOUT_UPDATE_AFTER_BIND_POOL: u32 = 2;
pub(super) const POOL_UPDATE_AFTER_BIND: u32 = 2;
pub(super) const BINDING_UPDATE_AFTER_BIND: u32 = 1;
pub(super) const BINDING_UPDATE_UNUSED_WHILE_PENDING: u32 = 2;
pub(super) const BINDING_PARTIALLY_BOUND: u32 = 4;
pub(super) const BIND_COMPUTE: i32 = 1;
pub(super) const FEATURE_UNIFORM_TEXEL_BUFFER: u32 = 0x8;
pub(super) const FEATURE_STORAGE_TEXEL_BUFFER: u32 = 0x10;
pub(super) const STAGE_TOP_OF_PIPE: u32 = 1;
pub(super) const STAGE_TRANSFER: u32 = 0x1000;
/// Both fragment test stages.
pub(super) const STAGE_DEPTH_TESTS: u32 = 0x300;
pub(super) const STAGE_VERTEX: u32 = 8;
pub(super) const STAGE_FRAGMENT: u32 = 0x80;
pub(super) const STAGE_COMPUTE: u32 = 0x800;
pub(super) const STAGE_HOST: u32 = 0x4000;
pub(super) const STAGE_ALL: u32 = 0x1_0000;
pub(super) const ACCESS_SHADER_READ: u32 = 0x20;
pub(super) const ACCESS_SHADER_WRITE: u32 = 0x40;
/// A depth attachment's reads and writes.
pub(super) const ACCESS_DEPTH: u32 = 0x600;
pub(super) const ACCESS_TRANSFER_READ: u32 = 0x800;
pub(super) const ACCESS_TRANSFER_WRITE: u32 = 0x1000;
pub(super) const ACCESS_HOST_READ: u32 = 0x2000;
pub(super) const ACCESS_MEMORY_WRITE: u32 = 0x1_0000;
/// Every read and every write.
pub(super) const ACCESS_MEMORY: u32 = 0x1_8000;
/// `VkImageType`.
pub(super) const IMAGE_2D: i32 = 1;
pub(super) const IMAGE_3D: i32 = 2;
/// `VK_IMAGE_VIEW_TYPE_2D`.
pub(super) const VIEW_2D: i32 = 1;
pub(super) const VIEW_3D: i32 = 2;
/// `VkImageCreateFlagBits`.
pub(super) const CREATE_SPARSE_BINDING: u32 = 1;
pub(super) const CREATE_SPARSE_RESIDENCY: u32 = 2;
pub(super) const IMAGE_MUTABLE_FORMAT: u32 = 8;
pub(super) const CREATE_CUBES: u32 = 0x10;
pub(super) const CREATE_2D_ARRAY_VIEWS: u32 = 0x20;
/// `VK_IMAGE_CREATE_BLOCK_TEXEL_VIEW_COMPATIBLE_BIT`.
pub(super) const CREATE_BLOCK_VIEWS: u32 = 0x80;
pub(super) const CREATE_EXTENDED_USAGE: u32 = 0x100;
pub(super) const CREATE_ALIAS: u32 = 0x400;
/// `VK_IMAGE_COMPRESSION_DISABLED_EXT`.
pub(super) const COMPRESSION_DISABLED: u32 = 4;
pub(super) const USAGE_TRANSFER_SRC: u32 = 1;
pub(super) const USAGE_TRANSFER_DST: u32 = 2;
pub(super) const USAGE_SAMPLED: u32 = 4;
pub(super) const USAGE_STORAGE: u32 = 8;
pub(super) const USAGE_COLOR: u32 = 0x10;
pub(super) const USAGE_DEPTH: u32 = 0x20;
pub(super) const USAGE_TRANSIENT: u32 = 0x40;
/// `VK_ATTACHMENT_LOAD_OP_DONT_CARE`, `VK_ATTACHMENT_STORE_OP_DONT_CARE`.
pub(super) const LOAD_DONT_CARE: i32 = 2;
pub(super) const STORE_DONT_CARE: i32 = 1;
const QUEUE_FAMILY_IGNORED: u32 = !0;

macro_rules! info {
    ($(#[$doc:meta])* $name:ident = $stype:literal { $($field:ident: $type:ty,)* }) => {
        $(#[$doc])*
        #[repr(C)]
        pub(super) struct $name {
            pub stype: i32,
            pub next: *const c_void,
            $(pub $field: $type,)*
        }

        impl Default for $name {
            fn default() -> Self {
                // SAFETY: integers, floats and pointers: all zero is what C leaves out of an initializer.
                let zero: Self = unsafe { std::mem::zeroed() };
                $name { stype: $stype, ..zero }
            }
        }
    };
}

info!(
    /// `VkSamplerCreateInfo`.
    SamplerInfo = 31 {
        flags: u32,
        mag: i32,
        min: i32,
        mip: i32,
        wrap: [i32; 3],
        bias: f32,
        aniso_on: u32,
        aniso: f32,
        compare_on: u32,
        compare_op: i32,
        min_lod: f32,
        max_lod: f32,
        border: i32,
        unnormalized: u32,
    }
);
info!(
    /// `VkSamplerReductionModeCreateInfo`.
    ReductionInfo = 1_000_130_001 {
        mode: i32,
    }
);
info!(
    /// `VkBufferViewCreateInfo`.
    BufferViewInfo = 13 {
        flags: u32,
        buffer: u64,
        format: i32,
        offset: u64,
        range: u64,
    }
);
info!(
    /// `VkImageFormatListCreateInfo`.
    FormatListInfo = 1_000_147_000 {
        count: u32,
        formats: *const i32,
    }
);
info!(
    /// `VkImageCompressionControlEXT`.
    CompressionInfo = 1_000_338_001 {
        flags: u32,
        planes: u32,
        rates: *const u32,
    }
);
info!(
    /// `VkImageCreateInfo`.
    ImageInfo = 14 {
        flags: u32,
        image_type: i32,
        format: i32,
        extent: [u32; 3],
        levels: u32,
        layers: u32,
        samples: u32,
        tiling: i32,
        usage: u32,
        sharing: i32,
        families: u32,
        family: *const u32,
        layout: i32,
    }
);
info!(
    /// `VkMemoryAllocateInfo`.
    AllocateInfo = 5 {
        size: u64,
        memory_type: u32,
    }
);
info!(
    /// `VkImageViewCreateInfo`.
    ImageViewInfo = 15 {
        flags: u32,
        image: u64,
        view_type: i32,
        format: i32,
        swizzle: [i32; 4],
        range: Range,
    }
);
info!(
    /// `VkRenderingAttachmentInfo`.
    AttachmentInfo = 1_000_044_001 {
        view: u64,
        layout: i32,
        resolve: u32,
        resolve_view: u64,
        resolve_layout: i32,
        load: i32,
        store: i32,
        clear: [u32; 4],
    }
);
info!(
    /// `VkImageViewUsageCreateInfo`.
    ViewUsageInfo = 1_000_117_002 {
        usage: u32,
    }
);
info!(
    /// `VkImageMemoryBarrier`.
    ImageBarrier = 45 {
        src_access: u32,
        dst_access: u32,
        from: i32,
        to: i32,
        src_family: u32,
        dst_family: u32,
        image: u64,
        range: Range,
    }
);

info!(
    /// `VkBufferCreateInfo`.
    BufferInfo = 12 {
        flags: u32,
        size: u64,
        usage: u32,
        sharing: i32,
        families: u32,
        family: *const u32,
    }
);
info!(
    /// `VkCommandPoolCreateInfo`.
    CommandPoolInfo = 39 {
        flags: u32,
        family: u32,
    }
);
info!(
    /// `VkCommandBufferAllocateInfo`, of primary ones.
    CommandBufferInfo = 40 {
        pool: u64,
        level: i32,
        count: u32,
    }
);
info!(
    /// `VkFenceCreateInfo`.
    FenceInfo = 8 {
        flags: u32,
    }
);
info!(
    /// `VkCommandBufferBeginInfo`.
    BeginInfo = 42 {
        flags: u32,
        inherited: *const c_void,
    }
);
info!(
    /// `VkMemoryBarrier`.
    MemoryBarrier = 46 {
        src_access: u32,
        dst_access: u32,
    }
);

info!(
    /// `VkDescriptorSetLayoutCreateInfo`.
    SetLayoutInfo = 32 {
        flags: u32,
        count: u32,
        bindings: *const SetLayoutBinding,
    }
);
info!(
    /// `VkDescriptorSetLayoutBindingFlagsCreateInfo`.
    BindingFlagsInfo = 1_000_161_000 {
        count: u32,
        flags: *const u32,
    }
);
info!(
    /// `VkDescriptorPoolCreateInfo`.
    DescriptorPoolInfo = 33 {
        flags: u32,
        sets: u32,
        count: u32,
        sizes: *const PoolSize,
    }
);
info!(
    /// `VkDescriptorSetAllocateInfo`.
    SetInfo = 34 {
        pool: u64,
        count: u32,
        layouts: *const u64,
    }
);
info!(
    /// `VkPipelineLayoutCreateInfo`.
    PipelineLayoutInfo = 30 {
        flags: u32,
        sets: u32,
        set_layouts: *const u64,
        ranges: u32,
        push: *const PushRange,
    }
);
info!(
    /// `VkShaderModuleCreateInfo`.
    ShaderInfo = 16 {
        flags: u32,
        size: usize,
        code: *const u32,
    }
);
info!(
    /// `VkPipelineShaderStageCreateInfo`.
    ShaderStage = 18 {
        flags: u32,
        stage: u32,
        module: u64,
        name: *const c_char,
        constants: *const c_void,
    }
);
info!(
    /// `VkComputePipelineCreateInfo`.
    ComputePipelineInfo = 29 {
        flags: u32,
        stage: ShaderStage,
        layout: u64,
        base: u64,
        base_index: i32,
    }
);
info!(
    /// `VkWriteDescriptorSet`.
    WriteSet = 35 {
        set: u64,
        binding: u32,
        element: u32,
        count: u32,
        kind: i32,
        images: *const ImageUse,
        buffers: *const BufferPart,
        texel_views: *const u64,
    }
);

/// `VkDescriptorSetLayoutBinding`.
#[repr(C)]
pub(super) struct SetLayoutBinding {
    pub binding: u32,
    pub kind: i32,
    pub count: u32,
    pub stages: u32,
    pub samplers: *const u64,
}

/// `VkDescriptorPoolSize`.
#[repr(C)]
pub(super) struct PoolSize {
    pub kind: i32,
    pub count: u32,
}

/// `VkBufferCopy`.
#[repr(C)]
pub(crate) struct BufferCopy {
    pub from: u64,
    pub to: u64,
    pub size: u64,
}

/// `VkPushConstantRange`.
#[repr(C)]
pub(super) struct PushRange {
    pub stages: u32,
    pub offset: u32,
    pub size: u32,
}

/// `VkDescriptorBufferInfo`.
#[repr(C)]
pub(super) struct BufferPart {
    pub buffer: u64,
    pub offset: u64,
    pub range: u64,
}

/// `VkDescriptorImageInfo`.
#[repr(C)]
pub(super) struct ImageUse {
    pub sampler: u64,
    pub view: u64,
    pub layout: i32,
}

impl ImageBarrier {
    /// A layout change of the whole colour image within one queue family.
    pub fn layout(image: u64, from: i32, to: i32, access: u32) -> Self {
        ImageBarrier {
            dst_access: access,
            from,
            to,
            src_family: QUEUE_FAMILY_IGNORED,
            dst_family: QUEUE_FAMILY_IGNORED,
            image,
            range: Range::FIRST,
            ..Default::default()
        }
    }
}

/// `VkImageSubresourceRange`.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Range {
    pub aspect: u32,
    pub level: u32,
    pub levels: u32,
    pub layer: u32,
    pub layers: u32,
}

impl Range {
    /// The one level and layer of a plain colour image.
    pub const FIRST: Range = Range {
        aspect: ASPECT_COLOR,
        level: 0,
        levels: 1,
        layer: 0,
        layers: 1,
    };
    /// Every level and layer of a colour image.
    pub const WHOLE: Range = Range {
        levels: !0,
        layers: !0,
        ..Range::FIRST
    };
}

/// `VkImageSubresourceLayers`.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Layers {
    pub aspect: u32,
    pub level: u32,
    pub layer: u32,
    pub layers: u32,
}

impl Layers {
    /// The one level and layer of a plain colour image.
    pub const FIRST: Layers = Layers {
        aspect: ASPECT_COLOR,
        level: 0,
        layer: 0,
        layers: 1,
    };
}

/// `VkImageBlit`: each box is its two corners.
#[repr(C)]
pub(crate) struct ImageBlit {
    pub from: Layers,
    pub from_box: [[i32; 3]; 2],
    pub to: Layers,
    pub to_box: [[i32; 3]; 2],
}

/// `VkImageCopy`.
#[repr(C)]
pub(crate) struct ImageCopy {
    pub from: Layers,
    pub from_at: [i32; 3],
    pub to: Layers,
    pub to_at: [i32; 3],
    pub extent: [u32; 3],
}

/// `VkBufferImageCopy`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct BufferImageCopy {
    pub buffer_offset: u64,
    pub row_length: u32,
    pub image_height: u32,
    pub aspect: u32,
    pub level: u32,
    pub layer: u32,
    pub layers: u32,
    pub offset: [i32; 3],
    pub extent: [u32; 3],
}

/// `VkMemoryRequirements`.
#[repr(C)]
#[derive(Default)]
pub(super) struct MemoryRequirements {
    pub size: u64,
    pub alignment: u64,
    pub types: u32,
}

/// `VkImageFormatProperties`.
#[repr(C)]
#[derive(Default)]
pub(super) struct ImageFormatProperties {
    pub extent: [u32; 3],
    pub levels: u32,
    pub layers: u32,
    pub samples: u32,
    pub bytes: u64,
}

/// `VkFormatProperties`.
#[repr(C)]
#[derive(Default)]
pub(super) struct FormatProperties {
    pub linear: u32,
    pub optimal: u32,
    pub buffer: u32,
}

const _: () = {
    assert!(size_of::<SamplerInfo>() == 80);
    assert!(size_of::<ReductionInfo>() == 24);
    assert!(size_of::<BufferViewInfo>() == 56);
    assert!(size_of::<FormatListInfo>() == 32);
    assert!(size_of::<CompressionInfo>() == 32);
    assert!(size_of::<ImageInfo>() == 88);
    assert!(size_of::<ImageFormatProperties>() == 32);
    assert!(size_of::<AllocateInfo>() == 32);
    assert!(size_of::<ImageViewInfo>() == 80);
    assert!(size_of::<ViewUsageInfo>() == 24);
    assert!(size_of::<ImageBarrier>() == 72);
    assert!(size_of::<BufferImageCopy>() == 56);
    assert!(size_of::<BufferInfo>() == 56);
    assert!(size_of::<CommandPoolInfo>() == 24);
    assert!(size_of::<CommandBufferInfo>() == 32);
    assert!(size_of::<FenceInfo>() == 24);
    assert!(size_of::<BeginInfo>() == 32);
    assert!(size_of::<MemoryBarrier>() == 24);
    assert!(size_of::<ImageBlit>() == 80);
    assert!(size_of::<ImageCopy>() == 68);
    assert!(size_of::<SetLayoutInfo>() == 32);
    assert!(size_of::<BindingFlagsInfo>() == 32);
    assert!(size_of::<DescriptorPoolInfo>() == 40);
    assert!(size_of::<SetInfo>() == 40);
    assert!(size_of::<PipelineLayoutInfo>() == 48);
    assert!(size_of::<ShaderInfo>() == 40);
    assert!(size_of::<ShaderStage>() == 48);
    assert!(size_of::<ComputePipelineInfo>() == 96);
    assert!(size_of::<WriteSet>() == 64);
    assert!(size_of::<SetLayoutBinding>() == 24);
};

type Alloc = *const c_void;
type Create<T> = unsafe extern "C" fn(Handle, *const T, Alloc, *mut u64) -> i32;
type Destroy = unsafe extern "C" fn(Handle, u64, Alloc);

/// The Vulkan functions the textures call, from the replay's table once everything that wraps one is in it (the encoder, the
/// pass-end barriers, the descriptor lock). `vkQueueSubmit`, the waits, the present and the pipelines' functions are not
/// among them: the watchdog swaps those while a game runs (`vka_dev.c` `wd_install`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbTexFns {
    pub format_properties: PnVkbFn,
    pub image_format_properties: PnVkbFn,
    pub sparse_format_properties: PnVkbFn,
    pub create_sampler: PnVkbFn,
    pub create_buffer_view: PnVkbFn,
    pub destroy_buffer_view: PnVkbFn,
    pub create_image: PnVkbFn,
    pub destroy_image: PnVkbFn,
    pub image_requirements: PnVkbFn,
    pub allocate_memory: PnVkbFn,
    pub free_memory: PnVkbFn,
    pub bind_image_memory: PnVkbFn,
    pub create_image_view: PnVkbFn,
    pub destroy_image_view: PnVkbFn,
    pub cmd_pipeline_barrier: PnVkbFn,
    pub cmd_copy_buffer_to_image: PnVkbFn,
    pub create_buffer: PnVkbFn,
    pub destroy_buffer: PnVkbFn,
    pub buffer_requirements: PnVkbFn,
    pub bind_buffer_memory: PnVkbFn,
    pub map_memory: PnVkbFn,
    pub unmap_memory: PnVkbFn,
    pub create_command_pool: PnVkbFn,
    pub allocate_command_buffers: PnVkbFn,
    pub create_fence: PnVkbFn,
    pub reset_fences: PnVkbFn,
    pub reset_command_buffer: PnVkbFn,
    pub begin_command_buffer: PnVkbFn,
    pub end_command_buffer: PnVkbFn,
    pub cmd_blit_image: PnVkbFn,
    pub cmd_copy_image: PnVkbFn,
    pub cmd_clear_color_image: PnVkbFn,
    pub cmd_clear_depth_image: PnVkbFn,
    pub cmd_copy_image_to_buffer: PnVkbFn,
    pub create_set_layout: PnVkbFn,
    pub destroy_set_layout: PnVkbFn,
    pub create_pipeline_layout: PnVkbFn,
    pub destroy_pipeline_layout: PnVkbFn,
    pub create_shader: PnVkbFn,
    pub destroy_shader: PnVkbFn,
    pub destroy_pipeline: PnVkbFn,
    pub update_sets: PnVkbFn,
    pub cmd_bind_pipeline: PnVkbFn,
    pub cmd_bind_sets: PnVkbFn,
    pub cmd_push_constants: PnVkbFn,
    pub cmd_dispatch: PnVkbFn,
    pub create_descriptor_pool: PnVkbFn,
    pub allocate_sets: PnVkbFn,
    pub cmd_copy_buffer: PnVkbFn,
    pub cmd_fill_buffer: PnVkbFn,
    /// Null: descriptors are not pushed on this device.
    pub cmd_push_set: PnVkbFn,
}

macro_rules! functions {
    ($($name:ident: $type:ty,)*) => {
        /// [`PnVkbTexFns`] with their types.
        #[derive(Clone, Copy)]
        pub(super) struct Vk {
            $(pub $name: $type,)*
        }

        impl Vk {
            /// None when one is missing.
            ///
            /// # Safety
            ///
            /// Each is the Vulkan function it is named after.
            pub unsafe fn load(f: &PnVkbTexFns) -> Option<Self> {
                Some(Vk {
                    // SAFETY: as documented; function pointers of the C ABI.
                    $($name: unsafe { std::mem::transmute::<unsafe extern "C" fn(), $type>(f.$name?) },)*
                })
            }
        }
    };
}

functions!(
    format_properties: unsafe extern "C" fn(Handle, i32, *mut FormatProperties),
    image_format_properties: unsafe extern "C" fn(Handle, i32, i32, i32, u32, u32, *mut ImageFormatProperties) -> i32,
    sparse_format_properties: unsafe extern "C" fn(Handle, i32, i32, u32, u32, i32, *mut u32, *mut c_void),
    create_sampler: Create<SamplerInfo>,
    create_buffer_view: Create<BufferViewInfo>,
    destroy_buffer_view: Destroy,
    create_image: Create<ImageInfo>,
    destroy_image: Destroy,
    image_requirements: unsafe extern "C" fn(Handle, u64, *mut MemoryRequirements),
    allocate_memory: Create<AllocateInfo>,
    free_memory: Destroy,
    bind_image_memory: unsafe extern "C" fn(Handle, u64, u64, u64) -> i32,
    create_image_view: Create<ImageViewInfo>,
    destroy_image_view: Destroy,
    cmd_pipeline_barrier: unsafe extern "C" fn(
        Handle,
        u32,
        u32,
        u32,
        u32,
        *const c_void,
        u32,
        *const c_void,
        u32,
        *const ImageBarrier,
    ),
    cmd_copy_buffer_to_image: unsafe extern "C" fn(Handle, u64, u64, i32, u32, *const BufferImageCopy),
    create_buffer: Create<BufferInfo>,
    destroy_buffer: Destroy,
    buffer_requirements: unsafe extern "C" fn(Handle, u64, *mut MemoryRequirements),
    bind_buffer_memory: unsafe extern "C" fn(Handle, u64, u64, u64) -> i32,
    map_memory: unsafe extern "C" fn(Handle, u64, u64, u64, u32, *mut *mut c_void) -> i32,
    unmap_memory: unsafe extern "C" fn(Handle, u64),
    create_command_pool: Create<CommandPoolInfo>,
    allocate_command_buffers: unsafe extern "C" fn(Handle, *const CommandBufferInfo, *mut Handle) -> i32,
    create_fence: Create<FenceInfo>,
    reset_fences: unsafe extern "C" fn(Handle, u32, *const u64) -> i32,
    reset_command_buffer: unsafe extern "C" fn(Handle, u32) -> i32,
    begin_command_buffer: unsafe extern "C" fn(Handle, *const BeginInfo) -> i32,
    end_command_buffer: unsafe extern "C" fn(Handle) -> i32,
    cmd_blit_image: unsafe extern "C" fn(Handle, u64, i32, u64, i32, u32, *const ImageBlit, i32),
    cmd_copy_image: unsafe extern "C" fn(Handle, u64, i32, u64, i32, u32, *const ImageCopy),
    cmd_clear_color_image: unsafe extern "C" fn(Handle, u64, i32, *const [u32; 4], u32, *const Range),
    cmd_clear_depth_image: unsafe extern "C" fn(Handle, u64, i32, *const c_void, u32, *const Range),
    cmd_copy_image_to_buffer: unsafe extern "C" fn(Handle, u64, i32, u64, u32, *const BufferImageCopy),
    create_set_layout: Create<SetLayoutInfo>,
    destroy_set_layout: Destroy,
    create_pipeline_layout: Create<PipelineLayoutInfo>,
    destroy_pipeline_layout: Destroy,
    create_shader: Create<ShaderInfo>,
    destroy_shader: Destroy,
    destroy_pipeline: Destroy,
    update_sets: unsafe extern "C" fn(Handle, u32, *const WriteSet, u32, *const c_void),
    cmd_bind_pipeline: unsafe extern "C" fn(Handle, i32, u64),
    cmd_bind_sets: unsafe extern "C" fn(Handle, i32, u64, u32, u32, *const u64, u32, *const u32),
    cmd_push_constants: unsafe extern "C" fn(Handle, u64, u32, u32, u32, *const c_void),
    cmd_dispatch: unsafe extern "C" fn(Handle, u32, u32, u32),
    create_descriptor_pool: Create<DescriptorPoolInfo>,
    allocate_sets: unsafe extern "C" fn(Handle, *const SetInfo, *mut u64) -> i32,
    cmd_copy_buffer: unsafe extern "C" fn(Handle, u64, u64, u32, *const BufferCopy),
    cmd_fill_buffer: unsafe extern "C" fn(Handle, u64, u64, u64, u32),
);

impl Vk {
    /// What `create` makes, or its `VkResult`.
    pub fn make<T>(device: Handle, create: Create<T>, info: &T) -> Result<u64, i32> {
        let mut made = 0;
        // SAFETY: a creation function of the device, its own info and room for one handle.
        match unsafe { create(device, info, null(), &mut made) } {
            0 => Ok(made),
            r => Err(r),
        }
    }
}

/// `VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER`.
pub(crate) const UNIFORM_BUFFER: i32 = 6;

/// A `VkWriteDescriptorSet` of one descriptor as values that can be compared.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DescriptorWords {
    pub binding: u32,
    pub element: u32,
    pub kind: i32,
    /// The buffer, offset and range, the sampler, view and layout, or the texel buffer's view.
    pub values: [u64; 3],
}

/// `n` `VkWriteDescriptorSet` of one descriptor each.
///
/// # Safety
///
/// `writes` is null or holds them, with what they point to.
pub(crate) unsafe fn descriptor_words(writes: *const c_void, n: u32) -> Vec<DescriptorWords> {
    if writes.is_null() {
        return Vec::new();
    }
    // SAFETY: as documented.
    let writes = unsafe { std::slice::from_raw_parts(writes.cast::<WriteSet>(), n as usize) };
    let words = |w: &WriteSet| {
        // SAFETY: as documented; each is null or one descriptor.
        let (buffer, image, texels) = unsafe {
            (
                w.buffers.as_ref(),
                w.images.as_ref(),
                w.texel_views.as_ref(),
            )
        };
        let values = match (buffer, image, texels) {
            (Some(b), ..) => [b.buffer, b.offset, b.range],
            (_, Some(i), _) => [i.sampler, i.view, i.layout as u64],
            (.., Some(view)) => [*view, 0, 0],
            _ => [0; 3],
        };
        DescriptorWords {
            binding: w.binding,
            element: w.element,
            kind: w.kind,
            values,
        }
    };
    writes.iter().map(words).collect()
}

/// The bytes the buffer descriptor of write `i` spans; none when it is no buffer's.
///
/// # Safety
///
/// `writes` holds more than `i` `VkWriteDescriptorSet` of one descriptor each, with what they point to.
pub(crate) unsafe fn buffer_range(writes: *const c_void, i: usize) -> Option<u64> {
    // SAFETY: as documented.
    unsafe {
        let w = &*writes.cast::<WriteSet>().add(i);
        w.buffers.as_ref().map(|b| b.range)
    }
}

/// Has the buffer descriptor of write `i` cover the same bytes at another place; false when it is no buffer's.
///
/// # Safety
///
/// As [`set_image`].
pub(crate) unsafe fn set_buffer(writes: *mut c_void, i: usize, buffer: u64, offset: u64) -> bool {
    // SAFETY: as documented.
    unsafe {
        let part = (*writes.cast::<WriteSet>().add(i)).buffers.cast_mut();
        if part.is_null() {
            return false;
        }
        (*part).buffer = buffer;
        (*part).offset = offset;
    }
    true
}

/// Puts another sampler and view into the image descriptor of write `i`; false when it is no image's.
///
/// # Safety
///
/// As [`buffer_range`], and what the write points to is the caller's to change.
pub(crate) unsafe fn set_image(writes: *mut c_void, i: usize, sampler: u64, view: u64) -> bool {
    // SAFETY: as documented.
    unsafe {
        let image = (*writes.cast::<WriteSet>().add(i)).images.cast_mut();
        if image.is_null() {
            return false;
        }
        (*image).sampler = sampler;
        (*image).view = view;
    }
    true
}

/// `vkCmdPushDescriptorSetKHR`.
pub(super) type PushSet = unsafe extern "C" fn(Handle, i32, u64, u32, u32, *const WriteSet);

/// # Safety
///
/// `f` is null or that function.
pub(super) unsafe fn push_set(f: PnVkbFn) -> Option<PushSet> {
    // SAFETY: as documented; function pointers of the C ABI.
    f.map(|f| unsafe { std::mem::transmute::<unsafe extern "C" fn(), PushSet>(f) })
}
