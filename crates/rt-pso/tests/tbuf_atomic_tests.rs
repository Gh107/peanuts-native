// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Tests for the storage texel buffer atomic SPIR-V rewrite pass.

use core::ffi::c_void;
use std::io::Write;
use std::path::Path;
use std::process::Command;

use rt_pso::tbuf_atomic::{
    pn_pso_tbuf_atomic_desc, pn_pso_tbuf_atomic_rewrite, pn_pso_tbuf_atomic_stage_alloc,
    rewrite_tbuf_atomics, rewrite_tbuf_atomics_base, stage_binding_base,
};

unsafe extern "C" {
    fn free(p: *mut c_void);
}

const SPV_MAGIC: u32 = 0x0723_0203;
const SPV_1_0: u32 = 0x0001_0000;
const SPV_1_3: u32 = 0x0001_0300;
const SPV_1_4: u32 = 0x0001_0400;

const OP_EXTENSION: u32 = 10;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_IMAGE_TEXEL_POINTER: u32 = 60;
const OP_LOAD: u32 = 61;
const OP_STORE: u32 = 62;
const OP_DECORATE: u32 = 71;
const OP_MEMBER_DECORATE: u32 = 72;
const OP_COMPOSITE_CONSTRUCT: u32 = 80;
const OP_COMPOSITE_EXTRACT: u32 = 81;
const OP_IMAGE_READ: u32 = 98;
const OP_IMAGE_WRITE: u32 = 99;
const OP_IMAGE_QUERY_SIZE: u32 = 104;
const OP_VARIABLE: u32 = 59;

const SC_STORAGE_BUFFER: u32 = 12;
const DEC_BLOCK: u32 = 2;
const DEC_ARRAY_STRIDE: u32 = 6;
const DEC_OFFSET: u32 = 35;

const SPIRV_VAL_PATH: &str =
    r"D:\David\Development\OpenSource\devenv\android-sdk\ndk\28.2.13676358\shader-tools\windows-x86_64\spirv-val.exe";

fn ins(op: u32, args: &[u32]) -> Vec<u32> {
    let mut v = vec![((args.len() as u32 + 1) << 16) | op];
    v.extend_from_slice(args);
    v
}

