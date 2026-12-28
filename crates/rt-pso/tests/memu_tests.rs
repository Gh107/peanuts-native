// SPDX-License-Identifier: GPL-3.0-or-later
// Task and mesh modules through compute: the fixtures of engine/host/tests/memu and changed ones (tests/test_memu_old_c.py
// holds the words to the C this was).

use rt_pso::{
    PnMemuLayout, memu::compute, memu_fs_flat as flat_inputs,
    memu_fs_input_locs as input_locations, memu_vs as vertex,
};

const EXECUTION_MODE: u32 = 16;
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
const OUTPUT: u32 = 3;
const LOCAL_SIZE: u32 = 17;
const LOCATION: u32 = 30;
const PER_PRIMITIVE: u32 = 5271;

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
fn more_ids_than_the_tables_are_made_for_are_refused() {
    let mut w = fixture("MEMU_MESH_TRI");
    let most = 1 << 22;
    w[3] = most;
    assert!(PnMemuLayout::of(&w).is_ok());
    w[3] = most + 1;
    let refused = Err("id bound 4194305".to_string());
    assert_eq!(PnMemuLayout::of(&w).map(|_| ()), refused);
    assert_eq!(compute(&w).map(|_| ()), refused);
}

#[test]
fn a_workgroup_whose_invocations_do_not_fit_in_32_bits_is_refused() {
    let with_size = |size: [u32; 3]| {
        let mut w = fixture("MEMU_MESH_TRI");
        let mut at = 5;
        while w[at] & 0xffff != EXECUTION_MODE || w[at + 2] != LOCAL_SIZE {
            at += (w[at] >> 16) as usize;
        }
        w[at + 3..at + 6].copy_from_slice(&size);
        w
    };
    let most = PnMemuLayout::of(&with_size([65536, 65535, 1])).unwrap();
    assert_eq!(most.threads, 65536 * 65535);
    let w = with_size([65536, 65536, 1]);
    let refused = Err("a workgroup of too many invocations".to_string());
    assert_eq!(PnMemuLayout::of(&w).map(|_| ()), refused);
    assert_eq!(compute(&w).map(|_| ()), refused);
}

#[test]
fn a_33rd_output_location_of_one_kind_is_refused() {
    // (locations end at 31, so more than 32 of them repeat one)
    let w = fixture("MEMU_MESH_TRI");
    let all = instructions(&w);
    let located = |id| {
        all.iter()
            .any(|(op, x)| *op == DECORATE && x[1] == id && x[2] == LOCATION)
    };
    let vec4s = all
        .iter()
        .find(|(op, x)| *op == VARIABLE && x[3] == OUTPUT && located(x[2]))
        .unwrap()
        .1[1];
    assert_eq!(PnMemuLayout::of(&w).unwrap().nvloc, 2);
    let with_more = |more: u32, per_primitive: bool| {
        let mut grown = w[..5].to_vec();
        grown[3] += more;
        let mut declared = false;
        for (op, x) in &all {
            if *op == FUNCTION && !declared {
                for k in 0..more {
                    let id = w[3] + k;
                    put(&mut grown, DECORATE, &[id, LOCATION, k % 32]);
                    if per_primitive {
                        put(&mut grown, DECORATE, &[id, PER_PRIMITIVE]);
                    }
                    put(&mut grown, VARIABLE, &[vec4s, id, OUTPUT]);
                }
                declared = true;
            }
            grown.extend_from_slice(x);
        }
        grown
    };
    let refused = Err("more than 32 output locations".to_string());
    // (the fixture has two per-vertex locations and no per-primitive one)
    for (room, per_primitive) in [(30, false), (32, true)] {
        let l = PnMemuLayout::of(&with_more(room, per_primitive)).unwrap();
        assert_eq!(if per_primitive { l.nploc } else { l.nvloc }, 32);
        let w = with_more(room + 1, per_primitive);
        assert_eq!(PnMemuLayout::of(&w).map(|_| ()), refused);
        assert_eq!(compute(&w).map(|_| ()), refused);
    }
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

#[path = "../../../engine/host/tests/memu/mesh_io.rs"]
mod mesh_io;

#[test]
fn clip_distances_and_primitive_id_cross_the_compute_boundary() {
    use mesh_io::{MEMU_FS_PRIM_ID, MEMU_MESH_CLIP};
    let layout = PnMemuLayout::of(MEMU_MESH_CLIP).unwrap();
    assert_eq!(
        (
            layout.clip_count,
            layout.prim_id,
            layout.vw,
            layout.pw,
            layout.indexed
        ),
        (2, 1, 10, 8, 0)
    );
    let id = rt_pso::PN_PSO_MEMU_PRIM_ID_LOC;
    assert_eq!(layout.locations(), 3 | 1 << id);
    let cap = |w: &[u32], c| {
        instructions(w)
            .iter()
            .filter(|(op, x)| *op == 17 && x[1] == c)
            .count()
    };
    assert_eq!(cap(&compute(MEMU_MESH_CLIP).unwrap(), 32), 0);
    assert_eq!(cap(&vertex(&layout).unwrap(), 32), 1);
    assert_eq!(input_locations(MEMU_FS_PRIM_ID), Some(1 | 1 << id));
    let pixel = flat_inputs(MEMU_FS_PRIM_ID).unwrap().unwrap();
    assert_eq!(cap(&pixel, 2), 0);
    let dec = |d| {
        instructions(&pixel)
            .iter()
            .filter(|(op, x)| *op == DECORATE && x[2] == d)
            .count()
    };
    assert_eq!(
        (dec(PER_PRIMITIVE), dec(11), dec(14), dec(LOCATION)),
        (0, 0, 1, 3)
    );
}

#[test]
fn missing_clip_stores_and_primitive_id_collisions_are_refused() {
    let mut clip = mesh_io::MEMU_MESH_CLIP.to_vec();
    let mut collision = clip.clone();
    let mut first = None;
    let mut i = 5;
    for (op, x) in instructions(mesh_io::MEMU_MESH_CLIP) {
        if op == 65 && x.len() == 7 {
            clip[i + 6] = *first.get_or_insert(x[6]);
        }
        if op == DECORATE && x[2] == LOCATION && x[3] == 1 {
            collision[i + 3] = rt_pso::PN_PSO_MEMU_PRIM_ID_LOC;
        }
        i += x.len();
    }
    assert!(compute(&clip).unwrap_err().contains("clip distance"));
    assert!(
        PnMemuLayout::of(&collision)
            .unwrap_err()
            .contains("location")
    );
}
