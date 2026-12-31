// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Vulkan recording for the FSR 1 and Snapdragon GSR2 stand-ins of NVN2's DLSS; exec/upscale.rs decides the passes.
use super::fsr3::{Texture, check, clear, format_features, vka_img_barrier, vka_retire_fence};
use super::replay::*;
use super::vk::*;
use crate::exec::PnVkbSpirv;
use crate::exec::upscale::*;
use rt_ir::objects::PnNvnTexture;
use rt_texture::format::vk::R16G16B16A16_SFLOAT;
use rt_texture::image::PnTexImg;

use std::ffi::{CStr, c_int, c_void};
use std::ptr::null;
use std::sync::Mutex;

const FILE: &CStr = c"dlss.rs";
const INPUTS: usize = 4;
const BINDINGS: usize = INPUTS + 2;
const PUSH: u32 = 128;
/// The work images (`PN_VKB_DLSS_W_*` of exec/upscale.rs).
const PN_VKB_DLSS_W_COUNT: usize = 11;
const USAGE_SAMPLED: u32 = 4;

fn kind(binding: usize) -> i32 {
    // combined image sampler, storage image
    if binding < INPUTS { 1 } else { 3 }
}

struct Engine {
    layout: u64,
    pipes: [u64; PN_VKB_DLSS_NPIPE],
    /// Nearest, then linear.
    samplers: [u64; 2],
    /// Each work image with the size asked for.
    images: [Option<([u32; 2], Texture)>; PN_VKB_DLSS_W_COUNT],
}

static ENGINE: Mutex<Engine> = Mutex::new(Engine {
    layout: 0,
    pipes: [0; PN_VKB_DLSS_NPIPE],
    samplers: [0; 2],
    images: [const { None }; PN_VKB_DLSS_W_COUNT],
});

impl Engine {
    /// A failure is final (exec/upscale.rs asks once), so what was made by then stays.
    fn make(&mut self, shaders: &[PnVkbSpirv]) -> Result<(), i32> {
        let d = vka_replay_device().device;
        let bindings: [SetLayoutBinding; BINDINGS] = std::array::from_fn(|i| SetLayoutBinding {
            binding: i as u32,
            kind: kind(i),
            count: 1,
            stages: STAGE_COMPUTE_SHADER,
            samplers: null(),
        });
        let set = SetLayoutInfo {
            flags: 1, // push descriptors
            count: BINDINGS as u32,
            bindings: bindings.as_ptr(),
            ..Default::default()
        };
        let push = PushRange {
            stages: STAGE_COMPUTE_SHADER,
            offset: 0,
            size: PUSH,
        };
        let mut set_layout = 0;
        // SAFETY: all create descriptions, their arrays and the shader words live through the calls.
        unsafe {
            check(vkCreateDescriptorSetLayout(
                d,
                &set,
                null(),
                &mut set_layout,
            ))?;
            let layout = PipelineLayoutInfo {
                sets: 1,
                set_layouts: &set_layout,
                ranges: 1,
                push: &push,
                ..Default::default()
            };
            check(vkCreatePipelineLayout(d, &layout, null(), &mut self.layout))?;
            for (filter, sampler) in (0..).zip(&mut self.samplers) {
                let info = SamplerInfo {
                    mag: filter,
                    min: filter,
                    wrap: [2; 3],
                    max_lod: 0.25,
                    ..Default::default()
                };
                check(vkCreateSampler(d, &info, null(), sampler))?;
            }
            for (code, pipe) in shaders.iter().zip(&mut self.pipes) {
                let shader = ShaderInfo {
                    size: code.bytes,
                    code: code.words,
                    ..Default::default()
                };
                let mut module = 0;
                check(vkCreateShaderModule(d, &shader, null(), &mut module))?;
                let info = ComputePipelineInfo {
                    stage: ShaderStage {
                        stage: STAGE_COMPUTE_SHADER,
                        module,
                        name: c"main".as_ptr(),
                        ..Default::default()
                    },
                    layout: self.layout,
                    ..Default::default()
                };
                let made = vkCreateComputePipelines(d, 0, 1, &info, null(), pipe);
                vkDestroyShaderModule(d, module, null());
                check(made)?;
            }
        }
        Ok(())
    }
}

