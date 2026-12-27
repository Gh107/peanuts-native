// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use pnk_patchops::parse_patches;
use rewriter::asm::decode_insn;
use rewriter::{
    build_uncompressed_nso, load_module, lz4_block_decompress, parse_patches_tsv, rewrite_module, RewriteOptions, RewriteTarget,
};

#[test]
fn lz4_block_roundtrip_and_bounds_check() {
    // Literal "Hello!" (len 6 -> token 0x60)
    let compressed = [0x60u8, b'H', b'e', b'l', b'l', b'o', b'!'];
    let out = lz4_block_decompress(&compressed, 6).expect("valid lz4 block");
    assert_eq!(&out, b"Hello!");

    // Copy repeat: "abcabcabc" -> lit 3 "abc", offset=3, match_len=6 (ml_token = 6-4 = 2)
    let compressed_rep = [0x32u8, b'a', b'b', b'c', 0x03, 0x00];
    let out_rep = lz4_block_decompress(&compressed_rep, 9).expect("repeat lz4 block");
    assert_eq!(&out_rep, b"abcabcabc");

    assert!(lz4_block_decompress(&compressed, 99).is_err());
}

#[test]
fn parses_real_repo_sdk_patches_tsv() {
    let sdk_tsv = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("packer")
        .join("sdk_patches.tsv");
    let bytes = std::fs::read(&sdk_tsv).expect("read packer/sdk_patches.tsv");
    let tables = parse_patches_tsv(&bytes).expect("parse sdk_patches.tsv");
    assert!(!tables.cuts.is_empty(), "sdk_patches.tsv should have build cuts");
}

#[test]
fn rewrites_trinity_and_unity_tsb_patterns() {
    // Build NOP-filled synthetic text with Unity 2018 fingerprint + TSB handshake
    let mut text = Vec::with_capacity(0x2000);
    for _ in 0..(0x2000 / 4) {
        text.extend_from_slice(&0xD503_201Fu32.to_le_bytes());
    }
    // 0x100: add x8, x19, #0x118; stlr w9, [x8]; add x10, x19, #0x80; ldr w11, [x10]; ret
    let insns: [u32; 5] = [0x9104_6268, 0x889F_FD09, 0x9102_026A, 0xB940_014B, 0xD65F_03C0];
    for (k, w) in insns.iter().enumerate() {
        text[0x100 + k * 4..0x104 + k * 4].copy_from_slice(&w.to_le_bytes());
    }
    let mut ro = vec![0u8; 0x1000];
    ro[0..4].copy_from_slice(b"MOD0");
    ro[0x100..0x128].copy_from_slice(b"UnityGfxDeviceWorker\x002018.4.23f1\0\0\0\0\0\0\0\0");
    text[4..8].copy_from_slice(&0x2000u32.to_le_bytes());

    let nso = build_uncompressed_nso(&text, &ro, &vec![0u8; 0x1000], 0, [0x77u8; 32]);
    let module = load_module(&nso, "main").unwrap();
    let out = rewrite_module(&module, &RewriteOptions { module_name: "main", target: RewriteTarget::Android, ..Default::default() }).unwrap();

    // ldr w11, [x10] at 0x10c must become ldar w11, [x10] (0x88DF_FD4B)
    let patched_word = u32::from_le_bytes(out.patched_bin[0x10C..0x110].try_into().unwrap());
    assert_eq!(patched_word, 0x88DF_FD4B);
    assert_eq!(out.stats.get("unity_tsb").copied(), Some(1));
    assert!(decode_insn(patched_word, 0x10C).is_valid());
}

/// The loads of a made-up Unity 2018 module with `insns` at 0x100 that the rewriter made load-acquires.
fn unity_tsb_loads(insns: &[u32]) -> Vec<usize> {
    let mut text: Vec<u8> = (0..0x2000 / 4).flat_map(|_| 0xD503_201Fu32.to_le_bytes()).collect();
    for (k, w) in insns.iter().enumerate() {
        text[0x100 + k * 4..0x104 + k * 4].copy_from_slice(&w.to_le_bytes());
    }
    let mut ro = vec![0u8; 0x1000];
    ro[0..4].copy_from_slice(b"MOD0");
    ro[0x100..0x120].copy_from_slice(b"UnityGfxDeviceWorker\x002018.1.2f1\0");
    text[4..8].copy_from_slice(&0x2000u32.to_le_bytes());
    let nso = build_uncompressed_nso(&text, &ro, &vec![0u8; 0x1000], 0, [0x77u8; 32]);
    let module = load_module(&nso, "main").unwrap();
    let out = rewrite_module(&module, &RewriteOptions { module_name: "main", target: RewriteTarget::Android, ..Default::default() }).unwrap();
    let word = |b: &[u8], k: usize| u32::from_le_bytes(b[0x100 + k * 4..0x104 + k * 4].try_into().unwrap());
    (0..insns.len()).filter(|&k| insns[k] & 0xFFFF_FC00 == 0xB940_0000 && word(&out.patched_bin, k) == 0x88DF_FC00 | insns[k] & 0x3FF).collect()
}

