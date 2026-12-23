// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What `nvnDeviceGetInteger` answers (`engine/gfx/nvn/nvn_device.c`): one rule for every game, from what the game's own sdk
//! module states (its SDK version, its build spec, NVN2's constants).

use crate::log::log;

/// An item NVN2 reads from the device's own GPU description at run time.
const RT: i32 = -1;

/// Measured on Tegra X1 (nnheaders `nvn_DeviceConstantsNX.h`, obtained by calling `nvnDeviceGetInteger` item by item on
/// SMO). 0x5F, the separate sampler bindings, is not in that table: 4096 as the sampler pool limit, unverified.
#[rustfmt::skip]
const NVN: [i32; 0x60] = [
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
];

/// The Switch 2's: NVN2 compiled into the game's own sdk answers from constants (Donkey Kong Bananza, sdk 20.5.19: the
/// switch at sdk+0x5d9960 and its table lookup sdk+0x5c0a20, read statically; this table has the newest seen, SDK
/// 21.4.4's). API 231.39 at 0 / 1 and GPU code 201.0-201.20 at 0x2E-0x31 (0xc9 = the version of its shaders' control
/// sections).
///
/// Ampere differs from the X1 in: 32 vertex bindings and attributes (the host keeps 16, all its tables hold: 0x06, 0x0E),
/// 1,024 compute threads, an unbounded dispatch width, 16 texture levels, 16 KB scratch granularity, 2 KB shader code
/// padding, 32 separate sampler bindings, and items up to 0xA9. [`RT`] items (scratch scale factors, L2 size, layers,
/// texture sizes, linear stride alignment, pool page size, ...) cannot be known from the binary.
#[rustfmt::skip]
const NVN2: [i32; 0xAA] = [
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

/// The newest GPU code the shader translation takes. The items describe the code the host can translate, not the linked
/// SDK's driver: precompiled shaders can come from a newer compiler. ASTRAL CHAIN links SDK 6.4 but its `hwfillcolor.vso`
/// is 1.15; main+0x9e97d0 rejects the old SDK-based answer 1.14, and initialization unwinds into a null read at
/// main+0x9c0d1c. 1.16 is Bayonetta 3's.
const GPU_CODE: PnNvnVersion = PnNvnVersion {
    major: 1,
    minor: 16,
};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PnNvnVersion {
    pub major: i32,
    pub minor: i32,
}

/// Where a device item's value comes from.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnNvnDeviceFrom {
    /// The answer's own value.
    Table,
    /// The sdk's own constant where its switch has one (the GPU code versions move with the SDK), else the answer's value.
    Sdk,
    /// The API version ([`pn_nvn_api`]): item 0 major, 1 minor.
    Api,
    /// The newest GPU code ([`pn_nvn_gpu_code`]): item 0x2E major, 0x30 minor.
    GpuCode,
    /// Not known: 0, and a log line said so.
    Unknown,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnNvnDeviceAnswer {
    pub value: i32,
    pub from: PnNvnDeviceFrom,
}

/// The answer to `nvnDeviceGetInteger`; `nvn2`: the sdk was built for the Switch 2.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_device_info(item: u32, nvn2: bool) -> PnNvnDeviceAnswer {
    use PnNvnDeviceFrom::*;
    let answer = |value, from| PnNvnDeviceAnswer { value, from };
    let i = item as usize;
    if i <= 1 {
        return answer(0, Api);
    }
    if nvn2 && let Some(&value) = NVN2.get(i) {
        if value != RT {
            return answer(value, Sdk);
        }
        // Below the X1 table's end its value stands in.
        if i >= NVN.len() {
            log(format_args!(
                "[RED] nvnDeviceGetInteger item {item:#x}: NVN2 reads it from the GPU at run time, not known here; returning 0"
            ));
            return answer(0, Unknown);
        }
    }
    match (item, NVN.get(i)) {
        // SDK 19. FINAL FANTASY TACTICS - The Ivalice Chronicles reads it before every program it loads and passes it as
        // the alignment of its copies of the shader's control section and code (main+0x49800; its allocator raises
        // anything below 8 to 8). Not measured on hardware: 256, the alignment of shader code in a memory pool; the host
        // reads shaders by key, so any value works.
        (0x67, _) => answer(256, Table),
        (0x2E | 0x30, _) => answer(0, GpuCode),
        (_, Some(&value)) => answer(value, Table),
        (_, None) => {
            log(format_args!(
                "[RED] nvnDeviceGetInteger unknown item {item:#x}, returning 0"
            ));
            answer(0, Unknown)
        }
    }
}

