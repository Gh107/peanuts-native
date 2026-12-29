// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Redundant Vulkan encoder binds, after BananaNative's push_same.
//! The replay producer owns this state. Reset it before any direct recording
//! or opaque callback and on every change of command buffer.
//!
//! With DM_VK_ENC enabled, vka_enc.c defers commands only for the buffer
//! between vka_enc_start and vka_enc_stop. The producer copies arguments
//! to its ring so the caller can reuse them. Uncopied pNext chains and
//! profiler timestamps must drain the ring before direct recording.
//! Vulkan objects stay live through the submission fence. Each ring has
//! one consumer, which spins briefly and then waits on a futex. Stop waits
//! for all calls before ending the buffer or reusing the command pool.
//! Between submissions, sync before accessing a pool reset ahead of time.
//! DM_VK_ENC_THREADS can alternate parts between two rings with independent
//! pools. E_SUBMIT preserves submission order, and bind state never crosses
//! a part boundary.

use std::ffi::c_void;

const COMPUTE: u32 = 1;
const GRAPHICS: u32 = 0;

#[repr(C)]
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub struct PnVkbEncPool {
    layout: u64,
    pool: u64,
    feedback: u64,
    count: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct PnVkbEncBinds {
    compute: u64,
    pools: [PnVkbEncPool; 2],
}

/// Only compute pipelines can be elided. Preserve graphics rebind workarounds.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_enc_pipeline(b: &mut PnVkbEncBinds, point: u32, pipeline: u64) -> bool {
    if point == COMPUTE {
        if pipeline != 0 && b.compute == pipeline {
            return true;
        }
        b.compute = pipeline;
    }
    if let Some(pool) = b.pools.get_mut(point as usize) {
        pool.count = 0;
    }
    false
}

/// A write through a different layout may disturb higher-numbered sets.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_enc_write(b: &mut PnVkbEncBinds, point: u32, layout: u64, first: u32) {
    if let Some(pool) = b.pools.get_mut(point as usize)
        && (first != 0 || layout != pool.layout)
    {
        pool.count = 0;
    }
}

/// Skip only an exact repeat of set 1 and its optional feedback set.
///
/// # Safety
/// For a supported bind, sets must point to count readable 64-bit Vulkan handles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_enc_sets(
    b: &mut PnVkbEncBinds,
    point: u32,
    layout: u64,
    first: u32,
    count: u32,
    sets: *const c_void,
    dynamic: u32,
) -> bool {
    if !matches!(point, GRAPHICS | COMPUTE) {
        return false;
    }
    let pool = &mut b.pools[point as usize];
    if first != 1 || !(1..=2).contains(&count) || dynamic != 0 || sets.is_null() {
        if first != 0 || count != 1 || pool.layout != layout {
            pool.count = 0;
        }
        return false;
    }
    // SAFETY: checked the count above, and the handles are copied during the call.
    let handles = unsafe { std::slice::from_raw_parts(sets.cast::<u64>(), count as usize) };
    let next = PnVkbEncPool {
        layout,
        count,
        pool: handles[0],
        feedback: handles.get(1).copied().unwrap_or(0),
    };
    std::mem::replace(pool, next) == next
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bind(b: &mut PnVkbEncBinds, point: u32, layout: u64, sets: &[u64], dynamic: u32) -> bool {
        // SAFETY: the slice contains exactly the given number of handles.
        unsafe {
            pn_vkb_enc_sets(
                b,
                point,
                layout,
                1,
                sets.len() as u32,
                sets.as_ptr().cast(),
                dynamic,
            )
        }
    }

    #[test]
    fn compute_and_graphics_track_different_sets() {
        let mut b = PnVkbEncBinds::default();
        assert!(!pn_vkb_enc_pipeline(&mut b, COMPUTE, 7));
        assert!(!pn_vkb_enc_pipeline(&mut b, GRAPHICS, 7));
        assert!(!pn_vkb_enc_pipeline(&mut b, GRAPHICS, 7));
        assert!(!bind(&mut b, GRAPHICS, 3, &[5, 6], 0));
        assert!(!bind(&mut b, COMPUTE, 3, &[5, 6], 0));
        for _ in 0..10_000 {
            assert!(pn_vkb_enc_pipeline(&mut b, COMPUTE, 7));
            pn_vkb_enc_write(&mut b, COMPUTE, 3, 0);
            assert!(bind(&mut b, COMPUTE, 3, &[5, 6], 0));
        }
        assert!(!pn_vkb_enc_pipeline(&mut b, COMPUTE, 8));
        assert!(!bind(&mut b, COMPUTE, 3, &[5, 6], 0));
        assert!(bind(&mut b, GRAPHICS, 3, &[5, 6], 0));
    }

    #[test]
    fn changed_sets_layout_offsets_and_writes_end_reuse() {
        let mut b = PnVkbEncBinds::default();
        for sets in [&[5, 6][..], &[5, 8], &[5], &[7]] {
            assert!(!bind(&mut b, GRAPHICS, 3, sets, 0));
            assert!(bind(&mut b, GRAPHICS, 3, sets, 0));
        }
        assert!(!bind(&mut b, GRAPHICS, 3, &[7], 1));
        assert!(!bind(&mut b, GRAPHICS, 3, &[7], 0));
        pn_vkb_enc_write(&mut b, GRAPHICS, 4, 0);
        assert!(!bind(&mut b, GRAPHICS, 3, &[7], 0));
        pn_vkb_enc_write(&mut b, GRAPHICS, 3, 1);
        assert!(!bind(&mut b, GRAPHICS, 3, &[7], 0));
        assert!(!bind(&mut b, GRAPHICS, 4, &[7], 0));
        assert!(!bind(&mut b, 2, 4, &[7], 0));
    }
}
