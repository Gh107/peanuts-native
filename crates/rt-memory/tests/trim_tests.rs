// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The HAL's memory advice applied (trim.rs): the image cache's cap from the most images since the
// step out of normal memory, what the prune keeps, and the background pipeline work held. The ABI test is
// the only one in this binary that touches the global trim state.

use rt_memory::texlimit::{FLOOR, MIB, PnTexLimitCfg, PnTexLimitIn};
use rt_memory::trim::{
    PN_MEM_TRIM_CRITICAL, PN_MEM_TRIM_FLOOR_CRIT, PN_MEM_TRIM_FLOOR_TIGHT, PN_MEM_TRIM_NONE,
    PN_MEM_TRIM_TIGHT, Trim,
};
use rt_memory::{
    pn_mem_bg_hold, pn_mem_bg_pause, pn_mem_tl_guard_ws, pn_mem_tl_limit, pn_mem_tl_log_due,
};

#[test]
fn a_trim_shrinks_from_the_most_images_since_the_step_out_of_normal() {
    let mut t = Trim::default();
    let ws = 50 * MIB;
    assert_eq!(
        t.update(PN_MEM_TRIM_NONE, 900 * MIB, ws),
        None,
        "normal: no cap"
    );
    assert_eq!(
        t.update(PN_MEM_TRIM_TIGHT, 480 * MIB, ws),
        Some(240 * MIB),
        "half"
    );
    assert_eq!(
        t.update(PN_MEM_TRIM_TIGHT, 250 * MIB, ws),
        Some(240 * MIB),
        "the same base at the next update, not half of what is left"
    );
    assert_eq!(
        t.update(PN_MEM_TRIM_CRITICAL, 250 * MIB, ws),
        Some(PN_MEM_TRIM_FLOOR_CRIT),
        "a quarter of the same base (120 MiB) is clamped to the critical floor"
    );
    assert_eq!(t.update(PN_MEM_TRIM_TIGHT, 130 * MIB, ws), Some(240 * MIB));
    assert_eq!(t.update(PN_MEM_TRIM_NONE, 130 * MIB, ws), None);
    assert_eq!(t, Trim::default(), "gone at normal");
    assert_eq!(
        t.update(7, 800 * MIB, ws),
        Some(200 * MIB),
        "a level above 2 is critical"
    );
}

#[test]
fn a_trim_waits_for_images_and_never_cuts_the_working_set() {
    let mut t = Trim::default();
    assert_eq!(
        t.update(PN_MEM_TRIM_TIGHT, 0, 0),
        None,
        "no images yet: no cap (0 would read as no limit)"
    );
    assert_eq!(
        t.update(PN_MEM_TRIM_TIGHT, 20 * MIB, 20 * MIB),
        Some(PN_MEM_TRIM_FLOOR_TIGHT),
        "a loading screen's few images are kept at the tight floor"
    );
    assert_eq!(
        t.update(PN_MEM_TRIM_TIGHT, 400 * MIB, 100 * MIB),
        Some(200 * MIB),
        "the base grows to the most images, not the loading screen's"
    );
    assert_eq!(
        t.update(PN_MEM_TRIM_CRITICAL, 300 * MIB, 150 * MIB),
        Some(150 * MIB),
        "a quarter would cut the working set: the working set"
    );
    assert_eq!(
        t.update(PN_MEM_TRIM_CRITICAL, 1, 0),
        Some(PN_MEM_TRIM_FLOOR_CRIT)
    );
    let mut tiny = Trim::default();
    assert_eq!(
        tiny.update(PN_MEM_TRIM_CRITICAL, 3, 0),
        Some(PN_MEM_TRIM_FLOOR_CRIT),
        "never below the critical floor"
    );
}

#[test]
fn trim_floors_stop_boot_collapse_while_shrinking_large_caches() {
    let mut small = Trim::default();
    assert_eq!(small.update(PN_MEM_TRIM_TIGHT, 0, 0), None);
    assert_eq!(
        small.update(PN_MEM_TRIM_TIGHT, 33 * MIB, 0),
        Some(PN_MEM_TRIM_FLOOR_TIGHT)
    );
    assert_eq!(
        small.update(PN_MEM_TRIM_CRITICAL, 33 * MIB, 0),
        Some(PN_MEM_TRIM_FLOOR_CRIT)
    );

    let mut large = Trim::default();
    assert_eq!(
        large.update(PN_MEM_TRIM_TIGHT, 480 * MIB, 0),
        Some(240 * MIB)
    );
    assert_eq!(
        large.update(PN_MEM_TRIM_CRITICAL, 480 * MIB, 0),
        Some(PN_MEM_TRIM_FLOOR_CRIT)
    );

    let mut ws_wins = Trim::default();
    assert_eq!(
        ws_wins.update(PN_MEM_TRIM_TIGHT, 33 * MIB, 220 * MIB),
        Some(220 * MIB)
    );
    assert_eq!(
        ws_wins.update(PN_MEM_TRIM_CRITICAL, 33 * MIB, 160 * MIB),
        Some(160 * MIB)
    );
}

