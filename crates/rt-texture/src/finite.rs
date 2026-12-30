// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The non-finite texels of a float texture that comes in from guest storage (`DM_VK_UPLOAD_FINITE`).
//!
//! A texture whose first content is its storage takes the bytes the host's guest memory holds. On the Switch the GPU writes
//! its render targets into that memory, here into Vulkan images: storage a render target used before keeps older bytes.
//! Splatoon 3's Side Order reflection cube array (128x128, 78 layers, R11G11B10F) came in with NaN texels at a few face
//! edges. The GGX filter's draws keep the other faces through blending, the mip chain spread them, and every glossy surface
//! and the sky that read the cube drew black there.

const R16F: i32 = 0x05;
const R32F: i32 = 0x0a;
const RG16F: i32 = 0x11;
const RG32F: i32 = 0x16;
const RGB16F: i32 = 0x1d;
const RGB32F: i32 = 0x22;
const RGBA16F: i32 = 0x29;
const RGBA32F: i32 = 0x2e;
const R11G11B10F: i32 = 0x3f;
const RGBX16F: i32 = 0x71;
const RGBX32F: i32 = 0x76;

/// Whether [`zero_non_finite`] knows the NVN format's texels.
#[must_use]
pub fn is_float(format: i32) -> bool {
    matches!(
        format,
        R16F | R32F
            | RG16F
            | RG32F
            | RGB16F
            | RGB32F
            | RGBA16F
            | RGBA32F
            | R11G11B10F
            | RGBX16F
            | RGBX32F
    )
}

/// Zeroes the NaN and infinite channels of texels of the NVN format `format`; how many values it changed (a whole texel of
/// R11G11B10F, a channel of the others). Texels of any other format are left alone.
pub fn zero_non_finite(format: i32, texels: &mut [u8]) -> u64 {
    match format {
        R11G11B10F => each(texels, |v: [u8; 4]| {
            let v = u32::from_le_bytes(v);
            // R in bits 0 to 10, G to 21, B to 31, each with its five exponent bits on top
            let bad = [(0x7ff, 6), (0x7ff << 11, 17), (0x3ff << 22, 27)]
                .into_iter()
                .filter(|&(_, exponent)| v >> exponent & 0x1f == 0x1f)
                .fold(0, |bad, (channel, _)| bad | channel);
            (bad != 0).then_some((v & !bad).to_le_bytes())
        }),
        R16F | RG16F | RGB16F | RGBA16F | RGBX16F => each(texels, |v: [u8; 2]| {
            (u16::from_le_bytes(v) & 0x7c00 == 0x7c00).then_some([0; 2])
        }),
        R32F | RG32F | RGB32F | RGBA32F | RGBX32F => each(texels, |v: [u8; 4]| {
            (!f32::from_le_bytes(v).is_finite()).then_some([0; 4])
        }),
        _ => 0,
    }
}

/// Every whole `N` bytes through `fix`; how many it changed.
fn each<const N: usize>(bytes: &mut [u8], fix: impl Fn([u8; N]) -> Option<[u8; N]>) -> u64 {
    let mut changed = 0;
    for value in bytes.chunks_exact_mut(N) {
        let mut v = [0; N];
        v.copy_from_slice(value);
        if let Some(fixed) = fix(v) {
            value.copy_from_slice(&fixed);
            changed += 1;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    #[test]
    fn packed_floats_lose_only_their_bad_channels() {
        let rgb = |r: u32, g: u32, b: u32| r | g << 11 | b << 22;
        let one = rgb(0x3c0, 0x3c0, 0x1e0);
        let mut texels = bytes(&[
            one,
            rgb(0x7c1, 0x3c0, 0x1e0),
            rgb(0x3c0, 0x7c0, 0x1e0),
            rgb(0x3c0, 0x3c0, 0x3e1),
            rgb(0x7ff, 0x7ff, 0x3ff),
            rgb(0x7bf, 0x7bf, 0x3df),
            0,
            rgb(1, 1, 1),
        ]);
        let want = bytes(&[
            one,
            rgb(0, 0x3c0, 0x1e0),
            rgb(0x3c0, 0, 0x1e0),
            rgb(0x3c0, 0x3c0, 0),
            0,
            rgb(0x7bf, 0x7bf, 0x3df),
            0,
            rgb(1, 1, 1),
        ]);
        assert_eq!(zero_non_finite(R11G11B10F, &mut texels), 4);
        assert_eq!(texels, want);
        assert_eq!(zero_non_finite(R11G11B10F, &mut texels), 0);
    }

    #[test]
    fn halves_and_floats_that_are_not_finite_become_zero() {
        let halves = [0x3c00u16, 0x7c00, 0xfc00, 0x7e00, 0x7bff, 0x8001];
        let mut texels: Vec<u8> = halves.iter().flat_map(|h| h.to_le_bytes()).collect();
        assert_eq!(zero_non_finite(RGBA16F, &mut texels), 3);
        let want = [0x3c00u16, 0, 0, 0, 0x7bff, 0x8001];
        let want: Vec<u8> = want.iter().flat_map(|h| h.to_le_bytes()).collect();
        assert_eq!(texels, want);

        let floats = [1.0, f32::INFINITY, f32::NEG_INFINITY, f32::NAN, f32::MAX];
        let mut texels = bytes(&floats.map(f32::to_bits));
        assert_eq!(zero_non_finite(RG32F, &mut texels), 3);
        assert_eq!(
            texels,
            bytes(&[1.0, 0.0, 0.0, 0.0, f32::MAX].map(f32::to_bits))
        );
        for (format, bad) in [(RGBX16F, 4), (RGBX32F, 2)] {
            let mut texels = [0xff; 8];
            assert!(is_float(format));
            assert_eq!(zero_non_finite(format, &mut texels), bad);
            assert_eq!(texels, [0; 8]);
        }
    }

    #[test]
    fn other_formats_and_part_of_a_texel_are_left_alone() {
        const RGBA8: i32 = 0x25;
        const R32UI: i32 = 0x0b;
        for format in [RGBA8, R32UI] {
            let mut texels = [0xff; 8];
            assert!(!is_float(format));
            assert_eq!(zero_non_finite(format, &mut texels), 0);
            assert_eq!(texels, [0xff; 8]);
        }
        assert!(is_float(R11G11B10F));
        let mut part = [0xff; 3];
        assert_eq!(zero_non_finite(R11G11B10F, &mut part), 0);
        assert_eq!(part, [0xff; 3]);
    }
}
