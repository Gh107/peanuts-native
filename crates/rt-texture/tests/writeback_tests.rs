// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Unit and C ABI tests for crates/rt-texture/src/writeback.rs.

use core::ffi::c_void;
use rt_ir::objects::{PnNvnTexDesc, PnNvnTexLayout};
use rt_texture::deswizzle::{nvn_tiled_level_bytes, pn_tex_move_tiled};
use rt_texture::layout::{pn_tex_layout, tiled_level};
use rt_texture::write_texels::PnTexStored;
use rt_texture::writeback::{PnTexWbRows, plan_rows, store_rows};
use rt_texture::{
    PnB2tMirrorIn, PnB2tMirrorPlan, PnB2tSkipReason, PnLinearWbRun, PnMirrorMipIn,
    PnTiledWbGroupPlan, PnTiledWbKindIn, PnTiledWbLevelIn, PnTiledWbLevelPlan, PnTiledWbPlanIn,
    PnTiledWbPlanOut, img_wb_kind, linear_wb_split, mirror_mip_ok, plan_b2t_mirror, plan_tiled_wb,
    pn_tex_b2t_mirror_plan, pn_tex_img_wb_kind, pn_tex_linear_wb_split, pn_tex_mirror_mip_ok,
    pn_tex_tiled_wb_kind, pn_tex_tiled_wb_plan, pn_tex_wb_free, pn_tex_wb_new,
    pn_tex_wb_queue_cancel, pn_tex_wb_queue_drain, pn_tex_wb_queue_push, tiled_wb_kind,
};

#[test]
fn wb_queue_order_dedup_and_in_place_cancel() {
    let q = pn_tex_wb_new();
    assert!(!q.is_null());
    unsafe {
        assert!(!pn_tex_wb_queue_push(q, 0));
        assert!(pn_tex_wb_queue_push(q, 10));
        assert!(pn_tex_wb_queue_push(q, 20));
        assert!(pn_tex_wb_queue_push(q, 30));
        // Duplicate rejected.
        assert!(!pn_tex_wb_queue_push(q, 20));
        assert!(pn_tex_wb_queue_push(q, 40));

        // Cancel middle element in place; order of 10, 30, 40 preserved.
        assert!(pn_tex_wb_queue_cancel(q, 20));
        assert!(!pn_tex_wb_queue_cancel(q, 20));
        assert!(!pn_tex_wb_queue_cancel(q, 999));

        // Re-pushing cancelled key appends at end.
        assert!(pn_tex_wb_queue_push(q, 20));

        // Chunked drain preserves exact order: [10, 30], then [40, 20], then 0.
        let mut out = [0u64; 2];
        assert_eq!(pn_tex_wb_queue_drain(q, out.as_mut_ptr(), out.len()), 2);
        assert_eq!(out, [10, 30]);
        assert_eq!(pn_tex_wb_queue_drain(q, out.as_mut_ptr(), out.len()), 2);
        assert_eq!(out, [40, 20]);
        assert_eq!(pn_tex_wb_queue_drain(q, out.as_mut_ptr(), out.len()), 0);
    }
    unsafe { pn_tex_wb_free(q) };
}

