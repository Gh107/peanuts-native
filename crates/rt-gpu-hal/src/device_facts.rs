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
/// `sizeof(VkQueueFamilyProperties)`: queueFlags first, then queueCount.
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

/// The `queueFlags` and `queueCount` of each family.
///
/// # Safety
/// `props` must point to `n` readable `VkQueueFamilyProperties`, for as long as the iterator lives.
pub(crate) unsafe fn family_props(
    props: *const c_void,
    n: u32,
) -> impl Iterator<Item = (u32, u32)> {
    let base = props.cast::<u8>();
    // SAFETY: `n` structures of QUEUE_PROPS_SIZE bytes per contract; these are the first two u32 of each.
    (0..n as usize).map(move |i| unsafe {
        base.add(i * QUEUE_PROPS_SIZE)
            .cast::<[u32; 2]>()
            .read_unaligned()
            .into()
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
    queue_family(unsafe { family_props(props, n) }.map(|f| f.0)).unwrap_or(PN_HAL_NO_QUEUE)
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

/// Bitmask flag in [`PnDeviceFacts::feature_flags`]: placed memory maps supported.
pub const PN_DEVICE_FEAT_PLACED_MAPS: u16 = 1 << 0;
/// Bitmask flag in [`PnDeviceFacts::feature_flags`]: exportable fd aliasing supported.
pub const PN_DEVICE_FEAT_FD_ALIAS: u16 = 1 << 1;
/// Bitmask flag in [`PnDeviceFacts::feature_flags`]: native BCn sampling supported.
pub const PN_DEVICE_FEAT_NATIVE_BCN: u16 = 1 << 2;
/// Bitmask flag in [`PnDeviceFacts::feature_flags`]: mesh shader extension supported.
pub const PN_DEVICE_FEAT_MESH_SHADER: u16 = 1 << 3;
/// Bitmask flag in [`PnDeviceFacts::feature_flags`]: dynamic rendering supported.
pub const PN_DEVICE_FEAT_DYNAMIC_RENDERING: u16 = 1 << 4;
/// Bitmask flag in [`PnDeviceFacts::feature_flags`]: AHardwareBuffer aliasing supported.
pub const PN_DEVICE_FEAT_AHB_ALIAS: u16 = 1 << 5;

/// Canonical hardware snapshot shared by runtime rule evaluation and host/launcher bindings.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnDeviceFacts {
    /// `PnGpuBackend` discriminant (`TurnipAdreno = 0` .. `PowerVr = 6`).
    pub backend: u8,
    /// `PnDeviceTier` discriminant (`LowMem = 0`, `MidRange = 1`, `HighEnd = 2`).
    pub tier: u8,
    /// True when the device exposes a second usable display (e.g. dual-screen handheld).
    pub dual_screen: bool,
    /// Reserved alignment padding (must be 0).
    pub _pad0: u8,
    /// `VkPhysicalDeviceProperties.vendorID` (e.g. `0x5143` Qualcomm, `0x13B5` Arm).
    pub gpu_vendor: u32,
    /// `VkPhysicalDeviceProperties.deviceID` (e.g. `0x43050a01` Adreno 740).
    pub gpu_device: u32,
    /// `VkPhysicalDeviceDriverProperties.driverID` (e.g. `8` Qualcomm, `18` Mesa Turnip).
    pub driver_id: u32,
    /// `VkPhysicalDeviceProperties.driverVersion`.
    pub driver_version: u32,
    /// `VkPhysicalDeviceProperties.apiVersion` (e.g. `VK_API_VERSION_1_3`).
    pub vk_api: u32,
    /// Total system RAM in whole GiB, rounded down (`0` if unknown).
    pub ram_gb: u16,
    /// Primary display max refresh rate in Hz (`0` if unknown).
    pub display_hz: u16,
    /// Android SDK level (`0` on non-Android hosts).
    pub android_sdk: u16,
    /// Bitmask of key HAL features (`PN_DEVICE_FEAT_*`).
    pub feature_flags: u16,
}

impl PnDeviceFacts {
    /// Returns `true` when device identity came from a failed probe (`gpu_vendor == 0` and `GenericFallback`).
    pub fn is_unknown(&self) -> bool {
        self.gpu_vendor == 0 && self.backend == crate::hal::PnGpuBackend::GenericFallback as u8
    }
}

const _: () = {
    assert!(core::mem::size_of::<PnDeviceFacts>() == 32);
    assert!(core::mem::align_of::<PnDeviceFacts>() == 4);
    assert!(core::mem::offset_of!(PnDeviceFacts, backend) == 0);
    assert!(core::mem::offset_of!(PnDeviceFacts, tier) == 1);
    assert!(core::mem::offset_of!(PnDeviceFacts, dual_screen) == 2);
    assert!(core::mem::offset_of!(PnDeviceFacts, _pad0) == 3);
    assert!(core::mem::offset_of!(PnDeviceFacts, gpu_vendor) == 4);
    assert!(core::mem::offset_of!(PnDeviceFacts, gpu_device) == 8);
    assert!(core::mem::offset_of!(PnDeviceFacts, driver_id) == 12);
    assert!(core::mem::offset_of!(PnDeviceFacts, driver_version) == 16);
    assert!(core::mem::offset_of!(PnDeviceFacts, vk_api) == 20);
    assert!(core::mem::offset_of!(PnDeviceFacts, ram_gb) == 24);
    assert!(core::mem::offset_of!(PnDeviceFacts, display_hz) == 26);
    assert!(core::mem::offset_of!(PnDeviceFacts, android_sdk) == 28);
    assert!(core::mem::offset_of!(PnDeviceFacts, feature_flags) == 30);
};
