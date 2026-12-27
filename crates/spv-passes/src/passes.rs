// Peanuts Native — Rust SPIR-V Post-Passes
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Refactored SPIR-V pass pipeline from `packer/vk_android_spv.py` and
// `packer/vk_android_spv_native/spvn.c` by davdxpx, igawa6.

//! SPIR-V post-passes and reflection queries. IDs 1-39 match `spvn.c`.

use crate::index::{FastMap, FastSet};

use crate::module::{
    DEC_ARRAY_STRIDE, DEC_BINDING, DEC_BUFFER_BLOCK, DEC_BUILTIN, DEC_LOCATION, DEC_NON_UNIFORM,
    DEC_SET, DEC_SPEC_ID, DimInfo, IoEntry, NONE_ID, OP_ACCESS_CHAIN, OP_ATOMIC_STORE, OP_BITCAST,
    OP_BITWISE_AND, OP_BITWISE_OR, OP_BRANCH, OP_BRANCH_CONDITIONAL, OP_CAPABILITY,
    OP_COMPOSITE_CONSTRUCT, OP_COMPOSITE_EXTRACT, OP_COMPOSITE_INSERT, OP_CONSTANT,
    OP_CONSTANT_COMPOSITE, OP_CONSTANT_FALSE, OP_CONSTANT_NULL, OP_CONSTANT_TRUE,
    OP_CONTROL_BARRIER, OP_CONVERT_U_TO_PTR, OP_COPY_OBJECT, OP_DECORATE, OP_EMIT_STREAM_VERTEX,
    OP_EMIT_VERTEX, OP_ENTRY_POINT, OP_EXECUTION_MODE, OP_EXT_INST, OP_EXT_INST_IMPORT,
    OP_EXTENSION, OP_FMUL, OP_FORD_EQUAL, OP_FORD_GREATER, OP_FORD_GREATER_EQUAL, OP_FORD_LESS,
    OP_FORD_LESS_EQUAL, OP_FUNCTION, OP_FUNCTION_CALL, OP_FUNCTION_END, OP_FUNCTION_PARAMETER,
    OP_FUNORD_NOT_EQUAL, OP_GROUP_NON_UNIFORM_SHUFFLE, OP_IADD, OP_IEQUAL, OP_IMAGE,
    OP_IMAGE_FETCH, OP_IMAGE_READ, OP_IMAGE_TEXEL_POINTER, OP_IMAGE_WRITE, OP_IMUL,
    OP_IN_BOUNDS_ACCESS_CHAIN, OP_INOT_EQUAL, OP_KILL, OP_LABEL, OP_LOAD, OP_LOGICAL_AND,
    OP_LOGICAL_OR, OP_LOOP_MERGE, OP_MEMBER_DECORATE, OP_MEMORY_BARRIER, OP_MEMORY_MODEL, OP_NAME,
    OP_PHI, OP_RETURN, OP_RETURN_VALUE, OP_SAMPLED_IMAGE, OP_SELECT, OP_SELECTION_MERGE,
    OP_SHL_LOGICAL, OP_SHR_LOGICAL, OP_SPEC_CONSTANT, OP_SPEC_CONSTANT_FALSE, OP_STORE, OP_SWITCH,
    OP_TYPE_ARRAY, OP_TYPE_BOOL, OP_TYPE_FLOAT, OP_TYPE_FUNCTION, OP_TYPE_IMAGE, OP_TYPE_INT,
    OP_TYPE_POINTER, OP_TYPE_RUNTIME_ARRAY, OP_TYPE_SAMPLED_IMAGE, OP_TYPE_SAMPLER, OP_TYPE_STRUCT,
    OP_TYPE_VECTOR, OP_ULESS_THAN, OP_ULESS_THAN_EQUAL, OP_VARIABLE, OP_VECTOR_INSERT_DYNAMIC,
    OP_VECTOR_SHUFFLE, ResourceInfo, SC_FUNCTION, SC_INPUT, SC_OUTPUT, SC_PHYSICAL_STORAGE_BUFFER,
    SC_PRIVATE, SC_STORAGE_BUFFER, SC_UNIFORM, SC_UNIFORM_CONSTANT, SC_WORKGROUP, SpvError,
    SpvModule, VK_COMBINED, VK_SAMPLED_IMAGE, VK_SAMPLER, VK_STORAGE_BUFFER, VK_STORAGE_IMAGE,
    VK_STORAGE_TEXEL, VK_UNIFORM_BUFFER, VK_UNIFORM_TEXEL, at, lit_string, no_result_op, opc,
    set_word, str_is, string_at,
};

pub const SPVN_ABI_VERSION: i32 = 1;
pub const SPVN_FALLBACK: i64 = -1;

pub const P_STRIP_UNUSED_CAPS: i32 = 1;
pub const P_FORMATLESS_STORAGE_CAPS: i32 = 2;
pub const P_EXTENDED_FORMAT_CAPS: i32 = 3;
pub const P_WORKGROUP_PLAIN_ARRAYS: i32 = 4;
pub const P_PRECISE_MINMAX: i32 = 5;
pub const P_TXQ_EXTRA_COMPONENTS: i32 = 6;
pub const P_HMMA_USED: i32 = 7;
pub const P_PROMOTE_LOCALS: i32 = 8;
pub const P_LOOP_POOL_SEARCH: i32 = 9;
pub const P_BUFFER_TEXTURES_SPLIT: i32 = 10;
pub const P_NONUNIFORM_ARRAYS: i32 = 11;
pub const P_RESOURCES: i32 = 12;
pub const P_SET_BINDING: i32 = 13;
pub const P_IMAGE_ATOMIC: i32 = 14;
pub const P_IMAGE_WRITES: i32 = 15;
pub const P_CACHE_RAW_LOADS: i32 = 16;
pub const P_INIT_OUTPUTS: i32 = 17;
pub const P_IO: i32 = 18;
pub const P_PER_PRIMITIVE_INPUTS: i32 = 19;
pub const P_GL_DEPTH: i32 = 20;
pub const P_HAS_SPEC_ID: i32 = 21;
pub const P_ALPHA_TEST: i32 = 22;
pub const P_INT_OUTPUTS: i32 = 23;
pub const P_CONST_WRITTEN_OUTPUTS: i32 = 24;
pub const P_RETYPE_OUTPUTS: i32 = 25;
pub const P_SHUFFLE_PRECHECK: i32 = 26;
pub const P_INTEGER_ONLY_INPUTS: i32 = 27;
pub const P_PRIVATE_VIEWPORT_MASK: i32 = 28;
pub const P_CAPS: i32 = 29;
pub const P_EXTS: i32 = 30;
pub const P_INT_TYPE: i32 = 31;
pub const P_SCALAR_OF: i32 = 32;
pub const P_BLOCK_ROWS: i32 = 33;
pub const P_FUNCTIONS_NAMED: i32 = 34;
pub const P_SUBGROUP_USED: i32 = 35;
pub const P_TESS_MODES_SET: i32 = 36;
pub const P_INS_WORDS: i32 = 37;
pub const P_NINS: i32 = 38;
pub const P_IO_LOCATIONS: i32 = 39;
pub const P_GEOMETRY_VIEWPORT_CAP: i32 = 40;

const CAP_MULTI_VIEWPORT: u32 = 57;
const SUBGROUP_BUILTINS: [u32; 9] = [36, 37, 40, 41, 4416, 4417, 4418, 4419, 4420];
const CAP_SUBGROUP: [u32; 10] = [61, 62, 63, 64, 65, 66, 67, 68, 4423, 4431];
const CAP_INTERLOCK: [u32; 3] = [5363, 5372, 5378];
const INTERLOCK_MODES: [u32; 6] = [5366, 5367, 5368, 5369, 5370, 5371];
const BASE_IMAGE_FORMATS: [u32; 14] = [0, 1, 2, 3, 4, 5, 21, 22, 23, 24, 30, 31, 32, 33];
const LOOP_DONT_UNROLL: u32 = 0x2;
const GMEM_RUN_WORDS: usize = 4;
const GMEM_CACHE_MIN_CALLS: usize = 4;

struct RawLoadHelper {
    lo: u32,
    hi: u32,
    table: u32,
    tptr: u32,
    telem: u32,
    ity: u32,
    word: u32,
    pptr: u32,
    member: Option<(u32, u32)>,
    mem: Vec<u32>,
}

struct RunCall {
    k: usize,
    callee: u32,
    addr: Option<(u32, u32, u32)>,
}

struct CachedLoadTypes {
    bty: u32,
    u32_ty: u32,
    v2: u32,
    v4: u32,
    u64_ty: u32,
    z4: u32,
    u_consts: FastMap<u32, u32>,
}

#[inline]
fn is_run_breaker(op: u16) -> bool {
    matches!(
        op,
        63 | 64
            | OP_IMAGE_WRITE
            | 218..=221
            | OP_CONTROL_BARRIER
            | OP_MEMORY_BARRIER
            | 227..=242
            | OP_KILL
            | 4416
            | 4448
            | 5294
            | 5295
            | 5364
            | 5365
            | 5380
    )
}

fn body_defs(body: &[Vec<u32>]) -> FastMap<u32, usize> {
    let mut defs: FastMap<u32, usize> = FastMap::default();
    for (k, x) in body.iter().enumerate() {
        let op = opc(x);
        if x.len() > 2 && !no_result_op(op) && op != OP_LABEL {
            defs.insert(x[2], k);
        }
    }
    defs
}

fn bits_root(body: &[Vec<u32>], defs: &FastMap<u32, usize>, mut v: u32) -> u32 {
    let mut steps = 0usize;
    while steps < body.len() {
        let Some(&k) = defs.get(&v) else {
            break;
        };
        let x = &body[k];
        if !matches!(opc(x), OP_BITCAST | OP_COPY_OBJECT) || x.len() <= 3 {
            break;
        }
        v = x[3];
        steps += 1;
    }
    v
}

fn store_class_in(
    m: &SpvModule,
    body: &[Vec<u32>],
    defs: &FastMap<u32, usize>,
    mut p: u32,
) -> Option<u32> {
    let mut steps = 0usize;
    while steps < body.len() {
        let Some(&k) = defs.get(&p) else {
            break;
        };
        let x = &body[k];
        if !matches!(
            opc(x),
            OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN | OP_COPY_OBJECT
        ) || x.len() <= 3
        {
            break;
        }
        p = x[3];
        steps += 1;
    }
    m.index.vars.get(&p).map(|&(_, sc)| sc)
}

type FnNameWords = (u32, Option<Vec<u32>>);

#[inline]
fn is_subgroup_op(op: u16) -> bool {
    (333..367).contains(&op) || matches!(op, 4421 | 4422 | 4428 | 4429 | 4430 | 4432)
}

fn u32_arg(v: i64, line: u32) -> Result<u32, SpvError> {
    u32::try_from(v).map_err(|_| SpvError::fallback("U32", line, "argument out of u32 range"))
}

fn need_args(args: &[i64], n: usize, line: u32) -> Result<(), SpvError> {
    if args.len() < n {
        Err(SpvError::fallback(
            "NEED",
            line,
            "insufficient pass arguments",
        ))
    } else {
        Ok(())
    }
}

fn mk_name_ins(id: u32, s: &str) -> Vec<u32> {
    let w = lit_string(s);
    let mut ins = Vec::with_capacity(2 + w.len());
    ins.push(((2 + w.len()) as u32) << 16 | u32::from(OP_NAME));
    ins.push(id);
    ins.extend(w);
    ins
}

fn defined_id(x: &[u32]) -> Result<Option<u32>, SpvError> {
    let op = opc(x);
    if (19..=39).contains(&op) || op == OP_LABEL || op == OP_EXT_INST_IMPORT {
        if x.len() < 2 {
            return Err(SpvError::fallback(
                "defined_id",
                line!(),
                "short type/label ins",
            ));
        }
        return Ok(Some(x[1]));
    }
    if matches!(
        op,
        OP_LOAD
            | OP_ACCESS_CHAIN
            | OP_IN_BOUNDS_ACCESS_CHAIN
            | OP_COMPOSITE_EXTRACT
            | OP_COPY_OBJECT
            | OP_BITCAST
            | OP_VARIABLE
            | OP_CONSTANT
            | OP_CONSTANT_COMPOSITE
    ) {
        if x.len() < 3 {
            return Err(SpvError::fallback("defined_id", line!(), "short value ins"));
        }
        return Ok(Some(x[2]));
    }
    Ok(None)
}

fn maybe_ids(x: &[u32]) -> Result<Vec<u32>, SpvError> {
    let op = opc(x);
    let mut r = Vec::with_capacity(x.len());
    if op == OP_EXT_INST {
        r.push(at(x, 1, "maybe_ids", line!())?);
        r.push(at(x, 3, "maybe_ids", line!())?);
        r.extend_from_slice(&x[5.min(x.len())..]);
    } else if op == OP_COMPOSITE_EXTRACT {
        r.extend_from_slice(&x[1..4.min(x.len())]);
    } else if op == OP_COMPOSITE_INSERT || op == OP_VECTOR_SHUFFLE {
        r.extend_from_slice(&x[1..5.min(x.len())]);
    } else if op == OP_SWITCH {
        r.push(at(x, 1, "maybe_ids", line!())?);
        if x.len() > 2 {
            r.push(x[2]);
        }
        for i in (4..x.len()).step_by(2) {
            r.push(x[i]);
        }
    } else {
        let mask_at = match op {
            87 | 88 | 91 | 92 | 95 | 98 => Some(5usize),
            89 | 90 | 93 | 94 | 96 | 97 => Some(6usize),
            99 => Some(4usize),
            _ => None,
        };
        if let Some(ma) = mask_at.filter(|&ma| x.len() > ma) {
            r.extend_from_slice(&x[1..ma]);
            r.extend_from_slice(&x[ma + 1..]);
        } else {
            r.extend_from_slice(&x[1..]);
        }
    }
    Ok(r)
}

fn value_uses(ins: &[Vec<u32>]) -> Result<FastMap<u32, Vec<(usize, usize)>>, SpvError> {
    let mut uses: FastMap<u32, Vec<(usize, usize)>> = FastMap::default();
    for (k, x) in ins.iter().enumerate() {
        let op = opc(x);
        if op == OP_LOAD {
            let v = at(x, 3, "value_uses", line!())?;
            uses.entry(v).or_default().push((k, 3));
        } else if op == OP_STORE {
            let a = at(x, 1, "value_uses", line!())?;
            let b = at(x, 2, "value_uses", line!())?;
            uses.entry(a).or_default().push((k, 1));
            uses.entry(b).or_default().push((k, 2));
        } else if op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN {
            for (p, &v) in x.iter().enumerate().skip(3) {
                uses.entry(v).or_default().push((k, p));
            }
        } else if op == OP_COMPOSITE_EXTRACT || op == OP_COPY_OBJECT || op == OP_BITCAST {
            let v = at(x, 3, "value_uses", line!())?;
            uses.entry(v).or_default().push((k, 3));
        } else if matches!(
            op,
            OP_ENTRY_POINT | OP_NAME | OP_DECORATE | OP_MEMBER_DECORATE
        ) {
            continue;
        } else {
            for (p, &v) in x.iter().enumerate().skip(1) {
                uses.entry(v).or_default().push((k, p));
            }
        }
    }
    Ok(uses)
}

fn remap_operands(x: &mut [u32], remap: &FastMap<u32, u32>) {
    #[inline]
    fn rm(x: &mut [u32], idx: usize, remap: &FastMap<u32, u32>) {
        if let Some(&v) = remap.get(&x[idx]) {
            x[idx] = v;
        }
    }
    let op = opc(x);
    let len = x.len();
    if op == OP_EXT_INST {
        for i in 5..len {
            rm(x, i, remap);
        }
    } else if op == OP_COMPOSITE_EXTRACT {
        if len > 3 {
            rm(x, 3, remap);
        }
    } else if op == OP_COMPOSITE_INSERT || op == OP_VECTOR_SHUFFLE {
        if len > 3 {
            rm(x, 3, remap);
        }
        if len > 4 {
            rm(x, 4, remap);
        }
    } else if op == OP_LOOP_MERGE || op == OP_SELECTION_MERGE {
        // nothing
    } else if op == OP_IMAGE_WRITE {
        for i in 1..4.min(len) {
            rm(x, i, remap);
        }
        for i in 5..len {
            rm(x, i, remap);
        }
    } else if op == OP_ATOMIC_STORE {
        for i in 1..len {
            rm(x, i, remap);
        }
    } else if op == OP_SWITCH {
        if len > 1 {
            rm(x, 1, remap);
        }
    } else if no_result_op(op) {
        for i in 1..len {
            rm(x, i, remap);
        }
    } else {
        for i in 3..len {
            rm(x, i, remap);
        }
    }
}

struct DomTree {
    num: Vec<i32>,
    pre: Vec<i32>,
    out: Vec<i32>,
}

