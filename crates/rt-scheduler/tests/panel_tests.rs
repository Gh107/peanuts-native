// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Unit tests covering all 13 `pn_sched_panel_*` functions and edge cases,
//! mirroring `engine/host/tests/t_android_panel.c`.

use core::ptr;
use rt_scheduler::{
    PN_PANEL_BAD, PN_PANEL_BLOCK, PN_PANEL_FIRST, PN_PANEL_GAP, PN_PANEL_MAX_NS, PN_PANEL_MIN_NS,
    PnPanel, PnPanelGrid, pn_sched_panel_absdiff, pn_sched_panel_cap_vote, pn_sched_panel_fit,
    pn_sched_panel_grid_next, pn_sched_panel_grid_next_deadline, pn_sched_panel_hold,
    pn_sched_panel_near, pn_sched_panel_reset, pn_sched_panel_same_mode, pn_sched_panel_sample,
    pn_sched_panel_seed, pn_sched_panel_spread, pn_sched_panel_tick, pn_sched_panel_up,
};

const THOR: u64 = 16_714_000;
const SIXTY: u64 = 16_666_666;

struct Lcg(u32);

impl Lcg {
    fn next_u32(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0 >> 8
    }

    fn jitter(&mut self, max: i64) -> i64 {
        let span = (2 * max + 1) as u32;
        i64::from(self.next_u32() % span) - max
    }
}

fn run_frames(rng: &mut Lcg, p: &mut PnPanel, mut t: u64, r: u64, frames: usize) -> (u64, i32) {
    let mut lost = 0;
    for _ in 0..frames {
        let x = rng.next_u32() % 16;
        let step = if x < 12 {
            1
        } else if x < 15 {
            2
        } else {
            3
        };
        t += r * step;
        let sample = (t as i64 + rng.jitter(30_000)) as u64;
        // SAFETY: `p` is a valid mutable local.
        lost += unsafe { pn_sched_panel_sample(p, sample) };
    }
    (t, lost)
}

fn assert_deadline_grid_cases(r: u64, deadline: u64, mode: &str) {
    let anchor = 11_000_000_000u64;
    let period = pn_sched_panel_fit(33_333_333, r);
    let hold = u64::from(pn_sched_panel_hold(33_333_333, r));
    let mut now = anchor + 1_000_000;
    let mut old = PnPanelGrid::default();
    let mut aware = PnPanelGrid::default();
    let mut late = 0;

    // SAFETY: local pointers are valid and writable.
    let target =
        unsafe { pn_sched_panel_grid_next(&mut old, anchor, r, 33_333_333, now, &mut late) };
    assert!(
        target > now && target < now + deadline,
        "{mode}: fallback target misses compositor deadline"
    );
    // SAFETY: local pointers are valid and writable.
    let target = unsafe {
        pn_sched_panel_grid_next_deadline(
            &mut aware, anchor, r, 33_333_333, now, deadline, &mut late,
        )
    };
    assert!(
        target >= now + deadline && late == 0 && (target - anchor) % r == 0,
        "{mode}: first reachable target is on the measured grid"
    );

    aware.last = 0;
    let mut prev = 0;
    for _ in 0..2000 {
        // SAFETY: local pointers are valid and writable.
        let tg = unsafe {
            pn_sched_panel_grid_next_deadline(
                &mut aware, anchor, r, 33_333_333, now, deadline, &mut late,
            )
        };
        if prev != 0 {
            assert_eq!(tg - prev, hold * r, "{mode}: steady hold mismatch");
        }
        assert!(tg >= now + deadline, "{mode}: target before deadline");
        assert_eq!(late, 0, "{mode}: steady frame marked late");
        prev = tg;
        now += period;
    }

    aware.last = 0;
    prev = 0;
    now = anchor + 1_000_000;
    let mut nlate = 0;
    for i in 0..2000 {
        let ready = if i == 1000 {
            prev + hold * r - deadline + 1
        } else {
            now
        };
        // SAFETY: local pointers are valid and writable.
        let tg = unsafe {
            pn_sched_panel_grid_next_deadline(
                &mut aware, anchor, r, 33_333_333, ready, deadline, &mut late,
            )
        };
        if i == 1000 {
            assert_eq!(late, 1, "{mode}: missed deadline must mark late");
            assert_eq!(
                tg - prev,
                (hold + 1) * r,
                "{mode}: missed deadline moves one refresh once"
            );
        } else if prev != 0 {
            assert_eq!(tg - prev, hold * r, "{mode}: catch-up hold mismatch");
        }
        assert!(tg >= ready + deadline, "{mode}: early target after delay");
        nlate += late;
        prev = tg;
        now += period;
    }
    assert_eq!(nlate, 1, "{mode}: expected exactly one late frame");

    old.last = 0;
    aware.last = 0;
    now = anchor + 1_000_000;
    for i in 0..2000 {
        if i == 1000 {
            now += 7 * r;
        }
        let mut old_late = 0;
        let mut new_late = 0;
        // SAFETY: local pointers are valid and writable.
        let fallback = unsafe {
            pn_sched_panel_grid_next(&mut old, anchor, r, 33_333_333, now, &mut old_late)
        };
        // SAFETY: local pointers are valid and writable.
        let tg = unsafe {
            pn_sched_panel_grid_next_deadline(
                &mut aware,
                anchor,
                r,
                33_333_333,
                now,
                0,
                &mut new_late,
            )
        };
        assert_eq!(tg, fallback, "{mode}: zero deadline mismatch at frame {i}");
        assert_eq!(aware.last, old.last);
        assert_eq!(new_late, old_late);
        now += period;
    }
}

