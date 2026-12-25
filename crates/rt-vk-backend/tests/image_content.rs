// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// An image has its content before something reads it: blocks that the GPU writes through an uncompressed image reach the
// block-compressed one over the same storage, also where that holds ASTC blocks because the device has no BCn. A device that
// makes nothing and notes what is recorded.
use rt_ir::objects::PnNvnTexture;
use rt_texture::alias_copies::PnTexAliasRect;
use rt_texture::image::PnTexImg;
use rt_texture::live_images::pn_tex_live_add;
use rt_texture::serial_map::pn_tex_map_put;
use rt_vk_backend::texture::*;
use std::ffi::{c_int, c_void};
use std::mem::{MaybeUninit, size_of};
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// Texels at, and as many, of the image the GPU wrote, to a buffer.
    Out([i32; 2], [u32; 2]),
    /// A format, a size in texels and the blocks of a row.
    Encode(u32, [u32; 2], u32),
    /// Texels at, and as many, of the encoded image; the length of a row.
    In([i32; 2], [u32; 2], u32),
    Barrier,
}
use Step::*;

static STEPS: Mutex<Vec<Step>> = Mutex::new(Vec::new());

fn note(s: Step) {
    STEPS.lock().unwrap().push(s);
}

fn steps() -> Vec<Step> {
    std::mem::take(&mut STEPS.lock().unwrap())
}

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

unsafe extern "C" fn made(
    _: *mut c_void,
    _: *const c_void,
    _: *const c_void,
    out: *mut u64,
) -> i32 {
    // SAFETY: the caller's handle.
    unsafe { *out = 1 };
    0
}

unsafe extern "C" fn compile(
    _: *const c_void,
    _: bool,
    _: *const c_int,
    out: *mut u64,
    _: *mut u64,
) -> c_int {
    // SAFETY: the caller's handle.
    unsafe { *out = 2 };
    0
}

unsafe extern "C" fn set_of(_: u64) -> u64 {
    3
}

unsafe extern "C" fn barrier(_: *mut c_void, _: *const std::ffi::c_char, _: c_int) {
    note(Barrier);
}

static NO_ROOM: AtomicBool = AtomicBool::new(false);

unsafe extern "C" fn scratch(bytes: u64, align: u64, out: *mut PnVkbKeptMemory) -> c_int {
    static END: AtomicU64 = AtomicU64::new(0);
    if NO_ROOM.load(Relaxed) {
        return 0;
    }
    let offset = END.load(Relaxed).next_multiple_of(align);
    END.store(offset + bytes, Relaxed);
    // SAFETY: the caller's; nothing is written there.
    unsafe {
        *out = PnVkbKeptMemory {
            buffer: 7,
            offset,
            ptr: null_mut(),
        }
    };
    1
}

/// `VkBufferImageCopy`: where, how much, and the row's length.
unsafe fn region(r: *const u32) -> ([i32; 2], [u32; 2], u32) {
    // SAFETY: the 14 words of the struct.
    let w = unsafe { r.cast::<[u32; 14]>().read() };
    assert_eq!(w[7], 1, "one layer");
    ([w[8] as i32, w[9] as i32], [w[11], w[12]], w[2])
}

unsafe extern "C" fn image_to_buffer(
    _: *mut c_void,
    image: u64,
    _: i32,
    _: u64,
    n: u32,
    r: *const u32,
) {
    assert_eq!((image, n), (0x10, 1));
    // SAFETY: the caller's region.
    let (at, size, _) = unsafe { region(r) };
    note(Out(at, size));
}

unsafe extern "C" fn buffer_to_image(
    _: *mut c_void,
    _: u64,
    image: u64,
    _: i32,
    n: u32,
    r: *const u32,
) {
    assert_eq!((image, n), (0x20, 1));
    // SAFETY: the caller's region.
    let (at, size, row) = unsafe { region(r) };
    note(In(at, size, row));
}

unsafe extern "C" fn constants(
    _: *mut c_void,
    _: u64,
    _: u32,
    _: u32,
    _: u32,
    bytes: *const [u32; 4],
) {
    // SAFETY: the first four of the shader's constants.
    let [format, w, h, row] = unsafe { bytes.read_unaligned() };
    note(Encode(format, [w, h], row));
}

macro_rules! function {
    ($f:expr) => {
        // SAFETY: called with its own type.
        Some(unsafe { std::mem::transmute::<*const (), unsafe extern "C" fn()>($f as *const ()) })
    };
}

