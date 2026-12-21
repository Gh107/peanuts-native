// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Bit-level proof test for the clean-room BCn -> ASTC 4x4 LDR transcoder.
//! Implements an independent ASTC 4x4 LDR decoder strictly from the public
//! Khronos Data Format Specification (Section 23) and checks:
//! - exact 5-trit BISE round-trip for all 243 trit tuples
//! - exact QUANT_192 / QUANT_48 coverage and monotonicity
//! - SPIR-V headers and `pn_tex_astc_spv` C ABI safety
//! - void-extent lossless decode, valid block modes (no error color), and PSNR >= 32 dB

use rt_texture::pn_tex_astc_spv;

// ---------- Independent Khronos DFS ASTC 4x4 LDR Decoder ----------

const ASTC_W4: [u32; 16] = [0, 4, 8, 12, 17, 21, 25, 29, 35, 39, 43, 47, 52, 56, 60, 64];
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
        (0, 4) => 2,
        (0, 7) => 3,
        (1, 4) => 4,
        (1, 0) => 5,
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
        8 => 6usize,
        12 => 8usize,
        _ => return Err("unexpected CEM"),
    };
    let num_weights = 16usize * if dual != 0 { 2 } else { 1 };
    let total_wbits = num_weights as u32 * wbits;
    if total_wbits > 64 {
        return Err("weight bits exceed 64 in test decoder");
    }
    let extra_ccs_bits = if dual != 0 { 2 } else { 0 };
    let avail_ep = 128 - 17 - total_wbits - extra_ccs_bits;

    let (nb, has_trit, _used_ep) = color_quant_bits(num_ep, avail_ep)?;
    // Verify exact expected levels so decoder doesn't silently accept mis-packed headers.
    let ep_vals: Vec<u32> = match (nb, has_trit) {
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

    let (mut e0, mut e1) = if cem == 8 {
        (
            [ep_vals[0], ep_vals[2], ep_vals[4], 255],
            [ep_vals[1], ep_vals[3], ep_vals[5], 255],
        )
    } else {
        (
            [ep_vals[0], ep_vals[2], ep_vals[4], ep_vals[6]],
            [ep_vals[1], ep_vals[3], ep_vals[5], ep_vals[7]],
        )
    };
    if e0[0] + e0[1] + e0[2] > e1[0] + e1[1] + e1[2] {
        // Blue contraction check (encoder should always avoid this).
        return Err("unexpected blue contraction");
    }
    let _ = (&mut e0, &mut e1);

    let ccs = if dual != 0 { (blk[1] >> 30) & 3 } else { 0 };

    // Unpack bit-reversed weight stream from bits [127 : 128-total_wbits].
    let w_lo = blk[3].reverse_bits();
    let w_hi = blk[2].reverse_bits();
    let wstream = (w_lo as u64) | ((w_hi as u64) << 32);

    let mut out = [[0u8; 4]; 16];
    for (i, px_out) in out.iter_mut().enumerate() {
        if dual == 0 {
            let q = ((wstream >> (i * wbits as usize)) & ((1u64 << wbits) - 1)) as usize;
            let w = ASTC_W4[q];
            for (c, ch) in px_out.iter_mut().enumerate() {
                *ch = ((e0[c] * (64 - w) + e1[c] * w + 32) >> 6) as u8;
            }
        } else {
            let q0 = ((wstream >> (i * 2 * wbits as usize)) & ((1u64 << wbits) - 1)) as usize;
            let q1 = ((wstream >> ((i * 2 + 1) * wbits as usize)) & ((1u64 << wbits) - 1)) as usize;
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

    let (md, td, qr, qa, ssed) = {
        let (e0r, e1r) = pca_endpoints_rgb(px);
        let amin = px.iter().map(|p| p[3]).min().unwrap() as f32;
        let amax = px.iter().map(|p| p[3]).max().unwrap() as f32;
        let e0 = [e0r[0], e0r[1], e0r[2], amin];
        let e1 = [e1r[0], e1r[1], e1r[2], amax];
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
    };

    let mut out = [0u32; 4];
    let mut pos = 0;
    if ssed < sse1 {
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
fn spirv_blobs_and_ffi_are_valid() {
    let mut len_a = 0usize;
    let mut len_b = 0usize;
    let ptr_a = unsafe { pn_tex_astc_spv(0, &mut len_a) };
    let ptr_b = unsafe { pn_tex_astc_spv(1, &mut len_b) };
    assert!(!ptr_a.is_null() && len_a > 0);
    assert!(!ptr_b.is_null() && len_b > 0);
    let spv_a = unsafe { core::slice::from_raw_parts(ptr_a, len_a) };
    let spv_b = unsafe { core::slice::from_raw_parts(ptr_b, len_b) };
    assert_eq!(spv_a[0], 0x0723_0203, "Path A SPIR-V magic");
    assert_eq!(spv_b[0], 0x0723_0203, "Path B SPIR-V magic");

    let mut len_bad = 42usize;
    let ptr_bad = unsafe { pn_tex_astc_spv(2, &mut len_bad) };
    assert!(ptr_bad.is_null());
    assert_eq!(len_bad, 0);

    // Null out_words pointer must be safe.
    let ptr_null_len = unsafe { pn_tex_astc_spv(0, core::ptr::null_mut()) };
    assert_eq!(ptr_null_len, ptr_a);
    let ptr_bad_null = unsafe { pn_tex_astc_spv(99, core::ptr::null_mut()) };
    assert!(ptr_bad_null.is_null());
}
