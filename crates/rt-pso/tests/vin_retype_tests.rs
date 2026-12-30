// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// vin_retype on a small vertex module: loads bit-cast or converted, chains retyped, refusals with their texts.

use rt_pso::vin_retype;

mod modules;

fn ins(op: u32, a: &[u32]) -> Vec<u32> {
    let mut v = vec![((a.len() as u32 + 1) << 16) | op];
    v.extend_from_slice(a);
    v
}

/// vec4 float Inputs %20 (Location 0) and %21 (Location 1), both loaded; `chain`: a chain into %20 with these
/// indexes and a load of it; `call`: %20 passed to a function.
fn module(chain: Option<&[u32]>, call: bool) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 40, 0];
    for x in [
        ins(17, &[1]),
        ins(14, &[0, 1]),
        ins(71, &[20, 30, 0]),
        ins(71, &[21, 30, 1]),
        ins(19, &[3]),
        ins(33, &[4, 3]),
        ins(22, &[5, 32]),
        ins(23, &[6, 5, 4]),
        ins(32, &[7, 1, 6]),
        ins(32, &[8, 1, 5]),
        ins(21, &[9, 32, 0]),
        ins(43, &[9, 11, 2]),
        ins(33, &[13, 3, 7]),
        ins(59, &[7, 20, 1]),
        ins(59, &[7, 21, 1]),
    ] {
        w.extend(x);
    }
    if call {
        for x in [
            ins(54, &[3, 14, 0, 13]),
            ins(55, &[7, 15]),
            ins(248, &[16]),
            ins(253, &[]),
            ins(56, &[]),
        ] {
            w.extend(x);
        }
    }
    for x in [
        ins(54, &[3, 2, 0, 4]),
        ins(248, &[17]),
        ins(61, &[6, 22, 20]),
        ins(61, &[6, 23, 21]),
    ] {
        w.extend(x);
    }
    if let Some(idx) = chain {
        let mut c = vec![8, 24, 20];
        c.extend_from_slice(idx);
        w.extend(ins(65, &c));
        w.extend(ins(61, &[5, 25, 24]));
    }
    if call {
        w.extend(ins(57, &[3, 26, 14, 20]));
    }
    w.extend(ins(253, &[]));
    w.extend(ins(56, &[]));
    w
}

fn count(w: &[u32], op: u32) -> usize {
    let mut i = 5;
    let mut n = 0;
    while i < w.len() {
        n += usize::from(w[i] & 0xffff == op);
        i += (w[i] >> 16) as usize;
    }
    n
}

#[test]
fn loads_are_bit_cast_or_converted() {
    let m = module(Some(&[11]), false);
    let o = vin_retype(&m, 1, 2).expect("rewritten");
    assert_eq!(count(&o, 124), 3, "a bitcast after each of the three loads");
    assert_eq!(count(&o, 21), 2, "a uint and an int type");
    assert!(o[3] > m[3], "the bound grows");
    let o = vin_retype(&m, 1 | 1 << 16, 2).expect("rewritten");
    assert_eq!(
        (count(&o, 112), count(&o, 124)),
        (2, 1),
        "location 0 converted from uint, location 1 bit-cast"
    );
}

#[test]
fn refuses_with_the_c_texts() {
    let m = module(None, false);
    assert_eq!(vin_retype(&[0; 3], 1, 0).unwrap_err(), "not SPIR-V");
    assert_eq!(
        vin_retype(&m, 0, 0).unwrap_err(),
        "no input, or an input both uint and int"
    );
    assert_eq!(
        vin_retype(&m, 1, 1).unwrap_err(),
        "no input, or an input both uint and int"
    );
    assert_eq!(
        vin_retype(&m, 1 | 4 << 16, 0).unwrap_err(),
        "inputs 0x4 converted but not retyped"
    );
    assert_eq!(
        vin_retype(&m, 4, 0).unwrap_err(),
        "inputs 0x4 are not vec4 float Input variables"
    );
    assert_eq!(
        vin_retype(&module(Some(&[11, 11]), false), 1, 0).unwrap_err(),
        "an access chain of 2 indexes into a retyped input"
    );
    assert_eq!(
        vin_retype(&module(None, true), 1, 0).unwrap_err(),
        "opcode 57 uses a retyped input (id 20)"
    );
}

