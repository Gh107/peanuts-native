// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The pace lines, every `DM_VK_PACE_LOG=<ms>` (live; default 5000, 0 off): the shares of the presents' intervals, GPU time and span
//! p50 and p90, what the replay costs, the GPU clock floor, ADPF, heat and clocks (`rt-scheduler` `pace.rs`), then where the
//! recording's time went. And the heat itself, which the host asks for.
//!
//! The clocks tell a frame held by a clock cap (CPU caps of 1.7-2.0 GHz on a Galaxy S25 with Qualcomm's driver while the GPU clock
//! floor asked for its highest clock) from one that is not.

use super::super::super::cfmt::cut;
use super::super::super::work::pn_vkb_work_log;
use super::super::replay::{gpb_gpu_ms, now_ns, vka_shadow_on};
use super::*;
use rt_gpu_hal::adaptive::{pn_hal_pace_cpu, pn_hal_pace_gpu, pn_hal_thermal_scale};
use rt_gpu_hal::heat::pn_hal_live_heat;
use rt_gpu_hal::live::pn_hal_live_due;
use rt_gpu_hal::scale::pn_hal_live_load;
use rt_scheduler::pace::*;
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicI32, AtomicU64};

unsafe extern "C" {
    // runtime_config.rs, vka_hal.c, memory/shadow/host.rs
    safe fn vka_rt_thermal_cap() -> c_int;
    safe fn vka_hal_live_adapt_tick(heat: c_int, frame_ms_tenths: u32, target_ms_tenths: u32);
    fn vka_shadow_stats(
        slabs: *mut u64,
        syncs: *mut u64,
        skips: *mut u64,
        pages: *mut u64,
        hot_chunks: *mut u64,
        ns: *mut u64,
    );
    // vka_dev.c, vka_present.c
    fn vka_floor_state(percent: *mut c_int, held: *mut c_int) -> *const c_char;
    fn vka_submit_stats(lock_ns: *mut u64, call_ns: *mut u64, n: *mut u64);
    fn vka_qhold_stats(ns: *mut [u64; 4]);
    fn vka_present_rates(window_fps: *mut c_int, panel_hz: *mut f64);
    // vka_exec.c, vka_mem.c, vka_draw.c, vka_enc.c
    fn gpb_stats(operations: *mut u64, draws: *mut u64);
    fn vka_exec_phases(begin: *mut u64, prepare: *mut u64, commit: *mut u64);
    fn vka_exec_commit_parts(encoder: *mut u64, uploads: *mut u64, submit: *mut u64);
    fn vka_exec_begin_parts(slot: *mut u64, join: *mut u64);
    fn vka_mem_join_stats(idle_ns: *mut u64);
    safe fn vka_rec_tid() -> c_int;
    safe fn vka_enc_tid() -> c_int;
    fn vka_draw_pace(to: *mut c_char, n: usize, all_ms: *mut f64);
    fn vka_enc_pace(to: *mut c_char, n: usize, frames: f64);
    fn vka_rp_end_stats(to: *mut c_char, n: usize, ends: *mut u64);
}

/// The platform's thermal manager, looked up once from any thread.
struct Thermal {
    manager: *mut c_void,
    status: Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
    headroom: Option<unsafe extern "C" fn(*mut c_void, c_int) -> f32>,
}
// SAFETY: the platform's manager may be asked from any thread.
unsafe impl Send for Thermal {}
// SAFETY: as above.
unsafe impl Sync for Thermal {}

fn thermal() -> Option<&'static Thermal> {
    static THERMAL: OnceLock<Option<Thermal>> = OnceLock::new();
    let look_up = || {
        let library = platform()?;
        type Acquire = unsafe extern "C" fn() -> *mut c_void;
        // SAFETY: the platform's declarations.
        unsafe {
            let acquire: Acquire = function(library, c"AThermal_acquireManager")?;
            let manager = acquire();
            (!manager.is_null()).then(|| Thermal {
                manager,
                status: function(library, c"AThermal_getCurrentThermalStatus"),
                headroom: function(library, c"AThermal_getThermalHeadroom"),
            })
        }
    };
    THERMAL.get_or_init(look_up).as_ref()
}

