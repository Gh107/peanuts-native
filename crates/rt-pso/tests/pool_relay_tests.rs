// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The pool-read relay: the plan for a vertex and pixel module pair, the vertex module's ID outputs, the pixel module's
// ID inputs and their atomics, a structural check of every module made, and pool_fb's outputs left as they were.

use std::collections::{HashMap, HashSet};

use rt_pso::{
    PN_PSO_PFB_EARLY, PoolFbArgs, RelayPlan, pn_pso_relay_pixel, pn_pso_relay_plan,
    pn_pso_relay_vertex, pool_fb, relay_pixel, relay_plan, relay_vertex,
};

fn ins(op: u32, a: &[u32]) -> Vec<u32> {
    let mut v = vec![((a.len() as u32 + 1) << 16) | op];
    v.extend_from_slice(a);
    v
}

/// A module of execution model `model` (SPIR-V `ver`) that reads the pool (%10, set 1 binding 0) at index constants:
/// `blocks` lists, per block, the constants read (k is %30+k of value k+7). `signed`: the index type is a signed int
/// and the module has no u32, no uvec4 and no Output u32 pointer; otherwise it has all three (%5, %25, %26) and a u32
/// constant 2 (%15). Outputs: vec4 %14 at Location 0, vec4[2] %18 at Location 1, a BuiltIn Block %21.
fn vertex(ver: u32, model: u32, signed: bool, blocks: &[&[u32]]) -> Vec<u32> {
    let mut w = vec![0x0723_0203, ver, 0, 0, 0];
    w.extend(ins(17, &[1]));
    w.extend(ins(14, &[0, 1]));
    w.extend(ins(15, &[model, 4, 0x6e69_616d, 0, 14, 18, 21]));
    w.extend(ins(71, &[10, 34, 1]));
    w.extend(ins(71, &[10, 33, 0]));
    w.extend(ins(71, &[14, 30, 0]));
    w.extend(ins(71, &[18, 30, 1]));
    w.extend(ins(71, &[19, 2]));
    w.extend(ins(72, &[19, 0, 11, 0]));
    w.extend(ins(19, &[2]));
    w.extend(ins(33, &[3, 2]));
    w.extend(ins(21, &[5, 32, signed as u32]));
    w.extend(ins(22, &[6, 32]));
    w.extend(ins(25, &[7, 6, 1, 0, 0, 0, 1, 0]));
    w.extend(ins(29, &[8, 7]));
    w.extend(ins(32, &[9, 0, 8]));
    w.extend(ins(32, &[11, 0, 7]));
    w.extend(ins(23, &[12, 6, 4]));
    w.extend(ins(32, &[13, 3, 12]));
    w.extend(ins(43, &[5, 15, 2]));
    w.extend(ins(28, &[16, 12, 15]));
    w.extend(ins(32, &[17, 3, 16]));
    w.extend(ins(30, &[19, 12]));
    w.extend(ins(32, &[20, 3, 19]));
    w.extend(ins(32, &[22, 7, 12]));
    if !signed {
        w.extend(ins(23, &[25, 5, 4]));
        w.extend(ins(32, &[26, 3, 5]));
    }
    for k in 0..20 {
        w.extend(ins(43, &[5, 30 + k, k + 7]));
    }
    w.extend(ins(59, &[9, 10, 0]));
    w.extend(ins(59, &[13, 14, 3]));
    w.extend(ins(59, &[17, 18, 3]));
    w.extend(ins(59, &[20, 21, 3]));
    w.extend(ins(54, &[2, 4, 0, 3]));
    let mut r = 100;
    for (b, ks) in blocks.iter().enumerate() {
        let b = b as u32;
        w.extend(ins(248, &[23 + b]));
        if b == 0 {
            w.extend(ins(59, &[22, 50, 7]));
        }
        for &k in ks.iter() {
            w.extend(ins(65, &[11, r, 10, 30 + k]));
            w.extend(ins(61, &[7, r + 1, r]));
            r += 2;
        }
        if (b as usize) + 1 < blocks.len() {
            w.extend(ins(249, &[24 + b]));
        } else {
            w.extend(ins(253, &[]));
        }
    }
    w.extend(ins(56, &[]));
    w[3] = r;
    w
}

fn args(set: u32, flags: u32) -> PoolFbArgs {
    PoolFbArgs {
        set,
        tex_binding: 0,
        fb_set: 2,
        fb_binding: 0,
        flags,
        alpha_spec: 1,
    }
}

fn insts(w: &[u32]) -> Vec<&[u32]> {
    let mut v = Vec::new();
    let mut i = 5;
    while i < w.len() {
        let l = (w[i] >> 16) as usize;
        assert!(l > 0 && i + l <= w.len(), "a whole instruction at word {i}");
        v.push(&w[i..i + l]);
        i += l;
    }
    v
}

fn count_op(w: &[u32], op: u32) -> usize {
    insts(w).iter().filter(|x| x[0] & 0xffff == op).count()
}

fn has(w: &[u32], x: &[u32]) -> bool {
    w.windows(x.len()).any(|y| y == x)
}

/// The id an instruction defines: word 1 for strings, imports, types and labels, word 2 for the other instructions
/// with a result.
fn result(x: &[u32]) -> Option<u32> {
    match x[0] & 0xffff {
        7 | 11 | 19..=38 | 248 => x.get(1).copied(),
        2..=6
        | 8
        | 10
        | 14..=17
        | 39
        | 56
        | 62..=64
        | 71..=75
        | 99
        | 200
        | 218
        | 219
        | 224
        | 225
        | 228
        | 246..=255
        | 317
        | 331
        | 332
        | 4416
        | 5380 => None,
        _ => x.get(2).copied(),
    }
}

