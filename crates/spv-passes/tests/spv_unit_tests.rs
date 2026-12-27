// Peanuts Native — Rust SPIR-V Post-Passes
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Refactored SPIR-V pass pipeline from `packer/vk_android_spv.py` and
// `packer/vk_android_spv_native/spvn.c` by davdxpx, igawa6.

use std::ffi::CStr;
use std::ptr;

use spv_passes::ffi::{
    spvn_abi, spvn_call, spvn_copy, spvn_data, spvn_free, spvn_new, spvn_res, spvn_source, spvn_why,
};
use spv_passes::module::{SPIRV_MAGIC, lit_string};
use spv_passes::{
    P_ALPHA_TEST, P_BLOCK_ROWS, P_BUFFER_TEXTURES_SPLIT, P_CACHE_RAW_LOADS, P_CAPS,
    P_CONST_WRITTEN_OUTPUTS, P_EXTENDED_FORMAT_CAPS, P_EXTS, P_FORMATLESS_STORAGE_CAPS,
    P_FUNCTIONS_NAMED, P_GL_DEPTH, P_HAS_SPEC_ID, P_HMMA_USED, P_IMAGE_ATOMIC, P_IMAGE_WRITES,
    P_INIT_OUTPUTS, P_INS_WORDS, P_INT_OUTPUTS, P_INT_TYPE, P_INTEGER_ONLY_INPUTS, P_IO,
    P_IO_LOCATIONS, P_LOOP_POOL_SEARCH, P_NINS, P_NONUNIFORM_ARRAYS, P_PER_PRIMITIVE_INPUTS,
    P_PRECISE_MINMAX, P_PRIVATE_VIEWPORT_MASK, P_PROMOTE_LOCALS, P_RESOURCES, P_RETYPE_OUTPUTS,
    P_SCALAR_OF, P_SET_BINDING, P_SHUFFLE_PRECHECK, P_STRIP_UNUSED_CAPS, P_SUBGROUP_USED,
    P_TESS_MODES_SET, P_TXQ_EXTRA_COMPONENTS, P_WORKGROUP_PLAIN_ARRAYS, SPVN_ABI_VERSION,
    SPVN_FALLBACK, SpvError, SpvModule,
};

struct SpvBuilder {
    bound: u32,
    ins: Vec<Vec<u32>>,
}

#[allow(dead_code)]
impl SpvBuilder {
    fn new() -> Self {
        Self {
            bound: 1,
            ins: Vec::new(),
        }
    }

    fn id(&mut self) -> u32 {
        let v = self.bound;
        self.bound += 1;
        v
    }

    fn push(&mut self, op: u16, operands: &[u32]) {
        let mut w = Vec::with_capacity(1 + operands.len());
        w.push(((1 + operands.len()) as u32) << 16 | u32::from(op));
        w.extend_from_slice(operands);
        self.ins.push(w);
    }

    fn cap(&mut self, c: u32) {
        self.push(17, &[c]);
    }

    fn ext(&mut self, s: &str) {
        let w = lit_string(s);
        self.push(10, &w);
    }

    fn ext_import(&mut self, s: &str) -> u32 {
        let id = self.id();
        let mut ops = vec![id];
        ops.extend(lit_string(s));
        self.push(11, &ops);
        id
    }

    fn memory_model(&mut self) {
        self.push(14, &[0, 1]);
    }

    fn entry_point(&mut self, model: u32, fid: u32, name: &str, iface: &[u32]) {
        let mut ops = vec![model, fid];
        ops.extend(lit_string(name));
        ops.extend_from_slice(iface);
        self.push(15, &ops);
    }

    fn exec_mode(&mut self, fid: u32, mode: u32, extra: &[u32]) {
        let mut ops = vec![fid, mode];
        ops.extend_from_slice(extra);
        self.push(16, &ops);
    }

    fn name(&mut self, id: u32, s: &str) {
        let mut ops = vec![id];
        ops.extend(lit_string(s));
        self.push(5, &ops);
    }

    fn decorate(&mut self, id: u32, deco: u32, ops: &[u32]) {
        let mut all = vec![id, deco];
        all.extend_from_slice(ops);
        self.push(71, &all);
    }

    fn member_decorate(&mut self, id: u32, member: u32, deco: u32, ops: &[u32]) {
        let mut all = vec![id, member, deco];
        all.extend_from_slice(ops);
        self.push(72, &all);
    }

    fn ty_void(&mut self) -> u32 {
        let id = self.id();
        self.push(19, &[id]);
        id
    }

    fn ty_bool(&mut self) -> u32 {
        let id = self.id();
        self.push(20, &[id]);
        id
    }

    fn ty_int(&mut self, width: u32, signed: u32) -> u32 {
        let id = self.id();
        self.push(21, &[id, width, signed]);
        id
    }

    fn ty_float(&mut self, width: u32) -> u32 {
        let id = self.id();
        self.push(22, &[id, width]);
        id
    }

    fn ty_vec(&mut self, comp: u32, count: u32) -> u32 {
        let id = self.id();
        self.push(23, &[id, comp, count]);
        id
    }

    #[allow(clippy::too_many_arguments)]
    fn ty_image(
        &mut self,
        sampled_ty: u32,
        dim: u32,
        depth: u32,
        arrayed: u32,
        ms: u32,
        sampled: u32,
        fmt: u32,
    ) -> u32 {
        let id = self.id();
        self.push(25, &[id, sampled_ty, dim, depth, arrayed, ms, sampled, fmt]);
        id
    }

