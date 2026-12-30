// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The parallel upload's plan: the rules vka_tex.c applied (which uploads the helpers
// take, pieces, runs of block rows of at least 64 KB), and the BCn textures decoded by parts.

use rt_texture::upload::{BCN_MAX_BYTES, UploadIn, UploadPart, plan};

fn rgba(w: u32, h: u32, levels: u32, layers: u32) -> UploadIn {
    UploadIn {
        w,
        h,
        depth: 1,
        levels,
        layers,
        min_bytes: 256 << 10,
        threads: 3,
        bw: 1,
        bh: 1,
        bpb: 4,
        ..Default::default()
    }
}

fn rows_of(i: UploadIn) -> impl FnMut(u32) -> Option<u32> {
    move |lv| {
        let h = (i.h >> (lv - i.base)).max(1);
        Some(h.div_ceil(if i.bcn { 4 } else { i.bh.into() }))
    }
}

#[test]
fn an_rgba_texture_is_split_into_pieces_and_runs_of_rows() {
    let i = rgba(512, 512, 2, 2);
    let p = plan(&i, rows_of(i)).expect("1.25 MiB, over the minimum");
    assert_eq!(p.pieces.len(), 4, "levels x layers, level first");
    assert_eq!(
        (p.pieces[1].level, p.pieces[1].layer, p.pieces[2].level),
        (0, 1, 1)
    );
    let q = p.pieces[0];
    assert_eq!(
        (q.w, q.h, q.z, q.bx, q.by, q.pitch, q.bytes),
        (512, 512, 1, 512, 512, 2048, 2048 * 512)
    );
    // 65536 / 2048 = 32 rows a part: 16 parts for level 0's 512 rows, in order, covering every row
    let level0: Vec<&UploadPart> = p.parts.iter().filter(|r| r.piece == 0).collect();
    assert_eq!(level0.len(), 16);
    assert!(
        level0.windows(2).all(|w| w[0].y1 == w[1].y0) && level0[0].y0 == 0 && level0[15].y1 == 512
    );
    assert!(
        p.parts
            .iter()
            .all(|r| !r.decode && r.src_pitch == p.pieces[r.piece as usize].pitch)
    );
    assert!(p.parts.windows(2).all(|w| w[0].piece <= w[1].piece));
}

#[test]
fn the_serial_path_keeps_what_upload_mt_refused() {
    let i = rgba(512, 512, 1, 1);
    assert!(plan(&i, rows_of(i)).is_some());
    for j in [
        UploadIn { refused: true, ..i },
        UploadIn { threads: 0, ..i },
        UploadIn {
            min_bytes: (1 << 20) + 1,
            ..i
        },
        UploadIn {
            w: 255,
            h: 255,
            ..i
        },
        UploadIn {
            levels: 4097,
            layers: 1,
            w: 4096,
            h: 4096,
            ..i
        },
    ] {
        assert!(plan(&j, rows_of(j)).is_none(), "{j:?}");
    }
    assert!(
        plan(
            &UploadIn {
                min_bytes: 0,
                w: 1,
                h: 1,
                ..i
            },
            |_| Some(1)
        )
        .is_some(),
        "a minimum of 0 is 1 byte"
    );
    assert!(
        plan(&i, |_| Some(511)).is_none(),
        "a level the deswizzler sees otherwise"
    );
    assert!(plan(&i, |_| None).is_none());
}

#[test]
fn a_soft_texture_asks_for_its_texture_levels() {
    let i = UploadIn {
        base: 2,
        ..rgba(512, 512, 2, 1)
    };
    let mut asked = Vec::new();
    assert!(
        plan(&i, |lv| {
            asked.push(lv);
            Some(512u32 >> (lv - 2))
        })
        .is_some()
    );
    assert_eq!(asked, vec![2, 3]);
}

#[test]
fn a_3d_level_is_one_piece_with_all_its_slices_in_each_part() {
    let i = UploadIn {
        depth: 16,
        is3d: true,
        ..rgba(256, 256, 2, 1)
    };
    let p = plan(&i, rows_of(i)).unwrap();
    assert_eq!((p.pieces[0].z, p.pieces[1].z), (16, 8));
    // 1024 bytes a row x 16 slices: 4 rows a part
    assert_eq!(p.parts.iter().filter(|r| r.piece == 0).count(), 64);
}

