// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
use std::io::Cursor;

use archives::uepak::UePakReader;
use miniz_oxide::deflate::{compress_to_vec, compress_to_vec_zlib};
use shader_split::extract::{fenrir, monogame, rgg, saber};
use shader_split::synth::{build_bnsh, build_nvn_cs_code, build_nvn_ctl, build_nvn_gfx_code};
use shader_split::{
    scan_blob, scan_directory, scan_ue_pak, ShaderCollector, ShaderStage, DEFAULT_MAX_BLOB_BYTES,
    GLSLC_MAGIC,
};

fn w(v: usize) -> [u8; 4] {
    (v as u32).to_le_bytes()
}

fn w_be(v: usize) -> [u8; 4] {
    (v as u32).to_be_bytes()
}

fn build_glslc(stage: ShaderStage, seed: u32) -> Vec<u8> {
    let code = build_nvn_gfx_code(stage, 0, &[seed; 16]);
    let ctl = build_nvn_ctl(code.len() as u32, None, 0, 1);
    let mut d = GLSLC_MAGIC.to_vec();
    d.resize(0x80, 0);
    d[0x44..0x48].copy_from_slice(&w(0x80 + ctl.len() + code.len()));
    [d, ctl, code].concat()
}

#[test]
fn sdk_16_glslc_uses_the_full_compute_section() {
    let mut code = vec![0x5a; 0x400];
    code[..8].copy_from_slice(&0x001f_c000_e220_07f0u64.to_le_bytes());
    let mut ctl = build_nvn_ctl(code.len() as u32, Some([8, 8, 1]), 0, 1);
    let short = ctl.len();
    ctl.resize(short + 0xc8, 0);
    let mut blob = shader_split::synth::build_glslc_single(&ctl, &code);
    blob[0x10..0x14].copy_from_slice(&w(17));
    for minor in [10, 12, 13] {
        blob[0x14..0x18].copy_from_slice(&w(minor));
        let shaders = shader_split::extract::extract_glslc(&blob, "compute", true).unwrap();
        assert_eq!(shaders.len(), 1);
        assert_eq!(shaders[0].ctl.len(), if minor == 13 { short } else { ctl.len() });
        assert_eq!(shaders[0].code == code, minor != 13);
    }
}

#[test]
fn emz_unwraps_bnsh_and_checks_the_header() {
    let code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[21; 16]);
    let ctl = build_nvn_ctl(code.len() as u32, None, 0, 1);
    let plain = build_bnsh(&[&[(ShaderStage::Vs, &ctl, &code)]]);
    let mut emz = b"#EMZ".to_vec();
    emz.extend(crc32fast::hash(&plain).to_le_bytes());
    emz.extend(w(plain.len()));
    emz.extend(w(16));
    emz.extend(compress_to_vec(&plain, 6));
    let mut out = ShaderCollector::new(Default::default());
    scan_blob(&emz, "/data/test.emz", &mut out).unwrap();
    assert_eq!(out.seen_count(), 1);
    assert!(scan_blob(&emz[..12], "short.emz", &mut out).is_err());
    for field in [4, 8, 12] {
        let mut bad = emz.clone();
        bad[field] ^= 1;
        assert!(scan_blob(&bad, "bad.emz", &mut out).is_err());
    }
}

fn build_gzip(plain: &[u8]) -> Vec<u8> {
    let deflated = compress_to_vec(plain, 6);
    let mut gz = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
    gz.extend_from_slice(&deflated);
    gz.extend_from_slice(&crc32fast::hash(plain).to_le_bytes());
    gz.extend_from_slice(&(plain.len() as u32).to_le_bytes());
    gz
}

