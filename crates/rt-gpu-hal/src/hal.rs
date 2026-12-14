// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
// Multi-GPU HAL backend classification, memory strategy selection, quirk bitflags, and LSFG defaults
// refactored from engine/gfx/vk_android/vka_hal.c and vka_readiness.c (igawa6).

use core::ffi::c_char;

/// Vulkan driver IDs matching `VkDriverId`.
pub const VK_DRIVER_ID_MESA_RADV: i32 = 3;
pub const VK_DRIVER_ID_QUALCOMM_PROPRIETARY: i32 = 8;
pub const VK_DRIVER_ID_ARM_PROPRIETARY: i32 = 9;
pub const VK_DRIVER_ID_MESA_TURNIP: i32 = 18;
pub const VK_DRIVER_ID_MESA_PANVK: i32 = 20;
pub const VK_DRIVER_ID_SAMSUNG_PROPRIETARY: i32 = 21;

/// PCI / Vulkan vendor IDs used when driver ID is unknown or zero.
pub const VK_VENDOR_AMD: u32 = 0x1002;
pub const VK_VENDOR_ARM: u32 = 0x13b5;
pub const VK_VENDOR_SAMSUNG: u32 = 0x144d;
pub const VK_VENDOR_QUALCOMM: u32 = 0x5143;

pub const VK_API_1_3: u32 = (1 << 22) | (3 << 12);

