// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Submission storage moves from the producer to the replay worker exactly once.
//! No sync may be published until all handles and snapshots have a home.

use crate::syncs::{pn_nvn_sync_known, pn_nvn_sync_submitted};
use rt_ir::objects::PnNvnSync;
use rt_ir::{
    OP_CALL, OP_END, OP_FENCE_SYNC, OP_JUMP, OP_SIGNAL_EVENT, OP_WAIT_EVENT, OP_WAIT_SYNC,
    PWaitEvent,
};
use std::alloc::{Layout, alloc, dealloc, realloc};
use std::cell::{Cell, UnsafeCell};
use std::ffi::{c_int, c_void};
use std::mem::MaybeUninit;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

// A single allocation failure can be handled without blocking the producer on a
// parked submission that may itself need the producer to make progress.
struct Spare<T, const N: usize> {
    busy: AtomicBool,
    data: UnsafeCell<[MaybeUninit<T>; N]>,
}

// SAFETY: the lease is exclusive from successful acquire until the worker releases it.
unsafe impl<T, const N: usize> Sync for Spare<T, N> {}

impl<T: Copy, const N: usize> Spare<T, N> {
    const fn new() -> Self {
        Self {
            busy: AtomicBool::new(false),
            data: UnsafeCell::new([MaybeUninit::uninit(); N]),
        }
    }

    fn storage(&self) -> *mut T {
        self.data.get().cast()
    }

    // SAFETY: buf has exactly cap initialized items, if non-null. On failure
    // ownership, pointer and capacity are unchanged.
    unsafe fn grow(&self, buf: &mut *mut T, cap: &mut i32, hint: i32) -> bool {
        let Some(mut next) = cap.checked_mul(2).map(|n| n.max(8)) else {
            return false;
        };
        if *cap == 0 {
            // Never let a sizing hint prevent use of the emergency allocation.
            next = next.max(hint.min(N as i32));
        }
        let Ok(layout) = Layout::array::<T>(next as usize) else {
            return false;
        };
        let old = *buf;
        let leased = old == self.storage();
        // SAFETY: prior successful growth supplied the allocation and its layout.
        let mut new = unsafe {
            if inject_failure() {
                ptr::null_mut()
            } else if old.is_null() || leased {
                alloc(layout).cast::<T>()
            } else {
                realloc(
                    old.cast(),
                    Layout::array::<T>(*cap as usize).unwrap(),
                    layout.size(),
                )
                .cast()
            }
        };
        if new.is_null() {
            if next as usize > N || self.busy.swap(true, Ordering::Acquire) {
                return false;
            }
            new = self.storage();
            if !old.is_null() {
                // SAFETY: failed realloc leaves the old storage intact, and the spare is ours.
                unsafe {
                    ptr::copy_nonoverlapping(old, new, *cap as usize);
                    self.release(old, *cap);
                }
            }
            *cap = N as i32;
        } else {
            if leased {
                // SAFETY: the newly allocated block fits the spare's contents.
                unsafe {
                    ptr::copy_nonoverlapping(old, new, *cap as usize);
                    self.release(old, *cap);
                }
            }
            *cap = next;
        }
        *buf = new;
        true
    }

    unsafe fn release(&self, buf: *mut T, cap: i32) {
        if buf == self.storage() {
            self.busy.store(false, Ordering::Release);
        } else if !buf.is_null() {
            // SAFETY: exact allocation returned by grow, no outstanding users.
            unsafe { dealloc(buf.cast(), Layout::array::<T>(cap as usize).unwrap()) };
        }
    }
}

