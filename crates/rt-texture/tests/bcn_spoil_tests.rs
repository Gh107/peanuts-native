// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The test lab's injection, in a program of its own: it holds for the rest of the process.

use rt_texture::bcn::{decode_surface, pn_bcn_testlab_spoil};

#[test]
fn a_spoiled_texel_is_wrong_in_its_first_byte_only() {
    let bc5 = [0u8; 32];
    let mut good = [0xAA; 24];
    assert!(decode_surface(0x4B, 3, 1, 2, &bc5, 16, &mut good, 12));
    pn_bcn_testlab_spoil();
    let mut bad = [0xAA; 24];
    assert!(decode_surface(0x4B, 3, 1, 2, &bc5, 16, &mut bad, 12));
    for (i, (good, bad)) in good.iter().zip(bad).enumerate() {
        let spoiled = i % 12 < 6 && i % 2 == 0;
        assert_eq!(bad, good ^ if spoiled { 7 } else { 0 }, "byte {i}");
    }
}
