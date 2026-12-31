// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! LSFG 4 as a frame generation backend of the replay (`vka_fg_backend.h`): the programs come from the player's own
//! `Lossless.dll`, what they do in which order says `rt-framegen`, here they become pipelines ([`kernels`]) and commands
//! ([`chain`]). `vka_framegen.c` keeps the copy of the game frame, the submission, the pacing and the present.

mod chain;
mod kernels;
mod load;
mod lsfg31;
#[cfg(test)]
mod tests;
mod times;
mod zerofg;
pub use zerofg::*;
/// cbindgen:ignore
pub(crate) mod vk;

use crate::texture::{PnVkbTexHost, replay};
use chain::{Chain, MAX_GENERATED};
use kernels::{Kernels, translated};
use load::{Loading, say, start};
pub use lsfg31::*;
use rt_framegen::lsfg4::{AutoFlow, flow_for};
use rt_framegen::{PN_LSFG4_PROGRAMS, PnPeStatus, read_dll_file, read_lsfg4};
use rt_texture::image::PnTexImg;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr::null;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use vk::*;

/// Command buffers in flight: as many as `vka_framegen.c` has.
const SLOTS: usize = 3;

/// What LSFG 4 needs to know of the device beside what the textures know (`pn_vkb_tex_init`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbFgDevice {
    /// `vkGetDeviceProcAddr`
    pub get_proc: Option<
        unsafe extern "C" fn(device: *mut c_void, name: *const c_char) -> crate::texture::PnVkbFn,
    >,
    /// The path of the player's `Lossless.dll`, null = there is none.
    pub dll: *const c_char,
    /// `shaderFloat16`: without it LSFG 4 computes with 32 bits.
    pub halves: bool,
    /// LSFG 3.1 uses the reported feature even when LSFG 4 is forced to FP32.
    pub float16: bool,
    pub extended_formats: bool,
    pub null_descriptor: bool,
    pub force_dummy: bool,
    /// Optimal tiling features common to R8, RGBA8 and RGBA16F.
    pub formats: u32,
    /// `shaderStorageImageWriteWithoutFormat`, which it cannot do without.
    pub any_format_writes: bool,
    /// `maxComputeWorkGroupInvocations`, `maxComputeSharedMemorySize`, `maxPerStageDescriptorStorageImages`.
    pub group_threads: u32,
    pub shared_bytes: u32,
    pub storage_images: u32,
    /// `minUniformBufferOffsetAlignment`
    pub uniform_align: u64,
    /// `timestampPeriod`, and `timestampValidBits` of the replay's queue: 0 = it has none.
    pub timestamp_ns: f32,
    pub timestamp_bits: u32,
}

/// `VkExtent2D`
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbFgSize {
    pub width: u32,
    pub height: u32,
}

/// The device as the parts here use it.
#[derive(Clone, Copy)]
struct Gpu {
    host: &'static PnVkbTexHost,
    device: Handle,
    vk: Vk,
    /// Outside the picture black, or the edge's colour.
    samplers: [u64; 2],
    slots: usize,
    uniform_align: u64,
    timestamp_ns: f32,
    timestamp_bits: u32,
}

// SAFETY: the device's handle, functions of the C ABI and numbers. Vulkan lets every thread make objects of a device.
unsafe impl Send for Gpu {}
// SAFETY: as above; nothing in it changes once it is made, and the callbacks may be called from any thread.
unsafe impl Sync for Gpu {}

impl Gpu {
    fn log(&self, line: String) {
        if let Ok(line) = CString::new(line) {
            // SAFETY: a text that ends in zero and outlives the call.
            unsafe { (self.host.log)(line.as_ptr()) }
        }
    }

    fn red(&self, line: String) {
        if let Ok(line) = CString::new(line) {
            // SAFETY: as `log`.
            unsafe { (self.host.red)(line.as_ptr()) }
        }
    }

