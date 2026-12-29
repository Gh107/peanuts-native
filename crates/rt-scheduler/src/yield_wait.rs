// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! How long a guest thread that only waits may give its core away: the yield back-off, yield pacing, spin waits and
//! short timed waits (engine/host/hle_thread.c `thr_yield`, `dm_spin_wait`, `poll_wait_begin` / `poll_wait_end`).
//!
//! The C side keeps the clock, the sleeps, the look at the other threads and the counters. It tells the rules when a
//! wait's step begins and ends, and does what [`PnYieldStep`] says. A step costs two calls, a third when the look
//! at the other threads found none busy.
//!
//! # Yield back-off
//!
//! On the Switch a yield with nothing else runnable costs nothing, but a guest loop that polls the tick and yields
//! becomes a host busy spin: Three Houses' frame limiter (main+0x5be430) waited out each 33 ms frame this way, 228,105
//! yields a frame on an iPhone, a P-core at full clock. A run of yields with no other SVC between them and no progress
//! (below) is let through as plain sched_yield for its first 2 ms; after that each yield sleeps an eighth of the run so
//! far, between 10 and 250 µs (a 23 ms limiter wait: about 90 sleeps instead of 200,000 yields, ending at most 250 µs
//! late; idle workers polling for jobs the same).
//!
//! The back-off used to start after 200 µs. That also caught Tears of the Kingdom's main thread waiting for its
//! ModuleSystem workers (about 350 yields a frame, runs of a few hundred µs on the frame's critical path): a sleep that
//! overran the moment the workers finished pushed frames past 33 ms, and the game then drops itself to present interval
//! 3 (20 fps) for a while. Mac frame p95 34.5 → 41 ms with 7 drops per 300 frames; on the iPhone the threads also looked
//! idle to the performance controller, which kept them on efficiency cores at 1.5 GHz. Waits under 2 ms are handoffs
//! between threads that do work; waits beyond it are limiters and idle polls.
//!
//! # Progress
//!
//! A run of yields is a wait only while the loop makes no progress: it starts again when the caller's callee-saved
//! registers x19–x28 differ from the last yields'. The SDK's YieldThread reaches the SVC through tail branches only
//! (SDK 20: nn::os::YieldThread → ThreadManagerImplByHorizon::YieldThread, mov x0,#-1 → the svc stub), so they are the
//! loop's own. A poll keeps its pointers and deadline there (Three Houses' limiter: x19 points at the last frame end,
//! x23 is the target, the time passed is in x8; Galaxy 2's Hagi sleep poll keeps its state behind x19), while a loop
//! that yields between steps of work moves its counters. Such a yield returns at once, with no host call, as one with
//! no other thread of its priority to run does on the Switch.
//!
//! Animal Crossing: New Horizons' SaveProc builds a new island in grid walks that yield once per cell (main+0x157d020,
//! cell x and y in w21 / w20): with the back-off each yield slept 250 µs, about 2,600 cells a second, and the screen
//! stayed black with the loading icon for 77 s after the opening movie (now about 10 s). Breath of the Wild's
//! PlacementMgr and RadarMgr yield once per item of their batches too (a list pointer and a count move; RadarMgr's
//! batch is 94,263 items, which the back-off stretched to about 30 s): standing outdoors on the Mac, CPU energy
//! 0.35–0.74 → 0.21–0.34 W at 60 fps, CPU 76–83% → 96–106% of a core, frame interval p99 19 → 20–21 ms. With
//! sched_yield on each such yield (about 200,000 a second) it was 108–121% of a core and 0.38–0.70 W.
//!
//! A poll may yield at more than one place, with other registers at each. One that comes back to the registers of one
//! of the last two yields waits, whatever it does between them. One over three or four places (yield_sites.rs) waits
//! while no step of the run came after more than 3 µs of guest work: a loop that works somewhere in a cycle of a few
//! register sets, its counter in memory, would be slowed by the sleeps, and looks the same but for the time it takes.
//! A loop that only asks and counts its passes in a register cannot be told from work, and spins on;
//! `pn_sched_yield_kind` writes what such a thread's yields look like.
//!
//! # Yield pacing
//!
//! The 2 ms start keeps handoffs between working threads on time, but a wait with no other guest thread at work cannot
//! be one: nothing in the game can end it but time, a host thread (audio, the GPU) or another thread's wakeup. Three
//! Houses' frame limiter is such a wait (yield and read the tick until 16.68 ms have passed since the last frame end;
//! its render thread waits in TimedWaitEvent meanwhile): about 9,700 plain yields a frame before the back-off began,
//! 0.9 to 1.2 W of CPU on the Mac against 0.14 to 0.42 W with a per-build cut that made it sleep, and frames 16.73 ms
//! instead of 16.68, as the last 250 µs sleep overran the deadline.
//!
//! 1. Once a run has lasted 50 µs and no other guest thread is busy, it backs off at once, with the same
//!    sleeps (an eighth of the wait so far, so a wait ends at most about 12.5% late, plus the host's timer slack). Tears
//!    of the Kingdom's main thread, which waits for its working ModuleSystem threads, is not idle and keeps the 2 ms.
//! 2. A wait at a yield of 1 ms or more that comes back with the same registers at a steady period (a frame limiter)
//!    has a deadline the host can learn: the previous wait's end plus the shortest of the last periods. The sleeps stop
//!    150 µs before it and the thread yields plainly until 150 µs after it, then backs off again. Pacing only ever
//!    shortens a sleep, so it cannot make a wait end later.
//!
//! # Spin waits
//!
//! A guest loop that polls memory with no SVC, which the rewriter (patch_nso.py "Spin waits") has made go through a
//! spin gate on every pass after the first. On the Switch such a poll costs nothing while another thread of its core has
//! work (a higher-priority one preempts it); here it takes a host core from the threads doing the work. Paper Mario:
//! The Thousand-Year Door's three job workers (main+0xa8e680) spun at 94% of a core each in Rogueport on an iPhone,
//! which ran at 24 fps. The gate alone slows the poll down, and on the Mac that was the whole gain (the workers' CPU
//! fell about tenfold, see peanuts-docs/development/development.md): most waits are short handoffs between workers. A
//! wait (passes with no SVC between them and at most 20 µs of guest work between two) therefore polls on for its first
//! 2 ms, the back-off's start, and then sleeps as a run of yields does, which leaves the core to the threads doing the
//! work. A sched_yield on every pass instead (`DM_SPIN=poll=0`) raised the Mac's frame p95 by 2-5 ms, as a yield there
//! hands the core to other processes.
//!
//! # Short timed waits
//!
//! A wait with a timeout under 20 µs (a condition variable, WaitSynchronization or WaitForAddress) that times out is a
//! poll, as a SleepThread that short is. Hyrule Warriors: Definitive Edition (KTGL, SDK 3.5.1) waits out its frames in
//! two such loops, its main thread with TimedWaitEvent(30 ns) and SleepThread(1 µs) in turn (main+0x2acdc0; 3,400 passes
//! a frame at 60 fps), its update thread with TimedWaitEvent(500 ns) alone (main+0x2ad224). The waits were SVCs between
//! the yields, so every yield began a new run and the back-off never started: 4.6 W of CPU on the Mac in its first
//! battle. Such a wait is now a step of the run of yields: it continues the run when the SVC before it was one of the
//! run's steps and at most 20 µs of guest work came after it (a loop that works between its waits starts a new run each
//! time), and once the run has lasted the back-off's start its timeout becomes the back-off's sleep, which, unlike the
//! sleep, ends at once when the wait is signalled. The yields' register test does not apply: at the SVC the SDK's own
//! frames hold the time left (SDK 3.5.1 InternalConditionVariableImplByHorizon::TimedWait, x21).
//!
//! # Waits with a timeout of 0
//!
//! TryWaitEvent, TryWaitAny, or a TimedWait with nothing left ask and never wait. On the Switch a loop of them costs a
//! thread of another core nothing; here it takes a host core from the threads doing the work. They are steps of the
//! same run, and once it has lasted the back-off's start the question becomes a real wait for the back-off's sleep,
//! which ends at once with the answer when it is signalled. A loop that works between its questions looks much the
//! same, and a wait at each would stretch it (5 µs of work a step: about fifty times), so the rule is narrower than
//! for the short waits: at most 3 µs of guest work between two steps, and the yields' register test, with the return
//! address and what is asked about.

