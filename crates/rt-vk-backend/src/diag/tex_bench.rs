// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a frame with many new textures costs the thread that records it, without a game: `examples/tex_bench.rs` runs it on
//! the device's own Vulkan driver. A part of [`crate::texture`], whose Vulkan table it uses.
//!
//! Every frame makes images as the replay does (`pn_vkb_tex_image_new`), of the formats and sizes of a frame of Xenoblade
//! Chronicles 2 on a Mali-G925 (`peanuts-docs/reference/rendering.md`, "Many new BCn textures in one frame"), writes them into
//! a ring of storage as a streaming pool does, uploads them (`pn_vkb_tex_encode` where the GPU has ASTC and no BCn, else
//! `pn_vkb_tex_upload`), writes a part of the older ones again, and sends it all in one submission. The time is split by phase.
//! The blocks are made up: ends close to each other, any weights.

use super::vk::*;
use super::{
    PnVkbFn, PnVkbKeptMemory, PnVkbNewImage, PnVkbNewImageBytes, PnVkbTexDevice, PnVkbTexFns,
    PnVkbTexHost, forget_encoded, pn_vkb_tex_batch_end, pn_vkb_tex_encode, pn_vkb_tex_format,
    pn_vkb_tex_image_destroy, pn_vkb_tex_image_new, pn_vkb_tex_init, pn_vkb_tex_upload,
};
use rt_config::PnLiveControls;
use rt_ir::objects::PnNvnTexture;
use rt_texture::format::PnFormatPlan;
use rt_texture::image::{PnTexImg, PnTexMemory};
use rt_texture::layout::{pn_tex_layout, target};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::{MaybeUninit, size_of, transmute, transmute_copy, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::Instant;

/// `NVNformat`, width and height: sixteen of them are 1.7 MB of ASTC blocks with their levels.
const MIX: [(i32, u32, u32); 16] = [
    (0x42, 256, 256),
    (0x4B, 4, 4),
    (0x42, 128, 64),
    (0x44, 256, 256),
    (0x42, 512, 512),
    (0x4B, 128, 128),
    (0x4D, 256, 256),
    (0x42, 64, 64),
    (0x4B, 512, 512),
    (0x42, 256, 256),
    (0x49, 64, 128),
    (0x4D, 128, 128),
    (0x42, 512, 256),
    (0x4B, 256, 256),
    (0x44, 128, 128),
    (0x42, 64, 32),
];
/// The storage the textures go round in.
const RING: usize = 192 << 20;
const STAGING: u64 = 192 << 20;
const IMAGE_BLOCK: u64 = 64 << 20;

/// What to run.
#[derive(Clone, Copy)]
pub struct TexBench {
    pub frames: usize,
    /// New textures a frame, and older ones written again.
    pub new: usize,
    pub again: usize,
    /// How many different textures there are: a game that streams writes the same ones again and again.
    pub distinct: usize,
    /// The `VkPhysicalDevice` to use, by its number.
    pub device: usize,
    /// 1: the CPU encodes BCn as ASTC on a GPU that has BCn as well. Into BC7 images when it has no ASTC, which nothing reads.
    pub encode: usize,
    /// Only textures of this `NVNformat`, `side` texels wide and high; 0: those of a frame of the game.
    pub format: usize,
    pub side: usize,
}

impl Default for TexBench {
    fn default() -> Self {
        TexBench {
            frames: 60,
            new: 160,
            again: 130,
            distinct: 2000,
            device: 0,
            encode: 0,
            format: 0,
            side: 0,
        }
    }
}

/// The memory images lie in.
struct Blocks {
    /// This frame's.
    taken: Vec<u64>,
    /// How much of the last one is taken.
    end: u64,
    /// Those the GPU is done with.
    spare: Vec<u64>,
}

static LIVE: LazyLock<PnLiveControls> = LazyLock::new(Default::default);
/// Of the device's memory: the type for images and staging.
static TYPES: [AtomicU32; 32] = [const { AtomicU32::new(0) }; 32];
static N_TYPES: AtomicU32 = AtomicU32::new(0);
static STAGE: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static IS_BATCH: AtomicI32 = AtomicI32::new(1);
static BLOCKS: Mutex<Blocks> = Mutex::new(Blocks {
    taken: Vec::new(),
    end: 0,
    spare: Vec::new(),
});
static ALLOCATE: OnceLock<(usize, usize, usize)> = OnceLock::new();

unsafe extern "C" fn nothing() -> u64 {
    0
}

unsafe extern "C" fn say(line: *const c_char) {
    // SAFETY: a line of the textures'.
    eprintln!("  {}", unsafe { CStr::from_ptr(line) }.to_string_lossy());
}

unsafe extern "C" fn memory_type(types: u32, want: u32, avoid: u32) -> u32 {
    let n = N_TYPES.load(Relaxed);
    let fits = |&i: &u32| {
        let flags = TYPES[i as usize].load(Relaxed);
        types & (1 << i) != 0 && flags & want == want && flags & avoid == 0
    };
    (0..n).find(fits).unwrap_or(u32::MAX)
}

/// Images one behind the other in large blocks, as the replay's (`vka_mem.c`).
unsafe extern "C" fn bind_own(
    image: u64,
    kind: u32,
    needs: *const c_void,
    m: *mut PnTexMemory,
) -> i32 {
    // SAFETY: the callback's contract, and the functions `run` found.
    unsafe {
        let needs = &*needs.cast::<MemoryRequirements>();
        let &(device, allocate, bind) = ALLOCATE.get().expect("set before");
        let allocate: Create<AllocateInfo> = transmute(allocate);
        let bind: unsafe extern "C" fn(Handle, u64, u64, u64) -> i32 = transmute(bind);
        let mut blocks = BLOCKS.lock().unwrap();
        let mut at = blocks.end.next_multiple_of(needs.alignment.max(1));
        if blocks.taken.is_empty() || at + needs.size > IMAGE_BLOCK {
            let info = AllocateInfo {
                size: IMAGE_BLOCK,
                memory_type: kind,
                ..Default::default()
            };
            let block = match blocks.spare.pop() {
                Some(block) => Ok(block),
                None => Vk::make(device as Handle, allocate, &info),
            };
            match block {
                Ok(block) => blocks.taken.push(block),
                Err(r) => return r,
            }
            at = 0;
        }
        blocks.end = at + needs.size;
        let block = *blocks.taken.last().unwrap();
        *m = zeroed();
        ((*m).dm, (*m).off, (*m).size) = (block as *mut _, at, needs.size);
        bind(device as Handle, image, block, at)
    }
}

unsafe extern "C" fn scratch(bytes: u64, align: u64, out: *mut PnVkbKeptMemory) -> c_int {
    let [buffer, ptr, end] = &STAGE;
    let offset = end.load(Relaxed).next_multiple_of(align.max(16));
    if offset + bytes > STAGING {
        return 0;
    }
    end.store(offset + bytes, Relaxed);
    // SAFETY: the caller's; the buffer is mapped as long as the process lives.
    unsafe {
        *out = PnVkbKeptMemory {
            buffer: buffer.load(Relaxed),
            offset,
            ptr: (ptr.load(Relaxed) + offset) as *mut u8,
        };
    }
    1
}

unsafe extern "C" fn go_on(cmd: *mut c_void) -> *mut c_void {
    cmd
}

unsafe extern "C" fn is_batch(_: *mut c_void) -> c_int {
    IS_BATCH.load(Relaxed)
}

unsafe extern "C" fn yes() -> c_int {
    1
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

type GetProc = unsafe extern "C" fn(Handle, *const c_char) -> PnVkbFn;

/// The Vulkan function `name` as its type.
///
/// # Safety
/// `F` is a pointer to that function.
unsafe fn function<F: Copy>(get: GetProc, of: Handle, name: &CStr) -> F {
    // SAFETY: a query; the caller's contract.
    unsafe {
        let f = get(of, name.as_ptr()).unwrap_or_else(|| panic!("no {name:?}"));
        const { assert!(size_of::<F>() == size_of::<usize>()) };
        transmute_copy(&f)
    }
}

info!(
    /// `VkInstanceCreateInfo`.
    InstanceInfo = 1 {
        flags: u32,
        app: *const AppInfo,
        layers: u32,
        layer: *const c_void,
        extensions: u32,
        extension: *const c_void,
    }
);
info!(
    /// `VkApplicationInfo`.
    AppInfo = 0 {
        name: *const c_char,
        version: u32,
        engine: *const c_char,
        engine_version: u32,
        api: u32,
    }
);
info!(
    /// `VkDeviceQueueCreateInfo`.
    QueueInfo = 2 {
        flags: u32,
        family: u32,
        count: u32,
        priorities: *const f32,
    }
);
info!(
    /// `VkDeviceCreateInfo`.
    DeviceInfo = 3 {
        flags: u32,
        queues: u32,
        queue: *const QueueInfo,
        layers: u32,
        layer: *const c_void,
        extensions: u32,
        extension: *const c_void,
        features: *const [u32; 55],
    }
);
info!(
    /// `VkSubmitInfo`.
    SubmitInfo = 4 {
        waits: u32,
        wait: *const u64,
        stages: *const u32,
        commands: u32,
        command: *const Handle,
        signals: u32,
        signal: *const u64,
    }
);

struct Gpu {
    vk: Vk,
    device: Handle,
    queue: Handle,
    submit: unsafe extern "C" fn(Handle, u32, *const SubmitInfo, u64) -> i32,
    wait: unsafe extern "C" fn(Handle, u32, *const u64, u32, u64) -> i32,
    cmd: Handle,
    fence: u64,
    bcn: bool,
    astc: bool,
}

/// `VkPhysicalDeviceMemoryProperties`' types: flags and heap each.
type MemoryTypes = [u32; 1 + 2 * 32 + 1 + 4 * 16];

fn open(number: usize) -> Gpu {
    // SAFETY: the loader's own functions, each called with its type and structures of this function; what is made lives as
    // long as the process.
    unsafe {
        let library = [c"libvulkan.so", c"libvulkan.so.1"]
            .into_iter()
            .map(|name| libc::dlopen(name.as_ptr(), libc::RTLD_NOW))
            .find(|l| !l.is_null())
            .expect("no libvulkan.so");
        let get = libc::dlsym(library, c"vkGetInstanceProcAddr".as_ptr());
        assert!(!get.is_null(), "no vkGetInstanceProcAddr");
        let get: GetProc = transmute(get);
        let app = AppInfo {
            api: 1 << 22 | 1 << 12,
            ..Default::default()
        };
        let info = InstanceInfo {
            app: &app,
            ..Default::default()
        };
        type Make<T> = unsafe extern "C" fn(*const T, *const c_void, *mut Handle) -> i32;
        let create: Make<InstanceInfo> = function(get, null_mut(), c"vkCreateInstance");
        let mut instance = null_mut();
        assert_eq!(create(&info, null(), &mut instance), 0, "vkCreateInstance");
        type Enumerate = unsafe extern "C" fn(Handle, *mut u32, *mut Handle) -> i32;
        let all: Enumerate = function(get, instance, c"vkEnumeratePhysicalDevices");
        let (mut found, mut n) = ([null_mut(); 8], 8);
        all(instance, &mut n, found.as_mut_ptr());
        assert!(number < n as usize, "there are {n} devices");
        let physical = found[number];
        type Query<T> = unsafe extern "C" fn(Handle, *mut T);
        // its name is behind five words
        let ask: Query<[u32; 1024]> = function(get, instance, c"vkGetPhysicalDeviceProperties");
        let mut about = [0; 1024];
        ask(physical, &mut about);
        let name = CStr::from_ptr(about[5..].as_ptr().cast()).to_string_lossy();
        let ask: Query<[u32; 55]> = function(get, instance, c"vkGetPhysicalDeviceFeatures");
        let mut features = [0; 55];
        ask(physical, &mut features);
        let (astc, bcn) = (features[21] != 0, features[22] != 0);
        let ask: Query<MemoryTypes> =
            function(get, instance, c"vkGetPhysicalDeviceMemoryProperties");
        let mut memory = [0; size_of::<MemoryTypes>() / 4];
        ask(physical, &mut memory);
        N_TYPES.store(memory[0], Relaxed);
        for (i, t) in TYPES.iter().enumerate() {
            t.store(memory[1 + 2 * i], Relaxed);
        }
        println!("{name}: BCn {bcn}, ASTC {astc}");
        features = [0; 55];
        (features[21], features[22]) = (astc.into(), bcn.into());
        let queue_info = QueueInfo {
            count: 1,
            priorities: &1.0,
            ..Default::default()
        };
        // family 0 draws and copies on every phone
        let info = DeviceInfo {
            queues: 1,
            queue: &queue_info,
            features: &features,
            ..Default::default()
        };
        type MakeDevice =
            unsafe extern "C" fn(Handle, *const DeviceInfo, *const c_void, *mut Handle) -> i32;
        let create: MakeDevice = function(get, instance, c"vkCreateDevice");
        let mut device = null_mut();
        assert_eq!(
            create(physical, &info, null(), &mut device),
            0,
            "vkCreateDevice"
        );
        let of: GetProc = function(get, instance, c"vkGetDeviceProcAddr");
        let fns = functions_of(get, instance, of, device);
        let vk = Vk::load(&fns).expect("every function");
        let queue_of: unsafe extern "C" fn(Handle, u32, u32, *mut Handle) =
            function(of, device, c"vkGetDeviceQueue");
        let mut queue = null_mut();
        queue_of(device, 0, 0, &mut queue);
        let _ = ALLOCATE.set((
            device.addr(),
            vk.allocate_memory as usize,
            vk.bind_image_memory as usize,
        ));
        set_up_textures(device, physical, fns, astc);
        stage(&vk, device);
        let pool = CommandPoolInfo {
            flags: POOL_RESET_COMMAND_BUFFER,
            ..Default::default()
        };
        let pool = Vk::make(device, vk.create_command_pool, &pool).expect("a pool");
        let info = CommandBufferInfo {
            pool,
            count: 1,
            ..Default::default()
        };
        let mut cmd = null_mut();
        assert_eq!((vk.allocate_command_buffers)(device, &info, &mut cmd), 0);
        let fence = Vk::make(device, vk.create_fence, &FenceInfo::default()).expect("a fence");
        Gpu {
            device,
            queue,
            submit: function(of, device, c"vkQueueSubmit"),
            wait: function(of, device, c"vkWaitForFences"),
            cmd,
            fence,
            bcn,
            astc,
            vk,
        }
    }
}

/// The staging buffer, mapped, in memory the CPU caches when there is such.
unsafe fn stage(vk: &Vk, device: Handle) {
    let info = BufferInfo {
        size: STAGING,
        usage: BUFFER_TRANSFER_SRC | 0x20,
        ..Default::default()
    };
    // SAFETY: made once and kept.
    unsafe {
        let buffer = Vk::make(device, vk.create_buffer, &info).expect("a buffer");
        let mut needs = MemoryRequirements::default();
        (vk.buffer_requirements)(device, buffer, &mut needs);
        let shared = MEMORY_HOST_VISIBLE | MEMORY_HOST_COHERENT;
        let mut kind = memory_type(needs.types, shared | MEMORY_HOST_CACHED, 0);
        if kind == u32::MAX {
            kind = memory_type(needs.types, shared, 0);
        }
        let info = AllocateInfo {
            size: needs.size,
            memory_type: kind,
            ..Default::default()
        };
        let memory = Vk::make(device, vk.allocate_memory, &info).expect("staging");
        assert_eq!((vk.bind_buffer_memory)(device, buffer, memory, 0), 0);
        let mut at = null_mut();
        assert_eq!(
            (vk.map_memory)(device, memory, 0, WHOLE_SIZE, 0, &mut at),
            0
        );
        // in memory before it is timed, as the replay's is after a few frames
        at.cast::<u8>().write_bytes(0, STAGING as usize);
        STAGE[0].store(buffer, Relaxed);
        STAGE[1].store(at.addr() as u64, Relaxed);
    }
}

unsafe fn functions_of(get: GetProc, instance: Handle, of: GetProc, device: Handle) -> PnVkbTexFns {
    macro_rules! table {
        ($($field:ident $name:literal)*) => {
            // SAFETY: queries, of a device and an instance that stay.
            unsafe { PnVkbTexFns {
                format_properties: get(instance, c"vkGetPhysicalDeviceFormatProperties".as_ptr()),
                image_format_properties: get(instance, c"vkGetPhysicalDeviceImageFormatProperties".as_ptr()),
                sparse_format_properties: get(instance, c"vkGetPhysicalDeviceSparseImageFormatProperties".as_ptr()),
                $($field: of(device, $name.as_ptr()),)*
                cmd_push_set: None,
            } }
        };
    }
    table! {
        create_sampler c"vkCreateSampler" create_buffer_view c"vkCreateBufferView" destroy_buffer_view c"vkDestroyBufferView"
        create_image c"vkCreateImage" destroy_image c"vkDestroyImage" image_requirements c"vkGetImageMemoryRequirements"
        allocate_memory c"vkAllocateMemory" free_memory c"vkFreeMemory" bind_image_memory c"vkBindImageMemory"
        create_image_view c"vkCreateImageView" destroy_image_view c"vkDestroyImageView"
        cmd_pipeline_barrier c"vkCmdPipelineBarrier" cmd_copy_buffer_to_image c"vkCmdCopyBufferToImage"
        create_buffer c"vkCreateBuffer" destroy_buffer c"vkDestroyBuffer" buffer_requirements c"vkGetBufferMemoryRequirements"
        bind_buffer_memory c"vkBindBufferMemory" map_memory c"vkMapMemory" unmap_memory c"vkUnmapMemory"
        create_command_pool c"vkCreateCommandPool" allocate_command_buffers c"vkAllocateCommandBuffers"
        create_fence c"vkCreateFence" reset_fences c"vkResetFences" reset_command_buffer c"vkResetCommandBuffer"
        begin_command_buffer c"vkBeginCommandBuffer" end_command_buffer c"vkEndCommandBuffer"
        cmd_blit_image c"vkCmdBlitImage" cmd_copy_image c"vkCmdCopyImage" cmd_clear_color_image c"vkCmdClearColorImage"
        cmd_clear_depth_image c"vkCmdClearDepthStencilImage" cmd_copy_image_to_buffer c"vkCmdCopyImageToBuffer"
        create_set_layout c"vkCreateDescriptorSetLayout" destroy_set_layout c"vkDestroyDescriptorSetLayout"
        create_pipeline_layout c"vkCreatePipelineLayout" destroy_pipeline_layout c"vkDestroyPipelineLayout"
        create_shader c"vkCreateShaderModule" destroy_shader c"vkDestroyShaderModule" destroy_pipeline c"vkDestroyPipeline"
        update_sets c"vkUpdateDescriptorSets" cmd_bind_pipeline c"vkCmdBindPipeline" cmd_bind_sets c"vkCmdBindDescriptorSets"
        cmd_push_constants c"vkCmdPushConstants" cmd_dispatch c"vkCmdDispatch"
        create_descriptor_pool c"vkCreateDescriptorPool" allocate_sets c"vkAllocateDescriptorSets"
        cmd_copy_buffer c"vkCmdCopyBuffer" cmd_fill_buffer c"vkCmdFillBuffer"
    }
}

fn set_up_textures(device: Handle, physical: Handle, fns: PnVkbTexFns, astc: bool) {
    static SEGMENTS: AtomicU32 = AtomicU32::new(0);
    let mut host: PnVkbTexHost = all_nothing();
    (host.log, host.red) = (say, say);
    host.memory_type = memory_type;
    host.segments = SEGMENTS.as_ptr();
    host.images.bind_own = bind_own;
    host.upload.scratch = scratch;
    (host.upload.go_on, host.upload.is_batch) = (go_on, is_batch);
    host.upload.decodes_threaded = yes;
    host.upload.decoded = None;
    // SAFETY: numbers, flags and null pointers.
    let mut dev: PnVkbTexDevice = unsafe { zeroed() };
    (dev.device, dev.physical, dev.live, dev.fns) = (device, physical, &raw const *LIVE, fns);
    (dev.max_image_1d, dev.max_image_2d, dev.max_allocations) = (4096, 4096, 4096);
    (dev.storage_buffer_align, dev.texel_buffer_align) = (256, 256);
    dev.astc = astc;
    // SAFETY: complete, and copied.
    assert!(unsafe { pn_vkb_tex_init(&host, &dev) });
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// `n` bytes of blocks of an `NVNformat`.
fn blocks(format: i32, n: usize, seed: u64) -> Vec<u8> {
    let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let colour = |r: &mut Rng| {
        let (v, k) = (r.next(), r.next() as u32);
        let a = v as u16 | 0x2104;
        let b = a - 0x0841 * (1 + (v >> 20) as u16 % 4);
        u64::from(a.max(b)) | u64::from(a.min(b)) << 16 | u64::from(k) << 32
    };
    let one = |r: &mut Rng| {
        let (v, k) = (r.next(), r.next());
        let a = 60 + v as u8 % 196;
        u64::from(a) | u64::from(a - (v >> 8) as u8 % 60) << 8 | k << 16
    };
    let mut out = Vec::with_capacity(n + 16);
    while out.len() < n {
        match format {
            0x42 => out.extend(colour(&mut r).to_le_bytes()),
            0x49 => out.extend(one(&mut r).to_le_bytes()),
            0x44 => {
                // most of a texture with alpha has none
                let alpha = if r.next() % 4 == 0 {
                    one(&mut r)
                } else {
                    0xFFFF
                };
                out.extend(alpha.to_le_bytes());
                out.extend(colour(&mut r).to_le_bytes());
            }
            0x4B => {
                out.extend(one(&mut r).to_le_bytes());
                out.extend(one(&mut r).to_le_bytes());
            }
            _ => {
                // BC7 of the modes 1, 3, 5 and 6
                let mode = [1, 3, 5, 6][r.next() as usize % 4];
                let any = u128::from(r.next()) << 64 | u128::from(r.next());
                let block = any >> (mode + 1) << (mode + 1) | 1 << mode;
                out.extend(block.to_le_bytes());
            }
        }
    }
    out.truncate(n);
    out
}

/// The milliseconds of a phase, all together.
#[derive(Default, Clone, Copy)]
struct Times {
    image: f64,
    view: f64,
    protect: f64,
    upload: f64,
    settle: f64,
    submit: f64,
    gpu: f64,
    again: f64,
    bytes: u64,
}

fn timed<T>(sum: &mut f64, f: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let r = f();
    *sum += start.elapsed().as_secs_f64() * 1e3;
    r
}

struct Bench {
    gpu: Gpu,
    ring: *mut u8,
    page: usize,
    end: usize,
    serial: u64,
    encode: bool,
    /// Only this format, width and height.
    only: Option<(i32, u32, u32)>,
}

/// A frame's images and the memory they lie in.
#[derive(Default)]
struct Frame {
    made: Vec<Made>,
    blocks: Vec<u64>,
}

struct Made {
    im: *mut PnTexImg,
    t: PnNvnTexture,
    view: u64,
}

impl Bench {
    /// The next texture of the mix, its storage at the ring's next place with the content of texture `which`.
    fn next(&mut self, which: usize) -> PnNvnTexture {
        let (format, w, h) = self.only.unwrap_or(MIX[which % MIX.len()]);
        // SAFETY: integers and pointers.
        let mut t: PnNvnTexture = unsafe { zeroed() };
        (t.d.target, t.d.format, t.d.width, t.d.height) = (target::D2, format, w, h);
        (t.d.depth, t.d.levels) = (1, w.max(h).ilog2());
        // SAFETY: a description and room for its layout.
        unsafe { pn_tex_layout(&t.d, false, &mut t.L) };
        let size = t.L.size as usize;
        let at = self.end.next_multiple_of(512);
        let at = if at + size > RING { 0 } else { at };
        self.end = at + size;
        self.serial += 1;
        t.serial = self.serial;
        // SAFETY: within the ring.
        t.mem = unsafe { self.ring.add(at) };
        self.write(&t, which);
        t
    }

    fn write(&self, t: &PnNvnTexture, which: usize) {
        let from = blocks(t.d.format, t.L.size as usize, which as u64 + 1);
        self.protect(t, libc::PROT_READ | libc::PROT_WRITE);
        // SAFETY: the texture's storage.
        unsafe { t.mem.copy_from_nonoverlapping(from.as_ptr(), from.len()) };
    }

    /// The pages of the storage, as the write tracker protects them.
    fn protect(&self, t: &PnNvnTexture, how: c_int) {
        let from = t.mem.addr() / self.page * self.page;
        let end = (t.mem.addr() + t.L.size as usize).next_multiple_of(self.page);
        // SAFETY: pages of the ring, which nothing else uses.
        unsafe { libc::mprotect(self.ring.with_addr(from).cast(), end - from, how) };
    }

    fn image(&self, t: &PnNvnTexture, f: &PnFormatPlan) -> *mut PnTexImg {
        let encode = self.encode;
        // SAFETY: integers and null pointers; the live images, of which there are none.
        unsafe {
            let mut a: PnVkbNewImage = zeroed();
            let none = zeroed();
            (a.t, a.f, a.live) = (t, f, &raw const none);
            (a.may_astc, a.bcn_as_astc) = (encode, encode && self.gpu.astc);
            let mut bytes = PnVkbNewImageBytes::default();
            let im = pn_vkb_tex_image_new(&a, &mut bytes);
            if encode && !im.is_null() {
                (*im).astc_transcode = 1;
            }
            im
        }
    }

    /// The image's layout from undefined, or the end of its upload.
    fn barrier(&self, im: &PnTexImg, first: bool) {
        let (vk, cmd) = (&self.gpu.vk, self.gpu.cmd);
        let mut b = ImageBarrier {
            dst_access: ACCESS_MEMORY,
            to: LAYOUT_GENERAL,
            image: im.img as u64,
            range: Range::WHOLE,
            ..Default::default()
        };
        if !first {
            (b.src_access, b.from) = (ACCESS_MEMORY_WRITE, LAYOUT_GENERAL);
        }
        let (all, no) = (STAGE_ALL, null());
        // SAFETY: the command buffer being recorded.
        unsafe { (vk.cmd_pipeline_barrier)(cmd, all, all, 0, 0, no, 0, no, 1, &b) };
    }

    fn upload(&self, m: &Made) -> u64 {
        let (mut cmd, mut bytes) = (self.gpu.cmd, 0);
        // SAFETY: an image of this device in the general layout, its texture, and the command buffer being recorded.
        unsafe {
            let im = &*m.im;
            if im.astc_transcode == 0 {
                return pn_vkb_tex_upload(im, &m.t, cmd);
            }
            assert!(pn_vkb_tex_encode(im, &m.t, &mut cmd, &mut bytes));
        }
        bytes
    }

    fn frame(&mut self, b: &TexBench, n: usize, before: &[Made], t: &mut Times) -> Frame {
        let begin = BeginInfo {
            flags: ONE_TIME_SUBMIT,
            ..Default::default()
        };
        STAGE[2].store(0, Relaxed);
        let textures: Vec<_> = (0..b.new)
            .map(|k| self.next((n * b.new + k) % b.distinct))
            .collect();
        let rewritten = before.len().min(b.again);
        for m in &before[..rewritten] {
            self.write(&m.t, m.t.serial as usize % b.distinct);
        }
        // SAFETY: this device's, and the GPU is done with the frame before.
        unsafe { (self.gpu.vk.begin_command_buffer)(self.gpu.cmd, &begin) };
        // these are waited for where they are recorded: they go into the submission, not a batch before it
        let batch = IS_BATCH.swap(0, Relaxed);
        timed(&mut t.again, || {
            for m in &before[..rewritten] {
                self.protect(&m.t, libc::PROT_READ);
                self.upload(m);
            }
        });
        IS_BATCH.store(batch, Relaxed);
        let mut made = Vec::with_capacity(b.new);
        for texture in textures {
            let mut f = PnFormatPlan::default();
            let format = if self.encode && !self.gpu.astc {
                0x4D
            } else {
                texture.d.format
            };
            // SAFETY: room for the answer.
            assert_ne!(unsafe { pn_vkb_tex_format(format, &mut f) }, 0);
            let im = timed(&mut t.image, || self.image(&texture, &f));
            assert!(!im.is_null(), "no image");
            // SAFETY: just made.
            let image = unsafe { &*im };
            let info = ImageViewInfo {
                image: image.img as u64,
                view_type: VIEW_2D,
                format: image.f.vk,
                range: Range::WHOLE,
                ..Default::default()
            };
            let vk = &self.gpu.vk;
            let view = timed(&mut t.view, || {
                Vk::make(self.gpu.device, vk.create_image_view, &info).expect("a view")
            });
            timed(&mut t.protect, || self.protect(&texture, libc::PROT_READ));
            let m = Made {
                im,
                t: texture,
                view,
            };
            t.bytes += timed(&mut t.upload, || {
                self.barrier(image, true);
                let bytes = self.upload(&m);
                self.barrier(image, false);
                bytes
            });
            made.push(m);
        }
        let gpu = &self.gpu;
        // SAFETY: recorded here.
        let ended = timed(&mut t.settle, || unsafe { pn_vkb_tex_batch_end(gpu.cmd) });
        assert_eq!(ended, 0);
        let submit = SubmitInfo {
            commands: 1,
            command: &gpu.cmd,
            ..Default::default()
        };
        // SAFETY: this device's; the fence is waited for before anything is used again.
        unsafe {
            timed(&mut t.submit, || {
                assert_eq!((gpu.submit)(gpu.queue, 1, &submit, gpu.fence), 0);
            });
            timed(&mut t.gpu, || {
                assert_eq!((gpu.wait)(gpu.device, 1, &gpu.fence, 1, u64::MAX), 0);
            });
            (gpu.vk.reset_fences)(gpu.device, 1, &gpu.fence);
        }
        let blocks = std::mem::take(&mut BLOCKS.lock().unwrap().taken);
        Frame { made, blocks }
    }

    fn free(&self, frame: Frame) {
        for m in frame.made {
            // SAFETY: the GPU is done with it.
            unsafe {
                (self.gpu.vk.destroy_image_view)(self.gpu.device, m.view, null());
                pn_vkb_tex_image_destroy(m.im.cast());
            }
        }
        BLOCKS.lock().unwrap().spare.extend(frame.blocks);
    }
}

/// Runs it and prints the time by phase, for each way to upload.
pub fn run(b: &TexBench) {
    let gpu = open(b.device);
    // SAFETY: a new range.
    let (ring, page) = unsafe {
        let how = libc::PROT_READ | libc::PROT_WRITE;
        let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
        let ring = libc::mmap(null_mut(), RING, how, flags, -1, 0);
        assert_ne!(ring, libc::MAP_FAILED);
        (ring.cast(), libc::sysconf(libc::_SC_PAGESIZE) as usize)
    };
    let mut bench = Bench {
        encode: b.encode != 0 || gpu.astc && !gpu.bcn,
        gpu,
        ring,
        page,
        end: 0,
        serial: 0,
        only: (b.format != 0).then_some((b.format as i32, b.side as u32, b.side as u32)),
    };
    println!(
        "{} frames of {} new textures and {} written again, {} different ones",
        b.frames, b.new, b.again, b.distinct
    );
    println!(
        "ms a frame:             image    view protect  upload  settle  submit | recording | wait GPU | again |  MB | us an image"
    );
    // by the last column's name: whether an upload is waited for, the helpers, and the MiB kept
    let ways = [
        ("one thread", 0, 0, 0),
        ("each waited for", 0, 3, 0),
        ("done meanwhile", 1, 3, 0),
        ("and kept", 1, 3, -1),
    ];
    for (name, batch, threads, keep) in ways {
        LIVE.upload_mt.store(threads, Relaxed);
        LIVE.astc_keep_mb.store(keep, Relaxed);
        IS_BATCH.store(batch, Relaxed);
        forget_encoded();
        let mut t = Times::default();
        let mut before = Frame::default();
        for n in 0..b.frames + 2 {
            if n == 2 {
                t = Times::default(); // the first two warm it up
            }
            let made = bench.frame(b, n, &before.made, &mut t);
            bench.free(std::mem::replace(&mut before, made));
        }
        bench.free(before);
        let per = |ms: f64| ms / b.frames as f64;
        let all = per(t.image + t.view + t.protect + t.upload + t.settle + t.submit);
        println!(
            "  {name:<20} {:>7.2} {:>7.2} {:>7.2} {:>7.2} {:>7.2} {:>7.2} | {all:>9.2} | {:>8.2} | {:>5.2} | {:>3.0} | {:>6.1}",
            per(t.image),
            per(t.view),
            per(t.protect),
            per(t.upload),
            per(t.settle),
            per(t.submit),
            per(t.gpu),
            per(t.again),
            per(t.bytes as f64 / 1e6),
            all * 1e3 / b.new as f64,
        );
        if !bench.encode {
            break; // the others differ in how blocks are encoded
        }
    }
}
