// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// spec_freeze on small compute modules: what it folds and what it leaves alone.

use rt_pso::spec_freeze;

mod modules;

const OP_DECORATE: u32 = 71;
const OP_SPEC_TRUE: u32 = 48;
const OP_SPEC_FALSE: u32 = 49;
const OP_SPEC: u32 = 50;
const OP_SPEC_OP: u32 = 52;
const OP_TRUE: u32 = 41;
const OP_FALSE: u32 = 42;
const OP_CONST: u32 = 43;

fn ins(op: u32, a: &[u32]) -> Vec<u32> {
    let mut v = vec![((a.len() as u32 + 1) << 16) | op];
    v.extend_from_slice(a);
    v
}

/// A compute module: %10 bool spec constant (SpecId 0, false), %11 uint spec constant (SpecId 3, 7),
/// %12 the lane variable (BuiltIn `builtin`, none when 0), an extra spec constant operation when `spec_op`.
fn module(builtin: u32, spec_op: bool) -> Vec<u32> {
    let (main, void, func, b, u, pin, lane, s0, s1, lbl, s2, x) =
        (1, 2, 3, 4, 5, 6, 12, 10, 11, 13, 14, 15);
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 16, 0];
    w.extend(ins(17, &[1]));
    w.extend(ins(17, &[61]));
    w.extend(ins(14, &[0, 1]));
    w.extend(ins(15, &[5, main, u32::from_le_bytes(*b"main"), 0, lane]));
    w.extend(ins(16, &[main, 17, 32, 1, 1]));
    w.extend(ins(OP_DECORATE, &[s0, 1, 0]));
    w.extend(ins(OP_DECORATE, &[s1, 1, 3]));
    if builtin != 0 {
        w.extend(ins(OP_DECORATE, &[lane, 11, builtin]));
    }
    w.extend(ins(19, &[void]));
    w.extend(ins(33, &[func, void]));
    w.extend(ins(20, &[b]));
    w.extend(ins(21, &[u, 32, 0]));
    w.extend(ins(32, &[pin, 1, u]));
    w.extend(ins(59, &[pin, lane, 1]));
    w.extend(ins(OP_SPEC_FALSE, &[b, s0]));
    w.extend(ins(OP_SPEC, &[u, s1, 7]));
    if spec_op {
        w.extend(ins(OP_SPEC_OP, &[u, s2, 128, s1, s1]));
    }
    w.extend(ins(54, &[void, main, 0, func]));
    w.extend(ins(248, &[lbl]));
    if builtin != 0 {
        w.extend(ins(61, &[u, x, lane]));
    }
    w.extend(ins(253, &[]));
    w.extend(ins(56, &[]));
    w
}

/// (opcode, operands) of every instruction after the header.
fn walk(w: &[u32]) -> Vec<(u32, Vec<u32>)> {
    let mut out = Vec::new();
    let mut i = 5;
    while i < w.len() {
        let n = (w[i] >> 16) as usize;
        out.push((w[i] & 0xffff, w[i + 1..i + n].to_vec()));
        i += n;
    }
    out
}

fn constants(w: &[u32]) -> Vec<(u32, Vec<u32>)> {
    walk(w)
        .into_iter()
        .filter(|(op, _)| (OP_TRUE..=OP_SPEC).contains(op) && *op != 44 && *op != 46 && *op != 47)
        .collect()
}

#[test]
fn folds_the_asked_spec_id_and_keeps_the_others_defaults() {
    let o = spec_freeze(&module(41, false), 0, 1).expect("rewritten");
    assert!(
        walk(&o)
            .iter()
            .all(|(op, a)| !(*op == OP_DECORATE && a[1] == 1)),
        "SpecId decorations gone"
    );
    assert_eq!(
        constants(&o),
        vec![(OP_TRUE, vec![4, 10]), (OP_CONST, vec![5, 11, 7])]
    );
    let o = spec_freeze(&module(41, false), 3, 9).expect("rewritten");
    assert_eq!(
        constants(&o),
        vec![(OP_FALSE, vec![4, 10]), (OP_CONST, vec![5, 11, 9])]
    );
    let o = spec_freeze(&module(41, false), 0, 0).expect("rewritten");
    assert_eq!(constants(&o)[0], (OP_FALSE, vec![4, 10]));
}

#[test]
fn the_subgroup_masks_count_as_lane_reads() {
    for bi in 4416..=4420 {
        assert!(
            spec_freeze(&module(bi, false), 0, 1).is_some(),
            "BuiltIn {bi}"
        );
    }
    assert!(
        spec_freeze(&module(36, false), 0, 1).is_none(),
        "SubgroupSize is no lane read"
    );
}

