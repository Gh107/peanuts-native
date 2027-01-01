// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The replay's ADPF performance hint session: the platform's calls. What to do with them is `rt-gpu-hal`'s (`adpf.rs`).
//!
//! The entry points are looked up at run time: API 33 has the core, 34 `setThreads`, 35 `reportActualWorkDuration2`, 36 the session
//! configuration and the features.

use super::super::phone;
use super::super::replay::{gpb_gpu_ms, now_ns, vka_replay_device};
use super::*;
use crate::exec::times::pn_vkb_frame_began;
use rt_gpu_hal::adaptive::PnAdpfPlan;
use rt_gpu_hal::adpf::*;
use rt_gpu_hal::live::pn_hal_adpf_plan;
use std::cell::Cell;
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering::Relaxed;

type Object = *mut c_void;

unsafe extern "C" {
    // vka_dev.c: the shortest period the game presented with
    static vka_period_min_ns: AtomicI64;
}

/// Reports with a GPU time (API 35).
struct Work {
    create: unsafe extern "C" fn() -> Object,
    start: Option<unsafe extern "C" fn(Object, i64)>,
    total: Option<unsafe extern "C" fn(Object, i64)>,
    cpu: Option<unsafe extern "C" fn(Object, i64)>,
    gpu: unsafe extern "C" fn(Object, i64),
    report: unsafe extern "C" fn(Object, Object) -> c_int,
}

/// A session made from a configuration (API 36).
struct Configured {
    create: unsafe extern "C" fn() -> Object,
    release: Option<unsafe extern "C" fn(Object)>,
    threads: unsafe extern "C" fn(Object, *const i32, usize),
    target: unsafe extern "C" fn(Object, i64),
    pipeline: unsafe extern "C" fn(Object, bool),
    session: unsafe extern "C" fn(Object, Object, *mut Object) -> c_int,
}

struct Calls {
    manager: unsafe extern "C" fn() -> Object,
    create: unsafe extern "C" fn(Object, *const i32, usize, i64) -> Object,
    target: unsafe extern "C" fn(Object, i64) -> c_int,
    report: unsafe extern "C" fn(Object, i64) -> c_int,
    threads: Option<unsafe extern "C" fn(Object, *const i32, usize) -> c_int>,
    close: Option<unsafe extern "C" fn(Object)>,
    /// `APerformanceHint_reportActualWorkDuration2` is there.
    has_report2: bool,
    has_create_config: bool,
    work: Option<Work>,
    configured: Option<Configured>,
    preferred_rate: i64,
}

/// The session, and the work duration object its reports use.
struct Session {
    is: Object,
    work: Object,
    reports: u32,
}
// SAFETY: the platform's objects may be used from any thread, one at a time.
unsafe impl Send for Session {}

static SESSION: Mutex<Session> = Mutex::new(Session {
    is: null_mut(),
    work: null_mut(),
    reports: 0,
});

/// The platform's calls when it makes sessions, looked up once: the threads that come meanwhile wait for it.
static CALLS: OnceLock<Option<Calls>> = OnceLock::new();

fn calls() -> Option<&'static Calls> {
    CALLS.get_or_init(look_up).as_ref()
}

