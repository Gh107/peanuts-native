// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Clean-room `ClipDistance[0]` lowering for devices lacking `shaderClipDistance` (for example
//! Mali/PowerVR). Strictly no-op when a module does not declare `OpCapability ClipDistance` or
//! `BuiltIn ClipDistance`.
//!
//! Supported vertex layouts:
//! - Standalone `Output` variable (`float` or `float[N]`) decorated `BuiltIn ClipDistance`:
//!   removes `OpCapability ClipDistance` and replaces `BuiltIn ClipDistance` with `Location out_loc`.
//! - Trailing `BuiltIn ClipDistance` member of an `Output` interface struct (such as
//!   `gl_PerVertex`): removes `OpCapability ClipDistance` and the `OpMemberDecorate`, creates a
//!   `Private` backing variable of the same type for existing `OpAccessChain` writes/reads, adds an
//!   `Output float` variable `%clip_out` at `Location out_loc` to the entry point interface, and
//!   stores element 0 (`%clip_out`) before every `OpReturn` of the entry function.
//!
//! Paired fragment lowering:
//! - Declares an `Input float` variable `%clip_in` at `Location in_loc`, adds it to the entry point
//!   interface, and emits `if (%clip_in < 0.0) OpKill` at the start of the entry function (right
//!   after the entry block's leading `Function` `OpVariable` instructions).


const SPV_MAGIC: u32 = 0x0723_0203;
const OP_CAPABILITY: u32 = 17;
const OP_ENTRY_POINT: u32 = 15;
const OP_TYPE_BOOL: u32 = 20;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_FLOAT: u32 = 22;
const OP_TYPE_VECTOR: u32 = 23;
const OP_TYPE_MATRIX: u32 = 24;
const OP_TYPE_ARRAY: u32 = 28;
const OP_TYPE_RUNTIME_ARRAY: u32 = 29;
const OP_TYPE_STRUCT: u32 = 30;
const OP_TYPE_POINTER: u32 = 32;
const OP_CONSTANT: u32 = 43;
const OP_FUNCTION: u32 = 54;
const OP_FUNCTION_END: u32 = 56;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_STORE: u32 = 62;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
const OP_DECORATE: u32 = 71;
const OP_MEMBER_DECORATE: u32 = 72;
const OP_COPY_OBJECT: u32 = 83;
const OP_F_ORD_LESS_THAN: u32 = 184;
const OP_SELECTION_MERGE: u32 = 247;
const OP_LABEL: u32 = 248;
const OP_BRANCH_CONDITIONAL: u32 = 250;
const OP_KILL: u32 = 252;
const OP_RETURN: u32 = 253;

const CAP_CLIP_DISTANCE: u32 = 32;
const SC_INPUT: u32 = 1;
const SC_OUTPUT: u32 = 3;
const SC_PRIVATE: u32 = 6;
const SC_FUNCTION: u32 = 7;
const DEC_RELAXED_PRECISION: u32 = 0;
const DEC_BUILTIN: u32 = 11;
const DEC_NOPERSPECTIVE: u32 = 13;
const DEC_FLAT: u32 = 14;
const DEC_PATCH: u32 = 15;
const DEC_CENTROID: u32 = 16;
const DEC_SAMPLE: u32 = 17;
const DEC_INVARIANT: u32 = 18;
const DEC_STREAM: u32 = 29;
const DEC_LOCATION: u32 = 30;
const DEC_COMPONENT: u32 = 31;
const DEC_INDEX: u32 = 32;
const DEC_OFFSET: u32 = 35;
const DEC_XFB_BUFFER: u32 = 36;
const DEC_XFB_STRIDE: u32 = 37;
const BUILTIN_CLIP_DISTANCE: u32 = 3;

fn is_forbidden_private_deco(deco: u32) -> bool {
    matches!(
        deco,
        DEC_RELAXED_PRECISION
            | DEC_BUILTIN
            | DEC_NOPERSPECTIVE
            | DEC_FLAT
            | DEC_PATCH
            | DEC_CENTROID
            | DEC_SAMPLE
            | DEC_INVARIANT
            | DEC_LOCATION
            | DEC_COMPONENT
            | DEC_INDEX
            | DEC_OFFSET
            | DEC_XFB_BUFFER
            | DEC_XFB_STRIDE
            | DEC_STREAM
    )
}

/// Scan bit: module declares `OpCapability ClipDistance`.
pub const PN_PSO_CLIP_CAP: u32 = 1 << 0;
/// Scan bit: module has a standalone `Output` variable decorated `BuiltIn ClipDistance`.
pub const PN_PSO_CLIP_STANDALONE: u32 = 1 << 1;
/// Scan bit: module has a `BuiltIn ClipDistance` member inside a struct.
pub const PN_PSO_CLIP_STRUCT_MEMBER: u32 = 1 << 2;

fn word_op(w: u32) -> u32 {
    w & 0xffff
}

fn word_len(w: u32) -> usize {
    (w >> 16) as usize
}

fn ins(op: u32, operands: &[u32]) -> Vec<u32> {
    let len = operands.len() + 1;
    let mut out = Vec::with_capacity(len);
    out.push(((len as u32) << 16) | op);
    out.extend_from_slice(operands);
    out
}

fn parse_valid_header(w: &[u32]) -> Result<u32, &'static str> {
    if w.len() < 5 || w[0] != SPV_MAGIC {
        return Err("not SPIR-V");
    }
    let mut i = 5;
    while i < w.len() {
        let len = word_len(w[i]);
        if len == 0 || len > w.len() - i {
            return Err("truncated SPIR-V instruction");
        }
        i += len;
    }
    Ok(w[3])
}

