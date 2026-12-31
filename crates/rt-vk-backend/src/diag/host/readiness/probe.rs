// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! How this driver could have the guest's memory: a temporary device tries it and goes again, before the replay's own `vka_init`.
//!
//! The order is the replay's (`vka_dev.c`): placed maps, an exported alias, one over AHardwareBuffers, and the shadow pool, which
//! copies. Placed maps are tried on drivers that advertise them too, and on those that have them without saying so (Qualcomm
//! 512.863). The last two are only the CPU's side: the replay checks the GPU's view of the bytes as well.

use super::super::written;
use super::answers::*;
use super::{Entry, Handle, Phone};
use crate::memory::segment::Device;
use crate::memory::vk::{AllocateFlags, MemoryTypes};
use crate::memory::*;
use rt_gpu_hal::device_facts::{PN_HAL_NO_QUEUE, pn_hal_queue_family};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::{from_ref, null, null_mut};

unsafe extern "C" {
    // runtime_config.rs, vka_hal.c
    safe fn vka_rt_fd_alias_enabled() -> c_int;
    safe fn vka_hal_default_ahb_alias(driver: c_int, vendor: u32) -> c_int;
}

/// `VkDeviceQueueCreateInfo`
#[repr(C)]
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
struct DeviceInfo {
    kind: i32,
    next: *const c_void,
    flags: u32,
    queues: u32,
    queue: *const QueueInfo,
    layers: u32,
    layer_names: *const *const c_char,
    extensions: u32,
    extension_names: *const *const c_char,
    features: *const c_void,
}

/// Whether a way works, and what the probe said.
pub struct Way {
    pub works: bool,
    pub why: String,
}

impl Way {
    fn not(why: &str) -> Self {
        Way {
            works: false,
            why: why.into(),
        }
    }
}

pub struct Memory {
    /// There was no device to ask; `placed` says why.
    pub no_device: bool,
    pub placed: Way,
    pub exported: Way,
    /// The exported alias over AHardwareBuffers (`DM_VK_AHB_ALIAS`), and the HAL's default for this driver.
    pub hardware_buffers: Way,
    pub hardware_buffers_default: bool,
    pub shadow: Way,
    pub map2: bool,
}

/// The device's extensions this needs.
#[derive(Clone, Copy)]
pub struct Extensions {
    pub addresses: bool,
    pub map2: bool,
    pub exported: bool,
    pub hardware_buffers: bool,
    pub placed: bool,
}

/// `DM_VK_FD_ALIAS=0` turns off the exported alias only, as in `vka_dev.c`.
pub fn exported_allowed() -> bool {
    vka_rt_fd_alias_enabled() != 0
}

#[cfg(target_os = "android")]
fn hardware_buffers() -> PnVkbHardwareBufferFns {
    unsafe extern "C" {
        fn AHardwareBuffer_allocate(wanted: *const c_void, out: *mut *mut c_void) -> c_int;
        fn AHardwareBuffer_release(buffer: *mut c_void);
        fn AHardwareBuffer_sendHandleToUnixSocket(buffer: *const c_void, socket: c_int) -> c_int;
    }
    PnVkbHardwareBufferFns {
        allocate: Some(AHardwareBuffer_allocate),
        release: Some(AHardwareBuffer_release),
        send_handle: Some(AHardwareBuffer_sendHandleToUnixSocket),
    }
}
#[cfg(not(target_os = "android"))]
fn hardware_buffers() -> PnVkbHardwareBufferFns {
    PnVkbHardwareBufferFns {
        allocate: None,
        release: None,
        send_handle: None,
    }
}

const COHERENT: u32 = 2 | 4;
/// Guest memory's type: cached and the GPU's own first, as `vka_dev.c` takes it.
const WANTED: [u32; 3] = [COHERENT | 1 | 8, COHERENT | 8, COHERENT];

