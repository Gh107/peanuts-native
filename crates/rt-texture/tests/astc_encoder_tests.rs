// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Bit-level proof test for the clean-room BCn -> ASTC 4x4 LDR transcoder.
//! Implements an independent ASTC 4x4 LDR decoder strictly from the public
//! Khronos Data Format Specification (Section 23) and checks:
//! - exact 5-trit BISE round-trip for all 243 trit tuples
//! - exact QUANT_192 / QUANT_48 coverage and monotonicity
//! - SPIR-V headers
//! - void-extent lossless decode, valid block modes (no error color), and PSNR checks
//!   for BC1/BC2/BC3/BC7 (CEM 8/12) and BC4/BC5 (CEM 0/4, QUANT_256, mode 0x253/0x242/0x442)

use rt_texture::astc_blocks::encode_rows;
use rt_texture::astc_spv::{ASTC_PATH_A_SPV, ASTC_PATH_B_SPV};
use rt_texture::bcn::decode_surface;

// ---------- Independent Khronos DFS ASTC 4x4 LDR Decoder ----------

const ASTC_W5: [u32; 32] = [
    0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30, 34, 36, 38, 40, 42, 44, 46, 48, 50,
    52, 54, 56, 58, 60, 62, 64,
];
const ASTC_W4: [u32; 16] = [0, 4, 8, 12, 17, 21, 25, 29, 35, 39, 43, 47, 52, 56, 60, 64];
const ASTC_W3: [u32; 8] = [0, 9, 18, 27, 37, 46, 55, 64];
const ASTC_W2: [u32; 4] = [0, 21, 43, 64];

fn read_bits_128(blk: [u32; 4], pos: &mut u32, count: u32) -> u32 {
    if count == 0 {
        return 0;
    }
    let w = (*pos >> 5) as usize;
    let s = *pos & 31;
    let mut val = blk[w] >> s;
    if s + count > 32 {
        val |= blk[w + 1] << (32 - s);
    }
    *pos += count;
    let mask = if count == 32 {
        u32::MAX
    } else {
        (1u32 << count) - 1
    };
    val & mask
}

fn decode_5_trits(t_byte: u32) -> [u32; 5] {
    let t0_4 = t_byte & 0x1F;
    let (c, t3, t4) = if ((t_byte >> 2) & 7) == 7 {
        let c = (((t_byte >> 5) & 7) << 2) | (t_byte & 3);
        (c, 2, 2)
    } else if ((t_byte >> 5) & 3) == 3 {
        (t0_4, (t_byte >> 7) & 1, 2)
    } else {
        (t0_4, (t_byte >> 5) & 3, (t_byte >> 7) & 1)
    };
    let (t0, t1, t2) = if (c & 3) == 3 {
        let c3 = (c >> 3) & 1;
        let c2 = (c >> 2) & 1;
        ((c3 << 1) | (c2 & (c3 ^ 1)), (c >> 4) & 1, 2)
    } else if ((c >> 2) & 3) == 3 {
        (c & 3, 2, 2)
    } else {
        (c & 3, (c >> 2) & 3, (c >> 4) & 1)
    };
    [t0, t1, t2, t3, t4]
}

fn decode_bise_trits(blk: [u32; 4], start_pos: u32, count: usize, n_bits: u32) -> Vec<(u32, u32)> {
    let mut pos = start_pos;
    let mut out = Vec::with_capacity(count);
    let mut remaining = count;
    while remaining > 0 {
        let take = remaining.min(5);
        let mut m = [0u32; 5];
        let mut t_byte = 0u32;
        if take >= 1 {
            m[0] = read_bits_128(blk, &mut pos, n_bits);
            t_byte |= read_bits_128(blk, &mut pos, 2);
        }
        if take >= 2 {
            m[1] = read_bits_128(blk, &mut pos, n_bits);
            t_byte |= read_bits_128(blk, &mut pos, 2) << 2;
        }
        if take >= 3 {
            m[2] = read_bits_128(blk, &mut pos, n_bits);
            t_byte |= read_bits_128(blk, &mut pos, 1) << 4;
        }
        if take >= 4 {
            m[3] = read_bits_128(blk, &mut pos, n_bits);
            t_byte |= read_bits_128(blk, &mut pos, 2) << 5;
        }
        if take >= 5 {
            m[4] = read_bits_128(blk, &mut pos, n_bits);
            t_byte |= read_bits_128(blk, &mut pos, 1) << 7;
        }
        let trits = decode_5_trits(t_byte);
        for i in 0..take {
            out.push((m[i], trits[i]));
        }
        remaining -= take;
    }
    out
}

fn unquant_192(m: u32, t: u32) -> u32 {
    let a = (m & 1) * 0x1FF;
    let b = ((m >> 1) << 4) | (m >> 5);
    let u = (t * 5 + b) ^ a;
    (a & 0x80) | (u >> 2)
}

fn unquant_48(m: u32, t: u32) -> u32 {
    let a = (m & 1) * 0x1FF;
    let dcb = m >> 1;
    let b = (dcb << 6) | dcb;
    let u = (t * 22 + b) ^ a;
    (a & 0x80) | (u >> 2)
}

fn decode_weight_range(block_mode: u32) -> Result<(u32, u32, u32, u32), &'static str> {
    // Table 207 row 0: D H B[1:0] A[1:0] R0 0 0 R2 R1 -> Width=B+4, Height=A+2
    if (block_mode & 0x1FF) == 0x1FC {
        return Err("void-extent");
    }
    if (block_mode & 0x0F) == 0 {
        return Err("reserved low bits");
    }
    if (block_mode & 0x1C0) == 0x1C0 && (block_mode & 0x03) == 0 {
        return Err("reserved high bits");
    }
    if (block_mode & 0x0C) != 0 {
        return Err("unsupported block mode layout for test decoder");
    }
    let d = (block_mode >> 10) & 1;
    let h = (block_mode >> 9) & 1;
    let b = (block_mode >> 7) & 3;
    let a = (block_mode >> 5) & 3;
    let r2 = (block_mode >> 1) & 1;
    let r1 = block_mode & 1;
    let r0 = (block_mode >> 4) & 1;
    let r_val = (r2 << 2) | (r1 << 1) | r0;
    let w = b + 4;
    let ht = a + 2;
    let wbits = match (h, r_val) {
        (0, 3) => 0, // a trit
        (0, 4) => 2,
        (0, 7) => 3,
        (1, 4) => 4,
        (1, 7) => 5,
        _ => return Err("unsupported weight quantization"),
    };
    Ok((w, ht, d, wbits))
}

fn color_quant_bits(num_vals: usize, avail_bits: u32) -> Result<(u32, bool, u32), &'static str> {
    // Returns (n_bits_per_val, has_trit, total_bits_used) for highest fitting QUANT_* level.
    // Specifically checks QUANT_256, QUANT_192, QUANT_128, QUANT_64, QUANT_48, QUANT_32.
    let candidates: [(u32, bool, u32); 6] = [
        (8, false, num_vals as u32 * 8),
        (
            6,
            true,
            (num_vals as u32 * 8).div_ceil(5) + num_vals as u32 * 6,
        ),
        (7, false, num_vals as u32 * 7),
        (6, false, num_vals as u32 * 6),
        (
            4,
            true,
            (num_vals as u32 * 8).div_ceil(5) + num_vals as u32 * 4,
        ),
        (5, false, num_vals as u32 * 5),
    ];
    // Order strictly by precision: 256, 192, 128, 64, 48, 32.
    for (nb, tr, tot) in candidates {
        if tot <= avail_bits {
            return Ok((nb, tr, tot));
        }
    }
    Err("no supported color quant level fits")
}

/// Decodes a 128-bit ASTC 4x4 LDR block. Returns `Err` if invalid / error color.
fn decode_astc_4x4(blk: [u32; 4]) -> Result<[[u8; 4]; 16], &'static str> {
    let bm = blk[0] & 0x7FF;
    // 2D void-extent check
    if (bm & 0x1FF) == 0x1FC {
        let is_hdr = ((blk[0] >> 9) & 1) != 0;
        let is_2d_ok = ((blk[0] >> 10) & 3) == 3;
        if is_hdr || !is_2d_ok {
            return Err("invalid void-extent header");
        }
        let r = ((blk[2] & 0xFFFF) >> 8) as u8;
        let g = (((blk[2] >> 16) & 0xFFFF) >> 8) as u8;
        let b = ((blk[3] & 0xFFFF) >> 8) as u8;
        let a = (((blk[3] >> 16) & 0xFFFF) >> 8) as u8;
        return Ok([[r, g, b, a]; 16]);
    }

    let (gw, gh, dual, wbits) = decode_weight_range(bm)?;
    if gw != 4 || gh != 4 {
        return Err("expected 4x4 weight grid");
    }
    let part_count = ((blk[0] >> 11) & 3) + 1;
    if part_count != 1 {
        return Err("expected single partition");
    }
    let cem = (blk[0] >> 13) & 15;
    let num_ep = match cem {
        0 => 2usize,
        4 => 4usize,
        8 => 6usize,
        12 => 8usize,
        _ => return Err("unexpected CEM"),
    };
    let num_weights = 16usize * if dual != 0 { 2 } else { 1 };
    let total_wbits = if wbits == 0 {
        (num_weights as u32 * 8).div_ceil(5)
    } else {
        num_weights as u32 * wbits
    };
    if total_wbits > 80 {
        return Err("weight bits exceed 80 in test decoder");
    }
    let extra_ccs_bits = if dual != 0 { 2 } else { 0 };
    let avail_ep = 128 - 17 - total_wbits - extra_ccs_bits;

    let (nb, has_trit, _used_ep) = color_quant_bits(num_ep, avail_ep)?;
    // Verify exact expected levels so decoder doesn't silently accept mis-packed headers.
    let ep_vals: Vec<u32> = match (nb, has_trit) {
        (8, false) => {
            let mut pos = 17u32;
            (0..num_ep)
                .map(|_| read_bits_128(blk, &mut pos, 8))
                .collect()
        }
        (6, true) => decode_bise_trits(blk, 17, num_ep, 6)
            .into_iter()
            .map(|(m, t)| unquant_192(m, t))
            .collect(),
        (4, true) => decode_bise_trits(blk, 17, num_ep, 4)
            .into_iter()
            .map(|(m, t)| unquant_48(m, t))
            .collect(),
        _ => return Err("unexpected endpoint quantization selected"),
    };

    let (e0, e1) = match cem {
        0 => (
            [ep_vals[0], ep_vals[0], ep_vals[0], 255],
            [ep_vals[1], ep_vals[1], ep_vals[1], 255],
        ),
        4 => (
            [ep_vals[0], ep_vals[0], ep_vals[0], ep_vals[2]],
            [ep_vals[1], ep_vals[1], ep_vals[1], ep_vals[3]],
        ),
        8 => (
            [ep_vals[0], ep_vals[2], ep_vals[4], 255],
            [ep_vals[1], ep_vals[3], ep_vals[5], 255],
        ),
        12 => (
            [ep_vals[0], ep_vals[2], ep_vals[4], ep_vals[6]],
            [ep_vals[1], ep_vals[3], ep_vals[5], ep_vals[7]],
        ),
        _ => return Err("unexpected CEM"),
    };
    if (cem == 8 || cem == 12) && e0[0] + e0[1] + e0[2] > e1[0] + e1[1] + e1[2] {
        // Blue contraction check (encoder should always avoid this for RGB/RGBA CEMs).
        return Err("unexpected blue contraction");
    }

    let ccs = if dual != 0 { (blk[1] >> 30) & 3 } else { 0 };

    // Unpack bit-reversed weight stream from bits [127 : 128-total_wbits].
    let w_lo = blk[3].reverse_bits();
    let w_mid = blk[2].reverse_bits();
    let w_hi = blk[1].reverse_bits() & 0xFFFF;
    let wstream = (w_lo as u128) | ((w_mid as u128) << 32) | ((w_hi as u128) << 64);

    let trits = decode_bise_trits([w_lo, w_mid, 0, 0], 0, 16, 0);
    let mut out = [[0u8; 4]; 16];
    for (i, px_out) in out.iter_mut().enumerate() {
        if dual == 0 {
            let q = ((wstream >> (i * wbits as usize)) & ((1u128 << wbits) - 1)) as usize;
            let w = match wbits {
                0 => trits[i].1 * 32,
                2 => ASTC_W2[q],
                3 => ASTC_W3[q],
                4 => ASTC_W4[q],
                5 => ASTC_W5[q],
                _ => return Err("unexpected single-plane weight width"),
            };
            for (c, ch) in px_out.iter_mut().enumerate() {
                *ch = ((e0[c] * (64 - w) + e1[c] * w + 32) >> 6) as u8;
            }
        } else {
            let q0 = ((wstream >> (i * 2 * wbits as usize)) & ((1u128 << wbits) - 1)) as usize;
            let q1 =
                ((wstream >> ((i * 2 + 1) * wbits as usize)) & ((1u128 << wbits) - 1)) as usize;
            if wbits != 2 {
                return Err("unexpected dual-plane weight width");
            }
            let w0 = ASTC_W2[q0];
            let w1 = ASTC_W2[q1];
            for (c, ch) in px_out.iter_mut().enumerate() {
                let w = if c as u32 == ccs { w1 } else { w0 };
                *ch = ((e0[c] * (64 - w) + e1[c] * w + 32) >> 6) as u8;
            }
        }
    }
    Ok(out)
}

