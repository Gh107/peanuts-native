// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// pool_fb on the two pixel shaders of engine/host/tests/t_android_spvpatch.c (their words below, as glslang made them)
// and on small built modules: the code per pool read, the early-test mode, the phis of split blocks, the refusal texts,
// malformed words, and the C ABI.

use rt_pso::{
    PN_PSO_PFB_EARLY, PN_PSO_PFB_VTX_STORES, PoolFbArgs, PoolFbOut, pn_pso_pool_fb, pool_fb,
};

fn args(set: u32, flags: u32) -> PoolFbArgs {
    PoolFbArgs {
        set,
        tex_binding: 0,
        fb_set: 2,
        fb_binding: 0,
        flags,
        alpha_spec: 1,
    }
}

fn run(w: &[u32], flags: u32) -> Result<Option<PoolFbOut>, String> {
    pool_fb(w, &args(1, flags))
}

fn rewritten(w: &[u32], flags: u32) -> PoolFbOut {
    run(w, flags).expect("not refused").expect("rewritten")
}

fn ins(op: u32, a: &[u32]) -> Vec<u32> {
    let mut v = vec![((a.len() as u32 + 1) << 16) | op];
    v.extend_from_slice(a);
    v
}

/// The start of each instruction, as the C test's `count_op` walks them (it stops at a zero length).
fn starts(w: &[u32]) -> Vec<usize> {
    let mut v = Vec::new();
    let mut i = 5;
    while i < w.len() && w[i] >> 16 != 0 {
        v.push(i);
        i += (w[i] >> 16) as usize;
    }
    v
}

fn count_op(w: &[u32], op: u32) -> usize {
    starts(w).iter().filter(|&&i| w[i] & 0xffff == op).count()
}

/// The instructions tile the module exactly.
fn tiles(w: &[u32]) -> bool {
    starts(w)
        .last()
        .is_some_and(|&i| i + (w[i] >> 16) as usize == w.len())
}

fn has(w: &[u32], x: &[u32]) -> bool {
    w.windows(x.len()).any(|y| y == x)
}

/// A pixel module (SPIR-V `ver`, bound 40) with the pool at set 1 binding 0 (%10, a runtime array of images). Block
/// %15 reads it with `first` (a chain `%16 = OpAccessChain %11 %10 %12` by default) and branches to %22, whose phi
/// takes %12 from %15; the loop header %18 reads the pool at the phi's value. `ep2`: a second entry point of that
/// execution model.
fn module(ver: u32, first: Option<Vec<u32>>, ep2: Option<u32>) -> Vec<u32> {
    let mut w = vec![0x0723_0203, ver, 0, 40, 0];
    w.extend(ins(17, &[1]));
    w.extend(ins(14, &[0, 1]));
    w.extend(ins(15, &[4, 4, 0x6e69_616d, 0]));
    if let Some(m) = ep2 {
        w.extend(ins(15, &[m, 4, 0]));
    }
    w.extend(ins(16, &[4, 7]));
    w.extend(ins(71, &[10, 34, 1]));
    w.extend(ins(71, &[10, 33, 0]));
    w.extend(ins(19, &[2]));
    w.extend(ins(33, &[3, 2]));
    w.extend(ins(21, &[5, 32, 0]));
    w.extend(ins(22, &[6, 32]));
    w.extend(ins(25, &[7, 6, 1, 0, 0, 0, 1, 0]));
    w.extend(ins(29, &[8, 7]));
    w.extend(ins(32, &[9, 0, 8]));
    w.extend(ins(59, &[9, 10, 0]));
    w.extend(ins(32, &[11, 0, 7]));
    w.extend(ins(43, &[5, 12, 3]));
    w.extend(ins(20, &[13]));
    w.extend(ins(41, &[13, 14]));
    w.extend(ins(54, &[2, 4, 0, 3]));
    w.extend(ins(248, &[15]));
    w.extend(first.unwrap_or_else(|| ins(65, &[11, 16, 10, 12])));
    w.extend(ins(61, &[7, 17, 16]));
    w.extend(ins(249, &[22]));
    w.extend(ins(248, &[22]));
    w.extend(ins(245, &[5, 23, 12, 15]));
    w.extend(ins(249, &[18]));
    w.extend(ins(248, &[18]));
    w.extend(ins(65, &[11, 21, 10, 23]));
    w.extend(ins(246, &[20, 19, 0]));
    w.extend(ins(250, &[14, 19, 20]));
    w.extend(ins(248, &[19]));
    w.extend(ins(249, &[18]));
    w.extend(ins(248, &[20]));
    w.extend(ins(253, &[]));
    w.extend(ins(56, &[]));
    w
}

