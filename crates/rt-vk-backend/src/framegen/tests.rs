// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The chain over a Vulkan that only counts: what is recorded for which game frame, and that everything made is given
//! back. What the programs draw needs a GPU and the player's own DLL.

use super::chain::{Chain, MAX_GENERATED};
use super::kernels::Kernels;
use super::vk::*;
use super::{Gpu, SLOTS};
use crate::texture::PnVkbTexHost;
use rt_framegen::lsfg4::Plan;
use std::ffi::{c_char, c_int, c_void};
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

/// Pipelines until the driver fails.
static LEFT: AtomicI64 = AtomicI64::new(i64::MAX);
static NEXT: AtomicU64 = AtomicU64::new(1);
/// Objects made and not destroyed, and the calls recorded since the last look.
static ALIVE: Mutex<Vec<u64>> = Mutex::new(Vec::new());
static CALLS: Mutex<Calls> = Mutex::new(Calls {
    dispatches: 0,
    barriers: 0,
    clears: 0,
    last_set: 0,
});
static BLOCK: [AtomicU64; 512] = [const { AtomicU64::new(0) }; 512];

#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Calls {
    dispatches: u32,
    barriers: u32,
    clears: u32,
    last_set: u64,
}

fn new() -> u64 {
    let id = NEXT.fetch_add(1, Relaxed);
    ALIVE.lock().unwrap().push(id);
    id
}

unsafe extern "C" fn create<T>(_: Handle, _: *const T, _: *const c_void, out: *mut u64) -> i32 {
    // SAFETY: room for one handle.
    unsafe { *out = new() };
    0
}

unsafe extern "C" fn destroy(_: Handle, id: u64, _: *const c_void) {
    let mut alive = ALIVE.lock().unwrap();
    let at = alive.iter().position(|&a| a == id);
    alive.swap_remove(at.expect("destroyed twice, or never made"));
}

/// Vulkan takes 0 for nothing.
unsafe extern "C" fn destroy_any(d: Handle, id: u64, a: *const c_void) {
    if id != 0 {
        // SAFETY: as called.
        unsafe { destroy(d, id, a) }
    }
}

unsafe extern "C" fn requirements(_: Handle, _: u64, out: *mut MemoryRequirements) {
    let needs = MemoryRequirements {
        size: 4096,
        alignment: 256,
        types: 1,
    };
    // SAFETY: room for the answer.
    unsafe { out.write(needs) }
}

unsafe extern "C" fn bind(_: Handle, _: u64, _: u64, _: u64) -> i32 {
    0
}

unsafe extern "C" fn map(
    _: Handle,
    _: u64,
    _: u64,
    size: u64,
    _: u32,
    out: *mut *mut c_void,
) -> i32 {
    assert!(size <= size_of_val(&BLOCK) as u64);
    // SAFETY: room for one pointer; the block is only written through it.
    unsafe { *out = BLOCK.as_ptr().cast_mut().cast() };
    0
}

unsafe extern "C" fn sets(_: Handle, _: *const SetInfo, out: *mut u64) -> i32 {
    // SAFETY: room for one handle; a set goes with its pool.
    unsafe { *out = NEXT.fetch_add(1, Relaxed) };
    0
}

unsafe extern "C" fn update(_: Handle, n: u32, w: *const WriteSet, _: u32, _: *const c_void) {
    // SAFETY: `n` writes with what they point to.
    for w in unsafe { std::slice::from_raw_parts(w, n as usize) } {
        let ok = match w.descriptor {
            // SAFETY: as above.
            DESCRIPTOR_UNIFORM_BUFFER => unsafe { (*w.buffers).buffer != 0 },
            // SAFETY: as above.
            DESCRIPTOR_SAMPLER => unsafe { (*w.images).sampler != 0 },
            // SAFETY: as above.
            _ => unsafe { (*w.images).view != 0 },
        };
        assert!(ok, "binding {} has nothing", w.binding);
    }
}

unsafe extern "C" fn barrier(
    _: Handle,
    _: u32,
    _: u32,
    _: u32,
    _: u32,
    _: *const MemoryBarrier,
    _: u32,
    _: *const c_void,
    _: u32,
    _: *const ImageBarrier,
) {
    CALLS.lock().unwrap().barriers += 1;
}

