// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Draws, dispatches and transform feedback.

use super::{BufferRange, Named, PnNvnImpl, given, implementations, log_first, named};
use super::{record, start};
use rt_ir::objects::PnNvnCommandBuffer;
use rt_ir::*;
use std::ffi::c_int;
use std::mem::offset_of;

/// The most draws made of one multi-draw.
const MULTI_DRAWS: c_int = 1024;

pub(super) const PLAIN: PDraw = PDraw {
    prim: 0,
    first: 0,
    count: 0,
    instances: 1,
    base_instance: 0,
    ind: 0,
    mdi_cnt: 0,
    mdi_i: 0,
    mdi_n: 0,
    mdi_stride: 0,
};

const PLAIN_INDEXED: PDrawIdx = PDrawIdx {
    prim: 0,
    itype: 0,
    count: 0,
    base_vertex: 0,
    base_instance: 0,
    instances: 1,
    ibuf: 0,
    ind: 0,
    mdi_cnt: 0,
    mdi_i: 0,
    mdi_n: 0,
    mdi_stride: 0,
};

/// A draw carries the indirect and multi-draw fields (from `ind` on) only when it uses them: a plain indexed draw's record is
/// 0x28 bytes instead of 0x40 (`nvn_obj.h` `draw_rec` has the why).
#[inline(always)]
pub(super) fn draw(c: &mut PnNvnCommandBuffer, d: PDraw) {
    named(Named::Indirect, d.ind, 16);
    named(Named::Indirect, d.mdi_cnt, 4);
    if d.ind != 0 || d.mdi_cnt != 0 {
        return whole_draw(c, d);
    }
    let at = start(c, OP_DRAW, const { offset_of!(PDraw, ind) });
    // SAFETY: room for the fields before `ind`, which end 4 bytes short of it.
    unsafe {
        at.cast::<[i32; 6]>()
            .write([d.prim, d.first, d.count, d.instances, d.base_instance, 0]);
    }
}

fn whole_draw(c: &mut PnNvnCommandBuffer, d: PDraw) {
    let r = record::<PDraw>(c, OP_DRAW);
    (r.prim, r.first, r.count, r.instances) = (d.prim, d.first, d.count, d.instances);
    (r.base_instance, r.ind, r.mdi_cnt) = (d.base_instance, d.ind, d.mdi_cnt);
    (r.mdi_i, r.mdi_n, r.mdi_stride) = (d.mdi_i, d.mdi_n, d.mdi_stride);
}

#[inline(always)]
fn draw_indexed(c: &mut PnNvnCommandBuffer, d: PDrawIdx) {
    let size = if d.ind != 0 || d.count <= 0 {
        0
    } else {
        // `NVNindexType`: bytes, shorts, ints.
        let shift = match d.itype {
            0 => 0,
            1 => 1,
            _ => 2,
        };
        (d.count as u64) << shift
    };
    named(Named::IndexBuffer, d.ibuf, size);
    named(Named::Indirect, d.ind, 20);
    named(Named::Indirect, d.mdi_cnt, 4);
    if d.ind != 0 || d.mdi_cnt != 0 {
        *record::<PDrawIdx>(c, OP_DRAW_IDX) = d;
        return;
    }
    let at = start(c, OP_DRAW_IDX, const { offset_of!(PDrawIdx, ind) });
    // SAFETY: room for the fields before `ind`.
    unsafe {
        at.cast::<[i32; 6]>().write([
            d.prim,
            d.itype,
            d.count,
            d.base_vertex,
            d.base_instance,
            d.instances,
        ]);
        at.add(const { offset_of!(PDrawIdx, ibuf) })
            .cast::<u64>()
            .write(d.ibuf);
    }
}

unsafe extern "C" fn draw_arrays(
    c: &mut PnNvnCommandBuffer,
    prim: c_int,
    first: c_int,
    count: c_int,
) {
    draw(
        c,
        PDraw {
            prim,
            first,
            count,
            ..PLAIN
        },
    );
}

unsafe extern "C" fn draw_arrays_instanced(
    c: &mut PnNvnCommandBuffer,
    prim: c_int,
    first: c_int,
    count: c_int,
    base_instance: c_int,
    instances: c_int,
) {
    draw(
        c,
        PDraw {
            prim,
            first,
            count,
            instances,
            base_instance,
            ..PLAIN
        },
    );
}

