// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// pool_fb on the two pixel shaders of modules/mod.rs
// and on small built modules: the code per pool read, the early-test mode, the phis of split blocks, the refusal texts
// and malformed words.

use rt_pso::{PN_PSO_PFB_EARLY, PN_PSO_PFB_VTX_STORES, PoolFbArgs, PoolFbOut, pool_fb};

mod modules;
use modules::*;

fn args(set: u32, flags: u32) -> PoolFbArgs {
    PoolFbArgs {
        set,
        tex_binding: 0,
        fb_set: 2,
        fb_binding: 0,
        flags,
        alpha_spec: 1,
    }
}

fn run(w: &[u32], flags: u32) -> Result<Option<PoolFbOut>, String> {
    pool_fb(w, &args(1, flags))
}

fn rewritten(w: &[u32], flags: u32) -> PoolFbOut {
    run(w, flags).expect("not refused").expect("rewritten")
}

fn ins(op: u32, a: &[u32]) -> Vec<u32> {
    let mut v = vec![((a.len() as u32 + 1) << 16) | op];
    v.extend_from_slice(a);
    v
}

/// The start of each instruction, as the C test's `count_op` walks them (it stops at a zero length).
fn starts(w: &[u32]) -> Vec<usize> {
    let mut v = Vec::new();
    let mut i = 5;
    while i < w.len() && w[i] >> 16 != 0 {
        v.push(i);
        i += (w[i] >> 16) as usize;
    }
    v
}

fn count_op(w: &[u32], op: u32) -> usize {
    starts(w).iter().filter(|&&i| w[i] & 0xffff == op).count()
}

/// The instructions tile the module exactly.
fn tiles(w: &[u32]) -> bool {
    starts(w)
        .last()
        .is_some_and(|&i| i + (w[i] >> 16) as usize == w.len())
}

fn has(w: &[u32], x: &[u32]) -> bool {
    w.windows(x.len()).any(|y| y == x)
}

/// A pixel module (SPIR-V `ver`, bound 40) with the pool at set 1 binding 0 (%10, a runtime array of images). Block
/// %15 reads it with `first` (a chain `%16 = OpAccessChain %11 %10 %12` by default) and branches to %22, whose phi
/// takes %12 from %15; the loop header %18 reads the pool at the phi's value. `ep2`: a second entry point of that
/// execution model.
fn module(ver: u32, first: Option<Vec<u32>>, ep2: Option<u32>) -> Vec<u32> {
    let mut w = vec![0x0723_0203, ver, 0, 40, 0];
    w.extend(ins(17, &[1]));
    w.extend(ins(14, &[0, 1]));
    w.extend(ins(15, &[4, 4, 0x6e69_616d, 0]));
    if let Some(m) = ep2 {
        w.extend(ins(15, &[m, 4, 0]));
    }
    w.extend(ins(16, &[4, 7]));
    w.extend(ins(71, &[10, 34, 1]));
    w.extend(ins(71, &[10, 33, 0]));
    w.extend(ins(19, &[2]));
    w.extend(ins(33, &[3, 2]));
    w.extend(ins(21, &[5, 32, 0]));
    w.extend(ins(22, &[6, 32]));
    w.extend(ins(25, &[7, 6, 1, 0, 0, 0, 1, 0]));
    w.extend(ins(29, &[8, 7]));
    w.extend(ins(32, &[9, 0, 8]));
    w.extend(ins(59, &[9, 10, 0]));
    w.extend(ins(32, &[11, 0, 7]));
    w.extend(ins(43, &[5, 12, 3]));
    w.extend(ins(20, &[13]));
    w.extend(ins(41, &[13, 14]));
    w.extend(ins(54, &[2, 4, 0, 3]));
    w.extend(ins(248, &[15]));
    w.extend(first.unwrap_or_else(|| ins(65, &[11, 16, 10, 12])));
    w.extend(ins(61, &[7, 17, 16]));
    w.extend(ins(249, &[22]));
    w.extend(ins(248, &[22]));
    w.extend(ins(245, &[5, 23, 12, 15]));
    w.extend(ins(249, &[18]));
    w.extend(ins(248, &[18]));
    w.extend(ins(65, &[11, 21, 10, 23]));
    w.extend(ins(246, &[20, 19, 0]));
    w.extend(ins(250, &[14, 19, 20]));
    w.extend(ins(248, &[19]));
    w.extend(ins(249, &[18]));
    w.extend(ins(248, &[20]));
    w.extend(ins(253, &[]));
    w.extend(ins(56, &[]));
    w
}

