// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Opt-in (`DM_VK_UBO_ROWS`) pass that hoists repeated scalar loads from the same constant
//! `vec4` row of a read-only `Uniform` `Block` array into a single `OpLoad %v4float` plus
//! `OpCompositeExtract`s.
//!
//! Only rows with at least 2 scalar loads within a function are hoisted so single-word rows do
//! not widen register pressure unnecessarily. Each row load is placed in the lowest common
//! dominator block of its uses within that function. Fails closed (returns `None` or skips the
//! offending variable/row) whenever decorations, memory operands, or writes violate the contract.

use crate::operands::Ids;
use crate::spv::*;
use std::collections::{BTreeMap, HashMap, HashSet};

const DEC_VOLATILE: u32 = 22;
const DEC_COHERENT: u32 = 23;
const OP_SOURCE_CONTINUED: u32 = 2;
const OP_SOURCE: u32 = 3;
const OP_SOURCE_EXTENSION: u32 = 4;
const OP_STRING: u32 = 7;
const OP_MODULE_PROCESSED: u32 = 330;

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
fn is_forbidden_dec(dec: u32) -> bool {
    matches!(
        dec,
        DEC_RELAXED_PRECISION | DEC_VOLATILE | DEC_COHERENT | DEC_NON_UNIFORM
    )
}

#[inline]
fn insn_slice(w: &[u32], at: usize) -> &[u32] {
    let len = (w[at] >> 16) as usize;
    &w[at..at + len]
}

fn def_word(w: &[u32], def_at: &[usize], id: u32, k: usize) -> u32 {
    let Some(&at) = def_at.get(id as usize) else {
        return 0;
    };
    if at == 0 {
        return 0;
    }
    let len = (w[at] >> 16) as usize;
    if k < len { w[at + k] } else { 0 }
}

fn def_op(w: &[u32], def_at: &[usize], id: u32) -> u32 {
    def_word(w, def_at, id, 0) & 0xffff
}

fn is_f32(w: &[u32], def_at: &[usize], ty: u32) -> bool {
    def_op(w, def_at, ty) == OP_TYPE_FLOAT && def_word(w, def_at, ty, 2) == 32
}

fn is_v4f32(w: &[u32], def_at: &[usize], ty: u32) -> bool {
    def_op(w, def_at, ty) == OP_TYPE_VECTOR
        && def_word(w, def_at, ty, 3) == 4
        && is_f32(w, def_at, def_word(w, def_at, ty, 2))
}

fn is_i32_ty(w: &[u32], def_at: &[usize], ty: u32) -> bool {
    def_op(w, def_at, ty) == OP_TYPE_INT && def_word(w, def_at, ty, 2) == 32
}

/// Decodes a 32-bit signed or unsigned `OpConstant` as a non-negative `u32`.
/// Negative signed values return `None`.
fn const_nonneg_u32(w: &[u32], def_at: &[usize], id: u32) -> Option<u32> {
    if def_op(w, def_at, id) != OP_CONSTANT {
        return None;
    }
    let ty = def_word(w, def_at, id, 1);
    if !is_i32_ty(w, def_at, ty) {
        return None;
    }
    let raw = def_word(w, def_at, id, 3);
    let signedness = def_word(w, def_at, ty, 3);
    if signedness != 0 && (raw as i32) < 0 {
        return None;
    }
    Some(raw)
}

#[derive(Clone, Copy)]
struct UboVarInfo {
    array_len: u32,
}

#[derive(Clone, Copy)]
struct ScalarLoad {
    block_idx: usize,
    chain_id: u32,
    chain_at: usize,
    load_id: u32,
    load_at: usize,
    var_id: u32,
    m0_id: u32,
    row_id: u32,
    comp_val: u32,
}

struct BlockRange {
    label_id: u32,
    start: usize,
    end: usize,
    succs: Vec<usize>,
}

struct DomInfo {
    rpo_pos: Vec<usize>,
    idom: Vec<Option<usize>>,
}

fn intersect(mut b1: usize, mut b2: usize, rpo_pos: &[usize], idom: &[Option<usize>]) -> usize {
    while b1 != b2 {
        while rpo_pos[b1] > rpo_pos[b2] {
            b1 = idom[b1].unwrap_or(b1);
        }
        while rpo_pos[b2] > rpo_pos[b1] {
            b2 = idom[b2].unwrap_or(b2);
        }
    }
    b1
}

