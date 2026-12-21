// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Tests for subgroup_single modeled on engine/host/tests/t_android_spvpatch.c.

use core::ffi::{CStr, c_char, c_int, c_void};

use rt_pso::subgroup_single::{pn_pso_subgroup_single_alloc, subgroup_single};

unsafe extern "C" {
    fn free(p: *mut c_void);
}

// From t_android_spvpatch.c: GS using SubgroupEqMask (%3) and OpGroupNonUniformShuffle.
const GS_SG_STRIP: [u32; 156] = [
    0x0723_0203, 0x0001_0600, 0x0007_0000, 0x0000_001a, 0x0000_0000, 0x0002_0011, 0x0000_0002,
    0x0002_0011, 0x0000_003d, 0x0002_0011, 0x0000_0040, 0x0003_000e, 0x0000_0000, 0x0000_0001,
    0x0008_000f, 0x0000_0003, 0x0000_0001, 0x6e69_616d, 0x0000_0000, 0x0000_0002, 0x0000_0003,
    0x0000_0004, 0x0003_0010, 0x0000_0001, 0x0000_0016, 0x0004_0010, 0x0000_0001, 0x0000_0000,
    0x0000_0001, 0x0003_0010, 0x0000_0001, 0x0000_001d, 0x0004_0010, 0x0000_0001, 0x0000_001a,
    0x0000_0003, 0x0004_0005, 0x0000_0003, 0x616d_7165, 0x0000_6b73, 0x0003_0047, 0x0000_0005,
    0x0000_0002, 0x0005_0048, 0x0000_0005, 0x0000_0000, 0x0000_000b, 0x0000_0000, 0x0004_0047,
    0x0000_0003, 0x0000_000b, 0x0000_1140, 0x0004_0047, 0x0000_0004, 0x0000_001e, 0x0000_0000,
    0x0002_0013, 0x0000_0006, 0x0003_0021, 0x0000_0007, 0x0000_0006, 0x0003_0016, 0x0000_0008,
    0x0000_0020, 0x0004_0017, 0x0000_0009, 0x0000_0008, 0x0000_0004, 0x0004_0015, 0x0000_000a,
    0x0000_0020, 0x0000_0000, 0x0004_0017, 0x0000_000b, 0x0000_000a, 0x0000_0004, 0x0004_0015,
    0x0000_000c, 0x0000_0020, 0x0000_0001, 0x0004_002b, 0x0000_000c, 0x0000_000d, 0x0000_0000,
    0x0004_002b, 0x0000_000a, 0x0000_000e, 0x0000_0003, 0x0004_002b, 0x0000_000a, 0x0000_000f,
    0x0000_0000, 0x0003_001e, 0x0000_0005, 0x0000_0009, 0x0004_001c, 0x0000_0010, 0x0000_0005,
    0x0000_000e, 0x0004_0020, 0x0000_0011, 0x0000_0001, 0x0000_0010, 0x0004_003b, 0x0000_0011,
    0x0000_0002, 0x0000_0001, 0x0004_0020, 0x0000_0012, 0x0000_0001, 0x0000_000b, 0x0004_003b,
    0x0000_0012, 0x0000_0003, 0x0000_0001, 0x0004_0020, 0x0000_0013, 0x0000_0003, 0x0000_000b,
    0x0004_003b, 0x0000_0013, 0x0000_0004, 0x0000_0003, 0x0002_0014, 0x0000_0014, 0x0003_0029,
    0x0000_0014, 0x0000_0015, 0x0005_0036, 0x0000_0006, 0x0000_0001, 0x0000_0000, 0x0000_0007,
    0x0002_00f8, 0x0000_0016, 0x0004_003d, 0x0000_000b, 0x0000_0017, 0x0000_0003, 0x0005_0153,
    0x0000_000b, 0x0000_0018, 0x0000_000e, 0x0000_0015, 0x0005_00c7, 0x0000_000b, 0x0000_0019,
    0x0000_0017, 0x0000_0018, 0x0003_003e, 0x0000_0004, 0x0000_0019, 0x0001_00da, 0x0001_00db,
    0x0001_00fd, 0x0001_0038,
];