/// The words that are ids in the instructions the relay writes (and their neighbours in these modules).
fn uses(x: &[u32]) -> Vec<u32> {
    match x[0] & 0xffff {
        61 => x[1..4].to_vec(),
        62 => x[1..3].to_vec(),
        65 | 124 | 128 | 130 | 169 | 171 | 194 | 196 | 199 | 241 | 245 | 28 => x[1..].to_vec(),
        81 => x[1..4].to_vec(),
        23 | 43 | 46 | 59 => x[1..3].to_vec(),
        32 => vec![x[1], x[3]],
        71 | 72 => vec![x[1]],
        _ => Vec::new(),
    }
}

/// The interface ids of an entry point (after its NUL-terminated name).
fn interface(x: &[u32]) -> &[u32] {
    let end = (3..x.len()).find(|&k| x[k] >> 24 == 0).unwrap();
    &x[end + 1..]
}

/// Checks the module's structure: whole instructions, each id defined once and below the bound, every id the relay's
/// kinds of instruction use defined (in the global section before its use), the sections in order, function
/// variables only at the start of the first block, and every interface id a global variable.
fn check(w: &[u32]) {
    assert_eq!(w[0], 0x0723_0203);
    let bound = w[3];
    let list = insts(w);
    let mut def = HashSet::new();
    let mut vars = HashMap::new(); // global variable -> storage class
    for x in &list {
        if let Some(id) = result(x) {
            assert!(
                id != 0 && id < bound,
                "id {id} in {x:?} under the bound {bound}"
            );
            assert!(def.insert(id), "id {id} defined twice");
        }
    }
    let (mut sec, mut in_fn, mut seen, mut fn_state) = (0u32, false, HashSet::new(), 0u8);
    for x in &list {
        let op = x[0] & 0xffff;
        if let Some(id) = result(x) {
            seen.insert(id);
        }
        for u in uses(x) {
            assert!(def.contains(&u), "id {u} of {x:?} defined");
            if !in_fn && op != 71 && op != 72 {
                assert!(seen.contains(&u), "id {u} of {x:?} defined before it");
            }
        }
        let s = match op {
            _ if in_fn || op == 54 => 10,
            8 | 317 => sec,
            17 => 1,
            10 => 2,
            11 => 3,
            14 => 4,
            15 => 5,
            16 | 331 => 6,
            2..=7 | 200 => 7,
            71..=75 | 332 => 8,
            _ => 9,
        };
        assert!(s >= sec, "{x:?} in section {s} after section {sec}");
        sec = s;
        if op == 59 && !in_fn {
            vars.insert(x[2], x[3]);
        }
        match op {
            54 => (in_fn, fn_state) = (true, 0),
            56 => in_fn = false,
            248 => fn_state += 1,
            59 => assert!(
                !in_fn || fn_state == 1,
                "a function variable at the start of the first block"
            ),
            8 | 317 => {}
            _ if in_fn && fn_state == 1 => fn_state = 2,
            _ => {}
        }
        if op == 59 && in_fn {
            assert_eq!(fn_state, 1, "{x:?} at the start of the first block");
        }
    }
    for x in list.iter().filter(|x| x[0] & 0xffff == 15) {
        for id in interface(x) {
            assert!(vars.contains_key(id), "interface id {id} a global variable");
        }
    }
}

/// The variable decorated Location `loc` among the ids from `from`, and its storage class.
fn new_var(w: &[u32], from: u32, loc: u32) -> u32 {
    let list = insts(w);
    let v = list
        .iter()
        .find(|x| x[0] == (4 << 16) | 71 && x[1] >= from && x[2] == 30 && x[3] == loc)
        .expect("a new variable at the Location")[1];
    assert!(has(w, &[(3 << 16) | 71, v, 14]), "Flat");
    for x in list.iter().filter(|x| x[0] & 0xffff == 15) {
        assert!(interface(x).contains(&v), "in the entry point's interface");
    }
    v
}

/// The value of each u32/int OpConstant.
fn consts(w: &[u32]) -> HashMap<u32, u32> {
    insts(w)
        .iter()
        .filter(|x| x[0] == (4 << 16) | 43)
        .map(|x| (x[2], x[3]))
        .collect()
}

/// The pointer type and the pointee of global variable `v`, with its storage class.
fn var_type(w: &[u32], v: u32) -> (u32, u32, u32) {
    let list = insts(w);
    let var = list
        .iter()
        .find(|x| x[0] & 0xffff == 59 && x[2] == v)
        .unwrap();
    let ptr = list
        .iter()
        .find(|x| x[0] & 0xffff == 32 && x[1] == var[1])
        .unwrap();
    assert_eq!(ptr[2], var[3]);
    (var[1], ptr[3], var[3])
}

/// SPV_PFB_FRAG with its input `idx` at Location `loc`.
fn frag_at(loc: u32) -> Vec<u32> {
    let mut w = SPV_PFB_FRAG.to_vec();
    let at = (5..w.len())
        .find(|&i| w[i..i + 4] == [(4 << 16) | 71, 0x10, 30, 0])
        .unwrap();
    w[at + 3] = loc;
    w
}

