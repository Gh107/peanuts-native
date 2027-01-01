// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Opt-in (`DM_VK_RAWLOAD_BASE`) pass that hoists a single 64-bit unsigned range check for a
//! same-block group of `gmem_map` raw global load helper calls sharing a read-only `(base_lo,
//! base_hi)` pointer pair with compile-time constant byte offsets.
//!
//! Two modes are supported:
//! - Cached mode (`rawload_base_cached`): checks `no_wrap(base, max_end)` and
//!   `[base + min_off, base + max_end) <= [K_start, K_end)` against the 6-word `Private` cache
//!   `K0..K5` (reusing an existing `cache_wide_raw_loads` / `cache_raw_loads` cache when present,
//!   or allocating one around a raw wide helper and refreshing it on the cold path).
//! - Windowed mode (`rawload_base_windowed`): when `gident_all_identity()` and a verified
//!   `RawloadWindow` are active, checks `no_wrap(base, max_end - 1)` and that both endpoints lie
//!   inside `[win.hi0 << 32, (win.hi0 + win.nhi) << 32)` with zero `Private` cache words.
//!
//! On the fast path each call becomes a direct `OpConvertUToPtr` + `OpLoad` (storing words 1..3
//! into the wide helper's `Private` array when needed, or constructing `%v4uint` for run helpers).
//! On the cold path the original helper calls execute verbatim so semantics stay bit-exact.
//! Fails closed (returns `None`) whenever offsets are dynamic, sources or the pool table are not
//! provably read-only, or intervening instructions have unsupported side effects.

use crate::operands::Ids;
use crate::spv::*;
use rt_config::RawloadWindow;
use std::collections::{BTreeMap, HashMap, HashSet};

const OP_U_GREATER_THAN: u32 = 172;
const OP_U_GREATER_THAN_EQUAL: u32 = 174;
const OP_COMPOSITE_INSERT: u32 = 82;
const OP_VECTOR_EXTRACT_DYNAMIC: u32 = 77;
const OP_VECTOR_INSERT_DYNAMIC: u32 = 78;
const OP_F_ORD_EQUAL: u32 = 180;
const OP_F_UNORD_NOT_EQUAL: u32 = 183;
const OP_F_ORD_GREATER_THAN: u32 = 186;
const OP_F_ORD_LESS_THAN_EQUAL: u32 = 188;
const OP_F_ORD_GREATER_THAN_EQUAL: u32 = 190;
const OP_U_CONVERT: u32 = 113;
const OP_S_CONVERT: u32 = 114;
const OP_F_CONVERT: u32 = 115;
const OP_CONVERT_F_TO_S: u32 = 110;
const OP_U_MUL_EXTENDED: u32 = 152;
const OP_BIT_FIELD_INSERT: u32 = 201;
const OP_BIT_FIELD_S_EXTRACT: u32 = 202;
const OP_BIT_FIELD_U_EXTRACT: u32 = 203;
const OP_BIT_REVERSE: u32 = 204;
const OP_BIT_COUNT: u32 = 205;
const OP_I_MUL_EXTENDED: u32 = 153;
const OP_ALL: u32 = 155;
const OP_ANY: u32 = 154;
const OP_SIGN_BIT_SET: u32 = 160;
const OP_F_UNORD_EQUAL: u32 = 181;
const OP_F_ORD_NOT_EQUAL: u32 = 182;
const OP_F_UNORD_LESS_THAN: u32 = 185;
const OP_F_UNORD_GREATER_THAN: u32 = 187;
const OP_F_UNORD_LESS_THAN_EQUAL: u32 = 189;
const OP_F_UNORD_GREATER_THAN_EQUAL: u32 = 191;

const OP_SOURCE_CONTINUED: u32 = 2;
const OP_SOURCE: u32 = 3;
const OP_SOURCE_EXTENSION: u32 = 4;
const OP_STRING: u32 = 7;
const OP_MODULE_PROCESSED: u32 = 330;
const SPIRV_VERSION_1_4: u32 = 0x0001_0400;
const MAX_MEM_WORDS: usize = 4;
const MAX_PRIV_STORES: usize = 4;
const MAX_PRIV_WORDS: usize = 32;
const MAX_EXTRACTS: usize = 16;
const MAX_CAST_HOPS: usize = 8;

#[inline]
fn hdr(len: usize, op: u32) -> u32 {
    ((len as u32) << 16) | op
}

#[inline]
fn is_term(op: u32) -> bool {
    matches!(
        op,
        OP_BRANCH
            | OP_BRANCH_CONDITIONAL
            | OP_SWITCH
            | OP_KILL
            | OP_RETURN
            | OP_RETURN_VALUE
            | OP_UNREACHABLE
            | OP_TERMINATE_INVOCATION
    )
}

#[inline]
fn insn_slice(w: &[u32], at: usize) -> &[u32] {
    let len = (w[at] >> 16) as usize;
    &w[at..at + len]
}

#[inline]
fn result_id(op: u32, ins: &[u32]) -> Option<u32> {
    if (OP_TYPE_VOID..=OP_TYPE_FORWARD_POINTER).contains(&op)
        || matches!(op, OP_EXT_INST_IMPORT | OP_LABEL)
    {
        return ins.get(1).copied();
    }
    if matches!(
        op,
        OP_NOP
            | OP_SOURCE_CONTINUED
            | OP_SOURCE
            | OP_SOURCE_EXTENSION
            | OP_NAME
            | OP_MEMBER_NAME
            | OP_STRING
            | OP_LINE
            | OP_NO_LINE
            | OP_MODULE_PROCESSED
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
    ) {
        return None;
    }
    ins.get(2).copied()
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
    fn pointee(&self, ptr_ty: u32, sc: u32) -> u32 {
        if self.op(ptr_ty) == OP_TYPE_POINTER && self.word(ptr_ty, 2) == sc {
            self.word(ptr_ty, 3)
        } else {
            0
        }
    }

    #[inline]
    fn global_var_sc(&self, v: u32) -> Option<u32> {
        let at = *self.def_at.get(v as usize)?;
        (at != 0 && at < self.first_fn && (self.w[at] & 0xffff) == OP_VARIABLE)
            .then(|| self.word(v, 3))
    }

    #[inline]
    fn insn(&self, at: usize) -> &'a [u32] {
        insn_slice(self.w, at)
    }

    fn const_u32(&self, id: u32) -> Option<u32> {
        if self.op(id) != OP_CONSTANT {
            return None;
        }
        let ty = self.word(id, 1);
        if !self.is_i32(ty) {
            return None;
        }
        Some(self.word(id, 3))
    }

    fn strip_bc(&self, mut id: u32) -> u32 {
        for _ in 0..MAX_CAST_HOPS {
            if matches!(self.op(id), OP_BITCAST | OP_COPY_OBJECT) {
                id = self.word(id, 3);
            } else {
                break;
            }
        }
        id
    }
}

#[derive(Clone, Copy, Default)]
struct PrivStore {
    ptr_ty: u32,
    idx_const: u32,
    comp: u32,
}

#[derive(Clone)]
struct WideInfo {
    fn_id: u32,
    ret_ty: u32,
    phys_ptr_ty: u32,
    vec_ty: u32,
    mem_ops: [u32; MAX_MEM_WORDS],
    n_mem_ops: usize,
    table_var: u32,
    table_ptr_ty: u32,
    const_zero: u32,
    /// Present for raw wide helper `H` (used to refresh newly allocated `K0..K5` on cold path).
    last_idx_var: u32,
    last_idx_ptr_ty: u32,
    /// Present for cached wrapper `G` produced by `cache_wide_raw_loads`.
    existing_cache: Option<[u32; 6]>,
    priv_arr: u32,
    stores: [PrivStore; MAX_PRIV_STORES],
    n_stores: usize,
    ret_comp: u32,
}

#[derive(Clone)]
struct RunInfo {
    fn_id: u32,
    ret_ty: u32,
    phys_u32_ptr_ty: u32,
    mem_ops: [u32; MAX_MEM_WORDS],
    n_mem_ops: usize,
    table_var: u32,
    cache_vars: [u32; 6],
    word_count: usize,
}

#[derive(Clone)]
enum HelperInfo {
    Wide(WideInfo),
    Run(RunInfo),
}

impl HelperInfo {
    fn fn_id(&self) -> u32 {
        match self {
            Self::Wide(w) => w.fn_id,
            Self::Run(r) => r.fn_id,
        }
    }

    fn byte_size(&self) -> u64 {
        match self {
            Self::Wide(_) => 16,
            Self::Run(r) => (r.word_count as u64) * 4,
        }
    }

    fn table_var(&self) -> u32 {
        match self {
            Self::Wide(w) => w.table_var,
            Self::Run(r) => r.table_var,
        }
    }

    fn existing_cache(&self) -> Option<[u32; 6]> {
        match self {
            Self::Wide(w) => w.existing_cache,
            Self::Run(r) => Some(r.cache_vars),
        }
    }