// ---------- Exact Rust Mirror of bcn_to_astc4x4.comp Encoder ----------

fn quant_192(v: u32) -> (u32, u32, u32) {
    let a = if v >= 128 { 1 } else { 0 };
    let y = if a != 0 { 255 - v } else { v };
    let guess = ((y * 95 + 63) / 126) as i32;
    let mut best = (0, 0, 0, u32::MAX);
    for d in -2..=2 {
        let k = (guess + d).clamp(0, 95) as u32;
        let m = ((k / 3) << 1) | a;
        let t = k % 3;
        let u = unquant_192(m, t);
        let err = u.abs_diff(v);
        if err < best.3 {
            best = (m, t, u, err);
        }
    }
    (best.0, best.1, best.2)
}

fn quant_48(v: u32) -> (u32, u32, u32) {
    let a = if v >= 128 { 1 } else { 0 };
    let y = if a != 0 { 255 - v } else { v };
    let guess = ((y * 23 + 62) / 124) as i32;
    let mut best = (0, 0, 0, u32::MAX);
    for d in -2..=2 {
        let k = (guess + d).clamp(0, 23) as u32;
        let m = ((k / 3) << 1) | a;
        let t = k % 3;
        let u = unquant_48(m, t);
        let err = u.abs_diff(v);
        if err < best.3 {
            best = (m, t, u, err);
        }
    }
    (best.0, best.1, best.2)
}

fn encode_5_trits(t0: u32, t1: u32, t2: u32, t3: u32, t4: u32) -> u32 {
    let c = if t2 == 2 {
        if t1 == 2 {
            0x0C | (t0 & 3)
        } else {
            let mut v = ((t1 & 1) << 4) | ((t0 >> 1) << 3) | ((t0 & 1) << 2) | 3;
            if (t0 >> 1) != 0 {
                v &= !4;
            }
            v
        }
    } else {
        ((t2 & 1) << 4) | ((t1 & 3) << 2) | (t0 & 3)
    };
    if t4 == 2 && t3 == 2 {
        ((c >> 2) << 5) | (7 << 2) | (c & 3)
    } else if t4 == 2 {
        ((t3 & 1) << 7) | (3 << 5) | (c & 0x1F)
    } else {
        ((t4 & 1) << 7) | ((t3 & 3) << 5) | (c & 0x1F)
    }
}

fn write_bits(out: &mut [u32; 4], pos: &mut u32, val: u32, count: u32) {
    let w = (*pos >> 5) as usize;
    let s = *pos & 31;
    let mask = if count == 32 {
        u32::MAX
    } else {
        (1u32 << count) - 1
    };
    let v = val & mask;
    out[w] |= v << s;
    if s + count > 32 {
        out[w + 1] |= v >> (32 - s);
    }
    *pos += count;
}

fn write_bise_trit_group(
    out: &mut [u32; 4],
    pos: &mut u32,
    m: [u32; 5],
    t: [u32; 5],
    n_bits: u32,
    emit: usize,
) {
    let tb = encode_5_trits(t[0], t[1], t[2], t[3], t[4]);
    if emit >= 1 {
        write_bits(out, pos, m[0], n_bits);
        write_bits(out, pos, tb & 3, 2);
    }
    if emit >= 2 {
        write_bits(out, pos, m[1], n_bits);
        write_bits(out, pos, (tb >> 2) & 3, 2);
    }
    if emit >= 3 {
        write_bits(out, pos, m[2], n_bits);
        write_bits(out, pos, (tb >> 4) & 1, 1);
    }
    if emit >= 4 {
        write_bits(out, pos, m[3], n_bits);
        write_bits(out, pos, (tb >> 5) & 3, 2);
    }
    if emit >= 5 {
        write_bits(out, pos, m[4], n_bits);
        write_bits(out, pos, (tb >> 7) & 1, 1);
    }
}

fn pca_endpoints_rgb(px: &[[u8; 4]; 16]) -> ([f32; 3], [f32; 3]) {
    let mut mean = [0.0f32; 3];
    for p in px {
        for c in 0..3 {
            mean[c] += p[c] as f32;
        }
    }
    for m in &mut mean {
        *m /= 16.0;
    }
    let mut cov = [[0.0f32; 3]; 3];
    for p in px {
        let d = [
            p[0] as f32 - mean[0],
            p[1] as f32 - mean[1],
            p[2] as f32 - mean[2],
        ];
        for r in 0..3 {
            for c in 0..3 {
                cov[r][c] += d[r] * d[c];
            }
        }
    }
    let mut best = 0;
    if cov[1][1] > cov[best][best] {
        best = 1;
    }
    if cov[2][2] > cov[best][best] {
        best = 2;
    }
    let mut axis = cov[best];
    let len = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
    if len < 1e-5 {
        return (mean, mean);
    }
    for a in &mut axis {
        *a /= len;
    }
    for _ in 0..4 {
        let nxt = [
            cov[0][0] * axis[0] + cov[0][1] * axis[1] + cov[0][2] * axis[2],
            cov[1][0] * axis[0] + cov[1][1] * axis[1] + cov[1][2] * axis[2],
            cov[2][0] * axis[0] + cov[2][1] * axis[1] + cov[2][2] * axis[2],
        ];
        let nl = (nxt[0] * nxt[0] + nxt[1] * nxt[1] + nxt[2] * nxt[2]).sqrt();
        if nl < 1e-5 {
            break;
        }
        axis = [nxt[0] / nl, nxt[1] / nl, nxt[2] / nl];
    }
    let (mut tmin, mut tmax) = (f32::MAX, f32::MIN);
    for p in px {
        let t = (p[0] as f32 - mean[0]) * axis[0]
            + (p[1] as f32 - mean[1]) * axis[1]
            + (p[2] as f32 - mean[2]) * axis[2];
        tmin = tmin.min(t);
        tmax = tmax.max(t);
    }
    let e0 = [
        (mean[0] + axis[0] * tmin).clamp(0.0, 255.0),
        (mean[1] + axis[1] * tmin).clamp(0.0, 255.0),
        (mean[2] + axis[2] * tmin).clamp(0.0, 255.0),
    ];
    let e1 = [
        (mean[0] + axis[0] * tmax).clamp(0.0, 255.0),
        (mean[1] + axis[1] * tmax).clamp(0.0, 255.0),
        (mean[2] + axis[2] * tmax).clamp(0.0, 255.0),
    ];
    (e0, e1)
}

fn pca_endpoints_rgba(px: &[[u8; 4]; 16]) -> ([f32; 4], [f32; 4]) {
    let mut mean = [0.0f32; 4];
    for p in px {
        for c in 0..4 {
            mean[c] += p[c] as f32;
        }
    }
    for m in &mut mean {
        *m /= 16.0;
    }
    let mut cov = [[0.0f32; 4]; 4];
    for p in px {
        let d = [
            p[0] as f32 - mean[0],
            p[1] as f32 - mean[1],
            p[2] as f32 - mean[2],
            p[3] as f32 - mean[3],
        ];
        for r in 0..4 {
            for c in 0..4 {
                cov[r][c] += d[r] * d[c];
            }
        }
    }
    let mut best = 0;
    for r in 1..4 {
        if cov[r][r] > cov[best][best] {
            best = r;
        }
    }
    let mut axis = cov[best];
    let len = axis.iter().map(|x| x * x).sum::<f32>().sqrt();
    if len < 1e-5 {
        return (mean, mean);
    }
    for a in &mut axis {
        *a /= len;
    }
    for _ in 0..4 {
        let mut nxt = [0.0f32; 4];
        for r in 0..4 {
            nxt[r] = (0..4).map(|c| cov[r][c] * axis[c]).sum();
        }
        let nl = nxt.iter().map(|x| x * x).sum::<f32>().sqrt();
        if nl < 1e-5 {
            break;
        }
        for r in 0..4 {
            axis[r] = nxt[r] / nl;
        }
    }
    let (mut tmin, mut tmax) = (f32::MAX, f32::MIN);
    for p in px {
        let t: f32 = (0..4).map(|c| (p[c] as f32 - mean[c]) * axis[c]).sum();
        tmin = tmin.min(t);
        tmax = tmax.max(t);
    }
    let mut e0 = [0.0f32; 4];
    let mut e1 = [0.0f32; 4];
    for c in 0..4 {
        e0[c] = (mean[c] + axis[c] * tmin).clamp(0.0, 255.0);
        e1[c] = (mean[c] + axis[c] * tmax).clamp(0.0, 255.0);
    }
    (e0, e1)
}

