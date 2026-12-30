// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

// The texture cache's limit and eviction policy, with the cases of the C test the rules had while
// they were vka_texlimit.h (t_android_texlimit.c): the same inputs give the same answers, the simulated scenes keep their working set, and v0.3.1's limit (limit_031) stays
// re-derived so "the fix changes the churn" remains an assertion.

use rt_texture::texlimit::*;

const GIB: u64 = 1024 * MIB;

fn fix() -> PnTexLimitCfg {
    PnTexLimitCfg::default()
}
fn off() -> PnTexLimitCfg {
    PnTexLimitCfg {
        psi: 0,
        ..PnTexLimitCfg::default()
    }
}

fn limit_031(i: &PnTexLimitIn) -> u64 {
    let small = (i.mem_total / 32).max(512 * MIB);
    let res = if i.mem_total != 0 && i.mem_total <= CLASS_12GB {
        i.mem_total / 8
    } else {
        small
    };
    let mut lim = i.img_bytes + sub(i.mem_avail, res);
    let psi = i.psi_some10;
    if psi >= 15.0 {
        lim = lim.min(i.img_bytes - i.img_bytes / 8);
    } else if psi >= 5.0 {
        lim = lim.min(i.img_bytes);
    }
    lim.max(PN_TEX_TL_FLOOR)
}

#[test]
fn reserve_rules() {
    let (fix, off) = (fix(), off());
    assert!(
        reserve(15 * GIB, &fix, false) == 512 * MIB && reserve(15 * GIB, &fix, true) == 512 * MIB
    );
    assert_eq!(reserve(64 * GIB, &fix, false), 2 * GIB);
    assert_eq!(reserve(11 * GIB, &fix, false), 512 * MIB);
    assert_eq!(reserve(11 * GIB, &fix, true), 11 * GIB / 8);
    assert!(
        reserve(12 * GIB, &fix, true) == 12 * GIB / 8
            && reserve(12 * GIB + MIB, &fix, true) == 512 * MIB
    );
    let pin = PnTexLimitCfg { mb: 800, ..fix };
    assert!(
        reserve(11 * GIB, &pin, false) == 800 * MIB && reserve(11 * GIB, &pin, true) == 800 * MIB
    );
    assert_eq!(reserve(11 * GIB, &off, false), 11 * GIB / 8);
    assert!(
        reserve(3 * GIB, &off, false) == 3 * GIB / 8 && reserve(3 * GIB, &fix, false) == 512 * MIB
    );
    assert_eq!(reserve(15 * GIB, &off, true), 512 * MIB);
}

#[test]
fn limit_rules() {
    let (fix, off) = (fix(), off());
    let a = PnTexLimitIn {
        mem_total: 15 * GIB,
        mem_avail: 4 * GIB,
        img_bytes: GIB,
        ..Default::default()
    };
    assert_eq!(limit(&a, &fix, false), GIB + 4 * GIB - 512 * MIB);
    let b = PnTexLimitIn {
        heap_budget: 6 * GIB,
        heap_usage: 4 * GIB,
        ..a
    };
    assert_eq!(limit(&b, &fix, false), 6 * GIB - 6 * GIB / 16 - 3 * GIB);
    let h = PnTexLimitIn {
        heap_size: 12 * GIB,
        ..Default::default()
    };
    assert_eq!(limit(&h, &fix, false), 6 * GIB);
    assert_eq!(
        limit(&PnTexLimitIn::default(), &fix, false),
        PN_TEX_TL_FLOOR
    );
    let lo = PnTexLimitIn {
        mem_total: 4 * GIB,
        mem_avail: 300 * MIB,
        img_bytes: 100 * MIB,
        ..Default::default()
    };
    assert_eq!(limit(&lo, &fix, false), PN_TEX_TL_FLOOR);
    let full = PnTexLimitIn {
        mem_total: 15 * GIB,
        mem_avail: 700 * MIB,
        img_bytes: 3 * GIB,
        ..Default::default()
    };
    assert_eq!(limit(&full, &fix, false), 3 * GIB + 188 * MIB);
    let s24 = PnTexLimitIn {
        mem_total: 11203 * MIB,
        mem_avail: 2116 * MIB,
        img_bytes: 96 * MIB,
        ..Default::default()
    };
    assert_eq!(
        limit(&s24, &off, false),
        96 * MIB + 2116 * MIB - 11203 * MIB / 8
    );
    assert_eq!(limit(&s24, &fix, false), 96 * MIB + 2116 * MIB - 512 * MIB);
    assert_eq!(limit(&s24, &fix, true), limit(&s24, &off, false));
}

#[test]
fn pressure_hysteresis_and_checked_marks() {
    let (fix, off) = (fix(), off());
    let mut st = PnTexLimitState::default();
    assert!(!psi_update(&mut st, &fix, 5.0, 11 * GIB, 4 * GIB));
    assert!(psi_update(
        &mut st,
        &fix,
        PN_TEX_TL_PSI_HOLD,
        11 * GIB,
        4 * GIB
    ));
    assert!(psi_update(&mut st, &fix, 5.0, 11 * GIB, 4 * GIB));
    assert!(psi_update(&mut st, &fix, 2.0, 11 * GIB, 600 * MIB));
    assert!(!psi_update(&mut st, &fix, 2.0, 11 * GIB, 4 * GIB));
    assert!(!psi_update(&mut st, &fix, -1.0, 11 * GIB, 0));
    st.pressed = true;
    assert!(psi_update(&mut st, &fix, -1.0, 11 * GIB, 0));
    st.pressed = false;
    assert!(!psi_update(&mut st, &off, 40.0, 11 * GIB, 4 * GIB));
    let pin = PnTexLimitCfg { mb: 800, ..fix };
    st.pressed = true;
    assert!(psi_update(&mut st, &pin, 2.0, 11 * GIB, 1000 * MIB));
    assert!(!psi_update(&mut st, &pin, 2.0, 11 * GIB, 1056 * MIB));
    let ok = PnTexLimitCfg { ease: 2.0, ..fix };
    assert_eq!(cfg_check(ok).ease, 2.0);
    let safe = cfg_check(PnTexLimitCfg { hold: 2.0, ..fix });
    assert!(safe.hold == PN_TEX_TL_PSI_HOLD && safe.ease == PN_TEX_TL_PSI_EASE);
    assert_eq!(
        cfg_check(PnTexLimitCfg {
            shrink: f64::NAN,
            ..fix
        })
        .shrink,
        PN_TEX_TL_PSI_SHRINK
    );
    assert_eq!(cfg_check(PnTexLimitCfg { psi: 2, ..fix }).psi, 1);
    st.pressed = false;
    assert!(!psi_update(&mut st, &safe, 2.5, 11 * GIB, 4 * GIB));
}

