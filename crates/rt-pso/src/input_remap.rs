// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Remap a fragment shader's user Input locations (`vka_spv_input_remap` in
//! `engine/gfx/vk_android/vka_spvpatch.c`).

use core::ffi::c_char;

use crate::replay::{c_words, put_text, to_c};

const OP_ENTRY_POINT: u32 = 15;
const OP_TYPE_FLOAT: u32 = 22;
const OP_TYPE_VECTOR: u32 = 23;
const OP_TYPE_POINTER: u32 = 32;
const OP_CONSTANT: u32 = 43;
const OP_CONSTANT_COMPOSITE: u32 = 44;
const OP_FUNCTION_CALL: u32 = 57;
const OP_VARIABLE: u32 = 59;
const OP_STORE: u32 = 62;
const OP_COPY_MEMORY: u32 = 63;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
const OP_PTR_ACCESS_CHAIN: u32 = 67;
const OP_DECORATE: u32 = 71;
const OP_COPY_OBJECT: u32 = 83;
const OP_SELECT: u32 = 169;
const OP_PHI: u32 = 245;
const OP_DECORATE_ID: u32 = 332;
const OP_DECORATE_STRING: u32 = 5632;

const DEC_BUILT_IN: u32 = 11;
const DEC_LOCATION: u32 = 30;
const SC_INPUT: u32 = 1;
const SC_PRIVATE: u32 = 6;

const KIND_BUILTIN: u8 = 2;
const KIND_CONST: u8 = 4;
const KIND_MOVED: u8 = 8;

fn alloc_id(nb: &mut u32) -> Result<u32, String> {
    let id = *nb;
    *nb = nb.checked_add(1).ok_or("id bound overflow")?;
    Ok(id)
}

fn find_or_add_priv(
    priv_of: &mut [(u32, u32); 8],
    npriv: &mut usize,
    pt: u32,
    nb: &mut u32,
) -> Result<(), String> {
    if priv_of[..*npriv].iter().any(|&(p, _)| p == pt) {
        return Ok(());
    }
    if *npriv == 8 {
        return Err("too many pointee types".into());
    }
    let id = alloc_id(nb)?;
    priv_of[*npriv] = (pt, id);
    *npriv += 1;
    Ok(())
}

fn lookup_priv(priv_of: &[(u32, u32); 8], npriv: usize, pt: u32) -> u32 {
    priv_of[..npriv]
        .iter()
        .find(|&&(p, _)| p == pt)
        .map_or(0, |&(_, pp)| pp)
}

