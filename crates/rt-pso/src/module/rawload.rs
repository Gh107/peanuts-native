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
use rt_config::RawloadWindow;

const OP_U_CONVERT: u32 = 113;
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
/// Upper exclusive bound on the high 32-bit word of a canonical 48-bit guest VA.
const DIRECT_HI_LIMIT: u32 = 0x0001_0000;
const MODEL_FRAGMENT: u32 = 4;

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
    let a = analyse_module(words)?;
    let (h, m) = (a.h, a.m);
    let mut nb = a.bound;
    let mk_bool = if a.t_bool == 0 {
        let id = nb;
        nb += 1;
        id
    } else {
        0
    };
    let t_bool = if mk_bool != 0 { mk_bool } else { a.t_bool };
    let mk_v2 = if a.t_v2 == 0 {
        let id = nb;
        nb += 1;
        id
    } else {
        0
    };
    let t_v2 = if mk_v2 != 0 { mk_v2 } else { a.t_v2 };
    let mk_u64 = if a.t_u64 == 0 {
        let id = nb;
        nb += 1;
        id
    } else {
        0
    };
    let t_u64 = if mk_u64 != 0 { mk_u64 } else { a.t_u64 };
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
        t_u32: a.t_u32,
        t_v2,
        t_u64,
        consts,
        cache_vars,
    };

    let mut out = Vec::with_capacity(words.len() + 256);
    out.extend_from_slice(&words[..5]);
    let mut i = 5usize;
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

struct Analysed<'a> {
    m: ModView<'a>,
    h: WideHelper,
    bound: u32,
    entry_model: u32,
    t_bool: u32,
    t_u32: u32,
    t_v2: u32,
    t_u64: u32,
    fn_count: usize,
    helper_span: (usize, usize),
    all_calls_exact: bool,
    helper_other_refs: bool,
}

fn analyse_module<'a>(words: &'a [u32]) -> Option<Analysed<'a>> {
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
    let mut entry_model = u32::MAX;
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
                entry_model = ins[1];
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
    let mut found: Option<(WideHelper, (usize, usize))> = None;
    for &(start, end) in &fns {
        if words[start + 2] == entry_id {
            continue;
        }
        if let Some(h) = analyse_helper(&m, &mut ids, start, end) {
            if found.is_some() {
                return None;
            }
            found = Some((h, (start, end)));
        }
    }
    let (h, helper_span) = found?;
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
    let mut all_calls_exact = true;
    let mut helper_other_refs = false;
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
                if ins.len() != 6 {
                    all_calls_exact = false;
                }
            } else if count_uses(&mut ids, ins, h.fn_id) > 0 {
                helper_other_refs = true;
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

    Some(Analysed {
        m,
        h,
        bound,
        entry_model,
        t_bool,
        t_u32,
        t_v2,
        t_u64,
        fn_count: fns.len(),
        helper_span,
        all_calls_exact,
        helper_other_refs,
    })
}

struct DirectIds {
    t_bool: u32,
    t_u32: u32,
    t_v2: u32,
    t_u64: u32,
    c_zero: u32,
    c_hi_lim: u32,
    d_id: u32,
}

fn emit_direct_wrapper(out: &mut Vec<u32>, nb: &mut u32, h: &WideHelper, ids: DirectIds) {
    let DirectIds { t_bool, t_u32, t_v2, t_u64, c_zero, c_hi_lim, d_id } = ids;
    let plo = *nb;
    let phi = *nb + 1;
    let l_entry = *nb + 2;
    let l_direct = *nb + 3;
    let l_zero = *nb + 4;
    let l_merge = *nb + 5;
    *nb += 6;

    out.extend_from_slice(&[
        hdr(5, OP_FUNCTION), h.ret_ty, d_id, 0, h.fn_ty,
        hdr(3, OP_FUNCTION_PARAMETER), h.param_ty[0], plo,
        hdr(3, OP_FUNCTION_PARAMETER), h.param_ty[1], phi,
        hdr(2, OP_LABEL), l_entry,
    ]);
    let lo = if h.param_ty[0] == t_u32 {
        plo
    } else {
        let r = *nb;
        *nb += 1;
        out.extend_from_slice(&[hdr(4, OP_BITCAST), t_u32, r, plo]);
        r
    };
    let hi = if h.param_ty[1] == t_u32 {
        phi
    } else {
        let r = *nb;
        *nb += 1;
        out.extend_from_slice(&[hdr(4, OP_BITCAST), t_u32, r, phi]);
        r
    };

    // Guard against null and non-canonical high words (`(lo | hi) != 0 && hi < 0x10000`).
    let or_bits = *nb;
    let non_null = *nb + 1;
    let hi_ok = *nb + 2;
    let in_bounds = *nb + 3;
    *nb += 4;
    out.extend_from_slice(&[
        hdr(5, OP_BITWISE_OR), t_u32, or_bits, lo, hi,
        hdr(5, OP_I_NOT_EQUAL), t_bool, non_null, or_bits, c_zero,
        hdr(5, OP_U_LESS_THAN), t_bool, hi_ok, hi, c_hi_lim,
        hdr(5, OP_LOGICAL_AND), t_bool, in_bounds, non_null, hi_ok,
        hdr(3, OP_SELECTION_MERGE), l_merge, 0,
        hdr(4, OP_BRANCH_CONDITIONAL), in_bounds, l_direct, l_zero,
        hdr(2, OP_LABEL), l_direct,
    ]);

    let cc = *nb;
    let a64 = *nb + 1;
    let ptr = *nb + 2;
    let vec = *nb + 3;
    *nb += 4;
    out.extend_from_slice(&[
        hdr(5, OP_COMPOSITE_CONSTRUCT), t_v2, cc, lo, hi,
        hdr(4, OP_BITCAST), t_u64, a64, cc,
        hdr(4, OP_CONVERT_U_TO_PTR), h.phys_ptr_ty, ptr, a64,
        hdr(4 + h.n_mem_ops, OP_LOAD), h.vec_ty, vec, ptr,
    ]);
    out.extend_from_slice(&h.mem_ops[..h.n_mem_ops]);

    for s in &h.stores[..h.n_stores] {
        let ex_id = *nb;
        let p_id = *nb + 1;
        *nb += 2;
        out.extend_from_slice(&[
            hdr(5, OP_COMPOSITE_EXTRACT), t_u32, ex_id, vec, s.comp,
            hdr(5, OP_ACCESS_CHAIN), s.ptr_ty, p_id, h.priv_arr, s.idx_const,
            hdr(3, OP_STORE), p_id, ex_id,
        ]);
    }
    let rx = *nb;
    *nb += 1;
    out.extend_from_slice(&[hdr(5, OP_COMPOSITE_EXTRACT), t_u32, rx, vec, h.ret_comp]);
    let r_direct = if h.ret_ty == t_u32 {
        rx
    } else {
        let cast = *nb;
        *nb += 1;
        out.extend_from_slice(&[hdr(4, OP_BITCAST), h.ret_ty, cast, rx]);
        cast
    };

    out.extend_from_slice(&[
        hdr(2, OP_BRANCH), l_merge,
        hdr(2, OP_LABEL), l_zero,
    ]);
    for s in &h.stores[..h.n_stores] {
        let p_id = *nb;
        *nb += 1;
        out.extend_from_slice(&[
            hdr(5, OP_ACCESS_CHAIN), s.ptr_ty, p_id, h.priv_arr, s.idx_const,
            hdr(3, OP_STORE), p_id, c_zero,
        ]);
    }
    let r_zero = if h.ret_ty == t_u32 {
        c_zero
    } else {
        let cast = *nb;
        *nb += 1;
        out.extend_from_slice(&[hdr(4, OP_BITCAST), h.ret_ty, cast, c_zero]);
        cast
    };
    let r_final = *nb;
    *nb += 1;
    out.extend_from_slice(&[
        hdr(2, OP_BRANCH), l_merge,
        hdr(2, OP_LABEL), l_merge,
        hdr(7, OP_PHI), h.ret_ty, r_final, r_direct, l_direct, r_zero, l_zero,
        hdr(2, OP_RETURN_VALUE), r_final,
        hdr(1, OP_FUNCTION_END),
    ]);
}

/// Rewrites wide 16-byte raw global load helper calls in `words` to direct physical storage loads
/// using a branch-free window check `[win.hi0, win.hi0 + win.nhi)` that redirects out-of-window
/// addresses to `win.zero_addr` (16-byte-aligned zero page).
///
/// On two-body vertex shaders where no other reference to the original helper remains, the dead
/// helper body is dropped from the output module.
///
/// Returns `Some((rewritten_words, redirected_call_count, dropped_helper))` on match.
pub(crate) fn direct_raw_loads_windowed(
    words: &[u32],
    win: RawloadWindow,
) -> Option<(Vec<u32>, usize, bool)> {
    if !win.is_valid() {
        return None;
    }
    direct_raw_loads_inner(words, Some(win))
}

/// Rewrites wide 16-byte raw global load helper calls in `words` to direct physical storage loads
/// with zero `gmem_map` table lookups when identity guest memory (`DM_VK_GIDENT`) is active
/// (`DM_VK_RAWLOAD=2`). On two-body vertex shaders where no other reference to the original helper
/// remains, the dead helper body is dropped from the output module.
///
/// Returns `Some((rewritten_words, redirected_call_count, dropped_helper))` on match.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn direct_raw_loads(words: &[u32]) -> Option<(Vec<u32>, usize, bool)> {
    direct_raw_loads_inner(words, None)
}

