// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Unit, synthetic container, deduplication, and streaming bounds tests for `crates/shader-split`.

use std::collections::BTreeSet;
use std::io::Cursor;

use archives::nup::{build_nup, NupBuildPackage, NupPackageKind, NupReader, NupSubtree};
use archives::pfs0::{build_pfs0, Pfs0Reader};
use archives::romfs::{build_romfs, RomFsReader};
use archives::sarc::build_sarc;
use archives::yaz0::compress_slice as yaz0_compress;
use shader_split::synth::{
    build_bahs, build_bnsh, build_glslc_multi, build_glslc_single, build_nvn_cs_code,
    build_nvn_ctl, build_nvn_gfx_code, build_spirv_module,
};
use shader_split::{
    extract_glslc, extract_spirv_modules, format_pso_pairs, format_shader_facts, format_shader_map,
    format_shader_pairs, package_record, parse_shader_map, scan_blob, scan_nup_subtree, scan_pfs0,
    scan_switch_romfs, skey, write_outputs, ShaderCollector, ShaderStage, SplitConfig, SplitError,
    DEFAULT_MAX_BLOB_BYTES, EMPTY_RECORD,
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
