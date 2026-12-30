// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Sparse page-by-page copy helpers for `vka_mem.c` `unplace()`.
//!
//! When a placed segment is given back to anonymous memory, zero pages are skipped so the
//! destination anonymous mapping stays uncommitted (zero RSS). On CPU-cached placed memory
//! (`cached == true`), each 4 KiB page is scanned directly with 4-way unrolled `u64` reads and
//! copied once into the destination on the first non-zero word, avoiding the 4 KiB stack bounce
//! buffer. On uncached memory (`cached == false`), each page is copied into a stack buffer with
//! `copy_nonoverlapping` (`memcpy`) and then OR-scanned in L1 to detect zero pages.

use crate::prot_runs::PnMemProtRun;
use core::ptr;

const PAGE_SIZE: usize = 4096;
const PAGE_WORDS: usize = PAGE_SIZE / 8;
const PROT_READ: i32 = 1;

#[inline]
fn mark_nz(nz_bits: &mut Option<&mut [u64]>, idx: usize) {
    if let Some(bm) = nz_bits.as_deref_mut()
        && let Some(word) = bm.get_mut(idx >> 6)
    {
        *word |= 1u64 << (idx & 63);
    }
}

/// Copies readable pages from `runs` (within a segment starting at `src_base`) into `dst`,
/// skipping all-zero pages.
///
/// If `nz_bits` is `Some`, bit `(page_addr - src_base) >> 12` is set for each non-zero page
/// copied. Returns the number of non-zero pages copied.
///
/// # Safety
/// - Every readable run `[r.lo, r.hi)` with `r.prot >= 0 && (r.prot & PROT_READ) != 0` must be
///   valid for reads, 4 KiB page-aligned, and have `r.lo >= src_base`.
/// - `dst` must be writable and large enough to hold offsets up to `max(r.hi) - src_base`, and
///   must not overlap any readable run.
pub unsafe fn copy_runs_sparse(
    src_base: u64,
    dst: *mut u8,
    runs: &[PnMemProtRun],
    cached: bool,
    mut nz_bits: Option<&mut [u64]>,
) -> u64 {
    let mut nz_cnt = 0u64;
    for r in runs {
        if r.prot < 0 || (r.prot & PROT_READ) == 0 || r.hi <= r.lo {
            continue;
        }
        let mut a = r.lo;
        while a + (PAGE_SIZE as u64) <= r.hi {
            let off = (a - src_base) as usize;
            let src_ptr = ptr::with_exposed_provenance::<u8>(a as usize);
            // SAFETY: caller guarantees readable run is mapped, page-aligned, and disjoint from dst.
            let dst_ptr = unsafe { dst.add(off) };
            let nonzero = if cached {
                let mut hit = false;
                let words = src_ptr.cast::<u64>();
                let mut j = 0usize;
                while j < PAGE_WORDS {
                    // SAFETY: `a` is page-aligned and `j + 3 < 512` stays within the 4 KiB page.
                    unsafe {
                        let w0 = words.add(j).read();
                        let w1 = words.add(j + 1).read();
                        let w2 = words.add(j + 2).read();
                        let w3 = words.add(j + 3).read();
                        if (w0 | w1 | w2 | w3) != 0 {
                            hit = true;
                            break;
                        }
                    }
                    j += 4;
                }
                if hit {
                    // SAFETY: 4 KiB page is readable and dst_ptr is writable and non-overlapping.
                    unsafe { ptr::copy_nonoverlapping(src_ptr, dst_ptr, PAGE_SIZE) };
                }
                hit
            } else {
                let mut pg = [0u64; PAGE_WORDS];
                // SAFETY: `src_ptr` is readable for PAGE_SIZE bytes and disjoint from stack buffer `pg`.
                unsafe {
                    ptr::copy_nonoverlapping(src_ptr, pg.as_mut_ptr().cast::<u8>(), PAGE_SIZE)
                };
                let mut or_acc = 0u64;
                let mut j = 0usize;
                while j < PAGE_WORDS {
                    or_acc |= pg[j] | pg[j + 1] | pg[j + 2] | pg[j + 3];
                    j += 4;
                }
                if or_acc != 0 {
                    // SAFETY: dst_ptr is writable for PAGE_SIZE bytes and disjoint from stack buffer `pg`.
                    unsafe {
                        ptr::copy_nonoverlapping(pg.as_ptr().cast::<u8>(), dst_ptr, PAGE_SIZE)
                    };
                    true
                } else {
                    false
                }
            };
            if nonzero {
                mark_nz(&mut nz_bits, off >> 12);
                nz_cnt = nz_cnt.saturating_add(1);
            }
            a += PAGE_SIZE as u64;
        }
    }
    nz_cnt
}

