// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A draw's index buffer: its Vulkan type, the part of guest memory the GPU is given, and whether the command buffer holds
//! it already.

use crate::facts::*;
use rt_rendergraph::helpers::pn_rg_index_span;
use std::ffi::c_void;

/// The command buffer holds the index buffer.
pub const PN_VKB_INDEX_HELD: u32 = 0;
/// To bind with `vkCmdBindIndexBuffer`.
pub const PN_VKB_INDEX_BIND: u32 = 1;
/// To bind with `vkCmdBindIndexBuffer2KHR`, up to its size.
pub const PN_VKB_INDEX_BIND_RANGE: u32 = 2;
/// 8-bit indices on a device without them: the replay widens them on the CPU, then [`pn_vkb_index_bind`].
pub const PN_VKB_INDEX_WIDEN: u32 = 3;
/// The indices are not aligned, or not all in placed guest memory: nothing can be drawn.
pub const PN_VKB_INDEX_UNPLACED: u32 = 4;

/// `VkIndexType`.
const VK_UINT16: i32 = 0;
const VK_UINT32: i32 = 1;
const VK_UINT8: i32 = 1_000_265_000;
const VK_WHOLE_SIZE: u64 = !0;

/// The index buffer the command buffer holds: bound again only when it changes (`DM_VK_VB_FILTER`), forgotten with the
/// dynamic state (`vka_dyn_invalidate`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnVkbIndex {
    pub valid: i32,
    /// `VkIndexType`.
    pub ty: i32,
    pub buf: *mut c_void,
    pub at: u64,
    /// `VK_WHOLE_SIZE` = not given: all of the buffer.
    pub size: u64,
    /// The bytes the last [`pn_vkb_index_draw`] gave the GPU from the draw's guest address.
    pub bytes: u64,
}

impl PnVkbIndex {
    fn bind(&mut self, buf: *mut c_void, at: u64, size: u64, ty: i32, flags: u32) -> u32 {
        let has = |flag| flags & flag != 0;
        // the older call has no size
        let size = if has(PN_VKB_DRAW_INDEX_RANGE) {
            size
        } else {
            VK_WHOLE_SIZE
        };
        let new = PnVkbIndex {
            valid: 1,
            ty,
            buf,
            at,
            size,
            bytes: self.bytes,
        };
        if has(PN_VKB_DRAW_BUFFER_FILTER) && *self == new {
            return PN_VKB_INDEX_HELD;
        }
        *self = new;
        if size == VK_WHOLE_SIZE {
            PN_VKB_INDEX_BIND
        } else {
            PN_VKB_INDEX_BIND_RANGE
        }
    }

    fn draw(&mut self, f: &PnVkbFacts, host: &PnVkbVertexHost) -> u32 {
        let has = |flag| f.flags & flag != 0;
        let (ty, width) = match f.index_type {
            0 if !has(PN_VKB_DRAW_INDEX_U8) => return PN_VKB_INDEX_WIDEN,
            0 => (VK_UINT8, 1),
            1 => (VK_UINT16, 2),
            _ => (VK_UINT32, 4),
        };
        // a direct draw reads its indices and no more; an indirect one's count is the GPU's: every whole index that follows
        let indirect = has(PN_VKB_DRAW_INDIRECT);
        let size = if indirect {
            u64::MAX
        } else {
            u64::from(f.index_count) * u64::from(width)
        };
        let (mut buf, mut at) = (std::ptr::null_mut(), 0);
        let run = host.place.map_or(0, |place| {
            // SAFETY: the replay's callback, for two variables of ours.
            unsafe { place(PN_VKB_PLACE_INDEX, f.index_addr, size, &mut buf, &mut at) }
        });
        self.bytes = pn_rg_index_span(run, width, f.index_count, indirect);
        if self.bytes == 0 || at % u64::from(width) != 0 {
            return PN_VKB_INDEX_UNPLACED;
        }
        self.bind(buf, at, self.bytes, ty, f.flags)
    }
}

