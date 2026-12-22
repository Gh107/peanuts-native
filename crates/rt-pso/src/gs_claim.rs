// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Per-primitive memory-write claim guard for geometry shaders
//! (`vka_spv_gs_claim` in `engine/gfx/vk_android/vka_spvpatch.c`).
//!
//! Some drivers invoke a geometry shader multiple times per input primitive.
//! To prevent duplicated side effects, the module claims its primitive in a
//! storage buffer at set 0 binding `binding` (one zero-initialized word per
//! primitive indexed by `gl_PrimitiveIDIn`) using an atomic exchange. Only the
//! invocation observing 0 executes memory stores, copies, image writes, and
//! atomics; other invocations skip them while keeping emits unchanged.

use core::ffi::{c_char, c_int};

use crate::replay::{c_words, put_text, to_c};

const SPV_MAGIC: u32 = 0x0723_0203;

const OP_UNDEF: u32 = 1;
const OP_ENTRY_POINT: u32 = 15;
const OP_EXECUTION_MODE: u32 = 16;
const OP_TYPE_BOOL: u32 = 20;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_RUNTIME_ARRAY: u32 = 29;
const OP_TYPE_STRUCT: u32 = 30;
const OP_TYPE_POINTER: u32 = 32;
const OP_TYPE_FORWARD_POINTER: u32 = 39;
const OP_CONSTANT: u32 = 43;
const OP_FUNCTION: u32 = 54;
const OP_FUNCTION_PARAMETER: u32 = 55;
const OP_FUNCTION_END: u32 = 56;
const OP_VARIABLE: u32 = 59;
const OP_IMAGE_TEXEL_POINTER: u32 = 60;
const OP_LOAD: u32 = 61;
const OP_STORE: u32 = 62;
const OP_COPY_MEMORY: u32 = 63;
const OP_COPY_MEMORY_SIZED: u32 = 64;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
const OP_PTR_ACCESS_CHAIN: u32 = 67;
const OP_IN_BOUNDS_PTR_ACCESS_CHAIN: u32 = 70;
const OP_DECORATE: u32 = 71;
const OP_MEMBER_DECORATE: u32 = 72;
const OP_DECORATION_GROUP: u32 = 73;
const OP_GROUP_DECORATE: u32 = 74;
const OP_GROUP_MEMBER_DECORATE: u32 = 75;
const OP_COPY_OBJECT: u32 = 83;
const OP_IMAGE_WRITE: u32 = 99;
const OP_CONVERT_U_TO_PTR: u32 = 120;
const OP_BITCAST: u32 = 124;
const OP_I_EQUAL: u32 = 170;
const OP_ATOMIC_STORE: u32 = 228;
const OP_ATOMIC_EXCHANGE: u32 = 229;
const OP_ATOMIC_COMPARE_EXCHANGE: u32 = 230;
const OP_ATOMIC_COMPARE_EXCHANGE_WEAK: u32 = 231;
const OP_ATOMIC_XOR: u32 = 242;
const OP_PHI: u32 = 245;
const OP_LOOP_MERGE: u32 = 246;
const OP_SELECTION_MERGE: u32 = 247;
const OP_LABEL: u32 = 248;
const OP_BRANCH: u32 = 249;
const OP_BRANCH_CONDITIONAL: u32 = 250;
const OP_SWITCH: u32 = 251;
const OP_KILL: u32 = 252;
const OP_RETURN: u32 = 253;
const OP_RETURN_VALUE: u32 = 254;
const OP_UNREACHABLE: u32 = 255;
const OP_DECORATE_ID: u32 = 332;
const OP_TERMINATE_INVOCATION: u32 = 4416;
const OP_ATOMIC_FMIN_EXT: u32 = 5614;
const OP_ATOMIC_FMAX_EXT: u32 = 5615;
const OP_DECORATE_STRING: u32 = 5632;
const OP_MEMBER_DECORATE_STRING: u32 = 5633;
const OP_ATOMIC_FADD_EXT: u32 = 6035;

const SC_INPUT: u32 = 1;
const SC_UNIFORM: u32 = 2;
const SC_PRIVATE: u32 = 6;
const SC_IMAGE: u32 = 11;
const SC_STORAGE_BUFFER: u32 = 12;
const SC_PHYSICAL_STORAGE_BUFFER: u32 = 5349;

const DEC_BUFFER_BLOCK: u32 = 3;
const DEC_ARRAY_STRIDE: u32 = 6;
const DEC_BUILTIN: u32 = 11;
const DEC_BINDING: u32 = 33;
const DEC_DESCRIPTOR_SET: u32 = 34;
const DEC_OFFSET: u32 = 35;
const BI_PRIMITIVE_ID: u32 = 7;

