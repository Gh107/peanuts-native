// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Tests for the memory-maps budget policy and fixed-size `/proc/self/maps` histogram.

use core::ffi::{CStr, c_char};
use std::alloc::{Layout, alloc_zeroed};

use rt_memory::*;

const KIB: usize = 1024;
const MX: i64 = 65_530;

fn cstr_from_buf(buf: &[c_char]) -> &str {
    unsafe { CStr::from_ptr(buf.as_ptr()) }.to_str().unwrap()
}

fn new_hist() -> Box<PnMemMbHist> {
    let layout = Layout::new::<PnMemMbHist>();
    let ptr = unsafe { alloc_zeroed(layout) }.cast::<PnMemMbHist>();
    assert!(!ptr.is_null());
    unsafe { Box::from_raw(ptr) }
}

#[test]
fn block_size_thresholds_and_monotonicity() {
    let base = 64 * KIB;
    assert_eq!(pn_mem_mb_block(0, MX, base), 0);
    assert_eq!(pn_mem_mb_block(MX * 39 / 100, MX, base), 0);
    assert_eq!(pn_mem_mb_block(MX * 40 / 100 + 1, MX, base), 64 * KIB);
    assert_eq!(pn_mem_mb_block(34_000, MX, base), 256 * KIB);
    assert_eq!(pn_mem_mb_block(MX * 60 / 100 + 1, MX, base), 1024 * KIB);
    assert_eq!(pn_mem_mb_block(MX * 70 / 100 + 1, MX, base), 4096 * KIB);
    assert_eq!(pn_mem_mb_block(MX, MX, base), 4096 * KIB);
    assert_eq!(pn_mem_mb_block(MX * 2, MX, base), 4096 * KIB);

    // Invalid / unknown inputs
    assert_eq!(pn_mem_mb_block(50_000, 0, base), 0);
    assert_eq!(pn_mem_mb_block(50_000, -10, base), 0);
    assert_eq!(pn_mem_mb_block(-1, MX, base), 0);
    assert_eq!(pn_mem_mb_block(50_000, MX, 0), 0);

    // Monotonicity across the range
    let mut c = 0i64;
    while c < MX {
        assert!(pn_mem_mb_block(c + 97, MX, base) >= pn_mem_mb_block(c, MX, base));
        c += 97;
    }

    // Overflow resistance on huge values
    assert_eq!(pn_mem_mb_block(i64::MAX, i64::MAX, base), 4096 * KIB);
}

#[test]
fn shed_boundaries_and_invalid_max() {
    assert_eq!(pn_mem_mb_shed(MX * 74 / 100, MX, 75, 55), 0);
    assert_eq!(
        pn_mem_mb_shed(MX * 80 / 100, MX, 75, 55),
        MX * 80 / 100 - MX * 55 / 100
    );
    assert!(pn_mem_mb_shed(65_000, MX, 75, 55) > 28_000);
    assert_eq!(pn_mem_mb_shed(65_000, 0, 75, 55), 0);
    assert_eq!(pn_mem_mb_shed(65_000, -1, 75, 55), 0);
    assert_eq!(
        pn_mem_mb_shed(i64::MAX, i64::MAX, 75, 55),
        i64::MAX - (i64::MAX as i128 * 55 / 100) as i64
    );
    // Target above count yields 0
    assert_eq!(pn_mem_mb_shed(50, 100, 40, 80), 0);
}

