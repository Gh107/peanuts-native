// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
use rt_pso::img_floatize::img_floatize;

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

fn float_unknown_storage_images(w: &[u32]) -> usize {
    let mut f32_ty = 0u32;
    let mut n = 0;
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > w.len() - i {
            break;
        }
        let op = w[i] & 0xffff;
        if op == 22 && len >= 3 && w[i + 2] == 32 {
            f32_ty = w[i + 1];
        } else if op == 25 && len >= 9 && w[i + 2] == f32_ty && w[i + 7] == 2 && w[i + 8] == 0 {
            n += 1;
        }
        i += len;
    }
    n
}

#[test]
fn floatize_raw_and_formatted() {
    let out = img_floatize(&FLOATIZE_CS, 0, (1 << 7) | (1 << 9), 1 << 7, 0)
        .expect("should succeed")
        .expect("should return module");
    assert_eq!(float_unknown_storage_images(&FLOATIZE_CS), 0);
    assert_eq!(float_unknown_storage_images(&out), 1);
    assert_eq!(count_op(&out, 12), count_op(&FLOATIZE_CS, 12) + 4);
    assert!(count_op(&out, 124) >= count_op(&FLOATIZE_CS, 124) + 3);
    assert_eq!(count_op(&out, 17), count_op(&FLOATIZE_CS, 17) + 2);
}

#[test]
fn floatize_bitcast_only() {
    let out = img_floatize(&FLOATIZE_CS, 0, (1 << 7) | (1 << 9), 0, 0)
        .expect("should succeed")
        .expect("should return module");
    assert_eq!(count_op(&out, 12), count_op(&FLOATIZE_CS, 12));
    assert_eq!(float_unknown_storage_images(&out), 1);
}

#[test]
fn floatize_errors() {
    assert!(img_floatize(&[], 0, 1, 0, 0).is_err());
    assert!(img_floatize(&FLOATIZE_CS, 0, 0, 0, 0).is_err());
    assert!(img_floatize(&FLOATIZE_CS, 0, 1 << 8, 0, 0).is_err());

    let mut cut = FLOATIZE_CS[..20].to_vec();
    cut[5] = 0x00ff_0011;
    assert!(img_floatize(&cut, 0, 1 << 7, 0, 0).is_err());
}