#[test]
fn the_plan_takes_the_lowest_free_location_on_both_sides() {
    let one = vertex(0x10300, 0, false, &[&[0]]);
    // the vertex module outputs Locations 0 and 1-2 (the array), the pixel module reads 0
    let p = relay_plan(&one, &SPV_PFB_FRAG, 1, 0, 16).unwrap();
    assert_eq!(
        p,
        RelayPlan {
            location: 3,
            slots: 1,
            sites: 1
        }
    );
    assert_eq!(
        relay_plan(&one, &SPV_PFB_FRAG, 1, 0, 4).map(|p| p.location),
        Some(3)
    );
    assert_eq!(
        relay_plan(&one, &SPV_PFB_FRAG, 1, 0, 3),
        None,
        "past max_locations"
    );
    assert_eq!(
        relay_plan(&one, &frag_at(3), 1, 0, 16).map(|p| p.location),
        Some(4)
    );
    let five = vertex(0x10300, 0, false, &[&[0, 1, 2, 3, 4]]);
    assert_eq!(
        relay_plan(&five, &frag_at(5), 1, 0, 16).map(|p| p.location),
        Some(3),
        "the gap 3-4"
    );
    assert_eq!(
        relay_plan(&five, &frag_at(4), 1, 0, 16).map(|p| p.location),
        Some(5)
    );
    assert_eq!(
        relay_plan(&five, &frag_at(3), 1, 0, 5),
        None,
        "4-5 past 5 locations"
    );
    assert_eq!(
        relay_plan(&five, &frag_at(3), 1, 0, 6).map(|p| p.location),
        Some(4)
    );

    // a pixel Block whose members carry the Locations: member 0 at 4, member 1 (two vec4s) at 5-6
    let mut fs = vec![0x0723_0203, 0x10300, 0, 20, 0];
    fs.extend(ins(15, &[4, 1, 0x6e69_616d, 0, 6]));
    fs.extend(ins(71, &[4, 2]));
    fs.extend(ins(72, &[4, 0, 30, 4]));
    fs.extend(ins(71, &[7, 11, 15])); // a BuiltIn input: no Location
    fs.extend(ins(22, &[1, 32]));
    fs.extend(ins(23, &[2, 1, 4]));
    fs.extend(ins(21, &[8, 32, 0]));
    fs.extend(ins(43, &[8, 9, 2]));
    fs.extend(ins(28, &[3, 2, 9]));
    fs.extend(ins(30, &[4, 2, 3]));
    fs.extend(ins(32, &[5, 1, 4]));
    fs.extend(ins(59, &[5, 6, 1]));
    fs.extend(ins(32, &[10, 1, 2]));
    fs.extend(ins(59, &[10, 7, 1]));
    assert_eq!(relay_plan(&one, &fs, 1, 0, 16).map(|p| p.location), Some(3));
    assert_eq!(
        relay_plan(&five, &fs, 1, 0, 16).map(|p| p.location),
        Some(7)
    );

    for (n, slots) in [(1, 1), (4, 1), (5, 2), (9, 2)] {
        let ks: Vec<u32> = (0..n).collect();
        let p = relay_plan(&vertex(0x10300, 0, false, &[&ks]), &SPV_PFB_FRAG, 1, 0, 16).unwrap();
        assert_eq!((p.sites, p.slots), (n, slots), "{n} sites");
    }
    // the same index again in a block is no new site, in another block it is
    let p = relay_plan(
        &vertex(0x10300, 0, false, &[&[0, 1, 0], &[0, 2]]),
        &SPV_PFB_FRAG,
        1,
        0,
        16,
    );
    assert_eq!(p.map(|p| p.sites), Some(4));

    assert_eq!(
        relay_plan(&one, &SPV_PFB_FRAG, 5, 0, 16),
        None,
        "no pool read"
    );
    assert_eq!(relay_plan(&[1, 2, 3], &SPV_PFB_FRAG, 1, 0, 16), None);
    assert_eq!(relay_plan(&one, &[0x0723_0203, 0x10300], 1, 0, 16), None);
}

#[test]
fn the_vertex_module_writes_each_read_id_plus_one() {
    let vs = vertex(0x10300, 0, false, &[&[0, 1, 0], &[0, 2]]);
    let plan = relay_plan(&vs, &SPV_PFB_FRAG, 1, 0, 16).unwrap();
    let o = relay_vertex(&vs, 1, 0, &plan).unwrap();
    check(&o);
    assert!(o[3] > vs[3]);
    let v = new_var(&o, vs[3], 3);
    let (ptr, ty, sc) = var_type(&o, v);
    assert_eq!((ty, sc), (25, 3), "an Output of the module's own uvec4");
    assert!(ptr >= vs[3], "a new Output uvec4 pointer");
    let null = insts(&o)
        .iter()
        .find(|x| x[0] == (3 << 16) | 46 && x[1] == 25)
        .expect("a null uvec4")[2];
    assert!(
        has(&o, &[(4 << 16) | 59, 22, 50, 7, (3 << 16) | 62, v, null]),
        "zero after the function's variables"
    );
    assert_eq!(count_op(&o, 128), 4, "one +1 per site");
    assert_eq!(count_op(&o, 62), 5, "the zero and one store per site");
    assert_eq!(count_op(&o, 124), 0, "a u32 index is not bit-cast");
    let c = consts(&o);
    let list = insts(&o);
    let comps: Vec<u32> = list
        .iter()
        .filter(|x| x[0] & 0xffff == 65 && x[3] == v)
        .map(|x| {
            assert_eq!((x.len(), x[1]), (5, 26), "the module's Output u32 pointer");
            c[&x[4]]
        })
        .collect();
    assert_eq!(comps, [0, 1, 2, 3]);
    assert_eq!(c.get(&15), Some(&2), "the module's constant 2 stays");
    for x in list.iter().filter(|x| x[0] & 0xffff == 128) {
        assert_eq!(c[&x[4]], 1, "+1");
    }
    // the stores of block 0 come before its chains, with the index masked: block 0's chain into %30
    let at = o
        .windows(5)
        .position(|y| y == [(5 << 16) | 65, 11, 100, 10, 30])
        .unwrap();
    let mask = list.iter().find(|x| x[0] & 0xffff == 199).unwrap();
    assert_eq!((mask[3], c[&mask[4]]), (30, 0xF_FFFF));
    assert_eq!(o[at - 3] & 0xffff, 62);
    assert_eq!(
        c.len(),
        consts(&vs).len() + 4,
        "new constants 0, 1, 3 and the mask"
    );
}

