// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Tests for pixel-input cover pair filtering (ppcover).

use rt_pso::{
    PnPsoPpcoverEnt, pn_pso_ppcover_drop_cover, pn_pso_ppcover_key, pn_pso_ppcover_slot,
    ppcover_drop_cover, ppcover_key, ppcover_slot,
};

fn put(pd: &mut [u8], row: usize, v: u64, p: u64) {
    let off = row * 16;
    pd[off..off + 8].copy_from_slice(&v.to_be_bytes());
    pd[off + 8..off + 16].copy_from_slice(&p.to_be_bytes());
}

fn has(pd: &[u8], rows: usize, v: u64, p: u64) -> bool {
    (0..rows).any(|i| ppcover_key(pd, i, 0) == v && ppcover_key(pd, i, 1) == p)
}

#[test]
fn key_big_endian_and_zero_remapped_to_one() {
    let mut pd = [0u8; 32];
    put(&mut pd, 0, 0x0123_4567_89ab_cdef, 0);
    put(&mut pd, 1, 0, 0xC0FE);
    assert_eq!(ppcover_key(&pd, 0, 0), 0x0123_4567_89ab_cdef);
    assert_eq!(ppcover_key(&pd, 0, 1), 1);
    assert_eq!(ppcover_key(&pd, 1, 0), 1);
    assert_eq!(ppcover_key(&pd, 1, 1), 0xC0FE);

    // SAFETY: valid buffer and boundary checks.
    unsafe {
        assert_eq!(pn_pso_ppcover_key(pd.as_ptr(), 0, 0), 0x0123_4567_89ab_cdef);
        assert_eq!(pn_pso_ppcover_key(pd.as_ptr(), 0, 1), 1);
        assert_eq!(pn_pso_ppcover_key(std::ptr::null(), 0, 0), 0);
        assert_eq!(pn_pso_ppcover_key(pd.as_ptr(), 0, -1), 0);
        assert_eq!(pn_pso_ppcover_key(pd.as_ptr(), 0, 2), 0);
        assert_eq!(pn_pso_ppcover_key(pd.as_ptr(), usize::MAX, 0), 0);
    }
}

#[test]
fn slot_inserts_collides_and_handles_invalid_or_full_tables() {
    let mut table = vec![PnPsoPpcoverEnt::default(); 4];
    {
        let e = ppcover_slot(&mut table, 0x42).expect("slot");
        e.n = 3;
    }
    assert_eq!(ppcover_slot(&mut table, 0x42).expect("existing").n, 3);
    assert_eq!(ppcover_slot(&mut table, 0x43).expect("second").n, 0);
    assert_eq!(ppcover_slot(&mut table, 0x44).expect("third").n, 0);
    assert_eq!(ppcover_slot(&mut table, 0x45).expect("fourth").n, 0);
    assert!(ppcover_slot(&mut table, 0x46).is_none());

    let mut non_pow2 = vec![PnPsoPpcoverEnt::default(); 3];
    assert!(ppcover_slot(&mut non_pow2, 1).is_none());
    let mut empty: Vec<PnPsoPpcoverEnt> = Vec::new();
    assert!(ppcover_slot(&mut empty, 1).is_none());

    // SAFETY: valid table pointer and null/invalid-cap checks.
    unsafe {
        assert!(pn_pso_ppcover_slot(std::ptr::null_mut(), 4, 1).is_null());
        assert!(pn_pso_ppcover_slot(table.as_mut_ptr(), 0, 1).is_null());
        assert!(pn_pso_ppcover_slot(non_pow2.as_mut_ptr(), 3, 1).is_null());
        let ptr = pn_pso_ppcover_slot(table.as_mut_ptr(), table.len(), 0x42);
        assert!(!ptr.is_null());
        assert_eq!((*ptr).k, 0x42);
        assert_eq!((*ptr).n, 3);
        assert!(pn_pso_ppcover_slot(table.as_mut_ptr(), table.len(), 0x99).is_null());
    }
}