//!
//! # Clock waits
//!
//! `DM_YIELD_CLOCK`, after nxnative's `thr_yield` and `clock_wait` (`dm/host/hle_thread.c`). A yield that follows another
//! one with a guest read of the system counter in between waits for a time, not for another thread's handoff: from mode 1
//! on such a wait has no 2 ms start and backs off at once. A loop that keeps the ticks it read in x19-x28 (Unreal's
//! profiler: t0 = tick; yield; sum += tick - t0) looks like progress at every pass. The registers are therefore compared a
//! second time with the last four ticks the guest was given left out: where nothing else moved the loop is a poll. It
//! backs off as well, but no end is predicted for it, and a counter that moves beside the ticks is progress as before.
//! Mode 2 also sleeps once to 150 µs before the learned end of a wait whose last three periods agree within 250 µs.

use crate::yield_sites::{PN_YIELD_SITES, PnYieldSites};
use std::ffi::{CStr, c_char};
use std::fmt::Write;

/// A run of yields this long backs off at once when no other guest thread is busy.
const YIELD_IDLE_NS: u64 = 50_000;
/// A wait goes on while at most this much guest work comes between its steps (spin gates, short timed waits).
const SPIN_GAP_NS: u64 = 20_000;
/// The same for a wait with a timeout of 0 and for a poll over three or four yields: a loop that does short work
/// between its questions is not a wait.
const ASK_GAP_NS: u64 = 3_000;
/// The shortest wait at a yield whose period is learned.
const LEARN_NS: u64 = 1_000_000;
/// The periods between two such waits that a frame limiter can have.
const PERIOD_NS: std::ops::RangeInclusive<u64> = 2_000_000..=100_000_000;
/// The sleeps keep this far from a learned deadline, on both sides.
const PACE_GUARD_NS: u64 = 150_000;
/// Periods this close together are the same to a clock wait.
const CLOCK_SAME_NS: u64 = 250_000;
/// What a tick the guest read counts as in a yield's registers.
const TICK_MARK: u64 = 0x5449_434b_5449_434b;

/// On Linux/Android, plain `sched_yield()` can park runnable worker threads for tens of milliseconds;
/// after a short unmoved run, switch to a 10 us timed wait until normal back-off takes over.
const SHORT_YIELD_AFTER_NS: u64 = 20_000;
const SHORT_YIELD_SLEEP_NS: u64 = 10_000;

/// Returns `sleep_ns` after applying the Android short-yield safeguard for tight no-progress polling loops.
/// Generic (no game/thread names): leaves normal back-off, progressing yields, and `backoff=0` untouched.
#[inline]
fn short_yield_sleep_ns(
    android_short_yield: bool,
    moved: bool,
    cap_ns: i64,
    backoff_ns: u64,
    run_ns: u64,
) -> u64 {
    if android_short_yield
        && !moved
        && cap_ns != 0
        && backoff_ns == 0
        && run_ns >= SHORT_YIELD_AFTER_NS
    {
        SHORT_YIELD_SLEEP_NS
    } else {
        backoff_ns
    }
}

/// `DM_SPIN`, a comma list: `0` (the spin gate returns at once), `poll=<µs>`, `backoff=0` (off) or
/// `<cap µs>[:<start µs>]` (the longest sleep and the run length after which it starts), `pace=0` (no yield pacing),
/// `sites=<0-4>` (the yields one wait may loop over).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnSpinRules {
    /// The longest sleep; 0: no back-off. A negative one is no limit.
    pub cap_ns: i64,
    /// The run length after which the back-off starts. A negative one is never.
    pub start_ns: i64,
    /// How long a spin wait polls before it yields.
    pub poll_ns: u64,
    /// The different yields one wait may loop over; 0: a yield is compared with the last two only.
    pub sites: u32,
    /// Spin waits yield and sleep.
    pub gate: bool,
    pub pace: bool,
    /// `backoff=` and `poll=` were given (for the log).
    pub backoff_set: bool,
    pub poll_set: bool,
}

impl Default for PnSpinRules {
    fn default() -> Self {
        Self {
            cap_ns: 250_000,
            start_ns: 2_000_000,
            poll_ns: 2_000_000,
            sites: PN_YIELD_SITES as u32,
            gate: true,
            pace: true,
            backoff_set: false,
            poll_set: false,
        }
    }
}

/// As C's `strtoll(s, 0, 10)`: 0 without a number, the nearest `i64` for one that does not fit.
fn number(s: &[u8]) -> i64 {
    let s = s.trim_ascii_start();
    let (negative, digits) = match s {
        [b'-', rest @ ..] => (true, rest),
        [b'+', rest @ ..] => (false, rest),
        _ => (false, s),
    };
    let digits = digits.iter().take_while(|c| c.is_ascii_digit());
    digits.fold(0i64, |v, c| {
        let d = i64::from(c - b'0');
        v.saturating_mul(10)
            .saturating_add(if negative { -d } else { d })
    })
}

impl PnSpinRules {
    fn parse(spec: &[u8]) -> Self {
        let mut rules = Self::default();
        let mut backoff: &[u8] = b"";
        // the lengths the C buffers held
        for token in spec[..spec.len().min(127)].split(|&c| c == b',') {
            if token == b"0" {
                rules.gate = false;
            } else if let Some(v) = token.strip_prefix(b"poll=") {
                let us = number(v);
                rules.poll_set = us >= 0;
                rules.poll_ns = if us >= 0 { us as u64 } else { 2000 }.wrapping_mul(1000);
            } else if let Some(v) = token.strip_prefix(b"backoff=") {
                backoff = &v[..v.len().min(31)];
            } else if token == b"pace=0" {
                rules.pace = false;
            } else if let Some(v) = token.strip_prefix(b"sites=") {
                rules.sites = number(v) as u32;
            }
        }
        if !backoff.is_empty() {
            rules.backoff_set = true;
            rules.cap_ns = number(backoff).wrapping_mul(1000);
            if let Some(colon) = backoff.iter().position(|&c| c == b':') {
                rules.start_ns = number(&backoff[colon + 1..]).wrapping_mul(1000);
            }
        }
        rules
    }

    /// The sleep of a wait that has lasted `run` once it backs off.
    fn sleep(&self, run: u64) -> u64 {
        (run / 8).max(10_000).min(self.cap_ns as u64)
    }

    /// The sleep of a wait that has lasted `run`; 0: a plain yield.
    fn backoff(&self, run: u64) -> u64 {
        if self.cap_ns == 0 || run < self.start_ns as u64 {
            0
        } else {
            self.sleep(run)
        }
    }
}

/// The rules of `DM_SPIN`'s value (null: not set).
///
/// # Safety
///
/// `spec` must be null or a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_spin_rules(spec: *const c_char) -> PnSpinRules {
    if spec.is_null() {
        return PnSpinRules::default();
    }
    // SAFETY: the caller's contract above.
    PnSpinRules::parse(unsafe { CStr::from_ptr(spec) }.to_bytes())
}

/// What a thread has read of the guest's system counter, and what `DM_YIELD_CLOCK` makes of it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnYieldClock {
    /// The thread's reads so far.
    pub reads: u64,
    /// The last four values it was given; 0: none.
    pub ticks: [u64; 4],
    /// 0: clock waits are yields as any other; 1: they back off from their start; 2: they also sleep to a learned end.
    pub mode: u32,
}

/// A run of pure counter reads at one gate, as in nxnative dm_clock_poll.
/// These loops have no SleepThread to drive the usual yielding back-off.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnClockPoll {
    site: u64,
    svc: u64,
    sig: u64,
    start: u64,
    /// Time of the last return to the guest. Update again after sleeping.
    pub ret: u64,
    count: u32,
    is_svc: bool,
}

