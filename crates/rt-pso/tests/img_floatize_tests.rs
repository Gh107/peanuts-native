// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
use rt_pso::img_floatize::{img_floatize, pn_pso_img_floatize_alloc};

// Compute shader from engine/host/tests/t_android_spvpatch.c (FLOATIZE_CS):
// binding 7 = rg32ui uimage3D raw, binding 9 = rgba32ui uimage3D fmt.
const FLOATIZE_CS: &[u32] = &[
    0x07230203, 0x00010300, 0x0008000b, 0x00000038, 0x00000000, 0x00020011, 0x00000001, 0x00020011,
    0x00000031, 0x0006000b, 0x00000001, 0x4c534c47, 0x6474732e, 0x3035342e, 0x00000000, 0x0003000e,
    0x00000000, 0x00000001, 0x0006000f, 0x00000005, 0x00000004, 0x6e69616d, 0x00000000, 0x0000000d,
    0x00060010, 0x00000004, 0x00000011, 0x00000001, 0x00000001, 0x00000001, 0x00030003, 0x00000002,
    0x000001c2, 0x00040005, 0x00000004, 0x6e69616d, 0x00000000, 0x00030005, 0x00000009, 0x00000070,
    0x00080005, 0x0000000d, 0x475f6c67, 0x61626f6c, 0x766e496c, 0x7461636f, 0x496e6f69, 0x00000044,
    0x00030005, 0x00000012, 0x00000061, 0x00030005, 0x00000015, 0x00776172, 0x00030005, 0x00000019,
    0x00000062, 0x00030005, 0x0000001c, 0x00746d66, 0x00040047, 0x0000000d, 0x0000000b, 0x0000001c,
    0x00040047, 0x00000015, 0x00000021, 0x00000007, 0x00040047, 0x00000015, 0x00000022, 0x00000000,
    0x00040047, 0x0000001c, 0x00000021, 0x00000009, 0x00040047, 0x0000001c, 0x00000022, 0x00000000,
    0x00040047, 0x00000037, 0x0000000b, 0x00000019, 0x00020013, 0x00000002, 0x00030021, 0x00000003,
    0x00000002, 0x00040015, 0x00000006, 0x00000020, 0x00000001, 0x00040017, 0x00000007, 0x00000006,
    0x00000003, 0x00040020, 0x00000008, 0x00000007, 0x00000007, 0x00040015, 0x0000000a, 0x00000020,
    0x00000000, 0x00040017, 0x0000000b, 0x0000000a, 0x00000003, 0x00040020, 0x0000000c, 0x00000001,
    0x0000000b, 0x0004003b, 0x0000000c, 0x0000000d, 0x00000001, 0x00040017, 0x00000010, 0x0000000a,
    0x00000004, 0x00040020, 0x00000011, 0x00000007, 0x00000010, 0x00090019, 0x00000013, 0x0000000a,
    0x00000002, 0x00000000, 0x00000000, 0x00000000, 0x00000002, 0x00000023, 0x00040020, 0x00000014,
    0x00000000, 0x00000013, 0x0004003b, 0x00000014, 0x00000015, 0x00000000, 0x00090019, 0x0000001a,
    0x0000000a, 0x00000002, 0x00000000, 0x00000000, 0x00000000, 0x00000002, 0x0000001e, 0x00040020,
    0x0000001b, 0x00000000, 0x0000001a, 0x0004003b, 0x0000001b, 0x0000001c, 0x00000000, 0x00030016,
    0x0000002b, 0x00000020, 0x00040017, 0x0000002c, 0x0000002b, 0x00000003, 0x0004002b, 0x0000002b,
    0x0000002e, 0x3f800000, 0x00040017, 0x0000002f, 0x0000002b, 0x00000004, 0x0004002b, 0x0000000a,
    0x00000036, 0x00000001, 0x0006002c, 0x0000000b, 0x00000037, 0x00000036, 0x00000036, 0x00000036,
    0x00050036, 0x00000002, 0x00000004, 0x00000000, 0x00000003, 0x000200f8, 0x00000005, 0x0004003b,
    0x00000008, 0x00000009, 0x00000007, 0x0004003b, 0x00000011, 0x00000012, 0x00000007, 0x0004003b,
    0x00000011, 0x00000019, 0x00000007, 0x0004003d, 0x0000000b, 0x0000000e, 0x0000000d, 0x0004007c,
    0x00000007, 0x0000000f, 0x0000000e, 0x0003003e, 0x00000009, 0x0000000f, 0x0004003d, 0x00000013,
    0x00000016, 0x00000015, 0x0004003d, 0x00000007, 0x00000017, 0x00000009, 0x00050062, 0x00000010,
    0x00000018, 0x00000016, 0x00000017, 0x0003003e, 0x00000012, 0x00000018, 0x0004003d, 0x0000001a,
    0x0000001d, 0x0000001c, 0x0004003d, 0x00000007, 0x0000001e, 0x00000009, 0x00050062, 0x00000010,
    0x0000001f, 0x0000001d, 0x0000001e, 0x0003003e, 0x00000019, 0x0000001f, 0x0004003d, 0x00000013,
    0x00000020, 0x00000015, 0x0004003d, 0x00000007, 0x00000021, 0x00000009, 0x0004003d, 0x00000010,
    0x00000022, 0x00000012, 0x0004003d, 0x00000010, 0x00000023, 0x00000019, 0x00050080, 0x00000010,
    0x00000024, 0x00000022, 0x00000023, 0x00040063, 0x00000020, 0x00000021, 0x00000024, 0x0004003d,
    0x0000001a, 0x00000025, 0x0000001c, 0x0004003d, 0x00000007, 0x00000026, 0x00000009, 0x0004003d,
    0x00000010, 0x00000027, 0x00000019, 0x0004003d, 0x00000010, 0x00000028, 0x00000012, 0x000500c6,
    0x00000010, 0x00000029, 0x00000027, 0x00000028, 0x0004003d, 0x00000007, 0x0000002a, 0x00000009,
    0x0004006f, 0x0000002c, 0x0000002d, 0x0000002a, 0x00050051, 0x0000002b, 0x00000030, 0x0000002d,
    0x00000000, 0x00050051, 0x0000002b, 0x00000031, 0x0000002d, 0x00000001, 0x00050051, 0x0000002b,
    0x00000032, 0x0000002d, 0x00000002, 0x00070050, 0x0000002f, 0x00000033, 0x00000030, 0x00000031,
    0x00000032, 0x0000002e, 0x0004007c, 0x00000010, 0x00000034, 0x00000033, 0x000500c6, 0x00000010,
    0x00000035, 0x00000029, 0x00000034, 0x00040063, 0x00000025, 0x00000026, 0x00000035, 0x000100fd,
    0x00010038,
];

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
    let out = img_floatize(FLOATIZE_CS, 0, (1 << 7) | (1 << 9), 1 << 7, 0)
        .expect("should succeed")
        .expect("should return module");
    assert_eq!(float_unknown_storage_images(FLOATIZE_CS), 0);
    assert_eq!(float_unknown_storage_images(&out), 1);
    assert_eq!(count_op(&out, 12), count_op(FLOATIZE_CS, 12) + 4);
    assert!(count_op(&out, 124) >= count_op(FLOATIZE_CS, 124) + 3);
    assert_eq!(count_op(&out, 17), count_op(FLOATIZE_CS, 17) + 2);
}

