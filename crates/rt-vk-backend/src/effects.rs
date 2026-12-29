// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the CPU does for a submission once the GPU has done it ([`PnVkbEffect`]), from its commit to its fence.
//!
//! A commit without a timeline signal keeps its effects here, in the order they were recorded. They go with the first
//! signal that covers its fence, so they land only after their GPU work.
//!
//! Render conditions the CPU decides look up the last report to an address here ([`pn_vkb_rc_find`]).

use crate::diag::PnVkbEffect;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::{
    AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Fast inline FxHash for `u64` report addresses (no extra crate dependency).
const FX_K: u64 = 0x517cc1b727220a95;

#[derive(Default)]
struct FxHasher(u64);

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        let mut h = self.0;
        h ^= h >> 32;
        h
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ u64::from(b)).wrapping_mul(FX_K);
        }
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(FX_K);
    }
}

type ReportMap = HashMap<u64, PnVkbRcEntry, BuildHasherDefault<FxHasher>>;
type OqReportMap = HashMap<u64, PnVkbOqReport, BuildHasherDefault<FxHasher>>;

/// Occlusion query metadata captured when a counted `SAMPLES_PASSED` report is recorded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PnVkbOqReport {
    pub sub: u64,
    pub q0: u64,
    pub nq: u32,
    pub lost: u32,
    pub fresh: bool,
}

/// Commits that may wait for a signal; the queue scheduler keeps it to fewer (`vka_qsched.h` `QS_DEFER_MAX`).
const COMMITS: usize = 64;

struct Kept {
    fence: u64,
    effects: Vec<PnVkbEffect>,
}

static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

fn kept() -> MutexGuard<'static, Vec<Kept>> {
    KEPT.lock().unwrap_or_else(PoisonError::into_inner)
}

fn keep_owned(kept: &mut Vec<Kept>, fence: u64, effects: Vec<PnVkbEffect>) -> bool {
    if effects.is_empty() {
        return true;
    }
    let room = kept.len() < COMMITS;
    if room {
        kept.push(Kept { fence, effects });
    }
    room
}

#[cfg(test)]
fn keep(kept: &mut Vec<Kept>, fence: u64, effects: &[PnVkbEffect]) -> bool {
    keep_owned(kept, fence, effects.to_vec())
}

fn due(kept: &[Kept], signal: u64) -> usize {
    let covered = kept.iter().filter(|k| k.fence <= signal);
    covered.map(|k| k.effects.len()).sum()
}

fn take(kept: &mut Vec<Kept>, signal: u64) -> Vec<PnVkbEffect> {
    let mut all = Vec::with_capacity(due(kept, signal));
    kept.retain(|k| {
        let covered = k.fence <= signal;
        if covered {
            all.extend_from_slice(&k.effects);
        }
        !covered
    });
    all
}

/// The effects a commit with `fence` hands over: with a `signal` its `own` behind those that waited for one, without (0)
/// none, for its own wait here now. None: there is no room for them.
pub(crate) fn carry(fence: u64, signal: u64, own: Vec<PnVkbEffect>) -> Option<Vec<PnVkbEffect>> {
    let mut kept = kept();
    if signal == 0 {
        return keep_owned(&mut kept, fence, own).then(Vec::new);
    }
    if due(&kept, signal) == 0 {
        return Some(own);
    }
    let mut all = take(&mut kept, signal);
    all.extend(own);
    Some(all)
}

/// What a report writes: a timestamp, a counter as a constant, or the samples a query counted.
pub const PN_VKB_RC_TIMESTAMP: u32 = 1;
pub const PN_VKB_RC_CONSTANT: u32 = 2;
pub const PN_VKB_RC_COUNTED: u32 = 3;

/// The last report recorded to an address: its submission by number, and what it writes (`PN_VKB_RC_*`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbRcEntry {
    pub sub: u64,
    pub kind: u32,
}

/// Addresses kept at most: a condition on a report at one past them reads memory.
const REPORTS: usize = 1 << 20;
/// Direct-mapped front cache size: 1024 entries keeps `cache` at 24 KiB inside a mobile L1d.
const RC_CACHE_SIZE: usize = 1024;

