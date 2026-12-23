// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Whether a module declares a capability (formerly `vka_spv_has_cap` in `engine/gfx/vk_android/vka_spvpatch.c`): the
//! `OpCapability` instructions right after the header, read until the first other or malformed instruction. Like the C
//! function it does not check the magic number.

use crate::spv::*;

/// True when one of the module's leading `OpCapability` instructions names `cap`.
pub fn has_cap(w: &[u32], cap: u32) -> bool {
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > w.len() - i || w[i] & 0xffff != OP_CAPABILITY {
            return false;
        }
        if len == 2 && w[i + 1] == cap {
            return true;
        }
        i += len;
    }
    false
}

/// C ABI of [`has_cap`]: 1 or 0 (also for a null `w` or a panic).
///
/// # Safety
/// `w` must be null or point to `nw` readable words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_has_cap(w: *const u32, nw: usize, cap: u32) -> i32 {
    if w.is_null() {
        return 0;
    }
    // SAFETY: non-null, and `nw` readable words per contract.
    let words = unsafe { core::slice::from_raw_parts(w, nw) };
    std::panic::catch_unwind(|| i32::from(has_cap(words, cap))).unwrap_or(0)
}