// From t_android_spvpatch.c: CS using SubgroupId (%2) so GroupNonUniform* caps stay.
const CS_SG_KEEP: [u32; 88] = [
    0x0723_0203, 0x0001_0600, 0x0007_0000, 0x0000_0010, 0x0000_0000, 0x0002_0011, 0x0000_0001,
    0x0002_0011, 0x0000_003d, 0x0002_0011, 0x0000_0040, 0x0003_000e, 0x0000_0000, 0x0000_0001,
    0x0006_000f, 0x0000_0005, 0x0000_0001, 0x6e69_616d, 0x0000_0000, 0x0000_0002, 0x0006_0010,
    0x0000_0001, 0x0000_0011, 0x0000_0001, 0x0000_0001, 0x0000_0001, 0x0004_0047, 0x0000_0002,
    0x0000_000b, 0x0000_0028, 0x0002_0013, 0x0000_0003, 0x0003_0021, 0x0000_0004, 0x0000_0003,
    0x0004_0015, 0x0000_0005, 0x0000_0020, 0x0000_0000, 0x0004_0017, 0x0000_0006, 0x0000_0005,
    0x0000_0004, 0x0002_0014, 0x0000_0007, 0x0004_002b, 0x0000_0005, 0x0000_0008, 0x0000_0003,
    0x0003_0029, 0x0000_0007, 0x0000_0009, 0x0004_0020, 0x0000_000a, 0x0000_0001, 0x0000_0005,
    0x0004_003b, 0x0000_000a, 0x0000_0002, 0x0000_0001, 0x0005_0036, 0x0000_0003, 0x0000_0001,
    0x0000_0000, 0x0000_0004, 0x0002_00f8, 0x0000_000b, 0x0004_003d, 0x0000_0005, 0x0000_000c,
    0x0000_0002, 0x0005_0153, 0x0000_0006, 0x0000_000d, 0x0000_0008, 0x0000_0009, 0x0005_0051,
    0x0000_0005, 0x0000_000e, 0x0000_000d, 0x0000_0000, 0x0005_0080, 0x0000_0005, 0x0000_000f,
    0x0000_000c, 0x0000_000e, 0x0001_00fd, 0x0001_0038,
];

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

fn insert_before_return(src: &[u32], extra: &[u32]) -> Vec<u32> {
    let mut i = 5;
    while i < src.len() {
        let len = (src[i] >> 16) as usize;
        if (src[i] & 0xffff) == 253 {
            let mut out = src[..i].to_vec();
            out.extend_from_slice(extra);
            out.extend_from_slice(&src[i..]);
            return out;
        }
        i += len;
    }
    panic!("no OpReturn found");
}

#[test]
fn strips_caps_and_dead_builtin_var() {
    let (out, chg) = subgroup_single(&GS_SG_STRIP).expect("rewritten");
    assert!(chg);
    let mut caps = 0;
    let mut eq_vars = 0;
    let mut i = 5;
    while i < out.len() {
        let op = out[i] & 0xffff;
        let len = (out[i] >> 16) as usize;
        if op == 17 && len >= 2 && (61..=68).contains(&out[i + 1]) {
            caps += 1;
        }
        if op == 59 && len >= 4 && out[i + 2] == 3 {
            eq_vars += 1;
        }
        i += len;
    }
    assert_eq!(caps, 0);
    assert_eq!(eq_vars, 0);
    assert!(out[3] > GS_SG_STRIP[3]);
}

#[test]
fn keeps_caps_when_subgroup_id_present() {
    let (out, chg) = subgroup_single(&CS_SG_KEEP).expect("rewritten");
    assert!(chg);
    let mut caps = 0;
    let mut i = 5;
    while i < out.len() {
        let op = out[i] & 0xffff;
        let len = (out[i] >> 16) as usize;
        if op == 17 && len >= 2 && (61..=68).contains(&out[i + 1]) {
            caps += 1;
        }
        i += len;
    }
    assert_eq!(caps, 2);
}

