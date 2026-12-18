// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! out_local: a pixel shader's outputs it reads back made private.

use rt_pso::out_local;

const OP_ENTRY_POINT: u32 = 15;
const OP_TYPE_POINTER: u32 = 32;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_STORE: u32 = 62;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_FUNCTION_CALL: u32 = 57;
const OP_RETURN: u32 = 253;

fn i(op: u32, a: &[u32]) -> Vec<u32> {
    let mut v = vec![(a.len() as u32 + 1) << 16 | op];
    v.extend_from_slice(a);
    v
}

/// A pixel shader: colour 0 (%20, vec4 Output) set through an access chain, read back, a kill when its alpha is
/// below 0.5, else a return (`returns` returns: the others in a branch of their own).
fn module(version: u32, model: u32, read_back: bool, returns: usize) -> Vec<u32> {
    let mut m = vec![0x0723_0203, version, 0, 100, 0];
    m.extend(i(17, &[1])); // Capability Shader
    m.extend(i(14, &[0, 1])); // MemoryModel Logical GLSL450
    m.extend(i(OP_ENTRY_POINT, &[model, 30, 0x6e69_616d, 0, 20])); // "main", interface %20
    m.extend(i(71, &[20, 30, 0])); // Decorate %20 Location 0
    m.extend(i(19, &[2])); // void
    m.extend(i(33, &[3, 2])); // fn void()
    m.extend(i(22, &[4, 32])); // float
    m.extend(i(23, &[5, 4, 4])); // vec4
    m.extend(i(21, &[6, 32, 1])); // int
    m.extend(i(43, &[6, 7, 3])); // int 3
    m.extend(i(43, &[4, 8, 0x3f00_0000])); // float 0.5
    m.extend(i(20, &[9])); // bool
    m.extend(i(OP_TYPE_POINTER, &[10, 3, 5])); // Output vec4
    m.extend(i(OP_TYPE_POINTER, &[11, 3, 4])); // Output float
    m.extend(i(OP_VARIABLE, &[10, 20, 3]));
    m.extend(i(54, &[2, 30, 0, 3])); // Function
    m.extend(i(248, &[31])); // Label
    m.extend(i(OP_ACCESS_CHAIN, &[11, 32, 20, 7]));
    m.extend(i(OP_STORE, &[32, 8]));
    if read_back {
        m.extend(i(OP_LOAD, &[5, 33, 20]));
        m.extend(i(81, &[4, 34, 33, 3])); // CompositeExtract .w
        m.extend(i(184, &[9, 35, 34, 8])); // FOrdLessThan
        m.extend(i(247, &[36, 0])); // SelectionMerge
        m.extend(i(250, &[35, 37, 36])); // BranchConditional
        m.extend(i(248, &[37]));
        m.extend(i(252, &[])); // Kill
        m.extend(i(248, &[36]));
    }
    for r in 1..returns {
        let (yes, no) = (40 + 2 * r as u32, 41 + 2 * r as u32);
        m.extend(i(247, &[no, 0]));
        m.extend(i(250, &[35, yes, no]));
        m.extend(i(248, &[yes]));
        m.extend(i(OP_RETURN, &[]));
        m.extend(i(248, &[no]));
    }
    m.extend(i(OP_RETURN, &[]));
    m.extend(i(56, &[])); // FunctionEnd
    m
}

fn insts(w: &[u32]) -> Vec<&[u32]> {
    let mut out = Vec::new();
    let mut k = 5;
    while k < w.len() {
        let n = (w[k] >> 16) as usize;
        out.push(&w[k..k + n]);
        k += n;
    }
    out
}

