// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The frame step in whole vsyncs (engine/gfx/nvn/nvn_present.c `fstep_tick`). The rewriter's frame-step stubs (patch_nso.py
// FRAME_STEP: Tears of the Kingdom 1.4.3, Breath of the Wild 1.9.0) step the game by the vsyncs (1/60 s) the host hands them
// each frame, and the host keeps each frame on screen for k vsyncs.
//
// At a steady rate the step is the time on screen: even motion, and only steps the games' own interval logic uses (60 / 30 /
// 20 fps). Real time the game falls behind (a late frame, a hitch) is a debt paid back one extra vsync per frame, so over time
// game time = real time. k follows the frames' cost: three late frames in a row step up to the cost (30 fps when 60 does not
// hold: no 40 fps steps on 120 Hz screens); 30 frames in a row whose cost would fit k - 1 try it, and a trial that fails waits
// twice as long before the next (1 s to 8 s), so a device on the edge does not flap.
//
// A probe is a trial back to kmin that the cost does not justify. Three things start one:
// - The caller reports the CPU or GPU slowed for reasons other than heat: an iPhone's performance controller parks a game that
//   waits out a long hold on the efficiency cores at half the clock, where its cost never fits k - 1 again.
// - The cost at the longer hold is what held kmin (`SAME_COST`): a run at kmin of `PN_FRAME_STEP_HOLD_MAX` keeps its cost, so
//   the step up came from a hitch (Breath of the Wild on an iPhone: pipeline compiles after a cutscene). The fit trial alone
//   does not bring such a game back: an iPhone lowers its GPU clock until the work fills most of the frame, so a GPU-bound
//   game's cost sits near `FIT` at either hold (BotW: GPU 12.8 to 15.2 ms at hold 2, p50, where hold 1 had held for minutes;
//   the same 4,900 draws took 5.8 ms after a trip to the background and 13.5 ms half a minute later).
// - The cap rises again (a movie, hle_movie.c `dm_movie_playing`): the clocks are still set for the longer hold.
//
// A probe's first `GRACE` frames may be late without failing it, the time the controller needs to raise the clock for the
// shorter deadline; after them it is judged like a trial. A probe that holds leaves the hold-off as it is, and the run at kmin
// it starts must last `PN_FRAME_STEP_HOLD_MAX` before the hold-off returns to 1 s: a shorter one counts as a failed probe, so a
// CPU that really cannot hold kmin is not probed every second.
//
// What was learned at each kmin (`cref`, `PnFrameStepGpu`) is kept while a cap sets another one. Without that, three frames
// late after a movie stepped up for good: the cost that held was dropped, and the GPU reference was the 30 fps cap's.

/// The largest step: both games' own interval logic uses 1 to 3 (BotW clamps to [2, 3], TOTK picks 2 or 3), so their integer
/// readers never see 4.
pub const PN_FRAME_STEP_MAX: i32 = 3;
/// The longest hold-off, and how long a run at kmin lasts to prove its cost (vsyncs: 8 s).
pub const PN_FRAME_STEP_HOLD_MAX: f64 = 480.0;
/// The hold-off after a step up (vsyncs: 1 s), doubled after each failed trial.
const HOLD_START: f64 = 60.0;
/// A frame is late when it or its GPU work took this many vsyncs (1.7 ms) more than k: 53 fps is not 60 (start-to-start jitter
/// on time is well below).
const LATE: f64 = 0.1;
/// Late frames in a row that step up.
const LATE_RUN: i32 = 3;
/// A frame would fit k - 1 when its cost is at most this share of it.
const FIT: f64 = 0.85;
/// Frames in a row that fit k - 1 before a trial, frames a trial must hold, and frames at the longer hold before its mean counts.
const RUN: i32 = 30;
/// Debt kept at most (vsyncs: 0.25 s): the rest of a long stall (a load) is dropped, not replayed.
const DEBT_MAX: f64 = 15.0;
/// A probe's first frames, whose lateness neither fails it nor counts toward a step up (the controller lowered the clock within
/// 10 frames of a step to 30).
const GRACE: i32 = 30;
/// The cost at the longer hold against the cost that held kmin: at most this much is the same scene (BotW at hold 2: 1.0 to
/// 1.07 times its hold-1 GPU time).
const SAME_COST: f64 = 1.1;
/// GPU time at the longer hold against its time at kmin that counts as slowed.
const GPU_SLOW: f64 = 1.3;

/// Values kept by kmin: 1 to the largest step (0 is unused).
pub const PN_FRAME_STEP_KMINS: usize = 4;

/// Where a probe back to kmin stands.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PnFrameProbe {
    #[default]
    None,
    /// The trial in progress is a probe.
    Running,
    /// A probe held, and its run at kmin has not ended yet.
    Held,
}

/// What the caller's screen showed, for a game that runs ahead of it (present snapshots): a frame that runs long is absorbed
/// there, so only what the screen shows counts.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PnFrameShown {
    /// Judge lateness by the frame's time and cost.
    #[default]
    Unknown,
    OnTime,
    Late,
}

