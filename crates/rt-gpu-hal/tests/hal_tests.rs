// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use core::ffi::CStr;
use std::path::{Path, PathBuf};
use std::process::Command;

use rt_gpu_hal::{
    adapt_init, adapt_step, backend_name_str, bcn_needs_fallback, bcn_nvn_bit,
    evaluate_hal, lsfg_defaults_for_backend,
    mem_strategy_name_str,
    pn_hal_adapt_init, pn_hal_adapt_step, pn_hal_backend_name, pn_hal_bcn_needs_fallback,
    pn_hal_bcn_nvn_bit, pn_hal_classify_backend, pn_hal_evaluate, pn_hal_lsfg_defaults,
    pn_hal_mem_strategy_name, pn_hal_tex_cache_cap_mb, tex_cache_cap_mb, PnAdaptiveAdvice,
    PnAdaptiveSample, PnAdaptiveState,
    PnDeviceTier, PnGpuBackend, PnHalProbeInput, PnHalProfile, PnMemPressure,
    PnMemStrategy, PnThermalLevel, PN_BCN_MASK_ALL, PN_BCN_MASK_NONE,
    PN_QUIRK_HOST_SIGNALED_TIMELINE, PN_QUIRK_NO_D24_S8, PN_QUIRK_NO_IMAGE_ALIASING,
    PN_QUIRK_NO_MIDPASS_SPLIT, PN_QUIRK_NO_NATIVE_BCN, PN_QUIRK_NO_NULL_DESCRIPTOR,
    PN_QUIRK_NO_PLACED_MEMORY, PN_QUIRK_NO_SAMPLER_MINMAX, PN_QUIRK_NO_SPARSE_BINDING,
    PN_QUIRK_PREFER_AFBC_READONLY,
    PN_QUIRK_SCALED_VERTEX_CVT, PN_QUIRK_SLOW_DYNAMIC_PIPELINE, PN_QUIRK_SMALL_PUSH_CONSTANTS,
    VK_API_1_3, VK_DRIVER_ID_ARM_PROPRIETARY, VK_DRIVER_ID_IMAGINATION_PROPRIETARY,
    VK_DRIVER_ID_MESA_PANVK, VK_DRIVER_ID_MESA_RADV, VK_DRIVER_ID_MESA_TURNIP,
    VK_DRIVER_ID_QUALCOMM_PROPRIETARY, VK_DRIVER_ID_SAMSUNG_PROPRIETARY, VK_VENDOR_AMD,
    VK_VENDOR_ARM, VK_VENDOR_IMG, VK_VENDOR_QUALCOMM, VK_VENDOR_SAMSUNG,
};