    fn priv_arr(&self) -> Option<u32> {
        match self {
            Self::Wide(w) if w.priv_arr != 0 => Some(w.priv_arr),
            _ => None,
        }
    }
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

/// Recognizes raw wide 16-byte helper `H(i32, i32) -> i32` (same contract as `rawload.rs`).
fn analyse_wide_raw(m: &ModView<'_>, ids: &mut Ids, start: usize, end: usize) -> Option<WideInfo> {
    let w = m.w;
    if (w[start] >> 16) < 5 {
        return None;
    }
    let (np, pt, body) = fn_params(m, start, end);
    let mut h = WideInfo {
        fn_id: w[start + 2],
        ret_ty: w[start + 1],
        phys_ptr_ty: 0,
        vec_ty: 0,
        mem_ops: [0; MAX_MEM_WORDS],
        n_mem_ops: 0,
        table_var: 0,
        table_ptr_ty: 0,
        const_zero: 0,
        last_idx_var: 0,
        last_idx_ptr_ty: 0,
        existing_cache: None,
        priv_arr: 0,
        stores: [PrivStore::default(); MAX_PRIV_STORES],
        n_stores: 0,
        ret_comp: 0,
    };
    if np != 2 || !m.is_i32(h.ret_ty) || !m.is_i32(pt[0]) || !m.is_i32(pt[1]) {
        return None;
    }

    let mut n_cu = 0usize;
    let mut cu_at = 0usize;
    let mut i = body;
    while i < end {
        let ins = m.insn(i);
        if (ins[0] & 0xffff) == OP_CONVERT_U_TO_PTR
            && ins.len() >= 4
            && m.is_uvec4(m.pointee(ins[1], SC_PHYSICAL_STORAGE_BUFFER))
        {
            n_cu += 1;
            cu_at = i;
        }
        i += ins.len();
    }
    if n_cu != 1 {
        return None;
    }
    let cu = m.insn(cu_at);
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

    // Reject side effects outside Private/Function.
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
        if op == OP_STORE && ins.len() >= 3 {
            let mut p = ins[1];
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

    // One module-level Private u32 last-index variable loaded and stored exactly once.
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

    // Load block: extracted words stored to one Private array, one returned.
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
        } else if op == OP_STORE && ins.len() >= 3 {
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
            let x = m.strip_bc(ins[1]);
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

/// Recognizes a cached wide wrapper `G(i32, i32) -> i32` produced by `cache_wide_raw_loads`.
fn analyse_wide_cached(
    m: &ModView<'_>,
    wide_raw_by_id: &HashMap<u32, WideInfo>,
    start: usize,
    end: usize,
) -> Option<WideInfo> {
    let w = m.w;
    let (np, pt, body) = fn_params(m, start, end);
    if np != 2 || !m.is_i32(w[start + 1]) || !m.is_i32(pt[0]) || !m.is_i32(pt[1]) {
        return None;
    }
    let mut i = body;
    let mut cache_vars = [0u32; 6];
    let mut n_k = 0usize;
    let mut in_entry = true;
    let mut extra_priv_loads: Vec<u32> = Vec::new();
    let mut called_raw = 0u32;
    let mut n_calls = 0usize;
    let mut n_cu = 0usize;
    while i < end {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        if in_entry && is_term(op) {
            in_entry = false;
        }
        if op == OP_LOAD && ins.len() == 4 {
            let v = ins[3];
            if m.global_var_sc(v) == Some(SC_PRIVATE)
                && m.is_u32(m.pointee(m.word(v, 1), SC_PRIVATE))
            {
                if in_entry {
                    if n_k == 6 || cache_vars[..n_k].contains(&v) {
                        return None;
                    }
                    cache_vars[n_k] = v;
                    n_k += 1;
                } else {
                    extra_priv_loads.push(v);
                }
            }
        } else if op == OP_FUNCTION_CALL && ins.len() == 6 {
            called_raw = ins[3];
            n_calls += 1;
        } else if op == OP_CONVERT_U_TO_PTR
            && ins.len() >= 4
            && m.is_uvec4(m.pointee(ins[1], SC_PHYSICAL_STORAGE_BUFFER))
        {
            n_cu += 1;
        }
        i += ins.len();
    }
    if n_k != 6 || n_calls != 1 || n_cu != 1 {
        return None;
    }
    let mut info = wide_raw_by_id.get(&called_raw)?.clone();
    // Outside the entry block, G may load only the raw helper's `last_idx_var` (once).
    if extra_priv_loads.len() != 1 || extra_priv_loads[0] != info.last_idx_var {
        return None;
    }
    // Must store each of the 6 distinct cache vars exactly once in the miss block.
    let mut store_counts = [0u32; 6];
    i = body;
    while i < end {
        let ins = m.insn(i);
        if (ins[0] & 0xffff) == OP_STORE
            && ins.len() >= 3
            && let Some(pos) = cache_vars.iter().position(|&cv| cv == ins[1])
        {
            store_counts[pos] += 1;
        }
        i += ins.len();
    }
    if store_counts != [1; 6] {
        return None;
    }
    info.fn_id = w[start + 2];
    info.existing_cache = Some(cache_vars);
    Some(info)
}

/// Recognizes a `cache_raw_loads` run helper `R(i32, i32) -> v4uint` (1..=4 word loads).
fn analyse_run_helper(m: &ModView<'_>, start: usize, end: usize) -> Option<RunInfo> {
    let w = m.w;
    if (w[start] >> 16) < 5 {
        return None;
    }
    let ret_ty = w[start + 1];
    if !m.is_uvec4(ret_ty) {
        return None;
    }
    let (np, pt, body) = fn_params(m, start, end);
    if np != 2 || !m.is_i32(pt[0]) || !m.is_i32(pt[1]) {
        return None;
    }
    // Entry block loads 6 distinct Private u32 cache vars and ends in SelectionMerge + BranchCond.
    let mut i = body;
    if i >= end || (m.insn(i)[0] & 0xffff) != OP_LABEL {
        return None;
    }
    i += m.insn(i).len();
    let mut cache_vars = [0u32; 6];
    let mut n_k = 0usize;
    let mut hit_label = 0u32;
    let mut merge_label = 0u32;
    while i < end {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        if op == OP_LOAD && ins.len() == 4 {
            let v = ins[3];
            if m.global_var_sc(v) == Some(SC_PRIVATE)
                && m.is_u32(m.pointee(m.word(v, 1), SC_PRIVATE))
            {
                if n_k == 6 || cache_vars[..n_k].contains(&v) {
                    return None;
                }
                cache_vars[n_k] = v;
                n_k += 1;
            }
        } else if op == OP_SELECTION_MERGE && ins.len() >= 3 {
            merge_label = ins[1];
        } else if op == OP_BRANCH_CONDITIONAL && ins.len() >= 4 {
            hit_label = ins[2];
            i += ins.len();
            break;
        } else if is_term(op) {
            return None;
        }
        i += ins.len();
    }
    if n_k != 6 || hit_label == 0 || merge_label == 0 {
        return None;
    }

    // Parse hit block: 1..=4 OpConvertUToPtr -> PhysicalStorageBuffer uint, followed by OpLoad.
    let mut hit_at = 0usize;
    let mut j = i;
    while j < end {
        let ins = m.insn(j);
        if (ins[0] & 0xffff) == OP_LABEL && ins.len() >= 2 && ins[1] == hit_label {
            hit_at = j + ins.len();
            break;
        }
        j += ins.len();
    }
    if hit_at == 0 {
        return None;
    }
    let mut phys_u32_ptr_ty = 0u32;
    let mut mem_ops = [0u32; MAX_MEM_WORDS];
    let mut n_mem_ops = 0usize;
    let mut word_count = 0usize;
    let mut loaded_ids = [0u32; 4];
    let mut constructed_ok = false;
    j = hit_at;
    while j < end {
        let ins = m.insn(j);
        let op = ins[0] & 0xffff;
        if op == OP_CONVERT_U_TO_PTR && ins.len() >= 4 {
            let pty = ins[1];
            if !m.is_u32(m.pointee(pty, SC_PHYSICAL_STORAGE_BUFFER)) {
                return None;
            }
            if phys_u32_ptr_ty == 0 {
                phys_u32_ptr_ty = pty;
            } else if phys_u32_ptr_ty != pty {
                return None;
            }
        } else if op == OP_LOAD && ins.len() >= 4 {
            if !m.is_u32(ins[1]) || word_count >= 4 {
                return None;
            }
            let n_mem = ins.len() - 4;
            if n_mem > MAX_MEM_WORDS {
                return None;
            }
            if word_count == 0 {
                n_mem_ops = n_mem;
                mem_ops[..n_mem].copy_from_slice(&ins[4..]);
            } else if n_mem != n_mem_ops || ins[4..] != mem_ops[..n_mem] {
                return None;
            }
            loaded_ids[word_count] = ins[2];
            word_count += 1;
        } else if op == OP_COMPOSITE_CONSTRUCT && ins.len() == 7 && ins[1] == ret_ty {
            if word_count == 0 {
                return None;
            }
            // Components 0..word_count must be loaded_ids, remaining must be constant 0.
            let mut ok = true;
            for c in 0..4 {
                let comp = ins[3 + c];
                if c < word_count {
                    ok &= comp == loaded_ids[c];
                } else {
                    ok &= m.const_u32(comp) == Some(0);
                }
            }
            constructed_ok = ok;
        } else if is_term(op) {
            break;
        }
        j += ins.len();
    }
    if !constructed_ok || word_count == 0 || phys_u32_ptr_ty == 0 {
        return None;
    }

    // Confirm the rest of the function reads one Uniform/StorageBuffer pool table.
    let mut table_var = 0u32;
    j = body;
    while j < end {
        let ins = m.insn(j);
        let op = ins[0] & 0xffff;
        if matches!(op, OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN) && ins.len() >= 4 {
            let sc = m.global_var_sc(ins[3]);
            if matches!(sc, Some(SC_UNIFORM | SC_STORAGE_BUFFER)) {
                if table_var == 0 {
                    table_var = ins[3];
                } else if table_var != ins[3] {
                    return None;
                }
            }
        } else if op == OP_FUNCTION_CALL
            || op == OP_CONTROL_BARRIER
            || op == OP_MEMORY_BARRIER
            || (OP_ATOMIC_LOAD..=OP_ATOMIC_XOR).contains(&op)
        {
            return None;
        }
        j += ins.len();
    }
    if table_var == 0 {
        return None;
    }

    Some(RunInfo {
        fn_id: w[start + 2],
        ret_ty,
        phys_u32_ptr_ty,
        mem_ops,
        n_mem_ops,
        table_var,
        cache_vars,
        word_count,
    })
}

/// Checks whether `id` comes from a read-only source (`Uniform`/`Input`/`PushConstant` load or
/// module-level constant), returning its canonical identity.
fn is_readonly_source(m: &ModView<'_>, written_globals: &HashSet<u32>, id: u32) -> bool {
    let x = m.strip_bc(id);
    let op = m.op(x);
    if matches!(op, OP_CONSTANT | OP_CONSTANT_NULL) {
        return true;
    }
    if op == OP_LOAD && m.word(x, 0) >> 16 == 4 {
        let p = m.word(x, 3);
        let root = ptr_root_global(m, p);
        if let Some(g) = root
            && !written_globals.contains(&g)
        {
            return matches!(
                m.global_var_sc(g),
                Some(SC_UNIFORM | SC_INPUT | SC_PUSH_CONSTANT | SC_STORAGE_BUFFER)
            );
        }
    }
    false
}

fn ptr_root_global(m: &ModView<'_>, mut p: u32) -> Option<u32> {
    for _ in 0..MAX_CAST_HOPS {
        let op = m.op(p);
        if matches!(
            op,
            OP_ACCESS_CHAIN
                | OP_IN_BOUNDS_ACCESS_CHAIN
                | OP_PTR_ACCESS_CHAIN
                | OP_IN_BOUNDS_PTR_ACCESS_CHAIN
                | OP_COPY_OBJECT
                | OP_BITCAST
        ) {
            p = m.word(p, 3);
        } else {
            break;
        }
    }
    m.global_var_sc(p).map(|_| p)
}

/// Matches translator's 64-bit `(base_lo, base_hi) + const_off` (with or without carry select).
fn match_base_const_off(
    m: &ModView<'_>,
    written_globals: &HashSet<u32>,
    lo_arg: u32,
    hi_arg: u32,
) -> Option<((u32, u32), u64)> {
    let lo = m.strip_bc(lo_arg);
    let hi = m.strip_bc(hi_arg);

    // Case 1: offset 0.
    if is_readonly_source(m, written_globals, lo) && is_readonly_source(m, written_globals, hi) {
        return Some(((lo, hi), 0));
    }

    // Case 2: lo = base_lo + const_off; hi = base_hi + select(ult(lo, base_lo/off), 1, 0).
    if m.op(lo) == OP_IADD && (m.word(lo, 0) >> 16) == 5 && m.op(hi) == OP_IADD && (m.word(hi, 0) >> 16) == 5 {
        let (a, b) = (m.word(lo, 3), m.word(lo, 4));
        let (base_lo_raw, off_id) = if m.const_u32(b).is_some() {
            (a, b)
        } else if m.const_u32(a).is_some() {
            (b, a)
        } else {
            return None;
        };
        let off = u64::from(m.const_u32(off_id)?);
        let base_lo = m.strip_bc(base_lo_raw);
        if !is_readonly_source(m, written_globals, base_lo) {
            return None;
        }
        let (ha, hb) = (m.word(hi, 3), m.word(hi, 4));
        let (base_hi_raw, carry_raw) = if m.op(hb) == OP_SELECT {
            (ha, hb)
        } else if m.op(ha) == OP_SELECT {
            (hb, ha)
        } else {
            return None;
        };
        let base_hi = m.strip_bc(base_hi_raw);
        if !is_readonly_source(m, written_globals, base_hi) {
            return None;
        }
        // Check carry = OpSelect cond 1 0.
        if (m.word(carry_raw, 0) >> 16) != 6 {
            return None;
        }
        let cond = m.word(carry_raw, 3);
        let t_val = m.word(carry_raw, 4);
        let f_val = m.word(carry_raw, 5);
        if m.const_u32(t_val) != Some(1) || m.const_u32(f_val) != Some(0) {
            return None;
        }
        // cond must be OpULessThan (lo_bc, base_lo_bc) or (lo_bc, off_bc).
        if m.op(cond) != OP_U_LESS_THAN || (m.word(cond, 0) >> 16) != 5 {
            return None;
        }
        let c_lhs = m.strip_bc(m.word(cond, 3));
        let c_rhs = m.strip_bc(m.word(cond, 4));
        if c_lhs != lo || (c_rhs != base_lo && c_rhs != m.strip_bc(off_id)) {
            return None;
        }
        return Some(((base_lo, base_hi), off));
    }
    None
}

/// Traces `(lo_arg, hi_arg)` to a read-only `(base_lo, base_hi)` load pair from the same
/// read-only global variable, allowing either a constant byte offset or a dynamic 64-bit add
/// with carry (`base + dyn_off [+ const_off]`).
fn match_base_dyn_off(
    m: &ModView<'_>,
    written_globals: &HashSet<u32>,
    lo_arg: u32,
    hi_arg: u32,
) -> Option<(u32, u32)> {
    let same_ro_var = |a: u32, b: u32| -> bool {
        if !is_readonly_source(m, written_globals, a) || !is_readonly_source(m, written_globals, b) {
            return false;
        }
        let ga = (m.op(a) == OP_LOAD).then(|| ptr_root_global(m, m.word(a, 3))).flatten();
        let gb = (m.op(b) == OP_LOAD).then(|| ptr_root_global(m, m.word(b, 3))).flatten();
        ga.is_some() && ga == gb
    };

    // Strip up to 2 nested `OpIAdd` layers on `(lo, hi)` looking for a matching read-only pair.
    let mut lo_cur = m.strip_bc(lo_arg);
    let mut hi_cur = m.strip_bc(hi_arg);
    for _ in 0..2 {
        if same_ro_var(lo_cur, hi_cur) {
            return Some((lo_cur, hi_cur));
        }
        if m.op(lo_cur) != OP_IADD || (m.word(lo_cur, 0) >> 16) != 5 {
            return None;
        }
        // Collect additive terms of `hi_cur` (stripping carry OpSelects).
        let mut hi_terms = Vec::with_capacity(4);
        let mut stack = vec![hi_cur];
        while let Some(t) = stack.pop() {
            let tc = m.strip_bc(t);
            if m.op(tc) == OP_IADD && (m.word(tc, 0) >> 16) == 5 && hi_terms.len() + stack.len() < 6
            {
                stack.push(m.word(tc, 3));
                stack.push(m.word(tc, 4));
            } else if m.op(tc) == OP_SELECT && (m.word(tc, 0) >> 16) == 6 {
                // Verify carry select produces 1 or 0.
                let t_val = m.const_u32(m.word(tc, 4));
                let f_val = m.const_u32(m.word(tc, 5));
                if t_val != Some(1) || f_val != Some(0) {
                    return None;
                }
            } else {
                hi_terms.push(tc);
            }
        }
        let la = m.strip_bc(m.word(lo_cur, 3));
        let lb = m.strip_bc(m.word(lo_cur, 4));
        // If one side of `lo_cur` is a read-only load matching a term in `hi_terms`, done.
        for cand_lo in [la, lb] {
            if is_readonly_source(m, written_globals, cand_lo) && m.op(cand_lo) == OP_LOAD {
                for &cand_hi in &hi_terms {
                    if same_ro_var(cand_lo, cand_hi) {
                        return Some((cand_lo, cand_hi));
                    }
                }
            }
        }
        // Otherwise strip an outer constant offset layer (e.g., `base + idx*16 + 12`).
        if m.const_u32(lb).is_some() {
            lo_cur = la;
            if hi_terms.len() == 1 {
                hi_cur = hi_terms[0];
            } else {
                // Keep outer hi_cur unchanged for next iteration.
            }
        } else if m.const_u32(la).is_some() {
            lo_cur = lb;
            if hi_terms.len() == 1 {
                hi_cur = hi_terms[0];
            }
        } else {
            return None;
        }
    }
    same_ro_var(lo_cur, hi_cur).then_some((lo_cur, hi_cur))
}

fn emit_sub_u64(
    out: &mut Vec<u32>,
    nb: &mut u32,
    ctx: &EmitCtx,
    lo: u32,
    hi: u32,
    sz_lo: u32,
    sz_hi: u32,
) -> (u32, u32, u32) {
    let valid = emit_u64_ge(out, nb, ctx, lo, hi, sz_lo, sz_hi);
    let borrow = *nb;
    let b_int = *nb + 1;
    let r_lo = *nb + 2;
    let t_hi = *nb + 3;
    let r_hi = *nb + 4;
    *nb += 5;
    out.extend_from_slice(&[
        hdr(5, OP_U_LESS_THAN), ctx.t_bool, borrow, lo, sz_lo,
        hdr(6, OP_SELECT), ctx.t_u32, b_int, borrow, ctx.c_one, ctx.c_zero,
        hdr(5, OP_I_SUB), ctx.t_u32, r_lo, lo, sz_lo,
        hdr(5, OP_I_SUB), ctx.t_u32, t_hi, hi, sz_hi,
        hdr(5, OP_I_SUB), ctx.t_u32, r_hi, t_hi, b_int,
    ]);
    (valid, r_lo, r_hi)
}

#[allow(clippy::too_many_arguments)]
fn emit_direct_call_at_addr(
    out: &mut Vec<u32>,
    nb: &mut u32,
    ctx: &mut EmitCtx,
    helper: &HelperInfo,
    lo_u: u32,
    hi_u: u32,
    delta: Option<(u32, u32)>,
    dst_id: u32,
) {
    let (lo, hi) = if let Some((dlo, dhi)) = delta {
        emit_add_u64(out, nb, ctx, lo_u, hi_u, dlo, dhi)
    } else {
        (lo_u, hi_u)
    };
    match helper {
        HelperInfo::Wide(h) => {
            let cc = *nb;
            let a64 = *nb + 1;
            let ptr = *nb + 2;
            let vec = *nb + 3;
            *nb += 4;
            out.extend_from_slice(&[
                hdr(5, OP_COMPOSITE_CONSTRUCT), ctx.t_v2, cc, lo, hi,
                hdr(4, OP_BITCAST), ctx.t_u64, a64, cc,
                hdr(4, OP_CONVERT_U_TO_PTR), h.phys_ptr_ty, ptr, a64,
                hdr(4 + h.n_mem_ops, OP_LOAD), h.vec_ty, vec, ptr,
            ]);
            out.extend_from_slice(&h.mem_ops[..h.n_mem_ops]);
            for s in &h.stores[..h.n_stores] {
                let ex_id = *nb;
                let p_id = *nb + 1;
                *nb += 2;
                out.extend_from_slice(&[
                    hdr(5, OP_COMPOSITE_EXTRACT), ctx.t_u32, ex_id, vec, s.comp,
                    hdr(5, OP_ACCESS_CHAIN), s.ptr_ty, p_id, h.priv_arr, s.idx_const,
                    hdr(3, OP_STORE), p_id, ex_id,
                ]);
            }
            if h.ret_ty == ctx.t_u32 {
                out.extend_from_slice(&[
                    hdr(5, OP_COMPOSITE_EXTRACT), ctx.t_u32, dst_id, vec, h.ret_comp,
                ]);
            } else {
                let ex_id = *nb;
                *nb += 1;
                out.extend_from_slice(&[
                    hdr(5, OP_COMPOSITE_EXTRACT), ctx.t_u32, ex_id, vec, h.ret_comp,
                    hdr(4, OP_BITCAST), h.ret_ty, dst_id, ex_id,
                ]);
            }
        }
        HelperInfo::Run(r) => {
            let mut comps = [ctx.c_zero; 4];
            for (wi, comp_slot) in comps.iter_mut().take(r.word_count).enumerate() {
                let (wlo, whi) = if wi == 0 {
                    (lo, hi)
                } else {
                    let o = ctx.const_u32(nb, (wi * 4) as u32);
                    emit_add_u64(out, nb, ctx, lo, hi, o, ctx.c_zero)
                };
                let cc = *nb;
                let a64 = *nb + 1;
                let ptr = *nb + 2;
                let val = *nb + 3;
                *nb += 4;
                out.extend_from_slice(&[
                    hdr(5, OP_COMPOSITE_CONSTRUCT), ctx.t_v2, cc, wlo, whi,
                    hdr(4, OP_BITCAST), ctx.t_u64, a64, cc,
                    hdr(4, OP_CONVERT_U_TO_PTR), r.phys_u32_ptr_ty, ptr, a64,
                    hdr(4 + r.n_mem_ops, OP_LOAD), ctx.t_u32, val, ptr,
                ]);
                out.extend_from_slice(&r.mem_ops[..r.n_mem_ops]);
                *comp_slot = val;
            }
            out.extend_from_slice(&[
                hdr(7, OP_COMPOSITE_CONSTRUCT), r.ret_ty, dst_id, comps[0], comps[1], comps[2],
                comps[3],
            ]);
        }
    }
}

#[derive(Clone)]
struct DynCall {
    orig_label: u32,
    helper_idx: usize,
    group_idx: usize,
    seq: usize,
    cache_vars: Option<[u32; 6]>,
    uses_fresh_cache: bool,
    wide_info_for_refresh: Option<WideInfo>,
}

type DynBaseMap = BTreeMap<(u32, usize, u32, (u32, u32)), Vec<(usize, usize)>>;

struct DynGroup {
    sizes: Vec<u64>,
    /// Populated during emission on `seq == 0` merge block: `(b0..b5, per-size (valid, end_lo, end_hi))`.
    ssa_k: [u32; 6],
    ssa_bounds: BTreeMap<u64, (u32, u32, u32)>,
}

fn is_pure_ssa_op(op: u32) -> bool {
    matches!(
        op,
        OP_BITCAST
            | OP_COPY_OBJECT
            | OP_COMPOSITE_CONSTRUCT
            | OP_COMPOSITE_EXTRACT
            | OP_COMPOSITE_INSERT
            | OP_VECTOR_SHUFFLE
            | OP_VECTOR_EXTRACT_DYNAMIC
            | OP_VECTOR_INSERT_DYNAMIC
            | OP_SELECT
            | OP_IADD
            | OP_I_SUB
            | OP_I_MUL
            | OP_U_DIV
            | OP_S_DIV
            | OP_U_MOD
            | OP_S_REM
            | OP_S_MOD
            | OP_S_NEGATE
            | OP_F_NEGATE
            | OP_F_ADD
            | OP_F_SUB
            | OP_FMUL
            | OP_F_DIV
            | OP_IS_NAN
            | OP_IS_INF
            | OP_ALL
            | OP_ANY
            | OP_SIGN_BIT_SET
            | OP_LOGICAL_OR
            | OP_LOGICAL_AND
            | OP_LOGICAL_NOT
            | OP_I_EQUAL
            | OP_I_NOT_EQUAL
            | OP_U_LESS_THAN
            | OP_U_LESS_THAN_EQUAL
            | OP_U_GREATER_THAN
            | OP_U_GREATER_THAN_EQUAL
            | OP_F_ORD_EQUAL
            | OP_F_UNORD_EQUAL
            | OP_F_ORD_NOT_EQUAL
            | OP_F_UNORD_NOT_EQUAL
            | OP_F_ORD_LESS_THAN
            | OP_F_UNORD_LESS_THAN
            | OP_F_ORD_GREATER_THAN
            | OP_F_UNORD_GREATER_THAN
            | OP_F_ORD_LESS_THAN_EQUAL
            | OP_F_UNORD_LESS_THAN_EQUAL
            | OP_F_ORD_GREATER_THAN_EQUAL
            | OP_F_UNORD_GREATER_THAN_EQUAL
            | OP_SHIFT_RIGHT_LOGICAL
            | OP_SHIFT_RIGHT_ARITHMETIC
            | OP_SHIFT_LEFT_LOGICAL
            | OP_BITWISE_OR
            | OP_BITWISE_XOR
            | OP_BITWISE_AND
            | OP_NOT
            | OP_CONVERT_F_TO_U
            | OP_CONVERT_F_TO_S
            | OP_CONVERT_S_TO_F
            | OP_CONVERT_U_TO_F
            | OP_U_CONVERT
            | OP_S_CONVERT
            | OP_F_CONVERT
            | OP_U_MUL_EXTENDED
            | OP_I_MUL_EXTENDED
            | OP_BIT_FIELD_INSERT
            | OP_BIT_FIELD_S_EXTRACT
            | OP_BIT_FIELD_U_EXTRACT
            | OP_BIT_REVERSE
            | OP_BIT_COUNT
    )
}

#[derive(Clone)]
struct CallSite {
    insn_at: usize,
    helper_idx: usize,
    off: u64,
    size: u64,
}

#[derive(Clone)]
struct Span {
    orig_label: u32,
    start_at: usize,
    end_at: usize, // exclusive
    base: (u32, u32),
    calls: Vec<CallSite>,
    min_off: u64,
    max_end: u64,
    cache_vars: Option<[u32; 6]>,
    uses_fresh_cache: bool,
    wide_info_for_refresh: Option<WideInfo>,
}

struct EmitCtx {
    t_bool: u32,
    t_u32: u32,
    t_v2: u32,
    t_u64: u32,
    c_zero: u32,
    c_one: u32,
    c_eight: u32,
    extra_consts: BTreeMap<u32, u32>,
}

impl EmitCtx {
    fn const_u32(&mut self, nb: &mut u32, v: u32) -> u32 {
        match v {
            0 => self.c_zero,
            1 => self.c_one,
            8 => self.c_eight,
            _ => *self.extra_consts.entry(v).or_insert_with(|| {
                let id = *nb;
                *nb += 1;
                id
            }),
        }
    }
}

fn emit_as_u32(out: &mut Vec<u32>, nb: &mut u32, t_u32: u32, ty: u32, val: u32) -> u32 {
    if ty == t_u32 {
        return val;
    }
    let r = *nb;
    *nb += 1;
    out.extend_from_slice(&[hdr(4, OP_BITCAST), t_u32, r, val]);
    r
}

/// Emits unsigned 64-bit `(lo, hi) + (dlo, dhi)` returning `(sum_lo, sum_hi, overflow_bool)`.
fn emit_add_u64_carry(
    out: &mut Vec<u32>,
    nb: &mut u32,
    ctx: &EmitCtx,
    lo: u32,
    hi: u32,
    dlo: u32,
    dhi: u32,
) -> (u32, u32, u32) {
    let al = *nb;
    let c_lo = *nb + 1;
    let cy = *nb + 2;
    let sh = *nb + 3;
    let c_hi0 = *nb + 4;
    let ah = *nb + 5;
    let c_hi1 = *nb + 6;
    let ov = *nb + 7;
    *nb += 8;
    out.extend_from_slice(&[
        hdr(5, OP_IADD), ctx.t_u32, al, lo, dlo,
        hdr(5, OP_U_LESS_THAN), ctx.t_bool, c_lo, al, lo,
        hdr(6, OP_SELECT), ctx.t_u32, cy, c_lo, ctx.c_one, ctx.c_zero,
        hdr(5, OP_IADD), ctx.t_u32, sh, hi, dhi,
        hdr(5, OP_U_LESS_THAN), ctx.t_bool, c_hi0, sh, hi,
        hdr(5, OP_IADD), ctx.t_u32, ah, sh, cy,
        hdr(5, OP_U_LESS_THAN), ctx.t_bool, c_hi1, ah, sh,
        hdr(5, OP_LOGICAL_OR), ctx.t_bool, ov, c_hi0, c_hi1,
    ]);
    (al, ah, ov)
}

fn emit_add_u64(
    out: &mut Vec<u32>,
    nb: &mut u32,
    ctx: &EmitCtx,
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
        hdr(5, OP_IADD), ctx.t_u32, al, lo, dlo,
        hdr(5, OP_U_LESS_THAN), ctx.t_bool, c, al, lo,
        hdr(6, OP_SELECT), ctx.t_u32, cy, c, ctx.c_one, ctx.c_zero,
        hdr(5, OP_IADD), ctx.t_u32, s, hi, dhi,
        hdr(5, OP_IADD), ctx.t_u32, ah, s, cy,
    ]);
    (al, ah)
}

fn emit_u64_ge(
    out: &mut Vec<u32>,
    nb: &mut u32,
    ctx: &EmitCtx,
    alo: u32,
    ahi: u32,
    blo: u32,
    bhi: u32,
) -> u32 {
    let mut b = [0u32; 5];
    for slot in &mut b {
        *slot = *nb;
        *nb += 1;
    }
    out.extend_from_slice(&[
        hdr(5, OP_U_GREATER_THAN), ctx.t_bool, b[0], ahi, bhi,
        hdr(5, OP_I_EQUAL), ctx.t_bool, b[1], ahi, bhi,
        hdr(5, OP_U_GREATER_THAN_EQUAL), ctx.t_bool, b[2], alo, blo,
        hdr(5, OP_LOGICAL_AND), ctx.t_bool, b[3], b[1], b[2],
        hdr(5, OP_LOGICAL_OR), ctx.t_bool, b[4], b[0], b[3],
    ]);
    b[4]
}

fn emit_u64_le(
    out: &mut Vec<u32>,
    nb: &mut u32,
    ctx: &EmitCtx,
    alo: u32,
    ahi: u32,
    blo: u32,
    bhi: u32,
) -> u32 {
    let mut b = [0u32; 5];
    for slot in &mut b {
        *slot = *nb;
        *nb += 1;
    }
    out.extend_from_slice(&[
        hdr(5, OP_U_LESS_THAN), ctx.t_bool, b[0], ahi, bhi,
        hdr(5, OP_I_EQUAL), ctx.t_bool, b[1], ahi, bhi,
        hdr(5, OP_U_LESS_THAN_EQUAL), ctx.t_bool, b[2], alo, blo,
        hdr(5, OP_LOGICAL_AND), ctx.t_bool, b[3], b[1], b[2],
        hdr(5, OP_LOGICAL_OR), ctx.t_bool, b[4], b[0], b[3],
    ]);
    b[4]
}

fn remap_insn(ids: &mut Ids, ins: &[u32], map: &HashMap<u32, u32>, new_res: u32) -> Vec<u32> {
    let mut copy = ins.to_vec();
    let op = ins[0] & 0xffff;
    ids.read(ins);
    for &pos in &ids.positions {
        let idx = pos as usize;
        if let Some(&mapped) = map.get(&copy[idx]) {
            copy[idx] = mapped;
        }
    }
    if new_res != 0 {
        let rpos = if (OP_TYPE_VOID..=OP_TYPE_FORWARD_POINTER).contains(&op)
            || matches!(op, OP_EXT_INST_IMPORT | OP_LABEL)
        {
            1
        } else {
            2
        };
        if rpos < copy.len() {
            copy[rpos] = new_res;
        }
    }
    copy
}

#[allow(clippy::too_many_arguments)]
fn emit_direct_call(
    out: &mut Vec<u32>,
    nb: &mut u32,
    ctx: &mut EmitCtx,
    helper: &HelperInfo,
    base_lo_u: u32,
    base_hi_u: u32,
    off: u64,
    delta: Option<(u32, u32)>,
    dst_id: u32,
) {
    let (mut lo, mut hi) = if off == 0 {
        (base_lo_u, base_hi_u)
    } else {
        let olo = ctx.const_u32(nb, off as u32);
        let ohi = ctx.const_u32(nb, (off >> 32) as u32);
        emit_add_u64(out, nb, ctx, base_lo_u, base_hi_u, olo, ohi)
    };
    if let Some((dlo, dhi)) = delta {
        (lo, hi) = emit_add_u64(out, nb, ctx, lo, hi, dlo, dhi);
    }
    match helper {
        HelperInfo::Wide(h) => {
            let cc = *nb;
            let a64 = *nb + 1;
            let ptr = *nb + 2;
            let vec = *nb + 3;
            *nb += 4;
            out.extend_from_slice(&[
                hdr(5, OP_COMPOSITE_CONSTRUCT), ctx.t_v2, cc, lo, hi,
                hdr(4, OP_BITCAST), ctx.t_u64, a64, cc,
                hdr(4, OP_CONVERT_U_TO_PTR), h.phys_ptr_ty, ptr, a64,
                hdr(4 + h.n_mem_ops, OP_LOAD), h.vec_ty, vec, ptr,
            ]);
            out.extend_from_slice(&h.mem_ops[..h.n_mem_ops]);
            for s in &h.stores[..h.n_stores] {
                let ex_id = *nb;
                let p_id = *nb + 1;
                *nb += 2;
                out.extend_from_slice(&[
                    hdr(5, OP_COMPOSITE_EXTRACT), ctx.t_u32, ex_id, vec, s.comp,
                    hdr(5, OP_ACCESS_CHAIN), s.ptr_ty, p_id, h.priv_arr, s.idx_const,
                    hdr(3, OP_STORE), p_id, ex_id,
                ]);
            }
            if h.ret_ty == ctx.t_u32 {
                out.extend_from_slice(&[
                    hdr(5, OP_COMPOSITE_EXTRACT), ctx.t_u32, dst_id, vec, h.ret_comp,
                ]);
            } else {
                let ex_id = *nb;
                *nb += 1;
                out.extend_from_slice(&[
                    hdr(5, OP_COMPOSITE_EXTRACT), ctx.t_u32, ex_id, vec, h.ret_comp,
                    hdr(4, OP_BITCAST), h.ret_ty, dst_id, ex_id,
                ]);
            }
        }
        HelperInfo::Run(r) => {
            let mut comps = [ctx.c_zero; 4];
            for (wi, comp_slot) in comps.iter_mut().take(r.word_count).enumerate() {
                let (wlo, whi) = if wi == 0 {
                    (lo, hi)
                } else {
                    let o = ctx.const_u32(nb, (wi * 4) as u32);
                    emit_add_u64(out, nb, ctx, lo, hi, o, ctx.c_zero)
                };
                let cc = *nb;
                let a64 = *nb + 1;
                let ptr = *nb + 2;
                let val = *nb + 3;
                *nb += 4;
                out.extend_from_slice(&[
                    hdr(5, OP_COMPOSITE_CONSTRUCT), ctx.t_v2, cc, wlo, whi,
                    hdr(4, OP_BITCAST), ctx.t_u64, a64, cc,
                    hdr(4, OP_CONVERT_U_TO_PTR), r.phys_u32_ptr_ty, ptr, a64,
                    hdr(4 + r.n_mem_ops, OP_LOAD), ctx.t_u32, val, ptr,
                ]);
                out.extend_from_slice(&r.mem_ops[..r.n_mem_ops]);
                *comp_slot = val;
            }
            out.extend_from_slice(&[
                hdr(7, OP_COMPOSITE_CONSTRUCT), r.ret_ty, dst_id, comps[0], comps[1], comps[2],
                comps[3],
            ]);
        }
    }
}

fn emit_refresh_cache(
    out: &mut Vec<u32>,
    nb: &mut u32,
    ctx: &mut EmitCtx,
    h: &WideInfo,
    cache_vars: [u32; 6],
) {
    let idx_val = *nb;
    let idx_mul = *nb + 1;
    *nb += 2;
    out.extend_from_slice(&[
        hdr(4, OP_LOAD), ctx.t_u32, idx_val, h.last_idx_var,
        hdr(5, OP_I_MUL), ctx.t_u32, idx_mul, idx_val, ctx.c_eight,
    ]);
    for (n, &cv) in cache_vars.iter().enumerate() {
        let cn = ctx.const_u32(nb, n as u32);
        let word_idx = *nb;
        let tbl_ptr = *nb + 1;
        let word_val = *nb + 2;
        *nb += 3;
        out.extend_from_slice(&[
            hdr(5, OP_IADD), ctx.t_u32, word_idx, idx_mul, cn,
            hdr(6, OP_ACCESS_CHAIN), h.table_ptr_ty, tbl_ptr, h.table_var, h.const_zero, word_idx,
            hdr(4, OP_LOAD), ctx.t_u32, word_val, tbl_ptr,
            hdr(3, OP_STORE), cv, word_val,
        ]);
    }
}

/// Hoists one 64-bit cached-entry range check per contiguous same-block group of `gmem_map` raw
/// load helper calls sharing a read-only `(base_lo, base_hi)` pointer pair with constant offsets.
pub(crate) fn rawload_base_cached(words: &[u32]) -> Option<(Vec<u32>, usize, usize)> {
    rawload_base_inner(words, None)
}

/// Hoists one 64-bit identity-window range check per contiguous same-block group of `gmem_map` raw
/// load helper calls sharing a read-only `(base_lo, base_hi)` pointer pair with constant offsets.
pub(crate) fn rawload_base_windowed(
    words: &[u32],
    win: RawloadWindow,
) -> Option<(Vec<u32>, usize, usize)> {
    if !win.is_valid() {
        return None;
    }
    rawload_base_inner(words, Some(win))
}

fn rawload_base_inner(
    words: &[u32],
    win: Option<RawloadWindow>,
) -> Option<(Vec<u32>, usize, usize)> {
    if words.len() < 5 || words[0] != SPV_MAGIC {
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
    let mut ids = Ids::default();

    let mut t_bool = 0u32;
    let mut t_u32 = 0u32;
    let mut t_v2 = 0u32;
    let mut t_u64 = 0u32;
    let mut entry_count = 0usize;
    let mut entry_id = 0u32;
    let mut fns: Vec<(usize, usize)> = Vec::new();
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
            fns.push((start, i + ins.len()));
        } else if op == OP_ENTRY_POINT && ins.len() >= 3 {
            entry_count += 1;
            entry_id = ins[2];
        }
        if let Some(res) = result_id(op, ins)
            && (res as usize) < m.def_at.len()
        {
            m.def_at[res as usize] = i;
        }
        i += ins.len();
    }
    if open_fn.is_some() || entry_count != 1 || fns.len() < 2 {
        return None;
    }
    i = 5;
    while i < m.first_fn {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        if op == OP_TYPE_BOOL && ins.len() >= 2 {
            t_bool = ins[1];
        } else if op == OP_TYPE_INT && ins.len() >= 4 && ins[2] == 32 && ins[3] == 0 {
            t_u32 = ins[1];
        } else if op == OP_TYPE_INT && ins.len() >= 4 && ins[2] == 64 && ins[3] == 0 {
            t_u64 = ins[1];
        } else if op == OP_TYPE_VECTOR && ins.len() >= 4 && ins[3] == 2 && m.is_u32(ins[2]) {
            t_v2 = ins[1];
        }
        i += ins.len();
    }
    if t_u32 == 0 {
        return None;
    }