/// The frame step of one game. All zero at the start; times are in vsyncs.
#[repr(C)]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PnFrameStep {
    /// Vsyncs each frame stays on screen. 0: no frame yet.
    pub k: i32,
    /// The step handed to the game for the next frame: k, or k + 1 while paying back.
    pub step: i32,
    /// The last call's kmin (a lower one takes effect at once); above the largest step while the game sets its own.
    pub kmin: i32,
    /// Real time the game is behind.
    pub debt: f64,
    /// Late frames in a row.
    pub late_run: i32,
    /// Frames in a row whose cost fits k - 1.
    pub fit_run: i32,
    /// Frames left of a trial. 0: none.
    pub trial: i32,
    pub probe: PnFrameProbe,
    /// Frames left of the probe's grace.
    pub grace: i32,
    /// What a trial waits for after a step up.
    pub hold: f64,
    /// Time since the last step up.
    pub since: f64,
    /// Set by the caller (none on Android does): what a frame on time may show longer than k. One refresh on screens whose rate is not a multiple of
    /// 60; the cost keeps the plain limit.
    pub shown_slack: f64,
    /// Set by the caller before a call, which clears it (none on Android does).
    pub screen: PnFrameShown,
    /// Time at kmin in a row.
    pub run: f64,
    /// The cost of that run's frames on time (running mean), without a probe's trial: its frames run while the clock rises.
    pub crun: f64,
    /// `crun` when the last run of `PN_FRAME_STEP_HOLD_MAX` or more ended in a step up or a cap change. 0: none yet.
    pub cref: f64,
    /// The cost of the frames on time at the longer hold `ck` (running mean), and their count.
    pub ccur: f64,
    pub ck: i32,
    pub cn: i32,
    /// The kmin `run`, `crun` and `cref` belong to.
    pub ckmin: i32,
    /// `cref` of each kmin, kept while another one is in force.
    pub cref_at: [f64; PN_FRAME_STEP_KMINS],
    /// Statistics for the log.
    pub late: u64,
    pub paid: u64,
    pub ups: u64,
    pub downs: u64,
    pub failed: u64,
    pub probes: u64,
    pub dropped: f64,
}

impl PnFrameStep {
    /// Whether the cost at the longer hold is the cost that held kmin.
    fn same_cost(&self) -> bool {
        self.cref > 0.0 && self.cn >= RUN && self.ccur <= SAME_COST * self.cref
    }

    /// Straight to kmin, so the controller sees the whole deadline.
    fn start_probe(&mut self, kmin: i32) {
        self.k = kmin;
        self.probes += 1;
        self.trial = RUN;
        self.probe = PnFrameProbe::Running;
        self.grace = GRACE;
        self.fit_run = 0;
        self.late_run = 0;
    }

    /// The game's own step: speed is right by construction, nothing to pay back.
    fn follow(&mut self, fixed: i32) -> i32 {
        self.k = fixed.min(PN_FRAME_STEP_MAX);
        self.step = self.k;
        self.debt = 0.0;
        self.late_run = 0;
        self.fit_run = 0;
        self.trial = 0;
        self.probe = PnFrameProbe::None;
        self.grace = 0;
        self.run = 0.0;
        // When it ends, k starts again from kmin.
        self.kmin = PN_FRAME_STEP_MAX + 1;
        self.step
    }

    /// The cost of the frames on time (a hitch is not what the scene costs), at kmin and at the longer hold. `counts`: this
    /// frame's does.
    fn learn_cost(&mut self, shown: f64, cost: f64, held: i32, kmin: i32, counts: bool) {
        if kmin != self.ckmin {
            // Another cap: its run starts over, and what held it before comes back.
            if let Some(kept) = slot(&mut self.cref_at, self.ckmin) {
                // A cap can end a sustained run before any hitch saved its cost. Short runs keep the earlier one.
                if self.run >= PN_FRAME_STEP_HOLD_MAX && self.crun > 0.0 {
                    self.cref = self.crun;
                }
                *kept = self.cref;
            }
            self.ckmin = kmin;
            self.run = 0.0;
            self.crun = 0.0;
            self.cref = slot(&mut self.cref_at, kmin).map_or(0.0, |kept| *kept);
        }
        if held <= kmin {
            self.run += shown;
            self.cn = 0;
            if counts && self.probe != PnFrameProbe::Running {
                self.crun = mean(self.crun, cost, 32.0, self.crun > 0.0);
            }
            return;
        }
        self.run = 0.0;
        if held != self.ck {
            self.ck = held;
            self.cn = 0;
        }
        if counts {
            self.ccur = mean(self.ccur, cost, 8.0, self.cn > 0);
            self.cn += 1;
        }
    }

    /// Up to the cost, at least one vsync.
    fn step_up(&mut self, cost: f64, held: i32, kmin: i32, kmax: i32) {
        let short_run = self.probe == PnFrameProbe::Held && self.since < PN_FRAME_STEP_HOLD_MAX;
        if self.trial > 0 || short_run {
            self.failed += 1;
            self.trial = 0;
            self.hold = (self.hold * 2.0).min(PN_FRAME_STEP_HOLD_MAX);
        } else if self.probe == PnFrameProbe::Held {
            self.hold = HOLD_START;
        }
        if held == kmin && self.run >= PN_FRAME_STEP_HOLD_MAX {
            self.cref = self.crun;
        }
        self.k = ((cost - 0.05).ceil() as i32).max(self.k + 1).min(kmax);
        self.ups += 1;
        self.late_run = 0;
        self.fit_run = 0;
        self.since = 0.0;
        self.probe = PnFrameProbe::None;
    }