#[test]
fn constants_and_absdiff_and_reset() {
    assert_eq!(PN_PANEL_MIN_NS, 5_000_000);
    assert_eq!(PN_PANEL_MAX_NS, 25_000_000);
    assert_eq!(PN_PANEL_FIRST, 32);
    assert_eq!(PN_PANEL_BLOCK, 256);
    assert_eq!(PN_PANEL_BAD, 8);
    assert_eq!(PN_PANEL_GAP, 8);

    assert_eq!(pn_sched_panel_absdiff(10, 4), 6);
    assert_eq!(pn_sched_panel_absdiff(4, 10), 6);
    assert_eq!(pn_sched_panel_absdiff(7, 7), 0);
    assert_eq!(pn_sched_panel_absdiff(0, u64::MAX), u64::MAX);

    let mut p = PnPanel {
        seed: SIXTY,
        period: THOR,
        last: 123,
        t0: 100,
        n: 40,
        blocks: 3,
        bad: 2,
        resets: 5,
    };
    // SAFETY: `p` is a valid mutable local.
    unsafe { pn_sched_panel_reset(&mut p, 999) };
    assert_eq!(p.seed, SIXTY);
    assert_eq!(p.period, 0);
    assert_eq!(p.last, 999);
    assert_eq!(p.t0, 999);
    assert_eq!(p.n, 0);
    assert_eq!(p.blocks, 0);
    assert_eq!(p.bad, 0);
    assert_eq!(p.resets, 5);
}