fn encode_sllz_literals(raw: &[u8], big_endian: bool) -> Vec<u8> {
    let mut body = vec![0x00u8];
    let mut bits = 8u8;
    for &b in raw {
        bits -= 1;
        if bits == 0 {
            body.push(0x00);
            bits = 8;
        }
        body.push(b);
    }
    let stored = 16 + body.len();
    let mut out = if big_endian {
        b"SLLZ\x01\x01".to_vec()
    } else {
        b"SLLZ\x00\x01".to_vec()
    };
    if big_endian {
        out.extend(16u16.to_be_bytes());
        out.extend(w_be(raw.len()));
        out.extend(w_be(stored));
    } else {
        out.extend(16u16.to_le_bytes());
        out.extend(w(raw.len()));
        out.extend(w(stored));
    }
    out.extend(&body);
    out
}

fn build_nsgz(bnsh: &[u8]) -> Vec<u8> {
    let gz = build_gzip(bnsh);
    let mut out = b"NSGZ    ".to_vec();
    out.extend(w(gz.len()));
    out.extend(w(0));
    out.extend(&gz);
    out
}

fn build_pk_pkh_fixture(entries: &[&[u8]]) -> (Vec<u8>, Vec<u8>) {
    let mut pk = Vec::new();
    let mut rows: Vec<(u64, u32, u32, u32, u32)> = Vec::new();
    for (idx, raw) in entries.iter().enumerate() {
        while pk.len() % 16 != 0 {
            pk.push(0);
        }
        let z = if raw.is_empty() {
            Vec::new()
        } else {
            compress_to_vec_zlib(raw, 6)
        };
        rows.push((
            pk.len() as u64,
            raw.len() as u32,
            z.len() as u32,
            0x1000 + 7 * idx as u32,
            0,
        ));
        pk.extend(&z);
    }
    // Reverse hash order to ensure scan_pk_pkh sorts by file offset.
    rows.reverse();
    let mut pkh = b"PKH\0".to_vec();
    pkh.extend((rows.len() as u32).to_be_bytes());
    pkh.extend(5u32.to_be_bytes());
    pkh.extend(0u32.to_be_bytes());
    for (off, raw, stored, hash, zero) in rows {
        pkh.extend(off.to_be_bytes());
        pkh.extend(raw.to_be_bytes());
        pkh.extend(stored.to_be_bytes());
        pkh.extend(hash.to_be_bytes());
        pkh.extend(zero.to_be_bytes());
    }
    pkh.extend([0u8; 16]);
    (pk, pkh)
}

