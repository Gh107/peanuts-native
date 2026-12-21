// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Geometry shader output passthrough linking
//! (`vka_spv_gs_link` in `engine/gfx/vk_android/vka_spvpatch.c`).
//!
//! When a pixel shader reads a user input location that the preceding geometry
//! shader does not emit, strict Vulkan drivers reject the pipeline. This pass
//! adds the missing Output variables to the geometry shader and writes them
//! before every `OpEmitVertex` / `OpEmitStreamVertex` by copying the matching
//! vertex shader output for the emitted `gl_in` vertex index (reusing an
//! existing GS input array when present), or writing `OpConstantNull` when the
//! vertex shader does not provide that location either.

use core::ffi::c_char;

use crate::replay::{c_words, put_text, to_c};

const SPV_MAGIC: u32 = 0x0723_0203;

const OP_ENTRY_POINT: u32 = 15;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_FLOAT: u32 = 22;
const OP_TYPE_VECTOR: u32 = 23;
const OP_TYPE_ARRAY: u32 = 28;
const OP_TYPE_STRUCT: u32 = 30;
const OP_TYPE_POINTER: u32 = 32;
const OP_CONSTANT: u32 = 43;
const OP_CONSTANT_NULL: u32 = 46;
const OP_FUNCTION: u32 = 54;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_STORE: u32 = 62;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
const OP_DECORATE: u32 = 71;
const OP_MEMBER_DECORATE: u32 = 72;
const OP_DECORATION_GROUP: u32 = 73;
const OP_GROUP_DECORATE: u32 = 74;
const OP_GROUP_MEMBER_DECORATE: u32 = 75;
const OP_EMIT_VERTEX: u32 = 218;
const OP_EMIT_STREAM_VERTEX: u32 = 220;
const OP_DECORATE_ID: u32 = 332;
const OP_DECORATE_STRING: u32 = 5632;
const OP_MEMBER_DECORATE_STRING: u32 = 5633;

const SC_INPUT: u32 = 1;
const SC_OUTPUT: u32 = 3;
const DEC_BUILTIN: u32 = 11;
const DEC_LOCATION: u32 = 30;
const DEC_COMPONENT: u32 = 31;
const BI_POSITION: u32 = 0;

fn is_annot(op: u32) -> bool {
    matches!(
        op,
        OP_DECORATE
            | OP_MEMBER_DECORATE
            | OP_DECORATION_GROUP
            | OP_GROUP_DECORATE
            | OP_GROUP_MEMBER_DECORATE
            | OP_DECORATE_ID
            | OP_DECORATE_STRING
            | OP_MEMBER_DECORATE_STRING
    )
}

/// Declarations indexed by result id before the first function.
struct SpvMod<'a> {
    w: &'a [u32],
    bound: usize,
    op: Vec<u32>,
    a1: Vec<u32>,
    a2: Vec<u32>,
}