#[test]
fn only_the_work_done_ahead_waits_for_a_critical_trim() {
    use rt_memory::trim::bg_hold;
    assert!(!bg_hold(false, true, PN_MEM_TRIM_TIGHT));
    assert!(bg_hold(false, true, PN_MEM_TRIM_CRITICAL));
    assert!(
        !bg_hold(false, false, PN_MEM_TRIM_CRITICAL),
        "the frame's own pipeline work goes on"
    );
    assert!(
        bg_hold(true, false, PN_MEM_TRIM_NONE),
        "in the background all of it waits"
    );
}

#[test]
fn the_staging_advice_scales_what_uploads_hold_in_flight() {
    use rt_memory::trim::inflight_cap;
    let mib = 1048576.0;
    assert_eq!(inflight_cap(256.0, 100), 256.0 * mib);
    assert_eq!(inflight_cap(256.0, 25), 64.0 * mib, "critical: a quarter");
    assert_eq!(
        inflight_cap(256.0, 0),
        256.0 * mib,
        "not known: the whole cap"
    );
    assert_eq!(inflight_cap(256.0, 300), 256.0 * mib);
    assert_eq!(inflight_cap(32.0, 25), 16.0 * mib, "never under 16 MiB");
    assert_eq!(
        inflight_cap(8.0, 25),
        8.0 * mib,
        "nor over a cap set below that"
    );
    assert_eq!(rt_memory::pn_mem_up_cap(256.0, 75), 192.0 * mib);
}

#[test]
fn under_a_trim_the_prune_keeps_the_working_set_not_the_floor() {
    let mut t = Trim::default();
    assert_eq!(t.keep(100 * MIB, FLOOR), FLOOR);
    t.update(PN_MEM_TRIM_TIGHT, 480 * MIB, 100 * MIB);
    assert_eq!(t.keep(100 * MIB, FLOOR), 100 * MIB);
}

#[test]
fn the_trim_through_the_abi() {
    let cfg = PnTexLimitCfg::default();
    let mut i = PnTexLimitIn {
        mem_total: 7391 * MIB,
        mem_avail: 2049 * MIB,
        img_bytes: 480 * MIB,
        ws_bytes: 100 * MIB,
        psi_some10: -1.0,
        hal_cap_bytes: 768 * MIB,
        ..Default::default()
    };
    unsafe {
        assert_eq!(
            pn_mem_tl_limit(&i, &cfg, false),
            768 * MIB,
            "the HAL's cap, as on that phone"
        );
        assert!(pn_mem_tl_log_due(0, 768 * MIB), "the first update logs");
        assert!(!pn_mem_tl_log_due(768 * MIB, 700 * MIB));
        assert!(
            pn_mem_tl_guard_ws(&cfg, false, 480 * MIB, 64 * MIB, 100 * MIB),
            "normal: the prune keeps the floor"
        );
        i.trim_level = PN_MEM_TRIM_TIGHT;
        assert_eq!(
            pn_mem_tl_limit(&i, &cfg, false),
            240 * MIB,
            "half the images"
        );
        assert!(
            pn_mem_tl_log_due(768 * MIB, 240 * MIB),
            "a new trim level logs"
        );
        assert!(!pn_mem_tl_log_due(240 * MIB, 240 * MIB));
        assert!(
            !pn_mem_tl_guard_ws(&cfg, false, 480 * MIB, 64 * MIB, 100 * MIB),
            "tight: below the floor, down to the working set"
        );
        assert!(pn_mem_tl_guard_ws(
            &cfg,
            false,
            150 * MIB,
            64 * MIB,
            100 * MIB
        ));
        assert!(!pn_mem_bg_hold(true, PN_MEM_TRIM_TIGHT));
        i.trim_level = PN_MEM_TRIM_CRITICAL;
        i.img_bytes = 250 * MIB;
        assert_eq!(
            pn_mem_tl_limit(&i, &cfg, false),
            PN_MEM_TRIM_FLOOR_CRIT,
            "a quarter of the base (120 MiB) is clamped to the critical floor"
        );
        assert!(
            pn_mem_bg_hold(true, PN_MEM_TRIM_CRITICAL),
            "critical holds the work done ahead"
        );
        assert!(!pn_mem_bg_hold(false, PN_MEM_TRIM_CRITICAL));
        i.trim_level = PN_MEM_TRIM_NONE;
        assert_eq!(pn_mem_tl_limit(&i, &cfg, false), 768 * MIB);
        assert!(
            pn_mem_tl_guard_ws(&cfg, false, 480 * MIB, 64 * MIB, 100 * MIB),
            "normal again: the floor is kept again"
        );
        pn_mem_bg_pause(true);
        assert!(
            pn_mem_bg_hold(false, PN_MEM_TRIM_NONE),
            "the app in the background holds all of it"
        );
        pn_mem_bg_pause(false);
        assert!(!pn_mem_bg_hold(true, PN_MEM_TRIM_NONE));
    }
}