#[test]
fn bcn_goes_to_the_helpers_only_with_the_switch_and_within_its_limits() {
    // BC1 (8 bytes a 4x4 block) decoded to RGBA8: the image's sizes are the decoded ones
    let i = UploadIn {
        bcn: true,
        bcn_bpb: 8,
        bcn_mt: true,
        ..rgba(1024, 1024, 1, 1)
    };
    let p = plan(&i, rows_of(i)).expect("4 MiB decoded");
    assert_eq!((p.pieces[0].pitch, p.pieces[0].bytes), (4096, 4 << 20));
    // the storage's 256 block rows of 256 x 8 bytes: 32 rows a part
    assert_eq!(p.parts.len(), 8);
    assert!(p.parts.iter().all(|r| r.decode && r.src_pitch == 2048));
    assert_eq!(p.parts.last().unwrap().y1, 256);
    for j in [
        UploadIn { bcn_mt: false, ..i },
        UploadIn {
            is3d: true,
            depth: 4,
            ..i
        },
        UploadIn { bcn_bpb: 0, ..i },
    ] {
        assert!(plan(&j, rows_of(j)).is_none(), "{j:?}");
    }
    let big = UploadIn {
        w: 4096,
        h: 4096 + 4,
        ..i
    };
    assert!(
        u64::from(big.w) * u64::from(big.h) * 4 > BCN_MAX_BYTES
            && plan(&big, rows_of(big)).is_none()
    );
    // a height that is no multiple of 4: the last block row is a part's end
    let odd = UploadIn { h: 1022, ..i };
    let p = plan(&odd, rows_of(odd)).unwrap();
    assert_eq!(p.parts.last().unwrap().y1, 256);
}

#[test]
fn a_bcn_surface_decoded_by_the_plans_parts_is_the_whole_surface_decoded() {
    // Every BCn format, heights that are not a multiple of 4: decode_rows on each part of the plan
    // gives what one decode of the whole level gives.
    use rt_texture::bcn::decode_surface;
    use rt_texture::format::bcn_decoded;
    use rt_texture::upload::{decode_rows, part_texel_rows};
    let mut seed = 0x9E37_79B9u32;
    for f in 0x41..=0x50 {
        let (_, _, _, bpp) = bcn_decoded(f).unwrap();
        let block = if matches!(f, 0x41 | 0x42 | 0x45 | 0x46 | 0x49 | 0x4A) {
            8u8
        } else {
            16
        };
        for (w, h) in [(1024u32, 70u32), (300, 1023), (5, 9), (1, 1)] {
            let i = UploadIn {
                bcn: true,
                bcn_bpb: block,
                bcn_mt: true,
                bpb: bpp,
                min_bytes: 1,
                ..rgba(w, h, 1, 1)
            };
            let p = plan(&i, rows_of(i)).expect("one level");
            let spitch = p.parts[0].src_pitch as usize;
            let src: Vec<u8> = (0..spitch * h.div_ceil(4) as usize)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    seed as u8
                })
                .collect();
            let dpitch = p.pieces[0].pitch as usize;
            let mut whole = vec![0u8; dpitch * h as usize];
            assert!(decode_surface(f, w, h, 1, &src, spitch, &mut whole, dpitch));
            let mut parts = vec![0u8; whole.len()];
            for r in &p.parts {
                let rows = &src[r.y0 as usize * spitch..r.y1 as usize * spitch];
                let (t0, t1) = part_texel_rows(h, r.y0, r.y1).unwrap();
                let out = &mut parts[t0 as usize * dpitch..t1 as usize * dpitch];
                assert!(
                    decode_rows(f, w, h, r.y0, r.y1, rows, spitch, out, dpitch),
                    "format {f:#x} {w}x{h} part {r:?}"
                );
            }
            assert!(parts == whole, "format {f:#x} {w}x{h}");
        }
    }
    assert!(
        !decode_rows(0x41, 4, 4, 0, 1, &[0; 8], 8, &mut [0; 15], 4),
        "a destination too small"
    );
    assert_eq!(
        (part_texel_rows(70, 17, 18), part_texel_rows(70, 18, 18)),
        (Some((68, 70)), None)
    );
    assert!(
        !decode_rows(0x25, 4, 4, 0, 1, &[0; 8], 8, &mut [0; 64], 16),
        "no BCn format"
    );
}

