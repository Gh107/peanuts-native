// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Unit tests for region_writes (WriteTexels queue, validator, coalescer, overlap tracker).

use rt_texture::{
    PnRwPushResult, PnRwValidateIn, PnTexRwQueue, RW_COALESCE_MAX, RW_SMALL, coalesce_limit,
};

fn base_in(w: i32, h: i32) -> PnRwValidateIn {
    PnRwValidateIn {
        storage_size: 1 << 20,
        src_row: 0,
        src_img: 0,
        level: 0,
        layer0: 0,
        im_w: 64,
        im_h: 64,
        im_levels: 4,
        im_layers: 4,
        x: 0,
        y: 0,
        zoffset: 0,
        w,
        h,
        depth: 1,
        im_rw_pend: 0,
        fmt_kind: 0,
        bw: 1,
        bh: 1,
        bpb: 4,
        is_zshare: false,
        is_video: false,
        is_child: false,
        has_base: false,
        is_rsc: false,
        astc_transcode: false,
        is_bcn_decoded: false,
        over_gpu: false,
    }
}

fn bc_in(im_w: u32, im_h: u32, level: u32, x: i32, y: i32, w: i32, h: i32) -> PnRwValidateIn {
    PnRwValidateIn {
        storage_size: 1 << 20,
        im_w,
        im_h,
        im_levels: 8,
        im_layers: 1,
        level,
        x,
        y,
        w,
        h,
        depth: 1,
        bw: 4,
        bh: 4,
        bpb: 8,
        ..base_in(w, h)
    }
}

#[derive(Clone, Copy)]
struct OracleItem {
    im_key: u64,
    level: u32,
    layer: u32,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    copied: bool,
}

fn oracle_overlaps(items: &[OracleItem], since: usize, cur: &OracleItem) -> bool {
    for prev in &items[since..] {
        if !prev.copied
            || prev.im_key != cur.im_key
            || prev.level != cur.level
            || prev.layer != cur.layer
        {
            continue;
        }
        let ax0 = i64::from(prev.x);
        let ay0 = i64::from(prev.y);
        let ax1 = ax0 + i64::from(prev.w);
        let ay1 = ay0 + i64::from(prev.h);
        let bx0 = i64::from(cur.x);
        let by0 = i64::from(cur.y);
        let bx1 = bx0 + i64::from(cur.w);
        let by1 = by0 + i64::from(cur.h);
        if ax0 < bx1 && bx0 < ax1 && ay0 < by1 && by0 < ay1 {
            return true;
        }
    }
    false
}

#[test]
fn coalesce_limit_clamps_64_to_2048() {
    assert_eq!(coalesce_limit(0), 64);
    assert_eq!(coalesce_limit(1 << 20), 64); // 1 MiB >> 14 = 64
    assert_eq!(coalesce_limit(2 << 20), 128);
    assert_eq!(coalesce_limit(16 << 20), 1024);
    assert_eq!(coalesce_limit(32 << 20), 2048);
    assert_eq!(coalesce_limit(85 << 20), 2048);
    assert_eq!(coalesce_limit(u64::MAX), 2048);
}

