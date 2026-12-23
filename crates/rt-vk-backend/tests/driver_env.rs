// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use rt_vk_backend::driver_env::pn_vkb_driver_env;
use std::ffi::CStr;

fn keys(library: &CStr, hints: bool) -> Vec<String> {
    // SAFETY: a string in, and a list that ends in a null key out.
    unsafe {
        let mut e = pn_vkb_driver_env(library.as_ptr(), hints);
        let mut keys = Vec::new();
        while !(*e).key.is_null() {
            assert!(!CStr::from_ptr((*e).value).is_empty());
            keys.push(CStr::from_ptr((*e).key).to_str().unwrap().to_owned());
            e = e.add(1);
        }
        keys
    }
}

#[test]
fn only_panvk_gets_its_variables_and_only_when_asked() {
    let set = keys(c"libvulkan_panfrost.so", true);
    assert_eq!(set.len(), rt_gpu_hal::panvk_hints::PANVK_HINTS.len());
    // none that drops synchronisation
    assert!(
        set.iter()
            .all(|k| k.starts_with("PANVK_") && !k.contains("BARRIER") && !k.contains("WAIT"))
    );
    assert!(keys(c"libvulkan_panfrost.so", false).is_empty());
    assert!(keys(c"vulkan.ad07xx.so", true).is_empty());
}