fn look_up() -> Option<Calls> {
    let enabled = config().is_none_or(|c| c.dev.adpf_enabled);
    let library = enabled.then(platform).flatten();
    macro_rules! find {
        ($name:literal) => {
            // SAFETY: the platform's declaration of the function.
            library.and_then(|l| unsafe { function(l, $name) })
        };
    }
    type Number<T> = unsafe extern "C" fn(Object) -> T;
    let preferred: Option<Number<i64>> = find!(c"APerformanceHint_getPreferredUpdateRateNanos");
    let most: Option<Number<i32>> = find!(c"APerformanceHint_getMaxGraphicsPipelineThreadsCount");
    let feature: Option<unsafe extern "C" fn(c_int) -> bool> =
        find!(c"APerformanceHint_isFeatureSupported");
    let has_report2 = find!(c"APerformanceHint_reportActualWorkDuration2")
        .is_some_and(|f: *mut c_void| !f.is_null());
    let has_create_config = find!(c"APerformanceHint_createSessionUsingConfig")
        .is_some_and(|f: *mut c_void| !f.is_null());
    let work = || {
        Some(Work {
            create: find!(c"AWorkDuration_create")?,
            start: find!(c"AWorkDuration_setWorkPeriodStartTimestampNanos"),
            total: find!(c"AWorkDuration_setActualTotalDurationNanos"),
            cpu: find!(c"AWorkDuration_setActualCpuDurationNanos"),
            gpu: find!(c"AWorkDuration_setActualGpuDurationNanos")?,
            report: find!(c"APerformanceHint_reportActualWorkDuration2")?,
        })
    };
    let configured = || {
        Some(Configured {
            create: find!(c"ASessionCreationConfig_create")?,
            release: find!(c"ASessionCreationConfig_release"),
            threads: find!(c"ASessionCreationConfig_setTids")?,
            target: find!(c"ASessionCreationConfig_setTargetWorkDurationNanos")?,
            pipeline: find!(c"ASessionCreationConfig_setGraphicsPipeline")?,
            session: find!(c"APerformanceHint_createSessionUsingConfig")?,
        })
    };
    let (work, configured) = (work(), configured());
    let (has_work, has_configured) = (work.is_some(), configured.is_some());
    let (threads, close) = (
        find!(c"APerformanceHint_setThreads"),
        find!(c"APerformanceHint_closeSession"),
    );
    let made = || {
        Some(Calls {
            manager: find!(c"APerformanceHint_getManager")?,
            create: find!(c"APerformanceHint_createSession")?,
            target: find!(c"APerformanceHint_updateTargetWorkDuration")?,
            report: find!(c"APerformanceHint_reportActualWorkDuration")?,
            threads,
            close,
            has_report2,
            has_create_config,
            work,
            configured,
            preferred_rate: 0,
        })
    };
    let mut calls = made();
    // SAFETY: the platform's calls, the manager it gave.
    let (manager, supported) = unsafe {
        let manager = calls.as_ref().map(|c| (c.manager)());
        let manager = manager.filter(|m| !m.is_null());
        let rate = manager.zip(preferred).map_or(0, |(m, rate)| rate(m));
        if let Some(calls) = &mut calls {
            calls.preferred_rate = rate;
        }
        (manager, |i| feature.is_some_and(|f| f(i)))
    };
    let preferred_rate_ns = calls.as_ref().map_or(0, |c| c.preferred_rate);
    let caps = PnAdpfCaps {
        enabled,
        has_manager: manager.is_some(),
        has_threads: threads.is_some(),
        has_close: close.is_some(),
        has_report2: has_work,
        has_create_cfg: has_configured,
        has_feature_fn: feature.is_some(),
        feat_sessions: supported(0),
        feat_graphics_pipeline: supported(3),
        pipeline_enabled: config().is_none_or(|c| c.dev.adpf_pipeline),
        preferred_rate_ns,
        // SAFETY: the platform's manager.
        max_pipeline_threads: manager.zip(most).map_or(0, |(m, most)| unsafe { most(m) }),
    };
    if enabled && manager.is_some() && feature.is_some() {
        let flags = std::array::from_fn::<_, 6, _>(|i| supported(i as c_int));
        let most = caps.max_pipeline_threads;
        // SAFETY: room for the line, and the six flags.
        let line = written(224, |to, n| unsafe {
            pn_hal_adpf_format_features(to, n, flags.as_ptr(), has_work, preferred_rate_ns, most);
        });
        say!("{line}");
    }
    // SAFETY: the capabilities, which it copies.
    match unsafe { pn_hal_adpf_init(&caps) } {
        PnAdpfInitResult::Disabled => say!("DM_VK_ADPF=0: no performance hint session"),
        PnAdpfInitResult::NoManager => red!(
            "no ADPF performance hint manager: the frame's threads run on the default governor"
        ),
        PnAdpfInitResult::Unsupported => say!(
            "ADPF hint sessions not supported by platform Power HAL (preferred_rate={preferred_rate_ns}): default governor"
        ),
        PnAdpfInitResult::Ready => return calls,
    }
    None
}