/// Mirror of the shader's `refit_endpoints_dual_rgba`: least squares endpoints for the RGB plane's and the second
/// plane's weights (2-bit).
fn refit_endpoints_dual_rgba(
    px: &[[u8; 4]; 16],
    q_rgb: &[u32; 16],
    q_a: &[u32; 16],
    e0: &mut [f32; 4],
    e1: &mut [f32; 4],
) {
    let (mut a00, mut a01, mut a11) = (0.0f32, 0.0f32, 0.0f32);
    let (mut b0, mut b1) = ([0.0f32; 3], [0.0f32; 3]);
    let (mut c00, mut c01, mut c11) = (0.0f32, 0.0f32, 0.0f32);
    let (mut d0, mut d1) = (0.0f32, 0.0f32);
    for i in 0..16 {
        let wr = ASTC_W2[q_rgb[i] as usize] as f32 * (1.0 / 64.0);
        let iwr = 1.0 - wr;
        a00 += iwr * iwr;
        a01 += iwr * wr;
        a11 += wr * wr;
        for c in 0..3 {
            b0[c] += iwr * px[i][c] as f32;
            b1[c] += wr * px[i][c] as f32;
        }
        let wa = ASTC_W2[q_a[i] as usize] as f32 * (1.0 / 64.0);
        let iwa = 1.0 - wa;
        c00 += iwa * iwa;
        c01 += iwa * wa;
        c11 += wa * wa;
        d0 += iwa * px[i][3] as f32;
        d1 += wa * px[i][3] as f32;
    }
    let detr = a00 * a11 - a01 * a01;
    if detr > 1e-4 {
        let inv = 1.0 / detr;
        for c in 0..3 {
            e0[c] = ((a11 * b0[c] - a01 * b1[c]) * inv).clamp(0.0, 255.0);
            e1[c] = ((a00 * b1[c] - a01 * b0[c]) * inv).clamp(0.0, 255.0);
        }
    }
    let deta = c00 * c11 - c01 * c01;
    if deta > 1e-4 {
        let inv = 1.0 / deta;
        e0[3] = ((c11 * d0 - c01 * d1) * inv).clamp(0.0, 255.0);
        e1[3] = ((c00 * d1 - c01 * d0) * inv).clamp(0.0, 255.0);
    }
}

/// Mirror of the shader's `OPAQUE_DUAL_SSE`.
const OPAQUE_DUAL_SSE: u32 = 16 * 4;