/// Scans a SPIR-V module for `ClipDistance` usage and suggests a free user `Location` (bits 8..15).
pub fn clip_dist_scan(w: &[u32]) -> u32 {
    if parse_valid_header(w).is_err() {
        return 0;
    }
    let mut flags = 0u32;
    let mut used_locs = 0u32;
    let mut i = 5;
    while i < w.len() {
        let op = word_op(w[i]);
        let len = word_len(w[i]);
        match op {
            OP_CAPABILITY if len == 2 && w[i + 1] == CAP_CLIP_DISTANCE => {
                flags |= PN_PSO_CLIP_CAP;
            }
            OP_DECORATE
                if len >= 4 && w[i + 2] == DEC_BUILTIN && w[i + 3] == BUILTIN_CLIP_DISTANCE =>
            {
                flags |= PN_PSO_CLIP_STANDALONE;
            }
            OP_MEMBER_DECORATE
                if len >= 5 && w[i + 3] == DEC_BUILTIN && w[i + 4] == BUILTIN_CLIP_DISTANCE =>
            {
                flags |= PN_PSO_CLIP_STRUCT_MEMBER;
            }
            OP_DECORATE if len >= 4 && w[i + 2] == DEC_LOCATION && w[i + 3] < 32 => {
                used_locs |= 1u32 << w[i + 3];
            }
            _ => {}
        }
        i += len;
    }
    if flags == 0 {
        return 0;
    }
    let mut free_loc = 0u32;
    while free_loc < 31 && (used_locs & (1u32 << free_loc)) != 0 {
        free_loc += 1;
    }
    flags | (free_loc << 8)
}

enum LocType {
    Scalar64,
    ScalarSmall,
    Vector { elem: u32, count: u32 },
    Matrix { col: u32, count: u32 },
    Array { elem: u32, len_id: u32 },
    RuntimeArray,
    Struct { members: Vec<u32> },
}

fn loc_type_span(
    ty_id: u32,
    types: &std::collections::HashMap<u32, LocType>,
    consts: &std::collections::HashMap<u32, u64>,
    builtin_members: &[(u32, u32)],
    depth: u32,
) -> Option<u32> {
    if depth > 16 {
        return None;
    }
    match types.get(&ty_id)? {
        LocType::ScalarSmall | LocType::Scalar64 => Some(1),
        LocType::Vector { elem, count } => {
            if *count == 0 {
                return None;
            }
            match types.get(elem)? {
                LocType::Scalar64 if *count >= 3 => Some(2),
                LocType::Scalar64 | LocType::ScalarSmall => Some(1),
                _ => None,
            }
        }
        LocType::Matrix { col, count } => {
            let col_span = loc_type_span(*col, types, consts, builtin_members, depth + 1)?;
            col_span.checked_mul(*count)
        }
        LocType::Array { elem, len_id } => {
            let len = *consts.get(len_id)?;
            if len == 0 || len > 32 {
                return None;
            }
            let elem_span = loc_type_span(*elem, types, consts, builtin_members, depth + 1)?;
            elem_span.checked_mul(len as u32)
        }
        LocType::RuntimeArray => None,
        LocType::Struct { members } => {
            let mut total = 0u32;
            for (idx, &m_ty) in members.iter().enumerate() {
                if builtin_members.contains(&(ty_id, idx as u32)) {
                    continue;
                }
                let s = loc_type_span(m_ty, types, consts, builtin_members, depth + 1)?;
                total = total.checked_add(s)?;
            }
            Some(total)
        }
    }
}

fn mark_used_locs_in_module(w: &[u32], limit: u32, used_locs: &mut u32) -> Option<()> {
    let mut types: std::collections::HashMap<u32, LocType> = std::collections::HashMap::new();
    let mut int_widths: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    let mut consts: std::collections::HashMap<u32, u64> = std::collections::HashMap::new();
    let mut ptrs: std::collections::HashMap<u32, (u32, u32)> = std::collections::HashMap::new();
    let mut vars: std::collections::HashMap<u32, (u32, u32)> = std::collections::HashMap::new();
    let mut var_locs: Vec<(u32, u32)> = Vec::new();
    let mut member_locs: Vec<(u32, u32, u32)> = Vec::new();
    let mut builtin_members: Vec<(u32, u32)> = Vec::new();

    let mut i = 5;
    while i < w.len() {
        let op = word_op(w[i]);
        let len = word_len(w[i]);
        match op {
            OP_TYPE_BOOL if len == 2 => {
                types.insert(w[i + 1], LocType::ScalarSmall);
            }
            OP_TYPE_INT if len == 4 => {
                int_widths.insert(w[i + 1], w[i + 2]);
                types.insert(
                    w[i + 1],
                    if w[i + 2] > 32 {
                        LocType::Scalar64
                    } else {
                        LocType::ScalarSmall
                    },
                );
            }
            OP_TYPE_FLOAT if len == 3 => {
                types.insert(
                    w[i + 1],
                    if w[i + 2] > 32 {
                        LocType::Scalar64
                    } else {
                        LocType::ScalarSmall
                    },
                );
            }
            OP_TYPE_VECTOR if len == 4 => {
                types.insert(
                    w[i + 1],
                    LocType::Vector {
                        elem: w[i + 2],
                        count: w[i + 3],
                    },
                );
            }
            OP_TYPE_MATRIX if len == 4 => {
                types.insert(
                    w[i + 1],
                    LocType::Matrix {
                        col: w[i + 2],
                        count: w[i + 3],
                    },
                );
            }
            OP_TYPE_ARRAY if len == 4 => {
                types.insert(
                    w[i + 1],
                    LocType::Array {
                        elem: w[i + 2],
                        len_id: w[i + 3],
                    },
                );
            }
            OP_TYPE_RUNTIME_ARRAY if len == 3 => {
                types.insert(w[i + 1], LocType::RuntimeArray);
            }
            OP_TYPE_STRUCT if len >= 2 => {
                types.insert(
                    w[i + 1],
                    LocType::Struct {
                        members: w[i + 2..i + len].to_vec(),
                    },
                );
            }
            OP_TYPE_POINTER if len == 4 => {
                ptrs.insert(w[i + 1], (w[i + 2], w[i + 3]));
            }
            OP_CONSTANT if len >= 4 => {
                if let Some(&width) = int_widths.get(&w[i + 1]) {
                    if width <= 32 && len == 4 {
                        consts.insert(w[i + 2], w[i + 3] as u64);
                    } else if width == 64 && len == 5 {
                        consts.insert(w[i + 2], (w[i + 3] as u64) | ((w[i + 4] as u64) << 32));
                    }
                }
            }
            OP_VARIABLE if len >= 4 => {
                vars.insert(w[i + 2], (w[i + 1], w[i + 3]));
            }
            OP_DECORATE if len >= 4 && w[i + 2] == DEC_LOCATION => {
                var_locs.push((w[i + 1], w[i + 3]));
            }
            OP_MEMBER_DECORATE if len >= 5 && w[i + 3] == DEC_LOCATION => {
                member_locs.push((w[i + 1], w[i + 2], w[i + 4]));
            }
            OP_MEMBER_DECORATE if len >= 5 && w[i + 3] == DEC_BUILTIN => {
                builtin_members.push((w[i + 1], w[i + 2]));
            }
            _ => {}
        }
        i += len;
    }

    for (target, loc) in var_locs {
        if loc >= limit {
            continue;
        }
        let span = if let Some(&(ptr_ty, _sc)) = vars.get(&target) {
            let &(_, elem_ty) = ptrs.get(&ptr_ty)?;
            loc_type_span(elem_ty, &types, &consts, &builtin_members, 0)?
        } else {
            // Bare OpDecorate without an OpVariable declaration (e.g. minimal synthetic modules).
            1
        };
        if span == 0 {
            continue;
        }
        let end = loc.saturating_add(span).min(32);
        for l in loc..end {
            *used_locs |= 1u32 << l;
        }
    }

    for (struct_ty, member_idx, loc) in member_locs {
        if loc >= limit {
            continue;
        }
        let span = match types.get(&struct_ty) {
            Some(LocType::Struct { members }) => {
                let &member_ty = members.get(member_idx as usize)?;
                loc_type_span(member_ty, &types, &consts, &builtin_members, 0)?
            }
            None => 1,
            Some(_) => return None,
        };
        if span == 0 {
            continue;
        }
        let end = loc.saturating_add(span).min(32);
        for l in loc..end {
            *used_locs |= 1u32 << l;
        }
    }

    Some(())
}

