// SPDX-License-Identifier: GPL-3.0-only
//
// PhyreEngine effects, loose and in a `kit!` archive: the Rust split and packer/shader_split.py write the same tables
// and packages. Synthetic data only.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use archives::phyre_kit::build_kit;
use golden::{repo_root, resolve_python};
use rewriter::build_uncompressed_nso;
use shader_split::synth::{build_nvn_ctl, build_nvn_gfx_code};
use shader_split::{
    DEFAULT_MAX_BLOB_BYTES, ShaderCollector, ShaderStage, SplitConfig, scan_directory,
    scan_file_path_with_label, write_outputs,
};

/// The code of a program, then its control section.
fn program(stage: ShaderStage, seed: u32) -> Vec<u8> {
    let (mut d, group, id) = match stage {
        ShaderStage::Cs => (
            [seed, 1, 2, 3].map(u32::to_le_bytes).concat().repeat(16),
            Some([8, 8, 1]),
            5u32,
        ),
        s => (
            build_nvn_gfx_code(s, 0, &[seed]),
            None,
            u32::from(s == ShaderStage::Ps),
        ),
    };
    let mut ctl = build_nvn_ctl(d.len() as u32, group, 0, seed);
    ctl[0x714..0x718].copy_from_slice(&id.to_le_bytes());
    d.extend(ctl);
    d
}

/// An effect of more than two LZ4 blocks with two programs of each stage at odd offsets.
fn effect(seed: u32) -> Vec<u8> {
    let mut d = b"RYHP".to_vec();
    d.extend([0; 60]);
    d.extend(b"PVertexShaderProgramBindingNVN");
    d.extend((0..150_001u32).map(|i| (i / 5) as u8 & 0x7f));
    for (i, s) in [ShaderStage::Vs, ShaderStage::Cs, ShaderStage::Ps]
        .repeat(2)
        .into_iter()
        .enumerate()
    {
        d.extend(program(s, seed + i as u32));
        if i == 0 {
            // A damaged compute program reaches back into the vertex program's control.
            let mut overlap = program(ShaderStage::Cs, 99);
            overlap[256 + 0x704..256 + 0x708].copy_from_slice(&257u32.to_le_bytes());
            d.extend(overlap);
        }
        d.push(0);
    }
    d
}

fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "bin" || e == "tsv"))
        .map(|p| {
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                std::fs::read(&p).unwrap(),
            )
        })
        .collect()
}

#[test]
fn phyre_effects_and_kit_archives_split_as_in_python() {
    let python = resolve_python().expect("Python interpreter missing for golden parity tests");
    let work = std::env::temp_dir().join(format!("peanuts_golden_phyre_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let romfs = work.join("RomFS");
    std::fs::create_dir_all(romfs.join("Kits")).unwrap();
    // Effect 10 is in both parts (one program, one source), 30 is stored as it is, 40 is loose.
    let (index, parts) = build_kit(&[
        &[
            (7, &effect(10), true),
            (2, b"{}", false),
            (3, &effect(30), false),
        ],
        &[(9, &effect(10), true), (4, &effect(20), true)],
    ]);
    std::fs::write(romfs.join("Kits/Data.kit"), index).unwrap();
    for (i, p) in parts.iter().enumerate() {
        std::fs::write(romfs.join(format!("Kits/Data.kit.{i}")), p).unwrap();
    }
    std::fs::write(romfs.join("a.fx.phyre"), effect(40)).unwrap();
    let main = work.join("main");
    std::fs::write(
        &main,
        build_uncompressed_nso(&[0; 0x1000], &[0; 0x1000], &[0; 0x1000], 0, [0x42; 32]),
    )
    .unwrap();

    let (py, rs) = (work.join("py"), work.join("rs"));
    std::fs::create_dir_all(&py).unwrap();
    std::fs::create_dir_all(&rs).unwrap();
    let game = "010015100B514000";
    let out = Command::new(&python)
        .arg(repo_root().join("packer/shader_split.py"))
        .args([&romfs, &main, &py])
        .args(["map.tsv", "facts.tsv", "pairs.tsv", "pso.tsv"].map(|n| py.join(n)))
        .envs([("PYTHONUTF8", "1"), ("DM_GAME", game), ("J", "1")])
        .output()
        .expect("failed to execute shader_split.py");
    assert!(
        out.status.success(),
        "shader_split.py failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let profile =
        std::fs::read_to_string(repo_root().join("games").join(game).join("game.tsv")).unwrap();
    let value = |key: &str| {
        profile
            .lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix('\t'))
            .unwrap_or("")
            .trim()
    };
    let mut c = ShaderCollector::new(SplitConfig {
        note: value("shader_note").to_string(),
        groups: value("shader_groups")
            .split_whitespace()
            .filter_map(|t| t.split_once('='))
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect(),
        key_skip: (0, 0),
        selected_keys: None,
    });
    scan_file_path_with_label(&main, "main", "main", &mut c, DEFAULT_MAX_BLOB_BYTES).unwrap();
    scan_directory(&romfs, &mut c, DEFAULT_MAX_BLOB_BYTES).unwrap();
    assert_eq!(c.unique_shaders().len(), 24);
    let split = c.finalize().unwrap();
    let at = |n: &str| rs.join(n);
    write_outputs(
        &split,
        &rs,
        &at("map.tsv"),
        &at("facts.tsv"),
        Some(&at("pairs.tsv")),
        Some(&at("pso.tsv")),
    )
    .unwrap();

    let (a, b) = (tree(&py), tree(&rs));
    assert_eq!(a.keys().collect::<Vec<_>>(), b.keys().collect::<Vec<_>>());
    for (name, data) in &a {
        if name.ends_with(".tsv") {
            assert_eq!(
                String::from_utf8_lossy(data),
                String::from_utf8_lossy(&b[name]),
                "{name}"
            );
        }
        assert!(*data == b[name], "{name} differs");
    }
    let _ = std::fs::remove_dir_all(&work);
}
