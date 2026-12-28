// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Unit tests for the ADPF session state machine (`adpf.rs`) and `cores_held` thermal wiring (`live.rs`).

use std::ffi::{CStr, CString, c_char};
use std::sync::Mutex;

use rt_gpu_hal::{
    AdpfState, DEFAULT_ADPF_TARGET_NS, MAX_CREATE_RETRIES, PN_ADPF_MAX_TIDS, PeriodMinTracker,
    PnAdpfActionKind, PnAdpfCaps, PnAdpfInitResult, PnAdpfReportKind, PnThermalLevel, adapt_init,
    adapt_step, decide_frame_report, effective_thermal_status, pn_hal_adpf_format_fail_ex,
    pn_hal_adpf_format_features, pn_hal_adpf_init, pn_hal_adpf_is_usable,
    pn_hal_adpf_note_frame_started, pn_hal_adpf_on_create, pn_hal_adpf_plan_update,
    pn_hal_adpf_register_tid, pn_hal_adpf_reset, pn_hal_adpf_set_target, pn_hal_adpf_status,
    PnAdaptiveSample,
};

static GLOBAL_LOCK: Mutex<()> = Mutex::new(());

fn base_caps() -> PnAdpfCaps {
    PnAdpfCaps {
        enabled: true,
        has_manager: true,
        has_threads: true,
        has_close: true,
        has_report2: true,
        has_create_cfg: false,
        has_feature_fn: false,
        feat_sessions: false,
        feat_graphics_pipeline: false,
        pipeline_enabled: true,
        preferred_rate_ns: 16_666_667,
        max_pipeline_threads: 0,
    }
}

fn always_alive(_tid: i32) -> bool {
    true
}

#[test]
fn api_33_to_36_init_capability_gating() {
    let mut s = AdpfState::new();

    // Disabled by DM_VK_ADPF=0.
    let mut c = base_caps();
    c.enabled = false;
    assert_eq!(s.init(c), PnAdpfInitResult::Disabled);
    assert!(!s.is_usable());

    // Manager missing.
    let mut c = base_caps();
    c.has_manager = false;
    assert_eq!(s.init(c), PnAdpfInitResult::NoManager);
    assert!(!s.is_usable());

    // API 34/35 without isFeatureSupported: preferred_rate == -1 means unsupported Power HAL.
    let mut c = base_caps();
    c.preferred_rate_ns = -1;
    assert_eq!(s.init(c), PnAdpfInitResult::Unsupported);
    assert!(!s.is_usable());

    // API 36 with isFeatureSupported: feat_sessions == false means unsupported.
    let mut c = base_caps();
    c.has_feature_fn = true;
    c.feat_sessions = false;
    c.has_create_cfg = true;
    assert_eq!(s.init(c), PnAdpfInitResult::Unsupported);
    assert!(!s.is_usable());

    // API 36 with feat_sessions == true and feat_graphics_pipeline == false: plain only.
    let mut c = base_caps();
    c.has_feature_fn = true;
    c.feat_sessions = true;
    c.feat_graphics_pipeline = false;
    c.has_create_cfg = true;
    assert_eq!(s.init(c), PnAdpfInitResult::Ready);
    assert!(s.register_tid(100, always_alive));
    let act = s.plan_update(1000, always_alive);
    assert_eq!(act.kind, PnAdpfActionKind::CreateSession);
    assert!(!act.use_pipeline);

    // API 36 with feat_graphics_pipeline == true and max_pipeline_threads == 4.
    let mut c = base_caps();
    c.has_feature_fn = true;
    c.feat_sessions = true;
    c.feat_graphics_pipeline = true;
    c.has_create_cfg = true;
    c.max_pipeline_threads = 4;
    assert_eq!(s.init(c), PnAdpfInitResult::Ready);
    for tid in 1..=4 {
        assert!(s.register_tid(tid, always_alive));
    }
    let act = s.plan_update(1000, always_alive);
    assert_eq!(act.kind, PnAdpfActionKind::CreateSession);
    assert!(act.use_pipeline);
    // 5th thread exceeds max_pipeline_threads -> plain session.
    assert!(s.register_tid(5, always_alive));
    let act = s.plan_update(1000, always_alive);
    assert_eq!(act.kind, PnAdpfActionKind::CreateSession);
    assert!(!act.use_pipeline);
}