    fn allocate(&self, size: u64, types: u32, want: u32) -> Result<u64, i32> {
        const OUT_OF_DEVICE_MEMORY: i32 = -2;
        // SAFETY: a plain query.
        let memory_type = unsafe { (self.host.memory_type)(types, want, 0) };
        if memory_type == u32::MAX {
            return Err(OUT_OF_DEVICE_MEMORY);
        }
        let info = AllocateInfo {
            size,
            memory_type,
            ..Default::default()
        };
        make(self.device, self.vk.allocate_memory, &info)
    }

    /// The pipeline and the nanoseconds the driver took, through the replay's pipeline cache and its compile guard.
    fn pipeline(&self, layout: u64, code: &[u32]) -> Result<(u64, u64), i32> {
        const GO: c_int = 0;
        static NEVER_STOPPED: c_int = GO;
        let shader = ShaderInfo {
            size: size_of_val(code),
            code: code.as_ptr(),
            ..Default::default()
        };
        let module = make(self.device, self.vk.create_shader, &shader)?;
        let info = ComputePipelineInfo {
            stage: ShaderStage {
                stage: STAGE_SHADER_COMPUTE,
                module,
                name: c"main".as_ptr(),
                ..Default::default()
            },
            layout,
            base_index: -1,
            ..Default::default()
        };
        let (mut pipeline, mut ns) = (0, 0);
        // SAFETY: a complete description that outlives the call; the module is needed for the compile alone.
        let r = unsafe {
            let what = std::ptr::from_ref(&info).cast();
            // through the gate of the background compiles, after those a draw waits for: no frame waits for these
            let _main = crate::pipeline::cache::read_main_if(crate::pipeline::cache::handle());
            let r = (self.host.compile)(what, false, &NEVER_STOPPED, &mut pipeline, &mut ns);
            drop(_main);
            (self.vk.destroy_shader)(self.device, module, null());
            r
        };
        if r == 0 { Ok((pipeline, ns)) } else { Err(r) }
    }

    /// Linear everywhere; outside the picture black without alpha, or the edge's colour.
    fn make_samplers(&mut self) -> Result<(), i32> {
        const CLAMP_TO_EDGE: i32 = 2;
        const CLAMP_TO_BORDER: i32 = 3;
        for (n, wrap) in [CLAMP_TO_BORDER, CLAMP_TO_EDGE].into_iter().enumerate() {
            let info = SamplerInfo {
                mag: 1,
                min: 1,
                mip: 1,
                wrap: [wrap; 3],
                max_lod: 1000.0,
                ..Default::default()
            };
            self.samplers[n] = make(self.device, self.vk.create_sampler, &info)?;
        }
        Ok(())
    }

    /// What `access` wrote in the stages `from` is seen by `to_access` in the stages `to`.
    fn barrier(&self, cmd: Handle, from: u32, access: u32, to: u32, to_access: u32) {
        let all = MemoryBarrier {
            src_access: access,
            dst_access: to_access,
            ..Default::default()
        };
        // SAFETY: a command buffer being recorded outside a pass.
        unsafe {
            (self.vk.cmd_pipeline_barrier)(cmd, from, to, 0, 1, &all, 0, null(), 0, null());
        }
    }
}

/// The device and the pipelines, kept for good as the device is.
type Loaded = &'static (Gpu, Kernels);

/// LSFG 4. Once ready it stays: switching back to it in a game reads and compiles nothing again.
static LOADING: Mutex<Loading<Loaded>> = Mutex::new(Loading::Not);
/// The pipelines made so far.
static MADE: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
struct Lsfg4 {
    loaded: Option<Loaded>,
    chain: Option<Chain>,
    /// The motion's resolution when the player leaves it to the time it takes, and the pictures it was chosen for.
    auto: Option<(AutoFlow, [u32; 2])>,
}

static LSFG4: Mutex<Lsfg4> = Mutex::new(Lsfg4 {
    loaded: None,
    chain: None,
    auto: None,
});
static DEVICE: Mutex<Option<Device>> = Mutex::new(None);

#[derive(Clone)]
struct Device {
    own: PnVkbFgDevice,
    dll: Option<CString>,
}

// SAFETY: numbers, a function of the C ABI, and a copy of the path (`own.dll` is not read any more).
unsafe impl Send for Device {}

