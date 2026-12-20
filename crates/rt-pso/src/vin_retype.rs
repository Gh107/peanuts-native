// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Vertex inputs read as integers (`vka_spv_vin_retype` in `engine/gfx/vk_android/vka_spvpatch.c`). The translator
//! declares every vertex input a float vec4; an attribute of an integer format must be read as uint or int. The
//! Input variables at the locations in `umask` (uint) and `smask` (int) become vec4s of that type; each load of them
//! or of a component chain into them is bit-cast back to the float the body expects, or converted to float for the
//! locations in bits 16-31 of the masks. Any other use of such a variable or chain refuses the module. The words are
//! walked as the C function walks them, and a module it refuses is refused with the same text.

use crate::words::{OP_SWITCH, switch_words};

const OP_NAME: u32 = 5;
const OP_MEMBER_NAME: u32 = 6;
const OP_ENTRY_POINT: u32 = 15;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_FLOAT: u32 = 22;
const OP_TYPE_VECTOR: u32 = 23;
const OP_TYPE_POINTER: u32 = 32;
const OP_FUNCTION: u32 = 54;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
const OP_DECORATE: u32 = 71;
const OP_MEMBER_DECORATE: u32 = 72;
const OP_CONVERT_S_TO_F: u32 = 111;
const OP_CONVERT_U_TO_F: u32 = 112;
const OP_BITCAST: u32 = 124;
const OP_DECORATE_ID: u32 = 332;
const OP_DECORATE_STRING: u32 = 5632;
const OP_MEMBER_DECORATE_STRING: u32 = 5633;
const DEC_LOCATION: u32 = 30;
const SC_INPUT: u32 = 1;

/// `printf("%#x")`: `0x` before a nonzero value, a bare 0.
fn alt_hex(v: u32) -> String {
    if v == 0 {
        "0".into()
    } else {
        format!("{v:#x}")
    }
}

