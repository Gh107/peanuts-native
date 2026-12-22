// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Wave 19C regression tests covering BC4/BC5 UNORM ASTC eligibility, SNORM exclusion,
//! writeback planning edge cases, and the per-address demote blacklist transition contract
//! mirrored from `engine/gfx/vk_android/vka_tex.c`.

use rt_texture::astc_state::{
    FEAT_BLIT_DST, FEAT_BLIT_SRC, FEAT_SAMPLED_IMAGE, FEAT_STORAGE_IMAGE,
};
use rt_texture::format::{
    PN_TEX_ASTC_FLAGS, PN_TEX_ASTC_FORMAT, PN_TEX_ASTC_OK, PnBcnAstcReason, astc_compose_swizzle,
    astc_view_sign_mismatch, bcn_astc_eligible, bcn_astc_format_bpb, bcn_astc_reason,
    bcn_astc_skip_hist_reset, bcn_astc_skip_hist_summary,
};
use rt_texture::{
    ASTC_BL_CAP, PN_TEX_ASTC_SKIP_BL, PnAstcDemotePlanIn, PnAstcDemotePreserve, PnB2tMirrorIn,
    PnB2tSkipReason, PnMirrorMipIn, PnTiledWbGroupPlan, PnTiledWbKindIn, PnTiledWbLevelPlan,
    PnTiledWbPlanIn, USAGE_STORAGE, USAGE_TRANSFER_DST, USAGE_TRANSFER_SRC, mirror_mip_ok,
    plan_b2t_mirror, plan_tiled_wb, pn_tex_astc_bl_add, pn_tex_astc_bl_has, pn_tex_astc_bl_reset,
    pn_tex_astc_demote_plan, pn_tex_astc_note_ok, pn_tex_astc_note_skip, pn_tex_astc_summary_due,
    pn_tex_bcn_astc_reason, pn_tex_wb_free, pn_tex_wb_new, pn_tex_wb_queue_cancel,
    pn_tex_wb_queue_drain, pn_tex_wb_queue_push, tiled_wb_kind,
};

const NVN_BC4_UNORM: i32 = 0x49;
const NVN_BC4_SNORM: i32 = 0x4A;
const NVN_BC5_UNORM: i32 = 0x4B;
const NVN_BC5_SNORM: i32 = 0x4C;
const NVN_BC6H_UF16: i32 = 0x4F;
const NVN_BC6H_SF16: i32 = 0x50;

const FLAG_IMAGE: u32 = 0x4;
const FLAG_COMPRESSIBLE: u32 = 0x8;
const FLAG_LINEAR: u32 = 0x10;
const FLAG_SPARSE: u32 = 0x20;
const FLAG_LINEAR_RT: u32 = 0x40;

#[test]
fn bc4_bc5_unorm_flag_and_pool_eligibility_matrix() {
    for (fmt, bpb) in [(NVN_BC4_UNORM, 8), (NVN_BC5_UNORM, 16)] {
        assert_eq!(bcn_astc_format_bpb(fmt), bpb, "fmt={fmt:#x}");
        for target in [0x1u32, 0x4, 0x8, 0x9] {
            // Plain pool allows none, COMPRESSIBLE, IMAGE, SPARSE, and their combinations.
            for flags in [
                0u32,
                FLAG_COMPRESSIBLE,
                FLAG_IMAGE,
                FLAG_SPARSE,
                FLAG_SPARSE | FLAG_COMPRESSIBLE,
                FLAG_SPARSE | FLAG_IMAGE,
                FLAG_SPARSE | FLAG_COMPRESSIBLE | FLAG_IMAGE,
            ] {
                assert_eq!(
                    bcn_astc_reason(fmt, target, flags, 1, false, false, true),
                    PnBcnAstcReason::Ok,
                    "plain fmt={fmt:#x} target={target} flags={flags:#x}"
                );
                assert!(bcn_astc_eligible(fmt, target, flags, 1, false, false, true));
            }

            // Virtual pool allows non-COMPRESSIBLE SPARSE and plain flags, rejects IMAGE and
            // SPARSE|COMPRESSIBLE so sparse_gpu() dense fallbacks never transcode GPU-written data.
            for flags in [0u32, FLAG_COMPRESSIBLE, FLAG_SPARSE] {
                assert_eq!(
                    bcn_astc_reason(fmt, target, flags, 1, true, false, true),
                    PnBcnAstcReason::Ok,
                    "vpool accept fmt={fmt:#x} target={target} flags={flags:#x}"
                );
            }
            for flags in [
                FLAG_IMAGE,
                FLAG_SPARSE | FLAG_IMAGE,
                FLAG_SPARSE | FLAG_COMPRESSIBLE,
                FLAG_SPARSE | FLAG_COMPRESSIBLE | FLAG_IMAGE,
                FLAG_LINEAR,
                FLAG_LINEAR_RT,
            ] {
                assert_eq!(
                    pn_tex_bcn_astc_reason(fmt, target, flags, 1, true, false, true),
                    PN_TEX_ASTC_FLAGS,
                    "vpool reject fmt={fmt:#x} target={target} flags={flags:#x}"
                );
            }
        }
    }
}

