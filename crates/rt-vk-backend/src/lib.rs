// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `rt-vk-backend`: the Vulkan output of the replay, part by part as it leaves `engine/gfx/vk_android/vka_draw.c`.
//!
//! [`diag`] holds the draw path's diagnostics: what they log, what they count and the state only they use. The replay
//! records every Vulkan command itself and reaches this crate through `engine/include/pn_vk_backend.h`.

pub mod diag;