impl Device {
    /// The path of the player's DLL, None when there is none.
    fn dll() -> Option<String> {
        let path = lock(&DEVICE).as_ref()?.dll.clone()?;
        Some(path.to_string_lossy().into_owned()).filter(|p| !p.is_empty())
    }
}

const NO_DLL: &str = "no Lossless.dll (the launcher looks in Documents/Emulation/bios, Switch2 and the app's files; or \
                      pick it in the launcher)";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Everything LSFG 4 needs before it knows a picture's size, or why there is none. Runs on a thread of its own: it takes
/// the driver seconds, and the present waits for nobody. What it has made by the time it fails it gives back.
fn open() -> Result<Loaded, String> {
    let known = lock(&DEVICE).clone();
    let (Some(Device { own, .. }), Some((host, dev))) = (known, replay()) else {
        return Err("the device is not set up yet".into());
    };
    // SAFETY: the callback names the calling thread.
    unsafe { (host.background)(c"fg-load".as_ptr()) }
    let get = own.get_proc.ok_or("no vkGetDeviceProcAddr")?;
    // SAFETY: the replay's table and Vulkan's own function, both of this device.
    let vk =
        unsafe { Vk::load(&dev.fns, dev.device, get) }.ok_or("a Vulkan function is missing")?;
    if !own.any_format_writes {
        return Err("the GPU lacks shaderStorageImageWriteWithoutFormat (LSFG 4)".into());
    }
    for (format, name) in [
        (FORMAT_R8G8B8A8_UNORM, "RGBA8"),
        (FORMAT_R16G16_SFLOAT, "RG16F"),
        (FORMAT_R16_SFLOAT, "R16F"),
        (FORMAT_R8_UNORM, "R8"),
    ] {
        const NEEDS: u32 = FEATURE_SAMPLED | FEATURE_STORAGE | FEATURE_LINEAR;
        let mut p = FormatProperties::default();
        // SAFETY: a plain query.
        unsafe { (vk.format_properties)(dev.physical, format, &mut p) }
        if p.optimal & NEEDS != NEEDS {
            return Err(format!(
                "the GPU lacks filtered storage images of {name} (LSFG 4)"
            ));
        }
    }
    let path = Device::dll().ok_or(NO_DLL)?;
    let start = std::time::Instant::now();
    let bad = |s: PnPeStatus| format!("{path}: {}", s.text());
    let data = read_dll_file(std::path::Path::new(&path)).map_err(bad)?;
    let programs = translated(&own, &read_lsfg4(&data).map_err(bad)?)?;
    let mut gpu = Gpu {
        host,
        device: dev.device,
        vk,
        samplers: [0; 2],
        slots: SLOTS,
        uniform_align: own.uniform_align,
        timestamp_ns: own.timestamp_ns,
        timestamp_bits: own.timestamp_bits,
    };
    gpu.log(format!(
        "frame generation: LSFG 4 from {path}, {} bits, read and translated in {:.0} ms; the driver makes its pipelines now",
        if own.halves { 16 } else { 32 },
        start.elapsed().as_secs_f64() * 1e3
    ));
    let made = gpu
        .make_samplers()
        .map_err(|r| format!("LSFG 4's samplers: {r}"));
    let kernels =
        made.and_then(|()| Kernels::new(&gpu, programs, |n| MADE.store(n, Ordering::Relaxed)));
    match kernels {
        Ok(k) => Ok(Box::leak(Box::new((gpu, k)))),
        Err(e) => {
            for s in gpu.samplers {
                // SAFETY: made by this device and not used yet; Vulkan takes 0 for nothing.
                unsafe { (gpu.vk.destroy_sampler)(gpu.device, s, null()) }
            }
            Err(e)
        }
    }
}

/// Hands over the device and the path of the DLL before one of the LSFGs is loaded. Both are copied.
///
/// # Safety
///
/// `device` points to what its type says; its path is null or ends in zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_fg_device(device: *const PnVkbFgDevice) {
    // SAFETY: as documented.
    let own = unsafe { *device };
    // SAFETY: as documented.
    let dll = (!own.dll.is_null()).then(|| unsafe { CStr::from_ptr(own.dll) }.to_owned());
    *lock(&DEVICE) = Some(Device { own, dll });
}

