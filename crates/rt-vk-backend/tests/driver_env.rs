// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use rt_vk_backend::driver_env::{pn_vkb_driver_env, pn_vkb_ubwc_hint};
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
    // whole, not cut off
    assert!(note.ends_with(" (one already set stays)"), "{note}");
    let none = (Vec::new(), String::new());
    assert_eq!(keys(c"libvulkan_panfrost.so", false), none);
    assert_eq!(keys(c"vulkan.ad07xx.so", true), none);
}

#[test]
fn turnip_on_an_adreno_740_follows_the_systems_driver() {
    let hint = |model: &CStr, version| {
        let mut note = [0; NOTE];
        // SAFETY: a string and the note's bytes in, null or a string out.
        unsafe {
            let value = pn_vkb_ubwc_hint(model.as_ptr(), version, note.as_mut_ptr(), NOTE);
            let value = (!value.is_null()).then(|| CStr::from_ptr(value).to_str().unwrap());
            (
                value,
                CStr::from_ptr(note.as_ptr()).to_str().unwrap().to_owned(),
            )
        }
    };
    let (value, note) = hint(c"Adreno740v2", 863);
    assert_eq!(value, Some("enable_tp_ubwc_flag_hint=1"));
    assert_eq!(
        note,
        "Turnip on an Adreno 740 (Adreno740v2), system driver V@0863: FD_DEV_FEATURES=enable_tp_ubwc_flag_hint=1 (DM_VK_TU_UBWC_HINT)"
    );
    assert_eq!(
        hint(c"Adreno740v2", 676).0,
        Some("enable_tp_ubwc_flag_hint=0")
    );
    for (model, version, why) in [
        (c"Adreno740v2", 0, "not found"),
        (c"Adreno750", 863, "not an Adreno 740"),
        (c"", 863, "(gpu_model \"\")"),
    ] {
        let (value, note) = hint(model, version);
        assert!(value.is_none() && note.contains(why), "{note}");
    }
}
