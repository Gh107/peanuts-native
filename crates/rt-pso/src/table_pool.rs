// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Rewrite sampled-image arrays indexed via UBO handle tables to read through the texture pool
//! (`vka_spv_table_pool` in `engine/gfx/vk_android/vka_spvpatch.c`).

use core::ffi::{c_char, c_int};

use crate::replay::{c_words, put_text, to_c};

const OP_EXTENSION: u32 = 10;
const OP_EXT_INST_IMPORT: u32 = 11;
const OP_EXT_INST: u32 = 12;
const OP_ENTRY_POINT: u32 = 15;
const OP_CAPABILITY: u32 = 17;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_FLOAT: u32 = 22;
const OP_TYPE_VECTOR: u32 = 23;
const OP_TYPE_SAMPLER: u32 = 26;
const OP_TYPE_SAMPLED_IMAGE: u32 = 27;
const OP_TYPE_ARRAY: u32 = 28;
const OP_TYPE_RUNTIME_ARRAY: u32 = 29;
const OP_TYPE_STRUCT: u32 = 30;
const OP_TYPE_POINTER: u32 = 32;
const OP_CONSTANT: u32 = 43;
const OP_FUNCTION: u32 = 54;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_STORE: u32 = 62;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_DECORATE: u32 = 71;
const OP_MEMBER_DECORATE: u32 = 72;
const OP_DECORATION_GROUP: u32 = 73;
const OP_GROUP_DECORATE: u32 = 74;
const OP_GROUP_MEMBER_DECORATE: u32 = 75;
const OP_SAMPLED_IMAGE: u32 = 86;
const OP_BITCAST: u32 = 124;
const OP_IADD: u32 = 128;
const OP_SHIFT_RIGHT_LOGICAL: u32 = 194;
const OP_SHIFT_LEFT_LOGICAL: u32 = 196;
const OP_BITWISE_AND: u32 = 199;
const OP_LOOP_MERGE: u32 = 246;
const OP_SELECTION_MERGE: u32 = 247;
const OP_BRANCH_CONDITIONAL: u32 = 250;
const OP_SWITCH: u32 = 251;
const OP_DECORATE_ID: u32 = 332;
const OP_DECORATE_STRING: u32 = 5632;
const OP_MEMBER_DECORATE_STRING: u32 = 5633;

const GLSL_UMIN: u32 = 38;
const CAP_SHADER_NON_UNIFORM: u32 = 5301;
const CAP_RUNTIME_DESCRIPTOR_ARRAY: u32 = 5302;
const CAP_SAMPLED_IMAGE_ARRAY_NON_UNIFORM: u32 = 5307;
const DEC_BINDING: u32 = 33;
const DEC_DESCRIPTOR_SET: u32 = 34;
const DEC_NON_UNIFORM: u32 = 5300;
const SC_UNIFORM_CONSTANT: u32 = 0;
const SC_UNIFORM: u32 = 2;

const TP_MAX: usize = 16;

const EXT_DESC_INDEXING: [u32; 7] = [
    u32::from_le_bytes(*b"SPV_"),
    u32::from_le_bytes(*b"EXT_"),
    u32::from_le_bytes(*b"desc"),
    u32::from_le_bytes(*b"ript"),
    u32::from_le_bytes(*b"or_i"),
    u32::from_le_bytes(*b"ndex"),
    u32::from_le_bytes(*b"ing\0"),
];

