// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The quad-derivative rewrite, run: a small interpreter executes the rewritten module for the four pixels of a quad in step, so the
//! test sees the value each corner reads and not only the instructions.

use std::collections::HashMap;

use rt_pso::{one_lane, pn_pso_one_lane_alloc, quad_deriv};

fn ins(op: u32, operands: &[u32]) -> Vec<u32> {
    let mut v = vec![((operands.len() as u32 + 1) << 16) | op];
    v.extend_from_slice(operands);
    v
}

const VOID: u32 = 1;
const FN_T: u32 = 2;
const U32: u32 = 3;
const F32: u32 = 4;
const I32: u32 = 5;
const MAIN: u32 = 10;
const LANE: u32 = 11;
const OUT: u32 = 12;
const VALUE: u32 = 13;
const SCOPE: u32 = 14;
const RESULT: u32 = 40;
const SHUFFLE: u32 = 345;
const SHUFFLE_XOR: u32 = 346;

/// A pixel shader: `body` between the label and the return. It reads the lane through `LANE` and its value through `VALUE`.
fn module(consts: &[(u32, u32, u32)], body: &[Vec<u32>]) -> Vec<u32> {
    let mut m = vec![0x0723_0203, 0x0001_0300, 0, 100, 0];
    let mut add = |v: Vec<u32>| m.extend(v);
    add(ins(17, &[1])); // Shader
    add(ins(17, &[65])); // GroupNonUniformShuffle
    add(ins(14, &[0, 1]));
    add(ins(15, &[4, MAIN, 0x6e69_616d, 0, LANE, VALUE, OUT]));
    add(ins(16, &[MAIN, 7]));
    add(ins(71, &[LANE, 11, 41])); // SubgroupLocalInvocationId
    add(ins(71, &[LANE, 14])); // Flat
    add(ins(71, &[VALUE, 30, 0]));
    add(ins(71, &[VALUE, 14]));
    add(ins(71, &[OUT, 30, 0]));
    add(ins(19, &[VOID]));
    add(ins(33, &[FN_T, VOID]));
    add(ins(21, &[U32, 32, 0]));
    add(ins(22, &[F32, 32]));
    add(ins(21, &[I32, 32, 1]));
    add(ins(32, &[20, 1, U32]));
    add(ins(32, &[21, 3, U32]));
    add(ins(59, &[20, LANE, 1]));
    add(ins(59, &[20, VALUE, 1]));
    add(ins(59, &[21, OUT, 3]));
    add(ins(43, &[U32, SCOPE, 3]));
    for &(ty, id, v) in consts {
        add(ins(43, &[ty, id, v]));
    }
    add(ins(54, &[VOID, MAIN, 0, FN_T]));
    add(ins(248, &[30]));
    for i in body {
        add(i.clone());
    }
    add(ins(253, &[]));
    add(ins(56, &[]));
    m
}

