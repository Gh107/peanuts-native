// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Vulkan as the replay calls it: its table's functions, with what it put around the driver's (the watchdog, the counted
//! allocations). Each is looked up at its call, as what is around one can change; nothing here is on the draw
//! path (FSR 3.1 records a few dozen a frame).
#![allow(non_snake_case, clippy::too_many_arguments)] // Vulkan's names and signatures

use crate::memory::vk::SubmitInfo;
pub(crate) use crate::texture::vk::*;
use std::ffi::{CStr, c_char, c_void};
use std::ptr::null;

pub(super) type Handle = *mut c_void;
type Alloc = *const c_void;

pub(super) const DEVICE_LOST: i32 = -4;
pub(super) const LAYOUT_GENERAL: i32 = 1;
pub(super) const ONE_TIME_SUBMIT: u32 = 1;
pub(super) const BUFFER_TRANSFER_SRC: u32 = 1;
pub(super) const BUFFER_TRANSFER_DST: u32 = 2;
/// Host-visible and coherent.
pub(super) const HOST_MEMORY: u32 = 2 | 4;
pub(super) const MEMORY_HOST_CACHED: u32 = 8;
pub(super) const STAGE_ALL: u32 = 0x1_0000;
pub(super) const STAGE_HOST: u32 = 0x4000;
pub(super) const ACCESS_HOST_READ: u32 = 0x2000;
pub(super) const ACCESS_MEMORY_WRITE: u32 = 0x1_0000;
pub(super) const ASPECT_COLOR: u32 = 1;
pub(super) const VIEW_3D: i32 = 2;
pub(super) const VIEW_2D_ARRAY: i32 = 5;
pub(super) const BIND_COMPUTE: i32 = 1;
pub(super) const STAGE_COMPUTE_SHADER: u32 = 0x20;

unsafe extern "C" {
    // vka_dev.c
    pub(super) fn vka_fn(name: *const c_char) -> *mut c_void;
}

macro_rules! functions {
    ($($name:ident($($arg:ident: $type:ty),*) $(-> $ret:ty)?;)*) => {$(
        /// # Safety
        ///
        /// As Vulkan asks of its caller; the device is made.
        pub(super) unsafe fn $name($($arg: $type),*) $(-> $ret)? {
            const NAME: &CStr = match CStr::from_bytes_with_nul(concat!(stringify!($name), "\0").as_bytes()) {
                Ok(name) => name,
                Err(_) => panic!(),
            };
            // SAFETY: the table has the function Vulkan gives this name and type, or null.
            let f = unsafe {
                std::mem::transmute::<*mut c_void, Option<unsafe extern "C" fn($($type),*) $(-> $ret)?>>(vka_fn(NAME.as_ptr()))
            };
            // SAFETY: the caller's arguments.
            unsafe { f.expect(stringify!($name))($($arg),*) }
        }
    )*};
}

