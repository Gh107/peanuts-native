// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Bounded interval-coalescing queue for deferred texture-pool address ranges.
//!
//! While `gmem_map` is inactive, texture-only pool address references are recorded here instead
//! of eagerly materializing GPU backing. Overlapping or touching intervals coalesce into a single
//! span; when `gmem_map` activates (or on overflow), callers drain the queued ranges outside any
//! placement lock.

/// Default maximum number of coalesced ranges retained before reporting overflow.
pub const PN_MEM_TEX_DEFER_CAP: usize = 512;

/// One half-open deferred guest address range `[lo, hi)`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnTexDeferRange {
    pub lo: u64,
    pub hi: u64,
}

/// Bounded coalescing set of half-open guest address intervals `[lo, hi)`.
#[derive(Clone, Debug)]
pub struct TexDefer {
    entries: Vec<PnTexDeferRange>,
    cap: usize,
}

impl Default for TexDefer {
    fn default() -> Self {
        Self::new()
    }
}

impl TexDefer {
    /// Creates a new queue with [`PN_MEM_TEX_DEFER_CAP`] capacity.
    pub fn new() -> Self {
        Self::with_cap(PN_MEM_TEX_DEFER_CAP)
    }

    /// Creates a new queue holding at most `cap` disjoint coalesced ranges.
    pub fn with_cap(cap: usize) -> Self {
        Self {
            entries: Vec::new(),
            cap,
        }
    }

    /// Number of coalesced ranges currently queued.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no ranges are queued.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Inserts `[lo, hi)`, coalescing with every overlapping or touching range already queued.
    ///
    /// Returns `true` if the range was absorbed or stored, or `false` on capacity overflow
    /// (leaving existing entries untouched so the caller can materialize `[lo, hi)` directly).
    /// Empty or inverted ranges (`hi <= lo`) are ignored and return `true`.
    pub fn push(&mut self, mut lo: u64, mut hi: u64) -> bool {
        if hi <= lo {
            return true;
        }
        let mut hit: Option<usize> = None;
        let mut i = 0;
        while i < self.entries.len() {
            let e = self.entries[i];
            if e.lo <= hi && lo <= e.hi {
                if e.lo < lo {
                    lo = e.lo;
                }
                if e.hi > hi {
                    hi = e.hi;
                }
                if hit.is_none() {
                    hit = Some(i);
                    i += 1;
                } else {
                    self.entries.swap_remove(i);
                }
            } else {
                i += 1;
            }
        }
        if let Some(idx) = hit {
            self.entries[idx] = PnTexDeferRange { lo, hi };
            true
        } else if self.entries.len() < self.cap {
            self.entries.push(PnTexDeferRange { lo, hi });
            true
        } else {
            false
        }
    }

    /// Drains up to `out.len()` ranges into `out`, returning how many were written.
    pub fn drain(&mut self, out: &mut [PnTexDeferRange]) -> usize {
        let k = self.entries.len().min(out.len());
        if k == 0 {
            return 0;
        }
        let start = self.entries.len() - k;
        out[..k].copy_from_slice(&self.entries[start..]);
        self.entries.truncate(start);
        k
    }

    /// Drops all queued ranges.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_overlapping_and_touching_intervals() {
        let mut q = TexDefer::with_cap(8);
        assert!(q.push(100, 200));
        assert!(q.push(200, 300)); // touching right
        assert!(q.push(50, 100)); // touching left
        assert_eq!(q.len(), 1);
        assert!(q.push(400, 500));
        assert_eq!(q.len(), 2);
        // Bridge both intervals into one.
        assert!(q.push(250, 420));
        assert_eq!(q.len(), 1);
        let mut out = [PnTexDeferRange::default(); 4];
        assert_eq!(q.drain(&mut out), 1);
        assert_eq!(out[0], PnTexDeferRange { lo: 50, hi: 500 });
        assert!(q.is_empty());
    }

    #[test]
    fn ignores_empty_and_inverted_ranges() {
        let mut q = TexDefer::with_cap(4);
        assert!(q.push(10, 10));
        assert!(q.push(20, 10));
        assert!(q.is_empty());
    }

    #[test]
    fn overflow_allows_merge_but_rejects_new_disjoint() {
        let mut q = TexDefer::with_cap(2);
        assert!(q.push(10, 20));
        assert!(q.push(100, 120));
        assert!(!q.push(300, 320));
        assert_eq!(q.len(), 2);
        // Merging into an existing range still succeeds at capacity.
        assert!(q.push(120, 140));
        assert_eq!(q.len(), 2);
        let mut out = [PnTexDeferRange::default(); 1];
        assert_eq!(q.drain(&mut out), 1);
        assert_eq!(out[0], PnTexDeferRange { lo: 100, hi: 140 });
        assert_eq!(q.drain(&mut out), 1);
        assert_eq!(out[0], PnTexDeferRange { lo: 10, hi: 20 });
        assert_eq!(q.drain(&mut out), 0);
    }

    #[test]
    fn clear_empties_queue() {
        let mut q = TexDefer::with_cap(4);
        assert!(q.push(0, 4096));
        assert!(q.push(8192, 12288));
        q.clear();
        assert!(q.is_empty());
        assert_eq!(q.len(), 0);
    }
}
