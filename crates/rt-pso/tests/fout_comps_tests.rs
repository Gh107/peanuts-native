// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// fout_comps on a small pixel module: per-component stores, a whole-variable store and a Component decoration.

use rt_pso::fout_comps;

mod modules;

/// A pixel module with one vec4 Output at Location 0 (%8); `stores` (chain index constant ids 6 = 2, 7 = 3) become
/// OpAccessChain + OpStore, `whole` adds an OpStore of the whole variable, `component` a Component 2 decoration.
fn module(stores: &[u32], whole: bool, component: bool) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0000, 0, 30, 0, (4 << 16) | 71, 8, 30, 0];
    if component {
        w.extend([(4 << 16) | 71, 8, 31, 2]);
    }
    w.extend([
        (3 << 16) | 22,
        1,
        32,
        (4 << 16) | 23,
        2,
        1,
        4,
        (4 << 16) | 32,
        3,
        3,
        2,
        (4 << 16) | 32,
        4,
        3,
        1,
    ]);
    w.extend([
        (4 << 16) | 21,
        5,
        32,
        1,
        (4 << 16) | 43,
        5,
        6,
        2,
        (4 << 16) | 43,
        5,
        7,
        3,
        (4 << 16) | 43,
        1,
        11,
        0x3f80_0000,
    ]);
    w.extend([
        (4 << 16) | 59,
        3,
        8,
        3,
        (2 << 16) | 19,
        12,
        (3 << 16) | 33,
        13,
        12,
        (5 << 16) | 54,
        12,
        14,
        0,
        13,
        (2 << 16) | 248,
        15,
    ]);
    for (k, &c) in stores.iter().enumerate() {
        let p = 20 + k as u32;
        w.extend([(5 << 16) | 65, 4, p, 8, c, (3 << 16) | 62, p, 11]);
    }
    if whole {
        w.extend([(3 << 16) | 46, 2, 25]); // an OpConstantNull vec4: as an id it only needs to exist
        w.extend([(3 << 16) | 62, 8, 25]);
    }
    w.extend([(1 << 16) | 253, (1 << 16) | 56]);
    w
}

#[test]
fn per_component_stores_set_their_bits() {
    assert_eq!(
        fout_comps(&module(&[6, 7], false, false)).unwrap(),
        [0xc, 0, 0, 0, 0, 0, 0, 0]
    );
    assert_eq!(fout_comps(&module(&[6], false, false)).unwrap()[0], 0x4);
}

#[test]
fn a_whole_store_writes_all_four() {
    assert_eq!(fout_comps(&module(&[], true, false)).unwrap()[0], 0xf);
}

#[test]
fn a_component_range_past_the_location_is_not_read() {
    assert!(fout_comps(&module(&[6], false, true)).is_none());
    assert!(fout_comps(&[0, 1, 2]).is_none());
}

#[test]
fn a_cut_instruction_or_a_late_location_is_safe() {
    let mut m = module(&[6], false, false);
    let n = m.len();
    m[n - 1] = (5 << 16) | 56;
    assert!(fout_comps(&m).is_none(), "an instruction past the end");
    let mut m = module(&[6], false, false);
    let n = m.len();
    m.splice(n - 2..n - 2, [(4 << 16) | 71, 8, 30, 12]); // Location 12 on %8, after its variable
    assert_eq!(fout_comps(&m).unwrap(), [0; 8]);
}

#[test]
fn conservative_masks_and_independent_locations() {
    let mut init = module(&[], false, false);
    let var = init.iter().position(|&op| op == (4 << 16) | 59).unwrap();
    init[var] = (5 << 16) | 59;
    init.insert(var + 4, 25);
    assert_eq!(fout_comps(&init).unwrap()[0], 0xf);
    assert_eq!(fout_comps(&module(&[15], false, false)).unwrap()[0], 0xf);

    let mut short = module(&[7], false, false);
    let vec_ty = short.iter().position(|&op| op == (4 << 16) | 23).unwrap();
    short[vec_ty + 3] = 3;
    assert_eq!(fout_comps(&short).unwrap()[0], 7);

    let mut two = module(&[6], false, false);
    two.splice(
        var..var,
        [
            (4 << 16) | 23,
            16,
            1,
            2,
            (4 << 16) | 32,
            17,
            3,
            16,
            (4 << 16) | 59,
            17,
            18,
            3,
        ],
    );
    two.splice(5..5, [(4 << 16) | 71, 18, 30, 1]);
    two.splice(two.len() - 2..two.len() - 2, [(3 << 16) | 62, 18, 25]);
    assert_eq!(fout_comps(&two).unwrap()[..2], [4, 3]);
}