#[test]
fn img_and_tiled_wb_kind_matrix() {
    // Linear write-back: LINEAR (0x10) or LINEAR_RENDER_TARGET (0x40).
    assert!(img_wb_kind(0x10, true, 1, 0, 1, false));
    assert!(pn_tex_img_wb_kind(0x40, true, 1, 2, 1, false));
    assert!(!img_wb_kind(0x00, true, 1, 0, 1, false));
    assert!(!img_wb_kind(0x10, false, 1, 0, 1, false));
    assert!(!img_wb_kind(0x10, true, 2, 0, 1, false));
    assert!(!img_wb_kind(0x10, true, 1, 3, 1, false));
    assert!(!img_wb_kind(0x10, true, 1, 0, 4, false));
    assert!(!img_wb_kind(0x10, true, 1, 0, 1, true));

    let base = PnTiledWbKindIn {
        track: true,
        tf: false,
        tf_key: false,
        has_mem: true,
        samples: 1,
        layers: 1,
        target: 0x1, // NVN_TEXTURE_TARGET_2D
        im_w: 64,
        im_h: 64,
        desc_w: 64,
        desc_h: 64,
        fmt_kind: 0,
        bw: 1,
        bh: 1,
        bpb: 4,
        is_bcn_nvn: false,
        tex_flags: 0,
        pgen_live_match: true,
        pool_sparse: false,
        pool_flags: 0x4, // CPU_CACHED
    };
    assert!(tiled_wb_kind(&base));
    assert!(unsafe { pn_tex_tiled_wb_kind(&base) });

    // Texture follow rules: tf=true without tf_key excluded; tf_key=true included even if track=false.
    assert!(!tiled_wb_kind(&PnTiledWbKindIn { tf: true, ..base }));
    assert!(tiled_wb_kind(&PnTiledWbKindIn {
        track: false,
        tf: true,
        tf_key: true,
        ..base
    }));

    // Rejections.
    let bad = [
        PnTiledWbKindIn {
            track: false,
            ..base
        },
        PnTiledWbKindIn {
            has_mem: false,
            ..base
        },
        PnTiledWbKindIn { samples: 4, ..base },
        PnTiledWbKindIn { layers: 2, ..base },
        PnTiledWbKindIn {
            target: 0x4,
            ..base
        },
        PnTiledWbKindIn { im_w: 32, ..base },
        PnTiledWbKindIn { im_h: 32, ..base },
        PnTiledWbKindIn {
            fmt_kind: 3,
            ..base
        },
        PnTiledWbKindIn { bw: 4, ..base },
        PnTiledWbKindIn { bh: 4, ..base },
        PnTiledWbKindIn { bpb: 3, ..base },
        PnTiledWbKindIn { bpb: 0, ..base },
        PnTiledWbKindIn {
            is_bcn_nvn: true,
            ..base
        },
        PnTiledWbKindIn {
            tex_flags: 0x10,
            ..base
        },
        PnTiledWbKindIn {
            tex_flags: 0x40,
            ..base
        },
        PnTiledWbKindIn {
            tex_flags: 0x20,
            ..base
        },
        PnTiledWbKindIn {
            tex_flags: 0x08,
            ..base
        },
        PnTiledWbKindIn {
            tex_flags: 0x04,
            ..base
        },
        PnTiledWbKindIn {
            pgen_live_match: false,
            ..base
        },
        PnTiledWbKindIn {
            pool_sparse: true,
            ..base
        },
        PnTiledWbKindIn {
            pool_flags: 0x1,
            ..base
        },
        PnTiledWbKindIn {
            pool_flags: 0x200,
            ..base
        },
    ];
    for c in bad {
        assert!(!tiled_wb_kind(&c), "expected reject for {c:?}");
    }
}

