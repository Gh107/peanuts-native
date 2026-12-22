// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The adaptive controller's memory pressure from PSI and major faults, and its advice kept for the readers.

use std::sync::Mutex;

use rt_gpu_hal::{
    PN_PSI_UNKNOWN, PnAdaptiveSample, PnMemPressure, adapt_init, adapt_step, parse_majflt,
    parse_psi, pn_hal_floor_top, pn_hal_live_cache_trim, pn_hal_live_reset,
    pn_hal_live_staging_burst_pct, pn_hal_live_step, pn_hal_os_trim, pn_hal_os_trim_gen,
    pn_hal_os_trim_level, pn_hal_os_trim_take_urgent,
};

static LIVE_LOCK: Mutex<()> = Mutex::new(());

fn sample(avail: u32, total: u32, some: u32, full: u32, faults: u32) -> PnAdaptiveSample {
    PnAdaptiveSample {
        temp_c_tenths: 0,
        android_thermal_status: 0,
        avail_ram_mb: avail,
        total_ram_mb: total,
        frame_ms_tenths: 333,
        target_frame_ms_tenths: 333,
        psi_some_x100: some,
        psi_full_x100: full,
        major_faults_per_s: faults,
    }
}

#[test]
fn psi_and_major_faults_parse() {
    let t = "some avg10=12.34 avg60=3.00 avg300=1.00 total=123\nfull avg10=0.56 avg60=0.10 avg300=0.00 total=9\n";
    assert_eq!(parse_psi(t), (1234, 56));
    assert_eq!(
        parse_psi("some avg10=7.00 avg60=0 avg300=0 total=1\n"),
        (700, PN_PSI_UNKNOWN)
    );
    assert_eq!(parse_psi(""), (PN_PSI_UNKNOWN, PN_PSI_UNKNOWN));
    // field 12 counts from the pid: the name in parentheses may hold spaces and ')'
    let stat = "4242 (Render (Thread) 2) S 1 4242 4242 0 -1 4194560 81234 0 567805 0 120 30";
    assert_eq!(parse_majflt(stat), Some(567805));
    assert_eq!(parse_majflt("4242 (x) S 1"), None);
}

#[test]
fn the_kernels_pressure_enters_tight_and_critical() {
    let big = 12000;
    let plenty = 3000;
    // MemAvailable alone says Normal; PSI some 15 % enters Tight, 25 % or full 12 % Critical
    for (s, want) in [
        (sample(plenty, big, 0, 0, 0), PnMemPressure::Normal),
        (sample(plenty, big, 1500, 0, 0), PnMemPressure::Tight),
        (sample(plenty, big, 2500, 0, 0), PnMemPressure::Critical),
        (sample(plenty, big, 500, 1200, 0), PnMemPressure::Critical),
        // PSI unknown with plenty of RAM (3000 > tight_enter 960 + margin 480 = 1440): cold
        // file-backed page-ins do not trigger false pressure.
        (
            sample(plenty, big, PN_PSI_UNKNOWN, PN_PSI_UNKNOWN, 400),
            PnMemPressure::Normal,
        ),
        (
            sample(plenty, big, PN_PSI_UNKNOWN, PN_PSI_UNKNOWN, 1200),
            PnMemPressure::Normal,
        ),
        // PSI unknown with RAM in the tight hysteresis band (960 < 1400 <= 1440) or <= tight_enter.
        (
            sample(1400, big, PN_PSI_UNKNOWN, PN_PSI_UNKNOWN, 400),
            PnMemPressure::Tight,
        ),
        (
            sample(1400, big, PN_PSI_UNKNOWN, PN_PSI_UNKNOWN, 1200),
            PnMemPressure::Tight,
        ),
        (
            sample(900, big, PN_PSI_UNKNOWN, PN_PSI_UNKNOWN, 1200),
            PnMemPressure::Critical,
        ),
        // PSI known: the faults are not read
        (sample(plenty, big, 0, 0, 5000), PnMemPressure::Normal),
        // MemAvailable unknown: the stall alone
        (sample(0, 0, 2500, 0, 0), PnMemPressure::Critical),
    ] {
        let mut st = adapt_init(80);
        assert_eq!(adapt_step(&mut st, &s).mem_pressure, want, "{s:?}");
    }
}

