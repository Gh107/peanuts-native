// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the game's start waits for behind "Preparing shaders": first the pipelines made ahead ([`super::prewarm`]), then the
//! preparing step's shader parts ([`super::prepare`]), with the progress the launcher shows and its Play anyway.
//!
//! The threads that make the list may go on in the background while the preparing step runs. That step drops the shader
//! modules it made, which no build may use meanwhile: it holds those threads back ([`BUILDS`]).

use super::prewarm;
use std::collections::VecDeque;
use std::ffi::c_int;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::*};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Rich startup prewarm status snapshot exposed to the launcher UI.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbStartStatus {
    /// 0 = idle, 1 = Tier 1 (essential/seed), 2 = Tier 2 (optional full shader library).
    pub stage: u32,
    /// 0 = not yet, 1 = Tier 1 milestone reached (voluntary "Ready to play" available).
    pub ready_to_play: u32,
    pub done: u32,
    pub total: u32,
    /// Rolling rate ETA in seconds, 0 when unknown.
    pub eta_s: u32,
    pub threads: u32,
    pub dedup_saved: u32,
    pub tier1_done: u32,
    pub tier1_total: u32,
}

/// How many the start waits for: -1 it is not decided yet, 0 for none (any more).
static TOTAL: AtomicI32 = AtomicI32::new(-1);
static DONE: AtomicU32 = AtomicU32::new(0);
/// The list's records count as progress: while the start waits for them. The preparing step counts its own after that.
static COUNTING: AtomicBool = AtomicBool::new(false);
/// The preparing step is due or runs.
static PREPARING: AtomicBool = AtomicBool::new(false);
/// Current startup stage: 0 = idle, 1 = Tier 1 (essential/seed), 2 = Tier 2 (optional full shader library).
static STAGE: AtomicU32 = AtomicU32::new(0);
/// 1 once Tier 1 has completed (voluntary "Ready to play"). Preserved across Phase 1 -> Phase 2.
static READY_TO_PLAY: AtomicU32 = AtomicU32::new(0);
static THREADS: AtomicU32 = AtomicU32::new(0);
static DEDUP_SAVED: AtomicU32 = AtomicU32::new(0);
static TIER1_DONE: AtomicU32 = AtomicU32::new(0);
static TIER1_TOTAL: AtomicU32 = AtomicU32::new(0);

/// Rolling throughput window for ETA estimation.
#[derive(Default)]
struct RateTracker {
    samples: VecDeque<(Instant, u32)>,
    tier1_start: Option<Instant>,
    tier1_ready_s: Option<f64>,
}

const ETA_MIN_WINDOW: Duration = Duration::from_millis(500);
const ETA_MAX_WINDOW: Duration = Duration::from_secs(30);
const ETA_SAMPLE_GAP: Duration = Duration::from_millis(500);
const ETA_MAX_SAMPLES: usize = 32;

fn compute_eta_s(remaining: u32, elapsed_ns: u64, delta_done: u32) -> u32 {
    if remaining == 0 || delta_done == 0 || elapsed_ns < ETA_MIN_WINDOW.as_nanos() as u64 {
        return 0;
    }
    let elapsed_s = elapsed_ns as f64 / 1e9;
    let rate = f64::from(delta_done) / elapsed_s;
    if rate <= 0.0 || !rate.is_finite() {
        return 0;
    }
    (f64::from(remaining) / rate)
        .ceil()
        .clamp(0.0, u32::MAX as f64) as u32
}

impl RateTracker {
    fn reset_samples(&mut self, now: Instant, done: u32) {
        self.samples.clear();
        self.samples.push_back((now, done));
    }

    fn reset_all(&mut self, now: Option<Instant>) {
        self.samples.clear();
        self.tier1_start = now;
        self.tier1_ready_s = None;
        if let Some(t) = now {
            self.samples.push_back((t, 0));
        }
    }

