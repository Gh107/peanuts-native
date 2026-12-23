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
