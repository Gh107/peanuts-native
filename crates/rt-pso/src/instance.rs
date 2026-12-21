// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Instanced uniform-block offset variant of a vertex or fragment shader (`vka_spv_instance` in
//! `engine/gfx/vk_android/vka_spvpatch.c`).

use core::ffi::c_char;

use crate::replay::{c_words, put_text, to_c};

const OP_ENTRY_POINT: u32 = 15;
const OP_TYPE_VOID: u32 = 19;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_POINTER: u32 = 32;
const OP_TYPE_FORWARD_POINTER: u32 = 39;
const OP_CONSTANT: u32 = 43;
const OP_SPEC_CONSTANT: u32 = 50;
const OP_FUNCTION: u32 = 54;
const OP_FUNCTION_END: u32 = 56;
const OP_FUNCTION_CALL: u32 = 57;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_STORE: u32 = 62;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
const OP_PTR_ACCESS_CHAIN: u32 = 67;
const OP_IN_BOUNDS_PTR_ACCESS_CHAIN: u32 = 70;
const OP_DECORATE: u32 = 71;
const OP_COPY_OBJECT: u32 = 83;
const OP_BITCAST: u32 = 124;
const OP_IADD: u32 = 128;
const OP_LABEL: u32 = 248;

const DEC_BUILT_IN: u32 = 11;
const DEC_FLAT: u32 = 14;
const DEC_LOCATION: u32 = 30;
const DEC_BINDING: u32 = 33;
const BI_INSTANCE_INDEX: u32 = 43;

const SC_INPUT: u32 = 1;
const SC_OUTPUT: u32 = 3;

/// Function-body instructions without a result type word (the rest carry `[type, result]` in words 1..=2).
pub(crate) fn no_result(op: u32) -> bool {
    matches!(
        op,
        8 | 56
            | 62
            | 63
            | 64
            | 99
            | 218
            | 219
            | 224
            | 225
            | 228
            | 246
            | 247
            | 248
            | 249
            | 250
            | 251
            | 252
            | 253
            | 254
            | 255
            | 317
            | 4416
            | 5380
    )
}

fn alloc_id(nid: &mut u32) -> Result<u32, String> {
    let id = *nid;
    *nid = nid.checked_add(1).ok_or("id bound overflow")?;
    Ok(id)
}

