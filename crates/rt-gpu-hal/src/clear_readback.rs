// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Pixel comparison for the gfx.clear.readback conformance scenario: RGBA8
// clear colours read back from an RGBA8 target, checked per channel.

/// Maximum per-channel difference between two RGBA8 texel values (0..=255).
///
/// Channels are packed little-endian as R, G, B, A in the low to high bytes,
/// matching the NVN RGBA8 layout used by the conformance report metrics.
pub fn rgba8_max_diff(observed: u32, expected: u32) -> i32 {
    let mut max_diff = 0i32;
    for ch in 0..4 {
        let shift = 8 * ch;
        let a = ((observed >> shift) & 0xFF) as i32;
        let b = ((expected >> shift) & 0xFF) as i32;
        let diff = (a - b).abs();
        if diff > max_diff {
            max_diff = diff;
        }
    }
    max_diff
}

/// Checks a full clear and a scissored clear readback against expected RGBA8 texels.
///
/// `max_diff` is the inclusive per-channel tolerance. Returns the two measured
/// differences together with whether both were within tolerance.
pub fn check_clear_readback(
    observed_full: u32,
    observed_scissor: u32,
    expected_full: u32,
    expected_scissor: u32,
    max_diff: i32,
) -> (i32, i32, bool) {
    let full = rgba8_max_diff(observed_full, expected_full);
    let scissor = rgba8_max_diff(observed_scissor, expected_scissor);
    let ok = max_diff >= 0 && full <= max_diff && scissor <= max_diff;
    (full, scissor, ok)
}

/// C ABI for the `gfx.clear.readback` scenario.
///
/// Writes the full-clear and scissored-clear channel differences into
/// `full_px_diff` and `scissor_px_diff` and returns whether both are within
/// `max_diff`. Null output pointers are allowed (the matching difference is
/// still computed and reported through the return value).
///
/// # Safety
/// Each non-null output pointer must be valid and writable for an `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_gfx_clear_readback_check(
    observed_full: u32,
    observed_scissor: u32,
    expected_full: u32,
    expected_scissor: u32,
    max_diff: i32,
    full_px_diff: *mut i32,
    scissor_px_diff: *mut i32,
) -> bool {
    let (full, scissor, ok) = check_clear_readback(
        observed_full,
        observed_scissor,
        expected_full,
        expected_scissor,
        max_diff,
    );
    if !full_px_diff.is_null() {
        // SAFETY: the caller guarantees a writable pointer when non-null.
        unsafe { *full_px_diff = full };
    }
    if !scissor_px_diff.is_null() {
        // SAFETY: the caller guarantees a writable pointer when non-null.
        unsafe { *scissor_px_diff = scissor };
    }
    ok
}
