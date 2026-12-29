// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Subgroup reduction for Maxwell-translated float atomic add CAS loops in compute shaders.
//!
//! When a GPU lacks native `shaderBufferFloat32AtomicAdd`, translated `EmitAtomicAddF32` emits a
//! compare-and-swap loop around `OpAtomicLoad` / `OpAtomicCompareExchange` (or the raw global
//! memory helpers `L(lo, hi)` / `C(lo, hi, cmp, new)`). When all active lanes in a subgroup target
//! the same address, reducing the float addend with `OpGroupNonUniformFAdd` and having only the
//! `OpGroupNonUniformElect` lane execute the CAS loop replaces up to subgroup-size contended atomics
//! with a single one. If any lane's address leaves differ, all active lanes fall back to the
//! original CAS loop with their own addend.

use crate::fast_hash::{FastMap as HashMap, FastSet as HashSet};
use crate::operands::Ids;
use crate::spv::*;
use crate::words::switch_words;
use std::collections::VecDeque;

const MAX_ADDR_LEAVES: usize = 6;
const MAX_WALK_DEPTH: usize = 32;
const MAX_WALK_STEPS: usize = 64;
const MAX_REWRITES_PER_MODULE: usize = 16;

const SCOPE_SUBGROUP: u32 = 3;
const GROUP_OP_REDUCE: u32 = 0;

const OP_BITFIELD_S_EXTRACT: u32 = 202;
const OP_BITFIELD_U_EXTRACT: u32 = 203;
const OP_BITFIELD_INSERT: u32 = 204;
const OP_U_CONVERT: u32 = 113;
const OP_S_CONVERT: u32 = 114;

/// Rewrites safe Maxwell-translated float atomic add CAS loops in a `GLCompute` SPIR-V module to
/// reduce uniform-address adds across the subgroup.
///
/// Returns `None` if the module is malformed, older than SPIR-V 1.3, has no `GLCompute` entry
/// point, already uses `OpAtomicFAddEXT`, or has no safe matching CAS loop.
pub(crate) fn fadd_reduce(words: &[u32]) -> Option<Vec<u32>> {
    if !valid_module_header(words) {
        return None;
    }
    let mut cur: Option<Vec<u32>> = None;
    let mut rewritten_hdrs = HashSet::default();
    for _ in 0..MAX_REWRITES_PER_MODULE {
        let src = cur.as_deref().unwrap_or(words);
        match fadd_reduce_once(src, &mut rewritten_hdrs) {
            Some(next) => cur = Some(next),
            None => break,
        }
    }
    cur
}