#[test]
fn bc4_bc5_snorm_and_bc6h_excluded_across_all_targets_and_recorded() {
    bcn_astc_skip_hist_reset();
    for fmt in [NVN_BC4_SNORM, NVN_BC5_SNORM, NVN_BC6H_UF16, NVN_BC6H_SF16] {
        assert_eq!(bcn_astc_format_bpb(fmt), 0, "fmt={fmt:#x}");
        for target in [0x1u32, 0x4, 0x8, 0x9] {
            assert!(!bcn_astc_eligible(fmt, target, 0, 1, false, false, true));
            assert_eq!(
                pn_tex_bcn_astc_reason(fmt, target, 0, 1, false, false, true),
                PN_TEX_ASTC_FORMAT,
                "fmt={fmt:#x} target={target}"
            );
        }
    }
    let summary = bcn_astc_skip_hist_summary();
    assert!(summary.contains("0x4a=4"), "{summary}");
    assert!(summary.contains("0x4c=4"), "{summary}");
    assert!(summary.contains("0x4f=4"), "{summary}");
    assert!(summary.contains("0x50=4"), "{summary}");
    bcn_astc_skip_hist_reset();
}

#[test]
fn bcn_astc_reason_precedence_and_swizzle_sign_invariants() {
    // Precedence: NoAstcCap > Samples > UncompAlias > Format > Target > Flags.
    assert_eq!(
        bcn_astc_reason(NVN_BC4_SNORM, 0x2, FLAG_LINEAR, 4, true, true, false),
        PnBcnAstcReason::NoAstcCap
    );
    assert_eq!(
        bcn_astc_reason(NVN_BC4_SNORM, 0x2, FLAG_LINEAR, 4, true, true, true),
        PnBcnAstcReason::Samples
    );
    assert_eq!(
        bcn_astc_reason(NVN_BC4_SNORM, 0x2, FLAG_LINEAR, 1, true, true, true),
        PnBcnAstcReason::UncompAlias
    );
    assert_eq!(
        bcn_astc_reason(NVN_BC4_SNORM, 0x2, FLAG_LINEAR, 1, true, false, true),
        PnBcnAstcReason::Format
    );
    assert_eq!(
        bcn_astc_reason(NVN_BC4_UNORM, 0x2, FLAG_LINEAR, 1, true, false, true),
        PnBcnAstcReason::Target
    );
    assert_eq!(
        bcn_astc_reason(NVN_BC4_UNORM, 0x1, FLAG_LINEAR, 1, false, false, true),
        PnBcnAstcReason::Flags
    );
    assert_eq!(
        pn_tex_bcn_astc_reason(NVN_BC5_UNORM, 0x1, 0, 1, false, false, true),
        PN_TEX_ASTC_OK
    );

    // BC4/BC5 canonical swizzles map RGB channels to [R,0,0,1] and [R,A,0,1].
    const ID: u8 = 0;
    const Z: u8 = 1;
    const O: u8 = 2;
    const R: u8 = 3;
    const G: u8 = 4;
    const B: u8 = 5;
    const A: u8 = 6;
    assert_eq!(astc_compose_swizzle(NVN_BC4_UNORM, [ID; 4]), [R, Z, Z, O]);
    assert_eq!(astc_compose_swizzle(NVN_BC5_UNORM, [ID; 4]), [R, A, Z, O]);
    assert_eq!(
        astc_compose_swizzle(NVN_BC5_UNORM, [G, R, B, A]),
        [A, R, Z, O]
    );
    // SNORM formats are not transcoded, so swizzle passes through unchanged.
    assert_eq!(
        astc_compose_swizzle(NVN_BC4_SNORM, [ID, G, B, A]),
        [ID, G, B, A]
    );
    assert_eq!(
        astc_compose_swizzle(NVN_BC5_SNORM, [ID, G, B, A]),
        [ID, G, B, A]
    );

    // Symmetric UNORM/SNORM reinterpret guard.
    assert!(astc_view_sign_mismatch(NVN_BC4_UNORM, NVN_BC4_SNORM));
    assert!(astc_view_sign_mismatch(NVN_BC4_SNORM, NVN_BC4_UNORM));
    assert!(astc_view_sign_mismatch(NVN_BC5_UNORM, NVN_BC5_SNORM));
    assert!(astc_view_sign_mismatch(NVN_BC5_SNORM, NVN_BC5_UNORM));
    assert!(!astc_view_sign_mismatch(NVN_BC4_UNORM, NVN_BC5_UNORM));
    assert!(!astc_view_sign_mismatch(NVN_BC4_UNORM, NVN_BC4_UNORM));
    assert!(!astc_view_sign_mismatch(NVN_BC5_UNORM, NVN_BC5_UNORM));
}

