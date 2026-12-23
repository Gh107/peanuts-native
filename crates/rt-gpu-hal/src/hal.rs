// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Multi-GPU HAL backend classification, memory strategy selection, quirk bitflags, and LSFG defaults
// refactored from engine/gfx/vk_android/vka_hal.c and vka_readiness.c (igawa6).

use core::ffi::{CStr, c_char};

/// Vulkan driver IDs matching `VkDriverId`.
pub const VK_DRIVER_ID_MESA_RADV: i32 = 3;
pub const VK_DRIVER_ID_IMAGINATION_PROPRIETARY: i32 = 7;
pub const VK_DRIVER_ID_QUALCOMM_PROPRIETARY: i32 = 8;
pub const VK_DRIVER_ID_ARM_PROPRIETARY: i32 = 9;
pub const VK_DRIVER_ID_MESA_TURNIP: i32 = 18;
pub const VK_DRIVER_ID_MESA_PANVK: i32 = 20;
pub const VK_DRIVER_ID_SAMSUNG_PROPRIETARY: i32 = 21;

/// PCI / Vulkan vendor IDs used when driver ID is unknown or zero.
pub const VK_VENDOR_AMD: u32 = 0x1002;
pub const VK_VENDOR_IMG: u32 = 0x1010;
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
/// Driver lacks `VK_FORMAT_D24_UNORM_S8_UINT` depth-stencil attachment support.
pub const PN_QUIRK_NO_D24_S8: u32 = 1 << 8;
/// Driver reports `maxPushConstantsSize` below 256 bytes.
pub const PN_QUIRK_SMALL_PUSH_CONSTANTS: u32 = 1 << 9;
/// Driver lacks `sparseBinding` feature support.
pub const PN_QUIRK_NO_SPARSE_BINDING: u32 = 1 << 10;
/// Driver has fragile `VK_IMAGE_CREATE_ALIAS_BIT` / aliased image memory handling; skip zero-shared & family aliasing.
pub const PN_QUIRK_NO_IMAGE_ALIASING: u32 = 1 << 11;
/// Driver lacks `VK_EXT_sampler_filter_minmax`.
pub const PN_QUIRK_NO_SAMPLER_MINMAX: u32 = 1 << 12;
/// Tile-based GPU where mid-pass render-pass splits with LOAD_OP_LOAD cause costly tile store+reload; default DM_VK_CHUNK_PASS=0 when unset.
pub const PN_QUIRK_NO_MIDPASS_SPLIT: u32 = 1 << 13;
/// Driver lacks `occlusionQueryPrecise`: occlusion queries give only zero / nonzero.
pub const PN_QUIRK_NO_OCCLUSION_PRECISE: u32 = 1 << 14;
/// Proprietary ARM Mali driver wraps `R32ui`/`R32i` storage texel buffer atomic coordinates at 16 bits.
pub const PN_QUIRK_MALI_TEXEL_ATOMIC_WRAP: u32 = 1 << 15;

/// Quirk bits with no reader yet, so `evaluate_hal` never sets them (a bit is set only where
/// code acts on it). Each gets its reader with its phase: `SLOW_DYNAMIC_PIPELINE` with the
/// pipeline strategy (`rt-pso`; intended for Qualcomm and Mali stock, PowerVR, generic),
/// `HOST_SIGNALED_TIMELINE` with the scheduler (Turnip; `vka_dev.c` probes timelines itself
/// today), `PREFER_AFBC_READONLY` with tile-friendly image layouts (`rt-texture`; every backend),
/// `PANEL_REFRESH_CAP` with the pacer. Then the bit leaves this mask.
pub const PN_QUIRK_RESERVED_MASK: u32 = PN_QUIRK_SLOW_DYNAMIC_PIPELINE
    | PN_QUIRK_HOST_SIGNALED_TIMELINE
    | PN_QUIRK_PREFER_AFBC_READONLY
    | PN_QUIRK_PANEL_REFRESH_CAP;
/// Quirk bits that report a probed capability (the `hal:` log line, conformance). Code that
/// depends on the capability reads its own probe; these bits are facts, not switches.
pub const PN_QUIRK_FACT_MASK: u32 = PN_QUIRK_NO_D24_S8
    | PN_QUIRK_SMALL_PUSH_CONSTANTS
    | PN_QUIRK_NO_SPARSE_BINDING
    | PN_QUIRK_NO_SAMPLER_MINMAX
    | PN_QUIRK_SCALED_VERTEX_CVT
    | PN_QUIRK_NO_OCCLUSION_PRECISE;

