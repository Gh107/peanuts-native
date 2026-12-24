// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `rt-vk-backend`: the Vulkan output of the replay, part by part as it leaves C (`engine/gfx/vk_android`).
//!
//! [`state`] is the NVN state a queue keeps and the records that change it; [`key`], [`vertex`], [`dynamic`] and [`index`]
//! turn it into a draw's pipeline key, vertex input, dynamic state and index buffer, from the [`facts`] the replay hands
//! over. [`effects`] keeps what the CPU does for a submission until its fence, and [`tail`] lets the game go on before the
//! GPU is done. [`diag`] holds the draw path's diagnostics: what they log, what they count and the state only they use.
//! [`reuse`] keeps a stage's bindings and descriptors from one draw to the next (`DM_VK_BIND_REUSE`).
//! [`skip_warn`] tells the player once when the driver may be why much is skipped.
//! [`tlsig`] is the queue of the timeline values the host signals in the GPU's place. [`pipeline`] makes the shader
//! modules. [`framegen`] runs LSFG 4 between two game frames, and [`present`] draws a frame into its swapchain image where a blit does not do. [`texture`] makes the textures' Vulkan objects and records their copies and compute passes; every other Vulkan
//! command the replay records itself. It reaches this crate through `engine/include/pn_vk_backend.h`.

pub mod diag;
pub mod driver_env;
pub mod dynamic;
pub mod effects;
pub mod exec;
pub mod facts;
pub mod framegen;
pub mod index;
pub mod key;
pub mod memory;
pub mod part_wait;
pub mod pipeline;
pub mod present;
pub mod reuse;
pub mod skip_warn;
pub mod state;
pub mod tail;
pub mod texture;
pub mod tf;
pub mod tlsig;
pub mod vertex;
mod vin_format;
