// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Opt-in (`DM_VK_RAWLOAD=1`) last-entry cache around wide 16-byte raw global load helpers.
//!
//! Translators emit a helper `H(lo, hi) -> int` that scans the `gmem_map` pool table (8-word
//! entries: start lo/hi, end lo/hi, delta lo/hi, chunk hint, spare), updates a module-level
//! `Private` uint index `L`, loads a `uvec4` via `OpConvertUToPtr`, stores words 1..3 into a
//! `Private` array `A`, and returns one word. Inlining `H` at dozens of call sites causes heavy
//! register pressure on tile GPUs.
//!
//! This pass wraps `H` with `G(lo, hi)` backed by six `Private` `u32` words `K0..K5` holding
//! `(start_lo, start_hi, end_lo, end_hi, delta_lo, delta_hi)` initialized to an empty range
//! (`start = ~0, end = 0`). When `start <= addr < end`, `G` loads through the cached delta with
//! no pool-table read; otherwise `G` calls `H` and refreshes `K0..K5` from `table[8 * L + 0..6]`.
//! Every call site of `H` is redirected to `G`. Fails closed (returns `None`) whenever the module
//! does not match the exact structural contract, writes the pool table, or touches `L` outside `H`.

use crate::operands::Ids;
use crate::spv::*;

const OP_U_GREATER_THAN: u32 = 172;
const OP_U_GREATER_THAN_EQUAL: u32 = 174;

const MAX_MEM_WORDS: usize = 4;
const MAX_PRIV_STORES: usize = 4;
const MAX_PRIV_WORDS: usize = 32;
const MAX_EXTRACTS: usize = 16;
const MAX_CAST_HOPS: usize = 8;
#[cfg(test)]
const SPIRV_VERSION_1_3: u32 = 0x0001_0300;
const SPIRV_VERSION_1_4: u32 = 0x0001_0400;
const CONST_VALS: [u32; 10] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 0xffff_ffff];
const CONST_ONES: usize = 9;

#[inline]
fn hdr(len: usize, op: u32) -> u32 {
    ((len as u32) << 16) | op
}

#[inline]
fn is_term(op: u32) -> bool {
    matches!(
        op,
        OP_BRANCH | OP_BRANCH_CONDITIONAL | OP_SWITCH | OP_KILL | OP_RETURN | OP_RETURN_VALUE
            | OP_UNREACHABLE | OP_TERMINATE_INVOCATION
    )
}

#[inline]
fn has_result(op: u32) -> bool {
    !matches!(
        op,
        OP_NOP
            | OP_NAME
            | OP_MEMBER_NAME
            | OP_LINE
            | OP_NO_LINE
            | OP_EXTENSION
            | OP_MEMORY_MODEL
            | OP_ENTRY_POINT
            | OP_EXECUTION_MODE
            | OP_EXECUTION_MODE_ID
            | OP_CAPABILITY
            | OP_FUNCTION_END
            | OP_STORE
            | OP_COPY_MEMORY
            | OP_COPY_MEMORY_SIZED
            | OP_DECORATE
            | OP_MEMBER_DECORATE
            | OP_DECORATION_GROUP
            | OP_GROUP_DECORATE
            | OP_GROUP_MEMBER_DECORATE
            | OP_DECORATE_ID
            | OP_DECORATE_STRING
            | OP_MEMBER_DECORATE_STRING
            | OP_IMAGE_WRITE
            | OP_EMIT_VERTEX
            | OP_END_PRIMITIVE
            | OP_EMIT_STREAM_VERTEX
            | OP_END_STREAM_PRIMITIVE
            | OP_CONTROL_BARRIER
            | OP_MEMORY_BARRIER
            | OP_ATOMIC_STORE
            | OP_LOOP_MERGE
            | OP_SELECTION_MERGE
            | OP_BRANCH
            | OP_BRANCH_CONDITIONAL
            | OP_SWITCH
            | OP_KILL
            | OP_RETURN
            | OP_RETURN_VALUE
            | OP_UNREACHABLE
            | OP_TERMINATE_INVOCATION
            | OP_EMIT_MESH_TASKS_EXT
            | OP_SET_MESH_OUTPUTS_EXT
    )
}

struct ModView<'a> {
    w: &'a [u32],
    first_fn: usize,
    def_at: Vec<usize>,
}

impl<'a> ModView<'a> {
    #[inline]
    fn word(&self, id: u32, k: usize) -> u32 {
        let Some(&at) = self.def_at.get(id as usize) else {
            return 0;
        };
        if at == 0 {
            return 0;
        }
        let len = (self.w[at] >> 16) as usize;
        if k < len { self.w[at + k] } else { 0 }
    }

    #[inline]
    fn op(&self, id: u32) -> u32 {
        self.word(id, 0) & 0xffff
    }

    #[inline]
    fn is_i32(&self, ty: u32) -> bool {
        self.op(ty) == OP_TYPE_INT && self.word(ty, 2) == 32
    }

    #[inline]
    fn is_u32(&self, ty: u32) -> bool {
        self.is_i32(ty) && self.word(ty, 3) == 0
    }

