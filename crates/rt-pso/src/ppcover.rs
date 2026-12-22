// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Pixel-input cover pair filtering for pipeline preparation (`vka_pso.c` `pcl_open`).
//!
//! Pair tables can include single-stage vertex shaders paired with cover pixel shaders whose
//! inputs cover all others for vertex output padding. A pixel shader is classified as a cover
//! shader when it is paired with at least `max(64, rows / 8)` vertex shaders. A row is dropped
//! only when its pixel shader is a cover shader and its vertex shader has no non-cover partner.
//! Used when `DM_VK_PSO_PREP_COVER=0`.

const ROW_BYTES: usize = 16;
const HALF_BYTES: usize = 8;
const MIN_ROWS: usize = 64;
const HASH_MULT: u64 = 0x9e37_79b9_7f4a_7c15;

/// Open-addressing hash table entry tracking a shader key, occurrence count, and flag.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PnPsoPpcoverEnt {
    pub k: u64,
    pub n: u32,
    pub flag: u32,
}

/// Reads an 8-byte big-endian shader key from row `row`, half `half` (`0` = vertex, `1` = pixel).
///
/// Returns `1` when the encoded bytes are all zero because `0` marks an empty table slot.
/// Panics if the requested half lies outside `pd`.
pub fn ppcover_key(pd: &[u8], row: usize, half: usize) -> u64 {
    let off = row * ROW_BYTES + half * HALF_BYTES;
    let mut k = 0u64;
    for &byte in &pd[off..off + HALF_BYTES] {
        k = (k << 8) | u64::from(byte);
    }
    if k != 0 { k } else { 1 }
}

/// Finds or inserts `key` in a power-of-two open-addressing table.
///
/// Returns `None` if `table` is empty, its length is not a power of two, or all slots are occupied
/// by distinct non-zero keys.
pub fn ppcover_slot(table: &mut [PnPsoPpcoverEnt], key: u64) -> Option<&mut PnPsoPpcoverEnt> {
    let cap = table.len();
    if cap == 0 || !cap.is_power_of_two() {
        return None;
    }
    let mask = cap - 1;
    let mut j = (key.wrapping_mul(HASH_MULT) >> 20) as usize & mask;
    for _ in 0..cap {
        let cur = table[j].k;
        if cur == 0 || cur == key {
            table[j].k = key;
            return Some(&mut table[j]);
        }
        j = (j + 1) & mask;
    }
    None
}

/// Compacts `pd` (16-byte rows of vertex key, pixel key) in place, preserving order.
///
/// Returns `(kept_rows, cover_pixel_shaders)`. Leaves `pd` unchanged when there are fewer than
/// 64 rows or if table allocation fails.
pub fn ppcover_drop_cover(pd: &mut [u8]) -> (usize, usize) {
    let rows = pd.len() / ROW_BYTES;
    if rows < MIN_ROWS {
        return (rows, 0);
    }
    let Some(min_cap) = rows.checked_mul(2) else {
        return (rows, 0);
    };
    let mut cap = 1usize;
    while cap < min_cap {
        let Some(next) = cap.checked_shl(1) else {
            return (rows, 0);
        };
        cap = next;
    }

    let mut ps: Vec<PnPsoPpcoverEnt> = Vec::new();
    let mut vs: Vec<PnPsoPpcoverEnt> = Vec::new();
    if ps.try_reserve_exact(cap).is_err() || vs.try_reserve_exact(cap).is_err() {
        return (rows, 0);
    }
    ps.resize(cap, PnPsoPpcoverEnt::default());
    vs.resize(cap, PnPsoPpcoverEnt::default());

    for i in 0..rows {
        let pk = ppcover_key(pd, i, 1);
        if let Some(ent) = ppcover_slot(&mut ps, pk) {
            ent.n = ent.n.wrapping_add(1);
        }
    }

    let thr = (rows / 8).max(MIN_ROWS);
    let mut ncover = 0usize;
    for ent in &mut ps {
        if ent.k != 0 && (ent.n as usize) >= thr {
            ent.flag = 1;
            ncover += 1;
        }
    }

    let mut kept = rows;
    if ncover != 0 {
        for i in 0..rows {
            let pk = ppcover_key(pd, i, 1);
            let is_cover = ppcover_slot(&mut ps, pk).is_some_and(|e| e.flag != 0);
            if !is_cover {
                let vk = ppcover_key(pd, i, 0);
                if let Some(ent) = ppcover_slot(&mut vs, vk) {
                    ent.flag = 1;
                }
            }
        }
        kept = 0;
        for i in 0..rows {
            let pk = ppcover_key(pd, i, 1);
            let vk = ppcover_key(pd, i, 0);
            let p_cover = ppcover_slot(&mut ps, pk).is_some_and(|e| e.flag != 0);
            let v_real = ppcover_slot(&mut vs, vk).is_some_and(|e| e.flag != 0);
            if p_cover && !v_real {
                continue;
            }
            if kept != i {
                let src = i * ROW_BYTES;
                let dst = kept * ROW_BYTES;
                pd.copy_within(src..src + ROW_BYTES, dst);
            }
            kept += 1;
        }
    }

    (kept, ncover)
}

