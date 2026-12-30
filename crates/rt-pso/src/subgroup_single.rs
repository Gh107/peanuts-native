// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Subgroup operations rewritten as subgroups of one invocation
//! (`vka_spv_subgroup_single` in `engine/gfx/vk_android/vka_spvpatch.c`).
//!
//! Devices that advertise subgroup operations only for some stages still accept
//! modules containing them in other stages and produce meaningless lanes.
//! Rewriting subgroup built-ins and core non-uniform operations for a
//! single-invocation subgroup yields invocation id 0, subgroup size 1, ballot
//! predicate in bit 0, masks for eq/le/ge equal to 1 and lt/gt equal to 0,
//! shuffles/broadcasts returning their own value, all/any returning the
//! predicate, elect/all-equal returning true, and reductions and inclusive
//! scans returning their sole input. Unused GroupNonUniform
//! capabilities and dead built-in declarations are removed when no unrewritten
//! subgroup operations or built-ins remain.

use crate::operands::Ids;
use crate::spv::*;

/// 1 = value 0 (id, lt, gt), 2 = value 1 (size, eq, le, ge), 0 = not a rewritten subgroup built-in.
fn bi_kind(b: u32) -> u8 {
    match b {
        BI_SUBGROUP_LOCAL_INVOCATION_ID | BI_SUBGROUP_LT_MASK | BI_GT => 1,
        BI_SUBGROUP_SIZE | BI_SUBGROUP_EQ_MASK | BI_LE | BI_GE => 2,
        _ => 0,
    }
}

// OpGroupNonUniformIAdd through OpGroupNonUniformLogicalXor. Reduce and
// InclusiveScan operate on just the current lane. ExclusiveScan needs a
// type-specific identity, and clustered operations have another operand.
fn single_arithmetic(ins: &[u32]) -> bool {
    ins.len() == 6 && (349..=364).contains(&(ins[0] & 0xffff)) && ins[4] <= 1
}

