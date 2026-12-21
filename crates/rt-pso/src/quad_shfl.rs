// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Rewrite in-quad warp shuffles to quad swaps and broadcasts (`vka_spv_quad_shfl` in
//! `engine/gfx/vk_android/vka_spvpatch.c`).

use core::ffi::{c_char, c_int};

use crate::replay::{c_words, put_text, to_c};

const OP_CAPABILITY: u32 = 17;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_POINTER: u32 = 32;
const OP_CONSTANT: u32 = 43;
const OP_FUNCTION: u32 = 54;
const OP_FUNCTION_PARAMETER: u32 = 55;
const OP_FUNCTION_END: u32 = 56;
const OP_FUNCTION_CALL: u32 = 57;
const OP_STORE: u32 = 62;
const OP_BITWISE_XOR: u32 = 198;
const OP_BITWISE_AND: u32 = 199;
const OP_GNU_ELECT: u32 = 333;
const OP_GNU_SHUFFLE: u32 = 345;
const OP_GNU_QUAD_BROADCAST: u32 = 365;
const OP_GNU_QUAD_SWAP: u32 = 366;
const CAP_GROUP_NON_UNIFORM_QUAD: u32 = 68;

/// Returns `0..=2` for a BFLY quad swap direction, `4..=7` for an IDX quad broadcast lane, or `-1`.
fn qx_quad_op(kind: u8, b: u32, c: u32) -> i32 {
    let clamp = c & 0x1f;
    let seg = (c >> 8) & 0x1f;
    let mut q = -1i32;
    if kind == 1 && !(1..=3).contains(&b) {
        return -1;
    }
    for lane in 0..32u32 {
        let src = if kind == 1 {
            lane ^ b
        } else {
            (b & !seg) | (lane & seg)
        };
        let top = (clamp & !seg) | (lane & seg);
        if src > top || (src & !3u32) != (lane & !3u32) {
            return -1;
        }
        if kind == 2 {
            let lq = (src & 3) as i32;
            if q >= 0 && lq != q {
                return -1;
            }
            q = lq;
        }
    }
    if kind == 1 {
        b as i32 - 1
    } else {
        4 + q
    }
}

fn alloc_id(next: &mut u32) -> Result<u32, String> {
    let id = *next;
    *next = next.checked_add(1).ok_or("id bound overflow")?;
    Ok(id)
}

