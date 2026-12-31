// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! ZeroFG records into the present thread's command buffer. The replay owns the
//! outputs and drains the queue before a resize, backend switch or shutdown.

use super::vk::{FORMAT_R8G8B8A8_UNORM as RGBA8, Handle, LAYOUT_GENERAL};
use super::{MAX_GENERATED, PnVkbFgBackend, PnVkbFgSize, lock, message, replay, say};
use crate::texture::{PnVkbFn, PnVkbTexHost};
use rt_framegen::backend::*;
use rt_texture::image::PnTexImg;
use std::ffi::{c_char, c_int, c_void};
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::time::Instant;

const _: () =
    assert!(MAX_GENERATED == PN_FG_ZFG_GENS && PN_FG_ZFG_CONTEXTS <= PN_FG_ZFG_MAX_CONTEXTS);

// zfg_config and zfg_image in zerofg/zerofg_c.h.
#[repr(C)]
#[derive(Clone, Copy)]
struct Config {
    instance: Handle,
    physical: Handle,
    device: Handle,
    get_proc: PnVkbFn,
    api: u32,
    sync2: i32,
    extended: i32,
    float16: i32,
    subgroup: u32,
    min: u32,
    max: u32,
    stages: u32,
    operations: u32,
    contexts: u32,
    economy: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Image {
    image: u64,
    view: u64,
    layout: i32,
    format: i32,
    width: u32,
    height: u32,
    usage: u32,
    sequence: u64,
}

type Create = unsafe extern "C" fn(*const Config, *mut i32) -> Handle;
type Resize = unsafe extern "C" fn(Handle, u32, u32, i32, i32) -> i32;
type Interpolate =
    unsafe extern "C" fn(Handle, Handle, u32, *const Image, *const Image, f32, *const Image) -> i32;
type Destroy = unsafe extern "C" fn(Handle);
type NewImage = unsafe extern "C" fn(PnVkbFgSize, i32, *mut u64) -> *mut PnTexImg;
type Barrier = unsafe extern "C" fn(Handle, u64, u32, i32, i32);
type DestroyView = unsafe extern "C" fn(Handle, u64, *const c_void);

struct Zero {
    config: Config,
    host: &'static PnVkbTexHost,
    create: Create,
    resize: Resize,
    interpolate: Interpolate,
    destroy: Destroy,
    new_image: NewImage,
    barrier: Barrier,
    destroy_view: DestroyView,
    engine: Handle,
    owned: [*mut PnTexImg; 2],
    inputs: [Image; 2],
    outputs: [Image; MAX_GENERATED],
    initialized: bool,
}

// SAFETY: only the present thread uses the handles, under ZERO.
unsafe impl Send for Zero {}
static ZERO: Mutex<Option<Zero>> = Mutex::new(None);

/// Registers the optional ZeroFG library without linking it into builds that omit it.
///
/// # Safety
/// The replay passes a zfg_config and the six named C functions from fg_device
/// after texture initialization and after releasing any previous generator.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_zfg_device(
    config: *const c_void,
    instance_api: u32,
    create: PnVkbFn,
    resize: PnVkbFn,
    interpolate: PnVkbFn,
    destroy: PnVkbFn,
    new_image: PnVkbFn,
    barrier: PnVkbFn,
) {
    let Some((host, device)) = replay() else {
        return;
    };
    // SAFETY: the C configuration is valid for this call.
    let mut config = unsafe { *config.cast::<Config>() };
    config.api = effective_api(instance_api, config.api);
    config.contexts = PN_FG_ZFG_CONTEXTS as u32;
    config.economy = 1; // ReallyZero for the Adreno 740 class.
    // SAFETY: restore the functions' ABI after transport as PnVkbFn.
    *lock(&ZERO) = Some(unsafe {
        Zero {
            config,
            host,
            create: std::mem::transmute::<PnVkbFn, Create>(create),
            resize: std::mem::transmute::<PnVkbFn, Resize>(resize),
            interpolate: std::mem::transmute::<PnVkbFn, Interpolate>(interpolate),
            destroy: std::mem::transmute::<PnVkbFn, Destroy>(destroy),
            new_image: std::mem::transmute::<PnVkbFn, NewImage>(new_image),
            barrier: std::mem::transmute::<PnVkbFn, Barrier>(barrier),
            destroy_view: std::mem::transmute::<PnVkbFn, DestroyView>(
                device.fns.destroy_image_view,
            ),
            engine: null_mut(),
            owned: [null_mut(); 2],
            inputs: [Image::default(); 2],
            outputs: [Image::default(); MAX_GENERATED],
            initialized: false,
        }
    });
}

impl Config {
    fn missing(&self) -> Option<&'static str> {
        if self.api < (1 << 22 | 3 << 12) {
            Some("Vulkan 1.3")
        } else if self.sync2 == 0 {
            Some("synchronization2")
        } else if self.extended == 0 {
            Some("shaderStorageImageExtendedFormats")
        } else {
            None
        }
    }
}

unsafe extern "C" fn load(why: *mut c_char, n: c_int) -> c_int {
    let guard = lock(&ZERO);
    let Some(z) = guard.as_ref() else { return 0 };
    let c = z.config;
    if let Some(miss) = c.missing() {
        // SAFETY: the backend caller supplies n writable bytes.
        unsafe { say(why, n, &format!("the GPU lacks {miss} (ZeroFG)")) };
        return 0;
    }
    message(
        false,
        format!(
            "frame generation: ZeroFG on Vulkan {}.{}, subgroups {} ({}..{}), operations {:#x}, float16 {}",
            c.api >> 22,
            (c.api >> 12) & 1023,
            c.subgroup,
            c.min,
            c.max,
            c.operations,
            c.float16
        ),
    );
    1
}

