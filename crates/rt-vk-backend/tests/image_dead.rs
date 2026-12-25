// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Where a game's default of DM_VK_IMG_DEAD is off, a drawn image that another one superseded goes only when memory is short
// or the images are over their limit, not over the device's budget for them. A device that makes nothing.
use rt_config::PnLiveControls;
use rt_gpu_hal::live::PnMemorySample;
use rt_ir::objects::PnNvnTexture;
use rt_texture::image::PnTexImg;
use rt_texture::live_images::{pn_tex_live_add, pn_tex_live_del};
use rt_texture::serial_map::{pn_tex_map_del, pn_tex_map_put};
use rt_texture::texown::{pn_tex_own_new, pn_tex_own_set};
use rt_vk_backend::texture::*;
use std::ffi::c_int;
use std::mem::{MaybeUninit, size_of};
use std::ptr::null;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, Once};

static TEST_LOCK: Mutex<()> = Mutex::new(());
static INIT: Once = Once::new();
static NEXT_BASE_FRAME: AtomicU64 = AtomicU64::new(1300);

unsafe extern "C" fn nothing() -> u64 {
    0
}

/// A struct whose function pointers all do nothing.
fn all_nothing<T>() -> T {
    let mut t = MaybeUninit::<T>::uninit();
    let words = t.as_mut_ptr().cast::<unsafe extern "C" fn() -> u64>();
    for i in 0..size_of::<T>() / size_of::<usize>() {
        // SAFETY: within `t`.
        unsafe { words.add(i).write(nothing) };
    }
    // SAFETY: a struct of pointers, each set.
    unsafe { t.assume_init() }
}

static FRAME: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" fn frame() -> u64 {
    FRAME.load(Relaxed)
}

unsafe extern "C" fn memory(_: bool) -> PnMemorySample {
    PnMemorySample {
        total: 8 << 30,
        available: 4 << 30,
        some: -1.0,
        full: -1.0,
    }
}

static CAP_BYTES: AtomicU64 = AtomicU64::new(768 << 20);

/// As on a phone with 8 GB and Arm's driver.
unsafe extern "C" fn cap(_: u64, _: c_int) -> u64 {
    CAP_BYTES.load(Relaxed)
}

static BUDGET_MB: AtomicU32 = AtomicU32::new(512);

unsafe extern "C" fn budget_mb() -> u32 {
    BUDGET_MB.load(Relaxed)
}

static AVAILABLE_MB: AtomicU32 = AtomicU32::new(2200);

unsafe extern "C" fn available_mb() -> u32 {
    AVAILABLE_MB.load(Relaxed)
}

unsafe extern "C" fn is_texture_gone(_object: usize, _serial: u64) -> c_int {
    0
}

fn setup(cap_bytes: u64, budget: u32, avail: u32) -> u64 {
    INIT.call_once(|| {
        let mut host: PnVkbTexHost = all_nothing();
        static SEGMENTS: AtomicU64 = AtomicU64::new(0);
        host.segments = SEGMENTS.as_ptr().cast();
        (host.frame, host.limit.memory, host.limit.cap) = (frame, memory, cap);
        (host.limit.budget_mb, host.limit.available_mb) = (budget_mb, available_mb);
        host.lifetime.is_texture = Some(is_texture_gone);
        // SAFETY: numbers, flags and null pointers. The driver does not say its memory budget.
        let mut dev: PnVkbTexDevice = unsafe { std::mem::zeroed() };
        let live: &PnLiveControls = Box::leak(Box::default());
        (dev.live, dev.fns) = (live, all_nothing());
        // SAFETY: complete, and copied.
        unsafe { assert!(pn_vkb_tex_init(&host, &dev)) };
    });
    // SAFETY: serialized by TEST_LOCK.
    unsafe {
        let cache = &raw mut pn_vkb_tex_cache;
        while let Some(&im) = (*cache).live().first() {
            (*cache).bytes = (*cache).bytes.saturating_sub((*im).bytes);
            assert!(pn_tex_live_del(&raw mut (*cache).live, im));
        }
        (*cache).retiring.store(0, Relaxed);
        (*cache).budget.limit = 0;
        (*cache).budget.sweep_at = 0;
        (*cache).budget.measured = 0;
        (*cache).budget.measured_ns = 0;
        (*cache).budget.dry = 0;
        (*cache).budget.state.pressed = false;
    }
    CAP_BYTES.store(cap_bytes, Relaxed);
    BUDGET_MB.store(budget, Relaxed);
    AVAILABLE_MB.store(avail, Relaxed);
    NEXT_BASE_FRAME.fetch_add(1000, Relaxed)
}

/// An image over the storage at `at`, last used in `used`.
fn image(at: usize, used: u64, mib: u64, drawn: bool) -> *mut PnTexImg {
    // SAFETY: integers and pointers: all zero is an image of nothing.
    let im: &mut PnTexImg = Box::leak(Box::new(unsafe { std::mem::zeroed() }));
    im.mem = std::ptr::without_provenance(at);
    (im.refs, im.inited, im.gpu_owned) = (1, 1, drawn.into());
    (im.last_frame, im.bytes) = (used, mib << 20);
    // SAFETY: the process's cache, on its only thread, and an image that stays.
    unsafe {
        assert!(pn_tex_live_add(&raw mut pn_vkb_tex_cache.live, im, im.mem));
        pn_vkb_tex_cache.bytes += im.bytes;
    }
    im
}

/// The game goes on using `im`.
fn used(im: *mut PnTexImg, frame: u64) {
    // SAFETY: an image that stays, on the only thread.
    unsafe { (*im).last_frame = frame };
}