impl Configured {
    /// A session, or why there is none.
    fn make(&self, manager: Object, plan: &PnAdpfAction, pipeline: bool) -> (Object, c_int) {
        let mut session = null_mut();
        // SAFETY: the platform's calls with its own objects; the threads and their count.
        unsafe {
            let c = (self.create)();
            if c.is_null() {
                return (session, libc::ENOMEM);
            }
            (self.threads)(c, plan.tids.as_ptr(), plan.nt as usize);
            (self.target)(c, plan.target_ns);
            (self.pipeline)(c, pipeline);
            let r = (self.session)(manager, c, &mut session);
            if let Some(release) = self.release {
                release(c);
            }
            (if r == 0 { session } else { null_mut() }, r)
        }
    }
}

#[cfg(target_os = "android")]
unsafe fn errno() -> *mut c_int {
    // SAFETY: this thread's.
    unsafe { libc::__errno() }
}
#[cfg(target_os = "linux")]
unsafe fn errno() -> *mut c_int {
    // SAFETY: this thread's.
    unsafe { libc::__errno_location() }
}

impl Session {
    /// Brings the session to what the policy asks for: its threads, or a new one.
    fn update(&mut self, calls: &Calls) {
        for _ in 0..3 {
            let now = now_ns();
            let plan = pn_hal_adpf_plan_update(now);
            match plan.kind {
                PnAdpfActionKind::None => return,
                PnAdpfActionKind::SetThreads => {
                    let set = calls.threads.filter(|_| !self.is.is_null());
                    // SAFETY: the session, the threads and their count.
                    let ok = set.is_some_and(|set| unsafe {
                        set(self.is, plan.tids.as_ptr(), plan.nt as usize) == 0
                    });
                    if !pn_hal_adpf_on_set_threads(ok).retry_now {
                        return;
                    }
                }
                PnAdpfActionKind::CreateSession => {
                    if !self.create(calls, &plan, now) {
                        return;
                    }
                }
            }
        }
    }

    /// Whether to go on at once.
    fn create(&mut self, calls: &Calls, plan: &PnAdpfAction, now: u64) -> bool {
        // SAFETY: the platform's call.
        let manager = unsafe { (calls.manager)() };
        let (mut made, mut code, mut error) = (null_mut(), 0, 0);
        if plan.use_pipeline
            && let Some(configured) = &calls.configured
        {
            (made, code) = configured.make(manager, plan, true);
        }
        let pipeline = !made.is_null();
        let pipeline_failed = plan.use_pipeline && !pipeline;
        if made.is_null() {
            // SAFETY: the platform's call, the threads and their count; this thread's error number.
            unsafe {
                *errno() = 0;
                let (threads, n) = (plan.tids.as_ptr(), plan.nt as usize);
                made = (calls.create)(manager, threads, n, plan.target_ns);
                error = *errno();
            }
        }
        if made.is_null()
            && !plan.use_pipeline
            && let Some(configured) = &calls.configured
        {
            (made, code) = configured.make(manager, plan, false);
        }
        if !made.is_null() {
            if let Some(close) = calls.close.filter(|_| !self.is.is_null()) {
                // SAFETY: the session before, which nothing uses any more.
                unsafe { close(self.is) };
            }
            self.is = made;
        }
        let out = pn_hal_adpf_on_create(!made.is_null(), pipeline, pipeline_failed, now);
        if out.log_plain_fallback {
            say!(
                "ADPF graphics pipeline session of {} threads not made ({code}): a plain one",
                plan.nt
            );
        }
        if out.log_created {
            say!(
                "ADPF session{}: {} threads, target {:.2} ms{}",
                if pipeline { " (graphics pipeline)" } else { "" },
                out.nt,
                out.target_ns as f64 / 1e6,
                if out.recovered_after != 0 {
                    " (recovered)"
                } else {
                    ""
                }
            );
        }
        if out.log_red {
            let (chip, api) = phone();
            let chip = CString::new(chip).unwrap_or_default();
            // SAFETY: room for the line, strings, the threads and their count.
            let line = written(448, |to, n| unsafe {
                let why = if error != 0 {
                    libc::strerror(error)
                } else {
                    null_mut()
                };
                pn_hal_adpf_format_fail_ex(
                    to,
                    n,
                    api,
                    chip.as_ptr(),
                    plan.tids.as_ptr(),
                    plan.nt,
                    plan.target_ns,
                    calls.preferred_rate,
                    code,
                    error,
                    why,
                    out.fail_count,
                    out.max_retries,
                    calls.threads.is_some(),
                    calls.has_report2,
                    calls.has_create_config,
                    calls.close.is_some(),
                );
            });
            red!("{line}");
        }
        out.retry_now
    }