/// Sleep duration in ns, zero for an ordinary read. Only a GetSystemTick
/// gate increments the SVC count as part of the read.
///
/// # Safety
/// x0 points to the guest's saved x0 through x30.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_clock_poll(
    poll: &mut PnClockPoll,
    rules: &PnSpinRules,
    clock: &PnYieldClock,
    x0: *const u64,
    site: u64,
    svc: u64,
    is_svc: bool,
    now: u64,
) -> u64 {
    let follows = poll.site == site
        && poll.is_svc == is_svc
        && poll.svc.wrapping_add(is_svc as u64) == svc
        && now.wrapping_sub(poll.ret) <= 10_000;
    (poll.site, poll.is_svc, poll.svc, poll.ret) = (site, is_svc, svc, now);
    if !follows || clock.mode == 0 || rules.cap_ns == 0 {
        poll.count = 0;
        return 0;
    }
    // Keep the frame pointer. Ignore only recent tick values in x19..x28.
    let mut regs = unsafe { *x0.add(19).cast::<[u64; 11]>() };
    for reg in &mut regs[..10] {
        if *reg != 0 && clock.ticks.contains(reg) {
            *reg = TICK_MARK;
        }
    }
    let sig = signature(&regs);
    if poll.count == 0 || poll.sig != sig {
        (poll.sig, poll.start, poll.count) = (sig, now, 1);
    } else {
        poll.count = (poll.count + 1).min(16);
    }
    if poll.count < 16 {
        0
    } else {
        rules.sleep(now.wrapping_sub(poll.start))
    }
}

/// What a yield or a spin wait's pass does.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnYieldStep {
    /// The sleep; 0: sched_yield.
    pub sleep_ns: u64,
    /// Not 0: this wait is now paced to a learned period, this one (told once for each wait).
    pub period_ns: u64,
    /// The thread waits; false: it goes on at once, with no host call.
    pub wait: bool,
    /// If no other guest thread is busy, `pn_sched_yield_idle` has the step to take instead.
    pub ask_idle: bool,
}

/// What a thread's yields looked like since `pn_sched_yield_kind` last told it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnYieldKind {
    /// The registers at the last yield, and which of x19-x28 moved from one yield of a run to the next (bit 0: x19).
    regs: [u64; 10],
    changed: u32,
    /// When the first of these yields came.
    since: u64,
    /// The runs of yields with no other SVC between them.
    runs: u64,
    yields: u64,
    /// The yields that made progress.
    moved: u64,
    /// The guest's own time between two yields of a run, together.
    work_ns: u64,
    /// The longest wait.
    longest_ns: u64,
}

impl PnYieldKind {
    fn note(&mut self, regs: &[u64; 10], same_run: bool, moved: bool, work: u64, now: u64) {
        if self.yields == 0 {
            self.since = now;
        }
        self.yields += 1;
        self.moved += u64::from(moved);
        if same_run {
            self.work_ns = self.work_ns.wrapping_add(work);
            for (i, (old, new)) in self.regs.iter().zip(regs).enumerate() {
                self.changed |= u32::from(old != new) << i;
            }
        } else {
            self.runs += 1;
        }
        self.regs = *regs;
    }

    /// The line's text at `now`; the counts start again.
    fn tell(&mut self, now: u64) -> String {
        let steps = self.yields.saturating_sub(self.runs).max(1);
        let mut s = format!(
            "{} in {:.1} s and {} runs, {}% of them progress, {:.1} us of guest work between two, longest wait {:.2} ms, registers that moved:",
            self.yields,
            now.wrapping_sub(self.since) as f64 / 1e9,
            self.runs,
            self.moved * 100 / self.yields.max(1),
            self.work_ns as f64 / steps as f64 / 1e3,
            self.longest_ns as f64 / 1e6,
        );
        for i in (0..10).filter(|i| self.changed >> i & 1 != 0) {
            let _ = write!(s, " x{}", 19 + i);
        }
        if self.changed == 0 {
            s.push_str(" none");
        }
        let regs = self.regs;
        *self = Self {
            regs,
            ..Self::default()
        };
        s
    }
}

/// A thread's current waits; all zeroes at its start. Only the thread itself uses it, and C reads none of it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnYieldWait {
    /// The run of yields: the thread's SVC count at its last step, when it began, and when `yield_begin` began it (not
    /// a short timed wait).
    svc: u64,
    t0: u64,
    t0_yield: u64,
    /// The caller's registers at the last two yields.
    sig: u64,
    sig2: u64,
    sites: PnYieldSites,
    /// A step of this run came after more than `ASK_GAP_NS` of guest work.
    worked: bool,
    /// When the run began by the last two yields alone: what counts once the loop worked, and what pacing learns from.
    t0_two: u64,
    /// When the last yield or timed-out short wait returned.
    ret: u64,
    /// The last step was a wait with a timeout of 0; what it asked with, and the one before it.
    asked: bool,
    ask_sig: u64,
    ask_sig2: u64,
    /// The spin wait: the SVC count at its passes, when it began, when the last pass returned.
    spin_svc: u64,
    spin_t0: u64,
    spin_ret: u64,
    /// The last wait of 1 ms or more at a yield: its registers, when it ended, the last periods between such waits with
    /// the same registers (`periods` of them so far), and the run last paced.
    long_sig: u64,
    long_end: u64,
    period: [u64; 4],
    paced_t0: u64,
    periods: u32,
    seen: PnYieldKind,
    /// Clock waits: the clock reads and the SVC count at the last yield, and the run's yields with the ticks left out.
    clock_reads: u64,
    yield_svc: u64,
    tick_sites: PnYieldSites,
    /// This run has slept to a predicted end; when that sleep returned (0: no yield since), and how much earlier than
    /// learned the next one ends, after one that may have been late.
    predicted: bool,
    woke: u64,
    early: u64,
}

/// What the clock says of a yield.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClockYield {
    No,
    /// The wait's registers stay.
    Stable,
    /// Only ticks moved in them.
    Ticks,
}

/// The registers a loop keeps while it waits, as one number.
fn signature<'a>(regs: impl IntoIterator<Item = &'a u64>) -> u64 {
    regs.into_iter().fold(0xcbf2_9ce4_8422_2325, |h: u64, r| {
        (h ^ r).wrapping_mul(0x100_0000_01b3)
    })
}

impl PnYieldWait {
    /// A step that follows a wait with a timeout of 0 goes on with its run only within `ASK_GAP_NS`, whatever kind of
    /// step it is: a loop that asks, works and yields is not a wait.
    fn after_ask(&mut self, now: u64) {
        if std::mem::take(&mut self.asked) && now.wrapping_sub(self.ret) > ASK_GAP_NS {
            self.svc = 0;
        }
    }

    fn yield_begin(
        &mut self,
        rules: &PnSpinRules,
        regs: &[u64; 10],
        svc: u64,
        now: u64,
        clock: &PnYieldClock,
    ) -> PnYieldStep {
        self.after_ask(now);
        let sig = signature(regs);
        let same_run = self.svc.wrapping_add(1) == svc;
        let work = now.wrapping_sub(self.ret);
        self.worked = same_run && (self.worked || work > ASK_GAP_NS);
        // the last two yields are compared whatever came between, the ones before them only in a loop that just asks
        let new = rules.sites == 0 || self.sites.moved(same_run, sig, rules.sites);
        let further = same_run && self.sig != sig && self.sig2 != sig;
        let moved = further && (new || self.worked);
        let kind = self.clock_yield(clock, regs, sig, svc, same_run, moved);
        let ticks = kind == ClockYield::Ticks;
        let (further, moved) = (further && !ticks, moved && !ticks);
        self.seen.note(regs, same_run, moved, work, now);
        if !same_run || further {
            self.prediction_ends();
            // the last run ended at the last yield's return; pacing learns from waits that a yield began
            if self.t0_two == self.t0_yield && self.ret >= self.t0_two.wrapping_add(LEARN_NS) {
                self.learn();
            }
            self.t0_two = now;
            self.t0_yield = now;
        }
        if !same_run || moved {
            self.t0 = now;
            self.worked = false;
        } else if self.worked {
            self.t0 = self.t0_two;
        }
        self.svc = svc;
        self.sig2 = self.sig;
        self.sig = sig;
        if moved {
            return PnYieldStep::default();
        }
        let run = now.wrapping_sub(self.t0);
        if kind != ClockYield::No && rules.cap_ns != 0 {
            return self.clock_step(rules, kind, clock.mode, run, now);
        }
        let base_sleep = rules.backoff(run);
        let sleep = short_yield_sleep_ns(
            cfg!(target_os = "android"),
            false,
            rules.cap_ns,
            base_sleep,
            run,
        );
        let mut step = self.paced(rules, sleep, now);
        step.ask_idle = rules.cap_ns != 0 && rules.pace && base_sleep == 0 && run >= YIELD_IDLE_NS;
        step
    }