#[test]
fn pressure_term() {
    let (fix, off) = (fix(), off());
    let mut w = PnTexLimitIn {
        mem_total: 11 * GIB,
        mem_avail: 4 * GIB,
        img_bytes: 2 * GIB,
        ws_bytes: GIB,
        psi_some10: 20.0,
        ..Default::default()
    };
    assert_eq!(limit(&w, &fix, false), 2 * GIB + 4 * GIB - 512 * MIB);
    assert_eq!(limit(&w, &fix, true), 2 * GIB + 4 * GIB - 11 * GIB / 8);
    assert_eq!(limit(&w, &fix, true), limit(&w, &off, false));
    let just = PnTexLimitIn {
        psi_some10: PN_TEX_TL_PSI_SHRINK - 0.1,
        ..w
    };
    assert_eq!(limit(&just, &fix, true), 2 * GIB + 4 * GIB - 11 * GIB / 8);
    w.psi_some10 = PN_TEX_TL_PSI_SHRINK;
    assert_eq!(limit(&w, &fix, true), 2 * GIB - GIB / PSI_STEP);
    w.psi_some10 = 90.0;
    w.ws_bytes = 2 * GIB;
    assert_eq!(limit(&w, &fix, true), 2 * GIB + 4 * GIB - 11 * GIB / 8);
    let small = PnTexLimitIn {
        mem_total: 11 * GIB,
        mem_avail: 4 * GIB,
        img_bytes: 300 * MIB,
        ws_bytes: 200 * MIB,
        psi_some10: 90.0,
        ..Default::default()
    };
    assert_eq!(limit(&small, &fix, true), PN_TEX_TL_FLOOR);
    let wk = PnTexLimitIn {
        mem_total: 11 * GIB,
        mem_avail: 700 * MIB,
        img_bytes: 2 * GIB,
        ws_bytes: 512 * MIB,
        psi_some10: 40.0,
        ..Default::default()
    };
    assert_eq!(
        limit(&wk, &fix, true),
        2 * GIB - (2 * GIB - 512 * MIB) / PSI_STEP
    );
    let p4 = PnTexLimitIn {
        psi_some10: -1.0,
        ..w
    };
    assert_eq!(limit(&p4, &fix, false), 2 * GIB + 4 * GIB - 512 * MIB);
    assert_eq!(limit(&p4, &fix, true), limit(&p4, &off, false));
    let mut v1 = PnTexLimitIn {
        mem_total: 11 * GIB,
        mem_avail: 4 * GIB,
        img_bytes: 2 * GIB,
        ws_bytes: GIB,
        psi_some10: 1.0,
        ..Default::default()
    };
    assert_eq!(limit_031(&v1), 2 * GIB + 4 * GIB - 11 * GIB / 8);
    v1.psi_some10 = 5.0;
    assert_eq!(limit_031(&v1), 2 * GIB);
    v1.psi_some10 = 40.0;
    assert_eq!(limit_031(&v1), 2 * GIB - 2 * GIB / 8);
    v1.psi_some10 = 20.0;
    assert_eq!(limit_031(&v1), 2 * GIB - 2 * GIB / 8);
    assert_eq!(limit(&v1, &fix, true), 2 * GIB + 4 * GIB - 11 * GIB / 8);
}

#[test]
fn target_and_working_set() {
    let (fix, off) = (fix(), off());
    assert_eq!(
        target(1536 * MIB, 0, &fix, false),
        1536 * MIB - 1536 * MIB / 16
    );
    assert_eq!(target(1536 * MIB, 0, &fix, true), 1536 * MIB);
    assert_eq!(target(1536 * MIB, 1500 * MIB, &fix, false), 1500 * MIB);
    assert_eq!(target(1792 * MIB, 1800 * MIB, &fix, false), 1800 * MIB);
    assert!(
        target(1536 * MIB, 0, &off, false) == 1536 * MIB - 1536 * MIB / 16
            && target(1536 * MIB, 0, &off, true) == 1536 * MIB - 1536 * MIB / 16
    );
    assert!(keep_ws(100, 92) && !keep_ws(100, 91) && !keep_ws(100, 0));
    assert!(skip_ws(&fix, false, 100, 95) && !skip_ws(&fix, false, 100, 50));
    assert!(!skip_ws(&fix, true, 100, 95) && !skip_ws(&off, false, 100, 95));
    assert!(ws_active(&fix, false) && !ws_active(&fix, true) && !ws_active(&off, false));
    assert!(
        guard_ws(&fix, false, 600 * MIB, 128 * MIB, 472 * MIB)
            && !guard_ws(&fix, false, 600 * MIB, 32 * MIB, 472 * MIB)
    );
    assert!(
        !guard_ws(&fix, true, 600 * MIB, 128 * MIB, 472 * MIB)
            && !guard_ws(&off, false, 600 * MIB, 128 * MIB, 472 * MIB)
    );
    assert!(
        guard_ws(&fix, false, 2000 * MIB, 128 * MIB, 1900 * MIB)
            && keep_bytes(1900 * MIB) == 1900 * MIB
    );
    assert!(sub(600 * MIB, 600 * MIB) < keep_bytes(0));
    assert!(sub(600 * MIB, 32 * MIB) >= keep_bytes(0) && sub(600 * MIB, 128 * MIB) < keep_bytes(0));
}

#[test]
fn candidates_and_gpu_written_images() {
    assert!(!evictable(100, 100, false, false, false, false, false));
    assert!(!evictable(100, 99, false, false, false, false, false));
    assert!(evictable(100, 98, false, false, false, false, false));
    assert!(!evictable(100, 50, true, false, false, false, false));
    assert!(!evictable(100, 50, false, false, true, false, false));
    assert!(!evictable(100, 50, false, false, false, true, false));
    assert!(!evictable(100, 0, false, false, false, false, false));
    assert!(
        !evictable(100, 50, false, true, false, false, false)
            && !evictable(100_000, 50, false, true, false, false, false)
    );
    assert!(
        !evictable(100, 50, false, true, false, false, true)
            && evictable(200, 50, false, true, false, false, true)
    );
    assert!(
        !evictable(200, 50, true, true, false, false, true)
            && !evictable(200, 50, false, true, false, true, true)
    );

    let (mut wl, mut run) = (0u64, 0u32);
    gpu_wrote(&mut wl, &mut run, 10);
    gpu_wrote(&mut wl, &mut run, 10);
    gpu_wrote(&mut wl, &mut run, 0);
    assert!(wl == 10 && run == 1);
    gpu_wrote(&mut wl, &mut run, 11);
    assert!(wl == 11 && run == 2 && !gpu_redrawn(11, wl, run) && !gpu_redrawn(4000, wl, run));
    gpu_wrote(&mut wl, &mut run, 15);
    assert!(
        wl == 15
            && run == 3
            && gpu_redrawn(15, wl, run)
            && gpu_redrawn(19, wl, run)
            && !gpu_redrawn(20, wl, run)
    );
    gpu_wrote(&mut wl, &mut run, 3000);
    assert!(wl == 3000 && run == 1 && !gpu_redrawn(3000, wl, run));
    for f in 3001..3400 {
        gpu_wrote(&mut wl, &mut run, f);
    }
    assert_eq!(run, 255);
    let (mut wl, mut run) = (0u64, 0u32);
    gpu_wrote(&mut wl, &mut run, 5);
    gpu_wrote(&mut wl, &mut run, 10);
    assert_eq!(run, 1);
    assert!(!gpu_redrawn(300, 10, 1) && !gpu_redrawn(4000, 300, 200) && !gpu_redrawn(300, 0, 0));
    assert!(!gpu_allow(false, true, 300, 300, 3) && !gpu_allow(false, false, 300, 10, 1));
    assert!(
        gpu_allow(true, true, 300, 300, 3)
            && !gpu_allow(true, true, 300, 10, 1)
            && !gpu_allow(true, true, 301, 300, 2)
    );
    assert!(gpu_allow(true, false, 300, 10, 1) && gpu_allow(true, false, 300, 300, 3));
    assert!(
        order(false, 90, true, 10).is_lt()
            && order(false, 10, false, 90).is_lt()
            && order(true, 10, true, 90).is_lt()
    );

    let (f, old, recent) = (
        1000u64,
        1000 - PN_TEX_TL_GPU_FRAMES,
        1000 - PN_TEX_TL_GPU_FRAMES + 1,
    );
    assert_eq!(dead_kind(f, old, true, false, false, true, false, false), 2);
    assert_eq!(dead_kind(f, old, true, false, false, false, true, false), 1);
    assert_eq!(dead_kind(f, old, true, false, false, true, true, false), 2);
    assert_eq!(
        dead_kind(f, old, true, false, false, false, false, false),
        0
    );
    // its first texture object is gone, but a texture pool still has the image; a newer image over its storage goes first
    assert_eq!(dead_kind(f, old, true, false, false, false, true, true), 0);
    assert_eq!(dead_kind(f, old, true, false, false, true, true, true), 2);
    assert_eq!(dead_kind(f, old, true, false, false, false, false, true), 0);
    assert_eq!(
        dead_kind(f, recent, true, false, false, true, true, false),
        0
    );
    assert_eq!(dead_kind(f, old, false, false, false, true, true, false), 0);
    assert!(
        dead_kind(f, old, true, true, false, true, true, false) == 0
            && dead_kind(f, old, true, false, true, true, true, false) == 0
    );
    assert!(
        dead_kind(f, 0, true, false, false, true, true, false) == 0
            && dead_kind(5, 9, true, false, false, true, true, false) == 0
    );
}