#[test]
fn two_slots_take_eight_ids_and_signed_indices_are_cast() {
    let vs = vertex(0x10400, 0, true, &[&[0, 1, 2, 3, 4], &[5, 6, 7, 8]]);
    let plan = relay_plan(&vs, &SPV_PFB_FRAG, 1, 0, 16).unwrap();
    assert_eq!(
        plan,
        RelayPlan {
            location: 3,
            slots: 2,
            sites: 9
        }
    );
    let o = relay_vertex(&vs, 1, 0, &plan).unwrap();
    check(&o);
    let v = new_var(&o, vs[3], 3);
    let (_, ty, _) = var_type(&o, v);
    let list = insts(&o);
    let arr = list
        .iter()
        .find(|x| x[0] & 0xffff == 28 && x[1] == ty)
        .unwrap();
    let c = consts(&o);
    assert_eq!(c[&arr[3]], 2, "uvec4[2]");
    let v4 = list
        .iter()
        .find(|x| x[0] & 0xffff == 23 && x[1] == arr[2])
        .unwrap();
    let u = list
        .iter()
        .find(|x| x[0] & 0xffff == 21 && x[1] == v4[2])
        .unwrap();
    assert_eq!((u[2], u[3], v4[3]), (32, 0, 4), "a new u32 and uvec4");
    assert!(u[1] >= vs[3]);
    assert_eq!(count_op(&o, 128), 8, "the ninth read is not relayed");
    assert_eq!(count_op(&o, 124), 8, "signed indices bit-cast");
    let slots: Vec<(u32, u32)> = list
        .iter()
        .filter(|x| x[0] & 0xffff == 65 && x[3] == v)
        .map(|x| (c[&x[4]], c[&x[5]]))
        .collect();
    let want: Vec<(u32, u32)> = (0..8).map(|k| (k / 4, k % 4)).collect();
    assert_eq!(slots, want);
    assert_eq!(count_op(&o, 62), 9);
}

#[test]
fn geometry_tessellation_and_no_read_are_refused() {
    let plan = RelayPlan {
        location: 3,
        slots: 1,
        sites: 1,
    };
    for model in [1, 2, 3] {
        assert_eq!(
            relay_vertex(&vertex(0x10300, model, false, &[&[0]]), 1, 0, &plan).unwrap_err(),
            "relay: geometry and tessellation stages are not relayed"
        );
    }
    let vs = vertex(0x10300, 0, false, &[&[0]]);
    assert_eq!(
        relay_vertex(&vs, 5, 0, &plan).unwrap_err(),
        "relay: no texture pool read"
    );
    assert_eq!(
        relay_vertex(&SPV_PFB_FRAG, 1, 0, &plan).unwrap_err(),
        "relay: not a vertex stage"
    );
    assert_eq!(
        relay_vertex(&[1, 2], 1, 0, &plan).unwrap_err(),
        "not SPIR-V"
    );
    let three = RelayPlan { slots: 3, ..plan };
    assert_eq!(
        relay_vertex(&vs, 1, 0, &three).unwrap_err(),
        "relay: 1 or 2 slots"
    );
    assert_eq!(
        relay_pixel(&vs, &args(1, 0), &plan).unwrap_err(),
        "relay: not a pixel stage"
    );
}

/// The words pool_fb gives the bitmap buffer in SPV_PFB_FRAG (it has a u32, a bool and a StorageBuffer u32 pointer):
/// its decorations and its types and variable.
fn buffer_words() -> [Vec<u32>; 2] {
    let b = SPV_PFB_FRAG[3];
    [
        vec![
            (4 << 16) | 71,
            b,
            6,
            4,
            (3 << 16) | 71,
            b + 1,
            2,
            (5 << 16) | 72,
            b + 1,
            0,
            35,
            0,
            (4 << 16) | 71,
            b + 3,
            34,
            2,
            (4 << 16) | 71,
            b + 3,
            33,
            0,
        ],
        vec![
            (3 << 16) | 29,
            b,
            6,
            (3 << 16) | 30,
            b + 1,
            b,
            (4 << 16) | 32,
            b + 2,
            12,
            b + 1,
            (4 << 16) | 59,
            b + 2,
            b + 3,
            12,
        ],
    ]
}

/// Checks the relay input of pixel module `o` made from `w`: Location 3, an Input, loaded right after the entry
/// point's variables, and `4 * slots` branch-free atomics.
fn check_pixel(w: &[u32], o: &[u32], slots: u32, own: usize) {
    check(o);
    let v = new_var(o, w[3], 3);
    let (_, ty, sc) = var_type(o, v);
    assert_eq!(sc, 1, "an Input");
    let list = insts(o);
    let k = list
        .iter()
        .rposition(|x| x[0] & 0xffff == 59 && x[3] == 7)
        .unwrap();
    assert_eq!(
        list[k + 1][..4],
        [(4 << 16) | 61, ty, list[k + 1][2], v],
        "loaded after the variables"
    );
    let n = 4 * slots as usize;
    assert_eq!(count_op(o, 241), own + n, "an atomic OR per relayed ID");
    assert_eq!(count_op(o, 169), n, "a select per ID");
    assert_eq!(count_op(o, 130), n);
    assert_eq!(count_op(o, 81) - count_op(w, 81), n);
    assert_eq!(
        count_op(o, 247) - count_op(w, 247),
        own,
        "no branch for the relay"
    );
    assert_eq!(count_op(o, 250) - count_op(w, 250), own);
    // the relay's code lies between the load and the first original instruction after the variables
    let relay: Vec<&[u32]> = list[k + 2..k + 2 + 10 * n].to_vec();
    let ops: Vec<u32> = relay[..10].iter().map(|x| x[0] & 0xffff).collect();
    assert_eq!(ops, [81, 130, 199, 196, 171, 169, 199, 194, 65, 241]);
    let atom = relay[9];
    assert_eq!(
        (atom[3], atom[6]),
        (relay[8][2], relay[5][2]),
        "the select's bit on the chain's word"
    );
    assert_eq!(relay[8][3], w[3] + 3, "a word of the bitmap buffer");
    for x in &relay {
        assert_ne!(x[0] & 0xffff, 247);
    }
}

