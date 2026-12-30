// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The commands that keep or log the address of the game's call, and what recording asks the host. Every other command is in
//! [`crate::record`] itself.

use super::pools::gpb_pool_need;
use super::{cmd_memory, code_place, shader_pools, with_caller};
use crate::profile::profile;
use crate::record::*;
use rt_config::log::Hex;
use rt_config::nvn::{copies_mirrored, report_value_time};
use rt_ir::objects::{PnNvnCommandBuffer, PnNvnTexture};
use rt_scheduler::gpu_timestamps::pn_sched_report_value_ts;
use std::ffi::{CStr, c_int};
use std::ptr::null;

unsafe extern "C" {
    // hle_svc.c
    safe fn dm_guest_unmapped(at: usize, size: usize) -> u64;
}

type Commands = *mut PnNvnCommandBuffer;
type Texture = *const PnNvnTexture;
type View = *const [u16; 8];
type Region = *const [i32; 6];

unsafe extern "C" fn clear_floats(
    c: Commands,
    texture: Texture,
    view: View,
    region: Region,
    value: *const [u32; 4],
    mask: c_int,
    caller: u64,
) {
    // SAFETY: the game's call.
    unsafe { pn_nvn_rec_clear_texture(c, texture, view, region, value, false, mask, caller) };
}

unsafe extern "C" fn clear_numbers(
    c: Commands,
    texture: Texture,
    view: View,
    region: Region,
    value: *const [u32; 4],
    mask: c_int,
    caller: u64,
) {
    // SAFETY: the game's call.
    unsafe { pn_nvn_rec_clear_texture(c, texture, view, region, value, true, mask, caller) };
}

unsafe extern "C" fn copy_to_texture(
    c: Commands,
    buffer: u64,
    texture: Texture,
    view: View,
    region: Region,
    flags: c_int,
    caller: u64,
) {
    // SAFETY: the game's call.
    unsafe { pn_nvn_rec_copy_buffer(c, true, buffer, texture, view, region, flags, caller) };
}

unsafe extern "C" fn copy_to_buffer(
    c: Commands,
    texture: Texture,
    view: View,
    region: Region,
    buffer: u64,
    flags: c_int,
    caller: u64,
) {
    // SAFETY: the game's call.
    unsafe { pn_nvn_rec_copy_buffer(c, false, buffer, texture, view, region, flags, caller) };
}

unsafe extern "C" fn downsample(c: Commands, src: Texture, dst: Texture, caller: u64) {
    // SAFETY: the game's call.
    unsafe { pn_nvn_rec_downsample(c, src, null(), dst, null(), caller) };
}

unsafe extern "C" fn dispatch(c: Commands, x: c_int, y: c_int, z: c_int, caller: u64) {
    // SAFETY: the game's call.
    unsafe { pn_nvn_rec_dispatch(c, x, y, z, 0, caller) };
}

unsafe extern "C" fn dispatch_indirect(c: Commands, counts: u64, caller: u64) {
    // SAFETY: the game's call.
    unsafe { pn_nvn_rec_dispatch(c, 0, 0, 0, counts, caller) };
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnCommandBufferSetRenderTargets" => with_caller!(pn_nvn_rec_targets, 7),
    c"nvnCommandBufferClearTexture" => with_caller!(clear_floats, 7),
    c"nvnCommandBufferClearTextureui" => with_caller!(clear_numbers, 7),
    c"nvnCommandBufferCopyBufferToTexture" => with_caller!(copy_to_texture, 7),
    c"nvnCommandBufferCopyTextureToBuffer" => with_caller!(copy_to_buffer, 7),
    c"nvnCommandBufferCopyTextureToTexture" => with_caller!(pn_nvn_rec_copy_texture, 9),
    c"nvnCommandBufferDownsample" => with_caller!(downsample, 4),
    c"nvnCommandBufferDownsampleTextureView" => with_caller!(pn_nvn_rec_downsample, 6),
    c"nvnCommandBufferDispatchCompute" => with_caller!(dispatch, 5),
    c"nvnCommandBufferDispatchComputeIndirect" => with_caller!(dispatch_indirect, 3),
    c"nvnCommandBufferEvaluateDlss" => with_caller!(pn_nvn_rec_dlss, 4),
};

fn call_site(at: u64) -> String {
    let (module, offset) = code_place(at).unwrap_or(("?".into(), at));
    format!("{module}+{}", Hex(offset))
}

fn switch(which: PnNvnRecSwitch) -> bool {
    match which {
        PnNvnRecSwitch::Counted => cmd_memory::counted(),
        PnNvnRecSwitch::ReportTime => {
            let value = report_value_time().map_or(null(), CStr::as_ptr);
            // SAFETY: null or a C string.
            unsafe { pn_sched_report_value_ts(value) }
        }
        PnNvnRecSwitch::MirrorCopies => copies_mirrored(),
        PnNvnRecSwitch::RenderCondition => profile().render_condition,
    }
}

/// Before the game's first command.
pub(super) fn host() -> PnNvnRecHost {
    PnNvnRecHost {
        room: cmd_memory::room,
        named: shader_pools::named,
        place: gpb_pool_need,
        call_site,
        unmapped: dm_guest_unmapped,
        switch,
    }
}

pub(super) fn setup() {
    // SAFETY: a host.
    unsafe { pn_nvn_rec_setup(&host()) };
}
