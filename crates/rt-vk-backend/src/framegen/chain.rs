// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! LSFG 4 for pictures of one size: the images of its plan in one allocation, a descriptor set per pass, and the passes
//! recorded in the plan's order.

use super::Gpu;
use super::kernels::Kernels;
use super::times::Times;
use super::vk::*;
pub use rt_framegen::PN_LSFG_MAX_GENERATIONS as MAX_GENERATED;
use rt_framegen::dxbc::BindingKind;
use rt_framegen::lsfg4::{Constants, Format, Measured, NOTHING, OUTPUT, Part, Pass, Plan, groups};
use std::ptr::null;

/// The phases of all counts of generated frames: 1/2, 1/3, 2/3, 1/4, 2/4, 3/4.
const PHASES: usize = 6;
/// Without a generated frame for this many game frames nothing is prepared any more.
const QUIET: u32 = 8;

struct Picture {
    image: u64,
    view: u64,
}

struct Step {
    program: u32,
    barrier: bool,
    part: Part,
    groups: [u32; 2],
    set: u64,
}

pub struct Chain {
    plan: Plan,
    /// The plan's images, then one of zeros.
    pictures: Vec<Picture>,
    memory: Vec<u64>,
    constants: u64,
    pool: u64,
    outputs: [u64; MAX_GENERATED],
    views: [u64; MAX_GENERATED],
    prepare: [Vec<Step>; 2],
    compare: [Vec<Step>; 2],
    /// For each bank, one step per phase.
    generate: [Vec<Step>; 2],
    times: Times,
    cleared: bool,
    /// The last game frame whose features are there.
    prepared: Option<u64>,
    quiet: u32,
}

/// The place of generated frame `g` of `n` among the phases.
fn phase(n: usize, g: usize) -> usize {
    n * (n - 1) / 2 + g
}

impl Chain {
    pub fn new(
        gpu: &Gpu,
        kernels: &Kernels,
        size: [u32; 2],
        flow: u32,
        outputs: [u64; MAX_GENERATED],
        views: [u64; MAX_GENERATED],
    ) -> Result<Self, String> {
        let plan = Plan::new(size, flow).ok_or_else(|| {
            let [w, h] = size;
            format!("LSFG 4 cannot take {w}x{h} at {flow} % motion estimation (128 to 4096 pixels)")
        })?;
        let mut c = Self {
            plan,
            pictures: Vec::new(),
            memory: Vec::new(),
            constants: 0,
            pool: 0,
            outputs,
            views,
            prepare: Default::default(),
            compare: Default::default(),
            generate: Default::default(),
            times: Times::new(gpu),
            cleared: false,
            prepared: None,
            quiet: 0,
        };
        match c.fill(gpu, kernels, flow) {
            Ok(()) => Ok(c),
            Err(r) => {
                c.free(gpu);
                Err(format!("LSFG 4's images and descriptors: {r}"))
            }
        }
    }

    /// The GPU is done with it.
    pub fn free(&self, gpu: &Gpu) {
        let (vk, device) = (&gpu.vk, gpu.device);
        self.times.free(vk, device);
        // SAFETY: all made by this device, and no submission uses them any more. Vulkan takes 0 for nothing.
        unsafe {
            (vk.destroy_descriptor_pool)(device, self.pool, null());
            (vk.destroy_buffer)(device, self.constants, null());
            for p in &self.pictures {
                (vk.destroy_image_view)(device, p.view, null());
                (vk.destroy_image)(device, p.image, null());
            }
            for &m in &self.memory {
                (vk.free_memory)(device, m, null());
            }
        }
    }

    fn fill(&mut self, gpu: &Gpu, kernels: &Kernels, flow: u32) -> Result<(), i32> {
        self.make_pictures(gpu)?;
        let stride = self.make_constants(gpu, flow)?;

        let passes = self.plan.prepare.iter().chain(&self.plan.compare).flatten();
        let mut count = 0;
        let mut each = [0; 4];
        let generate = self.plan.generate.iter().flat_map(|p| [p; PHASES]);
        for pass in passes.chain(generate) {
            count += 1;
            for b in &kernels.get(pass.program).bindings {
                each[b.kind as usize] += 1;
            }
        }
        let sizes = [
            (DESCRIPTOR_UNIFORM_BUFFER, each[0]),
            (DESCRIPTOR_SAMPLER, each[1]),
            (DESCRIPTOR_SAMPLED_IMAGE, each[2]),
            (DESCRIPTOR_STORAGE_IMAGE, each[3]),
        ]
        .map(|(descriptor, count)| PoolSize { descriptor, count });
        let info = DescriptorPoolInfo {
            sets: count,
            sizes: sizes.len() as u32,
            size: sizes.as_ptr(),
            ..Default::default()
        };
        self.pool = make(gpu.device, gpu.vk.create_descriptor_pool, &info)?;

        for bank in 0..2 {
            let steps = |passes: &[Pass]| -> Result<Vec<Step>, i32> {
                passes
                    .iter()
                    .map(|p| self.step(gpu, kernels, p, 0, stride))
                    .collect()
            };
            let prepare = steps(&self.plan.prepare[bank])?;
            let compare = steps(&self.plan.compare[bank])?;
            let mut generate = Vec::new();
            for at in 0..PHASES {
                generate.push(self.step(gpu, kernels, &self.plan.generate[bank], at, stride)?);
            }
            (self.prepare[bank], self.compare[bank]) = (prepare, compare);
            self.generate[bank] = generate;
        }
        Ok(())
    }

