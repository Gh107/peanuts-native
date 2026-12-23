// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The queue frame generation presents on, and the device made with it (`DM_VK_PRESENT_QUEUE`).
//!
//! Android's `queueBuffer` hands an image over and then waits until the one before it is done on the GPU ("Throttling
//! EGL Production", Vulkan windows too): with generated frames that is their whole GPU work, and on the replay's queue
//! nobody could submit meanwhile. On a queue of its own the wait holds up nobody.

use super::device_facts::{PN_HAL_NO_QUEUE, family_props};
use core::ffi::c_void;
use core::ptr::null;

const QUEUE_COMMANDS: u32 = 0x1 | 0x2 | 0x4; // graphics, compute, transfer
const QUEUE_SPARSE: u32 = 0x8;

/// Family and index of the queue to present on beside the replay's (queue 0 of family `replay`), of families given as
/// (`queueFlags`, `queueCount`).
///
/// A second queue of the replay's family where there is one (Qualcomm's driver has three): the images stay in their
/// family. Else a family that runs no commands, sparse binding and nothing else (Turnip, where the kernel binds sparse
/// memory). A family with commands of its own is not taken: nobody asked yet whether it presents.
///
/// Turnip's fence for a present also holds the last work of its queue, so a second queue has to have its own kernel
/// context there. It has (one per `VkQueue`), except for the second queue Mesa can be told to pretend per application.
pub fn pick(families: &[(u32, u32)], replay: u32) -> Option<(u32, u32)> {
    if families.get(replay as usize).is_some_and(|f| f.1 > 1) {
        return Some((replay, 1));
    }
    let sparse = |f: &(u32, u32)| f.0 & QUEUE_COMMANDS == 0 && f.0 & QUEUE_SPARSE != 0 && f.1 > 0;
    families.iter().position(sparse).map(|i| (i as u32, 0))
}

/// C ABI of [`pick`] over a `VkQueueFamilyProperties` array. The family goes to `family`, [`PN_HAL_NO_QUEUE`] for none
/// (also for null), its queue's index to `index`.
///
/// # Safety
/// `props` must be null or point to `n` readable `VkQueueFamilyProperties`; `family` and `index` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_present_queue(
    props: *const c_void,
    n: u32,
    replay: u32,
    family: *mut u32,
    index: *mut u32,
) {
    let families: Vec<(u32, u32)> = if props.is_null() {
        Vec::new()
    } else {
        // SAFETY: as the caller's.
        unsafe { family_props(props, n) }.collect()
    };
    let (f, i) = pick(&families, replay).unwrap_or((PN_HAL_NO_QUEUE, 0));
    // SAFETY: as the caller's.
    unsafe {
        family.write(f);
        index.write(i);
    }
}

/// `VkDeviceQueueCreateInfo`
#[repr(C)]
#[derive(Clone, Copy)]
struct QueueInfo {
    kind: i32,
    next: *const c_void,
    flags: u32,
    family: u32,
    count: u32,
    priorities: *const f32,
}

/// `VkDeviceCreateInfo`
#[repr(C)]
#[derive(Clone, Copy)]
struct DeviceInfo {
    kind: i32,
    next: *const c_void,
    flags: u32,
    queue_infos: u32,
    queues: *const QueueInfo,
    layers: u32,
    layer_names: *const c_void,
    extensions: u32,
    extension_names: *const c_void,
    features: *const c_void,
}

/// `vkCreateDevice`; handles are pointers.
pub type PnHalCreateDevice =
    unsafe extern "C" fn(*mut c_void, *const c_void, *const c_void, *mut *mut c_void) -> i32;

/// Makes the device: `info` is a `VkDeviceCreateInfo` whose queues are filled in here, the replay's (queue 0 of family
/// `replay`) and the one to present on (`family`, `index`: [`pn_hal_present_queue`]).
///
/// The second one only when `DM_VK_PRESENT_QUEUE` is set (`ask` 1) or left to the driver's default (`ask` negative). No
/// game may fail to start for it: a driver that refuses it makes the device without, and `refused` gets its error.
/// `family` is [`PN_HAL_NO_QUEUE`] afterwards when there is no such queue. Returns the driver's result.
///
/// # Safety
/// `create` must be the instance's `vkCreateDevice` for `gpu`, `info` a valid `VkDeviceCreateInfo` but for its queues;
/// `family`, `refused` and `device` must be writable, `family` readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_create_device(
    create: PnHalCreateDevice,
    gpu: *mut c_void,
    info: *const c_void,
    replay: u32,
    family: *mut u32,
    index: u32,
    ask: i32,
    driver_default: bool,
    refused: *mut i32,
    device: *mut *mut c_void,
) -> i32 {
    let priorities = [1.0f32; 2];
    let queue = |family, count| QueueInfo {
        kind: 2, // VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO
        next: null(),
        flags: 0,
        family,
        count,
        priorities: priorities.as_ptr(),
    };
    // SAFETY: as the caller's; the queues outlive each call.
    unsafe {
        let base = info.cast::<DeviceInfo>().read();
        let make = |queues: &[QueueInfo]| {
            let info = DeviceInfo {
                queue_infos: queues.len() as u32,
                queues: queues.as_ptr(),
                ..base
            };
            create(gpu, (&raw const info).cast(), null(), device)
        };
        refused.write(0);
        let second = family.read();
        if second != PN_HAL_NO_QUEUE && (ask > 0 || (ask < 0 && driver_default)) {
            let r = if second == replay {
                make(&[queue(replay, index + 1)])
            } else {
                make(&[queue(replay, 1), queue(second, index + 1)])
            };
            if r == 0 {
                return 0;
            }
            refused.write(r);
        }
        family.write(PN_HAL_NO_QUEUE);
        make(&[queue(replay, 1)])
    }
}