impl DomTree {
    fn compute(nb: usize, preds: &[Vec<usize>]) -> Result<Self, SpvError> {
        let mut roots = Vec::with_capacity(nb);
        roots.push(0usize);
        for (b, ps) in preds.iter().enumerate().skip(1) {
            if ps.is_empty() {
                roots.push(b);
            }
        }
        let mut succs = vec![Vec::new(); nb];
        for (b, ps) in preds.iter().enumerate().skip(1) {
            for &p in ps {
                succs[p].push(b);
            }
        }
        let mut seen = vec![false; nb];
        let mut post = Vec::with_capacity(nb);
        for &r in &roots {
            seen[r] = true;
        }
        for &r in &roots {
            let mut stk = vec![(r, 0usize)];
            while let Some((b, idx)) = stk.last_mut() {
                let b = *b;
                if *idx < succs[b].len() {
                    let s = succs[b][*idx];
                    *idx += 1;
                    if !seen[s] {
                        seen[s] = true;
                        stk.push((s, 0));
                    }
                } else {
                    post.push(b);
                    stk.pop();
                }
            }
        }
        let mut num = vec![-1i32; nb];
        for (i, &b) in post.iter().enumerate() {
            num[b] = i as i32;
        }
        let np = post.len();
        let top = np as i32;
        let mut num_idom = vec![-1i32; np + 1];
        num_idom[np] = top;
        let mut is_root = vec![false; nb];
        for &r in &roots {
            is_root[r] = true;
            let nr = num[r] as usize;
            num_idom[nr] = top;
        }
        let order: Vec<usize> = post
            .iter()
            .copied()
            .rev()
            .filter(|&b| !is_root[b])
            .collect();
        let mut chg = true;
        while chg {
            chg = false;
            for &b in &order {
                let nb_idx = num[b] as usize;
                let mut nw = -1i32;
                for &p in &preds[b] {
                    let q = num[p];
                    if q < 0 || num_idom[q as usize] < 0 {
                        continue;
                    }
                    if nw < 0 {
                        nw = q;
                    } else {
                        let (mut a, mut c) = (q, nw);
                        while a != c {
                            while a < c {
                                a = num_idom[a as usize];
                                if a < 0 {
                                    return Err(SpvError::fallback(
                                        "dominance",
                                        line!(),
                                        "dominator cycle",
                                    ));
                                }
                            }
                            while c < a {
                                c = num_idom[c as usize];
                                if c < 0 {
                                    return Err(SpvError::fallback(
                                        "dominance",
                                        line!(),
                                        "dominator cycle",
                                    ));
                                }
                            }
                        }
                        nw = a;
                    }
                }
                if nw >= 0 && num_idom[nb_idx] != nw {
                    num_idom[nb_idx] = nw;
                    chg = true;
                }
            }
        }
        let mut kids = vec![Vec::new(); np + 1];
        for (n, &d) in num_idom.iter().enumerate().take(np) {
            if d >= 0 {
                kids[d as usize].push(n);
            }
        }
        let mut pre = vec![0i32; np + 1];
        let mut out = vec![0i32; np + 1];
        let mut t = 0i32;
        let mut s2 = vec![(np, false)];
        while let Some((n, done)) = s2.pop() {
            if done {
                out[n] = t;
                t += 1;
            } else {
                pre[n] = t;
                t += 1;
                s2.push((n, true));
                for &kid in &kids[n] {
                    s2.push((kid, false));
                }
            }
        }
        Ok(Self { num, pre, out })
    }

    fn dominates(&self, a: usize, b: usize) -> bool {
        let nb = self.num[b];
        if nb < 0 {
            return true;
        }
        let na = self.num[a];
        if na < 0 {
            return false;
        }
        let (na, nb) = (na as usize, nb as usize);
        self.pre[na] <= self.pre[nb] && self.out[nb] <= self.out[na]
    }
}

impl SpvModule {
    /// Dispatches a pass using `spvn_call` semantics and populates `self.res`.
    pub fn call_pass(&mut self, pass: i32, args: &[i64]) -> Result<i64, SpvError> {
        let r = match pass {
            P_STRIP_UNUSED_CAPS => {
                let dropped = self.strip_unused_caps()?;
                self.res.clear();
                self.res.extend(dropped.iter().map(|&c| i64::from(c)));
                dropped.len() as i64
            }
            P_FORMATLESS_STORAGE_CAPS => {
                let added = self.formatless_storage_caps()?;
                self.res.clear();
                self.res.extend(added.iter().map(|&c| i64::from(c)));
                added.len() as i64
            }
            P_EXTENDED_FORMAT_CAPS => {
                let added = self.extended_format_caps()?;
                self.res.clear();
                self.res.extend(added.iter().map(|&c| i64::from(c)));
                added.len() as i64
            }
            P_WORKGROUP_PLAIN_ARRAYS => self.workgroup_plain_arrays()? as i64,
            P_PRECISE_MINMAX => self.precise_minmax()? as i64,
            P_TXQ_EXTRA_COMPONENTS => self.txq_extra_components()? as i64,
            P_HMMA_USED => self.hmma_used()?,
            P_PROMOTE_LOCALS => {
                self.promote_locals()?;
                0
            }
            P_LOOP_POOL_SEARCH => self.loop_pool_search()? as i64,
            P_BUFFER_TEXTURES_SPLIT => self.buffer_textures_split()? as i64,
            P_NONUNIFORM_ARRAYS => self.nonuniform_arrays()? as i64,
            P_RESOURCES => {
                let list = self.resources()?;
                self.res.clear();
                for e in &list {
                    self.res.push(i64::from(e.id));
                    self.res.push(i64::from(e.set));
                    self.res.push(i64::from(e.binding));
                    self.res.push(e.count as i64);
                    self.res.push(e.desc);
                    if let Some(dim) = &e.dim {
                        self.res.push(1);
                        self.res.push(i64::from(dim.dim));
                        self.res.push(i64::from(u32::from(dim.depth)));
                        self.res.push(i64::from(u32::from(dim.array)));
                        self.res.push(i64::from(u32::from(dim.ms)));
                        if let Some((iw, is)) = dim.sampled_int_type {
                            self.res.push(1);
                            self.res.push(i64::from(iw));
                            self.res.push(i64::from(is));
                        } else {
                            self.res.push(0);
                            self.res.push(0);
                            self.res.push(0);
                        }
                    } else {
                        self.res.extend([0i64; 8]);
                    }
                    if let Some(nw) = &e.name_words {
                        self.res.push(nw.len() as i64);
                        self.res.extend(nw.iter().map(|&w| i64::from(w)));
                    } else {
                        self.res.push(-1);
                    }
                }
                list.len() as i64
            }
            P_SET_BINDING => {
                need_args(args, 3, line!())?;
                self.set_binding(
                    u32_arg(args[0], line!())?,
                    u32_arg(args[1], line!())?,
                    u32_arg(args[2], line!())?,
                )?;
                0
            }
            P_IMAGE_ATOMIC => {
                need_args(args, 1, line!())?;
                i64::from(self.image_atomic(u32_arg(args[0], line!())?)?)
            }
            P_IMAGE_WRITES => {
                need_args(args, 1, line!())?;
                i64::from(self.image_writes(u32_arg(args[0], line!())?)?)
            }
            P_CACHE_RAW_LOADS => {
                need_args(args, 1, line!())?;
                let ntables = usize::try_from(args[0]).map_err(|_| {
                    SpvError::fallback("P_CACHE_RAW_LOADS", line!(), "invalid table count")
                })?;
                let expected = ntables.checked_add(2).ok_or_else(|| {
                    SpvError::fallback("P_CACHE_RAW_LOADS", line!(), "table count overflow")
                })?;
                if args.len() == 1 {
                    if ntables == 0 {
                        0
                    } else {
                        return Err(SpvError::fallback(
                            "P_CACHE_RAW_LOADS",
                            line!(),
                            "missing mode argument",
                        ));
                    }
                } else if args.len() == 2 {
                    let mode = args[1];
                    if ntables == 0 || mode == 0 {
                        0
                    } else {
                        self.cache_raw_loads_mode(ntables, mode)? as i64
                    }
                } else if args.len() == expected {
                    let mode = args[1];
                    if ntables == 0 || mode == 0 {
                        0
                    } else {
                        let mut tables = Vec::with_capacity(ntables);
                        for &v in &args[2..expected] {
                            tables.push(u32_arg(v, line!())?);
                        }
                        self.cache_raw_loads_tables(&tables)? as i64
                    }
                } else {
                    return Err(SpvError::fallback(
                        "P_CACHE_RAW_LOADS",
                        line!(),
                        "unexpected table argument count",
                    ));
                }
            }
            P_INIT_OUTPUTS => {
                let mut extra = Vec::with_capacity(args.len());
                for &v in args {
                    extra.push(u32_arg(v, line!())?);
                }
                let added = self.init_outputs_raw(&extra)?;
                self.res.clear();
                self.res.extend(added.iter().map(|&l| i64::from(l)));
                added.len() as i64
            }
            P_IO => {
                need_args(args, 1, line!())?;
                let entries = self.list_io(u32_arg(args[0], line!())?)?;
                self.res.clear();
                for e in &entries {
                    self.res.push(i64::from(e.location));
                    self.res.push(i64::from(e.var_id));
                    self.res.push(i64::from(e.value_type));
                }
                entries.len() as i64
            }
            P_PER_PRIMITIVE_INPUTS => {
                let mut locs = Vec::with_capacity(args.len());
                for &v in args {
                    if let Ok(u) = u32::try_from(v) {
                        locs.push(u);
                    }
                }
                let _ = self.per_primitive_inputs(&locs)?;
                self.res.clear();
                0
            }
            P_GL_DEPTH => {
                need_args(args, 1, line!())?;
                i64::from(self.gl_depth(u32_arg(args[0], line!())?)?)
            }
            P_HAS_SPEC_ID => {
                need_args(args, 1, line!())?;
                i64::from(self.has_spec_id(u32_arg(args[0], line!())?)?)
            }
            P_ALPHA_TEST => {
                need_args(args, 1, line!())?;
                i64::from(self.alpha_test(u32_arg(args[0], line!())?)?)
            }
            P_INT_OUTPUTS => {
                let locs = self.int_outputs()?;
                self.res.clear();
                self.res.extend(locs.iter().map(|&l| i64::from(l)));
                locs.len() as i64
            }
            P_CONST_WRITTEN_OUTPUTS => {
                let locs = self.const_written_outputs()?;
                self.res.clear();
                self.res.extend(locs.iter().map(|&l| i64::from(l)));
                locs.len() as i64
            }
            P_RETYPE_OUTPUTS => {
                let mut locs = Vec::with_capacity(args.len());
                for &v in args {
                    locs.push(u32_arg(v, line!())?);
                }
                let retyped = self.retype_outputs_raw(&locs)?;
                self.res.clear();
                self.res.extend(retyped.iter().map(|&l| i64::from(l)));
                retyped.len() as i64
            }
            P_SHUFFLE_PRECHECK => i64::from(self.shuffle_precheck()?),
            P_INTEGER_ONLY_INPUTS => {
                let locs = self.integer_only_inputs()?;
                self.res.clear();
                self.res.extend(locs.iter().map(|&l| i64::from(l)));
                locs.len() as i64
            }
            P_PRIVATE_VIEWPORT_MASK => {
                let _ = self.private_viewport_mask()?;
                0
            }
            P_CAPS => {
                let caps = self.list_caps().to_vec();
                self.res.clear();
                self.res.extend(caps.iter().map(|&c| i64::from(c)));
                caps.len() as i64
            }
            P_EXTS => {
                self.res.clear();
                let exts = &self.index.exts;
                for x in exts {
                    self.res.push(x.len() as i64);
                    self.res.extend(x.iter().map(|&w| i64::from(w)));
                }
                exts.len() as i64
            }
            P_INT_TYPE => {
                need_args(args, 1, line!())?;
                let t = u32_arg(args[0], line!())?;
                self.res.clear();
                if let Some((w, s)) = self.int_type_of(t) {
                    self.res.push(i64::from(w));
                    self.res.push(i64::from(s));
                    1
                } else {
                    0
                }
            }
            P_SCALAR_OF => {
                need_args(args, 1, line!())?;
                i64::from(self.scalar_of(u32_arg(args[0], line!())?)?)
            }
            P_BLOCK_ROWS => {
                need_args(args, 1, line!())?;
                let (rows, dyn_idx) = self.block_rows(u32_arg(args[0], line!())?)?;
                self.res.clear();
                self.res.extend(rows);
                i64::from(dyn_idx)
            }
            P_FUNCTIONS_NAMED => {
                let list = self.functions_named_raw()?;
                self.res.clear();
                for (fid, nw) in &list {
                    self.res.push(i64::from(*fid));
                    if let Some(words) = nw {
                        self.res.push(words.len() as i64);
                        self.res.extend(words.iter().map(|&w| i64::from(w)));
                    } else {
                        self.res.push(-1);
                    }
                }
                list.len() as i64
            }
            P_SUBGROUP_USED => i64::from(self.subgroup_used()?),
            P_TESS_MODES_SET => {
                need_args(args, 3, line!())?;
                let modes = [
                    if args[0] >= 0 {
                        Some(args[0] as u32)
                    } else {
                        None
                    },
                    if args[1] >= 0 {
                        Some(args[1] as u32)
                    } else {
                        None
                    },
                    if args[2] >= 0 {
                        Some(args[2] as u32)
                    } else {
                        None
                    },
                ];
                self.tess_modes_set(modes)? as i64
            }
            P_INS_WORDS => {
                need_args(args, 1, line!())?;
                let idx = usize::try_from(args[0])
                    .map_err(|_| SpvError::fallback("P_INS_WORDS", line!(), "negative index"))?;
                let words: Vec<i64> = self.ins_words(idx)?.iter().map(|&w| i64::from(w)).collect();
                let len = words.len() as i64;
                self.res = words;
                len
            }
            P_NINS => self.nins() as i64,
            P_IO_LOCATIONS => {
                need_args(args, 1, line!())?;
                let (arrays, locs) = self.list_io_locations(u32_arg(args[0], line!())?)?;
                self.res.clear();
                self.res.push(arrays as i64);
                for (loc, el) in &locs {
                    self.res.push(i64::from(*loc));
                    self.res.push(i64::from(*el));
                }
                locs.len() as i64
            }
            P_GEOMETRY_VIEWPORT_CAP => {
                self.res.clear();
                if self.geometry_viewport_cap()? {
                    self.res.push(i64::from(CAP_MULTI_VIEWPORT));
                }
                self.res.len() as i64
            }
            _ => return Err(SpvError::fallback("spvn_call", line!(), "unknown pass id")),
        };
        Ok(r)
    }

