// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Vulkan recording for FSR 3.1. The replay thread owns the temporal history.
//! The SDK shaders (FidelityFX 1.1.4, MIT) use reversed depth and render-size motion.
use super::readiness::answers::{Answer, PROPERTIES, PUSH, SUBGROUP};
use super::replay::*;
use super::vk::*;
use super::{red, say};
use crate::diag::fsr3_shaders::{KINDS, kind, shaders};
use crate::exec::copies::PnVkbScratch;
use crate::exec::upscale::*;
use rt_texture::image::PnTexImg;

use std::ffi::CStr;
use std::mem::offset_of;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, Once, OnceLock};

#[repr(C)]
struct Evaluation {
    copy: rt_ir::r#gen::PCopyT2t,
    depth: Handle,
    motion: Handle,
    jitter: [f32; 2],
    mv: [f32; 2],
    reset: u32,
}
const _: () = {
    // p_dlss_t2t (nvn_obj.h), which vka_exec.c fills; tests/c_replay/replay.c holds the C to the same
    assert!(size_of::<Evaluation>() == 144);
    assert!(offset_of!(Evaluation, copy) == 0);
    assert!(offset_of!(Evaluation, depth) == 104);
    assert!(offset_of!(Evaluation, motion) == 112);
    assert!(offset_of!(Evaluation, jitter) == 120);
    assert!(offset_of!(Evaluation, mv) == 128);
    assert!(offset_of!(Evaluation, reset) == 136);
};

const FILE: &CStr = c"fsr3.rs";

unsafe extern "C" {
    fn vka_hal_defaults() -> *const rt_gpu_hal::PnBackendDefaults;
    fn vka_retire_fence() -> u64;
    fn vka_img_barrier(cmd: Handle, image: u64, aspect: u32, from: i32, to: i32);
    fn vka_dlss_ready() -> i32;
    fn vka_dlss_scale(
        cmd: Handle,
        input: u64,
        sx: i32,
        sy: i32,
        iw: i32,
        ih: i32,
        tw: u32,
        th: u32,
        dst: Handle,
        layer: u32,
        dx: i32,
        dy: i32,
        ow: i32,
        oh: i32,
        enc: i32,
    ) -> i32;
}

fn format_features(format: i32) -> u32 {
    let mut fp = FormatProperties::default();
    // SAFETY: the replay's physical device is live.
    unsafe { vkGetPhysicalDeviceFormatProperties(vka_replay_device().physical, format, &mut fp) };
    fp.optimal
}

/// What the device lacks, or whether the pyramids use quad shuffles.
fn device_support() -> Result<bool, String> {
    let dev = vka_replay_device();
    if dev.push_descriptors == 0 {
        return Err("push descriptors".into());
    }
    let mut props = Answer::new(PROPERTIES);
    let mut push = Answer::new(PUSH);
    let mut group = Answer::new(SUBGROUP);
    push.next(group.structure());
    props.next(push.structure());
    // SAFETY: the three property structures stay live for the query.
    unsafe { vkGetPhysicalDeviceProperties2(dev.physical, props.structure()) };
    if push.word("maxPushDescriptors") < 15 {
        return Err("15 push descriptors per set".into());
    }
    // Both SPD variants use a 256x1x1 workgroup. Luma binds nine storage images.
    if props.word("maxComputeWorkGroupInvocations") < 256
        || props.word("maxComputeWorkGroupSize") < 256
    {
        return Err("256 compute invocations along X".into());
    }
    if props.word("maxPerStageDescriptorStorageImages") < 9
        || props.word("maxDescriptorSetStorageImages") < 9
    {
        return Err("nine storage images per compute stage and set".into());
    }
    let f = features();
    if f[STORAGE_IMAGE_EXTENDED_FORMATS] == 0 {
        return Err("shaderStorageImageExtendedFormats".into());
    }
    if f[STORAGE_IMAGE_WRITE_ANY] == 0 {
        return Err("shaderStorageImageWriteWithoutFormat".into());
    }
    for fmt in [
        R8_UNORM,
        R16_SFLOAT,
        R8G8B8A8_UNORM,
        R16G16B16A16_SFLOAT,
        R16G16_SFLOAT,
        R32_SFLOAT,
        R32_UINT,
        R32G32B32A32_SFLOAT,
        R16_SNORM,
    ] {
        if !pn_vkb_fsr3_format_supported(fmt, format_features(fmt)) {
            return Err(format!("format {fmt}"));
        }
    }
    // SAFETY: device setup installs the process-lifetime defaults.
    let wave = unsafe { (*vka_hal_defaults()).fsr3_wave };
    Ok(pn_vkb_fsr3_use_wave_quads(
        wave,
        group.word("supportedOperations") & 128 != 0,
        group.word("supportedStages") & STAGE_COMPUTE_SHADER != 0,
    ))
}

