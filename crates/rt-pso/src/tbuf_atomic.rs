// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Rewrite eligible `R32ui`/`R32i` storage texel buffer `OpImageTexelPointer` atomics
//! (along with paired `OpImageRead`/`OpImageWrite` accesses) to `StorageBuffer`
//! runtime-array accesses so proprietary ARM Mali drivers do not wrap coordinates at 16 bits.

use crate::operands::{Ids, instructions};
use crate::replay::{c_words, to_c};
use crate::words::table;

const SPV_MAGIC: u32 = 0x0723_0203;
const SPV_VERSION_1_3: u32 = 0x0001_0300;
const EXT_STORAGE_BUFFER_CLASS: &str = "SPV_KHR_storage_buffer_storage_class";

const OP_UNDEF: u32 = 1;
const OP_NAME: u32 = 5;
const OP_MEMBER_NAME: u32 = 6;
const OP_EXTENSION: u32 = 10;
const OP_EXT_INST_IMPORT: u32 = 11;
const OP_MEMORY_MODEL: u32 = 14;
const OP_ENTRY_POINT: u32 = 15;
const OP_EXECUTION_MODE: u32 = 16;
const OP_CAPABILITY: u32 = 17;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_VECTOR: u32 = 23;
const OP_TYPE_IMAGE: u32 = 25;
const OP_TYPE_ARRAY: u32 = 28;
const OP_TYPE_RUNTIME_ARRAY: u32 = 29;
const OP_TYPE_STRUCT: u32 = 30;
const OP_TYPE_POINTER: u32 = 32;
const OP_CONSTANT: u32 = 43;
const OP_CONSTANT_COMPOSITE: u32 = 44;
const OP_CONSTANT_NULL: u32 = 46;
const OP_SPEC_CONSTANT: u32 = 50;
const OP_SPEC_CONSTANT_COMPOSITE: u32 = 51;
const OP_FUNCTION: u32 = 54;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_STORE: u32 = 62;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_IMAGE_TEXEL_POINTER: u32 = 60;
const OP_DECORATE: u32 = 71;
const OP_MEMBER_DECORATE: u32 = 72;
const OP_GROUP_DECORATE: u32 = 74;
const OP_GROUP_MEMBER_DECORATE: u32 = 75;
const OP_COMPOSITE_CONSTRUCT: u32 = 80;
const OP_COMPOSITE_EXTRACT: u32 = 81;
const OP_IMAGE_READ: u32 = 98;
const OP_IMAGE_WRITE: u32 = 99;
const OP_ATOMIC_LOAD: u32 = 227;
const OP_ATOMIC_STORE: u32 = 228;
const OP_ATOMIC_EXCHANGE: u32 = 229;
const OP_ATOMIC_COMPARE_EXCHANGE: u32 = 230;
const OP_ATOMIC_COMPARE_EXCHANGE_WEAK: u32 = 231;
const OP_ATOMIC_I_INCREMENT: u32 = 232;
const OP_ATOMIC_I_DECREMENT: u32 = 233;
const OP_ATOMIC_I_ADD: u32 = 234;
const OP_ATOMIC_I_SUB: u32 = 235;
const OP_ATOMIC_S_MIN: u32 = 236;
const OP_ATOMIC_U_MIN: u32 = 237;
const OP_ATOMIC_S_MAX: u32 = 238;
const OP_ATOMIC_U_MAX: u32 = 239;
const OP_ATOMIC_AND: u32 = 240;
const OP_ATOMIC_OR: u32 = 241;
const OP_ATOMIC_XOR: u32 = 242;
const OP_DECORATE_ID: u32 = 332;
const OP_EXECUTION_MODE_ID: u32 = 331;
const OP_DECORATE_STRING: u32 = 5632;
const OP_MEMBER_DECORATE_STRING: u32 = 5633;

const SC_UNIFORM_CONSTANT: u32 = 0;
const SC_IMAGE: u32 = 11;
const SC_STORAGE_BUFFER: u32 = 12;

const DIM_BUFFER: u32 = 5;
const IMG_FMT_R32I: u32 = 24;
const IMG_FMT_R32UI: u32 = 33;

const DEC_BLOCK: u32 = 2;
const DEC_ARRAY_STRIDE: u32 = 6;
const DEC_BINDING: u32 = 33;
const DEC_DESCRIPTOR_SET: u32 = 34;
const DEC_OFFSET: u32 = 35;

/// Result of rewriting eligible storage texel buffer variables to `StorageBuffer`.
#[derive(Debug, PartialEq, Eq)]
pub struct TbufAtomicResult {
    pub words: Vec<u32>,
    /// Bit `b - base_binding` is set for each rewritten `(set == 0, binding == b)` in
    /// `base_binding..base_binding + 64`.
    pub rewritten_bindings: u64,
}

const VK_DESC_STORAGE_TEXEL_BUFFER: u8 = 5;
const VK_DESC_STORAGE_BUFFER: u8 = 7;

/// Returns the set-0 base binding (`range * 64`) for NVN shader stage ID `stage`
/// (matching `dmsh_abi_vk.h` and `vka_shader_tex_range`). Unknown stage IDs fall back to `0`.
pub fn stage_binding_base(stage: u8) -> u32 {
    match stage {
        1 | 6 => 64,
        2 => 128,
        3 => 192,
        4 => 256,
        _ => 0,
    }
}