#[test]
fn prune_spreading_and_hal_cap() {
    let fix = fix();
    let lim = 2300 * MIB;
    let tg = target(lim, 0, &fix, false);
    assert!(
        !prune_due(lim, lim, tg, false)
            && prune_due(lim + 1, lim, tg, false)
            && prune_due(lim, lim, tg, true)
    );
    assert!(!prune_due(tg, lim, tg, true) && !prune_due(lim + 1, 0, tg, true));
    assert!(
        !budget_spent(0, 8, u64::MAX)
            && !budget_spent(5, 0, 9)
            && !budget_spent(5, 7, 9)
            && budget_spent(5, 8, 5)
            && !budget_spent(5, 8, 4)
    );

    let base = PnTexLimitIn {
        mem_total: 7322 * MIB,
        mem_avail: 1197 * MIB,
        img_bytes: 800 * MIB,
        ws_bytes: 300 * MIB,
        psi_some10: 0.0,
        ..Default::default()
    };
    assert_eq!(
        limit(&base, &fix, false),
        800 * MIB + 1197 * MIB - 512 * MIB
    );
    assert_eq!(
        limit(
            &PnTexLimitIn {
                hal_cap_bytes: 768 * MIB,
                ..base
            },
            &fix,
            false
        ),
        768 * MIB
    );
    assert_eq!(
        limit(
            &PnTexLimitIn {
                hal_cap_bytes: 512 * MIB,
                ..base
            },
            &fix,
            true
        ),
        512 * MIB
    );
    assert_eq!(
        limit(
            &PnTexLimitIn {
                ws_bytes: 680 * MIB,
                hal_cap_bytes: 512 * MIB,
                ..base
            },
            &fix,
            false
        ),
        680 * MIB
    );
    assert_eq!(
        limit(
            &PnTexLimitIn {
                hal_cap_bytes: 256 * MIB,
                ..base
            },
            &fix,
            false
        ),
        PN_TEX_TL_FLOOR
    );
}

#[test]
fn pressure_reader() {
    let real = "some avg10=2.35 avg60=1.02 avg300=0.41 total=12345678\nfull avg10=1.10 avg60=0.44 avg300=0.12 total=2345678\n";
    assert!((psi_field(real, PSI_SOME) - 2.35).abs() < 0.01);
    assert!((psi_field(real, PSI_FULL) - 1.10).abs() < 0.01);
    assert!(psi_field("some avg10=0.00 avg60=0.00 avg300=0.00 total=0\n", PSI_FULL) < 0.0);
    assert!(psi_field("", PSI_SOME) < 0.0);
    assert!(psi_field("garbage\n", PSI_SOME) < 0.0);
    assert!(psi_field("notfull avg10=25.00 some avg10=1.00\n", PSI_FULL) < 0.0);
    assert!((psi_field("some avg10=\nsome avg10=0.25\n", PSI_SOME) - 0.25).abs() < 0.001);
    assert!(psi_field("some avg10=garbage\n", PSI_SOME) < 0.0);
    assert!(psi_field("some avg10=\n25.00\n", PSI_SOME) < 0.0);
    assert!(
        psi_field("some avg10=inf avg60=1\n", PSI_SOME) < 0.0
            && psi_field("some avg10=500.00\n", PSI_SOME) < 0.0
    );
    assert!(
        (psi_field("some avg10=7", PSI_SOME) - 7.0).abs() < 0.001,
        "a figure at the end of the text"
    );
}

#[test]
fn evict_order_filters_and_sorts_like_the_prune_loop() {
    let fix = fix();
    let c = |last_frame, gpu_owned| PnEvictCand {
        last_frame,
        bytes: MIB,
        gpu_owned,
        ..Default::default()
    };
    let cands = [
        c(10, false), // 0: old, uploadable
        c(95, false), // 1: working set (within 8 frames of 100)
        c(5, true),   // 2: GPU-written, no door
        PnEvictCand {
            holds: true,
            ..c(3, false)
        }, // 3: held
        PnEvictCand {
            last_fence: 9,
            ..c(4, false)
        }, // 4: its submission is not done
        PnEvictCand {
            has_kids: true,
            ..c(2, false)
        }, // 5: a level parent
        c(1, false),  // 6: oldest uploadable
        PnEvictCand {
            gpu_allow: true,
            ..c(0, true)
        }, // 7: never used (last 0): kept
        PnEvictCand {
            gpu_allow: true,
            ..c(1, true)
        }, // 8: GPU-written, door open, 99 frames: too young
        PnEvictCand {
            video: true,
            ..c(6, false)
        }, // 9: a playing video's
        PnEvictCand {
            pool_keep: true,
            ..c(7, false)
        }, // 10: named by a pool slot
    ];
    let mut out = Vec::new();
    evict_order(&cands, 100, 8, &fix, false, &mut out);
    assert_eq!(out, vec![6, 0]);
    // a pinned limit has no working set: image 1 becomes a candidate, still after the older ones
    evict_order(&cands, 100, 8, &fix, true, &mut out);
    assert_eq!(out, vec![6, 0, 1]);
    // its fence done: image 4 joins; a GPU-written image with the door open after PN_TEX_TL_GPU_FRAMES goes last
    let mut more = cands.to_vec();
    more[8].last_frame = 1;
    evict_order(&more, 1 + PN_TEX_TL_GPU_FRAMES, 9, &fix, false, &mut out);
    assert_eq!(out, vec![6, 4, 0, 1, 8]);
}

// ---------- the scene simulation (the former C test's sim_run) ----------

#[derive(Clone, Copy, Default)]
struct Img {
    last: u64,
    wr: u64,
    run: u32,
    live: bool,
    gpu: bool,
}

#[derive(Clone, Copy)]
struct Sim {
    n: usize,
    use_: usize,
    adv: u64,
    frames: u64,
    gpu_every: usize,
    old_rule: bool,
    gpu_once: bool,
    once_guard: bool,
    each: u64,
    mem_total: u64,
    avail0: u64,
    psi: f64,
    cfg: PnTexLimitCfg,
}

#[derive(Default, Debug)]
struct SimOut {
    up: u32,
    up_steady: u32,
    ev: u32,
    regret: u32,
    gpu_ev: u32,
    ws_kept: bool,
    once_lost: u32,
    resident: u64,
    ws: u64,
}