fn sc_mem(sc: u32) -> bool {
    matches!(
        sc,
        SC_UNIFORM | SC_IMAGE | SC_STORAGE_BUFFER | SC_PHYSICAL_STORAGE_BUFFER
    )
}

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

fn storage_class_of(id: u32, bound: usize, ty: &[u32], psc: &[u32]) -> u32 {
    if (id as usize) < bound {
        let t = ty[id as usize] as usize;
        if t < bound && psc[t] != 0 {
            return psc[t] - 1;
        }
    }
    0
}

/// Runs one pass of the claim rewrite. Pass 1 records in `rec` where each split block ends;
/// pass 2 supplies that mapping as `last` to rewrite `OpPhi` incoming block operands.
fn claim_pass(
    w: &[u32],
    binding: u32,
    last: Option<&[u32]>,
    mut rec: Option<&mut [u32]>,
    o: &mut Vec<u32>,
) -> Result<usize, String> {
    let nw = w.len();
    let bound = w[3] as usize;
    let mut nb = w[3];
    // psc[pointer type]: storage class + 1; ty[id]: type of a pointer-valued id.
    let mut psc = crate::words::table::<u32>(bound).ok_or("out of memory")?;
    let mut ty = crate::words::table::<u32>(bound).ok_or("out of memory")?;

    let (mut t_bool, mut t_u32, mut t_i32) = (0u32, 0u32, 0u32);
    let (mut p_in_i32, mut p_priv_bool, mut p_uni_u32) = (0u32, 0u32, 0u32);
    let (mut main_fn, mut prim_var) = (0u32, 0u32);
    let (mut first_fn, mut first_annot, mut ep_at) = (nw, nw, nw);

    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if len == 0 || len > nw - i {
            return Err(format!("bad instruction at word {i}"));
        }
        if (op == OP_TYPE_POINTER || op == OP_TYPE_FORWARD_POINTER)
            && len >= 3
            && (w[i + 1] as usize) < bound
        {
            if let Some(sc_plus_1) = w[i + 2].checked_add(1) {
                psc[w[i + 1] as usize] = sc_plus_1;
            }
        }
        if op == OP_TYPE_POINTER && len >= 4 {
            if w[i + 2] == SC_INPUT && w[i + 3] != 0 && w[i + 3] == t_i32 {
                p_in_i32 = w[i + 1];
            }
            if w[i + 2] == SC_PRIVATE && w[i + 3] != 0 && w[i + 3] == t_bool {
                p_priv_bool = w[i + 1];
            }
            if w[i + 2] == SC_UNIFORM && w[i + 3] != 0 && w[i + 3] == t_u32 {
                p_uni_u32 = w[i + 1];
            }
        } else if matches!(
            op,
            OP_VARIABLE
                | OP_ACCESS_CHAIN
                | OP_IN_BOUNDS_ACCESS_CHAIN
                | OP_PTR_ACCESS_CHAIN
                | OP_IN_BOUNDS_PTR_ACCESS_CHAIN
                | OP_CONVERT_U_TO_PTR
                | OP_BITCAST
                | OP_COPY_OBJECT
                | OP_IMAGE_TEXEL_POINTER
                | OP_FUNCTION_PARAMETER
        ) && len >= 3
            && (w[i + 2] as usize) < bound
        {
            ty[w[i + 2] as usize] = w[i + 1];
        }

        if op == OP_TYPE_BOOL && len >= 2 {
            t_bool = w[i + 1];
        } else if op == OP_TYPE_INT && len >= 4 && w[i + 2] == 32 {
            if w[i + 3] != 0 {
                t_i32 = w[i + 1];
            } else {
                t_u32 = w[i + 1];
            }
        } else if op == OP_ENTRY_POINT && len >= 3 {
            if main_fn != 0 {
                return Err("more than one entry point".into());
            }
            main_fn = w[i + 2];
            ep_at = i;
        } else if op == OP_DECORATE
            && len >= 4
            && w[i + 2] == DEC_BUILTIN
            && w[i + 3] == BI_PRIMITIVE_ID
        {
            prim_var = w[i + 1];
        } else if op == OP_EXECUTION_MODE && len >= 4 && w[i + 2] == 0 && w[i + 3] > 1 {
            return Err(format!(
                "{} invocations a primitive: they would share its claim",
                w[i + 3]
            ));
        }

        if is_annot(op) && first_annot == nw {
            first_annot = i;
        }
        if op == OP_FUNCTION && first_fn == nw {
            first_fn = i;
        }
        i += len;
    }

    if main_fn == 0 || first_fn == nw || t_u32 == 0 {
        return Err("no entry point, function or 32-bit unsigned type".into());
    }
    if first_annot > first_fn {
        first_annot = first_fn;
    }
    if prim_var != 0
        && (p_in_i32 == 0 || (prim_var as usize) >= bound || ty[prim_var as usize] != p_in_i32)
    {
        return Err("a PrimitiveId input that is not a 32-bit int".into());
    }

    let mut fresh = || -> Result<u32, String> {
        let id = nb;
        nb = nb.checked_add(1).ok_or("out of memory")?;
        Ok(id)
    };
    let mk_bool = if t_bool != 0 { 0 } else { fresh()? };
    let mk_i32 = if t_i32 != 0 { 0 } else { fresh()? };
    if t_bool == 0 {
        t_bool = mk_bool;
    }
    if t_i32 == 0 {
        t_i32 = mk_i32;
    }
    let mk_pin = if p_in_i32 != 0 && mk_i32 == 0 {
        0
    } else {
        fresh()?
    };
    let mk_ppb = if p_priv_bool != 0 && mk_bool == 0 {
        0
    } else {
        fresh()?
    };
    let mk_pu = if p_uni_u32 != 0 { 0 } else { fresh()? };
    if mk_pin != 0 {
        p_in_i32 = mk_pin;
    }
    if mk_ppb != 0 {
        p_priv_bool = mk_ppb;
    }
    if mk_pu != 0 {
        p_uni_u32 = mk_pu;
    }
    let mk_prim = if prim_var != 0 { 0 } else { fresh()? };
    if prim_var == 0 {
        prim_var = mk_prim;
    }
    let (rta, st, pst, cvar, c0, c1, gvar) = (
        fresh()?,
        fresh()?,
        fresh()?,
        fresh()?,
        fresh()?,
        fresh()?,
        fresh()?,
    );

    o.try_reserve_exact(nw + 128).map_err(|_| "out of memory")?;
    o.extend_from_slice(&w[..5]);

    let (mut cur, mut cur_orig) = (0u32, 0u32);
    let mut in_fn = false;
    let mut in_main_entry = 0u8;
    let mut found = 0usize;

    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        let ins = &w[i..i + len];

        if i == ep_at && mk_prim == 0 {
            o.extend_from_slice(ins);
            i += len;
            continue;
        }
        if i == ep_at {
            // The PrimitiveId input joins the interface.
            o.push((((len + 1) as u32) << 16) | OP_ENTRY_POINT);
            o.extend_from_slice(&ins[1..len]);
            o.push(prim_var);
            i += len;
            continue;
        }
        if i == first_annot {
            o.extend_from_slice(&[
                (4 << 16) | OP_DECORATE,
                rta,
                DEC_ARRAY_STRIDE,
                4,
                (3 << 16) | OP_DECORATE,
                st,
                DEC_BUFFER_BLOCK,
                (5 << 16) | OP_MEMBER_DECORATE,
                st,
                0,
                DEC_OFFSET,
                0,
                (4 << 16) | OP_DECORATE,
                cvar,
                DEC_DESCRIPTOR_SET,
                0,
                (4 << 16) | OP_DECORATE,
                cvar,
                DEC_BINDING,
                binding,
            ]);
            if mk_prim != 0 {
                o.extend_from_slice(&[(4 << 16) | OP_DECORATE, mk_prim, DEC_BUILTIN, BI_PRIMITIVE_ID]);
            }
        }
        if i == first_fn {
            if mk_bool != 0 {
                o.extend_from_slice(&[(2 << 16) | OP_TYPE_BOOL, mk_bool]);
            }
            if mk_i32 != 0 {
                o.extend_from_slice(&[(4 << 16) | OP_TYPE_INT, mk_i32, 32, 1]);
            }
            if mk_pin != 0 {
                o.extend_from_slice(&[(4 << 16) | OP_TYPE_POINTER, mk_pin, SC_INPUT, t_i32]);
            }
            if mk_ppb != 0 {
                o.extend_from_slice(&[(4 << 16) | OP_TYPE_POINTER, mk_ppb, SC_PRIVATE, t_bool]);
            }
            if mk_pu != 0 {
                o.extend_from_slice(&[(4 << 16) | OP_TYPE_POINTER, mk_pu, SC_UNIFORM, t_u32]);
            }
            if mk_prim != 0 {
                o.extend_from_slice(&[(4 << 16) | OP_VARIABLE, p_in_i32, mk_prim, SC_INPUT]);
            }
            o.extend_from_slice(&[
                (3 << 16) | OP_TYPE_RUNTIME_ARRAY,
                rta,
                t_u32,
                (3 << 16) | OP_TYPE_STRUCT,
                st,
                rta,
                (4 << 16) | OP_TYPE_POINTER,
                pst,
                SC_UNIFORM,
                st,
                (4 << 16) | OP_VARIABLE,
                pst,
                cvar,
                SC_UNIFORM,
                (4 << 16) | OP_CONSTANT,
                t_u32,
                c0,
                0,
                (4 << 16) | OP_CONSTANT,
                t_u32,
                c1,
                1,
                (4 << 16) | OP_VARIABLE,
                p_priv_bool,
                gvar,
                SC_PRIVATE,
            ]);
        }

        if op == OP_FUNCTION && len >= 3 {
            in_fn = true;
            in_main_entry = u8::from(ins[2] == main_fn);
        } else if op == OP_FUNCTION_END {
            in_fn = false;
        }
        if op == OP_LABEL && len >= 2 {
            cur = ins[1];
            cur_orig = ins[1];
            o.extend_from_slice(ins);
            i += len;
            continue;
        }
        if in_main_entry == 1 && op != OP_VARIABLE && cur != 0 {
            // Claim the primitive after the entry block's variables.
            let (pid, ptr, old, first) = (fresh()?, fresh()?, fresh()?, fresh()?);
            o.extend_from_slice(&[
                (4 << 16) | OP_LOAD,
                t_i32,
                pid,
                prim_var,
                (6 << 16) | OP_ACCESS_CHAIN,
                p_uni_u32,
                ptr,
                cvar,
                c0,
                pid,
                (7 << 16) | OP_ATOMIC_EXCHANGE,
                t_u32,
                old,
                ptr,
                c1,
                c0,
                c1,
                (5 << 16) | OP_I_EQUAL,
                t_bool,
                first,
                old,
                c0,
                (3 << 16) | OP_STORE,
                gvar,
                first,
            ]);
            in_main_entry = 2;
        }
        if op == OP_PHI && len >= 3 {
            if let Some(last_map) = last {
                // A parent block that was split ends in its last piece.
                o.extend_from_slice(&ins[..3]);
                let mut k = 3;
                while k + 1 < len {
                    let par = ins[k + 1];
                    let mapped = if (par as usize) < bound && last_map[par as usize] != 0 {
                        last_map[par as usize]
                    } else {
                        par
                    };
                    o.push(ins[k]);
                    o.push(mapped);
                    k += 2;
                }
                i += len;
                continue;
            }
        }

        let drop_write = if in_fn
            && matches!(
                op,
                OP_STORE | OP_COPY_MEMORY | OP_COPY_MEMORY_SIZED | OP_ATOMIC_STORE
            )
            && len >= 2
        {
            sc_mem(storage_class_of(ins[1], bound, &ty, &psc))
        } else {
            in_fn && op == OP_IMAGE_WRITE
        };
        let atomic_write = if !drop_write
            && in_fn
            && ((OP_ATOMIC_EXCHANGE..=OP_ATOMIC_XOR).contains(&op)
                || op == OP_ATOMIC_FMIN_EXT
                || op == OP_ATOMIC_FMAX_EXT
                || op == OP_ATOMIC_FADD_EXT)
            && len >= 4
        {
            sc_mem(storage_class_of(ins[3], bound, &ty, &psc))
        } else {
            false
        };

        if drop_write || atomic_write {
            found += 1;
            let mut j = i;
            while j < nw {
                let oj = w[j] & 0xffff;
                let lj = (w[j] >> 16) as usize;
                if oj == OP_LOOP_MERGE {
                    return Err("a memory write in a loop header block".into());
                }
                if is_term(oj) || lj == 0 || lj > nw - j {
                    break;
                }
                j += lj;
            }
            let (g, a, l) = (fresh()?, fresh()?, fresh()?);
            let mut fb = 0u32;
            if atomic_write {
                let sc = storage_class_of(ins[3], bound, &ty, &psc);
                if (op == OP_ATOMIC_COMPARE_EXCHANGE || op == OP_ATOMIC_COMPARE_EXCHANGE_WEAK)
                    && len >= 9
                {
                    fb = ins[8];
                } else {
                    fb = fresh()?;
                    if sc == SC_IMAGE {
                        o.extend_from_slice(&[(3 << 16) | OP_UNDEF, ins[1], fb]);
                    } else if sc == SC_PHYSICAL_STORAGE_BUFFER {
                        // Aligned 4
                        o.extend_from_slice(&[(6 << 16) | OP_LOAD, ins[1], fb, ins[3], 2, 4]);
                    } else {
                        o.extend_from_slice(&[(4 << 16) | OP_LOAD, ins[1], fb, ins[3]]);
                    }
                }
            }
            o.extend_from_slice(&[
                (4 << 16) | OP_LOAD,
                t_bool,
                g,
                gvar,
                (3 << 16) | OP_SELECTION_MERGE,
                l,
                0,
                (4 << 16) | OP_BRANCH_CONDITIONAL,
                g,
                a,
                l,
                (2 << 16) | OP_LABEL,
                a,
            ]);
            if atomic_write {
                let r = ins[2];
                let ra = fresh()?;
                o.push(ins[0]);
                o.push(ins[1]);
                o.push(ra);
                o.extend_from_slice(&ins[3..len]);
                o.extend_from_slice(&[
                    (2 << 16) | OP_BRANCH,
                    l,
                    (2 << 16) | OP_LABEL,
                    l,
                    (7 << 16) | OP_PHI,
                    ins[1],
                    r,
                    ra,
                    a,
                    fb,
                    cur,
                ]);
            } else {
                o.extend_from_slice(ins);
                o.extend_from_slice(&[(2 << 16) | OP_BRANCH, l, (2 << 16) | OP_LABEL, l]);
            }
            cur = l;
            if let Some(rec_map) = rec.as_deref_mut() {
                if (cur_orig as usize) < bound {
                    rec_map[cur_orig as usize] = l;
                }
            }
            i += len;
            continue;
        }

        o.extend_from_slice(ins);
        i += len;
    }

    o[3] = nb;
    Ok(found)
}

