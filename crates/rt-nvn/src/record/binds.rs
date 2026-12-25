// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Programs, state objects, buffers, textures and images.

use super::{BufferRange, Named, PnNvnImpl, given, implementations, log_first, named};
use super::{record, start};
use crate::programs::{PN_NVN_PROG_MAGIC, pn_nvn_prog_bind, pn_nvn_prog_copy};
use rt_config::log::log;
use rt_ir::objects::{PnNvnCommandBuffer, PnNvnProgram, PnNvnProgramCopy};
use rt_ir::*;
use std::ffi::{c_int, c_void};
use std::mem::offset_of;

/// Slots of vertex buffers, attributes and streams.
const STREAMS: c_int = 16;
/// The most handles in one bind.
const HANDLES: c_int = 32;
/// Storage buffer slots of a stage the replay keeps (NVN's limit).
const STORAGE_SLOTS: c_int = 16;
/// Separate textures are in a table of their own on the hardware (c2 0x168 + 8 slot, apart from `BindTexture`'s), so they take the
/// slots from here on (`DMSH_SEPTEX_SLOT0`).
pub const PN_NVN_SEPARATE_TEXTURES: c_int = 128;
/// In [`PBindTex1::stage`]: the record ends after the handle, without the pools' bases (`BIND_TEX1_NOBASE`).
const NO_BASES: c_int = 0x100;

/// The record names a copy of the program and its keys ([`crate::programs`]): the game may finalize the program and reuse its
/// memory before the replay reads the record.
unsafe extern "C" fn bind_program(
    c: &mut PnNvnCommandBuffer,
    program: *const PnNvnProgram,
    stages: c_int,
) {
    // SAFETY: null, or an object of the game, whose first word can be read.
    let magic = unsafe { program.as_ref() }.map(|p| p.magic);
    let mut named = program.addr() as u64;
    if magic == Some(PN_NVN_PROG_MAGIC) {
        // SAFETY: an initialized program.
        let copy = unsafe { pn_nvn_prog_bind(program) };
        if copy.is_null() {
            // SAFETY: as above.
            return unsafe { bind_program_copied(c, program, stages) };
        }
        named = copy.addr() as u64 + offset_of!(PnNvnProgramCopy, p) as u64;
    }
    let r = record::<PBindProgram>(c, OP_BIND_PROGRAM);
    r.prog = named;
    r.stages = stages;
    if let Some(magic) = magic.filter(|&m| m != PN_NVN_PROG_MAGIC) {
        log_first!(
            4,
            "[RED] BindProgram of an object that is no initialized program (magic {magic:08x}): recorded as is; the replay skips its draws while it is not one"
        );
    }
}

/// The host keeps no more copies: the record carries its own.
#[cold]
#[inline(never)]
unsafe fn bind_program_copied(
    c: &mut PnNvnCommandBuffer,
    program: *const PnNvnProgram,
    stages: c_int,
) {
    let own = size_of::<PBindProgram>();
    let at = start(c, OP_BIND_PROGRAM, own + size_of::<PnNvnProgramCopy>());
    // SAFETY: room for both, aligned to 8.
    unsafe {
        let copy = at.add(own).cast::<PnNvnProgramCopy>();
        pn_nvn_prog_copy(program, copy);
        let r = at.cast::<PBindProgram>();
        r.write_bytes(0, 1);
        (*r).prog = (&raw const (*copy).p).addr() as u64;
        (*r).stages = stages;
    }
}

/// A state object: only its own `N` bytes ([`PBindState`] has the why).
#[inline(always)]
unsafe fn bind_state<const N: usize>(c: &mut PnNvnCommandBuffer, kind: u32, state: *const c_void) {
    let at = start(c, OP_BIND_STATE, offset_of!(PBindState, bytes) + N);
    // SAFETY: room for both; the game's state object has `N` bytes.
    unsafe {
        at.cast::<u32>().write(kind);
        let bytes = at.add(offset_of!(PBindState, bytes));
        bytes.copy_from_nonoverlapping(state.cast(), N);
    }
}

