// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Tests for gs_link modeled on engine/host/tests/t_android_spvpatch.c.

use core::ffi::{CStr, c_char, c_void};

use rt_pso::gs_link::{gs_link, pn_pso_gs_link_alloc};

unsafe extern "C" {
    fn free(p: *mut c_void);
}

// From t_android_spvpatch.c: GS already declaring Input array at Location 0.
const GS_REUSE_IN: [u32; 122] = [
    0x0723_0203, 0x0001_0600, 0x0007_0000, 0x0000_0015, 0x0000_0000, 0x0002_0011, 0x0000_0002,
    0x0003_000e, 0x0000_0000, 0x0000_0001, 0x0007_000f, 0x0000_0003, 0x0000_0001, 0x6e69_616d,
    0x0000_0000, 0x0000_0002, 0x0000_0003, 0x0003_0010, 0x0000_0001, 0x0000_0016, 0x0004_0010,
    0x0000_0001, 0x0000_0000, 0x0000_0001, 0x0003_0010, 0x0000_0001, 0x0000_001d, 0x0004_0010,
    0x0000_0001, 0x0000_001a, 0x0000_0003, 0x0003_0047, 0x0000_0004, 0x0000_0002, 0x0005_0048,
    0x0000_0004, 0x0000_0000, 0x0000_000b, 0x0000_0000, 0x0004_0047, 0x0000_0003, 0x0000_001e,
    0x0000_0000, 0x0002_0013, 0x0000_0005, 0x0003_0021, 0x0000_0006, 0x0000_0005, 0x0003_0016,
    0x0000_0007, 0x0000_0020, 0x0004_0017, 0x0000_0008, 0x0000_0007, 0x0000_0004, 0x0004_0015,
    0x0000_0009, 0x0000_0020, 0x0000_0000, 0x0004_002b, 0x0000_0009, 0x0000_000a, 0x0000_0003,
    0x0004_0015, 0x0000_000b, 0x0000_0020, 0x0000_0001, 0x0004_002b, 0x0000_000b, 0x0000_000c,
    0x0000_0000, 0x0003_001e, 0x0000_0004, 0x0000_0008, 0x0004_001c, 0x0000_000d, 0x0000_0004,
    0x0000_000a, 0x0004_0020, 0x0000_000e, 0x0000_0001, 0x0000_000d, 0x0004_003b, 0x0000_000e,
    0x0000_0002, 0x0000_0001, 0x0004_001c, 0x0000_000f, 0x0000_0008, 0x0000_000a, 0x0004_0020,
    0x0000_0010, 0x0000_0001, 0x0000_000f, 0x0004_003b, 0x0000_0010, 0x0000_0003, 0x0000_0001,
    0x0004_0020, 0x0000_0011, 0x0000_0001, 0x0000_0008, 0x0005_0036, 0x0000_0005, 0x0000_0001,
    0x0000_0000, 0x0000_0006, 0x0002_00f8, 0x0000_0012, 0x0005_0041, 0x0000_0011, 0x0000_0013,
    0x0000_0003, 0x0000_000c, 0x0004_003d, 0x0000_0008, 0x0000_0014, 0x0000_0013, 0x0001_00da,
    0x0001_00db, 0x0001_00fd, 0x0001_0038,
];

const VS_LOC0: [u32; 63] = [
    0x0723_0203, 0x0001_0600, 0x0007_0000, 0x0000_000b, 0x0000_0000, 0x0002_0011, 0x0000_0001,
    0x0003_000e, 0x0000_0000, 0x0000_0001, 0x0006_000f, 0x0000_0000, 0x0000_0001, 0x6e69_616d,
    0x0000_0000, 0x0000_0002, 0x0004_0047, 0x0000_0002, 0x0000_001e, 0x0000_0000, 0x0002_0013,
    0x0000_0003, 0x0003_0021, 0x0000_0004, 0x0000_0003, 0x0003_0016, 0x0000_0005, 0x0000_0020,
    0x0004_0017, 0x0000_0006, 0x0000_0005, 0x0000_0004, 0x0004_002b, 0x0000_0005, 0x0000_0007,
    0x0000_0000, 0x0007_002c, 0x0000_0006, 0x0000_0008, 0x0000_0007, 0x0000_0007, 0x0000_0007,
    0x0000_0007, 0x0004_0020, 0x0000_0009, 0x0000_0003, 0x0000_0006, 0x0004_003b, 0x0000_0009,
    0x0000_0002, 0x0000_0003, 0x0005_0036, 0x0000_0003, 0x0000_0001, 0x0000_0000, 0x0000_0004,
    0x0002_00f8, 0x0000_000a, 0x0003_003e, 0x0000_0002, 0x0000_0008, 0x0001_00fd, 0x0001_0038,
];

