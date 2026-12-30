// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The format plan against what the C tables answered for every NVN format (tests/data/nvn_formats.tsv,
// written from vka_tex.c fmt_ent_of / srgb_twin, nvn_tex.c fmt_of and vka_bcn_fallback.c) and every VkFormat
// (tests/data/vk_formats.tsv: srgb_twin, raw_unorm_twin, vl_bytes), and its rules
// for every format against devices that can do all, nothing, or all but one thing.

use rt_texture::format::{
    FEAT_DEPTH_STENCIL_ATTACHMENT, FEAT_SAMPLED_IMAGE, FEAT_TRANSFER_DST, bcn_decoded, nvn_block,
    nvn_vk, srgb_twin, vk,
};
use rt_texture::format::{raw_unorm_twin, texel_bytes};
use rt_texture::{PnFormatPlan, PnTexDecode, plan};

const ALL: u32 = FEAT_SAMPLED_IMAGE | FEAT_TRANSFER_DST | FEAT_DEPTH_STENCIL_ATTACHMENT;

struct Row {
    nvn: i32,
    v: [i64; 11],
}

fn rows() -> Vec<Row> {
    let t = include_str!("data/nvn_formats.tsv");
    t.lines()
        .skip(1)
        .map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            assert_eq!(c.len(), 12, "{l}");
            let nvn = i32::from_str_radix(c[0].trim_start_matches("0x"), 16).unwrap();
            let mut v = [0i64; 11];
            for (k, x) in c[1..].iter().enumerate() {
                v[k] = x.parse().unwrap();
            }
            Row { nvn, v }
        })
        .collect()
}

#[test]
fn tables_answer_what_the_c_tables_answered() {
    let rows = rows();
    assert_eq!(rows.len(), 156);
    for f in 0..0x100 {
        let row = rows.iter().find(|r| r.nvn == f);
        let (v, kind, srgb) = nvn_vk(f);
        let (bpb, bw, bh) = nvn_block(f);
        let bc = bcn_decoded(f).unwrap_or((0, 0, 0, 0));
        let got = [
            v as i64,
            kind as i64,
            srgb as i64,
            if srgb != 0 { srgb_twin(v) } else { v } as i64,
            bpb as i64,
            bw as i64,
            bh as i64,
            bc.0 as i64,
            bc.1 as i64,
            bc.2 as i64,
            bc.3 as i64,
        ];
        match row {
            Some(r) => assert_eq!(got, r.v, "NVN format {f:#x}"),
            None => assert_eq!(
                (v, bpb, bc.0),
                (vk::UNDEFINED, 0, 0),
                "NVN format {f:#x} has no row"
            ),
        }
    }
}

#[test]
fn a_device_with_every_feature_takes_every_known_format_natively() {
    for r in rows() {
        let p = plan(r.nvn, false, |_| ALL);
        if r.v[0] == 0 || r.v[4] == 0 {
            assert!(p.is_err(), "{:#x}", r.nvn);
            continue;
        }
        let p = p.unwrap();
        assert_eq!(
            p,
            PnFormatPlan {
                vk: r.v[0] as i32,
                view: r.v[3] as i32,
                kind: r.v[1] as u8,
                srgb: r.v[2] as u8,
                bpb: r.v[4] as u8,
                bw: r.v[5] as u8,
                bh: r.v[6] as u8,
                decode: PnTexDecode::Native
            },
            "{:#x}",
            r.nvn
        );
    }
}

#[test]
fn bcn_is_decoded_when_the_profile_or_the_device_says_so() {
    for r in rows()
        .into_iter()
        .filter(|r| (0x41..=0x50).contains(&r.nvn))
    {
        let want = PnFormatPlan {
            vk: r.v[7] as i32,
            view: r.v[8] as i32,
            kind: r.v[1] as u8,
            srgb: r.v[9] as u8,
            bpb: r.v[10] as u8,
            bw: 1,
            bh: 1,
            decode: PnTexDecode::CpuBcn,
        };
        assert_eq!(
            plan(r.nvn, true, |_| ALL),
            Ok(want),
            "profile: {:#x}",
            r.nvn
        );
        let no_bcn = |v: i32| if (131..=146).contains(&v) { 0 } else { ALL };
        assert_eq!(plan(r.nvn, false, no_bcn), Ok(want), "device: {:#x}", r.nvn);
        let copy_only = |v: i32| {
            if (131..=146).contains(&v) {
                FEAT_TRANSFER_DST
            } else {
                ALL
            }
        };
        assert_eq!(
            plan(r.nvn, false, copy_only),
            Ok(want),
            "copy only: {:#x}",
            r.nvn
        );
        // the decoded format needs either feature; with neither the native format is tried
        assert_eq!(
            plan(r.nvn, true, |v| if v == want.vk { 0 } else { ALL }).map(|p| p.decode),
            Ok(PnTexDecode::Native)
        );
    }
}