    /// Whether this yield is a clock wait's: the thread's last step was a yield as well and it read the clock since.
    fn clock_yield(
        &mut self,
        clock: &PnYieldClock,
        regs: &[u64; 10],
        sig: u64,
        svc: u64,
        same_run: bool,
        moved: bool,
    ) -> ClockYield {
        if clock.mode == 0 {
            return ClockYield::No;
        }
        let read = std::mem::replace(&mut self.clock_reads, clock.reads) != clock.reads;
        let follows = std::mem::replace(&mut self.yield_svc, svc).wrapping_add(1) == svc;
        let mut masked = *regs;
        for r in masked.iter_mut().filter(|r| read && **r != 0) {
            if clock.ticks.contains(r) {
                *r = TICK_MARK;
            }
        }
        let has_ticks = masked != *regs;
        let without = if has_ticks { signature(&masked) } else { sig };
        // as the registers themselves: a loop that works between its yields is compared with the last two only
        let recent = self.tick_sites.sig[..(self.tick_sites.n as usize).min(2)].contains(&without);
        let new = self
            .tick_sites
            .moved(same_run, without, PN_YIELD_SITES as u32);
        if !(same_run && follows && read) {
            ClockYield::No
        } else if !moved {
            ClockYield::Stable
        } else if has_ticks && !new && (recent || !self.worked) {
            ClockYield::Ticks
        } else {
            ClockYield::No
        }
    }

    /// A clock wait's step: it backs off from its start, and with mode 2 sleeps once to just before its learned end.
    fn clock_step(
        &mut self,
        rules: &PnSpinRules,
        kind: ClockYield,
        mode: u32,
        run: u64,
        now: u64,
    ) -> PnYieldStep {
        let step = |sleep_ns, period_ns| PnYieldStep {
            sleep_ns,
            period_ns,
            wait: true,
            ask_idle: false,
        };
        if kind == ClockYield::Ticks {
            return step(rules.sleep(run), 0);
        }
        if self.predicted {
            if self.woke == 0 {
                self.woke = self.ret;
            }
            // plain yields around the end, then the back-off from there
            let past = now.wrapping_sub(self.woke);
            let late = past.checked_sub(2 * PACE_GUARD_NS);
            return step(late.map_or(0, |late| rules.sleep(late)), 0);
        }
        if mode >= 2
            && rules.pace
            && let Some(period) = self.steady_period()
        {
            let end = self
                .long_end
                .wrapping_add(period.saturating_sub(self.early));
            if end > now.wrapping_add(2 * PACE_GUARD_NS) {
                (self.predicted, self.woke, self.paced_t0) = (true, 0, self.t0);
                return step(end - PACE_GUARD_NS - now, period);
            }
        }
        self.paced(rules, rules.sleep(run), now)
    }

    /// The shorter of the last two periods of the wait with these registers, when the last three agree.
    fn steady_period(&self) -> Option<u64> {
        if self.periods < 3 || self.sig != self.long_sig {
            return None;
        }
        let last =
            [1, 2, 3].map(|back| self.period[(self.periods.wrapping_sub(back)) as usize & 3]);
        let (least, most) = (last.iter().min()?, last.iter().max()?);
        (most - least <= CLOCK_SAME_NS).then(|| last[0].min(last[1]))
    }

    /// The run is over. A wait that ended at the first look after its predicted sleep may have ended late: the next sleep
    /// is shorter by twice the guard, as periods learned from waits the back-off ended carry their lateness. Twice in a
    /// row the period has changed, and is learned again.
    fn prediction_ends(&mut self) {
        if !std::mem::take(&mut self.predicted) {
            return;
        }
        if self.woke != 0 {
            self.early = 0;
        } else if self.early == 0 {
            self.early = 2 * PACE_GUARD_NS;
        } else {
            self.early = 0;
            self.periods = 0;
        }
    }

    /// A short timed wait → the timeout to wait with.
    fn poll_begin(&mut self, rules: &PnSpinRules, svc: u64, now: u64, timeout: i64) -> i64 {
        self.after_ask(now);
        let work = now.wrapping_sub(self.ret);
        self.worked |= work > ASK_GAP_NS;
        if self.svc.wrapping_add(1) != svc || work > SPIN_GAP_NS {
            self.t0 = now;
            self.t0_two = now;
            self.worked = false;
        } else if self.worked {
            self.t0 = self.t0_two;
        }
        self.svc = svc;
        let sleep = rules.backoff(now.wrapping_sub(self.t0));
        if sleep <= timeout as u64 {
            timeout
        } else {
            sleep as i64
        }
    }

    /// A wait with a timeout of 0 → the timeout to wait with.
    fn ask_begin(
        &mut self,
        rules: &PnSpinRules,
        regs: &[u64; 31],
        what: u64,
        svc: u64,
        now: u64,
    ) -> u64 {
        let sig = signature(regs[19..29].iter().chain([&regs[30], &what]));
        let same_run = self.svc.wrapping_add(1) == svc && now.wrapping_sub(self.ret) <= ASK_GAP_NS;
        if !same_run || (self.ask_sig != sig && self.ask_sig2 != sig) {
            self.t0 = now;
            self.t0_two = now;
            self.worked = false;
        }
        self.svc = svc;
        self.asked = true;
        self.ask_sig2 = self.ask_sig;
        self.ask_sig = sig;
        rules.backoff(now.wrapping_sub(self.t0))
    }

    /// The last run was a wait that ended at `self.ret`: learns the period of waits that recur with the same registers.
    fn learn(&mut self) {
        let (sig, end) = (self.sig, self.ret);
        let period = end.wrapping_sub(self.long_end);
        if sig == self.long_sig
            && self.long_end != 0
            && end > self.long_end
            && PERIOD_NS.contains(&period)
        {
            self.period[self.periods as usize & 3] = period;
            self.periods = self.periods.wrapping_add(1);
        } else {
            self.periods = 0;
        }
        self.long_sig = sig;
        self.long_end = end;
    }

    /// The step of a wait that would sleep `sleep`, shortened at a learned deadline.
    fn paced(&mut self, rules: &PnSpinRules, mut sleep: u64, now: u64) -> PnYieldStep {
        let mut period_ns = 0;
        if rules.pace && sleep != 0 && self.periods >= 3 && self.sig == self.long_sig {
            let known = &self.period[..self.periods.min(4) as usize];
            let period = known.iter().copied().fold(u64::MAX, u64::min);
            let deadline = self.long_end.wrapping_add(period);
            let guarded = now.wrapping_add(PACE_GUARD_NS);
            if guarded < deadline {
                if guarded.wrapping_add(sleep) > deadline {
                    sleep = deadline - guarded;
                }
            } else if now < deadline.wrapping_add(PACE_GUARD_NS) {
                sleep = 0;
            }
            if self.paced_t0 != self.t0 {
                self.paced_t0 = self.t0;
                period_ns = period;
            }
        }
        PnYieldStep {
            sleep_ns: sleep,
            period_ns,
            wait: true,
            ask_idle: false,
        }
    }