/// Bitmask covering all 7 BCn format families (bits 0..6 = BC1..BC7).
pub const PN_BCN_MASK_ALL: u8 = 0x7F;
/// Bitmask indicating no native BCn format support.
pub const PN_BCN_MASK_NONE: u8 = 0;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnDeviceTier {
    LowMem = 0,
    MidRange = 1,
    HighEnd = 2,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnGpuBackend {
    TurnipAdreno = 0,
    QualcommStock = 1,
    MaliStock = 2,
    MaliPanVk = 3,
    XclipseRadv = 4,
    GenericFallback = 5,
    PowerVr = 6,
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
    pub bcn_native_mask: u8,
    pub bcn_mask_probed: bool,
    pub scaled_vertex_missing: u8,
    pub scaled_vertex_probed: bool,
    pub has_d24_s8: bool,
    pub has_sampler_minmax: bool,
    pub has_sparse_binding: bool,
    pub max_push_constants_size: u32,
    pub subgroup_size: u32,
    pub ram_total_mb: u32,
    pub ram_available_mb: u32,
    pub has_occlusion_query_precise: bool,
    /// `PN_CAP_OFF_*` bits from `pn_hal_caps_off` (`DM_VK_CAPS_OFF`): capabilities counted as missing.
    pub caps_off: u32,
    /// Native `VK_FORMAT_ASTC_4x4_UNORM_BLOCK` (and sRGB) sampled image support.
    pub has_astc_4x4: bool,
    /// Selects Path B (direct ASTC storage view) vs Path A (buffer fallback) for GPU BCn-to-ASTC
    /// transcoding; Path A still enables `bcn_astc_transcode` when `has_astc_4x4` is `true` and
    /// this field is `false`.
    pub has_astc_block_texel_view: bool,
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
            bcn_native_mask: PN_BCN_MASK_ALL,
            bcn_mask_probed: false,
            scaled_vertex_missing: 0,
            scaled_vertex_probed: false,
            has_d24_s8: true,
            has_sampler_minmax: true,
            has_sparse_binding: true,
            max_push_constants_size: 256,
            subgroup_size: 64,
            ram_total_mb: 8192,
            ram_available_mb: 0,
            has_occlusion_query_precise: true,
            caps_off: 0,
            has_astc_4x4: false,
            has_astc_block_texel_view: false,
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
    pub bcn_native_mask: u8,
    pub device_tier: PnDeviceTier,
    pub tex_cache_budget_mb: u32,
    pub staging_budget_mb: u32,
    pub packer_recommended_workers: u32,
    pub packer_mem_budget_mb: u32,
    /// ShadowBufferPool: prefer a host-cached memory type for new slabs, flushing CPU writes and
    /// invalidating before CPU reads where that type is not coherent. Off on every backend until a
    /// device A/B turns it on per backend; `DM_VK_SHADOW_CACHED` overrides it at run time.
    pub shadow_cached: bool,
    /// Dirty-page checks skip ranges and 64-page chunks by their newest generation instead of
    /// reading every page (same answers). Off on every backend until a device A/B turns it on;
    /// `DM_DIRTY_CHUNK` overrides it at run time.
    pub dirty_chunk: bool,
    /// A done GPU write into a buffer texture's storage re-uploads only the rows it and the
    /// pending writes cover. Off on every backend until a device A/B turns it on;
    /// `DM_VK_GW_ROWS` overrides it at run time.
    pub gw_rows: bool,
    /// Guest memory pools as AHardwareBuffers imported as buffer memory and mapped over the guest
    /// range, on a driver without placed maps or an exportable fd, when the startup probe passes. On
    /// for `MaliStock` (measured on the Mali-G57: conformance unchanged, replay CPU time halved, no
    /// shadow copies), off elsewhere; `DM_VK_AHB_ALIAS` overrides it.
    pub ahb_alias: bool,
    /// `crates/rt-memory`'s lifetime table decides with the texture cache: images retire no earlier
    /// than its fence, and a view of an image it released is not handed out (the class of a Mali
    /// driver crash in `vkUpdateDescriptorSets`). On for `MaliStock` (measured on the Mali-G57: no
    /// difference to the cache's own decisions over six runs, frame rate unchanged), off elsewhere;
    /// `DM_VK_MEM_LIFETIME` overrides it.
    pub mem_lifetime: bool,
    /// The texture upload's helper threads also deswizzle and decode big BCn textures the GPU
    /// cannot sample. On whenever `bcn_fallback` is true (`effective_bcn_mask != 0x7F`, covering
    /// MaliStock, PowerVR, Xclipse, or any driver without full native BCn support), off when all
    /// BCn formats are native; `DM_VK_UPLOAD_MT_BCN` overrides it.
    pub upload_mt_bcn: bool,
    /// Transcode eligible BCn textures to ASTC 4x4 on the GPU when native BCn support is missing
    /// and the device supports native ASTC 4x4 sampling.
    pub bcn_astc_transcode: bool,
}

pub fn classify_backend(driver_id: i32, vendor_id: u32, _api_version: u32) -> PnGpuBackend {
    match driver_id {
        VK_DRIVER_ID_MESA_TURNIP => PnGpuBackend::TurnipAdreno,
        VK_DRIVER_ID_IMAGINATION_PROPRIETARY => PnGpuBackend::PowerVr,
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
            VK_VENDOR_IMG => PnGpuBackend::PowerVr,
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
        PnGpuBackend::PowerVr => (50, false),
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

pub const fn bcn_nvn_bit(nvn_format: i32) -> u8 {
    match nvn_format {
        0x41 | 0x42 | 0x45 | 0x46 => 1 << 0,
        0x43 | 0x47 => 1 << 1,
        0x44 | 0x48 => 1 << 2,
        0x49 | 0x4A => 1 << 3,
        0x4B | 0x4C => 1 << 4,
        0x4F | 0x50 => 1 << 5,
        0x4D | 0x4E => 1 << 6,
        _ => 0,
    }
}

pub const fn bcn_needs_fallback(effective_mask: u8, nvn_format: i32) -> bool {
    let bit = bcn_nvn_bit(nvn_format);
    bit != 0 && (effective_mask & bit) == 0
}

pub const fn tex_cache_cap_mb(
    device_tier: PnDeviceTier,
    tex_cache_budget_mb: u32,
    mem_avail_mb: u32,
    pressed: bool,
) -> u32 {
    match device_tier {
        PnDeviceTier::LowMem => 512,
        PnDeviceTier::MidRange => {
            let tight = pressed || (mem_avail_mb > 0 && mem_avail_mb < 1024);
            if tight {
                if tex_cache_budget_mb > 512 && tex_cache_budget_mb < 640 {
                    tex_cache_budget_mb
                } else {
                    512
                }
            } else if tex_cache_budget_mb > 768 {
                tex_cache_budget_mb
            } else {
                768
            }
        }
        PnDeviceTier::HighEnd => {
            let tight = pressed || (mem_avail_mb > 0 && mem_avail_mb < 1536);
            if tight {
                if tex_cache_budget_mb > 1024 {
                    tex_cache_budget_mb
                } else {
                    1024
                }
            } else {
                0
            }
        }
    }
}

pub fn evaluate_hal(input: &PnHalProbeInput) -> PnHalProfile {
    let backend = classify_backend(input.driver_id, input.vendor_id, input.api_version);
    // Qualcomm Stock drivers (Adreno 840 0x8034a02c) can retain internal file mappings across
    // vkUnmapMemory on PlacedMap allocations; prefer DMA-BUF ExportedAlias when both work.
    let prefer_fd_alias = backend == PnGpuBackend::QualcommStock && input.has_fd_alias;
    let mem_strategy = if input.force_shadow {
        PnMemStrategy::ShadowBufferPool
    } else if prefer_fd_alias {
        PnMemStrategy::ExportedAlias
    } else if input.has_placed {
        PnMemStrategy::PlacedMap
    } else if input.has_fd_alias {
        PnMemStrategy::ExportedAlias
    } else {
        PnMemStrategy::ShadowBufferPool
    };

    let effective_bcn_mask = if input.force_bcn_fallback {
        PN_BCN_MASK_NONE
    } else if input.bcn_mask_probed {
        input.bcn_native_mask & PN_BCN_MASK_ALL
    } else if input.has_bcn_native {
        PN_BCN_MASK_ALL
    } else {
        PN_BCN_MASK_NONE
    };
    let bcn_native = effective_bcn_mask != 0;
    let bcn_fallback = effective_bcn_mask != PN_BCN_MASK_ALL;

    let has_null_descriptor =
        input.has_null_descriptor && input.caps_off & crate::caps_off::PN_CAP_OFF_NULL_DESC == 0;
    let lsfg_defaults =
        lsfg_defaults_for_backend(backend, has_null_descriptor, input.force_no_null_desc);

    let mut quirks = PN_QUIRK_NONE;
    if input.caps_off & crate::caps_off::PN_CAP_OFF_IMAGE_ALIAS != 0 {
        quirks |= PN_QUIRK_NO_IMAGE_ALIASING;
    }
    if !has_null_descriptor || input.force_no_null_desc {
        quirks |= PN_QUIRK_NO_NULL_DESCRIPTOR;
    }
    if effective_bcn_mask != PN_BCN_MASK_ALL {
        quirks |= PN_QUIRK_NO_NATIVE_BCN;
    }
    if !input.has_placed {
        quirks |= PN_QUIRK_NO_PLACED_MEMORY;
    }
    if !input.has_d24_s8 {
        quirks |= PN_QUIRK_NO_D24_S8;
    }
    if input.max_push_constants_size > 0 && input.max_push_constants_size < 256 {
        quirks |= PN_QUIRK_SMALL_PUSH_CONSTANTS;
    }
    if !input.has_sparse_binding {
        quirks |= PN_QUIRK_NO_SPARSE_BINDING;
    }
    if !input.has_sampler_minmax {
        quirks |= PN_QUIRK_NO_SAMPLER_MINMAX;
    }
    if !input.has_occlusion_query_precise {
        quirks |= PN_QUIRK_NO_OCCLUSION_PRECISE;
    }

    match backend {
        PnGpuBackend::TurnipAdreno => {
            quirks |= PN_QUIRK_HOST_SIGNALED_TIMELINE | PN_QUIRK_PREFER_AFBC_READONLY;
        }
        PnGpuBackend::QualcommStock => {
            // (splits inside a pass: `chunk_pass_default`, which knows the Adreno 810 by its name)
            quirks |= PN_QUIRK_SLOW_DYNAMIC_PIPELINE | PN_QUIRK_PREFER_AFBC_READONLY;
            if !input.scaled_vertex_probed {
                quirks |= PN_QUIRK_SCALED_VERTEX_CVT;
            }
        }
        PnGpuBackend::MaliStock => {
            quirks |= PN_QUIRK_SLOW_DYNAMIC_PIPELINE
                | PN_QUIRK_PREFER_AFBC_READONLY
                | PN_QUIRK_NO_IMAGE_ALIASING
                | PN_QUIRK_NO_MIDPASS_SPLIT
                | PN_QUIRK_MALI_TEXEL_ATOMIC_WRAP;
        }
        PnGpuBackend::MaliPanVk => {
            quirks |= PN_QUIRK_PREFER_AFBC_READONLY | PN_QUIRK_NO_MIDPASS_SPLIT;
        }
        PnGpuBackend::XclipseRadv => {
            quirks |= PN_QUIRK_PREFER_AFBC_READONLY;
        }
        PnGpuBackend::PowerVr => {
            quirks |= PN_QUIRK_SLOW_DYNAMIC_PIPELINE
                | PN_QUIRK_PREFER_AFBC_READONLY
                | PN_QUIRK_NO_IMAGE_ALIASING
                | PN_QUIRK_NO_MIDPASS_SPLIT;
        }
        PnGpuBackend::GenericFallback => {
            quirks |= PN_QUIRK_SLOW_DYNAMIC_PIPELINE | PN_QUIRK_PREFER_AFBC_READONLY;
        }
    }

    if input.scaled_vertex_probed && input.scaled_vertex_missing > 0 {
        quirks |= PN_QUIRK_SCALED_VERTEX_CVT;
    }
    quirks &= !PN_QUIRK_RESERVED_MASK;

    let ram_mb = if input.ram_total_mb == 0 {
        8192
    } else {
        input.ram_total_mb
    };
    let device_tier = if ram_mb <= 4096 {
        PnDeviceTier::LowMem
    } else if ram_mb <= 8192 {
        PnDeviceTier::MidRange
    } else {
        PnDeviceTier::HighEnd
    };
    // Clamp startup cache/staging/worker budgets downward when MemAvailable is tight
    // (e.g. 12 GB device launched with <2.5 GB free) while preserving hardware device_tier.
    let budget_tier = if input.ram_available_mb > 0 && input.ram_available_mb < 1536 {
        PnDeviceTier::LowMem
    } else if input.ram_available_mb > 0
        && input.ram_available_mb < 2560
        && device_tier == PnDeviceTier::HighEnd
    {
        PnDeviceTier::MidRange
    } else {
        device_tier
    };
    let (
        tex_cache_budget_mb,
        staging_budget_mb,
        packer_recommended_workers,
        packer_mem_budget_mb,
    ) = match budget_tier {
        PnDeviceTier::LowMem => (256, 32, 1, 768),
        PnDeviceTier::MidRange => (512, 64, 2, 1536),
        PnDeviceTier::HighEnd => (1024, 96, 4, 3072),
    };

    PnHalProfile {
        backend,
        mem_strategy,
        quirks,
        bcn_native,
        bcn_fallback,
        lsfg_defaults,
        bcn_native_mask: effective_bcn_mask,
        device_tier,
        tex_cache_budget_mb,
        staging_budget_mb,
        packer_recommended_workers,
        packer_mem_budget_mb,
        shadow_cached: false,
        dirty_chunk: false,
        gw_rows: false,
        ahb_alias: backend == PnGpuBackend::MaliStock,
        mem_lifetime: true,
        upload_mt_bcn: bcn_fallback,
        bcn_astc_transcode: bcn_fallback && input.has_astc_4x4,
    }
}

fn backend_name(backend: PnGpuBackend) -> &'static CStr {
    match backend {
        PnGpuBackend::TurnipAdreno => c"TurnipAdreno",
        PnGpuBackend::QualcommStock => c"QualcommStock",
        PnGpuBackend::MaliStock => c"MaliStock",
        PnGpuBackend::MaliPanVk => c"MaliPanVk",
        PnGpuBackend::XclipseRadv => c"XclipseRadv",
        PnGpuBackend::PowerVr => c"PowerVr",
        PnGpuBackend::GenericFallback => c"GenericFallback",
    }
}

pub fn backend_name_str(backend: PnGpuBackend) -> &'static str {
    backend_name(backend).to_str().expect("ASCII backend name")
}

fn mem_strategy_name(strategy: PnMemStrategy) -> &'static CStr {
    match strategy {
        PnMemStrategy::PlacedMap => c"PlacedMap",
        PnMemStrategy::ExportedAlias => c"ExportedAlias",
        PnMemStrategy::ShadowBufferPool => c"ShadowBufferPool",
    }
}