#[test]
fn a_24_bit_depth_format_without_attachment_support_is_32_bit() {
    let no_d24 = |v: i32| {
        if v == vk::D24_UNORM_S8_UINT || v == vk::X8_D24_UNORM_PACK32 {
            FEAT_SAMPLED_IMAGE
        } else {
            ALL
        }
    };
    assert_eq!(
        plan(0x35, false, no_d24).unwrap().vk,
        vk::D32_SFLOAT_S8_UINT
    );
    assert_eq!(plan(0x33, false, no_d24).unwrap().vk, vk::D32_SFLOAT);
    assert_eq!(
        plan(0x35, false, |_| ALL).unwrap().vk,
        vk::D24_UNORM_S8_UINT
    );
}

#[test]
fn a_format_the_device_can_neither_copy_into_nor_sample_has_no_plan() {
    for r in rows() {
        assert_eq!(
            plan(r.nvn, false, |_| FEAT_DEPTH_STENCIL_ATTACHMENT),
            Err(r.v[0] as i32),
            "{:#x}",
            r.nvn
        );
    }
    assert_eq!(
        plan(0x25, false, |_| FEAT_SAMPLED_IMAGE).unwrap().vk,
        vk::R8G8B8A8_UNORM,
        "either feature is enough"
    );
    assert_eq!(
        plan(0x99, false, |_| FEAT_TRANSFER_DST).unwrap().view,
        vk::B8G8R8A8_UNORM
    );
    assert_eq!(plan(0x9B, false, |_| ALL).unwrap().view, vk::B8G8R8A8_SRGB);
}

#[test]
fn twins_and_texel_bytes_answer_what_the_c_functions_answered() {
    let t = include_str!("data/vk_formats.tsv");
    let mut n = 0;
    for l in t.lines().skip(1) {
        let c: Vec<i32> = l.split('\t').map(|x| x.parse().unwrap()).collect();
        let is_astc_srgb = (vk::ASTC_4X4_UNORM_BLOCK..=vk::ASTC_12X12_SRGB_BLOCK).contains(&c[0])
            && ((c[0] - vk::ASTC_4X4_UNORM_BLOCK) & 1) == 1;
        // The C snapshot omitted the reverse BCn mappings and the packed
        // forward mapping, and was off by one for sRGB ASTC.
        let expected = if is_astc_srgb || matches!(c[0], 132 | 134 | 136 | 138 | 146) {
            [c[0], c[0] - 1, c[3]]
        } else if c[0] == vk::A8B8G8R8_UNORM_PACK32 {
            [vk::A8B8G8R8_SRGB_PACK32, c[2], c[3]]
        } else {
            [c[1], c[2], c[3]]
        };
        assert_eq!(
            [
                srgb_twin(c[0]),
                raw_unorm_twin(c[0]),
                texel_bytes(c[0]) as i32
            ],
            expected,
            "VkFormat {}",
            c[0]
        );
        n += 1;
    }
    assert_eq!(n, 264);
}

#[test]
fn d16_arrays_go_uncompressed_only_where_the_driver_needs_it() {
    use rt_texture::format::d16_array_no_compression as rule;
    let (sampled, depth) = (0x4, 0x20);
    let both = sampled | depth;
    assert!(rule(true, vk::D16_UNORM, 4, both));
    assert!(rule(true, vk::D16_UNORM, 2, both | 0x3));
    assert!(!rule(false, vk::D16_UNORM, 4, both));
    assert!(!rule(true, vk::D16_UNORM, 1, both));
    assert!(!rule(true, vk::D16_UNORM, 4, sampled));
    assert!(!rule(true, vk::D16_UNORM, 4, depth));
    for fmt in [
        vk::D32_SFLOAT,
        vk::X8_D24_UNORM_PACK32,
        vk::D24_UNORM_S8_UINT,
    ] {
        assert!(!rule(true, fmt, 4, both), "VkFormat {fmt}");
    }
}

#[test]
fn rgba8ui_goes_uncompressed_by_the_driver_or_the_switch() {
    use rt_texture::format::rgba8ui_no_compression as rule;
    // VkFormat 41 is R8G8B8A8_UINT; -1 is the switch while it is unset
    assert!(rule(-1, true, 41));
    assert!(!rule(-1, false, 41));
    assert!(rule(1, false, 41));
    assert!(!rule(0, true, 41));
    // R8G8B8A8_UNORM, _SINT, _SRGB, R16G16_UINT, R32_UINT keep their compression whatever is set
    for fmt in [37, 42, 43, 81, 98] {
        assert!(!rule(-1, true, fmt), "VkFormat {fmt}");
        assert!(!rule(1, true, fmt), "VkFormat {fmt}");
    }
}