#[test]
fn a_read_back_output_is_kept_private_and_written_once_before_the_return() {
    let w = module(0x0001_0300, 4, true, 1);
    let o = out_local(&w).expect("rewritten");
    let ins = insts(&o);
    let twin = ins
        .iter()
        .find(|x| x[0] & 0xffff == OP_VARIABLE && x[3] == 6)
        .expect("a Private twin")[2];
    let ptr = ins
        .iter()
        .find(|x| x[0] & 0xffff == OP_VARIABLE && x[2] == twin)
        .unwrap()[1];
    assert!(
        ins.iter()
            .any(|x| x[0] & 0xffff == OP_TYPE_POINTER && x[1] == ptr && x[2] == 6 && x[3] == 5)
    );
    // no load of the output any more; the access chain and the read take the twin
    assert!(!ins.iter().any(|x| x[0] & 0xffff == OP_LOAD && x[3] == 20));
    let chain = ins
        .iter()
        .find(|x| x[0] & 0xffff == OP_ACCESS_CHAIN)
        .unwrap();
    assert_eq!(chain[3], twin);
    assert!(
        ins.iter().any(|x| x[0] & 0xffff == OP_TYPE_POINTER
            && x[1] == chain[1]
            && x[2] == 6
            && x[3] == 4)
    );
    assert!(
        ins.iter()
            .any(|x| x[0] & 0xffff == OP_LOAD && x[2] == 33 && x[3] == twin)
    );
    // the output is written once, just before the return, from the twin
    let stores: Vec<usize> = (0..ins.len())
        .filter(|&k| ins[k][0] & 0xffff == OP_STORE && ins[k][1] == 20)
        .collect();
    assert_eq!(stores.len(), 1);
    let s = stores[0];
    assert_eq!(ins[s + 1][0] & 0xffff, OP_RETURN);
    assert_eq!(ins[s - 1][0] & 0xffff, OP_LOAD);
    assert_eq!((ins[s - 1][3], ins[s - 1][2]), (twin, ins[s][2]));
    // ids above the old bound, the bound raised; SPIR-V 1.3 lists no Private variable in the interface
    assert!(twin >= 100 && o[3] > twin);
    assert_eq!(ins[2], &i(OP_ENTRY_POINT, &[4, 30, 0x6e69_616d, 0, 20])[..]);
}

#[test]
fn every_return_gets_its_copy_and_spirv_1_4_lists_the_twin() {
    let o = out_local(&module(0x0001_0400, 4, true, 3)).expect("rewritten");
    let ins = insts(&o);
    let returns = ins.iter().filter(|x| x[0] & 0xffff == OP_RETURN).count();
    let stores = ins
        .iter()
        .filter(|x| x[0] & 0xffff == OP_STORE && x[1] == 20)
        .count();
    assert_eq!((returns, stores), (3, 3));
    let twin = ins
        .iter()
        .find(|x| x[0] & 0xffff == OP_VARIABLE && x[3] == 6)
        .unwrap()[2];
    let entry = ins
        .iter()
        .find(|x| x[0] & 0xffff == OP_ENTRY_POINT)
        .unwrap();
    assert_eq!(&entry[5..], &[20, twin]);
}

#[test]
fn modules_without_a_read_back_or_with_another_use_are_left_alone() {
    assert_eq!(
        out_local(&module(0x0001_0300, 4, false, 1)),
        None,
        "no read"
    );
    assert_eq!(
        out_local(&module(0x0001_0300, 0, true, 1)),
        None,
        "a vertex shader"
    );
    assert_eq!(out_local(&[1, 2, 3]), None, "not SPIR-V");
    // the output passed to a function call
    let mut w = module(0x0001_0300, 4, true, 1);
    let at = w.len() - 2; // before the Return
    w.splice(at..at, i(OP_FUNCTION_CALL, &[2, 90, 30, 20]));
    assert_eq!(out_local(&w), None);
}

unsafe extern "C" {
    fn free(p: *mut core::ffi::c_void);
}

/// The depth rewrite as C gives it for a module without a FragDepth store: nothing.
unsafe extern "C" fn no_depth(_: *const u32, _: usize, _: *mut usize) -> *mut u32 {
    core::ptr::null_mut()
}

#[test]
fn the_replays_pixel_module_prep_applies_it_behind_its_switch() {
    let w = module(0x0001_0300, 4, true, 1);
    let mut n = 0usize;
    for mode in [0, 2] {
        let off = unsafe { rt_pso::pn_pso_fs_prep(no_depth, w.as_ptr(), w.len(), &mut n, mode, 0) };
        assert!(off.is_null(), "DM_VK_OUT_LOCAL=0: as before");
        let on = unsafe { rt_pso::pn_pso_fs_prep(no_depth, w.as_ptr(), w.len(), &mut n, mode, 1) };
        assert!(!on.is_null());
        let got = unsafe { core::slice::from_raw_parts(on, n) }.to_vec();
        unsafe { free(on.cast()) };
        assert_eq!(Some(got), out_local(&w), "mode {mode}");
    }
    let plain = module(0x0001_0300, 4, false, 1);
    let none =
        unsafe { rt_pso::pn_pso_fs_prep(no_depth, plain.as_ptr(), plain.len(), &mut n, 0, 1) };
    assert!(none.is_null(), "no read back: left alone");
}

