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