/// Scans `OpDecorate Location` and `OpMemberDecorate Location` (accounting for type spans such as
/// matrices, arrays, and structs) in both `vs` and `fs` and returns the lowest unused location
/// `< min(max_locations, 32)`. Returns `None` when `max_locations == 0`, inputs are invalid, a
/// location span cannot be proven free, or all locations `< min(max_locations, 32)` are occupied.
pub(crate) fn clip_dist_joint_free_loc(vs: &[u32], fs: &[u32], max_locations: u32) -> Option<u32> {
    if max_locations == 0 {
        return None;
    }
    if parse_valid_header(vs).is_err() || parse_valid_header(fs).is_err() {
        return None;
    }
    let limit = max_locations.min(32);
    let mut used_locs = 0u32;
    mark_used_locs_in_module(vs, limit, &mut used_locs)?;
    mark_used_locs_in_module(fs, limit, &mut used_locs)?;
    (0..limit).find(|&loc| (used_locs & (1u32 << loc)) == 0)
}

fn entry_point_iface_start(ep: &[u32]) -> usize {
    let mut k = 3;
    while k < ep.len() {
        if ep[k].to_le_bytes().contains(&0) {
            return k + 1;
        }
        k += 1;
    }
    ep.len()
}

struct ModuleFacts {
    bound: u32,
    t_bool: u32,
    t_f32: u32,
    t_u32: u32,
    const_f0: u32,
    const_u0: u32,
    ptr_out_f32: u32,
    ptr_in_f32: u32,
    first_type_idx: Option<usize>,
    first_fn_idx: usize,
    entry_fn_id: u32,
    entry_point_count: usize,
    ptr_to: Vec<(u32, u32, u32)>, // (ptr_ty_id, storage_class, elem_ty_id)
    arr_elem: Vec<(u32, u32)>,    // (arr_ty_id, elem_ty_id)
    structs: Vec<(u32, Vec<u32>)>, // (struct_ty_id, member_ty_ids)
    vars: Vec<(u32, u32, u32)>,   // (var_id, ptr_ty_id, storage_class)
    standalone_clip: Vec<u32>,
    struct_clip: Vec<(u32, u32)>, // (struct_ty_id, member_idx)
    has_cap: bool,
}

fn scan_facts(w: &[u32]) -> Result<ModuleFacts, &'static str> {
    let bound = parse_valid_header(w)?;
    let mut f = ModuleFacts {
        bound,
        t_bool: 0,
        t_f32: 0,
        t_u32: 0,
        const_f0: 0,
        const_u0: 0,
        ptr_out_f32: 0,
        ptr_in_f32: 0,
        first_type_idx: None,
        first_fn_idx: w.len(),
        entry_fn_id: 0,
        entry_point_count: 0,
        ptr_to: Vec::new(),
        arr_elem: Vec::new(),
        structs: Vec::new(),
        vars: Vec::new(),
        standalone_clip: Vec::new(),
        struct_clip: Vec::new(),
        has_cap: false,
    };
    let mut i = 5;
    while i < w.len() {
        let op = word_op(w[i]);
        let len = word_len(w[i]);
        if f.first_type_idx.is_none() && matches!(op, 19..=33 | OP_CONSTANT | OP_VARIABLE) {
            f.first_type_idx = Some(i);
        }
        match op {
            OP_CAPABILITY if len == 2 && w[i + 1] == CAP_CLIP_DISTANCE => f.has_cap = true,
            OP_ENTRY_POINT if len >= 3 => {
                f.entry_point_count += 1;
                if f.entry_fn_id == 0 {
                    f.entry_fn_id = w[i + 2];
                }
            }
            OP_DECORATE
                if len >= 4 && w[i + 2] == DEC_BUILTIN && w[i + 3] == BUILTIN_CLIP_DISTANCE =>
            {
                f.standalone_clip.push(w[i + 1]);
            }
            OP_MEMBER_DECORATE
                if len >= 5 && w[i + 3] == DEC_BUILTIN && w[i + 4] == BUILTIN_CLIP_DISTANCE =>
            {
                f.struct_clip.push((w[i + 1], w[i + 2]));
            }
            OP_TYPE_BOOL if len == 2 => f.t_bool = w[i + 1],
            OP_TYPE_INT if len == 4 && w[i + 2] == 32 && w[i + 3] == 0 => f.t_u32 = w[i + 1],
            OP_TYPE_FLOAT if len == 3 && w[i + 2] == 32 => f.t_f32 = w[i + 1],
            OP_TYPE_ARRAY if len == 4 => f.arr_elem.push((w[i + 1], w[i + 2])),
            OP_TYPE_STRUCT if len >= 2 => f.structs.push((w[i + 1], w[i + 2..i + len].to_vec())),
            OP_TYPE_POINTER if len == 4 => f.ptr_to.push((w[i + 1], w[i + 2], w[i + 3])),
            OP_CONSTANT if len == 4 && w[i + 1] == f.t_f32 && f.t_f32 != 0 && w[i + 3] == 0 => {
                f.const_f0 = w[i + 2];
            }
            OP_CONSTANT if len == 4 && w[i + 1] == f.t_u32 && f.t_u32 != 0 && w[i + 3] == 0 => {
                f.const_u0 = w[i + 2];
            }
            OP_VARIABLE if len >= 4 => f.vars.push((w[i + 2], w[i + 1], w[i + 3])),
            OP_FUNCTION if f.first_fn_idx == w.len() => {
                f.first_fn_idx = i;
            }
            _ => {}
        }
        i += len;
    }
    if f.t_f32 != 0 {
        for &(pid, sc, elem) in &f.ptr_to {
            if elem == f.t_f32 && sc == SC_OUTPUT && f.ptr_out_f32 == 0 {
                f.ptr_out_f32 = pid;
            }
            if elem == f.t_f32 && sc == SC_INPUT && f.ptr_in_f32 == 0 {
                f.ptr_in_f32 = pid;
            }
        }
    }
    Ok(f)
}

