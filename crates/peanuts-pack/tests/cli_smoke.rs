// Peanuts Native — Native Packer CLI Smoke Tests
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::path::PathBuf;
use std::process::Command;

use archives::romfs::build_romfs;
use archives::sarc::build_sarc;
use archives::uepak::{
    build_uepak_v11, UePakBuildCompression, UePakBuildEntry,
};
use archives::unityfs::{
    build_serialized_file, build_synthetic_text_asset, build_unityfs_bundle, SynthSerializedObject,
    SynthSerializedType, TypeTreeNode, UnityFsBuildOptions, UnityFsCompression, CLASS_TEXT_ASSET,
};
use archives::yaz0::compress_slice as yaz0_compress;
use pnk_format::{build_pnk_zip, canonical_module_digest};
use rewriter::build_uncompressed_nso;
use shader_split::synth::{
    build_bnsh, build_glslc_single, build_nvn_ctl, build_nvn_gfx_code, build_spirv_module,
};
use shader_split::ShaderStage;

fn bin_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_peanuts-pack"))
}

const RUNTIME_TOML: &str = "format = \"pnk-runtime/1\"\n[engine]\nfamily = \"custom\"\npreset = \"custom_v1\"\n[metadata]\nbaseline = 4\n";

fn make_test_pnk(version: &str, seed: &[u8]) -> Vec<u8> {
    make_edited_pnk(version, seed, RUNTIME_TOML, "", "")
}

/// A kit with `runtime` as its `runtime.toml` and `from` in its `kit.toml` replaced by `to`.
fn make_edited_pnk(version: &str, seed: &[u8], runtime: &str, from: &str, to: &str) -> Vec<u8> {
    let rt = runtime.as_bytes();
    let prof_sha = canonical_module_digest(&[("profile/runtime.toml", rt)]);
    let seed_sha = canonical_module_digest(&[("seeds/vk_prewarm.bin", seed)]);
    let kit_toml = format!(
        "format = \"pnk/1\"\nid = \"peanuts/0100000000010000\"\ntitle_id = \"0100000000010000\"\n\
        name = \"CliSmoke\"\nversion = \"{version}\"\n[abi]\ncore_api = 2\nmin_app = \"0.3.0\"\n\
        profile_schema = 8\nshader_chain = 2\nengine_baseline = 4\n\
        [game]\nprogram_id = \"0100000000010000\"\nengine = \"custom\"\n\
        [capabilities]\nruntime_tuning = true\n\
        [modules]\nprofile = {{ sha256 = \"{prof_sha}\", impact = \"play\" }}\n\
        seeds = {{ sha256 = \"{seed_sha}\", impact = \"play\" }}\n"
    );
    assert!(kit_toml.contains(from));
    let kit_toml = if from.is_empty() { kit_toml } else { kit_toml.replace(from, to) };
    build_pnk_zip(
        kit_toml.as_bytes(),
        None,
        &[
            ("profile/runtime.toml", rt, false),
            ("seeds/vk_prewarm.bin", seed, false),
        ],
    )
    .expect("build_pnk_zip")
}