/// The rewritten module, or why it was refused. Bits 0-15 of `umask` / `smask` are the locations read as uint /
/// int, bits 16-31 those of them converted to float rather than bit-cast.
pub fn vin_retype(w: &[u32], umask: u32, smask: u32) -> Result<Vec<u32>, String> {
    let nw = w.len();
    let cvt = (umask | smask) >> 16;
    let (umask, smask) = (umask & 0xffff, smask & 0xffff);
    if nw < 5 || w[0] != 0x0723_0203 {
        return Err("not SPIR-V".into());
    }
    let bound = w[3] as usize;
    let mut cls = crate::words::table::<u32>(bound).ok_or("out of memory")?; // 0 untouched, 1 uint, 2 int; bit 4 a pointer to a vec4, bit 5 converted
    if (umask | smask) == 0 || (umask & smask) != 0 {
        return Err("no input, or an input both uint and int".into());
    }
    if cvt & !(umask | smask) != 0 {
        return Err(format!(
            "inputs {} converted but not retyped",
            alt_hex(cvt & !(umask | smask))
        ));
    }
    // Pass 1: locations, the types, the Input variables
    let mut loc = Vec::new();
    loc.try_reserve_exact(bound).map_err(|_| "out of memory")?;
    loc.resize(bound, u32::MAX);
    let (mut t_f32, mut t_u32, mut t_i32, mut t_u64, mut t_i64) = (0u32, 0u32, 0u32, 0u32, 0u32);
    let (mut t_v4f, mut t_v4u, mut t_v4i, mut p_in_v4f) = (0u32, 0u32, 0u32, 0u32);
    let mut p_in = [[0u32; 2]; 2]; // [uint/int][scalar/vec4] Input pointers that exist
    let mut first_fn = nw;
    let mut ids = crate::operands::Ids::default();
    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if len == 0 || i + len > nw {
            return Err(format!("bad instruction at word {i}"));
        }
        if op == OP_DECORATE && len >= 4 && w[i + 2] == DEC_LOCATION && (w[i + 1] as usize) < bound
        {
            loc[w[i + 1] as usize] = w[i + 3];
        } else if op == OP_TYPE_FLOAT && len >= 3 && w[i + 2] == 32 {
            t_f32 = w[i + 1];
        } else if op == OP_TYPE_INT && len >= 4 && w[i + 2] == 32 {
            if w[i + 3] != 0 {
                t_i32 = w[i + 1]
            } else {
                t_u32 = w[i + 1]
            }
        } else if op == OP_TYPE_INT && len >= 4 && w[i + 2] == 64 {
            if w[i + 3] != 0 {
                t_i64 = w[i + 1]
            } else {
                t_u64 = w[i + 1]
            }
        } else if op == OP_TYPE_VECTOR && len >= 4 && w[i + 3] == 4 {
            let c = w[i + 2];
            if c == t_f32 && t_f32 != 0 {
                t_v4f = w[i + 1];
            } else if c == t_u32 && t_u32 != 0 {
                t_v4u = w[i + 1];
            } else if c == t_i32 && t_i32 != 0 {
                t_v4i = w[i + 1];
            }
        } else if op == OP_TYPE_POINTER && len >= 4 && w[i + 2] == SC_INPUT {
            let t = w[i + 3];
            if t == t_v4f && t != 0 {
                p_in_v4f = w[i + 1];
            }
            for (c, (ts, tv)) in [(t_u32, t_v4u), (t_i32, t_v4i)].into_iter().enumerate() {
                if t == ts && t != 0 {
                    p_in[c][0] = w[i + 1];
                }
                if t == tv && t != 0 {
                    p_in[c][1] = w[i + 1];
                }
            }
        } else if op == OP_FUNCTION && first_fn == nw {
            first_fn = i;
        }
        i += len;
    }
    if t_f32 == 0 || t_v4f == 0 || p_in_v4f == 0 {
        return Err("no vec4 float input type".into());
    }
    // New ids for the types the module lacks
    let mut nb = w[3];
    let need = [umask != 0, smask != 0];
    let (mut t_s, mut t_v) = ([t_u32, t_i32], [t_v4u, t_v4i]);
    let (mut mk_s, mut mk_v, mut mk_p) = ([0u32; 2], [0u32; 2], [[0u32; 2]; 2]);
    for c in 0..2 {
        if !need[c] {
            continue;
        }
        let mut fresh = || {
            nb += 1;
            nb - 1
        };
        if t_s[c] == 0 {
            let x = fresh();
            (t_s[c], mk_s[c]) = (x, x);
        }
        if t_v[c] == 0 {
            let x = fresh();
            (t_v[c], mk_v[c]) = (x, x);
        }
        for v in 0..2 {
            if p_in[c][v] == 0 {
                let x = fresh();
                (p_in[c][v], mk_p[c][v]) = (x, x);
            }
        }
    }
    // The input variables to retype: Location in a mask, type pointer-to-vec4-float
    let mut moved: Vec<u32> = Vec::new();
    let mut found = 0u32;
    let mut i = 5;
    while i < first_fn {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if op == OP_VARIABLE
            && len >= 4
            && w[i + 3] == SC_INPUT
            && (w[i + 2] as usize) < bound
            && w[i + 1] == p_in_v4f
        {
            let id = w[i + 2];
            let l = loc[id as usize];
            if l < 32 && ((umask | smask) >> l) & 1 != 0 {
                cls[id as usize] = (if (umask >> l) & 1 != 0 { 1 } else { 2 })
                    | 16
                    | if (cvt >> l) & 1 != 0 { 32 } else { 0 };
                if moved.len() < 32 {
                    moved.push(id);
                }
                found |= 1 << l;
            }
        }
        i += len;
    }
    if found != (umask | smask) {
        return Err(format!(
            "inputs {} are not vec4 float Input variables",
            alt_hex((umask | smask) & !found)
        ));
    }
    // Pass 2: copy, retyping: the globals up to the first function minus the moved variables, then the new types and
    // the variables, then the functions
    let mut o = Vec::with_capacity(nw + 64);
    o.extend_from_slice(&w[..5]);
    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        let ins = &w[i..i + len];
        if i == first_fn {
            for c in 0..2 {
                if !need[c] {
                    continue;
                }
                if mk_s[c] != 0 {
                    o.extend_from_slice(&[(4 << 16) | OP_TYPE_INT, mk_s[c], 32, c as u32]);
                }
                if mk_v[c] != 0 {
                    o.extend_from_slice(&[(4 << 16) | OP_TYPE_VECTOR, mk_v[c], t_s[c], 4]);
                }
                if mk_p[c][0] != 0 {
                    o.extend_from_slice(&[
                        (4 << 16) | OP_TYPE_POINTER,
                        mk_p[c][0],
                        SC_INPUT,
                        t_s[c],
                    ]);
                }
                if mk_p[c][1] != 0 {
                    o.extend_from_slice(&[
                        (4 << 16) | OP_TYPE_POINTER,
                        mk_p[c][1],
                        SC_INPUT,
                        t_v[c],
                    ]);
                }
            }
            for &m in &moved {
                let c = (cls[m as usize] & 3) as usize - 1;
                o.extend_from_slice(&[(4 << 16) | OP_VARIABLE, p_in[c][1], m, SC_INPUT]);
            }
        }
        if op == OP_VARIABLE
            && len >= 4
            && (w[i + 2] as usize) < bound
            && cls[w[i + 2] as usize] != 0
            && i < first_fn
        {
            i += len; // re-emitted above
            continue;
        }
        if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
            && len >= 4
            && (w[i + 3] as usize) < bound
            && cls[w[i + 3] as usize] != 0
        {
            let base = cls[w[i + 3] as usize];
            let c = (base & 3) as usize - 1;
            let r = w[i + 2] as usize;
            if r >= bound {
                return Err("bad id".into());
            }
            let vec = len == 4;
            if !vec && len != 5 {
                return Err(format!(
                    "an access chain of {} indexes into a retyped input",
                    len - 4
                ));
            }
            cls[r] = (c as u32 + 1) | if vec { 16 } else { 0 } | (base & 32);
            let at = o.len();
            o.extend_from_slice(ins);
            o[at + 1] = p_in[c][usize::from(vec)];
            i += len;
            continue;
        }
        if op == OP_LOAD && len >= 4 && (w[i + 3] as usize) < bound && cls[w[i + 3] as usize] != 0 {
            let src = cls[w[i + 3] as usize];
            let c = (src & 3) as usize - 1;
            let vec = src & 16 != 0;
            let (ft, r, tmp) = (w[i + 1], w[i + 2], nb);
            nb += 1;
            let at = o.len();
            o.extend_from_slice(ins);
            o[at + 1] = if vec { t_v[c] } else { t_s[c] };
            o[at + 2] = tmp;
            let cop = if src & 32 == 0 {
                OP_BITCAST
            } else if c == 1 {
                OP_CONVERT_S_TO_F
            } else {
                OP_CONVERT_U_TO_F
            };
            o.extend_from_slice(&[(4 << 16) | cop, ft, r, tmp]);
            i += len;
            continue;
        }
        // Any other use of a retyped variable or chain (a call argument, a copy) is refused; debug names, decorations
        // and the entry point's interface are fine, and pure literal operands are not ids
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
            && op != OP_VARIABLE
        {
            let sw = if op == OP_SWITCH && len > 3 {
                switch_words(w, first_fn, w[i + 1], t_u64, t_i64)
            } else {
                1
            };
            if let Some(id) = ids.uses(ins, sw == 2, |_, id| {
                (id as usize) < bound && cls[id as usize] != 0
            }) {
                return Err(format!("opcode {op} uses a retyped input (id {id})"));
            }
        }
        o.extend_from_slice(ins);
        i += len;
    }
    o[3] = nb;
    Ok(o)
}

