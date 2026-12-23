// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NVN2, the Switch 2's.

use super::{Device, Generation, RUN_TIME as RT, Section, nvn::NVN};
use crate::device_info::PnNvnDeviceFrom;

/// NVN2 compiled into the game's own sdk answers from constants (Donkey Kong Bananza, sdk 20.5.19: the switch at
/// sdk+0x5d9960 and its table lookup sdk+0x5c0a20, read statically; this table has the newest seen, SDK 21.4.4's). API
/// 231.39 at 0 / 1 and GPU code 201.0-201.20 at 0x2E-0x31 (0xc9 = the version of its shaders' control sections).
///
/// Ampere differs from the X1 in: 32 vertex bindings and attributes (the host keeps 16, all its tables hold: 0x06, 0x0E),
/// 1,024 compute threads, an unbounded dispatch width, 16 texture levels, 16 KB scratch granularity, 2 KB shader code
/// padding, 32 separate sampler bindings, and items up to 0xA9. The run-time items are scratch scale factors, L2 size,
/// layers, texture sizes, linear stride alignment, pool page size, ...
#[rustfmt::skip]
const ITEMS: [i32; 0xAA] = [
    /* 0x00 */ 231, 39, 14, 65536, 256, 8, 16, 4,
    /* 0x08 */ 16, 32, 16, 4, 4, 4, 16, 32,
    /* 0x10 */ 32, 256, 256, 4, 8, 512, 256, RT,
    /* 0x18 */ RT, 4096, 16384, 16, 1024, 1024, 64, 1024,
    /* 0x20 */ 2147483647, 65535, 65535, 8, 1048576, 4096, 16, 4096,
    /* 0x28 */ 1, 1, 1, RT, 16, RT, 201, 201,
    /* 0x30 */ 20, 0, 1, 8, 8, 4, 32, RT,
    /* 0x38 */ RT, 128, RT, 1, 4, RT, RT, RT,
    /* 0x40 */ RT, RT, 1, 1, 1, 1, 5, 1,
    /* 0x48 */ 1, 1, 1, 1, 1, 16, 2048, 32,
    /* 0x50 */ 4096, 65536, 65536, 256, 16384, 262144, 4096, 1,
    /* 0x58 */ 4, 2, 0, 4096, 16384, 4096, 128, 32,
    /* 0x60 */ 65535, 1, RT, 256, 16, 65535, 65535, 256,
    /* 0x68 */ 1, 16, 16, 16, 1, 1, 1, 256,
    /* 0x70 */ 0, 16, 8, 16, 32, 31, 536870912, 16777216,
    /* 0x78 */ 16777216, 1073741824, 32, 1, 64, RT, 1, 2147483647,
    /* 0x80 */ 32, 32, 4194303, 512, 256, 32, 16383, RT,
    /* 0x88 */ 8, 0, 0, 4, 256, 16, 0, 1,
    /* 0x90 */ 31, 0, 64, 1, 58368, 24576, 0, 256,
    /* 0x98 */ 262144, RT, RT, 0, 201, 14, 201, 20,
    /* 0xa0 */ 163840, 8, 4, 256, 256, 4, 65536, 201,
    /* 0xa8 */ 5, 1,
];

/// The magic number, and the version of the GPU code.
pub(super) const SECTION_START: [u32; 2] = [0x9876_1234, 0xc9];

pub(super) static NVN2: Generation = Generation {
    device: Device {
        // The minor moves with the SDK, whose own constant is taken. Donkey Kong Bananza (SDK 20.5.19) requires major == 231
        // and minor >= 30 (main+0x5c61a4), Splatoon Raiders (SDK 21.4.4) minor >= 39 (main+0x31b86b0).
        items: &ITEMS,
        from: PnNvnDeviceFrom::Sdk,
        later: None,
        gpu_code: &[],
        stand_in: Some(&NVN.device),
        old_api: None,
        name: ", Switch 2",
    },
    // Through the shader's own hash at +0x20 and the code lengths. The word at +0x30 is hashed as zero: Donkey Kong
    // Bananza's BNSH files hold the section's length there (0xd8, 0xd0 in effects), agl's BAHS 0, also in memory.
    section: Section {
        key: 0x48,
        own_length: None,
        code_length: 0x44,
        zeros: Some(0x30..0x34),
        whole: 0xd8,
    },
};