#[test]
fn validate_rejects_astc_decoded_bcn_rsc_child_base_zshare_video_depth() {
    let src = vec![0xAAu8; 256];
    let cases: Vec<(&str, PnRwValidateIn)> = vec![
        (
            "astc_transcode",
            PnRwValidateIn {
                astc_transcode: true,
                ..base_in(4, 4)
            },
        ),
        (
            "is_bcn_decoded",
            PnRwValidateIn {
                is_bcn_decoded: true,
                ..base_in(4, 4)
            },
        ),
        (
            "is_rsc",
            PnRwValidateIn {
                is_rsc: true,
                ..base_in(4, 4)
            },
        ),
        (
            "is_child",
            PnRwValidateIn {
                is_child: true,
                ..base_in(4, 4)
            },
        ),
        (
            "has_base",
            PnRwValidateIn {
                has_base: true,
                ..base_in(4, 4)
            },
        ),
        (
            "is_zshare",
            PnRwValidateIn {
                is_zshare: true,
                ..base_in(4, 4)
            },
        ),
        (
            "is_video",
            PnRwValidateIn {
                is_video: true,
                ..base_in(4, 4)
            },
        ),
        (
            "fmt_kind_depth",
            PnRwValidateIn {
                fmt_kind: 3,
                ..base_in(4, 4)
            },
        ),
        (
            "fmt_kind_stencil",
            PnRwValidateIn {
                fmt_kind: 4,
                ..base_in(4, 4)
            },
        ),
        (
            "level_oob",
            PnRwValidateIn {
                level: 4,
                ..base_in(4, 4)
            },
        ),
        (
            "layer_oob",
            PnRwValidateIn {
                layer0: 3,
                depth: 2,
                ..base_in(4, 4)
            },
        ),
        (
            "negative_zoffset",
            PnRwValidateIn {
                zoffset: -1,
                ..base_in(4, 4)
            },
        ),
        (
            "negative_depth",
            PnRwValidateIn {
                depth: -1,
                ..base_in(4, 4)
            },
        ),
        (
            "negative_x",
            PnRwValidateIn {
                x: -1,
                ..base_in(4, 4)
            },
        ),
        (
            "negative_y",
            PnRwValidateIn {
                y: -1,
                ..base_in(4, 4)
            },
        ),
        (
            "zero_w",
            PnRwValidateIn {
                w: 0,
                ..base_in(4, 4)
            },
        ),
        (
            "negative_w",
            PnRwValidateIn {
                w: -2,
                ..base_in(4, 4)
            },
        ),
        (
            "zero_h",
            PnRwValidateIn {
                h: 0,
                ..base_in(4, 4)
            },
        ),
        (
            "negative_h",
            PnRwValidateIn {
                h: -2,
                ..base_in(4, 4)
            },
        ),
        (
            "x_plus_w_oob",
            PnRwValidateIn {
                x: 62,
                w: 4,
                ..base_in(4, 4)
            },
        ),
        (
            "y_plus_h_oob",
            PnRwValidateIn {
                y: 62,
                h: 4,
                ..base_in(4, 4)
            },
        ),
        (
            "zero_bw",
            PnRwValidateIn {
                bw: 0,
                ..base_in(4, 4)
            },
        ),
        (
            "zero_bh",
            PnRwValidateIn {
                bh: 0,
                ..base_in(4, 4)
            },
        ),
        (
            "zero_bpb",
            PnRwValidateIn {
                bpb: 0,
                ..base_in(4, 4)
            },
        ),
    ];

    for (name, inp) in cases {
        let q = PnTexRwQueue::new();
        let res = unsafe { q.push(1, 1, &inp, src.as_ptr(), src.len()) };
        assert!(res.fallback_whole, "expected fallback for {name}");
        assert_eq!(res.enqueued, 0, "expected 0 enqueued for {name}");
        assert!(!res.coalesced, "expected coalesced=false for {name}");
        assert_eq!(unsafe { q.len() }, 0, "queue must stay empty for {name}");
    }

    // Overflow / src_cap validation
    let q = PnTexRwQueue::new();
    let too_small = base_in(4, 4); // needs 64 bytes
    let res = unsafe { q.push(1, 1, &too_small, src.as_ptr(), 63) };
    assert!(res.fallback_whole);
    assert_eq!(res.enqueued, 0);

    let overflow_stride = PnRwValidateIn {
        src_row: usize::MAX,
        src_img: usize::MAX,
        depth: 2,
        ..base_in(4, 4)
    };
    let res = unsafe { q.push(1, 1, &overflow_stride, src.as_ptr(), usize::MAX) };
    assert!(res.fallback_whole);
    assert_eq!(res.enqueued, 0);

    // Child rejection cancels both owner and child entries that were already queued
    let q = PnTexRwQueue::new();
    let ok = base_in(2, 2);
    assert_eq!(
        unsafe { q.push(10, 10, &ok, src.as_ptr(), src.len()).enqueued },
        1
    );
    assert_eq!(
        unsafe { q.push(20, 20, &ok, src.as_ptr(), src.len()).enqueued },
        1
    );
    let child_in = PnRwValidateIn {
        is_child: true,
        ..base_in(2, 2)
    };
    let res = unsafe { q.push(20, 10, &child_in, src.as_ptr(), src.len()) };
    assert!(res.fallback_whole);
    assert_eq!(res.dropped_for_owner, 1);
    assert_eq!(res.dropped_for_im, 1);
    assert_eq!(unsafe { q.len() }, 0);

    // Null src with valid input cancels existing owner and im entries
    assert_eq!(
        unsafe { q.push(10, 10, &ok, src.as_ptr(), src.len()).enqueued },
        1
    );
    assert_eq!(
        unsafe { q.push(20, 20, &ok, src.as_ptr(), src.len()).enqueued },
        1
    );
    let res = unsafe { q.push(20, 10, &ok, core::ptr::null(), 0) };
    assert!(res.fallback_whole);
    assert!(!res.coalesced);
    assert_eq!(res.dropped_for_owner, 1);
    assert_eq!(res.dropped_for_im, 1);
    assert_eq!(unsafe { q.len() }, 0);

    // level >= 32 shift-overflow guard clamps level dimensions to 1x1
    let lvl32_ok = PnRwValidateIn {
        im_levels: 40,
        level: 32,
        ..base_in(1, 1)
    };
    assert_eq!(
        unsafe { q.push(30, 30, &lvl32_ok, src.as_ptr(), src.len()).enqueued },
        1
    );
    let lvl32_oob = PnRwValidateIn {
        im_levels: 40,
        level: 32,
        ..base_in(2, 1)
    };
    let res = unsafe { q.push(30, 30, &lvl32_oob, src.as_ptr(), src.len()) };
    assert!(res.fallback_whole);
    assert_eq!(res.dropped_for_owner, 1);

    // depth == 0 defaults to nz = 1
    let depth0 = PnRwValidateIn {
        depth: 0,
        ..base_in(2, 2)
    };
    let res = unsafe { q.push(31, 31, &depth0, src.as_ptr(), src.len()) };
    assert_eq!(res.enqueued, 1);
    assert_eq!(unsafe { q.len() }, 1);

    // Finite src_cap failing on src_img for nz > 1
    let multi_slice_cap = PnRwValidateIn {
        depth: 2,
        src_img: 100,
        ..base_in(2, 2) // row_bytes = 8, by = 2, last_byte = 100 + 8 + 8 = 116
    };
    assert!(unsafe { q.push(32, 32, &multi_slice_cap, src.as_ptr(), 115) }.fallback_whole);
    assert_eq!(
        unsafe { q.push(32, 32, &multi_slice_cap, src.as_ptr(), 116) }.enqueued,
        2
    );

    // Stride exceeding isize::MAX is rejected even when src_cap == usize::MAX
    let over_isize = PnRwValidateIn {
        depth: 2,
        src_img: (isize::MAX as usize) + 1,
        ..base_in(1, 1)
    };
    assert!(unsafe { q.push(33, 33, &over_isize, src.as_ptr(), usize::MAX) }.fallback_whole);
}