fn find_cbindgen() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("CBINDGEN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let exe = if cfg!(windows) {
        "cbindgen.exe"
    } else {
        "cbindgen"
    };
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(exe);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    for home_var in ["CARGO_HOME", "USERPROFILE", "HOME"] {
        if let Ok(base) = std::env::var(home_var) {
            let cand = if home_var == "CARGO_HOME" {
                Path::new(&base).join("bin").join(exe)
            } else {
                Path::new(&base).join(".cargo").join("bin").join(exe)
            };
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

#[test]
fn backend_classification_and_names_cover_all_backends() {
    assert_eq!(
        pn_hal_classify_backend(VK_DRIVER_ID_MESA_TURNIP, VK_VENDOR_QUALCOMM, VK_API_1_3),
        PnGpuBackend::TurnipAdreno
    );
    assert_eq!(
        pn_hal_classify_backend(
            VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
            VK_VENDOR_QUALCOMM,
            VK_API_1_3
        ),
        PnGpuBackend::QualcommStock
    );
    assert_eq!(
        pn_hal_classify_backend(VK_DRIVER_ID_ARM_PROPRIETARY, VK_VENDOR_ARM, VK_API_1_3),
        PnGpuBackend::MaliStock
    );
    assert_eq!(
        pn_hal_classify_backend(VK_DRIVER_ID_MESA_PANVK, VK_VENDOR_ARM, VK_API_1_3),
        PnGpuBackend::MaliPanVk
    );
    assert_eq!(
        pn_hal_classify_backend(
            VK_DRIVER_ID_SAMSUNG_PROPRIETARY,
            VK_VENDOR_SAMSUNG,
            VK_API_1_3
        ),
        PnGpuBackend::XclipseRadv
    );
    assert_eq!(
        pn_hal_classify_backend(VK_DRIVER_ID_MESA_RADV, VK_VENDOR_AMD, VK_API_1_3),
        PnGpuBackend::XclipseRadv
    );
    assert_eq!(
        pn_hal_classify_backend(0, VK_VENDOR_ARM, VK_API_1_3),
        PnGpuBackend::MaliStock
    );
    assert_eq!(
        pn_hal_classify_backend(0, VK_VENDOR_QUALCOMM, VK_API_1_3),
        PnGpuBackend::QualcommStock
    );
    assert_eq!(
        pn_hal_classify_backend(0, 0x9999, VK_API_1_3),
        PnGpuBackend::GenericFallback
    );

    for (b, expected) in [
        (PnGpuBackend::TurnipAdreno, "TurnipAdreno"),
        (PnGpuBackend::QualcommStock, "QualcommStock"),
        (PnGpuBackend::MaliStock, "MaliStock"),
        (PnGpuBackend::MaliPanVk, "MaliPanVk"),
        (PnGpuBackend::XclipseRadv, "XclipseRadv"),
        (PnGpuBackend::PowerVr, "PowerVr"),
        (PnGpuBackend::GenericFallback, "GenericFallback"),
    ] {
        assert_eq!(backend_name_str(b), expected);
        let c_str = unsafe { CStr::from_ptr(pn_hal_backend_name(b)) };
        assert_eq!(c_str.to_str().unwrap(), expected);
    }

    for (m, expected) in [
        (PnMemStrategy::PlacedMap, "PlacedMap"),
        (PnMemStrategy::ExportedAlias, "ExportedAlias"),
        (PnMemStrategy::ShadowBufferPool, "ShadowBufferPool"),
    ] {
        assert_eq!(mem_strategy_name_str(m), expected);
        let c_str = unsafe { CStr::from_ptr(pn_hal_mem_strategy_name(m)) };
        assert_eq!(c_str.to_str().unwrap(), expected);
    }
}

#[test]
fn hal_evaluate_quirks_and_lsfg_defaults_per_backend() {
    // Turnip Adreno 740/840 with placed + native BCn + nullDescriptor.
    let turnip_in = PnHalProbeInput {
        driver_id: VK_DRIVER_ID_MESA_TURNIP,
        vendor_id: VK_VENDOR_QUALCOMM,
        has_placed: true,
        has_bcn_native: true,
        has_null_descriptor: true,
        ..Default::default()
    };
    let turnip = evaluate_hal(&turnip_in);
    assert_eq!(turnip.backend, PnGpuBackend::TurnipAdreno);
    assert_eq!(turnip.mem_strategy, PnMemStrategy::PlacedMap);
    assert!(!turnip.bcn_fallback);
    assert_eq!(turnip.lsfg_defaults.recommended_flow_pct, 75);
    assert!(turnip.lsfg_defaults.prefer_async_compute);
    assert!(!turnip.lsfg_defaults.use_dummy_descriptor);
    assert_eq!(turnip.quirks & PN_QUIRK_HOST_SIGNALED_TIMELINE, 0); // reserved
    assert_eq!(turnip.quirks & PN_QUIRK_NO_NULL_DESCRIPTOR, 0);

    // Mali Stock without nullDescriptor or placed memory or native BCn (Issue #3100 class).
    let mali_in = PnHalProbeInput {
        driver_id: VK_DRIVER_ID_ARM_PROPRIETARY,
        vendor_id: VK_VENDOR_ARM,
        api_version: (1 << 22) | (2 << 12),
        has_placed: false,
        has_fd_alias: false,
        has_bcn_native: false,
        has_null_descriptor: false,
        ..Default::default()
    };
    let mali = evaluate_hal(&mali_in);
    assert_eq!(mali.backend, PnGpuBackend::MaliStock);
    assert_eq!(mali.mem_strategy, PnMemStrategy::ShadowBufferPool);
    assert!(mali.bcn_fallback);
    assert_eq!(mali.lsfg_defaults.recommended_flow_pct, 50);
    assert!(mali.lsfg_defaults.use_dummy_descriptor);
    assert_ne!(mali.quirks & PN_QUIRK_NO_NULL_DESCRIPTOR, 0);
    assert_ne!(mali.quirks & PN_QUIRK_NO_NATIVE_BCN, 0);
    assert_ne!(mali.quirks & PN_QUIRK_NO_PLACED_MEMORY, 0);
    assert_eq!(mali.quirks & PN_QUIRK_SLOW_DYNAMIC_PIPELINE, 0); // reserved
    assert_eq!(mali.quirks & PN_QUIRK_PREFER_AFBC_READONLY, 0); // reserved
    assert_ne!(mali.quirks & PN_QUIRK_NO_IMAGE_ALIASING, 0);
    assert_ne!(mali.quirks & PN_QUIRK_NO_MIDPASS_SPLIT, 0);

    // Qualcomm Stock flags scaled vertex conversion and 65% flow.
    let qcom_in = PnHalProbeInput {
        driver_id: VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        vendor_id: VK_VENDOR_QUALCOMM,
        has_placed: false,
        has_fd_alias: true,
        has_bcn_native: true,
        has_null_descriptor: true,
        ..Default::default()
    };
    let qcom = evaluate_hal(&qcom_in);
    assert_eq!(qcom.mem_strategy, PnMemStrategy::ExportedAlias);
    assert_eq!(qcom.lsfg_defaults.recommended_flow_pct, 65);
    assert_ne!(qcom.quirks & PN_QUIRK_SCALED_VERTEX_CVT, 0);
    assert_eq!(qcom.quirks & PN_QUIRK_NO_MIDPASS_SPLIT, 0); // defaults.rs decides

    // Forced overrides + FFI entrypoint.
    let forced_in = PnHalProbeInput {
        driver_id: VK_DRIVER_ID_MESA_TURNIP,
        vendor_id: VK_VENDOR_QUALCOMM,
        has_placed: true,
        has_fd_alias: true,
        has_bcn_native: true,
        has_null_descriptor: true,
        force_shadow: true,
        force_bcn_fallback: true,
        force_no_null_desc: true,
        ..Default::default()
    };
    let mut ffi_out = PnHalProfile {
        backend: PnGpuBackend::GenericFallback,
        mem_strategy: PnMemStrategy::PlacedMap,
        quirks: 0,
        bcn_native: false,
        bcn_fallback: false,
        lsfg_defaults: lsfg_defaults_for_backend(PnGpuBackend::GenericFallback, true, false),
        bcn_native_mask: PN_BCN_MASK_NONE,
        device_tier: PnDeviceTier::MidRange,
        tex_cache_budget_mb: 0,
        staging_budget_mb: 0,
        packer_recommended_workers: 0,
        packer_mem_budget_mb: 0,
        shadow_cached: true,
        dirty_chunk: true,
        gw_rows: true,
        ahb_alias: true,
        mem_lifetime: true,
        upload_mt_bcn: true,
        bcn_astc_transcode: false,
    };
    assert!(unsafe { pn_hal_evaluate(&forced_in, &mut ffi_out) });
    assert!(!unsafe { pn_hal_evaluate(core::ptr::null(), &mut ffi_out) });
    assert!(!unsafe { pn_hal_evaluate(&forced_in, core::ptr::null_mut()) });
    assert_eq!(ffi_out.mem_strategy, PnMemStrategy::ShadowBufferPool);
    assert!(ffi_out.bcn_fallback);
    assert!(!ffi_out.bcn_native);
    assert_eq!(ffi_out.bcn_native_mask, PN_BCN_MASK_NONE);
    assert!(ffi_out.lsfg_defaults.use_dummy_descriptor);
    assert_eq!(
        pn_hal_lsfg_defaults(PnGpuBackend::MaliPanVk, false, false).recommended_flow_pct,
        50
    );
    assert_eq!(
        pn_hal_lsfg_defaults(PnGpuBackend::XclipseRadv, true, false).recommended_flow_pct,
        65
    );
}

#[test]
fn per_format_bcn_mask_scaled_vertex_quirks_and_device_tiers() {
    assert_eq!(bcn_nvn_bit(0x40), 0);
    assert_eq!(pn_hal_bcn_nvn_bit(0x41), 1 << 0);
    assert_eq!(pn_hal_bcn_nvn_bit(0x42), 1 << 0);
    assert_eq!(pn_hal_bcn_nvn_bit(0x45), 1 << 0);
    assert_eq!(pn_hal_bcn_nvn_bit(0x46), 1 << 0);
    assert_eq!(pn_hal_bcn_nvn_bit(0x43), 1 << 1);
    assert_eq!(pn_hal_bcn_nvn_bit(0x47), 1 << 1);
    assert_eq!(pn_hal_bcn_nvn_bit(0x44), 1 << 2);
    assert_eq!(pn_hal_bcn_nvn_bit(0x48), 1 << 2);
    assert_eq!(pn_hal_bcn_nvn_bit(0x49), 1 << 3);
    assert_eq!(pn_hal_bcn_nvn_bit(0x4A), 1 << 3);
    assert_eq!(pn_hal_bcn_nvn_bit(0x4B), 1 << 4);
    assert_eq!(pn_hal_bcn_nvn_bit(0x4C), 1 << 4);
    assert_eq!(pn_hal_bcn_nvn_bit(0x4F), 1 << 5);
    assert_eq!(pn_hal_bcn_nvn_bit(0x50), 1 << 5);
    assert_eq!(pn_hal_bcn_nvn_bit(0x4D), 1 << 6);
    assert_eq!(pn_hal_bcn_nvn_bit(0x4E), 1 << 6);
    assert_eq!(pn_hal_bcn_nvn_bit(0x51), 0);

    // Partial native BCn (BC1..BC3 native, BC4..BC7 fallback).
    let xclipse_partial = PnHalProbeInput {
        driver_id: VK_DRIVER_ID_SAMSUNG_PROPRIETARY,
        vendor_id: VK_VENDOR_SAMSUNG,
        bcn_native_mask: 0x07,
        bcn_mask_probed: true,
        scaled_vertex_probed: true,
        scaled_vertex_missing: 0,
        has_d24_s8: false,
        has_sparse_binding: false,
        max_push_constants_size: 128,
        ram_total_mb: 4096,
        ..Default::default()
    };
    let xp = evaluate_hal(&xclipse_partial);
    assert!(xp.bcn_native);
    assert!(xp.bcn_fallback);
    assert_eq!(xp.bcn_native_mask, 0x07);
    assert_ne!(xp.quirks & PN_QUIRK_NO_NATIVE_BCN, 0);
    assert_ne!(xp.quirks & PN_QUIRK_NO_D24_S8, 0);
    assert_ne!(xp.quirks & PN_QUIRK_SMALL_PUSH_CONSTANTS, 0);
    assert_ne!(xp.quirks & PN_QUIRK_NO_SPARSE_BINDING, 0);
    assert_eq!(xp.quirks & PN_QUIRK_SCALED_VERTEX_CVT, 0);
    assert!(!bcn_needs_fallback(xp.bcn_native_mask, 0x42));
    assert!(!pn_hal_bcn_needs_fallback(xp.bcn_native_mask, 0x48));
    assert!(pn_hal_bcn_needs_fallback(xp.bcn_native_mask, 0x49));
    assert!(pn_hal_bcn_needs_fallback(xp.bcn_native_mask, 0x4D));
    assert!(pn_hal_bcn_needs_fallback(xp.bcn_native_mask, 0x50));
    assert!(!pn_hal_bcn_needs_fallback(xp.bcn_native_mask, 0x25));

    // LowMem tier budgets.
    assert_eq!(xp.device_tier, PnDeviceTier::LowMem);
    assert_eq!(xp.tex_cache_budget_mb, 256);
    assert_eq!(xp.staging_budget_mb, 32);
    assert_eq!(xp.packer_recommended_workers, 1);
    assert_eq!(xp.packer_mem_budget_mb, 768);

    // Probed Qualcomm Stock with 0 missing scaled vertex formats clears PN_QUIRK_SCALED_VERTEX_CVT.
    let qcom_probed_ok = PnHalProbeInput {
        driver_id: VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        vendor_id: VK_VENDOR_QUALCOMM,
        scaled_vertex_probed: true,
        scaled_vertex_missing: 0,
        ram_total_mb: 0, // fallback to 8192 -> MidRange
        ..Default::default()
    };
    let qok = evaluate_hal(&qcom_probed_ok);
    assert_eq!(qok.quirks & PN_QUIRK_SCALED_VERTEX_CVT, 0);
    assert_eq!(qok.bcn_native_mask, PN_BCN_MASK_ALL);
    assert_eq!(qok.device_tier, PnDeviceTier::MidRange);
    assert_eq!(qok.tex_cache_budget_mb, 512);
    assert_eq!(qok.staging_budget_mb, 64);
    assert_eq!(qok.packer_recommended_workers, 2);
    assert_eq!(qok.packer_mem_budget_mb, 1536);

    // Probed device with missing scaled vertex formats and 12 GB RAM -> HighEnd.
    let high_end = PnHalProbeInput {
        driver_id: VK_DRIVER_ID_MESA_TURNIP,
        vendor_id: VK_VENDOR_QUALCOMM,
        scaled_vertex_probed: true,
        scaled_vertex_missing: 2,
        ram_total_mb: 12288,
        ..Default::default()
    };
    let hi = evaluate_hal(&high_end);
    assert_ne!(hi.quirks & PN_QUIRK_SCALED_VERTEX_CVT, 0);
    assert_eq!(hi.device_tier, PnDeviceTier::HighEnd);
    assert_eq!(hi.tex_cache_budget_mb, 1024);
    assert_eq!(hi.staging_budget_mb, 96);
    assert_eq!(hi.packer_recommended_workers, 4);
    assert_eq!(hi.packer_mem_budget_mb, 3072);
}

#[test]
fn xclipse_partial_bcn_without_coarse_feature_and_startup_mem_available_budgeting() {
    // Samsung Xclipse 940 SPAL reports textureCompressionBC=false (has_bcn_native=false),
    // yet format properties report BC1..BC3 native (bcn_native_mask=0x07, bcn_mask_probed=true).
    let xclipse_spal = PnHalProbeInput {
        driver_id: VK_DRIVER_ID_SAMSUNG_PROPRIETARY,
        vendor_id: VK_VENDOR_SAMSUNG,
        has_bcn_native: false,
        bcn_native_mask: 0x07,
        bcn_mask_probed: true,
        ram_total_mb: 12288,
        ram_available_mb: 6400,
        ..Default::default()
    };
    let sp = evaluate_hal(&xclipse_spal);
    assert!(sp.bcn_native);
    assert!(sp.bcn_fallback);
    assert_eq!(sp.bcn_native_mask, 0x07);
    assert!(!bcn_needs_fallback(sp.bcn_native_mask, 0x42)); // BC1 native
    assert!(!bcn_needs_fallback(sp.bcn_native_mask, 0x43)); // BC2 native
    assert!(!bcn_needs_fallback(sp.bcn_native_mask, 0x44)); // BC3 native
    assert!(bcn_needs_fallback(sp.bcn_native_mask, 0x49)); // BC4 sw fallback
    assert!(bcn_needs_fallback(sp.bcn_native_mask, 0x4B)); // BC5 sw fallback
    assert!(bcn_needs_fallback(sp.bcn_native_mask, 0x50)); // BC6H sw fallback
    assert!(bcn_needs_fallback(sp.bcn_native_mask, 0x4D)); // BC7 sw fallback
    assert_eq!(sp.device_tier, PnDeviceTier::HighEnd);
    assert_eq!(sp.tex_cache_budget_mb, 1024);
    assert_eq!(sp.staging_budget_mb, 96);
    assert_eq!(sp.packer_recommended_workers, 4);
    assert_eq!(sp.packer_mem_budget_mb, 3072);

    // 12 GB device launched with only 1.98 GB MemAvailable (2027 MB < 2560 MB):
    // keeps hardware HighEnd tier while clamping startup budgets to MidRange (512 / 64 / 2 / 1536).
    let xiaomi_tight = PnHalProbeInput {
        driver_id: VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        vendor_id: VK_VENDOR_QUALCOMM,
        ram_total_mb: 12288,
        ram_available_mb: 2027,
        ..Default::default()
    };
    let xt = evaluate_hal(&xiaomi_tight);
    assert_eq!(xt.device_tier, PnDeviceTier::HighEnd);
    assert_eq!(xt.tex_cache_budget_mb, 512);
    assert_eq!(xt.staging_budget_mb, 64);
    assert_eq!(xt.packer_recommended_workers, 2);
    assert_eq!(xt.packer_mem_budget_mb, 1536);

    // 12 GB device launched under severe memory pressure (< 1536 MB MemAvailable):
    // keeps hardware HighEnd tier while clamping startup budgets to LowMem (256 / 32 / 1 / 768).
    let severe_press = PnHalProbeInput {
        ram_total_mb: 12288,
        ram_available_mb: 1200,
        ..Default::default()
    };
    let sv = evaluate_hal(&severe_press);
    assert_eq!(sv.device_tier, PnDeviceTier::HighEnd);
    assert_eq!(sv.tex_cache_budget_mb, 256);
    assert_eq!(sv.staging_budget_mb, 32);
    assert_eq!(sv.packer_recommended_workers, 1);
    assert_eq!(sv.packer_mem_budget_mb, 768);

    // 8 GB MidRange device with 1200 MB free clamps down to LowMem startup budgets.
    let mid_press = evaluate_hal(&PnHalProbeInput {
        ram_total_mb: 8192,
        ram_available_mb: 1200,
        ..Default::default()
    });
    assert_eq!(mid_press.device_tier, PnDeviceTier::MidRange);
    assert_eq!(mid_press.tex_cache_budget_mb, 256);
    assert_eq!(mid_press.staging_budget_mb, 32);
    assert_eq!(mid_press.packer_recommended_workers, 1);
    assert_eq!(mid_press.packer_mem_budget_mb, 768);

    // 4 GB LowMem device with 2000 MB free stays LowMem (never scales up to MidRange).
    let low_stay = evaluate_hal(&PnHalProbeInput {
        ram_total_mb: 4096,
        ram_available_mb: 2000,
        ..Default::default()
    });
    assert_eq!(low_stay.device_tier, PnDeviceTier::LowMem);
    assert_eq!(low_stay.tex_cache_budget_mb, 256);
    assert_eq!(low_stay.staging_budget_mb, 32);
    assert_eq!(low_stay.packer_recommended_workers, 1);
    assert_eq!(low_stay.packer_mem_budget_mb, 768);
}

#[test]
fn powervr_and_malistock_image_aliasing_quirks() {
    // Google Pixel 10 (Tensor G5 / PowerVR D-Series DXT-48-1536 MC1)
    let pvr = evaluate_hal(&PnHalProbeInput {
        driver_id: VK_DRIVER_ID_IMAGINATION_PROPRIETARY,
        vendor_id: VK_VENDOR_IMG,
        device_id: 0x7106_1212,
        has_placed: false,
        has_fd_alias: true,
        has_bcn_native: false,
        bcn_native_mask: 0x1f,
        bcn_mask_probed: true,
        has_sampler_minmax: false,
        subgroup_size: 128,
        ram_total_mb: 11544,
        ram_available_mb: 2187,
        ..Default::default()
    });
    assert_eq!(pvr.backend, PnGpuBackend::PowerVr);
    assert_eq!(backend_name_str(pvr.backend), "PowerVr");
    assert_eq!(pvr.mem_strategy, PnMemStrategy::ExportedAlias);
    assert!(pvr.bcn_native);
    assert!(pvr.bcn_fallback);
    assert_eq!(pvr.bcn_native_mask, 0x1f);
    assert_ne!(pvr.quirks & PN_QUIRK_NO_IMAGE_ALIASING, 0);
    assert_ne!(pvr.quirks & PN_QUIRK_NO_SAMPLER_MINMAX, 0);
    assert_ne!(pvr.quirks & PN_QUIRK_NO_MIDPASS_SPLIT, 0);

    // Vendor fallback classifies IMG even when driver_id == 0
    assert_eq!(
        pn_hal_classify_backend(0, VK_VENDOR_IMG, VK_API_1_3),
        PnGpuBackend::PowerVr
    );

    // MaliStock also disables fragile VK_IMAGE_CREATE_ALIAS_BIT aliasing
    let mali = evaluate_hal(&PnHalProbeInput {
        driver_id: VK_DRIVER_ID_ARM_PROPRIETARY,
        vendor_id: VK_VENDOR_ARM,
        has_placed: false,
        has_fd_alias: false,
        has_bcn_native: false,
        bcn_native_mask: 0,
        bcn_mask_probed: true,
        ..Default::default()
    });
    assert_eq!(mali.backend, PnGpuBackend::MaliStock);
    assert_ne!(mali.quirks & PN_QUIRK_NO_IMAGE_ALIASING, 0);
    assert_ne!(mali.quirks & PN_QUIRK_NO_MIDPASS_SPLIT, 0);

    let panvk = evaluate_hal(&PnHalProbeInput {
        driver_id: VK_DRIVER_ID_MESA_PANVK,
        vendor_id: VK_VENDOR_ARM,
        ..Default::default()
    });
    assert_eq!(panvk.backend, PnGpuBackend::MaliPanVk);
    assert_ne!(panvk.quirks & PN_QUIRK_NO_MIDPASS_SPLIT, 0);

    let xclipse = evaluate_hal(&PnHalProbeInput {
        driver_id: VK_DRIVER_ID_SAMSUNG_PROPRIETARY,
        vendor_id: VK_VENDOR_SAMSUNG,
        ..Default::default()
    });
    assert_eq!(xclipse.backend, PnGpuBackend::XclipseRadv);
    assert_eq!(xclipse.quirks & PN_QUIRK_NO_MIDPASS_SPLIT, 0);

    let turnip = evaluate_hal(&PnHalProbeInput {
        driver_id: VK_DRIVER_ID_MESA_TURNIP,
        vendor_id: VK_VENDOR_QUALCOMM,
        ..Default::default()
    });
    assert_eq!(turnip.backend, PnGpuBackend::TurnipAdreno);
    assert_eq!(turnip.quirks & PN_QUIRK_NO_MIDPASS_SPLIT, 0);

    // Qualcomm Stock prefers ExportedAlias when both PlacedMap and fd_alias work (avoids KGSL vkUnmapMemory retention).
    let adreno840 = evaluate_hal(&PnHalProbeInput {
        driver_id: VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        vendor_id: VK_VENDOR_QUALCOMM,
        device_id: 0x4405_0a31,
        has_placed: true,
        has_fd_alias: true,
        has_bcn_native: true,
        has_null_descriptor: true,
        ram_total_mb: 15559,
        ram_available_mb: 9898,
        ..Default::default()
    });
    assert_eq!(adreno840.backend, PnGpuBackend::QualcommStock);
    assert_eq!(adreno840.mem_strategy, PnMemStrategy::ExportedAlias);
    assert_eq!(adreno840.quirks & PN_QUIRK_NO_MIDPASS_SPLIT, 0);

    // Without fd_alias, QualcommStock still uses PlacedMap; Turnip keeps PlacedMap when both exist.
    let qcom_placed_only = evaluate_hal(&PnHalProbeInput {
        driver_id: VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        vendor_id: VK_VENDOR_QUALCOMM,
        has_placed: true,
        has_fd_alias: false,
        ..Default::default()
    });
    assert_eq!(qcom_placed_only.mem_strategy, PnMemStrategy::PlacedMap);

    let turnip_both = evaluate_hal(&PnHalProbeInput {
        driver_id: VK_DRIVER_ID_MESA_TURNIP,
        vendor_id: VK_VENDOR_QUALCOMM,
        has_placed: true,
        has_fd_alias: true,
        ..Default::default()
    });
    assert_eq!(turnip_both.mem_strategy, PnMemStrategy::PlacedMap);
}

#[test]
fn adaptive_tex_cache_cap_by_tier_and_pressure() {
    assert_eq!(tex_cache_cap_mb(PnDeviceTier::LowMem, 256, 3000, false), 512);
    assert_eq!(pn_hal_tex_cache_cap_mb(PnDeviceTier::LowMem, 256, 900, true), 512);

    assert_eq!(tex_cache_cap_mb(PnDeviceTier::MidRange, 512, 3000, false), 768);
    assert_eq!(tex_cache_cap_mb(PnDeviceTier::MidRange, 900, 3000, false), 900);
    assert_eq!(pn_hal_tex_cache_cap_mb(PnDeviceTier::MidRange, 512, 1197, false), 768);
    assert_eq!(pn_hal_tex_cache_cap_mb(PnDeviceTier::MidRange, 512, 1024, false), 768);
    assert_eq!(pn_hal_tex_cache_cap_mb(PnDeviceTier::MidRange, 512, 1023, false), 512);
    assert_eq!(pn_hal_tex_cache_cap_mb(PnDeviceTier::MidRange, 512, 900, false), 512);
    assert_eq!(pn_hal_tex_cache_cap_mb(PnDeviceTier::MidRange, 512, 3000, true), 512);
    assert_eq!(pn_hal_tex_cache_cap_mb(PnDeviceTier::MidRange, 600, 900, true), 600);

    assert_eq!(tex_cache_cap_mb(PnDeviceTier::HighEnd, 1024, 5983, false), 0);
    assert_eq!(tex_cache_cap_mb(PnDeviceTier::HighEnd, 512, 0, false), 0);
    assert_eq!(pn_hal_tex_cache_cap_mb(PnDeviceTier::HighEnd, 1024, 0, false), 0);
    assert_eq!(pn_hal_tex_cache_cap_mb(PnDeviceTier::HighEnd, 1792, 0, false), 0);
    for mem in [700, 1023] {
        assert_eq!(tex_cache_cap_mb(PnDeviceTier::HighEnd, 512, mem, false), 1024);
        assert_eq!(pn_hal_tex_cache_cap_mb(PnDeviceTier::HighEnd, 1024, mem, false), 1024);
        assert_eq!(pn_hal_tex_cache_cap_mb(PnDeviceTier::HighEnd, 1280, mem, false), 1280);
    }
    for mem in [1024, 1300, 1535] {
        assert_eq!(tex_cache_cap_mb(PnDeviceTier::HighEnd, 1024, mem, false), 1536);
        assert_eq!(pn_hal_tex_cache_cap_mb(PnDeviceTier::HighEnd, 1280, mem, false), 1536);
        assert_eq!(pn_hal_tex_cache_cap_mb(PnDeviceTier::HighEnd, 1792, mem, false), 1792);
    }
    for mem in [1536, 2000] {
        assert_eq!(tex_cache_cap_mb(PnDeviceTier::HighEnd, 1024, mem, false), 0);
        assert_eq!(pn_hal_tex_cache_cap_mb(PnDeviceTier::HighEnd, 1792, mem, false), 0);
    }
    for mem in [0, 700, 1023, 1024, 1300, 1535, 1536, 2000] {
        assert_eq!(tex_cache_cap_mb(PnDeviceTier::HighEnd, 512, mem, true), 1024);
        assert_eq!(pn_hal_tex_cache_cap_mb(PnDeviceTier::HighEnd, 1024, mem, true), 1024);
        assert_eq!(pn_hal_tex_cache_cap_mb(PnDeviceTier::HighEnd, 1280, mem, true), 1280);
        assert_eq!(pn_hal_tex_cache_cap_mb(PnDeviceTier::HighEnd, 1792, mem, true), 1792);
    }
    assert_eq!(pn_hal_tex_cache_cap_mb(PnDeviceTier::HighEnd, 1280, 4000, true), 1280);
}

#[test]
fn adaptive_controller_escalation_and_hysteresis() {
    let mut state = adapt_init(80);
    let cool_sample = PnAdaptiveSample {
        temp_c_tenths: 500,
        android_thermal_status: 0,
        avail_ram_mb: 3000,
        total_ram_mb: 8192,
        frame_ms_tenths: 166,
        psi_some_x100: 0,
        psi_full_x100: 0,
        major_faults_per_s: 0,
        target_frame_ms_tenths: 166,
    };
    let adv0 = adapt_step(&mut state, &cool_sample);
    assert_eq!(adv0.thermal_level, PnThermalLevel::Cool);
    assert_eq!(adv0.mem_pressure, PnMemPressure::Normal);
    assert_eq!(adv0.lsfg_flow_pct, 80);
    assert_eq!(adv0.staging_burst_pct, 100);
    assert_eq!(adv0.cache_trim_level, 0);
    assert_eq!(adv0.gpu_floor_cap_pct, 100);
    assert!(!adv0.pause_lsfg);

    // Immediate escalation to Hot (76.0 C) and Tight memory (700 MB <= 768 MB).
    let hot_tight = PnAdaptiveSample {
        temp_c_tenths: 760,
        android_thermal_status: 0,
        avail_ram_mb: 700,
        total_ram_mb: 8192,
        frame_ms_tenths: 200,
        psi_some_x100: 0,
        psi_full_x100: 0,
        major_faults_per_s: 0,
        target_frame_ms_tenths: 166,
    };
    let adv1 = adapt_step(&mut state, &hot_tight);
    assert_eq!(adv1.thermal_level, PnThermalLevel::Hot);
    assert_eq!(adv1.mem_pressure, PnMemPressure::Tight);
    assert_eq!(adv1.lsfg_flow_pct, 80 * 65 / 100);
    assert_eq!(adv1.staging_burst_pct, 50);
    assert_eq!(adv1.cache_trim_level, 1);
    assert_eq!(adv1.gpu_floor_cap_pct, 40);
    assert!(!adv1.pause_lsfg);

    // Immediate escalation to Critical via Android thermal status 4 and Critical RAM (350 MB).
    let crit_sample = PnAdaptiveSample {
        temp_c_tenths: 760,
        android_thermal_status: 4,
        avail_ram_mb: 350,
        total_ram_mb: 8192,
        frame_ms_tenths: 250,
        psi_some_x100: 0,
        psi_full_x100: 0,
        major_faults_per_s: 0,
        target_frame_ms_tenths: 166,
    };
    let adv2 = adapt_step(&mut state, &crit_sample);
    assert_eq!(adv2.thermal_level, PnThermalLevel::Critical);
    assert_eq!(adv2.mem_pressure, PnMemPressure::Critical);
    assert!(adv2.pause_lsfg);
    assert_eq!(adv2.lsfg_flow_pct, 0);
    assert_eq!(adv2.staging_burst_pct, 25);
    assert_eq!(adv2.cache_trim_level, 2);
    assert_eq!(adv2.gpu_floor_cap_pct, 0);

    // Insufficient hysteresis (82.0 C is > 85.0 - 4.0 = 81.0 C; 600 MB < 384 + 327 = 711 MB): no step-down.
    let no_hyst = PnAdaptiveSample {
        temp_c_tenths: 820,
        android_thermal_status: 0,
        avail_ram_mb: 600,
        total_ram_mb: 8192,
        frame_ms_tenths: 166,
        psi_some_x100: 0,
        psi_full_x100: 0,
        major_faults_per_s: 0,
        target_frame_ms_tenths: 166,
    };
    for _ in 0..4 {
        let a = adapt_step(&mut state, &no_hyst);
        assert_eq!(a.thermal_level, PnThermalLevel::Critical);
        assert_eq!(a.mem_pressure, PnMemPressure::Critical);
    }

    // Clear hysteresis (50.0 C, status=0, 2000 MB): 2 ticks hold, 3rd tick steps down 1 level.
    for _ in 0..2 {
        let a = adapt_step(&mut state, &cool_sample);
        assert_eq!(a.thermal_level, PnThermalLevel::Critical);
        assert_eq!(a.mem_pressure, PnMemPressure::Critical);
    }
    let step1 = adapt_step(&mut state, &cool_sample);
    assert_eq!(step1.thermal_level, PnThermalLevel::Hot);
    assert_eq!(step1.mem_pressure, PnMemPressure::Tight);
    assert!(!step1.pause_lsfg);

    // 3 more ticks step down Hot -> Warm and Tight -> Normal.
    for _ in 0..2 {
        let a = adapt_step(&mut state, &cool_sample);
        assert_eq!(a.thermal_level, PnThermalLevel::Hot);
        assert_eq!(a.mem_pressure, PnMemPressure::Tight);
    }
    let step2 = adapt_step(&mut state, &cool_sample);
    assert_eq!(step2.thermal_level, PnThermalLevel::Warm);
    assert_eq!(step2.mem_pressure, PnMemPressure::Normal);
    assert_eq!(step2.lsfg_flow_pct, 80 * 85 / 100);
    assert_eq!(step2.gpu_floor_cap_pct, 75);

    // 3 more ticks step down Warm -> Cool.
    for _ in 0..3 {
        adapt_step(&mut state, &cool_sample);
    }
    assert_eq!(state.thermal_level, PnThermalLevel::Cool);
    assert_eq!(state.mem_pressure, PnMemPressure::Normal);

    // FFI safety and roundtrip.
    let mut ffi_state = PnAdaptiveState {
        thermal_level: PnThermalLevel::Critical,
        mem_pressure: PnMemPressure::Critical,
        base_flow_pct: 0,
        consecutive_cool_ticks: 9,
        consecutive_relief_ticks: 9,
    };
    let mut ffi_adv = PnAdaptiveAdvice {
        thermal_level: PnThermalLevel::Cool,
        mem_pressure: PnMemPressure::Normal,
        lsfg_flow_pct: 0,
        staging_burst_pct: 0,
        cache_trim_level: 0,
        gpu_floor_cap_pct: 0,
        pause_lsfg: false,
    };
    unsafe { pn_hal_adapt_init(&mut ffi_state, 65) };
    assert_eq!(ffi_state.thermal_level, PnThermalLevel::Cool);
    assert_eq!(ffi_state.base_flow_pct, 65);
    assert!(unsafe { pn_hal_adapt_step(&mut ffi_state, &cool_sample, &mut ffi_adv) });
    assert_eq!(ffi_adv.lsfg_flow_pct, 65);
    assert!(!unsafe { pn_hal_adapt_step(core::ptr::null_mut(), &cool_sample, &mut ffi_adv) });
    assert!(!unsafe { pn_hal_adapt_step(&mut ffi_state, core::ptr::null(), &mut ffi_adv) });
    assert!(!unsafe { pn_hal_adapt_step(&mut ffi_state, &cool_sample, core::ptr::null_mut()) });
}

#[test]
fn checked_in_header_matches_cbindgen() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = crate_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("crates/rt-gpu-hal lives two levels below repo root");
    let header_path = repo_root.join("engine").join("include").join("pn_gpu_hal.h");
    assert!(
        header_path.is_file(),
        "missing checked-in header at {}",
        header_path.display()
    );

    let Some(cbindgen_bin) = find_cbindgen() else {
        if std::env::var("CI").is_ok() {
            panic!("cbindgen binary must be installed in CI to verify header parity");
        }
        eprintln!("skipping checked_in_header_matches_cbindgen: cbindgen not found locally");
        return;
    };
    let output = Command::new(cbindgen_bin)
        .arg("--config")
        .arg(crate_dir.join("cbindgen.toml"))
        .arg("--crate")
        .arg("rt-gpu-hal")
        .arg(crate_dir)
        .output()
        .expect("failed to invoke cbindgen");
    assert!(
        output.status.success(),
        "cbindgen failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let generated = String::from_utf8(output.stdout)
        .expect("cbindgen output must be UTF-8")
        .replace("\r\n", "\n");
    let checked_in = std::fs::read_to_string(&header_path).expect("read pn_gpu_hal.h");
    assert!(
        !checked_in.contains('\r'),
        "pn_gpu_hal.h must use LF line endings"
    );
    assert_eq!(
        checked_in, generated,
        "engine/include/pn_gpu_hal.h is out of date; regenerate with cbindgen"
    );
}

#[test]
fn reserved_quirks_are_never_set() {
    use rt_gpu_hal::{PN_QUIRK_FACT_MASK, PN_QUIRK_RESERVED_MASK};
    assert_eq!(PN_QUIRK_RESERVED_MASK & PN_QUIRK_FACT_MASK, 0);
    for driver_id in [
        0,
        VK_DRIVER_ID_MESA_TURNIP,
        VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        VK_DRIVER_ID_ARM_PROPRIETARY,
        VK_DRIVER_ID_MESA_PANVK,
        VK_DRIVER_ID_SAMSUNG_PROPRIETARY,
        VK_DRIVER_ID_MESA_RADV,
        VK_DRIVER_ID_IMAGINATION_PROPRIETARY,
    ] {
        for vendor_id in [
            0,
            VK_VENDOR_QUALCOMM,
            VK_VENDOR_ARM,
            VK_VENDOR_IMG,
            VK_VENDOR_AMD,
        ] {
            for placed in [false, true] {
                let p = evaluate_hal(&PnHalProbeInput {
                    driver_id,
                    vendor_id,
                    has_placed: placed,
                    has_d24_s8: false,
                    has_sampler_minmax: false,
                    has_sparse_binding: false,
                    max_push_constants_size: 128,
                    ..Default::default()
                });
                assert_eq!(
                    p.quirks & PN_QUIRK_RESERVED_MASK,
                    0,
                    "driver {driver_id} vendor {vendor_id:#x}"
                );
            }
        }
    }
}

#[test]
fn early_memory_switches_are_off_by_default_except_mem_lifetime_and_mali_stock_defaults() {
    let drivers = [
        (VK_DRIVER_ID_MESA_TURNIP, VK_VENDOR_QUALCOMM, true),
        (VK_DRIVER_ID_QUALCOMM_PROPRIETARY, VK_VENDOR_QUALCOMM, false),
        (VK_DRIVER_ID_ARM_PROPRIETARY, VK_VENDOR_ARM, false),
        (0, VK_VENDOR_ARM, false),
        (VK_DRIVER_ID_MESA_PANVK, VK_VENDOR_ARM, true),
        (VK_DRIVER_ID_SAMSUNG_PROPRIETARY, VK_VENDOR_SAMSUNG, false),
        (VK_DRIVER_ID_IMAGINATION_PROPRIETARY, VK_VENDOR_IMG, false),
        (0, 0, false),
    ];
    for (driver_id, vendor_id, has_placed) in drivers {
        for force_shadow in [false, true] {
            let p = evaluate_hal(&PnHalProbeInput {
                driver_id,
                vendor_id,
                has_placed,
                force_shadow,
                ..Default::default()
            });
            assert!(!p.shadow_cached, "{:?} force_shadow={force_shadow}", p.backend);
            assert!(!p.dirty_chunk, "{:?} force_shadow={force_shadow}", p.backend);
            assert!(!p.gw_rows, "{:?} force_shadow={force_shadow}", p.backend);
            assert_eq!(
                p.ahb_alias,
                p.backend == PnGpuBackend::MaliStock,
                "{:?} force_shadow={force_shadow}",
                p.backend
            );
            assert!(
                p.mem_lifetime,
                "{:?} force_shadow={force_shadow}",
                p.backend
            );
            assert_eq!(
                p.upload_mt_bcn,
                p.bcn_fallback,
                "{:?} force_shadow={force_shadow}",
                p.backend
            );
        }
    }
}

#[test]
fn upload_mt_bcn_tracks_bcn_fallback_across_backends_and_masks() {
    use rt_gpu_hal::PN_BCN_MASK_ALL;
    let backends = [
        (VK_DRIVER_ID_ARM_PROPRIETARY, VK_VENDOR_ARM, PnGpuBackend::MaliStock),
        (VK_DRIVER_ID_MESA_PANVK, VK_VENDOR_ARM, PnGpuBackend::MaliPanVk),
        (VK_DRIVER_ID_QUALCOMM_PROPRIETARY, VK_VENDOR_QUALCOMM, PnGpuBackend::QualcommStock),
        (VK_DRIVER_ID_MESA_TURNIP, VK_VENDOR_QUALCOMM, PnGpuBackend::TurnipAdreno),
        (VK_DRIVER_ID_IMAGINATION_PROPRIETARY, VK_VENDOR_IMG, PnGpuBackend::PowerVr),
        (VK_DRIVER_ID_SAMSUNG_PROPRIETARY, VK_VENDOR_SAMSUNG, PnGpuBackend::XclipseRadv),
        (0, 0, PnGpuBackend::GenericFallback),
    ];
    for (driver_id, vendor_id, expected_backend) in backends {
        for has_sparse in [false, true] {
            // Unprobed full native BCn -> upload_mt_bcn false
            let native = evaluate_hal(&PnHalProbeInput {
                driver_id,
                vendor_id,
                has_bcn_native: true,
                bcn_mask_probed: false,
                force_bcn_fallback: false,
                has_sparse_binding: has_sparse,
                ..Default::default()
            });
            assert_eq!(native.backend, expected_backend);
            assert!(!native.bcn_fallback);
            assert!(!native.upload_mt_bcn);
            assert_eq!(native.quirks & PN_QUIRK_NO_SPARSE_BINDING != 0, !has_sparse);

            // Unprobed no native BCn -> upload_mt_bcn true
            let sw = evaluate_hal(&PnHalProbeInput {
                driver_id,
                vendor_id,
                has_bcn_native: false,
                bcn_mask_probed: false,
                force_bcn_fallback: false,
                has_sparse_binding: has_sparse,
                ..Default::default()
            });
            assert!(sw.bcn_fallback);
            assert!(sw.upload_mt_bcn);

            // Forced BCn fallback overrides native BCn -> upload_mt_bcn true
            let forced = evaluate_hal(&PnHalProbeInput {
                driver_id,
                vendor_id,
                has_bcn_native: true,
                bcn_mask_probed: true,
                bcn_native_mask: PN_BCN_MASK_ALL,
                force_bcn_fallback: true,
                has_sparse_binding: has_sparse,
                ..Default::default()
            });
            assert!(forced.bcn_fallback);
            assert!(forced.upload_mt_bcn);

            // Probed mask variations: only 0x7F disables upload_mt_bcn
            for mask in [0x00u8, 0x01, 0x0F, 0x3F, 0x7E, PN_BCN_MASK_ALL] {
                let p = evaluate_hal(&PnHalProbeInput {
                    driver_id,
                    vendor_id,
                    bcn_mask_probed: true,
                    bcn_native_mask: mask,
                    force_bcn_fallback: false,
                    has_sparse_binding: has_sparse,
                    ..Default::default()
                });
                let expect_fb = mask != PN_BCN_MASK_ALL;
                assert_eq!(p.bcn_native_mask, mask);
                assert_eq!(p.bcn_fallback, expect_fb, "{expected_backend:?} mask={mask:#x}");
                assert_eq!(p.upload_mt_bcn, expect_fb, "{expected_backend:?} mask={mask:#x}");
            }
        }
    }
}

#[test]
fn occlusion_precise_is_a_reported_fact() {
    use rt_gpu_hal::{PN_QUIRK_FACT_MASK, PN_QUIRK_NO_OCCLUSION_PRECISE};
    assert_ne!(PN_QUIRK_FACT_MASK & PN_QUIRK_NO_OCCLUSION_PRECISE, 0);
    let with = evaluate_hal(&PnHalProbeInput::default());
    assert_eq!(with.quirks & PN_QUIRK_NO_OCCLUSION_PRECISE, 0);
    let without = evaluate_hal(&PnHalProbeInput {
        has_occlusion_query_precise: false,
        ..Default::default()
    });
    assert_ne!(without.quirks & PN_QUIRK_NO_OCCLUSION_PRECISE, 0);
}

#[test]
fn bcn_astc_transcode_follows_bcn_fallback_and_astc_probe() {
    let default_mali = evaluate_hal(&PnHalProbeInput {
        driver_id: VK_DRIVER_ID_ARM_PROPRIETARY,
        vendor_id: VK_VENDOR_ARM,
        has_bcn_native: false,
        ..Default::default()
    });
    assert!(default_mali.bcn_fallback);
    assert!(!default_mali.bcn_astc_transcode);

    let mali_astc = evaluate_hal(&PnHalProbeInput {
        driver_id: VK_DRIVER_ID_ARM_PROPRIETARY,
        vendor_id: VK_VENDOR_ARM,
        has_bcn_native: false,
        has_astc_4x4: true,
        has_astc_block_texel_view: true,
        ..Default::default()
    });
    assert!(mali_astc.bcn_astc_transcode);

    // Path A buffer fallback still enables transcoding without block-texel view support.
    let mali_astc_path_a = evaluate_hal(&PnHalProbeInput {
        driver_id: VK_DRIVER_ID_ARM_PROPRIETARY,
        vendor_id: VK_VENDOR_ARM,
        has_bcn_native: false,
        has_astc_4x4: true,
        has_astc_block_texel_view: false,
        ..Default::default()
    });
    assert!(mali_astc_path_a.bcn_astc_transcode);

    let turnip_astc = evaluate_hal(&PnHalProbeInput {
        driver_id: VK_DRIVER_ID_MESA_TURNIP,
        vendor_id: VK_VENDOR_QUALCOMM,
        has_bcn_native: true,
        has_astc_4x4: true,
        has_astc_block_texel_view: true,
        ..Default::default()
    });
    assert!(!turnip_astc.bcn_fallback);
    assert!(!turnip_astc.bcn_astc_transcode);
}

#[test]
fn mali_texel_atomic_wrap_quirk_only_on_mali_stock() {
    use rt_gpu_hal::hal::PN_QUIRK_MALI_TEXEL_ATOMIC_WRAP;
    use rt_gpu_hal::PN_QUIRK_RESERVED_MASK;

    assert_eq!(PN_QUIRK_RESERVED_MASK & PN_QUIRK_MALI_TEXEL_ATOMIC_WRAP, 0);

    let cases = [
        (VK_DRIVER_ID_ARM_PROPRIETARY, VK_VENDOR_ARM, PnGpuBackend::MaliStock, true),
        (VK_DRIVER_ID_MESA_TURNIP, VK_VENDOR_QUALCOMM, PnGpuBackend::TurnipAdreno, false),
        (VK_DRIVER_ID_QUALCOMM_PROPRIETARY, VK_VENDOR_QUALCOMM, PnGpuBackend::QualcommStock, false),
        (VK_DRIVER_ID_MESA_PANVK, VK_VENDOR_ARM, PnGpuBackend::MaliPanVk, false),
        (VK_DRIVER_ID_SAMSUNG_PROPRIETARY, VK_VENDOR_SAMSUNG, PnGpuBackend::XclipseRadv, false),
        (VK_DRIVER_ID_IMAGINATION_PROPRIETARY, VK_VENDOR_IMG, PnGpuBackend::PowerVr, false),
        (0, 0x9999, PnGpuBackend::GenericFallback, false),
    ];
    for (driver_id, vendor_id, expected_backend, expected_set) in cases {
        let profile = evaluate_hal(&PnHalProbeInput {
            driver_id,
            vendor_id,
            ..Default::default()
        });
        assert_eq!(profile.backend, expected_backend);
        assert_eq!(
            profile.quirks & PN_QUIRK_MALI_TEXEL_ATOMIC_WRAP != 0,
            expected_set,
            "unexpected PN_QUIRK_MALI_TEXEL_ATOMIC_WRAP state for {expected_backend:?}"
        );
    }
}