fn check(result: i32) -> Result<(), i32> {
    if result == 0 { Ok(()) } else { Err(result) }
}

fn allocate(mr: MemoryRequirements) -> Result<u64, i32> {
    // SAFETY: use only a device-local type advertised for this image.
    unsafe {
        let memory_type = vka_mem_type(mr.types, 1, 0);
        if memory_type == u32::MAX {
            return Err(-2);
        }
        let info = AllocateInfo {
            memory_type,
            size: mr.size,
            ..Default::default()
        };
        let mut memory = 0;
        check(vkAllocateMemory(
            vka_replay_device().device,
            &info,
            null(),
            &mut memory,
        ))?;
        Ok(memory)
    }
}

#[derive(Default)]
struct Pipeline {
    set: u64,
    layout: u64,
    pipe: u64,
}
struct Engine {
    samplers: [u64; 2],
    passes: [Pipeline; PN_VKB_FSR3_NPASS],
    /// The constant slots, then the Lanczos LUT.
    ubo: PnVkbScratch,
    images: Option<Box<Images>>,
    logged: u8,
}
// SAFETY: only the replay thread uses the mapping, under the engine lock.
unsafe impl Send for Engine {}

impl Drop for Engine {
    fn drop(&mut self) {
        let d = vka_replay_device().device;
        // SAFETY: setup failed before submission. Vulkan accepts null destruction handles.
        unsafe {
            for p in &self.passes {
                vkDestroyPipeline(d, p.pipe, null());
                vkDestroyPipelineLayout(d, p.layout, null());
                vkDestroyDescriptorSetLayout(d, p.set, null());
            }
            for sampler in self.samplers {
                vkDestroySampler(d, sampler, null())
            }
        }
    }
}
impl Pipeline {
    fn create(
        &mut self,
        d: Handle,
        kinds: &[u8],
        code: &[u32],
        samplers: &[u64; 2],
    ) -> Result<(), i32> {
        // SAFETY: all input arrays and shader words stay live through pipeline creation.
        unsafe {
            let mut bindings: Vec<_> = kinds
                .iter()
                .enumerate()
                .map(|(i, &k)| SetLayoutBinding {
                    binding: i as u32,
                    kind: kind(k),
                    count: 1,
                    stages: STAGE_COMPUTE_SHADER,
                    samplers: null(),
                })
                .collect();
            for (i, sampler) in samplers.iter().enumerate() {
                bindings.push(SetLayoutBinding {
                    binding: 1000 + i as u32,
                    kind: 0,
                    count: 1,
                    stages: STAGE_COMPUTE_SHADER,
                    samplers: sampler,
                })
            }
            let set = SetLayoutInfo {
                flags: 1,
                count: bindings.len() as u32,
                bindings: bindings.as_ptr(),
                ..Default::default()
            };
            let mut handle = 0;
            check(vkCreateDescriptorSetLayout(d, &set, null(), &mut handle))?;
            self.set = handle;
            let layout = PipelineLayoutInfo {
                sets: 1,
                set_layouts: &self.set,
                ..Default::default()
            };
            check(vkCreatePipelineLayout(d, &layout, null(), &mut handle))?;
            self.layout = handle;
            let shader = ShaderInfo {
                size: size_of_val(code),
                code: code.as_ptr(),
                ..Default::default()
            };
            let mut module = 0;
            check(vkCreateShaderModule(d, &shader, null(), &mut module))?;
            let ci = ComputePipelineInfo {
                stage: ShaderStage {
                    stage: STAGE_COMPUTE_SHADER,
                    module,
                    name: c"main".as_ptr(),
                    ..Default::default()
                },
                layout: self.layout,
                ..Default::default()
            };
            let rc = vkCreateComputePipelines(d, 0, 1, &ci, null(), &mut self.pipe);
            vkDestroyShaderModule(d, module, null());
            check(rc)
        }
    }
}