/// The {count, instances, first, base instance} at `ind` are usually written by the GPU earlier in the frame (Hyrule Warriors:
/// Age of Calamity's first battle), so the replay makes a Vulkan indirect draw from the pool's buffer instead of reading them.
unsafe extern "C" fn draw_arrays_indirect(c: &mut PnNvnCommandBuffer, prim: c_int, ind: u64) {
    draw(c, PDraw { prim, ind, ..PLAIN });
}

unsafe extern "C" fn draw_elements_instanced(
    c: &mut PnNvnCommandBuffer,
    prim: c_int,
    itype: c_int,
    count: c_int,
    ibuf: u64,
    base_vertex: c_int,
    base_instance: c_int,
    instances: c_int,
) {
    draw_indexed(
        c,
        PDrawIdx {
            prim,
            itype,
            count,
            base_vertex,
            base_instance,
            instances,
            ibuf,
            ..PLAIN_INDEXED
        },
    );
}

unsafe extern "C" fn draw_elements(
    c: &mut PnNvnCommandBuffer,
    prim: c_int,
    itype: c_int,
    count: c_int,
    ibuf: u64,
) {
    draw_indexed(
        c,
        PDrawIdx {
            prim,
            itype,
            count,
            ibuf,
            ..PLAIN_INDEXED
        },
    );
}

unsafe extern "C" fn draw_elements_base_vertex(
    c: &mut PnNvnCommandBuffer,
    prim: c_int,
    itype: c_int,
    count: c_int,
    ibuf: u64,
    base_vertex: c_int,
) {
    draw_indexed(
        c,
        PDrawIdx {
            prim,
            itype,
            count,
            base_vertex,
            ibuf,
            ..PLAIN_INDEXED
        },
    );
}

/// As [`draw_arrays_indirect`].
unsafe extern "C" fn draw_elements_indirect(
    c: &mut PnNvnCommandBuffer,
    prim: c_int,
    itype: c_int,
    ibuf: u64,
    ind: u64,
) {
    draw_indexed(
        c,
        PDrawIdx {
            prim,
            itype,
            ibuf,
            ind,
            ..PLAIN_INDEXED
        },
    );
}

/// An indirect-count multi-draw's draws and stride (0: not representable) as its records name them.
macro_rules! multi {
    ($max:ident, $stride:ident) => {{
        if $max > MULTI_DRAWS {
            log_first!(
                1,
                "[nvn] [RED] indirect-count multi-draw of up to {} draws: only the first {MULTI_DRAWS} are made",
                $max
            );
        }
        ($max.min(MULTI_DRAWS), u16::try_from($stride).unwrap_or(0))
    }};
}

/// Indirect-count multi-draws (Monster Hunter Rise's GPU-driven scene: compute culling writes the draw records and a u32 count,
/// then up to `max` draws are made from them; 1 to 49 a call, stride 20, all in its sparse virtual pool). Each is recorded as
/// `max` ordinary indirect draws that carry the count's address and their index, and the whole multi-draw's size and stride: the
/// replay makes all of it at the first record, with the count read by the GPU (`vkCmdDraw*IndirectCount`, `vka_draw.c`).
unsafe extern "C" fn multi_draw_elements_indirect_count(
    c: &mut PnNvnCommandBuffer,
    prim: c_int,
    itype: c_int,
    ibuf: u64,
    ind: u64,
    mdi_cnt: u64,
    max: c_int,
    stride: i64,
) {
    let (max, mdi_stride) = multi!(max, stride);
    for mdi_i in 0..max {
        draw_indexed(
            c,
            PDrawIdx {
                prim,
                itype,
                ibuf,
                ind: ind.wrapping_add((mdi_i as u64).wrapping_mul(stride as u64)),
                mdi_cnt,
                mdi_i,
                mdi_n: max as u16,
                mdi_stride,
                ..PLAIN_INDEXED
            },
        );
    }
}

/// As [`multi_draw_elements_indirect_count`].
unsafe extern "C" fn multi_draw_arrays_indirect_count(
    c: &mut PnNvnCommandBuffer,
    prim: c_int,
    ind: u64,
    mdi_cnt: u64,
    max: c_int,
    stride: i64,
) {
    let (max, mdi_stride) = multi!(max, stride);
    for mdi_i in 0..max {
        draw(
            c,
            PDraw {
                prim,
                ind: ind.wrapping_add((mdi_i as u64).wrapping_mul(stride as u64)),
                mdi_cnt,
                mdi_i,
                mdi_n: max as u16,
                mdi_stride,
                ..PLAIN
            },
        );
    }
}

