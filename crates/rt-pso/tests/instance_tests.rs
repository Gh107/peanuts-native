// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
use rt_pso::instance::{instance, pn_pso_instance_alloc};

fn ins(op: u32, args: &[u32]) -> Vec<u32> {
    let mut v = Vec::with_capacity(args.len() + 1);
    v.push((((args.len() + 1) as u32) << 16) | op);
    v.extend_from_slice(args);
    v
}

/// Builds a synthetic vertex (model=0), fragment (model=4), or compute (model=5) module
/// that reads `vec4 data[4096]` at binding `binding` via an `OpAccessChain`.
#[allow(clippy::too_many_arguments)]
fn build_ubo_module(
    model: u32,
    binding: u32,
    use_u32_idx: bool,
    with_u32_type: bool,
    with_i32_type: bool,
    one_index_chain: bool,
    with_instance_builtin: bool,
    taken_loc: Option<u32>,
    direct_load: bool,
    call_with_var: bool,
) -> Vec<u32> {
    // IDs:
    // 1 = main, 2 = ubo var, 3 = void, 4 = fn()void, 5 = f32, 6 = vec4f,
    // 7 = u32 (optional), 8 = i32 (optional), 9 = arr[4096] vec4f, 10 = struct{arr},
    // 11 = ptr Uniform struct, 12 = ptr Uniform vec4f, 13 = u32 const 0, 14 = u32 const 4096,
    // 15 = i32 const 0, 16 = label, 17 = ptr, 18 = loaded vec4, 19 = extra/builtin var,
    // 20 = helper fn, 21 = helper fn type, 22 = helper label, 23 = ptr Input u32
    let mut w = vec![0x0723_0203, 0x0001_0300, 0x0007_0000, 24, 0];
    w.extend(ins(17, &[1])); // OpCapability Shader
    w.extend(ins(14, &[0, 1])); // OpMemoryModel Logical GLSL450
    w.extend(ins(15, &[model, 1, 0x6e69_616d, 0])); // OpEntryPoint model %1 "main"
    if with_instance_builtin {
        w.extend(ins(71, &[19, 11, 43])); // BuiltIn InstanceIndex
    }
    if let Some(loc) = taken_loc {
        w.extend(ins(71, &[19, 30, loc])); // Location loc
    }
    w.extend(ins(71, &[2, 33, binding])); // Binding
    w.extend(ins(71, &[2, 34, 0])); // DescriptorSet 0
    w.extend(ins(19, &[3])); // OpTypeVoid
    w.extend(ins(33, &[4, 3])); // OpTypeFunction void()
    w.extend(ins(22, &[5, 32])); // OpTypeFloat 32
    w.extend(ins(23, &[6, 5, 4])); // OpTypeVector vec4f
    if with_u32_type {
        w.extend(ins(21, &[7, 32, 0])); // OpTypeInt 32 0
    }
    if with_i32_type {
        w.extend(ins(21, &[8, 32, 1])); // OpTypeInt 32 1
    }
    let len_ty = if with_u32_type { 7 } else { 8 };
    w.extend(ins(43, &[len_ty, 14, 4096])); // array len
    w.extend(ins(28, &[9, 6, 14])); // OpTypeArray vec4f[4096]
    w.extend(ins(30, &[10, 9])); // OpTypeStruct
    w.extend(ins(32, &[11, 2, 10])); // ptr Uniform struct
    w.extend(ins(32, &[12, 2, 6])); // ptr Uniform vec4f
    if with_u32_type {
        w.extend(ins(43, &[7, 13, 0])); // u32 0
    }
    if with_i32_type {
        w.extend(ins(43, &[8, 15, 0])); // i32 0
    }
    w.extend(ins(59, &[11, 2, 2])); // OpVariable Uniform ubo
    if call_with_var {
        w.extend(ins(33, &[21, 3, 11])); // helper(ptr Uniform struct)
    }

    // main()
    w.extend(ins(54, &[3, 1, 0, 4])); // OpFunction
    w.extend(ins(248, &[16])); // OpLabel
    if direct_load {
        w.extend(ins(61, &[10, 18, 2])); // OpLoad whole block
    } else if call_with_var {
        w.extend(ins(57, &[3, 18, 20, 2])); // OpFunctionCall with var
    } else if one_index_chain {
        let zero = if use_u32_idx { 13 } else { 15 };
        w.extend(ins(65, &[12, 17, 2, zero])); // 1-index chain
    } else {
        let member = if with_u32_type { 13 } else { 15 };
        let idx = if use_u32_idx { 13 } else { 15 };
        w.extend(ins(65, &[12, 17, 2, member, idx])); // 2-index chain
        w.extend(ins(61, &[6, 18, 17])); // OpLoad vec4
    }
    w.extend(ins(253, &[])); // OpReturn
    w.extend(ins(56, &[])); // OpFunctionEnd
    w
}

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

