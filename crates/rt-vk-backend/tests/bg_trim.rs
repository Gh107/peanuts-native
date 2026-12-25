// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Background GPU image trim: skip predicates, working-set bypass, immediate retirement
// against the completed fence, resume re-registration, lock/idle guards, and DM_VK_BG_TRIM=0.
use rt_config::PnLiveControls;
use rt_ir::objects::PnNvnTexture;
use rt_texture::image::PnTexImg;
use rt_texture::live_images::pn_tex_live_add;
use rt_texture::serial_map::pn_tex_map_put;
use rt_vk_backend::texture::*;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::{MaybeUninit, size_of};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering::Relaxed};

unsafe extern "C" fn nothing() -> u64 {
    0
}

fn all_nothing<T>() -> T {
    let mut t = MaybeUninit::<T>::uninit();
    let words = t.as_mut_ptr().cast::<unsafe extern "C" fn() -> u64>();
    for i in 0..size_of::<T>() / size_of::<usize>() {
        // SAFETY: within `t`.
        unsafe { words.add(i).write(nothing) };
    }
    // SAFETY: every word initialized to a valid fn pointer.
    unsafe { t.assume_init() }
}

static FRAME: AtomicU64 = AtomicU64::new(0);
static DONE: AtomicU64 = AtomicU64::new(0);
static RETIRE_FENCE: AtomicU64 = AtomicU64::new(0);
static QUEUE_IDLE_OK: AtomicI32 = AtomicI32::new(1);
static QUEUE_IDLE_CALLS: AtomicU64 = AtomicU64::new(0);
static TRY_LOCK_OK: AtomicI32 = AtomicI32::new(1);
static UNLOCK_CALLS: AtomicU64 = AtomicU64::new(0);
static TRIM_BLOCKS_ARG: AtomicI32 = AtomicI32::new(-1);
static TRIM_BLOCKS_CALLS: AtomicU64 = AtomicU64::new(0);
static MOVIE: AtomicI32 = AtomicI32::new(0);
static POOLS_GONE: AtomicU64 = AtomicU64::new(0);
static POOL_LIVE: AtomicU64 = AtomicU64::new(1);
static RETIRED: Mutex<Vec<(u64, usize)>> = Mutex::new(Vec::new());
static LOGS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static INITIALIZED: AtomicBool = AtomicBool::new(false);
static LIVE: Mutex<Option<&'static PnLiveControls>> = Mutex::new(None);

unsafe extern "C" fn frame() -> u64 {
    FRAME.load(Relaxed)
}

unsafe extern "C" fn done() -> u64 {
    DONE.load(Relaxed)
}

unsafe extern "C" fn retire_fence() -> u64 {
    RETIRE_FENCE.load(Relaxed)
}

unsafe extern "C" fn queue_idle() -> c_int {
    QUEUE_IDLE_CALLS.fetch_add(1, Relaxed);
    QUEUE_IDLE_OK.load(Relaxed)
}

unsafe extern "C" fn try_lock() -> c_int {
    TRY_LOCK_OK.load(Relaxed)
}

unsafe extern "C" fn lock(on: c_int) {
    if on == 0 {
        UNLOCK_CALLS.fetch_add(1, Relaxed);
    }
}

unsafe extern "C" fn trim_blocks(drop_all_empty: c_int) {
    TRIM_BLOCKS_ARG.store(drop_all_empty, Relaxed);
    TRIM_BLOCKS_CALLS.fetch_add(1, Relaxed);
}

unsafe extern "C" fn movie() -> c_int {
    MOVIE.load(Relaxed)
}

unsafe extern "C" fn pools_gone() -> u64 {
    POOLS_GONE.load(Relaxed)
}

unsafe extern "C" fn pool_live(_pool: *const c_void, _a: *mut u32, _b: *mut c_int) -> u64 {
    POOL_LIVE.load(Relaxed)
}

unsafe extern "C" fn after(
    fence: u64,
    _cb: Option<unsafe extern "C" fn(*mut c_void)>,
    arg: *mut c_void,
) {
    RETIRED.lock().unwrap().push((fence, arg.addr()));
}

unsafe extern "C" fn log(line: *const c_char) {
    // SAFETY: NUL-terminated string from `Tex::log`.
    let text = unsafe { CStr::from_ptr(line) }
        .to_string_lossy()
        .into_owned();
    LOGS.lock().unwrap().push(text);
}