#[allow(clippy::too_many_arguments)]
fn emit_direct_wrapper_windowed(
    out: &mut Vec<u32>,
    nb: &mut u32,
    h: &WideHelper,
    t_bool: u32,
    t_u32: u32,
    t_v2: u32,
    t_u64: u32,
    c_zero: u32,
    c_hi0: u32,
    c_nhi: u32,
    c_zlo: u32,
    c_zhi: u32,
    d_id: u32,
) {
    let plo = *nb;
    let phi = *nb + 1;
    let l_entry = *nb + 2;
    *nb += 3;
    out.extend_from_slice(&[
        hdr(5, OP_FUNCTION), h.ret_ty, d_id, 0, h.fn_ty,
        hdr(3, OP_FUNCTION_PARAMETER), h.param_ty[0], plo,
        hdr(3, OP_FUNCTION_PARAMETER), h.param_ty[1], phi,
        hdr(2, OP_LABEL), l_entry,
    ]);
    let lo = if h.param_ty[0] == t_u32 {
        plo
    } else {
        let r = *nb;
        *nb += 1;
        out.extend_from_slice(&[hdr(4, OP_BITCAST), t_u32, r, plo]);
        r
    };
    let hi = if h.param_ty[1] == t_u32 {
        phi
    } else {
        let r = *nb;
        *nb += 1;
        out.extend_from_slice(&[hdr(4, OP_BITCAST), t_u32, r, phi]);
        r
    };
    let d = *nb;
    let in_win = *nb + 1;
    let al = *nb + 2;
    let ah = *nb + 3;
    let cc = *nb + 4;
    let a64 = *nb + 5;
    let ptr = *nb + 6;
    let vec = *nb + 7;
    *nb += 8;
    out.extend_from_slice(&[
        hdr(5, OP_I_SUB), t_u32, d, hi, c_hi0,
        hdr(5, OP_U_LESS_THAN), t_bool, in_win, d, c_nhi,
        hdr(6, OP_SELECT), t_u32, al, in_win, lo, c_zlo,
        hdr(6, OP_SELECT), t_u32, ah, in_win, hi, c_zhi,
        hdr(5, OP_COMPOSITE_CONSTRUCT), t_v2, cc, al, ah,
        hdr(4, OP_BITCAST), t_u64, a64, cc,
        hdr(4, OP_CONVERT_U_TO_PTR), h.phys_ptr_ty, ptr, a64,
        hdr(4 + h.n_mem_ops, OP_LOAD), h.vec_ty, vec, ptr,
    ]);
    out.extend_from_slice(&h.mem_ops[..h.n_mem_ops]);
    for s in &h.stores[..h.n_stores] {
        let ex_id = *nb;
        let p_id = *nb + 1;
        *nb += 2;
        out.extend_from_slice(&[
            hdr(5, OP_COMPOSITE_EXTRACT), t_u32, ex_id, vec, s.comp,
            hdr(5, OP_ACCESS_CHAIN), s.ptr_ty, p_id, h.priv_arr, s.idx_const,
            hdr(3, OP_STORE), p_id, ex_id,
        ]);
    }
    let rx = *nb;
    *nb += 1;
    out.extend_from_slice(&[hdr(5, OP_COMPOSITE_EXTRACT), t_u32, rx, vec, h.ret_comp]);
    let ret = if h.ret_ty == t_u32 {
        rx
    } else {
        let cast = *nb;
        *nb += 1;
        out.extend_from_slice(&[hdr(4, OP_BITCAST), h.ret_ty, cast, rx]);
        cast
    };
    let _ = c_zero;
    out.extend_from_slice(&[hdr(2, OP_RETURN_VALUE), ret, hdr(1, OP_FUNCTION_END)]);
}

fn direct_raw_loads_inner(
    words: &[u32],
    window: Option<RawloadWindow>,
) -> Option<(Vec<u32>, usize, bool)> {
    let a = analyse_module(words)?;
    if !matches!(a.entry_model, MODEL_VERTEX | MODEL_FRAGMENT | MODEL_COMPUTE)
        || !a.all_calls_exact
        || a.helper_other_refs
    {
        return None;
    }
    let (h, m) = (a.h, a.m);
    let drop_helper = a.entry_model == MODEL_VERTEX && a.fn_count == 2;
    let helper_end_after = a.helper_span.1 + (words[a.helper_span.1] >> 16) as usize;

    let mut nb = a.bound;
    let mk_bool = if a.t_bool == 0 {
        let id = nb;
        nb += 1;
        id
    } else {
        0
    };
    let t_bool = if mk_bool != 0 { mk_bool } else { a.t_bool };
    let mk_v2 = if a.t_v2 == 0 {
        let id = nb;
        nb += 1;
        id
    } else {
        0
    };
    let t_v2 = if mk_v2 != 0 { mk_v2 } else { a.t_v2 };
    let mk_u64 = if a.t_u64 == 0 {
        let id = nb;
        nb += 1;
        id
    } else {
        0
    };
    let t_u64 = if mk_u64 != 0 { mk_u64 } else { a.t_u64 };
    let c_zero = nb;
    nb += 1;
    let c_hi_lim = nb;
    nb += 1;
    let (c_hi0, c_nhi, c_zlo, c_zhi) = if let Some(w) = window {
        let hi0 = nb;
        nb += 1;
        let nhi = nb;
        nb += 1;
        let zlo = if w.zero_addr as u32 == 0 {
            c_zero
        } else {
            let id = nb;
            nb += 1;
            id
        };
        let zhi = nb;
        nb += 1;
        (hi0, nhi, zlo, zhi)
    } else {
        (0, 0, 0, 0)
    };
    let d_id = nb;
    nb += 1;

    let mut out = Vec::with_capacity(words.len() + 128);
    out.extend_from_slice(&words[..5]);
    let mut i = 5usize;
    let mut redirected = 0usize;
    while i < words.len() {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        if i == m.first_fn {
            if mk_bool != 0 {
                out.extend_from_slice(&[hdr(2, OP_TYPE_BOOL), mk_bool]);
            }
            if mk_v2 != 0 {
                out.extend_from_slice(&[hdr(4, OP_TYPE_VECTOR), mk_v2, a.t_u32, 2]);
            }
            if mk_u64 != 0 {
                out.extend_from_slice(&[hdr(4, OP_TYPE_INT), mk_u64, 64, 0]);
            }
            out.extend_from_slice(&[hdr(4, OP_CONSTANT), a.t_u32, c_zero, 0]);
            if let Some(w) = window {
                out.extend_from_slice(&[
                    hdr(4, OP_CONSTANT), a.t_u32, c_hi0, w.hi0,
                    hdr(4, OP_CONSTANT), a.t_u32, c_nhi, w.nhi,
                ]);
                if c_zlo != c_zero {
                    out.extend_from_slice(&[
                        hdr(4, OP_CONSTANT), a.t_u32, c_zlo, w.zero_addr as u32,
                    ]);
                }
                out.extend_from_slice(&[
                    hdr(4, OP_CONSTANT), a.t_u32, c_zhi, (w.zero_addr >> 32) as u32,
                ]);
            } else {
                out.extend_from_slice(&[hdr(4, OP_CONSTANT), a.t_u32, c_hi_lim, DIRECT_HI_LIMIT]);
            }
        }
        if drop_helper && i >= a.helper_span.0 && i < helper_end_after {
            i += ins.len();
            continue;
        }
        if drop_helper && op == OP_NAME && ins.len() >= 2 && ins[1] == h.fn_id {
            i += ins.len();
            continue;
        }
        if op == OP_FUNCTION_CALL && ins.len() >= 4 && ins[3] == h.fn_id {
            out.extend_from_slice(ins);
            let base = out.len() - ins.len();
            out[base + 3] = d_id;
            redirected += 1;
        } else {
            out.extend_from_slice(ins);
        }
        i += ins.len();
    }
    if window.is_some() {
        emit_direct_wrapper_windowed(
            &mut out, &mut nb, &h, t_bool, a.t_u32, t_v2, t_u64, c_zero, c_hi0, c_nhi, c_zlo,
            c_zhi, d_id,
        );
    } else {
        emit_direct_wrapper(
            &mut out,
            &mut nb,
            &h,
            DirectIds { t_bool, t_u32: a.t_u32, t_v2, t_u64, c_zero, c_hi_lim, d_id },
        );
    }
    out[3] = nb;
    Some((out, redirected, drop_helper))
}

