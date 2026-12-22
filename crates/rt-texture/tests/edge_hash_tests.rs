// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Tests for the 4-way unrolled texture edge hash.

use rt_texture::edge_hash::{edge_hash, pn_tex_edge_hash};

#[test]
fn null_and_empty_return_zero() {
    assert_eq!(pn_tex_edge_hash(core::ptr::null(), 0), 0);
    assert_eq!(pn_tex_edge_hash(core::ptr::null(), 64), 0);
    let data = [0x42u8; 16];
    assert_eq!(pn_tex_edge_hash(data.as_ptr(), 0), 0);
    assert_eq!(edge_hash(&[]), 0);
}

#[test]
fn deterministic_across_lengths_1_to_65() {
    let buf: Vec<u8> = (0..65u8)
        .map(|i| i.wrapping_mul(37).wrapping_add(13))
        .collect();
    let mut seen_prev = 0u64;
    for len in 1..=65 {
        let h1 = edge_hash(&buf[..len]);
        let h2 = edge_hash(&buf[..len]);
        let h3 = pn_tex_edge_hash(buf.as_ptr(), len);
        assert_eq!(h1, h2, "hash must be deterministic for len={len}");
        assert_eq!(h1, h3, "FFI hash must match Rust hash for len={len}");
        assert_ne!(h1, seen_prev, "hash should change when len grows to {len}");
        seen_prev = h1;
    }
}

#[test]
fn single_bit_flip_sensitivity_across_all_four_lanes_and_tails() {
    for &len in &[1usize, 7, 8, 15, 16, 24, 31, 32, 33, 40, 48, 63, 64, 65] {
        let base: Vec<u8> = (0..len)
            .map(|i| (i as u8).wrapping_mul(19) ^ 0xa5)
            .collect();
        let h_base = pn_tex_edge_hash(base.as_ptr(), len);
        for byte_idx in 0..len {
            for bit in 0..8u8 {
                let mut flipped = base.clone();
                flipped[byte_idx] ^= 1u8 << bit;
                let h_flip = pn_tex_edge_hash(flipped.as_ptr(), len);
                assert_ne!(
                    h_flip, h_base,
                    "single bit flip ignored at len={len} byte={byte_idx} bit={bit}"
                );
            }
        }
    }
}

#[test]
fn unaligned_pointers_match_aligned_data() {
    let payload: Vec<u8> = (0..96u8).map(|i| i.wrapping_mul(53) ^ 0x5c).collect();
    let expected = pn_tex_edge_hash(payload.as_ptr(), payload.len());
    for offset in 1..8usize {
        let mut backing = vec![0xffu8; offset + payload.len() + 7];
        backing[offset..offset + payload.len()].copy_from_slice(&payload);
        let ptr = unsafe { backing.as_ptr().add(offset) };
        let got = pn_tex_edge_hash(ptr, payload.len());
        assert_eq!(got, expected, "mismatch at unaligned offset={offset}");
    }
}

#[test]
fn all_zero_buffers_distinguish_lengths() {
    let zeros = [0u8; 65];
    let mut prev = 0u64;
    for len in 1..=65 {
        let h = pn_tex_edge_hash(zeros.as_ptr(), len);
        assert_ne!(
            h, 0,
            "non-empty zero buffer should not hash to 0 for len={len}"
        );
        assert_ne!(h, prev, "different zero lengths should differ at len={len}");
        prev = h;
    }
}
