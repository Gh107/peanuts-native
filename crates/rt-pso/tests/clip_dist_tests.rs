// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
use rt_pso::clip_dist::{
    PN_PSO_CLIP_CAP, PN_PSO_CLIP_STANDALONE, PN_PSO_CLIP_STRUCT_MEMBER, clip_dist_scan,
    lower_clip_dist_fragment, lower_clip_dist_vertex,
};

const SPV_MAGIC: u32 = 0x0723_0203;
const OP_CAPABILITY: u32 = 17;
const OP_ENTRY_POINT: u32 = 15;
const OP_TYPE_VOID: u32 = 19;
const OP_TYPE_FLOAT: u32 = 22;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_ARRAY: u32 = 28;
const OP_TYPE_STRUCT: u32 = 30;
const OP_TYPE_POINTER: u32 = 32;
const OP_TYPE_FUNCTION: u32 = 33;
const OP_CONSTANT: u32 = 43;
const OP_FUNCTION: u32 = 54;
const OP_FUNCTION_END: u32 = 56;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_STORE: u32 = 62;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_DECORATE: u32 = 71;
const OP_MEMBER_DECORATE: u32 = 72;
const OP_F_ORD_LESS_THAN: u32 = 184;
const OP_SELECTION_MERGE: u32 = 247;
const OP_LABEL: u32 = 248;
const OP_BRANCH_CONDITIONAL: u32 = 250;
const OP_KILL: u32 = 252;
const OP_RETURN: u32 = 253;

fn ins(op: u32, operands: &[u32]) -> Vec<u32> {
    let len = operands.len() + 1;
    let mut v = vec![((len as u32) << 16) | op];
    v.extend_from_slice(operands);
    v
}

fn mod_with(bound: u32, body: &[Vec<u32>]) -> Vec<u32> {
    let mut out = vec![SPV_MAGIC, 0x0001_0300, 0, bound, 0];
    for b in body {
        out.extend_from_slice(b);
    }
    out
}

fn has_op(w: &[u32], want: u32) -> bool {
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if w[i] & 0xffff == want {
            return true;
        }
        i += len;
    }
    false
}

fn has_cap(w: &[u32], cap: u32) -> bool {
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if w[i] & 0xffff == OP_CAPABILITY && len == 2 && w[i + 1] == cap {
            return true;
        }
        i += len;
    }
    false
}

#[test]
fn noop_when_clip_distance_absent() {
    let vs = mod_with(
        10,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0]),
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[5]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    assert_eq!(clip_dist_scan(&vs), 0);
    assert_eq!(lower_clip_dist_vertex(&vs, 7).unwrap(), None);
}

#[test]
fn lowers_standalone_clip_distance_output() {
    let vs = mod_with(
        20,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_CAPABILITY, &[32]), // ClipDistance
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0, 10]),
            ins(OP_DECORATE, &[10, 11, 3]), // BuiltIn ClipDistance
            ins(OP_DECORATE, &[11, 30, 0]), // Location 0 already used
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_TYPE_FLOAT, &[3, 32]),
            ins(OP_TYPE_POINTER, &[6, 3, 3]),
            ins(OP_VARIABLE, &[6, 10, 3]),
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[5]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    let scan = clip_dist_scan(&vs);
    assert_eq!(scan & 0xff, PN_PSO_CLIP_CAP | PN_PSO_CLIP_STANDALONE);
    assert_eq!(scan >> 8, 1); // Location 0 is taken -> suggest 1

    let out = lower_clip_dist_vertex(&vs, 1).unwrap().unwrap();
    assert!(!has_cap(&out, 32));
    assert_eq!(clip_dist_scan(&out), 0);
}

#[test]
fn lowers_trailing_gl_per_vertex_clip_distance_member() {
    let vs = mod_with(
        20,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_CAPABILITY, &[32]), // ClipDistance
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0, 12]),
            ins(OP_MEMBER_DECORATE, &[10, 0, 11, 0]), // Position
            ins(OP_MEMBER_DECORATE, &[10, 1, 11, 3]), // ClipDistance (trailing)
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_TYPE_FLOAT, &[3, 32]),
            ins(OP_TYPE_INT, &[5, 32, 0]),
            ins(OP_CONSTANT, &[5, 6, 1]), // array len 1 / member idx 1
            ins(OP_CONSTANT, &[5, 7, 0]), // index 0
            ins(OP_CONSTANT, &[3, 8, 0]), // 0.0f
            ins(OP_TYPE_ARRAY, &[9, 3, 6]),
            ins(OP_TYPE_STRUCT, &[10, 3, 9]),
            ins(OP_TYPE_POINTER, &[11, 3, 10]),
            ins(OP_VARIABLE, &[11, 12, 3]),
            ins(OP_TYPE_POINTER, &[13, 3, 3]),
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[14]),
            ins(OP_ACCESS_CHAIN, &[13, 15, 12, 6, 7]),
            ins(OP_STORE, &[15, 8]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    let scan = clip_dist_scan(&vs);
    assert_eq!(scan & 0xff, PN_PSO_CLIP_CAP | PN_PSO_CLIP_STRUCT_MEMBER);

    let out = lower_clip_dist_vertex(&vs, 4).unwrap().unwrap();
    assert!(!has_cap(&out, 32));
    assert_eq!(clip_dist_scan(&out), 0);
    assert!(has_op(&out, OP_LOAD));
    assert!(has_op(&out, OP_STORE));
    assert!(out[3] > vs[3]);
}

