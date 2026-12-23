// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the uploads, and an image's end, ask of the write tracker and the sparse pools (`rt-memory`). Both need Unix; no replay runs elsewhere,
//! where these stand in so that the crate and its tests build: nothing is mapped, and everything has changed.

#[cfg(unix)]
pub(super) use rt_memory::{
    dirty::pn_mem_dirty_since_span,
    virtual_pools::{pn_mem_vp_any, pn_mem_vp_copy, pn_mem_vp_since},
};

/// The pages the write tracker protects at once, in bytes.
pub(in crate::texture) fn block_bytes() -> usize {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn getpagesize() -> std::ffi::c_int;
        }
        match rt_memory::dirty::pn_mem_dirty_block_bytes() {
            // SAFETY: a plain query.
            0 => unsafe { getpagesize() as usize },
            block => block,
        }
    }
    #[cfg(not(unix))]
    4096
}

/// Nothing follows these pages any more: the CPU writes them without a fault.
pub(in crate::texture) fn unprotect(pages: std::ops::Range<usize>) {
    #[cfg(unix)]
    rt_memory::dirty::pn_mem_dirty_unprotect_unused(
        std::ptr::without_provenance(pages.start),
        pages.len(),
    );
    #[cfg(not(unix))]
    let _ = pages;
}

#[cfg(not(unix))]
mod elsewhere {
    use rt_ir::objects::PnNvnMemoryPool;
    use std::ffi::{c_int, c_void};

    pub unsafe fn pn_mem_dirty_since_span(
        _: *const c_void,
        _: *const c_void,
        _: usize,
        _: u64,
    ) -> c_int {
        1
    }

    pub fn pn_mem_vp_any(_: *const PnNvnMemoryPool, _: u64, _: u64) -> bool {
        false
    }

    /// # Safety
    /// `to` must take `n` bytes.
    pub unsafe fn pn_mem_vp_copy(_: *const PnNvnMemoryPool, to: *mut u8, _: u64, n: u64) -> u64 {
        unsafe { to.write_bytes(0, n as usize) };
        n
    }

    pub fn pn_mem_vp_since(_: *const PnNvnMemoryPool, _: u64, _: u64, _: u64, _: u64) -> bool {
        true
    }
}
#[cfg(not(unix))]
pub(super) use elsewhere::*;