    #[inline]
    fn is_uvec4(&self, ty: u32) -> bool {
        self.op(ty) == OP_TYPE_VECTOR && self.word(ty, 3) == 4 && self.is_u32(self.word(ty, 2))
    }

    #[inline]
    fn global_var_sc(&self, v: u32) -> Option<u32> {
        let at = *self.def_at.get(v as usize)?;
        (at != 0 && at < self.first_fn && (self.w[at] & 0xffff) == OP_VARIABLE)
            .then(|| self.word(v, 3))
    }

    #[inline]
    fn pointee(&self, ptr_ty: u32, sc: u32) -> u32 {
        if self.op(ptr_ty) == OP_TYPE_POINTER && self.word(ptr_ty, 2) == sc {
            self.word(ptr_ty, 3)
        } else {
            0
        }
    }

    #[inline]
    fn insn(&self, at: usize) -> &'a [u32] {
        let len = (self.w[at] >> 16) as usize;
        &self.w[at..at + len]
    }
}

#[derive(Clone, Copy, Default)]
struct PrivStore {
    ptr_ty: u32,
    idx_const: u32,
    comp: u32,
}

#[derive(Default)]
struct WideHelper {
    fn_id: u32,
    fn_ty: u32,
    ret_ty: u32,
    param_ty: [u32; 2],
    phys_ptr_ty: u32,
    vec_ty: u32,
    mem_ops: [u32; MAX_MEM_WORDS],
    n_mem_ops: usize,
    table_var: u32,
    table_ptr_ty: u32,
    const_zero: u32,
    last_idx_var: u32,
    last_idx_ptr_ty: u32,
    priv_arr: u32,
    stores: [PrivStore; MAX_PRIV_STORES],
    n_stores: usize,
    ret_comp: u32,
}

struct EmitIds {
    t_bool: u32,
    t_u32: u32,
    t_v2: u32,
    t_u64: u32,
    consts: [u32; CONST_VALS.len()],
    cache_vars: [u32; 6],
}

fn fn_params(m: &ModView<'_>, start: usize, end: usize) -> (usize, [u32; 2], usize) {
    let mut b = start + (m.w[start] >> 16) as usize;
    let mut pt = [0u32; 2];
    let mut np = 0usize;
    while b < end && (m.w[b] & 0xffff) == OP_FUNCTION_PARAMETER {
        let len = (m.w[b] >> 16) as usize;
        if np < 2 && len >= 3 {
            pt[np] = m.w[b + 1];
        }
        np += 1;
        b += len;
    }
    (np, pt, b)
}

fn count_uses(ids: &mut Ids, ins: &[u32], target: u32) -> usize {
    if !ins[1..].contains(&target) {
        return 0;
    }
    ids.read(ins);
    ids.positions
        .iter()
        .filter(|&&pos| ins[pos as usize] == target)
        .count()
}

