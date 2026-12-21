// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
use rt_pso::input_remap::{input_remap, pn_pso_input_remap_alloc};

// Fragment shader from engine/host/tests/t_android_spvpatch.c (SPV_REMAP_FRAG):
// uv at location 5, fade at location 0 (read via access chain), tint at location 6.
const SPV_REMAP_FRAG: &[u32] = &[
    0x07230203, 0x00010300, 0x0008000b, 0x00000021, 0x00000000, 0x00020011, 0x00000001, 0x0006000b,
    0x00000001, 0x4c534c47, 0x6474732e, 0x3035342e, 0x00000000, 0x0003000e, 0x00000000, 0x00000001,
    0x0009000f, 0x00000004, 0x00000004, 0x6e69616d, 0x00000000, 0x00000009, 0x0000000f, 0x0000001a,
    0x0000001b, 0x00030010, 0x00000004, 0x00000007, 0x00030003, 0x00000002, 0x000001c2, 0x00040005,
    0x00000004, 0x6e69616d, 0x00000000, 0x00030005, 0x00000009, 0x00007675, 0x00040005, 0x0000000f,
    0x65646166, 0x00000000, 0x00030005, 0x0000001a, 0x0000006f, 0x00040005, 0x0000001b, 0x746e6974,
    0x00000000, 0x00040047, 0x00000009, 0x0000001e, 0x00000005, 0x00030047, 0x0000000f, 0x0000000d,
    0x00040047, 0x0000000f, 0x0000001e, 0x00000000, 0x00040047, 0x0000001a, 0x0000001e, 0x00000000,
    0x00040047, 0x0000001b, 0x0000001e, 0x00000006, 0x00020013, 0x00000002, 0x00030021, 0x00000003,
    0x00000002, 0x00030016, 0x00000006, 0x00000020, 0x00040017, 0x00000007, 0x00000006, 0x00000004,
    0x00040020, 0x00000008, 0x00000001, 0x00000007, 0x0004003b, 0x00000008, 0x00000009, 0x00000001,
    0x00040015, 0x0000000a, 0x00000020, 0x00000000, 0x0004002b, 0x0000000a, 0x0000000b, 0x00000000,
    0x00040020, 0x0000000c, 0x00000001, 0x00000006, 0x0004003b, 0x00000008, 0x0000000f, 0x00000001,
    0x0004002b, 0x00000006, 0x00000013, 0x3f000000, 0x00020014, 0x00000014, 0x00040020, 0x00000019,
    0x00000003, 0x00000007, 0x0004003b, 0x00000019, 0x0000001a, 0x00000003, 0x0004003b, 0x00000008,
    0x0000001b, 0x00000001, 0x0004002b, 0x0000000a, 0x0000001d, 0x00000001, 0x00050036, 0x00000002,
    0x00000004, 0x00000000, 0x00000003, 0x000200f8, 0x00000005, 0x00050041, 0x0000000c, 0x0000000d,
    0x00000009, 0x0000000b, 0x0004003d, 0x00000006, 0x0000000e, 0x0000000d, 0x00050041, 0x0000000c,
    0x00000010, 0x0000000f, 0x0000000b, 0x0004003d, 0x00000006, 0x00000011, 0x00000010, 0x00050081,
    0x00000006, 0x00000012, 0x0000000e, 0x00000011, 0x000500b8, 0x00000014, 0x00000015, 0x00000012,
    0x00000013, 0x000300f7, 0x00000017, 0x00000000, 0x000400fa, 0x00000015, 0x00000016, 0x00000017,
    0x000200f8, 0x00000016, 0x000100fc, 0x000200f8, 0x00000017, 0x0004003d, 0x00000007, 0x0000001c,
    0x0000001b, 0x00050041, 0x0000000c, 0x0000001e, 0x00000009, 0x0000001d, 0x0004003d, 0x00000006,
    0x0000001f, 0x0000001e, 0x0005008e, 0x00000007, 0x00000020, 0x0000001c, 0x0000001f, 0x0003003e,
    0x0000001a, 0x00000020, 0x000100fd, 0x00010038,
];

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
    let map = (!0u64 & !(0xfu64 << 20) & !(0xfu64 << 24)) | (7u64 << 20) | (8u64 << 24);
    let (out, moved, consts) = input_remap(SPV_REMAP_FRAG, map)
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
fn remap_identity_errors_and_ffi() {
    let identity = 0x6543210u64 | (!0u64 << 28);
    assert!(input_remap(SPV_REMAP_FRAG, identity).expect("ok").is_none());

    let collide = (!0u64 & !(0xfu64 << 20) & !(0xfu64 << 24)) | (7u64 << 20) | (7u64 << 24);
    assert!(input_remap(SPV_REMAP_FRAG, collide).is_err());

    assert!(input_remap(&[], 0).is_err());

    // Insert an access chain into fade (0x0f) whose result id is past the bound (0x21).
    let mut m = SPV_REMAP_FRAG.to_vec();
    let end = m.len() - 2;
    m.splice(end..end, [(5u32 << 16) | 65, 0x08, 0x10_0000, 0x0f, 0x08]);
    let map = (!0u64 & !(0xfu64 << 20) & !(0xfu64 << 24)) | (7u64 << 20) | (8u64 << 24);
    assert!(input_remap(&m, map).is_err());

    let mut err = [0 as core::ffi::c_char; 128];
    let mut out_nw = 0usize;
    let mut moved = 0u32;
    let mut consts = 0u32;
    unsafe extern "C" {
        fn free(p: *mut core::ffi::c_void);
    }
    // SAFETY: valid buffers and matching allocation length.
    unsafe {
        let p = pn_pso_input_remap_alloc(
            SPV_REMAP_FRAG.as_ptr(),
            SPV_REMAP_FRAG.len(),
            map,
            &mut out_nw,
            &mut moved,
            &mut consts,
            err.as_mut_ptr(),
            err.len(),
        );
        assert!(!p.is_null() && moved == ((1 << 5) | (1 << 6)) && consts == 1 && err[0] == 0);
        free(p.cast());

        let q = pn_pso_input_remap_alloc(
            SPV_REMAP_FRAG.as_ptr(),
            SPV_REMAP_FRAG.len(),
            identity,
            &mut out_nw,
            &mut moved,
            &mut consts,
            err.as_mut_ptr(),
            err.len(),
        );
        assert!(q.is_null() && moved == 0 && consts == 0 && err[0] == 0);
    }
}
