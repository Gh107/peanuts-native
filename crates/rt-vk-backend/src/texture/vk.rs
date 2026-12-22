// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The part of Vulkan the textures use: `vulkan_core.h`'s structures and numbers, and the device's functions as the
//! replay's own table holds them (`vka.h` `vk`), with everything it put around the driver's.

use std::ffi::c_void;
use std::ptr::null;

/// A Vulkan function without its type (`PFN_vkVoidFunction`).
pub type PnVkbFn = Option<unsafe extern "C" fn()>;

/// A dispatchable handle: `VkDevice`, `VkPhysicalDevice`, `VkCommandBuffer`. The others are 64-bit numbers here.
pub(super) type Handle = *mut c_void;

pub(super) const LAYOUT_UNDEFINED: i32 = 0;
pub(super) const LAYOUT_GENERAL: i32 = 1;
pub(super) const ASPECT_COLOR: u32 = 1;
pub(super) const OUT_OF_DEVICE_MEMORY: i32 = -2;
pub(super) const MEMORY_DEVICE_LOCAL: u32 = 1;
pub(super) const FEATURE_UNIFORM_TEXEL_BUFFER: u32 = 0x8;
pub(super) const FEATURE_STORAGE_TEXEL_BUFFER: u32 = 0x10;
pub(super) const STAGE_TOP_OF_PIPE: u32 = 1;
pub(super) const STAGE_TRANSFER: u32 = 0x1000;
pub(super) const ACCESS_TRANSFER_WRITE: u32 = 0x1000;
pub(super) const IMAGE_MUTABLE_FORMAT: u32 = 8;
pub(super) const USAGE_TRANSFER_DST: u32 = 2;
pub(super) const USAGE_SAMPLED: u32 = 4;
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
}

/// `VkBufferImageCopy`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct BufferImageCopy {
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
    assert!(size_of::<ImageInfo>() == 88);
    assert!(size_of::<AllocateInfo>() == 32);
    assert!(size_of::<ImageViewInfo>() == 80);
    assert!(size_of::<ImageBarrier>() == 72);
    assert!(size_of::<BufferImageCopy>() == 56);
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
