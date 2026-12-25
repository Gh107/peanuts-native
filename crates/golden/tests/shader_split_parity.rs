// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Byte-for-byte parity tests comparing `crates/archives` and `crates/shader-split`
// against legacy Python tools (`packer/shader_split.py`, `packer/nsp.py`).

use std::io::Cursor;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use archives::pfs0::{build_pfs0, Pfs0Reader};
use archives::romfs::{build_romfs, RomFsReader};
use archives::sarc::build_sarc;
use archives::yaz0::{compress_slice as yaz0_compress, decompress_slice as yaz0_decompress};
use golden::{repo_root, resolve_python, sha256_hex};
use rewriter::build_uncompressed_nso;
use shader_split::synth::{
    build_bahs, build_bnsh, build_glslc_single, build_nvn_cs_code, build_nvn_ctl,
    build_nvn_gfx_code,
};
use shader_split::{
    scan_directory, scan_file_path_with_label, write_outputs, ShaderCollector, ShaderStage, SplitConfig,
    DEFAULT_MAX_BLOB_BYTES,
};

static PARITY_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_work_dir(tag: &str) -> std::path::PathBuf {
    let seq = PARITY_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "peanuts_golden_split_{tag}_{}_{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn golden_parity_yaz0_vs_python_shader_split() {
    let python = resolve_python().expect("Python interpreter missing for golden parity tests");
    let work = temp_work_dir("yaz0");

    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("empty", Vec::new()),
        ("one", b"Z".to_vec()),
        ("short", b"abcdefghij".to_vec()),
        ("zeros", vec![0u8; 32 * 1024]),
        ("periods", b"BNSHgrsc\x00\x00\x00\x00vec4 ".repeat(400)),
        (
            "pseudo_random",
            (0..12_000u32)
                .map(|i| ((i.wrapping_mul(1103515245).wrapping_add(12345)) >> 16) as u8)
                .collect(),
        ),
    ];

    for (idx, (name, plain)) in cases.iter().enumerate() {
        let compressed = yaz0_compress(plain);
        let rs_decoded = yaz0_decompress(&compressed).unwrap();
        assert_eq!(&rs_decoded, plain, "Rust Yaz0 roundtrip failed on {name}");

        let in_path = work.join(format!("case_{idx}.szs"));
        let out_path = work.join(format!("case_{idx}.py.bin"));
        std::fs::write(&in_path, &compressed).unwrap();

        let py_code = r#"
import os, sys
from pathlib import Path
repo = Path(sys.argv[1])
sys.path.insert(0, str(repo / 'packer' / 'fuzz'))
import fuzzlib
ss = fuzzlib.import_shader_split()
data = Path(sys.argv[2]).read_bytes()
Path(sys.argv[3]).write_bytes(ss.yaz0(data, 'golden'))
"#;
        let out = Command::new(&python)
            .arg("-c")
            .arg(py_code)
            .arg(repo_root())
            .arg(&in_path)
            .arg(&out_path)
            .env("PYTHONUTF8", "1")
            .output()
            .expect("failed to execute python yaz0");
        assert!(
            out.status.success(),
            "python yaz0 failed on {name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let py_decoded = std::fs::read(&out_path).unwrap();
        assert_eq!(
            sha256_hex(&rs_decoded),
            sha256_hex(&py_decoded),
            "Yaz0 byte-for-byte mismatch vs Python on {name}"
        );
    }

    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn golden_parity_pfs0_and_romfs_vs_python_nsp() {
    let python = resolve_python().expect("Python interpreter missing for golden parity tests");
    let work = temp_work_dir("pfs0_romfs");

    let pfs0_bytes = build_pfs0(&[
        ("main", b"NSO0_SYNTHETIC_MAIN_BYTES"),
        ("main.npdm", b"META_BYTES_1234"),
        ("sub.bin", &[0x5Au8; 512]),
    ]);
    let romfs_bytes = build_romfs(&[
        ("Shader/a.bnsh", b"BNSH_PAYLOAD_A"),
        ("Shader/nested/b.dksh", &[0x11u8; 300]),
        ("empty.txt", b""),
    ]);

    let pfs0_path = work.join("test.pfs0");
    let romfs_path = work.join("test.romfs");
    let report_path = work.join("py_report.txt");
    std::fs::write(&pfs0_path, &pfs0_bytes).unwrap();
    std::fs::write(&romfs_path, &romfs_bytes).unwrap();

    // Use packer/nsp.py's exact PFS0 & Switch RomFS parsers via Nsp object methods.
    let py_code = r#"
import hashlib, os, sys
from pathlib import Path
repo = Path(sys.argv[1])
sys.path.insert(0, str(repo / 'packer'))
import nsp

class Dummy(nsp.Nsp):
    def __init__(self, path):
        self.own = True
        self.fd = os.open(path, os.O_RDONLY | getattr(os, 'O_BINARY', 0))
        self.path = Path(path)
        self.size = os.fstat(self.fd).st_size

lines = []
with Dummy(sys.argv[2]) as d:
    for nm, (off, sz) in sorted(d._pfs(0, d.size, 'test').items()):
        h = hashlib.sha256(d.read(off, sz)).hexdigest()
        lines.append(f"pfs0\t{nm}\t{sz}\t{h}")

with Dummy(sys.argv[3]) as d:
    for p, (off, sz) in sorted(d._romfs(0, d.size, 'test').items()):
        h = hashlib.sha256(d.read(off, sz)).hexdigest()
        lines.append(f"romfs\t{p}\t{sz}\t{h}")

Path(sys.argv[4]).write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
"#;

    let out = Command::new(&python)
        .arg("-c")
        .arg(py_code)
        .arg(repo_root())
        .arg(&pfs0_path)
        .arg(&romfs_path)
        .arg(&report_path)
        .env("PYTHONUTF8", "1")
        .output()
        .expect("failed to execute python nsp parser");
    assert!(
        out.status.success(),
        "python nsp parser failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let mut rs_lines = Vec::new();
    let mut pfs_r = Pfs0Reader::open(Cursor::new(&pfs0_bytes)).unwrap();
    let mut pfs_ents = pfs_r.entries().to_vec();
    pfs_ents.sort_by(|a, b| a.name.cmp(&b.name));
    for e in pfs_ents {
        let data = pfs_r.open_entry(&e).unwrap().read_to_vec_bounded(1 << 20).unwrap();
        rs_lines.push(format!("pfs0\t{}\t{}\t{}", e.name, e.size, sha256_hex(&data)));
    }

    let mut rom_r = RomFsReader::open(Cursor::new(&romfs_bytes)).unwrap();
    let mut rom_ents = Vec::new();
    rom_r
        .walk_files(|rel, ent| {
            rom_ents.push((rel.to_string(), ent.clone()));
            Ok(())
        })
        .unwrap();
    rom_ents.sort_by(|a, b| a.0.cmp(&b.0));
    for (rel, ent) in rom_ents {
        let data = rom_r.open_entry(&ent).unwrap().read_to_vec_bounded(1 << 20).unwrap();
        rs_lines.push(format!("romfs\t{rel}\t{}\t{}", ent.size, sha256_hex(&data)));
    }

    let py_report = std::fs::read_to_string(&report_path).unwrap();
    let rs_report = format!("{}\n", rs_lines.join("\n"));
    assert_eq!(rs_report, py_report, "PFS0 / RomFS parity mismatch vs Python");

    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn golden_parity_shader_split_end_to_end_vs_python() {
    let python = resolve_python().expect("Python interpreter missing for golden parity tests");
    let work = temp_work_dir("shader_split");

    let repo = repo_root();
    let game_id = "010015100B514000";
    let game_tsv = std::fs::read_to_string(repo.join("games").join(game_id).join("game.tsv"))
        .expect("missing test profile game.tsv");

    let mut note = String::new();
    let mut groups = Vec::new();
    for line in game_tsv.lines() {
        if let Some(val) = line.strip_prefix("shader_note\t") {
            note = val.trim().to_string();
        } else if let Some(val) = line.strip_prefix("shader_groups\t") {
            for tok in val.split_whitespace() {
                if let Some((pat, grp)) = tok.split_once('=') {
                    groups.push((pat.to_string(), grp.to_string()));
                }
            }
        }
    }

    // Build synthetic shaders across BNSH-in-Yaz0-SARC, BAHS, loose GLSLC, and NSO main.
    let vs1_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x1100_0001, 0x1100_0002]);
    let vs1_ctl = build_nvn_ctl(vs1_code.len() as u32, None, 0, 101);
    let ps1_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0101, &[0x2200_0001]);
    let ps1_ctl = build_nvn_ctl(ps1_code.len() as u32, None, 0, 102);
    let cs1_code = build_nvn_cs_code(&[0x3300_0001, 0x3300_0002]);
    let cs1_ctl = build_nvn_ctl(cs1_code.len() as u32, Some([8, 4, 2]), 20, 103);

    let bnsh = build_bnsh(&[
        &[
            (ShaderStage::Vs, &vs1_ctl, &vs1_code),
            (ShaderStage::Ps, &ps1_ctl, &ps1_code),
        ],
        &[(ShaderStage::Cs, &cs1_ctl, &cs1_code)],
    ]);
    let szs = yaz0_compress(&build_sarc(&[("common.bnsh", &bnsh)]));

    let bvs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x4400_0001]);
    let bvs_ctl = build_nvn_ctl(bvs_code.len() as u32, None, 0, 201);
    let bps_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0001, &[0x5500_0001]);
    let bps_ctl = build_nvn_ctl(bps_code.len() as u32, None, 0, 202);
    let bahs = build_bahs(&[&[
        (ShaderStage::Vs, &bvs_ctl, &bvs_code),
        (ShaderStage::Ps, &bps_ctl, &bps_code),
    ]]);

    let loose_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x6600_0001]);
    let loose_ctl = build_nvn_ctl(loose_code.len() as u32, None, 0, 301);
    let loose_glslc = build_glslc_single(&loose_ctl, &loose_code);

    let main_cs_code = build_nvn_cs_code(&[0x7700_0001]);
    let main_cs_ctl = build_nvn_ctl(main_cs_code.len() as u32, Some([32, 1, 1]), 0, 401);
    let main_glslc = build_glslc_single(&main_cs_ctl, &main_cs_code);

    let text = vec![0u8; 0x1000];
    // Control sections that no container holds: a CryEngine record whose compute code has no header (the zeros after its
    // control section pass the length check too), one right after its code area at an odd offset, and one without any.
    let cry_code = [0x8800_0001u32, 0x8800_0002, 0x8800_0003, 0x8800_0004].map(u32::to_le_bytes).concat().repeat(16);
    let cry_ctl = build_nvn_ctl(cry_code.len() as u32, Some([8, 8, 1]), 0, 501);
    let cry_head = [5, cry_code.len() as u32, cry_ctl.len() as u32, 0x60].map(u32::to_le_bytes).concat();
    let odd_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0001, &[0x9900_0001]);
    let odd_ctl = build_nvn_ctl(odd_code.len() as u32, None, 0, 502);
    let alone_ctl = build_nvn_ctl(0x140, None, 0, 503);

    let mut ro = vec![0u8; ((main_glslc.len() + 0xfff) & !0xfff).max(0x1000)];
    ro[..main_glslc.len()].copy_from_slice(&main_glslc);
    for (gap, parts) in [
        (0x100, vec![&b"Shader\0\0"[..], &cry_head, &cry_code, &cry_ctl]),
        (0x1001, vec![&odd_code[..], &odd_ctl]),
        (0x1003, vec![&alone_ctl[..]]),
    ] {
        ro.resize((ro.len() & !0xf) + gap, 0);
        parts.iter().for_each(|p| ro.extend_from_slice(p));
    }
    ro.resize((ro.len() + 0x1fff) & !0xfff, 0);
    let data = vec![0u8; 0x1000];
    let main_nso = build_uncompressed_nso(&text, &ro, &data, 0, [0x42u8; 32]);

    let romfs_dir = work.join("RomFS");
    std::fs::create_dir_all(romfs_dir.join("Shader")).unwrap();
    std::fs::write(romfs_dir.join("Shader/common.szs"), &szs).unwrap();
    std::fs::write(romfs_dir.join("Shader/agl.sharcb"), &bahs).unwrap();
    std::fs::write(romfs_dir.join("Shader/loose.dksh"), &loose_glslc).unwrap();

    let main_path = work.join("main");
    std::fs::write(&main_path, &main_nso).unwrap();

    // Run legacy Python packer/shader_split.py
    let py_pkg = work.join("py_pkg");
    let py_map = work.join("py_map.tsv");
    let py_facts = work.join("py_facts.tsv");
    let py_pairs = work.join("py_pairs.tsv");
    let py_pso = work.join("py_pso.tsv");

    let py_out = Command::new(&python)
        .arg(repo.join("packer").join("shader_split.py"))
        .arg(&romfs_dir)
        .arg(&main_path)
        .arg(&py_pkg)
        .arg(&py_map)
        .arg(&py_facts)
        .arg(&py_pairs)
        .arg(&py_pso)
        .env("PYTHONUTF8", "1")
        .env("DM_GAME", game_id)
        .env("J", "1")
        .output()
        .expect("failed to execute shader_split.py");
    assert!(
        py_out.status.success(),
        "shader_split.py failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&py_out.stdout),
        String::from_utf8_lossy(&py_out.stderr)
    );

    // Run Rust shader-split on the exact same inputs
    let rs_pkg = work.join("rs_pkg");
    let rs_map = work.join("rs_map.tsv");
    let rs_facts = work.join("rs_facts.tsv");
    let rs_pairs = work.join("rs_pairs.tsv");
    let rs_pso = work.join("rs_pso.tsv");

    let mut collector = ShaderCollector::new(SplitConfig {
        note,
        groups,
        key_skip: (0, 0),
        selected_keys: None,
    });
    scan_file_path_with_label(&main_path, "main", "main", &mut collector, DEFAULT_MAX_BLOB_BYTES)
        .unwrap();
    let loose = collector.unique_shaders().values().filter(|s| s.source.starts_with("main#RAW@"));
    assert_eq!(loose.count(), 2);
    scan_directory(&romfs_dir, &mut collector, DEFAULT_MAX_BLOB_BYTES).unwrap();

    let rs_split = collector.finalize().unwrap();
    write_outputs(
        &rs_split,
        &rs_pkg,
        &rs_map,
        &rs_facts,
        Some(&rs_pairs),
        Some(&rs_pso),
    )
    .unwrap();

    // Byte-for-byte SHA-256 comparison across all 4 TSV tables and all .bin package files!
    for (name, py_p, rs_p) in [
        ("shader_map.tsv", &py_map, &rs_map),
        ("shader_facts.tsv", &py_facts, &rs_facts),
        ("shader_pairs.tsv", &py_pairs, &rs_pairs),
        ("pso_pairs.tsv", &py_pso, &rs_pso),
    ] {
        let py_bytes = std::fs::read(py_p).unwrap();
        let rs_bytes = std::fs::read(rs_p).unwrap();
        if sha256_hex(&py_bytes) != sha256_hex(&rs_bytes) {
            eprintln!("=== PYTHON {name} ===\n{}", String::from_utf8_lossy(&py_bytes));
            eprintln!("=== RUST {name} ===\n{}", String::from_utf8_lossy(&rs_bytes));
        }
        assert_eq!(
            sha256_hex(&py_bytes),
            sha256_hex(&rs_bytes),
            "byte-for-byte SHA-256 mismatch on {name}"
        );
    }

    let collect_bins = |dir: &std::path::Path| -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| {
                let p = e.ok()?.path();
                if p.extension().is_some_and(|ext| ext == "bin") {
                    Some(p.file_name()?.to_string_lossy().into_owned())
                } else {
                    None
                }
            })
            .collect();
        names.sort();
        names
    };

    let py_bins = collect_bins(&py_pkg);
    let rs_bins = collect_bins(&rs_pkg);
    assert_eq!(py_bins, rs_bins, "package .bin file list mismatch");
    for bin_name in py_bins {
        let py_b = std::fs::read(py_pkg.join(&bin_name)).unwrap();
        let rs_b = std::fs::read(rs_pkg.join(&bin_name)).unwrap();
        assert_eq!(
            sha256_hex(&py_b),
            sha256_hex(&rs_b),
            "byte-for-byte package mismatch on {bin_name}"
        );
    }

    let _ = std::fs::remove_dir_all(&work);
}