#[test]
fn major_fault_fallback_is_gated_by_available_ram() {
    // For total_ram_mb = 7305: tight_enter = 1280, crit_enter = 800, margin = 292 (band = 1572).
    let total = 7305;
    for (s, want, want_trim) in [
        // Cold boot page-ins with plenty of free RAM stay Normal.
        (
            sample(2194, total, PN_PSI_UNKNOWN, PN_PSI_UNKNOWN, 8173),
            PnMemPressure::Normal,
            0,
        ),
        // Inside the tight hysteresis band (1280 < 1464 <= 1572): Tight (not Critical).
        (
            sample(1464, total, PN_PSI_UNKNOWN, PN_PSI_UNKNOWN, 557),
            PnMemPressure::Tight,
            1,
        ),
        (
            sample(1464, total, PN_PSI_UNKNOWN, PN_PSI_UNKNOWN, 1580),
            PnMemPressure::Tight,
            1,
        ),
        // Real low-RAM thrashing (1039 <= 1280): Critical.
        (
            sample(1039, total, PN_PSI_UNKNOWN, PN_PSI_UNKNOWN, 1580),
            PnMemPressure::Critical,
            2,
        ),
        // Unknown MemAvailable keeps the fault-rate fallback unchanged.
        (
            sample(0, total, PN_PSI_UNKNOWN, PN_PSI_UNKNOWN, 557),
            PnMemPressure::Tight,
            1,
        ),
        (
            sample(0, total, PN_PSI_UNKNOWN, PN_PSI_UNKNOWN, 1580),
            PnMemPressure::Critical,
            2,
        ),
        // Readable PSI is unchanged regardless of free RAM.
        (sample(2194, total, 1500, 0, 0), PnMemPressure::Tight, 1),
        (sample(2194, total, 2500, 0, 0), PnMemPressure::Critical, 2),
    ] {
        let mut st = adapt_init(80);
        let adv = adapt_step(&mut st, &s);
        assert_eq!(adv.mem_pressure, want, "{s:?}");
        assert_eq!(adv.cache_trim_level, want_trim, "{s:?}");
    }

    // Recovery relieves cleanly even while major faults stay high if RAM is well above the band.
    let mut st = adapt_init(80);
    let crit = sample(1039, total, PN_PSI_UNKNOWN, PN_PSI_UNKNOWN, 1580);
    let recovered = sample(2194, total, PN_PSI_UNKNOWN, PN_PSI_UNKNOWN, 8173);
    assert_eq!(
        adapt_step(&mut st, &crit).mem_pressure,
        PnMemPressure::Critical
    );
    for _ in 0..2 {
        assert_eq!(
            adapt_step(&mut st, &recovered).mem_pressure,
            PnMemPressure::Critical
        );
    }
    assert_eq!(
        adapt_step(&mut st, &recovered).mem_pressure,
        PnMemPressure::Tight
    );
    for _ in 0..2 {
        assert_eq!(
            adapt_step(&mut st, &recovered).mem_pressure,
            PnMemPressure::Tight
        );
    }
    assert_eq!(
        adapt_step(&mut st, &recovered).mem_pressure,
        PnMemPressure::Normal
    );
}

