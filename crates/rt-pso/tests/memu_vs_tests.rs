// SPDX-License-Identifier: GPL-3.0-or-later
//! What the vertex shader of a mesh program run as compute reads from the arena: the module is run here on an arena
//! whose every word is told from the others.

use std::collections::HashMap;

use rt_pso::{PN_PSO_MEMU_PRIM_ID_LOC, PnMemuLayout, memu_vs};

fn layout() -> PnMemuLayout {
    PnMemuLayout {
        task: 0,
        local: [32, 1, 1],
        threads: 32,
        payload_words: 0,
        max_v: 8,
        max_p: 4,
        points: 0,
        point_size: 0,
        cull: 0,
        vloc: [0; 32],
        ploc: [0; 32],
        nvloc: 0,
        nploc: 0,
        vw: 4,
        pw: 3,
        indexed: 1,
        clip_count: 0,
        prim_id: 0,
    }
}

/// Output name ("b0" a built-in, "l3" a location) to its words.
type Outputs = HashMap<String, Vec<u32>>;

fn run(w: &[u32], arena: &[u32], vertex_index: u32) -> Outputs {
    let mut val: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut at: HashMap<u32, (u32, Vec<u32>)> = HashMap::new(); // a pointer: variable, indices
    let (mut names, mut members) = (HashMap::new(), HashMap::new());
    let (mut pointee, mut var_type) = (HashMap::new(), HashMap::new());
    let mut out = Outputs::new();
    let mut i = 5;
    while i < w.len() {
        let (op, n) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        let x = &w[i..i + n];
        i += n;
        let one = |val: &HashMap<u32, Vec<u32>>, k: usize| val[&x[k]][0];
        match op {
            71 if x[2] == 11 => drop(names.insert(x[1], format!("b{}", x[3]))),
            71 if x[2] == 30 => drop(names.insert(x[1], format!("l{}", x[3]))),
            72 if x[3] == 11 => drop(members.insert((x[1], x[2]), format!("b{}", x[4]))),
            32 => drop(pointee.insert(x[1], x[3])),
            43 => drop(val.insert(x[2], vec![x[3]])),
            59 => {
                var_type.insert(x[2], pointee[&x[1]]);
                at.insert(x[2], (x[2], vec![]));
            }
            65 => {
                let (v, mut idx) = at[&x[3]].clone();
                idx.extend(x[4..].iter().map(|k| val[k][0]));
                at.insert(x[2], (v, idx));
            }
            61 => {
                let (v, idx) = &at[&x[3]];
                let is_index = names.get(v).is_some_and(|n| n == "b42");
                let got = if is_index {
                    vertex_index
                } else {
                    arena[idx[1] as usize]
                };
                val.insert(x[2], vec![got]);
            }
            62 => {
                let (v, idx) = &at[&x[1]];
                let name = match idx.first() {
                    Some(&m) => members[&(var_type[v], m)].clone(),
                    None => names[v].clone(),
                };
                let first = idx.get(1).map_or(0, |&k| k as usize);
                let to = out.entry(name).or_default();
                let from = &val[&x[2]];
                to.resize(to.len().max(first + from.len()), 0xdead);
                to[first..first + from.len()].copy_from_slice(from);
            }
            80 => drop(val.insert(x[2], x[3..].iter().map(|k| val[k][0]).collect())),
            124 => drop(val.insert(x[2], val[&x[3]].clone())),
            128 => drop(val.insert(x[2], vec![one(&val, 3).wrapping_add(one(&val, 4))])),
            132 => drop(val.insert(x[2], vec![one(&val, 3).wrapping_mul(one(&val, 4))])),
            134 => drop(val.insert(x[2], vec![one(&val, 3) / one(&val, 4)])),
            137 => drop(val.insert(x[2], vec![one(&val, 3) % one(&val, 4)])),
            169 => {
                let k = if one(&val, 3) != 0 { 4 } else { 5 };
                val.insert(x[2], vec![one(&val, k)]);
            }
            171 => drop(val.insert(x[2], vec![u32::from(one(&val, 3) != one(&val, 4))])),
            176 => drop(val.insert(x[2], vec![u32::from(one(&val, 3) < one(&val, 4))])),
            14 | 15 | 17 | 19..=23 | 28..=30 | 33 | 54 | 56 | 71 | 72 | 248 | 253 => {}
            _ => panic!("opcode {op}"),
        }
    }
    out
}

fn words(from: u32, n: u32) -> Vec<u32> {
    (from..from + n).collect()
}