#[test]
fn lowers_fragment_with_kill_on_negative_clip_distance() {
    let fs = mod_with(
        10,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_ENTRY_POINT, &[4, 4, 0x6e69616d, 0]),
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[5]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    let out = lower_clip_dist_fragment(&fs, 4).unwrap().unwrap();
    assert!(has_op(&out, OP_LOAD));
    assert!(has_op(&out, OP_F_ORD_LESS_THAN));
    assert!(has_op(&out, OP_SELECTION_MERGE));
    assert!(has_op(&out, OP_BRANCH_CONDITIONAL));
    assert!(has_op(&out, OP_KILL));
    assert!(out[3] > fs[3]);
}

#[test]
fn lowers_standalone_float_array_to_scalar_output_copying_elem_zero() {
    let vs = mod_with(
        20,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_CAPABILITY, &[32]), // ClipDistance
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0, 12]),
            ins(OP_DECORATE, &[12, 11, 3]), // BuiltIn ClipDistance
            ins(OP_DECORATE, &[14, 30, 0]), // Location 0 already used
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_TYPE_FLOAT, &[3, 32]),
            ins(OP_TYPE_INT, &[5, 32, 0]),
            ins(OP_CONSTANT, &[5, 6, 4]), // array len 4
            ins(OP_CONSTANT, &[5, 7, 0]), // index 0
            ins(OP_CONSTANT, &[3, 8, 0]), // 0.0f
            ins(OP_TYPE_ARRAY, &[9, 3, 6]),
            ins(OP_TYPE_POINTER, &[10, 3, 9]), // Output float[4]*
            ins(OP_TYPE_POINTER, &[11, 3, 3]), // Output float*
            ins(OP_VARIABLE, &[10, 12, 3]),    // standalone Output float[4]
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[13]),
            ins(OP_ACCESS_CHAIN, &[11, 15, 12, 7]),
            ins(OP_STORE, &[15, 8]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );

    let out = lower_clip_dist_vertex(&vs, 3).unwrap().unwrap();
    assert!(!has_cap(&out, 32));
    assert_eq!(clip_dist_scan(&out), 0);
    assert!(out[3] > vs[3]);

    // Walk instructions to verify:
    // - new Output scalar float variable decorated with Location 3
    // - original var %12 became Private (storage class 6)
    // - entry point interface contains the new Output scalar var, not %12
    // - OpAccessChain into %12 uses a Private pointer type
    // - before OpReturn, element [0] is loaded from %12 and stored to the scalar Output var
    let mut loc3_var = None;
    let mut priv_var_12 = false;
    let mut priv_ptr_f32 = None;
    let mut out_ptr_f32 = vec![11u32];
    let mut ptr_to_sc = Vec::new();
    let mut ep_iface = Vec::new();
    let mut saw_ac_12_priv = false;
    let mut saw_load_before_ret = false;
    let mut saw_store_out_before_ret = false;
    let mut last_store_target = 0u32;

    let mut i = 5;
    while i < out.len() {
        let op = out[i] & 0xffff;
        let len = (out[i] >> 16) as usize;
        match op {
            OP_DECORATE if len >= 4 && out[i + 2] == 30 && out[i + 3] == 3 => {
                loc3_var = Some(out[i + 1]);
            }
            OP_TYPE_POINTER if len == 4 => {
                ptr_to_sc.push((out[i + 1], out[i + 2], out[i + 3]));
                if out[i + 2] == 6 && out[i + 3] == 3 {
                    priv_ptr_f32 = Some(out[i + 1]);
                }
                if out[i + 2] == 3 && out[i + 3] == 3 {
                    out_ptr_f32.push(out[i + 1]);
                }
            }
            OP_VARIABLE if len >= 4 && out[i + 2] == 12 => {
                priv_var_12 = out[i + 3] == 6;
            }
            OP_ENTRY_POINT if len >= 5 => {
                ep_iface.extend_from_slice(&out[i + 4..i + len]);
            }
            OP_ACCESS_CHAIN if len >= 5 && out[i + 3] == 12 => {
                if Some(out[i + 1]) == priv_ptr_f32 {
                    saw_ac_12_priv = true;
                }
            }
            OP_LOAD if len >= 4 => {
                saw_load_before_ret = true;
            }
            OP_STORE if len >= 3 => {
                last_store_target = out[i + 1];
            }
            OP_RETURN => {
                saw_store_out_before_ret = Some(last_store_target) == loc3_var;
            }
            _ => {}
        }
        i += len;
    }

    let loc3_var = loc3_var.expect("scalar Output variable decorated with Location 3");
    assert_ne!(loc3_var, 12);
    assert!(priv_var_12, "original array variable %12 must be Private");
    assert!(saw_ac_12_priv, "access chain into %12 must use Private float*");
    assert!(ep_iface.contains(&loc3_var), "entry point interface must include scalar Output");
    assert!(!ep_iface.contains(&12), "entry point interface must not include Private array %12");
    assert!(saw_load_before_ret, "must load element [0] before OpReturn");
    assert!(saw_store_out_before_ret, "must store element [0] to scalar Output before OpReturn");
    // Verify the scalar variable is actually an Output pointer to float (type %3).
    let mut loc3_is_out_scalar_f32 = false;
    let mut j = 5;
    while j < out.len() {
        let op = out[j] & 0xffff;
        let len = (out[j] >> 16) as usize;
        if op == OP_VARIABLE && len >= 4 && out[j + 2] == loc3_var {
            loc3_is_out_scalar_f32 =
                out[j + 3] == 3 && out_ptr_f32.contains(&out[j + 1]) && ptr_to_sc.contains(&(out[j + 1], 3, 3));
        }
        j += len;
    }
    assert!(loc3_is_out_scalar_f32, "new Location 3 variable must be Output float");
}

