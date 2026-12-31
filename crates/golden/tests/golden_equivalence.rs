// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use golden::{
    append_mod0_and_eh_frame, python_notes, rust_notes, fixture_benchmark_4mb, fixture_core_rewrites, fixture_core_rewrites_with_bss,
    fixture_fps_target, fixture_jump_tables, fixture_loader_census, fixture_spin_self_loop, fixture_ue_cvar,
    fixture_ue_malloc, fixture_windows_and_spin, fixture_x18_classes, repo_root, resolve_python,
    run_python_patch_nso, run_rust_rewriter, sha256_hex,
};
use pnk_patchops::parse_patches;
use rewriter::{build_uncompressed_nso, load_module, rewrite_module, RewriteOptions, RewriteTarget};
use sha2::{Digest, Sha256};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn verify_fixture_parity(fixture_name: &str, nso_bytes: &[u8], target: RewriteTarget) -> (f64, f64) {
    resolve_python().expect("Python interpreter missing for golden parity tests");
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = std::env::temp_dir().join(format!(
        "peanuts_golden_{fixture_name}_{}_{}_{seq}",
        target.as_str(),
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let (py_map, py_dur) = run_python_patch_nso(&repo_root(), &tmp, "main", nso_bytes, target);
    let (rs_map, rs_dur, _) = run_rust_rewriter("main", nso_bytes, target);

    for (fname, py_bytes) in &py_map {
        let rs_bytes = &rs_map[fname];
        let py_sha = sha256_hex(py_bytes);
        let rs_sha = sha256_hex(rs_bytes);
        if py_sha != rs_sha {
            // Print helpful diff for text files
            if !fname.ends_with(".bin") {
                eprintln!("=== PYTHON {fname} ===\n{}", String::from_utf8_lossy(py_bytes));
                eprintln!("=== RUST {fname} ===\n{}", String::from_utf8_lossy(rs_bytes));
            }
        }
        assert_eq!(
            py_sha, rs_sha,
            "[{fixture_name} / {}] SHA-256 mismatch for {fname}: python={py_sha} rust={rs_sha}",
            target.as_str()
        );
    }

    let _ = std::fs::remove_dir_all(&tmp);
    let py_ms = py_dur.as_secs_f64() * 1000.0;
    let rs_ms = rs_dur.as_secs_f64() * 1000.0;
    println!(
        "[GOLDEN PARITY OK] {fixture_name} ({}) | python={py_ms:.2} ms | rust={rs_ms:.2} ms | speedup={:.2}x | patched.bin sha256={}",
        target.as_str(),
        py_ms / rs_ms.max(0.001),
        sha256_hex(&rs_map["main.patched.bin"])
    );
    (py_ms, rs_ms)
}

#[test]
fn golden_parity_core_rewrites_android_and_apple() {
    let nso = fixture_core_rewrites();
    verify_fixture_parity("core_rewrites", &nso, RewriteTarget::Android);
    verify_fixture_parity("core_rewrites", &nso, RewriteTarget::Apple);
}

#[test]
fn golden_parity_far_layout_negative_patch_off() {
    // .bss of 0x7200000 puts the image past 112 MB: the patch area goes before the base and PATCH_OFF is negative,
    // which patch_nso.py writes as Python's f"{v:#x}" (-0x...).
    let nso = fixture_core_rewrites_with_bss(0x0720_0000);
    verify_fixture_parity("far_layout", &nso, RewriteTarget::Android);
    verify_fixture_parity("far_layout", &nso, RewriteTarget::Apple);
}

#[test]
fn golden_parity_x18_instruction_classes() {
    // patch_nso.py takes every word whose Capstone text names x18 / w18 as a site (has18) and substitutes by Capstone's text (subst)
    let nso = fixture_x18_classes();
    verify_fixture_parity("x18_classes", &nso, RewriteTarget::Android);
    verify_fixture_parity("x18_classes", &nso, RewriteTarget::Apple);
}

#[test]
fn golden_parity_spin_self_loop_is_no_spin_wait() {
    let nso = fixture_spin_self_loop();
    verify_fixture_parity("spin_self_loop", &nso, RewriteTarget::Android);
}

#[test]
fn golden_parity_windows_and_spin_waits() {
    let nso = fixture_windows_and_spin();
    verify_fixture_parity("windows_and_spin", &nso, RewriteTarget::Android);
    verify_fixture_parity("windows_and_spin", &nso, RewriteTarget::Apple);
}

#[test]
fn golden_parity_spill_loops() {
    let nso = golden::fixture_spill_loops();
    verify_fixture_parity("spill_loops", &nso, RewriteTarget::Android);
    verify_fixture_parity("spill_loops", &nso, RewriteTarget::Apple);
    let (_, _, out) = run_rust_rewriter("main", &nso, RewriteTarget::Android);
    assert_eq!((out.stats.get("spill_loop"), out.stats.get("window")), (Some(&3), Some(&1)));
}

#[test]
fn golden_parity_jump_tables() {
    let nso = fixture_jump_tables();
    verify_fixture_parity("jump_tables", &nso, RewriteTarget::Android);
    verify_fixture_parity("jump_tables", &nso, RewriteTarget::Apple);
}

#[test]
fn golden_parity_and_speedup_4mb_benchmark() {
    let nso = fixture_benchmark_4mb();
    let (py_ms, rs_ms) = verify_fixture_parity("benchmark_4mb", &nso, RewriteTarget::Android);
    assert!(rs_ms < py_ms, "expected Rust rewriter ({rs_ms:.2} ms) to beat Python ({py_ms:.2} ms)");
}

#[test]
fn patch_ops_expect_verification_and_pattern_matching() {
    let mut text = vec![0u8; 0x1000];
    // 0x100: mov w0, #1 -> expect "20 00 80 52"
    text[0x100..0x104].copy_from_slice(&0x5280_0020u32.to_le_bytes());
    // 0x110: nop -> expect mismatch test
    text[0x110..0x114].copy_from_slice(&0xD503_201Fu32.to_le_bytes());
    let nso = build_uncompressed_nso(&text, &vec![0u8; 0x1000], &vec![0u8; 0x1000], 0, [0x55u8; 32]);
    let module = load_module(&nso, "main").unwrap();

    let patches_toml = b"format = \"patch-ops/1\"\n\
        [[op]]\n\
        id = \"nop_verified\"\n\
        op = \"nop\"\n\
        site = { find = \"20 00 80 52\", section = \"code\" }\n\
        expect = \"20 00 80 52\"\n\
        count = 1\n\
        \n\
        [[op]]\n\
        id = \"bad_expect\"\n\
        op = \"ret_const\"\n\
        site = \"0x110\"\n\
        expect = \"AA BB CC DD\"\n\
        value = 0\n";
    let manifest = parse_patches(patches_toml).unwrap();
    let opts = RewriteOptions {
        module_name: "main",
        target: RewriteTarget::Android,
        patch_ops: Some(&manifest),
        ..Default::default()
    };
    let out = rewrite_module(&module, &opts).unwrap();
    assert_eq!(&out.patched_bin[0x100..0x104], &0xD503_201Fu32.to_le_bytes());
    assert_eq!(&out.patched_bin[0x110..0x114], &0xD503_201Fu32.to_le_bytes());
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].patch_id, "bad_expect");
}

