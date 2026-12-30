// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// dual_src on small fragment modules: the one rewrite it makes and the modules it refuses with their reasons.

use rt_pso::dual_src;

mod modules;

const OP_DECORATE: u32 = 71;
const OP_VARIABLE: u32 = 59;

fn ins(op: u32, a: &[u32]) -> Vec<u32> {
    let mut v = vec![((a.len() as u32 + 1) << 16) | op];
    v.extend_from_slice(a);
    v
}

/// A fragment module with Output variables %20 (Location 0) and %21.. (one per entry of `locs`, Location as given,
/// `idx` an Index decoration on the first of them), then one function.
fn module(locs: &[u32], idx: Option<u32>) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 40, 0];
    w.extend(ins(17, &[1]));
    w.extend(ins(14, &[0, 1]));
    w.extend(ins(OP_DECORATE, &[20, 30, 0]));
    for (k, &l) in locs.iter().enumerate() {
        w.extend(ins(OP_DECORATE, &[21 + k as u32, 30, l]));
    }
    if let Some(v) = idx {
        w.extend(ins(OP_DECORATE, &[21, 32, v]));
    }
    w.extend(ins(19, &[2]));
    w.extend(ins(33, &[3, 2]));
    w.extend(ins(22, &[4, 32]));
    w.extend(ins(23, &[5, 4, 4]));
    w.extend(ins(32, &[6, 3, 5]));
    w.extend(ins(OP_VARIABLE, &[6, 20, 3]));
    for k in 0..locs.len() as u32 {
        w.extend(ins(OP_VARIABLE, &[6, 21 + k, 3]));
    }
    w.extend(ins(54, &[2, 1, 0, 3]));
    w.extend(ins(248, &[7]));
    w.extend(ins(253, &[]));
    w.extend(ins(56, &[]));
    w
}

#[test]
fn moves_location_one_to_index_one() {
    let m = module(&[1], None);
    let o = dual_src(&m).expect("rewritten");
    assert_eq!(o.len(), m.len() + 4);
    let at = o
        .windows(4)
        .position(|x| x == [(4 << 16) | OP_DECORATE, 21, 30, 0])
        .expect("Location 0");
    assert_eq!(o[at + 4..at + 8], [(4 << 16) | OP_DECORATE, 21, 32, 1]);
    assert!(
        !o.windows(4)
            .any(|x| x == [(4 << 16) | OP_DECORATE, 21, 30, 1])
    );
}

#[test]
fn refuses_with_the_c_texts() {
    assert_eq!(dual_src(&[1, 2, 3]).unwrap_err(), "not SPIR-V");
    let mut m = module(&[1], None);
    m[3] = 0;
    assert_eq!(dual_src(&m).unwrap_err(), "empty id bound");
    assert_eq!(
        dual_src(&module(&[], None)).unwrap_err(),
        "requires unique Location 1 output (found 0)"
    );
    assert_eq!(
        dual_src(&module(&[1, 1], None)).unwrap_err(),
        "requires unique Location 1 output (found 2)"
    );
    assert_eq!(
        dual_src(&module(&[1], Some(1))).unwrap_err(),
        "already has Index 1 output"
    );
    let mut m = module(&[1], None);
    let i = m
        .windows(4)
        .position(|x| x == [(4 << 16) | OP_DECORATE, 20, 30, 0])
        .unwrap();
    m[i + 3] = 2;
    assert_eq!(dual_src(&m).unwrap_err(), "no Location 0 output");
    let mut m = module(&[1], None);
    m.truncate(m.len() - 1);
    m.push(5 << 16 | 56);
    assert!(
        dual_src(&m)
            .unwrap_err()
            .starts_with("bad instruction at word ")
    );
}

#[test]
fn preserves_an_explicit_primary_index() {
    let mut m = module(&[1], None);
    let mut at = m
        .iter()
        .position(|&op| op == (4 << 16) | OP_DECORATE)
        .unwrap();
    let entry = ins(15, &[4, 1, 0x6e69_616d, 0, 20, 21]); // Fragment main
    let mode = ins(16, &[1, 7]); // OriginUpperLeft
    let size = entry.len() + mode.len();
    m.splice(at..at, entry.into_iter().chain(mode));
    at += size;
    let primary = ins(OP_DECORATE, &[20, 32, 0]);
    m.splice(at..at, primary.clone());
    modules::validate(&m, "vulkan1.1");
    let o = dual_src(&m).unwrap();
    modules::validate(&o, "vulkan1.1");
    assert_eq!(&o[at..at + 4], primary.as_slice());
    assert_eq!(o.len(), m.len() + 4);
    assert!(
        o.windows(4)
            .any(|x| x == [(4 << 16) | OP_DECORATE, 21, 32, 1])
    );

    m[at + 3] = 1;
    assert_eq!(dual_src(&m).unwrap_err(), "already has Index 1 output");
}

#[test]
fn promotes_the_secondary_index_zero_in_place_in_either_order() {
    let mut m = module(&[1], Some(0));
    let at = m
        .iter()
        .position(|&op| op == (4 << 16) | OP_DECORATE)
        .unwrap();
    m.splice(
        at..at,
        [ins(15, &[4, 1, 0x6e69_616d, 0, 20, 21]), ins(16, &[1, 7])].concat(),
    );
    let loc = m
        .windows(4)
        .position(|x| x == [(4 << 16) | OP_DECORATE, 21, 30, 1])
        .unwrap();
    for _ in 0..2 {
        modules::validate(&m, "vulkan1.1");
        let o = dual_src(&m).unwrap();
        modules::validate(&o, "vulkan1.1");
        assert_eq!(o.len(), m.len());
        assert!(
            o.windows(4)
                .any(|x| x == [(4 << 16) | OP_DECORATE, 21, 30, 0])
        );
        assert!(
            o.windows(4)
                .any(|x| x == [(4 << 16) | OP_DECORATE, 21, 32, 1])
        );
        assert!(dual_src(&o).is_err());
        m[loc..loc + 8].rotate_left(4);
    }
}

#[test]
fn moves_a_split_secondary_as_one_source() {
    let mut m = module(&[1, 1], Some(0));
    let at = m
        .iter()
        .position(|&op| op == (4 << 16) | OP_DECORATE)
        .unwrap();
    m.splice(
        at..at,
        [
            ins(15, &[4, 1, 0x6e69_616d, 0, 20, 21, 22]),
            ins(16, &[1, 7]),
            ins(OP_DECORATE, &[22, 31, 2]), // upper two components
        ]
        .concat(),
    );
    let var = m
        .iter()
        .position(|&op| op == (4 << 16) | OP_VARIABLE)
        .unwrap();
    m[var + 5] = 9;
    m[var + 9] = 9;
    m.splice(
        var..var,
        [ins(23, &[8, 4, 2]), ins(32, &[9, 3, 8])].concat(),
    );
    modules::validate(&m, "vulkan1.1");
    let out = dual_src(&m).unwrap();
    modules::validate(&out, "vulkan1.1");
    assert_eq!(out.len(), m.len() + 4, "only one Index is new");
    for id in [21, 22] {
        assert!(
            out.windows(4)
                .any(|x| x == [4 << 16 | OP_DECORATE, id, 30, 0])
        );
        assert!(
            out.windows(4)
                .any(|x| x == [4 << 16 | OP_DECORATE, id, 32, 1])
        );
    }
    assert!(
        out.windows(4)
            .any(|x| x == [4 << 16 | OP_DECORATE, 22, 31, 2])
    );
    assert!(dual_src(&out).is_err());
}
