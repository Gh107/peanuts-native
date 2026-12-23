// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Environment variables for a custom PanVK driver (`DM_VK_PANVK_HINTS`, off by default), handed to C by rt-vk-backend's
//! `pn_vkb_driver_env`.
//!
//! The variables are of one third-party build, "PanVK faux123 universal" v2.0.0 (`Mesa 26.3.0-devel (git-30dedff8e1)`). Its source
//! is not published: what each does was read from the library's code. v1.1.9 of it reads `PANVK_MEMTRACK` and
//! `PANVK_BC_AFRC` only, and a build that knows none of them ignores them all.
//!
//! Left out of the 15 the build reads, because of what the code does with them:
//! - `PANVK_BARRIER_NOACCESS`, `PANVK_BARRIER_OPT`, `PANVK_WAIT_NARROW`: drop waits, cache maintenance or the scope of a
//!   semaphore wait that the application asked for.
//! - `PANVK_NO_SMC`: draws as if no shader changed its coverage, also those with a discard (Valhall v9 only).
//! - `PANVK_UBO_PUSH`: 1 is less than the default on v10 and later.
//! - `PANVK_SSBO_PUSH`, `PANVK_TXSPUSH`, `PANVK_PRESHADER`: Bifrost v7 only, and on by default.
//! - `PANVK_TILER_SPLIT`: the splitting it turns off is not understood well enough.

use core::ffi::CStr;

/// The variables, each with what it does.
pub const PANVK_HINTS: [(&CStr, &CStr); 6] = [
    // No table of live GPU buffers by call stack, a leak finder that is on by default
    (c"PANVK_MEMTRACK", c"0"),
    // B10G11R11 images may be compressed (AFBC), which v9 and later refuse by default
    (c"PANVK_B10G11R11_AFBC", c"1"),
    // The RGBA8 copies BC textures are decoded to are not stored in AFRC, a lossy fixed-rate format v2.0.0 uses by default
    // (as with 0: 1 is no size it has), and 2D BC4, BC5 and BC6H ones are decoded in a render pass (v10 and later)
    (c"PANVK_BC_AFRC", c"1"),
    // Pushed uniform words are not copied again when they are the same (1), in one copy when adjacent (2), and across
    // render passes (4); a barrier ends it (v10 and later)
    (c"PANVK_PUSH_SKIP", c"7"),
    // No HEAP_SET command for a queue that has the same tiler heap already (v10 and later)
    (c"PANVK_SKIP_HEAP_SET", c"1"),
    // Fragment jobs walk the tiles in the other order (field value 1); any value, 0 too, turns it on (v10 and later)
    (c"PANVK_TILE_HORIZ", c"1"),
];

/// Whether a driver library is PanVK by its file name.
pub fn is_panvk(library: &str) -> bool {
    library.contains("panfrost") || library.contains("panvk")
}