/// nso_match.py's function fingerprints (MATCH_CUTS) and the Rust ones agree for every complete unwind function of the fixtures.
#[test]
fn match_fingerprints_equal_python() {
    let python = golden::resolve_python().expect("Python interpreter missing for golden parity tests");
    for (name, nso) in [
        ("core_rewrites", golden::fixture_core_rewrites()),
        ("jump_tables", golden::fixture_jump_tables()),
        ("windows_and_spin", golden::fixture_windows_and_spin()),
        ("x18_classes", golden::fixture_x18_classes()),
    ] {
        let path = std::env::temp_dir().join(format!("peanuts_golden_fp_{name}_{}.nso", std::process::id()));
        std::fs::write(&path, &nso).unwrap();
        let script = r#"import sys, json; sys.path.insert(0, sys.argv[2]); import nso, nso_match
m = nso.load(open(sys.argv[1], 'rb').read()); im = nso_match.Image(bytes(m.image), m.text_end); out = {}
for s in im.functions:
    try: out[s] = im.fingerprint(s)
    except nso_match.MatchError: out[s] = None
print(json.dumps(out))"#;
        let out = std::process::Command::new(&python)
            .arg("-c")
            .arg(script)
            .arg(&path)
            .arg(golden::repo_root().join("packer"))
            .output()
            .expect("run python");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let py: std::collections::BTreeMap<String, Option<String>> = serde_json_lite(&String::from_utf8_lossy(&out.stdout));
        let module = load_module(&nso, "main").unwrap();
        let rs = rewriter::nso_match::fingerprints(&module.image, module.text_end()).unwrap();
        assert_eq!(py.len(), rs.len(), "[{name}] function count");
        for (start, fp) in &rs {
            assert_eq!(py.get(&start.to_string()), Some(fp), "[{name}] fingerprint of the function at {start:#x}");
        }
        let _ = std::fs::remove_file(&path);
        println!("[MATCH FINGERPRINTS OK] {name}: {} functions", rs.len());
    }
}

/// `{"start": "hex" | null, ...}` as json.dumps writes it (no serde in this crate's tests).
fn serde_json_lite(s: &str) -> std::collections::BTreeMap<String, Option<String>> {
    let mut out = std::collections::BTreeMap::new();
    let body = s.trim().trim_start_matches('{').trim_end_matches('}');
    for item in body.split(", ").filter(|x| !x.is_empty()) {
        let (k, v) = item.split_once(": ").unwrap();
        let k = k.trim_matches('"').to_string();
        let v = if v == "null" { None } else { Some(v.trim_matches('"').to_string()) };
        out.insert(k, v);
    }
    out
}

/// The observation gate numbers a rewrite wrote (`.obs.tsv`'s second column), to check a fixture reached the pass it was made for.
fn obs_ids(nso: &[u8]) -> Vec<u32> {
    let (rs_map, _, _) = run_rust_rewriter("main", nso, RewriteTarget::Android);
    let obs = String::from_utf8_lossy(rs_map.get("main.obs.tsv").map(|v| v.as_slice()).unwrap_or(&[])).to_string();
    obs.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split('\t').nth(1)).filter_map(|v| v.parse().ok()).collect()
}

#[test]
fn golden_parity_sdk_symbol_gates() {
    // VammManager::AllocateAddressRegion / FreeAddressRegion and both StandardAllocator::Initialize overloads, named by the module's own symbols:
    // patch_nso.py gates them (22, 23 | x8 << 8, 24, 25, 25) in any build, without a build ID
    let nso = golden::fixture_sdk_symbol_gates();
    verify_fixture_parity("sdk_symbol_gates", &nso, RewriteTarget::Android);
    verify_fixture_parity("sdk_symbol_gates", &nso, RewriteTarget::Apple);
    let mut ids = obs_ids(&nso);
    ids.sort();
    assert_eq!(ids, vec![22, 24, 25, 25, 23 | 8 << 8], "gates of the SDK's symbols");
}

