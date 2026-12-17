// Peanuts Native — Live JSON Contract Fixture Generator
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on upstream Peanuts Native packer architecture by igawa6.

use std::fs;
use std::path::PathBuf;

use archives::nup::{build_nup, NupBuildPackage, NupPackageKind};
use archives::romfs::build_romfs;
use archives::sarc::build_sarc;
use archives::yaz0::compress_slice as yaz0_compress;
use ed25519_dalek::SigningKey;
use peanuts_pack::{
    compile_profile_file, diff_kit_impact_files, extract_archive_to_dir, install_kit_file, probe_kit_file,
    rewrite_nso_file, rewrite_pack_modules, split_shaders_to_dir,
};
use pnk::ops::error_json;
use pnk_format::{build_pnk_zip, canonical_module_digest, key_id_hex, sign_kit_toml, TrustPolicy};
use rewriter::build_uncompressed_nso;
use shader_split::synth::{build_bnsh, build_nvn_ctl, build_nvn_gfx_code};
use shader_split::ShaderStage;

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
        name = \"Super Mario Odyssey\"\nversion = \"{version}\"\nsummary = \"Test kit\"\n\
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

/// A kit whose compat module is the fix table and its SPIR-V module (tests/fixtures/compat/sample): for the launcher's choice of the tables a game loads.
fn make_compat_kit(id: &str, title: &str, sign_seed: Option<&[u8; 32]>) -> Vec<u8> {
    let table: &[u8] = include_bytes!("../../../tests/fixtures/compat/sample/compat.tsv");
    let spv: &[u8] = include_bytes!("../../../tests/fixtures/compat/sample/noise.spv");
    let rt_str = format!(
        "format = \"pnk-runtime/1\"\n[engine]\nfamily = \"nintendo_sead\"\npreset = \"nintendo_sead_v1\"\n[metadata]\ntitle_id = \"{title}\"\nbaseline = 0\n"
    );
    let rt = rt_str.as_bytes();
    let prof_sha = canonical_module_digest(&[("profile/runtime.toml", rt)]);
    let compat_sha = canonical_module_digest(&[("compat/compat.tsv", table), ("compat/noise.spv", spv)]);
    let kit_toml = format!(
        "format = \"pnk/1\"\nid = \"{id}\"\ntitle_id = \"{title}\"\nname = \"Compat Test\"\nversion = \"1.0.0\"\n\
        [abi]\ncore_api = 2\nmin_app = \"0.3.0\"\nprofile_schema = 8\nshader_chain = 2\n\
        [game]\nprogram_id = \"{title}\"\nengine = \"nintendo\"\n[capabilities]\nruntime_tuning = true\n\
        [modules]\nprofile = {{ sha256 = \"{prof_sha}\", impact = \"play\" }}\ncompat = {{ sha256 = \"{compat_sha}\", impact = \"play\" }}\n"
    );
    let sig = sign_seed.map(|seed| sign_kit_toml(seed, kit_toml.as_bytes()));
    let entries = [("profile/runtime.toml", rt, false), ("compat/compat.tsv", table, false), ("compat/noise.spv", spv, false)];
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

    // the fix table: a signed game kit, the same unsigned, and an official fixes kit (tier 0) and one a trusted creator signed (tier 1)
    for (name, id, title, seed) in [
        ("compat_tier0", "peanuts/0100000000010000", "0100000000010000", Some(&official_seed)),
        ("compat_tier2", "peanuts/0100000000010000", "0100000000010000", None),
        ("fixes_tier0", "fixes", "0100000000020000", Some(&official_seed)),
        ("fixes_tier1", "fixes", "0100000000020000", Some(&creator_seed)),
    ] {
        let kit = out_dir.join(format!("{name}.pnk"));
        fs::write(&kit, make_compat_kit(id, title, seed)).unwrap();
        fs::write(out_dir.join(format!("probe_{name}.json")), probe_kit_file(&kit, &policy).unwrap()).unwrap();
        fs::write(
            out_dir.join(format!("install_{name}.json")),
            install_kit_file(&kit, &out_dir.join(format!("inst_{name}")), &policy, true).unwrap(),
        )
        .unwrap();
    }

    fs::write(out_dir.join("diff_play.json"), diff_kit_impact_files(&tier2_update_play, &inst_dir, &policy).unwrap()).unwrap();
    fs::write(out_dir.join("diff_code.json"), diff_kit_impact_files(&tier2_update_code, &inst_dir, &policy).unwrap()).unwrap();

    let compiled_bin = out_dir.join("compiled.profile.bin");
    fs::write(
        out_dir.join("compile.json"),
        compile_profile_file(&inst_dir.join("profile/runtime.toml"), &compiled_bin).unwrap(),
    )
    .unwrap();

    // Track 2 live Rust->Java JSON contract fixtures (split_shaders, extract_archive, rewrite_nso).
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x1100_0001]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 101);
    let ps_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0101, &[0x2200_0001]);
    let ps_ctl = build_nvn_ctl(ps_code.len() as u32, None, 0, 102);
    let bnsh = build_bnsh(&[&[
        (ShaderStage::Vs, &vs_ctl, &vs_code),
        (ShaderStage::Ps, &ps_ctl, &ps_code),
    ]]);
    let szs = yaz0_compress(&build_sarc(&[("common.bnsh", &bnsh)]));
    let romfs_path = out_dir.join("fixture.romfs");
    fs::write(&romfs_path, build_romfs(&[("Shader/common.szs", &szs)])).unwrap();

    let split_json = split_shaders_to_dir(&romfs_path, &out_dir.join("split_out"), "auto").unwrap();
    fs::write(out_dir.join("split_ok.json"), split_json).unwrap();
    let split_err = split_shaders_to_dir(&romfs_path, &out_dir.join("split_err"), "bad_mode").unwrap_err();
    fs::write(out_dir.join("split_err.json"), error_json(&split_err)).unwrap();

    let extract_json = extract_archive_to_dir(&romfs_path, &out_dir.join("extract_out"), "").unwrap();
    fs::write(out_dir.join("extract_ok.json"), extract_json).unwrap();

    let evil_sarc = out_dir.join("evil.sarc");
    fs::write(&evil_sarc, build_sarc(&[("../../evil.txt", b"BAD")])).unwrap();
    let extract_err = extract_archive_to_dir(&evil_sarc, &out_dir.join("extract_evil"), "").unwrap_err();
    fs::write(out_dir.join("extract_err.json"), error_json(&extract_err)).unwrap();

    let mut text = vec![0u8; 0x1000];
    text[0..4].copy_from_slice(&0x1400_0002u32.to_le_bytes());
    text[4..8].copy_from_slice(&0x1000u32.to_le_bytes());
    text[0x100..0x104].copy_from_slice(&0xD400_0021u32.to_le_bytes());
    text[0x104..0x108].copy_from_slice(&0xD65F_03C0u32.to_le_bytes());
    let mut ro = vec![0u8; 0x1000];
    ro[0..4].copy_from_slice(b"MOD0");
    let nso = build_uncompressed_nso(&text, &ro, &vec![0u8; 0x1000], 0, [0x44u8; 32]);
    let nso_path = out_dir.join("main.nso");
    fs::write(&nso_path, &nso).unwrap();
    let sha = rewrite_nso_file(&nso_path, &out_dir.join("rewrite_out"), "main", "android").unwrap();
    fs::write(
        out_dir.join("rewrite_ok.json"),
        format!("{{\"ok\":true,\"patched_sha256\":\"{sha}\"}}"),
    )
    .unwrap();

    // Multi-module .nup + patches.tsv + sdk_patches.tsv fixture for rewritePack JSON contract tests.
    let mut sdk_text = vec![0u8; 0x1000];
    sdk_text[0..4].copy_from_slice(&0x1400_0002u32.to_le_bytes());
    sdk_text[4..8].copy_from_slice(&0x1000u32.to_le_bytes());
    sdk_text[0x100..0x104].copy_from_slice(&0xD503_201Fu32.to_le_bytes());
    sdk_text[0x104..0x108].copy_from_slice(&0xD65F_03C0u32.to_le_bytes());
    let sdk_nso = build_uncompressed_nso(&sdk_text, &ro, &vec![0u8; 0x1000], 0, [0x55u8; 32]);

    let pack_nup_path = out_dir.join("fixture_pack.nup");
    fs::write(
        &pack_nup_path,
        build_nup(&[NupBuildPackage {
            title_id: 0x0100_0000_0001_0000,
            version: 65536,
            kind: NupPackageKind::Update,
            flags: 0,
            exefs: &[("main", &nso), ("sdk", &sdk_nso)],
            romfs: &[("Data/info.txt", b"ok")],
        }]),
    )
    .unwrap();

    let game_dir = out_dir.join("fixture_game");
    fs::create_dir_all(&game_dir).unwrap();
    let main_bid = "44".repeat(16);
    let sdk_bid = "55".repeat(16);
    fs::write(
        game_dir.join("game.tsv"),
        format!("title_id\t0x0100000000010000\nmodules\tmain sdk\nbuild\tv65536\t1.0.0\tmain={main_bid}\tsdk={sdk_bid}\n"),
    )
    .unwrap();
    fs::write(
        game_dir.join("patches.tsv"),
        format!("format\t1\ncut\t{main_bid}\t0x100\t210000d4\t1f2003d5\tsvc cut\n"),
    )
    .unwrap();
    let sdk_tsv_path = out_dir.join("fixture_sdk_patches.tsv");
    fs::write(
        &sdk_tsv_path,
        format!("format\t1\ncut\t{sdk_bid}\t0x100\t1f2003d5\t1f2003d5\tsdk keep-nop cut\n"),
    )
    .unwrap();

    let pack_out = out_dir.join("rewrite_pack_out");
    let pack_json = rewrite_pack_modules(
        &format!("{}#update/65536", pack_nup_path.display()),
        &pack_out,
        &game_dir,
        Some(&sdk_tsv_path),
        "",
        None,
    )
    .unwrap();
    fs::write(out_dir.join("rewrite_pack_ok.json"), pack_json).unwrap();
}

fn ed25519_pubkey(seed: &[u8; 32]) -> [u8; 32] {
    SigningKey::from_bytes(seed).verifying_key().to_bytes()
}
