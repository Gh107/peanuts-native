use std::collections::{HashMap, HashSet};

use ed25519_dalek::{Signer, SigningKey};
use pnk_format::{
    build_pnk_zip, canonical_module_digest, format_signature_line, key_id_hex, load, parse_patches_with_capabilities,
    sha256_bytes, BaselineCompatibility, BaselineWindow, Capabilities, ResolvedBuild, SignatureState, TrustPolicy,
    TrustTier, UpdateImpact,
};

fn build_sample_kit(
    engine_baseline: u32,
    holds_toml: &str,
    caps_toml: &str,
    extra_entries: &[(&str, &[u8], bool)],
    signing_key: Option<&SigningKey>,
) -> Vec<u8> {
    let profile_bytes = b"format = \"pnk-runtime/1\"\n[engine]\nfamily = \"nintendo_sead\"\npreset = \"nintendo_sead_v1\"\n";
    let patches_bytes = b"format = \"patch-ops/1\"\n[[op]]\nop = \"nop\"\nsite = \"0x100\"\nexpect = \"1F 20 03 D5\"\ncount = 1\n";

    let mut profile_files: Vec<(&str, &[u8])> = vec![
        ("profile/patches.toml", patches_bytes),
        ("profile/runtime.toml", profile_bytes),
    ];
    profile_files.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let profile_sha = canonical_module_digest(&profile_files);

    let mut module_lines = format!("profile = {{ sha256 = \"{profile_sha}\", impact = \"play\" }}\n");
    // Group any extra entries by module
    let mut by_mod: std::collections::BTreeMap<&str, Vec<(&str, &[u8])>> = std::collections::BTreeMap::new();
    for &(path, bytes, _) in extra_entries {
        let m = if path == "compat.toml" {
            "compat"
        } else {
            path.split_once('/').unwrap().0
        };
        by_mod.entry(m).or_default().push((path, bytes));
    }
    for (m, mut files) in by_mod {
        files.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        let digest = canonical_module_digest(&files);
        let impact = match m {
            "compat" => "meta",
            "content" | "display" => "content",
            "shaders" => "shaders",
            _ => "play",
        };
        module_lines.push_str(&format!("{m} = {{ sha256 = \"{digest}\", impact = \"{impact}\" }}\n"));
    }

    let kit_toml = format!(
        "format = \"pnk/1\"\n\
         id = \"peanuts/0100000000010000\"\n\
         title_id = \"0100000000010000\"\n\
         name = \"Sample Odyssey\"\n\
         version = \"1.0.0\"\n\
         \n\
         [abi]\n\
         core_api = 2\n\
         min_app = \"0.3.0\"\n\
         profile_schema = 8\n\
         shader_chain = 2\n\
         engine_baseline = {engine_baseline}\n\
         {holds_toml}\
         \n\
         [game]\n\
         program_id = \"0100000000010000\"\n\
         engine = \"nintendo\"\n\
         \n\
         [builds.\"1.3.0\"]\n\
         main = \"b424be150a8e7d78701cbe7a439d9ebf\"\n\
         status = \"verified\"\n\
         shaders = \"base+builds/b424be150a8e7d78701cbe7a439d9ebf\"\n\
         \n\
         [capabilities]\n\
         {caps_toml}\n\
         \n\
         [modules]\n\
         {module_lines}"
    );

    let sig_storage: Option<String> = signing_key.map(|sk| {
        let digest = sha256_bytes(kit_toml.as_bytes());
        let sig = sk.sign(&digest);
        let vk: [u8; 32] = sk.verifying_key().to_bytes();
        format_signature_line(&vk, &sig.to_bytes())
    });

    let mut payload: Vec<(&str, &[u8], bool)> = vec![
        ("profile/runtime.toml", profile_bytes, true),
        ("profile/patches.toml", patches_bytes, false),
    ];
    payload.extend_from_slice(extra_entries);

    build_pnk_zip(
        kit_toml.as_bytes(),
        sig_storage.as_ref().map(|s| s.as_bytes()),
        &payload,
    )
}

