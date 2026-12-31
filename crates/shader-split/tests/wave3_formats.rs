// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// End-to-end synthetic parity tests for Wave-3 Tier-1 formats:
// BDT/BHD5/DCX/BND3, KPKA (SDF + patch override + OCIO), MTARC (unheaded & headed SPK),
// BEA (SCNE -> BNSH), Trinity (ONEPACK stored + issue #561 + issue #462), and ScannerRegistry.

use std::fs;
use std::io::Cursor;
use std::time::{SystemTime, UNIX_EPOCH};

use archives::bdt::{BDF3_MAGIC, Bhd5Entry, build_bhd5, build_bnd3, build_dcx_dflt};
use archives::bea::build_bea;
use archives::kpka::{build_kpka, build_kpka_blocked};
use archives::mtarc::{MTSPK_MAGIC, build_mtarc_v7, build_mtarc_v9};
use archives::trinity::{TRINITY_COMP_OODLE, build_synthetic_trinity};
use archives::zstd_dec::ZSTD_MAGIC;
use shader_split::dedup::{ShaderCollector, SplitConfig};
use shader_split::extract::{bdt, bea, kpka, mtarc, scan_directory, scan_reader, trinity};
use shader_split::scanner::ScannerRegistry;
use shader_split::synth::{build_bnsh, build_glslc_single, build_nvn_ctl, build_nvn_gfx_code};
use shader_split::types::ShaderStage;

fn zstd_raw_frame(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 16);
    out.extend_from_slice(&ZSTD_MAGIC);
    out.push(0x00);
    out.push(0x40);
    let header = ((payload.len() as u32) << 3) | 1;
    out.extend_from_slice(&header.to_le_bytes()[..3]);
    out.extend_from_slice(payload);
    out
}

fn build_sdf_v1_single(stage_slot: usize, ctl: &[u8], code: &[u8]) -> Vec<u8> {
    // Layout 0: header 0x10, entry stride 0x108, lens at +0, ctl at +8.
    let mut out = vec![0u8; 0x10 + 0x108];
    out[0..4].copy_from_slice(b"SDF\0");
    out[4..6].copy_from_slice(&1u16.to_le_bytes()); // ver 1
    out[6..8].copy_from_slice(&1u16.to_le_bytes()); // 1 entry
    let rec_off = out.len() as u64;
    out.extend_from_slice(&(ctl.len() as u32).to_le_bytes());
    out.extend_from_slice(&(code.len() as u32).to_le_bytes());
    out.extend_from_slice(ctl);
    out.extend_from_slice(code);
    let slot_off = 0x10 + 0x10 + stage_slot * 8;
    out[slot_off..slot_off + 8].copy_from_slice(&rec_off.to_le_bytes());
    out
}

fn build_nvn2_ctl(code_len: u32, stage_byte: u8) -> Vec<u8> {
    // NVN2 control section: magic 0x98761234, version word 0xc9 at +4, code_len at +0x44, stage at +0x56.
    let mut ctl = vec![0u8; 0x60];
    ctl[0..4].copy_from_slice(&shader_split::types::CTL_MAGIC);
    ctl[4..8].copy_from_slice(&0xc9u32.to_le_bytes());
    ctl[0x20..0x24].copy_from_slice(&0x60u32.to_le_bytes());
    ctl[0x44..0x48].copy_from_slice(&code_len.to_le_bytes());
    ctl[0x56] = stage_byte;
    ctl
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let d = std::env::temp_dir().join(format!("pn_wave3_{name}_{nanos}"));
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn registry_matches_all_five_wave3_formats_and_skips_smash_arc() {
    let reg = ScannerRegistry::default_tier1();
    assert_eq!(
        reg.find("dvdbnd0.bdt", b"BDF3\0\0\0\0", 128)
            .map(|s| s.name()),
        Some("bdt")
    );
    assert_eq!(
        reg.find("re_chunk_000.pak", b"KPKA\x04\0\0\0", 128)
            .map(|s| s.name()),
        Some("kpka")
    );
    assert_eq!(
        reg.find("sa/NX_64/root.arc", b"ARC\0\x07\0\x01\0", 128)
            .map(|s| s.name()),
        Some("mtarc")
    );
    assert_eq!(
        reg.find("pack.bea", b"SCNE\0\0\0\0", 128).map(|s| s.name()),
        Some("bea")
    );
    assert_eq!(
        reg.find("arc/data.trpfs", b"ONEPACK\0", 128)
            .map(|s| s.name()),
        Some("trinity")
    );
    // Smash Bros data.arc magic must NOT match MT Framework ARC\0.
    assert!(
        reg.find("data.arc", &0xabcd_ef98_7654_3210u64.to_le_bytes(), 128)
            .is_none()
    );
}

#[test]
fn bdt_directory_pair_extracts_dcx_bnd3_glslc() {
    let code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x1111_2222]);
    let ctl = build_nvn_ctl(code.len() as u32, None, 0, 1);
    let glslc = build_glslc_single(&ctl, &code);
    let bnd = build_bnd3(&[(r"N:\FRPG\Source\Shader\hero.vpo", &glslc)]);
    let dcx = build_dcx_dflt(&bnd);

    let mut bdt_buf = BDF3_MAGIC.to_vec();
    bdt_buf.resize(0x20, 0);
    let off = bdt_buf.len() as u64;
    bdt_buf.extend_from_slice(&dcx);
    let bhd_buf = build_bhd5(&[Bhd5Entry {
        hash: 0x0102_0304,
        offset: off,
        size: dcx.len() as u32,
    }]);

    let d = temp_dir("bdt");
    fs::write(d.join("dvdbnd0.bdt"), &bdt_buf).unwrap();
    fs::write(d.join("dvdbnd0.bhd5"), &bhd_buf).unwrap();

    let mut col = ShaderCollector::new(SplitConfig::default());
    scan_directory(&d, &mut col, 64 * 1024 * 1024).unwrap();
    let out = col.finalize().unwrap();
    assert_eq!(out.rows.len(), 1);
    assert_eq!(out.rows[0].stage, ShaderStage::Vs);
    assert!(
        out.rows[0]
            .source
            .contains("dvdbnd0.bdt#01020304/Shader/hero.vpo")
    );
    let _ = fs::remove_dir_all(d);
}