/// Copies only the non-zero pages recorded in `nz_bits` from `src` to `dst` on the fallback
/// path when `mremap` fails to move the staging anonymous mapping into place.
///
/// # Safety
/// - `src` and `dst` must be valid for `total_bytes` bytes (read and write respectively) and
///   non-overlapping.
pub unsafe fn copy_fallback_sparse(
    dst: *mut u8,
    src: *const u8,
    total_bytes: usize,
    nz_bits: Option<&[u64]>,
    nz_cnt: u64,
) {
    if nz_cnt == 0 || total_bytes == 0 || dst.is_null() || src.is_null() {
        return;
    }
    let npages = total_bytes >> 12;
    let Some(bm) = nz_bits else {
        // SAFETY: caller guarantees `src` and `dst` hold `total_bytes` non-overlapping bytes.
        unsafe { ptr::copy_nonoverlapping(src, dst, total_bytes) };
        return;
    };
    if nz_cnt >= npages as u64 {
        // SAFETY: caller guarantees `src` and `dst` hold `total_bytes` non-overlapping bytes.
        unsafe { ptr::copy_nonoverlapping(src, dst, total_bytes) };
        return;
    }
    for (w, &word) in bm.iter().enumerate() {
        let mut bits = word;
        while bits != 0 {
            let b = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            let off = ((w << 6) + b) << 12;
            if off.saturating_add(PAGE_SIZE) <= total_bytes {
                // SAFETY: bounds checked above against `total_bytes`.
                unsafe {
                    ptr::copy_nonoverlapping(src.add(off), dst.add(off), PAGE_SIZE);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aligned_buf(pages: usize, fill: u8) -> Vec<u64> {
        let words = pages * PAGE_WORDS;
        let fill_word = u64::from_ne_bytes([fill; 8]);
        vec![fill_word; words]
    }

    fn as_u8_slice(v: &[u64]) -> &[u8] {
        // SAFETY: `u64` slice is initialized and byte-readable.
        unsafe { core::slice::from_raw_parts(v.as_ptr().cast::<u8>(), v.len() * 8) }
    }

    fn as_u8_mut_ptr(v: &mut [u64]) -> *mut u8 {
        v.as_mut_ptr().cast::<u8>()
    }

    #[test]
    fn copy_runs_sparse_skips_zero_pages_and_preserves_bytes() {
        for cached in [true, false] {
            let mut src = aligned_buf(4, 0);
            let mut dst = aligned_buf(4, 0xAA);
            let base = src.as_ptr().expose_provenance() as u64;

            // Page 0: non-zero at byte offset 0.
            // Page 1: all zeros (must stay untouched at 0xAA in dst).
            // Page 2: non-zero at middle word.
            // Page 3: non-zero at last byte (offset 4095).
            src[0] = 0x1122_3344_5566_7788;
            src[2 * PAGE_WORDS + 255] = 0xDEAD_BEEF_CAFE_BABE;
            src[4 * PAGE_WORDS - 1] = 0x8000_0000_0000_0000;

            let runs = [PnMemProtRun {
                lo: base,
                hi: base + (4 * PAGE_SIZE) as u64,
                prot: PROT_READ,
            }];
            let mut bm = [0u64; 1];
            let count = unsafe {
                copy_runs_sparse(base, as_u8_mut_ptr(&mut dst), &runs, cached, Some(&mut bm))
            };
            assert_eq!(count, 3, "cached={cached}");
            assert_eq!(bm[0], 0b1101, "cached={cached}");
            assert_eq!(dst[0], src[0], "cached={cached}");
            assert!(
                as_u8_slice(&dst[PAGE_WORDS..2 * PAGE_WORDS])
                    .iter()
                    .all(|&b| b == 0xAA),
                "zero page must stay untouched, cached={cached}"
            );
            assert_eq!(
                dst[2 * PAGE_WORDS + 255],
                src[2 * PAGE_WORDS + 255],
                "cached={cached}"
            );
            assert_eq!(
                dst[4 * PAGE_WORDS - 1],
                src[4 * PAGE_WORDS - 1],
                "cached={cached}"
            );
        }
    }

    #[test]
    fn copy_runs_sparse_skips_unreadable_runs() {
        let mut src = aligned_buf(4, 0x55);
        let mut dst = aligned_buf(4, 0xAA);
        let base = src.as_ptr().expose_provenance() as u64;
        let runs = [
            PnMemProtRun {
                lo: base,
                hi: base + PAGE_SIZE as u64,
                prot: -1,
            },
            PnMemProtRun {
                lo: base + PAGE_SIZE as u64,
                hi: base + (2 * PAGE_SIZE) as u64,
                prot: 0,
            },
            PnMemProtRun {
                lo: base + (2 * PAGE_SIZE) as u64,
                hi: base + (3 * PAGE_SIZE) as u64,
                prot: PROT_READ | 2,
            },
            PnMemProtRun {
                lo: base + (3 * PAGE_SIZE) as u64,
                hi: base + (4 * PAGE_SIZE) as u64,
                prot: PROT_READ,
            },
        ];
        src[0] = 0x99;
        let mut bm = [0u64; 1];
        let count =
            unsafe { copy_runs_sparse(base, as_u8_mut_ptr(&mut dst), &runs, true, Some(&mut bm)) };
        assert_eq!(count, 2);
        assert_eq!(bm[0], 0b1100);
        assert!(
            as_u8_slice(&dst[..2 * PAGE_WORDS])
                .iter()
                .all(|&b| b == 0xAA)
        );
        assert!(
            as_u8_slice(&dst[2 * PAGE_WORDS..])
                .iter()
                .all(|&b| b == 0x55)
        );
    }

    #[test]
    fn copy_fallback_sparse_handles_sparse_full_null_and_zero() {
        let mut src = aligned_buf(4, 0);
        src[0] = 1;
        src[3 * PAGE_WORDS] = 3;

        // Zero count copies nothing.
        let mut dst = aligned_buf(4, 0xAA);
        unsafe {
            copy_fallback_sparse(
                as_u8_mut_ptr(&mut dst),
                src.as_ptr().cast::<u8>(),
                4 * PAGE_SIZE,
                Some(&[0b1001]),
                0,
            );
        }
        assert!(as_u8_slice(&dst).iter().all(|&b| b == 0xAA));

        // Sparse bitmap copies only pages 0 and 3.
        unsafe {
            copy_fallback_sparse(
                as_u8_mut_ptr(&mut dst),
                src.as_ptr().cast::<u8>(),
                4 * PAGE_SIZE,
                Some(&[0b1001]),
                2,
            );
        }
        assert_eq!(dst[0], 1);
        assert_eq!(dst[3 * PAGE_WORDS], 3);
        assert!(
            as_u8_slice(&dst[PAGE_WORDS..3 * PAGE_WORDS])
                .iter()
                .all(|&b| b == 0xAA)
        );

        // Full count copies all pages.
        let mut dst_full = aligned_buf(4, 0xBB);
        unsafe {
            copy_fallback_sparse(
                as_u8_mut_ptr(&mut dst_full),
                src.as_ptr().cast::<u8>(),
                4 * PAGE_SIZE,
                Some(&[0b1001]),
                4,
            );
        }
        assert_eq!(dst_full, src);

        // Null bitmap copies all pages.
        let mut dst_null = aligned_buf(4, 0xCC);
        unsafe {
            copy_fallback_sparse(
                as_u8_mut_ptr(&mut dst_null),
                src.as_ptr().cast::<u8>(),
                4 * PAGE_SIZE,
                None,
                2,
            );
        }
        assert_eq!(dst_null, src);
    }
}
