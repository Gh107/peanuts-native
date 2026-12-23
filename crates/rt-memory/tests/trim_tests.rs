// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The HAL's memory advice applied to the work around the frame (trim.rs). The ABI test is the only one in this binary that
// touches the global state.

use rt_memory::trim::PN_MEM_TRIM_CRITICAL;
use rt_memory::{pn_mem_bg_hold, pn_mem_bg_pause};

#[test]
fn only_the_work_done_ahead_waits_for_a_critical_trim() {
    use rt_memory::trim::bg_hold;
    assert!(!bg_hold(false, true, 1));
    assert!(bg_hold(false, true, PN_MEM_TRIM_CRITICAL));
    assert!(
        !bg_hold(false, false, PN_MEM_TRIM_CRITICAL),
        "the frame's own pipeline work goes on"
    );
    assert!(bg_hold(true, false, 0), "in the background all of it waits");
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
fn the_background_through_the_abi() {
    assert!(!pn_mem_bg_hold(true, 1));
    assert!(
        pn_mem_bg_hold(true, PN_MEM_TRIM_CRITICAL),
        "critical holds the work done ahead"
    );
    assert!(!pn_mem_bg_hold(false, PN_MEM_TRIM_CRITICAL));
    pn_mem_bg_pause(true);
    assert!(
        pn_mem_bg_hold(false, 0),
        "the app in the background holds all of it"
    );
    pn_mem_bg_pause(false);
    assert!(!pn_mem_bg_hold(true, 0));
}
