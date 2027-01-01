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
use std::sync::{Mutex, OnceLock, PoisonError, RwLock};

/// Verified zero-filled page imported via `VK_EXT_external_memory_host` for `DM_VK_RAWLOAD=2`.
/// Kept mapped and imported for process lifetime once verified so shaders reading out-of-window
/// addresses always observe zeroes.
struct ZeroPage {
    addr: u64,
}

static ZERO_PAGE: OnceLock<Option<ZeroPage>> = OnceLock::new();
static ARENA_WINDOW: RwLock<Option<(u32, u32)>> = RwLock::new(None);
static GUEST_REGION_BOUNDS: Mutex<Option<(u64, u64)>> = Mutex::new(None);

fn record_guest_region_in(
    bounds: &mut Option<(u64, u64)>,
    lo: u64,
    size: u64,
) -> Option<(u64, u64)> {
    if lo == 0 || size == 0 {
        return None;
    }
    let hi = lo.checked_add(size)?;
    let next = match *bounds {
        Some((cur_lo, cur_hi)) => (cur_lo.min(lo), cur_hi.max(hi)),
        None => (lo, hi),
    };
    *bounds = Some(next);
    Some(next)
}

/// Strong override of the weak `dm_gfx_guest_region` hook called by `engine/host/hle_svc.c`
/// during `mem_init_once()` for the guest `"heap"` and `"alias"` regions.
///
/// Accumulates the bounding guest VA span `[min_lo, max_hi)` and installs it via
/// [`set_arena_window`] before shader compilation begins. Non-`pub` so `cbindgen` leaves
/// `engine/include/pn_vk_backend.h` unchanged while the ELF linker still overrides the weak symbol.
///
/// # Safety
/// `_name` is ignored and need not be valid; `base` is treated solely as a numeric address.
#[cfg_attr(not(test), unsafe(no_mangle))]
extern "C" fn dm_gfx_guest_region(base: *mut c_void, size: usize, _name: *const std::ffi::c_char) {
    let mut guard = GUEST_REGION_BOUNDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some((min_lo, max_hi)) = record_guest_region_in(&mut guard, base as u64, size as u64) {
        let _ = set_arena_window(min_lo, max_hi);
    }
}

/// Registers the full reserved guest VA arena `[lo, hi)` so the sticky `GIDENT_ALL_IDENTITY`
/// latch can install a verified [`rt_memory::gident::RawloadWindow`] once the 1-page zero-page
/// probe succeeds and all observed imports stay inside it.
///
/// Ordering contract: call `set_arena_window` and complete all initial imports/poisoning checks
/// before shader compilation begins, so no shader is ever compiled with direct raw loads after a
/// failed or out-of-window import.
pub fn set_arena_window(lo: u64, hi: u64) -> bool {
    let Some(win) = rt_memory::gident::window_from_range(lo, hi) else {
        return false;
    };
    if let Ok(mut slot) = ARENA_WINDOW.write() {
        *slot = Some(win);
    }
    true
}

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
    if !enable {
        rt_memory::gident::poison_gident_all_identity();
    } else if let Some(dev) = unsafe { d.as_ref() }
        && dev.fns.create_buffer.is_some()
    {
        let _ = ensure_zero_page_probe(dev, rt_memory::gident::gident_align());
    }
    enable
}

/// Validates alignment for the 1-page zero-page probe and poisons `GIDENT_ALL_IDENTITY` on any
/// invalid or non-power-of-two alignment.
fn probe_align(min_align: u64) -> Option<std::alloc::Layout> {
    if min_align != 0 && (min_align < 4096 || !min_align.is_power_of_two()) {
        rt_memory::gident::poison_gident_all_identity();
        return None;
    }
    let Some(align) = usize::try_from(min_align.max(4096)).ok() else {
        rt_memory::gident::poison_gident_all_identity();
        return None;
    };
    let Some(layout) = std::alloc::Layout::from_size_align(align, align).ok() else {
        rt_memory::gident::poison_gident_all_identity();
        return None;
    };
    Some(layout)
}

fn try_zero_page_probe(
    slot: &OnceLock<Option<ZeroPage>>,
    dev: &PnVkbSegDevice,
    min_align: u64,
) -> Option<u64> {
    slot.get_or_init(|| {
        let layout = probe_align(min_align)?;
        // SAFETY: non-zero power-of-two aligned allocation kept alive on probe success.
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        if ptr.is_null() {
            rt_memory::gident::poison_gident_all_identity();
            return None;
        }
        let addr = ptr as u64;
        let mut seg = PnVkbSeg::default();
        if import_range_raw(dev, addr, layout.size() as u64, min_align, &mut seg) {
            Some(ZeroPage { addr })
        } else {
            // SAFETY: import failed and no Vulkan object references `ptr`.
            unsafe { std::alloc::dealloc(ptr, layout) };
            rt_memory::gident::poison_gident_all_identity();
            None
        }
    })
    .as_ref()
    .map(|z| z.addr)
}