pub fn mem_strategy_name_str(strategy: PnMemStrategy) -> &'static str {
    mem_strategy_name(strategy)
        .to_str()
        .expect("ASCII memory strategy name")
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
    backend_name(backend).as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_mem_strategy_name(strategy: PnMemStrategy) -> *const c_char {
    mem_strategy_name(strategy).as_ptr()
}

/// How BCn textures are sampled, for the log: `software-forced` (`DM_VK_FORCE_BCN_FALLBACK`), `software` (no format
/// native), `native` (every one) or `partial`.
pub fn bcn_mode_name(forced: bool, native_mask: u8) -> &'static CStr {
    match (forced, native_mask & PN_BCN_MASK_ALL) {
        (true, _) => c"software-forced",
        (false, PN_BCN_MASK_NONE) => c"software",
        (false, PN_BCN_MASK_ALL) => c"native",
        _ => c"partial",
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_bcn_mode_name(forced: bool, native_mask: u8) -> *const c_char {
    bcn_mode_name(forced, native_mask).as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_bcn_nvn_bit(nvn_format: i32) -> u8 {
    bcn_nvn_bit(nvn_format)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_bcn_needs_fallback(effective_mask: u8, nvn_format: i32) -> bool {
    bcn_needs_fallback(effective_mask, nvn_format)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_tex_cache_cap_mb(
    device_tier: PnDeviceTier,
    tex_cache_budget_mb: u32,
    mem_avail_mb: u32,
    pressed: bool,
) -> u32 {
    tex_cache_cap_mb(device_tier, tex_cache_budget_mb, mem_avail_mb, pressed)
}
