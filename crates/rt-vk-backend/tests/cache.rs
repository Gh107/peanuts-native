// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The pipeline cache's saves while pipelines are made and several threads ask for one: one save at a time, each file
//! whole, and the last one holds everything. What is asked for while a large one is written waits, and is not forgotten. (What is written and when: tests/c_pipeline.)
use rt_vk_backend::pipeline::cache::*;
use std::ffi::{CString, c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

static MADE: AtomicU64 = AtomicU64::new(0);
static CLOCK: AtomicU64 = AtomicU64::new(1);
static SAVING: AtomicBool = AtomicBool::new(false);
static SAVES: AtomicUsize = AtomicUsize::new(0);
static THREADS: AtomicUsize = AtomicUsize::new(0);
/// Bytes of the driver's cache beside those per pipeline.
static MORE: AtomicUsize = AtomicUsize::new(0);
/// The driver takes its time while this is set, and whether a save waits for it.
static HOLD: AtomicBool = AtomicBool::new(false);
static HELD: AtomicBool = AtomicBool::new(false);

/// `vkCreatePipelineCache`, `vkGetPipelineCacheData`: 32 bytes and one per pipeline, which grows between two calls.
unsafe extern "C" fn create(
    _: *mut c_void,
    _: *const c_void,
    _: *const c_void,
    out: *mut u64,
) -> c_int {
    unsafe { *out = 7 };
    0
}
unsafe extern "C" fn data(_: *mut c_void, cache: u64, n: *mut usize, out: *mut u8) -> c_int {
    assert_eq!(cache, 7);
    while HOLD.load(SeqCst) {
        HELD.store(true, SeqCst);
        std::thread::sleep(Duration::from_millis(1));
    }
    let now = 32 + MORE.load(SeqCst) + MADE.load(SeqCst) as usize;
    unsafe {
        if out.is_null() {
            *n = now;
            return 0;
        }
        if *n < now {
            return 5;
        }
        out.write_bytes(0xab, now);
        *n = now;
    }
    0
}
extern "C" fn library() -> u64 {
    0x1234
}
/// Asked for once in each save, after the cache is written.
extern "C" fn list_keep() -> u32 {
    assert!(!SAVING.swap(true, SeqCst), "two saves at once");
    std::thread::sleep(Duration::from_millis(1));
    SAVING.store(false, SeqCst);
    SAVES.fetch_add(1, SeqCst);
    16384
}
extern "C" fn clock() -> u64 {
    CLOCK.load(SeqCst)
}
extern "C" fn thread(_: *const c_char) {
    THREADS.fetch_add(1, SeqCst);
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let t = Instant::now();
    while !done() {
        assert!(t.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn saves_from_many_threads_are_one_at_a_time_and_whole() {
    let dir = std::env::temp_dir().join(format!("pipeline-cache-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("own.bin");
    let file = CString::new(path.to_str().unwrap()).unwrap();
    let host = PnVkbCacheHost {
        device: std::ptr::null_mut(),
        create: create as *mut c_void,
        data: data as *mut c_void,
        merge: std::ptr::null_mut(),
        destroy: std::ptr::null_mut(),
        vendor: 0,
        device_id: 0,
        uuid: [0; 16],
        file: file.as_ptr(),
        folder: std::ptr::null(),
        driver: std::ptr::null(),
        generation: std::ptr::null(),
        off: false,
        guest_fp: false,
        keep: 50,
        made: MADE.as_ptr(),
        library: Some(library),
        list_keep: Some(list_keep),
        now: Some(clock),
        thread: Some(thread),
    };
    let mut read = 1;
    unsafe {
        pn_vkb_cache_open(&host);
        assert_eq!((pn_vkb_cache_read(&mut read), read), (7, 0));
    }
    pn_vkb_cache_start();
    // nothing was made: nothing is saved, however late it is
    CLOCK.store(100_000_000_000, SeqCst);
    pn_vkb_cache_save(0, 20, 150);
    assert_eq!(SAVES.load(SeqCst), 0);
    // on the saving thread, and not again before its time
    MADE.store(5, SeqCst);
    pn_vkb_cache_save(0, 20, 150);
    until("the thread saves", || SAVES.load(SeqCst) == 1);
    assert_eq!(std::fs::read(&path).unwrap(), [0xab; 37]);
    MADE.store(6, SeqCst);
    pn_vkb_cache_save(0, 20, 150);
    wait_saver_idle_for_test();
    assert_eq!((SAVES.load(SeqCst), THREADS.load(SeqCst)), (1, 1));

    std::thread::scope(|s| {
        for t in 0..4 {
            let path = &path;
            s.spawn(move || {
                for _ in 0..50 {
                    MADE.fetch_add(1, SeqCst);
                    CLOCK.fetch_add(4_000_000_000, SeqCst);
                    pn_vkb_cache_save(if t == 0 { 1 } else { 2 }, 20, 150);
                    let whole = std::fs::read(path).unwrap();
                    assert!(whole.len() >= 37 && whole.iter().all(|b| *b == 0xab));
                }
            });
        }
    });
    pn_vkb_cache_save(1, 20, 150);
    assert_eq!(std::fs::read(&path).unwrap().len(), 32 + 206);
    let stamp = std::fs::read_to_string(dir.join("own.bin.lib")).unwrap();
    assert!(stamp.starts_with("0000000000001234\n"), "{stamp}");
    a_slow_pipeline_made_during_a_large_save_is_saved_after_the_gap(&path);
    std::fs::remove_dir_all(dir).unwrap();
}

/// (Of the test above: a process has one cache.)
fn a_slow_pipeline_made_during_a_large_save_is_saved_after_the_gap(path: &std::path::Path) {
    let made = |seconds: u64| {
        MADE.fetch_add(1, SeqCst);
        CLOCK.fetch_add(seconds * 1_000_000_000, SeqCst);
    };
    let settled = wait_saver_idle_for_test;
    // over 32 MB: with few new pipelines the next save is 150 s away
    MORE.store(33 << 20, SeqCst);
    let before = SAVES.load(SeqCst);
    let saves = || SAVES.load(SeqCst) - before;
    HOLD.store(true, SeqCst);
    made(200);
    pn_vkb_cache_save(0, 20, 150);
    until("the thread is at its save", || HELD.load(SeqCst));
    // asked for meanwhile: not written right after it
    made(50);
    pn_vkb_cache_save(2, 20, 150);
    HOLD.store(false, SeqCst);
    until("the large save", || saves() == 1);
    let gap1 = settled();
    assert_eq!(saves(), 1, "a second save right after the first");
    // but remembered: the next one who asks has it made as soon as the gap after the 33 MB write expires
    let step1 = 50u64.max(gap1.saturating_sub(50));
    CLOCK.fetch_add(step1 * 1_000_000_000, SeqCst);
    pn_vkb_cache_save(0, 20, 150);
    until("the slow pipeline's save", || saves() == 2);
    let size = std::fs::metadata(path).unwrap().len();
    assert_eq!(size, 32 + (33 << 20) + MADE.load(SeqCst));
    let gap2 = settled();
    // and once: a pipeline that was not slow waits its 150 s (or gap2 if longer on slow storage)
    made(100);
    pn_vkb_cache_save(0, 20, 150);
    assert_eq!(settled(), gap2);
    assert_eq!(saves(), 2);
    if gap2 > 100 {
        // slow storage produced a gap > 100 s: verify the slow pipeline still waits for it, then runs
        pn_vkb_cache_save(2, 20, 150);
        assert_eq!(settled(), gap2);
        assert_eq!(saves(), 2);
        CLOCK.fetch_add((gap2 - 100) * 1_000_000_000, SeqCst);
    }
    pn_vkb_cache_save(2, 20, 150);
    until("the next slow pipeline's save", || saves() == 3);
    let gap3 = settled();
    // one that waits brings the next save forward, and never puts it off: every second stays every second
    MORE.store(0, SeqCst);
    made(200u64.max(gap3));
    until("a small save, which leaves no gap", || {
        pn_vkb_cache_save(0, 20, 150);
        saves() == 4
    });
    let _ = settled();
    made(1);
    pn_vkb_cache_save(2, 1, 150);
    let _ = settled();
    assert_eq!(saves(), 4);
    CLOCK.fetch_add(1_000_000_000, SeqCst);
    until("the save of every second", || {
        pn_vkb_cache_save(0, 1, 150);
        saves() == 5
    });
}
