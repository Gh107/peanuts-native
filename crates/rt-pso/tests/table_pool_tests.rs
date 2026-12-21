// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
use rt_pso::table_pool::{PnTabPool, pn_pso_table_pool_alloc, table_pool};

// Fragment shader from engine/host/tests/t_android_spvpatch.c (tab_frag):
// UBO at set 0 binding 1, samplerCube[32] at set 0 binding 2.
const TAB_FRAG: &[u32] = &[
    0x07230203, 0x00010300, 0x0008000b, 0x00000031, 0x00000000, 0x00020011, 0x00000001, 0x0006000b,
    0x00000001, 0x4c534c47, 0x6474732e, 0x3035342e, 0x00000000, 0x0003000e, 0x00000000, 0x00000001,
    0x0008000f, 0x00000004, 0x00000004, 0x6e69616d, 0x00000000, 0x00000009, 0x00000012, 0x0000001d,
    0x00030010, 0x00000004, 0x00000007, 0x00030003, 0x00000002, 0x000001c2, 0x00040005, 0x00000004,
    0x6e69616d, 0x00000000, 0x00030005, 0x00000009, 0x0000006f, 0x00030005, 0x00000010, 0x00000074,
    0x00030005, 0x00000012, 0x0000006b, 0x00030005, 0x0000001d, 0x00000064, 0x00030005, 0x0000002e,
    0x00000055, 0x00040006, 0x0000002e, 0x00000000, 0x0000006d, 0x00030005, 0x00000030, 0x00000075,
    0x00040047, 0x00000009, 0x0000001e, 0x00000000, 0x00040047, 0x00000010, 0x00000021, 0x00000002,
    0x00040047, 0x00000010, 0x00000022, 0x00000000, 0x00030047, 0x00000012, 0x0000000e, 0x00040047,
    0x00000012, 0x0000001e, 0x00000001, 0x00040047, 0x0000001d, 0x0000001e, 0x00000000, 0x00040047,
    0x0000002d, 0x00000006, 0x00000010, 0x00030047, 0x0000002e, 0x00000002, 0x00050048, 0x0000002e,
    0x00000000, 0x00000023, 0x00000000, 0x00040047, 0x00000030, 0x00000021, 0x00000001, 0x00040047,
    0x00000030, 0x00000022, 0x00000000, 0x00020013, 0x00000002, 0x00030021, 0x00000003, 0x00000002,
    0x00030016, 0x00000006, 0x00000020, 0x00040017, 0x00000007, 0x00000006, 0x00000004, 0x00040020,
    0x00000008, 0x00000003, 0x00000007, 0x0004003b, 0x00000008, 0x00000009, 0x00000003, 0x00090019,
    0x0000000a, 0x00000006, 0x00000003, 0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x00000000,
    0x0003001b, 0x0000000b, 0x0000000a, 0x00040015, 0x0000000c, 0x00000020, 0x00000000, 0x0004002b,
    0x0000000c, 0x0000000d, 0x00000020, 0x0004001c, 0x0000000e, 0x0000000b, 0x0000000d, 0x00040020,
    0x0000000f, 0x00000000, 0x0000000e, 0x0004003b, 0x0000000f, 0x00000010, 0x00000000, 0x00040020,
    0x00000011, 0x00000001, 0x0000000c, 0x0004003b, 0x00000011, 0x00000012, 0x00000001, 0x0004002b,
    0x0000000c, 0x00000014, 0x0000001f, 0x00040015, 0x00000016, 0x00000020, 0x00000001, 0x00040020,
    0x00000018, 0x00000000, 0x0000000b, 0x00040017, 0x0000001b, 0x00000006, 0x00000003, 0x00040020,
    0x0000001c, 0x00000001, 0x0000001b, 0x0004003b, 0x0000001c, 0x0000001d, 0x00000001, 0x0004002b,
    0x00000006, 0x0000001f, 0x00000000, 0x0004002b, 0x0000000c, 0x00000022, 0x00000001, 0x0004002b,
    0x0000000c, 0x0000002c, 0x00001000, 0x0004001c, 0x0000002d, 0x00000007, 0x0000002c, 0x0003001e,
    0x0000002e, 0x0000002d, 0x00040020, 0x0000002f, 0x00000002, 0x0000002e, 0x0004003b, 0x0000002f,
    0x00000030, 0x00000002, 0x00050036, 0x00000002, 0x00000004, 0x00000000, 0x00000003, 0x000200f8,
    0x00000005, 0x0004003d, 0x0000000c, 0x00000013, 0x00000012, 0x0007000c, 0x0000000c, 0x00000015,
    0x00000001, 0x00000026, 0x00000013, 0x00000014, 0x0004007c, 0x00000016, 0x00000017, 0x00000015,
    0x00050041, 0x00000018, 0x00000019, 0x00000010, 0x00000017, 0x0004003d, 0x0000000b, 0x0000001a,
    0x00000019, 0x0004003d, 0x0000001b, 0x0000001e, 0x0000001d, 0x00070058, 0x00000007, 0x00000020,
    0x0000001a, 0x0000001e, 0x00000002, 0x0000001f, 0x0004003d, 0x0000000c, 0x00000021, 0x00000012,
    0x00050080, 0x0000000c, 0x00000023, 0x00000021, 0x00000022, 0x0007000c, 0x0000000c, 0x00000024,
    0x00000001, 0x00000026, 0x00000023, 0x00000014, 0x0004007c, 0x00000016, 0x00000025, 0x00000024,
    0x00050041, 0x00000018, 0x00000026, 0x00000010, 0x00000025, 0x0004003d, 0x0000000b, 0x00000027,
    0x00000026, 0x0004003d, 0x0000001b, 0x00000028, 0x0000001d, 0x00070058, 0x00000007, 0x00000029,
    0x00000027, 0x00000028, 0x00000002, 0x0000001f, 0x0009004f, 0x00000007, 0x0000002a, 0x00000029,
    0x00000029, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00050081, 0x00000007, 0x0000002b,
    0x00000020, 0x0000002a, 0x0003003e, 0x00000009, 0x0000002b, 0x000100fd, 0x00010038,
];

