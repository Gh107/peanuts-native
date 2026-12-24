// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What a tail reads is announced, or it would be released while it still reads what the game changes (DM_NVN_TAIL_RELEASE):
// guest memory through a buffer texture, however a shader takes it, and the texture pool's slots, which the check with
// DM_NVN_TAIL_RELEASE=2 looks through. A device that makes nothing.
use rt_config::PnLiveControls;
use rt_ir::objects::PnNvnTexture;
use rt_vk_backend::diag::{PnVkbDiagHost, pn_vkb_diag_begin, pn_vkb_diag_init};
use rt_vk_backend::tail::{pn_vkb_tail_cut, pn_vkb_tail_live, pn_vkb_tail_pools};
use rt_vk_backend::texture::*;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::{MaybeUninit, size_of};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

/// Every function of the device and of the replay that nothing is wanted of: 0 is success, no handle and no answer.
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
    static LAST: AtomicU64 = AtomicU64::new(0);
    // SAFETY: the caller's handle.
    unsafe { *out = LAST.fetch_add(1, Relaxed) + 1 };
    0
}

/// `VkFormatProperties`: everything can be done with every format.
unsafe extern "C" fn all_features(_: *mut c_void, _: i32, out: *mut u32) {
    // SAFETY: the three of the struct.
    unsafe { out.cast::<[u32; 3]>().write([!0; 3]) };
}

/// `VkMemoryRequirements`.
unsafe extern "C" fn requirements(_: *mut c_void, _: u64, out: *mut u64) {
    // SAFETY: the struct's 24 bytes.
    unsafe { out.cast::<[u64; 3]>().write([4096, 256, 1]) };
}

/// The buffer texture `id`, registered.
fn buffer_texture(id: c_int) {
    // SAFETY: numbers and null pointers.
    let mut t: PnNvnTexture = unsafe { std::mem::zeroed() };
    (t.serial, t.mem) = (
        id as u64,
        std::ptr::without_provenance_mut(0x1_0000 * id as usize),
    );
    (t.d.target, t.d.format, t.d.width) = (10, 0xA, 64); // NVN_FORMAT_R32F
    // SAFETY: the test is the only thread.
    assert!(unsafe { pn_vkb_reg_set(id, &t, null(), false, 0) });
}

unsafe extern "C" fn gpu_run(_: u64, len: u64, buffer: *mut u64, offset: *mut u64) -> u64 {
    // SAFETY: the caller's.
    unsafe { (*buffer, *offset) = (9, 0) };
    len
}

static FRAME: AtomicU64 = AtomicU64::new(1);

unsafe extern "C" fn frame() -> u64 {
    FRAME.load(Relaxed)
}

unsafe extern "C" fn memory_type(_: u32, _: u32, _: u32) -> u32 {
    0
}

/// The memory kept last is the ring that the bitmap's copies go to.
static RING: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" fn kept_memory(bytes: u64, _: u64, out: *mut PnVkbKeptMemory) -> c_int {
    let words = vec![0u64; bytes as usize / 8].leak();
    RING.store(words.as_mut_ptr().addr() as u64, Relaxed);
    let kept = PnVkbKeptMemory {
        buffer: 1,
        offset: 0,
        ptr: words.as_mut_ptr().cast(),
    };
    // SAFETY: the caller's.
    unsafe { *out = kept };
    1
}

unsafe extern "C" fn allocate_sets(_: *mut c_void, _: *const c_void, out: *mut u64) -> i32 {
    // SAFETY: the caller's set.
    unsafe { *out = 1 };
    0
}

static RED: Mutex<Vec<String>> = Mutex::new(Vec::new());

unsafe extern "C" fn red(line: *const c_char) {
    // SAFETY: a NUL-terminated line.
    let line = unsafe { CStr::from_ptr(line) };
    RED.lock()
        .unwrap()
        .push(line.to_string_lossy().into_owned());
}

fn controls() -> &'static PnLiveControls {
    static LIVE: OnceLock<PnLiveControls> = OnceLock::new();
    LIVE.get_or_init(PnLiveControls::default)
}

unsafe extern "C" fn live() -> *mut PnLiveControls {
    std::ptr::from_ref(controls()).cast_mut()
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
        &mut fns.create_buffer_view,
        &mut fns.create_image,
        &mut fns.allocate_memory,
        &mut fns.create_image_view,
        &mut fns.create_set_layout,
        &mut fns.create_descriptor_pool,
    ] {
        *create = function!(made);
    }
    fns.format_properties = function!(all_features);
    fns.image_requirements = function!(requirements);
    fns.allocate_sets = function!(allocate_sets);
    let mut host: PnVkbTexHost = all_nothing();
    static SEGMENTS: AtomicU64 = AtomicU64::new(0);
    host.segments = SEGMENTS.as_ptr().cast();
    host.gpu_run = gpu_run;
    (host.frame, host.memory_type, host.kept_memory) = (frame, memory_type, kept_memory);
    // SAFETY: numbers, flags and null pointers.
    let mut dev: PnVkbTexDevice = unsafe { std::mem::zeroed() };
    (dev.live, dev.fns) = (controls(), fns);
    (dev.max_texel_elements, dev.max_image_1d, dev.max_image_2d) = (1 << 20, 1 << 14, 1 << 14);
    (dev.pool_reads, dev.fragment_stores, dev.update_after_bind) = (true, true, true);
    let most = rt_texture::pool::PnPoolLimit {
        set: 1 << 20,
        stage: 1 << 20,
    };
    (dev.pool_images, dev.pool_samplers) = (most, most);
    (dev.pool_storage_images, dev.pool_buffers) = (most, most);
    (dev.sampler_slots, dev.max_sets) = (4096, 4);
    controls().nvn_tail_release.store(1, Relaxed);
    let diag = PnVkbDiagHost {
        live: Some(live),
        sub_frame: Some(frame),
        red: Some(red),
        ..PnVkbDiagHost::default()
    };
    // SAFETY: complete, and copied.
    unsafe {
        pn_vkb_diag_init(&diag);
        assert!(pn_vkb_tex_init(&host, &dev));
    }
}

