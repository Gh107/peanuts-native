// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Specialization constants made plain constants in a module that reads a subgroup lane built-in
//! (`vka_spv_spec_freeze` in `engine/gfx/vk_android/vka_spvpatch.c`).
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

/// The instructions after the header as (start, word count); `None` at a zero or overlong count.
fn instructions(w: &[u32]) -> Option<Vec<(usize, usize)>> {
    let mut out = Vec::new();
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if len == 0 || i + len > w.len() {
            return None;
        }
        out.push((i, len));
        i += len;
    }
    Some(out)
}

/// The module rewritten, or `None` when there is nothing to do: no lane built-in, no SpecId, a specialization
/// constant composite or operation (not folded), more than 16 SpecIds, or words that are not a module. The words
/// are walked as the C function walks them (no further validation), so both take and leave the same modules.
pub fn spec_freeze(w: &[u32], spec_id: u32, value: u32) -> Option<Vec<u32>> {
    if w.len() < 5 || w[0] != 0x0723_0203 {
        return None;
    }
    let ins = instructions(w)?;
    let mut specs: Vec<(u32, u32)> = Vec::new(); // (constant id, SpecId), in decoration order
    let mut lane = false;
    for &(i, len) in &ins {
        let op = w[i] & 0xffff;
        if op == OP_DECORATE && len >= 4 && w[i + 2] == DEC_SPEC_ID {
            if specs.len() == MAX_SPEC {
                return None;
            }
            specs.push((w[i + 1], w[i + 3]));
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
    }
    if !lane || specs.is_empty() {
        return None;
    }
    Some(fold(w, &ins, &specs, &[(spec_id, value)]))
}

/// The module with every specialization constant made a plain constant, SpecId `spec_id` taking `value` and the
/// others their defaults, and the SpecId decorations gone; `None` when `spec_id` is not one of its SpecIds, it has a
/// specialization constant composite or operation, more than 16 SpecIds, or the words are not a module. For a
/// pipeline whose VkSpecializationInfo sets only `spec_id`: the module it runs, with no specialization left to the
/// driver.
pub fn spec_set(w: &[u32], spec_id: u32, value: u32) -> Option<Vec<u32>> {
    spec_fold(w, &[(spec_id, value)], true)
}

/// The module with every specialization constant made a plain constant, each SpecId in `values` taking its value
/// (32-bit and bool constants; a 64-bit one keeps its default) and the others their defaults, and the SpecId
/// decorations gone: the module a pipeline runs whose VkSpecializationInfo sets `values`. `None` when the module has
/// no SpecId (or, with `need_all`, lacks one of `values`), has a specialization constant composite or operation, more
/// than 16 SpecIds, or the words are not a module.
pub fn spec_fold(w: &[u32], values: &[(u32, u32)], need_all: bool) -> Option<Vec<u32>> {
    if w.len() < 5 || w[0] != 0x0723_0203 {
        return None;
    }
    let ins = instructions(w)?;
    let mut specs: Vec<(u32, u32)> = Vec::new();
    for &(i, len) in &ins {
        let op = w[i] & 0xffff;
        if op == OP_DECORATE && len >= 4 && w[i + 2] == DEC_SPEC_ID {
            if specs.len() == MAX_SPEC {
                return None;
            }
            specs.push((w[i + 1], w[i + 3]));
        } else if op == OP_SPEC_CONSTANT_COMPOSITE || op == OP_SPEC_CONSTANT_OP {
            return None;
        }
    }
    let has = |id: u32| specs.iter().any(|&(_, sid)| sid == id);
    if specs.is_empty() || (need_all && !values.iter().all(|&(id, _)| has(id))) {
        return None;
    }
    Some(fold(w, &ins, &specs, values))
}

fn fold(w: &[u32], ins: &[(usize, usize)], specs: &[(u32, u32)], values: &[(u32, u32)]) -> Vec<u32> {
    let mut o = Vec::with_capacity(w.len());
    o.extend_from_slice(&w[..5]);
    for &(i, len) in ins {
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
    o
}

/// C ABI of [`spec_freeze`]. Writes the rewritten module into `out` (room for `out_cap` words; the result is never
/// longer than the input, so `nw` words are always enough) and its length into `*out_nw`.
/// Returns 1 when rewritten, 0 when there is nothing to do, -1 on a null pointer, too little room or a panic.
///
/// # Safety
/// `w` must point to `nw` readable words, `out` to `out_cap` writable words, `out_nw` to a writable `usize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_spec_freeze(
    w: *const u32,
    nw: usize,
    spec_id: u32,
    value: u32,
    out: *mut u32,
    out_cap: usize,
    out_nw: *mut usize,
) -> i32 {
    if w.is_null() || out.is_null() || out_nw.is_null() {
        return -1;
    }
    // SAFETY: non-null, and `nw` readable words per contract.
    let words = unsafe { core::slice::from_raw_parts(w, nw) };
    match std::panic::catch_unwind(|| spec_freeze(words, spec_id, value)) {
        Ok(Some(o)) if o.len() <= out_cap => {
            // SAFETY: `out` has room for `out_cap` >= `o.len()` words and does not overlap `o`.
            unsafe {
                core::ptr::copy_nonoverlapping(o.as_ptr(), out, o.len());
                *out_nw = o.len();
            }
            1
        }
        Ok(None) => 0,
        _ => -1,
    }
}
