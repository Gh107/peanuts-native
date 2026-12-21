// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Tests for img_retype modeled on engine/host/tests/t_android_spvpatch.c.

use core::ffi::{CStr, c_char, c_void};

use rt_pso::img_retype::{img_retype, pn_pso_img_retype_alloc};

unsafe extern "C" {
    fn free(p: *mut c_void);
}

fn ins(op: u32, args: &[u32]) -> Vec<u32> {
    let mut v = vec![((args.len() as u32 + 1) << 16) | op];
    v.extend_from_slice(args);
    v
}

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

/// Storage image (set 0 binding 0, unknown format float 2D) with OpImageRead + OpImageWrite.
fn storage_img_module(format: u32) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 40, 0];
    w.extend(ins(17, &[1]));
    w.extend(ins(14, &[0, 1]));
    w.extend(ins(71, &[20, 34, 0])); // DescriptorSet 0
    w.extend(ins(71, &[20, 33, 0])); // Binding 0
    w.extend(ins(19, &[2])); // void
    w.extend(ins(33, &[3, 2])); // fn()
    w.extend(ins(22, &[4, 32])); // float
    w.extend(ins(23, &[5, 4, 4])); // vec4 float
    w.extend(ins(21, &[6, 32, 1])); // i32
    w.extend(ins(23, &[7, 6, 2])); // ivec2
    w.extend(ins(43, &[6, 8, 0])); // const 0
    w.extend(ins(44, &[7, 9, 8, 8])); // ivec2(0, 0)
    // OpTypeImage %10 %f32 2D depth=0 arrayed=0 ms=0 sampled=2 format
    w.extend(ins(25, &[10, 4, 1, 0, 0, 0, 2, format]));
    w.extend(ins(32, &[11, 0, 10])); // ptr UniformConstant image
    w.extend(ins(59, &[11, 20, 0])); // var %20
    w.extend(ins(54, &[2, 1, 0, 3]));
    w.extend(ins(248, &[21]));
    w.extend(ins(61, &[10, 22, 20])); // OpLoad image
    w.extend(ins(98, &[5, 23, 22, 9])); // OpImageRead
    w.extend(ins(99, &[22, 9, 23])); // OpImageWrite
    w.extend(ins(253, &[]));
    w.extend(ins(56, &[]));
    w
}

/// Combined sampled image (set 0 binding 2, float 2D non-depth) with OpCopyObject + OpImageSampleExplicitLod.
fn tex_module(depth: u32) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 40, 0];
    w.extend(ins(17, &[1]));
    w.extend(ins(14, &[0, 1]));
    w.extend(ins(71, &[20, 34, 0])); // DescriptorSet 0
    w.extend(ins(71, &[20, 33, 2])); // Binding 2
    w.extend(ins(19, &[2])); // void
    w.extend(ins(33, &[3, 2])); // fn()
    w.extend(ins(22, &[4, 32])); // float
    w.extend(ins(23, &[5, 4, 4])); // vec4 float
    w.extend(ins(23, &[6, 4, 2])); // vec2 float
    w.extend(ins(43, &[4, 7, 0])); // 0.0f
    w.extend(ins(44, &[6, 8, 7, 7])); // vec2(0.0)
    w.extend(ins(25, &[10, 4, 1, depth, 0, 0, 1, 0])); // OpTypeImage sampled=1
    w.extend(ins(27, &[11, 10])); // OpTypeSampledImage
    w.extend(ins(32, &[12, 0, 11])); // ptr UniformConstant sampled image
    w.extend(ins(59, &[12, 20, 0])); // var %20
    w.extend(ins(54, &[2, 1, 0, 3]));
    w.extend(ins(248, &[21]));
    w.extend(ins(61, &[11, 22, 20])); // OpLoad
    w.extend(ins(83, &[11, 23, 22])); // OpCopyObject
    w.extend(ins(88, &[5, 24, 23, 8, 2, 7])); // OpImageSampleExplicitLod Lod 0.0
    w.extend(ins(253, &[]));
    w.extend(ins(56, &[]));
    w
}

