// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The device: its start, the modes it hands the replay, its times, and what the SDK's version decides of
//! [`crate::device_info`].

use super::{lookup, olog};
use crate::device_info::{
    PnNvnDeviceFrom, PnNvnVersion, pn_nvn_api, pn_nvn_device_info, pn_nvn_gpu_code,
};
use crate::record::{PnNvnImpl, implementations, on};
use rt_config::log::{Hex, log};
use rt_config::nvn::api_version;
use rt_scheduler::gpu_timestamps::pn_sched_gpu_ticks_to_ns;
use std::ffi::{c_char, c_int, c_void};
use std::ptr::null_mut;
use std::sync::OnceLock;

unsafe extern "C" {
    // loader.c
    pub(super) safe fn dm_sdk_major() -> c_int;
    pub(super) safe fn dm_sdk_ounce() -> c_int;
    fn dm_sdk_nvn2_item(item: u32, value: *mut c_int) -> c_int;
    // rt-horizon host_os/glslc.rs: the GPU code version of the game's own GLSLC
    fn dm_glslc_gpu_code(major: *mut c_int, minor: *mut c_int) -> c_int;
    // vka_exec.c, vka_draw.c
    safe fn gpb_set_origin_lower_left(on: c_int);
    safe fn gpb_set_depth_zero(on: c_int);
    // rt-horizon host_os/guest_clock.rs
    safe fn guest_ns() -> u64;
}

const MAGIC: u32 = u32::from_le_bytes(*b"DEV\0");
/// `NVN_WINDOW_ORIGIN_MODE_LOWER_LEFT`.
const LOWER_LEFT: c_int = 0;

#[repr(C)]
pub(super) struct Builder {
    flags: c_int,
}

/// `NVNdevice`.
#[repr(C)]
pub(super) struct Device {
    magic: u32,
    flags: c_int,
    /// `NVNwindowOriginMode`, `NVNdepthMode`.
    origin: c_int,
    depth_mode: c_int,
    debug_callback: *mut c_void,
    debug_data: *mut c_void,
}

/// Whether windows and queues made with the device start at the lower left; also without one.
///
/// # Safety
/// `device` is null or the game's.
pub(super) unsafe fn lower_left(device: *const c_void) -> bool {
    // SAFETY: the caller's contract.
    unsafe { device.cast::<Device>().as_ref() }.is_none_or(|d| d.origin == LOWER_LEFT)
}

unsafe extern "C" fn builder_defaults(b: &mut Builder) {
    b.flags = 0;
}

unsafe extern "C" fn builder_flags(b: &mut Builder, flags: c_int) {
    b.flags = flags;
}

unsafe extern "C" fn initialize(d: *mut Device, b: &Builder) -> u8 {
    // SAFETY: the game's object.
    unsafe {
        d.write(Device {
            magic: MAGIC,
            flags: b.flags,
            origin: LOWER_LEFT,
            depth_mode: 0,
            debug_callback: null_mut(),
            debug_data: null_mut(),
        });
    }
    // NVN's defaults. Every game so far switched to the upper left right away; Link's Awakening keeps the origin.
    gpb_set_origin_lower_left(1);
    gpb_set_depth_zero(0);
    olog!(
        "DeviceInitialize {d:p} flags={}",
        Hex(u64::from(b.flags as u32))
    );
    1
}

unsafe extern "C" fn finalize(d: &mut Device) {
    d.magic = 0;
}

unsafe extern "C" fn proc_address(_: *const Device, name: *const c_char) -> *const c_void {
    // SAFETY: null or a C string.
    unsafe { lookup(name) }
}

/// The API version, made once for all threads: a second thread that read one half written answered minor -1, and Mario Kart
/// World then makes no graphics system.
fn api() -> PnNvnVersion {
    static API: OnceLock<PnNvnVersion> = OnceLock::new();
    *API.get_or_init(|| {
        let second = dm_sdk_ounce() != 0;
        let mut minor = -1;
        // SAFETY: room for the value.
        if second && unsafe { dm_sdk_nvn2_item(1, &mut minor) } == 0 {
            minor = -1;
        }
        let api = pn_nvn_api(dm_sdk_major(), second, minor);
        let (major, minor) = api_version();
        PnNvnVersion {
            major: major.unwrap_or(api.major),
            minor: minor.unwrap_or(api.minor),
        }
    })
}