#[derive(Clone, Copy, Default)]
struct ImageTypeInfo {
    valid: bool,
    elem_ty: u32,
    is_signed: bool,
}

#[derive(Clone, Copy, Default)]
struct PtrTypeInfo {
    storage_class: u32,
    pointee: u32,
}

#[derive(Clone, Copy, Default)]
struct VecTypeInfo {
    elem_ty: u32,
    count: u32,
}

#[derive(Clone, Copy, Default)]
struct Candidate {
    eligible: bool,
    disqualified: bool,
    is_signed: bool,
    elem_ty: u32,
    binding: u32,
    saw_texel_ptr: bool,
    needs_read: bool,
}

#[derive(Clone, Copy, Default)]
struct ElemPlan {
    active: bool,
    elem_ty: u32,
    is_signed: bool,
    needs_read: bool,
    rt_arr_ty: u32,
    struct_ty: u32,
    ptr_struct_ty: u32,
    ptr_elem_ty: u32,
    mk_ptr_elem: bool,
    const_zero: u32,
    mk_const_zero: bool,
    const_one: u32,
    mk_const_one: bool,
}

fn is_atomic_ptr_op_at_3(op: u32) -> bool {
    matches!(
        op,
        OP_ATOMIC_LOAD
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
    )
}

fn op_extension_equals(words: &[u32], expected: &str) -> bool {
    let target = expected.as_bytes();
    let mut idx = 0usize;
    for &w in words {
        for b in w.to_le_bytes() {
            if b == 0 {
                return idx == target.len();
            }
            if idx >= target.len() || b != target[idx] {
                return false;
            }
            idx += 1;
        }
    }
    false
}