#[test]
fn pool_reads_get_a_bit_and_early_tests() {
    let pn = &SPV_PFB_FRAG;
    let x = rewritten(pn, PN_PSO_PFB_EARLY);
    // glslang loads t again for each read, so the same-index test in a block does not apply
    assert_eq!(x.sites, 3);
    assert_eq!(x.early, 1, "no discard, export or store");
    assert_eq!(count_op(&x.words, 241), 3, "an atomic OR per site");
    assert_eq!(
        count_op(&x.words, 247),
        count_op(pn, 247) + 3,
        "under a selection"
    );
    assert_eq!(
        count_op(&x.words, 16),
        count_op(pn, 16) + 1,
        "EarlyFragmentTests added"
    );
    let w = &x.words;
    let set2 = starts(w)
        .iter()
        .filter(|&&i| w[i] == (4 << 16) | 71 && w[i + 2] == 34 && w[i + 3] == 2)
        .count();
    assert_eq!(set2, 1, "the bitmap decorated DescriptorSet 2");
    assert!(tiles(w));
    assert!(w[3] > pn[3]);

    let late = rewritten(pn, 0);
    assert_eq!(late.early, 0);
    assert_eq!(
        count_op(&late.words, 16),
        count_op(pn, 16),
        "no mode without the flag"
    );
    assert_eq!(late.sites, 3);

    let d = rewritten(&SPV_PFB_DISCARD, PN_PSO_PFB_EARLY);
    assert_eq!(
        (d.sites, d.early),
        (1, 0),
        "a discard of its own keeps late tests"
    );
    assert!(tiles(&d.words));

    assert_eq!(
        pool_fb(pn, &args(5, PN_PSO_PFB_EARLY)),
        Ok(None),
        "no pool read"
    );
}

#[test]
fn the_alpha_tests_discard_gives_kind_two() {
    let mut w = SPV_PFB_DISCARD.to_vec();
    let at = starts(&w)
        .into_iter()
        .find(|&i| w[i] & 0xffff == 71)
        .unwrap();
    let dec = ins(71, &[0x3f, 1, 1]); // SpecId 1 on an otherwise unused id
    w.splice(at..at, dec);
    let d = rewritten(&w, PN_PSO_PFB_EARLY);
    assert_eq!((d.sites, d.early), (1, 2));
}

#[test]
fn vertex_stages_need_the_device_feature() {
    let mut w = SPV_PFB_FRAG.to_vec();
    let ep = starts(&w)
        .into_iter()
        .find(|&i| w[i] & 0xffff == 15)
        .unwrap();
    w[ep + 1] = 0;
    assert_eq!(
        run(&w, PN_PSO_PFB_EARLY).unwrap_err(),
        "a vertex-pipeline stage on a device without vertexPipelineStoresAndAtomics"
    );
    let v = rewritten(&w, PN_PSO_PFB_VTX_STORES | PN_PSO_PFB_EARLY);
    assert_eq!((v.sites, v.early), (3, 0));
}

#[test]
fn split_blocks_loop_headers_and_new_ids() {
    let m = module(0x10300, None, None);
    let x = rewritten(&m, PN_PSO_PFB_EARLY);
    let w = &x.words;
    assert_eq!((x.sites, x.early), (2, 1));
    assert!(tiles(w));
    // new ids from 40: the StorageBuffer uint pointer, the buffer's types and variable (44), the constants, then
    // 50-60 for the tested site in %15 (its merge block 59) and 61-66 for the header's
    assert_eq!(w[3], 67);
    assert!(has(w, &[(4 << 16) | 32, 40, 12, 5]));
    assert!(has(w, &[(3 << 16) | 71, 42, 2]), "Block");
    assert!(has(w, &[(4 << 16) | 71, 44, 34, 2]));
    assert!(has(w, &[(4 << 16) | 71, 44, 33, 0]));
    assert!(has(
        w,
        &[(5 << 16) | 15, 4, 4, 0x6e69_616d, 0, (3 << 16) | 16, 4, 9]
    ));
    assert_eq!(count_op(w, 241), 2);
    assert_eq!(count_op(w, 247), 1, "no test in the loop header");
    assert!(has(
        w,
        &[(3 << 16) | 247, 59, 0, (4 << 16) | 250, 57, 58, 59]
    ));
    assert!(
        has(w, &[(5 << 16) | 245, 5, 23, 12, 59]),
        "the phi names the split block's last piece"
    );
    assert!(has(
        w,
        &[
            (7 << 16) | 241,
            5,
            66,
            65,
            46,
            45,
            64,
            (5 << 16) | 65,
            11,
            21,
            10,
            23
        ]
    ));

    // SPIR-V 1.4: the buffer joins the entry point's interface
    let x = rewritten(&module(0x10400, None, None), PN_PSO_PFB_EARLY);
    assert!(has(
        &x.words,
        &[
            (6 << 16) | 15,
            4,
            4,
            0x6e69_616d,
            0,
            44,
            (3 << 16) | 16,
            4,
            9
        ]
    ));
    // before 1.3: a Uniform BufferBlock
    let x = rewritten(&module(0x10000, None, None), 0);
    assert!(has(&x.words, &[(4 << 16) | 32, 40, 2, 5]));
    assert!(has(&x.words, &[(3 << 16) | 71, 42, 3]));
    assert_eq!(count_op(&x.words, 16), 1);
}