    /// The step for the next frame; `k` is how long that frame stays on screen. Once per frame, with:
    /// - `shown`: the time since the previous frame's start.
    /// - `cost`: the frame's work, max(CPU, GPU): a GPU that cannot keep up makes frames late too.
    /// - `kmin`: 1 at a 60 fps cap, 2 at 30.
    /// - `kmax`: the longest hold (`PN_FRAME_STEP_MAX`; 2 at a 30 fps cap).
    /// - `fixed`: a step the game has set itself (BotW's VFR override), which the host then holds as it is. 0: none.
    /// - `slow`: the CPU or GPU runs below its speed for reasons other than heat, so a cost above k - 1 is no evidence against
    ///   kmin.
    pub fn next(
        &mut self,
        shown: f64,
        cost: f64,
        kmin: i32,
        kmax: i32,
        fixed: i32,
        slow: bool,
    ) -> i32 {
        let kmin = kmin.max(1);
        let kmax = kmax.min(PN_FRAME_STEP_MAX).max(kmin);
        if self.hold == 0.0 {
            self.hold = HOLD_START;
        }
        if fixed > 0 {
            return self.follow(fixed);
        }
        if self.k == 0 {
            // The first frame: nothing measured yet.
            self.k = kmin;
            self.step = kmin;
            self.kmin = kmin;
            return kmin;
        }
        // The frame that just ended stayed on screen this long.
        let held = self.k;
        self.debt += shown - f64::from(self.step);
        if self.debt > DEBT_MAX {
            self.dropped += self.debt - DEBT_MAX;
            self.debt = DEBT_MAX;
        }
        // Ahead (a frame shorter than its step): nothing slows the game down, so at most one vsync is remembered.
        self.debt = self.debt.max(-1.0);
        self.since += shown;

        let cap_rose = kmin < self.kmin && self.kmin <= PN_FRAME_STEP_MAX && self.k > kmin;
        if cap_rose {
            self.start_probe(kmin);
        } else if kmin < self.kmin || self.k < kmin {
            // The game's own step ended, or the cap fell.
            self.k = kmin;
        }
        self.k = self.k.min(kmax);
        self.kmin = kmin;

        let limit = f64::from(held) + LATE;
        let screen = std::mem::take(&mut self.screen);
        let late = match screen {
            PnFrameShown::Unknown => shown > limit + self.shown_slack || cost > limit,
            seen => seen == PnFrameShown::Late,
        };
        let grace = self.grace > 0;
        if grace && !cap_rose {
            // The completed frame at the old cap does not consume the new hold's grace.
            self.grace -= 1;
        }
        if late {
            self.late += 1;
            self.late_run = if grace { 0 } else { self.late_run + 1 };
            self.fit_run = 0;
        } else {
            self.late_run = 0;
        }
        // A frame the screen showed on time while its cost did not fit is not what the hold costs: the probes would take it for
        // the scene that held kmin.
        let fits = screen == PnFrameShown::Unknown || cost <= f64::from(held);
        self.learn_cost(shown, cost, held, kmin, !late && fits);

        if self.late_run >= LATE_RUN && self.k < kmax {
            self.step_up(cost, held, kmin, kmax);
        } else if self.trial > 0 && !grace {
            self.trial -= 1;
            if self.trial == 0 {
                // The trial held. A probe's run at kmin is judged at the next step up.
                if self.probe == PnFrameProbe::None {
                    self.hold = HOLD_START;
                } else {
                    self.probe = PnFrameProbe::Held;
                    self.since = 0.0;
                }
            }
        }
        if !late {
            let fits_shorter = self.k > kmin && cost <= FIT * f64::from(self.k - 1);
            self.fit_run = if fits_shorter { self.fit_run + 1 } else { 0 };
        }
        let may_try = self.since >= self.hold && self.trial == 0;
        if self.fit_run >= RUN && may_try {
            self.k -= 1;
            self.downs += 1;
            self.trial = RUN;
            self.fit_run = 0;
        } else if (slow || self.same_cost()) && self.k > kmin && may_try {
            self.downs += 1;
            self.start_probe(kmin);
        }
        let pay = self.debt >= 1.0 && self.k < PN_FRAME_STEP_MAX;
        self.step = self.k + i32::from(pay);
        self.paid += u64::from(pay);
        self.step
    }
}

/// A running mean's next value; `x` starts it.
fn mean(mean: f64, x: f64, n: f64, started: bool) -> f64 {
    if started { mean + (x - mean) / n } else { x }
}

/// The value kept for `kmin`; none for one outside 1 to `PN_FRAME_STEP_MAX`.
fn slot(kept: &mut [f64; PN_FRAME_STEP_KMINS], kmin: i32) -> Option<&mut f64> {
    kept.get_mut(usize::try_from(kmin).ok().filter(|&i| i > 0)?)
}

