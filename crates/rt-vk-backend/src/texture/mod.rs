// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a texture ID stands for ([`registry`]), and the textures' Vulkan objects: samplers ([`samplers`]) and buffer textures ([`buffers`]), and what the device makes of a
//! format ([`formats`]); the images ([`images`]) what a new one holds at first ([`first_use`]) their content from the game's memory ([`upload`]) or an earlier image ([`contents`]), what the game writes into it later ([`cpu_writes`], [`follow`]) and what of the GPU's goes into its block-compressed aliases ([`aliases`]) and back into its storage ([`write_back`]), how long they live ([`lifetime`]) and how much they may take ([`limit`]); the textures' own compute passes ([`compute`]): BCn encoded as ASTC ([`astc`]) and levels packed into block-linear storage ([`tiled_wb`]); and what the game reads back from a texture ([`read`]).
//!
//! What to make, and what is kept of it, `rt-texture` decides; here it is made, recorded and given back. The replay hands
//! over the device once ([`pn_vkb_tex_init`]).

mod aliases;
mod astc;
pub mod bands3d;
mod bg_trim;
mod buffers;
pub(crate) mod compute;
mod contents;
mod conversion;
mod cpu_writes;
mod first_use;
mod follow;
mod formats;
mod image_index;
mod images;
pub mod imgmem_plan;
mod lifetime;
mod limit;
mod park;
mod pool;
mod quadind;
mod read;
mod registry;
mod rest;
mod samplers;
mod scale_marks;
mod scratch;
mod slot;
mod starved;
#[cfg(unix)]
#[path = "../diag/tex_bench.rs"]
pub mod tex_bench;
mod tiled_wb;
mod upload;
mod view_formats;
pub(crate) mod vk;
mod vpool_spill;
mod write_back;

pub use aliases::*;
pub use astc::*;
pub use bg_trim::*;
pub use buffers::*;
pub use contents::*;
pub(crate) use conversion::conversion_image;
pub use cpu_writes::*;
pub use first_use::*;
pub use follow::*;
pub use formats::*;
pub use images::*;
pub(crate) use lifetime::image_epoch;
pub use lifetime::*;
pub use limit::*;
pub use park::{
    IMG_PARK_MAX_BYTES, IMG_PARK_MAX_COUNT, IMG_PARK_MAX_FRAMES, park_frames_from_env,
    parse_park_frames, pn_vkb_img_park_drain,
};
pub(crate) use pool::tail_begins;
pub use pool::*;
pub use read::*;
pub use registry::*;
pub use samplers::*;
pub(crate) use scale_marks::stalled as scale_changes_stalled;
pub(crate) use scratch::{key_ahead, vertex_format};
pub use slot::{pn_vkb_part_begin, pn_vkb_replay_begin, pn_vkb_replay_resume};
pub use tiled_wb::*;
pub use upload::*;
pub use view_formats::*;
pub use vk::{PnVkbFn, PnVkbTexFns};
pub use vpool_spill::{
    pn_vkb_vpool_spill_has, pn_vkb_vpool_spill_invalidate_range,
    pn_vkb_vpool_spill_invalidate_serial,
};
pub use write_back::*;

use rt_config::PnLiveControls;
use rt_texture::pool::PnPoolLimit;
use std::ffi::{CString, c_char, c_int, c_void};
use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use vk::{Handle, PushSet, Vk, push_set};