fn valid_module_header(w: &[u32]) -> bool {
    w.len() >= 5 && w[0] == SPV_MAGIC && w[1] >= SPV_VERSION_1_3 && w[3] > 0 && w[3] < 0x0040_0000
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HelperKind {
    Load,
    Cas,
}

#[derive(Clone)]
struct ModuleInfo {
    bound: u32,
    cap_end: usize,
    first_fn: usize,
    has_gnu: bool,
    has_vote: bool,
    has_arith: bool,
    entry_fns: HashSet<u32>,
    bool_ty: u32,
    u32_ty: u32,
    i32_ty: u32,
    u64_ty: u32,
    i64_ty: u32,
    f32_ty: u32,
    const_true: u32,
    const_scope_3: u32,
    def_off: Vec<usize>,
    res_ty: Vec<u32>,
    global_var_sc: HashMap<u32, u32>,
    ptr_pointee: HashMap<u32, (u32, u32)>,
    vec_elem: HashMap<u32, u32>,
    helpers: HashMap<u32, HelperKind>,
}

impl ModuleInfo {
    fn parse(w: &[u32]) -> Option<Self> {
        let nw = w.len();
        let bound = w[3];
        let bound_len = bound as usize;
        let mut def_off = crate::words::table::<usize>(bound_len)?;
        let mut res_ty = crate::words::table::<u32>(bound_len)?;

        let mut cap_end = 5usize;
        let mut first_fn = 0usize;
        let mut has_gnu = false;
        let mut has_vote = false;
        let mut has_arith = false;
        let mut has_compute_entry = false;
        let mut has_atomic_fadd_ext = false;
        let mut entry_fns = HashSet::default();
        let mut bool_ty = 0u32;
        let mut u32_ty = 0u32;
        let mut i32_ty = 0u32;
        let mut u64_ty = 0u32;
        let mut i64_ty = 0u32;
        let mut f32_ty = 0u32;
        let mut const_true = 0u32;
        let mut const_scope_candidates: Vec<(u32, u32)> = Vec::new();
        let mut global_var_sc = HashMap::default();
        let mut ptr_pointee = HashMap::default();
        let mut vec_elem = HashMap::default();

        let mut i = 5usize;
        while i < nw {
            let op = w[i] & 0xffff;
            let len = (w[i] >> 16) as usize;
            if len == 0 || len > nw - i {
                return None;
            }
            let ins = &w[i..i + len];

            if op == OP_FUNCTION && first_fn == 0 {
                first_fn = i;
            }

            if first_fn == 0 {
                match op {
                    OP_CAPABILITY if len == 2 => {
                        cap_end = i + len;
                        match ins[1] {
                            CAP_GROUP_NON_UNIFORM => has_gnu = true,
                            CAP_GROUP_NON_UNIFORM_VOTE => has_vote = true,
                            CAP_GROUP_NON_UNIFORM_ARITHMETIC => has_arith = true,
                            _ => {}
                        }
                    }
                    OP_ENTRY_POINT if len >= 4 => {
                        entry_fns.insert(ins[2]);
                        if ins[1] == MODEL_COMPUTE {
                            has_compute_entry = true;
                        }
                    }
                    OP_TYPE_BOOL if len == 2 => {
                        if bool_ty == 0 {
                            bool_ty = ins[1];
                        }
                        if ins[1] < bound {
                            def_off[ins[1] as usize] = i;
                        }
                    }
                    OP_TYPE_INT if len == 4 => {
                        if ins[2] == 32 && ins[3] == 0 && u32_ty == 0 {
                            u32_ty = ins[1];
                        } else if ins[2] == 32 && ins[3] == 1 && i32_ty == 0 {
                            i32_ty = ins[1];
                        } else if ins[2] == 64 && ins[3] == 0 && u64_ty == 0 {
                            u64_ty = ins[1];
                        } else if ins[2] == 64 && ins[3] == 1 && i64_ty == 0 {
                            i64_ty = ins[1];
                        }
                        if ins[1] < bound {
                            def_off[ins[1] as usize] = i;
                        }
                    }
                    OP_TYPE_FLOAT if len == 3 => {
                        if ins[2] == 32 && f32_ty == 0 {
                            f32_ty = ins[1];
                        }
                        if ins[1] < bound {
                            def_off[ins[1] as usize] = i;
                        }
                    }
                    OP_TYPE_VECTOR if len == 4 => {
                        vec_elem.insert(ins[1], ins[2]);
                        if ins[1] < bound {
                            def_off[ins[1] as usize] = i;
                        }
                    }
                    OP_TYPE_POINTER if len == 4 => {
                        ptr_pointee.insert(ins[1], (ins[2], ins[3]));
                        if ins[1] < bound {
                            def_off[ins[1] as usize] = i;
                        }
                    }
                    OP_CONSTANT_TRUE if len == 3 => {
                        if const_true == 0 && ins[1] == bool_ty {
                            const_true = ins[2];
                        }
                        record_def(ins, bound, i, &mut def_off, &mut res_ty);
                    }
                    OP_CONSTANT if len == 4 => {
                        if ins[3] == SCOPE_SUBGROUP {
                            const_scope_candidates.push((ins[1], ins[2]));
                        }
                        record_def(ins, bound, i, &mut def_off, &mut res_ty);
                    }
                    OP_VARIABLE if len >= 4 => {
                        global_var_sc.insert(ins[2], ins[3]);
                        record_def(ins, bound, i, &mut def_off, &mut res_ty);
                    }
                    OP_CONSTANT_FALSE
                    | OP_CONSTANT_COMPOSITE
                    | OP_CONSTANT_NULL
                    | OP_SPEC_CONSTANT
                    | OP_SPEC_CONSTANT_TRUE
                    | OP_SPEC_CONSTANT_FALSE
                    | OP_SPEC_CONSTANT_COMPOSITE
                    | OP_SPEC_CONSTANT_OP
                    | OP_UNDEF
                        if len >= 3 =>
                    {
                        record_def(ins, bound, i, &mut def_off, &mut res_ty);
                    }
                    _ => {}
                }
            } else {
                if op == OP_ATOMIC_FADD_EXT {
                    has_atomic_fadd_ext = true;
                }
                if let Some((ty, id)) = result_type_and_id(ins)
                    && id != 0
                    && id < bound
                {
                    def_off[id as usize] = i;
                    res_ty[id as usize] = ty;
                }
            }

            i += len;
        }

        if first_fn == 0 || !has_compute_entry || has_atomic_fadd_ext || f32_ty == 0 {
            return None;
        }

        let const_scope_3 = const_scope_candidates
            .iter()
            .find(|(ty, _)| *ty == u32_ty && u32_ty != 0)
            .or_else(|| {
                const_scope_candidates
                    .iter()
                    .find(|(ty, _)| *ty == i32_ty && i32_ty != 0)
            })
            .map_or(0, |(_, id)| *id);

        let mut info = Self {
            bound,
            cap_end,
            first_fn,
            has_gnu,
            has_vote,
            has_arith,
            entry_fns,
            bool_ty,
            u32_ty,
            i32_ty,
            u64_ty,
            i64_ty,
            f32_ty,
            const_true,
            const_scope_3,
            def_off,
            res_ty,
            global_var_sc,
            ptr_pointee,
            vec_elem,
            helpers: HashMap::default(),
        };
        info.classify_helpers(w);
        Some(info)
    }

    fn ins<'a>(&self, w: &'a [u32], id: u32) -> Option<&'a [u32]> {
        if id == 0 || id >= self.bound {
            return None;
        }
        let off = self.def_off[id as usize];
        if off == 0 {
            return None;
        }
        let len = (w[off] >> 16) as usize;
        w.get(off..off + len)
    }

    fn ty_of(&self, id: u32) -> u32 {
        if id == 0 || id >= self.bound {
            0
        } else {
            self.res_ty[id as usize]
        }
    }

    fn is_int32_ty(&self, ty: u32) -> bool {
        ty != 0 && (ty == self.u32_ty || ty == self.i32_ty)
    }

    fn is_all_equal_valid_ty(&self, w: &[u32], ty: u32) -> bool {
        if ty == 0 {
            return false;
        }
        let scalar_ty = self.vec_elem.get(&ty).copied().unwrap_or(ty);
        let Some(tins) = self.ins(w, scalar_ty) else {
            return false;
        };
        matches!(tins[0] & 0xffff, OP_TYPE_INT | OP_TYPE_BOOL)
    }

    fn is_float_ty(&self, w: &[u32], ty: u32) -> bool {
        if ty == 0 {
            return false;
        }
        let scalar_ty = self.vec_elem.get(&ty).copied().unwrap_or(ty);
        matches!(self.ins(w, scalar_ty), Some(t) if (t[0] & 0xffff) == OP_TYPE_FLOAT)
    }

    /// Strips `OpBitcast` (and `OpCopyObject`) wrappers between 32-bit integer values only.
    fn strip_int_casts(&self, w: &[u32], mut id: u32) -> u32 {
        for _ in 0..16 {
            let Some(ins) = self.ins(w, id) else {
                break;
            };
            let op = ins[0] & 0xffff;
            if matches!(op, OP_BITCAST | OP_COPY_OBJECT)
                && ins.len() == 4
                && self.is_int32_ty(ins[1])
                && self.is_int32_ty(self.ty_of(ins[3]))
            {
                id = ins[3];
            } else {
                break;
            }
        }
        id
    }

    /// Verifies that a helper's target address depends solely on `(p0, p1)`, constants, and
    /// `StorageBuffer` / `PhysicalStorageBuffer` global variables (no `Input`, no `OpLoad`,
    /// no other mutable buffers, and no `cmp`/`new` parameters).
    fn addr_depends_only_on_params(&self, w: &[u32], root: u32, p0: u32, p1: u32) -> bool {
        let mut visited = HashSet::default();
        let mut stack = vec![(root, 0usize)];
        let mut steps = 0usize;
        while let Some((id, depth)) = stack.pop() {
            steps += 1;
            if steps > MAX_WALK_STEPS || depth > MAX_WALK_DEPTH {
                return false;
            }
            if !visited.insert(id) {
                continue;
            }
            if id == p0 || id == p1 || self.is_constant_op(w, id) {
                continue;
            }
            let Some(ins) = self.ins(w, id) else {
                return false;
            };
            let op = ins[0] & 0xffff;
            match op {
                OP_BITCAST | OP_COPY_OBJECT | OP_U_CONVERT | OP_S_CONVERT | OP_CONVERT_U_TO_PTR
                    if ins.len() == 4 =>
                {
                    if op == OP_BITCAST && self.is_float_ty(w, self.ty_of(ins[3])) {
                        return false;
                    }
                    stack.push((ins[3], depth + 1));
                }
                OP_ACCESS_CHAIN
                | OP_IN_BOUNDS_ACCESS_CHAIN
                | OP_PTR_ACCESS_CHAIN
                | OP_IN_BOUNDS_PTR_ACCESS_CHAIN
                    if ins.len() >= 4 =>
                {
                    if self.is_global_var(w, ins[3]) {
                        let Some(&sc) = self.global_var_sc.get(&ins[3]) else {
                            return false;
                        };
                        if !matches!(sc, SC_STORAGE_BUFFER | SC_PHYSICAL_STORAGE_BUFFER) {
                            return false;
                        }
                    } else {
                        stack.push((ins[3], depth + 1));
                    }
                    for &idx in &ins[4..] {
                        stack.push((idx, depth + 1));
                    }
                }
                OP_COMPOSITE_EXTRACT if ins.len() >= 4 => {
                    stack.push((ins[3], depth + 1));
                }
                OP_VECTOR_SHUFFLE if ins.len() >= 5 => {
                    stack.push((ins[3], depth + 1));
                    stack.push((ins[4], depth + 1));
                }
                OP_IADD
                | OP_I_SUB
                | OP_I_MUL
                | OP_U_DIV
                | OP_S_DIV
                | OP_U_MOD
                | OP_S_REM
                | OP_S_MOD
                | OP_SHIFT_RIGHT_LOGICAL
                | OP_SHIFT_RIGHT_ARITHMETIC
                | OP_SHIFT_LEFT_LOGICAL
                | OP_BITWISE_OR
                | OP_BITWISE_XOR
                | OP_BITWISE_AND
                | OP_NOT
                | OP_S_NEGATE
                | OP_SELECT
                | OP_I_EQUAL
                | OP_I_NOT_EQUAL
                | OP_COMPOSITE_CONSTRUCT
                | OP_BITFIELD_S_EXTRACT
                | OP_BITFIELD_U_EXTRACT
                | OP_BITFIELD_INSERT
                | 172..=183 => {
                    for &arg in &ins[3..] {
                        stack.push((arg, depth + 1));
                    }
                }
                _ => return false,
            }
        }
        true
    }

    /// Strips `OpBitcast` (and `OpCopyObject`) wrappers.
    fn strip_casts(&self, w: &[u32], mut id: u32) -> u32 {
        for _ in 0..16 {
            let Some(ins) = self.ins(w, id) else {
                break;
            };
            let op = ins[0] & 0xffff;
            if matches!(op, OP_BITCAST | OP_COPY_OBJECT) && ins.len() == 4 {
                id = ins[3];
            } else {
                break;
            }
        }
        id
    }

    fn same_expr(&self, w: &[u32], a: u32, b: u32, depth: usize) -> bool {
        if depth > 16 {
            return false;
        }
        let a = self.strip_casts(w, a);
        let b = self.strip_casts(w, b);
        if a == b {
            return true;
        }
        let (Some(ia), Some(ib)) = (self.ins(w, a), self.ins(w, b)) else {
            return false;
        };
        let oa = ia[0] & 0xffff;
        let ob = ib[0] & 0xffff;
        if oa != ob || ia.len() != ib.len() {
            return false;
        }
        if matches!(
            oa,
            OP_ACCESS_CHAIN
                | OP_IN_BOUNDS_ACCESS_CHAIN
                | OP_PTR_ACCESS_CHAIN
                | OP_IN_BOUNDS_PTR_ACCESS_CHAIN
        ) && ia.len() >= 4
        {
            return ia[3..]
                .iter()
                .zip(&ib[3..])
                .all(|(&xa, &xb)| self.same_expr(w, xa, xb, depth + 1));
        }
        false
    }

    fn is_constant_op(&self, w: &[u32], id: u32) -> bool {
        let Some(ins) = self.ins(w, id) else {
            return false;
        };
        matches!(
            ins[0] & 0xffff,
            OP_CONSTANT
                | OP_CONSTANT_NULL
                | OP_CONSTANT_TRUE
                | OP_CONSTANT_FALSE
                | OP_SPEC_CONSTANT
                | OP_SPEC_CONSTANT_TRUE
                | OP_SPEC_CONSTANT_FALSE
        )
    }

    fn is_global_var(&self, w: &[u32], id: u32) -> bool {
        if let Some(&sc) = self.global_var_sc.get(&id) {
            return sc != SC_FUNCTION;
        }
        let Some(ins) = self.ins(w, id) else {
            return false;
        };
        (ins[0] & 0xffff) == OP_VARIABLE && ins.len() >= 4 && ins[3] != SC_FUNCTION
    }

    fn classify_helpers(&mut self, w: &[u32]) {
        let nw = w.len();
        let mut i = self.first_fn;
        while i < nw {
            let op = w[i] & 0xffff;
            let len = (w[i] >> 16) as usize;
            if len == 0 || len > nw - i {
                break;
            }
            if op != OP_FUNCTION || len < 5 {
                i += len;
                continue;
            }
            let ret_ty = w[i + 1];
            let fid = w[i + 2];
            let mut params = Vec::new();
            let mut load_info: Option<(u32, u32)> = None;
            let mut load_count = 0usize;
            let mut cas_info: Option<(u32, u32, u32, u32)> = None;
            let mut cas_count = 0usize;
            let mut ret_val: Option<u32> = None;
            let mut ret_count = 0usize;
            let mut impure = false;
            let mut j = i + len;
            while j < nw {
                let bop = w[j] & 0xffff;
                let blen = (w[j] >> 16) as usize;
                if blen == 0 || blen > nw - j {
                    impure = true;
                    break;
                }
                let bins = &w[j..j + blen];
                if bop == OP_FUNCTION_END {
                    j += blen;
                    break;
                }
                match bop {
                    OP_FUNCTION_PARAMETER if blen == 3 => {
                        params.push((bins[1], bins[2]));
                    }
                    OP_ATOMIC_LOAD if blen == 6 => {
                        load_count += 1;
                        load_info = Some((bins[2], bins[3]));
                    }
                    OP_LOAD if blen >= 4 => {
                        if let Some(&(sc, _)) = self.ptr_pointee.get(&self.ty_of(bins[3]))
                            && matches!(sc, SC_STORAGE_BUFFER | SC_PHYSICAL_STORAGE_BUFFER)
                        {
                            load_count += 1;
                            load_info = Some((bins[2], bins[3]));
                        } else {
                            impure = true;
                        }
                    }
                    OP_ATOMIC_COMPARE_EXCHANGE | OP_ATOMIC_COMPARE_EXCHANGE_WEAK if blen == 9 => {
                        cas_count += 1;
                        cas_info = Some((bins[2], bins[3], bins[7], bins[8]));
                    }
                    OP_RETURN_VALUE if blen == 2 => {
                        ret_count += 1;
                        ret_val = Some(bins[1]);
                    }
                    OP_STORE
                    | OP_COPY_MEMORY
                    | OP_COPY_MEMORY_SIZED
                    | OP_IMAGE_WRITE
                    | OP_ATOMIC_STORE
                    | OP_ATOMIC_EXCHANGE
                    | OP_ATOMIC_I_INCREMENT
                    | OP_ATOMIC_I_DECREMENT
                    | OP_ATOMIC_I_ADD
                    | OP_ATOMIC_I_SUB
                    | OP_ATOMIC_S_MIN
                    | OP_ATOMIC_U_MIN
                    | OP_ATOMIC_S_MAX
                    | OP_ATOMIC_U_MAX
                    | OP_ATOMIC_AND
                    | OP_ATOMIC_OR
                    | OP_ATOMIC_XOR
                    | OP_ATOMIC_FMIN_EXT
                    | OP_ATOMIC_FMAX_EXT
                    | OP_ATOMIC_FADD_EXT
                    | OP_FUNCTION_CALL
                    | OP_VARIABLE
                    | OP_RETURN
                    | OP_KILL
                    | OP_TERMINATE_INVOCATION
                    | OP_DEMOTE_TO_HELPER_INVOCATION
                    | 224
                    | 225
                    | 333..=366 => {
                        impure = true;
                    }
                    _ => {}
                }
                j += blen;
            }
            if !impure
                && !self.entry_fns.contains(&fid)
                && self.is_int32_ty(ret_ty)
                && ret_count == 1
                && let Some(rv) = ret_val
            {
                let all_int32 = params.iter().all(|(ty, _)| self.is_int32_ty(*ty));
                let rv_base = self.strip_int_casts(w, rv);
                if all_int32
                    && params.len() == 2
                    && load_count == 1
                    && cas_count == 0
                    && let Some((load_res, load_ptr)) = load_info
                    && rv_base == load_res
                    && self.addr_depends_only_on_params(w, load_ptr, params[0].1, params[1].1)
                {
                    self.helpers.insert(fid, HelperKind::Load);
                } else if all_int32
                    && params.len() == 4
                    && cas_count == 1
                    && load_count == 0
                    && let Some((cas_res, cas_ptr, cas_new, cas_cmp)) = cas_info
                    && rv_base == cas_res
                    && self.strip_int_casts(w, cas_cmp) == params[2].1
                    && self.strip_int_casts(w, cas_new) == params[3].1
                    && self.addr_depends_only_on_params(w, cas_ptr, params[0].1, params[1].1)
                {
                    self.helpers.insert(fid, HelperKind::Cas);
                }
            }
            i = j;
        }
    }
}

