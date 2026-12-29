// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Identity guest memory import via `VK_EXT_external_memory_host` (`DM_VK_GIDENT`).
//!
//! Imports existing guest RAM ranges directly into Vulkan `VkDeviceMemory` / `VkBuffer` objects
//! with zero copy and zero `mmap` replacement. When the extension is absent, disabled, the
//! returned device address is not identity (`bda != host_ptr`), or an import fails, callers
//! safely fall back to `PlacedMap`.

use super::segment::{PN_VKB_GUEST_USAGE, PnVkbSeg, PnVkbSegDevice};
use super::vk::{
    AddressInfo, AllocateFlags, AllocateInfo, BUFFER_ADDRESS, BufferInfo, Dedicated,
    ExternalBuffer, ExternalHostProperties, HANDLE_HOST_ALLOCATION, HostPointerProperties,
    HostPointerPropertiesOf, ImportHostPointer, Requirements,
};
use crate::texture::PnVkbFn;
use std::ffi::c_void;
use std::mem::transmute;
use std::ptr::{from_ref, null};

type CreateBufFn =
    unsafe extern "C" fn(*mut c_void, *const BufferInfo, *const c_void, *mut u64) -> i32;
type DestroyFn = unsafe extern "C" fn(*mut c_void, u64, *const c_void);
type BufReqFn = unsafe extern "C" fn(*mut c_void, u64, *mut Requirements);
type AllocMemFn =
    unsafe extern "C" fn(*mut c_void, *const AllocateInfo, *const c_void, *mut u64) -> i32;
type BindBufFn = unsafe extern "C" fn(*mut c_void, u64, u64, u64) -> i32;
type BufAddrFn = unsafe extern "C" fn(*mut c_void, *const AddressInfo) -> u64;

fn load_host_ptr_props(d: &PnVkbSegDevice) -> Option<HostPointerPropertiesOf> {
    let get = d.fns.proc_address?;
    // SAFETY: `d.fns.proc_address` holds `vkGetDeviceProcAddr`.
    let get_fn = unsafe {
        transmute::<
            PnVkbFn,
            Option<unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char) -> PnVkbFn>,
        >(Some(get))?
    };
    // SAFETY: valid device handle and NUL-terminated Vulkan entry-point name.
    let fp = unsafe { get_fn(d.device, c"vkGetMemoryHostPointerPropertiesEXT".as_ptr()) }?;
    // SAFETY: Vulkan guarantees the exact signature for `vkGetMemoryHostPointerPropertiesEXT`.
    unsafe { transmute::<PnVkbFn, Option<HostPointerPropertiesOf>>(Some(fp)) }
}

fn pick_memory_type(preferred: u32, mask: u32) -> Option<u32> {
    if preferred < 32 && (mask & (1u32 << preferred)) != 0 {
        return Some(preferred);
    }
    (mask != 0).then(|| mask.trailing_zeros())
}

/// Evaluates whether `VK_EXT_external_memory_host` should be enabled at `vkCreateDevice` time.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_gident_want_ext(has_ext: bool) -> bool {
    rt_memory::gident::should_enable_gident(
        rt_config::pn_rt_config_gident_env(),
        has_ext,
        crate::custom_driver::host_ptr_import(),
        true,
    )
}

/// Queries `VkPhysicalDeviceExternalMemoryHostPropertiesEXT` and initializes `DM_VK_GIDENT`
/// when `VK_EXT_external_memory_host` was enabled by [`crate::dev_ext::pn_vkb_dev_extensions`].
///
/// # Safety
/// `get_props2` must be `vkGetPhysicalDeviceProperties2` (or null), `pd` the physical device, and
/// `d` valid (with `addresses` reflecting `bufferDeviceAddress`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gident_setup(
    get_props2: PnVkbFn,
    pd: *mut c_void,
    d: *const PnVkbSegDevice,
) -> bool {
    if !crate::dev_ext::pn_vkb_ext_mem_host_on() || pd.is_null() {
        rt_memory::gident::set_gident_active(false);
        return false;
    }
    let Some(get_props2) = get_props2 else {
        rt_memory::gident::set_gident_active(false);
        return false;
    };
    #[repr(C)]
    struct Props2 {
        kind: i32,
        next: *mut c_void,
        _props: [u8; 824],
    }
    let mut host_props = ExternalHostProperties::new(0);
    let mut props2 = Props2 {
        kind: 1_000_059_001,
        next: (&raw mut host_props).cast(),
        _props: [0; 824],
    };
    // SAFETY: Vulkan guarantees the exact signature for `vkGetPhysicalDeviceProperties2`.
    let f = unsafe {
        transmute::<PnVkbFn, Option<unsafe extern "C" fn(*mut c_void, *mut Props2)>>(Some(
            get_props2,
        ))
        .unwrap()
    };
    // SAFETY: valid physical device and writable properties chain.
    unsafe { f(pd, &mut props2) };
    // SAFETY: delegates to `pn_vkb_gident_init` with the queried alignment.
    let on = unsafe { pn_vkb_gident_init(d, true, host_props.min_align) };
    if on {
        rt_config::log::log(format_args!(
            "[vk] identity guest memory: on (VK_EXT_external_memory_host, align {}; DM_VK_GIDENT=0: off)",
            host_props.min_align
        ));
    }
    on
}

