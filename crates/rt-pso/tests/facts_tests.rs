// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The pixel shader facts for the pass planner: discard, sample mask and depth outputs, unbounded reads, and the
// cache by shader key.

use rt_pso::{
    PN_PSO_UNBOUNDED_BUFFER, PN_PSO_UNBOUNDED_IMAGE, PnPsoFsFacts, fs_facts, pn_pso_facts_get,
    pn_pso_facts_note,
};

fn ins(op: u32, a: &[u32]) -> Vec<u32> {
    let mut v = vec![((a.len() as u32 + 1) << 16) | op];
    v.extend_from_slice(a);
    v
}

fn module(body: &[Vec<u32>]) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 60, 0];
    for x in body {
        w.extend_from_slice(x);
    }
    w
}

#[test]
fn discard_by_any_of_its_three_instructions() {
    for op in [252, 4416, 5380] {
        assert!(
            fs_facts(&module(&[ins(op, &[])])).unwrap().discard,
            "op {op}"
        );
    }
    assert_eq!(
        fs_facts(&module(&[ins(253, &[])])).unwrap(),
        PnPsoFsFacts::default()
    );
}

#[test]
fn sample_mask_and_depth_only_as_outputs() {
    // %10: SampleMask Output, %11: SampleMask Input (gl_SampleMaskIn), %12: FragDepth Output
    let out = module(&[
        ins(71, &[10, 11, 20]),
        ins(71, &[11, 11, 20]),
        ins(71, &[12, 11, 22]),
        ins(59, &[5, 10, 3]),
        ins(59, &[6, 11, 1]),
        ins(59, &[7, 12, 3]),
    ]);
    let f = fs_facts(&out).unwrap();
    assert!(f.sample_mask && f.depth_write && !f.discard);
    let input_only = module(&[ins(71, &[11, 11, 20]), ins(59, &[6, 11, 1])]);
    assert!(!fs_facts(&input_only).unwrap().sample_mask);
}

#[test]
fn unbounded_buffers_and_images() {
    // %20 uint, %21 runtime array of it, %22 struct { %21 }, %23 pointer StorageBuffer %22, %24 its variable
    let ssbo = module(&[
        ins(21, &[20, 32, 0]),
        ins(29, &[21, 20]),
        ins(30, &[22, 21]),
        ins(32, &[23, 12, 22]),
        ins(59, &[23, 24, 12]),
    ]);
    assert_eq!(
        fs_facts(&ssbo).unwrap().unbounded_reads,
        PN_PSO_UNBOUNDED_BUFFER
    );
    // %30 image, %31 sampled image, %32 runtime array of it, %33 pointer UniformConstant, %34 the pool variable
    let pool = module(&[
        ins(22, &[29, 32]),
        ins(25, &[30, 29, 1, 0, 0, 0, 1, 0]),
        ins(27, &[31, 30]),
        ins(29, &[32, 31]),
        ins(32, &[33, 0, 32]),
        ins(59, &[33, 34, 0]),
    ]);
    assert_eq!(
        fs_facts(&pool).unwrap().unbounded_reads,
        PN_PSO_UNBOUNDED_IMAGE
    );
    // the translator's storage buffers: Uniform (2) with a BufferBlock struct ending in a runtime array
    let uniform_block = module(&[
        ins(21, &[20, 32, 0]),
        ins(29, &[21, 20]),
        ins(30, &[22, 21]),
        ins(71, &[22, 3]),
        ins(32, &[23, 2, 22]),
        ins(59, &[23, 24, 2]),
    ]);
    assert_eq!(
        fs_facts(&uniform_block).unwrap().unbounded_reads,
        PN_PSO_UNBOUNDED_BUFFER
    );
    // a fixed array of such blocks, and a runtime array of fixed-size blocks
    let block_array = module(&[
        ins(21, &[20, 32, 0]),
        ins(29, &[21, 20]),
        ins(30, &[22, 21]),
        ins(43, &[20, 25, 4]),
        ins(28, &[26, 22, 25]),
        ins(32, &[23, 2, 26]),
        ins(59, &[23, 24, 2]),
    ]);
    assert_eq!(
        fs_facts(&block_array).unwrap().unbounded_reads,
        PN_PSO_UNBOUNDED_BUFFER
    );
    let runtime_of_blocks = module(&[
        ins(21, &[20, 32, 0]),
        ins(30, &[22, 20]),
        ins(29, &[26, 22]),
        ins(32, &[23, 12, 26]),
        ins(59, &[23, 24, 12]),
    ]);
    assert_eq!(
        fs_facts(&runtime_of_blocks).unwrap().unbounded_reads,
        PN_PSO_UNBOUNDED_BUFFER
    );
    // a uniform buffer of fixed size is bounded
    let ubo = module(&[
        ins(21, &[20, 32, 0]),
        ins(30, &[22, 20]),
        ins(32, &[23, 2, 22]),
        ins(59, &[23, 24, 2]),
    ]);
    assert_eq!(fs_facts(&ubo).unwrap().unbounded_reads, 0);
    let bda = module(&[ins(21, &[20, 32, 0]), ins(32, &[40, 5349, 20])]);
    assert_eq!(
        fs_facts(&bda).unwrap().unbounded_reads,
        PN_PSO_UNBOUNDED_BUFFER
    );
    assert!(fs_facts(&[1, 2, 3]).is_none());
}