extern "C" fn push_desc() -> bool {
    vka_replay_device().push_descriptors != 0
}

unsafe extern "C" fn init(shaders: *const PnVkbSpirv, count: usize) -> c_int {
    // SAFETY: the caller's table.
    let shaders = unsafe { std::slice::from_raw_parts(shaders, count) };
    super::lock(&ENGINE).make(shaders).err().unwrap_or(0)
}

extern "C" fn features(format: i32) -> u32 {
    format_features(format)
}

unsafe extern "C" fn retire(image: Handle) {
    // SAFETY: one callback for the Box handed to vka_after.
    drop(unsafe { Box::from_raw(image.cast::<Texture>()) });
}

unsafe extern "C" fn work_image(
    cmd: Handle,
    slot: u32,
    width: u32,
    height: u32,
    view: *mut u64,
    img: *mut u64,
) -> c_int {
    let size = [width, height];
    let mut e = super::lock(&ENGINE);
    let kept = &mut e.images[slot as usize];
    let reused = kept.as_ref().is_some_and(|(had, _)| *had == size);
    if !reused {
        if let Some((_, old)) = kept.take() {
            // SAFETY: the callback takes the Box once no submission reads the image.
            unsafe {
                vka_after(
                    vka_retire_fence(),
                    retire,
                    Box::into_raw(Box::new(old)).cast(),
                )
            }
        }
        let new = match Texture::new(R16G16B16A16_SFLOAT, size, 1, 1) {
            Ok(new) => new,
            Err(rc) => return if rc < 0 { rc } else { -1 },
        };
        // SAFETY: the replay is recording cmd, and the image has no contents.
        unsafe { vka_img_barrier(cmd, new.image, ASPECT_COLOR, 0, LAYOUT_GENERAL) };
        clear(cmd, new.image, [0.; 4]);
        *kept = Some((size, new));
    }
    let Some((_, image)) = kept else { return -1 };
    // SAFETY: the caller's outputs.
    unsafe {
        view.write(image.view);
        img.write(image.image);
    }
    if reused { 1 } else { 2 }
}

unsafe extern "C" fn pass(
    cmd: Handle,
    pipe: c_int,
    inputs: *const u64,
    linear: *const u8,
    o0: u64,
    o1: u64,
    pc: *const u32,
    width: u32,
    height: u32,
) {
    // SAFETY: the caller's four inputs and their filters.
    let (inputs, linear) = unsafe { (&*inputs.cast::<[u64; 4]>(), &*linear.cast::<[u8; 4]>()) };
    let or = |view: u64, other: u64| if view != 0 { view } else { other };
    let e = super::lock(&ENGINE);
    let images: [ImageUse; BINDINGS] = std::array::from_fn(|i| {
        let (sampler, view) = match i {
            0..INPUTS => (
                e.samplers[usize::from(linear[i] != 0)],
                or(inputs[i], inputs[0]),
            ),
            INPUTS => (0, o0),
            _ => (0, or(o1, o0)),
        };
        ImageUse {
            sampler,
            view,
            layout: LAYOUT_GENERAL,
        }
    });
    let writes: [WriteSet; BINDINGS] = std::array::from_fn(|i| WriteSet {
        binding: i as u32,
        count: 1,
        kind: kind(i),
        images: &images[i],
        ..Default::default()
    });
    // SAFETY: descriptors name live views, and `pc` has the 128 bytes of the push range.
    unsafe {
        vkCmdBindPipeline(cmd, BIND_COMPUTE, e.pipes[pipe as usize]);
        vkCmdPushDescriptorSetKHR(
            cmd,
            BIND_COMPUTE,
            e.layout,
            0,
            BINDINGS as u32,
            writes.as_ptr(),
        );
        vkCmdPushConstants(cmd, e.layout, STAGE_COMPUTE_SHADER, 0, PUSH, pc.cast());
        vkCmdDispatch(cmd, width.div_ceil(8), height.div_ceil(8), 1);
        // Recorded between the game's dispatches: the next one must push its own descriptors again.
        vka_dyn_invalidate();
        barrier(cmd, FILE, line!());
    }
}