    /// A frame's durations, with the GPU's: from `start`, `total` long, of which the CPU worked `cpu`.
    fn report(&mut self, work: &Work, [start, total, cpu, gpu]: [i64; 4], span: bool, target: i64) {
        // SAFETY: the platform's calls with its own objects.
        unsafe {
            if self.work.is_null() {
                self.work = (work.create)();
            }
            if self.work.is_null() {
                return;
            }
            let set = [
                (work.start, start),
                (work.total, total),
                (work.cpu, cpu.max(0)),
            ];
            for (f, ns) in set {
                if let Some(f) = f {
                    f(self.work, ns);
                }
            }
            (work.gpu)(self.work, gpu);
            let r = if self.is.is_null() {
                0
            } else {
                (work.report)(self.is, self.work)
            };
            let before = self.reports;
            self.reports = before.saturating_add(1);
            if r != 0 && before < 3 {
                let what = if span {
                    "of the frame's span"
                } else {
                    "with GPU time"
                };
                red!("ADPF report {what}: {r}");
            } else if r == 0 && before == 0 {
                say!(
                    "ADPF: frames report their {} ({:.2} ms, GPU {:.2} ms) against {:.2} ms",
                    if span { "span" } else { "GPU time" },
                    total as f64 / 1e6,
                    gpu as f64 / 1e6,
                    target as f64 / 1e6
                );
            }
        }
    }
}

thread_local! {
    /// 0: not asked yet, 1: nothing more to do, 2: joins at the next call.
    static JOINED: Cell<u8> = const { Cell::new(0) };
    /// This thread's CPU time, the wall time at its last frame, the last frame whose span was reported, and the
    /// cumulative replay worker submission CPU time at its last frame.
    static LAST: Cell<(i64, i64, u64, u64)> = const { Cell::new((0, 0, 0, 0)) };
}

/// CPU work duration (ns) to report to ADPF for a frame.
///
/// On backends where `rt_gpu_hal::adpf_report_replay_cpu_default_u8` is true (PowerVR), `vka_perf_frame`
/// runs on the present thread (~1 ms CPU) while the replay worker records draws (10-15 ms CPU), so taking
/// the max with the replay worker's CPU delta avoids CPU big-core underclocking. On all other backends
/// (`include_replay == false`), returns the present thread's CPU time unchanged.
fn frame_cpu_work(
    include_replay: bool,
    present_cpu: i64,
    have_prev: bool,
    prev_sub_cpu: u64,
    sub_cpu: u64,
) -> i64 {
    if !include_replay {
        return present_cpu;
    }
    let present = present_cpu.max(0);
    let replay = if have_prev {
        sub_cpu.saturating_sub(prev_sub_cpu).min(i64::MAX as u64) as i64
    } else {
        0
    };
    present.max(replay)
}

/// A thread the frame waits for joins the session, with this nice value when it is not 0.
#[unsafe(no_mangle)]
extern "C" fn vka_perf_thread(nice: c_int) {
    let joined = JOINED.get();
    if joined == 1 {
        return;
    }
    if nice != 0 && joined == 0 {
        // SAFETY: this thread's priority.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, nice) };
    }
    let Some(calls) = calls() else {
        JOINED.set(1);
        return;
    };
    let mut session = lock(&SESSION);
    // SAFETY: this thread's number.
    let done = pn_hal_adpf_register_tid(unsafe { libc::gettid() });
    JOINED.set(if done { 1 } else { 2 });
    session.update(calls);
}