#[test]
fn estimator_convergence_mode_changes_and_resets() {
    let mut rng = Lcg(12345);
    let mut p = PnPanel::default();

    // SAFETY: `p` is a valid mutable local.
    assert_eq!(unsafe { pn_sched_panel_sample(&mut p, 1_000_000_000) }, 0);
    assert_eq!(p.period, 0);
    assert_eq!(p.last, 0);

    // SAFETY: `p` is a valid mutable local.
    unsafe { pn_sched_panel_seed(&mut p, SIXTY) };
    let (mut t, mut lost) = run_frames(&mut rng, &mut p, 5_000_000_000, THOR, 12);
    assert_eq!(p.period, 0, "under 32 refreshes: no estimate yet");

    let (t2, l2) = run_frames(&mut rng, &mut p, t, THOR, 30);
    t = t2;
    lost += l2;
    assert!(p.period != 0 && pn_sched_panel_absdiff(p.period, THOR) < 5_000);

    let (t3, l3) = run_frames(&mut rng, &mut p, t, THOR, 600);
    t = t3;
    lost += l3;
    assert!(pn_sched_panel_absdiff(p.period, THOR) < 500);
    assert_eq!(lost, 0);
    assert!(p.blocks >= 2);
    assert!(pn_sched_panel_absdiff(p.last, t) <= 30_000);

    // Wandering driver figure in the same mode preserves the estimate.
    // SAFETY: `p` is a valid mutable local.
    unsafe { pn_sched_panel_seed(&mut p, SIXTY + 20_000) };
    assert!(p.period != 0);

    // Off-grid noise (below threshold) and repeats are ignored.
    let was = p.period;
    let mut noise_lost = 0;
    for i in 0..5u64 {
        let bad = p.last + 5_000_000 + i * 100;
        let rep = p.last;
        // SAFETY: `p` is a valid mutable local.
        noise_lost += unsafe { pn_sched_panel_sample(&mut p, bad) };
        // SAFETY: `p` is a valid mutable local.
        noise_lost += unsafe { pn_sched_panel_sample(&mut p, rep) };
    }
    let (t4, l4) = run_frames(&mut rng, &mut p, t, THOR, 300);
    t = t4;
    noise_lost += l4;
    assert_eq!(noise_lost, 0);
    assert!(pn_sched_panel_absdiff(p.period, was) < 500);

    // Pause resets only the block phase, keeping the estimate.
    t += 2_000_000_000 + 4_321_000;
    // SAFETY: `p` is a valid mutable local.
    assert_eq!(unsafe { pn_sched_panel_sample(&mut p, t) }, 0);
    assert!(p.period != 0 && p.last == t);
    let (t5, l5) = run_frames(&mut rng, &mut p, t, THOR, 300);
    t = t5;
    assert_eq!(l5, 0);
    assert!(pn_sched_panel_absdiff(p.period, THOR) < 500);

    // Autonomous jump to 119.66 Hz drops the estimate within 8 bad readings.
    let mut mode_lost = 0;
    let r2 = THOR / 2;
    let mut t2 = t + 3_000_000;
    for _ in 0..12 {
        if mode_lost != 0 {
            break;
        }
        t2 += r2;
        // SAFETY: `p` is a valid mutable local.
        mode_lost += unsafe { pn_sched_panel_sample(&mut p, t2) };
    }
    assert_eq!(mode_lost, 1);
    assert_eq!(p.period, 0);
    assert_eq!(p.resets, 1);

    // SAFETY: `p` is a valid mutable local.
    unsafe { pn_sched_panel_seed(&mut p, SIXTY / 2) };
    let (_, l6) = run_frames(&mut rng, &mut p, t2, r2, 400);
    assert_eq!(l6, 0);
    assert!(pn_sched_panel_absdiff(p.period, r2) < 500);

    // A 0.8% jump passes individual samples but fails the block check.
    let mut q = PnPanel::default();
    // SAFETY: `q` is a valid mutable local.
    unsafe { pn_sched_panel_seed(&mut q, SIXTY) };
    let (tq, lq1) = run_frames(&mut rng, &mut q, 1_000_000_000, THOR, 400);
    assert_eq!(lq1, 0);
    assert!(q.period != 0);
    let (tq2, lq2) = run_frames(&mut rng, &mut q, tq, THOR + 134_000, 400);
    assert_eq!(lq2, 1);
    let (_, lq3) = run_frames(&mut rng, &mut q, tq2, THOR + 134_000, 400);
    assert_eq!(lq3, 0);
    assert!(pn_sched_panel_absdiff(q.period, THOR + 134_000) < 500);

    // Implausible seeds are rejected and drop active estimates.
    let mut z = PnPanel::default();
    // SAFETY: `z` is a valid mutable local.
    unsafe { pn_sched_panel_seed(&mut z, 4_000_000) };
    run_frames(&mut rng, &mut z, 1_000_000_000, 4_000_000, 200);
    assert_eq!(z.seed, 0);
    assert_eq!(z.period, 0);

    // SAFETY: `z` is a valid mutable local.
    unsafe { pn_sched_panel_seed(&mut z, 33_333_333) };
    run_frames(&mut rng, &mut z, 1_000_000_000, 33_333_333, 200);
    assert_eq!(z.seed, 0);
    assert_eq!(z.period, 0);

    // SAFETY: `z` is a valid mutable local.
    unsafe { pn_sched_panel_seed(&mut z, SIXTY) };
    run_frames(&mut rng, &mut z, 1_000_000_000, THOR, 100);
    assert!(z.period != 0);
    // SAFETY: `z` is a valid mutable local.
    unsafe { pn_sched_panel_seed(&mut z, 2_000_000) };
    assert_eq!(z.seed, 0);
    assert_eq!(z.period, 0);
}