#[test]
fn kpka_stream_and_patch_override_extract_sdf() {
    let code_old = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0xaaaa_0001]);
    let ctl_old = build_nvn_ctl(code_old.len() as u32, None, 0, 10);
    let sdf_old = build_sdf_v1_single(0, &ctl_old, &code_old);

    let code_new = build_nvn_gfx_code(ShaderStage::Ps, 0x0f, &[0xbbbb_0002]);
    let ctl_new = build_nvn_ctl(code_new.len() as u32, None, 0, 20);
    let sdf_new = build_sdf_v1_single(4, &ctl_new, &code_new);
    let sdf_new_z = zstd_raw_frame(&sdf_new);

    let code_dfl = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0xcccc_0003]);
    let ctl_dfl = build_nvn_ctl(code_dfl.len() as u32, None, 0, 30);
    let sdf_dfl = build_sdf_v1_single(0, &ctl_dfl, &code_dfl);
    let sdf_dfl_c = miniz_oxide::deflate::compress_to_vec(&sdf_dfl, 6);

    // Base PAK has hash 0x11 (old VS) and hash 0x22 (deflated VS).
    let base_pak = build_kpka(&[
        (0x11, 0, &sdf_old, sdf_old.len() as u64),
        (0x22, 1, &sdf_dfl_c, sdf_dfl.len() as u64),
    ]);
    // Patch PAK overrides hash 0x11 with zstd-compressed PS.
    let patch_pak = build_kpka(&[(0x11, 2, &sdf_new_z, sdf_new.len() as u64)]);

    let d = temp_dir("kpka");
    fs::write(d.join("re_chunk_000.pak"), &base_pak).unwrap();
    fs::write(d.join("re_chunk_000.pak.patch_001.pak"), &patch_pak).unwrap();

    let mut col = ShaderCollector::new(SplitConfig::default());
    scan_directory(&d, &mut col, 64 * 1024 * 1024).unwrap();
    let out = col.finalize().unwrap();
    assert_eq!(out.rows.len(), 2);
    // Old hash 0x11 VS must have been replaced by patch's PS.
    assert!(
        out.rows
            .iter()
            .any(|r| r.stage == ShaderStage::Ps
                && r.source.contains("patch_001.pak#0000000000000011"))
    );
    assert!(
        out.rows.iter().any(|r| r.stage == ShaderStage::Vs
            && r.source.contains("re_chunk_000.pak#0000000000000022"))
    );
    assert!(
        !out.rows
            .iter()
            .any(|r| r.source.contains("re_chunk_000.pak#0000000000000011"))
    );
    let _ = fs::remove_dir_all(d);

    // Also test standalone blocked KPKA reader directly.
    let bpak = build_kpka_blocked(0x80000, &[&sdf_new_z], &[(0x99, 0, sdf_new.len() as u64)]);
    let mut bcol = ShaderCollector::new(SplitConfig::default());
    let len = bpak.len() as u64;
    scan_reader(
        Cursor::new(bpak),
        len,
        "blocked.pak",
        "/blocked.pak",
        &mut bcol,
        64 * 1024 * 1024,
    )
    .unwrap();
    assert_eq!(bcol.finalize().unwrap().rows.len(), 1);
}

