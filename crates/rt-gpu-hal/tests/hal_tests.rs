// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors

use core::ffi::CStr;
use std::path::{Path, PathBuf};
use std::process::Command;

use rt_gpu_hal::{
    backend_name_str, bcn_format_info, decode_surface, evaluate_hal, is_bcn_nvn_format,
    lsfg_defaults_for_backend, mem_strategy_name_str, pn_bcn_decode_surface, pn_bcn_format_info,
    pn_bcn_is_nvn_format, pn_hal_backend_name, pn_hal_classify_backend, pn_hal_evaluate,
    pn_hal_lsfg_defaults, pn_hal_mem_strategy_name, PnBcnFormatInfo, PnBcnTargetFormat,
    PnGpuBackend, PnHalProbeInput, PnHalProfile, PnMemStrategy, PN_QUIRK_HOST_SIGNALED_TIMELINE,
    PN_QUIRK_NO_NATIVE_BCN, PN_QUIRK_NO_NULL_DESCRIPTOR, PN_QUIRK_NO_PLACED_MEMORY,
    PN_QUIRK_PREFER_AFBC_READONLY, PN_QUIRK_SCALED_VERTEX_CVT, PN_QUIRK_SLOW_DYNAMIC_PIPELINE,
    VK_API_1_3, VK_DRIVER_ID_ARM_PROPRIETARY, VK_DRIVER_ID_MESA_PANVK, VK_DRIVER_ID_MESA_RADV,
    VK_DRIVER_ID_MESA_TURNIP, VK_DRIVER_ID_QUALCOMM_PROPRIETARY, VK_DRIVER_ID_SAMSUNG_PROPRIETARY,
    VK_VENDOR_AMD, VK_VENDOR_ARM, VK_VENDOR_QUALCOMM, VK_VENDOR_SAMSUNG,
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
fn backend_classification_and_names_cover_all_five_backends() {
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
    assert_ne!(turnip.quirks & PN_QUIRK_HOST_SIGNALED_TIMELINE, 0);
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
    assert_ne!(mali.quirks & PN_QUIRK_SLOW_DYNAMIC_PIPELINE, 0);
    assert_ne!(mali.quirks & PN_QUIRK_PREFER_AFBC_READONLY, 0);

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
    };
    assert!(unsafe { pn_hal_evaluate(&forced_in, &mut ffi_out) });
    assert!(!unsafe { pn_hal_evaluate(core::ptr::null(), &mut ffi_out) });
    assert!(!unsafe { pn_hal_evaluate(&forced_in, core::ptr::null_mut()) });
    assert_eq!(ffi_out.mem_strategy, PnMemStrategy::ShadowBufferPool);
    assert!(ffi_out.bcn_fallback);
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
fn bcn_decode_covers_bc1_to_bc7_and_ffi() {
    assert!(!is_bcn_nvn_format(0x40));
    assert!(is_bcn_nvn_format(0x41));
    assert!(is_bcn_nvn_format(0x50));
    assert!(!pn_bcn_is_nvn_format(0x51));

    let mut finfo = PnBcnFormatInfo {
        target_format: PnBcnTargetFormat::Rgba8Unorm,
        bytes_per_pixel: 0,
        block_bytes: 0,
        is_srgb: false,
    };
    assert!(unsafe { pn_bcn_format_info(0x45, &mut finfo) });
    assert_eq!(finfo.target_format, PnBcnTargetFormat::Rgba8Srgb);
    assert_eq!(finfo.block_bytes, 8);
    assert!(finfo.is_srgb);
    assert_eq!(
        bcn_format_info(0x4D).unwrap().target_format,
        PnBcnTargetFormat::Rgba8Unorm
    );
    assert_eq!(
        bcn_format_info(0x50).unwrap().target_format,
        PnBcnTargetFormat::Rgba16Sfloat
    );

    // 1. BC1 solid white.
    let bc1_white = [0xFFu8, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0];
    let mut rgba = [0u8; 4 * 4 * 4];
    assert!(decode_surface(0x42, 4, 4, 1, &bc1_white, 8, &mut rgba, 16));
    assert!(rgba.iter().all(|&b| b == 255));

    // 2. BC1 punchthrough alpha.
    let bc1_alpha = [0x00u8, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
    assert!(unsafe {
        pn_bcn_decode_surface(
            0x42,
            4,
            4,
            1,
            bc1_alpha.as_ptr(),
            bc1_alpha.len(),
            8,
            rgba.as_mut_ptr(),
            rgba.len(),
            16,
        )
    });
    assert_eq!(rgba[3], 0);

    // 3. BC2 explicit alpha.
    let mut bc2 = [0u8; 16];
    bc2[0] = 0x5A; // texel 0 alpha=0xA -> 0xAA, texel 1 alpha=0x5 -> 0x55
    bc2[8..12].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
    assert!(decode_surface(0x43, 4, 4, 1, &bc2, 16, &mut rgba, 16));
    assert_eq!(rgba[3], 0xAA);
    assert_eq!(rgba[7], 0x55);

    // 4. BC3 interpolated alpha + color.
    let bc3 = [
        200, 60, 0x08, 0, 0, 0, 0, 0, // alpha: texel0=200, texel1=60
        0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0, // white RGB
    ];
    assert!(decode_surface(0x44, 4, 4, 1, &bc3, 16, &mut rgba, 16));
    assert_eq!(rgba[0], 255);
    assert_eq!(rgba[3], 200);
    assert_eq!(rgba[7], 60);

    // 5. BC4 UNORM & SNORM.
    let bc4 = [200u8, 60, 0x08, 0, 0, 0, 0, 0];
    let mut r8 = [0u8; 16];
    assert!(decode_surface(0x49, 4, 4, 1, &bc4, 8, &mut r8, 4));
    assert_eq!(r8[0], 200);
    assert_eq!(r8[1], 60);

    // 6. BC5 UNORM R+G.
    let bc5 = [
        180u8, 180, 0, 0, 0, 0, 0, 0, 90, 90, 0, 0, 0, 0, 0, 0,
    ];
    let mut rg8 = [0u8; 32];
    assert!(decode_surface(0x4B, 4, 4, 1, &bc5, 16, &mut rg8, 8));
    assert_eq!(rg8[0], 180);
    assert_eq!(rg8[1], 90);

    // 7. BC6H valid alpha = 1.0 (0x3C00).
    let mut bc6 = [0u8; 16];
    bc6[0] = 0x03;
    let mut rgba16 = [0u8; 16 * 8];
    assert!(decode_surface(0x50, 4, 4, 1, &bc6, 16, &mut rgba16, 32));
    assert_eq!(u16::from_le_bytes([rgba16[6], rgba16[7]]), 0x3C00);

    // 8. BC7 mode 6 solid white.
    let mut bc7_solid = [0u8; 16];
    bc7_solid[0] = 0x40;
    for b in &mut bc7_solid[1..10] {
        *b = 0xFF;
    }
    assert!(decode_surface(0x4D, 4, 4, 1, &bc7_solid, 16, &mut rgba, 16));
    assert!(rgba[0] >= 254 && rgba[3] >= 254);

    // Bounds safety check: short buffers must cleanly return false.
    assert!(!decode_surface(0x42, 4, 4, 1, &bc1_white[..4], 8, &mut rgba, 16));
    assert!(!decode_surface(0x42, 4, 4, 1, &bc1_white, 8, &mut rgba[..16], 16));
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
