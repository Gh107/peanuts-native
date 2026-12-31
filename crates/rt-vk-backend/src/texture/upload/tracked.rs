// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the uploads, and an image's end, ask of the write tracker and the sparse pools (`rt-memory`). Both need Unix; no replay runs elsewhere,
//! where these stand in so that the crate and its tests build: nothing is mapped, and everything has changed.

#[cfg(unix)]
pub(super) use rt_memory::{
    dirty::{pn_mem_dirty_now, pn_mem_dirty_protect, pn_mem_dirty_since_span},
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

    pub fn pn_mem_dirty_now() -> u64 {
        0
    }
    pub fn pn_mem_dirty_protect(_: *const c_void, _: usize) {}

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

use rt_texture::edge_hash::{PnTexEdgeRanges, pn_tex_edge_hash, pn_tex_edge_ranges};
use rt_texture::image::PnTexImg;

fn hashes(ranges: &PnTexEdgeRanges) -> [u64; 2] {
    ranges
        .edges
        .map(|[lo, hi]| pn_tex_edge_hash(lo as *const u8, hi - lo))
}

/// Record the two shared edges after an upload, or skip a re-upload when only
/// neighboring bytes changed. Protect before hashing so a concurrent write is
/// visible on the next scan, including writes to the full blocks in between.
///
/// # Safety
/// The caller holds the cache lock. The storage is mapped and readable and
/// the dirty tracker span belongs to it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_tex_edges(im: &mut PnTexImg, check: bool) -> bool {
    let size = im.L.size as usize;
    let ranges = pn_tex_edge_ranges(im.mem.addr(), size, block_bytes());
    if ranges.edges[0][0] == 0 {
        return false;
    }
    if check {
        let [lo, hi] = ranges.inner;
        // SAFETY: the inner blocks belong to the caller's tracked span.
        let written = || {
            hi > lo
                && unsafe {
                    pn_mem_dirty_since_span(im.span, lo as *const _, hi - lo, im.stamp) != 0
                }
        };
        if written() {
            return false;
        }
        let stamp = pn_mem_dirty_now();
        pn_mem_dirty_protect(im.mem.cast(), size);
        if written() || hashes(&ranges) != im.edge_h {
            return false;
        }
        im.stamp = stamp;
    } else {
        im.edge_h = hashes(&ranges);
    }
    // SAFETY: the caller's tracked storage.
    im.edged =
        i32::from(unsafe { pn_mem_dirty_since_span(im.span, im.mem.cast(), size, im.stamp) } == 0);
    true
}

#[test]
fn shared_edges_detect_changed_bytes() {
    let mut data = [3u8; 128];
    // SAFETY: empty image with no tracked span, only these readable bytes.
    let mut im: PnTexImg = unsafe { std::mem::zeroed() };
    im.mem = data.as_ptr();
    im.L.size = data.len() as u64;
    // SAFETY: data stays mapped, with exclusive access between calls.
    unsafe {
        assert!(pn_vkb_tex_edges(&mut im, false));
        assert!(pn_vkb_tex_edges(&mut im, true));
        data[127] = 4;
        im.mem = data.as_ptr();
        assert!(!pn_vkb_tex_edges(&mut im, true));
    }
}
