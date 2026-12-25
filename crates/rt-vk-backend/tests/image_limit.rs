// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// An image that nothing used for long stays while the cache is far under its limit, and goes only with DM_VK_IMG_COLD=1. A
// device that makes nothing.
use rt_config::PnLiveControls;
use rt_gpu_hal::live::PnMemorySample;
use rt_texture::image::PnTexImg;
use rt_texture::live_images::pn_tex_live_add;
use rt_vk_backend::texture::*;
use std::ffi::c_int;
use std::mem::{MaybeUninit, size_of};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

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

/// An image of 1 MiB last used in frame 1.
fn image(at: usize, drawn: bool) {
    // SAFETY: integers and pointers: all zero is an image of nothing.
    let im: &mut PnTexImg = Box::leak(Box::new(unsafe { std::mem::zeroed() }));
    im.mem = std::ptr::without_provenance(at);
    (im.refs, im.inited, im.last_frame, im.bytes) = (1, 1, 1, 1 << 20);
    im.gpu_owned = drawn.into();
    // SAFETY: the process's cache, on its only thread, and an image that stays.
    unsafe {
        assert!(pn_tex_live_add(&raw mut pn_vkb_tex_cache.live, im, im.mem));
        pn_vkb_tex_cache.bytes += im.bytes;
    }
}

fn left(frame: u64) -> c_int {
    FRAME.store(frame, Relaxed);
    let (mut n, mut written) = (0, 0);
    // SAFETY: the only thread, and room for the answers.
    unsafe {
        pn_vkb_tex_prune(false);
        pn_vkb_tex_bytes(&mut n, &mut written);
    }
    n
}

#[test]
fn an_unused_image_stays_while_the_cache_is_under_its_limit() {
    let mut host: PnVkbTexHost = all_nothing();
    static SEGMENTS: AtomicU64 = AtomicU64::new(0);
    host.segments = SEGMENTS.as_ptr().cast();
    (host.frame, host.limit.memory) = (frame, memory);
    // SAFETY: numbers, flags and null pointers. The driver does not say its memory budget.
    let mut dev: PnVkbTexDevice = unsafe { std::mem::zeroed() };
    let live: &PnLiveControls = Box::leak(Box::default());
    (dev.live, dev.fns) = (live, all_nothing());
    // SAFETY: complete, and copied.
    unsafe { assert!(pn_vkb_tex_init(&host, &dev)) };

    image(0x1000, false);
    image(0x2000, true);
    assert_eq!(left(100_000), 2, "2 MiB of images, 3.5 GiB of room");
    live.img_cold.store(true, Relaxed);
    assert_eq!(left(100_001), 1, "the GPU's own content stays all the same");
}
