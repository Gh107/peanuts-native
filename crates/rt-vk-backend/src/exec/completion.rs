// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the CPU does for a submission once the GPU has done it: the game's events and counter reports, the frame's span for
//! the GPU clock floor, queries given back ([`PnVkbEffect::kind`] lists the kinds).
//!
//! The replay thread records the effects in order ([`post`]) and takes them at the commit. The completion thread runs them
//! in submission order before the fence reads as done, so a wait that returns has seen every report and event before it.

use super::times::REPORTS;
use super::{Device, EXEC, Exec, PnVkbExecHost, times};
use crate::diag::{
    PN_VKB_DIAG_ACCESS, PN_VKB_TIMESTAMP, PnVkbEffect, PnVkbTsLog, pn_vkb_overlap_effect,
    pn_vkb_ts_log,
};
use crate::effects;
use crate::tail::{
    PN_VKB_EFFECT_DONE, PN_VKB_EFFECT_TAIL, PnVkbGuest, pn_vkb_tail_end, pn_vkb_tail_release,
};
use rt_scheduler::pn_sched_gpu_ticks_from_ns;
use std::cell::RefCell;
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::Relaxed};

/// The effect that lets the shadow pool copy back.
const SHADOW: i32 = 7;

thread_local! {
    /// The effects of the submission being recorded. Only the replay thread posts, begins, and commits.
    static RECORDED: RefCell<Vec<PnVkbEffect>> = const { RefCell::new(Vec::new()) };
}

#[derive(Debug)]
pub(super) struct Completion {
    /// The latest submission whose reports are written (`DM_VK_RC_LOG`).
    written: AtomicU64,
}

impl Completion {
    pub const fn new() -> Self {
        Self {
            written: AtomicU64::new(0),
        }
    }

    pub fn begin(&self) {
        RECORDED.with(|r| r.borrow_mut().clear());
    }

    /// Records an effect of the submission being recorded. Coalesces duplicate uncounted constant
    /// counter reports (`kind == 2 && v == 0 && !is_timestamp()`) for the same `(addr, r#type)`
    /// within the same unbroken run of constant reports (never across events, timestamps, or
    /// counted queries).
    pub fn post(&self, e: PnVkbEffect) {
        let is_const_report = e.kind == 2 && e.v == 0 && !e.is_timestamp();
        let dup = RECORDED.with(|r| {
            let mut rec = r.borrow_mut();
            if is_const_report {
                for prev in rec.iter().rev().take(64) {
                    if prev.kind != 2 || prev.v != 0 || prev.is_timestamp() {
                        break;
                    }
                    if prev.addr == e.addr {
                        return prev.r#type == e.r#type;
                    }
                }
            }
            rec.push(e);
            false
        });
        if !dup && crate::diag::on(PN_VKB_DIAG_ACCESS) {
            // SAFETY: a valid effect.
            unsafe { pn_vkb_overlap_effect(&e) }
        }
    }

    pub fn written(&self) -> u64 {
        self.written.load(Relaxed)
    }

    /// The effects a commit hands over, and whether they are not just the submission's own; None: they had no room to wait.
    pub fn commit(&self, fence: u64, signal: u64) -> (Option<Vec<PnVkbEffect>>, bool) {
        let own = RECORDED.with(|r| {
            let mut recorded = r.borrow_mut();
            let len = recorded.len();
            if len == 0 {
                return Vec::new();
            }
            // Copy into an exact-sized Vec so `recorded` retains its warm backing buffer
            // and `into_boxed_slice()` in `pn_vkb_effects_ship` avoids a realloc.
            let mut own = Vec::with_capacity(len);
            own.extend_from_slice(&recorded);
            recorded.clear();
            own
        });
        let count = own.len();
        let all = effects::carry(fence, signal, own);
        let others = all.as_ref().map_or(0, Vec::len) != count;
        (all, others)
    }
}

/// The effects a commit hands over, until [`pn_vkb_effects_ship`].
#[derive(Debug, Default)]
pub struct PnVkbEffects(Vec<PnVkbEffect>);

/// What the effects write and tell, for a submission that ended when the guest's clock said `ended`.
struct Run<'a> {
    x: &'a Exec,
    h: &'a PnVkbExecHost,
    d: Option<&'a Device>,
    ended: u64,
    ticks: u64,
    /// The times of the reports that have one, in order, the latest of them, and the ns a tick of them.
    times: &'a [u64],
    latest: u64,
    tick_ns: f64,
    /// `DM_VK_TS_GAIN`: percentage scale for segment timestamp deltas (`10..=400`, default `100`).
    ts_gain_pct: u32,
}