unsafe extern "C" fn bind_blend_state(c: &mut PnNvnCommandBuffer, s: *const c_void) {
    // SAFETY: the game's object.
    unsafe { bind_state::<8>(c, 0, s) }
}

unsafe extern "C" fn bind_color_state(c: &mut PnNvnCommandBuffer, s: *const c_void) {
    // SAFETY: the game's object.
    unsafe { bind_state::<4>(c, 1, s) }
}

unsafe extern "C" fn bind_channel_mask_state(c: &mut PnNvnCommandBuffer, s: *const c_void) {
    // SAFETY: the game's object.
    unsafe { bind_state::<4>(c, 2, s) }
}

unsafe extern "C" fn bind_multisample_state(c: &mut PnNvnCommandBuffer, s: *const c_void) {
    // SAFETY: the game's object.
    unsafe { bind_state::<10>(c, 3, s) }
}

unsafe extern "C" fn bind_polygon_state(c: &mut PnNvnCommandBuffer, s: *const c_void) {
    // SAFETY: the game's object.
    unsafe { bind_state::<4>(c, 4, s) }
}

unsafe extern "C" fn bind_depth_stencil_state(c: &mut PnNvnCommandBuffer, s: *const c_void) {
    // SAFETY: the game's object.
    unsafe { bind_state::<8>(c, 5, s) }
}

/// A bind of `items` from slot `first`: the two counts, then the items.
#[inline(always)]
fn bind_items<T: Copy>(c: &mut PnNvnCommandBuffer, op: u32, first: c_int, items: &[T]) {
    let at = start(c, op, 8 + size_of_val(items));
    // SAFETY: room for them; an item is no more than 8-aligned.
    unsafe {
        at.cast::<[i32; 2]>().write([first, items.len() as i32]);
        let to = at.add(8).cast::<T>();
        to.copy_from_nonoverlapping(items.as_ptr(), items.len());
    }
}

unsafe extern "C" fn bind_vertex_attrib_state(
    c: &mut PnNvnCommandBuffer,
    n: c_int,
    states: *const u32,
) {
    if !(0..=STREAMS).contains(&n) {
        return log(format_args!("[RED] BindVertexAttribState n={n}"));
    }
    // SAFETY: the game gives `n`.
    bind_items(c, OP_BIND_VATTR, 0, unsafe { given(states, n) });
}

unsafe extern "C" fn bind_vertex_stream_state(
    c: &mut PnNvnCommandBuffer,
    n: c_int,
    states: *const [u32; 2],
) {
    if !(0..=STREAMS).contains(&n) {
        return log(format_args!("[RED] BindVertexStreamState n={n}"));
    }
    // SAFETY: the game gives `n`.
    bind_items(c, OP_BIND_VSTREAM, 0, unsafe { given(states, n) });
}

/// NVN has 16 streams. Mario Tennis Fever clears 32 before each model (`first` 16 to 31 with a null range, thousands of times a
/// run): nothing can read those, so only a real range past the limit is wrong.
unsafe extern "C" fn bind_vertex_buffers(
    c: &mut PnNvnCommandBuffer,
    first: c_int,
    n: c_int,
    ranges: *const BufferRange,
) {
    // SAFETY: the game gives `n`.
    let ranges = unsafe { given(ranges, n) };
    if first >= STREAMS && matches!(ranges, [r] if r.address == 0 && r.size == 0) {
        return;
    }
    if n < 0 || first.saturating_add(n) > STREAMS {
        log_first!(8, "[RED] BindVertexBuffers first={first} n={n}");
        return;
    }
    for r in ranges {
        named(Named::VertexBuffer, r.address, r.size);
    }
    if let [r] = ranges
        && let (Ok(index), Ok(size)) = (u32::try_from(first), u32::try_from(r.size))
    {
        let one = record::<PBindVbuf1>(c, OP_BIND_VBUF1);
        (one.index, one.size, one.addr) = (index, size, r.address);
        return;
    }
    bind_items(c, OP_BIND_VBUF, first, ranges);
}