/// Starts to load LSFG 4 where that is not done or running; [`ready`] says what became of it.
unsafe extern "C" fn load(why: *mut c_char, size: c_int) -> c_int {
    if !matches!(*lock(&LOADING), Loading::Running) {
        MADE.store(0, Ordering::Relaxed);
    }
    match start(&LOADING, open) {
        Ok(()) => 1,
        Err(e) => {
            // SAFETY: the caller's text and its size.
            unsafe { say(why, size, &e) }
            0
        }
    }
}

/// 1: it can build. 0: not yet, -1: it cannot; `why` says how far it is or what is missing.
unsafe extern "C" fn ready(why: *mut c_char, size: c_int) -> c_int {
    let (text, answer) = match &*lock(&LOADING) {
        Loading::Ready(loaded) => {
            lock(&LSFG4).loaded = Some(loaded);
            return 1;
        }
        Loading::Failed(e) => (e.clone(), -1),
        _ => {
            let made = MADE.load(Ordering::Relaxed);
            let all = PN_LSFG4_PROGRAMS;
            (format!("getting ready, {made} of {all} shaders"), 0)
        }
    };
    // SAFETY: the caller's text and its size.
    unsafe { say(why, size, &text) }
    answer
}

unsafe extern "C" fn build(
    size: PnVkbFgSize,
    flow: c_int,
    outputs: *const *const PnTexImg,
    views: *const u64,
) -> c_int {
    let mut own = lock(&LSFG4);
    let Some((gpu, kernels)) = own.loaded else {
        return 0;
    };
    // SAFETY: the caller gives as many images and views as frames are generated at the most.
    let (images, views) = unsafe {
        let outputs = std::slice::from_raw_parts(outputs, MAX_GENERATED);
        let image = |n: usize| (*outputs[n]).img as u64;
        ([image(0), image(1), image(2)], *views.cast())
    };
    let size = [size.width, size.height];
    let flow = flow_for(size, flow.clamp(25, 100) as u32);
    if let Some((auto, of)) = &mut own.auto
        && *of != size
    {
        auto.resized();
        *of = size;
    }
    match Chain::new(gpu, kernels, size, flow, images, views) {
        Ok(chain) => {
            own.chain = Some(chain);
            1
        }
        Err(e) => {
            gpu.red(format!("frame generation: {e}"));
            0
        }
    }
}

/// The motion's resolution in percent when the player leaves it open: the highest whose measured time fits a fifth of
/// the time between two game frames and does not slow the game down. `now_s`: seconds between two game frames.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_fg_auto_flow(now_s: f64) -> u32 {
    let mut own = lock(&LSFG4);
    let measured = own.chain.as_mut().and_then(Chain::measured);
    let (auto, _) = own.auto.get_or_insert_default();
    let (Some(m), true) = (measured, now_s > 0.0) else {
        return auto.percent();
    };
    let over = auto.over(m, now_s * 1e3);
    let changed = auto.measured(m, now_s * 1e3);
    let flow = auto.percent();
    if changed && let Some((gpu, _)) = own.loaded {
        gpu.log(format!(
            "frame generation: motion estimation now at {flow} % ({:.1} ms of the GPU's time so far, {:.1} ms between \
             two game frames)",
            m.pair_ms + m.each_ms * m.generated,
            now_s * 1e3
        ));
    }
    if let (Some(share), Some((gpu, _))) = (over, own.loaded) {
        gpu.log(format!(
            "frame generation: LSFG 4 takes the GPU {:.1} ms even at {flow} %, more than the {share:.1} ms meant for it of \
             the {:.1} ms between two game frames: the game may run slower with it",
            m.pair_ms + m.each_ms * m.generated,
            now_s * 1e3
        ));
    }
    flow
}

