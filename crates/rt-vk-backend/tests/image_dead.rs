// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Where a game's default of DM_VK_IMG_DEAD is off, a drawn image that another one superseded goes only when memory is short
// or the images are over their limit, not over the device's budget for them. A device that makes nothing.
use rt_config::PnLiveControls;
use rt_gpu_hal::live::PnMemorySample;
use rt_texture::image::PnTexImg;
use rt_texture::live_images::pn_tex_live_add;
use rt_vk_backend::texture::*;
use std::ffi::c_int;
use std::mem::{MaybeUninit, size_of};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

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

/// As on a phone with 8 GB and Arm's driver.
unsafe extern "C" fn cap(_: u64, _: c_int) -> u64 {
    768 << 20
}

unsafe extern "C" fn budget_mb() -> u32 {
    512
}

static AVAILABLE_MB: AtomicU32 = AtomicU32::new(2200);

unsafe extern "C" fn available_mb() -> u32 {
    AVAILABLE_MB.load(Relaxed)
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
fn there<const N: usize>(frame: u64, images: [*mut PnTexImg; N]) -> [bool; N] {
    FRAME.store(frame, Relaxed);
    // SAFETY: the only thread.
    let live = unsafe {
        pn_vkb_tex_prune(false);
        let cache = &raw const pn_vkb_tex_cache;
        (*cache).live().to_vec()
    };
    images.map(|im| live.contains(&im))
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
    let mut host: PnVkbTexHost = all_nothing();
    static SEGMENTS: AtomicU64 = AtomicU64::new(0);
    host.segments = SEGMENTS.as_ptr().cast();
    (host.frame, host.limit.memory, host.limit.cap) = (frame, memory, cap);
    (host.limit.budget_mb, host.limit.available_mb) = (budget_mb, available_mb);
    // SAFETY: numbers, flags and null pointers. The driver does not say its memory budget.
    let mut dev: PnVkbTexDevice = unsafe { std::mem::zeroed() };
    let live: &PnLiveControls = Box::leak(Box::default());
    (dev.live, dev.fns) = (live, all_nothing());
    // SAFETY: complete, and copied.
    unsafe { assert!(pn_vkb_tex_init(&host, &dev)) };

    // 610 MiB: a target, the one that took its storage, and a texture nothing used for long
    let old = image(0x1000, 1000, 100, true);
    let new = image(0x1000, 1300, 490, true);
    let texture = image(0x5000, 900, 20, false);
    let all = [old, new, texture];
    assert_eq!(
        there(1300, all),
        [true; 3],
        "over the budget, not the limit"
    );

    // a frame after that sweep the game makes another target: 810 MiB
    let more = image(0x9000, 1301, 200, true);
    used(new, 1301);
    assert_eq!(there(1301, all), [false, true, true], "the dead one first");
    // and a second one, small, does not make it forget the first: 769 MiB, 768 without it
    let small = image(0xb000, 1100, 1, true);
    image(0xb000, 1302, 58, true);
    for frame in 1302..1305 {
        used(new, frame);
        used(more, frame);
        let all = [old, small, new, texture];
        assert_eq!(there(frame, all), [false, false, true, true], "on its way");
    }
    arrived();

    // nothing dead is left: a texture goes, as ever
    image(0xd000, 1310, 100, true);
    used(new, 1310);
    used(more, 1310);
    assert_eq!(there(1310, all), [false, true, false]);
    arrived();

    // enough room, but the phone is short of memory
    let last = image(0x9000, 1400, 1, true);
    used(last, 1500);
    AVAILABLE_MB.store(1500, Relaxed);
    assert_eq!(there(1500, [more, last]), [false, true]);
}
