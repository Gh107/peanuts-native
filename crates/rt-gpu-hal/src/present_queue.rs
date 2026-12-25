// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The queue frame generation presents on, and the device made with it (`DM_VK_PRESENT_QUEUE`).
//!
//! Android's `queueBuffer` hands an image over and then waits until the one before it is done on the GPU ("Throttling
//! EGL Production", Vulkan windows too): with generated frames that is their whole GPU work, and on the replay's queue
//! nobody could submit meanwhile. On a queue of its own the wait holds up nobody.

use super::device_facts::{PN_HAL_NO_QUEUE, family_props};
use super::hal::VK_DRIVER_ID_MESA_TURNIP;
use core::ffi::c_void;
use core::ptr::null;

const QUEUE_COMMANDS: u32 = 0x1 | 0x2 | 0x4; // graphics, compute, transfer
const QUEUE_SPARSE: u32 = 0x8;

/// What a device offers for it, read before its driver is known: the family that runs no commands, sparse binding and
/// nothing else (Turnip has one where the kernel binds sparse memory), and how many queues the replay's family has. Of
/// families given as (`queueFlags`, `queueCount`).
///
/// A family with commands of its own is not looked at: nobody asked yet whether it presents.
pub fn offered(families: &[(u32, u32)], replay: u32) -> (Option<u32>, u32) {
    let sparse = |f: &(u32, u32)| f.0 & QUEUE_COMMANDS == 0 && f.0 & QUEUE_SPARSE != 0 && f.1 > 0;
    let own = families.get(replay as usize).map_or(0, |f| f.1);
    (families.iter().position(sparse).map(|i| i as u32), own)
}

/// Family and index of the queue to present on beside the replay's (queue 0 of family `replay`), of what is
/// [`offered`].
///
/// A second queue of the replay's family where there is one (Qualcomm's driver has three): the images stay in their
/// family. Not with Turnip, which has one queue for commands: a second one is what Mesa pretends for some applications
/// (`emulate_second_queue`), on the first one's kernel context. Turnip's fence for a present holds the last work of its
/// context, so the image would be done only with the next game frame.
pub fn pick(offered: (Option<u32>, u32), replay: u32, driver_id: i32) -> Option<(u32, u32)> {
    let (sparse, own) = offered;
    if own > 1 && driver_id != VK_DRIVER_ID_MESA_TURNIP {
        return Some((replay, 1));
    }
    sparse.map(|family| (family, 0))
}

/// C ABI of [`offered`] over a `VkQueueFamilyProperties` array: the family without commands goes to `family`,
/// [`PN_HAL_NO_QUEUE`] for none (also for null), the number of the replay's queues to `own`. Both are for
/// [`pn_hal_create_device`].
///
/// # Safety
/// `props` must be null or point to `n` readable `VkQueueFamilyProperties`; `family` and `own` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_present_queue(
    props: *const c_void,
    n: u32,
    replay: u32,
    family: *mut u32,
    own: *mut u32,
) {
    let families: Vec<(u32, u32)> = if props.is_null() {
        Vec::new()
    } else {
        // SAFETY: as the caller's.
        unsafe { family_props(props, n) }.collect()
    };
    let (sparse, queues) = offered(&families, replay);
    // SAFETY: as the caller's.
    unsafe {
        family.write(sparse.unwrap_or(PN_HAL_NO_QUEUE));
        own.write(queues);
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
/// `replay`) and the one to present on. `family` and `index` come with what [`pn_hal_present_queue`] read and leave as
/// the queue the device has for it ([`pick`]), `family` as [`PN_HAL_NO_QUEUE`] when it has none.
///
/// The second one only when `DM_VK_PRESENT_QUEUE` is set (`ask` 1) or left to the driver's default (`ask` negative). No
/// game may fail to start for it: a driver that refuses it makes the device without, and `refused` gets its error.
/// Returns the driver's result.
///
/// # Safety
/// `create` must be the instance's `vkCreateDevice` for `gpu`, `info` a valid `VkDeviceCreateInfo` but for its queues;
/// `family` and `index` must be readable and writable, `refused` and `device` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_create_device(
    create: PnHalCreateDevice,
    gpu: *mut c_void,
    info: *const c_void,
    replay: u32,
    family: *mut u32,
    index: *mut u32,
    driver_id: i32,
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
        let names = base.extension_names.cast();
        super::vertex_layer::note(base.next, names, base.extensions, driver_id);
        let make = |queues: &[QueueInfo]| {
            let info = DeviceInfo {
                queue_infos: queues.len() as u32,
                queues: queues.as_ptr(),
                ..base
            };
            let memory = super::device_alloc::callbacks(driver_id);
            create(gpu, (&raw const info).cast(), memory, device)
        };
        refused.write(0);
        let sparse = Some(family.read()).filter(|f| *f != PN_HAL_NO_QUEUE);
        let second = pick((sparse, index.read()), replay, driver_id)
            .filter(|_| ask > 0 || (ask < 0 && driver_default));
        if let Some((f, i)) = second {
            let r = if f == replay {
                make(&[queue(replay, i + 1)])
            } else {
                make(&[queue(replay, 1), queue(f, i + 1)])
            };
            if r == 0 {
                family.write(f);
                index.write(i);
                return 0;
            }
            refused.write(r);
        }
        family.write(PN_HAL_NO_QUEUE);
        make(&[queue(replay, 1)])
    }
}