#[test]
fn golden_parity_ue_region() {
    // Unreal's engine region (ue_region.py): the gate on the store of its size before nninitStartup reserves it, in both forms
    for (size_in_x1, name, gate) in [(true, "ue_region_x1", 26 | 1 << 8), (false, "ue_region_x9_then_x1", 26 | 9 << 8)] {
        let nso = golden::fixture_ue_region(size_in_x1);
        verify_fixture_parity(name, &nso, RewriteTarget::Android);
        verify_fixture_parity(name, &nso, RewriteTarget::Apple);
        assert_eq!(obs_ids(&nso), vec![gate], "[{name}] engine region gate");
    }
}

/// Every `<name>.*` file `patch_nso.py` writes for `nso` as module `name` with the profile `game` (DM_GAME), and every one the Rust rewriter writes
/// with that profile's data: sdk_patches.tsv and the profile's patches.tsv as one table, sdk_patches.MATCH_CUTS, the profile's game.tsv build rows.
fn profile_outputs(nso: &[u8], name: &str, game: &str) -> (BTreeMap<String, Vec<u8>>, BTreeMap<String, Vec<u8>>) {
    let repo = repo_root();
    let python = resolve_python().expect("Python interpreter missing");
    let tmp = std::env::temp_dir().join(format!("peanuts_golden_profile_{name}_{}_{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&tmp);
    let (py_out, rs_out) = (tmp.join("py"), tmp.join("rs"));
    std::fs::create_dir_all(&py_out).unwrap();
    std::fs::create_dir_all(&rs_out).unwrap();
    let path = tmp.join(format!("{name}.nso"));
    std::fs::write(&path, nso).unwrap();
    let out = std::process::Command::new(&python)
        .arg(repo.join("packer/patch_nso.py"))
        .arg(&path)
        .arg(&py_out)
        .arg(name)
        .args(["--target", "android"])
        .env("PYTHONUTF8", "1")
        .env("DM_GAME", game)
        .env("DM_REWRITE_J", "1")
        .env("DM_REWRITE_NATIVE", "0")
        .output()
        .expect("run patch_nso.py");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let rules = std::process::Command::new(&python).arg(repo.join("packer/match_rules_json.py")).env("PYTHONUTF8", "1").output().expect("run match_rules_json.py");
    assert!(rules.status.success(), "{}", String::from_utf8_lossy(&rules.stderr));
    let rules = rewriter::nso_match::parse_rules_json(&String::from_utf8_lossy(&rules.stdout)).unwrap();
    let mut table = std::fs::read_to_string(repo.join("packer/sdk_patches.tsv")).unwrap();
    if let Ok(p) = std::fs::read_to_string(repo.join(format!("games/{game}/patches.tsv"))) {
        table.extend(p.lines().filter(|l| l.split('\t').next() != Some("format")).map(|l| format!("{l}\n")));
    }
    let tables = rewriter::parse_patches_tsv(table.as_bytes()).unwrap();
    let builds = rewriter::parse_game_tsv_builds(&std::fs::read_to_string(repo.join(format!("games/{game}/game.tsv"))).unwrap());
    let module = load_module(nso, name).unwrap();
    let opts = rewriter::RewriteOptions {
        module_name: name,
        target: RewriteTarget::Android,
        patch_tables: Some(&tables),
        match_rules: Some(&rules),
        profile_builds: Some(&builds),
        ..Default::default()
    };
    rewriter::rewrite_module(&module, &opts).unwrap().write_to_dir(&rs_out, name).unwrap();
    let read = |d: &std::path::Path| -> BTreeMap<String, Vec<u8>> {
        std::fs::read_dir(d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with(&format!("{name}.")))
            .map(|n| (n.clone(), std::fs::read(d.join(&n)).unwrap()))
            .collect()
    };
    let got = (read(&py_out), read(&rs_out));
    let _ = std::fs::remove_dir_all(&tmp);
    got
}

#[test]
fn golden_parity_profile_build_rows_match_tsv() {
    // patch_nso.py with a profile (DM_GAME) writes <name>.match.tsv only for a build its game.tsv does not list: Age of Calamity's profile lists its
    // sdk build, so that build gets no sdk.match.tsv, and any other build of sdk gets one. Same fixture code; only the build ID in its header differs
    let game = "01002B00111A2000";
    let listed = rewriter::parse_game_tsv_builds(&std::fs::read_to_string(repo_root().join(format!("games/{game}/game.tsv"))).unwrap())
        .iter()
        .find_map(|b| b.modules.get("sdk").cloned())
        .expect("a build row with an sdk build");
    for (bid, want_match) in [(listed.clone(), false), ("0123456789abcdef0123456789abcdef".to_string(), true)] {
        let mut nso = golden::fixture_sdk_symbol_gates();
        nso[0x40..0x50].copy_from_slice(&(0..16).map(|i| u8::from_str_radix(&bid[2 * i..2 * i + 2], 16).unwrap()).collect::<Vec<_>>());
        let (py, rs) = profile_outputs(&nso, "sdk", game);
        assert_eq!(py.contains_key("sdk.match.tsv"), want_match, "[{bid}] python's sdk.match.tsv");
        assert_eq!(py.keys().collect::<Vec<_>>(), rs.keys().collect::<Vec<_>>(), "[{bid}] files written");
        for (n, b) in &py {
            assert!(rs[n] == *b, "[{bid}] {n} differs:\n=== python\n{}\n=== rust\n{}", String::from_utf8_lossy(b), String::from_utf8_lossy(&rs[n]));
        }
    }
}

fn assert_all_outputs_byte_exact(label: &str, py: &BTreeMap<String, Vec<u8>>, rs: &BTreeMap<String, Vec<u8>>) {
    assert_eq!(py.keys().collect::<Vec<_>>(), rs.keys().collect::<Vec<_>>(), "[{label}] output file set differs");
    for (fname, py_bytes) in py {
        let rs_bytes = &rs[fname];
        if py_bytes != rs_bytes {
            if !fname.ends_with(".bin") {
                eprintln!("=== [{label}] PYTHON {fname} ===\n{}", String::from_utf8_lossy(py_bytes));
                eprintln!("=== [{label}] RUST {fname} ===\n{}", String::from_utf8_lossy(rs_bytes));
            }
            panic!(
                "[{label}] byte mismatch for {fname}: python_sha={} rust_sha={}",
                sha256_hex(py_bytes),
                sha256_hex(rs_bytes)
            );
        }
    }
}

/// What the finished module lacks, asked of its files (`rewriter::stale`).
fn lacks(out: &rewriter::RewriteOutput) -> Option<&'static str> {
    let files = rewriter::stale::Finished { patched_bin: out.patched_bin.clone(), fixups_tsv: &out.fixups_tsv, changed_tsv: &out.changed_tsv, orig_bin: &out.orig_bin };
    rewriter::stale::lacks("main", files).unwrap()
}

struct CustomProfileCase<'a> {
    label: &'a str,
    nso: &'a [u8],
    mod_name: &'a str,
    game_id: &'a str,
    game_tsv: &'a str,
    patches_tsv: &'a str,
    extra_files: &'a [(&'a str, &'a [u8])],
    variant: Option<&'a str>,
}