unsafe extern "C" fn bind_vertex_buffer(
    c: &mut PnNvnCommandBuffer,
    slot: c_int,
    address: u64,
    size: u64,
) {
    // SAFETY: one range.
    unsafe { bind_vertex_buffers(c, slot, 1, &BufferRange { address, size }) }
}

#[inline(always)]
fn bind_buffer(
    c: &mut PnNvnCommandBuffer,
    op: u32,
    stage: c_int,
    index: c_int,
    range: BufferRange,
) {
    let r = record::<PBindBuf>(c, op);
    (r.stage, r.index, r.addr, r.size) = (stage, index, range.address, range.size);
}

unsafe extern "C" fn bind_uniform_buffer(
    c: &mut PnNvnCommandBuffer,
    stage: c_int,
    slot: c_int,
    address: u64,
    size: u64,
) {
    named(Named::Uniform, address, size);
    if (0..6).contains(&stage)
        && (0..16).contains(&slot)
        && let Ok(size) = u32::try_from(size)
    {
        let r = record::<PBindUboSmall>(c, OP_BIND_UBO_SMALL);
        (r.stage, r.index, r.size, r.addr) = (stage as u16, slot as u16, size, address);
        return;
    }
    bind_buffer(c, OP_BIND_UBO, stage, slot, BufferRange { address, size });
}

unsafe extern "C" fn bind_uniform_buffers(
    c: &mut PnNvnCommandBuffer,
    stage: c_int,
    first: c_int,
    n: c_int,
    ranges: *const BufferRange,
) {
    // SAFETY: the game gives `n`.
    for (slot, r) in (first..).zip(unsafe { given(ranges, n) }) {
        // SAFETY: takes numbers only.
        unsafe { bind_uniform_buffer(c, stage, slot, r.address, r.size) };
    }
}

unsafe extern "C" fn bind_storage_buffer(
    c: &mut PnNvnCommandBuffer,
    stage: c_int,
    slot: c_int,
    address: u64,
    size: u64,
) {
    if slot >= STORAGE_SLOTS {
        log_first!(
            8,
            "[RED] storage buffer bound at slot {slot} of stage {stage}: the host keeps 16 a stage, the bind is dropped"
        );
    }
    named(Named::Storage, address, size);
    bind_buffer(c, OP_BIND_SSBO, stage, slot, BufferRange { address, size });
}

unsafe extern "C" fn bind_storage_buffers(
    c: &mut PnNvnCommandBuffer,
    stage: c_int,
    first: c_int,
    n: c_int,
    ranges: *const BufferRange,
) {
    // SAFETY: the game gives `n`.
    for (slot, r) in (first..).zip(unsafe { given(ranges, n) }) {
        // SAFETY: takes numbers only.
        unsafe { bind_storage_buffer(c, stage, slot, r.address, r.size) };
    }
}

/// The slots of a stage the replay keeps for the handles of `op` (`vka_bind.h`): images, samplers, or textures with the separate
/// ones behind them.
const fn slots(op: u32) -> c_int {
    match op {
        OP_BIND_IMG => 32,
        OP_BIND_SAMP => 128,
        _ => 2 * PN_NVN_SEPARATE_TEXTURES,
    }
}