#[test]
fn parses_offset0_kit_with_abi_baseline_holds_and_verifies_modules() {
    let sk = SigningKey::from_bytes(&[7u8; 32]);
    let vk_bytes = sk.verifying_key().to_bytes();
    let kid = key_id_hex(&vk_bytes);

    let holds = "engine_holds = [\n  { gate = \"gpu.tex_dead_sweep_v2\", reason = \"Flicker in v1.3.0\" }\n]\n";
    let caps = "runtime_tuning = true\ntyped_patches = true\nraw_code_cuts = false\ncontent_recipes = false\nnative_screen_fill = false\ncustom_readers = false\nanchors = false\n";
    let compat = b"format = \"pnk-compat/1\"\n[overall]\nstatus = \"playable\"\nconfidence = \"device-verified\"\ntested_versions = [\"1.3.0\"]\n";

    let zip_bytes = build_sample_kit(14, holds, caps, &[("compat.toml", compat, true)], Some(&sk));

    let mut policy = TrustPolicy::default();
    policy.official_keys.insert(kid.clone(), vk_bytes);

    let kit = load(&zip_bytes, &policy).expect("valid signed kit should load");
    assert_eq!(kit.manifest.title_id, "0100000000010000");
    assert_eq!(kit.manifest.abi.engine_baseline, 14);
    assert_eq!(kit.manifest.abi.engine_holds.len(), 1);
    assert_eq!(kit.manifest.abi.engine_holds[0].gate, "gpu.tex_dead_sweep_v2");
    assert_eq!(kit.verification.state, SignatureState::Verified);
    assert_eq!(kit.verification.tier, TrustTier::Official);
    assert!(kit.capability_policy.allow_typed_patches);
    assert!(!kit.capability_policy.allow_raw_code_cuts);
    assert_eq!(kit.manifest.modules["profile"].impact, UpdateImpact::Play);
    assert_eq!(kit.manifest.modules["compat"].impact, UpdateImpact::Meta);

    assert_eq!(
        kit.manifest.abi.check_baseline(BaselineWindow { floor: 12, current: 16 }),
        BaselineCompatibility::InWindowWithHolds(1)
    );
    assert_eq!(
        kit.manifest.abi.check_baseline(BaselineWindow { floor: 15, current: 16 }),
        BaselineCompatibility::BelowFloor { baseline: 14, floor: 15 }
    );
    assert_eq!(
        kit.manifest.abi.check_baseline(BaselineWindow { floor: 10, current: 13 }),
        BaselineCompatibility::AboveCurrent { baseline: 14, current: 13 }
    );

    assert!(matches!(kit.resolve_build("B424BE150A8E7D78"), ResolvedBuild::Matched { .. }));
    assert!(matches!(kit.resolve_build("deadbeef00000000"), ResolvedBuild::UnlistedFallback { .. }));
}

#[test]
fn rejects_tampered_module_and_capability_violations_and_crlf() {
    let caps = "runtime_tuning = true\ntyped_patches = false\nraw_code_cuts = false\ncontent_recipes = false\nnative_screen_fill = false\ncustom_readers = false\nanchors = false\n";
    let zip_bytes = build_sample_kit(10, "", caps, &[], None);
    let err = load(&zip_bytes, &TrustPolicy::default()).expect_err("typed_patches=false must reject [[op]]");
    assert_eq!(err.code, "capability");

    let mut caps_struct = Capabilities::default();
    caps_struct.typed_patches = true;
    caps_struct.raw_code_cuts = false;
    let raw_cut_toml = b"format = \"patch-ops/1\"\n[[raw_cut]]\nsite = \"0x100\"\nexpect = \"1F2003D5\"\nbytes = \"1F2003D5\"\nreason = \"test\"\n";
    let err2 = parse_patches_with_capabilities(raw_cut_toml, &caps_struct).expect_err("raw_code_cuts=false must reject");
    assert_eq!(err2.code, "capability");

    let crlf_toml = b"format = \"patch-ops/1\"\r\n";
    let err3 = parse_patches_with_capabilities(crlf_toml, &caps_struct).expect_err("CR must be rejected");
    assert_eq!(err3.code, "encoding");
}

#[test]
fn rejects_revoked_signer_and_unlisted_archive_payload() {
    let sk = SigningKey::from_bytes(&[9u8; 32]);
    let vk_bytes = sk.verifying_key().to_bytes();
    let kid = key_id_hex(&vk_bytes);

    let caps = "runtime_tuning = true\ntyped_patches = true\n";
    let zip_bytes = build_sample_kit(10, "", caps, &[], Some(&sk));

    let policy = TrustPolicy {
        official_keys: HashMap::from([(kid.clone(), vk_bytes)]),
        trusted_creator_keys: HashMap::new(),
        revoked_key_ids: HashSet::from([kid]),
    };
    let err = load(&zip_bytes, &policy).expect_err("revoked key must fail");
    assert_eq!(err.code, "revoked");

    // Unlisted module file in ZIP without [modules] entry
    let kit_toml = b"format = \"pnk/1\"\nid = \"peanuts/0100000000010000\"\ntitle_id = \"0100000000010000\"\nname = \"X\"\nversion = \"1\"\n[abi]\ncore_api = 2\nmin_app = \"0.3.0\"\nprofile_schema = 8\nshader_chain = 2\n[game]\nprogram_id = \"0100000000010000\"\nengine = \"custom\"\n[capabilities]\n[modules]\nprofile = { sha256 = \"0000000000000000000000000000000000000000000000000000000000000000\", impact = \"play\" }\n";
    let bad_zip = build_pnk_zip(
        kit_toml,
        None,
        &[
            ("profile/runtime.toml", b"x", false),
            ("seeds/evil.seed", b"y", false),
        ],
    );
    let err2 = load(&bad_zip, &TrustPolicy::default()).expect_err("unlisted module must fail");
    assert_eq!(err2.code, "digest");
}