#[test]
fn standalone_array_copy_object_zero_index_strips_decos_and_preserves_init() {
    let vs = mod_with(
        30,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_CAPABILITY, &[32]), // ClipDistance
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0, 12]),
            ins(OP_DECORATE, &[12, 11, 3]), // BuiltIn ClipDistance
            ins(OP_DECORATE, &[12, 18]),    // Invariant (forbidden on Private)
            ins(OP_DECORATE, &[12, 14]),    // Flat (forbidden on Private)
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_TYPE_FLOAT, &[3, 32]),
            ins(OP_TYPE_INT, &[5, 32, 0]),
            ins(OP_CONSTANT, &[5, 6, 4]), // array len 4
            ins(OP_CONSTANT, &[5, 7, 0]), // index 0
            ins(OP_CONSTANT, &[3, 8, 0]), // 0.0f
            ins(OP_TYPE_ARRAY, &[9, 3, 6]),
            ins(44, &[9, 18, 8, 8, 8, 8]),      // OpConstantComposite float[4]
            ins(OP_TYPE_POINTER, &[10, 3, 9]),  // Output float[4]*
            ins(OP_TYPE_POINTER, &[11, 3, 3]),  // Output float*
            ins(OP_VARIABLE, &[10, 12, 3, 18]), // with initializer %18
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[13]),
            ins(83, &[10, 16, 12]),                  // OpCopyObject %16 = %12
            ins(OP_ACCESS_CHAIN, &[10, 17, 16]),     // 0-index OpAccessChain %17 = %16
            ins(OP_ACCESS_CHAIN, &[11, 15, 17, 7]),  // OpAccessChain %15 = &%17[0]
            ins(OP_STORE, &[15, 8]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    let out = lower_clip_dist_vertex(&vs, 2).unwrap().unwrap();
    assert!(!has_cap(&out, 32));

    let mut priv_ptr_arr = None;
    let mut priv_ptr_f32 = None;
    let mut var_12_init = None;
    let mut var_12_forbidden_deco = false;
    let mut copy_16_ty = None;
    let mut ac_17_ty = None;
    let mut ac_15_ty = None;
    let mut i = 5;
    while i < out.len() {
        let op = out[i] & 0xffff;
        let len = (out[i] >> 16) as usize;
        match op {
            OP_TYPE_POINTER if len == 4 && out[i + 2] == 6 && out[i + 3] == 9 => {
                priv_ptr_arr = Some(out[i + 1]);
            }
            OP_TYPE_POINTER if len == 4 && out[i + 2] == 6 && out[i + 3] == 3 => {
                priv_ptr_f32 = Some(out[i + 1]);
            }
            OP_DECORATE if len >= 3 && out[i + 1] == 12 => {
                if matches!(out[i + 2], 11 | 13 | 14 | 18 | 29 | 30) {
                    var_12_forbidden_deco = true;
                }
            }
            OP_VARIABLE if len >= 4 && out[i + 2] == 12 => {
                assert_eq!(out[i + 3], 6);
                var_12_init = (len == 5).then(|| out[i + 4]);
            }
            83 if len == 4 && out[i + 2] == 16 => copy_16_ty = Some(out[i + 1]),
            OP_ACCESS_CHAIN if len == 4 && out[i + 2] == 17 => ac_17_ty = Some(out[i + 1]),
            OP_ACCESS_CHAIN if len == 5 && out[i + 2] == 15 => ac_15_ty = Some(out[i + 1]),
            _ => {}
        }
        i += len;
    }
    assert!(!var_12_forbidden_deco, "forbidden interface decorations must be stripped from Private var");
    assert_eq!(var_12_init, Some(18), "OpVariable initializer must be preserved");
    assert_eq!(copy_16_ty, priv_ptr_arr);
    assert_eq!(ac_17_ty, priv_ptr_arr);
    assert_eq!(ac_15_ty, priv_ptr_f32);
}

#[test]
fn standalone_array_rejects_multiple_entry_points_and_bad_uses_and_scalar_rejects_non_f32() {
    // Multiple OpEntryPoints must return Err.
    let multi_ep = mod_with(
        20,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_CAPABILITY, &[32]),
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0, 12]),
            ins(OP_ENTRY_POINT, &[0, 14, 0x326e696d, 0, 12]),
            ins(OP_DECORATE, &[12, 11, 3]),
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_TYPE_FLOAT, &[3, 32]),
            ins(OP_TYPE_INT, &[5, 32, 0]),
            ins(OP_CONSTANT, &[5, 6, 4]),
            ins(OP_TYPE_ARRAY, &[9, 3, 6]),
            ins(OP_TYPE_POINTER, &[10, 3, 9]),
            ins(OP_VARIABLE, &[10, 12, 3]),
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[13]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
            ins(OP_FUNCTION, &[1, 14, 0, 2]),
            ins(OP_LABEL, &[15]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    assert!(lower_clip_dist_vertex(&multi_ep, 2).is_err());

    // Passing ClipDistance pointer to OpFunctionCall (opcode 57) must return Err.
    let bad_call = mod_with(
        20,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_CAPABILITY, &[32]),
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0, 12]),
            ins(OP_DECORATE, &[12, 11, 3]),
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_TYPE_FLOAT, &[3, 32]),
            ins(OP_TYPE_INT, &[5, 32, 0]),
            ins(OP_CONSTANT, &[5, 6, 4]),
            ins(OP_TYPE_ARRAY, &[9, 3, 6]),
            ins(OP_TYPE_POINTER, &[10, 3, 9]),
            ins(OP_VARIABLE, &[10, 12, 3]),
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[13]),
            ins(57, &[1, 14, 15, 12]), // OpFunctionCall with %12
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    assert!(lower_clip_dist_vertex(&bad_call, 2).is_err());

    // Scalar fallback must reject non-float Output variable.
    let bad_scalar = mod_with(
        20,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_CAPABILITY, &[32]),
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0, 10]),
            ins(OP_DECORATE, &[10, 11, 3]),
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_TYPE_INT, &[3, 32, 0]),
            ins(OP_TYPE_POINTER, &[6, 3, 3]),
            ins(OP_VARIABLE, &[6, 10, 3]),
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[5]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    assert!(lower_clip_dist_vertex(&bad_scalar, 2).is_err());
}

