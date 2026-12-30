// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Unit, synthetic container, deduplication, and streaming bounds tests for `crates/shader-split`.

use std::collections::BTreeSet;
use std::io::Cursor;

use archives::lz4_block::compress_lz4_block;
use archives::nup::{build_nup, NupBuildPackage, NupPackageKind, NupReader, NupSubtree};
use archives::pfs0::{build_pfs0, Pfs0Reader};
use archives::romfs::{build_romfs, RomFsReader};
use archives::sarc::build_sarc;
use archives::uepak::{
    build_shader_code_archive_v2, build_uepak_v4, build_uepak_v11, ShaderArchiveV2BuildMap,
    ShaderArchiveV2BuildShader, ShaderArchiveV2Payload, UePakBuildCompression, UePakBuildEntry,
};
use archives::unityfs::{
    build_serialized_file, build_synthetic_shader_v17, build_synthetic_shader_v22,
    build_synthetic_subprogram, build_synthetic_text_asset, build_unityfs_bundle, known_tree,
    SynthSerializedObject, SynthSerializedType, TypeTreeNode, UnityFsBuildOptions,
    UnityFsCompression, CLASS_SHADER, CLASS_TEXT_ASSET,
};
use archives::yaz0::compress_slice as yaz0_compress;
use miniz_oxide::deflate::compress_to_vec_zlib;
use shader_split::synth::{
    build_bahs, build_bnsh, build_glslc_multi, build_glslc_single, build_nvn_cs_code,
    build_nvn_ctl, build_nvn_gfx_code, build_spirv_module,
};
use shader_split::{
    extract_glslc, extract_spirv_modules, format_pso_pairs, format_shader_facts, format_shader_map,
    format_shader_pairs, package_record, parse_shader_map, scan_blob, scan_file_path,
    scan_nup_subtree, scan_pfs0, scan_reader, scan_switch_romfs, scan_ue_pak, skey, write_outputs,
    ShaderCollector, ShaderStage, SplitConfig, SplitError, DEFAULT_MAX_BLOB_BYTES, EMPTY_RECORD,
};

#[test]
fn synthetic_bnsh_bahs_glslc_and_tsv_roundtrip() {
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x1111_0001, 0x2222_0002]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 1);

    let ps_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0101, &[0x3333_0003]);
    let ps_ctl = build_nvn_ctl(ps_code.len() as u32, None, 0, 2);

    let cs_code = build_nvn_cs_code(&[0x4444_0004, 0x5555_0005]);
    let cs_ctl = build_nvn_ctl(cs_code.len() as u32, Some([8, 4, 1]), 20, 3);

    let bnsh = build_bnsh(&[
        &[
            (ShaderStage::Vs, &vs_ctl, &vs_code),
            (ShaderStage::Ps, &ps_ctl, &ps_code),
        ],
        &[(ShaderStage::Cs, &cs_ctl, &cs_code)],
    ]);

    let glslc_vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x7777_0007]);
    let glslc_vs_ctl = build_nvn_ctl(glslc_vs_code.len() as u32, None, 0, 4);
    let glslc = build_glslc_single(&glslc_vs_ctl, &glslc_vs_code);

    let bahs_vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x8888_0008]);
    let bahs_vs_ctl = build_nvn_ctl(bahs_vs_code.len() as u32, None, 0, 5);
    let bahs_ps_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0001, &[0x9999_0009]);
    let bahs_ps_ctl = build_nvn_ctl(bahs_ps_code.len() as u32, None, 0, 6);
    let bahs = build_bahs(&[&[
        (ShaderStage::Vs, &bahs_vs_ctl, &bahs_vs_code),
        (ShaderStage::Ps, &bahs_ps_ctl, &bahs_ps_code),
    ]]);

    // Pack BNSH inside a Yaz0-compressed SARC (.szs)
    let sarc = build_sarc(&[("effect.bnsh", &bnsh)]);
    let szs = yaz0_compress(&sarc);

    let cfg = SplitConfig {
        note: "Synthetic Title 0100000000000000".to_string(),
        groups: vec![("Shader/".to_string(), "shd".to_string())],
        key_skip: (0, 0),
        selected_keys: None,
    };
    let mut collector = ShaderCollector::new(cfg);
    scan_blob(&szs, "/Shader/effect.szs", &mut collector).unwrap();
    scan_blob(&glslc, "main", &mut collector).unwrap();
    scan_blob(&bahs, "/Shader/agl.sharcb", &mut collector).unwrap();

    let out = collector.finalize().unwrap();
    assert_eq!(out.rows.len(), 6);

    let map_tsv = format_shader_map(&out);
    assert!(!map_tsv.contains('\r'));
    let parsed = parse_shader_map(&map_tsv).unwrap();
    assert_eq!(parsed, out.rows);

    let facts_tsv = format_shader_facts(&out);
    let cs_key = skey(&cs_ctl, &cs_code, (0, 0));
    assert!(facts_tsv.contains(&format!("{cs_key}\t{{\"local\":[8,4,1],\"shared\":32}}")));

    let pairs_tsv = format_shader_pairs(&out);
    let vs_key = skey(&vs_ctl, &vs_code, (0, 0));
    let ps_key = skey(&ps_ctl, &ps_code, (0, 0));
    assert!(pairs_tsv.contains(&format!("{vs_key}\t{ps_key}\n")));

    let pso_tsv = format_pso_pairs(&out);
    let bvs_key = skey(&bahs_vs_ctl, &bahs_vs_code, (0, 0));
    let bps_key = skey(&bahs_ps_ctl, &bahs_ps_code, (0, 0));
    assert!(pso_tsv.contains(&format!("{bvs_key}\t{bps_key}\n")));

    // Write package files & verify BTCDBTCD framing
    let tmp = std::env::temp_dir().join(format!("pn_shader_split_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let pkg_dir = tmp.join("pkg");
    let map_path = tmp.join("shader_map.tsv");
    let facts_path = tmp.join("shader_facts.tsv");
    let pairs_path = tmp.join("shader_pairs.tsv");
    let pso_path = tmp.join("pso_pairs.tsv");
    write_outputs(
        &out,
        &pkg_dir,
        &map_path,
        &facts_path,
        Some(&pairs_path),
        Some(&pso_path),
    )
    .unwrap();

    let cs_bin = std::fs::read(pkg_dir.join("cs_shd.bin")).unwrap();
    assert_eq!(cs_bin, package_record(&cs_ctl, &cs_code));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn glslc_multi_stage_and_spirv_extraction() {
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x1234]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 10);
    let ps_code = build_nvn_gfx_code(ShaderStage::Ps, 0, &[0x5678]);
    let ps_ctl = build_nvn_ctl(ps_code.len() as u32, None, 0, 11);
    let multi = build_glslc_multi(&[(&vs_ctl, &vs_code), (&ps_ctl, &ps_code)]);

    let extracted = extract_glslc(&multi, "main", true).unwrap();
    assert_eq!(extracted.len(), 2);
    assert_eq!(extracted[0].stage, ShaderStage::Vs);
    assert_eq!(extracted[1].stage, ShaderStage::Ps);
    assert!(extracted[0].source.ends_with("#var"));

    // SPIR-V module extraction (Fragment = execution model 4)
    let spv = build_spirv_module(4, &[(1 << 16) | 54]);
    let spvs = extract_spirv_modules(&spv, "/Shader/test.spv").unwrap();
    assert_eq!(spvs.len(), 1);
    assert_eq!(spvs[0].stage, Some(ShaderStage::Ps));
    assert_eq!(spvs[0].bytes, spv);
}