#[test]
fn cache_by_key_reads_other_words_again_and_unknown_stays_unknown() {
    let kill = module(&[ins(252, &[])]);
    let plain = module(&[ins(253, &[])]);
    let mut f = PnPsoFsFacts::default();
    // SAFETY: valid module words and an output struct.
    unsafe {
        assert!(
            !pn_pso_facts_get(0x1234_5678_9abc, &mut f),
            "never noted: unknown"
        );
        pn_pso_facts_note(0x1234_5678_9abc, kill.as_ptr(), kill.len());
        assert!(pn_pso_facts_get(0x1234_5678_9abc, &mut f));
        assert!(f.discard);
        pn_pso_facts_note(0x1234_5678_9abc, kill.as_ptr(), kill.len());
        assert!(
            pn_pso_facts_get(0x1234_5678_9abc, &mut f) && f.discard,
            "the same words: kept"
        );
        pn_pso_facts_note(0x1234_5678_9abc, plain.as_ptr(), plain.len());
        assert!(pn_pso_facts_get(0x1234_5678_9abc, &mut f));
    }
    assert!(!f.discard, "other words under the key: read again");
    let not_spirv = [1u32, 2, 3, 4, 5, 6];
    // SAFETY: readable words and an output struct.
    unsafe {
        pn_pso_facts_note(0x1234_5678_9abc, not_spirv.as_ptr(), not_spirv.len());
        assert!(
            !pn_pso_facts_get(0x1234_5678_9abc, &mut f),
            "words that are not a module: unknown"
        );
    }
}

/// Builds a fragment module containing the synthetic `SPEC_ALPHA_FUNC` (`SpecId 1`) alpha-test
/// `OpKill` chain comparing `SpecId 1` against `cmp_fn`, plus optional extra body instructions.
fn alpha_test_module(cmp_fn: u32, extra: &[Vec<u32>]) -> Vec<u32> {
    let mut body = vec![
        ins(71, &[10, 1, 1]),           // OpDecorate %spec SpecId 1
        ins(21, &[1, 32, 0]),           // %u32 = OpTypeInt 32 0
        ins(20, &[2]),                  // %bool = OpTypeBool
        ins(50, &[1, 10, 0]),           // %spec = OpSpecConstant %u32 0
        ins(43, &[1, 11, cmp_fn]),      // %fn = OpConstant %u32 cmp_fn
        ins(41, &[2, 12]),              // %true = OpConstantTrue %bool
        ins(42, &[2, 13]),              // %false = OpConstantFalse %bool
        ins(54, &[3, 4, 0, 5]),         // OpFunction (entry)
        ins(248, &[20]),                // OpLabel %entry
        ins(170, &[2, 30, 10, 11]),     // %is_fn = OpIEqual %bool %spec %fn
        ins(169, &[2, 31, 30, 13, 12]), // %res = OpSelect %bool %is_fn %false %true
        ins(247, &[22, 0]),             // OpSelectionMerge %ok 0
        ins(250, &[31, 22, 21]),        // OpBranchConditional %res %ok %kill
        ins(248, &[21]),                // OpLabel %kill
        ins(252, &[]),                  // OpKill
        ins(248, &[22]),                // OpLabel %ok
    ];
    body.extend_from_slice(extra);
    body.push(ins(253, &[])); // OpReturn
    body.push(ins(56, &[])); // OpFunctionEnd
    module(&body)
}

#[test]
fn synthetic_alpha_test_kill_is_ignored_when_alpha_test_off_or_always() {
    for cmp_fn in 1..=7 {
        let m = alpha_test_module(cmp_fn, &[]);
        assert!(
            !fs_facts(&m).unwrap().discard,
            "cmp_fn={cmp_fn} synthetic alpha-test OpKill must not mark discard"
        );
    }
}

#[test]
fn synthetic_alpha_test_with_real_reachable_kill_sets_discard() {
    let m = alpha_test_module(
        2,
        &[
            ins(250, &[99, 23, 24]), // arbitrary branch to %real_kill
            ins(248, &[23]),
            ins(252, &[]),
            ins(248, &[24]),
        ],
    );
    assert!(fs_facts(&m).unwrap().discard);
}

#[test]
fn synthetic_alpha_test_kill_label_targeted_elsewhere_sets_discard() {
    let m = alpha_test_module(2, &[ins(249, &[21])]); // OpBranch %kill
    assert!(fs_facts(&m).unwrap().discard);
}

#[test]
fn alpha_test_comparing_against_zero_or_always_stays_conservative() {
    for cmp_fn in [0, 8] {
        let m = alpha_test_module(cmp_fn, &[]);
        assert!(
            fs_facts(&m).unwrap().discard,
            "cmp_fn={cmp_fn} must stay conservative"
        );
    }
}

#[test]
fn grouped_builtins_respect_each_targets_storage_class() {
    let mut w = module(&[
        ins(73, &[30]),
        ins(71, &[30, 11, 20]), // SampleMask
        ins(74, &[30, 10, 11]),
        ins(73, &[31]),
        ins(71, &[31, 11, 22]), // FragDepth
        ins(74, &[31, 12]),
        ins(59, &[5, 10, 1]), // input only so far
        ins(59, &[6, 12, 3]),
    ]);
    let f = fs_facts(&w).unwrap();
    assert!(f.depth_write && !f.sample_mask);
    w.extend(ins(59, &[7, 11, 3]));
    let f = fs_facts(&w).unwrap();
    assert!(f.depth_write && f.sample_mask);
}

#[test]
fn grouped_alpha_spec_id_filters_only_the_synthetic_kill() {
    for (cmp, discard) in [(2, false), (8, true)] {
        let mut w = alpha_test_module(cmp, &[]);
        w.splice(
            5..9,
            [ins(73, &[50]), ins(71, &[50, 1, 1]), ins(74, &[50, 10])].concat(),
        );
        assert_eq!(fs_facts(&w).unwrap().discard, discard);
    }
}