fn analyse_helper(m: &ModView<'_>, ids: &mut Ids, start: usize, end: usize) -> Option<WideHelper> {
    let w = m.w;
    let mut cand = false;
    let mut i = start;
    while i < end {
        let ins = m.insn(i);
        if (ins[0] & 0xffff) == OP_CONVERT_U_TO_PTR
            && ins.len() >= 4
            && m.is_uvec4(m.pointee(ins[1], SC_PHYSICAL_STORAGE_BUFFER))
        {
            cand = true;
        }
        i += ins.len();
    }
    if !cand || (w[start] >> 16) < 5 {
        return None;
    }
    let (np, pt, body) = fn_params(m, start, end);
    let mut h = WideHelper {
        fn_id: w[start + 2],
        ret_ty: w[start + 1],
        fn_ty: w[start + 4],
        param_ty: pt,
        ..WideHelper::default()
    };
    if np != 2 || !m.is_i32(h.ret_ty) || !m.is_i32(pt[0]) || !m.is_i32(pt[1]) {
        return None;
    }

    // Exactly one physical uvec4 pointer read by one OpLoad.
    let mut n_cu = 0usize;
    let mut cu_at = 0usize;
    i = start;
    while i < end {
        let ins = m.insn(i);
        if (ins[0] & 0xffff) == OP_CONVERT_U_TO_PTR {
            n_cu += 1;
            cu_at = i;
        }
        i += ins.len();
    }
    let cu = m.insn(cu_at);
    if n_cu != 1 || cu.len() < 4 {
        return None;
    }
    h.phys_ptr_ty = cu[1];
    let phys_ptr = cu[2];
    let mut n_use = 0usize;
    let mut ld_at = 0usize;
    i = body;
    while i < end {
        let ins = m.insn(i);
        let u = count_uses(ids, ins, phys_ptr);
        if u > 0 {
            n_use += u;
            ld_at = i;
        }
        i += ins.len();
    }
    let ld = m.insn(ld_at);
    if n_use != 1 || (ld[0] & 0xffff) != OP_LOAD || ld.len() < 4 || ld[3] != phys_ptr {
        return None;
    }
    h.vec_ty = ld[1];
    let loaded_vec = ld[2];
    let n_mem = ld.len() - 4;
    if n_mem > MAX_MEM_WORDS {
        return None;
    }
    h.n_mem_ops = n_mem;
    h.mem_ops[..n_mem].copy_from_slice(&ld[4..]);

    // No calls, atomics, barriers, kills, emits, or stores outside Private/Function.
    i = body;
    while i < end {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        if op == OP_FUNCTION_CALL
            || op == OP_COPY_MEMORY
            || op == OP_COPY_MEMORY_SIZED
            || op == OP_IMAGE_WRITE
            || (OP_ATOMIC_LOAD..=OP_ATOMIC_XOR).contains(&op)
            || op == OP_CONTROL_BARRIER
            || op == OP_MEMORY_BARRIER
            || op == OP_KILL
            || (OP_EMIT_VERTEX..=OP_END_STREAM_PRIMITIVE).contains(&op)
        {
            return None;
        }
        if op == OP_STORE {
            let mut p = if ins.len() >= 3 { ins[1] } else { 0 };
            if matches!(m.op(p), OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN) {
                p = m.word(p, 3);
            }
            let sc = if m.op(p) == OP_VARIABLE {
                m.word(p, 3)
            } else {
                u32::MAX
            };
            if sc != SC_PRIVATE && sc != SC_FUNCTION {
                return None;
            }
        }
        i += ins.len();
    }

    // Pool table must be one Uniform/StorageBuffer variable read as [table, 0, word].
    let mut n_ch = 0usize;
    i = body;
    while i < end {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        if matches!(op, OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN) && ins.len() >= 4 {
            let sc = m.global_var_sc(ins[3]);
            if matches!(sc, Some(SC_UNIFORM | SC_STORAGE_BUFFER)) {
                if h.table_var == 0 {
                    h.table_var = ins[3];
                    h.table_ptr_ty = ins[1];
                    h.const_zero = if ins.len() >= 5 { ins[4] } else { 0 };
                }
                if op != OP_ACCESS_CHAIN
                    || ins.len() != 6
                    || ins[3] != h.table_var
                    || ins[1] != h.table_ptr_ty
                    || m.op(ins[4]) != OP_CONSTANT
                    || m.word(ins[4], 3) != 0
                {
                    return None;
                }
                n_ch += 1;
            }
        }
        i += ins.len();
    }
    let table_sc = m.global_var_sc(h.table_var)?;
    if n_ch < 6 || !m.is_u32(m.pointee(h.table_ptr_ty, table_sc)) {
        return None;
    }

    // One module-level Private u32 index variable loaded and stored exactly once.
    let mut privs = [(0u32, 0u32, 0u32); MAX_PRIV_WORDS];
    let mut n_priv = 0usize;
    i = body;
    while i < end {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        let x = if op == OP_LOAD && ins.len() >= 4 {
            ins[3]
        } else if op == OP_STORE && ins.len() >= 3 {
            ins[1]
        } else {
            0
        };
        if x != 0
            && m.global_var_sc(x) == Some(SC_PRIVATE)
            && m.is_u32(m.pointee(m.word(x, 1), SC_PRIVATE))
        {
            let pos = if let Some(k) = privs[..n_priv].iter().position(|&(id, _, _)| id == x) {
                k
            } else {
                if n_priv == MAX_PRIV_WORDS {
                    return None;
                }
                privs[n_priv] = (x, 0, 0);
                let k = n_priv;
                n_priv += 1;
                k
            };
            if op == OP_LOAD {
                privs[pos].1 += 1;
            } else {
                privs[pos].2 += 1;
            }
        }
        i += ins.len();
    }
    for &(id, loads, stores) in &privs[..n_priv] {
        if loads > 0 && stores > 0 {
            if h.last_idx_var != 0 || stores != 1 {
                return None;
            }
            h.last_idx_var = id;
            h.last_idx_ptr_ty = m.word(id, 1);
        }
    }
    if h.last_idx_var == 0 {
        return None;
    }

    // Load block: extracted words stored into one Private array at constant indices, one returned.
    let mut blk_start = body;
    i = body;
    while i < end && i <= ld_at {
        let ins = m.insn(i);
        if (ins[0] & 0xffff) == OP_LABEL {
            blk_start = i;
        }
        i += ins.len();
    }
    let mut ex = [(0u32, 0u32); MAX_EXTRACTS];
    let mut n_ex = 0usize;
    let mut n_ret = 0usize;
    i = blk_start;
    while i < end {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        if op == OP_COMPOSITE_EXTRACT && ins.len() == 5 && ins[3] == loaded_vec {
            if n_ex == MAX_EXTRACTS || ins[4] > 3 {
                return None;
            }
            ex[n_ex] = (ins[2], ins[4]);
            n_ex += 1;
        } else if op == OP_STORE {
            if ins.len() < 3 {
                return None;
            }
            let p = ins[1];
            let val = ins[2];
            let &(_, comp) = ex[..n_ex].iter().find(|&&(id, _)| id == val)?;
            let base = m.word(p, 3);
            if m.op(p) != OP_ACCESS_CHAIN
                || (m.word(p, 0) >> 16) != 5
                || m.global_var_sc(base) != Some(SC_PRIVATE)
                || m.op(m.word(p, 4)) != OP_CONSTANT
                || (h.priv_arr != 0 && base != h.priv_arr)
                || h.n_stores == MAX_PRIV_STORES
            {
                return None;
            }
            h.priv_arr = base;
            h.stores[h.n_stores] = PrivStore {
                ptr_ty: m.word(p, 1),
                idx_const: m.word(p, 4),
                comp,
            };
            h.n_stores += 1;
        } else if op == OP_RETURN_VALUE && ins.len() >= 2 {
            let mut x = ins[1];
            for _ in 0..MAX_CAST_HOPS {
                if matches!(m.op(x), OP_BITCAST | OP_COPY_OBJECT) {
                    x = m.word(x, 3);
                } else {
                    break;
                }
            }
            let &(_, comp) = ex[..n_ex].iter().find(|&&(id, _)| id == x)?;
            h.ret_comp = comp;
            n_ret += 1;
        }
        if is_term(op) {
            break;
        }
        i += ins.len();
    }
    (n_ret == 1).then_some(h)
}