#[test]
fn validate_bc_alignment_and_mip_tail_edge_exception() {
    let q = PnTexRwQueue::new();
    let src = vec![0x55u8; 4096];

    // Misaligned offset rejected
    let bad_x = bc_in(64, 64, 0, 2, 0, 4, 4);
    assert!(unsafe { q.push(1, 1, &bad_x, src.as_ptr(), src.len()).fallback_whole });
    let bad_y = bc_in(64, 64, 0, 0, 2, 4, 4);
    assert!(unsafe { q.push(1, 1, &bad_y, src.as_ptr(), src.len()).fallback_whole });

    // Non-multiple extent NOT touching the level edge rejected
    let bad_w = bc_in(10, 10, 0, 0, 0, 6, 4);
    assert!(unsafe { q.push(1, 1, &bad_w, src.as_ptr(), src.len()).fallback_whole });
    let bad_h = bc_in(10, 10, 0, 0, 0, 4, 6);
    assert!(unsafe { q.push(1, 1, &bad_h, src.as_ptr(), src.len()).fallback_whole });

    // Non-multiple extent touching level edge (NPOT / mip-tail) accepted
    let edge_npot = bc_in(10, 10, 0, 8, 8, 2, 2);
    let r = unsafe { q.push(1, 1, &edge_npot, src.as_ptr(), src.len()) };
    assert!(!r.fallback_whole);
    assert_eq!(r.enqueued, 1);

    // Mip tail 2x2 on a 16x16 texture at level 3
    let mip_tail = bc_in(16, 16, 3, 0, 0, 2, 2);
    let r = unsafe { q.push(1, 1, &mip_tail, src.as_ptr(), src.len()) };
    assert!(!r.fallback_whole);
    assert_eq!(r.enqueued, 1);

    // Mip tail 1x1 at level 4
    let mip_1x1 = bc_in(16, 16, 4, 0, 0, 1, 1);
    let r = unsafe { q.push(1, 1, &mip_1x1, src.as_ptr(), src.len()) };
    assert!(!r.fallback_whole);
    assert_eq!(r.enqueued, 1);
    assert_eq!(unsafe { q.len() }, 3);
}