/// Unity 2018.1.2f1 (Katamari Damacy REROLL): the last check of a function takes the flag's address from a stack slot.
#[test]
fn unity_tsb_last_check_through_the_stack() {
    // add x9, x19, #0x40; stlr w8, [x9]; add x8, x19, #0xd8; ldr w8, [x8]; nop
    let check = [0x9101_0269, 0x889F_FD28, 0x9103_6268, 0xB940_0108, 0xD503_201F];
    // add x9, x19, #0x40; stlr w8, [x9]; cmp w20, #1; b.eq; ldr x8, [sp, #0x10]; ldr w8, [x8]; cbz w8; ret
    let tail = [0x9101_0269, 0x889F_FD28, 0x7100_069F, 0x5400_0080, 0xF940_0BE8, 0xB940_0108, 0x3400_0048, 0xD65F_03C0];
    assert_eq!(unity_tsb_loads(&[&check[..], &check, &tail].concat()), [3, 8, 15]);
    assert!(unity_tsb_loads(&tail).is_empty(), "no check before it: the slot could hold any address");
    let far = [&check[..], &[0xD503_201F; 0x100], &tail].concat();
    assert_eq!(unity_tsb_loads(&far), [3], "too far after a check");
    let mut other = tail;
    other[0] = 0x9102_0269; // add x9, x19, #0x80
    assert_eq!(unity_tsb_loads(&[&check[..], &other].concat()), [3], "it stores another field");
}

fn window_module(words: &[u32], other: &[u32]) -> Vec<u8> {
    let mut text = 0xD503_201Fu32.to_le_bytes().repeat(0x1000 / 4);
    for (at, w) in words.iter().enumerate().map(|(k, w)| (0x100 + 4 * k, w)).chain(other.iter().enumerate().map(|(k, w)| (0x200 + 4 * k, w))) {
        text[at..at + 4].copy_from_slice(&w.to_le_bytes());
    }
    text[4..8].copy_from_slice(&0x1000u32.to_le_bytes());
    let mut ro = vec![0u8; 0x1000];
    ro[0..4].copy_from_slice(b"MOD0");
    // .eh_frame_hdr at 0x1800 and .eh_frame at 0x1a00 with the two functions, as test_nso_match.py's image()
    let functions: Vec<(i32, i32)> = [(0x100, words), (0x200, other)]
        .iter()
        .filter(|(_, w)| !w.is_empty())
        .map(|&(at, w)| (at, 4 * w.len() as i32))
        .collect();
    let count = functions.len() as i32;
    let mut put = |at: i32, v: i32| ro[at as usize - 0x1000..at as usize - 0xFFC].copy_from_slice(&v.to_le_bytes());
    put(0x1010, 0x800);
    put(0x1014, 0x80C + 8 * count);
    put(0x1800, i32::from_le_bytes([1, 0x1B, 3, 0x3B]));
    put(0x1804, 0x1A00 - 0x1804);
    put(0x1808, count);
    for (i, w) in [16, 0, i32::from_le_bytes(*b"\x01zR\0"), 0x011E_7804, 0x1B].into_iter().enumerate() {
        put(0x1A00 + 4 * i as i32, w);
    }
    for (i, &(start, bytes)) in functions.iter().enumerate() {
        let (row, fde) = (0x180C + 8 * i as i32, 0x1A40 + 24 * i as i32);
        put(row, start - 0x1800);
        put(row + 4, fde - 0x1800);
        put(fde, 16);
        put(fde + 4, fde + 4 - 0x1A00);
        put(fde + 8, start - (fde + 8));
        put(fde + 12, bytes);
    }
    build_uncompressed_nso(&text, &ro, &[0u8; 0x1000], 0, [0x78u8; 32])
}

/// The two layouts of `packer/tests/test_exclusive_window.py` (`over_a_block`, `store_first`), whose stores do not follow their loads:
/// each is copied whole, and the block between its parts stays as it is.
#[test]
fn split_exclusive_windows_are_copied_whole() {
    let over = [
        0x3500_0080, 0x085F_FC32, 0x34FF_FFD2, 0x1400_0004, 0xD503_201F, 0xD503_201F, 0xD65F_03C0, 0xD503_201F, 0x0802_FC23, 0x35FF_FEE2,
        0xD65F_03C0,
    ];
    let first = [
        0x1400_0008, 0xC802_FC23, 0x3500_00C2, 0x1400_000A, 0xD503_3F5F, 0xD503_201F, 0x1400_0002, 0xD503_201F, 0xC85F_FC24, 0xEB12_009F,
        0x54FF_FEE0, 0x17FF_FFF9, 0xD503_201F, 0xD65F_03C0,
    ];
    let options = RewriteOptions { module_name: "main", target: RewriteTarget::Android, ..Default::default() };
    for (words, parts, between, store) in [
        (&over[..], ["0x104\tW\t0x110\n", "0x11c\tW\t0x128\n"], 0x110..0x11C, 0x11Cu32),
        (&first[..], ["0x120\tW\t0x12c\n", "0x104\tW\t0x10c\n"], 0x10C..0x120, 0x104),
    ] {
        let module = load_module(&window_module(words, &[]), "main").unwrap();
        let out = rewrite_module(&module, &options).unwrap();
        assert_eq!(out.stats.get("retry_window").copied(), Some(1));
        for part in parts {
            assert!(out.sites_tsv.contains(part), "{}", out.sites_tsv);
        }
        assert_eq!(out.patched_bin[between.clone()], module.image[between]);

        let enter = [0x1400_0000 | ((store.wrapping_sub(0x200) / 4) & 0x03FF_FFFF) | 0x0300_0000, 0xD65F_03C0];
        let module = load_module(&window_module(words, &enter), "main").unwrap();
        let error = rewrite_module(&module, &options).unwrap_err().to_string();
        assert!(error.contains("branch into split window from another function 200"), "{error}");
    }
}

