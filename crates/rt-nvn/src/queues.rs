// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Queue builders, and what a queue answers without the host's submissions (`engine/gfx/nvn/nvn_sync.c` starts and ends one,
//! `nvn_present.c` submits). The host has one Vulkan queue: priorities and the tie to a primary queue (Donkey Kong Bananza's second
//! one) need no work, as every queue's submissions run in order on it.

use crate::record::{PnNvnImpl, implementations};
use crate::syncs::{count, host};
use rt_ir::objects::PnNvnQueueBuilder as Builder;
use std::ffi::{c_int, c_void};

unsafe extern "C" fn set_defaults(b: &mut Builder) {
    // The game sets the device first.
    let dev = b.dev;
    // SAFETY: null and zeros. All of it, the padding too: it is the game's stack.
    unsafe { (&raw mut *b).write_bytes(0, 1) };
    b.dev = dev;
    (b.cmd_sz, b.comp_sz, b.ctl_sz, b.flush) = (65536, 262144, 16384, 4096);
}

unsafe extern "C" fn set_device(b: &mut Builder, device: *mut c_void) {
    b.dev = device;
}

unsafe extern "C" fn set_flags(b: &mut Builder, flags: c_int) {
    b.flags = flags as u32;
}

unsafe extern "C" fn set_command_size(b: &mut Builder, size: usize) {
    b.cmd_sz = size as u64;
}

unsafe extern "C" fn set_compute_size(b: &mut Builder, size: usize) {
    b.comp_sz = size as u64;
}

unsafe extern "C" fn set_control_size(b: &mut Builder, size: usize) {
    b.ctl_sz = size as u64;
}

unsafe extern "C" fn set_flush_threshold(b: &mut Builder, size: usize) {
    b.flush = size as u64;
}

/// The three blocks in whole 4 KiB pages. The host uses none of it; the game has to allocate that much.
unsafe extern "C" fn memory_size(b: &Builder) -> usize {
    let blocks = b.cmd_sz.wrapping_add(b.comp_sz).wrapping_add(b.ctl_sz);
    (blocks.wrapping_add(4095) & !4095) as usize
}

unsafe extern "C" fn set_memory(b: &mut Builder, mem: *mut c_void, size: usize) {
    (b.mem, b.mem_sz) = (mem, size as u64);
}

/// The host sees no GPU error a game could ask for. (`NVNqueueErrorInfo` is one byte in the header; what it holds is not known.)
unsafe extern "C" fn error(_queue: *mut c_void, info: *mut u8) -> c_int {
    if !info.is_null() {
        // SAFETY: the game's.
        unsafe { info.write(0) };
    }
    0
}

unsafe extern "C" fn finish(_queue: *mut c_void) {
    count(4);
    (host().finish)();
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnQueueBuilderSetDefaults" => set_defaults,
    c"nvnQueueBuilderSetDevice" => set_device,
    c"nvnQueueBuilderSetFlags" => set_flags,
    c"nvnQueueBuilderSetCommandMemorySize" => set_command_size,
    c"nvnQueueBuilderSetComputeMemorySize" => set_compute_size,
    c"nvnQueueBuilderSetControlMemorySize" => set_control_size,
    c"nvnQueueBuilderSetCommandFlushThreshold" => set_flush_threshold,
    c"nvnQueueBuilderGetQueueMemorySize" => memory_size,
    c"nvnQueueBuilderSetQueueMemory" => set_memory,
    c"nvnQueueGetError" => error,
    c"nvnQueueFinish" => finish,
};
