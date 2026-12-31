// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! First-fit aligned extent allocator for image memory blocks (`imgmem_plan/allocator.rs`).
//!
//! Tracks free space as a sorted list of disjoint, non-touching `[start, start + len)` runs in
//! unit coordinates (256-byte units in `imgmem_plan/allocator.rs`). Allocations take exactly the units needed
//! at the first aligned slot that fits; frees binary-search the insertion point and coalesce with
//! adjacent left and right free extents.

/// Opaque sorted list of free extents `[start, start + len)` in units.
pub struct PnMemExtents {
    free: Vec<(u32, u32)>,
    units: u32,
    used: u32,
}

impl PnMemExtents {
    pub fn units(&self) -> u32 {
        self.units
    }

    pub fn used(&self) -> u32 {
        self.used
    }

    pub fn new(units: u32) -> Self {
        let mut free = Vec::with_capacity(16);
        if units > 0 {
            free.push((0, units));
        }
        Self {
            free,
            units,
            used: 0,
        }
    }

    pub fn alloc(&mut self, n: u32, align: u32) -> i64 {
        if n == 0 || align == 0 || !align.is_power_of_two() {
            return -1;
        }
        let n64 = u64::from(n);
        let mask = u64::from(align - 1);
        for i in 0..self.free.len() {
            let (ea, en) = self.free[i];
            let ea64 = u64::from(ea);
            let Some(end64) = ea64.checked_add(u64::from(en)) else {
                continue;
            };
            let s = (ea64 + mask) & !mask;
            let Some(s_end) = s.checked_add(n64) else {
                continue;
            };
            if s_end > end64 {
                continue;
            }
            let front = (s - ea64) as u32;
            let back = (end64 - s_end) as u32;
            match (front > 0, back > 0) {
                (true, true) => {
                    self.free[i] = (ea, front);
                    self.free.insert(i + 1, (s_end as u32, back));
                }
                (true, false) => self.free[i].1 = front,
                (false, true) => self.free[i] = (s_end as u32, back),
                (false, false) => {
                    self.free.remove(i);
                }
            }
            self.used += n;
            return s as i64;
        }
        -1
    }

    pub fn release(&mut self, a: u32, n: u32) -> i32 {
        if n == 0 || n > self.used {
            return -2;
        }
        let Some(a_end) = a.checked_add(n) else {
            return -2;
        };
        if a_end > self.units {
            return -2;
        }
        let lo = self.free.partition_point(|&(fa, _)| fa < a);
        if lo > 0 {
            let (pa, pn) = self.free[lo - 1];
            if u64::from(pa) + u64::from(pn) > u64::from(a) {
                return -2;
            }
        }
        if lo < self.free.len() && a_end > self.free[lo].0 {
            return -2;
        }
        let left = lo > 0
            && u64::from(self.free[lo - 1].0) + u64::from(self.free[lo - 1].1) == u64::from(a);
        let right = lo < self.free.len() && a_end == self.free[lo].0;
        match (left, right) {
            (true, true) => {
                let right_n = self.free[lo].1;
                self.free[lo - 1].1 += n + right_n;
                self.free.remove(lo);
            }
            (true, false) => self.free[lo - 1].1 += n,
            (false, true) => {
                self.free[lo].0 = a;
                self.free[lo].1 += n;
            }
            (false, false) => self.free.insert(lo, (a, n)),
        }
        self.used -= n;
        0
    }
}

/// Allocates a new free-extent list covering `[0, units)`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_ext_new(units: u32) -> *mut PnMemExtents {
    Box::into_raw(Box::new(PnMemExtents::new(units)))
}

/// Frees a list returned by [`pn_mem_ext_new`]. Null-safe.
///
/// # Safety
/// `l` must be null or a unique pointer previously returned by [`pn_mem_ext_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_ext_free(l: *mut PnMemExtents) {
    if !l.is_null() {
        // SAFETY: caller transfers unique ownership of a Box allocated by pn_mem_ext_new.
        unsafe { drop(Box::from_raw(l)) };
    }
}

/// Returns `true` if no units are allocated (or if `l` is null).
///
/// # Safety
/// `l` must be null or a valid pointer to a [`PnMemExtents`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_ext_empty(l: *const PnMemExtents) -> bool {
    // SAFETY: caller passes null or a valid reference.
    unsafe { l.as_ref() }.is_none_or(|e| e.used == 0)
}

/// Returns the number of allocated units (0 if `l` is null).
///
/// # Safety
/// `l` must be null or a valid pointer to a [`PnMemExtents`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_ext_used(l: *const PnMemExtents) -> u32 {
    // SAFETY: caller passes null or a valid reference.
    unsafe { l.as_ref() }.map_or(0, |e| e.used)
}

