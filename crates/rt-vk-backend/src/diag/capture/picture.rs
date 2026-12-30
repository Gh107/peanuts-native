// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/gfx/vk_android/vka_capture.c.
//! The presented frame as a picture to look at: 8-bit RGBA rows for a PNG.

use crate::diag::draws::half_to_f32;
use rt_texture::format::vk::*;

/// A linear value as 8-bit sRGB.
fn srgb(x: f32) -> u8 {
    let s = if x <= 0.003_130_8 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    unorm(s)
}

/// Rounded to 8 bits; a NaN is 0.
fn unorm(x: f32) -> u8 {
    (x.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// An unsigned float with a 5-bit exponent and `bits` of mantissa.
fn small_float(v: u32, bits: u32) -> f32 {
    // a half has 10 bits of mantissa
    match half_to_f32((v << (10 - bits)) as u16) {
        f if f.is_finite() => f,
        _ => 65504.0,
    }
}

/// A pixel's bytes as red, green and blue.
type Rgb = fn(&[u8]) -> [u8; 3];

/// Bytes per pixel and what a pixel looks like; `None`: a format it cannot show.
fn shown(format: i32) -> Option<(usize, Rgb)> {
    fn half(p: &[u8], channel: usize) -> u8 {
        srgb(half_to_f32(u16::from_le_bytes([
            p[2 * channel],
            p[2 * channel + 1],
        ])))
    }
    fn word(p: &[u8]) -> u32 {
        u32::from_le_bytes([p[0], p[1], p[2], p[3]])
    }
    Some(match format {
        R8G8B8A8_UNORM | R8G8B8A8_SRGB | R8G8B8A8_UINT => (4, |p| [p[0], p[1], p[2]]),
        B8G8R8A8_UNORM | B8G8R8A8_SRGB => (4, |p| [p[2], p[1], p[0]]),
        A2B10G10R10_UNORM_PACK32 => (4, |p| [2, 12, 22].map(|shift| (word(p) >> shift) as u8)),
        B10G11R11_UFLOAT_PACK32 => (4, |p| {
            let v = word(p);
            [(v & 2047, 6), (v >> 11 & 2047, 6), (v >> 22, 5)]
                .map(|(v, bits)| srgb(small_float(v, bits)))
        }),
        E5B9G9R9_UFLOAT_PACK32 => (4, |p| {
            let v = word(p);
            let scale = 2f32.powi((v >> 27) as i32 - 24);
            [0, 9, 18].map(|shift| srgb((v >> shift & 511) as f32 * scale))
        }),
        R16G16B16A16_SFLOAT => (8, |p| [half(p, 0), half(p, 1), half(p, 2)]),
        R16G16_SFLOAT => (4, |p| [half(p, 0), half(p, 1), 0]),
        R16_SFLOAT => (2, |p| [half(p, 0); 3]),
        R32_SFLOAT | D32_SFLOAT | D32_SFLOAT_S8_UINT => {
            (4, |p| [unorm(f32::from_bits(word(p))); 3])
        }
        X8_D24_UNORM_PACK32 | D24_UNORM_S8_UINT => (4, |p| [p[2]; 3]),
        D16_UNORM | R16_UNORM => (2, |p| [p[1]; 3]),
        R8_UNORM | S8_UINT => (1, |p| [p[0]; 3]),
        R8G8_UNORM => (2, |p| [p[0], p[1], 0]),
        _ => return None,
    })
}

/// The rows of a PNG (a filter byte of 0, then 8-bit RGBA) of `width` times `height` pixels in `format`, rows packed.
/// `flip`: the bottom row first. Opaque, as a render target's alpha is often 0. False = a format it cannot show.
///
/// # Safety
///
/// `pixels` has the pixels, `out` has room for `(width * 4 + 1) * height` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_cap_picture(
    pixels: *const u8,
    width: u32,
    height: u32,
    format: i32,
    flip: bool,
    out: *mut u8,
) -> bool {
    let Some((size, rgb)) = shown(format) else {
        return false;
    };
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 {
        return true;
    }
    // SAFETY: as documented.
    let (pixels, out) = unsafe {
        out.write_bytes(0, (w * 4 + 1) * h);
        (
            std::slice::from_raw_parts(pixels, w * h * size),
            std::slice::from_raw_parts_mut(out, (w * 4 + 1) * h),
        )
    };
    for (y, row) in out.chunks_exact_mut(w * 4 + 1).enumerate() {
        let from = if flip { h - 1 - y } else { y };
        let line = pixels[from * w * size..].chunks_exact(size);
        for (to, p) in row[1..].chunks_exact_mut(4).zip(line) {
            let [r, g, b] = rgb(p);
            to.copy_from_slice(&[r, g, b, 255]);
        }
    }
    true
}

/// Bytes per pixel accepted by the live screenshot command, or zero.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_shot_bpp(format: i32) -> u32 {
    match format {
        R8G8B8A8_UNORM
        | R8G8B8A8_SRGB
        | B8G8R8A8_UNORM
        | B8G8R8A8_SRGB
        | A2B10G10R10_UNORM_PACK32 => 4,
        R16G16B16A16_SFLOAT => 8,
        _ => 0,
    }
}