fn rl_dest(words: &[u32], at: &[usize], first_fn: usize, mut ptr: u32) -> Option<(u32, u64)> {
    let mut key = 0u64;
    for _ in 0..8 {
        let pos = *at.get(ptr as usize)?;
        if pos == 0 {
            return None;
        }
        let len = (words[pos] >> 16) as usize;
        let op = words[pos] & 0xffff;
        if op == OP_VARIABLE {
            return Some((ptr, key));
        }
        if !matches!(op, OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN) || len < 4 {
            return None;
        }
        for j in (4..len).rev() {
            let c = words[pos + j];
            let cp = *at.get(c as usize)?;
            if cp == 0 || cp >= first_fn || (words[cp] & 0xffff) != OP_CONSTANT {
                return None;
            }
            key = key
                .wrapping_mul(1_000_003)
                .wrapping_add(u64::from(words[cp + 3]))
                .wrapping_add(1);
        }
        ptr = words[pos + 3];
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn rl_keep(
    words: &[u32],
    def: &[usize],
    at: &[usize],
    gone: &mut [bool],
    kept: &mut [bool],
    ids: &mut Ids,
    pos: usize,
    depth: usize,
) -> bool {
    if depth > 24 {
        return false;
    }
    let len = (words[pos] >> 16) as usize;
    let ins = &words[pos..pos + len];
    let op = ins[0] & 0xffff;
    if matches!(
        op,
        OP_PHI | OP_FUNCTION_CALL | OP_CONVERT_U_TO_PTR | OP_LABEL
    ) {
        return false;
    }
    if op == OP_LOAD {
        let Some(mut p) = ins.get(3).copied() else {
            return false;
        };
        for _ in 0..8 {
            let dp = def.get(p as usize).copied().unwrap_or(0);
            if dp == 0 {
                break;
            }
            let dop = words[dp] & 0xffff;
            if !matches!(dop, OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN) {
                break;
            }
            p = words[dp + 3];
        }
        let ap = at.get(p as usize).copied().unwrap_or(0);
        if ap == 0 || (words[ap] & 0xffff) != OP_VARIABLE {
            return false;
        }
        let sc = words[ap + 3];
        if matches!(sc, SC_OUTPUT | SC_PRIVATE | SC_FUNCTION) {
            return false;
        }
    }
    if has_result(op) && len >= 3 {
        let res = ins[2] as usize;
        if res < gone.len() {
            gone[res] = false;
            kept[res] = true;
        }
    }
    ids.read(ins);
    let ops: Vec<u32> = ids
        .positions
        .iter()
        .map(|&p| ins[p as usize])
        .collect();
    for x in ops {
        let dp = def.get(x as usize).copied().unwrap_or(0);
        if dp != 0
            && !kept.get(x as usize).copied().unwrap_or(true)
            && !rl_keep(words, def, at, gone, kept, ids, dp, depth + 1)
        {
            return false;
        }
    }
    true
}

/// Strips the redundant pool-table body from a two-body vertex shader after
/// [`direct_raw_loads_windowed`] rewrites the slow-body helper calls to direct loads.
///
/// Returns `Ok(Some(words))` when the exact two-body shape matched and was stripped,
/// `Ok(None)` when the module is valid but not a two-body shader, or `Err(why)` with a
/// diagnostic refusal code matching the shape verifier.
pub(crate) fn strip_two_body_vertex(words: &[u32]) -> Result<Option<Vec<u32>>, i32> {
    if words.len() < 5 || words[0] != SPV_MAGIC {
        return Err(1);
    }
    let bound = words[3] as usize;
    if bound == 0 || bound > 0x0040_0000 {
        return Err(1);
    }
    let mut entry = 0u32;
    let mut in_entry = false;
    let mut first = 0usize;
    let mut sm = 0usize;
    let mut end = 0usize;
    let mut i = 5usize;
    while i < words.len() && end == 0 {
        let len = (words[i] >> 16) as usize;
        let op = words[i] & 0xffff;
        if len == 0 || i + len > words.len() {
            return Err(2);
        }
        if op == OP_ENTRY_POINT && len >= 3 {
            if entry != 0 {
                return Err(3);
            }
            entry = words[i + 2];
        } else if op == OP_FUNCTION && len >= 5 {
            in_entry = words[i + 2] == entry;
        } else if in_entry && op == OP_LABEL && first == 0 {
            first = i;
        } else if in_entry && op == OP_SELECTION_MERGE && len == 3 {
            sm = i;
        } else if in_entry && op == OP_FUNCTION_END {
            end = i;
        }
        i += len;
    }
    if end == 0 || first == 0 || sm == 0 {
        return Ok(None);
    }
    let bc = sm + 3;
    let sl = bc + 4;
    if sl + 2 >= end
        || words[bc] != hdr(4, OP_BRANCH_CONDITIONAL)
        || words[bc + 2] != words[sm + 1]
        || words[sl] != hdr(2, OP_LABEL)
        || words[sl + 1] != words[bc + 3]
    {
        return Err(5);
    }
    let body = sl + 2;
    let mut be = 0usize;
    let mut phys = false;
    let mut calls = false;
    let mut gone = vec![false; bound];
    let mut kept = vec![false; bound];
    let mut keep_store = vec![false; words.len()];
    let mut at = vec![0usize; bound];
    let mut def = vec![0usize; bound];
    let mut ids = Ids::default();

    i = 5;
    while i < end {
        let len = (words[i] >> 16) as usize;
        let op = words[i] & 0xffff;
        if matches!(
            op,
            OP_VARIABLE | OP_CONSTANT | OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN
        ) && len >= 3
        {
            let r = words[i + 2] as usize;
            if r > 0 && r < bound {
                at[r] = i;
            }
        }
        i += len;
    }

    let mut pre_stores: Vec<(u32, u64)> = Vec::new();
    i = first + 2;
    while i < sm {
        let len = (words[i] >> 16) as usize;
        let op = words[i] & 0xffff;
        if op == OP_VARIABLE {
            i += len;
            continue;
        }
        if op == OP_FUNCTION_CALL {
            return Err(7);
        }
        if matches!(
            op,
            OP_BRANCH
                | OP_BRANCH_CONDITIONAL
                | OP_SWITCH
                | OP_LOOP_MERGE
                | OP_SELECTION_MERGE
                | OP_PHI
                | OP_LABEL
                | OP_RETURN
                | OP_RETURN_VALUE
                | OP_UNREACHABLE
                | OP_TERMINATE_INVOCATION
        ) {
            return Err(21);
        }
        if matches!(
            op,
            OP_COPY_MEMORY
                | OP_COPY_MEMORY_SIZED
                | OP_IMAGE_WRITE
                | OP_CONTROL_BARRIER
                | OP_MEMORY_BARRIER
                | OP_KILL
                | OP_DEMOTE_TO_HELPER_INVOCATION
                | OP_ATOMIC_FMIN_EXT
                | OP_ATOMIC_FMAX_EXT
                | OP_ATOMIC_FADD_EXT
        ) || (OP_ATOMIC_LOAD..=OP_ATOMIC_XOR).contains(&op)
            || (OP_EMIT_VERTEX..=OP_END_STREAM_PRIMITIVE).contains(&op)
        {
            return Err(22);
        }
        if op == OP_STORE && len >= 3 {
            let Some((ra, ka)) = rl_dest(words, &at, first, words[i + 1]) else {
                return Err(19);
            };
            let rap = at.get(ra as usize).copied().unwrap_or(0);
            if rap != 0
                && matches!(
                    words[rap + 3],
                    SC_PRIVATE | SC_OUTPUT | SC_FUNCTION | SC_STORAGE_BUFFER
                )
            {
                pre_stores.push((ra, ka));
            }
        }
        phys |= op == OP_CONVERT_U_TO_PTR;
        if has_result(op) && len >= 3 {
            let r = words[i + 2] as usize;
            if r < bound {
                gone[r] = true;
                def[r] = i;
            }
        }
        i += len;
    }

    let mut overwritten: Vec<(u32, u64)> = Vec::new();
    i = body;
    while i < end {
        let len = (words[i] >> 16) as usize;
        let ins = &words[i..i + len];
        let op = ins[0] & 0xffff;
        if op == OP_BRANCH {
            be = i;
            break;
        }
        if matches!(
            op,
            OP_LABEL
                | OP_SELECTION_MERGE
                | OP_LOOP_MERGE
                | OP_BRANCH_CONDITIONAL
                | OP_SWITCH
                | OP_RETURN
                | OP_KILL
                | OP_UNREACHABLE
                | OP_PHI
                | OP_VARIABLE
        ) {
            return Err(8);
        }
        if op == OP_LOAD && len >= 4 {
            let dest = rl_dest(words, &at, first, ins[3]).or_else(|| {
                let mut p = ins[3];
                for _ in 0..8 {
                    let pos = at.get(p as usize).copied().unwrap_or(0);
                    if pos == 0 {
                        return None;
                    }
                    let dop = words[pos] & 0xffff;
                    if dop == OP_VARIABLE {
                        return Some((p, 0));
                    }
                    if !matches!(dop, OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN) {
                        return None;
                    }
                    p = words[pos + 3];
                }
                None
            });
            if let Some((rb, kb)) = dest
                && pre_stores.iter().any(|&(ra, ka)| {
                    ra == rb
                        && (ka == kb || ka == 0 || kb == 0)
                        && !overwritten
                            .iter()
                            .any(|&(oa, ok)| oa == ra && (ok == ka || ok == 0))
                })
            {
                return Err(23);
            }
        } else if op == OP_STORE
            && len >= 3
            && let Some(d) = rl_dest(words, &at, first, ins[1])
        {
            overwritten.push(d);
        }
        calls |= op == OP_FUNCTION_CALL;
        ids.read(ins);
        if ids
            .positions
            .iter()
            .any(|&p| (ins[p as usize] as usize) < bound && gone[ins[p as usize] as usize])
        {
            return Err(9);
        }
        i += len;
    }
    if be == 0
        || !phys
        || !calls
        || be + 4 > end
        || words[be + 1] != words[sm + 1]
        || words[be + 2] != hdr(2, OP_LABEL)
        || words[be + 3] != words[sm + 1]
    {
        return Err(1000 + i32::from(be == 0) + 2 * i32::from(!phys) + 4 * i32::from(!calls));
    }

    i = be + 4;
    while i < end {
        let len = (words[i] >> 16) as usize;
        let ins = &words[i..i + len];
        let op = ins[0] & 0xffff;
        if op == OP_RETURN {
            if i + 1 != end {
                return Err(16);
            }
            break;
        }
        if is_term(op)
            || matches!(
                op,
                OP_LABEL | OP_SELECTION_MERGE | OP_LOOP_MERGE | OP_PHI | OP_VARIABLE
            )
        {
            return Err(17);
        }
        ids.read(ins);
        if ids
            .positions
            .iter()
            .any(|&p| (ins[p as usize] as usize) < bound && gone[ins[p as usize] as usize])
        {
            return Err(18);
        }
        i += len;
    }

    i = first + 2;
    while i < sm {
        let len = (words[i] >> 16) as usize;
        if (words[i] & 0xffff) == OP_STORE {
            let Some((ra, ka)) = rl_dest(words, &at, first, words[i + 1]) else {
                return Err(19);
            };
            let mut same = false;
            let mut j = body;
            while j < be && !same {
                let jl = (words[j] >> 16) as usize;
                if (words[j] & 0xffff) == OP_STORE
                    && let Some((rb, kb)) = rl_dest(words, &at, first, words[j + 1])
                {
                    same = ra == rb && (ka == kb || kb == 0);
                }
                j += jl;
            }
            if !same {
                if !rl_keep(words, &def, &at, &mut gone, &mut kept, &mut ids, i, 0) {
                    return Err(20);
                }
                keep_store[i] = true;
            }
        }
        i += len;
    }
    let merge_id = words[sm + 1] as usize;
    if merge_id < bound {
        gone[merge_id] = true;
    }

    let mut out = Vec::with_capacity(words.len());
    out.extend_from_slice(&words[..5]);
    i = 5;
    while i < first {
        let len = (words[i] >> 16) as usize;
        let op = words[i] & 0xffff;
        if matches!(op, OP_NAME | OP_DECORATE | OP_DECORATE_ID)
            && len >= 2
            && (words[i + 1] as usize) < bound
            && gone[words[i + 1] as usize]
        {
            i += len;
            continue;
        }
        out.extend_from_slice(&words[i..i + len]);
        i += len;
    }
    out.extend_from_slice(&words[first..first + 2]);
    i = first + 2;
    while i < sm {
        let len = (words[i] >> 16) as usize;
        if (words[i] & 0xffff) == OP_VARIABLE {
            out.extend_from_slice(&words[i..i + len]);
        }
        i += len;
    }
    i = first + 2;
    while i < sm {
        let len = (words[i] >> 16) as usize;
        let op = words[i] & 0xffff;
        let keep = if op == OP_STORE {
            keep_store[i]
        } else {
            op != OP_VARIABLE
                && has_result(op)
                && len >= 3
                && (words[i + 2] as usize) < bound
                && kept[words[i + 2] as usize]
        };
        if keep {
            out.extend_from_slice(&words[i..i + len]);
        }
        i += len;
    }
    out.extend_from_slice(&words[body..be]);
    out.extend_from_slice(&words[be + 4..]);
    Ok(Some(out))
}

fn peel_u32_cast(m: &ModView<'_>, mut id: u32) -> u32 {
    for _ in 0..MAX_CAST_HOPS {
        match m.op(id) {
            OP_BITCAST | OP_COPY_OBJECT => id = m.word(id, 3),
            _ => break,
        }
    }
    id
}

fn id_refs_param(m: &ModView<'_>, ids: &mut Ids, fn_body: usize, fn_end: usize, id: u32, param: u32) -> bool {
    let mut stack = vec![id];
    let mut visited = std::collections::HashSet::new();
    let mut steps = 0usize;
    while let Some(cur) = stack.pop() {
        if steps >= 64 || !visited.insert(cur) {
            continue;
        }
        steps += 1;
        if cur == param {
            return true;
        }
        let Some(&at) = m.def_at.get(cur as usize) else {
            continue;
        };
        if at < fn_body || at >= fn_end {
            continue;
        }
        let ins = m.insn(at);
        if matches!(ins[0] & 0xffff, OP_LOAD | OP_FUNCTION_CALL | OP_VARIABLE) {
            continue;
        }
        ids.read(ins);
        for &p in &ids.positions {
            let op_id = ins[p as usize];
            if m.op(op_id) != OP_LABEL {
                stack.push(op_id);
            }
        }
    }
    false
}

fn is_lo_lane_expr(
    m: &ModView<'_>,
    ids: &mut Ids,
    fn_body: usize,
    fn_end: usize,
    id: u32,
    p_lo: u32,
    p_hi: u32,
) -> bool {
    let root = peel_u32_cast(m, id);
    if root == p_lo {
        return true;
    }
    if root == p_hi {
        return false;
    }
    let Some(&at) = m.def_at.get(root as usize) else {
        return false;
    };
    if at < fn_body || at >= fn_end {
        return false;
    }
    let ins = m.insn(at);
    if (ins[0] & 0xffff) == OP_IADD && ins.len() == 5 {
        let (a, b) = (ins[3], ins[4]);
        let a_const = m.op(a) == OP_CONSTANT;
        let b_const = m.op(b) == OP_CONSTANT;
        if b_const && !id_refs_param(m, ids, fn_body, fn_end, a, p_hi) {
            return is_lo_lane_expr(m, ids, fn_body, fn_end, a, p_lo, p_hi);
        }
        if a_const && !id_refs_param(m, ids, fn_body, fn_end, b, p_hi) {
            return is_lo_lane_expr(m, ids, fn_body, fn_end, b, p_lo, p_hi);
        }
    }
    false
}

fn is_hi_lane_expr(
    m: &ModView<'_>,
    ids: &mut Ids,
    fn_body: usize,
    fn_end: usize,
    id: u32,
    p_hi: u32,
    p_lo: u32,
) -> bool {
    let root = peel_u32_cast(m, id);
    if root == p_hi {
        return true;
    }
    if root == p_lo {
        return false;
    }
    let Some(&at) = m.def_at.get(root as usize) else {
        return false;
    };
    if at < fn_body || at >= fn_end {
        return false;
    }
    let ins = m.insn(at);
    if (ins[0] & 0xffff) == OP_IADD && ins.len() == 5 {
        let (a, b) = (ins[3], ins[4]);
        let is_carry = |x: u32| {
            let op = m.op(x);
            op == OP_SELECT || op == OP_U_CONVERT || op == OP_CONSTANT
        };
        if peel_u32_cast(m, a) == p_hi && is_carry(b) && !id_refs_param(m, ids, fn_body, fn_end, b, p_hi) {
            return true;
        }
        if peel_u32_cast(m, b) == p_hi && is_carry(a) && !id_refs_param(m, ids, fn_body, fn_end, a, p_hi) {
            return true;
        }
    }
    false
}

fn is_const_u32_val(m: &ModView<'_>, id: u32, want: u32) -> bool {
    m.op(id) == OP_CONSTANT && m.word(id, 3) == want
}

/// Verifies that `start_id` composes `(p_lo, p_hi)` strictly as the low/high 32-bit halves of a
/// 64-bit address via either `OpBitcast u64 (OpCompositeConstruct uvec2 lo hi)` or
/// `(u64(hi) << 32) | u64(lo)` (rejecting arbitrary mixes such as `p_lo + p_hi` or swapped lanes).
fn addr_feeds_params(
    m: &ModView<'_>,
    ids: &mut Ids,
    fn_body: usize,
    fn_end: usize,
    start_id: u32,
    p_lo: u32,
    p_hi: u32,
) -> bool {
    let mut base = peel_u32_cast(m, start_id);
    if let Some(&at) = m.def_at.get(base as usize)
        && at >= fn_body
        && at < fn_end
    {
        let ins = m.insn(at);
        if (ins[0] & 0xffff) == OP_IADD && ins.len() == 5 {
            if m.op(ins[4]) == OP_CONSTANT {
                base = peel_u32_cast(m, ins[3]);
            } else if m.op(ins[3]) == OP_CONSTANT {
                base = peel_u32_cast(m, ins[4]);
            }
        }
    }
    let Some(&at) = m.def_at.get(base as usize) else {
        return false;
    };
    if at < fn_body || at >= fn_end {
        return false;
    }
    let ins = m.insn(at);
    let op = ins[0] & 0xffff;
    // Form A: OpCompositeConstruct %uvec2 lo hi
    if op == OP_COMPOSITE_CONSTRUCT && ins.len() == 5 {
        return is_lo_lane_expr(m, ids, fn_body, fn_end, ins[3], p_lo, p_hi)
            && is_hi_lane_expr(m, ids, fn_body, fn_end, ins[4], p_hi, p_lo);
    }
    // Form B: (u64(hi) << 32) | u64(lo) (or OpIAdd equivalent)
    if matches!(op, OP_BITWISE_OR | OP_IADD) && ins.len() == 5 {
        let is_shift_hi = |x: u32, ids: &mut Ids| -> bool {
            let x = peel_u32_cast(m, x);
            m.op(x) == OP_SHIFT_LEFT_LOGICAL
                && is_const_u32_val(m, m.word(x, 4), 32)
                && m.op(m.word(x, 3)) == OP_U_CONVERT
                && is_hi_lane_expr(
                    m,
                    ids,
                    fn_body,
                    fn_end,
                    m.word(m.word(x, 3), 3),
                    p_hi,
                    p_lo,
                )
        };
        let is_lo = |y: u32, ids: &mut Ids| -> bool {
            let y = peel_u32_cast(m, y);
            m.op(y) == OP_U_CONVERT
                && is_lo_lane_expr(m, ids, fn_body, fn_end, m.word(y, 3), p_lo, p_hi)
        };
        return (is_shift_hi(ins[3], ids) && is_lo(ins[4], ids))
            || (is_shift_hi(ins[4], ids) && is_lo(ins[3], ids));
    }
    false
}

/// Returns `true` if any instruction in any function outside `[fn_start, fn_end]` references any
/// variable in `vars`.
fn vars_referenced_outside_fn(
    m: &ModView<'_>,
    ids: &mut Ids,
    fn_start: usize,
    fn_end: usize,
    vars: &[u32],
) -> bool {
    if vars.is_empty() {
        return false;
    }
    let mut k = m.first_fn;
    while k < m.w.len() {
        if k == fn_start {
            k = fn_end + 1;
            continue;
        }
        let ins = m.insn(k);
        ids.read(ins);
        if ids.positions.iter().any(|&p| vars.contains(&ins[p as usize])) {
            return true;
        }
        k += ins.len();
    }
    false
}

/// Rewrites `cache_raw_loads` run helper functions `uvec4 F(int lo, int hi)` in modules without
/// a wide helper to one branch-free window test and direct physical loads (`DM_VK_RAWLOAD=2`,
/// `DM_VK_RAWLOAD_RUNS`).
///
/// Returns `Some((rewritten_words, rewritten_fn_count))` when at least one run helper matched.
pub(crate) fn direct_raw_load_runs(
    words: &[u32],
    win: RawloadWindow,
) -> Option<(Vec<u32>, usize)> {
    if !win.is_valid() || words.len() < 5 || words[0] != SPV_MAGIC {
        return None;
    }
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
    let mut t_bool = 0u32;
    let mut t_u32 = 0u32;
    let mut t_u64 = 0u32;
    let mut t_v2 = 0u32;
    let mut t_v4 = 0u32;
    let mut pv4 = 0u32;
    i = 5;
    while i < words.len() {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        if op == OP_FUNCTION && m.first_fn == words.len() {
            m.first_fn = i;
        }
        let mut r = 0u32;
        if i < m.first_fn {
            if (OP_TYPE_VOID..=OP_TYPE_FORWARD_POINTER).contains(&op) && ins.len() >= 2 {
                r = ins[1];
            } else if matches!(op, OP_CONSTANT | OP_VARIABLE) && ins.len() >= 4 {
                r = ins[2];
            }
            if op == OP_TYPE_BOOL && ins.len() >= 2 {
                t_bool = ins[1];
            } else if op == OP_TYPE_INT && ins.len() >= 4 && ins[3] == 0 && ins[2] == 32 {
                t_u32 = ins[1];
            } else if op == OP_TYPE_INT && ins.len() >= 4 && ins[3] == 0 && ins[2] == 64 {
                t_u64 = ins[1];
            } else if op == OP_TYPE_VECTOR && ins.len() >= 4 && t_u32 != 0 && ins[2] == t_u32 {
                if ins[3] == 2 {
                    t_v2 = ins[1];
                } else if ins[3] == 4 {
                    t_v4 = ins[1];
                }
            } else if op == OP_TYPE_POINTER
                && ins.len() >= 4
                && ins[2] == SC_PHYSICAL_STORAGE_BUFFER
                && t_v4 != 0
                && ins[3] == t_v4
            {
                pv4 = ins[1];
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
    if t_bool == 0 || t_u32 == 0 || t_u64 == 0 || t_v2 == 0 || t_v4 == 0 {
        return None;
    }

    let mut nb = bound;
    let c0 = nb;
    let c1 = nb + 1;
    let c4 = nb + 2;
    let c8 = nb + 3;
    let c12 = nb + 4;
    let chi = nb + 5;
    let cn = nb + 6;
    let czhi = nb + 7;
    nb += 8;
    let zlo_val = win.zero_addr as u32;
    let czlo = if zlo_val == 0 {
        c0
    } else {
        let id = nb;
        nb += 1;
        id
    };
    let mk_pv4 = if pv4 == 0 {
        let id = nb;
        nb += 1;
        pv4 = id;
        id
    } else {
        0
    };

    let mut ids = Ids::default();
    let mut out = Vec::with_capacity(words.len() + 96);
    out.extend_from_slice(&words[..5]);
    let mut nfn = 0usize;
    let c3 = nb;
    let c7 = nb + 1;
    let c11 = nb + 2;
    let c15 = nb + 3;
    nb += 4;
    i = 5;
    while i < words.len() {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        if i == m.first_fn {
            if mk_pv4 != 0 {
                out.extend_from_slice(&[
                    hdr(4, OP_TYPE_POINTER), pv4, SC_PHYSICAL_STORAGE_BUFFER, t_v4,
                ]);
            }
            out.extend_from_slice(&[
                hdr(4, OP_CONSTANT), t_u32, c0, 0,
                hdr(4, OP_CONSTANT), t_u32, c1, 1,
                hdr(4, OP_CONSTANT), t_u32, c4, 4,
                hdr(4, OP_CONSTANT), t_u32, c8, 8,
                hdr(4, OP_CONSTANT), t_u32, c12, 12,
                hdr(4, OP_CONSTANT), t_u32, c3, 3,
                hdr(4, OP_CONSTANT), t_u32, c7, 7,
                hdr(4, OP_CONSTANT), t_u32, c11, 11,
                hdr(4, OP_CONSTANT), t_u32, c15, 15,
                hdr(4, OP_CONSTANT), t_u32, chi, win.hi0,
                hdr(4, OP_CONSTANT), t_u32, cn, win.nhi,
                hdr(4, OP_CONSTANT), t_u32, czhi, (win.zero_addr >> 32) as u32,
            ]);
            if czlo != c0 {
                out.extend_from_slice(&[hdr(4, OP_CONSTANT), t_u32, czlo, zlo_val]);
            }
        }
        if op != OP_FUNCTION || ins.len() < 5 || ins[1] != t_v4 {
            out.extend_from_slice(ins);
            i += ins.len();
            continue;
        }
        let mut e = i;
        while e < words.len() && (words[e] & 0xffff) != OP_FUNCTION_END {
            e += (words[e] >> 16) as usize;
        }
        let p0_at = i + ins.len();
        let (np, pt, body) = fn_params(&m, i, e);
        if e >= words.len()
            || np != 2
            || !m.is_i32(pt[0])
            || !m.is_i32(pt[1])
            || p0_at + 6 >= e
            || words[p0_at] != hdr(3, OP_FUNCTION_PARAMETER)
            || words[p0_at + 3] != hdr(3, OP_FUNCTION_PARAMETER)
            || body != p0_at + 6
            || words[body] != hdr(2, OP_LABEL)
        {
            out.extend_from_slice(ins);
            i += ins.len();
            continue;
        }
        let p_lo = words[p0_at + 2];
        let p_hi = words[p0_at + 5];
        let mut np_conv = 0u32;
        let mut loops = 0u32;
        let mut pty = 0u32;
        let mut ch = 0u32;
        let mut ci = 0u32;
        let mut wty = 0u32;
        let mut mem = [0u32; MAX_MEM_WORDS];
        let mut n_mem = 0usize;
        let mut priv_stored: Vec<u32> = Vec::new();
        let mut ok = true;
        let mut k = body;
        while k < e && ok {
            let kins = m.insn(k);
            let q = kins[0] & 0xffff;
            if q == OP_CONVERT_U_TO_PTR && kins.len() >= 4 {
                np_conv += 1;
                if pty != 0 && pty != kins[1] {
                    ok = false;
                }
                if !addr_feeds_params(&m, &mut ids, body, e, kins[3], p_lo, p_hi) {
                    ok = false;
                }
                pty = kins[1];
            } else if q == OP_LOOP_MERGE {
                loops += 1;
            } else if matches!(
                q,
                OP_FUNCTION_CALL
                    | OP_COPY_MEMORY
                    | OP_COPY_MEMORY_SIZED
                    | OP_IMAGE_WRITE
                    | OP_KILL
                    | OP_DEMOTE_TO_HELPER_INVOCATION
                    | OP_CONTROL_BARRIER
                    | OP_MEMORY_BARRIER
                    | OP_ATOMIC_FMIN_EXT
                    | OP_ATOMIC_FMAX_EXT
                    | OP_ATOMIC_FADD_EXT
            ) || (OP_ATOMIC_LOAD..=OP_ATOMIC_XOR).contains(&q)
            {
                ok = false;
            } else if q == OP_STORE {
                if kins.len() >= 3 && m.global_var_sc(kins[1]) == Some(SC_PRIVATE) {
                    if !priv_stored.contains(&kins[1]) {
                        priv_stored.push(kins[1]);
                    }
                } else {
                    ok = false;
                }
            } else if q == OP_LOAD && wty == 0 && kins.len() >= 4 {
                let a = kins[3];
                let x = if m.op(a) == OP_ACCESS_CHAIN && (m.word(a, 0) >> 16) == 5 {
                    m.word(a, 3)
                } else {
                    a
                };
                if m.op(x) == OP_CONVERT_U_TO_PTR {
                    if x != a {
                        ch = m.word(a, 1);
                        ci = m.word(a, 4);
                    }
                    wty = kins[1];
                    let ml = kins.len() - 4;
                    if ml > MAX_MEM_WORDS {
                        ok = false;
                    } else {
                        n_mem = ml;
                        mem[..ml].copy_from_slice(&kins[4..]);
                    }
                }
            }
            k += kins.len();
        }
        if ok && vars_referenced_outside_fn(&m, &mut ids, i, e, &priv_stored) {
            ok = false;
        }
        if !ok || !(2..=5).contains(&np_conv) || loops == 0 || !m.is_i32(wty) {
            out.extend_from_slice(ins);
            i += ins.len();
            continue;
        }
        let n = np_conv - 1;
        let offs = [c0, c4, c8, c12];
        let last_off = [c3, c7, c11, c15][(n - 1) as usize];
        let mut vals = [c0; 4];
        out.extend_from_slice(&words[i..body + 2]);
        let mut lo = p_lo;
        let mut hi = p_hi;
        if pt[0] != t_u32 {
            let r = nb;
            nb += 1;
            out.extend_from_slice(&[hdr(4, OP_BITCAST), t_u32, r, lo]);
            lo = r;
        }
        if pt[1] != t_u32 {
            let r = nb;
            nb += 1;
            out.extend_from_slice(&[hdr(4, OP_BITCAST), t_u32, r, hi]);
            hi = r;
        }
        // Guard both the start address and the last byte (lo + 4*n - 1) so no run can carry
        // across hi0 + nhi or wrap u32::MAX; out-of-window addresses select the zero page.
        let d0 = nb;
        let ok0 = nb + 1;
        let last_lo = nb + 2;
        let wrap = nb + 3;
        let carry = nb + 4;
        let last_hi = nb + 5;
        let no_wrap = nb + 6;
        let d1 = nb + 7;
        let ok1 = nb + 8;
        let ok_end = nb + 9;
        let in_win = nb + 10;
        let al = nb + 11;
        let ah = nb + 12;
        nb += 13;
        out.extend_from_slice(&[
            hdr(5, OP_I_SUB), t_u32, d0, hi, chi,
            hdr(5, OP_U_LESS_THAN), t_bool, ok0, d0, cn,
            hdr(5, OP_IADD), t_u32, last_lo, lo, last_off,
            hdr(5, OP_U_LESS_THAN), t_bool, wrap, last_lo, lo,
            hdr(6, OP_SELECT), t_u32, carry, wrap, c1, c0,
            hdr(5, OP_IADD), t_u32, last_hi, hi, carry,
            hdr(5, OP_U_GREATER_THAN_EQUAL), t_bool, no_wrap, last_hi, hi,
            hdr(5, OP_I_SUB), t_u32, d1, last_hi, chi,
            hdr(5, OP_U_LESS_THAN), t_bool, ok1, d1, cn,
            hdr(5, OP_LOGICAL_AND), t_bool, ok_end, no_wrap, ok1,
            hdr(5, OP_LOGICAL_AND), t_bool, in_win, ok0, ok_end,
            hdr(6, OP_SELECT), t_u32, al, in_win, lo, czlo,
            hdr(6, OP_SELECT), t_u32, ah, in_win, hi, czhi,
        ]);
        let ret = if n == 4 {
            let cc = nb;
            let a64 = nb + 1;
            let ptr = nb + 2;
            let r = nb + 3;
            nb += 4;
            out.extend_from_slice(&[
                hdr(5, OP_COMPOSITE_CONSTRUCT), t_v2, cc, al, ah,
                hdr(4, OP_BITCAST), t_u64, a64, cc,
                hdr(4, OP_CONVERT_U_TO_PTR), pv4, ptr, a64,
                hdr(4 + n_mem, OP_LOAD), t_v4, r, ptr,
            ]);
            out.extend_from_slice(&mem[..n_mem]);
            r
        } else {
            for idx in 0..n as usize {
                let (mut xl, mut xh) = (al, ah);
                if idx > 0 {
                    let next_l = nb;
                    let c = nb + 1;
                    let cy = nb + 2;
                    let next_h = nb + 3;
                    nb += 4;
                    out.extend_from_slice(&[
                        hdr(5, OP_IADD), t_u32, next_l, al, offs[idx],
                        hdr(5, OP_U_LESS_THAN), t_bool, c, next_l, al,
                        hdr(6, OP_SELECT), t_u32, cy, c, c1, c0,
                        hdr(5, OP_IADD), t_u32, next_h, ah, cy,
                    ]);
                    xl = next_l;
                    xh = next_h;
                }
                let cc = nb;
                let a64 = nb + 1;
                let mut ptr = nb + 2;
                nb += 3;
                out.extend_from_slice(&[
                    hdr(5, OP_COMPOSITE_CONSTRUCT), t_v2, cc, xl, xh,
                    hdr(4, OP_BITCAST), t_u64, a64, cc,
                    hdr(4, OP_CONVERT_U_TO_PTR), pty, ptr, a64,
                ]);
                if ch != 0 {
                    let q = nb;
                    nb += 1;
                    out.extend_from_slice(&[hdr(5, OP_ACCESS_CHAIN), ch, q, ptr, ci]);
                    ptr = q;
                }
                let mut x = nb;
                nb += 1;
                out.extend_from_slice(&[hdr(4 + n_mem, OP_LOAD), wty, x, ptr]);
                out.extend_from_slice(&mem[..n_mem]);
                if wty != t_u32 {
                    let q = nb;
                    nb += 1;
                    out.extend_from_slice(&[hdr(4, OP_BITCAST), t_u32, q, x]);
                    x = q;
                }
                vals[idx] = x;
            }
            let r = nb;
            nb += 1;
            out.extend_from_slice(&[
                hdr(7, OP_COMPOSITE_CONSTRUCT), t_v4, r, vals[0], vals[1], vals[2], vals[3],
            ]);
            r
        };
        out.extend_from_slice(&[hdr(2, OP_RETURN_VALUE), ret, hdr(1, OP_FUNCTION_END)]);
        nfn += 1;
        i = e + 1;
    }
    if nfn == 0 {
        return None;
    }
    out[3] = nb;
    Some((out, nfn))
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
        assert!(direct_raw_loads(&src).is_none());
    }

    fn verify_functions_and_calls(words: &[u32]) {
        verify_stream(words);
        let mut fns = std::collections::HashSet::new();
        let mut calls = Vec::new();
        let mut open = false;
        let mut i = 5usize;
        while i < words.len() {
            let len = (words[i] >> 16) as usize;
            let op = words[i] & 0xffff;
            if op == OP_FUNCTION {
                assert!(!open, "nested OpFunction");
                open = true;
                assert!(fns.insert(words[i + 2]), "duplicate function id");
            } else if op == OP_FUNCTION_END {
                assert!(open, "unmatched OpFunctionEnd");
                open = false;
            } else if op == OP_FUNCTION_CALL {
                calls.push(words[i + 3]);
            }
            i += len;
        }
        assert!(!open, "unclosed OpFunction");
        for target in calls {
            assert!(fns.contains(&target), "dangling OpFunctionCall to %{target}");
        }
    }

    #[test]
    fn direct_mode_rewrites_two_body_vs_and_drops_gmem_helper() {
        let src = build_synthetic_module(SPIRV_VERSION_1_4);
        let (out, calls, dropped) = direct_raw_loads(&src).expect("should rewrite mode 2");
        verify_functions_and_calls(&out);
        assert_eq!(calls, 1);
        assert!(dropped, "two-body vertex shader drops dead gmem helper");
        // Entry point must NOT gain any cache Private variables.
        assert_eq!(out[5] >> 16, 5);
        // No access to pool table variable (%20) anywhere in function bodies.
        let mut in_fn = false;
        let mut table_accesses = 0usize;
        let mut i = 5usize;
        while i < out.len() {
            let len = (out[i] >> 16) as usize;
            let op = out[i] & 0xffff;
            if op == OP_FUNCTION {
                in_fn = true;
            }
            if in_fn && op == OP_ACCESS_CHAIN && len >= 4 && out[i + 3] == 20 {
                table_accesses += 1;
            }
            i += len;
        }
        assert_eq!(table_accesses, 0, "mode 2 must not read gmem_map table");
    }

    #[test]
    fn direct_mode_rewrites_fragment_and_compute_and_keeps_helper() {
        for model in [MODEL_FRAGMENT, MODEL_COMPUTE] {
            let mut src = build_synthetic_module(SPIRV_VERSION_1_4);
            src[6] = model;
            let (out, calls, dropped) = direct_raw_loads(&src).expect("should rewrite");
            verify_functions_and_calls(&out);
            assert_eq!(calls, 1);
            assert!(!dropped);
        }
    }

    #[test]
    fn direct_mode_bails_out_on_bounds_and_control_flow_hazards() {
        // Unsupported execution model (e.g. Geometry = 3).
        let mut bad_model = build_synthetic_module(SPIRV_VERSION_1_3);
        bad_model[6] = 3;
        assert!(direct_raw_loads(&bad_model).is_none());

        // Pool table write outside helper.
        let mut table_write = build_synthetic_module(SPIRV_VERSION_1_3);
        let ret_pos = table_write.iter().position(|&w| w == hdr(1, OP_RETURN)).unwrap();
        table_write.splice(ret_pos..ret_pos, [hdr(3, OP_STORE), 20, 16]);
        assert!(direct_raw_loads(&table_write).is_none());
    }

    #[test]
    fn direct_raw_loads_accepts_looping_gmem_map_helper() {
        let mut with_loop = build_synthetic_module(SPIRV_VERSION_1_3);
        let br_pos = with_loop.iter().position(|&w| w == hdr(2, OP_BRANCH)).unwrap();
        with_loop.splice(br_pos..br_pos, [hdr(4, OP_LOOP_MERGE), 47, 47, 0]);
        let (out, calls, dropped) =
            direct_raw_loads(&with_loop).expect("loop in replaced gmem_map helper is safe");
        verify_functions_and_calls(&out);
        assert_eq!(calls, 1);
        assert!(dropped);
    }

    fn run_spirv_val(words: &[u32], label: &str) {
        let Ok(status) = std::process::Command::new("spirv-val").arg("--version").output() else {
            return;
        };
        if !status.status.success() {
            return;
        }
        let path = std::env::temp_dir().join(format!(
            "peanuts_rawload_{label}_{}.spv",
            std::process::id()
        ));
        let mut bytes = Vec::with_capacity(words.len() * 4);
        for &w in words {
            bytes.extend_from_slice(&w.to_le_bytes());
        }
        std::fs::write(&path, &bytes).expect("write temp spv");
        let out = std::process::Command::new("spirv-val")
            .args(["--target-env", "vulkan1.3"])
            .arg(&path)
            .output()
            .expect("invoke spirv-val");
        let _ = std::fs::remove_file(&path);
        assert!(
            out.status.success(),
            "spirv-val failed for {label}: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn build_two_body_vs(extra_kept_store: bool, drop_slow_store: bool, leak_value: bool) -> Vec<u32> {
        let mut w = vec![SPV_MAGIC, SPIRV_VERSION_1_3, 0, 80, 0];
        w.extend_from_slice(&[
            hdr(2, OP_CAPABILITY), 1, // Shader
            hdr(2, OP_CAPABILITY), 11, // Int64
            hdr(2, OP_CAPABILITY), 5347, // PhysicalStorageBufferAddresses
            hdr(9, OP_EXTENSION),
            0x5f56_5053, 0x5f52_484b, 0x7379_6870, 0x6c61_6369,
            0x6f74_735f, 0x6567_6172, 0x6675_625f, 0x0072_6566, // "SPV_KHR_physical_storage_buffer\0"
            hdr(3, OP_MEMORY_MODEL), 5348, 1, // PhysicalStorageBuffer64 GLSL450
            hdr(6, OP_ENTRY_POINT), MODEL_VERTEX, 1, 0x6e69_616d, 0, 20, // main, %out0
            hdr(3, OP_DECORATE), 20, DEC_LOCATION, 0,
            hdr(3, OP_DECORATE), 21, DEC_LOCATION, 1,
        ]);
        // Fix OpDecorate word lengths (4 words) and OpEntryPoint interface (%out1 = 21).
        let ep = w.iter().position(|&x| (x & 0xffff) == OP_ENTRY_POINT).unwrap();
        w[ep] = hdr(7, OP_ENTRY_POINT);
        w.splice(ep + 6..ep + 6, [21]);
        let d0 = w.iter().position(|&x| (x & 0xffff) == OP_DECORATE).unwrap();
        w[d0] = hdr(4, OP_DECORATE);
        w[d0 + 4] = hdr(4, OP_DECORATE);
        if extra_kept_store {
            // Add interface %out1 cleanly already done above; %in0 = 22 is read by kept store.
            let d_in = d0 + 8;
            w.splice(d_in..d_in, [hdr(4, OP_DECORATE), 22, DEC_LOCATION, 0]);
            w[ep] = hdr(8, OP_ENTRY_POINT);
            w.splice(ep + 7..ep + 7, [22]);
        }
        w.extend_from_slice(&[
            hdr(2, OP_TYPE_VOID), 2,
            hdr(2, OP_TYPE_BOOL), 3,
            hdr(4, OP_TYPE_INT), 4, 32, 0, // u32
            hdr(4, OP_TYPE_INT), 5, 64, 0, // u64
            hdr(3, OP_TYPE_FUNCTION), 6, 2, // void ()
            hdr(3, OP_TYPE_FUNCTION), 7, 4, // u32 ()
            hdr(4, OP_TYPE_POINTER), 8, SC_OUTPUT, 4,
            hdr(4, OP_TYPE_POINTER), 9, SC_INPUT, 4,
            hdr(4, OP_TYPE_POINTER), 10, SC_PHYSICAL_STORAGE_BUFFER, 4,
            hdr(4, OP_CONSTANT), 4, 11, 0,
            hdr(5, OP_CONSTANT), 5, 12, 0x1000, 0x10,
            hdr(3, OP_CONSTANT_TRUE), 3, 13,
            hdr(4, OP_VARIABLE), 8, 20, SC_OUTPUT,
            hdr(4, OP_VARIABLE), 8, 21, SC_OUTPUT,
        ]);
        if extra_kept_store {
            w.extend_from_slice(&[hdr(4, OP_VARIABLE), 9, 22, SC_INPUT]);
        }
        // main (%1): fast copy reads via OpConvertUToPtr, stores %out0 (and optionally %out1),
        // then SelectionMerge %40; BranchConditional %true %40 %41; slow label %41 calls helper %50.
        w.extend_from_slice(&[
            hdr(5, OP_FUNCTION), 2, 1, 0, 6,
            hdr(2, OP_LABEL), 30,
            hdr(4, OP_CONVERT_U_TO_PTR), 10, 31, 12,
            hdr(6, OP_LOAD), 4, 32, 31, 2, 4,
            hdr(3, OP_STORE), 20, 32,
        ]);
        if extra_kept_store {
            w.extend_from_slice(&[
                hdr(4, OP_LOAD), 4, 33, 22,
                hdr(3, OP_STORE), 21, 33,
            ]);
        } else {
            w.extend_from_slice(&[hdr(3, OP_STORE), 21, 11]);
        }
        w.extend_from_slice(&[
            hdr(3, OP_SELECTION_MERGE), 40, 0,
            hdr(4, OP_BRANCH_CONDITIONAL), 13, 40, 41,
            hdr(2, OP_LABEL), 41,
            hdr(4, OP_FUNCTION_CALL), 4, 42, 50,
            hdr(3, OP_STORE), 20, if leak_value { 32 } else { 42 },
        ]);
        if !drop_slow_store && !extra_kept_store {
            w.extend_from_slice(&[hdr(3, OP_STORE), 21, 42]);
        }
        w.extend_from_slice(&[
            hdr(2, OP_BRANCH), 40,
            hdr(2, OP_LABEL), 40,
            hdr(1, OP_RETURN),
            hdr(1, OP_FUNCTION_END),
            // Helper %50 returning u32
            hdr(5, OP_FUNCTION), 4, 50, 0, 7,
            hdr(2, OP_LABEL), 51,
            hdr(2, OP_RETURN_VALUE), 11,
            hdr(1, OP_FUNCTION_END),
        ]);
        w
    }

    #[test]
    fn direct_windowed_rewrites_branch_free_and_validates() {
        let src = build_synthetic_module(SPIRV_VERSION_1_4);
        let win = RawloadWindow::from_zhi(0x10, 8, 0x20);
        let (out, calls, dropped) =
            direct_raw_loads_windowed(&src, win).expect("windowed rewrite");
        verify_functions_and_calls(&out);
        assert_eq!(calls, 1);
        assert!(dropped);
        // Must emit no branch conditional in the direct wrapper.
        assert!(
            !out.iter().any(|&w| (w & 0xffff) == OP_BRANCH_CONDITIONAL && (w >> 16) == 4),
            "windowed wrapper must be branch-free"
        );
        assert!(out.contains(&0x10) && out.contains(&8) && out.contains(&0x20));

        // Non-4-GiB-aligned zero page works too.
        let unaligned_zhi = RawloadWindow {
            hi0: 0x10,
            nhi: 4,
            zero_addr: 0x20_0000_1000,
        };
        let (out2, _, _) =
            direct_raw_loads_windowed(&src, unaligned_zhi).expect("non-4GiB zero page");
        verify_functions_and_calls(&out2);
        assert!(out2.contains(&0x1000));
        assert!(direct_raw_loads_windowed(&src, RawloadWindow::from_zhi(0x10, 0, 0x20)).is_none());
    }

    #[test]
    fn strip_two_body_vertex_cuts_or_keeps_extra_store_and_rejects_bad_shapes() {
        let vs = build_two_body_vs(false, false, false);
        let stripped = strip_two_body_vertex(&vs)
            .expect("ok")
            .expect("should strip");
        verify_functions_and_calls(&stripped);
        assert!(!stripped.iter().any(|&w| w == hdr(3, OP_SELECTION_MERGE)));
        assert!(!stripped.iter().any(|&w| (w & 0xffff) == OP_CONVERT_U_TO_PTR));
        run_spirv_val(&stripped, "strip_plain");

        // Extra store depending on an Input load stays in stripped main.
        let vs_keep = build_two_body_vs(true, false, false);
        let kept = strip_two_body_vertex(&vs_keep)
            .expect("ok")
            .expect("should keep extra store");
        verify_functions_and_calls(&kept);
        assert!(kept.windows(3).any(|t| t == [hdr(3, OP_STORE), 21, 33]));
        run_spirv_val(&kept, "strip_keep_store");

        // Single-body shader returns Ok(None).
        let one_body = build_synthetic_module(SPIRV_VERSION_1_3);
        assert_eq!(strip_two_body_vertex(&one_body), Ok(None));

        // Slow body referencing a copy value is rejected (Err(9)).
        let leak = build_two_body_vs(false, false, true);
        assert_eq!(strip_two_body_vertex(&leak), Err(9));

        // Inner control flow inside fast body is rejected (Err(21)).
        let mut inner_cf = build_two_body_vs(false, false, false);
        let sm_pos = inner_cf
            .iter()
            .position(|&x| x == hdr(3, OP_SELECTION_MERGE))
            .unwrap();
        inner_cf.splice(sm_pos..sm_pos, [hdr(2, OP_LABEL), 70]);
        assert_eq!(strip_two_body_vertex(&inner_cf), Err(21));

        let mut inner_loop = build_two_body_vs(false, false, false);
        let sm_pos = inner_loop
            .iter()
            .position(|&x| x == hdr(3, OP_SELECTION_MERGE))
            .unwrap();
        inner_loop.splice(sm_pos..sm_pos, [hdr(4, OP_LOOP_MERGE), 40, 40, 0]);
        assert_eq!(strip_two_body_vertex(&inner_loop), Err(21));

        // Side effects inside fast body are rejected (Err(22)).
        let mut side_fx = build_two_body_vs(false, false, false);
        let sm_pos = side_fx
            .iter()
            .position(|&x| x == hdr(3, OP_SELECTION_MERGE))
            .unwrap();
        side_fx.splice(sm_pos..sm_pos, [hdr(3, OP_MEMORY_BARRIER), 11, 11]);
        assert_eq!(strip_two_body_vertex(&side_fx), Err(22));

        let mut with_kill = build_two_body_vs(false, false, false);
        let sm_pos = with_kill
            .iter()
            .position(|&x| x == hdr(3, OP_SELECTION_MERGE))
            .unwrap();
        with_kill.splice(sm_pos..sm_pos, [hdr(1, OP_KILL)]);
        assert_eq!(strip_two_body_vertex(&with_kill), Err(22));

        // Slow body reading an Output variable stored in fast body before overwrite is rejected.
        let mut rbo_out = build_two_body_vs(false, false, false);
        let call_pos = rbo_out
            .iter()
            .position(|&x| (x & 0xffff) == OP_FUNCTION_CALL)
            .unwrap();
        rbo_out.splice(call_pos..call_pos, [hdr(4, OP_LOAD), 4, 71, 20]);
        assert_eq!(strip_two_body_vertex(&rbo_out), Err(23));

        // Slow body reading a Private variable stored in fast body before overwrite is rejected.
        let mut rbo_priv = build_two_body_vs(false, false, false);
        let ptr_ty_pos = rbo_priv
            .iter()
            .position(|&x| x == hdr(4, OP_TYPE_POINTER))
            .unwrap();
        rbo_priv.splice(
            ptr_ty_pos..ptr_ty_pos,
            [hdr(4, OP_TYPE_POINTER), 75, SC_PRIVATE, 4],
        );
        let var_pos = rbo_priv
            .iter()
            .position(|&x| x == hdr(4, OP_VARIABLE))
            .unwrap();
        rbo_priv.splice(var_pos..var_pos, [hdr(4, OP_VARIABLE), 75, 76, SC_PRIVATE]);
        let sm_pos = rbo_priv
            .iter()
            .position(|&x| x == hdr(3, OP_SELECTION_MERGE))
            .unwrap();
        rbo_priv.splice(sm_pos..sm_pos, [hdr(3, OP_STORE), 76, 11]);
        let call_pos = rbo_priv
            .iter()
            .position(|&x| (x & 0xffff) == OP_FUNCTION_CALL)
            .unwrap();
        rbo_priv.splice(call_pos..call_pos, [hdr(4, OP_LOAD), 4, 77, 76]);
        assert_eq!(strip_two_body_vertex(&rbo_priv), Err(23));
    }

    fn build_run_helper_module(
        n_words: u32,
        use_params: bool,
        observe_private: bool,
    ) -> Vec<u32> {
        assert!((1..=4).contains(&n_words));
        let mut w = vec![SPV_MAGIC, SPIRV_VERSION_1_3, 0, 120, 0];
        w.extend_from_slice(&[
            hdr(2, OP_CAPABILITY), 1, // Shader
            hdr(2, OP_CAPABILITY), 11, // Int64
            hdr(2, OP_CAPABILITY), 5347, // PhysicalStorageBufferAddresses
            hdr(9, OP_EXTENSION),
            0x5f56_5053, 0x5f52_484b, 0x7379_6870, 0x6c61_6369,
            0x6f74_735f, 0x6567_6172, 0x6675_625f, 0x0072_6566,
            hdr(3, OP_MEMORY_MODEL), 5348, 1,
            hdr(5, OP_ENTRY_POINT), MODEL_COMPUTE, 1, 0x6e69_616d, 0,
            hdr(6, OP_EXECUTION_MODE), 1, EM_LOCAL_SIZE, 1, 1, 1,
            hdr(2, OP_TYPE_VOID), 2,
            hdr(2, OP_TYPE_BOOL), 3,
            hdr(4, OP_TYPE_INT), 4, 32, 0, // u32
            hdr(4, OP_TYPE_INT), 5, 32, 1, // i32
            hdr(4, OP_TYPE_INT), 6, 64, 0, // u64
            hdr(4, OP_TYPE_VECTOR), 7, 4, 2, // uvec2
            hdr(4, OP_TYPE_VECTOR), 8, 4, 4, // uvec4
            hdr(3, OP_TYPE_FUNCTION), 9, 2, // void ()
            hdr(5, OP_TYPE_FUNCTION), 10, 8, 5, 5, // uvec4 (i32, i32)
            hdr(4, OP_TYPE_POINTER), 11, SC_PHYSICAL_STORAGE_BUFFER, 4,
            hdr(4, OP_TYPE_POINTER), 12, SC_PRIVATE, 4,
            hdr(4, OP_CONSTANT), 4, 13, 0,
            hdr(4, OP_CONSTANT), 5, 14, 0,
            hdr(5, OP_CONSTANT), 6, 15, 0x1000, 0x10,
            hdr(3, OP_CONSTANT_NULL), 8, 16,
            hdr(4, OP_VARIABLE), 12, 17, SC_PRIVATE,
            // main (%1)
            hdr(5, OP_FUNCTION), 2, 1, 0, 9,
            hdr(2, OP_LABEL), 20,
            hdr(6, OP_FUNCTION_CALL), 8, 21, 30, 14, 14,
        ]);
        if observe_private {
            w.extend_from_slice(&[hdr(4, OP_LOAD), 4, 22, 17]);
        }
        w.extend_from_slice(&[
            hdr(1, OP_RETURN),
            hdr(1, OP_FUNCTION_END),
            // Run helper (%30): n_words loads + 1 loop load = n_words + 1 OpConvertUToPtr,
            // plus one LoopMerge and one Private store.
            hdr(5, OP_FUNCTION), 8, 30, 0, 10,
            hdr(3, OP_FUNCTION_PARAMETER), 5, 31,
            hdr(3, OP_FUNCTION_PARAMETER), 5, 32,
            hdr(2, OP_LABEL), 33,
            hdr(3, OP_STORE), 17, 13,
        ]);
        let mut next = 40u32;
        let addr_id = if use_params {
            let u_lo = next;
            let u_hi = next + 1;
            let v2 = next + 2;
            let a64 = next + 3;
            next += 4;
            w.extend_from_slice(&[
                hdr(4, OP_BITCAST), 4, u_lo, 31,
                hdr(4, OP_BITCAST), 4, u_hi, 32,
                hdr(5, OP_COMPOSITE_CONSTRUCT), 7, v2, u_lo, u_hi,
                hdr(4, OP_BITCAST), 6, a64, v2,
            ]);
            a64
        } else {
            15
        };
        w.extend_from_slice(&[
            hdr(2, OP_BRANCH), 34,
            hdr(2, OP_LABEL), 34,
            hdr(4, OP_LOOP_MERGE), 36, 35, 0,
            hdr(2, OP_BRANCH), 35,
            hdr(2, OP_LABEL), 35,
        ]);
        for _ in 0..=n_words {
            let p = next;
            let v = next + 1;
            next += 2;
            w.extend_from_slice(&[
                hdr(4, OP_CONVERT_U_TO_PTR), 11, p, addr_id,
                hdr(6, OP_LOAD), 4, v, p, 2, 4,
            ]);
        }
        w.extend_from_slice(&[
            hdr(2, OP_BRANCH), 36,
            hdr(2, OP_LABEL), 36,
            hdr(2, OP_RETURN_VALUE), 16,
            hdr(1, OP_FUNCTION_END),
        ]);
        w
    }

    #[test]
    fn direct_raw_load_runs_rewrites_vec4_and_partial_runs() {
        let win = RawloadWindow::from_zhi(0x10, 8, 0x20);
        for n in [1u32, 2, 4] {
            let src = build_run_helper_module(n, true, false);
            let (out, nfn) = direct_raw_load_runs(&src, win).expect("rewrite run helper");
            verify_functions_and_calls(&out);
            assert_eq!(nfn, 1);
            assert!(!out.iter().any(|&x| (x & 0xffff) == OP_LOOP_MERGE));
            // Must include end-of-run carry/wrap bounds checks (`OpUGreaterThanEqual` + `OpLogicalAnd`).
            assert!(out.iter().any(|&x| (x & 0xffff) == OP_U_GREATER_THAN_EQUAL));
            assert!(out.iter().any(|&x| (x & 0xffff) == OP_LOGICAL_AND));
            run_spirv_val(&out, &format!("runs_{n}"));
        }

        // (a) Unrelated params (constant address) must remain unchanged.
        let unrelated = build_run_helper_module(2, false, false);
        assert!(direct_raw_load_runs(&unrelated, win).is_none());

        // (b) Observed SC_PRIVATE store in another function must remain unchanged.
        let observed = build_run_helper_module(2, true, true);
        assert!(direct_raw_load_runs(&observed, win).is_none());

        // (c) Windows that can wrap or lack 16-byte zero-page headroom must remain unchanged.
        let valid_src = build_run_helper_module(4, true, false);
        for bad_win in [
            RawloadWindow::from_zhi(0xffff_fffe, 4, 0x20),
            RawloadWindow::from_zhi(0x10, 0, 0x20),
            RawloadWindow {
                hi0: 0x10,
                nhi: 4,
                zero_addr: u64::MAX - 15,
            },
            RawloadWindow {
                hi0: 0x10,
                nhi: 4,
                zero_addr: 0x20_0000_0004,
            },
        ] {
            assert!(direct_raw_load_runs(&valid_src, bad_win).is_none());
        }

        // (d) Arbitrary p_lo + p_hi mixing must NOT be treated as a (lo, hi) 64-bit address.
        let mut mixed = build_run_helper_module(2, true, false);
        let bc_pos = mixed
            .iter()
            .position(|&x| x == hdr(4, OP_BITCAST))
            .unwrap();
        // Replace %40 = bitcast %31 with %40 = bitcast (iadd %31 %32).
        mixed.splice(
            bc_pos..bc_pos + 4,
            [
                hdr(5, OP_IADD), 5, 70, 31, 32,
                hdr(4, OP_BITCAST), 4, 40, 70,
            ],
        );
        assert!(direct_raw_load_runs(&mixed, win).is_none());
    }
}