/// Whether a tail is still one after `reads`.
fn tail_after(reads: impl FnOnce()) -> bool {
    FRAME.fetch_add(1, Relaxed);
    assert_ne!(pn_vkb_diag_begin(), 0);
    // SAFETY: nothing is recorded.
    unsafe { pn_vkb_tail_cut(null_mut(), 0) };
    assert!(pn_vkb_tail_live());
    reads();
    pn_vkb_tail_live()
}

/// The device is the process's, so the tests are one.
#[test]
fn what_a_tail_reads_is_known() {
    set_up();
    buffer_textures();
    texture_pool();
}

/// Whether the check says something when shaders read `head` and `tail` before and after the cut, by the bitmap; `known`: the
/// replay bound the pool in the tail.
fn pool_check(fence: u64, head: &[u32], tail: &[u32], known: bool) -> Vec<String> {
    let mut words = [0u64; 4];
    let cmd = words.as_mut_ptr().cast::<c_void>();
    FRAME.fetch_add(1, Relaxed);
    pn_vkb_diag_begin();
    // SAFETY: a command buffer that nothing is recorded into, here and below.
    unsafe { pn_vkb_tail_cut(cmd, fence) };
    if known {
        pn_vkb_tail_pools();
        pn_vkb_pool_reads_draw();
    }
    // SAFETY: as above.
    unsafe { pn_vkb_pool_reads_commit(cmd, fence, 4096) };
    // the GPU: the copies lie in the ring's first two places
    let ring = RING.load(Relaxed) as *mut u32;
    for (place, ids) in [head, tail].into_iter().enumerate() {
        // SAFETY: a place of the ring, for all IDs.
        let bits = unsafe {
            let at = ring.add(place * rt_texture::pool::READS_BYTES as usize / 4);
            std::slice::from_raw_parts_mut(at, 128)
        };
        bits.fill(0);
        for id in ids {
            bits[*id as usize / 32] |= 1 << (id % 32);
        }
    }
    // SAFETY: the test is the only thread.
    unsafe { pn_vkb_pool_reads_take(fence, 1, fence) };
    std::mem::take(&mut RED.lock().unwrap())
}

fn texture_pool() {
    controls().nvn_tail_release.store(2, Relaxed);
    pn_vkb_pool_ready();
    assert_ne!(pn_vkb_pool_set(), 0);
    RED.lock().unwrap().clear();
    assert!(pool_check(1, &[], &[], false).is_empty());
    assert!(
        pool_check(2, &[40, 41], &[], false).is_empty(),
        "read before the cut"
    );
    assert!(pool_check(3, &[40], &[40, 77], true).is_empty(), "known");
    let said = pool_check(4, &[], &[40, 77], false);
    assert_eq!(said.len(), 1);
    assert!(
        said[0].contains("read 2 textures through it (first: ID 40)"),
        "{said:?}"
    );
    // without the check nothing is looked through
    controls().nvn_tail_release.store(1, Relaxed);
    assert!(pool_check(5, &[], &[40], false).is_empty());
}

fn buffer_textures() {
    (1..4).for_each(buffer_texture);
    assert!(tail_after(|| {}));
    assert!(
        !tail_after(|| assert_ne!(pn_vkb_tbuf_view(1, false), 0)),
        "a texel buffer"
    );
    assert!(
        !tail_after(|| assert_ne!(pn_vkb_tbuf_view(1, false), 0)),
        "the view it has"
    );
    assert!(
        !tail_after(|| assert_ne!(pn_vkb_tbuf_view(2, true), 0)),
        "a storage texel buffer"
    );
    let mut words = [0u64; 4];
    let cmd = words.as_mut_ptr().cast::<c_void>();
    // 1D (the shader library's dimension 0) and rows of a 2D image
    for dim in [0, 1] {
        let refresh = || {
            assert!(pn_vkb_tbuf_pending(3, dim));
            // SAFETY: a command buffer that nothing is recorded into.
            unsafe { pn_vkb_tbuf_refresh(3, dim, cmd) };
            assert!(!pn_vkb_tbuf_pending(3, dim));
        };
        assert!(!tail_after(refresh), "copied into its image");
        let again = || {
            // SAFETY: as above.
            unsafe { pn_vkb_tbuf_refresh(3, dim, cmd) };
            // SAFETY: as above.
            unsafe { pn_vkb_tbuf_refresh(3, dim, cmd) };
        };
        assert!(!tail_after(again), "once in each frame");
    }
}
