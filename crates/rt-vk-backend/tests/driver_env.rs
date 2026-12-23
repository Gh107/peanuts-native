// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use rt_vk_backend::driver_env::pn_vkb_driver_env;
use std::ffi::CStr;

/// `g_ubwc_note` of `vka_driver.c`.
const NOTE: usize = 200;

fn keys(library: &CStr, hints: bool) -> (Vec<String>, String) {
    let mut note = [0; NOTE];
    // SAFETY: a string in, and a list that ends in a null key out.
    unsafe {
        let mut e = pn_vkb_driver_env(library.as_ptr(), hints, note.as_mut_ptr(), NOTE);
        let mut keys = Vec::new();
        while !(*e).key.is_null() {
            assert!(!CStr::from_ptr((*e).value).is_empty());
            keys.push(CStr::from_ptr((*e).key).to_str().unwrap().to_owned());
            e = e.add(1);
        }
        (
            keys,
            CStr::from_ptr(note.as_ptr()).to_str().unwrap().to_owned(),
        )
    }
}

#[test]
fn only_panvk_gets_its_variables_and_only_when_asked() {
    // SAFETY: the one test of this program.
    unsafe { std::env::set_var("PANVK_PUSH_SKIP", "3") };
    let (set, note) = keys(c"libvulkan_panfrost.so", true);
    assert_eq!(set.len(), rt_gpu_hal::panvk_hints::PANVK_HINTS.len());
    // none that drops synchronisation
    assert!(
        set.iter()
            .all(|k| k.starts_with("PANVK_") && !k.contains("BARRIER") && !k.contains("WAIT"))
    );
    assert!(
        note.starts_with("PanVK hints: PANVK_") && note.contains("=1, PANVK_"),
        "{note}"
    );
    assert!(note.ends_with(" (kept: PANVK_PUSH_SKIP)"), "{note}");
    assert!(!note.contains("PANVK_PUSH_SKIP="), "{note}");
    let none = (Vec::new(), String::new());
    assert_eq!(keys(c"libvulkan_panfrost.so", false), none);
    assert_eq!(keys(c"vulkan.ad07xx.so", true), none);
}