/// Returns the total unit capacity of the list (0 if `l` is null).
///
/// # Safety
/// `l` must be null or a valid pointer to a [`PnMemExtents`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_ext_units(l: *const PnMemExtents) -> u32 {
    // SAFETY: caller passes null or a valid reference.
    unsafe { l.as_ref() }.map_or(0, |e| e.units)
}

/// Returns the number of disjoint free extents (0 if `l` is null).
///
/// # Safety
/// `l` must be null or a valid pointer to a [`PnMemExtents`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_ext_nf(l: *const PnMemExtents) -> u32 {
    // SAFETY: caller passes null or a valid reference.
    unsafe { l.as_ref() }.map_or(0, |e| e.free.len() as u32)
}

/// Reads the `idx`-th free extent into `out_a` and `out_n`. Returns `false` if `l` is null or
/// `idx` is out of range.
///
/// # Safety
/// `l`, `out_a`, and `out_n` must be null or valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_ext_at(
    l: *const PnMemExtents,
    idx: u32,
    out_a: *mut u32,
    out_n: *mut u32,
) -> bool {
    // SAFETY: caller passes null or valid pointers.
    let Some(e) = (unsafe { l.as_ref() }) else {
        return false;
    };
    let Some(&(a, n)) = e.free.get(idx as usize) else {
        return false;
    };
    if let Some(oa) = unsafe { out_a.as_mut() } {
        *oa = a;
    }
    if let Some(on) = unsafe { out_n.as_mut() } {
        *on = n;
    }
    true
}

/// First-fit allocation of `n` units aligned to `align` (power of two).
/// Returns the starting unit, or `-1` on invalid arguments, null pointer, or no fit.
///
/// # Safety
/// `l` must be null or a valid exclusive pointer to a [`PnMemExtents`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_ext_alloc(l: *mut PnMemExtents, n: u32, align: u32) -> i64 {
    // SAFETY: caller passes null or a valid exclusive reference.
    let Some(e) = (unsafe { l.as_mut() }) else {
        return -1;
    };
    e.alloc(n, align)
}

