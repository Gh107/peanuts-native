// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// An image has its content before something reads it: blocks that the GPU writes through an uncompressed image reach the
// block-compressed one over the same storage, also where that holds ASTC blocks because the device has no BCn; and what reads a
// texture through the pool ends before the pool's slot names an image whose content is only being recorded, or the slot keeps the
// image before until then. A device that makes nothing and notes what is recorded.
use rt_ir::objects::PnNvnTexture;
use rt_texture::alias_copies::PnTexAliasRect;
use rt_texture::image::PnTexImg;
use rt_texture::live_images::pn_tex_live_add;
use rt_texture::serial_map::{pn_tex_map_del, pn_tex_map_put};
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
    /// Submitted and waited for.
    Wait,
    /// What was submitted before is waited for.
    Idle,
    /// An image goes when a fence is done: the fence, and its `VkImage`.
    Goes(u64, usize),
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

/// The fence of what is being recorded, and the last one that is done.
static FENCES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

unsafe extern "C" fn recording() -> u64 {
    FENCES[0].load(Relaxed)
}

unsafe extern "C" fn done() -> u64 {
    FENCES[1].load(Relaxed)
}

unsafe extern "C" fn flush_wait() -> c_int {
    note(Wait);
    1
}

unsafe extern "C" fn queue_idle() -> c_int {
    note(Idle);
    1
}

unsafe extern "C" fn after(fence: u64, _: *const c_void, im: *const PnTexImg) {
    // SAFETY: an image that goes.
    note(Goes(fence, unsafe { (*im).img.addr() }));
}

static FRAME: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" fn frame() -> u64 {
    FRAME.load(Relaxed)
}

unsafe extern "C" fn memory(_: bool) -> rt_gpu_hal::live::PnMemorySample {
    rt_gpu_hal::live::PnMemorySample {
        total: 8 << 30,
        available: 4 << 30,
        some: -1.0,
        full: -1.0,
    }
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
    host.frame = frame;
    host.limit.memory = memory;
    (host.retire_fence, host.flush_wait, host.lifetime.done) = (recording, flush_wait, done);
    host.queue_idle = queue_idle;
    // SAFETY: called with its own type.
    host.after = unsafe {
        std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(
                u64,
                std::option::Option<unsafe extern "C" fn(*mut std::ffi::c_void)>,
                *mut std::ffi::c_void,
            ),
        >(after as *const ())
    };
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
    what_reads_the_pool_ends_before_a_slot_changes();
    a_slot_keeps_the_old_image_until_the_new_one_is_filled();
    only_interrupted_uploads_are_retried();
}

/// The submission being recorded, and the last one that is done.
fn at(recorded: u64, over: u64) {
    FENCES[0].store(recorded, Relaxed);
    FENCES[1].store(over, Relaxed);
}

/// Slot `id` is to hold `view` of `im`; whether it is written.
fn put(id: u32, view: u64, im: &PnTexImg) -> bool {
    let key = std::ptr::from_ref(im).addr() as u64;
    // SAFETY: room for a view, and the only thread.
    unsafe { pn_vkb_pool_slot_put(false, id, view, key, &mut 0) }
}

fn register(id: c_int, serial: u64) {
    // SAFETY: numbers and null pointers.
    let mut t: PnNvnTexture = unsafe { std::mem::zeroed() };
    t.serial = serial;
    // SAFETY: valid, and the only thread.
    assert!(unsafe { pn_vkb_reg_set(id, &t, null(), false, 0) });
}

/// An image just made, in no table.
fn another(handle: usize) -> *mut PnTexImg {
    // SAFETY: integers and pointers: all zero is an image of nothing.
    let mut n: PnTexImg = unsafe { std::mem::zeroed() };
    n.img = std::ptr::without_provenance_mut(handle);
    Box::into_raw(Box::new(n))
}

/// The IDs whose slots the next submission writes.
fn again() -> Vec<u32> {
    let mut id = 0;
    // SAFETY: room for one.
    std::iter::from_fn(|| unsafe { pn_vkb_pool_next(&mut id) }.then_some(id)).collect()
}