#[test]
fn phones_under_8_gb_enter_earlier_and_relief_waits_for_the_stall() {
    // Hogwarts Legacy's phone: 7,391 MB, MemAvailable 692 to 760 MB
    let mut st = adapt_init(80);
    assert_eq!(
        adapt_step(&mut st, &sample(760, 7391, 0, 0, 0)).mem_pressure,
        PnMemPressure::Critical
    );
    let mut st = adapt_init(80);
    assert_eq!(
        adapt_step(&mut st, &sample(1200, 7391, 0, 0, 0)).mem_pressure,
        PnMemPressure::Tight
    );
    // a 4 GB phone keeps the shares: 700 MB is Tight there, not Critical
    let mut st = adapt_init(80);
    assert_eq!(
        adapt_step(&mut st, &sample(700, 3800, 0, 0, 0)).mem_pressure,
        PnMemPressure::Tight
    );
    // MemTotal 8192 and over: as before
    let mut st = adapt_init(80);
    assert_eq!(
        adapt_step(&mut st, &sample(760, 8192, 0, 0, 0)).mem_pressure,
        PnMemPressure::Tight
    );
    // memory back, the stall still on: Critical stays; the stall gone too: down a level after three ticks
    let mut st = adapt_init(80);
    adapt_step(&mut st, &sample(3000, 12000, 2500, 0, 0));
    for _ in 0..5 {
        assert_eq!(
            adapt_step(&mut st, &sample(3000, 12000, 2500, 0, 0)).mem_pressure,
            PnMemPressure::Critical
        );
    }
    for _ in 0..2 {
        assert_eq!(
            adapt_step(&mut st, &sample(3000, 12000, 0, 0, 0)).mem_pressure,
            PnMemPressure::Critical
        );
    }
    assert_eq!(
        adapt_step(&mut st, &sample(3000, 12000, 0, 0, 0)).mem_pressure,
        PnMemPressure::Tight
    );
}

#[test]
fn a_tick_keeps_the_advice_for_its_readers() {
    let _g = LIVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    pn_hal_os_trim(0);
    pn_hal_live_reset();
    assert_eq!(
        (pn_hal_live_cache_trim(), pn_hal_live_staging_burst_pct()),
        (0, 100),
        "before the first tick"
    );
    assert_eq!(
        (
            pn_hal_floor_top(120),
            pn_hal_floor_top(-5),
            pn_hal_floor_top(70)
        ),
        (100, 0, 70)
    );
    // Android's thermal status 3 (severe): Hot. The thermal advice does not depend on the host's memory pressure
    let mut adv = std::mem::MaybeUninit::uninit();
    // SAFETY: `adv` is writable.
    assert!(unsafe { pn_hal_live_step(3, 6000, 12000, 333, 333, 80, adv.as_mut_ptr()) });
    // SAFETY: written above.
    let adv = unsafe { adv.assume_init() };
    assert_eq!(adv.gpu_floor_cap_pct, 40);
    if adv.mem_pressure != PnMemPressure::Critical {
        // (a host under heavy memory pressure pauses everything: 25)
        assert_eq!(adv.staging_burst_pct, 50);
    }
    assert_eq!(pn_hal_live_staging_burst_pct(), adv.staging_burst_pct);
    assert_eq!(pn_hal_live_cache_trim(), adv.cache_trim_level);
    assert_eq!(
        (pn_hal_floor_top(100), pn_hal_floor_top(30)),
        (40, 30),
        "the floor capped at 40 %"
    );
    // emergency: Critical, no floor, frame generation paused
    // SAFETY: a null `out` is allowed.
    assert!(unsafe { pn_hal_live_step(5, 6000, 12000, 333, 333, 80, std::ptr::null_mut()) });
    assert_eq!(
        (pn_hal_floor_top(100), pn_hal_live_staging_burst_pct()),
        (0, 25)
    );
    pn_hal_live_reset();
    assert_eq!(pn_hal_floor_top(100), 100, "a new start: no cap");
}

#[test]
fn without_memavailable_the_stall_alone_raises_and_lowers_the_level() {
    let mut st = adapt_init(80);
    assert_eq!(
        adapt_step(&mut st, &sample(0, 0, 2500, 0, 0)).mem_pressure,
        PnMemPressure::Critical
    );
    for _ in 0..2 {
        assert_eq!(
            adapt_step(&mut st, &sample(0, 0, 0, 0, 0)).mem_pressure,
            PnMemPressure::Critical
        );
    }
    assert_eq!(
        adapt_step(&mut st, &sample(0, 0, 0, 0, 0)).mem_pressure,
        PnMemPressure::Tight
    );
    for _ in 0..3 {
        adapt_step(&mut st, &sample(0, 0, 0, 0, 0));
    }
    assert_eq!(
        adapt_step(&mut st, &sample(0, 0, 0, 0, 0)).mem_pressure,
        PnMemPressure::Normal
    );
}