fn sim_run(s: &Sim) -> SimOut {
    let mut im: Vec<Img> = (0..s.n)
        .map(|i| Img {
            gpu: s.gpu_every > 1 && i % s.gpu_every == 1,
            ..Default::default()
        })
        .collect();
    let mut evicted_at = vec![0u64; s.n];
    let mut drawn = vec![false; s.n];
    let (mut bytes, mut lim, mut lim_frame, mut ws, mut dry) = (0u64, 0u64, 0u64, 0u64, 0u64);
    let mut st = PnTexLimitState::default();
    let mut o = SimOut::default();
    for f in 1..=s.frames {
        let mut pressed = st.pressed;
        if lim == 0 || f >= lim_frame + if pressed { 15 } else { 60 } {
            let avail = s.avail0.saturating_sub(bytes);
            ws = im
                .iter()
                .filter(|m| m.live && m.last != 0 && f - m.last <= PN_TEX_TL_WS_FRAMES)
                .count() as u64
                * s.each;
            let input = PnTexLimitIn {
                mem_total: s.mem_total,
                mem_avail: avail,
                img_bytes: bytes,
                ws_bytes: ws,
                psi_some10: s.psi,
                ..Default::default()
            };
            if s.old_rule {
                pressed = s.psi >= 5.0;
                lim = limit_031(&input);
            } else {
                pressed = psi_update(&mut st, &s.cfg, s.psi, s.mem_total, avail);
                lim = limit(&input, &s.cfg, pressed);
            }
            lim_frame = f;
        }
        let allow_gpu = if s.old_rule {
            true
        } else {
            s.cfg.psi == 1 && st.pressed && s.psi >= s.cfg.shrink
        };
        for k in 0..s.use_ {
            let id = ((f * s.adv + k as u64) % s.n as u64) as usize;
            if !im[id].live {
                if bytes > lim && dry != f {
                    let mut c: Vec<usize> = (0..s.n)
                        .filter(|&i| {
                            let m = &im[i];
                            let ag = if s.old_rule {
                                allow_gpu
                            } else {
                                gpu_allow(allow_gpu, s.once_guard, m.last, m.wr, m.run)
                            };
                            m.live
                                && evictable(f, m.last, false, m.gpu, false, false, ag)
                                && (s.old_rule || !skip_ws(&s.cfg, false, f, m.last))
                        })
                        .collect();
                    c.sort_by(|&a, &b| order(im[a].gpu, im[a].last, im[b].gpu, im[b].last));
                    let tgt = if s.old_rule {
                        lim - lim / 16
                    } else {
                        target(lim, ws, &s.cfg, pressed)
                    };
                    for &i in &c {
                        if bytes <= tgt {
                            break;
                        }
                        if !s.old_rule && guard_ws(&s.cfg, false, bytes, s.each, ws) {
                            continue;
                        }
                        im[i].live = false;
                        im[i].wr = 0;
                        im[i].run = 0;
                        bytes -= s.each;
                        evicted_at[i] = f;
                        o.ev += 1;
                        if im[i].gpu {
                            o.gpu_ev += 1;
                        }
                    }
                    if bytes > lim {
                        dry = f;
                    }
                }
                im[id].live = true;
                bytes += s.each;
                o.up += 1;
                if f > s.frames / 2 {
                    o.up_steady += 1;
                }
                if evicted_at[id] != 0 {
                    if f - evicted_at[id] <= PN_TEX_TL_WS_FRAMES {
                        o.regret += 1;
                    }
                    evicted_at[id] = 0;
                    if im[id].gpu && s.gpu_once {
                        o.once_lost += 1;
                    }
                }
            }
            if im[id].gpu && (!s.gpu_once || !drawn[id]) {
                let m = &mut im[id];
                gpu_wrote(&mut m.wr, &mut m.run, f);
                drawn[id] = true;
            }
            im[id].last = f;
        }
    }
    o.resident = bytes;
    o.ws = im
        .iter()
        .filter(|m| m.live && m.last != 0 && s.frames - m.last <= PN_TEX_TL_WS_FRAMES)
        .count() as u64
        * s.each;
    o.ws_kept = !im
        .iter()
        .any(|m| m.last != 0 && s.frames - m.last <= PN_TEX_TL_WS_FRAMES && !m.live);
    o
}

fn scene() -> Sim {
    Sim {
        n: 500,
        use_: 100,
        adv: 50,
        frames: 300,
        gpu_every: 0,
        old_rule: false,
        gpu_once: false,
        once_guard: false,
        each: 4 * MIB,
        mem_total: 11203 * MIB,
        avail0: 3 * GIB,
        psi: 0.0,
        cfg: fix(),
    }
}

#[test]
fn a_working_set_over_the_limit_is_uploaded_once() {
    let w1 = Sim {
        n: 1200,
        use_: 900,
        adv: 0,
        frames: 120,
        each: 2 * MIB,
        mem_total: 16 * GIB,
        avail0: 2048 * MIB,
        cfg: off(),
        ..scene()
    };
    let o = sim_run(&w1);
    assert!(o.up == 900 && o.up_steady == 0 && o.ev == 0, "{o:?}");
}

#[test]
fn the_scene_keeps_its_working_set_where_v031_churned() {
    let of = sim_run(&scene());
    assert!(
        of.up == 500 && of.up_steady == 0 && of.ev == 0 && of.regret == 0,
        "{of:?}"
    );
    let ob = sim_run(&Sim {
        old_rule: true,
        ..scene()
    });
    assert!(ob.ev >= 14000 && ob.regret >= 14000, "{ob:?}");
    assert_eq!(ob.up, 500 + ob.regret);
    assert!(!ob.ws_kept);
    let oc = sim_run(&Sim {
        old_rule: true,
        psi: 20.0,
        ..scene()
    });
    let od = sim_run(&Sim {
        psi: 20.0,
        ..scene()
    });
    assert!(od.ws_kept && od.regret == 0 && od.up_steady == 0, "{od:?}");
    assert!(oc.regret > 0 && !oc.ws_kept);
    assert!(od.ev <= oc.ev);
    let oe = sim_run(&Sim {
        psi: 40.0,
        ..scene()
    });
    assert!(
        oe.ws_kept && oe.regret == 0 && oe.up_steady == 0 && oe.resident >= oe.ws,
        "{oe:?}"
    );
    let og = sim_run(&Sim {
        cfg: off(),
        psi: 20.0,
        ..scene()
    });
    assert!(og.regret > 0 && !og.ws_kept);
}

#[test]
fn gpu_written_images_stay_unless_pressed_and_redrawn() {
    let gs = Sim {
        n: 600,
        use_: 4,
        adv: 4,
        gpu_every: 2,
        frames: 600,
        avail0: 300 * MIB,
        old_rule: true,
        ..scene()
    };
    let g0 = sim_run(&gs);
    let gs_fix = Sim {
        old_rule: false,
        ..gs
    };
    let g1 = sim_run(&gs_fix);
    assert!(g0.gpu_ev > 0);
    assert_eq!(g1.gpu_ev, 0);
    assert_eq!(
        sim_run(&Sim {
            cfg: off(),
            ..gs_fix
        })
        .gpu_ev,
        0
    );
    let gs_pressed = Sim {
        psi: 40.0,
        ..gs_fix
    };
    assert!(sim_run(&gs_pressed).gpu_ev > 0);
    let r = Sim {
        use_: 12,
        once_guard: true,
        ..gs_pressed
    };
    let o1 = sim_run(&r);
    assert!(o1.gpu_ev > 0 && o1.once_lost == 0, "{o1:?}");
    assert_eq!(sim_run(&Sim { use_: 8, ..r }).gpu_ev, 0);
    let d = Sim {
        gpu_once: true,
        ..r
    };
    let o2 = sim_run(&d);
    assert!(o2.gpu_ev == 0 && o2.once_lost == 0, "{o2:?}");
    let o3 = sim_run(&Sim {
        once_guard: false,
        ..d
    });
    assert!(o3.gpu_ev > 0 && o3.once_lost > 0, "{o3:?}");

    // a cache over the limit, half GPU-written, all long unused: only the uploadable ones go
    let fix = fix();
    let mut cands: Vec<PnEvictCand> = (0..200)
        .map(|i| PnEvictCand {
            last_frame: 10 + i as u64,
            bytes: 8 * MIB,
            gpu_owned: i % 2 == 1,
            ..Default::default()
        })
        .collect();
    let mut out = Vec::new();
    evict_order(&cands, 5000, 0, &fix, false, &mut out);
    let (mut bytes, limit_b) = (200 * 8 * MIB, 700 * MIB);
    let tgt = target(limit_b, 0, &fix, false);
    let mut gpu_evicted = 0;
    for &i in &out {
        if bytes <= tgt {
            break;
        }
        gpu_evicted += cands[i as usize].gpu_owned as u32;
        cands[i as usize].last_frame = 0;
        bytes -= 8 * MIB;
    }
    assert!(out.len() == 100 && gpu_evicted == 0 && bytes > limit_b);
}

