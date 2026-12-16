// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Render graph for the Vulkan replay (render-core-v2 spec 06): pass-level barriers, a watch set
// for bindless reads, and the C ABI the replay calls once per pass, per operation outside a pass
// and per command buffer switch.

pub mod abi;
pub mod graph;
pub mod vk_bits;

pub use abi::*;
pub use graph::{
    HazardTracker, PnRgBarrier, PnRgImageUse, PnRgResKey, PnRgResKind, PnRgStats, PnRgWatch,
};
pub use vk_bits::*;
