// SPDX-License-Identifier: GPL-3.0-only
//! Frame generation diagnostic images from vka_framegen.c, before PNG encoding.
use super::draws::half_to_f32;
use rt_texture::format::vk::{R8_UNORM, R16G16B16A16_SFLOAT};

// Non-finite samples are drawn at full scale with their sign, but cannot
// determine the scale for any other pixel.
fn motion(pixel: &[u8]) -> [f32; 3] {
    [0, 2, 4].map(|i| {
        let value = half_to_f32(u16::from_le_bytes([pixel[i], pixel[i + 1]]));
        if value.is_finite() {
            value
        } else {
            65504.0_f32.copysign(value)
        }
    })
}

/// Expand R8 to grey, drop RGBA8 alpha, or center each half-float motion channel on grey.
///
/// # Safety
/// src supplies count packed pixels in the indicated format (four bytes for all
/// other formats). rgb receives three bytes per pixel and max receives three
/// aligned floats. The three ranges must be disjoint.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_fg_dump_rgb(
    src: *const u8,
    count: usize,
    format: i32,
    rgb: *mut u8,
    max: *mut f32,
) {
    let size = match format {
        R8_UNORM => 1,
        R16G16B16A16_SFLOAT => 8,
        _ => 4,
    };
    if count == 0 || count > isize::MAX as usize / size.max(3) {
        return;
    }
    // SAFETY: count is bounded above and the caller supplies disjoint storage.
    let (src, rgb) = unsafe {
        (
            std::slice::from_raw_parts(src, count * size),
            std::slice::from_raw_parts_mut(rgb, count * 3),
        )
    };
    let pixels = src.chunks_exact(size);
    let mut peaks = [0.0f32; 3];
    if size == 8 {
        for p in pixels.clone() {
            for (peak, v) in peaks.iter_mut().zip(motion(p)) {
                if v.abs() < 65504.0 {
                    *peak = peak.max(v.abs());
                }
            }
        }
    }
    for (to, p) in rgb.chunks_exact_mut(3).zip(pixels) {
        match size {
            1 => to.fill(p[0]),
            8 => {
                for ((out, v), peak) in to.iter_mut().zip(motion(p)).zip(peaks) {
                    let scaled = if peak > 0.0 {
                        (v / peak).clamp(-1.0, 1.0)
                    } else {
                        0.0
                    };
                    *out = (128.0 + scaled * 127.0) as u8;
                }
            }
            _ => to.copy_from_slice(&p[..3]),
        }
    }
    // SAFETY: the diagnostic caller owns three output floats.
    unsafe { max.cast::<[f32; 3]>().write(peaks) };
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn motion_limits_ignore_sentinels() {
        let src = [0x3c00u16, 0xc000, 0, 0, 0xb800, 0x7c00, 0xfbff, 0];
        let mut out = [0; 6];
        let mut peaks = [0.0; 3];
        // SAFETY: two packed half-float pixels and their output buffers.
        unsafe {
            pn_vkb_fg_dump_rgb(
                src.as_ptr().cast(),
                2,
                R16G16B16A16_SFLOAT,
                out.as_mut_ptr(),
                peaks.as_mut_ptr(),
            )
        };
        assert_eq!(peaks, [1.0, 2.0, 0.0]);
        assert_eq!(out, [255, 1, 128, 64, 255, 128]);
    }
    #[test]
    fn grey_and_generated_pixels() {
        use rt_texture::format::vk::R8G8B8A8_UNORM;
        let src = [4u8, 5, 6, 7, 8, 9, 10, 11];
        for (format, expected) in [
            (R8_UNORM, [4, 4, 4, 5, 5, 5]),
            (R8G8B8A8_UNORM, [4, 5, 6, 8, 9, 10]),
        ] {
            let mut out = [0; 6];
            let mut peaks = [1.0; 3];
            // SAFETY: bytes for at least two pixels and both outputs.
            unsafe {
                pn_vkb_fg_dump_rgb(
                    src.as_ptr(),
                    2,
                    format,
                    out.as_mut_ptr(),
                    peaks.as_mut_ptr(),
                )
            };
            assert_eq!(out, expected);
            assert_eq!(peaks, [0.0; 3]);
        }
    }
}
