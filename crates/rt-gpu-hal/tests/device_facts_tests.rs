// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What the probes read off a physical device: the replay's queue family, whole extension lists, the probe's extensions.

use rt_gpu_hal::device_facts::{
    PN_HAL_NO_QUEUE, PnHalDevExts, dev_exts, pn_hal_dev_exts, pn_hal_list_complete,
    pn_hal_present_family, pn_hal_present_queue, pn_hal_queue_family, present_family, queue_family,
};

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
fn the_switch_decides_over_the_drivers_default() {
    for driver_default in [false, true] {
        assert_eq!(pn_hal_present_queue(1, 1, driver_default), 1);
        assert_eq!(pn_hal_present_queue(1, 0, driver_default), PN_HAL_NO_QUEUE);
    }
    assert_eq!(pn_hal_present_queue(1, -1, true), 1);
    assert_eq!(pn_hal_present_queue(1, -1, false), PN_HAL_NO_QUEUE);
    assert_eq!(
        pn_hal_present_queue(PN_HAL_NO_QUEUE, 1, true),
        PN_HAL_NO_QUEUE,
        "a driver without such a family"
    );
}

#[test]
fn only_a_family_without_commands_takes_the_presents() {
    // Turnip with sparse binding, and without it
    assert_eq!(present_family([0xF, 0x8]), Some(1));
    assert_eq!(present_family([0x7]), None);
    assert_eq!(
        present_family([0xF, 0xC, 0xE, 0x0]),
        None,
        "transfer or compute runs commands, and a family with nothing is none"
    );
    let f = families(&[0xF, 0x8]);
    // SAFETY: two 24-byte structures.
    assert_eq!(unsafe { pn_hal_present_family(f.as_ptr().cast(), 2) }, 1);
    // SAFETY: as above, one of them.
    assert_eq!(
        unsafe { pn_hal_present_family(f.as_ptr().cast(), 1) },
        PN_HAL_NO_QUEUE
    );
    // SAFETY: null is allowed.
    assert_eq!(
        unsafe { pn_hal_present_family(std::ptr::null(), 3) },
        PN_HAL_NO_QUEUE
    );
}