fn has_decorate(w: &[u32], id: u32, dec: u32, val: Option<u32>) -> bool {
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > w.len() - i {
            break;
        }
        if (w[i] & 0xffff) == 71 && w[i + 1] == id && w[i + 2] == dec {
            if let Some(v) = val {
                if len >= 4 && w[i + 3] == v {
                    return true;
                }
            } else {
                return true;
            }
        }
        i += len;
    }
    false
}

#[test]
fn instance_vertex_u32_and_i32_indices() {
    let vs = build_ubo_module(0, 3, true, true, true, false, false, None, false, false);
    let out = instance(&vs, 3, 7)
        .expect("should succeed")
        .expect("should return module");
    assert!(out[3] > vs[3]);
    assert_eq!(count_op(&out, 128), 1); // OpIAdd
    assert_eq!(count_op(&out, 61), count_op(&vs, 61) + 1); // added OpLoad of v_in
    assert_eq!(count_op(&out, 124), 1); // OpBitcast to i32
    assert_eq!(count_op(&out, 62), 1); // OpStore to v_out
    // New IDs: p_in=24, v_in=25, p_out=26, v_out=27
    assert!(has_decorate(&out, 25, 30, Some(7)));
    assert!(!has_decorate(&out, 25, 14, None));
    assert!(has_decorate(&out, 27, 30, Some(7)));
    assert!(has_decorate(&out, 27, 14, None));

    // Signed i32 index path (missing u32 type, so u_new is synthesized too)
    let vs_i32 = build_ubo_module(0, 3, false, false, true, false, false, None, false, false);
    let out_i32 = instance(&vs_i32, 3, 9)
        .expect("should succeed")
        .expect("should return module");
    assert_eq!(count_op(&out_i32, 128), 1);
    assert_eq!(count_op(&out_i32, 124), 1);
    assert_eq!(count_op(&out_i32, 21), count_op(&vs_i32, 21) + 1);
}

#[test]
fn instance_fragment_adds_flat_input_only() {
    let fs = build_ubo_module(4, 2, true, true, false, false, false, None, false, false);
    let out = instance(&fs, 2, 5)
        .expect("should succeed")
        .expect("should return module");
    assert_eq!(count_op(&out, 128), 1);
    assert_eq!(count_op(&out, 124), 0); // no i32 type -> no bitcast
    assert_eq!(count_op(&out, 62), 0); // fragment has no output forwarding store
    // New IDs: p_in=24, v_in=25
    assert!(has_decorate(&out, 25, 30, Some(5)));
    assert!(has_decorate(&out, 25, 14, None));
    assert_eq!(count_op(&out, 59), count_op(&fs, 59) + 1);
}

#[test]
fn instance_errors_and_ffi() {
    assert!(instance(&[], 0, 0).is_err());
    let cs = build_ubo_module(5, 3, true, true, false, false, false, None, false, false);
    assert!(instance(&cs, 3, 0).is_err());

    let vs = build_ubo_module(0, 3, true, true, false, false, false, None, false, false);
    assert!(instance(&vs, 99, 0).is_err());

    let taken = build_ubo_module(0, 3, true, true, false, false, false, Some(7), false, false);
    assert!(instance(&taken, 3, 7).is_err());

    let bi = build_ubo_module(0, 3, true, true, false, false, true, None, false, false);
    assert!(instance(&bi, 3, 7).is_err());

    let one = build_ubo_module(0, 3, true, true, false, true, false, None, false, false);
    assert!(instance(&one, 3, 7).is_err());

    let ld = build_ubo_module(0, 3, true, true, false, false, false, None, true, false);
    assert!(instance(&ld, 3, 7).is_err());

    let call = build_ubo_module(0, 3, true, true, false, false, false, None, false, true);
    assert!(instance(&call, 3, 7).is_err());

    let mut err = [0 as core::ffi::c_char; 128];
    let mut out_nw = 0usize;
    unsafe extern "C" {
        fn free(p: *mut core::ffi::c_void);
    }
    // SAFETY: valid buffers and matching allocation length.
    unsafe {
        let p = pn_pso_instance_alloc(
            vs.as_ptr(),
            vs.len(),
            3,
            7,
            &mut out_nw,
            err.as_mut_ptr(),
            err.len(),
        );
        assert!(!p.is_null() && out_nw > vs.len() && err[0] == 0);
        free(p.cast());

        let q = pn_pso_instance_alloc(
            core::ptr::null(),
            0,
            3,
            7,
            &mut out_nw,
            err.as_mut_ptr(),
            err.len(),
        );
        assert!(q.is_null() && err[0] != 0);
    }
}