#[test]
fn tiled_wb_plan_grouping_and_range_split() {
    let cfg = PnTiledWbPlanIn {
        im_bpb: 4,
        storage_size: 4096,
        sb_align: 256,
        sb_range: 1024,
        max_wg_x: 65535,
        is_switch2: 1,
    };
    // Level 0 & 1 share buf=100 within 1024 range; level 2 shares buf=100 but exceeds range;
    // level 3 is in buf=200.
    let levels = [
        PnTiledWbLevelIn {
            lv: 0,
            row: 64,
            rows: 4,
            slices: 1,
            td: 0,
            bpb: 4,
            base: 0,
            gobs: 1,
            th: 1,
            bytes: 256,
            geom_ok: true,
            addr_ok: true,
            dst_buf: 100,
            dst_off: 272,
        },
        PnTiledWbLevelIn {
            lv: 1,
            row: 32,
            rows: 2,
            slices: 1,
            td: 0,
            bpb: 4,
            base: 512,
            gobs: 1,
            th: 1,
            bytes: 128,
            geom_ok: true,
            addr_ok: true,
            dst_buf: 100,
            dst_off: 640,
        },
        PnTiledWbLevelIn {
            lv: 2,
            row: 16,
            rows: 1,
            slices: 1,
            td: 0,
            bpb: 4,
            base: 1024,
            gobs: 1,
            th: 1,
            bytes: 64,
            geom_ok: true,
            addr_ok: true,
            dst_buf: 100,
            dst_off: 2048,
        },
        PnTiledWbLevelIn {
            lv: 3,
            row: 8,
            rows: 1,
            slices: 1,
            td: 0,
            bpb: 4,
            base: 1536,
            gobs: 1,
            th: 1,
            bytes: 64,
            geom_ok: true,
            addr_ok: true,
            dst_buf: 200,
            dst_off: 64,
        },
    ];
    let mut out_lv = [PnTiledWbLevelPlan::default(); 8];
    let mut out_gp = [PnTiledWbGroupPlan::default(); 8];
    let out = plan_tiled_wb(&cfg, &levels, &mut out_lv, &mut out_gp);
    assert!(out.valid);
    assert_eq!(out.miss_mask, 0);
    assert_eq!(out.n_levels, 4);
    assert_eq!(out.n_groups, 3);
    assert_eq!(out.staging_align, 256);

    // Group 0: levels 0 and 1, aligned base 256, end 640+128=768 -> size 512.
    assert_eq!(out_gp[0].first, 0);
    assert_eq!(out_gp[0].count, 2);
    assert_eq!(out_gp[0].dst_buf, 100);
    assert_eq!(out_gp[0].bind_base, 256);
    assert_eq!(out_gp[0].bind_size, 512);
    assert_eq!(out_lv[0].push_g[1], (272 - 256) / 4);
    assert_eq!(out_lv[1].push_g[1], (640 - 256) / 4);
    assert_eq!(out_lv[0].push_g[8], 1);

    // Group 1: level 2 split off due to sb_range=1024.
    assert_eq!(out_gp[1].first, 2);
    assert_eq!(out_gp[1].count, 1);
    assert_eq!(out_gp[1].bind_base, 2048);
    assert_eq!(out_gp[1].bind_size, 64);

    // Group 2: level 3 split off due to different dst_buf.
    assert_eq!(out_gp[2].first, 3);
    assert_eq!(out_gp[2].count, 1);
    assert_eq!(out_gp[2].dst_buf, 200);
    assert_eq!(out_gp[2].bind_base, 0);
    assert_eq!(out_gp[2].bind_size, 128);

    // C ABI matches.
    let mut ffi_out = PnTiledWbPlanOut::default();
    let ok = unsafe {
        pn_tex_tiled_wb_plan(
            &cfg,
            levels.as_ptr(),
            levels.len(),
            out_lv.as_mut_ptr(),
            out_lv.len(),
            out_gp.as_mut_ptr(),
            out_gp.len(),
            &mut ffi_out,
        )
    };
    assert!(ok);
    assert_eq!(ffi_out, out);
}