/// Whether guest memory can be in a buffer of its own that is copied to: 64 KiB of the type, written and read back.
fn shadow(dev: &PnVkbSegDevice) -> (bool, String) {
    // SAFETY: the temporary device and its functions.
    let Some(dev) = (unsafe { Device::new(dev) }) else {
        return (false, "missing buffer/memory entry points".into());
    };
    let (mut buffer, mut memory, mut mapped) = (0, 0, false);
    let mut kind = u32::MAX;
    let mut tried = || {
        const SIZE: u64 = 65536;
        buffer = dev
            .buffer(SIZE, null(), dev.guest_usage())
            .map_err(|r| ("create buffer", r))?;
        let wanted = dev.requirements(buffer);
        let guest = dev.at.guest_type;
        kind = if guest != u32::MAX && wanted.types >> guest & 1 != 0 {
            guest
        } else {
            let mut types = WANTED
                .into_iter()
                .filter_map(|w| dev.memory_type(wanted.types, w));
            types.next().ok_or(("memory type", -8))?
        };
        let addresses = AllocateFlags::addresses();
        let next = from_ref(&addresses).cast();
        let next = if dev.at.addresses { next } else { null() };
        memory = dev
            .allocate(wanted.size, kind, next)
            .map_err(|r| ("allocate", r))?;
        dev.bind(buffer, memory).map_err(|r| ("bind buffer", r))?;
        let at = dev.map(memory).map_err(|r| ("map", r))?.cast::<u64>();
        mapped = !at.is_null();
        if !mapped {
            return Err(("map", 0));
        }
        let ends = [at, at.wrapping_add(SIZE as usize / 8 - 1)];
        let marks = [0x504e_5348_4144_4f57, 0x574f_4441_4853_4e50];
        // SAFETY: mapped memory of that size.
        let read = unsafe {
            ends.iter()
                .zip(marks)
                .for_each(|(at, mark)| at.write_volatile(mark));
            ends.map(|at| at.read_volatile())
        };
        if read == marks {
            Ok(())
        } else {
            Err(("verify", 0))
        }
    };
    let ended = tried();
    if mapped {
        dev.unmap(memory);
    }
    dev.destroy(buffer, memory);
    match ended {
        Ok(()) => (
            true,
            format!("coherent host-visible slab probe ok (64 KiB, type {kind})"),
        ),
        Err((step, r)) => (false, format!("failed shadow buffer probe ({step}, {r})")),
    }
}

impl Phone {
    /// The first family with graphics and compute, as the replay takes it; its flags.
    pub fn queue(&self) -> Option<(u32, u32)> {
        type Families = unsafe extern "C" fn(Handle, *mut u32, *mut [u32; 6]);
        let families: Families = self.find(c"vkGetPhysicalDeviceQueueFamilyProperties")?;
        let mut n = 0;
        // SAFETY: room for as many as the first call says (`VkQueueFamilyProperties` has six words).
        let (family, all) = unsafe {
            families(self.physical, &mut n, null_mut());
            let mut all = vec![[0; 6]; n as usize];
            families(self.physical, &mut n, all.as_mut_ptr());
            (pn_hal_queue_family(all.as_ptr().cast(), n), all)
        };
        (family != PN_HAL_NO_QUEUE).then(|| (family, all[family as usize][0]))
    }

    pub fn probe_memory(&self, has: Extensions) -> Memory {
        let mut said = Memory {
            no_device: false,
            placed: Way::not("placed probe not run"),
            exported: Way::not("fd alias probe not run"),
            hardware_buffers: Way::not(if has.hardware_buffers {
                "AHardwareBuffer alias probe not run"
            } else {
                "no AHardwareBuffer import"
            }),
            hardware_buffers_default: false,
            shadow: Way::not("shadow pool probe not run"),
            map2: false,
        };
        if let Err(why) = self.on_device(has, &mut said) {
            said.no_device = true;
            said.placed = Way::not(why);
        }
        said
    }