#[test]
fn fb_bytes_lowers_limit_and_saturates_cleanly() {
    let fix = fix();
    let base = PnTexLimitIn {
        mem_total: 15 * GIB,
        mem_avail: 4 * GIB,
        img_bytes: GIB,
        ..Default::default()
    };
    let expected_base = GIB + 4 * GIB - 512 * MIB;
    assert_eq!(limit(&base, &fix, false), expected_base);

    // Nonzero fb_bytes lowers available RAM before subtracting the reserve.
    let with_fb = PnTexLimitIn {
        fb_bytes: 512 * MIB,
        ..base
    };
    assert_eq!(limit(&with_fb, &fix, false), expected_base - 512 * MIB);

    // fb_bytes exceeding mem_avail saturates to zero headroom (keeps img_bytes >= PN_TEX_TL_FLOOR).
    let huge_fb = PnTexLimitIn {
        fb_bytes: 8 * GIB,
        ..base
    };
    assert_eq!(limit(&huge_fb, &fix, false), GIB);

    let max_fb = PnTexLimitIn {
        fb_bytes: u64::MAX,
        img_bytes: 200 * MIB,
        ..base
    };
    assert_eq!(limit(&max_fb, &fix, false), PN_TEX_TL_FLOOR);

    // Huge img_bytes saturates instead of wrapping around.
    let sat_img = PnTexLimitIn {
        img_bytes: u64::MAX - 16 * MIB,
        ..base
    };
    assert_eq!(limit(&sat_img, &fix, false), u64::MAX);
}

#[test]
fn prune_plan_counts_the_gpu_written_images_it_keeps() {
    let fix = fix();
    let c = |last_frame, gpu_owned, gpu_allow| PnEvictCand {
        last_frame,
        bytes: MIB,
        gpu_owned,
        gpu_allow,
        ..Default::default()
    };
    let cands = [
        c(10, false, false), // 0: uploadable candidate
        c(10, true, false),  // 1: GPU-written, no door: kept
        c(10, true, true), // 2: GPU-written, door open but only 190 frames... (cur 200): candidate
        c(150, true, false), // 3: GPU-written, 50 frames: kept, and too young for the door
        PnEvictCand {
            pool_keep: true,
            ..c(10, true, false)
        }, // 4: left out before counting
        c(195, true, false), // 5: working set: left out before counting
    ];
    let mut out = Vec::new();
    let kept = prune_plan(&cands, 200, 0, &fix, false, true, &mut out);
    assert_eq!(out, vec![0, 2]);
    assert_eq!(
        kept,
        PnPruneKept {
            gpu_kept_n: 2,
            gpu_kept_bytes: 2 * MIB,
            once_n: 1,
            once_bytes: MIB
        }
    );
    let kept = prune_plan(&cands, 200, 0, &fix, false, false, &mut out);
    assert_eq!(
        (kept.gpu_kept_n, kept.once_n),
        (2, 0),
        "the drawn-once count only while shrinking"
    );
    let mut order = Vec::new();
    evict_order(&cands, 200, 0, &fix, false, &mut order);
    assert_eq!(order, out, "evict_order is the plan's order");
}

#[test]
fn cold_due_respects_pin_budget_watermark_and_overflow() {
    // Pinned or zero limit never runs proactive cold pruning.
    assert!(!cold_due(1000, 1000, false, true));
    assert!(!cold_due(1000, 1000, true, true));
    assert!(!cold_due(1000, 0, false, false));
    assert!(!cold_due(1000, 0, true, false));

    // Without VK_EXT_memory_budget, cold pruning is always due when unpinned and limit > 0.
    assert!(cold_due(0, 1024, false, false));
    assert!(cold_due(100, 1024, false, false));

    // With VK_EXT_memory_budget, cold pruning triggers strictly above 75% of limit_bytes.
    assert!(!cold_due(750, 1000, true, false));
    assert!(cold_due(751, 1000, true, false));
    assert!(!cold_due(768, 1024, true, false));
    assert!(cold_due(769, 1024, true, false));

    // Fractional rounding (u128 exact math: 102 * 3 / 4 = 76).
    assert!(!cold_due(76, 102, true, false));
    assert!(cold_due(77, 102, true, false));

    // Overflow safety at u64::MAX.
    let thr = ((u128::from(u64::MAX) * 3) / 4) as u64;
    assert!(!cold_due(thr, u64::MAX, true, false));
    assert!(cold_due(thr + 1, u64::MAX, true, false));
}

#[test]
fn cold_plan_filters_and_orders() {
    let base = PnEvictCand {
        last_frame: 100,
        bytes: MIB,
        ..Default::default()
    };
    let cands = [
        // 0: valid cold (age 900)
        PnEvictCand {
            last_frame: 100,
            ..base
        },
        // 1: gpu_owned -> skipped
        PnEvictCand {
            last_frame: 10,
            gpu_owned: true,
            ..base
        },
        // 2: holds (rw_pend/cpu_dirty/held/busy) -> skipped
        PnEvictCand {
            last_frame: 10,
            holds: true,
            ..base
        },
        // 3: video -> skipped
        PnEvictCand {
            last_frame: 10,
            video: true,
            ..base
        },
        // 4: level parent -> skipped
        PnEvictCand {
            last_frame: 10,
            has_kids: true,
            ..base
        },
        // 5: live pool slot -> skipped
        PnEvictCand {
            last_frame: 10,
            pool_keep: true,
            ..base
        },
        // 6: too fresh (age 599 < 600) -> skipped
        PnEvictCand {
            last_frame: 401,
            ..base
        },
        // 7: exact boundary (age 600 == 600) -> picked
        PnEvictCand {
            last_frame: 400,
            ..base
        },
        // 8: last_frame == 0 -> skipped
        PnEvictCand {
            last_frame: 0,
            ..base
        },
        // 9: future last_frame -> skipped
        PnEvictCand {
            last_frame: 1500,
            ..base
        },
        // 10: oldest valid, ties with 11 -> picked before 11
        PnEvictCand {
            last_frame: 50,
            ..base
        },
        // 11: ties with 10 -> deterministic index tie-break
        PnEvictCand {
            last_frame: 50,
            ..base
        },
    ];
    let mut out = vec![7];
    cold_plan(&cands, 1000, 600, &mut out);
    assert_eq!(out, [10, 11, 0, 7], "oldest first, then by place");
    cold_plan(&[], 1000, 600, &mut out);
    assert!(out.is_empty());

    // cold_frames = 0 still protects the working set (PN_TEX_TL_WS_FRAMES = 8).
    let ws = [
        PnEvictCand {
            last_frame: 992,
            ..base
        }, // age 8: working set, skipped
        PnEvictCand {
            last_frame: 991,
            ..base
        }, // age 9: picked
    ];
    cold_plan(&ws, 1000, 0, &mut out);
    assert_eq!(out, [1]);
}

