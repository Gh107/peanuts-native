// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `nvnMemoryPoolMapVirtual`, and the names the replay reads virtual pools by (`vka_mem.c`, `vka_draw.c`, `vka_tex.c`,
//! `rt-vk-backend diag/host/capture.rs`). What they are: `rt-memory` `virtual_pools`.

use crate::memory_pools::{pn_nvn_mapping_uses, pn_nvn_pool_used};
use crate::record::{PnNvnImpl, implementations, named};
use crate::shader_pools::Kind;
use rt_ir::objects::{PnNvnMappingRequest, PnNvnMemoryPool};
use rt_memory::virtual_pools::*;
use std::ffi::c_int;

extern "C" fn mapped_into(_: c_int, at: u64, size: u64) {
    named(Kind::Mapping, at, size);
}

unsafe extern "C" fn map(
    pool: *mut PnNvnMemoryPool,
    n: c_int,
    requests: *const PnNvnMappingRequest,
) -> u8 {
    // SAFETY: the game's pool and requests.
    unsafe {
        let mapped = pn_mem_vp_map(pool, requests, n);
        pn_nvn_mapping_uses(requests, n, 0, pn_nvn_pool_used, mapped_into);
        match mapped {
            PnMemVpMapped::NotSparse => pn_mem_vp_alias(pool, requests, n).into(),
            mapped => (mapped == PnMemVpMapped::Mapped).into(),
        }
    }
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnMemoryPoolMapVirtual" => map,
};

/// Whether the host can read `n` bytes in place at a guest address (a frame capture hashes and copies them there).
#[unsafe(no_mangle)]
extern "C" fn nvn_host_readable(at: u64, n: u64) -> c_int {
    (!pn_mem_vp_touches(at, n)).into()
}

#[unsafe(no_mangle)]
extern "C" fn nvn_sparse_has() -> c_int {
    pn_mem_vp_any_pool().into()
}

#[unsafe(no_mangle)]
extern "C" fn nvn_sparse_gen() -> u64 {
    pn_mem_vp_generation()
}

/// # Safety
/// As for [`pn_mem_vp_run`].
#[unsafe(no_mangle)]
unsafe extern "C" fn nvn_sparse_run(at: u64, n: u64, physical: *mut u64) -> u64 {
    // SAFETY: the caller's contract.
    unsafe { pn_mem_vp_run(at, n, physical) }
}

/// # Safety
/// As for [`pn_mem_vp_runs`].
#[unsafe(no_mangle)]
unsafe extern "C" fn nvn_sparse_runs(
    lo: *mut u64,
    hi: *mut u64,
    physical: *mut u64,
    max: c_int,
) -> c_int {
    // SAFETY: the caller's contract.
    unsafe { pn_mem_vp_runs(lo, hi, physical, max) }
}

/// # Safety
/// As for [`pn_mem_vp_copy`].
#[unsafe(no_mangle)]
unsafe extern "C" fn nvn_sparse_copy(
    pool: *const PnNvnMemoryPool,
    to: *mut u8,
    at: u64,
    n: u64,
) -> u64 {
    // SAFETY: the caller's contract.
    unsafe { pn_mem_vp_copy(pool, to, at, n) }
}

#[unsafe(no_mangle)]
extern "C" fn nvn_sparse_since(
    pool: *const PnNvnMemoryPool,
    at: u64,
    n: u64,
    generation: u64,
    stamp: u64,
) -> c_int {
    pn_mem_vp_since(pool, at, n, generation, stamp).into()
}

#[unsafe(no_mangle)]
extern "C" fn nvn_sparse_protect(pool: *const PnNvnMemoryPool, at: u64, n: u64) {
    pn_mem_vp_protect(pool, at, n);
}

#[unsafe(no_mangle)]
extern "C" fn nvn_sparse_mapped(pool: *const PnNvnMemoryPool, at: u64, n: u64) -> c_int {
    pn_mem_vp_mapped(pool, at, n).into()
}

#[unsafe(no_mangle)]
extern "C" fn nvn_sparse_any(pool: *const PnNvnMemoryPool, at: u64, n: u64) -> c_int {
    pn_mem_vp_any(pool, at, n).into()
}
