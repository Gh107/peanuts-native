// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Tests for subgroup_single.

use rt_pso::subgroup_single::subgroup_single;

mod modules;
use modules::*;

fn ins(op: u32, args: &[u32]) -> Vec<u32> {
    let mut v = vec![((args.len() as u32 + 1) << 16) | op];
    v.extend_from_slice(args);
    v
}

fn count_op(w: &[u32], op: u32) -> usize {
    let mut i = 5;
    let mut n = 0;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if len == 0 || i + len > w.len() {
            break;
        }
        n += usize::from((w[i] & 0xffff) == op);
        i += len;
    }
    n
}

fn insert_before_return(src: &[u32], extra: &[u32]) -> Vec<u32> {
    let mut i = 5;
    while i < src.len() {
        let len = (src[i] >> 16) as usize;
        if (src[i] & 0xffff) == 253 {
            let mut out = src[..i].to_vec();
            out.extend_from_slice(extra);
            out.extend_from_slice(&src[i..]);
            return out;
        }
        i += len;
    }
    panic!("no OpReturn found");
}

#[test]
fn strips_caps_and_dead_builtin_var() {
    let (out, chg) = subgroup_single(&GS_SG_STRIP).expect("rewritten");
    assert!(chg);
    let mut caps = 0;
    let mut eq_vars = 0;
    let mut i = 5;
    while i < out.len() {
        let op = out[i] & 0xffff;
        let len = (out[i] >> 16) as usize;
        if op == 17 && len >= 2 && (61..=68).contains(&out[i + 1]) {
            caps += 1;
        }
        if op == 59 && len >= 4 && out[i + 2] == 3 {
            eq_vars += 1;
        }
        i += len;
    }
    assert_eq!(caps, 0);
    assert_eq!(eq_vars, 0);
    assert!(out[3] > GS_SG_STRIP[3]);
}

/// `strips_caps_and_dead_builtin_var`'s module names its built-in only in loads: `extra` is put before its return.
fn stripped(extra: impl Fn(u32) -> Vec<u32>) -> bool {
    let w = &GS_SG_STRIP;
    let mut i = 5;
    let builtin = loop {
        let len = (w[i] >> 16) as usize;
        // OpDecorate <id> BuiltIn SubgroupEqMask..SubgroupLtMask, or its size and invocation
        if w[i] & 0xffff == 71 && w[i + 2] == 11 && matches!(w[i + 3], 36 | 41 | 4416..=4420) {
            break w[i + 1];
        }
        i += len;
    };
    let (out, _) = subgroup_single(&insert_before_return(w, &extra(builtin))).expect("rewritten");
    let caps = |id: u32| (61..=68).contains(&id);
    let mut i = 5;
    while i < out.len() {
        if out[i] & 0xffff == 17 && caps(out[i + 1]) {
            return false;
        }
        i += (out[i] >> 16) as usize;
    }
    true
}

#[test]
fn a_literal_that_equals_the_builtin_is_no_use_of_it() {
    // OpCompositeExtract <type 1> <result 2> <composite 1>, index: the variable's number
    assert!(stripped(|id| ins(81, &[1, 2, 1, id])));
    // OpExtInst <type> <result> <set> with an instruction of that number
    assert!(stripped(|id| ins(12, &[1, 2, 1, id, 1])));
}

#[test]
fn a_builtin_that_stays_keeps_its_capabilities() {
    // OpCopyObject <type> <result> <the variable>
    assert!(!stripped(|id| ins(83, &[1, 2, id])));
}

#[test]
fn keeps_caps_when_subgroup_id_present() {
    let (out, chg) = subgroup_single(&CS_SG_KEEP).expect("rewritten");
    assert!(chg);
    let mut caps = 0;
    let mut i = 5;
    while i < out.len() {
        let op = out[i] & 0xffff;
        let len = (out[i] >> 16) as usize;
        if op == 17 && len >= 2 && (61..=68).contains(&out[i + 1]) {
            caps += 1;
        }
        i += len;
    }
    assert_eq!(caps, 2);
}