#[test]
fn the_controller_ticks_on_its_own_clock() {
    use rt_gpu_hal::due_at;
    use std::time::{Duration, Instant};
    let t0 = Instant::now();
    let mut last = None;
    assert!(!due_at(&mut last, t0), "the first frame starts the clock");
    assert!(!due_at(&mut last, t0 + Duration::from_millis(4999)));
    assert!(due_at(&mut last, t0 + Duration::from_secs(5)));
    assert!(
        !due_at(&mut last, t0 + Duration::from_secs(6)),
        "once per 5 s"
    );
    assert!(due_at(&mut last, t0 + Duration::from_secs(11)));
    // a long pause (a menu, the app in the background): one tick, not one per missed 5 s
    assert!(due_at(&mut last, t0 + Duration::from_secs(300)));
    assert!(!due_at(&mut last, t0 + Duration::from_secs(301)));
}

#[test]
fn os_trim_updates_lock_free_atomics_and_combines_with_live_advice() {
    let _g = LIVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    pn_hal_live_reset();
    pn_hal_os_trim(0);
    let g0 = pn_hal_os_trim_gen();
    assert_eq!(pn_hal_os_trim_level(), 0);
    assert!(!pn_hal_os_trim_take_urgent());
    assert_eq!(pn_hal_live_cache_trim(), 0);
    assert_eq!(pn_hal_live_staging_burst_pct(), 100);

    // Negative clears without bumping generation.
    pn_hal_os_trim(-5);
    assert_eq!(pn_hal_os_trim_level(), 0);
    assert_eq!(pn_hal_os_trim_gen(), g0);

    // RUNNING_MODERATE (5): advice 1, not urgent, clamps burst <= 75, bumps gen.
    pn_hal_os_trim(5);
    assert_eq!(pn_hal_os_trim_level(), 5);
    assert_eq!(pn_hal_os_trim_gen(), g0.wrapping_add(1));
    assert!(!pn_hal_os_trim_take_urgent());
    assert_eq!(pn_hal_live_cache_trim(), 1);
    assert_eq!(pn_hal_live_staging_burst_pct(), 75);

    // RUNNING_LOW (10): advice 1, urgent consumed once.
    pn_hal_os_trim(10);
    assert_eq!(pn_hal_os_trim_level(), 10);
    assert_eq!(pn_hal_os_trim_gen(), g0.wrapping_add(2));
    assert!(pn_hal_os_trim_take_urgent());
    assert!(!pn_hal_os_trim_take_urgent());
    assert_eq!(pn_hal_live_cache_trim(), 1);
    assert_eq!(pn_hal_live_staging_burst_pct(), 75);

    // RUNNING_CRITICAL (15): advice 2, urgent, clamps burst <= 25.
    pn_hal_os_trim(15);
    assert_eq!(pn_hal_os_trim_level(), 15);
    assert_eq!(pn_hal_os_trim_gen(), g0.wrapping_add(3));
    assert!(pn_hal_os_trim_take_urgent());
    assert_eq!(pn_hal_live_cache_trim(), 2);
    assert_eq!(pn_hal_live_staging_burst_pct(), 25);

    // UI_HIDDEN (20): advice 1, urgent.
    pn_hal_os_trim(20);
    assert_eq!(pn_hal_os_trim_level(), 20);
    assert_eq!(pn_hal_os_trim_gen(), g0.wrapping_add(4));
    assert!(pn_hal_os_trim_take_urgent());
    assert_eq!(pn_hal_live_cache_trim(), 1);
    assert_eq!(pn_hal_live_staging_burst_pct(), 75);

    // BACKGROUND (40) and higher levels (60): advice 2, urgent, clamps burst <= 25.
    for bg in [40, 60] {
        let prev_gen = pn_hal_os_trim_gen();
        pn_hal_os_trim(bg);
        assert_eq!(pn_hal_os_trim_level(), bg);
        assert_eq!(pn_hal_os_trim_gen(), prev_gen.wrapping_add(1));
        assert!(pn_hal_os_trim_take_urgent());
        assert_eq!(pn_hal_live_cache_trim(), 2);
        assert_eq!(pn_hal_live_staging_burst_pct(), 25);
    }

    // Intermediate positive levels map conservatively to advice 1 (urgent if >= 10).
    let g_mid = pn_hal_os_trim_gen();
    pn_hal_os_trim(3);
    assert_eq!(pn_hal_os_trim_gen(), g_mid);
    assert!(!pn_hal_os_trim_take_urgent());
    assert_eq!(pn_hal_live_cache_trim(), 1);
    pn_hal_os_trim(12);
    assert_eq!(pn_hal_os_trim_gen(), g_mid.wrapping_add(1));
    assert!(pn_hal_os_trim_take_urgent());
    assert_eq!(pn_hal_live_cache_trim(), 1);

    // Combine with non-zero live TRIM/STAGING advice from pn_hal_live_step.
    let mut adv = std::mem::MaybeUninit::uninit();
    // SAFETY: `adv` is writable.
    assert!(unsafe { pn_hal_live_step(3, 6000, 12000, 333, 333, 80, adv.as_mut_ptr()) });
    // SAFETY: initialized by the call above.
    let adv = unsafe { adv.assume_init() };
    pn_hal_os_trim(5);
    assert_eq!(pn_hal_live_cache_trim(), adv.cache_trim_level.max(1));
    assert_eq!(pn_hal_live_staging_burst_pct(), adv.staging_burst_pct.min(75));
    pn_hal_os_trim(15);
    assert_eq!(pn_hal_live_cache_trim(), adv.cache_trim_level.max(2));
    assert_eq!(pn_hal_live_staging_burst_pct(), adv.staging_burst_pct.min(25));

    // Concurrent writers (15 vs 0) never produce a torn (level, advice, urgent) tuple.
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done_w1 = std::sync::Arc::clone(&done);
    let done_w2 = std::sync::Arc::clone(&done);
    let w1 = std::thread::spawn(move || {
        while !done_w1.load(std::sync::atomic::Ordering::Relaxed) {
            pn_hal_os_trim(15);
        }
    });
    let w2 = std::thread::spawn(move || {
        while !done_w2.load(std::sync::atomic::Ordering::Relaxed) {
            pn_hal_os_trim(0);
        }
    });
    for _ in 0..20_000 {
        let (level, advice, urgent, _) = rt_gpu_hal::os_trim_snapshot();
        match level {
            0 => assert_eq!((advice, urgent), (0, false)),
            15 => assert_eq!((advice, urgent), (2, true)),
            other => panic!("unexpected torn OS trim level: {other}"),
        }
    }
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    w1.join().unwrap();
    w2.join().unwrap();

    pn_hal_live_reset();
    pn_hal_os_trim(0);
    assert_eq!(pn_hal_os_trim_level(), 0);
    assert!(!pn_hal_os_trim_take_urgent());
    assert_eq!(pn_hal_live_cache_trim(), 0);
    assert_eq!(pn_hal_live_staging_burst_pct(), 100);
}