/// The thermal status, -1: not available.
fn heat() -> c_int {
    let status = thermal().and_then(|t| Some((t.manager, t.status?)));
    // SAFETY: the platform's manager.
    status.map_or(-1, |(manager, status)| unsafe { status(manager) })
}

/// The heat on iOS's scale (0 nominal to 3 critical), read at most once a second; -1 unless `DM_THERMAL_CAP=1`.
#[unsafe(no_mangle)]
extern "C" fn dm_thermal_now() -> c_int {
    static ON: OnceLock<bool> = OnceLock::new();
    static KEPT: AtomicI32 = AtomicI32::new(-1);
    static AT: AtomicU64 = AtomicU64::new(0);
    if !*ON.get_or_init(|| vka_rt_thermal_cap() != 0) {
        return -1;
    }
    let (now, at) = (monotonic() + 1, AT.load(Relaxed));
    if at == 0 || now.wrapping_sub(at) >= 1_000_000_000 {
        // two threads may both read it at the turn of a second: harmless
        KEPT.store(pn_hal_thermal_scale(heat()) as c_int, Relaxed);
        AT.store(now, Relaxed);
    }
    KEPT.load(Relaxed)
}

/// What the recording and the encoder's threads did, in nanoseconds since the start.
#[derive(Clone, Copy, Default)]
struct Work {
    /// Submission start with the texture prepare in it, the texture prepare, the commit.
    phases: [u64; 3],
    /// Of the commit: the encoder's drain, uploads, the queue submit.
    commit: [u64; 3],
    /// Of the start: the wait for a command buffer slot, segment joins.
    begin: [u64; 2],
    joins_idle: u64,
    /// All queue submits: their lock, the driver, how many.
    submits: [u64; 3],
    /// The queue's lock held by the present's submit, by `vkQueuePresentKHR` and by the GPU clock floor, and the present on a queue
    /// of its own, without the lock.
    held: [u64; 4],
}

impl Work {
    fn now() -> Self {
        let mut w = Self::default();
        let Work {
            phases: [begin, prepare, commit],
            commit: [encoder, uploads, submit],
            begin: [slot, join],
            joins_idle,
            submits: [lock, call, n],
            held,
        } = &mut w;
        // SAFETY: room for each.
        unsafe {
            vka_qhold_stats(held);
            vka_exec_phases(begin, prepare, commit);
            vka_exec_commit_parts(encoder, uploads, submit);
            vka_submit_stats(lock, call, n);
            vka_exec_begin_parts(slot, join);
            vka_mem_join_stats(joins_idle);
        }
        w
    }
}

/// A thread's scheduling counters at the last line; `tid` 0: not read yet.
#[derive(Clone, Copy, Default)]
struct Scheduled {
    tid: c_int,
    at: PnPaceThr,
}

impl Scheduled {
    fn read(tid: c_int) -> Option<PnPaceThr> {
        if tid <= 0 {
            return None;
        }
        let file = |name| start_of(&format!("/proc/self/task/{tid}/{name}"), 2047);
        let mut t = PnPaceThr::default();
        // SAFETY: strings, and room for the counters.
        unsafe {
            if pn_sched_pace_schedstat(file("schedstat")?.as_ptr(), &mut t) == 0 {
                return None;
            }
            if let Some(status) = file("status")
                && pn_sched_pace_status(status.as_ptr(), &mut t) == 0
            {
                (t.vol, t.invol) = (0, 0);
            }
        }
        Some(t)
    }

    /// What the thread did a frame since the last line; a new thread's counters count from the next one.
    fn line(&mut self, tid: c_int, frames: f64, none: &str) -> String {
        let now = Self::read(tid);
        let first = std::mem::replace(&mut self.tid, tid) != tid;
        let Some(now) = now else {
            return none.into();
        };
        // SAFETY: two sets of counters.
        let d = unsafe { pn_sched_pace_thr_delta(&self.at, &now) };
        self.at = now;
        if first || frames == 0.0 {
            return "from the next line".into();
        }
        format!(
            "on a core {:.1} ms, waited for a core {:.1} ms, {:.0} blocked / {:.0} preempted switches",
            ms(d.run_ns) / frames,
            ms(d.wait_ns) / frames,
            d.vol as f64 / frames,
            d.invol as f64 / frames
        )
    }
}