unsafe extern "C" fn integer(_: *const Device, item: c_int, out: &mut c_int) {
    let item = item as u32;
    let answer = pn_nvn_device_info(item, dm_sdk_ounce() != 0);
    *out = answer.value;
    match answer.from {
        PnNvnDeviceFrom::Sdk => {
            // SAFETY: room for the value, which stays as it is where the SDK has none.
            unsafe { dm_sdk_nvn2_item(item, out) };
        }
        PnNvnDeviceFrom::GpuCode => {
            let mut own = PnNvnVersion { major: 0, minor: 0 };
            // SAFETY: room for the version.
            if unsafe { dm_glslc_gpu_code(&mut own.major, &mut own.minor) } == 0 {
                own = PnNvnVersion { major: 0, minor: 0 };
            }
            let code = pn_nvn_gpu_code(own);
            *out = if item == 0x2E { code.major } else { code.minor };
        }
        PnNvnDeviceFrom::Api => *out = if item == 0 { api().major } else { api().minor },
        PnNvnDeviceFrom::Table | PnNvnDeviceFrom::Unknown => {}
    }
    let nvn2 = if answer.from == PnNvnDeviceFrom::Sdk {
        " (NVN2)"
    } else {
        ""
    };
    olog!("DeviceGetInteger {} -> {out}{nvn2}", Hex(item.into()));
}

unsafe extern "C" fn debug_callback(
    d: &mut Device,
    callback: *mut c_void,
    data: *mut c_void,
    enable: u32,
) {
    d.debug_callback = if on(enable) { callback } else { null_mut() };
    d.debug_data = data;
}

unsafe extern "C" fn set_origin(d: &mut Device, mode: c_int) {
    d.origin = mode;
    gpb_set_origin_lower_left((mode == LOWER_LEFT).into());
    log(format_args!(
        "[nvn] window origin {}",
        if mode != 0 {
            "upper left (as D3D / Metal)"
        } else {
            "lower left (GL)"
        }
    ));
}

unsafe extern "C" fn set_depth_mode(d: &mut Device, mode: c_int) {
    d.depth_mode = mode;
    gpb_set_depth_zero((mode != 0).into());
    log(format_args!(
        "[nvn] depth mode {}",
        if mode != 0 {
            "near=0 (as D3D / Metal)"
        } else {
            "near=-w (GL)"
        }
    ));
}

/// Pokémon Sword sets neither mode and reads both.
unsafe extern "C" fn origin(d: &Device) -> c_int {
    d.origin
}

unsafe extern "C" fn depth_mode(d: &Device) -> c_int {
    d.depth_mode
}

unsafe extern "C" fn finalize_handle(_: *mut Device, _: u64) {}

/// The switch for an attached graphics debugger, which the host has none of. Super Smash Bros. Ultimate fetches it without a device
/// before it creates one, and calls it without a null check (main+0x37fe92c).
unsafe extern "C" fn debugger_enabled(_: u32) {}

/// The raw report of 614.4 MHz as ns, on the guest's clock as [`timestamp`].
unsafe extern "C" fn report_ns(_: *const Device, counter: *const [u64; 2]) -> u64 {
    // SAFETY: the game's `NVNcounterData`: the counter, then the time.
    pn_sched_gpu_ticks_to_ns(unsafe { (*counter)[1] })
}

unsafe extern "C" fn timestamp(_: *const Device) -> u64 {
    guest_ns()
}

/// A fast clear value is a hint to the Tegra. Tears of the Kingdom registers its depth clear at startup.
unsafe extern "C" fn fast_clear_color(_: *mut Device, _: *const f32, _: c_int) -> u8 {
    1
}

unsafe extern "C" fn fast_clear_depth(_: *mut Device, _: f32) -> u8 {
    1
}

/// The driver's cache for shaders it compiles from intermediate code, which the host never does (The Great Ace Attorney
/// Chronicles sets 10 at startup).
unsafe extern "C" fn intermediate_cache(_: *mut Device, _: c_int) {}

pub(crate) static TABLE: &[PnNvnImpl] = implementations! {
    c"nvnDeviceBuilderSetDefaults" => builder_defaults,
    c"nvnDeviceBuilderSetFlags" => builder_flags,
    c"nvnDeviceInitialize" => initialize,
    c"nvnDeviceFinalize" => finalize,
    c"nvnDeviceGetProcAddress" => proc_address,
    c"nvnDeviceGetInteger" => integer,
    c"nvnDeviceInstallDebugCallback" => debug_callback,
    c"nvnDeviceSetWindowOriginMode" => set_origin,
    c"nvnDeviceSetDepthMode" => set_depth_mode,
    c"nvnDeviceGetWindowOriginMode" => origin,
    c"nvnDeviceGetDepthMode" => depth_mode,
    c"nvnDeviceFinalizeCommandHandle" => finalize_handle,
    c"nvnSetExternalDebuggerEnabledNVX" => debugger_enabled,
    c"nvnDeviceGetTimestampInNanoseconds" => report_ns,
    c"nvnDeviceGetCurrentTimestampInNanoseconds" => timestamp,
    c"nvnDeviceRegisterFastClearColor" => fast_clear_color,
    c"nvnDeviceRegisterFastClearDepth" => fast_clear_depth,
    c"nvnDeviceSetIntermediateShaderCache" => intermediate_cache,
};