#[test]
fn pool_reads_get_a_bit_and_early_tests() {
    let pn = &SPV_PFB_FRAG;
    let x = rewritten(pn, PN_PSO_PFB_EARLY);
    // glslang loads t again for each read, so the same-index test in a block does not apply
    assert_eq!(x.sites, 3);
    assert_eq!(x.early, 1, "no discard, export or store");
    assert_eq!(count_op(&x.words, 241), 3, "an atomic OR per site");
    assert_eq!(
        count_op(&x.words, 247),
        count_op(pn, 247) + 3,
        "under a selection"
    );
    assert_eq!(
        count_op(&x.words, 16),
        count_op(pn, 16) + 1,
        "EarlyFragmentTests added"
    );
    let w = &x.words;
    let set2 = starts(w)
        .iter()
        .filter(|&&i| w[i] == (4 << 16) | 71 && w[i + 2] == 34 && w[i + 3] == 2)
        .count();
    assert_eq!(set2, 1, "the bitmap decorated DescriptorSet 2");
    assert!(tiles(w));
    assert!(w[3] > pn[3]);

    let late = rewritten(pn, 0);
    assert_eq!(late.early, 0);
    assert_eq!(
        count_op(&late.words, 16),
        count_op(pn, 16),
        "no mode without the flag"
    );
    assert_eq!(late.sites, 3);

    let d = rewritten(&SPV_PFB_DISCARD, PN_PSO_PFB_EARLY);
    assert_eq!(
        (d.sites, d.early),
        (1, 0),
        "a discard of its own keeps late tests"
    );
    assert!(tiles(&d.words));

    assert_eq!(
        pool_fb(pn, &args(5, PN_PSO_PFB_EARLY)),
        Ok(None),
        "no pool read"
    );
}

#[test]
fn the_alpha_tests_discard_gives_kind_two() {
    let mut w = SPV_PFB_DISCARD.to_vec();
    let at = starts(&w)
        .into_iter()
        .find(|&i| w[i] & 0xffff == 71)
        .unwrap();
    let dec = ins(71, &[0x3f, 1, 1]); // SpecId 1 on an otherwise unused id
    w.splice(at..at, dec);
    let d = rewritten(&w, PN_PSO_PFB_EARLY);
    assert_eq!((d.sites, d.early), (1, 2));
}

#[test]
fn vertex_stages_need_the_device_feature() {
    let mut w = SPV_PFB_FRAG.to_vec();
    let ep = starts(&w)
        .into_iter()
        .find(|&i| w[i] & 0xffff == 15)
        .unwrap();
    w[ep + 1] = 0;
    assert_eq!(
        run(&w, PN_PSO_PFB_EARLY).unwrap_err(),
        "a vertex-pipeline stage on a device without vertexPipelineStoresAndAtomics"
    );
    let v = rewritten(&w, PN_PSO_PFB_VTX_STORES | PN_PSO_PFB_EARLY);
    assert_eq!((v.sites, v.early), (3, 0));
}

#[test]
fn split_blocks_loop_headers_and_new_ids() {
    let m = module(0x10300, None, None);
    let x = rewritten(&m, PN_PSO_PFB_EARLY);
    let w = &x.words;
    assert_eq!((x.sites, x.early), (2, 1));
    assert!(tiles(w));
    // new ids from 40: the StorageBuffer uint pointer, the buffer's types and variable (44), the constants, then
    // 50-60 for the tested site in %15 (its merge block 59) and 61-66 for the header's
    assert_eq!(w[3], 67);
    assert!(has(w, &[(4 << 16) | 32, 40, 12, 5]));
    assert!(has(w, &[(3 << 16) | 71, 42, 2]), "Block");
    assert!(has(w, &[(4 << 16) | 71, 44, 34, 2]));
    assert!(has(w, &[(4 << 16) | 71, 44, 33, 0]));
    assert!(has(
        w,
        &[(5 << 16) | 15, 4, 4, 0x6e69_616d, 0, (3 << 16) | 16, 4, 9]
    ));
    assert_eq!(count_op(w, 241), 2);
    assert_eq!(count_op(w, 247), 1, "no test in the loop header");
    assert!(has(
        w,
        &[(3 << 16) | 247, 59, 0, (4 << 16) | 250, 57, 58, 59]
    ));
    assert!(
        has(w, &[(5 << 16) | 245, 5, 23, 12, 59]),
        "the phi names the split block's last piece"
    );
    assert!(has(
        w,
        &[
            (7 << 16) | 241,
            5,
            66,
            65,
            46,
            45,
            64,
            (5 << 16) | 65,
            11,
            21,
            10,
            23
        ]
    ));

    // SPIR-V 1.4: the buffer joins the entry point's interface
    let x = rewritten(&module(0x10400, None, None), PN_PSO_PFB_EARLY);
    assert!(has(
        &x.words,
        &[
            (6 << 16) | 15,
            4,
            4,
            0x6e69_616d,
            0,
            44,
            (3 << 16) | 16,
            4,
            9
        ]
    ));
    // before 1.3: a Uniform BufferBlock
    let x = rewritten(&module(0x10000, None, None), 0);
    assert!(has(&x.words, &[(4 << 16) | 32, 40, 2, 5]));
    assert!(has(&x.words, &[(3 << 16) | 71, 42, 3]));
    assert_eq!(count_op(&x.words, 16), 1);
}