/// The GPU's time at kmin and at the current hold. All zero at the start; times are in vsyncs.
///
/// The GPU clock follows the hold too: Breath of the Wild on an iPhone went from 14.4 to about 25 ms of GPU time a frame at hold
/// 2 with the same 4,900 draws, the CPU still on its performance cores, so its cost never fitted hold 1 again. The GPU counts
/// as slowed when its time at a hold above kmin is at least `GPU_SLOW` times its time at kmin and it alone does not fit k - 1
/// (a GPU at 3 ms of 17, 6 times its time on a loading screen, is not what holds a frame back).
#[repr(C)]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PnFrameStepGpu {
    /// At hold `k` (running mean), and its frame count.
    pub cur: f64,
    pub n: i32,
    pub k: i32,
    /// At each kmin (running mean). A 30 fps cap's is the time at the clock that cap left: taken as hold 1's after the cap rose,
    /// it made the same work at hold 2 look not slowed.
    pub ref_at: [f64; PN_FRAME_STEP_KMINS],
}

impl PnFrameStepGpu {
    /// Whether the GPU is slowed. Once per frame, with its GPU time (0: none finished yet) and the hold and probe it ran under.
    pub fn slowed(&mut self, gpu: f64, k: i32, kmin: i32, probe: PnFrameProbe) -> bool {
        let Some(at_kmin) = slot(&mut self.ref_at, kmin) else {
            return false;
        };
        if gpu > 0.0 {
            if k <= kmin {
                // A probe's frames run while the clock is still rising: a failed one leaves the reference as it was.
                if probe != PnFrameProbe::Running {
                    *at_kmin = mean(*at_kmin, gpu, 32.0, *at_kmin > 0.0);
                }
                self.n = 0;
                self.k = k;
                return false;
            }
            if k != self.k {
                self.k = k;
                self.n = 0;
            }
            self.cur = mean(self.cur, gpu, 8.0, self.n > 0);
            self.n += 1;
        }
        self.n >= RUN
            && *at_kmin > 0.0
            && self.cur >= GPU_SLOW * *at_kmin
            && self.cur > FIT * f64::from(self.k - 1)
    }
}

/// [`PnFrameStep::next`] for the C side.
///
/// # Safety
/// `s` must point to a zeroed or used [`PnFrameStep`] no other thread uses meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_frame_step(
    s: *mut PnFrameStep,
    shown: f64,
    cost: f64,
    kmin: i32,
    kmax: i32,
    fixed: i32,
    slow: bool,
) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { &mut *s }.next(shown, cost, kmin, kmax, fixed, slow)
}

/// Whether the cost at the longer hold is the cost that held kmin (a probe without a slowed report), for the log.
///
/// # Safety
/// As for [`pn_sched_frame_step`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_frame_step_same_cost(s: *const PnFrameStep) -> bool {
    // SAFETY: the caller's contract.
    unsafe { &*s }.same_cost()
}

