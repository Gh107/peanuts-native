// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Float fragment color outputs retyped to integer attachments
//! (`vka_spv_fout_retype` in `engine/gfx/vk_android/vka_spvpatch.c`).
//!
//! When a fragment shader declares float scalar or vector outputs at locations
//! bound to UINT or SINT color attachments, Vulkan leaves the result undefined.
//! The Output variables in `umask` (uint) and `smask` (int) are retyped to
//! integer types with the same component count; each store bit-casts its value
//! to integer and each load bit-casts back to float so the bit pattern reaches
//! the attachment unchanged.

use core::ffi::c_char;

use crate::replay::{c_words, put_text, to_c};

const SPV_MAGIC: u32 = 0x0723_0203;

const OP_NAME: u32 = 5;
const OP_MEMBER_NAME: u32 = 6;
const OP_EXT_INST: u32 = 12;
const OP_ENTRY_POINT: u32 = 15;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_FLOAT: u32 = 22;
const OP_TYPE_VECTOR: u32 = 23;
const OP_TYPE_POINTER: u32 = 32;
const OP_FUNCTION: u32 = 54;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_STORE: u32 = 62;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
const OP_DECORATE: u32 = 71;
const OP_MEMBER_DECORATE: u32 = 72;
const OP_BITCAST: u32 = 124;
const OP_DECORATE_ID: u32 = 332;
const OP_DECORATE_STRING: u32 = 5632;
const OP_MEMBER_DECORATE_STRING: u32 = 5633;

const DEC_LOCATION: u32 = 30;
const SC_OUTPUT: u32 = 3;

/// `printf("%#x")`: `0x` before a nonzero value, a bare `0`.
fn alt_hex(v: u32) -> String {
    if v == 0 {
        "0".into()
    } else {
        format!("{v:#x}")
    }
}

