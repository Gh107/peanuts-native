// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `rt-nvn`: the NVN front end. It knows a game's NVN objects and the records
//! its commands become; it knows no Vulkan, and never depends on `rt-vk-backend`, which reads those records.
//!
//! - [`bindings`]: a queue's program bindings, which outlast the records that made them (`nvn_progsnap.h`).
//! - [`cmd_memory`]: the segments command buffers record into, and the memory the host lends.
//! - [`cmd_rooms`]: rooms for command memory grants from an empty pool (`cmd_memory`).
//! - [`cmd_stats`]: how much command memory recording takes, for the log.
//! - [`desc_pools`]: the descriptor pools' ranges in the host's texture and sampler tables.
//! - [`device_info`]: what `nvnDeviceGetInteger` answers.
//! - [`flushed_textures`]: the textures the CPU fills in place, until a flush says so.
//! - [`capture`]: where a record holds an address or a pointer, and the file of a frame capture (its format: `rt-vk-backend` `diag/host/frame_replay/file.rs`).
//! - [`frame_stats`]: what a frame took, for the log.
//! - `host`: what a game's calls do that reach the replay or the rest of the host, in a host only.
//! - [`memory_pools`]: the census of the memory pools and their alignment, for the log.
//! - [`profile`]: what the game's profile says to the front end.
//! - [`programs`]: a stage's shader key, the keys kept by a program's serial, and the copy of a program a bind names.
//! - [`queues`]: queue builders, and what a queue answers.
//! - [`record`]: what a command buffer records, command by command.
//! - [`record_twin`]: copies of a submission's records for the replay to read (`DM_NVN_RECORD_TWIN`).
//! - [`samplers`]: sampler builders and samplers.
//! - [`slots`]: NVN's names, and what a game that asks for one gets.
//! - [`state_objects`]: blend, colour, depth-stencil state and the others, packed in the game's memory.
//! - [`shader_pools`]: which uses of a shader-code pool the GPU needs its memory for.
//! - [`syncs`]: syncs and events, and which wait a sync gets.
//! - [`textures`]: texture builders and views, and what a game asks a texture.
//! - [`window`]: window builders and acquire timeouts.
//!
//! The two NVN generations share all of it. What sets them apart is described in `generation`, one file each.
//!
//! What an NVN object looks like in the game's memory is described once, in `rt_ir::objects`.
//!
//! The C side reaches this crate through `engine/include/pn_nvn.h`.

pub mod bindings;
pub mod capture;
pub mod cmd_memory;
pub mod cmd_rooms;
pub mod cmd_stats;
pub mod desc_pools;
pub mod device_info;
pub mod flushed_textures;
pub mod frame_stats;
mod generation;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-host"))]
mod host;
pub mod memory_pools;
pub mod profile;
pub mod programs;
mod queues;
pub mod record;
pub mod record_twin;
pub mod samplers;
pub mod shader_pools;
pub mod slots;
mod state_objects;
pub mod suspend;
pub mod syncs;
pub mod textures;
pub mod window;
mod worker_job;