#[test]
fn adpf_plan_scales_mali_inversely_and_keeps_adreno_unchanged() {
    use rt_gpu_hal::adaptive::{PnAdpfPlan, adpf_plan};
    use rt_gpu_hal::live::pn_hal_adpf_plan;

    let p60 = 16_666_667i64;
    let p30 = 33_333_333i64;

    // Mali (adpf_transport = true), API 35+ (has_gpu_report = true), unset span (-1):
    // Android ADPF boosts when actual > target, so thermal relief MUST stretch target_ns.
    for (cap, want_span, want_target, want_suppress) in [
        (100, 100, 16_666_667, false),
        (75, 100, 22_222_222, false),
        (40, 100, 41_666_667, false),
        (0, 0, 50_000_001, true),
    ] {
        assert_eq!(
            adpf_plan(p60, p60, cap, true, -1, true, cap),
            PnAdpfPlan {
                span_pct: want_span,
                target_ns: want_target,
                suppress_report: want_suppress,
            },
            "mali gpu_report cap={cap}"
        );
    }

    // Mali, Android 13-14 (has_gpu_report = false): span stays 0, target still stretches.
    for (cap, want_target, want_suppress) in [
        (100, 16_666_667, false),
        (75, 22_222_222, false),
        (40, 41_666_667, false),
        (0, 50_000_001, true),
    ] {
        assert_eq!(
            adpf_plan(p60, p60, cap, true, -1, false, cap),
            PnAdpfPlan {
                span_pct: 0,
                target_ns: want_target,
                suppress_report: want_suppress,
            },
            "mali no_gpu_report cap={cap}"
        );
    }

    // Mali, Android 13-14 with present_period = 33.33 ms while shortest = 16.67 ms.
    assert_eq!(
        adpf_plan(p60, p30, 75, true, -1, false, 75),
        PnAdpfPlan {
            span_pct: 0,
            target_ns: 44_444_444,
            suppress_report: false,
        }
    );

    // 30 fps cap (33.33 ms) at Hot (40%): 83.33 ms <= 100 ms; Critical stays <= 100 ms.
    let hot30 = adpf_plan(p30, p30, 40, true, -1, true, 40);
    assert_eq!(hot30.span_pct, 100);
    assert_eq!(hot30.target_ns, 83_333_332);
    assert!(hot30.target_ns <= 100_000_000);
    assert!(!hot30.suppress_report);

    let crit30 = adpf_plan(p30, p30, 0, true, -1, true, 0);
    assert_eq!(crit30.span_pct, 0);
    assert_eq!(crit30.target_ns, 99_999_999);
    assert!(crit30.suppress_report);

    // 20 fps (50 ms) at Hot (40%) clamps at 100 ms.
    assert_eq!(
        adpf_plan(50_000_000, 50_000_000, 40, true, -1, true, 40).target_ns,
        100_000_000
    );

    // Explicit DM_VK_ADPF_SPAN on Mali:
    assert_eq!(
        adpf_plan(p60, p60, 75, true, 50, true, 75),
        PnAdpfPlan {
            span_pct: 50,
            target_ns: 11_111_110,
            suppress_report: false,
        }
    );
    assert_eq!(
        adpf_plan(p60, p60, 75, true, 0, true, 75),
        PnAdpfPlan {
            span_pct: 0,
            target_ns: 22_222_222,
            suppress_report: false,
        }
    );

    // Explicit user floor 50% (cool and warm both yield 50% -> 33.33 ms):
    assert_eq!(
        adpf_plan(p60, p60, 50, true, -1, true, 100),
        PnAdpfPlan {
            span_pct: 100,
            target_ns: 33_333_334,
            suppress_report: false,
        }
    );
    assert_eq!(
        adpf_plan(p60, p60, 50, true, -1, true, 75),
        PnAdpfPlan {
            span_pct: 100,
            target_ns: 33_333_334,
            suppress_report: false,
        }
    );

    // User disabled floor (adpf_floor_pct = 0) while not Critical: passthrough, no suppress.
    assert_eq!(
        adpf_plan(p60, p30, 0, true, -1, true, 100),
        PnAdpfPlan {
            span_pct: 0,
            target_ns: p30,
            suppress_report: false,
        }
    );
    assert_eq!(
        adpf_plan(p60, p30, 0, true, 80, true, 75),
        PnAdpfPlan {
            span_pct: 80,
            target_ns: p60 * 80 / 100,
            suppress_report: false,
        }
    );

    // Adreno (adpf_transport = false): unchanged across all thermal levels.
    for cap in [100, 75, 40, 0] {
        assert_eq!(
            adpf_plan(p60, p30, cap, false, -1, true, cap),
            PnAdpfPlan {
                span_pct: 0,
                target_ns: p30,
                suppress_report: false,
            }
        );
        assert_eq!(
            adpf_plan(p60, p30, cap, false, 80, true, cap),
            PnAdpfPlan {
                span_pct: 80,
                target_ns: p60 * 80 / 100,
                suppress_report: false,
            }
        );
        assert_eq!(
            adpf_plan(p60, p30, cap, false, 80, false, cap),
            PnAdpfPlan {
                span_pct: 0,
                target_ns: p30,
                suppress_report: false,
            }
        );
    }

    // Zero/negative period guards never panic or divide by zero.
    for (s, p) in [(0, 0), (-1, -5)] {
        let out = adpf_plan(s, p, 40, true, -1, true, 40);
        assert_eq!(out.target_ns, 41_666_667);
        assert!(!out.suppress_report);
    }

    // Live FFI wrapper reads FLOOR_CAP set by pn_hal_live_step.
    let _g = LIVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    pn_hal_os_trim(0);
    pn_hal_live_reset();
    assert_eq!(
        pn_hal_adpf_plan(p60, p60, pn_hal_floor_top(100), true, -1, true),
        PnAdpfPlan {
            span_pct: 100,
            target_ns: 16_666_667,
            suppress_report: false,
        }
    );
    // Warm (status 1 -> cap 75%)
    assert!(unsafe { pn_hal_live_step(1, 6000, 12000, 333, 333, 80, std::ptr::null_mut()) });
    assert_eq!(
        pn_hal_adpf_plan(p60, p60, pn_hal_floor_top(100), true, -1, true),
        PnAdpfPlan {
            span_pct: 100,
            target_ns: 22_222_222,
            suppress_report: false,
        }
    );
    // Hot (status 3 -> cap 40%)
    assert!(unsafe { pn_hal_live_step(3, 6000, 12000, 333, 333, 80, std::ptr::null_mut()) });
    assert_eq!(
        pn_hal_adpf_plan(p60, p60, pn_hal_floor_top(100), true, -1, true),
        PnAdpfPlan {
            span_pct: 100,
            target_ns: 41_666_667,
            suppress_report: false,
        }
    );
    // Critical (status 5 -> cap 0%)
    assert!(unsafe { pn_hal_live_step(5, 6000, 12000, 333, 333, 80, std::ptr::null_mut()) });
    assert_eq!(
        pn_hal_adpf_plan(p60, p60, pn_hal_floor_top(100), true, -1, true),
        PnAdpfPlan {
            span_pct: 0,
            target_ns: 50_000_001,
            suppress_report: true,
        }
    );
    // Adreno unaffected even during Critical.
    assert_eq!(
        pn_hal_adpf_plan(p60, p30, pn_hal_floor_top(100), false, -1, true),
        PnAdpfPlan {
            span_pct: 0,
            target_ns: p30,
            suppress_report: false,
        }
    );
    pn_hal_live_reset();
}