/// Shift reads of the uniform block at `binding` by a per-instance `uint` offset at `loc`.
/// Vertex shaders forward the offset as a `flat uint` output at `loc`; fragment shaders read
/// it as a `flat uint` input at `loc`.
pub fn instance(w: &[u32], binding: u32, loc: u32) -> Result<Option<Vec<u32>>, String> {
    let nw = w.len();
    if nw < 5 || w[0] != 0x0723_0203 {
        return Err("not SPIR-V".into());
    }
    let bound = w[3];
    let mut type_of = crate::words::table::<u32>(bound as usize).ok_or("out of memory")?;

    // Pass 1: stage, entry point, target block, integer types, insertion points, and value types.
    let mut model = -1i64;
    let (mut entry, mut var, mut t_u, mut t_s) = (0u32, 0u32, 0u32, 0u32);
    let (mut first_type, mut first_dec, mut first_fn, mut last_gvar) = (0usize, 0usize, 0usize, 0usize);

    let mut i = 5;
    while i < nw {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > nw - i {
            return Err(format!("bad instruction at word {i}"));
        }
        let ins = &w[i..i + len];
        if op == OP_ENTRY_POINT && model < 0 && len >= 3 {
            model = i64::from(ins[1]);
            entry = ins[2];
        } else if op == OP_DECORATE && len >= 4 {
            if ins[2] == DEC_BINDING && ins[3] == binding {
                var = ins[1];
            } else if ins[2] == DEC_LOCATION && ins[3] == loc {
                return Err(format!("location {loc} is taken"));
            } else if ins[2] == DEC_BUILT_IN && ins[3] == BI_INSTANCE_INDEX {
                return Err("the shader reads its instance index".into());
            }
        } else if op == OP_TYPE_INT && len >= 4 && ins[2] == 32 {
            if ins[3] != 0 && t_s == 0 {
                t_s = ins[1];
            } else if ins[3] == 0 && t_u == 0 {
                t_u = ins[1];
            }
        }
        if op == OP_DECORATE && first_dec == 0 {
            first_dec = i;
        }
        if (OP_TYPE_VOID..OP_TYPE_FORWARD_POINTER).contains(&op) && first_type == 0 {
            first_type = i;
        }
        if op == OP_FUNCTION && first_fn == 0 {
            first_fn = i;
        }
        if op == OP_VARIABLE && first_fn == 0 {
            last_gvar = i;
        }
        if (op == OP_CONSTANT || op == OP_SPEC_CONSTANT) && len >= 3 && ins[2] < bound {
            type_of[ins[2] as usize] = ins[1];
        } else if first_fn != 0
            && op != OP_FUNCTION
            && !no_result(op)
            && len >= 3
            && ins[2] < bound
        {
            type_of[ins[2] as usize] = ins[1];
        }
        i += len;
    }

    if model != 0 && model != 4 {
        return Err(format!(
            "only vertex and pixel shaders (execution model {model})"
        ));
    }
    if var == 0 {
        return Err(format!("no variable at binding {binding}"));
    }
    if first_type == 0 || first_dec == 0 || first_fn == 0 || last_gvar == 0 {
        return Err("no types, decorations, functions or global variables".into());
    }

    let mut nid = bound;
    let u_new = if t_u == 0 {
        let id = alloc_id(&mut nid)?;
        t_u = id;
        id
    } else {
        0
    };
    let p_in = alloc_id(&mut nid)?;
    let v_in = alloc_id(&mut nid)?;
    let (p_out, v_out) = if model == 0 {
        (alloc_id(&mut nid)?, alloc_id(&mut nid)?)
    } else {
        (0, 0)
    };

    // Pass 2: emit modified module.
    let mut o = Vec::new();
    o.try_reserve_exact(nw.saturating_add(64))
        .map_err(|_| "out of memory")?;
    o.extend_from_slice(&w[..5]);

    let mut in_fn = false;
    let mut need_load = 0u8;
    let (mut fn_id, mut ld, mut ldi, mut moved) = (0u32, 0u32, 0u32, 0u32);

    let mut i = 5;
    while i < nw {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        let ins = &w[i..i + len];

        if i == first_dec {
            if model == 0 {
                o.extend_from_slice(&[
                    (4 << 16) | OP_DECORATE,
                    v_in,
                    DEC_LOCATION,
                    loc,
                    (4 << 16) | OP_DECORATE,
                    v_out,
                    DEC_LOCATION,
                    loc,
                    (3 << 16) | OP_DECORATE,
                    v_out,
                    DEC_FLAT,
                ]);
            } else {
                o.extend_from_slice(&[
                    (4 << 16) | OP_DECORATE,
                    v_in,
                    DEC_LOCATION,
                    loc,
                    (3 << 16) | OP_DECORATE,
                    v_in,
                    DEC_FLAT,
                ]);
            }
        }
        if op == OP_FUNCTION {
            if len < 3 {
                return Err(format!("bad instruction at word {i}"));
            }
            in_fn = true;
            fn_id = ins[2];
            need_load = 0;
            o.extend_from_slice(ins);
            i += len;
            continue;
        }
        if op == OP_LABEL && in_fn && need_load == 0 && ld == 0 {
            need_load = 1;
            o.extend_from_slice(ins);
            i += len;
            continue;
        }
        if in_fn && need_load == 1 && op != OP_VARIABLE {
            ld = alloc_id(&mut nid)?;
            ldi = if t_s != 0 { alloc_id(&mut nid)? } else { 0 };
            o.extend_from_slice(&[(4 << 16) | OP_LOAD, t_u, ld, v_in]);
            if ldi != 0 {
                o.extend_from_slice(&[(4 << 16) | OP_BITCAST, t_s, ldi, ld]);
            }
            if v_out != 0 && fn_id == entry {
                o.extend_from_slice(&[(3 << 16) | OP_STORE, v_out, ld]);
            }
            need_load = 2;
        }
        if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN) && len >= 4 && ins[3] == var {
            if len < 6 {
                return Err("a chain into the block with one index".into());
            }
            let idx = ins[5];
            let it = if idx < bound {
                type_of[idx as usize]
            } else {
                0
            };
            if it != t_u && !(it == t_s && t_s != 0) {
                return Err("an index of a type other than a 32-bit int".into());
            }
            if ld == 0 {
                return Err("block access before function entry load".into());
            }
            let add = alloc_id(&mut nid)?;
            o.extend_from_slice(&[
                (5 << 16) | OP_IADD,
                it,
                add,
                idx,
                if it == t_u { ld } else { ldi },
            ]);
            let at = o.len();
            o.extend_from_slice(ins);
            o[at + 5] = add;
            moved += 1;
            i += len;
            continue;
        }
        if (op == OP_LOAD && len >= 4 && ins[3] == var)
            || (op == OP_STORE && len >= 3 && ins[1] == var)
            || (op == OP_COPY_OBJECT && len >= 4 && ins[3] == var)
            || ((op == OP_PTR_ACCESS_CHAIN || op == OP_IN_BOUNDS_PTR_ACCESS_CHAIN)
                && len >= 4
                && ins[3] == var)
        {
            return Err("the block used other than through chains".into());
        }
        if op == OP_FUNCTION_CALL && ins.iter().skip(4).any(|&id| id == var) {
            return Err("the block handed to a function".into());
        }
        if op == OP_FUNCTION_END {
            in_fn = false;
            ld = 0;
            ldi = 0;
        }
        if op == OP_ENTRY_POINT {
            let extra = 1 + usize::from(v_out != 0);
            let new_len = len + extra;
            if new_len > 0xffff {
                return Err("entry point interface overflow".into());
            }
            o.push(((new_len as u32) << 16) | OP_ENTRY_POINT);
            o.extend_from_slice(&ins[1..]);
            o.push(v_in);
            if v_out != 0 {
                o.push(v_out);
            }
            i += len;
            continue;
        }

        o.extend_from_slice(ins);
        if i == first_type {
            if u_new != 0 {
                o.extend_from_slice(&[(4 << 16) | OP_TYPE_INT, u_new, 32, 0]);
            }
            o.extend_from_slice(&[(4 << 16) | OP_TYPE_POINTER, p_in, SC_INPUT, t_u]);
            if p_out != 0 {
                o.extend_from_slice(&[(4 << 16) | OP_TYPE_POINTER, p_out, SC_OUTPUT, t_u]);
            }
        }
        if i == last_gvar {
            o.extend_from_slice(&[(4 << 16) | OP_VARIABLE, p_in, v_in, SC_INPUT]);
            if v_out != 0 {
                o.extend_from_slice(&[(4 << 16) | OP_VARIABLE, p_out, v_out, SC_OUTPUT]);
            }
        }
        i += len;
    }

    if moved == 0 {
        return Err("no reads of the block".into());
    }
    o[3] = nid;
    Ok(Some(o))
}

/// C ABI of [`instance`]. Returns a `malloc`'d module (release with `free`), or null.
///
/// # Safety
/// `w` must be null or point to `nw` readable words. Non-null outputs must be writable for their
/// stated sizes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_instance_alloc(
    w: *const u32,
    nw: usize,
    binding: u32,
    loc: u32,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    // SAFETY: per contract.
    unsafe {
        put_text(err, errn, "");
        let words = c_words(w, nw);
        match std::panic::catch_unwind(|| instance(words, binding, loc)) {
            Ok(Ok(Some(o))) => {
                let p = to_c(&o, out_nw);
                if p.is_null() {
                    put_text(err, errn, "out of memory");
                }
                p
            }
            Ok(Ok(None)) => core::ptr::null_mut(),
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