fn setup() -> &'static PnLiveControls {
    if !INITIALIZED.swap(true, Relaxed) {
        let mut host: PnVkbTexHost = all_nothing();
        static SEGMENTS: AtomicU64 = AtomicU64::new(0);
        host.segments = SEGMENTS.as_ptr().cast();
        host.frame = frame;
        host.after = after;
        host.retire_fence = retire_fence;
        host.queue_idle = queue_idle;
        host.log = log;
        host.images.fence_last = retire_fence;
        host.images.pools_gone = pools_gone;
        host.images.pool_live = pool_live;
        host.write_back.lock = lock;
        host.lifetime.done = done;
        host.limit.movie = movie;
        host.limit.try_lock = Some(try_lock);
        host.limit.trim_blocks = Some(trim_blocks);
        // SAFETY: zeroed device struct with valid live pointer and stub Vulkan fns.
        let mut dev: PnVkbTexDevice = unsafe { std::mem::zeroed() };
        let live: &'static PnLiveControls = Box::leak(Box::default());
        dev.live = live;
        dev.fns = all_nothing();
        // SAFETY: complete host and device structs.
        unsafe { assert!(pn_vkb_tex_init(&host, &dev)) };
        *LIVE.lock().unwrap() = Some(live);
    }
    let live = LIVE.lock().unwrap().unwrap();
    live.bg_trim.store(true, Relaxed);
    FRAME.store(500, Relaxed);
    DONE.store(100, Relaxed);
    RETIRE_FENCE.store(999, Relaxed);
    QUEUE_IDLE_OK.store(1, Relaxed);
    QUEUE_IDLE_CALLS.store(0, Relaxed);
    TRY_LOCK_OK.store(1, Relaxed);
    UNLOCK_CALLS.store(0, Relaxed);
    TRIM_BLOCKS_ARG.store(-1, Relaxed);
    TRIM_BLOCKS_CALLS.store(0, Relaxed);
    MOVIE.store(0, Relaxed);
    POOLS_GONE.store(0, Relaxed);
    POOL_LIVE.store(1, Relaxed);
    RETIRED.lock().unwrap().clear();
    LOGS.lock().unwrap().clear();
    // Drain any queued pool-again IDs.
    let mut id = 0u32;
    while unsafe { pn_vkb_pool_next(&mut id) } {}
    // Clear any leftover live images from a previous test.
    unsafe {
        let c = &raw mut pn_vkb_tex_cache;
        (*c).live.n = 0;
        (*c).bytes = 0;
        (*c).retiring.store(0, Relaxed);
        (*c).recorded.store(999, Relaxed);
    }
    pn_vkb_tex_bg_set(0);
    live
}

fn add_image(
    serial: u64,
    addr: usize,
    bytes: u64,
    edit: impl FnOnce(&mut PnTexImg),
) -> *mut PnTexImg {
    // SAFETY: all-zero is a valid default `PnTexImg`.
    let im: &mut PnTexImg = Box::leak(Box::new(unsafe { std::mem::zeroed() }));
    im.serial = serial;
    im.mem = std::ptr::without_provenance(addr);
    im.refs = 1;
    im.inited = 1;
    im.from_mem = 1;
    im.last_frame = 500; // same as current frame: tests keep_ws bypass
    im.last_fence = 100; // retired as of DONE = 100
    im.bytes = bytes;
    edit(im);
    let ptr: *mut PnTexImg = im;
    // SAFETY: single-threaded test setup.
    unsafe {
        assert!(pn_tex_live_add(&raw mut pn_vkb_tex_cache.live, ptr, im.mem));
        pn_tex_map_put(&raw mut pn_vkb_tex_cache.images, serial, ptr);
        pn_vkb_tex_cache.bytes += im.bytes;
    }
    ptr
}

fn register_id(id: c_int, serial: u64) {
    // SAFETY: all-zero `PnNvnTexture` with serial set.
    let mut tex: PnNvnTexture = unsafe { std::mem::zeroed() };
    tex.serial = serial;
    unsafe { assert!(pn_vkb_reg_set(id, &tex, std::ptr::null(), false, 1)) };
}

fn live_ptrs() -> Vec<*mut PnTexImg> {
    // SAFETY: single-threaded test inspection.
    let cache = &raw const pn_vkb_tex_cache;
    unsafe { (*cache).live().to_vec() }
}

