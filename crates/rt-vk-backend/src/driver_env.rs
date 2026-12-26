// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the process environment gets before a custom Vulkan driver is opened (`vka_driver.c`).

use core::ffi::{CStr, c_char};
use core::ptr::null;

use rt_gpu_hal::panvk_hints::{PANVK_HINTS, is_panvk};
use rt_gpu_hal::turnip_hints;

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
/// (`DM_VK_PANVK_HINTS`) is on. `note` (`cap` bytes) then gets a line about them for the log.
///
/// # Safety
/// `library` must be a NUL-terminated string and `note` writable for `cap` bytes.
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
    // SAFETY: `cap` bytes per contract.
    unsafe { write_note(&panvk_note(), note, cap) };
    PANVK.as_ptr()
}

/// # Safety
/// `note` must be writable for `cap` bytes.
unsafe fn write_note(line: &str, note: *mut c_char, cap: usize) {
    if cap != 0 {
        let n = line.len().min(cap - 1);
        // SAFETY: `cap` bytes per contract.
        unsafe {
            note.cast::<u8>().copy_from_nonoverlapping(line.as_ptr(), n);
            note.add(n).write(0);
        }
    }
}

fn panvk_note() -> String {
    let set = PANVK_HINTS.map(|(k, v)| format!("{}={}", k.to_string_lossy(), v.to_string_lossy()));
    format!("PanVK hints: {} (one already set stays)", set.join(", "))
}

/// Whether Turnip needs `FD_DEV_FEATURES` on the GPU of this name (the kernel's `gpu_model`), so that the system driver's version is
/// worth looking for.
///
/// # Safety
/// `gpu_model` must be a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_ubwc_hint_needed(gpu_model: *const c_char) -> bool {
    // SAFETY: a string per contract.
    turnip_hints::needs_ubwc_hint(unsafe { CStr::from_ptr(gpu_model) }.to_bytes())
}

/// The system driver's version in a piece of its `libGLESv2_adreno.so` (863 for 512.863), 0 when it is not in there. Pieces must
/// overlap by 8 bytes.
///
/// # Safety
/// `piece` must be readable for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_adreno_version(piece: *const c_char, len: usize) -> i32 {
    // SAFETY: `len` bytes per contract.
    turnip_hints::system_version(unsafe { core::slice::from_raw_parts(piece.cast(), len) })
        .unwrap_or(0)
}

/// `FD_DEV_FEATURES` for Turnip on the GPU `gpu_model` beside a system driver of this version (0: not found), null to leave it alone.
/// `note` (`cap` bytes) gets a line about it for the log.
///
/// # Safety
/// `gpu_model` must be a NUL-terminated string and `note` writable for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_ubwc_hint(
    gpu_model: *const c_char,
    system_version: i32,
    note: *mut c_char,
    cap: usize,
) -> *const c_char {
    // SAFETY: a string per contract.
    let gpu_model = unsafe { CStr::from_ptr(gpu_model) };
    let model = gpu_model.to_string_lossy();
    let name = turnip_hints::FEATURES.to_string_lossy();
    let (line, value) = if !turnip_hints::needs_ubwc_hint(gpu_model.to_bytes()) {
        let line = format!("Turnip: not an Adreno 740 (gpu_model \"{model}\"): {name} left alone");
        (line, null())
    } else if system_version == 0 {
        let line = format!(
            "Turnip on an Adreno 740: the system driver's version was not found, {name} left alone"
        );
        (line, null())
    } else {
        let value = turnip_hints::ubwc_hint(system_version);
        let set = value.to_string_lossy();
        let line = format!(
            "Turnip on an Adreno 740 ({model}), system driver V@{system_version:04}: {name}={set} (DM_VK_TU_UBWC_HINT)"
        );
        (line, value.as_ptr())
    };
    // SAFETY: `cap` bytes per contract.
    unsafe { write_note(&line, note, cap) };
    value
}
