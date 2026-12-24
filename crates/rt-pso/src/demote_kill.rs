// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Capability-gated lowering of early `OpKill` to `OpDemoteToHelperInvocation` in fragment shaders.
//!
//! When a fragment shader executes `OpKill` before an implicit-derivative instruction (such as
//! `OpImageSampleImplicitLod`, `OpImageSampleDrefImplicitLod`, `OpImageQueryLod`, or the
//! `OpDPdx`/`OpDPdy`/`OpFwidth` family), the killed pixel stops, and its 2x2 quad neighbours take
//! their derivatives from a value it never wrote: undefined, on Adreno a texture's smallest level.
//! A dithered fade kills some pixels of nearly every quad, so the whole object turns flat.
//!
//! The Switch's GPU keeps a killed pixel running as a helper. When the device enables
//! `shaderDemoteToHelperInvocation`, each early `OpKill` inside a fragment `void` entry point
//! becomes `OpDemoteToHelperInvocation; OpBranch` to the merge block of its `if`, so the helper
//! goes on to the samples. An `OpReturn` in its place would stop the helper just as `OpKill` does;
//! it is left only for a kill with no such block to go on to. For SPIR-V versions below 1.6, the
//! pass ensures `OpExtension "SPV_EXT_demote_to_helper_invocation"` is declared alongside
//! `OpCapability DemoteToHelperInvocation` (5379).

use crate::spv::*;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

const EXT_DEMOTE_NAME: &[u8] = b"SPV_EXT_demote_to_helper_invocation";

static MADE: AtomicU64 = AtomicU64::new(0);

#[inline]
fn is_implicit_derivative(op: u32) -> bool {
    matches!(
        op,
        OP_IMAGE_SAMPLE_IMPLICIT_LOD
            | OP_IMAGE_SAMPLE_DREF_IMPLICIT_LOD
            | OP_IMAGE_SAMPLE_PROJ_IMPLICIT_LOD
            | OP_IMAGE_SAMPLE_PROJ_DREF_IMPLICIT_LOD
            | OP_IMAGE_QUERY_LOD
            | OP_DPDX
            | OP_DPDY
            | OP_FWIDTH
            | OP_DPDX_FINE
            | OP_DPDY_FINE
            | OP_FWIDTH_FINE
            | OP_DPDX_COARSE
            | OP_DPDY_COARSE
            | OP_FWIDTH_COARSE
    )
}

fn extension_matches(operands: &[u32], target: &[u8]) -> bool {
    let mut bytes = Vec::with_capacity(operands.len() * 4);
    for &word in operands {
        for b in word.to_le_bytes() {
            if b == 0 {
                return bytes == target;
            }
            bytes.push(b);
        }
    }
    bytes == target
}

fn encode_extension(name: &[u8]) -> Vec<u32> {
    let total_bytes = name.len() + 1;
    let nwords = total_bytes.div_ceil(4);
    let mut out = Vec::with_capacity(1 + nwords);
    out.push((((1 + nwords) as u32) << 16) | OP_EXTENSION);
    for chunk_idx in 0..nwords {
        let mut word_bytes = [0u8; 4];
        for (b, slot) in word_bytes.iter_mut().enumerate() {
            let pos = chunk_idx * 4 + b;
            if pos < name.len() {
                *slot = name[pos];
            }
        }
        out.push(u32::from_le_bytes(word_bytes));
    }
    out
}