fn set_up() {
    let mut fns: PnVkbTexFns = all_nothing();
    for create in [
        &mut fns.create_set_layout,
        &mut fns.create_pipeline_layout,
        &mut fns.create_shader,
    ] {
        *create = function!(made);
    }
    fns.cmd_push_set = None;
    fns.cmd_copy_image_to_buffer = function!(image_to_buffer);
    fns.cmd_copy_buffer_to_image = function!(buffer_to_image);
    fns.cmd_push_constants = function!(constants);
    let mut host: PnVkbTexHost = all_nothing();
    static SEGMENTS: AtomicU64 = AtomicU64::new(0);
    host.segments = SEGMENTS.as_ptr().cast();
    (host.compile, host.descriptor_set, host.barrier) = (compile, set_of, barrier);
    host.upload.scratch = scratch;
    // SAFETY: numbers, flags and null pointers.
    let mut dev: PnVkbTexDevice = unsafe { std::mem::zeroed() };
    dev.fns = fns;
    // SAFETY: complete, and copied.
    unsafe { assert!(pn_vkb_tex_init(&host, &dev)) };
}

/// A live image of `w` x `h` texels over the one storage of this test, the only thread.
fn image(
    serial: u64,
    handle: usize,
    [w, h]: [u32; 2],
    [block, bytes]: [u8; 2],
) -> &'static mut PnTexImg {
    // SAFETY: integers and pointers: all zero is an image of nothing.
    let im: &mut PnTexImg = Box::leak(Box::new(unsafe { std::mem::zeroed() }));
    im.serial = serial;
    im.mem = std::ptr::without_provenance(0x1000);
    im.img = std::ptr::without_provenance_mut(handle);
    (im.w, im.h, im.levels, im.layers, im.aspect) = (w, h, 1, 1, 1);
    (im.f.bw, im.f.bh, im.f.bpb) = (block, block, bytes);
    (im.refs, im.inited) = (2, 1);
    // SAFETY: the process's cache, and an image that stays.
    unsafe {
        pn_tex_live_add(&raw mut pn_vkb_tex_cache.live, im, im.mem);
        pn_tex_map_put(&raw mut pn_vkb_tex_cache.images, serial, im);
    }
    im
}

/// The device is the process's, so the tests are one.
#[test]
fn an_image_has_its_content_before_it_is_read() {
    set_up();
    blocks_the_gpu_wrote_are_encoded_into_their_alias();
}

fn blocks_the_gpu_wrote_are_encoded_into_their_alias() {
    const BC7: i32 = 0x4d;
    const ID: c_int = 5;
    // 14x16 texels of BC7 are 4x4 blocks
    let blocks = image(1, 0x10, [4, 4], [1, 16]);
    let alias = image(2, 0x20, [14, 16], [4, 16]);
    (alias.astc_transcode, alias.d.format) = (1, BC7);
    // SAFETY: numbers and null pointers.
    let mut t: PnNvnTexture = unsafe { std::mem::zeroed() };
    (t.serial, t.mem) = (2, alias.mem.cast_mut());
    // SAFETY: valid, and the only thread, here and below.
    assert!(unsafe { pn_vkb_reg_set(ID, &t, null(), false, 0) });
    let cmd: *mut c_void = std::ptr::without_provenance_mut(8);
    let waits = || unsafe { pn_vkb_tex_alias_waits(&ID, 1, null(), 0) };
    let copy = || unsafe { pn_vkb_tex_alias_copy(cmd, &ID, 1, null(), 0, c"a test".as_ptr()) };

    // all of it
    blocks.gpu_owned = 1;
    unsafe { pn_vkb_tex_alias_due(blocks, null()) };
    assert!(
        steps().is_empty() && alias.inited == 1,
        "nothing is recorded yet"
    );
    assert!(waits(), "a draw that reads the alias copies first");
    copy();
    assert_eq!(
        steps(),
        [
            Barrier,
            Out([0, 0], [4, 4]),
            Barrier,
            Encode(BC7 as u32, [14, 16], 4),
            Barrier,
            In([0, 0], [14, 16], 16),
            Barrier
        ]
    );
    assert_eq!(
        (alias.astc_transcode, alias.inited, alias.gpu_owned),
        (1, 1, 1)
    );
    assert!(!waits());

    // two parts, one at the edge, whose last block has two columns of texels
    for (x, w) in [(1, 2), (3, 1)] {
        let part = PnTexAliasRect {
            lv: 0,
            l0: 0,
            nl: 1,
            x,
            y: 1,
            w,
            h: 1,
        };
        unsafe { pn_vkb_tex_alias_due(blocks, &part) };
    }
    copy();
    assert_eq!(
        steps(),
        [
            Barrier,
            Out([1, 1], [2, 1]),
            Out([3, 1], [1, 1]),
            Barrier,
            Encode(BC7 as u32, [8, 4], 2),
            Encode(BC7 as u32, [2, 4], 1),
            Barrier,
            In([4, 4], [8, 4], 8),
            In([12, 4], [2, 4], 4),
            Barrier
        ]
    );

    // without memory nothing is recorded that reads it
    alias.gpu_owned = 0;
    unsafe { pn_vkb_tex_alias_due(blocks, null()) };
    NO_ROOM.store(true, Relaxed);
    copy();
    assert!(steps().iter().all(|s| *s == Barrier));
    assert_eq!(
        (alias.astc_transcode, alias.inited, alias.gpu_owned),
        (1, 1, 0)
    );
}