#[test]
fn rgb9e5_compression_guard_rules() {
    use rt_texture::format::needs_no_compression;

    // RGB9E5 with storage usage must disable lossless compression (direct or via EXTENDED_USAGE).
    assert!(needs_no_compression(
        vk::E5B9G9R9_UFLOAT_PACK32,
        true,
        false
    ));
    assert!(needs_no_compression(vk::E5B9G9R9_UFLOAT_PACK32, true, true));

    // R32_UINT storage with an RGB9E5 alias must disable lossless compression.
    assert!(needs_no_compression(vk::R32_UINT, true, true));

    // Non-storage images must keep compression enabled (even for RGB9E5 or with an alias flag).
    assert!(!needs_no_compression(
        vk::E5B9G9R9_UFLOAT_PACK32,
        false,
        false
    ));
    assert!(!needs_no_compression(
        vk::E5B9G9R9_UFLOAT_PACK32,
        false,
        true
    ));
    assert!(!needs_no_compression(vk::R32_UINT, false, true));
    assert!(!needs_no_compression(vk::R32_UINT, false, false));

    // Plain R32_UINT storage without an RGB9E5 alias keeps compression.
    assert!(!needs_no_compression(vk::R32_UINT, true, false));

    // Unrelated formats must produce zero false positives.
    for fmt in [
        vk::UNDEFINED,
        vk::R8G8B8A8_UNORM,
        vk::R8G8B8A8_SRGB,
        vk::B10G11R11_UFLOAT_PACK32,
        vk::A2B10G10R10_UNORM_PACK32,
        vk::R16G16B16A16_SFLOAT,
        vk::R32_SFLOAT,
        vk::D32_SFLOAT,
    ] {
        assert!(!needs_no_compression(fmt, true, true), "VkFormat {fmt}");
        assert!(!needs_no_compression(fmt, true, false), "VkFormat {fmt}");
        assert!(!needs_no_compression(fmt, false, true), "VkFormat {fmt}");
    }
}

#[test]
fn astc_twins_are_idempotent_and_round_trip() {
    for unorm in (vk::ASTC_4X4_UNORM_BLOCK..=vk::ASTC_12X12_SRGB_BLOCK).step_by(2) {
        let srgb = unorm + 1;
        assert_eq!(srgb_twin(unorm), srgb, "unorm={unorm}");
        assert_eq!(srgb_twin(srgb), srgb, "srgb={srgb} must be idempotent");
        assert_eq!(raw_unorm_twin(unorm), unorm, "unorm={unorm}");
        assert_eq!(raw_unorm_twin(srgb), unorm, "srgb={srgb} must map back");
    }
}