    // Collect all IDs referenced by metadata/decorations in `5..m.first_fn` so we never alter
    // or orphan a decorated/named ID.
    let mut meta_ids: HashSet<u32> = HashSet::new();
    i = 5;
    while i < m.first_fn {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        match op {
            OP_NAME | OP_MEMBER_NAME | OP_DECORATE | OP_MEMBER_DECORATE | OP_DECORATE_ID
            | OP_DECORATE_STRING | OP_MEMBER_DECORATE_STRING if ins.len() >= 2 => {
                meta_ids.insert(ins[1]);
            }
            OP_GROUP_DECORATE | OP_GROUP_MEMBER_DECORATE => {
                for &t in ins.iter().skip(2) {
                    meta_ids.insert(t);
                }
            }
            _ => {}
        }
        i += ins.len();
    }

    // Track all global variables that are ever written/atomically touched.
    let mut ptr_root: HashMap<u32, u32> = HashMap::new();
    let mut written_globals: HashSet<u32> = HashSet::new();
    i = m.first_fn;
    while i < words.len() {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        if matches!(
            op,
            OP_ACCESS_CHAIN
                | OP_IN_BOUNDS_ACCESS_CHAIN
                | OP_PTR_ACCESS_CHAIN
                | OP_IN_BOUNDS_PTR_ACCESS_CHAIN
                | OP_COPY_OBJECT
                | OP_BITCAST
        ) && ins.len() >= 4
        {
            let root = ptr_root.get(&ins[3]).copied().unwrap_or(ins[3]);
            if m.global_var_sc(root).is_some() {
                ptr_root.insert(ins[2], root);
            }
        }
        if matches!(
            op,
            OP_STORE | OP_ATOMIC_STORE | OP_COPY_MEMORY | OP_COPY_MEMORY_SIZED
        ) && ins.len() >= 2
        {
            let root = ptr_root.get(&ins[1]).copied().unwrap_or(ins[1]);
            if m.global_var_sc(root).is_some() {
                written_globals.insert(root);
            }
        } else if ((OP_ATOMIC_LOAD..=OP_ATOMIC_XOR).contains(&op)
            || matches!(op, OP_ATOMIC_FMIN_EXT | OP_ATOMIC_FMAX_EXT | OP_ATOMIC_FADD_EXT))
            && ins.len() >= 4
        {
            let root = ptr_root.get(&ins[3]).copied().unwrap_or(ins[3]);
            if m.global_var_sc(root).is_some() {
                written_globals.insert(root);
            }
        }
        i += ins.len();
    }