#[test]
fn deduplication_conflict_aoc_replacement_and_selected_keys() {
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0xAAAA]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 1);
    let key = skey(&vs_ctl, &vs_code, (0, 0));

    // Selected keys mode: unkept key emits EMPTY_RECORD
    let mut sel = BTreeSet::new();
    sel.insert("0000000000000000".to_string());
    let mut c = ShaderCollector::new(SplitConfig {
        selected_keys: Some(sel),
        ..Default::default()
    });
    let glslc = build_glslc_single(&vs_ctl, &vs_code);
    scan_blob(&glslc, "/aoc/1/test.dksh", &mut c).unwrap();
    // Non-DLC copy replaces `/aoc/` source
    scan_blob(&glslc, "/Shader/test.dksh", &mut c).unwrap();
    let out = c.finalize().unwrap();
    assert_eq!(out.rows.len(), 1);
    assert!(out.rows[0].source.starts_with("/Shader/test.dksh"));
    assert!(!out.shaders[&key].kept);

    let tmp = std::env::temp_dir().join(format!("pn_sel_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    write_outputs(
        &out,
        &tmp.join("pkg"),
        &tmp.join("map.tsv"),
        &tmp.join("facts.tsv"),
        None,
        None,
    )
    .unwrap();
    let bin = std::fs::read(tmp.join("pkg/vs_other.bin")).unwrap();
    assert_eq!(bin, EMPTY_RECORD);
    let _ = std::fs::remove_dir_all(&tmp);

    // Key conflict detection: skey hashes first 0x880 bytes while shader_sig hashes ctl+0x20 (0x900) bytes
    let mut c2 = ShaderCollector::new(SplitConfig::default());
    let mut ca = build_nvn_ctl(vs_code.len() as u32, None, 0, 99);
    ca.resize(0x900, 0);
    ca[0x20..0x24].copy_from_slice(&0x900u32.to_le_bytes());
    let mut cb = ca.clone();
    cb[0x890] = 0x77; // outside skey's 0x880 prefix, inside shader_sig's 0x900 length!
    c2.push(shader_split::ExtractedShader {
        source: "/a".to_string(),
        stage: ShaderStage::Vs,
        ctl: ca,
        code: vs_code.clone(),
    })
    .unwrap();
    let err = c2.push(shader_split::ExtractedShader {
        source: "/b".to_string(),
        stage: ShaderStage::Vs,
        ctl: cb,
        code: vs_code,
    });
    assert!(matches!(err, Err(SplitError::KeyConflict { .. })));
}

