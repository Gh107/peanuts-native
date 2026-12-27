// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Rewrite 32-lane half-subgroup shuffles to pairs of broadcasts at subgroup size 64.
//!
//! When a module built for 64-lane subgroups reads lane `(SubgroupLocalInvocationId & ~31) | k`
//! with a constant `k < 32`, drivers without an arbitrary-index shuffle instruction lower
//! `OpGroupNonUniformShuffle` to a loop of rotates. On a 64-lane subgroup each such shuffle is
//! equivalent to two constant-lane `OpGroupNonUniformBroadcast` operations (`k` and `32 + k`)
//! selected by `(SubgroupLocalInvocationId & 0xffffffe0) != 0`.

use crate::spv::*;

const HALF_MASK: u32 = 0xffff_ffe0;
const MAX_K: usize = 32;
const MAX_T: usize = 8;

struct Module<'a> {
    w: &'a [u32],
    bound: u32,
    def: Vec<usize>,
    lane: Vec<bool>,
}

impl<'a> Module<'a> {
    fn ins(&self, id: u32) -> Option<&'a [u32]> {
        if id == 0 || id >= self.bound {
            return None;
        }
        let off = self.def[id as usize];
        if off == 0 {
            return None;
        }
        let len = (self.w[off] >> 16) as usize;
        self.w.get(off..off + len)
    }

    /// Strips up to 16 `OpBitcast` wrappers.
    fn strip(&self, mut id: u32) -> u32 {
        for _ in 0..16 {
            let Some(x) = self.ins(id) else {
                break;
            };
            if (x[0] & 0xffff) != OP_BITCAST || x.len() < 4 {
                break;
            }
            id = x[3];
        }
        id
    }

    fn const_u32(&self, id: u32) -> Option<u32> {
        let x = self.ins(self.strip(id))?;
        if (x[0] & 0xffff) != OP_CONSTANT || x.len() != 4 {
            return None;
        }
        Some(x[3])
    }

    /// Returns the result ID of `(SubgroupLocalInvocationId & 0xffffffe0)` under casts.
    fn lane_and(&self, id: u32) -> Option<u32> {
        let x = self.ins(self.strip(id))?;
        if (x[0] & 0xffff) != OP_BITWISE_AND || x.len() != 5 {
            return None;
        }
        for s in 0..2 {
            let c = self.const_u32(x[4 - s]);
            let l = self.ins(self.strip(x[3 + s]));
            if c == Some(HALF_MASK)
                && let Some(l) = l
                && (l[0] & 0xffff) == OP_LOAD
                && l.len() >= 4
                && l[3] < self.bound
                && self.lane[l[3] as usize]
            {
                return Some(x[2]);
            }
        }
        None
    }

    /// Matches `(lane & 0xffffffe0)` (`k = 0`) or `(lane & 0xffffffe0) | k` (`k < 32`).
    fn match_index(&self, idx: u32) -> Option<(u32, usize)> {
        if let Some(and_id) = self.lane_and(idx) {
            return Some((and_id, 0));
        }
        let x = self.ins(self.strip(idx))?;
        if (x[0] & 0xffff) != OP_BITWISE_OR || x.len() != 5 {
            return None;
        }
        for s in 0..2 {
            if let Some(and_id) = self.lane_and(x[3 + s])
                && let Some(k) = self.const_u32(x[4 - s])
                && (k as usize) < MAX_K
            {
                return Some((and_id, k as usize));
            }
        }
        None
    }

    /// Scalar result types only (`OpSelect` on a vector needs a vector condition before SPIR-V 1.4).
    fn is_scalar(&self, ty: u32) -> bool {
        let Some(t) = self.ins(ty) else {
            return false;
        };
        matches!(t[0] & 0xffff, OP_TYPE_INT | OP_TYPE_FLOAT | OP_TYPE_BOOL)
    }
}

fn alloc_id(next: &mut u32) -> Result<u32, String> {
    let id = *next;
    *next = next.checked_add(1).ok_or("id bound overflow")?;
    Ok(id)
}