    fn eta_s(&mut self, now: Instant, done: u32, total: u32) -> u32 {
        let remaining = total.saturating_sub(done);
        if remaining == 0 || total == 0 {
            return 0;
        }
        let should_push = self.samples.back().is_none_or(|(t, last)| {
            now.saturating_duration_since(*t) >= ETA_SAMPLE_GAP && done >= *last
        });
        if should_push {
            if self.samples.back().is_some_and(|(_, last)| done < *last) {
                self.samples.clear();
            }
            self.samples.push_back((now, done));
            while self.samples.len() > ETA_MAX_SAMPLES {
                self.samples.pop_front();
            }
        }
        while self.samples.len() > 2
            && self
                .samples
                .front()
                .is_some_and(|(t, _)| now.saturating_duration_since(*t) > ETA_MAX_WINDOW)
        {
            self.samples.pop_front();
        }
        let Some(&(oldest_t, oldest_done)) = self.samples.front() else {
            return 0;
        };
        let elapsed_ns = now.saturating_duration_since(oldest_t).as_nanos() as u64;
        compute_eta_s(remaining, elapsed_ns, done.saturating_sub(oldest_done))
    }

    fn mark_ready(&mut self, now: Instant) -> f64 {
        if let Some(s) = self.tier1_ready_s {
            return s;
        }
        let s = self
            .tier1_start
            .map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f64());
        self.tier1_ready_s = Some(s);
        s
    }
}

static RATE: Mutex<RateTracker> = Mutex::new(RateTracker {
    samples: VecDeque::new(),
    tier1_start: None,
    tier1_ready_s: None,
});

fn lock_rate() -> MutexGuard<'static, RateTracker> {
    RATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The background builds made ahead, and Play anyway.
pub static BUILDS: Barrier = Barrier::new();

/// Holds the builds of some threads back between two of them.
pub struct Barrier {
    state: Mutex<State>,
    moved: Condvar,
    /// The player starts the game anyway: nobody is held back or waited for, and what is made ahead for the start ends.
    skip: AtomicBool,
}

struct State {
    held: bool,
    building: u32,
}

/// One build, until it is dropped.
pub struct Building<'a>(&'a Barrier);

impl Barrier {
    const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                held: false,
                building: 0,
            }),
            moved: Condvar::new(),
            skip: AtomicBool::new(false),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_while(&self, busy: impl Fn(&State) -> bool) -> MutexGuard<'_, State> {
        let waits = |s: &mut State| busy(s) && !self.skipped();
        self.moved
            .wait_while(self.lock(), waits)
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns when builds may go on.
    pub fn park(&self) {
        drop(self.wait_while(|s| s.held));
    }

    /// Begins a build once builds may; None: they are held back and the player starts the game anyway.
    pub fn enter(&self) -> Option<Building<'_>> {
        let mut s = self.wait_while(|s| s.held);
        (!s.held).then(|| {
            s.building += 1;
            Building(self)
        })
    }

    /// Holds the builds back between two of them, or lets them go on.
    pub fn hold(&self, on: bool) {
        self.lock().held = on;
        self.moved.notify_all();
    }

    /// Waits until none is being built; false: the player starts the game anyway and one still is.
    pub fn quiet(&self) -> bool {
        self.wait_while(|s| s.building > 0).building == 0
    }

    fn skip(&self) {
        let s = self.lock();
        self.skip.store(true, SeqCst);
        drop(s);
        self.moved.notify_all();
    }

    pub fn skipped(&self) -> bool {
        self.skip.load(SeqCst)
    }
}

impl Drop for Building<'_> {
    fn drop(&mut self) {
        self.0.lock().building -= 1;
        self.0.moved.notify_all();
    }
}

/// Whether the start waits for the list, whose builds then hold back for no draw.
pub fn counting() -> bool {
    COUNTING.load(SeqCst)
}

/// The start waits for `total` of the list's records from now.
pub fn count(total: u32) {
    DONE.store(0, SeqCst);
    COUNTING.store(true, SeqCst);
    TOTAL.store(total as i32, SeqCst);
    lock_rate().reset_samples(Instant::now(), 0);
}