#[test]
fn a_trim_shrinks_from_the_most_images_since_the_step_out_of_normal() {
    let mut t = PnTexTrim::default();
    let ws = 50 * MIB;
    assert_eq!(
        t.update(PN_TEX_TRIM_NONE, 900 * MIB, ws),
        None,
        "normal: no cap"
    );
    assert_eq!(
        t.update(PN_TEX_TRIM_TIGHT, 480 * MIB, ws),
        Some(240 * MIB),
        "half"
    );
    assert_eq!(
        t.update(PN_TEX_TRIM_TIGHT, 250 * MIB, ws),
        Some(240 * MIB),
        "the same base at the next update, not half of what is left"
    );
    assert_eq!(
        t.update(PN_TEX_TRIM_CRITICAL, 250 * MIB, ws),
        Some(PN_TEX_TRIM_FLOOR_CRIT),
        "a quarter of the same base (120 MiB) is clamped to the critical floor"
    );
    assert_eq!(t.update(PN_TEX_TRIM_TIGHT, 130 * MIB, ws), Some(240 * MIB));
    assert_eq!(t.update(PN_TEX_TRIM_NONE, 130 * MIB, ws), None);
    assert_eq!(t, PnTexTrim::default(), "gone at normal");
    assert_eq!(
        t.update(7, 800 * MIB, ws),
        Some(200 * MIB),
        "a level above 2 is critical"
    );
}

#[test]
fn a_trim_waits_for_images_and_never_cuts_the_working_set() {
    let mut t = PnTexTrim::default();
    assert_eq!(
        t.update(PN_TEX_TRIM_TIGHT, 0, 0),
        None,
        "no images yet: no cap (0 would read as no limit)"
    );
    assert_eq!(
        t.update(PN_TEX_TRIM_TIGHT, 20 * MIB, 20 * MIB),
        Some(PN_TEX_TRIM_FLOOR_TIGHT),
        "a loading screen's few images are kept at the tight floor"
    );
    assert_eq!(
        t.update(PN_TEX_TRIM_TIGHT, 400 * MIB, 100 * MIB),
        Some(200 * MIB),
        "the base grows to the most images, not the loading screen's"
    );
    assert_eq!(
        t.update(PN_TEX_TRIM_CRITICAL, 300 * MIB, 150 * MIB),
        Some(150 * MIB),
        "a quarter would cut the working set: the working set"
    );
    assert_eq!(
        t.update(PN_TEX_TRIM_CRITICAL, 1, 0),
        Some(PN_TEX_TRIM_FLOOR_CRIT)
    );
    let mut tiny = PnTexTrim::default();
    assert_eq!(
        tiny.update(PN_TEX_TRIM_CRITICAL, 3, 0),
        Some(PN_TEX_TRIM_FLOOR_CRIT),
        "never below the critical floor"
    );
}

#[test]
fn trim_floors_stop_boot_collapse_while_shrinking_large_caches() {
    let mut small = PnTexTrim::default();
    assert_eq!(small.update(PN_TEX_TRIM_TIGHT, 0, 0), None);
    assert_eq!(
        small.update(PN_TEX_TRIM_TIGHT, 33 * MIB, 0),
        Some(PN_TEX_TRIM_FLOOR_TIGHT)
    );
    assert_eq!(
        small.update(PN_TEX_TRIM_CRITICAL, 33 * MIB, 0),
        Some(PN_TEX_TRIM_FLOOR_CRIT)
    );

    let mut large = PnTexTrim::default();
    assert_eq!(
        large.update(PN_TEX_TRIM_TIGHT, 480 * MIB, 0),
        Some(240 * MIB)
    );
    assert_eq!(
        large.update(PN_TEX_TRIM_CRITICAL, 480 * MIB, 0),
        Some(PN_TEX_TRIM_FLOOR_CRIT)
    );

    let mut ws_wins = PnTexTrim::default();
    assert_eq!(
        ws_wins.update(PN_TEX_TRIM_TIGHT, 33 * MIB, 220 * MIB),
        Some(220 * MIB)
    );
    assert_eq!(
        ws_wins.update(PN_TEX_TRIM_CRITICAL, 33 * MIB, 160 * MIB),
        Some(160 * MIB)
    );
}

#[test]
fn under_a_trim_the_prune_keeps_the_working_set_not_the_floor() {
    let mut t = PnTexTrim::default();
    assert_eq!(t.keep(100 * MIB, PN_TEX_TL_FLOOR), PN_TEX_TL_FLOOR);
    t.update(PN_TEX_TRIM_TIGHT, 480 * MIB, 100 * MIB);
    assert_eq!(t.keep(100 * MIB, PN_TEX_TL_FLOOR), 100 * MIB);
}

/// A device whose images are all the memory that comes and goes: what the limit takes them to, measurement by measurement.
struct Phone {
    state: PnTexLimitState,
    i: PnTexLimitIn,
    pressed: bool,
}

impl Phone {
    fn new(total: u64, free: u64, images: u64, used: u64) -> Self {
        let i = PnTexLimitIn {
            mem_total: total * MIB,
            mem_avail: free * MIB,
            img_bytes: images * MIB,
            ws_bytes: used * MIB,
            psi_some10: -1.0,
            ..Default::default()
        };
        Phone {
            state: PnTexLimitState::default(),
            i,
            pressed: false,
        }
    }

    /// The images in MiB after each measurement until the limit falls no further.
    fn settle(&mut self) -> Vec<u64> {
        let cfg = PnTexLimitCfg::default();
        let mut images = Vec::new();
        for _ in 0..200 {
            let limit = self.state.limit(&self.i, &cfg, self.pressed);
            let gone = self.i.img_bytes.saturating_sub(limit);
            self.i.img_bytes -= gone;
            self.i.mem_avail += gone;
            images.push(self.i.img_bytes / MIB);
            if !self.state.falling {
                return images;
            }
            assert!(self.state.due(15, 0) && !self.state.due(14, 0));
        }
        panic!("it falls for good: {images:?}");
    }
}

/// No measurement takes more than a `part`th of what is not the working set, or 32 MiB, and they end in time.
fn in_steps(from: u64, used: u64, images: &[u64], part: u64) {
    let mut had = from;
    for &now in images {
        let step = ((had - used) / part).max(32);
        assert!(had - now <= step + 1, "{had} to {now} of {images:?}");
        had = now;
    }
}

#[test]
fn advice_with_memory_to_spare_evicts_nothing() {
    // Pokemon Legends: Arceus on a Mali-G925 with 11 GB: the advice was given with 3,782 MiB available, and 404 MiB of images
    // went to 202 in one frame. It ends at 1,320 (rt-gpu-hal: 8 % and 4 % of the RAM).
    for level in [PN_TEX_TRIM_TIGHT, PN_TEX_TRIM_CRITICAL] {
        let mut phone = Phone::new(11000, 3782, 404, 30);
        (phone.i.trim_level, phone.i.relief) = (level, 1320 * MIB);
        let limit = phone
            .state
            .limit(&phone.i, &PnTexLimitCfg::default(), false);
        assert_eq!(
            limit / MIB,
            404 + 3782 - 1320,
            "room for what is there above it"
        );
        assert!(!phone.state.falling && !phone.state.due(59, 0));
        assert_eq!(phone.settle(), [404]);
    }
}