fn what_reads_the_pool_ends_before_a_slot_changes() {
    let (named, other) = (
        image(11, 0x30, [4, 4], [1, 4]),
        image(12, 0x40, [4, 4], [1, 4]),
    );
    register(9, 11);
    // `im` gets another image, whose content is only being recorded
    let changes = |im: &mut PnTexImg, begins| {
        // SAFETY: two images, and the only thread, here and below.
        unsafe {
            pn_vkb_tex_image_take(im, another(0x31));
            assert!(matches!(steps()[..], [Goes(_, _)]));
            pn_vkb_pool_settle(im, begins);
        }
        steps()
    };
    at(6, 5);
    assert!(put(9, 0x99, named));
    assert_eq!(changes(named, false), [], "nothing read the pool");
    assert!(put(9, 0x9a, named));
    pn_vkb_pool_reads_draw();
    assert_eq!(changes(other, false), [], "no slot names it");
    assert_eq!(changes(named, false), [Wait], "read in what is recorded");
    assert!(put(9, 0x9b, named));
    assert_eq!(changes(named, false), [], "it has been waited for");
    assert!(put(9, 0x9c, named));
    pn_vkb_pool_reads_draw();
    at(8, 5);
    assert_eq!(
        changes(named, true),
        [Idle],
        "the GPU still runs what read it"
    );
    assert!(put(9, 0x9d, named));
    at(8, 7);
    pn_vkb_pool_reads_draw();
    at(9, 8);
    assert_eq!(changes(named, false), [], "that is done");
    again();
}