/// Phase 1 (essential/seed) starts waiting for `total` items on `threads` workers.
pub fn begin_tier1(total: u32, threads: u32) {
    STAGE.store(1, SeqCst);
    READY_TO_PLAY.store(0, SeqCst);
    THREADS.store(threads, SeqCst);
    TIER1_DONE.store(0, SeqCst);
    TIER1_TOTAL.store(total, SeqCst);
    DONE.store(0, SeqCst);
    COUNTING.store(true, SeqCst);
    TOTAL.store(total as i32, SeqCst);
    lock_rate().reset_all(Some(Instant::now()));
}

/// Phase 2 (optional full shader library) starts waiting for `total` items on `threads` workers.
/// Preserves `ready_to_play` if Phase 1 already completed Tier 1.
pub fn begin_tier2(total: u32, threads: u32) {
    STAGE.store(2, SeqCst);
    THREADS.store(threads, SeqCst);
    COUNTING.store(false, SeqCst);
    DONE.store(0, SeqCst);
    TOTAL.store(total as i32, SeqCst);
    let mut rate = lock_rate();
    if rate.tier1_start.is_none() {
        rate.tier1_start = Some(Instant::now());
    }
    rate.reset_samples(Instant::now(), 0);
}

/// Updates the Tier 1 target when Tier 1 is defined inside Phase 2 (games without a seed list).
pub fn set_tier1_total(tier1_total: u32) {
    if READY_TO_PLAY.load(SeqCst) == 0 {
        TIER1_TOTAL.store(tier1_total, SeqCst);
        TIER1_DONE.store(0, SeqCst);
    }
}

/// Updates Tier 1 progress when Tier 1 is tracked inside Phase 2.
pub fn update_tier1_done(done: u32) {
    if READY_TO_PLAY.load(SeqCst) == 0 {
        let total = TIER1_TOTAL.load(SeqCst);
        TIER1_DONE.store(if total > 0 { done.min(total) } else { done }, SeqCst);
    }
}

/// Marks the Tier 1 milestone reached (`ready_to_play = 1`).
/// Returns `Some(elapsed_s)` on the first transition to ready.
pub fn mark_tier1_ready(done: u32, total: u32) -> Option<f64> {
    if READY_TO_PLAY.swap(1, SeqCst) == 0 {
        TIER1_TOTAL.store(total, SeqCst);
        TIER1_DONE.store(if total > 0 { done.min(total) } else { done }, SeqCst);
        let elapsed = lock_rate().mark_ready(Instant::now());
        return Some(elapsed);
    }
    None
}

pub fn ready_to_play() -> bool {
    READY_TO_PLAY.load(SeqCst) != 0
}

pub fn stage() -> u32 {
    STAGE.load(SeqCst)
}

pub fn tier1_elapsed_s() -> f64 {
    lock_rate().tier1_ready_s.unwrap_or(0.0)
}

/// Records one skipped duplicate shader part compile during startup prewarm.
pub fn note_dedup() -> u32 {
    DEDUP_SAVED.fetch_add(1, SeqCst) + 1
}

pub fn dedup_saved() -> u32 {
    DEDUP_SAVED.load(SeqCst)
}

/// It no longer does; how many were done meanwhile.
pub fn counted() -> u32 {
    COUNTING.store(false, SeqCst);
    DONE.load(SeqCst)
}

pub fn waits() -> bool {
    TOTAL.load(SeqCst) > 0
}

/// Whether Prewarm 2.0 features (dedup, checkpoints, scratch caches, handle release, Tier 1 markers) are enabled.
static PREWARM_V2: AtomicBool = AtomicBool::new(true);

pub fn prewarm_v2() -> bool {
    PREWARM_V2.load(SeqCst)
}