/// C ABI of [`ppcover_key`].
///
/// Returns `0` when `pd` is null, `half` is not `0` or `1`, or the byte offset overflows.
///
/// # Safety
/// When `pd` is non-null, it must point to at least `16 * row + 8 * half + 8` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_ppcover_key(pd: *const u8, row: usize, half: i32) -> u64 {
    if pd.is_null() || !(half == 0 || half == 1) {
        return 0;
    }
    let half_idx = half as usize;
    let Some(end) = row
        .checked_mul(ROW_BYTES)
        .and_then(|o| o.checked_add(half_idx * HALF_BYTES))
        .and_then(|o| o.checked_add(HALF_BYTES))
    else {
        return 0;
    };
    let slice = unsafe { std::slice::from_raw_parts(pd, end) };
    ppcover_key(slice, row, half_idx)
}

/// C ABI of [`ppcover_slot`].
///
/// Returns null when `t` is null, `cap` is zero or not a power of two, or the table is full.
///
/// # Safety
/// When `t` is non-null, it must point to `cap` writable, initialized `PnPsoPpcoverEnt` entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_ppcover_slot(
    t: *mut PnPsoPpcoverEnt,
    cap: usize,
    key: u64,
) -> *mut PnPsoPpcoverEnt {
    if t.is_null() || cap == 0 || !cap.is_power_of_two() {
        return std::ptr::null_mut();
    }
    let table = unsafe { std::slice::from_raw_parts_mut(t, cap) };
    match ppcover_slot(table, key) {
        Some(ent) => ent as *mut PnPsoPpcoverEnt,
        None => std::ptr::null_mut(),
    }
}

/// C ABI of [`ppcover_drop_cover`].
///
/// Writes the number of detected cover pixel shaders to `*ncover` when non-null. Returns `rows`
/// unchanged when `pd` is null, `rows < 64`, `rows * 16` overflows, or allocation fails.
///
/// # Safety
/// When `pd` is non-null, it must point to at least `16 * rows` readable and writable bytes.
/// When `ncover` is non-null, it must point to a writable `usize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_ppcover_drop_cover(
    pd: *mut u8,
    rows: usize,
    ncover: *mut usize,
) -> usize {
    if !ncover.is_null() {
        unsafe { *ncover = 0 };
    }
    if pd.is_null() || rows < MIN_ROWS {
        return rows;
    }
    let Some(bytes) = rows.checked_mul(ROW_BYTES) else {
        return rows;
    };
    let slice = unsafe { std::slice::from_raw_parts_mut(pd, bytes) };
    let (kept, covers) = ppcover_drop_cover(slice);
    if !ncover.is_null() {
        unsafe { *ncover = covers };
    }
    kept
}