    fn make_pictures(&mut self, gpu: &Gpu) -> Result<(), i32> {
        let (vk, device) = (&gpu.vk, gpu.device);
        let mut wanted = self.plan.images.clone();
        // what is read where a pass has nothing
        wanted.push(rt_framegen::lsfg4::Image {
            size: [1, 1],
            format: Format::Rgba8,
        });
        let mut places = Vec::new();
        let (mut size, mut types) = (0u64, !0);
        for (n, i) in wanted.iter().enumerate() {
            // a frame is only copied (out of it for DM_LSFG_DUMP) and sampled, so the driver may keep it compressed
            let own = if self.plan.frames.contains(&(n as u32)) {
                USAGE_TRANSFER_SRC
            } else {
                USAGE_STORAGE
            };
            let info = ImageInfo {
                dimensions: 1,
                format: vk_format(i.format),
                extent: [i.size[0], i.size[1], 1],
                levels: 1,
                layers: 1,
                samples: 1,
                usage: USAGE_SAMPLED | USAGE_TRANSFER_DST | own,
                ..Default::default()
            };
            let image = make(device, vk.create_image, &info)?;
            self.pictures.push(Picture { image, view: 0 });
            let mut needs = MemoryRequirements::default();
            // SAFETY: the image made above.
            unsafe { (vk.image_requirements)(device, image, &mut needs) }
            let at = size.next_multiple_of(needs.alignment.max(1));
            places.push(at);
            size = at + needs.size;
            types &= needs.types;
        }
        let memory = gpu.allocate(size, types, MEMORY_DEVICE_LOCAL)?;
        self.memory.push(memory);
        for ((p, at), i) in self.pictures.iter_mut().zip(places).zip(&wanted) {
            // SAFETY: a new image and its place in the allocation.
            let r = unsafe { (vk.bind_image_memory)(device, p.image, memory, at) };
            if r != 0 {
                return Err(r);
            }
            let info = ImageViewInfo {
                image: p.image,
                dimensions: 1,
                format: vk_format(i.format),
                range: WHOLE,
                ..Default::default()
            };
            p.view = make(device, vk.create_image_view, &info)?;
        }
        gpu.log(format!(
            "frame generation: LSFG 4 holds {} images in {:.1} MiB",
            wanted.len(),
            size as f64 / f64::from(1 << 20)
        ));
        Ok(())
    }

    /// One block for each phase, and how far they are apart.
    fn make_constants(&mut self, gpu: &Gpu, flow: u32) -> Result<u64, i32> {
        let (vk, device) = (&gpu.vk, gpu.device);
        let block = size_of::<Constants>() as u64;
        let stride = block.next_multiple_of(gpu.uniform_align.max(1));
        let info = BufferInfo {
            size: stride * PHASES as u64,
            usage: BUFFER_UNIFORM,
            ..Default::default()
        };
        self.constants = make(device, vk.create_buffer, &info)?;
        let mut needs = MemoryRequirements::default();
        // SAFETY: the buffer made above.
        unsafe { (vk.buffer_requirements)(device, self.constants, &mut needs) }
        let memory = gpu.allocate(needs.size, needs.types, MEMORY_HOST_VISIBLE_COHERENT)?;
        self.memory.push(memory);
        let mut at = std::ptr::null_mut();
        // SAFETY: the buffer's own memory, mapped until it is freed; the blocks lie inside.
        unsafe {
            let r = (vk.bind_buffer_memory)(device, self.constants, memory, 0);
            let r = if r == 0 {
                (vk.map_memory)(device, memory, 0, needs.size, 0, &mut at)
            } else {
                r
            };
            if r != 0 {
                return Err(r);
            }
            for n in 1..=MAX_GENERATED {
                for g in 0..n {
                    let c = Constants::new(flow, (g + 1) as f32 / (n + 1) as f32);
                    let place = at.cast::<u8>().add(phase(n, g) * stride as usize);
                    place.cast::<Constants>().write_unaligned(c);
                }
            }
        }
        Ok(stride)
    }