#[test]
fn dual_source_outputs_keep_the_width_of_each_variable() {
    let mut m = module(&[7], false, false);
    // %8 writes alpha. %18 is a scalar at the same location, with Index 1.
    m.splice(5..5, [(4 << 16) | 71, 18, 30, 0, (4 << 16) | 71, 18, 32, 1]);
    let var = m.iter().position(|&op| op == (4 << 16) | 59).unwrap();
    m.splice(var + 4..var + 4, [(4 << 16) | 59, 4, 18, 3]);
    assert_eq!(fout_comps(&m).unwrap()[0], 0b1000);
    m.splice(m.len() - 2..m.len() - 2, [(3 << 16) | 62, 18, 11]);
    assert_eq!(fout_comps(&m).unwrap()[0], 0b1001);
    m[var..var + 8].rotate_left(4);
    assert_eq!(fout_comps(&m).unwrap()[0], 0b1001);
}

#[test]
fn narrow_colours_keep_their_components() {
    let mut m = module(&[6], false, false);
    let float = m.iter().position(|&op| op == (3 << 16) | 22).unwrap();
    m[float + 2] = 16;
    let one = m.iter().position(|&word| word == 0x3f80_0000).unwrap();
    m[one] = 0x3c00; // 1.0h
    m[1] = 0x0001_0300;
    m.splice(
        5..5,
        [
            (2 << 16) | 17,
            1, // Shader
            (2 << 16) | 17,
            9, // Float16
            (2 << 16) | 17,
            4436, // StorageInputOutput16
            (3 << 16) | 14,
            0,
            1,
            (6 << 16) | 15,
            4,
            14,
            0x6e69_616d,
            0,
            8,
            (3 << 16) | 16,
            14,
            7,
        ],
    );
    modules::validate(&m, "vulkan1.1");
    assert_eq!(fout_comps(&m).unwrap()[0], 4);
}

#[test]
fn arrays_and_blocks_can_cover_multiple_locations() {
    let mut m = module(&[6], false, false);
    let var = m.iter().position(|&op| op == (4 << 16) | 59).unwrap();
    // An array of three vec4s. Store to the final component of element 2.
    let chain = m.iter().position(|&op| op == (5 << 16) | 65).unwrap();
    m[chain] = (6 << 16) | 65;
    m.insert(chain + 5, 7);
    m[var + 1] = 17;
    m.splice(
        var..var,
        [(4 << 16) | 28, 16, 2, 7, (4 << 16) | 32, 17, 3, 16],
    );
    assert!(fout_comps(&m).is_none());

    let mut block = module(&[], false, false);
    block[var + 1] = 17;
    block.splice(var..var, [(3 << 16) | 30, 16, 2, (4 << 16) | 32, 17, 3, 16]);
    block.splice(5..9, [(3 << 16) | 71, 16, 2, (5 << 16) | 72, 16, 0, 30, 0]);
    assert!(fout_comps(&block).is_none());
    let mut input = module(&[7], false, false);
    input.splice(5..5, [(5 << 16) | 72, 16, 0, 30, 0]);
    assert_eq!(fout_comps(&input).unwrap()[0], 8);
}

#[test]
fn split_outputs_shift_component_stores_and_union_their_masks() {
    let mut m = module(&[6], false, true);
    let vec_ty = m.iter().position(|&op| op == (4 << 16) | 23).unwrap();
    m[vec_ty + 3] = 2; // vec2 at Component 2
    let index = m.iter().position(|&op| op == (4 << 16) | 43).unwrap();
    m[index + 3] = 1; // %6 selects alpha
    let var = m.iter().position(|&op| op == (4 << 16) | 59).unwrap();
    m.splice(var..var, [4 << 16 | 59, 4, 18, 3]); // scalar red
    m.splice(
        5..5,
        [
            2 << 16 | 17,
            1,
            3 << 16 | 14,
            0,
            1,
            7 << 16 | 15,
            4,
            14,
            0x6e69_616d,
            0,
            8,
            18,
            3 << 16 | 16,
            14,
            7,
            4 << 16 | 71,
            18,
            30,
            0,
        ],
    );
    modules::validate(&m, "vulkan1.1");
    assert_eq!(fout_comps(&m).unwrap()[0], 0b1000);
    m.splice(m.len() - 2..m.len() - 2, [3 << 16 | 62, 18, 11]);
    modules::validate(&m, "vulkan1.1");
    assert_eq!(fout_comps(&m).unwrap()[0], 0b1001);
    let chain = m.iter().position(|&op| op == (5 << 16) | 65).unwrap();
    m[chain + 4] = 15; // unknown index covers the vec2, never green
    assert_eq!(fout_comps(&m).unwrap()[0], 0b1101);
}

#[test]
fn grouped_output_offsets_keep_the_full_mask_fallback() {
    let mut m = module(&[], true, false);
    m.splice(
        5..5,
        [
            2 << 16 | 73,
            19,
            4 << 16 | 71,
            19,
            31,
            2,
            3 << 16 | 74,
            19,
            8,
        ],
    );
    assert!(fout_comps(&m).is_none());
}