#[test]
fn switch_literal_high_word_is_not_an_input_id() {
    let mut w = module(None, false);
    let at = w.iter().position(|&x| x == (5 << 16 | 54)).unwrap();
    w.splice(
        at..at,
        [ins(21, &[10, 64, 0]), ins(43, &[10, 12, 7, 0])].concat(),
    );
    let switch = ins(251, &[12, 18, 7, 20, 19]);
    w.splice(
        w.len() - 2..w.len() - 2,
        [
            switch.clone(),
            ins(248, &[18]),
            ins(249, &[19]),
            ins(248, &[19]),
        ]
        .concat(),
    );
    let out = vin_retype(&w, 1, 2).unwrap();
    assert!(out.windows(switch.len()).any(|x| x == switch));
}

#[test]
fn pointer_copies_preserve_vector_and_component_conversions() {
    let mut m = module(Some(&[11]), false);
    let entry = ins(15, &[0, 2, 0x6e69_616d, 0, 20, 21]); // Vertex main
    let at = m.iter().position(|&op| op == (4 << 16) | 71).unwrap();
    m.splice(at..at, entry);
    let load = m.iter().position(|&op| op == (4 << 16) | 61).unwrap();
    m[load + 3] = 27;
    m.splice(load..load, ins(83, &[7, 27, 20])); // copy a pointer to the vec4
    let chain = m.iter().position(|&op| op == (5 << 16) | 65).unwrap();
    m[chain + 3] = 27;
    m[chain + 8] = 29;
    m.splice(chain + 5..chain + 5, ins(83, &[8, 28, 24])); // copy the component pointer
    m.splice(chain + 9..chain + 9, ins(65, &[8, 29, 28])); // keep the scalar through an empty chain
    modules::validate(&m, "vulkan1.1");
    let out = vin_retype(&m, 0, 1 | 1 << 16).unwrap();
    modules::validate(&out, "vulkan1.1");
    assert_eq!(
        count(&out, 111),
        2,
        "both loads convert signed inputs to float"
    );
    assert_eq!(count(&out, 83), 2);
}

#[test]
fn distinct_input_pointer_types_for_the_same_float_vector() {
    let mut m = module(None, false);
    let at = m.iter().position(|&op| op == (4 << 16) | 71).unwrap();
    m.splice(at..at, ins(15, &[0, 2, 0x6e69_616d, 0, 20, 21]));
    let var = m.iter().position(|&op| op == (4 << 16) | 59).unwrap();
    m[var + 5] = 27;
    m.splice(var..var, ins(32, &[27, 1, 6]));
    modules::validate(&m, "vulkan1.1");
    let out = vin_retype(&m, 1, 2 | (2 << 16)).unwrap();
    modules::validate(&out, "vulkan1.1");
    assert_eq!(count(&out, 124), 1, "bit-cast the first input");
    assert_eq!(count(&out, 111), 1, "convert the second input");
}

#[test]
fn resolves_grouped_input_locations_before_selecting_integer_loads() {
    let mut m = module(None, false);
    let at = m.iter().position(|&op| op == (4 << 16) | 71).unwrap();
    m.splice(
        at..at + 4,
        [
            ins(15, &[0, 2, 0x6e69_616d, 0, 20, 21]),
            ins(73, &[27]),
            ins(71, &[27, 30, 0]),
            ins(74, &[27, 20]),
        ]
        .concat(),
    );
    modules::validate(&m, "vulkan1.1");
    let out = vin_retype(&m, 1 | (1 << 16), 2).unwrap();
    modules::validate(&out, "vulkan1.1");
    assert_eq!(count(&out, 112), 1, "convert grouped unsigned input");
    assert_eq!(count(&out, 124), 1, "bit-cast direct signed input");
    assert!(out.windows(3).any(|x| x == [3 << 16 | 74, 27, 20]));
    m.splice(at..at, ins(71, &[20, 30, 1]));
    assert!(vin_retype(&m, 1, 2).is_err());
}
