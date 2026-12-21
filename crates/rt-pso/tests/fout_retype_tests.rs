// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Tests for fout_retype modeled on engine/host/tests/t_android_spvpatch.c.

use core::ffi::{CStr, c_char, c_void};

use rt_pso::fout_retype::{fout_retype, pn_pso_fout_retype_alloc};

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

/// Fragment shader with a float vec4 Output at Location 0 (%20), whole store, component store, and load.
fn frag_module(chain_len: usize, with_init: bool, call_use: bool) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 40, 0];
    w.extend(ins(17, &[1]));
    w.extend(ins(14, &[0, 1]));
    w.extend(ins(15, &[4, 1, 0x6e69_616d, 0, 20]));
    w.extend(ins(71, &[20, 30, 0])); // Location 0
    w.extend(ins(19, &[2])); // void
    w.extend(ins(33, &[3, 2])); // fn()
    w.extend(ins(22, &[4, 32])); // float
    w.extend(ins(23, &[5, 4, 4])); // vec4
    w.extend(ins(32, &[6, 3, 5])); // ptr Output vec4
    w.extend(ins(32, &[7, 3, 4])); // ptr Output float
    w.extend(ins(21, &[8, 32, 0])); // u32
    w.extend(ins(43, &[8, 9, 0])); // const u32 0
    w.extend(ins(43, &[4, 10, 0x3f80_0000])); // const float 1.0
    w.extend(ins(44, &[5, 11, 10, 10, 10, 10])); // vec4(1.0)
    if with_init {
        w.extend(ins(59, &[6, 20, 3, 11]));
    } else {
        w.extend(ins(59, &[6, 20, 3]));
    }
    w.extend(ins(54, &[2, 1, 0, 3]));
    w.extend(ins(248, &[21]));
    w.extend(ins(62, &[20, 11])); // OpStore whole vec4
    w.extend(ins(61, &[5, 22, 20])); // OpLoad whole vec4
    if chain_len == 1 {
        w.extend(ins(65, &[7, 23, 20, 9]));
        w.extend(ins(62, &[23, 10]));
    } else if chain_len >= 2 {
        w.extend(ins(65, &[7, 23, 20, 9, 9]));
    }
    if call_use {
        w.extend(ins(57, &[2, 24, 1, 20]));
    }
    w.extend(ins(253, &[]));
    w.extend(ins(56, &[]));
    w
}

#[test]
fn retypes_output_as_uint_and_int() {
    let m = frag_module(1, false, false);
    for (um, sm, int_types) in [(1u32, 0u32, 1usize), (0u32, 1u32, 2usize)] {
        let out = fout_retype(&m, um, sm).expect("ok").expect("rewritten");
        assert_eq!(
            count_op(&out, 124),
            3,
            "bitcast for whole store, load, component store"
        );
        assert_eq!(count_op(&out, 21), int_types, "uint reused, int added");
        assert!(out[3] > m[3]);
    }
}

#[test]
fn refuses_with_exact_c_texts() {
    let m = frag_module(0, false, false);
    assert_eq!(fout_retype(&[0; 3], 1, 0).unwrap_err(), "not SPIR-V");
    assert_eq!(
        fout_retype(&m, 0, 0).unwrap_err(),
        "no output, or an output both uint and int"
    );
    assert_eq!(
        fout_retype(&m, 1, 1).unwrap_err(),
        "no output, or an output both uint and int"
    );
    assert_eq!(
        fout_retype(&m, 2, 0).unwrap_err(),
        "outputs 0x2 are not float Output variables"
    );
    assert_eq!(
        fout_retype(&frag_module(0, true, false), 1, 0).unwrap_err(),
        "output 0 has an initializer"
    );
    assert_eq!(
        fout_retype(&frag_module(2, false, false), 1, 0).unwrap_err(),
        "an access chain of 2 indexes into a retyped output"
    );
    assert_eq!(
        fout_retype(&frag_module(0, false, true), 1, 0).unwrap_err(),
        "opcode 57 uses a retyped output (id 20)"
    );
}

#[test]
fn c_abi_round_trip() {
    let m = frag_module(1, false, false);
    let mut onw = 0usize;
    let mut err = [0 as c_char; 128];
    // SAFETY: valid input and writable output slots.
    let p = unsafe {
        pn_pso_fout_retype_alloc(
            m.as_ptr(),
            m.len(),
            1,
            0,
            &mut onw,
            err.as_mut_ptr(),
            err.len(),
        )
    };
    assert!(!p.is_null());
    assert_eq!(onw, fout_retype(&m, 1, 0).unwrap().unwrap().len());
    // SAFETY: allocated by `malloc`.
    unsafe { free(p.cast::<c_void>()) };

    // SAFETY: refused location fills error buffer.
    let p_bad = unsafe {
        pn_pso_fout_retype_alloc(
            m.as_ptr(),
            m.len(),
            2,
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
        "outputs 0x2 are not float Output variables"
    );
}