/// What each corner's `RESULT` is after the rewrite, for the quad at (`x`, `y`) whose corners read `values`.
fn run(w: &[u32], x: u32, y: u32, values: [u32; 4]) -> [u32; 4] {
    let mut v: HashMap<u32, [u32; 4]> = HashMap::new();
    let mut coord = 0;
    let mut i = 5;
    while i < w.len() {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        let a = &w[i + 1..i + len];
        let get = |id: u32| v[&id];
        let map = |f: &dyn Fn(usize) -> u32| [0, 1, 2, 3].map(f);
        let float = |id: u32, c: usize| f32::from_bits(v[&id][c]);
        let r = match op {
            71 if a[1] == 11 && a[2] == 15 => {
                coord = a[0];
                None
            }
            43 => Some([a[2]; 4]),
            61 if a[2] == VALUE => Some(values),
            // FragCoord is a vec4: its x and y are taken in OpCompositeExtract
            61 => {
                assert_eq!(a[2], coord, "only the value and FragCoord are loaded");
                Some([0; 4])
            }
            81 => Some(map(&|c| {
                let at = if a[3] == 0 {
                    x + (c as u32 & 1)
                } else {
                    y + (c as u32 >> 1)
                };
                (at as f32 + 0.5).to_bits()
            })),
            109 => Some(map(&|c| float(a[2], c) as u32)),
            112 => Some(map(&|c| (v[&a[2]][c] as f32).to_bits())),
            124 => Some(get(a[2])),
            129 => Some(map(&|c| (float(a[2], c) + float(a[3], c)).to_bits())),
            133 => Some(map(&|c| (float(a[2], c) * float(a[3], c)).to_bits())),
            169 => Some(map(&|c| {
                if v[&a[2]][c] != 0 {
                    v[&a[3]][c]
                } else {
                    v[&a[4]][c]
                }
            })),
            170 => Some(map(&|c| u32::from(v[&a[2]][c] == v[&a[3]][c]))),
            171 => Some(map(&|c| u32::from(v[&a[2]][c] != v[&a[3]][c]))),
            194 => Some(map(&|c| v[&a[2]][c] >> v[&a[3]][c])),
            196 => Some(map(&|c| v[&a[2]][c] << v[&a[3]][c])),
            197 => Some(map(&|c| v[&a[2]][c] | v[&a[3]][c])),
            198 => Some(map(&|c| v[&a[2]][c] ^ v[&a[3]][c])),
            199 => Some(map(&|c| v[&a[2]][c] & v[&a[3]][c])),
            210 => Some(map(&|c| {
                (float(a[2], c | 1) - float(a[2], c & 2)).to_bits()
            })),
            211 => Some(map(&|c| {
                (float(a[2], c | 2) - float(a[2], c & 1)).to_bits()
            })),
            62 | 5 | 14..=17 | 19..=23 | 32 | 33 | 54 | 56 | 59 | 71 | 248 | 253 => None,
            _ => panic!("instruction {op} is not one the rewrite should leave or make"),
        };
        if let Some(r) = r {
            v.insert(a[1], r);
        }
        i += len;
    }
    v[&RESULT]
}

fn count(w: &[u32], op: u32) -> usize {
    let (mut n, mut i) = (0, 5);
    while i < w.len() {
        n += usize::from(w[i] & 0xffff == op);
        i += (w[i] >> 16) as usize;
    }
    n
}

/// Values whose halves differ in every corner, among them the largest a half can be.
const VALUES: [u32; 4] = [0xffff_0000, 0x0000_ffff, 0x3f80_0001, 0xdead_beef];

#[test]
fn a_shuffle_reads_the_corner_of_its_index() {
    for lane in 0..4u32 {
        let m = module(
            &[(U32, 50, lane)],
            &[
                ins(61, &[U32, 41, VALUE]),
                ins(SHUFFLE, &[U32, RESULT, SCOPE, 41, 50]),
            ],
        );
        let (out, sites) = quad_deriv(&m).expect("rewritten").expect("has a shuffle");
        assert_eq!((sites, count(&out, SHUFFLE)), (1, 0));
        assert_eq!(
            (count(&out, 210), count(&out, 211)),
            (2, 2),
            "one derivative of each half on each axis"
        );
        assert_eq!(
            run(&out, 1278, 6, VALUES),
            [VALUES[lane as usize]; 4],
            "lane {lane}"
        );
    }
}

#[test]
fn a_shuffle_xor_reads_the_corner_across_its_mask() {
    for mask in 0..4u32 {
        let m = module(
            &[(U32, 50, mask)],
            &[
                ins(61, &[U32, 41, VALUE]),
                ins(SHUFFLE_XOR, &[U32, RESULT, SCOPE, 41, 50]),
            ],
        );
        let (out, _) = quad_deriv(&m).expect("rewritten").expect("has a shuffle");
        assert_eq!(count(&out, SHUFFLE_XOR), 0);
        let want = [0, 1, 2, 3].map(|c: u32| VALUES[(c ^ mask) as usize]);
        assert_eq!(run(&out, 0, 718, VALUES), want, "mask {mask}");
    }
}