fn find_ptr_elem(f: &ModuleFacts, ptr_ty: u32) -> Option<(u32, u32)> {
    f.ptr_to
        .iter()
        .find(|&&(pid, _, _)| pid == ptr_ty)
        .map(|&(_, sc, elem)| (sc, elem))
}

fn find_arr_elem(f: &ModuleFacts, arr_ty: u32) -> Option<u32> {
    f.arr_elem
        .iter()
        .find(|&&(aid, _)| aid == arr_ty)
        .map(|&(_, e)| e)
}

/// Lowers `BuiltIn ClipDistance` in a vertex/geometry/tess-eval SPIR-V module to user `Location out_loc`.
/// Returns `Ok(None)` when the module does not use `ClipDistance`.
pub fn lower_clip_dist_vertex(w: &[u32], out_loc: u32) -> Result<Option<Vec<u32>>, &'static str> {
    let f = scan_facts(w)?;
    if !f.has_cap && f.standalone_clip.is_empty() && f.struct_clip.is_empty() {
        return Ok(None);
    }

    // Case 1: standalone Output variable decorated BuiltIn ClipDistance (no struct member).
    if f.struct_clip.is_empty() {
        let standalone_array = if let Some(&clip_var) = f.standalone_clip.first() {
            if let Some(&(_, pty, sc)) = f.vars.iter().find(|&&(vid, _, _)| vid == clip_var)
                && sc == SC_OUTPUT
                && let Some((_, elem_ty)) = find_ptr_elem(&f, pty)
                && find_arr_elem(&f, elem_ty).is_some()
            {
                if f.standalone_clip.len() != 1 {
                    return Err("unsupported multiple ClipDistance declarations");
                }
                Some((clip_var, elem_ty))
            } else {
                None
            }
        } else {
            None
        };

        if let Some((clip_var, arr_ty)) = standalone_array {
            if f.t_f32 == 0 || f.entry_fn_id == 0 {
                return Err("missing f32 type or entry point");
            }
            if f.entry_point_count != 1 {
                return Err("unsupported multiple entry points for ClipDistance lowering");
            }
            if find_arr_elem(&f, arr_ty) != Some(f.t_f32) {
                return Err("unsupported non-float ClipDistance array element type");
            }

            // Collect optional OpVariable initializer and reject unexpected extra operands.
            let mut clip_var_init: Option<u32> = None;
            {
                let mut i = 5;
                while i < w.len() {
                    let op = word_op(w[i]);
                    let len = word_len(w[i]);
                    if op == OP_VARIABLE && len >= 4 && w[i + 2] == clip_var {
                        if len == 5 {
                            clip_var_init = Some(w[i + 4]);
                        } else if len > 5 {
                            return Err("unsupported OpVariable operands for ClipDistance");
                        }
                    }
                    i += len;
                }
            }

            // Propagate Private storage class across OpCopyObject and OpAccessChain /
            // OpInBoundsAccessChain inside function bodies and reject unsupported pointer uses.
            // Map value: true = pointer to array (`arr_ty`), false = pointer to scalar `f32`.
            let mut priv_kind: std::collections::HashMap<u32, bool> =
                std::collections::HashMap::new();
            priv_kind.insert(clip_var, true);
            loop {
                let mut changed = false;
                let mut i = f.first_fn_idx;
                while i < w.len() {
                    let op = word_op(w[i]);
                    let len = word_len(w[i]);
                    if op == OP_COPY_OBJECT && len == 4 {
                        if let Some(&is_arr) = priv_kind.get(&w[i + 3])
                            && !priv_kind.contains_key(&w[i + 2])
                        {
                            priv_kind.insert(w[i + 2], is_arr);
                            changed = true;
                        }
                    } else if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
                        && len >= 4
                        && let Some(&is_arr) = priv_kind.get(&w[i + 3])
                    {
                        let res_is_arr = if len == 4 {
                            is_arr
                        } else if len == 5 && is_arr {
                            false
                        } else {
                            return Err("unsupported ClipDistance access chain");
                        };
                        if let std::collections::hash_map::Entry::Vacant(e) =
                            priv_kind.entry(w[i + 2])
                        {
                            e.insert(res_is_arr);
                            changed = true;
                        }
                    }
                    i += len;
                }
                if !changed {
                    break;
                }
            }
            // Reject any unsupported use of a derived/original Private ClipDistance pointer.
            {
                let mut i = f.first_fn_idx;
                while i < w.len() {
                    let op = word_op(w[i]);
                    let len = word_len(w[i]);
                    match op {
                        OP_LOAD if len >= 4 => {
                            // Only pointer operand (index 3) may be a ClipDistance pointer.
                            for &operand in &w[i + 4..i + len] {
                                if priv_kind.contains_key(&operand) {
                                    return Err("unsupported ClipDistance pointer use");
                                }
                            }
                        }
                        OP_STORE if len >= 3 => {
                            // Only pointer operand (index 1) may be a ClipDistance pointer.
                            for &operand in &w[i + 2..i + len] {
                                if priv_kind.contains_key(&operand) {
                                    return Err("unsupported ClipDistance pointer use");
                                }
                            }
                        }
                        OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN if len >= 4 => {
                            // Index operands must not be ClipDistance pointers.
                            for &operand in &w[i + 4..i + len] {
                                if priv_kind.contains_key(&operand) {
                                    return Err("unsupported ClipDistance pointer use");
                                }
                            }
                        }
                        OP_COPY_OBJECT if len == 4 => {}
                        _ => {
                            for &operand in &w[i + 1..i + len] {
                                if priv_kind.contains_key(&operand) {
                                    return Err("unsupported ClipDistance pointer use");
                                }
                            }
                        }
                    }
                    i += len;
                }
            }

            let mut next_id = f.bound;
            let mut alloc_id = || {
                let id = next_id;
                next_id += 1;
                id
            };

            let mut extra_types = Vec::new();
            let ptr_out_f32 = if f.ptr_out_f32 != 0 {
                f.ptr_out_f32
            } else {
                let id = alloc_id();
                extra_types.extend_from_slice(&ins(OP_TYPE_POINTER, &[id, SC_OUTPUT, f.t_f32]));
                id
            };
            let t_u32 = if f.t_u32 != 0 {
                f.t_u32
            } else {
                let id = alloc_id();
                extra_types.extend_from_slice(&ins(OP_TYPE_INT, &[id, 32, 0]));
                id
            };
            let const_u0 = if f.const_u0 != 0 {
                f.const_u0
            } else {
                let id = alloc_id();
                extra_types.extend_from_slice(&ins(OP_CONSTANT, &[t_u32, id, 0]));
                id
            };
            let ptr_priv_arr = alloc_id();
            extra_types.extend_from_slice(&ins(OP_TYPE_POINTER, &[ptr_priv_arr, SC_PRIVATE, arr_ty]));
            let ptr_priv_f32 = alloc_id();
            extra_types.extend_from_slice(&ins(
                OP_TYPE_POINTER,
                &[ptr_priv_f32, SC_PRIVATE, f.t_f32],
            ));
            // Reuse `clip_var` ID as the Private backing array so existing OpName/OpLoad/OpStore stay valid.
            if let Some(init_id) = clip_var_init {
                extra_types.extend_from_slice(&ins(
                    OP_VARIABLE,
                    &[ptr_priv_arr, clip_var, SC_PRIVATE, init_id],
                ));
            } else {
                extra_types.extend_from_slice(&ins(
                    OP_VARIABLE,
                    &[ptr_priv_arr, clip_var, SC_PRIVATE],
                ));
            }
            let out_clip_var = alloc_id();
            extra_types.extend_from_slice(&ins(
                OP_VARIABLE,
                &[ptr_out_f32, out_clip_var, SC_OUTPUT],
            ));

            let mut out = Vec::with_capacity(w.len() + 64);
            out.extend_from_slice(&w[..5]);
            let mut inserted_globals = false;
            let mut in_entry = false;
            let mut i = 5;
            while i < w.len() {
                let op = word_op(w[i]);
                let len = word_len(w[i]);
                if !inserted_globals && i >= f.first_fn_idx {
                    out.extend_from_slice(&extra_types);
                    inserted_globals = true;
                }
                if op == OP_CAPABILITY && len == 2 && w[i + 1] == CAP_CLIP_DISTANCE {
                    i += len;
                    continue;
                }
                if op == OP_ENTRY_POINT && len >= 3 {
                    let iface_start = entry_point_iface_start(&w[i..i + len]);
                    let mut ep = w[i..i + iface_start].to_vec();
                    let mut replaced = false;
                    for &id in &w[i + iface_start..i + len] {
                        if id == clip_var {
                            if !replaced {
                                ep.push(out_clip_var);
                                replaced = true;
                            }
                        } else {
                            ep.push(id);
                        }
                    }
                    if !replaced {
                        ep.push(out_clip_var);
                    }
                    ep[0] = ((ep.len() as u32) << 16) | OP_ENTRY_POINT;
                    out.extend_from_slice(&ep);
                    i += len;
                    continue;
                }
                if op == OP_DECORATE && len >= 3 && w[i + 1] == clip_var {
                    if len >= 4 && w[i + 2] == DEC_BUILTIN && w[i + 3] == BUILTIN_CLIP_DISTANCE {
                        out.extend_from_slice(&ins(
                            OP_DECORATE,
                            &[out_clip_var, DEC_LOCATION, out_loc],
                        ));
                        i += len;
                        continue;
                    }
                    if is_forbidden_private_deco(w[i + 2]) {
                        i += len;
                        continue;
                    }
                }
                if op == OP_VARIABLE && len >= 4 && w[i + 2] == clip_var {
                    i += len;
                    continue;
                }
                if op == OP_COPY_OBJECT
                    && len == 4
                    && let Some(&is_arr) = priv_kind.get(&w[i + 3])
                {
                    let ty = if is_arr { ptr_priv_arr } else { ptr_priv_f32 };
                    out.extend_from_slice(&ins(OP_COPY_OBJECT, &[ty, w[i + 2], w[i + 3]]));
                    i += len;
                    continue;
                }
                if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
                    && len >= 4
                    && priv_kind.contains_key(&w[i + 3])
                {
                    let mut ac = w[i..i + len].to_vec();
                    let res_is_arr = priv_kind.get(&w[i + 2]).copied().unwrap_or(false);
                    ac[1] = if res_is_arr { ptr_priv_arr } else { ptr_priv_f32 };
                    out.extend_from_slice(&ac);
                    i += len;
                    continue;
                }
                if op == OP_FUNCTION && len >= 3 {
                    in_entry = w[i + 2] == f.entry_fn_id;
                } else if op == OP_FUNCTION_END {
                    in_entry = false;
                }
                if in_entry && op == OP_RETURN && len == 1 {
                    let p0 = alloc_id();
                    let val = alloc_id();
                    out.extend_from_slice(&ins(
                        OP_ACCESS_CHAIN,
                        &[ptr_priv_f32, p0, clip_var, const_u0],
                    ));
                    out.extend_from_slice(&ins(OP_LOAD, &[f.t_f32, val, p0]));
                    out.extend_from_slice(&ins(OP_STORE, &[out_clip_var, val]));
                }
                out.extend_from_slice(&w[i..i + len]);
                i += len;
            }
            if !inserted_globals {
                out.extend_from_slice(&extra_types);
            }
            out[3] = next_id;
            return Ok(Some(out));
        }

        // Scalar fallback: validate strictly that the variable is `Output float`.
        if !f.standalone_clip.is_empty() {
            if f.standalone_clip.len() != 1 {
                return Err("unsupported multiple ClipDistance declarations");
            }
            let clip_var = f.standalone_clip[0];
            let valid_scalar_out_f32 = f.t_f32 != 0
                && f.vars.iter().any(|&(vid, pty, sc)| {
                    vid == clip_var
                        && sc == SC_OUTPUT
                        && find_ptr_elem(&f, pty) == Some((SC_OUTPUT, f.t_f32))
                });
            if !valid_scalar_out_f32 {
                return Err("unsupported standalone ClipDistance variable type");
            }
        }

        let mut out = Vec::with_capacity(w.len());
        out.extend_from_slice(&w[..5]);
        let mut i = 5;
        while i < w.len() {
            let op = word_op(w[i]);
            let len = word_len(w[i]);
            if op == OP_CAPABILITY && len == 2 && w[i + 1] == CAP_CLIP_DISTANCE {
                i += len;
                continue;
            }
            if op == OP_DECORATE
                && len >= 4
                && w[i + 2] == DEC_BUILTIN
                && w[i + 3] == BUILTIN_CLIP_DISTANCE
            {
                out.extend_from_slice(&ins(OP_DECORATE, &[w[i + 1], DEC_LOCATION, out_loc]));
                i += len;
                continue;
            }
            out.extend_from_slice(&w[i..i + len]);
            i += len;
        }
        return Ok(Some(out));
    }

    // Case 2: BuiltIn ClipDistance member inside a trailing Output struct (e.g. gl_PerVertex).
    if f.struct_clip.len() != 1 || !f.standalone_clip.is_empty() {
        return Err("unsupported multiple ClipDistance declarations");
    }
    let (struct_ty, member_idx) = f.struct_clip[0];
    let Some((_, members)) = f.structs.iter().find(|(sid, _)| *sid == struct_ty) else {
        return Err("ClipDistance struct type missing");
    };
    if member_idx as usize + 1 != members.len() {
        return Err("ClipDistance member is not trailing in struct");
    }
    let member_ty = members[member_idx as usize];
    let member_is_array = find_arr_elem(&f, member_ty).is_some();
    if f.t_f32 == 0 || f.entry_fn_id == 0 {
        return Err("missing f32 type or entry point");
    }
    let out_vars: Vec<u32> = f
        .vars
        .iter()
        .filter(|&&(_, pty, sc)| {
            sc == SC_OUTPUT && find_ptr_elem(&f, pty).is_some_and(|(_, e)| e == struct_ty)
        })
        .map(|&(vid, _, _)| vid)
        .collect();
    if out_vars.len() != 1 {
        return Err("expected single Output variable for ClipDistance struct");
    }
    let per_vertex_var = out_vars[0];

    let mut next_id = f.bound;
    let mut alloc_id = || {
        let id = next_id;
        next_id += 1;
        id
    };

    let mut extra_types = Vec::new();
    let ptr_out_f32 = if f.ptr_out_f32 != 0 {
        f.ptr_out_f32
    } else {
        let id = alloc_id();
        extra_types.extend_from_slice(&ins(OP_TYPE_POINTER, &[id, SC_OUTPUT, f.t_f32]));
        id
    };
    let (t_u32, const_u0) = if member_is_array {
        let u32_id = if f.t_u32 != 0 {
            f.t_u32
        } else {
            let id = alloc_id();
            extra_types.extend_from_slice(&ins(OP_TYPE_INT, &[id, 32, 0]));
            id
        };
        let c0 = if f.const_u0 != 0 {
            f.const_u0
        } else {
            let id = alloc_id();
            extra_types.extend_from_slice(&ins(OP_CONSTANT, &[u32_id, id, 0]));
            id
        };
        (u32_id, c0)
    } else {
        (0, 0)
    };
    let _ = t_u32;

    let ptr_priv_member = alloc_id();
    extra_types.extend_from_slice(&ins(
        OP_TYPE_POINTER,
        &[ptr_priv_member, SC_PRIVATE, member_ty],
    ));
    let ptr_priv_f32 = alloc_id();
    extra_types.extend_from_slice(&ins(OP_TYPE_POINTER, &[ptr_priv_f32, SC_PRIVATE, f.t_f32]));
    let priv_clip_var = alloc_id();
    extra_types.extend_from_slice(&ins(
        OP_VARIABLE,
        &[ptr_priv_member, priv_clip_var, SC_PRIVATE],
    ));
    let out_clip_var = alloc_id();
    extra_types.extend_from_slice(&ins(OP_VARIABLE, &[ptr_out_f32, out_clip_var, SC_OUTPUT]));

    let mut out = Vec::with_capacity(w.len() + 64);
    out.extend_from_slice(&w[..5]);
    let mut inserted_decos = false;
    let mut inserted_globals = false;
    let mut in_entry = false;
    let mut const_member_ids = Vec::new();
    let mut i = 5;
    while i < w.len() {
        let op = word_op(w[i]);
        let len = word_len(w[i]);
        if op == OP_CONSTANT && len == 4 && w[i + 3] == member_idx {
            const_member_ids.push(w[i + 2]);
        }
        if !inserted_decos && i >= f.first_type_idx.unwrap_or(f.first_fn_idx) {
            out.extend_from_slice(&ins(OP_DECORATE, &[out_clip_var, DEC_LOCATION, out_loc]));
            inserted_decos = true;
        }
        if !inserted_globals && i >= f.first_fn_idx {
            out.extend_from_slice(&extra_types);
            inserted_globals = true;
        }
        if op == OP_CAPABILITY && len == 2 && w[i + 1] == CAP_CLIP_DISTANCE {
            i += len;
            continue;
        }
        if op == OP_ENTRY_POINT && len >= 3 && w[i + 2] == f.entry_fn_id {
            let mut ep = w[i..i + len].to_vec();
            ep.push(out_clip_var);
            ep[0] = ((ep.len() as u32) << 16) | OP_ENTRY_POINT;
            out.extend_from_slice(&ep);
            i += len;
            continue;
        }
        if op == OP_MEMBER_DECORATE
            && len >= 5
            && w[i + 1] == struct_ty
            && w[i + 2] == member_idx
            && w[i + 3] == DEC_BUILTIN
            && w[i + 4] == BUILTIN_CLIP_DISTANCE
        {
            i += len;
            continue;
        }
        if op == OP_TYPE_STRUCT && len >= 2 && w[i + 1] == struct_ty {
            let mut st = w[i..i + len - 1].to_vec();
            st[0] = ((st.len() as u32) << 16) | OP_TYPE_STRUCT;
            out.extend_from_slice(&st);
            i += len;
            continue;
        }
        if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
            && len >= 5
            && w[i + 3] == per_vertex_var
            && const_member_ids.contains(&w[i + 4])
        {
            // Redirect access into the Private clip backing variable.
            if len == 5 {
                let mut ac = Vec::with_capacity(4);
                ac.push(priv_clip_var);
                ac.push(w[i + 2]);
                ac.push(priv_clip_var);
                // Emit OpCopyObject? No: for a 1-member redirect, emit an AccessChain with 0 extra indices is invalid;
                // use OpCopyObject (opcode 83) so any later OpLoad/OpStore/OpAccessChain uses the private backing var directly.
                out.extend_from_slice(&ins(83, &[ptr_priv_member, w[i + 2], priv_clip_var]));
            } else {
                let mut ac = Vec::with_capacity(len - 1);
                ac.push(ptr_priv_f32);
                ac.push(w[i + 2]);
                ac.push(priv_clip_var);
                ac.extend_from_slice(&w[i + 5..i + len]);
                out.extend_from_slice(&ins(op, &ac));
            }
            i += len;
            continue;
        }
        if op == OP_FUNCTION && len >= 3 {
            in_entry = w[i + 2] == f.entry_fn_id;
        } else if op == OP_FUNCTION_END {
            in_entry = false;
        }
        if in_entry && op == OP_RETURN && len == 1 {
            let src_ptr = if member_is_array {
                let p0 = alloc_id();
                out.extend_from_slice(&ins(
                    OP_ACCESS_CHAIN,
                    &[ptr_priv_f32, p0, priv_clip_var, const_u0],
                ));
                p0
            } else {
                priv_clip_var
            };
            let val = alloc_id();
            out.extend_from_slice(&ins(OP_LOAD, &[f.t_f32, val, src_ptr]));
            out.extend_from_slice(&ins(OP_STORE, &[out_clip_var, val]));
        }
        out.extend_from_slice(&w[i..i + len]);
        i += len;
    }
    out[3] = next_id;
    Ok(Some(out))
}

