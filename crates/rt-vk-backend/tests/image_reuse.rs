// SPDX-License-Identifier: GPL-3.0-only
// A new CPU-filled compressed texture over storage of older ones evicts those, several in one sweep of the live list, and
// leaves every other image. A device that makes nothing.
use rt_config::PnLiveControls;
use rt_texture::image::PnTexImg;
use rt_texture::live_images::pn_tex_live_add;
use rt_texture::serial_map::{pn_tex_map_get, pn_tex_map_put};
use rt_vk_backend::texture::*;
use std::mem::{MaybeUninit, size_of};
use std::sync::atomic::AtomicU64;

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

unsafe extern "C" fn frame() -> u64 {
    100
}

/// An idle image the CPU filled, of 4x4 blocks over 0x1000 bytes at `at`. It stays allocated.
fn upload(serial: u64, at: usize) -> *mut PnTexImg {
    // SAFETY: integers and pointers: all zero is an image of nothing.
    let im: &mut PnTexImg = Box::leak(Box::new(unsafe { std::mem::zeroed() }));
    im.mem = std::ptr::without_provenance(at);
    im.L.size = 0x1000;
    (im.f.bw, im.f.bh) = (4, 4);
    (im.serial, im.layers, im.refs, im.from_mem) = (serial, 1, 1, 1);
    (im.last_frame, im.bytes) = (50, 1 << 20);
    im
}

#[test]
fn one_sweep_evicts_every_overwritten_upload() {
    let mut host: PnVkbTexHost = all_nothing();
    static SEGMENTS: AtomicU64 = AtomicU64::new(0);
    host.segments = SEGMENTS.as_ptr().cast();
    host.frame = frame;
    // SAFETY: numbers, flags and null pointers.
    let mut dev: PnVkbTexDevice = unsafe { std::mem::zeroed() };
    let live: &PnLiveControls = Box::leak(Box::default());
    (dev.live, dev.fns) = (live, all_nothing());
    // SAFETY: complete, and copied.
    unsafe { assert!(pn_vkb_tex_init(&host, &dev)) };

    // the third lies past the new storage; the first and the last of the list go
    let images = [(1, 0x10000), (2, 0x11000), (3, 0x14000), (4, 0x12000)]
        .map(|(serial, at)| upload(serial, at));
    let new = upload(5, 0x10000);
    // SAFETY: the process's cache, on its only thread, and images that stay allocated.
    unsafe {
        (*new).L.size = 0x4000;
        let cache = &raw mut pn_vkb_tex_cache;
        for im in images {
            assert!(pn_tex_live_add(&raw mut (*cache).live, im, (*im).mem));
            assert!(pn_tex_map_put(&raw mut (*cache).images, (*im).serial, im));
            (*cache).bytes += (*im).bytes;
        }
        pn_vkb_tex_reuse_storage(new);

        assert_eq!((*cache).live(), [images[2]]);
        assert_eq!((*cache).bytes, 1 << 20);
        for (serial, kept) in [(1, false), (2, false), (3, true), (4, false)] {
            let found = |map| !pn_tex_map_get(map, serial).is_null();
            assert_eq!(found(&raw mut (*cache).images), kept, "serial {serial}");
            // an evicted one is read from the guest's memory again when it is used
            assert_eq!(found(&raw mut (*cache).early), !kept, "serial {serial}");
        }

        // nothing left to evict: the list stays
        pn_vkb_tex_reuse_storage(new);
        assert_eq!((*cache).live(), [images[2]]);

        // one the CPU writes goes when nothing drew with it in this frame and the last, a large one when most is written
        let im = images[2];
        (*im).last_frame = 99;
        assert!(!pn_vkb_tex_drop_written(im, 0, 0x1000), "drawn");
        ((*im).last_frame, (*im).L.size) = (98, 1 << 20);
        assert!(!pn_vkb_tex_drop_written(im, 0, 0x1000), "a part");
        (*im).holds = 1;
        assert!(!pn_vkb_tex_drop_written(im, 0, 1 << 20), "held");
        (*im).holds = 0;
        assert!(pn_vkb_tex_drop_written(im, 0, 1 << 19));
        assert!((*cache).live().is_empty());
        assert!(!pn_tex_map_get(&raw mut (*cache).early, 3).is_null());

        // and none once a shader read the pool, which names images without the replay's knowledge
        let im = upload(6, 0x20000);
        assert!(pn_tex_live_add(&raw mut (*cache).live, im, (*im).mem));
        pn_vkb_pool_reads_draw();
        assert!(!pn_vkb_tex_drop_written(im, 0, 0x1000));
    }
}