#[test]
fn api_33_recreate_and_leak_guard() {
    // API 33 with closeSession: recreates on 2nd thread, keeps live session if replacement fails.
    let mut s = AdpfState::new();
    let mut c = base_caps();
    c.has_threads = false;
    c.has_close = true;
    c.has_report2 = false;
    assert_eq!(s.init(c), PnAdpfInitResult::Ready);
    assert!(s.register_tid(10, always_alive));
    let act = s.plan_update(100, always_alive);
    assert_eq!(act.kind, PnAdpfActionKind::CreateSession);
    assert_eq!(act.nt, 1);
    let out = s.on_create(true, false, false, 100, always_alive);
    assert!(out.log_created);
    assert!(s.has_session());

    // Add 2nd thread -> CreateSession replacement. If it fails, keep_existing is true.
    assert!(s.register_tid(20, always_alive));
    let act = s.plan_update(200, always_alive);
    assert_eq!(act.kind, PnAdpfActionKind::CreateSession);
    assert_eq!(act.nt, 2);
    let fail = s.on_create(false, false, false, 200, always_alive);
    assert!(fail.keep_existing);
    assert!(!fail.log_red);
    assert!(s.has_session());

    // API 33 without setThreads AND without closeSession: leak guard skips recreate.
    let mut s = AdpfState::new();
    c.has_close = false;
    assert_eq!(s.init(c), PnAdpfInitResult::Ready);
    assert!(s.register_tid(10, always_alive));
    assert_eq!(s.plan_update(100, always_alive).kind, PnAdpfActionKind::CreateSession);
    let _ = s.on_create(true, false, false, 100, always_alive);
    assert!(s.register_tid(20, always_alive));
    assert_eq!(s.plan_update(200, always_alive).kind, PnAdpfActionKind::None);
}

#[test]
fn api_34_set_threads_and_pipeline_fallback() {
    let mut s = AdpfState::new();
    let mut c = base_caps();
    c.has_create_cfg = true;
    c.has_feature_fn = true;
    c.feat_sessions = true;
    c.feat_graphics_pipeline = true;
    assert_eq!(s.init(c), PnAdpfInitResult::Ready);
    assert!(s.register_tid(101, always_alive));

    let act = s.plan_update(1_000, always_alive);
    assert_eq!(act.kind, PnAdpfActionKind::CreateSession);
    assert!(act.use_pipeline);

    // Graphics-pipeline createSessionUsingConfig fails, plain create succeeds.
    let out = s.on_create(true, false, true, 1_000, always_alive);
    assert!(out.log_plain_fallback);
    assert!(out.log_created);
    assert!(!out.is_pipeline);
    assert!(!s.can_use_pipeline(1));

    // Adding a 2nd thread uses in-place SetThreads.
    assert!(s.register_tid(202, always_alive));
    let act = s.plan_update(2_000, always_alive);
    assert_eq!(act.kind, PnAdpfActionKind::SetThreads);
    assert_eq!(act.nt, 2);
    assert!(!s.on_set_threads(true, always_alive).retry_now);
    assert_eq!(s.plan_update(3_000, always_alive).kind, PnAdpfActionKind::None);
}

#[test]
fn set_threads_failure_on_pipeline_session_downgrades_without_dropping_session() {
    let mut s = AdpfState::new();
    let mut c = base_caps();
    c.has_create_cfg = true;
    c.has_feature_fn = true;
    c.feat_sessions = true;
    c.feat_graphics_pipeline = true;
    assert_eq!(s.init(c), PnAdpfInitResult::Ready);
    assert!(s.register_tid(1, always_alive));
    let _ = s.plan_update(100, always_alive);
    let _ = s.on_create(true, true, false, 100, always_alive);

    assert!(s.register_tid(2, always_alive));
    assert_eq!(s.plan_update(200, always_alive).kind, PnAdpfActionKind::SetThreads);
    let out = s.on_set_threads(false, always_alive);
    assert!(out.retry_now);
    assert!(out.keep_existing);

    // Next plan must recreate as plain session (pipeline_refused set).
    let act = s.plan_update(200, always_alive);
    assert_eq!(act.kind, PnAdpfActionKind::CreateSession);
    assert!(!act.use_pipeline);
    // Even if replacement fails, old session stays alive.
    let fail = s.on_create(false, false, false, 200, always_alive);
    assert!(fail.keep_existing);
    assert!(s.has_session());
}

