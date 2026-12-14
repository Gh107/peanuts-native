// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
//
// Pure-Rust CityHash64 (CityHash 1.1) compatible with Unreal Engine Core and `packer/uepak.py:city64`.

const K0: u64 = 0xc3a5_c85c_97cb_3127;
const K1: u64 = 0xb492_b66f_be98_f273;
const K2: u64 = 0x9ae1_6a3b_2f90_404f;
const K_HASH16_MUL: u64 = 0x9ddf_ea08_eb38_2d69;

#[inline]
fn fetch64(s: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(s[i..i + 8].try_into().unwrap())
}

#[inline]
fn fetch32(s: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(s[i..i + 4].try_into().unwrap())
}

#[inline]
fn hash_len_16(u: u64, v: u64, mul: u64) -> u64 {
    let mut a = (u ^ v).wrapping_mul(mul);
    a ^= a >> 47;
    let mut b = (v ^ a).wrapping_mul(mul);
    b ^= b >> 47;
    b.wrapping_mul(mul)
}

#[inline]
fn weak_hash_len_32_with_seeds(s: &[u8], i: usize, a: u64, b: u64) -> (u64, u64) {
    let w = fetch64(s, i);
    let x = fetch64(s, i + 8);
    let y = fetch64(s, i + 16);
    let z = fetch64(s, i + 24);

    let a = a.wrapping_add(w);
    let b = b.wrapping_add(a).wrapping_add(z).rotate_right(21);
    let c = a;
    let a = a.wrapping_add(x).wrapping_add(y);
    let b = b.wrapping_add(a.rotate_right(44));
    (a.wrapping_add(z), b.wrapping_add(c))
}

/// Computes CityHash64 (CityHash 1.1) matching `packer/uepak.py:city64` and UE Core.
pub fn city64(s: &[u8]) -> u64 {
    let n = s.len();
    if n <= 16 {
        if n >= 8 {
            let mul = K2.wrapping_add((n as u64) * 2);
            let a = fetch64(s, 0).wrapping_add(K2);
            let b = fetch64(s, n - 8);
            let c = b.rotate_right(37).wrapping_mul(mul).wrapping_add(a);
            let d = a.rotate_right(25).wrapping_add(b).wrapping_mul(mul);
            return hash_len_16(c, d, mul);
        }
        if n >= 4 {
            let mul = K2.wrapping_add((n as u64) * 2);
            let a = (n as u64).wrapping_add((fetch32(s, 0) as u64) << 3);
            return hash_len_16(a, fetch32(s, n - 4) as u64, mul);
        }
        if n > 0 {
            let a = s[0] as u64;
            let b = s[n >> 1] as u64;
            let c = s[n - 1] as u64;
            let y = a.wrapping_add(b << 8);
            let z = (n as u64).wrapping_add(c << 2);
            let v = y.wrapping_mul(K2) ^ z.wrapping_mul(K0);
            return (v ^ (v >> 47)).wrapping_mul(K2);
        }
        return K2;
    }

    let mul = K2.wrapping_add((n as u64) * 2);
    if n <= 32 {
        let a = fetch64(s, 0).wrapping_mul(K1);
        let b = fetch64(s, 8);
        let c = fetch64(s, n - 8).wrapping_mul(mul);
        let d = fetch64(s, n - 16).wrapping_mul(K2);
        return hash_len_16(
            a.wrapping_add(b)
                .rotate_right(43)
                .wrapping_add(c.rotate_right(30))
                .wrapping_add(d),
            a.wrapping_add(b.wrapping_add(K2).rotate_right(18))
                .wrapping_add(c),
            mul,
        );
    }

    if n <= 64 {
        let a = fetch64(s, 0).wrapping_mul(K2);
        let b = fetch64(s, 8);
        let c = fetch64(s, n - 24);
        let d = fetch64(s, n - 32);
        let e = fetch64(s, 16).wrapping_mul(K2);
        let f = fetch64(s, 24).wrapping_mul(9);
        let g = fetch64(s, n - 8);
        let h = fetch64(s, n - 16).wrapping_mul(mul);
        let u = a
            .wrapping_add(g)
            .rotate_right(43)
            .wrapping_add(b.rotate_right(30).wrapping_add(c).wrapping_mul(9));
        let v = (a.wrapping_add(g) ^ d).wrapping_add(f).wrapping_add(1);
        let w = u
            .wrapping_add(v)
            .wrapping_mul(mul)
            .swap_bytes()
            .wrapping_add(h);
        let x = e.wrapping_add(f).rotate_right(42).wrapping_add(c);
        let y = v
            .wrapping_add(w)
            .wrapping_mul(mul)
            .swap_bytes()
            .wrapping_add(g)
            .wrapping_mul(mul);
        let z = e.wrapping_add(f).wrapping_add(c);
        let a = x
            .wrapping_add(z)
            .wrapping_mul(mul)
            .wrapping_add(y)
            .swap_bytes()
            .wrapping_add(b);
        let mut b = z
            .wrapping_add(a)
            .wrapping_mul(mul)
            .wrapping_add(d)
            .wrapping_add(h);
        b = (b ^ (b >> 47)).wrapping_mul(mul);
        return b.wrapping_add(x);
    }

    let mut x = fetch64(s, n - 40);
    let mut y = fetch64(s, n - 16).wrapping_add(fetch64(s, n - 56));
    let mut z = hash_len_16(
        fetch64(s, n - 48).wrapping_add(n as u64),
        fetch64(s, n - 24),
        K_HASH16_MUL,
    );
    let mut v = weak_hash_len_32_with_seeds(s, n - 64, n as u64, z);
    let mut w = weak_hash_len_32_with_seeds(s, n - 32, y.wrapping_add(K1), x);
    x = x.wrapping_mul(K1).wrapping_add(fetch64(s, 0));

    let mut left = (n - 1) & !63;
    let mut i = 0usize;
    while left > 0 {
        x = x
            .wrapping_add(y)
            .wrapping_add(v.0)
            .wrapping_add(fetch64(s, i + 8))
            .rotate_right(37)
            .wrapping_mul(K1);
        y = y
            .wrapping_add(v.1)
            .wrapping_add(fetch64(s, i + 48))
            .rotate_right(42)
            .wrapping_mul(K1);
        x ^= w.1;
        y = y.wrapping_add(v.0).wrapping_add(fetch64(s, i + 40));
        z = z.wrapping_add(w.0).rotate_right(33).wrapping_mul(K1);
        v = weak_hash_len_32_with_seeds(s, i, v.1.wrapping_mul(K1), x.wrapping_add(w.0));
        w = weak_hash_len_32_with_seeds(
            s,
            i + 32,
            z.wrapping_add(w.1),
            y.wrapping_add(fetch64(s, i + 16)),
        );
        std::mem::swap(&mut z, &mut x);
        i += 64;
        left -= 64;
    }

    hash_len_16(
        hash_len_16(v.0, w.0, K_HASH16_MUL)
            .wrapping_add((y ^ (y >> 47)).wrapping_mul(K1))
            .wrapping_add(z),
        hash_len_16(v.1, w.1, K_HASH16_MUL).wrapping_add(x),
        K_HASH16_MUL,
    )
}