fn report_back_ns(ahead: u64, tick_ns: f64, gain_pct: u32) -> u64 {
    let base = ahead as f64 * tick_ns;
    if gain_pct == 100 {
        return base as u64;
    }
    (base * (f64::from(gain_pct.clamp(10, 400)) / 100.0)) as u64
}

impl Run<'_> {
    fn one(&self, e: &PnVkbEffect, times: &mut impl Iterator<Item = u64>) {
        let h = self.h;
        match e.kind {
            // (done at the submission's cut)
            PN_VKB_EFFECT_TAIL | PN_VKB_EFFECT_DONE => {}
            1 => {
                // SAFETY: the event the game recorded.
                unsafe { (h.event)(e) }
            }
            // a timestamp of its own: the end less the GPU time from this report to the last
            2 if e.v != 0 => {
                let ahead = self.latest - times.next().unwrap_or(self.latest);
                let back = report_back_ns(ahead, self.tick_ns, self.ts_gain_pct);
                h.store_report(
                    e.addr,
                    pn_sched_gpu_ticks_from_ns(self.ended.saturating_sub(back)),
                );
            }
            3 => {
                (h.floor_done)(e.v as c_int);
                let began = self.x.times.frame_began(e.addr);
                if began != 0 {
                    let took = (h.now)().saturating_sub(began);
                    if took != 0 {
                        (h.floor_span)(e.addr, took);
                    }
                }
            }
            4 => self.x.completion.written.store(e.addr, Relaxed),
            SHADOW => (h.shadow_done)(e.addr),
            _ if self.x.counter.done(h, self.d, e, self.ticks) => {}
            _ if e.is_timestamp() => h.store_report(e.addr, self.ticks),
            _ => h.store(e.addr, &e.uncounted(self.ticks)),
        }
    }

    fn all(&self, effects: &[PnVkbEffect]) {
        let mut times = self.times.iter().copied();
        for e in effects {
            self.one(e, &mut times);
        }
    }
}

/// The reports' own times: a report whose time is not known takes the submission's.
fn own_times(effects: &mut [PnVkbEffect], ticks: impl Fn(u32, u32) -> u64) -> Vec<u64> {
    let mut times = Vec::new();
    for e in effects.iter_mut().filter(|e| e.kind == 2 && e.v != 0) {
        let t = ticks(e.v, e.q0 as u32);
        if t != 0 && times.len() < REPORTS as usize {
            times.push(t);
        } else {
            e.v = 0;
        }
    }
    times
}

fn guest(h: &PnVkbExecHost) -> PnVkbGuest {
    unsafe extern "C" fn report(addr: u64, ticks: u64) {
        if let Some(h) = super::host() {
            h.store_report(addr, ticks);
        }
    }
    unsafe extern "C" fn count(e: *const PnVkbEffect, ticks: u64) {
        if let Some(h) = super::host() {
            // SAFETY: an effect the caller has.
            EXEC.counter.done(h, super::device(), unsafe { &*e }, ticks);
        }
    }
    PnVkbGuest {
        store: h.store,
        event: h.event,
        report,
        ticks: times::report_ticks,
        count,
    }
}

/// Runs the effects of a submission that ended, in order.
pub(super) fn run(x: &Exec, h: &PnVkbExecHost, d: Option<&Device>, effects: &mut [PnVkbEffect]) {
    let ended = (h.guest_now)();
    let (tick_ns, segments) = x.times.reports_tick(d);
    let times = match d {
        Some(d) if segments => own_times(effects, |query, number| {
            x.times.report(d, query - 1, number)
        }),
        _ => Vec::new(),
    };
    if (h.sync_log)()
        && effects
            .iter()
            .any(|e| e.kind == 2 && e.r#type == PN_VKB_TIMESTAMP)
    {
        h.log(format!(
            "sync done: {} reports written at {:.2} ms (the submission's GPU work done)",
            effects.len(),
            ((h.now)() % 1_000_000_000_000) as f64 / 1e6
        ));
    }
    let latest = times.iter().copied().max().unwrap_or(0);
    let log = PnVkbTsLog {
        effects: effects.as_ptr(),
        count: effects.len(),
        times: times.as_ptr(),
        time_count: times.len(),
        latest,
        ns_per_tick: tick_ns,
        done_ns: ended,
        per_slot: REPORTS,
        segments,
    };
    // SAFETY: the two lists, alive and of these lengths, and the callbacks.
    unsafe {
        pn_vkb_ts_log(&log);
        pn_vkb_tail_end(
            effects.as_mut_ptr(),
            effects.len(),
            &guest(h),
            times.as_ptr(),
            times.len(),
            ended,
            tick_ns,
        );
    }
    let run = Run {
        x,
        h,
        d,
        ended,
        ticks: pn_sched_gpu_ticks_from_ns(ended),
        times: &times,
        latest,
        tick_ns,
        ts_gain_pct: h.live().map_or(100, |l| l.ts_gain_pct.load(Relaxed)),
    };
    run.all(effects);
}

/// The first effect that is none, which says that the list is not one (freed or overwritten).
fn broken(effects: &[PnVkbEffect]) -> Option<usize> {
    effects
        .iter()
        .position(|e| !(1..=PN_VKB_EFFECT_DONE).contains(&e.kind))
}

/// Records an effect of the submission being recorded.
///
/// # Safety
///
/// `e` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_effect_post(e: *const PnVkbEffect) {
    // SAFETY: as documented.
    EXEC.completion.post(unsafe { *e });
}