#[test]
fn bg_trim_predicates_and_integration() {
    let live = setup();

    // --- 1. Pure predicate checks ---
    let make_base = |edit: fn(&mut PnTexImg)| {
        let mut im: PnTexImg = unsafe { std::mem::zeroed() };
        im.mem = std::ptr::without_provenance(0x1000);
        im.last_frame = 500;
        im.last_fence = 100;
        edit(&mut im);
        im
    };
    let base = make_base(|_| {});
    assert!(bg_trim_can_evict(&base, false, false, 100));
    assert!(bg_trim_can_evict(&base, false, true, 100)); // non-video stays eligible during movie
    assert!(!bg_trim_can_evict(&base, true, false, 100)); // pool_gone
    assert!(!bg_trim_can_evict(&base, false, false, 99)); // in-flight (last_fence > done)

    assert!(!bg_trim_can_evict(
        &make_base(|i| i.gpu_owned = 1),
        false,
        false,
        100
    ));
    assert!(!bg_trim_can_evict(
        &make_base(|i| i.holds = 1),
        false,
        false,
        100
    ));
    assert!(!bg_trim_can_evict(
        &make_base(|i| i.rw_pend = 1),
        false,
        false,
        100
    ));
    assert!(!bg_trim_can_evict(
        &make_base(|i| i.cpu_dirty = 1),
        false,
        false,
        100
    ));
    assert!(!bg_trim_can_evict(
        &make_base(|i| i.nkids = 1),
        false,
        false,
        100
    ));
    assert!(!bg_trim_can_evict(
        &make_base(|i| i.par = std::ptr::without_provenance_mut(0x2000)),
        false,
        false,
        100
    ));
    assert!(!bg_trim_can_evict(
        &make_base(|i| i.linger = 1),
        false,
        false,
        100
    ));
    assert!(!bg_trim_can_evict(
        &make_base(|i| i.gl_ahb = 1),
        false,
        false,
        100
    ));
    assert!(!bg_trim_can_evict(
        &make_base(|i| i.wb_pending = 1),
        false,
        false,
        100
    ));
    assert!(!bg_trim_can_evict(
        &make_base(|i| i.mem = std::ptr::null()),
        false,
        false,
        100
    ));
    let video_im = make_base(|i| i.is_video = 1);
    assert!(!bg_trim_can_evict(&video_im, false, true, 100)); // active video skipped
    assert!(bg_trim_can_evict(&video_im, false, false, 100)); // inactive video evicted

    assert!(!should_trim_for_level(0));
    assert!(!should_trim_for_level(15)); // TRIM_MEMORY_RUNNING_CRITICAL
    assert!(should_trim_for_level(PN_VKB_TRIM_UI_HIDDEN));
    assert!(should_trim_for_level(PN_VKB_TRIM_BACKGROUND));

    // --- 2. End-to-end cache eviction, skip predicates, keep_ws bypass, immediate retire, re-register ---
    MOVIE.store(1, Relaxed);
    let keep_pool_gone = add_image(1, 0x1000, 2 << 20, |i| i.pdead = 1);
    let keep_gpu_owned = add_image(2, 0x2000, 2 << 20, |i| i.gpu_owned = 1);
    let keep_holds = add_image(3, 0x3000, 2 << 20, |i| i.holds = 1);
    let keep_rw_pend = add_image(4, 0x4000, 2 << 20, |i| i.rw_pend = 1);
    let keep_cpu_dirty = add_image(5, 0x5000, 2 << 20, |i| i.cpu_dirty = 1);
    let keep_nkids = add_image(6, 0x6000, 2 << 20, |i| i.nkids = 1);
    let keep_video = add_image(7, 0x7000, 2 << 20, |i| i.is_video = 1);
    let keep_inflight = add_image(8, 0x8000, 2 << 20, |i| i.last_fence = 101);
    let evict_ws = add_image(9, 0x9000, 4 << 20, |i| {
        i.last_frame = 500; // current frame: proves keep_ws is bypassed
        i.last_fence = 100;
    });
    let evict_old = add_image(10, 0xA000, 6 << 20, |i| {
        i.last_frame = 10;
        i.last_fence = 50;
    });
    register_id(42, 9);
    register_id(77, 10);

    // Foreground / non-qualifying trim level: no-op
    let s = pn_vkb_tex_bg_trim(PN_VKB_TRIM_UI_HIDDEN);
    assert_eq!(s.evicted, 0);
    assert_eq!(QUEUE_IDLE_CALLS.load(Relaxed), 0);

    // In background, foreground level 15: no-op
    pn_vkb_tex_bg_set(1);
    let s = pn_vkb_tex_bg_trim(15);
    assert_eq!(s.evicted, 0);
    assert_eq!(QUEUE_IDLE_CALLS.load(Relaxed), 0);

    // DM_VK_BG_TRIM=0: complete bypass, queue_idle not called
    live.bg_trim.store(false, Relaxed);
    let s = pn_vkb_tex_bg_trim(PN_VKB_TRIM_UI_HIDDEN);
    assert_eq!(s.evicted, 0);
    assert_eq!(QUEUE_IDLE_CALLS.load(Relaxed), 0);
    live.bg_trim.store(true, Relaxed);

    // GPU not idle: safely skipped
    QUEUE_IDLE_OK.store(0, Relaxed);
    let s = pn_vkb_tex_bg_trim(PN_VKB_TRIM_UI_HIDDEN);
    assert_eq!(s.evicted, 0);
    assert_eq!(UNLOCK_CALLS.load(Relaxed), 0);
    QUEUE_IDLE_OK.store(1, Relaxed);

    // Lock busy: safely skipped without unlocking
    TRY_LOCK_OK.store(0, Relaxed);
    let s = pn_vkb_tex_bg_trim(PN_VKB_TRIM_UI_HIDDEN);
    assert_eq!(s.evicted, 0);
    assert_eq!(UNLOCK_CALLS.load(Relaxed), 0);
    TRY_LOCK_OK.store(1, Relaxed);

    // Real background trim: evicts only `evict_ws` and `evict_old` (10 MiB total)
    let s = pn_vkb_tex_bg_trim(PN_VKB_TRIM_UI_HIDDEN);
    assert_eq!(s.evicted, 2);
    assert_eq!(s.freed_bytes, 10 << 20);
    assert_eq!(s.reregistered, 2);
    assert_eq!(UNLOCK_CALLS.load(Relaxed), 1);
    assert_eq!(TRIM_BLOCKS_CALLS.load(Relaxed), 1);
    assert_eq!(TRIM_BLOCKS_ARG.load(Relaxed), 1);

    let live_now = live_ptrs();
    for kept in [
        keep_pool_gone,
        keep_gpu_owned,
        keep_holds,
        keep_rw_pend,
        keep_cpu_dirty,
        keep_nkids,
        keep_video,
        keep_inflight,
    ] {
        assert!(live_now.contains(&kept));
    }
    assert!(!live_now.contains(&evict_ws));
    assert!(!live_now.contains(&evict_old));

    // Retired immediately against DONE (100), NOT RETIRE_FENCE / recorded (999)!
    let retired = RETIRED.lock().unwrap().clone();
    assert_eq!(retired.len(), 2);
    for (fence, ptr) in &retired {
        assert_eq!(*fence, 100);
        assert!(*ptr == evict_ws.addr() || *ptr == evict_old.addr());
    }

    // Resume re-registration: both pool IDs 42 and 77 are queued for rewrite!
    let mut ids = Vec::new();
    let mut id = 0u32;
    while unsafe { pn_vkb_pool_next(&mut id) } {
        ids.push(id);
    }
    ids.sort_unstable();
    assert_eq!(ids, vec![42, 77]);

    // Single summary line logged with count and MiB freed.
    let logs = LOGS.lock().unwrap().clone();
    let summary = logs
        .iter()
        .find(|l| l.starts_with("background trim: evicted"))
        .expect("missing summary log line");
    assert!(summary.contains("2 images"), "summary: {summary}");
    assert!(summary.contains("10.0 MiB freed"), "summary: {summary}");
    assert!(
        summary.contains("2 pool slots re-marked"),
        "summary: {summary}"
    );

    // Second pass with no new evictable images does not call trim_blocks again.
    TRIM_BLOCKS_CALLS.store(0, Relaxed);
    let s2 = pn_vkb_tex_bg_trim(PN_VKB_TRIM_BACKGROUND);
    assert_eq!(s2.evicted, 0);
    assert_eq!(TRIM_BLOCKS_CALLS.load(Relaxed), 0);

    // Turning off movie flag makes the previously skipped video image evictable.
    MOVIE.store(0, Relaxed);
    let s3 = pn_vkb_tex_bg_trim(PN_VKB_TRIM_BACKGROUND);
    assert_eq!(s3.evicted, 1);
    assert_eq!(s3.freed_bytes, 2 << 20);
}