#[test]
fn kpka_ocio_helper_ignores_non_nvn2_and_handles_nvn2() {
    let mut blob = vec![0u8; 0x58];
    let code = vec![0u8; 0x80];
    let ctl = build_nvn2_ctl(code.len() as u32, 5); // stage 5 = compute
    blob[8..12].copy_from_slice(&(ctl.len() as u32).to_le_bytes());
    blob[12..16].copy_from_slice(&(code.len() as u32).to_le_bytes());
    blob.extend_from_slice(&ctl);
    blob.extend_from_slice(&code);
    let extracted = kpka::extract_ocio_shaders(&blob, "/test.ocio").unwrap();
    assert_eq!(extracted.len(), 1);
    assert_eq!(extracted[0].stage, ShaderStage::Cs);
    assert_eq!(extracted[0].source, "/test.ocio#OCIO@0");
}

#[test]
fn mtarc_extracts_unheaded_v7_and_headed_v9_spk() {
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x1234_5678]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 1);

    // Unheaded SPK: header + code + ctl
    let mut spk_plain = MTSPK_MAGIC.to_vec();
    spk_plain.extend_from_slice(&[0u8; 4]);
    spk_plain.extend_from_slice(&vs_code);
    spk_plain.extend_from_slice(&vs_ctl);
    let arc7 = build_mtarc_v7(128, &[(r"sc\NX_64\root", &spk_plain, true)]);
    let mut col7 = ShaderCollector::new(SplitConfig::default());
    let len7 = arc7.len() as u64;
    scan_reader(
        Cursor::new(arc7),
        len7,
        "root.arc",
        "/root.arc",
        &mut col7,
        64 * 1024 * 1024,
    )
    .unwrap();
    let out7 = col7.finalize().unwrap();
    assert_eq!(out7.rows.len(), 1);
    assert_eq!(out7.rows[0].stage, ShaderStage::Vs);
    assert!(out7.rows[0].source.contains("#sc/NX_64/root#MTSPK@"));

    // Headed SPK (RE HD Remaster style): magic + 4-byte hash + 0x20 header + ctl + code
    let ps_code = build_nvn_gfx_code(ShaderStage::Ps, 0x03, &[0x8765_4321]);
    let ps_ctl = build_nvn_ctl(ps_code.len() as u32, None, 0, 2);
    let mut spk_headed = MTSPK_MAGIC.to_vec();
    let hash = *b"HASH";
    spk_headed.extend_from_slice(&hash);
    spk_headed.extend_from_slice(&hash);
    spk_headed.extend_from_slice(&((ps_ctl.len() + ps_code.len()) as u32).to_le_bytes());
    spk_headed.extend_from_slice(&[0u8; 12]);
    spk_headed.extend_from_slice(&(ps_ctl.len() as u32).to_le_bytes());
    spk_headed.extend_from_slice(&(ps_code.len() as u32).to_le_bytes());
    spk_headed.extend_from_slice(&(ps_ctl.len() as u32).to_le_bytes());
    spk_headed.extend_from_slice(&ps_ctl);
    spk_headed.extend_from_slice(&ps_code);

    let arc9 = build_mtarc_v9(&[(r"sc\NX_64\Game", &spk_headed, true)]);
    let mut col9 = ShaderCollector::new(SplitConfig::default());
    let len9 = arc9.len() as u64;
    scan_reader(
        Cursor::new(arc9),
        len9,
        "game.arc",
        "/game.arc",
        &mut col9,
        64 * 1024 * 1024,
    )
    .unwrap();
    let out9 = col9.finalize().unwrap();
    assert_eq!(out9.rows.len(), 1);
    assert_eq!(out9.rows[0].stage, ShaderStage::Ps);

    // Direct extractor sanity
    assert_eq!(
        mtarc::extract_mtspk_shaders(&spk_plain, "/x")
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        mtarc::extract_mtspk_shaders(&spk_headed, "/y")
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn bea_scans_nested_zstd_bnsh_for_both_layouts() {
    let code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x2468_ace0]);
    let ctl = build_nvn_ctl(code.len() as u32, None, 0, 77);
    let bnsh = build_bnsh(&[&[(ShaderStage::Vs, ctl.as_slice(), code.as_slice())]]);
    let bnsh_z = zstd_raw_frame(&bnsh);

    for inline in [false, true] {
        let archive = build_bea(
            inline,
            &[("shaders/main.bfsha", &bnsh_z, bnsh.len() as u32)],
        );
        let mut col = ShaderCollector::new(SplitConfig::default());
        let len = archive.len() as u64;
        scan_reader(
            Cursor::new(archive),
            len,
            "pack.bea",
            "/pack.bea",
            &mut col,
            64 * 1024 * 1024,
        )
        .unwrap();
        let out = col.finalize().unwrap();
        assert_eq!(out.rows.len(), 1);
        assert!(
            out.rows[0]
                .source
                .contains("/pack.bea/shaders/main.bfsha#BNSH@")
        );
    }

    // Direct scanner check
    let archive = build_bea(false, &[("a.bfsha", &bnsh_z, bnsh.len() as u32)]);
    let mut col = ShaderCollector::new(SplitConfig::default());
    bea::scan_bea_reader(
        Cursor::new(&archive),
        archive.len() as u64,
        "/direct.bea",
        &mut col,
        0,
        64 * 1024 * 1024,
    )
    .unwrap();
    assert_eq!(col.finalize().unwrap().rows.len(), 1);
}