#[test]
fn push_multi_slice_repacks_row_and_img_strides_and_cancels_cleanly() {
    let q = PnTexRwQueue::new();
    // 2x2 texels, 4 bpp -> row_bytes = 8, by = 2, slice_bytes = 16
    // Padded src_row = 12, padded src_img = 32, nz = 2 slices starting at layer0=1, zoffset=1
    let mut src = [0xEEu8; 64];
    for z in 0..2u8 {
        for y in 0..2u8 {
            let off = (z as usize) * 32 + (y as usize) * 12;
            for x in 0..8u8 {
                src[off + x as usize] = 0x10 + z * 0x40 + y * 0x10 + x;
            }
        }
    }
    let inp = PnRwValidateIn {
        layer0: 1,
        zoffset: 1,
        depth: 2,
        src_row: 12,
        src_img: 32,
        ..base_in(2, 2)
    };
    let res = unsafe { q.push(77, 77, &inp, src.as_ptr(), src.len()) };
    assert!(!res.fallback_whole);
    assert_eq!(res.enqueued, 2);
    assert_eq!(unsafe { q.len() }, 2);

    unsafe { q.drain_begin() };
    let mut seen = Vec::new();
    while let Some(it) = unsafe { q.drain_next() } {
        let bytes = unsafe { core::slice::from_raw_parts(it.data_ptr, it.data_len) }.to_vec();
        seen.push((it.layer, bytes));
    }
    unsafe { q.drain_end() };
    assert_eq!(unsafe { q.len() }, 0);
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].0, 2);
    assert_eq!(seen[1].0, 3);
    assert_eq!(
        seen[0].1,
        vec![
            0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25,
            0x26, 0x27,
        ]
    );
    assert_eq!(
        seen[1].1,
        vec![
            0x50, 0x51, 0x52, 0x53, 0x54, 0x55, 0x56, 0x57, 0x60, 0x61, 0x62, 0x63, 0x64, 0x65,
            0x66, 0x67,
        ]
    );

    // Push again and cancel cleanly
    assert_eq!(
        unsafe { q.push(77, 77, &inp, src.as_ptr(), src.len()).enqueued },
        2
    );
    assert_eq!(unsafe { q.cancel(77) }, 2);
    assert_eq!(unsafe { q.len() }, 0);
}

#[test]
fn push_coalesce_overflow_cancels_im_and_owner_and_reports_exact_counts() {
    let q = PnTexRwQueue::new();
    let src = [1u8; 64];
    let ok = base_in(1, 1);

    // Unrelated entry for image 999 must survive
    assert_eq!(
        unsafe { q.push(999, 999, &ok, src.as_ptr(), src.len()).enqueued },
        1
    );
    // Owner 100 gets 5 entries; im 200 gets 60 entries
    for _ in 0..5 {
        assert_eq!(
            unsafe { q.push(100, 100, &ok, src.as_ptr(), src.len()).enqueued },
            1
        );
    }
    for _ in 0..60 {
        assert_eq!(
            unsafe { q.push(200, 200, &ok, src.as_ptr(), src.len()).enqueued },
            1
        );
    }
    assert_eq!(unsafe { q.len() }, 66);

    // Push depth=5 for im=200 with owner=100 -> 60 + 5 = 65 > 64 (limit for 1 MiB)
    let overflow = PnRwValidateIn {
        depth: 5,
        im_layers: 8,
        im_rw_pend: 60,
        ..base_in(1, 1)
    };
    let res = unsafe { q.push(200, 100, &overflow, src.as_ptr(), src.len()) };
    assert!(res.fallback_whole);
    assert!(res.coalesced);
    assert_eq!(res.enqueued, 0);
    assert_eq!(res.dropped_for_owner, 5);
    assert_eq!(res.dropped_for_im, 60);
    assert_eq!(unsafe { q.len() }, 1);
    assert!(unsafe { q.has_pending(999, 0, 0, false) });
}

/// What a refused write into GPU content answers: lost, and nothing else changed.
const DROPPED: PnRwPushResult = PnRwPushResult {
    enqueued: 0,
    dropped_for_im: 0,
    dropped_for_owner: 0,
    fallback_whole: false,
    coalesced: false,
    zero_size: false,
    dropped: true,
};