/// Inserts an `Input float` clip distance at `in_loc` into a fragment SPIR-V module and discards
/// fragments where it is strictly less than `0.0`.
pub fn lower_clip_dist_fragment(w: &[u32], in_loc: u32) -> Result<Option<Vec<u32>>, &'static str> {
    let f = scan_facts(w)?;
    if f.entry_fn_id == 0 {
        return Err("missing entry point");
    }
    let mut next_id = f.bound;
    let mut alloc_id = || {
        let id = next_id;
        next_id += 1;
        id
    };

    let mut extra_globals = Vec::new();
    let t_bool = if f.t_bool != 0 {
        f.t_bool
    } else {
        let id = alloc_id();
        extra_globals.extend_from_slice(&ins(OP_TYPE_BOOL, &[id]));
        id
    };
    let t_f32 = if f.t_f32 != 0 {
        f.t_f32
    } else {
        let id = alloc_id();
        extra_globals.extend_from_slice(&ins(OP_TYPE_FLOAT, &[id, 32]));
        id
    };
    let const_f0 = if f.const_f0 != 0 {
        f.const_f0
    } else {
        let id = alloc_id();
        extra_globals.extend_from_slice(&ins(OP_CONSTANT, &[t_f32, id, 0]));
        id
    };
    let ptr_in_f32 = if f.ptr_in_f32 != 0 {
        f.ptr_in_f32
    } else {
        let id = alloc_id();
        extra_globals.extend_from_slice(&ins(OP_TYPE_POINTER, &[id, SC_INPUT, t_f32]));
        id
    };
    let in_clip_var = alloc_id();
    extra_globals.extend_from_slice(&ins(OP_VARIABLE, &[ptr_in_f32, in_clip_var, SC_INPUT]));

    let val_id = alloc_id();
    let cmp_id = alloc_id();
    let kill_lbl = alloc_id();
    let merge_lbl = alloc_id();

    let mut out = Vec::with_capacity(w.len() + 48);
    out.extend_from_slice(&w[..5]);
    let mut inserted_decos = false;
    let mut inserted_globals = false;
    let mut in_entry = false;
    let mut seen_entry_label = false;
    let mut injected = false;
    let mut i = 5;
    while i < w.len() {
        let op = word_op(w[i]);
        let len = word_len(w[i]);
        if !inserted_decos && i >= f.first_type_idx.unwrap_or(f.first_fn_idx) {
            out.extend_from_slice(&ins(OP_DECORATE, &[in_clip_var, DEC_LOCATION, in_loc]));
            inserted_decos = true;
        }
        if !inserted_globals && i >= f.first_fn_idx {
            out.extend_from_slice(&extra_globals);
            inserted_globals = true;
        }
        if op == OP_ENTRY_POINT && len >= 3 && w[i + 2] == f.entry_fn_id {
            let mut ep = w[i..i + len].to_vec();
            ep.push(in_clip_var);
            ep[0] = ((ep.len() as u32) << 16) | OP_ENTRY_POINT;
            out.extend_from_slice(&ep);
            i += len;
            continue;
        }
        if op == OP_FUNCTION && len >= 3 {
            in_entry = w[i + 2] == f.entry_fn_id;
        } else if op == OP_FUNCTION_END {
            in_entry = false;
        }
        if in_entry
            && seen_entry_label
            && !injected
            && !(op == OP_VARIABLE && len >= 4 && w[i + 3] == SC_FUNCTION)
        {
            out.extend_from_slice(&ins(OP_LOAD, &[t_f32, val_id, in_clip_var]));
            out.extend_from_slice(&ins(
                OP_F_ORD_LESS_THAN,
                &[t_bool, cmp_id, val_id, const_f0],
            ));
            out.extend_from_slice(&ins(OP_SELECTION_MERGE, &[merge_lbl, 0]));
            out.extend_from_slice(&ins(OP_BRANCH_CONDITIONAL, &[cmp_id, kill_lbl, merge_lbl]));
            out.extend_from_slice(&ins(OP_LABEL, &[kill_lbl]));
            out.extend_from_slice(&ins(OP_KILL, &[]));
            out.extend_from_slice(&ins(OP_LABEL, &[merge_lbl]));
            injected = true;
        }
        out.extend_from_slice(&w[i..i + len]);
        if in_entry && op == OP_LABEL {
            seen_entry_label = true;
        }
        i += len;
    }
    if !injected {
        return Err("fragment entry block not found");
    }
    out[3] = next_id;
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mod_with(bound: u32, body: &[Vec<u32>]) -> Vec<u32> {
        let mut out = vec![SPV_MAGIC, 0x0001_0300, 0, bound, 0];
        for b in body {
            out.extend_from_slice(b);
        }
        out
    }

    #[test]
    fn joint_free_loc_skips_vs_and_fs_locations() {
        let vs = mod_with(
            12,
            &[
                ins(OP_CAPABILITY, &[CAP_CLIP_DISTANCE]),
                ins(OP_DECORATE, &[1, DEC_LOCATION, 0]),
                ins(OP_DECORATE, &[2, DEC_LOCATION, 2]),
            ],
        );
        let fs = mod_with(
            12,
            &[
                ins(OP_DECORATE, &[1, DEC_LOCATION, 1]),
                ins(OP_DECORATE, &[2, DEC_LOCATION, 4]),
            ],
        );
        assert_eq!(clip_dist_joint_free_loc(&vs, &fs, 8), Some(3));
        assert_eq!(clip_dist_joint_free_loc(&vs, &fs, 3), None);
        // max_locations == 0 returns None.
        assert_eq!(clip_dist_joint_free_loc(&vs, &fs, 0), None);
    }

    #[test]
    fn joint_free_loc_accounts_for_member_decorates_and_multi_loc_types() {
        // VS has mat4 Output at Location 0 (occupies 0..4) and struct Output with member Location 4 as vec4[2] (4..6).
        let vs = mod_with(
            30,
            &[
                ins(OP_CAPABILITY, &[CAP_CLIP_DISTANCE]),
                ins(OP_DECORATE, &[10, DEC_LOCATION, 0]),
                ins(OP_MEMBER_DECORATE, &[12, 0, DEC_LOCATION, 4]),
                ins(OP_TYPE_FLOAT, &[1, 32]),
                ins(OP_TYPE_VECTOR, &[2, 1, 4]),
                ins(OP_TYPE_MATRIX, &[3, 2, 4]), // mat4 -> 4 locations
                ins(OP_TYPE_INT, &[4, 32, 0]),
                ins(OP_CONSTANT, &[4, 5, 2]),
                ins(OP_TYPE_ARRAY, &[6, 2, 5]), // vec4[2] -> 2 locations
                ins(OP_TYPE_POINTER, &[7, SC_OUTPUT, 3]),
                ins(OP_VARIABLE, &[7, 10, SC_OUTPUT]),
                ins(OP_TYPE_STRUCT, &[12, 6]),
            ],
        );
        let fs = mod_with(10, &[ins(OP_DECORATE, &[1, DEC_LOCATION, 6])]);
        assert_eq!(clip_dist_joint_free_loc(&vs, &fs, 8), Some(7));
        assert_eq!(clip_dist_joint_free_loc(&vs, &fs, 7), None);

        // RuntimeArray output has unknown span -> returns None conservatively.
        let rt_vs = mod_with(
            15,
            &[
                ins(OP_DECORATE, &[10, DEC_LOCATION, 0]),
                ins(OP_TYPE_FLOAT, &[1, 32]),
                ins(OP_TYPE_RUNTIME_ARRAY, &[2, 1]),
                ins(OP_TYPE_POINTER, &[3, SC_OUTPUT, 2]),
                ins(OP_VARIABLE, &[3, 10, SC_OUTPUT]),
            ],
        );
        assert_eq!(clip_dist_joint_free_loc(&rt_vs, &fs, 8), None);
    }

    #[test]
    fn joint_free_loc_returns_none_when_full() {
        let vs = mod_with(
            10,
            &[
                ins(OP_DECORATE, &[1, DEC_LOCATION, 0]),
                ins(OP_DECORATE, &[2, DEC_LOCATION, 2]),
            ],
        );
        let fs = mod_with(
            10,
            &[
                ins(OP_DECORATE, &[1, DEC_LOCATION, 1]),
                ins(OP_DECORATE, &[2, DEC_LOCATION, 3]),
            ],
        );
        assert_eq!(clip_dist_joint_free_loc(&vs, &fs, 4), None);
        assert_eq!(clip_dist_joint_free_loc(&vs, &fs, 5), Some(4));
    }
}