/// The shadow pool's counters at the last line.
#[derive(Default, Clone, Copy)]
struct Shadow {
    seen: bool,
    syncs: u64,
    skips: u64,
    pages: u64,
    ns: u64,
    span_ns: u64,
    check_ns: u64,
    protect_ns: u64,
    cmp_ns: u64,
    copy_ns: u64,
    flush_ns: u64,
    unclean_slabs: u64,
    first_protect_calls: u64,
    reprotect_calls: u64,
    protect_batches: u64,
}

#[derive(Clone, Copy)]
struct ShadowWindow {
    seconds: f64,
    frames: f64,
    slabs: u64,
    hot: u64,
    untracked: u64,
    synced: u64,
    skipped: u64,
    copied: u64,
    ns: u64,
    span_ns: u64,
    check_ns: u64,
    protect_ns: u64,
    cmp_ns: u64,
    copy_ns: u64,
    flush_ns: u64,
    unclean_slabs: u64,
    first_protect_calls: u64,
    reprotect_calls: u64,
    protect_batches: u64,
}

fn format_shadow_line(w: ShadowWindow) -> String {
    let a_frame = |v: f64| {
        if w.frames != 0.0 {
            v / 1e6 / w.frames
        } else {
            0.0
        }
    };
    let each = if w.synced != 0 {
        w.skipped as f64 / w.synced as f64
    } else {
        0.0
    };
    format!(
        "shadow pool ({:.1} s): slabs={} syncs={} fast_skips={} ({each:.1} slabs a sync) pages_copied={} hot_chunks={} untracked={} unclean={} first_protect={} reprotect={} batches={}; a frame: copied {:.2} MB, sync {:.2} ms (span {:.2} check {:.2} protect {:.2} cmp {:.2} copy {:.2} flush {:.2})",
        w.seconds,
        w.slabs,
        w.synced,
        w.skipped,
        w.copied,
        w.hot,
        w.untracked,
        w.unclean_slabs,
        w.first_protect_calls,
        w.reprotect_calls,
        w.protect_batches,
        a_frame(w.copied.wrapping_shl(12) as f64),
        a_frame(w.ns as f64),
        a_frame(w.span_ns as f64),
        a_frame(w.check_ns as f64),
        a_frame(w.protect_ns as f64),
        a_frame(w.cmp_ns as f64),
        a_frame(w.copy_ns as f64),
        a_frame(w.flush_ns as f64),
    )
}

struct Window {
    pace: PnPace,
    /// The last frame whose GPU time went into the window.
    sampled: u64,
    /// Read at the adaptive HAL's tick alone: a second read soon after one gives NaN.
    headroom: f32,
    work: Work,
    recorder: Scheduled,
    encoder: Scheduled,
    shadow: Shadow,
}

static WINDOW: Mutex<Option<Box<Window>>> = Mutex::new(None);

fn since(now: u64, before: u64) -> f64 {
    now.wrapping_sub(before) as f64
}

impl Window {
    fn new() -> Box<Self> {
        Box::new(Window {
            pace: PnPace::default(),
            sampled: 0,
            headroom: f32::NAN,
            work: Work::default(),
            recorder: Scheduled::default(),
            encoder: Scheduled::default(),
            shadow: Shadow::default(),
        })
    }