fn push_spv_extension(out: &mut Vec<u32>, name: &str) {
    let mut bytes = name.as_bytes().to_vec();
    bytes.push(0);
    while bytes.len() % 4 != 0 {
        bytes.push(0);
    }
    let nwords = bytes.len() / 4;
    out.push(((1 + nwords) as u32) << 16 | OP_EXTENSION);
    for chunk in bytes.chunks_exact(4) {
        out.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
}

fn is_annotation_op(op: u32) -> bool {
    matches!(
        op,
        OP_DECORATE
            | OP_MEMBER_DECORATE
            | OP_GROUP_DECORATE
            | OP_GROUP_MEMBER_DECORATE
            | OP_DECORATE_ID
            | OP_DECORATE_STRING
            | OP_MEMBER_DECORATE_STRING
    )
}

fn is_debug_name_op(op: u32) -> bool {
    matches!(op, OP_NAME | OP_MEMBER_NAME)
}

/// Fast zero-allocation pre-scan: returns `true` iff `words` contains `OpImageTexelPointer`.
fn has_image_texel_pointer(words: &[u32]) -> bool {
    if words.len() < 5 || words[0] != SPV_MAGIC {
        return false;
    }
    let mut i = 5;
    while i < words.len() {
        let hdr = words[i];
        let op = hdr & 0xffff;
        let len = (hdr >> 16) as usize;
        if len == 0 || len > words.len() - i {
            return false;
        }
        if op == OP_IMAGE_TEXEL_POINTER {
            return true;
        }
        i += len;
    }
    false
}

/// Rewrites eligible `UniformConstant` `R32ui`/`R32i` storage texel buffer variables used with
/// `OpImageTexelPointer` into `StorageBuffer` runtime-array blocks, considering `(set == 0)`
/// bindings in `base_binding..base_binding.saturating_add(64)`.
///
/// Returns `None` with zero heap allocations when the module has no `OpImageTexelPointer`
/// instruction, or when no variable is eligible for safe rewriting.
pub fn rewrite_tbuf_atomics_base(words: &[u32], base_binding: u32) -> Option<TbufAtomicResult> {
    if !has_image_texel_pointer(words) {
        return None;
    }
    let end_binding = base_binding.saturating_add(64);
    let nw = words.len();
    let version = words[1];
    let bound = words[3];
    if !(1..=0x003f_ffff).contains(&bound) {
        return None;
    }
    let b = bound as usize;

    // Type / decoration / constant metadata tables.
    let mut int_width = table::<u32>(b)?;
    let mut int_signed = table::<bool>(b)?;
    let mut vec_info = table::<VecTypeInfo>(b)?;
    let mut img_info = table::<ImageTypeInfo>(b)?;
    let mut ptr_info = table::<PtrTypeInfo>(b)?;
    let mut is_array_ty = table::<bool>(b)?;
    let mut has_set = table::<bool>(b)?;
    let mut desc_set = table::<u32>(b)?;
    let mut has_binding = table::<bool>(b)?;
    let mut desc_bind = table::<u32>(b)?;
    let mut const_u32_zero = table::<bool>(b)?;
    let mut const_val = table::<Option<u32>>(b)?;
    let mut res_ty = table::<u32>(b)?;
    let mut group_dec_bad = table::<bool>(b)?;

    let mut t_u32 = 0u32;
    let mut existing_c_u32_zero = 0u32;
    let mut existing_ssbo_ptr = [0u32; 2];
    let mut has_ssbo_ext = false;
    let mut first_fn = nw;
    let mut last_cap_end = 5usize;
    let mut first_annot = nw;
    let mut ids = Ids::default();

    // Pass 1: collect types, constants, decorations, section boundaries.
    let mut off = 5usize;
    for ins in instructions(&words[5..]) {
        if ins.is_empty() {
            return None;
        }
        let op = ins[0] & 0xffff;
        if op == OP_CAPABILITY {
            last_cap_end = off + ins.len();
        } else if op == OP_EXTENSION && ins.len() >= 2 {
            if op_extension_equals(&ins[1..], EXT_STORAGE_BUFFER_CLASS) {
                has_ssbo_ext = true;
            }
        } else if matches!(op, OP_EXT_INST_IMPORT | OP_MEMORY_MODEL | OP_ENTRY_POINT | OP_EXECUTION_MODE | OP_EXECUTION_MODE_ID)
            && last_cap_end == 5
        {
            // Keep insertion point valid even if module somehow had no OpCapability.
            last_cap_end = off;
        }
        if is_annotation_op(op) && first_annot == nw {
            first_annot = off;
        }
        if op == OP_FUNCTION && first_fn == nw {
            first_fn = off;
        }

        match op {
            OP_TYPE_INT if ins.len() >= 4 && (ins[1] as usize) < b => {
                int_width[ins[1] as usize] = ins[2];
                int_signed[ins[1] as usize] = ins[3] != 0;
                if ins[2] == 32 && ins[3] == 0 {
                    t_u32 = ins[1];
                }
            }
            OP_TYPE_VECTOR if ins.len() >= 4 && (ins[1] as usize) < b => {
                vec_info[ins[1] as usize] = VecTypeInfo {
                    elem_ty: ins[2],
                    count: ins[3],
                };
            }
            OP_TYPE_IMAGE if ins.len() >= 9 && (ins[1] as usize) < b => {
                let sampled_ty = ins[2];
                let dim = ins[3];
                let depth = ins[4];
                let arrayed = ins[5];
                let ms = ins[6];
                let sampled = ins[7];
                let fmt = ins[8];
                if dim == DIM_BUFFER
                    && depth == 0
                    && arrayed == 0
                    && ms == 0
                    && sampled == 2
                    && (sampled_ty as usize) < b
                    && int_width[sampled_ty as usize] == 32
                {
                    let ok = (fmt == IMG_FMT_R32UI && !int_signed[sampled_ty as usize])
                        || (fmt == IMG_FMT_R32I && int_signed[sampled_ty as usize]);
                    if ok {
                        img_info[ins[1] as usize] = ImageTypeInfo {
                            valid: true,
                            elem_ty: sampled_ty,
                            is_signed: fmt == IMG_FMT_R32I,
                        };
                    }
                }
            }
            OP_TYPE_ARRAY | OP_TYPE_RUNTIME_ARRAY if ins.len() >= 3 && (ins[1] as usize) < b => {
                is_array_ty[ins[1] as usize] = true;
            }
            OP_TYPE_POINTER if ins.len() >= 4 && (ins[1] as usize) < b => {
                ptr_info[ins[1] as usize] = PtrTypeInfo {
                    storage_class: ins[2],
                    pointee: ins[3],
                };
            }
            OP_CONSTANT if ins.len() == 4 && (ins[1] as usize) < b && (ins[2] as usize) < b => {
                let ty = ins[1] as usize;
                if int_width[ty] == 32 {
                    const_val[ins[2] as usize] = Some(ins[3]);
                    if ins[3] == 0 {
                        const_u32_zero[ins[2] as usize] = true;
                        if !int_signed[ty] && existing_c_u32_zero == 0 {
                            existing_c_u32_zero = ins[2];
                        }
                    }
                }
            }
            OP_CONSTANT_NULL if ins.len() == 3 && (ins[1] as usize) < b && (ins[2] as usize) < b => {
                let ty = ins[1] as usize;
                if int_width[ty] == 32 {
                    const_val[ins[2] as usize] = Some(0);
                    const_u32_zero[ins[2] as usize] = true;
                }
            }
            OP_DECORATE if ins.len() >= 4 && (ins[1] as usize) < b => {
                if ins[2] == DEC_DESCRIPTOR_SET {
                    has_set[ins[1] as usize] = true;
                    desc_set[ins[1] as usize] = ins[3];
                } else if ins[2] == DEC_BINDING {
                    has_binding[ins[1] as usize] = true;
                    desc_bind[ins[1] as usize] = ins[3];
                }
            }
            OP_GROUP_DECORATE | OP_GROUP_MEMBER_DECORATE if ins.len() >= 2 => {
                for &id in &ins[2..] {
                    if (id as usize) < b {
                        group_dec_bad[id as usize] = true;
                    }
                }
            }
            OP_DECORATE_ID if ins.len() >= 2 && (ins[1] as usize) < b => {
                group_dec_bad[ins[1] as usize] = true;
            }
            _ => {}
        }

        // Track result types accurately using SPIR-V instruction layouts.
        if (off >= first_fn
            || matches!(
                op,
                OP_UNDEF
                    | OP_CONSTANT
                    | OP_CONSTANT_COMPOSITE
                    | OP_CONSTANT_NULL
                    | OP_SPEC_CONSTANT
                    | OP_SPEC_CONSTANT_COMPOSITE
            ))
            && ids.read(ins)
            && ids.ty != 0
            && ids.result != 0
        {
            let ty_id = ins[ids.ty];
            let res_id = ins[ids.result] as usize;
            if (ty_id as usize) < b && res_id < b {
                res_ty[res_id] = ty_id;
            }
        }

        off += ins.len();
    }

    if first_fn == nw {
        return None;
    }

    // Track existing constant 0/1 keyed by exact elem_ty ID in a single O(b) pass.
    let mut c0_by_ty = table::<u32>(b)?;
    let mut c1_by_ty = table::<u32>(b)?;
    for cid in 1..b {
        let ty = res_ty[cid] as usize;
        if ty == 0 || ty >= b || int_width[ty] != 32 {
            continue;
        }
        if const_val[cid] == Some(0) && c0_by_ty[ty] == 0 {
            c0_by_ty[ty] = cid as u32;
        } else if const_val[cid] == Some(1) && c1_by_ty[ty] == 0 {
            c1_by_ty[ty] = cid as u32;
        }
    }

    // Pass 2: identify candidate UniformConstant texel buffer variables and check descriptor collisions.
    let mut cands = table::<Candidate>(b)?;
    let mut has_any_cand = false;
    let mut set0_binding_count = [0u32; 64];
    let mut has_ssbo_array = false;

    for ins in instructions(&words[5..first_fn]) {
        if ins.is_empty() {
            return None;
        }
        let op = ins[0] & 0xffff;
        if op != OP_VARIABLE || ins.len() < 4 {
            continue;
        }
        let pty = ins[1] as usize;
        let vid = ins[2] as usize;
        let sc = ins[3];
        if pty >= b || vid >= b {
            continue;
        }
        let set = if has_set[vid] { desc_set[vid] } else { 0 };
        if has_binding[vid] && set == 0 && desc_bind[vid] >= base_binding && desc_bind[vid] < end_binding {
            set0_binding_count[(desc_bind[vid] - base_binding) as usize] += 1;
        }
        let pi = ptr_info[pty];
        if sc == SC_STORAGE_BUFFER && pi.storage_class == SC_STORAGE_BUFFER {
            let ptee = pi.pointee as usize;
            if ptee < b && is_array_ty[ptee] {
                has_ssbo_array = true;
            }
        }
        if sc != SC_UNIFORM_CONSTANT || pi.storage_class != SC_UNIFORM_CONSTANT {
            continue;
        }
        let ptee = pi.pointee as usize;
        if ptee >= b {
            continue;
        }
        let ii = img_info[ptee];
        if !ii.valid {
            continue;
        }
        if group_dec_bad[vid] || !has_binding[vid] {
            continue;
        }
        let binding = desc_bind[vid];
        if set != 0 || binding < base_binding || binding >= end_binding {
            continue;
        }
        // Only handle OpVariable with no initializer operand (len == 4).
        if ins.len() != 4 {
            continue;
        }
        // Reuse check for StorageBuffer scalar pointer to exact same elem_ty.
        let slot = usize::from(ii.is_signed);
        if existing_ssbo_ptr[slot] == 0 {
            for (pid, &p) in ptr_info.iter().enumerate() {
                if p.storage_class == SC_STORAGE_BUFFER && p.pointee == ii.elem_ty {
                    existing_ssbo_ptr[slot] = pid as u32;
                    break;
                }
            }
        }
        cands[vid] = Candidate {
            eligible: true,
            disqualified: false,
            is_signed: ii.is_signed,
            elem_ty: ii.elem_ty,
            binding,
            saw_texel_ptr: false,
            needs_read: false,
        };
        has_any_cand = true;
    }

    if !has_any_cand || has_ssbo_array {
        return None;
    }

    // Disqualify any binding that collides with another descriptor variable at (set=0, binding).
    for (vid, c) in cands.iter_mut().enumerate() {
        if c.eligible && set0_binding_count[(c.binding - base_binding) as usize] > 1 {
            c.disqualified = true;
            let _ = vid;
        }
    }

    // Pass 3: classify every OpLoad and OpImageTexelPointer derived from a candidate variable.
    let mut load_to_var = table::<u32>(b)?;
    let mut tptr_to_var = table::<u32>(b)?;

    for ins in instructions(&words[first_fn..]) {
        if ins.is_empty() {
            return None;
        }
        let op = ins[0] & 0xffff;
        if op == OP_LOAD && ins.len() >= 4 {
            let p = ins[3] as usize;
            if p < b && cands[p].eligible {
                if ins.len() == 4 && (ins[2] as usize) < b {
                    load_to_var[ins[2] as usize] = p as u32;
                } else {
                    cands[p].disqualified = true;
                }
                continue;
            }
        }
        if op == OP_IMAGE_TEXEL_POINTER && ins.len() >= 6 {
            let p = ins[3] as usize;
            if p < b && cands[p].eligible {
                let res_pty = ins[1] as usize;
                let rid = ins[2] as usize;
                let sample = ins[5] as usize;
                let ptr_ok = res_pty < b
                    && ptr_info[res_pty].storage_class == SC_IMAGE
                    && ptr_info[res_pty].pointee == cands[p].elem_ty;
                let sample_ok = sample < b && const_u32_zero[sample];
                if ins.len() == 6 && ptr_ok && sample_ok && rid < b {
                    tptr_to_var[rid] = p as u32;
                    cands[p].saw_texel_ptr = true;
                } else {
                    cands[p].disqualified = true;
                }
                continue;
            }
        }
    }

    // Pass 4: verify every single use of candidate vars, their OpLoads, and their OpImageTexelPointers.
    for ins in instructions(&words[5..]) {
        if ins.is_empty() {
            return None;
        }
        let op = ins[0] & 0xffff;
        if is_annotation_op(op) || is_debug_name_op(op) || op == OP_ENTRY_POINT || op == OP_VARIABLE {
            continue;
        }
        // Allowed defining ops we already validated in Pass 3.
        if op == OP_LOAD && ins.len() == 4 {
            let p = ins[3] as usize;
            if p < b && cands[p].eligible {
                continue;
            }
            if p < b && tptr_to_var[p] != 0 {
                continue;
            }
        }
        if op == OP_STORE && ins.len() >= 3 {
            let p = ins[1] as usize;
            let val = ins[2] as usize;
            // Make sure the texel pointer isn't stored as a value operand!
            if val < b && (cands[val].eligible || load_to_var[val] != 0 || tptr_to_var[val] != 0) {
                if cands[val].eligible {
                    cands[val].disqualified = true;
                } else if load_to_var[val] != 0 {
                    cands[load_to_var[val] as usize].disqualified = true;
                } else {
                    cands[tptr_to_var[val] as usize].disqualified = true;
                }
                continue;
            }
            if p < b && tptr_to_var[p] != 0 {
                continue;
            }
        }
        if op == OP_IMAGE_TEXEL_POINTER && ins.len() == 6 {
            let p = ins[3] as usize;
            let coord = ins[4] as usize;
            if p < b && cands[p].eligible {
                if coord < b && (cands[coord].eligible || load_to_var[coord] != 0 || tptr_to_var[coord] != 0) {
                    cands[p].disqualified = true;
                }
                continue;
            }
        }
        if op == OP_IMAGE_READ && ins.len() >= 5 {
            let img = ins[3] as usize;
            if img < b && load_to_var[img] != 0 {
                let vid = load_to_var[img] as usize;
                let rty = ins[1] as usize;
                let coord = ins[4] as usize;
                let ok_vec = ins.len() == 5
                    && rty < b
                    && vec_info[rty].count == 4
                    && vec_info[rty].elem_ty == cands[vid].elem_ty
                    && !(coord < b && (cands[coord].eligible || load_to_var[coord] != 0 || tptr_to_var[coord] != 0));
                if ok_vec {
                    cands[vid].needs_read = true;
                } else {
                    cands[vid].disqualified = true;
                }
                continue;
            }
        }
        if op == OP_IMAGE_WRITE && ins.len() >= 4 {
            let img = ins[1] as usize;
            if img < b && load_to_var[img] != 0 {
                let vid = load_to_var[img] as usize;
                let coord = ins[2] as usize;
                let val = ins[3] as usize;
                let vty = if val < b { res_ty[val] as usize } else { 0 };
                let ok_val = ins.len() == 4
                    && vty != 0
                    && vty < b
                    && (vty as u32 == cands[vid].elem_ty
                        || (vec_info[vty].elem_ty == cands[vid].elem_ty && (2..=4).contains(&vec_info[vty].count)))
                    && !(coord < b && (cands[coord].eligible || load_to_var[coord] != 0 || tptr_to_var[coord] != 0))
                    && !(val < b && (cands[val].eligible || load_to_var[val] != 0 || tptr_to_var[val] != 0));
                if !ok_val {
                    cands[vid].disqualified = true;
                }
                continue;
            }
        }
        if op == OP_ATOMIC_STORE && ins.len() >= 5 {
            let p = ins[1] as usize;
            if p < b && tptr_to_var[p] != 0 {
                let vid = tptr_to_var[p] as usize;
                for &idx in &[2usize, 3, 4] {
                    let opnd = ins[idx] as usize;
                    if opnd < b && (cands[opnd].eligible || load_to_var[opnd] != 0 || tptr_to_var[opnd] != 0) {
                        cands[vid].disqualified = true;
                    }
                }
                continue;
            }
        }
        if is_atomic_ptr_op_at_3(op) && ins.len() >= 6 {
            let p = ins[3] as usize;
            if p < b && tptr_to_var[p] != 0 {
                let vid = tptr_to_var[p] as usize;
                for (k, &opnd) in ins.iter().enumerate().skip(1) {
                    if k == 3 {
                        continue;
                    }
                    let u = opnd as usize;
                    if u < b && (cands[u].eligible || load_to_var[u] != 0 || tptr_to_var[u] != 0) {
                        cands[vid].disqualified = true;
                    }
                }
                continue;
            }
        }

        // Any other use of a candidate variable, its OpLoad, or its OpImageTexelPointer disqualifies it.
        ids.read(ins);
        for &pos in &ids.positions {
            let u = ins[pos as usize] as usize;
            if u >= b {
                continue;
            }
            if cands[u].eligible {
                cands[u].disqualified = true;
            }
            if load_to_var[u] != 0 {
                cands[load_to_var[u] as usize].disqualified = true;
            }
            if tptr_to_var[u] != 0 {
                cands[tptr_to_var[u] as usize].disqualified = true;
            }
        }
    }

    // Finalize rewritten set: must be eligible, not disqualified, and actually have an OpImageTexelPointer.
    let mut rewritten_bindings = 0u64;
    let mut plans = [ElemPlan::default(); 2];
    let mut any_rewritten = false;

    for c in cands.iter_mut() {
        if c.eligible && !c.disqualified && c.saw_texel_ptr {
            let slot = usize::from(c.is_signed);
            let p = &mut plans[slot];
            p.active = true;
            p.elem_ty = c.elem_ty;
            p.is_signed = c.is_signed;
            p.needs_read |= c.needs_read;
            rewritten_bindings |= 1u64 << (c.binding - base_binding);
            any_rewritten = true;
        } else {
            c.eligible = false;
        }
    }

    if !any_rewritten {
        return None;
    }

    // Allocate IDs for new types and constants.
    let mut next_id = bound;
    let mut fresh = || -> Option<u32> {
        let id = next_id;
        next_id = next_id.checked_add(1)?;
        Some(id)
    };

    let mut mk_t_u32 = false;
    if t_u32 == 0 {
        t_u32 = fresh()?;
        mk_t_u32 = true;
    }
    let mut mk_c_u32_zero = false;
    let mut c_u32_zero = existing_c_u32_zero;
    if c_u32_zero == 0 {
        c_u32_zero = fresh()?;
        mk_c_u32_zero = true;
    }

    for (slot, plan) in plans.iter_mut().enumerate() {
        if !plan.active {
            continue;
        }
        plan.rt_arr_ty = fresh()?;
        plan.struct_ty = fresh()?;
        plan.ptr_struct_ty = fresh()?;
        if existing_ssbo_ptr[slot] != 0 {
            plan.ptr_elem_ty = existing_ssbo_ptr[slot];
            plan.mk_ptr_elem = false;
        } else {
            plan.ptr_elem_ty = fresh()?;
            plan.mk_ptr_elem = true;
        }
        if plan.needs_read {
            let ety = plan.elem_ty as usize;
            if ety < b && c0_by_ty[ety] != 0 {
                plan.const_zero = c0_by_ty[ety];
                plan.mk_const_zero = false;
            } else {
                plan.const_zero = fresh()?;
                plan.mk_const_zero = true;
            }
            if ety < b && c1_by_ty[ety] != 0 {
                plan.const_one = c1_by_ty[ety];
                plan.mk_const_one = false;
            } else {
                plan.const_one = fresh()?;
                plan.mk_const_one = true;
            }
        }
    }

    let need_ext = version < SPV_VERSION_1_3 && !has_ssbo_ext;
    let annot_insert = if first_annot != nw { first_annot } else { first_fn };

    // Collect rewritten OpVariables so they are emitted strictly after their new pointer types.
    let mut deferred_vars: Vec<(u32, u32)> = Vec::new();
    for ins in instructions(&words[5..first_fn]) {
        let op = ins[0] & 0xffff;
        if op == OP_VARIABLE && ins.len() == 4 {
            let vid = ins[2] as usize;
            if vid < b && cands[vid].eligible {
                let slot = usize::from(cands[vid].is_signed);
                deferred_vars.push((plans[slot].ptr_struct_ty, ins[2]));
            }
        }
    }

    // Pass 5: emit rewritten SPIR-V module.
    let mut out = Vec::with_capacity(nw + 128);
    out.extend_from_slice(&words[..5]);

    let mut ext_emitted = false;
    let mut decs_emitted = false;
    let mut types_emitted = false;
    let mut off = 5usize;

    for ins in instructions(&words[5..]) {
        let op = ins[0] & 0xffff;

        if need_ext && !ext_emitted && off == last_cap_end {
            push_spv_extension(&mut out, EXT_STORAGE_BUFFER_CLASS);
            ext_emitted = true;
        }

        if !decs_emitted && off == annot_insert {
            for plan in &plans {
                if !plan.active {
                    continue;
                }
                out.extend_from_slice(&[(3 << 16) | OP_DECORATE, plan.struct_ty, DEC_BLOCK]);
                out.extend_from_slice(&[
                    (4 << 16) | OP_DECORATE,
                    plan.rt_arr_ty,
                    DEC_ARRAY_STRIDE,
                    4,
                ]);
                out.extend_from_slice(&[
                    (5 << 16) | OP_MEMBER_DECORATE,
                    plan.struct_ty,
                    0,
                    DEC_OFFSET,
                    0,
                ]);
            }
            decs_emitted = true;
        }

        if !types_emitted && off == first_fn {
            if mk_t_u32 {
                out.extend_from_slice(&[(4 << 16) | OP_TYPE_INT, t_u32, 32, 0]);
            }
            if mk_c_u32_zero {
                out.extend_from_slice(&[(4 << 16) | OP_CONSTANT, t_u32, c_u32_zero, 0]);
            }
            for plan in &plans {
                if !plan.active {
                    continue;
                }
                if plan.mk_const_zero {
                    out.extend_from_slice(&[
                        (4 << 16) | OP_CONSTANT,
                        plan.elem_ty,
                        plan.const_zero,
                        0,
                    ]);
                }
                if plan.mk_const_one {
                    out.extend_from_slice(&[
                        (4 << 16) | OP_CONSTANT,
                        plan.elem_ty,
                        plan.const_one,
                        1,
                    ]);
                }
                out.extend_from_slice(&[
                    (3 << 16) | OP_TYPE_RUNTIME_ARRAY,
                    plan.rt_arr_ty,
                    plan.elem_ty,
                ]);
                out.extend_from_slice(&[
                    (3 << 16) | OP_TYPE_STRUCT,
                    plan.struct_ty,
                    plan.rt_arr_ty,
                ]);
                out.extend_from_slice(&[
                    (4 << 16) | OP_TYPE_POINTER,
                    plan.ptr_struct_ty,
                    SC_STORAGE_BUFFER,
                    plan.struct_ty,
                ]);
                if plan.mk_ptr_elem {
                    out.extend_from_slice(&[
                        (4 << 16) | OP_TYPE_POINTER,
                        plan.ptr_elem_ty,
                        SC_STORAGE_BUFFER,
                        plan.elem_ty,
                    ]);
                }
            }
            for &(ptr_ty, var_id) in &deferred_vars {
                out.extend_from_slice(&[
                    (4 << 16) | OP_VARIABLE,
                    ptr_ty,
                    var_id,
                    SC_STORAGE_BUFFER,
                ]);
            }
            types_emitted = true;
        }

        // Skip original OpVariable declarations for rewritten bindings (emitted above).
        if off < first_fn && op == OP_VARIABLE && ins.len() == 4 {
            let vid = ins[2] as usize;
            if vid < b && cands[vid].eligible {
                off += ins.len();
                continue;
            }
        }

        // Drop dead OpLoad of rewritten image variables.
        if off >= first_fn && op == OP_LOAD && ins.len() == 4 {
            let p = ins[3] as usize;
            if p < b && cands[p].eligible {
                off += ins.len();
                continue;
            }
        }

        // Rewrite OpImageTexelPointer -> OpAccessChain.
        if op == OP_IMAGE_TEXEL_POINTER && ins.len() == 6 {
            let p = ins[3] as usize;
            if p < b && cands[p].eligible {
                let slot = usize::from(cands[p].is_signed);
                out.extend_from_slice(&[
                    (6 << 16) | OP_ACCESS_CHAIN,
                    plans[slot].ptr_elem_ty,
                    ins[2],
                    ins[3],
                    c_u32_zero,
                    ins[4],
                ]);
                off += ins.len();
                continue;
            }
        }

        // Rewrite OpImageRead -> OpAccessChain + OpLoad + OpCompositeConstruct(r, 0, 0, 1).
        if op == OP_IMAGE_READ && ins.len() == 5 {
            let img = ins[3] as usize;
            if img < b && load_to_var[img] != 0 {
                let vid = load_to_var[img] as usize;
                if cands[vid].eligible {
                    let slot = usize::from(cands[vid].is_signed);
                    let plan = &plans[slot];
                    let tmp_ptr = fresh()?;
                    let tmp_val = fresh()?;
                    out.extend_from_slice(&[
                        (6 << 16) | OP_ACCESS_CHAIN,
                        plan.ptr_elem_ty,
                        tmp_ptr,
                        vid as u32,
                        c_u32_zero,
                        ins[4],
                    ]);
                    out.extend_from_slice(&[(4 << 16) | OP_LOAD, plan.elem_ty, tmp_val, tmp_ptr]);
                    out.extend_from_slice(&[
                        (7 << 16) | OP_COMPOSITE_CONSTRUCT,
                        ins[1],
                        ins[2],
                        tmp_val,
                        plan.const_zero,
                        plan.const_zero,
                        plan.const_one,
                    ]);
                    off += ins.len();
                    continue;
                }
            }
        }

        // Rewrite OpImageWrite -> (optional OpCompositeExtract lane 0) + OpAccessChain + OpStore.
        if op == OP_IMAGE_WRITE && ins.len() == 4 {
            let img = ins[1] as usize;
            if img < b && load_to_var[img] != 0 {
                let vid = load_to_var[img] as usize;
                if cands[vid].eligible {
                    let slot = usize::from(cands[vid].is_signed);
                    let plan = &plans[slot];
                    let val = ins[3];
                    let vty = res_ty[val as usize];
                    let scalar = if vty == plan.elem_ty {
                        val
                    } else {
                        let s = fresh()?;
                        out.extend_from_slice(&[
                            (5 << 16) | OP_COMPOSITE_EXTRACT,
                            plan.elem_ty,
                            s,
                            val,
                            0,
                        ]);
                        s
                    };
                    let tmp_ptr = fresh()?;
                    out.extend_from_slice(&[
                        (6 << 16) | OP_ACCESS_CHAIN,
                        plan.ptr_elem_ty,
                        tmp_ptr,
                        vid as u32,
                        c_u32_zero,
                        ins[2],
                    ]);
                    out.extend_from_slice(&[(3 << 16) | OP_STORE, tmp_ptr, scalar]);
                    off += ins.len();
                    continue;
                }
            }
        }

        out.extend_from_slice(ins);
        off += ins.len();
    }

    out[3] = next_id;
    Some(TbufAtomicResult {
        words: out,
        rewritten_bindings,
    })
}

/// Rewrites eligible storage texel buffer atomics using `base_binding = 0`.
pub fn rewrite_tbuf_atomics(words: &[u32]) -> Option<TbufAtomicResult> {
    rewrite_tbuf_atomics_base(words, 0)
}

/// C ABI of [`rewrite_tbuf_atomics_base`] for a shader stage ID (`dmsh_abi_vk.h`).
///
/// Returns a `malloc`'d buffer owned by the caller (release with `free`) when rewritten,
/// populating `*out_nwords` and `*out_mask` (when non-null). Returns null when unchanged,
/// on fast-path skip, on null/empty input, or on error/panic.
///
/// # Safety
/// `words` must be null or point to `nwords` readable `u32` words. Non-null outputs
/// (`out_nwords`, `out_mask`) must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_tbuf_atomic_stage_alloc(
    words: *const u32,
    nwords: usize,
    stage: u8,
    out_nwords: *mut usize,
    out_mask: *mut u64,
) -> *mut u32 {
    if !out_nwords.is_null() {
        // SAFETY: caller guarantees `out_nwords` is writable when non-null.
        unsafe { *out_nwords = 0 };
    }
    if !out_mask.is_null() {
        // SAFETY: caller guarantees `out_mask` is writable when non-null.
        unsafe { *out_mask = 0 };
    }
    if words.is_null() || nwords == 0 {
        return core::ptr::null_mut();
    }
    // SAFETY: caller guarantees `words` points to `nwords` readable words.
    let slice = unsafe { c_words(words, nwords) };
    let base = stage_binding_base(stage);
    match std::panic::catch_unwind(|| rewrite_tbuf_atomics_base(slice, base)) {
        Ok(Some(res)) => {
            let mut n = 0usize;
            // SAFETY: `n` is local writable storage; `to_c` allocates with `malloc`.
            let ptr = unsafe { to_c(&res.words, &mut n) };
            if ptr.is_null() {
                return core::ptr::null_mut();
            }
            if !out_nwords.is_null() {
                // SAFETY: caller guarantees `out_nwords` is writable when non-null.
                unsafe { *out_nwords = n };
            }
            if !out_mask.is_null() {
                // SAFETY: caller guarantees `out_mask` is writable when non-null.
                unsafe { *out_mask = res.rewritten_bindings };
            }
            ptr
        }
        _ => core::ptr::null_mut(),
    }
}