#[test]
fn obs_pnk_tune_gate_merges_with_patch_ops_branch_skip() {
    const OBS_PNK_TUNE: u32 = 39;
    let site_id: u32 = 7;
    let oid = (site_id << 8) | OBS_PNK_TUNE;
    let bid_bytes = [0x42u8; 32];
    let bid_hex = "42".repeat(16);

    let mut text = 0xD503_201Fu32.to_le_bytes().repeat(0x1000 / 4);
    // 0x100: nop (targeted by patch-ops/1 branch_skip +2 -> b +8)
    // 0x104: mov w0, #1 (targeted by patches.tsv OBS_PNK_TUNE gate)
    // 0x108: ret
    text[0x104..0x108].copy_from_slice(&0x5280_0020u32.to_le_bytes());
    text[0x108..0x10C].copy_from_slice(&0xD65F_03C0u32.to_le_bytes());
    text[4..8].copy_from_slice(&0x1000u32.to_le_bytes());

    let mut ro = vec![0u8; 0x1000];
    ro[0..4].copy_from_slice(b"MOD0");
    let nso = build_uncompressed_nso(&text, &ro, &vec![0u8; 0x1000], 0, bid_bytes);
    let module = load_module(&nso, "main").unwrap();

    let patches_tsv = format!("format\t1\nobs\t{bid_hex}\t0x104\t{oid:#x}\t52800020\tgeneric tune gate\n");
    let tables = parse_patches_tsv(patches_tsv.as_bytes()).expect("parse obs patches.tsv");

    let patches_toml = b"format = \"patch-ops/1\"\n\
        [[op]]\n\
        id = \"skip_two\"\n\
        op = \"branch_skip\"\n\
        site = \"0x100\"\n\
        expect = \"1f 20 03 d5\"\n\
        delta_insns = 2\n";
    let manifest = parse_patches(patches_toml).expect("parse patch-ops/1 manifest");

    let opts = RewriteOptions {
        module_name: "main",
        target: RewriteTarget::Android,
        patch_tables: Some(&tables),
        patch_ops: Some(&manifest),
        ..Default::default()
    };
    let out = rewrite_module(&module, &opts).expect("merge obs gate with branch_skip");

    // 0x100 became b +8 (0x1400_0002) and was recorded in cuts.tsv.
    let skip_word = u32::from_le_bytes(out.patched_bin[0x100..0x104].try_into().unwrap());
    assert_eq!(skip_word, 0x1400_0002);
    assert!(out.cuts_tsv.contains("patch-ops/1 skip_two"), "{}", out.cuts_tsv);
    assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);

    // 0x104 branches to an obs trampoline and both gates.tsv and obs.tsv record oid = (7 << 8) | 39.
    let gate_word = u32::from_le_bytes(out.patched_bin[0x104..0x108].try_into().unwrap());
    assert_eq!(gate_word & 0xFC00_0000, 0x1400_0000, "expected branch trampoline at 0x104");
    let expected_gate_cols = format!("\tobs\t{oid}\t0x104\n");
    assert!(out.gates_tsv.contains(&expected_gate_cols), "gates.tsv:\n{}", out.gates_tsv);
    let expected_obs_row = format!("0x104\t{oid}\t52800020\tgeneric tune gate\n");
    assert!(out.obs_tsv.contains(&expected_obs_row), "obs.tsv:\n{}", out.obs_tsv);

    // Colliding offset between patch-ops/1 branch_skip and OBS_PNK_TUNE fails closed (the replaced branch cannot be relocated).
    let bad_tsv = format!("format\t1\nobs\t{bid_hex}\t0x100\t{oid:#x}\td503201f\tcolliding gate\n");
    let bad_tables = parse_patches_tsv(bad_tsv.as_bytes()).expect("parse colliding obs");
    let bad_opts = RewriteOptions {
        module_name: "main",
        target: RewriteTarget::Android,
        patch_tables: Some(&bad_tables),
        patch_ops: Some(&manifest),
        ..Default::default()
    };
    let err = rewrite_module(&module, &bad_opts).unwrap_err().to_string();
    assert!(err.contains("cannot be relocated") && err.contains("0x100"), "unexpected error: {err}");
}