    /// Where the recording's `recorded` ms a frame went. With no frames: only the counters, for the window that starts here.
    fn cost(&mut self, f: u64, frames: f64, recorded: f64) {
        let w = Work::now();
        let before = std::mem::replace(&mut self.work, w);
        let (recorder, encoder) = (vka_rec_tid(), vka_enc_tid());
        let recorder = self.recorder.line(recorder, frames, "not readable");
        let none = if encoder != 0 { "not readable" } else { "off" };
        let encoder = self.encoder.line(encoder, frames, none);
        let mut all = 0.0;
        // SAFETY: room for the lines and the time.
        let (draws, calls) = unsafe {
            (
                written(700, |to, n| vka_draw_pace(to, n, &mut all)),
                written(400, |to, n| vka_enc_pace(to, n, frames)),
            )
        };
        let a_frame = |now: u64, before: u64| match frames {
            0.0 => 0.0,
            n => since(now, before) / 1e6 / n,
        };
        let drawn = if frames != 0.0 { all / frames } else { 0.0 };
        let [begin, prepare, commit] = [0, 1, 2].map(|i| a_frame(w.phases[i], before.phases[i]));
        let start = begin - prepare;
        let other = recorded - drawn - prepare - start - commit;
        if frames != 0.0 {
            let [slot, join] = [0, 1].map(|i| a_frame(w.begin[i], before.begin[i]));
            let idle = a_frame(w.joins_idle, before.joins_idle);
            let parts = [0, 1, 2].map(|i| a_frame(w.commit[i], before.commit[i]));
            let [lock, call] = [0, 1].map(|i| a_frame(w.submits[i], before.submits[i]));
            let held = [0, 1, 2, 3].map(|i| a_frame(w.held[i], before.held[i]));
            let both = a_frame(
                w.held[0].wrapping_add(w.held[1]),
                before.held[0].wrapping_add(before.held[1]),
            );
            say!(
                "pace cost up to frame {f}, a frame: recording {recorded:.1} ms = draws {drawn:.1} + texture prepare {prepare:.1} + submission start {start:.1} (waiting for a command buffer slot's GPU work {slot:.1}, segment joins {join:.1} (queue idle {idle:.1}), the rest {:.1}) + commit {commit:.1} (encoder drain {:.1}, uploads {:.1}, queue submit {:.1}) + other records {other:.1}; all queue submits {:.1} a frame: their lock {lock:.1} ms, the driver {call:.1} ms; the lock held by the present {both:.1} ms (its submit {:.1}, vkQueuePresentKHR {:.1}; on its own queue, without the lock, {:.1}) and the GPU clock floor {:.1}; replay thread {recorder}; encoder {encoder}; encoder calls ms (count): {}; {}",
                start - slot - join,
                parts[0],
                parts[1],
                parts[2],
                since(w.submits[2], before.submits[2]) / frames,
                held[0],
                held[1],
                held[3],
                held[2],
                if calls.is_empty() { "none" } else { &calls },
                if draws.is_empty() {
                    "no draws timed"
                } else {
                    &draws
                }
            );
        }
        pn_vkb_work_log(f, frames, other);
    }

