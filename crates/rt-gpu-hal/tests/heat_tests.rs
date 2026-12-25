// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What heat.rs says of runs of testers' phones (`phone_logs.txt`), and of the edges.

use rt_gpu_hal::heat::{Cores, Heat, main_cores};

/// For each run: the windows at which the phone began to be about to throttle, whether it was at the end, and the share of
/// the windows its main cores were held in.
fn runs() -> Vec<(&'static str, Vec<usize>, bool, usize)> {
    let text = include_str!("phone_logs.txt");
    let all = text.split("\nrun ").skip(1).map(|run| {
        let (head, windows) = run.split_once('\n').unwrap();
        let (name, highest) = head.split_once(' ').unwrap();
        let highest = highest.parse().unwrap();
        let (mut heat, mut cores) = (Heat::new(), Cores::new());
        let (mut began, mut near, mut held, mut n) = (vec![], false, 0, 0);
        for (i, window) in windows.split_whitespace().enumerate() {
            let v: Vec<&str> = window.split('/').collect();
            let was = near;
            near = heat.step(v[0].parse().unwrap(), v[1].parse().unwrap_or(f32::NAN));
            if near && !was {
                began.push(i);
            }
            held += usize::from(cores.step(v[2].parse().unwrap(), highest));
            n = i + 1;
        }
        println!("{name}: about to throttle from {began:?} of {n}, at the end {near}, main cores held {} %", held * 100 / n);
        (name, began, near, held * 100 / n)
    });
    all.collect()
}

#[test]
fn only_the_phones_that_gave_way_were_about_to_throttle() {
    let hot: Vec<_> = runs().into_iter().filter(|r| !r.1.is_empty()).collect();
    let names: Vec<_> = hot.iter().map(|r| r.0).collect();
    assert_eq!(
        names,
        [
            "Mali-G710-system-24",
            "Mali-G710-MC7-system-24",
            "Mali-G57-MC2-system-20"
        ]
    );
    // known once, before Android's status said severe (from window 20 on in the first), and for good
    assert!(hot.iter().all(|r| r.1.len() == 1 && r.2));
    assert!((10..16).contains(&hot[0].1[0]), "{:?}", hot[0]);
    assert!(hot[1].1[0] <= 1 && hot[2].1[0] <= 1);
}

#[test]
fn held_main_cores_are_seen_where_the_status_says_nothing() {
    let held = |name: &str| runs().iter().find(|r| r.0 == name).unwrap().3;
    assert!(held("Adreno-735-mesa-02") > 50);
    assert_eq!(held("Mali-G57-MC2-system-20"), 0, "not readable there");
    assert_eq!(held("Adreno-830-mesa-12"), 0);
}

#[test]
fn near_ends_after_a_calm_minute() {
    let mut h = Heat::new();
    assert!(!h.step(2, 0.94) && h.step(0, 0.95));
    for _ in 0..11 {
        assert!(h.step(0, 0.5));
    }
    assert!(h.step(0, 0.9), "not calm: the minute starts again");
    for _ in 0..11 {
        assert!(h.step(2, 0.87));
    }
    assert!(!h.step(2, 0.87));
    // without a headroom the status decides
    assert!(!h.step(2, f32::NAN) && h.step(3, f32::NAN) && h.step(4, 0.1));
    for _ in 0..11 {
        assert!(h.step(-1, f32::NAN));
    }
    assert!(!h.step(-1, f32::NAN));
}

#[test]
fn a_short_dip_of_the_clock_is_no_hold() {
    let mut c = Cores::new();
    assert!(!c.step(1000, 2000) && !c.step(1400, 2000) && !c.step(1000, 2000));
    assert!(c.step(1000, 2000));
    assert!(c.step(1400, 2000) && c.step(1500, 2000) && c.step(2000, 2000));
    assert!(!c.step(1500, 2000));
    for _ in 0..5 {
        assert!(!c.step(0, 2000) && !c.step(0, 0), "not readable");
    }
}

#[test]
fn the_main_cores_are_the_largest_group() {
    let root = std::env::temp_dir().join(format!("pn-heat-{}", std::process::id()));
    for (name, cores, highest) in [
        ("policy0", "0 1 2", "2016000\n"),
        ("policy3", "3 4 5 6", "2803200\n"),
        ("policy7", "7", "3014400\n"),
        ("policy8", "8 9 10 11", "3200000\n"),
        ("boost", "", "x"),
    ] {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("related_cpus"), cores).unwrap();
        std::fs::write(dir.join("cpuinfo_max_freq"), highest).unwrap();
    }
    assert_eq!(main_cores(&root), Some((root.join("policy3"), 2_803_200)));
    assert_eq!(main_cores(&root.join("none")), None);
    std::fs::remove_dir_all(&root).unwrap();
}
