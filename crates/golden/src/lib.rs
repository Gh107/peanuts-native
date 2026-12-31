// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! Synthetic ARM64 NSO fixture builders and SHA-256 parity comparison helpers for `crates/golden`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use rewriter::asm::{enc_addi, enc_adrp, enc_b, enc_bl, enc_blr, enc_br, enc_ldrx, enc_strx, NOP, RET};
use rewriter::{build_uncompressed_nso, load_module, rewrite_module, RewriteOptions, RewriteOutput, RewriteTarget};
use sha2::{Digest, Sha256};

const PREFERRED_DEVENV_PYTHON: &str = r"D:\David\Development\OpenSource\devenv\py\Scripts\python.exe";

/// Resolves the Python interpreter at runtime, preferring `$PYTHON`, then `D:\David\Development\OpenSource\devenv\py\Scripts\python.exe`,
/// then `python3` / `python` on `PATH`.
pub fn resolve_python() -> Result<String, String> {
    if let Ok(py) = std::env::var("PYTHON") {
        let trimmed = py.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    if Path::new(PREFERRED_DEVENV_PYTHON).is_file() {
        return Ok(PREFERRED_DEVENV_PYTHON.to_string());
    }
    for cand in ["python3", "python"] {
        if let Ok(out) = Command::new(cand)
            .arg("--version")
            .env("PYTHONUTF8", "1")
            .output()
            && out.status.success()
        {
            return Ok(cand.to_string());
        }
    }
    Err("no working Python interpreter found (checked $PYTHON, devenv python, python3, python on PATH)".to_string())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Builds a valid minimal `.eh_frame_hdr` + `.eh_frame` inside `ro` (starting at `ro_base`)
/// describing `functions: &[(start, size)]` so both `patch_nso.py` and `rewriter` see identical FDEs.
pub fn append_mod0_and_eh_frame(text_words: &mut Vec<u32>, functions: &[(u32, u32)]) -> (Vec<u8>, Vec<u8>) {
    // Ensure text has MOD0 pointer at +4: word[0] = b <text_end> or NOP, word[1] = mod0_offset
    while text_words.len() < 8 {
        text_words.push(NOP);
    }
    let text_len = (text_words.len() * 4 + 0xFFF) & !0xFFF;
    text_words.resize(text_len / 4, NOP);
    let mod0_off = text_len as u32; // put MOD0 at start of ro segment
    text_words[0] = 0x1400_0000 | 2; // b +8
    text_words[1] = mod0_off;

    // Build ro segment: MOD0 (0x20 bytes) + CIE + FDEs + eh_frame_hdr
    let mut ro = Vec::new();
    // MOD0 header: magic, dynamic_off, bss_start, bss_end, eh_frame_hdr_start, eh_frame_hdr_end, module_off
    ro.extend_from_slice(b"MOD0");
    ro.extend_from_slice(&0i32.to_le_bytes()); // dynamic
    ro.extend_from_slice(&0i32.to_le_bytes()); // bss_start
    ro.extend_from_slice(&0i32.to_le_bytes()); // bss_end
    let hdr_placeholder_pos = ro.len();
    ro.extend_from_slice(&0i32.to_le_bytes()); // eh_frame_hdr_start (rel to MOD0)
    ro.extend_from_slice(&0i32.to_le_bytes()); // eh_frame_hdr_end (rel to MOD0)
    ro.extend_from_slice(&0i32.to_le_bytes()); // module_object

    // CIE at ro + 0x1C (20 bytes total -> length 16)
    let cie_off = mod0_off as usize + ro.len();
    // length=16, cie_id=0, ver=1, aug="zR\0", code_align=1, data_align=0x7c(-4), ra=30, aug_len=1, R_enc=0x1b (sdata4|pcrel)
    let cie_body: [u8; 16] = [0, 0, 0, 0, 1, b'z', b'R', 0, 1, 0x7C, 30, 1, 0x1B, 0, 0, 0];
    ro.extend_from_slice(&(cie_body.len() as u32).to_le_bytes());
    ro.extend_from_slice(&cie_body);

    let mut fde_offsets = Vec::with_capacity(functions.len());
    for &(fn_start, fn_size) in functions {
        let fde_off = mod0_off as usize + ro.len();
        fde_offsets.push((fn_start, fde_off as u32));
        let fde_len = 12u32; // cie_ptr (4) + initial_loc (4) + range (4)
        ro.extend_from_slice(&fde_len.to_le_bytes());
        let cie_ptr_off = fde_off + 4;
        let cie_delta = (cie_ptr_off - cie_off) as u32;
        ro.extend_from_slice(&cie_delta.to_le_bytes());
        let init_loc_off = fde_off + 8;
        let rel_start = (fn_start as i32) - (init_loc_off as i32);
        ro.extend_from_slice(&rel_start.to_le_bytes());
        ro.extend_from_slice(&fn_size.to_le_bytes());
    }

    // eh_frame_hdr
    let ehs_rel = ro.len() as i32;
    let ehs_abs = mod0_off as i32 + ehs_rel;
    // version=1, eh_frame_ptr_enc=0x1b (sdata4|pcrel), fde_count_enc=0x03 (udata4), table_enc=0x3b (sdata4|datarel)
    ro.extend_from_slice(&[1, 0x1B, 0x03, 0x3B]);
    let ptr_off = mod0_off as i32 + ro.len() as i32;
    ro.extend_from_slice(&(cie_off as i32 - ptr_off).to_le_bytes());
    ro.extend_from_slice(&(fde_offsets.len() as u32).to_le_bytes());
    for (fn_start, fde_off) in fde_offsets {
        ro.extend_from_slice(&(fn_start as i32 - ehs_abs).to_le_bytes());
        ro.extend_from_slice(&(fde_off as i32 - ehs_abs).to_le_bytes());
    }
    let ehe_rel = ro.len() as i32;

    ro[hdr_placeholder_pos..hdr_placeholder_pos + 4].copy_from_slice(&ehs_rel.to_le_bytes());
    ro[hdr_placeholder_pos + 4..hdr_placeholder_pos + 8].copy_from_slice(&ehe_rel.to_le_bytes());

    // Pad ro to 4KB page and make a 4KB data segment
    let ro_padded = (ro.len() + 0xFFF) & !0xFFF;
    ro.resize(ro_padded, 0);
    let data = vec![0u8; 0x1000];
    (ro, data)
}

fn words_to_bytes(words: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(words.len() * 4);
    for w in words {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

/// Fixture 1: `svc`, `tpidr*`, `cntpct`/`cntvct`, `ctr_el0`, `sub sp, sp, xN`, guest `x18` (`plain`, `sp`, `cond`, `pcrel`, `blr`).
pub fn fixture_core_rewrites() -> Vec<u8> {
    fixture_core_rewrites_with_bss(0x2000)
}

/// `fixture_core_rewrites` with a chosen .bss size: a .bss past 112 MB puts the patch area before the base (FAR, negative PATCH_OFF).
pub fn fixture_core_rewrites_with_bss(bss: u32) -> Vec<u8> {
    let mut w = vec![NOP; 0x100]; // 0x400 bytes
    let mut fns = Vec::new();

    // fn1 at 0x100: svc + sysregs + sp_align
    let fn1 = 0x100u32;
    let i = (fn1 / 4) as usize;
    w[i] = 0xD53B_D060; // mrs x0, tpidrro_el0
    w[i + 1] = 0xD53B_D041; // mrs x1, tpidr_el0
    w[i + 2] = 0xD51B_D042; // msr tpidr_el0, x2
    w[i + 3] = 0xD53B_E023; // mrs x3, cntpct_el0
    w[i + 4] = 0xD53B_E044; // mrs x4, cntvct_el0
    w[i + 5] = 0xD53B_0025; // mrs x5, ctr_el0
    w[i + 6] = 0xD400_0A01; // svc #0x50
    w[i + 7] = 0xCB26_63FF; // sub sp, sp, x6
    w[i + 8] = 0xD53B_D072; // mrs x18, tpidrro_el0
    w[i + 9] = 0xD51B_D052; // msr tpidr_el0, x18
    w[i + 10] = RET;
    fns.push((fn1, 11 * 4));

    // fn2 at 0x200: x18 plain, sp, pre-index sp, cond, pcrel, blr
    let fn2 = 0x200u32;
    let j = (fn2 / 4) as usize;
    w[j] = 0xAA00_03F2; // mov x18, x0
    w[j + 1] = 0xF940_0641; // ldr x1, [x18, #8]
    w[j + 2] = 0x9100_0652; // add x18, x18, #1
    w[j + 3] = 0xF900_0252; // str x18, [x18]
    w[j + 4] = 0xF81F_0FF2; // str x18, [sp, #-16]!
    w[j + 5] = 0x9100_025F; // mov sp, x18
    w[j + 6] = 0xB400_0052; // cbz x18, +8
    w[j + 7] = 0x1000_0092; // adr x18, +16
    w[j + 8] = enc_adrp(18, (fn2 + 32) as i64, 0x1000).unwrap(); // adrp x18, 0x1000
    w[j + 9] = enc_blr(18); // blr x18
    w[j + 10] = RET;
    fns.push((fn2, 11 * 4));

    let (ro, data) = append_mod0_and_eh_frame(&mut w, &fns);
    let text = words_to_bytes(&w);
    build_uncompressed_nso(&text, &ro, &data, bss, [0x11u8; 32])
}

/// Fixture 2: exclusive `ldxr`/`stxr` windows (with `x18` and retry block) + `acquire_lock_sites` + spin wait.
pub fn fixture_windows_and_spin() -> Vec<u8> {
    let mut w = vec![NOP; 0x180];
    let mut fns = Vec::new();

    // fn1 at 0x100: acquire_lock_site (ldxr w8, [x0]; cbnz w8, -4; stxr w9, w10, [x0]; cbnz w9, -12)
    let fn1 = 0x100u32;
    let i = (fn1 / 4) as usize;
    w[i] = 0x885F_7C08; // ldxr w8, [x0]
    w[i + 1] = 0x35FF_FFE8; // cbnz w8, -4
    w[i + 2] = 0x8809_7C0A; // stxr w9, w10, [x0]
    w[i + 3] = 0x35FF_FFA9; // cbnz w9, -12
    w[i + 4] = RET;
    fns.push((fn1, 5 * 4));

    // fn2 at 0x200: exclusive window with x18 and out-of-window conditional branch
    let fn2 = 0x200u32;
    let j = (fn2 / 4) as usize;
    w[j] = 0xC85F_7C08; // ldxr x8, [x0]
    w[j + 1] = 0xEB12_011F; // cmp x8, x18
    w[j + 2] = 0x5400_0081; // b.ne +16 (exits window to j+6)
    w[j + 3] = 0x9100_0512; // add x18, x8, #1
    w[j + 4] = 0xC809_7C12; // stxr w9, x18, [x0]
    w[j + 5] = 0x35FF_FF69; // cbnz w9, -20 (to j+0)
    w[j + 6] = RET;
    fns.push((fn2, 7 * 4));

    // fn3 at 0x300: plain spin-wait loop (ldr w8, [x0]; cmp w8, #0; b.eq -8; ret)
    let fn3 = 0x300u32;
    let k = (fn3 / 4) as usize;
    w[k] = 0xB940_0008; // ldr w8, [x0]
    w[k + 1] = 0x7100_011F; // cmp w8, #0
    w[k + 2] = 0x54FF_FFC0; // b.eq -8 (to k+0)
    w[k + 3] = RET;
    fns.push((fn3, 4 * 4));

    // fn4 at 0x400: RMW spin-wait (ldxr w8,[x0]; add w8,w8,#1; stxr w9,w8,[x0]; cbnz w9,-12; ldr w10,[x1]; cmp w10,#0; ldaxr w8,[x0]; sub w8,w8,#1; stxr w9,w8,[x0]; cbnz w9,-12; b.eq fn4)
    let fn4 = 0x400u32;
    let m = (fn4 / 4) as usize;
    w[m] = 0x885F_7C08; // ldxr w8, [x0]
    w[m + 1] = 0x1100_0508; // add w8, w8, #1
    w[m + 2] = 0x8809_7C08; // stxr w9, w8, [x0]
    w[m + 3] = 0x35FF_FFA9; // cbnz w9, -12
    w[m + 4] = 0xB940_002A; // ldr w10, [x1]
    w[m + 5] = 0x7100_015F; // cmp w10, #0
    w[m + 6] = 0x885F_FC08; // ldaxr w8, [x0]
    w[m + 7] = 0x5100_0508; // sub w8, w8, #1
    w[m + 8] = 0x8809_7C08; // stxr w9, w8, [x0]
    w[m + 9] = 0x35FF_FFA9; // cbnz w9, -12
    w[m + 10] = 0x54FF_FEC0; // b.eq -40 (to m+0)
    w[m + 11] = RET;
    fns.push((fn4, 12 * 4));

    let (ro, data) = append_mod0_and_eh_frame(&mut w, &fns);
    let text = words_to_bytes(&w);
    build_uncompressed_nso(&text, &ro, &data, 0x2000, [0x22u8; 32])
}

/// Exclusive loops with a stack store inside: Pokemon Legends: Arceus 1.1.1's two, one that counts, one with `x18` (a window) and two that stay (a load
/// inside; a store through another register).
pub fn fixture_spill_loops() -> Vec<u8> {
    let mut w = vec![NOP; 0x200];
    let mut fns = Vec::new();
    let loops: [&[u32]; 6] = [
        // ldaxr x9,[x8]; str x9,[sp,#0xa0]; stlxr w9,xzr,[x8]; cbnz w9
        &[0xC85F_FD09, 0xF900_53E9, 0xC809_FD1F, 0x35FF_FFA9],
        // ldaxr x8,[x26]; str x8,[sp,#0x88]; stlxr w8,xzr,[x26]; cbnz w8
        &[0xC85F_FF48, 0xF900_47E8, 0xC808_FF5F, 0x35FF_FFA8],
        // ldxr w9,[x8]; add w10,w9,#1; stp w9,w10,[sp,#0x20]; stur w10,[x29,#-8]; stxr w11,w10,[x8]; cbnz w11
        &[0x885F_7D09, 0x1100_052A, 0x2904_2BE9, 0xB81F_83AA, 0x880B_7D0A, 0x35FF_FF6B],
        // ldaxr x18,[x8]; str x18,[sp,#0xa0]; stlxr w9,xzr,[x8]; cbnz w9
        &[0xC85F_FD12, 0xF900_53F2, 0xC809_FD1F, 0x35FF_FFA9],
        &[0xC85F_FD09, 0xF900_53E9, 0xF940_53EA, 0xC809_FD1F, 0x35FF_FF89],
        &[0xC85F_FD09, 0xF900_0269, 0xC809_FD1F, 0x35FF_FFA9],
    ];
    for (n, words) in loops.iter().enumerate() {
        let at = 0x40 * (n + 1);
        w[at..at + words.len()].copy_from_slice(words);
        w[at + words.len()] = RET;
        fns.push((4 * at as u32, 4 * (words.len() as u32 + 1)));
    }
    let (ro, data) = append_mod0_and_eh_frame(&mut w, &fns);
    let text = words_to_bytes(&w);
    build_uncompressed_nso(&text, &ro, &data, 0x2000, [0x2Au8; 32])
}

/// Fixture 4: byte jump table (`adr x18; ldrb; add x18; br x18`) + offset jump table (`cmp; b.hi; ldrsw; add x18; br x18`).
pub fn fixture_jump_tables() -> Vec<u8> {
    let mut w = vec![NOP; 0x200];
    let mut fns = Vec::new();

    // fn1 at 0x100: byte jump table (target base = 0x120)
    let fn1 = 0x100u32;
    let i = (fn1 / 4) as usize;
    // adr x18, 0x120 (pc = 0x100, delta = +0x20 -> immlo=0, immhi=8 -> 0x1000_0112)
    w[i] = 0x1000_0112; // adr x18, 0x120
    w[i + 1] = 0x3861_6800; // ldrb w0, [x0, x1]
    w[i + 2] = 0x8B00_0A52; // add x18, x18, x0, lsl #2
    w[i + 3] = 0xD61F_0240; // br x18
    w[i + 8] = RET; // 0x120
    fns.push((fn1, 10 * 4));

    // fn2 at 0x200: offset jump table stored at ro + 0x200 (0x1200)
    let fn2 = 0x200u32;
    let j = (fn2 / 4) as usize;
    let table_addr = 0x1200i64;
    w[j] = enc_adrp(1, fn2 as i64, table_addr).unwrap(); // adrp x1, 0x1000
    w[j + 1] = 0x9108_0021; // add x1, x1, #0x200
    w[j + 2] = 0x7100_081F; // cmp w0, #2
    w[j + 3] = 0x5400_0088; // b.hi +16 (to j+7 = 0x21c)
    w[j + 4] = 0xB8A0_7828; // ldrsw x8, [x1, x0, lsl #2]
    w[j + 5] = 0x8B01_0112; // add x18, x8, x1
    w[j + 6] = 0xD61F_0240; // br x18
    w[j + 7] = RET; // 0x21c
    w[j + 8] = RET; // 0x220
    w[j + 9] = RET; // 0x224
    fns.push((fn2, 10 * 4));

    let (mut ro, data) = append_mod0_and_eh_frame(&mut w, &fns);
    // Write 3 signed 32-bit offsets relative to table_addr (0x1200) at ro[0x200..0x20c]
    let targets = [0x21ci32, 0x220i32, 0x224i32];
    for (idx, t) in targets.iter().enumerate() {
        let rel = *t - (table_addr as i32);
        ro[0x200 + idx * 4..0x204 + idx * 4].copy_from_slice(&rel.to_le_bytes());
    }
    let text = words_to_bytes(&w);
    build_uncompressed_nso(&text, &ro, &data, 0x2000, [0x23u8; 32])
}

/// x18 in instruction classes the rewriter's own decoder did not name: AdvSIMD structure loads and stores, a fixed-point conversion, crc32x,
/// smulh / umulh, ldapur / stlur, sysl and an exclusive pair (encodings checked against Capstone 5; synthetic, not from any game).
pub fn fixture_x18_classes() -> Vec<u8> {
    let mut w = vec![NOP; 0x100];
    let f = 0x100u32;
    let body: [u32; 13] = [
        0x4CDF_8E58, // ld2 {v24.2d, v25.2d}, [x18], #32
        0x0C00_8A42, // st2 {v2.2s, v3.2s}, [x18]
        0x4D40_8241, // ld1 {v1.s}[2], [x18]
        0x0D40_CA43, // ld1r {v3.2s}, [x18]
        0x4C00_0A40, // st4 {v0.4s, v1.4s, v2.4s, v3.4s}, [x18]
        0x1E18_CAB2, // fcvtzs w18, s21, #0xe
        0x9AD2_4C20, // crc32x w0, w1, x18
        0x9B50_00F2, // smulh x18, x7, x16
        0x9BD2_69D7, // umulh x23, x14, x18
        0xD954_A25B, // ldapur x27, [x18, #-0xb6]
        0xD914_8242, // stlur x2, [x18, #-0xb8]
        0xD52C_DA72, // sysl x18, #4, c13, c10, #3
        0x886B_C9C6, // ldaxp w6, w18, [x14] (no store-exclusive within 16 instructions: no window)
    ];
    let i = (f / 4) as usize;
    w[i..i + body.len()].copy_from_slice(&body);
    w[i + body.len()] = RET;
    let fns = vec![(f, 4 * (body.len() as u32 + 1))];
    let (ro, data) = append_mod0_and_eh_frame(&mut w, &fns);
    build_uncompressed_nso(&words_to_bytes(&w), &ro, &data, 0x2000, [0x44u8; 32])
}

/// A loop of one instruction on a register (ldr w8, [x0]; cbnz w8, .): no spin wait, since patch_nso.py's scan takes only backward branches.
pub fn fixture_spin_self_loop() -> Vec<u8> {
    let mut w = vec![NOP; 0x100];
    let f = 0x100u32;
    let i = (f / 4) as usize;
    w[i] = 0xB940_0008; // ldr w8, [x0]
    w[i + 1] = 0x3500_0008; // cbnz w8, .
    w[i + 2] = RET;
    let fns = vec![(f, 12)];
    let (ro, data) = append_mod0_and_eh_frame(&mut w, &fns);
    build_uncompressed_nso(&words_to_bytes(&w), &ro, &data, 0x2000, [0x55u8; 32])
}

/// Adds a dynamic table to the `ro` and `data` that `append_mod0_and_eh_frame` made (text of `text_len` bytes): defined symbols
/// `(name, offset, size)`, imports `(name, GOT slot offset in data)` with their R_AARCH64_JUMP_SLOT relocations (DT_JMPREL, RELA), and
/// strings put in ro. Symbol table at ro+0x900, its strings right after it (no DT_HASH: the count is (strtab - symtab) / 24).
pub fn add_dynamic(ro: &mut [u8], text_len: u32, syms: &[(&str, u32, u32)], imports: &[(&str, u32)], ro_strings: &[&[u8]]) {
    let ro_base = text_len; // image offset of ro (MOD0 is its first word)
    let data_base = ro_base + ro.len() as u32;
    let (dyn_at, rela_at, sym_at) = (0x800usize, 0x880usize, 0x900usize);
    let n = 1 + syms.len() + imports.len();
    let str_at = sym_at + n * 24;
    let mut strtab = vec![0u8];
    let mut sym = vec![0u8; 24]; // the null symbol
    let mut push = |name: &str, shndx: u16, value: u64, size: u64, strtab: &mut Vec<u8>| {
        let at = strtab.len() as u32;
        strtab.extend_from_slice(name.as_bytes());
        strtab.push(0);
        sym.extend_from_slice(&at.to_le_bytes());
        sym.push(0x12); // GLOBAL FUNC
        sym.push(0);
        sym.extend_from_slice(&shndx.to_le_bytes());
        sym.extend_from_slice(&value.to_le_bytes());
        sym.extend_from_slice(&size.to_le_bytes());
    };
    for &(name, off, size) in syms {
        push(name, 1, off as u64, size as u64, &mut strtab);
    }
    let mut rela = Vec::new();
    for (k, &(name, slot)) in imports.iter().enumerate() {
        push(name, 0, 0, 0, &mut strtab);
        let index = (1 + syms.len() + k) as u64;
        rela.extend_from_slice(&((data_base + slot) as u64).to_le_bytes());
        rela.extend_from_slice(&((index << 32) | 1026).to_le_bytes());
        rela.extend_from_slice(&0i64.to_le_bytes());
    }
    assert!(ro[dyn_at..].iter().all(|&b| b == 0), "eh_frame reaches the dynamic table");
    assert!(rela.len() <= sym_at - rela_at && str_at + strtab.len() <= 0xC00);
    let mut tags: Vec<(i64, u64)> = vec![(5, (ro_base as usize + str_at) as u64), (6, (ro_base as usize + sym_at) as u64), (10, strtab.len() as u64), (11, 24)];
    if !imports.is_empty() {
        tags.extend([(23, (ro_base as usize + rela_at) as u64), (2, rela.len() as u64), (20, 7)]);
    }
    tags.push((0, 0));
    assert!(tags.len() * 16 <= rela_at - dyn_at);
    for (k, (t, v)) in tags.iter().enumerate() {
        ro[dyn_at + 16 * k..dyn_at + 16 * k + 8].copy_from_slice(&t.to_le_bytes());
        ro[dyn_at + 16 * k + 8..dyn_at + 16 * k + 16].copy_from_slice(&v.to_le_bytes());
    }
    ro[4..8].copy_from_slice(&(dyn_at as i32).to_le_bytes()); // MOD0's dynamic offset, relative to MOD0
    ro[rela_at..rela_at + rela.len()].copy_from_slice(&rela);
    ro[sym_at..sym_at + sym.len()].copy_from_slice(&sym);
    ro[str_at..str_at + strtab.len()].copy_from_slice(&strtab);
    let mut at = 0xC00;
    for s in ro_strings {
        ro[at..at + s.len()].copy_from_slice(s);
        at += s.len() + 1;
    }
}

/// The SDK's address region and allocator functions, named by their symbols (patch_nso.py region_gates and stdalloc_gates): observation gates
/// 22 and 24 on VammManager::AllocateAddressRegion's and FreeAddressRegion's entries, 23 | x8 << 8 on the one store through the out pointer, and
/// 25 on both StandardAllocator::Initialize overloads. Hand-written bodies with the shape the gates look for; synthetic, not from any game.
pub fn fixture_sdk_symbol_gates() -> Vec<u8> {
    let mut w = vec![NOP; 0x100];
    let put = |w: &mut Vec<u32>, at: u32, body: &[u32]| w[(at / 4) as usize..(at / 4) as usize + body.len()].copy_from_slice(body);
    let ask: [u32; 7] = [
        0xA9BE_7BFD, // stp x29, x30, [sp, #-0x20]!
        0xAA01_03F3, // mov x19, x1
        0xAA02_03E0, // mov x0, x2
        0xD282_0008, // mov x8, #0x1000
        0xF900_0268, // str x8, [x19]
        0xA8C2_7BFD, // ldp x29, x30, [sp], #0x20
        RET,
    ];
    let free: [u32; 2] = [0xD280_0000, RET]; // mov x0, #0
    let init: [u32; 2] = [0xAA02_03E0, RET]; // mov x0, x2
    let init_b: [u32; 2] = [0xD280_0003, RET]; // mov x3, #0
    put(&mut w, 0x100, &ask);
    put(&mut w, 0x140, &free);
    put(&mut w, 0x180, &init);
    put(&mut w, 0x1C0, &init_b);
    let fns = vec![(0x100, 28), (0x140, 8), (0x180, 8), (0x1C0, 8)];
    let (mut ro, data) = append_mod0_and_eh_frame(&mut w, &fns);
    let syms = [
        ("_ZN2nn2os6detail11VammManager21AllocateAddressRegionEPmm", 0x100, 28),
        ("_ZN2nn2os6detail11VammManager17FreeAddressRegionEm", 0x140, 8),
        ("_ZN2nn3mem17StandardAllocator10InitializeEPvm", 0x180, 8),
        ("_ZN2nn3mem17StandardAllocator10InitializeEPvmb", 0x1C0, 8),
    ];
    add_dynamic(&mut ro, (w.len() * 4) as u32, &syms, &[], &[]);
    build_uncompressed_nso(&words_to_bytes(&w), &ro, &data, 0x2000, [0x66u8; 32])
}

/// Unreal's engine address region (ue_region.py): the option's name in ro, nninitStartup a b to the engine's function, which sets x0 to the
/// region's base variable (adrp x8 + add x0, x8, #0x100) and stores the size beside it (str xS, [x8, #0x108]) right before its one bl to the PLT
/// stub of nn::os::AllocateAddressRegion. `size_in_x1`: str x1 of the size (gate OBS 26 | 1 << 8); otherwise str x9 of a constant that x1 is set
/// from again after the store (TRIANGLE STRATEGY's form: gate 26 | 9 << 8, and that mov becomes mov x1, x9). Synthetic, not from any game.
pub fn fixture_ue_region(size_in_x1: bool) -> Vec<u8> {
    let mut w = vec![NOP; 0x100];
    let (startup, engine, stub) = (0x100u32, 0x200u32, 0x300u32);
    let (text_len, ro_len) = (0x1000u32, 0x1000u32);
    let data = text_len + ro_len; // image offset of data
    let (base_var, slot) = (data + 0x100, 0x10u32);
    let b = |from: u32, to: u32, link: bool| (if link { 0x9400_0000 } else { 0x1400_0000 }) | (((to as i64 - from as i64) / 4) as u32 & 0x3FF_FFFF);
    w[(startup / 4) as usize] = b(startup, engine, false);
    let mov_size = |rd: u32| 0xD2C0_0200 | rd; // mov xD, #0x1000000000 (64 GB)
    let mut body = vec![
        0xA9BF_7BFD,                                   // stp x29, x30, [sp, #-0x10]!
        enc_adrp(8, (engine + 4) as i64, base_var as i64 & !0xFFF).unwrap(), // adrp x8, the base variable's page
        0x9100_0000 | 0x100 << 10 | 8 << 5,            // add x0, x8, #0x100 (the base variable)
    ];
    let s = if size_in_x1 { 1 } else { 9 };
    body.push(mov_size(s));
    body.push(0xF900_0000 | (0x108 / 8) << 10 | 8 << 5 | s); // str xS, [x8, #0x108] (the size, beside the base)
    if !size_in_x1 {
        body.push(mov_size(1)); // x1 set again from the same constant
    }
    let call = engine + 4 * body.len() as u32;
    body.push(b(call, stub, true)); // bl the PLT stub
    body.extend([0xA8C1_7BFD, RET]); // ldp x29, x30, [sp], #0x10
    w[(engine / 4) as usize..(engine / 4) as usize + body.len()].copy_from_slice(&body);
    let lo = slot & 0xFFF; // the GOT slot's low bits; its page is data's
    let stub_words = [
        enc_adrp(16, stub as i64, (data + slot) as i64 & !0xFFF).unwrap(), // adrp x16, the slot's page
        0xF940_0211 | (lo / 8) << 10,                                       // ldr x17, [x16, #lo]
        0x9100_0210 | lo << 10,                                             // add x16, x16, #lo
        0xD61F_0220,                                                        // br x17
    ];
    w[(stub / 4) as usize..(stub / 4) as usize + 4].copy_from_slice(&stub_words);
    let fns = vec![(startup, 4), (engine, 4 * body.len() as u32), (stub, 16)];
    let (mut ro, data_seg) = append_mod0_and_eh_frame(&mut w, &fns);
    assert_eq!((w.len() * 4) as u32, text_len);
    assert_eq!(ro.len() as u32, ro_len);
    add_dynamic(&mut ro, text_len, &[("nninitStartup", startup, 4)], &[("_ZN2nn2os21AllocateAddressRegionEPmm", slot)], &[b"-SwitchVirtualAddressSpaceSize="]);
    build_uncompressed_nso(&words_to_bytes(&w), &ro, &data_seg, 0x2000, [if size_in_x1 { 0x77 } else { 0x78 }; 32])
}

/// Fixture 3: 4 MB synthetic benchmark NSO with thousands of `x18`, `svc`, `tpidr*`, `ldxr`/`stxr`, and spin-wait sites.
pub fn fixture_benchmark_4mb() -> Vec<u8> {
    let total_words = 1024 * 1024; // 4 MiB text
    let mut w = vec![NOP; total_words];
    let mut fns = Vec::new();
    let stride = 64usize; // 256 bytes per synthetic function
    let mut fn_off = 0x100usize;
    while fn_off + stride * 4 <= total_words * 4 - 0x1000 {
        let i = fn_off / 4;
        w[i] = 0xD53B_D060; // mrs x0, tpidrro_el0
        w[i + 1] = 0xAA00_03F2; // mov x18, x0
        w[i + 2] = 0xF940_0641; // ldr x1, [x18, #8]
        w[i + 3] = 0x9100_0652; // add x18, x18, #1
        w[i + 4] = 0xD400_0021; // svc #1
        w[i + 5] = 0x885F_7C08; // ldxr w8, [x0]
        w[i + 6] = 0x35FF_FFE8; // cbnz w8, -4
        w[i + 7] = 0x8809_7C0A; // stxr w9, w10, [x0]
        w[i + 8] = 0x35FF_FFA9; // cbnz w9, -12
        w[i + 9] = 0xB940_0008; // ldr w8, [x0]
        w[i + 10] = 0x7100_011F; // cmp w8, #0
        w[i + 11] = 0x54FF_FFC0; // b.eq -8
        w[i + 12] = RET;
        fns.push((fn_off as u32, 13 * 4));
        fn_off += stride * 4;
    }

    let (ro, data) = append_mod0_and_eh_frame(&mut w, &fns);
    let text = words_to_bytes(&w);
    build_uncompressed_nso(&text, &ro, &data, 0x4000, [0x33u8; 32])
}

/// What `patch_nso.py` says about a module, as two more outputs to compare: `<name>.log`, its lines about what it found (without its
/// progress, its lists of spin waits and jump tables, and sead's rate, which only the Python looks for), and `<name>.stats`.
pub fn python_notes(name: &str, stdout: &[u8]) -> [(String, Vec<u8>); 2] {
    let text = String::from_utf8_lossy(stdout);
    let about = [format!("{name}: "), "[RED] ".to_string(), "function patch ".to_string()];
    let log: Vec<&str> = text.lines().filter(|l| about.iter().any(|a| l.starts_with(a)) && !l.contains(": sead rate site found")).collect();
    let stats = text.lines().find_map(|l| l.strip_prefix(&format!("{name} {{"))?.split_once('}')).map_or("", |(s, _)| s);
    let mut stats: Vec<String> = stats.split(", ").map(|s| s.replace('\'', "")).collect();
    stats.sort();
    [(format!("{name}.log"), log.join("\n").into_bytes()), (format!("{name}.stats"), stats.join("\n").into_bytes())]
}

/// The same two of the Rust rewriter.
pub fn rust_notes(name: &str, out: &RewriteOutput) -> [(String, Vec<u8>); 2] {
    let mut stats: Vec<String> = out.stats.iter().map(|(k, n)| format!("{k}: {n}")).collect();
    stats.sort();
    [(format!("{name}.log"), out.log.join("\n").into_bytes()), (format!("{name}.stats"), stats.join("\n").into_bytes())]
}

/// Runs legacy `packer/patch_nso.py` on `nso_bytes` and returns `(outputs_map, elapsed)`.
pub fn run_python_patch_nso(
    repo_root: &Path,
    work_dir: &Path,
    name: &str,
    nso_bytes: &[u8],
    target: RewriteTarget,
) -> (BTreeMap<String, Vec<u8>>, Duration) {
    let nso_path = work_dir.join(format!("{name}.nso"));
    let out_dir = work_dir.join("py_out");
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::write(&nso_path, nso_bytes).unwrap();

    let python = resolve_python().expect("Python interpreter missing");
    let script = repo_root.join("packer").join("patch_nso.py");
    let t0 = Instant::now();
    let out = Command::new(&python)
        .arg(&script)
        .arg(&nso_path)
        .arg(&out_dir)
        .arg(name)
        .arg("--target")
        .arg(target.as_str())
        .env("PYTHONUTF8", "1")
        .env("DM_GAME", "")
        .env("DM_REWRITE_J", std::env::var("DM_REWRITE_J").unwrap_or_else(|_| "1".into())) // the output is the same with any number
        .env("DM_REWRITE_NATIVE", "0")
        .output()
        .expect("failed to execute python patch_nso.py");
    let elapsed = t0.elapsed();

    assert!(
        out.status.success(),
        "patch_nso.py failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let mut map = BTreeMap::new();
    for ext in ["patched.bin", "fixups.tsv", "gates.tsv", "sites.tsv", "cuts.tsv", "obs.tsv", "changed.tsv", "orig.bin"] {
        let fname = format!("{name}.{ext}");
        let bytes = std::fs::read(out_dir.join(&fname)).unwrap_or_else(|e| panic!("missing {fname}: {e}"));
        map.insert(fname, bytes);
    }
    map.extend(python_notes(name, &out.stdout));
    (map, elapsed)
}

/// Runs `crates/rewriter` on `nso_bytes` and returns `(outputs_map, elapsed)`.
pub fn run_rust_rewriter(
    name: &str,
    nso_bytes: &[u8],
    target: RewriteTarget,
) -> (BTreeMap<String, Vec<u8>>, Duration, RewriteOutput) {
    let t0 = Instant::now();
    let module = load_module(nso_bytes, name).expect("load_module");
    let opts = RewriteOptions { module_name: name, target, ..Default::default() };
    let res = rewrite_module(&module, &opts).expect("rewrite_module");
    let elapsed = t0.elapsed();

    let mut map = BTreeMap::new();
    map.insert(format!("{name}.patched.bin"), res.patched_bin.clone());
    map.insert(format!("{name}.fixups.tsv"), res.fixups_tsv.as_bytes().to_vec());
    map.insert(format!("{name}.gates.tsv"), res.gates_tsv.as_bytes().to_vec());
    map.insert(format!("{name}.sites.tsv"), res.sites_tsv.as_bytes().to_vec());
    map.insert(format!("{name}.cuts.tsv"), res.cuts_tsv.as_bytes().to_vec());
    map.insert(format!("{name}.obs.tsv"), res.obs_tsv.as_bytes().to_vec());
    map.insert(format!("{name}.changed.tsv"), res.changed_tsv.as_bytes().to_vec());
    map.insert(format!("{name}.orig.bin"), res.orig_bin.clone());
    map.extend(rust_notes(name, &res));
    (map, elapsed, res)
}

pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn enc_adr(rd: u32, pc: i64, target: i64) -> u32 {
    let imm = target - pc;
    let u = imm as u32;
    0x1000_0000 | ((u & 3) << 29) | (((u >> 2) & 0x7FFFF) << 5) | (rd & 31)
}

fn put_words(buf: &mut [u32], byte_off: u32, ws: &[u32]) {
    let idx = (byte_off / 4) as usize;
    buf[idx..idx + ws.len()].copy_from_slice(ws);
}

/// Adds dynamic tags (`DT_SYMTAB`, `DT_STRTAB`, optional `DT_JMPREL`, `DT_RELA`, `DT_RELR`) into `ro` starting at `0x800`.
pub fn add_dynamic_ex(
    ro: &mut [u8],
    text_len: u32,
    syms: &[(&str, u32, u32)],
    imports: &[(&str, u32)],
    rela_entries: &[(u64, u64, i64)],
    relr_entries: &[u64],
) {
    let ro_base = text_len;
    let data_base = ro_base + ro.len() as u32;
    let (dyn_at, jmprel_at) = (0x800usize, 0x8C0usize);
    let n = 1 + syms.len() + imports.len();
    let mut strtab = vec![0u8];
    let mut sym = vec![0u8; 24];
    let mut push = |name: &str, shndx: u16, value: u64, size: u64, strtab: &mut Vec<u8>| {
        let at = strtab.len() as u32;
        strtab.extend_from_slice(name.as_bytes());
        strtab.push(0);
        sym.extend_from_slice(&at.to_le_bytes());
        sym.push(0x12);
        sym.push(0);
        sym.extend_from_slice(&shndx.to_le_bytes());
        sym.extend_from_slice(&value.to_le_bytes());
        sym.extend_from_slice(&size.to_le_bytes());
    };
    for &(name, off, size) in syms {
        push(name, 1, off as u64, size as u64, &mut strtab);
    }
    let mut jmprel = Vec::new();
    for (k, &(name, slot)) in imports.iter().enumerate() {
        push(name, 0, 0, 0, &mut strtab);
        let index = (1 + syms.len() + k) as u64;
        jmprel.extend_from_slice(&((data_base + slot) as u64).to_le_bytes());
        jmprel.extend_from_slice(&((index << 32) | 1026).to_le_bytes());
        jmprel.extend_from_slice(&0i64.to_le_bytes());
    }
    let mut rela = Vec::new();
    for &(off, info, add) in rela_entries {
        rela.extend_from_slice(&off.to_le_bytes());
        rela.extend_from_slice(&info.to_le_bytes());
        rela.extend_from_slice(&add.to_le_bytes());
    }
    let mut relr = Vec::new();
    for &entry in relr_entries {
        relr.extend_from_slice(&entry.to_le_bytes());
    }

    let align8 = |v: usize| (v + 7) & !7;
    let rela_at = align8(jmprel_at + jmprel.len());
    let relr_at = align8(rela_at + rela.len());
    let sym_at = align8(relr_at + relr.len());
    let str_at = align8(sym_at + sym.len());

    assert!(ro[dyn_at..].iter().all(|&b| b == 0), "eh_frame overlaps dynamic table");
    assert_eq!(sym.len(), n * 24);
    assert!(str_at + strtab.len() <= 0xD00);

    let mut tags: Vec<(i64, u64)> = vec![
        (5, (ro_base as usize + str_at) as u64),
        (6, (ro_base as usize + sym_at) as u64),
        (10, strtab.len() as u64),
        (11, 24),
    ];
    if !imports.is_empty() {
        tags.extend([
            (23, (ro_base as usize + jmprel_at) as u64),
            (2, jmprel.len() as u64),
            (20, 7),
        ]);
    }
    if !rela.is_empty() {
        tags.extend([
            (7, (ro_base as usize + rela_at) as u64),
            (8, rela.len() as u64),
            (9, 24),
        ]);
    }
    if !relr.is_empty() {
        tags.extend([(36, (ro_base as usize + relr_at) as u64), (35, relr.len() as u64)]);
    }
    tags.push((0, 0));
    assert!(tags.len() * 16 <= jmprel_at - dyn_at);
    for (k, (t, v)) in tags.iter().enumerate() {
        ro[dyn_at + 16 * k..dyn_at + 16 * k + 8].copy_from_slice(&t.to_le_bytes());
        ro[dyn_at + 16 * k + 8..dyn_at + 16 * k + 16].copy_from_slice(&v.to_le_bytes());
    }
    ro[4..8].copy_from_slice(&(dyn_at as i32).to_le_bytes());
    ro[jmprel_at..jmprel_at + jmprel.len()].copy_from_slice(&jmprel);
    ro[rela_at..rela_at + rela.len()].copy_from_slice(&rela);
    ro[relr_at..relr_at + relr.len()].copy_from_slice(&relr);
    ro[sym_at..sym_at + sym.len()].copy_from_slice(&sym);
    ro[str_at..str_at + strtab.len()].copy_from_slice(&strtab);
}

/// Synthetic NSO covering `ue_cvar` (UE 4.18 ctor, UE 4.2x register, UE 5 base ctor, UE 5.8.1 x2 ctor, UTF-16 & UTF-32).
pub fn fixture_ue_cvar() -> Vec<u8> {
    let mut w = vec![NOP; 0x400]; // 0x1000 text
    let text_len = 0x1000u32;
    let ro_base = text_len;
    let data_base = ro_base + 0x1000;
    let ctor = 0x800u32;
    put_words(&mut w, ctor, &[RET]);

    let (n_fps, n_sync, n_pool, n_proj) = (ro_base + 0x400, ro_base + 0x440, ro_base + 0x480, ro_base + 0x4E0);
    let (obj1, obj2, obj3, obj4) = (data_base + 0x100, data_base + 0x200, data_base + 0x300, data_base + 0x400);

    // fn1 at 0x100: register_form (t.MaxFPS)
    let fn1 = [
        enc_ldrx(8, 0, 0),
        enc_adrp(1, 0x104, n_fps as i64).unwrap(),
        enc_addi(1, 1, n_fps & 0xFFF, 0),
        enc_blr(8),
        enc_adrp(19, 0x110, obj1 as i64).unwrap(),
        enc_addi(19, 19, obj1 & 0xFFF, 0),
        enc_ldrx(8, 0, 0),
        enc_blr(8),
        enc_strx(0, 19, 2),
        RET,
    ];
    put_words(&mut w, 0x100, &fn1);

    // fn2 at 0x200: ctor_form (rhi.SyncInterval)
    let fn2 = [
        enc_adrp(19, 0x200, obj2 as i64).unwrap(),
        enc_addi(19, 19, obj2 & 0xFFF, 0),
        enc_adrp(1, 0x208, n_sync as i64).unwrap(),
        enc_addi(1, 1, n_sync & 0xFFF, 0),
        0xAA13_03E0, // mov x0, x19
        enc_bl(0x214, ctor as i64).unwrap(),
        RET,
    ];
    put_words(&mut w, 0x200, &fn2);

    // fn3 at 0x300: register_form + base_ctor + UTF-32 (r.Streaming.PoolSize)
    let fn3 = [
        enc_ldrx(8, 0, 0),
        enc_adrp(1, 0x304, n_pool as i64).unwrap(),
        enc_addi(1, 1, n_pool & 0xFFF, 0),
        enc_blr(8),
        enc_adrp(19, 0x310, obj3 as i64).unwrap(),
        enc_addi(19, 19, obj3 & 0xFFF, 0),
        0xAA00_03E1, // mov x1, x0
        0xAA13_03E0, // mov x0, x19
        enc_bl(0x320, ctor as i64).unwrap(),
        enc_ldrx(8, 0, 0),
        enc_blr(8),
        enc_strx(0, 19, 2),
        RET,
    ];
    put_words(&mut w, 0x300, &fn3);

    // fn4 at 0x400: ctor_x2_form (Project.FrameRateLimit)
    let fn4 = [
        enc_adrp(19, 0x400, (obj4 - 0x150) as i64).unwrap(),
        enc_addi(19, 19, (obj4 - 0x150) & 0xFFF, 0),
        enc_adrp(2, 0x408, n_proj as i64).unwrap(),
        enc_addi(2, 2, n_proj & 0xFFF, 0),
        enc_addi(0, 19, 0x150, 0),
        0x2A1F_03E1, // mov w1, wzr
        enc_bl(0x418, ctor as i64).unwrap(),
        RET,
    ];
    put_words(&mut w, 0x400, &fn4);

    let fns = vec![
        (0x100, fn1.len() as u32 * 4),
        (0x200, fn2.len() as u32 * 4),
        (0x300, fn3.len() as u32 * 4),
        (0x400, fn4.len() as u32 * 4),
        (ctor, 4),
    ];
    let (mut ro, data) = append_mod0_and_eh_frame(&mut w, &fns);
    let write_u16 = |ro: &mut [u8], off: usize, s: &str| {
        let mut p = off;
        for u in s.encode_utf16().chain(std::iter::once(0)) {
            ro[p..p + 2].copy_from_slice(&u.to_le_bytes());
            p += 2;
        }
    };
    let write_u32 = |ro: &mut [u8], off: usize, s: &str| {
        let mut p = off;
        for u in s.chars().map(|c| c as u32).chain(std::iter::once(0)) {
            ro[p..p + 4].copy_from_slice(&u.to_le_bytes());
            p += 4;
        }
    };
    write_u16(&mut ro, 0x400, "t.MaxFPS");
    write_u16(&mut ro, 0x440, "rhi.SyncInterval");
    write_u32(&mut ro, 0x480, "r.Streaming.PoolSize");
    write_u16(&mut ro, 0x4E0, "Project.FrameRateLimit");
    build_uncompressed_nso(&words_to_bytes(&w), &ro, &data, 0x2000, [0x81u8; 32])
}

/// Synthetic NSO covering `ue_malloc` (`FMallocBinned3` + relocated RTTI + `OBS_UE_MALLOC` + `tls_pair` + `self_stores`).
pub fn fixture_ue_malloc() -> Vec<u8> {
    let mut w = vec![NOP; 0x400]; // 0x1000 text
    let text_len = 0x1000u32;
    let ro_base = text_len;
    let data_base = ro_base + 0x1000;

    let (getter, dtor0, dtor1, stub, ctor) = (0x100u32, 0x140u32, 0x180u32, 0x1C0u32, 0x200u32);
    let (tls_alloc, tls_free, tls_plt, caller) = (0x300u32, 0x340u32, 0x380u32, 0x400u32);

    let (name_off, rtti_name_off) = (ro_base + 0xD20, ro_base + 0xD40);
    let (tls_slot_rel, vt_off, rtti_off, gm_off, got_self_off, obj_off) = (
        0x10u32,
        data_base + 0x110,
        data_base + 0x400,
        data_base + 0x508,
        data_base + 0x510,
        data_base + 0x600,
    );

    put_words(
        &mut w,
        getter,
        &[enc_adrp(0, getter as i64, name_off as i64).unwrap(), enc_addi(0, 0, name_off & 0xFFF, 0), RET],
    );
    for d in [dtor0, dtor1] {
        put_words(
            &mut w,
            d,
            &[
                enc_adrp(8, d as i64, vt_off as i64).unwrap(),
                enc_addi(8, 8, vt_off & 0xFFF, 0),
                enc_strx(8, 0, 0),
                RET,
            ],
        );
    }
    put_words(&mut w, stub, &[RET]);
    put_words(
        &mut w,
        ctor,
        &[
            0xAA00_03F3, // mov x19, x0
            enc_adrp(8, (ctor + 4) as i64, vt_off as i64).unwrap(),
            enc_addi(8, 8, vt_off & 0xFFF, 0),
            enc_strx(8, 0, 0),
            enc_adrp(8, (ctor + 16) as i64, gm_off as i64).unwrap(),
            enc_strx(19, 8, (gm_off & 0xFFF) / 8),
            enc_adrp(8, (ctor + 24) as i64, gm_off as i64).unwrap(),
            enc_addi(8, 8, gm_off & 0xFFF, 0),
            enc_adrp(9, (ctor + 32) as i64, got_self_off as i64).unwrap(),
            enc_ldrx(9, 9, (got_self_off & 0xFFF) / 8),
            enc_strx(8, 9, 0),
            RET,
        ],
    );
    for cb in [tls_alloc, tls_free] {
        put_words(
            &mut w,
            cb,
            &[
                enc_adrp(0, cb as i64, obj_off as i64).unwrap(),
                enc_addi(0, 0, obj_off & 0xFFF, 0),
                enc_b((cb + 8) as i64, stub as i64).unwrap(),
            ],
        );
    }
    let tls_slot_abs = data_base + tls_slot_rel;
    put_words(
        &mut w,
        tls_plt,
        &[
            enc_adrp(16, tls_plt as i64, tls_slot_abs as i64).unwrap(),
            0xF940_0211 | ((tls_slot_abs & 0xFFF) / 8) << 10,
            enc_addi(16, 16, tls_slot_abs & 0xFFF, 0),
            enc_br(17),
        ],
    );
    put_words(
        &mut w,
        caller,
        &[
            enc_adrp(0, caller as i64, obj_off as i64).unwrap(),
            enc_addi(0, 0, obj_off & 0xFFF, 0),
            enc_bl((caller + 8) as i64, ctor as i64).unwrap(),
            enc_adr(0, (caller + 12) as i64, tls_alloc as i64),
            enc_adr(1, (caller + 16) as i64, tls_free as i64),
            enc_b((caller + 20) as i64, tls_plt as i64).unwrap(),
            RET,
        ],
    );

    let fns = vec![
        (getter, 12),
        (dtor0, 16),
        (dtor1, 16),
        (stub, 4),
        (ctor, 48),
        (tls_alloc, 12),
        (tls_free, 12),
        (tls_plt, 16),
        (caller, 28),
    ];
    let (mut ro, data) = append_mod0_and_eh_frame(&mut w, &fns);

    // Slot 19 layout: [dtor0, dtor1] + [stub]*17 + [getter] + [stub]*3 (23 slots total)
    let mut slots = vec![dtor0, dtor1];
    slots.extend(std::iter::repeat_n(stub, 17));
    slots.push(getter);
    slots.extend(std::iter::repeat_n(stub, 3));
    let mut rela = Vec::new();
    for (k, &v) in slots.iter().enumerate() {
        rela.push(((vt_off + 8 * k as u32) as u64, 1027u64, v as i64));
    }
    rela.push(((vt_off - 8) as u64, 1027u64, rtti_off as i64));
    rela.push(((rtti_off + 8) as u64, 1027u64, rtti_name_off as i64));

    add_dynamic_ex(
        &mut ro,
        text_len,
        &[],
        &[("_ZN2nn2os32SetMemoryAllocatorForThreadLocalEPFPvmmEPFvS1_mE", tls_slot_rel)],
        &rela,
        &[],
    );
    let mut p = (name_off - ro_base) as usize;
    for u in "Binned3".encode_utf16().chain(std::iter::once(0)) {
        ro[p..p + 2].copy_from_slice(&u.to_le_bytes());
        p += 2;
    }
    let rn = b"14FMallocBinned3\0";
    let rnp = (rtti_name_off - ro_base) as usize;
    ro[rnp..rnp + rn.len()].copy_from_slice(rn);

    build_uncompressed_nso(&words_to_bytes(&w), &ro, &data, 0x2000, [0x82u8; 32])
}

/// Synthetic NSO covering `fps_target` (8 readers via direct global and GOT slot + stores of 60 and 30).
pub fn fixture_fps_target() -> Vec<u8> {
    let mut w = vec![NOP; 0x400];
    let text_len = 0x1000u32;
    let ro_base = text_len;
    let data_base = ro_base + 0x1000;
    let (got, global, field) = (data_base + 0x108, data_base + 0x5D8, 0x1DCu32);

    let movz = |d: u32, v: u32| -> u32 {
        let hw = if v > 0xFFFF { 1 } else { 0 };
        let imm = if v > 0xFFFF { v >> 16 } else { v } & 0xFFFF;
        0x5280_0000 | (hw << 21) | (imm << 5) | d
    };
    let fmov_s_w = |d: u32, n: u32| 0x1E27_0000 | (n << 5) | d;
    let scvtf = |d: u32, n: u32| 0x5E21_D800 | (n << 5) | d;
    let fdiv = |d: u32, n: u32, m: u32| 0x1E20_1800 | (m << 16) | (n << 5) | d;
    let ldr_s = |t: u32, n: u32, off: u32| 0xBD40_0000 | ((off / 4) << 10) | (n << 5) | t;
    let str_w = |t: u32, n: u32, off: u32| 0xB900_0000 | ((off / 4) << 10) | (n << 5) | t;

    let mut fns = Vec::new();
    let mut at = 0x100u32;
    for k in 0..8usize {
        let use_got = k % 2 == 1;
        let conv_to = if k == 2 { 3 } else { 0 };
        let mut body = if use_got {
            vec![
                enc_adrp(8, at as i64, got as i64).unwrap(),
                enc_ldrx(8, 8, (got & 0xFFF) / 8),
                enc_ldrx(8, 8, 0),
            ]
        } else {
            vec![
                enc_adrp(8, at as i64, global as i64).unwrap(),
                enc_addi(8, 8, global & 0xFFF, 0),
                enc_ldrx(8, 8, 0),
            ]
        };
        body.extend([
            ldr_s(0, 8, field),
            movz(9, 0x4270_0000),
            fmov_s_w(1, 9),
            scvtf(conv_to, 0),
            fdiv(2, 1, conv_to),
            RET,
        ]);
        put_words(&mut w, at, &body);
        fns.push((at, body.len() as u32 * 4));
        at += 0x40;
    }
    for val in [60u32, 30u32] {
        let body = [
            movz(9, val),
            enc_adrp(8, (at + 4) as i64, global as i64).unwrap(),
            enc_addi(8, 8, global & 0xFFF, 0),
            enc_ldrx(8, 8, 0),
            str_w(9, 8, field),
            RET,
        ];
        put_words(&mut w, at, &body);
        fns.push((at, body.len() as u32 * 4));
        at += 0x40;
    }

    let (mut ro, data) = append_mod0_and_eh_frame(&mut w, &fns);
    add_dynamic_ex(&mut ro, text_len, &[], &[], &[(got as u64, 1027, global as i64)], &[]);
    build_uncompressed_nso(&words_to_bytes(&w), &ro, &data, 0x2000, [0x83u8; 32])
}

/// Synthetic NSO covering `loader_census` (`DT_RELA` RELATIVE/ABS64/GLOB_DAT, `DT_RELR` address+bitmap, proc loader + external loads).
pub fn fixture_loader_census() -> Vec<u8> {
    let mut w = vec![NOP; 0x400];
    let text_len = 0x1000u32;
    let ro_base = text_len;
    let data_base = ro_base + 0x1000;
    let (s_gl1, s_gl2, s_nvn) = (ro_base + 0xD00, ro_base + 0xD20, ro_base + 0xD40);
    let (got_gl1, global_gl1, slot_gl2, slot_nvn) = (data_base + 0x100, data_base + 0x110, data_base + 0x200, data_base + 0x208);

    let get_proc = 0x800u32;
    put_words(&mut w, get_proc, &[RET]);

    let loader_fn = [
        // slot via GOT: adrp+add x0 -> bl -> adrp+ldr -> str x0, [got_val]
        enc_adrp(0, 0x100, s_gl1 as i64).unwrap(),
        enc_addi(0, 0, s_gl1 & 0xFFF, 0),
        enc_bl(0x108, get_proc as i64).unwrap(),
        enc_adrp(8, 0x10C, got_gl1 as i64).unwrap(),
        enc_ldrx(8, 8, (got_gl1 & 0xFFF) / 8),
        enc_strx(0, 8, 0),
        // direct store into global: adrp+add x0 -> bl -> adrp -> str x0, [page, #off]
        enc_adrp(0, 0x118, s_gl2 as i64).unwrap(),
        enc_addi(0, 0, s_gl2 & 0xFFF, 0),
        enc_bl(0x120, get_proc as i64).unwrap(),
        enc_adrp(9, 0x124, slot_gl2 as i64).unwrap(),
        enc_strx(0, 9, (slot_gl2 & 0xFFF) / 8),
        // via hoisted page reg x19: adrp x19 -> ... -> adrp+add x0 -> bl -> str x0, [x19, #off]
        enc_adrp(19, 0x12C, slot_nvn as i64).unwrap(),
        enc_adrp(0, 0x130, s_nvn as i64).unwrap(),
        enc_addi(0, 0, s_nvn & 0xFFF, 0),
        enc_bl(0x138, get_proc as i64).unwrap(),
        enc_strx(0, 19, (slot_nvn & 0xFFF) / 8),
        RET,
    ];
    put_words(&mut w, 0x100, &loader_fn);

    let user_fn = [
        // load gl1 through relocated GOT slot
        enc_adrp(8, 0x200, got_gl1 as i64).unwrap(),
        enc_ldrx(8, 8, (got_gl1 & 0xFFF) / 8),
        enc_ldrx(8, 8, 0),
        // load gl2 directly
        enc_adrp(9, 0x20C, slot_gl2 as i64).unwrap(),
        enc_ldrx(9, 9, (slot_gl2 & 0xFFF) / 8),
        // load nvn via csel
        enc_adrp(10, 0x214, slot_nvn as i64).unwrap(),
        enc_addi(10, 10, slot_nvn & 0xFFF, 0),
        0xAA0A_03EB, // mov x11, x10
        0x9A8B_014C, // csel x12, x10, x11, eq
        enc_ldrx(12, 12, 0),
        RET,
    ];
    put_words(&mut w, 0x200, &user_fn);

    let fns = vec![(0x100, loader_fn.len() as u32 * 4), (0x200, user_fn.len() as u32 * 4), (get_proc, 4)];
    let (mut ro, mut data) = append_mod0_and_eh_frame(&mut w, &fns);

    // Put in-place values at data+0x300 (RELR address) and data+0x310 (RELR bitmap bit 1 -> +0x10 from base+8? Wait: base = data+0x300, base+8, bit 0 is base+8+0*8=data+0x308! Let's check!)
    // In loader_census.py: e = data+0x300 (bit0=0) -> out[0x300] = val, where = 0x308. Next e = 0b101 (bit 1 -> b=0: where+0 = 0x308; bit 2 -> b=1: where+8 = 0x310).
    let relr_base = data_base + 0x300;
    data[0x300..0x308].copy_from_slice(&0x1111_2222u64.to_le_bytes());
    data[0x308..0x310].copy_from_slice(&0x3333_4444u64.to_le_bytes());
    data[0x310..0x318].copy_from_slice(&0x5555_6666u64.to_le_bytes());

    let syms = [("exported_sym", 0x200u32, 4u32)];
    let rela = [
        (got_gl1 as u64, 1027u64, global_gl1 as i64),     // R_AARCH64_RELATIVE
        ((data_base + 0x400) as u64, (1u64 << 32) | 257, 4), // R_AARCH64_ABS64 on exported_sym + 4
        ((data_base + 0x408) as u64, (1u64 << 32) | 1025, 0), // R_AARCH64_GLOB_DAT on exported_sym
    ];
    let relr = [relr_base as u64, 0b110u64]; // bit 1 -> b=0 (0x308), bit 2 -> b=1 (0x310)
    add_dynamic_ex(&mut ro, text_len, &syms, &[], &rela, &relr);

    ro[0xD00..0xD0F].copy_from_slice(b"glCreateShader\0");
    ro[0xD20..0xD2D].copy_from_slice(b"glUseProgram\0");
    ro[0xD40..0xD58].copy_from_slice(b"nvnDeviceGetProcAddress\0");
    build_uncompressed_nso(&words_to_bytes(&w), &ro, &data, 0x2000, [0x84u8; 32])
}