    fn shadow(&mut self, seconds: f64, frames: f64) {
        let [mut slabs, mut syncs, mut skips, mut pages, mut hot, mut ns] = [0; 6];
        // SAFETY: room for each.
        unsafe {
            vka_shadow_stats(
                &mut slabs, &mut syncs, &mut skips, &mut pages, &mut hot, &mut ns,
            );
        }
        let detail = crate::memory::shadow::stats();
        let now = Shadow {
            seen: true,
            syncs,
            skips,
            pages,
            ns,
            span_ns: detail.span_ns,
            check_ns: detail.check_ns,
            protect_ns: detail.protect_ns,
            cmp_ns: detail.cmp_ns,
            copy_ns: detail.copy_ns,
            flush_ns: detail.flush_ns,
            unclean_slabs: detail.unclean_slabs,
            first_protect_calls: detail.first_protect_calls,
            reprotect_calls: detail.reprotect_calls,
            protect_batches: detail.protect_batches,
        };
        if !self.shadow.seen {
            // the first window counts from here, not from the start of the process
            self.shadow = now;
        }
        let before = std::mem::replace(&mut self.shadow, now);
        let synced = syncs.wrapping_sub(before.syncs);
        let skipped = skips.wrapping_sub(before.skips);
        let copied = pages.wrapping_sub(before.pages);
        if synced > 0 || slabs > 0 {
            let line = format_shadow_line(ShadowWindow {
                seconds,
                frames,
                slabs,
                hot,
                untracked: crate::memory::shadow::untracked(),
                synced,
                skipped,
                copied,
                ns: ns.wrapping_sub(before.ns),
                span_ns: now.span_ns.wrapping_sub(before.span_ns),
                check_ns: now.check_ns.wrapping_sub(before.check_ns),
                protect_ns: now.protect_ns.wrapping_sub(before.protect_ns),
                cmp_ns: now.cmp_ns.wrapping_sub(before.cmp_ns),
                copy_ns: now.copy_ns.wrapping_sub(before.copy_ns),
                flush_ns: now.flush_ns.wrapping_sub(before.flush_ns),
                unclean_slabs: now.unclean_slabs.wrapping_sub(before.unclean_slabs),
                first_protect_calls: now
                    .first_protect_calls
                    .wrapping_sub(before.first_protect_calls),
                reprotect_calls: now.reprotect_calls.wrapping_sub(before.reprotect_calls),
                protect_batches: now.protect_batches.wrapping_sub(before.protect_batches),
            });
            say!("{line}");
        }
    }

    fn tick(&mut self, period_s: f64) {
        if pn_hal_live_due() {
            // the adaptive HAL's own tick, every 5 s whether or not the pace log is on
            let status = heat();
            let headroom = thermal().and_then(|t| Some((t.manager, t.headroom?)));
            // SAFETY: the platform's manager.
            self.headroom = headroom.map_or(f32::NAN, |(m, headroom)| unsafe { headroom(m, 0) });
            pn_hal_live_heat(status, self.headroom);
            vka_hal_live_adapt_tick(status, 0, 0);
        }
        let every = live().map_or(5000, |l| l.pace_log_ms.load(Relaxed));
        if every <= 0 {
            return;
        }
        let (now, f, cpu) = (now_ns(), vka_frame(), vka_worker_sub_cpu());
        let (mut draws, mut recorded) = (0, 0);
        // SAFETY: room for each.
        unsafe {
            gpb_stats(null_mut(), &mut draws);
            vka_worker_waits(null_mut(), &mut recorded);
        }
        let newest = f.saturating_sub(10); // GPU times come in a few frames late
        if self.pace.t0 == 0 {
            self.cost(f, 0.0, 0.0);
            // the pass ends' totals start with the first window
            // SAFETY: room for the line, and the window.
            unsafe {
                written(8, |to, n| vka_rp_end_stats(to, n, &mut 0));
                pn_sched_pace_reset(&mut self.pace, now, f, draws, recorded, cpu);
            }
            self.sampled = newest;
            return;
        }
        // SAFETY: the window.
        unsafe { pn_sched_pace_frame(&mut self.pace, period_s) };
        self.sampled = self.sampled.max(newest.saturating_sub(64)); // (the rings keep 64 frames)
        for g in self.sampled + 1..=newest {
            let span = ms(vka_floor_span_of(g));
            // SAFETY: the window.
            unsafe { pn_sched_pace_gpu_sample(&mut self.pace, gpb_gpu_ms(g), span) };
        }
        self.sampled = self.sampled.max(newest);
        if now.wrapping_sub(self.pace.t0) < every as u64 * 1_000_000 {
            return;
        }
        self.line(now, f, [draws, recorded, cpu], period_s);
        // SAFETY: the window.
        unsafe { pn_sched_pace_reset(&mut self.pace, now, f, draws, recorded, cpu) };
    }