#[test]
fn lowers_per_vertex_struct_clip_distance_with_unused_trailing_cull_distance() {
    let vs = mod_with(
        30,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_CAPABILITY, &[32]), // ClipDistance
            ins(OP_CAPABILITY, &[33]), // CullDistance
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0, 12]),
            ins(6, &[10, 0, 0x736f70, 0]),  // OpMemberName %10 0 "pos"
            ins(6, &[10, 1, 0x7a7370, 0]),  // OpMemberName %10 1 "psz"
            ins(6, &[10, 2, 0x706c63, 0]),  // OpMemberName %10 2 "clp"
            ins(6, &[10, 3, 0x6c7563, 0]),  // OpMemberName %10 3 "cul"
            ins(OP_MEMBER_DECORATE, &[10, 0, 11, 0]), // Position
            ins(OP_MEMBER_DECORATE, &[10, 1, 11, 1]), // PointSize
            ins(OP_MEMBER_DECORATE, &[10, 2, 11, 3]), // ClipDistance
            ins(OP_MEMBER_DECORATE, &[10, 3, 11, 4]), // CullDistance (unused trailing)
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_TYPE_FLOAT, &[3, 32]),
            ins(23, &[16, 3, 4]), // vec4
            ins(OP_TYPE_INT, &[5, 32, 0]),
            ins(OP_CONSTANT, &[5, 6, 4]), // array len 4
            ins(OP_CONSTANT, &[5, 7, 0]), // index 0
            ins(OP_CONSTANT, &[5, 17, 2]), // member idx 2 (ClipDistance)
            ins(OP_CONSTANT, &[3, 8, 0]), // 0.0f
            ins(OP_TYPE_ARRAY, &[9, 3, 6]), // float[4]
            ins(OP_TYPE_STRUCT, &[10, 16, 3, 9, 9]), // gl_PerVertex
            ins(OP_TYPE_POINTER, &[11, 3, 10]),
            ins(OP_VARIABLE, &[11, 12, 3]),
            ins(OP_TYPE_POINTER, &[13, 3, 3]),
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[14]),
            ins(OP_ACCESS_CHAIN, &[13, 15, 12, 17, 7]),
            ins(OP_STORE, &[15, 8]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    let out = lower_clip_dist_vertex(&vs, 5).unwrap().unwrap();
    assert!(!has_cap(&out, 32), "ClipDistance capability must be dropped");
    assert!(!has_cap(&out, 33), "CullDistance capability must be dropped");
    assert_eq!(clip_dist_scan(&out), 0);

    let mut struct_members = None;
    let mut member_names = Vec::new();
    let mut member_decos = Vec::new();
    let mut i = 5;
    while i < out.len() {
        let op = out[i] & 0xffff;
        let len = (out[i] >> 16) as usize;
        match op {
            OP_TYPE_STRUCT if len >= 2 && out[i + 1] == 10 => {
                struct_members = Some(out[i + 2..i + len].to_vec());
            }
            6 if len >= 4 && out[i + 1] == 10 => member_names.push(out[i + 2]),
            OP_MEMBER_DECORATE if len >= 4 && out[i + 1] == 10 => member_decos.push(out[i + 2]),
            _ => {}
        }
        i += len;
    }
    assert_eq!(struct_members, Some(vec![16, 3]), "struct truncated to Position+PointSize");
    assert_eq!(member_names, vec![0, 1], "OpMemberName for members >= 2 dropped");
    assert_eq!(member_decos, vec![0, 1], "OpMemberDecorate for members >= 2 dropped");
}

#[test]
fn rejects_per_vertex_struct_when_trailing_cull_distance_is_accessed() {
    let vs = mod_with(
        30,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_CAPABILITY, &[32]),
            ins(OP_CAPABILITY, &[33]),
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0, 12]),
            ins(OP_MEMBER_DECORATE, &[10, 0, 11, 0]),
            ins(OP_MEMBER_DECORATE, &[10, 1, 11, 3]), // ClipDistance
            ins(OP_MEMBER_DECORATE, &[10, 2, 11, 4]), // CullDistance
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_TYPE_FLOAT, &[3, 32]),
            ins(OP_TYPE_INT, &[5, 32, 0]),
            ins(OP_CONSTANT, &[5, 6, 1]),
            ins(OP_CONSTANT, &[5, 7, 0]),
            ins(OP_CONSTANT, &[5, 17, 2]), // CullDistance member idx
            ins(OP_CONSTANT, &[3, 8, 0]),
            ins(OP_TYPE_ARRAY, &[9, 3, 6]),
            ins(OP_TYPE_STRUCT, &[10, 3, 9, 9]),
            ins(OP_TYPE_POINTER, &[11, 3, 10]),
            ins(OP_VARIABLE, &[11, 12, 3]),
            ins(OP_TYPE_POINTER, &[13, 3, 3]),
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[14]),
            ins(OP_ACCESS_CHAIN, &[13, 15, 12, 17, 7]),
            ins(OP_STORE, &[15, 8]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    assert!(lower_clip_dist_vertex(&vs, 4).is_err());
}

