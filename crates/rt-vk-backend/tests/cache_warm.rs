// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A start whose pipelines are all in the cache file: its save leaves the file alone and only brings the stamp up to date;
//! the first new pipeline is written as before. (One cache a process: the other saves are in tests/cache.rs.)
use rt_vk_backend::pipeline::cache::*;
use std::ffi::{CString, c_int, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::time::SystemTime;

static MADE: AtomicU64 = AtomicU64::new(0);
static CLOCK: AtomicU64 = AtomicU64::new(1);
/// What the driver's cache holds.
static HELD: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// `VkPipelineCacheCreateInfo`
#[repr(C)]
struct Info {
    kind: c_int,
    next: *const c_void,
    flags: u32,
    size: usize,
    data: *const u8,
}

unsafe extern "C" fn create(
    _: *mut c_void,
    info: *const Info,
    _: *const c_void,
    out: *mut u64,
) -> c_int {
    unsafe {
        let i = &*info;
        if i.size > 0 {
            *HELD.lock().unwrap() = std::slice::from_raw_parts(i.data, i.size).to_vec();
        }
        *out = 7;
    }
    0
}
unsafe extern "C" fn data(_: *mut c_void, _: u64, n: *mut usize, out: *mut u8) -> c_int {
    let held = HELD.lock().unwrap();
    unsafe {
        if !out.is_null() {
            out.copy_from_nonoverlapping(held.as_ptr(), held.len());
        }
        *n = held.len();
    }
    0
}
extern "C" fn library() -> u64 {
    0x1234
}
extern "C" fn clock() -> u64 {
    CLOCK.fetch_add(100_000_000_000, SeqCst)
}

#[test]
fn a_start_that_adds_nothing_leaves_the_file() {
    let dir = std::env::temp_dir().join(format!("pipeline-cache-warm-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("own.bin");
    // of this driver: 32 bytes of header, version one, vendor, device and UUID 0; and what an earlier run made
    let mut before = vec![0; 32];
    (before[0], before[4]) = (32, 1);
    before.extend([0xab; 5]);
    std::fs::write(&path, &before).unwrap();
    // this library's, by a host that listed no shaders yet
    let stamp = dir.join("own.bin.lib");
    std::fs::write(&stamp, "0000000000001234\n").unwrap();
    let old = SystemTime::UNIX_EPOCH;
    let made_old = |p| {
        let f = std::fs::File::options().write(true).open(p).unwrap();
        f.set_modified(old).unwrap();
    };
    let is_old = |p| std::fs::metadata(p).unwrap().modified().unwrap() == old;
    made_old(&path);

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
        list_keep: None,
        now: Some(clock),
        thread: None,
    };
    let mut read = 0;
    unsafe {
        pn_vkb_cache_open(&host);
        assert_eq!((pn_vkb_cache_read(&mut read), read), (7, before.len()));
    }
    // pipelines made, all of them from the cache
    MADE.store(3, SeqCst);
    pn_vkb_cache_save(1, 20, 150);
    assert!(is_old(&path), "written though nothing is new");
    let text = std::fs::read_to_string(&stamp).unwrap();
    assert!(text.starts_with("0000000000001234\nkeep 1 "), "{text}");
    made_old(&stamp);
    MADE.store(4, SeqCst);
    pn_vkb_cache_save(1, 20, 150);
    assert!(is_old(&path) && is_old(&stamp));
    // a new one
    HELD.lock().unwrap().push(0xcd);
    MADE.store(5, SeqCst);
    pn_vkb_cache_save(1, 20, 150);
    assert_eq!(std::fs::read(&path).unwrap(), *HELD.lock().unwrap());
    assert!(!is_old(&path) && std::fs::read(&path).unwrap().len() == before.len() + 1);
    std::fs::remove_dir_all(dir).unwrap();
}