/// Two vec4 outputs (%20 at location 0, %21 at location 1, %21 with an initializer when `init`), both read back;
/// with `private_first` a Private vec4 pointer (%12) declared before them, with `helper` a second function storing to %20.
fn mrt_module(init: bool, private_first: bool, helper: bool) -> Vec<u32> {
    let mut m = vec![0x0723_0203, 0x0001_0300, 0, 100, 0];
    m.extend(i(17, &[1]));
    m.extend(i(14, &[0, 1]));
    m.extend(i(OP_ENTRY_POINT, &[4, 30, 0x6e69_616d, 0, 20, 21]));
    m.extend(i(71, &[20, 30, 0]));
    m.extend(i(71, &[21, 30, 1]));
    m.extend(i(19, &[2]));
    m.extend(i(33, &[3, 2]));
    m.extend(i(22, &[4, 32]));
    m.extend(i(23, &[5, 4, 4]));
    m.extend(i(43, &[4, 8, 0x3f00_0000]));
    m.extend(i(44, &[5, 15, 8, 8, 8, 8])); // vec4(0.5)
    m.extend(i(OP_TYPE_POINTER, &[10, 3, 5]));
    if private_first {
        m.extend(i(OP_TYPE_POINTER, &[12, 6, 5]));
    }
    m.extend(i(OP_VARIABLE, &[10, 20, 3]));
    m.extend(i(
        OP_VARIABLE,
        &if init {
            vec![10, 21, 3, 15]
        } else {
            vec![10, 21, 3]
        },
    ));
    m.extend(i(54, &[2, 30, 0, 3]));
    m.extend(i(248, &[31]));
    m.extend(i(OP_STORE, &[20, 15]));
    m.extend(i(OP_LOAD, &[5, 33, 20]));
    m.extend(i(OP_LOAD, &[5, 34, 21]));
    m.extend(i(OP_RETURN, &[]));
    m.extend(i(56, &[]));
    if helper {
        m.extend(i(54, &[2, 50, 0, 3]));
        m.extend(i(248, &[51]));
        m.extend(i(OP_STORE, &[20, 15]));
        m.extend(i(OP_RETURN, &[]));
        m.extend(i(56, &[]));
    }
    m
}

fn twins(ins: &[&[u32]]) -> Vec<Vec<u32>> {
    ins.iter()
        .filter(|x| x[0] & 0xffff == OP_VARIABLE && x[3] == 6)
        .map(|x| x.to_vec())
        .collect()
}

#[test]
fn two_outputs_of_one_type_share_a_private_pointer_and_an_initializer_starts_its_twin() {
    for private_first in [false, true] {
        let o = out_local(&mrt_module(true, private_first, false)).expect("rewritten");
        let ins = insts(&o);
        let t = twins(&ins);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0][1], t[1][1], "one Private vec4 pointer");
        if private_first {
            assert_eq!(t[0][1], 12, "the module's own");
        }
        let privates = ins
            .iter()
            .filter(|x| x[0] & 0xffff == OP_TYPE_POINTER && x[2] == 6)
            .count();
        assert_eq!(privates, 1);
        // %21's twin starts with its initializer; %20's has none
        let of = |v: u32| {
            ins.iter()
                .position(|x| x[0] & 0xffff == OP_VARIABLE && x[2] == v)
                .unwrap()
        };
        assert_eq!(ins[of(20) + 1].len(), 4);
        assert_eq!(&ins[of(21) + 1][3..], &[6, 15]);
        let loads_of_outputs = ins
            .iter()
            .filter(|x| x[0] & 0xffff == OP_LOAD && (x[3] == 20 || x[3] == 21))
            .count();
        assert_eq!(loads_of_outputs, 0);
        assert_eq!(
            ins.iter()
                .filter(|x| x[0] & 0xffff == OP_STORE && (x[1] == 20 || x[1] == 21))
                .count(),
            2
        );
    }
}

#[test]
fn an_output_another_function_touches_is_left_alone() {
    assert!(out_local(&mrt_module(false, false, false)).is_some());
    assert_eq!(out_local(&mrt_module(false, false, true)), None);
}

/// The depth rewrite's result as C gives it: a malloc'd copy of the module with one word changed.
unsafe extern "C" fn depth_copy(w: *const u32, nw: usize, out_nw: *mut usize) -> *mut u32 {
    unsafe extern "C" {
        fn malloc(n: usize) -> *mut core::ffi::c_void;
    }
    let p = unsafe { malloc(nw * 4) }.cast::<u32>();
    unsafe {
        core::ptr::copy_nonoverlapping(w, p, nw);
        *p.add(2) = 7; // the generator word, so the result is told apart
        *out_nw = nw;
    }
    p
}

#[test]
fn the_prep_rewrites_the_depth_rewrites_result_and_frees_it() {
    let w = module(0x0001_0300, 4, true, 1);
    let mut n = 0usize;
    let on = unsafe { rt_pso::pn_pso_fs_prep(depth_copy, w.as_ptr(), w.len(), &mut n, 0, 1) };
    let got = unsafe { core::slice::from_raw_parts(on, n) }.to_vec();
    unsafe { free(on.cast()) };
    let mut want = w.clone();
    want[2] = 7;
    assert_eq!(Some(got), out_local(&want));
}
