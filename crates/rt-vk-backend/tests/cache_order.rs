// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A driver that gives its cache's entries back in another order (Turnip): the file is left alone as long as the driver
//! found every pipeline in the cache, and written after the first that it did not, or did not say so of.
use rt_vk_backend::pipeline::{
    cache::*,
    compile::pn_compile_lock_install,
    vk::{Compute, Fed, Feedback, Graphics},
};
use std::ffi::{CString, c_int, c_void};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering::SeqCst};

const COMPILE_REQUIRED: c_int = 1_000_297_000;
const ENTRY: usize = 700;
static MADE: AtomicU64 = AtomicU64::new(0);
static CLOCK: AtomicU64 = AtomicU64::new(1);
/// The entries of the driver's cache after its header.
static HELD: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
/// What the driver answers to the next pipeline, and says of it: 1 valid, 2 the cache had it.
static ANSWER: AtomicI32 = AtomicI32::new(0);
static SAYS: AtomicU32 = AtomicU32::new(3);

/// `VkPipelineCacheCreateInfo`
#[repr(C)]
struct Info {
    kind: c_int,
    next: *const c_void,
    flags: u32,
    size: usize,
    data: *const u8,
}

fn header() -> Vec<u8> {
    let mut h = vec![0; 32];
    (h[0], h[4]) = (32, 1);
    h
}
unsafe extern "C" fn new_cache(
    _: *mut c_void,
    info: *const Info,
    _: *const c_void,
    out: *mut u64,
) -> c_int {
    unsafe {
        let all = std::slice::from_raw_parts((*info).data, (*info).size);
        let mut held = HELD.lock().unwrap();
        *held = all[32..].chunks(ENTRY).map(<[u8]>::to_vec).collect();
        held.reverse();
        *out = 7;
    }
    0
}
unsafe extern "C" fn data(_: *mut c_void, _: u64, n: *mut usize, out: *mut u8) -> c_int {
    let all = [header(), HELD.lock().unwrap().concat()].concat();
    unsafe {
        if !out.is_null() {
            out.copy_from_nonoverlapping(all.as_ptr(), all.len());
        }
        *n = all.len();
    }
    0
}
unsafe extern "C" fn make(
    _: *mut c_void,
    _: u64,
    _: u32,
    info: *const c_void,
    _: *const c_void,
    out: *mut u64,
) -> c_int {
    // both create infos start with their type and chain
    let next = unsafe { *info.cast::<*const c_void>().add(1) };
    if let Some(f) = unsafe { next.cast::<Feedback>().as_ref() } {
        assert_eq!((f.s_type, f.count), (1_000_192_000, 1));
        unsafe { (*f.all).flags = SAYS.load(SeqCst) };
    }
    unsafe { *out = 9 };
    ANSWER.load(SeqCst)
}
type Make =
    unsafe extern "C" fn(*mut c_void, u64, u32, *const c_void, *const c_void, *mut u64) -> c_int;
extern "C" fn library() -> u64 {
    0x1234
}
extern "C" fn clock() -> u64 {
    CLOCK.fetch_add(100_000_000_000, SeqCst)
}

/// A run that ends as `case` says.
fn run(case: &str) {
    let dir = std::env::temp_dir().join(format!("pipeline-cache-order-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("own.bin");
    let before = [header(), vec![1; ENTRY], vec![2; ENTRY]].concat();
    std::fs::write(&path, &before).unwrap();
    std::fs::write(dir.join("own.bin.lib"), "0000000000001234\n").unwrap();

    let (mut graphics, mut compute) = (make as Make as *mut c_void, make as Make as *mut c_void);
    let mut none = [null_mut(); 3];
    let [a, b, c] = &mut none;
    unsafe { pn_compile_lock_install(false, &mut graphics, &mut compute, a, b, c) };
    let call = |f: *mut c_void, cache: u64, info: *const c_void| {
        let mut p = 0;
        let f = unsafe { std::mem::transmute::<*mut c_void, Make>(f) };
        let r = unsafe { f(null_mut(), cache, 1, info, null(), &mut p) };
        MADE.fetch_add(1, SeqCst);
        r
    };
    let draw = Graphics {
        stage_count: 1,
        ..Graphics::default()
    };
    let draw = |cache| call(graphics, cache, (&raw const draw).cast());

    let file = CString::new(path.to_str().unwrap()).unwrap();
    let host = PnVkbCacheHost {
        device: null_mut(),
        create: new_cache as *mut c_void,
        data: data as *mut c_void,
        merge: null_mut(),
        destroy: null_mut(),
        vendor: 0,
        device_id: 0,
        uuid: [0; 16],
        file: file.as_ptr(),
        folder: null(),
        driver: null(),
        generation: null(),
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
    let left = || {
        pn_vkb_cache_save(1, 20, 150);
        std::fs::read(&path).unwrap() == before
    };

    // all in the cache, also one whose maker asks the driver itself, and a compute one
    assert_eq!(draw(7), 0);
    if case == "gone" {
        std::fs::remove_file(&path).unwrap(); // by somebody else, since it was read
        assert!(!left(), "the file is gone and was not written");
        return std::fs::remove_dir_all(dir).unwrap();
    }
    let (mut fed, mut stage) = (Fed::default(), Fed::default());
    let theirs = Feedback {
        all: &mut fed,
        count: 1,
        stages: &mut stage,
        ..Feedback::default()
    };
    let dispatch = Compute {
        next: (&raw const theirs).cast(),
        ..Compute::default()
    };
    assert_eq!(call(compute, 7, (&raw const dispatch).cast()), 0);
    let plain = Compute::default();
    assert_eq!(call(compute, 7, (&raw const plain).cast()), 0);
    assert_eq!(fed.flags, 3);
    assert!(left(), "written though nothing is new");
    // the cache was only asked and has it not; a new one in no cache or in another
    SAYS.store(1, SeqCst);
    ANSWER.store(COMPILE_REQUIRED, SeqCst);
    assert_eq!(draw(7), COMPILE_REQUIRED);
    ANSWER.store(0, SeqCst);
    assert_eq!((draw(0), draw(8)), (0, 0));
    assert!(left(), "written though nothing is new in it");

    let grow = |n: usize| HELD.lock().unwrap().extend(vec![vec![3; ENTRY]; n]);
    match case {
        "new" => _ = (grow(1), draw(7)),
        "silent" => {
            SAYS.store(0, SeqCst);
            _ = (grow(1), draw(7));
        }
        "failed" => {
            ANSWER.store(-13, SeqCst);
            _ = (grow(1), draw(7));
        }
        // it says the cache had it, and the cache has grown by more than the padding
        "larger" => {
            SAYS.store(3, SeqCst);
            _ = (grow(2), draw(7));
        }
        _ => unreachable!(),
    }
    assert!(!left(), "{case}: not written");
    let mut now = 0;
    unsafe { data(null_mut(), 7, &mut now, null_mut()) };
    assert_eq!(std::fs::read(&path).unwrap().len(), now);
    std::fs::remove_dir_all(dir).unwrap();
}

/// One cache a process, so each case is one of its own.
#[test]
fn the_file_is_left_until_something_is_new() {
    if let Ok(case) = std::env::var("CACHE_ORDER") {
        return run(&case);
    }
    for case in ["new", "silent", "failed", "larger", "gone"] {
        let own = std::env::current_exe().unwrap();
        let r = Command::new(own).env("CACHE_ORDER", case).output().unwrap();
        assert!(
            r.status.success(),
            "{case}: {}{}",
            String::from_utf8_lossy(&r.stdout),
            String::from_utf8_lossy(&r.stderr)
        );
    }
}
