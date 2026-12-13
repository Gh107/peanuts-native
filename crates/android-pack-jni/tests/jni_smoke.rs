use android_pack_jni::{pack_version, probe_kit_bytes, rewrite_nso_file};
use pnk_format::{build_pnk_zip, canonical_module_digest};
use rewriter::build_uncompressed_nso;

#[test]
fn jni_crate_exports_version_probe_and_rewrite() {
    assert!(pack_version().starts_with("peanuts-pack-rust/"));

    let runtime_toml = b"format = \"pnk-runtime/1\"\n[engine]\nfamily = \"custom\"\npreset = \"custom_v1\"\n";
    let sha = canonical_module_digest(&[("profile/runtime.toml", runtime_toml)]);
    let kit_toml = format!(
        "format = \"pnk/1\"\nid = \"peanuts/0100000000010000\"\ntitle_id = \"0100000000010000\"\nname = \"Test\"\nversion = \"1.0\"\n[abi]\ncore_api = 2\nmin_app = \"0.3.0\"\nprofile_schema = 8\nshader_chain = 2\nengine_baseline = 14\n[game]\nprogram_id = \"0100000000010000\"\nengine = \"custom\"\n[capabilities]\nruntime_tuning = true\n[modules]\nprofile = {{ sha256 = \"{sha}\", impact = \"play\" }}\n"
    );
    let zip = build_pnk_zip(kit_toml.as_bytes(), None, &[("profile/runtime.toml", runtime_toml, false)]);
    let summary = probe_kit_bytes(&zip).expect("probe_kit_bytes");
    assert!(summary.contains("\"engine_baseline\":14"));
    assert!(summary.contains("\"title_id\":\"0100000000010000\""));

    let mut text = vec![0u8; 0x1000];
    text[0..4].copy_from_slice(&0x1400_0002u32.to_le_bytes());
    text[4..8].copy_from_slice(&0x1000u32.to_le_bytes());
    text[0x100..0x104].copy_from_slice(&0xD400_0021u32.to_le_bytes()); // svc #1
    text[0x104..0x108].copy_from_slice(&0xD65F_03C0u32.to_le_bytes()); // ret
    let mut ro = vec![0u8; 0x1000];
    ro[0..4].copy_from_slice(b"MOD0");
    let nso = build_uncompressed_nso(&text, &ro, &vec![0u8; 0x1000], 0, [0x44u8; 32]);

    let tmp = std::env::temp_dir().join("peanuts_jni_smoke");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let nso_path = tmp.join("main.nso");
    let out_dir = tmp.join("out");
    std::fs::write(&nso_path, &nso).unwrap();

    let sha_out = rewrite_nso_file(&nso_path, &out_dir, "main", "android").expect("rewrite_nso_file");
    assert_eq!(sha_out.len(), 64);
    assert!(out_dir.join("main.patched.bin").is_file());
    assert!(out_dir.join("main.fixups.tsv").is_file());
    let _ = std::fs::remove_dir_all(&tmp);
}
