// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What GPU work read or wrote of placed guest memory since the last full barrier, so the copy of
// deferred inline uniform updates (the replay's `ub_flush`) records the barrier before it only
// when earlier work touched the copied ranges. The replay keeps one `PnRgUbTracker` for the
// command buffer it records and calls the `pn_rg_ubtrk_*` functions on it.
//
// Ranges are kept merged up to 128; past that, or for access of unknown extent (dispatches,
// indirect draws, raw global memory), the tracker overflows and every copy gets its barrier.
// `mode` is `DM_VK_UB_PREBAR_ELIDE`: 0 always the barrier, 1 skip it when untouched with an
// automatic back-off (a window of 256 copies of which under a tenth could skip it turns skipping
// off for the next 4096), 2 skip it when untouched without the back-off.

/// The tracker's capacity of disjoint ranges.
const TRACKED: usize = 128;
/// Copies in a probe window, the back-off's length, and the share that keeps skipping on.
const WINDOW: u32 = 256;
const BACKOFF: u32 = 4096;

/// A range `lo..hi` of guest memory.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PnRgUbRange {
    pub lo: u64,
    pub hi: u64,
}

/// One deferred update as the replay queues it (`vka_ub_ent` in vka_ub_defer.h).
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct PnRgUbEntry {
    pub dst: u64,
    pub n: u64,
    pub cap: u64,
    pub data: *mut u8,
}

/// The replay's tracker for the command buffer it records (zeroed is a tracker of mode 0 that
/// tracks nothing; `pn_rg_ubtrk_set_mode` and `pn_rg_ubtrk_reset` start a submission).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PnRgUbTracker {
    pub e: [PnRgUbRange; 128],
    pub n: i32,
    pub overflow: bool,
    /// `DM_VK_UB_PREBAR_ELIDE` (`pn_rg_ubtrk_set_mode`).
    pub mode: i32,
    pub lo: u64,
    pub hi: u64,
    /// Copies that recorded no barrier before them.
    pub elided: u64,
    pub win_flushes: u32,
    pub win_elided: u32,
    pub backoff: u32,
}

impl PnRgUbTracker {
    fn ranges(&self) -> &[PnRgUbRange] {
        &self.e[..(self.n.clamp(0, TRACKED as i32) as usize)]
    }

    /// After a full barrier: nothing tracked (everything, while the back-off runs).
    fn reset(&mut self) {
        self.n = 0;
        self.overflow = self.mode == 1 && self.backoff > 0;
        self.lo = u64::MAX;
        self.hi = 0;
    }

    fn add(&mut self, addr: u64, size: u64) {
        if size == 0 {
            self.overflow = true;
            return;
        }
        if self.overflow {
            return;
        }
        let hi = addr.saturating_add(size);
        // A range beyond either end cannot join any tracked range.
        // Keep equality in the search: adjacent accesses share a slot.
        let outside = addr > self.hi || hi < self.lo;
        self.lo = self.lo.min(addr);
        self.hi = self.hi.max(hi);
        let n = self.ranges().len();
        let candidates = if outside { &[] } else { &self.e[..n] };
        if let Some(i) = candidates.iter().position(|r| r.lo <= hi && addr <= r.hi) {
            let mut merged = self.e[i];
            if addr >= merged.lo && hi <= merged.hi {
                return;
            }
            merged.lo = merged.lo.min(addr);
            merged.hi = merged.hi.max(hi);
            // Entries are disjoint and non-touching. A bridging write may
            // reach several later entries, but cannot reach an earlier one
            // without having matched it first. Order is immaterial.
            let mut j = i + 1;
            let mut end = n;
            while j < end {
                let r = self.e[j];
                if r.lo <= merged.hi && merged.lo <= r.hi {
                    merged.lo = merged.lo.min(r.lo);
                    merged.hi = merged.hi.max(r.hi);
                    end -= 1;
                    self.e[j] = self.e[end];
                } else {
                    j += 1;
                }
            }
            self.e[i] = merged;
            self.n = end as i32;
            return;
        }
        if n >= TRACKED {
            self.overflow = true;
            return;
        }
        self.e[n] = PnRgUbRange { lo: addr, hi };
        self.n += 1;
    }

