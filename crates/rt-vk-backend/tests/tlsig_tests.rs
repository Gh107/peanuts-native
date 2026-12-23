// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Unit tests covering all 6 `pn_vkb_tlsig_*` functions and edge cases,
//! mirroring `engine/host/tests/t_android_tlsig.c`.

use core::ffi::c_void;
use core::ptr;
use rt_vk_backend::tlsig::{
    PN_VKB_TLSIG_N, PN_VKB_TLSIG_SEMS, PnVkbTlsigEnt, PnVkbTlsigRing, pn_vkb_tlsig_empty,
    pn_vkb_tlsig_full, pn_vkb_tlsig_note, pn_vkb_tlsig_pop, pn_vkb_tlsig_push, pn_vkb_tlsig_take,
};

#[test]
fn ring_fifo_order_bound_and_wrap_around() {
    let mut r = PnVkbTlsigRing::default();
    let mut a = 0u8;
    let mut b = 0u8;
    let tl = (&raw mut a).cast::<c_void>();
    let up = (&raw mut b).cast::<c_void>();
    let mut e = PnVkbTlsigEnt::default();

    // SAFETY: `r` and `e` are valid locals.
    unsafe {
        assert_eq!(pn_vkb_tlsig_empty(&r), 1);
        assert_eq!(pn_vkb_tlsig_full(&r), 0);
        assert_eq!(pn_vkb_tlsig_pop(&mut r, &mut e), 0);

        for round in 0..3u64 {
            for i in 0..PN_VKB_TLSIG_N {
                let sem = if (i & 1) != 0 { up } else { tl };
                let fence = (i + 1) as *mut c_void;
                let v = 1000 * round + i as u64;
                assert_eq!(pn_vkb_tlsig_push(&mut r, sem, v, fence), 1);
            }
            assert_eq!(pn_vkb_tlsig_full(&r), 1);
            assert_eq!(pn_vkb_tlsig_empty(&r), 0);
            assert_eq!(pn_vkb_tlsig_push(&mut r, tl, 1, ptr::null_mut()), 0);

            for i in 0..PN_VKB_TLSIG_N {
                assert_eq!(pn_vkb_tlsig_pop(&mut r, &mut e), 1);
                let sem = if (i & 1) != 0 { up } else { tl };
                let fence = (i + 1) as *mut c_void;
                let v = 1000 * round + i as u64;
                assert_eq!(e.v, v);
                assert_eq!(e.sem, sem);
                assert_eq!(e.fence, fence);
            }
            assert_eq!(pn_vkb_tlsig_empty(&r), 1);
            assert_eq!(pn_vkb_tlsig_full(&r), 0);
            assert_eq!(pn_vkb_tlsig_pop(&mut r, &mut e), 0);
        }
    }
}

#[test]
fn ring_index_wrap_across_u32_max() {
    let mut r = PnVkbTlsigRing {
        head: u32::MAX - 2,
        tail: u32::MAX - 2,
        ..PnVkbTlsigRing::default()
    };
    let sem = 0x1234usize as *mut c_void;
    let mut out = PnVkbTlsigEnt::default();

    // SAFETY: `r` and `out` are valid locals.
    unsafe {
        for i in 0..PN_VKB_TLSIG_N {
            assert_eq!(
                pn_vkb_tlsig_push(&mut r, sem, i as u64, (i + 10) as *mut c_void),
                1
            );
        }
        assert_eq!(pn_vkb_tlsig_full(&r), 1);
        assert_eq!(pn_vkb_tlsig_push(&mut r, sem, 999, ptr::null_mut()), 0);
        assert!(r.tail < r.head);

        for i in 0..PN_VKB_TLSIG_N {
            assert_eq!(pn_vkb_tlsig_pop(&mut r, &mut out), 1);
            assert_eq!(out.sem, sem);
            assert_eq!(out.v, i as u64);
            assert_eq!(out.fence, (i + 10) as *mut c_void);
        }
        assert_eq!(pn_vkb_tlsig_empty(&r), 1);
        assert_eq!(r.head, r.tail);
    }
}

#[test]
fn take_and_note_enforce_strict_monotonicity_per_timeline() {
    let mut r = PnVkbTlsigRing::default();
    let mut a = 0u8;
    let mut b = 0u8;
    let tl = (&raw mut a).cast::<c_void>();
    let up = (&raw mut b).cast::<c_void>();

    // SAFETY: `r` is a valid local.
    unsafe {
        assert_eq!(pn_vkb_tlsig_take(&mut r, tl, 5), 1);
        assert_eq!(pn_vkb_tlsig_take(&mut r, tl, 5), 0);
        assert_eq!(pn_vkb_tlsig_take(&mut r, tl, 4), 0);
        assert_eq!(pn_vkb_tlsig_take(&mut r, up, 1), 1);
        assert_eq!(pn_vkb_tlsig_take(&mut r, tl, 6), 1);

        pn_vkb_tlsig_note(&mut r, tl, 9);
        assert_eq!(pn_vkb_tlsig_take(&mut r, tl, 7), 0);
        assert_eq!(pn_vkb_tlsig_take(&mut r, tl, 9), 0);
        assert_eq!(pn_vkb_tlsig_take(&mut r, tl, 10), 1);
        assert_eq!(pn_vkb_tlsig_take(&mut r, up, 1), 0);
        assert_eq!(pn_vkb_tlsig_take(&mut r, up, 2), 1);
    }
}

