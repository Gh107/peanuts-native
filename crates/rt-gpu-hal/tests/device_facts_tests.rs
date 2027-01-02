// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What the probes read off a physical device: the replay's queue family, whole extension lists, the probe's extensions.

use rt_gpu_hal::device_facts::{
    PN_DEVICE_FEAT_AHB_ALIAS, PN_DEVICE_FEAT_DYNAMIC_RENDERING, PN_DEVICE_FEAT_FD_ALIAS,
    PN_DEVICE_FEAT_MESH_SHADER, PN_DEVICE_FEAT_NATIVE_BCN, PN_DEVICE_FEAT_PLACED_MAPS,
    PN_HAL_NO_QUEUE, PnDeviceFacts, PnHalDevExts, dev_exts, pn_hal_dev_exts, pn_hal_list_complete,
    pn_hal_queue_family, queue_family,
};
use rt_gpu_hal::hal::{PnDeviceTier, PnGpuBackend};

/// A VkQueueFamilyProperties array: queueFlags, then 20 bytes the pick does not read.
fn families(flags: &[u32]) -> Vec<u8> {
    flags
        .iter()
        .flat_map(|f| f.to_le_bytes().into_iter().chain([0xAAu8; 20]))
        .collect()
}

/// A VkExtensionProperties array: the name in 256 bytes, then specVersion.
fn extensions(names: &[&str]) -> Vec<u8> {
    names
        .iter()
        .flat_map(|n| {
            let mut e = vec![0u8; 260];
            e[..n.len()].copy_from_slice(n.as_bytes());
            e[256..].copy_from_slice(&7u32.to_le_bytes());
            e
        })
        .collect()
}

#[test]
fn the_first_graphics_and_compute_family_runs_the_replay() {
    assert_eq!(
        queue_family([0x4, 0x2, 0x3, 0x7]),
        Some(2),
        "transfer, compute only, then graphics + compute"
    );
    assert_eq!(
        queue_family([0x1, 0x2]),
        None,
        "graphics and compute in two families: none"
    );
    assert_eq!(queue_family([]), None);
    let f = families(&[0x2, 0x1 | 0x2 | 0x8]);
    // SAFETY: two 24-byte structures.
    assert_eq!(unsafe { pn_hal_queue_family(f.as_ptr().cast(), 2) }, 1);
    let g = families(&[0x2, 0x4]);
    // SAFETY: as above.
    assert_eq!(
        unsafe { pn_hal_queue_family(g.as_ptr().cast(), 2) },
        PN_HAL_NO_QUEUE,
        "no family 0 by default"
    );
    // SAFETY: null is allowed.
    assert_eq!(
        unsafe { pn_hal_queue_family(std::ptr::null(), 3) },
        PN_HAL_NO_QUEUE
    );
}

#[test]
fn a_list_is_whole_only_when_both_calls_succeeded() {
    assert!(pn_hal_list_complete(0, 0));
    assert!(
        !pn_hal_list_complete(0, 5),
        "VK_INCOMPLETE: the list grew between the calls"
    );
    assert!(
        !pn_hal_list_complete(-1, 0),
        "the count failed (VK_ERROR_OUT_OF_HOST_MEMORY)"
    );
}

#[test]
fn the_probe_s_extensions_with_khr_or_ext_names() {
    let e = dev_exts([
        "VK_EXT_robustness2",
        "VK_KHR_index_type_uint8",
        "VK_EXT_mesh_shader",
        "VK_ANDROID_external_memory_android_hardware_buffer",
    ]);
    assert_eq!((e.rob, e.i8, e.mesh, e.div), (1, 1, 1, 0));
    assert_eq!(
        e.ahb, 0,
        "the AHardwareBuffer import also needs the foreign queue family"
    );
    let x = extensions(&[
        "VK_KHR_vertex_attribute_divisor",
        "VK_KHR_map_memory2",
        "VK_EXT_queue_family_foreign",
        "VK_ANDROID_external_memory_android_hardware_buffer",
    ]);
    // SAFETY: four 260-byte structures.
    let c = unsafe { pn_hal_dev_exts(x.as_ptr().cast(), 4) };
    assert_eq!((c.div, c.map2, c.ahb, c.placed), (1, 1, 1, 0));
    // SAFETY: null is allowed.
    assert_eq!(
        unsafe { pn_hal_dev_exts(std::ptr::null(), 9) },
        PnHalDevExts::default()
    );
    // a name without its NUL in 256 bytes is skipped, not read past
    let mut bad = vec![b'x'; 260];
    bad[256..].copy_from_slice(&1u32.to_le_bytes());
    // SAFETY: one 260-byte structure.
    assert_eq!(
        unsafe { pn_hal_dev_exts(bad.as_ptr().cast(), 1) },
        PnHalDevExts::default()
    );
}