#[test]
fn writeback_planning_rejects_astc_and_image_demote_cases() {
    // Tiled write-back rejects BCn (including BC4/BC5), 4x4 block layouts, and IMAGE textures.
    let base_wb = PnTiledWbKindIn {
        track: true,
        tf: false,
        tf_key: false,
        has_mem: true,
        samples: 1,
        layers: 1,
        target: 0x1,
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
        pool_flags: 0x4,
    };
    assert!(tiled_wb_kind(&base_wb));
    assert!(!tiled_wb_kind(&PnTiledWbKindIn {
        is_bcn_nvn: true,
        ..base_wb
    }));
    assert!(!tiled_wb_kind(&PnTiledWbKindIn {
        tex_flags: FLAG_IMAGE,
        ..base_wb
    }));
    assert!(!tiled_wb_kind(&PnTiledWbKindIn {
        bw: 4,
        bh: 4,
        bpb: 8,
        ..base_wb
    }));

    // Empty level list produces an invalid plan with zero miss_mask.
    let cfg = PnTiledWbPlanIn {
        im_bpb: 4,
        storage_size: 4096,
        sb_align: 256,
        sb_range: 4096,
        max_wg_x: 65535,
        is_switch2: 0,
    };
    let mut out_lv = [PnTiledWbLevelPlan::default(); 4];
    let mut out_gp = [PnTiledWbGroupPlan::default(); 4];
    let empty = plan_tiled_wb(&cfg, &[], &mut out_lv, &mut out_gp);
    assert!(!empty.valid);
    assert_eq!(empty.n_levels, 0);
    assert_eq!(empty.n_groups, 0);
    assert_eq!(empty.miss_mask, 0);

    // B2T mirror: BC4 (8 bpb) and BC5 (16 bpb) succeed when not ASTC-transcoded, and reject
    // immediately with AstcTranscode when transcoded.
    let b2t_bc4 = PnB2tMirrorIn {
        has_sbuf: true,
        has_im_and_tex: true,
        is_child: false,
        astc_transcode: false,
        has_storage: true,
        samples: 1,
        fmt_kind: 0,
        tex_flags: 0,
        target: 0x1,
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
        src_off: 0,
        src_span: 128,
        sb_align: 256,
        sb_range: 4096,
        max_wg_x: 65535,
        is_switch2: 0,
        addr_ok: true,
        dst_off: 0,
    };
    assert_eq!(plan_b2t_mirror(&b2t_bc4).reason, PnB2tSkipReason::Ok);
    assert_eq!(
        plan_b2t_mirror(&PnB2tMirrorIn {
            astc_transcode: true,
            ..b2t_bc4
        })
        .reason,
        PnB2tSkipReason::AstcTranscode
    );
    let b2t_bc5 = PnB2tMirrorIn {
        bpb: 16,
        ibpb: 16,
        row_bytes: 64,
        src_row: 64,
        src_span: 256,
        ..b2t_bc4
    };
    assert_eq!(plan_b2t_mirror(&b2t_bc5).reason, PnB2tSkipReason::Ok);
    assert_eq!(
        plan_b2t_mirror(&PnB2tMirrorIn {
            astc_transcode: true,
            ..b2t_bc5
        })
        .reason,
        PnB2tSkipReason::AstcTranscode
    );

    // Mip mirror: non-4x4-aligned mip tails (1x1, 2x2, 3x3, 5x4) are rejected when
    // astc_transcode=true, and IMAGE-flagged textures are always rejected.
    let base_mip = PnMirrorMipIn {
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
        target: 0x1,
        levels: 6,
        lv: 4,
        tex_flags: 0,
        width: 64,
        height: 64,
        layer0: 0,
        xoffset: 0,
        yoffset: 0,
        zoffset: 0,
        r_width: 4,
        r_height: 4,
        r_depth: 1,
        sp_all: false,
        astc_transcode: true,
    };
    assert_eq!(mirror_mip_ok(&base_mip), Some((0, 1)));
    for (w, h) in [(1i32, 1i32), (2, 2), (3, 3), (5, 4)] {
        assert_eq!(
            mirror_mip_ok(&PnMirrorMipIn {
                r_width: w,
                r_height: h,
                ..base_mip
            }),
            None,
            "astc mip tail {w}x{h} must be rejected"
        );
    }
    assert_eq!(
        mirror_mip_ok(&PnMirrorMipIn {
            tex_flags: FLAG_IMAGE,
            ..base_mip
        }),
        None
    );

    // Write-back queue cancel-then-repush preserves FIFO order of surviving entries.
    let q = pn_tex_wb_new();
    assert!(!q.is_null());
    unsafe {
        assert!(pn_tex_wb_queue_push(q, 100));
        assert!(pn_tex_wb_queue_push(q, 200));
        assert!(pn_tex_wb_queue_push(q, 300));
        assert!(pn_tex_wb_queue_cancel(q, 200));
        assert!(pn_tex_wb_queue_push(q, 200));
        let mut out = [0u64; 3];
        assert_eq!(pn_tex_wb_queue_drain(q, out.as_mut_ptr(), out.len()), 3);
        assert_eq!(out, [100, 300, 200]);
        pn_tex_wb_free(q);
    }
}

