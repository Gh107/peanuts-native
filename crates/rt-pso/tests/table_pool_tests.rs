// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
use rt_pso::table_pool::{PnTabPool, table_pool};

mod modules;
use modules::*;

fn count_op(w: &[u32], op: u32) -> usize {
    let mut n = 0;
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > w.len() - i {
            break;
        }
        if (w[i] & 0xffff) == op {
            n += 1;
        }
        i += len;
    }
    n
}

fn non_uniform_count(w: &[u32], id: u32) -> usize {
    let mut n = 0;
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > w.len() - i {
            break;
        }
        if (w[i] & 0xffff) == 71 && len == 3 && w[i + 1] == id && w[i + 2] == 5300 {
            n += 1;
        }
        i += len;
    }
    n
}

#[test]
fn table_pool_fixed_sampler() {
    let t = [PnTabPool {
        binding: 2,
        ubo_binding: 1,
        off: 16,
        sampler_binding: 0,
    }];
    let (out, sites) = table_pool(&TAB_FRAG, &t, 1, 0, 0xf_ffff)
        .expect("should succeed")
        .expect("should rewrite");
    assert_eq!(sites, 2);
    assert_eq!(count_op(&out, 86), 2); // OpSampledImage
    assert_eq!(count_op(&out, 26), 1); // OpTypeSampler
    assert_eq!(count_op(&out, 29), 1); // OpTypeRuntimeArray

    let mut tv = 0u32;
    let mut pool = 0u32;
    let mut tvt = 0u32;
    let mut samp = 0u32;
    let mut i = 5;
    while i < out.len() {
        let len = (out[i] >> 16) as usize;
        let op = out[i] & 0xffff;
        if op == 71 && out[i + 2] == 33 && out[i + 3] == 2 && tv == 0 {
            tv = out[i + 1];
        }
        if op == 71 && out[i + 2] == 34 && out[i + 3] == 1 {
            pool = out[i + 1];
        }
        if op == 26 {
            samp = out[i + 1];
        }
        if op == 59 && out[i + 2] == tv {
            tvt = out[i + 1];
        }
        i += len;
    }
    let mut pointee = 0u32;
    let mut i = 5;
    while i < out.len() {
        let len = (out[i] >> 16) as usize;
        if (out[i] & 0xffff) == 32 && out[i + 1] == tvt {
            pointee = out[i + 3];
        }
        i += len;
    }
    assert!(tv != 0 && pool != 0 && samp != 0 && pointee == samp);

    // Every pool access chain, loaded image, and sampled image carries NonUniform exactly once.
    let mut need = 0usize;
    let mut i = 5;
    while i < out.len() {
        let len = (out[i] >> 16) as usize;
        let op = out[i] & 0xffff;
        let id = if op == 86 || (op == 65 && out[i + 3] == pool) {
            out[i + 2]
        } else if op == 61 {
            let mut used_in_si = false;
            let mut k = 5;
            while k < out.len() {
                let l = (out[k] >> 16) as usize;
                if (out[k] & 0xffff) == 86 && out[k + 3] == out[i + 2] {
                    used_in_si = true;
                }
                k += l;
            }
            if used_in_si { out[i + 2] } else { 0 }
        } else {
            0
        };
        if id != 0 {
            need += 1;
            assert_eq!(non_uniform_count(&out, id), 1);
        }
        i += len;
    }
    assert_eq!(need, 6);
}

#[test]
fn table_pool_combined_handles_and_errors() {
    let combined = [PnTabPool {
        binding: 2,
        ubo_binding: 1,
        off: 16,
        sampler_binding: 1,
    }];
    let (out, sites) = table_pool(&TAB_FRAG, &combined, 1, 0, 0xf_ffff)
        .expect("should succeed")
        .expect("should rewrite");
    assert_eq!(sites, 2);
    assert_eq!(count_op(&out, 29), 2); // image pool + sampler pool

    let mut sp = 0u32;
    let mut i = 5;
    while i < out.len() {
        let len = (out[i] >> 16) as usize;
        if (out[i] & 0xffff) == 71 && len == 4 && out[i + 2] == 33 && out[i + 3] == 1 {
            let cand = out[i + 1];
            let mut k = 5;
            while k < out.len() {
                let l = (out[k] >> 16) as usize;
                if (out[k] & 0xffff) == 71
                    && l == 4
                    && out[k + 1] == cand
                    && out[k + 2] == 34
                    && out[k + 3] == 1
                {
                    sp = cand;
                }
                k += l;
            }
        }
        i += len;
    }
    assert_ne!(sp, 0);
    let mut reads = 0;
    let mut i = 5;
    while i < out.len() {
        let len = (out[i] >> 16) as usize;
        if (out[i] & 0xffff) == 65 && out[i + 3] == sp {
            reads += 1;
            assert_eq!(non_uniform_count(&out, out[i + 2]), 1);
        }
        i += len;
    }
    assert_eq!(reads, 2);

    // No matching array -> Ok(None)
    let none = [PnTabPool {
        binding: 7,
        ubo_binding: 1,
        off: 0,
        sampler_binding: 0,
    }];
    assert!(table_pool(&TAB_FRAG, &none, 1, 0, 0xf_ffff).expect("ok").is_none());
    assert!(table_pool(&TAB_FRAG, &[], 1, 0, 0xf_ffff).expect("ok").is_none());

    // Offset past end of block -> Err
    let past = [PnTabPool {
        binding: 2,
        ubo_binding: 1,
        off: 65536,
        sampler_binding: 0,
    }];
    assert!(table_pool(&TAB_FRAG, &past, 1, 0, 0xf_ffff).is_err());
    assert!(table_pool(&[], &none, 1, 0, 0xf_ffff).is_err());
}
