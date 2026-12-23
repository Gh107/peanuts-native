// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Levels packed back into their block-linear storage by the GPU: what `rt-texture` planned (`writeback`), recorded.

use super::compute::{Kernel, KernelInfo, To};
use super::vk::*;
use super::{Tex, tex};
use rt_texture::block_linear_spv::BLOCK_LINEAR_SPV;
use rt_texture::writeback::{PnTiledWbGroupPlan, PnTiledWbLevelPlan};
use std::ffi::c_void;
use std::ptr::null;
use std::slice::from_raw_parts;
use std::sync::OnceLock;

/// An image's rendered levels on their way into the texture's storage.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbTiledWb {
    pub image: u64,
    /// The texture's storage in guest memory.
    pub storage: u64,
    /// A buffer the levels' rows are copied into first.
    pub staging: u64,
    pub staging_off: u64,
    pub staging_size: u64,
    pub levels: *const PnTiledWbLevelPlan,
    pub groups: *const PnTiledWbGroupPlan,
    pub n_levels: u32,
    pub n_groups: u32,
}

/// Rows in one buffer packed into one level's storage in another.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbTiledCopy {
    pub src: u64,
    pub src_base: u64,
    pub src_bytes: u64,
    pub dst: u64,
    pub dst_base: u64,
    pub dst_bytes: u64,
    /// The shader's push constants, and its groups.
    pub push_g: [u32; 9],
    pub groups_x: u32,
}

impl Tex {
    /// The shader's pipeline: tried once.
    fn tiled_kernel(&self) -> Option<&'static Kernel> {
        static KERNEL: OnceLock<Option<Kernel>> = OnceLock::new();
        let make = || {
            let info = KernelInfo {
                code: BLOCK_LINEAR_SPV,
                writes_image: false,
                constants: size_of::<[u32; 9]>(),
                in_frame: true,
                stop: null(),
            };
            self.make_kernel(&info).ok().map(|(k, _)| k)
        };
        KERNEL.get_or_init(make).as_ref()
    }

    /// Everything before done and seen by everything after.
    fn full_barrier(&self, cmd: Handle, line: u32) {
        // SAFETY: a command buffer being recorded.
        unsafe { (self.host.barrier)(cmd, c"tiled_wb.rs".as_ptr(), line as i32) }
    }
}

/// Whether block-linear storage can be written by the GPU: makes the pipeline at the first call.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_tiled_wb_ready() -> bool {
    tex().is_some_and(|t| t.tiled_kernel().is_some())
}

/// Records the levels' write-back into `cmd`, outside a render pass; the levels done, by bit. The caller made the staging
/// buffer after [`pn_vkb_tiled_wb_ready`].
///
/// # Safety
///
/// `cmd` is being recorded by this thread; `w` is a plan for its image, with its arrays.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tiled_wb_record(cmd: *mut c_void, w: *const PnVkbTiledWb) -> u32 {
    // SAFETY: as documented.
    let w = unsafe { &*w };
    // SAFETY: as documented.
    let (levels, groups) = unsafe {
        (
            from_raw_parts(w.levels, w.n_levels as usize),
            from_raw_parts(w.groups, w.n_groups as usize),
        )
    };
    let Some((t, k)) = tex().and_then(|t| Some((t, t.tiled_kernel()?))) else {
        return 0;
    };
    // a level is a bit of the answer
    let mut copies = [BufferImageCopy::default(); u32::BITS as usize];
    for (copy, l) in copies.iter_mut().zip(levels) {
        *copy = BufferImageCopy {
            buffer_offset: w.staging_off + l.buf_offset,
            row_length: l.buf_row_len,
            aspect: ASPECT_COLOR,
            level: l.lv,
            layers: 1,
            extent: [l.img_w, l.img_h, 1],
            ..Default::default()
        };
    }
    t.full_barrier(cmd, line!());
    // SAFETY: the image and the buffer of the plan.
    unsafe {
        let (n, copies) = (levels.len().min(copies.len()) as u32, copies.as_ptr());
        (t.vk.cmd_copy_image_to_buffer)(cmd, w.image, LAYOUT_GENERAL, w.staging, n, copies);
    }
    t.barrier(
        cmd,
        STAGE_TRANSFER,
        STAGE_COMPUTE,
        ACCESS_TRANSFER_WRITE,
        ACCESS_SHADER_READ,
    );
    t.bind_kernel(cmd, k);
    let from = BufferPart {
        buffer: w.staging,
        offset: w.staging_off,
        range: w.staging_size,
    };
    let mut done = 0;
    for g in groups {
        let to = BufferPart {
            buffer: g.dst_buf,
            offset: g.bind_base,
            range: g.bind_size,
        };
        if !t.bind_buffers(cmd, k, &from, &To::Buffer(to)) {
            break;
        }
        for l in levels.iter().skip(g.first as usize).take(g.count as usize) {
            t.dispatch(cmd, k, &l.push_g, [l.groups_x, 1]);
            // SAFETY: a note to the replay.
            unsafe { (t.host.storage_written)(w.storage + l.base, l.bytes) };
            done |= 1 << l.lv;
        }
    }
    // SAFETY: a note to the replay.
    unsafe { (t.host.pipeline_changed)() };
    done
}

/// Records one level's rows from a buffer into its storage, outside a render pass and between full barriers. false: nothing
/// was recorded.
///
/// # Safety
///
/// `cmd` is being recorded by this thread; `c` names buffers of this device.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tiled_wb_copy(cmd: *mut c_void, c: *const PnVkbTiledCopy) -> bool {
    // SAFETY: as documented.
    let c = unsafe { &*c };
    let Some((t, k)) = tex().and_then(|t| Some((t, t.tiled_kernel()?))) else {
        return false;
    };
    let from = BufferPart {
        buffer: c.src,
        offset: c.src_base,
        range: c.src_bytes,
    };
    let to = To::Buffer(BufferPart {
        buffer: c.dst,
        offset: c.dst_base,
        range: c.dst_bytes,
    });
    if !t.bind_buffers(cmd, k, &from, &to) {
        return false;
    }
    t.full_barrier(cmd, line!());
    t.bind_kernel(cmd, k);
    t.dispatch(cmd, k, &c.push_g, [c.groups_x, 1]);
    // SAFETY: a note to the replay.
    unsafe { (t.host.pipeline_changed)() };
    t.full_barrier(cmd, line!());
    true
}
