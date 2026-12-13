use peanuts_pack::{
    compile_profile_file, diff_kit_impact_files, install_kit_file, pack_version, probe_kit_bytes, probe_kit_file,
    rewrite_nso_file,
};
use pnk_format::{build_pnk_zip, canonical_module_digest, TrustPolicy};
use rewriter::build_uncompressed_nso;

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