/// Function-body instructions without a result type word (the rest carry `[type, result]` in words 1..=2).
fn no_result(op: u32) -> bool {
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

/// Descriptor mapping for one handle-table sampled-image array.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTabPool {
    pub binding: u32,
    pub ubo_binding: u32,
    pub off: u32,
    pub sampler_binding: u32,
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

/// True when operand word `k` of `op` is a literal rather than an id (`pf_lit` in `vka_spvpatch.c`).
fn pf_lit(op: u32, k: usize) -> bool {
    match op {
        OP_EXT_INST => k == 4,
        OP_LOAD => k >= 4,
        OP_STORE => k >= 3,
        79 => k >= 5,
        81 => k >= 4,
        82 => k >= 5,
        OP_SELECTION_MERGE => k == 2,
        OP_LOOP_MERGE => k >= 3,
        OP_BRANCH_CONDITIONAL => k >= 4,
        OP_SWITCH => k >= 3 && ((k - 3) & 1) == 0,
        87 | 88 | 91 | 92 | 95 | 98 => k == 5,
        89 | 90 | 93 | 94 | 96 | 97 => k == 6,
        _ => false,
    }
}

fn is_glsl_std_450(words: &[u32]) -> bool {
    words.len() >= 4
        && words[0] == 0x4c53_4c47
        && words[1] == 0x6474_732e
        && words[2] == 0x3035_342e
        && (words[3] & 0xff) == 0
}

fn op_word(len: u32, op: u32) -> u32 {
    (len << 16) | op
}

fn alloc_id(nb: &mut u32) -> Result<u32, String> {
    let id = *nb;
    *nb = nb.checked_add(1).ok_or("id bound overflow")?;
    Ok(id)
}

/// Rewrite sampled-image arrays described by `tables` to load texture (and optional sampler)
/// handles from their uniform buffers and index the descriptor pool at `(pool_set, pool_binding)`.
///
/// Returns `Ok(None)` when `tables` is empty or the module does not read any listed array, or
/// `Ok(Some((words, sites)))` with the rewritten module and count of rewritten element loads.
pub fn table_pool(
    w: &[u32],
    tables: &[PnTabPool],
    pool_set: u32,
    pool_binding: u32,
    max_id: u32,
) -> Result<Option<(Vec<u32>, usize)>, String> {
    let nw = w.len();
    if nw < 5 || w[0] != 0x0723_0203 {
        return Err("not SPIR-V".into());
    }
    if tables.is_empty() {
        return Ok(None);
    }
    let t = &tables[..tables.len().min(TP_MAX)];
    let nt = t.len();
    let bound = w[3];
    let bound_len = bound as usize;

    let mut dset = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut dbind = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut a1 = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut a2 = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut rty = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut cval = crate::words::table::<u32>(bound_len).ok_or("out of memory")?;
    let mut dop = crate::words::table::<u16>(bound_len).ok_or("out of memory")?;
    let mut role = crate::words::table::<u8>(bound_len).ok_or("out of memory")?;
    let mut nu = crate::words::table::<u8>(bound_len).ok_or("out of memory")?;
    dset.fill(u32::MAX);
    dbind.fill(u32::MAX);

    let (mut glsl, mut t_u32, mut t_f32, mut t_samp) = (0u32, 0u32, 0u32, 0u32);
    let mut tvar = [0u32; TP_MAX];
    let mut uvar = [0u32; TP_MAX];
    let mut timg = [0u32; TP_MAX];
    let mut tsi = [0u32; TP_MAX];
    let mut kmax = [0u32; TP_MAX];
    let (mut cap_nu, mut cap_si, mut cap_rt, mut has_ext) = (false, false, false, false);
    let (mut nload, mut nsload, mut found) = (0usize, 0usize, 0usize);
    let (mut first_fn, mut first_annot, mut caps_end, mut exts_end) = (nw, nw, 0usize, 0usize);

    // Pass 1: declarations, table arrays, UBOs, and access-chain / load tracking.
    let mut i = 5;
    while i < nw {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > nw - i {
            return Err(format!("bad instruction at word {i}"));
        }
        let ins = &w[i..i + len];
        if caps_end == 0 && op != OP_CAPABILITY {
            caps_end = i;
        }
        if exts_end == 0 && op != OP_CAPABILITY && op != OP_EXTENSION {
            exts_end = i;
        }
        if is_annot(op) && first_annot == nw {
            first_annot = i;
        }
        if op == OP_FUNCTION && first_fn == nw {
            first_fn = i;
        }

        if first_fn == nw {
            if op == OP_CAPABILITY && len >= 2 {
                cap_nu |= ins[1] == CAP_SHADER_NON_UNIFORM;
                cap_si |= ins[1] == CAP_SAMPLED_IMAGE_ARRAY_NON_UNIFORM;
                cap_rt |= ins[1] == CAP_RUNTIME_DESCRIPTOR_ARRAY;
            } else if op == OP_EXTENSION && len >= 8 && ins[1..8] == EXT_DESC_INDEXING {
                has_ext = true;
            } else if op == OP_EXT_INST_IMPORT && len >= 6 && is_glsl_std_450(&ins[2..]) {
                glsl = ins[1];
            } else if op == OP_DECORATE && len == 3 && ins[1] < bound && ins[2] == DEC_NON_UNIFORM {
                nu[ins[1] as usize] = 1;
            } else if op == OP_DECORATE && len >= 4 && ins[1] < bound {
                if ins[2] == DEC_DESCRIPTOR_SET {
                    dset[ins[1] as usize] = ins[3];
                } else if ins[2] == DEC_BINDING {
                    dbind[ins[1] as usize] = ins[3];
                }
            } else if op == OP_TYPE_INT && len >= 4 && ins[1] < bound {
                dop[ins[1] as usize] = OP_TYPE_INT as u16;
                if ins[2] == 32 && ins[3] == 0 && t_u32 == 0 {
                    t_u32 = ins[1];
                }
            } else if op == OP_TYPE_FLOAT && len >= 3 && ins[1] < bound {
                dop[ins[1] as usize] = OP_TYPE_FLOAT as u16;
                if ins[2] == 32 && t_f32 == 0 {
                    t_f32 = ins[1];
                }
            } else if op == OP_TYPE_SAMPLER && len >= 2 && t_samp == 0 {
                t_samp = ins[1];
            } else if (op == OP_TYPE_VECTOR || op == OP_TYPE_ARRAY) && len >= 4 && ins[1] < bound {
                dop[ins[1] as usize] = op as u16;
                a1[ins[1] as usize] = ins[2];
                a2[ins[1] as usize] = ins[3];
            } else if op == OP_TYPE_SAMPLED_IMAGE && len >= 3 && ins[1] < bound {
                dop[ins[1] as usize] = OP_TYPE_SAMPLED_IMAGE as u16;
                a1[ins[1] as usize] = ins[2];
            } else if op == OP_TYPE_STRUCT && len >= 3 && ins[1] < bound {
                dop[ins[1] as usize] = OP_TYPE_STRUCT as u16;
                a1[ins[1] as usize] = ins[2];
            } else if op == OP_TYPE_POINTER && len >= 4 && ins[1] < bound {
                dop[ins[1] as usize] = OP_TYPE_POINTER as u16;
                a1[ins[1] as usize] = ins[3];
                a2[ins[1] as usize] = ins[2];
            } else if op == OP_CONSTANT && len >= 4 && ins[2] < bound {
                dop[ins[2] as usize] = OP_CONSTANT as u16;
                rty[ins[2] as usize] = ins[1];
                cval[ins[2] as usize] = ins[3];
            } else if op == OP_VARIABLE
                && len >= 4
                && ins[2] < bound
                && dset[ins[2] as usize] == 0
            {
                let id = ins[2];
                let b = dbind[id as usize];
                for (j, tab) in t.iter().enumerate() {
                    if b == tab.binding {
                        let pt = if ins[1] < bound && u32::from(dop[ins[1] as usize]) == OP_TYPE_POINTER
                        {
                            a1[ins[1] as usize]
                        } else {
                            0
                        };
                        let el = if pt != 0
                            && pt < bound
                            && u32::from(dop[pt as usize]) == OP_TYPE_ARRAY
                        {
                            a1[pt as usize]
                        } else {
                            0
                        };
                        if el == 0
                            || el >= bound
                            || u32::from(dop[el as usize]) != OP_TYPE_SAMPLED_IMAGE
                        {
                            return Err(format!(
                                "binding {} is no array of sampled images",
                                tab.binding
                            ));
                        }
                        tvar[j] = id;
                        tsi[j] = el;
                        timg[j] = a1[el as usize];
                        role[id as usize] = (1 + j) as u8;
                        found += 1;
                    }
                    if b == tab.ubo_binding {
                        let st = if ins[1] < bound
                            && u32::from(dop[ins[1] as usize]) == OP_TYPE_POINTER
                            && a2[ins[1] as usize] == SC_UNIFORM
                        {
                            a1[ins[1] as usize]
                        } else {
                            0
                        };
                        let ar = if st != 0
                            && st < bound
                            && u32::from(dop[st as usize]) == OP_TYPE_STRUCT
                        {
                            a1[st as usize]
                        } else {
                            0
                        };
                        let v = if ar != 0
                            && ar < bound
                            && u32::from(dop[ar as usize]) == OP_TYPE_ARRAY
                        {
                            a1[ar as usize]
                        } else {
                            0
                        };
                        let n = if v != 0 { a2[ar as usize] } else { 0 };
                        if v == 0
                            || v >= bound
                            || u32::from(dop[v as usize]) != OP_TYPE_VECTOR
                            || a2[v as usize] != 4
                            || a1[v as usize] >= bound
                            || u32::from(dop[a1[v as usize] as usize]) != OP_TYPE_FLOAT
                            || n >= bound
                            || u32::from(dop[n as usize]) != OP_CONSTANT
                        {
                            return Err(format!(
                                "binding {} is no uniform block of a vec4 array",
                                tab.ubo_binding
                            ));
                        }
                        let len_vec4 = u64::from(cval[n as usize]);
                        let off = u64::from(tab.off);
                        if (tab.off & 7) != 0 || len_vec4 * 16 < off + 8 {
                            return Err(format!(
                                "a table at byte {} of a block of {} vec4",
                                tab.off, cval[n as usize]
                            ));
                        }
                        uvar[j] = id;
                        kmax[j] = ((len_vec4 * 16 - off) / 8 - 1) as u32;
                    }
                }
            }
        } else if op == OP_ACCESS_CHAIN
            && len == 5
            && ins[3] < bound
            && (1..=TP_MAX as u8).contains(&role[ins[3] as usize])
            && ins[2] < bound
        {
            role[ins[2] as usize] = TP_MAX as u8 + role[ins[3] as usize];
        } else if op == OP_LOAD
            && len == 4
            && ins[3] < bound
            && role[ins[3] as usize] > TP_MAX as u8
            && role[ins[3] as usize] <= (2 * TP_MAX) as u8
            && ins[2] < bound
        {
            let src_role = role[ins[3] as usize];
            role[ins[2] as usize] = TP_MAX as u8 + src_role;
            nload += 1;
            let j = (src_role - TP_MAX as u8 - 1) as usize;
            if t[j].sampler_binding != 0 {
                nsload += 1;
            }
        } else {
            let start = if no_result(op) { 1 } else { 3 };
            for (k, &id) in ins.iter().enumerate().skip(start) {
                if !pf_lit(op, k)
                    && id < bound
                    && role[id as usize] != 0
                    && role[id as usize] <= (2 * TP_MAX) as u8
                {
                    let j = ((role[id as usize] - 1) as usize) % TP_MAX;
                    return Err(format!(
                        "the array at binding {} is used by opcode {op}",
                        t[j].binding
                    ));
                }
            }
        }
        i += len;
    }

    if found == 0 || nload == 0 {
        return Ok(None);
    }
    for j in 0..nt {
        if tvar[j] != 0 && uvar[j] == 0 {
            return Err(format!(
                "no uniform block at binding {} for the table of binding {}",
                t[j].ubo_binding, t[j].binding
            ));
        }
    }
    if glsl == 0 || t_u32 == 0 || t_f32 == 0 || first_annot == nw || first_fn == nw {
        return Err("no GLSL.std.450, 32-bit types, decorations or function".into());
    }

    // Allocate ids for sampler, pool arrays, and constants.
    let mut nb = bound;
    let mk_samp = if t_samp == 0 {
        let id = alloc_id(&mut nb)?;
        t_samp = id;
        id
    } else {
        0
    };
    let p_samp = alloc_id(&mut nb)?;
    let p_f32 = alloc_id(&mut nb)?;

    let mut pool = [0u32; TP_MAX];
    let mut rarr = [0u32; TP_MAX];
    let mut prarr = [0u32; TP_MAX];
    let mut pimg = [0u32; TP_MAX];
    let mut koff = [0u32; TP_MAX];
    let mut kkmax = [0u32; TP_MAX];
    for j in 0..nt {
        if tvar[j] == 0 {
            continue;
        }
        for q in 0..j {
            if tvar[q] != 0 && timg[q] == timg[j] {
                pool[j] = pool[q];
                pimg[j] = pimg[q];
            }
        }
        if pool[j] == 0 {
            rarr[j] = alloc_id(&mut nb)?;
            prarr[j] = alloc_id(&mut nb)?;
            pool[j] = alloc_id(&mut nb)?;
            pimg[j] = alloc_id(&mut nb)?;
        }
        kkmax[j] = alloc_id(&mut nb)?;
        if t[j].off != 0 {
            koff[j] = alloc_id(&mut nb)?;
        }
    }

    let k0 = nb;
    nb = nb.checked_add(4).ok_or("id bound overflow")?;
    let (k1, k2, k3) = (k0 + 1, k0 + 2, k0 + 3);
    let kid = alloc_id(&mut nb)?;
    let kmaxid = alloc_id(&mut nb)?;
    let im0 = nb;
    nb = nb
        .checked_add(nload as u32)
        .ok_or("id bound overflow")?;

    let (mut rsamp, mut prsamp, mut spool, mut k20, mut sp0, mut sm0, mut sbinding) =
        (0u32, 0u32, 0u32, 0u32, 0u32, 0u32, 0u32);
    if nsload != 0 {
        rsamp = alloc_id(&mut nb)?;
        prsamp = alloc_id(&mut nb)?;
        spool = alloc_id(&mut nb)?;
        k20 = alloc_id(&mut nb)?;
        sp0 = nb;
        nb = nb
            .checked_add(nsload as u32)
            .ok_or("id bound overflow")?;
        sm0 = nb;
        nb = nb
            .checked_add(nsload as u32)
            .ok_or("id bound overflow")?;
        for j in 0..nt {
            if tvar[j] != 0 && t[j].sampler_binding != 0 {
                if sbinding != 0 && sbinding != t[j].sampler_binding {
                    return Err("different sampler pools in one module".into());
                }
                sbinding = t[j].sampler_binding;
            }
        }
    }

    // Pass 2: emit rewritten module.
    let mut o = Vec::new();
    o.try_reserve_exact(nw.saturating_add(128))
        .map_err(|_| "out of memory")?;
    o.extend_from_slice(&w[..5]);
    let mut li = 0u32;
    let mut sli = 0u32;
    let mut sites = 0usize;

    let mut i = 5;
    while i < nw {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        let ins = &w[i..i + len];

        if i == caps_end {
            if !cap_nu {
                o.extend_from_slice(&[op_word(2, OP_CAPABILITY), CAP_SHADER_NON_UNIFORM]);
            }
            if !cap_si {
                o.extend_from_slice(&[
                    op_word(2, OP_CAPABILITY),
                    CAP_SAMPLED_IMAGE_ARRAY_NON_UNIFORM,
                ]);
            }
            if !cap_rt {
                o.extend_from_slice(&[op_word(2, OP_CAPABILITY), CAP_RUNTIME_DESCRIPTOR_ARRAY]);
            }
        }
        if i == exts_end && !has_ext && w[1] < 0x1_0500 {
            o.push(op_word(8, OP_EXTENSION));
            o.extend_from_slice(&EXT_DESC_INDEXING);
        }
        if i == first_annot {
            for j in 0..nt {
                if rarr[j] != 0 {
                    o.extend_from_slice(&[
                        op_word(4, OP_DECORATE),
                        pool[j],
                        DEC_DESCRIPTOR_SET,
                        pool_set,
                        op_word(4, OP_DECORATE),
                        pool[j],
                        DEC_BINDING,
                        pool_binding,
                    ]);
                }
            }
            for q in 0..nload as u32 {
                o.extend_from_slice(&[op_word(3, OP_DECORATE), im0 + q, DEC_NON_UNIFORM]);
            }
            if spool != 0 {
                o.extend_from_slice(&[
                    op_word(4, OP_DECORATE),
                    spool,
                    DEC_DESCRIPTOR_SET,
                    pool_set,
                    op_word(4, OP_DECORATE),
                    spool,
                    DEC_BINDING,
                    sbinding,
                ]);
                for q in 0..nsload as u32 {
                    o.extend_from_slice(&[
                        op_word(3, OP_DECORATE),
                        sp0 + q,
                        DEC_NON_UNIFORM,
                        op_word(3, OP_DECORATE),
                        sm0 + q,
                        DEC_NON_UNIFORM,
                    ]);
                }
            }
            for q in 1..bound_len {
                if role[q] > TP_MAX as u8 && nu[q] == 0 {
                    o.extend_from_slice(&[op_word(3, OP_DECORATE), q as u32, DEC_NON_UNIFORM]);
                }
            }
        }
        if i == first_fn {
            if mk_samp != 0 {
                o.extend_from_slice(&[op_word(2, OP_TYPE_SAMPLER), mk_samp]);
            }
            o.extend_from_slice(&[
                op_word(4, OP_TYPE_POINTER),
                p_samp,
                SC_UNIFORM_CONSTANT,
                t_samp,
                op_word(4, OP_TYPE_POINTER),
                p_f32,
                SC_UNIFORM,
                t_f32,
            ]);
            for q in 0..4u32 {
                o.extend_from_slice(&[op_word(4, OP_CONSTANT), t_u32, k0 + q, q]);
            }
            o.extend_from_slice(&[
                op_word(4, OP_CONSTANT),
                t_u32,
                kid,
                0xf_ffff,
                op_word(4, OP_CONSTANT),
                t_u32,
                kmaxid,
                max_id,
            ]);
            if spool != 0 {
                o.extend_from_slice(&[
                    op_word(3, OP_TYPE_RUNTIME_ARRAY),
                    rsamp,
                    t_samp,
                    op_word(4, OP_TYPE_POINTER),
                    prsamp,
                    SC_UNIFORM_CONSTANT,
                    rsamp,
                    op_word(4, OP_VARIABLE),
                    prsamp,
                    spool,
                    SC_UNIFORM_CONSTANT,
                    op_word(4, OP_CONSTANT),
                    t_u32,
                    k20,
                    20,
                ]);
            }
            for j in 0..nt {
                if tvar[j] == 0 {
                    continue;
                }
                o.extend_from_slice(&[
                    op_word(4, OP_VARIABLE),
                    p_samp,
                    tvar[j],
                    SC_UNIFORM_CONSTANT,
                ]);
                if rarr[j] != 0 {
                    o.extend_from_slice(&[
                        op_word(3, OP_TYPE_RUNTIME_ARRAY),
                        rarr[j],
                        timg[j],
                        op_word(4, OP_TYPE_POINTER),
                        prarr[j],
                        SC_UNIFORM_CONSTANT,
                        rarr[j],
                        op_word(4, OP_VARIABLE),
                        prarr[j],
                        pool[j],
                        SC_UNIFORM_CONSTANT,
                        op_word(4, OP_TYPE_POINTER),
                        pimg[j],
                        SC_UNIFORM_CONSTANT,
                        timg[j],
                    ]);
                }
                o.extend_from_slice(&[op_word(4, OP_CONSTANT), t_u32, kkmax[j], kmax[j]]);
                if koff[j] != 0 {
                    o.extend_from_slice(&[op_word(4, OP_CONSTANT), t_u32, koff[j], t[j].off / 4]);
                }
            }
        }

        if i < first_fn {
            if op == OP_VARIABLE
                && len >= 4
                && ins[2] < bound
                && (1..=TP_MAX as u8).contains(&role[ins[2] as usize])
            {
                i += len;
                continue;
            }
            if op == OP_ENTRY_POINT && w[1] >= 0x1_0400 {
                let np = usize::from(spool != 0)
                    + rarr[..nt].iter().filter(|&&id| id != 0).count();
                let new_len = len + np;
                if new_len > 0xffff {
                    return Err("entry point interface overflow".into());
                }
                o.push(op_word(new_len as u32, OP_ENTRY_POINT));
                o.extend_from_slice(&ins[1..]);
                for j in 0..nt {
                    if rarr[j] != 0 {
                        o.push(pool[j]);
                    }
                }
                if spool != 0 {
                    o.push(spool);
                }
                i += len;
                continue;
            }
        } else {
            if !no_result(op) && len >= 3 && ins[2] < bound && op != OP_FUNCTION {
                let id = ins[2] as usize;
                rty[id] = ins[1];
                dop[id] = op as u16;
                a1[id] = if len > 3 { ins[3] } else { 0 };
                a2[id] = 0;
                cval[id] = 0;
                if op == OP_EXT_INST && len == 7 && ins[3] == glsl && ins[4] == GLSL_UMIN {
                    a1[id] = ins[5];
                    a2[id] = ins[6];
                    cval[id] = 1;
                }
            }
            if op == OP_ACCESS_CHAIN
                && len == 5
                && ins[2] < bound
                && role[ins[2] as usize] > TP_MAX as u8
                && role[ins[2] as usize] <= (2 * TP_MAX) as u8
            {
                let j = (role[ins[2] as usize] - TP_MAX as u8 - 1) as usize;
                let mut k = ins[4];
                for _ in 0..4 {
                    if k >= bound {
                        break;
                    }
                    let opk = u32::from(dop[k as usize]);
                    if opk == OP_BITCAST && a1[k as usize] < bound {
                        k = a1[k as usize];
                    } else if opk == OP_EXT_INST
                        && cval[k as usize] != 0
                        && a1[k as usize] < bound
                        && a2[k as usize] < bound
                        && (u32::from(dop[a1[k as usize] as usize]) == OP_CONSTANT)
                            != (u32::from(dop[a2[k as usize] as usize]) == OP_CONSTANT)
                    {
                        k = if u32::from(dop[a1[k as usize] as usize]) == OP_CONSTANT {
                            a2[k as usize]
                        } else {
                            a1[k as usize]
                        };
                        break;
                    } else {
                        break;
                    }
                }
                if k >= bound
                    || rty[k as usize] == 0
                    || rty[k as usize] >= bound
                    || u32::from(dop[rty[k as usize] as usize]) != OP_TYPE_INT
                {
                    return Err(format!(
                        "the array at binding {} is indexed by no 32-bit integer",
                        t[j].binding
                    ));
                }
                let mut ku = k;
                let kc = alloc_id(&mut nb)?;
                let wd = alloc_id(&mut nb)?;
                let vi = alloc_id(&mut nb)?;
                let ci = alloc_id(&mut nb)?;
                let hp = alloc_id(&mut nb)?;
                let hf = alloc_id(&mut nb)?;
                let hu = alloc_id(&mut nb)?;
                let id = alloc_id(&mut nb)?;
                let idc = alloc_id(&mut nb)?;
                if rty[k as usize] != t_u32 {
                    ku = alloc_id(&mut nb)?;
                    o.extend_from_slice(&[op_word(4, OP_BITCAST), t_u32, ku, k]);
                }
                o.extend_from_slice(&[
                    op_word(7, OP_EXT_INST),
                    t_u32,
                    kc,
                    glsl,
                    GLSL_UMIN,
                    ku,
                    kkmax[j],
                ]);
                if koff[j] != 0 {
                    let w0 = alloc_id(&mut nb)?;
                    o.extend_from_slice(&[
                        op_word(5, OP_SHIFT_LEFT_LOGICAL),
                        t_u32,
                        w0,
                        kc,
                        k1,
                        op_word(5, OP_IADD),
                        t_u32,
                        wd,
                        w0,
                        koff[j],
                    ]);
                } else {
                    o.extend_from_slice(&[op_word(5, OP_SHIFT_LEFT_LOGICAL), t_u32, wd, kc, k1]);
                }
                o.extend_from_slice(&[
                    op_word(5, OP_SHIFT_RIGHT_LOGICAL),
                    t_u32,
                    vi,
                    wd,
                    k2,
                    op_word(5, OP_BITWISE_AND),
                    t_u32,
                    ci,
                    wd,
                    k3,
                    op_word(7, OP_ACCESS_CHAIN),
                    p_f32,
                    hp,
                    uvar[j],
                    k0,
                    vi,
                    ci,
                    op_word(4, OP_LOAD),
                    t_f32,
                    hf,
                    hp,
                    op_word(4, OP_BITCAST),
                    t_u32,
                    hu,
                    hf,
                    op_word(5, OP_BITWISE_AND),
                    t_u32,
                    id,
                    hu,
                    kid,
                    op_word(7, OP_EXT_INST),
                    t_u32,
                    idc,
                    glsl,
                    GLSL_UMIN,
                    id,
                    kmaxid,
                    op_word(5, OP_ACCESS_CHAIN),
                    pimg[j],
                    ins[2],
                    pool[j],
                    idc,
                ]);
                a2[ins[2] as usize] = hu;
                i += len;
                continue;
            }
            if op == OP_LOAD
                && len == 4
                && ins[2] < bound
                && role[ins[2] as usize] > (2 * TP_MAX) as u8
            {
                let j = (role[ins[2] as usize] - (2 * TP_MAX) as u8 - 1) as usize;
                let im = im0 + li;
                li += 1;
                let mut sm = alloc_id(&mut nb)?;
                o.extend_from_slice(&[op_word(4, OP_LOAD), timg[j], im, ins[3]]);
                if t[j].sampler_binding != 0 {
                    let sid = alloc_id(&mut nb)?;
                    let sp = sp0 + sli;
                    sm = sm0 + sli;
                    sli += 1;
                    o.extend_from_slice(&[
                        op_word(5, OP_SHIFT_RIGHT_LOGICAL),
                        t_u32,
                        sid,
                        a2[ins[3] as usize],
                        k20,
                        op_word(5, OP_ACCESS_CHAIN),
                        p_samp,
                        sp,
                        spool,
                        sid,
                        op_word(4, OP_LOAD),
                        t_samp,
                        sm,
                        sp,
                    ]);
                } else {
                    o.extend_from_slice(&[op_word(4, OP_LOAD), t_samp, sm, tvar[j]]);
                }
                o.extend_from_slice(&[op_word(5, OP_SAMPLED_IMAGE), tsi[j], ins[2], im, sm]);
                sites += 1;
                i += len;
                continue;
            }
        }
        o.extend_from_slice(ins);
        i += len;
    }

    o[3] = nb;
    Ok(Some((o, sites)))
}

/// C ABI of [`table_pool`]. Returns a `malloc`'d module (release with `free`), or null.
///
/// # Safety
/// `w` must be null or point to `nw` readable words. `t` must be null (when `nt <= 0`) or point
/// to `nt` readable [`PnTabPool`] entries. Non-null outputs must be writable for their stated sizes.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_pso_table_pool_alloc(
    w: *const u32,
    nw: usize,
    t: *const PnTabPool,
    nt: c_int,
    pool_set: u32,
    pool_binding: u32,
    max_id: u32,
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
        if nt < 0 || (t.is_null() && nt > 0) {
            return core::ptr::null_mut();
        }
        let words = c_words(w, nw);
        let tables = if nt == 0 {
            &[]
        } else {
            core::slice::from_raw_parts(t, nt as usize)
        };
        match std::panic::catch_unwind(|| table_pool(words, tables, pool_set, pool_binding, max_id))
        {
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
