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

static TURNIP_OQ_WFI: [PnVkbEnv; 2] = [
    PnVkbEnv {
        key: c"TU_OQ_WFI".as_ptr(),
        value: c"2".as_ptr(),
    },
    PnVkbEnv {
        key: null(),
        value: null(),
    },
];

fn driver_env_for(library: &str, hints: bool, wfi_skip: bool) -> (*const PnVkbEnv, Option<String>) {
    if wfi_skip && turnip_hints::is_turnip(library.as_bytes()) {
        return (
            TURNIP_OQ_WFI.as_ptr(),
            Some("Turnip: TU_OQ_WFI=2 (supportsQueryWaitSkip)".into()),
        );
    }
    if hints && is_panvk(library) {
        return (PANVK.as_ptr(), Some(panvk_note()));
    }
    (PANVK[COUNT..].as_ptr(), None)
}

/// The variables for the driver `library` (its file name), as a list: `TU_OQ_WFI=2` for Turnip when
/// `meta.json` advertised `"supportsQueryWaitSkip": true`, or PanVK hints when `hints`
/// (`DM_VK_PANVK_HINTS`) is on. `note` (`cap` bytes) gets or appends a line about them for the log.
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
    let lib = unsafe { CStr::from_ptr(library) }.to_string_lossy();
    let (list, line) = driver_env_for(&lib, hints, crate::custom_driver::query_wait_skip());
    if let Some(line) = line {
        // SAFETY: `cap` bytes per contract.
        unsafe { append_note(&line, note, cap) };
    }
    list
}

/// # Safety
/// `note` must be writable for `cap` bytes.
unsafe fn append_note(line: &str, note: *mut c_char, cap: usize) {
    if cap == 0 || note.is_null() {
        return;
    }
    // SAFETY: `cap` bytes per contract.
    let bytes = unsafe { core::slice::from_raw_parts(note.cast::<u8>(), cap) };
    let used = bytes.iter().position(|&b| b == 0).unwrap_or(0);
    if used == 0 {
        // SAFETY: `cap` bytes per contract.
        unsafe { write_note(line, note, cap) };
        return;
    }
    let sep = b"; ";
    let avail = (cap - 1).saturating_sub(used);
    if avail <= sep.len() {
        return;
    }
    let n = line.len().min(avail - sep.len());
    // SAFETY: `cap` bytes per contract and `used + sep.len() + n < cap`.
    unsafe {
        note.add(used)
            .cast::<u8>()
            .copy_from_nonoverlapping(sep.as_ptr(), sep.len());
        note.add(used + sep.len())
            .cast::<u8>()
            .copy_from_nonoverlapping(line.as_ptr(), n);
        note.add(used + sep.len() + n).write(0);
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turnip_gets_tu_oq_wfi_2_when_meta_advertises_wait_skip() {
        for lib in ["vulkan.ad07xx.so", "libvulkan_freedreno.so"] {
            let (list, note) = driver_env_for(lib, false, true);
            // SAFETY: static null-terminated `PnVkbEnv` array.
            unsafe {
                assert!(!(*list).key.is_null());
                assert_eq!(CStr::from_ptr((*list).key), c"TU_OQ_WFI");
                assert_eq!(CStr::from_ptr((*list).value), c"2");
                assert!((*list.add(1)).key.is_null());
            }
            assert!(note.unwrap().contains("TU_OQ_WFI=2"));
        }
        // Non-Turnip or without meta flag stays empty.
        let (list, note) = driver_env_for("vulkan.adreno.so", false, true);
        // SAFETY: static empty sentinel.
        assert!(unsafe { (*list).key.is_null() } && note.is_none());
        let (list, note) = driver_env_for("libvulkan_freedreno.so", false, false);
        // SAFETY: static empty sentinel.
        assert!(unsafe { (*list).key.is_null() } && note.is_none());
    }

    #[test]
    fn append_note_preserves_existing_ubwc_note() {
        let mut buf = [0 as c_char; 96];
        // SAFETY: buffer is writable for 96 bytes.
        unsafe {
            write_note("Turnip UBWC", buf.as_mut_ptr(), buf.len());
            append_note("Turnip: TU_OQ_WFI=2", buf.as_mut_ptr(), buf.len());
            assert_eq!(
                CStr::from_ptr(buf.as_ptr()).to_str().unwrap(),
                "Turnip UBWC; Turnip: TU_OQ_WFI=2"
            );
        }
    }
}

/// Boolean grammar of the live control file. An empty value restores the
/// switch default. Unlike startup options, controls compare the entire value.
///
/// # Safety
/// A non-null value must point to a readable NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_live_control_bool(value: *const c_char, fallback: bool) -> bool {
    if value.is_null() {
        return fallback;
    }
    // SAFETY: the control dispatcher supplies a NUL-terminated value.
    let bytes = unsafe { CStr::from_ptr(value) }.to_bytes();
    rt_config::live::live_control_bool(bytes, fallback)
}

#[test]
fn live_boolean_uses_the_whole_control_value() {
    // SAFETY: each input is null or a static C string.
    unsafe {
        for fallback in [true, false] {
            assert_eq!(pn_live_control_bool(std::ptr::null(), fallback), fallback);
            assert_eq!(pn_live_control_bool(c"".as_ptr(), fallback), fallback);
            for word in [c"0", c"FaLsE", c"Off", c"NO"] {
                assert!(!pn_live_control_bool(word.as_ptr(), fallback));
            }
            for word in [c"1", c"-1", c"0.0", c"off ", c"other"] {
                assert!(pn_live_control_bool(word.as_ptr(), fallback));
            }
        }
    }
}