#[test]
fn rejects_chain_result_past_bound_and_bad_inputs() {
    let chain = ins(65, &[18, 0x0010_0000, 3, 15]);
    let m = insert_before_return(&GS_SG_STRIP, &chain);
    assert!(subgroup_single(&m).is_err());

    assert_eq!(subgroup_single(&[0; 3]).unwrap_err(), "not SPIR-V");

    let mut bad_len = GS_SG_STRIP.to_vec();
    bad_len[5] = 17; // len == 0
    assert!(
        subgroup_single(&bad_len)
            .unwrap_err()
            .starts_with("bad instruction at word ")
    );

    // Module with no subgroup ops or built-ins: no-op.
    let mut plain = vec![0x0723_0203, 0x0001_0300, 0, 10, 0];
    plain.extend(ins(19, &[1]));
    plain.extend(ins(33, &[2, 1]));
    plain.extend(ins(54, &[1, 3, 0, 2]));
    plain.extend(ins(248, &[4]));
    plain.extend(ins(253, &[]));
    plain.extend(ins(56, &[]));
    let (out, chg) = subgroup_single(&plain).expect("no-op");
    assert!(out.is_empty());
    assert!(!chg);
}

#[test]
fn reductions_and_inclusive_scans_copy_the_only_lane() {
    let mut m = vec![0x0723_0203, 0x0001_0300, 0, 12, 0];
    for op in [
        ins(17, &[1]),
        ins(17, &[61]),
        ins(17, &[63]), // GroupNonUniformArithmetic
        ins(14, &[0, 1]),
        ins(15, &[5, 8, 0x6e69_616d, 0]),
        ins(16, &[8, 17, 32, 1, 1]),
        ins(19, &[1]),
        ins(33, &[2, 1]),
        ins(21, &[4, 32, 0]),
        ins(43, &[4, 6, 3]),
        ins(43, &[4, 7, 99]),
        ins(54, &[1, 8, 0, 2]),
        ins(248, &[9]),
        ins(349, &[4, 10, 6, 0, 7]),  // IAdd Reduce
        ins(359, &[4, 11, 6, 1, 10]), // BitwiseAnd InclusiveScan
        ins(253, &[]),
        ins(56, &[]),
    ] {
        m.extend(op);
    }
    validate(&m, "vulkan1.1");
    let (out, changed) = subgroup_single(&m).unwrap();
    assert!(changed);
    validate(&out, "vulkan1.1");
    assert_eq!(count_op(&out, 17), 1);
    assert!(out.windows(4).any(|w| w == [(4 << 16) | 83, 4, 10, 7]));
    assert!(out.windows(4).any(|w| w == [(4 << 16) | 83, 4, 11, 10]));

    let at = m.iter().position(|&op| op == (6 << 16) | 359).unwrap();
    m[at + 4] = 2; // ExclusiveScan
    let (mixed, _) = subgroup_single(&m).unwrap();
    validate(&mixed, "vulkan1.1");
    assert_eq!(count_op(&mixed, 17), 3);
    assert_eq!(count_op(&mixed, 359), 1);
    assert_eq!(count_op(&mixed, 349), 0);
}

#[test]
fn float_reduction_with_signed_scope_needs_no_unsigned_type() {
    let mut m = vec![0x0723_0203, 0x0001_0300, 0, 11, 0];
    for op in [
        ins(17, &[1]),
        ins(17, &[61]),
        ins(17, &[63]),
        ins(14, &[0, 1]),
        ins(15, &[5, 8, 0x6e69_616d, 0]),
        ins(16, &[8, 17, 32, 1, 1]),
        ins(19, &[1]),
        ins(33, &[2, 1]),
        ins(21, &[4, 32, 1]), // i32
        ins(22, &[5, 32]),    // f32
        ins(43, &[4, 6, 3]),  // Subgroup
        ins(43, &[5, 7, 1.0f32.to_bits()]),
        ins(54, &[1, 8, 0, 2]),
        ins(248, &[9]),
        ins(350, &[5, 10, 6, 0, 7]), // FAdd Reduce
        ins(253, &[]),
        ins(56, &[]),
    ] {
        m.extend(op);
    }
    validate(&m, "vulkan1.1");
    let (out, changed) = subgroup_single(&m).unwrap();
    assert!(changed);
    validate(&out, "vulkan1.1");
    assert_eq!(out[3], m[3]);
    assert_eq!(count_op(&out, 17), 1);
    assert!(out.windows(4).any(|w| w == [(4 << 16) | 83, 5, 10, 7]));
}

