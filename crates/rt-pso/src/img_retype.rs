// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Float images and textures retyped to integer sampled types
//! (`vka_spv_img_retype` in `engine/gfx/vk_android/vka_spvpatch.c`).
//!
//! When a shader declares formatted unknown-format float storage images or
//! non-depth float textures at set 0 bindings `base + n` (with `n` in `umask`
//! or `smask`) and the pipeline binds integer texture views there, Vulkan
//! leaves the mismatch undefined. This pass retypes those variables to uint or
//! int image types and inserts `OpBitcast` around texel reads and writes so the
//! raw 32-bit register bits pass through unchanged.

use core::ffi::c_char;

use crate::replay::{c_words, put_text, to_c};

const SPV_MAGIC: u32 = 0x0723_0203;

const OP_UNDEF: u32 = 1;
const OP_NAME: u32 = 5;
const OP_MEMBER_NAME: u32 = 6;
const OP_EXT_INST: u32 = 12;
const OP_ENTRY_POINT: u32 = 15;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_FLOAT: u32 = 22;
const OP_TYPE_VECTOR: u32 = 23;
const OP_TYPE_IMAGE: u32 = 25;
const OP_TYPE_SAMPLED_IMAGE: u32 = 27;
const OP_TYPE_POINTER: u32 = 32;
const OP_CONSTANT: u32 = 43;
const OP_CONSTANT_COMPOSITE: u32 = 44;
const OP_CONSTANT_NULL: u32 = 46;
const OP_FUNCTION: u32 = 54;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_STORE: u32 = 62;
const OP_DECORATE: u32 = 71;
const OP_MEMBER_DECORATE: u32 = 72;
const OP_COPY_OBJECT: u32 = 83;
const OP_SAMPLED_IMAGE: u32 = 86;
const OP_IMAGE_SAMPLE_IMPLICIT_LOD: u32 = 87;
const OP_IMAGE_SAMPLE_EXPLICIT_LOD: u32 = 88;
const OP_IMAGE_SAMPLE_PROJ_IMPLICIT_LOD: u32 = 91;
const OP_IMAGE_SAMPLE_PROJ_EXPLICIT_LOD: u32 = 92;
const OP_IMAGE_FETCH: u32 = 95;
const OP_IMAGE_GATHER: u32 = 96;
const OP_IMAGE_READ: u32 = 98;
const OP_IMAGE_WRITE: u32 = 99;
const OP_IMAGE: u32 = 100;
const OP_IMAGE_QUERY_SIZE_LOD: u32 = 103;
const OP_IMAGE_QUERY_SIZE: u32 = 104;
const OP_IMAGE_QUERY_LOD: u32 = 105;
const OP_IMAGE_QUERY_LEVELS: u32 = 106;
const OP_IMAGE_QUERY_SAMPLES: u32 = 107;
const OP_BITCAST: u32 = 124;
const OP_DECORATE_ID: u32 = 332;
const OP_DECORATE_STRING: u32 = 5632;
const OP_MEMBER_DECORATE_STRING: u32 = 5633;

const DEC_BINDING: u32 = 33;
const DEC_DESCRIPTOR_SET: u32 = 34;
const SC_UNIFORM_CONSTANT: u32 = 0;

const MAX_IMG: usize = 16;
const MAX_V: usize = 64;

fn texel_read_op(op: u32) -> bool {
    matches!(
        op,
        OP_IMAGE_SAMPLE_IMPLICIT_LOD
            | OP_IMAGE_SAMPLE_EXPLICIT_LOD
            | OP_IMAGE_SAMPLE_PROJ_IMPLICIT_LOD
            | OP_IMAGE_SAMPLE_PROJ_EXPLICIT_LOD
            | OP_IMAGE_FETCH
            | OP_IMAGE_GATHER
            | OP_IMAGE_READ
    )
}

/// `printf("%#llx")`: `0x` before a nonzero value, a bare `0`.
fn alt_hex_u64(v: u64) -> String {
    if v == 0 {
        "0".into()
    } else {
        format!("{v:#x}")
    }
}