#[derive(Clone, Copy, Default)]
struct RcCacheSlot {
    addr: u64,
    entry: PnVkbRcEntry,
}

#[derive(Clone, Copy, Default)]
struct OqCacheSlot {
    addr: u64,
    report: PnVkbOqReport,
}

#[inline]
fn rc_cache_slot(addr: u64) -> usize {
    // NVN counter reports are 16-byte aligned; fold upper bits to avoid pool-stride aliasing.
    ((addr >> 4) ^ (addr >> 16)) as usize & (RC_CACHE_SIZE - 1)
}

struct ReportState {
    map: ReportMap,
    cache: [RcCacheSlot; RC_CACHE_SIZE],
    staged_oq: Option<(u64, u64, u32, u32, bool)>,
    oq_cache: [OqCacheSlot; RC_CACHE_SIZE],
    oq_map: OqReportMap,
}

impl Default for ReportState {
    fn default() -> Self {
        Self {
            map: ReportMap::default(),
            cache: [RcCacheSlot::default(); RC_CACHE_SIZE],
            staged_oq: None,
            oq_cache: [OqCacheSlot::default(); RC_CACHE_SIZE],
            oq_map: OqReportMap::default(),
        }
    }
}

impl ReportState {
    #[cfg(test)]
    fn clear(&mut self) {
        self.map.clear();
        self.cache.fill(RcCacheSlot::default());
        self.staged_oq = None;
        self.oq_cache.fill(OqCacheSlot::default());
        self.oq_map.clear();
    }

    #[inline]
    fn find_rc(&self, addr: u64) -> Option<PnVkbRcEntry> {
        if addr == 0 || self.map.is_empty() {
            return None;
        }
        let slot = self.cache[rc_cache_slot(addr)];
        if slot.addr == addr {
            return Some(slot.entry);
        }
        self.map.get(&addr).copied()
    }

    #[inline]
    fn find_oq(&self, addr: u64) -> Option<PnVkbOqReport> {
        if addr == 0 || self.oq_map.is_empty() {
            return None;
        }
        let slot = self.oq_cache[rc_cache_slot(addr)];
        if slot.addr == addr {
            return Some(slot.report);
        }
        self.oq_map.get(&addr).copied()
    }
}

#[inline]
pub(crate) fn rc_gpu_enabled() -> bool {
    static RC_GPU: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if let Some(&v) = RC_GPU.get() {
        return v;
    }
    let Some(h) = crate::exec::host() else {
        return false;
    };
    let v = h.cfg().is_some_and(|c| c.dev.rc_gpu);
    let _ = RC_GPU.set(v);
    v
}

fn stage_oq_report_inner(
    state: &mut ReportState,
    addr: u64,
    q0: u64,
    nq: u32,
    lost: u32,
    fresh: bool,
    rc_gpu: bool,
) {
    if addr == 0 || !rc_gpu {
        return;
    }
    state.staged_oq = Some((addr, q0, nq, lost, fresh));
}

/// Stages occlusion query metadata from `Counter::report` for the immediately following
/// `pn_vkb_rc_note` call on the same address.
pub(crate) fn stage_oq_report(addr: u64, q0: u64, nq: u32, lost: u32, fresh: bool) {
    if addr == 0 || !rc_gpu_enabled() {
        return;
    }
    reported(|state| stage_oq_report_inner(state, addr, q0, nq, lost, fresh, true));
}

/// Looks up the latest report entries for a condition pair `(addr_a, addr_b)` in a single
/// `REPORTED` access, plus occlusion query metadata only when `with_oq` is true and the entry is
/// `PN_VKB_RC_COUNTED`.
pub(crate) fn find_rc_pair(
    addr_a: u64,
    addr_b: u64,
    with_oq: bool,
) -> ([Option<PnVkbRcEntry>; 2], [Option<PnVkbOqReport>; 2]) {
    reported(|state| {
        let ea = state.find_rc(addr_a);
        let eb = state.find_rc(addr_b);
        let qa = if with_oq && ea.is_some_and(|e| e.kind == PN_VKB_RC_COUNTED) {
            state.find_oq(addr_a)
        } else {
            None
        };
        let qb = if with_oq && eb.is_some_and(|e| e.kind == PN_VKB_RC_COUNTED) {
            state.find_oq(addr_b)
        } else {
            None
        };
        ([ea, eb], [qa, qb])
    })
}

