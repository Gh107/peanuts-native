// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the readiness probe and the replay read off a physical device before making one, decided here so the three
//! places that asked the same questions in C (the replay's device, the readiness report, the HAL probe) agree:
//! which queue family the replay runs on, whether an extension list is whole, and which of the extensions the probes
//! look at the device has (a KHR name or its EXT predecessor counting as one).

use core::ffi::{CStr, c_void};

/// No queue family can run the replay.
pub const PN_HAL_NO_QUEUE: u32 = u32::MAX;
const QUEUE_GRAPHICS: u32 = 0x1;
const QUEUE_COMPUTE: u32 = 0x2;
const QUEUE_TRANSFER: u32 = 0x4;
const QUEUE_SPARSE: u32 = 0x8;
/// `sizeof(VkQueueFamilyProperties)`: queueFlags first.
const QUEUE_PROPS_SIZE: usize = 24;
/// `sizeof(VkExtensionProperties)`: the name (256 chars), then specVersion.
const EXT_PROPS_SIZE: usize = 260;
const EXT_NAME_SIZE: usize = 256;
const VK_SUCCESS: i32 = 0;

/// The first family with both graphics and compute, which the replay records everything on.
pub fn queue_family(flags: impl IntoIterator<Item = u32>) -> Option<u32> {
    let gc = QUEUE_GRAPHICS | QUEUE_COMPUTE;
    flags
        .into_iter()
        .position(|f| f & gc == gc)
        .map(|i| i as u32)
}

/// The `queueFlags` of each family.
///
/// # Safety
/// `props` must point to `n` readable `VkQueueFamilyProperties`, for as long as the iterator lives.
unsafe fn family_flags(props: *const c_void, n: u32) -> impl Iterator<Item = u32> {
    let base = props.cast::<u8>();
    // SAFETY: `n` structures of QUEUE_PROPS_SIZE bytes per contract; queueFlags is the first u32 of each.
    (0..n as usize).map(move |i| unsafe {
        base.add(i * QUEUE_PROPS_SIZE)
            .cast::<u32>()
            .read_unaligned()
    })
}

/// C ABI of [`queue_family`] over a `VkQueueFamilyProperties` array; [`PN_HAL_NO_QUEUE`] for none (also for null).
///
/// # Safety
/// `props` must be null or point to `n` readable `VkQueueFamilyProperties`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_queue_family(props: *const c_void, n: u32) -> u32 {
    if props.is_null() {
        return PN_HAL_NO_QUEUE;
    }
    // SAFETY: as the caller's.
    queue_family(unsafe { family_flags(props, n) }).unwrap_or(PN_HAL_NO_QUEUE)
}

/// The first family that runs no commands: sparse binding and nothing else. Turnip has one where the kernel binds sparse
/// memory, and takes presents on it. Qualcomm's driver has one too, not tried yet.
///
/// Generated frames are presented there. Android's `queueBuffer` hands an image over and then waits until the one before
/// it is done on the GPU ("Throttling EGL Production", Vulkan windows too): with generated frames that is their whole
/// GPU work, and on the replay's queue nobody could submit meanwhile. On a queue of its own the wait holds up nobody. A
/// second queue that shares the replay's kernel context would not do: Turnip's fence for a present holds the last work
/// of its queue as well, so the image would be done only with the next game frame.
pub fn present_family(flags: impl IntoIterator<Item = u32>) -> Option<u32> {
    let commands = QUEUE_GRAPHICS | QUEUE_COMPUTE | QUEUE_TRANSFER;
    flags
        .into_iter()
        .position(|f| f & commands == 0 && f & QUEUE_SPARSE != 0)
        .map(|i| i as u32)
}

/// The family to make a present queue on, asked before the device is made: `family` when `DM_VK_PRESENT_QUEUE` is set
/// (`ask` 1) or left to the driver's default (`ask` negative), else [`PN_HAL_NO_QUEUE`].
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_present_queue(family: u32, ask: i32, driver_default: bool) -> u32 {
    if ask > 0 || (ask < 0 && driver_default) {
        family
    } else {
        PN_HAL_NO_QUEUE
    }
}