// The screenshot command uses gamma 2.2, unlike the capture writer's sRGB curve.
// Signed values go to black and positive non-finite values go to white.
fn shot_half(bits: u16) -> u8 {
    if bits >= 0x8000 {
        return 0;
    }
    if bits >= 0x3c00 {
        return 255;
    }
    (half_to_f32(bits).powf(1.0 / 2.2) * 255.0 + 0.5) as u8
}

/// Convert a copied window texture to tightly packed RGB for the PNG worker.
///
/// # Safety
/// For a supported format, pixels and out must cover width * height pixels of
/// pn_vkb_shot_bpp(format) and three bytes respectively, without overlapping.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_shot_rgb(
    pixels: *const u8,
    width: u32,
    height: u32,
    format: i32,
    flip: bool,
    swap_rb: bool,
    out: *mut u8,
) -> bool {
    let size = pn_vkb_shot_bpp(format) as usize;
    if size == 0 || width == 0 || height == 0 {
        return false;
    }
    let row = width as usize * size;
    let Some(n) = row
        .checked_mul(height as usize)
        .filter(|&n| n <= isize::MAX as usize)
    else {
        return false;
    };
    let rgb: Rgb = if format == R16G16B16A16_SFLOAT {
        |p| [0, 2, 4].map(|i| shot_half(u16::from_le_bytes([p[i], p[i + 1]])))
    } else if let Some((_, rgb)) = shown(format) {
        rgb
    } else {
        return false;
    };
    // SAFETY: the copy has finished and the caller allocated an independent RGB buffer.
    let (pixels, out) = unsafe {
        (
            std::slice::from_raw_parts(pixels, n),
            std::slice::from_raw_parts_mut(out, n / size * 3),
        )
    };
    for (y, dst) in out.chunks_exact_mut(width as usize * 3).enumerate() {
        let sy = if flip { height as usize - 1 - y } else { y };
        for (to, p) in dst
            .chunks_exact_mut(3)
            .zip(pixels[sy * row..].chunks_exact(size))
        {
            let [r, g, b] = rgb(p);
            to.copy_from_slice(&if swap_rb { [b, g, r] } else { [r, g, b] });
        }
    }
    true
}

#[test]
fn shot_formats_and_orientation() {
    let mut rgb = [0; 6];
    let bgra = [1, 2, 3, 0, 4, 5, 6, 0];
    // SAFETY: two packed input pixels and two RGB output pixels.
    assert!(unsafe {
        pn_vkb_shot_rgb(
            bgra.as_ptr(),
            1,
            2,
            B8G8R8A8_SRGB,
            true,
            true,
            rgb.as_mut_ptr(),
        )
    });
    assert_eq!(rgb, [4, 5, 6, 1, 2, 3]);
    assert_eq!(pn_vkb_shot_bpp(R8_UNORM), 0);
    let packed = (4u32 | 8 << 10 | 12 << 20).to_le_bytes();
    // SAFETY: one packed pixel and space for two.
    assert!(unsafe {
        pn_vkb_shot_rgb(
            packed.as_ptr(),
            1,
            1,
            A2B10G10R10_UNORM_PACK32,
            false,
            false,
            rgb.as_mut_ptr(),
        )
    });
    assert_eq!(&rgb[..3], &[1, 2, 3]);
}

#[test]
fn shot_gamma_and_limits() {
    assert_eq!(pn_vkb_shot_bpp(R16G16B16A16_SFLOAT), 8);
    assert_eq!(
        [0, 0xbc00, 0x3800, 0x3c00, 0x7fff].map(shot_half),
        [0, 0, 186, 255, 255]
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(pixels: &[u8], (w, h): (u32, u32), format: i32, flip: bool) -> Option<Vec<u8>> {
        let mut out = vec![7; ((w * 4 + 1) * h) as usize];
        // SAFETY: the pixels and the room for them.
        let ok =
            unsafe { pn_vkb_cap_picture(pixels.as_ptr(), w, h, format, flip, out.as_mut_ptr()) };
        ok.then_some(out)
    }

    #[test]
    fn rows_are_opaque_and_may_be_turned_over() {
        let px = [1, 2, 3, 0, 4, 5, 6, 0];
        let row = |a: u8| [0, a + 2, a + 1, a, 255];
        let want = |rows: [u8; 2]| Some(rows.map(row).concat());
        assert_eq!(picture(&px, (1, 2), B8G8R8A8_UNORM, false), want([1, 4]));
        assert_eq!(picture(&px, (1, 2), B8G8R8A8_UNORM, true), want([4, 1]));
        assert_eq!(picture(&px, (1, 1), 0, false), None);
    }

    #[test]
    fn floats_are_shown_as_srgb() {
        let grey = |v: f32| picture(&v.to_ne_bytes(), (1, 1), R32_SFLOAT, false).map(|p| p[1]);
        assert_eq!(
            [-1.0, 0.5, 3.0, f32::NAN].map(grey),
            [0, 128, 255, 0].map(Some)
        );
        // 1.0, 0.5 and infinity as 11, 11 and 10 bits
        let px = (15u32 << 6 | 14 << 17 | 31 << 27).to_le_bytes();
        assert_eq!(
            picture(&px, (1, 1), B10G11R11_UFLOAT_PACK32, false),
            Some(vec![0, 255, 188, 255, 255])
        );
    }
}
