// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A compute pass of the textures' own: a shader that reads one buffer, or samples an image, and writes another, with a few
//! push constants.

use super::Tex;
use super::vk::*;
use std::ffi::c_int;
use std::ptr::{from_ref, null};

/// The pipeline and what it is made of; 0 = not made.
#[derive(Clone, Copy, Default)]
pub(super) struct Kernel {
    set_layout: u64,
    layout: u64,
    pipeline: u64,
}

/// What a pass reads or writes.
pub(super) enum End {
    Buffer(BufferPart),
    /// A `VkImageView` in the general layout.
    Image(u64),
}

/// How a pipeline is made.
pub(super) struct KernelInfo<'a> {
    pub code: &'a [u32],
    /// The sampler it reads an image with, 0: it reads a buffer.
    pub sampler: u64,
    pub writes_image: bool,
    /// Bytes of push constants.
    pub constants: usize,
    /// A frame waits for it.
    pub in_frame: bool,
    /// The compile waits for its turn among the background's; not zero any more: it is not started. Null: it starts at
    /// once, for the draw thread, which would wait seconds behind a prewarm and could not be stopped with the app.
    pub stop: *const c_int,
}

impl Tex {
    /// The pipeline and the nanoseconds its compile took, or the `VkResult` that ended it with nothing left behind.
    pub(super) fn make_kernel(&self, info: &KernelInfo) -> Result<(Kernel, u64), i32> {
        let mut k = Kernel::default();
        match self.fill_kernel(info, &mut k) {
            Ok(ns) => Ok((k, ns)),
            Err(r) => {
                self.free_kernel(&k);
                Err(r)
            }
        }
    }

    pub(super) fn free_kernel(&self, k: &Kernel) {
        // SAFETY: made by this device; no command buffer that is recorded uses them.
        unsafe {
            if k.pipeline != 0 {
                (self.vk.destroy_pipeline)(self.device(), k.pipeline, null());
            }
            if k.layout != 0 {
                (self.vk.destroy_pipeline_layout)(self.device(), k.layout, null());
            }
            if k.set_layout != 0 {
                (self.vk.destroy_set_layout)(self.device(), k.set_layout, null());
            }
        }
    }

    fn fill_kernel(&self, info: &KernelInfo, k: &mut Kernel) -> Result<u64, i32> {
        let slot = |binding, kind| SetLayoutBinding {
            binding,
            kind,
            count: 1,
            stages: STAGE_SHADER_COMPUTE,
            samplers: null(),
        };
        let to = if info.writes_image {
            DESCRIPTOR_STORAGE_IMAGE
        } else {
            DESCRIPTOR_STORAGE_BUFFER
        };
        let mut slots = [slot(0, DESCRIPTOR_STORAGE_BUFFER), slot(1, to)];
        if info.sampler != 0 {
            (slots[0].kind, slots[0].samplers) = (DESCRIPTOR_COMBINED_SAMPLER, &info.sampler);
        }
        let sets = SetLayoutInfo {
            flags: if self.push.is_some() {
                SET_LAYOUT_PUSH
            } else {
                0
            },
            count: 2,
            bindings: slots.as_ptr(),
            ..Default::default()
        };
        k.set_layout = Vk::make(self.device(), self.vk.create_set_layout, &sets)?;
        let constants = PushRange {
            stages: STAGE_SHADER_COMPUTE,
            offset: 0,
            size: info.constants as u32,
        };
        let layout = PipelineLayoutInfo {
            sets: 1,
            set_layouts: &k.set_layout,
            ranges: 1,
            push: &constants,
            ..Default::default()
        };
        k.layout = Vk::make(self.device(), self.vk.create_pipeline_layout, &layout)?;
        let shader = ShaderInfo {
            size: size_of_val(info.code),
            code: info.code.as_ptr(),
            ..Default::default()
        };
        let module = Vk::make(self.device(), self.vk.create_shader, &shader)?;
        let pipeline = ComputePipelineInfo {
            stage: ShaderStage {
                stage: STAGE_SHADER_COMPUTE,
                module,
                name: c"main".as_ptr(),
                ..Default::default()
            },
            layout: k.layout,
            base_index: -1,
            ..Default::default()
        };
        let mut ns = 0;
        // SAFETY: a complete description that outlives the call; the module is needed for the compile alone.
        let r = unsafe {
            let (what, made) = (from_ref(&pipeline).cast(), &mut k.pipeline);
            let _main = crate::pipeline::cache::read_main_if(crate::pipeline::cache::handle());
            let r = (self.host.compile)(what, info.in_frame, info.stop, made, &mut ns);
            drop(_main);
            (self.vk.destroy_shader)(self.device(), module, null());
            r
        };
        if r == 0 { Ok(ns) } else { Err(r) }
    }