/// What the textures ask the replay for. No callback may be null; each is callable from any thread.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbTexHost {
    /// One log line.
    pub log: unsafe extern "C" fn(line: *const c_char),
    /// One line about something the replay cannot do as the game asks.
    pub red: unsafe extern "C" fn(line: *const c_char),
    /// How often each such line is repeated (`DM_VK_RED_REPEAT`).
    pub red_repeat: unsafe extern "C" fn() -> c_int,
    /// The frame being replayed.
    pub frame: unsafe extern "C" fn() -> u64,
    /// `done(arg)` once the GPU is past `fence`.
    pub after: unsafe extern "C" fn(
        fence: u64,
        done: Option<unsafe extern "C" fn(*mut c_void)>,
        arg: *mut c_void,
    ),
    /// The fence an object still in use by what is being recorded goes after.
    pub retire_fence: unsafe extern "C" fn() -> u64,
    /// A full memory barrier into `cmd`; the site names it in `DM_VK_GPUPROF`'s report.
    pub barrier: unsafe extern "C" fn(cmd: *mut c_void, file: *const c_char, line: c_int),
    /// The memory type among `types` with the properties `want` and none of `avoid`, `UINT32_MAX` = none.
    pub memory_type: unsafe extern "C" fn(types: u32, want: u32, avoid: u32) -> u32,
    /// The `VkBuffer` over guest memory from `addr` on, `addr`'s offset in it and how many of the `len` bytes it holds.
    pub gpu_run:
        unsafe extern "C" fn(addr: u64, len: u64, buffer: *mut u64, offset: *mut u64) -> u64,
    /// Raised when a `VkBuffer` over guest memory was destroyed: an atomic, read where it is.
    pub segments: *const u32,
    /// How guest memory around `addr` is placed, in words.
    pub describe_memory: unsafe extern "C" fn(addr: u64, out: *mut c_char, size: usize),
    /// Shaders may write these bytes of guest memory in what is being recorded.
    pub gpu_writes: unsafe extern "C" fn(addr: u64, len: u64),
    /// Whether `NVNformat` `format`, a BCn one, is decoded on the CPU here: the driver has none or takes it wrongly.
    pub bcn_fallback: unsafe extern "C" fn(nvn_format: c_int) -> c_int,
    /// The image of the texture `serial` and its level `level` in it, kept alive until `drop_image`; null = it has none.
    pub hold_image:
        unsafe extern "C" fn(serial: u64, level: u32, out: *mut PnVkbTexReadImage) -> *mut c_void,
    pub drop_image: unsafe extern "C" fn(image: *mut c_void),
    /// The `VkImage` of a held image, the same until `read_recorded`. 0; or 1 when it is a scaled one, with `rect` (x, y,
    /// width, height of the texture's level 0) in its pixels; -1 when nothing of that lies in it.
    pub read_image:
        unsafe extern "C" fn(image: *mut c_void, rect: *mut i32, handle: *mut u64) -> c_int,
    pub read_recorded: unsafe extern "C" fn(),
    /// Waits for everything submitted; 0 = it did not end.
    pub queue_idle: unsafe extern "C" fn() -> c_int,
    /// Submits `cmd` and waits for its `fence`; 0 = not submitted, 1 = complete, -1 = submitted but completion unknown.
    pub submit_and_wait: unsafe extern "C" fn(cmd: *mut c_void, fence: u64) -> c_int,
    /// `vkCreateComputePipelines` for one pipeline, with the pipeline cache; its `VkResult` or -1, with the nanoseconds it
    /// took. `stop`: it waits for its turn among the background compiles and is not started once this is not zero any more;
    /// null: at once.
    pub compile: unsafe extern "C" fn(
        info: *const c_void,
        in_frame: bool,
        stop: *const c_int,
        pipeline: *mut u64,
        ns: *mut u64,
    ) -> c_int,
    /// The calling thread works beside the frames from now on, under `name`.
    pub background: unsafe extern "C" fn(name: *const c_char),
    /// A descriptor set of the submission being recorded for a `VkDescriptorSetLayout`, 0 = none.
    pub descriptor_set: unsafe extern "C" fn(layout: u64) -> u64,
    /// These bytes of guest memory are written by what is being recorded.
    pub storage_written: unsafe extern "C" fn(addr: u64, len: u64),
    /// Submits what is recorded and waits for it; the recording goes on in the same command buffer. 0 = it did not end, and there may
    /// be no command buffer any more.
    pub flush_wait: unsafe extern "C" fn() -> c_int,
    /// From `on` until off no memory pool of the game's is finalized. Never twice by one thread, and not with the cache's lock held.
    pub pool_use: unsafe extern "C" fn(on: c_int),
    /// The host is about to store into these bytes of guest memory.
    pub before_store: unsafe extern "C" fn(at: *mut c_void, len: usize),
    /// Host-visible memory for good; 0 = there is none.
    pub kept_memory:
        unsafe extern "C" fn(bytes: u64, align: u64, out: *mut PnVkbKeptMemory) -> c_int,
    /// Another pipeline was bound: the draws set all of their state again.
    pub pipeline_changed: unsafe extern "C" fn(),
    pub images: PnVkbImageHost,
    pub upload: PnVkbUploadHost,
    pub writes: PnVkbWriteHost,
    pub write_back: PnVkbWriteBackHost,
    pub lifetime: PnVkbLifetimeHost,
    pub limit: PnVkbLimitHost,
}