#[test]
fn tiled_wb_plan_rejection_mask() {
    let cfg = PnTiledWbPlanIn {
        im_bpb: 4,
        storage_size: 1024,
        sb_align: 256,
        sb_range: 512,
        max_wg_x: 4,
        is_switch2: 0,
    };
    let levels = [
        // Silent skip: bad geom.
        PnTiledWbLevelIn {
            lv: 0,
            geom_ok: false,
            addr_ok: true,
            dst_buf: 1,
            bpb: 4,
            slices: 1,
            gobs: 1,
            bytes: 64,
            ..Default::default()
        },
        // Miss: unplaced address.
        PnTiledWbLevelIn {
            lv: 1,
            geom_ok: true,
            addr_ok: false,
            dst_buf: 0,
            bpb: 4,
            slices: 1,
            gobs: 1,
            bytes: 64,
            ..Default::default()
        },
        // Miss: dst_off not 4-byte aligned.
        PnTiledWbLevelIn {
            lv: 2,
            geom_ok: true,
            addr_ok: true,
            dst_buf: 1,
            dst_off: 6,
            bpb: 4,
            slices: 1,
            gobs: 1,
            bytes: 64,
            ..Default::default()
        },
        // Miss: aligned span exceeds sb_range (252 + 280 = 532 > 512).
        PnTiledWbLevelIn {
            lv: 3,
            geom_ok: true,
            addr_ok: true,
            dst_buf: 1,
            dst_off: 252,
            bpb: 4,
            slices: 1,
            gobs: 1,
            bytes: 280,
            ..Default::default()
        },
        // Silent skip: workgroups exceed max_wg_x (2048/4/64 = 8 > 4).
        PnTiledWbLevelIn {
            lv: 4,
            geom_ok: true,
            addr_ok: true,
            dst_buf: 1,
            bpb: 4,
            slices: 1,
            gobs: 1,
            bytes: 2048,
            ..Default::default()
        },
    ];
    let mut out_lv = [PnTiledWbLevelPlan::default(); 8];
    let mut out_gp = [PnTiledWbGroupPlan::default(); 8];
    let out = plan_tiled_wb(&cfg, &levels, &mut out_lv, &mut out_gp);
    assert!(!out.valid);
    assert_eq!(out.n_levels, 0);
    assert_eq!(out.miss_mask, (1 << 1) | (1 << 2) | (1 << 3));

    // Additional edge cases: lv >= 32, base % 4 != 0, staging_size > sb_range, out_levels/out_groups cap.
    let valid_lv =
        |lv: u32, row: u32, rows: u32, base: u64, dst_buf: u64, dst_off: u64| PnTiledWbLevelIn {
            lv,
            row,
            rows,
            slices: 1,
            td: 0,
            bpb: 4,
            base,
            gobs: 1,
            th: 1,
            bytes: 64,
            geom_ok: true,
            addr_ok: true,
            dst_buf,
            dst_off,
        };
    let skipped = [valid_lv(32, 16, 1, 0, 1, 0), valid_lv(0, 16, 1, 2, 1, 0)];
    let s_out = plan_tiled_wb(&cfg, &skipped, &mut out_lv, &mut out_gp);
    assert!(!s_out.valid);
    assert_eq!(s_out.n_levels, 0);
    assert_eq!(s_out.miss_mask, 0);

    // staging_size > sb_range (pitch=64 * rows=10 = 640 > 512).
    let big_stage = [valid_lv(0, 64, 10, 0, 1, 0)];
    let b_out = plan_tiled_wb(&cfg, &big_stage, &mut out_lv, &mut out_gp);
    assert!(!b_out.valid);

    // out_levels cap (only first level planned when cap == 1).
    let two_bufs = [valid_lv(0, 16, 1, 0, 1, 0), valid_lv(1, 16, 1, 64, 2, 0)];
    let mut one_lv = [PnTiledWbLevelPlan::default(); 1];
    let mut two_gp = [PnTiledWbGroupPlan::default(); 2];
    let lcap_out = plan_tiled_wb(&cfg, &two_bufs, &mut one_lv, &mut two_gp);
    assert!(lcap_out.valid);
    assert_eq!(lcap_out.n_levels, 1);

    // out_groups cap (two distinct buffers need 2 groups, cap == 1 rejects).
    let mut one_gp = [PnTiledWbGroupPlan::default(); 1];
    let gcap_out = plan_tiled_wb(&cfg, &two_bufs, &mut out_lv, &mut one_gp);
    assert!(!gcap_out.valid);
}