    // Discover helpers.
    let mut wide_raw_by_id: HashMap<u32, WideInfo> = HashMap::new();
    let mut helper_fns: Vec<HelperInfo> = Vec::new();
    let mut helper_spans: HashSet<usize> = HashSet::new();
    for &(fs, fe) in &fns {
        if let Some(h) = analyse_wide_raw(&m, &mut ids, fs, fe) {
            if written_globals.contains(&h.table_var) {
                continue;
            }
            wide_raw_by_id.insert(h.fn_id, h.clone());
            helper_fns.push(HelperInfo::Wide(h));
            helper_spans.insert(fs);
        }
    }
    for &(fs, fe) in &fns {
        if helper_spans.contains(&fs) {
            continue;
        }
        if let Some(gw) = analyse_wide_cached(&m, &wide_raw_by_id, fs, fe) {
            helper_fns.push(HelperInfo::Wide(gw));
            helper_spans.insert(fs);
        } else if let Some(rh) = analyse_run_helper(&m, fs, fe) {
            if written_globals.contains(&rh.table_var) {
                continue;
            }
            helper_fns.push(HelperInfo::Run(rh));
            helper_spans.insert(fs);
        }
    }
    if helper_fns.is_empty() {
        return None;
    }
    let helper_by_id: HashMap<u32, usize> = helper_fns
        .iter()
        .enumerate()
        .map(|(idx, h)| (h.fn_id(), idx))
        .collect();

    // Ensure no raw wide helper's `last_idx_var` is referenced outside its own function or its
    // direct `cache_wide_raw_loads` wrapper.
    let mut wide_raw_ok: HashSet<u32> = wide_raw_by_id.keys().copied().collect();
    let wrapper_parent: HashMap<u32, u32> = helper_fns
        .iter()
        .filter_map(|h| match h {
            HelperInfo::Wide(w) if w.existing_cache.is_some() => {
                // Find the raw helper ID called by this wrapper.
                let wf_at = *m.def_at.get(w.fn_id as usize)?;
                let mut cur = wf_at;
                while cur < words.len() {
                    let ins = m.insn(cur);
                    if (ins[0] & 0xffff) == OP_FUNCTION_END {
                        break;
                    }
                    if (ins[0] & 0xffff) == OP_FUNCTION_CALL && ins.len() == 6 {
                        return Some((w.fn_id, ins[3]));
                    }
                    cur += ins.len();
                }
                None
            }
            _ => None,
        })
        .collect();
    for &(fs, fe) in &fns {
        let fn_id = words[fs + 2];
        let mut k = fs;
        while k < fe {
            let ins = m.insn(k);
            for (&raw_id, h) in &wide_raw_by_id {
                let allowed = fn_id == raw_id || wrapper_parent.get(&fn_id) == Some(&raw_id);
                if !allowed && count_uses(&mut ids, ins, h.last_idx_var) > 0 {
                    wide_raw_ok.remove(&raw_id);
                }
            }
            k += ins.len();
        }
    }