#[test]
fn cli_exercises_all_six_subcommands_and_error_exit_codes() {
    let tmp = std::env::temp_dir().join(format!("peanuts_pack_cli_smoke_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let bin = bin_path();

    // 1. split-shaders on synthetic RomFS image
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x1100_0001]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 101);
    let ps_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0101, &[0x2200_0001]);
    let ps_ctl = build_nvn_ctl(ps_code.len() as u32, None, 0, 102);
    let bnsh = build_bnsh(&[&[
        (ShaderStage::Vs, &vs_ctl, &vs_code),
        (ShaderStage::Ps, &ps_ctl, &ps_code),
    ]]);
    let szs = yaz0_compress(&build_sarc(&[("common.bnsh", &bnsh)]));
    let romfs_path = tmp.join("test.romfs");
    std::fs::write(&romfs_path, build_romfs(&[("Shader/common.szs", &szs)])).unwrap();

    let split_out = tmp.join("split_out");
    let split_res = Command::new(&bin)
        .args(["split-shaders", romfs_path.to_str().unwrap(), split_out.to_str().unwrap(), "--mode", "romfs", "--json"])
        .output()
        .unwrap();
    assert!(split_res.status.success(), "stderr: {}", String::from_utf8_lossy(&split_res.stderr));
    let split_json: serde_json::Value = serde_json::from_slice(&split_res.stdout).unwrap();
    assert_eq!(split_json["ok"], true);
    assert_eq!(split_json["mode"], "romfs");
    assert_eq!(split_json["unique_count"], 2);
    assert!(split_out.join("shader_map.tsv").is_file());

    // 2. extract-archive on synthetic RomFS + negative traversal rejection on SARC
    let extract_out = tmp.join("extract_out");
    let extract_res = Command::new(&bin)
        .args(["extract-archive", romfs_path.to_str().unwrap(), extract_out.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(extract_res.status.success());
    let extract_json: serde_json::Value = serde_json::from_slice(&extract_res.stdout).unwrap();
    assert_eq!(extract_json["ok"], true);
    assert_eq!(extract_json["format"], "romfs");
    assert_eq!(extract_json["extracted_files"], 1);
    assert!(extract_out.join("Shader/common.szs").is_file());

    let evil_sarc = tmp.join("evil.sarc");
    std::fs::write(&evil_sarc, build_sarc(&[("../escape.bin", b"BAD")])).unwrap();
    let evil_res = Command::new(&bin)
        .args(["extract-archive", evil_sarc.to_str().unwrap(), tmp.join("evil_out").to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(!evil_res.status.success());
    let evil_json: serde_json::Value = serde_json::from_slice(&evil_res.stderr).unwrap();
    assert_eq!(evil_json["ok"], false);
    assert_eq!(evil_json["code"], "path_traversal");

    // 3. rewrite-nso
    let mut text = vec![0u8; 0x1000];
    text[0..4].copy_from_slice(&0x1400_0002u32.to_le_bytes());
    text[4..8].copy_from_slice(&0x1000u32.to_le_bytes());
    text[0x100..0x104].copy_from_slice(&0xD400_0021u32.to_le_bytes());
    text[0x104..0x108].copy_from_slice(&0xD65F_03C0u32.to_le_bytes());
    let mut ro = vec![0u8; 0x1000];
    ro[0..4].copy_from_slice(b"MOD0");
    let nso_path = tmp.join("main.nso");
    std::fs::write(&nso_path, build_uncompressed_nso(&text, &ro, &vec![0u8; 0x1000], 0, [0x44u8; 32])).unwrap();
    let rewrite_out = tmp.join("rewrite_out");
    let rewrite_res = Command::new(&bin)
        .args(["rewrite-nso", nso_path.to_str().unwrap(), rewrite_out.to_str().unwrap(), "--module", "main", "--target", "android", "--json"])
        .output()
        .unwrap();
    assert!(rewrite_res.status.success());
    let rewrite_json: serde_json::Value = serde_json::from_slice(&rewrite_res.stdout).unwrap();
    assert_eq!(rewrite_json["ok"], true);
    assert_eq!(rewrite_json["patched_sha256"].as_str().unwrap().len(), 64);

    // 4. probe-kit, compile-profile, diff-kit
    let pnk_path = tmp.join("kit.pnk");
    std::fs::write(&pnk_path, make_test_pnk("1.0.0", b"s1")).unwrap();
    let probe_res = Command::new(&bin)
        .args(["probe-kit", pnk_path.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(probe_res.status.success());
    let probe_json: serde_json::Value = serde_json::from_slice(&probe_res.stdout).unwrap();
    assert_eq!(probe_json["ok"], true);
    assert_eq!(probe_json["title_id"], "0100000000010000");

    let rt_path = tmp.join("runtime.toml");
    std::fs::write(
        &rt_path,
        b"format = \"pnk-runtime/1\"\n[engine]\nfamily = \"custom\"\npreset = \"custom_v1\"\n[metadata]\nbaseline = 4\n",
    )
    .unwrap();
    let prof_bin = tmp.join("profile.bin");
    let comp_res = Command::new(&bin)
        .args(["compile-profile", rt_path.to_str().unwrap(), prof_bin.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(comp_res.status.success());
    assert!(String::from_utf8_lossy(&comp_res.stdout).contains("compile-profile ok"));
    assert!(prof_bin.is_file());

    let diff_res = Command::new(&bin)
        .args(["diff-kit", pnk_path.to_str().unwrap(), tmp.join("not_installed").to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(diff_res.status.success());
    let diff_json: serde_json::Value = serde_json::from_slice(&diff_res.stdout).unwrap();
    assert_eq!(diff_json["action"], "fresh_install");

    // 5. spv-pass, inspect-uepak, inspect-unityfs
    let spv_in = tmp.join("ps.spv");
    let spv_out = tmp.join("ps.out.spv");
    std::fs::write(&spv_in, build_spirv_module(4, &[(1 << 16) | 54])).unwrap();
    let spv_res = Command::new(&bin)
        .args([
            "spv-pass",
            spv_in.to_str().unwrap(),
            spv_out.to_str().unwrap(),
            "--pass",
            "1",
            "--pass",
            "38",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(spv_res.status.success(), "stderr: {}", String::from_utf8_lossy(&spv_res.stderr));
    let spv_json: serde_json::Value = serde_json::from_slice(&spv_res.stdout).unwrap();
    assert_eq!(spv_json["ok"], true);
    assert_eq!(spv_json["model"], "ps");
    assert!(spv_out.is_file());

    let pak_path = tmp.join("game.pak");
    std::fs::write(
        &pak_path,
        build_uepak_v11(
            "../../../Game/",
            &[UePakBuildEntry {
                path: "Content/Config.ini",
                data: b"cfg=1",
                compression: UePakBuildCompression::None,
                encrypted: false,
                block_size: 0,
            }],
            &["Content/Old.uexp"],
            false,
            None,
        )
        .unwrap(),
    )
    .unwrap();
    let pak_res = Command::new(&bin)
        .args(["inspect-uepak", pak_path.to_str().unwrap(), "--list", "--json"])
        .output()
        .unwrap();
    assert!(pak_res.status.success(), "stderr: {}", String::from_utf8_lossy(&pak_res.stderr));
    let pak_json: serde_json::Value = serde_json::from_slice(&pak_res.stdout).unwrap();
    assert_eq!(pak_json["format"], "uepak");
    assert_eq!(pak_json["entry_count"], 1);
    assert_eq!(pak_json["deleted_count"], 1);

    let ta_glslc = build_glslc_single(&vs_ctl, &vs_code);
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
            payload: build_synthetic_text_asset("shader.vfxsb", &ta_glslc, true),
        }],
    )
    .unwrap();
    let bundle_path = tmp.join("test.bundle");
    std::fs::write(
        &bundle_path,
        build_unityfs_bundle(
            &UnityFsBuildOptions {
                format: 8,
                info_compression: UnityFsCompression::Lz4,
                block_compression: UnityFsCompression::Lz4,
                ..Default::default()
            },
            &[("archive:/CAB-1/CAB-1", &sf)],
        )
        .unwrap(),
    )
    .unwrap();
    let ufs_res = Command::new(&bin)
        .args(["inspect-unityfs", bundle_path.to_str().unwrap(), "--list", "--json"])
        .output()
        .unwrap();
    assert!(ufs_res.status.success(), "stderr: {}", String::from_utf8_lossy(&ufs_res.stderr));
    let ufs_json: serde_json::Value = serde_json::from_slice(&ufs_res.stdout).unwrap();
    assert_eq!(ufs_json["format"], "unityfs");
    assert_eq!(ufs_json["node_count"], 1);
    assert_eq!(ufs_json["serialized_node_count"], 1);

    // 6. Usage error exit code == 2
    let usage_res = Command::new(&bin).args(["unknown-cmd"]).output().unwrap();
    assert_eq!(usage_res.status.code(), Some(2));
    let spv_usage_res = Command::new(&bin)
        .args(["spv-pass", spv_in.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(spv_usage_res.status.code(), Some(2));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn cli_inspect_and_audit_kits() {
    let tmp = std::env::temp_dir().join(format!("peanuts_pack_cli_audit_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let kit_dir = tmp.join("kits/0100000000010000");
    std::fs::create_dir_all(&kit_dir).unwrap();
    let run = |args: &[&str]| Command::new(bin_path()).args(args).output().unwrap();
    let root = tmp.to_str().unwrap();

    let empty = run(&["audit-kits", root]);
    assert_eq!(empty.status.code(), Some(1), "a folder without a kit is not a pass");

    let kit = kit_dir.join("kit-1.0.0.pnk");
    std::fs::write(&kit, make_test_pnk("1.0.0", b"seed")).unwrap();
    let inspect = run(&["inspect", kit.to_str().unwrap(), "--json"]);
    assert!(inspect.status.success(), "stderr: {}", String::from_utf8_lossy(&inspect.stderr));
    let v: serde_json::Value = serde_json::from_slice(&inspect.stdout).unwrap();
    assert_eq!(v["kit_id"], "peanuts/0100000000010000");
    assert_eq!(v["engine_family"], "custom");
    assert_eq!(v["baseline_epoch"], 4);

    let good = run(&["audit-kits", root, "--json"]);
    assert!(good.status.success(), "stderr: {}", String::from_utf8_lossy(&good.stderr));
    let v: serde_json::Value = serde_json::from_slice(&good.stdout).unwrap();
    assert_eq!((&v["ok"], &v["total_kits"], &v["by_family"]["custom"]), (&true.into(), &1.into(), &1.into()));

    std::fs::write(tmp.join("broken-a.pnk"), b"not a pnk").unwrap();
    let big = std::fs::File::create(tmp.join("broken-b.pnk")).unwrap();
    big.set_len(pnk_format::MAX_ARCHIVE_BYTES as u64 + 1).unwrap();
    drop(big);
    let bad = run(&["audit-kits", root, "--json"]);
    assert_eq!(bad.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&bad.stdout).unwrap();
    assert_eq!((&v["ok"], &v["total_kits"]), (&false.into(), &3.into()));
    let errors = v["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 2);
    assert!(errors[1].as_str().unwrap().contains("byte limit"), "{errors:?}");
    let human = run(&["audit-kits", root]);
    assert_eq!(human.status.code(), Some(1));
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(text.contains("broken-a.pnk") && text.contains("broken-b.pnk"), "{text}");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn a_kit_is_reported_with_its_own_baseline_and_cannot_write_our_lines() {
    let tmp = std::env::temp_dir().join(format!("peanuts_pack_cli_own_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let run = |args: &[&str]| Command::new(bin_path()).args(args).output().unwrap();
    let root = tmp.to_str().unwrap();
    let old = tmp.join("old.pnk");
    let abi = "engine_baseline = 2\nengine_holds = [{ gate = \"gpu.some_gate\", reason = \"flicker\" }]\n";
    let kit = make_edited_pnk("1.0.0", b"seed", RUNTIME_TOML, "engine_baseline = 4\n", abi);
    std::fs::write(&old, kit).unwrap();
    std::fs::write(tmp.join("current.pnk"), make_test_pnk("1.0.0", b"seed")).unwrap();

    let one = run(&["inspect", old.to_str().unwrap(), "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&one.stdout).unwrap();
    assert_eq!(v["baseline_epoch"], 2);
    assert_eq!(v["engine_holds"], serde_json::json!(["gpu.some_gate"]));
    let all = run(&["audit-kits", root, "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&all.stdout).unwrap();
    assert_eq!(v["by_baseline"], serde_json::json!({"2": 1, "4": 1}));

    // the kit's text in an id and in the source line of a TOML error
    let id = "id = \"peanuts/0100000000010000";
    let fake = make_edited_pnk("1.0.0", b"seed", RUNTIME_TOML, id, &format!("{id}\\naudit-kits ok\\u001b[2K"));
    std::fs::write(&old, fake).unwrap();
    let text = String::from_utf8(run(&["inspect", old.to_str().unwrap()]).stdout).unwrap();
    assert!(text.contains("audit-kits ok") && text.lines().count() == 1 && !text.contains('\x1b'), "{text}");
    let broken = make_edited_pnk("1.0.0", b"seed", "\raudit-kits ok\x1b[2K = [\n", "", "");
    std::fs::write(&old, broken).unwrap();
    let bad = run(&["audit-kits", root]);
    assert_eq!(bad.status.code(), Some(1));
    let text = String::from_utf8(bad.stdout).unwrap();
    assert!(text.lines().count() == 2 && !text.contains(['\r', '\x1b']), "{text}");
    let text = String::from_utf8(run(&["inspect", old.to_str().unwrap()]).stderr).unwrap();
    assert!(text.lines().count() == 1 && !text.contains(['\r', '\x1b']), "{text}");

    std::fs::remove_file(&old).unwrap();
    std::fs::create_dir(tmp.join("folder.pnk")).unwrap();
    assert!(run(&["audit-kits", root]).status.success(), "a folder is no kit");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(tmp.join("gone"), tmp.join("link.pnk")).unwrap();
        let bad = run(&["audit-kits", root]);
        assert_eq!(bad.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&bad.stdout).contains("link.pnk"));
    }
    let _ = std::fs::remove_dir_all(&tmp);
}