#[test]
fn same_mode_and_nominal_measured_alternation() {
    let nominal = 8_333_333u64;
    let panel = 8_478_000u64;
    let mut rng = Lcg(12345);

    assert_eq!(pn_sched_panel_same_mode(nominal, 8_445_946), 1);
    assert_eq!(pn_sched_panel_same_mode(nominal, 8_480_610), 1);
    assert_eq!(pn_sched_panel_same_mode(nominal, 8_210_181), 1);
    assert_eq!(pn_sched_panel_same_mode(8_480_610, nominal), 1);
    assert_eq!(pn_sched_panel_same_mode(nominal, 11_111_111), 0);
    assert_eq!(pn_sched_panel_same_mode(11_111_111, nominal), 0);
    assert_eq!(pn_sched_panel_same_mode(SIXTY, nominal), 0);
    assert_eq!(pn_sched_panel_same_mode(nominal, 6_944_444), 0);
    assert_eq!(pn_sched_panel_same_mode(20_000_000, 20_833_333), 0);
    assert_eq!(pn_sched_panel_same_mode(0, nominal), 0);
    // Overflow safety: extreme u64 must not wrap into a false positive.
    assert_eq!(pn_sched_panel_same_mode(u64::MAX, 0), 0);

    let mut a = PnPanel::default();
    // SAFETY: `a` is a valid mutable local.
    unsafe { pn_sched_panel_seed(&mut a, nominal) };
    let (mut ta, mut l) = run_frames(&mut rng, &mut a, 1_000_000_000, panel, 400);
    assert!(a.period != 0 && pn_sched_panel_absdiff(a.period, panel) < 500 && l == 0);
    let was = a.period;
    let blocks = a.blocks;
    for i in 0..20 {
        let s = if (i & 1) != 0 { nominal } else { panel };
        // SAFETY: `a` is a valid mutable local.
        unsafe { pn_sched_panel_seed(&mut a, s) };
        let (next_t, lost) = run_frames(&mut rng, &mut a, ta, panel, 30);
        ta = next_t;
        l += lost;
    }
    assert!(pn_sched_panel_absdiff(a.period, was) < 500);
    assert!(a.blocks >= blocks && l == 0 && a.seed == nominal);

    // Real change to 90 Hz starts over.
    // SAFETY: `a` is a valid mutable local.
    unsafe { pn_sched_panel_seed(&mut a, 11_111_111) };
    assert_eq!(a.period, 0);
    assert_eq!(a.seed, 11_111_111);

    // Hold-4 frames on a nominal seed rescue via newer same-mode reading.
    let mut h = PnPanel::default();
    // SAFETY: `h` is a valid mutable local.
    unsafe { pn_sched_panel_seed(&mut h, nominal) };
    let mut th = 3_000_000_000u64;
    let mut formed = 0;
    for i in 0..3000 {
        if i % 240 == 0 {
            let s = if ((i / 240) & 1) != 0 { nominal } else { panel };
            // SAFETY: `h` is a valid mutable local.
            unsafe { pn_sched_panel_seed(&mut h, s) };
        }
        th += 4 * panel;
        let sample = (th as i64 + rng.jitter(30_000)) as u64;
        // SAFETY: `h` is a valid mutable local.
        unsafe { pn_sched_panel_sample(&mut h, sample) };
        formed += i32::from(h.period != 0);
    }
    assert!(formed > 2400 && pn_sched_panel_absdiff(h.period, panel) < 500);

    let mut k = PnPanel::default();
    // SAFETY: `k` is a valid mutable local.
    unsafe {
        pn_sched_panel_seed(&mut k, nominal);
        pn_sched_panel_seed(&mut k, panel);
    }
    assert_eq!(k.seed, panel);
    assert_eq!(k.period, 0);
    let _ = run_frames(&mut rng, &mut k, 5_000_000_000, panel, 400);
    let per = k.period;
    // SAFETY: `k` is a valid mutable local.
    unsafe { pn_sched_panel_seed(&mut k, nominal) };
    assert_eq!(k.seed, panel);
    assert_eq!(k.period, per);
}

