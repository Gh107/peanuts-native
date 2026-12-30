// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! C names for the comparison with the old C (`generate.py`), whose sets call some of the front end from inside: the feature `old-c`
//! has them, and no host does.

use super::{cmd_memory, commands, frame, pools, shader_pools, submit, textures};
use crate::flushed_textures::*;
use crate::frame_stats::pn_nvn_fs_flush;
use crate::memory_pools::{PnNvnPoolUse, pn_nvn_pool_used};
use crate::record::{PnNvnRecHost, pn_nvn_rec_setup};
use crate::shader_pools::{Kind, live_count};
use rt_ir::objects::{PnNvnMemoryPool, PnNvnTexture};
use std::ffi::c_int;
use std::sync::atomic::Ordering::{Relaxed, SeqCst};

const KINDS: [Kind; 15] = [
    Kind::Address,
    Kind::BufferObject,
    Kind::Texture,
    Kind::Mapping,
    Kind::VertexBuffer,
    Kind::IndexBuffer,
    Kind::Uniform,
    Kind::Storage,
    Kind::Indirect,
    Kind::Copy,
    Kind::Update,
    Kind::Clear,
    Kind::Report,
    Kind::TransformFeedback,
    Kind::Condition,
];

unsafe extern "C" {
    /// `rust_calls.h`: a set's own answer to a command that names an address, or null.
    static test_named: Option<extern "C" fn(kind: c_int, at: u64, size: u64)>;
}

fn named(kind: Kind, at: u64, size: u64) {
    // SAFETY: set before the first command.
    match unsafe { test_named } {
        Some(test) => test(kind as c_int, at, size),
        None => shader_pools::named(kind, at, size),
    }
}

/// Before the host's own, as the first one counts.
extern "C" fn first() {
    let host = PnNvnRecHost {
        named,
        ..commands::host()
    };
    // SAFETY: a host.
    unsafe { pn_nvn_rec_setup(&host) };
}
#[used]
#[unsafe(link_section = ".init_array.00200")]
static FIRST: extern "C" fn() = first;

#[unsafe(no_mangle)]
extern "C" fn test_shader_pools_live(n: c_int) {
    live_count().store(n, Relaxed);
}

#[unsafe(no_mangle)]
extern "C" fn test_name(kind: c_int, at: u64, size: u64) {
    if at != 0 && live_count().load(Relaxed) != 0 {
        shader_pools::named(KINDS[kind as usize], at, size);
    }
}

#[unsafe(no_mangle)]
extern "C" fn test_names_code(kind: c_int, at: u64, size: u64) -> c_int {
    shader_pools::names_code(KINDS[kind as usize], at, size).into()
}

#[unsafe(no_mangle)]
extern "C" fn test_is_data(kind: c_int, at: u64, size: u64) -> c_int {
    shader_pools::is_data(KINDS[kind as usize], at, size).into()
}

#[unsafe(no_mangle)]
extern "C" fn test_code_readable(at: u64, size: u64) -> c_int {
    shader_pools::code_readable(at, size).into()
}

#[unsafe(no_mangle)]
extern "C" fn test_pool_report(present: u64) {
    shader_pools::report(present);
}

#[unsafe(no_mangle)]
extern "C" fn test_pool_census(present: u64) {
    pools::census(present);
}

/// A texture (0) or a mapping (1) uses the pool.
#[unsafe(no_mangle)]
unsafe extern "C" fn test_pool_used(pool: *const PnNvnMemoryPool, kind: c_int, at: i64, n: u64) {
    let kind = [PnNvnPoolUse::Texture, PnNvnPoolUse::Mapping][kind as usize];
    // SAFETY: the set's pool.
    unsafe { pn_nvn_pool_used(pool, kind, at, n) };
}

#[unsafe(no_mangle)]
unsafe extern "C" fn test_flush_track(t: *const PnNvnTexture) {
    if textures::route() != PnNvnFlushRoute::Off {
        // SAFETY: the set's texture.
        unsafe { pn_nvn_ft_add(t) };
    }
}

#[unsafe(no_mangle)]
extern "C" fn test_flushed(at: *const u8, size: u64) {
    textures::flushed(at, size);
}

#[unsafe(no_mangle)]
extern "C" fn test_flush_forget(serial: u64) {
    pn_nvn_ft_forget(serial);
}

#[unsafe(no_mangle)]
extern "C" fn test_flush_forget_pool(pool: *const PnNvnMemoryPool) {
    pn_nvn_ft_forget_pool(pool);
}

/// The frame presents have come to, and what is logged at one's end.
#[unsafe(no_mangle)]
extern "C" fn test_frame(frame: u64) {
    frame::FRAMES.store(frame, Relaxed);
    cmd_memory::frame_ended();
}

#[unsafe(no_mangle)]
extern "C" fn test_table_flush() -> c_int {
    pn_nvn_fs_flush()
}

#[unsafe(no_mangle)]
extern "C" fn dm_nvn_sub_cpu_ns() -> u64 {
    submit::ALL_CPU_NS.load(SeqCst)
}

/// Whether no submission holds its lock.
#[unsafe(no_mangle)]
extern "C" fn test_submission_free() -> c_int {
    submit::ONE.try_lock().is_ok().into()
}
