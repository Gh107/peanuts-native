// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `rt-nvn`: the NVN front end, part by part as it leaves `engine/gfx/nvn`. It knows a game's NVN objects and the records
//! its commands become; it knows no Vulkan, and never depends on `rt-vk-backend`, which reads those records.
//!
//! - [`cmd_rooms`]: rooms for command memory grants from an empty pool (`nvn_cmdmem.c`).
//! - [`desc_pools`]: the descriptor pools' ranges in the host's texture and sampler tables (`nvn_dpool.c`).
//! - [`flush_index`]: the registered textures by address, for a flush of CPU-written memory (`nvn_texture.c`).
//! - [`prog_keys`]: which record of the host's side table a program object finds, and who may drop it (`nvn_program.c`).
//!
//! The C side reaches this crate through `engine/include/pn_nvn.h`.

pub mod cmd_rooms;
pub mod desc_pools;
pub mod flush_index;
pub mod prog_keys;