#[test]
fn a_write_into_gpu_content_stays_its_own_region() {
    let q = PnTexRwQueue::new();
    let (im, owner) = (0x10u64, 0x20u64);
    let px = [7u8; 64 * 64 * 4];
    let into_gpu = |w, h| PnRwValidateIn {
        storage_size: 1,
        over_gpu: true,
        ..base_in(w, h)
    };
    let push = |i: &PnRwValidateIn| unsafe { q.push(im, owner, i, px.as_ptr(), px.len()) };

    // Past the limit where writes become one whole upload (64 here): each is still queued.
    for n in 0..100u32 {
        let r = push(&PnRwValidateIn {
            im_rw_pend: n,
            x: (n % 64) as i32,
            y: (n / 64) as i32,
            ..into_gpu(1, 1)
        });
        assert_eq!(
            (r.enqueued, r.fallback_whole, r.coalesced),
            (1, false, false),
            "write {n}"
        );
    }
    // One that cannot be a region copy (a video image, a region past the edge) is dropped alone: no whole upload, nothing queued is lost.
    for bad in [
        PnRwValidateIn {
            is_video: true,
            ..into_gpu(1, 1)
        },
        into_gpu(65, 1),
    ] {
        assert_eq!(push(&bad), DROPPED);
    }
    assert_eq!(unsafe { q.len() }, 100);
    // An ordinary write queued beside it does not carry the mark: the drain leaves it out if the GPU has written the image since.
    assert_eq!(
        unsafe { q.push(owner, owner, &base_in(1, 1), px.as_ptr(), px.len()) }.enqueued,
        1
    );

    unsafe { q.drain_begin() };
    let marks: Vec<(u64, bool)> = std::iter::from_fn(|| unsafe { q.drain_next() })
        .map(|it| (it.im_key, it.over_gpu))
        .collect();
    unsafe { q.drain_end() };
    assert_eq!(marks.len(), 101);
    assert!(marks[..100].iter().all(|&m| m == (im, true)));
    assert_eq!(marks[100], (owner, false));
}

#[test]
fn a_write_into_gpu_content_replaces_what_it_covers() {
    let q = PnTexRwQueue::new();
    let px = [7u8; 64 * 64 * 4];
    let at = |x, y, w, h| PnRwValidateIn {
        x,
        y,
        over_gpu: true,
        ..base_in(w, h)
    };
    let push = |im, i: &PnRwValidateIn| {
        let r = unsafe { q.push(im, im, i, px.as_ptr(), px.len()) };
        assert_eq!((r.enqueued, r.fallback_whole, r.dropped), (1, false, false));
        r.dropped_for_im
    };
    assert_eq!(push(1, &at(8, 8, 8, 8)), 0);
    assert_eq!(push(1, &at(16, 8, 8, 8)), 0);
    assert_eq!(push(2, &at(8, 8, 8, 8)), 0, "another image");
    // One texel short of the second: only the first goes.
    assert_eq!(push(1, &at(0, 0, 23, 16)), 1);
    // The same region again takes its own place, and an ordinary write replaces nothing.
    assert_eq!(push(1, &at(0, 0, 23, 16)), 1);
    assert_eq!(
        push(
            1,
            &PnRwValidateIn {
                over_gpu: false,
                ..at(0, 0, 64, 64)
            }
        ),
        0
    );

    unsafe { q.drain_begin() };
    let left: Vec<_> = std::iter::from_fn(|| unsafe { q.drain_next() })
        .map(|it| (it.im_key, it.x, it.y, it.w, it.h))
        .collect();
    unsafe { q.drain_end() };
    assert_eq!(
        left,
        [
            (1, 16, 8, 8, 8),
            (2, 8, 8, 8, 8),
            (1, 0, 0, 23, 16),
            (1, 0, 0, 64, 64)
        ]
    );
}

