// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the conformance suite (`host/conformance.rs`) and its checks share: values of the driver's profile, a text for a caller's
//! buffer and an expected pixel.

use std::ffi::c_char;

/// The text behind `"key":` in a flat JSON object.
fn behind<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let (_, rest) = json.split_once(&format!("\"{key}\""))?;
    Some(rest.split_once(':')?.1.trim_start())
}

pub(super) fn text(json: &str, key: &str) -> Option<String> {
    let mut chars = behind(json, key)?.strip_prefix('"')?.chars();
    let mut out = String::new();
    while let Some(c) = chars.next().filter(|c| *c != '"') {
        out.push(if c == '\\' { chars.next()? } else { c });
    }
    Some(out)
}

pub(super) fn number(json: &str, key: &str) -> Option<i32> {
    let rest = behind(json, key)?;
    let ends = |c: char| !(c.is_ascii_digit() || c == '-');
    rest[..rest.find(ends).unwrap_or(rest.len())].parse().ok()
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

/// The processor the suite was built for.
pub(super) fn arch() -> &'static str {
    match std::env::consts::ARCH {
        known @ ("aarch64" | "x86_64" | "arm") => known,
        _ => "unknown",
    }
}

/// The expected RGBA8_UNORM pixel for a clear or a solid draw, red in the low byte.
pub(super) fn rgba8(colour: [f32; 4]) -> u32 {
    u32::from_le_bytes(colour.map(|c| (c * 255.0 + 0.5) as u8))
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
            assert_eq!(rgba8(rgba), pixel);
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
        assert_eq!(arch(), std::env::consts::ARCH);
        let mut out = [1; 4];
        // SAFETY: room for four bytes.
        unsafe { put_text("bcdef", out.as_mut_ptr(), 4) };
        assert_eq!(out.map(|c| c as u8), *b"bcd\0");
    }
}
