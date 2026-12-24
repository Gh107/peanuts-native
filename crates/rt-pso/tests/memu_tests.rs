// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 davdxpx
// Task and mesh modules through compute: the fixtures of engine/host/tests/memu and changed ones (tests/test_memu_old_c.py
// holds the words to the C this was).

use rt_pso::memu::{PnMemuLayout, compute, flat_inputs, input_locations, vertex};

const TYPE_BOOL: u32 = 20;
const TYPE_INT: u32 = 21;
const TYPE_POINTER: u32 = 32;
const CONSTANT_TRUE: u32 = 41;
const CONSTANT_FALSE: u32 = 42;
const CONSTANT: u32 = 43;
const FUNCTION: u32 = 54;
const VARIABLE: u32 = 59;
const DECORATE: u32 = 71;
const LABEL: u32 = 248;
const IN_FUNCTION: u32 = 7;

/// A module of `memu_fixtures.h`.
fn fixture(name: &str) -> Vec<u32> {
    let header = include_str!("../../../engine/host/tests/memu/memu_fixtures.h");
    let start = header.find(&format!("{name}[] = {{")).expect("the fixture");
    let words = &header[start..];
    let words = &words[words.find('{').unwrap() + 1..words.find('}').unwrap()];
    words
        .split(',')
        .map(|x| x.trim().trim_end_matches('u'))
        .filter(|x| !x.is_empty())
        .map(|x| match x.strip_prefix("0x") {
            Some(hex) => u32::from_str_radix(hex, 16).unwrap(),
            None => x.parse().unwrap(),
        })
        .collect()
}

fn instructions(w: &[u32]) -> Vec<(u32, &[u32])> {
    let (mut all, mut rest) = (Vec::new(), &w[5..]);
    while let [first, ..] = rest {
        let (x, after) = rest.split_at((first >> 16) as usize);
        all.push((first & 0xffff, x));
        rest = after;
    }
    all
}

fn put(w: &mut Vec<u32>, op: u32, args: &[u32]) {
    w.push((args.len() as u32 + 1) << 16 | op);
    w.extend_from_slice(args);
}

fn has(w: &[u32], op: u32) -> bool {
    instructions(w).iter().any(|i| i.0 == op)
}

#[test]
fn every_floating_point_result_is_no_contraction_once() {
    // (the fixture's OpFAdd has the decoration already, its OpFMul does not)
    let o = compute(&fixture("MEMU_MESH_TRI")).unwrap();
    let all = instructions(&o);
    let mut results: Vec<u32> = all
        .iter()
        .filter(|(op, _)| [129, 133].contains(op))
        .map(|(_, x)| x[2])
        .collect();
    let mut marked: Vec<u32> = all
        .iter()
        .filter(|(op, x)| *op == DECORATE && x[2] == 42)
        .map(|(_, x)| x[1])
        .collect();
    results.sort_unstable();
    marked.sort_unstable();
    assert_eq!(results.len(), 2);
    assert_eq!(marked, results);
}

#[test]
fn a_function_bool_without_an_initializer_starts_false_and_other_locals_stay() {
    let w = fixture("MEMU_MESH_TRI");
    let (boolean, uint) = instructions(&w)
        .iter()
        .fold((0, 0), |of, (op, x)| match *op {
            TYPE_BOOL => (x[1], of.1),
            TYPE_INT if x[3] == 0 => (of.0, x[1]),
            _ => of,
        });
    let new = w[3];
    let (p_bool, p_uint, yes, spilled, set, number) =
        (new, new + 1, new + 2, new + 3, new + 4, new + 5);
    let mut grown = w[..5].to_vec();
    grown[3] = new + 6;
    let mut declared = false;
    for (op, x) in instructions(&w) {
        if op == FUNCTION && !declared {
            put(&mut grown, TYPE_POINTER, &[p_bool, IN_FUNCTION, boolean]);
            put(&mut grown, TYPE_POINTER, &[p_uint, IN_FUNCTION, uint]);
            put(&mut grown, CONSTANT_TRUE, &[boolean, yes]);
            declared = true;
        }
        grown.extend_from_slice(x);
        if op == LABEL {
            put(&mut grown, VARIABLE, &[p_bool, spilled, IN_FUNCTION]);
            put(&mut grown, VARIABLE, &[p_bool, set, IN_FUNCTION, yes]);
            put(&mut grown, VARIABLE, &[p_uint, number, IN_FUNCTION]);
        }
    }
    let o = compute(&grown).unwrap();
    let all = instructions(&o);
    let local = |id| {
        all.iter()
            .find(|(op, x)| *op == VARIABLE && x[2] == id)
            .unwrap()
            .1
    };
    let [_, _, _, _, start] = *local(spilled) else {
        panic!("the bool has no initializer");
    };
    assert!(
        all.iter()
            .any(|(op, x)| *op == CONSTANT_FALSE && x[2] == start)
    );
    assert_eq!(local(set)[4], yes);
    assert_eq!(local(number).len(), 4);
}

#[test]
fn a_mesh_module_becomes_compute_and_its_layout_has_a_vertex_shader() {
    for name in ["MEMU_MESH_TRI", "MEMU_MESH_PTS"] {
        let w = fixture(name);
        let o = compute(&w).unwrap();
        // OpEntryPoint GLCompute; no output, no payload variable, no OpSetMeshOutputsEXT
        assert!(
            instructions(&o)
                .iter()
                .any(|(op, x)| *op == 15 && x[1] == 5)
        );
        assert!(
            !instructions(&o)
                .iter()
                .any(|(op, x)| *op == VARIABLE && [3, 5402].contains(&x[3]))
        );
        assert!(!has(&o, 5295));
        let v = vertex(&PnMemuLayout::of(&w).unwrap()).unwrap();
        assert!(
            instructions(&v)
                .iter()
                .any(|(op, x)| *op == 15 && x[1] == 0)
        );
    }
    let task = compute(&fixture("MEMU_TASK")).unwrap();
    assert!(!has(&task, 5294), "OpEmitMeshTasksEXT is gone");
    assert!(vertex(&PnMemuLayout::of(&fixture("MEMU_TASK")).unwrap()).is_err());
}

#[test]
fn a_payload_no_device_takes_is_refused_and_not_written_out() {
    let mut w = fixture("MEMU_MESH_TRI");
    assert_eq!(PnMemuLayout::of(&w).unwrap().payload_words, 8);
    let mut at = 5;
    while w[at] & 0xffff != CONSTANT || w[at + 3] != 8 {
        at += (w[at] >> 16) as usize;
    }
    w[at + 3] = u32::MAX;
    let refused = Err("a task payload of 4294967295 words".to_string());
    assert_eq!(PnMemuLayout::of(&w).map(|_| ()), refused);
    assert_eq!(compute(&w).map(|_| ()), refused);
}

#[test]
fn a_pixel_shader_of_per_primitive_inputs_gets_them_flat() {
    let w = fixture("MEMU_FS_PRIM");
    assert_eq!(input_locations(&w), Some(0b11));
    let o = flat_inputs(&w).unwrap().unwrap();
    let decorated = |with| {
        instructions(&o)
            .iter()
            .filter(|(op, x)| *op == DECORATE && x[2] == with)
            .count()
    };
    assert_eq!((decorated(14), decorated(5271)), (1, 0));
    assert_eq!(flat_inputs(&fixture("MEMU_MESH_TRI")), Ok(None));
}
