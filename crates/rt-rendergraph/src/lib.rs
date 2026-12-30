// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Render graph for the Vulkan replay: pass-level barriers, a watch set
// for bindless reads, and the C ABI the replay calls once per pass, per operation outside a pass
// and per command buffer switch.

pub mod abi;
pub mod draw_texture;
pub mod gbar;
pub mod graph;
pub mod helpers;
pub mod lower;
pub mod overwrite;
pub mod plan;
pub mod prepass;
mod program_memo;
pub mod replay;
pub mod replay_graph;
pub mod shadow;
pub mod stats;
pub mod t2t_path;
pub mod tf_carry;
pub mod ub_defer;
pub mod ubtrk;
pub mod vk_bits;

pub use abi::*;
pub use graph::{
    HazardTracker, PnRgBarrier, PnRgImageUse, PnRgRangeUse, PnRgResKey, PnRgResKind, PnRgStats,
    PnRgWatch,
};
pub use helpers::*;
pub use prepass::*;
pub use stats::*;
pub use t2t_path::*;
pub use tf_carry::*;
pub use ub_defer::*;
pub use vk_bits::*;
#[cfg(test)]
mod marks_test;
mod selftest;
pub use selftest::{PnTestFrame, pn_rg_test_commands, pn_rg_test_failures};