impl Engine {
    fn new(quads: bool) -> Result<Self, i32> {
        let d = vka_replay_device().device;
        let mut e = Self {
            samplers: [0; 2],
            passes: Default::default(),
            ubo: PnVkbScratch {
                buffer: 0,
                bytes: null_mut(),
                offset: 0,
            },
            images: None,
            logged: 0,
        };
        // SAFETY: all create descriptions and their arrays live through the calls.
        unsafe {
            for filter in [0, 1] {
                let si = SamplerInfo {
                    mag: filter,
                    min: filter,
                    mip: filter,
                    wrap: [2; 3],
                    aniso: 1.,
                    max_lod: 1000.,
                    ..Default::default()
                };
                let mut sampler = 0;
                check(vkCreateSampler(d, &si, null(), &mut sampler))?;
                e.samplers[filter as usize] = sampler;
            }
            for (p, code) in shaders(quads).into_iter().enumerate() {
                e.passes[p]
                    .create(d, KINDS[p], code, &e.samplers)
                    .inspect_err(|rc| red!("FSR 3.1: pass {p}: {rc}"))?;
            }
            let size = PN_VKB_FSR3_LUT_OFF + 256;
            if vka_static(size.into(), 256, &mut e.ubo) == 0 {
                return Err(-2);
            }
            // Immutable across resizes. Older submissions may still read this range.
            pn_vkb_fsr3_build_lut(
                e.ubo.bytes.add(PN_VKB_FSR3_LUT_OFF as usize).cast(),
                PN_VKB_FSR3_LUT_LEN,
            );
        }
        Ok(e)
    }
}

#[derive(Default)]
struct Texture {
    image: u64,
    memory: u64,
    view: u64,
    mips: Vec<u64>,
}
impl Drop for Texture {
    fn drop(&mut self) {
        let d = vka_replay_device().device;
        // SAFETY: either creation failed or the last use has retired.
        unsafe {
            for &v in &self.mips {
                vkDestroyImageView(d, v, null())
            }
            vkDestroyImageView(d, self.view, null());
            vkDestroyImage(d, self.image, null());
            vkFreeMemory(d, self.memory, null());
        }
    }
}
impl Texture {
    fn new(format: i32, [w, h]: [u32; 2], levels: u32, extra: u32) -> Result<Self, i32> {
        let d = vka_replay_device().device;
        let info = ImageInfo {
            image_type: 1,
            format,
            extent: [w.max(1), h.max(1), 1],
            levels,
            layers: 1,
            samples: 1,
            usage: 6 | extra | if format == R16_SNORM { 0 } else { 8 },
            ..Default::default()
        };
        let mut image = 0;
        // SAFETY: Vulkan consumes the descriptions immediately. Only successful handles enter Texture.
        unsafe {
            check(vkCreateImage(d, &info, null(), &mut image))?;
            let mut t = Self {
                image,
                memory: 0,
                view: 0,
                mips: Vec::new(),
            };
            let mut mr = MemoryRequirements::default();
            vkGetImageMemoryRequirements(d, image, &mut mr);
            t.memory = allocate(mr)?;
            check(vkBindImageMemory(d, image, t.memory, 0))?;
            let view = |level, levels| -> Result<u64, i32> {
                let vi = ImageViewInfo {
                    image,
                    format,
                    view_type: 1,
                    range: Range {
                        level,
                        levels,
                        ..Range::FIRST
                    },
                    ..Default::default()
                };
                let mut v = 0;
                check(vkCreateImageView(d, &vi, null(), &mut v))?;
                Ok(v)
            };
            t.view = view(0, levels)?;
            if levels > 1 {
                for i in 0..levels {
                    t.mips.push(view(i, 1)?)
                }
            }
            Ok(t)
        }
    }
}

