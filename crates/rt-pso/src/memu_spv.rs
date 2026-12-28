// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Standalone SPIR-V helpers for compute mesh emulation (`vka_memu_spv.c`):
//! flattening `PerPrimitiveEXT` pixel shader inputs, collecting vertex/fragment
//! interface location masks, and verifying task-payload direct-read eligibility.

use core::ffi::c_char;

use crate::memu_vs::PN_PSO_MEMU_PRIM_ID_LOC;
use crate::replay::{c_words, put_text, to_c};
use crate::spv::*;

const CAP_MESH_SHADING_EXT: u32 = 5283;
const DEC_PER_PRIMITIVE_EXT: u32 = 5271;
const BUILTIN_PRIMITIVE_ID: u32 = 7;
const CAP_GEOMETRY: u32 = 2;
const SC_TASK_PAYLOAD_EXT: u32 = 5402;

fn ext_str_eq(words: &[u32], needle: &[u8]) -> bool {
    let mut i = 0usize;
    for &w in words {
        for b in w.to_le_bytes() {
            if b == 0 {
                return i == needle.len();
            }
            if i >= needle.len() || needle[i] != b {
                return false;
            }
            i += 1;
        }
    }
    false
}

/// Flattens `PerPrimitiveEXT` inputs in a fragment shader SPIR-V module, dropping
/// `MeshShadingEXT` and `SPV_EXT_mesh_shader`.
///
/// A `PrimitiveId` input so decorated is the mesh program's own (the library build marks it only then): it becomes the
/// flat input at `PN_PSO_MEMU_PRIM_ID_LOC` that the generated vertex shader writes.
///
/// Returns `Ok(None)` when the module has no `PerPrimitiveEXT` decorations.
pub fn memu_fs_flat(w: &[u32]) -> Result<Option<Vec<u32>>, String> {
    if w.len() < 5 || w[0] != SPV_MAGIC {
        return Err("not SPIR-V".into());
    }
    let bound = w[3] as usize;
    let mut flat = vec![false; bound];
    let mut any = false;
    let mut other_mesh = false;
    let mut i = 5usize;
    while i < w.len() {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > w.len() - i {
            return Err(format!("bad instruction at word {i}"));
        }
        if op == OP_DECORATE && len >= 3 && (w[i + 1] as usize) < bound {
            let t = w[i + 1] as usize;
            if w[i + 2] == DEC_PER_PRIMITIVE_EXT {
                any = true;
            } else if w[i + 2] == DEC_FLAT {
                flat[t] = true;
            }
        }
        if op == OP_MEMBER_DECORATE && len >= 4 && w[i + 3] == DEC_PER_PRIMITIVE_EXT {
            other_mesh = true;
        }
        if op == OP_ENTRY_POINT && len >= 2 && w[i + 1] != MODEL_FRAGMENT {
            other_mesh = true;
        }
        i += len;
    }
    if !any {
        return Ok(None);
    }
    if other_mesh {
        return Err("per-primitive block members, or not a pixel shader".into());
    }
    let prim_id = mesh_prim_id(w);
    if let Some((_, signed)) = prim_id {
        if !signed {
            return Err("a primitive ID that is not an int".into());
        }
        if generic_input_locs(w).is_none_or(|m| m >> PN_PSO_MEMU_PRIM_ID_LOC & 1 != 0) {
            return Err(format!("location {PN_PSO_MEMU_PRIM_ID_LOC} is not free for the primitive ID"));
        }
    }
    let geometry = prim_id.is_some() && !has_builtin(w, &[9, 10]); // Layer, ViewportIndex need the capability too

    let mut out = Vec::with_capacity(w.len() + 16);
    out.extend_from_slice(&w[..5]);
    i = 5;
    while i < w.len() {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if op == OP_CAPABILITY && len >= 2 && w[i + 1] == CAP_MESH_SHADING_EXT {
            i += len;
            continue;
        }
        if op == OP_CAPABILITY && len >= 2 && w[i + 1] == CAP_GEOMETRY && geometry {
            i += len;
            continue;
        }
        if op == OP_EXTENSION && ext_str_eq(&w[i + 1..i + len], b"SPV_EXT_mesh_shader") {
            i += len;
            continue;
        }
        if let Some((id, _)) = prim_id
            && op == OP_DECORATE
            && len >= 4
            && w[i + 1] == id
            && w[i + 2] == DEC_BUILTIN
        {
            out.extend_from_slice(&[w[i], id, DEC_LOCATION, PN_PSO_MEMU_PRIM_ID_LOC]);
            i += len;
            continue;
        }
        if op == OP_DECORATE && len >= 3 && w[i + 2] == DEC_PER_PRIMITIVE_EXT {
            let t = w[i + 1] as usize;
            if t < bound && !flat[t] {
                out.push((3u32 << 16) | OP_DECORATE);
                out.push(w[i + 1]);
                out.push(DEC_FLAT);
                flat[t] = true;
            }
            i += len;
            continue;
        }
        out.extend_from_slice(&w[i..i + len]);
        i += len;
    }
    Ok(Some(out))
}