#[test]
fn lowers_per_vertex_two_step_access_chain_into_private_storage() {
    let vs = mod_with(
        30,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_CAPABILITY, &[32]),
            ins(OP_CAPABILITY, &[33]),
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0, 12]),
            ins(OP_MEMBER_DECORATE, &[10, 0, 11, 0]),
            ins(OP_MEMBER_DECORATE, &[10, 1, 11, 3]), // ClipDistance
            ins(OP_MEMBER_DECORATE, &[10, 2, 11, 4]), // CullDistance (unused)
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_TYPE_FLOAT, &[3, 32]),
            ins(OP_TYPE_INT, &[5, 32, 0]),
            ins(OP_CONSTANT, &[5, 6, 4]),
            ins(OP_CONSTANT, &[5, 7, 0]),
            ins(OP_CONSTANT, &[5, 17, 1]), // ClipDistance member idx
            ins(OP_CONSTANT, &[3, 8, 0]),
            ins(OP_TYPE_ARRAY, &[9, 3, 6]),
            ins(OP_TYPE_STRUCT, &[10, 3, 9, 9]),
            ins(OP_TYPE_POINTER, &[11, 3, 10]),
            ins(OP_TYPE_POINTER, &[18, 3, 9]), // Output float[4]*
            ins(OP_TYPE_POINTER, &[13, 3, 3]), // Output float*
            ins(OP_VARIABLE, &[11, 12, 3]),
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[14]),
            ins(OP_ACCESS_CHAIN, &[18, 19, 12, 17]), // step 1: -> float[4]*
            ins(83, &[18, 20, 19]),                  // OpCopyObject -> float[4]*
            ins(OP_ACCESS_CHAIN, &[13, 15, 20, 7]),  // step 2: -> float*
            ins(OP_STORE, &[15, 8]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    let out = lower_clip_dist_vertex(&vs, 4).unwrap().unwrap();
    assert!(!has_cap(&out, 32));
    assert!(!has_cap(&out, 33));
    assert_eq!(clip_dist_scan(&out), 0);

    let mut priv_ptr_arr = None;
    let mut priv_ptr_f32 = None;
    let mut copy_19_ty = None;
    let mut copy_20_ty = None;
    let mut ac_15_ty = None;
    let mut i = 5;
    while i < out.len() {
        let op = out[i] & 0xffff;
        let len = (out[i] >> 16) as usize;
        match op {
            OP_TYPE_POINTER if len == 4 && out[i + 2] == 6 && out[i + 3] == 9 => {
                priv_ptr_arr = Some(out[i + 1]);
            }
            OP_TYPE_POINTER if len == 4 && out[i + 2] == 6 && out[i + 3] == 3 => {
                priv_ptr_f32 = Some(out[i + 1]);
            }
            83 if len == 4 && out[i + 2] == 19 => copy_19_ty = Some(out[i + 1]),
            83 if len == 4 && out[i + 2] == 20 => copy_20_ty = Some(out[i + 1]),
            OP_ACCESS_CHAIN if len == 5 && out[i + 2] == 15 => ac_15_ty = Some(out[i + 1]),
            _ => {}
        }
        i += len;
    }
    assert_eq!(copy_19_ty, priv_ptr_arr);
    assert_eq!(copy_20_ty, priv_ptr_arr);
    assert_eq!(ac_15_ty, priv_ptr_f32);
}

#[test]
fn per_vertex_rejects_unrecognized_idx_shared_struct_and_deco_groups() {
    // Unrecognized / OpSpecConstant idx0 must be rejected.
    let spec_idx = mod_with(
        30,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_CAPABILITY, &[32]),
            ins(OP_CAPABILITY, &[33]),
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0, 12]),
            ins(OP_MEMBER_DECORATE, &[10, 0, 11, 0]),
            ins(OP_MEMBER_DECORATE, &[10, 1, 11, 3]),
            ins(OP_MEMBER_DECORATE, &[10, 2, 11, 4]),
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_TYPE_FLOAT, &[3, 32]),
            ins(OP_TYPE_INT, &[5, 32, 0]),
            ins(OP_CONSTANT, &[5, 6, 1]),
            ins(OP_CONSTANT, &[5, 7, 0]),
            ins(50, &[5, 17, 2]), // OpSpecConstant
            ins(OP_TYPE_ARRAY, &[9, 3, 6]),
            ins(OP_TYPE_STRUCT, &[10, 3, 9, 9]),
            ins(OP_TYPE_POINTER, &[11, 3, 10]),
            ins(OP_VARIABLE, &[11, 12, 3]),
            ins(OP_TYPE_POINTER, &[13, 3, 3]),
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[14]),
            ins(OP_ACCESS_CHAIN, &[13, 15, 12, 17, 7]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    assert!(lower_clip_dist_vertex(&spec_idx, 4).is_err());

    // Shared struct_ty inside an OpTypeArray must be rejected.
    let shared_arr = mod_with(
        30,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_CAPABILITY, &[32]),
            ins(OP_CAPABILITY, &[33]),
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0, 12]),
            ins(OP_MEMBER_DECORATE, &[10, 0, 11, 0]),
            ins(OP_MEMBER_DECORATE, &[10, 1, 11, 3]),
            ins(OP_MEMBER_DECORATE, &[10, 2, 11, 4]),
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_TYPE_FLOAT, &[3, 32]),
            ins(OP_TYPE_INT, &[5, 32, 0]),
            ins(OP_CONSTANT, &[5, 6, 1]),
            ins(OP_TYPE_ARRAY, &[9, 3, 6]),
            ins(OP_TYPE_STRUCT, &[10, 3, 9, 9]),
            ins(OP_TYPE_ARRAY, &[20, 10, 6]), // gl_PerVertex[1]
            ins(OP_TYPE_POINTER, &[11, 3, 10]),
            ins(OP_VARIABLE, &[11, 12, 3]),
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[14]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    assert!(lower_clip_dist_vertex(&shared_arr, 4).is_err());

    // OpGroupMemberDecorate (opcode 75) must be rejected.
    let deco_grp = mod_with(
        30,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_CAPABILITY, &[32]),
            ins(OP_CAPABILITY, &[33]),
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0, 12]),
            ins(73, &[25]), // OpDecorationGroup
            ins(75, &[25, 10, 2]), // OpGroupMemberDecorate
            ins(OP_MEMBER_DECORATE, &[10, 0, 11, 0]),
            ins(OP_MEMBER_DECORATE, &[10, 1, 11, 3]),
            ins(OP_MEMBER_DECORATE, &[10, 2, 11, 4]),
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_TYPE_FLOAT, &[3, 32]),
            ins(OP_TYPE_INT, &[5, 32, 0]),
            ins(OP_CONSTANT, &[5, 6, 1]),
            ins(OP_TYPE_ARRAY, &[9, 3, 6]),
            ins(OP_TYPE_STRUCT, &[10, 3, 9, 9]),
            ins(OP_TYPE_POINTER, &[11, 3, 10]),
            ins(OP_VARIABLE, &[11, 12, 3]),
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[14]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    assert!(lower_clip_dist_vertex(&deco_grp, 4).is_err());
}