/// Computes reachability and immediate dominators via Cooper-Harvey-Kennedy.
fn compute_dominators(blocks: &[BlockRange]) -> DomInfo {
    let n = blocks.len();
    if n == 0 {
        return DomInfo {
            rpo_pos: Vec::new(),
            idom: Vec::new(),
        };
    }
    let mut visited = vec![false; n];
    let mut postorder = Vec::with_capacity(n);
    // Iterative DFS to avoid blowing the stack on large shaders.
    let mut stack = vec![(0usize, 0usize)];
    visited[0] = true;
    while let Some((b, si)) = stack.last_mut() {
        let blk = &blocks[*b];
        if *si < blk.succs.len() {
            let nxt = blk.succs[*si];
            *si += 1;
            if !visited[nxt] {
                visited[nxt] = true;
                stack.push((nxt, 0));
            }
        } else {
            postorder.push(*b);
            stack.pop();
        }
    }
    let mut rpo = postorder;
    rpo.reverse();
    let mut rpo_pos = vec![usize::MAX; n];
    for (pos, &b) in rpo.iter().enumerate() {
        rpo_pos[b] = pos;
    }

    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (b, blk) in blocks.iter().enumerate() {
        if rpo_pos[b] == usize::MAX {
            continue;
        }
        for &s in &blk.succs {
            if rpo_pos[s] != usize::MAX {
                preds[s].push(b);
            }
        }
    }

    let mut idom: Vec<Option<usize>> = vec![None; n];
    idom[0] = Some(0);
    let mut changed = true;
    while changed {
        changed = false;
        for &b in rpo.iter().skip(1) {
            let mut new_idom: Option<usize> = None;
            for &p in &preds[b] {
                if idom[p].is_some() {
                    new_idom = Some(match new_idom {
                        None => p,
                        Some(cur) => intersect(p, cur, &rpo_pos, &idom),
                    });
                }
            }
            if new_idom.is_some() && new_idom != idom[b] {
                idom[b] = new_idom;
                changed = true;
            }
        }
    }
    DomInfo { rpo_pos, idom }
}

fn lcd(blocks: &[usize], dom: &DomInfo) -> Option<usize> {
    let mut cur = *blocks.first()?;
    if dom.rpo_pos[cur] == usize::MAX {
        return None;
    }
    for &b in blocks.iter().skip(1) {
        if dom.rpo_pos[b] == usize::MAX {
            return None;
        }
        cur = intersect(cur, b, &dom.rpo_pos, &dom.idom);
    }
    Some(cur)
}

#[derive(Clone, Copy)]
struct HoistDef {
    var_id: u32,
    m0_id: u32,
    row_id: u32,
    ptr_id: u32,
    vec_id: u32,
}

#[derive(Clone, Copy)]
struct LoadReplace {
    load_id: u32,
    vec_id: u32,
    comp_val: u32,
}