    // Also allow reading from any wide helper's `priv_arr` inside spans (not other mutables).
    let priv_arrs: HashSet<u32> = helper_fns.iter().filter_map(|h| h.priv_arr()).collect();

    // Identify all loop-header blocks (`OP_LOOP_MERGE`) in the entry function so we NEVER split
    // them (Audit #1).
    let mut loop_header_labels: HashSet<u32> = HashSet::new();
    for &(fs, fe) in &fns {
        if words[fs + 2] != entry_id || helper_spans.contains(&fs) {
            continue;
        }
        let mut cur_lbl = 0u32;
        let mut k = fs;
        while k < fe {
            let ins = m.insn(k);
            let op = ins[0] & 0xffff;
            if op == OP_LABEL && ins.len() >= 2 {
                cur_lbl = ins[1];
            } else if op == OP_LOOP_MERGE && cur_lbl != 0 {
                loop_header_labels.insert(cur_lbl);
            }
            k += ins.len();
        }
    }

    // Scan entry function for contiguous same-block constant-offset spans (Phase 1) sharing a
    // read-only `(base_lo, base_hi)` pair, skipping loop-header blocks.
    let mut nb = bound;
    let mut fresh_cache_vars: Option<[u32; 6]> = None;
    let mut fresh_cache_ptr_ty = 0u32;
    let mut spans: Vec<Span> = Vec::new();
    let mut phase1_call_ats: HashSet<usize> = HashSet::new();
    let mut total_hoisted_calls = 0usize;

    for &(fs, fe) in &fns {
        if words[fs + 2] != entry_id || helper_spans.contains(&fs) {
            continue;
        }
        let mut cur_label = 0u32;
        let mut k = fs;
        let mut active_calls: Vec<CallSite> = Vec::new();
        let mut active_base: Option<(u32, u32)> = None;
        let mut active_cache: Option<[u32; 6]> = None;
        let mut active_uses_fresh = false;
        let mut active_wide_refresh: Option<WideInfo> = None;

        let flush = |active_calls: &mut Vec<CallSite>,
                     active_base: &mut Option<(u32, u32)>,
                     active_cache: &mut Option<[u32; 6]>,
                     active_uses_fresh: &mut bool,
                     active_wide_refresh: &mut Option<WideInfo>,
                     cur_label: u32,
                     spans: &mut Vec<Span>,
                     phase1_call_ats: &mut HashSet<usize>,
                     total_hoisted_calls: &mut usize| {
            if !loop_header_labels.contains(&cur_label)
                && active_calls.len() >= 2
                && let Some(base) = *active_base
            {
                let start_at = active_calls.first().unwrap().insn_at;
                let last_at = active_calls.last().unwrap().insn_at;
                let end_at = last_at + (words[last_at] >> 16) as usize;
                // Fail closed on this span if any defined ID is referenced by metadata (Audit #7).
                let mut meta_hit = false;
                let mut mp = start_at;
                while mp < end_at {
                    let mins = m.insn(mp);
                    if let Some(res) = result_id(mins[0] & 0xffff, mins)
                        && meta_ids.contains(&res)
                    {
                        meta_hit = true;
                        break;
                    }
                    mp += mins.len();
                }
                let mut min_off = u64::MAX;
                let mut max_end = 0u64;
                let mut ok = !meta_hit;
                for c in active_calls.iter() {
                    let Some(end) = c.off.checked_add(c.size) else {
                        ok = false;
                        break;
                    };
                    min_off = min_off.min(c.off);
                    max_end = max_end.max(end);
                }
                if ok && max_end > min_off {
                    for c in active_calls.iter() {
                        phase1_call_ats.insert(c.insn_at);
                    }
                    *total_hoisted_calls += active_calls.len();
                    spans.push(Span {
                        orig_label: cur_label,
                        start_at,
                        end_at,
                        base,
                        calls: std::mem::take(active_calls),
                        min_off,
                        max_end,
                        cache_vars: *active_cache,
                        uses_fresh_cache: *active_uses_fresh,
                        wide_info_for_refresh: active_wide_refresh.take(),
                    });
                }
            }
            active_calls.clear();
            *active_base = None;
            *active_cache = None;
            *active_uses_fresh = false;
            *active_wide_refresh = None;
        };

        while k < fe {
            let ins = m.insn(k);
            let op = ins[0] & 0xffff;
            if op == OP_LABEL && ins.len() >= 2 {
                flush(
                    &mut active_calls,
                    &mut active_base,
                    &mut active_cache,
                    &mut active_uses_fresh,
                    &mut active_wide_refresh,
                    cur_label,
                    &mut spans,
                    &mut phase1_call_ats,
                    &mut total_hoisted_calls,
                );
                cur_label = ins[1];
                k += ins.len();
                continue;
            }
            if is_term(op) || matches!(op, OP_SELECTION_MERGE | OP_LOOP_MERGE) {
                flush(
                    &mut active_calls,
                    &mut active_base,
                    &mut active_cache,
                    &mut active_uses_fresh,
                    &mut active_wide_refresh,
                    cur_label,
                    &mut spans,
                    &mut phase1_call_ats,
                    &mut total_hoisted_calls,
                );
                k += ins.len();
                continue;
            }
            if loop_header_labels.contains(&cur_label) {
                k += ins.len();
                continue;
            }
            if op == OP_FUNCTION_CALL && ins.len() == 6 {
                if let Some(&hidx) = helper_by_id.get(&ins[3]) {
                    let h = &helper_fns[hidx];
                    if let Some((base, off)) =
                        match_base_const_off(&m, &written_globals, ins[4], ins[5])
                    {
                        let (cache_ok, this_cache, this_fresh, this_refresh) = if win.is_some() {
                            (true, None, false, None)
                        } else if let Some(cv) = h.existing_cache() {
                            (true, Some(cv), false, None)
                        } else if let HelperInfo::Wide(wi) = h
                            && wide_raw_ok.contains(&wi.fn_id)
                        {
                            let cv = *fresh_cache_vars.get_or_insert_with(|| {
                                let mut arr = [0u32; 6];
                                for s in &mut arr {
                                    *s = nb;
                                    nb += 1;
                                }
                                fresh_cache_ptr_ty = wi.last_idx_ptr_ty;
                                arr
                            });
                            (true, Some(cv), true, Some(wi.clone()))
                        } else {
                            (false, None, false, None)
                        };

                        let same_group = cache_ok
                            && active_base == Some(base)
                            && (win.is_some() || active_cache == this_cache);
                        if same_group {
                            active_calls.push(CallSite {
                                insn_at: k,
                                helper_idx: hidx,
                                off,
                                size: h.byte_size(),
                            });
                            if this_refresh.is_some() {
                                active_wide_refresh = this_refresh;
                            }
                        } else {
                            flush(
                                &mut active_calls,
                                &mut active_base,
                                &mut active_cache,
                                &mut active_uses_fresh,
                                &mut active_wide_refresh,
                                cur_label,
                                &mut spans,
                                &mut phase1_call_ats,
                                &mut total_hoisted_calls,
                            );
                            if cache_ok {
                                active_base = Some(base);
                                active_cache = this_cache;
                                active_uses_fresh = this_fresh;
                                active_wide_refresh = this_refresh;
                                active_calls.push(CallSite {
                                    insn_at: k,
                                    helper_idx: hidx,
                                    off,
                                    size: h.byte_size(),
                                });
                            }
                        }
                        k += ins.len();
                        continue;
                    }
                }
                flush(
                    &mut active_calls,
                    &mut active_base,
                    &mut active_cache,
                    &mut active_uses_fresh,
                    &mut active_wide_refresh,
                    cur_label,
                    &mut spans,
                    &mut phase1_call_ats,
                    &mut total_hoisted_calls,
                );
                k += ins.len();
                continue;
            }
            if !active_calls.is_empty() {
                let allowed_mid = is_pure_ssa_op(op)
                    || (matches!(op, OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN)
                        && ins.len() >= 4
                        && (priv_arrs.contains(&ins[3])
                            || matches!(
                                m.global_var_sc(ins[3]),
                                Some(SC_UNIFORM | SC_INPUT | SC_PUSH_CONSTANT | SC_STORAGE_BUFFER)
                            ) && !written_globals.contains(&ins[3])))
                    || (op == OP_LOAD
                        && ins.len() == 4
                        && ptr_root_global(&m, ins[3]).is_some_and(|g| {
                            priv_arrs.contains(&g)
                                || (matches!(
                                    m.global_var_sc(g),
                                    Some(
                                        SC_UNIFORM
                                            | SC_INPUT
                                            | SC_PUSH_CONSTANT
                                            | SC_STORAGE_BUFFER
                                    )
                                ) && !written_globals.contains(&g))
                        }));
                if !allowed_mid {
                    flush(
                        &mut active_calls,
                        &mut active_base,
                        &mut active_cache,
                        &mut active_uses_fresh,
                        &mut active_wide_refresh,
                        cur_label,
                        &mut spans,
                        &mut phase1_call_ats,
                        &mut total_hoisted_calls,
                    );
                }
            }
            k += ins.len();
        }
        flush(
            &mut active_calls,
            &mut active_base,
            &mut active_cache,
            &mut active_uses_fresh,
            &mut active_wide_refresh,
            cur_label,
            &mut spans,
            &mut phase1_call_ats,
            &mut total_hoisted_calls,
        );
    }

    // Phase 2: dynamic-offset same-base SSA snapshot hoisting within non-loop-header blocks.
    // Groups remaining calls sharing a read-only `(base_lo, base_hi)` pair (>=2 calls per block).
    let mut dyn_calls: Vec<DynCall> = Vec::new();
    let mut dyn_groups: Vec<DynGroup> = Vec::new();
    let mut dyn_call_by_at: HashMap<usize, usize> = HashMap::new();
    for &(fs, fe) in &fns {
        if words[fs + 2] != entry_id || helper_spans.contains(&fs) {
            continue;
        }
        let mut by_block_base: DynBaseMap = BTreeMap::new();
        let mut cur_label = 0u32;
        let mut seg_id = 0usize;
        let mut k = fs;
        while k < fe {
            let ins = m.insn(k);
            let op = ins[0] & 0xffff;
            if op == OP_LABEL && ins.len() >= 2 {
                cur_label = ins[1];
                seg_id += 1;
            } else if is_term(op)
                || matches!(
                    op,
                    OP_SELECTION_MERGE
                        | OP_LOOP_MERGE
                        | OP_CONTROL_BARRIER
                        | OP_MEMORY_BARRIER
                        | OP_IMAGE_WRITE
                        | OP_COPY_MEMORY
                        | OP_COPY_MEMORY_SIZED
                        | OP_ATOMIC_FMIN_EXT
                        | OP_ATOMIC_FMAX_EXT
                        | OP_ATOMIC_FADD_EXT
                )
                || (OP_ATOMIC_LOAD..=OP_ATOMIC_XOR).contains(&op)
            {
                seg_id += 1;
            } else if op == OP_STORE && ins.len() >= 2 {
                let sc = ptr_root_global(&m, ins[1]).and_then(|g| m.global_var_sc(g));
                if !matches!(sc, Some(SC_OUTPUT)) {
                    // Check for local Function-scope variable store (never aliases globals).
                    let is_fn_var = sc.is_none() && {
                        let mut p = ins[1];
                        for _ in 0..MAX_CAST_HOPS {
                            if matches!(
                                m.op(p),
                                OP_ACCESS_CHAIN
                                    | OP_IN_BOUNDS_ACCESS_CHAIN
                                    | OP_PTR_ACCESS_CHAIN
                                    | OP_IN_BOUNDS_PTR_ACCESS_CHAIN
                                    | OP_COPY_OBJECT
                                    | OP_BITCAST
                            ) {
                                p = m.word(p, 3);
                            } else {
                                break;
                            }
                        }
                        m.op(p) == OP_VARIABLE && m.word(p, 3) == SC_FUNCTION
                    };
                    if !is_fn_var {
                        seg_id += 1;
                    }
                }
            } else if op == OP_FUNCTION_CALL {
                if ins.len() == 6
                    && !loop_header_labels.contains(&cur_label)
                    && !phase1_call_ats.contains(&k)
                    && !meta_ids.contains(&ins[2])
                    && let Some(&hidx) = helper_by_id.get(&ins[3])
                {
                    if let Some(base) = match_base_dyn_off(&m, &written_globals, ins[4], ins[5]) {
                        let h = &helper_fns[hidx];
                        let ok = win.is_some()
                            || h.existing_cache().is_some()
                            || matches!(h, HelperInfo::Wide(wi) if wide_raw_ok.contains(&wi.fn_id));
                        if ok {
                            by_block_base
                                .entry((cur_label, seg_id, h.table_var(), base))
                                .or_default()
                                .push((k, hidx));
                        }
                    }
                } else if ins.len() < 4 || !helper_by_id.contains_key(&ins[3]) {
                    seg_id += 1;
                }
            }
            k += ins.len();
        }
        for ((lbl, _seg, _table_var, _base), members) in by_block_base {
            if members.len() < 2 {
                continue;
            }
            let gidx = dyn_groups.len();
            let mut sizes: Vec<u64> = Vec::new();
            for &(_, hidx) in &members {
                let sz = helper_fns[hidx].byte_size();
                if !sizes.contains(&sz) {
                    sizes.push(sz);
                }
            }
            sizes.sort_unstable();
            dyn_groups.push(DynGroup {
                sizes,
                ssa_k: [0; 6],
                ssa_bounds: BTreeMap::new(),
            });
            for (seq, &(insn_at, hidx)) in members.iter().enumerate() {
                let h = &helper_fns[hidx];
                // Only `seq == 0` reads `cache_vars` (and refreshes `fresh_cache_vars` on cold
                // miss); `seq > 0` calls use only the SSA snapshot produced at `seq == 0`.
                let (cv, uses_fresh, wi_ref) = if win.is_some() || seq > 0 {
                    (None, false, None)
                } else if let Some(ec) = h.existing_cache() {
                    (Some(ec), false, None)
                } else if let HelperInfo::Wide(wi) = h {
                    let arr = *fresh_cache_vars.get_or_insert_with(|| {
                        let mut a = [0u32; 6];
                        for s in &mut a {
                            *s = nb;
                            nb += 1;
                        }
                        fresh_cache_ptr_ty = wi.last_idx_ptr_ty;
                        a
                    });
                    (Some(arr), true, Some(wi.clone()))
                } else {
                    (None, false, None)
                };
                let di = dyn_calls.len();
                dyn_call_by_at.insert(insn_at, di);
                dyn_calls.push(DynCall {
                    orig_label: lbl,
                    helper_idx: hidx,
                    group_idx: gidx,
                    seq,
                    cache_vars: cv,
                    uses_fresh_cache: uses_fresh,
                    wide_info_for_refresh: wi_ref,
                });
            }
            total_hoisted_calls += members.len();
        }
    }