#[test]
fn rgg_sllz_lz_backref_big_endian_parc_nested_and_embedded_streams() {
    // SLLZ v1 with explicit LZ back-reference copy (back=4, len=10 -> overlaps copy).
    // Bit stream: 4 literal 'A','B','C','D' (0,0,0,0), then 1 copy (1) back=4, k=10 -> flags = 0x08.
    let expected_lz = b"ABCDABCDABCDAB".to_vec();
    let copy_word: u16 = ((4 - 1) << 4) | (10 - 3);
    let mut lz_body = vec![0x08u8, b'A', b'B', b'C', b'D'];
    lz_body.extend_from_slice(&copy_word.to_le_bytes());
    let mut sllz_lz = b"SLLZ\x00\x01".to_vec();
    sllz_lz.extend(16u16.to_le_bytes());
    sllz_lz.extend(w(expected_lz.len()));
    sllz_lz.extend(w(16 + lz_body.len()));
    sllz_lz.extend(&lz_body);
    assert_eq!(
        rgg::decompress_sllz(&sllz_lz, "lz.sllz", DEFAULT_MAX_BLOB_BYTES).unwrap(),
        expected_lz
    );

    // Big-endian SLLZ v1 roundtrip + embedded scan in executable image.
    let g_ps = build_glslc(ShaderStage::Ps, 13);
    let g_vs = build_glslc(ShaderStage::Vs, 17);
    let sllz_ps = encode_sllz_literals(&g_ps, false);
    let sllz_vs_be = encode_sllz_literals(&g_vs, true);
    assert_eq!(
        rgg::decompress_sllz(&sllz_vs_be, "be.sllz", DEFAULT_MAX_BLOB_BYTES).unwrap(),
        g_vs
    );

    let mut exe_image = vec![0u8; 0x40];
    exe_image.extend_from_slice(&sllz_vs_be);
    exe_image.extend_from_slice(&[0u8; 0x20]);
    let mut out_exe = ShaderCollector::new(Default::default());
    rgg::scan_sllz_streams(&exe_image, "main", &mut out_exe, DEFAULT_MAX_BLOB_BYTES).unwrap();
    assert_eq!(out_exe.seen_count(), 1);

    // Nested PARC: root -> subdir "fx" -> compressed "a.fxo", uncompressed "b.vso", ignored "note.txt".
    let pad64 = |name: &str| {
        let mut b = vec![0u8; 64];
        b[..name.len()].copy_from_slice(name.as_bytes());
        b
    };
    let names = [
        pad64("."),
        pad64("fx"),
        pad64("a.fxo"),
        pad64("b.vso"),
        pad64("note.txt"),
    ]
    .concat();
    let nd = 2usize;
    let nf = 3usize;
    let dt = 0x20 + names.len();
    let ft = dt + 32 * nd;
    let data0 = ft + 32 * nf;
    let data1 = data0 + sllz_ps.len();
    let data2 = data1 + g_vs.len();
    let note = b"not a shader";

    let mut parc = b"PARC\x00\x00\x00\x00".to_vec();
    parc.extend(w(0x0002_0001));
    parc.extend(w(data2 + note.len()));
    parc.extend(w(nd));
    parc.extend(w(dt));
    parc.extend(w(nf));
    parc.extend(w(ft));
    parc.extend(&names);
    // Dir 0 (root): 1 subdir starting at 1, 0 files starting at 0
    parc.extend([w(1), w(1), w(0), w(0), w(0), w(0), w(0), w(0)].concat());
    // Dir 1 (fx): 0 subdirs, 3 files starting at 0
    parc.extend([w(0), w(0), w(3), w(0), w(0), w(0), w(0), w(0)].concat());
    // File 0: compressed a.fxo
    parc.extend([w(0x8000_0000), w(g_ps.len()), w(sllz_ps.len()), w(data0), w(0), w(0), w(0), w(0)].concat());
    // File 1: uncompressed b.vso
    parc.extend([w(0), w(g_vs.len()), w(g_vs.len()), w(data1), w(0), w(0), w(0), w(0)].concat());
    // File 2: ignored note.txt
    parc.extend([w(0), w(note.len()), w(note.len()), w(data2), w(0), w(0), w(0), w(0)].concat());
    parc.extend(&sllz_ps);
    parc.extend(&g_vs);
    parc.extend(note);

    let mut out = ShaderCollector::new(Default::default());
    scan_blob(&parc, "/data/shader/test.par", &mut out).unwrap();
    assert_eq!(out.seen_count(), 2);
}

