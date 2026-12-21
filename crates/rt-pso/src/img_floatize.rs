// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Retype integer storage images bound to float textures (`vka_spv_img_floatize` in
//! `engine/gfx/vk_android/vka_spvpatch.c`).

use core::ffi::c_char;

use crate::replay::{c_words, put_text, to_c};

const OP_NAME: u32 = 5;
const OP_MEMBER_NAME: u32 = 6;
const OP_EXT_INST_IMPORT: u32 = 11;
const OP_EXT_INST: u32 = 12;
const OP_ENTRY_POINT: u32 = 15;
const OP_CAPABILITY: u32 = 17;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_FLOAT: u32 = 22;
const OP_TYPE_VECTOR: u32 = 23;
const OP_TYPE_IMAGE: u32 = 25;
const OP_TYPE_POINTER: u32 = 32;
const OP_FUNCTION: u32 = 54;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_STORE: u32 = 62;
const OP_DECORATE: u32 = 71;
const OP_MEMBER_DECORATE: u32 = 72;
const OP_VECTOR_SHUFFLE: u32 = 79;
const OP_COMPOSITE_CONSTRUCT: u32 = 80;
const OP_COMPOSITE_EXTRACT: u32 = 81;
const OP_COPY_OBJECT: u32 = 83;
const OP_IMAGE_READ: u32 = 98;
const OP_IMAGE_WRITE: u32 = 99;
const OP_IMAGE_QUERY_SIZE_LOD: u32 = 103;
const OP_IMAGE_QUERY_SIZE: u32 = 104;
const OP_BITCAST: u32 = 124;
const OP_DECORATE_ID: u32 = 332;
const OP_DECORATE_STRING: u32 = 5632;
const OP_MEMBER_DECORATE_STRING: u32 = 5633;

const SC_UNIFORM_CONSTANT: u32 = 0;
const DEC_BINDING: u32 = 33;
const DEC_DESCRIPTOR_SET: u32 = 34;

const CAP_READ_NO_FMT: u32 = 55;
const CAP_WRITE_NO_FMT: u32 = 56;
const GLSL_PACK_HALF_2X16: u32 = 58;
const GLSL_UNPACK_HALF_2X16: u32 = 62;

const FMT_UNKNOWN: u32 = 0;
const FMT_R32I: u32 = 24;
const FMT_RG32I: u32 = 25;
const FMT_R32UI: u32 = 33;
const FMT_RG32UI: u32 = 35;

const MAX_IMG: usize = 16;
const MAX_V: usize = 16;

fn alt_hex_u64(v: u64) -> String {
    if v == 0 {
        "0".into()
    } else {
        format!("{v:#x}")
    }
}

fn is_glsl_std_450(words: &[u32]) -> bool {
    words.len() >= 4
        && words[0] == 0x4c53_4c47
        && words[1] == 0x6474_732e
        && words[2] == 0x3035_342e
        && (words[3] & 0xff) == 0
}

fn alloc_id(nb: &mut u32) -> Result<u32, String> {
    let id = *nb;
    *nb = nb.checked_add(1).ok_or("id bound overflow")?;
    Ok(id)
}

#[derive(Clone, Copy, Default)]
struct FloatizeVar {
    var: u32,
    k: usize,
    raw: u32,
}