    fn ty_sampled_image(&mut self, img: u32) -> u32 {
        let id = self.id();
        self.push(27, &[id, img]);
        id
    }

    fn ty_array(&mut self, elem: u32, len_const: u32) -> u32 {
        let id = self.id();
        self.push(28, &[id, elem, len_const]);
        id
    }

    fn ty_struct(&mut self, members: &[u32]) -> u32 {
        let id = self.id();
        let mut ops = vec![id];
        ops.extend_from_slice(members);
        self.push(30, &ops);
        id
    }

    fn ty_ptr(&mut self, sc: u32, pointee: u32) -> u32 {
        let id = self.id();
        self.push(32, &[id, sc, pointee]);
        id
    }

    fn ty_fn(&mut self, ret: u32, params: &[u32]) -> u32 {
        let id = self.id();
        let mut ops = vec![id, ret];
        ops.extend_from_slice(params);
        self.push(33, &ops);
        id
    }

    fn const_u32(&mut self, ty: u32, val: u32) -> u32 {
        let id = self.id();
        self.push(43, &[ty, id, val]);
        id
    }

    fn var(&mut self, pty: u32, sc: u32) -> u32 {
        let id = self.id();
        self.push(59, &[pty, id, sc]);
        id
    }

    fn build(&self) -> Vec<u8> {
        let mut words = vec![SPIRV_MAGIC, 0x0001_0300, 0, self.bound, 0];
        for x in &self.ins {
            words.extend_from_slice(x);
        }
        let mut out = Vec::with_capacity(words.len() * 4);
        for w in words {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out
    }
}

#[test]
fn rejects_malformed_and_oversized_inputs_without_panic() {
    assert!(matches!(
        SpvModule::parse(&[]),
        Err(SpvError::InvalidModule(_))
    ));
    assert!(matches!(
        SpvModule::parse(&[0u8; 19]),
        Err(SpvError::InvalidModule(_))
    ));
    assert!(matches!(
        SpvModule::parse(&[0u8; 21]),
        Err(SpvError::InvalidModule(_))
    ));
    // Bad magic
    assert!(matches!(
        SpvModule::parse(&[0u8; 20]),
        Err(SpvError::InvalidModule(_))
    ));
    // Oversized bound > 1 << 28
    let mut bad_bound = Vec::new();
    for w in [SPIRV_MAGIC, 0x0001_0300, 0, 0x2000_0000, 0] {
        bad_bound.extend_from_slice(&w.to_le_bytes());
    }
    assert!(matches!(
        SpvModule::parse(&bad_bound),
        Err(SpvError::InvalidModule(_))
    ));
    // Sparse large valid bound (2^28 - 1) must NOT OOM
    let mut sparse_bound = Vec::new();
    for w in [SPIRV_MAGIC, 0x0001_0300, 0, 0x0FFF_FFFF, 0] {
        sparse_bound.extend_from_slice(&w.to_le_bytes());
    }
    assert!(SpvModule::parse(&sparse_bound).is_ok());

    // Zero word count instruction
    let mut zero_wc = Vec::new();
    for w in [SPIRV_MAGIC, 0x0001_0300, 0, 4, 0, 0x0000_0011] {
        zero_wc.extend_from_slice(&w.to_le_bytes());
    }
    assert!(matches!(
        SpvModule::parse(&zero_wc),
        Err(SpvError::InvalidModule(_))
    ));

    // Truncated instruction
    let mut trunc = Vec::new();
    for w in [SPIRV_MAGIC, 0x0001_0300, 0, 4, 0, 0x0003_0011, 1] {
        trunc.extend_from_slice(&w.to_le_bytes());
    }
    assert!(matches!(
        SpvModule::parse(&trunc),
        Err(SpvError::InvalidModule(_))
    ));
}

#[test]
fn ffi_null_safety_and_roundtrip() {
    assert_eq!(spvn_abi(), SPVN_ABI_VERSION);
    let src = unsafe { CStr::from_ptr(spvn_source()) };
    assert!(!src.to_str().unwrap().is_empty());

    unsafe {
        assert!(spvn_new(ptr::null(), 20).is_null());
        assert!(spvn_new([0u8; 4].as_ptr(), 0).is_null());
        spvn_free(ptr::null_mut());
        assert!(spvn_copy(ptr::null()).is_null());
        let mut len = 999usize;
        assert!(spvn_data(ptr::null_mut(), &mut len).is_null());
        assert_eq!(len, 0);
        assert_eq!(
            spvn_call(ptr::null_mut(), P_NINS, ptr::null(), 0),
            SPVN_FALLBACK
        );
        let mut n = 999usize;
        assert!(spvn_res(ptr::null(), &mut n).is_null());
        assert_eq!(n, 0);
        let mut line = 999;
        let why = CStr::from_ptr(spvn_why(ptr::null(), &mut line));
        assert_eq!(line, 0);
        assert_eq!(why.to_str().unwrap(), "");
    }

    let mut b = SpvBuilder::new();
    b.cap(1);
    b.cap(10);
    b.ext("SPV_KHR_storage_buffer_storage_class");
    b.memory_model();
    let void = b.ty_void();
    let fnty = b.ty_fn(void, &[]);
    let fid = b.id();
    b.entry_point(0, fid, "main", &[]);
    b.name(fid, "main");
    b.push(54, &[void, fid, 0, fnty]);
    let lbl = b.id();
    b.push(248, &[lbl]);
    b.push(253, &[]);
    b.push(56, &[]);
    let bytes = b.build();

    unsafe {
        let h = spvn_new(bytes.as_ptr(), bytes.len());
        assert!(!h.is_null());
        assert_eq!(spvn_call(h, P_STRIP_UNUSED_CAPS, ptr::null(), 0), 1);
        let mut n = 0usize;
        let res = spvn_res(h, &mut n);
        assert_eq!(n, 1);
        assert_eq!(*res, 10);

        assert_eq!(spvn_call(h, P_NINS, ptr::null(), 0), 11);
        let mut w_len = 0usize;
        let _ = spvn_call(h, P_INS_WORDS, &0i64, 1);
        let w_ptr = spvn_res(h, &mut w_len);
        assert_eq!(w_len, 2);
        assert_eq!(*w_ptr & 0xffff, 17);

        let h2 = spvn_copy(h);
        assert!(!h2.is_null());
        let mut dlen1 = 0usize;
        let mut dlen2 = 0usize;
        let d1 = std::slice::from_raw_parts(spvn_data(h, &mut dlen1), dlen1);
        let d2 = std::slice::from_raw_parts(spvn_data(h2, &mut dlen2), dlen2);
        assert_eq!(d1, d2);

        // Unknown pass triggers fallback cleanly
        assert_eq!(spvn_call(h, 999, ptr::null(), 0), SPVN_FALLBACK);
        let mut line = 0;
        let why = CStr::from_ptr(spvn_why(h, &mut line));
        assert_eq!(why.to_str().unwrap(), "spvn_call");
        assert!(line > 0);

        spvn_free(h);
        spvn_free(h2);
    }
}

#[test]
fn fallback_shapes_return_err_and_spvn_fallback() {
    // 1. P_HMMA_USED
    let mut b = SpvBuilder::new();
    b.cap(1);
    b.memory_model();
    let void = b.ty_void();
    let fnty = b.ty_fn(void, &[]);
    let fid = b.id();
    let hmma = b.id();
    b.entry_point(5, fid, "main", &[]);
    b.name(hmma, "dmsh_hmma16816_f16");
    b.push(54, &[void, hmma, 0, fnty]);
    let l1 = b.id();
    b.push(248, &[l1]);
    b.push(253, &[]);
    b.push(56, &[]);
    b.push(54, &[void, fid, 0, fnty]);
    let l2 = b.id();
    b.push(248, &[l2]);
    b.push(253, &[]);
    b.push(56, &[]);
    let bytes = b.build();
    let mut m = SpvModule::parse(&bytes).unwrap();
    assert!(matches!(m.hmma_used(), Err(SpvError::Fallback { .. })));
    assert!(m.call_pass(P_HMMA_USED, &[]).err().is_some());

    // 2. Raw helper -> P_LOOP_POOL_SEARCH, P_CACHE_RAW_LOADS, P_PROMOTE_LOCALS
    let mut b2 = SpvBuilder::new();
    b2.cap(1);
    b2.memory_model();
    let void = b2.ty_void();
    let i32t = b2.ty_int(32, 1);
    let u64t = b2.ty_int(64, 0);
    let p_psb = b2.ty_ptr(5349, i32t);
    let fnty = b2.ty_fn(void, &[]);
    let fid = b2.id();
    let helper = b2.id();
    b2.entry_point(5, fid, "main", &[]);
    let addr = b2.const_u32(u64t, 0);
    b2.push(54, &[void, helper, 0, fnty]);
    let lh = b2.id();
    b2.push(248, &[lh]);
    let ptr_res = b2.id();
    b2.push(120, &[p_psb, ptr_res, addr]);
    b2.push(253, &[]);
    b2.push(56, &[]);
    b2.push(54, &[void, fid, 0, fnty]);
    let le = b2.id();
    b2.push(248, &[le]);
    b2.push(253, &[]);
    b2.push(56, &[]);
    let mut m2 = SpvModule::parse(&b2.build()).unwrap();
    assert!(matches!(
        m2.loop_pool_search(),
        Err(SpvError::Fallback { .. })
    ));
    assert_eq!(m2.cache_raw_loads(0).unwrap(), 0);
    assert_eq!(m2.cache_raw_loads_mode(1, 0).unwrap(), 0);
    assert_eq!(m2.call_pass(P_CACHE_RAW_LOADS, &[1, 0]).unwrap(), 0);
    assert!(matches!(
        m2.cache_raw_loads(1),
        Err(SpvError::Fallback { .. })
    ));
    assert!(matches!(
        m2.call_pass(P_CACHE_RAW_LOADS, &[1, 1]),
        Err(SpvError::Fallback { .. })
    ));
    assert!(matches!(
        m2.call_pass(P_CACHE_RAW_LOADS, &[1, 2]),
        Err(SpvError::Fallback { ref detail, .. }) if detail.contains("raw GlobalToStorage helper")
    ));
    assert!(matches!(
        m2.promote_locals(),
        Err(SpvError::Fallback { .. })
    ));

    // 3. P_PER_PRIMITIVE_INPUTS + P_PRIVATE_VIEWPORT_MASK
    let mut b3 = SpvBuilder::new();
    b3.cap(1);
    b3.memory_model();
    let void = b3.ty_void();
    let f32t = b3.ty_float(32);
    let i32t = b3.ty_int(32, 1);
    let p_in = b3.ty_ptr(1, f32t);
    let p_out = b3.ty_ptr(3, i32t);
    let fnty = b3.ty_fn(void, &[]);
    let vin = b3.var(p_in, 1);
    let vpm = b3.var(p_out, 3);
    let fid = b3.id();
    b3.entry_point(3, fid, "main", &[vin, vpm]);
    b3.decorate(vin, 30, &[2]);
    b3.decorate(vpm, 11, &[5253]);
    b3.push(54, &[void, fid, 0, fnty]);
    let l3 = b3.id();
    b3.push(248, &[l3]);
    b3.push(253, &[]);
    b3.push(56, &[]);
    let mut m3 = SpvModule::parse(&b3.build()).unwrap();
    assert_eq!(m3.per_primitive_inputs(&[99]).unwrap(), Vec::<u32>::new());
    assert!(matches!(
        m3.per_primitive_inputs(&[2]),
        Err(SpvError::Fallback { .. })
    ));
    assert!(matches!(
        m3.private_viewport_mask(),
        Err(SpvError::Fallback { .. })
    ));
}

#[test]
fn exercises_all_39_pass_ids_cleanly() {
    let mut b = SpvBuilder::new();
    b.cap(1);
    b.cap(10);
    b.cap(61);
    b.ext("SPV_KHR_shader_draw_parameters");
    let glsl = b.ext_import("GLSL.std.450");
    b.memory_model();
    let void = b.ty_void();
    let f32t = b.ty_float(32);
    let v4 = b.ty_vec(f32t, 4);
    let i32t = b.ty_int(32, 1);
    let u32t = b.ty_int(32, 0);
    let p_in = b.ty_ptr(1, v4);
    let p_out = b.ty_ptr(3, v4);
    let c0 = b.const_u32(i32t, 0);
    let c1 = b.const_u32(i32t, 1);
    let c4 = b.const_u32(u32t, 4);
    let arr_wg = b.ty_array(u32t, c4);
    let p_wg = b.ty_ptr(4, arr_wg);
    let sb_struct = b.ty_struct(&[u32t]);
    let p_sb = b.ty_ptr(2, sb_struct);
    let ubo_arr = b.ty_array(v4, c4);
    let ubo_struct = b.ty_struct(&[ubo_arr]);
    let p_ubo = b.ty_ptr(2, ubo_struct);
    let p_ubo_f32 = b.ty_ptr(2, f32t);
    let img_buf = b.ty_image(f32t, 5, 0, 0, 0, 1, 0);
    let si_buf = b.ty_sampled_image(img_buf);
    let p_si_buf = b.ty_ptr(0, si_buf);
    let img_stor = b.ty_image(f32t, 1, 0, 0, 0, 2, 0);
    let p_stor = b.ty_ptr(0, img_stor);
    let img_ext = b.ty_image(u32t, 1, 0, 0, 0, 2, 14);
    let _p_ext = b.ty_ptr(0, img_ext);
    let arr_tex = b.ty_array(si_buf, c4);
    let p_arr_tex = b.ty_ptr(0, arr_tex);
    let p_fn_i32 = b.ty_ptr(7, i32t);
    let fnty = b.ty_fn(void, &[]);

    let v_in = b.var(p_in, 1);
    let v_out = b.var(p_out, 3);
    let v_pos = b.var(p_out, 3);
    let _v_wg = b.var(p_wg, 4);
    let v_sb = b.var(p_sb, 2);
    let v_ubo = b.var(p_ubo, 2);
    let v_buf = b.var(p_si_buf, 0);
    let v_stor = b.var(p_stor, 0);
    let v_arr_tex = b.var(p_arr_tex, 0);

    let fid = b.id();
    b.entry_point(0, fid, "main", &[v_in, v_out, v_pos]);
    b.exec_mode(fid, 22, &[]);
    b.name(fid, "main");
    b.name(v_sb, "support_buffer");
    b.name(v_ubo, "ubo0");
    b.decorate(v_in, 30, &[0]);
    b.decorate(v_out, 30, &[0]);
    b.decorate(v_pos, 11, &[0]);
    b.decorate(arr_wg, 6, &[4]);
    b.decorate(v_sb, 33, &[0]);
    b.decorate(v_ubo, 34, &[0]);
    b.decorate(v_ubo, 33, &[1]);
    b.decorate(v_buf, 33, &[2]);
    b.decorate(v_stor, 33, &[3]);
    b.decorate(v_arr_tex, 33, &[4]);

    let p_func_var_ty = p_fn_i32;
    b.push(54, &[void, fid, 0, fnty]);
    let lbl = b.id();
    b.push(248, &[lbl]);
    let lv = b.var(p_func_var_ty, 7);
    b.push(62, &[lv, c1]);
    let lval = b.id();
    b.push(61, &[i32t, lval, lv]);
    // precise minmax
    let f0 = b.const_u32(f32t, 0.0f32.to_bits());
    let f1 = b.const_u32(f32t, 1.0f32.to_bits());
    let fmin = b.id();
    b.push(12, &[f32t, fmin, glsl, 37, f0, f1]);
    // formatless storage read + write
    let simg = b.id();
    b.push(61, &[img_stor, simg, v_stor]);
    let coord = b.id();
    b.push(61, &[v4, coord, v_in]);
    let ird = b.id();
    b.push(98, &[v4, ird, simg, coord]);
    b.push(99, &[simg, coord, ird]);
    // ubo block_rows
    let ubo_ac = b.id();
    b.push(65, &[p_ubo_f32, ubo_ac, v_ubo, c0, c1, c1]);
    // nonuniform access chain
    let nu_ac = b.id();
    b.push(65, &[p_si_buf, nu_ac, v_arr_tex, lval]);
    // buffer texture load + OpImage
    let bld = b.id();
    b.push(61, &[si_buf, bld, v_buf]);
    let bimg = b.id();
    b.push(100, &[img_buf, bimg, bld]);
    // output store
    b.push(62, &[v_out, ird]);
    b.push(253, &[]);
    b.push(56, &[]);

    let bytes = b.build();
    let mut m = SpvModule::parse(&bytes).unwrap();

    assert_eq!(m.call_pass(P_STRIP_UNUSED_CAPS, &[]).unwrap(), 2);
    assert_eq!(m.call_pass(P_FORMATLESS_STORAGE_CAPS, &[]).unwrap(), 2);
    assert_eq!(m.call_pass(P_EXTENDED_FORMAT_CAPS, &[]).unwrap(), 1);
    assert_eq!(m.call_pass(P_WORKGROUP_PLAIN_ARRAYS, &[]).unwrap(), 1);
    assert_eq!(m.call_pass(P_PRECISE_MINMAX, &[]).unwrap(), 1);
    assert_eq!(m.call_pass(P_TXQ_EXTRA_COMPONENTS, &[]).unwrap(), 0);
    assert_eq!(m.call_pass(P_HMMA_USED, &[]).unwrap(), 0);
    assert_eq!(m.call_pass(P_NONUNIFORM_ARRAYS, &[]).unwrap(), 1);
    assert_eq!(m.call_pass(P_PROMOTE_LOCALS, &[]).unwrap(), 0);
    assert_eq!(m.call_pass(P_LOOP_POOL_SEARCH, &[]).unwrap(), 0);
    assert_eq!(m.call_pass(P_BUFFER_TEXTURES_SPLIT, &[]).unwrap(), 1);
    assert_eq!(m.call_pass(P_RESOURCES, &[]).unwrap(), 5);
    assert_eq!(
        m.call_pass(P_SET_BINDING, &[i64::from(v_sb), 1, 7])
            .unwrap(),
        0
    );
    assert_eq!(
        m.call_pass(P_IMAGE_ATOMIC, &[i64::from(v_stor)]).unwrap(),
        0
    );
    assert_eq!(
        m.call_pass(P_IMAGE_WRITES, &[i64::from(v_stor)]).unwrap(),
        1
    );
    assert_eq!(m.call_pass(P_CACHE_RAW_LOADS, &[0]).unwrap(), 0);
    assert_eq!(m.call_pass(P_INIT_OUTPUTS, &[1, 2]).unwrap(), 2);
    assert_eq!(m.call_pass(P_IO, &[3]).unwrap(), 3);
    assert_eq!(m.call_pass(P_PER_PRIMITIVE_INPUTS, &[99]).unwrap(), 0);
    assert_eq!(m.call_pass(P_GL_DEPTH, &[10]).unwrap(), 1);
    assert_eq!(m.call_pass(P_HAS_SPEC_ID, &[10]).unwrap(), 1);
    assert_eq!(m.call_pass(P_ALPHA_TEST, &[11]).unwrap(), 1);
    assert_eq!(m.call_pass(P_INT_OUTPUTS, &[]).unwrap(), 0);
    assert_eq!(m.call_pass(P_CONST_WRITTEN_OUTPUTS, &[]).unwrap(), 0);
    assert_eq!(m.call_pass(P_RETYPE_OUTPUTS, &[0]).unwrap(), 1);
    assert_eq!(m.call_pass(P_SHUFFLE_PRECHECK, &[]).unwrap(), 0);
    assert_eq!(m.call_pass(P_INTEGER_ONLY_INPUTS, &[]).unwrap(), 0);
    assert_eq!(m.call_pass(P_PRIVATE_VIEWPORT_MASK, &[]).unwrap(), 0);
    assert!(m.call_pass(P_CAPS, &[]).unwrap() >= 3);
    assert_eq!(m.call_pass(P_EXTS, &[]).unwrap(), 2);
    assert_eq!(m.call_pass(P_INT_TYPE, &[i64::from(i32t)]).unwrap(), 1);
    assert_eq!(m.res(), &[32, 1]);
    assert_eq!(
        m.call_pass(P_SCALAR_OF, &[i64::from(v4)]).unwrap(),
        i64::from(f32t)
    );
    assert_eq!(m.call_pass(P_BLOCK_ROWS, &[i64::from(v_ubo)]).unwrap(), 0);
    assert_eq!(m.res(), &[20]);
    assert_eq!(m.call_pass(P_FUNCTIONS_NAMED, &[]).unwrap(), 1);
    assert_eq!(m.call_pass(P_SUBGROUP_USED, &[]).unwrap(), 0);
    assert_eq!(m.call_pass(P_TESS_MODES_SET, &[24, -1, -1]).unwrap(), 1);
    assert_eq!(m.call_pass(P_INS_WORDS, &[0]).unwrap(), 2);
    assert!(m.call_pass(P_NINS, &[]).unwrap() > 10);
    assert_eq!(m.call_pass(P_IO_LOCATIONS, &[1]).unwrap(), 1);
}

#[test]
fn cyclic_array_types_fail_safely_and_unaligned_ffi_args_work() {
    let mut b = SpvBuilder::new();
    b.cap(1);
    b.memory_model();
    let cyclic = b.id();
    b.push(29, &[cyclic, cyclic]); // OpTypeRuntimeArray %cyclic %cyclic (cyclic self-ref)
    let bytes = b.build();

    let m = SpvModule::parse(&bytes).expect("parse cyclic module");
    assert!(matches!(
        m.strip_arrays(cyclic),
        Err(SpvError::Fallback { .. })
    ));

    // Exercise misaligned `i64` arg buffer safely through `spvn_call` (`P_INS_WORDS` on ins 0).
    let handle = unsafe { spvn_new(bytes.as_ptr(), bytes.len()) };
    assert!(!handle.is_null());
    let mut unaligned = [0u8; 24];
    unaligned[1..9].copy_from_slice(&0i64.to_le_bytes());
    let misaligned_ptr = unsafe { unaligned.as_ptr().add(1).cast::<i64>() };
    assert_eq!(
        unsafe { spvn_call(handle, P_INS_WORDS, misaligned_ptr, 1) },
        2
    );
    unsafe { spvn_free(handle) };
}

fn build_raw_load_spv(version: u32, extra_pair: bool) -> (Vec<u8>, u32, u32) {
    let mut b = SpvBuilder::new();
    b.cap(1); // Shader
    b.cap(11); // Int64
    b.cap(5347); // PhysicalStorageBufferAddresses
    b.ext("SPV_KHR_physical_storage_buffer");
    b.push(14, &[5348, 1]); // PhysicalStorageBuffer64 GLSL450

    let void = b.ty_void();
    let bty = b.ty_bool();
    let u32t = b.ty_int(32, 0);
    let u64t = b.ty_int(64, 0);
    let v2u = b.ty_vec(u32t, 2);
    let rt_u32 = b.id();
    b.push(29, &[rt_u32, u32t]);
    let map_st = b.ty_struct(&[rt_u32]);
    let io_st = b.ty_struct(&[rt_u32]);
    let word_st = b.ty_struct(&[u32t]);
    let p_sb_st = b.ty_ptr(12, map_st);
    let p_sb_u32 = b.ty_ptr(12, u32t);
    let p_io_st = b.ty_ptr(12, io_st);
    let p_psb_st = b.ty_ptr(5349, word_st);
    let p_psb_u32 = b.ty_ptr(5349, u32t);
    let fn_helper = b.ty_fn(u32t, &[u32t, u32t]);
    let fn_main = b.ty_fn(void, &[]);

    let c0 = b.const_u32(u32t, 0);
    let c1 = b.const_u32(u32t, 1);
    let c2 = b.const_u32(u32t, 2);
    let c3 = b.const_u32(u32t, 3);
    let c4 = b.const_u32(u32t, 4);
    let c8 = b.const_u32(u32t, 8);
    let c12 = b.const_u32(u32t, 12);

    let map_var = b.var(p_sb_st, 12);
    let io_var = b.var(p_io_st, 12);
    let helper = b.id();
    let main = b.id();

    b.entry_point(5, main, "main", &[map_var, io_var]);
    b.exec_mode(main, 17, &[1, 1, 1]);
    b.name(helper, "gload");
    b.decorate(rt_u32, 6, &[4]); // ArrayStride 4
    b.decorate(map_st, 2, &[]); // Block
    b.member_decorate(map_st, 0, 35, &[0]); // Offset 0
    b.decorate(io_st, 2, &[]); // Block
    b.member_decorate(io_st, 0, 35, &[0]); // Offset 0
    b.decorate(word_st, 2, &[]); // Block
    b.member_decorate(word_st, 0, 35, &[0]); // Offset 0
    b.decorate(map_var, 34, &[0]); // DescriptorSet 0
    b.decorate(map_var, 33, &[0]); // Binding 0
    b.decorate(map_var, 24, &[]); // NonWritable
    b.decorate(io_var, 34, &[0]); // DescriptorSet 0
    b.decorate(io_var, 33, &[1]); // Binding 1

    // Helper: uint gload(uint lo, uint hi)
    b.push(54, &[u32t, helper, 0, fn_helper]);
    let p_lo = b.id();
    let p_hi = b.id();
    b.push(55, &[u32t, p_lo]);
    b.push(55, &[u32t, p_hi]);
    let lh = b.id();
    let l_hit = b.id();
    let l_miss = b.id();
    b.push(248, &[lh]);
    let tp = b.id();
    b.push(65, &[p_sb_u32, tp, map_var, c0, c0]);
    let tw = b.id();
    b.push(61, &[u32t, tw, tp]);
    let ok = b.id();
    b.push(171, &[bty, ok, tw, c0]);
    b.push(250, &[ok, l_hit, l_miss]);
    b.push(248, &[l_hit]);
    let pv = b.id();
    b.push(80, &[v2u, pv, p_lo, p_hi]);
    let pa = b.id();
    b.push(124, &[u64t, pa, pv]);
    let pstr = b.id();
    b.push(120, &[p_psb_st, pstr, pa]);
    let pw = b.id();
    b.push(65, &[p_psb_u32, pw, pstr, c0]);
    let ld = b.id();
    b.push(61, &[u32t, ld, pw, 0x2, 4]); // Aligned 4
    b.push(254, &[ld]);
    b.push(248, &[l_miss]);
    b.push(254, &[c0]);
    b.push(56, &[]);

    // Entry point: 4-word run, non-local store, optional 2-word run.
    b.push(54, &[void, main, 0, fn_main]);
    let lm = b.id();
    b.push(248, &[lm]);
    let p0 = b.id();
    b.push(65, &[p_sb_u32, p0, io_var, c0, c0]);
    let lo = b.id();
    b.push(61, &[u32t, lo, p0]);
    let p1 = b.id();
    b.push(65, &[p_sb_u32, p1, io_var, c0, c1]);
    let hi = b.id();
    b.push(61, &[u32t, hi, p1]);

    let mk_addr = |b: &mut SpvBuilder, off_c: u32| -> (u32, u32) {
        let al = b.id();
        b.push(128, &[u32t, al, lo, off_c]);
        let lt = b.id();
        b.push(176, &[bty, lt, al, lo]);
        let cy = b.id();
        b.push(169, &[u32t, cy, lt, c1, c0]);
        let ah = b.id();
        b.push(128, &[u32t, ah, hi, cy]);
        (al, ah)
    };
    let (lo1, hi1) = mk_addr(&mut b, c4);
    let (lo2, hi2) = mk_addr(&mut b, c8);
    let (lo3, hi3) = mk_addr(&mut b, c12);

    let r0 = b.id();
    b.push(57, &[u32t, r0, helper, lo, hi]);
    let r1 = b.id();
    b.push(57, &[u32t, r1, helper, lo1, hi1]);
    let r2 = b.id();
    b.push(57, &[u32t, r2, helper, lo2, hi2]);
    let r3 = b.id();
    b.push(57, &[u32t, r3, helper, lo3, hi3]);
    let s1 = b.id();
    b.push(128, &[u32t, s1, r0, r1]);
    let s2 = b.id();
    b.push(128, &[u32t, s2, r2, r3]);
    let sum = b.id();
    b.push(128, &[u32t, sum, s1, s2]);
    let p2 = b.id();
    b.push(65, &[p_sb_u32, p2, io_var, c0, c2]);
    b.push(62, &[p2, sum]);

    if extra_pair {
        let q0 = b.id();
        b.push(57, &[u32t, q0, helper, lo, hi]);
        let q1 = b.id();
        b.push(57, &[u32t, q1, helper, lo1, hi1]);
        let qsum = b.id();
        b.push(128, &[u32t, qsum, q0, q1]);
        let p3 = b.id();
        b.push(65, &[p_sb_u32, p3, io_var, c0, c3]);
        b.push(62, &[p3, qsum]);
    }
    b.push(253, &[]);
    b.push(56, &[]);

    let mut words = vec![SPIRV_MAGIC, version, 0, b.bound, 0];
    for x in &b.ins {
        words.extend_from_slice(x);
    }
    let mut out = Vec::with_capacity(words.len() * 4);
    for w in words {
        out.extend_from_slice(&w.to_le_bytes());
    }
    (out, map_var, helper)
}

#[test]
fn cache_raw_loads_transforms_runs_and_updates_spirv14_entry() {
    // 1. mode=0 / ntables=0 -> no-op
    let (bytes, map_var, helper) = build_raw_load_spv(0x0001_0400, true);
    let mut m0 = SpvModule::parse(&bytes).unwrap();
    assert_eq!(m0.cache_raw_loads_mode(0, 1).unwrap(), 0);
    assert_eq!(m0.cache_raw_loads_mode(1, 0).unwrap(), 0);
    assert_eq!(m0.cache_raw_loads_tables(&[]).unwrap(), 0);
    assert_eq!(m0.to_bytes(), bytes);

    // 2. Real raw helper + 6 calls (4-word run + 2-word run) in SPIR-V 1.4
    let mut m = SpvModule::parse(&bytes).unwrap();
    let orig_itf_len = m.interface().unwrap().len();
    let replaced = m
        .call_pass(P_CACHE_RAW_LOADS, &[1, 1, i64::from(map_var)])
        .unwrap();
    assert_eq!(replaced, 6);

    // Dead helper and its OpName removed
    assert!(
        !m.ins
            .iter()
            .any(|x| (x[0] & 0xffff) == 54 && x[2] == helper),
        "dead helper function must be removed"
    );
    assert!(
        !m.ins
            .iter()
            .any(|x| (x[0] & 0xffff) == 5 && x.get(1) == Some(&helper)),
        "dead helper OpName must be removed"
    );

    // 6 Private u32 cache vars added (init 0xffffffff x2, 0 x4) and listed in OpEntryPoint
    let priv_vars: Vec<&Vec<u32>> = m
        .ins
        .iter()
        .filter(|x| (x[0] & 0xffff) == 59 && x.get(3) == Some(&6))
        .collect();
    assert_eq!(priv_vars.len(), 6);
    for (k, v) in priv_vars.iter().enumerate() {
        assert_eq!(v.len(), 5, "cache var must have initializer");
        let init_c = m
            .ins
            .iter()
            .find(|x| (x[0] & 0xffff) == 43 && x[2] == v[4])
            .expect("cache var initializer must be OpConstant");
        assert_eq!(init_c[3], if k < 2 { 0xffff_ffff } else { 0 });
    }
    let new_itf = m.interface().unwrap();
    assert_eq!(new_itf.len(), orig_itf_len + 6);
    for v in &priv_vars {
        assert!(
            new_itf.contains(&v[2]),
            "SPIR-V 1.4 entry point must list cache var {}",
            v[2]
        );
    }

    // Re-parse succeeds and 2 cached-load calls exist (one 4-word, one 2-word)
    let out_bytes = m.to_bytes();
    let reparsed = SpvModule::parse(&out_bytes).unwrap();
    let call_count = reparsed
        .ins
        .iter()
        .filter(|x| (x[0] & 0xffff) == 57)
        .count();
    assert_eq!(call_count, 2);

    // 3. Verify below GMEM_CACHE_MIN_CALLS (3 calls) -> no-op
    let (few_bytes, few_map, few_helper) = build_raw_load_spv(0x0001_0400, false);
    let mut mf = SpvModule::parse(&few_bytes).unwrap();
    // Drop one call from main (leaving 3 calls).
    let mut dropped = false;
    mf.ins.retain(|x| {
        if !dropped && (x[0] & 0xffff) == 57 && x[3] == few_helper {
            dropped = true;
            return false;
        }
        true
    });
    assert_eq!(mf.cache_raw_loads_tables(&[few_map]).unwrap(), 0);
    assert!(
        mf.ins
            .iter()
            .any(|x| (x[0] & 0xffff) == 54 && x[2] == few_helper)
    );
}

#[test]
fn cache_raw_loads_rejects_bad_ntables_and_arg_counts() {
    let (bytes, map_var, _) = build_raw_load_spv(0x0001_0400, false);
    let mut m = SpvModule::parse(&bytes).unwrap();
    for bad in [
        &[-1i64][..],
        &[-1, 1],
        &[i64::MAX, 1, 1],
        &[1],
        &[2, 1, i64::from(map_var)],
        &[1, 1, i64::from(map_var), 99],
        &[1, 0, i64::from(map_var), 99],
        &[0, 1, 99],
    ] {
        assert!(
            matches!(
                m.call_pass(P_CACHE_RAW_LOADS, bad),
                Err(SpvError::Fallback { .. })
            ),
            "expected Fallback for args {bad:?}"
        );
    }
    assert_eq!(m.call_pass(P_CACHE_RAW_LOADS, &[0]).unwrap(), 0);
    assert_eq!(m.call_pass(P_CACHE_RAW_LOADS, &[0, 1]).unwrap(), 0);
    assert_eq!(
        m.call_pass(P_CACHE_RAW_LOADS, &[1, 0, i64::from(map_var)])
            .unwrap(),
        0
    );
}

#[test]
fn cache_raw_loads_appends_globals_to_all_spirv14_entry_points() {
    let (bytes, map_var, _) = build_raw_load_spv(0x0001_0400, false);
    let mut m = SpvModule::parse(&bytes).unwrap();
    let void = m
        .ins
        .iter()
        .find(|x| (x[0] & 0xffff) == 19)
        .expect("OpTypeVoid")[1];
    let fn_void = m
        .ins
        .iter()
        .find(|x| (x[0] & 0xffff) == 33 && x[2] == void && x.len() == 3)
        .expect("void() fn type")[1];
    let main2 = m.header[3];
    let lbl2 = main2 + 1;
    m.header[3] = lbl2 + 1;

    let ep_pos = m
        .ins
        .iter()
        .position(|x| (x[0] & 0xffff) == 15)
        .expect("OpEntryPoint");
    let mut ep2 = vec![0u32, 5, main2];
    ep2.extend(lit_string("main2"));
    ep2.push(map_var);
    ep2[0] = ((ep2.len() as u32) << 16) | 15;
    m.ins.insert(ep_pos + 1, ep2);
    m.ins.push(vec![(5u32 << 16) | 54, void, main2, 0, fn_void]);
    m.ins.push(vec![(2u32 << 16) | 248, lbl2]);
    m.ins.push(vec![(1u32 << 16) | 253]);
    m.ins.push(vec![(1u32 << 16) | 56]);
    let mut m = SpvModule::parse(&m.to_bytes()).unwrap();

    let replaced = m
        .call_pass(P_CACHE_RAW_LOADS, &[1, 1, i64::from(map_var)])
        .unwrap();
    assert_eq!(replaced, 4);

    let priv_vars: Vec<u32> = m
        .ins
        .iter()
        .filter(|x| (x[0] & 0xffff) == 59 && x.get(3) == Some(&6))
        .map(|x| x[2])
        .collect();
    assert_eq!(priv_vars.len(), 6);

    let eps: Vec<&Vec<u32>> = m.ins.iter().filter(|x| (x[0] & 0xffff) == 15).collect();
    assert_eq!(eps.len(), 2);
    for (idx, ep) in eps.iter().enumerate() {
        for &v in &priv_vars {
            assert!(
                ep[3..].contains(&v),
                "entry point {idx} must list cache var {v}"
            );
        }
    }
    let last_itf = m.interface().unwrap();
    for &v in &priv_vars {
        assert!(last_itf.contains(&v), "synced index.entry must list {v}");
    }
}

#[test]
fn cache_raw_loads_rejects_non_32bit_index_type() {
    let (bytes, map_var, helper) = build_raw_load_spv(0x0001_0400, false);
    let mut m = SpvModule::parse(&bytes).unwrap();
    let u64t = m
        .ins
        .iter()
        .find(|x| (x[0] & 0xffff) == 21 && x[2] == 64)
        .expect("u64 type")[1];
    // Insert a 64-bit OpConstant 0 (4 words: header, ty, id, lo) for the helper's OpAccessChain index.
    let c0_64 = m.header[3];
    m.header[3] = c0_64 + 1;
    let c_pos = m
        .ins
        .iter()
        .position(|x| (x[0] & 0xffff) == 43)
        .expect("OpConstant");
    m.ins.insert(c_pos, vec![(4u32 << 16) | 43, u64t, c0_64, 0]);
    let ac = m
        .ins
        .iter_mut()
        .find(|x| (x[0] & 0xffff) == 65 && x.get(3) == Some(&map_var))
        .expect("table OpAccessChain");
    ac[4] = c0_64;

    let mut m = SpvModule::parse(&m.to_bytes()).unwrap();
    assert_eq!(m.cache_raw_loads_tables(&[map_var]).unwrap(), 0);
    assert!(
        m.ins
            .iter()
            .any(|x| (x[0] & 0xffff) == 54 && x[2] == helper),
        "helper with 64-bit index type must remain untouched"
    );
}