functions! {
    vkGetPhysicalDeviceProperties2(physical: Handle, properties: *mut c_void);
    vkCreateSampler(device: Handle, info: *const SamplerInfo, a: Alloc, out: *mut u64) -> i32;
    vkDestroySampler(device: Handle, sampler: u64, a: Alloc);
    vkDestroyPipeline(device: Handle, pipeline: u64, a: Alloc);
    vkDestroyPipelineLayout(device: Handle, layout: u64, a: Alloc);
    vkDestroyDescriptorSetLayout(device: Handle, layout: u64, a: Alloc);
    vkCmdClearColorImage(cmd: Handle, image: u64, layout: i32, color: *const [f32; 4], n: u32, range: *const Range);
    vkCmdBlitImage(cmd: Handle, src: u64, from: i32, dst: u64, to: i32, n: u32, regions: *const ImageBlit, filter: i32);
    vkCmdCopyImage(cmd: Handle, src: u64, from: i32, dst: u64, to: i32, n: u32, regions: *const ImageCopy);
    vkCreateCommandPool(device: Handle, info: *const CommandPoolInfo, a: Alloc, out: *mut u64) -> i32;
    vkAllocateCommandBuffers(device: Handle, info: *const CommandBufferInfo, out: *mut Handle) -> i32;
    vkResetCommandBuffer(cmd: Handle, flags: u32) -> i32;
    vkBeginCommandBuffer(cmd: Handle, info: *const BeginInfo) -> i32;
    vkEndCommandBuffer(cmd: Handle) -> i32;
    vkQueueSubmit(queue: Handle, n: u32, info: *const SubmitInfo, fence: u64) -> i32;
    vkCmdFillBuffer(cmd: Handle, buffer: u64, offset: u64, size: u64, word: u32);
    vkCreateFence(device: Handle, info: *const FenceInfo, a: Alloc, out: *mut u64) -> i32;
    vkDestroyFence(device: Handle, fence: u64, a: Alloc);
    vkWaitForFences(device: Handle, n: u32, fences: *const u64, all: u32, ns: u64) -> i32;
    vkCreateBuffer(device: Handle, info: *const BufferInfo, a: Alloc, out: *mut u64) -> i32;
    vkDestroyBuffer(device: Handle, buffer: u64, a: Alloc);
    vkGetBufferMemoryRequirements(device: Handle, buffer: u64, out: *mut MemoryRequirements);
    vkAllocateMemory(device: Handle, info: *const AllocateInfo, a: Alloc, out: *mut u64) -> i32;
    vkFreeMemory(device: Handle, memory: u64, a: Alloc);
    vkBindBufferMemory(device: Handle, buffer: u64, memory: u64, offset: u64) -> i32;
    vkMapMemory(device: Handle, memory: u64, offset: u64, size: u64, flags: u32, out: *mut *mut c_void) -> i32;
    vkCmdPipelineBarrier(cmd: Handle, from: u32, to: u32, flags: u32, n: u32, memory: *const MemoryBarrier, buffers: u32, b: *const c_void, images: u32, i: *const c_void);
    vkCmdCopyBufferToImage(cmd: Handle, buffer: u64, image: u64, layout: i32, n: u32, copies: *const BufferImageCopy);
    vkCmdCopyImageToBuffer(cmd: Handle, image: u64, layout: i32, buffer: u64, n: u32, copies: *const BufferImageCopy);
    vkDestroyCommandPool(device: Handle, pool: u64, a: Alloc);
    vkCreateImage(device: Handle, info: *const ImageInfo, a: Alloc, out: *mut u64) -> i32;
    vkDestroyImage(device: Handle, image: u64, a: Alloc);
    vkGetImageMemoryRequirements(device: Handle, image: u64, out: *mut MemoryRequirements);
    vkBindImageMemory(device: Handle, image: u64, memory: u64, offset: u64) -> i32;
    vkCreateImageView(device: Handle, info: *const ImageViewInfo, a: Alloc, out: *mut u64) -> i32;
    vkDestroyImageView(device: Handle, view: u64, a: Alloc);
    vkGetPhysicalDeviceFormatProperties(physical: Handle, format: i32, out: *mut FormatProperties);
    vkGetDeviceProcAddr(device: Handle, name: *const c_char) -> *mut c_void;
    vkGetPhysicalDeviceFeatures2(physical: Handle, out: *mut Features);
    vkCreateDescriptorSetLayout(device: Handle, info: *const SetLayoutInfo, a: Alloc, out: *mut u64) -> i32;
    vkCreatePipelineLayout(device: Handle, info: *const PipelineLayoutInfo, a: Alloc, out: *mut u64) -> i32;
    vkCreateShaderModule(device: Handle, info: *const ShaderInfo, a: Alloc, out: *mut u64) -> i32;
    vkDestroyShaderModule(device: Handle, module: u64, a: Alloc);
    vkCreateComputePipelines(device: Handle, cache: u64, n: u32, info: *const ComputePipelineInfo, a: Alloc, out: *mut u64) -> i32;
    vkCmdBindPipeline(cmd: Handle, point: i32, pipeline: u64);
    vkUpdateDescriptorSets(device: Handle, nw: u32, writes: *const WriteSet, nc: u32, copies: *const c_void);
    vkCmdBindDescriptorSets(cmd: Handle, point: i32, layout: u64, first: u32, n: u32, sets: *const u64, ndyn: u32, dyn_off: *const u32);
    vkCmdPushDescriptorSetKHR(cmd: Handle, point: i32, layout: u64, set: u32, n: u32, writes: *const WriteSet);
    vkCmdPushConstants(cmd: Handle, layout: u64, stages: u32, offset: u32, size: u32, bytes: *const c_void);
    vkCmdDispatch(cmd: Handle, x: u32, y: u32, z: u32);
    vkCmdDispatchIndirect(cmd: Handle, buffer: u64, offset: u64);
    vkCmdCopyBuffer(cmd: Handle, src: u64, dst: u64, n: u32, regions: *const BufferCopy);
}

