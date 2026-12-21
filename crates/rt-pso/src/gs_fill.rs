// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Degenerate primitive fallback for culling geometry shaders
//! (`vka_spv_gs_fill` in `engine/gfx/vk_android/vka_spvpatch.c`).
//!
//! Tile-based renderers can evaluate float culling tests differently across
//! binning and rendering passes, causing some drivers to hang when a geometry
//! invocation emits no primitive. A Private flag is cleared at entry and set
//! after each `OpEmitVertex`; before every `OpReturn` in the entry function, if
//! it is still clear, one degenerate primitive with all positions at
//! `(0, 0, 0, -1)` is emitted.

use core::ffi::c_char;

use crate::replay::{c_words, put_text, to_c};

const SPV_MAGIC: u32 = 0x0723_0203;

const OP_LINE: u32 = 8;
const OP_ENTRY_POINT: u32 = 15;
const OP_EXECUTION_MODE: u32 = 16;
const OP_TYPE_BOOL: u32 = 20;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_FLOAT: u32 = 22;
const OP_TYPE_VECTOR: u32 = 23;
const OP_TYPE_STRUCT: u32 = 30;
const OP_TYPE_POINTER: u32 = 32;
const OP_CONSTANT: u32 = 43;
const OP_CONSTANT_COMPOSITE: u32 = 44;
const OP_FUNCTION: u32 = 54;
const OP_FUNCTION_PARAMETER: u32 = 55;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_STORE: u32 = 62;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_DECORATE: u32 = 71;
const OP_MEMBER_DECORATE: u32 = 72;
const OP_I_EQUAL: u32 = 170;
const OP_EMIT_VERTEX: u32 = 218;
const OP_END_PRIMITIVE: u32 = 219;
const OP_EMIT_STREAM_VERTEX: u32 = 220;
const OP_END_STREAM_PRIMITIVE: u32 = 221;
const OP_SELECTION_MERGE: u32 = 247;
const OP_LABEL: u32 = 248;
const OP_BRANCH: u32 = 249;
const OP_BRANCH_CONDITIONAL: u32 = 250;
const OP_RETURN: u32 = 253;
const OP_NO_LINE: u32 = 317;

const EXEC_GEOMETRY: u32 = 3;
const MODE_OUTPUT_VERTICES: u32 = 26;
const MODE_OUTPUT_POINTS: u32 = 27;
const MODE_OUTPUT_LINE_STRIP: u32 = 28;
const MODE_OUTPUT_TRIANGLE_STRIP: u32 = 29;
const DEC_BUILTIN: u32 = 11;
const BI_POSITION: u32 = 0;
const SC_OUTPUT: u32 = 3;
const SC_PRIVATE: u32 = 6;

const F32_NEG_ONE_BITS: u32 = 0xbf80_0000;

/// Minimal declaration table for `gs_fill`.
struct SpvDecl {
    bound: usize,
    op: Vec<u32>,
    a1: Vec<u32>,
    a2: Vec<u32>,
}

impl SpvDecl {
    fn open(w: &[u32]) -> Option<Self> {
        if w.len() < 5 || w[0] != SPV_MAGIC {
            return None;
        }
        let bound = w[3] as usize;
        let mut op_tab = crate::words::table::<u32>(bound)?;
        let mut a1 = crate::words::table::<u32>(bound)?;
        let mut a2 = crate::words::table::<u32>(bound)?;
        let mut body = false;
        let mut i = 5;
        while i < w.len() {
            let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
            if len == 0 || len > w.len() - i {
                return None;
            }
            if op == OP_FUNCTION {
                body = true;
            }
            if body {
                i += len;
                continue;
            }
            let mut r = 0u32;
            let mut x1 = 0u32;
            let mut x2 = 0u32;
            if matches!(
                op,
                OP_TYPE_FLOAT | OP_TYPE_INT | OP_TYPE_VECTOR | OP_TYPE_POINTER | OP_TYPE_STRUCT
            ) && len >= 2
            {
                r = w[i + 1];
                if len > 2 {
                    x1 = w[i + 2];
                }
                if len > 3 {
                    x2 = w[i + 3];
                }
            } else if op == OP_VARIABLE && len >= 4 {
                r = w[i + 2];
                x1 = w[i + 1];
                x2 = w[i + 3];
            }
            if r != 0 && (r as usize) < bound {
                op_tab[r as usize] = op;
                a1[r as usize] = x1;
                a2[r as usize] = x2;
            }
            i += len;
        }
        Some(Self {
            bound,
            op: op_tab,
            a1,
            a2,
        })
    }