/// Rewrites scalar 32-lane half-subgroup `OpGroupNonUniformShuffle` sites into pairs of
/// `OpGroupNonUniformBroadcast` (`k`, `32 + k`) + `OpINotEqual` + `OpSelect`.
///
/// Returns `Ok(None)` when the module has no lane built-in or no matching sites,
/// `Ok(Some((words, sites)))` when rewritten, or `Err` on malformed input or ID overflow.
pub fn half_bcast(w: &[u32]) -> Result<Option<(Vec<u32>, usize)>, String> {
    let nw = w.len();
    if nw < 5 || w[0] != SPV_MAGIC {
        return Err("not a SPIR-V module".into());
    }
    let bound = w[3];
    let bound_len = bound.max(1) as usize;
    let mut def = crate::words::table::<usize>(bound_len).ok_or("out of memory")?;
    let mut lane = crate::words::table::<bool>(bound_len).ok_or("out of memory")?;

    let mut u32_ty = 0u32;
    let mut bool_ty = 0u32;
    let mut has_ballot = false;
    let mut has_lanes = false;
    let mut cap_end = 0usize;
    let mut fn_at = 0usize;

    // Pass 1: index definitions, lane variables, reusable types, and section boundaries.
    let mut i = 5;
    while i < nw {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > nw - i {
            return Err(format!("a malformed instruction at word {i}"));
        }
        let res = match op {
            OP_TYPE_BOOL | OP_TYPE_INT | OP_TYPE_FLOAT => {
                if len >= 2 {
                    w[i + 1]
                } else {
                    0
                }
            }
            OP_CONSTANT | OP_LOAD | OP_BITCAST | OP_BITWISE_AND | OP_BITWISE_OR if len >= 4 => {
                w[i + 2]
            }
            _ => 0,
        };
        if res != 0 && res < bound {
            def[res as usize] = i;
        }
        if op == OP_CAPABILITY && len == 2 && fn_at == 0 {
            cap_end = i + len;
            if w[i + 1] == CAP_GROUP_NON_UNIFORM_BALLOT {
                has_ballot = true;
            }
        } else if op == OP_DECORATE
            && len == 4
            && w[i + 2] == DEC_BUILTIN
            && w[i + 3] == BI_SUBGROUP_LOCAL_INVOCATION_ID
            && w[i + 1] < bound
        {
            lane[w[i + 1] as usize] = true;
            has_lanes = true;
        } else if op == OP_TYPE_INT && len == 4 && w[i + 2] == 32 && w[i + 3] == 0 && u32_ty == 0 {
            u32_ty = w[i + 1];
        } else if op == OP_TYPE_BOOL && len == 2 && bool_ty == 0 {
            bool_ty = w[i + 1];
        } else if op == OP_FUNCTION && fn_at == 0 {
            fn_at = i;
        }
        i += len;
    }

    if !has_lanes || fn_at == 0 || cap_end == 0 {
        return Ok(None);
    }

    let m = Module {
        w,
        bound,
        def,
        lane,
    };

    // Pass 2: discover sites and reserve constant IDs.
    let mut kid = [0u32; 2 * MAX_K];
    let mut ztype = [0u32; MAX_T];
    let mut zid = [0u32; MAX_T];
    let mut nz = 0usize;
    let mut sites_found = 0usize;
    let mut next = bound;

    i = fn_at;
    while i < nw {
        let len = (w[i] >> 16) as usize;
        if (w[i] & 0xffff) == OP_GNU_SHUFFLE
            && len == 6
            && m.is_scalar(w[i + 1])
            && let Some((and_id, k)) = m.match_index(w[i + 5])
            && let Some(and_ins) = m.ins(and_id)
        {
            let t = and_ins[1];
            let z = match ztype[..nz].iter().position(|&zt| zt == t) {
                Some(idx) => idx,
                None => {
                    if nz == MAX_T {
                        i += len;
                        continue;
                    }
                    let idx = nz;
                    ztype[idx] = t;
                    zid[idx] = alloc_id(&mut next)?;
                    nz += 1;
                    idx
                }
            };
            let _ = z;
            if kid[k] == 0 {
                kid[k] = alloc_id(&mut next)?;
            }
            if kid[MAX_K + k] == 0 {
                kid[MAX_K + k] = alloc_id(&mut next)?;
            }
            sites_found += 1;
        }
        i += len;
    }

    if sites_found == 0 {
        return Ok(None);
    }

    let add_u32 = u32_ty == 0;
    let add_bool = bool_ty == 0;
    if add_u32 {
        u32_ty = alloc_id(&mut next)?;
    }
    if add_bool {
        bool_ty = alloc_id(&mut next)?;
    }

    // Pass 3: emit rewritten module.
    let mut out = Vec::with_capacity(nw + sites_found * 17 + 16);
    out.extend_from_slice(&[w[0], w[1], w[2], 0, w[4]]);
    out.extend_from_slice(&w[5..cap_end]);
    if !has_ballot {
        out.extend_from_slice(&[(2 << 16) | OP_CAPABILITY, CAP_GROUP_NON_UNIFORM_BALLOT]);
    }
    out.extend_from_slice(&w[cap_end..fn_at]);
    if add_u32 {
        out.extend_from_slice(&[(4 << 16) | OP_TYPE_INT, u32_ty, 32, 0]);
    }
    if add_bool {
        out.extend_from_slice(&[(2 << 16) | OP_TYPE_BOOL, bool_ty]);
    }
    for (k, &id) in kid.iter().enumerate() {
        if id != 0 {
            let val = if k < MAX_K {
                k as u32
            } else {
                32 + (k - MAX_K) as u32
            };
            out.extend_from_slice(&[(4 << 16) | OP_CONSTANT, u32_ty, id, val]);
        }
    }
    for z in 0..nz {
        out.extend_from_slice(&[(4 << 16) | OP_CONSTANT, ztype[z], zid[z], 0]);
    }

    let mut rewritten = 0usize;
    i = fn_at;
    while i < nw {
        let len = (w[i] >> 16) as usize;
        let x = &w[i..i + len];
        if (x[0] & 0xffff) == OP_GNU_SHUFFLE
            && len == 6
            && m.is_scalar(x[1])
            && let Some((and_id, k)) = m.match_index(x[5])
            && let Some(and_ins) = m.ins(and_id)
            && let Some(z) = ztype[..nz].iter().position(|&zt| zt == and_ins[1])
        {
            let (ty, res, scope, val) = (x[1], x[2], x[3], x[4]);
            let b0 = alloc_id(&mut next)?;
            let b1 = alloc_id(&mut next)?;
            let cond = alloc_id(&mut next)?;
            out.extend_from_slice(&[
                (6 << 16) | OP_GNU_BROADCAST,
                ty,
                b0,
                scope,
                val,
                kid[k],
                (6 << 16) | OP_GNU_BROADCAST,
                ty,
                b1,
                scope,
                val,
                kid[MAX_K + k],
                (5 << 16) | OP_I_NOT_EQUAL,
                bool_ty,
                cond,
                and_id,
                zid[z],
                (6 << 16) | OP_SELECT,
                ty,
                res,
                cond,
                b1,
                b0,
            ]);
            rewritten += 1;
        } else {
            out.extend_from_slice(x);
        }
        i += len;
    }

    out[3] = next;
    Ok(Some((out, rewritten)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(opcode: u32, args: &[u32]) -> Vec<u32> {
        let mut v = Vec::with_capacity(args.len() + 1);
        v.push((((args.len() + 1) as u32) << 16) | opcode);
        v.extend_from_slice(args);
        v
    }

    /// Builds a valid compute module containing a single `OpGroupNonUniformShuffle`.
    /// `reverse_and` / `reverse_or` test commutative operand order; `bare_and` tests `k = 0`;
    /// `wrap_bitcast` wraps index operands in `OpBitcast`; `vector` emits a vec2 shuffle;
    /// `add_ballot` toggles whether `GroupNonUniformBallot` is already declared.
    struct TestModOpts {
        reverse_and: bool,
        reverse_or: bool,
        bare_and: bool,
        wrap_bitcast: bool,
        vector: bool,
        add_ballot: bool,
        mask: u32,
        k: u32,
        omit_bool: bool,
    }

    impl Default for TestModOpts {
        fn default() -> Self {
            Self {
                reverse_and: false,
                reverse_or: false,
                bare_and: false,
                wrap_bitcast: false,
                vector: false,
                add_ballot: false,
                mask: HALF_MASK,
                k: 7,
                omit_bool: false,
            }
        }
    }

    fn build_shuffle_module(opts: &TestModOpts) -> Vec<u32> {
        let t_void = 1;
        let t_fn = 2;
        let t_u32 = 3;
        let t_i32 = 4;
        let t_bool = 5;
        let t_f32 = 6;
        let t_v2f32 = 7;
        let t_ptr_in_u32 = 8;
        let v_lane = 9;
        let c_scope = 10;
        let c_mask = 11;
        let c_k = 12;
        let c_val_f = 13;
        let c_val_v = 14;
        let fn_main = 15;
        let lbl = 16;
        let r_lane = 17;
        let r_lane_cast = 18;
        let r_and = 19;
        let r_and_cast = 20;
        let r_or = 21;
        let r_or_cast = 22;
        let r_shfl = 23;
        let bound = 24;

        let mut w = vec![SPV_MAGIC, SPV_VERSION_1_3, 0, bound, 0];
        w.extend(op(OP_CAPABILITY, &[1])); // Shader
        w.extend(op(OP_CAPABILITY, &[65])); // GroupNonUniformShuffle
        if opts.add_ballot {
            w.extend(op(OP_CAPABILITY, &[CAP_GROUP_NON_UNIFORM_BALLOT]));
        }
        w.extend(op(OP_MEMORY_MODEL, &[0, 1])); // Logical GLSL450
        w.extend(op(
            OP_ENTRY_POINT,
            &[MODEL_COMPUTE, fn_main, 0x6e69_616d, 0, v_lane],
        ));
        w.extend(op(OP_EXECUTION_MODE, &[fn_main, 17, 64, 1, 1])); // LocalSize 64x1x1
        w.extend(op(
            OP_DECORATE,
            &[v_lane, DEC_BUILTIN, BI_SUBGROUP_LOCAL_INVOCATION_ID],
        ));

        w.extend(op(OP_TYPE_VOID, &[t_void]));
        w.extend(op(OP_TYPE_FUNCTION, &[t_fn, t_void]));
        w.extend(op(OP_TYPE_INT, &[t_u32, 32, 0]));
        if opts.wrap_bitcast {
            w.extend(op(OP_TYPE_INT, &[t_i32, 32, 1]));
        }
        if !opts.omit_bool {
            w.extend(op(OP_TYPE_BOOL, &[t_bool]));
        }
        w.extend(op(OP_TYPE_FLOAT, &[t_f32, 32]));
        if opts.vector {
            w.extend(op(OP_TYPE_VECTOR, &[t_v2f32, t_f32, 2]));
        }
        w.extend(op(OP_TYPE_POINTER, &[t_ptr_in_u32, SC_INPUT, t_u32]));
        w.extend(op(OP_VARIABLE, &[t_ptr_in_u32, v_lane, SC_INPUT]));
        w.extend(op(OP_CONSTANT, &[t_u32, c_scope, 3])); // Subgroup scope
        w.extend(op(OP_CONSTANT, &[t_u32, c_mask, opts.mask]));
        w.extend(op(OP_CONSTANT, &[t_u32, c_k, opts.k]));
        w.extend(op(OP_CONSTANT, &[t_f32, c_val_f, 1.0f32.to_bits()]));
        if opts.vector {
            w.extend(op(
                OP_CONSTANT_COMPOSITE,
                &[t_v2f32, c_val_v, c_val_f, c_val_f],
            ));
        }

        w.extend(op(OP_FUNCTION, &[t_void, fn_main, 0, t_fn]));
        w.extend(op(OP_LABEL, &[lbl]));
        w.extend(op(OP_LOAD, &[t_u32, r_lane, v_lane]));
        let lane_op = if opts.wrap_bitcast {
            w.extend(op(OP_BITCAST, &[t_i32, r_lane_cast, r_lane]));
            r_lane_cast
        } else {
            r_lane
        };
        let (a0, a1) = if opts.reverse_and {
            (c_mask, lane_op)
        } else {
            (lane_op, c_mask)
        };
        w.extend(op(OP_BITWISE_AND, &[t_u32, r_and, a0, a1]));
        let idx = if opts.bare_and {
            r_and
        } else {
            let and_op = if opts.wrap_bitcast {
                w.extend(op(OP_BITCAST, &[t_i32, r_and_cast, r_and]));
                r_and_cast
            } else {
                r_and
            };
            let (o0, o1) = if opts.reverse_or {
                (c_k, and_op)
            } else {
                (and_op, c_k)
            };
            w.extend(op(OP_BITWISE_OR, &[t_u32, r_or, o0, o1]));
            if opts.wrap_bitcast {
                w.extend(op(OP_BITCAST, &[t_i32, r_or_cast, r_or]));
                r_or_cast
            } else {
                r_or
            }
        };
        if opts.vector {
            w.extend(op(
                OP_GNU_SHUFFLE,
                &[t_v2f32, r_shfl, c_scope, c_val_v, idx],
            ));
        } else {
            w.extend(op(OP_GNU_SHUFFLE, &[t_f32, r_shfl, c_scope, c_val_f, idx]));
        }
        w.extend(op(OP_RETURN, &[]));
        w.extend(op(OP_FUNCTION_END, &[]));
        w
    }

    fn count_opcode(w: &[u32], opcode: u32) -> usize {
        let mut n = 0;
        let mut i = 5;
        while i < w.len() {
            let len = (w[i] >> 16) as usize;
            if (w[i] & 0xffff) == opcode {
                n += 1;
            }
            i += len;
        }
        n
    }

    fn has_ballot_cap(w: &[u32]) -> bool {
        let mut n = 0;
        let mut i = 5;
        while i < w.len() {
            let len = (w[i] >> 16) as usize;
            if (w[i] & 0xffff) == OP_CAPABILITY
                && len == 2
                && w[i + 1] == CAP_GROUP_NON_UNIFORM_BALLOT
            {
                n += 1;
            }
            i += len;
        }
        assert!(n <= 1, "duplicate Ballot capability");
        n == 1
    }

    #[test]
    fn rewrites_half_shuffle_and_adds_ballot_and_bool() {
        let src = build_shuffle_module(&TestModOpts {
            omit_bool: true,
            ..Default::default()
        });
        let (out, sites) = half_bcast(&src).unwrap().expect("expected rewrite");
        assert_eq!(sites, 1);
        assert!(has_ballot_cap(&out));
        assert_eq!(count_opcode(&out, OP_GNU_SHUFFLE), 0);
        assert_eq!(count_opcode(&out, OP_GNU_BROADCAST), 2);
        assert_eq!(count_opcode(&out, OP_I_NOT_EQUAL), 1);
        assert_eq!(count_opcode(&out, OP_SELECT), 1);
        assert_eq!(count_opcode(&out, OP_TYPE_BOOL), 1);
        crate::modules::validate(&src, "vulkan1.1");
        crate::modules::validate(&out, "vulkan1.1");
        crate::modules::validate(&out, "vulkan1.3");
    }

    #[test]
    fn handles_commutative_bitcast_and_bare_and() {
        for opts in [
            TestModOpts {
                reverse_and: true,
                reverse_or: true,
                wrap_bitcast: true,
                add_ballot: true,
                k: 31,
                ..Default::default()
            },
            TestModOpts {
                bare_and: true,
                ..Default::default()
            },
        ] {
            let src = build_shuffle_module(&opts);
            let (out, sites) = half_bcast(&src).unwrap().expect("expected rewrite");
            assert_eq!(sites, 1);
            assert!(has_ballot_cap(&out));
            assert_eq!(count_opcode(&out, OP_GNU_BROADCAST), 2);
            crate::modules::validate(&out, "vulkan1.1");
            crate::modules::validate(&out, "vulkan1.3");
        }
    }

    #[test]
    fn skips_vector_bad_k_and_bad_mask() {
        for opts in [
            TestModOpts {
                vector: true,
                ..Default::default()
            },
            TestModOpts {
                k: 32,
                ..Default::default()
            },
            TestModOpts {
                mask: 0xffff_fff0,
                ..Default::default()
            },
        ] {
            let src = build_shuffle_module(&opts);
            assert!(half_bcast(&src).unwrap().is_none());
        }
    }

    #[test]
    fn rejects_invalid_magic_and_malformed_len() {
        assert!(half_bcast(&[0, 1, 2, 3, 4]).is_err());
        assert!(half_bcast(&[SPV_MAGIC, SPV_VERSION_1_3, 0, 2, 0, 0]).is_err());
    }
}