/// Retype integer storage images at set 0, bindings `base + n` (`n` in `fmask`), to float images
/// of unknown format. Raw half-float bindings in `h4mask` (RGBA16F over RG32UI/RG32I) and
/// `h2mask` (RG16F over R32UI/R32I) pack and unpack halves through `GLSL.std.450`.
pub fn img_floatize(
    w: &[u32],
    base: u32,
    fmask: u64,
    h4mask: u64,
    h2mask: u64,
) -> Result<Option<Vec<u32>>, String> {
    let nw = w.len();
    if nw < 5 || w[0] != 0x0723_0203 {
        return Err("not SPIR-V".into());
    }
    let bound = w[3];
    if fmask == 0 {
        return Err("no image".into());
    }
    let bound_len = bound as usize;
    let mut bind = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut set = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut ptee = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut rt = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut mode = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut vec_of = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    bind.fill(u32::MAX);
    set.fill(u32::MAX);

    let mut img_id = [0u32; MAX_IMG];
    let mut img_f = [[0u32; 7]; MAX_IMG];
    let mut nimg = 0usize;
    let (mut t_f32, mut t_u32, mut t_i32, mut glsl) = (0u32, 0u32, 0u32, 0u32);
    let mut t_fv = [0u32; 5];
    let mut t_uv = [0u32; 5];
    let (mut cap_r, mut cap_w) = (false, false);
    let mut first_fn = nw;

    // Pass 1: capabilities, imports, decorations, types, and function result types.
    let mut i = 5;
    while i < nw {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > nw - i {
            return Err(format!("bad instruction at word {i}"));
        }
        let ins = &w[i..i + len];
        if op == OP_CAPABILITY && len == 2 {
            if ins[1] == CAP_READ_NO_FMT {
                cap_r = true;
            }
            if ins[1] == CAP_WRITE_NO_FMT {
                cap_w = true;
            }
        } else if op == OP_EXT_INST_IMPORT && len >= 6 && is_glsl_std_450(&ins[2..]) {
            glsl = ins[1];
        } else if op == OP_DECORATE && len >= 4 && ins[1] < bound {
            if ins[2] == DEC_BINDING {
                bind[ins[1] as usize] = ins[3];
            } else if ins[2] == DEC_DESCRIPTOR_SET {
                set[ins[1] as usize] = ins[3];
            }
        } else if op == OP_TYPE_FLOAT && len >= 3 && ins[2] == 32 {
            t_f32 = ins[1];
        } else if op == OP_TYPE_INT && len >= 4 && ins[2] == 32 {
            if ins[3] != 0 {
                t_i32 = ins[1];
            } else {
                t_u32 = ins[1];
            }
        } else if op == OP_TYPE_VECTOR && len >= 4 && (2..=4).contains(&ins[3]) && ins[1] < bound {
            let comps = ins[3] as usize;
            if ins[2] == t_f32 && t_f32 != 0 {
                t_fv[comps] = ins[1];
            }
            if ins[2] == t_u32 && t_u32 != 0 {
                t_uv[comps] = ins[1];
            }
            vec_of[ins[1] as usize] = ins[3];
        } else if op == OP_TYPE_IMAGE && len >= 9 && ins[1] < bound {
            if nimg == MAX_IMG {
                return Err(format!("more than {MAX_IMG} image types"));
            }
            img_id[nimg] = ins[1];
            img_f[nimg].copy_from_slice(&ins[2..9]);
            nimg += 1;
        } else if op == OP_TYPE_POINTER
            && len >= 4
            && ins[2] == SC_UNIFORM_CONSTANT
            && ins[1] < bound
        {
            ptee[ins[1] as usize] = ins[3];
        } else if op == OP_FUNCTION && first_fn == nw {
            first_fn = i;
        }
        if i >= first_fn
            && len >= 3
            && ins[1] < bound
            && ins[2] < bound
            && op != OP_STORE
            && op != OP_IMAGE_WRITE
            && op != OP_NAME
            && op != OP_FUNCTION
            && op != OP_DECORATE
        {
            rt[ins[2] as usize] = ins[1];
        }
        i += len;
    }

    if t_f32 == 0 || t_u32 == 0 {
        return Err("no 32-bit float or uint type".into());
    }
    t_fv[1] = t_f32;
    t_uv[1] = t_u32;

    // Collect target variables at set 0, binding base + n for bits in fmask.
    let mut fz = [FloatizeVar::default(); MAX_V];
    let mut nv = 0usize;
    let mut found = 0u64;
    let mut need_glsl = false;
    let mut i = 5;
    while i < first_fn {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        let ins = &w[i..i + len];
        if op == OP_VARIABLE
            && len >= 4
            && ins[3] == SC_UNIFORM_CONSTANT
            && ins[2] < bound
            && ins[1] < bound
        {
            let id = ins[2];
            let b = bind[id as usize];
            if set[id as usize] == 0 && b >= base && b - base < 64 && ((fmask >> (b - base)) & 1) != 0
            {
                let pt = ptee[ins[1] as usize];
                let Some(k) = (0..nimg).find(|&idx| img_id[idx] == pt) else {
                    return Err(format!("binding {b} is not an image"));
                };
                let f = &img_f[k];
                if (f[0] != t_u32 && (f[0] != t_i32 || t_i32 == 0))
                    || f[3] != 0
                    || f[4] != 0
                    || f[5] != 2
                {
                    return Err(format!(
                        "binding {b} is not a non-arrayed integer storage image"
                    ));
                }
                if nv == MAX_V {
                    return Err("too many images".into());
                }
                let n = b - base;
                let raw = if ((h4mask >> n) & 1) != 0 && (f[6] == FMT_RG32UI || f[6] == FMT_RG32I) {
                    2
                } else if ((h2mask >> n) & 1) != 0 && (f[6] == FMT_R32UI || f[6] == FMT_R32I) {
                    1
                } else {
                    0
                };
                if raw != 0 {
                    need_glsl = true;
                }
                fz[nv] = FloatizeVar { var: id, k, raw };
                mode[id as usize] = nv as u32 + 1;
                nv += 1;
                found |= 1u64 << n;
            }
        }
        i += len;
    }

    if found != fmask {
        return Err(format!(
            "bindings {} are not image variables",
            alt_hex_u64(fmask & !found)
        ));
    }
    if need_glsl && glsl == 0 {
        return Err("no GLSL.std.450 import for the half packing".into());
    }

    // Allocate missing vector types, float unknown-format image twins, and pointers.
    let mut nb = bound;
    let mut mk_fv = [0u32; 5];
    let mut mk_uv2 = 0u32;
    for comps in [2usize, 4usize] {
        if t_fv[comps] == 0 {
            let id = alloc_id(&mut nb)?;
            t_fv[comps] = id;
            mk_fv[comps] = id;
        }
    }
    if t_uv[2] == 0 {
        let id = alloc_id(&mut nb)?;
        t_uv[2] = id;
        mk_uv2 = id;
    }

    let mut twin = [0u32; MAX_IMG];
    let mut mk_twin = [0u32; MAX_IMG];
    let mut ptwin = [0u32; MAX_IMG];
    let mut mk_ptwin = [0u32; MAX_IMG];
    for v in &fz[..nv] {
        let k = v.k;
        if twin[k] != 0 {
            continue;
        }
        for j in 0..nimg {
            if img_f[j][0] == t_f32 && img_f[j][1..6] == img_f[k][1..6] && img_f[j][6] == FMT_UNKNOWN
            {
                twin[k] = img_id[j];
            }
        }
        for j in 0..nimg {
            if twin[k] != 0 {
                break;
            }
            if j != k && mk_twin[j] != 0 && img_f[j][1..6] == img_f[k][1..6] {
                twin[k] = twin[j];
                ptwin[k] = ptwin[j];
            }
        }
        if twin[k] == 0 {
            let id = alloc_id(&mut nb)?;
            twin[k] = id;
            mk_twin[k] = id;
        }
        if ptwin[k] == 0 && twin[k] < bound {
            for (p, &pt) in ptee.iter().enumerate() {
                if pt == twin[k] {
                    ptwin[k] = p as u32;
                    break;
                }
            }
        }
        if ptwin[k] == 0 {
            let id = alloc_id(&mut nb)?;
            ptwin[k] = id;
            mk_ptwin[k] = id;
        }
    }

    // Pass 2: emit rewritten module.
    let mut o = Vec::new();
    o.try_reserve_exact(nw.saturating_add(128))
        .map_err(|_| "out of memory")?;
    o.extend_from_slice(&w[..5]);
    if !cap_r {
        o.extend_from_slice(&[(2 << 16) | OP_CAPABILITY, CAP_READ_NO_FMT]);
    }
    if !cap_w {
        o.extend_from_slice(&[(2 << 16) | OP_CAPABILITY, CAP_WRITE_NO_FMT]);
    }

    let mut i = 5;
    while i < nw {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        let ins = &w[i..i + len];

        if i == first_fn {
            for comps in [2usize, 4usize] {
                if mk_fv[comps] != 0 {
                    o.extend_from_slice(&[
                        (4 << 16) | OP_TYPE_VECTOR,
                        mk_fv[comps],
                        t_f32,
                        comps as u32,
                    ]);
                }
            }
            if mk_uv2 != 0 {
                o.extend_from_slice(&[(4 << 16) | OP_TYPE_VECTOR, mk_uv2, t_u32, 2]);
            }
            for k in 0..nimg {
                if mk_twin[k] != 0 {
                    o.extend_from_slice(&[
                        (9 << 16) | OP_TYPE_IMAGE,
                        mk_twin[k],
                        t_f32,
                        img_f[k][1],
                        img_f[k][2],
                        img_f[k][3],
                        img_f[k][4],
                        img_f[k][5],
                        FMT_UNKNOWN,
                    ]);
                }
                if mk_ptwin[k] != 0 {
                    o.extend_from_slice(&[
                        (4 << 16) | OP_TYPE_POINTER,
                        mk_ptwin[k],
                        SC_UNIFORM_CONSTANT,
                        twin[k],
                    ]);
                }
            }
            for v in &fz[..nv] {
                o.extend_from_slice(&[
                    (4 << 16) | OP_VARIABLE,
                    ptwin[v.k],
                    v.var,
                    SC_UNIFORM_CONSTANT,
                ]);
            }
        }

        if op == OP_VARIABLE && len >= 4 && ins[2] < bound && mode[ins[2] as usize] != 0 && i < first_fn
        {
            i += len;
            continue;
        }
        if (op == OP_LOAD || op == OP_COPY_OBJECT)
            && len == 4
            && ins[3] < bound
            && mode[ins[3] as usize] != 0
            && ins[2] < bound
        {
            let v = (mode[ins[3] as usize] - 1) as usize;
            mode[ins[2] as usize] = v as u32 + 1;
            let at = o.len();
            o.extend_from_slice(ins);
            o[at + 1] = twin[fz[v].k];
            i += len;
            continue;
        }
        if op == OP_IMAGE_READ
            && len >= 5
            && ins[3] < bound
            && mode[ins[3] as usize] != 0
            && i >= first_fn
        {
            let v = (mode[ins[3] as usize] - 1) as usize;
            let (ty, r) = (ins[1], ins[2]);
            let n = if ty < bound {
                let vo = vec_of[ty as usize];
                if vo != 0 {
                    vo as usize
                } else if ty == t_u32 || (ty == t_i32 && t_i32 != 0) {
                    1
                } else {
                    0
                }
            } else {
                0
            };
            if n == 0 || n > 4 || t_uv[n] == 0 {
                return Err(format!(
                    "a read of image binding {} into type {ty}",
                    bind[fz[v].var as usize]
                ));
            }
            let tmp = alloc_id(&mut nb)?;
            let at = o.len();
            o.extend_from_slice(ins);
            o[at + 1] = t_fv[4];
            o[at + 2] = tmp;

            let bits = if fz[v].raw != 0 {
                let a = alloc_id(&mut nb)?;
                let lo = alloc_id(&mut nb)?;
                let mut hi = lo;
                o.extend_from_slice(&[
                    (7 << 16) | OP_VECTOR_SHUFFLE,
                    t_fv[2],
                    a,
                    tmp,
                    tmp,
                    0,
                    1,
                    (6 << 16) | OP_EXT_INST,
                    t_u32,
                    lo,
                    glsl,
                    GLSL_PACK_HALF_2X16,
                    a,
                ]);
                if fz[v].raw == 2 {
                    let c = alloc_id(&mut nb)?;
                    hi = alloc_id(&mut nb)?;
                    o.extend_from_slice(&[
                        (7 << 16) | OP_VECTOR_SHUFFLE,
                        t_fv[2],
                        c,
                        tmp,
                        tmp,
                        2,
                        3,
                        (6 << 16) | OP_EXT_INST,
                        t_u32,
                        hi,
                        glsl,
                        GLSL_PACK_HALF_2X16,
                        c,
                    ]);
                }
                if n == 1 {
                    lo
                } else {
                    let bits = alloc_id(&mut nb)?;
                    let comps = [lo, hi, lo, hi];
                    o.push(((3 + n as u32) << 16) | OP_COMPOSITE_CONSTRUCT);
                    o.push(t_uv[n]);
                    o.push(bits);
                    o.extend_from_slice(&comps[..n]);
                    bits
                }
            } else if n == 4 {
                let bits = alloc_id(&mut nb)?;
                o.extend_from_slice(&[(4 << 16) | OP_BITCAST, t_uv[4], bits, tmp]);
                bits
            } else {
                let part = alloc_id(&mut nb)?;
                let bits = alloc_id(&mut nb)?;
                if n == 1 {
                    o.extend_from_slice(&[(5 << 16) | OP_COMPOSITE_EXTRACT, t_f32, part, tmp, 0]);
                } else {
                    if t_fv[n] == 0 {
                        return Err(format!("no float vector of {n}"));
                    }
                    o.push(((5 + n as u32) << 16) | OP_VECTOR_SHUFFLE);
                    o.push(t_fv[n]);
                    o.push(part);
                    o.push(tmp);
                    o.push(tmp);
                    for lane in 0..n as u32 {
                        o.push(lane);
                    }
                }
                o.extend_from_slice(&[(4 << 16) | OP_BITCAST, t_uv[n], bits, part]);
                bits
            };
            let zop = if ty == t_uv[n] {
                OP_COPY_OBJECT
            } else {
                OP_BITCAST
            };
            o.extend_from_slice(&[(4 << 16) | zop, ty, r, bits]);
            i += len;
            continue;
        }
        if op == OP_IMAGE_WRITE
            && len >= 4
            && ins[1] < bound
            && mode[ins[1] as usize] != 0
            && i >= first_fn
        {
            let v = (mode[ins[1] as usize] - 1) as usize;
            let tx = ins[3];
            let ty = if tx < bound { rt[tx as usize] } else { 0 };
            let n = if ty != 0 && ty < bound {
                let vo = vec_of[ty as usize];
                if vo != 0 {
                    vo as usize
                } else {
                    1
                }
            } else {
                0
            };
            let fv = alloc_id(&mut nb)?;
            if fz[v].raw == 2 && (2..=4).contains(&n) && t_uv[n] != 0 {
                let u = alloc_id(&mut nb)?;
                let lo = alloc_id(&mut nb)?;
                let hi = alloc_id(&mut nb)?;
                let a = alloc_id(&mut nb)?;
                let c = alloc_id(&mut nb)?;
                o.extend_from_slice(&[
                    (4 << 16) | OP_BITCAST,
                    t_uv[n],
                    u,
                    tx,
                    (5 << 16) | OP_COMPOSITE_EXTRACT,
                    t_u32,
                    lo,
                    u,
                    0,
                    (5 << 16) | OP_COMPOSITE_EXTRACT,
                    t_u32,
                    hi,
                    u,
                    1,
                    (6 << 16) | OP_EXT_INST,
                    t_fv[2],
                    a,
                    glsl,
                    GLSL_UNPACK_HALF_2X16,
                    lo,
                    (6 << 16) | OP_EXT_INST,
                    t_fv[2],
                    c,
                    glsl,
                    GLSL_UNPACK_HALF_2X16,
                    hi,
                    (9 << 16) | OP_VECTOR_SHUFFLE,
                    t_fv[4],
                    fv,
                    a,
                    c,
                    0,
                    1,
                    2,
                    3,
                ]);
            } else if fz[v].raw == 0 && n == 4 {
                o.extend_from_slice(&[(4 << 16) | OP_BITCAST, t_fv[4], fv, tx]);
            } else {
                return Err(format!(
                    "a write of {n} lanes into image binding {}",
                    bind[fz[v].var as usize]
                ));
            }
            let at = o.len();
            o.extend_from_slice(ins);
            o[at + 3] = fv;
            i += len;
            continue;
        }

        let query = op == OP_IMAGE_QUERY_SIZE || op == OP_IMAGE_QUERY_SIZE_LOD;
        if !query
            && !matches!(
                op,
                OP_NAME
                    | OP_MEMBER_NAME
                    | OP_ENTRY_POINT
                    | OP_DECORATE
                    | OP_MEMBER_DECORATE
                    | OP_DECORATE_ID
                    | OP_DECORATE_STRING
                    | OP_MEMBER_DECORATE_STRING
            )
            && i >= first_fn
        {
            for (k, &id) in ins.iter().enumerate().skip(1) {
                if !(op == OP_EXT_INST && k == 4) && id < bound && mode[id as usize] != 0 {
                    return Err(format!("opcode {op} uses a retyped image (id {id})"));
                }
            }
        }
        o.extend_from_slice(ins);
        i += len;
    }

    o[3] = nb;
    Ok(Some(o))
}

/// C ABI of [`img_floatize`]. Returns a `malloc`'d module (release with `free`), or null.
///
/// # Safety
/// `w` must be null or point to `nw` readable words. Non-null outputs must be writable for their
/// stated sizes.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_pso_img_floatize_alloc(
    w: *const u32,
    nw: usize,
    base: u32,
    fmask: u64,
    h4mask: u64,
    h2mask: u64,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    // SAFETY: per contract.
    unsafe {
        put_text(err, errn, "");
        let words = c_words(w, nw);
        match std::panic::catch_unwind(|| img_floatize(words, base, fmask, h4mask, h2mask)) {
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