    /// What the next dispatch reads and writes. false: this submission has no descriptor set left.
    pub(super) fn bind_buffers(&self, cmd: Handle, k: &Kernel, from: &End, to: &End) -> bool {
        let set = if self.push.is_some() {
            0
        } else {
            // SAFETY: a set of this submission.
            unsafe { (self.host.descriptor_set)(k.set_layout) }
        };
        if self.push.is_none() && set == 0 {
            return false;
        }
        let images = [from, to].map(|end| ImageUse {
            sampler: 0, // (the layout's own)
            view: if let End::Image(view) = end { *view } else { 0 },
            layout: LAYOUT_GENERAL,
        });
        let write = |binding: usize, end: &End, image_kind| {
            let mut w = WriteSet {
                set,
                binding: binding as u32,
                count: 1,
                kind: image_kind,
                ..Default::default()
            };
            match end {
                End::Buffer(part) => (w.kind, w.buffers) = (DESCRIPTOR_STORAGE_BUFFER, part),
                End::Image(_) => w.images = &images[binding],
            }
            w
        };
        let writes = [
            write(0, from, DESCRIPTOR_COMBINED_SAMPLER),
            write(1, to, DESCRIPTOR_STORAGE_IMAGE),
        ];
        // SAFETY: a command buffer being recorded; what the writes point to outlives the calls.
        unsafe {
            if let Some(push) = self.push {
                push(cmd, BIND_COMPUTE, k.layout, 0, 2, writes.as_ptr());
            } else {
                (self.vk.update_sets)(self.device(), 2, writes.as_ptr(), 0, null());
                (self.vk.cmd_bind_sets)(cmd, BIND_COMPUTE, k.layout, 0, 1, &set, 0, null());
            }
        }
        true
    }

    pub(super) fn bind_kernel(&self, cmd: Handle, k: &Kernel) {
        // SAFETY: a command buffer being recorded.
        unsafe { (self.vk.cmd_bind_pipeline)(cmd, BIND_COMPUTE, k.pipeline) }
    }

    /// `constants`: the bytes the shader's push constants are, as [`KernelInfo::constants`] says.
    pub(super) fn dispatch<T>(&self, cmd: Handle, k: &Kernel, constants: &T, groups: [u32; 2]) {
        let size = size_of::<T>() as u32;
        // SAFETY: a command buffer being recorded outside a pass.
        unsafe {
            let bytes = from_ref(constants).cast();
            (self.vk.cmd_push_constants)(cmd, k.layout, STAGE_SHADER_COMPUTE, 0, size, bytes);
            (self.vk.cmd_dispatch)(cmd, groups[0], groups[1], 1);
        }
    }

    /// A memory barrier from the stages `from` to the stages `to`.
    pub(super) fn barrier(
        &self,
        cmd: Handle,
        from: u32,
        to: u32,
        src_access: u32,
        dst_access: u32,
    ) {
        let all = MemoryBarrier {
            src_access,
            dst_access,
            ..Default::default()
        };
        let all = from_ref(&all).cast();
        // SAFETY: a command buffer being recorded.
        unsafe {
            (self.vk.cmd_pipeline_barrier)(cmd, from, to, 0, 1, all, 0, null(), 0, null());
        }
    }
}

/// Shared quad index conversion uses the same storage-buffer pipeline layout
/// as the texture conversions. Each invocation consumes one 64-byte record.
pub(crate) struct QuadKernel(Kernel);

impl QuadKernel {
    pub(crate) fn new() -> Result<Self, i32> {
        let t = super::tex().ok_or(-3)?;
        if t.push.is_none() {
            return Err(-8);
        }
        let (k, _) = t.make_kernel(&KernelInfo {
            code: super::quadind::QUADIND,
            sampler: 0,
            writes_image: false,
            constants: 4,
            in_frame: true,
            stop: null(),
        })?;
        Ok(Self(k))
    }

    pub(crate) fn convert(
        &self,
        cmd: Handle,
        records: &BufferPart,
        note: BufferPart,
        limit: u32,
        n: u32,
    ) -> bool {
        let Some(t) = super::tex() else { return false };
        if !t.bind_buffers(cmd, &self.0, &End::Buffer(*records), &End::Buffer(note)) {
            return false;
        }
        t.bind_kernel(cmd, &self.0);
        t.dispatch(cmd, &self.0, &limit, [n, 1]);
        true
    }
}