#[test]
fn the_pixel_module_sets_the_relayed_bits() {
    let plan = RelayPlan {
        location: 3,
        slots: 1,
        sites: 4,
    };
    let x = relay_pixel(&SPV_PFB_FRAG, &args(1, PN_PSO_PFB_EARLY), &plan).unwrap();
    assert_eq!((x.sites, x.early), (3 + 4, 1));
    check_pixel(&SPV_PFB_FRAG, &x.words, 1, 3);
    let pf = pool_fb(&SPV_PFB_FRAG, &args(1, PN_PSO_PFB_EARLY))
        .unwrap()
        .unwrap();
    for b in buffer_words() {
        assert!(
            has(&pf.words, &b) && has(&x.words, &b),
            "the buffer as pool_fb makes it"
        );
    }
    assert_eq!(
        count_op(&x.words, 16),
        count_op(&pf.words, 16),
        "EarlyFragmentTests as pool_fb"
    );
    let late = relay_pixel(&SPV_PFB_FRAG, &args(1, 0), &plan).unwrap();
    assert_eq!(late.early, 0);

    // no pool read of its own: the buffer all the same, early as for a module with reads
    assert_eq!(pool_fb(&SPV_PFB_FRAG, &args(5, PN_PSO_PFB_EARLY)), Ok(None));
    let x = relay_pixel(&SPV_PFB_FRAG, &args(5, PN_PSO_PFB_EARLY), &plan).unwrap();
    assert_eq!((x.sites, x.early), (4, 1));
    check_pixel(&SPV_PFB_FRAG, &x.words, 1, 0);
    for b in buffer_words() {
        assert!(has(&x.words, &b));
    }

    // two slots, SPIR-V 1.4: the buffer and the input both in the interface
    let mut w14 = SPV_PFB_FRAG.to_vec();
    w14[1] = 0x10400;
    let two = RelayPlan { slots: 2, ..plan };
    let x = relay_pixel(&w14, &args(1, PN_PSO_PFB_EARLY), &two).unwrap();
    assert_eq!((x.sites, x.early), (3 + 8, 1));
    check_pixel(&w14, &x.words, 2, 3);
    let b = SPV_PFB_FRAG[3];
    let ep = insts(&x.words)
        .into_iter()
        .find(|x| x[0] & 0xffff == 15)
        .unwrap();
    assert!(
        interface(ep).contains(&(b + 3)),
        "the buffer in the 1.4 interface"
    );
}

fn plan_c(vs: &[u32], fs: &[u32], max: u32) -> (bool, [u32; 3]) {
    let mut o = [9u32; 3];
    let [a, b, c] = &mut o;
    // SAFETY: the slices and the three outputs are live for the call.
    let r = unsafe {
        pn_pso_relay_plan(
            vs.as_ptr(),
            vs.len(),
            fs.as_ptr(),
            fs.len(),
            1,
            0,
            max,
            a,
            b,
            c,
        )
    };
    (r, o)
}

#[test]
fn c_abi() {
    let vs = vertex(0x10300, 0, false, &[&[0, 1, 2, 3, 4]]);
    assert_eq!(plan_c(&vs, &SPV_PFB_FRAG, 16), (true, [3, 2, 5]));
    assert_eq!(plan_c(&vs, &SPV_PFB_FRAG, 4), (false, [0, 0, 0]));
    // SAFETY: null modules are refused before anything is read; the outputs may be null.
    let r = unsafe {
        pn_pso_relay_plan(
            core::ptr::null(),
            0,
            vs.as_ptr(),
            vs.len(),
            1,
            0,
            16,
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            core::ptr::null_mut(),
        )
    };
    assert!(!r);

    let plan = relay_plan(&vs, &SPV_PFB_FRAG, 1, 0, 16).unwrap();
    let want = relay_vertex(&vs, 1, 0, &plan).unwrap();
    let mut err = [b'x' as core::ffi::c_char; 16];
    let vcall = |w: &[u32], out: &mut [u32], n: &mut usize, err: &mut [core::ffi::c_char]| {
        // SAFETY: every pointer comes from a live slice or reference of the stated length.
        unsafe {
            pn_pso_relay_vertex(
                w.as_ptr(),
                w.len(),
                1,
                0,
                3,
                2,
                if out.is_empty() {
                    core::ptr::null_mut()
                } else {
                    out.as_mut_ptr()
                },
                out.len(),
                n,
                err.as_mut_ptr(),
                err.len(),
            )
        }
    };
    let mut n = 0usize;
    assert_eq!(vcall(&vs, &mut [], &mut n, &mut err), -2);
    assert_eq!((n, err[0]), (want.len(), 0));
    let mut out = vec![0u32; n];
    assert_eq!(vcall(&vs, &mut out, &mut n, &mut err), 1);
    assert_eq!(out, want);
    let geo = vertex(0x10300, 3, false, &[&[0]]);
    assert_eq!(vcall(&geo, &mut out, &mut n, &mut err), -3);
    let text: Vec<u8> = err.iter().map(|&c| c.to_ne_bytes()[0]).collect();
    assert_eq!(&text, b"relay: geometry\0");

    let want = relay_pixel(&SPV_PFB_FRAG, &args(1, PN_PSO_PFB_EARLY), &plan).unwrap();
    let (mut s, mut e) = (-1i32, -1i32);
    let pcall = |w: &[u32],
                 out: &mut [u32],
                 n: &mut usize,
                 s: &mut i32,
                 e: &mut i32,
                 err: &mut [core::ffi::c_char]| {
        // SAFETY: every pointer comes from a live slice or reference of the stated length.
        unsafe {
            pn_pso_relay_pixel(
                w.as_ptr(),
                w.len(),
                1,
                0,
                2,
                0,
                PN_PSO_PFB_EARLY,
                1,
                3,
                2,
                if out.is_empty() {
                    core::ptr::null_mut()
                } else {
                    out.as_mut_ptr()
                },
                out.len(),
                n,
                s,
                e,
                err.as_mut_ptr(),
                err.len(),
            )
        }
    };
    assert_eq!(
        pcall(&SPV_PFB_FRAG, &mut [], &mut n, &mut s, &mut e, &mut err),
        -2
    );
    assert_eq!(n, want.words.len());
    let mut out = vec![0u32; n];
    assert_eq!(
        pcall(&SPV_PFB_FRAG, &mut out, &mut n, &mut s, &mut e, &mut err),
        1
    );
    assert_eq!((out, s, e), (want.words, 11, 1));
    assert_eq!(
        pcall(&vs, &mut [0; 4], &mut n, &mut s, &mut e, &mut err),
        -3
    );
    assert_eq!((s, e), (0, 0));
    // SAFETY: a null `w` is refused before anything is read or written.
    let r = unsafe {
        pn_pso_relay_pixel(
            core::ptr::null(),
            0,
            1,
            0,
            2,
            0,
            0,
            1,
            3,
            1,
            core::ptr::null_mut(),
            0,
            &mut n,
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            0,
        )
    };
    assert_eq!(r, -1);
}