#[test]
fn refuses_with_the_c_texts() {
    assert_eq!(run(&[1, 2, 3], 0).unwrap_err(), "not SPIR-V");
    assert_eq!(
        run(&[0x0723_0203, 0x10300, 0, 9], 0).unwrap_err(),
        "not SPIR-V"
    );
    let two = Some(ins(65, &[11, 16, 10, 12, 12]));
    assert_eq!(
        run(&module(0x10300, two, None), 0).unwrap_err(),
        "a texture pool access chain with 2 indices"
    );
    let boolean = Some(ins(65, &[11, 16, 10, 14]));
    assert_eq!(
        run(&module(0x10300, boolean, None), 0).unwrap_err(),
        "a texture pool index that is not a 32-bit integer"
    );
    let whole = Some(ins(61, &[8, 16, 10]));
    assert_eq!(
        run(&module(0x10300, whole, None), 0).unwrap_err(),
        "the texture pool used by opcode 61, not a one-index access chain"
    );
    assert_eq!(
        run(&module(0x10300, None, Some(0)), 0).unwrap_err(),
        "entry points of two execution models"
    );
    assert!(run(&module(0x10300, None, Some(4)), 0).is_ok());
}

#[test]
fn malformed_words_are_refused_not_panicked_on() {
    let m = SPV_PFB_FRAG.to_vec();
    let mut bad = m.clone();
    bad[5] &= 0xffff;
    assert_eq!(run(&bad, 0).unwrap_err(), "bad instruction at word 5");
    bad[5] |= 0xffff << 16;
    assert_eq!(run(&bad, 0).unwrap_err(), "bad instruction at word 5");
    let last = *starts(&m).iter().rev().find(|&&i| m[i] >> 16 > 1).unwrap();
    assert_eq!(
        run(&m[..last + 1], 0).unwrap_err(),
        format!("bad instruction at word {last}")
    );
    for base in [m, module(0x10300, None, None), module(0x10400, None, None)] {
        for n in 0..base.len() {
            let _ = run(&base[..n], PN_PSO_PFB_EARLY);
        }
        for k in 1..base.len() {
            for v in [
                0,
                1,
                40,
                0xffff_ffff,
                (1 << 16) | 245,
                (1 << 16) | 248,
                (5 << 16) | 65,
            ] {
                if k == 3 && v > 0x1000 {
                    continue;
                }
                let mut w = base.clone();
                w[k] = v;
                let _ = run(&w, PN_PSO_PFB_EARLY);
                let _ = run(&w, PN_PSO_PFB_VTX_STORES);
            }
        }
    }
}

#[test]
fn c_abi_two_calls_and_texts() {
    let m = module(0x10300, None, None);
    let want = rewritten(&m, PN_PSO_PFB_EARLY);
    let (mut n, mut s, mut e) = (0usize, -1i32, -1i32);
    let mut err = [b'x' as core::ffi::c_char; 16];
    let call = |w: &[u32],
                set: u32,
                out: &mut [u32],
                n: &mut usize,
                s: &mut i32,
                e: &mut i32,
                err: &mut [core::ffi::c_char]| {
        // SAFETY: every pointer comes from a live slice or reference of the stated length.
        unsafe {
            pn_pso_pool_fb(
                w.as_ptr(),
                w.len(),
                set,
                0,
                2,
                0,
                PN_PSO_PFB_EARLY,
                1,
                if out.is_empty() {
                    core::ptr::null_mut()
                } else {
                    out.as_mut_ptr()
                },
                out.len(),
                n,
                s,
                e,
                err.as_mut_ptr(),
                err.len(),
            )
        }
    };
    assert_eq!(call(&m, 1, &mut [], &mut n, &mut s, &mut e, &mut err), -2);
    assert_eq!(n, want.words.len());
    assert_eq!(err[0], 0);
    let mut out = vec![0u32; n];
    assert_eq!(call(&m, 1, &mut out, &mut n, &mut s, &mut e, &mut err), 1);
    assert_eq!((out, s, e), (want.words, 2, 1));
    err[0] = b'x' as core::ffi::c_char;
    assert_eq!(
        call(&m, 5, &mut [0; 4], &mut n, &mut s, &mut e, &mut err),
        0
    );
    assert_eq!((err[0], s, e), (0, 0, 0));
    let mut short = [b'x' as core::ffi::c_char; 8];
    assert_eq!(
        call(
            &[1, 2, 3],
            1,
            &mut [0; 4],
            &mut n,
            &mut s,
            &mut e,
            &mut short
        ),
        -3
    );
    let text: Vec<u8> = short.iter().map(|&c| c.to_ne_bytes()[0]).collect();
    assert_eq!(&text, b"not SPI\0");
    // SAFETY: a null `w` is refused before anything is read or written.
    let r = unsafe {
        pn_pso_pool_fb(
            core::ptr::null(),
            0,
            1,
            0,
            2,
            0,
            0,
            1,
            core::ptr::null_mut(),
            0,
            &mut n,
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            0,
        )
    };
    assert_eq!(r, -1);
}