#[test]
fn pick_order_skip_and_null_safety() {
    let pc = [3i32, 400, 15, 1200, 16, 90, 1];
    let mut idx = [0i32; 8];
    let mut cov = 0i64;

    unsafe {
        let k = pn_mem_mb_pick(
            pc.as_ptr(),
            core::ptr::null(),
            pc.len() as i32,
            1500,
            idx.as_mut_ptr(),
            8,
            &mut cov,
        );
        assert_eq!(k, 2);
        assert_eq!(&idx[..2], &[3, 1]);
        assert_eq!(cov, 1199 + 399);

        let k = pn_mem_mb_pick(
            pc.as_ptr(),
            core::ptr::null(),
            pc.len() as i32,
            100_000,
            idx.as_mut_ptr(),
            8,
            &mut cov,
        );
        assert_eq!(k, 4);
        assert_eq!(&idx[..4], &[3, 1, 5, 4]);
        assert_eq!(cov, 1199 + 399 + 89 + 15);

        let k = pn_mem_mb_pick(
            pc.as_ptr(),
            core::ptr::null(),
            pc.len() as i32,
            100_000,
            idx.as_mut_ptr(),
            1,
            &mut cov,
        );
        assert_eq!(k, 1);
        assert_eq!(idx[0], 3);

        let k = pn_mem_mb_pick(
            pc.as_ptr(),
            core::ptr::null(),
            pc.len() as i32,
            0,
            idx.as_mut_ptr(),
            8,
            &mut cov,
        );
        assert_eq!(k, 0);
        assert_eq!(cov, 0);

        let skip = [0i32, 0, 0, 1, 0, 0, 0];
        let k = pn_mem_mb_pick(
            pc.as_ptr(),
            skip.as_ptr(),
            pc.len() as i32,
            100_000,
            idx.as_mut_ptr(),
            8,
            &mut cov,
        );
        assert_eq!(k, 3);
        assert_eq!(&idx[..3], &[1, 5, 4]);
        assert_eq!(cov, 399 + 89 + 15);

        // Null pointer safety
        cov = 99;
        assert_eq!(
            pn_mem_mb_pick(
                core::ptr::null(),
                core::ptr::null(),
                7,
                100,
                idx.as_mut_ptr(),
                8,
                &mut cov
            ),
            0
        );
        assert_eq!(cov, 0);
        assert_eq!(
            pn_mem_mb_pick(
                pc.as_ptr(),
                core::ptr::null(),
                7,
                100,
                core::ptr::null_mut(),
                8,
                core::ptr::null_mut()
            ),
            0
        );
    }

    // Tie-breaking picks lowest index first
    let ties = [50i32, 50, 50];
    unsafe {
        let k = pn_mem_mb_pick(
            ties.as_ptr(),
            core::ptr::null(),
            3,
            1000,
            idx.as_mut_ptr(),
            3,
            &mut cov,
        );
        assert_eq!(k, 3);
        assert_eq!(&idx[..3], &[0, 1, 2]);
        assert_eq!(cov, 49 * 3);
    }
}

#[test]
fn parse_line_and_seg_lookup() {
    let cases: [(&str, i32, u64, i32); 9] = [
        (
            "40fe420000-40fe442000 rw-s 2bd5f000 00:0e 1066                           /dev/kgsl-3d0",
            1,
            0x40fe420000,
            1,
        ),
        (
            "4000000000-4010000000 ---p 00000000 00:00 0                              [anon:guest]",
            1,
            0x4000000000,
            0,
        ),
        (
            "7a1c2d0000-7a1c2f1000 r-xp 00000000 fe:2f 2563                           /system/lib64/libc.so",
            1,
            0x7a1c2d0000,
            0,
        ),
        (
            "7a1c400000-7a1c401000 rw-p 00000000 00:00 0 ",
            1,
            0x7a1c400000,
            0,
        ),
        (
            "7a1c400000-7a1c401000 rw-s 00000000 00:0f 23                             anon_inode:kgsl",
            1,
            0x7a1c400000,
            1,
        ),
        ("ABCDEF-123456 rw-p 0 0:0 0", 1, 0xabcdef, 0),
        ("", 0, 0, 0),
        ("garbage", 0, 0, 0),
        ("12345", 0, 0, 0),
    ];

    for (ln, want_ok, want_a, want_kg) in cases {
        let mut a = 0u64;
        let mut kg = -1i32;
        let ok = unsafe { pn_mem_mb_line(ln.as_ptr().cast(), ln.len(), &mut a, &mut kg) };
        assert_eq!(ok, want_ok, "line: {ln}");
        if ok != 0 {
            assert_eq!(a, want_a, "line: {ln}");
            assert_eq!(kg, want_kg, "line: {ln}");
        }
    }
    assert_eq!(
        unsafe {
            pn_mem_mb_line(
                core::ptr::null(),
                10,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
            )
        },
        0
    );

    let lo = [0x1000u64, 0x5000, 0x9000];
    let hi = [0x3000u64, 0x8000, 0xa000];
    unsafe {
        assert_eq!(pn_mem_mb_seg(lo.as_ptr(), hi.as_ptr(), 3, 0x1000), 0);
        assert_eq!(pn_mem_mb_seg(lo.as_ptr(), hi.as_ptr(), 3, 0x2fff), 0);
        assert_eq!(pn_mem_mb_seg(lo.as_ptr(), hi.as_ptr(), 3, 0x3000), -1);
        assert_eq!(pn_mem_mb_seg(lo.as_ptr(), hi.as_ptr(), 3, 0x7000), 1);
        assert_eq!(pn_mem_mb_seg(lo.as_ptr(), hi.as_ptr(), 3, 0x9fff), 2);
        assert_eq!(pn_mem_mb_seg(lo.as_ptr(), hi.as_ptr(), 3, 0xa000), -1);
        assert_eq!(pn_mem_mb_seg(lo.as_ptr(), hi.as_ptr(), 3, 0x10), -1);
        assert_eq!(pn_mem_mb_seg(lo.as_ptr(), hi.as_ptr(), 0, 0x1000), -1);
        assert_eq!(pn_mem_mb_seg(core::ptr::null(), hi.as_ptr(), 3, 0x1000), -1);
    }
}