#[test]
fn trinity_stored_shaders_issue_462_refusal_and_no_decoder_fail_closed() {
    let code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0xdead_0001]);
    let ctl = build_nvn_ctl(code.len() as u32, None, 0, 55);
    let bnsh = build_bnsh(&[&[(ShaderStage::Vs, ctl.as_slice(), code.as_slice())]]);

    // Mix one stored BNSH, one refused Oodle entry, and one empty-zero-block Oodle entry.
    let (fd, fs_buf) = build_synthetic_trinity(&[(
        "arc/shaders.trpak",
        &[
            (0x01, 0, bnsh.len() as u64, &bnsh),
            (0x02, TRINITY_COMP_OODLE, 128, b"BAD_OODLE_STREAM"),
            (0x03, TRINITY_COMP_OODLE, 64, &[0u8; 32]),
        ],
    )]);

    // Without an Oodle decoder, fail closed on comp == 3.
    let mut col_fail = ShaderCollector::new(SplitConfig::default());
    let err = trinity::scan_trinity_reader_with_decoder(
        &fd,
        Cursor::new(&fs_buf),
        fs_buf.len() as u64,
        "/arc/data.trpfs",
        &mut col_fail,
        0,
        64 * 1024 * 1024,
        None,
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("Oodle"),
        "expected Oodle UnsupportedCompression, got: {err}"
    );

    // With decoder returning Ok(None) (refused), stored shader succeeds and lost_count == 2.
    let mut col = ShaderCollector::new(SplitConfig::default());
    let mut refuse = |_raw: &[u8], _dst: &mut [u8]| -> std::io::Result<Option<usize>> { Ok(None) };
    let report = trinity::scan_trinity_reader_with_decoder(
        &fd,
        Cursor::new(&fs_buf),
        fs_buf.len() as u64,
        "/arc/data.trpfs",
        &mut col,
        0,
        64 * 1024 * 1024,
        Some(&mut refuse),
    )
    .unwrap();
    assert_eq!(report.lost_count, 2);
    assert!(
        report
            .first_lost
            .as_deref()
            .unwrap_or("")
            .contains("sha256")
    );
    let out = col.finalize().unwrap();
    assert_eq!(out.rows.len(), 1);
    assert!(
        out.rows[0]
            .source
            .contains("/arc/data.trpfs#arc/shaders.trpak#0000000000000001")
    );

    // Issue #561: out-of-bounds pack table returns OutOfBounds error.
    let mut bad_fs = fs_buf.clone();
    bad_fs[8..16].copy_from_slice(&0xffff_ffffu64.to_le_bytes());
    let mut col_oob = ShaderCollector::new(SplitConfig::default());
    let oob_err = trinity::scan_trinity_reader_with_decoder(
        &fd,
        Cursor::new(&bad_fs),
        bad_fs.len() as u64,
        "/arc/data.trpfs",
        &mut col_oob,
        0,
        64 * 1024 * 1024,
        None,
    )
    .unwrap_err();
    assert!(
        oob_err.to_string().contains("out of bounds"),
        "expected OutOfBounds, got: {oob_err}"
    );
}

#[test]
fn bdt_scanner_requires_sibling_bhd5() {
    let mut col = ShaderCollector::new(SplitConfig::default());
    let reg = ScannerRegistry::default_tier1();
    let scanner = reg.find("dvdbnd0.bdt", b"BDF3\0\0\0\0", 8).unwrap();
    let mut cur = Cursor::new(b"BDF3\0\0\0\0".as_slice());
    let ctx = shader_split::scanner::ScanContext {
        rel: "dvdbnd0.bdt",
        label: "/dvdbnd0.bdt",
        total_size: 8,
        max_blob_bytes: 1024,
        depth: 0,
    };
    assert!(scanner.scan_reader(&mut cur, &ctx, &mut col).is_err());
    let _ = bdt::bhd5_sibling_key("foo.BDT").unwrap();
}