// The modules of engine/host/tests/t_android_spvpatch.c (glslangValidator -V --target-env vulkan1.1):
// SPV_PFB_FRAG reads the pool three times at an index from a storage buffer (two reads in the entry block, one in a
// loop body); SPV_PFB_DISCARD reads it once, then may discard.
const SPV_PFB_FRAG: [u32; 650] = [
    0x07230203, 0x00010300, 0x0008000b, 0x0000006b, 0x00000000, 0x00020011, 0x00000001, 0x00020011,
    0x000014b5, 0x00020011, 0x000014bb, 0x0008000a, 0x5f565053, 0x5f545845, 0x63736564, 0x74706972,
    0x695f726f, 0x7865646e, 0x00676e69, 0x0006000b, 0x00000001, 0x4c534c47, 0x6474732e, 0x3035342e,
    0x00000000, 0x0003000e, 0x00000000, 0x00000001, 0x0007000f, 0x00000004, 0x00000004, 0x6e69616d,
    0x00000000, 0x00000010, 0x0000005e, 0x00030010, 0x00000004, 0x00000007, 0x00030003, 0x00000002,
    0x000001c2, 0x00080004, 0x455f4c47, 0x6e5f5458, 0x6e756e6f, 0x726f6669, 0x75715f6d, 0x66696c61,
    0x00726569, 0x00040005, 0x00000004, 0x6e69616d, 0x00000000, 0x00030005, 0x00000008, 0x00006468,
    0x00030005, 0x0000000a, 0x00000052, 0x00040006, 0x0000000a, 0x00000000, 0x00000068, 0x00030005,
    0x0000000c, 0x00636572, 0x00030005, 0x00000010, 0x00786469, 0x00030005, 0x00000016, 0x00000074,
    0x00030005, 0x0000001e, 0x00000061, 0x00040005, 0x00000023, 0x6c6f6f70, 0x00000000, 0x00040005,
    0x0000002d, 0x706d6173, 0x00000000, 0x00030005, 0x00000044, 0x00000069, 0x00030005, 0x0000005e,
    0x00000063, 0x00040047, 0x00000009, 0x00000006, 0x00000004, 0x00030047, 0x0000000a, 0x00000002,
    0x00040048, 0x0000000a, 0x00000000, 0x00000018, 0x00050048, 0x0000000a, 0x00000000, 0x00000023,
    0x00000000, 0x00030047, 0x0000000c, 0x00000018, 0x00040047, 0x0000000c, 0x00000021, 0x00000000,
    0x00040047, 0x0000000c, 0x00000022, 0x00000000, 0x00030047, 0x00000010, 0x0000000e, 0x00040047,
    0x00000010, 0x0000001e, 0x00000000, 0x00040047, 0x00000023, 0x00000021, 0x00000000, 0x00040047,
    0x00000023, 0x00000022, 0x00000001, 0x00030047, 0x00000025, 0x000014b4, 0x00030047, 0x00000027,
    0x000014b4, 0x00030047, 0x00000028, 0x000014b4, 0x00040047, 0x0000002d, 0x00000021, 0x00000001,
    0x00040047, 0x0000002d, 0x00000022, 0x00000001, 0x00030047, 0x00000038, 0x000014b4, 0x00030047,
    0x00000039, 0x000014b4, 0x00030047, 0x0000003a, 0x000014b4, 0x00030047, 0x00000052, 0x000014b4,
    0x00030047, 0x00000053, 0x000014b4, 0x00030047, 0x00000054, 0x000014b4, 0x00040047, 0x0000005e,
    0x0000001e, 0x00000000, 0x00020013, 0x00000002, 0x00030021, 0x00000003, 0x00000002, 0x00040015,
    0x00000006, 0x00000020, 0x00000000, 0x00040020, 0x00000007, 0x00000007, 0x00000006, 0x0003001d,
    0x00000009, 0x00000006, 0x0003001e, 0x0000000a, 0x00000009, 0x00040020, 0x0000000b, 0x0000000c,
    0x0000000a, 0x0004003b, 0x0000000b, 0x0000000c, 0x0000000c, 0x00040015, 0x0000000d, 0x00000020,
    0x00000001, 0x0004002b, 0x0000000d, 0x0000000e, 0x00000000, 0x00040020, 0x0000000f, 0x00000001,
    0x00000006, 0x0004003b, 0x0000000f, 0x00000010, 0x00000001, 0x00040020, 0x00000012, 0x0000000c,
    0x00000006, 0x00040020, 0x00000015, 0x00000007, 0x0000000d, 0x0004002b, 0x00000006, 0x00000018,
    0x000fffff, 0x00030016, 0x0000001b, 0x00000020, 0x00040017, 0x0000001c, 0x0000001b, 0x00000004,
    0x00040020, 0x0000001d, 0x00000007, 0x0000001c, 0x00090019, 0x0000001f, 0x0000001b, 0x00000001,
    0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x00000000, 0x0004002b, 0x00000006, 0x00000020,
    0x00100000, 0x0004001c, 0x00000021, 0x0000001f, 0x00000020, 0x00040020, 0x00000022, 0x00000000,
    0x00000021, 0x0004003b, 0x00000022, 0x00000023, 0x00000000, 0x00040020, 0x00000026, 0x00000000,
    0x0000001f, 0x0002001a, 0x00000029, 0x0004002b, 0x00000006, 0x0000002a, 0x00001000, 0x0004001c,
    0x0000002b, 0x00000029, 0x0000002a, 0x00040020, 0x0000002c, 0x00000000, 0x0000002b, 0x0004003b,
    0x0000002c, 0x0000002d, 0x00000000, 0x00040020, 0x0000002e, 0x00000000, 0x00000029, 0x0003001b,
    0x00000031, 0x0000001f, 0x00040017, 0x00000033, 0x0000001b, 0x00000002, 0x0004002b, 0x0000001b,
    0x00000034, 0x3f000000, 0x0005002c, 0x00000033, 0x00000035, 0x00000034, 0x00000034, 0x0004002b,
    0x0000000d, 0x0000003b, 0x00000001, 0x0004002b, 0x0000001b, 0x0000003f, 0x3e800000, 0x0005002c,
    0x00000033, 0x00000040, 0x0000003f, 0x0000003f, 0x00020014, 0x0000004d, 0x00040020, 0x0000005d,
    0x00000003, 0x0000001c, 0x0004003b, 0x0000005d, 0x0000005e, 0x00000003, 0x0004002b, 0x00000006,
    0x00000060, 0x00000003, 0x0004002b, 0x0000001b, 0x00000068, 0x40000000, 0x00050036, 0x00000002,
    0x00000004, 0x00000000, 0x00000003, 0x000200f8, 0x00000005, 0x0004003b, 0x00000007, 0x00000008,
    0x00000007, 0x0004003b, 0x00000015, 0x00000016, 0x00000007, 0x0004003b, 0x0000001d, 0x0000001e,
    0x00000007, 0x0004003b, 0x00000015, 0x00000044, 0x00000007, 0x0004003b, 0x0000001d, 0x00000062,
    0x00000007, 0x0004003d, 0x00000006, 0x00000011, 0x00000010, 0x00060041, 0x00000012, 0x00000013,
    0x0000000c, 0x0000000e, 0x00000011, 0x0004003d, 0x00000006, 0x00000014, 0x00000013, 0x0003003e,
    0x00000008, 0x00000014, 0x0004003d, 0x00000006, 0x00000017, 0x00000008, 0x000500c7, 0x00000006,
    0x00000019, 0x00000017, 0x00000018, 0x0004007c, 0x0000000d, 0x0000001a, 0x00000019, 0x0003003e,
    0x00000016, 0x0000001a, 0x0004003d, 0x0000000d, 0x00000024, 0x00000016, 0x00040053, 0x0000000d,
    0x00000025, 0x00000024, 0x00050041, 0x00000026, 0x00000027, 0x00000023, 0x00000025, 0x0004003d,
    0x0000001f, 0x00000028, 0x00000027, 0x00050041, 0x0000002e, 0x0000002f, 0x0000002d, 0x0000000e,
    0x0004003d, 0x00000029, 0x00000030, 0x0000002f, 0x00050056, 0x00000031, 0x00000032, 0x00000028,
    0x00000030, 0x00050057, 0x0000001c, 0x00000036, 0x00000032, 0x00000035, 0x0003003e, 0x0000001e,
    0x00000036, 0x0004003d, 0x0000000d, 0x00000037, 0x00000016, 0x00040053, 0x0000000d, 0x00000038,
    0x00000037, 0x00050041, 0x00000026, 0x00000039, 0x00000023, 0x00000038, 0x0004003d, 0x0000001f,
    0x0000003a, 0x00000039, 0x00050041, 0x0000002e, 0x0000003c, 0x0000002d, 0x0000003b, 0x0004003d,
    0x00000029, 0x0000003d, 0x0000003c, 0x00050056, 0x00000031, 0x0000003e, 0x0000003a, 0x0000003d,
    0x00050057, 0x0000001c, 0x00000041, 0x0000003e, 0x00000040, 0x0004003d, 0x0000001c, 0x00000042,
    0x0000001e, 0x00050081, 0x0000001c, 0x00000043, 0x00000042, 0x00000041, 0x0003003e, 0x0000001e,
    0x00000043, 0x0003003e, 0x00000044, 0x0000000e, 0x000200f9, 0x00000045, 0x000200f8, 0x00000045,
    0x000400f6, 0x00000047, 0x00000048, 0x00000000, 0x000200f9, 0x00000049, 0x000200f8, 0x00000049,
    0x0004003d, 0x0000000d, 0x0000004a, 0x00000044, 0x0004003d, 0x00000006, 0x0000004b, 0x00000010,
    0x0004007c, 0x0000000d, 0x0000004c, 0x0000004b, 0x000500b1, 0x0000004d, 0x0000004e, 0x0000004a,
    0x0000004c, 0x000400fa, 0x0000004e, 0x00000046, 0x00000047, 0x000200f8, 0x00000046, 0x0004003d,
    0x0000000d, 0x0000004f, 0x00000016, 0x0004003d, 0x0000000d, 0x00000050, 0x00000044, 0x00050080,
    0x0000000d, 0x00000051, 0x0000004f, 0x00000050, 0x00040053, 0x0000000d, 0x00000052, 0x00000051,
    0x00050041, 0x00000026, 0x00000053, 0x00000023, 0x00000052, 0x0004003d, 0x0000001f, 0x00000054,
    0x00000053, 0x00050041, 0x0000002e, 0x00000055, 0x0000002d, 0x0000000e, 0x0004003d, 0x00000029,
    0x00000056, 0x00000055, 0x00050056, 0x00000031, 0x00000057, 0x00000054, 0x00000056, 0x00050057,
    0x0000001c, 0x00000058, 0x00000057, 0x00000035, 0x0004003d, 0x0000001c, 0x00000059, 0x0000001e,
    0x00050081, 0x0000001c, 0x0000005a, 0x00000059, 0x00000058, 0x0003003e, 0x0000001e, 0x0000005a,
    0x000200f9, 0x00000048, 0x000200f8, 0x00000048, 0x0004003d, 0x0000000d, 0x0000005b, 0x00000044,
    0x00050080, 0x0000000d, 0x0000005c, 0x0000005b, 0x0000003b, 0x0003003e, 0x00000044, 0x0000005c,
    0x000200f9, 0x00000045, 0x000200f8, 0x00000047, 0x0004003d, 0x00000006, 0x0000005f, 0x00000010,
    0x000500ac, 0x0000004d, 0x00000061, 0x0000005f, 0x00000060, 0x000300f7, 0x00000064, 0x00000000,
    0x000400fa, 0x00000061, 0x00000063, 0x00000066, 0x000200f8, 0x00000063, 0x0004003d, 0x0000001c,
    0x00000065, 0x0000001e, 0x0003003e, 0x00000062, 0x00000065, 0x000200f9, 0x00000064, 0x000200f8,
    0x00000066, 0x0004003d, 0x0000001c, 0x00000067, 0x0000001e, 0x0005008e, 0x0000001c, 0x00000069,
    0x00000067, 0x00000068, 0x0003003e, 0x00000062, 0x00000069, 0x000200f9, 0x00000064, 0x000200f8,
    0x00000064, 0x0004003d, 0x0000001c, 0x0000006a, 0x00000062, 0x0003003e, 0x0000005e, 0x0000006a,
    0x000100fd, 0x00010038,
];