#[test]
fn fields_norm_and_buckets() {
    let mut lo = 0u64;
    let mut hi = 0u64;
    let mut perms = [0 as c_char; 5];
    let mut nm: *const c_char = core::ptr::null();
    let mut nl = 0usize;

    let l1 = "7a1c2d0000-7a1c2f1000 r-xp 00000000 fe:2f 2563                           /system/lib64/libc.so\r";
    unsafe {
        assert_eq!(
            pn_mem_mb_fields(
                l1.as_ptr().cast(),
                l1.len(),
                &mut lo,
                &mut hi,
                perms.as_mut_ptr(),
                &mut nm,
                &mut nl
            ),
            1
        );
        assert_eq!((lo, hi), (0x7a1c2d0000, 0x7a1c2f1000));
        assert_eq!(cstr_from_buf(&perms), "r-xp");
        let name_bytes = core::slice::from_raw_parts(nm.cast::<u8>(), nl);
        assert_eq!(name_bytes, b"/system/lib64/libc.so");

        let l2 = "7a1c400000-7a1c401000 rw-p 00000000 00:00 0 ";
        assert_eq!(
            pn_mem_mb_fields(
                l2.as_ptr().cast(),
                l2.len(),
                &mut lo,
                &mut hi,
                perms.as_mut_ptr(),
                &mut nm,
                &mut nl
            ),
            1
        );
        assert_eq!(nl, 0);
        assert_eq!(cstr_from_buf(&perms), "rw-p");

        assert_eq!(
            pn_mem_mb_fields(
                b"12345".as_ptr().cast(),
                5,
                &mut lo,
                &mut hi,
                perms.as_mut_ptr(),
                &mut nm,
                &mut nl
            ),
            0
        );
        assert_eq!(
            pn_mem_mb_fields(
                b"1-2".as_ptr().cast(),
                3,
                &mut lo,
                &mut hi,
                perms.as_mut_ptr(),
                &mut nm,
                &mut nl
            ),
            0
        );
    }

    let mut out = [0 as c_char; PN_MEM_MB_NAME];
    unsafe {
        let s = b"[anon:stack_and_tls:12345]";
        pn_mem_mb_norm(s.as_ptr().cast(), s.len(), out.as_mut_ptr());
        assert_eq!(cstr_from_buf(&out), "[anon:stack_and_tls:#]");

        pn_mem_mb_norm(core::ptr::null(), 0, out.as_mut_ptr());
        assert_eq!(cstr_from_buf(&out), "(anonymous)");

        let long = [b'a'; PN_MEM_MB_NAME + 20];
        pn_mem_mb_norm(long.as_ptr().cast(), long.len(), out.as_mut_ptr());
        assert_eq!(cstr_from_buf(&out).len(), PN_MEM_MB_NAME - 1);
    }

    assert_eq!(pn_mem_mb_bucket(0), 0);
    assert_eq!(pn_mem_mb_bucket(4096), 0);
    assert_eq!(pn_mem_mb_bucket(4097), 1);
    assert_eq!(pn_mem_mb_bucket(65_536), 1);
    assert_eq!(pn_mem_mb_bucket(1 << 20), 2);
    assert_eq!(pn_mem_mb_bucket(16 << 20), 3);
    assert_eq!(pn_mem_mb_bucket(256 << 20), 4);
    assert_eq!(pn_mem_mb_bucket(300 << 20), 5);

    let want_labels = ["<=4K", "<=64K", "<=1M", "<=16M", "<=256M", ">256M"];
    for (i, label) in want_labels.iter().enumerate() {
        let s = unsafe { CStr::from_ptr(pn_mem_mb_bucket_name(i as i32)) };
        assert_eq!(s.to_str().unwrap(), *label);
    }
    assert_eq!(unsafe { CStr::from_ptr(pn_mem_mb_bucket_name(-1)) }, c"?");
    assert_eq!(unsafe { CStr::from_ptr(pn_mem_mb_bucket_name(99)) }, c"?");
}