#[test]
fn os_trim_decays_after_three_normal_ticks_and_respects_gen_and_pressure() {
    let _g = LIVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    pn_hal_live_reset();
    pn_hal_os_trim(0);

    let step = |avail_mb: u32, total_mb: u32| {
        let mut adv = std::mem::MaybeUninit::uninit();
        // SAFETY: `adv` is writable.
        assert!(unsafe { pn_hal_live_step(0, avail_mb, total_mb, 333, 333, 80, adv.as_mut_ptr()) });
        // SAFETY: initialized by the call above.
        unsafe { adv.assume_init() }
    };

    // Latch onTrimMemory(15); first tick sees the new generation and arms the decay counter.
    pn_hal_os_trim(15);
    let g1 = pn_hal_os_trim_gen();
    assert_eq!(step(8000, 12000).mem_pressure, PnMemPressure::Normal);
    assert_eq!(pn_hal_os_trim_level(), 15);
    assert_eq!(pn_hal_live_cache_trim(), 2);

    // Two normal ticks stay latched.
    assert_eq!(step(8000, 12000).mem_pressure, PnMemPressure::Normal);
    assert_eq!(pn_hal_os_trim_level(), 15);
    assert_eq!(step(8000, 12000).mem_pressure, PnMemPressure::Normal);
    assert_eq!(pn_hal_os_trim_level(), 15);

    // A new onTrimMemory resets the decay count (generation changes).
    pn_hal_os_trim(15);
    let g2 = pn_hal_os_trim_gen();
    assert_eq!(g2, g1.wrapping_add(1));
    assert_eq!(step(8000, 12000).mem_pressure, PnMemPressure::Normal);
    assert_eq!(pn_hal_os_trim_level(), 15);

    // Two normal ticks stay latched, third clears level and urgent bit while keeping gen.
    for _ in 0..2 {
        assert_eq!(step(8000, 12000).mem_pressure, PnMemPressure::Normal);
        assert_eq!(pn_hal_os_trim_level(), 15);
    }
    assert_eq!(step(8000, 12000).mem_pressure, PnMemPressure::Normal);
    assert_eq!(pn_hal_os_trim_level(), 0);
    assert_eq!(pn_hal_os_trim_gen(), g2);
    assert!(!pn_hal_os_trim_take_urgent());
    assert_eq!(pn_hal_live_cache_trim(), 0);
    assert_eq!(pn_hal_live_staging_burst_pct(), 100);

    // Low available RAM keeps onTrimMemory latched even if it does not enter Critical.
    pn_hal_live_reset();
    pn_hal_os_trim(15);
    let g_low = pn_hal_os_trim_gen();
    for _ in 0..5 {
        // 900 MiB on 12000 MiB is below tight_enter (960 MiB).
        let _ = step(900, 12000);
        assert_eq!(pn_hal_os_trim_level(), 15);
        assert_eq!(pn_hal_os_trim_gen(), g_low);
    }

    pn_hal_os_trim(0);
    pn_hal_live_reset();
}