fn gfpak(entries: &[(u16, Vec<u8>, usize)]) -> Vec<u8> {
    // GFLXPACK, version 0x1000, 0, file count, folder count, file table offset; 0x18 bytes per file {level, compression, length, stored, 0, offset}
    let table = 0x30usize;
    let mut d = vec![0u8; table + 0x18 * entries.len()];
    d[..8].copy_from_slice(b"GFLXPACK");
    d[8..12].copy_from_slice(&0x1000u32.to_le_bytes());
    d[0x10..0x14].copy_from_slice(&(entries.len() as u32).to_le_bytes());
    d[0x18..0x20].copy_from_slice(&(table as u64).to_le_bytes());
    for (i, (ct, stored, len)) in entries.iter().enumerate() {
        let e = table + 0x18 * i;
        let off = d.len();
        d[e + 2..e + 4].copy_from_slice(&ct.to_le_bytes());
        d[e + 4..e + 8].copy_from_slice(&(*len as u32).to_le_bytes());
        d[e + 8..e + 12].copy_from_slice(&(stored.len() as u32).to_le_bytes());
        d[e + 0x10..e + 0x18].copy_from_slice(&(off as u64).to_le_bytes());
        d.extend_from_slice(stored);
    }
    d
}

#[test]
fn gfpak_members_and_tfxo_streams() {
    let vs = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x1111]);
    let ps = build_nvn_gfx_code(ShaderStage::Ps, 0, &[0x2222]);
    let g1 = build_glslc_single(&build_nvn_ctl(vs.len() as u32, None, 0, 1), &vs);
    let g2 = build_glslc_single(&build_nvn_ctl(ps.len() as u32, None, 0, 2), &ps);
    let pak = gfpak(&[(0, g1.clone(), g1.len()), (1, compress_to_vec_zlib(&g2, 6), g2.len()), (2, compress_lz4_block(&g1), g1.len())]);
    let mut c = ShaderCollector::new(SplitConfig::default());
    shader_split::scan_gfpak(&pak, "/bin/archive/a.gfpak", &mut c, DEFAULT_MAX_BLOB_BYTES).unwrap();
    let out = c.finalize().unwrap();
    let mut srcs: Vec<_> = out.rows.iter().map(|r| r.source.clone()).collect();
    srcs.sort();
    assert_eq!(srcs.len(), 2, "entry 2 repeats entry 0");
    assert!(srcs[0].starts_with("/bin/archive/a.gfpak#0") && srcs[1].starts_with("/bin/archive/a.gfpak#1"), "{srcs:?}");
    let oodle = gfpak(&[(3, vec![0; 8], 8)]);
    let mut c = ShaderCollector::new(SplitConfig::default());
    assert!(shader_split::scan_gfpak(&oodle, "/x.gfpak", &mut c, DEFAULT_MAX_BLOB_BYTES).is_err(), "Oodle entries go to the CPython split");

    // a YEBIS effect file: the header text, then control section + code area pairs, as a zlib stream somewhere in main
    let mut tfxo = b".tfxo file\0 hlsl TexUtil_NVN_NX tech_a,vs_a,ps_a\0\0".to_vec();
    let at_vs = tfxo.len();
    tfxo.extend(build_nvn_ctl(vs.len() as u32, None, 0, 3));
    tfxo.extend(&vs);
    let at_ps = tfxo.len();
    tfxo.extend(build_nvn_ctl(ps.len() as u32, None, 0, 4));
    tfxo.extend(&ps);
    let mut main = vec![0x55u8; 0x103];
    main.extend([0x78, 0x9c, 0, 0]);   // a zlib header that is no effect file
    let stream_at = main.len();
    main.extend(compress_to_vec_zlib(&tfxo, 6));
    main.extend([0xaa; 0x40]);
    let mut c = ShaderCollector::new(SplitConfig::default());
    shader_split::scan_tfxo_streams(&main, "main", &mut c, DEFAULT_MAX_BLOB_BYTES).unwrap();
    let out = c.finalize().unwrap();
    let mut srcs: Vec<_> = out.rows.iter().map(|r| r.source.clone()).collect();
    srcs.sort();
    let mut want = vec![format!("main@{stream_at:#x}#TFXO@{at_vs:#x}"), format!("main@{stream_at:#x}#TFXO@{at_ps:#x}")];
    want.sort();
    assert_eq!(srcs, want);
}

#[test]
fn main_keeps_its_last_copy_and_profile_groups() {
    // main's copies of one shader: the last names it (shader_split.py last_entries); another ExeFS file's or a RomFS copy after main does not
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0xBBBB]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 2);
    let key = skey(&vs_ctl, &vs_code, (0, 0));
    let mut c = ShaderCollector::new(SplitConfig::default());
    for src in ["main#BNSH@0x10#var2", "main#BNSH@0x10#var13", "main/subsdk0#BNSH@0x10#var0", "/Shader/a.bfsha"] {
        c.push(shader_split::ExtractedShader { source: src.to_string(), stage: ShaderStage::Vs, ctl: vs_ctl.clone(), code: vs_code.clone() }).unwrap();
    }
    let out = c.finalize().unwrap();
    assert_eq!(out.shaders[&key].source, "main#BNSH@0x10#var13");

    // a profile's split settings, read as games/game.py and shader_split.py read them
    let cfg = SplitConfig::from_game_tsv(
        "# comment\nshader_note\tMy game shaders\nshader_groups\t/Course/=course  /Common/=common\tbad\nshader_groups\t/X/=x\nshader_key_skip\t0x770+0x78\n",
    )
    .unwrap();
    assert_eq!(cfg.note, "My game shaders");
    assert_eq!(cfg.groups, vec![("/Course/".to_string(), "course".to_string()), ("/Common/".to_string(), "common".to_string())], "first row only, words without '=' left out");
    assert_eq!(cfg.key_skip, (0x770, 0x78));
    assert_eq!(cfg.group("/Course/x.bfres"), "course");
    assert_eq!(cfg.group("main#BNSH@0x1"), "main");
    assert_eq!(cfg.group("/Other/y"), "other");
    let none = SplitConfig::from_game_tsv("shader_note\tn\n").unwrap();
    assert!(none.groups.is_empty());
    assert_eq!(none.key_skip, (0, 0));
    assert!(SplitConfig::from_game_tsv("shader_key_skip\t12\n").is_err());
}