/// A bind of `n` handles from slot `first`; `src`, if not 0, is where the GPU reads them when it gets there.
///
/// NVN takes up to 128 in one call (MLB The Show 26 binds 119 and 121 textures at once), a record holds [`HANDLES`]: more go
/// into records one behind the other. What is past the replay's table is left out.
///
/// The driver writes each handle into the c2 table as a 32-bit word (texture ID in bits 0 to 19, sampler ID in 20 to 31), so the
/// GPU never sees the upper half. EA SPORTS FC 27 binds separate textures with bit 32 set (0x1000001d1): read whole, its
/// sampler ID was 4096, beyond any pool, where the GPU reads sampler 0. The descriptor pools' bases are not added here: the
/// replay resolves the handles against the queue's pools.
#[inline(always)]
unsafe fn bind_handles(
    c: &mut PnNvnCommandBuffer,
    op: u32,
    stage: c_int,
    first: c_int,
    n: c_int,
    handles: *const u64,
    src: u64,
) {
    // SAFETY: the game gives `n` handles.
    unsafe {
        if (0..=HANDLES).contains(&n) && (0..=slots(op) - n).contains(&first) {
            bind_record(c, op, stage, first, n, handles, src);
        } else {
            bind_many(c, op, stage, first, n, handles, src);
        }
    }
}

/// As [`bind_handles`], for a bind that takes more than one record or is past the replay's table.
#[cold]
#[inline(never)]
unsafe fn bind_many(
    c: &mut PnNvnCommandBuffer,
    op: u32,
    stage: c_int,
    first: c_int,
    n: c_int,
    handles: *const u64,
    src: u64,
) {
    let slots = slots(op);
    let kept = if (0..slots).contains(&first) {
        n.clamp(0, slots - first)
    } else {
        0
    };
    if kept != n {
        let what = match op {
            OP_BIND_IMG => "image",
            OP_BIND_SAMP => "sampler",
            _ => "texture",
        };
        log_first!(
            8,
            "[RED] {what} bind of stage {stage} first {first} count {n}: the host keeps {slots} a stage, the part past it is dropped"
        );
    }
    for at in (0..kept).step_by(HANDLES as usize) {
        let src = if src == 0 { 0 } else { src + 8 * at as u64 };
        let n = HANDLES.min(kept - at);
        // SAFETY: a part of the game's handles.
        unsafe { bind_record(c, op, stage, first + at, n, handles.add(at as usize), src) };
    }
}

/// One record of at most [`HANDLES`].
#[inline(always)]
unsafe fn bind_record(
    c: &mut PnNvnCommandBuffer,
    op: u32,
    stage: c_int,
    first: c_int,
    n: c_int,
    handles: *const u64,
    src: u64,
) {
    let before = offset_of!(PBindHandles, h);
    let at = start(c, op, before + 8 * n as usize);
    // SAFETY: room for them, aligned to 8; the game gives `n` handles.
    unsafe {
        at.cast::<[i32; 4]>()
            .write([stage, first, n, i32::from(src != 0)]);
        at.add(offset_of!(PBindHandles, src))
            .cast::<u64>()
            .write(src);
        let to = at.add(before).cast::<u64>();
        for (i, h) in given(handles, n).iter().enumerate() {
            to.add(i).write(u64::from(*h as u32));
        }
    }
}

/// One combined handle (texture ID | sampler ID << 20), recorded as the hardware lays the command out: the handle 16 bytes in,
/// where Luigi's Mansion 3 patches it after recording ([`PBindTex1`]).
unsafe extern "C" fn bind_texture(
    c: &mut PnNvnCommandBuffer,
    stage: c_int,
    slot: c_int,
    handle: u64,
) {
    const { assert!(offset_of!(PBindTex1, h) == 8) };
    let at = start(c, OP_BIND_TEX1, offset_of!(PBindTex1, tbase));
    // SAFETY: room for the record up to the bases.
    unsafe {
        at.cast::<[i32; 2]>().write([stage | NO_BASES, slot]);
        at.add(8).cast::<u64>().write(handle);
    }
}

unsafe extern "C" fn bind_textures(
    c: &mut PnNvnCommandBuffer,
    stage: c_int,
    first: c_int,
    n: c_int,
    handles: *const u64,
) {
    // SAFETY: the game gives `n`.
    unsafe { bind_handles(c, OP_BIND_TEX, stage, first, n, handles, 0) }
}