#[test]
fn early_single_thread_failure_recovers_on_second_tid_or_frame_start_and_backoff_throttles_red() {
    let mut s = AdpfState::new();
    assert_eq!(s.init(base_caps()), PnAdpfInitResult::Ready);
    assert!(s.register_tid(11, always_alive));

    // Attempt 1 fails -> logs RED, immediate retry allowed when 2nd thread joins.
    assert_eq!(s.plan_update(0, always_alive).kind, PnAdpfActionKind::CreateSession);
    let o1 = s.on_create(false, false, false, 0, always_alive);
    assert!(o1.log_red);
    assert_eq!(o1.fail_count, 1);

    assert!(s.register_tid(22, always_alive));
    let act = s.plan_update(1_000, always_alive);
    assert_eq!(act.kind, PnAdpfActionKind::CreateSession);
    assert_eq!(act.nt, 2);

    // Succeeding on attempt 2 reports recovery.
    let ok = s.on_create(true, false, false, 1_000, always_alive);
    assert!(ok.log_created);
    assert_eq!(ok.recovered_after, 1);

    // Test full retry backoff and frame-start wakeup.
    let mut s = AdpfState::new();
    assert_eq!(s.init(base_caps()), PnAdpfInitResult::Ready);
    assert!(s.register_tid(11, always_alive));

    let mut now = 0u64;
    let mut reds = 0;
    for expected_fail in 1..=MAX_CREATE_RETRIES {
        let act = s.plan_update(now, always_alive);
        assert_eq!(act.kind, PnAdpfActionKind::CreateSession, "attempt {expected_fail}");
        let out = s.on_create(false, false, false, now, always_alive);
        assert_eq!(out.fail_count, expected_fail);
        if out.log_red {
            reds += 1;
        }
        if expected_fail == 1 {
            // Attempt 1 enforces a 2 s cooldown for the same single thread.
            assert_eq!(s.plan_update(now + 1_000_000_000, always_alive).kind, PnAdpfActionKind::None);
            now += 2_000_000_000;
            assert_eq!(s.plan_update(now, always_alive).kind, PnAdpfActionKind::CreateSession);
        } else if expected_fail == 2 {
            // note_frame_started clears backoff once.
            s.note_frame_started();
            now += 1_000;
        } else {
            now += 31_000_000_000;
        }
    }
    assert_eq!(reds, 2, "only attempt 1 and final latch should log RED");
    assert_eq!(s.plan_update(now + 100_000_000_000, always_alive).kind, PnAdpfActionKind::None);
}

#[test]
fn live_pipeline_session_downgrades_to_plain_when_exceeding_max_pipeline_threads() {
    let mut s = AdpfState::new();
    let mut c = base_caps();
    c.has_create_cfg = true;
    c.has_feature_fn = true;
    c.feat_sessions = true;
    c.feat_graphics_pipeline = true;
    c.max_pipeline_threads = 4;
    assert_eq!(s.init(c), PnAdpfInitResult::Ready);
    for tid in 1..=4 {
        assert!(s.register_tid(tid, always_alive));
    }
    let act = s.plan_update(100, always_alive);
    assert_eq!(act.kind, PnAdpfActionKind::CreateSession);
    assert!(act.use_pipeline);
    let _ = s.on_create(true, true, false, 100, always_alive);

    // 5th thread exceeds max_pipeline_threads -> must recreate plain session (not SetThreads).
    assert!(s.register_tid(5, always_alive));
    let act = s.plan_update(200, always_alive);
    assert_eq!(act.kind, PnAdpfActionKind::CreateSession);
    assert!(!act.use_pipeline);
    assert_eq!(act.nt, 5);
}