fn record_def(ins: &[u32], bound: u32, off: usize, def_off: &mut [usize], res_ty: &mut [u32]) {
    let id = ins[2];
    if id != 0 && id < bound {
        def_off[id as usize] = off;
        res_ty[id as usize] = ins[1];
    }
}

/// Returns `(result_type, result_id)` for function-body instructions that produce an SSA value.
fn result_type_and_id(ins: &[u32]) -> Option<(u32, u32)> {
    let op = ins[0] & 0xffff;
    if ins.len() < 3 {
        return None;
    }
    match op {
        OP_UNDEF
        | OP_EXT_INST
        | OP_FUNCTION_PARAMETER
        | OP_FUNCTION_CALL
        | OP_VARIABLE
        | OP_IMAGE_TEXEL_POINTER
        | OP_LOAD
        | OP_ACCESS_CHAIN
        | OP_IN_BOUNDS_ACCESS_CHAIN
        | OP_PTR_ACCESS_CHAIN
        | OP_IN_BOUNDS_PTR_ACCESS_CHAIN
        | OP_VECTOR_SHUFFLE
        | OP_COMPOSITE_CONSTRUCT
        | OP_COMPOSITE_EXTRACT
        | OP_COPY_OBJECT
        | 77
        | 78
        | 82
        | 84
        | 108
        | OP_SAMPLED_IMAGE
        | OP_IMAGE_SAMPLE_IMPLICIT_LOD
        | OP_IMAGE_SAMPLE_EXPLICIT_LOD
        | OP_IMAGE_SAMPLE_DREF_IMPLICIT_LOD
        | OP_IMAGE_SAMPLE_PROJ_IMPLICIT_LOD
        | OP_IMAGE_SAMPLE_PROJ_EXPLICIT_LOD
        | OP_IMAGE_SAMPLE_PROJ_DREF_IMPLICIT_LOD
        | OP_IMAGE_FETCH
        | OP_IMAGE_GATHER
        | OP_IMAGE_READ
        | OP_IMAGE
        | OP_IMAGE_QUERY_SIZE_LOD
        | OP_IMAGE_QUERY_SIZE
        | OP_IMAGE_QUERY_LOD
        | OP_IMAGE_QUERY_LEVELS
        | OP_IMAGE_QUERY_SAMPLES
        | OP_CONVERT_F_TO_U
        | OP_CONVERT_S_TO_F
        | OP_CONVERT_U_TO_F
        | OP_U_CONVERT
        | OP_S_CONVERT
        | OP_CONVERT_U_TO_PTR
        | OP_BITCAST
        | OP_S_NEGATE
        | OP_F_NEGATE
        | OP_IADD
        | OP_F_ADD
        | OP_I_SUB
        | OP_F_SUB
        | OP_I_MUL
        | OP_FMUL
        | OP_U_DIV
        | OP_S_DIV
        | OP_F_DIV
        | OP_U_MOD
        | OP_S_REM
        | OP_S_MOD
        | OP_IS_NAN
        | OP_IS_INF
        | OP_LOGICAL_OR
        | OP_LOGICAL_AND
        | OP_LOGICAL_NOT
        | OP_SELECT
        | OP_I_EQUAL
        | OP_I_NOT_EQUAL
        | OP_F_ORD_LESS_THAN
        | OP_SHIFT_RIGHT_LOGICAL
        | OP_SHIFT_RIGHT_ARITHMETIC
        | OP_SHIFT_LEFT_LOGICAL
        | OP_BITWISE_OR
        | OP_BITWISE_XOR
        | OP_BITWISE_AND
        | OP_NOT
        | OP_BITFIELD_S_EXTRACT
        | OP_BITFIELD_U_EXTRACT
        | OP_BITFIELD_INSERT
        | OP_DPDX
        | OP_DPDY
        | OP_FWIDTH
        | OP_DPDX_FINE
        | OP_DPDY_FINE
        | OP_FWIDTH_FINE
        | OP_DPDX_COARSE
        | OP_DPDY_COARSE
        | OP_FWIDTH_COARSE
        | OP_ATOMIC_LOAD
        | OP_ATOMIC_EXCHANGE
        | OP_ATOMIC_COMPARE_EXCHANGE
        | OP_ATOMIC_COMPARE_EXCHANGE_WEAK
        | OP_ATOMIC_I_INCREMENT
        | OP_ATOMIC_I_DECREMENT
        | OP_ATOMIC_I_ADD
        | OP_ATOMIC_I_SUB
        | OP_ATOMIC_S_MIN
        | OP_ATOMIC_U_MIN
        | OP_ATOMIC_S_MAX
        | OP_ATOMIC_U_MAX
        | OP_ATOMIC_AND
        | OP_ATOMIC_OR
        | OP_ATOMIC_XOR
        | OP_ATOMIC_FMIN_EXT
        | OP_ATOMIC_FMAX_EXT
        | OP_ATOMIC_FADD_EXT
        | OP_PHI
        | OP_GNU_ELECT
        | OP_GNU_ALL
        | OP_GNU_ANY
        | OP_GNU_ALL_EQUAL
        | OP_GNU_BROADCAST
        | OP_GNU_BROADCAST_FIRST
        | OP_GNU_BALLOT
        | OP_GNU_SHUFFLE
        | OP_GNU_SHUFFLE_XOR
        | OP_GNU_SHUFFLE_UP
        | OP_GNU_SHUFFLE_DOWN
        | OP_GNU_F_ADD
        | OP_GNU_QUAD_BROADCAST
        | OP_GNU_QUAD_SWAP
        | 110
        | 115..=119
        | 121..=123
        | 140..=155
        | 158..=165
        | 172..=183
        | 185..=191
        | 201..=206
        | 401..=403 => Some((ins[1], ins[2])),
        _ => None,
    }
}

/// Non-result-producing opcodes permitted inside a matched CAS loop body.
fn is_known_non_result_op(op: u32) -> bool {
    matches!(
        op,
        0 | OP_LINE
            | OP_NO_LINE
            | OP_LABEL
            | OP_LOOP_MERGE
            | OP_SELECTION_MERGE
            | OP_BRANCH
            | OP_BRANCH_CONDITIONAL
            | OP_SWITCH
    )
}

#[derive(Clone)]
struct Block {
    label: u32,
    /// Offset of `OpLabel`.
    start: usize,
    /// Offset of the terminator instruction.
    term_off: usize,
    /// Exclusive end offset of the block.
    end: usize,
    term_op: u32,
    succs: Vec<u32>,
    preds: Vec<u32>,
    loop_merge: Option<(u32, u32)>,
    sel_merge: Option<u32>,
    has_phi: bool,
}

struct Func {
    blocks: Vec<Block>,
    label_to_idx: HashMap<u32, usize>,
    merge_refs: HashMap<u32, usize>,
    cont_refs: HashMap<u32, usize>,
    def_blk: HashMap<u32, u32>,
}

fn parse_functions(w: &[u32], info: &ModuleInfo) -> Option<Vec<Func>> {
    let nw = w.len();
    let mut funcs = Vec::new();
    let mut i = info.first_fn;
    while i < nw {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > nw - i {
            return None;
        }
        if op != OP_FUNCTION || len < 5 {
            i += len;
            continue;
        }
        let mut blocks = Vec::new();
        let mut label_to_idx = HashMap::default();
        let mut merge_refs: HashMap<u32, usize> = HashMap::default();
        let mut cont_refs: HashMap<u32, usize> = HashMap::default();
        let mut def_blk: HashMap<u32, u32> = HashMap::default();

        let mut j = i + len;
        let mut cur_blk: Option<Block> = None;
        while j < nw {
            let bop = w[j] & 0xffff;
            let blen = (w[j] >> 16) as usize;
            if blen == 0 || blen > nw - j {
                return None;
            }
            let bins = &w[j..j + blen];
            if bop == OP_FUNCTION_END {
                if let Some(b) = cur_blk.take() {
                    label_to_idx.insert(b.label, blocks.len());
                    blocks.push(b);
                }
                j += blen;
                break;
            }
            if bop == OP_LABEL && blen == 2 {
                if let Some(b) = cur_blk.take() {
                    label_to_idx.insert(b.label, blocks.len());
                    blocks.push(b);
                }
                cur_blk = Some(Block {
                    label: bins[1],
                    start: j,
                    term_off: j,
                    end: j + blen,
                    term_op: 0,
                    succs: Vec::new(),
                    preds: Vec::new(),
                    loop_merge: None,
                    sel_merge: None,
                    has_phi: false,
                });
            } else if let Some(b) = cur_blk.as_mut() {
                if let Some((_, id)) = result_type_and_id(bins) {
                    def_blk.insert(id, b.label);
                }
                match bop {
                    OP_PHI => b.has_phi = true,
                    OP_LOOP_MERGE if blen >= 4 => {
                        b.loop_merge = Some((bins[1], bins[2]));
                        *merge_refs.entry(bins[1]).or_insert(0) += 1;
                        *cont_refs.entry(bins[2]).or_insert(0) += 1;
                    }
                    OP_SELECTION_MERGE if blen >= 3 => {
                        b.sel_merge = Some(bins[1]);
                        *merge_refs.entry(bins[1]).or_insert(0) += 1;
                    }
                    OP_BRANCH if blen == 2 => {
                        b.term_off = j;
                        b.term_op = bop;
                        b.end = j + blen;
                        b.succs.push(bins[1]);
                    }
                    OP_BRANCH_CONDITIONAL if blen >= 4 => {
                        b.term_off = j;
                        b.term_op = bop;
                        b.end = j + blen;
                        b.succs.push(bins[2]);
                        if bins[3] != bins[2] {
                            b.succs.push(bins[3]);
                        }
                    }
                    OP_SWITCH if blen >= 3 => {
                        b.term_off = j;
                        b.term_op = bop;
                        b.end = j + blen;
                        let sw = switch_words(w, info.first_fn, bins[1], info.u64_ty, info.i64_ty)
                            as usize;
                        b.succs.push(bins[2]);
                        let mut k = 3usize;
                        while k + sw < blen {
                            let target = bins[k + sw];
                            if !b.succs.contains(&target) {
                                b.succs.push(target);
                            }
                            k += sw + 1;
                        }
                    }
                    OP_RETURN
                    | OP_RETURN_VALUE
                    | OP_KILL
                    | OP_UNREACHABLE
                    | OP_TERMINATE_INVOCATION => {
                        b.term_off = j;
                        b.term_op = bop;
                        b.end = j + blen;
                    }
                    _ => {}
                }
            }
            j += blen;
        }

        // Populate predecessor lists.
        let mut pred_edges = Vec::new();
        for b in &blocks {
            for &succ in &b.succs {
                pred_edges.push((succ, b.label));
            }
        }
        for (succ, pred) in pred_edges {
            if let Some(&idx) = label_to_idx.get(&succ)
                && !blocks[idx].preds.contains(&pred)
            {
                blocks[idx].preds.push(pred);
            }
        }

        funcs.push(Func {
            blocks,
            label_to_idx,
            merge_refs,
            cont_refs,
            def_blk,
        });
        i = j;
    }
    Some(funcs)
}

