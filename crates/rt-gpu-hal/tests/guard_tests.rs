// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The guard: a death inside a phase takes it one step down, clean runs take it back up, two deaths on a step keep it down.

use rt_gpu_hal::guard::{
    GuardState, PN_GUARD_CLEAN_TO_RISE, PN_GUARD_PREWARM as PW, file_name, prewarm_pick,
    prewarm_threads,
};

fn died(s: &mut GuardState) -> String {
    s.enter(PW);
    let mut next = GuardState::parse(&s.render());
    let line = next.after_start().expect("a death is reported");
    *s = next;
    line
}

fn clean_runs(s: &mut GuardState, n: u8) -> Option<String> {
    let mut last = None;
    for _ in 0..n {
        s.enter(PW);
        last = s.leave(PW).or(last);
    }
    last
}

#[test]
fn a_death_in_prewarm_steps_down_and_clean_runs_step_back_up() {
    let mut s = GuardState::default();
    assert_eq!(s.after_start(), None, "nothing left open: no step");
    assert_eq!(
        clean_runs(&mut s, 5),
        None,
        "clean runs on step 0 change nothing"
    );
    let line = died(&mut s);
    assert!(
        line.contains("ended inside the prewarm") && line.contains("with one thread"),
        "{line}"
    );
    assert_eq!(s.phases[0].step, 1);
    assert_eq!(prewarm_threads(1, 4), 1);
    assert_eq!(clean_runs(&mut s, PN_GUARD_CLEAN_TO_RISE - 1), None);
    let up = clean_runs(&mut s, 1).expect("rises after enough clean runs");
    assert!(up.contains("tries it with as many threads"), "{up}");
    assert_eq!(s.phases[0].step, 0);
}

#[test]
fn two_deaths_on_a_step_keep_the_phase_below_it() {
    let mut s = GuardState::default();
    died(&mut s);
    clean_runs(&mut s, PN_GUARD_CLEAN_TO_RISE);
    assert_eq!(s.phases[0].step, 0);
    died(&mut s);
    assert_eq!(s.phases[0].deaths[0], 2);
    assert_eq!(
        clean_runs(&mut s, 10),
        None,
        "step 0 failed twice on this build: no rise"
    );
    assert_eq!(s.phases[0].step, 1);
    died(&mut s);
    assert_eq!(s.phases[0].step, 2);
    assert_eq!(prewarm_threads(2, 4), 0, "off");
    assert_eq!(s.phases[0].deaths[1], 1);
    for _ in 1..PN_GUARD_CLEAN_TO_RISE {
        assert_eq!(s.after_start(), None, "off: starts count as clean runs");
    }
    let up = s.after_start().expect("off rises after enough starts");
    assert!(up.contains("this start tries it with one thread"), "{up}");
    assert_eq!(s.phases[0].step, 1);
    died(&mut s);
    for _ in 0..10 {
        s.after_start();
    }
    assert_eq!(
        s.phases[0].step, 2,
        "one thread failed twice on this build: off stays"
    );
}

#[test]
fn the_file_reads_back_and_bad_text_is_no_history() {
    let mut s = GuardState::default();
    died(&mut s);
    s.enter(PW);
    assert_eq!(GuardState::parse(&s.render()), s);
    assert_eq!(
        GuardState::parse("garbage\nopen 0\n"),
        GuardState::default()
    );
    assert_eq!(
        GuardState::parse("pn-guard 1\nopen 9\nprewarm step=7 clean=x\n").phases[0].step,
        2
    );
    assert_eq!(GuardState::parse("pn-guard 1\nopen 9\n").open, None);
    let mut bad = GuardState {
        open: Some(9),
        ..GuardState::default()
    };
    assert_eq!(
        bad.after_start(),
        None,
        "a phase number out of range is no death"
    );
    assert_eq!(
        GuardState::parse("pn-guard 1\nopen\n").open,
        None,
        "a bare open line is no phase"
    );
    s.rate = 40;
    assert_eq!(GuardState::parse(&s.render()), s);
    for bad in ["", " x", " 0", " 1000"] {
        assert_eq!(GuardState::parse(&format!("pn-guard 1\nrate{bad}\n")).rate, 0);
    }
}

#[test]
fn leave_without_enter_and_file_names() {
    let mut s = GuardState::default();
    assert_eq!(s.leave(PW), None);
    assert_eq!(s.phases[0].clean, 0);
    assert_eq!(
        file_name(0x13b5, 0x9093_0010, 0x0a00_0000, None),
        "adapt-13b5-90930010-0a000000.txt"
    );
    assert_eq!(
        file_name(0x5143, 0x43050a01, 1, Some("turnip/../26 x")),
        "adapt-5143-43050a01-00000001-turnip..26x.txt"
    );
}

#[test]
fn the_player_s_prewarm_wins_and_is_capped() {
    assert_eq!(prewarm_pick(-1, false, 0, 4), 4, "auto: the HAL's");
    assert_eq!(prewarm_pick(-1, false, 1, 4), 1, "auto on the guard's step");
    assert_eq!(prewarm_pick(-1, false, 0, 9), 4, "at most 4");
    assert_eq!(
        prewarm_pick(7, true, 2, 4),
        4,
        "set: capped, the step does not count"
    );
    assert_eq!(prewarm_pick(0, true, 0, 4), 0);
    assert_eq!(prewarm_pick(-1, true, 0, 4), -1, "set to below 0: off");
}

#[test]
fn learned_pipelines_respect_the_guard_and_explicit_switch() {
    use rt_gpu_hal::guard::{PrewarmPlan, prewarm_plan};
    let off = PrewarmPlan { threads: 0, used_only: false };
    let learned = |threads| PrewarmPlan { threads, used_only: true };
    let full = |threads| PrewarmPlan { threads, used_only: false };
    assert_eq!(prewarm_plan(-1, false, 0, 0, false), off);
    assert_eq!(prewarm_plan(-1, false, 0, 0, true), learned(2));
    assert_eq!(prewarm_plan(-1, false, 1, 0, true), learned(1));
    assert_eq!(prewarm_plan(-1, false, 2, 4, true), off);
    assert_eq!(prewarm_plan(0, true, 0, 4, true), off);
    assert_eq!(prewarm_plan(-1, true, 0, 4, true), off);
    assert_eq!(prewarm_plan(7, true, 2, 0, true), full(4));
    assert_eq!(prewarm_plan(-1, false, 1, 4, true), full(1));
}