/// Rewrites subgroup built-ins and operations in `w` for a subgroup of one invocation.
/// Returns `Ok((Vec::new(), false))` when the module contains none of them, `Ok((words, changed))`
/// when rewritten, or `Err(reason)` if the module cannot be rewritten.
pub fn subgroup_single(w: &[u32]) -> Result<(Vec<u32>, bool), String> {
    let nw = w.len();
    if nw < 5 || w[0] != SPV_MAGIC {
        return Err("not SPIR-V".into());
    }
    let bound = w[3] as usize;
    let mut nb = w[3];
    let mut bi = crate::words::table::<u8>(bound).ok_or("out of memory")?;
    let mut bi_keep = crate::words::table::<bool>(bound).ok_or("out of memory")?;
    let mut chain = crate::words::table::<u8>(bound).ok_or("out of memory")?;
    let mut cval = crate::words::table::<i32>(bound).ok_or("out of memory")?;
    cval.fill(-1);

    let (mut t_u32, mut t_v4u, mut t_bool) = (0u32, 0u32, 0u32);
    let mut first_fn = nw;
    let (mut any, mut keep_sg) = (false, false);
    let mut arithmetic = false;
    let mut ids = Ids::default();

    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        if len == 0 || len > nw - i {
            return Err(format!("bad instruction at word {i}"));
        }
        // Track subgroup built-ins and unrewritten ops so GroupNonUniform* capabilities
        // are kept only when still used.
        if op == OP_DECORATE && len >= 4 && w[i + 2] == DEC_BUILTIN && (w[i + 1] as usize) < bound {
            let k = bi_kind(w[i + 3]);
            if k != 0 {
                // Bit 2 marks a vec4 mask built-in.
                bi[w[i + 1] as usize] = k | if w[i + 3] >= BI_SUBGROUP_EQ_MASK {
                    4
                } else {
                    0
                };
            } else if (BI_SUBGROUP_MAX_SIZE..=BI_SUBGROUP_ID).contains(&w[i + 3]) {
                keep_sg = true;
            }
        } else if op == OP_TYPE_INT && len >= 4 && w[i + 2] == 32 && w[i + 3] == 0 {
            t_u32 = w[i + 1];
        } else if op == OP_TYPE_BOOL && len >= 2 {
            t_bool = w[i + 1];
        } else if op == OP_TYPE_VECTOR
            && len >= 4
            && w[i + 3] == 4
            && w[i + 2] == t_u32
            && t_u32 != 0
        {
            t_v4u = w[i + 1];
        } else if op == OP_CONSTANT && len >= 4 && (w[i + 2] as usize) < bound {
            cval[w[i + 2] as usize] = w[i + 3] as i32;
        } else if op == OP_FUNCTION && first_fn == nw {
            first_fn = i;
        } else if (OP_GNU_ELECT..=OP_GNU_SHUFFLE_DOWN).contains(&op) {
            any = true;
        } else if single_arithmetic(&w[i..i + len]) {
            arithmetic = true;
        } else if (349..=366).contains(&op) {
            keep_sg = true;
        }

        if i >= first_fn
            && op != OP_LOAD
            && op != OP_ACCESS_CHAIN
            && op != OP_IN_BOUNDS_ACCESS_CHAIN
        {
            // Only an id names the built-in: an index, an extended instruction's number or a case's literal may equal it.
            ids.read(&w[i..i + len]);
            for &at in &ids.positions {
                let operand = w[i + at as usize] as usize;
                if operand < bound && bi[operand] != 0 {
                    bi_keep[operand] = true;
                }
            }
        }

        i += len;
    }

    if !any {
        any = bi.iter().any(|&v| v != 0);
    }
    if !any && !arithmetic {
        return Ok((Vec::new(), false));
    }
    // A built-in that stays keeps the capabilities its decoration needs.
    keep_sg |= bi_keep.contains(&true);
    if any && t_u32 == 0 {
        return Err("no 32-bit unsigned type".into());
    }

    let mut fresh = || -> Result<u32, String> {
        // An arithmetic-only module needs just OpCopyObject. Keep the original
        // declaration order and IDs for shaders that use the other operations.
        if !any {
            return Ok(0);
        }
        let id = nb;
        nb = nb.checked_add(1).ok_or("out of memory")?;
        Ok(id)
    };
    let mk_v4 = if t_v4u != 0 { 0 } else { fresh()? };
    let mk_bool = if t_bool != 0 { 0 } else { fresh()? };
    if t_v4u == 0 {
        t_v4u = mk_v4;
    }
    if t_bool == 0 {
        t_bool = mk_bool;
    }
    // uint 0, uint 1, uvec4(0), uvec4(1, 0, 0, 0), true
    let (c0, c1, cv0, cv1, ctrue) = (fresh()?, fresh()?, fresh()?, fresh()?, fresh()?);

    let mut o = Vec::new();
    o.try_reserve_exact(nw + 32).map_err(|_| "out of memory")?;
    o.extend_from_slice(&w[..5]);

    let mut changed = false;
    let mut i = 5;
    while i < nw {
        let (op, len) = (w[i] & 0xffff, (w[i] >> 16) as usize);
        let ins = &w[i..i + len];

        // Strip GroupNonUniform* capabilities and dead rewritten subgroup built-ins.
        if !keep_sg
            && op == OP_CAPABILITY
            && len >= 2
            && (CAP_GROUP_NON_UNIFORM..=CAP_GROUP_NON_UNIFORM_QUAD).contains(&ins[1])
        {
            i += len;
            continue;
        }
        if i < first_fn {
            if matches!(
                op,
                OP_NAME | OP_DECORATE | OP_DECORATE_ID | OP_DECORATE_STRING
            ) && len >= 2
                && (ins[1] as usize) < bound
                && bi[ins[1] as usize] != 0
                && !bi_keep[ins[1] as usize]
            {
                i += len;
                continue;
            }
            if op == OP_VARIABLE
                && len >= 4
                && (ins[2] as usize) < bound
                && bi[ins[2] as usize] != 0
                && !bi_keep[ins[2] as usize]
            {
                i += len;
                continue;
            }
            if op == OP_ENTRY_POINT && len >= 4 {
                let at = o.len();
                let mut k = 3;
                while k < len {
                    let word = ins[k];
                    if (word & 0xff00_0000) != 0
                        && (word & 0xff) != 0
                        && ((word >> 8) & 0xff) != 0
                        && ((word >> 16) & 0xff) != 0
                    {
                        k += 1;
                    } else {
                        break;
                    }
                }
                k = (k + 1).min(len);
                o.extend_from_slice(&ins[..k]);
                for &id in &ins[k..len] {
                    if !((id as usize) < bound && bi[id as usize] != 0 && !bi_keep[id as usize]) {
                        o.push(id);
                    }
                }
                o[at] = (((o.len() - at) as u32) << 16) | OP_ENTRY_POINT;
                i += len;
                continue;
            }
        }

        if any && i == first_fn {
            if mk_bool != 0 {
                o.extend_from_slice(&[(2 << 16) | OP_TYPE_BOOL, mk_bool]);
            }
            if mk_v4 != 0 {
                o.extend_from_slice(&[(4 << 16) | OP_TYPE_VECTOR, mk_v4, t_u32, 4]);
            }
            o.extend_from_slice(&[
                (4 << 16) | OP_CONSTANT,
                t_u32,
                c0,
                0,
                (4 << 16) | OP_CONSTANT,
                t_u32,
                c1,
                1,
                (7 << 16) | OP_CONSTANT_COMPOSITE,
                t_v4u,
                cv0,
                c0,
                c0,
                c0,
                c0,
                (7 << 16) | OP_CONSTANT_COMPOSITE,
                t_v4u,
                cv1,
                c1,
                c0,
                c0,
                c0,
                (3 << 16) | OP_CONSTANT_TRUE,
                t_bool,
                ctrue,
            ]);
        }

        if i >= first_fn {
            if (op == OP_ACCESS_CHAIN || op == OP_IN_BOUNDS_ACCESS_CHAIN)
                && len >= 4
                && (ins[3] as usize) < bound
                && bi[ins[3] as usize] != 0
            {
                if len != 5 || (ins[4] as usize) >= bound || cval[ins[4] as usize] < 0 {
                    return Err(
                        "an access chain into a subgroup mask with a non-constant index".into(),
                    );
                }
                if (ins[2] as usize) >= bound {
                    return Err(format!(
                        "an access chain's result {} past the bound",
                        ins[2]
                    ));
                }
                let k = bi[ins[3] as usize] & 3;
                // Bit 0 only for eq / le / ge.
                chain[ins[2] as usize] = if k == 2 && cval[ins[4] as usize] == 0 {
                    2
                } else {
                    1
                };
                i += len;
                continue;
            }
            if op == OP_LOAD
                && len >= 4
                && (ins[3] as usize) < bound
                && (bi[ins[3] as usize] != 0 || chain[ins[3] as usize] != 0)
            {
                let src = ins[3] as usize;
                let v = if chain[src] != 0 {
                    if chain[src] == 2 { c1 } else { c0 }
                } else if bi[src] & 4 != 0 {
                    if bi[src] & 3 == 2 { cv1 } else { cv0 }
                } else if bi[src] & 3 == 2 {
                    c1
                } else {
                    c0
                };
                o.extend_from_slice(&[(4 << 16) | OP_COPY_OBJECT, ins[1], ins[2], v]);
                changed = true;
                i += len;
                continue;
            }
            if single_arithmetic(ins) {
                o.extend_from_slice(&[(4 << 16) | OP_COPY_OBJECT, ins[1], ins[2], ins[5]]);
                changed = true;
                i += len;
                continue;
            }
            if (OP_GNU_ELECT..=OP_GNU_SHUFFLE_DOWN).contains(&op) {
                if len < 3 {
                    return Err(format!("short subgroup instruction {op}"));
                }
                let (rt, r) = (ins[1], ins[2]);
                let v = match op {
                    OP_GNU_ELECT | OP_GNU_ALL_EQUAL => ctrue,
                    OP_GNU_ALL
                    | OP_GNU_ANY
                    | OP_GNU_BROADCAST
                    | OP_GNU_BROADCAST_FIRST
                    | OP_GNU_SHUFFLE
                    | OP_GNU_SHUFFLE_XOR
                    | OP_GNU_SHUFFLE_UP
                    | OP_GNU_SHUFFLE_DOWN => {
                        if len < 5 {
                            return Err(format!("short subgroup instruction {op}"));
                        }
                        ins[4]
                    }
                    OP_GNU_BALLOT => {
                        if len < 5 || rt != t_v4u {
                            return Err("a ballot of an unexpected type".into());
                        }
                        let tmp = fresh()?;
                        o.extend_from_slice(&[
                            (6 << 16) | OP_SELECT,
                            t_u32,
                            tmp,
                            ins[4],
                            c1,
                            c0,
                            (7 << 16) | OP_COMPOSITE_CONSTRUCT,
                            t_v4u,
                            r,
                            tmp,
                            c0,
                            c0,
                            c0,
                        ]);
                        changed = true;
                        i += len;
                        continue;
                    }
                    OP_GNU_BALLOT_FIND_LSB | OP_GNU_BALLOT_FIND_MSB => {
                        if len != 5 || rt != t_u32 {
                            return Err(format!("unsupported ballot instruction {op}"));
                        }
                        // Only bit zero is in scope. Either search yields lane
                        // zero when set, and has no defined result otherwise.
                        c0
                    }
                    OP_GNU_INVERSE_BALLOT | OP_GNU_BALLOT_BIT_COUNT => {
                        let inverse = op == OP_GNU_INVERSE_BALLOT;
                        if inverse && (len != 5 || rt != t_bool)
                            || !inverse && (len != 6 || rt != t_u32 || ins[4] > 2)
                        {
                            return Err(format!("unsupported ballot instruction {op}"));
                        }
                        // Only lane zero participates. An exclusive scan has no
                        // previous lanes. Reduce and inclusive scan count bit 0.
                        if !inverse && ins[4] == 2 {
                            c0
                        } else {
                            let word = fresh()?;
                            let bit = if inverse { fresh()? } else { r };
                            o.extend_from_slice(&[
                                (5 << 16) | OP_COMPOSITE_EXTRACT,
                                t_u32,
                                word,
                                ins[len - 1],
                                0,
                                (5 << 16) | OP_BITWISE_AND,
                                t_u32,
                                bit,
                                word,
                                c1,
                            ]);
                            if inverse {
                                o.extend_from_slice(&[
                                    (5 << 16) | OP_I_NOT_EQUAL,
                                    t_bool,
                                    r,
                                    bit,
                                    c0,
                                ]);
                            }
                            changed = true;
                            i += len;
                            continue;
                        }
                    }
                    _ => return Err(format!("subgroup instruction {op} not rewritten")),
                };
                o.extend_from_slice(&[(4 << 16) | OP_COPY_OBJECT, rt, r, v]);
                changed = true;
                i += len;
                continue;
            }
        }

        o.extend_from_slice(ins);
        i += len;
    }

    o[3] = nb;
    Ok((o, changed))
}
