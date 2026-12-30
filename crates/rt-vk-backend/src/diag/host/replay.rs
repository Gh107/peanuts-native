// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The C replay's functions this part calls (`engine/gfx/vk_android`), and what they share.

use super::super::PnVkbReplayDevice;
use super::vk::Handle;
use crate::exec::copies::PnVkbScratch;
use crate::pipeline::shaders::{PnVkbProgramShaders, PnVkbReplayShader};
use rt_config::{PnEngineConfig, PnLiveControls};
use rt_ir::objects::{PnNvnProgram, PnNvnTexture};
use rt_pso::View;
use rt_texture::image::PnTexImg;
use rt_texture::sampler::PnTexSampler;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::null_mut;

#[allow(improper_ctypes)] // (of an image's handle, which stays behind its pointer)
unsafe extern "C" {
    // vka_rt_config.c
    pub fn vka_rt_cfg() -> *const PnEngineConfig;
    pub fn vka_rt_live() -> *mut PnLiveControls;
    // vka_dev.c
    pub safe fn vka_init() -> c_int;
    pub safe fn vka_replay_device() -> PnVkbReplayDevice;
    pub fn vka_after(fence: u64, run: unsafe extern "C" fn(*mut c_void), arg: *mut c_void);
    pub safe fn gpb_finish();
    pub safe fn gpb_wait(fence: u64, ns: u64) -> c_int;
    // vka_exec.c
    pub safe fn vka_frame() -> u64;
    pub fn vka_barrier_at(cmd: Handle, file: *const c_char, line: c_int);
    pub safe fn vka_oq_on() -> c_int;
    // vka_worker.c
    pub safe fn gpb_queue_activate(queue: u64);
    pub safe fn gpb_sub_begin();
    pub fn gpb_exec(list: *const u8);
    pub safe fn gpb_sub_commit() -> u64;
    // vka_enc.c, vka_draw.c
    pub safe fn vka_enc_on() -> c_int;
    pub safe fn vka_dyn_invalidate();
    pub safe fn vka_draw_force(on: c_int);
    pub fn vka_draw_stats(
        draws: *mut u64,
        skipped: *mut u64,
        dispatches: *mut u64,
        pipes: *mut u64,
    );
    // vka_pso.c
    pub fn gpb_pso_line(to: *mut c_char, n: usize);
    // vka_shader.c
    pub fn vka_static(n: u64, align: u64, out: *mut PnVkbScratch) -> c_int;
    pub fn vka_shader_make(library: *const View, key: u64) -> *mut PnVkbReplayShader;
    pub fn vka_prog_put(serial: u64, shaders: *const PnVkbProgramShaders);
    pub fn vka_shlib_check_all(library: *const View) -> c_int;
    pub fn gpb_prog_release(p: *mut PnNvnProgram);
    // vka_mem.c
    pub fn gpb_pool_add(mem: *const c_void, size: u64);
    pub fn gpb_pool_del(mem: *const c_void, size: u64);
    pub fn gpb_pool_need(at: *const c_void, len: u64, why: *const c_char);
    pub fn vka_addr(at: u64, len: u64, buffer: *mut u64, offset: *mut u64, bda: *mut u64) -> c_int;
    pub fn vka_pool_bda(at: u64, bda: *mut u64) -> c_int;
    pub fn vka_mem_mapped(n: usize) -> *mut c_void;
    // vka_tex.c
    pub static vka_rs_q: u32;
    pub fn gpb_tex_init(t: *const PnNvnTexture);
    pub fn gpb_tex_release(t: *mut PnNvnTexture);
    pub fn gpb_tex_cpu_written(t: *const PnNvnTexture);
    pub fn gpb_reg_tex(id: c_int, t: *const PnNvnTexture, view: *const c_void);
    pub fn gpb_reg_samp(id: c_int, s: *const PnTexSampler);
    pub fn vka_tex_get(t: *const PnNvnTexture, cmd: Handle) -> *mut PnTexImg;
    pub safe fn vka_tex_acquire(serial: u64) -> *mut PnTexImg;
    pub fn vka_tex_drop(image: *mut PnTexImg);
    pub fn vka_view(
        image: *mut PnTexImg,
        format: i32,
        kind: i32,
        aspect: u32,
        level: u32,
        levels: u32,
        layer: u32,
        layers: u32,
        swizzle: *const [i32; 4],
    ) -> u64;
    // vka_present.c
    pub fn nxhost_set_window(window: *mut c_void);
    pub fn gpb_present(t: *const PnNvnTexture, period: f64, crop: *const c_int) -> u64;
    pub safe fn gpb_present_wait(ticket: u64);
    pub safe fn gpb_present_flush();
    pub safe fn gpb_has_window() -> c_int;
    // rt-nvn
    pub safe fn nvn_new_serial() -> u64;
    pub fn nvn_host_call(name: *const c_char) -> *const c_void;
    // rt-memory dirty: makes the pages writable and marks them before a write
    pub fn dm_guest_write_prepare(at: *mut c_void, len: usize);
}

/// Whether the GPU sees all of this memory in one placed segment.
pub fn placed(at: *mut u8, size: usize) -> bool {
    // SAFETY: only asked whether.
    unsafe {
        vka_addr(
            at.addr() as u64,
            size as u64,
            null_mut(),
            null_mut(),
            null_mut(),
        ) != 0
    }
}

pub unsafe extern "C" fn frame() -> u64 {
    vka_frame()
}

/// A full memory barrier; the site names the step that ends there in `DM_VK_GPUPROF`'s report.
///
/// # Safety
///
/// `cmd` is being recorded.
pub unsafe fn barrier(cmd: Handle, file: &'static CStr, line: u32) {
    // SAFETY: the caller's.
    unsafe { vka_barrier_at(cmd, file.as_ptr(), line as c_int) }
}

/// Mapped memory in a buffer for good, `None` = there is none.
pub fn static_memory(n: usize) -> Option<PnVkbScratch> {
    let mut span = PnVkbScratch {
        buffer: 0,
        bytes: null_mut(),
        offset: 0,
    };
    // SAFETY: room for it.
    let made = unsafe { vka_static(n as u64, vka_replay_device().storage_align, &mut span) };
    (made != 0).then_some(span)
}