/// The NVN API version the game's own driver would report. It follows the SDK: games check it and create no device on a
/// mismatch, which leaves a null device pointer that crashes in nnMain right after.
///
/// - SDK 10 and older are API 53 (Super Mario 3D World 10.4, Age of Calamity 9.6, Link's Awakening 8, Odyssey 7.3, Three
///   Houses 6.5): Super Mario 3D World + Bowser's Fury requires major == 53 and minor >= 313 (main+0x711c88).
/// - SDK 11 and later take 55.15: SMBW (SDK 16) requires major == 55 and minor >= 15 (main 0x5a7b48).
/// - The Switch 2's NVN2 is API 231, and its minor moves with the SDK: `nvn2_minor` is the game's sdk's own answer, -1
///   when it has none. Donkey Kong Bananza (SDK 20.5.19) requires major == 231 and minor >= 30 (main+0x5c61a4), Splatoon
///   Raiders (SDK 21.4.4) minor >= 39 (main+0x31b86b0).
///
/// `sdk`: the SDK's major version, 0 when not known.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_api(sdk: i32, nvn2: bool, nvn2_minor: i32) -> PnNvnVersion {
    let (major, minor) = match (nvn2, nvn2_minor) {
        (true, ..0) => (NVN2[0], NVN2[1]),
        (true, minor) => (NVN2[0], minor),
        (false, _) if (1..=10).contains(&sdk) => (53, 313),
        (false, _) => (NVN[0], NVN[1]),
    };
    let console = if nvn2 { ", Switch 2" } else { "" };
    log(format_args!(
        "[nvn] device API {major}.{minor} (SDK {sdk}{console})"
    ));
    PnNvnVersion { major, minor }
}

/// The newest GPU code the device takes: at least the version of the game's own run-time GLSLC (`own`, 0.0 without one;
/// Catherine: Full Body), whose outputs the build also translates.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_gpu_code(own: PnNvnVersion) -> PnNvnVersion {
    own.max(GPU_CODE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(item: u32, nvn2: bool) -> i32 {
        pn_nvn_device_info(item, nvn2).value
    }

    #[test]
    fn the_switch_2_answers_from_its_own_table() {
        assert_eq!((NVN2[0], NVN2[1]), (231, 39));
        // GPU code 201.0 to 201.20.
        assert_eq!(
            [0x2E, 0x2F, 0x30, 0x31].map(|i| value(i, true)),
            [201, 201, 20, 0]
        );
        // 1,024 compute threads, an unbounded dispatch width.
        assert_eq!((value(0x1F, true), value(0x20, true)), (1024, i32::MAX));
        // The host's 16 vertex bindings and attributes, not Ampere's 32.
        assert_eq!((value(0x06, true), value(0x0E, true)), (16, 16));
    }

    #[test]
    fn an_item_read_at_run_time_takes_the_x1s_value_where_it_has_one() {
        assert_eq!(NVN2[0x3A], RT, "the memory pool page size");
        assert_eq!(
            pn_nvn_device_info(0x3A, true),
            pn_nvn_device_info(0x3A, false)
        );
        assert_eq!(
            pn_nvn_device_info(0x62, true).from,
            PnNvnDeviceFrom::Unknown
        );
        assert_eq!(
            pn_nvn_device_info(0xAA, true).from,
            PnNvnDeviceFrom::Unknown
        );
        assert_eq!(
            pn_nvn_device_info(0x60, false).from,
            PnNvnDeviceFrom::Unknown
        );
    }

    #[test]
    fn the_api_version_follows_the_sdk() {
        let api = |sdk, nvn2, minor| {
            let v = pn_nvn_api(sdk, nvn2, minor);
            (v.major, v.minor)
        };
        assert_eq!([0, 11, 16].map(|sdk| api(sdk, false, -1)), [(55, 15); 3]);
        assert_eq!([1, 6, 10].map(|sdk| api(sdk, false, -1)), [(53, 313); 3]);
        assert_eq!(
            (api(21, true, -1), api(20, true, 30)),
            ((231, 39), (231, 30))
        );
    }

    #[test]
    fn the_gpu_code_is_at_least_what_the_translation_takes() {
        let code = |major, minor| pn_nvn_gpu_code(PnNvnVersion { major, minor });
        assert_eq!([code(0, 0), code(1, 9), code(0, 99)], [GPU_CODE; 3]);
        assert_eq!((code(1, 17).minor, code(2, 0).major), (17, 2));
    }
}