#[test]
fn fenrir_hspk_kspp_v4_nsgz_and_corrupt_crc() {
    let payload = b"hello fenrir gzip verification payload 1234567890";
    let gz = build_gzip(payload);
    assert_eq!(
        fenrir::gunzip_with_limit(&gz, "test.gz", DEFAULT_MAX_BLOB_BYTES).unwrap(),
        payload
    );
    let mut bad_gz = gz.clone();
    let idx = bad_gz.len() - 5;
    bad_gz[idx] ^= 0xff;
    assert!(fenrir::gunzip_with_limit(&bad_gz, "bad.gz", DEFAULT_MAX_BLOB_BYTES).is_err());

    // Build real BNSH VS and PS blobs wrapped in NSGZ    .
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[21; 16]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 1);
    let ps_code = build_nvn_gfx_code(ShaderStage::Ps, 0, &[22; 16]);
    let ps_ctl = build_nvn_ctl(ps_code.len() as u32, None, 0, 2);
    let bnsh_vs = build_bnsh(&[&[(ShaderStage::Vs, vs_ctl.as_slice(), vs_code.as_slice())]]);
    let bnsh_ps = build_bnsh(&[&[(ShaderStage::Ps, ps_ctl.as_slice(), ps_code.as_slice())]]);
    let nsgz_vs = build_nsgz(&bnsh_vs);
    let nsgz_ps = build_nsgz(&bnsh_ps);

    // Embedded NSGZ stream scan inside main executable.
    let mut exe = vec![0u8; 0x30];
    exe.extend_from_slice(&nsgz_vs);
    exe.extend_from_slice(&[0u8; 0x10]);
    exe.extend_from_slice(&nsgz_ps);
    let mut out_nsgz = ShaderCollector::new(Default::default());
    fenrir::scan_nsgz_streams(&exe, "main", &mut out_nsgz, DEFAULT_MAX_BLOB_BYTES).unwrap();
    assert_eq!(out_nsgz.seen_count(), 2);

    // Full HSPK -> KSPP v4 container with 1 material and 2 variants (1 duplicate pair deduplicated).
    let mut kspp = Vec::new();
    // Header at base (0x10 bytes): ver=4, cnt=1, tab=0x10
    kspp.extend(w(4));
    kspp.extend(w(1));
    kspp.extend(0x10u64.to_le_bytes());
    // Material entry table (1 * 0x40 bytes) at 0x10..0x50
    let name_off = 0x50u64;
    let stage_tab_off = 0x60u64;
    let mut mat = vec![0u8; 0x40];
    mat[8..16].copy_from_slice(&name_off.to_le_bytes());
    mat[20..24].copy_from_slice(&w(2)); // 2 stages: VS + PS
    mat[24..32].copy_from_slice(&stage_tab_off.to_le_bytes());
    kspp.extend(&mat);
    // Name at 0x50..0x60
    let mut mat_name = vec![0u8; 0x10];
    mat_name[..7].copy_from_slice(b"lit_pbr");
    kspp.extend(&mat_name);
    // Stage table (2 * 0x40 bytes) at 0x60..0xe0
    let v_idx_off = 0xe0u64;
    let p_idx_off = 0xe8u64;
    let v_blob_desc_off = 0xf0u64;
    let p_blob_desc_off = 0x130u64;
    let v_nsgz_off = 0x170u64;
    let p_nsgz_off = v_nsgz_off + nsgz_vs.len() as u64;

    let mut st_vs = vec![0u8; 0x40];
    st_vs[0..4].copy_from_slice(&w(1)); // VS
    st_vs[8..12].copy_from_slice(&w(2)); // 2 variants (indices [0, 0])
    st_vs[12..16].copy_from_slice(&w(1)); // 1 blob
    st_vs[16..24].copy_from_slice(&v_idx_off.to_le_bytes());
    st_vs[24..32].copy_from_slice(&v_blob_desc_off.to_le_bytes());
    kspp.extend(&st_vs);

    let mut st_ps = vec![0u8; 0x40];
    st_ps[0..4].copy_from_slice(&w(2)); // PS
    st_ps[8..12].copy_from_slice(&w(2)); // 2 variants (indices [0, 0])
    st_ps[12..16].copy_from_slice(&w(1)); // 1 blob
    st_ps[16..24].copy_from_slice(&p_idx_off.to_le_bytes());
    st_ps[24..32].copy_from_slice(&p_blob_desc_off.to_le_bytes());
    kspp.extend(&st_ps);

    // Variant index arrays at 0xe0 and 0xe8
    kspp.extend([w(0), w(0), w(0), w(0)].concat());
    // Blob descriptors (0x40 each, offset at +0x10)
    let mut bd_vs = vec![0u8; 0x40];
    bd_vs[0x10..0x18].copy_from_slice(&v_nsgz_off.to_le_bytes());
    kspp.extend(&bd_vs);
    let mut bd_ps = vec![0u8; 0x40];
    bd_ps[0x10..0x18].copy_from_slice(&p_nsgz_off.to_le_bytes());
    kspp.extend(&bd_ps);
    // NSGZ blobs
    kspp.extend(&nsgz_vs);
    kspp.extend(&nsgz_ps);

    // Wrap in HSPK (0x20 header) + KSPP chunk (0x20 header)
    let mut kspp_chunk = b"KSPP".to_vec();
    kspp_chunk.extend(w(kspp.len()));
    kspp_chunk.extend(w(0x20));
    kspp_chunk.resize(0x20, 0);
    kspp_chunk.extend(&kspp);

    let mut hspk = b"HSPK".to_vec();
    hspk.extend(w(kspp_chunk.len()));
    hspk.extend(w(0x20));
    hspk.resize(0x20, 0);
    hspk.extend(&kspp_chunk);

    let mut out_hspk = ShaderCollector::new(Default::default());
    scan_blob(&hspk, "/shaders/lit.hspk", &mut out_hspk).unwrap();
    assert_eq!(out_hspk.seen_count(), 2);
}