/// Hoists repeated constant-row scalar loads from read-only `Uniform` `Block` `vec4` arrays into
/// one `OpLoad %v4float` per `(var, 0, row)` per function plus `OpCompositeExtract`s.
///
/// Returns `Some((rewritten_words, hoisted_row_count, replaced_load_count))` if at least one row
/// was hoisted, otherwise `None` (module untouched).
pub(crate) fn hoist_ubo_rows(words: &[u32]) -> Option<(Vec<u32>, usize, usize)> {
    if words.len() < 5 || words[0] != SPV_MAGIC {
        return None;
    }
    let bound = words[3];
    if bound == 0 || bound > 0x0040_0000 {
        return None;
    }

    let mut first_fn = words.len();
    let mut def_at = crate::words::table::<usize>(bound as usize)?;
    let mut ids = Ids::default();

    // Pass 1: validate instruction stream, record result definitions, and collect decorations.
    let mut has_block: HashSet<u32> = HashSet::new();
    let mut has_buffer_block: HashSet<u32> = HashSet::new();
    let mut array_stride: HashMap<u32, u32> = HashMap::new();
    let mut member0_offset: HashMap<u32, u32> = HashMap::new();
    let mut forbidden_id: HashSet<u32> = HashSet::new();
    let mut forbidden_m0: HashSet<u32> = HashSet::new();
    let mut group_dec_targets: HashSet<u32> = HashSet::new();
    let mut has_any_dec: HashSet<u32> = HashSet::new();
    let mut has_name: HashSet<u32> = HashSet::new();
    let mut fns: Vec<(usize, usize)> = Vec::new();
    let mut open_fn: Option<usize> = None;

    let mut f32_ty = 0u32;
    let mut v4f32_ty = 0u32;
    let mut ptr_u_f32_ty = 0u32;
    let mut ptr_u_v4f32_ty = 0u32;

    let mut i = 5usize;
    while i < words.len() {
        let len = (words[i] >> 16) as usize;
        if len == 0 || i + len > words.len() {
            return None;
        }
        let ins = &words[i..i + len];
        let op = ins[0] & 0xffff;
        if op == OP_FUNCTION {
            if first_fn == words.len() {
                first_fn = i;
            }
            if open_fn.is_some() || ins.len() < 5 {
                return None;
            }
            open_fn = Some(i);
        } else if op == OP_FUNCTION_END {
            let start = open_fn.take()?;
            fns.push((start, i + len));
        }
        if let Some(res) = result_id(op, ins)
            && (res as usize) < def_at.len()
        {
            def_at[res as usize] = i;
        }
        match op {
            OP_DECORATE if ins.len() >= 3 => {
                let target = ins[1];
                let dec = ins[2];
                has_any_dec.insert(target);
                if dec == DEC_BLOCK {
                    has_block.insert(target);
                } else if dec == DEC_BUFFER_BLOCK {
                    has_buffer_block.insert(target);
                } else if dec == DEC_ARRAY_STRIDE && ins.len() >= 4 {
                    array_stride.insert(target, ins[3]);
                } else if is_forbidden_dec(dec) {
                    forbidden_id.insert(target);
                }
            }
            OP_MEMBER_DECORATE if ins.len() >= 4 => {
                let target = ins[1];
                let member = ins[2];
                let dec = ins[3];
                if member == 0 {
                    if dec == DEC_OFFSET && ins.len() >= 5 {
                        member0_offset.insert(target, ins[4]);
                    } else if is_forbidden_dec(dec) {
                        forbidden_m0.insert(target);
                    }
                }
            }
            OP_GROUP_DECORATE | OP_GROUP_MEMBER_DECORATE => {
                for &t in ins.iter().skip(2) {
                    group_dec_targets.insert(t);
                }
            }
            OP_DECORATE_ID if ins.len() >= 3 => {
                has_any_dec.insert(ins[1]);
                if is_forbidden_dec(ins[2]) {
                    forbidden_id.insert(ins[1]);
                }
            }
            OP_DECORATE_STRING if ins.len() >= 2 => {
                has_any_dec.insert(ins[1]);
            }
            OP_NAME if ins.len() >= 2 => {
                has_name.insert(ins[1]);
            }
            _ => {}
        }
        i += len;
    }
    if open_fn.is_some() || fns.is_empty() {
        return None;
    }

    // Identify float, v4float, and uniform pointer types.
    i = 5;
    while i < first_fn {
        let ins = insn_slice(words, i);
        let op = ins[0] & 0xffff;
        if op == OP_TYPE_FLOAT && ins.len() >= 3 && ins[2] == 32 {
            f32_ty = ins[1];
        } else if op == OP_TYPE_VECTOR && ins.len() >= 4 && ins[3] == 4 && is_f32(words, &def_at, ins[2]) {
            v4f32_ty = ins[1];
        } else if op == OP_TYPE_POINTER && ins.len() >= 4 && ins[2] == SC_UNIFORM {
            if is_f32(words, &def_at, ins[3]) {
                ptr_u_f32_ty = ins[1];
            } else if is_v4f32(words, &def_at, ins[3])
                && !forbidden_id.contains(&ins[1])
                && !group_dec_targets.contains(&ins[1])
            {
                ptr_u_v4f32_ty = ins[1];
            }
        }
        i += ins.len();
    }
    if f32_ty == 0 || v4f32_ty == 0 || ptr_u_f32_ty == 0 {
        return None;
    }

    // Identify candidate read-only Uniform Block variables whose member 0 is OpTypeArray %v4float N.
    let mut cand_vars: HashMap<u32, UboVarInfo> = HashMap::new();
    i = 5;
    while i < first_fn {
        let ins = insn_slice(words, i);
        if (ins[0] & 0xffff) == OP_VARIABLE && ins.len() >= 4 && ins[3] == SC_UNIFORM {
            let ptr_ty = ins[1];
            let var_id = ins[2];
            if def_op(words, &def_at, ptr_ty) == OP_TYPE_POINTER
                && def_word(words, &def_at, ptr_ty, 2) == SC_UNIFORM
            {
                let struct_ty = def_word(words, &def_at, ptr_ty, 3);
                if def_op(words, &def_at, struct_ty) == OP_TYPE_STRUCT
                    && has_block.contains(&struct_ty)
                    && !has_buffer_block.contains(&struct_ty)
                    && member0_offset.get(&struct_ty) == Some(&0)
                    && !forbidden_id.contains(&var_id)
                    && !forbidden_id.contains(&struct_ty)
                    && !forbidden_m0.contains(&struct_ty)
                    && !group_dec_targets.contains(&var_id)
                    && !group_dec_targets.contains(&struct_ty)
                {
                    let arr_ty = def_word(words, &def_at, struct_ty, 2);
                    if def_op(words, &def_at, arr_ty) == OP_TYPE_ARRAY
                        && is_v4f32(words, &def_at, def_word(words, &def_at, arr_ty, 2))
                        && array_stride.get(&arr_ty) == Some(&16)
                        && !forbidden_id.contains(&arr_ty)
                        && !group_dec_targets.contains(&arr_ty)
                        && let Some(arr_len) =
                            const_nonneg_u32(words, &def_at, def_word(words, &def_at, arr_ty, 3))
                        && arr_len > 0
                    {
                        cand_vars.insert(var_id, UboVarInfo { array_len: arr_len });
                    }
                }
            }
        }
        i += ins.len();
    }
    if cand_vars.is_empty() {
        return None;
    }

    // Track root variable for pointer derivations across the whole module to reject any
    // write/atomic/copy through a candidate UBO variable, and count uses of every result ID.
    let mut use_count = crate::words::table::<u32>(bound as usize)?;
    let mut ptr_root: HashMap<u32, u32> = HashMap::new();
    let mut written_vars: HashSet<u32> = HashSet::new();
    i = first_fn;
    while i < words.len() {
        let ins = insn_slice(words, i);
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
            let base = ins[3];
            let root = ptr_root.get(&base).copied().unwrap_or(base);
            if cand_vars.contains_key(&root) {
                ptr_root.insert(ins[2], root);
            }
        }
        ids.read(ins);
        for &pos in &ids.positions {
            let id = ins[pos as usize];
            if (id as usize) < use_count.len() {
                use_count[id as usize] = use_count[id as usize].saturating_add(1);
            }
        }
        if matches!(
            op,
            OP_STORE | OP_ATOMIC_STORE | OP_COPY_MEMORY | OP_COPY_MEMORY_SIZED
        ) && ins.len() >= 2
        {
            let p = ins[1];
            let root = ptr_root.get(&p).copied().unwrap_or(p);
            if cand_vars.contains_key(&root) {
                written_vars.insert(root);
            }
        } else if ((OP_ATOMIC_LOAD..=OP_ATOMIC_XOR).contains(&op)
            || matches!(op, OP_ATOMIC_FMIN_EXT | OP_ATOMIC_FMAX_EXT | OP_ATOMIC_FADD_EXT))
            && ins.len() >= 4
        {
            let p = ins[3];
            let root = ptr_root.get(&p).copied().unwrap_or(p);
            if cand_vars.contains_key(&root) {
                written_vars.insert(root);
            }
        }
        i += ins.len();
    }
    for v in written_vars {
        cand_vars.remove(&v);
    }
    if cand_vars.is_empty() {
        return None;
    }

    // Per-function analysis and rewrite planning.
    let mut nb = bound;
    let mut inserts_by_label: HashMap<u32, Vec<HoistDef>> = HashMap::new();
    let mut replace_loads: HashMap<usize, LoadReplace> = HashMap::new();
    let mut dead_chains: HashSet<usize> = HashSet::new();
    let mut hoisted_rows = 0usize;
    let mut replaced_loads = 0usize;

    for &(fn_start, fn_end) in &fns {
        let mut blocks: Vec<BlockRange> = Vec::new();
        let mut label_to_idx: HashMap<u32, usize> = HashMap::new();
        let mut cur_start = None;
        let mut cur_label = 0u32;
        let mut k = fn_start;
        while k < fn_end {
            let ins = insn_slice(words, k);
            let op = ins[0] & 0xffff;
            if op == OP_LABEL && ins.len() >= 2 {
                if let Some(s) = cur_start {
                    blocks.push(BlockRange {
                        label_id: cur_label,
                        start: s,
                        end: k,
                        succs: Vec::new(),
                    });
                }
                cur_label = ins[1];
                cur_start = Some(k);
                label_to_idx.insert(cur_label, blocks.len());
            } else if is_term(op)
                && let Some(s) = cur_start.take()
            {
                blocks.push(BlockRange {
                    label_id: cur_label,
                    start: s,
                    end: k + ins.len(),
                    succs: Vec::new(),
                });
            }
            k += ins.len();
        }
        if blocks.is_empty() {
            continue;
        }
        // Build successor edges (fail closed on unknown OpSwitch selector width).
        let mut switch_ok = true;
        for blk in &mut blocks {
            let mut m = blk.start;
            while m < blk.end {
                let ins = insn_slice(words, m);
                let op = ins[0] & 0xffff;
                if op == OP_BRANCH && ins.len() >= 2 {
                    if let Some(&t) = label_to_idx.get(&ins[1]) {
                        blk.succs.push(t);
                    }
                } else if op == OP_BRANCH_CONDITIONAL && ins.len() >= 4 {
                    if let Some(&t1) = label_to_idx.get(&ins[2]) {
                        blk.succs.push(t1);
                    }
                    if let Some(&t2) = label_to_idx.get(&ins[3])
                        && ins[3] != ins[2]
                    {
                        blk.succs.push(t2);
                    }
                } else if op == OP_SWITCH && ins.len() >= 3 {
                    let sel_id = ins[1];
                    let sel_ty = def_word(words, &def_at, sel_id, 1);
                    let sel_width = if def_op(words, &def_at, sel_ty) == OP_TYPE_INT {
                        def_word(words, &def_at, sel_ty, 2)
                    } else {
                        0
                    };
                    let (start_p, step) = if (1..=32).contains(&sel_width) {
                        (4usize, 2usize)
                    } else if sel_width == 64 {
                        (5usize, 3usize)
                    } else {
                        switch_ok = false;
                        break;
                    };
                    if let Some(&def) = label_to_idx.get(&ins[2]) {
                        blk.succs.push(def);
                    }
                    let mut p = start_p;
                    while p < ins.len() {
                        if let Some(&t) = label_to_idx.get(&ins[p])
                            && !blk.succs.contains(&t)
                        {
                            blk.succs.push(t);
                        }
                        p += step;
                    }
                }
                m += ins.len();
            }
            if !switch_ok {
                break;
            }
        }
        if !switch_ok {
            continue;
        }
        let dom = compute_dominators(&blocks);

        // Collect eligible scalar loads in reachable blocks of this function.
        let mut by_row: BTreeMap<(u32, u32), Vec<ScalarLoad>> = BTreeMap::new();
        for (bi, blk) in blocks.iter().enumerate() {
            if dom.rpo_pos[bi] == usize::MAX {
                continue;
            }
            let mut m = blk.start;
            while m < blk.end {
                let ins = insn_slice(words, m);
                let op = ins[0] & 0xffff;
                if op == OP_LOAD && ins.len() == 4 && ins[1] == f32_ty {
                    let load_id = ins[2];
                    let chain_id = ins[3];
                    if !forbidden_id.contains(&load_id)
                        && !forbidden_id.contains(&chain_id)
                        && !has_any_dec.contains(&chain_id)
                        && (chain_id as usize) < use_count.len()
                        && use_count[chain_id as usize] == 1
                        && let Some(&chain_at) = def_at.get(chain_id as usize)
                        && chain_at >= fn_start
                        && chain_at < fn_end
                    {
                        let cins = insn_slice(words, chain_at);
                        let cop = cins[0] & 0xffff;
                        if matches!(cop, OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN)
                            && cins.len() == 7
                            && cins[1] == ptr_u_f32_ty
                            && let Some(info) = cand_vars.get(&cins[3])
                            && const_nonneg_u32(words, &def_at, cins[4]) == Some(0)
                            && let Some(row_val) = const_nonneg_u32(words, &def_at, cins[5])
                            && row_val < info.array_len
                            && let Some(comp_val) = const_nonneg_u32(words, &def_at, cins[6])
                            && comp_val < 4
                        {
                            by_row.entry((cins[3], row_val)).or_default().push(ScalarLoad {
                                block_idx: bi,
                                chain_id,
                                chain_at,
                                load_id,
                                load_at: m,
                                var_id: cins[3],
                                m0_id: cins[4],
                                row_id: cins[5],
                                comp_val,
                            });
                        }
                    }
                }
                m += ins.len();
            }
        }

        for (_, loads) in by_row {
            if loads.len() < 2 {
                continue;
            }
            let bidxs: Vec<usize> = loads.iter().map(|l| l.block_idx).collect();
            let Some(lcd_bi) = lcd(&bidxs, &dom) else {
                continue;
            };
            // Only hoist when `lcd_bi` itself already executes a load of this row so we never
            // speculatively hoist loads above control-flow guards.
            if !bidxs.contains(&lcd_bi) {
                continue;
            }
            let first = loads[0];
            let ptr_id = nb;
            let vec_id = nb + 1;
            nb += 2;
            inserts_by_label
                .entry(blocks[lcd_bi].label_id)
                .or_default()
                .push(HoistDef {
                    var_id: first.var_id,
                    m0_id: first.m0_id,
                    row_id: first.row_id,
                    ptr_id,
                    vec_id,
                });
            hoisted_rows += 1;
            for l in loads {
                replace_loads.insert(
                    l.load_at,
                    LoadReplace {
                        load_id: l.load_id,
                        vec_id,
                        comp_val: l.comp_val,
                    },
                );
                if !has_name.contains(&l.chain_id) {
                    dead_chains.insert(l.chain_at);
                }
                replaced_loads += 1;
            }
        }
    }

    if hoisted_rows == 0 {
        return None;
    }

    let mk_ptr_u_v4 = if ptr_u_v4f32_ty == 0 {
        let id = nb;
        nb += 1;
        ptr_u_v4f32_ty = id;
        id
    } else {
        0
    };

    // Emit rewritten module.
    let mut out = Vec::with_capacity(words.len() + hoisted_rows * 10 + 8);
    out.extend_from_slice(&words[..5]);

    let mut pending_inserts: Option<&[HoistDef]> = None;

    i = 5;
    while i < words.len() {
        let ins = insn_slice(words, i);
        let op = ins[0] & 0xffff;
        if i == first_fn && mk_ptr_u_v4 != 0 {
            out.extend_from_slice(&[hdr(4, OP_TYPE_POINTER), mk_ptr_u_v4, SC_UNIFORM, v4f32_ty]);
        }
        if op == OP_LABEL && ins.len() >= 2 {
            pending_inserts = inserts_by_label.get(&ins[1]).map(Vec::as_slice);
            out.extend_from_slice(ins);
            i += ins.len();
            continue;
        }
        // Place hoisted loads right after all leading OpVariable / OpPhi instructions of the block.
        if let Some(defs) = pending_inserts
            && !matches!(op, OP_VARIABLE | OP_PHI)
        {
            for d in defs {
                out.extend_from_slice(&[
                    hdr(6, OP_ACCESS_CHAIN),
                    ptr_u_v4f32_ty,
                    d.ptr_id,
                    d.var_id,
                    d.m0_id,
                    d.row_id,
                    hdr(4, OP_LOAD),
                    v4f32_ty,
                    d.vec_id,
                    d.ptr_id,
                ]);
            }
            pending_inserts = None;
        }
        if dead_chains.contains(&i) {
            i += ins.len();
            continue;
        }
        if let Some(rep) = replace_loads.get(&i) {
            out.extend_from_slice(&[
                hdr(5, OP_COMPOSITE_EXTRACT),
                f32_ty,
                rep.load_id,
                rep.vec_id,
                rep.comp_val,
            ]);
            i += ins.len();
            continue;
        }
        out.extend_from_slice(ins);
        i += ins.len();
    }
    out[3] = nb;
    Some((out, hoisted_rows, replaced_loads))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_str(op: u32, s: &str) -> Vec<u32> {
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        while b.len() % 4 != 0 {
            b.push(0);
        }
        let mut w = Vec::with_capacity(1 + b.len() / 4);
        w.push(hdr(1 + b.len() / 4, op));
        for chunk in b.chunks_exact(4) {
            w.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }
        w
    }

    fn build_ubo_module(
        dec_block: u32,
        stride: u32,
        offset: u32,
        extra_dec: Option<(u32, u32)>,
        load_mem_ops: &[u32],
        rows_and_comps: &[(u32, u32)],
        use_signed_row: bool,
    ) -> Vec<u32> {
        // IDs:
        // 1=void, 2=fn_void, 3=float, 4=v4float, 5=uint, 6=int
        // 7=uint_4(len), 8=arr, 9=struct, 10=ptr_u_struct, 11=var
        // 12=ptr_u_f32, 13=int_0, 14=fn_main, 15=lbl
        let mut nb = 16u32;
        let mut row_ids = HashMap::new();
        let mut comp_ids = HashMap::new();
        let mut consts = Vec::new();
        for &(r, c) in rows_and_comps {
            row_ids.entry(r).or_insert_with(|| {
                let id = nb;
                nb += 1;
                let ty = if use_signed_row { 6 } else { 5 };
                consts.extend_from_slice(&[hdr(4, OP_CONSTANT), ty, id, r]);
                id
            });
            comp_ids.entry(c).or_insert_with(|| {
                let id = nb;
                nb += 1;
                consts.extend_from_slice(&[hdr(4, OP_CONSTANT), 6, id, c]);
                id
            });
        }
        let mut body = Vec::new();
        let mut sum_acc = 0u32;
        let f_zero = nb;
        nb += 1;
        consts.extend_from_slice(&[hdr(4, OP_CONSTANT), 3, f_zero, 0]);
        for &(r, c) in rows_and_comps {
            let p = nb;
            let v = nb + 1;
            nb += 2;
            body.extend_from_slice(&[
                hdr(7, OP_ACCESS_CHAIN), 12, p, 11, 13, row_ids[&r], comp_ids[&c],
                hdr(4 + load_mem_ops.len(), OP_LOAD), 3, v, p,
            ]);
            body.extend_from_slice(load_mem_ops);
            if sum_acc == 0 {
                sum_acc = v;
            } else {
                let s = nb;
                nb += 1;
                body.extend_from_slice(&[hdr(5, OP_F_ADD), 3, s, sum_acc, v]);
                sum_acc = s;
            }
        }
        let mut w = vec![SPV_MAGIC, SPV_VERSION_1_3, 0, nb, 0];
        w.extend_from_slice(&[
            hdr(2, OP_CAPABILITY), 1,
            hdr(3, OP_MEMORY_MODEL), 0, 1,
        ]);
        let mut ep = vec![hdr(4, OP_ENTRY_POINT), MODEL_COMPUTE, 14];
        let name = mk_str(0, "main");
        ep[0] = hdr(3 + name.len() - 1, OP_ENTRY_POINT);
        ep.extend_from_slice(&name[1..]);
        w.extend_from_slice(&ep);
        w.extend_from_slice(&[
            hdr(6, OP_EXECUTION_MODE), 14, EM_LOCAL_SIZE, 1, 1, 1,
            hdr(4, OP_DECORATE), 8, DEC_ARRAY_STRIDE, stride,
            hdr(3, OP_DECORATE), 9, dec_block,
            hdr(5, OP_MEMBER_DECORATE), 9, 0, DEC_OFFSET, offset,
            hdr(4, OP_DECORATE), 11, DEC_DESCRIPTOR_SET, 0,
            hdr(4, OP_DECORATE), 11, DEC_BINDING, 0,
        ]);
        if let Some((target, dec)) = extra_dec {
            w.extend_from_slice(&[hdr(3, OP_DECORATE), target, dec]);
        }
        w.extend_from_slice(&[
            hdr(2, OP_TYPE_VOID), 1,
            hdr(3, OP_TYPE_FUNCTION), 2, 1,
            hdr(3, OP_TYPE_FLOAT), 3, 32,
            hdr(4, OP_TYPE_VECTOR), 4, 3, 4,
            hdr(4, OP_TYPE_INT), 5, 32, 0,
            hdr(4, OP_TYPE_INT), 6, 32, 1,
            hdr(4, OP_CONSTANT), 5, 7, 4,
            hdr(4, OP_TYPE_ARRAY), 8, 4, 7,
            hdr(3, OP_TYPE_STRUCT), 9, 8,
            hdr(4, OP_TYPE_POINTER), 10, SC_UNIFORM, 9,
            hdr(4, OP_VARIABLE), 10, 11, SC_UNIFORM,
            hdr(4, OP_TYPE_POINTER), 12, SC_UNIFORM, 3,
            hdr(4, OP_CONSTANT), 6, 13, 0,
        ]);
        w.extend_from_slice(&consts);
        w.extend_from_slice(&[
            hdr(5, OP_FUNCTION), 1, 14, 0, 2,
            hdr(2, OP_LABEL), 15,
        ]);
        w.extend_from_slice(&body);
        w.extend_from_slice(&[hdr(1, OP_RETURN), hdr(1, OP_FUNCTION_END)]);
        w
    }

    #[test]
    fn hoists_repeated_rows_and_skips_single_load_rows() {
        let w = build_ubo_module(
            DEC_BLOCK,
            16,
            0,
            None,
            &[],
            &[(0, 0), (0, 2), (1, 1), (2, 0), (2, 1), (2, 3)],
            true,
        );
        let (out, rows, loads) = hoist_ubo_rows(&w).expect("should hoist");
        assert_eq!(rows, 2);
        assert_eq!(loads, 5);
        assert!(out[3] > w[3]);
        // Count OpLoad %v4float (4) and OpCompositeExtract.
        let mut v4_loads = 0;
        let mut extracts = 0;
        let mut i = 5;
        while i < out.len() {
            let ins = insn_slice(&out, i);
            match ins[0] & 0xffff {
                OP_LOAD if ins[1] == 4 => v4_loads += 1,
                OP_COMPOSITE_EXTRACT => extracts += 1,
                _ => {}
            }
            i += ins.len();
        }
        assert_eq!(v4_loads, 2);
        assert_eq!(extracts, 5);
    }

    #[test]
    fn handles_unsigned_row_constants() {
        let w = build_ubo_module(DEC_BLOCK, 16, 0, None, &[], &[(2, 0), (2, 3)], false);
        let (_, rows, loads) = hoist_ubo_rows(&w).expect("unsigned rows");
        assert_eq!((rows, loads), (1, 2));
    }

    #[test]
    fn fails_closed_on_invalid_contract() {
        // BufferBlock instead of Block.
        assert!(hoist_ubo_rows(&build_ubo_module(
            DEC_BUFFER_BLOCK,
            16,
            0,
            None,
            &[],
            &[(0, 0), (0, 1)],
            true
        ))
        .is_none());
        // Wrong ArrayStride.
        assert!(hoist_ubo_rows(&build_ubo_module(
            DEC_BLOCK,
            32,
            0,
            None,
            &[],
            &[(0, 0), (0, 1)],
            true
        ))
        .is_none());
        // Wrong Offset.
        assert!(hoist_ubo_rows(&build_ubo_module(
            DEC_BLOCK,
            16,
            16,
            None,
            &[],
            &[(0, 0), (0, 1)],
            true
        ))
        .is_none());
        // Forbidden decorations on var / struct / arr.
        for dec in [DEC_VOLATILE, DEC_COHERENT, DEC_NON_UNIFORM, DEC_RELAXED_PRECISION] {
            assert!(hoist_ubo_rows(&build_ubo_module(
                DEC_BLOCK,
                16,
                0,
                Some((11, dec)),
                &[],
                &[(0, 0), (0, 1)],
                true
            ))
            .is_none());
        }
        // Non-empty OpLoad memory operands (Aligned 4 = 0x2, 4).
        assert!(hoist_ubo_rows(&build_ubo_module(
            DEC_BLOCK,
            16,
            0,
            None,
            &[0x2, 4],
            &[(0, 0), (0, 1)],
            true
        ))
        .is_none());
        // Out-of-bounds row index.
        assert!(hoist_ubo_rows(&build_ubo_module(
            DEC_BLOCK,
            16,
            0,
            None,
            &[],
            &[(4, 0), (4, 1)],
            true
        ))
        .is_none());
        // Out-of-bounds component index.
        assert!(hoist_ubo_rows(&build_ubo_module(
            DEC_BLOCK,
            16,
            0,
            None,
            &[],
            &[(0, 4), (0, 4)],
            true
        ))
        .is_none());
        // Only single-load rows.
        assert!(hoist_ubo_rows(&build_ubo_module(
            DEC_BLOCK,
            16,
            0,
            None,
            &[],
            &[(0, 0), (1, 1)],
            true
        ))
        .is_none());
    }

    #[test]
    fn fails_closed_on_store_through_ubo() {
        let mut w = build_ubo_module(DEC_BLOCK, 16, 0, None, &[], &[(0, 0), (0, 1)], true);
        let nb = w[3];
        let p = nb;
        let f_zero = nb + 1;
        // Inject OpConstant float 0.0 before first function and OpStore %p %f_zero before OpReturn.
        let fn_at = {
            let mut i = 5;
            while (w[i] & 0xffff) != OP_FUNCTION {
                i += (w[i] >> 16) as usize;
            }
            i
        };
        let mut out = w[..fn_at].to_vec();
        out.extend_from_slice(&[hdr(4, OP_CONSTANT), 3, f_zero, 0]);
        let ret_at = w.len() - 2;
        out.extend_from_slice(&w[fn_at..ret_at]);
        out.extend_from_slice(&[
            hdr(7, OP_ACCESS_CHAIN), 12, p, 11, 13, 13, 13,
            hdr(3, OP_STORE), p, f_zero,
            hdr(1, OP_RETURN), hdr(1, OP_FUNCTION_END),
        ]);
        out[3] = nb + 2;
        w = out;
        assert!(hoist_ubo_rows(&w).is_none());
    }

    #[test]
    fn skips_speculative_hoist_across_separate_guards() {
        // if (cond) { load ubo[0].x; } else { load ubo[0].y; }
        // Neither branch dominates the other and the entry block has no load of row 0.
        let mut w = vec![SPV_MAGIC, SPV_VERSION_1_3, 0, 40, 0];
        w.extend_from_slice(&[
            hdr(2, OP_CAPABILITY), 1,
            hdr(3, OP_MEMORY_MODEL), 0, 1,
        ]);
        let name = mk_str(0, "main");
        w.push(hdr(3 + name.len() - 1, OP_ENTRY_POINT));
        w.push(MODEL_COMPUTE);
        w.push(14);
        w.extend_from_slice(&name[1..]);
        w.extend_from_slice(&[
            hdr(6, OP_EXECUTION_MODE), 14, EM_LOCAL_SIZE, 1, 1, 1,
            hdr(4, OP_DECORATE), 8, DEC_ARRAY_STRIDE, 16,
            hdr(3, OP_DECORATE), 9, DEC_BLOCK,
            hdr(5, OP_MEMBER_DECORATE), 9, 0, DEC_OFFSET, 0,
            hdr(2, OP_TYPE_VOID), 1,
            hdr(3, OP_TYPE_FUNCTION), 2, 1,
            hdr(3, OP_TYPE_FLOAT), 3, 32,
            hdr(4, OP_TYPE_VECTOR), 4, 3, 4,
            hdr(4, OP_TYPE_INT), 5, 32, 0,
            hdr(4, OP_TYPE_INT), 6, 32, 1,
            hdr(2, OP_TYPE_BOOL), 20,
            hdr(4, OP_CONSTANT), 5, 7, 4,
            hdr(4, OP_TYPE_ARRAY), 8, 4, 7,
            hdr(3, OP_TYPE_STRUCT), 9, 8,
            hdr(4, OP_TYPE_POINTER), 10, SC_UNIFORM, 9,
            hdr(4, OP_VARIABLE), 10, 11, SC_UNIFORM,
            hdr(4, OP_TYPE_POINTER), 12, SC_UNIFORM, 3,
            hdr(4, OP_CONSTANT), 6, 13, 0,
            hdr(4, OP_CONSTANT), 6, 21, 1,
            hdr(3, OP_CONSTANT_TRUE), 20, 22,
            hdr(5, OP_FUNCTION), 1, 14, 0, 2,
            hdr(2, OP_LABEL), 15,
            hdr(3, OP_SELECTION_MERGE), 26, 0,
            hdr(4, OP_BRANCH_CONDITIONAL), 22, 23, 24,
            hdr(2, OP_LABEL), 23,
            hdr(7, OP_ACCESS_CHAIN), 12, 30, 11, 13, 13, 13,
            hdr(4, OP_LOAD), 3, 31, 30,
            hdr(2, OP_BRANCH), 26,
            hdr(2, OP_LABEL), 24,
            hdr(7, OP_ACCESS_CHAIN), 12, 32, 11, 13, 13, 21,
            hdr(4, OP_LOAD), 3, 33, 32,
            hdr(2, OP_BRANCH), 26,
            hdr(2, OP_LABEL), 26,
            hdr(1, OP_RETURN),
            hdr(1, OP_FUNCTION_END),
        ]);
        assert!(hoist_ubo_rows(&w).is_none());
    }

    #[test]
    fn handles_64bit_op_switch_without_misreading_literal_high_word() {
        let mut w = vec![SPV_MAGIC, SPV_VERSION_1_3, 0, 50, 0];
        w.extend_from_slice(&[
            hdr(2, OP_CAPABILITY), 1,
            hdr(2, OP_CAPABILITY), 11, // Int64
            hdr(3, OP_MEMORY_MODEL), 0, 1,
        ]);
        let name = mk_str(0, "main");
        w.push(hdr(3 + name.len() - 1, OP_ENTRY_POINT));
        w.push(MODEL_COMPUTE);
        w.push(14);
        w.extend_from_slice(&name[1..]);
        w.extend_from_slice(&[
            hdr(6, OP_EXECUTION_MODE), 14, EM_LOCAL_SIZE, 1, 1, 1,
            hdr(4, OP_DECORATE), 8, DEC_ARRAY_STRIDE, 16,
            hdr(3, OP_DECORATE), 9, DEC_BLOCK,
            hdr(5, OP_MEMBER_DECORATE), 9, 0, DEC_OFFSET, 0,
            hdr(2, OP_TYPE_VOID), 1,
            hdr(3, OP_TYPE_FUNCTION), 2, 1,
            hdr(3, OP_TYPE_FLOAT), 3, 32,
            hdr(4, OP_TYPE_VECTOR), 4, 3, 4,
            hdr(4, OP_TYPE_INT), 5, 32, 0,
            hdr(4, OP_TYPE_INT), 6, 32, 1,
            hdr(4, OP_TYPE_INT), 20, 64, 0,
            hdr(4, OP_CONSTANT), 5, 7, 4,
            hdr(4, OP_TYPE_ARRAY), 8, 4, 7,
            hdr(3, OP_TYPE_STRUCT), 9, 8,
            hdr(4, OP_TYPE_POINTER), 10, SC_UNIFORM, 9,
            hdr(4, OP_VARIABLE), 10, 11, SC_UNIFORM,
            hdr(4, OP_TYPE_POINTER), 12, SC_UNIFORM, 3,
            hdr(4, OP_CONSTANT), 6, 13, 0,
            hdr(4, OP_CONSTANT), 6, 21, 1,
            hdr(5, OP_CONSTANT), 20, 22, 0, 0,
            hdr(5, OP_FUNCTION), 1, 14, 0, 2,
            hdr(2, OP_LABEL), 15,
            hdr(7, OP_ACCESS_CHAIN), 12, 30, 11, 13, 13, 13,
            hdr(4, OP_LOAD), 3, 31, 30,
            hdr(3, OP_SELECTION_MERGE), 26, 0,
            // 64-bit switch: literal (1, 0) -> target 24; literal (25, 0) would falsely match lbl 25 if parsed as 32-bit.
            hdr(6, OP_SWITCH), 22, 26, 1, 0, 24,
            hdr(2, OP_LABEL), 24,
            hdr(7, OP_ACCESS_CHAIN), 12, 32, 11, 13, 13, 21,
            hdr(4, OP_LOAD), 3, 33, 32,
            hdr(2, OP_BRANCH), 26,
            hdr(2, OP_LABEL), 26,
            hdr(1, OP_RETURN),
            hdr(1, OP_FUNCTION_END),
        ]);
        let (_, rows, loads) = hoist_ubo_rows(&w).expect("entry block dominates switch target");
        assert_eq!((rows, loads), (1, 2));
    }
}
