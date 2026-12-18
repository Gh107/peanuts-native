// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// NoContraction on a vertex-pipeline module's float arithmetic: every multiply, add and GLSL Fma result gets it once,
// before the first type; a pixel shader, a module already done and one without arithmetic are left alone.

use rt_pso::precise_pos;

const CAP: [u32; 2] = [2 << 16 | 17, 1]; // OpCapability Shader
const GLSL: [u32; 6] = [6 << 16 | 11, 9, 0x4c53_4c47, 0x6474_732e, 0x3035_342e, 0]; // %9 = OpExtInstImport "GLSL.std.450"
const VERT: [u32; 4] = [4 << 16 | 15, 0, 1, 0x6e69_616d]; // OpEntryPoint Vertex %1
const FRAG: [u32; 4] = [4 << 16 | 15, 4, 1, 0x6e69_616d]; // OpEntryPoint Fragment %1
const TYPE: [u32; 3] = [3 << 16 | 22, 2, 32]; // %2 = OpTypeFloat 32
const MUL: [u32; 5] = [5 << 16 | 133, 2, 20, 30, 31]; // %20 = OpFMul
const ADD: [u32; 5] = [5 << 16 | 129, 2, 21, 20, 32]; // %21 = OpFAdd
const FMA: [u32; 8] = [8 << 16 | 12, 2, 22, 9, 50, 30, 31, 32]; // %22 = OpExtInst Fma
const MAX: [u32; 7] = [7 << 16 | 12, 2, 23, 9, 40, 30, 31]; // %23 = OpExtInst FMax (no decoration)

fn module(body: &[&[u32]]) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 40, 0];
    for &ins in body {
        w.extend_from_slice(ins);
    }
    w
}

fn nc(id: u32) -> [u32; 3] {
    [3 << 16 | 71, id, 42]
}

#[test]
fn a_vertex_module_takes_no_contraction_on_each_multiply_add_and_fma_before_its_first_type() {
    let w = module(&[&CAP, &GLSL, &VERT, &TYPE, &MUL, &ADD, &FMA, &MAX]);
    let o = precise_pos(&w).expect("rewritten");
    assert_eq!(o, module(&[&CAP, &GLSL, &VERT, &nc(20), &nc(21), &nc(22), &TYPE, &MUL, &ADD, &FMA, &MAX]));
    assert_eq!(precise_pos(&o), None, "done once");
}

#[test]
fn only_the_results_without_it_are_given_it() {
    let w = module(&[&CAP, &GLSL, &VERT, &nc(21), &TYPE, &MUL, &ADD]);
    assert_eq!(precise_pos(&w).unwrap(), module(&[&CAP, &GLSL, &VERT, &nc(21), &nc(20), &TYPE, &MUL, &ADD]));
}

#[test]
fn a_pixel_shader_a_module_without_arithmetic_or_entry_and_broken_words_are_left_alone() {
    assert_eq!(precise_pos(&module(&[&CAP, &GLSL, &FRAG, &TYPE, &MUL])), None);
    assert_eq!(precise_pos(&module(&[&CAP, &GLSL, &VERT, &FRAG, &TYPE, &MUL])), None, "a pixel entry too");
    assert_eq!(precise_pos(&module(&[&CAP, &GLSL, &VERT, &TYPE, &MAX])), None);
    assert_eq!(precise_pos(&module(&[&CAP, &TYPE, &MUL])), None, "no entry point");
    let mut broken = module(&[&CAP, &VERT, &TYPE]);
    broken.push(9 << 16 | 133);
    assert_eq!(precise_pos(&broken), None);
}

#[test]
fn a_mesh_module_takes_it_on_dot_and_matrix_products_too() {
    let mesh = [4 << 16 | 15, 5365, 1, 0x6e69_616d]; // OpEntryPoint MeshEXT %1
    let dot = [5 << 16 | 148, 2, 24, 30, 31];
    let mtv = [5 << 16 | 145, 3, 25, 33, 34];
    let w = module(&[&CAP, &mesh, &TYPE, &dot, &mtv]);
    assert_eq!(precise_pos(&w).unwrap(), module(&[&CAP, &mesh, &nc(24), &nc(25), &TYPE, &dot, &mtv]));
}