/// C ABI of [`present_family`] over a `VkQueueFamilyProperties` array; [`PN_HAL_NO_QUEUE`] for none (also for null).
///
/// # Safety
/// `props` must be null or point to `n` readable `VkQueueFamilyProperties`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_present_family(props: *const c_void, n: u32) -> u32 {
    if props.is_null() {
        return PN_HAL_NO_QUEUE;
    }
    // SAFETY: as the caller's.
    present_family(unsafe { family_flags(props, n) }).unwrap_or(PN_HAL_NO_QUEUE)
}

/// A list read with the two-call Vulkan idiom is whole only when both calls returned VK_SUCCESS (VK_INCOMPLETE: it
/// grew between them, an error: nothing to trust).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_list_complete(count_result: i32, fill_result: i32) -> bool {
    count_result == VK_SUCCESS && fill_result == VK_SUCCESS
}

/// The device extensions the HAL probe looks at (1 = present; a KHR extension or its EXT predecessor counts as one).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnHalDevExts {
    pub mesh: i32,
    pub placed: i32,
    pub map2: i32,
    pub fd: i32,
    pub bda: i32,
    pub drv: i32,
    pub vin: i32,
    pub rob: i32,
    pub i8: i32,
    pub div: i32,
    pub gpl: i32,
    pub push: i32,
    pub sub_ctrl: i32,
    pub ahb: i32,
}

/// Which of the probe's extensions are among `names`.
pub fn dev_exts<'a>(names: impl IntoIterator<Item = &'a str> + Clone) -> PnHalDevExts {
    let has = |n: &str| i32::from(names.clone().into_iter().any(|x| x == n));
    let either = |a: &str, b: &str| has(a) | has(b);
    PnHalDevExts {
        mesh: has("VK_EXT_mesh_shader"),
        placed: has("VK_EXT_map_memory_placed"),
        map2: has("VK_KHR_map_memory2"),
        fd: has("VK_KHR_external_memory_fd"),
        bda: has("VK_KHR_buffer_device_address"),
        drv: has("VK_KHR_driver_properties"),
        vin: has("VK_EXT_vertex_input_dynamic_state"),
        rob: either("VK_KHR_robustness2", "VK_EXT_robustness2"),
        i8: either("VK_KHR_index_type_uint8", "VK_EXT_index_type_uint8"),
        div: either(
            "VK_KHR_vertex_attribute_divisor",
            "VK_EXT_vertex_attribute_divisor",
        ),
        gpl: has("VK_EXT_graphics_pipeline_library"),
        push: has("VK_KHR_push_descriptor"),
        sub_ctrl: has("VK_EXT_subgroup_size_control"),
        ahb: has("VK_ANDROID_external_memory_android_hardware_buffer")
            & has("VK_EXT_queue_family_foreign"),
    }
}

/// C ABI of [`dev_exts`] over a `VkExtensionProperties` array (all 0 for null).
///
/// # Safety
/// `props` must be null or point to `n` readable `VkExtensionProperties`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_dev_exts(props: *const c_void, n: u32) -> PnHalDevExts {
    if props.is_null() {
        return PnHalDevExts::default();
    }
    let base = props.cast::<u8>();
    let names: Vec<&str> = (0..n as usize)
        .filter_map(|i| {
            // SAFETY: `n` structures of EXT_PROPS_SIZE bytes per contract; the name is its first 256 bytes.
            let name =
                unsafe { core::slice::from_raw_parts(base.add(i * EXT_PROPS_SIZE), EXT_NAME_SIZE) };
            CStr::from_bytes_until_nul(name).ok()?.to_str().ok()
        })
        .collect();
    dev_exts(names.iter().copied())
}