/// The instructions of `w` before its first function, as (opcode, words).
fn declarations(w: &[u32]) -> impl Iterator<Item = (u32, &[u32])> {
    let mut i = 5usize;
    core::iter::from_fn(move || {
        let head = *w.get(i)?;
        let (op, len) = (head & 0xffff, (head >> 16) as usize);
        if len == 0 || op == OP_FUNCTION {
            return None;
        }
        let x = w.get(i..i + len)?;
        i += len;
        Some((op, x))
    })
}

fn has_builtin(w: &[u32], which: &[u32]) -> bool {
    declarations(w).any(|(op, x)| {
        op == OP_DECORATE && x.len() >= 4 && x[2] == DEC_BUILTIN && which.contains(&x[3])
    })
}

/// The `PrimitiveId` input that is `PerPrimitiveEXT`, and whether it is a signed 32-bit integer.
fn mesh_prim_id(w: &[u32]) -> Option<(u32, bool)> {
    let find = |f: &dyn Fn(u32, &[u32]) -> bool| declarations(w).find(|&(op, x)| f(op, x));
    let id = declarations(w).find_map(|(op, x)| {
        (op == OP_DECORATE && x.len() >= 4 && x[2] == DEC_BUILTIN && x[3] == BUILTIN_PRIMITIVE_ID)
            .then(|| x[1])
    })?;
    find(&|op, x| op == OP_DECORATE && x.len() >= 3 && x[1] == id && x[2] == DEC_PER_PRIMITIVE_EXT)?;
    let var = find(&|op, x| op == OP_VARIABLE && x.len() >= 4 && x[2] == id && x[3] == SC_INPUT)?.1;
    let ptr = find(&|op, x| op == OP_TYPE_POINTER && x.len() >= 4 && x[1] == var[1])?.1;
    let int = find(&|op, x| op == OP_TYPE_INT && x.len() >= 4 && x[1] == ptr[3]);
    Some((id, int.is_some_and(|(_, x)| x[2] == 32 && x[3] == 1)))
}

#[inline]
fn is_scalar_32_or_bool(w: &[u32], def: &[usize], t: u32) -> bool {
    let Some(&pos) = def.get(t as usize) else {
        return false;
    };
    if pos == 0 {
        return false;
    }
    let op = w[pos] & 0xffff;
    let len = (w[pos] >> 16) as usize;
    match op {
        OP_TYPE_FLOAT => len >= 3 && w[pos + 2] == 32,
        OP_TYPE_INT => len >= 4 && w[pos + 2] == 32,
        OP_TYPE_BOOL => true,
        _ => false,
    }
}

#[inline]
fn type_op(w: &[u32], def: &[usize], t: u32) -> u32 {
    let Some(&pos) = def.get(t as usize) else {
        return 0;
    };
    if pos == 0 {
        return 0;
    }
    w[pos] & 0xffff
}

#[inline]
fn ptr_pointee(w: &[u32], def: &[usize], pt: u32) -> u32 {
    if type_op(w, def, pt) != OP_TYPE_POINTER {
        return 0;
    }
    let pos = def[pt as usize];
    if (w[pos] >> 16) < 4 {
        return 0;
    }
    w[pos + 3]
}

#[inline]
fn array_len(w: &[u32], def: &[usize], isc: &[bool], cval: &[u32], t: u32) -> (u32, u32) {
    if type_op(w, def, t) != OP_TYPE_ARRAY {
        return (0, 0);
    }
    let pos = def[t as usize];
    if (w[pos] >> 16) < 4 {
        return (0, 0);
    }
    let elem = w[pos + 2];
    let c = w[pos + 3] as usize;
    let n = if c < isc.len() && isc[c] { cval[c] } else { 0 };
    (n, elem)
}

/// The input locations a pixel shader reads, with `PN_PSO_MEMU_PRIM_ID_LOC` for a mesh program's primitive ID. `None`: it cannot tell (a
/// Bitmask of user input locations read by a fragment shader SPIR-V module.
///
/// Returns `None` when the mask cannot be determined (not SPIR-V, non-constant array,
/// block/64-bit/matrix input, or location past 63).
pub fn memu_fs_input_locs(w: &[u32]) -> Option<u64> {
    let own = generic_input_locs(w)?;
    Some(own | u64::from(mesh_prim_id(w).is_some()) << PN_PSO_MEMU_PRIM_ID_LOC)
}

