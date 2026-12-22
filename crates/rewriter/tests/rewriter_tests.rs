// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use rewriter::asm::decode_insn;
use rewriter::{build_uncompressed_nso, load_module, lz4_block_decompress, parse_patches_tsv, rewrite_module, RewriteOptions, RewriteTarget};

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