unsafe extern "C" fn clear(_: Handle, _: u64, _: i32, _: *const [f32; 4], _: u32, _: *const Range) {
    CALLS.lock().unwrap().clears += 1;
}

unsafe extern "C" fn bind_pipeline(_: Handle, _: i32, _: u64) {}

unsafe extern "C" fn bind_sets(
    _: Handle,
    _: i32,
    _: u64,
    _: u32,
    _: u32,
    set: *const u64,
    _: u32,
    _: *const u32,
) {
    // SAFETY: one set.
    CALLS.lock().unwrap().last_set = unsafe { *set };
}

unsafe extern "C" fn dispatch(_: Handle, x: u32, y: u32, z: u32) {
    assert!(x > 0 && y > 0 && z == 1);
    CALLS.lock().unwrap().dispatches += 1;
}

unsafe extern "C" fn results(
    _: Handle,
    _: u64,
    _: u32,
    _: u32,
    _: usize,
    _: *mut u64,
    _: u64,
    _: u32,
) -> i32 {
    1 // VK_NOT_READY
}

unsafe extern "C" fn reset(_: Handle, _: u64, _: u32, _: u32) {}
unsafe extern "C" fn stamp(_: Handle, _: u32, _: u64, _: u32) {}
unsafe extern "C" fn formats(_: Handle, _: i32, _: *mut FormatProperties) {}
unsafe extern "C" fn log(_: *const c_char) {}
unsafe extern "C" fn memory_type(_: u32, _: u32, _: u32) -> u32 {
    0
}
unsafe extern "C" fn compile(
    _: *const c_void,
    _: bool,
    _: *const c_int,
    pipeline: *mut u64,
    _: *mut u64,
) -> c_int {
    // the driver gives up when it is told to
    if LEFT.fetch_sub(1, Relaxed) == 0 {
        return -13;
    }
    // SAFETY: room for one handle.
    unsafe { *pipeline = new() };
    0
}

/// The replay's callbacks: only those the chain calls are ever read.
fn host() -> &'static PnVkbTexHost {
    static HOST: OnceLock<usize> = OnceLock::new();
    let at = *HOST.get_or_init(|| {
        let host = Box::leak(Box::new(MaybeUninit::<PnVkbTexHost>::uninit()));
        let p = host.as_mut_ptr();
        // every callback something callable first
        let words = size_of::<PnVkbTexHost>() / size_of::<usize>();
        for n in 0..words {
            // SAFETY: inside the structure, which is made of pointers.
            unsafe { p.cast::<usize>().add(n).write(log as *const () as usize) };
        }
        // SAFETY: fields of the structure.
        unsafe {
            (&raw mut (*p).log).write(log);
            (&raw mut (*p).memory_type).write(memory_type);
            (&raw mut (*p).compile).write(compile);
        }
        p as usize
    });
    // SAFETY: filled above and kept for good.
    unsafe { &*(at as *const PnVkbTexHost) }
}

fn gpu() -> Gpu {
    let vk = Vk {
        format_properties: formats,
        create_sampler: create,
        create_image: create,
        destroy_image: destroy,
        image_requirements: requirements,
        allocate_memory: create,
        free_memory: destroy,
        bind_image_memory: bind,
        create_image_view: create,
        destroy_image_view: destroy,
        create_buffer: create,
        destroy_buffer: destroy,
        buffer_requirements: requirements,
        bind_buffer_memory: bind,
        map_memory: map,
        create_set_layout: create,
        destroy_set_layout: destroy_any,
        destroy_pipeline_layout: destroy_any,
        destroy_pipeline: destroy_any,
        create_pipeline_layout: create,
        create_shader: create,
        destroy_shader: destroy,
        update_sets: update,
        create_descriptor_pool: create,
        allocate_sets: sets,
        cmd_pipeline_barrier: barrier,
        cmd_clear_color_image: clear,
        cmd_bind_pipeline: bind_pipeline,
        cmd_bind_sets: bind_sets,
        cmd_dispatch: dispatch,
        destroy_descriptor_pool: destroy,
        destroy_sampler: destroy,
        create_query_pool: create,
        destroy_query_pool: destroy,
        query_results: results,
        cmd_reset_queries: reset,
        cmd_write_timestamp: stamp,
    };
    Gpu {
        host: host(),
        device: std::ptr::null_mut(),
        vk,
        samplers: [1, 2],
        slots: SLOTS,
        uniform_align: 256,
        timestamp_ns: 1.0,
        timestamp_bits: 48,
    }
}

