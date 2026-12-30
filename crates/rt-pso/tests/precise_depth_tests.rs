// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// precise_depth: the arithmetic of a FragDepth store's expression gets NoContraction, through negates, selects and
// phis, once.

use rt_pso::precise_depth;

fn ins(op: u32, a: &[u32]) -> Vec<u32> {
    let mut v = vec![((a.len() as u32 + 1) << 16) | op];
    v.extend_from_slice(a);
    v
}

/// %20 = FDiv, %21 = FNegate %20, %22 = Select(c, %21, %20), %23 = Phi(%22, %21), %24 = FMul(%23, %23), stored to
/// the FragDepth variable %3; `precise` ids carry NoContraction already.
fn module(precise: &[u32], depth: bool) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0000, 0, 30, 0];
    w.extend(ins(17, &[1]));
    w.extend(ins(14, &[0, 1]));
    if depth {
        w.extend(ins(71, &[3, 11, 22]));
    }
    for &p in precise {
        w.extend(ins(71, &[p, 42]));
    }
    w.extend(ins(19, &[5]));
    w.extend(ins(33, &[6, 5]));
    w.extend(ins(22, &[7, 32]));
    w.extend(ins(20, &[8]));
    w.extend(ins(32, &[9, 3, 7]));
    w.extend(ins(59, &[9, 3, 3]));
    w.extend(ins(43, &[7, 10, 0x3f00_0000]));
    w.extend(ins(43, &[7, 11, 0x4000_0000]));
    w.extend(ins(41, &[8, 12]));
    w.extend(ins(54, &[5, 2, 0, 6]));
    w.extend(ins(248, &[13]));
    w.extend(ins(136, &[7, 20, 10, 11]));
    w.extend(ins(127, &[7, 21, 20]));
    w.extend(ins(169, &[7, 22, 12, 21, 20]));
    w.extend(ins(249, &[14]));
    w.extend(ins(248, &[14]));
    w.extend(ins(245, &[7, 23, 22, 13, 21, 14]));
    w.extend(ins(133, &[7, 24, 23, 23]));
    w.extend(ins(62, &[3, 24]));
    w.extend(ins(253, &[]));
    w.extend(ins(56, &[]));
    w
}

fn marked(w: &[u32]) -> Vec<u32> {
    w.windows(3)
        .filter(|x| x[0] == (3 << 16) | 71 && x[2] == 42)
        .map(|x| x[1])
        .collect()
}

#[test]
fn marks_the_arithmetic_through_negate_select_and_phi() {
    let m = module(&[], true);
    let o = precise_depth(&m).expect("rewritten");
    assert_eq!(o.len(), m.len() + 6);
    assert_eq!(
        marked(&o),
        vec![24, 20],
        "the multiply, then the divide it reaches"
    );
    let at = o
        .windows(4)
        .position(|x| x == [(4 << 16) | 71, 3, 11, 22])
        .unwrap();
    assert_eq!(
        o[at - 3..at],
        [(3 << 16) | 71, 20, 42],
        "inserted before the FragDepth decoration"
    );
    assert!(precise_depth(&o).is_none(), "idempotent");
}

#[test]
fn leaves_what_is_marked_or_has_no_depth() {
    assert_eq!(
        precise_depth(&module(&[20], true)).map(|o| marked(&o)),
        Some(vec![24, 20])
    );
    assert!(precise_depth(&module(&[20, 24], true)).is_none());
    assert!(precise_depth(&module(&[], false)).is_none());
    assert!(
        precise_depth(&[0x0723_0203, 0, 0, 0, 0]).is_none(),
        "bound 0"
    );
}

#[test]
fn both_depth_stores_are_precise() {
    let mut w = module(&[], true);
    w.splice(
        w.len() - 2..w.len() - 2,
        [ins(129, &[7, 25, 10, 11]), ins(62, &[3, 25])].concat(),
    );
    let mut ids = marked(&precise_depth(&w).unwrap());
    ids.sort_unstable();
    assert_eq!(ids, [20, 24, 25]);
}

#[test]
fn depth_range_operations_follow_values_and_bounds_only_for_glsl() {
    for op in [37, 40, 43, 79, 80, 81] {
        let mut w = module(&[], true);
        w.splice(
            7..7,
            ins(11, &[26, 0x4c53_4c47, 0x6474_732e, 0x3035_342e, 0]),
        );
        let store = w.len() - 5;
        let mut args = vec![7, 25, 26, op, 24, 27];
        if matches!(op, 43 | 81) {
            args.insert(5, 10);
        }
        w.splice(
            store..store + 3,
            [
                ins(129, &[7, 27, 10, 11]),
                ins(12, &args),
                ins(62, &[3, 25]),
            ]
            .concat(),
        );
        let out = precise_depth(&w).unwrap();
        assert_eq!(marked(&out), [24, 27, 20]);
        assert!(precise_depth(&out).is_none());
        w[9] = 0; // The same opcode from a different instruction set.
        assert!(precise_depth(&w).is_none());
    }
}
