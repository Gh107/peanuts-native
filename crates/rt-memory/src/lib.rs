// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Guest memory and resource lifetime for the Vulkan replay.
//!
//! - [`guest`]: the placed guest segments and the holes in them, and where a guest range is for
//!   the GPU (`vka_mem.c` lookup, `vka_addr`).
//! - [`lifetime`]: images and views reached only through generation-checked handles, destroyed
//!   only after the last submission that used them is done.
//! - [`texlimit`]: the texture cache's limit and which images it may evict, in which order.
//! - [`strategy`]: placed maps, the exported alias, the AHardwareBuffer alias or shadow buffers,
//!   from the startup probes.
//! - [`shadow`]: follows the C texture cache (`DM_VK_MEM_SHADOW`) and counts where the rules
//!   here would have decided otherwise.
//! - [`ffi`]: the C ABI (`engine/include/pn_memory.h`), called per resource lifetime event, per
//!   prune and once at device setup.

pub mod ffi;
pub mod guest;
pub mod lifetime;
pub mod shadow;
pub mod strategy;
pub mod texlimit;

pub use ffi::*;
pub use guest::{GuestMap, PnHoles, PnMemRange};
pub use lifetime::{Fence, Lifetimes, PnResHandle, ReleaseError};
pub use shadow::{
    MemShadow, PN_MEM_SH_DROP_DEAD, PN_MEM_SH_DROP_PRESSURE, PN_MEM_SH_SHAPE_1D,
    PN_MEM_SH_SHAPE_3D, PN_MEM_SH_SHAPE_CUBE, PN_MEM_SH_SHAPE_RANGE, PnMemShadowStats,
};
pub use strategy::{PnMemChoice, PnMemProbe, ahb_probe_due, choose};
pub use texlimit::{PnEvictCand, PnPruneKept, PnTexLimitCfg, PnTexLimitIn};