#[test]
fn b2t_mirror_plan_all_skip_reasons() {
    let ok = PnB2tMirrorIn {
        has_sbuf: true,
        has_im_and_tex: true,
        is_child: false,
        astc_transcode: false,
        has_storage: true,
        samples: 1,
        fmt_kind: 0,
        tex_flags: 0,
        target: 0x1, // 2D
        level: 0,
        levels: 2,
        pgen_live_match: true,
        pool_sparse: false,
        pool_flags: 0x4,
        geom_ok: true,
        td: 0,
        slices: 1,
        bpb: 8,
        ibpb: 8,
        bw: 4,
        bh: 4,
        base: 0,
        row_bytes: 32,
        rows: 4,
        r_xoffset: 0,
        r_yoffset: 0,
        r_width: 16,
        r_height: 16,
        gobs: 1,
        th: 1,
        bytes: 512,
        storage_size: 4096,
        src_row: 32,
        src_off: 268,
        src_span: 128,
        sb_align: 256,
        sb_range: 4096,
        max_wg_x: 65535,
        is_switch2: 1,
        addr_ok: true,
        dst_off: 528,
    };
    let p = plan_b2t_mirror(&ok);
    assert_eq!(p.reason, PnB2tSkipReason::Ok);
    assert_eq!(p.src_base, 256);
    assert_eq!(p.src_bytes, 12 + 128);
    assert_eq!(p.dst_base, 512);
    assert_eq!(p.dst_bytes, 16 + 512);
    assert_eq!(p.groups_x, 2);
    assert_eq!(p.push_g, [3, 4, 32, 8, 4, 1, 1, 128, 1]);

    // Cube map target (0x8) and array (0x4, 0x9) accepted.
    for target in [0x1u32, 0x4, 0x8, 0x9] {
        assert_eq!(
            plan_b2t_mirror(&PnB2tMirrorIn { target, ..ok }).reason,
            PnB2tSkipReason::Ok
        );
    }

    let cases: [(PnB2tMirrorIn, PnB2tSkipReason); 19] = [
        (
            PnB2tMirrorIn {
                has_sbuf: false,
                ..ok
            },
            PnB2tSkipReason::NoSrcBuf,
        ),
        (
            PnB2tMirrorIn {
                has_im_and_tex: false,
                ..ok
            },
            PnB2tSkipReason::NoImageOrTex,
        ),
        (
            PnB2tMirrorIn {
                is_child: true,
                ..ok
            },
            PnB2tSkipReason::LevelChild,
        ),
        (
            PnB2tMirrorIn {
                astc_transcode: true,
                ..ok
            },
            PnB2tSkipReason::AstcTranscode,
        ),
        (
            PnB2tMirrorIn {
                has_storage: false,
                ..ok
            },
            PnB2tSkipReason::NoStorage,
        ),
        (
            PnB2tMirrorIn { samples: 2, ..ok },
            PnB2tSkipReason::SamplesOrKind,
        ),
        (
            PnB2tMirrorIn {
                tex_flags: 0x10,
                ..ok
            },
            PnB2tSkipReason::TexFlags,
        ),
        (PnB2tMirrorIn { target: 0x2, ..ok }, PnB2tSkipReason::Target),
        (
            PnB2tMirrorIn { level: 2, ..ok },
            PnB2tSkipReason::LevelRange,
        ),
        (
            PnB2tMirrorIn {
                pool_sparse: true,
                ..ok
            },
            PnB2tSkipReason::Pool,
        ),
        (
            PnB2tMirrorIn {
                geom_ok: false,
                ..ok
            },
            PnB2tSkipReason::Geometry,
        ),
        (
            PnB2tMirrorIn { r_width: 8, ..ok },
            PnB2tSkipReason::PartialRegion,
        ),
        (PnB2tMirrorIn { gobs: 0, ..ok }, PnB2tSkipReason::NoGobs),
        (
            PnB2tMirrorIn { src_off: 266, ..ok },
            PnB2tSkipReason::SourceAlign,
        ),
        (
            PnB2tMirrorIn {
                storage_size: 256,
                ..ok
            },
            PnB2tSkipReason::StorageOverflow,
        ),
        (
            PnB2tMirrorIn { max_wg_x: 1, ..ok },
            PnB2tSkipReason::Workgroups,
        ),
        (
            PnB2tMirrorIn {
                addr_ok: false,
                ..ok
            },
            PnB2tSkipReason::AddrUnplaced,
        ),
        (
            PnB2tMirrorIn { dst_off: 514, ..ok },
            PnB2tSkipReason::DstAlign,
        ),
        (
            PnB2tMirrorIn {
                sb_range: 100,
                ..ok
            },
            PnB2tSkipReason::RangeOverflow,
        ),
    ];
    for (inp, want) in cases {
        assert_eq!(plan_b2t_mirror(&inp).reason, want, "for {inp:?}");
    }
}