    if spans.is_empty() && dyn_calls.is_empty() {
        return None;
    }

    // Only keep `fresh_cache_vars` if at least one span or dynamic call uses them.
    let need_fresh_cache = spans.iter().any(|s| s.uses_fresh_cache)
        || dyn_calls.iter().any(|d| d.uses_fresh_cache);
    if !need_fresh_cache {
        fresh_cache_vars = None;
    }

    // Allocate shared types and constants if missing.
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
    let c_zero = nb;
    let c_one = nb + 1;
    let c_eight = nb + 2;
    let c_ones = nb + 3;
    nb += 4;
    let mut ctx = EmitCtx {
        t_bool,
        t_u32,
        t_v2,
        t_u64,
        c_zero,
        c_one,
        c_eight,
        extra_consts: BTreeMap::new(),
    };

    // Build span metadata: live-out IDs, replacement regions, and block label merge map.
    let mut span_by_start: HashMap<usize, usize> = HashMap::new();
    let mut skip_spans: HashMap<usize, usize> = HashMap::new();
    for (si, sp) in spans.iter().enumerate() {
        span_by_start.insert(sp.start_at, si);
        skip_spans.insert(sp.start_at, sp.end_at);
    }

    // Compute live-out values for each span across the entire entry function.
    let mut span_defs: Vec<Vec<(u32, u32)>> = vec![Vec::new(); spans.len()]; // (res_id, res_ty)
    let mut span_def_sets: Vec<HashSet<u32>> = vec![HashSet::new(); spans.len()];
    let mut call_map_by_span: Vec<HashMap<usize, usize>> = vec![HashMap::new(); spans.len()];
    for (si, sp) in spans.iter().enumerate() {
        for (ci, c) in sp.calls.iter().enumerate() {
            call_map_by_span[si].insert(c.insn_at, ci);
        }
        let mut p = sp.start_at;
        while p < sp.end_at {
            let ins = m.insn(p);
            let op = ins[0] & 0xffff;
            if let Some(res) = result_id(op, ins)
                && ins.len() >= 3
            {
                span_defs[si].push((res, ins[1]));
                span_def_sets[si].insert(res);
            }
            p += ins.len();
        }
    }
    let mut span_live_outs: Vec<Vec<(u32, u32)>> = vec![Vec::new(); spans.len()];
    for (si, sp) in spans.iter().enumerate() {
        let mut live: HashSet<u32> = HashSet::new();
        let mut p = m.first_fn;
        while p < words.len() {
            let ins = m.insn(p);
            if p >= sp.start_at && p < sp.end_at {
                p += ins.len();
                continue;
            }
            ids.read(ins);
            for &pos in &ids.positions {
                let id = ins[pos as usize];
                if span_def_sets[si].contains(&id) {
                    live.insert(id);
                }
            }
            p += ins.len();
        }
        for &(id, ty) in &span_defs[si] {
            if live.contains(&id) {
                span_live_outs[si].push((id, ty));
            }
        }
    }

    // Build `orig_to_final_merge` in exact program order across both Phase 1 spans and Phase 2
    // dynamic calls so successor OpPhi predecessor labels stay valid.
    let mut merge_labels: Vec<u32> = Vec::with_capacity(spans.len());
    let mut fast_labels: Vec<u32> = Vec::with_capacity(spans.len());
    let mut cold_labels: Vec<u32> = Vec::with_capacity(spans.len());
    for _ in &spans {
        fast_labels.push(nb);
        cold_labels.push(nb + 1);
        merge_labels.push(nb + 2);
        nb += 3;
    }
    let mut dyn_fast_labels: Vec<u32> = Vec::with_capacity(dyn_calls.len());
    let mut dyn_cold_labels: Vec<u32> = Vec::with_capacity(dyn_calls.len());
    let mut dyn_merge_labels: Vec<u32> = Vec::with_capacity(dyn_calls.len());
    for _ in &dyn_calls {
        dyn_fast_labels.push(nb);
        dyn_cold_labels.push(nb + 1);
        dyn_merge_labels.push(nb + 2);
        nb += 3;
    }
    let mut orig_to_final_merge: HashMap<u32, u32> = HashMap::new();
    {
        let mut p = m.first_fn;
        while p < words.len() {
            if let Some(&si) = span_by_start.get(&p) {
                orig_to_final_merge.insert(spans[si].orig_label, merge_labels[si]);
                p = spans[si].end_at;
                continue;
            }
            if let Some(&di) = dyn_call_by_at.get(&p) {
                orig_to_final_merge.insert(dyn_calls[di].orig_label, dyn_merge_labels[di]);
            }
            p += (words[p] >> 16) as usize;
        }
    }