fn generic_input_locs(w: &[u32]) -> Option<u64> {
    if w.len() < 5 || w[0] != SPV_MAGIC {
        return None;
    }
    let bound = w[3] as usize;
    let mut def = vec![0usize; bound];
    let mut cval = vec![0u32; bound];
    let mut isc = vec![false; bound];
    let mut bi = vec![-1i32; bound];
    let mut loc = vec![-1i32; bound];
    let mut first_fn = w.len();
    let mut has_ep = false;

    let mut i = 5usize;
    while i < w.len() {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > w.len() - i {
            return None;
        }
        if op == OP_FUNCTION && first_fn == w.len() {
            first_fn = i;
        }
        if op == OP_ENTRY_POINT && !has_ep {
            has_ep = true;
        } else if op == OP_DECORATE && len >= 3 && (w[i + 1] as usize) < bound {
            let t = w[i + 1] as usize;
            let d = w[i + 2];
            if d == DEC_BUILTIN && len >= 4 {
                bi[t] = w[i + 3] as i32;
            } else if d == DEC_LOCATION && len >= 4 {
                loc[t] = w[i + 3] as i32;
            }
        }
        if i < first_fn {
            if (OP_TYPE_VOID..=OP_TYPE_FORWARD_POINTER).contains(&op)
                && len >= 2
                && (w[i + 1] as usize) < bound
            {
                def[w[i + 1] as usize] = i;
            } else if (op == OP_CONSTANT
                || op == OP_CONSTANT_TRUE
                || op == OP_CONSTANT_FALSE
                || op == OP_VARIABLE
                || op == OP_UNDEF
                || (OP_CONSTANT_TRUE..=OP_SPEC_CONSTANT_OP).contains(&op))
                && len >= 3
                && (w[i + 2] as usize) < bound
            {
                def[w[i + 2] as usize] = i;
                if op == OP_CONSTANT && len >= 4 {
                    cval[w[i + 2] as usize] = w[i + 3];
                    isc[w[i + 2] as usize] = true;
                }
            }
        }
        i += len;
    }
    if !has_ep {
        return None;
    }

    let mut mask = 0u64;
    i = 5;
    while i < first_fn {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if op == OP_VARIABLE && len >= 4 && w[i + 3] == SC_INPUT {
            let id = w[i + 2] as usize;
            let t = ptr_pointee(w, &def, w[i + 1]);
            let mut n = 1u32;
            let mut el = t;
            if bi[id] < 0 {
                if type_op(w, &def, t) == OP_TYPE_ARRAY {
                    let (an, ae) = array_len(w, &def, &isc, &cval, t);
                    if an == 0 {
                        return None;
                    }
                    n = an;
                    el = ae;
                }
                let ct = if type_op(w, &def, el) == OP_TYPE_VECTOR {
                    let pos = def[el as usize];
                    if (w[pos] >> 16) < 4 {
                        return None;
                    }
                    w[pos + 2]
                } else {
                    el
                };
                if loc[id] < 0
                    || !is_scalar_32_or_bool(w, &def, ct)
                    || (loc[id] as u64) + u64::from(n) > 64
                {
                    return None;
                }
                for k in 0..n {
                    mask |= 1u64 << ((loc[id] as u32) + k);
                }
            }
        }
        i += len;
    }
    Some(mask)
}

#[inline]
fn has_result(op: u32) -> bool {
    !matches!(
        op,
        OP_STORE
            | OP_BRANCH
            | OP_BRANCH_CONDITIONAL
            | OP_SWITCH
            | OP_RETURN
            | OP_RETURN_VALUE
            | OP_KILL
            | OP_UNREACHABLE
            | OP_SELECTION_MERGE
            | OP_LOOP_MERGE
            | OP_LABEL
            | OP_COPY_MEMORY
            | OP_COPY_MEMORY_SIZED
            | OP_IMAGE_WRITE
            | OP_ATOMIC_STORE
            | OP_TERMINATE_INVOCATION
            | OP_FUNCTION_END
            | 220 // OpEmitStreamVertex
            | 221 // OpEndStreamPrimitive
            | 224 // OpControlBarrier
            | 225 // OpMemoryBarrier
            | 256 // OpLifetimeStart
            | 257 // OpLifetimeStop
            | 260 // OpGroupWaitEvents
            | OP_LINE
            | OP_NO_LINE
            | 0 // OpNop
            | OP_DEMOTE_TO_HELPER_INVOCATION
            | OP_EMIT_VERTEX
            | OP_END_PRIMITIVE
            | 5294 // OpEmitMeshTasksEXT
            | 5295 // OpSetMeshOutputsEXT
    )
}