#[test]
fn advice_takes_what_is_missing_in_steps() {
    // 420 MiB are missing, and the images have them
    let mut phone = Phone::new(11000, 900, 2800, 600);
    (phone.i.trim_level, phone.i.relief) = (PN_TEX_TRIM_TIGHT, 1320 * MIB);
    let images = phone.settle();
    in_steps(2800, 600, &images, PSI_STEP);
    assert_eq!(
        (images.len(), images.last()),
        (2, Some(&2380)),
        "no more than that"
    );
    assert_eq!(phone.i.mem_avail, 1320 * MIB);

    // Hogwarts Legacy on a phone of 7.4 GB: more is missing than the images have, half of them stay
    let mut phone = Phone::new(7391, 700, 540, 100);
    (phone.i.trim_level, phone.i.relief) = (PN_TEX_TRIM_TIGHT, 1575 * MIB);
    let images = phone.settle();
    in_steps(540, 100, &images, PSI_STEP);
    assert_eq!(images.last(), Some(&270));
    assert!(
        (4..=8).contains(&images.len()),
        "one to two seconds: {images:?}"
    );

    // at the critical level in larger steps and further, but never the working set
    let mut phone = Phone::new(7391, 400, 1200, 350);
    (phone.i.trim_level, phone.i.relief) = (PN_TEX_TRIM_CRITICAL, 1575 * MIB);
    let images = phone.settle();
    in_steps(1200, 350, &images, 4);
    assert_eq!(images.last(), Some(&350));
    assert!(images.len() < 12, "{images:?}");
}

#[test]
fn the_limit_is_measured_by_frames_or_by_time() {
    let mut s = PnTexLimitState::default();
    assert!(s.due(60, 0) && !s.due(59, 999_999_999) && s.due(5, 1_000_000_000));
    s.falling = true;
    assert!(s.due(15, 0) && !s.due(14, 249_999_999) && s.due(1, 250_000_000));
    s.pin();
    assert_eq!(
        s,
        PnTexLimitState::default(),
        "a pinned limit does not fall"
    );
}

/// A game takes 500 MiB a second for two seconds from a phone that makes `fps` frames a second and is at the mark where the
/// advice begins; `marks` are the HAL's in MiB: critical, tight, and where the advice ends. The least memory there was, in MiB.
fn a_game_takes_memory(fps: u64, total: u64, marks: [u64; 3], images: u64, used: u64) -> u64 {
    let cfg = PnTexLimitCfg::default();
    let [critical, tight, relief] = marks;
    let mut p = Phone::new(total, tight, images, used);
    (p.i.critical, p.i.relief) = (critical * MIB, relief * MIB);
    let (frame_ns, mut measured, mut frame, mut now) = (1_000_000_000 / fps, 0, 0, 0);
    let (mut measured_ns, mut limit, mut least) = (0, u64::MAX, u64::MAX);
    while now < 20_000_000_000 {
        if now < 2_000_000_000 {
            p.i.mem_avail = p.i.mem_avail.saturating_sub(500 * MIB / fps);
        }
        least = least.min(p.i.mem_avail);
        p.i.trim_level = match p.i.mem_avail / MIB {
            free if free < critical => 2,
            free if free < tight => p.i.trim_level.max(1),
            free if free >= relief => 0,
            _ => p.i.trim_level,
        };
        if frame == 0 || p.state.due(frame - measured, now - measured_ns) {
            limit = p.state.limit(&p.i, &cfg, false);
            (measured, measured_ns) = (frame, now);
        }
        let gone = p.i.img_bytes.saturating_sub(limit);
        p.i.img_bytes -= gone;
        p.i.mem_avail += gone;
        frame += 1;
        now += frame_ns;
    }
    least / MIB
}

#[test]
fn a_phone_with_few_frames_gets_its_memory_in_time() {
    for (total, marks, images, used) in [
        (3700, [384, 768, 1018], 1400, 300),
        (5500, [384, 768, 1018], 1800, 400),
        (7391, [800, 1280, 1575], 2200, 500),
        (11264, [450, 901, 1351], 3200, 700),
    ] {
        let least = |fps| a_game_takes_memory(fps, total, marks, images, used);
        // by frames alone it was 0 at 5 fps with 3,700 and 5,500 MiB, 492 with 7,391 and 213 with 11,264
        assert!(least(2) > 250, "{total} MiB: {}", least(2));
        assert!(least(5) + 220 > least(60), "{total} MiB: {}", least(5));
    }
}

#[test]
fn under_the_critical_mark_what_is_missing_goes_at_once() {
    let cfg = PnTexLimitCfg::default();
    let mut phone = Phone::new(11264, 451, 2800, 600);
    (phone.i.trim_level, phone.i.relief) = (PN_TEX_TRIM_CRITICAL, 1351 * MIB);
    phone.i.critical = 450 * MIB;
    assert_eq!(
        phone.state.limit(&phone.i, &cfg, false) / MIB,
        2250,
        "a step"
    );
    phone.i.mem_avail = 449 * MIB;
    let limit = phone.state.limit(&phone.i, &cfg, false);
    assert_eq!(limit / MIB, 2800 + 449 - 1351, "all, and no more");
    assert!(phone.state.falling, "measured again soon");
    phone.i.img_bytes = 900 * MIB;
    let limit = phone.state.limit(&phone.i, &cfg, false);
    assert_eq!(
        limit / MIB,
        700,
        "a quarter of the images there were, not under the working set"
    );
}

#[test]
fn under_the_critical_mark_the_hals_cap_still_goes_in_steps() {
    // 890 MiB are missing; the cap of 1,024 would have taken 4,159 in one frame
    let mut phone = Phone::new(11000, 430, 5183, 900);
    (phone.i.trim_level, phone.i.relief) = (PN_TEX_TRIM_CRITICAL, 1320 * MIB);
    (phone.i.critical, phone.i.hal_cap_bytes) = (440 * MIB, 1024 * MIB);
    let images = phone.settle();
    assert_eq!(images[0], 4112, "a quarter: more than what is missing");
    in_steps(5183, 900, &images, 4);
    assert_eq!(images.last(), Some(&1024));
    // before the advice is given a step is an eighth, 535 MiB: what is missing is more
    let mut phone = Phone::new(11000, 430, 5183, 900);
    phone.i.relief = 1320 * MIB;
    (phone.i.critical, phone.i.hal_cap_bytes) = (440 * MIB, 1024 * MIB);
    let limit = phone
        .state
        .limit(&phone.i, &PnTexLimitCfg::default(), false);
    assert_eq!(limit / MIB, 5183 + 430 - 1320);
}

#[test]
fn the_hals_cap_for_little_memory_takes_the_limit_down_in_steps() {
    // under 1,536 MiB available a large device's images are to take 1,024
    let mut phone = Phone::new(16000, 1500, 4000, 900);
    phone.i.hal_cap_bytes = 1024 * MIB;
    let images = phone.settle();
    in_steps(4000, 900, &images, PSI_STEP);
    assert_eq!(images.last(), Some(&1024));
}

