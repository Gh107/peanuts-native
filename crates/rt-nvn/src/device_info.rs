// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What `nvnDeviceGetInteger` answers (`engine/gfx/nvn/nvn_device.c`): one rule for every game, from what the game's own sdk
//! module states (its SDK version, its build spec, NVN2's constants).

use crate::generation::{Device, Generation, RUN_TIME};
use crate::record::{PnNvnImpl, implementations};
use rt_config::log::log;
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

// All NVN objects share this sequence, including queues, programs and textures.
static SERIAL: AtomicU64 = AtomicU64::new(0);

/// Allocate the next live object serial.
#[unsafe(no_mangle)]
pub extern "C" fn nvn_new_serial() -> u64 {
    SERIAL.fetch_add(1, SeqCst).wrapping_add(1)
}

/// Replayed objects retain their captured serials. A lower or concurrent floor
/// must never roll the sequence back across a live allocation.
#[unsafe(no_mangle)]
pub extern "C" fn nvn_serial_floor(serial: u64) {
    SERIAL.fetch_max(serial, SeqCst);
}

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

impl Device {
    fn answer(&self, item: u32) -> Option<PnNvnDeviceAnswer> {
        let answer = |value, from| Some(PnNvnDeviceAnswer { value, from });
        if item <= 1 {
            return answer(0, PnNvnDeviceFrom::Api);
        }
        if self.gpu_code.contains(&item) {
            return answer(0, PnNvnDeviceFrom::GpuCode);
        }
        match self.items.get(item as usize) {
            Some(&RUN_TIME) => self.stand_in?.answer(item),
            Some(&value) => answer(value, self.from),
            None => {
                let (_, value) = self.later.filter(|&(later, _)| later == item)?;
                answer(value, PnNvnDeviceFrom::Table)
            }
        }
    }
}

/// The answer to `nvnDeviceGetInteger`; `second`: the sdk was built for the Switch 2.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_device_info(item: u32, second: bool) -> PnNvnDeviceAnswer {
    let device = &Generation::of_console(second).device;
    device.answer(item).unwrap_or_else(|| {
        if device.items.get(item as usize) == Some(&RUN_TIME) {
            log(format_args!(
                "[RED] nvnDeviceGetInteger item {item:#x}: NVN2 reads it from the GPU at run time, not known here; returning 0"
            ));
        } else {
            log(format_args!(
                "[RED] nvnDeviceGetInteger unknown item {item:#x}, returning 0"
            ));
        }
        PnNvnDeviceAnswer {
            value: 0,
            from: PnNvnDeviceFrom::Unknown,
        }
    })
}

/// The NVN API version the game's own driver would report. It follows the SDK: games check it and create no device on a
/// mismatch, which leaves a null device pointer that crashes in nnMain right after.
///
/// `sdk`: the SDK's major version, 0 when not known. `own_minor`: the game's sdk's own constant for the minor version, -1
/// when it has none.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_api(sdk: i32, second: bool, own_minor: i32) -> PnNvnVersion {
    let device = &Generation::of_console(second).device;
    let mut api = PnNvnVersion {
        major: device.items[0],
        minor: device.items[1],
    };
    if let Some((sdks, old)) = &device.old_api
        && sdks.contains(&sdk)
    {
        api = *old;
    }
    if own_minor >= 0 {
        api.minor = own_minor;
    }
    log(format_args!(
        "[nvn] device API {}.{} (SDK {sdk}{})",
        api.major, api.minor, device.name
    ));
    api
}

/// The newest GPU code the device takes: at least the version of the game's own run-time GLSLC (`own`, 0.0 without one;
/// Catherine: Full Body), whose outputs the build also translates.
#[unsafe(no_mangle)]
pub extern "C" fn pn_nvn_gpu_code(own: PnNvnVersion) -> PnNvnVersion {
    own.max(GPU_CODE)
}

// A combined handle widens each ID as an unsigned 32-bit word. A fetch uses sampler zero.
// The separate handles are single-word structs in the NVN ABI. Like an image handle, they
// widen a signed descriptor index directly to 64 bits before any shift.
extern "C" fn texture_handle(_: *const c_void, texture: c_int, sampler: c_int) -> u64 {
    u64::from(texture as u32) | (u64::from(sampler as u32) << 20)
}

extern "C" fn fetch_handle(device: *const c_void, texture: c_int) -> u64 {
    texture_handle(device, texture, 0)
}

extern "C" fn image_handle(_: *const c_void, id: c_int) -> u64 {
    id as u64
}

extern "C" fn sampler_handle(_: *const c_void, id: c_int) -> u64 {
    (id as u64) << 20
}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnDeviceGetTextureHandle" => texture_handle,
    c"nvnDeviceGetTexelFetchHandle" => fetch_handle,
    c"nvnDeviceGetImageHandle" => image_handle,
    c"nvnDeviceGetSeparateTextureHandle" => image_handle,
    c"nvnDeviceGetSeparateSamplerHandle" => sampler_handle,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
<<<<<<< HEAD
    fn handles_use_the_descriptor_words_at_their_original_widths() {
        let d = std::ptr::null();
        for texture in [0, 1, 0xfffff] {
            for sampler in [0, 1, 0xfff] {
                assert_eq!(
                    texture_handle(d, texture, sampler),
                    image_handle(d, texture) | sampler_handle(d, sampler)
                );
            }
            assert_eq!(fetch_handle(d, texture), image_handle(d, texture));
        }
        assert_eq!(fetch_handle(d, -1), 0xffff_ffff);
        assert_eq!(texture_handle(d, 0, -1), 0xffff_ffff << 20);
        assert_eq!(image_handle(d, -1), u64::MAX);
        assert_eq!(sampler_handle(d, -1), u64::MAX << 20);
=======
    fn captured_serials_and_parallel_allocations_share_one_sequence() {
        assert_eq!(nvn_new_serial(), 1);
        nvn_serial_floor(1 << 40);
        nvn_serial_floor(7);
        let mut serials = std::thread::scope(|scope| {
            let workers = [(); 4]
                .map(|()| scope.spawn(|| (0..64).map(|_| nvn_new_serial()).collect::<Vec<_>>()));
            workers
                .into_iter()
                .flat_map(|worker| worker.join().unwrap())
                .collect::<Vec<_>>()
        });
        serials.sort_unstable();
        assert_eq!(
            serials,
            (1..=256).map(|i| (1 << 40) + i).collect::<Vec<_>>()
        );
        nvn_serial_floor(1 << 40);
        assert_eq!(nvn_new_serial(), (1 << 40) + 257);
>>>>>>> 1e14ae0bc4 (rt-nvn (all games): allocate NVN object serials and advance capture floors in Rust)
    }

    fn value(item: u32, second: bool) -> i32 {
        pn_nvn_device_info(item, second).value
    }

    #[test]
    fn the_switch_2_answers_from_its_own_table() {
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
        // The memory pool page size.
        let second = &Generation::of_console(true).device;
        assert_eq!(second.items[0x3A], RUN_TIME);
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
        let d60 = pn_nvn_device_info(0x60, false);
        assert_eq!((d60.from, d60.value), (PnNvnDeviceFrom::Table, 65535));
        let d61 = pn_nvn_device_info(0x61, false);
        assert_eq!((d61.from, d61.value), (PnNvnDeviceFrom::Table, 1));
        assert_eq!(
            pn_nvn_device_info(0x62, false).from,
            PnNvnDeviceFrom::Unknown
        );
    }

    #[test]
    fn the_api_version_follows_the_sdk() {
        let api = |sdk, second, minor| {
            let v = pn_nvn_api(sdk, second, minor);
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