/// Lowers early `OpKill` instructions before implicit-derivative operations to
/// `OpDemoteToHelperInvocation` that goes on after the `if`, and returns the rewritten module plus
/// the number of rewritten sites.
///
/// Returns `None` when `has_demote` is false, the module is invalid, not a fragment shader, or has
/// no early `OpKill` inside a `void` function before an implicit-derivative op.
pub fn demote_early_kill_counted(w: &[u32], has_demote: bool) -> Option<(Vec<u32>, usize)> {
    if !has_demote || w.len() < 5 || w[0] != SPV_MAGIC {
        return None;
    }

    let mut is_fragment = false;
    let mut frag_entry_ids = HashSet::new();
    let mut other_entry_ids = HashSet::new();
    let mut has_cap = false;
    let mut has_ext = false;
    let mut last_cap_end = 5usize;
    let mut last_ext_end: Option<usize> = None;
    let mut saw_non_cap = false;
    let mut void_types = HashSet::new();

    // each early kill and the block its helper goes on to
    let mut rewrite_kills: HashMap<usize, Option<u32>> = HashMap::new();
    let mut in_fn = false;
    let mut fn_is_void = false;
    let mut fn_id = 0u32;
    let mut fn_kills: Vec<(usize, u32)> = Vec::new();
    let mut fn_last_deriv: Option<usize> = None;
    // the block, the merge of its OpSelectionMerge, and for a block in an `if` without `else` that
    // `if`'s merge: its header branches there too, so another branch to it keeps every ID dominated
    let mut label = 0u32;
    let mut merge: Option<u32> = None;
    let mut after: HashMap<u32, u32> = HashMap::new();
    // where a loop or an `if` ends or goes on: as an arm such a block is a way out, not the arm's own
    let mut ways_out: HashSet<u32> = HashSet::new();
    // blocks a helper cannot go on to
    let mut closed: HashSet<u32> = HashSet::new();

    let mut i = 5usize;
    while i < w.len() {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > w.len() - i {
            return None;
        }
        let end = i + len;

        if op == OP_CAPABILITY {
            if !saw_non_cap {
                last_cap_end = end;
            }
            if len == 2 && w[i + 1] == CAP_DEMOTE_TO_HELPER_INVOCATION {
                has_cap = true;
            }
        } else {
            saw_non_cap = true;
            if op == OP_EXTENSION {
                last_ext_end = Some(end);
                if len >= 2 && extension_matches(&w[i + 1..end], EXT_DEMOTE_NAME) {
                    has_ext = true;
                }
            }
        }

        if op == OP_ENTRY_POINT && len >= 3 {
            if w[i + 1] == MODEL_FRAGMENT {
                is_fragment = true;
                frag_entry_ids.insert(w[i + 2]);
            } else {
                other_entry_ids.insert(w[i + 2]);
            }
        } else if op == OP_TYPE_VOID && len == 2 {
            void_types.insert(w[i + 1]);
        } else if op == OP_FUNCTION {
            in_fn = true;
            fn_is_void = len >= 3 && void_types.contains(&w[i + 1]);
            fn_id = if len >= 3 { w[i + 2] } else { 0 };
            fn_kills.clear();
            fn_last_deriv = None;
        } else if op == OP_FUNCTION_END {
            if in_fn
                && fn_is_void
                && frag_entry_ids.contains(&fn_id)
                && !other_entry_ids.contains(&fn_id)
                && let Some(last_d) = fn_last_deriv
            {
                for &(k, l) in &fn_kills {
                    if k < last_d {
                        let to = after.get(&l).copied();
                        rewrite_kills.insert(k, to.filter(|m| !closed.contains(m)));
                    }
                }
            }
            in_fn = false;
            fn_is_void = false;
            fn_id = 0;
            fn_kills.clear();
            fn_last_deriv = None;
        } else if in_fn {
            if op == OP_LABEL && len == 2 {
                label = w[i + 1];
                merge = None;
            } else if op == OP_PHI || op == OP_UNREACHABLE {
                closed.insert(label);
            } else if op == OP_LOOP_MERGE && len >= 4 {
                ways_out.extend([w[i + 1], w[i + 2]]);
            } else if op == OP_SELECTION_MERGE && len == 3 {
                merge = Some(w[i + 1]);
                ways_out.insert(w[i + 1]);
            } else if let (OP_BRANCH_CONDITIONAL | OP_SWITCH, Some(m)) = (op, merge) {
                if let Some(&outer) = after.get(&label) {
                    after.insert(m, outer);
                }
                if op == OP_BRANCH_CONDITIONAL && len >= 4 {
                    let arm = match (w[i + 2], w[i + 3]) {
                        (t, f) if f == m => t,
                        (t, f) if t == m => f,
                        _ => m,
                    };
                    if !ways_out.contains(&arm) {
                        after.insert(arm, m);
                    }
                }
            } else if op == OP_KILL && len == 1 {
                fn_kills.push((i, label));
            } else if is_implicit_derivative(op) {
                fn_last_deriv = Some(i);
            }
        }

        i = end;
    }

    if !is_fragment || rewrite_kills.is_empty() {
        return None;
    }

    let need_cap = !has_cap;
    let need_ext = w[1] < SPV_VERSION_1_6 && !has_ext;
    let cap_insert = last_cap_end;
    let ext_insert = last_ext_end.unwrap_or(last_cap_end);
    let ext_words = if need_ext {
        encode_extension(EXT_DEMOTE_NAME)
    } else {
        Vec::new()
    };

    let extra = usize::from(need_cap) * 2 + ext_words.len() + rewrite_kills.len() * 2;
    let mut out = Vec::with_capacity(w.len() + extra);
    out.extend_from_slice(&w[..5]);

    let mut cap_done = !need_cap;
    let mut ext_done = !need_ext;

    let mut j = 5usize;
    while j < w.len() {
        if !cap_done && j == cap_insert {
            out.push((2 << 16) | OP_CAPABILITY);
            out.push(CAP_DEMOTE_TO_HELPER_INVOCATION);
            cap_done = true;
        }
        if !ext_done && j == ext_insert {
            out.extend_from_slice(&ext_words);
            ext_done = true;
        }
        let len = (w[j] >> 16) as usize;
        if let Some(to) = rewrite_kills.get(&j) {
            out.push((1 << 16) | OP_DEMOTE_TO_HELPER_INVOCATION);
            match to {
                Some(m) => out.extend_from_slice(&[(2 << 16) | OP_BRANCH, *m]),
                None => out.push((1 << 16) | OP_RETURN),
            }
        } else {
            out.extend_from_slice(&w[j..j + len]);
        }
        j += len;
    }
    if !cap_done {
        out.push((2 << 16) | OP_CAPABILITY);
        out.push(CAP_DEMOTE_TO_HELPER_INVOCATION);
    }
    if !ext_done {
        out.extend_from_slice(&ext_words);
    }

    Some((out, rewrite_kills.len()))
}

