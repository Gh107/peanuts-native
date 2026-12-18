// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on igawa6's original C implementation (vka_spv_precise_depth in vka_spvpatch.c).
//! NoContraction on the arithmetic that feeds a pixel shader's FragDepth store (`vka_spv_precise_depth` in
//! `engine/gfx/vk_android/vka_spvpatch.c`): a later EQUAL pass may compare this depth with one another shader
//! calculated, so the guest's separate multiplies and adds, and its explicit fused multiply-adds, must stay as they
//! are. The scalar SSA expression of each direct store to the FragDepth variable is followed through FNegate, copies,
//! selects and phis; each FAdd, FSub, FMul, FDiv and GLSL Fma in it without NoContraction gets one, inserted before
//! the FragDepth BuiltIn decoration, in the order found.

const OP_EXT_INST_IMPORT: u32 = 11;
const OP_EXT_INST: u32 = 12;
const OP_FUNCTION: u32 = 54;
const OP_STORE: u32 = 62;
const OP_DECORATE: u32 = 71;
const OP_COPY_OBJECT: u32 = 83;
const OP_F_NEGATE: u32 = 127;
const OP_F_ADD: u32 = 129;
const OP_F_SUB: u32 = 131;
const OP_F_MUL: u32 = 133;
const OP_F_DIV: u32 = 136;
const OP_SELECT: u32 = 169;
const OP_PHI: u32 = 245;
const DEC_BUILTIN: u32 = 11;
const DEC_NO_CONTRACTION: u32 = 42;
const BI_FRAG_DEPTH: u32 = 22;
const GLSL_FMA: u32 = 50;
/// The C rewrite leaves a module with a larger id bound alone.
const MAX_BOUND: u32 = 0x3f_ffff;

#[derive(Clone, Copy, Default)]
struct Expr {
    offset: usize,
    first: u8,
    stride: u8,
    arithmetic: bool,
    precise: bool,
    seen: bool,
}

/// Whether the four words (an OpExtInstImport's name) are the NUL-terminated name `GLSL.std.450`.
pub(crate) fn is_glsl(w: &[u32]) -> bool {
    let bytes: Vec<u8> = w.iter().flat_map(|x| x.to_le_bytes()).collect();
    bytes.starts_with(b"GLSL.std.450\0")
}

/// The module with the NoContraction decorations added, or `None` when there is nothing to add (no FragDepth
/// BuiltIn, no unmarked arithmetic in its stores' expressions) or the words are not a module the C function reads.
pub fn precise_depth(w: &[u32]) -> Option<Vec<u32>> {
    let nw = w.len();
    if nw < 5 || w[0] != 0x0723_0203 || w[3] == 0 || w[3] > MAX_BOUND {
        return None;
    }
    let bound = w[3] as usize;
    let (mut glsl, mut depth, mut insert) = (0u32, 0u32, 0usize);
    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if len == 0 || len > nw - i {
            return None;
        }
        if op == OP_FUNCTION {
            break;
        }
        if op == OP_EXT_INST_IMPORT && len == 6 && is_glsl(&w[i + 2..i + 6]) {
            glsl = w[i + 1];
        }
        if op == OP_DECORATE && len == 4 && w[i + 2] == DEC_BUILTIN && w[i + 3] == BI_FRAG_DEPTH {
            insert = i;
            depth = w[i + 1];
        }
        i += len;
    }
    if depth == 0 || depth as usize >= bound {
        return None;
    }
    let mut expr = vec![Expr::default(); bound];
    let mut queue: Vec<u32> = Vec::new();
    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if len == 0 || len > nw - i {
            return None;
        }
        if op == OP_DECORATE
            && len == 3
            && w[i + 2] == DEC_NO_CONTRACTION
            && (w[i + 1] as usize) < bound
        {
            expr[w[i + 1] as usize].precise = true;
        }
        if op == OP_STORE
            && len >= 3
            && w[i + 1] == depth
            && (w[i + 2] as usize) < bound
            && !expr[w[i + 2] as usize].seen
        {
            expr[w[i + 2] as usize].seen = true;
            queue.push(w[i + 2]);
        }
        let (first, stride, arithmetic) = match op {
            OP_F_ADD | OP_F_SUB | OP_F_MUL | OP_F_DIV if len == 5 => (3, 1, true),
            OP_EXT_INST if len == 8 && glsl != 0 && w[i + 3] == glsl && w[i + 4] == GLSL_FMA => {
                (5, 1, true)
            }
            OP_F_NEGATE | OP_COPY_OBJECT if len == 4 => (3, 1, false),
            OP_SELECT if len == 6 => (4, 1, false),
            OP_PHI if len >= 5 => (3, 2, false),
            _ => (0, 1, false),
        };
        if first != 0 && (w[i + 2] as usize) < bound {
            let e = &mut expr[w[i + 2] as usize];
            (e.offset, e.first, e.stride, e.arithmetic) = (i, first, stride, arithmetic);
        }
        i += len;
    }
    let mut additions = 0usize;
    let mut q = 0;
    while q < queue.len() {
        let e = expr[queue[q] as usize];
        q += 1;
        if e.first == 0 {
            continue;
        }
        if e.arithmetic && !e.precise {
            additions += 1;
        }
        let len = (w[e.offset] >> 16) as usize;
        let mut j = e.first as usize;
        while j < len {
            let id = w[e.offset + j];
            j += e.stride as usize;
            if id as usize >= bound || expr[id as usize].seen {
                continue;
            }
            expr[id as usize].seen = true;
            queue.push(id);
        }
    }
    if additions == 0 {
        return None;
    }
    let mut out = Vec::with_capacity(nw + 3 * additions);
    out.extend_from_slice(&w[..insert]);
    for &id in &queue {
        let e = expr[id as usize];
        if e.arithmetic && !e.precise {
            out.extend_from_slice(&[(3 << 16) | OP_DECORATE, id, DEC_NO_CONTRACTION]);
        }
    }
    out.extend_from_slice(&w[insert..]);
    Some(out)
}

/// C ABI of [`precise_depth`]. Returns 1 with the rewritten module in `out` and its length in `*out_nw`; 0 when
/// there is nothing to do; -2 when `out` is null or `out_cap` too small, with the length needed in `*out_nw` (call
/// again with that much room); -1 on a null `w` or `out_nw`, or a panic.
///
/// # Safety
/// `w` must point to `nw` readable words, `out` be null or point to `out_cap` writable words, and `out_nw` point to
/// a writable `usize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_precise_depth(
    w: *const u32,
    nw: usize,
    out: *mut u32,
    out_cap: usize,
    out_nw: *mut usize,
) -> i32 {
    if w.is_null() || out_nw.is_null() {
        return -1;
    }
    // SAFETY: non-null, and `nw` readable words per contract.
    let words = unsafe { core::slice::from_raw_parts(w, nw) };
    match std::panic::catch_unwind(|| precise_depth(words)) {
        Ok(Some(o)) => {
            // SAFETY: `out_nw` is non-null and writable per contract.
            unsafe { *out_nw = o.len() };
            if out.is_null() || o.len() > out_cap {
                return -2;
            }
            // SAFETY: `out` has room for `out_cap` >= `o.len()` words and does not overlap `o`.
            unsafe { core::ptr::copy_nonoverlapping(o.as_ptr(), out, o.len()) };
            1
        }
        Ok(None) => 0,
        Err(_) => -1,
    }
}