#[test]
fn linear_wb_split_segments_and_alignment() {
    // 2 segments.
    let mut out = [PnLinearWbRun::default(); 8];
    let n2 = linear_wb_split(0x1000, 16, 10, 4, 64, true, &mut out, |addr, _need| {
        if addr < 0x1000 + 6 * 64 {
            (6 * 64, 1, addr - 0x1000)
        } else {
            (4 * 64, 2, addr - (0x1000 + 6 * 64))
        }
    });
    assert_eq!(n2, 2);
    assert_eq!(out[0].buf, 1);
    assert_eq!(out[0].y_off, 0);
    assert_eq!(out[0].rows, 6);
    assert_eq!(out[1].buf, 2);
    assert_eq!(out[1].y_off, 6);
    assert_eq!(out[1].rows, 4);

    // Exactly 8 segments succeeds.
    let n8 = linear_wb_split(0x2000, 8, 8, 4, 32, true, &mut out, |addr, _need| {
        let r = (addr - 0x2000) / 32;
        (32, r + 1, 0)
    });
    assert_eq!(n8, 8);

    // 9 segments refused (-1).
    let n9 = linear_wb_split(0x2000, 8, 9, 4, 32, true, &mut out, |addr, _need| {
        let r = (addr - 0x2000) / 32;
        (32, r + 1, 0)
    });
    assert_eq!(n9, -1);

    // Unaligned offset (bpb=4 -> align=4) refused.
    assert_eq!(
        linear_wb_split(0x2000, 8, 2, 4, 32, true, &mut out, |_a, need| (need, 1, 2)),
        -1
    );
    // Mid-row segment refused.
    assert_eq!(
        linear_wb_split(0x2000, 8, 2, 4, 32, true, &mut out, |_a, _n| (16, 1, 0)),
        -1
    );
    // Non-multiple-of-4 bpb requires 4 * bpb alignment.
    assert_eq!(
        linear_wb_split(0x2000, 8, 2, 2, 16, true, &mut out, |_a, need| (need, 1, 4)),
        -1
    );
    assert_eq!(
        linear_wb_split(0x2000, 8, 2, 2, 16, true, &mut out, |_a, need| (need, 1, 8)),
        1
    );
    // Bad pool or row stride refused.
    assert_eq!(
        linear_wb_split(0x2000, 8, 2, 4, 32, false, &mut out, |_a, need| (
            need, 1, 0
        )),
        -1
    );
    assert_eq!(
        linear_wb_split(0x2000, 8, 2, 4, 28, true, &mut out, |_a, need| (need, 1, 0)),
        -1
    );
    // row % bpb != 0, bpb == 0, and partial mid-row tail refused.
    assert_eq!(
        linear_wb_split(0x2000, 8, 2, 4, 34, true, &mut out, |_a, need| (need, 1, 0)),
        -1
    );
    assert_eq!(
        linear_wb_split(0x2000, 8, 2, 0, 32, true, &mut out, |_a, need| (need, 1, 0)),
        -1
    );
    assert_eq!(
        linear_wb_split(0x2000, 8, 2, 4, 32, true, &mut out, |addr, _need| {
            if addr == 0x2000 {
                (32, 1, 0)
            } else {
                (12, 2, 0)
            }
        }),
        -1
    );
}