    /// Does a queued update overlap what was tracked? (`q_lo..q_hi` bounds the queue.)
    fn overlaps(&self, q: &[PnRgUbEntry], q_lo: u64, q_hi: u64) -> bool {
        if self.overflow {
            return true;
        }
        if self.n <= 0 || q.is_empty() || q_hi <= self.lo || q_lo >= self.hi {
            return false;
        }
        q.iter().filter(|u| u.n != 0).any(|u| {
            let b = u.dst.saturating_add(u.n);
            self.ranges().iter().any(|r| r.lo < b && u.dst < r.hi)
        })
    }

    /// Would the copy record its barrier only because tracked work touched its ranges, so that
    /// a full barrier now (and a reset) lets it skip it? (No change.)
    fn reset_skips(&self, scoped: bool, q: &[PnRgUbEntry], q_lo: u64, q_hi: u64) -> bool {
        self.mode > 0
            && scoped
            && !(self.mode == 1 && self.backoff > 0)
            && self.overlaps(q, q_lo, q_hi)
    }

    /// The copy's decision: (record the barrier, the back-off just started).
    fn prebar(&mut self, scoped: bool, q: &[PnRgUbEntry], q_lo: u64, q_hi: u64) -> (bool, bool) {
        let mut need = true;
        let mut started = false;
        if self.mode > 0 && scoped {
            if self.mode == 1 && self.backoff > 0 {
                self.backoff -= 1;
            } else {
                need = self.overlaps(q, q_lo, q_hi);
                if self.mode == 1 {
                    self.win_flushes += 1;
                    self.win_elided += u32::from(!need);
                    if self.win_flushes >= WINDOW {
                        if self.win_elided * 10 < self.win_flushes {
                            self.backoff = BACKOFF;
                            self.overflow = true;
                            started = true;
                        }
                        self.win_flushes = 0;
                        self.win_elided = 0;
                    }
                }
            }
        }
        self.elided += u64::from(!need);
        (need, started)
    }
}

/// Runs `f` on the tracker at `t` (`R::default()` when null).
fn with<R: Default>(t: *mut PnRgUbTracker, f: impl FnOnce(&mut PnRgUbTracker) -> R) -> R {
    // SAFETY: the callers' contract: `t` null or a valid tracker no other call uses meanwhile.
    unsafe { t.as_mut() }.map_or_else(R::default, f)
}

/// The queue's entries at `q` (empty when null).
///
/// # Safety
/// `q` null or valid for `n` entries.
unsafe fn queue<'a>(q: *const PnRgUbEntry, n: u32) -> &'a [PnRgUbEntry] {
    if q.is_null() || n == 0 {
        &[]
    } else {
        // SAFETY: as this function's contract.
        unsafe { std::slice::from_raw_parts(q, n as usize) }
    }
}

/// After a full barrier of the command buffer the tracker follows.
///
/// # Safety
/// `t` null or a valid `PnRgUbTracker` no other call uses meanwhile (also for the functions
/// below).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_ubtrk_reset(t: *mut PnRgUbTracker) {
    with(t, |t| t.reset());
}

/// `DM_VK_UB_PREBAR_ELIDE` as a submission reads it (another mode than 1 drops the back-off).
///
/// # Safety
/// As `pn_rg_ubtrk_reset`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_ubtrk_set_mode(t: *mut PnRgUbTracker, mode: i32) {
    with(t, |t| {
        t.mode = mode;
        if mode != 1 {
            t.backoff = 0;
        }
    });
}