#[test]
fn streaming_romfs_pfs0_nup_and_bounded_memory_dedup() {
    // 250 duplicate shaders across RomFS files: total raw shader payload > 2 MB,
    // deduplicated immediately into 2 unique shaders in RAM.
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0xAB; 2048]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 7);
    let glslc = build_glslc_single(&vs_ctl, &vs_code);

    let cs_code = build_nvn_cs_code(&[0xCD; 512]);
    let cs_ctl = build_nvn_ctl(cs_code.len() as u32, Some([16, 1, 1]), 0, 8);
    let cs_bnsh = build_bnsh(&[&[(ShaderStage::Cs, &cs_ctl, &cs_code)]]);

    let mut rom_files: Vec<(String, Vec<u8>)> = Vec::new();
    for i in 0..250 {
        rom_files.push((format!("Shader/dup_{i:03}.dksh"), glslc.clone()));
    }
    rom_files.push(("Effect/fx.bnsh".to_string(), cs_bnsh.clone()));
    let rom_refs: Vec<(&str, &[u8])> = rom_files
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    let romfs_img = build_romfs(&rom_refs);

    let mut collector = ShaderCollector::new(SplitConfig::default());
    let mut rom_reader = RomFsReader::open(Cursor::new(&romfs_img)).unwrap();
    scan_switch_romfs(&mut rom_reader, &mut collector, DEFAULT_MAX_BLOB_BYTES).unwrap();
    assert_eq!(collector.seen_count(), 251);
    assert_eq!(collector.unique_count(), 2);

    // Also test PFS0 and NUP streaming scan
    let pfs0_img = build_pfs0(&[("main", &glslc)]);
    let mut pfs_reader = Pfs0Reader::open(Cursor::new(&pfs0_img)).unwrap();
    scan_pfs0(&mut pfs_reader, "main", &mut collector, DEFAULT_MAX_BLOB_BYTES).unwrap();
    assert_eq!(collector.unique_count(), 2);

    let nup_img = build_nup(&[NupBuildPackage {
        title_id: 0x0100_0000_0001_0000,
        version: 0,
        kind: NupPackageKind::Base,
        flags: 0,
        exefs: &[("main", &glslc)],
        romfs: &[("Effect/fx.bnsh", &cs_bnsh)],
    }]);
    let mut nup_reader = NupReader::open(Cursor::new(&nup_img)).unwrap();
    let pkg = nup_reader.select_package("base").unwrap().clone();
    scan_nup_subtree(
        &mut nup_reader,
        &pkg,
        NupSubtree::Romfs,
        &mut collector,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap();
    assert_eq!(collector.unique_count(), 2);
}

#[test]
fn malformed_containers_and_zip_bomb_rejected() {
    // Yaz0 expanding > NEST * len(file) inside SARC
    let huge_zeros = vec![0u8; 64 * 1024];
    let yaz_member = yaz0_compress(&huge_zeros);
    let sarc = build_sarc(&[("bomb.bin", &yaz_member)]);
    let mut c = ShaderCollector::new(SplitConfig::default());
    // Build a SARC claiming a small outer size won't exceed 16x unless multiple members overlap!
    // Put 20 members pointing to the same Yaz0 blob (or 20 copies of compressed bomb):
    // 20 * 64 KiB = 1.28 MiB > 16 * len(sarc) (~10 KB * 16 = 160 KB)!
    let mut many = Vec::new();
    for i in 0..20 {
        many.push((format!("m{i}.szs"), yaz_member.as_slice()));
    }
    let refs: Vec<(&str, &[u8])> = many.iter().map(|(n, b)| (n.as_str(), *b)).collect();
    let bomb_sarc = build_sarc(&refs);
    let err = scan_blob(&bomb_sarc, "/bomb.sarc", &mut c);
    assert!(matches!(err, Err(SplitError::MalformedContainer { .. })));
    let _ = sarc;

    // Invalid shader_map.tsv row
    assert!(matches!(
        parse_shader_map("package\tindex\tstage\tdm_ctl_sha16\tsource\nbad\t0\tvertex\tshort\t/a\n"),
        Err(SplitError::InvalidMap { line: 2, .. })
    ));
}

fn build_lslg_record(tag: &[u8; 2], ctl: &[u8], code: &[u8]) -> Vec<u8> {
    let mut rec = Vec::new();
    rec.extend_from_slice(b"LSLG");
    rec.extend_from_slice(tag);
    rec.extend_from_slice(b"TestShader\0\0");
    rec.extend_from_slice(&(code.len() as u32).to_le_bytes());
    rec.extend_from_slice(code);
    rec.extend_from_slice(&(ctl.len() as u32).to_le_bytes());
    rec.extend_from_slice(ctl);
    rec.extend_from_slice(&[0u8; 24]);
    rec
}

