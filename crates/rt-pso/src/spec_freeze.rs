// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Specialization constants made plain constants in a module that reads a subgroup lane built-in
//! (formerly `vka_spv_spec_freeze` in `engine/gfx/vk_android/vka_spvpatch.c`).
//!
//! Qualcomm's Adreno 840 driver reads `SubgroupLocalInvocationId` as 0 in every invocation of a compute or mesh
//! shader whose module has any specialization constant, and the subgroup masks derived from it as lane 0's. The
//! same module with its specialization constants made plain constants reads its lanes right: the asked SpecId takes
//! the given value (a bool one: nonzero is true), the others keep their defaults, and the SpecId decorations go.

const OP_CONSTANT_TRUE: u32 = 41;
const OP_CONSTANT_FALSE: u32 = 42;
const OP_CONSTANT: u32 = 43;
const OP_SPEC_CONSTANT_TRUE: u32 = 48;
const OP_SPEC_CONSTANT_FALSE: u32 = 49;
const OP_SPEC_CONSTANT: u32 = 50;
const OP_SPEC_CONSTANT_COMPOSITE: u32 = 51;
const OP_SPEC_CONSTANT_OP: u32 = 52;
const OP_DECORATE: u32 = 71;
const DEC_SPEC_ID: u32 = 1;
const DEC_BUILTIN: u32 = 11;
const BI_SUBGROUP_LOCAL_INVOCATION_ID: u32 = 41;
const BI_SUBGROUP_EQ_MASK: u32 = 4416;
const BI_SUBGROUP_LT_MASK: u32 = 4420;
/// The C rewrite keeps at most this many SpecId decorations and leaves a module with more alone.
const MAX_SPEC: usize = 16;

/// The module rewritten, or `None` when there is nothing to do: no lane built-in, no SpecId, a specialization
/// constant composite or operation (not folded), more than 16 SpecIds, or words that are not a module. The words
/// are walked as the C function walks them (no further validation), so both take and leave the same modules.
pub fn spec_freeze(w: &[u32], spec_id: u32, value: u32) -> Option<Vec<u32>> {
    fold(w, &[(spec_id, value)], false, true)
}

/// The module with every specialization constant made a plain constant, each SpecId in `values` taking its value
/// (32-bit and bool constants; a 64-bit one keeps its default) and the others their defaults, and the SpecId
/// decorations gone: the module a pipeline runs whose VkSpecializationInfo sets `values`. `None` when the module has
/// no SpecId (or, with `need_all`, lacks one of `values`), has a specialization constant composite or operation, more
/// than 16 SpecIds, or the words are not a module.
pub fn spec_fold(w: &[u32], values: &[(u32, u32)], need_all: bool) -> Option<Vec<u32>> {
    fold(w, values, need_all, false)
}

fn fold(w: &[u32], values: &[(u32, u32)], need_all: bool, need_lane: bool) -> Option<Vec<u32>> {
    if w.len() < 5 || w[0] != 0x0723_0203 {
        return None;
    }
    let mut ids = [(0, 0); MAX_SPEC];
    let mut count = 0; // (constant id, SpecId), in decoration order
    let mut lane = false;
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > w.len() - i {
            return None;
        }
        let op = w[i] & 0xffff;
        if op == OP_DECORATE && len >= 4 && w[i + 2] == DEC_SPEC_ID {
            if count == MAX_SPEC {
                return None;
            }
            ids[count] = (w[i + 1], w[i + 3]);
            count += 1;
        } else if op == OP_DECORATE
            && len >= 4
            && w[i + 2] == DEC_BUILTIN
            && (w[i + 3] == BI_SUBGROUP_LOCAL_INVOCATION_ID
                || (BI_SUBGROUP_EQ_MASK..=BI_SUBGROUP_LT_MASK).contains(&w[i + 3]))
        {
            lane = true;
        } else if op == OP_SPEC_CONSTANT_COMPOSITE || op == OP_SPEC_CONSTANT_OP {
            return None;
        }
        i += len;
    }
    if need_lane && !lane {
        return None;
    }
    let specs = &ids[..count];
    let has = |id: u32| specs.iter().any(|&(_, sid)| sid == id);
    if specs.is_empty() || (need_all && !values.iter().all(|&(id, _)| has(id))) {
        return None;
    }
    // The first walk validated every word count. Only allocate for a real rewrite.
    let mut o = Vec::new();
    o.try_reserve_exact(w.len()).ok()?;
    o.extend_from_slice(&w[..5]);
    let mut next = 5;
    while next < w.len() {
        let i = next;
        let len = (w[i] >> 16) as usize;
        next += len;
        let op = w[i] & 0xffff;
        if op == OP_DECORATE && len >= 4 && w[i + 2] == DEC_SPEC_ID {
            continue;
        }
        let at = o.len();
        o.extend_from_slice(&w[i..i + len]);
        if !matches!(
            op,
            OP_SPEC_CONSTANT_TRUE | OP_SPEC_CONSTANT_FALSE | OP_SPEC_CONSTANT
        ) || len < 3
        {
            continue;
        }
        let given = specs
            .iter()
            .find(|(id, _)| *id == w[i + 2])
            .and_then(|&(_, sid)| values.iter().find(|&&(v, _)| v == sid))
            .map(|&(_, value)| value);
        let mine = given.is_some();
        let value = given.unwrap_or(0);
        let new_op = if op == OP_SPEC_CONSTANT {
            if mine && len == 4 {
                o[at + 3] = value;
            }
            OP_CONSTANT
        } else if mine {
            if value != 0 {
                OP_CONSTANT_TRUE
            } else {
                OP_CONSTANT_FALSE
            }
        } else if op == OP_SPEC_CONSTANT_TRUE {
            OP_CONSTANT_TRUE
        } else {
            OP_CONSTANT_FALSE
        };
        o[at] = (w[i] & 0xffff_0000) | new_op;
    }
    Some(o)
}
