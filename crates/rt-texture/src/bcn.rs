// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Software BC1-BC7 block decoders ported to safe Rust from engine/gfx/vk_android/vka_bcn_fallback.c (igawa6).
//! Which formats a driver takes itself is `rt-gpu-hal`'s (`bcn_native_mask`).

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// [`pn_bcn_testlab_spoil`] was called.
static SPOIL: AtomicBool = AtomicBool::new(false);

/// The test lab's injection `bcn` (`TESTLAB_INJECT_BCN`, `vka_tex.c`), only in its builds: from now on the low three bits of each
/// decoded texel's first byte are wrong, to see that a scenario notices.
#[unsafe(no_mangle)]
pub extern "C" fn pn_bcn_testlab_spoil() {
    SPOIL.store(true, Relaxed);
}

fn spoil(rows: &mut [u8], pitch: usize, width: usize, texel: usize) {
    for row in rows.chunks_mut(pitch) {
        for first in row[..width * texel].iter_mut().step_by(texel) {
            *first ^= 7;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnBcnTargetFormat {
    Rgba8Unorm,
    Rgba8Srgb,
    R8Unorm,
    R8Snorm,
    Rg8Unorm,
    Rg8Snorm,
    Rgba16Sfloat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnBcnFormatInfo {
    pub target_format: PnBcnTargetFormat,
    pub bytes_per_pixel: u8,
    pub block_bytes: u8,
    pub is_srgb: bool,
}

pub const fn is_bcn_nvn_format(nvn_format: i32) -> bool {
    nvn_format >= 0x41 && nvn_format <= 0x50
}

pub const fn bcn_format_info(nvn_format: i32) -> Option<PnBcnFormatInfo> {
    if !is_bcn_nvn_format(nvn_format) {
        return None;
    }
    let block_bytes = match nvn_format {
        0x41 | 0x42 | 0x45 | 0x46 | 0x49 | 0x4A => 8,
        _ => 16,
    };
    let (target_format, bytes_per_pixel, is_srgb) = match nvn_format {
        0x45..=0x48 | 0x4E => (PnBcnTargetFormat::Rgba8Srgb, 4, true),
        0x49 => (PnBcnTargetFormat::R8Unorm, 1, false),
        0x4A => (PnBcnTargetFormat::R8Snorm, 1, false),
        0x4B => (PnBcnTargetFormat::Rg8Unorm, 2, false),
        0x4C => (PnBcnTargetFormat::Rg8Snorm, 2, false),
        0x4F | 0x50 => (PnBcnTargetFormat::Rgba16Sfloat, 8, false),
        _ => (PnBcnTargetFormat::Rgba8Unorm, 4, false),
    };
    Some(PnBcnFormatInfo {
        target_format,
        bytes_per_pixel,
        block_bytes,
        is_srgb,
    })
}

#[inline]
fn rd16(src: &[u8]) -> u16 {
    u16::from_le_bytes([src[0], src[1]])
}

#[inline]
fn rd64(src: &[u8]) -> u64 {
    u64::from_le_bytes([
        src[0], src[1], src[2], src[3], src[4], src[5], src[6], src[7],
    ])
}

struct BitReader {
    lo: u64,
    hi: u64,
    pos: u32,
}

impl BitReader {
    fn from_block(src: &[u8; 16]) -> Self {
        Self {
            lo: rd64(&src[0..8]),
            hi: rd64(&src[8..16]),
            pos: 0,
        }
    }

    fn bits(&mut self, n: u32) -> u32 {
        if n == 0 || n >= 32 {
            return 0;
        }
        let p = self.pos;
        self.pos = p + n;
        let v = if p < 64 {
            let mut val = self.lo >> p;
            if p + n > 64 {
                val |= self.hi << (64 - p);
            }
            val
        } else if p < 128 {
            self.hi >> (p - 64)
        } else {
            0
        };
        (v & ((1u64 << n) - 1)) as u32
    }
}

#[inline]
fn bbit(lo: u64, hi: u64, idx: u32) -> u32 {
    if idx < 64 {
        ((lo >> idx) & 1) as u32
    } else {
        ((hi >> (idx - 64)) & 1) as u32
    }
}

#[inline]
fn bbits(lo: u64, hi: u64, start: u32, len: u32) -> u32 {
    let mask = (1u64 << len) - 1;
    let v = if start + len <= 64 {
        (lo >> start) & mask
    } else if start >= 64 {
        (hi >> (start - 64)) & mask
    } else {
        ((lo >> start) | (hi << (64 - start))) & mask
    };
    v as u32
}

#[inline]
fn rgb565_to_rgba8(c: u16) -> [u8; 4] {
    let r = ((c >> 11) & 0x1F) as u8;
    let g = ((c >> 5) & 0x3F) as u8;
    let b = (c & 0x1F) as u8;
    [
        (r << 3) | (r >> 2),
        (g << 2) | (g >> 4),
        (b << 3) | (b >> 2),
        255,
    ]
}

/// `four`: always four colours (the colours of BC2 and BC3). Else a block whose first end is not the larger one has three,
/// and transparent black.
pub fn decode_bc1_block(src: &[u8; 8], four: bool) -> [u8; 64] {
    let mut out = [0; 64];
    bc1_rows(src, four, 0, &mut out, 16, 4, 4);
    out
}

/// Write the visible part of a BC1 block straight into its destination rows. Selector 3
/// in the three-colour palette is opaque black in RGB and transparent black in RGBA.
fn bc1_rows(
    src: &[u8; 8],
    four: bool,
    black_alpha: u8,
    dst: &mut [u8],
    pitch: usize,
    width: usize,
    height: usize,
) {
    let c0 = rd16(&src[0..2]);
    let c1 = rd16(&src[2..4]);
    let mut p = [[0u8; 4]; 4];
    p[0] = rgb565_to_rgba8(c0);
    p[1] = rgb565_to_rgba8(c1);
    if c0 > c1 || four {
        let [c0_px, c1_px, c2_px, c3_px] = &mut p;
        for ((c2, c3), (&a, &b)) in c2_px[..3]
            .iter_mut()
            .zip(c3_px[..3].iter_mut())
            .zip(c0_px[..3].iter().zip(c1_px[..3].iter()))
        {
            *c2 = ((2 * a as u32 + b as u32 + 1) / 3) as u8;
            *c3 = ((a as u32 + 2 * b as u32 + 1) / 3) as u8;
        }
        p[2][3] = 255;
        p[3][3] = 255;
    } else {
        let [c0_px, c1_px, c2_px, c3_px] = &mut p;
        for ((c2, c3), (&a, &b)) in c2_px[..3]
            .iter_mut()
            .zip(c3_px[..3].iter_mut())
            .zip(c0_px[..3].iter().zip(c1_px[..3].iter()))
        {
            *c2 = ((a as u32 + b as u32) >> 1) as u8;
            *c3 = 0;
        }
        p[2][3] = 255;
        p[3][3] = black_alpha;
    }
    for (y, &selectors) in src[4..4 + height].iter().enumerate() {
        let start = y * pitch;
        let row = &mut dst[start..start + width * 4];
        for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
            pixel.copy_from_slice(&p[((selectors >> (2 * x)) & 3) as usize]);
        }
    }
}

fn bc4_unorm_palette(src: &[u8; 8]) -> [u8; 8] {
    let a0 = src[0];
    let a1 = src[1];
    let mut pal = [0u8; 8];
    pal[0] = a0;
    pal[1] = a1;
    if a0 > a1 {
        for i in 1..=6 {
            pal[i + 1] = (((7 - i) * a0 as usize + i * a1 as usize + 3) / 7) as u8;
        }
    } else {
        for i in 1..=4 {
            pal[i + 1] = (((5 - i) * a0 as usize + i * a1 as usize + 2) / 5) as u8;
        }
        pal[6] = 0;
        pal[7] = 255;
    }
    pal
}

fn bc4_snorm_palette(src: &[u8; 8]) -> [i8; 8] {
    let a0 = src[0] as i8;
    let a1 = src[1] as i8;
    let s0 = if a0 == -128 { -127 } else { a0 as i32 };
    let s1 = if a1 == -128 { -127 } else { a1 as i32 };
    let mut pal = [0i8; 8];
    pal[0] = s0 as i8;
    pal[1] = s1 as i8;
    if s0 > s1 {
        for i in 1..=6 {
            let v = (7 - i as i32) * s0 + (i as i32) * s1;
            pal[i + 1] = (if v >= 0 { (v + 3) / 7 } else { (v - 3) / 7 }) as i8;
        }
    } else {
        for i in 1..=4 {
            let v = (5 - i as i32) * s0 + (i as i32) * s1;
            pal[i + 1] = (if v >= 0 { (v + 2) / 5 } else { (v - 2) / 5 }) as i8;
        }
        pal[6] = -127;
        pal[7] = 127;
    }
    pal
}

/// BC3 alpha, BC4 and each BC5 channel use the same 48 selector bits.
/// Write only the visible texels, skipping the other channels of each pixel.
fn bc4_rows<const STEP: usize>(
    src: &[u8; 8],
    signed: bool,
    dst: &mut [u8],
    pitch: usize,
    width: usize,
    height: usize,
) {
    let palette = if signed {
        bc4_snorm_palette(src).map(|v| v as u8)
    } else {
        bc4_unorm_palette(src)
    };
    let selectors = u64::from_le_bytes(*src) >> 16;
    for y in 0..height {
        let row = selectors >> (12 * y);
        for x in 0..width {
            dst[y * pitch + x * STEP] = palette[((row >> (3 * x)) & 7) as usize];
        }
    }
}

pub fn decode_bc4_unorm_block(src: &[u8; 8]) -> [u8; 16] {
    let mut out = [0; 16];
    bc4_rows::<1>(src, false, &mut out, 4, 4, 4);
    out
}

pub fn decode_bc4_snorm_block(src: &[u8; 8]) -> [i8; 16] {
    let mut out = [0; 16];
    bc4_rows::<1>(src, true, &mut out, 4, 4, 4);
    out.map(|v| v as i8)
}

/// BC2 and BC3 always use the four-colour palette, with a separate alpha block.
/// Keep the four-texel source stride even when only the left edge is visible.
fn bc23_rows(src: &[u8; 16], bc3: bool, dst: &mut [u8], pitch: usize, width: usize, height: usize) {
    bc1_rows(
        src[8..].try_into().unwrap(),
        true,
        0,
        dst,
        pitch,
        width,
        height,
    );
    if bc3 {
        bc4_rows::<4>(
            src[..8].try_into().unwrap(),
            false,
            &mut dst[3..],
            pitch,
            width,
            height,
        );
    } else {
        for y in 0..height {
            let row = rd16(&src[y * 2..y * 2 + 2]);
            for x in 0..width {
                let a = ((row >> (x * 4)) & 15) as u8;
                dst[y * pitch + x * 4 + 3] = a * 17;
            }
        }
    }
}

pub fn decode_bc2_block(src: &[u8; 16]) -> [u8; 64] {
    let mut out = [0; 64];
    bc23_rows(src, false, &mut out, 16, 4, 4);
    out
}

pub fn decode_bc3_block(src: &[u8; 16]) -> [u8; 64] {
    let mut out = [0; 64];
    bc23_rows(src, true, &mut out, 16, 4, 4);
    out
}

pub fn decode_bc5_unorm_block(src: &[u8; 16]) -> [u8; 32] {
    let r = decode_bc4_unorm_block(src[0..8].try_into().unwrap());
    let g = decode_bc4_unorm_block(src[8..16].try_into().unwrap());
    let mut out = [0u8; 32];
    for k in 0..16 {
        out[k * 2] = r[k];
        out[k * 2 + 1] = g[k];
    }
    out
}

pub fn decode_bc5_snorm_block(src: &[u8; 16]) -> [i8; 32] {
    let r = decode_bc4_snorm_block(src[0..8].try_into().unwrap());
    let g = decode_bc4_snorm_block(src[8..16].try_into().unwrap());
    let mut out = [0i8; 32];
    for k in 0..16 {
        out[k * 2] = r[k];
        out[k * 2 + 1] = g[k];
    }
    out
}

fn bc6h_unquantize(mut v: i32, bits: u32, is_signed: bool) -> i32 {
    if !is_signed {
        if bits >= 15 {
            return v;
        }
        if v == 0 {
            return 0;
        }
        if v == (1 << bits) - 1 {
            return 0xFFFF;
        }
        return ((v << 16) + 0x8000) >> bits;
    }
    if bits >= 16 {
        return v;
    }
    let neg = v < 0;
    if neg {
        v = -v;
    }
    let uq = if v == 0 {
        0
    } else if v >= (1 << (bits - 1)) - 1 {
        0x7FFF
    } else {
        ((v << 15) + 0x4000) >> (bits - 1)
    };
    if neg { -uq } else { uq }
}

fn bc6h_finish_unquantize(v: i32, is_signed: bool) -> u16 {
    if !is_signed {
        return ((v * 31) >> 6) as u16;
    }
    let mag = v.abs();
    let r = (mag * 31) >> 5;
    if v < 0 {
        if r == 0 {
            0
        } else {
            (0x8000u32 | (r as u32)) as u16
        }
    } else {
        r as u16
    }
}

pub fn decode_bc6h_block(src: &[u8; 16], is_signed: bool) -> [u16; 64] {
    let mut out = [0u16; 64];
    let lo = rd64(&src[0..8]);
    let hi = rd64(&src[8..16]);

    let m2 = bbits(lo, hi, 0, 2);
    let mode = if m2 < 2 {
        m2
    } else {
        m2 | (bbits(lo, hi, 2, 3) << 2)
    };

    let is_one = matches!(mode, 3 | 7 | 11 | 15);
    let valid = (m2 < 2) || matches!(mode, 2 | 6 | 10 | 14 | 18 | 22 | 26 | 30) || is_one;
    if !valid {
        for k in 0..16 {
            out[k * 4 + 3] = 0x3C00;
        }
        return out;
    }

    let mut ep = [[[0i32; 3]; 2]; 2];
    let mut ep_bits = 10u32;
    let mut delta_bits = [0u32; 3];
    let mut transformed = true;
    let mut part = 0u32;

    match mode {
        0 => {
            ep_bits = 10;
            delta_bits = [5, 5, 5];
            ep[0][0][0] = bbits(lo, hi, 5, 10) as i32;
            ep[0][0][1] = bbits(lo, hi, 15, 10) as i32;
            ep[0][0][2] = bbits(lo, hi, 25, 10) as i32;
            ep[0][1][0] = bbits(lo, hi, 35, 5) as i32;
            ep[0][1][1] = bbits(lo, hi, 45, 5) as i32;
            ep[0][1][2] = bbits(lo, hi, 55, 5) as i32;
            ep[1][0][0] = bbits(lo, hi, 65, 5) as i32;
            ep[1][0][1] = (bbits(lo, hi, 41, 4) | (bbit(lo, hi, 2) << 4)) as i32;
            ep[1][0][2] = (bbits(lo, hi, 61, 4) | (bbit(lo, hi, 3) << 4)) as i32;
            ep[1][1][0] = bbits(lo, hi, 71, 5) as i32;
            ep[1][1][1] = (bbits(lo, hi, 51, 4) | (bbit(lo, hi, 40) << 4)) as i32;
            ep[1][1][2] = (bbit(lo, hi, 50)
                | (bbit(lo, hi, 60) << 1)
                | (bbit(lo, hi, 70) << 2)
                | (bbit(lo, hi, 76) << 3)
                | (bbit(lo, hi, 4) << 4)) as i32;
            part = bbits(lo, hi, 77, 5);
        }
        1 => {
            ep_bits = 7;
            delta_bits = [6, 6, 6];
            ep[0][0][0] = bbits(lo, hi, 5, 7) as i32;
            ep[0][0][1] = bbits(lo, hi, 15, 7) as i32;
            ep[0][0][2] = bbits(lo, hi, 25, 7) as i32;
            ep[0][1][0] = bbits(lo, hi, 35, 6) as i32;
            ep[0][1][1] = bbits(lo, hi, 45, 6) as i32;
            ep[0][1][2] = bbits(lo, hi, 55, 6) as i32;
            ep[1][0][0] = bbits(lo, hi, 65, 6) as i32;
            ep[1][0][1] =
                (bbits(lo, hi, 41, 4) | (bbit(lo, hi, 24) << 4) | (bbit(lo, hi, 2) << 5)) as i32;
            ep[1][0][2] =
                (bbits(lo, hi, 61, 4) | (bbit(lo, hi, 14) << 4) | (bbit(lo, hi, 22) << 5)) as i32;
            ep[1][1][0] = bbits(lo, hi, 71, 6) as i32;
            ep[1][1][1] =
                (bbits(lo, hi, 51, 4) | (bbit(lo, hi, 3) << 4) | (bbit(lo, hi, 4) << 5)) as i32;
            ep[1][1][2] = (bbit(lo, hi, 12)
                | (bbit(lo, hi, 13) << 1)
                | (bbit(lo, hi, 23) << 2)
                | (bbit(lo, hi, 32) << 3)
                | (bbit(lo, hi, 34) << 4)
                | (bbit(lo, hi, 33) << 5)) as i32;
            part = bbits(lo, hi, 77, 5);
        }
        2 => {
            ep_bits = 11;
            delta_bits = [5, 4, 4];
            ep[0][0][0] = (bbits(lo, hi, 5, 10) | (bbit(lo, hi, 40) << 10)) as i32;
            ep[0][0][1] = (bbits(lo, hi, 15, 10) | (bbit(lo, hi, 49) << 10)) as i32;
            ep[0][0][2] = (bbits(lo, hi, 25, 10) | (bbit(lo, hi, 59) << 10)) as i32;
            ep[0][1][0] = bbits(lo, hi, 35, 5) as i32;
            ep[0][1][1] = bbits(lo, hi, 45, 4) as i32;
            ep[0][1][2] = bbits(lo, hi, 55, 4) as i32;
            ep[1][0][0] = bbits(lo, hi, 65, 5) as i32;
            ep[1][0][1] = bbits(lo, hi, 41, 4) as i32;
            ep[1][0][2] = bbits(lo, hi, 61, 4) as i32;
            ep[1][1][0] = bbits(lo, hi, 71, 5) as i32;
            ep[1][1][1] = bbits(lo, hi, 51, 4) as i32;
            ep[1][1][2] = (bbit(lo, hi, 50)
                | (bbit(lo, hi, 60) << 1)
                | (bbit(lo, hi, 70) << 2)
                | (bbit(lo, hi, 76) << 3)) as i32;
            part = bbits(lo, hi, 77, 5);
        }
        6 => {
            ep_bits = 11;
            delta_bits = [4, 5, 4];
            ep[0][0][0] = (bbits(lo, hi, 5, 10) | (bbit(lo, hi, 39) << 10)) as i32;
            ep[0][0][1] = (bbits(lo, hi, 15, 10) | (bbit(lo, hi, 50) << 10)) as i32;
            ep[0][0][2] = (bbits(lo, hi, 25, 10) | (bbit(lo, hi, 59) << 10)) as i32;
            ep[0][1][0] = bbits(lo, hi, 35, 4) as i32;
            ep[0][1][1] = bbits(lo, hi, 45, 5) as i32;
            ep[0][1][2] = bbits(lo, hi, 55, 4) as i32;
            ep[1][0][0] = bbits(lo, hi, 65, 4) as i32;
            ep[1][0][1] = (bbits(lo, hi, 41, 4) | (bbit(lo, hi, 75) << 4)) as i32;
            ep[1][0][2] = bbits(lo, hi, 61, 4) as i32;
            ep[1][1][0] = bbits(lo, hi, 71, 4) as i32;
            ep[1][1][1] = (bbits(lo, hi, 51, 4) | (bbit(lo, hi, 40) << 4)) as i32;
            ep[1][1][2] = (bbit(lo, hi, 69)
                | (bbit(lo, hi, 60) << 1)
                | (bbit(lo, hi, 70) << 2)
                | (bbit(lo, hi, 76) << 3)) as i32;
            part = bbits(lo, hi, 77, 5);
        }
        10 => {
            ep_bits = 11;
            delta_bits = [4, 4, 5];
            ep[0][0][0] = (bbits(lo, hi, 5, 10) | (bbit(lo, hi, 39) << 10)) as i32;
            ep[0][0][1] = (bbits(lo, hi, 15, 10) | (bbit(lo, hi, 49) << 10)) as i32;
            ep[0][0][2] = (bbits(lo, hi, 25, 10) | (bbit(lo, hi, 60) << 10)) as i32;
            ep[0][1][0] = bbits(lo, hi, 35, 4) as i32;
            ep[0][1][1] = bbits(lo, hi, 45, 4) as i32;
            ep[0][1][2] = bbits(lo, hi, 55, 5) as i32;
            ep[1][0][0] = bbits(lo, hi, 65, 4) as i32;
            ep[1][0][1] = bbits(lo, hi, 41, 4) as i32;
            ep[1][0][2] = (bbits(lo, hi, 61, 4) | (bbit(lo, hi, 40) << 4)) as i32;
            ep[1][1][0] = bbits(lo, hi, 71, 4) as i32;
            ep[1][1][1] = bbits(lo, hi, 51, 4) as i32;
            ep[1][1][2] = (bbit(lo, hi, 50)
                | (bbit(lo, hi, 69) << 1)
                | (bbit(lo, hi, 70) << 2)
                | (bbit(lo, hi, 76) << 3)
                | (bbit(lo, hi, 75) << 4)) as i32;
            part = bbits(lo, hi, 77, 5);
        }
        14 => {
            ep_bits = 9;
            delta_bits = [5, 5, 5];
            ep[0][0][0] = bbits(lo, hi, 5, 9) as i32;
            ep[0][0][1] = bbits(lo, hi, 15, 9) as i32;
            ep[0][0][2] = bbits(lo, hi, 25, 9) as i32;
            ep[0][1][0] = bbits(lo, hi, 35, 5) as i32;
            ep[0][1][1] = bbits(lo, hi, 45, 5) as i32;
            ep[0][1][2] = bbits(lo, hi, 55, 5) as i32;
            ep[1][0][0] = bbits(lo, hi, 65, 5) as i32;
            ep[1][0][1] = (bbits(lo, hi, 41, 4) | (bbit(lo, hi, 24) << 4)) as i32;
            ep[1][0][2] = (bbits(lo, hi, 61, 4) | (bbit(lo, hi, 14) << 4)) as i32;
            ep[1][1][0] = bbits(lo, hi, 71, 5) as i32;
            ep[1][1][1] = (bbits(lo, hi, 51, 4) | (bbit(lo, hi, 40) << 4)) as i32;
            ep[1][1][2] = (bbit(lo, hi, 50)
                | (bbit(lo, hi, 60) << 1)
                | (bbit(lo, hi, 70) << 2)
                | (bbit(lo, hi, 76) << 3)
                | (bbit(lo, hi, 34) << 4)) as i32;
            part = bbits(lo, hi, 77, 5);
        }
        18 => {
            ep_bits = 8;
            delta_bits = [6, 5, 5];
            ep[0][0][0] = bbits(lo, hi, 5, 8) as i32;
            ep[0][0][1] = bbits(lo, hi, 15, 8) as i32;
            ep[0][0][2] = bbits(lo, hi, 25, 8) as i32;
            ep[0][1][0] = bbits(lo, hi, 35, 6) as i32;
            ep[0][1][1] = bbits(lo, hi, 45, 5) as i32;
            ep[0][1][2] = bbits(lo, hi, 55, 5) as i32;
            ep[1][0][0] = bbits(lo, hi, 65, 6) as i32;
            ep[1][0][1] = (bbits(lo, hi, 41, 4) | (bbit(lo, hi, 24) << 4)) as i32;
            ep[1][0][2] = (bbits(lo, hi, 61, 4) | (bbit(lo, hi, 14) << 4)) as i32;
            ep[1][1][0] = bbits(lo, hi, 71, 6) as i32;
            ep[1][1][1] = (bbits(lo, hi, 51, 4) | (bbit(lo, hi, 13) << 4)) as i32;
            ep[1][1][2] = (bbit(lo, hi, 50)
                | (bbit(lo, hi, 60) << 1)
                | (bbit(lo, hi, 23) << 2)
                | (bbit(lo, hi, 33) << 3)
                | (bbit(lo, hi, 34) << 4)) as i32;
            part = bbits(lo, hi, 77, 5);
        }
        22 => {
            ep_bits = 8;
            delta_bits = [5, 6, 5];
            ep[0][0][0] = bbits(lo, hi, 5, 8) as i32;
            ep[0][0][1] = bbits(lo, hi, 15, 8) as i32;
            ep[0][0][2] = bbits(lo, hi, 25, 8) as i32;
            ep[0][1][0] = bbits(lo, hi, 35, 5) as i32;
            ep[0][1][1] = bbits(lo, hi, 45, 6) as i32;
            ep[0][1][2] = bbits(lo, hi, 55, 5) as i32;
            ep[1][0][0] = bbits(lo, hi, 65, 5) as i32;
            ep[1][0][1] =
                (bbits(lo, hi, 41, 4) | (bbit(lo, hi, 24) << 4) | (bbit(lo, hi, 23) << 5)) as i32;
            ep[1][0][2] = (bbits(lo, hi, 61, 4) | (bbit(lo, hi, 14) << 4)) as i32;
            ep[1][1][0] = bbits(lo, hi, 71, 5) as i32;
            ep[1][1][1] =
                (bbits(lo, hi, 51, 4) | (bbit(lo, hi, 40) << 4) | (bbit(lo, hi, 33) << 5)) as i32;
            ep[1][1][2] = (bbit(lo, hi, 13)
                | (bbit(lo, hi, 60) << 1)
                | (bbit(lo, hi, 70) << 2)
                | (bbit(lo, hi, 76) << 3)
                | (bbit(lo, hi, 34) << 4)) as i32;
            part = bbits(lo, hi, 77, 5);
        }
        26 => {
            ep_bits = 8;
            delta_bits = [5, 5, 6];
            ep[0][0][0] = bbits(lo, hi, 5, 8) as i32;
            ep[0][0][1] = bbits(lo, hi, 15, 8) as i32;
            ep[0][0][2] = bbits(lo, hi, 25, 8) as i32;
            ep[0][1][0] = bbits(lo, hi, 35, 5) as i32;
            ep[0][1][1] = bbits(lo, hi, 45, 5) as i32;
            ep[0][1][2] = bbits(lo, hi, 55, 6) as i32;
            ep[1][0][0] = bbits(lo, hi, 65, 5) as i32;
            ep[1][0][1] = (bbits(lo, hi, 41, 4) | (bbit(lo, hi, 24) << 4)) as i32;
            ep[1][0][2] =
                (bbits(lo, hi, 61, 4) | (bbit(lo, hi, 14) << 4) | (bbit(lo, hi, 23) << 5)) as i32;
            ep[1][1][0] = bbits(lo, hi, 71, 5) as i32;
            ep[1][1][1] = (bbits(lo, hi, 51, 4) | (bbit(lo, hi, 40) << 4)) as i32;
            ep[1][1][2] = (bbit(lo, hi, 50)
                | (bbit(lo, hi, 13) << 1)
                | (bbit(lo, hi, 70) << 2)
                | (bbit(lo, hi, 76) << 3)
                | (bbit(lo, hi, 34) << 4)
                | (bbit(lo, hi, 33) << 5)) as i32;
            part = bbits(lo, hi, 77, 5);
        }
        30 => {
            transformed = false;
            ep_bits = 6;
            delta_bits = [6, 6, 6];
            ep[0][0][0] = bbits(lo, hi, 5, 6) as i32;
            ep[0][0][1] = bbits(lo, hi, 15, 6) as i32;
            ep[0][0][2] = bbits(lo, hi, 25, 6) as i32;
            ep[0][1][0] = bbits(lo, hi, 35, 6) as i32;
            ep[0][1][1] = bbits(lo, hi, 45, 6) as i32;
            ep[0][1][2] = bbits(lo, hi, 55, 6) as i32;
            ep[1][0][0] = bbits(lo, hi, 65, 6) as i32;
            ep[1][0][1] =
                (bbits(lo, hi, 41, 4) | (bbit(lo, hi, 24) << 4) | (bbit(lo, hi, 21) << 5)) as i32;
            ep[1][0][2] =
                (bbits(lo, hi, 61, 4) | (bbit(lo, hi, 14) << 4) | (bbit(lo, hi, 22) << 5)) as i32;
            ep[1][1][0] = bbits(lo, hi, 71, 6) as i32;
            ep[1][1][1] =
                (bbits(lo, hi, 51, 4) | (bbit(lo, hi, 11) << 4) | (bbit(lo, hi, 31) << 5)) as i32;
            ep[1][1][2] = (bbit(lo, hi, 12)
                | (bbit(lo, hi, 13) << 1)
                | (bbit(lo, hi, 23) << 2)
                | (bbit(lo, hi, 32) << 3)
                | (bbit(lo, hi, 34) << 4)
                | (bbit(lo, hi, 33) << 5)) as i32;
            part = bbits(lo, hi, 77, 5);
        }
        3 => {
            transformed = false;
            ep_bits = 10;
            delta_bits = [10, 10, 10];
            ep[0][0][0] = bbits(lo, hi, 5, 10) as i32;
            ep[0][0][1] = bbits(lo, hi, 15, 10) as i32;
            ep[0][0][2] = bbits(lo, hi, 25, 10) as i32;
            ep[0][1][0] = bbits(lo, hi, 35, 10) as i32;
            ep[0][1][1] = bbits(lo, hi, 45, 10) as i32;
            ep[0][1][2] = bbits(lo, hi, 55, 10) as i32;
        }
        7 => {
            ep_bits = 11;
            delta_bits = [9, 9, 9];
            ep[0][0][0] = (bbits(lo, hi, 5, 10) | (bbit(lo, hi, 44) << 10)) as i32;
            ep[0][0][1] = (bbits(lo, hi, 15, 10) | (bbit(lo, hi, 54) << 10)) as i32;
            ep[0][0][2] = (bbits(lo, hi, 25, 10) | (bbit(lo, hi, 64) << 10)) as i32;
            ep[0][1][0] = bbits(lo, hi, 35, 9) as i32;
            ep[0][1][1] = bbits(lo, hi, 45, 9) as i32;
            ep[0][1][2] = bbits(lo, hi, 55, 9) as i32;
        }
        11 => {
            ep_bits = 12;
            delta_bits = [8, 8, 8];
            ep[0][0][0] =
                (bbits(lo, hi, 5, 10) | (bbit(lo, hi, 44) << 10) | (bbit(lo, hi, 43) << 11)) as i32;
            ep[0][0][1] = (bbits(lo, hi, 15, 10)
                | (bbit(lo, hi, 54) << 10)
                | (bbit(lo, hi, 53) << 11)) as i32;
            ep[0][0][2] = (bbits(lo, hi, 25, 10)
                | (bbit(lo, hi, 64) << 10)
                | (bbit(lo, hi, 63) << 11)) as i32;
            ep[0][1][0] = bbits(lo, hi, 35, 8) as i32;
            ep[0][1][1] = bbits(lo, hi, 45, 8) as i32;
            ep[0][1][2] = bbits(lo, hi, 55, 8) as i32;
        }
        15 => {
            ep_bits = 16;
            delta_bits = [4, 4, 4];
            ep[0][0][0] = (bbits(lo, hi, 5, 10)
                | (bbit(lo, hi, 44) << 10)
                | (bbit(lo, hi, 43) << 11)
                | (bbit(lo, hi, 42) << 12)
                | (bbit(lo, hi, 41) << 13)
                | (bbit(lo, hi, 40) << 14)
                | (bbit(lo, hi, 39) << 15)) as i32;
            ep[0][0][1] = (bbits(lo, hi, 15, 10)
                | (bbit(lo, hi, 54) << 10)
                | (bbit(lo, hi, 53) << 11)
                | (bbit(lo, hi, 52) << 12)
                | (bbit(lo, hi, 51) << 13)
                | (bbit(lo, hi, 50) << 14)
                | (bbit(lo, hi, 49) << 15)) as i32;
            ep[0][0][2] = (bbits(lo, hi, 25, 10)
                | (bbit(lo, hi, 64) << 10)
                | (bbit(lo, hi, 63) << 11)
                | (bbit(lo, hi, 62) << 12)
                | (bbit(lo, hi, 61) << 13)
                | (bbit(lo, hi, 60) << 14)
                | (bbit(lo, hi, 59) << 15)) as i32;
            ep[0][1][0] = bbits(lo, hi, 35, 4) as i32;
            ep[0][1][1] = bbits(lo, hi, 45, 4) as i32;
            ep[0][1][2] = bbits(lo, hi, 55, 4) as i32;
        }
        _ => {}
    }

    let ep_mask = (1i32 << ep_bits) - 1;
    let num_subsets = if is_one { 1 } else { 2 };
    for (c, &db) in delta_bits.iter().enumerate() {
        if is_signed {
            let sign_bit = 1i32 << (ep_bits - 1);
            if (ep[0][0][c] & sign_bit) != 0 {
                ep[0][0][c] |= !ep_mask;
            }
        }
        for s in 0..num_subsets {
            for e in 0..2 {
                if s == 0 && e == 0 {
                    continue;
                }
                if transformed {
                    let dmask = (1i32 << db) - 1;
                    let ds = 1i32 << (db - 1);
                    let mut d = ep[s][e][c];
                    if (d & ds) != 0 {
                        d |= !dmask;
                    }
                    ep[s][e][c] = (ep[0][0][c] + d) & ep_mask;
                    if is_signed {
                        let sb = 1i32 << (ep_bits - 1);
                        if (ep[s][e][c] & sb) != 0 {
                            ep[s][e][c] |= !ep_mask;
                        }
                    }
                } else if is_signed {
                    let sb = 1i32 << (ep_bits - 1);
                    if (ep[s][e][c] & sb) != 0 {
                        ep[s][e][c] |= !ep_mask;
                    }
                }
            }
        }
    }

    const W4: [i32; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];
    const W3: [i32; 8] = [0, 9, 18, 27, 37, 46, 55, 64];
    let mut idx_pos = if is_one { 65u32 } else { 82u32 };
    let idx_bits = if is_one { 4u32 } else { 3u32 };
    let pm = if is_one {
        0
    } else {
        BC7_PART2[(part & 31) as usize]
    };
    let anch2 = if is_one {
        0
    } else {
        BC7_ANCHOR2[(part & 31) as usize] as usize
    };

    for k in 0..16usize {
        let sub = if is_one { 0 } else { ((pm >> k) & 1) as usize };
        let is_anch = k == 0 || (!is_one && k == anch2);
        let nbits = if is_anch { idx_bits - 1 } else { idx_bits };
        let idx = bbits(lo, hi, idx_pos, nbits) as usize;
        idx_pos += nbits;
        let wt = if is_one { W4[idx] } else { W3[idx] };
        for c in 0..3 {
            let a = bc6h_unquantize(ep[sub][0][c], ep_bits, is_signed);
            let b = bc6h_unquantize(ep[sub][1][c], ep_bits, is_signed);
            let interp = (a * (64 - wt) + b * wt + 32) >> 6;
            out[k * 4 + c] = bc6h_finish_unquantize(interp, is_signed);
        }
        out[k * 4 + 3] = 0x3C00;
    }
    out
}

// BC6H's 32 two-region partitions are the first 32 of these, anchors included.
const BC7_PART2: [u16; 64] = [
    0xCCCC, 0x8888, 0xEEEE, 0xECC8, 0xC880, 0xFEEC, 0xFEC8, 0xEC80, 0xC800, 0xFFEC, 0xFE80, 0xE800,
    0xFFE8, 0xFF00, 0xFFF0, 0xF000, 0xF710, 0x008E, 0x7100, 0x08CE, 0x008C, 0x7310, 0x3100, 0x8CCE,
    0x088C, 0x3110, 0x6666, 0x366C, 0x17E8, 0x0FF0, 0x718E, 0x399C, 0xAAAA, 0xF0F0, 0x5A5A, 0x33CC,
    0x3C3C, 0x55AA, 0x9696, 0xA55A, 0x73CE, 0x13C8, 0x324C, 0x3BDC, 0x6996, 0xC33C, 0x9966, 0x0660,
    0x0272, 0x04E4, 0x4E40, 0x2720, 0xC936, 0x936C, 0x39C6, 0x639C, 0x9336, 0x9CC6, 0x817E, 0xE718,
    0xCCF0, 0x0FCC, 0x7744, 0xEE22,
];

const BC7_PART3: [u32; 64] = [
    0xAA685050, 0x6A5A5040, 0x5A5A4200, 0x5450A0A8, 0xA5A50000, 0xA0A05050, 0x5555A0A0, 0x5A5A5050,
    0xAA550000, 0xAA555500, 0xAAAA5500, 0x90909090, 0x94949494, 0xA4A4A4A4, 0xA9A59450, 0x2A0A4250,
    0xA5945040, 0x0A425054, 0xA5A5A500, 0x55A0A0A0, 0xA8A85454, 0x6A6A4040, 0xA4A45000, 0x1A1A0500,
    0x0050A4A4, 0xAAA59090, 0x14696914, 0x69691400, 0xA08585A0, 0xAA821414, 0x50A4A450, 0x6A5A0200,
    0xA9A58000, 0x5090A0A8, 0xA8A09050, 0x24242424, 0x00AA5500, 0x24924924, 0x24499224, 0x50A50A50,
    0x500AA550, 0xAAAA4444, 0x66660000, 0xA5A0A5A0, 0x50A050A0, 0x69286928, 0x44AAAA44, 0x66666600,
    0xAA444444, 0x54A854A8, 0x95809580, 0x96969600, 0xA85454A8, 0x80959580, 0xAA141414, 0x96960000,
    0xAAAA1414, 0xA05050A0, 0xA0A5A5A0, 0x96000000, 0x40804080, 0xA9A8A9A8, 0xAAAAAA44, 0x2A4A5254,
];

const BC7_ANCHOR2: [u8; 64] = [
    15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 2, 8, 2, 2, 8, 8, 15, 2, 8,
    2, 2, 8, 8, 2, 2, 15, 15, 6, 8, 2, 8, 15, 15, 2, 8, 2, 2, 2, 15, 15, 6, 6, 2, 6, 8, 15, 15, 2,
    2, 15, 15, 15, 15, 15, 2, 2, 15,
];

const BC7_ANCHOR3_2: [u8; 64] = [
    3, 3, 15, 15, 8, 3, 15, 15, 8, 8, 6, 6, 6, 5, 3, 3, 3, 3, 8, 15, 3, 3, 6, 10, 5, 8, 8, 6, 8, 5,
    15, 15, 8, 15, 3, 5, 6, 10, 8, 15, 15, 3, 15, 5, 15, 15, 15, 15, 3, 15, 5, 5, 5, 8, 5, 10, 5,
    10, 8, 13, 15, 12, 3, 3,
];

const BC7_ANCHOR3_3: [u8; 64] = [
    15, 8, 8, 3, 15, 15, 3, 8, 15, 15, 15, 15, 15, 15, 15, 8, 15, 8, 15, 3, 15, 8, 15, 8, 3, 15, 6,
    10, 15, 15, 10, 8, 15, 3, 15, 10, 10, 8, 9, 10, 6, 15, 8, 15, 3, 6, 6, 8, 15, 3, 15, 15, 15,
    15, 15, 15, 15, 15, 15, 15, 3, 15, 15, 8,
];

#[derive(Clone, Copy)]
struct Bc7Mode {
    ns: usize,
    pb: u32,
    rb: u32,
    isb: u32,
    cb: u32,
    ab: u32,
    epb: u32,
    spb: u32,
    ib: u32,
    ib2: u32,
}

const BC7_MODES: [Bc7Mode; 8] = [
    Bc7Mode {
        ns: 3,
        pb: 4,
        rb: 0,
        isb: 0,
        cb: 4,
        ab: 0,
        epb: 1,
        spb: 0,
        ib: 3,
        ib2: 0,
    },
    Bc7Mode {
        ns: 2,
        pb: 6,
        rb: 0,
        isb: 0,
        cb: 6,
        ab: 0,
        epb: 0,
        spb: 1,
        ib: 3,
        ib2: 0,
    },
    Bc7Mode {
        ns: 3,
        pb: 6,
        rb: 0,
        isb: 0,
        cb: 5,
        ab: 0,
        epb: 0,
        spb: 0,
        ib: 2,
        ib2: 0,
    },
    Bc7Mode {
        ns: 2,
        pb: 6,
        rb: 0,
        isb: 0,
        cb: 7,
        ab: 0,
        epb: 1,
        spb: 0,
        ib: 2,
        ib2: 0,
    },
    Bc7Mode {
        ns: 1,
        pb: 0,
        rb: 2,
        isb: 1,
        cb: 5,
        ab: 6,
        epb: 0,
        spb: 0,
        ib: 2,
        ib2: 3,
    },
    Bc7Mode {
        ns: 1,
        pb: 0,
        rb: 2,
        isb: 0,
        cb: 7,
        ab: 8,
        epb: 0,
        spb: 0,
        ib: 2,
        ib2: 2,
    },
    Bc7Mode {
        ns: 1,
        pb: 0,
        rb: 0,
        isb: 0,
        cb: 7,
        ab: 7,
        epb: 1,
        spb: 0,
        ib: 4,
        ib2: 0,
    },
    Bc7Mode {
        ns: 2,
        pb: 6,
        rb: 0,
        isb: 0,
        cb: 5,
        ab: 5,
        epb: 1,
        spb: 0,
        ib: 2,
        ib2: 0,
    },
];

#[inline]
fn bc7_expand(v: u8, bits: u32) -> u8 {
    let shifted = (v as u32) << (8 - bits);
    (shifted | (shifted >> bits)) as u8
}

#[inline]
fn bc7_interp(e0: u8, e1: u8, idx: u32, ibits: u32) -> u8 {
    const W2: [u32; 4] = [0, 21, 43, 64];
    const W3: [u32; 8] = [0, 9, 18, 27, 37, 46, 55, 64];
    const W4: [u32; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];
    let w = match ibits {
        2 => W2[(idx & 3) as usize],
        3 => W3[(idx & 7) as usize],
        _ => W4[(idx & 15) as usize],
    };
    (((64 - w) * e0 as u32 + w * e1 as u32 + 32) >> 6) as u8
}

pub fn decode_bc7_block(src: &[u8; 16]) -> [u8; 64] {
    let mut br = BitReader::from_block(src);
    let mut mode = 0usize;
    while mode < 8 && br.bits(1) == 0 {
        mode += 1;
    }
    if mode >= 8 {
        return [0u8; 64];
    }
    let m = BC7_MODES[mode];
    let part = br.bits(m.pb) as usize;
    let rot = br.bits(m.rb);
    let isel = br.bits(m.isb);

    let mut ep = [[0u8; 4]; 6];
    for c in 0..3 {
        for slot in &mut ep[..m.ns * 2] {
            slot[c] = br.bits(m.cb) as u8;
        }
    }
    if m.ab > 0 {
        for slot in ep.iter_mut().take(m.ns * 2) {
            slot[3] = br.bits(m.ab) as u8;
        }
    }
    if m.epb > 0 {
        for slot in ep.iter_mut().take(m.ns * 2) {
            let p = br.bits(1) as u8;
            for item in slot.iter_mut().take(3) {
                *item = (*item << 1) | p;
            }
            if m.ab > 0 {
                slot[3] = (slot[3] << 1) | p;
            }
        }
    } else if m.spb > 0 {
        for s in 0..m.ns {
            let p = br.bits(1) as u8;
            let (left, right) = ep.split_at_mut(s * 2 + 1);
            for (a, b) in left[s * 2][..3].iter_mut().zip(right[0][..3].iter_mut()) {
                *a = (*a << 1) | p;
                *b = (*b << 1) | p;
            }
        }
    }

    let cb_tot = m.cb + m.epb + m.spb;
    let ab_tot = m.ab + m.epb + m.spb;
    for slot in ep.iter_mut().take(m.ns * 2) {
        for item in slot.iter_mut().take(3) {
            *item = bc7_expand(*item, cb_tot);
        }
        slot[3] = if m.ab > 0 {
            bc7_expand(slot[3], ab_tot)
        } else {
            255
        };
    }

    let mut idx1 = [0u8; 16];
    let mut idx2 = [0u8; 16];
    for (k, dst) in idx1.iter_mut().enumerate() {
        let mut is_anch = k == 0;
        if m.ns == 2 {
            if k == BC7_ANCHOR2[part & 63] as usize {
                is_anch = true;
            }
        } else if m.ns == 3
            && (k == BC7_ANCHOR3_2[part & 63] as usize || k == BC7_ANCHOR3_3[part & 63] as usize)
        {
            is_anch = true;
        }
        *dst = br.bits(if is_anch { m.ib - 1 } else { m.ib }) as u8;
    }
    if m.ib2 > 0 {
        for (k, dst) in idx2.iter_mut().enumerate() {
            let is_anch = k == 0;
            *dst = br.bits(if is_anch { m.ib2 - 1 } else { m.ib2 }) as u8;
        }
    }

    let mut out = [0u8; 64];
    for k in 0..16usize {
        let sub = if m.ns == 2 {
            ((BC7_PART2[part & 63] >> k) & 1) as usize
        } else if m.ns == 3 {
            ((BC7_PART3[part & 63] >> (k * 2)) & 3) as usize
        } else {
            0
        };
        let mut ci = idx1[k] as u32;
        let mut ai = if m.ib2 > 0 { idx2[k] as u32 } else { ci };
        let mut cib = m.ib;
        let mut aib = if m.ib2 > 0 { m.ib2 } else { m.ib };
        if m.ib2 > 0 && isel != 0 {
            core::mem::swap(&mut ci, &mut ai);
            core::mem::swap(&mut cib, &mut aib);
        }
        let mut px = [0u8; 4];
        for (c, item) in px.iter_mut().enumerate().take(3) {
            *item = bc7_interp(ep[sub * 2][c], ep[sub * 2 + 1][c], ci, cib);
        }
        px[3] = if m.ab > 0 {
            bc7_interp(ep[sub * 2][3], ep[sub * 2 + 1][3], ai, aib)
        } else {
            255
        };
        if rot == 1 {
            px.swap(0, 3);
        } else if rot == 2 {
            px.swap(1, 3);
        } else if rot == 3 {
            px.swap(2, 3);
        }
        out[k * 4..k * 4 + 4].copy_from_slice(&px);
    }
    out
}

struct SurfaceLayout {
    nx: usize,
    ny: usize,
    bpb: usize,
    src_stride: usize,
    dst_stride: usize,
    req_src: usize,
    req_dst: usize,
}

fn surface_layout(
    nvn_format: i32,
    width: u32,
    height: u32,
    depth: u32,
    src_row_bytes: usize,
    dst_row_bytes: usize,
) -> Option<SurfaceLayout> {
    let info = bcn_format_info(nvn_format)?;
    if width == 0 || height == 0 || depth == 0 {
        return None;
    }
    let nx = width.div_ceil(4) as usize;
    let ny = height.div_ceil(4) as usize;
    let bpb = info.block_bytes as usize;
    let min_src = nx.checked_mul(bpb)?;
    let min_dst = (width as usize).checked_mul(info.bytes_per_pixel as usize)?;
    let src_stride = if src_row_bytes == 0 {
        min_src
    } else {
        src_row_bytes
    };
    let dst_stride = if dst_row_bytes == 0 {
        min_dst
    } else {
        dst_row_bytes
    };
    if src_stride < min_src || dst_stride < min_dst {
        return None;
    }
    let req_src = (depth as usize).checked_mul(ny)?.checked_mul(src_stride)?;
    let req_dst = (depth as usize)
        .checked_mul(height as usize)?
        .checked_mul(dst_stride)?;
    // Rust slices cannot span more than isize::MAX bytes, even when the products fit usize.
    if req_src > isize::MAX as usize || req_dst > isize::MAX as usize {
        return None;
    }
    Some(SurfaceLayout {
        nx,
        ny,
        bpb,
        src_stride,
        dst_stride,
        req_src,
        req_dst,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn decode_surface(
    nvn_format: i32,
    width: u32,
    height: u32,
    depth: u32,
    src: &[u8],
    src_row_bytes: usize,
    dst: &mut [u8],
    dst_row_bytes: usize,
) -> bool {
    let Some(layout) = surface_layout(
        nvn_format,
        width,
        height,
        depth,
        src_row_bytes,
        dst_row_bytes,
    ) else {
        return false;
    };
    decode_layout(nvn_format, width, height, depth, src, dst, layout)
}

fn decode_layout(
    nvn_format: i32,
    width: u32,
    height: u32,
    depth: u32,
    src: &[u8],
    dst: &mut [u8],
    layout: SurfaceLayout,
) -> bool {
    let SurfaceLayout {
        nx,
        ny,
        bpb,
        src_stride,
        dst_stride,
        req_src,
        req_dst,
    } = layout;
    if src.len() < req_src || dst.len() < req_dst {
        return false;
    }

    for z in 0..depth as usize {
        let slice_src = &src[z * ny * src_stride..];
        let slice_dst = &mut dst[z * (height as usize) * dst_stride..];
        for by in 0..ny {
            let row = &slice_src[by * src_stride..];
            let ph = (height as usize - by * 4).min(4);
            for bx in 0..nx {
                let b = &row[bx * bpb..bx * bpb + bpb];
                let pw = (width as usize - bx * 4).min(4);
                match nvn_format {
                    0x49 | 0x4A => {
                        let dst = &mut slice_dst[by * 4 * dst_stride + bx * 4..];
                        bc4_rows::<1>(
                            b.try_into().unwrap(),
                            nvn_format == 0x4A,
                            dst,
                            dst_stride,
                            pw,
                            ph,
                        );
                    }
                    0x4B | 0x4C => {
                        let dst = &mut slice_dst[by * 4 * dst_stride + bx * 8..];
                        let signed = nvn_format == 0x4C;
                        bc4_rows::<2>(b[..8].try_into().unwrap(), signed, dst, dst_stride, pw, ph);
                        bc4_rows::<2>(
                            b[8..].try_into().unwrap(),
                            signed,
                            &mut dst[1..],
                            dst_stride,
                            pw,
                            ph,
                        );
                    }
                    0x4F | 0x50 => {
                        let b16: &[u8; 16] = b.try_into().unwrap();
                        let blk = decode_bc6h_block(b16, nvn_format == 0x4F);
                        for y in 0..ph {
                            let d_off = (by * 4 + y) * dst_stride + bx * 32;
                            for x in 0..pw {
                                for c in 0..4 {
                                    let bytes = blk[(y * 4 + x) * 4 + c].to_le_bytes();
                                    let p = d_off + (x * 4 + c) * 2;
                                    slice_dst[p] = bytes[0];
                                    slice_dst[p + 1] = bytes[1];
                                }
                            }
                        }
                    }
                    0x41 | 0x42 | 0x45 | 0x46 => {
                        let black_alpha = if matches!(nvn_format, 0x41 | 0x45) {
                            255
                        } else {
                            0
                        };
                        let at = by * 4 * dst_stride + bx * 16;
                        bc1_rows(
                            b.try_into().unwrap(),
                            false,
                            black_alpha,
                            &mut slice_dst[at..],
                            dst_stride,
                            pw,
                            ph,
                        );
                    }
                    0x43 | 0x44 | 0x47 | 0x48 => {
                        let at = by * 4 * dst_stride + bx * 16;
                        bc23_rows(
                            b.try_into().unwrap(),
                            matches!(nvn_format, 0x44 | 0x48),
                            &mut slice_dst[at..],
                            dst_stride,
                            pw,
                            ph,
                        );
                    }
                    _ => {
                        let blk = decode_bc7_block(b.try_into().unwrap());
                        for y in 0..ph {
                            let d_off = (by * 4 + y) * dst_stride + bx * 16;
                            slice_dst[d_off..d_off + pw * 4]
                                .copy_from_slice(&blk[y * 16..y * 16 + pw * 4]);
                        }
                    }
                }
            }
        }
    }
    if SPOIL.load(Relaxed)
        && let Some(info) = bcn_format_info(nvn_format)
    {
        let texel = info.bytes_per_pixel.into();
        spoil(&mut dst[..req_dst], dst_stride, width as usize, texel);
    }
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_bcn_is_nvn_format(nvn_format: i32) -> bool {
    is_bcn_nvn_format(nvn_format)
}

/// Decodes a BC1-BC7 surface into an uncompressed RGBA8/R8/RG8/RGBA16F destination buffer.
///
/// # Safety
/// `src` must point to at least `src_len` readable bytes and `dst` must point to at least
/// `dst_len` writable bytes. The buffers must not overlap.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_bcn_decode_surface(
    nvn_format: i32,
    width: u32,
    height: u32,
    depth: u32,
    src: *const u8,
    src_len: usize,
    src_row_bytes: usize,
    dst: *mut u8,
    dst_len: usize,
    dst_row_bytes: usize,
) -> bool {
    let Some(layout) = surface_layout(
        nvn_format,
        width,
        height,
        depth,
        src_row_bytes,
        dst_row_bytes,
    ) else {
        return false;
    };
    if src_len < layout.req_src || dst_len < layout.req_dst {
        return false;
    }
    // SAFETY: Both buffers cover the validated layout by the caller's contract and the checks above.
    unsafe { decode_raw(nvn_format, width, height, depth, src, dst, layout) }
}

/// Decode a BCn surface with row pitches in bytes. Zero selects tightly packed rows.
///
/// # Safety
/// For valid dimensions and pitches, the non-null buffers must be disjoint and cover
/// every full pitched row in every slice, including padding. The destination must be writable.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_bcn_decode_pitched(
    nvn_format: i32,
    width: u32,
    height: u32,
    depth: u32,
    src: *const u8,
    src_row_bytes: usize,
    dst: *mut u8,
    dst_row_bytes: usize,
) -> bool {
    let Some(layout) = surface_layout(
        nvn_format,
        width,
        height,
        depth,
        src_row_bytes,
        dst_row_bytes,
    ) else {
        return false;
    };
    // SAFETY: The caller supplies the full pitched buffers for this layout.
    unsafe { decode_raw(nvn_format, width, height, depth, src, dst, layout) }
}

unsafe fn decode_raw(
    nvn_format: i32,
    width: u32,
    height: u32,
    depth: u32,
    src: *const u8,
    dst: *mut u8,
    layout: SurfaceLayout,
) -> bool {
    if src.is_null() || dst.is_null() {
        return false;
    }
    // SAFETY: The caller guarantees disjoint buffers covering the checked surface sizes.
    let src = unsafe { core::slice::from_raw_parts(src, layout.req_src) };
    // SAFETY: The destination covers all rows and is exclusively writable.
    let dst = unsafe { core::slice::from_raw_parts_mut(dst, layout.req_dst) };
    decode_layout(nvn_format, width, height, depth, src, dst, layout)
}