/// Returns `n` units starting at `a` back to the free list, coalescing with adjacent extents.
/// Returns `0` on success, or `-2` on null pointer, overlap, invalid range, or `n > used`.
///
/// # Safety
/// `l` must be null or a valid exclusive pointer to a [`PnMemExtents`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_ext_release(l: *mut PnMemExtents, a: u32, n: u32) -> i32 {
    // SAFETY: caller passes null or a valid exclusive reference.
    let Some(e) = (unsafe { l.as_mut() }) else {
        return -2;
    };
    e.release(a, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ext_null_safety() {
        unsafe {
            pn_mem_ext_free(core::ptr::null_mut());
            assert!(pn_mem_ext_empty(core::ptr::null()));
            assert_eq!(pn_mem_ext_used(core::ptr::null()), 0);
            assert_eq!(pn_mem_ext_units(core::ptr::null()), 0);
            assert_eq!(pn_mem_ext_nf(core::ptr::null()), 0);
            assert!(!pn_mem_ext_at(
                core::ptr::null(),
                0,
                core::ptr::null_mut(),
                core::ptr::null_mut()
            ));
            assert_eq!(pn_mem_ext_alloc(core::ptr::null_mut(), 4, 1), -1);
            assert_eq!(pn_mem_ext_release(core::ptr::null_mut(), 0, 4), -2);
        }
    }

    #[test]
    fn ext_zero_units_and_bad_args() {
        unsafe {
            let l = pn_mem_ext_new(0);
            assert!(pn_mem_ext_empty(l));
            assert_eq!(pn_mem_ext_units(l), 0);
            assert_eq!(pn_mem_ext_nf(l), 0);
            assert_eq!(pn_mem_ext_alloc(l, 1, 1), -1);
            pn_mem_ext_free(l);

            let l = pn_mem_ext_new(64);
            assert_eq!(pn_mem_ext_alloc(l, 0, 1), -1);
            assert_eq!(pn_mem_ext_alloc(l, 4, 0), -1);
            assert_eq!(pn_mem_ext_alloc(l, 4, 3), -1);
            assert_eq!(pn_mem_ext_alloc(l, 4, 6), -1);
            assert_eq!(pn_mem_ext_alloc(l, 65, 1), -1);
            assert_eq!(pn_mem_ext_release(l, 0, 0), -2);
            assert_eq!(pn_mem_ext_release(l, 0, 1), -2);
            pn_mem_ext_free(l);
        }
    }

    #[test]
    fn ext_split_align_and_coalesce() {
        unsafe {
            let l = pn_mem_ext_new(64);
            assert_eq!(pn_mem_ext_units(l), 64);
            assert_eq!(pn_mem_ext_nf(l), 1);

            // Whole block fill and drain.
            assert_eq!(pn_mem_ext_alloc(l, 64, 1), 0);
            assert_eq!(pn_mem_ext_nf(l), 0);
            assert_eq!(pn_mem_ext_alloc(l, 1, 1), -1);
            assert_eq!(pn_mem_ext_release(l, 0, 64), 0);
            assert!(pn_mem_ext_empty(l));
            assert_eq!(pn_mem_ext_nf(l), 1);

            // Alignment leaves front and back fragments (split into two extents).
            assert_eq!(pn_mem_ext_alloc(l, 3, 1), 0);
            assert_eq!(pn_mem_ext_alloc(l, 8, 16), 16);
            assert_eq!(pn_mem_ext_nf(l), 2);
            assert_eq!(pn_mem_ext_used(l), 11);

            let (mut a, mut n) = (0, 0);
            assert!(pn_mem_ext_at(l, 0, &mut a, &mut n) && (a, n) == (3, 13));
            assert!(pn_mem_ext_at(l, 1, &mut a, &mut n) && (a, n) == (24, 40));
            assert!(!pn_mem_ext_at(l, 2, &mut a, &mut n));

            // Middle allocation that splits an extent with both front and back.
            assert_eq!(pn_mem_ext_alloc(l, 4, 8), 8);
            assert_eq!(pn_mem_ext_nf(l), 3);
            assert!(pn_mem_ext_at(l, 0, &mut a, &mut n) && (a, n) == (3, 5));
            assert!(pn_mem_ext_at(l, 1, &mut a, &mut n) && (a, n) == (12, 4));
            assert!(pn_mem_ext_at(l, 2, &mut a, &mut n) && (a, n) == (24, 40));

            // Coalesce left, right, and both.
            assert_eq!(pn_mem_ext_release(l, 16, 8), 0); // joins [12,16) and [24,64)
            assert_eq!(pn_mem_ext_nf(l), 2);
            assert!(pn_mem_ext_at(l, 1, &mut a, &mut n) && (a, n) == (12, 52));
            assert_eq!(pn_mem_ext_release(l, 0, 3), 0); // joins right [3,8)
            assert!(pn_mem_ext_at(l, 0, &mut a, &mut n) && (a, n) == (0, 8));
            assert_eq!(pn_mem_ext_release(l, 8, 4), 0); // joins both -> single [0,64)
            assert!(pn_mem_ext_empty(l));
            assert_eq!(pn_mem_ext_nf(l), 1);
            assert!(pn_mem_ext_at(l, 0, &mut a, &mut n) && (a, n) == (0, 64));
            pn_mem_ext_free(l);
        }
    }

    #[test]
    fn ext_double_free_and_overflow_rejection() {
        unsafe {
            let l = pn_mem_ext_new(32);
            assert_eq!(pn_mem_ext_alloc(l, 7, 1), 0);
            assert_eq!(pn_mem_ext_alloc(l, 9, 1), 7);
            assert_eq!(pn_mem_ext_alloc(l, 16, 16), 16);
            assert_eq!(pn_mem_ext_release(l, 7, 9), 0);
            assert_eq!(pn_mem_ext_release(l, 7, 9), -2);
            assert_eq!(pn_mem_ext_release(l, 8, 2), -2);
            assert_eq!(pn_mem_ext_release(l, 6, 3), -2);
            assert_eq!(pn_mem_ext_release(l, 15, 2), -2);
            assert_eq!(pn_mem_ext_release(l, u32::MAX - 1, 4), -2);
            assert_eq!(pn_mem_ext_release(l, 30, 4), -2);
            assert_eq!(pn_mem_ext_used(l), 23);

            assert_eq!(pn_mem_ext_release(l, 0, 7), 0);
            assert_eq!(pn_mem_ext_release(l, 16, 16), 0);
            assert!(pn_mem_ext_empty(l));
            assert_eq!(pn_mem_ext_nf(l), 1);
            pn_mem_ext_free(l);
        }
    }

    #[test]
    fn ext_large_u32_alignment_no_overflow() {
        unsafe {
            let l = pn_mem_ext_new(u32::MAX);
            assert_eq!(pn_mem_ext_alloc(l, 10, 1), 0);
            assert_eq!(pn_mem_ext_alloc(l, 10, 1 << 31), 1 << 31);
            assert_eq!(pn_mem_ext_alloc(l, 10, 1 << 31), -1);
            assert_eq!(pn_mem_ext_release(l, 1 << 31, 10), 0);
            assert_eq!(pn_mem_ext_release(l, 0, 10), 0);
            assert!(pn_mem_ext_empty(l));
            assert_eq!(pn_mem_ext_nf(l), 1);
            pn_mem_ext_free(l);
        }
    }
}
