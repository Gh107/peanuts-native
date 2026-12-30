// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The replay's device and game as the checks and diagnostics read it.

use std::ffi::{c_char, c_int, c_void};

/// The Vulkan device the replay runs on (`vka_dev.c`), all zeroes before it is made, and the game. The queue is shared by the submit and the
/// present thread: `queue_lock` is its `pthread_mutex_t`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbReplayDevice {
    pub physical: *mut c_void,
    pub device: *mut c_void,
    pub queue: *mut c_void,
    pub queue_lock: *mut c_void,
    pub name: *const c_char,
    pub family: u32,
    /// What a storage buffer's offset is aligned to.
    pub storage_align: u64,
    pub push_descriptors: c_int,
    pub vertex_input: c_int,
    pub null_descriptors: c_int,
    /// Guest memory is mapped where the game has it, or by an exported alias.
    pub placed: c_int,
    pub fd_alias: c_int,
    /// `vkQueueSetPerfHintQCOM` is there.
    pub perf_hint: c_int,
    /// The title ID of the profile, and the epoch of defaults its game takes (`DM_GAME_BASELINE`).
    pub game: *const c_char,
    pub baseline: u32,
}