#[test]
fn a_later_level_the_deswizzler_sees_otherwise_and_bad_blocks_refuse() {
    let i = rgba(512, 512, 3, 1);
    assert!(
        plan(&i, |lv| Some(if lv == 2 { 7 } else { 512 >> lv })).is_none(),
        "level 2 has 128 rows, not 7"
    );
    for j in [
        UploadIn { bw: 0, ..i },
        UploadIn { bh: 0, ..i },
        UploadIn { bpb: 0, ..i },
    ] {
        assert!(plan(&j, rows_of(j)).is_none(), "{j:?}");
    }
    let b = UploadIn {
        bcn: true,
        bcn_bpb: 8,
        bcn_mt: true,
        bw: 4,
        bh: 4,
        ..rgba(1024, 1024, 1, 1)
    };
    assert!(
        plan(&b, rows_of(b)).is_none(),
        "BCn decoded into a compressed format"
    );
}

#[test]
fn invalid_scratch_geometry_never_reaches_the_deswizzler() {
    let full = u32::MAX;
    for input in [
        rgba(0, 512, 1, 1),
        rgba(512, 0, 1, 1),
        rgba(512, 512, full, 0),
        UploadIn {
            depth: 0,
            is3d: true,
            ..rgba(512, 512, 1, 1)
        },
        UploadIn {
            base: full,
            ..rgba(512, 512, 2, 1)
        },
        rgba(full, full, 1, 1),
        UploadIn {
            depth: full,
            is3d: true,
            ..rgba(full, 4, 1, 1)
        },
        rgba(full, 1 << 29, 1, 3),
        // Each mip fits by itself, but the first two together do not.
        rgba(full, 1 << 30, 2, 1),
    ] {
        assert!(plan(&input, |_| panic!("queried invalid input {input:?}")).is_none());
    }
}

#[test]
fn worker_batches_stop_at_the_last_fully_backed_piece() {
    let plain = rgba(513, 511, 4, 3);
    let decoded = UploadIn {
        bcn: true,
        bcn_mt: true,
        bcn_bpb: 16,
        ..plain
    };
    for input in [plain, decoded] {
        let p = plan(&input, rows_of(input)).unwrap();
        assert_eq!(p.pieces.len(), 12);
        assert!(p.parts.len() > p.pieces.len());
        for spans in 0..=p.pieces.len() {
            let batch = p.backed_parts(spans);
            assert!(batch.iter().all(|part| (part.piece as usize) < spans));
            assert!(
                p.parts[batch.len()..]
                    .iter()
                    .all(|part| part.piece as usize >= spans)
            );
            if spans > 0 {
                let piece = p.pieces[spans - 1];
                let last = batch.last().unwrap();
                assert_eq!(last.piece as usize, spans - 1);
                assert_eq!(
                    last.y1,
                    if input.bcn {
                        piece.h.div_ceil(4)
                    } else {
                        piece.by
                    }
                );
            }
        }
    }
}

#[test]
fn decoded_parts_validate_block_bounds_and_pitch_before_writing() {
    use rt_texture::upload::{decode_rows, part_texel_rows};

    let last = u32::MAX.div_ceil(4);
    assert_eq!(
        part_texel_rows(u32::MAX, last - 1, last),
        Some((u32::MAX - 3, u32::MAX))
    );
    assert_eq!(part_texel_rows(5, 1, 3), None);
    assert_eq!(part_texel_rows(5, 2, 1), None);
    let src = [0u8; 24];
    let mut dst = [0x55; 80];
    for (end, sp, dp) in [(3, 8, 16), (2, usize::MAX, 16), (2, 8, usize::MAX)] {
        assert!(!decode_rows(0x42, 4, 5, 0, end, &src, sp, &mut dst, dp));
        assert_eq!(dst, [0x55; 80]);
    }
    assert!(decode_rows(
        0x42,
        4,
        5,
        1,
        2,
        &src[..8],
        0,
        &mut dst[..16],
        0
    ));
    assert_eq!(&dst[16..], &[0x55; 64]);
}