/// The device, once it is set up.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbTexDevice {
    pub device: *mut c_void,
    pub physical: *mut c_void,
    /// The queue family everything is submitted to.
    pub queue_family: u32,
    /// The switches that change while a game runs; they live as long as the process.
    pub live: *const PnLiveControls,
    pub max_samplers: u32,
    pub max_aniso: f32,
    pub max_lod_bias: f32,
    pub max_image_1d: u32,
    pub max_image_2d: u32,
    pub max_texel_elements: u32,
    pub texel_buffer_align: u64,
    pub storage_buffer_align: u64,
    /// `maxStorageBufferRange`, and `maxComputeWorkGroupCount` across.
    pub storage_buffer_range: u32,
    pub max_groups: u32,
    /// `samplerFilterMinmax`.
    pub minmax: bool,
    /// A shader can write the blocks of an ASTC image.
    pub astc_image: bool,
    /// ASTC 4x4 images can be sampled.
    pub astc: bool,
    /// `VK_EXT_image_compression_control`, `VK_EXT_memory_budget`.
    pub compression_control: bool,
    pub memory_budget: bool,
    /// Images whose views read raw bits go without lossless compression (`DM_VK_UBWC_RAWVIEW`); images of several sizes at
    /// one address share an allocation (`DM_VK_IMG_FAMILY`).
    pub raw_views: bool,
    pub families: bool,
    /// `DM_VK_MSAA_DOWN`, and the sample counts both colour and depth can be drawn with ([`rt_texture::new_image::msaa_down`]).
    pub msaa_down: i32,
    pub target_samples: u32,
    /// `maxMemoryAllocationCount`.
    pub max_allocations: u32,
    /// The pool's tables can be written after they are bound, and what they can hold.
    pub update_after_bind: bool,
    pub pool_images: PnPoolLimit,
    pub pool_samplers: PnPoolLimit,
    pub pool_storage_images: PnPoolLimit,
    pub pool_buffers: PnPoolLimit,
    /// The most sampler slots wanted (`DM_VK_SAMP_SLOTS`).
    pub sampler_slots: u32,
    /// `maxBoundDescriptorSets`.
    pub max_sets: u32,
    /// `DM_VK_POOL_FB`, `fragmentStoresAndAtomics`, `vertexPipelineStoresAndAtomics`.
    pub pool_reads: bool,
    pub fragment_stores: bool,
    pub vertex_stores: bool,
    /// Sampled D16 arrays go without lossless compression (`PnBackendDefaults::d16_array_uncompressed`).
    pub plain_d16: bool,
    /// `R8G8B8A8_UINT` images go without lossless compression (`PnBackendDefaults::rgba8ui_uncompressed`).
    pub plain_rgba8ui: bool,
    /// The sample counts colour and depth are both drawn with (`VkSampleCountFlags`).
    pub sample_counts: u32,
    /// Passes into one image of some formats without a depth buffer get one of ours (`PnBackendDefaults::scratch_depth`).
    pub scratch_depth: bool,
    /// Arm's proprietary Mali driver (`VK_DRIVER_ID_ARM_PROPRIETARY`).
    pub arm_driver: bool,
    pub fns: PnVkbTexFns,
}