#[test]
fn a_write_into_gpu_content_past_the_limit_is_dropped() {
    let q = PnTexRwQueue::new();
    let px = [7u8; 64 * 64 * 4];
    let push = |x: u32, y: u32, w, h| {
        let i = PnRwValidateIn {
            x: x as i32,
            y: y as i32,
            over_gpu: true,
            ..base_in(w, h)
        };
        unsafe { q.push(1, 1, &i, px.as_ptr(), px.len()) }
    };
    for n in 0..RW_COALESCE_MAX {
        assert_eq!(push(n % 64, n / 64, 1, 1).enqueued, 1, "write {n}");
    }
    let full = RW_COALESCE_MAX as usize;
    assert_eq!(push(63, 63, 1, 1), DROPPED);
    assert_eq!(unsafe { q.len() }, full, "what waits stays");
    // One that covers a waiting one still has a place, and one that covers them all leaves itself.
    let r = push(5, 0, 1, 1);
    assert_eq!((r.enqueued, r.dropped_for_im), (1, 1));
    assert_eq!(unsafe { q.len() }, full);
    let r = push(0, 0, 64, 64);
    assert_eq!((r.enqueued, r.dropped_for_im), (1, RW_COALESCE_MAX));
    assert_eq!(unsafe { q.len() }, 1);
    assert_eq!(push(63, 63, 1, 1).enqueued, 1);
}

#[test]
fn has_pending_respects_any_layer_flag() {
    let q = PnTexRwQueue::new();
    let src = [0u8; 16];
    let inp = PnRwValidateIn {
        level: 2,
        layer0: 1,
        zoffset: 1,
        depth: 1,
        ..base_in(1, 1)
    };
    assert_eq!(
        unsafe { q.push(42, 42, &inp, src.as_ptr(), src.len()).enqueued },
        1
    );

    assert!(unsafe { q.has_pending(42, 2, 2, false) });
    assert!(!unsafe { q.has_pending(42, 2, 0, false) });
    assert!(unsafe { q.has_pending(42, 2, 0, true) });
    assert!(!unsafe { q.has_pending(42, 1, 2, true) });
    assert!(!unsafe { q.has_pending(43, 2, 2, true) });
}

#[test]
fn overlap_tracker_disjoint_1x1_burst_o1_and_no_barrier() {
    let q = PnTexRwQueue::new();
    let src = [1u8, 2, 3, 4];
    let total = 20_000u32;
    let w = 256u32;
    let h = 256u32;

    for i in 0..total {
        let inp = PnRwValidateIn {
            storage_size: 100 << 20, // limit 2048 per im -> shard across 10 images
            im_w: w,
            im_h: h,
            im_levels: 1,
            im_layers: 1,
            x: (i % w) as i32,
            y: ((i / w) % h) as i32,
            ..base_in(1, 1)
        };
        let im_key = 1000 + u64::from(i / 2000);
        let r = unsafe { q.push(im_key, im_key, &inp, src.as_ptr(), src.len()) };
        assert_eq!(r.enqueued, 1);
    }

    let mut barriers = 0usize;
    let mut drained = 0usize;
    unsafe { q.drain_begin() };
    while let Some(it) = unsafe { q.drain_next() } {
        if it.overlaps_prev {
            barriers += 1;
            unsafe { q.drain_barrier() };
        }
        unsafe { q.drain_note_copied(it.idx) };
        drained += 1;
    }
    unsafe { q.drain_end() };
    assert_eq!(drained, total as usize);
    assert_eq!(barriers, 0);
}

#[test]
fn disjoint_strips_avoid_barriers_even_past_the_scan_limit() {
    let q = PnTexRwQueue::new();
    let src = [0u8; 5 * 4 * 4];
    let mut inp = base_in(5, 4);
    inp.storage_size = 100 << 20;
    inp.im_w = 4096;
    // SAFETY: the queue is local and the input covers a complete 5 by 4 rectangle.
    unsafe {
        for i in 0..515 {
            inp.x = i.min(512) * 5;
            assert_eq!(q.push(1, 1, &inp, src.as_ptr(), src.len()).enqueued, 1);
        }
        q.drain_begin();
        for i in 0..515 {
            let w = q.drain_next().unwrap();
            // Rectangle 512 is beyond the index cap. Its two repeats each need a barrier.
            assert_eq!(w.overlaps_prev, i >= 513, "copy {i}");
            if w.overlaps_prev {
                q.drain_barrier();
            }
            q.drain_note_copied(w.idx);
        }
        q.drain_end();
    }
}