fn count_op(w: &[u32], op: u32) -> usize {
    let mut n = 0;
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > w.len() - i {
            break;
        }
        if (w[i] & 0xffff) == op {
            n += 1;
        }
        i += len;
    }
    n
}

fn non_uniform_count(w: &[u32], id: u32) -> usize {
    let mut n = 0;
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > w.len() - i {
            break;
        }
        if (w[i] & 0xffff) == 71 && len == 3 && w[i + 1] == id && w[i + 2] == 5300 {
            n += 1;
        }
        i += len;
    }
    n
}

#[test]
fn table_pool_fixed_sampler() {
    let t = [PnTabPool {
        binding: 2,
        ubo_binding: 1,
        off: 16,
        sampler_binding: 0,
    }];
    let (out, sites) = table_pool(TAB_FRAG, &t, 1, 0, 0xf_ffff)
        .expect("should succeed")
        .expect("should rewrite");
    assert_eq!(sites, 2);
    assert_eq!(count_op(&out, 86), 2); // OpSampledImage
    assert_eq!(count_op(&out, 26), 1); // OpTypeSampler
    assert_eq!(count_op(&out, 29), 1); // OpTypeRuntimeArray

    let mut tv = 0u32;
    let mut pool = 0u32;
    let mut tvt = 0u32;
    let mut samp = 0u32;
    let mut i = 5;
    while i < out.len() {
        let len = (out[i] >> 16) as usize;
        let op = out[i] & 0xffff;
        if op == 71 && out[i + 2] == 33 && out[i + 3] == 2 && tv == 0 {
            tv = out[i + 1];
        }
        if op == 71 && out[i + 2] == 34 && out[i + 3] == 1 {
            pool = out[i + 1];
        }
        if op == 26 {
            samp = out[i + 1];
        }
        if op == 59 && out[i + 2] == tv {
            tvt = out[i + 1];
        }
        i += len;
    }
    let mut pointee = 0u32;
    let mut i = 5;
    while i < out.len() {
        let len = (out[i] >> 16) as usize;
        if (out[i] & 0xffff) == 32 && out[i + 1] == tvt {
            pointee = out[i + 3];
        }
        i += len;
    }
    assert!(tv != 0 && pool != 0 && samp != 0 && pointee == samp);

    // Every pool access chain, loaded image, and sampled image carries NonUniform exactly once.
    let mut need = 0usize;
    let mut i = 5;
    while i < out.len() {
        let len = (out[i] >> 16) as usize;
        let op = out[i] & 0xffff;
        let id = if op == 86 || (op == 65 && out[i + 3] == pool) {
            out[i + 2]
        } else if op == 61 {
            let mut used_in_si = false;
            let mut k = 5;
            while k < out.len() {
                let l = (out[k] >> 16) as usize;
                if (out[k] & 0xffff) == 86 && out[k + 3] == out[i + 2] {
                    used_in_si = true;
                }
                k += l;
            }
            if used_in_si { out[i + 2] } else { 0 }
        } else {
            0
        };
        if id != 0 {
            need += 1;
            assert_eq!(non_uniform_count(&out, id), 1);
        }
        i += len;
    }
    assert_eq!(need, 6);
}