#[test]
fn mirror_mip_ok_sp_all_and_astc_alignment() {
    let base = PnMirrorMipIn {
        mem_match: true,
        pool_match: true,
        pgen_live_match: true,
        pool_flags: 0x4,
        gpu_owned: false,
        vpool: false,
        is_child: false,
        is_rsc: false,
        desc_match: true,
        samples: 1,
        layers: 1,
        fmt_kind: 0,
        target: 0x1, // 2D
        levels: 4,
        lv: 1,
        tex_flags: 0,
        width: 64,
        height: 32,
        layer0: 0,
        xoffset: 0,
        yoffset: 0,
        zoffset: 0,
        r_width: 32,
        r_height: 16,
        r_depth: 1,
        sp_all: false,
        astc_transcode: false,
    };
    assert_eq!(mirror_mip_ok(&base), Some((0, 1)));

    // 2D_ARRAY rejected without sp_all, accepted with sp_all.
    let arr = PnMirrorMipIn {
        target: 0x4, // 2D_ARRAY
        layers: 6,
        layer0: 2,
        zoffset: 1,
        r_depth: 2,
        sp_all: false,
        ..base
    };
    assert_eq!(mirror_mip_ok(&arr), None);
    let arr_ok = PnMirrorMipIn {
        sp_all: true,
        ..arr
    };
    assert_eq!(mirror_mip_ok(&arr_ok), Some((3, 2)));
    assert_eq!(
        mirror_mip_ok(&PnMirrorMipIn {
            r_depth: 4,
            ..arr_ok
        }),
        None
    );

    // ASTC 4x4 alignment check on mip tail (e.g. 2x2) rejected when astc_transcode=true.
    let mip_tail = PnMirrorMipIn {
        lv: 5,
        levels: 6,
        r_width: 2,
        r_height: 1,
        astc_transcode: false,
        ..base
    };
    assert_eq!(mirror_mip_ok(&mip_tail), Some((0, 1)));
    assert_eq!(
        mirror_mip_ok(&PnMirrorMipIn {
            astc_transcode: true,
            ..mip_tail
        }),
        None
    );
    assert_eq!(
        mirror_mip_ok(&PnMirrorMipIn {
            astc_transcode: true,
            ..base
        }),
        Some((0, 1))
    );

    // sp_all = false rejects zoffset != 0 and r_depth > 1; lv >= 32 and unaligned offsets rejected.
    assert_eq!(
        mirror_mip_ok(&PnMirrorMipIn {
            zoffset: 1,
            sp_all: false,
            ..base
        }),
        None
    );
    assert_eq!(
        mirror_mip_ok(&PnMirrorMipIn {
            r_depth: 2,
            sp_all: false,
            ..base
        }),
        None
    );
    assert_eq!(
        mirror_mip_ok(&PnMirrorMipIn {
            lv: 32,
            levels: 40,
            ..base
        }),
        None
    );
    assert_eq!(
        mirror_mip_ok(&PnMirrorMipIn {
            xoffset: 2,
            astc_transcode: true,
            ..base
        }),
        None
    );
    assert_eq!(
        mirror_mip_ok(&PnMirrorMipIn {
            yoffset: 1,
            astc_transcode: true,
            ..base
        }),
        None
    );
}

#[test]
fn ffi_null_safety() {
    unsafe extern "C" fn dummy_run(
        _ctx: *mut c_void,
        _addr: u64,
        _need: u64,
        out_buf: *mut u64,
        out_off: *mut u64,
    ) -> u64 {
        unsafe {
            *out_buf = 1;
            *out_off = 0;
        }
        64
    }

    unsafe {
        pn_tex_wb_free(core::ptr::null_mut());
        assert!(!pn_tex_wb_queue_push(core::ptr::null_mut(), 1));
        assert!(!pn_tex_wb_queue_cancel(core::ptr::null_mut(), 1));
        assert_eq!(
            pn_tex_wb_queue_drain(core::ptr::null_mut(), core::ptr::null_mut(), 0),
            0
        );
        let q = pn_tex_wb_new();
        assert_eq!(pn_tex_wb_queue_drain(q, core::ptr::null_mut(), 4), 0);
        pn_tex_wb_free(q);

        assert!(!pn_tex_tiled_wb_kind(core::ptr::null()));

        let mut plan_out = PnTiledWbPlanOut::default();
        assert!(!pn_tex_tiled_wb_plan(
            core::ptr::null(),
            core::ptr::null(),
            0,
            core::ptr::null_mut(),
            0,
            core::ptr::null_mut(),
            0,
            &mut plan_out
        ));
        assert!(!pn_tex_tiled_wb_plan(
            core::ptr::null(),
            core::ptr::null(),
            0,
            core::ptr::null_mut(),
            0,
            core::ptr::null_mut(),
            0,
            core::ptr::null_mut()
        ));

        let mut b2t_out = PnB2tMirrorPlan::default();
        assert!(!pn_tex_b2t_mirror_plan(core::ptr::null(), &mut b2t_out));
        assert!(!pn_tex_b2t_mirror_plan(
            core::ptr::null(),
            core::ptr::null_mut()
        ));

        let mut runs = [PnLinearWbRun::default(); 4];
        assert_eq!(
            pn_tex_linear_wb_split(
                0x1000,
                8,
                2,
                4,
                32,
                true,
                None,
                core::ptr::null_mut(),
                runs.as_mut_ptr(),
                runs.len()
            ),
            -1
        );
        assert_eq!(
            pn_tex_linear_wb_split(
                0x1000,
                8,
                2,
                4,
                32,
                true,
                Some(dummy_run),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                4
            ),
            -1
        );
        assert_eq!(
            pn_tex_linear_wb_split(
                0x1000,
                8,
                2,
                4,
                32,
                true,
                Some(dummy_run),
                core::ptr::null_mut(),
                runs.as_mut_ptr(),
                0
            ),
            -1
        );

        let mut la0 = 99u32;
        let mut nz = 99u32;
        assert!(!pn_tex_mirror_mip_ok(core::ptr::null(), &mut la0, &mut nz));
    }
}