#[test]
fn per_vertex_preserves_cull_cap_when_used_elsewhere_and_checks_entry_store() {
    let vs = mod_with(
        35,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_CAPABILITY, &[32]), // ClipDistance
            ins(OP_CAPABILITY, &[33]), // CullDistance
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0, 12, 22]),
            ins(OP_DECORATE, &[22, 11, 4]), // standalone CullDistance used elsewhere
            ins(OP_MEMBER_DECORATE, &[10, 0, 11, 0]),
            ins(OP_MEMBER_DECORATE, &[10, 1, 11, 3]),
            ins(OP_MEMBER_DECORATE, &[10, 2, 11, 4]),
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_TYPE_FLOAT, &[3, 32]),
            ins(OP_TYPE_INT, &[5, 32, 0]),
            ins(OP_CONSTANT, &[5, 6, 1]),
            ins(OP_CONSTANT, &[5, 7, 0]),
            ins(OP_CONSTANT, &[3, 8, 0]),
            ins(OP_TYPE_ARRAY, &[9, 3, 6]),
            ins(OP_TYPE_STRUCT, &[10, 3, 9, 9]),
            ins(OP_TYPE_POINTER, &[11, 3, 10]),
            ins(OP_VARIABLE, &[11, 12, 3]),
            ins(OP_TYPE_POINTER, &[13, 3, 3]),
            ins(OP_VARIABLE, &[13, 22, 3]),
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[14]),
            ins(OP_ACCESS_CHAIN, &[13, 15, 12, 6, 7]),
            ins(OP_STORE, &[15, 8]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    let out = lower_clip_dist_vertex(&vs, 6).unwrap().unwrap();
    assert!(!has_cap(&out, 32));
    assert!(has_cap(&out, 33), "CullDistance cap must stay when used elsewhere");

    let mut loc6_var = None;
    let mut ep_iface = Vec::new();
    let mut stored_to = Vec::new();
    let mut i = 5;
    while i < out.len() {
        let op = out[i] & 0xffff;
        let len = (out[i] >> 16) as usize;
        match op {
            OP_DECORATE if len >= 4 && out[i + 2] == 30 && out[i + 3] == 6 => {
                loc6_var = Some(out[i + 1]);
            }
            OP_ENTRY_POINT if len >= 5 => {
                ep_iface.extend_from_slice(&out[i + 4..i + len]);
            }
            OP_STORE if len >= 3 => stored_to.push(out[i + 1]),
            _ => {}
        }
        i += len;
    }
    let out_var = loc6_var.expect("Location 6 Output var must exist");
    assert!(ep_iface.contains(&out_var), "EntryPoint must list lowered Output var");
    assert!(stored_to.contains(&out_var), "OpReturn must store to lowered Output var");
}