#[test]
fn bcn_astc_eligible_matrix() {
    use rt_texture::format::{
        PN_TEX_ASTC_FLAGS, PN_TEX_ASTC_FORMAT, PN_TEX_ASTC_NO_ASTC_CAP, PN_TEX_ASTC_OK,
        PN_TEX_ASTC_SAMPLES, PN_TEX_ASTC_SPARSE_POOL, PN_TEX_ASTC_TARGET, PN_TEX_ASTC_UNCOMP_ALIAS,
        PnBcnAstcReason, bcn_astc_eligible, bcn_astc_reason,
    };

    assert_eq!(PnTexDecode::GpuBcnToAstc as u8, 2);
    assert_eq!(PnBcnAstcReason::Ok as u32, PN_TEX_ASTC_OK);
    assert_eq!(PnBcnAstcReason::NoAstcCap as u32, PN_TEX_ASTC_NO_ASTC_CAP);
    assert_eq!(PnBcnAstcReason::Samples as u32, PN_TEX_ASTC_SAMPLES);
    assert_eq!(PnBcnAstcReason::SparsePool as u32, PN_TEX_ASTC_SPARSE_POOL);
    assert_eq!(
        PnBcnAstcReason::UncompAlias as u32,
        PN_TEX_ASTC_UNCOMP_ALIAS
    );
    assert_eq!(PnBcnAstcReason::Format as u32, PN_TEX_ASTC_FORMAT);
    assert_eq!(PnBcnAstcReason::Target as u32, PN_TEX_ASTC_TARGET);
    assert_eq!(PnBcnAstcReason::Flags as u32, PN_TEX_ASTC_FLAGS);

    // Accepted BC1, BC2, BC3, BC4-UNORM, BC5-UNORM, BC7 formats across supported targets.
    for fmt in [
        0x41, 0x42, 0x45, 0x46, 0x43, 0x47, 0x44, 0x48, 0x49, 0x4B, 0x4D, 0x4E,
    ] {
        for target in [0x1u32, 0x4, 0x8, 0x9] {
            assert!(
                bcn_astc_eligible(fmt, target, 0, 1, false, false, true),
                "fmt={fmt:#x} target={target}"
            );
            assert!(bcn_astc_eligible(fmt, target, 0, 0, false, false, true));
            assert_eq!(
                bcn_astc_reason(fmt, target, 0, 1, false, false, true),
                PnBcnAstcReason::Ok
            );
        }
    }

    // COMPRESSIBLE (0x8) is allowed for read-only BCn textures; non-blocking flags (0x80) also pass.
    assert!(bcn_astc_eligible(0x42, 0x1, 0x8, 1, false, false, true));
    assert_eq!(
        bcn_astc_reason(0x42, 0x1, 0x8, 1, false, false, true),
        PnBcnAstcReason::Ok
    );
    assert!(bcn_astc_eligible(0x42, 0x1, 0x80, 1, false, false, true));

    // Non-SPARSE textures in virtual pools are allowed (copied via nvn_sparse_copy).
    assert!(bcn_astc_eligible(0x42, 0x1, 0, 1, true, false, true));
    assert!(bcn_astc_eligible(0x42, 0x1, 0x8, 1, true, false, true));
    assert_eq!(
        bcn_astc_reason(0x42, 0x1, 0x8, 1, true, false, true),
        PnBcnAstcReason::Ok
    );

    // Rejected BC4/BC5 SNORM, BC6H, and unrelated formats return Format.
    for fmt in [0x4A, 0x4C, 0x4F, 0x50, 0x25, 0x26, 0x79, 0x00] {
        assert!(!bcn_astc_eligible(fmt, 0x1, 0, 1, false, false, true));
        assert_eq!(
            bcn_astc_reason(fmt, 0x1, 0, 1, false, false, true),
            PnBcnAstcReason::Format
        );
    }

    // Rejected targets: 1D, 3D, 1D_ARRAY, 2D_MS, 2D_MS_ARRAY, RECT, BUFFER return Target.
    for target in [0x0u32, 0x2, 0x3, 0x5, 0x6, 0x7, 0xA, 0xFF] {
        assert!(!bcn_astc_eligible(0x42, target, 0, 1, false, false, true));
        assert_eq!(
            bcn_astc_reason(0x42, target, 0, 1, false, false, true),
            PnBcnAstcReason::Target
        );
    }

    // Plain-pool SPARSE (0x20) and SPARSE | COMPRESSIBLE (0x28), and virtual-pool non-COMPRESSIBLE
    // SPARSE (0x20), are eligible. Virtual-pool SPARSE | COMPRESSIBLE (0x28) is rejected so
    // sparse_gpu() dense fallbacks never transcode GPU-written storage.
    assert!(bcn_astc_eligible(0x42, 0x1, 0x20, 1, false, false, true));
    assert_eq!(
        bcn_astc_reason(0x42, 0x1, 0x20, 1, false, false, true),
        PnBcnAstcReason::Ok
    );
    assert!(bcn_astc_eligible(0x42, 0x1, 0x20, 1, true, false, true));
    assert_eq!(
        bcn_astc_reason(0x42, 0x1, 0x20, 1, true, false, true),
        PnBcnAstcReason::Ok
    );
    assert!(bcn_astc_eligible(0x42, 0x1, 0x28, 1, false, false, true));
    assert_eq!(
        bcn_astc_reason(0x42, 0x1, 0x28, 1, false, false, true),
        PnBcnAstcReason::Ok
    );
    assert!(!bcn_astc_eligible(0x42, 0x1, 0x28, 1, true, false, true));
    assert_eq!(
        bcn_astc_reason(0x42, 0x1, 0x28, 1, true, false, true),
        PnBcnAstcReason::Flags
    );

    // Rejected flags: DISPLAY, VIDEO_DECODE, LINEAR, LINEAR_RENDER_TARGET return Flags.
    for flag in [0x1u32, 0x2, 0x10, 0x40] {
        assert!(!bcn_astc_eligible(0x42, 0x1, flag, 1, false, false, true));
        assert_eq!(
            bcn_astc_reason(0x42, 0x1, flag, 1, false, false, true),
            PnBcnAstcReason::Flags
        );
    }

    // IMAGE (0x4) is allowed in plain pools (lazy demote in vk_android) and rejected in virtual
    // pools, including SPARSE | IMAGE and SPARSE | COMPRESSIBLE | IMAGE combinations.
    assert!(bcn_astc_eligible(0x42, 0x1, 0x4, 1, false, false, true));
    assert_eq!(
        bcn_astc_reason(0x42, 0x1, 0x4, 1, false, false, true),
        PnBcnAstcReason::Ok
    );
    assert_eq!(
        bcn_astc_reason(0x42, 0x1, 0x20 | 0x4, 1, false, false, true),
        PnBcnAstcReason::Ok
    );
    assert_eq!(
        bcn_astc_reason(0x42, 0x1, 0x28 | 0x4, 1, false, false, true),
        PnBcnAstcReason::Ok
    );
    assert_eq!(
        bcn_astc_reason(0x42, 0x1, 0x4, 1, true, false, true),
        PnBcnAstcReason::Flags
    );
    assert_eq!(
        bcn_astc_reason(0x42, 0x1, 0x20 | 0x4, 1, true, false, true),
        PnBcnAstcReason::Flags
    );
    assert_eq!(
        bcn_astc_reason(0x42, 0x1, 0x28 | 0x4, 1, true, false, true),
        PnBcnAstcReason::Flags
    );
    assert_eq!(
        bcn_astc_reason(0x42, 0x1, 0x4, 1, false, true, true),
        PnBcnAstcReason::UncompAlias
    );
    assert_eq!(
        bcn_astc_reason(0x42, 0x1, 0x20, 1, false, true, true),
        PnBcnAstcReason::UncompAlias
    );

    // Rejected by multisample, uncompressed alias, or missing ASTC 4x4 support.
    assert!(!bcn_astc_eligible(0x42, 0x1, 0, 2, false, false, true));
    assert_eq!(
        bcn_astc_reason(0x42, 0x1, 0, 2, false, false, true),
        PnBcnAstcReason::Samples
    );
    assert!(!bcn_astc_eligible(0x42, 0x1, 0, 1, false, true, true));
    assert_eq!(
        bcn_astc_reason(0x42, 0x1, 0, 1, false, true, true),
        PnBcnAstcReason::UncompAlias
    );
    assert!(!bcn_astc_eligible(0x42, 0x1, 0, 1, false, false, false));
    assert_eq!(
        bcn_astc_reason(0x42, 0x1, 0, 1, false, false, false),
        PnBcnAstcReason::NoAstcCap
    );
}