fn update_oq_map(
    oq_cache: &mut [OqCacheSlot; RC_CACHE_SIZE],
    oq_map: &mut OqReportMap,
    addr: u64,
    sub: u64,
    staged: Option<(u64, u32, u32, bool)>,
) {
    let slot_idx = rc_cache_slot(addr);
    if let Some((q0, nq, lost, fresh)) = staged {
        let report = PnVkbOqReport {
            sub,
            q0,
            nq,
            lost,
            fresh,
        };
        let full = oq_map.len() >= REPORTS;
        let stored = match oq_map.entry(addr) {
            Entry::Occupied(mut e) => {
                e.insert(report);
                true
            }
            Entry::Vacant(e) if !full => {
                e.insert(report);
                true
            }
            Entry::Vacant(_) => false,
        };
        if stored {
            oq_cache[slot_idx] = OqCacheSlot { addr, report };
        }
    } else if !oq_map.is_empty() {
        if oq_cache[slot_idx].addr == addr {
            oq_cache[slot_idx].addr = 0;
        }
        oq_map.remove(&addr);
    }
}

fn rc_note_inner(state: &mut ReportState, addr: u64, sub: u64, kind: u32, rc_gpu: bool) -> bool {
    if addr == 0 {
        return true;
    }
    let entry = PnVkbRcEntry { sub, kind };
    let staged = if rc_gpu || state.staged_oq.is_some() {
        state.staged_oq.take()
    } else {
        None
    };
    let oq_update = (rc_gpu && kind == PN_VKB_RC_COUNTED)
        .then_some(staged)
        .flatten()
        .and_then(|(s_addr, q0, nq, lost, fresh)| {
            (s_addr == addr).then_some((q0, nq, lost, fresh))
        });
    let slot_idx = rc_cache_slot(addr);
    let slot = &mut state.cache[slot_idx];
    if slot.addr == addr && slot.entry == entry {
        // Invariant: an address is in `oq_map` only while its `map` entry has `kind == PN_VKB_RC_COUNTED`.
        if rc_gpu && kind == PN_VKB_RC_COUNTED && (oq_update.is_some() || !state.oq_map.is_empty())
        {
            update_oq_map(&mut state.oq_cache, &mut state.oq_map, addr, sub, oq_update);
        }
        return true;
    }
    let full = state.map.len() >= REPORTS;
    let (ok, prev_kind) = match state.map.entry(addr) {
        Entry::Occupied(mut e) => {
            let prev = e.get().kind;
            e.insert(entry);
            (true, Some(prev))
        }
        Entry::Vacant(e) if !full => {
            e.insert(entry);
            (true, None)
        }
        Entry::Vacant(_) => (false, None),
    };
    if ok {
        *slot = RcCacheSlot { addr, entry };
        if rc_gpu
            && (oq_update.is_some()
                || (prev_kind == Some(PN_VKB_RC_COUNTED) && !state.oq_map.is_empty()))
        {
            update_oq_map(&mut state.oq_cache, &mut state.oq_map, addr, sub, oq_update);
        }
    }
    ok
}

#[cfg(not(test))]
struct GlobalReport(std::cell::UnsafeCell<Option<Box<ReportState>>>);

// SAFETY: `pn_vkb_rc_note` and `pn_vkb_rc_find` are called only on the replay thread
// (`vka_exec.c` and `exec/conditions.rs`), matching `bind_reuse.rs`.
#[cfg(not(test))]
unsafe impl Sync for GlobalReport {}

#[cfg(not(test))]
static REPORTED: GlobalReport = GlobalReport(std::cell::UnsafeCell::new(None));