/// Retypes float storage images and non-depth float textures at set 0 bindings `base + n`
/// (`n` in `umask` for uint, `smask` for int) with `OpBitcast` around texel reads and writes.
/// Returns `Ok(Some(words))` when rewritten or `Err(reason)` when refused.
pub fn img_retype(
    w: &[u32],
    base: u32,
    umask: u64,
    smask: u64,
) -> Result<Option<Vec<u32>>, String> {
    let nw = w.len();
    if nw < 5 || w[0] != SPV_MAGIC {
        return Err("not SPIR-V".into());
    }
    if (umask | smask) == 0 || (umask & smask) != 0 {
        return Err("no image, or an image both uint and int".into());
    }
    let bound = w[3] as usize;
    // cls[id]: 1 uint / 2 int; bit 4 marks a retyped variable (else loaded image); bit 5 marks sampled image.
    let mut cls = crate::words::table::<u32>(bound).ok_or("out of memory")?;
    let mut bind = crate::words::table::<u32>(bound).ok_or("out of memory")?;
    bind.fill(u32::MAX);
    let mut set = crate::words::table::<u32>(bound).ok_or("out of memory")?;
    set.fill(u32::MAX);
    let mut ty = crate::words::table::<u32>(bound).ok_or("out of memory")?;
    let mut rt = crate::words::table::<u32>(bound).ok_or("out of memory")?;
    let mut ptee = crate::words::table::<u32>(bound).ok_or("out of memory")?;
    let mut si_of = crate::words::table::<u32>(bound).ok_or("out of memory")?;
    let mut limg = crate::words::table::<u32>(bound).ok_or("out of memory")?;

    let mut img = [[0u32; 8]; MAX_IMG];
    let mut img_id = [0u32; MAX_IMG];
    let mut nimg = 0usize;

    let mut t_f32 = 0u32;
    let mut t_int = [0u32; 2];
    let mut t_ivec = [[0u32; 5]; 2];
    let mut first_fn = nw;

    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if len == 0 || len > nw - i {
            return Err(format!("bad instruction at word {i}"));
        }
        if op == OP_DECORATE && len >= 4 && (w[i + 1] as usize) < bound {
            if w[i + 2] == DEC_BINDING {
                bind[w[i + 1] as usize] = w[i + 3];
            } else if w[i + 2] == DEC_DESCRIPTOR_SET {
                set[w[i + 1] as usize] = w[i + 3];
            }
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
        } else if op == OP_TYPE_IMAGE && len >= 9 && (w[i + 1] as usize) < bound {
            if nimg == MAX_IMG {
                return Err(format!("more than {MAX_IMG} image types"));
            }
            img_id[nimg] = w[i + 1];
            img[nimg][..7].copy_from_slice(&w[i + 2..i + 9]);
            img[nimg][7] = 0;
            nimg += 1;
        } else if op == OP_TYPE_SAMPLED_IMAGE && len >= 3 && (w[i + 1] as usize) < bound {
            si_of[w[i + 1] as usize] = w[i + 2];
        } else if op == OP_TYPE_POINTER
            && len >= 4
            && w[i + 2] == SC_UNIFORM_CONSTANT
            && (w[i + 1] as usize) < bound
        {
            ptee[w[i + 1] as usize] = w[i + 3];
        } else if op == OP_FUNCTION && first_fn == nw {
            first_fn = i;
        }

        if (i >= first_fn
            || matches!(
                op,
                OP_CONSTANT | OP_CONSTANT_COMPOSITE | OP_CONSTANT_NULL | OP_UNDEF
            ))
            && len >= 3
            && (w[i + 1] as usize) < bound
            && (w[i + 2] as usize) < bound
            && !matches!(
                op,
                OP_STORE | OP_IMAGE_WRITE | OP_DECORATE | OP_NAME | OP_FUNCTION
            )
        {
            rt[w[i + 2] as usize] = w[i + 1];
        }
        i += len;
    }
    for c in 0..2 {
        t_ivec[c][1] = t_int[c];
    }

    let mut vid = [0u32; MAX_V];
    let mut vimg = [0usize; MAX_V];
    let mut nv = 0usize;
    let mut found = 0u64;

    let mut i = 5;
    while i < first_fn {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if op == OP_VARIABLE
            && len >= 4
            && w[i + 3] == SC_UNIFORM_CONSTANT
            && (w[i + 1] as usize) < bound
            && (w[i + 2] as usize) < bound
        {
            let id = w[i + 2];
            let b = bind[id as usize];
            if set[id as usize] == 0
                && b != u32::MAX
                && b >= base
                && b - base < 64
                && ((umask | smask) >> (b - base)) & 1 != 0
            {
                let mut pt = ptee[w[i + 1] as usize];
                let mut comb = false;
                if pt != 0 && (pt as usize) < bound && si_of[pt as usize] != 0 {
                    pt = si_of[pt as usize];
                    comb = true;
                }
                let Some(k) = img_id[..nimg].iter().position(|&iid| iid == pt) else {
                    return Err(format!("binding {b} is not an image (or an array of them)"));
                };
                // sampled type, dim, depth, arrayed, ms, sampled, format
                let f = &img[k];
                let storage = f[5] == 2 && f[6] == 0 && !comb;
                let sampled = f[5] == 1 && f[2] != 1;
                if f[0] != t_f32 || !(storage || sampled) {
                    return Err(format!(
                        "binding {b} is not a float storage image of unknown format or a float texture"
                    ));
                }
                if nv == MAX_V {
                    return Err("too many images".into());
                }
                let c = usize::from((umask >> (b - base)) & 1 == 0);
                cls[id as usize] = (c as u32 + 1) | 16 | if comb { 32 } else { 0 };
                vid[nv] = id;
                vimg[nv] = k;
                nv += 1;
                found |= 1u64 << (b - base);
            }
        }
        i += len;
    }
    if found != (umask | smask) {
        return Err(format!(
            "bindings {} are not image or texture variables",
            alt_hex_u64((umask | smask) & !found)
        ));
    }

    let mut nb = w[3];
    let mut fresh = || -> Result<u32, String> {
        let id = nb;
        nb = nb.checked_add(1).ok_or("out of memory")?;
        Ok(id)
    };
    let mut mk_t = [[0u32; 5]; 2];
    let mut need = [false; 2];
    for &id in &vid[..nv] {
        need[(cls[id as usize] & 3) as usize - 1] = true;
    }
    for c in 0..2 {
        if !need[c] {
            continue;
        }
        for n in 1..=4 {
            if t_ivec[c][n] == 0 {
                let id = fresh()?;
                t_ivec[c][n] = id;
                mk_t[c][n] = id;
            }
        }
    }

    let mut twin = [[0u32; 2]; MAX_IMG];
    let mut mk_twin = [[0u32; 2]; MAX_IMG];
    let mut ptwin = [[0u32; 2]; MAX_IMG];
    let mut mk_ptwin = [[0u32; 2]; MAX_IMG];
    let mut stwin = [[0u32; 2]; MAX_IMG];
    let mut mk_stwin = [[0u32; 2]; MAX_IMG];
    let mut pstwin = [[0u32; 2]; MAX_IMG];
    let mut mk_pstwin = [[0u32; 2]; MAX_IMG];

    for k in 0..nv {
        let flags = cls[vid[k] as usize];
        let c = (flags & 3) as usize - 1;
        let m = vimg[k];
        let comb = flags & 32 != 0;
        if twin[m][c] == 0 {
            for j in 0..nimg {
                if img[j][0] == t_int[c] && t_int[c] != 0 && img[j][1..7] == img[m][1..7] {
                    twin[m][c] = img_id[j];
                    break;
                }
            }
            if twin[m][c] == 0 {
                let id = fresh()?;
                twin[m][c] = id;
                mk_twin[m][c] = id;
            }
            if img[m][5] == 1 {
                if mk_twin[m][c] == 0 && twin[m][c] != 0 {
                    for (x, &img_t) in si_of.iter().enumerate() {
                        if img_t == twin[m][c] {
                            stwin[m][c] = x as u32;
                            break;
                        }
                    }
                }
                if stwin[m][c] == 0 {
                    let id = fresh()?;
                    stwin[m][c] = id;
                    mk_stwin[m][c] = id;
                }
            }
        }
        let pointee = if comb { stwin[m][c] } else { twin[m][c] };
        let (pt_slot, mk_slot) = if comb {
            (&mut pstwin[m][c], &mut mk_pstwin[m][c])
        } else {
            (&mut ptwin[m][c], &mut mk_ptwin[m][c])
        };
        if *pt_slot != 0 {
            continue;
        }
        if pointee != 0 && (pointee as usize) < bound {
            for (p, &pt_ty) in ptee.iter().enumerate() {
                if pt_ty == pointee {
                    *pt_slot = p as u32;
                    break;
                }
            }
        }
        if *pt_slot == 0 {
            let id = fresh()?;
            *pt_slot = id;
            *mk_slot = id;
        }
    }

    let mut o = Vec::new();
    o.try_reserve_exact(nw + 128).map_err(|_| "out of memory")?;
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
            }
            for m in 0..nimg {
                for c in 0..2 {
                    if mk_twin[m][c] != 0 {
                        o.push((9 << 16) | OP_TYPE_IMAGE);
                        o.push(mk_twin[m][c]);
                        o.push(t_ivec[c][1]);
                        o.extend_from_slice(&img[m][1..7]);
                    }
                    if mk_stwin[m][c] != 0 {
                        o.extend_from_slice(&[
                            (3 << 16) | OP_TYPE_SAMPLED_IMAGE,
                            mk_stwin[m][c],
                            twin[m][c],
                        ]);
                    }
                    if mk_ptwin[m][c] != 0 {
                        o.extend_from_slice(&[
                            (4 << 16) | OP_TYPE_POINTER,
                            mk_ptwin[m][c],
                            SC_UNIFORM_CONSTANT,
                            twin[m][c],
                        ]);
                    }
                    if mk_pstwin[m][c] != 0 {
                        o.extend_from_slice(&[
                            (4 << 16) | OP_TYPE_POINTER,
                            mk_pstwin[m][c],
                            SC_UNIFORM_CONSTANT,
                            stwin[m][c],
                        ]);
                    }
                }
            }
            for k in 0..nv {
                let id = vid[k];
                let flags = cls[id as usize];
                let c = (flags & 3) as usize - 1;
                let ptr_ty = if flags & 32 != 0 {
                    pstwin[vimg[k]][c]
                } else {
                    ptwin[vimg[k]][c]
                };
                o.extend_from_slice(&[(4 << 16) | OP_VARIABLE, ptr_ty, id, SC_UNIFORM_CONSTANT]);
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
        if op == OP_LOAD
            && len >= 4
            && (ins[3] as usize) < bound
            && (cls[ins[3] as usize] & 16) != 0
            && (ins[2] as usize) < bound
        {
            let v = ins[3];
            let flags = cls[v as usize];
            let c = (flags & 3) as usize - 1;
            let Some(k) = vid[..nv].iter().position(|&id| id == v) else {
                return Err("bad id".into());
            };
            cls[ins[2] as usize] = (c as u32 + 1) | (flags & 32);
            limg[ins[2] as usize] = vimg[k] as u32 + 1;
            let at = o.len();
            o.extend_from_slice(ins);
            o[at + 1] = if flags & 32 != 0 {
                stwin[vimg[k]][c]
            } else {
                twin[vimg[k]][c]
            };
            i += len;
            continue;
        }
        // A copy of a loaded image keeps the twin type as well.
        if op == OP_COPY_OBJECT
            && len == 4
            && (ins[3] as usize) < bound
            && cls[ins[3] as usize] != 0
            && (cls[ins[3] as usize] & 16) == 0
            && limg[ins[3] as usize] != 0
            && (ins[2] as usize) < bound
        {
            let x3 = ins[3] as usize;
            let flags = cls[x3];
            let c = (flags & 3) as usize - 1;
            let m = limg[x3] as usize - 1;
            cls[ins[2] as usize] = flags;
            limg[ins[2] as usize] = limg[x3];
            let at = o.len();
            o.extend_from_slice(ins);
            o[at + 1] = if flags & 32 != 0 {
                stwin[m][c]
            } else {
                twin[m][c]
            };
            i += len;
            continue;
        }
        if (op == OP_SAMPLED_IMAGE || op == OP_IMAGE)
            && len >= 4
            && (ins[3] as usize) < bound
            && cls[ins[3] as usize] != 0
            && (ins[2] as usize) < bound
        {
            let x3 = ins[3];
            let flags = cls[x3 as usize];
            let c = (flags & 3) as usize - 1;
            let li = limg[x3 as usize];
            if li == 0 || (op == OP_SAMPLED_IMAGE) == (flags & 32 != 0) {
                return Err(format!(
                    "opcode {op} on a retyped image of the other kind (id {x3})"
                ));
            }
            let m = li as usize - 1;
            if op == OP_SAMPLED_IMAGE && stwin[m][c] == 0 {
                return Err(format!("a storage image combined with a sampler (id {x3})"));
            }
            cls[ins[2] as usize] = (c as u32 + 1) | if op == OP_SAMPLED_IMAGE { 32 } else { 0 };
            limg[ins[2] as usize] = li;
            let at = o.len();
            o.extend_from_slice(ins);
            o[at + 1] = if op == OP_SAMPLED_IMAGE {
                stwin[m][c]
            } else {
                twin[m][c]
            };
            i += len;
            continue;
        }
        if texel_read_op(op)
            && len >= 5
            && (ins[3] as usize) < bound
            && cls[ins[3] as usize] != 0
        {
            let c = (cls[ins[3] as usize] & 3) as usize - 1;
            let (ft, r) = (ins[1], ins[2]);
            let n = if (ft as usize) < bound {
                ty[ft as usize] as usize
            } else {
                0
            };
            if n == 0 {
                return Err(format!("a read of a retyped image into a non-float type {ft}"));
            }
            let tmp = fresh()?;
            let at = o.len();
            o.extend_from_slice(ins);
            o[at + 1] = t_ivec[c][n];
            o[at + 2] = tmp;
            o.extend_from_slice(&[(4 << 16) | OP_BITCAST, ft, r, tmp]);
            i += len;
            continue;
        }
        if op == OP_IMAGE_WRITE
            && len >= 4
            && (ins[1] as usize) < bound
            && cls[ins[1] as usize] != 0
        {
            let c = (cls[ins[1] as usize] & 3) as usize - 1;
            let tx = ins[3];
            let ft = if (tx as usize) < bound {
                rt[tx as usize]
            } else {
                0
            };
            let n = if ft != 0 && (ft as usize) < bound {
                ty[ft as usize] as usize
            } else {
                0
            };
            if n == 0 {
                return Err(format!(
                    "a write of a non-float texel (id {tx}) into a retyped image"
                ));
            }
            let tmp = fresh()?;
            o.extend_from_slice(&[(4 << 16) | OP_BITCAST, t_ivec[c][n], tmp, tx]);
            let at = o.len();
            o.extend_from_slice(ins);
            o[at + 3] = tmp;
            i += len;
            continue;
        }
        let query = matches!(
            op,
            OP_IMAGE_QUERY_SIZE
                | OP_IMAGE_QUERY_SIZE_LOD
                | OP_IMAGE_QUERY_LEVELS
                | OP_IMAGE_QUERY_SAMPLES
                | OP_IMAGE_QUERY_LOD
        );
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
            for (k, &operand) in ins.iter().enumerate().skip(1) {
                if !(op == OP_EXT_INST && k == 4)
                    && (operand as usize) < bound
                    && cls[operand as usize] != 0
                {
                    return Err(format!("opcode {op} uses a retyped image (id {operand})"));
                }
            }
        }

        o.extend_from_slice(ins);
        i += len;
    }

    o[3] = nb;
    Ok(Some(o))
}

/// C ABI of [`img_retype`]. Returns a malloc'd module owned by the caller (release with `free`),
/// or null with the reason written to `err`.
///
/// # Safety
/// `w` must be null or contain `nw` readable words. Non-null outputs (`out_nw`, `err`) must be
/// writable for their stated sizes.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_pso_img_retype_alloc(
    w: *const u32,
    nw: usize,
    base: u32,
    umask: u64,
    smask: u64,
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
        match std::panic::catch_unwind(|| img_retype(c_words(w, nw), base, umask, smask)) {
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
