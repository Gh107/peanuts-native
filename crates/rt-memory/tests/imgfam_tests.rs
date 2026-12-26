// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use rt_memory::*;

const IMG_RT: u32 = 0x4 | 0x8;
const POOL: u64 = 0x70_0000_0000;
const FMT_RGBA16F: u32 = 0x2a;

fn req(w: u32, h: u32) -> u64 {
    u64::from(w) * u64::from(h) * 8 + 4096
}

fn make_key(pool: u64, off: i64, format: u32) -> [u8; 20] {
    let mut k = [0u8; 20];
    k[0..8].copy_from_slice(&pool.to_le_bytes());
    k[8..16].copy_from_slice(&off.to_le_bytes());
    k[16..20].copy_from_slice(&format.to_le_bytes());
    k
}

#[allow(clippy::too_many_arguments)]
unsafe fn bind_k(
    t: *mut PnMemIfHeaps,
    c: *const PnMemIfCensus,
    pool: u64,
    off: i64,
    fmt: u32,
    w: u32,
    h: u32,
    next: &mut u64,
    bind_ok: bool,
) -> (i32, bool, i32, u64) {
    let mut lw = 0u32;
    let mut lh = 0u32;
    let fam = unsafe { pn_mem_if_family(c, pool, off, fmt, w, h, &mut lw, &mut lh) };
    if fam == 0 {
        return (fam, false, -1, 0);
    }
    let k = make_key(pool, off, fmt);
    let need = req(w, h);
    let cap = req(lw, lh);
    let mut i = -1i32;
    let mut size = 0u64;
    let plan =
        unsafe { pn_mem_if_bind_plan(t, k.as_ptr(), k.len() as u32, need, cap, &mut i, &mut size) };
    if plan == PN_MEM_IF_FULL {
        return (fam, false, plan, 0);
    }
    if plan == PN_MEM_IF_JOIN {
        let a = unsafe { (*t).e[i as usize].h };
        if !bind_ok {
            unsafe { pn_mem_if_bind_fail(t, a) };
            return (fam, false, plan, 0);
        }
        return (fam, false, plan, a);
    }
    if !bind_ok {
        return (fam, false, plan, 0);
    }
    let handle = *next;
    *next += 1;
    let added = unsafe { pn_mem_if_heap_add(t, k.as_ptr(), k.len() as u32, handle, size) };
    (fam, true, plan, if added >= 0 { handle } else { 0 })
}

#[test]
fn shape_predicate_parity() {
    assert_eq!(pn_mem_if_shape(1, IMG_RT, 1, 1, 1, 0, 0, 1, 0x1, 0), 1);
    assert_eq!(
        pn_mem_if_shape(1, IMG_RT, 0, 0, 0, 0, 0, 1, 0x1 | 0x10, 0),
        1
    );
    assert_eq!(pn_mem_if_shape(1, IMG_RT, 1, 1, 1, 0, 0, 1, 0x0, 0), 0);
    assert_eq!(pn_mem_if_shape(1, IMG_RT, 1, 1, 1, 0, 0, 1, 0x1, 1), 0);
    assert_eq!(pn_mem_if_shape(1, IMG_RT, 1, 1, 1, 0, 0, 0, 0x1, 0), 0);
    assert_eq!(pn_mem_if_shape(1, IMG_RT, 1, 2, 1, 0, 0, 1, 0x1, 0), 0);
    assert_eq!(pn_mem_if_shape(1, IMG_RT, 1, 1, 4, 0, 0, 1, 0x1, 0), 0);
    assert_eq!(pn_mem_if_shape(5, IMG_RT, 1, 1, 1, 0, 0, 1, 0x1, 0), 0);
    assert_eq!(pn_mem_if_shape(1, IMG_RT, 4, 1, 1, 0, 0, 1, 0x1, 0), 0);
    assert_eq!(pn_mem_if_shape(1, 0x8, 1, 1, 1, 0, 0, 1, 0x1, 0), 0);
    assert_eq!(
        pn_mem_if_shape(1, IMG_RT | 0x1, 1, 1, 1, 0, 0, 1, 0x1, 0),
        0
    );
    assert_eq!(pn_mem_if_shape(1, IMG_RT, 1, 1, 1, 256, 0, 1, 0x1, 0), 0);
    assert_eq!(pn_mem_if_shape(1, IMG_RT, 1, 1, 1, 0, 1, 1, 0x1, 0), 0);
}