#[test]
fn monogame_zxnb_mgfx10_multistage_and_truesky_nvn() {
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[14; 16]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 1);
    let ps_code = build_nvn_gfx_code(ShaderStage::Ps, 0, &[15; 16]);
    let ps_ctl = build_nvn_ctl(ps_code.len() as u32, None, 0, 2);
    let cs_code = build_nvn_cs_code(&[16; 16]);
    let cs_ctl = build_nvn_ctl(cs_code.len() as u32, Some([8, 8, 1]), 0, 3);

    // trueSKY .nvn: aligned PS + CS accepted, misaligned (+4) VS rejected.
    let mut ts = vec![0u8; 0x10];
    ts.extend(&ps_ctl);
    ts.extend(&ps_code);
    while ts.len() % 8 != 0 {
        ts.push(0);
    }
    ts.extend(&cs_ctl);
    ts.extend(&cs_code);
    // Deliberately misalign by +4 bytes so the third shader must be ignored.
    while ts.len() % 8 != 4 {
        ts.push(0);
    }
    ts.extend(&vs_ctl);
    ts.extend(&vs_code);
    let mut out_ts = ShaderCollector::new(Default::default());
    scan_blob(&ts, "/Engine/Plugins/TrueSkyPlugin/sky.nvn", &mut out_ts).unwrap();
    assert_eq!(out_ts.seen_count(), 2);

    // MonoGame MGFX10 with 1 constant buffer (1 param) and 2 shaders (VS + PS) inside .zxnb.
    let mut mgfx = b"MGFX\x0a\x28\x01\x02\x03\x04".to_vec();
    mgfx.extend(w(1)); // 1 constant buffer
    mgfx.push(3); // 7-bit string len = 3
    mgfx.extend_from_slice(b"$Gl");
    mgfx.extend_from_slice(&[0x40, 0x00]); // cb size
    mgfx.extend(w(1)); // 1 param
    mgfx.extend_from_slice(&[0u8; 6]); // param record
    mgfx.extend(w(2)); // 2 shaders: VS (1) then PS (0)
    for (is_vs, ctl, code) in [(1u8, &vs_ctl, &vs_code), (0u8, &ps_ctl, &ps_code)] {
        let sh_size = 4 + ctl.len() + 4 + code.len();
        mgfx.push(is_vs);
        mgfx.extend(w(sh_size));
        mgfx.extend(w(ctl.len()));
        mgfx.extend(ctl);
        mgfx.extend(w(code.len()));
        mgfx.extend(code);
    }

    let mut xnb = b"XNBS\x05\x00".to_vec();
    let xnb_body = [
        b"Microsoft.Xna.Framework.Content.EffectReader\0".as_slice(),
        &mgfx,
    ]
    .concat();
    let total_len = 10 + xnb_body.len();
    xnb.extend(w(total_len));
    xnb.extend(&xnb_body);
    let z = compress_to_vec(&xnb, 6);

    let mut out_mg = ShaderCollector::new(Default::default());
    scan_blob(&z, "/Content/Shaders/a.zxnb", &mut out_mg).unwrap();
    assert_eq!(out_mg.seen_count(), 2);
    assert_eq!(monogame::extract_mgfx10(&xnb, 10 + 45, "direct").unwrap().len(), 2);
}