#[test]
fn fit_tick_near_up_hold_and_cap_vote() {
    assert_eq!(pn_sched_panel_fit(SIXTY, THOR), THOR);
    assert_eq!(pn_sched_panel_fit(33_333_333, THOR), 2 * THOR);
    assert_eq!(pn_sched_panel_fit(50_000_000, THOR), 3 * THOR);
    assert_eq!(pn_sched_panel_fit(SIXTY, THOR / 2), THOR);
    assert_eq!(pn_sched_panel_fit(8_333_333, THOR / 2), THOR / 2);
    assert_eq!(pn_sched_panel_fit(25_000_000, THOR / 2), 3 * (THOR / 2));
    assert_eq!(pn_sched_panel_fit(22_222_222, THOR), 22_222_222);
    assert_eq!(pn_sched_panel_fit(25_000_000, THOR), 25_000_000);
    assert_eq!(pn_sched_panel_fit(SIXTY, 11_111_111), SIXTY);
    assert_eq!(pn_sched_panel_fit(8_333_333, THOR), 8_333_333);
    assert_eq!(pn_sched_panel_fit(SIXTY, 0), SIXTY);
    assert_eq!(pn_sched_panel_fit(0, THOR), 0);
    assert_eq!(pn_sched_panel_fit(10_000_000, 10_200_000), 10_200_000);
    assert_eq!(pn_sched_panel_fit(10_000_000, 9_800_000), 9_800_000);
    assert_eq!(pn_sched_panel_fit(10_000_000, 10_200_001), 10_000_000);
    assert_eq!(pn_sched_panel_fit(10_000_000, 9_799_999), 10_000_000);
    assert_eq!(pn_sched_panel_fit(SIXTY, 16_000_000), SIXTY);

    let odin3 = 8_210_181u64;
    let odin2 = 8_420_344u64;
    assert_eq!(pn_sched_panel_tick(SIXTY, odin3, 1, 0), 2 * odin3);
    assert_eq!(pn_sched_panel_tick(SIXTY, odin2, 1, 0), 2 * odin2);
    assert_eq!(pn_sched_panel_tick(SIXTY, odin3, 1, 1), SIXTY);
    assert_eq!(pn_sched_panel_tick(SIXTY, odin2, 1, 1), SIXTY);
    assert_eq!(pn_sched_panel_tick(SIXTY, odin3, 0, 0), SIXTY);
    assert_eq!(pn_sched_panel_tick(SIXTY, 0, 1, 0), SIXTY);

    assert_eq!(pn_sched_panel_near(1000, 100, 1049), 1000);
    assert_eq!(pn_sched_panel_near(1000, 100, 1050), 1100);
    assert_eq!(pn_sched_panel_near(1000, 100, 940), 900);
    assert_eq!(pn_sched_panel_near(1000, 100, 951), 1000);
    assert_eq!(pn_sched_panel_near(1000, 0, 1234), 1000);

    assert_eq!(pn_sched_panel_up(1000, 100, 1000), 1000);
    assert_eq!(pn_sched_panel_up(1000, 100, 1001), 1100);
    assert_eq!(pn_sched_panel_up(1000, 100, 999), 1000);
    assert_eq!(pn_sched_panel_up(1000, 100, 900), 900);
    assert_eq!(pn_sched_panel_up(1000, 100, 899), 900);
    assert_eq!(pn_sched_panel_up(1000, 0, 1234), 1000);

    assert_eq!(pn_sched_panel_hold(SIXTY, THOR), 1);
    assert_eq!(pn_sched_panel_hold(33_333_333, THOR), 2);
    assert_eq!(pn_sched_panel_hold(SIXTY, THOR / 2), 2);
    assert_eq!(pn_sched_panel_hold(34_000_000, THOR), 2);
    assert_eq!(pn_sched_panel_hold(22_222_222, THOR), 0);
    assert_eq!(pn_sched_panel_hold(8_333_333, THOR), 0);
    assert_eq!(pn_sched_panel_hold(SIXTY, 11_111_111), 0);
    assert_eq!(pn_sched_panel_hold(SIXTY, 0), 0);
    assert_eq!(pn_sched_panel_hold(0, THOR), 0);
    assert_eq!(pn_sched_panel_hold(65 * THOR, THOR), 0);
    assert_eq!(pn_sched_panel_hold(64 * THOR, THOR), 64);

    let hz240 = 4_166_667u64;
    let hz120 = 8_333_333u64;
    let hz60 = 16_666_667u64;
    assert_eq!(pn_sched_panel_cap_vote(1.0 / 45.0, 45, hz240), 1.0 / 120.0);
    assert_eq!(pn_sched_panel_cap_vote(1.0 / 45.0, 45, hz60), 1.0 / 120.0);
    assert_eq!(pn_sched_panel_cap_vote(1.0 / 45.0, 45, hz120), 1.0 / 120.0);
    assert_eq!(pn_sched_panel_cap_vote(1.0 / 40.0, 40, hz240), 1.0 / 40.0);
    assert_eq!(pn_sched_panel_cap_vote(1.0 / 48.0, 48, hz240), 1.0 / 48.0);
    assert_eq!(pn_sched_panel_cap_vote(1.0 / 30.0, 30, hz60), 1.0 / 30.0);
    assert_eq!(pn_sched_panel_cap_vote(1.0 / 30.0, 45, hz240), 1.0 / 30.0);
    assert_eq!(pn_sched_panel_cap_vote(1.0 / 45.0, 45, 0), 1.0 / 45.0);
    assert_eq!(pn_sched_panel_cap_vote(1.0 / 60.0, 0, hz240), 1.0 / 60.0);
}