#[test]
fn malformed_words_are_refused_not_panicked_on() {
    let plan = RelayPlan {
        location: 3,
        slots: 2,
        sites: 8,
    };
    for base in [
        vertex(0x10300, 0, false, &[&[0, 1, 0], &[0, 2]]),
        vertex(0x10400, 0, true, &[&[0, 1, 2, 3, 4]]),
        SPV_PFB_FRAG.to_vec(),
    ] {
        for n in 0..base.len() {
            let _ = relay_plan(&base[..n], &base, 1, 0, 16);
            let _ = relay_plan(&base, &base[..n], 1, 0, 16);
            let _ = relay_vertex(&base[..n], 1, 0, &plan);
            let _ = relay_pixel(&base[..n], &args(1, PN_PSO_PFB_EARLY), &plan);
        }
        for k in 1..base.len() {
            for v in [
                0,
                1,
                30,
                0xffff_ffff,
                (1 << 16) | 248,
                (5 << 16) | 65,
                (5 << 16) | 72,
            ] {
                if k == 3 && v > 0x1000 {
                    continue;
                }
                let mut w = base.clone();
                w[k] = v;
                let _ = relay_plan(&w, &w, 1, 0, 16);
                if let Ok(o) = relay_vertex(&w, 1, 0, &plan) {
                    insts(&o);
                }
                if let Ok(o) = relay_pixel(&w, &args(1, PN_PSO_PFB_EARLY), &plan) {
                    insts(&o.words);
                }
            }
        }
    }
}

fn fnv(h: &mut u64, x: u32) {
    *h = (*h ^ u64::from(x)).wrapping_mul(0x0100_0000_01b3);
}

#[test]
fn pool_fb_outputs_are_unchanged() {
    // the hash of pool_fb's outputs taken before the relay was added
    let mut vs_frag = SPV_PFB_FRAG.to_vec();
    vs_frag[29] = 0; // the entry point's model: Vertex
    let inputs = [
        SPV_PFB_FRAG.to_vec(),
        vs_frag,
        vertex(0x10300, 0, false, &[&[0, 1, 0], &[0, 2]]),
        vertex(0x10400, 0, true, &[&[0, 1, 2, 3, 4], &[5, 6, 7, 8]]),
        vertex(0x10000, 4, false, &[&[3]]),
    ];
    let (mut h, mut rewritten) = (0xcbf2_9ce4_8422_2325u64, 0);
    for w in &inputs {
        for set in [1, 5] {
            for flags in 0..4 {
                match pool_fb(w, &args(set, flags)) {
                    Ok(Some(o)) => {
                        rewritten += 1;
                        o.words.iter().for_each(|&x| fnv(&mut h, x));
                        fnv(&mut h, o.sites as u32);
                        fnv(&mut h, o.early as u32);
                    }
                    Ok(None) => fnv(&mut h, 7),
                    Err(e) => e.bytes().for_each(|b| fnv(&mut h, u32::from(b))),
                }
            }
        }
    }
    assert_eq!(rewritten, 14);
    assert_eq!(h, 8723937401556926549);
}