/// GPU work of unknown extent (dispatches, indirect draws, raw global memory, copies to buffers).
///
/// # Safety
/// As `pn_rg_ubtrk_reset`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_ubtrk_mark_all(t: *mut PnRgUbTracker) {
    with(t, |t| t.overflow = true);
}

/// GPU work reads or writes `addr..addr + size` (size 0: unknown extent).
///
/// # Safety
/// As `pn_rg_ubtrk_reset`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_ubtrk_add(t: *mut PnRgUbTracker, addr: u64, size: u64) {
    with(t, |t| t.add(addr, size));
}

/// Whether the copy of the queue `q` (`n` entries within `lo..hi`) would record its barrier only
/// because tracked work touched its ranges: a full barrier before it (the pass end's, rule B1)
/// and `pn_rg_ubtrk_reset` then let it skip the barrier. Changes nothing.
///
/// # Safety
/// As `pn_rg_ubtrk_reset`; `q` null or valid for `n` entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_ubtrk_reset_skips(
    t: *const PnRgUbTracker,
    scoped: bool,
    q: *const PnRgUbEntry,
    n: u32,
    lo: u64,
    hi: u64,
) -> bool {
    // SAFETY: as this function's contract.
    let q = unsafe { queue(q, n) };
    // SAFETY: as this function's contract.
    unsafe { t.as_ref() }.is_some_and(|t| t.reset_skips(scoped, q, lo, hi))
}

/// The copy of the queue `q` about to be recorded: bit 0, it records its barrier (also with no
/// tracker); bit 1, the back-off started (skipping was rare in the window just ended).
///
/// # Safety
/// As `pn_rg_ubtrk_reset_skips`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_ubtrk_prebar(
    t: *mut PnRgUbTracker,
    scoped: bool,
    q: *const PnRgUbEntry,
    n: u32,
    lo: u64,
    hi: u64,
) -> u32 {
    // SAFETY: as this function's contract.
    let q = unsafe { queue(q, n) };
    if t.is_null() {
        return 1;
    }
    let (need, started) = with(t, |t| t.prebar(scoped, q, lo, hi));
    u32::from(need) | u32::from(started) << 1
}

/// How far past `from` the deferred updates `q` reach (the largest end beyond it), at most 64 MiB:
/// the span an indirect indexed draw's index buffer is probed over (the replay's `ub_hazard`).
///
/// # Safety
/// `q` null or valid for `n` entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_ub_reach(q: *const PnRgUbEntry, n: u32, from: u64) -> u64 {
    // SAFETY: as this function's contract.
    let q = unsafe { queue(q, n) };
    q.iter()
        .filter(|u| u.n != 0)
        .map(|u| u.dst.wrapping_add(u.n))
        .filter(|&end| end > from)
        .map(|end| end - from)
        .max()
        .unwrap_or(0)
        .min(64 << 20)
}

const MAXWELL_UB_MAX: u64 = 65536;

/// Maxwell sizes constant buffers in 256-byte units, capped at Maxwell's 64 KiB maximum.
/// Keeps the zero-size fallback and respects smaller device limits.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_ub_bind_size(size: u64, limit: u64, round: bool) -> u64 {
    let cap = limit.min(MAXWELL_UB_MAX);
    let size = if size == 0 {
        cap
    } else if round {
        size.saturating_add(255) & !255
    } else {
        size
    };
    size.min(cap)
}

#[test]
fn uniform_range() {
    for (size, expected) in [
        (0, 65536),
        (1, 256),
        (64, 256),
        (256, 256),
        (257, 512),
        (u64::MAX, 65536),
    ] {
        assert_eq!(pn_rg_ub_bind_size(size, 65536, true), expected);
    }
    assert_eq!(pn_rg_ub_bind_size(64, 65536, false), 64);
    assert_eq!(pn_rg_ub_bind_size(270, 300, true), 300);
}