/// [`PnFrameStepGpu::slowed`] for the C side.
///
/// # Safety
/// `g` must point to a zeroed or used [`PnFrameStepGpu`] no other thread uses meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_frame_step_gpu_slowed(
    g: *mut PnFrameStepGpu,
    gpu: f64,
    k: i32,
    kmin: i32,
    probe: PnFrameProbe,
) -> bool {
    // SAFETY: the caller's contract.
    unsafe { &mut *g }.slowed(gpu, k, kmin, probe)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frames simulated in vsyncs. A frame whose work fits its hold k stays on screen k vsyncs; a longer one takes its work
    /// (the next frame starts at once). Game time is the sum of the steps, real time the sum of the frame times.
    #[derive(Default)]
    struct Sim {
        s: PnFrameStep,
        gpu: PnFrameStepGpu,
        real: f64,
        game: f64,
        next: i32,
        slow: bool,
    }

    impl Sim {
        /// The hold the next frame runs under.
        fn k(&self, kmin: i32) -> i32 {
            if self.s.k > 0 { self.s.k } else { kmin }
        }

        /// Runs `frame` with the frame's number until `count` changed `n` times. The waits between the changes.
        fn gaps(
            &mut self,
            n: usize,
            count: fn(&PnFrameStep) -> u64,
            mut frame: impl FnMut(&mut Sim, i32),
        ) -> Vec<f64> {
            let (mut last, mut gaps, mut seen) = (self.real, vec![], count(&self.s));
            for i in 0..6000 {
                frame(self, i);
                if count(&self.s) != seen {
                    seen = count(&self.s);
                    gaps.push(self.real - last);
                    last = self.real;
                }
                if gaps.len() == n {
                    break;
                }
            }
            gaps
        }

        /// `n` frames that cost `work` each.
        fn run_capped(&mut self, n: i32, work: f64, kmin: i32, kmax: i32, fixed: i32) {
            for _ in 0..n {
                let k = self.k(kmin);
                let step = if self.next > 0 { self.next } else { kmin };
                let shown = work.max(f64::from(k));
                self.real += shown;
                self.game += f64::from(step);
                self.next = self.s.next(shown, work, kmin, kmax, fixed, self.slow);
            }
        }

        fn run(&mut self, n: i32, work: f64) {
            self.run_capped(n, work, 1, 3, 0);
        }

        /// A movie's 30 fps cap.
        fn movie(&mut self, n: i32) {
            self.run_capped(n, 0.5, 2, 2, 0);
        }

        /// A long frame whatever the hold.
        fn stall(&mut self, time: f64, kmin: i32, kmax: i32) {
            self.real += time;
            self.game += f64::from(self.next);
            self.next = self.s.next(time, time, kmin, kmax, 0, false);
        }

        /// Frames the caller judges by the screen.
        fn seen(&mut self, n: i32, screen: PnFrameShown, shown: f64, cost: f64) {
            for _ in 0..n {
                self.s.screen = screen;
                self.next = self.s.next(shown, cost, 1, 3, 0, false);
            }
        }

        /// One frame whose GPU time decides `slow`.
        fn gpu_frame(&mut self, gpu: f64, work: f64, kmin: i32, kmax: i32) {
            let k = self.k(kmin);
            self.slow = self.gpu.slowed(gpu, k, kmin, self.s.probe);
            self.run_capped(1, work, kmin, kmax, 0);
        }

        /// The BotW scene at 0.80 / 0.92 vsyncs: every other frame is above `FIT`, so no 30 fit in a row.
        fn botw(&mut self, n: i32) {
            for i in 0..n {
                self.run(1, if i % 2 == 1 { 0.92 } else { 0.80 });
            }
        }

        /// Game time follows real time but for the debt.
        fn in_time(&self) -> bool {
            (self.real - self.game - self.s.debt).abs() < 1.01
        }
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 0.01
    }

    /// Whether the waits between probes (or trials) are at least `least`, the last one not much longer than 8 s.
    fn spread(gaps: &[f64], least: &[f64]) -> bool {
        gaps.len() == least.len()
            && gaps.iter().zip(least).all(|(g, l)| g >= l)
            && gaps[gaps.len() - 1] < 600.0
    }

    #[test]
    fn hold_60_pays_late_time_back_at_hold_1() {
        let mut m = Sim::default();
        m.run_capped(120, 0.5, 1, 1, 0);
        m.run_capped(600, 1.32, 1, 1, 0);
        assert!((m.s.k, m.s.ups) == (1, 0) && m.s.paid > 0 && m.in_time());
        // 42 ms frames: one extra step a frame is not enough, the game falls behind.
        let mut m = Sim::default();
        m.run_capped(120, 0.5, 1, 1, 0);
        m.run_capped(600, 2.5, 1, 1, 0);
        assert!(m.s.k == 1 && m.game < m.real && m.game > 0.75 * m.real);
    }

    #[test]
    fn steady_frames_hold_60_or_30() {
        let mut m = Sim::default();
        m.run(600, 0.5);
        assert_eq!((m.s.k, m.s.ups, m.s.paid), (1, 0, 0));
        assert_eq!(m.game, m.real);
        // 22 ms: 30 fps, no flapping. 18.7 ms: 30 fps, not 53 with a payback every 8 frames.
        for work in [1.32, 1.12] {
            let mut m = Sim::default();
            m.run(120, 0.5);
            m.run(600, work);
            assert_eq!((m.s.k, m.s.ups, m.s.downs), (2, 1, 0));
            assert!(m.in_time() && m.s.debt < 1.0);
        }
    }

    #[test]
    fn the_screen_decides_lateness_for_one_call() {
        let mut m = Sim::default();
        m.run(120, 0.5);
        m.seen(20, PnFrameShown::OnTime, 1.0, 1.3);
        assert_eq!((m.s.k, m.s.ups), (1, 0));
        m.seen(3, PnFrameShown::Late, 1.0, 0.8);
        assert_eq!((m.s.k, m.s.ups), (2, 1));
        assert_eq!(m.s.screen, PnFrameShown::Unknown);

        // A game steadily too slow: frames shown on time keep the cost they do not fit out of the probes' reference.
        let mut m = Sim::default();
        m.run(120, 0.5);
        m.seen(600, PnFrameShown::OnTime, 1.0, 1.12);
        m.seen(3, PnFrameShown::Late, 1.0, 1.12);
        m.seen(600, PnFrameShown::OnTime, 2.0, 1.12);
        assert_eq!((m.s.k, m.s.probes, m.s.downs), (2, 0, 0));
    }

    #[test]
    fn a_hitch_is_paid_back_and_a_long_stall_dropped() {
        let mut m = Sim::default();
        m.run(60, 0.5);
        m.stall(6.0, 1, 3);
        assert_eq!((m.next, m.s.k), (2, 1));
        m.run(20, 0.5);
        assert_eq!((m.s.paid, m.s.k), (5, 1));
        assert_eq!(m.game, m.real);

        let mut m = Sim::default();
        m.run(60, 0.5);
        m.stall(30.0, 1, 3);
        m.run(60, 0.5);
        assert_eq!((m.s.dropped, m.s.paid, m.s.k), (14.0, 15, 1));
        assert_eq!(m.real - m.game, 14.0);
    }

    #[test]
    fn thirty_frames_that_fit_try_the_shorter_hold() {
        let mut m = Sim::default();
        m.run(60, 0.5);
        m.run(300, 1.3);
        m.run(29, 0.6);
        assert_eq!(m.s.k, 2);
        m.run(1, 0.6);
        assert_eq!((m.s.k, m.s.trial), (1, RUN));
        m.run(RUN + 10, 0.6);
        assert_eq!((m.s.k, m.s.trial, m.s.failed), (1, 0, 0));
        assert_eq!(m.s.hold, HOLD_START);
    }

    #[test]
    fn failed_trials_spread_out() {
        // The cost says 0.6, but frames at hold 1 take 1.5: it misses something.
        let mut m = Sim::default();
        m.run(60, 0.5);
        m.run(30, 1.5);
        assert_eq!(m.s.k, 2);
        let gaps = m.gaps(
            4,
            |s| s.downs,
            |m, _| m.run(1, if m.s.k == 1 { 1.5 } else { 0.6 }),
        );
        assert!(
            spread(&gaps, &[60.0, 120.0, 240.0, 480.0]) && gaps[3] < 560.0,
            "{gaps:?}"
        );
        assert!(m.s.failed >= 3);
    }

    #[test]
    fn a_30_fps_cap_holds_two_vsyncs() {
        let mut m = Sim::default();
        m.movie(300);
        assert_eq!((m.s.k, m.next), (2, 2));
        assert_eq!(m.game, m.real);
        m.stall(6.0, 2, 2);
        m.movie(10);
        assert_eq!((m.s.paid, m.s.k), (4, 2));
        assert_eq!(m.game, m.real);
        m.run_capped(300, 3.5, 2, 2, 0);
        assert_eq!(m.s.k, 2);
    }

    #[test]
    fn a_movies_cap_takes_effect_at_once() {
        let mut m = Sim::default();
        m.run(60, 0.5);
        m.run_capped(1, 0.5, 2, 3, 0);
        assert_eq!(m.s.k, 2);
        m.run_capped(120, 0.5, 2, 3, 0);
        m.run(1, 0.5);
        assert_eq!((m.s.k, m.s.ups, m.s.late), (1, 0, 0));
    }

    #[test]
    fn the_caps_end_is_a_probe_with_all_its_grace() {
        let mut m = Sim::default();
        m.run(600, 0.86);
        m.run_capped(600, 1.5, 2, 2, 0);
        m.run(1, 1.5);
        assert_eq!((m.s.k, m.s.grace, m.s.trial), (1, GRACE, RUN));
        assert_eq!(m.s.probes, 1);
        let mut frames = 0;
        while m.s.k == 1 && frames < 100 {
            m.run(1, 1.3);
            frames += 1;
        }
        assert_eq!((frames, m.s.k, m.s.failed), (GRACE + 3, 2, 1));
        assert_eq!(m.s.hold, 2.0 * HOLD_START);
    }

    #[test]
    fn the_games_own_step_is_held_as_it_is() {
        let mut m = Sim::default();
        m.run(60, 0.5);
        m.run_capped(120, 0.5, 1, 3, 2);
        assert_eq!((m.s.k, m.next, m.s.debt), (2, 2, 0.0));
        m.run(2, 0.5);
        assert_eq!((m.s.k, m.next, m.s.late), (1, 1, 0));
    }

    #[test]
    fn a_slowed_cpu_is_probed_and_the_clock_gets_its_grace() {
        let parked = || {
            let mut m = Sim::default();
            m.run(60, 0.5);
            m.run(300, 1.3);
            m
        };
        let mut m = parked();
        m.run(2000, 1.2);
        assert_eq!((m.s.k, m.s.downs, m.s.probes), (2, 0, 0));

        // At hold 1 the frames take 1.5 vsyncs for 20 frames while the clock rises, then 0.6.
        let mut m = parked();
        m.slow = true;
        let (mut at1, ups) = (0, m.s.ups);
        for _ in 0..400 {
            let mut work = 1.2;
            if m.s.k == 1 {
                at1 += 1;
                work = if at1 <= 20 { 1.5 } else { 0.6 };
            }
            m.run(1, work);
        }
        assert_eq!((m.s.k, m.s.probes, m.s.failed), (1, 1, 0));
        assert_eq!(
            (m.s.ups, m.s.trial, m.s.probe),
            (ups, 0, PnFrameProbe::Held)
        );
        assert_eq!(m.s.hold, HOLD_START);
        assert!(m.in_time() && m.s.dropped == 0.0);

        // Nothing to probe at kmin.
        for kmin in [1, 2] {
            let mut m = Sim {
                slow: true,
                ..Sim::default()
            };
            m.run_capped(600, 0.5, kmin, 4 - kmin, 0);
            assert_eq!((m.s.k, m.s.probes, m.s.downs), (kmin, 0, 0));
        }
    }

    #[test]
    fn failed_probes_spread_out() {
        let mut m = Sim::default();
        m.run(60, 0.5);
        m.run(300, 1.3);
        m.slow = true;
        let mut first = 0;
        let gaps = m.gaps(
            5,
            |s| s.probes,
            |m, _| {
                m.run(1, if m.s.k == 1 { 1.5 } else { 1.2 });
                first += i32::from(m.s.k == 1 && m.s.probes == 1);
            },
        );
        assert_eq!(first, GRACE + 3);
        assert!(
            spread(&gaps[1..], &[120.0, 240.0, 480.0, 480.0]),
            "{gaps:?}"
        );
        assert!(m.s.failed >= 4 && m.in_time() && m.s.dropped == 0.0);
    }

    #[test]
    fn a_probes_run_must_last_8_seconds() {
        let mut m = Sim::default();
        m.run(60, 0.5);
        m.run(300, 1.3);
        m.slow = true;
        for (frames, failed, hold) in [(120, 1, 2.0), (600, 1, 1.0)] {
            for _ in 0..2000 {
                if m.s.probe != PnFrameProbe::Held {
                    m.run(1, if m.s.k == 1 { 0.6 } else { 1.2 });
                }
            }
            m.run(frames, 0.6);
            m.run(3, 1.5);
            assert_eq!((m.s.k, m.s.failed), (2, failed), "{frames}");
            assert_eq!(
                (m.s.hold, m.s.probe),
                (hold * HOLD_START, PnFrameProbe::None)
            );
        }
    }

    #[test]
    fn a_gpu_whose_clock_follows_the_hold_is_probed() {
        // BotW on an iPhone: 0.86 at hold 1, three heavy frames step to 2, where the clock falls; the probe raises it again.
        let mut m = Sim::default();
        let (mut at1, mut stepped) = (0, false);
        for i in 0..2000 {
            let work = match i {
                0..600 => 0.86,
                600..603 => 1.25,
                _ if m.s.k >= 2 => 1.5,
                _ => {
                    at1 += 1;
                    if at1 <= 20 { 1.5 } else { 0.86 }
                }
            };
            stepped |= i >= 603 && m.s.k == 2;
            m.gpu_frame(work, work, 1, 3);
        }
        assert!(stepped && m.in_time() && m.s.dropped == 0.0);
        assert_eq!((m.s.k, m.s.probes, m.s.failed), (1, 1, 0));

        // A heavier scene at the same clock.
        let mut m = Sim::default();
        for i in 0..2000 {
            let work = if i < 600 { 0.86 } else { 1.12 };
            m.gpu_frame(work, work, 1, 3);
        }
        assert_eq!((m.s.k, m.s.probes), (2, 0));

        // A loading screen: the CPU holds the frame back, not a GPU at 3 ms.
        let mut m = Sim::default();
        for i in 0..1200 {
            let gpu = if i < 600 || m.s.k == 1 { 0.03 } else { 0.17 };
            m.gpu_frame(gpu, if i < 600 { 0.5 } else { 1.3 }, 1, 3);
            assert!(!m.slow);
        }
        assert_eq!((m.s.k, m.s.probes), (2, 0));
    }

    #[test]
    fn failed_probes_leave_the_gpu_reference() {
        let mut m = Sim::default();
        let gaps = m.gaps(
            4,
            |s| s.probes,
            |m, i| {
                let work = match i {
                    0..600 => 0.86,
                    600..603 => 1.25,
                    _ => 1.5,
                };
                m.gpu_frame(work, work, 1, 3);
            },
        );
        assert!(spread(&gaps[1..], &[120.0, 240.0, 480.0]), "{gaps:?}");
        assert!(m.s.failed >= 3 && m.gpu.ref_at[1] < 1.0 && m.in_time());
        // No frame finished, or a kmin without a reference.
        let kept = m.gpu.clone();
        m.gpu.slowed(0.0, 2, 1, PnFrameProbe::None);
        assert!(!m.gpu.slowed(1.5, 5, 4, PnFrameProbe::None));
        assert_eq!(m.gpu, kept);
    }

    #[test]
    fn the_cost_that_held_brings_60_back_after_a_hitch() {
        let mut m = Sim::default();
        m.botw(1200);
        m.run(3, 1.6);
        assert!(m.s.k == 2 && near(m.s.cref, 0.86));
        m.botw(600);
        assert_eq!((m.s.k, m.s.probes, m.s.failed), (1, 1, 0));
        assert_eq!((m.s.probe, m.s.downs), (PnFrameProbe::Held, 1));
        assert!(m.in_time() && m.s.dropped == 0.0);

        // A heavier scene: no probe until the old one is back.
        let mut m = Sim::default();
        m.botw(1200);
        for i in 0..1200 {
            m.run(1, if i % 2 == 1 { 1.25 } else { 1.15 });
        }
        assert_eq!((m.s.k, m.s.probes, m.s.downs), (2, 0, 0));
        m.botw(600);
        assert_eq!((m.s.k, m.s.probes, m.s.failed), (1, 1, 0));

        // Hold 1 held only 5 s: that proves nothing.
        let mut m = Sim::default();
        m.botw(300);
        m.run(3, 1.6);
        m.botw(2000);
        assert_eq!((m.s.k, m.s.probes, m.s.cref), (2, 0, 0.0));
    }

    #[test]
    fn failed_same_cost_probes_spread_out() {
        let mut m = Sim::default();
        m.run(1200, 0.86);
        m.run(3, 1.6);
        let gaps = m.gaps(
            5,
            |s| s.probes,
            |m, _| m.run(1, if m.s.k == 1 { 1.3 } else { 0.86 }),
        );
        assert!(
            spread(&gaps[1..], &[120.0, 240.0, 480.0, 480.0]),
            "{gaps:?}"
        );
        assert!(m.s.failed >= 4 && near(m.s.cref, 0.86) && m.in_time());
    }

    #[test]
    fn a_movie_keeps_the_cost_a_sustained_run_proved() {
        for (frames, proved) in [(1200, true), (300, false)] {
            let mut m = Sim::default();
            m.run(frames, 0.86);
            m.movie(600);
            assert!(near(m.s.cref_at[1], if proved { 0.86 } else { 0.0 }));
            // A hitch 1 s after it: the saved cost brings 60 back.
            m.run(60, 0.86);
            let probes = m.s.probes;
            m.run(3, 1.6);
            for _ in 0..1200 {
                m.run(1, if m.s.k == 1 { 0.86 } else { 0.9 });
            }
            assert_eq!(
                (m.s.k, m.s.probes > probes),
                (if proved { 1 } else { 2 }, proved)
            );
        }

        // Short runs between movies keep it, another sustained one replaces it.
        let mut m = Sim::default();
        m.run(1200, 0.86);
        m.movie(120);
        m.run(120, 0.6);
        m.movie(120);
        assert!(near(m.s.cref_at[1], 0.86));
        m.run(1200, 0.6);
        m.movie(120);
        assert!(near(m.s.cref_at[1], 0.6));
    }

    #[test]
    fn a_cost_learned_from_a_hitch_outlives_a_movie() {
        let mut m = Sim::default();
        m.run(1200, 0.86);
        m.run(3, 1.6);
        let held = m.s.cref;
        m.run_capped(1, 0.5, 2, 3, 0);
        assert!(near(held, 0.86) && m.s.cref == 0.0 && m.s.run <= 2.0);
        m.run_capped(120, 0.5, 2, 3, 0);
        m.run(1, 0.5);
        assert_eq!(m.s.cref, held);

        // Tears of the Kingdom's prerendered movies: pipeline compiles 1 s after one step it up before 8 s relearn the cost.
        let mut m = Sim::default();
        m.run(1200, 0.86);
        m.run(3, 1.6);
        let scene = |m: &mut Sim, n| {
            for _ in 0..n {
                m.run(1, if m.s.k == 1 { 0.86 } else { 0.9 });
            }
        };
        scene(&mut m, 1200);
        m.movie(600);
        m.run(60, 0.86);
        m.run(3, 1.6);
        scene(&mut m, 600);
        for _ in 0..600 {
            scene(&mut m, 1);
            assert_eq!(m.s.k, 1);
        }
    }

    #[test]
    fn a_thermal_caps_end_brings_60_back_where_it_fits() {
        // 30 fps for 60 s; BotW on an iPhone: 0.86 at hold 1, 1.5 at hold 2. The first 10 frames at hold 1 take 1.5.
        enum After {
            Holds,
            /// The clock takes 1 s, so the probe at the cap's end fails.
            SlowClock,
            /// Hold 1 takes 1.3 for good.
            Heavier,
        }
        for after in [After::Holds, After::SlowClock, After::Heavier] {
            const RISE: i32 = 2400;
            const END: i32 = RISE + 3600;
            let mut m = Sim::default();
            let (mut since1, mut at1, mut ups, mut probes) = (0, 0, 0, 0);
            let (mut last, mut gap) = (0.0, f64::MAX);
            for i in 0..END {
                let kmin = if (600..RISE).contains(&i) { 2 } else { 1 };
                let k = m.k(kmin);
                since1 = if k == 1 { since1 + 1 } else { 0 };
                let work = match after {
                    _ if k >= 2 => 1.5,
                    _ if i < RISE => 0.86,
                    After::Heavier => 1.3,
                    _ if since1 <= 10 => 1.5,
                    After::SlowClock if i < RISE + 60 => 1.5,
                    _ => 0.86,
                };
                m.gpu_frame(work, work, kmin, 4 - kmin);
                if i == RISE - 1 {
                    ups = m.s.ups;
                }
                at1 += i32::from(i >= END - 600 && m.s.k == 1);
                if i > RISE + 1200 && m.s.probes != probes {
                    if last > 0.0 {
                        gap = gap.min(m.real - last);
                    }
                    last = m.real;
                }
                probes = m.s.probes;
            }
            match after {
                After::Holds => assert_eq!((m.s.k, at1, m.s.ups - ups), (1, 600, 0)),
                After::SlowClock => assert_eq!((m.s.k, at1), (1, 600)),
                After::Heavier => {
                    assert!(at1 < 100 && gap >= PN_FRAME_STEP_HOLD_MAX && m.in_time());
                }
            }
        }
    }

    #[test]
    fn one_refresh_of_slack_on_a_165_hz_screen() {
        // Cheap frames show on the refreshes nearest their slots.
        for (slack, k, downs) in [(60.0 / 165.0, 1, 2), (0.0, 3, 0)] {
            let mut s = PnFrameStep {
                k: 3,
                step: 3,
                kmin: 1,
                hold: HOLD_START,
                shown_slack: slack,
                ..PnFrameStep::default()
            };
            for i in 0..360 {
                let ms = match s.k {
                    3 if i % 4 == 0 => 54.545,
                    3 => 48.485,
                    2 if i % 2 == 0 => 36.364,
                    2 => 30.303,
                    _ if i % 4 == 0 => 12.121,
                    _ => 18.182,
                };
                s.next(ms * 60.0 / 1000.0, 0.6, 1, 3, 0, false);
            }
            assert_eq!((s.k, s.downs), (k, downs));
        }
        // It does not hide work.
        let mut m = Sim::default();
        m.s.shown_slack = 60.0 / 165.0;
        m.run(60, 0.5);
        m.run(300, 1.32);
        assert_eq!(m.s.k, 2);
    }
}