    fn find(&self, mut pred: impl FnMut(usize) -> bool) -> u32 {
        for t in 1..self.bound {
            if pred(t) {
                return t as u32;
            }
        }
        0
    }
}

/// Rewrites a geometry shader so any path returning without emitting outputs one degenerate
/// primitive instead. Returns `Ok(None)` when the module is not eligible (e.g. uses streams,
/// has emits outside the entry function, or lacks a vec4 float Position output), `Ok(Some(words))`
/// when rewritten, or `Err(reason)` on malformed input.
pub fn gs_fill(w: &[u32]) -> Result<Option<Vec<u32>>, String> {
    let nw = w.len();
    let g = SpvDecl::open(w).ok_or("not SPIR-V")?;

    let (mut ep, mut ep_at, mut neps) = (0u32, 0usize, 0u32);
    let (mut nv, mut maxv, mut first_fn) = (0u32, 0u32, 0usize);
    let mut t_bool = 0u32;
    // 1: struct whose member 0 is BuiltIn Position; 2: variable decorated BuiltIn Position.
    let mut posblk = crate::words::table::<u8>(g.bound).ok_or("out of memory")?;

    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if op == OP_FUNCTION {
            first_fn = i;
            break;
        }
        if op == OP_ENTRY_POINT && len >= 3 {
            neps += 1;
            if w[i + 1] == EXEC_GEOMETRY {
                ep = w[i + 2];
                ep_at = i;
            }
        }
        if op == OP_EXECUTION_MODE && len >= 3 && w[i + 1] == ep {
            match w[i + 2] {
                MODE_OUTPUT_VERTICES if len >= 4 => maxv = w[i + 3],
                MODE_OUTPUT_POINTS => nv = 1,
                MODE_OUTPUT_LINE_STRIP => nv = 2,
                MODE_OUTPUT_TRIANGLE_STRIP => nv = 3,
                _ => {}
            }
        }
        if op == OP_MEMBER_DECORATE
            && len >= 5
            && w[i + 2] == 0
            && w[i + 3] == DEC_BUILTIN
            && w[i + 4] == BI_POSITION
            && (w[i + 1] as usize) < g.bound
        {
            posblk[w[i + 1] as usize] = 1;
        }
        if op == OP_DECORATE
            && len >= 4
            && w[i + 2] == DEC_BUILTIN
            && w[i + 3] == BI_POSITION
            && (w[i + 1] as usize) < g.bound
        {
            posblk[w[i + 1] as usize] = 2;
        }
        if op == OP_TYPE_BOOL && len >= 2 {
            t_bool = w[i + 1];
        }
        i += len;
    }

    if ep == 0 || neps != 1 || nv == 0 || maxv < nv || first_fn == 0 {
        return Ok(None);
    }

    // All emits must be in the entry function and none may target a stream.
    let (mut cur_fn, mut nemit) = (0u32, 0u32);
    let mut i = first_fn;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if len == 0 || len > nw - i {
            return Err("bad instruction length".into());
        }
        if op == OP_FUNCTION && len >= 3 {
            cur_fn = w[i + 2];
        }
        if op == OP_EMIT_STREAM_VERTEX || op == OP_END_STREAM_PRIMITIVE {
            return Ok(None);
        }
        if op == OP_EMIT_VERTEX || op == OP_END_PRIMITIVE {
            if cur_fn != ep {
                return Ok(None);
            }
            if op == OP_EMIT_VERTEX {
                nemit += 1;
            }
        }
        i += len;
    }
    if nemit == 0 {
        return Ok(None);
    }

    // Locate gl_Position as member 0 of an Output block or a direct Output variable.
    let (mut posvar, mut v4, mut posvar_direct) = (0u32, 0u32, false);
    for v in 1..g.bound {
        if g.op[v] != OP_VARIABLE || g.a2[v] != SC_OUTPUT || (g.a1[v] as usize) >= g.bound {
            continue;
        }
        let t = g.a2[g.a1[v] as usize] as usize;
        if t < g.bound && g.op[t] == OP_TYPE_STRUCT && posblk[t] == 1 {
            posvar = v as u32;
            v4 = g.a1[t];
            break;
        } else if posblk[v] == 2 {
            posvar = v as u32;
            posvar_direct = true;
            v4 = t as u32;
            break;
        }
    }
    if posvar == 0 || (v4 as usize) >= g.bound || g.op[v4 as usize] != OP_TYPE_VECTOR || g.a2[v4 as usize] != 4 {
        return Ok(None);
    }
    let t_f = g.a1[v4 as usize];
    if (t_f as usize) >= g.bound || g.op[t_f as usize] != OP_TYPE_FLOAT || g.a1[t_f as usize] != 32 {
        return Ok(None);
    }

    let mut nb = w[3];
    let mut fresh = || -> Result<u32, String> {
        let id = nb;
        nb = nb.checked_add(1).ok_or("out of memory")?;
        Ok(id)
    };

    let mut decl = Vec::<u32>::new();
    let mut t_u = g.find(|t| g.op[t] == OP_TYPE_INT && g.a1[t] == 32 && g.a2[t] == 0);
    if t_u == 0 {
        t_u = fresh()?;
        decl.extend_from_slice(&[(4 << 16) | OP_TYPE_INT, t_u, 32, 0]);
    }
    if t_bool == 0 {
        t_bool = fresh()?;
        decl.extend_from_slice(&[(2 << 16) | OP_TYPE_BOOL, t_bool]);
    }
    let mut p_priv = g.find(|t| g.op[t] == OP_TYPE_POINTER && g.a1[t] == SC_PRIVATE && g.a2[t] == t_u);
    if p_priv == 0 {
        p_priv = fresh()?;
        decl.extend_from_slice(&[(4 << 16) | OP_TYPE_POINTER, p_priv, SC_PRIVATE, t_u]);
    }
    let mut p_out = 0u32;
    if !posvar_direct {
        p_out = g.find(|t| g.op[t] == OP_TYPE_POINTER && g.a1[t] == SC_OUTPUT && g.a2[t] == v4);
        if p_out == 0 {
            p_out = fresh()?;
            decl.extend_from_slice(&[(4 << 16) | OP_TYPE_POINTER, p_out, SC_OUTPUT, v4]);
        }
    }
    let (u0, u1, f0, fm1, dead, flag) = (
        fresh()?,
        fresh()?,
        fresh()?,
        fresh()?,
        fresh()?,
        fresh()?,
    );
    decl.extend_from_slice(&[
        (4 << 16) | OP_CONSTANT,
        t_u,
        u0,
        0,
        (4 << 16) | OP_CONSTANT,
        t_u,
        u1,
        1,
        (4 << 16) | OP_CONSTANT,
        t_f,
        f0,
        0,
        (4 << 16) | OP_CONSTANT,
        t_f,
        fm1,
        F32_NEG_ONE_BITS,
        (7 << 16) | OP_CONSTANT_COMPOSITE,
        v4,
        dead,
        f0,
        f0,
        f0,
        fm1,
        (4 << 16) | OP_VARIABLE,
        p_priv,
        flag,
        SC_PRIVATE,
    ]);

    let mut o = Vec::new();
    o.try_reserve_exact(nw + decl.len() + 64)
        .map_err(|_| "out of memory")?;
    o.extend_from_slice(&w[..5]);

    let mut in_ep = false;
    let mut cleared = false;
    let mut nret = 0u32;
    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        let ins = &w[i..i + len];
        if i == first_fn {
            o.extend_from_slice(&decl);
        }
        if i == ep_at && w[1] >= 0x10400 {
            let at = o.len();
            o.extend_from_slice(ins);
            o.push(flag);
            o[at] = (((o.len() - at) as u32) << 16) | OP_ENTRY_POINT;
            i += len;
            continue;
        }
        if op == OP_FUNCTION && len >= 3 {
            in_ep = ins[2] == ep;
            cleared = false;
        }
        if in_ep
            && !cleared
            && !matches!(
                op,
                OP_FUNCTION
                    | OP_FUNCTION_PARAMETER
                    | OP_LABEL
                    | OP_VARIABLE
                    | OP_LINE
                    | OP_NO_LINE
            )
        {
            o.extend_from_slice(&[(3 << 16) | OP_STORE, flag, u0]);
            cleared = true;
        }
        if in_ep && op == OP_RETURN {
            let (ld, z, fill, merge) = (fresh()?, fresh()?, fresh()?, fresh()?);
            o.extend_from_slice(&[
                (4 << 16) | OP_LOAD,
                t_u,
                ld,
                flag,
                (5 << 16) | OP_I_EQUAL,
                t_bool,
                z,
                ld,
                u0,
                (3 << 16) | OP_SELECTION_MERGE,
                merge,
                0,
                (4 << 16) | OP_BRANCH_CONDITIONAL,
                z,
                fill,
                merge,
                (2 << 16) | OP_LABEL,
                fill,
            ]);
            for _ in 0..nv {
                let dst = if posvar_direct {
                    posvar
                } else {
                    let c = fresh()?;
                    o.extend_from_slice(&[(5 << 16) | OP_ACCESS_CHAIN, p_out, c, posvar, u0]);
                    c
                };
                o.extend_from_slice(&[(3 << 16) | OP_STORE, dst, dead, (1 << 16) | OP_EMIT_VERTEX]);
            }
            o.extend_from_slice(&[
                (1 << 16) | OP_END_PRIMITIVE,
                (2 << 16) | OP_BRANCH,
                merge,
                (2 << 16) | OP_LABEL,
                merge,
            ]);
            nret += 1;
        }
        o.extend_from_slice(ins);
        if in_ep && op == OP_EMIT_VERTEX {
            o.extend_from_slice(&[(3 << 16) | OP_STORE, flag, u1]);
        }
        i += len;
    }

    if nret == 0 {
        return Err("no OpReturn in the entry function".into());
    }
    o[3] = nb;
    Ok(Some(o))
}

/// C ABI of [`gs_fill`]. Returns a malloc'd module owned by the caller (release with `free`),
/// or null when nothing needed rewriting (`err` empty) or on error (`err` filled).
///
/// # Safety
/// `w` must be null or contain `nw` readable words. Non-null outputs (`out_nw`, `err`) must be
/// writable for their stated sizes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_gs_fill_alloc(
    w: *const u32,
    nw: usize,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    // SAFETY: all pointers are null or valid/writable per contract.
    unsafe {
        if !out_nw.is_null() {
            *out_nw = 0;
        }
        put_text(err, errn, "");
        match std::panic::catch_unwind(|| gs_fill(c_words(w, nw))) {
            Ok(Ok(None)) => core::ptr::null_mut(),
            Ok(Ok(Some(o))) => {
                let p = to_c(&o, out_nw);
                if p.is_null() {
                    put_text(err, errn, "out of memory");
                }
                p
            }
            Ok(Err(why)) => {
                put_text(err, errn, &why);
                core::ptr::null_mut()
            }
            Err(_) => {
                put_text(err, errn, "rt-pso panicked");
                core::ptr::null_mut()
            }
        }
    }
}