#[test]
fn indexed_vertices() {
    let mut l = layout();
    (l.nvloc, l.vw) = (2, 12);
    l.vloc[1] = 5;
    let arena = words(1000, 400);
    let o = run(&memu_vs(&l).unwrap(), &arena, 9);
    assert_eq!(o["b0"], words(1108, 4));
    assert_eq!(o["l0"], words(1112, 4));
    assert_eq!(o["l5"], words(1116, 4));
    assert_eq!(o.len(), 3);
}

#[test]
fn clip_distances_and_primitive_id() {
    let mut l = layout();
    (l.nvloc, l.nploc, l.clip_count, l.prim_id, l.indexed) = (1, 1, 2, 1, 0);
    (l.vw, l.pw) = (10, 8);
    l.ploc[0] = 1;
    let slot = 8 * 10 + 4 * 8;
    let mut arena = words(1000, 3 * slot);
    let prim = slot + 80 + 2 * 8; // slot 1, primitive 2
    arena[prim as usize + 1] = 6; // its second corner: vertex 6
    let o = run(&memu_vs(&l).unwrap(), &arena, 12 + 2 * 3 + 1);
    let vertex = 1000 + slot + 60;
    assert_eq!(o["b0"], words(vertex, 4));
    assert_eq!(o["l0"], words(vertex + 4, 4));
    assert_eq!(o["b3"], words(vertex + 8, 2));
    assert_eq!(
        o[&format!("l{PN_PSO_MEMU_PRIM_ID_LOC}")],
        words(1000 + prim + 3, 1)
    );
    assert_eq!(o["l1"], words(1000 + prim + 4, 4));
    // an index past the vertices is the last vertex
    arena[prim as usize + 1] = 99;
    let o = run(&memu_vs(&l).unwrap(), &arena, 12 + 2 * 3 + 1);
    assert_eq!(o["b0"], words(1000 + slot + 70, 4));
}

#[test]
fn points_with_every_word() {
    let mut l = layout();
    (
        l.points,
        l.point_size,
        l.cull,
        l.prim_id,
        l.nploc,
        l.clip_count,
        l.indexed,
    ) = (1, 1, 1, 1, 1, 8, 0);
    (l.vw, l.pw) = (13, 7);
    l.ploc[0] = 2;
    let mut arena = words(1000, 200);
    let prim = 8 * 13 + 3 * 7;
    (arena[prim], arena[prim + 1]) = (2, 0);
    let o = run(&memu_vs(&l).unwrap(), &arena, 3);
    assert_eq!(o["b0"], words(1026, 4));
    assert_eq!(o["b1"], words(1030, 1));
    assert_eq!(o["b3"], words(1031, 8));
    assert_eq!(o["l30"], words(1000 + prim as u32 + 2, 1));
    assert_eq!(o["l2"], words(1000 + prim as u32 + 3, 4));
    arena[prim + 1] = 1; // culled: outside the clip volume
    let o = run(&memu_vs(&l).unwrap(), &arena, 3);
    assert_eq!(o["b0"], [2.0f32, 2.0, 0.5, 1.0].map(f32::to_bits));
}

#[test]
fn a_layout_that_does_not_add_up_is_refused() {
    let mut l = layout();
    l.clip_count = 1;
    assert!(memu_vs(&l).is_err());
    (l.vw, l.clip_count) = (13, 9);
    assert!(memu_vs(&l).is_err());
    l = layout();
    l.prim_id = 1; // an indexed draw has no primitive record of its own
    assert!(memu_vs(&l).is_err());
}

#[test]
fn locations_and_record_words() {
    let mut l = layout();
    (l.nvloc, l.nploc, l.vw, l.pw) = (2, 1, 12, 7);
    (l.vloc[1], l.ploc[0]) = (63, 1);
    assert_eq!(l.locations(), 1 << 63 | 0b11);
    l.vloc[1] = 64; // no such bit
    l.prim_id = 1;
    assert_eq!(l.locations(), 1 << PN_PSO_MEMU_PRIM_ID_LOC | 0b11);
    let mut rec = [0; 32];
    rec[13] = 1;
    l.record(&mut rec); // indexed: vertices and indices apart
    assert_eq!(rec[13..20], [3, 0, 96, 12, 12, 8, 12]);
    (l.indexed, rec[13]) = (0, 1);
    l.record(&mut rec); // expanded: one slot of both
    assert_eq!(rec[13..20], [5, 0, 124, 124, 12, 8, 12]);
}