/// Maps `VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER` (5) to `VK_DESCRIPTOR_TYPE_STORAGE_BUFFER` (7)
/// when `binding` is inside `stage`'s 64-slot window and its bit is set in `mask`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_tbuf_atomic_desc(desc: u8, binding: u16, stage: u8, mask: u64) -> u8 {
    if mask != 0 && desc == VK_DESC_STORAGE_TEXEL_BUFFER {
        let base = stage_binding_base(stage);
        let b = u32::from(binding);
        if b >= base && b < base.saturating_add(64) && ((mask >> (b - base)) & 1) != 0 {
            return VK_DESC_STORAGE_BUFFER;
        }
    }
    desc
}

/// C ABI of [`rewrite_tbuf_atomics`].
///
/// Returns:
/// - `1` when rewritten (`*out_words` allocated via `malloc`, caller frees with `free`;
///   `*out_nwords` and `*out_mask` populated).
/// - `0` when unchanged / fast-path (`*out_words = NULL`, `*out_nwords = 0`, `*out_mask = 0`).
/// - `-1` on invalid arguments, out-of-memory, or panic.
///
/// # Safety
/// `words` must point to `nwords` readable `u32` words. `out_words`, `out_nwords`, and
/// `out_mask` must be valid, writable, non-null pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_tbuf_atomic_rewrite(
    words: *const u32,
    nwords: usize,
    out_words: *mut *mut u32,
    out_nwords: *mut usize,
    out_mask: *mut u64,
) -> i32 {
    if words.is_null() || out_words.is_null() || out_nwords.is_null() || out_mask.is_null() {
        return -1;
    }
    // SAFETY: outputs are non-null and writable per contract.
    unsafe {
        *out_words = core::ptr::null_mut();
        *out_nwords = 0;
        *out_mask = 0;
    }
    // SAFETY: caller guarantees `words` points to `nwords` readable words.
    let slice = unsafe { c_words(words, nwords) };
    match std::panic::catch_unwind(|| rewrite_tbuf_atomics(slice)) {
        Ok(None) => 0,
        Ok(Some(res)) => {
            // SAFETY: `out_nwords` is writable per contract; `to_c` allocates with `malloc`.
            let ptr = unsafe { to_c(&res.words, out_nwords) };
            if ptr.is_null() {
                return -1;
            }
            // SAFETY: `out_words` and `out_mask` are writable per contract.
            unsafe {
                *out_words = ptr;
                *out_mask = res.rewritten_bindings;
            }
            1
        }
        Err(_) => -1,
    }
}