pub(crate) fn gs_claim_inner(
    w: &[u32],
    binding: u32,
    want_module: bool,
) -> Result<(Option<Vec<u32>>, usize), String> {
    if w.len() < 5 || w[0] != SPV_MAGIC {
        return Err("not SPIR-V".into());
    }
    let mut rec = crate::words::table::<u32>(w[3] as usize).ok_or("out of memory")?;
    let mut o = Vec::new();
    let found = claim_pass(w, binding, None, Some(&mut rec), &mut o)?;
    if found == 0 || !want_module {
        return Ok((None, found));
    }
    let mut o2 = Vec::new();
    let _ = claim_pass(w, binding, Some(&rec), None, &mut o2)?;
    Ok((Some(o2), found))
}

/// Counts and guards memory writes in a geometry shader so only the first invocation per
/// primitive executes them. Returns `Ok(None)` when the module has no memory writes,
/// `Ok(Some((words, count)))` when rewritten, or `Err(reason)` on failure.
pub fn gs_claim(w: &[u32], binding: u32) -> Result<Option<(Vec<u32>, usize)>, String> {
    let (module, found) = gs_claim_inner(w, binding, true)?;
    Ok(module.map(|words| (words, found)))
}

/// C ABI of [`gs_claim`]. Returns the count of memory writes (`0`: nothing to do, `*out` null),
/// or `-1` with `err` filled on failure. Passing `out == null` counts without allocating a module.
///
/// # Safety
/// `w` must be null or contain `nw` readable words. Non-null outputs (`out`, `out_nw`, `err`)
/// must be writable for their stated sizes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_gs_claim_alloc(
    w: *const u32,
    nw: usize,
    binding: u32,
    out: *mut *mut u32,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> c_int {
    // SAFETY: all pointers are null or valid/writable per contract.
    unsafe {
        if !out.is_null() {
            *out = core::ptr::null_mut();
        }
        if !out_nw.is_null() {
            *out_nw = 0;
        }
        put_text(err, errn, "");
        if w.is_null() {
            put_text(err, errn, "not SPIR-V");
            return -1;
        }
        let want_module = !out.is_null();
        match std::panic::catch_unwind(|| gs_claim_inner(c_words(w, nw), binding, want_module)) {
            Ok(Ok((module, found))) => {
                let Ok(count) = c_int::try_from(found) else {
                    put_text(err, errn, "too many memory writes");
                    return -1;
                };
                if let Some(words) = module {
                    let p = to_c(&words, out_nw);
                    if p.is_null() {
                        put_text(err, errn, "out of memory");
                        return -1;
                    }
                    *out = p;
                }
                count
            }
            Ok(Err(why)) => {
                put_text(err, errn, &why);
                -1
            }
            Err(_) => {
                put_text(err, errn, "rt-pso panicked");
                -1
            }
        }
    }
}
