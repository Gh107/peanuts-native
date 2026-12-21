// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Bypass bogus non-c0 uniform-buffer bounds checks before `GMEM_MAP` fallback
//! (`vka_spv_gmem_bypass` in `engine/gfx/vk_android/vka_spvpatch.c`).

use core::ffi::{c_char, c_int};

use crate::replay::{c_words, put_text, to_c};

const OP_ENTRY_POINT: u32 = 15;
const OP_TYPE_BOOL: u32 = 20;
const OP_CONSTANT_FALSE: u32 = 42;
const OP_FUNCTION: u32 = 54;
const OP_FUNCTION_END: u32 = 56;
const OP_FUNCTION_CALL: u32 = 57;
const OP_VARIABLE: u32 = 59;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
const OP_DECORATE: u32 = 71;
const OP_LABEL: u32 = 248;
const OP_BRANCH_CONDITIONAL: u32 = 250;

const DEC_BINDING: u32 = 33;
const DEC_DESC_SET: u32 = 34;

/// Rewrite conditional branches inside non-entry helper functions that call a `GMEM_MAP` helper,
/// forcing checks that inspect a `cbuf_mask` variable and branch to an `sbuf_ubo_mask` hit block
/// to take the false branch.
///
/// Returns `Ok(None)` when masks are empty, the module is inapplicable, or no sites match.
pub fn gmem_bypass(
    w: &[u32],
    base_binding: u32,
    cbuf_mask: u64,
    sbuf_ubo_mask: u64,
    gmem_binding: u32,
) -> Result<Option<(Vec<u32>, usize)>, String> {
    let nw = w.len();
    if cbuf_mask == 0
        || sbuf_ubo_mask == 0
        || nw < 5
        || w[0] != 0x0723_0203
        || w[3] == 0
        || w[3] > 0x3f_ffff
    {
        return Ok(None);
    }
    let bound = w[3];
    let bound_len = bound as usize;

    let mut bind_of = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut set_of = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut vkind = crate::words::table::<u8>(bound_len).ok_or("out of memory")?;
    let mut is_entry = crate::words::table::<u8>(bound_len).ok_or("out of memory")?;
    let mut is_gmem_fn = crate::words::table::<u8>(bound_len).ok_or("out of memory")?;
    let mut lbl_flags = crate::words::table::<u8>(bound_len).ok_or("out of memory")?;
    bind_of.fill(u32::MAX);

    let (mut t_bool, mut id_false, mut func0) = (0u32, 0u32, 0usize);

    // Declarations pass.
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
        if op == OP_ENTRY_POINT && len >= 4 && ins[2] < bound {
            is_entry[ins[2] as usize] = 1;
        } else if op == OP_DECORATE && len >= 4 && ins[1] < bound {
            if ins[2] == DEC_BINDING {
                bind_of[ins[1] as usize] = ins[3];
            } else if ins[2] == DEC_DESC_SET {
                set_of[ins[1] as usize] = ins[3];
            }
        } else if op == OP_TYPE_BOOL && len == 2 {
            t_bool = ins[1];
        } else if op == OP_CONSTANT_FALSE && len == 3 && ins[2] < bound {
            id_false = ins[2];
        } else if op == OP_VARIABLE
            && len >= 4
            && ins[2] < bound
            && set_of[ins[2] as usize] == 0
            && bind_of[ins[2] as usize] != u32::MAX
        {
            let b = bind_of[ins[2] as usize];
            if b == gmem_binding {
                vkind[ins[2] as usize] = 3;
            } else if b >= base_binding && b - base_binding < 64 {
                let bit = 1u64 << (b - base_binding);
                if (cbuf_mask & bit) != 0 {
                    vkind[ins[2] as usize] = 1;
                } else if (sbuf_ubo_mask & bit) != 0 {
                    vkind[ins[2] as usize] = 2;
                }
            }
        }
        i += len;
    }

    if func0 == 0 {
        return Ok(None);
    }

    // Sub-pass 1: mark non-entry helpers that directly access GMEM_MAP.
    let mut i = func0;
    while i < nw {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > nw - i {
            return Err("malformed module".into());
        }
        if op != OP_FUNCTION || len < 5 {
            i += len;
            continue;
        }
        let fid = w[i + 2];
        let mut uses_gmem = false;
        let mut j = i + len;
        while j < nw {
            let bop = w[j] & 0xffff;
            let l = (w[j] >> 16) as usize;
            if l == 0 || l > nw - j {
                return Err("malformed module".into());
            }
            if (bop == OP_ACCESS_CHAIN || bop == OP_IN_BOUNDS_ACCESS_CHAIN)
                && l >= 4
                && w[j + 3] < bound
                && vkind[w[j + 3] as usize] == 3
            {
                uses_gmem = true;
            }
            j += l;
            if bop == OP_FUNCTION_END {
                break;
            }
        }
        if uses_gmem && fid < bound && is_entry[fid as usize] == 0 {
            is_gmem_fn[fid as usize] = 1;
        }
        i = j;
    }

    // Sub-pass 2: locate branches from cbuf-checking blocks into sbuf_ubo blocks.
    let mut patch_at = Vec::new();
    let mut i = func0;
    while i < nw {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > nw - i {
            return Err("malformed module".into());
        }
        if op != OP_FUNCTION || len < 5 {
            i += len;
            continue;
        }
        let fid = w[i + 2];
        let mut j = i + len;
        let mut fend = j;
        let mut has_gmem_call = false;
        let mut cur_lbl = 0u32;
        while j < nw {
            let bop = w[j] & 0xffff;
            let l = (w[j] >> 16) as usize;
            if l == 0 || l > nw - j {
                return Err("malformed module".into());
            }
            if bop == OP_LABEL && l >= 2 && w[j + 1] < bound {
                cur_lbl = w[j + 1];
            } else if cur_lbl != 0
                && (bop == OP_ACCESS_CHAIN || bop == OP_IN_BOUNDS_ACCESS_CHAIN)
                && l >= 4
                && w[j + 3] < bound
            {
                if vkind[w[j + 3] as usize] == 1 {
                    lbl_flags[cur_lbl as usize] |= 1;
                } else if vkind[w[j + 3] as usize] == 2 {
                    lbl_flags[cur_lbl as usize] |= 2;
                }
            } else if bop == OP_FUNCTION_CALL
                && l >= 4
                && w[j + 3] < bound
                && is_gmem_fn[w[j + 3] as usize] != 0
            {
                has_gmem_call = true;
            }
            j += l;
            if bop == OP_FUNCTION_END {
                fend = j;
                break;
            }
            fend = j;
        }

        if has_gmem_call
            && fid < bound
            && is_entry[fid as usize] == 0
            && is_gmem_fn[fid as usize] == 0
        {
            cur_lbl = 0;
            let mut k = i + len;
            while k < fend {
                let bop = w[k] & 0xffff;
                let l = (w[k] >> 16) as usize;
                if bop == OP_LABEL && l >= 2 && w[k + 1] < bound {
                    cur_lbl = w[k + 1];
                } else if bop == OP_BRANCH_CONDITIONAL
                    && l >= 4
                    && cur_lbl != 0
                    && (lbl_flags[cur_lbl as usize] & 1) != 0
                    && w[k + 2] < bound
                    && (lbl_flags[w[k + 2] as usize] & 2) != 0
                    && (id_false == 0 || w[k + 1] != id_false)
                {
                    patch_at.push(k);
                }
                k += l;
            }
        }
        i = fend;
    }

    if patch_at.is_empty() {
        return Ok(None);
    }
    if id_false == 0 && t_bool == 0 {
        return Err("no bool type".into());
    }

    let mut next = bound;
    let add_false = if id_false == 0 {
        let id = next;
        next = next.checked_add(1).ok_or("id bound overflow")?;
        id_false = id;
        true
    } else {
        false
    };

    let mut o = Vec::new();
    o.try_reserve_exact(nw.saturating_add(if add_false { 3 } else { 0 }))
        .map_err(|_| "out of memory")?;
    o.extend_from_slice(&w[..func0]);
    if add_false {
        o.extend_from_slice(&[(3 << 16) | OP_CONSTANT_FALSE, t_bool, id_false]);
    }
    let mut pi = 0usize;
    let mut i = func0;
    while i < nw {
        let l = (w[i] >> 16) as usize;
        let at = o.len();
        o.extend_from_slice(&w[i..i + l]);
        if pi < patch_at.len() && patch_at[pi] == i {
            o[at + 1] = id_false;
            pi += 1;
        }
        i += l;
    }

    o[3] = next;
    Ok(Some((o, patch_at.len())))
}

/// C ABI of [`gmem_bypass`]. Returns a `malloc`'d module (release with `free`), or null.
///
/// # Safety
/// `w` must be null or point to `nw` readable words. Non-null outputs must be writable for their
/// stated sizes.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_pso_gmem_bypass_alloc(
    w: *const u32,
    nw: usize,
    base_binding: u32,
    cbuf_mask: u64,
    sbuf_ubo_mask: u64,
    gmem_binding: u32,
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
        match std::panic::catch_unwind(|| {
            gmem_bypass(words, base_binding, cbuf_mask, sbuf_ubo_mask, gmem_binding)
        }) {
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
