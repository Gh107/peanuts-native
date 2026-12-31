// Peanuts Native — Android Pack JNI Smoke Tests
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on upstream Peanuts Native packer architecture by igawa6.

use archives::nup::{build_nup, NupBuildPackage, NupPackageKind};
use archives::pfs0::build_pfs0;
use archives::romfs::build_romfs;
use archives::sarc::build_sarc;
use archives::uepak::{
    build_shader_code_archive_v2, build_uepak_v4, build_uepak_v11, ShaderArchiveV2BuildMap,
    ShaderArchiveV2BuildShader, ShaderArchiveV2Payload, UePakBuildCompression, UePakBuildEntry,
};
use archives::unityfs::{
    build_serialized_file, build_synthetic_text_asset, build_unityfs_bundle, SynthSerializedObject,
    SynthSerializedType, TypeTreeNode, UnityFsBuildOptions, UnityFsCompression, CLASS_TEXT_ASSET,
};
use archives::yaz0::compress_slice as yaz0_compress;
use peanuts_pack::{
    compile_profile_file, diff_kit_impact_files, extract_archive_to_dir, inspect_container_json,
    inspect_container_json_safe, inspect_uepak_json, inspect_unityfs_json, install_kit_file,
    pack_version, parse_spv_pass_spec, probe_kit_bytes, probe_kit_file, rewrite_nso_file,
    rewrite_pack_modules, split_shaders_to_dir, spv_passes_run, spvn_abi, spvn_call, spvn_free,
    spvn_new,
};
use pnk_format::{build_pnk_zip, canonical_module_digest, TrustPolicy};
use rewriter::build_uncompressed_nso;
use shader_split::synth::{
    build_bahs, build_bnsh, build_glslc_single, build_nvn_cs_code, build_nvn_ctl,
    build_nvn_gfx_code, build_spirv_module,
};
use shader_split::ShaderStage;

fn build_test_pnk(version: &str, baseline: u32, seeds_bytes: Option<&[u8]>, patches_bytes: Option<&[u8]>) -> Vec<u8> {
    test_archive(version, baseline, seeds_bytes, patches_bytes, &[])
}

