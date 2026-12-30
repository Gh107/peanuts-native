// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Vulkan as the replay calls it: its table's functions, with what it put around the driver's (the watchdog, the counted
//! allocations). Each is looked up at its call, as what is around one can change; nothing here is on the draw path.
#![allow(non_snake_case)] // Vulkan's names

pub(crate) use crate::texture::vk::*;
use std::ffi::{CStr, c_char, c_void};

pub(super) type Handle = *mut c_void;
type Alloc = *const c_void;

pub(super) const LAYOUT_GENERAL: i32 = 1;
pub(super) const ASPECT_COLOR: u32 = 1;
pub(super) const VIEW_3D: i32 = 2;
pub(super) const VIEW_2D_ARRAY: i32 = 5;
pub(super) const BIND_COMPUTE: i32 = 1;
pub(super) const STAGE_COMPUTE_SHADER: u32 = 0x20;

unsafe extern "C" {
    // vka_dev.c
    fn vka_fn(name: *const c_char) -> *mut c_void;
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
    vkGetPhysicalDeviceFeatures2(physical: Handle, out: *mut Features);
    vkCreateDescriptorSetLayout(device: Handle, info: *const SetLayoutInfo, a: Alloc, out: *mut u64) -> i32;
    vkCreatePipelineLayout(device: Handle, info: *const PipelineLayoutInfo, a: Alloc, out: *mut u64) -> i32;
    vkCreateShaderModule(device: Handle, info: *const ShaderInfo, a: Alloc, out: *mut u64) -> i32;
    vkDestroyShaderModule(device: Handle, module: u64, a: Alloc);
    vkCreateComputePipelines(device: Handle, cache: u64, n: u32, info: *const ComputePipelineInfo, a: Alloc, out: *mut u64) -> i32;
    vkCmdBindPipeline(cmd: Handle, point: i32, pipeline: u64);
    vkCmdPushDescriptorSetKHR(cmd: Handle, point: i32, layout: u64, set: u32, n: u32, writes: *const WriteSet);
    vkCmdPushConstants(cmd: Handle, layout: u64, stages: u32, offset: u32, size: u32, bytes: *const c_void);
    vkCmdDispatch(cmd: Handle, x: u32, y: u32, z: u32);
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
