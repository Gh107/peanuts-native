use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use golden::{
    fixture_benchmark_4mb, fixture_core_rewrites, fixture_core_rewrites_with_bss, fixture_spin_self_loop, fixture_x18_classes, fixture_jump_tables, fixture_windows_and_spin, repo_root,
    resolve_python, run_python_patch_nso, run_rust_rewriter, sha256_hex,
};
use pnk_patchops::parse_patches;
use rewriter::{build_uncompressed_nso, load_module, rewrite_module, RewriteOptions, RewriteTarget};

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
    let rules = std::process::Command::new(&python).arg(repo.join("packer/match_rules_json.py")).output().expect("run match_rules_json.py");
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
