// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
use rt_pso::gmem_bypass::{gmem_bypass, pn_pso_gmem_bypass_alloc};

// Compute shader from engine/host/tests/t_android_spvpatch.c (CS_GMEM_BYPASS):
// binding 0 = c0 (untouched), binding 1 = non-c0 CBUF (bypassed), binding 2 = SBUF_UBO, binding 3 = GMEM_MAP.
const CS_GMEM_BYPASS: &[u32] = &[
    0x07230203, 0x00010600, 0x00070000, 0x00000032, 0x00000000, 0x00020011, 0x00000001, 0x0003000e,
    0x00000000, 0x00000001, 0x0009000f, 0x00000005, 0x00000001, 0x6e69616d, 0x00000000, 0x00000002,
    0x00000003, 0x00000004, 0x00000005, 0x00060010, 0x00000001, 0x00000011, 0x00000001, 0x00000001,
    0x00000001, 0x00040047, 0x00000006, 0x00000006, 0x00000010, 0x00050048, 0x00000007, 0x00000000,
    0x00000023, 0x00000000, 0x00030047, 0x00000007, 0x00000002, 0x00040047, 0x00000008, 0x00000006,
    0x00000004, 0x00050048, 0x00000009, 0x00000000, 0x00000023, 0x00000000, 0x00030047, 0x00000009,
    0x00000002, 0x00040047, 0x00000002, 0x00000022, 0x00000000, 0x00040047, 0x00000002, 0x00000021,
    0x00000000, 0x00040047, 0x00000003, 0x00000022, 0x00000000, 0x00040047, 0x00000003, 0x00000021,
    0x00000001, 0x00040047, 0x00000004, 0x00000022, 0x00000000, 0x00040047, 0x00000004, 0x00000021,
    0x00000002, 0x00040047, 0x00000005, 0x00000022, 0x00000000, 0x00040047, 0x00000005, 0x00000021,
    0x00000003, 0x00020013, 0x0000000a, 0x00030021, 0x0000000b, 0x0000000a, 0x00020014, 0x0000000c,
    0x00040015, 0x0000000d, 0x00000020, 0x00000000, 0x00040015, 0x0000000e, 0x00000020, 0x00000001,
    0x00030016, 0x0000000f, 0x00000020, 0x00040017, 0x00000010, 0x0000000f, 0x00000004, 0x0004002b,
    0x0000000d, 0x00000011, 0x00000004, 0x0004002b, 0x0000000e, 0x00000012, 0x00000000, 0x0004002b,
    0x0000000d, 0x00000013, 0x00000000, 0x0004001c, 0x00000006, 0x00000010, 0x00000011, 0x0003001e,
    0x00000007, 0x00000006, 0x00040020, 0x00000014, 0x00000002, 0x00000007, 0x00040020, 0x00000015,
    0x00000002, 0x0000000f, 0x0003001d, 0x00000008, 0x0000000d, 0x0003001e, 0x00000009, 0x00000008,
    0x00040020, 0x00000016, 0x0000000c, 0x00000009, 0x00040020, 0x00000017, 0x0000000c, 0x0000000d,
    0x00030021, 0x00000018, 0x0000000d, 0x0004003b, 0x00000014, 0x00000002, 0x00000002, 0x0004003b,
    0x00000014, 0x00000003, 0x00000002, 0x0004003b, 0x00000016, 0x00000004, 0x0000000c, 0x0004003b,
    0x00000016, 0x00000005, 0x0000000c, 0x00050036, 0x0000000d, 0x00000019, 0x00000000, 0x00000018,
    0x000200f8, 0x0000001a, 0x00060041, 0x00000017, 0x0000001b, 0x00000005, 0x00000012, 0x00000013,
    0x0004003d, 0x0000000d, 0x0000001c, 0x0000001b, 0x000200fe, 0x0000001c, 0x00010038, 0x00050036,
    0x0000000d, 0x0000001d, 0x00000000, 0x00000018, 0x000200f8, 0x0000001e, 0x00070041, 0x00000015,
    0x0000001f, 0x00000002, 0x00000012, 0x00000012, 0x00000013, 0x0004003d, 0x0000000f, 0x00000020,
    0x0000001f, 0x0004007c, 0x0000000d, 0x00000021, 0x00000020, 0x000500aa, 0x0000000c, 0x00000022,
    0x00000021, 0x00000013, 0x000300f7, 0x00000023, 0x00000000, 0x000400fa, 0x00000022, 0x00000024,
    0x00000023, 0x000200f8, 0x00000024, 0x00060041, 0x00000017, 0x00000025, 0x00000004, 0x00000012,
    0x00000013, 0x0004003d, 0x0000000d, 0x00000026, 0x00000025, 0x000200fe, 0x00000026, 0x000200f8,
    0x00000023, 0x00070041, 0x00000015, 0x00000027, 0x00000003, 0x00000012, 0x00000012, 0x00000013,
    0x0004003d, 0x0000000f, 0x00000028, 0x00000027, 0x0004007c, 0x0000000d, 0x00000029, 0x00000028,
    0x000500aa, 0x0000000c, 0x0000002a, 0x00000029, 0x00000013, 0x000300f7, 0x0000002b, 0x00000000,
    0x000400fa, 0x0000002a, 0x0000002c, 0x0000002b, 0x000200f8, 0x0000002c, 0x00060041, 0x00000017,
    0x0000002d, 0x00000004, 0x00000012, 0x00000013, 0x0004003d, 0x0000000d, 0x0000002e, 0x0000002d,
    0x000200fe, 0x0000002e, 0x000200f8, 0x0000002b, 0x00040039, 0x0000000d, 0x0000002f, 0x00000019,
    0x000200fe, 0x0000002f, 0x00010038, 0x00050036, 0x0000000a, 0x00000001, 0x00000000, 0x0000000b,
    0x000200f8, 0x00000030, 0x00040039, 0x0000000d, 0x00000031, 0x0000001d, 0x000100fd, 0x00010038,
];