#[test]
fn spirv_14_plus_lists_private_backing_var_in_entry_point_interface() {
    let ep_vars = |w: &[u32]| {
        let mut iface = Vec::new();
        let mut priv_var = None;
        let mut out_var = None;
        let mut i = 5;
        while i < w.len() {
            let op = w[i] & 0xffff;
            let len = (w[i] >> 16) as usize;
            match op {
                OP_ENTRY_POINT if len >= 5 => iface.extend_from_slice(&w[i + 4..i + len]),
                OP_VARIABLE if len >= 4 && w[i + 3] == 6 => priv_var = Some(w[i + 2]),
                OP_DECORATE if len >= 4 && w[i + 2] == 30 && w[i + 3] == 5 => {
                    out_var = Some(w[i + 1]);
                }
                _ => {}
            }
            i += len;
        }
        (iface, priv_var.expect("Private var"), out_var.expect("Output var"))
    };

    // Case 1: standalone array in SPIR-V 1.3 vs 1.5
    let mut c1_13 = mod_with(
        20,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_CAPABILITY, &[32]),
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0, 12]),
            ins(OP_DECORATE, &[12, 11, 3]),
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_TYPE_FLOAT, &[3, 32]),
            ins(OP_TYPE_INT, &[5, 32, 0]),
            ins(OP_CONSTANT, &[5, 6, 4]),
            ins(OP_CONSTANT, &[5, 7, 0]),
            ins(OP_CONSTANT, &[3, 8, 0]),
            ins(OP_TYPE_ARRAY, &[9, 3, 6]),
            ins(OP_TYPE_POINTER, &[10, 3, 9]),
            ins(OP_TYPE_POINTER, &[11, 3, 3]),
            ins(OP_VARIABLE, &[10, 12, 3]),
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[13]),
            ins(OP_ACCESS_CHAIN, &[11, 15, 12, 7]),
            ins(OP_STORE, &[15, 8]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    let out_c1_13 = lower_clip_dist_vertex(&c1_13, 5).unwrap().unwrap();
    let (iface, priv_v, out_v) = ep_vars(&out_c1_13);
    assert!(iface.contains(&out_v));
    assert!(!iface.contains(&priv_v), "SPIR-V 1.3 must not list Private var");

    c1_13[1] = 0x0001_0500;
    let out_c1_15 = lower_clip_dist_vertex(&c1_13, 5).unwrap().unwrap();
    let (iface, priv_v, out_v) = ep_vars(&out_c1_15);
    assert!(iface.contains(&out_v));
    assert!(iface.contains(&priv_v), "SPIR-V 1.5 must list Private var");

    // Case 2: gl_PerVertex + unused CullDistance in SPIR-V 1.3 vs 1.5
    let mut c2_13 = mod_with(
        30,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_CAPABILITY, &[32]),
            ins(OP_CAPABILITY, &[33]),
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0, 12]),
            ins(OP_MEMBER_DECORATE, &[10, 0, 11, 0]),
            ins(OP_MEMBER_DECORATE, &[10, 1, 11, 3]),
            ins(OP_MEMBER_DECORATE, &[10, 2, 11, 4]),
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_TYPE_FLOAT, &[3, 32]),
            ins(OP_TYPE_INT, &[5, 32, 0]),
            ins(OP_CONSTANT, &[5, 6, 4]),
            ins(OP_CONSTANT, &[5, 7, 0]),
            ins(OP_CONSTANT, &[5, 17, 1]),
            ins(OP_CONSTANT, &[3, 8, 0]),
            ins(OP_TYPE_ARRAY, &[9, 3, 6]),
            ins(OP_TYPE_STRUCT, &[10, 3, 9, 9]),
            ins(OP_TYPE_POINTER, &[11, 3, 10]),
            ins(OP_VARIABLE, &[11, 12, 3]),
            ins(OP_TYPE_POINTER, &[13, 3, 3]),
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[14]),
            ins(OP_ACCESS_CHAIN, &[13, 15, 12, 17, 7]),
            ins(OP_STORE, &[15, 8]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    let out_c2_13 = lower_clip_dist_vertex(&c2_13, 5).unwrap().unwrap();
    let (iface, priv_v, out_v) = ep_vars(&out_c2_13);
    assert!(iface.contains(&out_v));
    assert!(!iface.contains(&priv_v), "SPIR-V 1.3 must not list Private var");

    c2_13[1] = 0x0001_0500;
    let out_c2_15 = lower_clip_dist_vertex(&c2_13, 5).unwrap().unwrap();
    let (iface, priv_v, out_v) = ep_vars(&out_c2_15);
    assert!(iface.contains(&out_v));
    assert!(iface.contains(&priv_v), "SPIR-V 1.5 must list Private var");
}

fn find_private_zero_init(w: &[u32]) -> Option<u32> {
    let mut null_consts = Vec::new();
    let mut priv_init = None;
    let mut i = 5;
    while i < w.len() {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if op == 46 && len == 3 {
            // OpConstantNull %ty %id
            null_consts.push(w[i + 2]);
        } else if op == OP_VARIABLE && len == 5 && w[i + 3] == 6 {
            priv_init = Some(w[i + 4]);
        }
        i += len;
    }
    priv_init.filter(|id| null_consts.contains(id))
}