#[test]
fn pn_device_facts_layout_and_feature_flags() {
    assert_eq!(std::mem::size_of::<PnDeviceFacts>(), 32);
    assert_eq!(std::mem::align_of::<PnDeviceFacts>(), 4);
    assert_eq!(std::mem::offset_of!(PnDeviceFacts, backend), 0);
    assert_eq!(std::mem::offset_of!(PnDeviceFacts, tier), 1);
    assert_eq!(std::mem::offset_of!(PnDeviceFacts, dual_screen), 2);
    assert_eq!(std::mem::offset_of!(PnDeviceFacts, _pad0), 3);
    assert_eq!(std::mem::offset_of!(PnDeviceFacts, gpu_vendor), 4);
    assert_eq!(std::mem::offset_of!(PnDeviceFacts, gpu_device), 8);
    assert_eq!(std::mem::offset_of!(PnDeviceFacts, driver_id), 12);
    assert_eq!(std::mem::offset_of!(PnDeviceFacts, driver_version), 16);
    assert_eq!(std::mem::offset_of!(PnDeviceFacts, vk_api), 20);
    assert_eq!(std::mem::offset_of!(PnDeviceFacts, ram_gb), 24);
    assert_eq!(std::mem::offset_of!(PnDeviceFacts, display_hz), 26);
    assert_eq!(std::mem::offset_of!(PnDeviceFacts, android_sdk), 28);
    assert_eq!(std::mem::offset_of!(PnDeviceFacts, feature_flags), 30);

    assert_eq!(PN_DEVICE_FEAT_PLACED_MAPS, 1 << 0);
    assert_eq!(PN_DEVICE_FEAT_FD_ALIAS, 1 << 1);
    assert_eq!(PN_DEVICE_FEAT_NATIVE_BCN, 1 << 2);
    assert_eq!(PN_DEVICE_FEAT_MESH_SHADER, 1 << 3);
    assert_eq!(PN_DEVICE_FEAT_DYNAMIC_RENDERING, 1 << 4);
    assert_eq!(PN_DEVICE_FEAT_AHB_ALIAS, 1 << 5);

    let def = PnDeviceFacts::default();
    assert_eq!(def._pad0, 0);
    assert!(!def.is_unknown());

    let unknown = PnDeviceFacts {
        backend: PnGpuBackend::GenericFallback as u8,
        ..PnDeviceFacts::default()
    };
    assert!(unknown.is_unknown());

    let adreno_740 = PnDeviceFacts {
        backend: PnGpuBackend::TurnipAdreno as u8,
        tier: PnDeviceTier::HighEnd as u8,
        dual_screen: true,
        _pad0: 0,
        gpu_vendor: 0x5143,
        gpu_device: 0x4305_0a01,
        driver_id: 18,
        driver_version: 0x0600_0000,
        vk_api: (1 << 22) | (3 << 12),
        ram_gb: 16,
        display_hz: 120,
        android_sdk: 35,
        feature_flags: PN_DEVICE_FEAT_PLACED_MAPS
            | PN_DEVICE_FEAT_FD_ALIAS
            | PN_DEVICE_FEAT_NATIVE_BCN
            | PN_DEVICE_FEAT_DYNAMIC_RENDERING,
    };
    assert!(!adreno_740.is_unknown());
    assert_eq!(adreno_740.feature_flags, 0b01_0111);
}