fn run_custom_profile_parity(c: &CustomProfileCase<'_>) -> (BTreeMap<String, Vec<u8>>, BTreeMap<String, Vec<u8>>) {
    let CustomProfileCase {
        label,
        nso,
        mod_name,
        game_id,
        game_tsv,
        patches_tsv,
        extra_files,
        variant,
    } = *c;
    let explicit_match_rules: Option<&BTreeMap<String, Vec<rewriter::nso_match::MatchRule>>> = None;
    let repo = repo_root();
    let python = resolve_python().expect("Python interpreter missing");
    let tmp = repo.join("crates/target/golden_tmp").join(format!(
        "peanuts_golden_custom_{label}_{}_{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    let gdir = tmp.join("games").join(game_id);
    let py_out = tmp.join("py");
    let rs_out = tmp.join("rs");
    std::fs::create_dir_all(&gdir).unwrap();
    std::fs::create_dir_all(&py_out).unwrap();
    std::fs::create_dir_all(&rs_out).unwrap();

    if !game_id.is_empty() {
        std::fs::write(gdir.join("game.tsv"), game_tsv.as_bytes()).unwrap();
        std::fs::write(gdir.join("patches.tsv"), patches_tsv.as_bytes()).unwrap();
        for &(rel, data) in extra_files {
            let p = gdir.join(rel);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(p, data).unwrap();
        }
    }

    let nso_path = tmp.join(format!("{mod_name}.nso"));
    std::fs::write(&nso_path, nso).unwrap();

    let mut cmd = std::process::Command::new(&python);
    cmd.arg(repo.join("packer/patch_nso.py"))
        .arg(&nso_path)
        .arg(&py_out)
        .arg(mod_name)
        .args(["--target", "android"])
        .env("PYTHONUTF8", "1")
        .env("DM_GAME", game_id)
        .env("DM_GAMES_DIR", tmp.join("games"))
        .env("DM_REWRITE_J", "1")
        .env("DM_REWRITE_NATIVE", "0");
    if let Some(v) = variant {
        cmd.env("DM_PATCH_VARIANT", v);
    } else {
        cmd.env_remove("DM_PATCH_VARIANT");
    }
    let out = cmd.output().expect("run patch_nso.py");
    assert!(
        out.status.success(),
        "[{label}] patch_nso.py failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let tables = if !game_id.is_empty() {
        Some(rewriter::parse_patches_tsv_file(&gdir.join("patches.tsv")).unwrap())
    } else {
        None
    };
    let builds = if !game_id.is_empty() {
        Some(rewriter::parse_game_tsv_builds(game_tsv))
    } else {
        None
    };
    let module = load_module(nso, mod_name).unwrap();
    let opts = RewriteOptions {
        module_name: mod_name,
        target: RewriteTarget::Android,
        patch_tables: tables.as_ref(),
        match_rules: explicit_match_rules,
        profile_builds: builds.as_deref(),
        variant,
        ..Default::default()
    };
    let got = rewrite_module(&module, &opts).unwrap();
    got.write_to_dir(&rs_out, mod_name).unwrap();

    let read_dir = |d: &std::path::Path| -> BTreeMap<String, Vec<u8>> {
        std::fs::read_dir(d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with(&format!("{mod_name}.")))
            .map(|n| (n.clone(), std::fs::read(d.join(&n)).unwrap()))
            .collect()
    };
    let mut py_map = read_dir(&py_out);
    let mut rs_map = read_dir(&rs_out);
    py_map.extend(python_notes(mod_name, &out.stdout));
    rs_map.extend(rust_notes(mod_name, &got));
    assert_all_outputs_byte_exact(label, &py_map, &rs_map);
    assert_eq!(lacks(&got), None, "[{label}] its own output counts as stale");
    let _ = std::fs::remove_dir_all(&tmp);
    (py_map, rs_map)
}

#[test]
fn golden_parity_ue_cvar() {
    let nso = fixture_ue_cvar();
    verify_fixture_parity("ue_cvar", &nso, RewriteTarget::Android);
    let (rs_map, _, _) = run_rust_rewriter("main", &nso, RewriteTarget::Android);
    let fixups = String::from_utf8(rs_map["main.fixups.tsv"].clone()).unwrap();
    for name in ["t.MaxFPS", "rhi.SyncInterval", "r.Streaming.PoolSize", "Project.FrameRateLimit"] {
        assert!(fixups.contains(&format!("# UE_CVAR:{name}\t")), "missing UE_CVAR:{name} in:\n{fixups}");
    }
}

#[test]
fn golden_parity_ue_malloc() {
    let nso = fixture_ue_malloc();
    verify_fixture_parity("ue_malloc", &nso, RewriteTarget::Android);
    let (rs_map, _, _) = run_rust_rewriter("main", &nso, RewriteTarget::Android);
    let fixups = String::from_utf8(rs_map["main.fixups.tsv"].clone()).unwrap();
    for key in [
        "UE_MALLOC_SELF",
        "UE_MALLOC_SELF_PTR",
        "UE_TLS_ALLOC",
        "UE_TLS_FREE",
        "UE_MALLOC_VT",
        "UE_MALLOC_SLOT\t0x13",
    ] {
        assert!(fixups.contains(key), "missing {key} in:\n{fixups}");
    }
    assert_eq!(obs_ids(&nso), vec![21], "OBS_UE_MALLOC gate");
}

#[test]
fn golden_parity_fps_target() {
    let nso = fixture_fps_target();
    verify_fixture_parity("fps_target", &nso, RewriteTarget::Android);
    let (rs_map, _, _) = run_rust_rewriter("main", &nso, RewriteTarget::Android);
    let fixups = String::from_utf8(rs_map["main.fixups.tsv"].clone()).unwrap();
    assert!(fixups.contains("# FPS_TARGET_PTR\t"), "missing FPS_TARGET_PTR in:\n{fixups}");
    assert!(fixups.contains("# FPS_TARGET_FIELD\t0x1dc"), "missing FPS_TARGET_FIELD in:\n{fixups}");
}

#[test]
fn golden_parity_loader_census() {
    let nso = fixture_loader_census();
    verify_fixture_parity("loader_census", &nso, RewriteTarget::Android);

    let python = resolve_python().expect("Python interpreter missing");
    let tmp = std::env::temp_dir().join(format!("peanuts_golden_lc_{}_{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&tmp).unwrap();
    let nso_path = tmp.join("main.nso");
    std::fs::write(&nso_path, &nso).unwrap();

    let script = r#"import sys, json; sys.path.insert(0, sys.argv[2]); import nso, loader_census
m = nso.read(sys.argv[1])
img = bytes(m.image)
got = {str(k): v for k, v in sorted(loader_census.got_values(img).items())}
print(json.dumps(got))"#;
    let out = std::process::Command::new(&python)
        .arg("-c")
        .arg(script)
        .arg(&nso_path)
        .arg(repo_root().join("packer"))
        .env("PYTHONUTF8", "1")
        .output()
        .expect("run loader_census.got_values");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let module = load_module(&nso, "main").unwrap();
    let rs_got = rewriter::loader_census::got_values(&module.image);
    let py_got: BTreeMap<String, Option<String>> = {
        let s = String::from_utf8_lossy(&out.stdout);
        let body = s.trim().trim_start_matches('{').trim_end_matches('}');
        let mut m = BTreeMap::new();
        for item in body.split(", ").filter(|x| !x.is_empty()) {
            let (k, v) = item.split_once(": ").unwrap();
            m.insert(k.trim_matches('"').to_string(), Some(v.to_string()));
        }
        m
    };
    assert_eq!(rs_got.len(), py_got.len(), "got_values count mismatch: rs={rs_got:?} py={py_got:?}");
    for (k, v) in &rs_got {
        assert_eq!(py_got.get(&k.to_string()).and_then(|x| x.as_ref()), Some(&v.to_string()), "got_values[{k:#x}]");
    }

    let cli_out = std::process::Command::new(&python)
        .arg(repo_root().join("packer/loader_census.py"))
        .arg(&nso_path)
        .env("PYTHONUTF8", "1")
        .output()
        .expect("run loader_census.py");
    assert!(cli_out.status.success(), "{}", String::from_utf8_lossy(&cli_out.stderr));
    let cli_text = String::from_utf8_lossy(&cli_out.stdout);
    let census = rewriter::loader_census::census(&module.image, module.text_end());
    let expected_head = format!("{} slots stored by a loader", census.slots.len());
    assert!(cli_text.contains(&expected_head), "census mismatch:\n{cli_text}\nrs={census:?}");
    assert_eq!(census.refs.get("glCreateShader").copied(), Some(1));
    assert_eq!(census.refs.get("glUseProgram").copied(), Some(1));
    assert_eq!(census.refs.get("nvnDeviceGetProcAddress").copied(), Some(2));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn golden_parity_capabilities_and_variant_cuts() {
    let mut w = vec![0xD503_201Fu32; 0x400];
    w[0x100 / 4] = 0xD65F_03C0; // ret
    w[0x140 / 4] = 0x5280_0020; // mov w0, #1
    w[0x144 / 4] = 0x5280_0040; // mov w0, #2
    w[0x148 / 4] = 0x5280_0060; // mov w0, #3
    w[0x14C / 4] = 0xD65F_03C0;
    let (ro, data) = append_mod0_and_eh_frame(&mut w, &[(0x100, 4), (0x140, 16)]);
    let bid_bytes = [0x9Au8; 32];
    let bid = hex::encode(&bid_bytes[..16]);
    let mut text = Vec::with_capacity(w.len() * 4);
    for x in w {
        text.extend_from_slice(&x.to_le_bytes());
    }
    let nso = build_uncompressed_nso(&text, &ro, &data, 0x2000, bid_bytes);

    let game_tsv = format!("modules\tmain\nbuild\tv0\t1.0.0\tmain={bid}\n");
    let var60_tsv = b"# speed x2\n0x148\t60008052\t1f2003d5\n";
    let var60_sha = hex::encode(Sha256::digest(var60_tsv));
    let patches_tsv = format!(
        "format\t1\n\
         cut\t{bid}\t0x140\t20008052\t1f2003d5\tbase cut\n\
         capability\t{bid}\tDYNAMIC_RESOLUTION\n\
         capability\t{bid}\tSECOND_CAP\n\
         variant_cut\t43\t{bid}\t0x144\t40008052\t1f2003d5\t4:3 aspect\n\
         variant_rows\t60\t{bid}\tvar_60.tsv\t{var60_sha}\tTestMod\n"
    );

    for var in [None, Some("43"), Some("60")] {
        let label = format!("caps_var_{}", var.unwrap_or("none"));
        let (_, rs) = run_custom_profile_parity(&CustomProfileCase {
            label: &label,
            nso: &nso,
            mod_name: "main",
            game_id: "0100deadbeef2000",
            game_tsv: &game_tsv,
            patches_tsv: &patches_tsv,
            extra_files: &[("var_60.tsv", var60_tsv)],
            variant: var,
        });
        let fixups = String::from_utf8(rs["main.fixups.tsv"].clone()).unwrap();
        assert!(fixups.contains("# DYNAMIC_RESOLUTION\t1\n"), "{fixups}");
        assert!(fixups.contains("# SECOND_CAP\t1\n"), "{fixups}");
        if var == Some("43") {
            assert_eq!(&rs["main.patched.bin"][0x144..0x148], &0xD503_201Fu32.to_le_bytes());
        } else if var == Some("60") {
            assert_eq!(&rs["main.patched.bin"][0x148..0x14C], &0xD503_201Fu32.to_le_bytes());
        }
    }
}

#[test]
fn golden_parity_frame_step_rows_and_reloc() {
    // Use bss=0x9000 with 0x1000 text/ro/data -> KEY_PAGE_OFF=0xc000, triggering the 16K-before-64K state page reservation
    let mut w = vec![0xD503_201Fu32; 0x400];
    w[0x100 / 4] = 0xD65F_03C0;
    w[0x200 / 4] = 0xA9BF_7BFD; // stp x29, x30, [sp, #-0x10]!
    w[0x204 / 4] = 0xD65F_03C0;
    w[0x300 / 4] = 0x7100_0508; // subs w8, w8, #1 (08050071)
    w[0x304 / 4] = 0xD65F_03C0;
    w[0x400 / 4] = 0xD65F_03C0; // target for step_bl / helpers
    let (ro, data) = append_mod0_and_eh_frame(&mut w, &[(0x100, 4), (0x200, 8), (0x300, 8), (0x400, 4)]);
    let bid_bytes = [0x9Bu8; 32];
    let bid = hex::encode(&bid_bytes[..16]);
    let mut text = Vec::with_capacity(w.len() * 4);
    for x in w {
        text.extend_from_slice(&x.to_le_bytes());
    }
    let nso = build_uncompressed_nso(&text, &ro, &data, 0x9000, bid_bytes);
    let game_tsv = format!("modules\tmain\nbuild\tv0\t1.0.0\tmain={bid}\n");

    let helpers_tsv = b"# helper block\n0x8000\t34000040\tcbz w0,0x8008\n0x8004\t140003ff\tb 0x9000 (alias core)\n0x8008\t10ffffc1\tadr x1,0x8000\n0x800c\td65f03c0\tret\n";
    let helpers_sha = hex::encode(Sha256::digest(helpers_tsv));
    let patches_clock = format!(
        "format\t1\n\
         step_site\t{bid}\t0x200\tfd7bbfa9\n\
         step_label\t{bid}\tcore\n\
         step_adrp\t{bid}\tx16\tstate\tthe state page\n\
         step_word\t{bid}\tb9400211\tldr w17,[x16]\n\
         step_adrp\t{bid}\tx17\t0x1000\ta module page\n\
         step_bl\t{bid}\t0x400\ta call\n\
         step_b\t{bid}\t0x204\tback\n\
         step_put\t{bid}\t0x200\tb:core\tclock stub\n\
         step_render_scale\t{bid}\n\
         step_reloc_alias\t{bid}\t0x9000\tcore\n\
         step_reloc_block\t{bid}\thelpers.tsv\t{helpers_sha}\tTestHelpers\n\
         step_reloc_site\t{bid}\t0x300\t08050071\t14001400\treloc hook\n"
    );
    let (_, rs_clock) = run_custom_profile_parity(&CustomProfileCase {
        label: "frame_step_clock_reloc",
        nso: &nso,
        mod_name: "main",
        game_id: "0100deadbeef3000",
        game_tsv: &game_tsv,
        patches_tsv: &patches_clock,
        extra_files: &[("helpers.tsv", helpers_tsv)],
        variant: None,
    });
    let fx_clock = String::from_utf8(rs_clock["main.fixups.tsv"].clone()).unwrap();
    assert!(fx_clock.contains("# FPS_STATE_OFF\t0x10000\n"), "{fx_clock}");
    assert!(fx_clock.contains("# PATCH_OFF\t0x20000\n"), "{fx_clock}");
    assert!(fx_clock.contains("# RENDER_SCALE\t1\n"), "{fx_clock}");

    // Stub without clock (reads_state = false): no state page reserved, PATCH_OFF stays 0x10000
    let patches_stub = format!(
        "format\t1\n\
         step_site\t{bid}\t0x200\tfd7bbfa9\n\
         step_label\t{bid}\tfix\n\
         step_word\t{bid}\td503201f\tnop\n\
         step_b\t{bid}\t0x204\tback\n\
         step_put\t{bid}\t0x200\tb:fix\ta fix without clock\n"
    );
    let (_, rs_stub) = run_custom_profile_parity(&CustomProfileCase {
        label: "frame_step_no_clock",
        nso: &nso,
        mod_name: "main",
        game_id: "0100deadbeef3001",
        game_tsv: &game_tsv,
        patches_tsv: &patches_stub,
        extra_files: &[],
        variant: None,
    });
    let fx_stub = String::from_utf8(rs_stub["main.fixups.tsv"].clone()).unwrap();
    assert!(!fx_stub.contains("FPS_STATE_OFF"), "{fx_stub}");
    assert!(fx_stub.contains("# PATCH_OFF\t0x10000\n"), "{fx_stub}");
}

#[test]
fn golden_parity_builtin_sdk_match_cuts() {
    let python = resolve_python().expect("Python interpreter missing");
    let out = std::process::Command::new(&python)
        .arg(repo_root().join("packer/match_rules_json.py"))
        .env("PYTHONUTF8", "1")
        .output()
        .expect("run match_rules_json.py");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let py_rules = rewriter::nso_match::parse_rules_json(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let rs_rules = rewriter::nso_match::builtin_sdk_match_rules();
    assert_eq!(rs_rules.keys().collect::<Vec<_>>(), py_rules.keys().collect::<Vec<_>>());
    for (m, py_list) in &py_rules {
        let rs_list = &rs_rules[m];
        assert_eq!(rs_list.len(), py_list.len(), "rule count for {m}");
        for (r, p) in rs_list.iter().zip(py_list.iter()) {
            assert_eq!(r.name, p.name);
            assert_eq!(r.multi, p.multi);
            assert_eq!(r.functions.len(), p.functions.len());
            for (rf, pf) in r.functions.iter().zip(p.functions.iter()) {
                assert_eq!(rf.size, pf.size);
                assert_eq!(rf.fingerprints, pf.fingerprints);
                assert_eq!(rf.cuts, pf.cuts);
            }
        }
    }

    // Verify sdk rewrite WITHOUT passing explicit match_rules (uses embedded builtin_sdk_match_rules) matches patch_nso.py
    let mut w = vec![0xD503_201Fu32; 0x400];
    w[0x100 / 4] = 0x5280_0020; // mov w0, #1
    w[0x104 / 4] = 0xD65F_03C0; // ret
    let (ro, data) = append_mod0_and_eh_frame(&mut w, &[(0x100, 8)]);
    let mut text = Vec::with_capacity(w.len() * 4);
    for x in w {
        text.extend_from_slice(&x.to_le_bytes());
    }
    let sdk_nso = build_uncompressed_nso(&text, &ro, &data, 0x2000, [0x9Cu8; 32]);
    let (_, rs_sdk) = run_custom_profile_parity(&CustomProfileCase {
        label: "builtin_sdk_match_cuts",
        nso: &sdk_nso,
        mod_name: "sdk",
        game_id: "",
        game_tsv: "",
        patches_tsv: "",
        extra_files: &[],
        variant: None,
    });
    assert!(rs_sdk.contains_key("sdk.match.tsv"), "expected sdk.match.tsv");

    // Verify explicit match_rules override + profile match_cut in patches.tsv matches patch_nso.py
    let module = load_module(&sdk_nso, "main").unwrap();
    let fps = rewriter::nso_match::fingerprints(&module.image, module.text_end()).unwrap();
    let fp_100 = fps[&0x100].as_ref().unwrap().clone();
    let game_tsv = "modules\tmain\n";
    let patches_tsv = format!(
        "format\t1\n\
         match\tmain\tret_override\t8\t{fp_100}\n\
         match_cut\t0x0\t20008052\t40008052\tchange 1 to 2\n"
    );
    let (_, rs_main) = run_custom_profile_parity(&CustomProfileCase {
        label: "profile_match_cuts",
        nso: &sdk_nso,
        mod_name: "main",
        game_id: "0100deadbeef4000",
        game_tsv,
        patches_tsv: &patches_tsv,
        extra_files: &[],
        variant: None,
    });
    assert_eq!(&rs_main["main.patched.bin"][0x100..0x104], &0x5280_0040u32.to_le_bytes());
    assert!(rs_main.contains_key("main.match.tsv"));

    // Verify explicit match_rules overrides builtin_sdk_match_rules when provided
    let sdk_mod = load_module(&sdk_nso, "sdk").unwrap();
    let empty_override: BTreeMap<String, Vec<rewriter::nso_match::MatchRule>> = BTreeMap::new();
    let res_override = rewrite_module(
        &sdk_mod,
        &RewriteOptions {
            module_name: "sdk",
            target: RewriteTarget::Android,
            match_rules: Some(&empty_override),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(res_override.match_tsv.is_none());
}

/// The modules of the named rules' Python tests (rule_corpus.py), by name.
fn rule_corpus() -> BTreeMap<String, Vec<u8>> {
    let dir = std::env::temp_dir().join(format!("peanuts_rule_corpus_{}_{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).unwrap();
    let out = std::process::Command::new(resolve_python().expect("Python interpreter missing"))
        .arg(repo_root().join("crates/golden/tests/rule_corpus.py"))
        .arg(&dir)
        .env("PYTHONUTF8", "1")
        .output()
        .expect("run rule_corpus.py");
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let got = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .map(|p| (p.file_stem().unwrap().to_string_lossy().into_owned(), std::fs::read(&p).unwrap()))
        .collect();
    let _ = std::fs::remove_dir_all(&dir);
    got
}

/// Both rewriters on a module with a made-up profile that has these rows.
fn rule_parity(label: &str, nso: &[u8], rows: &str) -> BTreeMap<String, Vec<u8>> {
    run_custom_profile_parity(&CustomProfileCase {
        label,
        nso,
        mod_name: "main",
        game_id: "0100000000000c0d",
        game_tsv: "name\tMade up\nmodules\tmain\n",
        patches_tsv: &format!("format\t1\n{rows}"),
        extra_files: &[],
        variant: None,
    })
    .1
}

/// The rewriter's rules a profile may name (`packer/nso_match.py` PATCH_RULES).
fn patch_rules() -> Vec<String> {
    let py = std::fs::read_to_string(repo_root().join("packer/nso_match.py")).unwrap();
    let list = py.lines().find_map(|l| l.strip_prefix("PATCH_RULES = (")?.split(')').next()).expect("PATCH_RULES");
    list.split(',').map(|r| r.trim().trim_matches('\'').to_string()).filter(|r| !r.is_empty()).collect()
}

#[test]
fn every_named_rule_is_carried_out() {
    // a rule the Rust rewriter only accepts by name fails here: its module must change as the Python changes it, and a count that is not
    // reached must be a [RED] line. A new rule needs its module in rule_corpus.py
    let corpus = rule_corpus();
    let bare = corpus.keys().map(|k| k.split('-').next().unwrap().to_string()).collect::<std::collections::BTreeSet<_>>();
    let rules = patch_rules();
    assert_eq!(bare, rules.iter().cloned().collect(), "the rules of rule_corpus.py and of PATCH_RULES");
    for rule in &rules {
        let nso = corpus.get(rule).unwrap_or_else(|| panic!("no module with the shape of rule {rule}"));
        let changed = |log: &[u8]| String::from_utf8_lossy(log).lines().any(|l| !l.starts_with("[RED]") && l.contains(&format!("rule {rule}")));
        let (py, rs) = (rule_parity(rule, nso, ""), run_rust_rewriter("main", nso, RewriteTarget::Android).0);
        assert!(changed(&py["main.log"]) && changed(&rs["main.log"]), "rule {rule} does not change its module");
        let red = |rows: &str| {
            let log = String::from_utf8(rule_parity(rule, nso, rows)["main.log"].clone()).unwrap();
            log.lines().filter(|l| l.starts_with("[RED]")).map(str::to_string).collect::<Vec<_>>()
        };
        assert_eq!(red(&format!("rule\t{rule}\t1\tmade up: one\n")), Vec::<String>::new());
        let short = red(&format!("rule\t{rule}\t99\tmade up: more than there are\n"));
        assert!(short.len() == 1 && short[0].contains(&format!("rule {rule}")) && short[0].contains("99"), "{short:?}");
    }
}

#[test]
fn golden_parity_rule_corpus() {
    // every image of the rules' Python tests, found or refused, with a profile that names all three rules: the module, the tables, the counts and the lines are the Python's
    let rows: String = patch_rules().iter().map(|r| format!("rule\t{r}\tmade up\n")).collect();
    let corpus: Vec<_> = rule_corpus().into_iter().collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let taken = std::sync::Mutex::new(BTreeMap::<String, usize>::new());
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while let Some((name, nso)) = corpus.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let out = rule_parity(name, nso, &rows);
                    let log = String::from_utf8_lossy(&out["main.log"]).into_owned();
                    for r in patch_rules() {
                        if log.lines().any(|l| !l.starts_with("[RED]") && l.contains(&format!("rule {r}"))) {
                            *taken.lock().unwrap().entry(r).or_default() += 1;
                        }
                    }
                }
            });
        }
    });
    let taken = taken.into_inner().unwrap();
    println!("{} modules, the rule carried out in {taken:?}", corpus.len());
    assert!(corpus.len() > 80 && taken.len() == patch_rules().len() && taken.values().all(|&n| n > 3), "{} modules, {taken:?}", corpus.len());
}

#[test]
fn a_module_without_a_rule_counts_as_stale() {
    // what an earlier version of this crate left: the same module with the rule's words still as the file has them
    for (rule, nso) in rule_corpus().into_iter().filter(|(n, _)| !n.contains('-')) {
        let mut out = run_rust_rewriter("main", &nso, RewriteTarget::Android).2;
        assert_eq!(lacks(&out), None, "{rule}");
        let module = load_module(&nso, "main").unwrap();
        out.patched_bin[..module.text_end()].copy_from_slice(&module.image[..module.text_end()]);
        assert_eq!(lacks(&out), Some(rule.as_str()));
    }
}

/// Both rewriters on a text of `len` bytes with a site every 0x500 bytes; `again`: the area before the base is too small at first.
/// The Python takes minutes for each: `DM_REWRITE_J=8 cargo test -p golden -- --ignored long_text`.
fn long_text(name: &str, len: usize, again: bool) {
    let mut w = vec![0xD503_201Fu32; len / 4];
    let functions: Vec<(u32, u32)> = (0x100..len as u32 - 0x1000).step_by(0x500).map(|a| (a, 0x500)).collect();
    for &(a, _) in &functions {
        w[a as usize / 4] = 0xAA00_03F2; // mov x18, x0
    }
    let (ro, data) = append_mod0_and_eh_frame(&mut w, &functions);
    let text: Vec<u8> = w.iter().flat_map(|x| x.to_le_bytes()).collect();
    let nso = build_uncompressed_nso(&text, &ro, &data, 0x4000, [0x42u8; 32]);
    verify_fixture_parity(name, &nso, RewriteTarget::Android);
    let out = run_rust_rewriter("main", &nso, RewriteTarget::Android).2;
    assert_eq!(out.log.iter().any(|l| l.contains("rewriting again with")), again);
    assert_eq!(lacks(&out), None);
}

#[test]
#[ignore = "takes minutes and gigabytes"]
fn golden_parity_long_text_small_area() {
    long_text("small_area", 0x07C0_0000, true);
}

#[test]
#[ignore = "takes minutes and gigabytes"]
fn golden_parity_long_text_no_area() {
    // ends within 64 KB of a branch's reach: no room before the base at first
    long_text("no_area", 0x07FE_4000, true);
}

#[test]
#[ignore = "takes minutes and gigabytes"]
fn golden_parity_long_text_two_areas() {
    long_text("two_areas", 0x0840_0000, false);
}