/// The GPU reads the handles when it executes this command, not at recording. The per-texture binding of Breath of the Wild's
/// engine (main+0xec2e64) always uses it, with the address of the handle in its sampler object and a count of 1; its command
/// blocks are recorded once and submitted again and again, and the handle is written afterwards. Copied at recording (mostly
/// 0), every texture of the deferred lighting was the dummy texture 0 and the whole 3D picture black. The replay reads them
/// from the address when it reads the record.
unsafe extern "C" fn bind_textures_deferred(
    c: &mut PnNvnCommandBuffer,
    stage: c_int,
    first: c_int,
    n: c_int,
    handles: *const u64,
) {
    let src = handles.addr() as u64;
    // SAFETY: the game gives `n`.
    unsafe { bind_handles(c, OP_BIND_TEX, stage, first, n, handles, src) }
}

unsafe extern "C" fn bind_separate_textures(
    c: &mut PnNvnCommandBuffer,
    stage: c_int,
    first: c_int,
    n: c_int,
    handles: *const u64,
) {
    let first = PN_NVN_SEPARATE_TEXTURES.wrapping_add(first);
    // SAFETY: the game gives `n`.
    unsafe { bind_handles(c, OP_BIND_TEX, stage, first, n, handles, 0) }
}

unsafe extern "C" fn bind_separate_texture(
    c: &mut PnNvnCommandBuffer,
    stage: c_int,
    slot: c_int,
    handle: u64,
) {
    // SAFETY: one handle.
    unsafe { bind_separate_textures(c, stage, slot, 1, &handle) }
}

unsafe extern "C" fn bind_separate_samplers(
    c: &mut PnNvnCommandBuffer,
    stage: c_int,
    first: c_int,
    n: c_int,
    handles: *const u64,
) {
    // SAFETY: the game gives `n`.
    unsafe { bind_handles(c, OP_BIND_SAMP, stage, first, n, handles, 0) }
}

unsafe extern "C" fn bind_separate_sampler(
    c: &mut PnNvnCommandBuffer,
    stage: c_int,
    slot: c_int,
    handle: u64,
) {
    // SAFETY: one handle.
    unsafe { bind_separate_samplers(c, stage, slot, 1, &handle) }
}

/// Images (writable textures): a handle is an index of the texture pool, as `GetImageHandle` returns it.
unsafe extern "C" fn bind_images(
    c: &mut PnNvnCommandBuffer,
    stage: c_int,
    first: c_int,
    n: c_int,
    handles: *const u64,
) {
    // SAFETY: the game gives `n`.
    unsafe { bind_handles(c, OP_BIND_IMG, stage, first, n, handles, 0) }
}

unsafe extern "C" fn bind_image(
    c: &mut PnNvnCommandBuffer,
    stage: c_int,
    slot: c_int,
    handle: u64,
) {
    // SAFETY: one handle.
    unsafe { bind_images(c, stage, slot, 1, &handle) }
}

