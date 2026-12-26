// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Fast 4-way unrolled 64-bit hash for shared texture edge pages.

/// Half-open byte ranges for a texture sharing dirty blocks with its neighbors.
#[repr(C)]
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PnTexEdgeRanges {
    /// Hash these partial blocks. With no whole block, hash the texture once.
    pub edges: [[usize; 2]; 2],
    /// Whole blocks tracked by the dirty bitmap.
    pub inner: [usize; 2],
}

/// Split a mapped texture at dirty block boundaries. Invalid ranges return
/// all zeros so the caller skips the edge optimization.
#[unsafe(no_mangle)]
pub extern "C" fn pn_tex_edge_ranges(start: usize, len: usize, block: usize) -> PnTexEdgeRanges {
    let Some(end) = start.checked_add(len) else {
        return PnTexEdgeRanges::default();
    };
    if !block.is_power_of_two() {
        return PnTexEdgeRanges::default();
    }
    let mask = block - 1;
    if let Some(first) = start.checked_add(mask).map(|n| n & !mask) {
        let last = end & !mask;
        if first < last {
            return PnTexEdgeRanges {
                edges: [[start, first], [last, end]],
                inner: [first, last],
            };
        }
    }
    PnTexEdgeRanges {
        edges: [[start, end], [0, 0]],
        inner: [0, 0],
    }
}

#[test]
fn shared_edges_and_whole_blocks_partition_the_texture() {
    assert_eq!(pn_tex_edge_ranges(1, 10, 0), PnTexEdgeRanges::default());
    assert_eq!(
        pn_tex_edge_ranges(usize::MAX, 1, 4096),
        PnTexEdgeRanges::default()
    );
    for block in [4096, 16384] {
        for offset in [0, 1, block - 1] {
            let start = block + offset;
            for len in [1, block - 1, block, block + 1, 3 * block] {
                let end = start + len;
                let ranges = pn_tex_edge_ranges(start, len, block);
                let first = if offset == 0 { block } else { 2 * block };
                let last = end / block * block;
                if first < last {
                    assert_eq!(ranges.inner, [first, last]);
                    assert_eq!(ranges.edges, [[start, first], [last, end]]);
                } else {
                    assert_eq!(ranges.inner, [0, 0]);
                    assert_eq!(ranges.edges, [[start, end], [0, 0]]);
                }
            }
        }
    }
}

const SEED: u64 = 0x9e37_79b9_7f4a_7c15;
const M0: u64 = 0x87c3_7b91_1142_53d5;
const M1: u64 = 0x4cf5_ad43_2745_937f;
const M2: u64 = 0xbf58_476d_1ce4_e5b9;
const M3: u64 = 0x94d0_49bb_1331_11eb;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Computes a deterministic 64-bit hash over `bytes` using four independent
/// 64-bit lanes (32 bytes per iteration) with 8-byte and 1-byte tails and a
/// splitmix64 final avalanche. Returns `0` for an empty slice.
pub fn edge_hash(bytes: &[u8]) -> u64 {
    let n = bytes.len();
    if n == 0 {
        return 0;
    }
    let len = n as u64;
    let mut h0 = SEED ^ len;
    let mut h1 = SEED.wrapping_add(M0) ^ len.rotate_left(17);
    let mut h2 = SEED.wrapping_add(M1) ^ len.rotate_left(31);
    let mut h3 = SEED.wrapping_add(M2) ^ len.rotate_left(47);

    let mut chunks32 = bytes.chunks_exact(32);
    for chunk in &mut chunks32 {
        let w0 = u64::from_le_bytes(chunk[0..8].try_into().unwrap());
        let w1 = u64::from_le_bytes(chunk[8..16].try_into().unwrap());
        let w2 = u64::from_le_bytes(chunk[16..24].try_into().unwrap());
        let w3 = u64::from_le_bytes(chunk[24..32].try_into().unwrap());
        h0 = (h0 ^ w0.wrapping_mul(M0)).rotate_left(31).wrapping_mul(M1);
        h1 = (h1 ^ w1.wrapping_mul(M1)).rotate_left(27).wrapping_mul(M2);
        h2 = (h2 ^ w2.wrapping_mul(M2)).rotate_left(33).wrapping_mul(M3);
        h3 = (h3 ^ w3.wrapping_mul(M3)).rotate_left(29).wrapping_mul(M0);
    }

    let mut h = h0 ^ h1.rotate_left(11) ^ h2.rotate_left(23) ^ h3.rotate_left(37);

    let mut chunks8 = chunks32.remainder().chunks_exact(8);
    for chunk in &mut chunks8 {
        let w = u64::from_le_bytes(chunk.try_into().unwrap());
        h ^= w.wrapping_mul(M0);
        h = h.rotate_left(31).wrapping_mul(M1);
    }

    for &b in chunks8.remainder() {
        h = (h ^ u64::from(b)).wrapping_mul(FNV_PRIME);
    }

    h ^= h >> 30;
    h = h.wrapping_mul(M2);
    h ^= h >> 27;
    h = h.wrapping_mul(M3);
    h ^ (h >> 31)
}

/// C ABI wrapper for [`edge_hash`].
///
/// Returns `0` when `ptr` is null or `len == 0` (matching the empty-edge check
/// in `vka_tex.c`).
///
/// # Safety
/// When `ptr` is non-null and `len > 0`, `[ptr, ptr + len)` must be valid for
/// reads.
#[unsafe(no_mangle)]
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub extern "C" fn pn_tex_edge_hash(ptr: *const u8, len: usize) -> u64 {
    if ptr.is_null() || len == 0 {
        return 0;
    }
    // SAFETY: caller guarantees `[ptr, ptr + len)` is readable when non-null and non-empty.
    let bytes = unsafe { core::slice::from_raw_parts(ptr, len) };
    edge_hash(bytes)
}
