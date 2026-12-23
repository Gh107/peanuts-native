// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the process environment gets before a custom Vulkan driver is opened (`vka_driver.c`).

use core::ffi::{CStr, c_char};
use core::ptr::null;

use rt_gpu_hal::panvk_hints::{PANVK_HINTS, is_panvk};

/// A variable to set where the environment has none of that name. A null `key` ends a list.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbEnv {
    pub key: *const c_char,
    pub value: *const c_char,
}

// SAFETY: pointers to string constants.
unsafe impl Sync for PnVkbEnv {}

const COUNT: usize = PANVK_HINTS.len();
static PANVK: [PnVkbEnv; COUNT + 1] = {
    let mut list = [PnVkbEnv {
        key: null(),
        value: null(),
    }; COUNT + 1];
    let mut i = 0;
    while i < COUNT {
        list[i] = PnVkbEnv {
            key: PANVK_HINTS[i].0.as_ptr(),
            value: PANVK_HINTS[i].1.as_ptr(),
        };
        i += 1;
    }
    list
};

/// The variables for the driver `library` (its file name), as a list; empty unless it is PanVK and `hints`
/// (`DM_VK_PANVK_HINTS`) is on.
///
/// # Safety
/// `library` must be a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_driver_env(library: *const c_char, hints: bool) -> *const PnVkbEnv {
    // SAFETY: a string per contract.
    let panvk = hints && is_panvk(&unsafe { CStr::from_ptr(library) }.to_string_lossy());
    &PANVK[if panvk { 0 } else { COUNT }]
}
