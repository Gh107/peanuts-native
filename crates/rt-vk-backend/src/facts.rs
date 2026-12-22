// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a draw's pipeline key ([`crate::key`]) and its dynamic state ([`crate::dynamic`]) are made from.
//!
//! What lasts longer than a draw stays where the replay keeps it and is named by a pointer: the queue's state and the open
//! pass. A [`PnVkbFacts`] is what is left, filled once per draw for both.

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

/// A draw. [`pn_vkb_key`](crate::key::pn_vkb_key) reads the part up to `module`, which is filled before it, and
/// [`pn_vkb_dyn_draw`](crate::dynamic::pn_vkb_dyn_draw) what comes before `fcomp` and after `module`.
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
    /// The type of the indices (`NVNindexType`), -1 = not indexed.
    pub index_type: i32,
    /// The aspects of the pass's own attachments it samples (`VkImageAspectFlags`).
    pub sampled: u32,
    /// The aspect it announces for the occlusion query it begins, 0 = none (`vka_oqsys.h`).
    pub query: u32,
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
    pub facts: PnVkbFacts,
}

#[cfg(test)]
impl Draw {
    pub fn new() -> Self {
        unsafe extern "C" fn module(_: *mut c_void, _: u8, _: u32, _: u32) -> bool {
            true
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
            facts: PnVkbFacts {
                state: std::ptr::null(),
                pass: std::ptr::null(),
                live: std::ptr::null(),
                flags: PN_VKB_DRAW_FILTER,
                topology: 3,
                frag: 0xf0,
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
                index_type: -1,
                sampled: 0,
                query: 0,
            },
        }
    }

    pub fn facts(&mut self) -> PnVkbFacts {
        PnVkbFacts {
            state: &*self.state,
            pass: &self.pass,
            live: &self.live,
            drawn: &mut self.drawn,
            ..self.facts
        }
    }
}