/// A submission of `frame`, and whether each of `images` is still there. What goes waits for the GPU: its memory counts
/// until [`arrived`].
fn there_urgent<const N: usize>(frame: u64, urgent: bool, images: [*mut PnTexImg; N]) -> [bool; N] {
    FRAME.store(frame, Relaxed);
    // SAFETY: the only thread.
    let live = unsafe {
        pn_vkb_tex_prune(urgent);
        let cache = &raw const pn_vkb_tex_cache;
        (*cache).live().to_vec()
    };
    images.map(|im| live.contains(&im))
}

fn there<const N: usize>(frame: u64, images: [*mut PnTexImg; N]) -> [bool; N] {
    there_urgent(frame, false, images)
}

/// The GPU is done with everything that went.
fn arrived() {
    // SAFETY: an atomic.
    unsafe {
        let cache = &raw const pn_vkb_tex_cache;
        (*cache).retiring.store(0, Relaxed);
    }
}

#[test]
fn a_superseded_image_goes_when_memory_is_needed() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let base = setup(768 << 20, 512, 2200);
    let before = dead_evicted_totals();

    // 610 MiB: a target, the one that took its storage, and a texture nothing used for long
    let old = image(0x1000, base - 300, 100, true);
    let new = image(0x1000, base, 490, true);
    let texture = image(0x5000, base - 400, 20, false);
    let all = [old, new, texture];
    assert_eq!(
        there(base, all),
        [true; 3],
        "over the budget, not the limit"
    );

    // a frame after that sweep the game makes another target: 810 MiB
    let more = image(0x9000, base + 1, 200, true);
    used(new, base + 1);
    assert_eq!(
        there(base + 1, all),
        [false, true, true],
        "the dead one first"
    );
    // and a second one, small, does not make it forget the first: 769 MiB, 768 without it
    let small = image(0xb000, base - 200, 1, true);
    image(0xb000, base + 2, 58, true);
    for frame in base + 2..base + 5 {
        used(new, frame);
        used(more, frame);
        let all = [old, small, new, texture];
        assert_eq!(there(frame, all), [false, false, true, true], "on its way");
    }
    arrived();

    // nothing dead is left: a texture goes, as ever
    image(0xd000, base + 10, 100, true);
    used(new, base + 10);
    used(more, base + 10);
    assert_eq!(there(base + 10, all), [false, true, false]);
    arrived();

    // enough room, but the phone is short of memory
    let last = image(0x9000, base + 100, 1, true);
    used(last, base + 200);
    AVAILABLE_MB.store(1500, Relaxed);
    assert_eq!(there(base + 200, [more, last]), [false, true]);

    let after = dead_evicted_totals();
    assert!(after.0 >= before.0 + 3, "dead eviction count incremented");
    assert!(
        after.1 >= before.1 + (301 << 20),
        "dead eviction bytes incremented"
    );
    assert!(after.2 >= before.2 + 3, "superseded count incremented");
}

#[test]
fn double_budget_threshold_triggers_sweep_below_high_limit() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // High cache limit (2048 MiB), small budget (256 MiB -> 2 * budget = 512 MiB).
    let base = setup(2048 << 20, 256, 2200);

    let old = image(0x21000, base - 300, 100, true);
    let new = image(0x21000, base, 412, true);
    assert_eq!(
        there(base, [old, new]),
        [true, true],
        "at exactly 2 * budget (512 MiB), dead target stays"
    );

    // 1 MiB over 2 * budget (513 MiB), still far below the 2048 MiB limit.
    let extra = image(0x25000, base + 60, 1, true);
    used(new, base + 60);
    assert_eq!(
        there(base + 60, [old, new, extra]),
        [false, true, true],
        "above 2 * budget, dead target is evicted before limit"
    );
    arrived();
}

#[test]
fn urgent_prune_evicts_named_dead_image_with_free_system_ram() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let base = setup(768 << 20, 512, 2200);

    // A pool-registered named dead image: its texture object is gone (`is_texture_gone` returns 0),
    // but live pool slot 10 still names its serial. Total is 810 MiB (> 768 MiB limit) with 2200 MiB free RAM.
    const SERIAL: u64 = 42;
    let named = image(0x31000, base - 300, 10, true);
    let live_other = image(0x35000, base, 800, true);
    // SAFETY: serialized by TEST_LOCK.
    unsafe {
        (*named).serial = SERIAL;
        let cache = &raw mut pn_vkb_tex_cache;
        if (*cache).owners.is_null() {
            (*cache).owners = pn_tex_own_new();
        }
        pn_tex_own_set((*cache).owners, SERIAL, 0x1234);
        assert!(pn_tex_map_put(&raw mut (*cache).images, SERIAL, named));
        let mut t: PnNvnTexture = std::mem::zeroed();
        t.serial = SERIAL;
        assert!(pn_vkb_reg_set(10, &t, null(), false, 0));
    }

    // Over cache limit (force=true, urgent=false): kept because a live pool slot names it and RAM is free.
    assert_eq!(
        there_urgent(base, false, [named, live_other]),
        [true, true],
        "named dead image stays on proactive over-limit sweep with >1536 MiB free RAM"
    );

    // Urgent prune (VRAM starvation / trim warning): evicts the named dead image even with >1536 MiB free RAM.
    used(live_other, base + 1);
    assert_eq!(
        there_urgent(base + 1, true, [named, live_other]),
        [false, true],
        "urgent prune evicts named dead image even when >1536 MiB system RAM is free"
    );

    // SAFETY: clean up pool slot and serial map entry.
    unsafe {
        pn_vkb_reg_set(10, null(), null(), false, 0);
        let cache = &raw mut pn_vkb_tex_cache;
        pn_tex_map_del(&raw mut (*cache).images, SERIAL);
    }
}
