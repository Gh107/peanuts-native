// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
use rt_pso::quad_shfl::quad_shfl;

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

#[test]
fn quad_shfl_rewrites_in_quad_calls() {
    let (out, sites) = quad_shfl(&QSHFL_FRAG)
        .expect("should succeed")
        .expect("should rewrite");
    assert_eq!(sites, 3);
    assert_eq!(count_op(&out, 366), 2); // OpGroupNonUniformQuadSwap
    assert_eq!(count_op(&out, 365), 1); // OpGroupNonUniformQuadBroadcast
    assert_eq!(count_op(&out, 57), 1); // BFLY 4 call kept

    let mut dirs = Vec::new();
    let mut i = 5;
    while i < out.len() {
        let len = (out[i] >> 16) as usize;
        if (out[i] & 0xffff) == 366 {
            let dir_id = out[i + 5];
            let mut j = 5;
            while j < out.len() {
                let l = (out[j] >> 16) as usize;
                if (out[j] & 0xffff) == 43 && out[j + 2] == dir_id {
                    dirs.push(out[j + 3]);
                }
                j += l;
            }
        }
        i += len;
    }
    assert_eq!(dirs, vec![0, 1]);
}

#[test]
fn quad_shfl_noop_and_malformed() {
    assert!(quad_shfl(&[]).expect("ok").is_none());

    let mut bad = QSHFL_FRAG[..10].to_vec();
    bad[5] = 0x00ff_0011;
    assert!(quad_shfl(&bad).is_err());
}
