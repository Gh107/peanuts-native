// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Texture and sampler pools: a pool's start and end, and what it registers in the host's tables. Their ranges there:
//! [`crate::desc_pools`].
//!
//! One ID space per pool. In NVN a texture or sampler ID indexes the pool the command buffer has bound (`SetTexturePool`,
//! `SetSamplerPool`), and two pools may use the same IDs. The replay keeps one table of each kind, so every pool gets a base in
//! it, in creation order: registrations go to base + ID, and binds recorded in a command buffer get the base of the pool it last
//! bound. A game with one pool of each kind is unchanged (base 0). Fire Emblem: Three Houses has a 12,544-entry texture pool and
//! a 3,856-entry sampler pool for the scene, and 4,096-entry ones its 2D UI command buffer binds. Both fill IDs from 256 up; the
//! scene's default 8x8 white texture overwrote the UI's textures, and the title menu's labels, the name entry and other menus
//! drew as plain bars or not at all. The scene also registers each draw's textures into fresh IDs of a ring in its large pool
//! (8,729 and up a few seconds in); with the table's capacity taken from the last pool alone those all read as empty slots and
//! the screen was black.
//!
//! The pools a command buffer last bound are in its own state. They were once a list of 64 command buffers that was never
//! cleared: Dark Souls Remastered binds one of 12 sampler pools in more than 64, and every later one read its samplers through
//! the first pool's numbering.

use super::olog;
use crate::desc_pools::{
    pn_nvn_dp_base, pn_nvn_dp_init, pn_nvn_dp_put, pn_nvn_dp_reg, pn_nvn_dp_release,
};
use crate::record::{PnNvnImpl, implementations};
use crate::samplers::Sampler;
use rt_config::log::log;
use rt_config::nvn::texture_pool_range;
use rt_ir::objects::{PnNvnDescriptorPool, PnNvnMemoryPool, PnNvnTexture, PnNvnTextureView};
use rt_texture::sampler::PnTexSampler;
use std::ffi::{c_int, c_void};
use std::ptr::null_mut;
use std::sync::OnceLock;

unsafe extern "C" {
    // vka_tex.c, vka_tex_desc.c
    safe fn gpb_set_tex_pool_n(n: c_int);
    fn gpb_reg_tex(id: c_int, t: *const PnNvnTexture, v: *const PnNvnTextureView);
    fn gpb_reg_image(id: c_int, t: *const PnNvnTexture, v: *const PnNvnTextureView);
    fn gpb_reg_samp(id: c_int, p: *const PnTexSampler);
}

/// `DM_NVN_TEXPOOL_RANGE`: the most IDs a texture pool takes of the host's table; 0: no limit.
fn range() -> i32 {
    static RANGE: OnceLock<i32> = OnceLock::new();
    *RANGE.get_or_init(|| {
        let range = texture_pool_range();
        if range != 0 {
            log(format_args!(
                "[nvn] texture pool range: {range} IDs of the host table at most for each texture pool (DM_NVN_TEXPOOL_RANGE)"
            ));
        }
        range
    })
}

type Pool = *mut PnNvnDescriptorPool;

/// The pool object, and where its descriptors lie: 0 without storage.
///
/// # Safety
/// `d` and `pool` are the game's, `pool` may be null.
unsafe fn start(d: Pool, pool: *const PnNvnMemoryPool, off: i64, n: c_int) -> *const c_void {
    // SAFETY: the caller's contract.
    unsafe {
        d.write(PnNvnDescriptorPool { pool, off, n });
        match pool.as_ref() {
            Some(pool) if !pool.mem.is_null() => pool.mem.wrapping_offset(off as isize).cast(),
            _ => std::ptr::null(),
        }
    }
}

