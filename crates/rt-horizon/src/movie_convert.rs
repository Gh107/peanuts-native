// SPDX-License-Identifier: GPL-3.0-only
// The arithmetic is igawa6's C implementation in engine/host/hle_movie.c and engine/host/android/av_android.h.
//! A decoded picture as the layouts games read: NV12, or RGBA for a texture. A smaller picture than what is asked for is padded with black,
//! a larger one cropped. The rows are read and written through pointers: they are a decoder's and the game's.

use std::ptr::copy_nonoverlapping;
use std::slice::from_raw_parts;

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

/// The colour space a picture declares.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Space {
    Unknown,
    Bt601,
    Bt709,
    Bt2020,
}

impl Space {
    /// `vpx_color_space_t`; the values `movie_av1.rs` gives are among them.
    pub(crate) fn of_vpx(value: i32) -> Self {
        match value {
            0 => Self::Unknown,
            2 => Self::Bt709,
            5 => Self::Bt2020,
            _ => Self::Bt601,
        }
    }
}

/// Room for `n` bytes, or `None` without memory: a picture is 14 MB in some games.
pub(crate) fn room(n: usize) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(n).ok()?;
    Some(bytes)
}

/// Where the chroma of a decoder's picture is, with the bytes from a row to the next.
#[derive(Clone, Copy)]
pub(crate) enum Chroma {
    /// U and V in turn.
    Pairs(*const u8, usize),
    /// A plane each.
    Planes(*const u8, *const u8, usize),
}

/// A picture of the host's own, in three planes without gaps.
pub(crate) struct Picture {
    bytes: Vec<u8>,
    pub width: usize,
    pub height: usize,
    space: Space,
    full_range: bool,
    /// It as RGBA too, made ahead.
    pub rgba: Option<Vec<u8>>,
}

impl Picture {
    /// A copy of a decoder's picture; `None` without memory.
    ///
    /// # Safety
    /// The planes are readable: `width` by `height` luma samples, half as many in both ways, rounded up, of the others.
    pub(crate) unsafe fn copy(
        (luma, stride): (*const u8, usize),
        chroma: Chroma,
        (width, height): (usize, usize),
        (space, full_range): (Space, bool),
    ) -> Option<Self> {
        let (half, rows) = (width.div_ceil(2), height.div_ceil(2));
        let mut bytes = room(width * height + 2 * half * rows)?;
        let mut plane = |at: *const u8, stride: usize, width: usize, rows: usize| {
            for y in 0..rows {
                // SAFETY: the caller's contract.
                bytes.extend_from_slice(unsafe { from_raw_parts(at.add(y * stride), width) });
            }
        };
        plane(luma, stride, width, height);
        match chroma {
            Chroma::Planes(u, v, stride) => {
                plane(u, stride, half, rows);
                plane(v, stride, half, rows);
            }
            Chroma::Pairs(at, stride) => {
                for second in 0..2 {
                    for y in 0..rows {
                        // SAFETY: the caller's contract.
                        let row = unsafe { from_raw_parts(at.add(y * stride), 2 * half) };
                        bytes.extend(row.iter().skip(second).step_by(2));
                    }
                }
            }
        }
        Some(Self {
            bytes,
            width,
            height,
            space,
            full_range,
            rgba: None,
        })
    }

    /// A copy of a picture in three planes; `None` without memory.
    ///
    /// # Safety
    /// As [`Picture::copy`].
    pub(crate) unsafe fn of(picture: &I420) -> Option<Self> {
        let I420 {
            planes: [luma, u, v],
            strides,
            ..
        } = *picture;
        debug_assert_eq!(strides[1], strides[2]);
        let size = (picture.width, picture.height);
        let colour = (picture.space, picture.full_range);
        // SAFETY: the caller's contract.
        unsafe {
            Self::copy(
                (luma, strides[0]),
                Chroma::Planes(u, v, strides[1]),
                size,
                colour,
            )
        }
    }

    pub(crate) fn planes(&self) -> I420 {
        let (width, height) = (self.width, self.height);
        let half = width.div_ceil(2);
        let (_, chroma) = self.bytes.split_at(width * height);
        let (u, v) = chroma.split_at(half * height.div_ceil(2));
        I420 {
            planes: [self.bytes.as_ptr(), u.as_ptr(), v.as_ptr()],
            strides: [width, half, half],
            width,
            height,
            space: self.space,
            full_range: self.full_range,
        }
    }
}