#[cfg(test)]
thread_local! { static FAIL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
fn inject_failure() -> bool {
    #[cfg(test)]
    return FAIL.with(|f| f.replace(false));
    #[cfg(not(test))]
    false
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct PnNvnJobWait {
    rec: *const u8,
    fence: u64,
}

// Keep the two most recent nonempty sizes per array. Alternating large and
// tiny jobs stay warm, but a burst stops inflating allocations after two uses.
#[derive(Clone, Copy)]
struct RecentSizes(i32, i32);

impl RecentSizes {
    fn hint(self) -> i32 {
        self.0.max(self.1)
    }

    fn record(self, count: i32) -> Self {
        if count == 0 {
            self
        } else {
            Self(count, self.0)
        }
    }
}

thread_local! {
    static LAST_HANDLES: Cell<RecentSizes> = const { Cell::new(RecentSizes(0, 0)) };
    static LAST_SYNCS: Cell<RecentSizes> = const { Cell::new(RecentSizes(0, 0)) };
}

static HANDLES: Spare<*const u8, 8192> = Spare::new();
static WAITS: Spare<PnNvnJobWait, 4096> = Spare::new();

/// Zero-initialized by the submitting thread. Moved, never shared or cloned.
#[repr(C)]
#[derive(Default)]
pub struct PnNvnJob {
    h: *mut *const u8,
    nh: i32,
    h_cap: i32,
    ws: *mut PnNvnJobWait,
    nws: i32,
    ws_cap: i32,
    failed: bool,
    first_seen: bool,
    w0kind: i32,
    w0word: usize,
    w0mode: u32,
    w0value: u32,
    w0fence: u64,
}

/// # Safety
/// Exclusive producer access to a live job. The command outlives replay.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_job_handle(j: &mut PnNvnJob, handle: *const u8) {
    // SAFETY: grow only sees a full buffer. Write only to a reserved slot.
    unsafe {
        if j.failed
            || (j.nh == j.h_cap && !HANDLES.grow(&mut j.h, &mut j.h_cap, LAST_HANDLES.get().hint()))
        {
            j.failed = true;
            return;
        }
        j.h.add(j.nh as usize).write(handle);
        j.nh += 1;
    }
}

/// Stage fence writes alongside waits so the publication pass need only visit
/// sync records, not walk all command lists a second time.
///
/// # Safety
/// The producer owns the job. The sync record stays live through publication.
unsafe fn stage_sync(j: &mut PnNvnJob, rec: *const u8, write: bool) {
    // SAFETY: as for handles. The fence field temporarily marks writes.
    unsafe {
        if j.failed
            || (j.nws == j.ws_cap && !WAITS.grow(&mut j.ws, &mut j.ws_cap, LAST_SYNCS.get().hint()))
        {
            j.failed = true;
            return;
        }
        j.ws.add(j.nws as usize).write(PnNvnJobWait {
            rec,
            fence: write.into(),
        });
        j.nws += 1;
    }
}

type PnNvnJobBad = unsafe extern "C" fn(record: *const c_void) -> c_int;

// Follow jumps and calls in replay order. A signal before the first wait
// prevents parking the whole job, since another queue may need that signal.
unsafe fn walk(j: &mut PnNvnJob, mut p: *const u8, depth: usize, bad: PnNvnJobBad) {
    while !j.failed {
        // SAFETY: the caller supplies valid command lists, including their targets.
        let header = unsafe { p.cast::<u64>().read_unaligned() };
        let (op, bytes) = (header as u32, (header >> 32) as usize);
        if op == OP_END || bytes < 8 || (op == OP_JUMP && bytes < 16) {
            return;
        }
        // SAFETY: payload reads below require the corresponding record size.
        unsafe {
            match op {
                OP_JUMP | OP_CALL if bytes >= 16 => {
                    let target = p.add(8).cast::<*const u8>().read_unaligned();
                    if bad(target.cast()) != 0 {
                        static SAID: AtomicBool = AtomicBool::new(false);
                        if !SAID.swap(true, Ordering::Relaxed) {
                            rt_config::log::log(format_args!(
                                "[RED] submit: invalid command target {target:p}"
                            ));
                        }
                        if op == OP_JUMP {
                            return;
                        }
                    } else if op == OP_JUMP {
                        p = target;
                        continue;
                    } else if depth < 16 {
                        walk(j, target, depth + 1, bad);
                    }
                }
                OP_FENCE_SYNC | OP_WAIT_SYNC if bytes >= 16 => {
                    stage_sync(j, p, op == OP_FENCE_SYNC);
                    if !j.first_seen && op == OP_WAIT_SYNC {
                        j.first_seen = true;
                        j.w0kind = 2;
                    }
                }
                OP_WAIT_EVENT if !j.first_seen && bytes >= 8 + size_of::<PWaitEvent>() => {
                    j.first_seen = true;
                    let w = p.add(8).cast::<PWaitEvent>().read_unaligned();
                    if w.val != 0 {
                        j.w0kind = 1;
                        j.w0word = w.val as usize;
                        j.w0mode = w.mode;
                        j.w0value = w.value;
                    }
                }
                OP_SIGNAL_EVENT => j.first_seen = true,
                _ => {}
            }
            p = p.add(bytes);
        }
    }
}

/// # Safety
/// Handles and their command lists are the game's and remain valid until
/// replay. The caller has filtered invalid handles and provides the same
/// validation for jump and call targets.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_job_prepare(
    j: &mut PnNvnJob,
    bad: PnNvnJobBad,
    waits: bool,
) -> bool {
    if !j.failed && waits {
        for i in 0..j.nh as usize {
            // SAFETY: the caller's contract.
            unsafe { walk(j, *j.h.add(i), 0, bad) };
            if j.failed {
                break;
            }
        }
    }
    !j.failed
}

