// SPDX-License-Identifier: GPL-3.0-only
// The arithmetic is igawa6's C implementation in engine/host/android/av_android.h.
//! A decoded picture as RGBA for a texture. The rows are read and written through pointers: they are a decoder's and the game's.

/// Whether the swapchain is BGRA: a picture made for a texture then has red and blue swapped.
fn swapchain_is_bgra() -> bool {
    #[cfg(target_os = "android")]
    {
        unsafe extern "C" {
            /// `vka_present.c`.
            safe fn vka_swap_rb() -> std::ffi::c_int;
        }
        vka_swap_rb() != 0
    }
    #[cfg(not(target_os = "android"))]
    false
}

/// A colour as 16.16 fixed point, with the rounding in it.
fn byte(value: i32) -> u8 {
    (value >> 16).clamp(0, 255) as u8
}

const ROUND: i32 = 32768;

/// Y'CbCr to RGB in 16.16 fixed point: R = luma + `red` V, G = luma - `green` (U, V), B = luma + `blue` U.
#[derive(Clone, Copy)]
struct Matrix {
    luma: i32,
    black: i32,
    red: i32,
    green: (i32, i32),
    blue: i32,
}

impl Matrix {
    #[inline(always)]
    fn rgb(&self, y: u8, u: u8, v: u8) -> [u8; 3] {
        let luma = (i32::from(y) - self.black) * self.luma + ROUND;
        let (u, v) = (i32::from(u) - 128, i32::from(v) - 128);
        [
            byte(luma + self.red * v),
            byte(luma - self.green.0 * u - self.green.1 * v),
            byte(luma + self.blue * u),
        ]
    }
}

#[inline(always)]
fn pixel([r, g, b]: [u8; 3], swap: bool) -> [u8; 4] {
    if swap { [b, g, r, 255] } else { [r, g, b, 255] }
}

/// NV12, `stride` bytes a row in both planes, into RGBA rows `to_stride` bytes apart: BT.601 or BT.709, limited or full range.
///
/// # Safety
/// `luma` has `height` rows and `chroma` half as many (rounded up) of `width` samples, rounded up to pairs; `to` has room for `height` rows.
#[allow(clippy::too_many_arguments)] // two planes in, one out
pub(crate) unsafe fn nv12_to_rgba(
    luma: *const u8,
    chroma: *const u8,
    stride: usize,
    (width, height): (usize, usize),
    to: *mut u8,
    to_stride: usize,
    bt709: bool,
    full: bool,
) {
    let (y, c) = if full { (65536, 65536) } else { (76309, 74606) }; // 255/219, 255/224
    let scale = |v: i64| ((v * c) >> 16) as i32;
    let matrix = Matrix {
        luma: y,
        black: if full { 0 } else { 16 },
        red: scale(if bt709 { 103_206 } else { 91881 }),
        green: (
            scale(if bt709 { 12276 } else { 22553 }),
            scale(if bt709 { 30679 } else { 46802 }),
        ),
        blue: scale(if bt709 { 121_609 } else { 116_130 }),
    };
    let swap = swapchain_is_bgra();
    for row in 0..height {
        // SAFETY: the caller's contract.
        unsafe {
            let luma = luma.add(row * stride);
            let chroma = chroma.add(row / 2 * stride);
            let to = to.add(row * to_stride).cast::<[u8; 4]>();
            for x in 0..width {
                let pair = chroma.add(x & !1);
                let rgb = matrix.rgb(*luma.add(x), *pair, *pair.add(1));
                to.add(x).write(pixel(rgb, swap));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nv12(luma: &[u8], chroma: &[u8], bt709: bool, full: bool) -> Vec<[u8; 4]> {
        let mut out = vec![[0u8; 4]; luma.len()];
        // SAFETY: one row in each plane.
        unsafe {
            let size = (luma.len(), 1);
            let to = out.as_mut_ptr().cast();
            nv12_to_rgba(
                luma.as_ptr(),
                chroma.as_ptr(),
                luma.len(),
                size,
                to,
                0,
                bt709,
                full,
            );
        }
        out
    }

    #[test]
    fn nv12_colours() {
        // white, black, and BT.601's red
        let out = nv12(&[235, 16, 81, 63], &[128, 128, 90, 240], false, false);
        assert_eq!(out[..2], [[255; 4], [0, 0, 0, 255]]);
        let red = |p: [u8; 4]| p[0] >= 250 && p[1] <= 4 && p[2] <= 4 && p[3] == 255;
        assert!(red(out[2]));
        assert!(red(nv12(&[63, 63], &[102, 240], true, false)[0]));
        let full = nv12(&[255, 0], &[128, 128], true, true);
        assert_eq!([full[0][0], full[1][0]], [255, 0]);
    }
}