#[test]
fn uniform_range_caps_at_maxwell_64k_on_wide_driver_limit() {
    for limit in [128u64 << 20, u64::MAX] {
        assert_eq!(pn_rg_ub_bind_size(0, limit, true), 65536);
        assert_eq!(pn_rg_ub_bind_size(0, limit, false), 65536);
        assert_eq!(pn_rg_ub_bind_size(100_000, limit, true), 65536);
        assert_eq!(pn_rg_ub_bind_size(100_000, limit, false), 65536);
        assert_eq!(pn_rg_ub_bind_size(65536, limit, true), 65536);
        assert_eq!(pn_rg_ub_bind_size(257, limit, true), 512);
        assert_eq!(pn_rg_ub_bind_size(64, limit, false), 64);
    }
    assert_eq!(pn_rg_ub_bind_size(0, 32768, true), 32768);
    assert_eq!(pn_rg_ub_bind_size(65536, 32768, false), 32768);
    assert_eq!(pn_rg_ub_bind_size(270, 32768, true), 512);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracker(mode: i32) -> PnRgUbTracker {
        let mut t = PnRgUbTracker {
            e: [PnRgUbRange::default(); TRACKED],
            n: 0,
            overflow: false,
            mode,
            lo: 0,
            hi: 0,
            elided: 0,
            win_flushes: 0,
            win_elided: 0,
            backoff: 0,
        };
        t.reset();
        t
    }

    fn ent(dst: u64, n: u64) -> PnRgUbEntry {
        PnRgUbEntry {
            dst,
            n,
            cap: n,
            data: std::ptr::null_mut(),
        }
    }

    #[test]
    fn touching_either_outer_edge_still_merges_at_capacity() {
        let mut t = tracker(2);
        for i in (0..TRACKED as u64).rev() {
            t.add(i * 16 + 4, 8);
        }
        let end = TRACKED as u64 * 16;
        t.add(0, 4);
        t.add(end - 4, 4);
        assert!(!t.overflow);
        assert_eq!((t.lo, t.hi, t.n), (0, end, TRACKED as i32));
        assert!(t.overlaps(&[ent(0, 1)], 0, 1));
        assert!(t.overlaps(&[ent(end - 1, 1)], end - 1, end));
        assert!(!t.overlaps(&[ent(12, 8)], 12, 20));
    }

    #[test]
    fn bridging_a_full_table_releases_slots_and_keeps_exact_hazards() {
        let mut t = tracker(2);
        for i in (0..TRACKED as u64).rev() {
            t.add(i * 16, 4);
        }
        t.add(4, 16 * 125 - 4);
        assert_eq!(t.n, 3);
        t.add(4096, 4);
        assert!(!t.overflow);
        for addr in 0..=4100 {
            let hazard = addr < 2004
                || (2016..2020).contains(&addr)
                || (2032..2036).contains(&addr)
                || (4096..4100).contains(&addr);
            assert_eq!(
                t.overlaps(&[ent(addr, 1)], addr, addr + 1),
                hazard,
                "{addr}"
            );
        }
    }

    #[test]
    fn ranges_merge_and_overflow() {
        let mut t = tracker(1);
        t.add(0x100, 0x10);
        t.add(0x110, 0x10); // touches: one range
        t.add(0x400, 0x10);
        assert_eq!(
            t.ranges(),
            &[
                PnRgUbRange {
                    lo: 0x100,
                    hi: 0x120
                },
                PnRgUbRange {
                    lo: 0x400,
                    hi: 0x410
                }
            ]
        );
        assert!(t.overlaps(&[ent(0x118, 4)], 0x118, 0x11c));
        assert!(!t.overlaps(&[ent(0x120, 4)], 0x120, 0x124));
        assert!(!t.overlaps(&[ent(0x200, 0), ent(0x300, 8)], 0x200, 0x308));
        // a range of unknown extent, or too many
        t.add(0x900, 0);
        assert!(t.overflow && t.overlaps(&[ent(0x5000, 4)], 0x5000, 0x5004));
        let mut t = tracker(1);
        for i in 0..=TRACKED as u64 {
            t.add(i * 0x100, 0x10);
        }
        assert!(t.overflow);
    }

    #[test]
    fn the_copy_skips_its_barrier_when_untouched_and_backs_off_when_that_is_rare() {
        let q = [ent(0x1000, 0x40)];
        // mode 0: always; mode 2: by the tracker; scoped off: always
        let mut t = tracker(0);
        assert_eq!(t.prebar(true, &q, 0x1000, 0x1040), (true, false));
        let mut t = tracker(2);
        assert_eq!(t.prebar(true, &q, 0x1000, 0x1040), (false, false));
        assert_eq!(t.prebar(false, &q, 0x1000, 0x1040), (true, false));
        assert_eq!(t.elided, 1);
        // mode 1: a window where most copies need it starts the back-off
        let mut t = tracker(1);
        t.add(0x1000, 0x40);
        for i in 0..WINDOW {
            let (need, started) = t.prebar(true, &q, 0x1000, 0x1040);
            assert!(need);
            assert_eq!(started, i == WINDOW - 1);
        }
        assert_eq!((t.backoff, t.overflow), (BACKOFF, true));
        t.reset();
        assert!(t.overflow, "the back-off keeps everything tracked");
        // the copy records its barrier anyway: a reset would not let it skip
        assert!(!t.reset_skips(true, &[ent(0x9000, 4)], 0x9000, 0x9004));
        assert_eq!(
            t.prebar(true, &[ent(0x9000, 4)], 0x9000, 0x9004),
            (true, false)
        );
        assert_eq!(t.backoff, BACKOFF - 1);
        // another mode drops the back-off
        let mut t2 = t;
        unsafe { pn_rg_ubtrk_set_mode(&mut t2, 2) };
        assert_eq!(t2.backoff, 0);
    }

    #[test]
    fn the_queue_reaches_past_an_address_up_to_64_mib() {
        let q = [ent(0x1000, 0x100), ent(0x5000, 0x10), ent(0x9000, 0)];
        assert_eq!(
            unsafe { pn_rg_ub_reach(q.as_ptr(), 3, 0x1080) },
            0x5010 - 0x1080
        );
        assert_eq!(unsafe { pn_rg_ub_reach(q.as_ptr(), 3, 0x6000) }, 0);
        let far = [ent(0x1000, 1 << 30)];
        assert_eq!(unsafe { pn_rg_ub_reach(far.as_ptr(), 1, 0x1000) }, 64 << 20);
        assert_eq!(unsafe { pn_rg_ub_reach(std::ptr::null(), 0, 0) }, 0);
    }

    #[test]
    fn the_c_entry_points_reach_the_tracker() {
        let mut t = tracker(1);
        let q = [ent(0x100, 8)];
        unsafe { pn_rg_ubtrk_add(&mut t, 0x100, 8) };
        assert!(unsafe { pn_rg_ubtrk_reset_skips(&t, true, q.as_ptr(), 1, 0x100, 0x108) });
        assert!(!unsafe { pn_rg_ubtrk_reset_skips(&t, false, q.as_ptr(), 1, 0x100, 0x108) });
        assert_eq!(
            unsafe { pn_rg_ubtrk_prebar(&mut t, true, q.as_ptr(), 1, 0x100, 0x108) },
            1
        );
        unsafe { pn_rg_ubtrk_reset(&mut t) };
        assert_eq!(
            unsafe { pn_rg_ubtrk_prebar(&mut t, true, q.as_ptr(), 1, 0x100, 0x108) },
            0
        );
        unsafe { pn_rg_ubtrk_mark_all(&mut t) };
        assert!(t.overflow);
        assert_eq!(
            unsafe { pn_rg_ubtrk_prebar(std::ptr::null_mut(), true, q.as_ptr(), 1, 0, 0) },
            1,
            "no tracker: the barrier"
        );
        assert_eq!(size_of::<PnRgUbEntry>(), 32);
    }
}
