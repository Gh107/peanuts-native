// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The preparing step's guard (the cases of engine/host/tests/t_android_psoguard.c before it moved here), and its files.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use rt_pso::prep_guard::{
    PN_PREP_SKIP_MAX, PN_PREP_SLOTS, absorb, pn_prep_gone, pn_prep_gone_any, pn_prep_open,
    pn_prep_skip, pn_prep_slot, pn_prep_threads, read_skip,
};

/// The guard is process-wide: the tests that open it run one at a time.
static LOCK: Mutex<()> = Mutex::new(());

const MAGIC: u64 = 0x3147_5050_5350_4e50;

fn inflight(magic: u64, slots: &[(usize, u64)]) -> Vec<u8> {
    let mut w = [0u64; 1 + PN_PREP_SLOTS];
    w[0] = magic;
    for &(i, h) in slots {
        w[1 + i] = h;
    }
    w.iter().flat_map(|x| x.to_ne_bytes()).collect()
}

#[test]
fn absorb_adds_programs_a_killed_run_was_in() {
    let mut list = Vec::new();
    assert_eq!(
        absorb(&inflight(MAGIC, &[]), &mut list),
        0,
        "a clean file leaves nothing out"
    );
    let two = inflight(MAGIC, &[(0, 0x5641), (3, 0xabc)]);
    assert_eq!(absorb(&two, &mut list), 2);
    assert!(list.contains(&0x5641) && list.contains(&0xabc) && !list.contains(&1));
    assert_eq!(
        absorb(&two, &mut list),
        0,
        "killed twice in it: not added twice"
    );
    assert_eq!(
        absorb(&inflight(0, &[(0, 7)]), &mut Vec::new()),
        0,
        "a file of another kind holds nothing"
    );
    assert_eq!(
        absorb(&two[..40], &mut Vec::new()),
        0,
        "a short file holds nothing"
    );
    let mut capped = Vec::new();
    for k in 1..100u64 {
        let slots: Vec<(usize, u64)> = (0..PN_PREP_SLOTS)
            .map(|i| (i, k * 100 + i as u64))
            .collect();
        absorb(&inflight(MAGIC, &slots), &mut capped);
    }
    assert_eq!(capped.len(), PN_PREP_SKIP_MAX);
}

#[test]
fn the_files_carry_over_to_the_next_start() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::temp_dir().join(format!("pn-prep-test-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let base = d.join("parts.bin");
    let open = |on| pn_prep_open(base.to_str().unwrap(), on, 0);
    assert!(open(false).is_none(), "off: nothing opened");
    assert!(open(true).is_none(), "a first start");
    assert!(!pn_prep_skip(0x5641));
    pn_prep_slot(2, 0x5641); // the run dies here
    pn_prep_slot(9, 0x1); // no such slot
    let line = open(true).unwrap();
    assert!(
        line.contains("ended inside 1 program(s)") && line.contains("(1 left out in all)"),
        "{line}"
    );
    assert!(pn_prep_skip(0x5641) && !pn_prep_skip(0x1));
    assert_eq!(
        read_skip(&std::fs::read(d.join("parts.bin.skip")).unwrap()),
        vec![0x5641]
    );
    pn_prep_slot(2, 0x5641);
    pn_prep_slot(2, 0); // done
    assert!(open(true).is_none(), "a clean run adds nothing");
    assert!(pn_prep_skip(0x5641), "still left out");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_thread_hanging_in_a_compile_is_given_up_and_its_program_left_out() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::env::temp_dir().join(format!("pn-prep-stuck-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let open = |stuck_ms| pn_prep_open(d.join("parts.bin").to_str().unwrap(), true, stuck_ms);
    open(50);
    // thread 0 hangs in the driver (here: a sleep) on program 0x8616; thread 1 compiles 0x1 quickly
    let hung = std::thread::spawn(|| {
        pn_prep_slot(0, 0x8616);
        std::thread::sleep(Duration::from_millis(600));
        pn_prep_slot(0, 0);
        pn_prep_gone(0) // what the thread asks before its next program
    });
    pn_prep_slot(1, 0x1);
    pn_prep_slot(1, 0);
    // the step's wait: it goes on once no thread is left that is not given up
    let t0 = Instant::now();
    while !pn_prep_gone(0) {
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "the hang held the step"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!pn_prep_gone(1), "a thread that finished is not given up");
    assert!(pn_prep_gone_any());
    assert!(pn_prep_skip(0x8616) && !pn_prep_skip(0x1));
    assert_eq!(
        read_skip(&std::fs::read(d.join("parts.bin.skip")).unwrap()),
        vec![0x8616],
        "the next start leaves it out too"
    );
    assert!(
        hung.join().unwrap(),
        "back from the driver, the thread ends"
    );
    // the next step starts clean, and 0 never gives a thread up
    open(0);
    assert!(!pn_prep_gone_any() && pn_prep_skip(0x8616));
    // a thread that leaves its program before it is checked is not given up, however long it took
    open(1);
    pn_prep_slot(2, 0x3);
    std::thread::sleep(Duration::from_millis(10));
    pn_prep_slot(2, 0);
    assert!(!pn_prep_gone(2) && !pn_prep_skip(0x3));
    open(0);
    pn_prep_slot(0, 0x2);
    std::thread::sleep(Duration::from_millis(20));
    assert!(!pn_prep_gone(0));
    pn_prep_slot(0, 0);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_threads_are_capped_by_memory_unless_set() {
    assert_eq!(pn_prep_threads(4, false, 2048, 8), 1);
    assert_eq!(pn_prep_threads(4, false, 4095, 8), 1);
    assert_eq!(pn_prep_threads(4, false, 4096, 8), 2);
    assert_eq!(pn_prep_threads(4, false, 8191, 8), 2);
    assert_eq!(pn_prep_threads(4, false, 8192, 8), 3);
    assert_eq!(pn_prep_threads(4, false, 6000, 8), 2);
    assert_eq!(pn_prep_threads(4, false, 12000, 8), 3);
    assert_eq!(pn_prep_threads(4, false, 0, 8), 3, "memory unknown");
    assert_eq!(pn_prep_threads(1, false, 12000, 8), 1);
    assert_eq!(pn_prep_threads(6, true, 2048, 8), 6, "set: not capped");
    assert_eq!(pn_prep_threads(12, true, 2048, 8), 8);
    assert_eq!(pn_prep_threads(0, true, 2048, 8), 1);
}

#[test]
fn disabling_or_failing_to_open_a_cache_detaches_the_previous_guard() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("pn-prep-switch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let base = dir.join("a");
    let base = base.to_str().unwrap();
    let slots = dir.join("a.inflight");
    std::fs::write(&slots, inflight(MAGIC, &[(0, 77)])).unwrap();
    pn_prep_open(base, true, 0);
    assert!(pn_prep_skip(77));
    pn_prep_open(base, false, 0);
    assert!(!pn_prep_skip(77));
    pn_prep_slot(0, 88);
    assert_eq!(std::fs::read(&slots).unwrap(), inflight(MAGIC, &[]));

    pn_prep_open(base, true, 0);
    assert!(pn_prep_skip(77));
    assert!(!pn_prep_skip(88));
    let missing = dir.join("absent").join("b");
    pn_prep_open(missing.to_str().unwrap(), true, 0);
    assert!(!pn_prep_skip(77));
    pn_prep_slot(1, 99);
    assert_eq!(std::fs::read(&slots).unwrap(), inflight(MAGIC, &[]));
    pn_prep_slot(1, 0);
    pn_prep_open(base, false, 0);
    std::fs::remove_dir_all(dir).unwrap();
}