pub(super) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnCommandBufferBindProgram" => bind_program,
    c"nvnCommandBufferBindBlendState" => bind_blend_state,
    c"nvnCommandBufferBindColorState" => bind_color_state,
    c"nvnCommandBufferBindChannelMaskState" => bind_channel_mask_state,
    c"nvnCommandBufferBindMultisampleState" => bind_multisample_state,
    c"nvnCommandBufferBindPolygonState" => bind_polygon_state,
    c"nvnCommandBufferBindDepthStencilState" => bind_depth_stencil_state,
    c"nvnCommandBufferBindVertexAttribState" => bind_vertex_attrib_state,
    c"nvnCommandBufferBindVertexStreamState" => bind_vertex_stream_state,
    c"nvnCommandBufferBindVertexBuffer" => bind_vertex_buffer,
    c"nvnCommandBufferBindVertexBuffers" => bind_vertex_buffers,
    c"nvnCommandBufferBindUniformBuffer" => bind_uniform_buffer,
    c"nvnCommandBufferBindUniformBuffers" => bind_uniform_buffers,
    c"nvnCommandBufferBindStorageBuffer" => bind_storage_buffer,
    c"nvnCommandBufferBindStorageBuffers" => bind_storage_buffers,
    c"nvnCommandBufferBindTexture" => bind_texture,
    c"nvnCommandBufferBindTextures" => bind_textures,
    c"nvnCommandBufferBindTexturesDeferred" => bind_textures_deferred,
    c"nvnCommandBufferBindSeparateTexture" => bind_separate_texture,
    c"nvnCommandBufferBindSeparateTextures" => bind_separate_textures,
    c"nvnCommandBufferBindSeparateSampler" => bind_separate_sampler,
    c"nvnCommandBufferBindSeparateSamplers" => bind_separate_samplers,
    c"nvnCommandBufferBindImage" => bind_image,
    c"nvnCommandBufferBindImages" => bind_images,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::tests::commands;

    /// The binds a call records: op, first slot, handles, and where they are read from.
    fn binds(call: impl Fn(&mut PnNvnCommandBuffer)) -> Vec<(u32, c_int, Vec<u64>, u64)> {
        commands(call)
            .into_iter()
            .map(|(op, payload)| {
                let (stage, first) = (payload[0] as u32, (payload[0] >> 32) as c_int);
                let (n, defer) = (payload[1] as u32 as usize, payload[1] >> 32);
                let src = payload[offset_of!(PBindHandles, src) / 8];
                assert_eq!((stage, defer != 0), (1, src != 0));
                let handles = &payload[offset_of!(PBindHandles, h) / 8..];
                assert_eq!(handles.len(), n);
                (op, first, handles.to_vec(), src)
            })
            .collect()
    }

    #[test]
    fn a_bind_of_many_handles_takes_several_records() {
        let handles: Vec<u64> = (0..200).map(|i| 0x1_0000_0000 + i).collect();
        let part = |a: u64, b: u64| (a..b).collect::<Vec<_>>();
        let at = handles.as_ptr();
        // SAFETY: as many handles as said.
        let textures = binds(|c| unsafe { bind_textures(c, 1, 3, 70, at) });
        assert_eq!(
            textures,
            [
                (OP_BIND_TEX, 3, part(0, 32), 0),
                (OP_BIND_TEX, 35, part(32, 64), 0),
                (OP_BIND_TEX, 67, part(64, 70), 0)
            ]
        );
        // SAFETY: as above.
        let deferred = binds(|c| unsafe { bind_textures_deferred(c, 1, 0, 33, at) });
        let src = at.addr() as u64;
        assert_eq!((deferred[0].3, deferred[1].3), (src, src + 8 * 32));
        // SAFETY: as above.
        let one = binds(|c| unsafe { bind_textures(c, 1, 0, 32, at) });
        assert_eq!(one, [(OP_BIND_TEX, 0, part(0, 32), 0)]);
    }

    #[test]
    fn a_bind_past_the_replays_table_is_cut_there() {
        let handles: Vec<u64> = (0..300).collect();
        let at = handles.as_ptr();
        let kept = |call: &dyn Fn(&mut PnNvnCommandBuffer)| {
            binds(call).iter().map(|b| b.2.len()).sum::<usize>()
        };
        // SAFETY: as many handles as said, or fewer than none.
        unsafe {
            assert_eq!(kept(&|c| bind_images(c, 1, 30, 5, at)), 2);
            assert_eq!(kept(&|c| bind_separate_samplers(c, 1, 100, 64, at)), 28);
            assert_eq!(kept(&|c| bind_separate_textures(c, 1, 100, 64, at)), 28);
            assert_eq!(kept(&|c| bind_textures(c, 1, 0, 300, at)), 256);
            for (first, n) in [(-1, 4), (256, 1), (0, -3)] {
                assert_eq!(binds(|c| bind_textures(c, 1, first, n, at)), []);
            }
        }
    }
}