/// Frames are reported with their GPU time.
fn with_gpu() -> bool {
    let calls = CALLS.get().and_then(|c| c.as_ref());
    calls.is_some_and(|c| c.work.is_some()) && live().is_none_or(|l| l.adpf_gpu.load(Relaxed))
}

/// What the policy goes by: the shortest period, the floor through ADPF, whether ADPF is what asks for clocks, `DM_VK_ADPF_SPAN`.
fn rules() -> (i64, c_int, bool, i32) {
    let transport = vka_replay_device().perf_hint == 0 && vka_floor_kgsl() == 0;
    let span = live().map_or(-1, |l| l.adpf_span_pct.load(Relaxed));
    (vka_floor_period_ns(), vka_floor_adpf(), transport, span)
}

fn plan(present_ns: i64) -> PnAdpfPlan {
    let (shortest, floor, transport, span) = rules();
    pn_hal_adpf_plan(shortest, present_ns, floor, transport, span, with_gpu())
}

/// What the session goes by, for the pace line.
pub(super) fn shown() -> String {
    let span = plan(0).span_pct;
    let (mut has, mut target) = (false, 0);
    // SAFETY: room for both.
    unsafe { pn_hal_adpf_status(&mut has, &mut target) };
    let against = target as f64 / 1e6;
    match (has, span) {
        (false, _) => "no session".into(),
        (_, 0) => format!("present period against {against:.1} ms"),
        _ => format!("span against {against:.1} ms"),
    }
}

/// The present thread, a game frame's present: `period_s` since the one before.
#[unsafe(no_mangle)]
extern "C" fn vka_perf_frame(period_s: f64) {
    pace::tick(period_s);
    // SAFETY: the C side's atomic.
    let shortest = unsafe { &vka_period_min_ns };
    let had = shortest.load(Relaxed);
    let now_shortest = pn_hal_adpf_period_min_step(period_s, had);
    if now_shortest != had {
        shortest.store(now_shortest, Relaxed);
    }
    let Some(calls) = calls() else {
        return;
    };
    vka_perf_thread(0);
    let (cpu_before, before, mut reported, sub_cpu_before) = LAST.get();
    let (cpu, now) = (
        clock(libc::CLOCK_THREAD_CPUTIME_ID),
        clock(libc::CLOCK_MONOTONIC),
    );
    let include_replay = rt_gpu_hal::adpf_report_replay_cpu_default_u8(
        u8::try_from(vka_hal_backend()).unwrap_or(u8::MAX),
    );
    let sub_cpu = if include_replay {
        vka_worker_sub_cpu()
    } else {
        0
    };
    let present_cpu = if cpu_before != 0 { cpu - cpu_before } else { 0 };
    let work = frame_cpu_work(
        include_replay,
        present_cpu,
        before != 0,
        sub_cpu_before,
        sub_cpu,
    );
    let with_gpu = with_gpu();
    let present = if period_s > 0.004 && period_s < 0.2 {
        (period_s * 1e9) as i64
    } else {
        16_666_667
    };
    let present = vka_cap_period_clamp(present);
    let (shortest, floor, transport, span) = rules();
    let plan = pn_hal_adpf_plan(shortest, present, floor, transport, span, with_gpu);
    let (mut gpu, mut start, mut total) = (0, 0, 0);
    if with_gpu || work > 0 {
        // the newest frame whose GPU time is in
        let f = vka_frame();
        for g in (2..14).take_while(|k| *k < f).map(|k| f - k) {
            let took = gpb_gpu_ms(g);
            if took.is_nan() || took <= 0.0 {
                continue;
            }
            if plan.span_pct == 0 {
                gpu = (took * 1e6) as i64;
                break;
            }
            if g <= reported {
                break;
            }
            let (span, began, at) = (vka_floor_span_of(g), pn_vkb_frame_began(g), now_ns());
            if span == 0 || began == 0 || began > at || at - began > 2_000_000_000 {
                continue;
            }
            gpu = (took * 1e6) as i64;
            (start, total) = (now - (at - began) as i64, span as i64);
            reported = g;
            break;
        }
    }
    LAST.set((cpu, now, reported, sub_cpu));
    let mut session = lock(&SESSION);
    pn_hal_adpf_note_frame_started();
    session.update(calls);
    let wall = if before != 0 { now - before } else { 0 };
    let decided = pn_hal_adpf_frame_decide(
        shortest, present, floor, transport, span, with_gpu, work, wall, gpu, start, total,
    );
    if decided.update_target && !session.is.is_null() {
        // SAFETY: the session.
        unsafe { (calls.target)(session.is, decided.target_ns) };
        say!("ADPF target {:.2} ms", decided.target_ns as f64 / 1e6);
    }
    match (decided.report_kind, &calls.work) {
        (PnAdpfReportKind::SpanReport2, Some(w)) => {
            session.report(w, [start, total, work, gpu], true, decided.target_ns);
        }
        (PnAdpfReportKind::GpuReport2, Some(w)) => {
            session.report(
                w,
                [before, now - before, work, gpu],
                false,
                decided.target_ns,
            );
        }
        (PnAdpfReportKind::LegacyReport, _) if !session.is.is_null() => {
            // SAFETY: the session.
            unsafe { (calls.report)(session.is, decided.report_ns) };
        }
        _ => {}
    }
}

