// Peanuts Native Core v2 — Android Pack JNI Smoke Tests
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on upstream Peanuts Native packer architecture by igawa6.

use archives::nup::{build_nup, NupBuildPackage, NupPackageKind};
use archives::pfs0::build_pfs0;
use archives::romfs::build_romfs;
use archives::sarc::build_sarc;
use archives::yaz0::compress_slice as yaz0_compress;
use peanuts_pack::{
    compile_profile_file, diff_kit_impact_files, extract_archive_to_dir, install_kit_file, pack_version,
    probe_kit_bytes, probe_kit_file, rewrite_nso_file, split_shaders_to_dir,
};
use pnk_format::{build_pnk_zip, canonical_module_digest, TrustPolicy};
use rewriter::build_uncompressed_nso;
use shader_split::synth::{
    build_bahs, build_bnsh, build_glslc_single, build_nvn_cs_code, build_nvn_ctl, build_nvn_gfx_code,
};
use shader_split::ShaderStage;

fn build_test_pnk(version: &str, baseline: u32, seeds_bytes: Option<&[u8]>, patches_bytes: Option<&[u8]>) -> Vec<u8> {
    let rt_str = format!(
        "format = \"pnk-runtime/1\"\n[engine]\nfamily = \"custom\"\npreset = \"custom_v1\"\n[metadata]\nbaseline = {baseline}\n"
    );
    let rt = rt_str.as_bytes();
    let mut profile_files: Vec<(&str, &[u8])> = vec![("profile/runtime.toml", rt)];
    let mut entries: Vec<(&str, &[u8], bool)> = vec![("profile/runtime.toml", rt, false)];
    let mut cap_lines = String::from("[capabilities]\nruntime_tuning = true\n");
    let mut profile_impact = "play";
    if let Some(pb) = patches_bytes {
        profile_files.push(("profile/patches.toml", pb));
        entries.push(("profile/patches.toml", pb, false));
        cap_lines.push_str("typed_patches = true\n");
        profile_impact = "code";
    }
    profile_files.sort_by(|a, b| a.0.cmp(b.0));
    let prof_sha = canonical_module_digest(&profile_files);
    let mut mod_lines = format!("profile = {{ sha256 = \"{prof_sha}\", impact = \"{profile_impact}\" }}\n");
    if let Some(sb) = seeds_bytes {
        let seed_sha = canonical_module_digest(&[("seeds/vk_prewarm.bin", sb)]);
        mod_lines.push_str(&format!("seeds = {{ sha256 = \"{seed_sha}\", impact = \"play\" }}\n"));
        entries.push(("seeds/vk_prewarm.bin", sb, false));
    }
    let kit_toml = format!(
        "format = \"pnk/1\"\nid = \"peanuts/0100000000010000\"\ntitle_id = \"0100000000010000\"\n\
        name = \"Test\"\nversion = \"{version}\"\n[abi]\ncore_api = 2\nmin_app = \"0.3.0\"\n\
        profile_schema = 8\nshader_chain = 2\nengine_baseline = {baseline}\n\
        engine_holds = [{{ gate = \"gpu.tex_dead_sweep_v2\", reason = \"Smoke hold\" }}]\n\
        [game]\nprogram_id = \"0100000000010000\"\nengine = \"custom\"\n\
        {cap_lines}[modules]\n{mod_lines}"
    );
    build_pnk_zip(kit_toml.as_bytes(), None, &entries).expect("build_pnk_zip")
}

fn build_synthetic_shader_fixtures() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x1100_0001, 0x1100_0002]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 101);
    let ps_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0101, &[0x2200_0001]);
    let ps_ctl = build_nvn_ctl(ps_code.len() as u32, None, 0, 102);
    let cs_code = build_nvn_cs_code(&[0x3300_0001]);
    let cs_ctl = build_nvn_ctl(cs_code.len() as u32, Some([8, 4, 2]), 16, 103);

    let bnsh = build_bnsh(&[
        &[
            (ShaderStage::Vs, &vs_ctl, &vs_code),
            (ShaderStage::Ps, &ps_ctl, &ps_code),
        ],
        &[(ShaderStage::Cs, &cs_ctl, &cs_code)],
    ]);
    let szs = yaz0_compress(&build_sarc(&[("common.bnsh", &bnsh)]));

    let bahs = build_bahs(&[&[
        (ShaderStage::Vs, &vs_ctl, &vs_code),
        (ShaderStage::Ps, &ps_ctl, &ps_code),
    ]]);

    let loose_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x4400_0001]);
    let loose_ctl = build_nvn_ctl(loose_code.len() as u32, None, 0, 201);
    let dksh = build_glslc_single(&loose_ctl, &loose_code);
    (szs, bahs, dksh)
}