#[test]
fn bcn_astc_skip_histograms_and_ffi() {
    use core::ffi::{CStr, c_char};
    use rt_texture::format::{
        PN_TEX_ASTC_FLAGS, PN_TEX_ASTC_FORMAT, PN_TEX_ASTC_NO_ASTC_CAP, PnBcnAstcReason,
        bcn_astc_skip_hist_reset, bcn_astc_skip_hist_summary, counted_bcn_astc_reason,
    };
    use rt_texture::{pn_tex_bcn_astc_hist_fmt, pn_tex_bcn_astc_hist_reset};

    let fmt_to_string = |cap: usize| -> (usize, String) {
        let mut buf = vec![0x5Au8 as c_char; cap];
        let n = unsafe { pn_tex_bcn_astc_hist_fmt(buf.as_mut_ptr(), cap) };
        assert!(n < cap, "n={n} cap={cap}");
        assert_eq!(buf[n], 0, "missing NUL terminator at {n}");
        let s = unsafe { CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap()
            .to_owned();
        assert_eq!(s.len(), n);
        (n, s)
    };

    // Start clean and verify empty summary and null/zero-cap safety.
    pn_tex_bcn_astc_hist_reset();
    assert_eq!(bcn_astc_skip_hist_summary(), "");
    assert_eq!(
        unsafe { pn_tex_bcn_astc_hist_fmt(core::ptr::null_mut(), 64) },
        0
    );
    let mut one = [0x7Fu8 as c_char; 1];
    assert_eq!(unsafe { pn_tex_bcn_astc_hist_fmt(one.as_mut_ptr(), 0) }, 0);
    assert_eq!(one[0], 0x7Fu8 as c_char, "cap==0 must not write");
    assert_eq!(fmt_to_string(1), (0, String::new()));
    assert_eq!(fmt_to_string(32), (0, String::new()));

    // Non-flag/non-format outcomes (Ok, NoAstcCap) do not populate the histograms.
    assert_eq!(
        counted_bcn_astc_reason(0x42, 0x1, 0, 1, false, false, true),
        PnBcnAstcReason::Ok
    );
    assert_eq!(
        counted_bcn_astc_reason(0x42, 0x1, 0, 1, false, false, false) as u32,
        PN_TEX_ASTC_NO_ASTC_CAP
    );
    assert_eq!(bcn_astc_skip_hist_summary(), "");

    // Flag-only section (plain vs vpool) and descending sort order.
    for _ in 0..3 {
        assert_eq!(
            counted_bcn_astc_reason(0x42, 0x1, 0x10, 1, false, false, true) as u32,
            PN_TEX_ASTC_FLAGS
        );
    }
    assert_eq!(
        counted_bcn_astc_reason(0x42, 0x1, 0x28, 1, true, false, true) as u32,
        PN_TEX_ASTC_FLAGS
    );
    assert_eq!(
        counted_bcn_astc_reason(0x42, 0x1, 0x10, 1, true, false, true) as u32,
        PN_TEX_ASTC_FLAGS
    );
    // Same flags (0x10) in plain vs vpool stay separate; ties sort by key ascending (plain < vpool).
    assert_eq!(
        bcn_astc_skip_hist_summary(),
        "flags: 0x10(plain)=3 0x10(vpool)=1 0x28(vpool)=1 (+0)"
    );

    // Format-only section including nvn_format == 0 (bit 32 keeps key non-zero).
    bcn_astc_skip_hist_reset();
    assert_eq!(
        counted_bcn_astc_reason(0x4c, 0x1, 0, 1, false, false, true) as u32,
        PN_TEX_ASTC_FORMAT
    );
    for _ in 0..2 {
        assert_eq!(
            counted_bcn_astc_reason(0x4a, 0x1, 0, 1, false, false, true) as u32,
            PN_TEX_ASTC_FORMAT
        );
    }
    for _ in 0..4 {
        assert_eq!(
            counted_bcn_astc_reason(0x00, 0x1, 0, 1, false, false, true) as u32,
            PN_TEX_ASTC_FORMAT
        );
    }
    assert_eq!(
        bcn_astc_skip_hist_summary(),
        "fmt: 0x0=4 0x4a=2 0x4c=1 (+0)"
    );

    // Combined sections + overflow (>8 distinct keys per histogram).
    pn_tex_bcn_astc_hist_reset();
    // 10 distinct flag keys (8 slots + 2 overflow); give key 0x10(plain) count 2 so it sorts first.
    let flag_cases: [(u32, bool); 10] = [
        (0x01, false),
        (0x02, false),
        (0x10, false),
        (0x40, false),
        (0x01, true),
        (0x02, true),
        (0x04, true),
        (0x10, true),
        (0x28, true),
        (0x40, true),
    ];
    for (flags, vpool) in flag_cases {
        assert_eq!(
            counted_bcn_astc_reason(0x42, 0x1, flags, 1, vpool, false, true) as u32,
            PN_TEX_ASTC_FLAGS
        );
    }
    assert_eq!(
        counted_bcn_astc_reason(0x42, 0x1, 0x10, 1, false, false, true) as u32,
        PN_TEX_ASTC_FLAGS
    );
    for fmt in [0x4A, 0x4C, 0x4F, 0x50, 0x51, 0x52, 0x53, 0x54, 0x25, 0x26] {
        assert_eq!(
            counted_bcn_astc_reason(fmt, 0x1, 0, 1, false, false, true) as u32,
            PN_TEX_ASTC_FORMAT
        );
    }
    assert_eq!(
        counted_bcn_astc_reason(0x4c, 0x1, 0, 1, false, false, true) as u32,
        PN_TEX_ASTC_FORMAT
    );

    let full = bcn_astc_skip_hist_summary();
    assert!(full.is_ascii(), "summary must be pure ASCII: {full}");
    assert!(full.starts_with("flags: 0x10(plain)=2 "), "{full}");
    assert!(full.contains("(+2); fmt: 0x4c=2 "), "{full}");
    assert!(full.ends_with(" (+2)"), "{full}");

    // C ABI exact fit and truncation.
    let (n_full, s_full) = fmt_to_string(full.len() + 1);
    assert_eq!(n_full, full.len());
    assert_eq!(s_full, full);

    let (n_trunc, s_trunc) = fmt_to_string(16);
    assert_eq!(n_trunc, 15);
    assert_eq!(s_trunc, &full[..15]);

    assert_eq!(fmt_to_string(1), (0, String::new()));

    // Final reset leaves global statics clean.
    pn_tex_bcn_astc_hist_reset();
    assert_eq!(fmt_to_string(64), (0, String::new()));
}

#[test]
fn bcn_astc_format_bpb_and_dispatch_plan() {
    use rt_texture::{PnAstcDispatchIn, bcn_astc_format_bpb, plan_astc_dispatch};

    for fmt in [0x41, 0x42, 0x45, 0x46, 0x49] {
        assert_eq!(bcn_astc_format_bpb(fmt), 8);
    }
    for fmt in [0x43, 0x44, 0x47, 0x48, 0x4B, 0x4D, 0x4E] {
        assert_eq!(bcn_astc_format_bpb(fmt), 16);
    }
    for fmt in [0x00, 0x25, 0x4A, 0x4C, 0x4F, 0x50] {
        assert_eq!(bcn_astc_format_bpb(fmt), 0);
    }

    // Path A (buffer) with offsets unaligned relative to sb_align=256.
    let in_a = PnAstcDispatchIn {
        nvn_format: 0x42,
        width: 16,
        height: 16,
        row_blocks: 4,
        src_off: 268,
        src_size: 128,
        dst_off: 544,
        sb_align: 256,
        is_img: false,
    };
    let plan_a = plan_astc_dispatch(&in_a).expect("valid Path A plan");
    assert_eq!(plan_a.src_base, 256);
    assert_eq!(plan_a.src_word_off, 3);
    assert_eq!(plan_a.src_range, 140);
    assert_eq!(plan_a.dst_base, 512);
    assert_eq!(plan_a.dst_block_off, 2);
    assert_eq!(plan_a.dst_range, 32 + 16 * 16);
    assert_eq!(plan_a.groups_x, 1);
    assert_eq!(plan_a.groups_y, 1);
    assert_eq!(plan_a.variant, 0);

    // Path B (storage image) with VK_WHOLE_SIZE and non-4x4-multiple dims.
    let in_b = PnAstcDispatchIn {
        nvn_format: 0x4D,
        width: 2,
        height: 2,
        row_blocks: 1,
        src_off: 68,
        src_size: u64::MAX,
        dst_off: 3, // ignored for Path B
        sb_align: 64,
        is_img: true,
    };
    let plan_b = plan_astc_dispatch(&in_b).expect("valid Path B plan");
    assert_eq!(plan_b.src_base, 64);
    assert_eq!(plan_b.src_word_off, 1);
    assert_eq!(plan_b.src_range, u64::MAX);
    assert_eq!(plan_b.dst_base, 0);
    assert_eq!(plan_b.dst_range, 0);
    assert_eq!(plan_b.dst_block_off, 0);
    assert_eq!(plan_b.groups_x, 1);
    assert_eq!(plan_b.groups_y, 1);
    assert_eq!(plan_b.variant, 1);

    // Zero sb_align defaults to 16; larger image spans multiple workgroups.
    let in_big = PnAstcDispatchIn {
        nvn_format: 0x44,
        width: 65,
        height: 33,
        row_blocks: 20,
        src_off: 20,
        src_size: 16 * (8 * 20 + 17),
        dst_off: 32,
        sb_align: 0,
        is_img: false,
    };
    let plan_big = plan_astc_dispatch(&in_big).expect("valid large plan");
    assert_eq!(plan_big.src_base, 16);
    assert_eq!(plan_big.src_word_off, 1);
    assert_eq!(plan_big.dst_base, 32);
    assert_eq!(plan_big.dst_block_off, 0);
    assert_eq!(plan_big.groups_x, 3);
    assert_eq!(plan_big.groups_y, 2);

    // Rejection cases.
    let bad_cases = [
        PnAstcDispatchIn {
            nvn_format: 0x4A,
            ..in_a
        },
        PnAstcDispatchIn {
            nvn_format: 0x4C,
            ..in_a
        },
        PnAstcDispatchIn { width: 0, ..in_a },
        PnAstcDispatchIn { height: 0, ..in_a },
        PnAstcDispatchIn {
            row_blocks: 0,
            ..in_a
        },
        PnAstcDispatchIn {
            row_blocks: 3,
            ..in_a
        },
        PnAstcDispatchIn {
            src_off: 266,
            ..in_a
        },
        PnAstcDispatchIn {
            src_size: 127,
            ..in_a
        },
        PnAstcDispatchIn {
            dst_off: 520,
            ..in_a
        },
        PnAstcDispatchIn {
            src_off: (u32::MAX as u64 + 1) * 4,
            sb_align: (u32::MAX as u64 + 2) * 4,
            ..in_a
        },
    ];
    for case in bad_cases {
        assert_eq!(plan_astc_dispatch(&case), None, "expected reject: {case:?}");
    }
}

#[test]
fn bcn_astc_bc4_bc5_dispatch_swizzle_and_sign_guard() {
    use rt_texture::{
        PnAstcDispatchIn, astc_compose_swizzle, astc_moves_channels, astc_view_sign_mismatch,
        plan_astc_dispatch, pn_tex_astc_swizzle, pn_tex_astc_view_sign_mismatch,
    };

    // BC4_UNORM (0x49, 8 bpb) Path A and Path B.
    let bc4_a = plan_astc_dispatch(&PnAstcDispatchIn {
        nvn_format: 0x49,
        width: 16,
        height: 16,
        row_blocks: 4,
        src_off: 0,
        src_size: 16 * 8,
        dst_off: 0,
        sb_align: 16,
        is_img: false,
    })
    .expect("BC4 Path A");
    assert_eq!(bc4_a.variant, 0);
    assert_eq!(bc4_a.dst_range, 16 * 16);

    let bc4_b = plan_astc_dispatch(&PnAstcDispatchIn {
        nvn_format: 0x49,
        width: 16,
        height: 16,
        row_blocks: 4,
        src_off: 0,
        src_size: 16 * 8,
        dst_off: 0,
        sb_align: 16,
        is_img: true,
    })
    .expect("BC4 Path B");
    assert_eq!(bc4_b.variant, 1);
    assert_eq!(bc4_b.dst_range, 0);

    // BC5_UNORM (0x4B, 16 bpb) Path A and Path B.
    let bc5_a = plan_astc_dispatch(&PnAstcDispatchIn {
        nvn_format: 0x4B,
        width: 16,
        height: 16,
        row_blocks: 4,
        src_off: 0,
        src_size: 16 * 16,
        dst_off: 0,
        sb_align: 16,
        is_img: false,
    })
    .expect("BC5 Path A");
    assert_eq!(bc5_a.variant, 0);
    assert_eq!(bc5_a.dst_range, 16 * 16);

    let bc5_b = plan_astc_dispatch(&PnAstcDispatchIn {
        nvn_format: 0x4B,
        width: 16,
        height: 16,
        row_blocks: 4,
        src_off: 0,
        src_size: 16 * 16,
        dst_off: 0,
        sb_align: 16,
        is_img: true,
    })
    .expect("BC5 Path B");
    assert_eq!(bc5_b.variant, 1);
    assert_eq!(bc5_b.dst_range, 0);

    // VkComponentSwizzle: 0=IDENTITY, 1=ZERO, 2=ONE, 3=R, 4=G, 5=B, 6=A.
    const ID: u8 = 0;
    const Z: u8 = 1;
    const O: u8 = 2;
    const R: u8 = 3;
    const G: u8 = 4;
    const B: u8 = 5;
    const A: u8 = 6;

    // BC4_UNORM base = [R, ZERO, ZERO, ONE].
    assert_eq!(astc_compose_swizzle(0x49, [ID, ID, ID, ID]), [R, Z, Z, O]);
    assert_eq!(astc_compose_swizzle(0x49, [R, R, R, O]), [R, R, R, O]);
    assert_eq!(astc_compose_swizzle(0x49, [G, B, A, R]), [Z, Z, O, R]);

    // BC5_UNORM base = [R, A, ZERO, ONE].
    assert_eq!(astc_compose_swizzle(0x4B, [ID, ID, ID, ID]), [R, A, Z, O]);
    assert_eq!(astc_compose_swizzle(0x4B, [G, R, O, Z]), [A, R, O, Z]);
    assert_eq!(astc_compose_swizzle(0x4B, [R, G, B, A]), [R, A, Z, O]);

    // Non-BC4/BC5 passthrough.
    assert_eq!(astc_compose_swizzle(0x42, [ID, G, B, A]), [ID, G, B, A]);
    assert_eq!(astc_compose_swizzle(0x4D, [R, G, B, O]), [R, G, B, O]);

    // Of all formats only BC5_UNORM has a channel elsewhere: BC4's R, and the constants, are where a blit finds them.
    let moved: Vec<i32> = (0..=0xff).filter(|f| astc_moves_channels(*f)).collect();
    assert_eq!(moved, [0x4B]);

    // Invalid swizzle values (> 6) pass through unchanged.
    assert_eq!(astc_compose_swizzle(0x49, [7, 8, 255, R]), [7, 8, 255, R]);
    assert_eq!(astc_compose_swizzle(0x4B, [9, G, 200, ID]), [9, A, 200, O]);

    // C ABI round-trip and null safety.
    let gs = [G, R, B, A];
    let mut os = [0u8; 4];
    assert!(unsafe { pn_tex_astc_swizzle(0x4B, gs.as_ptr(), os.as_mut_ptr()) });
    assert_eq!(os, [A, R, Z, O]);
    assert!(!unsafe { pn_tex_astc_swizzle(0x4B, core::ptr::null(), os.as_mut_ptr()) });
    assert!(!unsafe { pn_tex_astc_swizzle(0x4B, gs.as_ptr(), core::ptr::null_mut()) });

    // UNORM/SNORM reinterpret guard.
    assert!(astc_view_sign_mismatch(0x49, 0x4A));
    assert!(astc_view_sign_mismatch(0x4A, 0x49));
    assert!(astc_view_sign_mismatch(0x4B, 0x4C));
    assert!(astc_view_sign_mismatch(0x4C, 0x4B));
    assert!(pn_tex_astc_view_sign_mismatch(0x49, 0x4A));
    assert!(pn_tex_astc_view_sign_mismatch(0x4B, 0x4C));
    assert!(!astc_view_sign_mismatch(0x49, 0x49));
    assert!(!astc_view_sign_mismatch(0x4B, 0x4B));
    assert!(!astc_view_sign_mismatch(0x49, 0x4B));
    assert!(!astc_view_sign_mismatch(0x42, 0x46));
}

#[test]
fn astc_dispatch_checks_the_last_shader_access() {
    use rt_texture::{PnAstcDispatchIn, plan_astc_dispatch};
    let small = PnAstcDispatchIn {
        nvn_format: 0x41,
        width: 4,
        height: 4,
        row_blocks: 1,
        src_size: u64::MAX,
        ..Default::default()
    };
    let words_end = (u64::from(u32::MAX) + 1) * 4;
    let blocks_end = words_end * 4;
    for is_img in [false, true] {
        let last = PnAstcDispatchIn {
            is_img,
            sb_align: words_end,
            src_off: words_end - 8,
            ..small
        };
        assert_eq!(
            plan_astc_dispatch(&last).unwrap().src_word_off,
            u32::MAX - 1
        );
        for bad in [
            PnAstcDispatchIn {
                src_off: words_end - 4,
                ..last
            },
            PnAstcDispatchIn {
                height: 5,
                row_blocks: u32::MAX,
                ..small
            },
            PnAstcDispatchIn {
                height: u32::MAX,
                ..small
            },
            PnAstcDispatchIn {
                src_off: u64::MAX - 3,
                ..small
            },
            PnAstcDispatchIn {
                src_off: 8,
                src_size: u64::MAX - 1,
                ..small
            },
        ] {
            assert_eq!(
                plan_astc_dispatch(&PnAstcDispatchIn { is_img, ..bad }),
                None
            );
        }
    }
    let last = PnAstcDispatchIn {
        dst_off: blocks_end - 16,
        sb_align: blocks_end,
        ..small
    };
    assert_eq!(plan_astc_dispatch(&last).unwrap().dst_block_off, u32::MAX);
    assert_eq!(
        plan_astc_dispatch(&PnAstcDispatchIn { height: 5, ..last }),
        None
    );
    assert_eq!(
        plan_astc_dispatch(&PnAstcDispatchIn {
            dst_off: u64::MAX - 15,
            ..small
        }),
        None
    );
}

#[test]
fn view_size_index_keeps_packed_extensions_separate_from_core_formats() {
    for format in [vk::A4B4G4R4_UNORM_PACK16, vk::A1B5G5R5_UNORM_PACK16] {
        assert_eq!(texel_bytes(format), 2);
        assert_eq!(texel_bytes(format - 1), 0);
        assert_eq!(texel_bytes(format + 1), 0);
    }
    for format in [i32::MIN, -1, vk::ASTC_12X12_SRGB_BLOCK + 1, i32::MAX] {
        assert_eq!(texel_bytes(format), 0);
    }
}

#[test]
fn packed_and_compressed_twins_round_trip_without_changing_the_layout() {
    use vk::*;
    for (linear, srgb) in [
        (A8B8G8R8_UNORM_PACK32, A8B8G8R8_SRGB_PACK32),
        (BC1_RGB_UNORM_BLOCK, BC1_RGB_SRGB_BLOCK),
        (BC1_RGBA_UNORM_BLOCK, BC1_RGBA_SRGB_BLOCK),
        (BC2_UNORM_BLOCK, BC2_SRGB_BLOCK),
        (BC3_UNORM_BLOCK, BC3_SRGB_BLOCK),
        (BC7_UNORM_BLOCK, BC7_SRGB_BLOCK),
    ] {
        assert_eq!(srgb_twin(linear), srgb);
        assert_eq!(raw_unorm_twin(srgb), linear);
        assert_eq!(srgb_twin(srgb), srgb);
        assert_eq!(raw_unorm_twin(linear), linear);
    }
}
