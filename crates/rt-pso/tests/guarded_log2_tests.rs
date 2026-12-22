// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// guarded_log2: a log2 whose value only an exp2 inside a condition uses gets max(x, 0), once; one that something reads
// whatever the condition says, one the guest clamps already and one no exp2 follows stay as they are.

use rt_pso::guarded_log2;

const X: u32 = 11;
const ZERO: u32 = 12;
const LOG: u32 = 20;
const MUL: u32 = 21;
const EXP: u32 = 22;
const BEFORE: u32 = 14;
const THEN: u32 = 15;
const AFTER: u32 = 16;

fn ins(op: u32, a: &[u32]) -> Vec<u32> {
    let mut v = vec![((a.len() as u32 + 1) << 16) | op];
    v.extend_from_slice(a);
    v
}

fn ext(result: u32, f: u32, args: &[u32]) -> Vec<u32> {
    let mut a = vec![7, result, 4, f];
    a.extend_from_slice(args);
    ins(12, &a)
}

/// `before`; if (c) { `then` } `after`, with float ids 10 (2.0), `X` and, with `zero`, `ZERO` (0.0).
fn module(zero: bool, before: &[Vec<u32>], then: &[Vec<u32>], after: &[Vec<u32>]) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 60, 0];
    w.extend(ins(17, &[1]));
    w.extend(ins(
        11,
        &[4, 0x4c53_4c47, 0x6474_732e, 0x3035_342e, 0], // "GLSL.std.450"
    ));
    w.extend(ins(14, &[0, 1]));
    w.extend(ins(19, &[5]));
    w.extend(ins(33, &[6, 5]));
    w.extend(ins(22, &[7, 32]));
    w.extend(ins(20, &[8]));
    w.extend(ins(32, &[9, 3, 7]));
    w.extend(ins(59, &[9, 3, 3]));
    w.extend(ins(43, &[7, 10, 0x4000_0000]));
    w.extend(ins(43, &[7, X, 0xbf80_0000]));
    if zero {
        w.extend(ins(43, &[7, ZERO, 0]));
    }
    w.extend(ins(41, &[8, 13]));
    w.extend(ins(54, &[5, 2, 0, 6]));
    w.extend(ins(248, &[BEFORE]));
    w.extend(before.concat());
    w.extend(ins(247, &[AFTER, 0]));
    w.extend(ins(250, &[13, THEN, AFTER]));
    w.extend(ins(248, &[THEN]));
    w.extend(then.concat());
    w.extend(ins(249, &[AFTER]));
    w.extend(ins(248, &[AFTER]));
    w.extend(after.concat());
    w.extend(ins(253, &[]));
    w.extend(ins(56, &[]));
    w
}

fn log() -> Vec<u32> {
    ext(LOG, 30, &[X])
}
fn mul() -> Vec<u32> {
    ins(133, &[7, MUL, LOG, 10])
}
fn exp() -> Vec<u32> {
    ext(EXP, 29, &[MUL])
}
fn store(v: u32) -> Vec<u32> {
    ins(62, &[3, v])
}

fn has(w: &[u32], i: &[u32]) -> bool {
    w.windows(i.len()).any(|x| x == i)
}

#[test]
fn clamps_a_log2_only_a_condition_uses() {
    let m = module(true, &[log(), mul()], &[exp(), store(EXP)], &[]);
    let (o, sites) = guarded_log2(&m).expect("rewritten");
    assert_eq!((sites, o.len(), o[3]), (1, m.len() + 7, 61));
    let both = [ext(60, 80, &[X, ZERO]), ext(LOG, 30, &[60])].concat();
    assert!(has(&o, &both));
    assert!(!has(&o, &log()));
}

#[test]
fn adds_the_zero_a_module_lacks_before_its_functions() {
    let m = module(false, &[log(), mul()], &[exp(), store(EXP)], &[]);
    let (o, _) = guarded_log2(&m).expect("rewritten");
    assert_eq!((o.len(), o[3]), (m.len() + 11, 62));
    let zero = [ins(43, &[7, 60, 0]), ins(54, &[5, 2, 0, 6])].concat();
    assert!(has(&o, &zero));
    assert!(has(&o, &ext(61, 80, &[X, 60])));
}