thread_local! {
    /// What the stores were announced for: the first byte and the end.
    static ANNOUNCED: std::cell::RefCell<Vec<(usize, usize)>> = const { std::cell::RefCell::new(Vec::new()) };
}

unsafe extern "C" fn announce(at: *mut c_void, n: usize) {
    ANNOUNCED.with_borrow_mut(|a| a.push((at.addr(), at.addr() + n)));
}

/// The CPU's write-back packs the levels as the shader does: into their own bytes in the order of the GOBs, the padding and the other
/// levels left alone, and each store is announced before.
#[test]
fn the_cpu_writes_back_levels_as_they_are_laid_out() {
    // RGBA8, R8, RG8, RGBA16F, RGBA32F
    for (format, bpb) in [(0x25, 4u32), (0x01, 1), (0x0d, 2), (0x29, 8), (0x2e, 16)] {
        for (width, height, levels) in [
            (64, 64, 7),
            (260, 130, 9),
            (37, 5, 1),
            (1, 1, 1),
            (512, 48, 4),
        ] {
            for is_switch2 in [false, true] {
                let d = PnNvnTexDesc {
                    target: 1,
                    format,
                    width,
                    height,
                    depth: 1,
                    levels,
                    ..unsafe { core::mem::zeroed() }
                };
                let mut l: PnNvnTexLayout = unsafe { core::mem::zeroed() };
                unsafe { pn_tex_layout(&d, is_switch2, &mut l) };
                let first = tiled_level(&d, &l, 0, 0);
                assert_eq!(first.bpb, bpb, "format {format:#x}");

                let mut storage = vec![0xA5u8; l.size as usize];
                let to = PnTexStored {
                    d,
                    l,
                    mem: storage.as_mut_ptr(),
                    level: 0,
                    layer: 0,
                    at: [0; 3],
                    extent: [0; 3],
                };
                // every other level, and one the texture does not have
                let asked = 0x8000_0000 | 0x5555;
                let mut rows = [PnTexWbRows::default(); 32];
                let (n, bytes) = plan_rows(&to, bpb, asked, &mut rows);
                assert_eq!(n as u32, levels.div_ceil(2));
                let buffer: Vec<u8> = (0..bytes).map(|i| (i * 31 % 251) as u8).collect();

                let mut expected = storage.clone();
                for r in &rows[..n] {
                    let level = tiled_level(&d, &l, r.level, 0);
                    assert_eq!((r.base, r.at % 16), (level.base, 0));
                    assert_eq!(
                        r.bytes,
                        nvn_tiled_level_bytes(level.gobs, level.rows, level.th)
                    );
                    let pitch = (r.width * bpb) as usize;
                    let from = &buffer[r.at as usize..][..pitch * r.height as usize];
                    unsafe {
                        let (to, from) = (expected.as_mut_ptr(), from.as_ptr().cast_mut());
                        pn_tex_move_tiled(level, to, from, pitch, false, 0, u32::MAX);
                    }
                }
                ANNOUNCED.with_borrow_mut(Vec::clear);
                let done = unsafe { store_rows(&to, &rows[..n], buffer.as_ptr(), announce) };
                assert_eq!(done, rows[..n].iter().fold(0, |d, r| d | 1 << r.level));
                assert!(
                    storage == expected,
                    "{format:#x} {width}x{height} {is_switch2}"
                );
                let announced = ANNOUNCED.with_borrow(Vec::clone);
                for (i, _) in storage.iter().enumerate().filter(|&(_, &b)| b != 0xA5) {
                    let at = to.mem.addr() + i;
                    assert!(announced.iter().any(|&(lo, hi)| lo <= at && at < hi));
                }
                // another texel size than the image's: nothing
                assert_eq!(plan_rows(&to, bpb * 2, asked, &mut rows), (0, 0));
            }
        }
    }
}