    /// The thread's step returned at `ret` → until when it counts as waiting, 0 when it does not.
    fn waits_until(t0: u64, ret: u64) -> u64 {
        if ret.wrapping_sub(t0) >= YIELD_IDLE_NS {
            ret.wrapping_add(SPIN_GAP_NS)
        } else {
            0
        }
    }
}

/// A yield SVC at `now`, the thread's `svc`th; `x19`: the caller's x19-x28.
///
/// # Safety
///
/// `x19` must point to 10 registers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_yield_begin(
    w: &mut PnYieldWait,
    rules: &PnSpinRules,
    x19: *const u64,
    svc: u64,
    now: u64,
    clock: &PnYieldClock,
) -> PnYieldStep {
    // SAFETY: the caller's contract above.
    w.yield_begin(rules, unsafe { &*x19.cast() }, svc, now, clock)
}

/// The same yield's step when no other guest thread is busy (`ask_idle`): it backs off before the back-off's start.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_yield_idle(
    w: &mut PnYieldWait,
    rules: &PnSpinRules,
    now: u64,
) -> PnYieldStep {
    let sleep = rules.sleep(now.wrapping_sub(w.t0));
    w.paced(rules, sleep, now)
}

/// The yield returns at `ret`; `waited`: its step's `wait`. Returns until when the thread counts as waiting, not busy
/// (0: it is busy).
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_yield_end(w: &mut PnYieldWait, waited: bool, ret: u64) -> u64 {
    w.ret = ret;
    if waited {
        w.seen.longest_ns = w.seen.longest_ns.max(ret.wrapping_sub(w.t0));
        PnYieldWait::waits_until(w.t0, ret)
    } else {
        0
    }
}

/// Writes what the thread's yields looked like since the last call into `out`, for the log: progress or a wait, which
/// registers moved, how much the guest did between two. It tells a loop that only asks from one that works.
///
/// # Safety
///
/// `out` must point to `cap` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_yield_kind(w: &mut PnYieldWait, out: *mut c_char, cap: usize) {
    let s = w.seen.tell(w.ret);
    if cap == 0 {
        return;
    }
    let n = s.len().min(cap - 1);
    // SAFETY: n < cap, the caller's contract above.
    unsafe {
        std::ptr::copy_nonoverlapping(s.as_ptr().cast(), out, n);
        *out.add(n) = 0;
    }
}

/// A pass of a spin wait at `now`, after the thread's `svc`th SVC.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_spin_begin(
    w: &mut PnYieldWait,
    rules: &PnSpinRules,
    svc: u64,
    now: u64,
) -> PnYieldStep {
    if w.spin_svc != svc || now.wrapping_sub(w.spin_ret) > SPIN_GAP_NS {
        w.spin_t0 = now;
    }
    w.spin_svc = svc;
    let run = now.wrapping_sub(w.spin_t0);
    if !rules.gate || run < rules.poll_ns {
        return PnYieldStep::default();
    }
    PnYieldStep {
        sleep_ns: rules.backoff(run),
        wait: true,
        ..PnYieldStep::default()
    }
}

/// The pass returns at `ret` → until when the thread counts as waiting (a waiting spin is not busy), or 0.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_spin_end(w: &mut PnYieldWait, ret: u64) -> u64 {
    w.spin_ret = ret;
    PnYieldWait::waits_until(w.spin_t0, ret)
}

/// A short timed wait at `now`, the thread's `svc`th SVC → the timeout to wait with: the guest's `timeout`, or the
/// back-off's sleep when that is longer. `x0` (the caller's x0-x30) and `what` (the handle or address it waits on) are
/// for a timeout of 0.
///
/// # Safety
///
/// `x0` must point to 31 registers when `timeout` is 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_poll_begin(
    w: &mut PnYieldWait,
    rules: &PnSpinRules,
    x0: *const u64,
    what: u64,
    svc: u64,
    now: u64,
    timeout: i64,
) -> i64 {
    if timeout == 0 {
        // SAFETY: the caller's contract above.
        w.ask_begin(rules, unsafe { &*x0.cast() }, what, svc, now) as i64
    } else {
        w.poll_begin(rules, svc, now, timeout)
    }
}

/// The wait timed out at `ret`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_poll_timed_out(w: &mut PnYieldWait, ret: u64) {
    w.ret = ret;
}

