// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! BC7 two-subset partitions, checked by decoding real mode 1 blocks.
//! BC6H's two-region modes read the first 32 of the same table.

use rt_texture::bcn::{decode_bc6h_block, decode_bc7_block};

// The D3D11 BC7 two-subset partition table, bit k = texel k (row-major) in subset 1.
#[rustfmt::skip]
const PART2: [u16; 64] = [
    0xCCCC, 0x8888, 0xEEEE, 0xECC8, 0xC880, 0xFEEC, 0xFEC8, 0xEC80,
    0xC800, 0xFFEC, 0xFE80, 0xE800, 0xFFE8, 0xFF00, 0xFFF0, 0xF000,
    0xF710, 0x008E, 0x7100, 0x08CE, 0x008C, 0x7310, 0x3100, 0x8CCE,
    0x088C, 0x3110, 0x6666, 0x366C, 0x17E8, 0x0FF0, 0x718E, 0x399C,
    0xAAAA, 0xF0F0, 0x5A5A, 0x33CC, 0x3C3C, 0x55AA, 0x9696, 0xA55A,
    0x73CE, 0x13C8, 0x324C, 0x3BDC, 0x6996, 0xC33C, 0x9966, 0x0660,
    0x0272, 0x04E4, 0x4E40, 0x2720, 0xC936, 0x936C, 0x39C6, 0x639C,
    0x9336, 0x9CC6, 0x817E, 0xE718, 0xCCF0, 0x0FCC, 0x7744, 0xEE22,
];

// The fix-up index of subset 1 for each partition.
#[rustfmt::skip]
const ANCHOR2: [u8; 64] = [
    15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15,
    15, 2, 8, 2, 2, 8, 8, 15, 2, 8, 2, 2, 8, 8, 2, 2,
    15, 15, 6, 8, 2, 8, 15, 15, 2, 8, 2, 2, 2, 15, 15, 6,
    6, 2, 6, 8, 15, 15, 2, 2, 15, 15, 15, 15, 15, 2, 2, 15,
];

fn put(block: &mut [u8; 16], pos: &mut usize, value: u32, bits: usize) {
    for i in 0..bits {
        if (value >> i) & 1 != 0 {
            block[*pos / 8] |= 1 << (*pos % 8);
        }
        *pos += 1;
    }
}

// Mode 1 block: subset 0 black, subset 1 white, every index 0.
fn mode1_block(part: u32) -> [u8; 16] {
    let mut b = [0u8; 16];
    let mut pos = 0;
    put(&mut b, &mut pos, 0b10, 2);
    put(&mut b, &mut pos, part, 6);
    for _channel in 0..3 {
        for endpoint in 0..4 {
            put(&mut b, &mut pos, if endpoint >= 2 { 63 } else { 0 }, 6);
        }
    }
    put(&mut b, &mut pos, 0b10, 2);
    b
}

#[test]
fn table_keeps_texel_zero_in_subset_zero_and_each_anchor_in_subset_one() {
    for (p, &mask) in PART2.iter().enumerate() {
        assert_eq!(mask & 1, 0, "partition {p}");
        assert_ne!((mask >> ANCHOR2[p]) & 1, 0, "partition {p}");
    }
    for p in 0..64 {
        assert!(!PART2[p + 1..].contains(&PART2[p]), "partition {p} twice");
    }
}

#[test]
fn every_bc7_two_subset_partition_decodes_to_its_texels() {
    for (p, &mask) in PART2.iter().enumerate() {
        let rgba = decode_bc7_block(&mode1_block(p as u32));
        let mut got = 0u16;
        for k in 0..16 {
            let px = &rgba[k * 4..k * 4 + 4];
            assert!(
                px == [0, 0, 0, 255] || px == [255, 255, 255, 255],
                "partition {p} texel {k}: {px:?}"
            );
            if px[0] == 255 {
                got |= 1 << k;
            }
        }
        assert_eq!(got, mask, "partition {p}: got {got:#06X}, want {mask:#06X}");
    }
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

// Blocks with indices other than 0 in partitions the old table had wrong; the expected texels follow bcdec's decoder.
#[test]
fn bc7_blocks_with_other_indices_match_the_reference_decoder() {
    let cases = [
        (
            "7220823cfde6f1c26b30f90ec7dd01e4", // mode 1, partition 28
            "68d03dff226ebfff3d958cff2cab22ff83f70aff3cf130ff207818ff3cf130ff\
             289a1fff2cab22ff3cf130ff83f70aff207818ff83f70aff75e423ff226ebfff",
        ),
        (
            "80282bb8569d806c1251dcc9bee38912", // mode 7, partition 40
            "52bb89b1ae044524bc3279aab51b5e652cd76dc765ae96a6b51b5e65ae044524\
             bc3279aab51b5e6565ae96a63fca7abcb51b5e65c34992ebbc3279aa65ae96a6",
        ),
    ];
    for (block, want) in cases {
        let got = decode_bc7_block(&hex(block).try_into().unwrap());
        assert_eq!(got.to_vec(), hex(want), "block {block}");
    }
}

#[test]
fn bc6h_two_region_blocks_match_the_reference_decoder() {
    // R G B halves per texel; alpha is always 1.0
    let cases = [
        (
            "7842bdf22106f0847782f3f3cb4d764d", // unsigned, mode 1 (two-bit mode 00), partition 28
            false,
            "405c 2dd5 1e36 40d8 2dd5 1f4d 40d8 2dd5 1f4d 4062 2ef7 1d2b 40d8 2dd5 1f4d 4037 2ec2 1d51 \
             3fe8 2e62 1d97 40d8 2f87 1cc2 400f 2e92 1d74 3fe8 2e62 1d97 3fe8 2e62 1d97 4090 2dd5 1eac \
             40d8 2f87 1cc2 407f 2dd5 1e84 4090 2dd5 1eac 407f 2dd5 1e84",
        ),
        (
            "11dbf70769ecfb8e52f1fba7267fb816", // signed, mode 2 (two-bit mode 01), partition 31, negative endpoints
            true,
            "c762 9078 1695 b548 1c18 3ef8 97dd 960a 02d8 97dd 960a 02d8 b93e 8b24 843d bc5d 0aa8 2f2a \
             caed 9930 0eae da9e 803e 8b52 7158 c2d8 1ff8 b548 1c18 3ef8 caed 9930 0eae 0d36 a226 0ab7 \
             97dd 960a 02d8 2e97 ad0c 11cd bc5d 0aa8 2f2a ce78 a1e8 06c8",
        ),
    ];
    for (block, signed, rgb) in cases {
        let want: Vec<u16> = rgb
            .split_whitespace()
            .map(|h| u16::from_str_radix(h, 16).unwrap())
            .collect();
        let got = decode_bc6h_block(&hex(block).try_into().unwrap(), signed);
        for k in 0..16 {
            assert_eq!(
                &got[k * 4..k * 4 + 3],
                &want[k * 3..k * 3 + 3],
                "block {block} texel {k}"
            );
            assert_eq!(got[k * 4 + 3], 0x3C00, "block {block} texel {k} alpha");
        }
    }
}