#[derive(Clone)]
enum CasAddr {
    Ptr(u32),
    Raw(u32, u32),
}

struct Site {
    enter_blk: u32,
    hdr_blk: u32,
    hdr_start: usize,
    merge_blk: u32,
    merge_start: usize,
    merge_end: usize,
    fadd_off: usize,
    fadd_operand_idx: usize,
    v_id: u32,
    leaves: Vec<u32>,
}

fn find_site(
    w: &[u32],
    info: &ModuleInfo,
    func: &Func,
    skip_hdrs: &HashSet<u32>,
) -> Option<Site> {
    for hdr in &func.blocks {
        if skip_hdrs.contains(&hdr.label) {
            continue;
        }
        let Some((merge_blk, cont_blk)) = hdr.loop_merge else {
            continue;
        };
        let Some(&merge_idx) = func.label_to_idx.get(&merge_blk) else {
            continue;
        };
        let merge = &func.blocks[merge_idx];

        // Keep structured CFG unambiguous: neither hdr nor merge_blk may be shared with another
        // merge/continue construct, and merge_blk itself must not be a loop header or hold OpPhi.
        let expected_hdr_cont_refs = usize::from(cont_blk == hdr.label);
        if func.merge_refs.get(&merge_blk).copied().unwrap_or(0) != 1
            || func.cont_refs.get(&merge_blk).copied().unwrap_or(0) != 0
            || func.merge_refs.get(&hdr.label).copied().unwrap_or(0) != 0
            || func.cont_refs.get(&hdr.label).copied().unwrap_or(0) != expected_hdr_cont_refs
            || merge.loop_merge.is_some()
            || merge.has_phi
            || merge.term_op == 0
        {
            continue;
        }

        // Collect all blocks in the loop construct (reachable from hdr without passing merge_blk).
        let mut loop_blocks = HashSet::default();
        let mut q = VecDeque::new();
        loop_blocks.insert(hdr.label);
        q.push_back(hdr.label);
        while let Some(lbl) = q.pop_front() {
            let Some(&bidx) = func.label_to_idx.get(&lbl) else {
                continue;
            };
            for &succ in &func.blocks[bidx].succs {
                if succ != merge_blk
                    && func.label_to_idx.contains_key(&succ)
                    && loop_blocks.insert(succ)
                {
                    q.push_back(succ);
                }
            }
        }
        if !loop_blocks.contains(&cont_blk) {
            continue;
        }

        // Require exactly one entry predecessor from outside the loop and all back-edges from cont_blk.
        let mut enter_blk = 0u32;
        let mut entry_count = 0usize;
        let mut bad_backedge = false;
        for &pred in &hdr.preds {
            if loop_blocks.contains(&pred) {
                if pred != cont_blk {
                    bad_backedge = true;
                }
            } else {
                enter_blk = pred;
                entry_count += 1;
            }
        }
        if entry_count != 1 || bad_backedge || enter_blk == 0 {
            continue;
        }

        // Every predecessor of merge_blk must lie inside the loop so reduce_blk dominates after_lbl.
        if merge.preds.is_empty() || merge.preds.iter().any(|p| !loop_blocks.contains(p)) {
            continue;
        }

        // Verify no value defined inside the loop is referenced anywhere outside the loop.
        if any_loop_def_escapes(w, info, func, &loop_blocks) {
            continue;
        }

        // Find the single CAS op inside loop_blocks and ensure no other side-effecting ops exist.
        let mut cas_info: Option<(CasAddr, u32, u32, u32)> = None;
        let mut side_effect_bad = false;
        let mut exit_branches: Vec<(u32, usize)> = Vec::new();
        for &lbl in &loop_blocks {
            let Some(&bidx) = func.label_to_idx.get(&lbl) else {
                side_effect_bad = true;
                break;
            };
            let b = &func.blocks[bidx];
            let mut off = b.start;
            while off < b.end {
                let bop = w[off] & 0xffff;
                let blen = (w[off] >> 16) as usize;
                let bins = &w[off..off + blen];
                if result_type_and_id(bins).is_none() && !is_known_non_result_op(bop) {
                    side_effect_bad = true;
                    break;
                }
                match bop {
                    OP_ATOMIC_COMPARE_EXCHANGE | OP_ATOMIC_COMPARE_EXCHANGE_WEAK if blen == 9 => {
                        let ptr = bins[3];
                        let Some(&(sc, pointee)) = info.ptr_pointee.get(&info.ty_of(ptr)) else {
                            side_effect_bad = true;
                            break;
                        };
                        if !matches!(sc, SC_STORAGE_BUFFER | SC_PHYSICAL_STORAGE_BUFFER)
                            || !info.is_int32_ty(pointee)
                            || cas_info.is_some()
                        {
                            side_effect_bad = true;
                            break;
                        }
                        cas_info = Some((CasAddr::Ptr(ptr), bins[2], bins[7], bins[8]));
                    }
                    OP_FUNCTION_CALL if blen == 8 => {
                        if info.helpers.get(&bins[3]) == Some(&HelperKind::Cas)
                            && cas_info.is_none()
                        {
                            cas_info = Some((
                                CasAddr::Raw(bins[4], bins[5]),
                                bins[2],
                                bins[7],
                                bins[6],
                            ));
                        } else {
                            side_effect_bad = true;
                            break;
                        }
                    }
                    OP_STORE
                    | OP_COPY_MEMORY
                    | OP_COPY_MEMORY_SIZED
                    | OP_IMAGE_WRITE
                    | OP_ATOMIC_STORE
                    | OP_ATOMIC_EXCHANGE
                    | OP_ATOMIC_I_INCREMENT
                    | OP_ATOMIC_I_DECREMENT
                    | OP_ATOMIC_I_ADD
                    | OP_ATOMIC_I_SUB
                    | OP_ATOMIC_S_MIN
                    | OP_ATOMIC_U_MIN
                    | OP_ATOMIC_S_MAX
                    | OP_ATOMIC_U_MAX
                    | OP_ATOMIC_AND
                    | OP_ATOMIC_OR
                    | OP_ATOMIC_XOR
                    | OP_ATOMIC_FMIN_EXT
                    | OP_ATOMIC_FMAX_EXT
                    | OP_ATOMIC_FADD_EXT
                    | OP_FUNCTION_CALL
                    | OP_KILL
                    | OP_TERMINATE_INVOCATION
                    | OP_DEMOTE_TO_HELPER_INVOCATION => {
                        side_effect_bad = true;
                        break;
                    }
                    // ControlBarrier / MemoryBarrier / GroupNonUniform ops inside the loop are unsafe to skip.
                    224 | 225 | 333..=366 => {
                        side_effect_bad = true;
                        break;
                    }
                    _ => {}
                }
                off += blen;
            }
            if side_effect_bad {
                break;
            }
            if b.succs.contains(&merge_blk) {
                exit_branches.push((b.label, b.term_off));
            }
        }
        let (Some((cas_addr, exch_id, new_u, cmp_arg)), false) = (cas_info, side_effect_bad) else {
            continue;
        };
        if exit_branches.len() != 1 {
            continue;
        }

        // Match header OpPhi for the expected value: (init_id, enter_blk), (exch_id, cont_blk).
        let Some((phi_id, init_id)) = find_cas_phi(w, info, hdr, enter_blk, cont_blk, exch_id)
        else {
            continue;
        };
        if info.strip_casts(w, cmp_arg) != phi_id {
            continue;
        }

        // Verify init_id comes from OpAtomicLoad or raw load helper L(lo, hi) matching cas_addr.
        if !matches_init_load(w, info, init_id, &cas_addr, &loop_blocks, func) {
            continue;
        }

        // Trace new_u -> OpBitcast -> OpFAdd(expected_f, v) -> expected_f -> OpBitcast -> phi_id.
        let new_stripped = info.strip_casts(w, new_u);
        let Some(fadd_ins) = info.ins(w, new_stripped) else {
            continue;
        };
        if (fadd_ins[0] & 0xffff) != OP_F_ADD || fadd_ins.len() != 5 || fadd_ins[1] != info.f32_ty {
            continue;
        }
        let fadd_off = info.def_off[new_stripped as usize];
        if !matches!(func.def_blk.get(&new_stripped), Some(b) if loop_blocks.contains(b)) {
            continue;
        }
        let lhs_base = info.strip_casts(w, fadd_ins[3]);
        let rhs_base = info.strip_casts(w, fadd_ins[4]);
        let (fadd_operand_idx, v_id) = if lhs_base == phi_id && rhs_base != phi_id {
            (4, fadd_ins[4])
        } else if rhs_base == phi_id && lhs_base != phi_id {
            (3, fadd_ins[3])
        } else {
            continue;
        };
        if info.ty_of(v_id) != info.f32_ty {
            continue;
        }
        if let Some(vblk) = func.def_blk.get(&v_id)
            && loop_blocks.contains(vblk)
        {
            continue;
        }
        // Idempotency guard: skip loops already guarded by our subgroup reduction select.
        if let Some(vins) = info.ins(w, v_id)
            && (vins[0] & 0xffff) == OP_SELECT
            && vins.len() == 6
            && let Some(tins) = info.ins(w, vins[4])
            && (tins[0] & 0xffff) == OP_GNU_F_ADD
        {
            continue;
        }

        // Verify the loop exit branch condition compares exch_id and phi_id.
        let (exit_lbl, exit_term_off) = exit_branches[0];
        let exit_len = (w[exit_term_off] >> 16) as usize;
        let exit_ins = &w[exit_term_off..exit_term_off + exit_len];
        if (exit_ins[0] & 0xffff) != OP_BRANCH_CONDITIONAL || exit_len < 4 {
            continue;
        }
        let retry_target = if exit_lbl == cont_blk {
            hdr.label
        } else {
            cont_blk
        };
        let Some(cond_ins) = info.ins(w, exit_ins[1]) else {
            continue;
        };
        let cond_op = cond_ins[0] & 0xffff;
        if cond_ins.len() != 5 || !matches!(cond_op, OP_I_EQUAL | OP_I_NOT_EQUAL) {
            continue;
        }
        let ca = info.strip_casts(w, cond_ins[3]);
        let cb = info.strip_casts(w, cond_ins[4]);
        let compares_pair = (ca == exch_id && cb == phi_id) || (ca == phi_id && cb == exch_id);
        if !compares_pair {
            continue;
        }
        let branch_ok = if cond_op == OP_I_EQUAL {
            exit_ins[2] == merge_blk && exit_ins[3] == retry_target
        } else {
            exit_ins[2] == retry_target && exit_ins[3] == merge_blk
        };
        if !branch_ok {
            continue;
        }

        // Collect up to 6 non-constant address leaves dominating reduce_blk.
        let roots: Vec<u32> = match cas_addr {
            CasAddr::Ptr(ptr) => vec![ptr],
            CasAddr::Raw(lo, hi) => vec![lo, hi],
        };
        let Some(leaves) = collect_addr_leaves(w, info, func, &loop_blocks, &roots) else {
            continue;
        };

        return Some(Site {
            enter_blk,
            hdr_blk: hdr.label,
            hdr_start: hdr.start,
            merge_blk,
            merge_start: merge.start,
            merge_end: merge.end,
            fadd_off,
            fadd_operand_idx,
            v_id,
            leaves,
        });
    }
    None
}