#[test]
fn a_second_pass_changes_nothing() {
    for zero in [true, false] {
        let m = module(zero, &[log(), mul()], &[exp(), store(EXP)], &[]);
        assert_eq!(guarded_log2(&guarded_log2(&m).unwrap().0), None);
    }
}

#[test]
fn the_multiply_may_be_in_the_condition_too() {
    let m = module(true, &[log()], &[mul(), exp(), store(EXP)], &[]);
    // the exp2 reads the multiply, which the log2's own block does not hold: followed only up to the condition
    assert_eq!(guarded_log2(&m), None);
    let m = module(true, &[log()], &[ext(EXP, 29, &[LOG]), store(EXP)], &[]);
    assert_eq!(guarded_log2(&m).map(|r| r.1), Some(1));
}

#[test]
fn keeps_a_log2_the_shader_always_uses() {
    let same_block = module(true, &[log(), mul(), exp(), store(EXP)], &[], &[]);
    let after = module(true, &[log(), mul()], &[], &[exp(), store(EXP)]);
    let also_after = module(true, &[log(), mul()], &[exp(), store(EXP)], &[store(MUL)]);
    let stored = module(true, &[log(), mul(), store(LOG)], &[exp(), store(EXP)], &[]);
    let all_inside = module(true, &[], &[log(), mul(), exp(), store(EXP)], &[]);
    for m in [same_block, after, also_after, stored, all_inside] {
        assert_eq!(guarded_log2(&m), None);
    }
}

#[test]
fn keeps_a_clamped_log2_and_one_without_an_exp2() {
    let clamped = [ext(30, 80, &[X, ZERO]), ext(LOG, 30, &[30]), mul()];
    assert_eq!(
        guarded_log2(&module(true, &clamped, &[exp(), store(EXP)], &[])),
        None
    );
    assert_eq!(
        guarded_log2(&module(true, &[log(), mul()], &[store(MUL)], &[])),
        None
    );
}

#[test]
fn refuses_what_is_no_module() {
    assert_eq!(guarded_log2(&[]), None);
    let good = module(true, &[log(), mul()], &[exp(), store(EXP)], &[]);
    for (at, word) in [(0, 1), (5, 17), (5, (0xffff << 16) | 17), (3, u32::MAX)] {
        let mut m = good.clone();
        m[at] = word;
        assert_eq!(guarded_log2(&m), None, "word {at}");
    }
}

#[test]
fn rejects_non_exp2_use_in_conditional_branch() {
    // if (c) { exp2(mul); } else { min(mul, 1.0); } must keep the original log2.
    let mut m = module(true, &[log(), mul()], &[exp(), store(EXP)], &[]);
    let merge = ins(248, &[AFTER]);
    let pos = m.windows(merge.len()).position(|w| w == merge.as_slice()).unwrap();
    let else_lbl: u32 = 17;
    let one: u32 = 18;
    let min_res: u32 = 23;
    let branch_cond = ins(250, &[13, THEN, AFTER]);
    let bpos = m.windows(branch_cond.len()).position(|w| w == branch_cond.as_slice()).unwrap();
    m[bpos + 3] = else_lbl;
    let const_pos = m.windows(4).position(|w| w == [ (4 << 16) | 43, 7, 10, 0x4000_0000 ]).unwrap();
    m.splice(const_pos..const_pos, ins(43, &[7, one, 0x3f80_0000]));
    let shift = 4;
    let mut else_block = ins(248, &[else_lbl]);
    else_block.extend(ext(min_res, 37, &[MUL, one])); // FMin
    else_block.extend(store(min_res));
    else_block.extend(ins(249, &[AFTER]));
    m.splice((pos + shift)..(pos + shift), else_block);
    assert_eq!(guarded_log2(&m), None);
}