#[test]
fn census_family_growth_drop_and_separation() {
    unsafe {
        let c = pn_mem_if_census_new();
        assert!(!c.is_null());
        let mut t = PnMemIfHeaps::default();
        let mut next = 1u64;

        // Single description at an address: not a family; re-add replaces.
        let d0 = PnMemIfDesc {
            serial: 1,
            pool: POOL,
            off: 0x10_0000,
            format: FMT_RGBA16F,
            w: 1920,
            h: 1080,
        };
        assert_eq!(pn_mem_if_add(c, &d0), 1);
        let (mut lw, mut lh) = (0u32, 0u32);
        assert_eq!(
            pn_mem_if_family(
                c,
                POOL,
                0x10_0000,
                FMT_RGBA16F,
                1920,
                1080,
                &mut lw,
                &mut lh
            ),
            0
        );
        assert_eq!((lw, lh), (1920, 1080));
        assert_eq!(pn_mem_if_add(c, &d0), 1);
        assert_eq!(pn_mem_if_census_len(c), 1);

        // Dynamic resolution family: all live at same offset.
        let widths = [1600u32, 1280, 1920, 1440, 1088];
        let heights = [900u32, 720, 1080, 810, 612];
        let off = 0x200_0000i64;
        for i in 0..5 {
            let d = PnMemIfDesc {
                serial: 10 + i as u64,
                pool: POOL,
                off,
                format: FMT_RGBA16F,
                w: widths[i],
                h: heights[i],
            };
            assert_eq!(pn_mem_if_add(c, &d), 1);
        }
        assert_eq!(
            pn_mem_if_family(c, POOL, off, FMT_RGBA16F, 1280, 720, &mut lw, &mut lh),
            1
        );
        assert_eq!((lw, lh), (1920, 1080));

        // First image is smaller; allocation still sized to 1920x1080.
        let (fam, fresh, plan, a) = bind_k(
            &mut t,
            c,
            POOL,
            off,
            FMT_RGBA16F,
            1280,
            720,
            &mut next,
            true,
        );
        assert_eq!((fam, fresh, plan), (1, true, PN_MEM_IF_NEW));
        assert!(a != 0 && t.n == 1 && t.e[0].size == req(1920, 1080));

        let mut total_before = 0u64;
        for i in 0..5 {
            total_before += req(widths[i], heights[i]);
            let (fam_i, fresh_i, plan_i, b) = bind_k(
                &mut t,
                c,
                POOL,
                off,
                FMT_RGBA16F,
                widths[i],
                heights[i],
                &mut next,
                true,
            );
            assert_eq!((fam_i, fresh_i, plan_i, b), (1, false, PN_MEM_IF_JOIN, a));
        }
        assert_eq!((t.n, t.e[0].refs), (1, 6));
        assert!(t.bytes * 3 < total_before);

        // Separation by format, offset, and pool.
        let o1 = PnMemIfDesc {
            serial: 30,
            pool: POOL,
            off,
            format: FMT_RGBA16F + 1,
            w: 960,
            h: 540,
        };
        let o2 = PnMemIfDesc {
            serial: 31,
            pool: POOL,
            off: off + 0x100_0000,
            format: FMT_RGBA16F,
            w: 960,
            h: 540,
        };
        let o3 = PnMemIfDesc {
            serial: 32,
            pool: POOL + 0x1_0000_0000,
            off,
            format: FMT_RGBA16F,
            w: 960,
            h: 540,
        };
        assert_eq!(pn_mem_if_add(c, &o1), 1);
        assert_eq!(pn_mem_if_add(c, &o2), 1);
        assert_eq!(pn_mem_if_add(c, &o3), 1);
        assert_eq!(
            pn_mem_if_family(c, POOL, off, FMT_RGBA16F + 1, 960, 540, &mut lw, &mut lh),
            0
        );
        assert_eq!(
            pn_mem_if_family(
                c,
                POOL,
                off + 0x100_0000,
                FMT_RGBA16F,
                960,
                540,
                &mut lw,
                &mut lh
            ),
            0
        );
        assert_eq!(
            pn_mem_if_family(
                c,
                POOL + 0x1_0000_0000,
                off,
                FMT_RGBA16F,
                960,
                540,
                &mut lw,
                &mut lh
            ),
            0
        );

        let o4 = PnMemIfDesc {
            serial: 33,
            pool: POOL,
            off,
            format: FMT_RGBA16F,
            w: 960,
            h: 540,
        };
        assert_eq!(pn_mem_if_add(c, &o4), 1);
        assert_eq!(
            pn_mem_if_family(c, POOL, off, FMT_RGBA16F, 960, 540, &mut lw, &mut lh),
            1
        );
        assert_eq!(lw, 1920);

        // Larger late description gets a new allocation; smaller image picks smallest fitting.
        let big = PnMemIfDesc {
            serial: 40,
            pool: POOL,
            off,
            format: FMT_RGBA16F,
            w: 2560,
            h: 1440,
        };
        assert_eq!(pn_mem_if_add(c, &big), 1);
        let (fam_b, fresh_b, _, b) = bind_k(
            &mut t,
            c,
            POOL,
            off,
            FMT_RGBA16F,
            2560,
            1440,
            &mut next,
            true,
        );
        assert!(fam_b == 1 && fresh_b && b != a && t.n == 2);
        let (_, fresh_s, _, s) = bind_k(
            &mut t,
            c,
            POOL,
            off,
            FMT_RGBA16F,
            1280,
            720,
            &mut next,
            true,
        );
        assert!(!fresh_s && s == a);
        assert_eq!(pn_mem_if_heap_unref(&mut t, b, core::ptr::null_mut()), 1);
        assert_eq!(t.n, 1);

        // Grow census beyond 256 entries to exercise Vec growth.
        for i in 0..400u64 {
            let d = PnMemIfDesc {
                serial: 1000 + i,
                pool: POOL,
                off: 0x1000_0000 + (i as i64) * 4096,
                format: FMT_RGBA16F,
                w: 64,
                h: 64,
            };
            assert_eq!(pn_mem_if_add(c, &d), 1);
        }
        assert!(pn_mem_if_census_len(c) > 400);

        // Finalize texture objects and drop pool.
        pn_mem_if_del(c, 40);
        for i in 1..5 {
            pn_mem_if_del(c, 10 + i);
        }
        assert_eq!(
            pn_mem_if_family(c, POOL, off, FMT_RGBA16F, 1600, 900, &mut lw, &mut lh),
            1
        );
        assert_eq!((lw, lh), (1600, 900));
        pn_mem_if_drop_pool(c, POOL);
        // Only o3 (different pool) remains.
        assert_eq!(pn_mem_if_census_len(c), 1);
        pn_mem_if_drop_pool(c, POOL + 0x1_0000_0000);
        assert_eq!(pn_mem_if_census_len(c), 0);

        // Unref all 7 references on allocation a.
        let mut last = -1;
        for step in 0..7 {
            if pn_mem_if_heap_unref(&mut t, a, core::ptr::null_mut()) == 1 {
                last = step;
            }
        }
        assert_eq!((last, t.n, t.bytes), (6, 0, 0));
        assert_eq!(pn_mem_if_heap_unref(&mut t, a, core::ptr::null_mut()), -1);

        pn_mem_if_census_free(c);
    }
}