/// # Safety
/// Called once after successful staging. Each record contains its sync pointer
/// after the 8-byte command header. The syncs belong to the submitting game.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_job_publish(j: &mut PnNvnJob, fence: u64) {
    if j.failed {
        return;
    }
    LAST_HANDLES.set(LAST_HANDLES.get().record(j.nh));
    LAST_SYNCS.set(LAST_SYNCS.get().record(j.nws));
    let mut kept = 0;
    for i in 0..j.nws as usize {
        // SAFETY: write cursor never passes the reader.
        unsafe {
            let mut w = *j.ws.add(i);
            let sync = w.rec.add(8).cast::<*mut PnNvnSync>().read_unaligned();
            if w.fence != 0 {
                pn_nvn_sync_submitted(sync, fence);
            } else {
                w.fence = pn_nvn_sync_known(sync);
                j.ws.add(kept).write(w);
                kept += 1;
            }
        }
    }
    j.nws = kept as i32;
    if j.w0kind == 2 {
        // SAFETY: this kind is set only by staging the first wait.
        j.w0fence = unsafe { (*j.ws).fence };
    }
}

/// # Safety
/// The unique owner has finished with both arrays, including parked work.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_job_release(j: &mut PnNvnJob) {
    // SAFETY: both capacities are the original allocations, irrespective of compaction.
    unsafe {
        HANDLES.release(j.h, j.h_cap);
        WAITS.release(j.ws, j.ws_cap);
    }
    *j = PnNvnJob::default();
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" fn valid(_: *const c_void) -> c_int {
        0
    }

    fn fail_next() {
        FAIL.with(|f| f.set(true));
    }

    const fn head(op: u32, len: u64) -> u64 {
        (len << 32) | op as u64
    }

    #[test]
    fn allocation_failures_preserve_commands_and_sync_order() {
        let mut sync = PnNvnSync {
            magic: PnNvnSync::MAGIC,
            fenced: PnNvnSync::SUBMISSION,
            fence: 3,
        };
        let s = (&raw mut sync) as u64;
        let inner = [
            head(OP_FENCE_SYNC, 16),
            s,
            head(OP_WAIT_SYNC, 16),
            s,
            head(OP_END, 8),
        ];
        let words = [
            head(OP_WAIT_SYNC, 16),
            s,
            head(OP_CALL, 16),
            inner.as_ptr() as u64,
            head(OP_END, 8),
        ];
        let h = words.as_ptr().cast();
        let mut j = PnNvnJob::default();
        let mut other = PnNvnJob::default();
        // SAFETY: all lists and their sync live until the jobs are released.
        unsafe {
            for _ in 0..8 {
                pn_nvn_job_handle(&mut j, h);
            }
            fail_next();
            pn_nvn_job_handle(&mut j, h);
            assert_eq!(j.nh, 9);
            assert_eq!(j.h, HANDLES.storage());
            assert_eq!(std::slice::from_raw_parts(j.h, 9), &[h; 9]);
            fail_next();
            assert!(pn_nvn_job_prepare(&mut j, valid, true));
            assert_eq!(j.ws, WAITS.storage());
            assert_eq!(sync.fence, 3);

            // Both reserves belong to the first job. A second job cannot
            // overwrite them or publish even a partial set of syncs.
            fail_next();
            pn_nvn_job_handle(&mut other, h);
            assert!(!pn_nvn_job_prepare(&mut other, valid, true));
            assert!(other.h.is_null());
            pn_nvn_job_release(&mut other);
            pn_nvn_job_handle(&mut other, h);
            for _ in 0..8 {
                stage_sync(&mut other, inner.as_ptr().cast(), true);
            }
            let old = other.ws;
            fail_next();
            assert!(!pn_nvn_job_prepare(&mut other, valid, true));
            assert_eq!((other.ws, other.ws_cap), (old, 8));
            pn_nvn_job_publish(&mut other, 7);
            assert_eq!(sync.fence, 3);
            pn_nvn_job_release(&mut other);

            pn_nvn_job_publish(&mut j, 9);
            assert_eq!(sync.fence, 9);
            assert_eq!((j.w0kind, j.w0fence, j.nws), (2, 3, 18));
            assert_eq!((*j.ws).fence, 3);
            for i in 1..18 {
                assert_eq!((*j.ws.add(i)).fence, 9);
            }
            pn_nvn_job_release(&mut j);

            fail_next();
            pn_nvn_job_handle(&mut j, h);
            fail_next();
            assert!(pn_nvn_job_prepare(&mut j, valid, true));
            pn_nvn_job_release(&mut j);
            assert!(!HANDLES.busy.load(Ordering::Acquire));
            assert!(!WAITS.busy.load(Ordering::Acquire));
        }
    }

    #[test]
    fn short_jump_ends_the_walk_and_repeated_jobs_start_warm() {
        let words = [head(OP_JUMP, 8), head(OP_WAIT_SYNC, 16), 0, head(OP_END, 8)];
        let mut job = PnNvnJob::default();
        // SAFETY: all records live through both submissions.
        unsafe {
            for _ in 0..1000 {
                pn_nvn_job_handle(&mut job, words.as_ptr().cast());
            }
            assert!(pn_nvn_job_prepare(&mut job, valid, true));
            assert_eq!(job.nws, 0);
            pn_nvn_job_publish(&mut job, 1);
            pn_nvn_job_release(&mut job);
            pn_nvn_job_handle(&mut job, words.as_ptr().cast());
            assert!(job.h_cap >= 1000);
            pn_nvn_job_release(&mut job);
        }
    }

    #[test]
    fn empty_and_tiny_jobs_preserve_both_hints_until_demand_drops() {
        let mut sync = PnNvnSync {
            magic: PnNvnSync::MAGIC,
            fenced: PnNvnSync::SUBMISSION,
            fence: 3,
        };
        let words = [
            head(OP_WAIT_SYNC, 16),
            (&raw mut sync) as u64,
            head(OP_END, 8),
        ];
        let mut j = PnNvnJob::default();
        // SAFETY: the command and sync outlive every job.
        unsafe {
            for (count, expected) in [(64, 64), (0, 0), (1, 64), (1, 64), (1, 8)] {
                for _ in 0..count {
                    pn_nvn_job_handle(&mut j, words.as_ptr().cast());
                }
                assert!(pn_nvn_job_prepare(&mut j, valid, true));
                assert_eq!((j.h_cap, j.ws_cap), (expected, expected));
                pn_nvn_job_publish(&mut j, 4);
                pn_nvn_job_release(&mut j);
            }
        }
    }

    #[test]
    fn growth_overflow_does_not_mutate_the_buffer() {
        let mut cap = i32::MAX;
        let mut p = ptr::null_mut();
        // SAFETY: no allocation is owned. Overflow rejects this size before access.
        assert!(!unsafe { HANDLES.grow(&mut p, &mut cap, 0) });
        assert!(p.is_null());
        assert_eq!(cap, i32::MAX);
    }
}