use rt_texture::format::vk::{
    R8_UNORM, R8G8B8A8_UNORM, R16_SFLOAT, R16_SNORM, R16G16_SFLOAT, R16G16B16A16_SFLOAT,
    R32_SFLOAT, R32_UINT, R32G32B32A32_SFLOAT,
};
struct History {
    acc: Texture,
    luma: Texture,
    luma_hist: Texture,
    up: Texture,
}
struct Images {
    render: [u32; 2],
    output: [u32; 2],
    format: i32,
    history: [History; 2],
    farthest: Texture,
    shading: Texture,
    locks: Texture,
    spd: Texture,
    farthest_mip1: Texture,
    dmv: Texture,
    ddepth: Texture,
    prev_depth: Texture,
    dreact: Texture,
    info: Texture,
    spd_atomic: Texture,
    lut: Texture,
    def_react: Texture,
    out: Texture,
}
impl Images {
    fn new(render: [u32; 2], target: &PnVkbFsr3Target) -> Result<Box<Self>, i32> {
        let output = [target.uw, target.uh];
        let half = render.map(|v| v / 2);
        let tex = |fmt, size| Texture::new(fmt, size, 1, 0);
        let history = || -> Result<History, i32> {
            Ok(History {
                acc: tex(R8_UNORM, render)?,
                luma: tex(R16_SFLOAT, render)?,
                luma_hist: tex(R8G8B8A8_UNORM, render)?,
                up: tex(R16G16B16A16_SFLOAT, output)?,
            })
        };
        Ok(Box::new(Self {
            render,
            output,
            format: target.out_fmt,
            history: [history()?, history()?],
            farthest: tex(R16_SFLOAT, render)?,
            shading: tex(R8_UNORM, half)?,
            locks: tex(R8_UNORM, output)?,
            spd: Texture::new(R16G16_SFLOAT, half, target.spd_levels, 0)?,
            farthest_mip1: tex(R16_SFLOAT, half)?,
            dmv: tex(R16G16_SFLOAT, render)?,
            ddepth: tex(R32_SFLOAT, render)?,
            prev_depth: tex(R32_UINT, render)?,
            dreact: tex(R8G8B8A8_UNORM, render)?,
            info: tex(R32G32B32A32_SFLOAT, [1, 1])?,
            spd_atomic: tex(R32_UINT, [1, 1])?,
            lut: tex(R16_SNORM, [PN_VKB_FSR3_LUT_LEN as u32, 1])?,
            def_react: tex(R8_UNORM, [1, 1])?,
            out: if target.direct {
                Texture::default()
            } else {
                Texture::new(target.out_fmt, output, 1, 1)?
            },
        }))
    }
    fn all(&self) -> impl Iterator<Item = u64> + '_ {
        self.history
            .iter()
            .flat_map(|h| [h.acc.image, h.luma.image, h.luma_hist.image, h.up.image])
            .chain([
                self.farthest.image,
                self.shading.image,
                self.locks.image,
                self.spd.image,
                self.farthest_mip1.image,
                self.dmv.image,
                self.ddepth.image,
                self.prev_depth.image,
                self.dreact.image,
                self.info.image,
                self.spd_atomic.image,
                self.lut.image,
                self.def_react.image,
                self.out.image,
            ])
            .filter(|&i| i != 0)
    }
}
unsafe extern "C" fn retire(images: Handle) {
    // SAFETY: one callback for the Box handed to vka_after.
    drop(unsafe { Box::from_raw(images.cast::<Images>()) });
}
fn clear(cmd: Handle, image: u64, color: [f32; 4]) {
    let range = Range {
        levels: u32::MAX,
        ..Range::FIRST
    };
    // SAFETY: all internal images have transfer destination usage and are in GENERAL.
    unsafe { vkCmdClearColorImage(cmd, image, LAYOUT_GENERAL, &color, 1, &range) }
}
impl Engine {
    fn dispatch(&self, cmd: Handle, dp: &PnVkbFsr3Dispatch, views: &[u64], offset: u32) {
        let p = dp.pass as usize;
        let pass = &self.passes[p];
        let kinds = KINDS[p];
        let mut writes: [WriteSet; 15] = std::array::from_fn(|_| WriteSet::default());
        let images: [ImageUse; 12] = std::array::from_fn(|i| ImageUse {
            sampler: 0,
            view: views.get(i).copied().unwrap_or(0),
            layout: LAYOUT_GENERAL,
        });
        let buffers = [0, if p == PN_VKB_FSR3_PASS_RCAS { 2 } else { 1 }].map(|slot| BufferPart {
            buffer: self.ubo.buffer,
            offset: self.ubo.offset + u64::from(offset + slot * PN_VKB_FSR3_SLOT),
            range: PN_VKB_FSR3_SLOT.into(),
        });
        for (i, &k) in kinds.iter().enumerate() {
            let w = &mut writes[i];
            w.binding = i as u32;
            w.count = 1;
            w.kind = kind(k);
            if k == b'U' {
                w.buffers = &buffers[i - views.len()]
            } else {
                w.images = &images[i]
            }
        }
        // A push set takes its immutable samplers from the layout only where a write selects them.
        let samplers = self.samplers.map(|sampler| ImageUse {
            sampler,
            view: 0,
            layout: 0,
        });
        for (i, sampler) in samplers.iter().enumerate() {
            let w = &mut writes[kinds.len() + i];
            (w.binding, w.count, w.kind) = (1000 + i as u32, 1, 0);
            w.images = sampler;
        }
        let mb = MemoryBarrier {
            src_access: 0x40,
            dst_access: 0x60,
            ..Default::default()
        };
        // SAFETY: descriptors refer to live views and mapped slots for this evaluation.
        unsafe {
            vkCmdBindPipeline(cmd, BIND_COMPUTE, pass.pipe);
            vkCmdPushDescriptorSetKHR(
                cmd,
                BIND_COMPUTE,
                pass.layout,
                0,
                (kinds.len() + samplers.len()) as u32,
                writes.as_ptr(),
            );
            vkCmdDispatch(cmd, dp.gx, dp.gy, 1);
            // The next game dispatch must push its own descriptors again.
            vka_dyn_invalidate();
            vkCmdPipelineBarrier(cmd, 0x800, 0x800, 0, 1, &mb, 0, null(), 0, null());
            crate::diag::pn_vkb_gp_mark(cmd, c"fsr3-pass".as_ptr(), 1000 + p as i32);
        }
    }