    fn on_device(&self, has: Extensions, said: &mut Memory) -> Result<(), &'static str> {
        type Create =
            unsafe extern "C" fn(Handle, *const DeviceInfo, *const c_void, *mut Handle) -> i32;
        type Address = unsafe extern "C" fn(Handle, *const c_char) -> Entry;
        type Memories = unsafe extern "C" fn(Handle, *mut MemoryTypes);
        type Ask = unsafe extern "C" fn(Handle, *mut c_void);
        let missing = "missing device entry points";
        let create: Create = self.find(c"vkCreateDevice").ok_or(missing)?;
        let address: Address = self.find(c"vkGetDeviceProcAddr").ok_or(missing)?;
        let memories: Memories = self
            .find(c"vkGetPhysicalDeviceMemoryProperties")
            .ok_or(missing)?;
        let features: Option<Ask> = self.find(c"vkGetPhysicalDeviceFeatures2");
        let properties: Option<Ask> = self.find(c"vkGetPhysicalDeviceProperties2");
        let (family, _) = self.queue().ok_or("no graphics and compute queue")?;
        let v12 = self.api >= super::VULKAN_1_2;
        let wanted = [
            // as vka_dev.c for DM_VK_AHB_ALIAS
            (
                has.hardware_buffers,
                c"VK_ANDROID_external_memory_android_hardware_buffer",
            ),
            (has.hardware_buffers, c"VK_EXT_queue_family_foreign"),
            (has.map2, c"VK_KHR_map_memory2"),
            (has.exported, c"VK_KHR_external_memory_fd"),
            (has.placed, c"VK_EXT_map_memory_placed"),
            (!v12 && has.addresses, c"VK_KHR_buffer_device_address"),
            // the spec asks for it whenever it is offered (MoltenVK)
            (
                self.has("VK_KHR_portability_subset"),
                c"VK_KHR_portability_subset",
            ),
        ];
        let names: Vec<_> = wanted
            .iter()
            .filter(|w| w.0)
            .map(|w| w.1.as_ptr())
            .collect();
        let (mut placed, mut addresses) =
            (Answer::new(PLACED_FEATURES), Answer::new(ADDRESS_FEATURES));
        let first = chain([
            (has.placed, &mut placed),
            (v12 || has.addresses, &mut addresses),
        ]);
        let mut all = Answer::new(FEATURES);
        all.next(first);
        let mut heaps = [0u64; 65]; // (`VkPhysicalDeviceMemoryProperties` with its heaps)
        let priority = 1.0;
        let queue = QueueInfo {
            kind: 2,
            next: null(),
            flags: 0,
            family,
            count: 1,
            priorities: &priority,
        };
        let info = DeviceInfo {
            kind: 3,
            next: first,
            flags: 0,
            queues: 1,
            queue: &queue,
            layers: 0,
            layer_names: null(),
            extensions: names.len() as u32,
            extension_names: names.as_ptr(),
            features: null(),
        };
        let mut device = null_mut();
        // SAFETY: complete descriptions, and room for the answers.
        unsafe {
            if let Some(features) = features.filter(|_| !first.is_null()) {
                features(self.physical, all.structure());
            }
            if create(self.physical, &info, null(), &mut device) != 0 {
                return Err("device creation failed");
            }
            memories(self.physical, heaps.as_mut_ptr().cast());
        }
        // SAFETY: the structure begins with the types.
        let table = unsafe { heaps.as_ptr().cast::<MemoryTypes>().read() };
        // SAFETY: the device, and its functions by their names.
        let of = |name: &CStr| unsafe { address(device, name.as_ptr()) };
        let either = |khr, core| of(khr).or_else(|| of(core));
        let (map_placed, unmap_placed) = (
            either(c"vkMapMemory2KHR", c"vkMapMemory2"),
            either(c"vkUnmapMemory2KHR", c"vkUnmapMemory2"),
        );
        said.map2 = map_placed.is_some() && unmap_placed.is_some();
        let known = &table.types[..(table.count as usize).min(32)];
        let guest = |flags: u32| known.iter().position(|kind| kind[0] & flags == flags);
        let guest_type = WANTED
            .into_iter()
            .find_map(guest)
            .map_or(u32::MAX, |i| i as u32);
        let external = self.find(c"vkGetPhysicalDeviceExternalBufferProperties");
        let dev = PnVkbSegDevice {
            device,
            physical: self.physical,
            memory: from_ref(&table).cast(),
            guest_type,
            addresses: addresses.on("bufferDeviceAddress"),
            placed_range: false,
            unmap_reserve: false,
            hardware_buffers: false,
            hardware_buffer: hardware_buffers(),
            fns: PnVkbSegFns {
                // SAFETY: of the same address; the backend gives it its type again.
                proc_address: Some(unsafe {
                    std::mem::transmute::<Address, unsafe extern "C" fn()>(address)
                }),
                create_buffer: of(c"vkCreateBuffer"),
                destroy_buffer: of(c"vkDestroyBuffer"),
                buffer_requirements: of(c"vkGetBufferMemoryRequirements"),
                allocate_memory: of(c"vkAllocateMemory"),
                free_memory: of(c"vkFreeMemory"),
                bind_buffer_memory: of(c"vkBindBufferMemory"),
                map_memory: of(c"vkMapMemory"),
                unmap_memory: of(c"vkUnmapMemory"),
                map_placed,
                unmap_placed,
                buffer_address: None,
                memory_fd: of(c"vkGetMemoryFdKHR"),
                external_buffer: external,
            },
        };
        let way = |ask: &dyn Fn(*mut c_char, usize) -> bool| {
            let mut works = false;
            let why = written(160, |to, n| works = ask(to, n));
            Way { works, why }
        };
        said.placed = Way::not("placed probe disabled");
        if !has.placed || placed.on("memoryMapPlaced") {
            let mut least = Answer::new(PLACED);
            if let Some(properties) = properties.filter(|_| has.placed) {
                let mut p = Answer::new(PROPERTIES);
                p.next(least.structure());
                // SAFETY: room for the answers.
                unsafe { properties(self.physical, p.structure()) };
            }
            let align = least.wide("minPlacedMemoryMapAlignment") as usize;
            // SAFETY: the device, and room for the words.
            said.placed = way(&|to, n| unsafe { pn_vkb_placed_works(&dev, align, to, n) });
        }
        let exported = has.exported && exported_allowed();
        if exported {
            let dev = PnVkbSegDevice {
                guest_type: u32::MAX,
                ..dev
            };
            // SAFETY: as above.
            said.exported = way(&|to, n| unsafe { pn_vkb_alias_works(&dev, to, n) });
        }
        if has.hardware_buffers {
            if !said.placed.works && !said.exported.works {
                let dev = PnVkbSegDevice {
                    guest_type: u32::MAX,
                    hardware_buffers: true,
                    ..dev
                };
                // SAFETY: as above.
                said.hardware_buffers = way(&|to, n| unsafe { pn_vkb_alias_works(&dev, to, n) });
            }
            if let Some(properties) = properties {
                let (mut p, mut driver) = (Answer::new(PROPERTIES), Answer::new(DRIVER));
                p.next(driver.structure());
                // SAFETY: room for the answers.
                unsafe { properties(self.physical, p.structure()) };
                let (driver, vendor) = (driver.word("driverID"), p.word("vendorID"));
                said.hardware_buffers_default =
                    vka_hal_default_ahb_alias(driver as c_int, vendor) != 0;
            }
        }
        if !said.placed.works && !said.exported.works {
            let (works, why) = shadow(&dev);
            said.shadow = Way { works, why };
        }
        type Destroy = unsafe extern "C" fn(Handle, *const c_void);
        if let Some(destroy) = of(c"vkDestroyDevice") {
            // SAFETY: the function of that name; nothing of the device is left.
            unsafe {
                std::mem::transmute::<unsafe extern "C" fn(), Destroy>(destroy)(device, null())
            };
        }
        Ok(())
    }
}
