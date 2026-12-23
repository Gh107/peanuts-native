// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NoContraction on a vertex, tessellation or geometry shader's floating-point arithmetic (`DM_VK_PRECISE_POS`).
//!
//! A game may draw the same geometry with two programs, a depth-only pass and a colour pass whose depth test is
//! `EQUAL`, and rely on both computing the same position to the last bit. Maxwell does: `FMUL` and `FADD` round each,
//! and a fused form is the program's own `FFMA`. In SPIR-V a multiply and an add without NoContraction may become one
//! operation with one rounding, and which multiply a compiler fuses depends on the order of the operands. Super Mario
//! Odyssey's depth pass adds `c + (b + a)` and its ground's colour pass `(a + b) + c`, equal when every step rounds; on
//! Arm's driver the two depths differed over parts of the ground, `EQUAL` failed there and the colour pass left those
//! pixels unwritten. `Invariant` ([`crate::pos_invariant`]) does not bind the two: their expressions are not the same.
//!
//! Every arithmetic result is marked, not only what feeds the position: the position passes through local variables,
//! and the converted mesh modules are treated the same way (`engine/gfx/vk_android/vka_memu_spv.c` `fp_arith`). An
//! `Fma` of the guest is marked too, so it stays one fused operation.

use std::collections::HashSet;

const OP_EXT_INST_IMPORT: u32 = 11;
const OP_EXT_INST: u32 = 12;
const OP_FUNCTION: u32 = 54;
const OP_DECORATE: u32 = 71;
const OP_MEMBER_DECORATE: u32 = 72;
const DEC_NO_CONTRACTION: u32 = 42;
const GLSL_FMA: u32 = 50;
/// `GLSL.std.450`, NUL-terminated.
const GLSL_NAME: [u32; 4] = [0x4c53_4c47, 0x6474_732e, 0x3035_342e, 0];

/// OpFAdd, OpFSub, OpFMul, OpFDiv, OpFRem, OpFMod, the vector and matrix products and OpDot.
const fn arithmetic(op: u32) -> bool {
    matches!(op, 129 | 131 | 133 | 136 | 140 | 141 | 142..=148)
}

/// The module with NoContraction on each floating-point arithmetic result that lacks it and how many got one, or `None`
/// when there is none or the words are not a module.
pub fn precise_pos(w: &[u32]) -> Option<(Vec<u32>, usize)> {
    if w.len() < 5 || w[0] != 0x0723_0203 {
        return None;
    }
    let (mut glsl, mut at, mut functions) = (None, None, false);
    let mut marked = HashSet::new();
    let mut found = Vec::new();
    let mut i = 5;
    while i < w.len() {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if len == 0 || len > w.len() - i {
            return None;
        }
        let a = &w[i + 1..i + len];
        match (op, a) {
            (OP_EXT_INST_IMPORT, [id, name @ ..]) if *name == GLSL_NAME => glsl = Some(*id),
            (OP_FUNCTION, _) => functions = true,
            (OP_DECORATE | OP_MEMBER_DECORATE, _) if !functions => {
                at.get_or_insert(i);
                if let (OP_DECORATE, [id, DEC_NO_CONTRACTION]) = (op, a) {
                    marked.insert(*id);
                }
            }
            (OP_EXT_INST, [_, id, set, GLSL_FMA, ..]) if Some(*set) == glsl => found.push(*id),
            (_, [_, id, ..]) if arithmetic(op) => found.push(*id),
            _ => {}
        }
        i += len;
    }
    found.retain(|id| !marked.contains(id));
    // a module whose position matters has a decoration: its BuiltIn
    let at = at?;
    if found.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(w.len() + 3 * found.len());
    out.extend_from_slice(&w[..at]);
    for id in &found {
        out.extend_from_slice(&[3 << 16 | OP_DECORATE, *id, DEC_NO_CONTRACTION]);
    }
    out.extend_from_slice(&w[at..]);
    Some((out, found.len()))
}