#[test]
fn jni_crate_exports_all_four_pnk_contracts_and_rewrite() {
    assert!(pack_version().starts_with("peanuts-pack-rust/"));

    let tmp = std::env::temp_dir().join("peanuts_jni_smoke_phase2");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // 1. probe_kit (bytes + file) with baseline window and holds
    let zip1 = build_test_pnk("1.0.0", 4, Some(b"seed1"), None);
    let pnk1 = tmp.join("kit1.pnk");
    std::fs::write(&pnk1, &zip1).unwrap();
    let summary = probe_kit_bytes(&zip1).expect("probe_kit_bytes");
    assert!(summary.contains("\"ok\":true"));
    assert!(summary.contains("\"engine_baseline\":4"));
    assert!(summary.contains("\"baseline_status\":\"in_window_with_holds:1\""));
    assert!(summary.contains("\"tier\":\"local_unsigned\""));
    assert!(summary.contains("\"tier_level\":2"));
    assert!(summary.contains("\"runtime_tuning\":\"notice_required\""));
    let summary_file = probe_kit_file(&pnk1, &TrustPolicy::default()).expect("probe_kit_file");
    assert_eq!(summary, summary_file);

    // 2. diff before install -> fresh_install
    let install_dir = tmp.join("installed");
    let fresh = diff_kit_impact_files(&pnk1, &install_dir, &TrustPolicy::default()).expect("fresh diff");
    assert!(fresh.contains("\"ok\":true"));
    assert!(fresh.contains("\"action\":\"fresh_install\""));

    // 3. install_kit rejects Tier 2 without allow_tier2, succeeds with allow_tier2=true and compiles profile.bin
    let err = install_kit_file(&pnk1, &install_dir, &TrustPolicy::default(), false).expect_err("tier 2 blocked");
    assert_eq!(err.code, "tier_gate");
    let inst = install_kit_file(&pnk1, &install_dir, &TrustPolicy::default(), true).expect("install ok");
    assert!(inst.contains("\"ok\":true"));
    assert!(inst.contains("\"extracted_files\":3"));
    assert!(install_dir.join("profile/profile.bin").is_file());
    assert!(install_dir.join("kit.toml").is_file());

    // 4a. diff after changing only seeds -> play_only
    let zip2 = build_test_pnk("1.0.1", 4, Some(b"seed2"), None);
    let pnk2 = tmp.join("kit2.pnk");
    std::fs::write(&pnk2, &zip2).unwrap();
    let diff2 = diff_kit_impact_files(&pnk2, &install_dir, &TrustPolicy::default()).expect("play diff");
    assert!(diff2.contains("\"ok\":true"));
    assert!(diff2.contains("\"action\":\"play_only\""));
    assert!(diff2.contains("\"installed_version\":\"1.0.0\""));

    // 4b. diff after adding patches.toml -> rebuild_code
    let patches_toml = b"format = \"patch-ops/1\"\n[[op]]\nid = \"nop0\"\nop = \"nop\"\nsite = 0x100\nexpect = \"1F 20 03 D5\"\ncount = 1\n";
    let zip3 = build_test_pnk("1.0.2", 4, Some(b"seed2"), Some(patches_toml));
    let pnk3 = tmp.join("kit3.pnk");
    std::fs::write(&pnk3, &zip3).unwrap();
    let diff3 = diff_kit_impact_files(&pnk3, &install_dir, &TrustPolicy::default()).expect("code diff");
    assert!(diff3.contains("\"action\":\"rebuild_code\""));

    // 5. compile_profile_file
    let direct_bin = tmp.join("direct.profile.bin");
    let comp = compile_profile_file(&install_dir.join("profile/runtime.toml"), &direct_bin).expect("compile_profile");
    assert!(comp.contains("\"ok\":true"));
    assert!(comp.contains("\"engine_preset\":\"custom_v1\""));
    assert!(direct_bin.is_file());

    // 6. nativeRewriteNso
    let mut text = vec![0u8; 0x1000];
    text[0..4].copy_from_slice(&0x1400_0002u32.to_le_bytes());
    text[4..8].copy_from_slice(&0x1000u32.to_le_bytes());
    text[0x100..0x104].copy_from_slice(&0xD400_0021u32.to_le_bytes());
    text[0x104..0x108].copy_from_slice(&0xD65F_03C0u32.to_le_bytes());
    let mut ro = vec![0u8; 0x1000];
    ro[0..4].copy_from_slice(b"MOD0");
    let nso = build_uncompressed_nso(&text, &ro, &vec![0u8; 0x1000], 0, [0x44u8; 32]);
    let nso_path = tmp.join("main.nso");
    let out_dir = tmp.join("out");
    std::fs::write(&nso_path, &nso).unwrap();
    let sha_out = rewrite_nso_file(&nso_path, &out_dir, "main", "android").expect("rewrite_nso_file");
    assert_eq!(sha_out.len(), 64);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn jni_crate_split_shaders_across_dir_romfs_pfs0_and_nup() {
    let tmp = std::env::temp_dir().join(format!("peanuts_jni_split_smoke_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let (szs, bahs, dksh) = build_synthetic_shader_fixtures();

    // 1. Directory input (auto mode)
    let romfs_dir = tmp.join("romfs_dir");
    std::fs::create_dir_all(romfs_dir.join("Shader")).unwrap();
    std::fs::write(romfs_dir.join("Shader/common.szs"), &szs).unwrap();
    std::fs::write(romfs_dir.join("Shader/agl.sharcb"), &bahs).unwrap();
    std::fs::write(romfs_dir.join("Shader/loose.dksh"), &dksh).unwrap();

    let dir_out = tmp.join("split_dir_out");
    let dir_json = split_shaders_to_dir(&romfs_dir, &dir_out, "auto").expect("split dir");
    let dir_val: serde_json::Value = serde_json::from_str(&dir_json).unwrap();
    assert_eq!(dir_val["ok"], true);
    assert_eq!(dir_val["mode"], "directory");
    assert_eq!(dir_val["shader_count"], 6);
    assert_eq!(dir_val["unique_count"], 4);
    assert!(dir_out.join("shader_map.tsv").is_file());
    assert!(dir_out.join("shader_facts.tsv").is_file());
    assert!(dir_out.join("pkg").is_dir());

    // 2. RomFS image input (auto + explicit)
    let romfs_img = build_romfs(&[
        ("Shader/common.szs", &szs),
        ("Shader/loose.dksh", &dksh),
    ]);
    let romfs_path = tmp.join("game.romfs");
    std::fs::write(&romfs_path, &romfs_img).unwrap();

    let romfs_out = tmp.join("split_romfs_out");
    let romfs_json = split_shaders_to_dir(&romfs_path, &romfs_out, "").expect("split romfs");
    let romfs_val: serde_json::Value = serde_json::from_str(&romfs_json).unwrap();
    assert_eq!(romfs_val["ok"], true);
    assert_eq!(romfs_val["mode"], "romfs");
    assert_eq!(romfs_val["shader_count"], 4);
    assert_eq!(romfs_val["unique_count"], 4);
    assert!(romfs_out.join("shader_map.tsv").is_file());

    // 3. PFS0 input
    let pfs0_img = build_pfs0(&[("common.szs", &szs), ("loose.dksh", &dksh)]);
    let pfs0_path = tmp.join("pack.pfs0");
    std::fs::write(&pfs0_path, &pfs0_img).unwrap();

    let pfs0_out = tmp.join("split_pfs0_out");
    let pfs0_json = split_shaders_to_dir(&pfs0_path, &pfs0_out, "pfs0").expect("split pfs0");
    let pfs0_val: serde_json::Value = serde_json::from_str(&pfs0_json).unwrap();
    assert_eq!(pfs0_val["ok"], true);
    assert_eq!(pfs0_val["mode"], "pfs0");
    assert_eq!(pfs0_val["unique_count"], 4);

    // 4. NUP input (including subtree selector)
    let nup_img = build_nup(&[NupBuildPackage {
        title_id: 0x0100000000010000,
        version: 0,
        kind: NupPackageKind::Base,
        flags: 0,
        exefs: &[("main.dksh", &dksh)],
        romfs: &[("Shader/common.szs", &szs)],
    }]);
    let nup_path = tmp.join("game.nup");
    std::fs::write(&nup_path, &nup_img).unwrap();

    let nup_out = tmp.join("split_nup_out");
    let nup_json = split_shaders_to_dir(&nup_path, &nup_out, "nup").expect("split nup");
    let nup_val: serde_json::Value = serde_json::from_str(&nup_json).unwrap();
    assert_eq!(nup_val["ok"], true);
    assert_eq!(nup_val["mode"], "nup");
    assert_eq!(nup_val["unique_count"], 4);

    let nup_romfs_out = tmp.join("split_nup_romfs_out");
    let nup_romfs_json =
        split_shaders_to_dir(&nup_path, &nup_romfs_out, "nup:romfs").expect("split nup:romfs");
    let nup_romfs_val: serde_json::Value = serde_json::from_str(&nup_romfs_json).unwrap();
    assert_eq!(nup_romfs_val["ok"], true);
    assert_eq!(nup_romfs_val["mode"], "nup:romfs");
    assert_eq!(nup_romfs_val["unique_count"], 3);

    // 5. Negative mode / missing input
    let bad_mode = split_shaders_to_dir(&romfs_path, &tmp.join("bad"), "bogus").unwrap_err();
    assert_eq!(bad_mode.code, "split_arg");
    let missing = split_shaders_to_dir(&tmp.join("does_not_exist"), &tmp.join("bad2"), "auto").unwrap_err();
    assert_eq!(missing.code, "io");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn jni_crate_extract_archive_streaming_and_traversal_guards() {
    let tmp = std::env::temp_dir().join(format!("peanuts_jni_extract_smoke_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // 1. Yaz0
    let plain = b"Yaz0 streaming payload ".repeat(120);
    let yaz0_path = tmp.join("data.bin.yaz0");
    std::fs::write(&yaz0_path, yaz0_compress(&plain)).unwrap();
    let yaz0_out = tmp.join("out_yaz0");
    let yaz0_json = extract_archive_to_dir(&yaz0_path, &yaz0_out, "").expect("extract yaz0");
    let yaz0_val: serde_json::Value = serde_json::from_str(&yaz0_json).unwrap();
    assert_eq!(yaz0_val["format"], "yaz0");
    assert_eq!(yaz0_val["extracted_files"], 1);
    assert_eq!(yaz0_val["total_bytes"], plain.len() as u64);
    assert_eq!(std::fs::read(yaz0_out.join("data.bin")).unwrap(), plain);

    // 2. PFS0 with filter
    let pfs0_path = tmp.join("exefs.pfs0");
    std::fs::write(
        &pfs0_path,
        build_pfs0(&[("main", b"MAIN_EXE"), ("main.npdm", b"NPDM_META")]),
    )
    .unwrap();
    let pfs0_out = tmp.join("out_pfs0");
    let pfs0_json = extract_archive_to_dir(&pfs0_path, &pfs0_out, "main.npdm").expect("extract pfs0 filtered");
    let pfs0_val: serde_json::Value = serde_json::from_str(&pfs0_json).unwrap();
    assert_eq!(pfs0_val["format"], "pfs0");
    assert_eq!(pfs0_val["extracted_files"], 1);
    assert_eq!(pfs0_val["total_bytes"], 9);
    assert!(pfs0_out.join("main.npdm").is_file());
    assert!(!pfs0_out.join("main").exists());

    // 3. RomFS with nested dirs and prefix filter
    let romfs_path = tmp.join("test.romfs");
    std::fs::write(
        &romfs_path,
        build_romfs(&[
            ("Shader/a.bnsh", b"BNSH_A"),
            ("Shader/sub/b.dksh", b"DKSH_B"),
            ("Audio/bgm.opus", b"OPUS_123"),
        ]),
    )
    .unwrap();
    let romfs_out = tmp.join("out_romfs");
    let romfs_json = extract_archive_to_dir(&romfs_path, &romfs_out, "Shader/").expect("extract romfs");
    let romfs_val: serde_json::Value = serde_json::from_str(&romfs_json).unwrap();
    assert_eq!(romfs_val["format"], "romfs");
    assert_eq!(romfs_val["extracted_files"], 2);
    assert_eq!(romfs_val["total_bytes"], 12);
    assert_eq!(std::fs::read(romfs_out.join("Shader/a.bnsh")).unwrap(), b"BNSH_A");
    assert_eq!(std::fs::read(romfs_out.join("Shader/sub/b.dksh")).unwrap(), b"DKSH_B");
    assert!(!romfs_out.join("Audio/bgm.opus").exists());

    // 4. NUP
    let nup_path = tmp.join("test.nup");
    std::fs::write(
        &nup_path,
        build_nup(&[NupBuildPackage {
            title_id: 0x0100000000010000,
            version: 0,
            kind: NupPackageKind::Base,
            flags: 0,
            exefs: &[("main", b"NUP_MAIN")],
            romfs: &[("Data/cfg.txt", b"CFG")],
        }]),
    )
    .unwrap();
    let nup_out = tmp.join("out_nup");
    let nup_json = extract_archive_to_dir(&nup_path, &nup_out, "").expect("extract nup");
    let nup_val: serde_json::Value = serde_json::from_str(&nup_json).unwrap();
    assert_eq!(nup_val["format"], "nup");
    assert_eq!(nup_val["extracted_files"], 2);
    assert_eq!(nup_val["total_bytes"], 11);
    assert_eq!(std::fs::read(nup_out.join("exefs/main")).unwrap(), b"NUP_MAIN");
    assert_eq!(std::fs::read(nup_out.join("romfs/Data/cfg.txt")).unwrap(), b"CFG");

    // 5. SARC clean extraction
    let sarc_path = tmp.join("clean.sarc");
    std::fs::write(&sarc_path, build_sarc(&[("dir/item.bin", b"SARC_OK")])).unwrap();
    let sarc_out = tmp.join("out_sarc");
    let sarc_json = extract_archive_to_dir(&sarc_path, &sarc_out, "").expect("extract sarc");
    let sarc_val: serde_json::Value = serde_json::from_str(&sarc_json).unwrap();
    assert_eq!(sarc_val["format"], "sarc");
    assert_eq!(sarc_val["extracted_files"], 1);
    assert_eq!(std::fs::read(sarc_out.join("dir/item.bin")).unwrap(), b"SARC_OK");

    // 6. Negative path-traversal rejection (`..` and absolute path `/`)
    let evil_dotdot = tmp.join("evil_dotdot.sarc");
    std::fs::write(
        &evil_dotdot,
        build_sarc(&[("ok.txt", b"ok"), ("../../evil.txt", b"PWN")]),
    )
    .unwrap();
    let evil_out = tmp.join("out_evil_nested/sub");
    let err_dotdot = extract_archive_to_dir(&evil_dotdot, &evil_out, "").unwrap_err();
    assert_eq!(err_dotdot.code, "path_traversal");
    assert!(!tmp.join("evil.txt").exists());
    assert!(!evil_out.join("ok.txt").exists());

    let evil_abs = tmp.join("evil_abs.sarc");
    std::fs::write(&evil_abs, build_sarc(&[("/etc/passwd", b"PWN")])).unwrap();
    let err_abs = extract_archive_to_dir(&evil_abs, &tmp.join("out_evil_abs"), "").unwrap_err();
    assert_eq!(err_abs.code, "path_traversal");

    let _ = std::fs::remove_dir_all(&tmp);
}