#[test]
fn floatize_bitcast_only() {
    let out = img_floatize(FLOATIZE_CS, 0, (1 << 7) | (1 << 9), 0, 0)
        .expect("should succeed")
        .expect("should return module");
    assert_eq!(count_op(&out, 12), count_op(FLOATIZE_CS, 12));
    assert_eq!(float_unknown_storage_images(&out), 1);
}

#[test]
fn floatize_errors_and_ffi() {
    assert!(img_floatize(&[], 0, 1, 0, 0).is_err());
    assert!(img_floatize(FLOATIZE_CS, 0, 0, 0, 0).is_err());
    assert!(img_floatize(FLOATIZE_CS, 0, 1 << 8, 0, 0).is_err());

    let mut cut = FLOATIZE_CS[..20].to_vec();
    cut[5] = 0x00ff_0011;
    assert!(img_floatize(&cut, 0, 1 << 7, 0, 0).is_err());

    let mut err = [0 as core::ffi::c_char; 128];
    let mut out_nw = 0usize;
    unsafe extern "C" {
        fn free(p: *mut core::ffi::c_void);
    }
    // SAFETY: valid buffers and matching allocation length.
    unsafe {
        let p = pn_pso_img_floatize_alloc(
            FLOATIZE_CS.as_ptr(),
            FLOATIZE_CS.len(),
            0,
            (1 << 7) | (1 << 9),
            1 << 7,
            0,
            &mut out_nw,
            err.as_mut_ptr(),
            err.len(),
        );
        assert!(!p.is_null() && out_nw > FLOATIZE_CS.len() && err[0] == 0);
        free(p.cast());

        let q = pn_pso_img_floatize_alloc(
            core::ptr::null(),
            0,
            0,
            1,
            0,
            0,
            &mut out_nw,
            err.as_mut_ptr(),
            err.len(),
        );
        assert!(q.is_null() && err[0] != 0);
    }
}