/// Remap user Input variables at locations 0..16 according to 4-bit nibbles of `map`.
/// A nibble value of `0xf` converts the Input variable (must be a float vec4) into a Private
/// variable initialized to `(0.0, 0.0, 0.0, 1.0)`.
///
/// Returns `Ok(None)` when the map leaves every input unchanged, or
/// `Ok(Some((words, moved_mask, const_mask)))` on rewrite.
pub fn input_remap(w: &[u32], map: u64) -> Result<Option<(Vec<u32>, u32, u32)>, String> {
    let nw = w.len();
    if nw < 5 || w[0] != 0x0723_0203 {
        return Err("not SPIR-V".into());
    }
    let ver = w[1];
    let bound = w[3];
    let bound_len = bound as usize;
    let mut loc = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut ptr_sc = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut ptr_to = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut var_ty = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut kind = crate::words::table::<u8>(bound_len).ok_or("out of memory")?;
    loc.fill(u32::MAX);

    let (mut t_f32, mut t_v4f) = (0u32, 0u32);
    // Pass 1: types, Input variables, and their locations.
    let mut i = 5;
    while i < nw {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > nw - i {
            return Err(format!("bad instruction at word {i}"));
        }
        let ins = &w[i..i + len];
        if op == OP_DECORATE && len >= 4 && ins[1] < bound {
            if ins[2] == DEC_LOCATION {
                loc[ins[1] as usize] = ins[3];
            } else if ins[2] == DEC_BUILT_IN {
                kind[ins[1] as usize] |= KIND_BUILTIN;
            }
        } else if op == OP_TYPE_FLOAT && len >= 3 && ins[2] == 32 && t_f32 == 0 {
            t_f32 = ins[1];
        } else if op == OP_TYPE_VECTOR
            && len >= 4
            && ins[2] == t_f32
            && t_f32 != 0
            && ins[3] == 4
            && t_v4f == 0
        {
            t_v4f = ins[1];
        } else if op == OP_TYPE_POINTER && len >= 4 && ins[1] < bound {
            ptr_sc[ins[1] as usize] = ins[2];
            ptr_to[ins[1] as usize] = ins[3];
        } else if op == OP_VARIABLE
            && len >= 4
            && ins[1] < bound
            && ins[2] < bound
            && ins[3] == SC_INPUT
        {
            var_ty[ins[2] as usize] = ins[1];
        }
        i += len;
    }

    let mut taken = 0u16;
    let mut moved = 0u32;
    let mut consts = 0u32;
    for v in 0..bound_len {
        if var_ty[v] == 0 || (kind[v] & KIND_BUILTIN) != 0 {
            continue;
        }
        if loc[v] >= 16 {
            let reason = if loc[v] == u32::MAX {
                "none"
            } else {
                "past 15"
            };
            return Err(format!("input {v} at location {} ({reason})", loc[v]));
        }
        let to = ((map >> (4 * loc[v])) & 0xf) as u32;
        if to == 0xf {
            if ptr_to[var_ty[v] as usize] != t_v4f || t_v4f == 0 {
                return Err(format!("input at location {} is not a float vec4", loc[v]));
            }
            kind[v] |= KIND_CONST;
            consts |= 1u32 << loc[v];
        } else {
            if ((taken >> to) & 1) != 0 {
                return Err(format!("two inputs moved to location {to}"));
            }
            taken |= 1u16 << to;
            if to != loc[v] {
                kind[v] |= KIND_MOVED;
                moved |= 1u32 << loc[v];
                loc[v] = to;
            }
        }
    }

    if consts == 0 && moved == 0 {
        return Ok(None);
    }

    // Pass 2: propagate constant-input pointers through access chains and refuse invalid uses.
    let mut i = 5;
    while i < nw {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        let ins = &w[i..i + len];
        if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
            && len >= 4
            && ins[3] < bound
            && (kind[ins[3] as usize] & KIND_CONST) != 0
        {
            if ins[1] >= bound || ins[2] >= bound {
                return Err(format!("access chain at word {i}: an id past the bound"));
            }
            if ptr_sc[ins[1] as usize] != SC_INPUT {
                return Err(format!(
                    "access chain {} into a constant input with a pointer of another storage class",
                    ins[2]
                ));
            }
            kind[ins[2] as usize] |= KIND_CONST;
            i += len;
            continue;
        }
        let from = match op {
            OP_STORE | OP_COPY_MEMORY => 1,
            OP_FUNCTION_CALL => 4,
            OP_COPY_OBJECT | OP_PTR_ACCESS_CHAIN | OP_PHI | OP_SELECT => 3,
            _ => 0,
        };
        if from != 0 {
            for &id in ins.iter().skip(from) {
                if id < bound && (kind[id as usize] & KIND_CONST) != 0 {
                    return Err(format!("a constant input's pointer used by opcode {op}"));
                }
            }
        }
        i += len;
    }

    // Allocate Private pointer types for constant inputs and their access chains.
    let mut nb = bound;
    let mut priv_of = [(0u32, 0u32); 8];
    let mut npriv = 0usize;
    for v in 0..bound_len {
        if (kind[v] & KIND_CONST) == 0 || var_ty[v] == 0 || (kind[v] & KIND_BUILTIN) != 0 {
            continue;
        }
        let pt = ptr_to[var_ty[v] as usize];
        find_or_add_priv(&mut priv_of, &mut npriv, pt, &mut nb)?;
    }
    let mut i = 5;
    while i < nw {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        let ins = &w[i..i + len];
        if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
            && len >= 4
            && ins[1] < bound
            && ins[2] < bound
            && (kind[ins[2] as usize] & KIND_CONST) != 0
        {
            let pt = ptr_to[ins[1] as usize];
            find_or_add_priv(&mut priv_of, &mut npriv, pt, &mut nb)?;
        }
        i += len;
    }

    let (c0, c1, cc) = if consts != 0 {
        (alloc_id(&mut nb)?, alloc_id(&mut nb)?, alloc_id(&mut nb)?)
    } else {
        (0, 0, 0)
    };

    // Pass 3: emit rewritten module.
    let mut o = Vec::new();
    o.try_reserve_exact(nw.saturating_add(64))
        .map_err(|_| "out of memory")?;
    o.extend_from_slice(&w[..5]);
    o[3] = nb;

    let mut decl_done = false;
    let mut i = 5;
    while i < nw {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        let ins = &w[i..i + len];

        if op == OP_ENTRY_POINT && ver < 0x0001_0400 {
            let at = o.len();
            o.push(0);
            let mut k = 3usize;
            while k < len && !ins[k].to_le_bytes().contains(&0) {
                k += 1;
            }
            k = (k + 1).min(len);
            o.extend_from_slice(&ins[1..k]);
            for &id in &ins[k..len] {
                if !(id < bound && (kind[id as usize] & KIND_CONST) != 0 && var_ty[id as usize] != 0)
                {
                    o.push(id);
                }
            }
            let new_len = o.len() - at;
            o[at] = ((new_len as u32) << 16) | OP_ENTRY_POINT;
        } else if (op == OP_DECORATE || op == OP_DECORATE_ID || op == OP_DECORATE_STRING)
            && len >= 3
            && ins[1] < bound
            && (kind[ins[1] as usize] & KIND_CONST) != 0
            && var_ty[ins[1] as usize] != 0
        {
            // Drop interface decorations on variables rewritten to Private.
        } else if op == OP_DECORATE
            && len >= 4
            && ins[2] == DEC_LOCATION
            && ins[1] < bound
            && (kind[ins[1] as usize] & KIND_MOVED) != 0
        {
            o.extend_from_slice(&ins[..3]);
            o.push(loc[ins[1] as usize]);
        } else if op == OP_VARIABLE
            && len >= 4
            && ins[1] < bound
            && ins[2] < bound
            && (kind[ins[2] as usize] & KIND_CONST) != 0
            && var_ty[ins[2] as usize] != 0
        {
            if !decl_done {
                for &(pt, pp) in &priv_of[..npriv] {
                    o.extend_from_slice(&[(4 << 16) | OP_TYPE_POINTER, pp, SC_PRIVATE, pt]);
                }
                o.extend_from_slice(&[
                    (4 << 16) | OP_CONSTANT,
                    t_f32,
                    c0,
                    0,
                    (4 << 16) | OP_CONSTANT,
                    t_f32,
                    c1,
                    0x3f80_0000,
                    (7 << 16) | OP_CONSTANT_COMPOSITE,
                    t_v4f,
                    cc,
                    c0,
                    c0,
                    c0,
                    c1,
                ]);
                decl_done = true;
            }
            let pp = lookup_priv(&priv_of, npriv, ptr_to[ins[1] as usize]);
            o.extend_from_slice(&[(5 << 16) | OP_VARIABLE, pp, ins[2], SC_PRIVATE, cc]);
        } else if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
            && len >= 4
            && ins[1] < bound
            && ins[2] < bound
            && (kind[ins[2] as usize] & KIND_CONST) != 0
        {
            let pp = lookup_priv(&priv_of, npriv, ptr_to[ins[1] as usize]);
            o.push(ins[0]);
            o.push(pp);
            o.extend_from_slice(&ins[2..]);
        } else {
            o.extend_from_slice(ins);
        }
        i += len;
    }

    Ok(Some((o, moved, consts)))
}

/// C ABI of [`input_remap`]. Returns a `malloc`'d module (release with `free`), or null.
///
/// # Safety
/// `w` must be null or point to `nw` readable words. Non-null outputs must be writable for their
/// stated sizes.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_pso_input_remap_alloc(
    w: *const u32,
    nw: usize,
    map: u64,
    out_nw: *mut usize,
    moved: *mut u32,
    consts: *mut u32,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    // SAFETY: per contract.
    unsafe {
        if !moved.is_null() {
            *moved = 0;
        }
        if !consts.is_null() {
            *consts = 0;
        }
        put_text(err, errn, "");
        let words = c_words(w, nw);
        match std::panic::catch_unwind(|| input_remap(words, map)) {
            Ok(Ok(Some((o, mv, cs)))) => {
                let p = to_c(&o, out_nw);
                if p.is_null() {
                    put_text(err, errn, "out of memory");
                    return core::ptr::null_mut();
                }
                if !moved.is_null() {
                    *moved = mv;
                }
                if !consts.is_null() {
                    *consts = cs;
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
