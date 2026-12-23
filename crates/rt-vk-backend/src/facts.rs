// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a draw's pipeline key ([`crate::key`]), its vertex input ([`crate::vertex`]), its dynamic state
//! ([`crate::dynamic`]) and its index buffer ([`crate::index`]) are made from.
//!
//! What lasts longer than a draw stays where the replay keeps it and is named by a pointer: the queue's state, the open pass
//! and the device's part of the vertex input. A [`PnVkbFacts`] is what is left, filled once per draw for all of them.

use crate::state::PnVkbState;
use rt_config::PnLiveControls;
use rt_gpu_hal::PnBackendDefaults;
use std::ffi::c_void;

/// A mesh draw: its pipeline has no input assembly.
pub const PN_VKB_DRAW_MESH: u32 = 1;
/// Its geometry shader claims primitives (`vka_spv_gs_claim`).
pub const PN_VKB_DRAW_GS_CLAIM: u32 = 2;
/// The pixel shader is the mesh prepass's with moved inputs (`prepass_draw`): only its base module.
pub const PN_VKB_DRAW_FRAG_MOVED: u32 = 4;
/// The pixel shader has the alpha test's constant (`DMSH_VK_F_ALPHA_TEST`).
pub const PN_VKB_DRAW_ALPHA_TEST: u32 = 8;
/// NVN's depth mode is near = 0.
pub const PN_VKB_DRAW_DEPTH_ZERO: u32 = 0x10;
/// The device fills polygons as lines and points (`fillModeNonSolid`).
pub const PN_VKB_DRAW_FILL_LINES: u32 = 0x20;
/// The device clamps depth.
pub const PN_VKB_DRAW_DEPTH_CLAMP: u32 = 0x40;
/// The device has logic operations.
pub const PN_VKB_DRAW_LOGIC_OP: u32 = 0x80;
/// The device blends with two sources.
pub const PN_VKB_DRAW_DUAL_SRC: u32 = 0x100;
/// The device clamps the depth bias.
pub const PN_VKB_DRAW_BIAS_CLAMP: u32 = 0x200;
/// The device takes a pass announced as an attachment feedback loop.
pub const PN_VKB_DRAW_FEEDBACK: u32 = 0x400;
/// State the command buffer holds is not set again (`DM_VK_DYN_FILTER`).
pub const PN_VKB_DRAW_FILTER: u32 = 0x800;
/// NVN's window origin is the lower left.
pub const PN_VKB_DRAW_ORIGIN_LL: u32 = 0x1000;
/// The queue was made under the lower left origin.
pub const PN_VKB_DRAW_QUEUE_ORIGIN_LL: u32 = 0x2000;
/// The pass's targets are scaled by [`PnVkbFacts::scale`] (`DM_RES_SCALE`).
pub const PN_VKB_DRAW_SCALED: u32 = 0x4000;
/// [`PnVkbFacts::scissor`] holds.
pub const PN_VKB_DRAW_SCISSOR: u32 = 0x8000;
/// It has a geometry shader, which may draw anywhere.
pub const PN_VKB_DRAW_GEOMETRY: u32 = 0x10000;
/// An EQUAL depth test is made LEQUAL (`mesh_cut`).
pub const PN_VKB_DRAW_EQ_RELAX: u32 = 0x20000;
/// An earlier draw of the pass sampled the depth it writes (`R.dloop`).
pub const PN_VKB_DRAW_DEPTH_LOOP: u32 = 0x40000;
/// The device takes the vertex input as dynamic state (`VK_EXT_vertex_input_dynamic_state`); without, it is in the key.
pub const PN_VKB_DRAW_VERTEX_DYNAMIC: u32 = 0x80000;
/// The device steps an instanced stream every so many instances (`vertexAttributeInstanceRateDivisor`).
pub const PN_VKB_DRAW_DIVISOR: u32 = 0x10_0000;
/// Integers a float input reads as their values are converted in the shader (`DM_VK_VIN_SCALED_CVT`).
pub const PN_VKB_DRAW_VERTEX_CONVERT: u32 = 0x20_0000;
/// The vertex input is kept while nothing it is made from changed (`DM_VK_VIN_SKIP`).
pub const PN_VKB_DRAW_VERTEX_KEEP: u32 = 0x40_0000;
/// Buffers the command buffer holds are not bound again (`DM_VK_VB_FILTER`).
pub const PN_VKB_DRAW_BUFFER_FILTER: u32 = 0x80_0000;
/// The device draws with 8-bit indices.
pub const PN_VKB_DRAW_INDEX_U8: u32 = 0x100_0000;
/// The device takes the size of an index buffer (`vkCmdBindIndexBuffer2KHR`).
pub const PN_VKB_DRAW_INDEX_RANGE: u32 = 0x200_0000;
/// Its arguments are the GPU's: how many indices it reads is not known.
pub const PN_VKB_DRAW_INDIRECT: u32 = 0x400_0000;

