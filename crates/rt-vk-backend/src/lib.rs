// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `rt-vk-backend`: the Vulkan output of the replay, part by part as it leaves C (`engine/gfx/vk_android`).
//!
//! [`state`] is the NVN state a queue keeps and the records that change it; [`key`], [`vertex`], [`dynamic`] and [`index`]
//! turn it into a draw's pipeline key, vertex input, dynamic state and index buffer, from the [`facts`] the replay hands
//! over; [`drawcall`] records the draw itself. [`effects`] keeps what the CPU does for a submission until its fence, and [`tail`] lets the game go on before the
//! GPU is done. [`diag`] holds the draw path's diagnostics: what they log, what they count and the state only they use.
//! [`skip_warn`] tells the player once when the driver may be why much is skipped, and [`warm_notice`] while draws wait for
//! pipelines still being made.
//! [`custom_driver`] reads which GPU driver the player picked, and [`driver_env`] has the variables it needs.
//! [`sample_table`] is where a pixel shader reads its sample positions.
//! [`no_memory`] makes driver calls again that ran out of memory. [`dev_ext`] asks for two device extensions and reads their features.
//! [`lost_fill`] makes the buffer fills that Qualcomm's driver drops. [`tlsig`] is the queue of the timeline values the host signals in the GPU's place. [`pipeline`] makes the shader
//! modules. [`framegen`] runs LSFG 4 between two game frames, and [`present`] draws a frame into its swapchain image where a blit does not do. [`texture`] makes the textures' Vulkan objects and records their copies and compute passes; every other Vulkan
//! command the replay records itself. It reaches this crate through `engine/include/pn_vk_backend.h`.

pub mod bind_reuse;
pub mod cube_throttle;
pub mod custom_driver;
pub mod dev_ext;
pub mod diag;
pub mod drawcall;
pub mod driver_env;
pub mod dynamic;
pub mod effects;
pub mod enc_binds;
pub mod exec;
pub mod facts;
pub mod framegen;
pub mod guest_commands;
pub mod guest_imports;
pub mod index;
pub mod key;
pub mod lost_fill;
pub mod memory;
pub mod no_memory;
pub mod part_wait;
pub mod pipeline;
pub mod present;
mod readback;
/// cbindgen:ignore
mod replay_helpers;
pub mod sample_table;
pub mod skip_warn;
pub mod state;
pub mod tail;
pub mod texture;
pub mod tf;
pub mod tlsig;
pub mod vertex;
mod vin_format;
pub mod warm_notice;

#[cfg(any(target_os = "android", test, feature = "replay-config"))]
/// cbindgen:ignore
mod runtime_config;