// SPV_PFB_FRAG of pool_fb_tests.rs (engine/host/tests/t_android_spvpatch.c, glslangValidator -V --target-env
// vulkan1.1): a pixel shader that reads the pool three times at an index from a storage buffer, its input `idx` a flat
// uint at Location 0.
const SPV_PFB_FRAG: [u32; 650] = [
    0x07230203, 0x00010300, 0x0008000b, 0x0000006b, 0x00000000, 0x00020011, 0x00000001, 0x00020011,
    0x000014b5, 0x00020011, 0x000014bb, 0x0008000a, 0x5f565053, 0x5f545845, 0x63736564, 0x74706972,
    0x695f726f, 0x7865646e, 0x00676e69, 0x0006000b, 0x00000001, 0x4c534c47, 0x6474732e, 0x3035342e,
    0x00000000, 0x0003000e, 0x00000000, 0x00000001, 0x0007000f, 0x00000004, 0x00000004, 0x6e69616d,
    0x00000000, 0x00000010, 0x0000005e, 0x00030010, 0x00000004, 0x00000007, 0x00030003, 0x00000002,
    0x000001c2, 0x00080004, 0x455f4c47, 0x6e5f5458, 0x6e756e6f, 0x726f6669, 0x75715f6d, 0x66696c61,
    0x00726569, 0x00040005, 0x00000004, 0x6e69616d, 0x00000000, 0x00030005, 0x00000008, 0x00006468,
    0x00030005, 0x0000000a, 0x00000052, 0x00040006, 0x0000000a, 0x00000000, 0x00000068, 0x00030005,
    0x0000000c, 0x00636572, 0x00030005, 0x00000010, 0x00786469, 0x00030005, 0x00000016, 0x00000074,
    0x00030005, 0x0000001e, 0x00000061, 0x00040005, 0x00000023, 0x6c6f6f70, 0x00000000, 0x00040005,
    0x0000002d, 0x706d6173, 0x00000000, 0x00030005, 0x00000044, 0x00000069, 0x00030005, 0x0000005e,
    0x00000063, 0x00040047, 0x00000009, 0x00000006, 0x00000004, 0x00030047, 0x0000000a, 0x00000002,
    0x00040048, 0x0000000a, 0x00000000, 0x00000018, 0x00050048, 0x0000000a, 0x00000000, 0x00000023,
    0x00000000, 0x00030047, 0x0000000c, 0x00000018, 0x00040047, 0x0000000c, 0x00000021, 0x00000000,
    0x00040047, 0x0000000c, 0x00000022, 0x00000000, 0x00030047, 0x00000010, 0x0000000e, 0x00040047,
    0x00000010, 0x0000001e, 0x00000000, 0x00040047, 0x00000023, 0x00000021, 0x00000000, 0x00040047,
    0x00000023, 0x00000022, 0x00000001, 0x00030047, 0x00000025, 0x000014b4, 0x00030047, 0x00000027,
    0x000014b4, 0x00030047, 0x00000028, 0x000014b4, 0x00040047, 0x0000002d, 0x00000021, 0x00000001,
    0x00040047, 0x0000002d, 0x00000022, 0x00000001, 0x00030047, 0x00000038, 0x000014b4, 0x00030047,
    0x00000039, 0x000014b4, 0x00030047, 0x0000003a, 0x000014b4, 0x00030047, 0x00000052, 0x000014b4,
    0x00030047, 0x00000053, 0x000014b4, 0x00030047, 0x00000054, 0x000014b4, 0x00040047, 0x0000005e,
    0x0000001e, 0x00000000, 0x00020013, 0x00000002, 0x00030021, 0x00000003, 0x00000002, 0x00040015,
    0x00000006, 0x00000020, 0x00000000, 0x00040020, 0x00000007, 0x00000007, 0x00000006, 0x0003001d,
    0x00000009, 0x00000006, 0x0003001e, 0x0000000a, 0x00000009, 0x00040020, 0x0000000b, 0x0000000c,
    0x0000000a, 0x0004003b, 0x0000000b, 0x0000000c, 0x0000000c, 0x00040015, 0x0000000d, 0x00000020,
    0x00000001, 0x0004002b, 0x0000000d, 0x0000000e, 0x00000000, 0x00040020, 0x0000000f, 0x00000001,
    0x00000006, 0x0004003b, 0x0000000f, 0x00000010, 0x00000001, 0x00040020, 0x00000012, 0x0000000c,
    0x00000006, 0x00040020, 0x00000015, 0x00000007, 0x0000000d, 0x0004002b, 0x00000006, 0x00000018,
    0x000fffff, 0x00030016, 0x0000001b, 0x00000020, 0x00040017, 0x0000001c, 0x0000001b, 0x00000004,
    0x00040020, 0x0000001d, 0x00000007, 0x0000001c, 0x00090019, 0x0000001f, 0x0000001b, 0x00000001,
    0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x00000000, 0x0004002b, 0x00000006, 0x00000020,
    0x00100000, 0x0004001c, 0x00000021, 0x0000001f, 0x00000020, 0x00040020, 0x00000022, 0x00000000,
    0x00000021, 0x0004003b, 0x00000022, 0x00000023, 0x00000000, 0x00040020, 0x00000026, 0x00000000,
    0x0000001f, 0x0002001a, 0x00000029, 0x0004002b, 0x00000006, 0x0000002a, 0x00001000, 0x0004001c,
    0x0000002b, 0x00000029, 0x0000002a, 0x00040020, 0x0000002c, 0x00000000, 0x0000002b, 0x0004003b,
    0x0000002c, 0x0000002d, 0x00000000, 0x00040020, 0x0000002e, 0x00000000, 0x00000029, 0x0003001b,
    0x00000031, 0x0000001f, 0x00040017, 0x00000033, 0x0000001b, 0x00000002, 0x0004002b, 0x0000001b,
    0x00000034, 0x3f000000, 0x0005002c, 0x00000033, 0x00000035, 0x00000034, 0x00000034, 0x0004002b,
    0x0000000d, 0x0000003b, 0x00000001, 0x0004002b, 0x0000001b, 0x0000003f, 0x3e800000, 0x0005002c,
    0x00000033, 0x00000040, 0x0000003f, 0x0000003f, 0x00020014, 0x0000004d, 0x00040020, 0x0000005d,
    0x00000003, 0x0000001c, 0x0004003b, 0x0000005d, 0x0000005e, 0x00000003, 0x0004002b, 0x00000006,
    0x00000060, 0x00000003, 0x0004002b, 0x0000001b, 0x00000068, 0x40000000, 0x00050036, 0x00000002,
    0x00000004, 0x00000000, 0x00000003, 0x000200f8, 0x00000005, 0x0004003b, 0x00000007, 0x00000008,
    0x00000007, 0x0004003b, 0x00000015, 0x00000016, 0x00000007, 0x0004003b, 0x0000001d, 0x0000001e,
    0x00000007, 0x0004003b, 0x00000015, 0x00000044, 0x00000007, 0x0004003b, 0x0000001d, 0x00000062,
    0x00000007, 0x0004003d, 0x00000006, 0x00000011, 0x00000010, 0x00060041, 0x00000012, 0x00000013,
    0x0000000c, 0x0000000e, 0x00000011, 0x0004003d, 0x00000006, 0x00000014, 0x00000013, 0x0003003e,
    0x00000008, 0x00000014, 0x0004003d, 0x00000006, 0x00000017, 0x00000008, 0x000500c7, 0x00000006,
    0x00000019, 0x00000017, 0x00000018, 0x0004007c, 0x0000000d, 0x0000001a, 0x00000019, 0x0003003e,
    0x00000016, 0x0000001a, 0x0004003d, 0x0000000d, 0x00000024, 0x00000016, 0x00040053, 0x0000000d,
    0x00000025, 0x00000024, 0x00050041, 0x00000026, 0x00000027, 0x00000023, 0x00000025, 0x0004003d,
    0x0000001f, 0x00000028, 0x00000027, 0x00050041, 0x0000002e, 0x0000002f, 0x0000002d, 0x0000000e,
    0x0004003d, 0x00000029, 0x00000030, 0x0000002f, 0x00050056, 0x00000031, 0x00000032, 0x00000028,
    0x00000030, 0x00050057, 0x0000001c, 0x00000036, 0x00000032, 0x00000035, 0x0003003e, 0x0000001e,
    0x00000036, 0x0004003d, 0x0000000d, 0x00000037, 0x00000016, 0x00040053, 0x0000000d, 0x00000038,
    0x00000037, 0x00050041, 0x00000026, 0x00000039, 0x00000023, 0x00000038, 0x0004003d, 0x0000001f,
    0x0000003a, 0x00000039, 0x00050041, 0x0000002e, 0x0000003c, 0x0000002d, 0x0000003b, 0x0004003d,
    0x00000029, 0x0000003d, 0x0000003c, 0x00050056, 0x00000031, 0x0000003e, 0x0000003a, 0x0000003d,
    0x00050057, 0x0000001c, 0x00000041, 0x0000003e, 0x00000040, 0x0004003d, 0x0000001c, 0x00000042,
    0x0000001e, 0x00050081, 0x0000001c, 0x00000043, 0x00000042, 0x00000041, 0x0003003e, 0x0000001e,
    0x00000043, 0x0003003e, 0x00000044, 0x0000000e, 0x000200f9, 0x00000045, 0x000200f8, 0x00000045,
    0x000400f6, 0x00000047, 0x00000048, 0x00000000, 0x000200f9, 0x00000049, 0x000200f8, 0x00000049,
    0x0004003d, 0x0000000d, 0x0000004a, 0x00000044, 0x0004003d, 0x00000006, 0x0000004b, 0x00000010,
    0x0004007c, 0x0000000d, 0x0000004c, 0x0000004b, 0x000500b1, 0x0000004d, 0x0000004e, 0x0000004a,
    0x0000004c, 0x000400fa, 0x0000004e, 0x00000046, 0x00000047, 0x000200f8, 0x00000046, 0x0004003d,
    0x0000000d, 0x0000004f, 0x00000016, 0x0004003d, 0x0000000d, 0x00000050, 0x00000044, 0x00050080,
    0x0000000d, 0x00000051, 0x0000004f, 0x00000050, 0x00040053, 0x0000000d, 0x00000052, 0x00000051,
    0x00050041, 0x00000026, 0x00000053, 0x00000023, 0x00000052, 0x0004003d, 0x0000001f, 0x00000054,
    0x00000053, 0x00050041, 0x0000002e, 0x00000055, 0x0000002d, 0x0000000e, 0x0004003d, 0x00000029,
    0x00000056, 0x00000055, 0x00050056, 0x00000031, 0x00000057, 0x00000054, 0x00000056, 0x00050057,
    0x0000001c, 0x00000058, 0x00000057, 0x00000035, 0x0004003d, 0x0000001c, 0x00000059, 0x0000001e,
    0x00050081, 0x0000001c, 0x0000005a, 0x00000059, 0x00000058, 0x0003003e, 0x0000001e, 0x0000005a,
    0x000200f9, 0x00000048, 0x000200f8, 0x00000048, 0x0004003d, 0x0000000d, 0x0000005b, 0x00000044,
    0x00050080, 0x0000000d, 0x0000005c, 0x0000005b, 0x0000003b, 0x0003003e, 0x00000044, 0x0000005c,
    0x000200f9, 0x00000045, 0x000200f8, 0x00000047, 0x0004003d, 0x00000006, 0x0000005f, 0x00000010,
    0x000500ac, 0x0000004d, 0x00000061, 0x0000005f, 0x00000060, 0x000300f7, 0x00000064, 0x00000000,
    0x000400fa, 0x00000061, 0x00000063, 0x00000066, 0x000200f8, 0x00000063, 0x0004003d, 0x0000001c,
    0x00000065, 0x0000001e, 0x0003003e, 0x00000062, 0x00000065, 0x000200f9, 0x00000064, 0x000200f8,
    0x00000066, 0x0004003d, 0x0000001c, 0x00000067, 0x0000001e, 0x0005008e, 0x0000001c, 0x00000069,
    0x00000067, 0x00000068, 0x0003003e, 0x00000062, 0x00000069, 0x000200f9, 0x00000064, 0x000200f8,
    0x00000064, 0x0004003d, 0x0000001c, 0x0000006a, 0x00000062, 0x0003003e, 0x0000005e, 0x0000006a,
    0x000100fd, 0x00010038,
];

