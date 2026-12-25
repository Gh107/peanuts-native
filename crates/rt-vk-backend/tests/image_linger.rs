// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// More than 32 lingering images that the running frame used stay at its submissions, until the system asks for memory: then
// they are 32 again at once. A device that makes nothing.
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

/// An image of 1 MiB the GPU drew in `frame`, whose texture ended in it.
fn lingers(at: usize, frame: u64) {
    // SAFETY: integers and pointers: all zero is an image of nothing.
    let im: &mut PnTexImg = Box::leak(Box::new(unsafe { std::mem::zeroed() }));
    im.mem = std::ptr::without_provenance(at);
    (im.refs, im.inited, im.gpu_owned) = (1, 1, 1);
    (im.last_frame, im.bytes) = (frame, 1 << 20);
    // SAFETY: the process's cache, on its only thread, and an image that stays.
    unsafe {
        let cache = &raw mut pn_vkb_tex_cache;
        assert!(pn_tex_live_add(&raw mut (*cache).live, im, im.mem));
        (*cache).bytes += im.bytes;
        (*cache).linger(im, frame);
    }
}

/// How many linger, and how many images there are, after a submission of `frame`.
fn left(frame: u64, urgent: bool) -> (c_int, c_int) {
    FRAME.store(frame, Relaxed);
    let (mut n, mut written) = (0, 0);
    // SAFETY: the only thread, and room for the answers.
    unsafe {
        pn_vkb_tex_prune(urgent);
        pn_vkb_tex_bytes(&mut n, &mut written);
        let cache = &raw const pn_vkb_tex_cache;
        ((*cache).n_lingering, n)
    }
}

#[test]
fn a_shortage_of_memory_ends_what_lingers_beyond_32() {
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

    for i in 0..40 {
        lingers(0x1000 * (i + 1), 100);
    }
    assert_eq!(left(100, false), (40, 40), "the frame goes on");
    assert_eq!(
        left(101, false),
        (40, 40),
        "the replay may be a frame behind"
    );
    assert_eq!(left(101, true), (32, 32), "the system asks for memory");
    assert_eq!(left(101, true), (32, 32), "never fewer for that");
}
