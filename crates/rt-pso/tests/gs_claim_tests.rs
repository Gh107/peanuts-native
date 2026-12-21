// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Tests for gs_claim modeled on engine/host/tests/t_android_spvpatch.c.

use core::ffi::{CStr, c_char, c_void};

use rt_pso::gs_claim::{gs_claim, pn_pso_gs_claim_alloc};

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

/// Geometry shader with a StorageBuffer store and an AtomicExchange (2 memory writes),
/// plus an OpPhi referencing the split block.
fn gs_with_writes(multi_invoc: bool, loop_header: bool) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 40, 0];
    w.extend(ins(17, &[2])); // Geometry
    w.extend(ins(14, &[0, 1]));
    w.extend(ins(15, &[3, 1, 0x6e69_616d, 0, 20])); // OpEntryPoint Geometry %1 "main" %20
    if multi_invoc {
        w.extend(ins(16, &[1, 0, 2])); // Invocations 2
    }
    w.extend(ins(71, &[12, 3])); // BufferBlock
    w.extend(ins(72, &[12, 0, 35, 0])); // Offset 0
    w.extend(ins(71, &[20, 34, 0])); // DescriptorSet 0
    w.extend(ins(71, &[20, 33, 0])); // Binding 0
    w.extend(ins(19, &[2])); // void
    w.extend(ins(33, &[3, 2])); // fn()
    w.extend(ins(21, &[4, 32, 0])); // u32
    w.extend(ins(43, &[4, 5, 0])); // const u32 0
    w.extend(ins(43, &[4, 6, 1])); // const u32 1
    w.extend(ins(29, &[11, 4])); // runtime array u32
    w.extend(ins(30, &[12, 11])); // struct
    w.extend(ins(32, &[13, 12, 12])); // ptr StorageBuffer struct
    w.extend(ins(32, &[14, 12, 4])); // ptr StorageBuffer u32
    w.extend(ins(59, &[13, 20, 12])); // SSBO var %20
    w.extend(ins(54, &[2, 1, 0, 3])); // main
    w.extend(ins(248, &[21])); // entry label
    w.extend(ins(65, &[14, 22, 20, 5, 5])); // access chain %22
    w.extend(ins(62, &[22, 6])); // OpStore to SSBO (write 1)
    w.extend(ins(229, &[4, 23, 22, 6, 5, 6])); // OpAtomicExchange on SSBO (write 2)
    if loop_header {
        w.extend(ins(246, &[25, 24, 0])); // OpLoopMerge
    }
    w.extend(ins(249, &[24])); // Branch %24
    w.extend(ins(248, &[24])); // Label %24
    w.extend(ins(245, &[4, 26, 23, 21])); // OpPhi referencing split block %21
    w.extend(ins(218, &[])); // OpEmitVertex
    w.extend(ins(253, &[])); // OpReturn
    w.extend(ins(56, &[])); // OpFunctionEnd
    w
}

#[test]
fn guards_memory_writes_and_remaps_phi() {
    let m = gs_with_writes(false, false);
    let (out, count) = gs_claim(&m, 255).expect("ok").expect("rewritten");
    assert_eq!(count, 2);
    assert_eq!(count_op(&out, 218), count_op(&m, 218), "emits unchanged");
    assert_eq!(
        count_op(&out, 247),
        count_op(&m, 247) + count,
        "one selection per write"
    );
    assert_eq!(
        count_op(&out, 229),
        count_op(&m, 229) + 1,
        "one atomic exchange for claim"
    );
    // The original OpPhi in %24 must no longer name %21 directly.
    let mut i = 5;
    let mut phi_seen = 0;
    while i < out.len() {
        let op = out[i] & 0xffff;
        let len = (out[i] >> 16) as usize;
        if op == 245 && out[i + 2] == 26 {
            assert_ne!(out[i + 4], 21, "phi parent remapped past split block");
            phi_seen += 1;
        }
        i += len;
    }
    assert_eq!(phi_seen, 1);
}

#[test]
fn noop_and_errors() {
    let mut plain = vec![0x0723_0203, 0x0001_0300, 0, 10, 0];
    plain.extend(ins(15, &[3, 1, 0x6e69_616d, 0]));
    plain.extend(ins(19, &[2]));
    plain.extend(ins(33, &[3, 2]));
    plain.extend(ins(21, &[4, 32, 0]));
    plain.extend(ins(54, &[2, 1, 0, 3]));
    plain.extend(ins(248, &[5]));
    plain.extend(ins(218, &[]));
    plain.extend(ins(253, &[]));
    plain.extend(ins(56, &[]));
    assert!(gs_claim(&plain, 255).expect("ok").is_none());

    assert_eq!(gs_claim(&[0; 3], 255).unwrap_err(), "not SPIR-V");
    assert_eq!(
        gs_claim(&gs_with_writes(true, false), 255).unwrap_err(),
        "2 invocations a primitive: they would share its claim"
    );
    assert_eq!(
        gs_claim(&gs_with_writes(false, true), 255).unwrap_err(),
        "a memory write in a loop header block"
    );
}

#[test]
fn c_abi_count_and_alloc() {
    let m = gs_with_writes(false, false);
    let mut err = [0 as c_char; 128];
    // SAFETY: valid input, null out selects count-only mode.
    let counted = unsafe {
        pn_pso_gs_claim_alloc(
            m.as_ptr(),
            m.len(),
            255,
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            err.as_mut_ptr(),
            err.len(),
        )
    };
    assert_eq!(counted, 2);

    let mut out_ptr: *mut u32 = core::ptr::null_mut();
    let mut out_nw = 0usize;
    // SAFETY: valid input and writable output slots.
    let r = unsafe {
        pn_pso_gs_claim_alloc(
            m.as_ptr(),
            m.len(),
            255,
            &mut out_ptr,
            &mut out_nw,
            err.as_mut_ptr(),
            err.len(),
        )
    };
    assert_eq!(r, 2);
    assert!(!out_ptr.is_null());
    assert!(out_nw > m.len());
    // SAFETY: allocated by `malloc`.
    unsafe { free(out_ptr.cast::<c_void>()) };

    // SAFETY: null input fails cleanly.
    let r_null = unsafe {
        pn_pso_gs_claim_alloc(
            core::ptr::null(),
            0,
            255,
            &mut out_ptr,
            &mut out_nw,
            err.as_mut_ptr(),
            err.len(),
        )
    };
    assert_eq!(r_null, -1);
    assert!(out_ptr.is_null());
    // SAFETY: NUL-terminated by call.
    assert_eq!(
        unsafe { CStr::from_ptr(err.as_ptr()) }.to_str().unwrap(),
        "not SPIR-V"
    );
}