fn test_archive(
    version: &str,
    baseline: u32,
    seeds_bytes: Option<&[u8]>,
    patches_bytes: Option<&[u8]>,
    tables: &[(&str, &[u8])],
) -> Vec<u8> {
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
    if !tables.is_empty() {
        let game = b"title_id\t0100000000010000\nprogram_id\t0100000000010000\nname\tTest\nmodules\tmain\n";
        profile_files.push(("profile/game.tsv", game));
        entries.push(("profile/game.tsv", game, false));
        entries.extend(tables.iter().map(|&(path, bytes)| (path, bytes, false)));
    }
    profile_files.sort_by(|a, b| a.0.cmp(b.0));
    let prof_sha = canonical_module_digest(&profile_files);
    let mut mod_lines = format!("profile = {{ sha256 = \"{prof_sha}\", impact = \"{profile_impact}\" }}\n");
    if !tables.is_empty() {
        let sha = pnk_format::canonical_tree_digest(tables).unwrap();
        mod_lines.push_str(&format!(
            "shaders = {{ sha256 = \"{}\", impact = \"shaders\" }}\n",
            sha["shaders"]
        ));
    }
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

    let tmp = std::env::temp_dir().join(format!("peanuts_jni_smoke_phase2_{}", std::process::id()));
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

#[test]
fn jni_crate_spv_passes_and_container_inspection_and_ue_unity_split() {
    let tmp = std::env::temp_dir().join(format!("peanuts_jni_spv_inspect_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // 1. Re-exported spvn_* C ABI + spv_passes_run
    assert_eq!(spvn_abi(), 1);
    let spv = build_spirv_module(4, &[(1 << 16) | 54]);
    let handle = unsafe { spvn_new(spv.as_ptr(), spv.len()) };
    assert!(!handle.is_null());
    let nins = unsafe { spvn_call(handle, 38, std::ptr::null(), 0) }; // P_NINS
    assert!(nins >= 1);
    unsafe { spvn_free(handle) };

    let spv_in = tmp.join("frag.spv");
    let spv_out = tmp.join("frag.out.spv");
    std::fs::write(&spv_in, &spv).unwrap();
    let passes = parse_spv_pass_spec("[[1],[38]]").unwrap();
    let spv_json = spv_passes_run(&spv_in, Some(&spv_out), &passes).expect("spv_passes_run");
    let spv_val: serde_json::Value = serde_json::from_str(&spv_json).unwrap();
    assert_eq!(spv_val["ok"], true);
    assert_eq!(spv_val["model"], "ps");
    assert_eq!(spv_val["abi_version"], 1);
    assert!(spv_out.is_file());

    let bad_spv = tmp.join("bad.spv");
    std::fs::write(&bad_spv, b"NOT_SPIRV").unwrap();
    let err_spv = spv_passes_run(&bad_spv, None, &passes).unwrap_err();
    assert_eq!(err_spv.code, "spv_parse");

    // 2. inspect_container_json across PFS0, RomFS, SARC, NUP, UEPak, ShaderCodeArchiveV2, UnityFS
    let pfs0_path = tmp.join("a.pfs0");
    std::fs::write(&pfs0_path, build_pfs0(&[("main", b"EXE")])).unwrap();
    let pfs0_ins: serde_json::Value =
        serde_json::from_str(&inspect_container_json(&pfs0_path).unwrap()).unwrap();
    assert_eq!(pfs0_ins["format"], "pfs0");
    assert_eq!(pfs0_ins["entry_count"], 1);

    let romfs_path = tmp.join("a.romfs");
    std::fs::write(&romfs_path, build_romfs(&[("Data/x.bin", b"123")])).unwrap();
    let romfs_ins: serde_json::Value =
        serde_json::from_str(&inspect_container_json(&romfs_path).unwrap()).unwrap();
    assert_eq!(romfs_ins["format"], "romfs");
    assert_eq!(romfs_ins["entry_count"], 1);

    let sarc_path = tmp.join("a.sarc");
    std::fs::write(&sarc_path, build_sarc(&[("m.bin", b"123")])).unwrap();
    let sarc_ins: serde_json::Value =
        serde_json::from_str(&inspect_container_json(&sarc_path).unwrap()).unwrap();
    assert_eq!(sarc_ins["format"], "sarc");
    assert_eq!(sarc_ins["entry_count"], 1);

    let nup_path = tmp.join("a.nup");
    std::fs::write(
        &nup_path,
        build_nup(&[NupBuildPackage {
            title_id: 0x0100_0000_0001_0000,
            version: 0,
            kind: NupPackageKind::Base,
            flags: 0,
            exefs: &[("main", b"EXE")],
            romfs: &[("Data/a.bin", b"A")],
        }]),
    )
    .unwrap();
    let nup_ins: serde_json::Value =
        serde_json::from_str(&inspect_container_json(&nup_path).unwrap()).unwrap();
    assert_eq!(nup_ins["format"], "nup");
    assert_eq!(nup_ins["package_count"], 1);

    // UEPak v11 + ShaderCodeArchiveV2
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x1100_0001]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 50);
    let mut lslg = Vec::new();
    lslg.extend_from_slice(b"LSLGSVShader\0\0\0\0");
    lslg.extend_from_slice(&(vs_code.len() as u32).to_le_bytes());
    lslg.extend_from_slice(&vs_code);
    lslg.extend_from_slice(&(vs_ctl.len() as u32).to_le_bytes());
    lslg.extend_from_slice(&vs_ctl);
    lslg.extend_from_slice(&[0u8; 24]);

    let ushader = build_shader_code_archive_v2(
        &[ShaderArchiveV2BuildMap {
            hash: [0x22; 20],
            shader_indices: vec![0],
        }],
        &[ShaderArchiveV2BuildShader {
            hash: [0x33; 20],
            frequency: 0,
            payload: ShaderArchiveV2Payload::Lz4(&lslg),
        }],
    );
    let ushader_path = tmp.join("Global.ushaderbytecode");
    std::fs::write(&ushader_path, &ushader).unwrap();
    let ush_ins: serde_json::Value =
        serde_json::from_str(&inspect_container_json(&ushader_path).unwrap()).unwrap();
    assert_eq!(ush_ins["format"], "ushaderbytecode_v2");
    assert_eq!(ush_ins["shader_count"], 1);
    assert_eq!(ush_ins["compressed_count"], 1);

    let pak_v11 = build_uepak_v11(
        "../../../Game/",
        &[UePakBuildEntry {
            path: "Content/Global.ushaderbytecode",
            data: &ushader,
            compression: UePakBuildCompression::Zlib,
            encrypted: false,
            block_size: 0x10000,
        }],
        &["Content/Deleted.uexp"],
        false,
        None,
    )
    .unwrap();
    let pak_path = tmp.join("chunk0.pak");
    std::fs::write(&pak_path, &pak_v11).unwrap();
    let pak_ins: serde_json::Value =
        serde_json::from_str(&inspect_container_json(&pak_path).unwrap()).unwrap();
    assert_eq!(pak_ins["format"], "uepak");
    assert_eq!(pak_ins["version"], 11);
    assert_eq!(pak_ins["entry_count"], 1);
    assert_eq!(pak_ins["deleted_count"], 1);

    let key = [0x42u8; 32];
    let pak_v4_enc = build_uepak_v4(
        "../../../",
        &[UePakBuildEntry {
            path: "Game/Global.ushaderbytecode",
            data: &ushader,
            compression: UePakBuildCompression::None,
            encrypted: true,
            block_size: 0x1000,
        }],
        true,
        Some(&key),
    )
    .unwrap();
    let pak_enc_path = tmp.join("enc.pak");
    std::fs::write(&pak_enc_path, &pak_v4_enc).unwrap();
    let pak_enc_key_ins: serde_json::Value =
        serde_json::from_str(&inspect_uepak_json(&pak_enc_path, Some(&hex::encode(key)), true).unwrap())
            .unwrap();
    assert_eq!(pak_enc_key_ins["encrypted_index"], true);
    assert_eq!(pak_enc_key_ins["entry_count"], 1);

    // UnityFS with TextAsset GLSLC
    let ta_glslc = build_glslc_single(&vs_ctl, &vs_code);
    let ta_payload = build_synthetic_text_asset("effect.vfxsb", &ta_glslc, true);
    let sf = build_serialized_file(
        22,
        true,
        "2022.3.17f1",
        true,
        &[SynthSerializedType {
            class_id: CLASS_TEXT_ASSET,
            type_hash: [0x11; 16],
            tree: Some(TypeTreeNode {
                type_name: "TextAsset".to_string(),
                name: "Base".to_string(),
                byte_size: -1,
                meta_flag: 0,
                kids: Vec::new(),
            }),
        }],
        &[SynthSerializedObject {
            path_id: 1,
            type_index: 0,
            payload: ta_payload,
        }],
    )
    .unwrap();
    let bundle = build_unityfs_bundle(
        &UnityFsBuildOptions {
            format: 8,
            info_compression: UnityFsCompression::Lz4,
            block_compression: UnityFsCompression::Lz4,
            ..Default::default()
        },
        &[("archive:/CAB-1/CAB-1", &sf)],
    )
    .unwrap();
    let bundle_path = tmp.join("test.bundle");
    std::fs::write(&bundle_path, &bundle).unwrap();
    let ufs_ins: serde_json::Value =
        serde_json::from_str(&inspect_unityfs_json(&bundle_path, true).unwrap()).unwrap();
    assert_eq!(ufs_ins["format"], "unityfs");
    assert_eq!(ufs_ins["node_count"], 1);
    assert_eq!(ufs_ins["serialized_node_count"], 1);

    // Unrecognized container safe JSON
    let safe_err: serde_json::Value =
        serde_json::from_str(&inspect_container_json_safe(&bad_spv)).unwrap();
    assert_eq!(safe_err["ok"], false);
    assert_eq!(safe_err["code"], "archive_format");

    // 3. split_shaders_to_dir auto-detect on uepak + unityfs
    let split_pak_out = tmp.join("split_pak");
    let split_pak: serde_json::Value = serde_json::from_str(
        &split_shaders_to_dir(&pak_path, &split_pak_out, "auto").unwrap(),
    )
    .unwrap();
    assert_eq!(split_pak["mode"], "uepak");
    assert_eq!(split_pak["unique_count"], 1);

    let split_ufs_out = tmp.join("split_ufs");
    let split_ufs: serde_json::Value = serde_json::from_str(
        &split_shaders_to_dir(&bundle_path, &split_ufs_out, "auto").unwrap(),
    )
    .unwrap();
    assert_eq!(split_ufs["mode"], "unityfs");
    assert_eq!(split_ufs["unique_count"], 1);

    let _ = std::fs::remove_dir_all(&tmp);
}

fn make_test_nso(bid_byte: u8, insn_at_100: u32) -> Vec<u8> {
    let mut text = vec![0u8; 0x1000];
    text[0..4].copy_from_slice(&0x1400_0002u32.to_le_bytes());
    text[4..8].copy_from_slice(&0x1000u32.to_le_bytes());
    text[0x100..0x104].copy_from_slice(&insn_at_100.to_le_bytes());
    text[0x104..0x108].copy_from_slice(&0xD65F_03C0u32.to_le_bytes());
    let mut ro = vec![0u8; 0x1000];
    ro[0..4].copy_from_slice(b"MOD0");
    build_uncompressed_nso(&text, &ro, &vec![0u8; 0x1000], 0, [bid_byte; 32])
}

#[test]
fn jni_crate_rewrite_pack_multimodule_nup_patches_and_variants() {
    let tmp = std::env::temp_dir().join(format!("peanuts_jni_rewrite_pack_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // Base has (main, sdk); Update 65536 has (main, subsdk0, sdk)
    let base_main = make_test_nso(0x11, 0xD503_201F);
    let base_sdk = make_test_nso(0x12, 0xD503_201F);
    let upd_main = make_test_nso(0x21, 0xD400_0021); // svc #1 at 0x100
    let upd_subsdk0 = make_test_nso(0x22, 0xD503_201F);
    let upd_sdk = make_test_nso(0x23, 0xD503_201F);

    let nup_path = tmp.join("multi.nup");
    std::fs::write(
        &nup_path,
        build_nup(&[
            NupBuildPackage {
                title_id: 0x0100_0000_0001_0000,
                version: 0,
                kind: NupPackageKind::Base,
                flags: 0,
                exefs: &[("main", &base_main), ("sdk", &base_sdk)],
                romfs: &[("Data/base.txt", b"b")],
            },
            NupBuildPackage {
                title_id: 0x0100_0000_0001_0000,
                version: 65536,
                kind: NupPackageKind::Update,
                flags: 0,
                exefs: &[
                    ("main", &upd_main),
                    ("subsdk0", &upd_subsdk0),
                    ("sdk", &upd_sdk),
                ],
                romfs: &[("Data/upd.txt", b"u")],
            },
        ]),
    )
    .unwrap();

    let game_dir = tmp.join("game");
    std::fs::create_dir_all(&game_dir).unwrap();
    let b_main = "11".repeat(16);
    let b_sdk = "12".repeat(16);
    let u_main = "21".repeat(16);
    let u_sub0 = "22".repeat(16);
    let u_sdk = "23".repeat(16);

    // Register Base (main, sdk) and Update (main, subsdk0, sdk), plus a 60fps variant.
    // Note: u_sub0 is intentionally omitted from the Update build row so subsdk0 tests unregistered match.tsv emission.
    std::fs::write(
        game_dir.join("game.tsv"),
        format!(
            "title_id\t0x0100000000010000\n\
             modules\tmain subsdk0 sdk\n\
             build\tv0\t1.0.0\tmain={b_main}\tsdk={b_sdk}\n\
             build\tv65536\t1.1.0\tmain={u_main}\tsdk={u_sdk}\n\
             variant\t60\tmain\t60fps\n"
        ),
    )
    .unwrap();
    // patches.tsv: cut on u_main (replaces svc #1 with nop), variant_cut 60 on u_main (0x104 ret -> nop? keep 0x100 nop->movz)
    // Put a second instruction cut at 0x108 in variant_cut so it does not overlap 0x100!
    std::fs::write(
        game_dir.join("patches.tsv"),
        format!(
            "format\t1\n\
             cut\t{u_main}\t0x100\t210000d4\t1f2003d5\treplace svc\n\
             variant_cut\t60\t{u_main}\t0x108\t00000000\t1f2003d5\t60fps cut\n"
        ),
    )
    .unwrap();
    let sdk_tsv = tmp.join("sdk_patches.tsv");
    std::fs::write(
        &sdk_tsv,
        format!(
            "format\t1\n\
             keep\t{b_sdk}\tkeep base sdk\n\
             cut\t{u_sdk}\t0x100\t1f2003d5\t200080d2\tsdk cut\n"
        ),
    )
    .unwrap();

    // 1. Default NUP selector (selects update/65536), all 3 modules + variant 60
    let out1 = tmp.join("pack_upd");
    let json1 = rewrite_pack_modules(
        nup_path.to_str().unwrap(),
        &out1,
        &game_dir,
        Some(&sdk_tsv),
        "",
        None,
    )
    .expect("rewrite_pack_modules update");
    let v1: serde_json::Value = serde_json::from_str(&json1).unwrap();
    assert_eq!(v1["ok"], true);
    assert_eq!(v1["modules_count"], 3);
    assert_eq!(v1["modules"].as_array().unwrap().len(), 3);
    assert_eq!(v1["variants"].as_array().unwrap().len(), 1);
    assert_eq!(v1["variants"][0]["variant"], "60");
    assert_eq!(v1["variants"][0]["name"], "main");
    for m in ["main", "subsdk0", "sdk"] {
        assert!(out1.join(format!("{m}.patched.bin")).is_file(), "missing {m}.patched.bin");
        assert!(out1.join(format!("{m}.fixups.tsv")).is_file(), "missing {m}.fixups.tsv");
        assert!(out1.join(format!("{m}.gates.tsv")).is_file(), "missing {m}.gates.tsv");
        assert!(out1.join(format!("{m}.cuts.tsv")).is_file(), "missing {m}.cuts.tsv");
    }
    // the rewriter's lines come with each module, and a finished pack answers whether it lacks a rule
    assert_eq!(v1["variants"][0]["log"][0], "main: variant 60: 1 cuts added");
    assert_eq!(pack_pipeline::pack_lacks(&out1, "main").unwrap(), None);
    assert!(pack_pipeline::pack_lacks(&out1, "subsdk7").is_err());
    // tables that cannot be read are no answer, never "nothing is missing"
    let changed = std::fs::read(out1.join("sdk.changed.tsv")).unwrap();
    std::fs::write(out1.join("sdk.changed.tsv"), "0x100\n").unwrap();
    assert!(pack_pipeline::pack_lacks(&out1, "sdk").is_err());
    std::fs::write(out1.join("sdk.changed.tsv"), changed).unwrap();
    assert_eq!(pack_pipeline::pack_lacks(&out1, "sdk").unwrap(), None);
    assert!(out1.join("60/main.patched.bin").is_file());
    assert_ne!(
        std::fs::read(out1.join("main.patched.bin")).unwrap(),
        std::fs::read(out1.join("60/main.patched.bin")).unwrap()
    );
    let sdk_cuts = std::fs::read_to_string(out1.join("sdk.cuts.tsv")).unwrap();
    assert!(sdk_cuts.contains("sdk cut"), "sdk_patches.tsv cut missing: {sdk_cuts}");
    let main_cuts = std::fs::read_to_string(out1.join("main.cuts.tsv")).unwrap();
    assert!(main_cuts.contains("replace svc"), "patches.tsv cut missing: {main_cuts}");
    assert!(!out1.join("sdk.match.tsv").exists(), "registered sdk must not emit sdk.match.tsv");

    // Unregistered sdk build emits sdk.match.tsv listing registered builds with cuts and built-in SDK match rules
    let unreg_dir = tmp.join("exefs_unreg_sdk");
    std::fs::create_dir_all(&unreg_dir).unwrap();
    std::fs::write(unreg_dir.join("main"), &upd_main).unwrap();
    std::fs::write(unreg_dir.join("sdk"), make_test_nso(0x24, 0xD503_201F)).unwrap();
    let out_unreg = tmp.join("pack_unreg_sdk");
    rewrite_pack_modules(
        unreg_dir.to_str().unwrap(),
        &out_unreg,
        &game_dir,
        Some(&sdk_tsv),
        "main,sdk",
        None,
    )
    .expect("rewrite unregistered sdk");
    let sdk_match = std::fs::read_to_string(out_unreg.join("sdk.match.tsv")).unwrap();
    assert!(sdk_match.contains(&format!("registered\t{u_sdk}\t1.1.0\t1")));
    assert!(sdk_match.contains("sdk\tAddressRegionManager"));

    // 2. Explicit #base selector: dump_modules auto-selects only (main, sdk) matching Base's build row!
    let out2 = tmp.join("pack_base");
    let json2 = rewrite_pack_modules(
        &format!("{}#base", nup_path.display()),
        &out2,
        &game_dir,
        Some(&sdk_tsv),
        "",
        None,
    )
    .expect("rewrite_pack_modules #base");
    let v2: serde_json::Value = serde_json::from_str(&json2).unwrap();
    assert_eq!(v2["ok"], true);
    assert_eq!(v2["modules_count"], 2);
    assert_eq!(v2["modules"][0]["name"], "main");
    assert_eq!(v2["modules"][1]["name"], "sdk");
    assert!(!out2.join("subsdk0.patched.bin").exists());

    // 3. exefs/ directory input with explicit modulesCsv and explicit variant="60"
    let exefs_dir = tmp.join("exefs_dir");
    std::fs::create_dir_all(&exefs_dir).unwrap();
    std::fs::write(exefs_dir.join("main"), &upd_main).unwrap();
    std::fs::write(exefs_dir.join("subsdk0"), &upd_subsdk0).unwrap();
    std::fs::write(exefs_dir.join("sdk"), &upd_sdk).unwrap();
    let out3 = tmp.join("pack_dir");
    let json3 = rewrite_pack_modules(
        exefs_dir.to_str().unwrap(),
        &out3,
        &game_dir,
        Some(&sdk_tsv),
        "main,sdk",
        Some("60"),
    )
    .expect("rewrite_pack_modules dir");
    let v3: serde_json::Value = serde_json::from_str(&json3).unwrap();
    assert_eq!(v3["ok"], true);
    assert_eq!(v3["modules_count"], 2);
    assert_eq!(v3["modules"][0]["variant"], "60");
    assert_eq!(
        std::fs::read(out3.join("main.patched.bin")).unwrap(),
        std::fs::read(out1.join("60/main.patched.bin")).unwrap()
    );

    // 4. Negative: patches.py in game_dir is rejected cleanly
    let py_game = tmp.join("game_py");
    std::fs::create_dir_all(&py_game).unwrap();
    std::fs::write(py_game.join("game.tsv"), "modules\tmain\n").unwrap();
    std::fs::write(py_game.join("patches.py"), "CUTS = {}\n").unwrap();
    let err_py = rewrite_pack_modules(
        exefs_dir.to_str().unwrap(),
        &tmp.join("pack_py_err"),
        &py_game,
        None,
        "",
        None,
    )
    .unwrap_err();
    assert_eq!(err_py.code, "patches_py");

    // 5. Negative: mid-pack failure cleans up partial outputs from earlier modules
    let bad_dir = tmp.join("exefs_bad");
    std::fs::create_dir_all(&bad_dir).unwrap();
    std::fs::write(bad_dir.join("main"), &upd_main).unwrap();
    std::fs::write(bad_dir.join("sdk"), b"NOT_AN_NSO").unwrap();
    let out_partial = tmp.join("pack_partial");
    let err_bad = rewrite_pack_modules(
        bad_dir.to_str().unwrap(),
        &out_partial,
        &game_dir,
        Some(&sdk_tsv),
        "main,sdk",
        None,
    )
    .unwrap_err();
    assert_eq!(err_bad.code, "nso");
    assert!(!out_partial.join("main.patched.bin").exists());

    // Silence unused variable warning for u_sub0
    assert_eq!(u_sub0.len(), 32);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn jni_split_scans_embedded_nup_addons_and_prefers_base_sources() {
    let tmp = std::env::temp_dir().join(format!("peanuts_jni_smoke_nup_addons_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let shared_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x9900_0001]);
    let shared_ctl = build_nvn_ctl(shared_code.len() as u32, None, 0, 701);
    let shared_dksh = build_glslc_single(&shared_ctl, &shared_code);

    let old_addon_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0001, &[0x9900_0002]);
    let old_addon_ctl = build_nvn_ctl(old_addon_code.len() as u32, None, 0, 702);
    let old_addon_dksh = build_glslc_single(&old_addon_ctl, &old_addon_code);

    let new_addon_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0001, &[0x9900_0003]);
    let new_addon_ctl = build_nvn_ctl(new_addon_code.len() as u32, None, 0, 703);
    let new_addon_dksh = build_glslc_single(&new_addon_ctl, &new_addon_code);

    let second_addon_code = build_nvn_cs_code(&[0x9900_0004]);
    let second_addon_ctl = build_nvn_ctl(second_addon_code.len() as u32, Some([4, 4, 1]), 0, 704);
    let second_addon_dksh = build_glslc_single(&second_addon_ctl, &second_addon_code);

    let nup_bytes = build_nup(&[
        NupBuildPackage {
            title_id: 0x0100_0000_0005_0000,
            version: 0,
            kind: NupPackageKind::Base,
            flags: 0,
            exefs: &[],
            romfs: &[("Shader/UpdateShared.dksh", &shared_dksh)],
        },
        NupBuildPackage {
            title_id: 0x0100_0000_0005_0000,
            version: 65536,
            kind: NupPackageKind::Update,
            flags: 0,
            exefs: &[],
            romfs: &[("Shader/UpdateShared.dksh", &shared_dksh)],
        },
        NupBuildPackage {
            title_id: 0x0100_0000_0005_1001,
            version: 0,
            kind: NupPackageKind::Addon,
            flags: 0,
            exefs: &[],
            romfs: &[("Shader/OldDlc1.dksh", &old_addon_dksh)],
        },
        NupBuildPackage {
            title_id: 0x0100_0000_0005_1001,
            version: 65536,
            kind: NupPackageKind::Addon,
            flags: 0,
            exefs: &[],
            romfs: &[
                ("Shader/NewDlc1.dksh", &new_addon_dksh),
                ("Shader/UpdateShared.dksh", &shared_dksh),
            ],
        },
        NupBuildPackage {
            title_id: 0x0100_0000_0005_1002,
            version: 0,
            kind: NupPackageKind::Addon,
            flags: 0,
            exefs: &[],
            romfs: &[("Shader/Dlc2.dksh", &second_addon_dksh)],
        },
    ]);

    let nup_path = tmp.join("game.nup");
    std::fs::write(&nup_path, &nup_bytes).unwrap();

    let out_dir = tmp.join("split_full");
    let json = split_shaders_to_dir(&nup_path, &out_dir, "nup:update/65536").expect("split nup with addons");
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["unique_count"], 3);

    let map_tsv = std::fs::read_to_string(out_dir.join("shader_map.tsv")).unwrap();
    assert!(map_tsv.contains("\t/Shader/UpdateShared.dksh"));
    assert!(!map_tsv.contains("\t/aoc/1/Shader/UpdateShared.dksh"));
    assert!(map_tsv.contains("\t/aoc/1/Shader/NewDlc1.dksh"));
    assert!(!map_tsv.contains("OldDlc1"));
    assert!(map_tsv.contains("\t/aoc/2/Shader/Dlc2.dksh"));

    // Single-subtree mode (nup:<sel>@romfs) keeps add-ons excluded.
    let out_sub = tmp.join("split_sub");
    let json_sub =
        split_shaders_to_dir(&nup_path, &out_sub, "nup:update/65536@romfs").expect("split subtree only");
    let vs: serde_json::Value = serde_json::from_str(&json_sub).unwrap();
    assert_eq!(vs["unique_count"], 1);

    // Explicit nup:addon/<tid> selector scans only the selected add-on tagged with /aoc/<idx>.
    let out_addon = tmp.join("split_addon_only");
    let json_addon = split_shaders_to_dir(&nup_path, &out_addon, "nup:addon/0100000000051002")
        .expect("split explicit addon");
    let va: serde_json::Value = serde_json::from_str(&json_addon).unwrap();
    assert_eq!(va["unique_count"], 1);
    let addon_map = std::fs::read_to_string(out_addon.join("shader_map.tsv")).unwrap();
    assert!(addon_map.contains("\t/aoc/2/Shader/Dlc2.dksh"));
    assert!(!addon_map.contains("UpdateShared"));
    assert!(!addon_map.contains("NewDlc1"));

    // Update TID (0x...0800) with a foreign add-on sharing low 12 bits (0x001) ignores the foreign add-on.
    let foreign_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x9900_0005]);
    let foreign_ctl = build_nvn_ctl(foreign_code.len() as u32, None, 0, 705);
    let foreign_dksh = build_glslc_single(&foreign_ctl, &foreign_code);
    let nup_tid_bytes = build_nup(&[
        NupBuildPackage {
            title_id: 0x0100_0000_0005_0000,
            version: 0,
            kind: NupPackageKind::Base,
            flags: 0,
            exefs: &[],
            romfs: &[("Shader/UpdateShared.dksh", &shared_dksh)],
        },
        NupBuildPackage {
            title_id: 0x0100_0000_0005_0800,
            version: 65536,
            kind: NupPackageKind::Update,
            flags: 0,
            exefs: &[],
            romfs: &[("Shader/UpdateShared.dksh", &shared_dksh)],
        },
        NupBuildPackage {
            title_id: 0x0100_9999_0000_1001,
            version: 131072,
            kind: NupPackageKind::Addon,
            flags: 0,
            exefs: &[],
            romfs: &[("Shader/Foreign.dksh", &foreign_dksh)],
        },
        NupBuildPackage {
            title_id: 0x0100_0000_0005_1001,
            version: 65536,
            kind: NupPackageKind::Addon,
            flags: 0,
            exefs: &[],
            romfs: &[("Shader/NewDlc1.dksh", &new_addon_dksh)],
        },
    ]);
    let nup_tid_path = tmp.join("tid_filter.nup");
    std::fs::write(&nup_tid_path, &nup_tid_bytes).unwrap();
    let out_tid = tmp.join("split_tid_filter");
    let json_tid = split_shaders_to_dir(&nup_tid_path, &out_tid, "nup:update/65536")
        .expect("split update with foreign addon");
    let vt: serde_json::Value = serde_json::from_str(&json_tid).unwrap();
    assert_eq!(vt["unique_count"], 2);
    let tid_map = std::fs::read_to_string(out_tid.join("shader_map.tsv")).unwrap();
    assert!(tid_map.contains("\t/aoc/1/Shader/NewDlc1.dksh"));
    assert!(!tid_map.contains("Foreign"));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn jni_crate_feed_verification_and_streaming_overlay_plan() {
    use ed25519_dalek::{Signer, SigningKey};
    use peanuts_pack::feed::verify_and_filter_feed_json;
    use peanuts_pack::streaming_overlay::{normalize_rel_path, plan_streaming_overlay_json};

    let tmp = std::env::temp_dir().join(format!("peanuts_jni_phase3_smoke_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // 1. Feed verification & diff against rt-config epoch window
    let floor = rt_config::PN_EPOCH_FLOOR;
    let current = rt_config::PN_EPOCH_CURRENT;
    let feed_json = serde_json::json!({
        "version": 1,
        "channel": "official",
        "generated_at": "2026-12-14T12:00:00Z",
        "kits": [
            {
                "title_id": "0100000000010000",
                "name": "SmokeKit",
                "kit_version": "1.0.0",
                "tier": "official",
                "engine_baseline": current,
                "core_api": 2,
                "sha256": "11".repeat(32),
                "download_url": "https://example.invalid/smoke-1.0.0.pnk"
            },
            {
                "title_id": "0100000000020000",
                "name": "FutureKit",
                "kit_version": "2.0.0",
                "tier": "trusted",
                "engine_baseline": current + 1,
                "core_api": 2,
                "sha256": "22".repeat(32),
                "download_url": "https://example.invalid/future-2.0.0.pnk"
            }
        ]
    })
    .to_string();
    let sk = SigningKey::from_bytes(&[0x33u8; 32]);
    let sig_hex = hex::encode(sk.sign(feed_json.as_bytes()).to_bytes());
    let pk_hex = hex::encode(sk.verifying_key().to_bytes());

    let res_json = verify_and_filter_feed_json(&feed_json, &sig_hex, &pk_hex, "[]", floor, current);
    let res: serde_json::Value = serde_json::from_str(&res_json).unwrap();
    assert_eq!(res["ok"], true);
    assert_eq!(res["signature_verified"], true);
    assert_eq!(res["entries"][0]["action"], "install");
    assert_eq!(res["entries"][1]["action"], "incompatible_epoch");

    let bad_res_json = verify_and_filter_feed_json(
        &feed_json.replacen("SmokeKit", "BadKit", 1),
        &sig_hex,
        &pk_hex,
        "[]",
        floor,
        current,
    );
    let bad_res: serde_json::Value = serde_json::from_str(&bad_res_json).unwrap();
    assert_eq!(bad_res["ok"], false);
    assert_eq!(bad_res["signature_verified"], false);

    // 2. Streaming overlay planner over synthetic RomFS + traversal/size guards
    assert!(normalize_rel_path("../etc/passwd").is_err());
    assert!(normalize_rel_path("C:\\Windows\\System32").is_err());

    let romfs_path = tmp.join("smoke.romfs");
    std::fs::write(&romfs_path, build_romfs(&[("Data/cfg.bin", b"CFG0")])).unwrap();
    let spec_json = serde_json::json!({
        "max_entry_bytes": 64,
        "entries": [
            { "target_rel_path": "Data/cfg.bin", "op": "replace", "byte_size": 16 },
            { "target_rel_path": "../escape", "op": "add", "byte_size": 4 }
        ]
    })
    .to_string();
    let plan_json = plan_streaming_overlay_json("", romfs_path.to_str().unwrap(), &spec_json);
    let plan: serde_json::Value = serde_json::from_str(&plan_json).unwrap();
    assert_eq!(plan["ok"], true);
    assert_eq!(plan["container_kind"], "romfs");
    assert_eq!(plan["base_entries_scanned"], 1);
    assert_eq!(plan["total_bytes"], 16);
    assert_eq!(plan["planned_files"].as_array().unwrap().len(), 1);
    assert_eq!(plan["rejected"].as_array().unwrap().len(), 1);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn install_checks_build_tables_before_reporting_success() {
    let tmp = std::env::temp_dir().join(format!("pnk_tables_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let pnk = tmp.join("test.pnk");
    let map = "ps_main.bin\t0\tpixel\t0123456789abcdef\tmain\n";
    for (i, (row, pairs, facts, problem)) in [
        (map.to_string(), Some(""), "", ""),
        (map.replace("\t0\t", "\t99\t"), Some(""), "", "shader_map.tsv:1"),
        (String::from("# empty"), Some(""), "", "shader_map.tsv"),
        (map.replace("main\n", "main\textra\n"), Some(""), "", "shader_map.tsv:1"),
        (map.replace("pixel", "vertex"), Some(""), "", "shader_map.tsv:1"),
        (map.replace('\n', "\r\n"), Some(""), "", "shader_map.tsv:1"),
        (map.to_string(), Some("bad\tbad"), "", "shader_pairs.tsv:1"),
        (
            map.to_string(),
            Some(""),
            "0000000000000000\t{bad}",
            "shader_facts.tsv:1",
        ),
        (map.to_string(), None, "", "shader_pairs.tsv"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut tables = vec![
            ("shaders/base/shader_map.tsv", row.as_bytes()),
            ("shaders/base/shader_facts.tsv", facts.as_bytes()),
        ];
        if let Some(pairs) = pairs {
            tables.push(("shaders/base/shader_pairs.tsv", pairs.as_bytes()));
        }
        std::fs::write(&pnk, test_archive("1.0.0", 4, None, None, &tables)).unwrap();
        let result = install_kit_file(&pnk, &tmp.join(i.to_string()), &TrustPolicy::default(), true);
        if problem.is_empty() {
            result.unwrap();
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.code, "tables", "{error}");
            assert!(error.message.contains(problem), "{error}");
        }
    }
    std::fs::remove_dir_all(tmp).unwrap();
}