    fn record(
        &self,
        cmd: Handle,
        r: &Images,
        plan: &PnVkbFsr3Plan,
        [vcol, vdep, vmv, vout]: [u64; 4],
    ) {
        // SAFETY: the planner reserves three aligned 256-byte slots in the coherent mapping.
        unsafe {
            let base = self.ubo.bytes.add(plan.ubo_off as usize);
            let slot = PN_VKB_FSR3_SLOT as usize;
            base.cast::<PnVkbFsr3Consts>().write(plan.consts);
            base.add(slot).cast::<PnVkbFsr3Spd>().write(plan.spd);
            base.add(2 * slot).cast::<[u32; 4]>().write(plan.rcas);
        }
        // SAFETY: the replay is recording cmd.
        unsafe { barrier(cmd, FILE, line!()) };
        let prev = &r.history[plan.prev_parity as usize];
        let next = &r.history[plan.parity as usize];
        if plan.first {
            // SAFETY: new images have no contents. The LUT occupies the last 256 bytes.
            unsafe {
                for image in r.all() {
                    vka_img_barrier(cmd, image, 1, 0, 1)
                }
                let copy = BufferImageCopy {
                    buffer_offset: self.ubo.offset + u64::from(PN_VKB_FSR3_LUT_OFF),
                    aspect: 1,
                    layers: 1,
                    extent: [PN_VKB_FSR3_LUT_LEN as u32, 1, 1],
                    ..Default::default()
                };
                vkCmdCopyBufferToImage(cmd, self.ubo.buffer, r.lut.image, 1, 1, &copy);
            }
            for image in r.all() {
                if image != r.lut.image && image != r.info.image {
                    clear(cmd, image, [0.; 4])
                }
            }
        } else {
            // The first evaluation already cleared these images, including history.
            for image in [r.prev_depth.image, r.spd_atomic.image, r.spd.image] {
                clear(cmd, image, [0.; 4])
            }
            if plan.reset {
                clear(cmd, prev.acc.image, [0.; 4]);
            }
        }
        if plan.reset {
            clear(cmd, r.info.image, [-1., 1., 0., 0.])
        }
        // SAFETY: the replay is recording cmd.
        unsafe { barrier(cmd, FILE, line!()) };
        let exposure = r.info.view;
        let cur_luma = prev.luma.view;
        let mip = &r.spd.mips;
        for dp in &plan.dispatches[..plan.dispatch_count as usize] {
            let views: &[u64] = match dp.pass as usize {
                PN_VKB_FSR3_PASS_PREP => &[
                    vmv,
                    vdep,
                    vcol,
                    r.dmv.view,
                    r.ddepth.view,
                    r.prev_depth.view,
                    r.farthest.view,
                    cur_luma,
                ],
                PN_VKB_FSR3_PASS_LUMA => &[
                    cur_luma,
                    r.farthest.view,
                    r.spd_atomic.view,
                    r.info.view,
                    mip[0],
                    mip[1],
                    mip[2],
                    mip[3],
                    mip[4],
                    mip[5],
                    r.farthest_mip1.view,
                ],
                PN_VKB_FSR3_PASS_SCP => &[
                    cur_luma,
                    next.luma.view,
                    r.dmv.view,
                    exposure,
                    r.spd_atomic.view,
                    mip[0],
                    mip[1],
                    mip[2],
                    mip[3],
                    mip[4],
                    mip[5],
                ],
                PN_VKB_FSR3_PASS_SC => &[r.spd.view, r.shading.view],
                PN_VKB_FSR3_PASS_REACT => &[
                    r.prev_depth.view,
                    r.dmv.view,
                    r.ddepth.view,
                    r.def_react.view,
                    r.def_react.view,
                    prev.acc.view,
                    r.shading.view,
                    cur_luma,
                    exposure,
                    r.dreact.view,
                    r.locks.view,
                    next.acc.view,
                ],
                PN_VKB_FSR3_PASS_INSTAB => &[
                    exposure,
                    r.dreact.view,
                    r.dmv.view,
                    r.info.view,
                    prev.luma_hist.view,
                    r.farthest_mip1.view,
                    cur_luma,
                    next.luma_hist.view,
                    r.farthest.view,
                ],
                PN_VKB_FSR3_PASS_ACC | PN_VKB_FSR3_PASS_ACCS => &[
                    exposure,
                    r.dreact.view,
                    r.dmv.view,
                    prev.up.view,
                    r.lut.view,
                    r.farthest_mip1.view,
                    cur_luma,
                    r.farthest.view,
                    vcol,
                    next.up.view,
                    vout,
                    r.locks.view,
                ],
                PN_VKB_FSR3_PASS_RCAS => &[exposure, next.up.view, vout],
                _ => unreachable!(),
            };
            self.dispatch(cmd, dp, views, plan.ubo_off);
        }
    }
}

