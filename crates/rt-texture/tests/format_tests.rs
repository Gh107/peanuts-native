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
        assert_eq!(
            [
                srgb_twin(c[0]),
                raw_unorm_twin(c[0]),
                texel_bytes(c[0]) as i32
            ],
            [c[1], c[2], c[3]],
            "VkFormat {}",
            c[0]
        );
        n += 1;
    }
    assert_eq!(n, 264);
}

#[test]
fn the_cpu_decode_formats_are_the_decoders_targets() {
    use rt_gpu_hal::{PnBcnTargetFormat as T, bcn_format_info};
    for f in -1..0x100 {
        let want = bcn_format_info(f).map(|i| {
            let (img, view) = match i.target_format {
                T::Rgba8Srgb => (vk::R8G8B8A8_UNORM, vk::R8G8B8A8_SRGB),
                T::R8Unorm => (vk::R8_UNORM, vk::R8_UNORM),
                T::R8Snorm => (vk::R8_SNORM, vk::R8_SNORM),
                T::Rg8Unorm => (vk::R8G8_UNORM, vk::R8G8_UNORM),
                T::Rg8Snorm => (vk::R8G8_SNORM, vk::R8G8_SNORM),
                T::Rgba16Sfloat => (vk::R16G16B16A16_SFLOAT, vk::R16G16B16A16_SFLOAT),
                T::Rgba8Unorm => (vk::R8G8B8A8_UNORM, vk::R8G8B8A8_UNORM),
            };
            (img, view, i.is_srgb as u8, i.bytes_per_pixel)
        });
        assert_eq!(bcn_decoded(f), want, "NVN format {f:#x}");
    }
}

#[test]
fn depth_float_makes_24_bit_depth_its_float_twin_on_a_device_that_has_it() {
    use rt_texture::format::depth_feats;
    let float = |v| depth_feats(v, ALL, true);
    assert_eq!(plan(0x35, false, float).unwrap().vk, vk::D32_SFLOAT_S8_UINT);
    assert_eq!(
        plan(0x33, false, float).unwrap().vk,
        vk::X8_D24_UNORM_PACK32,
        "X8D24 stays"
    );
    assert_eq!(
        plan(0x36, false, float).unwrap().vk,
        vk::D32_SFLOAT_S8_UINT,
        "a float one stays"
    );
    assert_eq!(
        plan(0x35, false, |v| depth_feats(v, ALL, false))
            .unwrap()
            .vk,
        vk::D24_UNORM_S8_UINT,
        "off: as before"
    );
}