/// Takes the index buffer of an indexed draw from guest memory; what the replay does now, as `PN_VKB_INDEX_*`.
///
/// # Safety
///
/// `i` points to the index buffer, which nothing else holds during the call, and `f` to the draw's facts with a valid
/// vertex host.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_index_draw(i: *mut PnVkbIndex, f: *const PnVkbFacts) -> u32 {
    // SAFETY: as documented.
    unsafe {
        let f = &*f;
        (*i).draw(f, &*f.vertex_host)
    }
}

/// Takes an index buffer of the replay's own (indices it made or a compute shader wrote) of the `VkIndexType` `ty`;
/// whether to bind it, as `PN_VKB_INDEX_*`. `flags` are `PN_VKB_DRAW_*`.
///
/// # Safety
///
/// `i` points to the index buffer, which nothing else holds during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_index_bind(
    i: *mut PnVkbIndex,
    buf: *mut c_void,
    at: u64,
    size: u64,
    ty: i32,
    flags: u32,
) -> u32 {
    // SAFETY: as documented.
    unsafe { (*i).bind(buf, at, size, ty, flags) }
}

// What the C made of 200,000 draws is compared in tests/c_state.rs.
#[cfg(test)]
mod tests {
    use super::*;

    const ALL: u32 = PN_VKB_DRAW_BUFFER_FILTER | PN_VKB_DRAW_INDEX_RANGE | PN_VKB_DRAW_INDEX_U8;

    fn draw(i: &mut PnVkbIndex, d: &mut Draw, ty: i32, addr: u64, count: u32) -> u32 {
        d.facts.index_type = ty;
        d.facts.index_addr = addr;
        d.facts.index_count = count;
        // SAFETY: valid pointers.
        unsafe { pn_vkb_index_draw(i, &d.facts()) }
    }

    #[test]
    fn a_draw_is_given_its_own_indices_and_an_indirect_one_all_that_follow() {
        // SAFETY: zeros are a valid value.
        let (mut i, mut d) = (unsafe { std::mem::zeroed() }, Draw::new());
        d.facts.flags = ALL;
        assert_eq!(draw(&mut i, &mut d, 1, 0x2000, 6), PN_VKB_INDEX_BIND_RANGE);
        assert_eq!((i.ty, i.at, i.size, i.bytes), (VK_UINT16, 0x1000, 12, 12));
        assert_eq!(draw(&mut i, &mut d, 1, 0x2000, 6), PN_VKB_INDEX_HELD);
        d.facts.flags |= PN_VKB_DRAW_INDIRECT;
        assert_eq!(draw(&mut i, &mut d, 2, 0x8ff0, 0), PN_VKB_INDEX_BIND_RANGE);
        assert_eq!((i.ty, i.size), (VK_UINT32, 16));
        // without the newer call no size is given, and the bytes are still known
        d.facts.flags &= !PN_VKB_DRAW_INDEX_RANGE;
        assert_eq!(draw(&mut i, &mut d, 2, 0x8ff0, 0), PN_VKB_INDEX_BIND);
        assert_eq!((i.size, i.bytes), (VK_WHOLE_SIZE, 16));
    }

    #[test]
    fn indices_out_of_reach_or_unaligned_are_not_bound() {
        // SAFETY: zeros are a valid value.
        let (mut i, mut d) = (unsafe { std::mem::zeroed() }, Draw::new());
        d.facts.flags = ALL;
        assert_eq!(draw(&mut i, &mut d, 1, 0x8ffe, 2), PN_VKB_INDEX_UNPLACED);
        assert_eq!(draw(&mut i, &mut d, 1, 0x2001, 2), PN_VKB_INDEX_UNPLACED);
        assert_eq!(draw(&mut i, &mut d, 2, 0x10_0000, 2), PN_VKB_INDEX_UNPLACED);
        assert_eq!(i.valid, 0);
        d.facts.flags = 0;
        assert_eq!(draw(&mut i, &mut d, 0, 0x2000, 3), PN_VKB_INDEX_WIDEN);
    }
}