fn a_slot_keeps_the_old_image_until_the_new_one_is_filled() {
    let im = image(13, 0x50, [4, 4], [1, 4]);
    // SAFETY: two images, and the only thread, here and below.
    let late =
        |im: &mut PnTexImg, handle| unsafe { pn_vkb_tex_image_take_late(im, another(handle)) };
    let begins = || unsafe { pn_vkb_tex_prune(false) };
    register(10, 13);
    at(20, 18);
    again();
    late(im, 0x51);
    assert_eq!(steps(), [Goes(20, 0x50)], "no slot names it");
    again();

    assert!(put(10, 0xa0, im));
    late(im, 0x52);
    assert_eq!(im.img.addr(), 0x52, "what a draw binds is the new one");
    assert_eq!((again(), steps()), (vec![10], vec![]), "the old one stays");
    assert!(!put(10, 0xa1, im), "and so does the slot");
    assert!(put(11, 0xa1, im), "one that did not name it can");
    at(21, 19);
    begins();
    assert!(!put(10, 0xa1, im), "the GPU is not there yet");
    late(im, 0x53);
    assert_eq!(steps(), [Goes(21, 0x52)], "no slot names that one's views");
    at(22, 20);
    begins();
    assert!(!put(10, 0xa2, im), "nor is it done with the second");
    again();
    at(23, 21);
    begins();
    assert_eq!(steps(), [Goes(23, 0x51)], "what is recorded may read it");
    let mut slots = again();
    slots.sort();
    assert_eq!(slots, [10, 11]);
    assert!(put(10, 0xa2, im));

    // it goes for another reason meanwhile
    late(im, 0x54);
    assert_eq!(steps(), []);
    unsafe { pn_vkb_tex_image_take(im, another(0x55)) };
    assert_eq!(steps(), [Goes(23, 0x54), Goes(23, 0x53)]);
    assert!(put(10, 0xa3, im), "its slots do not wait any more");
    again();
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

fn only_interrupted_uploads_are_retried() {
    let cpu = image(101, 0x71, [4, 4], [1, 1]);
    let gpu = image(102, 0x72, [4, 4], [1, 1]);
    let invalid = image(103, 0x73, [4, 4], [1, 1]);
    gpu.gpu_owned = 1;
    let data = [0u8; 16];
    let cmd = std::ptr::without_provenance_mut(8);
    let fail = |im: &mut PnTexImg, stride| {
        // SAFETY: one level with room for all rows. No scratch is available.
        let mut t: PnNvnTexture = unsafe { std::mem::zeroed() };
        t.serial = im.serial;
        t.mem = data.as_ptr().cast_mut();
        t.L.size = data.len() as u64;
        if stride == 0 {
            t.d.target = rt_texture::layout::target::BUFFER;
        } else {
            t.d.flags = rt_texture::layout::flag::LINEAR;
            t.d.stride = stride;
        }
        im.d = t.d;
        im.sb_ok = 1;
        im.edged = 1;
        let mut bytes = 0;
        // SAFETY: the test is the sole recording thread.
        assert!(!unsafe { pn_vkb_tex_upload_checked(im, &t, cmd, 0, 0, &mut bytes) });
        assert_eq!((bytes, im.edged, im.sb_ok), (0, 0, 0));
        assert_ne!(im.upload_blocked, 0);
    };
    let prepare = |frame| {
        FRAME.store(frame, Relaxed);
        // SAFETY: the only thread using the cache.
        unsafe { pn_vkb_tex_prune(false) };
    };
    NO_ROOM.store(true, Relaxed);
    FRAME.store(10, Relaxed);
    fail(cpu, 0);
    fail(gpu, 4);
    fail(invalid, 3);
    for frame in [10, 11, 69, 69] {
        prepare(frame);
        assert_eq!(
            (cpu.cpu_dirty, gpu.wbf_waiting, invalid.cpu_dirty),
            (0, 0, 0)
        );
        assert_ne!(cpu.upload_blocked, 0);
    }
    prepare(70);
    assert_eq!((cpu.cpu_dirty, cpu.upload_blocked), (1, 0));
    assert_eq!(
        (gpu.cpu_dirty, gpu.wbf_waiting, gpu.upload_blocked),
        (0, 1, 0)
    );
    assert_eq!(invalid.cpu_dirty, 0);
    // SAFETY: consume the one redo entry as the replay does.
    unsafe {
        let ptr = &raw mut pn_vkb_tex_cache;
        let cache = &mut *ptr;
        assert_eq!((cache.n_redo, cache.wbf_wait), (1, 1));
        cache.n_redo = 0;
    }
    cpu.cpu_dirty = 0;
    fail(cpu, 0);
    // SAFETY: the shared image stays live under another serial.
    unsafe {
        pn_tex_map_put(&raw mut pn_vkb_tex_cache.images, 104, cpu);
        pn_tex_map_del(&raw mut pn_vkb_tex_cache.images, 101);
    }
    prepare(129);
    assert_eq!(cpu.cpu_dirty, 0);
    prepare(130);
    assert_eq!(cpu.cpu_dirty, 1);
    assert_eq!(invalid.cpu_dirty, 0);
    assert_ne!(invalid.upload_blocked, 0);

    // Fill the serial list with images that are gone by the next prune.
    // SAFETY: zero is valid for the image's integers and pointers.
    let mut gone: PnTexImg = unsafe { std::mem::zeroed() };
    for serial in 1000..1000 + 1024 {
        gone.serial = serial;
        assert!(!pn_vkb_tex_upload_starved(&mut gone));
        assert_ne!(gone.upload_blocked, 0);
    }
    // If even the live list failed to grow, never leave an unreachable image blocked.
    gone.serial += 1;
    assert!(!pn_vkb_tex_upload_starved(&mut gone));
    assert_eq!(gone.upload_blocked, 0);
    let extra = image(105, 0x75, [4, 4], [1, 1]);
    gpu.wbf_waiting = 0;
    fail(extra, 0);
    fail(gpu, 4);
    prepare(189);
    assert_eq!((extra.cpu_dirty, gpu.wbf_waiting), (0, 0));
    assert_ne!(extra.upload_blocked, 0);
    assert_ne!(gpu.upload_blocked, 0);
    prepare(190);
    assert_eq!((extra.cpu_dirty, extra.upload_blocked), (1, 0));
    assert_eq!(
        (gpu.cpu_dirty, gpu.wbf_waiting, gpu.upload_blocked),
        (0, 1, 0)
    );
    assert_ne!(invalid.upload_blocked, 0);

    // An unmapped 3D level needs staging even for zeros. Binding alone needs none.
    let sparse = image(106, 0x76, [4, 4], [1, 1]);
    sparse.vpool = std::ptr::without_provenance(0x2000);
    sparse.vtrack = 1;
    sparse.d.target = rt_texture::layout::target::D3;
    sparse.d.format = 1;
    sparse.f.vk = rt_texture::format::vk::R8_UNORM;
    (sparse.d.width, sparse.d.height, sparse.d.depth) = (4, 4, 2);
    sparse.depth = sparse.d.depth;
    sparse.L = rt_texture::layout::layout(&sparse.d, false);
    // SAFETY: the test owns the image and the pool lookup finds no mapped pages.
    unsafe {
        assert!(pn_vkb_tex_upload_mapped(sparse, cmd, 0, 0, true, true));
        assert_eq!(sparse.upload_blocked, 0);
        assert!(!pn_vkb_tex_upload_mapped(sparse, cmd, 0, 0, true, false));
        assert_eq!(sparse.inited, 0);
    }
    prepare(249);
    assert_ne!(sparse.upload_blocked, 0);
    assert_eq!(sparse.cpu_dirty, 0);
    prepare(250);
    assert_eq!((sparse.cpu_dirty, sparse.upload_blocked), (1, 0));
    NO_ROOM.store(false, Relaxed);
}