const SPV_PFB_DISCARD: [u32; 408] = [
    0x07230203, 0x00010300, 0x0008000b, 0x00000040, 0x00000000, 0x00020011, 0x00000001, 0x00020011,
    0x000014b5, 0x00020011, 0x000014bb, 0x0008000a, 0x5f565053, 0x5f545845, 0x63736564, 0x74706972,
    0x695f726f, 0x7865646e, 0x00676e69, 0x0006000b, 0x00000001, 0x4c534c47, 0x6474732e, 0x3035342e,
    0x00000000, 0x0003000e, 0x00000000, 0x00000001, 0x0007000f, 0x00000004, 0x00000004, 0x6e69616d,
    0x00000000, 0x00000010, 0x0000003e, 0x00030010, 0x00000004, 0x00000007, 0x00030003, 0x00000002,
    0x000001c2, 0x00080004, 0x455f4c47, 0x6e5f5458, 0x6e756e6f, 0x726f6669, 0x75715f6d, 0x66696c61,
    0x00726569, 0x00040005, 0x00000004, 0x6e69616d, 0x00000000, 0x00030005, 0x00000008, 0x00000074,
    0x00030005, 0x0000000b, 0x00000052, 0x00040006, 0x0000000b, 0x00000000, 0x00000068, 0x00030005,
    0x0000000d, 0x00636572, 0x00030005, 0x00000010, 0x00786469, 0x00030005, 0x0000001b, 0x00000061,
    0x00040005, 0x00000020, 0x6c6f6f70, 0x00000000, 0x00040005, 0x0000002a, 0x706d6173, 0x00000000,
    0x00030005, 0x0000003e, 0x00000063, 0x00040047, 0x0000000a, 0x00000006, 0x00000004, 0x00030047,
    0x0000000b, 0x00000002, 0x00040048, 0x0000000b, 0x00000000, 0x00000018, 0x00050048, 0x0000000b,
    0x00000000, 0x00000023, 0x00000000, 0x00030047, 0x0000000d, 0x00000018, 0x00040047, 0x0000000d,
    0x00000021, 0x00000000, 0x00040047, 0x0000000d, 0x00000022, 0x00000000, 0x00030047, 0x00000010,
    0x0000000e, 0x00040047, 0x00000010, 0x0000001e, 0x00000000, 0x00040047, 0x00000020, 0x00000021,
    0x00000000, 0x00040047, 0x00000020, 0x00000022, 0x00000001, 0x00030047, 0x00000022, 0x000014b4,
    0x00030047, 0x00000024, 0x000014b4, 0x00030047, 0x00000025, 0x000014b4, 0x00040047, 0x0000002a,
    0x00000021, 0x00000001, 0x00040047, 0x0000002a, 0x00000022, 0x00000001, 0x00040047, 0x0000003e,
    0x0000001e, 0x00000000, 0x00020013, 0x00000002, 0x00030021, 0x00000003, 0x00000002, 0x00040015,
    0x00000006, 0x00000020, 0x00000001, 0x00040020, 0x00000007, 0x00000007, 0x00000006, 0x00040015,
    0x00000009, 0x00000020, 0x00000000, 0x0003001d, 0x0000000a, 0x00000009, 0x0003001e, 0x0000000b,
    0x0000000a, 0x00040020, 0x0000000c, 0x0000000c, 0x0000000b, 0x0004003b, 0x0000000c, 0x0000000d,
    0x0000000c, 0x0004002b, 0x00000006, 0x0000000e, 0x00000000, 0x00040020, 0x0000000f, 0x00000001,
    0x00000009, 0x0004003b, 0x0000000f, 0x00000010, 0x00000001, 0x00040020, 0x00000012, 0x0000000c,
    0x00000009, 0x0004002b, 0x00000009, 0x00000015, 0x000fffff, 0x00030016, 0x00000018, 0x00000020,
    0x00040017, 0x00000019, 0x00000018, 0x00000004, 0x00040020, 0x0000001a, 0x00000007, 0x00000019,
    0x00090019, 0x0000001c, 0x00000018, 0x00000001, 0x00000000, 0x00000000, 0x00000000, 0x00000001,
    0x00000000, 0x0004002b, 0x00000009, 0x0000001d, 0x00100000, 0x0004001c, 0x0000001e, 0x0000001c,
    0x0000001d, 0x00040020, 0x0000001f, 0x00000000, 0x0000001e, 0x0004003b, 0x0000001f, 0x00000020,
    0x00000000, 0x00040020, 0x00000023, 0x00000000, 0x0000001c, 0x0002001a, 0x00000026, 0x0004002b,
    0x00000009, 0x00000027, 0x00001000, 0x0004001c, 0x00000028, 0x00000026, 0x00000027, 0x00040020,
    0x00000029, 0x00000000, 0x00000028, 0x0004003b, 0x00000029, 0x0000002a, 0x00000000, 0x00040020,
    0x0000002b, 0x00000000, 0x00000026, 0x0003001b, 0x0000002e, 0x0000001c, 0x00040017, 0x00000030,
    0x00000018, 0x00000002, 0x0004002b, 0x00000018, 0x00000031, 0x3f000000, 0x0005002c, 0x00000030,
    0x00000032, 0x00000031, 0x00000031, 0x0004002b, 0x00000009, 0x00000034, 0x00000003, 0x00040020,
    0x00000035, 0x00000007, 0x00000018, 0x00020014, 0x00000038, 0x00040020, 0x0000003d, 0x00000003,
    0x00000019, 0x0004003b, 0x0000003d, 0x0000003e, 0x00000003, 0x00050036, 0x00000002, 0x00000004,
    0x00000000, 0x00000003, 0x000200f8, 0x00000005, 0x0004003b, 0x00000007, 0x00000008, 0x00000007,
    0x0004003b, 0x0000001a, 0x0000001b, 0x00000007, 0x0004003d, 0x00000009, 0x00000011, 0x00000010,
    0x00060041, 0x00000012, 0x00000013, 0x0000000d, 0x0000000e, 0x00000011, 0x0004003d, 0x00000009,
    0x00000014, 0x00000013, 0x000500c7, 0x00000009, 0x00000016, 0x00000014, 0x00000015, 0x0004007c,
    0x00000006, 0x00000017, 0x00000016, 0x0003003e, 0x00000008, 0x00000017, 0x0004003d, 0x00000006,
    0x00000021, 0x00000008, 0x00040053, 0x00000006, 0x00000022, 0x00000021, 0x00050041, 0x00000023,
    0x00000024, 0x00000020, 0x00000022, 0x0004003d, 0x0000001c, 0x00000025, 0x00000024, 0x00050041,
    0x0000002b, 0x0000002c, 0x0000002a, 0x0000000e, 0x0004003d, 0x00000026, 0x0000002d, 0x0000002c,
    0x00050056, 0x0000002e, 0x0000002f, 0x00000025, 0x0000002d, 0x00050057, 0x00000019, 0x00000033,
    0x0000002f, 0x00000032, 0x0003003e, 0x0000001b, 0x00000033, 0x00050041, 0x00000035, 0x00000036,
    0x0000001b, 0x00000034, 0x0004003d, 0x00000018, 0x00000037, 0x00000036, 0x000500b8, 0x00000038,
    0x00000039, 0x00000037, 0x00000031, 0x000300f7, 0x0000003b, 0x00000000, 0x000400fa, 0x00000039,
    0x0000003a, 0x0000003b, 0x000200f8, 0x0000003a, 0x000100fc, 0x000200f8, 0x0000003b, 0x0004003d,
    0x00000019, 0x0000003f, 0x0000001b, 0x0003003e, 0x0000003e, 0x0000003f, 0x000100fd, 0x00010038,
];