fn spv_str(s: &str) -> Vec<u32> {
    let mut b = s.as_bytes().to_vec();
    b.push(0);
    while b.len() % 4 != 0 {
        b.push(0);
    }
    b.chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn count_op(w: &[u32], target_op: u32) -> usize {
    let mut i = 5;
    let mut n = 0;
    while i < w.len() {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        assert!(len > 0 && i + len <= w.len(), "malformed instruction at {i}");
        if op == target_op {
            n += 1;
        }
        i += len;
    }
    n
}

fn has_decoration(w: &[u32], dec: u32, val: Option<u32>) -> bool {
    let mut i = 5;
    while i < w.len() {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if op == OP_DECORATE && len >= 3 && w[i + 2] == dec {
            match val {
                None => return true,
                Some(v) if len >= 4 && w[i + 3] == v => return true,
                _ => {}
            }
        }
        i += len;
    }
    false
}

fn has_member_offset_zero(w: &[u32]) -> bool {
    let mut i = 5;
    while i < w.len() {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if op == OP_MEMBER_DECORATE && len >= 5 && w[i + 2] == 0 && w[i + 3] == DEC_OFFSET && w[i + 4] == 0 {
            return true;
        }
        i += len;
    }
    false
}

fn var_storage_class(w: &[u32], var_id: u32) -> Option<u32> {
    let mut i = 5;
    while i < w.len() {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if op == OP_VARIABLE && len >= 4 && w[i + 2] == var_id {
            return Some(w[i + 3]);
        }
        i += len;
    }
    None
}

fn count_extension(w: &[u32], name: &str) -> usize {
    let expected = spv_str(name);
    let mut i = 5;
    let mut n = 0;
    while i < w.len() {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if op == OP_EXTENSION && &w[i + 1..i + len] == expected.as_slice() {
            n += 1;
        }
        i += len;
    }
    n
}

fn validate_with_spirv_val(words: &[u32], target_env: &str, label: &str) {
    if !Path::new(SPIRV_VAL_PATH).is_file() {
        eprintln!("skipping spirv-val for {label}: not found at {SPIRV_VAL_PATH}");
        return;
    }
    let tmp = std::env::temp_dir().join(format!(
        "pn_tbuf_atomic_{}_{}.spv",
        label,
        std::process::id()
    ));
    {
        let mut f = std::fs::File::create(&tmp).expect("create temp spv");
        for &word in words {
            f.write_all(&word.to_le_bytes()).expect("write spv");
        }
    }
    let output = Command::new(SPIRV_VAL_PATH)
        .arg("--target-env")
        .arg(target_env)
        .arg(&tmp)
        .output()
        .expect("run spirv-val");
    let _ = std::fs::remove_file(&tmp);
    assert!(
        output.status.success(),
        "spirv-val ({target_env}) failed for {label}:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn validate_bound(words: &[u32]) {
    let bound = words[3];
    let mut i = 5;
    while i < words.len() {
        let op = words[i] & 0xffff;
        let len = (words[i] >> 16) as usize;
        assert!(len > 0 && i + len <= words.len());
        let has_result = matches!(
            op,
            21 | 23 | 25 | 29 | 30 | 32 | 33 | 43 | 44 | 59 | 60 | 61 | 65 | 80 | 81 | 98 | 230 | 234 | 239
        );
        if has_result {
            let rid = match op {
                21 | 23 | 25 | 29 | 30 | 32 | 33 => words[i + 1],
                _ => words[i + 2],
            };
            assert!(rid < bound, "result id {rid} >= bound {bound} for op {op}");
        }
        i += len;
    }
}

/// Knobs for [`build_atomic_tbuf_module`]; the defaults are the common R32ui SPIR-V 1.3 module.
#[derive(Clone, Copy)]
struct TbufSpec {
    version: u32,
    set: Option<u32>,
    binding: u32,
    signed: bool,
    dim: u32,
    fmt: u32,
    sample_val: u32,
    include_rw: bool,
    preexisting_ext: bool,
}

impl Default for TbufSpec {
    fn default() -> Self {
        Self {
            version: SPV_1_3,
            set: Some(0),
            binding: 0,
            signed: false,
            dim: 5,
            fmt: 33,
            sample_val: 0,
            include_rw: false,
            preexisting_ext: false,
        }
    }
}

/// Build a valid compute shader using an R32ui (signed=false, fmt=33) or R32i (signed=true, fmt=24)
/// storage texel buffer with OpImageTexelPointer feeding OpAtomicIAdd, OpAtomicUMax/SMax,
/// and OpAtomicCompareExchange.
fn build_atomic_tbuf_module(spec: &TbufSpec) -> Vec<u32> {
    let TbufSpec {
        version,
        set,
        binding,
        signed,
        dim,
        fmt,
        sample_val,
        include_rw,
        preexisting_ext,
    } = *spec;
    let mut w = vec![SPV_MAGIC, version, 0, 64, 0];
    w.extend(ins(17, &[1])); // Shader
    w.extend(ins(17, &[47])); // ImageBuffer (Dim=5)
    if preexisting_ext {
        let mut ext = vec![];
        ext.extend(spv_str("SPV_KHR_storage_buffer_storage_class"));
        w.extend(ins(OP_EXTENSION, &ext));
    }
    w.extend(ins(14, &[0, 1])); // Logical GLSL450
    let mut ep = vec![5, 1]; // GLCompute %main
    ep.extend(spv_str("main"));
    if version >= SPV_1_4 {
        ep.push(20); // var %20 in interface
    }
    w.extend(ins(15, &ep));
    w.extend(ins(16, &[1, 17, 1, 1, 1])); // LocalSize 1 1 1

    if let Some(s) = set {
        w.extend(ins(OP_DECORATE, &[20, 34, s])); // DescriptorSet
    }
    w.extend(ins(OP_DECORATE, &[20, 33, binding])); // Binding

    // Types
    w.extend(ins(19, &[2])); // void
    w.extend(ins(33, &[3, 2])); // fn()
    w.extend(ins(21, &[4, 32, u32::from(signed)])); // elem (u32 or i32)
    let u32_ty = if signed {
        w.extend(ins(21, &[5, 32, 0])); // u32
        5
    } else {
        4
    };
    w.extend(ins(23, &[6, 4, 4])); // vec4<elem>
    w.extend(ins(25, &[10, 4, dim, 0, 0, 0, 2, fmt])); // OpTypeImage
    w.extend(ins(32, &[11, 0, 10])); // ptr UniformConstant image
    w.extend(ins(32, &[12, 11, 4])); // ptr Image elem

    // Constants
    w.extend(ins(43, &[u32_ty, 13, 0])); // u32 0 (coord/sample)
    w.extend(ins(43, &[u32_ty, 14, 1])); // u32 1 (scope Device = 1)
    w.extend(ins(43, &[u32_ty, 15, 0])); // u32 0 (semantics Relaxed = 0)
    w.extend(ins(43, &[4, 16, 7])); // elem 7
    w.extend(ins(43, &[4, 17, 0])); // elem 0 (comparator)
    w.extend(ins(43, &[u32_ty, 18, sample_val])); // sample operand
    w.extend(ins(43, &[4, 19, 1])); // elem 1

    // Global var
    w.extend(ins(OP_VARIABLE, &[11, 20, 0])); // UniformConstant

    // Function main
    w.extend(ins(54, &[2, 1, 0, 3]));
    w.extend(ins(248, &[30])); // OpLabel
    if include_rw {
        w.extend(ins(OP_LOAD, &[10, 31, 20])); // OpLoad image
    }
    w.extend(ins(OP_IMAGE_TEXEL_POINTER, &[12, 32, 20, 13, 18])); // ptr = texelPtr(var, coord=0, sample)
    w.extend(ins(234, &[4, 33, 32, 14, 15, 16])); // OpAtomicIAdd
    let minmax_op = if signed { 238 } else { 239 }; // OpAtomicSMax / OpAtomicUMax
    w.extend(ins(minmax_op, &[4, 34, 32, 14, 15, 33]));
    w.extend(ins(230, &[4, 35, 32, 14, 15, 15, 34, 17])); // OpAtomicCompareExchange
    if include_rw {
        w.extend(ins(OP_IMAGE_READ, &[6, 36, 31, 13])); // OpImageRead
        w.extend(ins(OP_IMAGE_WRITE, &[31, 13, 36])); // OpImageWrite
    }
    w.extend(ins(253, &[])); // OpReturn
    w.extend(ins(56, &[])); // OpFunctionEnd
    w
}

#[test]
fn fast_path_skips_when_no_texel_pointer() {
    let mut w = vec![SPV_MAGIC, SPV_1_3, 0, 32, 0];
    w.extend(ins(17, &[1]));
    w.extend(ins(17, &[47]));
    w.extend(ins(14, &[0, 1]));
    let mut ep = vec![5, 1];
    ep.extend(spv_str("main"));
    w.extend(ins(15, &ep));
    w.extend(ins(16, &[1, 17, 1, 1, 1]));
    w.extend(ins(19, &[2]));
    w.extend(ins(33, &[3, 2]));
    w.extend(ins(54, &[2, 1, 0, 3]));
    w.extend(ins(248, &[4]));
    w.extend(ins(253, &[]));
    w.extend(ins(56, &[]));
    assert!(rewrite_tbuf_atomics(&w).is_none());
}

#[test]
fn rewrites_r32ui_atomics_and_validates() {
    let m = build_atomic_tbuf_module(&TbufSpec { binding: 5, ..Default::default() });
    validate_with_spirv_val(&m, "vulkan1.1", "r32ui_orig");

    let res = rewrite_tbuf_atomics(&m).expect("rewritten");
    assert_eq!(res.rewritten_bindings, 1u64 << 5);
    assert_eq!(count_op(&res.words, OP_IMAGE_TEXEL_POINTER), 0);
    assert_eq!(count_op(&res.words, OP_ACCESS_CHAIN), 1);
    assert_eq!(var_storage_class(&res.words, 20), Some(SC_STORAGE_BUFFER));
    assert!(has_decoration(&res.words, DEC_BLOCK, None));
    assert!(has_decoration(&res.words, DEC_ARRAY_STRIDE, Some(4)));
    assert!(has_member_offset_zero(&res.words));
    assert_eq!(count_extension(&res.words, "SPV_KHR_storage_buffer_storage_class"), 0);
    validate_bound(&res.words);
    validate_with_spirv_val(&res.words, "vulkan1.1", "r32ui_rewritten");
}

#[test]
fn rewrites_r32i_atomics_and_validates() {
    let m = build_atomic_tbuf_module(&TbufSpec { binding: 3, signed: true, fmt: 24, ..Default::default() });
    validate_with_spirv_val(&m, "vulkan1.1", "r32i_orig");

    let res = rewrite_tbuf_atomics(&m).expect("rewritten");
    assert_eq!(res.rewritten_bindings, 1u64 << 3);
    assert_eq!(count_op(&res.words, OP_IMAGE_TEXEL_POINTER), 0);
    assert_eq!(count_op(&res.words, OP_ACCESS_CHAIN), 1);
    assert_eq!(var_storage_class(&res.words, 20), Some(SC_STORAGE_BUFFER));
    validate_bound(&res.words);
    validate_with_spirv_val(&res.words, "vulkan1.1", "r32i_rewritten");

    // Omitted DescriptorSet defaults to set 0 for eligibility.
    let no_set = build_atomic_tbuf_module(&TbufSpec { set: None, binding: 3, signed: true, fmt: 24, ..Default::default() });
    let res_no_set = rewrite_tbuf_atomics(&no_set).expect("rewritten default set 0");
    assert_eq!(res_no_set.rewritten_bindings, 1u64 << 3);
    assert_eq!(var_storage_class(&res_no_set.words, 20), Some(SC_STORAGE_BUFFER));
}

#[test]
fn rewrites_mixed_texel_pointer_read_and_write() {
    let m = build_atomic_tbuf_module(&TbufSpec { binding: 2, include_rw: true, ..Default::default() });
    validate_with_spirv_val(&m, "vulkan1.1", "mixed_rw_orig");

    let res = rewrite_tbuf_atomics(&m).expect("rewritten");
    assert_eq!(res.rewritten_bindings, 1u64 << 2);
    assert_eq!(count_op(&res.words, OP_IMAGE_TEXEL_POINTER), 0);
    assert_eq!(count_op(&res.words, OP_IMAGE_READ), 0);
    assert_eq!(count_op(&res.words, OP_IMAGE_WRITE), 0);
    assert_eq!(count_op(&res.words, OP_LOAD), 1, "dead image load removed, only read load remains");
    assert_eq!(count_op(&res.words, OP_ACCESS_CHAIN), 3);
    assert_eq!(count_op(&res.words, OP_COMPOSITE_CONSTRUCT), 1);
    assert_eq!(count_op(&res.words, OP_COMPOSITE_EXTRACT), 1);
    assert_eq!(count_op(&res.words, OP_STORE), 1);
    validate_bound(&res.words);
    validate_with_spirv_val(&res.words, "vulkan1.1", "mixed_rw_rewritten");
}

#[test]
fn spirv_1_0_adds_extension_once_and_1_3_skips_it() {
    let m10 = build_atomic_tbuf_module(&TbufSpec { version: SPV_1_0, ..Default::default() });
    let r10 = rewrite_tbuf_atomics(&m10).expect("rewritten 1.0");
    assert_eq!(count_extension(&r10.words, "SPV_KHR_storage_buffer_storage_class"), 1);
    validate_with_spirv_val(&r10.words, "vulkan1.0", "spv10_rewritten");

    let m10_dup = build_atomic_tbuf_module(&TbufSpec { version: SPV_1_0, preexisting_ext: true, ..Default::default() });
    let r10_dup = rewrite_tbuf_atomics(&m10_dup).expect("rewritten 1.0 existing ext");
    assert_eq!(count_extension(&r10_dup.words, "SPV_KHR_storage_buffer_storage_class"), 1);
    validate_with_spirv_val(&r10_dup.words, "vulkan1.0", "spv10_dup_rewritten");

    let m14 = build_atomic_tbuf_module(&TbufSpec { version: SPV_1_4, binding: 1, ..Default::default() });
    let r14 = rewrite_tbuf_atomics(&m14).expect("rewritten 1.4");
    assert_eq!(count_extension(&r14.words, "SPV_KHR_storage_buffer_storage_class"), 0);
    validate_with_spirv_val(&r14.words, "vulkan1.2", "spv14_rewritten");
}

#[test]
fn ineligible_bindings_left_untouched() {
    // set=1
    let s1 = build_atomic_tbuf_module(&TbufSpec { set: Some(1), ..Default::default() });
    assert!(rewrite_tbuf_atomics(&s1).is_none());

    // binding=64
    let b64 = build_atomic_tbuf_module(&TbufSpec { binding: 64, ..Default::default() });
    assert!(rewrite_tbuf_atomics(&b64).is_none());

    // Dim=2D (1)
    let dim2d = build_atomic_tbuf_module(&TbufSpec { dim: 1, ..Default::default() });
    assert!(rewrite_tbuf_atomics(&dim2d).is_none());

    // Format=Rgba32f (1) mismatched with u32
    let rgba32f = build_atomic_tbuf_module(&TbufSpec { fmt: 1, ..Default::default() });
    assert!(rewrite_tbuf_atomics(&rgba32f).is_none());

    // non-zero sample operand
    let sample1 = build_atomic_tbuf_module(&TbufSpec { sample_val: 1, ..Default::default() });
    assert!(rewrite_tbuf_atomics(&sample1).is_none());

    // OpImageQuerySize on the loaded image disqualifies the variable
    let mut q = build_atomic_tbuf_module(&TbufSpec { include_rw: true, ..Default::default() });
    let end_pos = q.len() - 2; // before OpReturn + OpFunctionEnd
    let q_ins = ins(OP_IMAGE_QUERY_SIZE, &[5, 40, 31]);
    q.splice(end_pos..end_pos, q_ins);
    assert!(rewrite_tbuf_atomics(&q).is_none());
}

#[test]
fn mixed_eligible_and_ineligible_rewrites_only_eligible() {
    let mut w = vec![SPV_MAGIC, SPV_1_3, 0, 80, 0];
    w.extend(ins(17, &[1])); // Shader
    w.extend(ins(17, &[47])); // ImageBuffer
    w.extend(ins(17, &[50])); // ImageQuery (for ineligible var %21)
    w.extend(ins(14, &[0, 1])); // Logical GLSL450
    let mut ep = vec![5, 1];
    ep.extend(spv_str("main"));
    w.extend(ins(15, &ep));
    w.extend(ins(16, &[1, 17, 1, 1, 1]));

    // var %20: set 0 binding 4 (eligible R32ui)
    w.extend(ins(OP_DECORATE, &[20, 34, 0]));
    w.extend(ins(OP_DECORATE, &[20, 33, 4]));
    // var %21: set 0 binding 5 (ineligible due to OpImageQuerySize)
    w.extend(ins(OP_DECORATE, &[21, 34, 0]));
    w.extend(ins(OP_DECORATE, &[21, 33, 5]));

    w.extend(ins(19, &[2]));
    w.extend(ins(33, &[3, 2]));
    w.extend(ins(21, &[4, 32, 0])); // u32
    w.extend(ins(25, &[10, 4, 5, 0, 0, 0, 2, 33]));
    w.extend(ins(32, &[11, 0, 10]));
    w.extend(ins(32, &[12, 11, 4]));
    w.extend(ins(43, &[4, 13, 0]));
    w.extend(ins(43, &[4, 14, 1]));

    w.extend(ins(OP_VARIABLE, &[11, 20, 0]));
    w.extend(ins(OP_VARIABLE, &[11, 21, 0]));

    w.extend(ins(54, &[2, 1, 0, 3]));
    w.extend(ins(248, &[30]));
    // Eligible var %20
    w.extend(ins(OP_IMAGE_TEXEL_POINTER, &[12, 31, 20, 13, 13]));
    w.extend(ins(234, &[4, 32, 31, 14, 13, 14]));
    // Ineligible var %21 (also queries size)
    w.extend(ins(OP_LOAD, &[10, 33, 21]));
    w.extend(ins(OP_IMAGE_QUERY_SIZE, &[4, 34, 33]));
    w.extend(ins(OP_IMAGE_TEXEL_POINTER, &[12, 35, 21, 13, 13]));
    w.extend(ins(234, &[4, 36, 35, 14, 13, 14]));
    w.extend(ins(253, &[]));
    w.extend(ins(56, &[]));

    validate_with_spirv_val(&w, "vulkan1.1", "partial_orig");
    let res = rewrite_tbuf_atomics(&w).expect("partial rewrite");
    assert_eq!(res.rewritten_bindings, 1u64 << 4);
    assert_eq!(var_storage_class(&res.words, 20), Some(SC_STORAGE_BUFFER));
    assert_eq!(var_storage_class(&res.words, 21), Some(0)); // stayed UniformConstant
    assert_eq!(count_op(&res.words, OP_IMAGE_TEXEL_POINTER), 1);
    assert_eq!(count_op(&res.words, OP_ACCESS_CHAIN), 1);
    validate_bound(&res.words);
    validate_with_spirv_val(&res.words, "vulkan1.1", "partial_rewritten");
}

#[test]
fn ffi_roundtrip_and_invalid_args() {
    let mut out_ptr: *mut u32 = core::ptr::null_mut();
    let mut out_len: usize = 99;
    let mut out_mask: u64 = 99;

    // Invalid null arguments -> -1
    assert_eq!(
        unsafe { pn_pso_tbuf_atomic_rewrite(core::ptr::null(), 0, &mut out_ptr, &mut out_len, &mut out_mask) },
        -1
    );
    let m = build_atomic_tbuf_module(&TbufSpec { binding: 6, ..Default::default() });
    assert_eq!(
        unsafe { pn_pso_tbuf_atomic_rewrite(m.as_ptr(), m.len(), core::ptr::null_mut(), &mut out_len, &mut out_mask) },
        -1
    );
    assert_eq!(
        unsafe { pn_pso_tbuf_atomic_rewrite(m.as_ptr(), m.len(), &mut out_ptr, core::ptr::null_mut(), &mut out_mask) },
        -1
    );
    assert_eq!(
        unsafe { pn_pso_tbuf_atomic_rewrite(m.as_ptr(), m.len(), &mut out_ptr, &mut out_len, core::ptr::null_mut()) },
        -1
    );

    // Unchanged fast-path -> 0
    let noop = [SPV_MAGIC, SPV_1_3, 0, 8, 0];
    let rc0 = unsafe {
        pn_pso_tbuf_atomic_rewrite(noop.as_ptr(), noop.len(), &mut out_ptr, &mut out_len, &mut out_mask)
    };
    assert_eq!(rc0, 0);
    assert!(out_ptr.is_null());
    assert_eq!(out_len, 0);
    assert_eq!(out_mask, 0);

    // Rewritten -> 1
    let rc1 = unsafe {
        pn_pso_tbuf_atomic_rewrite(m.as_ptr(), m.len(), &mut out_ptr, &mut out_len, &mut out_mask)
    };
    assert_eq!(rc1, 1);
    assert!(!out_ptr.is_null());
    assert!(out_len >= m.len());
    assert_eq!(out_mask, 1u64 << 6);
    let rewritten = unsafe { core::slice::from_raw_parts(out_ptr, out_len) };
    validate_with_spirv_val(rewritten, "vulkan1.1", "ffi_rewritten");
    unsafe { free(out_ptr.cast::<c_void>()) };
}

#[test]
fn barriers_and_op_line_do_not_corrupt_image_write_result_type() {
    let mut w = build_atomic_tbuf_module(&TbufSpec { binding: 2, include_rw: true, ..Default::default() });
    // Insert OpString + OpLine + OpMemoryBarrier + OpControlBarrier referencing id %36 (vec4 result)
    // and unrelated ids so the old blind res_ty[ins[2]] = ins[1] logic would have corrupted %36's type.
    let mut s = vec![40u32];
    s.extend(spv_str("shader.comp"));
    let ep_pos = w.iter().position(|&x| (x & 0xffff) == OP_DECORATE).expect("decorate");
    w.splice(ep_pos..ep_pos, ins(7, &s)); // OpString %40

    // Insert right after existing constants:
    //   %41 = u32 0x108 (AcquireRelease | UniformMemory)
    //   %42 = u32 2 (Workgroup scope for OpControlBarrier)
    let var_pos = w.iter().position(|&x| (x & 0xffff) == OP_VARIABLE).expect("var");
    let mut extra_consts = ins(43, &[4, 41, 0x108]);
    extra_consts.extend(ins(43, &[4, 42, 2]));
    w.splice(var_pos..var_pos, extra_consts);

    let ret_pos = w.len() - 2; // before OpReturn + OpFunctionEnd
    // OpLine %40 36 1 (ins[1]=40, ins[2]=36!)
    // OpMemoryBarrier %14 %41 (Device, AcquireRelease | UniformMemory)
    // OpControlBarrier %42 %42 %41 (Workgroup, Workgroup, AcquireRelease | UniformMemory)
    let mut extra = ins(8, &[40, 36, 1]);
    extra.extend(ins(225, &[14, 41]));
    extra.extend(ins(224, &[42, 42, 41]));
    // Insert right before OpImageWrite (which is at ret_pos - 4: [4<<16|99, 31, 13, 36]).
    let write_pos = ret_pos - 4;
    w.splice(write_pos..write_pos, extra);

    validate_with_spirv_val(&w, "vulkan1.1", "barriers_orig");
    let res = rewrite_tbuf_atomics(&w).expect("rewritten with barriers and OpLine");
    assert_eq!(res.rewritten_bindings, 1u64 << 2);
    assert_eq!(count_op(&res.words, OP_IMAGE_WRITE), 0);
    assert_eq!(count_op(&res.words, OP_COMPOSITE_EXTRACT), 1);
    validate_bound(&res.words);
    validate_with_spirv_val(&res.words, "vulkan1.1", "barriers_rewritten");
}

#[test]
fn truncated_group_decorate_does_not_panic() {
    let mut w = build_atomic_tbuf_module(&TbufSpec { binding: 1, ..Default::default() });
    let dec_pos = w.iter().position(|&x| (x & 0xffff) == OP_DECORATE).expect("decorate");
    // 1-word malformed OpGroupDecorate (74) and OpGroupMemberDecorate (75) must not panic.
    let mut bad = ins(74, &[]);
    bad.extend(ins(75, &[]));
    w.splice(dec_pos..dec_pos, bad);
    let res = rewrite_tbuf_atomics(&w);
    // Should not panic; either rewrites cleanly or skips safely.
    assert!(res.is_some());
}

#[test]
fn rewrites_r32i_with_read_and_write_using_signed_constants() {
    let m = build_atomic_tbuf_module(&TbufSpec { binding: 7, signed: true, fmt: 24, include_rw: true, ..Default::default() });
    validate_with_spirv_val(&m, "vulkan1.1", "r32i_rw_orig");

    let res = rewrite_tbuf_atomics(&m).expect("rewritten r32i rw");
    assert_eq!(res.rewritten_bindings, 1u64 << 7);
    assert_eq!(count_op(&res.words, OP_IMAGE_TEXEL_POINTER), 0);
    assert_eq!(count_op(&res.words, OP_IMAGE_READ), 0);
    assert_eq!(count_op(&res.words, OP_IMAGE_WRITE), 0);
    assert_eq!(count_op(&res.words, OP_COMPOSITE_CONSTRUCT), 1);
    assert_eq!(count_op(&res.words, OP_COMPOSITE_EXTRACT), 1);
    // Verify OpCompositeConstruct uses i32 (%4) constants 0 and 1, not u32 (%5).
    let mut i = 5;
    let mut saw_cc = false;
    while i < res.words.len() {
        let op = res.words[i] & 0xffff;
        let len = (res.words[i] >> 16) as usize;
        if op == OP_COMPOSITE_CONSTRUCT && len == 7 {
            assert_eq!(res.words[i + 4], 17, "expected signed i32 0 constant %17");
            assert_eq!(res.words[i + 5], 17, "expected signed i32 0 constant %17");
            assert_eq!(res.words[i + 6], 19, "expected signed i32 1 constant %19");
            saw_cc = true;
        }
        i += len;
    }
    assert!(saw_cc);
    validate_bound(&res.words);
    validate_with_spirv_val(&res.words, "vulkan1.1", "r32i_rw_rewritten");
}

#[test]
fn constant_null_not_reused_as_struct_member_index() {
    let mut w = vec![SPV_MAGIC, SPV_1_3, 0, 64, 0];
    w.extend(ins(17, &[1])); // Shader
    w.extend(ins(17, &[47])); // ImageBuffer
    w.extend(ins(14, &[0, 1])); // Logical GLSL450
    let mut ep = vec![5, 1];
    ep.extend(spv_str("main"));
    w.extend(ins(15, &ep));
    w.extend(ins(16, &[1, 17, 1, 1, 1]));
    w.extend(ins(OP_DECORATE, &[20, 34, 0]));
    w.extend(ins(OP_DECORATE, &[20, 33, 0]));

    w.extend(ins(19, &[2])); // void
    w.extend(ins(33, &[3, 2])); // fn()
    w.extend(ins(21, &[4, 32, 0])); // u32
    w.extend(ins(25, &[10, 4, 5, 0, 0, 0, 2, 33])); // R32ui buffer image
    w.extend(ins(32, &[11, 0, 10])); // ptr UniformConstant image
    w.extend(ins(32, &[12, 11, 4])); // ptr Image u32

    // ONLY OpConstantNull %4 %13 exists for u32 0 (no OpConstant %4 _ 0!).
    w.extend(ins(46, &[4, 13])); // OpConstantNull u32 %13
    w.extend(ins(43, &[4, 14, 1])); // u32 1 (scope Device)
    w.extend(ins(43, &[4, 16, 7])); // u32 7

    w.extend(ins(OP_VARIABLE, &[11, 20, 0]));
    w.extend(ins(54, &[2, 1, 0, 3]));
    w.extend(ins(248, &[30]));
    w.extend(ins(OP_IMAGE_TEXEL_POINTER, &[12, 32, 20, 13, 13]));
    w.extend(ins(234, &[4, 33, 32, 14, 13, 16])); // OpAtomicIAdd
    w.extend(ins(253, &[]));
    w.extend(ins(56, &[]));

    let res = rewrite_tbuf_atomics(&w).expect("rewritten");
    // OpAccessChain member index MUST be a fresh OpConstant, NOT OpConstantNull %13.
    let mut i = 5;
    let mut saw_ac = false;
    while i < res.words.len() {
        let op = res.words[i] & 0xffff;
        let len = (res.words[i] >> 16) as usize;
        if op == OP_ACCESS_CHAIN && len == 6 {
            assert_ne!(
                res.words[i + 4],
                13,
                "OpConstantNull %13 must not be used as OpAccessChain struct member index"
            );
            saw_ac = true;
        }
        i += len;
    }
    assert!(saw_ac);
    validate_bound(&res.words);
    validate_with_spirv_val(&res.words, "vulkan1.1", "const_null_rewritten");
}

#[test]
fn stage_binding_base_matches_dmsh_abi_vk() {
    assert_eq!(stage_binding_base(0), 0); // VS
    assert_eq!(stage_binding_base(1), 64); // TCS
    assert_eq!(stage_binding_base(2), 128); // TES
    assert_eq!(stage_binding_base(3), 192); // GS
    assert_eq!(stage_binding_base(4), 256); // FS
    assert_eq!(stage_binding_base(5), 0); // CS
    assert_eq!(stage_binding_base(6), 64); // TS
    assert_eq!(stage_binding_base(7), 0); // MS
    assert_eq!(stage_binding_base(255), 0); // unknown fallback
}

#[test]
fn rewrites_fs_and_gs_binding_windows_and_validates() {
    // FS window: 256..319
    let fs_in = build_atomic_tbuf_module(&TbufSpec { binding: 256 + 11, include_rw: true, ..Default::default() });
    let fs_res = rewrite_tbuf_atomics_base(&fs_in, stage_binding_base(4)).expect("fs rewritten");
    assert_eq!(fs_res.rewritten_bindings, 1u64 << 11);
    assert_eq!(count_op(&fs_res.words, OP_IMAGE_TEXEL_POINTER), 0);
    assert_eq!(var_storage_class(&fs_res.words, 20), Some(SC_STORAGE_BUFFER));
    validate_bound(&fs_res.words);
    validate_with_spirv_val(&fs_res.words, "vulkan1.1", "fs_window_rewritten");
    // Out of FS window (binding 255 or 320) -> skipped
    assert!(rewrite_tbuf_atomics_base(
        &build_atomic_tbuf_module(&TbufSpec { binding: 255, ..Default::default() }),
        256
    )
    .is_none());
    assert!(rewrite_tbuf_atomics_base(
        &build_atomic_tbuf_module(&TbufSpec { binding: 320, ..Default::default() }),
        256
    )
    .is_none());

    // GS window: 192..255
    let gs_in = build_atomic_tbuf_module(&TbufSpec { binding: 192 + 63, signed: true, fmt: 24, ..Default::default() });
    let gs_res = rewrite_tbuf_atomics_base(&gs_in, stage_binding_base(3)).expect("gs rewritten");
    assert_eq!(gs_res.rewritten_bindings, 1u64 << 63);
    assert_eq!(count_op(&gs_res.words, OP_IMAGE_TEXEL_POINTER), 0);
    assert_eq!(var_storage_class(&gs_res.words, 20), Some(SC_STORAGE_BUFFER));
    validate_bound(&gs_res.words);
    validate_with_spirv_val(&gs_res.words, "vulkan1.1", "gs_window_rewritten");
}

#[test]
fn stage_alloc_and_desc_ffi_behavior() {
    let mut out_nw: usize = 77;
    let mut out_mask: u64 = 77;

    // Null input zeroes outputs and returns null.
    let p_null = unsafe {
        pn_pso_tbuf_atomic_stage_alloc(core::ptr::null(), 0, 4, &mut out_nw, &mut out_mask)
    };
    assert!(p_null.is_null());
    assert_eq!(out_nw, 0);
    assert_eq!(out_mask, 0);

    // FS module with binding 261 (slot 5 in FS window 256..319).
    let fs_mod = build_atomic_tbuf_module(&TbufSpec { binding: 261, ..Default::default() });
    // Wrong stage (GS = 3, window 192..255) -> null, zeroed outputs.
    let p_wrong = unsafe {
        pn_pso_tbuf_atomic_stage_alloc(fs_mod.as_ptr(), fs_mod.len(), 3, &mut out_nw, &mut out_mask)
    };
    assert!(p_wrong.is_null());
    assert_eq!(out_nw, 0);
    assert_eq!(out_mask, 0);

    // Right stage (FS = 4, window 256..319) -> rewritten malloc buffer.
    let p_ok = unsafe {
        pn_pso_tbuf_atomic_stage_alloc(fs_mod.as_ptr(), fs_mod.len(), 4, &mut out_nw, &mut out_mask)
    };
    assert!(!p_ok.is_null());
    assert!(out_nw >= fs_mod.len());
    assert_eq!(out_mask, 1u64 << 5);
    let rewritten = unsafe { core::slice::from_raw_parts(p_ok, out_nw) };
    validate_with_spirv_val(rewritten, "vulkan1.1", "ffi_stage_fs_rewritten");
    unsafe { free(p_ok.cast::<c_void>()) };

    // pn_pso_tbuf_atomic_desc checks:
    let mask = 1u64 << 5;
    assert_eq!(pn_pso_tbuf_atomic_desc(5, 261, 4, mask), 7); // positive FS hit
    assert_eq!(pn_pso_tbuf_atomic_desc(5, 262, 4, mask), 5); // negative: wrong bit
    assert_eq!(pn_pso_tbuf_atomic_desc(5, 261, 4, 0), 5); // mask = 0
    assert_eq!(pn_pso_tbuf_atomic_desc(4, 261, 4, mask), 4); // wrong desc (UNIFORM_TEXEL_BUFFER)
    assert_eq!(pn_pso_tbuf_atomic_desc(5, 261, 3, mask), 5); // wrong stage window (GS)
    assert_eq!(pn_pso_tbuf_atomic_desc(5, 5, 5, mask), 7); // positive CS hit
    assert_eq!(pn_pso_tbuf_atomic_desc(5, 197, 3, mask), 7); // positive GS hit
    assert_eq!(pn_pso_tbuf_atomic_desc(5, 69, 6, mask), 7); // positive TS hit
}