/// The wait was signalled, or failed: that ends the run, the loop moves on.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_poll_woken(w: &mut PnYieldWait) {
    w.svc = 0;
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: PnSpinRules = PnSpinRules {
        cap_ns: 250_000,
        start_ns: 2_000_000,
        poll_ns: 2_000_000,
        sites: 4,
        gate: true,
        pace: true,
        backoff_set: false,
        poll_set: false,
    };

    /// A guest thread on a clock that moves by its sleeps, 1 µs for each plain yield, and what the test adds.
    struct Thread {
        w: PnYieldWait,
        rules: PnSpinRules,
        svc: u64,
        now: u64,
        /// No other guest thread is busy.
        idle: bool,
        sleeps: Vec<u64>,
        paced: Vec<u64>,
        clock: PnYieldClock,
    }

    impl Thread {
        fn new(rules: PnSpinRules, idle: bool) -> Self {
            Self {
                w: PnYieldWait::default(),
                rules,
                svc: 100,
                now: 1_000_000_000,
                idle,
                sleeps: Vec::new(),
                paced: Vec::new(),
                clock: PnYieldClock::default(),
            }
        }

        /// The guest reads the counter → its value.
        fn reads(&mut self) -> u64 {
            let tick = self.now * 12 / 625;
            self.clock.ticks[self.clock.reads as usize & 3] = tick;
            self.clock.reads += 1;
            tick
        }

        /// A wait that reads the clock and yields until `end`; how late it ended.
        fn clock_wait(&mut self, end: u64) -> u64 {
            self.svc += 1;
            loop {
                self.reads();
                if self.now >= end {
                    return self.now - end;
                }
                self.yields(1);
            }
        }

        fn take(&mut self, step: PnYieldStep) {
            if step.period_ns != 0 {
                self.paced.push(step.period_ns);
            }
            if step.sleep_ns != 0 {
                self.sleeps.push(step.sleep_ns);
                self.now += step.sleep_ns;
            } else if step.wait {
                self.now += 1000;
            }
        }

        /// One yield with `x19` in that register; whether it waited, and until when the thread counts as waiting.
        fn yields(&mut self, x19: u64) -> (bool, u64) {
            self.svc += 1;
            let regs = [x19, 0, 0, 0, 0, 0, 0, 0, 0, 7];
            self.yields_with(regs)
        }

        fn yields_with(&mut self, regs: [u64; 10]) -> (bool, u64) {
            let mut step =
                (self.w).yield_begin(&self.rules, &regs, self.svc, self.now, &self.clock);
            if step.ask_idle && self.idle {
                step = pn_sched_yield_idle(&mut self.w, &self.rules, self.now);
            }
            self.take(step);
            let until = pn_sched_yield_end(&mut self.w, step.wait, self.now);
            (step.wait, until)
        }

        /// The length of a new run of yields when its first sleep came, within 3 ms.
        fn first_sleep(&mut self) -> Option<u64> {
            self.svc += 1;
            let (t0, n) = (self.now, self.sleeps.len());
            while self.now - t0 < 3_000_000 {
                let run = self.now - t0;
                self.yields(1);
                if self.sleeps.len() > n {
                    return Some(run);
                }
            }
            None
        }

        /// One short timed wait of 500 ns that times out at once; whether its timeout was the back-off's sleep.
        fn poll(&mut self) -> bool {
            self.svc += 1;
            let to = self.w.poll_begin(&self.rules, self.svc, self.now, 500);
            pn_sched_poll_timed_out(&mut self.w, self.now);
            to != 500
        }

        /// A run of short waits every 10 µs up to the back-off's start.
        fn poll_run(&mut self) {
            self.now += 30_000;
            for _ in 0..200 {
                assert!(!self.poll());
                self.now += 10_000;
            }
            assert!(self.poll(), "at exactly 2 ms");
        }

        /// One wait with a timeout of 0 on `what`, unanswered, with `x19` and the return address; whether it waited.
        fn asks(&mut self, x19: u64, lr: u64, what: u64) -> bool {
            self.svc += 1;
            let mut regs = [0u64; 31];
            (regs[19], regs[30]) = (x19, lr);
            let (rules, x0) = (&self.rules, regs.as_ptr());
            // SAFETY: x0 points to the 31 registers above.
            let to =
                unsafe { pn_sched_poll_begin(&mut self.w, rules, x0, what, self.svc, self.now, 0) };
            self.now += to as u64;
            pn_sched_poll_timed_out(&mut self.w, self.now);
            to != 0
        }

        /// How long a loop asked, `gap` of work between two questions, before it waited for real; within 5 ms.
        fn asked(&mut self, gap: u64, mut ask: impl FnMut(&mut Self, u64) -> bool) -> Option<u64> {
            self.now += 100_000;
            let t0 = self.now;
            for i in 0.. {
                let run = self.now - t0;
                if run >= 5_000_000 {
                    break;
                }
                if ask(self, i) {
                    return Some(run);
                }
                self.now += gap;
            }
            None
        }

        /// A pass of a spin wait; whether it gave the core up, and until when the thread counts as waiting.
        fn spin(&mut self) -> (bool, u64) {
            let step = pn_sched_spin_begin(&mut self.w, &self.rules, self.svc, self.now);
            self.take(step);
            (step.wait, pn_sched_spin_end(&mut self.w, self.now))
        }
    }

    #[test]
    fn the_switch_is_read_as_c_did() {
        let parse = |s: &str| PnSpinRules::parse(s.as_bytes());
        assert_eq!(parse(""), RULES);
        assert_eq!(parse("on,,1,pace=1, 0"), RULES);
        assert!(!parse("0").gate);
        assert!(!parse("poll=5,pace=0").pace);
        assert_eq!(parse("sites=2,0").sites, 2);
        assert_eq!(parse("sites=0").sites, 0);
        let poll = |s| (parse(s).poll_ns, parse(s).poll_set);
        assert_eq!(poll("poll=50"), (50_000, true));
        assert_eq!(poll("poll="), (0, true));
        assert_eq!(poll("poll=-1"), (2_000_000, false));
        let backoff = |s| (parse(s).cap_ns, parse(s).start_ns, parse(s).backoff_set);
        assert_eq!(backoff("backoff=0"), (0, 2_000_000, true));
        assert_eq!(backoff("backoff=100x"), (100_000, 2_000_000, true));
        assert_eq!(backoff("backoff= +100:500"), (100_000, 500_000, true));
        assert_eq!(backoff("backoff=-1:-2"), (-1000, -2000, true));
        assert_eq!(
            backoff("backoff=100:500,backoff=70"),
            (70_000, 2_000_000, true)
        );
        assert_eq!(
            backoff("backoff=100:500,backoff="),
            (250_000, 2_000_000, false)
        );
        assert_eq!(number(b"99999999999999999999"), i64::MAX);
        assert_eq!(number(b"-99999999999999999999"), i64::MIN);
        // SAFETY: null is allowed, and the other is a C string.
        unsafe {
            assert_eq!(pn_sched_spin_rules(std::ptr::null()), RULES);
            assert_eq!(pn_sched_spin_rules(c"sites=3".as_ptr()).sites, 3);
        }
    }

    #[test]
    fn sleeps_are_an_eighth_of_the_wait_between_10_us_and_the_cap() {
        for (run, sleep) in [(1_999_999, 0), (2_000_000, 250_000), (30_000_000, 250_000)] {
            assert_eq!(RULES.backoff(run), sleep);
        }
        assert_eq!(RULES.sleep(50_000), 10_000);
        assert_eq!(RULES.sleep(160_000), 20_000);
        let at = |spec: &str, run| PnSpinRules::parse(spec.as_bytes()).backoff(run);
        assert_eq!(at("backoff=0", 1 << 40), 0);
        assert_eq!(at("backoff=5:0", 0), 5_000, "the cap also below 10 µs");
        assert_eq!(at("backoff=-1", 80_000_000), 10_000_000, "no cap");
        assert_eq!(at("backoff=250:-1", 1 << 40), 0, "never starts");
    }

    #[test]
    fn yields_back_off_after_2_ms_beside_a_busy_thread_and_after_50_us_alone() {
        assert_eq!(Thread::new(RULES, false).first_sleep(), Some(2_000_000));
        assert_eq!(Thread::new(RULES, true).first_sleep(), Some(50_000));
        let rules = |s: &str| PnSpinRules::parse(s.as_bytes());
        assert_eq!(
            Thread::new(rules("pace=0"), true).first_sleep(),
            Some(2_000_000)
        );
        assert_eq!(Thread::new(rules("backoff=0"), true).first_sleep(), None);
    }

    #[test]
    fn yields_that_move_on_return_at_once() {
        let mut t = Thread::new(RULES, true);
        t.yields(1);
        for i in 2..5000 {
            t.now += 60_000;
            assert_eq!(t.yields(i), (false, 0));
        }
    }

    #[test]
    fn a_poll_over_up_to_four_places_waits() {
        // how many of 90 yields over `n` places wait: the first begins the run
        let waits = |rules, n: u64| {
            let mut t = Thread::new(rules, false);
            (0..90).filter(|i| t.yields(i % n).0).count()
        };
        assert_eq!(waits(RULES, 1), 90);
        assert_eq!(waits(RULES, 2), 89);
        assert_eq!(waits(RULES, 3), 88);
        assert_eq!(waits(RULES, 4), 87);
        assert_eq!(waits(RULES, 5), 1);
        assert_eq!(waits(PnSpinRules { sites: 0, ..RULES }, 3), 1);
    }

    /// A loop of `steps` yields, `work` of guest time before each and `x19(step)` in that register, while other
    /// threads are busy → how long it took, and its sleeps.
    fn guest_loop(
        rules: PnSpinRules,
        steps: u64,
        work: u64,
        x19: impl Fn(u64) -> u64,
    ) -> (u64, usize) {
        let mut t = Thread::new(rules, false);
        let t0 = t.now;
        for i in 0..steps {
            t.now += work;
            t.yields(x19(i));
        }
        (t.now - t0, t.sleeps.len())
    }

    #[test]
    fn a_loop_that_only_asks_at_three_places_sleeps_and_ends_on_time() {
        // one second of a loop that asks at three places in turn: a flag, a queue, a clock
        let ask = |rules| {
            let mut t = Thread::new(rules, false);
            let (t0, mut yields) = (t.now, 0);
            while t.now - t0 < 1_000_000_000 {
                t.now += 300;
                t.yields(yields % 3);
                yields += 1;
            }
            (yields, t.now - t0 - 1_000_000_000)
        };
        let (yields, late) = ask(RULES);
        assert!(
            yields < 6_000 && late <= 250_000,
            "{yields}, {late} ns late"
        );
        let (before, _) = ask(PnSpinRules { sites: 0, ..RULES });
        assert!(before > 3_000_000, "{before}");
    }

    #[test]
    fn a_handoff_at_three_places_under_2_ms_is_not_delayed() {
        assert_eq!(guest_loop(RULES, 1_500, 300, |i| i % 3).1, 0);
    }

    #[test]
    fn work_between_yields_keeps_its_speed() {
        // a grid walk (cell x and y), a list of 94,263 items, a loop over three states with its counter in memory
        for (steps, work, x19) in [
            (
                40_000,
                200,
                (|i| i % 112 + ((i / 112) << 32)) as fn(u64) -> u64,
            ),
            (94_263, 1_000, |i| 0x1000_0000 - i * 0x18),
            (40_000, 3_001, |i| i % 3),
        ] {
            let (took, sleeps) = guest_loop(RULES, steps, work, x19);
            assert_eq!(sleeps, 0);
            assert!(took <= steps * work + 3_000, "{took}");
        }
    }

    #[test]
    fn work_at_one_place_of_a_cycle_keeps_its_speed() {
        // work before the first yield of each pass only; the counter is in memory
        for pass in [&[1, 1, 2][..], &[1, 2, 1, 3], &[1, 2, 3, 4], &[1, 2, 3]] {
            let mut t = Thread::new(RULES, false);
            let t0 = t.now;
            for _ in 0..1000 {
                t.now += 100_000;
                for &x19 in pass {
                    t.yields(x19);
                }
            }
            assert!(t.sleeps.is_empty(), "{pass:?}");
            assert!(t.now - t0 <= 1000 * (100_000 + 1000 * pass.len() as u64));
        }
        // a poll over three places, then work with a yield at one of them
        let mut t = Thread::new(RULES, false);
        for i in 0..9_000 {
            t.yields(i % 3);
        }
        let slept = t.sleeps.len();
        for _ in 0..15 {
            t.now += 100_000;
            t.yields(2);
        }
        assert!(slept > 0 && t.sleeps.len() == slept);
        // a short timed wait after work, then a yield at one of three places
        let mut t = Thread::new(RULES, false);
        for i in 0..3000 {
            t.now += 15_000;
            assert!(!t.poll());
            t.now += 2_000;
            t.yields(i % 3);
        }
        assert!(t.sleeps.is_empty());
    }

    #[test]
    fn a_poll_over_three_places_leaves_a_learned_period_alone() {
        let mut t = Thread::new(RULES, false);
        let mut end = t.now;
        for frame in 0..20 {
            t.svc += 1;
            let (t0, mut i) = (t.now, 0);
            while t.now - t0 < 5_000_000 {
                t.now += 300;
                t.yields(10 + i % 3);
                i += 1;
            }
            t.svc += 1;
            let deadline = (end + 33_300_000).max(t.now);
            while t.now < deadline {
                t.yields(1);
            }
            end = t.now;
            assert!(
                frame < 8 || end - deadline <= 5_000,
                "frame {frame}: {}",
                end - deadline
            );
        }
        assert!(!t.paced.is_empty());
    }

    #[test]
    fn a_limiter_that_begins_as_a_poll_over_three_places_is_learned() {
        let mut t = Thread::new(RULES, false);
        let mut end = t.now;
        for frame in 0..20 {
            t.now += 2_000_000;
            t.svc += 1;
            for x19 in [1, 2, 3, 1] {
                t.yields(x19);
            }
            let deadline = end + 16_680_000;
            while t.now < deadline {
                t.yields(3);
            }
            end = t.now;
            assert!(frame < 8 || end - deadline <= 5_000, "frame {frame}");
        }
        assert!(!t.paced.is_empty());
    }

    #[test]
    fn the_log_tells_a_count_from_a_wait() {
        let mut t = Thread::new(RULES, false);
        let mut tell = |x19: fn(u64) -> u64| {
            t.svc += 1;
            for i in 0..1000 {
                t.now += 400;
                t.yields(x19(i));
            }
            let mut out = [1 as c_char; 200];
            // SAFETY: out has 200 bytes, and the call ends the text with a 0.
            unsafe {
                pn_sched_yield_kind(&mut t.w, out.as_mut_ptr(), out.len());
                CStr::from_ptr(out.as_ptr()).to_str().unwrap().to_owned()
            }
        };
        assert_eq!(
            tell(|i| i),
            "1000 in 0.0 s and 1 runs, 99% of them progress, 0.4 us of guest work between two, longest wait 0.00 ms, registers that moved: x19"
        );
        assert_eq!(
            tell(|_| 7),
            "1000 in 0.0 s and 1 runs, 0% of them progress, 0.4 us of guest work between two, longest wait 1.40 ms, registers that moved: none"
        );
    }

    #[test]
    fn a_thread_counts_as_waiting_from_50_us_on() {
        let mut t = Thread::new(RULES, false);
        t.svc += 1;
        for i in 1..=60 {
            let until = if i >= 50 { t.now + 21_000 } else { 0 };
            assert_eq!(t.yields(1), (true, until), "yield {i}");
        }
    }

    #[test]
    fn a_frame_limiter_ends_on_time_once_its_period_is_learned() {
        for idle in [true, false] {
            let mut t = Thread::new(RULES, idle);
            let mut end = t.now;
            for frame in 0..40 {
                t.now += 2_000_000;
                t.svc += 1;
                let deadline = end + 16_680_000;
                while t.now < deadline {
                    t.yields(1);
                }
                end = t.now;
                assert!(frame < 8 || end - deadline <= 5_000, "frame {frame}");
            }
            // told once for each wait
            assert!((32..40).contains(&t.paced.len()), "{}", t.paced.len());
            assert!(t.paced.iter().all(|p| (16_680_000..17_000_000).contains(p)));
            assert!(!t.sleeps.is_empty());
        }
    }

    #[test]
    fn clock_polls_ignore_changing_ticks_but_require_one_tight_loop() {
        for is_svc in [false, true] {
            let mut poll = PnClockPoll::default();
            let mut clock = PnYieldClock {
                mode: 1,
                ..Default::default()
            };
            let mut regs = [0u64; 31];
            let rules = clocked(1).rules;
            let mut now = 100_000;
            let mut svc = 42;
            for i in 0..32 {
                clock.ticks[0] = 9_000_000 + i;
                regs[19] = clock.ticks[0];
                svc += is_svc as u64;
                let sleep = unsafe {
                    pn_sched_clock_poll(
                        &mut poll,
                        &rules,
                        &clock,
                        regs.as_ptr(),
                        3,
                        svc,
                        is_svc,
                        now,
                    )
                };
                assert_eq!(sleep != 0, i >= 16);
                assert!(sleep <= rules.cap_ns as u64);
                poll.ret = now + sleep;
                now = poll.ret + 2_000;
            }
            for change in 0..6 {
                let (mut p, mut r, mut c) = (poll, regs, clock);
                let (mut site, mut n, mut t) = (3, svc + is_svc as u64, now);
                match change {
                    0 => site += 1,
                    1 => n += 1,
                    2 => t += 10_001,
                    3 => r[22] += 1,
                    4 => r[29] += 1,
                    _ => c.mode = 0,
                }
                assert_eq!(
                    unsafe {
                        pn_sched_clock_poll(&mut p, &rules, &c, r.as_ptr(), site, n, is_svc, t)
                    },
                    0
                );
            }
        }
    }

    fn clocked(mode: u32) -> Thread {
        let mut t = Thread::new(RULES, false);
        t.clock.mode = mode;
        t
    }

    #[test]
    fn a_wait_that_reads_the_clock_backs_off_from_its_start() {
        for (mode, waits) in [(0, false), (1, true), (2, true)] {
            let mut t = clocked(mode);
            let end = t.now + 1_000_000;
            t.clock_wait(end);
            let early = cfg!(not(target_os = "android"));
            assert_eq!(!t.sleeps.is_empty(), waits || !early, "mode {mode}");
        }
        let mut t = clocked(2);
        t.rules.cap_ns = 0;
        let end = t.now + 5_000_000;
        t.clock_wait(end);
        assert!(t.sleeps.is_empty(), "the back-off is off");
        // no read between two yields: a handoff as before
        let mut t = clocked(2);
        assert_eq!(
            t.first_sleep().is_some_and(|run| run < 1_900_000),
            cfg!(target_os = "android")
        );
    }

    /// Yields that keep the last tick in a register, and `work` in another.
    fn tick_loop(t: &mut Thread, passes: u64, work: impl Fn(u64) -> u64) -> usize {
        t.svc += 1;
        (0..passes)
            .filter(|&i| {
                let tick = t.reads();
                t.svc += 1;
                t.now += 200;
                t.yields_with([1, tick, work(i), 0, 0, 0, 0, 0, 0, 7]).0
            })
            .count()
    }

    #[test]
    fn ticks_kept_in_registers_are_no_progress_but_a_counter_beside_them_is() {
        let mut t = clocked(1);
        assert_eq!(tick_loop(&mut t, 500, |_| 5), 500);
        assert!(t.sleeps.len() > 400);
        let mut t = clocked(0);
        assert_eq!(tick_loop(&mut t, 500, |_| 5), 1, "off: progress at each");
        for mode in [1, 2] {
            let mut t = clocked(mode);
            assert_eq!(tick_loop(&mut t, 500, |i| i + 9), 1, "work");
            assert!(t.sleeps.is_empty() && t.paced.is_empty());
        }
    }

    #[test]
    fn a_real_handoff_between_two_waits_starts_another_run() {
        let mut t = clocked(1);
        for _ in 0..50 {
            t.svc += 5; // other calls came between
            t.reads();
            t.yields(1);
        }
        assert!(t.sleeps.is_empty());
        // short waits between the yields: not two yields in a row
        t.svc += 5;
        for _ in 0..20 {
            t.reads();
            t.yields(1);
            t.poll();
        }
        assert!(t.sleeps.is_empty());
    }

    #[test]
    fn a_steady_clock_wait_sleeps_once_to_just_before_its_end() {
        const FRAME: u64 = 16_683_000;
        let mut t = clocked(2);
        let mut end = t.now + FRAME;
        for frame in 0..40 {
            let (paced, sleeps) = (t.paced.len(), t.sleeps.len());
            let late = t.clock_wait(end);
            if frame >= 10 {
                assert!(late <= 10_000, "frame {frame}: {late} ns late");
                assert_eq!(t.paced.len(), paced + 1);
                let slept: Vec<u64> = t.sleeps[sleeps..].to_vec();
                assert!(
                    slept.iter().filter(|&&s| s > 250_000).count() == 1,
                    "{slept:?}"
                );
            }
            t.now += 3_000_000; // the frame's work
            end += FRAME;
        }
        // From 30 to 60 frames a second: at most a few late waits, then on time again.
        let mut late = 0;
        for frame in 0..30 {
            end = end - FRAME + FRAME / 2;
            let l = t.clock_wait(end);
            late += u32::from(l > 1_000_000);
            assert!(frame < 12 || l <= 260_000, "frame {frame}: {l} ns late");
            t.now += 1_000_000;
            end += FRAME;
        }
        assert!(late <= 4, "{late} late waits");
    }

    #[test]
    fn mode_1_predicts_nothing() {
        let mut t = clocked(1);
        let mut end = t.now + 16_683_000;
        for _ in 0..20 {
            t.clock_wait(end);
            t.now += 3_000_000;
            end += 16_683_000;
        }
        assert!(t.sleeps.iter().all(|&s| s <= 250_000));
    }

    #[test]
    fn a_short_waits_run_backs_off_at_2_ms_and_a_gap_or_another_call_ends_it() {
        let mut t = Thread::new(RULES, false);
        t.poll_run();
        t.now += 20_000;
        assert!(t.poll(), "a 20 µs gap keeps the run");
        for _ in 0..200 {
            t.now += 20_001;
            assert!(!t.poll(), "a longer one ends it");
        }
        t.poll_run();
        t.svc += 1;
        assert!(!t.poll(), "another SVC ends it");
        t.poll_run();
        pn_sched_poll_woken(&mut t.w);
        assert!(!t.poll(), "a signalled wait ends it");
    }

    #[test]
    fn short_waits_between_yields_are_one_run() {
        let mut t = Thread::new(RULES, false);
        t.yields(9);
        let t0 = t.now;
        while !t.poll() {
            assert!(t.sleeps.is_empty() && t.now - t0 < 2_000_000);
            t.yields(9);
        }
        t.yields(9);
        assert_eq!(t.sleeps, [250_000]);
    }

    #[test]
    fn a_short_wait_keeps_a_timeout_longer_than_the_sleep() {
        let mut w = PnYieldWait::default();
        let rules = PnSpinRules::parse(b"backoff=10:0");
        assert_eq!(w.poll_begin(&rules, 1, 5, 15_000), 15_000);
        assert_eq!(w.poll_begin(&rules, 2, 5, 9_999), 10_000);
    }

    #[test]
    fn waits_with_a_timeout_of_0_wait_for_real_after_2_ms() {
        let mut t = Thread::new(RULES, false);
        assert_eq!(t.asked(2_500, |t, _| t.asks(7, 1, 5)), Some(2_000_000));
        t.now += 3_000;
        assert!(t.asks(7, 1, 5), "a 3 µs gap keeps the run");
        pn_sched_poll_woken(&mut t.w);
        assert!(!t.asks(7, 1, 5), "an answer ends it");
        let two = t.asked(2_500, |t, i| t.asks(7, 1, i % 2));
        assert_eq!(two, Some(2_002_500), "two questions in turn");
        let yields = t.asked(1_000, |t, _| {
            let waited = t.asks(7, 1, 5);
            t.yields(9);
            waited
        });
        assert!(yields.is_some_and(|run| (2_000_000..2_010_000).contains(&run)));
        let two = t.asked(1_000, |t, _| {
            let waited = t.asks(7, 1, 5) || t.asks(7, 2, 6);
            waited || !t.yields(9).0
        });
        assert!(two.is_some_and(|run| (2_000_000..2_010_000).contains(&run)));
        t.rules.cap_ns = 0;
        assert_eq!(t.asked(2_500, |t, _| t.asks(7, 1, 5)), None, "backoff=0");
    }

    #[test]
    fn a_loop_that_works_between_its_questions_never_waits() {
        let mut t = Thread::new(RULES, false);
        assert_eq!(t.asked(3_001, |t, _| t.asks(7, 1, 5)), None, "short work");
        assert_eq!(t.asked(500, |t, i| t.asks(i, 1, 5)), None, "it moves on");
        assert_eq!(t.asked(500, |t, i| t.asks(7, i % 3, 5)), None, "places");
        assert_eq!(t.asked(500, |t, i| t.asks(7, 1, i % 3)), None, "events");
        let other_call = t.asked(500, |t, _| {
            t.svc += 1;
            t.asks(7, 1, 5)
        });
        assert_eq!(other_call, None, "another SVC between");
        for idle in [false, true] {
            t.idle = idle;
            let (t0, slept) = (t.now, t.sleeps.len());
            for _ in 0..1000 {
                assert!(!t.asks(7, 1, 5), "work between a question and a yield");
                t.now += 5_000;
                t.yields(9);
            }
            assert_eq!((t.now - t0, t.sleeps.len()), (6_000_000, slept));
        }
    }

    #[test]
    fn a_spin_wait_polls_for_2_ms_and_then_sleeps() {
        let mut t = Thread::new(RULES, false);
        assert_eq!(t.spin(), (false, 0));
        for i in 1..200 {
            t.now += 10_000;
            let until = if i >= 5 { t.now + SPIN_GAP_NS } else { 0 };
            assert_eq!(t.spin(), (false, until));
        }
        t.now += 10_000;
        assert!(t.spin().0);
        assert_eq!(t.sleeps, [250_000]);
        t.now += 20_001;
        assert_eq!(t.spin(), (false, 0), "guest work between: a new wait");
        t.now += 10_000;
        t.rules.poll_ns = 0;
        assert!(t.spin().0);
        assert_eq!(t.sleeps.len(), 1, "poll=0: a plain yield before the start");
        t.rules.gate = false;
        assert!(!t.spin().0);
    }

    #[test]
    fn short_yield_only_replaces_plain_yield_on_android_after_threshold() {
        assert_eq!(short_yield_sleep_ns(false, false, 250_000, 0, 50_000), 0);
        assert_eq!(short_yield_sleep_ns(true, true, 250_000, 0, 50_000), 0);
        assert_eq!(short_yield_sleep_ns(true, false, 0, 0, 50_000), 0);
        assert_eq!(short_yield_sleep_ns(true, false, 250_000, 0, 19_999), 0);
        assert_eq!(
            short_yield_sleep_ns(true, false, 250_000, 0, 20_000),
            SHORT_YIELD_SLEEP_NS
        );
        assert_eq!(
            short_yield_sleep_ns(true, false, 250_000, 50_000, 400_000),
            50_000
        );
    }
}