#[test]
fn heaps_full_table_key_limits_bind_fail_and_first_use() {
    unsafe {
        // Full table and key length limit.
        let mut f = PnMemIfHeaps::default();
        let k = make_key(1, 2, 3);
        for i in 0..PN_MEM_IF_HEAPS_MAX {
            assert_eq!(
                pn_mem_if_heap_add(&mut f, k.as_ptr(), k.len() as u32, 100 + i as u64, 4096),
                i as i32
            );
        }
        assert_eq!(
            pn_mem_if_heap_add(&mut f, k.as_ptr(), k.len() as u32, 9999, 4096),
            -1
        );
        let k2 = make_key(1, 2, 4);
        let (mut i, mut size) = (0i32, 99u64);
        assert_eq!(
            pn_mem_if_bind_plan(
                &mut f,
                k2.as_ptr(),
                k2.len() as u32,
                4096,
                8192,
                &mut i,
                &mut size
            ),
            PN_MEM_IF_FULL
        );
        assert_eq!((i, size), (-1, 0));
        assert_eq!(
            pn_mem_if_bind_plan(
                &mut f,
                k.as_ptr(),
                k.len() as u32,
                1024,
                8192,
                &mut i,
                &mut size
            ),
            PN_MEM_IF_JOIN
        );
        assert!(i >= 0 && f.e[i as usize].refs == 2);

        let big = [0u8; PN_MEM_IF_KEY_MAX + 1];
        let mut e = PnMemIfHeaps::default();
        assert_eq!(
            pn_mem_if_bind_plan(
                &mut e,
                big.as_ptr(),
                big.len() as u32,
                4096,
                8192,
                &mut i,
                &mut size
            ),
            PN_MEM_IF_FULL
        );
        assert_eq!(e.n, 0);
        assert_eq!(
            pn_mem_if_heap_find(&e, big.as_ptr(), big.len() as u32, 1),
            -1
        );

        // Bind fail reference return.
        let c2 = pn_mem_if_census_new();
        let mut t2 = PnMemIfHeaps::default();
        let mut next = 1u64;
        let d1 = PnMemIfDesc {
            serial: 50,
            pool: POOL,
            off: 0x40_0000,
            format: FMT_RGBA16F,
            w: 1920,
            h: 1080,
        };
        let d2 = PnMemIfDesc {
            serial: 51,
            pool: POOL,
            off: 0x40_0000,
            format: FMT_RGBA16F,
            w: 1280,
            h: 720,
        };
        assert_eq!(pn_mem_if_add(c2, &d1), 1);
        assert_eq!(pn_mem_if_add(c2, &d2), 1);
        let (_, fresh, plan, a2) = bind_k(
            &mut t2,
            c2,
            POOL,
            0x40_0000,
            FMT_RGBA16F,
            1280,
            720,
            &mut next,
            true,
        );
        assert!(plan == PN_MEM_IF_NEW && fresh && t2.n == 1 && t2.e[0].refs == 1);
        let (_, _, plan, b2) = bind_k(
            &mut t2,
            c2,
            POOL,
            0x40_0000,
            FMT_RGBA16F,
            1920,
            1080,
            &mut next,
            true,
        );
        assert!(plan == PN_MEM_IF_JOIN && b2 == a2 && t2.e[0].refs == 2);
        let (_, _, plan, x) = bind_k(
            &mut t2,
            c2,
            POOL,
            0x40_0000,
            FMT_RGBA16F,
            1920,
            1080,
            &mut next,
            false,
        );
        assert!(plan == PN_MEM_IF_JOIN && x == 0 && t2.e[0].refs == 2);
        assert_eq!(pn_mem_if_heap_unref(&mut t2, a2, core::ptr::null_mut()), 0);
        assert_eq!(pn_mem_if_heap_unref(&mut t2, a2, core::ptr::null_mut()), 1);
        assert_eq!((t2.n, t2.bytes), (0, 0));
        pn_mem_if_census_free(c2);

        // First use and zeroing buffer hand-back.
        let mut u = PnMemIfHeaps::default();
        let ku = make_key(7, 8, 9);
        assert_eq!(
            pn_mem_if_heap_add(&mut u, ku.as_ptr(), ku.len() as u32, 77, req(1920, 1080)),
            0
        );
        assert_eq!(pn_mem_if_heap_at(&u, 77), 0);
        assert_eq!(pn_mem_if_heap_at(&u, 999), -1);
        u.e[0].refs = 3;
        assert_eq!(
            pn_mem_if_heap_use(&mut u, 77, req(1280, 720), 1),
            PN_MEM_IF_USE_ALL
        );
        assert_eq!(u.e[0].cleared, req(1920, 1080));
        assert_eq!(
            pn_mem_if_heap_use(&mut u, 77, req(1920, 1080), 1),
            PN_MEM_IF_USE_KEEP
        );
        assert_eq!(
            pn_mem_if_heap_use(&mut u, 77, req(1600, 900), 1),
            PN_MEM_IF_USE_KEEP
        );
        assert_eq!(
            pn_mem_if_heap_use(&mut u, 78, req(1600, 900), 1),
            PN_MEM_IF_USE_OWN
        );

        assert_eq!(
            pn_mem_if_heap_add(&mut u, ku.as_ptr(), ku.len() as u32, 79, req(1920, 1080)),
            1
        );
        assert_eq!(
            pn_mem_if_heap_use(&mut u, 79, req(1280, 720), 0),
            PN_MEM_IF_USE_OWN
        );
        assert_eq!(u.e[1].cleared, req(1280, 720));
        assert_eq!(
            pn_mem_if_heap_use(&mut u, 79, req(1088, 612), 0),
            PN_MEM_IF_USE_KEEP
        );
        assert_eq!(
            pn_mem_if_heap_use(&mut u, 79, req(1920, 1080), 0),
            PN_MEM_IF_USE_OWN
        );
        assert_eq!(u.e[1].cleared, req(1920, 1080));
        assert_eq!(
            pn_mem_if_heap_use(&mut u, 79, req(1600, 900), 0),
            PN_MEM_IF_USE_KEEP
        );

        let mut zb = 1u64;
        u.e[0].zb = 0x55;
        u.e[0].refs = 1;
        assert_eq!(pn_mem_if_heap_unref(&mut u, 77, &mut zb), 1);
        assert_eq!(zb, 0x55);
    }
}