#[cfg(not(test))]
#[inline]
fn reported<T>(f: impl FnOnce(&mut ReportState) -> T) -> T {
    // SAFETY: replay-thread-only access (no re-entrant call inside `f`).
    let state = unsafe { &mut *REPORTED.0.get() };
    f(state.get_or_insert_default())
}

#[cfg(test)]
static REPORTED: Mutex<Option<Box<ReportState>>> = Mutex::new(None);

#[cfg(test)]
fn reported<T>(f: impl FnOnce(&mut ReportState) -> T) -> T {
    let mut state = REPORTED.lock().unwrap_or_else(PoisonError::into_inner);
    f(state.get_or_insert_default())
}

/// A report to `addr` is recorded in submission `sub`. False: too many addresses, it is not followed.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_rc_note(addr: u64, sub: u64, kind: u32) -> bool {
    if addr == 0 {
        return true;
    }
    let rc_gpu = rc_gpu_enabled();
    reported(|state| rc_note_inner(state, addr, sub, kind, rc_gpu))
}

/// Tear-free atomic slot for `(sub, fence)`. Single writer (`pn_vkb_rc_fence` on the replay thread).
struct FenceSlot {
    sub: AtomicU64,
    fence: AtomicU64,
}

impl FenceSlot {
    const fn new() -> Self {
        Self {
            sub: AtomicU64::new(0),
            fence: AtomicU64::new(0),
        }
    }
}

/// The fences of the latest submissions by number, as (number, fence).
static FENCES: [FenceSlot; 64] = [const { FenceSlot::new() }; 64];

/// Submission `sub` got its `fence`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_rc_fence(sub: u64, fence: u64) {
    let slot = &FENCES[sub as usize % 64];
    // Invalidate `sub` before updating `fence` so a concurrent reader cannot observe `(old_sub, new_fence)`.
    // The subsequent `Release` store to `fence` orders the invalidation before readers seeing `new_fence`.
    slot.sub.store(u64::MAX, Relaxed);
    slot.fence.store(fence, Release);
    slot.sub.store(sub, Release);
}

/// Whether submission `sub` has completed, with `done` the last fence that has: its reports are in memory. One that is 64 or
/// more submissions old has, for the replay reuses its few slots only then.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_rc_done(sub: u64, done: u64) -> bool {
    let slot = &FENCES[sub as usize % 64];
    loop {
        let s1 = slot.sub.load(Acquire);
        if s1 != sub {
            return true;
        }
        let fence = slot.fence.load(Acquire);
        let s2 = slot.sub.load(Acquire);
        if s1 == s2 {
            return fence <= done;
        }
    }
}