unsafe extern "C" fn initialize_textures(
    d: Pool,
    pool: *const PnNvnMemoryPool,
    off: i64,
    n: c_int,
) -> u8 {
    // SAFETY: the game's call.
    let store = unsafe { start(d, pool, off, n) };
    olog!("TexturePool n={n}");
    gpb_set_tex_pool_n(pn_nvn_dp_init(true, d.cast(), n, store, range()));
    1
}

unsafe extern "C" fn initialize_samplers(
    d: Pool,
    pool: *const PnNvnMemoryPool,
    off: i64,
    n: c_int,
) -> u8 {
    // SAFETY: the game's call.
    let store = unsafe { start(d, pool, off, n) };
    olog!("SamplerPool n={n}");
    pn_nvn_dp_init(false, d.cast(), n, store, 0);
    1
}

/// Its range is free for a later pool.
unsafe extern "C" fn finalize_textures(d: Pool) {
    pn_nvn_dp_release(true, d.cast());
}

unsafe extern "C" fn finalize_samplers(d: Pool) {
    pn_nvn_dp_release(false, d.cast());
}

unsafe extern "C" fn register_texture(
    d: Pool,
    id: c_int,
    t: *const PnNvnTexture,
    v: *const PnNvnTextureView,
) {
    let id = pn_nvn_dp_reg(true, d.cast(), id, range());
    if id >= 0 {
        // SAFETY: the game's texture and view.
        unsafe { gpb_reg_tex(id, t, v) };
    }
}

/// Image descriptors live in the same index space as texture descriptors, and an image handle is an index of the pool. Hyrule
/// Warriors: Age of Calamity registers the images its compute shaders write in the first battle; earlier games registered only
/// textures.
unsafe extern "C" fn register_image(
    d: Pool,
    id: c_int,
    t: *const PnNvnTexture,
    v: *const PnNvnTextureView,
) {
    let id = pn_nvn_dp_reg(true, d.cast(), id, range());
    if id >= 0 {
        // SAFETY: the game's texture and view.
        unsafe { gpb_reg_image(id, t, v) };
    }
}

/// From a sampler, or from a builder: FINAL FANTASY TACTICS - The Ivalice Chronicles.
unsafe extern "C" fn register_sampler(d: Pool, id: c_int, s: *const Sampler) {
    let id = pn_nvn_dp_reg(false, d.cast(), id, 0);
    if id >= 0 {
        // SAFETY: the game's sampler or builder.
        unsafe { gpb_reg_samp(id, &raw const (*s).p) };
    }
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnTexturePoolInitialize" => initialize_textures,
    c"nvnTexturePoolFinalize" => finalize_textures,
    c"nvnTexturePoolRegisterTexture" => register_texture,
    c"nvnTexturePoolRegisterImage" => register_image,
    c"nvnSamplerPoolInitialize" => initialize_samplers,
    c"nvnSamplerPoolFinalize" => finalize_samplers,
    c"nvnSamplerPoolRegisterSampler" => register_sampler,
    c"nvnSamplerPoolRegisterSamplerBuilder" => register_sampler,
};

/// For the replay's bound pools (`vka_draw.c` `state_pool`) and a frame capture.
#[unsafe(no_mangle)]
extern "C" fn nvn_dpool_base(pool: *const c_void, texture: c_int) -> c_int {
    // SAFETY: no first ID is asked for.
    unsafe { pn_nvn_dp_base(texture != 0, pool, null_mut()) }
}

/// # Safety
/// `first` must be null or writable.
#[unsafe(no_mangle)]
unsafe extern "C" fn nvn_dpool_base_first(
    pool: *const c_void,
    texture: c_int,
    first: *mut c_int,
) -> c_int {
    // SAFETY: the caller's contract.
    unsafe { pn_nvn_dp_base(texture != 0, pool, first) }
}

/// For the frame replayer (`rt-vk-backend diag/host/frame_replay.rs`).
#[unsafe(no_mangle)]
extern "C" fn nvn_dpool_base_set(pool: *const c_void, textures: c_int, samplers: c_int) {
    pn_nvn_dp_put(pool, textures, samplers);
}