fn any_loop_def_escapes(
    w: &[u32],
    info: &ModuleInfo,
    func: &Func,
    loop_blocks: &HashSet<u32>,
) -> bool {
    let mut ids = Ids::default();
    for b in &func.blocks {
        if loop_blocks.contains(&b.label) {
            continue;
        }
        let mut off = b.start;
        while off < b.end {
            let blen = (w[off] >> 16) as usize;
            let bins = &w[off..off + blen];
            ids.read(bins);
            let res_id = result_type_and_id(bins).map_or(0, |(_, id)| id);
            for &pos in &ids.positions {
                let op_id = bins[pos as usize];
                if op_id == res_id {
                    continue;
                }
                if let Some(def_b) = func.def_blk.get(&op_id)
                    && loop_blocks.contains(def_b)
                    && op_id < info.bound
                {
                    return true;
                }
            }
            off += blen;
        }
    }
    false
}

fn find_cas_phi(
    w: &[u32],
    info: &ModuleInfo,
    hdr: &Block,
    enter_blk: u32,
    cont_blk: u32,
    exch_id: u32,
) -> Option<(u32, u32)> {
    let mut off = hdr.start;
    while off < hdr.end {
        let bop = w[off] & 0xffff;
        let blen = (w[off] >> 16) as usize;
        if bop == OP_PHI && blen == 7 {
            let pins = &w[off..off + blen];
            if !info.is_int32_ty(pins[1]) {
                off += blen;
                continue;
            }
            let (v0, p0, v1, p1) = (pins[3], pins[4], pins[5], pins[6]);
            if p0 == enter_blk && p1 == cont_blk && info.strip_casts(w, v1) == exch_id {
                return Some((pins[2], v0));
            }
            if p1 == enter_blk && p0 == cont_blk && info.strip_casts(w, v0) == exch_id {
                return Some((pins[2], v1));
            }
        } else if bop != OP_LABEL && bop != OP_PHI {
            break;
        }
        off += blen;
    }
    None
}

fn matches_init_load(
    w: &[u32],
    info: &ModuleInfo,
    init_id: u32,
    cas_addr: &CasAddr,
    loop_blocks: &HashSet<u32>,
    func: &Func,
) -> bool {
    let base = info.strip_casts(w, init_id);
    if let Some(blk) = func.def_blk.get(&base)
        && loop_blocks.contains(blk)
    {
        return false;
    }
    let Some(ins) = info.ins(w, base) else {
        return false;
    };
    let op = ins[0] & 0xffff;
    match cas_addr {
        CasAddr::Ptr(ptr) => {
            op == OP_ATOMIC_LOAD && ins.len() == 6 && info.same_expr(w, ins[3], *ptr, 0)
        }
        CasAddr::Raw(lo, hi) => {
            op == OP_FUNCTION_CALL
                && ins.len() == 6
                && info.helpers.get(&ins[3]) == Some(&HelperKind::Load)
                && info.same_expr(w, ins[4], *lo, 0)
                && info.same_expr(w, ins[5], *hi, 0)
        }
    }
}

fn collect_addr_leaves(
    w: &[u32],
    info: &ModuleInfo,
    func: &Func,
    loop_blocks: &HashSet<u32>,
    roots: &[u32],
) -> Option<Vec<u32>> {
    let mut visited = HashSet::default();
    let mut leaves = Vec::new();
    let mut stack: Vec<(u32, usize)> = roots.iter().map(|&r| (r, 0)).collect();
    let mut steps = 0usize;

    while let Some((id, depth)) = stack.pop() {
        steps += 1;
        if steps > MAX_WALK_STEPS || depth > MAX_WALK_DEPTH {
            return None;
        }
        if !visited.insert(id) {
            continue;
        }
        if info.is_constant_op(w, id) {
            continue;
        }
        let ins = info.ins(w, id)?;
        let op = ins[0] & 0xffff;
        match op {
            OP_BITCAST | OP_COPY_OBJECT | OP_U_CONVERT | OP_S_CONVERT if ins.len() == 4 => {
                if op == OP_BITCAST && info.is_float_ty(w, info.ty_of(ins[3])) {
                    return None;
                }
                stack.push((ins[3], depth + 1));
            }
            OP_ACCESS_CHAIN
            | OP_IN_BOUNDS_ACCESS_CHAIN
            | OP_PTR_ACCESS_CHAIN
            | OP_IN_BOUNDS_PTR_ACCESS_CHAIN
                if ins.len() >= 4 =>
            {
                if !info.is_global_var(w, ins[3]) {
                    stack.push((ins[3], depth + 1));
                }
                for &idx in &ins[4..] {
                    stack.push((idx, depth + 1));
                }
            }
            OP_COMPOSITE_EXTRACT if ins.len() >= 4 => {
                stack.push((ins[3], depth + 1));
            }
            OP_VECTOR_SHUFFLE if ins.len() >= 5 => {
                stack.push((ins[3], depth + 1));
                stack.push((ins[4], depth + 1));
            }
            OP_IADD
            | OP_I_SUB
            | OP_I_MUL
            | OP_U_DIV
            | OP_S_DIV
            | OP_U_MOD
            | OP_S_REM
            | OP_S_MOD
            | OP_SHIFT_RIGHT_LOGICAL
            | OP_SHIFT_RIGHT_ARITHMETIC
            | OP_SHIFT_LEFT_LOGICAL
            | OP_BITWISE_OR
            | OP_BITWISE_XOR
            | OP_BITWISE_AND
            | OP_NOT
            | OP_S_NEGATE
            | OP_SELECT
            | OP_I_EQUAL
            | OP_I_NOT_EQUAL
            | OP_COMPOSITE_CONSTRUCT
            | OP_BITFIELD_S_EXTRACT
            | OP_BITFIELD_U_EXTRACT
            | OP_BITFIELD_INSERT => {
                for &arg in &ins[3..] {
                    stack.push((arg, depth + 1));
                }
            }
            _ => {
                let ty = info.ty_of(id);
                if !info.is_all_equal_valid_ty(w, ty) {
                    return None;
                }
                if let Some(def_b) = func.def_blk.get(&id)
                    && loop_blocks.contains(def_b)
                {
                    return None;
                }
                if !leaves.contains(&id) {
                    if leaves.len() >= MAX_ADDR_LEAVES {
                        return None;
                    }
                    leaves.push(id);
                }
            }
        }
    }
    Some(leaves)
}

fn alloc_id(next: &mut u32) -> Option<u32> {
    let id = *next;
    *next = next.checked_add(1)?;
    Some(id)
}

fn fadd_reduce_once(w: &[u32], rewritten_hdrs: &mut HashSet<u32>) -> Option<Vec<u32>> {
    let info = ModuleInfo::parse(w)?;
    let funcs = parse_functions(w, &info)?;
    let site = funcs
        .iter()
        .find_map(|f| find_site(w, &info, f, rewritten_hdrs))?;
    let out = rewrite_site(w, &info, &site)?;
    rewritten_hdrs.insert(site.hdr_blk);
    Some(out)
}