/// Enables or disables Prewarm 2.0 features at runtime (used by legacy C parity tests).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_prewarm_v2_set(on: bool) {
    PREWARM_V2.store(on, SeqCst);
}

/// Whether the preparing step is due or runs.
pub fn preparing() -> bool {
    PREPARING.load(SeqCst)
}

/// The game's start begins (`on`), or all it waits for is done.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_start_preparing(on: bool) {
    if on {
        STAGE.store(0, SeqCst);
        READY_TO_PLAY.store(0, SeqCst);
        THREADS.store(0, SeqCst);
        DEDUP_SAVED.store(0, SeqCst);
        TIER1_DONE.store(0, SeqCst);
        TIER1_TOTAL.store(0, SeqCst);
        DONE.store(0, SeqCst);
        COUNTING.store(false, SeqCst);
        TOTAL.store(-1, SeqCst);
        lock_rate().reset_all(Some(Instant::now()));
        super::parts::clear_startup_prepared();
        PREPARING.store(true, SeqCst);
    } else {
        PREPARING.store(false, SeqCst);
        COUNTING.store(false, SeqCst);
        TOTAL.store(0, SeqCst);
        STAGE.store(0, SeqCst);
        READY_TO_PLAY.store(0, SeqCst);
        THREADS.store(0, SeqCst);
        DONE.store(0, SeqCst);
        TIER1_DONE.store(0, SeqCst);
        TIER1_TOTAL.store(0, SeqCst);
        lock_rate().reset_all(None);
        super::parts::clear_startup_prepared();
    }
}

/// The start waits for `total` steps from now, none of them done.
pub fn start_count(total: u32) {
    DONE.store(0, SeqCst);
    TOTAL.store(total as i32, SeqCst);
    lock_rate().reset_samples(Instant::now(), 0);
}

/// One of them is done.
pub fn step() {
    DONE.fetch_add(1, SeqCst);
}

fn current_done() -> u32 {
    prewarm::first_done().unwrap_or_else(|| DONE.load(SeqCst))
}

fn status_snapshot() -> PnVkbStartStatus {
    let stage = STAGE.load(SeqCst);
    let ready = READY_TO_PLAY.load(SeqCst);
    let raw_total = TOTAL.load(SeqCst);
    let total = if raw_total > 0 { raw_total as u32 } else { 0 };
    let done = if total > 0 {
        current_done().min(total)
    } else {
        0
    };
    let eta_s = if stage != 0 && total > done {
        lock_rate().eta_s(Instant::now(), done, total)
    } else {
        0
    };
    let tier1_total = TIER1_TOTAL.load(SeqCst);
    let tier1_done = if ready != 0 {
        TIER1_DONE.load(SeqCst)
    } else if stage == 1 {
        if tier1_total > 0 {
            done.min(tier1_total)
        } else {
            done
        }
    } else {
        TIER1_DONE.load(SeqCst)
    };
    PnVkbStartStatus {
        stage,
        ready_to_play: ready,
        done,
        total,
        eta_s,
        threads: THREADS.load(SeqCst),
        dedup_saved: DEDUP_SAVED.load(SeqCst),
        tier1_done,
        tier1_total,
    }
}

fn pack_status_fields(s: &PnVkbStartStatus) -> [i32; 9] {
    [
        s.stage as i32,
        s.ready_to_play as i32,
        s.done as i32,
        s.total as i32,
        s.eta_s as i32,
        s.threads as i32,
        s.dedup_saved as i32,
        s.tier1_done as i32,
        s.tier1_total as i32,
    ]
}

/// For the launcher: how many the start waits for in the upper half and those done in the lower one; 0: nothing (any more),
/// -1: not decided yet.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_start_progress() -> i64 {
    match TOTAL.load(SeqCst) {
        total @ 1.. => {
            let done = current_done();
            i64::from(total) << 32 | i64::from(done)
        }
        none => none.into(),
    }
}

