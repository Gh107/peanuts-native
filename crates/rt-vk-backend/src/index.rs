// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A draw's index buffer: its Vulkan type, the part of guest memory the GPU is given, and whether the command buffer holds
//! it already.

use crate::facts::*;
use std::ffi::c_void;

/// The command buffer holds the index buffer.
pub const PN_VKB_INDEX_HELD: u32 = 0;
/// To bind with `vkCmdBindIndexBuffer`.
pub const PN_VKB_INDEX_BIND: u32 = 1;
/// To bind with `vkCmdBindIndexBuffer2KHR`, up to its size.
pub const PN_VKB_INDEX_BIND_RANGE: u32 = 2;
/// The indices are not aligned, or not all in placed guest memory: nothing can be drawn.
pub const PN_VKB_INDEX_UNPLACED: u32 = 3;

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
    pub(crate) fn bind(
        &mut self,
        buf: *mut c_void,
        at: u64,
        size: u64,
        ty: i32,
        flags: u32,
    ) -> u32 {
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

    pub(crate) fn draw(&mut self, f: &PnVkbFacts, run: u64, buf: *mut c_void, at: u64) -> u32 {
        let (ty, width) = match f.index_type {
            0 => (VK_UINT8, 1),
            1 => (VK_UINT16, 2),
            _ => (VK_UINT32, 4),
        };
        // a direct draw reads its indices and no more; an indirect one's count is the GPU's: every whole index that follows
        let size = u64::from(f.index_count) * width;
        self.bytes = if f.flags & PN_VKB_DRAW_INDIRECT != 0 {
            run & !(width - 1)
        } else if size <= run {
            size
        } else {
            0
        };
        if self.bytes == 0 || at & (width - 1) != 0 {
            return PN_VKB_INDEX_UNPLACED;
        }
        self.bind(buf, at, self.bytes, ty, f.flags)
    }
}

/// Takes the index buffer of an indexed draw, which the replay found at `at` of `buf`, `run` bytes of it (0 = not placed);
/// what the replay does now, as `PN_VKB_INDEX_*`.
///
/// # Safety
///
/// `i` points to the index buffer, which nothing else holds during the call, and `f` to the draw's facts.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_index_draw(
    i: *mut PnVkbIndex,
    f: *const PnVkbFacts,
    run: u64,
    buf: *mut c_void,
    at: u64,
) -> u32 {
    // SAFETY: as documented.
    unsafe { (*i).draw(&*f, run, buf, at) }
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

    const ALL: u32 = PN_VKB_DRAW_BUFFER_FILTER | PN_VKB_DRAW_INDEX_RANGE;

    /// An index buffer in memory placed from 0x1000 to 0x9000.
    fn draw(i: &mut PnVkbIndex, d: &mut Draw, ty: i32, addr: u64, count: u32) -> u32 {
        d.facts.index_type = ty;
        d.facts.index_count = count;
        let placed = (0x1000..0x9000).contains(&addr);
        let run = if placed { 0x9000 - addr } else { 0 };
        // SAFETY: valid pointers.
        unsafe { pn_vkb_index_draw(i, &d.facts(), run, 0x10 as *mut c_void, addr & 0xfff) }
    }

    #[test]
    fn a_draw_is_given_its_own_indices_and_an_indirect_one_all_that_follow() {
        // SAFETY: zeros are a valid value.
        let (mut i, mut d) = (unsafe { std::mem::zeroed() }, Draw::new());
        d.facts.flags = ALL;
        assert_eq!(draw(&mut i, &mut d, 1, 0x2000, 6), PN_VKB_INDEX_BIND_RANGE);
        assert_eq!((i.ty, i.at, i.size, i.bytes), (VK_UINT16, 0, 12, 12));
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
    }
}