/// Dual-plane CEM 12 with channel `ccs` on the second plane (mirror of `eval_sse_dual_cem12`).
fn eval_dual_cem12(
    px_in: &[[u8; 4]; 16],
    ccs: usize,
) -> ([u32; 8], [u32; 8], [u32; 16], [u32; 16], u32) {
    // The channel `ccs` takes alpha's place, as in the shader, and is swapped back below.
    let mut sp = *px_in;
    if ccs < 3 {
        for p in &mut sp {
            p.swap(ccs, 3);
        }
    }
    let px = &sp;
    let (e0r, e1r) = pca_endpoints_rgb(px);
    let amin = px.iter().map(|p| p[3]).min().unwrap() as f32;
    let amax = px.iter().map(|p| p[3]).max().unwrap() as f32;
    let mut e0 = [e0r[0], e0r[1], e0r[2], amin];
    let mut e1 = [e1r[0], e1r[1], e1r[2], amax];
    let dr = [e1[0] - e0[0], e1[1] - e0[1], e1[2] - e0[2]];
    let dr2 = dr[0] * dr[0] + dr[1] * dr[1] + dr[2] * dr[2];
    let da = e1[3] - e0[3];
    let (mut qr, mut qa) = ([0u32; 16], [0u32; 16]);
    for i in 0..16 {
        let tr = if dr2 > 1e-5 {
            let num = (px[i][0] as f32 - e0[0]) * dr[0]
                + (px[i][1] as f32 - e0[1]) * dr[1]
                + (px[i][2] as f32 - e0[2]) * dr[2];
            (num / dr2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let ta = if da.abs() > 1e-5 {
            ((px[i][3] as f32 - e0[3]) / da).clamp(0.0, 1.0)
        } else {
            0.0
        };
        qr[i] = (tr * 3.0).round() as u32;
        qa[i] = (ta * 3.0).round() as u32;
    }
    refit_endpoints_dual_rgba(px, &qr, &qa, &mut e0, &mut e1);
    let (mut m, mut t, mut u) = ([0u32; 8], [0u32; 8], [0u32; 8]);
    for c in 0..4 {
        let (m0, t0, u0) = quant_48(e0[c].round() as u32);
        let (m1, t1, u1) = quant_48(e1[c].round() as u32);
        m[c * 2] = m0;
        t[c * 2] = t0;
        u[c * 2] = u0;
        m[c * 2 + 1] = m1;
        t[c * 2 + 1] = t1;
        u[c * 2 + 1] = u1;
    }
    let mut tot = 0u32;
    for i in 0..16 {
        let mut br = (0u32, u32::MAX);
        for wq in 0..4u32 {
            let w = ASTC_W2[wq as usize];
            let iw = 64 - w;
            let mut sse = 0u32;
            for c in 0..3 {
                let est = (u[c * 2] * iw + u[c * 2 + 1] * w + 32) >> 6;
                let df = est as i32 - px[i][c] as i32;
                sse += (df * df) as u32;
            }
            if sse < br.1 {
                br = (wq, sse);
            }
        }
        let mut ba = (0u32, u32::MAX);
        for wq in 0..4u32 {
            let w = ASTC_W2[wq as usize];
            let iw = 64 - w;
            let est = (u[6] * iw + u[7] * w + 32) >> 6;
            let df = est as i32 - px[i][3] as i32;
            let sse = (df * df) as u32;
            if sse < ba.1 {
                ba = (wq, sse);
            }
        }
        qr[i] = br.0;
        qa[i] = ba.0;
        tot += br.1 + ba.1;
    }
    if ccs < 3 {
        for e in 0..2 {
            m.swap(ccs * 2 + e, 6 + e);
            t.swap(ccs * 2 + e, 6 + e);
            u.swap(ccs * 2 + e, 6 + e);
        }
    }
    if u[0] + u[2] + u[4] > u[1] + u[3] + u[5] {
        for c in 0..4 {
            m.swap(c * 2, c * 2 + 1);
            t.swap(c * 2, c * 2 + 1);
        }
        for i in 0..16 {
            qr[i] = 3 - qr[i];
            qa[i] = 3 - qa[i];
        }
    }
    (m, t, qr, qa, tot)
}

/// Dual-plane CEM 12 block with `ccs` on the second plane (mirror of `write_dual_cem12`).
fn write_dual_cem12(
    md: [u32; 8],
    td: [u32; 8],
    qr: [u32; 16],
    qa: [u32; 16],
    ccs: usize,
) -> [u32; 4] {
    let mut out = [0u32; 4];
    let mut pos = 0;
    write_bits(&mut out, &mut pos, 0x442, 11);
    write_bits(&mut out, &mut pos, 0, 2);
    write_bits(&mut out, &mut pos, 12, 4);
    write_bise_trit_group(
        &mut out,
        &mut pos,
        [md[0], md[1], md[2], md[3], md[4]],
        [td[0], td[1], td[2], td[3], td[4]],
        4,
        5,
    );
    write_bise_trit_group(
        &mut out,
        &mut pos,
        [md[5], md[6], md[7], 0, 0],
        [td[5], td[6], td[7], 0, 0],
        4,
        3,
    );
    out[1] |= (ccs as u32) << 30;
    let (mut w_lo, mut w_hi) = (0u32, 0u32);
    for i in 0..8 {
        w_lo |= ((qr[i] & 3) | ((qa[i] & 3) << 2)) << (i * 4);
        w_hi |= ((qr[i + 8] & 3) | ((qa[i + 8] & 3) << 2)) << (i * 4);
    }
    out[3] = w_lo.reverse_bits();
    out[2] = w_hi.reverse_bits();
    out
}

fn encode_astc_4x4(px: &[[u8; 4]; 16]) -> [u32; 4] {
    let all_same = px.iter().all(|&p| p == px[0]);
    if all_same {
        let c = px[0];
        let r16 = ((c[0] as u32) << 8) | c[0] as u32;
        let g16 = ((c[1] as u32) << 8) | c[1] as u32;
        let b16 = ((c[2] as u32) << 8) | c[2] as u32;
        let a16 = ((c[3] as u32) << 8) | c[3] as u32;
        return [
            0xFFFF_FDFC,
            0xFFFF_FFFF,
            (g16 << 16) | r16,
            (a16 << 16) | b16,
        ];
    }

    let has_alpha = px.iter().any(|p| p[3] < 255);
    if !has_alpha {
        let mut sse8 = 0u32;
        let (mut e0, mut e1) = pca_endpoints_rgb(px);
        let dir = [e1[0] - e0[0], e1[1] - e0[1], e1[2] - e0[2]];
        let d2 = dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2];
        let mut q = [0u32; 16];
        for i in 0..16 {
            let t = if d2 > 1e-5 {
                let num = (px[i][0] as f32 - e0[0]) * dir[0]
                    + (px[i][1] as f32 - e0[1]) * dir[1]
                    + (px[i][2] as f32 - e0[2]) * dir[2];
                (num / d2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            q[i] = (t * 15.0).round() as u32;
        }
        // Refit
        let (mut a00, mut a01, mut a11) = (0.0f32, 0.0f32, 0.0f32);
        let (mut b0, mut b1) = ([0.0f32; 3], [0.0f32; 3]);
        for i in 0..16 {
            let w = ASTC_W4[q[i] as usize] as f32 / 64.0;
            let iw = 1.0 - w;
            a00 += iw * iw;
            a01 += iw * w;
            a11 += w * w;
            for c in 0..3 {
                b0[c] += iw * px[i][c] as f32;
                b1[c] += w * px[i][c] as f32;
            }
        }
        let det = a00 * a11 - a01 * a01;
        if det > 1e-4 {
            for c in 0..3 {
                e0[c] = ((a11 * b0[c] - a01 * b1[c]) / det).clamp(0.0, 255.0);
                e1[c] = ((a00 * b1[c] - a01 * b0[c]) / det).clamp(0.0, 255.0);
            }
        }
        let mut m = [0u32; 6];
        let mut t = [0u32; 6];
        let mut u = [0u32; 6];
        for c in 0..3 {
            let (m0, t0, u0) = quant_192(e0[c].round() as u32);
            let (m1, t1, u1) = quant_192(e1[c].round() as u32);
            m[c * 2] = m0;
            t[c * 2] = t0;
            u[c * 2] = u0;
            m[c * 2 + 1] = m1;
            t[c * 2 + 1] = t1;
            u[c * 2 + 1] = u1;
        }
        for i in 0..16 {
            let mut best = (0u32, u32::MAX);
            for wq in 0..16u32 {
                let w = ASTC_W4[wq as usize];
                let iw = 64 - w;
                let mut sse = 0u32;
                for c in 0..3 {
                    let est = (u[c * 2] * iw + u[c * 2 + 1] * w + 32) >> 6;
                    let df = est as i32 - px[i][c] as i32;
                    sse += (df * df) as u32;
                }
                if sse < best.1 {
                    best = (wq, sse);
                }
            }
            q[i] = best.0;
            sse8 += best.1;
        }
        if u[0] + u[2] + u[4] > u[1] + u[3] + u[5] {
            for c in 0..3 {
                m.swap(c * 2, c * 2 + 1);
                t.swap(c * 2, c * 2 + 1);
            }
            for wq in &mut q {
                *wq = 15 - *wq;
            }
        }
        let mut out = [0u32; 4];
        let mut pos = 0;
        write_bits(&mut out, &mut pos, 0x242, 11);
        write_bits(&mut out, &mut pos, 0, 2);
        write_bits(&mut out, &mut pos, 8, 4);
        write_bise_trit_group(
            &mut out,
            &mut pos,
            [m[0], m[1], m[2], m[3], m[4]],
            [t[0], t[1], t[2], t[3], t[4]],
            6,
            5,
        );
        write_bise_trit_group(
            &mut out,
            &mut pos,
            [m[5], 0, 0, 0, 0],
            [t[5], 0, 0, 0, 0],
            6,
            1,
        );
        let (mut w_lo, mut w_hi) = (0u32, 0u32);
        for i in 0..8 {
            w_lo |= (q[i] & 15) << (i * 4);
            w_hi |= (q[i + 8] & 15) << (i * 4);
        }
        out[3] = w_lo.reverse_bits();
        out[2] = w_hi.reverse_bits();
        if sse8 > OPAQUE_DUAL_SSE {
            let mut best = sse8;
            for c in 0..3 {
                let (md, td, qr, qa, ssed) = eval_dual_cem12(px, c);
                if ssed < best {
                    best = ssed;
                    out = write_dual_cem12(md, td, qr, qa, c);
                }
            }
        }
        return out;
    }

    // Alpha: compare 1-plane CEM 12 (4-bit weights) vs dual-plane CEM 12 (2-bit x 2 planes)
    let (m1, t1, q1, sse1) = {
        let (mut e0, mut e1) = pca_endpoints_rgba(px);
        let dir = [e1[0] - e0[0], e1[1] - e0[1], e1[2] - e0[2], e1[3] - e0[3]];
        let d2: f32 = dir.iter().map(|x| x * x).sum();
        let mut q = [0u32; 16];
        for i in 0..16 {
            let t = if d2 > 1e-5 {
                let num: f32 = (0..4).map(|c| (px[i][c] as f32 - e0[c]) * dir[c]).sum();
                (num / d2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            q[i] = (t * 15.0).round() as u32;
        }
        let (mut a00, mut a01, mut a11) = (0.0f32, 0.0f32, 0.0f32);
        let (mut b0, mut b1) = ([0.0f32; 4], [0.0f32; 4]);
        for i in 0..16 {
            let w = ASTC_W4[q[i] as usize] as f32 / 64.0;
            let iw = 1.0 - w;
            a00 += iw * iw;
            a01 += iw * w;
            a11 += w * w;
            for c in 0..4 {
                b0[c] += iw * px[i][c] as f32;
                b1[c] += w * px[i][c] as f32;
            }
        }
        let det = a00 * a11 - a01 * a01;
        if det > 1e-4 {
            for c in 0..4 {
                e0[c] = ((a11 * b0[c] - a01 * b1[c]) / det).clamp(0.0, 255.0);
                e1[c] = ((a00 * b1[c] - a01 * b0[c]) / det).clamp(0.0, 255.0);
            }
        }
        let (mut m, mut t, mut u) = ([0u32; 8], [0u32; 8], [0u32; 8]);
        for c in 0..4 {
            let (m0, t0, u0) = quant_48(e0[c].round() as u32);
            let (m1, t1, u1) = quant_48(e1[c].round() as u32);
            m[c * 2] = m0;
            t[c * 2] = t0;
            u[c * 2] = u0;
            m[c * 2 + 1] = m1;
            t[c * 2 + 1] = t1;
            u[c * 2 + 1] = u1;
        }
        let mut tot = 0u32;
        for i in 0..16 {
            let mut best = (0u32, u32::MAX);
            for wq in 0..16u32 {
                let w = ASTC_W4[wq as usize];
                let iw = 64 - w;
                let mut sse = 0u32;
                for c in 0..4 {
                    let est = (u[c * 2] * iw + u[c * 2 + 1] * w + 32) >> 6;
                    let df = est as i32 - px[i][c] as i32;
                    sse += (df * df) as u32;
                }
                if sse < best.1 {
                    best = (wq, sse);
                }
            }
            q[i] = best.0;
            tot += best.1;
        }
        if u[0] + u[2] + u[4] > u[1] + u[3] + u[5] {
            for c in 0..4 {
                m.swap(c * 2, c * 2 + 1);
                t.swap(c * 2, c * 2 + 1);
            }
            for wq in &mut q {
                *wq = 15 - *wq;
            }
        }
        (m, t, q, tot)
    };

    let (md, td, qr, qa, ssed) = eval_dual_cem12(px, 3);

    if ssed < sse1 {
        return write_dual_cem12(md, td, qr, qa, 3);
    }
    let mut out = [0u32; 4];
    let mut pos = 0;
    {
        write_bits(&mut out, &mut pos, 0x242, 11);
        write_bits(&mut out, &mut pos, 0, 2);
        write_bits(&mut out, &mut pos, 12, 4);
        write_bise_trit_group(
            &mut out,
            &mut pos,
            [m1[0], m1[1], m1[2], m1[3], m1[4]],
            [t1[0], t1[1], t1[2], t1[3], t1[4]],
            4,
            5,
        );
        write_bise_trit_group(
            &mut out,
            &mut pos,
            [m1[5], m1[6], m1[7], 0, 0],
            [t1[5], t1[6], t1[7], 0, 0],
            4,
            3,
        );
        let (mut w_lo, mut w_hi) = (0u32, 0u32);
        for i in 0..8 {
            w_lo |= (q1[i] & 15) << (i * 4);
            w_hi |= (q1[i + 8] & 15) << (i * 4);
        }
        out[3] = w_lo.reverse_bits();
        out[2] = w_hi.reverse_bits();
    }
    out
}

fn psnr_rgba(orig: &[[u8; 4]; 16], dec: &[[u8; 4]; 16]) -> f64 {
    let mut sse = 0.0f64;
    for i in 0..16 {
        for c in 0..4 {
            let d = orig[i][c] as f64 - dec[i][c] as f64;
            sse += d * d;
        }
    }
    if sse == 0.0 {
        return f64::INFINITY;
    }
    let mse = sse / 64.0;
    20.0 * (255.0 / mse.sqrt()).log10()
}

fn decode_rgtc_unorm(w0: u32, w1: u32) -> [u8; 16] {
    let e0 = w0 & 0xFF;
    let e1 = (w0 >> 8) & 0xFF;
    let mut pal = [0u32; 8];
    pal[0] = e0;
    pal[1] = e1;
    if e0 > e1 {
        for i in 1..=6u32 {
            pal[(i + 1) as usize] = ((7 - i) * e0 + i * e1 + 3) / 7;
        }
    } else {
        for i in 1..=4u32 {
            pal[(i + 1) as usize] = ((5 - i) * e0 + i * e1 + 2) / 5;
        }
        pal[6] = 0;
        pal[7] = 255;
    }
    let lo = (w0 >> 16) | (w1 << 16);
    let hi = w1 >> 16;
    let mut out = [0u8; 16];
    for (i, slot) in out.iter_mut().enumerate() {
        let bit_off = i as u32 * 3;
        let idx = if bit_off < 32 {
            let mut v = lo >> bit_off;
            if bit_off + 3 > 32 {
                v |= hi << (32 - bit_off);
            }
            v
        } else {
            hi >> (bit_off - 32)
        };
        *slot = pal[(idx & 7) as usize] as u8;
    }
    out
}

fn pack_rgtc_block(e0: u8, e1: u8, idx: [u8; 16]) -> (u32, u32) {
    let mut bits = 0u64;
    for (i, &k) in idx.iter().enumerate() {
        bits |= ((k & 7) as u64) << (i * 3);
    }
    let w0 = (e0 as u32) | ((e1 as u32) << 8) | (((bits & 0xFFFF) as u32) << 16);
    let w1 = (bits >> 16) as u32;
    (w0, w1)
}

fn clamp_mip_tail_ch(ch: [u8; 16], pw: usize, ph: usize) -> [u8; 16] {
    let mut out = [0u8; 16];
    for y in 0..4 {
        let sy = y.min(ph - 1);
        for x in 0..4 {
            let sx = x.min(pw - 1);
            out[y * 4 + x] = ch[sy * 4 + sx];
        }
    }
    out
}

fn encode_void_extent_blk(c: [u8; 4]) -> [u32; 4] {
    let r16 = ((c[0] as u32) << 8) | c[0] as u32;
    let g16 = ((c[1] as u32) << 8) | c[1] as u32;
    let b16 = ((c[2] as u32) << 8) | c[2] as u32;
    let a16 = ((c[3] as u32) << 8) | c[3] as u32;
    [
        0xFFFF_FDFC,
        0xFFFF_FFFF,
        (g16 << 16) | r16,
        (a16 << 16) | b16,
    ]
}

fn encode_bc4_cem0(r: &[u8; 16]) -> [u32; 4] {
    let rmin = *r.iter().min().unwrap() as u32;
    let rmax = *r.iter().max().unwrap() as u32;
    if rmin == rmax {
        return encode_void_extent_blk([rmin as u8, rmin as u8, rmin as u8, 255]);
    }
    let mut q = [0u32; 16];
    for i in 0..16 {
        let ri = r[i] as u32;
        let mut best = (0u32, u32::MAX);
        for (wq, &w) in ASTC_W5.iter().enumerate() {
            let est = (rmin * (64 - w) + rmax * w + 32) >> 6;
            let err = est.abs_diff(ri);
            if err < best.1 {
                best = (wq as u32, err);
            }
        }
        q[i] = best.0;
    }
    let mut out = [0u32; 4];
    let mut pos = 0;
    write_bits(&mut out, &mut pos, 0x253, 11);
    write_bits(&mut out, &mut pos, 0, 2);
    write_bits(&mut out, &mut pos, 0, 4);
    write_bits(&mut out, &mut pos, rmin, 8);
    write_bits(&mut out, &mut pos, rmax, 8);

    let (mut w0, mut w1, mut w2) = (0u32, 0u32, 0u32);
    for (i, &qv_raw) in q.iter().enumerate() {
        let bit_off = i as u32 * 5;
        let qv = qv_raw & 31;
        if bit_off < 32 {
            w0 |= qv << bit_off;
            if bit_off + 5 > 32 {
                w1 |= qv >> (32 - bit_off);
            }
        } else if bit_off < 64 {
            let s = bit_off - 32;
            w1 |= qv << s;
            if s + 5 > 32 {
                w2 |= qv >> (32 - s);
            }
        } else {
            w2 |= qv << (bit_off - 64);
        }
    }
    out[3] = w0.reverse_bits();
    out[2] = w1.reverse_bits();
    out[1] |= w2.reverse_bits();
    out
}

fn encode_bc5_cem4(r: &[u8; 16], g: &[u8; 16]) -> [u32; 4] {
    let rmin = *r.iter().min().unwrap() as u32;
    let rmax = *r.iter().max().unwrap() as u32;
    let gmin = *g.iter().min().unwrap() as u32;
    let gmax = *g.iter().max().unwrap() as u32;
    if rmin == rmax && gmin == gmax {
        return encode_void_extent_blk([rmin as u8, rmin as u8, rmin as u8, gmin as u8]);
    }

    let mr: f32 = r.iter().map(|&v| v as f32).sum::<f32>() / 16.0;
    let mg: f32 = g.iter().map(|&v| v as f32).sum::<f32>() / 16.0;
    let cov: f32 = (0..16)
        .map(|i| (r[i] as f32 - mr) * (g[i] as f32 - mg))
        .sum();
    let mut l0_1 = rmin;
    let mut l1_1 = rmax;
    let (mut a0_1, mut a1_1) = if cov < 0.0 {
        (gmax, gmin)
    } else {
        (gmin, gmax)
    };
    let dr = l1_1 as f32 - l0_1 as f32;
    let da = a1_1 as f32 - a0_1 as f32;
    let d2 = dr * dr + da * da;
    let mut q1 = [0u32; 16];
    for i in 0..16 {
        let t = if d2 > 1e-5 {
            (((r[i] as f32 - l0_1 as f32) * dr + (g[i] as f32 - a0_1 as f32) * da) / d2)
                .clamp(0.0, 1.0)
        } else {
            0.0
        };
        q1[i] = (t * 15.0).round() as u32;
    }
    let (mut a00, mut a01, mut a11) = (0.0f32, 0.0f32, 0.0f32);
    let (mut br0, mut br1, mut bg0, mut bg1) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for i in 0..16 {
        let w = ASTC_W4[q1[i] as usize] as f32 / 64.0;
        let iw = 1.0 - w;
        a00 += iw * iw;
        a01 += iw * w;
        a11 += w * w;
        br0 += iw * r[i] as f32;
        br1 += w * r[i] as f32;
        bg0 += iw * g[i] as f32;
        bg1 += w * g[i] as f32;
    }
    let det = a00 * a11 - a01 * a01;
    if det > 1e-4 {
        let inv = 1.0 / det;
        l0_1 = ((a11 * br0 - a01 * br1) * inv).round().clamp(0.0, 255.0) as u32;
        l1_1 = ((a00 * br1 - a01 * br0) * inv).round().clamp(0.0, 255.0) as u32;
        a0_1 = ((a11 * bg0 - a01 * bg1) * inv).round().clamp(0.0, 255.0) as u32;
        a1_1 = ((a00 * bg1 - a01 * bg0) * inv).round().clamp(0.0, 255.0) as u32;
    }
    let mut sse1 = 0u32;
    for i in 0..16 {
        let mut best = (0u32, u32::MAX);
        for (wq, &w) in ASTC_W4.iter().enumerate() {
            let iw = 64 - w;
            let el = (l0_1 * iw + l1_1 * w + 32) >> 6;
            let ea = (a0_1 * iw + a1_1 * w + 32) >> 6;
            let dlr = el as i32 - r[i] as i32;
            let dag = ea as i32 - g[i] as i32;
            let sse = (dlr * dlr + dag * dag) as u32;
            if sse < best.1 {
                best = (wq as u32, sse);
            }
        }
        q1[i] = best.0;
        sse1 += best.1;
    }

    let (mut qr, mut qa) = ([0u32; 16], [0u32; 16]);
    let mut ssed = 0u32;
    for i in 0..16 {
        let mut br = (0u32, u32::MAX);
        for (wq, &w) in ASTC_W2.iter().enumerate() {
            let iw = 64 - w;
            let el = (rmin * iw + rmax * w + 32) >> 6;
            let df = el as i32 - r[i] as i32;
            let sse = (df * df) as u32;
            if sse < br.1 {
                br = (wq as u32, sse);
            }
        }
        let mut ba = (0u32, u32::MAX);
        for (wq, &w) in ASTC_W2.iter().enumerate() {
            let iw = 64 - w;
            let ea = (gmin * iw + gmax * w + 32) >> 6;
            let df = ea as i32 - g[i] as i32;
            let sse = (df * df) as u32;
            if sse < ba.1 {
                ba = (wq as u32, sse);
            }
        }
        qr[i] = br.0;
        qa[i] = ba.0;
        ssed += br.1 + ba.1;
    }

    let mut out = [0u32; 4];
    let mut pos = 0;
    if ssed < sse1 {
        write_bits(&mut out, &mut pos, 0x442, 11);
        write_bits(&mut out, &mut pos, 0, 2);
        write_bits(&mut out, &mut pos, 4, 4);
        write_bits(&mut out, &mut pos, rmin, 8);
        write_bits(&mut out, &mut pos, rmax, 8);
        write_bits(&mut out, &mut pos, gmin, 8);
        write_bits(&mut out, &mut pos, gmax, 8);
        out[1] |= 3 << 30;
        let (mut w_lo, mut w_hi) = (0u32, 0u32);
        for i in 0..8 {
            w_lo |= ((qr[i] & 3) | ((qa[i] & 3) << 2)) << (i * 4);
            w_hi |= ((qr[i + 8] & 3) | ((qa[i + 8] & 3) << 2)) << (i * 4);
        }
        out[3] = w_lo.reverse_bits();
        out[2] = w_hi.reverse_bits();
    } else {
        write_bits(&mut out, &mut pos, 0x242, 11);
        write_bits(&mut out, &mut pos, 0, 2);
        write_bits(&mut out, &mut pos, 4, 4);
        write_bits(&mut out, &mut pos, l0_1, 8);
        write_bits(&mut out, &mut pos, l1_1, 8);
        write_bits(&mut out, &mut pos, a0_1, 8);
        write_bits(&mut out, &mut pos, a1_1, 8);
        let (mut w_lo, mut w_hi) = (0u32, 0u32);
        for i in 0..8 {
            w_lo |= (q1[i] & 15) << (i * 4);
            w_hi |= (q1[i + 8] & 15) << (i * 4);
        }
        out[3] = w_lo.reverse_bits();
        out[2] = w_hi.reverse_bits();
    }
    out
}

fn psnr_bc4(orig: &[u8; 16], dec: &[[u8; 4]; 16]) -> f64 {
    let mut sse = 0.0f64;
    for i in 0..16 {
        assert_eq!(dec[i][0], dec[i][1]);
        assert_eq!(dec[i][0], dec[i][2]);
        assert_eq!(dec[i][3], 255);
        let d = orig[i] as f64 - dec[i][0] as f64;
        sse += d * d;
    }
    if sse == 0.0 {
        return f64::INFINITY;
    }
    20.0 * (255.0 / (sse / 16.0).sqrt()).log10()
}

fn psnr_bc5(orig_r: &[u8; 16], orig_g: &[u8; 16], dec: &[[u8; 4]; 16]) -> f64 {
    let mut sse = 0.0f64;
    for i in 0..16 {
        assert_eq!(dec[i][0], dec[i][1]);
        assert_eq!(dec[i][0], dec[i][2]);
        let dr = orig_r[i] as f64 - dec[i][0] as f64;
        let dg = orig_g[i] as f64 - dec[i][3] as f64;
        sse += dr * dr + dg * dg;
    }
    if sse == 0.0 {
        return f64::INFINITY;
    }
    20.0 * (255.0 / (sse / 32.0).sqrt()).log10()
}

// ---------- Tests ----------

#[test]
fn bise_5_trits_roundtrips_all_243_tuples() {
    for t0 in 0..3 {
        for t1 in 0..3 {
            for t2 in 0..3 {
                for t3 in 0..3 {
                    for t4 in 0..3 {
                        let enc = encode_5_trits(t0, t1, t2, t3, t4);
                        let dec = decode_5_trits(enc);
                        assert_eq!(
                            dec,
                            [t0, t1, t2, t3, t4],
                            "mismatch for ({t0},{t1},{t2},{t3},{t4}) -> 0x{enc:02X}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn quant_192_and_48_monotonic_and_full_range() {
    let mut prev = None;
    for k in 0..96u32 {
        let u = unquant_192((k / 3) << 1, k % 3);
        if let Some(p) = prev {
            assert!(
                u > p,
                "QUANT_192 not strictly increasing at k={k}: {p} -> {u}"
            );
        }
        prev = Some(u);
        // Mirror symmetry check
        let um = unquant_192(((k / 3) << 1) | 1, k % 3);
        assert_eq!(u + um, 255, "QUANT_192 symmetry failed at k={k}");
    }
    assert_eq!(unquant_192(0, 0), 0);
    assert_eq!(unquant_192(1, 0), 255);

    let mut prev48 = None;
    for k in 0..24u32 {
        let u = unquant_48((k / 3) << 1, k % 3);
        if let Some(p) = prev48 {
            assert!(
                u > p,
                "QUANT_48 not strictly increasing at k={k}: {p} -> {u}"
            );
        }
        prev48 = Some(u);
        let um = unquant_48(((k / 3) << 1) | 1, k % 3);
        assert_eq!(u + um, 255, "QUANT_48 symmetry failed at k={k}");
    }
    assert_eq!(unquant_48(0, 0), 0);
    assert_eq!(unquant_48(1, 0), 255);
}

#[test]
fn astc_4x4_decoder_proof_and_psnr() {
    // 1. Constant solid color (exact void-extent, lossless)
    let solid = [[37u8, 142, 211, 255]; 16];
    let dec_solid = decode_astc_4x4(encode_astc_4x4(&solid)).expect("valid solid block");
    assert_eq!(
        dec_solid, solid,
        "void-extent must be exact 0-error lossless"
    );

    let solid_a = [[120u8, 80, 200, 96]; 16];
    let dec_solid_a = decode_astc_4x4(encode_astc_4x4(&solid_a)).expect("valid solid alpha");
    assert_eq!(dec_solid_a, solid_a, "void-extent alpha must be lossless");

    // 2. Horizontal RGB gradient
    let mut hgrad = [[0u8; 4]; 16];
    for y in 0..4 {
        for x in 0..4 {
            let t = x as u8;
            hgrad[y * 4 + x] = [20 + t * 70, 220 - t * 60, 40 + t * 50, 255];
        }
    }
    let p_h = psnr_rgba(&hgrad, &decode_astc_4x4(encode_astc_4x4(&hgrad)).unwrap());
    eprintln!("PSNR horizontal_rgb_gradient = {p_h:.2} dB");
    assert!(
        p_h >= 32.0,
        "horizontal RGB gradient PSNR too low: {p_h:.2}"
    );

    // 3. Diagonal RGB gradient
    let mut dgrad = [[0u8; 4]; 16];
    for y in 0..4 {
        for x in 0..4 {
            let t = (x + y) as u8;
            dgrad[y * 4 + x] = [t * 40, 250 - t * 35, 30 + t * 30, 255];
        }
    }
    let p_d = psnr_rgba(&dgrad, &decode_astc_4x4(encode_astc_4x4(&dgrad)).unwrap());
    eprintln!("PSNR diagonal_rgb_gradient = {p_d:.2} dB");
    assert!(p_d >= 32.0, "diagonal RGB gradient PSNR too low: {p_d:.2}");

    // 4. High-contrast edge
    let mut edge = [[0u8; 4]; 16];
    for y in 0..4 {
        for x in 0..4 {
            edge[y * 4 + x] = if x < 2 {
                [10, 20, 30, 255]
            } else {
                [245, 210, 40, 255]
            };
        }
    }
    let p_e = psnr_rgba(&edge, &decode_astc_4x4(encode_astc_4x4(&edge)).unwrap());
    eprintln!("PSNR high_contrast_edge = {p_e:.2} dB");
    assert!(p_e >= 32.0, "high-contrast edge PSNR too low: {p_e:.2}");

    // 5. Punch-through alpha (BC1 1-bit alpha)
    let mut punch = [[0u8; 4]; 16];
    for y in 0..4 {
        for x in 0..4 {
            punch[y * 4 + x] = if (x + y) % 2 == 0 {
                [200, 120, 60, 255]
            } else {
                [0, 0, 0, 0]
            };
        }
    }
    let p_pt = psnr_rgba(&punch, &decode_astc_4x4(encode_astc_4x4(&punch)).unwrap());
    eprintln!("PSNR bc1_punch_through = {p_pt:.2} dB");
    assert!(p_pt >= 32.0, "punch-through alpha PSNR too low: {p_pt:.2}");

    // 6. Smooth alpha gradient (BC3/BC7 correlated)
    let mut agrad = [[0u8; 4]; 16];
    for y in 0..4 {
        for x in 0..4 {
            let t = (y * 4 + x) as u8;
            agrad[y * 4 + x] = [30 + t * 14, 240 - t * 12, 80 + t * 8, t * 17];
        }
    }
    let p_a = psnr_rgba(&agrad, &decode_astc_4x4(encode_astc_4x4(&agrad)).unwrap());
    eprintln!("PSNR smooth_alpha_gradient = {p_a:.2} dB");
    assert!(p_a >= 32.0, "smooth alpha gradient PSNR too low: {p_a:.2}");

    // 7. Uncorrelated RGB + Alpha (exercises dual-plane CEM 12, block mode 0x442, CCS=3)
    let mut uncorr = [[0u8; 4]; 16];
    for y in 0..4 {
        for x in 0..4 {
            let r = (x * 85) as u8;
            let a = (y * 85) as u8;
            uncorr[y * 4 + x] = [r, 128, 255 - r, a];
        }
    }
    let blk_u = encode_astc_4x4(&uncorr);
    assert_eq!(
        blk_u[0] & 0x7FF,
        0x442,
        "uncorrelated RGB+A must select dual-plane mode 0x442"
    );
    let p_u = psnr_rgba(&uncorr, &decode_astc_4x4(blk_u).unwrap());
    eprintln!(
        "PSNR uncorrelated_dual_plane = {p_u:.2} dB (mode=0x{:03X})",
        blk_u[0] & 0x7FF
    );
    assert!(
        p_u >= 32.0,
        "dual-plane uncorrelated alpha PSNR too low: {p_u:.2}"
    );
}

#[test]
fn bc4_cem0_and_bc5_cem4_roundtrip_and_psnr() {
    // 1. RGTC UNORM decoder exactness (both e0 > e1 8-level and e0 <= e1 6-level + 0/255).
    let (w0_8, w1_8) = pack_rgtc_block(255, 0, [0, 1, 2, 3, 4, 5, 6, 7, 7, 6, 5, 4, 3, 2, 1, 0]);
    let dec8 = decode_rgtc_unorm(w0_8, w1_8);
    assert_eq!(
        dec8,
        [
            255, 0, 219, 182, 146, 109, 73, 36, 36, 73, 109, 146, 182, 219, 0, 255
        ]
    );
    let (w0_6, w1_6) = pack_rgtc_block(50, 200, [0, 1, 2, 3, 4, 5, 6, 7, 0, 1, 6, 7, 2, 3, 4, 5]);
    let dec6 = decode_rgtc_unorm(w0_6, w1_6);
    assert_eq!(
        dec6,
        [
            50, 200, 80, 110, 140, 170, 0, 255, 50, 200, 0, 255, 80, 110, 140, 170
        ]
    );

    // 2. BC4 constant block -> exact void-extent [r0, r0, r0, 255].
    let bc4_const = [137u8; 16];
    let blk_c4 = encode_bc4_cem0(&bc4_const);
    assert_eq!(blk_c4[0] & 0x1FF, 0x1FC);
    let dec_c4 = decode_astc_4x4(blk_c4).expect("valid BC4 void-extent");
    assert_eq!(dec_c4, [[137, 137, 137, 255]; 16]);

    // 3. BC4 varying blocks (mode 0x253, CEM 0, QUANT_256).
    let bc4_8lvl = dec8;
    let blk_bc4_8 = encode_bc4_cem0(&bc4_8lvl);
    assert_eq!(blk_bc4_8[0] & 0x7FF, 0x253);
    assert_eq!((blk_bc4_8[0] >> 13) & 15, 0);
    let p_bc4_8 = psnr_bc4(&bc4_8lvl, &decode_astc_4x4(blk_bc4_8).expect("valid BC4"));
    eprintln!("PSNR bc4_full_8lvl = {p_bc4_8:.2} dB (mode=0x253)");
    assert!(p_bc4_8 >= 40.0, "BC4 8-level PSNR too low: {p_bc4_8:.2}");

    let bc4_ramp: [u8; 16] = core::array::from_fn(|i| (i * 17) as u8);
    let blk_bc4_r = encode_bc4_cem0(&bc4_ramp);
    let p_bc4_r = psnr_bc4(&bc4_ramp, &decode_astc_4x4(blk_bc4_r).expect("valid BC4"));
    eprintln!("PSNR bc4_full_ramp = {p_bc4_r:.2} dB");
    assert!(p_bc4_r >= 40.0, "BC4 ramp PSNR too low: {p_bc4_r:.2}");

    let bc4_mid: [u8; 16] = core::array::from_fn(|i| 80 + (i * 5) as u8);
    let p_bc4_m = psnr_bc4(
        &bc4_mid,
        &decode_astc_4x4(encode_bc4_cem0(&bc4_mid)).unwrap(),
    );
    eprintln!("PSNR bc4_mid_ramp = {p_bc4_m:.2} dB");
    assert!(p_bc4_m >= 40.0, "BC4 mid ramp PSNR too low: {p_bc4_m:.2}");

    let bc4_noisy = dec6;
    let p_bc4_n = psnr_bc4(
        &bc4_noisy,
        &decode_astc_4x4(encode_bc4_cem0(&bc4_noisy)).unwrap(),
    );
    eprintln!("PSNR bc4_6lvl_0_255 = {p_bc4_n:.2} dB");
    assert!(p_bc4_n >= 40.0, "BC4 6-level PSNR too low: {p_bc4_n:.2}");

    // 4. BC4 odd mip-tail edge clamp (2x3 valid sub-rect; constant valid region -> void-extent).
    let mut bc4_tail = [0xEEu8; 16];
    for y in 0..3 {
        for x in 0..2 {
            bc4_tail[y * 4 + x] = 91;
        }
    }
    let bc4_clamped = clamp_mip_tail_ch(bc4_tail, 2, 3);
    assert_eq!(bc4_clamped, [91u8; 16]);
    let dec_t4 = decode_astc_4x4(encode_bc4_cem0(&bc4_clamped)).expect("valid BC4 tail");
    assert_eq!(dec_t4, [[91, 91, 91, 255]; 16]);

    // 5. BC5 constant block -> exact void-extent [r0, r0, r0, g0].
    let bc5_r_c = [64u8; 16];
    let bc5_g_c = [192u8; 16];
    let blk_c5 = encode_bc5_cem4(&bc5_r_c, &bc5_g_c);
    assert_eq!(blk_c5[0] & 0x1FF, 0x1FC);
    let dec_c5 = decode_astc_4x4(blk_c5).expect("valid BC5 void-extent");
    assert_eq!(dec_c5, [[64, 64, 64, 192]; 16]);

    // 6. BC5 uncorrelated RG normal map -> dual-plane 0x442, CEM 4, CCS=3, QUANT_256.
    let bc5_r_uncorr: [u8; 16] = core::array::from_fn(|i| ((i % 4) * 85) as u8);
    let bc5_g_uncorr: [u8; 16] = core::array::from_fn(|i| ((i / 4) * 85) as u8);
    let blk_u5 = encode_bc5_cem4(&bc5_r_uncorr, &bc5_g_uncorr);
    assert_eq!(blk_u5[0] & 0x7FF, 0x442);
    assert_eq!((blk_u5[0] >> 13) & 15, 4);
    assert_eq!((blk_u5[1] >> 30) & 3, 3);
    let p_u5 = psnr_bc5(
        &bc5_r_uncorr,
        &bc5_g_uncorr,
        &decode_astc_4x4(blk_u5).expect("valid BC5 dual-plane"),
    );
    eprintln!("PSNR bc5_uncorr_normal = {p_u5:.2} dB (mode=0x442)");
    assert!(p_u5 >= 36.0, "BC5 uncorrelated PSNR too low: {p_u5:.2}");

    // 7. BC5 tangent-space normal map (gentle uncorrelated X/Y slopes around 128).
    let bc5_r_norm: [u8; 16] =
        core::array::from_fn(|i| (88 + (i % 4) as i32 * 26 + (i / 4) as i32 * 2) as u8);
    let bc5_g_norm: [u8; 16] =
        core::array::from_fn(|i| (93 + (i / 4) as i32 * 24 - (i % 4) as i32 * 3) as u8);
    let blk_n5 = encode_bc5_cem4(&bc5_r_norm, &bc5_g_norm);
    let p_n5 = psnr_bc5(
        &bc5_r_norm,
        &bc5_g_norm,
        &decode_astc_4x4(blk_n5).expect("valid BC5 normal map"),
    );
    eprintln!(
        "PSNR bc5_tangent_normal = {p_n5:.2} dB (mode=0x{:03X})",
        blk_n5[0] & 0x7FF
    );
    assert!(p_n5 >= 36.0, "BC5 tangent normal PSNR too low: {p_n5:.2}");

    // 8. BC5 positively and negatively correlated ramps -> single-plane 0x242, CEM 4, QUANT_256.
    let bc5_r_pos: [u8; 16] = core::array::from_fn(|i| (i * 17) as u8);
    let bc5_g_pos: [u8; 16] = core::array::from_fn(|i| (i * 17) as u8);
    let blk_cp = encode_bc5_cem4(&bc5_r_pos, &bc5_g_pos);
    assert_eq!(blk_cp[0] & 0x7FF, 0x242);
    assert_eq!((blk_cp[0] >> 13) & 15, 4);
    let p_cp = psnr_bc5(
        &bc5_r_pos,
        &bc5_g_pos,
        &decode_astc_4x4(blk_cp).expect("valid BC5 corr+"),
    );
    eprintln!("PSNR bc5_corr_pos = {p_cp:.2} dB (mode=0x242)");
    assert!(p_cp >= 36.0, "BC5 corr+ PSNR too low: {p_cp:.2}");

    let bc5_g_neg: [u8; 16] = core::array::from_fn(|i| 255 - (i * 17) as u8);
    let blk_cn = encode_bc5_cem4(&bc5_r_pos, &bc5_g_neg);
    assert_eq!(blk_cn[0] & 0x7FF, 0x242);
    let p_cn = psnr_bc5(
        &bc5_r_pos,
        &bc5_g_neg,
        &decode_astc_4x4(blk_cn).expect("valid BC5 corr-"),
    );
    eprintln!("PSNR bc5_corr_neg = {p_cn:.2} dB (mode=0x242)");
    assert!(p_cn >= 36.0, "BC5 corr- PSNR too low: {p_cn:.2}");

    // 9. BC5 odd mip-tail edge clamp (1x2 valid sub-rect; garbage outside must be ignored).
    let mut bc5_tail_r = [0xFAu8; 16];
    let mut bc5_tail_g = [0x05u8; 16];
    bc5_tail_r[0] = 40;
    bc5_tail_g[0] = 210;
    bc5_tail_r[4] = 40;
    bc5_tail_g[4] = 210;
    let clamped_r = clamp_mip_tail_ch(bc5_tail_r, 1, 2);
    let clamped_g = clamp_mip_tail_ch(bc5_tail_g, 1, 2);
    let dec_t5 = decode_astc_4x4(encode_bc5_cem4(&clamped_r, &clamped_g)).expect("valid BC5 tail");
    assert_eq!(dec_t5, [[40, 40, 40, 210]; 16]);
}

#[test]
fn spirv_blobs_are_valid() {
    for spv in [ASTC_PATH_A_SPV, ASTC_PATH_B_SPV] {
        assert!(spv.len() >= 20_000);
        assert_eq!(spv[0], 0x0723_0203, "SPIR-V magic");
        assert_eq!(spv[1], 0x0001_0300, "SPIR-V 1.3 (Vulkan 1.1)");
    }
}

#[test]
fn opaque_channels_off_one_line_take_a_second_plane() {
    // A font's two layers in R and G, B 0 and A 255: no line through RGB fits them, so one goes on the second plane.
    let mut font = [[0u8; 4]; 16];
    for y in 0..4 {
        for x in 0..4 {
            let fill = if x >= 2 { 255 } else { 0 };
            let outline = if y == 1 || y == 2 { 230 } else { 10 };
            font[y * 4 + x] = [fill, outline, 0, 255];
        }
    }
    let blk = encode_astc_4x4(&font);
    assert_eq!(blk[0] & 0x7FF, 0x442, "dual plane");
    let ccs = (blk[1] >> 30) & 3;
    assert!(
        ccs == 0 || ccs == 1,
        "R or G on the second plane, got {ccs}"
    );
    let dec = decode_astc_4x4(blk).unwrap();
    let p = psnr_rgba(&font, &dec);
    eprintln!("PSNR font_rg_layers = {p:.2} dB (second plane {ccs})");
    assert!(p >= 40.0, "font R/G layers PSNR too low: {p:.2}");
    assert!(
        dec.iter().all(|t| t[2] == 0 && t[3] == 255),
        "B and A kept exactly"
    );

    // Colours on one line keep the single-plane RGB block.
    let mut line = [[0u8; 4]; 16];
    for (i, t) in line.iter_mut().enumerate() {
        let v = (i * 16) as u8;
        *t = [v, v / 2, 255 - v, 255];
    }
    assert_eq!(
        encode_astc_4x4(&line)[0] & 0x7FF,
        0x242,
        "one line: single plane"
    );
    // A block with alpha keeps alpha on its second plane.
    let mut alpha = font;
    alpha[0][3] = 0;
    let b = encode_astc_4x4(&alpha);
    assert!(
        b[0] & 0x7FF != 0x442 || (b[1] >> 30) & 3 == 3,
        "alpha keeps CCS 3"
    );
}

// ---------- The CPU's encoder (astc_blocks.rs) ----------

/// A block's texels as the shader's view reads them: BC4 as grey, BC5's green as alpha.
fn source(format: i32, block: &[u8]) -> [[u8; 4]; 16] {
    let (read, bytes) = match format {
        0x41 => (0x42, 4), // and black that is not transparent
        0x49 => (format, 1),
        0x4B => (format, 2),
        _ => (format, 4),
    };
    let mut t = [0u8; 64];
    let rows = 4 * bytes;
    let to = &mut t[..4 * rows];
    assert!(decode_surface(read, 4, 4, 1, block, block.len(), to, rows));
    core::array::from_fn(|i| match format {
        0x41 => [t[4 * i], t[4 * i + 1], t[4 * i + 2], 255],
        0x49 => [t[i], t[i], t[i], 255],
        0x4B => [t[2 * i], t[2 * i], t[2 * i], t[2 * i + 1]],
        _ => core::array::from_fn(|c| t[4 * i + c]),
    })
}

/// A block of which `w` x `h` texels lie inside the image.
fn part_on_the_cpu(format: i32, block: &[u8], [w, h]: [usize; 2]) -> [[u8; 4]; 16] {
    let mut out = [0u8; 16];
    assert!(encode_rows(format, [w, h], block, block.len(), &mut out));
    let words =
        core::array::from_fn(|i| u32::from_le_bytes(core::array::from_fn(|b| out[4 * i + b])));
    decode_astc_4x4(words).unwrap_or_else(|e| panic!("{format:#x} {block:02x?}: {e}"))
}

fn on_the_cpu(format: i32, block: &[u8]) -> [[u8; 4]; 16] {
    part_on_the_cpu(format, block, [4, 4])
}

fn off(a: &[[u8; 4]; 16], b: &[[u8; 4]; 16]) -> u32 {
    let texels = a.as_flattened().iter().zip(b.as_flattened());
    texels.map(|(a, b)| u32::from(a.abs_diff(*b)).pow(2)).sum()
}

struct Bytes(u64);

impl Bytes {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// Two values that lie `n` apart at most.
    fn near(&mut self, n: u64) -> [u8; 2] {
        let a = self.next() % 256;
        [a as u8, (a + self.next() % (n + 1)).min(255) as u8]
    }
    fn block(&mut self, format: i32, k: u32) -> Vec<u8> {
        let n = [4, 16, 60, 255][k as usize % 4];
        let ends565 = |r: &mut Self| {
            let [[a, b], [c, d], [e, f]] = [r.near(n), r.near(n), r.near(n)];
            let to = |r: u8, g: u8, b: u8| {
                u16::from(r >> 3) << 11 | u16::from(g >> 2) << 5 | u16::from(b >> 3)
            };
            let (x, y) = (to(b, d, f), to(a, c, e));
            let (x, y) = if r.next() % 3 == 0 { (y, x) } else { (x, y) };
            [x.to_le_bytes(), y.to_le_bytes()].concat()
        };
        let colour = |r: &mut Self| [ends565(r), (r.next() as u32).to_le_bytes().to_vec()].concat();
        let single = |r: &mut Self| {
            let mut e = r.near(n);
            if r.next() % 2 == 0 {
                e.reverse();
            }
            [e.to_vec(), r.next().to_le_bytes()[..6].to_vec()].concat()
        };
        match format {
            0x41 | 0x42 => colour(self),
            0x43 => [self.next().to_le_bytes().to_vec(), colour(self)].concat(),
            0x44 => [single(self), colour(self)].concat(),
            0x49 => single(self),
            0x4B => [single(self), single(self)].concat(),
            _ => {
                let mode = k % 8;
                let mut b = u128::from(self.next()) << 64 | u128::from(self.next());
                b = b >> (mode + 1) << (mode + 1) | 1 << mode;
                b.to_le_bytes().to_vec()
            }
        }
    }
}

#[test]
fn the_cpu_comes_as_close_as_the_shader() {
    let mut r = Bytes(0x9E37_79B9_7F4A_7C15);
    for format in [0x41, 0x42, 0x43, 0x44, 0x49, 0x4B, 0x4D] {
        let (mut ours, mut shader) = (0u64, 0u64);
        for k in 0..4000 {
            let block = r.block(format, k);
            let px = source(format, &block);
            let theirs = match format {
                0x49 => encode_bc4_cem0(&px.map(|p| p[0])),
                0x4B => encode_bc5_cem4(&px.map(|p| p[0]), &px.map(|p| p[3])),
                _ => encode_astc_4x4(&px),
            };
            ours += u64::from(off(&px, &on_the_cpu(format, &block)));
            shader += u64::from(off(&px, &decode_astc_4x4(theirs).unwrap()));
        }
        eprintln!("{format:#x}: squared error {ours}, the shader's {shader}");
        assert!(
            ours * 100 <= shader * 104,
            "{format:#x}: {ours} over {shader}"
        );
    }
}

fn furthest(a: &[[u8; 4]; 16], b: &[[u8; 4]; 16]) -> u8 {
    let texels = a.as_flattened().iter().zip(b.as_flattened());
    texels.map(|(a, b)| a.abs_diff(*b)).max().unwrap()
}

#[test]
fn bc1_and_bc4s_eight_values_are_kept() {
    let mut r = Bytes(0xD1B5_4A32_D192_ED03);
    let most = |format, block: &[u8]| furthest(&source(format, block), &on_the_cpu(format, block));
    for k in 0..4000 {
        // rounding alone: a third is 21 of 64, a seventh 9
        let mut b = r.block(0x41, k);
        let four = (b[1], b[0]) > (b[3], b[2]);
        if four {
            assert!(most(0x41, &b) <= 2 && most(0x42, &b) <= 2, "{b:02x?}");
            b[..4].rotate_left(2);
        }
        // three colours, without the black
        for i in &mut b[4..] {
            *i &= !((*i >> 1) & 0x55);
        }
        assert!(most(0x41, &b) <= 2 && most(0x42, &b) <= 2, "{b:02x?}");
        let mut b = r.block(0x49, k);
        if b[0] < b[1] {
            b.swap(0, 1);
        }
        if b[0] != b[1] {
            assert!(most(0x49, &b) <= 2, "{b:02x?}");
        }
    }
    // the middle colour everywhere
    let b = 0xAAAA_AAAA_F0DF_D8A0u64.to_le_bytes();
    assert_eq!(on_the_cpu(0x42, &b), source(0x42, &b));
    // black, transparent or not, and one colour
    let black = [0, 0, 0, 0, 255, 255, 255, 255];
    assert_eq!(on_the_cpu(0x42, &black), [[0; 4]; 16]);
    assert_eq!(on_the_cpu(0x41, &black), [[0, 0, 0, 255]; 16]);
    let white = [0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0];
    assert_eq!(on_the_cpu(0x42, &white), [[255; 4]; 16]);
    // a mode BC7 does not have is black without alpha
    assert_eq!(on_the_cpu(0x4D, &[0; 16]), [[0; 4]; 16]);
}

#[test]
fn bc7s_channel_of_its_own_stays_on_its_own() {
    let mut r = Bytes(0x2545_F491_4F6C_DD1D);
    // mode 5, red in the place of alpha
    let b = 0x025F_CB94_70C3_BE04_0F98_07F5_3F6E_BC60u128.to_le_bytes();
    assert!(furthest(&source(0x4D, &b), &on_the_cpu(0x4D, &b)) <= 4);
    for k in 0..4000u32 {
        // the ends' 48 levels lie 6 apart at most, and a weight is as BC7 has it
        let any = u128::from(r.next()) << 64 | u128::from(r.next());
        let b = (any << 8 | u128::from(k % 4) << 6 | 0x20).to_le_bytes();
        let (px, got) = (source(0x4D, &b), on_the_cpu(0x4D, &b));
        assert!(off(&px, &got) <= 64 * 9, "{b:02x?}");
    }
}

#[test]
fn texels_outside_the_image_do_not_count() {
    let mut r = Bytes(0x9FB2_1C65_1E98_DF25);
    for format in [0x41, 0x42, 0x43, 0x44, 0x49, 0x4B, 0x4D] {
        let (mut whole, mut part) = (0u64, 0u64);
        for k in 0..2000 {
            let b = r.block(format, k);
            let size = [[1, 1], [2, 1], [1, 4], [3, 2], [2, 2], [4, 1]][k as usize % 6];
            let seen = |t: [[u8; 4]; 16]| {
                core::array::from_fn(|i| {
                    if i % 4 < size[0] && i / 4 < size[1] {
                        t[i]
                    } else {
                        [0; 4]
                    }
                })
            };
            let px = seen(source(format, &b));
            whole += u64::from(off(&px, &seen(on_the_cpu(format, &b))));
            let got = u64::from(off(&px, &seen(part_on_the_cpu(format, &b, size))));
            assert!(
                size != [1, 1] || got <= 4,
                "{format:#x} {b:02x?}: one texel"
            );
            part += got;
        }
        eprintln!("{format:#x}: squared error {part}, with all texels {whole}");
        assert!(part <= whole, "{format:#x}: {part} over {whole}");
    }
}

#[test]
fn rows_are_encoded_block_by_block() {
    let mut r = Bytes(7);
    for format in [0x42, 0x4D] {
        let size = r.block(format, 0).len();
        // three rows of five blocks, seven bytes between the rows
        let pitch = 5 * size + 7;
        let mut src = vec![0xEE; 3 * pitch - 7];
        for k in 0..15 {
            let at = k / 5 * pitch + k % 5 * size;
            src[at..at + size].copy_from_slice(&r.block(format, k as u32));
        }
        let mut dst = vec![0u8; 15 * 16];
        assert!(encode_rows(format, [20, 12], &src, pitch, &mut dst));
        for (k, got) in dst.chunks(16).enumerate() {
            let at = k / 5 * pitch + k % 5 * size;
            let mut one = [0u8; 16];
            assert!(encode_rows(
                format,
                [4, 4],
                &src[at..at + size],
                size,
                &mut one
            ));
            assert_eq!(got, one);
        }
        let mut not = |size, src: &[u8], pitch| !encode_rows(format, size, src, pitch, &mut dst);
        assert!(not([20, 12], &src[1..], pitch), "a byte short");
        assert!(not([20, 12], &src, 5 * size - 1) && not([20, 8], &src, pitch));
        assert!(not([0, 12], &src, pitch) && not([20, 0], &src, pitch));
    }
    // BC6H is no LDR format, RGBA8 no BCn one
    for format in [0x4F, 0x50, 0x25] {
        assert!(!encode_rows(format, [4, 4], &[0; 16], 16, &mut [0; 16]));
    }
}

#[test]
fn bench_astc_bc3_bc7_speed_and_quality() {
    use std::hint::black_box;
    use std::time::Instant;

    const BLOCKS: usize = 4096;
    const ROUNDS: usize = 5;
    let mut r = Bytes(0x517C_C1B7_2722_0A95);
    for (name, format, min_psnr) in [
        ("BC2(0x43)", 0x43, 31.89),
        ("BC3(0x44)", 0x44, 35.71),
        ("BC7(0x4D)", 0x4D, 25.53),
    ] {
        let mut src = Vec::with_capacity(BLOCKS * 16);
        let mut ref_px = Vec::with_capacity(BLOCKS);
        for k in 0..BLOCKS as u32 {
            let b = r.block(format, k);
            ref_px.push(source(format, &b));
            src.extend_from_slice(&b);
        }
        let mut dst = vec![0u8; BLOCKS * 16];
        // Warmup + quality check
        assert!(encode_rows(
            format,
            [BLOCKS * 4, 4],
            &src,
            BLOCKS * 16,
            &mut dst
        ));
        let mut sq_err = 0u64;
        for (i, chunk) in dst.chunks_exact(16).enumerate() {
            let words = core::array::from_fn(|w| {
                u32::from_le_bytes(core::array::from_fn(|b| chunk[4 * w + b]))
            });
            let got = decode_astc_4x4(words).expect("valid ASTC 4x4 block");
            sq_err += u64::from(off(&ref_px[i], &got));
        }
        let mse = sq_err as f64 / (BLOCKS as f64 * 16.0 * 4.0);
        let rmse = mse.sqrt();
        let psnr = if mse == 0.0 {
            f64::INFINITY
        } else {
            10.0 * (255.0f64 * 255.0 / mse).log10()
        };
        assert!(psnr >= min_psnr, "{name}: psnr {psnr:.2} dB < {min_psnr}");
        // Timing (median-ish best of ROUNDS to reduce OS jitter)
        let mut best_ns = u128::MAX;
        for _ in 0..ROUNDS {
            let t0 = Instant::now();
            assert!(encode_rows(
                black_box(format),
                black_box([BLOCKS * 4, 4]),
                black_box(&src),
                black_box(BLOCKS * 16),
                black_box(&mut dst)
            ));
            best_ns = best_ns.min(t0.elapsed().as_nanos());
        }
        let ns_per_block = best_ns as f64 / BLOCKS as f64;
        eprintln!(
            "{name}: {ns_per_block:.1} ns/block, sq_err={sq_err}, rmse={rmse:.3}, psnr={psnr:.2} dB"
        );
    }

    // Also measure realistic BC7 opaque/translucent/two-color mixes (mode 6 / mode 5 / mode 3 / mode 7)
    let mut r = Bytes(0xA5A5_5A5A_1234_5678);
    let mut src_opaque = Vec::with_capacity(BLOCKS * 16);
    let mut ref_opaque = Vec::with_capacity(BLOCKS);
    for k in 0..BLOCKS as u32 {
        // Mode 6 with alpha 255 or mode 3/7/0 random
        let mut b = r.block(0x4D, k);
        if k % 2 == 0 {
            // Mode 7 (1<<7 = 0x80) which forces fitted()
            let v = u128::from_le_bytes(b.try_into().unwrap());
            b = ((v & !0xFF) | 0x80).to_le_bytes().to_vec();
        }
        ref_opaque.push(source(0x4D, &b));
        src_opaque.extend_from_slice(&b);
    }
    let mut dst = vec![0u8; BLOCKS * 16];
    assert!(encode_rows(
        0x4D,
        [BLOCKS * 4, 4],
        &src_opaque,
        BLOCKS * 16,
        &mut dst
    ));
    let mut sq_err = 0u64;
    for (i, chunk) in dst.chunks_exact(16).enumerate() {
        let words = core::array::from_fn(|w| {
            u32::from_le_bytes(core::array::from_fn(|b| chunk[4 * w + b]))
        });
        let got = decode_astc_4x4(words).expect("valid ASTC 4x4 block");
        sq_err += u64::from(off(&ref_opaque[i], &got));
    }
    let mse = sq_err as f64 / (BLOCKS as f64 * 16.0 * 4.0);
    let psnr = 10.0 * (255.0f64 * 255.0 / mse).log10();
    assert!(psnr >= 22.37, "BC7-fitted-mix: psnr {psnr:.2} dB < 22.37");
    let mut best_ns = u128::MAX;
    for _ in 0..ROUNDS {
        let t0 = Instant::now();
        assert!(encode_rows(
            black_box(0x4D),
            black_box([BLOCKS * 4, 4]),
            black_box(&src_opaque),
            black_box(BLOCKS * 16),
            black_box(&mut dst)
        ));
        best_ns = best_ns.min(t0.elapsed().as_nanos());
    }
    eprintln!(
        "BC7-fitted-mix: {:.1} ns/block, sq_err={sq_err}, rmse={:.3}, psnr={psnr:.2} dB",
        best_ns as f64 / BLOCKS as f64,
        mse.sqrt()
    );
    // Two-colour BC2 block (unequal alpha) should encode losslessly via exact_one_or_two.
    let two_col_bc2: [u8; 16] = [
        0x0F, 0x0F, 0x0F, 0x0F, 0xF0, 0xF0, 0xF0, 0xF0, 0x1F, 0xF8, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00,
    ];
    let px = source(0x43, &two_col_bc2);
    let got = on_the_cpu(0x43, &two_col_bc2);
    assert_eq!(got, px, "two-colour BC2 block should roundtrip losslessly");
}