#[test]
fn grid_chains_deadlines_and_null_safety() {
    let mut rng = Lcg(12345);

    // 30 fps on Thor panel with jittered moving anchor.
    let mut g = PnPanelGrid::default();
    let a = 7_000_000_000u64;
    let mut now = a + 3_000_000;
    let mut prev = 0;
    let mut late = 0;
    for i in 0..2000u64 {
        let anchor = a + (i / 4) * 8 * THOR;
        let seen = (anchor as i64 + rng.jitter(30_000)) as u64;
        // SAFETY: local pointers are valid and writable.
        let tg =
            unsafe { pn_sched_panel_grid_next(&mut g, seen, THOR, 33_333_333, now, &mut late) };
        assert_eq!(late, 0);
        assert!(tg >= now + THOR / 2);
        if prev != 0 {
            assert!(pn_sched_panel_absdiff(tg - prev, 2 * THOR) <= 70_000);
        }
        prev = tg;
        now += 2 * THOR;
    }

    // 60 fps with one late frame at index 300.
    g = PnPanelGrid::default();
    let a = 9_000_000_000u64;
    now = a + 2_000_000;
    prev = 0;
    let mut nlate = 0;
    for i in 0..600 {
        if i == 300 {
            now += THOR * 12 / 10;
        }
        // SAFETY: local pointers are valid and writable.
        let tg = unsafe { pn_sched_panel_grid_next(&mut g, a, THOR, SIXTY, now, &mut late) };
        nlate += late;
        if i == 300 {
            assert_eq!(late, 1);
            assert_eq!(tg, pn_sched_panel_up(a, THOR, now + THOR / 2));
            assert!(tg - prev >= 2 * THOR);
        } else if prev != 0 {
            assert_eq!(tg - prev, THOR);
        }
        assert!(tg >= now + THOR / 2 && (tg - a) % THOR == 0);
        prev = tg;
        now += THOR;
    }
    assert_eq!(nlate, 1);

    // Slower game (16.83 ms on 16.714 ms panel).
    g = PnPanelGrid::default();
    let a = 1_000_000_000u64;
    now = a + 1_000_000;
    prev = 0;
    nlate = 0;
    let mut two = 0;
    for _ in 0..3000 {
        // SAFETY: local pointers are valid and writable.
        let tg = unsafe { pn_sched_panel_grid_next(&mut g, a, THOR, SIXTY, now, &mut late) };
        nlate += late;
        if prev != 0 {
            let d = (tg - prev) / THOR;
            assert!(d == 1 || d == 2);
            if d == 2 {
                two += 1;
            }
        }
        prev = tg;
        now += 16_830_000;
    }
    assert!((19..=22).contains(&two));
    assert_eq!(nlate, two);

    // No hold, no anchor, and stale chain too far ahead.
    g = PnPanelGrid::default();
    // SAFETY: local pointers are valid and writable.
    let tg = unsafe { pn_sched_panel_grid_next(&mut g, a, THOR, SIXTY, a + 1000, &mut late) };
    assert!(tg != 0 && g.last != 0);
    // SAFETY: local pointers are valid and writable.
    assert_eq!(
        unsafe { pn_sched_panel_grid_next(&mut g, a, THOR, 22_222_222, a + 20_000_000, &mut late) },
        0
    );
    assert_eq!(g.last, 0);
    assert_eq!(late, 0);
    // SAFETY: local pointers are valid and writable.
    assert_eq!(
        unsafe { pn_sched_panel_grid_next(&mut g, 0, THOR, SIXTY, a, &mut late) },
        0
    );
    // SAFETY: local pointers are valid and writable.
    let tg = unsafe { pn_sched_panel_grid_next(&mut g, a, THOR, SIXTY, a + 1000, &mut late) };
    g.last = tg + 100 * THOR;
    // SAFETY: local pointers are valid and writable.
    assert_eq!(
        unsafe { pn_sched_panel_grid_next(&mut g, a, THOR, SIXTY, a + THOR, &mut late) },
        pn_sched_panel_up(a, THOR, a + THOR + THOR / 2)
    );
    assert_eq!(late, 1);

    // Android compositor deadline cases.
    assert_deadline_grid_cases(8_437_500, 11_333_333, "Thor 118.52 Hz");
    assert_deadline_grid_cases(16_710_000, 16_666_666, "Thor 59.84 Hz");

    // Null pointer edge cases must not crash.
    // SAFETY: null pointers are explicitly handled.
    unsafe {
        pn_sched_panel_reset(ptr::null_mut(), 123);
        pn_sched_panel_seed(ptr::null_mut(), SIXTY);
        assert_eq!(pn_sched_panel_sample(ptr::null_mut(), 1_000_000_000), 0);
        let mut out_late = 99;
        assert_eq!(
            pn_sched_panel_grid_next_deadline(ptr::null_mut(), a, THOR, SIXTY, a, 0, &mut out_late),
            0
        );
        assert_eq!(out_late, 0);
        g = PnPanelGrid::default();
        assert_eq!(
            pn_sched_panel_grid_next(&mut g, a, THOR, SIXTY, a + 1000, ptr::null_mut()),
            pn_sched_panel_up(a, THOR, a + 1000 + THOR / 2)
        );
    }
}