#[test]
fn literal_operand_matching_var_id_does_not_false_refuse() {
    // Case 1: standalone ClipDistance array var has ID 50 (matches GLSL.std.450 Fma opcode 50)
    // and derived pointer has ID 30 (matches GLSL.std.450 Log2 opcode 30).
    let glsl_name = [0x4c53_4c47, 0x6474_732e, 0x3035_342e, 0];
    let c1 = mod_with(
        60,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_CAPABILITY, &[32]),
            ins(11, &[18, glsl_name[0], glsl_name[1], glsl_name[2], glsl_name[3]]), // OpExtInstImport
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0, 50]),
            ins(OP_DECORATE, &[50, 11, 3]), // BuiltIn ClipDistance
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_TYPE_FLOAT, &[3, 32]),
            ins(OP_TYPE_INT, &[5, 32, 0]),
            ins(OP_CONSTANT, &[5, 6, 4]),
            ins(OP_CONSTANT, &[5, 7, 0]),
            ins(OP_CONSTANT, &[3, 8, 0]),
            ins(OP_TYPE_ARRAY, &[9, 3, 6]),
            ins(OP_TYPE_POINTER, &[10, 3, 9]),
            ins(OP_TYPE_POINTER, &[11, 3, 3]),
            ins(OP_VARIABLE, &[10, 50, 3]),
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[13]),
            ins(OP_ACCESS_CHAIN, &[11, 30, 50, 7]),
            ins(12, &[3, 21, 18, 50, 8, 8, 8]), // OpExtInst Fma (literal 50)
            ins(12, &[3, 22, 18, 30, 21]),      // OpExtInst Log2 (literal 30)
            ins(OP_STORE, &[30, 22]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    let out_c1 = lower_clip_dist_vertex(&c1, 5).unwrap().unwrap();
    assert!(!has_cap(&out_c1, 32));
    assert_eq!(clip_dist_scan(&out_c1), 0);
    assert!(
        find_private_zero_init(&out_c1).is_some(),
        "Case 1 Private var must have OpConstantNull initializer"
    );

    // Case 2: gl_PerVertex var has ID 50 and derived ClipDistance pointer has ID 30.
    let c2 = mod_with(
        60,
        &[
            ins(OP_CAPABILITY, &[1]),
            ins(OP_CAPABILITY, &[32]),
            ins(OP_CAPABILITY, &[33]),
            ins(11, &[18, glsl_name[0], glsl_name[1], glsl_name[2], glsl_name[3]]),
            ins(OP_ENTRY_POINT, &[0, 4, 0x6e69616d, 0, 50]),
            ins(OP_MEMBER_DECORATE, &[10, 0, 11, 0]), // Position
            ins(OP_MEMBER_DECORATE, &[10, 1, 11, 3]), // ClipDistance
            ins(OP_MEMBER_DECORATE, &[10, 2, 11, 4]), // CullDistance (unused)
            ins(OP_TYPE_VOID, &[1]),
            ins(OP_TYPE_FUNCTION, &[2, 1]),
            ins(OP_TYPE_FLOAT, &[3, 32]),
            ins(OP_TYPE_INT, &[5, 32, 0]),
            ins(OP_CONSTANT, &[5, 6, 4]),
            ins(OP_CONSTANT, &[5, 7, 0]),
            ins(OP_CONSTANT, &[5, 17, 1]),
            ins(OP_CONSTANT, &[3, 8, 0]),
            ins(OP_TYPE_ARRAY, &[9, 3, 6]),
            ins(OP_TYPE_STRUCT, &[10, 3, 9, 9]),
            ins(OP_TYPE_POINTER, &[11, 3, 10]),
            ins(OP_VARIABLE, &[11, 50, 3]),
            ins(OP_TYPE_POINTER, &[13, 3, 3]),
            ins(OP_FUNCTION, &[1, 4, 0, 2]),
            ins(OP_LABEL, &[14]),
            ins(OP_ACCESS_CHAIN, &[13, 30, 50, 17, 7]),
            ins(12, &[3, 21, 18, 50, 8, 8, 8]), // OpExtInst Fma (literal 50)
            ins(12, &[3, 22, 18, 30, 21]),      // OpExtInst Log2 (literal 30)
            ins(OP_STORE, &[30, 22]),
            ins(OP_RETURN, &[]),
            ins(OP_FUNCTION_END, &[]),
        ],
    );
    let out_c2 = lower_clip_dist_vertex(&c2, 5).unwrap().unwrap();
    assert!(!has_cap(&out_c2, 32));
    assert!(!has_cap(&out_c2, 33));
    assert_eq!(clip_dist_scan(&out_c2), 0);
    assert!(
        find_private_zero_init(&out_c2).is_some(),
        "Case 2 Private var must have OpConstantNull initializer"
    );
}

#[test]
fn real_switch_declared_only_per_vertex_fixtures_are_noop_and_written_clip_lowers() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/spvn");
    let load_spv = |name: &str| -> Vec<u32> {
        let bytes = std::fs::read(dir.join(name)).expect("fixture exists");
        assert_eq!(bytes.len() % 4, 0);
        bytes
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect()
    };

    for name in [
        "003a98f300733dbb.vs.spv",
        "56b44280a3d68465.vs.spv",
        "89d963640c93098e.vs.spv",
    ] {
        let words = load_spv(name);
        assert_eq!(
            lower_clip_dist_vertex(&words, 16).unwrap(),
            None,
            "{name} declares ClipDistance/CullDistance without accessing them or capability"
        );
    }

    // Mutate a copy of 003a98f300733dbb.vs.spv so it declares OpCapability ClipDistance and writes
    // gl_PerVertex.gl_ClipDistance[0] before OpReturn.
    let mut active = load_spv("003a98f300733dbb.vs.spv");
    let f0_id = active[3];
    let ac_id = f0_id + 1;
    active[3] = f0_id + 2;
    let cap_pos = 5;
    active.splice(cap_pos..cap_pos, ins(OP_CAPABILITY, &[32]));
    let fn_pos = {
        let mut idx = 5;
        loop {
            if active[idx] & 0xffff == OP_FUNCTION {
                break idx;
            }
            idx += (active[idx] >> 16) as usize;
        }
    };
    active.splice(fn_pos..fn_pos, ins(OP_CONSTANT, &[4, f0_id, 0]));
    let ret_pos = {
        let mut idx = fn_pos;
        loop {
            if active[idx] & 0xffff == OP_RETURN {
                break idx;
            }
            idx += (active[idx] >> 16) as usize;
        }
    };
    let mut write_clip = ins(OP_ACCESS_CHAIN, &[317, ac_id, 58, 324, 320]);
    write_clip.extend(ins(OP_STORE, &[ac_id, f0_id]));
    active.splice(ret_pos..ret_pos, write_clip);

    let out = lower_clip_dist_vertex(&active, 16).unwrap().unwrap();
    assert!(!has_cap(&out, 32));
    assert!(!has_cap(&out, 33));
    assert_eq!(clip_dist_scan(&out), 0);
    assert!(
        find_private_zero_init(&out).is_some(),
        "real fixture lowered Private var must have OpConstantNull initializer"
    );
}