#[test]
fn what_the_device_says_holds_at_once() {
    let cfg = PnTexLimitCfg::default();
    let mut phone = Phone::new(11000, 300, 3000, 500);
    (phone.i.trim_level, phone.i.relief) = (PN_TEX_TRIM_TIGHT, 1320 * MIB);
    assert_eq!(
        phone.state.limit(&phone.i, &cfg, false) / MIB,
        2687,
        "a step"
    );
    phone.i.heap_budget = 1600 * MIB;
    phone.i.heap_usage = 3000 * MIB;
    assert_eq!(
        phone.state.limit(&phone.i, &cfg, false) / MIB,
        1500,
        "the driver's budget"
    );
    let mut phone = Phone::new(11000, 3000, 2000, 500);
    (phone.i.hal_cap_bytes, phone.i.hal_cap_calm) = (768 * MIB, 768 * MIB);
    assert_eq!(
        phone.state.limit(&phone.i, &cfg, false),
        768 * MIB,
        "a cap the device always has"
    );
    assert!(!phone.state.falling);
}

#[test]
fn a_falling_limit_has_no_margin() {
    let cfg = PnTexLimitCfg::default();
    let mut s = PnTexLimitState::default();
    assert_eq!(s.target(1600, 100, &cfg), 1500);
    s.falling = true;
    assert_eq!(
        (s.target(1600, 100, &cfg), s.target(1600, 1700, &cfg)),
        (1600, 1700)
    );
}

#[test]
fn the_trim_in_a_limit() {
    let cfg = PnTexLimitCfg::default();
    let mut s = PnTexLimitState::default();
    let mut i = PnTexLimitIn {
        mem_total: 7391 * MIB,
        mem_avail: 2049 * MIB,
        img_bytes: 480 * MIB,
        ws_bytes: 100 * MIB,
        psi_some10: -1.0,
        hal_cap_bytes: 768 * MIB,
        ..Default::default()
    };
    assert_eq!(
        s.limit(&i, &cfg, false),
        768 * MIB,
        "the HAL's cap, as on that phone"
    );
    assert!(s.log_due(0, 768 * MIB), "the first update logs");
    assert!(!s.log_due(768 * MIB, 700 * MIB));
    assert!(
        guard_keep(
            &cfg,
            false,
            480 * MIB,
            64 * MIB,
            s.trim.keep(100 * MIB, keep_bytes(100 * MIB))
        ),
        "normal: the prune keeps the floor"
    );
    i.trim_level = PN_TEX_TRIM_TIGHT;
    let step = (480 - 100) * MIB / PSI_STEP;
    assert_eq!(
        s.limit(&i, &cfg, false),
        480 * MIB - step,
        "towards half the images, when it is not known what is missing"
    );
    assert!(s.log_due(768 * MIB, 240 * MIB), "a new trim level logs");
    assert!(!s.log_due(240 * MIB, 240 * MIB));
    assert!(
        !guard_keep(
            &cfg,
            false,
            480 * MIB,
            64 * MIB,
            s.trim.keep(100 * MIB, keep_bytes(100 * MIB))
        ),
        "tight: below the floor, down to the working set"
    );
    assert!(guard_keep(
        &cfg,
        false,
        150 * MIB,
        64 * MIB,
        s.trim.keep(100 * MIB, keep_bytes(100 * MIB))
    ));
    i.trim_level = PN_TEX_TRIM_CRITICAL;
    i.img_bytes = 150 * MIB;
    assert_eq!(
        s.limit(&i, &cfg, false),
        PN_TEX_TRIM_FLOOR_CRIT,
        "a quarter of the base (120 MiB) is clamped to the critical floor"
    );
    i.trim_level = PN_TEX_TRIM_NONE;
    assert_eq!(s.limit(&i, &cfg, false), 768 * MIB);
    assert!(
        guard_keep(
            &cfg,
            false,
            480 * MIB,
            64 * MIB,
            s.trim.keep(100 * MIB, keep_bytes(100 * MIB))
        ),
        "normal again: the floor is kept again"
    );
}

fn upload() -> rt_texture::image::PnTexImg {
    // SAFETY: the cache creates images zeroed. The guest address is never dereferenced.
    let mut im: rt_texture::image::PnTexImg = unsafe { std::mem::zeroed() };
    im.mem = std::ptr::without_provenance(100);
    im.L.size = 20;
    im.layers = 1;
    im.from_mem = 1;
    im.f.bw = 4;
    im.last_frame = 7;
    im
}

#[test]
fn reuse_requires_intersecting_guest_bytes() {
    let mut im = upload();
    assert_eq!(upload_storage(&im), Some(100..120));
    for new in [80..100, 120..140] {
        assert!(!overwritten_upload(&im, &new, 8));
    }
    for new in [99..101, 119..121, 105..110, 90..130, 100..120] {
        assert!(overwritten_upload(&im, &new, 8));
    }
    im.f.bw = 1;
    assert!(upload_storage(&im).is_none());
    im.d.format = 0x41; // BCn decoded to an uncompressed host format
    assert_eq!(upload_storage(&im), Some(100..120));
    im.L.size = u64::MAX;
    assert!(upload_storage(&im).is_none());
    im.L.size = 0;
    assert!(upload_storage(&im).is_none());
}

#[test]
fn reuse_keeps_busy_or_shared_images() {
    let im = upload();
    let new = 100..120;
    assert!(overwritten_upload(&im, &new, 0));
    assert!(!overwritten_upload(&im, &new, 6));
    assert!(!overwritten_upload(&im, &new, 7));
    let protections: [fn(&mut rt_texture::image::PnTexImg); 11] = [
        |i| i.gpu_owned = 1,
        |i| i.from_mem = 0,
        |i| i.is_video = 1,
        |i| i.nkids = 1,
        |i| i.par = std::ptr::dangling_mut(),
        |i| i.holds = 1,
        |i| i.rw_pend = 1,
        |i| i.cpu_dirty = 1,
        |i| i.layers = 2,
        |i| i.vpool = std::ptr::dangling(),
        |i| i.mem = std::ptr::null(),
    ];
    for protect in protections {
        let mut old = upload();
        protect(&mut old);
        assert!(!overwritten_upload(&old, &new, 8));
    }
}

#[test]
fn in_place_sweeps_preserve_discovery_order_for_equal_ages() {
    // Many ties across both ownership classes, with gaps where candidates are held.
    let images: Vec<_> = (0..2048)
        .map(|i| PnEvictCand {
            last_frame: 1 + i * 17 % 13,
            gpu_owned: i % 3 == 0,
            gpu_allow: true,
            holds: i % 11 == 0,
            ..Default::default()
        })
        .collect();
    let mut expected: Vec<_> = (0..images.len() as u32)
        .filter(|&i| !images[i as usize].holds)
        .collect();
    expected.sort_by_key(|&i| {
        let e = &images[i as usize];
        (e.gpu_owned, e.last_frame)
    });
    let mut out = Vec::new();
    evict_order(&images, 1000, 0, &fix(), false, &mut out);
    assert_eq!(out, expected);
    expected.retain(|&i| !images[i as usize].gpu_owned);
    cold_plan(&images, 1000, 600, &mut out);
    assert_eq!(out, expected);
}

#[test]
fn pin_ends_the_trim_episode_before_automatic_budgeting_resumes() {
    let mut state = PnTexLimitState::default();
    state.trim.update(PN_TEX_TRIM_CRITICAL, 4096 * MIB, 0);
    assert!(state.log_due(1, 2));
    state.pin();
    assert_eq!(state, PnTexLimitState::default());
    assert_eq!(state.trim.keep(0, keep_bytes(0)), PN_TEX_TL_FLOOR);

    // After unpinning, an unrelated smaller scene starts its own trim.
    assert_eq!(
        state.trim.update(PN_TEX_TRIM_CRITICAL, 1024 * MIB, 0),
        Some((256 * MIB).max(PN_TEX_TRIM_FLOOR_CRIT))
    );
    assert!(state.log_due(1, 2));
}