fn emit_as_u32(out: &mut Vec<u32>, nb: &mut u32, t: &EmitIds, ty: u32, val: u32) -> u32 {
    if ty == t.t_u32 {
        return val;
    }
    let r = *nb;
    *nb += 1;
    out.extend_from_slice(&[hdr(4, OP_BITCAST), t.t_u32, r, val]);
    r
}

fn emit_add_u64(
    out: &mut Vec<u32>,
    nb: &mut u32,
    t: &EmitIds,
    lo: u32,
    hi: u32,
    dlo: u32,
    dhi: u32,
) -> (u32, u32) {
    let al = *nb;
    let c = *nb + 1;
    let cy = *nb + 2;
    let s = *nb + 3;
    let ah = *nb + 4;
    *nb += 5;
    out.extend_from_slice(&[
        hdr(5, OP_IADD), t.t_u32, al, lo, dlo,
        hdr(5, OP_U_LESS_THAN), t.t_bool, c, al, lo,
        hdr(6, OP_SELECT), t.t_u32, cy, c, t.consts[1], t.consts[0],
        hdr(5, OP_IADD), t.t_u32, s, hi, dhi,
        hdr(5, OP_IADD), t.t_u32, ah, s, cy,
    ]);
    (al, ah)
}

fn emit_wrapper(out: &mut Vec<u32>, nb: &mut u32, h: &WideHelper, t: &EmitIds, g_id: u32) {
    let plo = *nb;
    let phi = *nb + 1;
    let l_entry = *nb + 2;
    let l_hit = *nb + 3;
    let l_miss = *nb + 4;
    let l_merge = *nb + 5;
    *nb += 6;

    out.extend_from_slice(&[
        hdr(5, OP_FUNCTION), h.ret_ty, g_id, 0, h.fn_ty,
        hdr(3, OP_FUNCTION_PARAMETER), h.param_ty[0], plo,
        hdr(3, OP_FUNCTION_PARAMETER), h.param_ty[1], phi,
        hdr(2, OP_LABEL), l_entry,
    ]);
    let lo = emit_as_u32(out, nb, t, h.param_ty[0], plo);
    let hi = emit_as_u32(out, nb, t, h.param_ty[1], phi);

    let mut k = [0u32; 6];
    for (idx, slot) in k.iter_mut().enumerate() {
        *slot = *nb;
        *nb += 1;
        out.extend_from_slice(&[hdr(4, OP_LOAD), t.t_u32, *slot, t.cache_vars[idx]]);
    }

    let mut b = [0u32; 11];
    for slot in &mut b {
        *slot = *nb;
        *nb += 1;
    }
    // start <= addr < end as 64-bit unsigned pairs: (hi:lo) >= (k1:k0) && (hi:lo) < (k3:k2).
    out.extend_from_slice(&[
        hdr(5, OP_U_GREATER_THAN), t.t_bool, b[0], hi, k[1],
        hdr(5, OP_I_EQUAL), t.t_bool, b[1], hi, k[1],
        hdr(5, OP_U_GREATER_THAN_EQUAL), t.t_bool, b[2], lo, k[0],
        hdr(5, OP_LOGICAL_AND), t.t_bool, b[3], b[1], b[2],
        hdr(5, OP_LOGICAL_OR), t.t_bool, b[4], b[0], b[3],
        hdr(5, OP_U_LESS_THAN), t.t_bool, b[5], hi, k[3],
        hdr(5, OP_I_EQUAL), t.t_bool, b[6], hi, k[3],
        hdr(5, OP_U_LESS_THAN), t.t_bool, b[7], lo, k[2],
        hdr(5, OP_LOGICAL_AND), t.t_bool, b[8], b[6], b[7],
        hdr(5, OP_LOGICAL_OR), t.t_bool, b[9], b[5], b[8],
        hdr(5, OP_LOGICAL_AND), t.t_bool, b[10], b[4], b[9],
        hdr(3, OP_SELECTION_MERGE), l_merge, 0,
        hdr(4, OP_BRANCH_CONDITIONAL), b[10], l_hit, l_miss,
        hdr(2, OP_LABEL), l_hit,
    ]);

    let (al, ah) = emit_add_u64(out, nb, t, lo, hi, k[4], k[5]);
    let cc = *nb;
    let a64 = *nb + 1;
    let ptr = *nb + 2;
    let vec = *nb + 3;
    *nb += 4;
    out.extend_from_slice(&[
        hdr(5, OP_COMPOSITE_CONSTRUCT), t.t_v2, cc, al, ah,
        hdr(4, OP_BITCAST), t.t_u64, a64, cc,
        hdr(4, OP_CONVERT_U_TO_PTR), h.phys_ptr_ty, ptr, a64,
        hdr(4 + h.n_mem_ops, OP_LOAD), h.vec_ty, vec, ptr,
    ]);
    out.extend_from_slice(&h.mem_ops[..h.n_mem_ops]);

    for s in &h.stores[..h.n_stores] {
        let ex_id = *nb;
        let p_id = *nb + 1;
        *nb += 2;
        out.extend_from_slice(&[
            hdr(5, OP_COMPOSITE_EXTRACT), t.t_u32, ex_id, vec, s.comp,
            hdr(5, OP_ACCESS_CHAIN), s.ptr_ty, p_id, h.priv_arr, s.idx_const,
            hdr(3, OP_STORE), p_id, ex_id,
        ]);
    }
    let rx = *nb;
    *nb += 1;
    out.extend_from_slice(&[hdr(5, OP_COMPOSITE_EXTRACT), t.t_u32, rx, vec, h.ret_comp]);
    let r_hit = if h.ret_ty == t.t_u32 {
        rx
    } else {
        let cast = *nb;
        *nb += 1;
        out.extend_from_slice(&[hdr(4, OP_BITCAST), h.ret_ty, cast, rx]);
        cast
    };

    let r_miss = *nb;
    let idx_val = *nb + 1;
    let idx_mul = *nb + 2;
    *nb += 3;
    out.extend_from_slice(&[
        hdr(2, OP_BRANCH), l_merge,
        hdr(2, OP_LABEL), l_miss,
        hdr(6, OP_FUNCTION_CALL), h.ret_ty, r_miss, h.fn_id, plo, phi,
        hdr(4, OP_LOAD), t.t_u32, idx_val, h.last_idx_var,
        hdr(5, OP_I_MUL), t.t_u32, idx_mul, idx_val, t.consts[8],
    ]);
    for n in 0..6 {
        let word_idx = *nb;
        let tbl_ptr = *nb + 1;
        let word_val = *nb + 2;
        *nb += 3;
        out.extend_from_slice(&[
            hdr(5, OP_IADD), t.t_u32, word_idx, idx_mul, t.consts[n],
            hdr(6, OP_ACCESS_CHAIN), h.table_ptr_ty, tbl_ptr, h.table_var, h.const_zero, word_idx,
            hdr(4, OP_LOAD), t.t_u32, word_val, tbl_ptr,
            hdr(3, OP_STORE), t.cache_vars[n], word_val,
        ]);
    }
    let r_final = *nb;
    *nb += 1;
    out.extend_from_slice(&[
        hdr(2, OP_BRANCH), l_merge,
        hdr(2, OP_LABEL), l_merge,
        hdr(7, OP_PHI), h.ret_ty, r_final, r_hit, l_hit, r_miss, l_miss,
        hdr(2, OP_RETURN_VALUE), r_final,
        hdr(1, OP_FUNCTION_END),
    ]);
}