#[test]
fn refuses_with_the_c_texts() {
    assert_eq!(run(&[1, 2, 3], 0).unwrap_err(), "not SPIR-V");
    assert_eq!(
        run(&[0x0723_0203, 0x10300, 0, 9], 0).unwrap_err(),
        "not SPIR-V"
    );
    let two = Some(ins(65, &[11, 16, 10, 12, 12]));
    assert_eq!(
        run(&module(0x10300, two, None), 0).unwrap_err(),
        "a texture pool access chain with 2 indices"
    );
    let boolean = Some(ins(65, &[11, 16, 10, 14]));
    assert_eq!(
        run(&module(0x10300, boolean, None), 0).unwrap_err(),
        "a texture pool index that is not a 32-bit integer"
    );
    let whole = Some(ins(61, &[8, 16, 10]));
    assert_eq!(
        run(&module(0x10300, whole, None), 0).unwrap_err(),
        "the texture pool used by opcode 61, not a one-index access chain"
    );
    assert_eq!(
        run(&module(0x10300, None, Some(0)), 0).unwrap_err(),
        "entry points of two execution models"
    );
    assert!(run(&module(0x10300, None, Some(4)), 0).is_ok());
}

#[test]
fn malformed_words_are_refused_not_panicked_on() {
    let m = SPV_PFB_FRAG.to_vec();
    let mut bad = m.clone();
    bad[5] &= 0xffff;
    assert_eq!(run(&bad, 0).unwrap_err(), "bad instruction at word 5");
    bad[5] |= 0xffff << 16;
    assert_eq!(run(&bad, 0).unwrap_err(), "bad instruction at word 5");
    let last = *starts(&m).iter().rev().find(|&&i| m[i] >> 16 > 1).unwrap();
    assert_eq!(
        run(&m[..last + 1], 0).unwrap_err(),
        format!("bad instruction at word {last}")
    );
    for base in [m, module(0x10300, None, None), module(0x10400, None, None)] {
        for n in 0..base.len() {
            let _ = run(&base[..n], PN_PSO_PFB_EARLY);
        }
        for k in 1..base.len() {
            for v in [
                0,
                1,
                40,
                0xffff_ffff,
                (1 << 16) | 245,
                (1 << 16) | 248,
                (5 << 16) | 65,
            ] {
                if k == 3 && v > 0x1000 {
                    continue;
                }
                let mut w = base.clone();
                w[k] = v;
                let _ = run(&w, PN_PSO_PFB_EARLY);
                let _ = run(&w, PN_PSO_PFB_VTX_STORES);
            }
        }
    }
}

#[test]
fn pool_fixture_flags_and_truncated_input() {
    for flags in 0..=3 {
        let frag = rewritten(&SPV_PFB_FRAG, flags);
        assert_eq!(
            (frag.sites, frag.early),
            (3, i32::from(flags & PN_PSO_PFB_EARLY != 0))
        );
        let discard = rewritten(&SPV_PFB_DISCARD, flags);
        assert_eq!((discard.sites, discard.early), (1, 0));
    }
    assert!(!matches!(run(&SPV_PFB_FRAG[..325], 2), Ok(Some(_))));
}

#[test]
fn pool_id_in_a_literal_is_not_an_access() {
    // %10 is the pool. A line number or switch case may have the same bits.
    let mut w = module(0x10300, None, None);
    let at = starts(&w).into_iter().find(|&i| w[i] as u16 == 54).unwrap();
    w.splice(
        at..at,
        [
            ins(21, &[31, 64, 0]),
            ins(43, &[31, 34, 1, 0]),
            ins(52, &[31, 32, 128, 34, 34]),
        ]
        .concat(),
    );
    let at = starts(&w)
        .into_iter()
        .find(|&i| w[i] as u16 == 249)
        .unwrap();
    w.splice(
        at..at,
        [ins(8, &[5, 10, 10]), ins(251, &[32, 22, 1, 10, 22])].concat(),
    );
    assert_eq!(rewritten(&w, 0).sites, 2);
    let at = starts(&w).into_iter().find(|&i| w[i] as u16 == 61).unwrap();
    w.splice(at..at, ins(61, &[7, 33, 16, 0x12, 8, 10]));
    assert!(run(&w, 0).err().unwrap().contains("opcode 61"));
}

#[test]
fn copied_pool_pointers_report_the_same_indices() {
    let mut first = ins(83, &[9, 24, 10]);
    first.extend(ins(83, &[9, 25, 24]));
    first.extend(ins(66, &[11, 16, 25, 12]));
    let w = module(0x10300, Some(first), None);
    let x = rewritten(&w, PN_PSO_PFB_EARLY);
    assert_eq!((x.sites, x.early), (2, 1));
    assert_eq!(count_op(&x.words, 241), 2);
    assert!(has(&x.words, &ins(66, &[11, 16, 25, 12])));

    let mut whole = ins(83, &[9, 24, 10]);
    whole.extend(ins(61, &[8, 16, 24]));
    let err = run(&module(0x10300, Some(whole), None), 0).unwrap_err();
    assert!(err.contains("opcode 61"));
}