#[test]
fn pool_fixture_flags_and_truncated_input() {
    for flags in 0..=3 {
        let frag = rewritten(&SPV_PFB_FRAG, flags);
        assert_eq!(
            (frag.sites, frag.early),
            (3, i32::from(flags & PN_PSO_PFB_EARLY != 0))
        );
        let discard = rewritten(&SPV_PFB_DISCARD, flags);
        assert_eq!((discard.sites, discard.early), (1, 0));
    }
    assert!(!matches!(run(&SPV_PFB_FRAG[..325], 2), Ok(Some(_))));
}

#[test]
fn pool_id_in_a_literal_is_not_an_access() {
    // %10 is the pool. A line number or switch case may have the same bits.
    let mut w = module(0x10300, None, None);
    let at = starts(&w).into_iter().find(|&i| w[i] as u16 == 54).unwrap();
    w.splice(
        at..at,
        [
            ins(21, &[31, 64, 0]),
            ins(43, &[31, 34, 1, 0]),
            ins(52, &[31, 32, 128, 34, 34]),
        ]
        .concat(),
    );
    let at = starts(&w)
        .into_iter()
        .find(|&i| w[i] as u16 == 249)
        .unwrap();
    w.splice(
        at..at,
        [ins(8, &[5, 10, 10]), ins(251, &[32, 22, 1, 10, 22])].concat(),
    );
    assert_eq!(rewritten(&w, 0).sites, 2);
    let at = starts(&w).into_iter().find(|&i| w[i] as u16 == 61).unwrap();
    w.splice(at..at, ins(61, &[7, 33, 16, 0x12, 8, 10]));
    assert!(run(&w, 0).err().unwrap().contains("opcode 61"));
}
