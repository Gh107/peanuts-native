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

/// The GroupNonUniform capabilities, and the variable and decorations of id 2.
fn kept(w: &[u32]) -> (usize, usize, usize) {
    let (mut n, mut i) = ((0, 0, 0), 5);
    while i < w.len() {
        match (w[i] & 0xffff, *w.get(i + 1).unwrap_or(&0)) {
            (17, 61..=68) => n.0 += 1,
            (59, _) if w[i + 2] == 2 => n.1 += 1,
            (71, 2) => n.2 += 1,
            _ => {}
        }
        i += (w[i] >> 16) as usize;
    }
    n
}

#[test]
fn a_literal_equal_to_a_built_ins_id_is_no_use_of_it() {
    let (out, chg) = subgroup_single(&FS_SG_LITERAL).expect("rewritten");
    assert!(chg);
    assert_eq!(kept(&out), (0, 0, 0));
}

#[test]
fn a_built_in_that_stays_keeps_its_capabilities() {
    let (out, chg) = subgroup_single(&FS_SG_COPY).expect("rewritten");
    assert!(chg);
    assert_eq!(kept(&out), (2, 1, 2));
}
