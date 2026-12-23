// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// precise_pos: every floating-point arithmetic result gets NoContraction, once, a guest's Fma too; what is no
// arithmetic and what was marked stay as they are.

use rt_pso::precise_pos;

fn ins(op: u32, a: &[u32]) -> Vec<u32> {
    let mut v = vec![((a.len() as u32 + 1) << 16) | op];
    v.extend_from_slice(a);
    v
}

const SUM: u32 = 20;
const PRODUCT: u32 = 21;
const FUSED: u32 = 22;
const LARGER: u32 = 23;
const WHOLE: u32 = 24;

/// A vertex module: `gl_Position` %3, a product, its sum, an Fma, an FMax and an integer add. `marked` has NoContraction.
fn module(position: bool, marked: &[u32]) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 60, 0];
    w.extend(ins(17, &[1]));
    w.extend(ins(
        11,
        &[4, 0x4c53_4c47, 0x6474_732e, 0x3035_342e, 0], // "GLSL.std.450"
    ));
    w.extend(ins(14, &[0, 1]));
    if position {
        w.extend(ins(71, &[3, 11, 0]));
    }
    for &id in marked {
        w.extend(ins(71, &[id, 42]));
    }
    w.extend(ins(19, &[5]));
    w.extend(ins(33, &[6, 5]));
    w.extend(ins(22, &[7, 32]));
    w.extend(ins(21, &[8, 32, 0]));
    w.extend(ins(43, &[7, 10, 0x4000_0000]));
    w.extend(ins(43, &[8, 11, 2]));
    w.extend(ins(54, &[5, 2, 0, 6]));
    w.extend(ins(248, &[14]));
    w.extend(ins(133, &[7, PRODUCT, 10, 10]));
    w.extend(ins(129, &[7, SUM, PRODUCT, 10]));
    w.extend(ins(12, &[7, FUSED, 4, 50, SUM, 10, 10]));
    w.extend(ins(12, &[7, LARGER, 4, 40, FUSED, 10]));
    w.extend(ins(128, &[8, WHOLE, 11, 11]));
    w.extend(ins(253, &[]));
    w.extend(ins(56, &[]));
    w
}

/// The ids with NoContraction, in the module's order.
fn marked(w: &[u32]) -> Vec<u32> {
    let (mut i, mut ids) = (5, Vec::new());
    while i < w.len() {
        if w[i] == 3 << 16 | 71 && w[i + 2] == 42 {
            ids.push(w[i + 1]);
        }
        i += (w[i] >> 16) as usize;
    }
    ids
}

#[test]
fn arithmetic_is_marked_and_nothing_else_changes() {
    let m = module(true, &[]);
    let (o, n) = precise_pos(&m).expect("rewritten");
    assert_eq!((n, marked(&o)), (3, vec![PRODUCT, SUM, FUSED]));
    // the decorations come first among the module's own, and the rest is word for word the same
    let at = m
        .windows(4)
        .position(|x| x == ins(71, &[3, 11, 0]))
        .unwrap();
    assert_eq!(o[..at], m[..at]);
    assert_eq!(o[at + 9..], m[at..]);
    assert_eq!(precise_pos(&o), None, "marked once");
}

#[test]
fn a_marked_result_is_not_marked_again() {
    let (o, n) = precise_pos(&module(true, &[SUM])).expect("rewritten");
    assert_eq!((n, marked(&o)), (2, vec![PRODUCT, FUSED, SUM]));
}

#[test]
fn modules_without_a_decoration_and_broken_words_stay() {
    assert_eq!(precise_pos(&module(false, &[])), None);
    assert_eq!(precise_pos(&[]), None);
    assert_eq!(precise_pos(&[1, 2, 3, 4, 5, 6]), None);
    let mut m = module(true, &[]);
    let last = m.len() - 1;
    m[last] = 9 << 16 | 56; // past the end
    assert_eq!(precise_pos(&m), None);
    m[last] = 56; // no length
    assert_eq!(precise_pos(&m), None);
}