/// Checks whether a mesh module's `payload` variable (`TaskPayloadWorkgroupEXT` array of `u32`)
/// can be safely read directly from the arena storage buffer without copying to workgroup memory.
///
/// Fail-closed: returns `false` on any store, copy, atomic, function-call pointer argument,
/// whole-array load, decorated chain ID, memory-operand load, non-32-bit index, or any other
/// reference outside `OpAccessChain`/`OpInBoundsAccessChain` -> `OpLoad`.
pub fn memu_payload_direct_ok(w: &[u32], payload: u32) -> bool {
    if payload == 0 || w.len() < 5 || w[0] != SPV_MAGIC {
        return false;
    }
    let bound = w[3] as usize;
    if payload as usize >= bound {
        return false;
    }

    let mut def = vec![0usize; bound];
    let mut rtype = vec![0u32; bound];
    let mut first_fn = w.len();
    let mut i = 5usize;
    while i < w.len() {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > w.len() - i {
            return false;
        }
        if op == OP_FUNCTION && first_fn == w.len() {
            first_fn = i;
        }
        if i < first_fn {
            if (OP_TYPE_VOID..=OP_TYPE_FORWARD_POINTER).contains(&op)
                && len >= 2
                && (w[i + 1] as usize) < bound
            {
                def[w[i + 1] as usize] = i;
            } else if (op == OP_CONSTANT
                || op == OP_CONSTANT_TRUE
                || op == OP_CONSTANT_FALSE
                || op == OP_VARIABLE
                || op == OP_UNDEF
                || (OP_CONSTANT_TRUE..=OP_SPEC_CONSTANT_OP).contains(&op))
                && len >= 3
                && (w[i + 2] as usize) < bound
            {
                def[w[i + 2] as usize] = i;
                rtype[w[i + 2] as usize] = w[i + 1];
            }
        } else if has_result(op) && len >= 3 && (w[i + 2] as usize) < bound {
            rtype[w[i + 2] as usize] = w[i + 1];
        }
        i += len;
    }

    // Verify `payload` is a TaskPayloadWorkgroupEXT pointer to an OpTypeArray of 32-bit uint.
    let pv_pos = def[payload as usize];
    if pv_pos == 0 || (w[pv_pos] & 0xffff) != OP_VARIABLE || (w[pv_pos] >> 16) < 4 {
        return false;
    }
    if w[pv_pos + 3] != SC_TASK_PAYLOAD_EXT {
        return false;
    }
    let arr_ty = ptr_pointee(w, &def, w[pv_pos + 1]);
    if type_op(w, &def, arr_ty) != OP_TYPE_ARRAY {
        return false;
    }
    let elem_ty = w[def[arr_ty as usize] + 2];
    let elem_pos = def.get(elem_ty as usize).copied().unwrap_or(0);
    if elem_pos == 0
        || (w[elem_pos] & 0xffff) != OP_TYPE_INT
        || (w[elem_pos] >> 16) < 4
        || w[elem_pos + 2] != 32
        || w[elem_pos + 3] != 0
    {
        return false;
    }

    // Track `payload` (depth 0) and any AccessChain/InBoundsAccessChain rooted at it (depth 1 max).
    // `depth[id] == 0` means not payload-derived; `1` means depth 0 (the array itself); `2` means depth 1 (an element).
    let mut kind = vec![0u8; bound];
    kind[payload as usize] = 1;
    let mut changed = true;
    while changed {
        changed = false;
        i = first_fn;
        while i < w.len() {
            let op = w[i] & 0xffff;
            let len = (w[i] >> 16) as usize;
            if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN) && len >= 4 {
                let res = w[i + 2] as usize;
                let base = w[i + 3] as usize;
                if base < bound && kind[base] != 0 {
                    let extra = len - 4;
                    let new_k = kind[base].saturating_add(extra as u8);
                    if new_k > 2 || res >= bound {
                        return false;
                    }
                    // Every index must be a 32-bit integer (u32 or i32).
                    for &idx_id in &w[i + 4..i + len] {
                        let it = rtype.get(idx_id as usize).copied().unwrap_or(0);
                        let ip = def.get(it as usize).copied().unwrap_or(0);
                        if ip == 0
                            || (w[ip] & 0xffff) != OP_TYPE_INT
                            || (w[ip] >> 16) < 4
                            || w[ip + 2] != 32
                        {
                            return false;
                        }
                    }
                    if kind[res] == 0 {
                        kind[res] = new_k;
                        changed = true;
                    } else if kind[res] != new_k {
                        return false;
                    }
                }
            }
            i += len;
        }
    }

    // Reject any decoration/name on a derived chain ID (only `payload` itself is stripped in the header).
    i = 5;
    while i < first_fn {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if matches!(
            op,
            OP_NAME
                | OP_MEMBER_NAME
                | OP_DECORATE
                | OP_DECORATE_ID
                | OP_DECORATE_STRING
                | OP_MEMBER_DECORATE
                | OP_MEMBER_DECORATE_STRING
        ) && len >= 2
        {
            let target = w[i + 1] as usize;
            if target < bound && kind[target] != 0 && target != payload as usize {
                return false;
            }
        }
        // Reject OpVariable initializers or other header references to derived IDs.
        if op == OP_VARIABLE && len >= 5 {
            let init = w[i + 4] as usize;
            if init < bound && kind[init] != 0 {
                return false;
            }
        }
        if op == OP_GROUP_DECORATE {
            for &id in &w[i + 1..i + len] {
                if (id as usize) < bound && kind[id as usize] != 0 {
                    return false;
                }
            }
        } else if op == OP_GROUP_MEMBER_DECORATE {
            if len >= 2 {
                for &id in w[i + 2..i + len].iter().step_by(2) {
                    if (id as usize) < bound && kind[id as usize] != 0 {
                        return false;
                    }
                }
            }
        } else if op == OP_DECORATE_ID {
            if len < 4 {
                return false;
            }
            for &id in &w[i + 3..i + len] {
                if (id as usize) < bound && kind[id as usize] != 0 {
                    return false;
                }
            }
        }
        i += len;
    }

    // Verify every reference to `payload` or a derived chain inside all function bodies.
    i = first_fn;
    while i < w.len() {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN {
            // Indices may never be payload pointers (result & base already handled above).
            for &id in &w[i + 4..i + len] {
                if (id as usize) < bound && kind[id as usize] != 0 {
                    return false;
                }
            }
            i += len;
            continue;
        }
        if op == OP_LOAD {
            let ptr_id = if len >= 4 { w[i + 3] as usize } else { 0 };
            if ptr_id < bound && kind[ptr_id] != 0 {
                if len != 4 || kind[ptr_id] != 2 || w[i + 1] != elem_ty {
                    return false;
                }
                i += len;
                continue;
            }
        }
        // For every other instruction, no operand may reference `payload` or any derived chain.
        let op_start = if has_result(op) { 3 } else { 1 };
        if len > op_start {
            for &id in &w[i + op_start..i + len] {
                if (id as usize) < bound && kind[id as usize] != 0 {
                    return false;
                }
            }
        }
        i += len;
    }
    true
}