/// `VK_PRIMITIVE_TOPOLOGY_PATCH_LIST`.
pub(crate) const VK_PATCH_LIST: i32 = 10;
/// `NVN_POLYGON_MODE_POINT`.
pub(crate) const NVN_POLYGON_POINT: u32 = 0;
/// `NVN_POLYGON_MODE_LINE`.
pub(crate) const NVN_POLYGON_LINE: u32 = 1;
/// The comparison that always holds, in every NVN state (`NVN_*_FUNC_ALWAYS`).
pub(crate) const NVN_ALWAYS: u32 = 8;

/// `VkRect2D`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// The open pass: the replay's own record of it from its area to its stencil format (`vka_draw.c` `R`), read in place.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbPass {
    pub area: PnVkbRect,
    pub full_w: u32,
    pub full_h: u32,
    pub layers: u32,
    pub samples: u32,
    pub area_cut: i32,
    pub ncolor: u32,
    /// The colour targets' formats, 0 = none.
    pub cf: [u32; 8],
    /// How a shader writes them: 1 as UINT, 2 as SINT, else as float.
    pub ckind: [u8; 8],
    pub df: u32,
    pub sf: u32,
}

/// The rectangle a pass's draws have written, in the replay's record of the pass (`R.bc_full` and the box after it),
/// written in place.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbDrawn {
    /// Not followed any more: all of it.
    pub bc_full: i32,
    pub bc_x0: u32,
    pub bc_y0: u32,
    pub bc_x1: u32,
    pub bc_y1: u32,
}

/// The state of the maps guest addresses are looked up in: an address keeps its place while both are the same
/// (`vka_gmem_gen_t`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbPlaces {
    pub segments: u64,
    pub sparse: u64,
}

/// What a guest address is looked up for: a vertex stream, which reads zeros when it is not placed.
pub const PN_VKB_PLACE_STREAM: u32 = 0;
/// An index buffer, without which nothing is drawn.
pub const PN_VKB_PLACE_INDEX: u32 = 1;

/// The device's part of the vertex input: the same for every draw.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbVertexHost {
    /// `maxVertexInputBindings`.
    pub max_bindings: u32,
    /// 64 KiB of zeros, for a stream without memory: the `VkBuffer` and the offset in it.
    pub zeros: *mut c_void,
    pub zeros_at: u64,
    /// The 16 bytes an input reads that no attribute feeds: (0, 0, 0, 1).
    pub unfed: *mut c_void,
    pub unfed_at: u64,
    /// Where `size` bytes at a guest address are for the GPU: how many of them follow each other there, 0 = not placed. It
    /// may place them, and it logs and counts a stream that is not.
    pub place: Option<
        unsafe extern "C" fn(
            what: u32,
            addr: u64,
            size: u64,
            buf: *mut *mut c_void,
            at: *mut u64,
        ) -> u64,
    >,
}

/// A draw. [`pn_vkb_key`](crate::key::pn_vkb_key) reads the part up to `module`, which is filled before it, and
/// [`pn_vkb_dyn_draw`](crate::dynamic::pn_vkb_dyn_draw) what comes before `fcomp` and after `module`. The guest addresses
/// and sizes of the vertex streams are in `state` (`vbuf`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbFacts {
    pub state: *const PnVkbState,
    pub pass: *const PnVkbPass,
    /// The switches that change while a game runs, null before they are read.
    pub live: *const PnLiveControls,
    /// `PN_VKB_DRAW_*`.
    pub flags: u32,
    /// `VkPrimitiveTopology`.
    pub topology: i32,
    /// The key of the bound pixel shader, 0 = none.
    pub frag: u64,
    pub vertex_host: *const PnVkbVertexHost,
    /// The vertex shader (`vka_shader`): only compared.
    pub vertex: *const c_void,
    pub vertex_key: u64,
    /// The inputs it reads, a bit for each location, and their types, two bits each (`DMSH_VK_TYPE_*`).
    pub vin_types: u64,
    pub vin_mask: u32,
    /// The type of the indices (`NVNindexType`), -1 = not indexed.
    pub index_type: i32,
    pub index_addr: u64,
    pub index_count: u32,
    /// The components of each output the pixel shader writes.
    pub fcomp: [u8; 8],
    /// The pixel shader that runs, null = none; handed to `module`.
    pub shader: *mut c_void,
    /// The targets it writes, those of its UINT_MIXED module, and the type of each output (`dmsh_vk_entry`).
    pub fout_mask: u8,
    pub uint_mask: u8,
    pub fout_types: u16,
    /// Whether the pixel shader has a module (`PN_VKB_FS_*`); for the retyped one, with its outputs to UINT and to SINT
    /// targets.
    pub module: Option<
        unsafe extern "C" fn(shader: *mut c_void, variant: u8, uint: u32, sint: u32) -> bool,
    >,
    /// The driver's defaults, null before they are known.
    pub defaults: *const PnBackendDefaults,
    /// Where the pass's drawn rectangle is kept, null = it is not followed.
    pub drawn: *mut PnVkbDrawn,
    /// The scissor's edges in the pass's pixels: left, top, right, bottom.
    pub scissor: [i64; 4],
    pub scale: f32,
    /// The aspects of the pass's own attachments it samples (`VkImageAspectFlags`).
    pub sampled: u32,
    /// The aspect it announces for the occlusion query it begins, 0 = none (`vka_oqsys.h`).
    pub query: u32,
    /// As the maps are now, read before any stream of this draw is looked up: a lookup that places memory changes them, and
    /// what was found under the older state is looked up again.
    pub places: PnVkbPlaces,
}