#[test]
fn hist_grouping_top_and_full_overflow() {
    let mut h = new_hist();
    unsafe { pn_mem_mb_hist_reset(&mut *h) };

    for i in 0..300u64 {
        let lo = 0x10_0000 + i * 0x1_0000;
        let ln = format!(
            "{lo:x}-{:x} rw-p 00000000 00:00 0   [anon:stack_and_tls:{}]",
            lo + 0x1000,
            1000 + i
        );
        unsafe { pn_mem_mb_hist_add(&mut *h, ln.as_ptr().cast(), ln.len()) };
    }
    for i in 0..50u64 {
        let lo = 0x900_0000 + i * 0x1_0000;
        let ln = format!(
            "{lo:x}-{:x} ---p 00000000 00:00 0   [anon:stack_and_tls:{i}]",
            lo + 0x1000
        );
        unsafe { pn_mem_mb_hist_add(&mut *h, ln.as_ptr().cast(), ln.len()) };
    }
    for i in 0..120u64 {
        let lo = 0x2000_0000 + i * 0x10_0000;
        let ln = format!(
            "{lo:x}-{:x} rw-s 00000000 00:0e 1066   /dev/kgsl-3d0",
            lo + 0x2_0000
        );
        unsafe { pn_mem_mb_hist_add(&mut *h, ln.as_ptr().cast(), ln.len()) };
    }

    // Inverted range (hi < lo) and malformed lines are ignored
    let bad1 = "2000-1000 rw-p 00000000 00:00 0   /bad";
    let bad2 = "not-a-map-line";
    unsafe {
        pn_mem_mb_hist_add(&mut *h, bad1.as_ptr().cast(), bad1.len());
        pn_mem_mb_hist_add(&mut *h, bad2.as_ptr().cast(), bad2.len());
    }

    let mut idx = [0i32; 10];
    let n = unsafe { pn_mem_mb_hist_top(&*h, idx.as_mut_ptr(), 10) };
    assert_eq!(n, 3);
    assert_eq!(h.lines, 470);
    assert_eq!(h.dropped, 0);

    let e0 = &h.e[idx[0] as usize];
    assert_eq!(e0.n, 300);
    assert_eq!(cstr_from_buf(&e0.name), "[anon:stack_and_tls:#]");
    assert_eq!(cstr_from_buf(&e0.perms), "rw-p");
    assert_eq!(e0.bucket, 0);

    let e1 = &h.e[idx[1] as usize];
    assert_eq!(e1.n, 120);
    assert_eq!(e1.bytes, 120 * 0x2_0000);

    let e2 = &h.e[idx[2] as usize];
    assert_eq!(e2.n, 50);

    assert_eq!(unsafe { pn_mem_mb_hist_top(&*h, idx.as_mut_ptr(), 2) }, 2);
    assert_eq!(h.e[idx[0] as usize].n, 300);
    assert_eq!(h.e[idx[1] as usize].n, 120);
    assert_eq!(unsafe { pn_mem_mb_hist_top(&*h, idx.as_mut_ptr(), 0) }, 0);
    assert_eq!(
        unsafe { pn_mem_mb_hist_top(core::ptr::null(), idx.as_mut_ptr(), 5) },
        0
    );

    // Fill past fixed capacity: overflow entries are counted as dropped (zero allocation)
    unsafe { pn_mem_mb_hist_reset(&mut *h) };
    for i in 0..(PN_MEM_MB_HCAP + 10) {
        let a = (b'a' + (i % 26) as u8) as char;
        let b = (b'a' + ((i / 26) % 26) as u8) as char;
        let c = (b'a' + (i / 676) as u8) as char;
        let ln = format!("1000-2000 rw-p 00000000 00:00 0   /data/f{a}{b}{c}");
        unsafe { pn_mem_mb_hist_add(&mut *h, ln.as_ptr().cast(), ln.len()) };
    }
    assert_eq!(h.dropped, 10);
    assert_eq!(h.lines, (PN_MEM_MB_HCAP + 10) as i64);
    assert_eq!(h.bytes, ((PN_MEM_MB_HCAP + 10) * 0x1000) as u64);

    // Null-safety
    unsafe {
        pn_mem_mb_hist_reset(core::ptr::null_mut());
        pn_mem_mb_hist_add(core::ptr::null_mut(), bad1.as_ptr().cast(), bad1.len());
        pn_mem_mb_hist_add(&mut *h, core::ptr::null(), 5);
    }
}