/// C ABI of [`memu_fs_flat`]: returns a `malloc`'d SPIR-V buffer (caller calls `free`), or null.
///
/// # Safety
/// `w` must be null or point to `nw` readable words. Non-null `out_nw` must be writable;
/// non-null `err` must point to `errn` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_memu_fs_flat(
    w: *const u32,
    nw: usize,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    // SAFETY: per contract.
    unsafe { put_text(err, errn, "") };
    let res = std::panic::catch_unwind(|| memu_fs_flat(unsafe { c_words(w, nw) }));
    match res {
        Ok(Ok(Some(out))) => unsafe { to_c(&out, out_nw) },
        Ok(Ok(None)) => core::ptr::null_mut(),
        Ok(Err(msg)) => {
            unsafe { put_text(err, errn, &msg) };
            core::ptr::null_mut()
        }
        Err(_) => {
            unsafe { put_text(err, errn, "rt-pso panicked") };
            core::ptr::null_mut()
        }
    }
}

/// C ABI of [`memu_fs_input_locs`]: 1 on success with `*mask` written, else 0 (`*mask = 0`).
///
/// # Safety
/// `w` must be null or point to `nw` readable words; `mask` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_memu_fs_input_locs(
    w: *const u32,
    nw: usize,
    mask: *mut u64,
) -> i32 {
    if !mask.is_null() {
        // SAFETY: per contract.
        unsafe { *mask = 0 };
    }
    let res = std::panic::catch_unwind(|| memu_fs_input_locs(unsafe { c_words(w, nw) }));
    match res {
        Ok(Some(m)) => {
            if !mask.is_null() {
                // SAFETY: per contract.
                unsafe { *mask = m };
            }
            1
        }
        _ => 0,
    }
}

