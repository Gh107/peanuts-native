// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The frame limit of a game that counts frames at 60, with what the launcher says of it (`DM_FPS_ELAPSED_STEP`,
//! `DM_FPS_COUNTS_FRAMES`). A process of its own: both are read once.

use rt_scheduler::frame_rate::pn_sched_rate_limit;

#[test]
fn a_rate_under_60_needs_the_clock_in_main_whatever_the_packs_profile_says() {
    // SAFETY: the only test of this process, before anything else reads the environment.
    unsafe {
        std::env::set_var("DM_FPS_ELAPSED_STEP", "1");
        std::env::set_var("DM_FPS_COUNTS_FRAMES", "1");
    }
    // the pack's profile is this app's (a frame every vsync), or an older build kit's, which has no such row
    for pack_says_one_vsync in [true, false] {
        for limit in [20, 30, 40, 45] {
            let held =
                |clocked| pn_sched_rate_limit(limit, 60, false, pack_says_one_vsync, clocked);
            assert_eq!((held(true), held(false)), (limit, 60));
        }
        for clocked in [true, false] {
            let held = |limit| pn_sched_rate_limit(limit, 60, false, pack_says_one_vsync, clocked);
            assert_eq!([held(60), held(120), held(0)], [60, 120, 0]);
        }
    }
}