fn rewrite_site(w: &[u32], info: &ModuleInfo, site: &Site) -> Option<Vec<u32>> {
    let mut next = info.bound;

    let add_bool = info.bool_ty == 0;
    let bool_ty = if add_bool {
        alloc_id(&mut next)?
    } else {
        info.bool_ty
    };
    let add_u32 = info.u32_ty == 0 && info.i32_ty == 0;
    let scope_ty = if add_u32 {
        alloc_id(&mut next)?
    } else if info.u32_ty != 0 {
        info.u32_ty
    } else {
        info.i32_ty
    };
    let add_scope = info.const_scope_3 == 0;
    let scope_id = if add_scope {
        alloc_id(&mut next)?
    } else {
        info.const_scope_3
    };
    let add_true = site.leaves.is_empty() && info.const_true == 0;
    let const_true = if add_true {
        alloc_id(&mut next)?
    } else {
        info.const_true
    };

    let reduce_lbl = alloc_id(&mut next)?;
    let after_lbl = alloc_id(&mut next)?;

    let mut same_ids = Vec::with_capacity(site.leaves.len());
    for _ in &site.leaves {
        same_ids.push(alloc_id(&mut next)?);
    }
    let mut and_ids = Vec::with_capacity(site.leaves.len().saturating_sub(1));
    for _ in 0..site.leaves.len().saturating_sub(1) {
        and_ids.push(alloc_id(&mut next)?);
    }
    let sum_id = alloc_id(&mut next)?;
    let v_prime_id = alloc_id(&mut next)?;
    let elect_id = alloc_id(&mut next)?;
    let not_same_id = alloc_id(&mut next)?;
    let do_loop_id = alloc_id(&mut next)?;

    // Build the reduce block inserted immediately before hdr_blk.
    let mut reduce_words = Vec::new();
    reduce_words.extend_from_slice(&[(2 << 16) | OP_LABEL, reduce_lbl]);
    let same_id = if site.leaves.is_empty() {
        const_true
    } else {
        for (&leaf, &sid) in site.leaves.iter().zip(&same_ids) {
            reduce_words.extend_from_slice(&[
                (5 << 16) | OP_GNU_ALL_EQUAL,
                bool_ty,
                sid,
                scope_id,
                leaf,
            ]);
        }
        let mut acc = same_ids[0];
        for (&next_s, &aid) in same_ids[1..].iter().zip(&and_ids) {
            reduce_words.extend_from_slice(&[(5 << 16) | OP_LOGICAL_AND, bool_ty, aid, acc, next_s]);
            acc = aid;
        }
        acc
    };
    reduce_words.extend_from_slice(&[
        (6 << 16) | OP_GNU_F_ADD,
        info.f32_ty,
        sum_id,
        scope_id,
        GROUP_OP_REDUCE,
        site.v_id,
        (6 << 16) | OP_SELECT,
        info.f32_ty,
        v_prime_id,
        same_id,
        sum_id,
        site.v_id,
        (4 << 16) | OP_GNU_ELECT,
        bool_ty,
        elect_id,
        scope_id,
        (4 << 16) | OP_LOGICAL_NOT,
        bool_ty,
        not_same_id,
        same_id,
        (5 << 16) | OP_LOGICAL_OR,
        bool_ty,
        do_loop_id,
        not_same_id,
        elect_id,
        (3 << 16) | OP_SELECTION_MERGE,
        after_lbl,
        0,
        (4 << 16) | OP_BRANCH_CONDITIONAL,
        do_loop_id,
        site.hdr_blk,
        after_lbl,
    ]);

    // Build header + section prefix.
    let mut out = Vec::with_capacity(w.len() + reduce_words.len() + 32);
    out.extend_from_slice(&[w[0], w[1], w[2], next, w[4]]);
    out.extend_from_slice(&w[5..info.cap_end]);
    if !info.has_gnu {
        out.extend_from_slice(&[(2 << 16) | OP_CAPABILITY, CAP_GROUP_NON_UNIFORM]);
    }
    if !site.leaves.is_empty() && !info.has_vote {
        out.extend_from_slice(&[(2 << 16) | OP_CAPABILITY, CAP_GROUP_NON_UNIFORM_VOTE]);
    }
    if !info.has_arith {
        out.extend_from_slice(&[(2 << 16) | OP_CAPABILITY, CAP_GROUP_NON_UNIFORM_ARITHMETIC]);
    }
    out.extend_from_slice(&w[info.cap_end..info.first_fn]);
    if add_bool {
        out.extend_from_slice(&[(2 << 16) | OP_TYPE_BOOL, bool_ty]);
    }
    if add_u32 {
        out.extend_from_slice(&[(4 << 16) | OP_TYPE_INT, scope_ty, 32, 0]);
    }
    if add_scope {
        out.extend_from_slice(&[(4 << 16) | OP_CONSTANT, scope_ty, scope_id, SCOPE_SUBGROUP]);
    }
    if add_true {
        out.extend_from_slice(&[(3 << 16) | OP_CONSTANT_TRUE, bool_ty, const_true]);
    }

    // Stream function bodies with surgical updates.
    let mut i = info.first_fn;
    let mut cur_lbl = 0u32;
    let merge_body_start = site.merge_start + ((w[site.merge_start] >> 16) as usize);
    while i < w.len() {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        let ins = &w[i..i + len];

        if i == site.hdr_start {
            out.extend_from_slice(&reduce_words);
        }

        if op == OP_LABEL && len == 2 {
            cur_lbl = ins[1];
        }

        if i == site.merge_start {
            // Leave merge_blk as the empty loop exit block that branches straight into after_lbl,
            // and place merge_blk's original body (including terminator) into after_lbl.
            out.extend_from_slice(&[
                (2 << 16) | OP_LABEL,
                site.merge_blk,
                (2 << 16) | OP_BRANCH,
                after_lbl,
                (2 << 16) | OP_LABEL,
                after_lbl,
            ]);
            out.extend_from_slice(&w[merge_body_start..site.merge_end]);
            i = site.merge_end;
            continue;
        }

        if i == site.fadd_off {
            out.extend_from_slice(ins);
            let out_len = out.len();
            out[out_len - len + site.fadd_operand_idx] = v_prime_id;
            i += len;
            continue;
        }

        if cur_lbl == site.enter_blk && matches!(op, OP_BRANCH | OP_BRANCH_CONDITIONAL | OP_SWITCH)
        {
            out.extend_from_slice(ins);
            let base = out.len() - len;
            match op {
                OP_BRANCH if len == 2 && out[base + 1] == site.hdr_blk => {
                    out[base + 1] = reduce_lbl;
                }
                OP_BRANCH_CONDITIONAL if len >= 4 => {
                    if out[base + 2] == site.hdr_blk {
                        out[base + 2] = reduce_lbl;
                    }
                    if out[base + 3] == site.hdr_blk {
                        out[base + 3] = reduce_lbl;
                    }
                }
                OP_SWITCH if len >= 3 => {
                    let sw =
                        switch_words(w, info.first_fn, ins[1], info.u64_ty, info.i64_ty) as usize;
                    if out[base + 2] == site.hdr_blk {
                        out[base + 2] = reduce_lbl;
                    }
                    let mut k = 3usize;
                    while k + sw < len {
                        if out[base + k + sw] == site.hdr_blk {
                            out[base + k + sw] = reduce_lbl;
                        }
                        k += sw + 1;
                    }
                }
                _ => {}
            }
            i += len;
            continue;
        }

        if op == OP_PHI && len >= 5 && (len - 3) % 2 == 0 {
            out.extend_from_slice(ins);
            let base = out.len() - len;
            let mut k = 3usize;
            while k + 1 < len {
                if cur_lbl == site.hdr_blk && out[base + k + 1] == site.enter_blk {
                    out[base + k + 1] = reduce_lbl;
                } else if out[base + k + 1] == site.merge_blk {
                    out[base + k + 1] = after_lbl;
                }
                k += 2;
            }
            i += len;
            continue;
        }

        out.extend_from_slice(ins);
        i += len;
    }

    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(opcode: u32, args: &[u32]) -> Vec<u32> {
        let mut v = Vec::with_capacity(args.len() + 1);
        v.push((((args.len() + 1) as u32) << 16) | opcode);
        v.extend_from_slice(args);
        v
    }

    fn count_op(w: &[u32], opcode: u32) -> usize {
        let mut n = 0usize;
        let mut i = 5usize;
        while i < w.len() {
            let len = (w[i] >> 16) as usize;
            if (w[i] & 0xffff) == opcode {
                n += 1;
            }
            i += len;
        }
        n
    }

    fn cap_count(w: &[u32], cap: u32) -> usize {
        let mut n = 0usize;
        let mut i = 5usize;
        while i < w.len() {
            let len = (w[i] >> 16) as usize;
            if (w[i] & 0xffff) == OP_CAPABILITY && len == 2 && w[i + 1] == cap {
                n += 1;
            }
            i += len;
        }
        n
    }

    fn assert_section_order(w: &[u32]) {
        assert_eq!(w[0], SPV_MAGIC);
        let bound = w[3];
        let mut i = 5usize;
        let mut seen_mem_model = false;
        let mut seen_entry = false;
        let mut seen_exec_mode = false;
        let mut seen_decor = false;
        let mut seen_type = false;
        let mut seen_fn = false;
        while i < w.len() {
            let op = w[i] & 0xffff;
            let len = (w[i] >> 16) as usize;
            assert!(len > 0 && i + len <= w.len());
            let ins = &w[i..i + len];
            match op {
                OP_CAPABILITY => assert!(
                    !seen_mem_model && !seen_entry && !seen_decor && !seen_type && !seen_fn,
                    "OpCapability out of order"
                ),
                OP_MEMORY_MODEL => {
                    seen_mem_model = true;
                    assert!(!seen_entry && !seen_type && !seen_fn);
                }
                OP_ENTRY_POINT => {
                    seen_entry = true;
                    assert!(!seen_exec_mode && !seen_type && !seen_fn);
                }
                OP_EXECUTION_MODE => {
                    seen_exec_mode = true;
                    assert!(!seen_type && !seen_fn);
                }
                OP_DECORATE | OP_MEMBER_DECORATE => {
                    seen_decor = true;
                    assert!(!seen_type && !seen_fn);
                }
                OP_TYPE_VOID..=OP_TYPE_FORWARD_POINTER
                | OP_CONSTANT_TRUE..=OP_SPEC_CONSTANT_OP => {
                    seen_type = true;
                    assert!(!seen_fn, "type/constant after OpFunction");
                }
                OP_FUNCTION => seen_fn = true,
                _ => {}
            }
            if let Some((_, id)) = result_type_and_id(ins) {
                assert!(id > 0 && id < bound, "id {id} exceeds bound {bound}");
            }
            if op == OP_LABEL {
                assert!(ins[1] > 0 && ins[1] < bound);
            }
            i += len;
        }
    }

    struct SbOpts {
        model: u32,
        live_out: bool,
        with_caps: bool,
        const_addr: bool,
        single_block: bool,
    }

    impl Default for SbOpts {
        fn default() -> Self {
            Self {
                model: MODEL_COMPUTE,
                live_out: false,
                with_caps: false,
                const_addr: false,
                single_block: false,
            }
        }
    }

    fn build_sb_cas(opts: &SbOpts) -> Vec<u32> {
        let mut w = vec![SPV_MAGIC, SPV_VERSION_1_3, 0, 50, 0];
        w.extend(op(OP_CAPABILITY, &[1])); // Shader
        if opts.with_caps {
            w.extend(op(OP_CAPABILITY, &[CAP_GROUP_NON_UNIFORM]));
            w.extend(op(OP_CAPABILITY, &[CAP_GROUP_NON_UNIFORM_VOTE]));
            w.extend(op(OP_CAPABILITY, &[CAP_GROUP_NON_UNIFORM_ARITHMETIC]));
        }
        w.extend(op(OP_MEMORY_MODEL, &[0, 1])); // Logical GLSL450
        let ep = vec![opts.model, 1, 0x6e69_616d, 0, 16];
        w.extend(op(OP_ENTRY_POINT, &ep));
        if opts.model == MODEL_COMPUTE {
            w.extend(op(OP_EXECUTION_MODE, &[1, 17, 64, 1, 1])); // LocalSize
        } else if opts.model == MODEL_FRAGMENT {
            w.extend(op(OP_EXECUTION_MODE, &[1, 7])); // OriginUpperLeft
        }

        // Decorations
        w.extend(op(OP_DECORATE, &[10, DEC_ARRAY_STRIDE, 4]));
        w.extend(op(OP_MEMBER_DECORATE, &[11, 0, DEC_OFFSET, 0]));
        w.extend(op(OP_DECORATE, &[11, DEC_BLOCK]));
        w.extend(op(OP_DECORATE, &[15, DEC_DESCRIPTOR_SET, 0]));
        w.extend(op(OP_DECORATE, &[15, DEC_BINDING, 0]));
        w.extend(op(OP_DECORATE, &[16, DEC_BUILTIN, 28])); // GlobalInvocationId

        // Types / constants / globals
        w.extend(op(OP_TYPE_VOID, &[2]));
        w.extend(op(OP_TYPE_FUNCTION, &[3, 2]));
        w.extend(op(OP_TYPE_INT, &[4, 32, 0])); // u32
        w.extend(op(OP_TYPE_FLOAT, &[5, 32])); // f32
        w.extend(op(OP_TYPE_VECTOR, &[6, 4, 3])); // uvec3
        w.extend(op(OP_TYPE_POINTER, &[7, SC_INPUT, 6]));
        w.extend(op(OP_TYPE_POINTER, &[8, SC_INPUT, 4]));
        w.extend(op(OP_TYPE_POINTER, &[9, SC_STORAGE_BUFFER, 4]));
        w.extend(op(OP_TYPE_RUNTIME_ARRAY, &[10, 4]));
        w.extend(op(OP_TYPE_STRUCT, &[11, 10]));
        w.extend(op(OP_TYPE_POINTER, &[12, SC_STORAGE_BUFFER, 11]));
        w.extend(op(OP_VARIABLE, &[12, 15, SC_STORAGE_BUFFER]));
        w.extend(op(OP_VARIABLE, &[7, 16, SC_INPUT]));
        w.extend(op(OP_CONSTANT, &[4, 17, 0])); // 0u
        w.extend(op(OP_CONSTANT, &[4, 18, 1])); // 1u (Device scope)
        w.extend(op(OP_CONSTANT, &[4, 19, 0])); // Relaxed mem semantics
        w.extend(op(OP_CONSTANT, &[5, 20, 2.0f32.to_bits()])); // val = 2.0
        w.extend(op(OP_TYPE_BOOL, &[21]));
        if opts.with_caps {
            w.extend(op(OP_CONSTANT, &[4, 22, SCOPE_SUBGROUP]));
        }

        // main()
        w.extend(op(OP_FUNCTION, &[2, 1, 0, 3]));
        w.extend(op(OP_LABEL, &[30])); // enter
        let idx_id = if opts.const_addr {
            17
        } else {
            w.extend(op(OP_ACCESS_CHAIN, &[8, 31, 16, 17]));
            w.extend(op(OP_LOAD, &[4, 32, 31]));
            32
        };
        w.extend(op(OP_ACCESS_CHAIN, &[9, 33, 15, 17, idx_id]));
        w.extend(op(OP_ATOMIC_LOAD, &[4, 34, 33, 18, 19]));
        w.extend(op(OP_BRANCH, &[35]));

        if opts.single_block {
            // Structured SPIR-V loop header with OpLoopMerge immediately preceding OpBranch;
            // body performs CAS and branches back to hdr on mismatch or exits to merge on match.
            w.extend(op(OP_LABEL, &[35])); // hdr
            w.extend(op(OP_PHI, &[4, 36, 34, 30, 40, 44]));
            w.extend(op(OP_LOOP_MERGE, &[42, 44, 0]));
            w.extend(op(OP_BRANCH, &[44]));
            w.extend(op(OP_LABEL, &[44])); // body == cont
            w.extend(op(OP_BITCAST, &[5, 37, 36]));
            w.extend(op(OP_F_ADD, &[5, 38, 37, 20]));
            w.extend(op(OP_BITCAST, &[4, 39, 38]));
            w.extend(op(OP_ATOMIC_COMPARE_EXCHANGE, &[4, 40, 33, 18, 19, 19, 39, 36]));
            w.extend(op(OP_I_NOT_EQUAL, &[21, 41, 40, 36]));
            w.extend(op(OP_BRANCH_CONDITIONAL, &[41, 35, 42]));
        } else {
            w.extend(op(OP_LABEL, &[35])); // hdr
            w.extend(op(OP_PHI, &[4, 36, 34, 30, 40, 43]));
            w.extend(op(OP_LOOP_MERGE, &[42, 43, 0]));
            w.extend(op(OP_BRANCH, &[44]));
            w.extend(op(OP_LABEL, &[44])); // body
            w.extend(op(OP_BITCAST, &[5, 37, 36]));
            w.extend(op(OP_F_ADD, &[5, 38, 37, 20]));
            w.extend(op(OP_BITCAST, &[4, 39, 38]));
            w.extend(op(OP_ATOMIC_COMPARE_EXCHANGE, &[4, 40, 33, 18, 19, 19, 39, 36]));
            w.extend(op(OP_I_NOT_EQUAL, &[21, 41, 40, 36]));
            w.extend(op(OP_BRANCH_CONDITIONAL, &[41, 43, 42]));
            w.extend(op(OP_LABEL, &[43])); // cont
            w.extend(op(OP_BRANCH, &[35]));
        }

        w.extend(op(OP_LABEL, &[42])); // merge
        if opts.live_out {
            w.extend(op(OP_STORE, &[33, 40]));
        }
        w.extend(op(OP_RETURN, &[]));
        w.extend(op(OP_FUNCTION_END, &[]));
        w
    }

    fn build_raw_helper_cas() -> Vec<u32> {
        let mut w = vec![SPV_MAGIC, SPV_VERSION_1_3, 0, 70, 0];
        w.extend(op(OP_CAPABILITY, &[1])); // Shader
        w.extend(op(OP_MEMORY_MODEL, &[0, 1])); // Logical GLSL450
        w.extend(op(OP_ENTRY_POINT, &[MODEL_COMPUTE, 1, 0x6e69_616d, 0, 16]));
        w.extend(op(OP_EXECUTION_MODE, &[1, 17, 64, 1, 1]));

        w.extend(op(OP_DECORATE, &[10, DEC_ARRAY_STRIDE, 4]));
        w.extend(op(OP_MEMBER_DECORATE, &[11, 0, DEC_OFFSET, 0]));
        w.extend(op(OP_DECORATE, &[11, DEC_BLOCK]));
        w.extend(op(OP_DECORATE, &[15, DEC_DESCRIPTOR_SET, 0]));
        w.extend(op(OP_DECORATE, &[15, DEC_BINDING, 0]));
        w.extend(op(OP_DECORATE, &[16, DEC_BUILTIN, 28]));

        w.extend(op(OP_TYPE_VOID, &[2]));
        w.extend(op(OP_TYPE_FUNCTION, &[3, 2]));
        w.extend(op(OP_TYPE_INT, &[4, 32, 0])); // u32
        w.extend(op(OP_TYPE_FLOAT, &[5, 32])); // f32
        w.extend(op(OP_TYPE_VECTOR, &[6, 4, 3])); // uvec3
        w.extend(op(OP_TYPE_POINTER, &[7, SC_INPUT, 6]));
        w.extend(op(OP_TYPE_POINTER, &[8, SC_INPUT, 4]));
        w.extend(op(OP_TYPE_POINTER, &[9, SC_STORAGE_BUFFER, 4]));
        w.extend(op(OP_TYPE_RUNTIME_ARRAY, &[10, 4]));
        w.extend(op(OP_TYPE_STRUCT, &[11, 10]));
        w.extend(op(OP_TYPE_POINTER, &[12, SC_STORAGE_BUFFER, 11]));
        w.extend(op(OP_TYPE_FUNCTION, &[13, 4, 4, 4])); // L(lo, hi) -> u32
        w.extend(op(OP_TYPE_FUNCTION, &[14, 4, 4, 4, 4, 4])); // C(lo, hi, cmp, new) -> u32
        w.extend(op(OP_VARIABLE, &[12, 15, SC_STORAGE_BUFFER]));
        w.extend(op(OP_VARIABLE, &[7, 16, SC_INPUT]));
        w.extend(op(OP_CONSTANT, &[4, 17, 0])); // 0u
        w.extend(op(OP_CONSTANT, &[4, 18, 1])); // 1u
        w.extend(op(OP_CONSTANT, &[4, 19, 0])); // Relaxed
        w.extend(op(OP_CONSTANT, &[5, 20, 1.0f32.to_bits()]));
        w.extend(op(OP_TYPE_BOOL, &[21]));

        // main()
        w.extend(op(OP_FUNCTION, &[2, 1, 0, 3]));
        w.extend(op(OP_LABEL, &[30]));
        w.extend(op(OP_ACCESS_CHAIN, &[8, 31, 16, 17]));
        w.extend(op(OP_LOAD, &[4, 32, 31]));
        w.extend(op(OP_IADD, &[4, 33, 32, 18])); // lo = gid.x + 1
        w.extend(op(OP_FUNCTION_CALL, &[4, 34, 50, 33, 17])); // L(lo, 0)
        w.extend(op(OP_BRANCH, &[35]));
        w.extend(op(OP_LABEL, &[35]));
        w.extend(op(OP_PHI, &[4, 36, 34, 30, 40, 44]));
        w.extend(op(OP_LOOP_MERGE, &[42, 44, 0]));
        w.extend(op(OP_BRANCH, &[44]));
        w.extend(op(OP_LABEL, &[44]));
        w.extend(op(OP_BITCAST, &[5, 37, 36]));
        w.extend(op(OP_F_ADD, &[5, 38, 37, 20]));
        w.extend(op(OP_BITCAST, &[4, 39, 38]));
        w.extend(op(OP_FUNCTION_CALL, &[4, 40, 55, 33, 17, 36, 39])); // C(lo, 0, old, new)
        w.extend(op(OP_I_EQUAL, &[21, 41, 40, 36]));
        w.extend(op(OP_BRANCH_CONDITIONAL, &[41, 42, 35]));
        w.extend(op(OP_LABEL, &[42]));
        w.extend(op(OP_RETURN, &[]));
        w.extend(op(OP_FUNCTION_END, &[]));

        // Helper L(lo, hi) -> u32
        w.extend(op(OP_FUNCTION, &[4, 50, 0, 13]));
        w.extend(op(OP_FUNCTION_PARAMETER, &[4, 51]));
        w.extend(op(OP_FUNCTION_PARAMETER, &[4, 52]));
        w.extend(op(OP_LABEL, &[53]));
        w.extend(op(OP_ACCESS_CHAIN, &[9, 54, 15, 17, 51]));
        w.extend(op(OP_ATOMIC_LOAD, &[4, 62, 54, 18, 19]));
        w.extend(op(OP_RETURN_VALUE, &[62]));
        w.extend(op(OP_FUNCTION_END, &[]));

        // Helper C(lo, hi, cmp, new) -> u32
        w.extend(op(OP_FUNCTION, &[4, 55, 0, 14]));
        w.extend(op(OP_FUNCTION_PARAMETER, &[4, 56]));
        w.extend(op(OP_FUNCTION_PARAMETER, &[4, 57]));
        w.extend(op(OP_FUNCTION_PARAMETER, &[4, 58]));
        w.extend(op(OP_FUNCTION_PARAMETER, &[4, 59]));
        w.extend(op(OP_LABEL, &[60]));
        w.extend(op(OP_ACCESS_CHAIN, &[9, 61, 15, 17, 56]));
        w.extend(op(OP_ATOMIC_COMPARE_EXCHANGE, &[4, 63, 61, 18, 19, 19, 59, 58]));
        w.extend(op(OP_RETURN_VALUE, &[63]));
        w.extend(op(OP_FUNCTION_END, &[]));
        w
    }

    #[test]
    fn rewrites_storage_buffer_cas_loop_and_adds_caps() {
        for single_block in [false, true] {
            let src = build_sb_cas(&SbOpts {
                single_block,
                ..Default::default()
            });
            crate::modules::validate(&src, "vulkan1.1");
            let out = fadd_reduce(&src).expect("expected rewrite");
            assert_section_order(&out);
            assert!(fadd_reduce(&out).is_none(), "pass must be idempotent");
            assert_eq!(cap_count(&out, CAP_GROUP_NON_UNIFORM), 1);
            assert_eq!(cap_count(&out, CAP_GROUP_NON_UNIFORM_VOTE), 1);
            assert_eq!(cap_count(&out, CAP_GROUP_NON_UNIFORM_ARITHMETIC), 1);
            assert_eq!(count_op(&out, OP_GNU_ALL_EQUAL), 1);
            assert_eq!(count_op(&out, OP_GNU_F_ADD), 1);
            assert_eq!(count_op(&out, OP_GNU_ELECT), 1);
            crate::modules::validate(&out, "vulkan1.1");
            crate::modules::validate(&out, "vulkan1.3");
        }
    }

    #[test]
    fn rewrites_constant_address_cas_loop_without_all_equal() {
        let src = build_sb_cas(&SbOpts {
            const_addr: true,
            ..Default::default()
        });
        crate::modules::validate(&src, "vulkan1.1");
        let out = fadd_reduce(&src).expect("expected rewrite");
        assert_section_order(&out);
        assert_eq!(cap_count(&out, CAP_GROUP_NON_UNIFORM), 1);
        assert_eq!(cap_count(&out, CAP_GROUP_NON_UNIFORM_VOTE), 0);
        assert_eq!(cap_count(&out, CAP_GROUP_NON_UNIFORM_ARITHMETIC), 1);
        assert_eq!(count_op(&out, OP_GNU_ALL_EQUAL), 0);
        assert_eq!(count_op(&out, OP_GNU_F_ADD), 1);
        assert_eq!(count_op(&out, OP_GNU_ELECT), 1);
        crate::modules::validate(&out, "vulkan1.1");
        crate::modules::validate(&out, "vulkan1.3");
    }

    #[test]
    fn rewrites_raw_global_memory_helper_cas_loop() {
        let src = build_raw_helper_cas();
        crate::modules::validate(&src, "vulkan1.1");
        let out = fadd_reduce(&src).expect("expected rewrite");
        assert_section_order(&out);
        assert_eq!(cap_count(&out, CAP_GROUP_NON_UNIFORM), 1);
        assert_eq!(cap_count(&out, CAP_GROUP_NON_UNIFORM_VOTE), 1);
        assert_eq!(cap_count(&out, CAP_GROUP_NON_UNIFORM_ARITHMETIC), 1);
        assert_eq!(count_op(&out, OP_GNU_ALL_EQUAL), 1);
        assert_eq!(count_op(&out, OP_GNU_F_ADD), 1);
        assert_eq!(count_op(&out, OP_GNU_ELECT), 1);
        crate::modules::validate(&out, "vulkan1.1");
        crate::modules::validate(&out, "vulkan1.3");
    }

    #[test]
    fn skips_non_compute_stages() {
        for model in [MODEL_VERTEX, MODEL_FRAGMENT] {
            let src = build_sb_cas(&SbOpts {
                model,
                ..Default::default()
            });
            assert!(fadd_reduce(&src).is_none());
        }
    }

    #[test]
    fn skips_live_out_old_value_after_merge() {
        let src = build_sb_cas(&SbOpts {
            live_out: true,
            ..Default::default()
        });
        assert!(fadd_reduce(&src).is_none());
    }

    #[test]
    fn deduplicates_existing_subgroup_capabilities() {
        let src = build_sb_cas(&SbOpts {
            with_caps: true,
            ..Default::default()
        });
        let out = fadd_reduce(&src).expect("expected rewrite");
        assert_section_order(&out);
        assert_eq!(cap_count(&out, CAP_GROUP_NON_UNIFORM), 1);
        assert_eq!(cap_count(&out, CAP_GROUP_NON_UNIFORM_VOTE), 1);
        assert_eq!(cap_count(&out, CAP_GROUP_NON_UNIFORM_ARITHMETIC), 1);
        crate::modules::validate(&out, "vulkan1.1");
        crate::modules::validate(&out, "vulkan1.3");
    }

    #[test]
    fn skips_invalid_or_pre_1_3_modules() {
        assert!(fadd_reduce(&[]).is_none());
        let mut old = build_sb_cas(&SbOpts::default());
        old[1] = 0x0001_0000;
        assert!(fadd_reduce(&old).is_none());
    }

    #[test]
    fn rejects_impure_or_indirect_cas_helper() {
        // Impure CAS helper with an extra OpStore.
        let mut with_store = build_raw_helper_cas();
        let insert_at = with_store
            .windows(2)
            .position(|pair| (pair[0] & 0xffff) == OP_ATOMIC_COMPARE_EXCHANGE && pair[1] == 4)
            .unwrap();
        let mut store_ins = op(OP_STORE, &[61, 58]);
        store_ins.extend_from_slice(&with_store[insert_at..]);
        with_store.truncate(insert_at);
        with_store.extend_from_slice(&store_ins);
        assert!(fadd_reduce(&with_store).is_none());

        // CAS helper whose address reads GlobalInvocationId instead of params[0..=1].
        let mut bad_addr = build_raw_helper_cas();
        let pos = bad_addr
            .iter()
            .position(|&word| word == ((6 << 16) | OP_ACCESS_CHAIN))
            .unwrap();
        let mut tail = Vec::new();
        tail.extend(op(OP_ACCESS_CHAIN, &[8, 65, 16, 17]));
        tail.extend(op(OP_LOAD, &[4, 66, 65]));
        tail.extend(op(OP_ACCESS_CHAIN, &[9, 61, 15, 17, 66]));
        // Replace the second access chain (inside helper C, at label 60).
        let c_pos = bad_addr[pos + 6..]
            .windows(6)
            .position(|s| s[0] == ((6 << 16) | OP_ACCESS_CHAIN) && s[2] == 61)
            .unwrap()
            + pos
            + 6;
        let rest = bad_addr[c_pos + 6..].to_vec();
        bad_addr.truncate(c_pos);
        bad_addr.extend_from_slice(&tail);
        bad_addr.extend_from_slice(&rest);
        assert!(fadd_reduce(&bad_addr).is_none());
    }

    #[test]
    fn rejects_bitcount_and_composite_insert_escaping_loop() {
        // OpBitCount (206) defined inside loop and used in merge block.
        let mut bc = build_sb_cas(&SbOpts::default());
        bc[3] = 60;
        let fadd_pos = bc
            .iter()
            .position(|&word| (word & 0xffff) == OP_F_ADD)
            .unwrap();
        let rest_after_fadd = bc[fadd_pos..].to_vec();
        bc.truncate(fadd_pos);
        bc.extend(op(206, &[4, 51, 36])); // OpBitCount
        bc.extend_from_slice(&rest_after_fadd);
        let ret_pos = bc
            .iter()
            .position(|&word| (word & 0xffff) == OP_RETURN)
            .unwrap();
        let rest_after_ret = bc[ret_pos..].to_vec();
        bc.truncate(ret_pos);
        bc.extend(op(OP_IADD, &[4, 52, 51, 17])); // uses %51 outside loop
        bc.extend_from_slice(&rest_after_ret);
        assert!(fadd_reduce(&bc).is_none());

        // OpCompositeInsert (82) defined inside loop and used in merge block.
        let mut ci = build_sb_cas(&SbOpts::default());
        ci[3] = 65;
        let bool_pos = ci
            .iter()
            .position(|&word| (word & 0xffff) == OP_TYPE_BOOL)
            .unwrap();
        let rest_after_bool = ci[bool_pos..].to_vec();
        ci.truncate(bool_pos);
        ci.extend(op(OP_TYPE_VECTOR, &[50, 4, 2])); // v2u32
        ci.extend(op(OP_CONSTANT_COMPOSITE, &[50, 51, 17, 17]));
        ci.extend_from_slice(&rest_after_bool);
        let fadd_pos = ci
            .iter()
            .position(|&word| (word & 0xffff) == OP_F_ADD)
            .unwrap();
        let rest_after_fadd = ci[fadd_pos..].to_vec();
        ci.truncate(fadd_pos);
        ci.extend(op(82, &[50, 52, 36, 51, 0])); // OpCompositeInsert
        ci.extend_from_slice(&rest_after_fadd);
        let ret_pos = ci
            .iter()
            .position(|&word| (word & 0xffff) == OP_RETURN)
            .unwrap();
        let rest_after_ret = ci[ret_pos..].to_vec();
        ci.truncate(ret_pos);
        ci.extend(op(OP_COMPOSITE_EXTRACT, &[4, 53, 52, 0])); // uses %52 outside loop
        ci.extend_from_slice(&rest_after_ret);
        assert!(fadd_reduce(&ci).is_none());
    }

    #[test]
    fn rejects_float_bitcast_address_leaf() {
        let mut src = build_sb_cas(&SbOpts::default());
        src[3] = 60;
        // Insert a float-to-uint bitcast on the dynamic index used for the storage buffer access.
        let load_pos = src
            .windows(2)
            .position(|p| p[0] == ((4 << 16) | OP_LOAD) && p[1] == 4)
            .unwrap();
        let rest = src[load_pos + 4..].to_vec();
        src.truncate(load_pos + 4);
        src.extend(op(OP_BITCAST, &[5, 51, 32])); // u32 -> f32
        src.extend(op(OP_BITCAST, &[4, 52, 51])); // f32 -> u32
        // Patch the storage buffer access chain index from %32 to %52.
        let mut patched = rest;
        if let Some(p) = patched
            .windows(6)
            .position(|s| s[0] == ((6 << 16) | OP_ACCESS_CHAIN) && s[5] == 32)
        {
            patched[p + 5] = 52;
        }
        src.extend_from_slice(&patched);
        assert!(fadd_reduce(&src).is_none());
    }
}