#[test]
fn demote_blacklist_ffi_transitions_and_vka_tex_contract() {
    // Verify the img_create_no_astc helper remains present in vka_tex.c.
    let vka_tex = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../engine/gfx/vk_android/vka_tex.c"),
    )
    .expect("read vka_tex.c");
    assert!(
        vka_tex.contains("static vka_img *img_create_no_astc("),
        "img_create_no_astc helper missing in vka_tex.c"
    );

    // Exercise every state transition of the real Rust FFI blacklist at ASTC_BL_CAP.
    pn_tex_astc_bl_reset();
    assert!(!pn_tex_astc_bl_has(0));
    assert!(!pn_tex_astc_bl_has(0x1000));

    // NULL address is a no-op.
    assert!(!pn_tex_astc_bl_add(0));
    assert!(!pn_tex_astc_bl_has(0));

    // Duplicate addresses are idempotent and do not consume capacity.
    assert!(!pn_tex_astc_bl_add(0x1000));
    assert!(pn_tex_astc_bl_has(0x1000));
    assert!(!pn_tex_astc_bl_has(0x2000));
    assert!(!pn_tex_astc_bl_add(0x1000));

    // Fill remaining slots -> transitions to fail-closed full state exactly once.
    for i in 1..(ASTC_BL_CAP - 1) as u64 {
        assert!(!pn_tex_astc_bl_add(0x1000 + i * 0x100));
    }
    assert!(pn_tex_astc_bl_add(
        0x1000 + (ASTC_BL_CAP - 1) as u64 * 0x100
    ));

    // Once full, every address (even unseen or 0) reports blacklisted, and add() returns false.
    assert!(pn_tex_astc_bl_has(0));
    assert!(pn_tex_astc_bl_has(0xDEAD_BEEF));
    assert!(!pn_tex_astc_bl_add(0xDEAD_BEEF));
    pn_tex_astc_bl_reset();
}

#[test]
fn demote_plan_and_telemetry_ffi_contract() {
    unsafe {
        assert_eq!(
            pn_tex_astc_demote_plan(core::ptr::null()),
            PnAstcDemotePreserve::ClearZero
        );
        let blit = PnAstcDemotePlanIn {
            gpu_owned: true,
            old_inited: true,
            has_cb: true,
            src_feats: FEAT_BLIT_SRC,
            dst_feats: FEAT_BLIT_DST,
            src_usage: USAGE_TRANSFER_SRC,
            dst_usage: USAGE_TRANSFER_DST,
            dst_kind: 0,
            compute_fallback_ok: false,
        };
        assert_eq!(
            pn_tex_astc_demote_plan(&blit),
            PnAstcDemotePreserve::BlitImage
        );
        let compute = PnAstcDemotePlanIn {
            src_feats: FEAT_SAMPLED_IMAGE,
            dst_feats: FEAT_STORAGE_IMAGE,
            dst_usage: USAGE_STORAGE,
            compute_fallback_ok: true,
            ..blit
        };
        assert_eq!(
            pn_tex_astc_demote_plan(&compute),
            PnAstcDemotePreserve::ComputeDecode
        );

        let mut buf = [0i8; 256];
        for _ in 0..63 {
            pn_tex_astc_note_skip(PN_TEX_ASTC_SKIP_BL);
        }
        pn_tex_astc_note_ok(true, 1_048_576);
        assert!(pn_tex_astc_summary_due(buf.as_mut_ptr(), buf.len()));
        let s = core::ffi::CStr::from_ptr(buf.as_ptr())
            .to_str()
            .expect("utf8 summary");
        assert!(s.contains("ok=1 (vpool=1, saved 1.0 MiB)"), "{s}");
        assert!(s.contains("bl=63"), "{s}");
        assert!(!pn_tex_astc_summary_due(buf.as_mut_ptr(), buf.len()));
    }
}
