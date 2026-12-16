// Peanuts Native — Rust SPIR-V Post-Passes
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Refactored SPIR-V pass pipeline from `packer/vk_android_spv.py` and
// `packer/vk_android_spv_native/spvn.c` by davdxpx, igawa6.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use golden::{repo_root, resolve_python, sha256_hex};
use spv_passes::{SpvError, SpvModule, cap_name, lit_string};

static PARITY_SEQ: AtomicU64 = AtomicU64::new(0);

fn find_python() -> String {
    let devenv_py = PathBuf::from(r"D:\David\Development\OpenSource\devenv\py\Scripts\python.exe");
    if devenv_py.exists() {
        return devenv_py.to_string_lossy().into_owned();
    }
    resolve_python().expect("Python interpreter missing for SPIR-V parity tests")
}

fn temp_work_dir(tag: &str) -> PathBuf {
    let seq = PARITY_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "peanuts_golden_spv_{tag}_{}_{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct SpvBuilder {
    version: u32,
    bound: u32,
    ins: Vec<Vec<u32>>,
}

#[allow(dead_code)]
impl SpvBuilder {
    fn new() -> Self {
        Self {
            version: 0x0001_0300,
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
    fn ty_int(&mut self, w: u32, s: u32) -> u32 {
        let id = self.id();
        self.push(21, &[id, w, s]);
        id
    }
    fn ty_float(&mut self, w: u32) -> u32 {
        let id = self.id();
        self.push(22, &[id, w]);
        id
    }
    fn ty_vec(&mut self, c: u32, n: u32) -> u32 {
        let id = self.id();
        self.push(23, &[id, c, n]);
        id
    }
    #[allow(clippy::too_many_arguments)]
    fn ty_image(
        &mut self,
        st: u32,
        dim: u32,
        dep: u32,
        arr: u32,
        ms: u32,
        samp: u32,
        fmt: u32,
    ) -> u32 {
        let id = self.id();
        self.push(25, &[id, st, dim, dep, arr, ms, samp, fmt]);
        id
    }
    fn ty_sampled_image(&mut self, img: u32) -> u32 {
        let id = self.id();
        self.push(27, &[id, img]);
        id
    }
    fn ty_array(&mut self, el: u32, len_c: u32) -> u32 {
        let id = self.id();
        self.push(28, &[id, el, len_c]);
        id
    }
    fn ty_struct(&mut self, members: &[u32]) -> u32 {
        let id = self.id();
        let mut ops = vec![id];
        ops.extend_from_slice(members);
        self.push(30, &ops);
        id
    }
    fn ty_ptr(&mut self, sc: u32, pt: u32) -> u32 {
        let id = self.id();
        self.push(32, &[id, sc, pt]);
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
        let mut words = vec![0x0723_0203u32, self.version, 0, self.bound, 0];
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

fn fixture_caps_and_minmax() -> Vec<u8> {
    let mut b = SpvBuilder::new();
    b.cap(1);
    b.cap(10); // Float64 unused
    b.cap(61); // GroupNonUniform unused
    b.cap(64); // Ballot unused
    b.cap(5378); // PixelInterlock unused
    b.ext("SPV_EXT_fragment_shader_interlock");
    let glsl = b.ext_import("GLSL.std.450");
    b.memory_model();
    let void = b.ty_void();
    let f32t = b.ty_float(32);
    let v4 = b.ty_vec(f32t, 4);
    let i32t = b.ty_int(32, 1);
    let fnty = b.ty_fn(void, &[]);
    let f0 = b.const_u32(f32t, 0.25f32.to_bits());
    let f1 = b.const_u32(f32t, 0.75f32.to_bits());
    let i0 = b.const_u32(i32t, 1);
    let i1 = b.const_u32(i32t, 2);
    let fid = b.id();
    b.entry_point(4, fid, "main", &[]);
    b.exec_mode(fid, 5366, &[]);
    b.name(fid, "main");
    b.push(54, &[void, fid, 0, fnty]);
    let l = b.id();
    b.push(248, &[l]);
    let r1 = b.id();
    b.push(12, &[f32t, r1, glsl, 37, f0, f1]); // FMin -> NMin
    let r2 = b.id();
    b.push(12, &[f32t, r2, glsl, 40, r1, f1]); // FMax -> NMax
    let r3 = b.id();
    b.push(12, &[f32t, r3, glsl, 43, r2, f0, f1]); // FClamp -> NClamp
    let ri = b.id();
    b.push(12, &[i32t, ri, glsl, 37, i0, i1]); // integer untouched
    let _ = v4;
    b.push(253, &[]);
    b.push(56, &[]);
    b.build()
}

fn fixture_vs_pipeline(seed: u32) -> (Vec<u8>, Vec<u32>) {
    let mut b = SpvBuilder::new();
    b.cap(1);
    b.cap(10);
    b.cap(61);
    let glsl = b.ext_import("GLSL.std.450");
    b.memory_model();
    let void = b.ty_void();
    let f32t = b.ty_float(32);
    let v4 = b.ty_vec(f32t, 4);
    let i32t = b.ty_int(32, 1);
    let u32t = b.ty_int(32, 0);
    let pos_blk = b.ty_struct(&[v4]);
    let p_blk = b.ty_ptr(3, pos_blk);
    let p_out = b.ty_ptr(3, v4);
    let p_in = b.ty_ptr(1, v4);
    let p_fn_v4 = b.ty_ptr(7, v4);
    let c0 = b.const_u32(i32t, 0);
    let c1 = b.const_u32(i32t, 1);
    let c2 = b.const_u32(i32t, 2);
    let f_seed = b.const_u32(f32t, (seed as f32 * 0.01).to_bits());
    let c4 = b.const_u32(u32t, 4);
    let ubo_arr = b.ty_array(v4, c4);
    let ubo_st = b.ty_struct(&[ubo_arr]);
    let p_ubo = b.ty_ptr(2, ubo_st);
    let p_ubo_f32 = b.ty_ptr(2, f32t);
    let arr_in = b.ty_array(v4, c2);
    let p_arr_in = b.ty_ptr(1, arr_in);
    let helper_ty = b.ty_fn(v4, &[p_fn_v4]);
    let fnty = b.ty_fn(void, &[]);

    let v_pos = b.var(p_blk, 3);
    let v_out0 = b.var(p_out, 3);
    let v_in0 = b.var(p_in, 1);
    let v_in_arr = b.var(p_arr_in, 1);
    let v_ubo = b.var(p_ubo, 2);

    let fid = b.id();
    let helper = b.id();
    b.entry_point(0, fid, "main", &[v_pos, v_out0, v_in0, v_in_arr]);
    b.name(fid, "main");
    b.name(helper, "helper_fn");
    b.name(v_ubo, "c0");
    b.decorate(v_out0, 30, &[0]);
    b.decorate(v_in0, 30, &[0]);
    b.decorate(v_in_arr, 30, &[2]);
    b.decorate(v_ubo, 33, &[0]);
    b.member_decorate(pos_blk, 0, 11, &[0]);

    // Helper taking read-only Function pointer param
    b.push(54, &[v4, helper, 0, helper_ty]);
    let p_arg = b.id();
    b.push(55, &[p_fn_v4, p_arg]);
    let hl = b.id();
    b.push(248, &[hl]);
    let hld = b.id();
    b.push(61, &[v4, hld, p_arg]);
    b.push(254, &[hld]);
    b.push(56, &[]);

    // Entry function with single-store local var and GLSL FMin
    b.push(54, &[void, fid, 0, fnty]);
    let el = b.id();
    b.push(248, &[el]);
    let loc_var = b.var(p_fn_v4, 7);
    let tmp_in = b.id();
    b.push(61, &[v4, tmp_in, v_in0]);
    b.push(62, &[loc_var, tmp_in]);
    let call_res = b.id();
    b.push(57, &[v4, call_res, helper, loc_var]);
    let min_val = b.id();
    b.push(12, &[f32t, min_val, glsl, 37, f_seed, f_seed]);
    let uac = b.id();
    b.push(65, &[p_ubo_f32, uac, v_ubo, c0, c1, c2]);
    let pos_ac = b.id();
    let p_out_v4 = p_out;
    b.push(65, &[p_out_v4, pos_ac, v_pos, c0]);
    b.push(62, &[pos_ac, call_res]);
    b.push(62, &[v_out0, call_res]);
    b.push(253, &[]);
    b.push(56, &[]);

    (b.build(), vec![v_ubo])
}

fn fixture_ps_pipeline() -> (Vec<u8>, Vec<u32>) {
    let mut b = SpvBuilder::new();
    b.cap(1);
    b.cap(10);
    b.memory_model();
    let void = b.ty_void();
    let f32t = b.ty_float(32);
    let v4 = b.ty_vec(f32t, 4);
    let i32t = b.ty_int(32, 1);
    let u32t = b.ty_int(32, 0);
    let p_in = b.ty_ptr(1, v4);
    let p_out = b.ty_ptr(3, v4);
    let p_fn_v4 = b.ty_ptr(7, v4);
    let p_fn_i32 = b.ty_ptr(7, i32t);
    let sb_struct = b.ty_struct(&[u32t]);
    let p_sb = b.ty_ptr(2, sb_struct);
    let img_stor = b.ty_image(f32t, 1, 0, 0, 0, 2, 0); // Unknown format storage image
    let p_stor = b.ty_ptr(0, img_stor);
    let img_buf = b.ty_image(f32t, 5, 0, 0, 0, 1, 0);
    let si_buf = b.ty_sampled_image(img_buf);
    let p_si_buf = b.ty_ptr(0, si_buf);
    let img_ext = b.ty_image(u32t, 1, 0, 0, 0, 2, 14); // Rg32ui -> ExtendedFormats
    let _p_ext = b.ty_ptr(0, img_ext);
    let c4 = b.const_u32(u32t, 4);
    let c_wg_arr = b.ty_array(u32t, c4);
    let p_wg = b.ty_ptr(4, c_wg_arr);
    let arr_tex = b.ty_array(si_buf, c4);
    let p_arr_tex = b.ty_ptr(0, arr_tex);
    let fnty = b.ty_fn(void, &[]);

    let v_in = b.var(p_in, 1);
    let v_out0 = b.var(p_out, 3);
    let v_out1 = b.var(p_out, 3);
    let v_sb = b.var(p_sb, 2);
    let v_stor = b.var(p_stor, 0);
    let v_buf = b.var(p_si_buf, 0);
    let _v_wg = b.var(p_wg, 4);
    let v_arr = b.var(p_arr_tex, 0);

    let fid = b.id();
    b.entry_point(4, fid, "main", &[v_in, v_out0, v_out1]);
    b.name(fid, "main");
    b.name(v_sb, "support_buffer");
    b.name(v_stor, "img_stor");
    b.decorate(v_in, 30, &[0]);
    b.decorate(v_out0, 30, &[0]);
    b.decorate(v_out1, 30, &[1]);
    b.decorate(v_sb, 33, &[0]);
    b.decorate(v_stor, 33, &[1]);
    b.decorate(v_buf, 33, &[2]);
    b.decorate(v_arr, 33, &[3]);
    b.decorate(c_wg_arr, 6, &[4]);

    let c_const_f = b.const_u32(f32t, 0.5f32.to_bits());
    let c_vec4 = b.id();
    b.push(
        44,
        &[v4, c_vec4, c_const_f, c_const_f, c_const_f, c_const_f],
    );

    b.push(54, &[void, fid, 0, fnty]);
    let l = b.id();
    b.push(248, &[l]);
    let lv = b.var(p_fn_v4, 7);
    let dyn_v = b.var(p_fn_i32, 7);
    let ld_in = b.id();
    b.push(61, &[v4, ld_in, v_in]);
    b.push(62, &[lv, ld_in]);
    let ld_lv = b.id();
    b.push(61, &[v4, ld_lv, lv]);
    let simg = b.id();
    b.push(61, &[img_stor, simg, v_stor]);
    let ird = b.id();
    b.push(98, &[v4, ird, simg, ld_lv]);
    b.push(99, &[simg, ld_lv, ird]);
    let bld = b.id();
    b.push(61, &[si_buf, bld, v_buf]);
    let bimg = b.id();
    b.push(100, &[img_buf, bimg, bld]);
    let dyn_idx = b.id();
    b.push(61, &[i32t, dyn_idx, dyn_v]);
    let nu_ac = b.id();
    b.push(65, &[p_si_buf, nu_ac, v_arr, dyn_idx]);
    // integer-only input bitcast + bitcast store on out1
    let iv = b.ty_vec(i32t, 4);
    let bc_in = b.id();
    b.push(124, &[iv, bc_in, ld_lv]);
    let bc_out = b.id();
    b.push(124, &[v4, bc_out, bc_in]);
    b.push(62, &[v_out0, bc_out]);
    b.push(62, &[v_out1, c_vec4]);
    b.push(253, &[]);
    b.push(56, &[]);

    (b.build(), vec![v_sb, v_stor, v_buf, v_arr])
}

fn fixture_cs_subgroup_txq_and_ds() -> (Vec<u8>, Vec<u8>) {
    // 1. Compute shader with subgroup + txq + shuffle_precheck
    let mut cs = SpvBuilder::new();
    cs.cap(1);
    cs.cap(61);
    cs.cap(65);
    cs.memory_model();
    let void = cs.ty_void();
    let u32t = cs.ty_int(32, 0);
    let i32t = cs.ty_int(32, 1);
    let v2i = cs.ty_vec(i32t, 2);
    let f32t = cs.ty_float(32);
    let img2d = cs.ty_image(f32t, 1, 0, 0, 0, 1, 0);
    let p_img = cs.ty_ptr(0, img2d);
    let c3 = cs.const_u32(u32t, 3);
    let c0 = cs.const_u32(i32t, 0);
    let c4 = cs.const_u32(u32t, 4);
    let wg_arr = cs.ty_array(u32t, c4);
    let p_wg = cs.ty_ptr(4, wg_arr);
    let fnty = cs.ty_fn(void, &[]);

    let v_img = cs.var(p_img, 0);
    let v_wg = cs.var(p_wg, 4);
    cs.decorate(v_img, 33, &[0]);

    let fid = cs.id();
    cs.entry_point(5, fid, "main", &[]);
    cs.exec_mode(fid, 17, &[32, 1, 1]);
    cs.name(fid, "main");
    cs.push(54, &[void, fid, 0, fnty]);
    let l = cs.id();
    cs.push(248, &[l]);
    let im = cs.id();
    cs.push(61, &[img2d, im, v_img]);
    let qsz = cs.id();
    cs.push(103, &[v2i, qsz, im, c0]);
    let ext_z = cs.id();
    cs.push(81, &[i32t, ext_z, qsz, 2]); // out-of-bounds component 2 -> CopyObject(1)
    let shuf = cs.id();
    cs.push(345, &[u32t, shuf, c3, c4, c4]);
    let _ = v_wg;
    cs.push(253, &[]);
    cs.push(56, &[]);

    // 2. Domain shader for tess_modes_set
    let mut ds = SpvBuilder::new();
    ds.cap(1);
    ds.cap(3);
    ds.memory_model();
    let dvoid = ds.ty_void();
    let dfn = ds.ty_fn(dvoid, &[]);
    let dfid = ds.id();
    ds.entry_point(2, dfid, "main", &[]);
    ds.exec_mode(dfid, 22, &[]);
    ds.exec_mode(dfid, 1, &[]);
    ds.exec_mode(dfid, 4, &[]);
    ds.push(54, &[dvoid, dfid, 0, dfn]);
    let dl = ds.id();
    ds.push(248, &[dl]);
    ds.push(253, &[]);
    ds.push(56, &[]);

    (cs.build(), ds.build())
}

#[test]
fn golden_parity_all_passes_vs_python() {
    let python = find_python();
    let work = temp_work_dir("parity");
    let repo = repo_root();

    let f_caps = fixture_caps_and_minmax();
    let (f_vs, vs_vars) = fixture_vs_pipeline(42);
    let (f_ps, ps_vars) = fixture_ps_pipeline();
    let (f_cs, f_ds) = fixture_cs_subgroup_txq_and_ds();

    std::fs::write(work.join("caps.spv"), &f_caps).unwrap();
    std::fs::write(work.join("vs.spv"), &f_vs).unwrap();
    std::fs::write(work.join("ps.spv"), &f_ps).unwrap();
    std::fs::write(work.join("cs.spv"), &f_cs).unwrap();
    std::fs::write(work.join("ds.spv"), &f_ds).unwrap();

    // Run Rust side and collect serialized outputs & reflection strings
    let rs_report = {
        let mut lines = Vec::new();

        // 1. caps & minmax
        let mut m1 = SpvModule::parse(&f_caps).unwrap();
        let mut dropped: Vec<String> = m1
            .strip_unused_caps()
            .unwrap()
            .into_iter()
            .map(|c| cap_name(c).into_owned())
            .collect();
        dropped.sort();
        let mm = m1.precise_minmax().unwrap();
        let m1_bytes = m1.to_bytes();
        lines.push(format!(
            "caps.drop={:?};mm={mm};sha={}",
            dropped,
            sha256_hex(&m1_bytes)
        ));

        // 2. vs pipeline
        let mut m2 = SpvModule::parse(&f_vs).unwrap();
        let _ = m2.strip_unused_caps().unwrap();
        m2.promote_locals().unwrap();
        let _ = m2.precise_minmax().unwrap();
        let added = m2.init_outputs(&[1, 3]).unwrap();
        let gd = m2.gl_depth(10).unwrap();
        let h10 = m2.has_spec_id(10).unwrap();
        let (rows, dyn_r) = m2.block_rows(vs_vars[0]).unwrap();
        m2.set_binding(vs_vars[0], 2, 9).unwrap();
        let res_cnt = m2.resources().unwrap().len();
        let (arr_c, iolocs) = m2.list_io_locations(1).unwrap();
        let io_str: Vec<String> = iolocs.iter().map(|(l, t)| format!("{l}:{t}")).collect();
        let fns: Vec<String> = m2
            .functions_named()
            .unwrap()
            .into_iter()
            .map(|(n, id)| format!("{n}:{id}"))
            .collect();
        let m2_bytes = m2.to_bytes();
        lines.push(format!(
            "vs.added={:?};gd={gd};h10={h10};rows={:?};dyn={dyn_r};res={res_cnt};arr={arr_c};iolocs={:?};fns={:?};sha={}",
            added, rows, io_str, fns, sha256_hex(&m2_bytes)
        ));

        // 3. ps pipeline
        let mut m3 = SpvModule::parse(&f_ps).unwrap();
        let _ = m3.strip_unused_caps().unwrap();
        let mut fsc: Vec<String> = m3
            .formatless_storage_caps()
            .unwrap()
            .into_iter()
            .map(|c| cap_name(c).into_owned())
            .collect();
        fsc.sort();
        let mut efc: Vec<String> = m3
            .extended_format_caps()
            .unwrap()
            .into_iter()
            .map(|c| cap_name(c).into_owned())
            .collect();
        efc.sort();
        let wpa = m3.workgroup_plain_arrays().unwrap();
        let bts = m3.buffer_textures_split().unwrap();
        let nua = m3.nonuniform_arrays().unwrap();
        m3.promote_locals().unwrap();
        let ioi = m3.integer_only_inputs().unwrap();
        let iout = m3.int_outputs().unwrap();
        let at = m3.alpha_test(20).unwrap();
        let ret = m3.retype_outputs(&[0]).unwrap();
        let iw = m3.image_writes(ps_vars[1]).unwrap();
        let ia = m3.image_atomic(ps_vars[1]).unwrap();
        let m3_bytes = m3.to_bytes();
        lines.push(format!(
            "ps.fsc={:?};efc={:?};wpa={wpa};bts={bts};nua={nua};ioi={:?};iout={:?};at={at};ret={:?};iw={iw};ia={ia};sha={}",
            fsc, efc, ioi, iout, ret, sha256_hex(&m3_bytes)
        ));

        // 4. cs & ds
        let mut m4 = SpvModule::parse(&f_cs).unwrap();
        let sg = m4.subgroup_used().unwrap();
        let txq = m4.txq_extra_components().unwrap();
        let shuf = m4.shuffle_precheck().unwrap();
        let m4_bytes = m4.to_bytes();
        lines.push(format!(
            "cs.sg={sg};txq={txq};shuf={shuf};sha={}",
            sha256_hex(&m4_bytes)
        ));

        let mut m5 = SpvModule::parse(&f_ds).unwrap();
        let tms = m5.tess_modes_set([Some(24), Some(2), None]).unwrap();
        let m5_bytes = m5.to_bytes();
        lines.push(format!("ds.tms={tms};sha={}", sha256_hex(&m5_bytes)));

        // 5. malformed parity
        let bad_err = matches!(
            SpvModule::parse(&[0u8; 20]),
            Err(SpvError::InvalidModule(_))
        );
        lines.push(format!("bad={bad_err}"));

        lines.join("\n")
    };

    let py_script = r#"
import hashlib, json, sys
from pathlib import Path

repo = Path(sys.argv[1])
work = Path(sys.argv[2])
sys.path.insert(0, str(repo / 'packer'))
import vk_android_spv as spv

def sha(b): return hashlib.sha256(b).hexdigest()

def m_atomic(m, vid):
    return any(x[0] & 0xffff == spv.OP_IMAGE_TEXEL_POINTER and x[3] == vid for x in m.ins) or \
        any(x[0] & 0xffff == spv.OP_IMAGE_TEXEL_POINTER and x[3] in {y[2] for y in m.ins if y[0] & 0xffff in (spv.OP_ACCESS_CHAIN, spv.OP_IN_BOUNDS_ACCESS_CHAIN) and y[3] == vid} for x in m.ins)

def m_writes(m, vid):
    loads = {x[2] for x in m.ins if x[0] & 0xffff == spv.OP_LOAD and x[3] == vid}
    return any(x[0] & 0xffff == 99 and x[1] in loads for x in m.ins) or m_atomic(m, vid)

def tess_modes_set(m, modes):
    groups = ({22, 24, 25}, {1, 2, 3}, {4, 5}); n = 0
    for x in m.ins:
        if x[0] & 0xffff == 16 and m.entry and x[1] == m.entry[2] and len(x) == 3:
            for g, want in zip(groups, modes):
                if x[2] in g and want is not None and x[2] != want: x[2] = want; n += 1
    if n: m.index()
    return n

lines = []

# 1. caps & minmax
m1 = spv.Module((work / 'caps.spv').read_bytes())
dropped = spv.strip_unused_caps(m1)
mm = spv.precise_minmax(m1)
lines.append(f"caps.drop={dropped};mm={mm};sha={sha(m1.data())}")

# 2. vs pipeline
m2 = spv.Module((work / 'vs.spv').read_bytes())
spv.strip_unused_caps(m2)
spv.promote_locals(m2)
spv.precise_minmax(m2)
added = spv.init_outputs(m2, [1, 3])
gd = spv.gl_depth(m2, 10)
h10 = spv.has_spec_id(m2, 10)
vs_res = m2.resources()
rows, dyn_r = spv.block_rows(m2, vs_res[0]['id'])
m2.set_binding(vs_res[0]['id'], 2, 9)
iolocs = spv.io_locations(m2, spv.SC_INPUT)
io_str = [f"{k}:{v}" for k, v in iolocs.items()]
fns = [f"{k}:{v}" for k, v in spv.functions_named(m2).items()]
lines.append(f"vs.added={added};gd={gd};h10={h10};rows={rows};dyn={dyn_r};res={len(vs_res)};arr=1;iolocs={io_str};fns={fns};sha={sha(m2.data())}")

# 3. ps pipeline
m3 = spv.Module((work / 'ps.spv').read_bytes())
spv.strip_unused_caps(m3)
fsc = spv.formatless_storage_caps(m3)
efc = spv.extended_format_caps(m3)
wpa = spv.workgroup_plain_arrays(m3)
bts = spv.buffer_textures_split(m3)
nua = spv.nonuniform_arrays(m3)
spv.promote_locals(m3)
ioi = sorted(int(k) for k in spv.integer_only_inputs(m3).keys())
iout = sorted(spv.int_outputs(m3))
at = spv.alpha_test(m3, 20)
ret = spv.retype_outputs(m3, [0])
stor_vid = next(r['id'] for r in m3.resources() if r['name'] == 'img_stor')
iw = m_writes(m3, stor_vid)
ia = m_atomic(m3, stor_vid)
lines.append(f"ps.fsc={fsc};efc={efc};wpa={wpa};bts={bts};nua={nua};ioi={ioi};iout={iout};at={at};ret={ret};iw={iw};ia={ia};sha={sha(m3.data())}")

# 4. cs & ds
m4 = spv.Module((work / 'cs.spv').read_bytes())
sg = spv.subgroup_used(m4)
txq = spv.txq_extra_components(m4)
# shuffle_precheck checks cs + shuffle + LocalSize + workgroup_bytes
shuf_ok = (m4.model == 'cs' and any((x[0]&0xffff)==345 and m4.op(x[1]) in (21,22) and m4.types[x[1]][2]==32 and m4.consts.get(x[3],(0,[0]))[1]==[3] for x in m4.ins) and any(x[0]==17 for x in m4.modes) and spv.workgroup_bytes(m4) is not None)
lines.append(f"cs.sg={sg};txq={txq};shuf={shuf_ok};sha={sha(m4.data())}")

m5 = spv.Module((work / 'ds.spv').read_bytes())
tms = tess_modes_set(m5, (24, 2, None))
lines.append(f"ds.tms={tms};sha={sha(m5.data())}")

try:
    spv.Module(b'\x00' * 20)
    bad = False
except ValueError:
    bad = True
lines.append(f"bad={bad}")

print(json.dumps("\n".join(lines)))
"#;

    let out = Command::new(&python)
        .arg("-c")
        .arg(py_script)
        .arg(&repo)
        .arg(&work)
        .env("PYTHONUTF8", "1")
        .output()
        .expect("failed to execute python spv parity script");
    if !out.stderr.is_empty() {
        eprintln!("{}", String::from_utf8_lossy(&out.stderr));
    }
    assert!(
        out.status.success(),
        "python parity script failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let py_raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    // Normalize Python True/False and single-quoted lists to Rust Debug style for line comparison
    let py_report = py_raw
        .trim_matches('"')
        .replace("\\n", "\n")
        .replace("True", "true")
        .replace("False", "false")
        .replace('\'', "\"");
    if rs_report != py_report {
        eprintln!("=== RUST ===\n{rs_report}");
        eprintln!("=== PYTHON ===\n{py_report}");
    }
    assert_eq!(
        rs_report, py_report,
        "SPIR-V pass parity mismatch vs Python"
    );

    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn spv_passes_500_shader_benchmark() {
    let python = find_python();
    let work = temp_work_dir("bench500");
    let repo = repo_root();

    // Build 500 diverse synthetic SPIR-V modules (VS + PS variants)
    let mut shaders: Vec<(u8, Vec<u8>)> = Vec::with_capacity(500);
    for i in 0..500u32 {
        if i % 2 == 0 {
            let (bytes, _) = fixture_vs_pipeline(i + 1);
            shaders.push((0, bytes));
        } else {
            let (bytes, _) = fixture_ps_pipeline();
            shaders.push((1, bytes));
        }
    }

    // Write concatenated shader bundle for Python to load once and time purely the pass loop
    let mut bundle = Vec::new();
    for (kind, bytes) in &shaders {
        bundle.push(*kind);
        bundle.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        bundle.extend_from_slice(bytes);
    }
    let bundle_path = work.join("shaders500.bin");
    let py_hashes_path = work.join("py_hashes.txt");
    std::fs::write(&bundle_path, &bundle).unwrap();

    // Time Rust 500-shader batch
    let t_rs = Instant::now();
    let mut rs_hashes = Vec::with_capacity(500);
    for (kind, bytes) in &shaders {
        let mut m = SpvModule::parse(bytes).unwrap();
        let _ = m.strip_unused_caps().unwrap();
        if *kind == 0 {
            m.promote_locals().unwrap();
            let _ = m.precise_minmax().unwrap();
            let _ = m.init_outputs(&[1, 3]).unwrap();
            let _ = m.gl_depth(10).unwrap();
            let res = m.resources().unwrap();
            if let Some(first) = res.first() {
                m.set_binding(first.id, 2, 9).unwrap();
            }
            let _ = m.list_io_locations(1).unwrap();
        } else {
            let _ = m.formatless_storage_caps().unwrap();
            let _ = m.extended_format_caps().unwrap();
            let _ = m.workgroup_plain_arrays().unwrap();
            let _ = m.buffer_textures_split().unwrap();
            let _ = m.nonuniform_arrays().unwrap();
            m.promote_locals().unwrap();
            let _ = m.alpha_test(20).unwrap();
            let _ = m.retype_outputs(&[0]).unwrap();
        }
        rs_hashes.push(sha256_hex(&m.to_bytes()));
    }
    let rs_ms = t_rs.elapsed().as_secs_f64() * 1000.0;

    // Time Python 500-shader batch (pure Python vk_android_spv passes, excluding startup)
    let py_bench = r#"
import hashlib, struct, sys, time
from pathlib import Path

repo = Path(sys.argv[1])
bundle = Path(sys.argv[2]).read_bytes()
out_path = Path(sys.argv[3])
sys.path.insert(0, str(repo / 'packer'))
import vk_android_spv as spv

items = []
pos = 0
while pos < len(bundle):
    kind = bundle[pos]
    sz = struct.unpack_from('<I', bundle, pos + 1)[0]
    pos += 5
    items.append((kind, bundle[pos:pos + sz]))
    pos += sz

t0 = time.perf_counter()
hashes = []
for kind, data in items:
    m = spv.Module(data)
    spv.strip_unused_caps(m)
    if kind == 0:
        spv.promote_locals(m)
        spv.precise_minmax(m)
        spv.init_outputs(m, [1, 3])
        spv.gl_depth(m, 10)
        res = m.resources()
        if res:
            m.set_binding(res[0]['id'], 2, 9)
        spv.io_locations(m, spv.SC_INPUT)
    else:
        spv.formatless_storage_caps(m)
        spv.extended_format_caps(m)
        spv.workgroup_plain_arrays(m)
        spv.buffer_textures_split(m)
        spv.nonuniform_arrays(m)
        spv.promote_locals(m)
        spv.alpha_test(m, 20)
        spv.retype_outputs(m, [0])
    hashes.append(hashlib.sha256(m.data()).hexdigest())
py_ms = (time.perf_counter() - t0) * 1000.0
out_path.write_text("\n".join(hashes), encoding="utf-8", newline="\n")
print(f"{py_ms:.3f}")
"#;

    let out = Command::new(&python)
        .arg("-c")
        .arg(py_bench)
        .arg(&repo)
        .arg(&bundle_path)
        .arg(&py_hashes_path)
        .env("PYTHONUTF8", "1")
        .output()
        .expect("failed to execute python 500-shader benchmark");
    assert!(
        out.status.success(),
        "python 500-shader benchmark failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let py_ms: f64 = String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .expect("failed to parse python ms");
    let py_hashes_str = std::fs::read_to_string(&py_hashes_path).unwrap();
    let py_hashes: Vec<&str> = py_hashes_str.lines().collect();
    assert_eq!(rs_hashes.len(), 500);
    assert_eq!(py_hashes.len(), 500);
    for (idx, (rh, ph)) in rs_hashes.iter().zip(py_hashes.iter()).enumerate() {
        assert_eq!(rh, ph, "500-shader parity mismatch at shader {idx}");
    }

    println!(
        "[500-SHADER SPV BENCHMARK] Rust={rs_ms:.2} ms | Python={py_ms:.2} ms | speedup={:.2}x | 500/500 byte-identical",
        py_ms / rs_ms.max(0.001)
    );
    #[cfg(not(debug_assertions))]
    assert!(
        rs_ms < py_ms,
        "expected Rust spv-passes ({rs_ms:.2} ms) to beat Python ({py_ms:.2} ms)"
    );

    let _ = std::fs::remove_dir_all(&work);
}

/// retype_outputs on the real pixel shaders of tests/fixtures/spvn (they reach their colour outputs through access chains, which the
/// synthetic module above does not): the same locations retyped and the same bytes as the Python, or a refusal in both.
#[test]
fn retype_outputs_fixtures_vs_python() {
    let python = find_python();
    let repo = repo_root();
    let mut files: Vec<PathBuf> = std::fs::read_dir(repo.join("tests/fixtures/spvn"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.to_string_lossy().ends_with(".ps.spv"))
        .collect();
    files.sort();
    assert!(files.len() >= 5, "pixel shader fixtures missing");
    let locs: Vec<u32> = (0..8).collect();
    let rs: Vec<String> = files
        .iter()
        .map(|f| {
            let mut m = SpvModule::parse(&std::fs::read(f).unwrap()).unwrap();
            match m.retype_outputs(&locs) {
                Ok(r) => format!("{r:?} {}", sha256_hex(&m.to_bytes())),
                Err(_) => "refused".to_string(),
            }
        })
        .collect();
    let script = r#"
import hashlib, sys
sys.path.insert(0, sys.argv[1] + '/packer')
import vk_android_spv as spv
for f in sys.argv[2:]:
    m = spv.Module(open(f, 'rb').read())
    try: r = spv.retype_outputs(m, range(8)); print(f"{r} {hashlib.sha256(m.data()).hexdigest()}")
    except ValueError: print('refused')
"#;
    let out = Command::new(&python)
        .arg("-c")
        .arg(script)
        .arg(&repo)
        .args(&files)
        .env("PYTHONUTF8", "1")
        .output()
        .expect("failed to execute python retype_outputs script");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let py: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(
        rs, py,
        "retype_outputs differs from the Python on {files:?}"
    );
    assert!(
        rs.iter().all(|r| r != "refused"),
        "every fixture is retyped"
    );
}