/// Performs a one-time 1-page zero-filled `VK_EXT_external_memory_host` probe import and verifies
/// `vkGetBufferDeviceAddress == host_ptr`. On failure or invalid alignment, poisons
/// `GIDENT_ALL_IDENTITY` permanently.
fn ensure_zero_page_probe(dev: &PnVkbSegDevice, min_align: u64) -> Option<u64> {
    try_zero_page_probe(&ZERO_PAGE, dev, min_align)
}

fn try_activate_rawload_window_with(
    arena: Option<(u32, u32)>,
    lo: u64,
    size: u64,
    zero_addr: u64,
) -> bool {
    let Some(hi) = lo.checked_add(size) else {
        rt_memory::gident::poison_gident_all_identity();
        return false;
    };
    let Some((hi0, nhi)) = arena else {
        return false;
    };
    if !rt_memory::gident::window_covers_range(hi0, nhi, lo, hi) {
        rt_memory::gident::poison_gident_all_identity();
        return false;
    }
    let win = rt_memory::gident::RawloadWindow {
        hi0,
        nhi,
        zero_addr,
    };
    if !win.is_valid() {
        rt_memory::gident::poison_gident_all_identity();
        return false;
    }
    if rt_memory::gident::latch_gident_all_identity() {
        rt_memory::gident::set_rawload_window(Some(win));
        true
    } else {
        false
    }
}

fn try_activate_rawload_window(lo: u64, size: u64, zero_addr: u64) {
    let arena = ARENA_WINDOW.read().ok().and_then(|g| *g);
    let _ = try_activate_rawload_window_with(arena, lo, size, zero_addr);
}

/// Imports `[host_ptr, host_ptr + size)` via `VK_EXT_external_memory_host`.
///
/// Verifies that `vkGetBufferDeviceAddress` equals `host_ptr` (identity VA). On any failure or
/// non-identity address, poisons `GIDENT_ALL_IDENTITY`, destroys any temporary Vulkan objects,
/// and returns `false` so the caller can fall back cleanly to `PlacedMap`.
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
        rt_memory::gident::poison_gident_all_identity();
        return false;
    };
    let min_align = rt_memory::gident::gident_align();
    if !import_range_raw(dev, host_ptr, size, min_align, out) {
        rt_memory::gident::poison_gident_all_identity();
        return false;
    }
    if let Some(zero_addr) = ensure_zero_page_probe(dev, min_align) {
        try_activate_rawload_window(host_ptr, size, zero_addr);
    }
    true
}

fn import_range_raw(
    dev: &PnVkbSegDevice,
    host_ptr: u64,
    size: u64,
    min_align: u64,
    out: &mut PnVkbSeg,
) -> bool {
    *out = PnVkbSeg::default();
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

    #[test]
    fn out_of_window_import_and_non_pow2_probe_align_poison_latch() {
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
        assert!(probe_align(6000).is_none());
        assert!(try_zero_page_probe(&OnceLock::new(), &dev, 6000).is_none());
        assert!(!try_activate_rawload_window_with(
            Some((0x10, 4)),
            0x20_0000_0000,
            0x1000,
            0x30_0000_0000,
        ));
        assert!(!rt_memory::gident::gident_all_identity());
        assert_eq!(rt_memory::gident::rawload_window(), None);
    }

    #[test]
    fn guest_region_bounds_accumulate_order_independently() {
        let mut bounds = None;
        assert_eq!(record_guest_region_in(&mut bounds, 0, 0x1000), None);
        assert_eq!(record_guest_region_in(&mut bounds, 0x1000, 0), None);
        assert_eq!(record_guest_region_in(&mut bounds, u64::MAX - 8, 16), None);
        assert_eq!(
            record_guest_region_in(&mut bounds, 0x11_0000_0000, 0x8000_0000),
            Some((0x11_0000_0000, 0x11_8000_0000))
        );
        assert_eq!(
            record_guest_region_in(&mut bounds, 0x10_1000_0000, 0xe000_0000),
            Some((0x10_1000_0000, 0x11_8000_0000))
        );
        assert_eq!(
            rt_memory::gident::window_from_range(0x10_1000_0000, 0x11_8000_0000),
            Some((0x10, 2))
        );
        // Exercise the C hook directly (also satisfies dead_code under lib test builds).
        let (h, a) = (0x11_0000_0000usize, 0x10_1000_0000usize);
        dm_gfx_guest_region(h as *mut c_void, 0x8000_0000, c"heap".as_ptr());
        dm_gfx_guest_region(a as *mut c_void, 0xe000_0000, c"alias".as_ptr());
        assert_eq!(
            *GUEST_REGION_BOUNDS
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            Some((0x10_1000_0000, 0x11_8000_0000))
        );
        assert_eq!(*ARENA_WINDOW.read().unwrap(), Some((0x10, 2)));
    }
}