    /// The pass with its descriptors. `at`: the phase, and with it which output a generated frame goes to.
    fn step(
        &self,
        gpu: &Gpu,
        kernels: &Kernels,
        pass: &Pass,
        at: usize,
        stride: u64,
    ) -> Result<Step, i32> {
        let kernel = kernels.get(pass.program);
        let info = SetInfo {
            pool: self.pool,
            count: 1,
            layouts: &kernel.set_layout,
            ..Default::default()
        };
        let mut set = 0;
        // SAFETY: a pool with room for every pass.
        match unsafe { (gpu.vk.allocate_sets)(gpu.device, &info, &mut set) } {
            0 => {}
            r => return Err(r),
        }
        let constants = BufferPart {
            buffer: self.constants,
            offset: at as u64 * stride,
            range: size_of::<Constants>() as u64,
        };
        let generated = [0, 0, 1, 0, 1, 2][at];
        // the plan names an image for every binding a program writes to
        const NOT_IN_THE_PLAN: i32 = -3;
        let zeros = self.pictures.len() - 1;
        let images = kernel.bindings.iter().map(|b| {
            let register = b.register as usize;
            let id = match b.kind {
                BindingKind::Constants => return Ok(ImageUse::default()),
                BindingKind::Sampler => {
                    return Ok(ImageUse {
                        sampler: gpu.samplers[register.min(1)],
                        ..Default::default()
                    });
                }
                BindingKind::Texture => pass.reads.get(register).copied().unwrap_or(NOTHING),
                BindingKind::Image => *pass.writes.get(register).ok_or(NOT_IN_THE_PLAN)?,
            };
            let view = match id {
                NOTHING => self.pictures[zeros].view,
                OUTPUT => self.views[generated],
                id => self.pictures[id as usize].view,
            };
            Ok(ImageUse {
                sampler: 0,
                view,
                layout: LAYOUT_GENERAL,
            })
        });
        let images: Vec<ImageUse> = images.collect::<Result<_, i32>>()?;
        let writes: Vec<WriteSet> = kernel
            .bindings
            .iter()
            .zip(&images)
            .map(|(b, image)| WriteSet {
                set,
                binding: b.slot,
                count: 1,
                descriptor: descriptor(b.kind),
                images: image,
                buffers: &constants,
                ..Default::default()
            })
            .collect();
        // SAFETY: what the writes point to outlives the call.
        unsafe {
            (gpu.vk.update_sets)(gpu.device, writes.len() as u32, writes.as_ptr(), 0, null());
        }
        Ok(Step {
            program: pass.program,
            barrier: pass.barrier,
            part: pass.part,
            groups: groups(pass, kernel.group),
            set,
        })
    }

    /// What the GPU took since this was last asked, once there are enough frames to say it.
    pub fn measured(&mut self) -> Option<Measured> {
        self.times.latest.take()
    }

    /// The image game frame `count` is copied into, in the general layout.
    pub fn input(&self, count: u64) -> u64 {
        self.pictures[self.plan.frames[(count & 1) as usize] as usize].image
    }

    /// The two game frames there are, by the bank they are in: frame `count` is in `count & 1`. None before the first one.
    pub fn frames(&self) -> Option<([u64; 2], [u32; 2])> {
        let [a, b] = self.plan.frames.map(|n| n as usize);
        let images = [self.pictures[a].image, self.pictures[b].image];
        self.cleared.then_some((images, self.plan.images[a].size))
    }

    /// Before the first copy: every image in its layout, and zeros in them.
    pub fn begin(&mut self, gpu: &Gpu, cmd: Handle) {
        if std::mem::replace(&mut self.cleared, true) {
            return;
        }
        let images = || self.pictures.iter().map(|p| p.image);
        let barriers: Vec<ImageBarrier> = images()
            .chain(self.outputs)
            .map(|image| ImageBarrier {
                dst_access: ACCESS_TRANSFER_WRITE,
                from: LAYOUT_UNDEFINED,
                to: LAYOUT_GENERAL,
                src_family: !0,
                dst_family: !0,
                image,
                range: WHOLE,
                ..Default::default()
            })
            .collect();
        // SAFETY: a command buffer being recorded, and images no submission uses yet.
        unsafe {
            let n = barriers.len() as u32;
            let (all, to) = (STAGE_ALL, STAGE_TRANSFER);
            (gpu.vk.cmd_pipeline_barrier)(
                cmd,
                all,
                to,
                0,
                0,
                null(),
                0,
                null(),
                n,
                barriers.as_ptr(),
            );
        }
        for image in images() {
            self.clear(gpu, cmd, image);
        }
        gpu.barrier(
            cmd,
            STAGE_TRANSFER,
            ACCESS_TRANSFER_WRITE,
            STAGE_ALL,
            ACCESS_MEMORY,
        );
    }