/// An 8-bit 4:2:0 picture in three planes.
#[derive(Clone, Copy)]
pub(crate) struct I420 {
    pub planes: [*const u8; 3],
    pub strides: [usize; 3],
    pub width: usize,
    pub height: usize,
    pub space: Space,
    pub full_range: bool,
}

impl I420 {
    /// NV12: the Y plane (`width` bytes a row, `height` rows), then the interleaved UV plane (`width` bytes a row, half as many rows).
    ///
    /// # Safety
    /// The planes are readable; `to` has room for `width * height * 3 / 2` bytes.
    pub(crate) unsafe fn to_nv12(self, to: *mut u8, width: usize, height: usize) {
        let (w, h) = (self.width.min(width), self.height.min(height));
        // SAFETY: the caller's contract; nothing goes beyond the smaller of the two pictures.
        unsafe {
            let chroma = to.add(width * height);
            if w < width || h < height {
                to.write_bytes(16, width * height);
                chroma.write_bytes(128, width * height / 2);
            }
            for y in 0..h {
                copy_nonoverlapping(
                    self.planes[0].add(y * self.strides[0]),
                    to.add(y * width),
                    w,
                );
            }
            let pairs = w.div_ceil(2).min(width / 2);
            for y in 0..h.div_ceil(2).min(height / 2) {
                let u = self.planes[1].add(y * self.strides[1]);
                let v = self.planes[2].add(y * self.strides[2]);
                let to = chroma.add(y * width).cast::<[u8; 2]>();
                for x in 0..pairs {
                    to.add(x).write([*u.add(x), *v.add(x)]);
                }
            }
        }
    }

    /// RGBA (4 * `width` bytes a row) by the colour space and range the picture declares; when undeclared BT.709 from 720 lines up, else
    /// BT.601.
    ///
    /// # Safety
    /// The planes are readable; `to` has room for `width * height * 4` bytes.
    pub(crate) unsafe fn to_rgba(self, to: *mut u8, width: usize, height: usize) {
        let matrix = self.matrix(height);
        let (w, h) = (self.width.min(width), self.height.min(height));
        let swap = swapchain_is_bgra();
        let to = to.cast::<[u8; 4]>();
        // SAFETY: the caller's contract; nothing goes beyond the smaller of the two pictures.
        unsafe {
            if w < width || h < height {
                for i in 0..width * height {
                    to.add(i).write([0, 0, 0, 255]);
                }
            }
            for y in 0..h {
                let row = [
                    self.planes[0].add(y * self.strides[0]),
                    self.planes[1].add(y / 2 * self.strides[1]),
                    self.planes[2].add(y / 2 * self.strides[2]),
                ];
                let to = to.add(y * width);
                #[cfg(target_arch = "aarch64")]
                let done = if rt_config::env_store::movie_rgba_neon() {
                    neon::row(row, to.cast(), w, &matrix, swap)
                } else {
                    0
                };
                #[cfg(not(target_arch = "aarch64"))]
                let done = 0;
                for x in done..w {
                    let rgb = matrix.rgb(*row[0].add(x), *row[1].add(x / 2), *row[2].add(x / 2));
                    to.add(x).write(pixel(rgb, swap));
                }
            }
        }
    }

    fn matrix(&self, height: usize) -> Matrix {
        let bt709 = match self.space {
            Space::Bt709 => true,
            Space::Unknown => height >= 720,
            _ => false,
        };
        let (y, c) = if self.full_range {
            (1.0, 1.0)
        } else {
            (255.0 / 219.0, 255.0 / 224.0)
        };
        let fixed = |v: f64| (v * c * 65536.0) as i32;
        let (red, green, blue) = if bt709 {
            (1.5748, (0.1873, 0.4681), 1.8556)
        } else {
            (1.402, (0.3441, 0.7141), 1.772)
        };
        Matrix {
            luma: (y * 65536.0) as i32,
            black: if self.full_range { 0 } else { 16 },
            red: fixed(red),
            green: (fixed(green.0), fixed(green.1)),
            blue: fixed(blue),
        }
    }
}