    // Emit body into a temporary buffer first so all `extra_consts` are finalized before emitting
    // the types/constants header section.
    let mut body_out = Vec::with_capacity(words.len());
    i = m.first_fn;
    while i < words.len() {
        if let Some(&si) = span_by_start.get(&i) {
            let sp = &spans[si];
            let l_fast = fast_labels[si];
            let l_cold = cold_labels[si];
            let l_merge = merge_labels[si];

            // Cast base pair to u32 once before branch.
            let base_lo_ty = m.word(sp.base.0, 1);
            let base_hi_ty = m.word(sp.base.1, 1);
            let base_lo_u = emit_as_u32(&mut body_out, &mut nb, ctx.t_u32, base_lo_ty, sp.base.0);
            let base_hi_u = emit_as_u32(&mut body_out, &mut nb, ctx.t_u32, base_hi_ty, sp.base.1);

            let min_lo_c = ctx.const_u32(&mut nb, sp.min_off as u32);
            let min_hi_c = ctx.const_u32(&mut nb, (sp.min_off >> 32) as u32);
            let (amin_lo, amin_hi) = emit_add_u64(
                &mut body_out, &mut nb, &ctx, base_lo_u, base_hi_u, min_lo_c, min_hi_c,
            );

            let (cond, delta_ids) = if let Some(w) = win {
                let last_off = sp.max_end - 1;
                let last_lo_c = ctx.const_u32(&mut nb, last_off as u32);
                let last_hi_c = ctx.const_u32(&mut nb, (last_off >> 32) as u32);
                let (_alast_lo, alast_hi, ov) = emit_add_u64_carry(
                    &mut body_out, &mut nb, &ctx, base_lo_u, base_hi_u, last_lo_c, last_hi_c,
                );
                let c_hi0 = ctx.const_u32(&mut nb, w.hi0);
                let c_nhi = ctx.const_u32(&mut nb, w.nhi);
                let dmin = nb;
                let in_min = nb + 1;
                let dlast = nb + 2;
                let in_last = nb + 3;
                let no_wrap = nb + 4;
                let in_both = nb + 5;
                let ok = nb + 6;
                nb += 7;
                body_out.extend_from_slice(&[
                    hdr(5, OP_I_SUB), ctx.t_u32, dmin, amin_hi, c_hi0,
                    hdr(5, OP_U_LESS_THAN), ctx.t_bool, in_min, dmin, c_nhi,
                    hdr(5, OP_I_SUB), ctx.t_u32, dlast, alast_hi, c_hi0,
                    hdr(5, OP_U_LESS_THAN), ctx.t_bool, in_last, dlast, c_nhi,
                    hdr(4, OP_LOGICAL_NOT), ctx.t_bool, no_wrap, ov,
                    hdr(5, OP_LOGICAL_AND), ctx.t_bool, in_both, in_min, in_last,
                    hdr(5, OP_LOGICAL_AND), ctx.t_bool, ok, no_wrap, in_both,
                ]);
                (ok, None)
            } else {
                let cv = sp.cache_vars.unwrap();
                let mut k = [0u32; 6];
                for (ki, slot) in k.iter_mut().enumerate() {
                    *slot = nb;
                    nb += 1;
                    body_out.extend_from_slice(&[hdr(4, OP_LOAD), ctx.t_u32, *slot, cv[ki]]);
                }
                let max_lo_c = ctx.const_u32(&mut nb, sp.max_end as u32);
                let max_hi_c = ctx.const_u32(&mut nb, (sp.max_end >> 32) as u32);
                let (amax_lo, amax_hi, ov) = emit_add_u64_carry(
                    &mut body_out, &mut nb, &ctx, base_lo_u, base_hi_u, max_lo_c, max_hi_c,
                );
                let no_wrap = nb;
                nb += 1;
                body_out.extend_from_slice(&[hdr(4, OP_LOGICAL_NOT), ctx.t_bool, no_wrap, ov]);
                let ge = emit_u64_ge(&mut body_out, &mut nb, &ctx, amin_lo, amin_hi, k[0], k[1]);
                let le = emit_u64_le(&mut body_out, &mut nb, &ctx, amax_lo, amax_hi, k[2], k[3]);
                let b0 = nb;
                let ok = nb + 1;
                nb += 2;
                body_out.extend_from_slice(&[
                    hdr(5, OP_LOGICAL_AND), ctx.t_bool, b0, ge, le,
                    hdr(5, OP_LOGICAL_AND), ctx.t_bool, ok, no_wrap, b0,
                ]);
                (ok, Some((k[4], k[5])))
            };

            body_out.extend_from_slice(&[
                hdr(3, OP_SELECTION_MERGE), l_merge, 0,
                hdr(4, OP_BRANCH_CONDITIONAL), cond, l_fast, l_cold,
            ]);

            // Allocate fresh IDs for fast and cold copies of every definition in the span.
            let mut fast_map: HashMap<u32, u32> = HashMap::new();
            let mut cold_map: HashMap<u32, u32> = HashMap::new();
            for &(orig_id, _) in &span_defs[si] {
                fast_map.insert(orig_id, nb);
                nb += 1;
                cold_map.insert(orig_id, nb);
                nb += 1;
            }

            // Fast block.
            body_out.extend_from_slice(&[hdr(2, OP_LABEL), l_fast]);
            let mut p = sp.start_at;
            while p < sp.end_at {
                let ins = m.insn(p);
                let op = ins[0] & 0xffff;
                if let Some(&ci) = call_map_by_span[si].get(&p) {
                    let cs = &sp.calls[ci];
                    let helper = &helper_fns[cs.helper_idx];
                    let dst_id = fast_map[&ins[2]];
                    emit_direct_call(
                        &mut body_out,
                        &mut nb,
                        &mut ctx,
                        helper,
                        base_lo_u,
                        base_hi_u,
                        cs.off,
                        delta_ids,
                        dst_id,
                    );
                } else {
                    let new_res = result_id(op, ins).map_or(0, |r| fast_map[&r]);
                    let remapped = remap_insn(&mut ids, ins, &fast_map, new_res);
                    body_out.extend_from_slice(&remapped);
                }
                p += ins.len();
            }
            body_out.extend_from_slice(&[hdr(2, OP_BRANCH), l_merge]);

            // Cold block.
            body_out.extend_from_slice(&[hdr(2, OP_LABEL), l_cold]);
            p = sp.start_at;
            while p < sp.end_at {
                let ins = m.insn(p);
                let op = ins[0] & 0xffff;
                let new_res = result_id(op, ins).map_or(0, |r| cold_map[&r]);
                let remapped = remap_insn(&mut ids, ins, &cold_map, new_res);
                body_out.extend_from_slice(&remapped);
                p += ins.len();
            }
            if sp.uses_fresh_cache
                && let (Some(h), Some(cv)) = (&sp.wide_info_for_refresh, sp.cache_vars)
            {
                emit_refresh_cache(&mut body_out, &mut nb, &mut ctx, h, cv);
            }
            body_out.extend_from_slice(&[hdr(2, OP_BRANCH), l_merge]);

            // Merge block with OpPhis for all live-outs.
            body_out.extend_from_slice(&[hdr(2, OP_LABEL), l_merge]);
            for &(orig_id, orig_ty) in &span_live_outs[si] {
                body_out.extend_from_slice(&[
                    hdr(7, OP_PHI),
                    orig_ty,
                    orig_id,
                    fast_map[&orig_id],
                    l_fast,
                    cold_map[&orig_id],
                    l_cold,
                ]);
            }

            i = sp.end_at;
            continue;
        }
        if let Some(&di) = dyn_call_by_at.get(&i) {
            let dc = &dyn_calls[di];
            let ins = m.insn(i);
            let helper = &helper_fns[dc.helper_idx];
            let sz = helper.byte_size();
            let lo_ty = m.word(ins[4], 1);
            let hi_ty = m.word(ins[5], 1);
            let lo_u = emit_as_u32(&mut body_out, &mut nb, ctx.t_u32, lo_ty, ins[4]);
            let hi_u = emit_as_u32(&mut body_out, &mut nb, ctx.t_u32, hi_ty, ins[5]);
            let l_fast = dyn_fast_labels[di];
            let l_cold = dyn_cold_labels[di];
            let l_merge = dyn_merge_labels[di];

            if let Some(w) = win {
                // Windowed dynamic call: check no_wrap(addr, sz - 1) and both endpoints in win.
                let sz_m1 = ctx.const_u32(&mut nb, (sz - 1) as u32);
                let (_last_lo, last_hi, ov) = emit_add_u64_carry(
                    &mut body_out, &mut nb, &ctx, lo_u, hi_u, sz_m1, ctx.c_zero,
                );
                let c_hi0 = ctx.const_u32(&mut nb, w.hi0);
                let c_nhi = ctx.const_u32(&mut nb, w.nhi);
                let dmin = nb;
                let in_min = nb + 1;
                let dlast = nb + 2;
                let in_last = nb + 3;
                let no_wrap = nb + 4;
                let in_both = nb + 5;
                let cond = nb + 6;
                nb += 7;
                body_out.extend_from_slice(&[
                    hdr(5, OP_I_SUB), ctx.t_u32, dmin, hi_u, c_hi0,
                    hdr(5, OP_U_LESS_THAN), ctx.t_bool, in_min, dmin, c_nhi,
                    hdr(5, OP_I_SUB), ctx.t_u32, dlast, last_hi, c_hi0,
                    hdr(5, OP_U_LESS_THAN), ctx.t_bool, in_last, dlast, c_nhi,
                    hdr(4, OP_LOGICAL_NOT), ctx.t_bool, no_wrap, ov,
                    hdr(5, OP_LOGICAL_AND), ctx.t_bool, in_both, in_min, in_last,
                    hdr(5, OP_LOGICAL_AND), ctx.t_bool, cond, no_wrap, in_both,
                    hdr(3, OP_SELECTION_MERGE), l_merge, 0,
                    hdr(4, OP_BRANCH_CONDITIONAL), cond, l_fast, l_cold,
                ]);
                let dst_fast = nb;
                let dst_cold = nb + 1;
                nb += 2;
                body_out.extend_from_slice(&[hdr(2, OP_LABEL), l_fast]);
                emit_direct_call_at_addr(&mut body_out, &mut nb, &mut ctx, helper, lo_u, hi_u, None, dst_fast);
                body_out.extend_from_slice(&[hdr(2, OP_BRANCH), l_merge]);
                body_out.extend_from_slice(&[
                    hdr(2, OP_LABEL), l_cold,
                    ins[0], ins[1], dst_cold, ins[3], ins[4], ins[5],
                    hdr(2, OP_BRANCH), l_merge,
                    hdr(2, OP_LABEL), l_merge,
                    hdr(7, OP_PHI), ins[1], ins[2], dst_fast, l_fast, dst_cold, l_cold,
                ]);
            } else if dc.seq == 0 {
                // First call of dynamic group: load K0..K5 once, test addr, refresh on cold miss,
                // then merge into SSA snapshot registers `(b0..b5)` for all remaining calls.
                let cv = dc.cache_vars.unwrap();
                let mut k_fast = [0u32; 6];
                for (ki, slot) in k_fast.iter_mut().enumerate() {
                    *slot = nb;
                    nb += 1;
                    body_out.extend_from_slice(&[hdr(4, OP_LOAD), ctx.t_u32, *slot, cv[ki]]);
                }
                let sz_c = ctx.const_u32(&mut nb, sz as u32);
                let (valid, end_m_lo, end_m_hi) = emit_sub_u64(
                    &mut body_out, &mut nb, &ctx, k_fast[2], k_fast[3], sz_c, ctx.c_zero,
                );
                let ge = emit_u64_ge(&mut body_out, &mut nb, &ctx, lo_u, hi_u, k_fast[0], k_fast[1]);
                let le = emit_u64_le(&mut body_out, &mut nb, &ctx, lo_u, hi_u, end_m_lo, end_m_hi);
                let b0 = nb;
                let cond = nb + 1;
                let dst_fast = nb + 2;
                let dst_cold = nb + 3;
                nb += 4;
                body_out.extend_from_slice(&[
                    hdr(5, OP_LOGICAL_AND), ctx.t_bool, b0, ge, le,
                    hdr(5, OP_LOGICAL_AND), ctx.t_bool, cond, valid, b0,
                    hdr(3, OP_SELECTION_MERGE), l_merge, 0,
                    hdr(4, OP_BRANCH_CONDITIONAL), cond, l_fast, l_cold,
                    hdr(2, OP_LABEL), l_fast,
                ]);
                emit_direct_call_at_addr(
                    &mut body_out,
                    &mut nb,
                    &mut ctx,
                    helper,
                    lo_u,
                    hi_u,
                    Some((k_fast[4], k_fast[5])),
                    dst_fast,
                );
                body_out.extend_from_slice(&[
                    hdr(2, OP_BRANCH), l_merge,
                    hdr(2, OP_LABEL), l_cold,
                    ins[0], ins[1], dst_cold, ins[3], ins[4], ins[5],
                ]);
                if dc.uses_fresh_cache
                    && let Some(wi) = &dc.wide_info_for_refresh
                {
                    emit_refresh_cache(&mut body_out, &mut nb, &mut ctx, wi, cv);
                }
                let mut k_cold = [0u32; 6];
                for (ki, slot) in k_cold.iter_mut().enumerate() {
                    *slot = nb;
                    nb += 1;
                    body_out.extend_from_slice(&[hdr(4, OP_LOAD), ctx.t_u32, *slot, cv[ki]]);
                }
                body_out.extend_from_slice(&[
                    hdr(2, OP_BRANCH), l_merge,
                    hdr(2, OP_LABEL), l_merge,
                    hdr(7, OP_PHI), ins[1], ins[2], dst_fast, l_fast, dst_cold, l_cold,
                ]);
                let mut ssa_k = [0u32; 6];
                for (ki, slot) in ssa_k.iter_mut().enumerate() {
                    *slot = nb;
                    nb += 1;
                    body_out.extend_from_slice(&[
                        hdr(7, OP_PHI), ctx.t_u32, *slot, k_fast[ki], l_fast, k_cold[ki], l_cold,
                    ]);
                }
                let sizes = dyn_groups[dc.group_idx].sizes.clone();
                let mut bounds = BTreeMap::new();
                for s in sizes {
                    let sc = ctx.const_u32(&mut nb, s as u32);
                    let (v, elo, ehi) = emit_sub_u64(
                        &mut body_out, &mut nb, &ctx, ssa_k[2], ssa_k[3], sc, ctx.c_zero,
                    );
                    bounds.insert(s, (v, elo, ehi));
                }
                dyn_groups[dc.group_idx].ssa_k = ssa_k;
                dyn_groups[dc.group_idx].ssa_bounds = bounds;
            } else {
                // Subsequent call of dynamic group: pure SSA bounds check against snapshot,
                // zero Private K0..K5 reads.
                let grp = &dyn_groups[dc.group_idx];
                let ssa_k = grp.ssa_k;
                let (valid, end_m_lo, end_m_hi) = grp.ssa_bounds[&sz];
                let ge = emit_u64_ge(&mut body_out, &mut nb, &ctx, lo_u, hi_u, ssa_k[0], ssa_k[1]);
                let le = emit_u64_le(&mut body_out, &mut nb, &ctx, lo_u, hi_u, end_m_lo, end_m_hi);
                let b0 = nb;
                let cond = nb + 1;
                let dst_fast = nb + 2;
                let dst_cold = nb + 3;
                nb += 4;
                body_out.extend_from_slice(&[
                    hdr(5, OP_LOGICAL_AND), ctx.t_bool, b0, ge, le,
                    hdr(5, OP_LOGICAL_AND), ctx.t_bool, cond, valid, b0,
                    hdr(3, OP_SELECTION_MERGE), l_merge, 0,
                    hdr(4, OP_BRANCH_CONDITIONAL), cond, l_fast, l_cold,
                    hdr(2, OP_LABEL), l_fast,
                ]);
                emit_direct_call_at_addr(
                    &mut body_out,
                    &mut nb,
                    &mut ctx,
                    helper,
                    lo_u,
                    hi_u,
                    Some((ssa_k[4], ssa_k[5])),
                    dst_fast,
                );
                body_out.extend_from_slice(&[
                    hdr(2, OP_BRANCH), l_merge,
                    hdr(2, OP_LABEL), l_cold,
                    ins[0], ins[1], dst_cold, ins[3], ins[4], ins[5],
                    hdr(2, OP_BRANCH), l_merge,
                    hdr(2, OP_LABEL), l_merge,
                    hdr(7, OP_PHI), ins[1], ins[2], dst_fast, l_fast, dst_cold, l_cold,
                ]);
            }
            i += ins.len();
            continue;
        }
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        if op == OP_PHI && ins.len() >= 5 {
            let mut copy = ins.to_vec();
            let mut idx = 4usize;
            while idx < copy.len() {
                if let Some(&mapped_lbl) = orig_to_final_merge.get(&copy[idx]) {
                    copy[idx] = mapped_lbl;
                }
                idx += 2;
            }
            body_out.extend_from_slice(&copy);
        } else {
            body_out.extend_from_slice(ins);
        }
        i += ins.len();
    }

    // Assemble final module header + types/constants/globals + body.
    let mut out = Vec::with_capacity(words.len() + body_out.len() / 2 + 64);
    out.extend_from_slice(&words[..5]);
    i = 5;
    while i < m.first_fn {
        let ins = m.insn(i);
        let op = ins[0] & 0xffff;
        if op == OP_ENTRY_POINT && words[1] >= SPIRV_VERSION_1_4 && let Some(cv) = fresh_cache_vars {
            out.push(hdr(ins.len() + 6, OP_ENTRY_POINT));
            out.extend_from_slice(&ins[1..]);
            out.extend_from_slice(&cv);
        } else {
            out.extend_from_slice(ins);
        }
        i += ins.len();
    }
    if mk_bool != 0 {
        out.extend_from_slice(&[hdr(2, OP_TYPE_BOOL), mk_bool]);
    }
    if mk_v2 != 0 {
        out.extend_from_slice(&[hdr(4, OP_TYPE_VECTOR), mk_v2, ctx.t_u32, 2]);
    }
    if mk_u64 != 0 {
        out.extend_from_slice(&[hdr(4, OP_TYPE_INT), mk_u64, 64, 0]);
    }
    out.extend_from_slice(&[
        hdr(4, OP_CONSTANT), ctx.t_u32, c_zero, 0,
        hdr(4, OP_CONSTANT), ctx.t_u32, c_one, 1,
        hdr(4, OP_CONSTANT), ctx.t_u32, c_eight, 8,
        hdr(4, OP_CONSTANT), ctx.t_u32, c_ones, 0xffff_ffff,
    ]);
    for (&val, &cid) in &ctx.extra_consts {
        out.extend_from_slice(&[hdr(4, OP_CONSTANT), ctx.t_u32, cid, val]);
    }
    if let Some(cv) = fresh_cache_vars {
        for (idx, &kv) in cv.iter().enumerate() {
            let init = if idx < 2 { c_ones } else { c_zero };
            out.extend_from_slice(&[hdr(5, OP_VARIABLE), fresh_cache_ptr_ty, kv, SC_PRIVATE, init]);
        }
    }
    out.extend_from_slice(&body_out);
    out[3] = nb;
    Some((out, spans.len() + dyn_groups.len(), total_hoisted_calls))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_str(s: &str) -> Vec<u32> {
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        while b.len() % 4 != 0 {
            b.push(0);
        }
        b.chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect()
    }