/// A submission begins: what an earlier one recorded and never committed is dropped.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_effects_begin() {
    EXEC.completion.begin();
}

/// The commit with `fence` takes the effects recorded for it. With a `signal`, they and those of earlier commits it covers
/// are in the result, the earlier ones first; without one (0) they wait here for it, and the result is empty. `others`: it
/// does not hold exactly the submission's own.
///
/// # Safety
///
/// `others` is valid. The result goes to [`pn_vkb_effects_ship`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_effects_commit(
    fence: u64,
    signal: u64,
    others: *mut bool,
) -> *mut PnVkbEffects {
    let (all, changed) = EXEC.completion.commit(fence, signal);
    let mut all = all.unwrap_or_else(|| {
        static SAID: AtomicI32 = AtomicI32::new(0);
        if let Some(h) = super::host() {
            h.red_once(&SAID, || "completion effects of too many unsignalled commits: dropped (events and counter reports not written)".into());
        }
        Vec::new()
    });
    // the shadow pool copies back all the signal covers, also what went without one, and first: an event or a report tells the
    // game that the data is there
    if signal != 0 && super::host().is_some_and(|h| (h.shadow_on)() != 0) {
        let back = PnVkbEffect {
            kind: SHADOW,
            addr: signal,
            ..PnVkbEffect::default()
        };
        all.insert(0, back);
    }
    // SAFETY: as documented.
    unsafe { *others = changed };
    Box::into_raw(Box::new(PnVkbEffects(all)))
}

/// Adds an effect to a commit's.
///
/// # Safety
///
/// `list` is from [`pn_vkb_effects_commit`], `e` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_effects_add(list: *mut PnVkbEffects, e: *const PnVkbEffect) {
    // SAFETY: as documented.
    unsafe { (*list).0.push(*e) }
}

/// Ends a commit's list: its `count` effects as [`pn_vkb_effects_run`] takes them, null when there are none.
///
/// # Safety
///
/// `list` is from [`pn_vkb_effects_commit`] and gone with this; `count` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_effects_ship(
    list: *mut PnVkbEffects,
    count: *mut c_int,
) -> *mut c_void {
    // SAFETY: as documented.
    let all = unsafe { Box::from_raw(list) }.0;
    // SAFETY: as documented.
    unsafe { *count = all.len() as c_int };
    if all.is_empty() {
        return std::ptr::null_mut();
    }
    Box::into_raw(all.into_boxed_slice()).cast()
}

/// The submission has ended: runs its effects and frees them. On the completion thread, in submission order, before its
/// fence reads as done; or at once where there is no GPU behind it.
///
/// # Safety
///
/// `effects` and `count` are from [`pn_vkb_effects_ship`], and gone with this.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_effects_run(effects: *mut c_void, count: c_int) {
    let Some(h) = super::host().filter(|_| !effects.is_null()) else {
        return;
    };
    let list = std::ptr::slice_from_raw_parts_mut(effects.cast::<PnVkbEffect>(), count as usize);
    // SAFETY: as documented.
    if let Some(i) = broken(unsafe { &*list }) {
        static SAID: AtomicI32 = AtomicI32::new(0);
        // SAFETY: as above.
        let e = unsafe { (&*list)[i] };
        if SAID.fetch_add(1, Relaxed) < 8 {
            h.red(format!(
                "completion effects: op {i} of {count} has kind {} (address {:#x}): not an op array (freed or overwritten); its effects are dropped (not freed)",
                e.kind, e.addr
            ));
        }
        return;
    }
    // SAFETY: as documented; made by `Box::into_raw` from as many.
    let mut effects = unsafe { Box::from_raw(list) };
    run(&EXEC, h, super::device(), &mut effects);
}