/// [`Matrix::rgb`] 16 pixels at a time: a 2560x1440 AV1 picture each video frame (Fire Emblem Fortune's Weave).
#[cfg(target_arch = "aarch64")]
mod neon {
    use super::{Matrix, ROUND};
    use std::arch::aarch64::*;

    /// The pixels of the row that are done, a multiple of 16.
    ///
    /// # Safety
    /// As [`super::I420::to_rgba`], for one row of `width` pixels.
    pub(super) unsafe fn row(
        [luma, u, v]: [*const u8; 3],
        to: *mut u8,
        width: usize,
        matrix: &Matrix,
        swap: bool,
    ) -> usize {
        let done = width / 16 * 16;
        // SAFETY: the caller's contract; arm64 has NEON.
        unsafe {
            let black = vdupq_n_s16(matrix.black as i16);
            let middle = vdupq_n_s16(128);
            let round = vdupq_n_s32(ROUND);
            let wide = |v: uint8x8_t, less| vsubq_s16(vreinterpretq_s16_u16(vmovl_u8(v)), less);
            for x in (0..done).step_by(16) {
                let y16 = vld1q_u8(luma.add(x));
                let (u8s, v8s) = (vld1_u8(u.add(x / 2)), vld1_u8(v.add(x / 2)));
                // a chroma sample for two pixels
                let (uu, vv) = (vzip_u8(u8s, u8s), vzip_u8(v8s, v8s));
                let half = |y: uint8x8_t, u: uint8x8_t, v: uint8x8_t| {
                    let (y, u, v) = (wide(y, black), wide(u, middle), wide(v, middle));
                    let quarter = |y: int16x4_t, u: int16x4_t, v: int16x4_t| {
                        let (u, v) = (vmovl_s16(u), vmovl_s16(v));
                        let y = vaddq_s32(vmulq_n_s32(vmovl_s16(y), matrix.luma), round);
                        let green =
                            vmlsq_n_s32(vmlsq_n_s32(y, u, matrix.green.0), v, matrix.green.1);
                        [
                            vqmovun_s32(vshrq_n_s32::<16>(vmlaq_n_s32(y, v, matrix.red))),
                            vqmovun_s32(vshrq_n_s32::<16>(green)),
                            vqmovun_s32(vshrq_n_s32::<16>(vmlaq_n_s32(y, u, matrix.blue))),
                        ]
                    };
                    let low = quarter(vget_low_s16(y), vget_low_s16(u), vget_low_s16(v));
                    let high = quarter(vget_high_s16(y), vget_high_s16(u), vget_high_s16(v));
                    let join = |i: usize| vqmovn_u16(vcombine_u16(low[i], high[i]));
                    [join(0), join(1), join(2)]
                };
                let first = half(vget_low_u8(y16), uu.0, vv.0);
                let second = half(vget_high_u8(y16), uu.1, vv.1);
                let colour = |i: usize| vcombine_u8(first[i], second[i]);
                let (red, blue) = if swap { (2, 0) } else { (0, 2) };
                let pixels = uint8x16x4_t(colour(red), colour(1), colour(blue), vdupq_n_u8(255));
                vst4q_u8(to.add(4 * x), pixels);
            }
        }
        done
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

    /// Both chroma layouts give the same picture, whose planes are what was copied.
    #[test]
    fn a_picture_of_the_hosts_own() {
        let (width, height) = (5, 3);
        let luma: Vec<u8> = (0..8 * 3).collect();
        let pairs: Vec<u8> = (100..100 + 8 * 2).collect();
        let every_second =
            |from: usize| -> Vec<u8> { pairs.iter().skip(from).step_by(2).copied().collect() };
        let (u, v) = (every_second(0), every_second(1));
        for chroma in [
            Chroma::Pairs(pairs.as_ptr(), 8),
            Chroma::Planes(u.as_ptr(), v.as_ptr(), 4),
        ] {
            let colour = (Space::Bt709, true);
            // SAFETY: rows of 8 and 4 bytes.
            let picture = unsafe {
                Picture::copy((luma.as_ptr(), 8), chroma, (width, height), colour).unwrap()
            };
            let seen = picture.planes();
            assert_eq!((seen.space, seen.full_range), colour);
            // SAFETY: its own planes.
            let row = |p: usize, y: usize, n| unsafe {
                from_raw_parts(seen.planes[p].add(y * seen.strides[p]), n)
            };
            assert_eq!(row(0, 2, 5), [16, 17, 18, 19, 20]);
            assert_eq!(row(1, 1, 3), [108, 110, 112]);
            assert_eq!(row(2, 1, 3), [109, 111, 113]);
            // SAFETY: as above.
            let again = unsafe { Picture::of(&seen) }.unwrap();
            assert_eq!(again.bytes, picture.bytes);
        }
    }

    /// The C's formula for a pixel, in its own words: 16.16 fixed point from doubles.
    fn c_pixel(y: u8, u: u8, v: u8, bt709: bool, full: bool) -> [u8; 4] {
        let ky = if full { 1.0 } else { 255.0 / 219.0 };
        let kc = if full { 1.0 } else { 255.0 / 224.0 };
        let c: [f64; 4] = if bt709 {
            [1.5748, 0.1873, 0.4681, 1.8556]
        } else {
            [1.402, 0.3441, 0.7141, 1.772]
        };
        let [rv, gu, gv, bu] = c.map(|c| (c * kc * 65536.0) as i32);
        let l = (i32::from(y) - if full { 0 } else { 16 }) * (ky * 65536.0) as i32;
        let (u, v) = (i32::from(u) - 128, i32::from(v) - 128);
        [l + rv * v, l - gu * u - gv * v, l + bu * u, 255 << 16]
            .map(|v| ((v + 32768) >> 16).clamp(0, 255) as u8)
    }

    /// Pictures of odd sizes, cropped and padded, against the formula; on arm64 most of each row is NEON's.
    #[test]
    fn i420_as_rgba_and_nv12() {
        let (width, height) = (37usize, 5usize);
        let strides = [40, 24, 21];
        let mut seed = 7u32;
        let mut planes = strides.map(|stride| {
            (0..stride * 5)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (seed >> 24) as u8
                })
                .collect::<Vec<u8>>()
        });
        planes[0][..4].copy_from_slice(&[0, 255, 16, 235]);
        for space in [Space::Unknown, Space::Bt601, Space::Bt709, Space::Bt2020] {
            for full_range in [false, true] {
                let picture = I420 {
                    planes: std::array::from_fn(|i| planes[i].as_ptr()),
                    strides,
                    width,
                    height,
                    space,
                    full_range,
                };
                for (w, h) in [(37, 5), (32, 4), (40, 6), (3, 720)] {
                    let mut rgba = vec![[9u8; 4]; w * h];
                    let mut nv12 = vec![9u8; w * h * 3 / 2];
                    // SAFETY: room for the pictures.
                    unsafe {
                        picture.to_rgba(rgba.as_mut_ptr().cast(), w, h);
                        picture.to_nv12(nv12.as_mut_ptr(), w, h);
                    }
                    let bt709 = space == Space::Bt709 || space == Space::Unknown && h >= 720;
                    for y in 0..h {
                        for x in 0..w {
                            let inside = x < width && y < height;
                            let (luma, u, v) = (
                                y * strides[0] + x,
                                y / 2 * strides[1] + x / 2,
                                y / 2 * strides[2] + x / 2,
                            );
                            let want = if inside {
                                let [ys, us, vs] = &planes;
                                c_pixel(ys[luma], us[u], vs[v], bt709, full_range)
                            } else {
                                [0, 0, 0, 255]
                            };
                            assert_eq!(rgba[y * w + x], want, "{x},{y} of {w}x{h} {space:?}");
                            assert_eq!(nv12[y * w + x], if inside { planes[0][luma] } else { 16 });
                            if y / 2 < h / 2 && x / 2 < w / 2 && x % 2 == 0 {
                                let at = w * h + y / 2 * w + x;
                                let there = x / 2 < width.div_ceil(2) && y / 2 < height.div_ceil(2);
                                let pair = if there {
                                    [planes[1][u], planes[2][v]]
                                } else {
                                    [128; 2]
                                };
                                assert_eq!(nv12[at..at + 2], pair);
                            }
                        }
                    }
                }
            }
        }
    }
}