#[test]
fn the_dump_gets_nothing_without_a_chain_and_the_struct_is_cs() {
    use super::PnVkbFgDebugImage as Image;
    use std::mem::offset_of;
    assert_eq!((size_of::<Image>(), offset_of!(Image, name)), (32, 24));
    assert_eq!(
        (offset_of!(Image, size), offset_of!(Image, format)),
        (8, 16)
    );
    let mut out = MaybeUninit::<Image>::uninit();
    // SAFETY: room for the one image asked for.
    assert_eq!(unsafe { super::debug_images(out.as_mut_ptr(), 1) }, 0);
}

#[test]
fn each_game_frame_records_what_it_needs_and_no_more() {
    let gpu = gpu();
    let plan = Plan::new([1280, 720], 50).unwrap();
    // a driver that fails half way: everything made until then is given back
    LEFT.store(20, Relaxed);
    let e = Kernels::new(&gpu, Kernels::pretend(&plan), |_| ());
    assert!(e.err().unwrap().contains("program 421 of LSFG 4 (-13)"));
    assert_eq!(ALIVE.lock().unwrap().len(), 0);
    LEFT.store(i64::MAX, Relaxed);
    let made = AtomicU64::new(0);
    let kernels = Kernels::new(&gpu, Kernels::pretend(&plan), |n| {
        made.store(n as u64, Relaxed)
    });
    let kernels = kernels.ok().unwrap();
    assert_eq!(made.load(Relaxed), 32);
    let kept = ALIVE.lock().unwrap().len();
    let (prepare, compare) = (plan.prepare[0].len() as u32, plan.compare[0].len() as u32);
    let (outputs, views) = ([1, 2, 3], [4, 5, 6]);
    let size = [1280, 720];
    let mut chain = Chain::new(&gpu, &kernels, size, 50, outputs, views).unwrap();
    assert!(chain.frames().is_none());
    chain.begin(&gpu, std::ptr::null_mut());
    chain.begin(&gpu, std::ptr::null_mut());
    // what DM_LSFG_DUMP shows, by the count's last bit
    let inputs = [chain.input(0), chain.input(1)];
    assert_eq!(chain.frames(), Some((inputs, size)));
    let images = plan.images.len() as u32 + 1;
    assert_eq!(std::mem::take(&mut *CALLS.lock().unwrap()).clears, images);

    let mut frame = |count: u64, wanted: usize| {
        let slot = count as usize % SLOTS;
        let made = chain.record(&gpu, &kernels, std::ptr::null_mut(), slot, count, wanted);
        let calls = std::mem::take(&mut *CALLS.lock().unwrap());
        (made, calls.dispatches, calls.clears)
    };
    // the first frame has none before it, and what the mask remembers is cleared for it
    assert_eq!(frame(0, 1), (0, prepare, 1));
    assert_eq!(frame(1, 1), (1, prepare + compare + 1, 0));
    // two frames more cost two passes more
    assert_eq!(frame(2, 3), (3, prepare + compare + 3, 0));
    // none wanted: the features are kept up for a while, then the GPU rests
    for count in 3..11 {
        assert_eq!(frame(count, 0), (0, prepare, 0));
    }
    assert_eq!(frame(11, 0), (0, 0, 0));
    assert_eq!(frame(12, 1), (0, prepare, 1));
    assert_eq!(frame(13, MAX_GENERATED), (3, prepare + compare + 3, 0));
    // a frame dropped by the caller comes again with the same count
    assert_eq!(frame(13, 1), (0, prepare, 1));

    chain.free(&gpu);
    assert_eq!(ALIVE.lock().unwrap().len(), kept);
}