#[test]
fn signed_and_float_operands_are_cast_and_keep_their_bits() {
    let m = module(
        &[(I32, 50, 2)],
        &[
            ins(61, &[U32, 41, VALUE]),
            ins(124, &[F32, 42, 41]),
            ins(SHUFFLE, &[F32, RESULT, SCOPE, 42, 50]),
        ],
    );
    let (out, _) = quad_deriv(&m).expect("rewritten").expect("has a shuffle");
    assert_eq!(run(&out, 2, 4, VALUES), [VALUES[2]; 4]);
}

#[test]
fn a_lane_read_is_the_quad_corner() {
    let m = module(&[], &[ins(61, &[U32, RESULT, LANE])]);
    let (out, sites) = quad_deriv(&m).expect("rewritten").expect("reads its lane");
    assert_eq!(sites, 1);
    assert_eq!(run(&out, 640, 358, VALUES), [0, 1, 2, 3]);

    // Then as one lane: nothing of the subgroup is left, where the one-lane rewrite alone reads lane 0.
    let all = one_lane(&m, true);
    let w = all.words.expect("rewritten");
    assert_eq!((all.sites, all.refused.as_str()), (1, ""));
    assert_eq!((count(&w, 210), count(&w, 81)), (0, 2));
    let off = one_lane(&m, false);
    assert_eq!(off.sites, 0);
    assert_eq!(
        off.words,
        Some(rt_pso::subgroup_single(&m).expect("rewritten").0)
    );
}

#[test]
fn a_module_it_does_not_apply_to_is_left_or_refused() {
    let plain = module(&[], &[ins(61, &[U32, RESULT, VALUE])]);
    assert_eq!(quad_deriv(&plain), Ok(None));

    let short = module(&[(U32, 50, 1)], &[ins(SHUFFLE, &[U32, RESULT, SCOPE, 50])]);
    assert!(quad_deriv(&short).is_err());
    let unknown_index = module(&[], &[ins(SHUFFLE, &[U32, RESULT, SCOPE, SCOPE, 99])]);
    assert!(quad_deriv(&unknown_index).is_err());
    assert!(quad_deriv(&[]).is_err());

    // A refusal still gives the one-lane module, with the reason beside it.
    let r = one_lane(&unknown_index, true);
    assert!(r.words.is_some_and(|w| count(&w, SHUFFLE) == 0));
    assert!(
        r.refused.contains("a shuffle index of an unknown type"),
        "{}",
        r.refused
    );
}

#[test]
fn the_c_call_gives_the_same_module() {
    unsafe extern "C" {
        fn free(p: *mut core::ffi::c_void);
    }
    let m = module(&[], &[ins(61, &[U32, RESULT, LANE])]);
    let want = one_lane(&m, true).words.expect("rewritten");
    let (mut n, mut sites) = (0usize, 0);
    let mut err = [1 as core::ffi::c_char; 64];
    // SAFETY: `m` holds `m.len()` words, the outputs are writable, and the result is freed once.
    unsafe {
        let p = pn_pso_one_lane_alloc(
            m.as_ptr(),
            m.len(),
            true,
            &mut n,
            &mut sites,
            err.as_mut_ptr(),
            err.len(),
        );
        assert!(!p.is_null() && sites == 1 && err[0] == 0);
        assert_eq!(core::slice::from_raw_parts(p, n), want);
        free(p.cast());
        let p = pn_pso_one_lane_alloc(
            core::ptr::null(),
            0,
            true,
            &mut n,
            &mut sites,
            err.as_mut_ptr(),
            err.len(),
        );
        assert!(p.is_null() && sites == 0 && err[0] != 0);
    }
}
