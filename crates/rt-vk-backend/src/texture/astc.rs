// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! BCn textures as ASTC 4x4, encoded on the GPU: for a device that samples ASTC and not BCn. The shader and what a dispatch
//! of it covers are `rt-texture`'s ([`plan_astc_dispatch`]); here are its two pipelines, one writing a buffer that is copied
//! into the image, one the image itself.
//!
//! A pipeline is made at most once, on whatever thread needs it first; the others wait for it. One that cannot be made is
//! not tried again, its textures are decoded instead.

use super::compute::{End, Kernel, KernelInfo};
use super::vk::*;
use super::{Tex, lock, tex};
use rt_texture::astc_spv::{ASTC_PATH_A_SPV, ASTC_PATH_B_SPV};
use rt_texture::format::{PnAstcDispatchIn, PnAstcDispatchPlan, plan_astc_dispatch};
use std::ffi::{CStr, c_int, c_void};
use std::sync::atomic::{AtomicI32, Ordering::Release};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

const THREAD: &CStr = c"vk-astc-pso";

#[derive(Clone, Copy, Default)]
enum State {
    #[default]
    None,
    Making,
    Ready(Kernel),
    Failed,
}

struct Transcoder {
    /// Writing a buffer, writing the image.
    pipelines: [State; 2],
    prewarmed: bool,
    /// Dispatches being recorded.
    recording: u32,
}

static ASTC: Mutex<Transcoder> = Mutex::new(Transcoder {
    pipelines: [State::None; 2],
    prewarmed: false,
    recording: 0,
});
static CHANGED: Condvar = Condvar::new();
/// The device goes: a compile that waits for its turn gives up.
static GONE: AtomicI32 = AtomicI32::new(0);

fn gone() -> bool {
    GONE.load(std::sync::atomic::Ordering::Relaxed) != 0
}

fn wait(astc: MutexGuard<'static, Transcoder>) -> MutexGuard<'static, Transcoder> {
    CHANGED.wait(astc).unwrap_or_else(PoisonError::into_inner)
}

/// One dispatch: a level of a layer.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbAstcDispatch {
    /// The BCn blocks, in rows of `row_blocks`.
    pub src: u64,
    pub src_off: u64,
    pub src_size: u64,
    /// Where the ASTC blocks go: a buffer, or a view of the image's blocks; the other is 0.
    pub dst: u64,
    pub dst_off: u64,
    pub dst_view: u64,
    pub nvn_format: c_int,
    /// In texels.
    pub width: u32,
    pub height: u32,
    pub row_blocks: u32,
    /// A copy or a shader reads the result next, after this dispatch.
    pub barrier: bool,
}

/// The shader's push constants.
#[repr(C)]
struct Constants {
    nvn_format: u32,
    width: u32,
    height: u32,
    row_blocks: u32,
    src_word_off: u32,
    dst_block_off: u32,
    layer: u32,
    pad: u32,
}

impl Tex {
    /// The pipeline that writes a buffer or, `image`, the image. `in_frame`: a frame waits for it.
    fn astc(&self, image: bool, in_frame: bool) -> Option<Kernel> {
        static FAILED: AtomicI32 = AtomicI32::new(0);
        let k = usize::from(image);
        let mut astc = lock(&ASTC);
        loop {
            match astc.pipelines[k] {
                State::Making => astc = wait(astc),
                State::Ready(p) if !gone() => return Some(p),
                State::None if !gone() => break,
                _ => return None,
            }
        }
        astc.pipelines[k] = State::Making;
        drop(astc);
        let made = self.make_kernel(&KernelInfo {
            code: if image {
                ASTC_PATH_B_SPV
            } else {
                ASTC_PATH_A_SPV
            },
            sampler: 0,
            writes_image: image,
            constants: size_of::<Constants>(),
            in_frame,
            stop: GONE.as_ptr(),
        });
        let mut astc = lock(&ASTC);
        let late = gone();
        if let (true, Ok((p, _))) = (late, &made) {
            self.free_kernel(p); // before the device goes, which waits for this one
        }
        astc.pipelines[k] = match made {
            _ if late => State::None,
            Ok((p, _)) => State::Ready(p),
            Err(_) => State::Failed,
        };
        CHANGED.notify_all();
        drop(astc);
        match made {
            _ if late => None,
            Ok((p, ns)) => {
                self.log(format!(
                    "BCn->ASTC 4x4 compute transcoder ready (variant={k}, push_desc={}, {:.1} ms)",
                    u8::from(self.push.is_some()),
                    ns as f64 / 1e6
                ));
                Some(p)
            }
            Err(_) => {
                self.red_once(&FAILED, || {
                    "BCn->ASTC compute pipeline creation failed; staying on fallback decode".into()
                });
                None
            }
        }
    }