unsafe extern "C" fn blit(
    cmd: Handle,
    src_img: u64,
    dst: *mut PnTexImg,
    dst_level: u32,
    dx: i32,
    dy: i32,
    ow: i32,
    oh: i32,
) {
    let region = ImageBlit {
        from: Layers::FIRST,
        from_box: [[0; 3], [ow, oh, 1]],
        to: Layers {
            level: dst_level,
            ..Layers::FIRST
        },
        to_box: [[dx, dy, 0], [dx + ow, dy + oh, 1]],
    };
    // SAFETY: a live work image and destination, both in GENERAL.
    unsafe {
        let to = (*dst).img as u64;
        vkCmdBlitImage(
            cmd,
            src_img,
            LAYOUT_GENERAL,
            to,
            LAYOUT_GENERAL,
            1,
            &region,
            0,
        );
        barrier(cmd, FILE, line!());
    }
}

unsafe extern "C" fn record_barrier(cmd: Handle) {
    // SAFETY: the replay is recording cmd.
    unsafe { barrier(cmd, FILE, line!()) }
}

unsafe extern "C" fn src_view(img: *mut PnTexImg, level: u32, aspect: u32, fmt: i32) -> u64 {
    // SAFETY: a live image; only its description is read before vka_view changes its views.
    unsafe {
        if (*img).samples > 1 || (*img).usage & USAGE_SAMPLED == 0 {
            return 0;
        }
        let format = [fmt, (*img).f.view, (*img).f.vk];
        let format = format.into_iter().find(|&f| f != 0).unwrap_or(0);
        vka_view(img, format, 1, aspect, level, 1, 0, 1, null())
    }
}

unsafe extern "C" fn tex_image(tex: *const PnNvnTexture, cmd: Handle) -> *mut PnTexImg {
    // SAFETY: the evaluation's texture.
    unsafe { vka_tex_get(tex, cmd) }
}

static HOST: PnVkbDlssHost = PnVkbDlssHost {
    push_desc,
    init,
    format_features: features,
    wimg_get: work_image,
    dpass: pass,
    blit,
    barrier: record_barrier,
    src_view,
    tex_image,
};

#[unsafe(no_mangle)]
pub(super) extern "C" fn vka_dlss_ready() -> c_int {
    // SAFETY: the replay's device is made.
    unsafe { pn_vkb_upscale_ready(&HOST) }
}

/// # Safety
/// As [`pn_vkb_upscale_scale`].
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn vka_dlss_scale(
    cmd: Handle,
    input: u64,
    sx: c_int,
    sy: c_int,
    iw: c_int,
    ih: c_int,
    tw: u32,
    th: u32,
    d: *mut PnTexImg,
    dl: u32,
    dx: c_int,
    dy: c_int,
    ow: c_int,
    oh: c_int,
    enc: c_int,
) -> c_int {
    // SAFETY: the caller's.
    unsafe {
        pn_vkb_upscale_scale(
            &HOST, cmd, input, sx, sy, iw, ih, tw, th, d, dl, dx, dy, ow, oh, enc,
        )
    }
}

/// # Safety
/// As [`pn_vkb_upscale_run`].
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_dlss_run(
    cmd: Handle,
    o: *const c_void,
    mode: c_int,
    s: *mut PnTexImg,
    sl: u32,
    sfmt: i32,
    sx: c_int,
    sy: c_int,
    iw: c_int,
    ih: c_int,
    d: *mut PnTexImg,
    dl: u32,
    enc: c_int,
    dx: c_int,
    dy: c_int,
    ow: c_int,
    oh: c_int,
) -> c_int {
    // SAFETY: the caller's.
    unsafe {
        pn_vkb_upscale_run(
            &HOST, cmd, o, mode, s, sl, sfmt, sx, sy, iw, ih, d, dl, enc, dx, dy, ow, oh,
        )
    }
}