#[test]
fn null_pointers_and_empty_inputs_are_safe() {
    unsafe {
        pn_mem_if_census_free(core::ptr::null_mut());
        assert_eq!(pn_mem_if_census_len(core::ptr::null()), 0);
        pn_mem_if_del(core::ptr::null_mut(), 1);
        assert_eq!(pn_mem_if_add(core::ptr::null_mut(), core::ptr::null()), 0);
        pn_mem_if_drop_pool(core::ptr::null_mut(), 1);

        let (mut lw, mut lh) = (0u32, 0u32);
        assert_eq!(
            pn_mem_if_family(core::ptr::null(), 1, 2, 3, 320, 240, &mut lw, &mut lh),
            0
        );
        assert_eq!((lw, lh), (320, 240));
        assert_eq!(
            pn_mem_if_family(
                core::ptr::null(),
                1,
                2,
                3,
                320,
                240,
                core::ptr::null_mut(),
                core::ptr::null_mut()
            ),
            0
        );

        let c = pn_mem_if_census_new();
        assert_eq!(pn_mem_if_add(c, core::ptr::null()), 0);
        pn_mem_if_del(c, 999);
        pn_mem_if_drop_pool(c, 999);
        assert_eq!(pn_mem_if_census_len(c), 0);
        pn_mem_if_census_free(c);

        assert_eq!(
            pn_mem_if_heap_find(core::ptr::null(), core::ptr::null(), 0, 1),
            -1
        );
        assert_eq!(
            pn_mem_if_heap_add(core::ptr::null_mut(), core::ptr::null(), 0, 1, 1),
            -1
        );
        assert_eq!(pn_mem_if_heap_at(core::ptr::null(), 1), -1);

        let mut zb = 77u64;
        assert_eq!(pn_mem_if_heap_unref(core::ptr::null_mut(), 1, &mut zb), -1);
        assert_eq!(zb, 0);

        let (mut out_i, mut out_size) = (7i32, 7u64);
        assert_eq!(
            pn_mem_if_bind_plan(
                core::ptr::null_mut(),
                core::ptr::null(),
                0,
                10,
                20,
                &mut out_i,
                &mut out_size
            ),
            PN_MEM_IF_FULL
        );
        assert_eq!((out_i, out_size), (-1, 0));

        pn_mem_if_bind_fail(core::ptr::null_mut(), 1);
        assert_eq!(
            pn_mem_if_heap_use(core::ptr::null_mut(), 1, 10, 1),
            PN_MEM_IF_USE_OWN
        );

        // Zero-length key and null key pointer with non-zero length.
        let mut h = PnMemIfHeaps::default();
        assert_eq!(pn_mem_if_heap_add(&mut h, core::ptr::null(), 1, 1, 64), -1);
        assert_eq!(pn_mem_if_heap_find(&h, core::ptr::null(), 1, 64), -1);
        assert_eq!(pn_mem_if_heap_add(&mut h, core::ptr::null(), 0, 1, 64), 0);
        assert_eq!(pn_mem_if_heap_find(&h, core::ptr::null(), 0, 32), 0);
        assert_eq!(pn_mem_if_heap_unref(&mut h, 1, core::ptr::null_mut()), 1);
    }
}

#[test]
fn family_eligibility_tracks_pool_reuse_and_finalize() {
    use rt_memory::live_pools::{pn_mem_pool_gone, pn_mem_pool_init};
    let mut storage = std::mem::MaybeUninit::uninit();
    let pool = storage.as_mut_ptr();
    let eligible = |levels| pn_mem_if_live_shape(1, IMG_RT, 1, levels, 1, 0, 0, pool);
    assert!(!eligible(1));
    // SAFETY: storage holds one pool and remains live until removal.
    unsafe { pn_mem_pool_init(pool, 1, std::ptr::null_mut(), 0) };
    assert!(eligible(1));
    assert!(!eligible(2));
    // SAFETY: reinitialize the same storage with CPU access.
    unsafe { pn_mem_pool_init(pool, 0, std::ptr::null_mut(), 0) };
    assert!(!eligible(1));
    assert!(pn_mem_pool_gone(pool));
    assert!(!eligible(1));
}