/// Runs `f` on the chain there is.
fn with<R>(f: impl FnOnce(&Gpu, &Kernels, &mut Chain) -> R) -> Option<R> {
    let mut own = lock(&LSFG4);
    let Lsfg4 { loaded, chain, .. } = &mut *own;
    let (gpu, kernels) = (*loaded)?;
    Some(f(gpu, kernels, chain.as_mut()?))
}

unsafe extern "C" fn begin(cmd: *mut c_void) {
    with(|gpu, _, chain| chain.begin(gpu, cmd));
}

unsafe extern "C" fn input(count: u64) -> u64 {
    with(|_, _, chain| chain.input(count)).unwrap_or(0)
}

unsafe extern "C" fn record(
    cmd: *mut c_void,
    slot: u32,
    count: u64,
    _warm: c_int,
    wanted: usize,
) -> usize {
    let slot = slot as usize % SLOTS;
    with(|gpu, kernels, chain| chain.record(gpu, kernels, cmd, slot, count, wanted)).unwrap_or(0)
}

unsafe extern "C" fn free() {
    with(|gpu, _, chain| chain.free(gpu));
    lock(&LSFG4).chain = None;
}

/// `lsfg_dbg_img` (`lsfg/lsfg.h`): an image `DM_LSFG_DUMP` writes out.
#[repr(C)]
pub struct PnVkbFgDebugImage {
    pub image: u64,
    pub size: PnVkbFgSize,
    pub format: i32,
    pub layout: i32,
    pub name: *const c_char,
}

/// The two game frames, named as LSFG 3.1's: game frame `count` is `in<count & 1>`, the other is the one before it.
unsafe extern "C" fn debug_images(out: *mut PnVkbFgDebugImage, max: c_int) -> c_int {
    let Some((images, [width, height])) = with(|_, _, chain| chain.frames()).flatten() else {
        return 0;
    };
    let mut n = 0;
    for (image, name) in images.into_iter().zip([c"in0", c"in1"]) {
        if n >= max {
            break;
        }
        // SAFETY: the caller's array has room for `max` images.
        unsafe {
            out.add(n as usize).write(PnVkbFgDebugImage {
                image,
                size: PnVkbFgSize { width, height },
                format: FORMAT_R8G8B8A8_UNORM,
                layout: LAYOUT_GENERAL,
                name: name.as_ptr(),
            });
        }
        n += 1;
    }
    n
}

/// `vka_fg_backend` (`vka_fg_backend.h`): handles are pointers there and numbers here, of the same 64 bits.
#[repr(C)]
pub struct PnVkbFgBackend {
    name: *const c_char,
    slots: c_int,
    uses_flow: c_int,
    load: unsafe extern "C" fn(*mut c_char, c_int) -> c_int,
    ready: Option<unsafe extern "C" fn(*mut c_char, c_int) -> c_int>,
    build: unsafe extern "C" fn(PnVkbFgSize, c_int, *const *const PnTexImg, *const u64) -> c_int,
    begin: unsafe extern "C" fn(*mut c_void),
    input: unsafe extern "C" fn(u64) -> u64,
    record: unsafe extern "C" fn(*mut c_void, u32, u64, c_int, usize) -> usize,
    free: unsafe extern "C" fn(),
    debug_images: Option<unsafe extern "C" fn(*mut PnVkbFgDebugImage, c_int) -> c_int>,
}

// SAFETY: constants and functions that lock what they share.
unsafe impl Sync for PnVkbFgBackend {}

#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)] // the C name
pub static vka_fg_lsfg4: PnVkbFgBackend = PnVkbFgBackend {
    name: c"lsfg4".as_ptr(),
    slots: SLOTS as c_int,
    uses_flow: 1,
    load,
    ready: Some(ready),
    build,
    begin,
    input,
    record,
    free,
    debug_images: Some(debug_images),
};

fn message(error: bool, line: String) {
    if let (Some((host, _)), Ok(line)) = (replay(), CString::new(line)) {
        let print = if error { host.red } else { host.log };
        // SAFETY: the message outlives the call.
        unsafe { print(line.as_ptr()) }
    }
}