// The device lives for the process. Cache an unsupported device or setup failure too.
fn engine() -> Option<&'static Mutex<Engine>> {
    static ENGINE: OnceLock<Option<Mutex<Engine>>> = OnceLock::new();
    ENGINE
        .get_or_init(|| {
            let quads = device_support()
                .map_err(|why| red!("FSR 3.1: the device lacks {why}; using FSR 1"))
                .ok()?;
            let engine = Engine::new(quads)
                .map_err(|rc| red!("FSR 3.1: setup {rc}; using FSR 1"))
                .ok()?;
            say!("FSR 3.1 upscaler ready (quad shuffles: {quads})");
            Some(Mutex::new(engine))
        })
        .as_ref()
}

/// # Safety
/// The replay supplies a recording command buffer and live image and evaluation pointers.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_dlss_fsr3(
    cmd: Handle,
    src: *mut PnTexImg,
    sfmt: i32,
    dst: *mut PnTexImg,
    enc: i32,
    depth: *mut PnTexImg,
    motion: *mut PnTexImg,
    eval: *const Evaluation,
) -> i32 {
    if src == dst || [src, dst, depth, motion].iter().any(|v| v.is_null()) || eval.is_null() {
        static MISSING: Once = Once::new();
        MISSING.call_once(|| red!("FSR 3.1: missing colour, depth or motion input"));
        return 0;
    }
    let Some(engine) = engine() else { return 0 };
    let mut e = super::lock(engine);
    // SAFETY: only copy image metadata before vka_view can mutate the view cache.
    let (mut input, formats) = unsafe {
        let o = &*eval;
        let [sx, sy, _, rw, rh, _] = o.copy.sr;
        let [dx, dy, _, ow, oh, _] = o.copy.dr;
        (
            PnVkbFsr3EvalInput {
                src_x: sx,
                src_y: sy,
                rw: rw as u32,
                rh: rh as u32,
                src_w: (*src).w,
                src_h: (*src).h,
                src_aspect: (*src).aspect,
                src_samples: (*src).samples,
                src_base: (*src).base,
                dst_x: dx,
                dst_y: dy,
                ow: ow as u32,
                oh: oh as u32,
                dst_w: (*dst).w,
                dst_h: (*dst).h,
                dst_aspect: (*dst).aspect,
                dst_samples: (*dst).samples,
                dst_base: (*dst).base,
                dst_vk_fmt: (*dst).f.vk,
                dst_usage: (*dst).usage,
                dst_fmt_features: format_features((*dst).f.vk),
                depth_w: (*depth).w,
                depth_h: (*depth).h,
                depth_aspect: (*depth).aspect,
                depth_samples: (*depth).samples,
                motion_w: (*motion).w,
                motion_h: (*motion).h,
                enc,
                dlss_ready: enc != 0 && vka_dlss_ready() != 0,
                reset: o.reset,
                jitter: o.jitter,
                mv: o.mv,
                now_ns: now_ns(),
                ..Default::default()
            },
            [
                if sfmt != 0 {
                    sfmt
                } else if (*src).f.view != 0 {
                    (*src).f.view
                } else {
                    (*src).f.vk
                },
                (*depth).f.vk,
                (*motion).f.vk,
            ],
        )
    };
    if let Some(r) = &e.images {
        input.has_res = true;
        [input.cur_rw, input.cur_rh] = r.render;
        [input.cur_uw, input.cur_uh] = r.output;
        input.cur_out_fmt = r.format;
        input.cur_has_out = r.out.image != 0;
    }
    let mut t = PnVkbFsr3Target::default();
    // SAFETY: both planner records live through this call.
    let status = unsafe { pn_vkb_fsr3_resolve_target(&input, &mut t) };
    if status != PN_VKB_FSR3_TARGET_OK {
        static GEOMETRY: Once = Once::new();
        static FORMAT: Once = Once::new();
        if status == PN_VKB_FSR3_TARGET_BAD_GEOMETRY {
            GEOMETRY.call_once(||red!("FSR 3.1: unsupported evaluation (colour {}x{}+{},{} of {}x{}, depth {}x{}, motion {}x{}, output {}x{}+{},{} of {}x{})",
            input.rw,input.rh,input.src_x,input.src_y,input.src_w,input.src_h,input.depth_w,input.depth_h,input.motion_w,input.motion_h,
            input.ow,input.oh,input.dst_x,input.dst_y,input.dst_w,input.dst_h));
        } else if status == PN_VKB_FSR3_TARGET_BAD_FORMAT {
            FORMAT.call_once(||red!("FSR 3.1: output format {} is not a storage format (or no encoding copy for sRGB)",input.dst_vk_fmt));
        }
        return 0;
    }
    // SAFETY: replay owns these 2D images, with their first mip and layer.
    let view =
        |image, format, aspect| unsafe { vka_view(image, format, 1, aspect, 0, 1, 0, 1, null()) };
    let mut views = [
        view(src, formats[0], 1),
        view(depth, formats[1], 2),
        view(motion, formats[2], 1),
        0,
    ];
    if t.direct {
        views[3] = view(dst, input.dst_vk_fmt, 1)
    }
    if views[..3].contains(&0) || (t.direct && views[3] == 0) {
        static BAD_VIEW: Once = Once::new();
        BAD_VIEW.call_once(|| red!("FSR 3.1: input views {views:?}"));
        return 0;
    }
    if t.recreate {
        let new = match Images::new([input.rw, input.rh], &t) {
            Ok(new) => new,
            Err(rc) => {
                red!("FSR 3.1: internal image allocation failed ({rc})");
                return 0;
            }
        };
        say!(
            "FSR 3.1 upscaler: {}x{} -> {}x{} ({} output)",
            input.rw,
            input.rh,
            t.uw,
            t.uh,
            if t.direct { "direct" } else { "copied" }
        );
        if let Some(old) = e.images.replace(new) {
            // SAFETY: transfer ownership to the completion callback, after the last GPU use.
            unsafe { vka_after(vka_retire_fence(), retire, Box::into_raw(old).cast()) }
        }
    }
    let e = &mut *e;
    let Some(r) = &e.images else { return 0 };
    if !t.direct {
        views[3] = r.out.view
    }
    let mut plan = PnVkbFsr3Plan::default();
    // SAFETY: the validated target and the matching input live through planning.
    if !unsafe { pn_vkb_fsr3_plan_eval(&input, &t, &mut plan) } {
        return 0;
    }
    if e.logged < 3 {
        e.logged += 1;
        say!(
            "FSR 3.1 evaluation: {}x{} -> {}x{}, jitter {:.3} {:.3}, motion scale {:.1} {:.1}, reset {}, depth format {}, motion format {}",
            input.rw,
            input.rh,
            t.uw,
            t.uh,
            input.jitter[0],
            input.jitter[1],
            input.mv[0],
            input.mv[1],
            input.reset,
            formats[1],
            formats[2]
        );
    }
    e.record(cmd, r, &plan, views);
    let (x, y) = (input.dst_x, input.dst_y);
    let (w, h) = (t.uw as i32, t.uh as i32);
    // SAFETY: target validation checked the rectangle and selected the legal output path.
    unsafe {
        if enc != 0 {
            barrier(cmd, FILE, line!());
            if vka_dlss_scale(
                cmd,
                r.out.view,
                0,
                0,
                w,
                h,
                t.uw,
                t.uh,
                dst.cast(),
                0,
                x,
                y,
                t.ow as i32,
                t.oh as i32,
                1,
            ) == 0
            {
                return 0;
            }
        } else if !t.direct {
            barrier(cmd, FILE, line!());
            let image = (*dst).img as u64;
            let l = Layers::FIRST;
            if t.scaled {
                let blit = ImageBlit {
                    from: l,
                    from_box: [[0; 3], [w, h, 1]],
                    to: l,
                    to_box: [[x, y, 0], [x + t.ow as i32, y + t.oh as i32, 1]],
                };
                vkCmdBlitImage(cmd, r.out.image, 1, image, 1, 1, &blit, 1);
            } else {
                let copy = ImageCopy {
                    from: l,
                    from_at: [0; 3],
                    to: l,
                    to_at: [x, y, 0],
                    extent: [t.uw, t.uh, 1],
                };
                vkCmdCopyImage(cmd, r.out.image, 1, image, 1, 1, &copy);
            }
        }
    }
    // SAFETY: the replay is recording cmd.
    unsafe { barrier(cmd, FILE, line!()) };
    static NOTED: Once = Once::new();
    NOTED.call_once(|| {
        say!(
            "DLSS replaced by FSR 3.1: {}x{} -> {w}x{h}, sharpening {}",
            input.rw,
            input.rh,
            plan.sharpen
        )
    });
    1
}