#[test]
fn copied_bounds_include_small_writes_and_reset_with_the_barrier() {
    let q = PnTexRwQueue::new();
    let src = [0u8; 5 * 4 * 4];
    let mut inp = base_in(5, 4);
    inp.storage_size = 100 << 20;
    inp.im_h = 4096;
    // SAFETY: local queue and a complete payload for every rectangle.
    unsafe {
        for i in 0..256 {
            inp.y = i * 4;
            assert_eq!(q.push(1, 1, &inp, src.as_ptr(), src.len()).enqueued, 1);
        }
        // Outside the previous rows, then inside the bounds but in a gap. The
        // scan stays bounded, so the gap conservatively requires a barrier.
        for (x, y) in [(20, 1024), (10, 1024), (10, 1024)] {
            let small = PnRwValidateIn {
                x,
                y,
                w: 1,
                h: 1,
                ..inp
            };
            assert_eq!(q.push(1, 1, &small, src.as_ptr(), src.len()).enqueued, 1);
        }
        q.drain_begin();
        for i in 0..259 {
            let w = q.drain_next().unwrap();
            assert_eq!(w.overlaps_prev, i >= 257, "copy {i}");
            if w.overlaps_prev {
                q.drain_barrier();
            }
            q.drain_note_copied(w.idx);
        }
        q.drain_end();
    }
}

#[test]
fn overlap_tracker_small_and_large_matrix_vs_oracle_and_barrier_reset() {
    let q = PnTexRwQueue::new();
    let src = vec![0x77u8; 64 * 64 * 4];
    let mut rng = 0x1234_5678_9ABC_DEF0u64;
    let mut next = || {
        rng = rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        rng
    };

    let mut oracle = Vec::new();
    for step in 0..400usize {
        let im_key = 1 + (next() % 3);
        let level = (next() % 2) as u32;
        let layer = (next() % 2) as u32;
        let lw = 64u32 >> level;
        let lh = 64u32 >> level;
        let large = (next() % 3) == 0;
        let (rw, rh) = if large {
            (5 + (next() % 12) as u32, 5 + (next() % 12) as u32)
        } else {
            let w = 1 + (next() % 4) as u32;
            let h = 1 + (next() % (RW_SMALL / u64::from(w)).max(1)) as u32;
            (w, h)
        };
        let x = (next() % u64::from(lw - rw + 1)) as i32;
        let y = (next() % u64::from(lh - rh + 1)) as i32;
        let inp = PnRwValidateIn {
            storage_size: 100 << 20,
            im_w: 64,
            im_h: 64,
            im_levels: 2,
            im_layers: 2,
            level,
            layer0: layer,
            x,
            y,
            w: rw as i32,
            h: rh as i32,
            depth: 1,
            ..base_in(rw as i32, rh as i32)
        };
        let r = unsafe { q.push(im_key, im_key, &inp, src.as_ptr(), src.len()) };
        assert_eq!(r.enqueued, 1, "step {step}");
        oracle.push(OracleItem {
            im_key,
            level,
            layer,
            x,
            y,
            w: rw,
            h: rh,
            copied: false,
        });
    }

    let mut since = 0usize;
    let mut barriers = 0usize;
    let mut skips = 0usize;
    unsafe { q.drain_begin() };
    while let Some(it) = unsafe { q.drain_next() } {
        let want = oracle_overlaps(&oracle, since, &oracle[it.idx]);
        assert_eq!(
            it.overlaps_prev, want,
            "mismatch at idx {} (since {})",
            it.idx, since
        );
        // Periodically skip items (simulate gpu_owned / scratch failure)
        if it.idx % 7 == 0 {
            skips += 1;
            continue;
        }
        if it.overlaps_prev {
            unsafe { q.drain_barrier() };
            since = it.idx;
            barriers += 1;
        }
        unsafe { q.drain_note_copied(it.idx) };
        oracle[it.idx].copied = true;
    }
    unsafe { q.drain_end() };
    assert!(barriers > 0);
    assert!(skips > 0);
}