#[test]
fn a_pixel_module_with_no_annotation_gets_its_decorations_before_its_types() {
    // `void main() {}` of a depth-only pass: no OpDecorate at all
    let mut w = vec![0x0723_0203, 0x0001_0000, 0, 10, 0];
    w.extend(ins(17, &[1])); // OpCapability Shader
    w.extend(ins(14, &[0, 1])); // OpMemoryModel Logical GLSL450
    w.extend(ins(15, &[4, 3, 0x6e69_616d, 0])); // OpEntryPoint Fragment %3 "main"
    w.extend(ins(16, &[3, 7])); // OpExecutionMode %3 OriginUpperLeft
    w.extend(ins(19, &[1])); // %1 = OpTypeVoid
    w.extend(ins(33, &[2, 1])); // %2 = OpTypeFunction %1
    w.extend(ins(54, &[1, 3, 0, 2])); // %3 = OpFunction
    w.extend(ins(248, &[4])); // OpLabel %4
    w.extend(ins(253, &[])); // OpReturn
    w.extend(ins(56, &[])); // OpFunctionEnd
    let plan = RelayPlan {
        location: 0,
        slots: 1,
        sites: 1,
    };
    let x = relay_pixel(&w, &args(1, 0), &plan).unwrap();
    check(&x.words);
    let list = insts(&x.words);
    let first_type = list.iter().position(|i| i[0] & 0xffff == 19).unwrap();
    let last_deco = list
        .iter()
        .rposition(|i| matches!(i[0] & 0xffff, 71 | 72))
        .unwrap();
    assert!(last_deco < first_type, "decorations before the first type");
}