    fn record_astc(
        &self,
        cmd: Handle,
        p: &Kernel,
        d: &PnVkbAstcDispatch,
        plan: &PnAstcDispatchPlan,
    ) -> bool {
        let from = End::Buffer(BufferPart {
            buffer: d.src,
            offset: plan.src_base,
            range: plan.src_range,
        });
        let to = if d.dst_view != 0 {
            End::Image(d.dst_view)
        } else {
            End::Buffer(BufferPart {
                buffer: d.dst,
                offset: plan.dst_base,
                range: plan.dst_range,
            })
        };
        let constants = Constants {
            nvn_format: d.nvn_format as u32,
            width: d.width,
            height: d.height,
            row_blocks: d.row_blocks,
            src_word_off: plan.src_word_off,
            dst_block_off: plan.dst_block_off,
            layer: 0,
            pad: 0,
        };
        if !self.bind_buffers(cmd, p, &from, &to) {
            return false;
        }
        self.bind_kernel(cmd, p);
        self.dispatch(cmd, p, &constants, [plan.groups_x, plan.groups_y]);
        // SAFETY: a note to the replay.
        unsafe { (self.host.pipeline_changed)() };
        if d.barrier {
            let to = STAGE_TRANSFER | STAGE_COMPUTE | STAGE_VERTEX | STAGE_FRAGMENT;
            let read = ACCESS_TRANSFER_READ | ACCESS_SHADER_READ | ACCESS_SHADER_WRITE;
            self.barrier(cmd, STAGE_COMPUTE, to, ACCESS_SHADER_WRITE, read);
        }
        true
    }
}

/// Whether BCn textures can be encoded: the CPU always can, for the GPU this makes the pipeline this device uses if none is
/// made yet. Any thread.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_astc_ready() -> bool {
    tex().is_some_and(|t| t.converts_bcn() || t.astc(t.dev.astc_image, true).is_some())
}

/// Makes that pipeline on a thread of its own, once, unless the CPU encodes.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_astc_prewarm() {
    if tex().is_none_or(|t| t.converts_bcn()) {
        return;
    }
    let mut astc = lock(&ASTC);
    if gone() || astc.prewarmed {
        return;
    }
    let work = || {
        if let Some(t) = tex() {
            // SAFETY: the calling thread names itself.
            unsafe { (t.host.background)(THREAD.as_ptr()) };
            t.astc(t.dev.astc_image, false);
        }
    };
    let thread = std::thread::Builder::new().name(THREAD.to_string_lossy().into_owned());
    astc.prewarmed = thread.spawn(work).is_ok();
}

/// Gives the pipelines back before the device goes; none is made after it. The GPU is done with them.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_astc_destroy() {
    let mut astc = lock(&ASTC);
    GONE.store(1, Release);
    while astc.recording != 0 || astc.pipelines.iter().any(|p| matches!(p, State::Making)) {
        astc = wait(astc);
    }
    for state in std::mem::take(&mut astc.pipelines) {
        if let (State::Ready(p), Some(t)) = (state, tex()) {
            t.free_kernel(&p);
        }
    }
    CHANGED.notify_all();
}

/// Records one dispatch into `cmd`, outside a render pass. false: nothing was recorded.
///
/// # Safety
///
/// `cmd` is being recorded by this thread; `d` names buffers and a view of this device.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_astc_dispatch(
    cmd: *mut c_void,
    d: *const PnVkbAstcDispatch,
) -> bool {
    // SAFETY: as documented.
    let d = unsafe { &*d };
    let Some(t) = tex() else {
        return false;
    };
    let is_img = d.dst_view != 0;
    if cmd.is_null() || d.src == 0 || is_img == (d.dst != 0) {
        return false;
    }
    let input = PnAstcDispatchIn {
        nvn_format: d.nvn_format,
        width: d.width,
        height: d.height,
        row_blocks: d.row_blocks,
        src_off: d.src_off,
        src_size: d.src_size,
        dst_off: d.dst_off,
        sb_align: t.dev.storage_buffer_align,
        is_img,
    };
    let Some(plan) = plan_astc_dispatch(&input) else {
        return false;
    };
    if t.astc(is_img, true).is_none() {
        return false;
    }
    let p = {
        let mut astc = lock(&ASTC);
        match astc.pipelines[usize::from(is_img)] {
            State::Ready(p) if !gone() => {
                astc.recording += 1;
                p
            }
            _ => return false,
        }
    };
    let done = t.record_astc(cmd, &p, d, &plan);
    lock(&ASTC).recording -= 1;
    CHANGED.notify_all();
    done
}