#[test]
fn stale_tid_pruning_and_retry_without_consuming_budget() {
    let mut s = AdpfState::new();
    assert_eq!(s.init(base_caps()), PnAdpfInitResult::Ready);
    assert!(!s.register_tid(0, always_alive));
    assert!(!s.register_tid(-5, always_alive));
    assert!(s.register_tid(10, always_alive));
    assert!(s.register_tid(10, always_alive)); // dedup
    assert_eq!(s.tids(), &[10]);
    assert!(s.register_tid(20, always_alive));

    // CreateSession fails because TID 10 just exited -> prune and retry immediately without fail_count++
    let act = s.plan_update(100, always_alive);
    assert_eq!(act.nt, 2);
    let out = s.on_create(false, false, false, 100, |t| t != 10);
    assert!(out.retry_now);
    assert_eq!(out.fail_count, 0);
    assert_eq!(s.tids(), &[20]);

    let act2 = s.plan_update(100, |t| t != 10);
    assert_eq!(act2.kind, PnAdpfActionKind::CreateSession);
    assert_eq!(act2.nt, 1);
    assert_eq!(act2.tids[0], 20);
    let ok = s.on_create(true, false, false, 100, |t| t != 10);
    assert!(ok.log_created);

    // Fill to PN_ADPF_MAX_TIDS, then evict one dead TID to make room for a new thread.
    for tid in 100..(100 + PN_ADPF_MAX_TIDS as i32 - 1) {
        assert!(s.register_tid(tid, always_alive));
    }
    assert_eq!(s.tids().len(), PN_ADPF_MAX_TIDS);
    assert!(!s.register_tid(999, always_alive)); // full, all alive
    assert!(s.register_tid(999, |t| t != 100)); // dead TID 100 evicted
    assert!(s.tids().contains(&999));
    assert!(!s.tids().contains(&100));
}

#[test]
fn period_min_tracker_requires_60_stable_frames() {
    let mut tr = PeriodMinTracker::new();
    // Single 120 Hz dip (8.33 ms) does not replace 16.67 ms.
    assert_eq!(tr.step(1.0 / 120.0, 16_666_667), 16_666_667);
    assert_eq!(tr.step(1.0 / 60.0, 16_666_667), 16_666_667);
    // 59 consecutive 120 Hz frames still do not commit.
    for _ in 0..59 {
        assert_eq!(tr.step(1.0 / 120.0, 16_666_667), 16_666_667);
    }
    // 60th commits the shorter period.
    let updated = tr.step(1.0 / 120.0, 16_666_667);
    assert!((8_300_000..=8_400_000).contains(&updated));
}

#[test]
fn decide_frame_report_selects_span_gpu_legacy_or_none() {
    // Span report with GPU time.
    let span = decide_frame_report(
        true,
        16_666_667,
        16_666_667,
        16_666_667,
        100,
        true,
        -1,
        true,
        100,
        10_000_000,
        16_666_667,
        12_000_000,
        1_000_000,
        14_000_000,
    );
    assert_eq!(span.report_kind, PnAdpfReportKind::SpanReport2);
    assert_eq!(span.span_pct, 100);

    // GPU report without span (e.g. non-ADPF transport, explicit_span == 0).
    let gpu = decide_frame_report(
        true,
        16_666_667,
        16_666_667,
        16_666_667,
        0,
        false,
        0,
        true,
        100,
        10_000_000,
        16_666_667,
        12_000_000,
        0,
        0,
    );
    assert_eq!(gpu.report_kind, PnAdpfReportKind::GpuReport2);

    // Legacy API 33/34 report with bounded CPU+GPU duration.
    let legacy = decide_frame_report(
        true,
        33_333_333,
        33_333_333,
        33_333_333,
        0,
        false,
        0,
        false,
        100,
        18_000_000,
        45_000_000,
        26_000_000,
        0,
        0,
    );
    assert_eq!(legacy.report_kind, PnAdpfReportKind::LegacyReport);
    assert_eq!(legacy.report_ns, 44_000_000);

    // Thermal critical on ADPF transport suppresses reports.
    let supp = decide_frame_report(
        true,
        16_666_667,
        16_666_667,
        16_666_667,
        0,
        true,
        -1,
        true,
        0,
        10_000_000,
        16_666_667,
        12_000_000,
        1_000_000,
        14_000_000,
    );
    assert_eq!(supp.report_kind, PnAdpfReportKind::None);
    assert!(supp.update_target);
}