/// No driver/hardware quirks flagged.
pub const PN_QUIRK_NONE: u32 = 0;
/// Driver lacks `VK_EXT_robustness2` `nullDescriptor`; LSFG must bind a 1x1 dummy `VkImageView`.
pub const PN_QUIRK_NO_NULL_DESCRIPTOR: u32 = 1 << 0;
/// Driver has high synchronous compile latency when `VkPipelineCache` is absent.
pub const PN_QUIRK_SLOW_DYNAMIC_PIPELINE: u32 = 1 << 1;
/// Driver benefits from host-signaled timeline semaphores (e.g. KGSL emulated timelines).
pub const PN_QUIRK_HOST_SIGNALED_TIMELINE: u32 = 1 << 2;
/// Driver relies on `SHADER_READ_ONLY_OPTIMAL` / scoped barriers for AFBC/UBWC compression.
pub const PN_QUIRK_PREFER_AFBC_READONLY: u32 = 1 << 3;
/// Driver lacks native BC1-BC7 sampled compression and needs software decode fallback.
pub const PN_QUIRK_NO_NATIVE_BCN: u32 = 1 << 4;
/// Driver cannot use `VK_EXT_map_memory_placed` and needs `ExportedAlias` or `ShadowBufferPool`.
pub const PN_QUIRK_NO_PLACED_MEMORY: u32 = 1 << 5;
/// Driver omits `USCALED`/`SSCALED` vertex buffer formats and needs shader conversion.
pub const PN_QUIRK_SCALED_VERTEX_CVT: u32 = 1 << 6;
/// Display / driver reports a 60 Hz panel cap or constrained refresh window.
pub const PN_QUIRK_PANEL_REFRESH_CAP: u32 = 1 << 7;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnGpuBackend {
    TurnipAdreno = 0,
    QualcommStock = 1,
    MaliStock = 2,
    MaliPanVk = 3,
    XclipseRadv = 4,
    GenericFallback = 5,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnMemStrategy {
    PlacedMap = 0,
    ExportedAlias = 1,
    ShadowBufferPool = 2,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnHalProbeInput {
    pub driver_id: i32,
    pub vendor_id: u32,
    pub device_id: u32,
    pub api_version: u32,
    pub has_placed: bool,
    pub has_fd_alias: bool,
    pub has_bcn_native: bool,
    pub has_null_descriptor: bool,
    pub force_shadow: bool,
    pub force_bcn_fallback: bool,
    pub force_no_null_desc: bool,
}

impl Default for PnHalProbeInput {
    fn default() -> Self {
        Self {
            driver_id: 0,
            vendor_id: 0,
            device_id: 0,
            api_version: VK_API_1_3,
            has_placed: false,
            has_fd_alias: false,
            has_bcn_native: true,
            has_null_descriptor: true,
            force_shadow: false,
            force_bcn_fallback: false,
            force_no_null_desc: false,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnLsfgDefaults {
    pub recommended_flow_pct: u32,
    pub recommended_mult: u32,
    pub use_dummy_descriptor: bool,
    pub prefer_async_compute: bool,
    pub prefer_slab_aliasing: bool,
    pub prefer_afbc_readonly_layouts: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnHalProfile {
    pub backend: PnGpuBackend,
    pub mem_strategy: PnMemStrategy,
    pub quirks: u32,
    pub bcn_native: bool,
    pub bcn_fallback: bool,
    pub lsfg_defaults: PnLsfgDefaults,
}

pub fn classify_backend(driver_id: i32, vendor_id: u32, _api_version: u32) -> PnGpuBackend {
    match driver_id {
        VK_DRIVER_ID_MESA_TURNIP => PnGpuBackend::TurnipAdreno,
        VK_DRIVER_ID_QUALCOMM_PROPRIETARY => PnGpuBackend::QualcommStock,
        VK_DRIVER_ID_ARM_PROPRIETARY => PnGpuBackend::MaliStock,
        VK_DRIVER_ID_MESA_PANVK => PnGpuBackend::MaliPanVk,
        VK_DRIVER_ID_SAMSUNG_PROPRIETARY => PnGpuBackend::XclipseRadv,
        VK_DRIVER_ID_MESA_RADV
            if vendor_id == VK_VENDOR_SAMSUNG || vendor_id == VK_VENDOR_AMD =>
        {
            PnGpuBackend::XclipseRadv
        }
        _ => match vendor_id {
            VK_VENDOR_ARM => PnGpuBackend::MaliStock,
            VK_VENDOR_QUALCOMM => PnGpuBackend::QualcommStock,
            _ => PnGpuBackend::GenericFallback,
        },
    }
}

pub fn lsfg_defaults_for_backend(
    backend: PnGpuBackend,
    has_null_descriptor: bool,
    force_no_null_desc: bool,
) -> PnLsfgDefaults {
    let (flow_pct, async_compute) = match backend {
        PnGpuBackend::TurnipAdreno => (75, true),
        PnGpuBackend::QualcommStock => (65, false),
        PnGpuBackend::MaliStock => (50, false),
        PnGpuBackend::MaliPanVk => (50, true),
        PnGpuBackend::XclipseRadv => (65, true),
        PnGpuBackend::GenericFallback => (50, false),
    };
    PnLsfgDefaults {
        recommended_flow_pct: flow_pct,
        recommended_mult: 2,
        use_dummy_descriptor: !has_null_descriptor || force_no_null_desc,
        prefer_async_compute: async_compute,
        prefer_slab_aliasing: true,
        prefer_afbc_readonly_layouts: true,
    }
}

pub fn evaluate_hal(input: &PnHalProbeInput) -> PnHalProfile {
    let backend = classify_backend(input.driver_id, input.vendor_id, input.api_version);
    let mem_strategy = if input.force_shadow {
        PnMemStrategy::ShadowBufferPool
    } else if input.has_placed {
        PnMemStrategy::PlacedMap
    } else if input.has_fd_alias {
        PnMemStrategy::ExportedAlias
    } else {
        PnMemStrategy::ShadowBufferPool
    };

    let bcn_fallback = !input.has_bcn_native || input.force_bcn_fallback;
    let lsfg_defaults = lsfg_defaults_for_backend(
        backend,
        input.has_null_descriptor,
        input.force_no_null_desc,
    );

    let mut quirks = PN_QUIRK_NONE;
    if !input.has_null_descriptor || input.force_no_null_desc {
        quirks |= PN_QUIRK_NO_NULL_DESCRIPTOR;
    }
    if !input.has_bcn_native || input.force_bcn_fallback {
        quirks |= PN_QUIRK_NO_NATIVE_BCN;
    }
    if !input.has_placed {
        quirks |= PN_QUIRK_NO_PLACED_MEMORY;
    }

    match backend {
        PnGpuBackend::TurnipAdreno => {
            quirks |= PN_QUIRK_HOST_SIGNALED_TIMELINE | PN_QUIRK_PREFER_AFBC_READONLY;
        }
        PnGpuBackend::QualcommStock => {
            quirks |= PN_QUIRK_SCALED_VERTEX_CVT
                | PN_QUIRK_SLOW_DYNAMIC_PIPELINE
                | PN_QUIRK_PREFER_AFBC_READONLY;
        }
        PnGpuBackend::MaliStock => {
            quirks |= PN_QUIRK_SLOW_DYNAMIC_PIPELINE | PN_QUIRK_PREFER_AFBC_READONLY;
        }
        PnGpuBackend::MaliPanVk => {
            quirks |= PN_QUIRK_PREFER_AFBC_READONLY;
        }
        PnGpuBackend::XclipseRadv => {
            quirks |= PN_QUIRK_PREFER_AFBC_READONLY;
        }
        PnGpuBackend::GenericFallback => {
            quirks |= PN_QUIRK_SLOW_DYNAMIC_PIPELINE | PN_QUIRK_PREFER_AFBC_READONLY;
        }
    }

    PnHalProfile {
        backend,
        mem_strategy,
        quirks,
        bcn_native: input.has_bcn_native,
        bcn_fallback,
        lsfg_defaults,
    }
}

pub fn backend_name_str(backend: PnGpuBackend) -> &'static str {
    match backend {
        PnGpuBackend::TurnipAdreno => "TurnipAdreno",
        PnGpuBackend::QualcommStock => "QualcommStock",
        PnGpuBackend::MaliStock => "MaliStock",
        PnGpuBackend::MaliPanVk => "MaliPanVk",
        PnGpuBackend::XclipseRadv => "XclipseRadv",
        PnGpuBackend::GenericFallback => "GenericFallback",
    }
}

pub fn mem_strategy_name_str(strategy: PnMemStrategy) -> &'static str {
    match strategy {
        PnMemStrategy::PlacedMap => "PlacedMap",
        PnMemStrategy::ExportedAlias => "ExportedAlias",
        PnMemStrategy::ShadowBufferPool => "ShadowBufferPool",
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_classify_backend(
    driver_id: i32,
    vendor_id: u32,
    api_version: u32,
) -> PnGpuBackend {
    classify_backend(driver_id, vendor_id, api_version)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_lsfg_defaults(
    backend: PnGpuBackend,
    has_null_descriptor: bool,
    force_no_null_desc: bool,
) -> PnLsfgDefaults {
    lsfg_defaults_for_backend(backend, has_null_descriptor, force_no_null_desc)
}

/// Evaluates HAL classification, quirks, memory strategy, and LSFG defaults from `input`.
///
/// # Safety
/// `input` and `out` must be valid, aligned, non-null pointers when returning `true`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_evaluate(
    input: *const PnHalProbeInput,
    out: *mut PnHalProfile,
) -> bool {
    if input.is_null() || out.is_null() {
        return false;
    }
    // SAFETY: Caller guarantees valid aligned pointers for the duration of this call.
    let probe = unsafe { &*input };
    let profile = evaluate_hal(probe);
    // SAFETY: `out` is non-null and writable per contract.
    unsafe { *out = profile };
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_backend_name(backend: PnGpuBackend) -> *const c_char {
    let s: &'static [u8] = match backend {
        PnGpuBackend::TurnipAdreno => b"TurnipAdreno\0",
        PnGpuBackend::QualcommStock => b"QualcommStock\0",
        PnGpuBackend::MaliStock => b"MaliStock\0",
        PnGpuBackend::MaliPanVk => b"MaliPanVk\0",
        PnGpuBackend::XclipseRadv => b"XclipseRadv\0",
        PnGpuBackend::GenericFallback => b"GenericFallback\0",
    };
    s.as_ptr().cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_mem_strategy_name(strategy: PnMemStrategy) -> *const c_char {
    let s: &'static [u8] = match strategy {
        PnMemStrategy::PlacedMap => b"PlacedMap\0",
        PnMemStrategy::ExportedAlias => b"ExportedAlias\0",
        PnMemStrategy::ShadowBufferPool => b"ShadowBufferPool\0",
    };
    s.as_ptr().cast()
}