const FS_LOC0: [u32; 72] = [
    0x0723_0203, 0x0001_0600, 0x0007_0000, 0x0000_000c, 0x0000_0000, 0x0002_0011, 0x0000_0001,
    0x0003_000e, 0x0000_0000, 0x0000_0001, 0x0007_000f, 0x0000_0004, 0x0000_0001, 0x6e69_616d,
    0x0000_0000, 0x0000_0002, 0x0000_0003, 0x0003_0010, 0x0000_0001, 0x0000_0007, 0x0004_0047,
    0x0000_0002, 0x0000_001e, 0x0000_0000, 0x0004_0047, 0x0000_0003, 0x0000_001e, 0x0000_0000,
    0x0002_0013, 0x0000_0004, 0x0003_0021, 0x0000_0005, 0x0000_0004, 0x0003_0016, 0x0000_0006,
    0x0000_0020, 0x0004_0017, 0x0000_0007, 0x0000_0006, 0x0000_0004, 0x0004_0020, 0x0000_0008,
    0x0000_0001, 0x0000_0007, 0x0004_003b, 0x0000_0008, 0x0000_0002, 0x0000_0001, 0x0004_0020,
    0x0000_0009, 0x0000_0003, 0x0000_0007, 0x0004_003b, 0x0000_0009, 0x0000_0003, 0x0000_0003,
    0x0005_0036, 0x0000_0004, 0x0000_0001, 0x0000_0000, 0x0000_0005, 0x0002_00f8, 0x0000_000a,
    0x0004_003d, 0x0000_0007, 0x0000_000b, 0x0000_0002, 0x0003_003e, 0x0000_0003, 0x0000_000b,
    0x0001_00fd, 0x0001_0038,
];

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

fn storage_of(w: &[u32], id: u32) -> Option<u32> {
    let mut i = 5;
    while i < w.len() {
        let op = w[i] & 0xffff;
        let len = (w[i] >> 16) as usize;
        if op == 59 && len >= 4 && w[i + 2] == id {
            return Some(w[i + 3]);
        }
        i += len;
    }
    None
}

fn first_body(w: &[u32]) -> usize {
    let mut i = 5;
    while i < w.len() {
        if (w[i] & 0xffff) == 54 {
            return i;
        }
        i += (w[i] >> 16) as usize;
    }
    panic!("no OpFunction");
}

#[test]
fn reuses_existing_gs_input_array() {
    let (out, copied, nulled) = gs_link(&GS_REUSE_IN, &VS_LOC0, &FS_LOC0)
        .expect("ok")
        .expect("linked");
    assert_eq!((copied, nulled), (1, 0));
    let mut in_loc0_vars = 0;
    let mut i = 5;
    while i < out.len() {
        let op = out[i] & 0xffff;
        let len = (out[i] >> 16) as usize;
        if op == 71
            && len >= 4
            && out[i + 2] == 30
            && out[i + 3] == 0
            && storage_of(&out, out[i + 1]) == Some(1)
        {
            in_loc0_vars += 1;
        }
        i += len;
    }
    assert_eq!(in_loc0_vars, 1);
    assert_eq!(count_op(&out, 218), count_op(&GS_REUSE_IN, 218));
    assert_eq!(
        count_op(&out, 62),
        count_op(&GS_REUSE_IN, 62) + count_op(&GS_REUSE_IN, 218)
    );
}

#[test]
fn nulls_missing_vs_output_and_handles_noop_and_corrupt_body() {
    // Minimal VS with no outputs.
    let vs_empty = [
        0x0723_0203, 0x0001_0300, 0, 10, 0, 0x0002_0013, 1, 0x0003_0021, 2, 1, 0x0005_0036, 1, 3,
        0, 2, 0x0002_00f8, 4, 0x0001_00fd, 0x0001_0038,
    ];
    let (out, copied, nulled) = gs_link(&GS_REUSE_IN, &vs_empty, &FS_LOC0)
        .expect("ok")
        .expect("linked");
    assert_eq!((copied, nulled), (0, 1));
    assert_eq!(count_op(&out, 46), 1, "one OpConstantNull");

    // FS with no inputs: nothing to add.
    assert!(gs_link(&GS_REUSE_IN, &VS_LOC0, &vs_empty).expect("ok").is_none());

    // Corrupt body instruction lengths (0 and 0x4000).
    let at = first_body(&GS_REUSE_IN);
    for bad_len in [0u32, 0x4000] {
        let mut m = GS_REUSE_IN.to_vec();
        m[at] = (m[at] & 0xffff) | (bad_len << 16);
        assert_eq!(
            gs_link(&m, &VS_LOC0, &FS_LOC0).unwrap_err(),
            "not SPIR-V (geometry)"
        );
    }
}

#[test]
fn c_abi_link_and_error() {
    let (mut cp, mut nl, mut onw) = (0u32, 0u32, 0usize);
    let mut err = [0 as c_char; 128];
    // SAFETY: valid input buffers and writable output slots.
    let p = unsafe {
        pn_pso_gs_link_alloc(
            GS_REUSE_IN.as_ptr(),
            GS_REUSE_IN.len(),
            VS_LOC0.as_ptr(),
            VS_LOC0.len(),
            FS_LOC0.as_ptr(),
            FS_LOC0.len(),
            &mut cp,
            &mut nl,
            &mut onw,
            err.as_mut_ptr(),
            err.len(),
        )
    };
    assert!(!p.is_null());
    assert_eq!((cp, nl), (1, 0));
    assert!(onw > GS_REUSE_IN.len());
    // SAFETY: allocated by `malloc`.
    unsafe { free(p.cast::<c_void>()) };

    // SAFETY: null geometry module yields error string.
    let p_err = unsafe {
        pn_pso_gs_link_alloc(
            core::ptr::null(),
            0,
            VS_LOC0.as_ptr(),
            VS_LOC0.len(),
            FS_LOC0.as_ptr(),
            FS_LOC0.len(),
            &mut cp,
            &mut nl,
            &mut onw,
            err.as_mut_ptr(),
            err.len(),
        )
    };
    assert!(p_err.is_null());
    assert_eq!((cp, nl), (0, 0));
    // SAFETY: NUL-terminated by call.
    assert_eq!(
        unsafe { CStr::from_ptr(err.as_ptr()) }.to_str().unwrap(),
        "not SPIR-V (geometry)"
    );
}