#[test]
fn skipped_drain_item_not_recorded_in_overlap_set() {
    let q = PnTexRwQueue::new();
    let src = vec![0x33u8; 64 * 64 * 4];
    let small = base_in(2, 2);
    let large = base_in(8, 8);

    // Same rect twice, first skipped -> second must NOT report overlap
    assert_eq!(
        unsafe { q.push(1, 1, &small, src.as_ptr(), src.len()).enqueued },
        1
    );
    assert_eq!(
        unsafe { q.push(1, 1, &small, src.as_ptr(), src.len()).enqueued },
        1
    );
    // Same large rect twice, first skipped -> second must NOT report overlap
    assert_eq!(
        unsafe { q.push(2, 2, &large, src.as_ptr(), src.len()).enqueued },
        1
    );
    assert_eq!(
        unsafe { q.push(2, 2, &large, src.as_ptr(), src.len()).enqueued },
        1
    );

    unsafe { q.drain_begin() };
    let it0 = unsafe { q.drain_next() }.unwrap();
    assert!(!it0.overlaps_prev);
    // intentionally skip note_copied for it0
    let it1 = unsafe { q.drain_next() }.unwrap();
    assert!(!it1.overlaps_prev);
    unsafe { q.drain_note_copied(it1.idx) };

    let it2 = unsafe { q.drain_next() }.unwrap();
    assert!(!it2.overlaps_prev);
    // intentionally skip note_copied for it2
    let it3 = unsafe { q.drain_next() }.unwrap();
    assert!(!it3.overlaps_prev);
    unsafe { q.drain_note_copied(it3.idx) };
    unsafe { q.drain_end() };
}

#[test]
fn cancel_compacts_and_preserves_order() {
    let q = PnTexRwQueue::new();
    let src = [0u8; 4];
    let entries = [(1u64, 0), (2, 1), (1, 2), (3, 3), (2, 4), (4, 5), (1, 6)];
    for &(im, x) in &entries {
        let inp = PnRwValidateIn { x, ..base_in(1, 1) };
        assert_eq!(
            unsafe { q.push(im, im, &inp, src.as_ptr(), src.len()).enqueued },
            1
        );
    }
    assert_eq!(unsafe { q.cancel(1) }, 3);
    assert_eq!(unsafe { q.len() }, 4);

    unsafe { q.drain_begin() };
    let mut got = Vec::new();
    while let Some(it) = unsafe { q.drain_next() } {
        got.push((it.im_key, it.x));
    }
    unsafe { q.drain_end() };
    assert_eq!(got, vec![(2, 1), (3, 3), (2, 4), (4, 5)]);
}

#[test]
fn push_and_cancel_are_noops_while_draining_and_pending_counts_stay_in_sync() {
    let q = PnTexRwQueue::new();
    let src = [0u8; 32];
    let inp = base_in(1, 1);

    // Push 60 entries for im 700, drain, and confirm pending_counts cleared at drain_end
    for _ in 0..60 {
        assert_eq!(
            unsafe { q.push(700, 700, &inp, src.as_ptr(), src.len()).enqueued },
            1
        );
    }
    assert_eq!(unsafe { q.len() }, 60);

    unsafe { q.drain_begin() };
    // push and cancel during drain are no-ops and preserve drained entries
    assert_eq!(
        unsafe { q.push(700, 700, &inp, src.as_ptr(), src.len()) },
        PnRwPushResult::default()
    );
    assert_eq!(unsafe { q.cancel(700) }, 0);
    assert_eq!(unsafe { q.len() }, 60);
    unsafe { q.drain_end() };
    assert_eq!(unsafe { q.len() }, 0);

    // If pending_counts had not been cleared at drain_end, 60 + 5 > 64 would coalesce here
    let five = PnRwValidateIn {
        depth: 5,
        im_layers: 8,
        ..base_in(1, 1)
    };
    let r = unsafe { q.push(700, 700, &five, src.as_ptr(), src.len()) };
    assert!(!r.coalesced);
    assert!(!r.fallback_whole);
    assert_eq!(r.enqueued, 5);

    // Push 59 more (total 64), cancel all, verify pending_counts resets so 64 more succeed
    for _ in 0..59 {
        assert_eq!(
            unsafe { q.push(700, 700, &inp, src.as_ptr(), src.len()).enqueued },
            1
        );
    }
    // 64 + 1 > 64 triggers coalesce using O(1) pending_counts even with im_rw_pend = 0
    let zero_hint = PnRwValidateIn {
        im_rw_pend: 0,
        ..base_in(1, 1)
    };
    let r = unsafe { q.push(700, 700, &zero_hint, src.as_ptr(), src.len()) };
    assert!(r.fallback_whole);
    assert!(r.coalesced);
    assert_eq!(r.dropped_for_owner, 64);
    assert_eq!(unsafe { q.len() }, 0);

    // After overflow cancel, fresh writes fit cleanly up to limit again
    let r = unsafe { q.push(700, 700, &five, src.as_ptr(), src.len()) };
    assert_eq!(r.enqueued, 5);
    assert_eq!(unsafe { q.cancel(700) }, 5);
    assert_eq!(unsafe { q.len() }, 0);
}
