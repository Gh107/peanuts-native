// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Tests for gs_fill.

use rt_pso::gs_fill::gs_fill;

mod modules;
use modules::*;

fn count_op(w: &[u32], op: u32) -> usize {
    let mut i = 5;
    let mut n = 0;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if len == 0 || i + len > w.len() {
            break;
        }
        n += usize::from((w[i] & 0xffff) == op);
        i += len;
    }
    n
}

#[test]
fn fills_culling_geometry_shader_and_skips_streams() {
    let out = gs_fill(&GS_CULL).expect("ok").expect("rewritten");
    assert_eq!(count_op(&out, 218), count_op(&GS_CULL, 218) + 3);
    assert_eq!(count_op(&out, 219), count_op(&GS_CULL, 219) + 1);
    assert_eq!(count_op(&out, 59), count_op(&GS_CULL, 59) + 1);
    assert_eq!(count_op(&out, 247), count_op(&GS_CULL, 247) + 1);
    assert!(out[3] > GS_CULL[3]);

    assert!(gs_fill(&GS_CULL_STREAM).expect("ok").is_none());
}

#[test]
fn handles_errors() {
    assert_eq!(gs_fill(&[0; 3]).unwrap_err(), "not SPIR-V");

    let mut no_ret = GS_CULL.to_vec();
    let ret_pos = no_ret.len() - 2;
    assert_eq!(no_ret[ret_pos], 0x0001_00fd);
    no_ret[ret_pos] = 0x0001_00ff; // OpUnreachable instead of OpReturn
    assert_eq!(
        gs_fill(&no_ret).unwrap_err(),
        "no OpReturn in the entry function"
    );
}