#[test]
fn take_handles_zero_u64_max_and_seen_capacity() {
    let mut r = PnVkbTlsigRing::default();
    let sems: [*mut c_void; PN_VKB_TLSIG_SEMS + 1] =
        core::array::from_fn(|i| ((i + 1) * 0x100) as *mut c_void);

    // SAFETY: `r` is a valid local.
    unsafe {
        // First value of 0 is taken once and then suppressed.
        assert_eq!(pn_vkb_tlsig_take(&mut r, sems[0], 0), 1);
        assert_eq!(pn_vkb_tlsig_take(&mut r, sems[0], 0), 0);
        assert_eq!(pn_vkb_tlsig_take(&mut r, sems[0], u64::MAX), 1);
        assert_eq!(pn_vkb_tlsig_take(&mut r, sems[0], u64::MAX), 0);

        // Fill remaining tracked slots.
        for &sem in &sems[1..PN_VKB_TLSIG_SEMS] {
            assert_eq!(pn_vkb_tlsig_take(&mut r, sem, 42), 1);
            assert_eq!(pn_vkb_tlsig_take(&mut r, sem, 42), 0);
        }
        assert_eq!(r.nseen, PN_VKB_TLSIG_SEMS as i32);

        // Beyond PN_VKB_TLSIG_SEMS, extra semaphores are not stored and return 1.
        let extra = sems[PN_VKB_TLSIG_SEMS];
        assert_eq!(pn_vkb_tlsig_take(&mut r, extra, 10), 1);
        assert_eq!(pn_vkb_tlsig_take(&mut r, extra, 10), 1);
        assert_eq!(pn_vkb_tlsig_take(&mut r, extra, 5), 1);
        assert_eq!(r.nseen, PN_VKB_TLSIG_SEMS as i32);

        // Existing slots remain intact.
        assert_eq!(pn_vkb_tlsig_take(&mut r, sems[1], 41), 0);
        assert_eq!(pn_vkb_tlsig_take(&mut r, sems[1], 43), 1);

        // Note with a lower value does not regress last value.
        pn_vkb_tlsig_note(&mut r, sems[1], 10);
        assert_eq!(pn_vkb_tlsig_take(&mut r, sems[1], 43), 0);
        assert_eq!(pn_vkb_tlsig_take(&mut r, sems[1], 44), 1);
    }
}

#[test]
fn null_pointers_and_out_of_range_nseen_are_safe() {
    let mut r = PnVkbTlsigRing::default();
    let mut ent = PnVkbTlsigEnt::default();
    let sem = 0x200usize as *mut c_void;

    // SAFETY: Null pointers are explicitly handled by the C ABI contract.
    unsafe {
        assert_eq!(pn_vkb_tlsig_full(ptr::null()), 0);
        assert_eq!(pn_vkb_tlsig_empty(ptr::null()), 1);
        assert_eq!(
            pn_vkb_tlsig_push(ptr::null_mut(), sem, 1, ptr::null_mut()),
            0
        );
        assert_eq!(pn_vkb_tlsig_pop(ptr::null_mut(), &mut ent), 0);
        assert_eq!(pn_vkb_tlsig_pop(&mut r, ptr::null_mut()), 0);
        assert_eq!(pn_vkb_tlsig_take(ptr::null_mut(), sem, 1), 0);
        pn_vkb_tlsig_note(ptr::null_mut(), sem, 1);

        // Corrupt nseen values are clamped instead of indexing out of bounds.
        r.nseen = -3;
        assert_eq!(pn_vkb_tlsig_take(&mut r, sem, 7), 1);
        assert_eq!(r.nseen, 1);
        assert_eq!(pn_vkb_tlsig_take(&mut r, sem, 7), 0);

        r.nseen = (PN_VKB_TLSIG_SEMS as i32) + 10;
        assert_eq!(pn_vkb_tlsig_take(&mut r, sem, 6), 0);
        assert_eq!(pn_vkb_tlsig_take(&mut r, sem, 8), 1);
        assert_eq!(pn_vkb_tlsig_take(&mut r, 0x300usize as *mut c_void, 1), 1);
        assert_eq!(r.nseen, (PN_VKB_TLSIG_SEMS as i32) + 10);
    }
}