#[test]
fn rewrites_ballot() {
    let mut m = vec![0x0723_0203, 0x0001_0300, 0, 16, 0];
    m.extend(ins(19, &[1])); // void
    m.extend(ins(33, &[2, 1])); // fn()
    m.extend(ins(20, &[3])); // bool
    m.extend(ins(21, &[4, 32, 0])); // u32
    m.extend(ins(23, &[5, 4, 4])); // uvec4
    m.extend(ins(43, &[4, 6, 3])); // const u32 3
    m.extend(ins(41, &[3, 7])); // true
    m.extend(ins(54, &[1, 8, 0, 2]));
    m.extend(ins(248, &[9]));
    m.extend(ins(333, &[3, 10, 6])); // elect
    m.extend(ins(339, &[5, 11, 6, 7])); // ballot
    m.extend(ins(334, &[3, 12, 6, 10])); // all
    m.extend(ins(253, &[]));
    m.extend(ins(56, &[]));

    let (out, chg) = subgroup_single(&m).expect("rewritten");
    assert!(chg);
    assert_eq!(count_op(&out, 169), 1, "one OpSelect for ballot");
    assert_eq!(count_op(&out, 80), 1, "one OpCompositeConstruct for ballot");
    assert_eq!(count_op(&out, 83), 2, "elect and all become OpCopyObject");
}

#[test]
fn inverse_ballot_counts_and_searches_only_see_lane_zero() {
    let mut m = vec![0x0723_0203, 0x0001_0300, 0, 17, 0];
    for op in [
        ins(17, &[1]),
        ins(17, &[61]),
        ins(17, &[64]), // Shader, GroupNonUniform, Ballot
        ins(14, &[0, 1]),
        ins(15, &[5, 8, 0x6e69_616d, 0]), // GLCompute main
        ins(16, &[8, 17, 32, 1, 1]),
        ins(19, &[1]),
        ins(33, &[2, 1]),
        ins(20, &[3]),
        ins(21, &[4, 32, 0]),
        ins(23, &[5, 4, 4]),
        ins(43, &[4, 6, 3]),
        ins(41, &[3, 7]),
        ins(54, &[1, 8, 0, 2]),
        ins(248, &[9]),
        ins(339, &[5, 10, 6, 7]),     // ballot
        ins(340, &[3, 11, 6, 10]),    // inverse
        ins(342, &[4, 12, 6, 0, 10]), // reduce
        ins(342, &[4, 13, 6, 1, 10]), // inclusive
        ins(342, &[4, 14, 6, 2, 10]), // exclusive
        ins(343, &[4, 15, 6, 10]),    // first set lane
        ins(344, &[4, 16, 6, 10]),    // last set lane
        ins(253, &[]),
        ins(56, &[]),
    ] {
        m.extend(op);
    }
    validate(&m, "vulkan1.1");
    let (out, changed) = subgroup_single(&m).unwrap();
    assert!(changed);
    validate(&out, "vulkan1.1");
    assert_eq!(count_op(&out, 17), 1, "only Shader remains");
    assert_eq!(count_op(&out, 199), 3, "mask the low bit");
    assert_eq!(count_op(&out, 171), 1, "inverse tests the bit");
    let exclusive = out
        .windows(4)
        .find(|w| w[..3] == [(4 << 16) | 83, 4, 14])
        .unwrap();
    assert!(
        out.windows(4)
            .any(|w| w == [(4 << 16) | 43, 4, exclusive[3], 0]),
        "exclusive scan is zero"
    );

    for (op, id) in [(343, 15), (344, 16)] {
        assert_eq!(count_op(&out, op), 0);
        assert!(
            out.windows(4)
                .any(|w| w == [(4 << 16) | 83, 4, id, exclusive[3]])
        );
        let mut bad = m.clone();
        let find = bad.iter().position(|&word| word == (5 << 16) | op).unwrap();
        bad[find + 1] = 3; // bool result
        assert!(subgroup_single(&bad).is_err());
    }

    let count = m.iter().position(|&op| op == (6 << 16) | 342).unwrap();
    m[count + 4] = 3;
    assert!(
        subgroup_single(&m).is_err(),
        "an unsupported operation must be refused"
    );
}