#[test]
fn leaves_alone_what_it_does_not_fold() {
    assert!(
        spec_freeze(&module(0, false), 0, 1).is_none(),
        "no lane built-in"
    );
    assert!(
        spec_freeze(&module(41, true), 0, 1).is_none(),
        "a spec constant operation"
    );
    assert!(
        spec_freeze(&[0x0723_0203, 1, 0], 0, 1).is_none(),
        "not a module"
    );
}

#[test]
fn a_spec_true_not_asked_keeps_true() {
    let mut m = module(41, false);
    let i = m
        .iter()
        .position(|&x| x == ((3 << 16) | OP_SPEC_FALSE))
        .unwrap();
    m[i] = (3 << 16) | OP_SPEC_TRUE;
    let o = spec_freeze(&m, 3, 0).expect("rewritten");
    assert_eq!(constants(&o)[0], (OP_TRUE, vec![4, 10]));
}

#[test]
fn more_than_sixteen_spec_ids_are_left_alone() {
    let base = module(41, false);
    let at = base
        .iter()
        .position(|&x| x == ((4 << 16) | OP_DECORATE))
        .unwrap();
    let mut m = base[..at].to_vec();
    for k in 0..15 {
        m.extend(ins(OP_DECORATE, &[10, 1, 100 + k]));
    }
    m.extend_from_slice(&base[at..]);
    assert!(spec_freeze(&m, 0, 1).is_none(), "17 SpecIds");
}

#[test]
fn pipeline_fold_keeps_nested_composite_constituents() {
    let mut w = module(41, false);
    w[3] = 20;
    let at = w.iter().position(|&x| x == (5 << 16) | 54).unwrap();
    w.splice(
        at..at,
        [
            ins(23, &[16, 5, 2]),
            ins(30, &[17, 16, 4]),
            ins(51, &[16, 18, 11, 11]),
            ins(51, &[17, 19, 18, 10]),
        ]
        .concat(),
    );
    let folded = rt_pso::spec_fold(&w, &[(3, 99)], true).unwrap();
    modules::validate(&w, "vulkan1.1");
    modules::validate(&folded, "vulkan1.1");
    let ops = walk(&folded);
    assert!(ops.contains(&(OP_CONST, vec![5, 11, 99])));
    assert!(ops.contains(&(OP_FALSE, vec![4, 10])));
    assert!(ops.contains(&(44, vec![16, 18, 11, 11])));
    assert!(ops.contains(&(44, vec![17, 19, 18, 10])));
    assert!(!ops.iter().any(|(op, _)| (48..=52).contains(op)));
    assert!(rt_pso::spec_fold(&w, &[(9, 0)], true).is_none());
    assert!(
        spec_freeze(&w, 3, 99).is_none(),
        "lane workaround unchanged"
    );
}

#[test]
fn pipeline_fold_evaluates_dependent_integer_expressions() {
    let mut w = module(41, true); // %14 = %11 + %11
    w[3] = 19;
    let at = w.iter().position(|&x| x == (5 << 16) | 54).unwrap();
    w.splice(
        at..at,
        [
            ins(OP_CONST, &[5, 16, 3]),
            ins(OP_SPEC_OP, &[5, 17, 130, 14, 16]),
            ins(OP_SPEC_OP, &[5, 18, 132, 17, 16]),
        ]
        .concat(),
    );
    modules::validate(&w, "vulkan1.1");
    for (values, expected) in [(&[][..], 33), (&[(3, u32::MAX)][..], u32::MAX - 14)] {
        let folded = rt_pso::spec_fold(&w, values, true).unwrap();
        modules::validate(&folded, "vulkan1.1");
        let ops = walk(&folded);
        assert!(ops.contains(&(OP_CONST, vec![5, 18, expected])));
        assert!(!ops.iter().any(|(op, _)| (48..=52).contains(op)));
    }
    assert!(spec_freeze(&w, 3, 99).is_none());
    let expr = w.iter().position(|&x| x == (6 << 16) | OP_SPEC_OP).unwrap();
    w[expr + 3] = 134; // OpUDiv is unsupported
    assert!(rt_pso::spec_fold(&w, &[(3, 99)], false).is_none());
    w[expr + 3] = 128;
    w[expr + 4] = 16; // forward reference
    assert!(rt_pso::spec_fold(&w, &[], false).is_none());
}