#[test]
fn soc_thermal_zone_filter_and_temp_parsing() {
    use rt_gpu_hal::live::{is_soc_thermal_zone_type, parse_thermal_temp_tenths};

    for ok in [
        "cpu-0-0",
        "CPU0-thermal",
        "soc-therm",
        "tsens_tz_sensor0",
        "mtktscpu",
        "gpuss-0-usr",
        "apss-0",
        "big-core-0",
        "little-0",
        "prime-usr",
    ] {
        assert!(is_soc_thermal_zone_type(ok), "expected SoC zone: {ok}");
    }
    for skip in [
        "battery",
        "bms",
        "cpu-chg-therm",
        "skin-therm",
        "pmic-die",
        "xo-therm",
        "wifi-temp",
        "modem-pa",
        "ddr-therm",
        "ap_ntc",
        "ap_cam",
        "ap_usb",
        "ap_therm",
        "camera-0",
        "",
    ] {
        assert!(!is_soc_thermal_zone_type(skip), "expected non-SoC zone: {skip}");
    }

    assert_eq!(parse_thermal_temp_tenths("45000\n"), Some(450));
    assert_eq!(parse_thermal_temp_tenths("85500"), Some(855));
    assert_eq!(parse_thermal_temp_tenths("10000"), Some(100));
    assert_eq!(parse_thermal_temp_tenths("125000"), Some(1250));
    assert_eq!(parse_thermal_temp_tenths("9999"), None);
    assert_eq!(parse_thermal_temp_tenths("125100"), None);
    assert_eq!(parse_thermal_temp_tenths("45"), Some(450));
    assert_eq!(parse_thermal_temp_tenths("10"), Some(100));
    assert_eq!(parse_thermal_temp_tenths("125"), Some(1250));
    assert_eq!(parse_thermal_temp_tenths("9"), None);
    assert_eq!(parse_thermal_temp_tenths("126"), None);
    assert_eq!(parse_thermal_temp_tenths("0"), None);
    assert_eq!(parse_thermal_temp_tenths("-20000"), None);
    assert_eq!(parse_thermal_temp_tenths("invalid"), None);
}