#[test]
fn saber_sdc_both_framings_and_wired_pk_pkh_directory_scan() {
    let ps_code = build_nvn_gfx_code(ShaderStage::Ps, 0, &[11; 16]);
    let ps_ctl = build_nvn_ctl(ps_code.len() as u32, None, 0, 1);
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[12; 16]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 2);

    let make_sdc_entry = |ctl: &[u8], code: &[u8]| {
        let mut b = Vec::new();
        b.extend(w(saber::SDC_ENTRY_HEAD));
        b.extend(w(0));
        b.extend(w(ctl.len()));
        b.extend(w(0));
        b.extend(w(code.len()));
        b.extend(w(0));
        b.extend(w(saber::SDC_ENTRY_HEAD + ctl.len()));
        b.extend(w(0));
        b.extend(ctl);
        b.extend(code);
        b
    };

    // Multi-stream concatenated zlib (two 0x78 0x01 chunks) with SDC_CACHE_VERSION framing.
    let e0 = make_sdc_entry(&ps_ctl, &ps_code);
    let e1 = make_sdc_entry(&vs_ctl, &vs_code);
    let z0 = compress_to_vec_zlib(&e0, 1);
    let z1 = compress_to_vec_zlib(&e1, 1);
    assert!(z0.starts_with(b"x\x01") && z1.starts_with(b"x\x01"));
    let z_all = [z0.as_slice(), z1.as_slice()].concat();

    let mut sdc_v1 = Vec::new();
    sdc_v1.extend(w(saber::SDC_CACHE_VERSION));
    sdc_v1.extend(w(z_all.len()));
    sdc_v1.extend(w(e0.len() + e1.len()));
    sdc_v1.extend(&z_all);
    let mut out_sdc1 = ShaderCollector::new(Default::default());
    scan_blob(&sdc_v1, "/shader.pak/shadercachenx.sdc", &mut out_sdc1).unwrap();
    assert_eq!(out_sdc1.seen_count(), 2);

    // Alternate e == 1 framing (trailing compressed payload of length c).
    let mut sdc_alt = Vec::new();
    sdc_alt.extend(w(1)); // a
    sdc_alt.extend(w(0)); // b
    sdc_alt.extend(w(z0.len())); // c
    sdc_alt.extend(w(1)); // e == 1
    sdc_alt.extend(&z0);
    let mut out_sdc2 = ShaderCollector::new(Default::default());
    scan_blob(&sdc_alt, "/shader.pak/alt.sdc", &mut out_sdc2).unwrap();
    assert_eq!(out_sdc2.seen_count(), 1);

    // End-to-end wired PK / PKH pair through scan_directory (no direct scan_pk_pkh call).
    let g = build_glslc(ShaderStage::Vs, 9);
    let plain = b"not a shader".repeat(8);
    let (pk, pkh) = build_pk_pkh_fixture(&[plain.as_slice(), g.as_slice(), &[]]);

    let td = std::env::temp_dir().join(format!("peanuts_saber_pk_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&td);
    std::fs::create_dir_all(&td).unwrap();
    std::fs::write(td.join("archive00.pk"), &pk).unwrap();
    std::fs::write(td.join("archive00.pkh"), &pkh).unwrap();

    let mut out_dir = ShaderCollector::new(Default::default());
    scan_directory(&td, &mut out_dir, DEFAULT_MAX_BLOB_BYTES).unwrap();
    let _ = std::fs::remove_dir_all(&td);
    assert_eq!(out_dir.seen_count(), 1);

    // Truncated .pk must fail cleanly via streaming reader.
    let mut out_err = ShaderCollector::new(Default::default());
    assert!(saber::scan_pk_pkh(&pk[..4], &pkh, "/bad.pk", &mut out_err, DEFAULT_MAX_BLOB_BYTES).is_err());
}

#[test]
fn uepak_v3_footer_uncompressed_and_zlib_shader_scan() {
    let g = build_glslc(ShaderStage::Ps, 31);
    let z = compress_to_vec_zlib(&g, 6);

    // Entry 0 (uncompressed) at offset 0: 53-byte inline FPakEntry + payload.
    let plain = b"uepak-v3-payload";
    let mut pak = vec![0u8; 53];
    pak.extend_from_slice(plain);

    // Entry 1 (zlib, 1 block): inline FPakEntry (53 + 4 block_count + 16 block_bounds = 73 bytes) + zlib data.
    let e1_off = pak.len() as u64;
    let e1_data_off = e1_off + 73;
    pak.extend_from_slice(&[0u8; 73]);
    pak.extend_from_slice(&z);

    let idx_off = pak.len() as u64;
    let mut idx = Vec::new();
    let mount = b"../../../\0";
    idx.extend_from_slice(&(mount.len() as i32).to_le_bytes());
    idx.extend_from_slice(mount);
    idx.extend_from_slice(&2i32.to_le_bytes());

    // Index row 0: plain.bin (uncompressed)
    let n0 = b"plain.bin\0";
    idx.extend_from_slice(&(n0.len() as i32).to_le_bytes());
    idx.extend_from_slice(n0);
    idx.extend_from_slice(&0i64.to_le_bytes());
    idx.extend_from_slice(&(plain.len() as i64).to_le_bytes());
    idx.extend_from_slice(&(plain.len() as i64).to_le_bytes());
    idx.extend_from_slice(&0i32.to_le_bytes()); // method = none
    idx.extend_from_slice(&[0u8; 20]); // sha1
    idx.push(0); // encrypted
    idx.extend_from_slice(&0u32.to_le_bytes()); // block_size

    // Index row 1: shader.glslc (zlib, method=1)
    let n1 = b"shader.glslc\0";
    idx.extend_from_slice(&(n1.len() as i32).to_le_bytes());
    idx.extend_from_slice(n1);
    idx.extend_from_slice(&(e1_off as i64).to_le_bytes());
    idx.extend_from_slice(&(z.len() as i64).to_le_bytes());
    idx.extend_from_slice(&(g.len() as i64).to_le_bytes());
    idx.extend_from_slice(&1i32.to_le_bytes()); // method = zlib
    idx.extend_from_slice(&[0u8; 20]); // sha1
    idx.extend_from_slice(&1u32.to_le_bytes()); // 1 compression block
    idx.extend_from_slice(&e1_data_off.to_le_bytes());
    idx.extend_from_slice(&(e1_data_off + z.len() as u64).to_le_bytes());
    idx.push(0); // encrypted
    idx.extend_from_slice(&(g.len() as u32).to_le_bytes()); // block_size

    let idx_len = idx.len() as u64;
    pak.extend_from_slice(&idx);

    // 44-byte v3 footer: magic + ver(3) + idx_off + idx_len + sha1(20)
    pak.extend_from_slice(&archives::uepak::UE_PAK_MAGIC.to_le_bytes());
    pak.extend_from_slice(&3u32.to_le_bytes());
    pak.extend_from_slice(&idx_off.to_le_bytes());
    pak.extend_from_slice(&idx_len.to_le_bytes());
    pak.extend_from_slice(&[0u8; 20]);

    let mut reader = UePakReader::open(Cursor::new(&pak)).unwrap();
    assert_eq!(reader.version(), 3);
    assert_eq!(reader.mount_point(), "../../../");
    assert_eq!(reader.read_entry_bounded("plain.bin", 1024).unwrap(), plain);
    assert_eq!(
        reader.read_entry_bounded("shader.glslc", DEFAULT_MAX_BLOB_BYTES as u64).unwrap(),
        g
    );

    let mut out = ShaderCollector::new(Default::default());
    scan_ue_pak(Cursor::new(&pak), "/v3.pak", None, &mut out, DEFAULT_MAX_BLOB_BYTES).unwrap();
    assert_eq!(out.seen_count(), 1);
}