/// Lowers early `OpKill` instructions before implicit-derivative operations to
/// `OpDemoteToHelperInvocation`. Returns `None` when unchanged or disabled.
pub fn demote_early_kill(w: &[u32], has_demote: bool) -> Option<Vec<u32>> {
    demote_early_kill_counted(w, has_demote).map(|(out, _)| out)
}

/// [`demote_early_kill`] for a module about to be created, logging power-of-two counts once.
pub(crate) fn demote_early_kill_made(w: &[u32]) -> Option<Vec<u32>> {
    let (out, sites) = std::panic::catch_unwind(|| demote_early_kill_counted(w, true))
        .ok()
        .flatten()?;
    let n = MADE.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        use std::io::Write as _;
        let line = format!(
            "[dm] shader: {n} fragment modules lowered early OpKill to OpDemoteToHelperInvocation (latest: {sites} site(s))\n"
        );
        let _ = std::io::stderr().write_all(line.as_bytes());
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ins(op: u32, args: &[u32]) -> Vec<u32> {
        let mut v = Vec::with_capacity(1 + args.len());
        v.push((((1 + args.len()) as u32) << 16) | op);
        v.extend_from_slice(args);
        v
    }

    fn build_module(
        version: u32,
        model: u32,
        caps: &[u32],
        exts: &[&[u8]],
        ret_type: u32,
        body: &[Vec<u32>],
    ) -> Vec<u32> {
        let mut w = vec![SPV_MAGIC, version, 0, 100, 0];
        for &c in caps {
            w.extend(ins(OP_CAPABILITY, &[c]));
        }
        for &e in exts {
            w.extend(encode_extension(e));
        }
        w.extend(ins(OP_ENTRY_POINT, &[model, 4, 0x6e69_616d]));
        w.extend(ins(OP_TYPE_VOID, &[1]));
        w.extend(ins(OP_FUNCTION, &[ret_type, 4, 0, 3]));
        for b in body {
            w.extend_from_slice(b);
        }
        w.extend(ins(OP_FUNCTION_END, &[]));
        w
    }

    fn parse_ops(w: &[u32]) -> Vec<(u32, Vec<u32>)> {
        let mut out = Vec::new();
        let mut i = 5;
        while i < w.len() {
            let op = w[i] & 0xffff;
            let len = (w[i] >> 16) as usize;
            assert!(
                len > 0 && i + len <= w.len(),
                "malformed instruction at {i}"
            );
            out.push((op, w[i + 1..i + len].to_vec()));
            i += len;
        }
        out
    }

    fn has_extension(ops: &[(u32, Vec<u32>)], target: &[u8]) -> usize {
        ops.iter()
            .filter(|(op, args)| *op == OP_EXTENSION && extension_matches(args, target))
            .count()
    }

    fn has_capability(ops: &[(u32, Vec<u32>)], cap: u32) -> usize {
        ops.iter()
            .filter(|(op, args)| *op == OP_CAPABILITY && args.as_slice() == [cap])
            .count()
    }

    #[test]
    fn capability_off_is_byte_identical_noop() {
        let m = build_module(
            0x0001_0500,
            MODEL_FRAGMENT,
            &[1],
            &[],
            1,
            &[
                ins(OP_KILL, &[]),
                ins(OP_IMAGE_SAMPLE_IMPLICIT_LOD, &[10, 11, 12, 13]),
            ],
        );
        assert!(demote_early_kill(&m, false).is_none());
    }

    #[test]
    fn early_kill_before_implicit_sample_adds_ext_and_cap_pre_1_6() {
        let m = build_module(
            0x0001_0500,
            MODEL_FRAGMENT,
            &[1],
            &[],
            1,
            &[
                ins(OP_KILL, &[]),
                ins(OP_IMAGE_SAMPLE_IMPLICIT_LOD, &[10, 11, 12, 13]),
            ],
        );
        let (out, count) = demote_early_kill_counted(&m, true).expect("should rewrite");
        assert_eq!(count, 1);
        let ops = parse_ops(&out);
        assert_eq!(has_capability(&ops, CAP_DEMOTE_TO_HELPER_INVOCATION), 1);
        assert_eq!(has_extension(&ops, EXT_DEMOTE_NAME), 1);
        let cap_idx = ops
            .iter()
            .position(|(op, a)| *op == OP_CAPABILITY && a == &[CAP_DEMOTE_TO_HELPER_INVOCATION])
            .unwrap();
        let ext_idx = ops.iter().position(|(op, _)| *op == OP_EXTENSION).unwrap();
        assert!(cap_idx < ext_idx, "OpCapability must precede OpExtension");
        assert!(
            ops.iter()
                .any(|(op, _)| *op == OP_DEMOTE_TO_HELPER_INVOCATION)
        );
        assert!(ops.iter().any(|(op, _)| *op == OP_RETURN));
        assert!(!ops.iter().any(|(op, _)| *op == OP_KILL));
    }

    /// `if (c) discard;` then a sample: the demoted pixel must reach the sample.
    #[test]
    fn demoted_helper_goes_on_to_the_sample() {
        let sample = || ins(OP_IMAGE_SAMPLE_IMPLICIT_LOD, &[10, 11, 12, 13]);
        let tail = |body: &[Vec<u32>]| {
            let m = build_module(SPV_VERSION_1_6, MODEL_FRAGMENT, &[1], &[], 1, body);
            let ops = parse_ops(&demote_early_kill(&m, true).expect("should rewrite"));
            let d = ops
                .iter()
                .position(|(op, _)| *op == OP_DEMOTE_TO_HELPER_INVOCATION);
            ops[d.unwrap() + 1].clone()
        };
        let header = |t: u32, f: u32| {
            [
                ins(OP_LABEL, &[20]),
                ins(OP_SELECTION_MERGE, &[22, 0]),
                ins(OP_BRANCH_CONDITIONAL, &[9, t, f]),
            ]
        };
        let kill = [
            ins(OP_LABEL, &[21]),
            ins(OP_KILL, &[]),
            ins(OP_LABEL, &[22]),
        ];
        let ret = || ins(OP_RETURN, &[]);

        let body = [&header(21, 22)[..], &kill, &[sample(), ret()]].concat();
        assert_eq!(tail(&body), (OP_BRANCH, vec![22]));
        let body = [&header(22, 21)[..], &kill, &[sample(), ret()]].concat();
        assert_eq!(tail(&body), (OP_BRANCH, vec![22]));

        // an inner if ends before the kill: its merge block is still in the outer one's arm
        let inner = [
            ins(OP_LABEL, &[21]),
            ins(OP_SELECTION_MERGE, &[24, 0]),
            ins(OP_BRANCH_CONDITIONAL, &[9, 23, 24]),
            ins(OP_LABEL, &[23]),
            ins(OP_BRANCH, &[24]),
            ins(OP_LABEL, &[24]),
            ins(OP_KILL, &[]),
            ins(OP_LABEL, &[22]),
        ];
        let body = [&header(21, 22)[..], &inner, &[sample(), ret()]].concat();
        assert_eq!(tail(&body), (OP_BRANCH, vec![22]));

        // no safe way on: a phi would need a value for the new edge, and after an else the merge
        // block may use IDs only the else arm defines
        let body = [
            &header(21, 22)[..],
            &kill,
            &[ins(OP_PHI, &[7, 30, 8, 20]), sample(), ret()],
        ]
        .concat();
        assert_eq!(tail(&body), (OP_RETURN, vec![]));
        let other = [ins(OP_LABEL, &[23]), ins(OP_BRANCH, &[22])];
        let body = [
            &header(21, 23)[..],
            &kill[..2],
            &other,
            &kill[2..],
            &[sample(), ret()],
        ]
        .concat();
        assert_eq!(tail(&body), (OP_RETURN, vec![]));
        let body = [
            &header(21, 22)[..],
            &kill,
            &[
                ins(OP_UNREACHABLE, &[]),
                ins(OP_LABEL, &[25]),
                sample(),
                ret(),
            ],
        ]
        .concat();
        assert_eq!(tail(&body), (OP_RETURN, vec![]), "it ends nowhere");
    }

    /// `if (c) break;` branches to the loop's merge block, which is no arm of that `if`: a kill there must not lead back
    /// into the loop.
    #[test]
    fn a_kill_after_a_loop_does_not_go_back_into_it() {
        // 30: if (a) { for (;;) { if (c) break; } discard; } sample
        let looped = [
            ins(OP_LABEL, &[30]),
            ins(OP_SELECTION_MERGE, &[39, 0]),
            ins(OP_BRANCH_CONDITIONAL, &[9, 31, 39]),
            ins(OP_LABEL, &[31]),
            ins(OP_BRANCH, &[32]),
            ins(OP_LABEL, &[32]),
            ins(OP_LOOP_MERGE, &[38, 37, 0]),
            ins(OP_BRANCH, &[33]),
            ins(OP_LABEL, &[33]),
            ins(OP_SELECTION_MERGE, &[34, 0]),
            ins(OP_BRANCH_CONDITIONAL, &[9, 38, 34]),
            ins(OP_LABEL, &[34]),
            ins(OP_BRANCH, &[37]),
            ins(OP_LABEL, &[37]),
            ins(OP_BRANCH, &[32]),
            ins(OP_LABEL, &[38]),
            ins(OP_KILL, &[]),
            ins(OP_LABEL, &[39]),
            ins(OP_IMAGE_SAMPLE_IMPLICIT_LOD, &[10, 11, 12, 13]),
            ins(OP_RETURN, &[]),
        ];
        let m = build_module(SPV_VERSION_1_6, MODEL_FRAGMENT, &[1], &[], 1, &looped);
        let ops = parse_ops(&demote_early_kill(&m, true).expect("should rewrite"));
        let d = ops
            .iter()
            .position(|(op, _)| *op == OP_DEMOTE_TO_HELPER_INVOCATION)
            .unwrap();
        assert_eq!(ops[d + 1], (OP_RETURN, vec![]));
    }

    #[test]
    fn spirv_1_6_adds_capability_without_extension() {
        let m = build_module(
            SPV_VERSION_1_6,
            MODEL_FRAGMENT,
            &[1],
            &[],
            1,
            &[
                ins(OP_KILL, &[]),
                ins(OP_IMAGE_SAMPLE_DREF_IMPLICIT_LOD, &[10, 11, 12, 13, 14]),
            ],
        );
        let (out, count) = demote_early_kill_counted(&m, true).expect("should rewrite");
        assert_eq!(count, 1);
        let ops = parse_ops(&out);
        assert_eq!(has_capability(&ops, CAP_DEMOTE_TO_HELPER_INVOCATION), 1);
        assert_eq!(has_extension(&ops, EXT_DEMOTE_NAME), 0);
    }

    #[test]
    fn derivative_family_triggers_lowering() {
        for deriv_op in [
            OP_IMAGE_SAMPLE_IMPLICIT_LOD,
            OP_IMAGE_SAMPLE_DREF_IMPLICIT_LOD,
            OP_IMAGE_SAMPLE_PROJ_IMPLICIT_LOD,
            OP_IMAGE_SAMPLE_PROJ_DREF_IMPLICIT_LOD,
            OP_IMAGE_QUERY_LOD,
            OP_DPDX,
            OP_DPDY,
            OP_FWIDTH,
            OP_DPDX_FINE,
            OP_DPDY_FINE,
            OP_FWIDTH_FINE,
            OP_DPDX_COARSE,
            OP_DPDY_COARSE,
            OP_FWIDTH_COARSE,
        ] {
            let m = build_module(
                SPV_VERSION_1_6,
                MODEL_FRAGMENT,
                &[1],
                &[],
                1,
                &[ins(OP_KILL, &[]), ins(deriv_op, &[10, 11, 12])],
            );
            assert!(
                demote_early_kill(&m, true).is_some(),
                "expected rewrite for derivative opcode {deriv_op}"
            );
        }
    }

    #[test]
    fn kill_after_derivative_and_no_derivative_are_untouched() {
        let after = build_module(
            SPV_VERSION_1_6,
            MODEL_FRAGMENT,
            &[1],
            &[],
            1,
            &[ins(OP_DPDX, &[10, 11, 12]), ins(OP_KILL, &[])],
        );
        assert!(demote_early_kill(&after, true).is_none());

        let none = build_module(
            SPV_VERSION_1_6,
            MODEL_FRAGMENT,
            &[1],
            &[],
            1,
            &[ins(OP_KILL, &[])],
        );
        assert!(demote_early_kill(&none, true).is_none());
    }

    #[test]
    fn mixed_early_and_late_kills_rewrite_only_early() {
        let m = build_module(
            SPV_VERSION_1_6,
            MODEL_FRAGMENT,
            &[1],
            &[],
            1,
            &[
                ins(OP_KILL, &[]),
                ins(OP_FWIDTH, &[10, 11, 12]),
                ins(OP_KILL, &[]),
            ],
        );
        let (out, count) = demote_early_kill_counted(&m, true).expect("should rewrite early only");
        assert_eq!(count, 1);
        let ops = parse_ops(&out);
        assert_eq!(
            ops.iter()
                .filter(|(op, _)| *op == OP_DEMOTE_TO_HELPER_INVOCATION)
                .count(),
            1
        );
        assert_eq!(ops.iter().filter(|(op, _)| *op == OP_KILL).count(), 1);
    }

    #[test]
    fn vertex_and_compute_stages_are_skipped() {
        for model in [0u32, 5u32] {
            let m = build_module(
                SPV_VERSION_1_6,
                model,
                &[1],
                &[],
                1,
                &[ins(OP_KILL, &[]), ins(OP_DPDX, &[10, 11, 12])],
            );
            assert!(demote_early_kill(&m, true).is_none());
        }
    }

    #[test]
    fn already_demote_is_idempotent_and_existing_decls_not_duplicated() {
        let m = build_module(
            0x0001_0500,
            MODEL_FRAGMENT,
            &[1, CAP_DEMOTE_TO_HELPER_INVOCATION],
            &[EXT_DEMOTE_NAME],
            1,
            &[ins(OP_KILL, &[]), ins(OP_DPDY, &[10, 11, 12])],
        );
        let first = demote_early_kill(&m, true).expect("should rewrite kill");
        let ops = parse_ops(&first);
        assert_eq!(has_capability(&ops, CAP_DEMOTE_TO_HELPER_INVOCATION), 1);
        assert_eq!(has_extension(&ops, EXT_DEMOTE_NAME), 1);
        // Running a second time is a no-op.
        assert!(demote_early_kill(&first, true).is_none());
    }

    #[test]
    fn non_void_helper_function_is_skipped() {
        let m = build_module(
            SPV_VERSION_1_6,
            MODEL_FRAGMENT,
            &[1],
            &[],
            2, // non-void return type
            &[ins(OP_KILL, &[]), ins(OP_DPDX, &[10, 11, 12])],
        );
        assert!(demote_early_kill(&m, true).is_none());
    }

    #[test]
    fn helper_function_opkill_is_left_untouched() {
        let mut m = vec![SPV_MAGIC, SPV_VERSION_1_6, 0, 100, 0];
        m.extend(ins(OP_CAPABILITY, &[1]));
        m.extend(ins(OP_ENTRY_POINT, &[MODEL_FRAGMENT, 4, 0x6e69_616d]));
        m.extend(ins(OP_TYPE_VOID, &[1]));
        // Void helper function (id 5 != entry point id 4) containing early OpKill + OpDPdx.
        m.extend(ins(OP_FUNCTION, &[1, 5, 0, 3]));
        m.extend(ins(OP_KILL, &[]));
        m.extend(ins(OP_DPDX, &[10, 11, 12]));
        m.extend(ins(OP_FUNCTION_END, &[]));
        // Empty fragment entry point (id 4).
        m.extend(ins(OP_FUNCTION, &[1, 4, 0, 3]));
        m.extend(ins(OP_RETURN, &[]));
        m.extend(ins(OP_FUNCTION_END, &[]));
        assert!(demote_early_kill(&m, true).is_none());
    }

    #[test]
    fn multi_entry_point_vs_fs_rewrites_only_fragment_entry_point() {
        let mut m = vec![SPV_MAGIC, SPV_VERSION_1_6, 0, 100, 0];
        m.extend(ins(OP_CAPABILITY, &[1]));
        m.extend(ins(OP_ENTRY_POINT, &[0, 2, 0x7376])); // Vertex entry id 2
        m.extend(ins(OP_ENTRY_POINT, &[MODEL_FRAGMENT, 4, 0x7366])); // Fragment entry id 4
        m.extend(ins(OP_TYPE_VOID, &[1]));
        // Vertex entry point (id 2): must NOT be rewritten.
        m.extend(ins(OP_FUNCTION, &[1, 2, 0, 3]));
        m.extend(ins(OP_KILL, &[]));
        m.extend(ins(OP_DPDX, &[10, 11, 12]));
        m.extend(ins(OP_FUNCTION_END, &[]));
        // Fragment entry point (id 4): MUST be rewritten.
        m.extend(ins(OP_FUNCTION, &[1, 4, 0, 3]));
        m.extend(ins(OP_KILL, &[]));
        m.extend(ins(OP_DPDX, &[10, 11, 12]));
        m.extend(ins(OP_FUNCTION_END, &[]));
        let (out, count) = demote_early_kill_counted(&m, true).expect("should rewrite FS only");
        assert_eq!(count, 1);
        let ops = parse_ops(&out);
        assert_eq!(
            ops.iter()
                .filter(|(op, _)| *op == OP_DEMOTE_TO_HELPER_INVOCATION)
                .count(),
            1
        );
        assert_eq!(ops.iter().filter(|(op, _)| *op == OP_KILL).count(), 1);
    }

    #[test]
    fn shared_entry_point_with_non_fragment_stage_is_skipped() {
        let mut m = vec![SPV_MAGIC, SPV_VERSION_1_6, 0, 100, 0];
        m.extend(ins(OP_CAPABILITY, &[1]));
        m.extend(ins(OP_ENTRY_POINT, &[0, 4, 0x7376])); // Vertex using id 4
        m.extend(ins(OP_ENTRY_POINT, &[MODEL_FRAGMENT, 4, 0x7366])); // Fragment using same id 4
        m.extend(ins(OP_TYPE_VOID, &[1]));
        m.extend(ins(OP_FUNCTION, &[1, 4, 0, 3]));
        m.extend(ins(OP_KILL, &[]));
        m.extend(ins(OP_DPDX, &[10, 11, 12]));
        m.extend(ins(OP_FUNCTION_END, &[]));
        assert!(demote_early_kill(&m, true).is_none());
    }

    #[test]
    fn invalid_and_truncated_modules_return_none() {
        assert!(demote_early_kill(&[], true).is_none());
        assert!(demote_early_kill(&[0, 0, 0, 0, 0], true).is_none());
        let bad_len = vec![
            SPV_MAGIC,
            SPV_VERSION_1_6,
            0,
            10,
            0,
            (5 << 16) | OP_CAPABILITY,
        ];
        assert!(demote_early_kill(&bad_len, true).is_none());
        let zero_len = vec![SPV_MAGIC, SPV_VERSION_1_6, 0, 10, 0, OP_CAPABILITY];
        assert!(demote_early_kill(&zero_len, true).is_none());
    }
}
