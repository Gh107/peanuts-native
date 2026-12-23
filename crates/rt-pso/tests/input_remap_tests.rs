// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
use rt_pso::input_remap::input_remap;

mod modules;
use modules::*;

fn storage_of(w: &[u32], var: u32) -> Option<u32> {
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > w.len() - i {
            break;
        }
        if (w[i] & 0xffff) == 59 && len >= 4 && w[i + 2] == var {
            return Some(w[i + 3]);
        }
        i += len;
    }
    None
}

fn loc_of(w: &[u32], loc: u32) -> Option<u32> {
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > w.len() - i {
            break;
        }
        if (w[i] & 0xffff) == 71 && len >= 4 && w[i + 2] == 30 && w[i + 3] == loc {
            return Some(w[i + 1]);
        }
        i += len;
    }
    None
}

#[test]
fn remap_moves_and_constifies() {
    let map = (!(0xfu64 << 20) & !(0xfu64 << 24)) | (7u64 << 20) | (8u64 << 24);
    let (out, moved, consts) = input_remap(&SPV_REMAP_FRAG, map)
        .expect("should succeed")
        .expect("should rewrite");
    assert_eq!(loc_of(&out, 7), Some(0x09)); // uv
    assert_eq!(loc_of(&out, 8), Some(0x1b)); // tint
    assert_eq!(loc_of(&out, 5), None);
    assert_eq!(loc_of(&out, 6), None);
    assert_eq!(storage_of(&out, 0x0f), Some(6)); // fade -> Private
    assert_eq!(moved, (1 << 5) | (1 << 6));
    assert_eq!(consts, 1);
}

#[test]
fn remap_identity_and_errors() {
    let identity = 0x6543210u64 | (!0u64 << 28);
    assert!(
        input_remap(&SPV_REMAP_FRAG, identity)
            .expect("ok")
            .is_none()
    );

    let collide = (!(0xfu64 << 20) & !(0xfu64 << 24)) | (7u64 << 20) | (7u64 << 24);
    assert!(input_remap(&SPV_REMAP_FRAG, collide).is_err());

    assert!(input_remap(&[], 0).is_err());

    // Insert an access chain into fade (0x0f) whose result id is past the bound (0x21).
    let mut m = SPV_REMAP_FRAG.to_vec();
    let end = m.len() - 2;
    m.splice(end..end, [(5u32 << 16) | 65, 0x08, 0x10_0000, 0x0f, 0x08]);
    let map = (!(0xfu64 << 20) & !(0xfu64 << 24)) | (7u64 << 20) | (8u64 << 24);
    assert!(input_remap(&m, map).is_err());
}