/// The GPU has reached a submission's cut (`DM_NVN_TAIL_RELEASE`): its events, its reports and the tail's updates are
/// stored and the game may go on, or how many ns to ask again after; `UINT64_MAX`: its fence waits for its end.
///
/// # Safety
///
/// `effects` holds `count` of them, or is null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_effects_release(effects: *const c_void, count: c_int) -> u64 {
    let Some(h) = super::host() else {
        return u64::MAX;
    };
    let (tick_ns, _) = EXEC.times.reports_tick(super::device());
    // SAFETY: as documented.
    unsafe {
        pn_vkb_tail_release(
            effects.cast(),
            count as usize,
            &guest(h),
            (h.guest_now)(),
            tick_ns,
        )
    }
}

/// The latest submission, by number, whose reports are written (`DM_VK_RC_LOG`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_reports_written() -> u64 {
    EXEC.completion.written()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ts_gain_scales_and_clamps_segment_deltas() {
        let base = (1_000_f64 * 52.083_333) as u64;
        assert_eq!(report_back_ns(1_000, 52.083_333, 100), base);
        let scaled = report_back_ns(1_000, 52.083_333, 53);
        assert_eq!(scaled, ((1_000_f64 * 52.083_333) * 0.53) as u64);
        assert!(scaled < base);
        let lo = report_back_ns(1_000, 52.083_333, 10);
        assert_eq!(report_back_ns(1_000, 52.083_333, 0), lo);
        assert_eq!(report_back_ns(1_000, 52.083_333, 5), lo);
        let hi = report_back_ns(1_000, 52.083_333, 400);
        assert_eq!(report_back_ns(1_000, 52.083_333, 999), hi);
        assert!(hi > base);
    }

    #[test]
    fn completion_reuses_recorded_buffer_and_ships_exact_slice() {
        let c = Completion::new();
        c.begin();
        // Empty commit does not allocate.
        let (empty, others) = c.commit(1, 1);
        assert!(!others);
        let empty = empty.expect("room");
        assert!(empty.is_empty());
        assert_eq!(empty.capacity(), 0);

        let ev = |v| PnVkbEffect {
            kind: 1,
            v,
            ..PnVkbEffect::default()
        };
        c.post(ev(99));
        c.begin();
        c.post(ev(1));
        c.post(ev(2));
        let (all, others) = c.commit(2, 2);
        assert!(!others);
        let all = all.expect("room");
        assert_eq!(all.iter().map(|e| e.v).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(all.capacity(), all.len());

        // Subsequent commit reuses the thread-local buffer capacity without losing elements.
        let cap_before = RECORDED.with(|r| r.borrow().capacity());
        assert!(cap_before >= 2);
        c.post(ev(3));
        let (all2, _) = c.commit(3, 3);
        let all2 = all2.expect("room");
        assert_eq!(all2.iter().map(|e| e.v).collect::<Vec<_>>(), [3]);
        assert_eq!(all2.capacity(), all2.len());
        let cap_after = RECORDED.with(|r| r.borrow().capacity());
        assert_eq!(cap_after, cap_before);
    }

    #[test]
    fn post_coalesces_duplicate_constant_reports_within_same_segment() {
        let c = Completion::new();
        c.begin();
        let rep = |addr, r#type| PnVkbEffect {
            kind: 2,
            addr,
            r#type,
            ..PnVkbEffect::default()
        };
        let ev = PnVkbEffect {
            kind: 1,
            v: 7,
            ..PnVkbEffect::default()
        };
        c.post(rep(0x1000, 1));
        c.post(rep(0x1000, 1)); // duplicate
        c.post(rep(0x2000, 1)); // different addr
        c.post(rep(0x1000, 1)); // duplicate within same constant run
        c.post(rep(0x1000, 2)); // different type shadows earlier type 1 at 0x1000
        c.post(rep(0x1000, 1)); // must be kept so final value is type 1, not type 2
        c.post(ev); // breaks run
        c.post(rep(0x1000, 1)); // must be kept after event
        let (all, _) = c.commit(10, 10);
        let all = all.expect("room");
        assert_eq!(all.len(), 6);
        assert_eq!(all[0].addr, 0x1000);
        assert_eq!(all[0].r#type, 1);
        assert_eq!(all[1].addr, 0x2000);
        assert_eq!(all[2].addr, 0x1000);
        assert_eq!(all[2].r#type, 2);
        assert_eq!(all[3].addr, 0x1000);
        assert_eq!(all[3].r#type, 1);
        assert_eq!(all[4].kind, 1);
        assert_eq!(all[5].addr, 0x1000);
        assert_eq!(all[5].r#type, 1);
    }
}
