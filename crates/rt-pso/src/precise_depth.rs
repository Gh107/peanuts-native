// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on igawa6's original C implementation (vka_spv_precise_depth in vka_spvpatch.c).
//! NoContraction on the arithmetic that feeds a pixel shader's FragDepth store (`vka_spv_precise_depth` in
//! `engine/gfx/vk_android/vka_spvpatch.c`): a later EQUAL pass may compare this depth with one another shader
//! calculated, so the guest's separate multiplies and adds, and its explicit fused multiply-adds, must stay as they
//! are. The scalar SSA expression of each direct store to the FragDepth variable is followed through FNegate, copies,
//! selects, phis and GLSL floating-point min/max/clamp operations; each FAdd, FSub, FMul, FDiv and GLSL Fma in it without NoContraction gets one, inserted before
//! the FragDepth BuiltIn decoration, in the order found.

use crate::spv::*;

/// The C rewrite leaves a module with a larger id bound alone.
const MAX_BOUND: u32 = 0x3f_ffff;

const GLSL_FMIN: u32 = 37;
const GLSL_FMAX: u32 = 40;
const GLSL_FCLAMP: u32 = 43;
const GLSL_NMIN: u32 = 79;
const GLSL_NCLAMP: u32 = 81;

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
fn is_glsl(w: &[u32]) -> bool {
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
    let mut expr = crate::words::table::<Expr>(bound)?;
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
            OP_F_ADD | OP_F_SUB | OP_FMUL | OP_F_DIV if len == 5 => (3, 1, true),
            // A range operation can select any of its arguments. Follow the
            // value and bounds without decorating the selection itself.
            OP_EXT_INST if len >= 5 && glsl != 0 && w[i + 3] == glsl => match (w[i + 4], len) {
                (GLSL_FMA, 8) => (5, 1, true),
                (GLSL_FMIN | GLSL_FMAX | GLSL_NMIN | GLSL_NMAX, 7)
                | (GLSL_FCLAMP | GLSL_NCLAMP, 8) => (5, 1, false),
                _ => (0, 1, false),
            },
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
    let mut out = Vec::new();
    out.try_reserve_exact(nw + 3 * additions).ok()?;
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
