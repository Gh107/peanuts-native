// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Host-signalled timeline ring buffer and per-timeline monotonicity guard for
//! the Android Vulkan replay (`vka_dev.c`).

use core::ffi::c_void;
use core::ptr;

/// Maximum number of queued `(semaphore, value, fence)` entries in the ring.
pub const PN_HAL_TLSIG_N: usize = 256;

/// Maximum number of distinct timeline semaphores tracked for monotonicity.
pub const PN_HAL_TLSIG_SEMS: usize = 4;

/// One queued host-signalled timeline submission awaiting its fence.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnHalTlsigEnt {
    /// Opaque timeline semaphore handle.
    pub sem: *mut c_void,
    /// Timeline value to signal once `fence` completes.
    pub v: u64,
    /// Opaque fence handle signalled by the submission.
    pub fence: *mut c_void,
}

impl Default for PnHalTlsigEnt {
    fn default() -> Self {
        Self {
            sem: ptr::null_mut(),
            v: 0,
            fence: ptr::null_mut(),
        }
    }
}

/// Last value already signalled (or claimed) on a single timeline semaphore.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnHalTlsigSeen {
    /// Opaque timeline semaphore handle.
    pub sem: *mut c_void,
    /// Highest value recorded as signalled on `sem`.
    pub last: u64,
}

impl Default for PnHalTlsigSeen {
    fn default() -> Self {
        Self {
            sem: ptr::null_mut(),
            last: 0,
        }
    }
}

/// Fixed-size FIFO ring buffer and per-timeline monotonicity guard shared
/// between submitting threads (under the queue lock) and the signal thread.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnHalTlsigRing {
    /// Ring storage; `e[head % PN_HAL_TLSIG_N]` is oldest, `tail - head` entries live.
    pub e: [PnHalTlsigEnt; PN_HAL_TLSIG_N],
    /// Consumer index (wrapping modulo `2^32`).
    pub head: u32,
    /// Producer index (wrapping modulo `2^32`).
    pub tail: u32,
    /// Per-timeline last signalled value slots.
    pub seen: [PnHalTlsigSeen; PN_HAL_TLSIG_SEMS],
    /// Number of populated entries in `seen`.
    pub nseen: i32,
}

impl Default for PnHalTlsigRing {
    fn default() -> Self {
        Self {
            e: [PnHalTlsigEnt::default(); PN_HAL_TLSIG_N],
            head: 0,
            tail: 0,
            seen: [PnHalTlsigSeen::default(); PN_HAL_TLSIG_SEMS],
            nseen: 0,
        }
    }
}

/// Returns `1` if `r` holds [`PN_HAL_TLSIG_N`] or more entries, else `0`.
/// Returns `0` when `r` is null.
///
/// # Safety
/// `r` must be null or point to a readable [`PnHalTlsigRing`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_tlsig_full(r: *const PnHalTlsigRing) -> i32 {
    if r.is_null() {
        return 0;
    }
    // SAFETY: Caller guarantees `r` is valid for reads when non-null.
    let r = unsafe { &*r };
    i32::from(r.tail.wrapping_sub(r.head) >= PN_HAL_TLSIG_N as u32)
}

/// Returns `1` if `r` holds no entries (or is null), else `0`.
///
/// # Safety
/// `r` must be null or point to a readable [`PnHalTlsigRing`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_tlsig_empty(r: *const PnHalTlsigRing) -> i32 {
    if r.is_null() {
        return 1;
    }
    // SAFETY: Caller guarantees `r` is valid for reads when non-null.
    let r = unsafe { &*r };
    i32::from(r.tail == r.head)
}

/// Enqueues `(sem, v, fence)` in queue order. Returns `1` on success, `0` if
/// `r` is null or full.
///
/// # Safety
/// `r` must be null or point to a uniquely writable [`PnHalTlsigRing`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_tlsig_push(
    r: *mut PnHalTlsigRing,
    sem: *mut c_void,
    v: u64,
    fence: *mut c_void,
) -> i32 {
    if r.is_null() {
        return 0;
    }
    // SAFETY: Caller guarantees `r` is valid for exclusive writes when non-null.
    let r = unsafe { &mut *r };
    if r.tail.wrapping_sub(r.head) >= PN_HAL_TLSIG_N as u32 {
        return 0;
    }
    let idx = (r.tail as usize) % PN_HAL_TLSIG_N;
    r.e[idx] = PnHalTlsigEnt { sem, v, fence };
    r.tail = r.tail.wrapping_add(1);
    1
}

/// Dequeues the oldest entry into `out`. Returns `1` on success, `0` if `r` or
/// `out` is null or the ring is empty.
///
/// # Safety
/// `r` must be null or point to a uniquely writable [`PnHalTlsigRing`].
/// `out` must be null or point to a writable [`PnHalTlsigEnt`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_tlsig_pop(r: *mut PnHalTlsigRing, out: *mut PnHalTlsigEnt) -> i32 {
    if r.is_null() || out.is_null() {
        return 0;
    }
    // SAFETY: Caller guarantees `r` and `out` are valid for writes when non-null.
    let r = unsafe { &mut *r };
    if r.tail == r.head {
        return 0;
    }
    let idx = (r.head as usize) % PN_HAL_TLSIG_N;
    // SAFETY: `out` is non-null and valid for writes per contract.
    unsafe {
        out.write(r.e[idx]);
    }
    r.head = r.head.wrapping_add(1);
    1
}

/// Records `v` as the last value signalled on `sem` when strictly greater than
/// any value recorded previously for `sem`. Returns `1` if `v` should be
/// signalled now, `0` if `r` is null or an equal or higher value was already
/// recorded for `sem`.
///
/// When more than [`PN_HAL_TLSIG_SEMS`] distinct semaphores are seen, extra
/// semaphores are not stored and always return `1`.
///
/// # Safety
/// `r` must be null or point to a uniquely writable [`PnHalTlsigRing`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_tlsig_take(
    r: *mut PnHalTlsigRing,
    sem: *mut c_void,
    v: u64,
) -> i32 {
    if r.is_null() {
        return 0;
    }
    // SAFETY: Caller guarantees `r` is valid for exclusive writes when non-null.
    let r = unsafe { &mut *r };
    let n = r.nseen.clamp(0, PN_HAL_TLSIG_SEMS as i32) as usize;
    for slot in &mut r.seen[..n] {
        if slot.sem == sem {
            if v <= slot.last {
                return 0;
            }
            slot.last = v;
            return 1;
        }
    }
    if n < PN_HAL_TLSIG_SEMS {
        r.seen[n] = PnHalTlsigSeen { sem, last: v };
        r.nseen = (n + 1) as i32;
    }
    1
}

/// Notes that the host signalled `v` on `sem` directly (outside the ring, e.g.
/// for a failed submission) so later ring entries at or below `v` are skipped.
///
/// # Safety
/// `r` must be null or point to a uniquely writable [`PnHalTlsigRing`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_tlsig_note(r: *mut PnHalTlsigRing, sem: *mut c_void, v: u64) {
    // SAFETY: Same contract as `pn_hal_tlsig_take`.
    let _ = unsafe { pn_hal_tlsig_take(r, sem, v) };
}
