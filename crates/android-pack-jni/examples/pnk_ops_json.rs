use std::fs;
use std::path::PathBuf;

use ed25519_dalek::SigningKey;
use peanuts_pack::{
    compile_profile_file, diff_kit_impact_files, install_kit_file, probe_kit_file,
};
use pnk::ops::error_json;
use pnk_format::{build_pnk_zip, canonical_module_digest, key_id_hex, sign_kit_toml, TrustPolicy};

fn make_kit(
    version: &str,
    baseline: u32,
    seeds: Option<&[u8]>,
    patches: Option<&[u8]>,
    raw_cuts: bool,
    sign_seed: Option<&[u8; 32]>,
) -> Vec<u8> {
    let rt_str = format!(
        "format = \"pnk-runtime/1\"\n[engine]\nfamily = \"nintendo_sead\"\npreset = \"nintendo_sead_v1\"\n[metadata]\ntitle_id = \"0100000000010000\"\nbaseline = {baseline}\n"
    );
    let rt = rt_str.as_bytes();
    let mut profile_files: Vec<(&str, &[u8])> = vec![("profile/runtime.toml", rt)];
    let mut entries: Vec<(&str, &[u8], bool)> = vec![("profile/runtime.toml", rt, false)];
    let mut cap_lines = String::from("[capabilities]\nruntime_tuning = true\ncontent_recipes = true\n");
    let mut profile_impact = "play";
    if let Some(pb) = patches {
        profile_files.push(("profile/patches.toml", pb));
        entries.push(("profile/patches.toml", pb, false));
        cap_lines.push_str("typed_patches = true\n");
        profile_impact = "code";
    }
    if raw_cuts {
        cap_lines.push_str("raw_code_cuts = true\n");
    }
    profile_files.sort_by(|a, b| a.0.cmp(b.0));
    let prof_sha = canonical_module_digest(&profile_files);
    let mut mod_lines = format!("profile = {{ sha256 = \"{prof_sha}\", impact = \"{profile_impact}\" }}\n");
    if let Some(sb) = seeds {
        let seed_sha = canonical_module_digest(&[("seeds/vk_prewarm.bin", sb)]);
        mod_lines.push_str(&format!("seeds = {{ sha256 = \"{seed_sha}\", impact = \"play\" }}\n"));
        entries.push(("seeds/vk_prewarm.bin", sb, false));
    }
    let kit_toml = format!(
        "format = \"pnk/1\"\nid = \"peanuts/0100000000010000\"\ntitle_id = \"0100000000010000\"\n\
        name = \"Super Mario Odyssey\"\nversion = \"{version}\"\nsummary = \"Core v2 test kit\"\n\
        authors = [\"davdxpx\"]\nlicense = \"GPL-3.0-only\"\n\
        [abi]\ncore_api = 2\nmin_app = \"0.3.0\"\nprofile_schema = 8\nshader_chain = 2\n\
        engine_baseline = {baseline}\n\
        engine_holds = [{{ gate = \"gpu.tex_dead_sweep_v2\", reason = \"Hold check\" }}]\n\
        [game]\nprogram_id = \"0100000000010000\"\nengine = \"nintendo\"\n\
        {cap_lines}[modules]\n{mod_lines}"
    );
    let sig = sign_seed.map(|seed| sign_kit_toml(seed, kit_toml.as_bytes()));
    build_pnk_zip(kit_toml.as_bytes(), sig.as_deref(), &entries).expect("build_pnk_zip")
}

fn main() {
    let out_dir = PathBuf::from(std::env::args().nth(1).expect("usage: pnk_ops_json <out_dir>"));
    fs::create_dir_all(&out_dir).unwrap();

    // Deterministic synthetic Ed25519 keypairs (NOT real keys) for Tier 0 / Tier 1 contract tests.
    let official_seed = [0x11u8; 32];
    let creator_seed = [0x22u8; 32];
    let official_pub = ed25519_pubkey(&official_seed);
    let creator_pub = ed25519_pubkey(&creator_seed);

    let mut policy = TrustPolicy::default();
    policy.official_keys.insert(key_id_hex(&official_pub), official_pub);
    policy.trusted_creator_keys.insert(key_id_hex(&creator_pub), creator_pub);

    let tier0_pnk = out_dir.join("tier0.pnk");
    let tier1_pnk = out_dir.join("tier1.pnk");
    let tier2_pnk = out_dir.join("tier2.pnk");
    let tier2_update_play = out_dir.join("tier2_play.pnk");
    let tier2_update_code = out_dir.join("tier2_code.pnk");

    fs::write(&tier0_pnk, make_kit("1.0.0", 4, Some(b"s1"), None, false, Some(&official_seed))).unwrap();
    fs::write(&tier1_pnk, make_kit("1.0.0", 3, Some(b"s1"), None, true, Some(&creator_seed))).unwrap();
    fs::write(&tier2_pnk, make_kit("1.0.0", 4, Some(b"s1"), None, true, None)).unwrap();
    fs::write(&tier2_update_play, make_kit("1.0.1", 4, Some(b"s2"), None, true, None)).unwrap();
    let patches = b"format = \"patch-ops/1\"\n[[op]]\nid = \"nop0\"\nop = \"nop\"\nsite = 0x100\nexpect = \"1F 20 03 D5\"\ncount = 1\n";
    fs::write(&tier2_update_code, make_kit("1.0.2", 4, Some(b"s2"), Some(patches), true, None)).unwrap();

    fs::write(out_dir.join("probe_tier0.json"), probe_kit_file(&tier0_pnk, &policy).unwrap()).unwrap();
    fs::write(out_dir.join("probe_tier1.json"), probe_kit_file(&tier1_pnk, &policy).unwrap()).unwrap();
    fs::write(out_dir.join("probe_tier2.json"), probe_kit_file(&tier2_pnk, &policy).unwrap()).unwrap();

    let tier2_blocked = install_kit_file(&tier2_pnk, &out_dir.join("inst_blocked"), &policy, false).unwrap_err();
    fs::write(out_dir.join("install_tier2_blocked.json"), error_json(&tier2_blocked)).unwrap();

    let inst_dir = out_dir.join("installed_pack");
    fs::write(out_dir.join("diff_fresh.json"), diff_kit_impact_files(&tier2_pnk, &inst_dir, &policy).unwrap()).unwrap();
    fs::write(out_dir.join("install_tier2_ok.json"), install_kit_file(&tier2_pnk, &inst_dir, &policy, true).unwrap()).unwrap();
    fs::write(out_dir.join("install_tier0_ok.json"), install_kit_file(&tier0_pnk, &out_dir.join("inst_tier0"), &policy, false).unwrap()).unwrap();

    fs::write(out_dir.join("diff_play.json"), diff_kit_impact_files(&tier2_update_play, &inst_dir, &policy).unwrap()).unwrap();
    fs::write(out_dir.join("diff_code.json"), diff_kit_impact_files(&tier2_update_code, &inst_dir, &policy).unwrap()).unwrap();

    let compiled_bin = out_dir.join("compiled.profile.bin");
    fs::write(
        out_dir.join("compile.json"),
        compile_profile_file(&inst_dir.join("profile/runtime.toml"), &compiled_bin).unwrap(),
    )
    .unwrap();
}

fn ed25519_pubkey(seed: &[u8; 32]) -> [u8; 32] {
    SigningKey::from_bytes(seed).verifying_key().to_bytes()
}