impl Zero {
    fn release(&mut self) {
        // SAFETY: the queue is idle or build failed before any submission.
        unsafe {
            if !self.engine.is_null() {
                (self.destroy)(self.engine);
                self.engine = null_mut();
            }
            for (im, owned) in self.inputs.iter_mut().zip(&mut self.owned) {
                if im.view != 0 {
                    (self.destroy_view)(self.config.device, im.view, null());
                }
                if !owned.is_null() {
                    (self.host.drop_image)((*owned).cast());
                }
                *owned = null_mut();
                *im = Image::default();
            }
        }
        self.initialized = false;
    }
}

unsafe extern "C" fn free() {
    if let Some(z) = lock(&ZERO).as_mut() {
        z.release();
    }
}

unsafe extern "C" fn build(
    size: PnVkbFgSize,
    _: i32,
    outs: *const *const PnTexImg,
    views: *const u64,
) -> i32 {
    let mut guard = lock(&ZERO);
    let Some(z) = guard.as_mut() else { return 0 };
    let image = |im: &PnTexImg, view| Image {
        image: im.img as u64,
        view,
        layout: LAYOUT_GENERAL,
        format: RGBA8,
        width: size.width,
        height: size.height,
        usage: im.usage,
        sequence: 0,
    };
    // SAFETY: the caller owns all MAX_GENERATED output images and views until free.
    for (i, out) in z.outputs.iter_mut().enumerate() {
        *out = unsafe { image(&**outs.add(i), *views.add(i)) };
    }
    for i in 0..2 {
        let mut view = 0;
        // SAFETY: the allocator returns a retained image and its dedicated view.
        let im = unsafe { (z.new_image)(size, (MAX_GENERATED + i) as i32, &mut view) };
        if im.is_null() {
            z.release();
            return 0;
        }
        z.owned[i] = im;
        // SAFETY: the image is kept until release.
        z.inputs[i] = image(unsafe { &*im }, view);
    }
    let mut status = 0;
    let t = Instant::now();
    // SAFETY: both pointers live until create returns.
    z.engine = unsafe { (z.create)(&z.config, &mut status) };
    let PnVkbFgSize { width, height } = size;
    if z.engine.is_null() {
        message(
            true,
            format!("frame generation: ZeroFG could not be made (status {status})"),
        );
        z.release();
        return 0;
    }
    // SAFETY: the new engine has no submissions yet.
    status = unsafe { (z.resize)(z.engine, width, height, RGBA8, RGBA8) };
    if status != 0 {
        message(
            true,
            format!(
                "frame generation: ZeroFG could not be sized {width}x{height} (status {status})"
            ),
        );
        z.release();
        return 0;
    }
    message(
        false,
        format!(
            "frame generation: ZeroFG for {width}x{height} made in {:.1} ms",
            t.elapsed().as_secs_f64() * 1000.0
        ),
    );
    1
}

unsafe extern "C" fn begin(cmd: Handle) {
    let mut guard = lock(&ZERO);
    let Some(z) = guard.as_mut() else { return };
    if z.initialized || z.engine.is_null() {
        return;
    }
    for im in z.inputs.iter().chain(&z.outputs) {
        // SAFETY: first use of each color image, before the first copy.
        unsafe { (z.barrier)(cmd, im.image, 1, 0, LAYOUT_GENERAL) }
    }
    z.initialized = true;
}

unsafe extern "C" fn input(count: u64) -> u64 {
    lock(&ZERO)
        .as_ref()
        .map_or(0, |z| z.inputs[zfg_ring(count) as usize].image)
}

unsafe extern "C" fn record(cmd: Handle, slot: u32, count: u64, _: i32, ng: usize) -> usize {
    static ERRORS: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    let guard = lock(&ZERO);
    let Some(z) = guard.as_ref() else { return 0 };
    if z.engine.is_null() || ng > MAX_GENERATED || slot as usize >= PN_FG_ZFG_SLOTS {
        return 0;
    }
    // SAFETY: the copy must finish before the engine samples the current input.
    unsafe { (z.host.barrier)(cmd, c"zerofg.rs".as_ptr(), line!() as i32) };
    let frame = |n| Image {
        sequence: zfg_sequence(n),
        ..z.inputs[zfg_ring(n) as usize]
    };
    let prev = frame(count.wrapping_sub(1));
    let cur = frame(count);
    for (g, out) in z.outputs[..ng].iter().enumerate() {
        // SAFETY: the slot's fence has signalled. Each phase uses a distinct context.
        let status = unsafe {
            (z.interpolate)(
                z.engine,
                cmd,
                zfg_context(slot, g),
                &prev,
                &cur,
                zfg_phase(g, ng),
                out,
            )
        };
        if status != 0 {
            // SAFETY: replay's logging policy is a process-wide query.
            if ERRORS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                < unsafe { (z.host.red_repeat)() }
            {
                message(
                    true,
                    format!(
                        "frame generation: ZeroFG failed to record (status {status}): not generating"
                    ),
                );
            }
            return 0;
        }
    }
    ng
}

#[unsafe(export_name = "vka_fg_zerofg")]
pub static ZEROFG: PnVkbFgBackend = PnVkbFgBackend {
    name: c"zerofg".as_ptr(),
    slots: PN_FG_ZFG_SLOTS as i32,
    uses_flow: 0,
    load,
    ready: None,
    build,
    begin,
    input,
    record,
    free,
    debug_images: None,
};