#[test]
fn retypes_storage_image_read_and_write() {
    let m = storage_img_module(0);
    for (um, sm) in [(1u64, 0u64), (0u64, 1u64)] {
        let out = img_retype(&m, 0, um, sm).expect("ok").expect("rewritten");
        assert_eq!(count_op(&out, 124), 2, "bitcast on read and write");
        assert_eq!(count_op(&out, 25), count_op(&m, 25) + 1, "one integer image type");
        assert!(out[3] > m[3]);
    }
}

#[test]
fn retypes_sampled_texture_through_copy_object() {
    let m = tex_module(0);
    let out = img_retype(&m, 0, 1u64 << 2, 0)
        .expect("ok")
        .expect("rewritten");
    assert_eq!(count_op(&out, 124), 1, "bitcast after sample");
    assert_eq!(count_op(&out, 25), count_op(&m, 25) + 1);
    assert_eq!(count_op(&out, 27), count_op(&m, 27) + 1);
    // OpCopyObject (%23) must have been retyped away from original sampled image type %11.
    let mut i = 5;
    let mut saw_copy = false;
    while i < out.len() {
        let op = out[i] & 0xffff;
        let len = (out[i] >> 16) as usize;
        if op == 83 && len == 4 && out[i + 2] == 23 {
            assert_ne!(out[i + 1], 11);
            saw_copy = true;
        }
        i += len;
    }
    assert!(saw_copy);
}

#[test]
fn refuses_invalid_masks_and_images() {
    let m = storage_img_module(0);
    assert_eq!(img_retype(&[0; 3], 0, 1, 0).unwrap_err(), "not SPIR-V");
    assert_eq!(
        img_retype(&m, 0, 0, 0).unwrap_err(),
        "no image, or an image both uint and int"
    );
    assert_eq!(
        img_retype(&m, 0, 1, 1).unwrap_err(),
        "no image, or an image both uint and int"
    );
    assert_eq!(
        img_retype(&m, 0, 1u64 << 63, 0).unwrap_err(),
        "bindings 0x8000000000000000 are not image or texture variables"
    );
    assert_eq!(
        img_retype(&storage_img_module(1), 0, 1, 0).unwrap_err(),
        "binding 0 is not a float storage image of unknown format or a float texture"
    );
    assert_eq!(
        img_retype(&tex_module(1), 0, 1u64 << 2, 0).unwrap_err(),
        "binding 2 is not a float storage image of unknown format or a float texture"
    );
}

#[test]
fn c_abi_round_trip() {
    let m = storage_img_module(0);
    let mut onw = 0usize;
    let mut err = [0 as c_char; 128];
    // SAFETY: valid input and writable output slots.
    let p = unsafe {
        pn_pso_img_retype_alloc(
            m.as_ptr(),
            m.len(),
            0,
            1,
            0,
            &mut onw,
            err.as_mut_ptr(),
            err.len(),
        )
    };
    assert!(!p.is_null());
    assert_eq!(onw, img_retype(&m, 0, 1, 0).unwrap().unwrap().len());
    // SAFETY: allocated by `malloc`.
    unsafe { free(p.cast::<c_void>()) };

    // SAFETY: empty mask returns null with error text.
    let p_bad = unsafe {
        pn_pso_img_retype_alloc(
            m.as_ptr(),
            m.len(),
            0,
            0,
            0,
            &mut onw,
            err.as_mut_ptr(),
            err.len(),
        )
    };
    assert!(p_bad.is_null());
    // SAFETY: NUL-terminated by call.
    assert_eq!(
        unsafe { CStr::from_ptr(err.as_ptr()) }.to_str().unwrap(),
        "no image, or an image both uint and int"
    );
}
