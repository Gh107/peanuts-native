use std::collections::{HashMap, HashSet};

use ed25519_dalek::{Signer, SigningKey};
use pnk_format::{
    build_pnk_zip, canonical_module_digest, evaluate_capabilities, format_signature_line, key_id_hex, load,
    parse_compat_report, parse_patches, parse_patches_with_capabilities, sha256_bytes, verify_kit_signature,
    BaselineCompatibility, BaselineWindow, Capabilities, CapabilityGateState, PatchSite, ResolvedBuild,
    SignatureState, TrustPolicy, TrustTier, UpdateImpact,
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

    let mut by_mod: std::collections::BTreeMap<&str, Vec<(&str, &[u8])>> = std::collections::BTreeMap::new();
    by_mod.insert(
        "profile",
        vec![
            ("profile/patches.toml", patches_bytes),
            ("profile/runtime.toml", profile_bytes),
        ],
    );
    for &(path, bytes, _) in extra_entries {
        let m = if path == "compat.toml" {
            "compat"
        } else {
            path.split_once('/').unwrap().0
        };
        by_mod.entry(m).or_default().push((path, bytes));
    }
    let mut module_lines = String::new();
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

    let caps_struct = Capabilities { typed_patches: true, raw_code_cuts: false, ..Default::default() };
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

#[test]
fn p0_6_security_and_trust_matrix_checks() {
    // 1. profile/anchors.toml rejected when capabilities.anchors = false
    let caps_no_anchors = "runtime_tuning = true\ntyped_patches = true\nanchors = false\n";
    let zip_anchors = build_sample_kit(14, "", caps_no_anchors, &[("profile/anchors.toml", b"a = 1\n", false)], None);
    let err = load(&zip_anchors, &TrustPolicy::default()).expect_err("anchors=false must reject profile/anchors.toml");
    assert_eq!(err.code, "capability");

    // 2. readers/*.wasm requires TrustTier::Official
    let sk_creator = SigningKey::from_bytes(&[11u8; 32]);
    let vk_creator = sk_creator.verifying_key().to_bytes();
    let kid_creator = key_id_hex(&vk_creator);
    let creator_policy = TrustPolicy {
        official_keys: HashMap::new(),
        trusted_creator_keys: HashMap::from([(kid_creator.clone(), vk_creator)]),
        revoked_key_ids: HashSet::new(),
    };
    let caps_readers = "runtime_tuning = true\ntyped_patches = true\ncustom_readers = true\n";
    let zip_wasm = build_sample_kit(
        14,
        "",
        caps_readers,
        &[("readers/custom.wasm", b"\0asm\x01\x00\x00\x00", false)],
        Some(&sk_creator),
    );
    let err_wasm = load(&zip_wasm, &creator_policy).expect_err("wasm reader must require Official");
    assert_eq!(err_wasm.code, "capability");

    // 3. UTF-8 BOM on kit.sig rejected; unknown algo -> UnknownKey; uppercase key_id rejected
    let kit_toml = b"format = \"pnk/1\"\n";
    let bom_sig = b"\xEF\xBB\xBF# mncf-signature: ed25519 0123456789abcdef AAAA\n";
    assert_eq!(
        verify_kit_signature(kit_toml, Some(bom_sig), &[], &TrustPolicy::default())
            .expect_err("BOM must fail")
            .code,
        "encoding"
    );
    let upper_kid = b"# mncf-signature: ed25519 0123456789ABCDEF AAAA\n";
    assert_eq!(
        verify_kit_signature(kit_toml, Some(upper_kid), &[], &TrustPolicy::default())
            .expect_err("uppercase key_id must fail")
            .code,
        "signature"
    );
    let unknown_algo = b"# mncf-signature: ml-dsa-65 0123456789abcdef AAAA\n";
    let ver = verify_kit_signature(kit_toml, Some(unknown_algo), &[], &TrustPolicy::default())
        .expect("unknown algorithm should return UnknownKey");
    assert_eq!(ver.state, SignatureState::UnknownKey);
    assert_eq!(ver.tier, TrustTier::LocalUnsigned);

    // 4. Tier 1 vs Tier 2 vs Tier 3 capability gate states
    let all_caps = Capabilities {
        runtime_tuning: true,
        typed_patches: true,
        raw_code_cuts: true,
        content_recipes: true,
        native_screen_fill: true,
        custom_readers: true,
        anchors: true,
    };
    let d1 = evaluate_capabilities(TrustTier::Official, &all_caps);
    assert_eq!(d1.raw_code_cuts, CapabilityGateState::AutoAllowed);
    assert_eq!(d1.custom_readers, CapabilityGateState::AutoAllowed);
    assert!(d1.allow_wasm_readers);

    let d2 = evaluate_capabilities(TrustTier::TrustedCreator, &all_caps);
    assert_eq!(d2.runtime_tuning, CapabilityGateState::AutoAllowed);
    assert_eq!(d2.raw_code_cuts, CapabilityGateState::NoticeRequired);
    assert_eq!(d2.custom_readers, CapabilityGateState::NoticeRequired);
    assert!(!d2.allow_wasm_readers);

    let d3 = evaluate_capabilities(TrustTier::LocalUnsigned, &all_caps);
    assert_eq!(d3.content_recipes, CapabilityGateState::AutoAllowed);
    assert_eq!(d3.native_screen_fill, CapabilityGateState::AutoAllowed);
    assert_eq!(d3.runtime_tuning, CapabilityGateState::NoticeRequired);
    assert_eq!(d3.raw_code_cuts, CapabilityGateState::OptInOffByDefault);
    assert_eq!(d3.custom_readers, CapabilityGateState::OptInOffByDefault);
    assert!(!d3.allow_raw_code_cuts);
    assert!(d3.raw_code_cuts_require_opt_in);

    // 5. Patch validation: nop expect length, raw_cut % 4 and expect len, u64 site > i64::MAX
    let bad_nop = b"format = \"patch-ops/1\"\n[[op]]\nop = \"nop\"\nsite = \"0x100\"\nexpect = \"1F 20 03 D5\"\ncount = 2\n";
    assert_eq!(parse_patches(bad_nop).expect_err("nop count*4 mismatch").code, "schema:op.expect");
    let bad_raw = b"format = \"patch-ops/1\"\n[[raw_cut]]\nsite = \"0x100\"\nexpect = \"1F2003D5\"\nbytes = \"1F20\"\nreason = \"x\"\n";
    assert!(parse_patches(bad_raw).is_err());
    let u64_site = b"format = \"patch-ops/1\"\n[[op]]\nop = \"nop\"\nsite = \"0x8000000000000004\"\nexpect = \"1F2003D5\"\ncount = 1\n";
    let parsed_u64 = parse_patches(u64_site).expect("u64 > i64::MAX hex site must parse");
    assert_eq!(parsed_u64.ops[0].site, Some(PatchSite::Offset(0x8000_0000_0000_0004)));

    // 6. compat.toml thermal/perf telemetry + non-ASCII resolve_build safety
    let compat_tel = b"format = \"pnk-compat/1\"\n[overall]\nstatus = \"playable\"\nconfidence = \"device-verified\"\n[[device_reports]]\ndevice = \"AYN Thor\"\ngame_version = \"1.0.2\"\nstatus = \"playable\"\ntemp_c_avg = 45.2\ntemp_c_peak = 47.6\npower_w_avg = 3.8\ncpu_frame_ms = 5.4\ngpu_frame_ms = 11.2\nram_peak_mb = 2840\nram_drift_mb_per_min = 0.0\nrender_passes_avg = 18.0\n";
    let cr = parse_compat_report(compat_tel).expect("telemetry compat.toml");
    assert_eq!(cr.device_reports[0].temp_c_avg, Some(45.2));
    assert_eq!(cr.device_reports[0].ram_peak_mb, Some(2840.0));

    let kit_loaded = load(&build_sample_kit(14, "", "runtime_tuning = true\ntyped_patches = true\n", &[], None), &TrustPolicy::default()).unwrap();
    assert!(matches!(kit_loaded.resolve_build("üüüüüüüüü"), ResolvedBuild::UnlistedFallback { .. }));
}