#[test]
fn table_pool_combined_handles_errors_and_ffi() {
    let combined = [PnTabPool {
        binding: 2,
        ubo_binding: 1,
        off: 16,
        sampler_binding: 1,
    }];
    let (out, sites) = table_pool(TAB_FRAG, &combined, 1, 0, 0xf_ffff)
        .expect("should succeed")
        .expect("should rewrite");
    assert_eq!(sites, 2);
    assert_eq!(count_op(&out, 29), 2); // image pool + sampler pool

    let mut sp = 0u32;
    let mut i = 5;
    while i < out.len() {
        let len = (out[i] >> 16) as usize;
        if (out[i] & 0xffff) == 71 && len == 4 && out[i + 2] == 33 && out[i + 3] == 1 {
            let cand = out[i + 1];
            let mut k = 5;
            while k < out.len() {
                let l = (out[k] >> 16) as usize;
                if (out[k] & 0xffff) == 71
                    && l == 4
                    && out[k + 1] == cand
                    && out[k + 2] == 34
                    && out[k + 3] == 1
                {
                    sp = cand;
                }
                k += l;
            }
        }
        i += len;
    }
    assert_ne!(sp, 0);
    let mut reads = 0;
    let mut i = 5;
    while i < out.len() {
        let len = (out[i] >> 16) as usize;
        if (out[i] & 0xffff) == 65 && out[i + 3] == sp {
            reads += 1;
            assert_eq!(non_uniform_count(&out, out[i + 2]), 1);
        }
        i += len;
    }
    assert_eq!(reads, 2);

    // No matching array -> Ok(None)
    let none = [PnTabPool {
        binding: 7,
        ubo_binding: 1,
        off: 0,
        sampler_binding: 0,
    }];
    assert!(table_pool(TAB_FRAG, &none, 1, 0, 0xf_ffff).expect("ok").is_none());
    assert!(table_pool(TAB_FRAG, &[], 1, 0, 0xf_ffff).expect("ok").is_none());

    // Offset past end of block -> Err
    let past = [PnTabPool {
        binding: 2,
        ubo_binding: 1,
        off: 65536,
        sampler_binding: 0,
    }];
    assert!(table_pool(TAB_FRAG, &past, 1, 0, 0xf_ffff).is_err());
    assert!(table_pool(&[], &none, 1, 0, 0xf_ffff).is_err());

    let mut err = [0 as core::ffi::c_char; 128];
    let mut out_nw = 0usize;
    let mut csites = 0;
    unsafe extern "C" {
        fn free(p: *mut core::ffi::c_void);
    }
    // SAFETY: valid buffers and matching allocation length.
    unsafe {
        let p = pn_pso_table_pool_alloc(
            TAB_FRAG.as_ptr(),
            TAB_FRAG.len(),
            combined.as_ptr(),
            1,
            1,
            0,
            0xf_ffff,
            &mut out_nw,
            &mut csites,
            err.as_mut_ptr(),
            err.len(),
        );
        assert!(!p.is_null() && csites == 2 && err[0] == 0);
        free(p.cast());

        let q = pn_pso_table_pool_alloc(
            TAB_FRAG.as_ptr(),
            TAB_FRAG.len(),
            core::ptr::null(),
            -1,
            1,
            0,
            0xf_ffff,
            &mut out_nw,
            &mut csites,
            err.as_mut_ptr(),
            err.len(),
        );
        assert!(q.is_null() && csites == 0);
    }
}