/// What was written by then is there for the CPU to read.
///
/// # Safety
///
/// `cmd` is being recorded.
pub(super) unsafe fn to_host(cmd: Handle, from: u32, written: u32) {
    let b = MemoryBarrier {
        src_access: written,
        dst_access: ACCESS_HOST_READ,
        ..Default::default()
    };
    // SAFETY: the caller's.
    unsafe { vkCmdPipelineBarrier(cmd, from, STAGE_HOST, 0, 1, &b, 0, null(), 0, null()) }
}

pub(super) const LOAD_OP_LOAD: i32 = 0;
pub(super) const LOAD_OP_DONT_CARE: i32 = 2;
pub(super) const STORE_OP_STORE: i32 = 0;
pub(super) const STORE_OP_DONT_CARE: i32 = 1;
pub(super) const STORE_OP_NONE: i32 = 1_000_301_000;

/// `VkRenderingAttachmentInfo`
#[repr(C)]
pub(super) struct RenderingAttachment {
    pub stype: i32,
    pub next: *const c_void,
    pub view: u64,
    pub layout: i32,
    pub resolve_mode: u32,
    pub resolve_view: u64,
    pub resolve_layout: i32,
    pub load_op: i32,
    pub store_op: i32,
    pub clear: [u32; 4],
}

/// `VkPhysicalDeviceFeatures2`
#[repr(C)]
pub(super) struct Features {
    pub stype: i32,
    pub next: *mut c_void,
    /// `VkPhysicalDeviceFeatures`, a word each, in its order.
    pub features: [u32; 55],
}

pub(super) const OCCLUSION_QUERY_PRECISE: usize = 23;
pub(super) const STORAGE_IMAGE_EXTENDED_FORMATS: usize = 29;
pub(super) const STORAGE_IMAGE_WRITE_ANY: usize = 32;
pub(super) const SHADER_CLIP_DISTANCE: usize = 37;

/// The features of the replay's device.
pub(super) fn features() -> [u32; 55] {
    let mut f = Features {
        stype: 1_000_059_000,
        next: std::ptr::null_mut(),
        features: [0; 55],
    };
    // SAFETY: the device is made, and there is room for the answer.
    unsafe { vkGetPhysicalDeviceFeatures2(super::replay::vka_replay_device().physical, &mut f) };
    f.features
}

/// Whether shaders of the replay's device may compute with 16-bit floats.
pub(super) fn shader_float16() -> bool {
    use super::readiness::answers::{Answer, FEATURES_12};
    let mut said = Answer::new(FEATURES_12);
    let mut f = Features {
        stype: 1_000_059_000,
        next: said.structure(),
        features: [0; 55],
    };
    // SAFETY: the device is made, and there is room for both answers.
    unsafe { vkGetPhysicalDeviceFeatures2(super::replay::vka_replay_device().physical, &mut f) };
    said.on("shaderFloat16")
}