#[test]
fn spread_counts_each_interval_once() {
    // The loop of vka_present.c vka_panel_line before the move
    let was = |iv_ms: &[f64], refresh: f64| {
        let mut h = [0u32; 6];
        for &iv in iv_ms {
            if iv < 0.0 {
                h[5] += 1;
                continue;
            }
            if iv.is_nan() || iv <= 0.0 {
                h[0] += 1;
                continue;
            }
            let k = (iv / refresh + 0.5).floor();
            h[if k < 2.0 {
                1
            } else if k > 3.0 {
                4
            } else {
                k as usize
            }] += 1;
        }
        h
    };
    let spread = |iv_ms: &[f64], refresh: f64| {
        let mut h = [9u32; 6];
        // SAFETY: `iv_ms` and `h` are valid for the lengths given.
        unsafe {
            pn_sched_panel_spread(iv_ms.as_ptr(), iv_ms.len() as u32, refresh, h.as_mut_ptr())
        };
        h
    };
    let r = 1000.0 / 60.0;
    let mut iv = vec![
        -1.0,
        0.0,
        f64::NAN,
        0.1,
        r,
        1.49 * r,
        1.5 * r,
        2.0 * r,
        3.0 * r,
        3.6 * r,
    ];
    iv.push(1e9);
    assert_eq!(spread(&iv, r), [2, 3, 2, 1, 2, 1]);
    iv.extend((0..2000).map(|i| f64::from(i) * 0.05));
    for refresh in [r, 8.4375, 1000.0 / 144.0] {
        assert_eq!(spread(&iv, refresh), was(&iv, refresh));
    }
    assert_eq!(spread(&[], r), [0; 6]);
    // SAFETY: null pointers are ignored.
    unsafe {
        let mut h = [9u32; 6];
        pn_sched_panel_spread(std::ptr::null(), 3, r, h.as_mut_ptr());
        assert_eq!(h, [0; 6]);
        pn_sched_panel_spread(iv.as_ptr(), 1, r, std::ptr::null_mut());
    }
}
