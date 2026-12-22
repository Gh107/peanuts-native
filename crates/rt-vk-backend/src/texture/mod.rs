// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The textures' Vulkan objects: samplers ([`samplers`]) and buffer textures ([`buffers`]).
//!
//! What to make, and what is kept of it, `rt-texture` decides; here it is made, recorded and given back. The replay hands
//! over the device once ([`pn_vkb_tex_init`]).

mod buffers;
mod samplers;
mod vk;

pub use buffers::*;
pub use samplers::*;
pub use vk::{PnVkbFn, PnVkbTexFns};

use rt_config::PnLiveControls;
use std::ffi::{CString, c_char, c_int, c_void};
use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use vk::{Handle, Vk};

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
    /// `VkFormatFeatureFlags` of an image in `format`.
    pub image_features: unsafe extern "C" fn(format: i32) -> u32,
    /// The buffer texture registered as `id`: where its elements are, how many and their `NVNformat`; 0 = there is none.
    pub buffer_texture: unsafe extern "C" fn(
        id: c_int,
        addr: *mut u64,
        elems: *mut u32,
        nvn_format: *mut c_int,
    ) -> c_int,
    /// What an `NVNformat` is on this device; 0 = nothing (logged once per format).
    pub format: unsafe extern "C" fn(nvn_format: c_int, out: *mut PnVkbTexFormat) -> c_int,
}

/// An NVN format on this device: `vka.h`'s `vka_fmt`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbTexFormat {
    /// `VkFormat` an image is made in (an sRGB format's raw twin).
    pub format: i32,
    /// `VkFormat` it is viewed in.
    pub view: i32,
    /// `PnFormatPlan::kind`.
    pub kind: u8,
    pub srgb: u8,
    /// Bytes, width and height of a texel block.
    pub bytes: u8,
    pub block_w: u8,
    pub block_h: u8,
}

/// The device, once it is set up.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbTexDevice {
    pub device: *mut c_void,
    pub physical: *mut c_void,
    /// The switches that change while a game runs; they live as long as the process.
    pub live: *const PnLiveControls,
    pub max_samplers: u32,
    pub max_aniso: f32,
    pub max_lod_bias: f32,
    pub max_image_1d: u32,
    pub max_image_2d: u32,
    pub max_texel_elements: u32,
    pub texel_buffer_align: u64,
    /// `samplerFilterMinmax`.
    pub minmax: bool,
    pub fns: PnVkbTexFns,
}

struct Tex {
    host: PnVkbTexHost,
    dev: PnVkbTexDevice,
    vk: Vk,
}

static TEX: AtomicPtr<Tex> = AtomicPtr::new(std::ptr::null_mut());

/// The device, None before [`pn_vkb_tex_init`].
fn tex() -> Option<&'static Tex> {
    // SAFETY: null or what `pn_vkb_tex_init` leaked.
    unsafe { TEX.load(Ordering::Acquire).as_ref() }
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
    // kept for good: another thread may be using the one before, and a process sets up one device
    TEX.store(
        Box::into_raw(Box::new(Tex { host, dev, vk })),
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

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
