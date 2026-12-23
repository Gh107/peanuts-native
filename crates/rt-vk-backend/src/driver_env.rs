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
/// (`DM_VK_PANVK_HINTS`) is on. For the log, `note` (`cap` bytes) then gets what they set and what the environment has
/// already and keeps: the caller sets them after this.
///
/// # Safety
/// `library` must be a NUL-terminated string and `note` writable for `cap` bytes; no other thread changes the environment.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_driver_env(
    library: *const c_char,
    hints: bool,
    note: *mut c_char,
    cap: usize,
) -> *const PnVkbEnv {
    // SAFETY: a string per contract.
    if !hints || !is_panvk(&unsafe { CStr::from_ptr(library) }.to_string_lossy()) {
        return PANVK[COUNT..].as_ptr();
    }
    let line = panvk_note(|key| std::env::var_os(key).is_some());
    if cap != 0 {
        let n = line.len().min(cap - 1);
        // SAFETY: `cap` bytes per contract.
        unsafe {
            note.cast::<u8>().copy_from_nonoverlapping(line.as_ptr(), n);
            note.add(n).write(0);
        }
    }
    PANVK.as_ptr()
}

fn panvk_note(kept: impl Fn(&str) -> bool) -> String {
    let (mut set, mut have) = (Vec::new(), Vec::new());
    for (key, value) in PANVK_HINTS {
        let (key, value) = (key.to_string_lossy(), value.to_string_lossy());
        if kept(&key) {
            have.push(key.into_owned());
        } else {
            set.push(format!("{key}={value}"));
        }
    }
    let list = |names: Vec<String>| match names.len() {
        0 => "none".to_owned(),
        _ => names.join(", "),
    };
    format!("PanVK hints: {} (kept: {})", list(set), list(have))
}