/// The last report to `addr`; false: none is known.
///
/// # Safety
///
/// `out` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_rc_find(addr: u64, out: *mut PnVkbRcEntry) -> bool {
    if addr == 0 {
        return false;
    }
    let found = reported(|state| state.find_rc(addr));
    if let Some(e) = found {
        // SAFETY: as documented.
        unsafe { *out = e };
    }
    found.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn effects(values: &[u32]) -> Vec<PnVkbEffect> {
        let one = |v: &u32| PnVkbEffect {
            v: *v,
            ..PnVkbEffect::default()
        };
        values.iter().map(one).collect()
    }

    #[test]
    fn effects_go_with_the_first_signal_that_covers_them_in_order() {
        let mut k = Vec::new();
        assert!(keep(&mut k, 1, &effects(&[1, 2])));
        assert!(keep(&mut k, 2, &[]), "an empty one takes no room");
        assert!(keep(&mut k, 3, &effects(&[3])));
        assert!(keep(&mut k, 5, &effects(&[4])));
        assert_eq!((k.len(), due(&k, 0), due(&k, 4)), (3, 0, 3));
        let values = |e: Vec<PnVkbEffect>| e.iter().map(|e| e.v).collect::<Vec<_>>();
        assert_eq!(values(take(&mut k, 4)), [1, 2, 3]);
        assert_eq!(values(take(&mut k, 4)), [0; 0]);
        assert_eq!(values(take(&mut k, 5)), [4]);
    }

    #[test]
    fn more_than_the_scheduler_ever_defers_is_refused() {
        let mut k = Vec::new();
        for fence in 0..COMMITS as u64 {
            assert!(keep(&mut k, fence, &effects(&[0])));
        }
        assert!(!keep(&mut k, 99, &effects(&[0])));
        assert_eq!(due(&k, 99), COMMITS);
    }

    #[test]
    fn the_last_report_to_an_address_decides_a_condition() {
        let find = |addr| {
            let mut e = PnVkbRcEntry::default();
            // SAFETY: a result of its own.
            unsafe { pn_vkb_rc_find(addr, &mut e) }.then_some((e.sub, e.kind))
        };
        assert!(pn_vkb_rc_note(0, 1, 1));
        assert_eq!((find(0), find(0x10)), (None, None));
        assert!(pn_vkb_rc_note(0x10, 1, 1) && pn_vkb_rc_note(0x20, 1, 2));
        assert!(pn_vkb_rc_note(0x10, 2, 3));
        assert_eq!((find(0x10), find(0x20)), (Some((2, 3)), Some((1, 2))));
    }

    #[test]
    fn a_submissions_reports_are_there_once_its_fence_is() {
        pn_vkb_rc_fence(5, 100);
        assert!(!pn_vkb_rc_done(5, 99) && pn_vkb_rc_done(5, 100));
        pn_vkb_rc_fence(5 + 64, 200);
        assert!(pn_vkb_rc_done(5, 0), "long done");
        assert!(!pn_vkb_rc_done(69, 199));
        assert!(pn_vkb_rc_done(69, 200));
    }

    #[test]
    fn fx_hasher_mixes_aligned_addresses() {
        let hash_one = |k: u64| {
            let mut h = FxHasher::default();
            h.write_u64(k);
            h.finish()
        };
        let mut low_buckets = std::collections::HashSet::new();
        for i in 0..64u64 {
            low_buckets.insert(hash_one(0x1000_0000 + i * 16) & 63);
        }
        assert!(
            low_buckets.len() >= 32,
            "expected well-mixed low bits, got {}",
            low_buckets.len()
        );
    }

    #[test]
    fn rc_fence_concurrent_reader_sees_no_torn_pairs() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_r = Arc::clone(&stop);
        let reader = std::thread::spawn(move || {
            let mut sub = 1000u64;
            while !stop_r.load(Relaxed) {
                // Every submission `s` written below has `fence = s * 10`.
                // `done = s * 10 - 1` must return false when `s` is live, or true once overwritten.
                let _ = pn_vkb_rc_done(sub, sub * 10 - 1);
                assert!(pn_vkb_rc_done(sub, sub * 10));
                sub += 1;
                if sub > 1255 {
                    sub = 1000;
                }
            }
        });
        for i in 0..4000u64 {
            let sub = 1000 + i;
            pn_vkb_rc_fence(sub, sub * 10);
        }
        stop.store(true, Relaxed);
        reader.join().expect("reader thread");
    }

    #[test]
    fn rc_front_cache_hits_overwrites_and_clears_together() {
        let mut state = ReportState::default();
        let addr = 0xdead_beef_1000u64;
        let slot = rc_cache_slot(addr);
        let e1 = PnVkbRcEntry { sub: 7, kind: 1 };
        let e2 = PnVkbRcEntry { sub: 8, kind: 3 };
        state.map.insert(addr, e1);
        state.cache[slot] = RcCacheSlot { addr, entry: e1 };
        assert_eq!(state.cache[slot].entry, e1);
        state.map.insert(addr, e2);
        state.cache[slot] = RcCacheSlot { addr, entry: e2 };
        assert_eq!(state.map.get(&addr), Some(&e2));
        state.clear();
        assert!(state.map.is_empty());
        assert_eq!(state.cache[slot].addr, 0);
        assert!(state.staged_oq.is_none());
        assert!(state.oq_map.is_empty());
    }

    #[test]
    fn oq_report_staging_and_same_sub_invalidation() {
        let mut state = ReportState::default();
        let addr = 0xfeed_face_2000u64;
        // When rc_gpu is disabled, staging and noting never populate oq_map or oq_cache.
        stage_oq_report_inner(&mut state, addr, 41, 1, 0, true, false);
        assert!(state.staged_oq.is_none());
        assert!(rc_note_inner(&mut state, addr, 8, PN_VKB_RC_COUNTED, false));
        assert!(state.oq_map.is_empty());
        assert_eq!(state.find_oq(addr), None);

        // When rc_gpu is enabled, direct-mapped cache and map stay in sync.
        stage_oq_report_inner(&mut state, addr, 42, 1, 0, true, true);
        assert!(rc_note_inner(&mut state, addr, 9, PN_VKB_RC_COUNTED, true));
        assert_eq!(
            state.find_oq(addr),
            Some(PnVkbOqReport {
                sub: 9,
                q0: 42,
                nq: 1,
                lost: 0,
                fresh: true,
            })
        );
        // Same-sub overwrite with a newer staged counted report updates despite cache hit.
        stage_oq_report_inner(&mut state, addr, 43, 1, 0, true, true);
        assert!(rc_note_inner(&mut state, addr, 9, PN_VKB_RC_COUNTED, true));
        assert_eq!(state.find_oq(addr).map(|r| r.q0), Some(43));
        // Collision on the same direct-mapped slot falls back to oq_map cleanly.
        let collide = addr + ((RC_CACHE_SIZE as u64) << 16);
        assert_eq!(rc_cache_slot(addr), rc_cache_slot(collide));
        stage_oq_report_inner(&mut state, collide, 99, 1, 0, true, true);
        assert!(rc_note_inner(
            &mut state,
            collide,
            9,
            PN_VKB_RC_COUNTED,
            true
        ));
        assert_eq!(state.find_oq(addr).map(|r| r.q0), Some(43));
        assert_eq!(state.find_oq(collide).map(|r| r.q0), Some(99));
        // Same-sub unstaged counted note invalidates even on cache hit.
        assert!(rc_note_inner(&mut state, addr, 9, PN_VKB_RC_COUNTED, true));
        assert_eq!(state.find_oq(addr), None);
        assert_eq!(state.find_oq(collide).map(|r| r.q0), Some(99));
        // Mismatched staged address is ignored and consumed.
        stage_oq_report_inner(&mut state, addr + 16, 44, 1, 0, true, true);
        assert!(rc_note_inner(&mut state, addr, 10, PN_VKB_RC_COUNTED, true));
        assert_eq!(state.find_oq(addr), None);
        // Non-counted report clears any previous entry.
        stage_oq_report_inner(&mut state, addr, 45, 1, 0, true, true);
        assert!(rc_note_inner(&mut state, addr, 11, PN_VKB_RC_COUNTED, true));
        assert!(state.find_oq(addr).is_some());
        assert!(rc_note_inner(
            &mut state,
            addr,
            12,
            PN_VKB_RC_TIMESTAMP,
            true
        ));
        assert_eq!(state.find_oq(addr), None);
        assert_eq!(state.oq_map.len(), 1);
        assert!(state.find_rc(addr).is_some());
        // Timestamp report on an address that was never counted leaves existing `oq_map` entries intact.
        let ts_addr = addr + 0x40;
        assert!(rc_note_inner(
            &mut state,
            ts_addr,
            13,
            PN_VKB_RC_TIMESTAMP,
            true
        ));
        assert!(rc_note_inner(
            &mut state,
            ts_addr,
            13,
            PN_VKB_RC_TIMESTAMP,
            true
        ));
        assert_eq!(state.oq_map.len(), 1);
        assert_eq!(state.find_oq(collide).map(|r| r.q0), Some(99));
        state.clear();
        assert!(state.oq_map.is_empty());
        assert_eq!(state.oq_cache[rc_cache_slot(collide)].addr, 0);
    }
}
