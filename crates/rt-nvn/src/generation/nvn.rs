// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NVN, the Switch's.

use super::{Device, Generation, Section};
use crate::device_info::{PnNvnDeviceFrom, PnNvnVersion};

/// Measured on Tegra X1 (nnheaders `nvn_DeviceConstantsNX.h`, obtained by calling `nvnDeviceGetInteger` item by item on
/// SMO). 0x5F, the separate sampler bindings, is not in that table: 4096 as the sampler pool limit, unverified.
/// 0x60 (`DEBUG_GROUPS_MAX_DOMAIN_ID`) and 0x61 (`EVENTS_SUPPORT_REDUCTION_OPERATIONS`) match `nvn2.rs` (and `syncs.rs`
/// supports `NVN_EVENT_SIGNAL_MODE_ADD`).
#[rustfmt::skip]
const ITEMS: [i32; 0x62] = [
    /* 0x00 */ 55, 15, 14, 65536, 256, 8, 16, 4,
    /* 0x08 */ 16, 32, 16, 4, 4, 4, 16, 32,
    /* 0x10 */ 32, 256, 256, 4, 8, 512, 256, 2,
    /* 0x18 */ 256, 4096, 131072, 16, 1536, 1024, 64, 1536,
    /* 0x20 */ 65535, 65535, 65535, 8, 1048576, 4096, 16, 4096,
    /* 0x28 */ 1, 1, 1, 262144, 15, 2048, 1, 1,
    /* 0x30 */ 14, 5, 1, 8, 8, 4, 32, 128,
    /* 0x38 */ 32, 128, 65536, 1, 4, 16384, 134217728, 2048,
    /* 0x40 */ 16384, 16384, 1, 1, 1, 1, 5, 1,
    /* 0x48 */ 1, 1, 1, 1, 1, 16, 1024, 32,
    /* 0x50 */ 4096, 65536, 65536, 256, 16384, 262144, 4096, 1,
    /* 0x58 */ 4, 2, 0, 4096, 16384, 4096, 128, 4096,
    /* 0x60 */ 65535, 1,
];

pub(super) static NVN: Generation = Generation {
    device: Device {
        // SDK 11 and later. SMBW (SDK 16) requires major == 55 and minor >= 15 (main 0x5a7b48).
        items: &ITEMS,
        from: PnNvnDeviceFrom::Table,
        // SDK 19. FINAL FANTASY TACTICS - The Ivalice Chronicles reads it before every program it loads and passes it as the
        // alignment of its copies of the shader's control section and code (main+0x49800; its allocator raises anything
        // below 8 to 8). Not measured on hardware: 256, the alignment of shader code in a memory pool; the host reads
        // shaders by key, so any value works.
        later: Some((0x67, 256)),
        gpu_code: &[0x2E, 0x30],
        stand_in: None,
        // Super Mario 3D World 10.4, Age of Calamity 9.6, Link's Awakening 8, Odyssey 7.3, Three Houses 6.5. Super Mario 3D
        // World + Bowser's Fury requires major == 53 and minor >= 313 (main+0x711c88).
        old_api: Some((
            1..=10,
            PnNvnVersion {
                major: 53,
                minor: 313,
            },
        )),
        name: "",
    },
    // Sections of at least 0x880 bytes (all of Mario's, Engage's, Dread's and 13 Sentinels') use the first 0x880. SDK 10's 3D
    // World has 0x850-byte ones followed by other data, so only their own length is used (`shader_split.py` `ctl_len`).
    section: Section {
        key: 0x880,
        own_length: Some((0x20, 0x760..0x880)),
        code_length: 0x704,
        zeros: None,
        whole: 0x880,
    },
};