    // ---- Pass 35: subgroup_used
    pub fn subgroup_used(&self) -> Result<bool, SpvError> {
        for x in &self.ins {
            if is_subgroup_op(opc(x)) {
                return Ok(true);
            }
        }
        for &id in &self.index.ord_decos {
            if self.index.deco_find(id, DEC_BUILTIN).is_some() {
                let b = self.index.deco_op0(id, DEC_BUILTIN)?;
                if SUBGROUP_BUILTINS.contains(&b) {
                    return Ok(true);
                }
            }
        }
        for x in &self.ins {
            if opc(x) == OP_MEMBER_DECORATE
                && at(x, 3, "subgroup_used", line!())? == DEC_BUILTIN
                && SUBGROUP_BUILTINS.contains(&at(x, 4, "subgroup_used", line!())?)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    // ---- Pass 1: strip_unused_caps
    pub fn strip_unused_caps(&mut self) -> Result<Vec<u32>, SpvError> {
        let mut f64 = false;
        for x in &self.ins {
            if opc(x) == OP_TYPE_FLOAT && at(x, 2, "strip_unused_caps", line!())? == 64 {
                f64 = true;
                break;
            }
        }
        let mut ilk = false;
        for x in &self.ins {
            let op = opc(x);
            if op == 5364 || op == 5365 {
                ilk = true;
                break;
            }
        }
        let mut drop = Vec::with_capacity(14);
        if !f64 {
            drop.push(10);
        }
        if !ilk {
            drop.extend_from_slice(&CAP_INTERLOCK);
        }
        if !self.subgroup_used()? {
            drop.extend_from_slice(&CAP_SUBGROUP);
        }
        let keep: Vec<u32> = drop
            .into_iter()
            .filter(|c| self.index.has_cap(*c))
            .collect();
        let ilk_drop = keep.iter().any(|c| CAP_INTERLOCK.contains(c));
        let mut out = Vec::with_capacity(self.ins.len());
        for x in self.ins.drain(..) {
            let op = opc(&x);
            if op == OP_CAPABILITY && keep.contains(&at(&x, 1, "strip_unused_caps", line!())?) {
                continue;
            }
            if op == OP_EXTENSION && ilk_drop && str_is(&x, 1, "SPV_EXT_fragment_shader_interlock")
            {
                continue;
            }
            if op == OP_EXECUTION_MODE
                && ilk_drop
                && INTERLOCK_MODES.contains(&at(&x, 2, "strip_unused_caps", line!())?)
            {
                continue;
            }
            out.push(x);
        }
        self.ins = out;
        self.reindex()?;
        Ok(keep)
    }

    // ---- Pass 2: formatless_storage_caps
    pub fn formatless_storage_caps(&mut self) -> Result<Vec<u32>, SpvError> {
        let mut imgs = FastSet::default();
        for &id in &self.index.ord_types {
            let x = &self.index.types[&id];
            if opc(x) == OP_TYPE_IMAGE
                && at(x, 7, "formatless_storage_caps", line!())? == 2
                && at(x, 8, "formatless_storage_caps", line!())? == 0
            {
                imgs.insert(id);
            }
        }
        if imgs.is_empty() {
            return Ok(Vec::new());
        }
        let mut typed = FastSet::default();
        for x in &self.ins {
            if opc(x) == OP_LOAD && imgs.contains(&at(x, 1, "formatless_storage_caps", line!())?) {
                typed.insert(at(x, 2, "formatless_storage_caps", line!())?);
            }
        }
        let mut r = false;
        let mut w = false;
        for x in &self.ins {
            let op = opc(x);
            if op == OP_IMAGE_READ && typed.contains(&at(x, 3, "formatless_storage_caps", line!())?)
            {
                r = true;
            } else if op == OP_IMAGE_WRITE
                && typed.contains(&at(x, 1, "formatless_storage_caps", line!())?)
            {
                w = true;
            }
        }
        if r && self.index.has_cap(55) {
            r = false;
        }
        if w && self.index.has_cap(56) {
            w = false;
        }
        if !r && !w {
            return Ok(Vec::new());
        }
        let at_pos = self.last_op(OP_CAPABILITY)? + 1;
        let mut added = Vec::new();
        if r {
            self.ins
                .insert(at_pos, vec![2u32 << 16 | u32::from(OP_CAPABILITY), 55]);
            added.push(55);
        }
        if w {
            self.ins
                .insert(at_pos, vec![2u32 << 16 | u32::from(OP_CAPABILITY), 56]);
            added.push(56);
        }
        self.reindex()?;
        Ok(added)
    }

    // ---- Pass 3: extended_format_caps
    pub fn extended_format_caps(&mut self) -> Result<Vec<u32>, SpvError> {
        if self.index.has_cap(49) {
            return Ok(Vec::new());
        }
        let mut any = false;
        for &id in &self.index.ord_types {
            let x = &self.index.types[&id];
            if opc(x) == OP_TYPE_IMAGE {
                let f = at(x, 8, "extended_format_caps", line!())?;
                if !BASE_IMAGE_FORMATS.contains(&f) && f < 40 {
                    any = true;
                    break;
                }
            }
        }
        if !any {
            return Ok(Vec::new());
        }
        let at_pos = self.last_op(OP_CAPABILITY)? + 1;
        self.ins
            .insert(at_pos, vec![2u32 << 16 | u32::from(OP_CAPABILITY), 49]);
        self.reindex()?;
        Ok(vec![49])
    }

    // ---- Pass 4: workgroup_plain_arrays
    pub fn workgroup_plain_arrays(&mut self) -> Result<usize, SpvError> {
        let mut done = 0usize;
        let mut made: FastMap<u32, u32> = FastMap::default();
        let vars: Vec<(u32, u32, u32)> = self
            .index
            .ord_vars
            .iter()
            .map(|&v| {
                let (ptr, sc) = self.index.vars[&v];
                (v, ptr, sc)
            })
            .collect();
        for (v, ptr, sc) in vars {
            if sc != SC_WORKGROUP {
                continue;
            }
            let (_, t) = self.pointee(ptr)?;
            if self.op_of(t) != Some(OP_TYPE_ARRAY)
                || self.index.deco_find(t, DEC_ARRAY_STRIDE).is_none()
            {
                continue;
            }
            let mut k = self
                .ins
                .iter()
                .position(|x| opc(x) == OP_VARIABLE && x.get(2).copied() == Some(v))
                .ok_or_else(|| {
                    SpvError::fallback("workgroup_plain_arrays", line!(), "OpVariable not found")
                })?;
            let p = if let Some(&existing) = made.get(&t) {
                existing
            } else {
                let arr = self.alloc_id()?;
                let p = self.alloc_id()?;
                let tt = &self.index.types[&t];
                let nn = if tt.len() > 4 {
                    2
                } else {
                    tt.len().saturating_sub(2)
                };
                let mut a_ins = Vec::with_capacity(2 + nn);
                a_ins.push(4u32 << 16 | u32::from(OP_TYPE_ARRAY));
                a_ins.push(arr);
                a_ins.extend_from_slice(&tt[2..2 + nn]);
                let p_ins = vec![4u32 << 16 | u32::from(OP_TYPE_POINTER), p, sc, arr];
                self.ins.splice(k..k, [a_ins, p_ins]);
                made.insert(t, p);
                k += 2;
                p
            };
            set_word(&mut self.ins[k], 1, p, "workgroup_plain_arrays", line!())?;
            done += 1;
        }
        if done > 0 {
            self.reindex()?;
        }
        Ok(done)
    }

    // ---- Pass 5: precise_minmax
    pub fn precise_minmax(&mut self) -> Result<usize, SpvError> {
        let mut glsl = Vec::new();
        for x in &self.ins {
            if opc(x) == OP_EXT_INST_IMPORT && str_is(x, 2, "GLSL.std.450") {
                glsl.push(at(x, 1, "precise_minmax", line!())?);
            }
        }
        let mut n = 0usize;
        for k in 0..self.ins.len() {
            if opc(&self.ins[k]) != OP_EXT_INST {
                continue;
            }
            let imp = at(&self.ins[k], 3, "precise_minmax", line!())?;
            if !glsl.contains(&imp) {
                continue;
            }
            let f = at(&self.ins[k], 4, "precise_minmax", line!())?;
            let to = match f {
                37 => 79,
                40 => 80,
                43 => 81,
                _ => continue,
            };
            let t = at(&self.ins[k], 1, "precise_minmax", line!())?;
            let sc = self.scalar_of(t)?;
            if self.op_of(t) != Some(OP_TYPE_INT) && self.op_of(sc) == Some(OP_TYPE_FLOAT) {
                self.ins[k][4] = to;
                n += 1;
            }
        }
        Ok(n)
    }

    // ---- Pass 6: txq_extra_components
    pub fn txq_extra_components(&mut self) -> Result<usize, SpvError> {
        let mut sizes: FastMap<u32, u32> = FastMap::default();
        for x in &self.ins {
            let op = opc(x);
            if (op == 103 || op == 104) && x.len() >= 4 {
                sizes.insert(x[2], x[1]);
            }
        }
        if sizes.is_empty() {
            return Ok(0);
        }
        let Some(i32_ty) = self.find_type(OP_TYPE_INT, &[32, 1]) else {
            return Ok(0);
        };
        let mut bad = Vec::new();
        for (k, x) in self.ins.iter().enumerate() {
            if opc(x) != OP_COMPOSITE_EXTRACT || x.len() != 5 || x[1] != i32_ty {
                continue;
            }
            let Some(&t) = sizes.get(&x[3]) else { continue };
            let dims = if self.op_of(t) == Some(OP_TYPE_VECTOR) {
                at(&self.index.types[&t], 3, "txq_extra_components", line!())?
            } else {
                1
            };
            if x[4] >= dims {
                bad.push(k);
            }
        }
        if bad.is_empty() {
            return Ok(0);
        }
        let prev_len = self.ins.len();
        let one = self.add_const(i32_ty, 1)?;
        let shift = self.ins.len() - prev_len;
        for &k in &bad {
            let x = &mut self.ins[k + shift];
            let ty = x[1];
            let res = x[2];
            *x = vec![4u32 << 16 | u32::from(OP_COPY_OBJECT), ty, res, one];
        }
        Ok(bad.len())
    }

    // ---- Pass 7: hmma_used
    pub fn hmma_used(&self) -> Result<i64, SpvError> {
        for x in &self.ins {
            if opc(x) != OP_FUNCTION {
                continue;
            }
            let f = at(x, 2, "hmma_used", line!())?;
            if let Some(nx) = self.index.names.get(&f)
                && str_is(nx, 2, "dmsh_hmma16816_f16")
            {
                return Err(SpvError::fallback(
                    "hmma_used",
                    line!(),
                    "dmsh_hmma16816_f16 requires Python lowering",
                ));
            }
        }
        Ok(0)
    }

    fn has_raw_helper(&self) -> Result<bool, SpvError> {
        let ent = self.entry_function()?;
        let mut in_helper = false;
        for x in &self.ins {
            let op = opc(x);
            if op == OP_FUNCTION {
                in_helper = at(x, 2, "has_raw_helper", line!())? != ent;
            } else if op == OP_CONVERT_U_TO_PTR && in_helper {
                return Ok(true);
            } else if op == OP_FUNCTION_END {
                in_helper = false;
            }
        }
        Ok(false)
    }

    fn lower_image_offsets(&mut self) -> Result<bool, SpvError> {
        let mut type_of: FastMap<u32, u32> = FastMap::default();
        for x in &self.ins {
            if x.len() >= 3 && self.index.types.contains_key(&x[1]) {
                type_of.insert(x[2], x[1]);
            }
        }
        let mut out = Vec::with_capacity(self.ins.len());
        let mut changed = false;
        let orig_ins = std::mem::take(&mut self.ins);
        for x in orig_ins {
            let op = opc(&x);
            if op == OP_IMAGE_FETCH && x.len() >= 6 {
                let mask = x[5];
                if (mask & 0x10) != 0 {
                    let off_idx = 6
                        + usize::from((mask & 1) != 0)
                        + usize::from((mask & 2) != 0)
                        + 2 * usize::from((mask & 4) != 0)
                        + usize::from((mask & 8) != 0);
                    let offset_id = at(&x, off_idx, "lower_image_offsets", line!())?;
                    let coord_id = at(&x, 4, "lower_image_offsets", line!())?;
                    let ct = type_of
                        .get(&coord_id)
                        .or_else(|| type_of.get(&offset_id))
                        .copied()
                        .ok_or_else(|| {
                            SpvError::fallback(
                                "lower_image_offsets",
                                line!(),
                                "missing coord/offset type",
                            )
                        })?;
                    let nc = self.alloc_id()?;
                    out.push(vec![
                        5u32 << 16 | u32::from(OP_IADD),
                        ct,
                        nc,
                        coord_id,
                        offset_id,
                    ]);
                    let nm = mask & !0x10;
                    let mut y = Vec::with_capacity(x.len() + 1);
                    y.extend_from_slice(&x[..4]);
                    y.push(nc);
                    if nm != 0 {
                        y.push(nm);
                        let mut cur = 6usize;
                        for (bit, cnt) in [
                            (1u32, 1usize),
                            (2, 1),
                            (4, 2),
                            (8, 1),
                            (0x10, 1),
                            (0x20, 1),
                            (0x40, 1),
                            (0x80, 1),
                        ] {
                            if (mask & bit) != 0 {
                                if bit != 0x10 {
                                    let end = (cur + cnt).min(x.len());
                                    if cur < end {
                                        y.extend_from_slice(&x[cur..end]);
                                    }
                                }
                                cur += cnt;
                            }
                        }
                    }
                    y[0] = ((y.len() as u32) << 16) | u32::from(op);
                    out.push(y);
                    changed = true;
                    continue;
                }
            }
            out.push(x);
        }
        self.ins = out;
        if changed {
            self.reindex()?;
        }
        for x in &self.ins {
            let op = opc(x);
            let mi = match op {
                87 | 88 => 5usize,
                89 | 90 => 6usize,
                _ => 0usize,
            };
            if mi != 0 && x.len() > mi && (x[mi] & 0x10) != 0 {
                return Err(SpvError::fallback(
                    "lower_image_offsets",
                    line!(),
                    "non-constant sample offset requires Python lowering",
                ));
            }
        }
        Ok(changed)
    }

    fn simplify_helpers(&mut self) -> Result<(), SpvError> {
        if self.has_raw_helper()? {
            return Err(SpvError::fallback(
                "simplify_helpers",
                line!(),
                "raw GlobalToStorage helper requires Python lowering",
            ));
        }
        let ent = self.entry_function()?;
        let fns: Vec<u32> = self
            .ins
            .iter()
            .filter(|x| opc(x) == OP_FUNCTION)
            .filter_map(|x| {
                let fid = x.get(2).copied()?;
                (fid != ent).then_some(fid)
            })
            .collect();

        // fid -> Vec<(param_idx, val_ty)>
        let mut ro_fns: FastMap<u32, Vec<(usize, u32)>> = FastMap::default();
        for f in fns {
            let (a, e) = self.function_range(f)?;
            let slice = &self.ins[a..=e];
            let mut k = 1usize;
            let mut params: Vec<(usize, u32, u32)> = Vec::new();
            while k < slice.len() && opc(&slice[k]) == OP_FUNCTION_PARAMETER {
                let pty = at(&slice[k], 1, "simplify_helpers", line!())?;
                let pid = at(&slice[k], 2, "simplify_helpers", line!())?;
                params.push((k, pty, pid));
                k += 1;
            }
            if params.is_empty() {
                continue;
            }
            let pids: FastSet<u32> = params.iter().map(|&(_, _, pid)| pid).collect();
            let mut bad: FastSet<u32> = FastSet::default();
            for x in &slice[k..] {
                if opc(x) == OP_LOAD && x.len() == 4 && pids.contains(&x[3]) {
                    continue;
                }
                for &w in &x[1..] {
                    if pids.contains(&w) {
                        bad.insert(w);
                    }
                }
            }
            let mut body = slice.to_vec();
            let mut ro: Vec<(usize, u32)> = Vec::new();
            let mut ro_pid: FastMap<u32, u32> = FastMap::default();
            let mut new_ptys: Vec<u32> = Vec::with_capacity(params.len());
            for (idx, (_, pty, pid)) in params.iter().enumerate() {
                if !bad.contains(pid)
                    && self.op_of(*pty) == Some(OP_TYPE_POINTER)
                    && at(&self.index.types[pty], 2, "simplify_helpers", line!())? == SC_FUNCTION
                {
                    let vty = at(&self.index.types[pty], 3, "simplify_helpers", line!())?;
                    ro.push((idx, vty));
                    ro_pid.insert(*pid, vty);
                    set_word(&mut body[idx + 1], 1, vty, "simplify_helpers", line!())?;
                    new_ptys.push(vty);
                } else {
                    new_ptys.push(*pty);
                }
            }
            if ro.is_empty() {
                continue;
            }
            let mut remap: FastMap<u32, u32> = FastMap::default();
            let mut out: Vec<Vec<u32>> = Vec::with_capacity(body.len());
            for mut x in body {
                if opc(&x) == OP_LOAD && x.len() == 4 && ro_pid.contains_key(&x[3]) {
                    remap.insert(x[2], x[3]);
                    continue;
                }
                if !remap.is_empty() {
                    remap_operands(&mut x, &remap);
                }
                out.push(x);
            }
            let ret_ty = at(&out[0], 1, "simplify_helpers", line!())?;
            let mut ops = Vec::with_capacity(1 + new_ptys.len());
            ops.push(ret_ty);
            ops.extend_from_slice(&new_ptys);
            let ft = self.add_type(OP_TYPE_FUNCTION, &ops)?;
            set_word(&mut out[0], 4, ft, "simplify_helpers", line!())?;
            let (a2, e2) = self.function_range(f)?;
            self.ins.splice(a2..=e2, out);
            ro_fns.insert(f, ro);
        }

        if !ro_fns.is_empty() {
            let mut out = Vec::with_capacity(self.ins.len());
            let orig = std::mem::take(&mut self.ins);
            for mut x in orig {
                if opc(&x) == OP_FUNCTION_CALL {
                    let callee = at(&x, 3, "simplify_helpers", line!())?;
                    if let Some(ro) = ro_fns.get(&callee) {
                        for &(idx, vty) in ro {
                            let arg = at(&x, 4 + idx, "simplify_helpers", line!())?;
                            let nr = self.alloc_id()?;
                            out.push(vec![4u32 << 16 | u32::from(OP_LOAD), vty, nr, arg]);
                            x[4 + idx] = nr;
                        }
                    }
                }
                out.push(x);
            }
            self.ins = out;
        }
        self.reindex()
    }

    fn promote_round(&mut self) -> Result<(), SpvError> {
        let fns: Vec<u32> = self
            .ins
            .iter()
            .filter(|x| opc(x) == OP_FUNCTION)
            .map(|x| at(x, 2, "promote", line!()))
            .collect::<Result<Vec<_>, _>>()?;
        for f in fns {
            loop {
                let (a, e) = self.function_range(f)?;
                let body = &self.ins[a..=e];
                let mut blk_of: FastMap<u32, usize> = FastMap::default();
                let mut nb = 0usize;
                for x in body {
                    if opc(x) == OP_LABEL {
                        let l = at(x, 1, "promote", line!())?;
                        if blk_of.contains_key(&l) {
                            return Err(SpvError::fallback("promote", line!(), "duplicate label"));
                        }
                        blk_of.insert(l, nb);
                        nb += 1;
                    }
                }
                let mut fvars: FastSet<u32> = FastSet::default();
                for x in body {
                    if opc(x) == OP_VARIABLE
                        && x.len() == 4
                        && x[3] == SC_FUNCTION
                        && !self.index.decos.contains_key(&x[2])
                    {
                        fvars.insert(x[2]);
                    }
                }
                if fvars.is_empty() || nb == 0 {
                    break;
                }
                let mut preds: Vec<Vec<usize>> = vec![Vec::new(); nb];
                let mut bad: FastSet<u32> = FastSet::default();
                let mut stores: FastMap<u32, (usize, usize, u32)> = FastMap::default();
                let mut loads: FastMap<u32, Vec<(usize, usize, u32)>> = FastMap::default();
                let mut cur_blk: Option<usize> = None;

                let add_pred = |lbl: u32,
                                cur: Option<usize>,
                                blk_of: &FastMap<u32, usize>,
                                preds: &mut Vec<Vec<usize>>|
                 -> Result<(), SpvError> {
                    let t = *blk_of
                        .get(&lbl)
                        .ok_or_else(|| SpvError::fallback("promote", line!(), "unknown label"))?;
                    let b = cur.ok_or_else(|| {
                        SpvError::fallback("promote", line!(), "branch before label")
                    })?;
                    if !preds[t].contains(&b) {
                        preds[t].push(b);
                    }
                    Ok(())
                };

                for (j, x) in body.iter().enumerate() {
                    let op = opc(x);
                    if op == OP_LABEL {
                        cur_blk = Some(blk_of[&x[1]]);
                    } else if op == OP_BRANCH {
                        add_pred(at(x, 1, "promote", line!())?, cur_blk, &blk_of, &mut preds)?;
                    } else if op == OP_BRANCH_CONDITIONAL {
                        add_pred(at(x, 2, "promote", line!())?, cur_blk, &blk_of, &mut preds)?;
                        add_pred(at(x, 3, "promote", line!())?, cur_blk, &blk_of, &mut preds)?;
                    } else if op == OP_SWITCH {
                        add_pred(at(x, 2, "promote", line!())?, cur_blk, &blk_of, &mut preds)?;
                        for i in (4..x.len()).step_by(2) {
                            add_pred(x[i], cur_blk, &blk_of, &mut preds)?;
                        }
                    }
                    if op == OP_VARIABLE && fvars.contains(&at(x, 2, "promote", line!())?) {
                        continue;
                    }
                    if op == OP_STORE
                        && x.len() == 3
                        && fvars.contains(&x[1])
                        && !fvars.contains(&x[2])
                    {
                        if let std::collections::hash_map::Entry::Vacant(ent) = stores.entry(x[1]) {
                            let b = cur_blk.ok_or_else(|| {
                                SpvError::fallback("promote", line!(), "store before label")
                            })?;
                            ent.insert((b, j, x[2]));
                        } else {
                            bad.insert(x[1]);
                        }
                        continue;
                    }
                    if op == OP_LOAD && x.len() == 4 && fvars.contains(&x[3]) {
                        let b = cur_blk.ok_or_else(|| {
                            SpvError::fallback("promote", line!(), "load before label")
                        })?;
                        loads.entry(x[3]).or_default().push((b, j, x[2]));
                        continue;
                    }
                    for &w in &x[1..] {
                        if fvars.contains(&w) {
                            bad.insert(w);
                        }
                    }
                }

                let dom = DomTree::compute(nb, &preds)?;
                let mut good: FastSet<u32> = FastSet::default();
                let mut remap: FastMap<u32, u32> = FastMap::default();
                for &v in &fvars {
                    if bad.contains(&v) {
                        continue;
                    }
                    let ls = loads.get(&v).map(Vec::as_slice).unwrap_or(&[]);
                    let Some(&(sblk, sidx, val)) = stores.get(&v) else {
                        if ls.is_empty() {
                            good.insert(v);
                        }
                        continue;
                    };
                    if ls.iter().all(|&(lblk, lidx, _)| {
                        dom.dominates(sblk, lblk) && (lblk != sblk || lidx > sidx)
                    }) {
                        good.insert(v);
                        for &(_, _, lres) in ls {
                            remap.insert(lres, val);
                        }
                    }
                }
                if good.is_empty() {
                    break;
                }
                let keys: Vec<u32> = remap.keys().copied().collect();
                for k in keys {
                    let mut v = remap[&k];
                    let mut guard = 0usize;
                    while let Some(&w) = remap.get(&v) {
                        v = w;
                        guard += 1;
                        if guard > 1_000_000 {
                            return Err(SpvError::fallback("promote", line!(), "remap cycle"));
                        }
                    }
                    remap.insert(k, v);
                }
                let body_owned = self.ins[a..=e].to_vec();
                let mut out = Vec::with_capacity(body_owned.len());
                for mut x in body_owned {
                    let op = opc(&x);
                    if op == OP_VARIABLE && good.contains(&at(&x, 2, "promote", line!())?) {
                        continue;
                    }
                    if op == OP_STORE && x.len() == 3 && good.contains(&x[1]) {
                        continue;
                    }
                    if op == OP_LOAD && x.len() == 4 && good.contains(&x[3]) {
                        continue;
                    }
                    if !remap.is_empty() {
                        remap_operands(&mut x, &remap);
                    }
                    out.push(x);
                }
                self.ins.splice(a..=e, out);
                self.ins.retain(|y| {
                    let op = opc(y);
                    !((op == OP_NAME || op == OP_DECORATE)
                        && y.get(1).is_some_and(|id| good.contains(id)))
                });
            }
        }
        self.reindex()
    }

    // ---- Pass 8: promote_locals
    pub fn promote_locals(&mut self) -> Result<(), SpvError> {
        let _ = self.lower_image_offsets()?;
        self.simplify_helpers()?;
        self.promote_round()?;
        self.simplify_helpers()?;
        self.promote_round()?;
        Ok(())
    }

    // ---- Pass 9: loop_pool_search
    pub fn loop_pool_search(&mut self) -> Result<usize, SpvError> {
        if self.has_raw_helper()? {
            return Err(SpvError::fallback(
                "loop_pool_search",
                line!(),
                "raw GlobalToStorage helper requires Python lowering",
            ));
        }
        Ok(0)
    }

    // ---- Pass 10: buffer_textures_split
    pub fn buffer_textures_split(&mut self) -> Result<usize, SpvError> {
        let mut imgs: FastSet<u32> = FastSet::default();
        for &id in &self.index.ord_types {
            let x = &self.index.types[&id];
            if opc(x) == OP_TYPE_IMAGE
                && at(x, 3, "buffer_textures_split", line!())? == 5
                && at(x, 7, "buffer_textures_split", line!())? == 1
            {
                imgs.insert(id);
            }
        }
        let mut si: FastMap<u32, u32> = FastMap::default();
        for &id in &self.index.ord_types {
            let x = &self.index.types[&id];
            if opc(x) == OP_TYPE_SAMPLED_IMAGE
                && imgs.contains(&at(x, 2, "buffer_textures_split", line!())?)
            {
                si.insert(id, x[2]);
            }
        }
        if si.is_empty() {
            return Ok(0);
        }
        let mut loaded: FastSet<u32> = FastSet::default();
        for x in &self.ins {
            let op = opc(x);
            if (op == OP_LOAD || op == OP_SAMPLED_IMAGE)
                && si.contains_key(&at(x, 1, "buffer_textures_split", line!())?)
            {
                loaded.insert(at(x, 2, "buffer_textures_split", line!())?);
            }
        }
        let mut body = false;
        for x in &self.ins {
            let op = opc(x);
            body = body || op == OP_FUNCTION;
            if !body
                || op == OP_LOAD
                || (op == OP_SAMPLED_IMAGE
                    && si.contains_key(&at(x, 1, "buffer_textures_split", line!())?))
                || (op == OP_IMAGE
                    && loaded.contains(&at(x, 3, "buffer_textures_split", line!())?)
                    && x.len() == 4)
            {
                continue;
            }
            let any = x.iter().skip(3).any(|w| loaded.contains(w));
            if (any && op != OP_STORE && op != OP_ACCESS_CHAIN && op != OP_IN_BOUNDS_ACCESS_CHAIN)
                || (op == OP_STORE && loaded.contains(&at(x, 2, "buffer_textures_split", line!())?))
            {
                return Ok(0);
            }
        }
        for k in 0..self.ins.len() {
            let op = opc(&self.ins[k]);
            if op == OP_TYPE_POINTER || op == OP_TYPE_ARRAY || op == OP_TYPE_RUNTIME_ARRAY {
                let idx = if op == OP_TYPE_POINTER { 3 } else { 2 };
                let cur = at(&self.ins[k], idx, "buffer_textures_split", line!())?;
                if let Some(&v) = si.get(&cur) {
                    self.ins[k][idx] = v;
                }
            } else if op == OP_LOAD {
                let cur = at(&self.ins[k], 1, "buffer_textures_split", line!())?;
                if let Some(&v) = si.get(&cur) {
                    self.ins[k][1] = v;
                }
            } else if op == OP_SAMPLED_IMAGE {
                let cur = at(&self.ins[k], 1, "buffer_textures_split", line!())?;
                if let Some(&v) = si.get(&cur) {
                    let r = at(&self.ins[k], 2, "buffer_textures_split", line!())?;
                    let img = at(&self.ins[k], 3, "buffer_textures_split", line!())?;
                    self.ins[k] = vec![4u32 << 16 | u32::from(OP_COPY_OBJECT), v, r, img];
                }
            } else if op == OP_IMAGE {
                let src = at(&self.ins[k], 3, "buffer_textures_split", line!())?;
                if loaded.contains(&src) {
                    self.ins[k][0] = 4u32 << 16 | u32::from(OP_COPY_OBJECT);
                }
            }
        }
        let mut used: FastSet<u32> = FastSet::default();
        for x in &self.ins {
            let op = opc(x);
            if op == OP_NAME || op == OP_DECORATE {
                continue;
            }
            let start = if (19..=39).contains(&op) { 2 } else { 1 };
            for &w in &x[start.min(x.len())..] {
                used.insert(w);
            }
        }
        let n = si.len();
        self.ins.retain(|x| {
            !(opc(x) == OP_TYPE_SAMPLED_IMAGE && si.contains_key(&x[1]) && !used.contains(&x[1]))
        });
        self.reindex()?;
        Ok(n)
    }

    // ---- Pass 11: nonuniform_arrays
    pub fn nonuniform_arrays(&mut self) -> Result<usize, SpvError> {
        let mut arrays: FastSet<u32> = FastSet::default();
        for &v in &self.index.ord_vars {
            let (ptr, sc) = self.index.vars[&v];
            if sc != SC_UNIFORM_CONSTANT {
                continue;
            }
            let (_, t) = self.pointee(ptr)?;
            let (el, _) = self.strip_arrays(t)?;
            let ot = self.op_of(t);
            let oe = self.op_of(el);
            if matches!(ot, Some(OP_TYPE_ARRAY | OP_TYPE_RUNTIME_ARRAY))
                && matches!(
                    oe,
                    Some(OP_TYPE_IMAGE | OP_TYPE_SAMPLER | OP_TYPE_SAMPLED_IMAGE)
                )
            {
                arrays.insert(v);
            }
        }
        let mut marked: FastSet<u32> = FastSet::default();
        let mut storage = false;
        for x in &self.ins {
            let op = opc(x);
            if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
                && arrays.contains(&at(x, 3, "nonuniform_arrays", line!())?)
            {
                let dyn_idx = x
                    .iter()
                    .skip(4)
                    .any(|id| !self.index.consts.contains_key(id));
                if dyn_idx {
                    marked.insert(at(x, 2, "nonuniform_arrays", line!())?);
                    let pv = x[3];
                    let (ptr, _) = *self.index.vars.get(&pv).ok_or_else(|| {
                        SpvError::fallback("nonuniform_arrays", line!(), "missing array var")
                    })?;
                    let (_, t) = self.pointee(ptr)?;
                    let (el, _) = self.strip_arrays(t)?;
                    if self.op_of(el) == Some(OP_TYPE_IMAGE)
                        && at(&self.index.types[&el], 7, "nonuniform_arrays", line!())? == 2
                    {
                        storage = true;
                    }
                    continue;
                }
            }
            if matches!(op, OP_LOAD | OP_COPY_OBJECT | OP_IMAGE)
                && marked.contains(&at(x, 3, "nonuniform_arrays", line!())?)
            {
                marked.insert(at(x, 2, "nonuniform_arrays", line!())?);
            } else if op == OP_SAMPLED_IMAGE
                && (marked.contains(&at(x, 3, "nonuniform_arrays", line!())?)
                    || marked.contains(&at(x, 4, "nonuniform_arrays", line!())?))
            {
                marked.insert(at(x, 2, "nonuniform_arrays", line!())?);
            }
        }
        let mut mk_list: Vec<u32> = marked
            .into_iter()
            .filter(|&id| self.index.deco_find(id, DEC_NON_UNIFORM).is_none())
            .collect();
        if mk_list.is_empty() {
            return Ok(0);
        }
        mk_list.sort_unstable();
        let want = if storage {
            &[5301u32, 5307, 5309][..]
        } else {
            &[5301u32, 5307][..]
        };
        let caps: Vec<Vec<u32>> = want
            .iter()
            .filter(|&&c| !self.index.has_cap(c))
            .map(|&c| vec![2u32 << 16 | u32::from(OP_CAPABILITY), c])
            .collect();
        let k = self.last_op(OP_CAPABILITY)? + 1;
        let ncaps = caps.len();
        self.ins.splice(k..k, caps);
        let have_ext = self
            .index
            .exts
            .iter()
            .any(|e| str_is(e, 1, "SPV_EXT_descriptor_indexing"));
        if self.header[1] < 0x10500 && !have_ext {
            let w = lit_string("SPV_EXT_descriptor_indexing");
            let mut ext_ins = Vec::with_capacity(1 + w.len());
            ext_ins.push(((1 + w.len()) as u32) << 16 | u32::from(OP_EXTENSION));
            ext_ins.extend(w);
            self.ins.insert(k + ncaps, ext_ins);
        }
        let d = self
            .ins
            .iter()
            .rposition(|x| {
                matches!(
                    opc(x),
                    OP_DECORATE
                        | OP_MEMBER_DECORATE
                        | OP_NAME
                        | 6
                        | 7
                        | 3
                        | 4
                        | OP_EXTENSION
                        | OP_CAPABILITY
                        | OP_EXT_INST_IMPORT
                        | OP_MEMORY_MODEL
                        | OP_ENTRY_POINT
                        | OP_EXECUTION_MODE
                )
            })
            .ok_or_else(|| {
                SpvError::fallback("nonuniform_arrays", line!(), "missing header anchor")
            })?;
        let decs: Vec<Vec<u32>> = mk_list
            .iter()
            .map(|&id| vec![3u32 << 16 | u32::from(OP_DECORATE), id, DEC_NON_UNIFORM])
            .collect();
        let n = mk_list.len();
        self.ins.splice(d + 1..d + 1, decs);
        self.reindex()?;
        Ok(n)
    }

    // ---- Pass 12: resources
    pub fn resources(&self) -> Result<Vec<ResourceInfo>, SpvError> {
        let mut out = Vec::new();
        for &vid in &self.index.ord_vars {
            let (ptr, sc) = self.index.vars[&vid];
            if self.index.deco_find(vid, DEC_BINDING).is_none() {
                continue;
            }
            let (_, t) = self.pointee(ptr)?;
            let (elem, count) = self.strip_arrays(t)?;
            let set = if self.index.deco_find(vid, DEC_SET).is_some() {
                self.index.deco_op0(vid, DEC_SET)?
            } else {
                0
            };
            let binding = self.index.deco_op0(vid, DEC_BINDING)?;
            let eop = self.op_of(elem);
            let mut dim_info: Option<DimInfo> = None;
            let desc = if sc == SC_UNIFORM && eop == Some(OP_TYPE_STRUCT) {
                if self.index.deco_find(elem, DEC_BUFFER_BLOCK).is_some() {
                    VK_STORAGE_BUFFER
                } else {
                    VK_UNIFORM_BUFFER
                }
            } else if sc == SC_STORAGE_BUFFER {
                VK_STORAGE_BUFFER
            } else if sc == SC_UNIFORM_CONSTANT {
                if eop == Some(OP_TYPE_SAMPLER) {
                    VK_SAMPLER
                } else {
                    let img = if eop == Some(OP_TYPE_SAMPLED_IMAGE) {
                        at(&self.index.types[&elem], 2, "resources", line!())?
                    } else {
                        elem
                    };
                    if self.op_of(img) != Some(OP_TYPE_IMAGE) {
                        return Err(SpvError::fallback(
                            "resources",
                            line!(),
                            "resource is not an image, sampler or block",
                        ));
                    }
                    let x = &self.index.types[&img];
                    if x.len() < 8 {
                        return Err(SpvError::fallback(
                            "resources",
                            line!(),
                            "short OpTypeImage",
                        ));
                    }
                    let sampled_t = x[2];
                    let dim = x[3];
                    let depth = x[4];
                    let arrayed = x[5];
                    let ms = x[6];
                    let sampled = x[7];
                    dim_info = Some(DimInfo {
                        dim,
                        depth: depth == 1,
                        array: arrayed != 0,
                        ms: ms != 0,
                        sampled_int_type: self.int_type(sampled_t),
                    });
                    if eop == Some(OP_TYPE_SAMPLED_IMAGE) {
                        VK_COMBINED
                    } else if sampled == 2 {
                        if dim == 5 {
                            VK_STORAGE_TEXEL
                        } else {
                            VK_STORAGE_IMAGE
                        }
                    } else if dim == 5 {
                        VK_UNIFORM_TEXEL
                    } else {
                        VK_SAMPLED_IMAGE
                    }
                }
            } else {
                return Err(SpvError::fallback(
                    "resources",
                    line!(),
                    "unsupported storage class",
                ));
            };
            let name_words = self.index.names.get(&vid).cloned();
            let name = name_words
                .as_ref()
                .map(|nw| string_at(nw, 2).0)
                .unwrap_or_default();
            out.push(ResourceInfo {
                id: vid,
                name,
                name_words,
                set,
                binding,
                count,
                desc,
                dim: dim_info,
            });
        }
        Ok(out)
    }

    // ---- Pass 13: set_binding
    pub fn set_binding(&mut self, vid: u32, set: u32, binding: u32) -> Result<(), SpvError> {
        for k in 0..self.ins.len() {
            if opc(&self.ins[k]) == OP_DECORATE
                && at(&self.ins[k], 1, "set_binding", line!())? == vid
            {
                let d = at(&self.ins[k], 2, "set_binding", line!())?;
                if d == DEC_SET {
                    set_word(&mut self.ins[k], 3, set, "set_binding", line!())?;
                } else if d == DEC_BINDING {
                    set_word(&mut self.ins[k], 3, binding, "set_binding", line!())?;
                }
            }
        }
        self.index.deco_touch(vid);
        if self.index.deco_find(vid, DEC_SET).is_none() {
            let at_pos = self
                .ins
                .iter()
                .position(|y| opc(y) == OP_DECORATE && y.get(1).copied() == Some(vid))
                .ok_or_else(|| {
                    SpvError::fallback("set_binding", line!(), "missing OpDecorate for vid")
                })?;
            self.ins.insert(
                at_pos,
                vec![4u32 << 16 | u32::from(OP_DECORATE), vid, DEC_SET, set],
            );
        }
        self.index.deco_set(vid, DEC_SET, &[set]);
        self.index.deco_set(vid, DEC_BINDING, &[binding]);
        Ok(())
    }

    // ---- Pass 14: image_atomic
    pub fn image_atomic(&self, vid: u32) -> Result<bool, SpvError> {
        for x in &self.ins {
            if opc(x) == OP_IMAGE_TEXEL_POINTER && at(x, 3, "image_atomic", line!())? == vid {
                return Ok(true);
            }
        }
        let mut ch: FastSet<u32> = FastSet::default();
        for y in &self.ins {
            let op = opc(y);
            if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
                && at(y, 3, "image_atomic", line!())? == vid
            {
                ch.insert(at(y, 2, "image_atomic", line!())?);
            }
        }
        for x in &self.ins {
            if opc(x) == OP_IMAGE_TEXEL_POINTER && ch.contains(&at(x, 3, "image_atomic", line!())?)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    // ---- Pass 15: image_writes
    pub fn image_writes(&self, vid: u32) -> Result<bool, SpvError> {
        let mut loads: FastSet<u32> = FastSet::default();
        for x in &self.ins {
            if opc(x) == OP_LOAD && at(x, 3, "image_writes", line!())? == vid {
                loads.insert(at(x, 2, "image_writes", line!())?);
            }
        }
        for x in &self.ins {
            if opc(x) == OP_IMAGE_WRITE && loads.contains(&at(x, 1, "image_writes", line!())?) {
                return Ok(true);
            }
        }
        self.image_atomic(vid)
    }

    // ---- Pass 16: cache_raw_loads
    pub fn cache_raw_loads(&mut self, ntables: usize) -> Result<usize, SpvError> {
        self.cache_raw_loads_mode(ntables, 1)
    }

    pub fn cache_raw_loads_mode(&mut self, ntables: usize, mode: i64) -> Result<usize, SpvError> {
        if ntables == 0 || mode == 0 {
            return Ok(0);
        }
        if self.has_raw_helper()? {
            return Err(SpvError::fallback(
                "cache_raw_loads",
                line!(),
                "raw GlobalToStorage helper requires table IDs",
            ));
        }
        Ok(0)
    }

    pub fn cache_raw_loads_tables(&mut self, tables: &[u32]) -> Result<usize, SpvError> {
        if tables.is_empty() {
            return Ok(0);
        }
        let table_set: FastSet<u32> = tables.iter().copied().collect();
        let ent = self.entry_function()?;
        let fns: Vec<u32> = self
            .ins
            .iter()
            .filter(|x| opc(x) == OP_FUNCTION && x.len() > 2)
            .map(|x| x[2])
            .collect();

        let mut helpers: Vec<(u32, RawLoadHelper)> = Vec::new();
        let mut helper_ids: FastSet<u32> = FastSet::default();
        for &f in &fns {
            if f == ent {
                continue;
            }
            if let Some(h) = self.raw_load_helper(f, &table_set)? {
                helper_ids.insert(f);
                helpers.push((f, h));
            }
        }
        if helpers.is_empty() {
            return Ok(0);
        }

        // Collect runs of calls: one block, consecutive calls of one helper, nothing between
        // them that writes or orders memory, addresses (H:B) + c, c + 4, ... (no carry out of c).
        let mut runs: Vec<(u32, Vec<RunCall>)> = Vec::new();
        for &f in &fns {
            if helper_ids.contains(&f) {
                continue;
            }
            let (a, e) = self.function_range(f)?;
            let body = &self.ins[a..=e];
            let defs = body_defs(body);
            let mut cur: Vec<RunCall> = Vec::new();
            for (k, x) in body.iter().enumerate() {
                let op = opc(x);
                if op == OP_FUNCTION_CALL && x.len() == 6 && helper_ids.contains(&x[3]) {
                    let ad = self.run_addr(body, &defs, x[4], x[5]);
                    let joins = if let (Some(last), Some(cur_ad)) = (cur.last(), ad) {
                        last.addr.is_some_and(|la| {
                            x[3] == last.callee
                                && cur_ad.0 == la.0
                                && cur_ad.1 == la.1
                                && la.2.checked_add(4) == Some(cur_ad.2)
                        }) && cur.len() < GMEM_RUN_WORDS
                    } else {
                        false
                    };
                    if joins {
                        cur.push(RunCall {
                            k,
                            callee: x[3],
                            addr: ad,
                        });
                        continue;
                    }
                    if !cur.is_empty() {
                        runs.push((f, std::mem::take(&mut cur)));
                    }
                    cur.push(RunCall {
                        k,
                        callee: x[3],
                        addr: ad,
                    });
                    continue;
                }
                let is_nonlocal_store = op == OP_STORE
                    && x.len() > 1
                    && !matches!(
                        store_class_in(self, body, &defs, x[1]),
                        Some(SC_FUNCTION | SC_PRIVATE)
                    );
                if (op == OP_LABEL
                    || is_run_breaker(op)
                    || op == OP_FUNCTION_CALL
                    || is_nonlocal_store)
                    && !cur.is_empty()
                {
                    runs.push((f, std::mem::take(&mut cur)));
                }
            }
            if !cur.is_empty() {
                runs.push((f, cur));
            }
        }
        let total_calls: usize = runs.iter().map(|(_, c)| c.len()).sum();
        if total_calls < GMEM_CACHE_MIN_CALLS {
            return Ok(0);
        }

        // Declarations matching vk_android_spv.py order.
        let bty = self.add_type(OP_TYPE_BOOL, &[])?;
        let u32_ty = self.add_type(OP_TYPE_INT, &[32, 0])?;
        let v2 = self.add_type(OP_TYPE_VECTOR, &[u32_ty, 2])?;
        let v4 = self.add_type(OP_TYPE_VECTOR, &[u32_ty, 4])?;
        let u64_ty = self.add_type(OP_TYPE_INT, &[64, 0])?;
        let ppriv = self.add_type(OP_TYPE_POINTER, &[SC_PRIVATE, u32_ty])?;

        let mut u_consts: FastMap<u32, u32> = FastMap::default();
        for v in [0u32, 1, 4, 11, 13, 21, 256, 8191, 0xffff_ffff] {
            u_consts.insert(v, self.add_const(u32_ty, v)?);
        }
        for k in 1..GMEM_RUN_WORDS {
            let v = (4 * k) as u32;
            u_consts.insert(v, self.add_const(u32_ty, v)?);
        }
        let z4 = self.alloc_id()?;
        self.insert_decl(vec![(3u32 << 16) | u32::from(OP_CONSTANT_NULL), v4, z4])?;

        let mut caches: FastMap<u32, [u32; 6]> = FastMap::default();
        let mut new_globals: Vec<u32> = Vec::new();
        for (_, h) in &helpers {
            if caches.contains_key(&h.table) {
                continue;
            }
            let mut cv = [0u32; 6];
            for (k, slot) in cv.iter_mut().enumerate() {
                let id = self.alloc_id()?;
                let init = if k < 2 {
                    u_consts[&0xffff_ffff]
                } else {
                    u_consts[&0]
                };
                self.insert_decl(vec![
                    (5u32 << 16) | u32::from(OP_VARIABLE),
                    ppriv,
                    id,
                    SC_PRIVATE,
                    init,
                ])?;
                *slot = id;
                new_globals.push(id);
            }
            caches.insert(h.table, cv);
        }
        if self.header[1] >= 0x10400 && !new_globals.is_empty() {
            let mut last_ep: Option<usize> = None;
            for (i, ins) in self.ins.iter_mut().enumerate() {
                if opc(ins) == OP_ENTRY_POINT {
                    ins.extend_from_slice(&new_globals);
                    let new_len = ins.len() as u32;
                    ins[0] = (new_len << 16) | u32::from(OP_ENTRY_POINT);
                    last_ep = Some(i);
                }
            }
            if let Some(i) = last_ep {
                self.index.entry = Some(self.ins[i].clone());
            }
        }

        let types = CachedLoadTypes {
            bty,
            u32_ty,
            v2,
            v4,
            u64_ty,
            z4,
            u_consts,
        };
        let mut gfns: FastMap<(u32, usize), u32> = FastMap::default();
        for (f, h) in &helpers {
            let mut lens: Vec<usize> = runs
                .iter()
                .filter(|(_, c)| c[0].callee == *f)
                .map(|(_, c)| c.len())
                .collect();
            lens.sort_unstable();
            lens.dedup();
            for n in lens {
                let cache = caches[&h.table];
                let fid = self.emit_cached_load_fn(h, n, cache, &types)?;
                gfns.insert((*f, n), fid);
            }
        }

        // Rewrite call sites.
        let mut done = 0usize;
        for &f in &fns {
            if helper_ids.contains(&f) {
                continue;
            }
            let mine: Vec<&[RunCall]> = runs
                .iter()
                .filter(|(g, _)| *g == f)
                .map(|(_, c)| c.as_slice())
                .collect();
            if mine.is_empty() {
                continue;
            }
            let (a, e) = self.function_range(f)?;
            let body: Vec<Vec<u32>> = self.ins[a..=e].to_vec();
            let mut rep: FastMap<usize, Vec<Vec<u32>>> = FastMap::default();
            let mut fn_done = 0usize;
            for c in mine {
                let k0 = c[0].k;
                let callee = c[0].callee;
                let n = c.len();
                let r = self.alloc_id()?;
                let mut new_ins = Vec::with_capacity(1 + 2 * n);
                new_ins.push(vec![
                    (6u32 << 16) | u32::from(OP_FUNCTION_CALL),
                    v4,
                    r,
                    gfns[&(callee, n)],
                    body[k0][4],
                    body[k0][5],
                ]);
                for (j, rc) in c.iter().enumerate() {
                    let orig = &body[rc.k];
                    let w = self.alloc_id()?;
                    new_ins.push(vec![
                        (5u32 << 16) | u32::from(OP_COMPOSITE_EXTRACT),
                        u32_ty,
                        w,
                        r,
                        j as u32,
                    ]);
                    let cast_op = if orig[1] == u32_ty {
                        OP_COPY_OBJECT
                    } else {
                        OP_BITCAST
                    };
                    new_ins.push(vec![(4u32 << 16) | u32::from(cast_op), orig[1], orig[2], w]);
                }
                rep.insert(k0, new_ins);
                for rc in &c[1..] {
                    rep.insert(rc.k, Vec::new());
                }
                fn_done += n;
            }
            done += fn_done;
            let mut out = Vec::with_capacity(body.len() + fn_done * 2);
            for (k, x) in body.into_iter().enumerate() {
                if let Some(repl) = rep.remove(&k) {
                    out.extend(repl);
                } else {
                    out.push(x);
                }
            }
            self.ins.splice(a..=e, out);
        }

        // Remove helpers with no remaining callers (and their OpName / OpDecorate).
        let called: FastSet<u32> = self
            .ins
            .iter()
            .filter(|x| opc(x) == OP_FUNCTION_CALL && x.len() > 3)
            .map(|x| x[3])
            .collect();
        for (f, _) in &helpers {
            if called.contains(f) {
                continue;
            }
            let (a, e) = self.function_range(*f)?;
            let mut gone: FastSet<u32> = FastSet::default();
            for x in &self.ins[a..=e] {
                let op = opc(x);
                if op == OP_LABEL && x.len() > 1 {
                    gone.insert(x[1]);
                } else if !no_result_op(op) && x.len() > 2 {
                    gone.insert(x[2]);
                }
            }
            self.ins.drain(a..=e);
            self.ins.retain(|y| {
                !matches!(opc(y), OP_NAME | OP_DECORATE) || y.len() <= 1 || !gone.contains(&y[1])
            });
        }

        self.reindex()?;
        Ok(done)
    }

    fn raw_load_helper(
        &self,
        f: u32,
        tables: &FastSet<u32>,
    ) -> Result<Option<RawLoadHelper>, SpvError> {
        let (a, e) = self.function_range(f)?;
        let body = &self.ins[a..=e];
        if body.len() < 4 {
            return Ok(None);
        }
        let rty = body[0][1];
        let params: Vec<&[u32]> = body[1..3]
            .iter()
            .filter(|x| opc(x) == OP_FUNCTION_PARAMETER)
            .map(Vec::as_slice)
            .collect();
        if params.len() != 2
            || params.iter().any(|x| x.len() < 2)
            || opc(&body[3]) == OP_FUNCTION_PARAMETER
        {
            return Ok(None);
        }
        for t in [rty, params[0][1], params[1][1]] {
            if self.int_type(t).map(|(w, _)| w) != Some(32) {
                return Ok(None);
            }
        }
        let cu: Vec<&[u32]> = body
            .iter()
            .filter(|x| opc(x) == OP_CONVERT_U_TO_PTR)
            .map(Vec::as_slice)
            .collect();
        if cu.len() != 1 || cu[0].len() < 3 {
            return Ok(None);
        }
        let cu_ins = cu[0];
        let pptr = cu_ins[1];
        if self.op_of(pptr) != Some(OP_TYPE_POINTER) {
            return Ok(None);
        }
        let (sc, mut pt) = self.pointee(pptr)?;
        if sc != SC_PHYSICAL_STORAGE_BUFFER {
            return Ok(None);
        }
        let mut ptr = cu_ins[2];
        let mut member: Option<(u32, u32)> = None;
        if self.op_of(pt) == Some(OP_TYPE_STRUCT) {
            let uses: Vec<&[u32]> = body
                .iter()
                .filter(|x| x[1..].contains(&ptr) && x.as_slice() != cu_ins)
                .map(Vec::as_slice)
                .collect();
            if uses.len() != 1
                || opc(uses[0]) != OP_ACCESS_CHAIN
                || uses[0].len() != 5
                || uses[0][3] != ptr
                || !self.is_const_zero(uses[0][4])
            {
                return Ok(None);
            }
            let u = uses[0];
            if self.op_of(u[1]) != Some(OP_TYPE_POINTER) {
                return Ok(None);
            }
            member = Some((u[1], u[4]));
            ptr = u[2];
            pt = self.pointee(u[1])?.1;
        }
        if self.int_type(pt).map(|(w, _)| w) != Some(32) {
            return Ok(None);
        }
        let uses: Vec<&[u32]> = body
            .iter()
            .filter(|x| x[1..].contains(&ptr) && x.get(2).copied() != Some(ptr))
            .map(Vec::as_slice)
            .collect();
        if uses.len() != 1 || opc(uses[0]) != OP_LOAD || uses[0].len() < 4 || uses[0][3] != ptr {
            return Ok(None);
        }
        let load = uses[0];
        let defs = body_defs(body);
        for x in body {
            let op = opc(x);
            let bad_store = op == OP_STORE
                && x.len() > 1
                && !matches!(
                    store_class_in(self, body, &defs, x[1]),
                    Some(SC_FUNCTION | SC_PRIVATE)
                );
            if is_run_breaker(op) || op == OP_FUNCTION_CALL || bad_store {
                return Ok(None);
            }
        }
        let chains: Vec<&[u32]> = body
            .iter()
            .filter(|x| opc(x) == OP_ACCESS_CHAIN && x.len() > 3 && tables.contains(&x[3]))
            .map(Vec::as_slice)
            .collect();
        if chains.is_empty() {
            return Ok(None);
        }
        let table = chains[0][3];
        if chains
            .iter()
            .any(|x| x[3] != table || x.len() != 6 || !self.is_const_zero(x[4]))
        {
            return Ok(None);
        }
        let tptr = chains[0][1];
        if self.op_of(tptr) != Some(OP_TYPE_POINTER) {
            return Ok(None);
        }
        let (tsc, telem) = self.pointee(tptr)?;
        if !matches!(tsc, SC_UNIFORM | SC_STORAGE_BUFFER)
            || self.int_type(telem).map(|(w, _)| w) != Some(32)
        {
            return Ok(None);
        }
        let Some(idx_const) = self.index.consts.get(&chains[0][4]) else {
            return Ok(None);
        };
        if idx_const.len() < 2 {
            return Ok(None);
        }
        let ity = idx_const[1];
        if self.int_type(ity).map(|(w, _)| w) != Some(32) {
            return Ok(None);
        }
        let rets: Vec<u32> = body
            .iter()
            .filter(|x| opc(x) == OP_RETURN_VALUE && x.len() > 1)
            .map(|x| x[1])
            .collect();
        if rets.is_empty() {
            return Ok(None);
        }
        let mut saw_load = false;
        for &v in &rets {
            let rv = bits_root(body, &defs, v);
            if rv == load[2] {
                saw_load = true;
            } else if !self.is_const_or_null_zero(a, v) {
                return Ok(None);
            }
        }
        if !saw_load {
            return Ok(None);
        }
        Ok(Some(RawLoadHelper {
            lo: params[0][1],
            hi: params[1][1],
            table,
            tptr,
            telem,
            ity,
            word: pt,
            pptr,
            member,
            mem: load[4..].to_vec(),
        }))
    }

    fn is_const_zero(&self, id: u32) -> bool {
        matches!(self.index.consts.get(&id), Some(c) if c.len() == 4 && c[3] == 0)
    }

    fn is_const_or_null_zero(&self, decl_end: usize, id: u32) -> bool {
        if self.is_const_zero(id) {
            return true;
        }
        self.ins[..decl_end]
            .iter()
            .any(|y| opc(y) == OP_CONSTANT_NULL && y.len() > 2 && y[2] == id)
    }

    fn cval_of(&self, body: &[Vec<u32>], defs: &FastMap<u32, usize>, v: u32) -> Option<u32> {
        let r = bits_root(body, defs, v);
        self.index
            .consts
            .get(&r)
            .filter(|c| c.len() == 4)
            .map(|c| c[3])
    }

    fn run_addr(
        &self,
        body: &[Vec<u32>],
        defs: &FastMap<u32, usize>,
        lo: u32,
        hi: u32,
    ) -> Option<(u32, u32, u32)> {
        let rlo = bits_root(body, defs, lo);
        let rhi = bits_root(body, defs, hi);
        if let Some(&idx) = defs.get(&rlo) {
            let x = &body[idx];
            if opc(x) == OP_IADD && x.len() >= 5 {
                let c3 = self.cval_of(body, defs, x[3]);
                let c4 = self.cval_of(body, defs, x[4]);
                if c3.is_some() != c4.is_some() {
                    let (b, c) = if let Some(cv) = c3 {
                        (bits_root(body, defs, x[4]), cv)
                    } else {
                        (bits_root(body, defs, x[3]), c4.unwrap())
                    };
                    if let Some(&yidx) = defs.get(&rhi) {
                        let y = &body[yidx];
                        if opc(y) == OP_IADD && y.len() >= 5 {
                            for (h, s_id) in [(y[3], y[4]), (y[4], y[3])] {
                                let rs = bits_root(body, defs, s_id);
                                let Some(&sidx) = defs.get(&rs) else {
                                    continue;
                                };
                                let s = &body[sidx];
                                if opc(s) != OP_SELECT
                                    || s.len() < 6
                                    || self.cval_of(body, defs, s[4]) != Some(1)
                                    || self.cval_of(body, defs, s[5]) != Some(0)
                                {
                                    continue;
                                }
                                let rlt = bits_root(body, defs, s[3]);
                                if let Some(&ltidx) = defs.get(&rlt) {
                                    let lt = &body[ltidx];
                                    if opc(lt) == OP_ULESS_THAN
                                        && lt.len() >= 5
                                        && bits_root(body, defs, lt[3]) == rlo
                                        && bits_root(body, defs, lt[4]) == b
                                    {
                                        return Some((b, bits_root(body, defs, h), c));
                                    }
                                }
                            }
                            return None;
                        }
                    }
                    return if c == 0 { Some((b, rhi, 0)) } else { None };
                }
            }
        }
        Some((rlo, rhi, 0))
    }

    fn emit_cached_load_fn(
        &mut self,
        h: &RawLoadHelper,
        n: usize,
        cache: [u32; 6],
        t: &CachedLoadTypes,
    ) -> Result<u32, SpvError> {
        let mut ic = [0u32; 10];
        let ivals = [0u32, 1, 2, 3, 4, 5, 6, 7, 8, 4096];
        for (slot, &v) in ic.iter_mut().zip(&ivals) {
            *slot = self.add_const(h.ity, v)?;
        }
        let mut ins: Vec<Vec<u32>> = Vec::new();
        let emit_op = |ins: &mut Vec<Vec<u32>>, o: u16, w: &[u32]| {
            let mut v = Vec::with_capacity(w.len() + 1);
            v.push((((w.len() + 1) as u32) << 16) | u32::from(o));
            v.extend_from_slice(w);
            ins.push(v);
        };
        let emit_val = |m: &mut SpvModule,
                        ins: &mut Vec<Vec<u32>>,
                        o: u16,
                        ty: u32,
                        w: &[u32]|
         -> Result<u32, SpvError> {
            let r = m.alloc_id()?;
            let mut v = Vec::with_capacity(w.len() + 3);
            v.push((((w.len() + 3) as u32) << 16) | u32::from(o));
            v.push(ty);
            v.push(r);
            v.extend_from_slice(w);
            ins.push(v);
            Ok(r)
        };
        let emit_cast = |m: &mut SpvModule,
                         ins: &mut Vec<Vec<u32>>,
                         v: u32,
                         frm: u32,
                         to: u32|
         -> Result<u32, SpvError> {
            if frm == to {
                Ok(v)
            } else {
                emit_val(m, ins, OP_BITCAST, to, &[v])
            }
        };
        let emit_word = |m: &mut SpvModule,
                         ins: &mut Vec<Vec<u32>>,
                         idx_i: u32,
                         w: usize|
         -> Result<u32, SpvError> {
            let mul = emit_val(m, ins, OP_IMUL, h.ity, &[idx_i, ic[8]])?;
            let off = emit_val(m, ins, OP_IADD, h.ity, &[mul, ic[w]])?;
            let p = emit_val(m, ins, OP_ACCESS_CHAIN, h.tptr, &[h.table, ic[0], off])?;
            let ld = emit_val(m, ins, OP_LOAD, h.telem, &[p])?;
            emit_cast(m, ins, ld, h.telem, t.u32_ty)
        };
        let emit_lt = |m: &mut SpvModule,
                       ins: &mut Vec<Vec<u32>>,
                       ahi: u32,
                       alo: u32,
                       bhi: u32,
                       blo: u32,
                       eq: bool|
         -> Result<u32, SpvError> {
            let t1 = emit_val(m, ins, OP_ULESS_THAN, t.bty, &[ahi, bhi])?;
            let t2 = emit_val(m, ins, OP_IEQUAL, t.bty, &[ahi, bhi])?;
            let lop = if eq {
                OP_ULESS_THAN_EQUAL
            } else {
                OP_ULESS_THAN
            };
            let t3 = emit_val(m, ins, lop, t.bty, &[alo, blo])?;
            let t4 = emit_val(m, ins, OP_LOGICAL_AND, t.bty, &[t2, t3])?;
            emit_val(m, ins, OP_LOGICAL_OR, t.bty, &[t1, t4])
        };
        let emit_add64 = |m: &mut SpvModule,
                          ins: &mut Vec<Vec<u32>>,
                          alo: u32,
                          ahi: u32,
                          blo: u32,
                          bhi: u32|
         -> Result<(u32, u32), SpvError> {
            let lo = emit_val(m, ins, OP_IADD, t.u32_ty, &[alo, blo])?;
            let hsum = emit_val(m, ins, OP_IADD, t.u32_ty, &[ahi, bhi])?;
            let cb = emit_val(m, ins, OP_ULESS_THAN, t.bty, &[lo, alo])?;
            let cv = emit_val(
                m,
                ins,
                OP_SELECT,
                t.u32_ty,
                &[cb, t.u_consts[&1], t.u_consts[&0]],
            )?;
            let hi = emit_val(m, ins, OP_IADD, t.u32_ty, &[hsum, cv])?;
            Ok((lo, hi))
        };
        let emit_access = |m: &mut SpvModule,
                           ins: &mut Vec<Vec<u32>>,
                           alo: u32,
                           ahi: u32|
         -> Result<u32, SpvError> {
            let vec = emit_val(m, ins, OP_COMPOSITE_CONSTRUCT, t.v2, &[alo, ahi])?;
            let addr = emit_val(m, ins, OP_BITCAST, t.u64_ty, &[vec])?;
            let mut p = emit_val(m, ins, OP_CONVERT_U_TO_PTR, h.pptr, &[addr])?;
            if let Some((mpty, midx)) = h.member {
                p = emit_val(m, ins, OP_ACCESS_CHAIN, mpty, &[p, midx])?;
            }
            let mut ld_ops = Vec::with_capacity(1 + h.mem.len());
            ld_ops.push(p);
            ld_ops.extend_from_slice(&h.mem);
            let ld = emit_val(m, ins, OP_LOAD, h.word, &ld_ops)?;
            emit_cast(m, ins, ld, h.word, t.u32_ty)
        };

        let fid = self.alloc_id()?;
        let plo = self.alloc_id()?;
        let phi = self.alloc_id()?;
        let fty = self.add_type(OP_TYPE_FUNCTION, &[t.v4, h.lo, h.hi])?;
        let lbl_e = self.alloc_id()?;
        let lbl_hot = self.alloc_id()?;
        let lbl_cold = self.alloc_id()?;
        let lbl_m = self.alloc_id()?;

        ins.push(vec![
            (5u32 << 16) | u32::from(OP_FUNCTION),
            t.v4,
            fid,
            0,
            fty,
        ]);
        ins.push(vec![
            (3u32 << 16) | u32::from(OP_FUNCTION_PARAMETER),
            h.lo,
            plo,
        ]);
        ins.push(vec![
            (3u32 << 16) | u32::from(OP_FUNCTION_PARAMETER),
            h.hi,
            phi,
        ]);
        emit_op(&mut ins, OP_LABEL, &[lbl_e]);
        let lu = emit_cast(self, &mut ins, plo, h.lo, t.u32_ty)?;
        let hu = emit_cast(self, &mut ins, phi, h.hi, t.u32_ty)?;
        let mut al = vec![lu];
        let mut ah = vec![hu];
        for k in 1..n {
            let (x, y) = emit_add64(
                self,
                &mut ins,
                lu,
                hu,
                t.u_consts[&((4 * k) as u32)],
                t.u_consts[&0],
            )?;
            al.push(x);
            ah.push(y);
        }
        let mut c = [0u32; 6];
        for (slot, &cv) in c.iter_mut().zip(&cache) {
            *slot = emit_val(self, &mut ins, OP_LOAD, t.u32_ty, &[cv])?;
        }
        let h1 = emit_lt(self, &mut ins, c[1], c[0], hu, lu, true)?;
        let h2 = emit_lt(self, &mut ins, ah[n - 1], al[n - 1], c[3], c[2], false)?;
        let hit = emit_val(self, &mut ins, OP_LOGICAL_AND, t.bty, &[h1, h2])?;
        emit_op(&mut ins, OP_SELECTION_MERGE, &[lbl_m, 0]);
        emit_op(&mut ins, OP_BRANCH_CONDITIONAL, &[hit, lbl_hot, lbl_cold]);

        // Hot path: every word lies inside the cached entry.
        emit_op(&mut ins, OP_LABEL, &[lbl_hot]);
        let mut hv = [t.u_consts[&0]; 4];
        for k in 0..n {
            let (ax, ay) = emit_add64(self, &mut ins, al[k], ah[k], c[4], c[5])?;
            hv[k] = emit_access(self, &mut ins, ax, ay)?;
        }
        let hr = emit_val(self, &mut ins, OP_COMPOSITE_CONSTRUCT, t.v4, &hv)?;
        emit_op(&mut ins, OP_BRANCH, &[lbl_m]);

        // Cold path: look up each word (chunk hint, else 13-step search), update cache, read.
        let lbl_lh = self.alloc_id()?;
        let lbl_lb = self.alloc_id()?;
        let lbl_lc = self.alloc_id()?;
        let lbl_lm = self.alloc_id()?;
        let lbl_sb = self.alloc_id()?;
        let lbl_sh = self.alloc_id()?;
        let lbl_sbb = self.alloc_id()?;
        let lbl_sc = self.alloc_id()?;
        let lbl_sm = self.alloc_id()?;
        let lbl_smm = self.alloc_id()?;
        let k0 = self.alloc_id()?;
        let acc = self.alloc_id()?;
        let k1 = self.alloc_id()?;
        let acc2 = self.alloc_id()?;
        let x0 = self.alloc_id()?;
        let s0 = self.alloc_id()?;
        let x1 = self.alloc_id()?;
        let s1 = self.alloc_id()?;

        emit_op(&mut ins, OP_LABEL, &[lbl_cold]);
        emit_op(&mut ins, OP_BRANCH, &[lbl_lh]);
        emit_op(&mut ins, OP_LABEL, &[lbl_lh]);
        ins.push(vec![
            (7u32 << 16) | u32::from(OP_PHI),
            t.u32_ty,
            k0,
            t.u_consts[&0],
            lbl_cold,
            k1,
            lbl_lc,
        ]);
        ins.push(vec![
            (7u32 << 16) | u32::from(OP_PHI),
            t.v4,
            acc,
            t.z4,
            lbl_cold,
            acc2,
            lbl_lc,
        ]);
        emit_op(&mut ins, OP_LOOP_MERGE, &[lbl_lm, lbl_lc, LOOP_DONT_UNROLL]);
        emit_op(&mut ins, OP_BRANCH, &[lbl_lb]);
        emit_op(&mut ins, OP_LABEL, &[lbl_lb]);
        let off = emit_val(self, &mut ins, OP_IMUL, t.u32_ty, &[k0, t.u_consts[&4]])?;
        let (x, y) = emit_add64(self, &mut ins, lu, hu, off, t.u_consts[&0])?;
        let c_hi = emit_val(
            self,
            &mut ins,
            OP_SHL_LOGICAL,
            t.u32_ty,
            &[y, t.u_consts[&11]],
        )?;
        let c_lo = emit_val(
            self,
            &mut ins,
            OP_SHR_LOGICAL,
            t.u32_ty,
            &[x, t.u_consts[&21]],
        )?;
        let chunk = emit_val(self, &mut ins, OP_BITWISE_OR, t.u32_ty, &[c_hi, c_lo])?;
        let hslot = emit_val(
            self,
            &mut ins,
            OP_BITWISE_AND,
            t.u32_ty,
            &[chunk, t.u_consts[&8191]],
        )?;
        let hslot_i = emit_cast(self, &mut ins, hslot, t.u32_ty, h.ity)?;
        let hw = emit_word(self, &mut ins, hslot_i, 6)?;
        let hidx = emit_val(
            self,
            &mut ins,
            OP_BITWISE_AND,
            t.u32_ty,
            &[hw, t.u_consts[&8191]],
        )?;
        let hnz = emit_val(
            self,
            &mut ins,
            OP_INOT_EQUAL,
            t.bty,
            &[hidx, t.u_consts[&0]],
        )?;
        let htag = emit_val(
            self,
            &mut ins,
            OP_SHR_LOGICAL,
            t.u32_ty,
            &[hw, t.u_consts[&13]],
        )?;
        let htag_ok = emit_val(self, &mut ins, OP_IEQUAL, t.bty, &[htag, chunk])?;
        let hok1 = emit_val(self, &mut ins, OP_LOGICAL_AND, t.bty, &[hnz, htag_ok])?;
        let hrange = emit_val(self, &mut ins, OP_ULESS_THAN, t.bty, &[y, t.u_consts[&256]])?;
        let mut hok = emit_val(self, &mut ins, OP_LOGICAL_AND, t.bty, &[hok1, hrange])?;
        let hidx_i = emit_cast(self, &mut ins, hidx, t.u32_ty, h.ity)?;
        let hend_hi = emit_word(self, &mut ins, hidx_i, 3)?;
        let hend_lo = emit_word(self, &mut ins, hidx_i, 2)?;
        let hin = emit_lt(self, &mut ins, y, x, hend_hi, hend_lo, false)?;
        hok = emit_val(self, &mut ins, OP_LOGICAL_AND, t.bty, &[hok, hin])?;
        emit_op(&mut ins, OP_SELECTION_MERGE, &[lbl_smm, 0]);
        emit_op(&mut ins, OP_BRANCH_CONDITIONAL, &[hok, lbl_smm, lbl_sb]);

        emit_op(&mut ins, OP_LABEL, &[lbl_sb]);
        emit_op(&mut ins, OP_BRANCH, &[lbl_sh]);
        emit_op(&mut ins, OP_LABEL, &[lbl_sh]);
        ins.push(vec![
            (7u32 << 16) | u32::from(OP_PHI),
            h.ity,
            x0,
            ic[0],
            lbl_sb,
            x1,
            lbl_sc,
        ]);
        ins.push(vec![
            (7u32 << 16) | u32::from(OP_PHI),
            h.ity,
            s0,
            ic[9],
            lbl_sb,
            s1,
            lbl_sc,
        ]);
        emit_op(&mut ins, OP_LOOP_MERGE, &[lbl_sm, lbl_sc, LOOP_DONT_UNROLL]);
        emit_op(&mut ins, OP_BRANCH, &[lbl_sbb]);
        emit_op(&mut ins, OP_LABEL, &[lbl_sbb]);
        let nx = emit_val(self, &mut ins, OP_IADD, h.ity, &[x0, s0])?;
        let n_hi = emit_word(self, &mut ins, nx, 1)?;
        let n_lo = emit_word(self, &mut ins, nx, 0)?;
        let n_le = emit_lt(self, &mut ins, n_hi, n_lo, y, x, true)?;
        ins.push(vec![
            (6u32 << 16) | u32::from(OP_SELECT),
            h.ity,
            x1,
            n_le,
            nx,
            x0,
        ]);
        ins.push(vec![
            (5u32 << 16) | u32::from(OP_SHR_LOGICAL),
            h.ity,
            s1,
            s0,
            ic[1],
        ]);
        let more = emit_val(self, &mut ins, OP_INOT_EQUAL, t.bty, &[s1, ic[0]])?;
        emit_op(&mut ins, OP_BRANCH, &[lbl_sc]);
        emit_op(&mut ins, OP_LABEL, &[lbl_sc]);
        emit_op(&mut ins, OP_BRANCH_CONDITIONAL, &[more, lbl_sh, lbl_sm]);
        emit_op(&mut ins, OP_LABEL, &[lbl_sm]);
        emit_op(&mut ins, OP_BRANCH, &[lbl_smm]);

        emit_op(&mut ins, OP_LABEL, &[lbl_smm]);
        let idx = emit_val(self, &mut ins, OP_PHI, h.ity, &[hidx_i, lbl_lb, x1, lbl_sm])?;
        let mut ws = [0u32; 6];
        for (w, slot) in ws.iter_mut().enumerate() {
            *slot = emit_word(self, &mut ins, idx, w)?;
        }
        let f1 = emit_lt(self, &mut ins, ws[1], ws[0], y, x, true)?;
        let f2 = emit_lt(self, &mut ins, y, x, ws[3], ws[2], false)?;
        let found = emit_val(self, &mut ins, OP_LOGICAL_AND, t.bty, &[f1, f2])?;
        for (&cv, &wv) in cache.iter().zip(&ws) {
            let old = emit_val(self, &mut ins, OP_LOAD, t.u32_ty, &[cv])?;
            let sel = emit_val(self, &mut ins, OP_SELECT, t.u32_ty, &[found, wv, old])?;
            emit_op(&mut ins, OP_STORE, &[cv, sel]);
        }
        let (pl, ph) = emit_add64(self, &mut ins, x, y, ws[4], ws[5])?;
        let sink0 = emit_word(self, &mut ins, ic[0], 6)?;
        let sink1 = emit_word(self, &mut ins, ic[0], 7)?;
        let gl = emit_val(self, &mut ins, OP_SELECT, t.u32_ty, &[found, pl, sink0])?;
        let gh = emit_val(self, &mut ins, OP_SELECT, t.u32_ty, &[found, ph, sink1])?;
        let got = emit_access(self, &mut ins, gl, gh)?;
        let kept = emit_val(
            self,
            &mut ins,
            OP_SELECT,
            t.u32_ty,
            &[found, got, t.u_consts[&0]],
        )?;
        ins.push(vec![
            (6u32 << 16) | u32::from(OP_VECTOR_INSERT_DYNAMIC),
            t.v4,
            acc2,
            acc,
            kept,
            k0,
        ]);
        ins.push(vec![
            (5u32 << 16) | u32::from(OP_IADD),
            t.u32_ty,
            k1,
            k0,
            t.u_consts[&1],
        ]);
        let n_const = self.add_const(t.u32_ty, n as u32)?;
        let more2 = emit_val(self, &mut ins, OP_ULESS_THAN, t.bty, &[k1, n_const])?;
        emit_op(&mut ins, OP_BRANCH, &[lbl_lc]);
        emit_op(&mut ins, OP_LABEL, &[lbl_lc]);
        emit_op(&mut ins, OP_BRANCH_CONDITIONAL, &[more2, lbl_lh, lbl_lm]);
        emit_op(&mut ins, OP_LABEL, &[lbl_lm]);
        emit_op(&mut ins, OP_BRANCH, &[lbl_m]);

        emit_op(&mut ins, OP_LABEL, &[lbl_m]);
        let ret = emit_val(self, &mut ins, OP_PHI, t.v4, &[hr, lbl_hot, acc2, lbl_lm])?;
        emit_op(&mut ins, OP_RETURN_VALUE, &[ret]);
        emit_op(&mut ins, OP_FUNCTION_END, &[]);
        self.ins.extend(ins);
        Ok(fid)
    }

    fn vec4_const(&mut self, f32_ty: u32, vals: [f32; 4]) -> Result<u32, SpvError> {
        let vt = self.add_type(OP_TYPE_VECTOR, &[f32_ty, 4])?;
        let mut ids = [0u32; 4];
        for i in 0..4 {
            ids[i] = self.add_const(f32_ty, vals[i].to_bits())?;
        }
        for x in &self.ins {
            if opc(x) == OP_CONSTANT_COMPOSITE
                && at(x, 1, "vec4_const", line!())? == vt
                && x.len() == 7
                && x[3..7] == ids
            {
                return at(x, 2, "vec4_const", line!());
            }
        }
        let c = self.alloc_id()?;
        self.insert_decl(vec![
            7u32 << 16 | u32::from(OP_CONSTANT_COMPOSITE),
            vt,
            c,
            ids[0],
            ids[1],
            ids[2],
            ids[3],
        ])?;
        Ok(c)
    }

    fn first_block_insert_point(&self, fid: u32) -> Result<usize, SpvError> {
        let (a, _) = self.function_range(fid)?;
        let lbl = (a..self.ins.len())
            .find(|&k| opc(&self.ins[k]) == OP_LABEL)
            .ok_or_else(|| {
                SpvError::fallback("first_block_insert_point", line!(), "missing OpLabel")
            })?;
        let mut k = lbl + 1;
        loop {
            if k >= self.ins.len() {
                return Err(SpvError::fallback(
                    "first_block_insert_point",
                    line!(),
                    "block ended unexpectedly",
                ));
            }
            if opc(&self.ins[k]) != OP_VARIABLE {
                break;
            }
            k += 1;
        }
        Ok(k)
    }

    // ---- Pass 17: init_outputs
    pub fn init_outputs(&mut self, extra_locations: &[u32]) -> Result<Vec<u32>, SpvError> {
        let mut sorted: Vec<u32> = extra_locations.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        self.init_outputs_raw(&sorted)
    }

    fn init_outputs_raw(&mut self, extra_locations: &[u32]) -> Result<Vec<u32>, SpvError> {
        let initial_outs = self.io(SC_OUTPUT)?;
        let Some(f32_ty) = self.find_type(OP_TYPE_FLOAT, &[32]) else {
            return Ok(Vec::new());
        };
        let one = self.vec4_const(f32_ty, [0.0, 0.0, 0.0, 1.0])?;
        let vt = self
            .find_type(OP_TYPE_VECTOR, &[f32_ty, 4])
            .ok_or_else(|| SpvError::fallback("init_outputs", line!(), "missing vec4 type"))?;
        let mut outs = initial_outs.clone();
        let mut added = Vec::new();
        for &loc in extra_locations {
            if initial_outs.iter().any(|e| e.location == loc) {
                continue;
            }
            let ptr = self.add_type(OP_TYPE_POINTER, &[SC_OUTPUT, vt])?;
            let v = self.alloc_id()?;
            self.insert_decl(vec![4u32 << 16 | u32::from(OP_VARIABLE), ptr, v, SC_OUTPUT])?;
            self.index.set_var(v, ptr, SC_OUTPUT);
            let at_pos = self.first_op(OP_DECORATE)?;
            self.ins.insert(
                at_pos,
                vec![4u32 << 16 | u32::from(OP_DECORATE), v, DEC_LOCATION, loc],
            );
            self.index.deco_reset_one(v);
            self.index.deco_set(v, DEC_LOCATION, &[loc]);
            self.ins
                .insert(at_pos, mk_name_ins(v, &format!("dm_pad{loc}")));
            let ep_idx = self
                .ins
                .iter()
                .rposition(|x| opc(x) == OP_ENTRY_POINT)
                .ok_or_else(|| {
                    SpvError::fallback("init_outputs", line!(), "missing OpEntryPoint")
                })?;
            self.ins[ep_idx].push(v);
            let len = self.ins[ep_idx].len() as u32;
            self.ins[ep_idx][0] = len << 16 | u32::from(OP_ENTRY_POINT);
            self.index.entry = Some(self.ins[ep_idx].clone());
            outs.push(IoEntry {
                location: loc,
                var_id: v,
                value_type: vt,
            });
            added.push(loc);
        }
        let k = self.first_block_insert_point(self.entry_function()?)?;
        outs.sort_by_key(|e| e.location);
        let stores: Vec<Vec<u32>> = outs
            .into_iter()
            .filter(|e| e.value_type == vt)
            .map(|e| vec![3u32 << 16 | u32::from(OP_STORE), e.var_id, one])
            .collect();
        self.ins.splice(k..k, stores);
        Ok(added)
    }

    // ---- Pass 18: list_io
    pub fn list_io(&self, sc: u32) -> Result<Vec<IoEntry>, SpvError> {
        self.io(sc)
    }

    // ---- Pass 19: per_primitive_inputs
    pub fn per_primitive_inputs(&mut self, locs: &[u32]) -> Result<Vec<u32>, SpvError> {
        let inputs = self.io(SC_INPUT)?;
        for &l in locs {
            if inputs.iter().any(|e| e.location == l) {
                return Err(SpvError::fallback(
                    "per_primitive_inputs",
                    line!(),
                    "per-primitive inputs require Python lowering",
                ));
            }
        }
        Ok(Vec::new())
    }

    fn ensure_glsl(&mut self) -> Result<u32, SpvError> {
        for x in &self.ins {
            if opc(x) == OP_EXT_INST_IMPORT && str_is(x, 2, "GLSL.std.450") {
                return at(x, 1, "ensure_glsl", line!());
            }
        }
        let id = self.alloc_id()?;
        let s = lit_string("GLSL.std.450");
        let mut x = Vec::with_capacity(2 + s.len());
        x.push(((2 + s.len()) as u32) << 16 | u32::from(OP_EXT_INST_IMPORT));
        x.push(id);
        x.extend(s);
        let at_pos = self.first_op(OP_MEMORY_MODEL)?;
        self.ins.insert(at_pos, x);
        Ok(id)
    }

    // ---- Pass 20: gl_depth
    pub fn gl_depth(&mut self, spec_id: u32) -> Result<bool, SpvError> {
        let Some((pos, member)) = self.builtin_var(SC_OUTPUT, 0)? else {
            return Ok(false);
        };
        let f32_ty = self.find_type(OP_TYPE_FLOAT, &[32]).unwrap_or(NONE_ID);
        let vt = if f32_ty == NONE_ID {
            NONE_ID
        } else {
            self.find_type(OP_TYPE_VECTOR, &[f32_ty, 4])
                .unwrap_or(NONE_ID)
        };
        let pvec = self.add_type(OP_TYPE_POINTER, &[SC_OUTPUT, vt])?;
        let half = self.add_const(f32_ty, 0x3f00_0000)?;
        let i32_ty = match self.find_type(OP_TYPE_INT, &[32, 1]) {
            Some(t) => t,
            None => self.add_type(OP_TYPE_INT, &[32, 1])?,
        };
        let midx = match member {
            Some(m) => Some(self.add_const(i32_ty, m)?),
            None => None,
        };
        let glsl = self.ensure_glsl()?;
        let boolean = self.add_type(OP_TYPE_BOOL, &[])?;
        let spec = self.alloc_id()?;
        self.insert_decl(vec![
            3u32 << 16 | u32::from(OP_SPEC_CONSTANT_FALSE),
            boolean,
            spec,
        ])?;
        let at_pos = self.first_op(OP_DECORATE)?;
        self.ins.insert(
            at_pos,
            vec![
                4u32 << 16 | u32::from(OP_DECORATE),
                spec,
                DEC_SPEC_ID,
                spec_id,
            ],
        );
        self.index.deco_reset_one(spec);
        self.index.deco_set(spec, DEC_SPEC_ID, &[spec_id]);
        let nm_pos = self.first_op2(OP_NAME, OP_DECORATE)?;
        self.ins.insert(nm_pos, mk_name_ins(spec, "dm_gl_depth"));
        let (a, e) = self.function_range(self.entry_function()?)?;
        let gs = self.is_gs()?;
        let (s1, s2) = if gs {
            (OP_EMIT_VERTEX, OP_EMIT_STREAM_VERTEX)
        } else {
            (OP_RETURN, OP_RETURN_VALUE)
        };
        let mut out = Vec::with_capacity(self.ins.len() + 16);
        let mut n = 0usize;
        let orig = std::mem::take(&mut self.ins);
        for (k, x) in orig.into_iter().enumerate() {
            let op = opc(&x);
            if a < k && k < e && (op == s1 || op == s2) {
                let p = if let Some(mi) = midx {
                    let p_new = self.alloc_id()?;
                    out.push(vec![
                        5u32 << 16 | u32::from(OP_ACCESS_CHAIN),
                        pvec,
                        p_new,
                        pos,
                        mi,
                    ]);
                    p_new
                } else {
                    pos
                };
                let v = self.alloc_id()?;
                let z = self.alloc_id()?;
                let w = self.alloc_id()?;
                let wh = self.alloc_id()?;
                let z2 = self.alloc_id()?;
                let z3 = self.alloc_id()?;
                let v2 = self.alloc_id()?;
                out.push(vec![4u32 << 16 | u32::from(OP_LOAD), vt, v, p]);
                out.push(vec![
                    5u32 << 16 | u32::from(OP_COMPOSITE_EXTRACT),
                    f32_ty,
                    z,
                    v,
                    2,
                ]);
                out.push(vec![
                    5u32 << 16 | u32::from(OP_COMPOSITE_EXTRACT),
                    f32_ty,
                    w,
                    v,
                    3,
                ]);
                out.push(vec![5u32 << 16 | u32::from(OP_FMUL), f32_ty, wh, w, half]);
                out.push(vec![
                    8u32 << 16 | u32::from(OP_EXT_INST),
                    f32_ty,
                    z2,
                    glsl,
                    50,
                    z,
                    half,
                    wh,
                ]);
                out.push(vec![
                    6u32 << 16 | u32::from(OP_SELECT),
                    f32_ty,
                    z3,
                    spec,
                    z2,
                    z,
                ]);
                out.push(vec![
                    6u32 << 16 | u32::from(OP_COMPOSITE_INSERT),
                    vt,
                    v2,
                    z3,
                    v,
                    2,
                ]);
                out.push(vec![3u32 << 16 | u32::from(OP_STORE), p, v2]);
                n += 1;
            }
            out.push(x);
        }
        self.ins = out;
        Ok(n > 0)
    }

    // ---- Pass 21: has_spec_id
    pub fn has_spec_id(&self, spec_id: u32) -> Result<bool, SpvError> {
        for &id in &self.index.ord_decos {
            if self.index.deco_is1(id, DEC_SPEC_ID, spec_id) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn float_vec(&self, t: u32) -> Result<Option<(u32, u32)>, SpvError> {
        let s = self.scalar_of(t)?;
        if self.op_of(s) != Some(OP_TYPE_FLOAT) {
            return Ok(None);
        }
        if at(&self.index.types[&s], 2, "float_vec", line!())? != 32 {
            return Ok(None);
        }
        let comps = if self.op_of(t) == Some(OP_TYPE_VECTOR) {
            at(&self.index.types[&t], 3, "float_vec", line!())?
        } else {
            1
        };
        Ok(Some((comps, s)))
    }

    // ---- Pass 22: alpha_test
    pub fn alpha_test(&mut self, spec_id: u32) -> Result<bool, SpvError> {
        let outs = self.io(SC_OUTPUT)?;
        let Some(entry0) = outs.iter().find(|e| e.location == 0).copied() else {
            return Ok(false);
        };
        let (c0, t) = (entry0.var_id, entry0.value_type);
        let Some((comps, f32_ty)) = self.float_vec(t)? else {
            return Ok(false);
        };
        if comps != 4 {
            return Ok(false);
        }
        let sb = self.index.ord_vars.iter().copied().find(|&v| {
            self.index.vars[&v].1 == SC_UNIFORM
                && self
                    .index
                    .names
                    .get(&v)
                    .is_some_and(|nx| str_is(nx, 2, "support_buffer"))
        });
        let Some(sb) = sb else {
            return Ok(false);
        };
        let (_, st) = self.pointee(self.index.vars[&sb].0)?;
        if self.op_of(st) != Some(OP_TYPE_STRUCT) {
            return Ok(false);
        }
        let u32_ty = at(&self.index.types[&st], 2, "alpha_test", line!())?;
        if self.int_type(u32_ty) != Some((32, 0)) {
            return Ok(false);
        }
        let i32_ty = match self.find_type(OP_TYPE_INT, &[32, 1]) {
            Some(id) => id,
            None => self.add_type(OP_TYPE_INT, &[32, 1])?,
        };
        let boolean = self.add_type(OP_TYPE_BOOL, &[])?;
        let pu = self.add_type(OP_TYPE_POINTER, &[SC_UNIFORM, u32_ty])?;
        let zero = self.add_const(i32_ty, 0)?;
        let fns: [(u32, Option<u16>); 7] = [
            (1, None),
            (2, Some(OP_FORD_LESS)),
            (3, Some(OP_FORD_EQUAL)),
            (4, Some(OP_FORD_LESS_EQUAL)),
            (5, Some(OP_FORD_GREATER)),
            (6, Some(OP_FUNORD_NOT_EQUAL)),
            (7, Some(OP_FORD_GREATER_EQUAL)),
        ];
        let mut fconst = [0u32; 8];
        for (fn_id, _) in fns {
            fconst[fn_id as usize] = self.add_const(u32_ty, fn_id)?;
        }
        let spec = self.alloc_id()?;
        self.insert_decl(vec![
            4u32 << 16 | u32::from(OP_SPEC_CONSTANT),
            u32_ty,
            spec,
            0,
        ])?;
        let mut t_ = None;
        for x in &self.ins {
            if opc(x) == OP_CONSTANT_TRUE && at(x, 1, "alpha_test", line!())? == boolean {
                t_ = Some(at(x, 2, "alpha_test", line!())?);
                break;
            }
        }
        let t_ = match t_ {
            Some(id) => id,
            None => {
                let id = self.alloc_id()?;
                self.insert_decl(vec![3u32 << 16 | u32::from(OP_CONSTANT_TRUE), boolean, id])?;
                id
            }
        };
        let mut f_ = None;
        for x in &self.ins {
            if opc(x) == OP_CONSTANT_FALSE && at(x, 1, "alpha_test", line!())? == boolean {
                f_ = Some(at(x, 2, "alpha_test", line!())?);
                break;
            }
        }
        let f_ = match f_ {
            Some(id) => id,
            None => {
                let id = self.alloc_id()?;
                self.insert_decl(vec![3u32 << 16 | u32::from(OP_CONSTANT_FALSE), boolean, id])?;
                id
            }
        };
        let at_pos = self.first_op(OP_DECORATE)?;
        self.ins.insert(
            at_pos,
            vec![
                4u32 << 16 | u32::from(OP_DECORATE),
                spec,
                DEC_SPEC_ID,
                spec_id,
            ],
        );
        let nm_pos = self.first_op2(OP_NAME, OP_DECORATE)?;
        self.ins.insert(nm_pos, mk_name_ins(spec, "dm_alpha_func"));
        let (a, e) = self.function_range(self.entry_function()?)?;
        let mut out = Vec::with_capacity(self.ins.len() + 32);
        let mut n = 0usize;
        let orig = std::mem::take(&mut self.ins);
        for (k, x) in orig.into_iter().enumerate() {
            if a < k && k < e && opc(&x) == OP_RETURN {
                let col = self.alloc_id()?;
                let al = self.alloc_id()?;
                let pw = self.alloc_id()?;
                let rw = self.alloc_id()?;
                let ref_id = self.alloc_id()?;
                out.push(vec![4u32 << 16 | u32::from(OP_LOAD), t, col, c0]);
                out.push(vec![
                    5u32 << 16 | u32::from(OP_COMPOSITE_EXTRACT),
                    f32_ty,
                    al,
                    col,
                    3,
                ]);
                out.push(vec![
                    5u32 << 16 | u32::from(OP_ACCESS_CHAIN),
                    pu,
                    pw,
                    sb,
                    zero,
                ]);
                out.push(vec![4u32 << 16 | u32::from(OP_LOAD), u32_ty, rw, pw]);
                out.push(vec![4u32 << 16 | u32::from(OP_BITCAST), f32_ty, ref_id, rw]);
                let mut res = t_;
                for (fn_id, cmp_op) in fns {
                    let is_fn = self.alloc_id()?;
                    let cmp_slot = self.alloc_id()?;
                    out.push(vec![
                        5u32 << 16 | u32::from(OP_IEQUAL),
                        boolean,
                        is_fn,
                        spec,
                        fconst[fn_id as usize],
                    ]);
                    let cmp_ = if let Some(cop) = cmp_op {
                        out.push(vec![
                            5u32 << 16 | u32::from(cop),
                            boolean,
                            cmp_slot,
                            al,
                            ref_id,
                        ]);
                        cmp_slot
                    } else {
                        f_
                    };
                    let r2 = self.alloc_id()?;
                    out.push(vec![
                        6u32 << 16 | u32::from(OP_SELECT),
                        boolean,
                        r2,
                        is_fn,
                        cmp_,
                        res,
                    ]);
                    res = r2;
                }
                let ok = self.alloc_id()?;
                let kill = self.alloc_id()?;
                out.push(vec![3u32 << 16 | u32::from(OP_SELECTION_MERGE), ok, 0]);
                out.push(vec![
                    4u32 << 16 | u32::from(OP_BRANCH_CONDITIONAL),
                    res,
                    ok,
                    kill,
                ]);
                out.push(vec![2u32 << 16 | u32::from(OP_LABEL), kill]);
                out.push(vec![1u32 << 16 | u32::from(OP_KILL)]);
                out.push(vec![2u32 << 16 | u32::from(OP_LABEL), ok]);
                n += 1;
            }
            out.push(x);
        }
        self.ins = out;
        self.reindex()?;
        Ok(n > 0)
    }

    // ---- Pass 23: int_outputs
    pub fn int_outputs(&self) -> Result<Vec<u32>, SpvError> {
        let uses = value_uses(&self.ins)?;
        let mut defs: FastMap<u32, usize> = FastMap::default();
        for (k, x) in self.ins.iter().enumerate() {
            if let Some(d) = defined_id(x)? {
                defs.insert(d, k);
            }
        }
        let outs = self.io(SC_OUTPUT)?;
        let mut out_locs = Vec::new();
        for o in outs {
            let mut ptrs = vec![o.var_id];
            if let Some(u) = uses.get(&o.var_id) {
                for &(k, p) in u {
                    let x = &self.ins[k];
                    let op = opc(x);
                    if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN) && p == 3 {
                        ptrs.push(at(x, 2, "int_outputs", line!())?);
                    }
                }
            }
            let mut found = false;
            'outer: for ptr in ptrs {
                if let Some(u) = uses.get(&ptr) {
                    for &(k, p) in u {
                        let x = &self.ins[k];
                        if opc(x) == OP_STORE && p == 1 {
                            let val = at(x, 2, "int_outputs", line!())?;
                            if let Some(&dk) = defs.get(&val)
                                && opc(&self.ins[dk]) == OP_BITCAST
                            {
                                found = true;
                                break 'outer;
                            }
                        }
                    }
                }
            }
            if found {
                out_locs.push(o.location);
            }
        }
        Ok(out_locs)
    }

    // ---- Pass 24: const_written_outputs
    pub fn const_written_outputs(&self) -> Result<Vec<u32>, SpvError> {
        let mut consts = FastSet::default();
        for x in &self.ins {
            let op = opc(x);
            if op == OP_CONSTANT || op == OP_CONSTANT_COMPOSITE || op == OP_CONSTANT_NULL {
                consts.insert(at(x, 2, "const_written_outputs", line!())?);
            }
        }
        let outs = self.io(SC_OUTPUT)?;
        let mut ptrs: FastMap<u32, u32> = FastMap::default();
        for o in outs {
            ptrs.insert(o.var_id, o.location);
        }
        for x in &self.ins {
            let op = opc(x);
            if op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN {
                let base = at(x, 3, "const_written_outputs", line!())?;
                if let Some(&loc) = ptrs.get(&base) {
                    ptrs.insert(at(x, 2, "const_written_outputs", line!())?, loc);
                }
            }
        }
        let mut locs = Vec::new();
        let mut all = true;
        for x in &self.ins {
            if opc(x) == OP_STORE {
                let ptr = at(x, 1, "const_written_outputs", line!())?;
                if let Some(&loc) = ptrs.get(&ptr) {
                    if !locs.contains(&loc) {
                        locs.push(loc);
                    }
                    let val = at(x, 2, "const_written_outputs", line!())?;
                    if !consts.contains(&val) {
                        all = false;
                    }
                }
            }
        }
        if !locs.is_empty() && all {
            Ok(locs)
        } else {
            Ok(Vec::new())
        }
    }

    // ---- Pass 25: retype_outputs
    pub fn retype_outputs(&mut self, locs: &[u32]) -> Result<Vec<u32>, SpvError> {
        let mut sorted = locs.to_vec();
        sorted.sort_unstable();
        self.retype_outputs_raw(&sorted)
    }

    fn retype_outputs_raw(&mut self, locs: &[u32]) -> Result<Vec<u32>, SpvError> {
        let outs = self.io(SC_OUTPUT)?;
        let u32_ty = self.add_type(OP_TYPE_INT, &[32, 0])?;
        let mut want: Vec<(u32, u32, u32)> = Vec::new();
        for &loc in locs {
            let Some(o) = outs.iter().find(|e| e.location == loc) else {
                continue;
            };
            if let Some((comps, _)) = self.float_vec(o.value_type)? {
                if let Some(slot) = want.iter_mut().find(|w| w.0 == o.var_id) {
                    *slot = (o.var_id, o.location, comps);
                } else {
                    want.push((o.var_id, o.location, comps));
                }
            }
        }
        if want.is_empty() {
            return Ok(Vec::new());
        }
        let utype = |m: &mut Self, n: u32| -> Result<u32, SpvError> {
            if n == 1 {
                Ok(u32_ty)
            } else {
                m.add_type(OP_TYPE_VECTOR, &[u32_ty, n])
            }
        };
        let mut newptr = Vec::with_capacity(want.len());
        let mut ptr_of: FastMap<u32, u32> = FastMap::default();
        for &(var, _, comps) in &want {
            let ut = utype(self, comps)?;
            newptr.push(self.add_type(OP_TYPE_POINTER, &[SC_OUTPUT, ut])?);
            ptr_of.insert(var, ut);
        }
        let mut chains: Vec<(u32, u32)> = Vec::new();
        for x in &self.ins {
            let op = opc(x);
            if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
                && ptr_of.contains_key(&at(x, 3, "retype_outputs", line!())?)
            {
                let (_, et) = self.pointee(at(x, 1, "retype_outputs", line!())?)?;
                let Some((c, _)) = self.float_vec(et)? else {
                    return Err(SpvError::fallback(
                        "retype_outputs",
                        line!(),
                        "colour output access chain to non-float",
                    ));
                };
                chains.push((at(x, 2, "retype_outputs", line!())?, c));
            }
        }
        // add_type inserts declarations before the functions, so the chains are found again by result id, not by index
        let mut chain_ptr: FastMap<u32, u32> = FastMap::default();
        for (res, c) in chains {
            let ut = utype(self, c)?;
            ptr_of.insert(res, ut);
            let pty = self.add_type(OP_TYPE_POINTER, &[SC_OUTPUT, ut])?;
            chain_ptr.insert(res, pty);
        }
        for x in &mut self.ins {
            let op = opc(x);
            if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN) && x.len() > 2 {
                if let Some(&pty) = chain_ptr.get(&x[2]) {
                    x[1] = pty;
                }
            }
        }
        let want_vars: FastSet<u32> = want.iter().map(|w| w.0).collect();
        let mut out = Vec::with_capacity(self.ins.len());
        let mut in_fn = false;
        let orig = std::mem::take(&mut self.ins);
        for x in orig {
            let op = opc(&x);
            in_fn = (in_fn || op == OP_FUNCTION) && op != OP_FUNCTION_END;
            if op == OP_VARIABLE && want_vars.contains(&at(&x, 2, "retype_outputs", line!())?) {
                continue;
            }
            if op == OP_STORE {
                let p = at(&x, 1, "retype_outputs", line!())?;
                if let Some(&ut) = ptr_of.get(&p) {
                    let val = at(&x, 2, "retype_outputs", line!())?;
                    let v = self.alloc_id()?;
                    out.push(vec![4u32 << 16 | u32::from(OP_BITCAST), ut, v, val]);
                    let mut st = vec![3u32 << 16 | u32::from(OP_STORE), p, v];
                    if x.len() > 3 {
                        st.extend_from_slice(&x[3..]);
                    }
                    out.push(st);
                    continue;
                }
            }
            if op == OP_LOAD {
                let p = at(&x, 3, "retype_outputs", line!())?;
                if let Some(&ut) = ptr_of.get(&p) {
                    let v = self.alloc_id()?;
                    let mut l = x.clone();
                    l[1] = ut;
                    l[2] = v;
                    let orig_ty = at(&x, 1, "retype_outputs", line!())?;
                    let orig_res = at(&x, 2, "retype_outputs", line!())?;
                    out.push(l);
                    out.push(vec![
                        4u32 << 16 | u32::from(OP_BITCAST),
                        orig_ty,
                        orig_res,
                        v,
                    ]);
                    continue;
                }
            }
            if matches!(
                op,
                OP_STORE | OP_LOAD | OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN
            ) {
                out.push(x);
                continue;
            }
            if in_fn {
                for id in maybe_ids(&x)? {
                    if ptr_of.contains_key(&id) {
                        return Err(SpvError::fallback(
                            "retype_outputs",
                            line!(),
                            "colour output used by unsupported opcode",
                        ));
                    }
                }
            }
            out.push(x);
        }
        self.ins = out;
        for (q, &(var, _, _)) in want.iter().enumerate() {
            self.insert_decl(vec![
                4u32 << 16 | u32::from(OP_VARIABLE),
                newptr[q],
                var,
                SC_OUTPUT,
            ])?;
        }
        self.reindex()?;
        let mut ret_locs: Vec<u32> = want.iter().map(|w| w.1).collect();
        ret_locs.sort_unstable();
        Ok(ret_locs)
    }

    // ---- Pass 26: shuffle_precheck
    pub fn shuffle_precheck(&self) -> Result<bool, SpvError> {
        if !self.is_cs()? {
            return Ok(false);
        }
        let mut shuf = false;
        for x in &self.ins {
            if opc(x) != OP_GROUP_NON_UNIFORM_SHUFFLE {
                continue;
            }
            let t = at(x, 1, "shuffle_precheck", line!())?;
            let o = self.op_of(t);
            if matches!(o, Some(OP_TYPE_INT | OP_TYPE_FLOAT))
                && at(&self.index.types[&t], 2, "shuffle_precheck", line!())? == 32
            {
                let scope_id = at(x, 3, "shuffle_precheck", line!())?;
                if let Some(c) = self.index.consts.get(&scope_id)
                    && c.len() == 4
                    && c[3] == 3
                {
                    shuf = true;
                }
            }
        }
        let mut ls = false;
        for mode in &self.index.modes {
            if mode.is_empty() {
                return Err(SpvError::fallback(
                    "shuffle_precheck",
                    line!(),
                    "empty OpExecutionMode",
                ));
            }
            if mode[0] == 17 {
                ls = true;
                break;
            }
        }
        let mut used = true;
        for &v in &self.index.ord_vars {
            let (ptr, sc) = self.index.vars[&v];
            if sc != SC_WORKGROUP {
                continue;
            }
            let (_, pt) = self.pointee(ptr)?;
            let (t, count) = self.strip_arrays(pt)?;
            if self.op_of(t) == Some(OP_TYPE_VECTOR) {
                let _ = at(&self.index.types[&t], 3, "shuffle_precheck", line!())?;
            }
            let s = self.scalar_of(t)?;
            let o = self.op_of(s);
            if !matches!(o, Some(OP_TYPE_INT | OP_TYPE_FLOAT))
                || at(&self.index.types[&s], 2, "shuffle_precheck", line!())? != 32
                || count == 0
            {
                used = false;
                break;
            }
        }
        Ok(shuf && ls && used)
    }

    fn int_bits(
        &self,
        uses: &FastMap<u32, Vec<(usize, usize)>>,
        val: u32,
        seen: &mut FastSet<u32>,
        depth: usize,
    ) -> Result<bool, SpvError> {
        if depth > 900 {
            return Err(SpvError::fallback(
                "int_bits",
                line!(),
                "recursion limit exceeded",
            ));
        }
        if !seen.insert(val) {
            return Ok(true);
        }
        let Some(u) = uses.get(&val) else {
            return Ok(false);
        };
        for &(k, p) in u {
            let x = &self.ins[k];
            let op = opc(x);
            if op == OP_BITCAST
                && self
                    .int_type(self.scalar_of(at(x, 1, "int_bits", line!())?)?)
                    .is_some()
            {
                continue;
            }
            if (op == OP_COPY_OBJECT || op == OP_COMPOSITE_EXTRACT) && p == 3 {
                if !self.int_bits(uses, at(x, 2, "int_bits", line!())?, seen, depth + 1)? {
                    return Ok(false);
                }
                continue;
            }
            if op == OP_STORE && p == 2 {
                let var = at(x, 1, "int_bits", line!())?;
                if self
                    .index
                    .vars
                    .get(&var)
                    .is_none_or(|&(_, sc)| sc != SC_FUNCTION)
                {
                    return Ok(false);
                }
                let mut loads = Vec::new();
                if let Some(vu) = uses.get(&var) {
                    for &(jk, jp) in vu {
                        let y = &self.ins[jk];
                        let yo = opc(y);
                        if yo != OP_LOAD && yo != OP_STORE {
                            return Ok(false);
                        }
                        if yo == OP_LOAD && jp == 3 {
                            loads.push(at(y, 2, "int_bits", line!())?);
                        }
                    }
                }
                for lv in loads {
                    if !self.int_bits(uses, lv, seen, depth + 1)? {
                        return Ok(false);
                    }
                }
                continue;
            }
            return Ok(false);
        }
        Ok(true)
    }

    // ---- Pass 27: integer_only_inputs
    pub fn integer_only_inputs(&self) -> Result<Vec<u32>, SpvError> {
        let uses = value_uses(&self.ins)?;
        let inputs = self.io(SC_INPUT)?;
        let mut out = Vec::new();
        for inp in inputs {
            if self.int_type(self.scalar_of(inp.value_type)?).is_some() {
                continue;
            }
            let mut vals = Vec::new();
            let mut ok = true;
            if let Some(u) = uses.get(&inp.var_id) {
                for &(k, p) in u {
                    let x = &self.ins[k];
                    let op = opc(x);
                    if op == OP_LOAD && p == 3 {
                        vals.push(at(x, 2, "integer_only_inputs", line!())?);
                    } else if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN) && p == 3 {
                        let ch = at(x, 2, "integer_only_inputs", line!())?;
                        if let Some(cu) = uses.get(&ch) {
                            for &(jk, jp) in cu {
                                let y = &self.ins[jk];
                                if opc(y) == OP_LOAD && jp == 3 {
                                    vals.push(at(y, 2, "integer_only_inputs", line!())?);
                                } else {
                                    ok = false;
                                }
                            }
                        }
                    } else {
                        ok = false;
                    }
                }
            }
            if !ok || vals.is_empty() {
                continue;
            }
            let mut all = true;
            for v in vals {
                let mut seen = FastSet::default();
                if !self.int_bits(&uses, v, &mut seen, 0)? {
                    all = false;
                    break;
                }
            }
            if all {
                out.push(inp.location);
            }
        }
        Ok(out)
    }

    /// A geometry output may carry BuiltIn ViewportIndex directly or on a block member.
    pub fn geometry_viewport_cap(&mut self) -> Result<bool, SpvError> {
        const VIEWPORT_INDEX: u32 = 10;
        // ShaderViewportIndex and ShaderViewportIndexLayerEXT also cover the built-in.
        if !self.is_gs()?
            || [CAP_MULTI_VIEWPORT, 70, 5254]
                .iter()
                .any(|&c| self.index.has_cap(c))
            || self.builtin_var(SC_OUTPUT, VIEWPORT_INDEX)?.is_none()
        {
            return Ok(false);
        }
        let pos = self.last_op(OP_CAPABILITY)? + 1;
        self.ins.insert(
            pos,
            vec![2 << 16 | u32::from(OP_CAPABILITY), CAP_MULTI_VIEWPORT],
        );
        self.reindex()?;
        Ok(true)
    }

    // ---- Pass 28: private_viewport_mask
    pub fn private_viewport_mask(&mut self) -> Result<bool, SpvError> {
        for &v in &self.index.ord_decos {
            if self.index.deco_is1(v, DEC_BUILTIN, 5253)
                && self
                    .index
                    .vars
                    .get(&v)
                    .is_some_and(|&(_, sc)| sc == SC_OUTPUT)
            {
                return Err(SpvError::fallback(
                    "private_viewport_mask",
                    line!(),
                    "ViewportMaskNV output rewrite requires Python lowering",
                ));
            }
        }
        Ok(false)
    }

    // ---- Pass 29: list_caps
    pub fn list_caps(&self) -> &[u32] {
        &self.index.caps
    }

    // ---- Pass 30: list_exts
    pub fn list_exts(&self) -> Vec<String> {
        self.index.exts.iter().map(|x| string_at(x, 1).0).collect()
    }

    // ---- Pass 31: int_type_of
    pub fn int_type_of(&self, t: u32) -> Option<(u32, u32)> {
        self.int_type(t)
    }

    // ---- Pass 33: block_rows
    pub fn block_rows(&self, vid: u32) -> Result<(Vec<i64>, bool), SpvError> {
        let mut dyn_idx = false;
        let mut vals: Vec<i64> = Vec::new();
        let const_int = |id: u32| -> Option<u32> {
            let c = self.index.consts.get(&id)?;
            if c.len() >= 4 && self.int_type(c[1]).is_some() {
                Some(c[3])
            } else {
                None
            }
        };
        for x in &self.ins {
            let op = opc(x);
            if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
                && at(x, 3, "block_rows", line!())? == vid
            {
                if x.len() < 6 {
                    dyn_idx = true;
                    continue;
                }
                let Some(r) = const_int(x[5]) else {
                    dyn_idx = true;
                    continue;
                };
                let c_off = if x.len() > 6 {
                    const_int(x[6]).map_or(0, |c| 4 * i64::from(c))
                } else {
                    0
                };
                let v = i64::from(r) * 16 + c_off;
                if !vals.contains(&v) {
                    vals.push(v);
                }
            } else if op == OP_LOAD && at(x, 3, "block_rows", line!())? == vid {
                dyn_idx = true;
            }
        }
        vals.sort_unstable();
        Ok((vals, dyn_idx))
    }

    // ---- Pass 34: functions_named
    pub fn functions_named(&self) -> Result<Vec<(String, u32)>, SpvError> {
        let raw = self.functions_named_raw()?;
        Ok(raw
            .into_iter()
            .map(|(fid, nw)| {
                let name = nw.map(|w| string_at(&w, 2).0).unwrap_or_default();
                (name, fid)
            })
            .collect())
    }

    fn functions_named_raw(&self) -> Result<Vec<FnNameWords>, SpvError> {
        let mut out = Vec::new();
        for x in &self.ins {
            if opc(x) != OP_FUNCTION {
                continue;
            }
            let f = at(x, 2, "functions_named", line!())?;
            out.push((f, self.index.names.get(&f).cloned()));
        }
        Ok(out)
    }

    // ---- Pass 36: tess_modes_set
    pub fn tess_modes_set(&mut self, modes: [Option<u32>; 3]) -> Result<usize, SpvError> {
        const GROUPS: [&[u32]; 3] = [&[22, 24, 25], &[1, 2, 3], &[4, 5]];
        let Some(entry_fid) = self
            .index
            .entry
            .as_ref()
            .map(|e| at(e, 2, "tess_modes_set", line!()))
            .transpose()?
        else {
            return Ok(0);
        };
        let mut n = 0usize;
        for k in 0..self.ins.len() {
            if opc(&self.ins[k]) == OP_EXECUTION_MODE
                && self.ins[k].len() == 3
                && at(&self.ins[k], 1, "tess_modes_set", line!())? == entry_fid
            {
                let cur = self.ins[k][2];
                for (i, group) in GROUPS.iter().enumerate() {
                    if group.contains(&cur)
                        && let Some(want) = modes[i]
                        && cur != want
                    {
                        self.ins[k][2] = want;
                        n += 1;
                    }
                }
            }
        }
        if n > 0 {
            self.reindex()?;
        }
        Ok(n)
    }

    // ---- Pass 37: ins_words
    pub fn ins_words(&self, idx: usize) -> Result<&[u32], SpvError> {
        self.ins.get(idx).map(Vec::as_slice).ok_or_else(|| {
            SpvError::fallback("ins_words", line!(), "instruction index out of range")
        })
    }

    // ---- Pass 38: nins
    pub fn nins(&self) -> usize {
        self.ins.len()
    }

    // ---- Pass 39: list_io_locations
    pub fn list_io_locations(&self, sc: u32) -> Result<(usize, Vec<(u32, u32)>), SpvError> {
        let entries = self.io(sc)?;
        let mut arrays = 0usize;
        let mut out: Vec<(u32, u32)> = Vec::new();
        for e in &entries {
            let mut t = e.value_type;
            let mut c = 1u64;
            if self.op_of(t) == Some(OP_TYPE_ARRAY) {
                (t, c) = self.strip_arrays(t)?;
                if c > 4096 {
                    return Err(SpvError::fallback(
                        "list_io_locations",
                        line!(),
                        "array location count > 4096",
                    ));
                }
                arrays += 1;
            }
            for j in 0..c.max(1) {
                let l = e.location.saturating_add(j as u32);
                if let Some(slot) = out.iter_mut().find(|(loc, _)| *loc == l) {
                    slot.1 = t;
                } else {
                    out.push((l, t));
                }
            }
        }
        Ok((arrays, out))
    }
}
