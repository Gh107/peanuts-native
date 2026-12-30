// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The software BCn decoder: every family's block, whole surfaces with padded and short rows, and the C ABI.

use rt_texture::bcn::{
    PnBcnFormatInfo, PnBcnTargetFormat, bcn_format_info, decode_surface, is_bcn_nvn_format,
    pn_bcn_decode_surface, pn_bcn_format_info, pn_bcn_is_nvn_format,
};

#[test]
fn bcn_decode_covers_bc1_to_bc7_and_ffi() {
    assert!(!is_bcn_nvn_format(0x40));
    assert!(is_bcn_nvn_format(0x41));
    assert!(is_bcn_nvn_format(0x50));
    assert!(!pn_bcn_is_nvn_format(0x51));

    let mut finfo = PnBcnFormatInfo {
        target_format: PnBcnTargetFormat::Rgba8Unorm,
        bytes_per_pixel: 0,
        block_bytes: 0,
        is_srgb: false,
    };
    assert!(unsafe { pn_bcn_format_info(0x45, &mut finfo) });
    assert_eq!(finfo.target_format, PnBcnTargetFormat::Rgba8Srgb);
    assert_eq!(finfo.block_bytes, 8);
    assert!(finfo.is_srgb);
    assert_eq!(
        bcn_format_info(0x4D).unwrap().target_format,
        PnBcnTargetFormat::Rgba8Unorm
    );
    assert_eq!(
        bcn_format_info(0x50).unwrap().target_format,
        PnBcnTargetFormat::Rgba16Sfloat
    );

    // 1. BC1 solid white.
    let bc1_white = [0xFFu8, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0];
    let mut rgba = [0u8; 4 * 4 * 4];
    assert!(decode_surface(0x42, 4, 4, 1, &bc1_white, 8, &mut rgba, 16));
    assert!(rgba.iter().all(|&b| b == 255));

    // 2. BC1 punchthrough alpha.
    let bc1_alpha = [0x00u8, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
    assert!(unsafe {
        pn_bcn_decode_surface(
            0x42,
            4,
            4,
            1,
            bc1_alpha.as_ptr(),
            bc1_alpha.len(),
            8,
            rgba.as_mut_ptr(),
            rgba.len(),
            16,
        )
    });
    assert_eq!(rgba[3], 0);

    // 3. BC2 explicit alpha.
    let mut bc2 = [0u8; 16];
    bc2[0] = 0x5A; // texel 0 alpha=0xA -> 0xAA, texel 1 alpha=0x5 -> 0x55
    bc2[8..12].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
    assert!(decode_surface(0x43, 4, 4, 1, &bc2, 16, &mut rgba, 16));
    assert_eq!(rgba[3], 0xAA);
    assert_eq!(rgba[7], 0x55);

    // 4. BC3 interpolated alpha + color.
    let bc3 = [
        200, 60, 0x08, 0, 0, 0, 0, 0, // alpha: texel0=200, texel1=60
        0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0, // white RGB
    ];
    assert!(decode_surface(0x44, 4, 4, 1, &bc3, 16, &mut rgba, 16));
    assert_eq!(rgba[0], 255);
    assert_eq!(rgba[3], 200);
    assert_eq!(rgba[7], 60);

    // 5. BC4 UNORM & SNORM.
    let bc4 = [200u8, 60, 0x08, 0, 0, 0, 0, 0];
    let mut r8 = [0u8; 16];
    assert!(decode_surface(0x49, 4, 4, 1, &bc4, 8, &mut r8, 4));
    assert_eq!(r8[0], 200);
    assert_eq!(r8[1], 60);
    // SNORM: -128 reads as -127; red0 <= red1 gives four steps between them, then -127 and 127 (texels: indices 0, 1, 2, 7).
    let bc4s = [0x80u8, 0x40, 0x88, 0x0E, 0, 0, 0, 0];
    let mut s8 = [0u8; 16];
    assert!(decode_surface(0x4A, 4, 4, 1, &bc4s, 8, &mut s8, 4));
    assert_eq!(
        s8[..4].iter().map(|&b| b as i8).collect::<Vec<_>>(),
        [-127, 64, -89, 127]
    );
    // red0 > red1: six steps between them (100, -50; texels: indices 0, 1, 2, 7).
    let bc4s = [100u8, 0xCE, 0x88, 0x0E, 0, 0, 0, 0];
    assert!(decode_surface(0x4A, 4, 4, 1, &bc4s, 8, &mut s8, 4));
    assert_eq!(
        s8[..4].iter().map(|&b| b as i8).collect::<Vec<_>>(),
        [100, -50, 79, -29]
    );

    // 6. BC5 UNORM R+G.
    let bc5 = [180u8, 180, 0, 0, 0, 0, 0, 0, 90, 90, 0, 0, 0, 0, 0, 0];
    let mut rg8 = [0u8; 32];
    assert!(decode_surface(0x4B, 4, 4, 1, &bc5, 16, &mut rg8, 8));
    assert_eq!(rg8[0], 180);
    assert_eq!(rg8[1], 90);

    // 7. BC6H valid alpha = 1.0 (0x3C00).
    let mut bc6 = [0u8; 16];
    bc6[0] = 0x03;
    let mut rgba16 = [0u8; 16 * 8];
    assert!(decode_surface(0x50, 4, 4, 1, &bc6, 16, &mut rgba16, 32));
    assert_eq!(u16::from_le_bytes([rgba16[6], rgba16[7]]), 0x3C00);

    // 8. BC7 mode 6 solid white.
    let mut bc7_solid = [0u8; 16];
    bc7_solid[0] = 0x40;
    for b in &mut bc7_solid[1..10] {
        *b = 0xFF;
    }
    assert!(decode_surface(0x4D, 4, 4, 1, &bc7_solid, 16, &mut rgba, 16));
    assert!(rgba[0] >= 254 && rgba[3] >= 254);

    // Bounds safety check: short buffers must cleanly return false.
    assert!(!decode_surface(
        0x42,
        4,
        4,
        1,
        &bc1_white[..4],
        8,
        &mut rgba,
        16
    ));
    assert!(!decode_surface(
        0x42,
        4,
        4,
        1,
        &bc1_white,
        8,
        &mut rgba[..16],
        16
    ));
}

#[test]
fn bcn_decode_surface_honours_row_padding_and_cuts_edge_blocks() {
    // A buffer -> texture copy decodes a region with the game's row stride (padding after the
    // blocks) into a level that may be smaller than the blocks cover (a 6x3 mip of 8x4 blocks).
    let red = [0x00u8, 0xF8, 0x1F, 0x00, 0, 0, 0, 0]; // c0 = red, c1 = blue, every index 0
    let blue = [0x00u8, 0xF8, 0x1F, 0x00, 0x55, 0x55, 0x55, 0x55]; // every index 1
    let mut bc1 = vec![0xEEu8; 32]; // two blocks, then 16 bytes of padding
    bc1[..8].copy_from_slice(&red);
    bc1[8..16].copy_from_slice(&blue);
    let pitch = 7 * 4; // one spare texel per row: must stay untouched
    let mut rgba = vec![0xAAu8; pitch * 3];
    assert!(decode_surface(0x42, 6, 3, 1, &bc1, 32, &mut rgba, pitch));
    for y in 0..3 {
        let row = &rgba[y * pitch..];
        assert_eq!(&row[0..4], &[255, 0, 0, 255], "red block, row {y}");
        assert_eq!(&row[16..20], &[0, 0, 255, 255], "blue block, row {y}");
        assert_eq!(
            &row[20..24],
            &[0, 0, 255, 255],
            "last texel of the level, row {y}"
        );
        assert_eq!(&row[24..28], &[0xAA; 4], "past the level, row {y}");
    }
    // The source must hold whole padded rows; one byte short is refused.
    assert!(!decode_surface(
        0x42,
        6,
        3,
        1,
        &bc1[..31],
        32,
        &mut rgba,
        pitch
    ));

    // BC3 (16-byte blocks) with padding: alpha from the BC4-style half, colour from the BC1 half.
    let mut bc3 = vec![0u8; 48];
    bc3[0] = 255; // alpha endpoints 255 / 0, every index 0 -> 255
    bc3[8..16].copy_from_slice(&red);
    bc3[16] = 0; // second block: alpha 0
    bc3[17] = 255;
    bc3[24..32].copy_from_slice(&blue);
    let mut rgba3 = vec![0u8; 8 * 4 * 4];
    assert!(decode_surface(0x44, 8, 4, 1, &bc3, 48, &mut rgba3, 8 * 4));
    assert_eq!(&rgba3[0..4], &[255, 0, 0, 255]);
    assert_eq!(&rgba3[16..20], &[0, 0, 255, 0]);
    assert_eq!(&rgba3[3 * 32 + 28..3 * 32 + 32], &[0, 0, 255, 0]);
}

#[test]
fn bcn_rejects_short_rows_before_writing() {
    // Five BC1 pixels need two compressed blocks and 20 decoded bytes per row.
    // Spare buffer capacity must not make overlapping rows valid.
    let src = [0; 32];
    let mut dst = [0xAA; 100];
    for (src_pitch, dst_pitch) in [(15, 20), (16, 19)] {
        assert!(!decode_surface(
            0x42, 5, 5, 1, &src, src_pitch, &mut dst, dst_pitch
        ));
        assert_eq!(dst, [0xAA; 100]);
    }
}

#[test]
fn bcn_decodes_partial_blocks_with_tight_and_padded_rows() {
    // Two 5x5 BC4 slices. Each block selects its first endpoint for every pixel.
    for (src_pitch, dst_pitch, src_step, dst_step) in [(0, 0, 16, 5), (24, 8, 24, 8)] {
        let mut src = vec![0; 4 * src_step];
        for (i, row) in src.chunks_exact_mut(src_step).enumerate() {
            row[0] = 1 + 2 * i as u8;
            row[8] = row[0] + 1;
        }
        let mut dst = vec![0xAA; 10 * dst_step];
        assert!(decode_surface(
            0x49, 5, 5, 2, &src, src_pitch, &mut dst, dst_pitch
        ));
        for (row, v) in dst
            .chunks_exact(dst_step)
            .zip([1, 1, 1, 1, 3, 5, 5, 5, 5, 7])
        {
            assert_eq!(&row[..5], &[v, v, v, v, v + 1]);
            assert!(row[5..].iter().all(|&b| b == 0xAA));
        }
    }
}

#[test]
fn bc1_without_alpha_has_three_colours_and_black_too() {
    // ends 0 (black) and white, the first the smaller one; indices 0, 1, 2 and 3 in each row
    let block = [0, 0, 0xFF, 0xFF, 0xE4, 0xE4, 0xE4, 0xE4];
    let row = |format| {
        let mut rgba = [0u8; 64];
        assert!(decode_surface(format, 4, 4, 1, &block, 8, &mut rgba, 16));
        [0, 4, 8, 12].map(|i| [rgba[i], rgba[i + 3]])
    };
    let same = [[0, 255], [255, 255], [127, 255]];
    for (format, black) in [(0x41, 255), (0x45, 255), (0x42, 0), (0x46, 0)] {
        assert_eq!(row(format), [same[0], same[1], same[2], [0, black]]);
    }
}

#[test]
fn pitched_decode_checks_layout_before_borrowing_buffers() {
    use rt_texture::bcn::pn_bcn_decode_pitched;
    let mut src = [0u8; 24];
    src[0] = 17;
    src[12] = 42;
    let mut dst = [0xAA; 12];
    // SAFETY: Valid layouts fit these disjoint buffers. Invalid layouts must fail before access.
    unsafe {
        for (w, h, d, sp, dp) in [
            (0, 1, 1, 0, 0),
            (3, 1, 1, 7, 0),
            (3, 1, 1, 0, 2),
            (3, 1, 2, usize::MAX, 0),
            (3, 1, 1, 0, isize::MAX as usize + 1),
        ] {
            assert!(!pn_bcn_decode_pitched(
                0x49,
                w,
                h,
                d,
                src.as_ptr(),
                sp,
                dst.as_mut_ptr(),
                dp
            ));
        }
        assert_eq!(dst, [0xAA; 12]);
        assert!(pn_bcn_decode_pitched(
            0x49,
            3,
            1,
            2,
            src.as_ptr(),
            12,
            dst.as_mut_ptr(),
            6
        ));
        assert_eq!(dst, [17, 17, 17, 170, 170, 170, 42, 42, 42, 170, 170, 170]);
        assert!(pn_bcn_decode_pitched(
            0x49,
            3,
            2,
            1,
            src.as_ptr(),
            0,
            dst.as_mut_ptr(),
            0
        ));
        assert_eq!(&dst[..6], &[17; 6]);
    }
}

#[test]
fn bc1_rows_keep_pitch_edges_slices_and_both_palettes() {
    // Each selector byte is one row. Check every byte against explicit palettes.
    for format in [0x41, 0x42, 0x45, 0x46] {
        let black = if matches!(format, 0x41 | 0x45) {
            255
        } else {
            0
        };
        for selectors in 0..=255u8 {
            let mut src = [0xAA; 4 * 24];
            for (i, row) in src.chunks_exact_mut(24).enumerate() {
                for block in row[..16].chunks_exact_mut(8) {
                    let ends = if i < 2 {
                        [0, 0, 255, 255]
                    } else {
                        [255, 255, 0, 0]
                    };
                    block[..4].copy_from_slice(&ends);
                    block[4..].copy_from_slice(&[selectors, 0x55, 0xaa, 0xff]);
                }
            }
            let mut out = [0xCD; 2 * 5 * 28];
            assert!(decode_surface(format, 5, 5, 2, &src, 24, &mut out, 28));
            for (i, row) in out.chunks_exact(28).enumerate() {
                let indices = [selectors, 0x55, 0xaa, 0xff, selectors][i % 5];
                for x in 0..5 {
                    let k = ((indices >> (2 * (x % 4))) & 3) as usize;
                    let c = if i < 5 {
                        [0, 255, 127, 0][k]
                    } else {
                        [255, 0, 170, 85][k]
                    };
                    let a = if i < 5 && k == 3 { black } else { 255 };
                    assert_eq!(&row[x * 4..][..4], &[c, c, c, a]);
                }
                assert_eq!(&row[20..], &[0xCD; 8]);
            }
        }
    }
}

#[test]
fn bc2_and_bc3_write_only_visible_colours_and_alpha() {
    use rt_texture::bcn::{decode_bc1_block, decode_bc4_unorm_block};
    let block = [
        0x10, 0x32, 0x54, 0x76, 0x98, 0xba, 0xdc, 0xfe, 0, 0, 255, 255, 0xe4, 0xff, 0x33, 0x55,
    ];
    let rgb = decode_bc1_block(block[8..].try_into().unwrap(), true);
    let interpolated = decode_bc4_unorm_block(block[..8].try_into().unwrap());
    let src = block.repeat(4);
    for fmt in [0x43, 0x44, 0x47, 0x48] {
        let mut dst = [0xa5; 32 * 7];
        assert!(decode_surface(fmt, 6, 7, 1, &src, 32, &mut dst, 32));
        for (y, row) in dst.chunks_exact(32).enumerate() {
            for x in 0..6 {
                let k = y % 4 * 4 + x % 4;
                let a = if matches!(fmt, 0x43 | 0x47) {
                    k as u8 * 17
                } else {
                    interpolated[k]
                };
                assert_eq!(&row[x * 4..x * 4 + 3], &rgb[k * 4..k * 4 + 3]);
                assert_eq!(row[x * 4 + 3], a);
            }
            assert_eq!(&row[24..], &[0xa5; 8]);
        }
    }
}

#[test]
fn bc4_and_bc5_preserve_selector_rows_signed_channels_and_padding() {
    // The first channel visits all eight entries twice. The second reverses them.
    let mut src = [0u8; 16];
    for i in 0..16 {
        for bit in 0..3 {
            let pos = i * 3 + bit;
            let mask = 1 << (pos % 8);
            let channel = if i & (1 << bit) == 0 { 8 } else { 0 };
            src[channel + 2 + pos / 8] |= mask;
        }
    }
    for (format, channels, lo, hi, palette) in [
        (0x49, 1, 10, 60, [10, 60, 20, 30, 40, 50, 0, 255]),
        (0x4a, 1, 226, 20, [226, 20, 236, 246, 0, 10, 129, 127]),
        (0x4b, 2, 10, 60, [10, 60, 20, 30, 40, 50, 0, 255]),
        (0x4c, 2, 226, 20, [226, 20, 236, 246, 0, 10, 129, 127]),
    ] {
        src[..2].copy_from_slice(&[lo, hi]);
        src[8..10].copy_from_slice(&[lo, hi]);
        let mut dst = [0xcc; 32];
        assert!(decode_surface(format, 3, 4, 1, &src, 0, &mut dst, 8));
        for (y, row) in dst.chunks_exact(8).enumerate() {
            for x in 0..3 {
                let index = (y * 4 + x) % 8;
                assert_eq!(row[x * channels], palette[index]);
                if channels == 2 {
                    assert_eq!(row[x * channels + 1], palette[7 - index]);
                }
            }
            assert!(row[3 * channels..].iter().all(|&b| b == 0xcc));
        }
    }
}