#[test]
fn gmem_bypass_rewrites_non_c0_and_is_idempotent() {
    let (out, sites) = gmem_bypass(CS_GMEM_BYPASS, 0, 1 << 1, 1 << 2, 3)
        .expect("should succeed")
        .expect("should rewrite");
    assert_eq!(sites, 1);
    assert_eq!(out[3], CS_GMEM_BYPASS[3] + 1); // synthesized OpConstantFalse

    // Running again on the rewritten module must be a no-op.
    assert!(
        gmem_bypass(&out, 0, 1 << 1, 1 << 2, 3)
            .expect("should succeed")
            .is_none()
    );
}

#[test]
fn gmem_bypass_noop_malformed_and_ffi() {
    assert!(gmem_bypass(&[], 0, 1, 2, 3).expect("ok").is_none());
    assert!(gmem_bypass(CS_GMEM_BYPASS, 0, 0, 1 << 2, 3).expect("ok").is_none());
    assert!(gmem_bypass(CS_GMEM_BYPASS, 0, 1 << 1, 0, 3).expect("ok").is_none());

    let mut bad = CS_GMEM_BYPASS[..10].to_vec();
    bad[5] = 0x00ff_0011;
    assert!(gmem_bypass(&bad, 0, 1 << 1, 1 << 2, 3).is_err());

    let mut err = [0 as core::ffi::c_char; 128];
    let mut out_nw = 0usize;
    let mut sites = 0;
    unsafe extern "C" {
        fn free(p: *mut core::ffi::c_void);
    }
    // SAFETY: valid buffers and matching allocation length.
    unsafe {
        let p = pn_pso_gmem_bypass_alloc(
            CS_GMEM_BYPASS.as_ptr(),
            CS_GMEM_BYPASS.len(),
            0,
            1 << 1,
            1 << 2,
            3,
            &mut out_nw,
            &mut sites,
            err.as_mut_ptr(),
            err.len(),
        );
        assert!(!p.is_null() && sites == 1 && err[0] == 0);
        free(p.cast());

        let q = pn_pso_gmem_bypass_alloc(
            core::ptr::null(),
            0,
            0,
            1 << 1,
            1 << 2,
            3,
            &mut out_nw,
            &mut sites,
            err.as_mut_ptr(),
            err.len(),
        );
        assert!(q.is_null() && sites == 0 && err[0] == 0);
    }
}