    fn line(&mut self, now: u64, f: u64, [draws, recorded, cpu]: [u64; 3], period_s: f64) {
        let p = &mut self.pace;
        let seconds = since(now, p.t0) / 1e9;
        let frames = f.saturating_sub(p.f0) as f64;
        let a_frame = |v: f64| if frames != 0.0 { v / frames } else { 0.0 };
        let (mut percent, mut held) = (-1, 0);
        let (mut window, mut panel) = (0, 0.0);
        // SAFETY: the window, room for the lines and the numbers; a string.
        let (intervals, cores, gpu_clock, mut floor, [gpu50, gpu90, span50, span90]) = unsafe {
            let floor = text(vka_floor_state(&mut percent, &mut held));
            vka_present_rates(&mut window, &mut panel);
            let (gpu, span) = (p.gpu_us.as_mut_ptr(), p.span_us.as_mut_ptr());
            let of = [
                (gpu, p.ng, 50),
                (gpu, p.ng, 90),
                (span, p.ns, 50),
                (span, p.ns, 90),
            ];
            (
                written(96, |to, n| pn_sched_pace_intervals(p, to, n)),
                written(160, |to, n| pn_hal_pace_cpu(to, n)),
                written(48, |to, n| pn_hal_pace_gpu(to, n)),
                floor,
                of.map(|(v, n, percent)| pn_sched_pace_pct(v, n, percent)),
            )
        };
        if percent >= 0 {
            floor = format!("{floor} {percent} % ({held})");
        }
        cut(&mut floor, 48);
        let recording = a_frame(since(recorded, p.rec0) / 1e6);
        say!(
            "pace up to frame {f} ({seconds:.1} s): interval {intervals}; {:.1} fps; GPU busy p50/p90 {gpu50:.1}/{gpu90:.1} ms, recording start to GPU end p50/p90 {span50:.1}/{span90:.1} ms; replay recording {recording:.1} ms a frame (its CPU {:.1}), {:.0} draws; GPU clock floor {floor}; ADPF {}; window {window} fps, panel {panel:.2} Hz; thermal {}, headroom {}; CPU MHz {cores}; GPU MHz {gpu_clock}",
            frames / seconds,
            a_frame(since(cpu, p.cpu0) / 1e6),
            a_frame(since(draws, p.draws0)),
            hint::shown(),
            heat(),
            if self.headroom.is_nan() {
                "nan".into()
            } else {
                format!("{:.2}", self.headroom)
            }
        );
        // what the resolution scale Auto goes by
        let period = vka_cap_period_clamp((period_s * 1e9) as i64);
        pn_hal_live_load(seconds, frames / seconds, period, gpu50, recording);
        if vka_shadow_on() != 0 {
            self.shadow(seconds, frames);
        }
        // the window's pass ends by cause
        let mut ends = 0;
        // SAFETY: room for the line.
        let causes = written(1024, |to, n| unsafe { vka_rp_end_stats(to, n, &mut ends) });
        say!("pass ends up to frame {f} ({frames:.0} frames, {ends} ends): {causes}");
        self.cost(f, frames, recording);
    }
}

/// The present thread, at each present of a game frame.
pub(super) fn tick(period_s: f64) {
    lock(&WINDOW).get_or_insert_with(Window::new).tick(period_s);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_shadow_line_includes_timing_split_and_counts() {
        let line = format_shadow_line(ShadowWindow {
            seconds: 5.0,
            frames: 100.0,
            slabs: 4050,
            hot: 2,
            untracked: 0,
            synced: 1000,
            skipped: 900,
            copied: 256,
            ns: 2_200_000_000,
            span_ns: 100_000_000,
            check_ns: 200_000_000,
            protect_ns: 1_500_000_000,
            cmp_ns: 150_000_000,
            copy_ns: 250_000_000,
            flush_ns: 50_000_000,
            unclean_slabs: 4200,
            first_protect_calls: 300,
            reprotect_calls: 1700,
            protect_batches: 900,
        });
        assert_eq!(
            line,
            "shadow pool (5.0 s): slabs=4050 syncs=1000 fast_skips=900 (0.9 slabs a sync) pages_copied=256 hot_chunks=2 untracked=0 unclean=4200 first_protect=300 reprotect=1700 batches=900; a frame: copied 0.01 MB, sync 22.00 ms (span 1.00 check 2.00 protect 15.00 cmp 1.50 copy 2.50 flush 0.50)"
        );
    }
}