/// Rewrites wide 16-byte raw global load helper calls in `words` to check a 6-word `Private`
/// last-entry cache first. Returns `Some((rewritten_words, redirected_call_count))` on match.
pub(crate) fn cache_wide_raw_loads(words: &[u32]) -> Option<(Vec<u32>, usize)> {
    if words.len() < 5 || words[0] != SPV_MAGIC {
        return None;
    }
    // Fast skip: modules without physical pointer conversion have no raw global load helper.
    let mut has_phys = false;
    let mut i = 5usize;
    while i < words.len() {
        let len = (words[i] >> 16) as usize;
        if len == 0 || i + len > words.len() {
            return None;
        }
        has_phys |= (words[i] & 0xffff) == OP_CONVERT_U_TO_PTR;
        i += len;
    }
    if !has_phys {
        return None;
    }

    let bound = words[3];
    if bound == 0 || bound > 0x0040_0000 {
        return None;
    }
    let mut m = ModView {
        w: words,
        first_fn: words.len(),
        def_at: crate::words::table::<usize>(bound as usize)?,
    };

    let mut entry_id = 0u32;
    let mut entry_at = 0usize;
    let mut t_bool = 0u32;
    let mut t_v2 = 0u32;
    let mut t_u64 = 0u32;
    let mut fns = Vec::new();
    let mut open_fn: Option<usize> = None;

    i = 5;
    while i < words.len() {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        if op == OP_FUNCTION {
            if m.first_fn == words.len() {
                m.first_fn = i;
            }
            if open_fn.is_some() || ins.len() < 5 {
                return None;
            }
            open_fn = Some(i);
        } else if op == OP_FUNCTION_END {
            let start = open_fn.take()?;
            fns.push((start, i));
        } else if i >= m.first_fn && open_fn.is_none() {
            return None;
        }
        let mut r = 0u32;
        if i < m.first_fn {
            if (OP_TYPE_VOID..=OP_TYPE_FORWARD_POINTER).contains(&op) && ins.len() >= 2 {
                r = ins[1];
            } else if matches!(
                op,
                OP_CONSTANT | OP_CONSTANT_NULL | OP_VARIABLE | OP_CONSTANT_TRUE
                    | OP_CONSTANT_FALSE | OP_CONSTANT_COMPOSITE
            ) && ins.len() >= 3
            {
                r = ins[2];
            }
            if op == OP_TYPE_BOOL && ins.len() >= 2 {
                t_bool = ins[1];
            } else if op == OP_TYPE_INT && ins.len() >= 4 && ins[3] == 0 && ins[2] == 64 {
                t_u64 = ins[1];
            } else if op == OP_ENTRY_POINT && ins.len() >= 3 && entry_at == 0 {
                entry_at = i;
                entry_id = ins[2];
            }
        } else if op == OP_LABEL && ins.len() >= 2 {
            r = ins[1];
        } else if has_result(op) && ins.len() >= 3 {
            r = ins[2];
        }
        if r != 0 && (r as usize) < m.def_at.len() {
            m.def_at[r as usize] = i;
        }
        i += ins.len();
    }
    if open_fn.is_some() || fns.is_empty() || entry_at == 0 {
        return None;
    }

    let mut ids = Ids::default();
    let mut found: Option<WideHelper> = None;
    for &(start, end) in &fns {
        if words[start + 2] == entry_id {
            continue;
        }
        if let Some(h) = analyse_helper(&m, &mut ids, start, end) {
            if found.is_some() {
                return None;
            }
            found = Some(h);
        }
    }
    let h = found?;
    let t_u32 = m.pointee(h.last_idx_ptr_ty, SC_PRIVATE);
    let table_sc = m.global_var_sc(h.table_var)?;
    if t_u32 == 0
        || m.pointee(h.table_ptr_ty, table_sc) != t_u32
        || m.word(h.vec_ty, 2) != t_u32
        || !h.stores[..h.n_stores]
            .iter()
            .all(|s| m.pointee(s.ptr_ty, SC_PRIVATE) == t_u32)
    {
        return None;
    }
    // Find a matching uvec2 type using the exact `t_u32` ID.
    let mut scan = 5usize;
    while scan < m.first_fn {
        let ins = m.insn(scan);
        if (ins[0] & 0xffff) == OP_TYPE_VECTOR && ins.len() >= 4 && ins[2] == t_u32 && ins[3] == 2 {
            t_v2 = ins[1];
            break;
        }
        scan += ins.len();
    }

    // Reject if anything outside `H` touches `L` or writes to the pool table.
    let mut call_count = 0usize;
    for &(start, end) in &fns {
        if words[start + 2] == h.fn_id {
            continue;
        }
        let mut at = start + (words[start] >> 16) as usize;
        while at < end {
            let ins = m.insn(at);
            let op = ins[0] & 0xffff;
            if count_uses(&mut ids, ins, h.last_idx_var) > 0 {
                return None;
            }
            if op == OP_FUNCTION_CALL && ins.len() >= 4 && ins[3] == h.fn_id {
                call_count += 1;
            }
            let mut p = if matches!(
                op,
                OP_STORE | OP_COPY_MEMORY | OP_COPY_MEMORY_SIZED | OP_ATOMIC_STORE
            ) && ins.len() >= 2
            {
                ins[1]
            } else if (OP_ATOMIC_EXCHANGE..=OP_ATOMIC_XOR).contains(&op) && ins.len() >= 4 {
                ins[3]
            } else {
                0
            };
            for _ in 0..MAX_CAST_HOPS {
                if matches!(
                    m.op(p),
                    OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN | OP_PTR_ACCESS_CHAIN | OP_COPY_OBJECT
                ) {
                    p = m.word(p, 3);
                } else {
                    break;
                }
            }
            if p != 0 && p == h.table_var {
                return None;
            }
            at += ins.len();
        }
    }
    if call_count == 0 {
        return None;
    }

    let mut nb = bound;
    let mk_bool = if t_bool == 0 {
        let id = nb;
        nb += 1;
        t_bool = id;
        id
    } else {
        0
    };
    let mk_v2 = if t_v2 == 0 {
        let id = nb;
        nb += 1;
        t_v2 = id;
        id
    } else {
        0
    };
    let mk_u64 = if t_u64 == 0 {
        let id = nb;
        nb += 1;
        t_u64 = id;
        id
    } else {
        0
    };
    let mut consts = [0u32; CONST_VALS.len()];
    for slot in &mut consts {
        *slot = nb;
        nb += 1;
    }
    let mut cache_vars = [0u32; 6];
    for slot in &mut cache_vars {
        *slot = nb;
        nb += 1;
    }
    let g_id = nb;
    nb += 1;
    let emit_ids = EmitIds {
        t_bool,
        t_u32,
        t_v2,
        t_u64,
        consts,
        cache_vars,
    };

    let mut out = Vec::with_capacity(words.len() + 256);
    out.extend_from_slice(&words[..5]);
    i = 5;
    let mut redirected = 0usize;
    while i < words.len() {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        if i == m.first_fn {
            if mk_bool != 0 {
                out.extend_from_slice(&[hdr(2, OP_TYPE_BOOL), mk_bool]);
            }
            if mk_v2 != 0 {
                out.extend_from_slice(&[hdr(4, OP_TYPE_VECTOR), mk_v2, emit_ids.t_u32, 2]);
            }
            if mk_u64 != 0 {
                out.extend_from_slice(&[hdr(4, OP_TYPE_INT), mk_u64, 64, 0]);
            }
            for (&cid, &val) in emit_ids.consts.iter().zip(CONST_VALS.iter()) {
                out.extend_from_slice(&[hdr(4, OP_CONSTANT), emit_ids.t_u32, cid, val]);
            }
            for (idx, &kv) in emit_ids.cache_vars.iter().enumerate() {
                let init = emit_ids.consts[if idx < 2 { CONST_ONES } else { 0 }];
                out.extend_from_slice(&[hdr(5, OP_VARIABLE), h.last_idx_ptr_ty, kv, SC_PRIVATE, init]);
            }
        }
        if op == OP_ENTRY_POINT && words[1] >= SPIRV_VERSION_1_4 {
            out.push(hdr(ins.len() + 6, OP_ENTRY_POINT));
            out.extend_from_slice(&ins[1..]);
            out.extend_from_slice(&emit_ids.cache_vars);
        } else if op == OP_FUNCTION_CALL && ins.len() >= 4 && ins[3] == h.fn_id {
            out.extend_from_slice(ins);
            let base = out.len() - ins.len();
            out[base + 3] = g_id;
            redirected += 1;
        } else {
            out.extend_from_slice(ins);
        }
        i += ins.len();
    }
    emit_wrapper(&mut out, &mut nb, &h, &emit_ids, g_id);
    out[3] = nb;
    Some((out, redirected))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_synthetic_module(version: u32) -> Vec<u32> {
        let mut w = vec![SPV_MAGIC, version, 0, 64, 0];
        // Entry point main (%1)
        w.extend_from_slice(&[hdr(4, OP_ENTRY_POINT), MODEL_VERTEX, 1, 0x6e69_616d]);
        // Wait: "main\0" is 2 words (0x6e69616d, 0x00000000).
        w[5] = hdr(5, OP_ENTRY_POINT);
        w.push(0);
        // Types & vars
        w.extend_from_slice(&[
            hdr(2, OP_TYPE_VOID), 2,
            hdr(2, OP_TYPE_BOOL), 3,
            hdr(4, OP_TYPE_INT), 4, 32, 0, // u32
            hdr(4, OP_TYPE_INT), 5, 32, 1, // i32
            hdr(4, OP_TYPE_INT), 6, 64, 0, // u64
            hdr(4, OP_TYPE_VECTOR), 7, 4, 4, // uvec4
            hdr(3, OP_TYPE_FUNCTION), 8, 2, // void ()
            hdr(5, OP_TYPE_FUNCTION), 9, 5, 5, 5, // i32 (i32, i32)
            hdr(4, OP_TYPE_POINTER), 10, SC_PHYSICAL_STORAGE_BUFFER, 7,
            hdr(4, OP_TYPE_POINTER), 11, SC_STORAGE_BUFFER, 4,
            hdr(4, OP_TYPE_POINTER), 12, SC_PRIVATE, 4,
            hdr(3, OP_TYPE_RUNTIME_ARRAY), 13, 4,
            hdr(3, OP_TYPE_STRUCT), 14, 13,
            hdr(4, OP_TYPE_POINTER), 15, SC_STORAGE_BUFFER, 14,
            hdr(4, OP_CONSTANT), 4, 16, 0, // c0
            hdr(4, OP_CONSTANT), 4, 17, 1, // c1
            hdr(4, OP_TYPE_ARRAY), 18, 4, 17, // u32[1]
            hdr(4, OP_TYPE_POINTER), 19, SC_PRIVATE, 18,
            hdr(4, OP_VARIABLE), 15, 20, SC_STORAGE_BUFFER, // pool table
            hdr(4, OP_VARIABLE), 12, 21, SC_PRIVATE, // last_idx
            hdr(4, OP_VARIABLE), 19, 22, SC_PRIVATE, // priv_arr
            hdr(4, OP_CONSTANT), 5, 23, 0, // i32 0
            hdr(4, OP_CONSTANT), 6, 24, 0, // u64 0 (lo)
        ]);
        // Fix u64 constant: needs 4 words [hdr(5), 6, 24, 0, 0].
        let c64 = w.len() - 4;
        w[c64] = hdr(5, OP_CONSTANT);
        w.push(0);
        // main (%1) calls H (%30)
        w.extend_from_slice(&[
            hdr(5, OP_FUNCTION), 2, 1, 0, 8,
            hdr(2, OP_LABEL), 25,
            hdr(6, OP_FUNCTION_CALL), 5, 26, 30, 23, 23,
            hdr(1, OP_RETURN),
            hdr(1, OP_FUNCTION_END),
        ]);
        // Wide helper H (%30)
        w.extend_from_slice(&[
            hdr(5, OP_FUNCTION), 5, 30, 0, 9,
            hdr(3, OP_FUNCTION_PARAMETER), 5, 31,
            hdr(3, OP_FUNCTION_PARAMETER), 5, 32,
            hdr(2, OP_LABEL), 33,
            hdr(4, OP_LOAD), 4, 34, 21, // read last_idx
            hdr(6, OP_ACCESS_CHAIN), 11, 35, 20, 16, 16,
            hdr(6, OP_ACCESS_CHAIN), 11, 36, 20, 16, 16,
            hdr(6, OP_ACCESS_CHAIN), 11, 37, 20, 16, 16,
            hdr(6, OP_ACCESS_CHAIN), 11, 38, 20, 16, 16,
            hdr(6, OP_ACCESS_CHAIN), 11, 39, 20, 16, 16,
            hdr(6, OP_ACCESS_CHAIN), 11, 40, 20, 16, 16,
            hdr(3, OP_STORE), 21, 34, // write last_idx
            hdr(2, OP_BRANCH), 47,
            hdr(2, OP_LABEL), 47,
            hdr(4, OP_CONVERT_U_TO_PTR), 10, 41, 24,
            hdr(6, OP_LOAD), 7, 42, 41, 2, 16, // Aligned 16
            hdr(5, OP_COMPOSITE_EXTRACT), 4, 43, 42, 0,
            hdr(5, OP_COMPOSITE_EXTRACT), 4, 44, 42, 1,
            hdr(5, OP_ACCESS_CHAIN), 12, 45, 22, 16,
            hdr(3, OP_STORE), 45, 44,
            hdr(4, OP_BITCAST), 5, 46, 43,
            hdr(2, OP_RETURN_VALUE), 46,
            hdr(1, OP_FUNCTION_END),
        ]);
        w
    }

    fn verify_stream(words: &[u32]) {
        assert_eq!(words[0], SPV_MAGIC);
        let bound = words[3];
        let mut ids = Ids::default();
        let mut i = 5usize;
        while i < words.len() {
            let len = (words[i] >> 16) as usize;
            assert!(len > 0 && i + len <= words.len());
            let ins = &words[i..i + len];
            if ids.read(ins) && ids.result != 0 {
                assert!(ins[ids.result] < bound, "result id >= bound");
            }
            i += len;
        }
        assert_eq!(i, words.len());
    }

    #[test]
    fn rewrites_wide_helper_and_updates_entry_point_for_1_4() {
        let src = build_synthetic_module(SPIRV_VERSION_1_4);
        let (out, calls) = cache_wide_raw_loads(&src).expect("should rewrite");
        verify_stream(&out);
        assert_eq!(calls, 1);
        assert!(out[3] > src[3]);
        // Entry point must carry 6 additional Private cache variable IDs.
        assert_eq!(out[5] >> 16, 11);
        // Verify redirected call in main targets the new wrapper ID (not 30).
        let mut found_call = None;
        let mut i = 5usize;
        while i < out.len() {
            let len = (out[i] >> 16) as usize;
            if (out[i] & 0xffff) == OP_FUNCTION_CALL && found_call.is_none() {
                found_call = Some(out[i + 3]);
            }
            i += len;
        }
        assert_ne!(found_call, Some(30));
    }

    #[test]
    fn ignores_module_without_physical_pointers() {
        let src = vec![
            SPV_MAGIC, SPV_VERSION_1_3, 0, 8, 0,
            hdr(2, OP_TYPE_VOID), 1,
            hdr(3, OP_TYPE_FUNCTION), 2, 1,
            hdr(5, OP_FUNCTION), 1, 3, 0, 2,
            hdr(2, OP_LABEL), 4,
            hdr(1, OP_RETURN),
            hdr(1, OP_FUNCTION_END),
        ];
        assert!(cache_wide_raw_loads(&src).is_none());
    }

    #[test]
    fn rejects_external_write_to_last_idx() {
        let mut src = build_synthetic_module(SPIRV_VERSION_1_3);
        let ret_pos = src.iter().position(|&w| w == hdr(1, OP_RETURN)).unwrap();
        // Insert OpStore %last_idx %c0 inside main.
        src.splice(ret_pos..ret_pos, [hdr(3, OP_STORE), 21, 16]);
        assert!(cache_wide_raw_loads(&src).is_none());
    }
}