impl PnVkbFacts {
    pub(crate) fn live(&self) -> Option<&PnLiveControls> {
        // SAFETY: null or the process's controls, which are atomics.
        unsafe { self.live.as_ref() }
    }
}

/// A draw for the tests: one colour and one depth target of 1920 x 1080, NVN's default state, a pixel shader that writes
/// target 0, and every kind of module of it.
#[cfg(test)]
pub(crate) struct Draw {
    pub state: Box<PnVkbState>,
    pub pass: PnVkbPass,
    pub live: PnLiveControls,
    pub drawn: PnVkbDrawn,
    pub vertex_host: PnVkbVertexHost,
    pub facts: PnVkbFacts,
}

#[cfg(test)]
impl Draw {
    pub fn new() -> Self {
        unsafe extern "C" fn module(_: *mut c_void, _: u8, _: u32, _: u32) -> bool {
            true
        }
        // guest memory from 0x1000 to 0x9000, at its own addresses in one buffer
        unsafe extern "C" fn place(
            _: u32,
            addr: u64,
            size: u64,
            buf: *mut *mut c_void,
            at: *mut u64,
        ) -> u64 {
            if !(0x1000..0x9000).contains(&addr) {
                return 0;
            }
            // SAFETY: the caller's two variables.
            unsafe {
                *buf = 0x10 as *mut c_void;
                *at = addr - 0x1000;
            }
            size.min(0x9000 - addr)
        }
        let mut cf = [0; 8];
        cf[0] = 37;
        Draw {
            state: PnVkbState::fresh(),
            pass: PnVkbPass {
                area: PnVkbRect {
                    width: 1920,
                    height: 1080,
                    ..Default::default()
                },
                full_w: 1920,
                full_h: 1080,
                samples: 1,
                ncolor: 1,
                cf,
                df: 126,
                ..Default::default()
            },
            live: PnLiveControls::default(),
            drawn: PnVkbDrawn {
                bc_x0: 1920,
                bc_y0: 1080,
                ..Default::default()
            },
            vertex_host: PnVkbVertexHost {
                max_bindings: 32,
                zeros: 0x20 as *mut c_void,
                zeros_at: 256,
                unfed: 0x30 as *mut c_void,
                unfed_at: 64,
                place: Some(place),
            },
            facts: PnVkbFacts {
                state: std::ptr::null(),
                pass: std::ptr::null(),
                live: std::ptr::null(),
                flags: PN_VKB_DRAW_FILTER,
                topology: 3,
                frag: 0xf0,
                vertex_host: std::ptr::null(),
                vertex: std::ptr::dangling(),
                vertex_key: 0x50,
                vin_types: 0,
                vin_mask: 0,
                index_type: -1,
                index_addr: 0,
                index_count: 0,
                fcomp: [0xf; 8],
                shader: std::ptr::dangling_mut(),
                fout_mask: 1,
                uint_mask: 0,
                fout_types: 0,
                module: Some(module),
                defaults: std::ptr::null(),
                drawn: std::ptr::null_mut(),
                scissor: [0; 4],
                scale: 1.0,
                sampled: 0,
                query: 0,
                places: PnVkbPlaces::default(),
            },
        }
    }

    pub fn facts(&mut self) -> PnVkbFacts {
        PnVkbFacts {
            state: &*self.state,
            pass: &self.pass,
            live: &self.live,
            drawn: &mut self.drawn,
            vertex_host: &self.vertex_host,
            ..self.facts
        }
    }
}