/// `nvnCommandBufferDispatchCompute`, or `DispatchComputeIndirect` if `ind` is not 0: the GPU then reads the three group counts
/// there. `caller` is the game's call.
///
/// # Safety
/// `c` must point to a command buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_rec_dispatch(
    c: *mut PnNvnCommandBuffer,
    x: c_int,
    y: c_int,
    z: c_int,
    ind: u64,
    caller: u64,
) {
    named(Named::Indirect, ind, 12);
    // SAFETY: the caller's contract.
    let r = record::<PDispatch>(unsafe { &mut *c }, OP_DISPATCH);
    (r.x, r.y, r.z, r.caller, r.ind) = (x, y, z, caller, ind);
}

/// Transform feedback (vertex outputs captured into buffers): Pokémon Legends: Z-A skins its characters this way. A vertex-only
/// program writes skinned positions and packed normals and tangents under rasterizer discard, and the character draws read
/// those buffers as vertex streams.
unsafe extern "C" fn bind_transform_feedback_buffer(
    c: &mut PnNvnCommandBuffer,
    index: c_int,
    address: u64,
    size: u64,
) {
    named(Named::TransformFeedback, address, size);
    let r = record::<PTfBind>(c, OP_TF_BIND);
    (r.index, r.addr, r.size) = (index, address, size);
}

unsafe extern "C" fn bind_transform_feedback_buffers(
    c: &mut PnNvnCommandBuffer,
    first: c_int,
    n: c_int,
    ranges: *const BufferRange,
) {
    // SAFETY: the game gives `n`.
    for (index, r) in (first..).zip(unsafe { given(ranges, n) }) {
        // SAFETY: takes numbers only.
        unsafe { bind_transform_feedback_buffer(c, index, r.address, r.size) };
    }
}

#[inline(always)]
fn transform_feedback(c: &mut PnNvnCommandBuffer, what: c_int, ctl: u64) {
    named(Named::TransformFeedback, ctl, 0);
    let r = record::<PTfState>(c, OP_TF_STATE);
    (r.what, r.ctl) = (what, ctl);
}

unsafe extern "C" fn begin_transform_feedback(c: &mut PnNvnCommandBuffer, ctl: u64) {
    transform_feedback(c, 0, ctl);
}

unsafe extern "C" fn end_transform_feedback(c: &mut PnNvnCommandBuffer, ctl: u64) {
    transform_feedback(c, 1, ctl);
}

unsafe extern "C" fn pause_transform_feedback(c: &mut PnNvnCommandBuffer, ctl: u64) {
    transform_feedback(c, 2, ctl);
}

unsafe extern "C" fn resume_transform_feedback(c: &mut PnNvnCommandBuffer, ctl: u64) {
    transform_feedback(c, 3, ctl);
}

/// The control buffer has an indirect draw's arguments 16 bytes in.
unsafe extern "C" fn draw_transform_feedback(c: &mut PnNvnCommandBuffer, prim: c_int, ctl: u64) {
    named(Named::TransformFeedback, ctl, 0);
    let ind = ctl.wrapping_add(16);
    whole_draw(c, PDraw { prim, ind, ..PLAIN });
}

pub(super) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnCommandBufferDrawArrays" => draw_arrays,
    c"nvnCommandBufferDrawArraysInstanced" => draw_arrays_instanced,
    c"nvnCommandBufferDrawArraysIndirect" => draw_arrays_indirect,
    c"nvnCommandBufferDrawElements" => draw_elements,
    c"nvnCommandBufferDrawElementsBaseVertex" => draw_elements_base_vertex,
    c"nvnCommandBufferDrawElementsInstanced" => draw_elements_instanced,
    c"nvnCommandBufferDrawElementsIndirect" => draw_elements_indirect,
    c"nvnCommandBufferMultiDrawArraysIndirectCount" => multi_draw_arrays_indirect_count,
    c"nvnCommandBufferMultiDrawElementsIndirectCount" => multi_draw_elements_indirect_count,
    c"nvnCommandBufferBindTransformFeedbackBuffer" => bind_transform_feedback_buffer,
    c"nvnCommandBufferBindTransformFeedbackBuffers" => bind_transform_feedback_buffers,
    c"nvnCommandBufferBeginTransformFeedback" => begin_transform_feedback,
    c"nvnCommandBufferEndTransformFeedback" => end_transform_feedback,
    c"nvnCommandBufferPauseTransformFeedback" => pause_transform_feedback,
    c"nvnCommandBufferResumeTransformFeedback" => resume_transform_feedback,
    c"nvnCommandBufferDrawTransformFeedback" => draw_transform_feedback,
};