#[test]
fn format_fail_ex_and_features_are_safe_and_complete() {
    let soc = CString::new("SM8750").unwrap();
    let err = CString::new("Invalid argument").unwrap();
    let tids = [111i32, 222];
    let mut buf = [0u8; 448];

    let n = unsafe {
        pn_hal_adpf_format_fail_ex(
            buf.as_mut_ptr().cast::<c_char>(),
            buf.len(),
            35,
            soc.as_ptr(),
            tids.as_ptr(),
            2,
            16_666_667,
            -1,
            22,
            22,
            err.as_ptr(),
            1,
            6,
            true,
            true,
            true,
            true,
        )
    };
    let s = unsafe { CStr::from_ptr(buf.as_ptr().cast::<c_char>()) }.to_str().unwrap();
    assert_eq!(n, s.len());
    assert!(s.contains("attempt=1/6"), "{s}");
    assert!(s.contains("pref_rate=-1"), "{s}");
    assert!(s.contains("cfg_rc=22"), "{s}");
    assert!(s.contains("soc=SM8750"), "{s}");

    let flags = [true, false, false, true, false, false];
    let mut fbuf = [0u8; 224];
    let fn_len = unsafe {
        pn_hal_adpf_format_features(
            fbuf.as_mut_ptr().cast::<c_char>(),
            fbuf.len(),
            flags.as_ptr(),
            true,
            16_666_667,
            5,
        )
    };
    let fs = unsafe { CStr::from_ptr(fbuf.as_ptr().cast::<c_char>()) }.to_str().unwrap();
    assert_eq!(fn_len, fs.len());
    assert!(fs.contains("sessions 1,power efficiency 0,surface binding 0,graphics pipeline 1"));
    assert!(fs.contains("pref_rate 16666667 ns; max_pipe_threads 5; report with GPU time yes"));
}

#[test]
fn global_adpf_ffi_round_trip() {
    let _g = GLOBAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    pn_hal_adpf_reset();
    let c = base_caps();
    assert_eq!(unsafe { pn_hal_adpf_init(&c) }, PnAdpfInitResult::Ready);
    assert!(pn_hal_adpf_is_usable());
    let tid = if cfg!(target_os = "linux") || cfg!(target_os = "android") {
        std::process::id() as i32
    } else {
        42
    };
    assert!(pn_hal_adpf_register_tid(tid));
    let act = pn_hal_adpf_plan_update(100);
    assert_eq!(act.kind, PnAdpfActionKind::CreateSession);
    let out = pn_hal_adpf_on_create(true, false, false, 100);
    assert!(out.log_created);
    assert!(pn_hal_adpf_set_target(33_333_333));
    let mut have = false;
    let mut tgt = 0i64;
    unsafe { pn_hal_adpf_status(&mut have, &mut tgt) };
    assert!(have);
    assert_eq!(tgt, 33_333_333);
    pn_hal_adpf_note_frame_started();
    pn_hal_adpf_reset();
    assert!(!pn_hal_adpf_is_usable());
    unsafe { pn_hal_adpf_status(&mut have, &mut tgt) };
    assert!(!have);
    assert_eq!(tgt, DEFAULT_ADPF_TARGET_NS);
}

#[test]
fn cores_held_escalates_effective_thermal_status_unless_ignored() {
    assert_eq!(effective_thermal_status(0, false, false, false), 0);
    assert_eq!(effective_thermal_status(0, false, true, false), 2);
    assert_eq!(effective_thermal_status(0, false, true, true), 0);
    assert_eq!(effective_thermal_status(1, false, true, false), 2);
    assert_eq!(effective_thermal_status(3, false, true, false), 3);
    assert_eq!(effective_thermal_status(0, true, true, false), 3);
    assert_eq!(effective_thermal_status(0, true, false, true), 3);

    // Feed status 0 + cores_held=true through adapt_step: must enter Warm (75% floor cap, 85% flow, 75% staging).
    let mut st = adapt_init(100);
    let adv = adapt_step(
        &mut st,
        &PnAdaptiveSample {
            temp_c_tenths: 0,
            android_thermal_status: effective_thermal_status(0, false, true, false),
            avail_ram_mb: 8000,
            total_ram_mb: 12000,
            frame_ms_tenths: 0,
            target_frame_ms_tenths: 0,
            psi_some_x100: 0,
            psi_full_x100: 0,
            major_faults_per_s: 0,
        },
    );
    assert_eq!(adv.thermal_level, PnThermalLevel::Warm);
    assert_eq!(adv.gpu_floor_cap_pct, 75);
    assert_eq!(adv.lsfg_flow_pct, 85);
    assert_eq!(adv.staging_burst_pct, 75);
}