fn build_unity_pre2019_prog(ctl: &[u8], code: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; 0x10 + ctl.len() + code.len()];
    out[8..12].copy_from_slice(&(ctl.len() as i32).to_le_bytes());
    out[12..16].copy_from_slice(&(code.len() as i32).to_le_bytes());
    out[0x10..0x10 + ctl.len()].copy_from_slice(ctl);
    out[0x10 + ctl.len()..].copy_from_slice(code);
    out
}

fn build_unity_multistage_prog(stages: &[(ShaderStage, &[u8], &[u8])]) -> Vec<u8> {
    let mut header = [-1i32; 24];
    header[..6].fill(0);
    let mut body = Vec::new();
    for &(st, ctl, code) in stages {
        let idx = match st {
            ShaderStage::Vs => 0,
            ShaderStage::Ps => 1,
            ShaderStage::Gs => 2,
            ShaderStage::Hs => 3,
            ShaderStage::Ds => 4,
            ShaderStage::Cs => 5,
            _ => panic!("unsupported Unity NV stage"),
        };
        header[6 + idx] = body.len() as i32;
        header[12 + idx] = ctl.len() as i32;
        header[18 + idx] = code.len() as i32;
        body.extend_from_slice(ctl);
        body.extend_from_slice(code);
    }
    let mut out = Vec::with_capacity(0x60 + body.len());
    for w in header {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out.extend_from_slice(&body);
    out
}

#[test]
fn streaming_ue_pak_ushaderbytecode_v2_and_inline_containers() {
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x1010_0001]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 11);
    let ps_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0003, &[0x2020_0002]);
    let ps_ctl = build_nvn_ctl(ps_code.len() as u32, None, 0, 12);
    let cs_code = build_nvn_cs_code(&[0x3030_0003]);
    let cs_ctl = build_nvn_ctl(cs_code.len() as u32, Some([4, 4, 1]), 32, 13);

    // 1. Standalone .ushaderbytecode v2 with stored VS + LZ4-compressed PS + bare NVN CS
    let lslg_vs = build_lslg_record(b"SV", &vs_ctl, &vs_code);
    let lslg_ps = build_lslg_record(b"SP", &ps_ctl, &ps_code);
    let mut bare_cs = Vec::new();
    bare_cs.extend_from_slice(&[0u8; 8]);
    bare_cs.extend_from_slice(&(cs_code.len() as u32).to_le_bytes());
    bare_cs.extend_from_slice(&cs_code);
    bare_cs.extend_from_slice(&(cs_ctl.len() as u32).to_le_bytes());
    bare_cs.extend_from_slice(&cs_ctl);
    bare_cs.extend_from_slice(&[0u8; 24]);

    let ushader = build_shader_code_archive_v2(
        &[ShaderArchiveV2BuildMap {
            hash: [0x11; 20],
            shader_indices: vec![0, 1, 2],
        }],
        &[
            ShaderArchiveV2BuildShader {
                hash: [0xA1; 20],
                frequency: 0, // vs
                payload: ShaderArchiveV2Payload::Stored(&lslg_vs),
            },
            ShaderArchiveV2BuildShader {
                hash: [0xA2; 20],
                frequency: 3, // ps
                payload: ShaderArchiveV2Payload::Lz4(&lslg_ps),
            },
            ShaderArchiveV2BuildShader {
                hash: [0xA3; 20],
                frequency: 5, // cs
                payload: ShaderArchiveV2Payload::Stored(&bare_cs),
            },
        ],
    );

    let mut c_standalone = ShaderCollector::new(SplitConfig::default());
    scan_blob(&ushader, "/ShaderArchive-Global.ushaderbytecode", &mut c_standalone).unwrap();
    assert_eq!(c_standalone.seen_count(), 3);
    assert_eq!(c_standalone.unique_count(), 3);
    let out_standalone = c_standalone.finalize().unwrap();
    // VS + PS in .ushaderbytecode pair via `#UE` separable pairing
    assert!(!out_standalone.pairs.is_empty());

    // 2. Inline UE .uexp payload (zlib LSLG + LZ4 LSLG) & GlobalShaderCache (raw LSLG + GLSLC)
    let inline_vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x4040_0004]);
    let inline_vs_ctl = build_nvn_ctl(inline_vs_code.len() as u32, None, 0, 21);
    let inline_vs_lslg = build_lslg_record(b"SV", &inline_vs_ctl, &inline_vs_code);
    let inline_vs_zlib = compress_to_vec_zlib(&inline_vs_lslg, 6);

    let inline_ps_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0001, &[0x5050_0005]);
    let inline_ps_ctl = build_nvn_ctl(inline_ps_code.len() as u32, None, 0, 22);
    let inline_ps_lslg = build_lslg_record(b"SP", &inline_ps_ctl, &inline_ps_code);
    let inline_ps_lz4 = compress_lz4_block(&inline_ps_lslg);

    let mut uexp_blob = vec![0xAA; 16];
    uexp_blob.extend_from_slice(&(inline_vs_zlib.len() as u32).to_le_bytes());
    uexp_blob.extend_from_slice(&inline_vs_zlib);
    uexp_blob.extend_from_slice(&[0xBB; 12]);
    uexp_blob.extend_from_slice(&(inline_ps_lz4.len() as u32).to_le_bytes());
    uexp_blob.extend_from_slice(&inline_ps_lz4);
    uexp_blob.extend_from_slice(&(inline_ps_lslg.len() as u32).to_le_bytes());
    uexp_blob.extend_from_slice(&[0u8; 8]);

    let loose_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x6060_0006]);
    let loose_ctl = build_nvn_ctl(loose_code.len() as u32, None, 0, 23);
    let glslc_blob = build_glslc_single(&loose_ctl, &loose_code);

    // Build UE v11 pak with .ushaderbytecode + .uexp + GlobalShaderCache + DELETED tombstone
    let pak_v11 = build_uepak_v11(
        "../../../Game/",
        &[
            UePakBuildEntry {
                path: "Content/ShaderArchive-Main.ushaderbytecode",
                data: &ushader,
                compression: UePakBuildCompression::Zlib,
                encrypted: false,
                block_size: 0x10000,
            },
            UePakBuildEntry {
                path: "Content/Materials/M_Rock.uexp",
                data: &uexp_blob,
                compression: UePakBuildCompression::Lz4,
                encrypted: false,
                block_size: 0x10000,
            },
            UePakBuildEntry {
                path: "Engine/GlobalShaderCache.bin",
                data: &glslc_blob,
                compression: UePakBuildCompression::None,
                encrypted: false,
                block_size: 0,
            },
        ],
        &["Content/OldDeleted.uexp"],
        false,
        None,
    )
    .unwrap();

    // Verify scanning via scan_file_path AND via nested RomFS
    let tmp = std::env::temp_dir().join(format!("pn_ue_pak_split_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let pak_path = tmp.join("pakchunk0-Switch_0_P.pak");
    std::fs::write(&pak_path, &pak_v11).unwrap();

    let mut c_pak_file = ShaderCollector::new(SplitConfig::default());
    scan_file_path(
        &pak_path,
        "Game/Content/Paks/pakchunk0-Switch_0_P.pak",
        &mut c_pak_file,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap();
    // 3 from .ushaderbytecode + 2 from .uexp + 1 from GlobalShaderCache = 6
    assert_eq!(c_pak_file.unique_count(), 6);

    let romfs_with_pak = build_romfs(&[("Paks/chunk0.pak", &pak_v11)]);
    let mut rom_reader = RomFsReader::open(Cursor::new(&romfs_with_pak)).unwrap();
    let mut c_rom = ShaderCollector::new(SplitConfig::default());
    scan_switch_romfs(&mut rom_reader, &mut c_rom, DEFAULT_MAX_BLOB_BYTES).unwrap();
    assert_eq!(c_rom.unique_count(), 6);

    // 3. Encrypted UE v4 pak opened explicitly with AES-256 key
    let aes_key = [0x5Au8; 32];
    let pak_v4_enc = build_uepak_v4(
        "../../../",
        &[UePakBuildEntry {
            path: "Game/M_Secret.uexp",
            data: &uexp_blob,
            compression: UePakBuildCompression::Zlib,
            encrypted: true,
            block_size: 4096,
        }],
        true,
        Some(&aes_key),
    )
    .unwrap();
    let mut c_enc = ShaderCollector::new(SplitConfig::default());
    scan_ue_pak(
        Cursor::new(&pak_v4_enc),
        "/Paks/enc.pak",
        Some(&aes_key),
        &mut c_enc,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap();
    assert_eq!(c_enc.unique_count(), 2);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn streaming_unityfs_shaders_text_assets_and_serialized_files() {
    // 1. Unity 2017.4 pre-2019.3 Shader (class 48) + TextAsset (class 49) GLSLC
    let vs17_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x1111_AAAA]);
    let vs17_ctl = build_nvn_ctl(vs17_code.len() as u32, None, 0, 31);
    let ps17_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0001, &[0x2222_BBBB]);
    let ps17_ctl = build_nvn_ctl(ps17_code.len() as u32, None, 0, 32);

    let sp17_vs = build_synthetic_subprogram(
        201608170,
        1,
        &["FOG_LINEAR"],
        &[],
        &build_unity_pre2019_prog(&vs17_ctl, &vs17_code),
    );
    let sp17_ps = build_synthetic_subprogram(
        201608170,
        2,
        &[],
        &[],
        &build_unity_pre2019_prog(&ps17_ctl, &ps17_code),
    );
    let (tree17, hash17, shader17_payload) =
        build_synthetic_shader_v17("Custom/Legacy17", 18, &sp17_vs, &sp17_ps, true);

    let ta_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x3333_CCCC]);
    let ta_ctl = build_nvn_ctl(ta_code.len() as u32, None, 0, 33);
    let ta_glslc = build_glslc_single(&ta_ctl, &ta_code);
    let ta_payload = build_synthetic_text_asset("shader.switch.vfxsb", &ta_glslc, true);

    let sf17 = build_serialized_file(
        17,
        true,
        "2018.4.2f1",
        true,
        &[
            SynthSerializedType {
                class_id: CLASS_SHADER,
                type_hash: hash17,
                tree: Some(tree17),
            },
            SynthSerializedType {
                class_id: CLASS_TEXT_ASSET,
                type_hash: [0x44; 16],
                tree: Some(TypeTreeNode {
                    type_name: "TextAsset".to_string(),
                    name: "Base".to_string(),
                    byte_size: -1,
                    meta_flag: 0,
                    kids: Vec::new(),
                }),
            },
        ],
        &[
            SynthSerializedObject {
                path_id: 1,
                type_index: 0,
                payload: shader17_payload,
            },
            SynthSerializedObject {
                path_id: 2,
                type_index: 1,
                payload: ta_payload,
            },
        ],
    )
    .unwrap();

    // 2. Unity 2022.3 Shader (class 48) with 0x60 multi-stage NVN + SPIR-V subprogram
    let vs22_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x4444_DDDD]);
    let vs22_ctl = build_nvn_ctl(vs22_code.len() as u32, None, 0, 41);
    let ps22_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0002, &[0x5555_EEEE]);
    let ps22_ctl = build_nvn_ctl(ps22_code.len() as u32, None, 0, 42);
    let sp22_vs_ps = build_synthetic_subprogram(
        202012090,
        1,
        &["INSTANCING_ON"],
        &[],
        &build_unity_multistage_prog(&[
            (ShaderStage::Vs, &vs22_ctl, &vs22_code),
            (ShaderStage::Ps, &ps22_ctl, &ps22_code),
        ]),
    );
    let spv_mod = build_spirv_module(4, &[(1 << 16) | 54]);
    let sp22_spirv = build_synthetic_subprogram(202012090, 2, &[], &[], &spv_mod);

    let (_, hash22, shader22_payload) = build_synthetic_shader_v22(
        "URP/Lit22",
        18,
        &sp22_vs_ps,
        &sp22_spirv,
        b"PARAM_IGNORED",
        true,
    );
    let sf22_stripped = build_serialized_file(
        22,
        true,
        "2022.3.17f1",
        false,
        &[SynthSerializedType {
            class_id: CLASS_SHADER,
            type_hash: hash22,
            tree: None, // resolved via known_tree()
        }],
        &[SynthSerializedObject {
            path_id: 10,
            type_index: 0,
            payload: shader22_payload,
        }],
    )
    .unwrap();
    assert!(known_tree(CLASS_SHADER, &hash22).is_some());

    // Bundle with large .resS blob (skipped without decoding) + sf17 + sf22
    let ress_junk = vec![0x7Eu8; 128 * 1024];
    let bundle = build_unityfs_bundle(
        &UnityFsBuildOptions {
            format: 8,
            info_compression: UnityFsCompression::Lz4,
            block_compression: UnityFsCompression::Lzma,
            blocks_info_at_end: true,
            pad_block_start: true,
            block_size: 32 * 1024,
            ..Default::default()
        },
        &[
            ("archive:/CAB-1/big.resS", &ress_junk),
            ("archive:/CAB-1/sf17", &sf17),
            ("archive:/CAB-1/sf22", &sf22_stripped),
        ],
    )
    .unwrap();

    let tmp = std::env::temp_dir().join(format!("pn_unityfs_split_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let bundle_path = tmp.join("shaders.bundle");
    std::fs::write(&bundle_path, &bundle).unwrap();

    let mut c_bundle = ShaderCollector::new(SplitConfig::default());
    scan_file_path(
        &bundle_path,
        "Data/shaders.bundle",
        &mut c_bundle,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap();
    // sf17: 2 NVN (Shader) + 1 GLSLC (TextAsset) = 3; sf22: 2 NVN (multistage VS+PS) = 2 => 5 NVN + 1 SPIR-V
    assert_eq!(c_bundle.unique_count(), 5);
    assert_eq!(c_bundle.spirv_modules().len(), 1);
    assert_eq!(c_bundle.spirv_modules()[0].stage, Some(ShaderStage::Ps));

    let out_bundle = c_bundle.finalize().unwrap();
    // 1 multi-stage VS+PS pair from sp22 + 1 separable VS->PS cover pair from TextAsset GLSLC
    assert_eq!(out_bundle.pairs.len(), 2);
    assert_eq!(out_bundle.pso_pairs.len(), 1);
    assert_eq!(out_bundle.spirv.len(), 1);

    // Also test standalone SerializedFile via scan_blob and UnityFS nested in NUP
    let mut c_ser = ShaderCollector::new(SplitConfig::default());
    scan_blob(&sf17, "/Data/resources.assets", &mut c_ser).unwrap();
    assert_eq!(c_ser.unique_count(), 3);

    let nup_img = build_nup(&[NupBuildPackage {
        title_id: 0x0100_0000_0001_0001,
        version: 0,
        kind: NupPackageKind::Base,
        flags: 0,
        exefs: &[],
        romfs: &[("Data/StreamingAssets/aa/shaders.bundle", &bundle)],
    }]);
    let mut nup_reader = NupReader::open(Cursor::new(&nup_img)).unwrap();
    let pkg = nup_reader.select_package("base").unwrap().clone();
    let mut c_nup = ShaderCollector::new(SplitConfig::default());
    scan_nup_subtree(
        &mut nup_reader,
        &pkg,
        NupSubtree::Romfs,
        &mut c_nup,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap();
    assert_eq!(c_nup.unique_count(), 5);
    assert_eq!(c_nup.spirv_modules().len(), 1);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn cpk_containers_fast_fail_below_blob_limit() {
    let mut cri = b"CPK ".to_vec();
    cri.extend_from_slice(&[0u8; 64]);
    let mut c = ShaderCollector::new(SplitConfig::default());
    let err = scan_reader(
        Cursor::new(&cri),
        cri.len() as u64,
        "data/data000.cpk",
        "/data/data000.cpk",
        &mut c,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap_err();
    assert!(
        matches!(err, SplitError::Archive(archives::ArchiveError::TruncatedHeader { format: "CPK @UTF", .. })),
        "expected truncated CRI CPK error, got {err:?}"
    );

    let mut d3 = 0xa1b2_c3d4u32.to_le_bytes().to_vec();
    d3.extend_from_slice(&[0u8; 64]);
    let mut c_d3 = ShaderCollector::new(SplitConfig::default());
    let err_d3 = scan_reader(
        Cursor::new(&d3),
        d3.len() as u64,
        "data/patch.cpk",
        "/data/patch.cpk",
        &mut c_d3,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap_err();
    assert!(
        matches!(err_d3, SplitError::MalformedContainer { ref reason, .. } if reason.contains("CPK")),
        "expected D3CPK fast-fail error, got {err_d3:?}"
    );

    // Non-.cpk file sharing the generic 0xa1b2c3d4 prefix must not trigger the D3CPK error.
    let mut c_other = ShaderCollector::new(SplitConfig::default());
    scan_reader(
        Cursor::new(&d3),
        d3.len() as u64,
        "data/other.bin",
        "/data/other.bin",
        &mut c_other,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap();
}

#[test]
fn ue_inline_zlib_probing_is_gated_to_ue_blobs() {
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x9090_0001]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 51);
    let lslg = build_lslg_record(b"SV", &vs_ctl, &vs_code);
    let z = compress_to_vec_zlib(&lslg, 6);
    assert_eq!(z[0], 0x78);

    // Blob has a zlib-compressed LSLG record (0x78 0x9c...) but no raw "LSLG" or UE package tag.
    let mut blob = vec![0x11u8; 16];
    blob.extend_from_slice(&(z.len() as u32).to_le_bytes());
    blob.extend_from_slice(&z);
    blob.extend_from_slice(&[0x22u8; 16]);

    let mut c_non_ue = ShaderCollector::new(SplitConfig::default());
    scan_blob(&blob, "/data/non_ue.bin", &mut c_non_ue).unwrap();
    assert_eq!(
        c_non_ue.unique_count(),
        0,
        "non-UE binary should not trigger UE inline zlib probing"
    );

    let mut c_uexp = ShaderCollector::new(SplitConfig::default());
    scan_blob(&blob, "/Content/Materials/M_Gate.uexp", &mut c_uexp).unwrap();
    assert_eq!(
        c_uexp.unique_count(),
        1,
        ".uexp blob must still extract inline UE shaders"
    );

    // Generic label with UE package tag 0x9e2a83c1 (LE) still triggers inline extraction.
    let mut tagged = 0x9e2a_83c1u32.to_le_bytes().to_vec();
    tagged.extend_from_slice(&blob);
    let mut c_tagged = ShaderCollector::new(SplitConfig::default());
    scan_blob(&tagged, "/data/unnamed_ue_blob.bin", &mut c_tagged).unwrap();
    assert_eq!(c_tagged.unique_count(), 1);
}

#[test]
fn non_shader_media_extensions_skip_before_reading() {
    use std::io::{Read, Seek, SeekFrom};

    struct PanicOnRead;
    impl Read for PanicOnRead {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            panic!("read() must not be called for skipped media extensions");
        }
    }
    impl Seek for PanicOnRead {
        fn seek(&mut self, _pos: SeekFrom) -> std::io::Result<u64> {
            panic!("seek() must not be called for skipped media extensions");
        }
    }

    let skipped = [
        "audio/bank.pck",
        "audio/bank.pcsmt",
        "audio/bank.pcbeb",
    ];
    let mut c = ShaderCollector::new(SplitConfig::default());
    for rel in skipped {
        scan_reader(
            PanicOnRead,
            1024 * 1024,
            rel,
            &format!("/{rel}"),
            &mut c,
            DEFAULT_MAX_BLOB_BYTES,
        )
        .unwrap();
    }
    assert_eq!(c.unique_count(), 0);

    // Monolith shader containers (.wismt/.wismda) must not be silently skipped.
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0xF0F0_0001]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 61);
    let glslc = build_glslc_single(&vs_ctl, &vs_code);
    for rel in ["chr/model.wismt", "map/field.wismda"] {
        let mut c_mono = ShaderCollector::new(SplitConfig::default());
        scan_reader(
            Cursor::new(&glslc),
            glslc.len() as u64,
            rel,
            &format!("/{rel}"),
            &mut c_mono,
            DEFAULT_MAX_BLOB_BYTES,
        )
        .unwrap();
        assert_eq!(c_mono.unique_count(), 1, "{rel} must not be silently dropped");
    }

    // Also verify NUP subtree scan skips Wwise extensions before reading/materializing.
    let nup_img = build_nup(&[NupBuildPackage {
        title_id: 0x0100_0000_0002_0000,
        version: 0,
        kind: NupPackageKind::Base,
        flags: 0,
        exefs: &[],
        romfs: &[
            ("audio/bank.pck", &glslc),
            ("audio/bank.pcsmt", &glslc),
            ("audio/bank.pcbeb", &glslc),
        ],
    }]);
    let mut nup_reader = NupReader::open(Cursor::new(&nup_img)).unwrap();
    let pkg = nup_reader.select_package("base").unwrap().clone();
    let mut c_nup = ShaderCollector::new(SplitConfig::default());
    scan_nup_subtree(
        &mut nup_reader,
        &pkg,
        NupSubtree::Romfs,
        &mut c_nup,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap();
    assert_eq!(c_nup.unique_count(), 0);
}