impl<'a> SpvMod<'a> {
    fn open(w: &'a [u32]) -> Option<Self> {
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
                OP_TYPE_FLOAT
                    | OP_TYPE_INT
                    | OP_TYPE_VECTOR
                    | OP_TYPE_POINTER
                    | OP_TYPE_ARRAY
                    | OP_TYPE_STRUCT
            ) && len >= 2
            {
                r = w[i + 1];
                if len > 2 {
                    x1 = w[i + 2];
                }
                if len > 3 {
                    x2 = w[i + 3];
                }
            } else if (op == OP_VARIABLE || op == OP_CONSTANT) && len >= 4 {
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
            w,
            bound,
            op: op_tab,
            a1,
            a2,
        })
    }

    /// Signature: kind (1 float, 2 int, 3 uint, all 32-bit) << 4 | components; 0 otherwise.
    fn sig(&self, t: u32) -> u32 {
        let mut idx = t as usize;
        if idx >= self.bound {
            return 0;
        }
        let mut n = 1u32;
        if self.op[idx] == OP_TYPE_VECTOR {
            n = self.a2[idx];
            idx = self.a1[idx] as usize;
            if idx >= self.bound || !(2..=4).contains(&n) {
                return 0;
            }
        }
        if self.op[idx] == OP_TYPE_FLOAT && self.a1[idx] == 32 {
            return (1 << 4) | n;
        }
        if self.op[idx] == OP_TYPE_INT && self.a1[idx] == 32 {
            return ((if self.a2[idx] != 0 { 2 } else { 3 }) << 4) | n;
        }
        0
    }

    /// User Input or Output variables by Location: 0 none, 0xff unsupported type or Component.
    fn io(&self, sc: u32) -> Result<[u8; 32], String> {
        let mut sig = [0u8; 32];
        let mut comp = crate::words::table::<bool>(self.bound).ok_or("out of memory")?;
        let mut loc = crate::words::table::<u32>(self.bound).ok_or("out of memory")?;
        loc.fill(u32::MAX);
        let mut i = 5;
        while i < self.w.len() {
            let (op, len) = (self.w[i] & 0xffff, (self.w[i] >> 16) as usize);
            if op == OP_FUNCTION {
                break;
            }
            if op == OP_DECORATE && len >= 4 && (self.w[i + 1] as usize) < self.bound {
                let id = self.w[i + 1] as usize;
                if self.w[i + 2] == DEC_LOCATION {
                    loc[id] = self.w[i + 3];
                } else if self.w[i + 2] == DEC_COMPONENT {
                    comp[id] = true;
                }
            }
            i += len;
        }
        for v in 0..self.bound {
            if self.op[v] != OP_VARIABLE || self.a2[v] != sc || loc[v] >= 32 {
                continue;
            }
            let pt = self.a1[v] as usize;
            let s = if pt < self.bound && self.op[pt] == OP_TYPE_POINTER {
                self.sig(self.a2[pt])
            } else {
                0
            };
            sig[loc[v] as usize] = if comp[v] || s == 0 { 0xff } else { s as u8 };
        }
        Ok(sig)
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

/// Adds passthrough outputs to geometry shader `gw` for pixel inputs in `fw` that `gw` does not
/// emit, copying from vertex shader `vw` where available or writing null otherwise.
/// Returns `Ok(None)` when nothing needs to be added, `Ok(Some((words, copied, nulled)))` when
/// rewritten (with location bitmasks `copied` and `nulled`), or `Err(reason)` on failure.
pub fn gs_link(gw: &[u32], vw: &[u32], fw: &[u32]) -> Result<Option<(Vec<u32>, u32, u32)>, String> {
    let g = SpvMod::open(gw).ok_or("not SPIR-V (geometry)")?;
    let v = SpvMod::open(vw).ok_or("not SPIR-V (vertex)")?;
    let f = SpvMod::open(fw).ok_or("not SPIR-V (pixel)")?;

    let fin = f.io(SC_INPUT)?;
    let vout = v.io(SC_OUTPUT)?;
    let gout = g.io(SC_OUTPUT)?;

    let mut need = 0u32;
    for l in 0..32 {
        if fin[l] != 0 && fin[l] != 0xff && gout[l] == 0 {
            need |= 1u32 << l;
        }
    }
    if need == 0 {
        return Ok(None);
    }

    let mut isconst = crate::words::table::<u8>(g.bound).ok_or("out of memory")?;
    let mut gloc = crate::words::table::<u32>(g.bound).ok_or("out of memory")?;
    gloc.fill(u32::MAX);
    let mut gcomp = crate::words::table::<bool>(g.bound).ok_or("out of memory")?;

    let (mut first_fn, mut ep_at, mut first_annot) = (0usize, 0usize, 0usize);
    let mut i = 5;
    while i < gw.len() {
        let (op, len) = (gw[i] & 0xffff, (gw[i] >> 16) as usize);
        if op == OP_FUNCTION {
            first_fn = i;
            break;
        }
        if op == OP_ENTRY_POINT {
            ep_at = i;
        }
        if is_annot(op) && first_annot == 0 {
            first_annot = i;
        }
        if op == OP_MEMBER_DECORATE
            && len >= 5
            && gw[i + 2] == 0
            && gw[i + 3] == DEC_BUILTIN
            && gw[i + 4] == BI_POSITION
            && (gw[i + 1] as usize) < g.bound
        {
            isconst[gw[i + 1] as usize] = 2;
        }
        if op == OP_DECORATE && len >= 4 && (gw[i + 1] as usize) < g.bound {
            let id = gw[i + 1] as usize;
            if gw[i + 2] == DEC_LOCATION {
                gloc[id] = gw[i + 3];
            } else if gw[i + 2] == DEC_COMPONENT {
                gcomp[id] = true;
            }
        }
        i += len;
    }
    if first_fn == 0 || ep_at == 0 || first_annot == 0 {
        return Err("no function, entry point or decoration".into());
    }

    let (mut glin, mut nvert) = (0u32, 0u32);
    for id in 0..g.bound {
        if g.op[id] != OP_VARIABLE || g.a2[id] != SC_INPUT {
            continue;
        }
        let pt = g.a1[id] as usize;
        let at = if pt < g.bound { g.a2[pt] as usize } else { 0 };
        if at < g.bound && g.op[at] == OP_TYPE_ARRAY {
            let elem = g.a1[at] as usize;
            let cnt = g.a2[at] as usize;
            if elem < g.bound && isconst[elem] == 2 && cnt < g.bound && g.op[cnt] == OP_CONSTANT {
                glin = id as u32;
                nvert = g.a2[cnt];
            }
        }
    }
    if glin == 0 || nvert == 0 || nvert > 6 {
        return Err("no gl_in array".into());
    }

    // Existing GS input arrays by Location (reuse instead of declaring duplicates).
    let mut gin = [0u32; 32];
    let mut gin_sig = [0u8; 32];
    for id in 0..g.bound {
        if g.op[id] != OP_VARIABLE || g.a2[id] != SC_INPUT || gloc[id] >= 32 || gcomp[id] {
            continue;
        }
        let pt = g.a1[id] as usize;
        let at = if pt < g.bound && g.op[pt] == OP_TYPE_POINTER {
            g.a2[pt] as usize
        } else {
            0
        };
        if at < g.bound && g.op[at] == OP_TYPE_ARRAY {
            let cnt = g.a2[at] as usize;
            if cnt < g.bound && g.op[cnt] == OP_CONSTANT && g.a2[cnt] == nvert {
                let s = g.sig(g.a1[at]);
                if s != 0 {
                    gin[gloc[id] as usize] = id as u32;
                    gin_sig[gloc[id] as usize] = s as u8;
                }
            }
        }
    }

    for (id, slot) in isconst.iter_mut().enumerate().take(g.bound) {
        let ty = g.a1[id] as usize;
        *slot = u8::from(g.op[id] == OP_CONSTANT && ty < g.bound && g.op[ty] == OP_TYPE_INT);
    }

    let mut nb = gw[3];
    let mut fresh = || -> Result<u32, String> {
        let id = nb;
        nb = nb.checked_add(1).ok_or("out of memory")?;
        Ok(id)
    };

    let mut decl = Vec::<u32>::new();
    let mut annot = Vec::<u32>::new();
    let mut sc_t = [0u32; 4];
    let mut vec_t = [[0u32; 5]; 4];
    let mut mkp = Vec::<(u32, u32, u32)>::new();
    let mut outv = [0u32; 32];
    let mut inv = [0u32; 32];
    let mut pin = [0u32; 32];
    let mut nul = [0u32; 32];
    let mut ty = [0u32; 32];
    let mut inv_new = [false; 32];
    let (mut copied, mut nulled) = (0u32, 0u32);

    for l in 0..32 {
        if (need >> l) & 1 == 0 {
            continue;
        }
        let s = fin[l];
        let k = (s >> 4) as usize;
        let n = (s & 15) as usize;
        if sc_t[k] == 0 {
            sc_t[k] = if k == 1 {
                g.find(|t| g.op[t] == OP_TYPE_FLOAT && g.a1[t] == 32)
            } else {
                let signed = u32::from(k == 2);
                g.find(|t| g.op[t] == OP_TYPE_INT && g.a1[t] == 32 && g.a2[t] == signed)
            };
            if sc_t[k] == 0 {
                sc_t[k] = fresh()?;
                if k == 1 {
                    decl.extend_from_slice(&[(3 << 16) | OP_TYPE_FLOAT, sc_t[k], 32]);
                } else {
                    decl.extend_from_slice(&[
                        (4 << 16) | OP_TYPE_INT,
                        sc_t[k],
                        32,
                        u32::from(k == 2),
                    ]);
                }
            }
        }
        let mut t = sc_t[k];
        if n > 1 {
            if vec_t[k][n] == 0 {
                vec_t[k][n] = g.find(|x| {
                    g.op[x] == OP_TYPE_VECTOR && g.a1[x] == sc_t[k] && g.a2[x] == n as u32
                });
                if vec_t[k][n] == 0 {
                    vec_t[k][n] = fresh()?;
                    decl.extend_from_slice(&[
                        (4 << 16) | OP_TYPE_VECTOR,
                        vec_t[k][n],
                        sc_t[k],
                        n as u32,
                    ]);
                }
            }
            t = vec_t[k][n];
        }
        ty[l] = t;

        for pass in 0..2 {
            let sc = if pass != 0 { SC_INPUT } else { SC_OUTPUT };
            if pass != 0 && vout[l] != s {
                break;
            }
            let mut p = g.find(|x| g.op[x] == OP_TYPE_POINTER && g.a1[x] == sc && g.a2[x] == t);
            if p == 0 {
                for &(ms, mt, mid) in &mkp {
                    if ms == sc && mt == t {
                        p = mid;
                        break;
                    }
                }
            }
            if p == 0 {
                if mkp.len() == 64 {
                    return Err("too many types".into());
                }
                p = fresh()?;
                mkp.push((sc, t, p));
                decl.extend_from_slice(&[(4 << 16) | OP_TYPE_POINTER, p, sc, t]);
            }
            if pass == 0 {
                outv[l] = fresh()?;
                decl.extend_from_slice(&[(4 << 16) | OP_VARIABLE, p, outv[l], SC_OUTPUT]);
            } else {
                pin[l] = p;
            }
        }
        annot.extend_from_slice(&[(4 << 16) | OP_DECORATE, outv[l], DEC_LOCATION, l as u32]);
        if pin[l] != 0 {
            if gin[l] != 0 && gin_sig[l] == s {
                inv[l] = gin[l];
            } else {
                let mut u = g.find(|x| g.op[x] == OP_TYPE_INT && g.a1[x] == 32 && g.a2[x] == 0);
                if u == 0 {
                    if sc_t[3] == 0 {
                        sc_t[3] = fresh()?;
                        decl.extend_from_slice(&[(4 << 16) | OP_TYPE_INT, sc_t[3], 32, 0]);
                    }
                    u = sc_t[3];
                }
                let len_c = fresh()?;
                let arr = fresh()?;
                let parr = fresh()?;
                inv[l] = fresh()?;
                inv_new[l] = true;
                decl.extend_from_slice(&[
                    (4 << 16) | OP_CONSTANT,
                    u,
                    len_c,
                    nvert,
                    (4 << 16) | OP_TYPE_ARRAY,
                    arr,
                    t,
                    len_c,
                    (4 << 16) | OP_TYPE_POINTER,
                    parr,
                    SC_INPUT,
                    arr,
                    (4 << 16) | OP_VARIABLE,
                    parr,
                    inv[l],
                    SC_INPUT,
                ]);
                annot.extend_from_slice(&[(4 << 16) | OP_DECORATE, inv[l], DEC_LOCATION, l as u32]);
            }
            copied |= 1u32 << l;
        } else {
            nul[l] = fresh()?;
            decl.extend_from_slice(&[(3 << 16) | OP_CONSTANT_NULL, t, nul[l]]);
            nulled |= 1u32 << l;
        }
    }

    // Vertex 0 constant used when no gl_in read names the vertex.
    let mut u = sc_t[3];
    if u == 0 {
        u = g.find(|x| g.op[x] == OP_TYPE_INT && g.a1[x] == 32 && g.a2[x] == 0);
    }
    if u == 0 {
        u = fresh()?;
        decl.extend_from_slice(&[(4 << 16) | OP_TYPE_INT, u, 32, 0]);
    }
    let zero = fresh()?;
    decl.extend_from_slice(&[(4 << 16) | OP_CONSTANT, u, zero, 0]);

    let mut o = Vec::new();
    o.try_reserve_exact(gw.len() + decl.len() + annot.len() + 64)
        .map_err(|_| "out of memory")?;
    o.extend_from_slice(&gw[..5]);

    let mut vtx = zero;
    let mut i = 5;
    while i < gw.len() {
        let (op, len) = (gw[i] & 0xffff, (gw[i] >> 16) as usize);
        let ins = &gw[i..i + len];
        if i == first_annot {
            o.extend_from_slice(&annot);
        }
        if i == first_fn {
            o.extend_from_slice(&decl);
        }
        if i == ep_at {
            let at = o.len();
            o.extend_from_slice(ins);
            for l in 0..32 {
                if outv[l] != 0 {
                    o.push(outv[l]);
                }
                if inv_new[l] {
                    o.push(inv[l]);
                }
            }
            o[at] = (((o.len() - at) as u32) << 16) | OP_ENTRY_POINT;
            i += len;
            continue;
        }
        if op == OP_FUNCTION {
            vtx = zero;
        }
        if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
            && len >= 5
            && ins[3] == glin
            && (ins[4] as usize) < g.bound
            && isconst[ins[4] as usize] != 0
        {
            vtx = ins[4];
        }
        if op == OP_EMIT_VERTEX || op == OP_EMIT_STREAM_VERTEX {
            for l in 0..32 {
                if outv[l] == 0 {
                    continue;
                }
                let val = if inv[l] != 0 {
                    let p = fresh()?;
                    let loaded = fresh()?;
                    o.extend_from_slice(&[
                        (5 << 16) | OP_ACCESS_CHAIN,
                        pin[l],
                        p,
                        inv[l],
                        vtx,
                        (4 << 16) | OP_LOAD,
                        ty[l],
                        loaded,
                        p,
                    ]);
                    loaded
                } else {
                    nul[l]
                };
                o.extend_from_slice(&[(3 << 16) | OP_STORE, outv[l], val]);
            }
        }
        o.extend_from_slice(ins);
        i += len;
    }

    o[3] = nb;
    Ok(Some((o, copied, nulled)))
}

/// C ABI of [`gs_link`]. Returns a malloc'd module owned by the caller (release with `free`),
/// or null when nothing needed linking (`err` empty) or on error (`err` filled).
///
/// # Safety
/// Input pointers must be null or contain the stated number of readable words. Non-null outputs
/// (`copied`, `nulled`, `out_nw`, `err`) must be writable for their stated sizes.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_pso_gs_link_alloc(
    gw: *const u32,
    gn: usize,
    vw: *const u32,
    vn: usize,
    fw: *const u32,
    fn_: usize,
    copied: *mut u32,
    nulled: *mut u32,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    // SAFETY: all pointers are null or valid/writable per contract.
    unsafe {
        if !copied.is_null() {
            *copied = 0;
        }
        if !nulled.is_null() {
            *nulled = 0;
        }
        if !out_nw.is_null() {
            *out_nw = 0;
        }
        put_text(err, errn, "");
        match std::panic::catch_unwind(|| {
            gs_link(c_words(gw, gn), c_words(vw, vn), c_words(fw, fn_))
        }) {
            Ok(Ok(None)) => core::ptr::null_mut(),
            Ok(Ok(Some((o, cp, nl)))) => {
                let p = to_c(&o, out_nw);
                if p.is_null() {
                    put_text(err, errn, "out of memory");
                    return core::ptr::null_mut();
                }
                if !copied.is_null() {
                    *copied = cp;
                }
                if !nulled.is_null() {
                    *nulled = nl;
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