/// Writes the rich startup prewarm status snapshot to `out` (null-safe).
///
/// # Safety
/// `out` is null or points to a writable `PnVkbStartStatus`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_start_status(out: *mut PnVkbStartStatus) {
    if out.is_null() {
        return;
    }
    let status = status_snapshot();
    // SAFETY: caller contract; write without forming &mut over uninitialized memory.
    unsafe { out.write(status) };
}

/// Writes `[stage, ready_to_play, done, total, eta_s, threads, dedup_saved, tier1_done, tier1_total]`
/// into `out` up to `count` entries (null-safe).
///
/// # Safety
/// `out` is null or points to `count` writable `int32_t` elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_start_status_i32(out: *mut i32, count: c_int) {
    if out.is_null() || count <= 0 {
        return;
    }
    let fields = pack_status_fields(&status_snapshot());
    let n = (count as usize).min(fields.len());
    for (i, &v) in fields[..n].iter().enumerate() {
        // SAFETY: caller contract guarantees `count` writable elements.
        unsafe { out.add(i).write(v) };
    }
}

/// The player starts the game anyway: stops both Phase 1 and Phase 2 prewarm cleanly and purges heap.
/// Persisted caches are flushed on the launch thread as soon as in-flight workers exit.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_start_skip() {
    BUILDS.skip();
    super::parts::wake_startup();
    super::parts_cache::purge();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::thread::{scope, sleep};
    use std::time::Duration;

    fn soon(what: impl Fn() -> bool) {
        for _ in 0..10_000 {
            if what() {
                return;
            }
            sleep(Duration::from_millis(1));
        }
        panic!("never came");
    }

    #[test]
    fn nothing_is_built_while_the_modules_go() {
        let (b, made, dropping) = (Barrier::new(), AtomicUsize::new(0), AtomicBool::new(false));
        scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    for _ in 0..100 {
                        b.park();
                        let building = b.enter().expect("nobody skips");
                        assert!(!dropping.load(SeqCst));
                        sleep(Duration::from_micros(200));
                        assert!(!dropping.load(SeqCst));
                        drop(building);
                        made.fetch_add(1, SeqCst);
                    }
                });
            }
            for round in 0..20 {
                sleep(Duration::from_millis(1));
                b.hold(true);
                assert!(b.quiet());
                dropping.store(true, SeqCst);
                let before = made.load(SeqCst);
                sleep(Duration::from_micros(500));
                // (one that was done but not counted yet)
                assert!(made.load(SeqCst) <= before + 4, "round {round}");
                dropping.store(false, SeqCst);
                b.hold(false);
            }
        });
        assert_eq!((made.load(SeqCst), b.lock().building), (400, 0));
    }

    #[test]
    fn play_anyway_waits_for_nobody() {
        let b = Barrier::new();
        let building = b.enter();
        b.hold(true);
        scope(|s| {
            let waits = s.spawn(|| b.quiet());
            let parked = s.spawn(|| {
                b.park();
                b.enter().is_none()
            });
            sleep(Duration::from_millis(20));
            assert!(!waits.is_finished() && !parked.is_finished());
            b.skip();
            soon(|| waits.is_finished() && parked.is_finished());
            assert!(!waits.join().unwrap(), "one is still being built");
            assert!(parked.join().unwrap());
        });
        drop(building);
        assert!(b.quiet(), "the modules can go all the same");
        b.hold(false);
        assert!(b.enter().is_some());
    }

    #[test]
    fn a_build_that_panics_is_over() {
        let b = Barrier::new();
        let work = std::panic::AssertUnwindSafe(|| {
            let _building = b.enter();
            panic!("in the driver");
        });
        assert!(std::panic::catch_unwind(work).is_err());
        assert!(b.quiet());
    }

    #[test]
    fn eta_math_handles_zero_and_steady_rates() {
        assert_eq!(compute_eta_s(100, 0, 0), 0);
        assert_eq!(compute_eta_s(100, 400_000_000, 10), 0, "window too short");
        assert_eq!(compute_eta_s(0, 2_000_000_000, 10), 0, "nothing remaining");
        assert_eq!(compute_eta_s(100, 2_000_000_000, 0), 0, "no progress");
        // 10 items in 2 s => 5 items/s; 100 remaining => 20 s
        assert_eq!(compute_eta_s(100, 2_000_000_000, 10), 20);
        // Ceiling rounds up partial seconds
        assert_eq!(compute_eta_s(11, 2_000_000_000, 10), 3);
    }

    #[test]
    fn rate_tracker_reports_rolling_eta_and_ready_elapsed() {
        let t0 = Instant::now();
        let mut tracker = RateTracker::default();
        tracker.reset_all(Some(t0));
        assert_eq!(tracker.eta_s(t0 + Duration::from_millis(200), 5, 100), 0);
        assert_eq!(tracker.eta_s(t0 + Duration::from_secs(2), 10, 100), 18);
        assert_eq!(tracker.eta_s(t0 + Duration::from_secs(2), 100, 100), 0);
        let first = tracker.mark_ready(t0 + Duration::from_secs(5));
        assert!((first - 5.0).abs() < 1e-6);
        let second = tracker.mark_ready(t0 + Duration::from_secs(12));
        assert!((second - 5.0).abs() < 1e-6, "ready timestamp is sticky");
    }

    #[test]
    fn status_ffi_is_null_safe_and_respects_count() {
        // SAFETY: null pointers are explicitly handled.
        unsafe {
            pn_vkb_start_status(std::ptr::null_mut());
            pn_vkb_start_status_i32(std::ptr::null_mut(), 9);
            pn_vkb_start_status_i32(std::ptr::null_mut(), 0);
        }
        let s = PnVkbStartStatus {
            stage: 2,
            ready_to_play: 1,
            done: 50,
            total: 200,
            eta_s: 30,
            threads: 4,
            dedup_saved: 7,
            tier1_done: 20,
            tier1_total: 20,
        };
        assert_eq!(pack_status_fields(&s), [2, 1, 50, 200, 30, 4, 7, 20, 20]);
        let mut buf = [-1i32; 9];
        // SAFETY: buf has 9 writable elements.
        unsafe {
            pn_vkb_start_status_i32(buf.as_mut_ptr(), 3);
        }
        assert_eq!(&buf[3..], &[-1, -1, -1, -1, -1, -1]);
    }

    #[test]
    fn tier1_to_tier2_preserves_ready_to_play_and_reset_clears() {
        pn_vkb_start_preparing(true);
        begin_tier1(100, 2);
        let mut s = PnVkbStartStatus::default();
        // SAFETY: `s` is writable.
        unsafe { pn_vkb_start_status(&mut s) };
        assert_eq!(
            (s.stage, s.ready_to_play, s.total, s.threads, s.tier1_total),
            (1, 0, 100, 2, 100)
        );
        let dedup = note_dedup();
        assert!(dedup >= 1);
        assert!(mark_tier1_ready(100, 100).is_some());
        assert!(mark_tier1_ready(100, 100).is_none());
        begin_tier2(500, 4);
        // SAFETY: `s` is writable.
        unsafe { pn_vkb_start_status(&mut s) };
        assert_eq!(s.stage, 2);
        assert_eq!(s.ready_to_play, 1, "Phase 2 must preserve ready_to_play");
        assert_eq!(s.total, 500);
        assert_eq!(s.threads, 4);
        assert_eq!((s.tier1_done, s.tier1_total), (100, 100));
        assert!(s.dedup_saved >= 1);
        assert_eq!(pn_vkb_start_progress(), 500i64 << 32);
        pn_vkb_start_preparing(false);
        // SAFETY: `s` is writable.
        unsafe { pn_vkb_start_status(&mut s) };
        assert_eq!((s.stage, s.ready_to_play, s.total, s.threads), (0, 0, 0, 0));
        assert_eq!(pn_vkb_start_progress(), 0);
    }
}