/// Replace calls to the translator's `ShuffleXor` (BFLY) and `Shuffle` (IDX) helpers that stay
/// strictly within each 4-lane quad with `OpGroupNonUniformQuadSwap` / `OpGroupNonUniformQuadBroadcast`.
///
/// Returns `Ok(None)` when the module is inapplicable or has no matching call sites, or
/// `Ok(Some((words, sites)))` with the rewritten module and replaced call count.
pub fn quad_shfl(w: &[u32]) -> Result<Option<(Vec<u32>, usize)>, String> {
    let nw = w.len();
    if nw < 5 || w[0] != 0x0723_0203 || w[3] == 0 || w[3] > 0x3f_ffff {
        return Ok(None);
    }
    let bound = w[3];
    let bound_len = bound as usize;

    let mut cval = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut ctype = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut ptee = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut helper = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut isconst = crate::words::table::<u8>(bound_len).ok_or("out of memory")?;
    let mut hkind = crate::words::table::<u8>(bound_len).ok_or("out of memory")?;

    let mut t_u32 = 0u32;
    let mut has_quad = false;
    let mut cap_end = 0usize;
    let mut func0 = 0usize;

    // Pass 1: declarations.
    let mut i = 5;
    while i < nw {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > nw - i {
            return Err("malformed module".into());
        }
        let ins = &w[i..i + len];
        if op == OP_FUNCTION {
            func0 = i;
            break;
        }
        if op == OP_CAPABILITY && len == 2 {
            cap_end = i + 2;
            if ins[1] == CAP_GROUP_NON_UNIFORM_QUAD {
                has_quad = true;
            }
        } else if op == OP_TYPE_INT && len == 4 && ins[2] == 32 && ins[3] == 0 {
            t_u32 = ins[1];
        } else if op == OP_CONSTANT && len == 4 && ins[2] < bound {
            cval[ins[2] as usize] = ins[3];
            ctype[ins[2] as usize] = ins[1];
            isconst[ins[2] as usize] = 1;
        } else if op == OP_TYPE_POINTER && len == 4 && ins[1] < bound {
            ptee[ins[1] as usize] = ins[3];
        }
        i += len;
    }

    if func0 == 0 || cap_end == 0 || t_u32 == 0 {
        return Ok(None);
    }

    // Pass 2: recognize shuffle helper functions.
    let mut i = func0;
    while i < nw {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > nw - i {
            return Err("malformed module".into());
        }
        if op != OP_FUNCTION || len != 5 {
            i += len;
            continue;
        }
        let f = w[i + 2];
        let mut par = [0u32; 4];
        let mut ptype = 0u32;
        let (mut np, mut shuf, mut other) = (0usize, 0usize, 0usize);
        let (mut xor_idx, mut and_idx) = (false, false);

        let mut j = i + len;
        while j < nw {
            let bop = w[j] & 0xffff;
            let l = (w[j] >> 16) as usize;
            if l == 0 || l > nw - j {
                return Err("malformed module".into());
            }
            let bins = &w[j..j + l];
            j += l;
            if bop == OP_FUNCTION_END {
                break;
            }
            if bop == OP_FUNCTION_PARAMETER && l == 3 {
                if np < 4 {
                    par[np] = bins[2];
                }
                if np == 3 {
                    ptype = bins[1];
                }
                np += 1;
            } else if bop == OP_GNU_SHUFFLE {
                shuf += 1;
            } else if (OP_GNU_ELECT..=OP_GNU_QUAD_SWAP).contains(&bop) {
                other += 1;
            } else if (bop == OP_BITWISE_XOR || bop == OP_BITWISE_AND)
                && l == 5
                && np == 4
                && (bins[3] == par[1] || bins[4] == par[1])
            {
                if bop == OP_BITWISE_XOR {
                    xor_idx = true;
                } else {
                    and_idx = true;
                }
            }
        }

        if np == 4
            && shuf == 1
            && other == 0
            && (xor_idx || and_idx)
            && f < bound
            && ptype < bound
            && ptee[ptype as usize] != 0
            && ptee[ptype as usize] < u32::MAX
        {
            helper[f as usize] = 1 + ptee[ptype as usize];
            hkind[f as usize] = if xor_idx { 1 } else { 2 };
        }
        i = j;
    }

    let call_quad_op = |ins: &[u32]| -> i32 {
        if (ins[0] & 0xffff) == OP_FUNCTION_CALL
            && ins.len() == 8
            && ins[3] < bound
            && helper[ins[3] as usize] != 0
            && ins[5] < bound
            && ins[6] < bound
            && isconst[ins[5] as usize] != 0
            && isconst[ins[6] as usize] != 0
        {
            qx_quad_op(
                hkind[ins[3] as usize],
                cval[ins[5] as usize],
                cval[ins[6] as usize],
            )
        } else {
            -1
        }
    };

    // Find existing uint constants 0..=3 and collect valid-flag types needing -1.
    let mut next = bound;
    let mut kid = [0u32; 4];
    for (q, slot) in kid.iter_mut().enumerate() {
        for id in 1..bound_len {
            if isconst[id] != 0 && ctype[id] == t_u32 && cval[id] == q as u32 {
                *slot = id as u32;
                break;
            }
        }
    }

    let mut m1_type = [0u32; 8];
    let mut m1_id = [0u32; 8];
    let mut nm1 = 0usize;
    let mut sites = 0usize;

    let mut i = func0;
    while i < nw {
        let len = (w[i] >> 16) as usize;
        let ins = &w[i..i + len];
        if call_quad_op(ins) >= 0 {
            let vt = helper[ins[3] as usize] - 1;
            if !m1_type[..nm1].contains(&vt) {
                if nm1 == 8 {
                    return Err("more than 8 valid flag types".into());
                }
                m1_type[nm1] = vt;
                for c in 1..bound_len {
                    if isconst[c] != 0 && ctype[c] == vt && cval[c] == 0xffff_ffff {
                        m1_id[nm1] = c as u32;
                        break;
                    }
                }
                nm1 += 1;
            }
            sites += 1;
        }
        i += len;
    }

    if sites == 0 {
        return Ok(None);
    }

    // Pass 3: emit rewritten module.
    let mut o = Vec::new();
    o.try_reserve_exact(nw.saturating_add(32 + sites * 2))
        .map_err(|_| "out of memory")?;
    o.extend_from_slice(&w[..cap_end]);
    if !has_quad {
        o.extend_from_slice(&[(2 << 16) | OP_CAPABILITY, CAP_GROUP_NON_UNIFORM_QUAD]);
    }
    o.extend_from_slice(&w[cap_end..func0]);
    for (q, slot) in kid.iter_mut().enumerate() {
        if *slot == 0 {
            let id = alloc_id(&mut next)?;
            *slot = id;
            o.extend_from_slice(&[(4 << 16) | OP_CONSTANT, t_u32, id, q as u32]);
        }
    }
    for m in 0..nm1 {
        if m1_id[m] == 0 {
            let id = alloc_id(&mut next)?;
            m1_id[m] = id;
            o.extend_from_slice(&[(4 << 16) | OP_CONSTANT, m1_type[m], id, 0xffff_ffff]);
        }
    }

    let mut i = func0;
    while i < nw {
        let len = (w[i] >> 16) as usize;
        let ins = &w[i..i + len];
        let q = call_quad_op(ins);
        if q < 0 {
            o.extend_from_slice(ins);
        } else {
            let vt = helper[ins[3] as usize] - 1;
            let m1 = (0..nm1)
                .find(|&m| m1_type[m] == vt)
                .map_or(0, |m| m1_id[m]);
            let qop = if q < 4 {
                OP_GNU_QUAD_SWAP
            } else {
                OP_GNU_QUAD_BROADCAST
            };
            o.extend_from_slice(&[
                (6 << 16) | qop,
                ins[1],
                ins[2],
                kid[3],
                ins[4],
                kid[(q & 3) as usize],
                (3 << 16) | OP_STORE,
                ins[7],
                m1,
            ]);
        }
        i += len;
    }

    o[3] = next;
    Ok(Some((o, sites)))
}

/// C ABI of [`quad_shfl`]. Returns a `malloc`'d module (release with `free`), or null.
///
/// # Safety
/// `w` must be null or point to `nw` readable words. Non-null outputs must be writable for their
/// stated sizes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_quad_shfl_alloc(
    w: *const u32,
    nw: usize,
    out_nw: *mut usize,
    sites: *mut c_int,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    // SAFETY: per contract.
    unsafe {
        if !sites.is_null() {
            *sites = 0;
        }
        put_text(err, errn, "");
        let words = c_words(w, nw);
        match std::panic::catch_unwind(|| quad_shfl(words)) {
            Ok(Ok(Some((o, n)))) => {
                let p = to_c(&o, out_nw);
                if p.is_null() {
                    put_text(err, errn, "out of memory");
                    return core::ptr::null_mut();
                }
                if !sites.is_null() {
                    *sites = c_int::try_from(n).unwrap_or(c_int::MAX);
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