/// C ABI of [`memu_payload_direct_ok`]: 1 when eligible for direct arena payload reads, else 0.
///
/// # Safety
/// `w` must be null or point to `nw` readable words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_memu_payload_direct_ok(
    w: *const u32,
    nw: usize,
    payload: u32,
) -> i32 {
    let res = std::panic::catch_unwind(|| memu_payload_direct_ok(unsafe { c_words(w, nw) }, payload));
    i32::from(res.unwrap_or(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ins(op: u32, args: &[u32]) -> Vec<u32> {
        let mut v = Vec::with_capacity(args.len() + 1);
        v.push((((args.len() + 1) as u32) << 16) | op);
        v.extend_from_slice(args);
        v
    }

    fn ext_words(s: &[u8]) -> Vec<u32> {
        let mut bytes = s.to_vec();
        bytes.push(0);
        while !bytes.len().is_multiple_of(4) {
            bytes.push(0);
        }
        bytes.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
    }

    fn build_fs(per_prim: bool, already_flat: bool, input_loc: u32, array_len: Option<u32>) -> Vec<u32> {
        let mut w = vec![SPV_MAGIC, SPV_VERSION_1_3, 0, 32, 0];
        w.extend(ins(OP_CAPABILITY, &[1]));
        if per_prim {
            w.extend(ins(OP_CAPABILITY, &[CAP_MESH_SHADING_EXT]));
            w.extend(ins(OP_EXTENSION, &ext_words(b"SPV_EXT_mesh_shader")));
        }
        w.extend(ins(OP_MEMORY_MODEL, &[0, 1]));
        w.extend(ins(OP_ENTRY_POINT, &[MODEL_FRAGMENT, 1, 0x6e69_616d, 0, 2]));
        w.extend(ins(OP_DECORATE, &[2, DEC_LOCATION, input_loc]));
        if per_prim {
            w.extend(ins(OP_DECORATE, &[2, DEC_PER_PRIMITIVE_EXT]));
        }
        if already_flat {
            w.extend(ins(OP_DECORATE, &[2, DEC_FLAT]));
        }
        w.extend(ins(OP_TYPE_VOID, &[3]));
        w.extend(ins(OP_TYPE_FUNCTION, &[4, 3]));
        w.extend(ins(OP_TYPE_INT, &[5, 32, 0]));
        w.extend(ins(OP_TYPE_FLOAT, &[6, 32]));
        w.extend(ins(OP_TYPE_VECTOR, &[7, 6, 4]));
        let var_ty = if let Some(n) = array_len {
            w.extend(ins(OP_CONSTANT, &[5, 8, n]));
            w.extend(ins(OP_TYPE_ARRAY, &[9, 7, 8]));
            9
        } else {
            7
        };
        w.extend(ins(OP_TYPE_POINTER, &[10, SC_INPUT, var_ty]));
        w.extend(ins(OP_VARIABLE, &[10, 2, SC_INPUT]));
        w.extend(ins(OP_FUNCTION, &[3, 1, 0, 4]));
        w.extend(ins(OP_LABEL, &[11]));
        w.extend(ins(OP_RETURN, &[]));
        w.extend(ins(OP_FUNCTION_END, &[]));
        w
    }

    fn build_mesh_payload(extra_fn_insts: &[Vec<u32>], elem_signed: u32, idx_width: u32, extra_dec: Option<&[u32]>) -> (Vec<u32>, u32) {
        let mut w = vec![SPV_MAGIC, 0x0001_0400, 0, 40, 0];
        w.extend(ins(OP_CAPABILITY, &[1]));
        w.extend(ins(OP_CAPABILITY, &[CAP_MESH_SHADING_EXT]));
        w.extend(ins(OP_EXTENSION, &ext_words(b"SPV_EXT_mesh_shader")));
        w.extend(ins(OP_MEMORY_MODEL, &[0, 1]));
        w.extend(ins(OP_ENTRY_POINT, &[5365, 1, 0x6e69_616d, 0, 2]));
        if let Some(d) = extra_dec {
            w.extend_from_slice(d);
        }
        w.extend(ins(OP_TYPE_VOID, &[3]));
        w.extend(ins(OP_TYPE_FUNCTION, &[4, 3]));
        w.extend(ins(OP_TYPE_INT, &[5, idx_width, elem_signed])); // elem / idx int
        w.extend(ins(OP_TYPE_INT, &[6, 32, 0])); // array len u32
        w.extend(ins(OP_CONSTANT, &[6, 7, 8]));
        w.extend(ins(OP_TYPE_ARRAY, &[8, 5, 7]));
        w.extend(ins(OP_TYPE_POINTER, &[9, SC_TASK_PAYLOAD_EXT, 8]));
        w.extend(ins(OP_TYPE_POINTER, &[10, SC_TASK_PAYLOAD_EXT, 5]));
        w.extend(ins(OP_VARIABLE, &[9, 2, SC_TASK_PAYLOAD_EXT]));
        w.extend(ins(OP_FUNCTION, &[3, 1, 0, 4]));
        w.extend(ins(OP_LABEL, &[11]));
        w.extend(ins(OP_ACCESS_CHAIN, &[10, 12, 2, 7]));
        for inst in extra_fn_insts {
            w.extend_from_slice(inst);
        }
        w.extend(ins(OP_RETURN, &[]));
        w.extend(ins(OP_FUNCTION_END, &[]));
        (w, 2)
    }

    #[test]
    fn fs_flat_replaces_per_primitive_and_drops_ext() {
        let src = build_fs(true, false, 1, None);
        let out = memu_fs_flat(&src).unwrap().unwrap();
        let mut has_pp = false;
        let mut has_flat = 0;
        let mut has_cap = false;
        let mut has_ext = false;
        let mut i = 5;
        while i < out.len() {
            let op = out[i] & 0xffff;
            let len = (out[i] >> 16) as usize;
            if op == OP_CAPABILITY && out[i + 1] == CAP_MESH_SHADING_EXT {
                has_cap = true;
            }
            if op == OP_EXTENSION {
                has_ext = true;
            }
            if op == OP_DECORATE && out[i + 2] == DEC_PER_PRIMITIVE_EXT {
                has_pp = true;
            }
            if op == OP_DECORATE && out[i + 2] == DEC_FLAT {
                has_flat += 1;
            }
            i += len;
        }
        assert!(!has_pp && has_flat == 1 && !has_cap && !has_ext);
    }

    #[test]
    fn fs_flat_avoids_duplicate_flat_and_skips_plain_module() {
        let dup = build_fs(true, true, 1, None);
        let out = memu_fs_flat(&dup).unwrap().unwrap();
        let mut flat_count = 0;
        let mut i = 5;
        while i < out.len() {
            let op = out[i] & 0xffff;
            let len = (out[i] >> 16) as usize;
            if op == OP_DECORATE && out[i + 2] == DEC_FLAT {
                flat_count += 1;
            }
            i += len;
        }
        assert_eq!(flat_count, 1);

        let plain = build_fs(false, false, 0, None);
        assert!(memu_fs_flat(&plain).unwrap().is_none());
        assert!(memu_fs_flat(&[1, 2, 3]).is_err());
    }

    #[test]
    fn vs_locs_and_fs_input_locs_cover_arrays_and_errors() {
        let fs = build_fs(false, false, 2, Some(3));
        assert_eq!(memu_fs_input_locs(&fs), Some(0b1_1100));
        assert_eq!(memu_fs_input_locs(&[SPV_MAGIC, 0, 0]), None);
        let oob = build_fs(false, false, 62, Some(3));
        assert_eq!(memu_fs_input_locs(&oob), None);
    }

    #[test]
    fn payload_direct_accepts_simple_load_and_fails_closed() {
        let (ok, pid) = build_mesh_payload(&[ins(OP_LOAD, &[5, 13, 12])], 0, 32, None);
        assert!(memu_payload_direct_ok(&ok, pid));

        let (stored, pid) = build_mesh_payload(&[ins(OP_STORE, &[12, 7])], 0, 32, None);
        assert!(!memu_payload_direct_ok(&stored, pid));

        let (copied, pid) = build_mesh_payload(&[ins(OP_COPY_MEMORY, &[12, 12])], 0, 32, None);
        assert!(!memu_payload_direct_ok(&copied, pid));

        let (atomic, pid) = build_mesh_payload(&[ins(OP_ATOMIC_LOAD, &[5, 13, 12, 7, 7])], 0, 32, None);
        assert!(!memu_payload_direct_ok(&atomic, pid));

        let (fcall, pid) = build_mesh_payload(&[ins(OP_FUNCTION_CALL, &[3, 13, 1, 12])], 0, 32, None);
        assert!(!memu_payload_direct_ok(&fcall, pid));

        let (whole_ld, pid) = build_mesh_payload(&[ins(OP_LOAD, &[8, 13, 2])], 0, 32, None);
        assert!(!memu_payload_direct_ok(&whole_ld, pid));

        let (mem_op, pid) = build_mesh_payload(&[ins(OP_LOAD, &[5, 13, 12, 2, 4])], 0, 32, None);
        assert!(!memu_payload_direct_ok(&mem_op, pid));

        let (signed_el, pid) = build_mesh_payload(&[ins(OP_LOAD, &[5, 13, 12])], 1, 32, None);
        assert!(!memu_payload_direct_ok(&signed_el, pid));

        let dec = ins(OP_DECORATE, &[12, DEC_RELAXED_PRECISION]);
        let (dec_ch, pid) = build_mesh_payload(&[ins(OP_LOAD, &[5, 13, 12])], 0, 32, Some(&dec));
        assert!(!memu_payload_direct_ok(&dec_ch, pid));

        let (ptr_ac, pid) = build_mesh_payload(&[ins(OP_PTR_ACCESS_CHAIN, &[10, 13, 2, 7])], 0, 32, None);
        assert!(!memu_payload_direct_ok(&ptr_ac, pid));

        let mut empty = ok;
        empty.clear();
        assert!(!memu_payload_direct_ok(&empty, pid));
    }

    #[test]
    fn payload_direct_allows_i32_index_and_chained_zero_step() {
        let mut w = vec![SPV_MAGIC, 0x0001_0400, 0, 40, 0];
        w.extend(ins(OP_CAPABILITY, &[1]));
        w.extend(ins(OP_CAPABILITY, &[CAP_MESH_SHADING_EXT]));
        w.extend(ins(OP_EXTENSION, &ext_words(b"SPV_EXT_mesh_shader")));
        w.extend(ins(OP_MEMORY_MODEL, &[0, 1]));
        w.extend(ins(OP_ENTRY_POINT, &[5365, 1, 0x6e69_616d, 0, 2]));
        w.extend(ins(OP_TYPE_VOID, &[3]));
        w.extend(ins(OP_TYPE_FUNCTION, &[4, 3]));
        w.extend(ins(OP_TYPE_INT, &[5, 32, 0]));
        w.extend(ins(OP_TYPE_INT, &[6, 32, 1]));
        w.extend(ins(OP_CONSTANT, &[5, 7, 8]));
        w.extend(ins(OP_CONSTANT, &[6, 14, 1]));
        w.extend(ins(OP_TYPE_ARRAY, &[8, 5, 7]));
        w.extend(ins(OP_TYPE_POINTER, &[9, SC_TASK_PAYLOAD_EXT, 8]));
        w.extend(ins(OP_TYPE_POINTER, &[10, SC_TASK_PAYLOAD_EXT, 5]));
        w.extend(ins(OP_VARIABLE, &[9, 2, SC_TASK_PAYLOAD_EXT]));
        w.extend(ins(OP_FUNCTION, &[3, 1, 0, 4]));
        w.extend(ins(OP_LABEL, &[11]));
        // Chained 0-index OpAccessChain aliasing the whole payload array, then i32 element index.
        w.extend(ins(OP_ACCESS_CHAIN, &[9, 15, 2]));
        w.extend(ins(OP_ACCESS_CHAIN, &[10, 12, 15, 14]));
        w.extend(ins(OP_LOAD, &[5, 13, 12]));
        w.extend(ins(OP_RETURN, &[]));
        w.extend(ins(OP_FUNCTION_END, &[]));
        assert!(memu_payload_direct_ok(&w, 2));
    }

    #[test]
    fn payload_direct_rejects_decorated_alias_group_decorate_and_decorate_id() {
        let mut base = vec![SPV_MAGIC, 0x0001_0400, 0, 40, 0];
        base.extend(ins(OP_CAPABILITY, &[1]));
        base.extend(ins(OP_CAPABILITY, &[CAP_MESH_SHADING_EXT]));
        base.extend(ins(OP_EXTENSION, &ext_words(b"SPV_EXT_mesh_shader")));
        base.extend(ins(OP_MEMORY_MODEL, &[0, 1]));
        base.extend(ins(OP_ENTRY_POINT, &[5365, 1, 0x6e69_616d, 0, 2]));
        let dec_pos = base.len();
        base.extend(ins(OP_TYPE_VOID, &[3]));
        base.extend(ins(OP_TYPE_FUNCTION, &[4, 3]));
        base.extend(ins(OP_TYPE_INT, &[5, 32, 0]));
        base.extend(ins(OP_CONSTANT, &[5, 7, 8]));
        base.extend(ins(OP_TYPE_ARRAY, &[8, 5, 7]));
        base.extend(ins(OP_TYPE_POINTER, &[9, SC_TASK_PAYLOAD_EXT, 8]));
        base.extend(ins(OP_TYPE_POINTER, &[10, SC_TASK_PAYLOAD_EXT, 5]));
        base.extend(ins(OP_VARIABLE, &[9, 2, SC_TASK_PAYLOAD_EXT]));
        base.extend(ins(OP_FUNCTION, &[3, 1, 0, 4]));
        base.extend(ins(OP_LABEL, &[11]));
        // Clean 0-index alias %15 -> element %12 -> OpLoad %13.
        base.extend(ins(OP_ACCESS_CHAIN, &[9, 15, 2]));
        base.extend(ins(OP_ACCESS_CHAIN, &[10, 12, 15, 7]));
        base.extend(ins(OP_LOAD, &[5, 13, 12]));
        base.extend(ins(OP_RETURN, &[]));
        base.extend(ins(OP_FUNCTION_END, &[]));
        assert!(memu_payload_direct_ok(&base, 2));

        let with_dec = |dec: Vec<u32>| {
            let mut m = base.clone();
            m.splice(dec_pos..dec_pos, dec);
            m
        };
        assert!(!memu_payload_direct_ok(&with_dec(ins(OP_DECORATE, &[15, DEC_RELAXED_PRECISION])), 2));
        assert!(!memu_payload_direct_ok(&with_dec(ins(OP_GROUP_DECORATE, &[16, 2])), 2));
        assert!(!memu_payload_direct_ok(&with_dec(ins(OP_GROUP_MEMBER_DECORATE, &[16, 2, 0])), 2));
        // Member literal equal to payload ID (2) on a non-payload target (17) is not a payload reference.
        assert!(memu_payload_direct_ok(&with_dec(ins(OP_GROUP_MEMBER_DECORATE, &[16, 17, 2])), 2));
        assert!(!memu_payload_direct_ok(&with_dec(ins(OP_DECORATE_ID, &[16, 47, 2])), 2));
        // Decoration enum literal equal to payload ID (2) in OpDecorateId is not a payload reference.
        assert!(memu_payload_direct_ok(&with_dec(ins(OP_DECORATE_ID, &[16, 2, 7])), 2));
        // Malformed len == 1 OpDecorateId fails closed without panicking.
        assert!(!memu_payload_direct_ok(&with_dec(ins(OP_DECORATE_ID, &[])), 2));
    }

    #[test]
    fn has_result_covers_rare_void_and_atomic_umax() {
        for op in [220, 221, 256, 257, 260] {
            assert!(!has_result(op), "opcode {op} has no result");
        }
        assert!(has_result(OP_ATOMIC_U_MAX));
    }
}
