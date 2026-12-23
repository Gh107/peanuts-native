// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Tests for gs_link.

use rt_pso::gs_link::{gs_link, unmet};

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

fn storage_of(w: &[u32], id: u32) -> Option<u32> {
    let mut i = 5;
    while i < w.len() {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if op == 59 && len >= 4 && w[i + 2] == id {
            return Some(w[i + 3]);
        }
        i += len;
    }
    None
}

fn first_body(w: &[u32]) -> usize {
    let mut i = 5;
    while i < w.len() {
        if (w[i] & 0xffff) == 54 {
            return i;
        }
        i += (w[i] >> 16) as usize;
    }
    panic!("no OpFunction");
}

#[test]
fn reuses_existing_gs_input_array() {
    let (out, copied, nulled) = gs_link(&GS_REUSE_IN, &VS_LOC0, &FS_LOC0)
        .expect("ok")
        .expect("linked");
    assert_eq!((copied, nulled), (1, 0));
    let mut in_loc0_vars = 0;
    let mut i = 5;
    while i < out.len() {
        let op = out[i] & 0xffff;
        let len = (out[i] >> 16) as usize;
        if op == 71
            && len >= 4
            && out[i + 2] == 30
            && out[i + 3] == 0
            && storage_of(&out, out[i + 1]) == Some(1)
        {
            in_loc0_vars += 1;
        }
        i += len;
    }
    assert_eq!(in_loc0_vars, 1);
    assert_eq!(count_op(&out, 218), count_op(&GS_REUSE_IN, 218));
    assert_eq!(
        count_op(&out, 62),
        count_op(&GS_REUSE_IN, 62) + count_op(&GS_REUSE_IN, 218)
    );
}

#[test]
fn nulls_missing_vs_output_and_handles_noop_and_corrupt_body() {
    // Minimal VS with no outputs.
    let vs_empty = [
        0x0723_0203, 0x0001_0300, 0, 10, 0, 0x0002_0013, 1, 0x0003_0021, 2, 1, 0x0005_0036, 1, 3,
        0, 2, 0x0002_00f8, 4, 0x0001_00fd, 0x0001_0038,
    ];
    let (out, copied, nulled) = gs_link(&GS_REUSE_IN, &vs_empty, &FS_LOC0)
        .expect("ok")
        .expect("linked");
    assert_eq!((copied, nulled), (0, 1));
    assert_eq!(count_op(&out, 46), 1, "one OpConstantNull");

    // FS with no inputs: nothing to add.
    assert!(gs_link(&GS_REUSE_IN, &VS_LOC0, &vs_empty).expect("ok").is_none());

    // Corrupt body instruction lengths (0 and 0x4000).
    let at = first_body(&GS_REUSE_IN);
    for bad_len in [0u32, 0x4000] {
        let mut m = GS_REUSE_IN.to_vec();
        m[at] = (m[at] & 0xffff) | (bad_len << 16);
        assert_eq!(
            gs_link(&m, &VS_LOC0, &FS_LOC0).unwrap_err(),
            "not SPIR-V (geometry)"
        );
    }
}

#[test]
fn the_locations_that_do_not_meet() {
    let at = |w: &[u32], id, location| {
        let mut w = w.to_vec();
        let i = w.windows(3).position(|x| x == [4 << 16 | 71, id, 30]).unwrap();
        w[i + 3] = location;
        w
    };
    assert_eq!(unmet(&VS_LOC0, &FS_LOC0), Ok([0, 0, 0]));
    assert_eq!(unmet(&VS_LOC0, &at(&FS_LOC0, 2, 3)), Ok([1, 1 << 3, 0]));
    let mut three = FS_LOC0;
    let vector = three.windows(4).position(|x| x == [4 << 16 | 23, 7, 6, 4]).unwrap();
    three[vector + 3] = 3;
    assert_eq!(unmet(&VS_LOC0, &three), Ok([0, 0, 1]), "of another size");
    assert!(unmet(&[1, 2], &FS_LOC0).is_err());
}