/// C ABI of [`vin_retype`]. Returns 1 with the rewritten module in `out` and its length in `*out_nw`; 0 when
/// refused, with the reason in `err` (`errn` bytes, NUL-terminated and cut to fit, as `snprintf`); -2 when `out` is
/// null or `out_cap` too small, with the length needed in `*out_nw`; -1 on a null `w` or `out_nw`, or a panic.
///
/// # Safety
/// `w` must point to `nw` readable words, `out` be null or point to `out_cap` writable words, `out_nw` point to a
/// writable `usize`, and `err` be null or point to `errn` writable bytes.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_pso_vin_retype(
    w: *const u32,
    nw: usize,
    umask: u32,
    smask: u32,
    out: *mut u32,
    out_cap: usize,
    out_nw: *mut usize,
    err: *mut core::ffi::c_char,
    errn: usize,
) -> i32 {
    if w.is_null() || out_nw.is_null() {
        return -1;
    }
    // SAFETY: non-null, and `nw` readable words per contract.
    let words = unsafe { core::slice::from_raw_parts(w, nw) };
    match std::panic::catch_unwind(|| vin_retype(words, umask, smask)) {
        Ok(Ok(o)) => {
            // SAFETY: `out_nw` is non-null and writable per contract.
            unsafe { *out_nw = o.len() };
            if out.is_null() || o.len() > out_cap {
                return -2;
            }
            // SAFETY: `out` has room for `out_cap` >= `o.len()` words and does not overlap `o`.
            unsafe { core::ptr::copy_nonoverlapping(o.as_ptr(), out, o.len()) };
            1
        }
        Ok(Err(why)) => {
            if !err.is_null() && errn > 0 {
                let n = why.len().min(errn - 1);
                // SAFETY: `err` has room for `errn` > `n` bytes.
                unsafe {
                    core::ptr::copy_nonoverlapping(why.as_ptr(), err.cast::<u8>(), n);
                    *err.add(n) = 0;
                }
            }
            0
        }
        Err(_) => -1,
    }
}