/// Evaluates `DM_VK_GIDENT` against driver capabilities and updates `rt_memory::gident`.
///
/// # Safety
/// `d` may be null or point to a valid [`PnVkbSegDevice`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gident_init(
    d: *const PnVkbSegDevice,
    has_ext: bool,
    min_align: u64,
) -> bool {
    // SAFETY: null or readable per contract.
    let has_bda = unsafe { d.as_ref() }.is_some_and(|d| d.addresses);
    let env_mode = rt_config::pn_rt_config_gident_env();
    let meta_ok = crate::custom_driver::host_ptr_import();
    let align_ok = min_align == 0 || (min_align >= 4096 && min_align.is_power_of_two());
    let enable =
        align_ok && rt_memory::gident::should_enable_gident(env_mode, has_ext, meta_ok, has_bda);
    if min_align != 0 && align_ok {
        rt_memory::gident::set_gident_align(min_align);
    }
    rt_memory::gident::set_gident_active(enable);
    enable
}

/// Imports `[host_ptr, host_ptr + size)` via `VK_EXT_external_memory_host`.
///
/// Verifies that `vkGetBufferDeviceAddress` equals `host_ptr` (identity VA). On any failure or
/// non-identity address, destroys any temporary Vulkan objects and returns `false` so the caller
/// can fall back cleanly to `PlacedMap`.
///
/// # Safety
/// `d` and `out` must be valid; `host_ptr` must be mapped and aligned to
/// `minImportedHostPointerAlignment` for `size` bytes, and stay mapped until freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_gident_import(
    d: *const PnVkbSegDevice,
    host_ptr: u64,
    size: u64,
    out: *mut PnVkbSeg,
) -> bool {
    // SAFETY: null-checked contract.
    let (Some(dev), Some(out)) = (unsafe { d.as_ref() }, unsafe { out.as_mut() }) else {
        return false;
    };
    *out = PnVkbSeg::default();
    let min_align = rt_memory::gident::gident_align();
    if dev.device.is_null()
        || !dev.addresses
        || host_ptr == 0
        || size == 0
        || (host_ptr & (min_align - 1)) != 0
        || (size & (min_align - 1)) != 0
    {
        return false;
    }
    let Some(get_props) = load_host_ptr_props(dev) else {
        return false;
    };
    // SAFETY: Vulkan guarantees matching function pointer signatures in `dev.fns`.
    let (
        Some(create_buffer),
        Some(destroy_buffer),
        Some(buf_reqs),
        Some(alloc_mem),
        Some(free_mem),
        Some(bind_buf),
        Some(buf_addr),
    ) = (unsafe {
        (
            transmute::<PnVkbFn, Option<CreateBufFn>>(dev.fns.create_buffer),
            transmute::<PnVkbFn, Option<DestroyFn>>(dev.fns.destroy_buffer),
            transmute::<PnVkbFn, Option<BufReqFn>>(dev.fns.buffer_requirements),
            transmute::<PnVkbFn, Option<AllocMemFn>>(dev.fns.allocate_memory),
            transmute::<PnVkbFn, Option<DestroyFn>>(dev.fns.free_memory),
            transmute::<PnVkbFn, Option<BindBufFn>>(dev.fns.bind_buffer_memory),
            transmute::<PnVkbFn, Option<BufAddrFn>>(dev.fns.buffer_address),
        )
    })
    else {
        return false;
    };

    let mut hp_props = HostPointerProperties::new(0);
    // SAFETY: valid device handle, host pointer, and writable properties struct.
    let pr = unsafe {
        get_props(
            dev.device,
            HANDLE_HOST_ALLOCATION,
            host_ptr as *const c_void,
            &mut hp_props,
        )
    };
    if pr != 0 || hp_props.memory_type_bits == 0 {
        out.result = pr;
        return false;
    }

    let ext = ExternalBuffer::new(HANDLE_HOST_ALLOCATION);
    let bci = BufferInfo {
        kind: 12,
        next: from_ref(&ext).cast(),
        flags: 0,
        size,
        usage: PN_VKB_GUEST_USAGE | BUFFER_ADDRESS,
        sharing: 0,
        families: 0,
        family: null(),
    };
    let mut buffer = 0u64;
    // SAFETY: valid device and buffer create info.
    let r = unsafe { create_buffer(dev.device, &bci, null(), &mut buffer) };
    if r != 0 || buffer == 0 {
        out.result = r;
        return false;
    }

    let mut req = Requirements::default();
    // SAFETY: valid buffer created above.
    unsafe { buf_reqs(dev.device, buffer, &mut req) };
    let allowed = req.types & hp_props.memory_type_bits;
    let Some(memory_type) = pick_memory_type(dev.guest_type, allowed) else {
        // SAFETY: buffer created above, never bound.
        unsafe { destroy_buffer(dev.device, buffer, null()) };
        return false;
    };

    let flags = AllocateFlags::addresses();
    let mut ded = Dedicated::new(0, buffer);
    ded.next = from_ref(&flags).cast();
    let mut imp = ImportHostPointer::new(HANDLE_HOST_ALLOCATION, host_ptr as *mut c_void);
    imp.next = from_ref(&ded).cast();
    let mai = AllocateInfo {
        kind: 5,
        next: from_ref(&imp).cast(),
        size: req.size.max(size),
        memory_type,
    };
    let mut memory = 0u64;
    // SAFETY: valid allocation info chaining import, dedicated, and BDA flags.
    let r = unsafe { alloc_mem(dev.device, &mai, null(), &mut memory) };
    if r != 0 || memory == 0 {
        out.result = r;
        // SAFETY: buffer created above, never bound.
        unsafe { destroy_buffer(dev.device, buffer, null()) };
        return false;
    }

    // SAFETY: valid buffer and memory created above.
    let r = unsafe { bind_buf(dev.device, buffer, memory, 0) };
    if r != 0 {
        out.result = r;
        // SAFETY: cleanup objects created in this call.
        unsafe {
            destroy_buffer(dev.device, buffer, null());
            free_mem(dev.device, memory, null());
        }
        return false;
    }

    let bda_info = AddressInfo::new(buffer);
    // SAFETY: buffer bound above with `BUFFER_ADDRESS`.
    let bda = unsafe { buf_addr(dev.device, &bda_info) };
    if !rt_memory::gident::is_identity_bda(host_ptr, bda) {
        // SAFETY: cleanup objects created in this call before falling back to PlacedMap.
        unsafe {
            destroy_buffer(dev.device, buffer, null());
            free_mem(dev.device, memory, null());
        }
        return false;
    }

    out.buffer = buffer;
    out.memory = memory;
    out.result = 0;
    out.wanted = req.size.max(size);
    out.types = allowed;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn picks_preferred_or_lowest_compatible_memory_type() {
        assert_eq!(pick_memory_type(3, 0b1010), Some(3));
        assert_eq!(pick_memory_type(2, 0b1010), Some(1));
        assert_eq!(pick_memory_type(0, 0), None);
        assert_eq!(pick_memory_type(32, 0b100), Some(2));
    }

    #[test]
    fn init_rejects_non_power_of_two_alignment() {
        let dev = PnVkbSegDevice {
            device: null_mut(),
            physical: null_mut(),
            memory: null(),
            guest_type: 0,
            addresses: true,
            placed_range: false,
            unmap_reserve: false,
            hardware_buffers: false,
            hardware_buffer: super::super::segment::PnVkbHardwareBufferFns {
                allocate: None,
                release: None,
                send_handle: None,
            },
            fns: super::super::segment::PnVkbSegFns {
                proc_address: None,
                create_buffer: None,
                destroy_buffer: None,
                buffer_requirements: None,
                allocate_memory: None,
                free_memory: None,
                bind_buffer_memory: None,
                map_memory: None,
                unmap_memory: None,
                map_placed: None,
                unmap_placed: None,
                buffer_address: None,
                memory_fd: None,
                external_buffer: None,
            },
        };
        // SAFETY: valid device pointer.
        assert!(!unsafe { pn_vkb_gident_init(&dev, true, 6000) });
        assert!(!rt_memory::gident::gident_active());
    }
}