struct Tex {
    host: PnVkbTexHost,
    dev: PnVkbTexDevice,
    vk: Vk,
    push: Option<PushSet>,
}

static TEX: AtomicPtr<Tex> = AtomicPtr::new(std::ptr::null_mut());

/// The device, None before [`pn_vkb_tex_init`].
fn tex() -> Option<&'static Tex> {
    // SAFETY: null or what `pn_vkb_tex_init` leaked.
    unsafe { TEX.load(Ordering::Acquire).as_ref() }
}

/// The replay's callbacks and its device for the crate's other parts, None before [`pn_vkb_tex_init`].
pub(crate) fn replay() -> Option<(&'static PnVkbTexHost, &'static PnVkbTexDevice)> {
    tex().map(|t| (&t.host, &t.dev))
}

/// Create a presentation slot, or a frame generation slot when both acquire outputs are null.
/// The replay owns all handles, including any existing pool passed in.
///
/// # Safety
///
/// The Vulkan functions belong to the replay device. Output addresses point to
/// distinct writable Vulkan handle fields, and the pool is initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_slot_create(
    pool: *mut c_void,
    command: *mut c_void,
    fence: *mut c_void,
    semaphore: *mut c_void,
    acquire: *mut c_void,
    destroy_pool: PnVkbFn,
    destroy_fence: PnVkbFn,
    create_semaphore: PnVkbFn,
    destroy_semaphore: PnVkbFn,
) -> bool {
    let (Some(t), Some(dp), Some(df), Some(cs), Some(ds)) = (
        tex(),
        destroy_pool,
        destroy_fence,
        create_semaphore,
        destroy_semaphore,
    ) else {
        return false;
    };
    // SAFETY: the same device table, with the function types restored from PFN_vkVoidFunction.
    let driver = unsafe {
        slot::Driver {
            create_pool: t.vk.create_command_pool,
            create_fence: t.vk.create_fence,
            allocate: t.vk.allocate_command_buffers,
            destroy_pool: std::mem::transmute::<unsafe extern "C" fn(), slot::Destroy>(dp),
            destroy_fence: std::mem::transmute::<unsafe extern "C" fn(), slot::Destroy>(df),
            create_semaphore: std::mem::transmute::<
                unsafe extern "C" fn(),
                vk::Create<slot::SemaphoreInfo>,
            >(cs),
            destroy_semaphore: std::mem::transmute::<unsafe extern "C" fn(), slot::Destroy>(ds),
        }
    };
    // SAFETY: the caller's handles are written only after complete success.
    unsafe {
        let pool = pool.cast::<u64>();
        let Ok(made) = driver.create(
            t.dev.device,
            t.dev.queue_family,
            *pool,
            !semaphore.is_null(),
        ) else {
            return false;
        };
        *pool = made.pool;
        *command.cast::<Handle>() = made.command;
        *fence.cast::<u64>() = made.fence;
        if !semaphore.is_null() {
            *semaphore.cast::<u64>() = made.semaphore;
            *acquire.cast::<u64>() = made.acquire;
        }
    }
    true
}

/// Start recording before acquiring a new image. No new acquire or queue submission is allowed on failure.
///
/// # Safety
///
/// The slot has finished its last submission. For presentation, semaphore points to its
/// writable acquire handle and create_semaphore is vkCreateSemaphore on the same device.
/// Frame generation passes null for both.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_slot_begin(
    command: *mut c_void,
    fence: u64,
    semaphore: *mut c_void,
    create_semaphore: PnVkbFn,
) -> i32 {
    let Some(t) = tex() else {
        return -3; // VK_ERROR_INITIALIZATION_FAILED
    };
    // SAFETY: null for frame generation or the exclusively owned acquire handle.
    if let Some(acquire) = unsafe { semaphore.cast::<u64>().as_mut() } {
        let Some(create) = create_semaphore else {
            return -3;
        };
        // SAFETY: restore vkCreateSemaphore from PFN_vkVoidFunction as in pn_vkb_slot_create.
        let create = unsafe {
            std::mem::transmute::<unsafe extern "C" fn(), vk::Create<slot::SemaphoreInfo>>(create)
        };
        if let Err(r) = slot::ensure_acquire(t.dev.device, acquire, create) {
            return r;
        }
    }
    let recorder = slot::Recording {
        reset: t.vk.reset_command_buffer,
        begin: t.vk.begin_command_buffer,
        reset_fences: t.vk.reset_fences,
    };
    // SAFETY: the caller has exclusive use of this completed slot.
    unsafe { recorder.start(t.dev.device, command, fence) }
}