/// Retypes float Output variables at locations in `umask` (uint) and `smask` (int) to matching
/// integer types with `OpBitcast` around stores and loads. Returns `Ok(Some(words))` when
/// rewritten or `Err(reason)` when refused.
pub fn fout_retype(w: &[u32], umask: u32, smask: u32) -> Result<Option<Vec<u32>>, String> {
    let nw = w.len();
    if nw < 5 || w[0] != SPV_MAGIC {
        return Err("not SPIR-V".into());
    }
    if (umask | smask) == 0 || (umask & smask) != 0 {
        return Err("no output, or an output both uint and int".into());
    }
    let bound = w[3] as usize;
    // cls[id]: 1 uint / 2 int, bit 4 marks the whole variable (else a component chain).
    let mut cls = crate::words::table::<u32>(bound).ok_or("out of memory")?;
    let mut loc = crate::words::table::<u32>(bound).ok_or("out of memory")?;
    loc.fill(u32::MAX);
    // ty[id]: component count (1..4) of a float scalar or vector type, 0 otherwise.
    let mut ty = crate::words::table::<u32>(bound).ok_or("out of memory")?;
    // ptee[id]: pointee type of an Output pointer type.
    let mut ptee = crate::words::table::<u32>(bound).ok_or("out of memory")?;

    let mut t_f32 = 0u32;
    let mut t_int = [0u32; 2];
    let mut t_ivec = [[0u32; 5]; 2];
    let mut p_out_int = [[0u32; 5]; 2];
    let mut first_fn = nw;

    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if len == 0 || len > nw - i {
            return Err(format!("bad instruction at word {i}"));
        }
        if op == OP_DECORATE && len >= 4 && w[i + 2] == DEC_LOCATION && (w[i + 1] as usize) < bound
        {
            loc[w[i + 1] as usize] = w[i + 3];
        } else if op == OP_TYPE_FLOAT && len >= 3 && w[i + 2] == 32 && (w[i + 1] as usize) < bound {
            t_f32 = w[i + 1];
            ty[t_f32 as usize] = 1;
        } else if op == OP_TYPE_INT && len >= 4 && w[i + 2] == 32 {
            t_int[usize::from(w[i + 3] != 0)] = w[i + 1];
        } else if op == OP_TYPE_VECTOR
            && len >= 4
            && (2..=4).contains(&w[i + 3])
            && (w[i + 1] as usize) < bound
        {
            if w[i + 2] == t_f32 && t_f32 != 0 {
                ty[w[i + 1] as usize] = w[i + 3];
            }
            for c in 0..2 {
                if w[i + 2] == t_int[c] && t_int[c] != 0 {
                    t_ivec[c][w[i + 3] as usize] = w[i + 1];
                }
            }
        } else if op == OP_TYPE_POINTER
            && len >= 4
            && w[i + 2] == SC_OUTPUT
            && (w[i + 1] as usize) < bound
        {
            ptee[w[i + 1] as usize] = w[i + 3];
            for c in 0..2 {
                if w[i + 3] == t_int[c] && t_int[c] != 0 {
                    p_out_int[c][1] = w[i + 1];
                }
                for n in 2..=4 {
                    if w[i + 3] == t_ivec[c][n] && t_ivec[c][n] != 0 {
                        p_out_int[c][n] = w[i + 1];
                    }
                }
            }
        } else if op == OP_FUNCTION && first_fn == nw {
            first_fn = i;
        }
        i += len;
    }
    for c in 0..2 {
        t_ivec[c][1] = t_int[c];
    }

    let mut moved = Vec::<u32>::new();
    let mut mcomp = Vec::<usize>::new();
    let mut found = 0u32;
    let mut need = [0u32; 2];

    let mut i = 5;
    while i < first_fn {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if op == OP_VARIABLE
            && len >= 4
            && w[i + 3] == SC_OUTPUT
            && (w[i + 1] as usize) < bound
            && (w[i + 2] as usize) < bound
        {
            let id = w[i + 2];
            let l = loc[id as usize];
            let pt = ptee[w[i + 1] as usize] as usize;
            let n = if pt < bound { ty[pt] as usize } else { 0 };
            if l < 32 && ((umask | smask) >> l) & 1 != 0 {
                if n == 0 {
                    return Err(format!("output {l} is not a float or float vector"));
                }
                if len > 4 {
                    return Err(format!("output {l} has an initializer"));
                }
                if moved.len() == 32 {
                    return Err("too many outputs".into());
                }
                let c = usize::from((umask >> l) & 1 == 0);
                cls[id as usize] = (c as u32 + 1) | 16;
                moved.push(id);
                mcomp.push(n);
                found |= 1u32 << l;
                // Include scalar (bit 1) for component access chains.
                need[c] |= (1u32 << n) | 2;
            }
        }
        i += len;
    }
    if found != (umask | smask) {
        return Err(format!(
            "outputs {} are not float Output variables",
            alt_hex((umask | smask) & !found)
        ));
    }

    let mut nb = w[3];
    let mut fresh = || -> Result<u32, String> {
        let id = nb;
        nb = nb.checked_add(1).ok_or("out of memory")?;
        Ok(id)
    };
    let mut mk_t = [[0u32; 5]; 2];
    let mut mk_p = [[0u32; 5]; 2];
    for c in 0..2 {
        for n in 1..=4 {
            if (need[c] >> n) & 1 != 0 {
                if t_ivec[c][n] == 0 {
                    let id = fresh()?;
                    t_ivec[c][n] = id;
                    mk_t[c][n] = id;
                }
                if p_out_int[c][n] == 0 {
                    let id = fresh()?;
                    p_out_int[c][n] = id;
                    mk_p[c][n] = id;
                }
            }
        }
    }
    if (need[0] != 0 && t_ivec[0][1] == 0) || (need[1] != 0 && t_ivec[1][1] == 0) {
        return Err("no scalar type".into());
    }

    let mut o = Vec::new();
    o.try_reserve_exact(nw + 64).map_err(|_| "out of memory")?;
    o.extend_from_slice(&w[..5]);

    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        let ins = &w[i..i + len];

        if i == first_fn {
            for c in 0..2 {
                if mk_t[c][1] != 0 {
                    o.extend_from_slice(&[(4 << 16) | OP_TYPE_INT, mk_t[c][1], 32, c as u32]);
                }
                for (n, &tid) in mk_t[c].iter().enumerate().skip(2) {
                    if tid != 0 {
                        o.extend_from_slice(&[
                            (4 << 16) | OP_TYPE_VECTOR,
                            tid,
                            t_ivec[c][1],
                            n as u32,
                        ]);
                    }
                }
                for n in 1..=4 {
                    if mk_p[c][n] != 0 {
                        o.extend_from_slice(&[
                            (4 << 16) | OP_TYPE_POINTER,
                            mk_p[c][n],
                            SC_OUTPUT,
                            t_ivec[c][n],
                        ]);
                    }
                }
            }
            for (&m, &mc) in moved.iter().zip(mcomp.iter()) {
                let c = (cls[m as usize] & 3) as usize - 1;
                o.extend_from_slice(&[(4 << 16) | OP_VARIABLE, p_out_int[c][mc], m, SC_OUTPUT]);
            }
        }

        if op == OP_VARIABLE
            && len >= 4
            && (ins[2] as usize) < bound
            && cls[ins[2] as usize] != 0
            && i < first_fn
        {
            i += len;
            continue;
        }
        if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
            && len >= 4
            && (ins[3] as usize) < bound
            && cls[ins[3] as usize] != 0
        {
            let base = cls[ins[3] as usize];
            let c = (base & 3) as usize - 1;
            let r = ins[2] as usize;
            if r >= bound {
                return Err("bad id".into());
            }
            if len != 5 || (base & 16) == 0 {
                return Err(format!(
                    "an access chain of {} indexes into a retyped output",
                    len - 4
                ));
            }
            cls[r] = c as u32 + 1;
            let at = o.len();
            o.extend_from_slice(ins);
            o[at + 1] = p_out_int[c][1];
            i += len;
            continue;
        }
        if op == OP_STORE && len >= 3 && (ins[1] as usize) < bound && cls[ins[1] as usize] != 0 {
            let p = ins[1];
            let pv = cls[p as usize];
            let c = (pv & 3) as usize - 1;
            let mut n = 1usize;
            if pv & 16 != 0 {
                if let Some(pos) = moved.iter().position(|&id| id == p) {
                    n = mcomp[pos];
                }
            }
            let tmp = fresh()?;
            o.extend_from_slice(&[(4 << 16) | OP_BITCAST, t_ivec[c][n], tmp, ins[2]]);
            let at = o.len();
            o.extend_from_slice(ins);
            o[at + 2] = tmp;
            i += len;
            continue;
        }
        if op == OP_LOAD && len >= 4 && (ins[3] as usize) < bound && cls[ins[3] as usize] != 0 {
            let p = ins[3];
            let pv = cls[p as usize];
            let c = (pv & 3) as usize - 1;
            let mut n = 1usize;
            if pv & 16 != 0 {
                if let Some(pos) = moved.iter().position(|&id| id == p) {
                    n = mcomp[pos];
                }
            }
            let (ft, r, tmp) = (ins[1], ins[2], fresh()?);
            let at = o.len();
            o.extend_from_slice(ins);
            o[at + 1] = t_ivec[c][n];
            o[at + 2] = tmp;
            o.extend_from_slice(&[(4 << 16) | OP_BITCAST, ft, r, tmp]);
            i += len;
            continue;
        }
        if !matches!(
            op,
            OP_NAME
                | OP_MEMBER_NAME
                | OP_ENTRY_POINT
                | OP_DECORATE
                | OP_MEMBER_DECORATE
                | OP_DECORATE_ID
                | OP_DECORATE_STRING
                | OP_MEMBER_DECORATE_STRING
        ) && i >= first_fn
        {
            for (k, &operand) in ins.iter().enumerate().skip(1) {
                if !(op == OP_EXT_INST && k == 4)
                    && (operand as usize) < bound
                    && cls[operand as usize] != 0
                {
                    return Err(format!("opcode {op} uses a retyped output (id {operand})"));
                }
            }
        }

        o.extend_from_slice(ins);
        i += len;
    }

    o[3] = nb;
    Ok(Some(o))
}

/// C ABI of [`fout_retype`]. Returns a malloc'd module owned by the caller (release with `free`),
/// or null with the reason written to `err`.
///
/// # Safety
/// `w` must be null or contain `nw` readable words. Non-null outputs (`out_nw`, `err`) must be
/// writable for their stated sizes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_fout_retype_alloc(
    w: *const u32,
    nw: usize,
    umask: u32,
    smask: u32,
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
        match std::panic::catch_unwind(|| fout_retype(c_words(w, nw), umask, smask)) {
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
