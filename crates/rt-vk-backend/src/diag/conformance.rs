// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the conformance suite (`vka_conformance.c`) asks of Rust: a value of the readiness report.

use rt_gpu_hal::rgba8_max_diff;
use std::ffi::{CStr, c_char, c_int};

/// The text behind `"key":` in a flat JSON object.
fn behind<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let (_, rest) = json.split_once(&format!("\"{key}\""))?;
    Some(rest.split_once(':')?.1.trim_start())
}

fn text(json: &str, key: &str) -> Option<String> {
    let mut chars = behind(json, key)?.strip_prefix('"')?.chars();
    let mut out = String::new();
    while let Some(c) = chars.next().filter(|c| *c != '"') {
        out.push(if c == '\\' { chars.next()? } else { c });
    }
    Some(out)
}

fn number(json: &str, key: &str) -> Option<i32> {
    let rest = behind(json, key)?;
    let ends = |c: char| !(c.is_ascii_digit() || c == '-');
    rest[..rest.find(ends).unwrap_or(rest.len())].parse().ok()
}

/// The string `key` of the flat object `json`, cut to `cap` bytes with its zero; false, and an empty one: it has none.
///
/// # Safety
/// `json` and `key` are strings, `out` has room for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_conf_text(
    json: *const c_char,
    key: *const c_char,
    out: *mut c_char,
    cap: usize,
) -> bool {
    // SAFETY: the caller's strings.
    let [json, key] = unsafe { [json, key].map(|s| CStr::from_ptr(s).to_string_lossy()) };
    let found = text(&json, &key);
    // SAFETY: the caller's room.
    unsafe { put_text(found.as_deref().unwrap_or(""), out, cap) };
    found.is_some()
}

/// `text` to `out`, cut to `cap` bytes with its zero.
///
/// # Safety
/// `out` has room for `cap` bytes.
pub(super) unsafe fn put_text(text: &str, out: *mut c_char, cap: usize) {
    let n = text.len().min(cap.saturating_sub(1));
    if cap != 0 {
        // SAFETY: `n` + 1 of the `cap` bytes.
        unsafe {
            out.cast::<u8>().copy_from_nonoverlapping(text.as_ptr(), n);
            out.add(n).write(0);
        }
    }
}

/// The number `key` of it, `none` when it has none.
///
/// # Safety
/// `json` and `key` are strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_conf_number(
    json: *const c_char,
    key: *const c_char,
    none: c_int,
) -> c_int {
    // SAFETY: the caller's strings.
    let [json, key] = unsafe { [json, key].map(|s| CStr::from_ptr(s).to_string_lossy()) };
    number(&json, &key).unwrap_or(none)
}

/// The processor the suite was built for.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_conf_arch() -> *const c_char {
    let arch = match std::env::consts::ARCH {
        "aarch64" => c"aarch64",
        "x86_64" => c"x86_64",
        "arm" => c"arm",
        _ => c"unknown",
    };
    arch.as_ptr()
}

/// How far two RGBA8 colours are apart, in the channel where they are most.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_conf_apart(a: u32, b: u32) -> c_int {
    rgba8_max_diff(a, b)
}

/// The expected RGBA8_UNORM pixel for a clear or a solid draw, red in the low byte.
///
/// # Safety
/// The colour points to four normalized floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_conf_rgba8(colour: *const f32) -> u32 {
    // SAFETY: the conformance probes supply a complete four-channel colour.
    let rgba = unsafe { colour.cast::<[f32; 4]>().read() };
    u32::from_le_bytes(rgba.map(|c| (c * 255.0 + 0.5) as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conformance_rgba8_rounds_each_channel() {
        for (rgba, pixel) in [
            ([0.0, 0.5, 1.0, 0.25], 0x40ff8000),
            ([1.0, 0.0, 0.499, 1.0], 0xff7f00ff),
            ([0.0; 4], 0),
        ] {
            // SAFETY: all four channels are present.
            assert_eq!(unsafe { pn_vkb_conf_rgba8(rgba.as_ptr()) }, pixel);
        }
    }

    #[test]
    fn values_of_a_flat_object() {
        let json = r#"{"gpu_name": "Mali \"G57\"", "driver_id":9,"vendor_id" : "ARM", "n": -4 }"#;
        assert_eq!(text(json, "gpu_name").as_deref(), Some("Mali \"G57\""));
        assert_eq!(text(json, "vendor_id").as_deref(), Some("ARM"));
        assert_eq!(
            (number(json, "driver_id"), number(json, "n")),
            (Some(9), Some(-4))
        );
        assert_eq!(
            (text(json, "driver_id"), number(json, "gone")),
            (None, None)
        );
        // SAFETY: a string for good.
        let arch = unsafe { CStr::from_ptr(pn_vkb_conf_arch()) };
        assert_eq!(arch.to_str(), Ok(std::env::consts::ARCH));
        let mut out = [1; 4];
        // SAFETY: strings, and room for four bytes.
        let found = unsafe {
            pn_vkb_conf_text(
                c"{\"a\":\"bcdef\"}".as_ptr(),
                c"a".as_ptr(),
                out.as_mut_ptr(),
                4,
            )
        };
        assert_eq!((found, out.map(|c| c as u8)), (true, *b"bcd\0"));
    }
}