/// Hands over the replay's callbacks and its device, before anything here is asked for a Vulkan object. false = a function
/// is missing.
///
/// # Safety
///
/// Both point to what their types say; the device's functions are the Vulkan ones they are named after.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_init(
    host: *const PnVkbTexHost,
    dev: *const PnVkbTexDevice,
) -> bool {
    // SAFETY: as documented.
    let (host, dev) = unsafe { (*host, *dev) };
    // SAFETY: as documented.
    let Some(vk) = (unsafe { Vk::load(&dev.fns) }) else {
        return false;
    };
    // SAFETY: as documented.
    let push = unsafe { push_set(dev.fns.cmd_push_set) };
    // SAFETY: the cache, which nothing uses before its device is there; without a lock the queue is only read (`is_empty`).
    unsafe { (*lifetime::cache()).write_backs() };
    // kept for good: another thread may be using the one before, and a process sets up one device
    TEX.store(
        Box::into_raw(Box::new(Tex {
            host,
            dev,
            vk,
            push,
        })),
        Ordering::Release,
    );
    true
}

impl Tex {
    fn device(&self) -> Handle {
        self.dev.device
    }

    fn live(&self) -> Option<&PnLiveControls> {
        // SAFETY: null or the process's controls, which are atomics.
        unsafe { self.dev.live.as_ref() }
    }

    fn frame(&self) -> u64 {
        // SAFETY: a plain query, as the others here.
        unsafe { (self.host.frame)() }
    }

    #[cold]
    fn log(&self, line: String) {
        if let Ok(line) = CString::new(line) {
            // SAFETY: a NUL-terminated text that outlives the call.
            unsafe { (self.host.log)(line.as_ptr()) }
        }
    }

    /// The first `times` calls with one `said` log what the replay cannot do.
    #[cold]
    #[inline(never)]
    fn red(&self, said: &AtomicI32, times: i32, line: impl FnOnce() -> String) {
        if said.fetch_add(1, Ordering::Relaxed) < times
            && let Ok(line) = CString::new(line())
        {
            // SAFETY: as `log`.
            unsafe { (self.host.red)(line.as_ptr()) }
        }
    }

    /// [`Self::red`] for a line that is logged once, or as often as `DM_VK_RED_REPEAT` asks.
    #[cold]
    fn red_once(&self, said: &AtomicI32, line: impl FnOnce() -> String) {
        // SAFETY: a plain query.
        self.red(said, unsafe { (self.host.red_repeat)() }, line);
    }

    /// `done(arg)` once the GPU is past what is being recorded.
    fn retire(&self, done: unsafe extern "C" fn(*mut c_void), arg: *mut c_void) {
        // SAFETY: the callback takes the argument it is given here.
        unsafe { (self.host.after)((self.host.retire_fence)(), Some(done), arg) }
    }
}

/// `text` cut to what `out` has room for (`size` bytes with the NUL).
///
/// # Safety
/// `out` has that room.
pub(crate) unsafe fn write_text(text: &str, out: *mut c_char, size: usize) {
    let Some(room) = size.checked_sub(1) else {
        return;
    };
    let n = text.len().min(room);
    // SAFETY: at most `size` bytes with the NUL.
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr().cast(), out, n);
        *out.add(n) = 0;
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