    /// Builds a minimal vertex module with a wide 16-byte `gmem_map` helper `H(i32, i32) -> i32`,
    /// a read-only `Uniform` base buffer, and two calls at constant offsets `off0` and `off1`.
    fn build_wide_pair_module(ver: u32, off0: u32, off1: u32, add_barrier: bool) -> Vec<u32> {
        // IDs 1..119 fixed.
        let mut w = vec![SPV_MAGIC, ver, 0, 120, 0];
        let ext = mk_str("SPV_KHR_physical_storage_buffer");
        w.extend_from_slice(&[
            hdr(2, OP_CAPABILITY), 1,      // Shader
            hdr(2, OP_CAPABILITY), 5347,   // PhysicalStorageBufferAddresses
            hdr(2, OP_CAPABILITY), 11,     // Int64
        ]);
        w.push(hdr(1 + ext.len(), OP_EXTENSION));
        w.extend_from_slice(&ext);
        w.extend_from_slice(&[
            hdr(3, OP_MEMORY_MODEL), 5348, 1, // PhysicalStorageBuffer64 GLSL450
        ]);
        let name = mk_str("main");
        let mut ep = vec![hdr(3 + name.len(), OP_ENTRY_POINT), MODEL_VERTEX, 40];
        ep.extend_from_slice(&name);
        if ver >= SPIRV_VERSION_1_4 {
            ep[0] = hdr(3 + name.len() + 2, OP_ENTRY_POINT);
            ep.extend_from_slice(&[20, 21]);
        }
        w.extend_from_slice(&ep);
        w.extend_from_slice(&[
            hdr(4, OP_DECORATE), 10, DEC_ARRAY_STRIDE, 4,
            hdr(3, OP_DECORATE), 11, DEC_BUFFER_BLOCK,
            hdr(5, OP_MEMBER_DECORATE), 11, 0, DEC_OFFSET, 0,
            hdr(4, OP_DECORATE), 13, DEC_DESCRIPTOR_SET, 0,
            hdr(4, OP_DECORATE), 13, DEC_BINDING, 0,
            hdr(4, OP_DECORATE), 14, DEC_DESCRIPTOR_SET, 0,
            hdr(4, OP_DECORATE), 14, DEC_BINDING, 1,
            // Types & constants
            hdr(2, OP_TYPE_VOID), 1,
            hdr(2, OP_TYPE_BOOL), 2,
            hdr(4, OP_TYPE_INT), 3, 32, 0, // u32
            hdr(4, OP_TYPE_INT), 4, 32, 1, // i32
            hdr(4, OP_TYPE_INT), 5, 64, 0, // u64
            hdr(4, OP_TYPE_VECTOR), 6, 3, 2, // v2uint
            hdr(4, OP_TYPE_VECTOR), 7, 3, 4, // v4uint
            hdr(3, OP_TYPE_FUNCTION), 8, 1, // void()
            hdr(5, OP_TYPE_FUNCTION), 9, 4, 4, 4, // i32(i32, i32)
            hdr(3, OP_TYPE_RUNTIME_ARRAY), 10, 3,
            hdr(3, OP_TYPE_STRUCT), 11, 10,
            hdr(4, OP_TYPE_POINTER), 12, SC_UNIFORM, 11,
            hdr(4, OP_VARIABLE), 12, 13, SC_UNIFORM, // base buf
            hdr(4, OP_VARIABLE), 12, 14, SC_UNIFORM, // table buf
            hdr(4, OP_TYPE_POINTER), 15, SC_UNIFORM, 3, // *u32 uniform
            hdr(4, OP_TYPE_POINTER), 16, SC_PRIVATE, 3, // *u32 private
            hdr(4, OP_CONSTANT), 3, 17, 0, // u32 0
            hdr(4, OP_CONSTANT), 3, 18, 3, // u32 3
            hdr(4, OP_TYPE_ARRAY), 19, 3, 18, // u32[3]
            hdr(5, OP_VARIABLE), 16, 20, SC_PRIVATE, 17, // last_idx_var
            hdr(4, OP_TYPE_POINTER), 22, SC_PRIVATE, 19,
            hdr(4, OP_VARIABLE), 22, 21, SC_PRIVATE, // priv_arr
            hdr(4, OP_TYPE_POINTER), 23, SC_PHYSICAL_STORAGE_BUFFER, 7, // *v4uint psb
            hdr(4, OP_CONSTANT), 4, 24, 0, // i32 0
            hdr(4, OP_CONSTANT), 4, 25, 1, // i32 1
            hdr(4, OP_CONSTANT), 4, 26, 2, // i32 2
            hdr(4, OP_CONSTANT), 4, 27, 8, // i32 8
            hdr(4, OP_CONSTANT), 4, 28, off0,
            hdr(4, OP_CONSTANT), 4, 29, off1,
            hdr(4, OP_CONSTANT), 4, 30, 3,
            hdr(4, OP_CONSTANT), 4, 31, 4,
            hdr(4, OP_CONSTANT), 4, 32, 5,
        ]);

        // Main (%40): loads base_lo, base_hi from var 13, calls helper %50 twice at off0 and off1.
        w.extend_from_slice(&[
            hdr(5, OP_FUNCTION), 1, 40, 0, 8,
            hdr(2, OP_LABEL), 41,
            hdr(6, OP_ACCESS_CHAIN), 15, 42, 13, 24, 24,
            hdr(4, OP_LOAD), 3, 43, 42, // base_lo
            hdr(6, OP_ACCESS_CHAIN), 15, 44, 13, 24, 25,
            hdr(4, OP_LOAD), 3, 45, 44, // base_hi
            hdr(4, OP_BITCAST), 4, 46, 43,
            hdr(5, OP_IADD), 4, 47, 46, 28, // lo0
            hdr(4, OP_BITCAST), 3, 48, 47,
            hdr(5, OP_U_LESS_THAN), 2, 49, 48, 43,
            hdr(6, OP_SELECT), 4, 60, 49, 25, 24,
            hdr(4, OP_BITCAST), 4, 61, 45,
            hdr(5, OP_IADD), 4, 62, 61, 60, // hi0
            hdr(6, OP_FUNCTION_CALL), 4, 63, 50, 47, 62, // call 0
        ]);
        if add_barrier {
            w.extend_from_slice(&[hdr(4, OP_CONTROL_BARRIER), 25, 25, 24]);
        }
        w.extend_from_slice(&[
            hdr(4, OP_BITCAST), 4, 64, 43,
            hdr(5, OP_IADD), 4, 65, 64, 29, // lo1
            hdr(4, OP_BITCAST), 3, 66, 65,
            hdr(5, OP_U_LESS_THAN), 2, 67, 66, 43,
            hdr(6, OP_SELECT), 4, 68, 67, 25, 24,
            hdr(4, OP_BITCAST), 4, 69, 45,
            hdr(5, OP_IADD), 4, 70, 69, 68, // hi1
            hdr(6, OP_FUNCTION_CALL), 4, 71, 50, 65, 70, // call 1
            hdr(5, OP_IADD), 4, 72, 63, 71,
            hdr(1, OP_RETURN),
            hdr(1, OP_FUNCTION_END),
        ]);

        // Helper %50: minimal valid wide 16-byte helper matching contract.
        w.extend_from_slice(&[
            hdr(5, OP_FUNCTION), 4, 50, 0, 9,
            hdr(3, OP_FUNCTION_PARAMETER), 4, 80,
            hdr(3, OP_FUNCTION_PARAMETER), 4, 81,
            hdr(2, OP_LABEL), 82,
            hdr(4, OP_LOAD), 3, 83, 20,
            hdr(4, OP_BITCAST), 4, 84, 83,
            hdr(5, OP_I_MUL), 4, 85, 84, 27,
            hdr(5, OP_IADD), 4, 86, 85, 24,
            hdr(6, OP_ACCESS_CHAIN), 15, 87, 14, 24, 86,
            hdr(4, OP_LOAD), 3, 88, 87,
            hdr(5, OP_IADD), 4, 89, 85, 25,
            hdr(6, OP_ACCESS_CHAIN), 15, 90, 14, 24, 89,
            hdr(4, OP_LOAD), 3, 91, 90,
            hdr(5, OP_IADD), 4, 92, 85, 26,
            hdr(6, OP_ACCESS_CHAIN), 15, 93, 14, 24, 92,
            hdr(4, OP_LOAD), 3, 94, 93,
            hdr(5, OP_IADD), 4, 95, 85, 30,
            hdr(6, OP_ACCESS_CHAIN), 15, 96, 14, 24, 95,
            hdr(4, OP_LOAD), 3, 97, 96,
            hdr(5, OP_IADD), 4, 98, 85, 31,
            hdr(6, OP_ACCESS_CHAIN), 15, 99, 14, 24, 98,
            hdr(4, OP_LOAD), 3, 100, 99,
            hdr(5, OP_IADD), 4, 101, 85, 32,
            hdr(6, OP_ACCESS_CHAIN), 15, 102, 14, 24, 101,
            hdr(4, OP_LOAD), 3, 103, 102,
            hdr(3, OP_STORE), 20, 88,
            hdr(2, OP_BRANCH), 118,
            hdr(2, OP_LABEL), 118,
            hdr(4, OP_BITCAST), 3, 104, 80,
            hdr(4, OP_BITCAST), 3, 105, 81,
            hdr(5, OP_COMPOSITE_CONSTRUCT), 6, 106, 104, 105,
            hdr(4, OP_BITCAST), 5, 107, 106,
            hdr(4, OP_CONVERT_U_TO_PTR), 23, 108, 107,
            hdr(6, OP_LOAD), 7, 109, 108, 2, 4, // Aligned 4
            hdr(5, OP_COMPOSITE_EXTRACT), 3, 110, 109, 1,
            hdr(5, OP_ACCESS_CHAIN), 16, 111, 21, 24,
            hdr(3, OP_STORE), 111, 110,
            hdr(5, OP_COMPOSITE_EXTRACT), 3, 112, 109, 2,
            hdr(5, OP_ACCESS_CHAIN), 16, 113, 21, 25,
            hdr(3, OP_STORE), 113, 112,
            hdr(5, OP_COMPOSITE_EXTRACT), 3, 114, 109, 3,
            hdr(5, OP_ACCESS_CHAIN), 16, 115, 21, 26,
            hdr(3, OP_STORE), 115, 114,
            hdr(5, OP_COMPOSITE_EXTRACT), 3, 116, 109, 0,
            hdr(4, OP_BITCAST), 4, 117, 116,
            hdr(2, OP_RETURN_VALUE), 117,
            hdr(1, OP_FUNCTION_END),
        ]);
        w
    }

    #[test]
    fn cached_mode_hoists_pair_and_updates_spv14_entry_point() {
        let w = build_wide_pair_module(SPIRV_VERSION_1_4, 16, 32, false);
        let (out, groups, calls) = rawload_base_cached(&w).expect("should hoist");
        assert_eq!((groups, calls), (1, 2));
        assert!(out[3] > w[3]);
        // Verify 6 new Private vars were appended to OpEntryPoint in SPIR-V 1.4.
        let mut i = 5;
        let mut ep_len = 0usize;
        while i < out.len() {
            let ins = insn_slice(&out, i);
            if (ins[0] & 0xffff) == OP_ENTRY_POINT {
                ep_len = ins.len();
                break;
            }
            i += ins.len();
        }
        let orig_ep_len = {
            let mut j = 5;
            let mut l = 0usize;
            while j < w.len() {
                let ins = insn_slice(&w, j);
                if (ins[0] & 0xffff) == OP_ENTRY_POINT {
                    l = ins.len();
                    break;
                }
                j += ins.len();
            }
            l
        };
        assert_eq!(ep_len, orig_ep_len + 6);
    }

    #[test]
    fn windowed_mode_hoists_pair_without_private_cache_vars() {
        let w = build_wide_pair_module(SPIRV_VERSION_1_4, 16, 32, false);
        let win = RawloadWindow::from_zhi(0x10, 4, 0x20);
        let (out, groups, calls) = rawload_base_windowed(&w, win).expect("windowed hoist");
        assert_eq!((groups, calls), (1, 2));
        // Entry point list must stay unchanged in windowed mode.
        let ep_len = |buf: &[u32]| {
            let mut j = 5;
            while j < buf.len() {
                let ins = insn_slice(buf, j);
                if (ins[0] & 0xffff) == OP_ENTRY_POINT {
                    return ins.len();
                }
                j += ins.len();
            }
            0
        };
        assert_eq!(ep_len(&out), ep_len(&w));
    }

    #[test]
    fn fails_closed_on_intervening_barrier_and_invalid_window() {
        let w_bar = build_wide_pair_module(SPV_VERSION_1_3, 16, 32, true);
        assert!(rawload_base_cached(&w_bar).is_none());
        let w = build_wide_pair_module(SPV_VERSION_1_3, 16, 32, false);
        assert!(rawload_base_windowed(&w, RawloadWindow::from_zhi(0x10, 0, 0x20)).is_none());
    }

    #[test]
    fn composes_after_cache_wide_raw_loads_reusing_cache_vars() {
        let w = build_wide_pair_module(SPIRV_VERSION_1_4, 16, 32, false);
        let (cached, _) = super::super::rawload::cache_wide_raw_loads(&w).expect("wrap G");
        let (out, groups, calls) = rawload_base_cached(&cached).expect("hoist over G");
        assert_eq!((groups, calls), (1, 2));
        // Should reuse G's 6 cache vars instead of adding 6 more to OpEntryPoint.
        let ep_len = |buf: &[u32]| {
            let mut j = 5;
            while j < buf.len() {
                let ins = insn_slice(buf, j);
                if (ins[0] & 0xffff) == OP_ENTRY_POINT {
                    return ins.len();
                }
                j += ins.len();
            }
            0
        };
        assert_eq!(ep_len(&out), ep_len(&cached));
    }

    #[test]
    fn never_splits_loop_header_block() {
        // Put the hoistable pair inside a block containing OpLoopMerge.
        let w = build_wide_pair_module(SPV_VERSION_1_3, 16, 32, false);
        let call_at = {
            let mut i = 5;
            let mut pos = 0;
            while i < w.len() {
                if (w[i] & 0xffff) == OP_FUNCTION_CALL {
                    pos = i;
                    break;
                }
                i += (w[i] >> 16) as usize;
            }
            pos
        };
        let nb = w[3];
        let l_cont = nb;
        let l_merge = nb + 1;
        // Inject OpLoopMerge + OpBranch before OpReturn inside block %41, plus continue/merge blocks.
        let ret_at = {
            let mut i = call_at;
            while (w[i] & 0xffff) != OP_RETURN {
                i += (w[i] >> 16) as usize;
            }
            i
        };
        let mut out = w[..ret_at].to_vec();
        out.extend_from_slice(&[
            hdr(4, OP_LOOP_MERGE), l_merge, l_cont, 0,
            hdr(2, OP_BRANCH), l_cont,
            hdr(2, OP_LABEL), l_cont,
            hdr(2, OP_BRANCH), 41,
            hdr(2, OP_LABEL), l_merge,
        ]);
        out.extend_from_slice(&w[ret_at..]);
        out[3] = nb + 2;
        assert!(rawload_base_cached(&out).is_none());
        assert!(rawload_base_windowed(&out, RawloadWindow::from_zhi(0x10, 4, 0x20)).is_none());
    }

    #[test]
    fn rejects_metadata_referenced_call_result() {
        let mut w = build_wide_pair_module(SPV_VERSION_1_3, 16, 32, false);
        let ep_end = {
            let mut i = 5;
            while (w[i] & 0xffff) != OP_DECORATE {
                i += (w[i] >> 16) as usize;
            }
            i
        };
        let nm = mk_str("call0");
        let mut ins = vec![hdr(2 + nm.len(), OP_NAME), 63];
        ins.extend_from_slice(&nm);
        w.splice(ep_end..ep_end, ins);
        // Call result %63 is named in metadata, so neither Phase 1 nor Phase 2 should rewrite it.
        assert!(rawload_base_cached(&w).is_none());
    }
}