/// `rt-nvn` `host/rate.rs`'s time constraint for its acquire and present thread (Apple's `THREAD_TIME_CONSTRAINT_POLICY`): that
/// thread joins the session, at display priority.
#[unsafe(no_mangle)]
extern "C" fn dm_perf_time_constraint(period_ns: u64) {
    vka_perf_thread(-8);
    let Some(calls) = calls() else {
        return;
    };
    let session = lock(&SESSION);
    // the frame cap's period for the GPU floor and ADPF
    let plan = plan(vka_cap_period_clamp(period_ns as i64));
    if plan.span_pct == 0
        && (4_000_000..=200_000_000).contains(&period_ns)
        && pn_hal_adpf_set_target(plan.target_ns)
        && !session.is.is_null()
    {
        // SAFETY: the session.
        unsafe { (calls.target)(session.is, plan.target_ns) };
    }
}

#[cfg(test)]
mod tests {
    use super::frame_cpu_work;

    #[test]
    fn frame_cpu_work_gates_replay_worker_delta_by_hal_policy() {
        const MS: u64 = 1_000_000;
        // Non-PowerVR backends keep present thread CPU time unchanged even when worker CPU jumps.
        assert_eq!(
            frame_cpu_work(false, MS as i64, true, 100 * MS, 115 * MS),
            MS as i64
        );
        assert_eq!(frame_cpu_work(false, 0, true, 0, 50 * MS), 0);

        // PowerVR path: first frame ignores initial cumulative worker CPU reading.
        assert_eq!(
            frame_cpu_work(true, MS as i64, false, 0, 500 * MS),
            MS as i64
        );
        // Inactive worker leaves present thread CPU time unchanged.
        assert_eq!(
            frame_cpu_work(true, 2 * MS as i64, true, 0, 0),
            2 * MS as i64
        );
        // Heavy replay worker overrides tiny present thread CPU time.
        assert_eq!(
            frame_cpu_work(true, MS as i64, true, 100 * MS, 113 * MS),
            13 * MS as i64
        );
        // Light replay worker keeps the larger present thread CPU time.
        assert_eq!(
            frame_cpu_work(true, 2 * MS as i64, true, 100 * MS, 101 * MS),
            2 * MS as i64
        );
        // Regressed counter or negative present CPU saturates cleanly.
        assert_eq!(frame_cpu_work(true, -5, true, 100 * MS, 90 * MS), 0);
        // Delta above i64::MAX clamps safely instead of wrapping negative.
        assert_eq!(frame_cpu_work(true, 0, true, 0, u64::MAX), i64::MAX);
    }
}
