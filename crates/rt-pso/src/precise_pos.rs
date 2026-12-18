// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NoContraction on a vertex-pipeline module's float arithmetic (`DM_VK_PRECISE_POS`), as [`crate::precise_depth`]
//! does for a pixel shader's FragDepth.
//!
//! A game draws a depth-only pass and then the colour pass of the same geometry with an `EQUAL` depth test, each with
//! its own vertex shader that calculates the position with the same guest operations. A driver free to fuse a
//! multiply and an add (SPIR-V lets it unless the result is NoContraction) may fuse them in one shader and not in the
//! other, and the depths differ in the last bits: Mali's system driver left Mario vs. Donkey Kong's Mario out of the
//! colour pass (skinned, 30 operations in the depth pass's shader, 95 in the colour pass's). Every FAdd, FSub, FMul,
//! FDiv, vector and matrix multiply, Dot and GLSL Fma of a module whose entry points are all vertex-pipeline stages
//! gets NoContraction, so both shaders run the guest's arithmetic as it is; the decorations go at the end of the
//! annotations. GLSL's compound instructions (Mix, Length, Normalize, ...) are not arithmetic instructions and keep
//! what the driver does with them.

const OP_EXT_INST_IMPORT: u32 = 11;
const OP_EXT_INST: u32 = 12;
const OP_ENTRY_POINT: u32 = 15;
const OP_DECORATE: u32 = 71;
const DEC_NO_CONTRACTION: u32 = 42;
const GLSL_FMA: u32 = 50;
/// The instructions of the sections before the types (capabilities to annotations, with ExecutionModeId,
/// ModuleProcessed, DecorateId and the string decorations); the decorations go before the first other one.
const HEAD: [u32; 22] = [2, 3, 4, 5, 6, 7, 10, 11, 14, 15, 16, 17, 71, 72, 73, 74, 75, 330, 331, 332, 5632, 5633];
/// FAdd, FSub, FMul, FDiv, VectorTimesScalar, MatrixTimesScalar, VectorTimesMatrix, MatrixTimesVector,
/// MatrixTimesMatrix, Dot: result type, result id, operands.
const ARITH: [u32; 10] = [129, 131, 133, 136, 142, 143, 144, 145, 146, 148];
/// Vertex, TessellationControl, TessellationEvaluation, Geometry, TaskNV, MeshNV, TaskEXT, MeshEXT.
const VERTEX_PIPELINE: [u32; 8] = [0, 1, 2, 3, 5267, 5268, 5364, 5365];

/// The module with NoContraction on every float arithmetic result that lacks it, or `None` when it has none, an
/// entry point of another stage (or none), or the words are not a module.
pub fn precise_pos(w: &[u32]) -> Option<Vec<u32>> {
    if w.len() < 5 || w[0] != 0x0723_0203 {
        return None;
    }
    let (mut glsl, mut entries, mut at) = (u32::MAX, 0, None);
    let (mut ids, mut have) = (Vec::new(), std::collections::HashSet::new());
    let mut i = 5;
    while i < w.len() {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if len == 0 || i + len > w.len() {
            return None;
        }
        let a = &w[i + 1..i + len];
        match op {
            OP_ENTRY_POINT if !a.is_empty() => {
                if !VERTEX_PIPELINE.contains(&a[0]) {
                    return None;
                }
                entries += 1;
            }
            OP_EXT_INST_IMPORT if a.len() >= 2 && crate::precise_depth::is_glsl(&a[1..]) => glsl = a[0],
            OP_DECORATE if a.len() >= 2 && a[1] == DEC_NO_CONTRACTION => {
                have.insert(a[0]);
            }
            OP_EXT_INST if a.len() >= 4 && a[2] == glsl && a[3] == GLSL_FMA => ids.push(a[1]),
            _ if ARITH.contains(&op) && a.len() >= 2 => ids.push(a[1]),
            _ => {}
        }
        if at.is_none() && !HEAD.contains(&op) {
            at = Some(i);
        }
        i += len;
    }
    ids.retain(|id| !have.contains(id));
    let at = at?;
    if entries == 0 || ids.is_empty() {
        return None;
    }
    let mut o = Vec::with_capacity(w.len() + 3 * ids.len());
    o.extend_from_slice(&w[..at]);
    for id in ids {
        o.extend_from_slice(&[3 << 16 | OP_DECORATE, id, DEC_NO_CONTRACTION]);
    }
    o.extend_from_slice(&w[at..]);
    Some(o)
}
