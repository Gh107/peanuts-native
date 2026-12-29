// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `rt-nvn`: the NVN front end, part by part as it leaves `engine/gfx/nvn`. It knows a game's NVN objects and the records
//! its commands become; it knows no Vulkan, and never depends on `rt-vk-backend`, which reads those records.
//!
//! - [`bindings`]: a queue's program bindings, which outlast the records that made them (`nvn_progsnap.h`).
//! - [`cmd_memory`]: the segments command buffers record into, and the memory the host lends (`nvn_cmdmem.c`).
//! - [`cmd_rooms`]: rooms for command memory grants from an empty pool (`cmd_memory`).
//! - [`cmd_stats`]: how much command memory recording takes, for the log (`nvn_cmdmem.c`).
//! - [`desc_pools`]: the descriptor pools' ranges in the host's texture and sampler tables (`nvn_dpool.c`).
//! - [`device_info`]: what `nvnDeviceGetInteger` answers (`nvn_device.c`).
//! - [`flushed_textures`]: the textures the CPU fills in place, until a flush says so (`nvn_texture.c`).
//! - [`capture`]: where a record holds an address or a pointer, and the file of a frame capture (`nvn_capture.h`).
//! - [`frame_stats`]: what a frame took, for the log (`nvn_present.c`).
//! - [`memory_pools`]: the census of the memory pools and their alignment, for the log (`nvn_pool.c`).
//! - [`programs`]: a stage's shader key, the keys kept by a program's serial, and the copy of a program a bind names
//!   (`nvn_program.c`).
//! - [`queues`]: queue builders, and what a queue answers (`nvn_sync.c`).
//! - [`record`]: what a command buffer records, command by command (`nvn_record.c`).
//! - [`record_twin`]: copies of a submission's records for the replay to read (`DM_NVN_RECORD_TWIN`).
//! - [`samplers`]: sampler builders and samplers (`nvn_texture.c`).
//! - [`slots`]: NVN's names, and what a game that asks for one gets (`nvn_slots.c`).
//! - [`state_objects`]: blend, colour, depth-stencil state and the others, packed in the game's memory (`nvn_record.c`).
//! - [`shader_pools`]: which uses of a shader-code pool the GPU needs its memory for (`nvn_shpool.c`).
//! - [`syncs`]: syncs and events, and which wait a sync gets (`nvn_sync.c`).
//! - [`textures`]: texture builders and views, and what a game asks a texture (`nvn_texture.c`).
//! - [`window`]: window builders and acquire timeouts (`nvn_present.c`).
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
pub mod memory_pools;
pub mod programs;
mod queues;
pub mod record;
pub mod record_twin;
mod samplers;
pub mod shader_pools;
pub mod slots;
mod state_objects;
mod suspend;
pub mod syncs;
mod textures;
pub mod window;