    fn clear(&self, gpu: &Gpu, cmd: Handle, image: u64) {
        // SAFETY: a command buffer being recorded, an image in the general layout.
        unsafe {
            (gpu.vk.cmd_clear_color_image)(cmd, image, LAYOUT_GENERAL, &[0.0; 4], 1, &WHOLE);
        }
    }

    /// After game frame `count` was copied in: up to `wanted` generated frames between it and the one before. How many
    /// were recorded.
    pub fn record(
        &mut self,
        gpu: &Gpu,
        kernels: &Kernels,
        cmd: Handle,
        slot: usize,
        count: u64,
        wanted: usize,
    ) -> usize {
        let wanted = wanted.min(MAX_GENERATED);
        self.quiet = if wanted > 0 { 0 } else { self.quiet + 1 };
        if self.quiet > QUIET {
            return 0;
        }
        gpu.barrier(
            cmd,
            STAGE_TRANSFER,
            ACCESS_TRANSFER_WRITE,
            STAGE_COMPUTE,
            ACCESS_SHADER,
        );
        if let Some(line) = self.times.begin(&gpu.vk, gpu.device, cmd, slot) {
            gpu.log(line);
        }
        let bank = (count & 1) as usize;
        let follows = count
            .checked_sub(1)
            .is_some_and(|n| self.prepared == Some(n));
        if !follows {
            // the mask remembers the pair before, which is none
            self.clear(gpu, cmd, self.pictures[self.plan.past as usize].image);
            gpu.barrier(
                cmd,
                STAGE_TRANSFER,
                ACCESS_TRANSFER_WRITE,
                STAGE_COMPUTE,
                ACCESS_SHADER,
            );
        }
        let mut run = |steps| run(gpu, kernels, (cmd, slot), steps, &mut self.times);
        run(&self.prepare[bank]);
        self.prepared = Some(count);
        if !follows || wanted == 0 {
            return 0;
        }
        run(&self.compare[bank]);
        let first = phase(wanted, 0);
        run(&self.generate[bank][first..first + wanted]);
        wanted
    }
}

/// Records the passes; a barrier where the plan has one, a timestamp where a part ends.
fn run(
    gpu: &Gpu,
    kernels: &Kernels,
    (cmd, slot): (Handle, usize),
    steps: &[Step],
    times: &mut Times,
) {
    let mut bound = 0;
    for (n, step) in steps.iter().enumerate() {
        if step.barrier {
            let (stage, write) = (STAGE_COMPUTE, ACCESS_SHADER_WRITE);
            gpu.barrier(cmd, stage, write, stage, ACCESS_SHADER);
        }
        let kernel = kernels.get(step.program);
        // SAFETY: a command buffer being recorded; the pipeline, its layout and the set belong together.
        unsafe {
            if std::mem::replace(&mut bound, step.program) != step.program {
                (gpu.vk.cmd_bind_pipeline)(cmd, BIND_COMPUTE, kernel.pipeline);
            }
            let (layout, set) = (kernel.layout, &step.set);
            (gpu.vk.cmd_bind_sets)(cmd, BIND_COMPUTE, layout, 0, 1, set, 0, null());
            (gpu.vk.cmd_dispatch)(cmd, step.groups[0], step.groups[1], 1);
        }
        let next = steps.get(n + 1);
        if next.is_none_or(|s| s.part != step.part || s.part == Part::Generate) {
            times.end(&gpu.vk, cmd, slot, step.part);
        }
    }
}

fn vk_format(f: Format) -> i32 {
    match f {
        Format::Rgba8 => FORMAT_R8G8B8A8_UNORM,
        Format::Rg16f => FORMAT_R16G16_SFLOAT,
        Format::R16f => FORMAT_R16_SFLOAT,
        Format::R8 => FORMAT_R8_UNORM,
    }
}

pub fn descriptor(kind: BindingKind) -> i32 {
    match kind {
        BindingKind::Constants => DESCRIPTOR_UNIFORM_BUFFER,
        BindingKind::Sampler => DESCRIPTOR_SAMPLER,
        BindingKind::Texture => DESCRIPTOR_SAMPLED_IMAGE,
        BindingKind::Image => DESCRIPTOR_STORAGE_IMAGE,
    }
}