#[test]
fn drop_cover_only_one_and_two_covers() {
    let mut pd = vec![0u8; 16 * 500];
    for i in 0..500 {
        put(&mut pd, i, 0x1000 + i as u64, 0xC0FE);
    }
    assert_eq!(ppcover_drop_cover(&mut pd), (0, 1));

    let mut pd2 = vec![0u8; 16 * 600];
    for i in 0..300 {
        put(&mut pd2, 2 * i, 0x1000 + i as u64, 0xC0FE);
        put(&mut pd2, 2 * i + 1, 0x1000 + i as u64, 0xC0FF);
    }
    assert_eq!(ppcover_drop_cover(&mut pd2), (0, 2));
}

#[test]
fn drop_cover_mixed_preserves_real_pairs_and_shared_vertex_in_order() {
    let mut pd = vec![0u8; 16 * 601];
    let mut r = 0;
    for i in 0..200 {
        put(&mut pd, r, 0x2000 + i as u64, 0x9000 + (i % 40) as u64);
        r += 1;
    }
    for i in 0..400 {
        put(&mut pd, r, 0x5000 + i as u64, 0xC0FE);
        r += 1;
    }
    put(&mut pd, r, 0x2000, 0xC0FE);
    r += 1;
    assert_eq!(r, 601);

    let mut nc = 9usize;
    // SAFETY: pd holds 16 * r writable bytes and nc is writable.
    let n = unsafe { pn_pso_ppcover_drop_cover(pd.as_mut_ptr(), r, &mut nc) };
    assert_eq!((n, nc), (201, 1));
    assert!(has(&pd, n, 0x2000, 0x9000));
    assert!(has(&pd, n, 0x2000, 0xC0FE));
    assert!(has(&pd, n, 0x20c7, 0x9000 + 199 % 40));
    assert!(!has(&pd, n, 0x5000, 0xC0FE));
    assert_eq!(ppcover_key(&pd, 0, 0), 0x2000);
    assert_eq!(ppcover_key(&pd, 1, 0), 0x2001);
}

#[test]
fn drop_cover_threshold_short_null_and_zero_keys() {
    // 1000 rows over 50 pixel shaders (20 vertex shaders each; threshold is max(64, 125)).
    let mut pd = vec![0u8; 16 * 1000];
    for i in 0..1000 {
        put(&mut pd, i, 0x3000 + i as u64, 0x7000 + (i % 50) as u64);
    }
    assert_eq!(ppcover_drop_cover(&mut pd), (1000, 0));

    // Exact threshold boundary: 64 rows with a single pixel shader drops all 64.
    let mut exact = vec![0u8; 16 * 64];
    for i in 0..64 {
        put(&mut exact, i, 0x4000 + i as u64, 0xC0FE);
    }
    assert_eq!(ppcover_drop_cover(&mut exact), (0, 1));

    // Under 64 rows: unchanged.
    let mut short = vec![0u8; 16 * 63];
    for i in 0..63 {
        put(&mut short, i, 0x4000 + i as u64, 0xC0FE);
    }
    assert_eq!(ppcover_drop_cover(&mut short), (63, 0));

    // Zero pixel keys still map to slot key 1 and are counted as a cover.
    let mut zeros = vec![0u8; 16 * 100];
    for i in 0..100 {
        put(&mut zeros, i, i as u64, 0);
    }
    assert_eq!(ppcover_drop_cover(&mut zeros), (0, 1));

    // SAFETY: null pd and null ncover are handled explicitly.
    unsafe {
        let mut nc = 7usize;
        assert_eq!(
            pn_pso_ppcover_drop_cover(std::ptr::null_mut(), 100, &mut nc),
            100
        );
        assert_eq!(nc, 0);
        assert_eq!(
            pn_pso_ppcover_drop_cover(std::ptr::null_mut(), 100, std::ptr::null_mut()),
            100
        );
        let mut z2 = vec![0u8; 16 * 100];
        for i in 0..100 {
            put(&mut z2, i, i as u64, 0);
        }
        assert_eq!(
            pn_pso_ppcover_drop_cover(z2.as_mut_ptr(), 100, std::ptr::null_mut()),
            0
        );
    }
}