#[test]
fn rejects_chain_result_past_bound_and_bad_inputs() {
    let chain = ins(65, &[18, 0x0010_0000, 3, 15]);
    let m = insert_before_return(&GS_SG_STRIP, &chain);
    assert!(subgroup_single(&m).is_err());

    assert_eq!(subgroup_single(&[0; 3]).unwrap_err(), "not SPIR-V");

    let mut bad_len = GS_SG_STRIP.to_vec();
    bad_len[5] = 17; // len == 0
    assert!(
        subgroup_single(&bad_len)
            .unwrap_err()
            .starts_with("bad instruction at word ")
    );

    // Module with no subgroup ops or built-ins: no-op.
    let mut plain = vec![0x0723_0203, 0x0001_0300, 0, 10, 0];
    plain.extend(ins(19, &[1]));
    plain.extend(ins(33, &[2, 1]));
    plain.extend(ins(54, &[1, 3, 0, 2]));
    plain.extend(ins(248, &[4]));
    plain.extend(ins(253, &[]));
    plain.extend(ins(56, &[]));
    let (out, chg) = subgroup_single(&plain).expect("no-op");
    assert!(out.is_empty());
    assert!(!chg);
}

#[test]
fn rewrites_ballot_and_c_abi() {
    let mut m = vec![0x0723_0203, 0x0001_0300, 0, 16, 0];
    m.extend(ins(19, &[1])); // void
    m.extend(ins(33, &[2, 1])); // fn()
    m.extend(ins(20, &[3])); // bool
    m.extend(ins(21, &[4, 32, 0])); // u32
    m.extend(ins(23, &[5, 4, 4])); // uvec4
    m.extend(ins(43, &[4, 6, 3])); // const u32 3
    m.extend(ins(41, &[3, 7])); // true
    m.extend(ins(54, &[1, 8, 0, 2]));
    m.extend(ins(248, &[9]));
    m.extend(ins(333, &[3, 10, 6])); // elect
    m.extend(ins(339, &[5, 11, 6, 7])); // ballot
    m.extend(ins(334, &[3, 12, 6, 10])); // all
    m.extend(ins(253, &[]));
    m.extend(ins(56, &[]));

    let (out, chg) = subgroup_single(&m).expect("rewritten");
    assert!(chg);
    assert_eq!(count_op(&out, 169), 1, "one OpSelect for ballot");
    assert_eq!(count_op(&out, 80), 1, "one OpCompositeConstruct for ballot");
    assert_eq!(count_op(&out, 83), 2, "elect and all become OpCopyObject");

    // C ABI checks.
    let (mut onw, mut c_chg) = (0usize, 0 as c_int);
    let mut err = [0 as c_char; 128];
    // SAFETY: valid input buffer and writable output slots.
    let p = unsafe {
        pn_pso_subgroup_single_alloc(
            m.as_ptr(),
            m.len(),
            &mut onw,
            &mut c_chg,
            err.as_mut_ptr(),
            err.len(),
        )
    };
    assert!(!p.is_null());
    assert_eq!(c_chg, 1);
    assert_eq!(onw, out.len());
    // SAFETY: `p` has `onw` words from `malloc`.
    unsafe {
        assert_eq!(core::slice::from_raw_parts(p, onw), out.as_slice());
        free(p.cast::<c_void>());
    }

    // SAFETY: null input yields null and "not SPIR-V".
    let p_null = unsafe {
        pn_pso_subgroup_single_alloc(
            core::ptr::null(),
            0,
            &mut onw,
            &mut c_chg,
            err.as_mut_ptr(),
            err.len(),
        )
    };
    assert!(p_null.is_null());
    assert_eq!(c_chg, 0);
    // SAFETY: NUL-terminated by call.
    let msg = unsafe { CStr::from_ptr(err.as_ptr()) }.to_str().unwrap();
    assert_eq!(msg, "not SPIR-V");
}
