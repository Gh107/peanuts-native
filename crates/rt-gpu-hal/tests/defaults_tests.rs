// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Table test: the typed per-backend defaults equal the call-site expressions they replace
// (engine/gfx/vk_android before the move into the HAL), for every backend and Qualcomm driver age.

use rt_gpu_hal::{
    backend_defaults, backend_from_u8, classify_backend, pn_hal_backend_defaults,
    qcom_driver_before_512_800, PnBackendDefaults, PnBackendDefaultsInput, PnGpuBackend,
    PN_BACKEND_DEFAULTS_VERSION, VK_DRIVER_ID_ARM_PROPRIETARY,
    VK_DRIVER_ID_IMAGINATION_PROPRIETARY, VK_DRIVER_ID_MESA_PANVK, VK_DRIVER_ID_MESA_RADV,
    VK_DRIVER_ID_MESA_TURNIP, VK_DRIVER_ID_QUALCOMM_PROPRIETARY, VK_DRIVER_ID_SAMSUNG_PROPRIETARY,
    VK_VENDOR_AMD, VK_VENDOR_ARM, VK_VENDOR_IMG, VK_VENDOR_QUALCOMM, VK_VENDOR_SAMSUNG,
};

const QCOM_512_676: u32 = 0x802a_4000; // AYN Thor, Adreno 740
const QCOM_512_762: u32 = 0x802f_a029; // Snapdragon 8 Gen 3
const QCOM_512_800: u32 = (512 << 22) | (800 << 12);
const QCOM_615_0: u32 = 615 << 22;

/// The defaults as the C call sites computed them from the driver ID before the move.
fn today(driver_id: i32, driver_version: u32, adreno_740: bool) -> PnBackendDefaults {
    let q = driver_id == VK_DRIVER_ID_QUALCOMM_PROPRIETARY;
    let t = driver_id == VK_DRIVER_ID_MESA_TURNIP;
    // vka_auto.h vka_qcom_old
    let old = q && (driver_version >> 22) == 512 && ((driver_version >> 12) & 0x3ff) < 800;
    PnBackendDefaults {
        version: PN_BACKEND_DEFAULTS_VERSION,
        qcom_old: old,
        subgroup_pin: !q,                         // vka_shader.c sg_plan
        subgroup_gs: !t,                          // vka_shader.c sg_plan
        shuffle_lds: t,                           // vka_shader.c shuffle_plan
        one_lane_profile: q,                      // vka_shader.c one_lane_env / one_lane_forced
        gs_fill: q,                               // vka_shader.c gs_fill
        quad_shfl: t,                             // vka_shader.c quad_shfl
        img_decl: !q,                             // vka_shader.c idecl_views
        prewarm_threads: if old { 0 } else { 4 }, // vka_pso.c pso_prewarm_threads
        prewarm_startup: !old,                    // vka_pso.c startup wait
        push_desc_profile_off: old,               // vka_pso.c layout_slow
        depth_only_blend: old,                    // vka_pso.c pstate_fill
        pso_single_slot: t,                       // vka_pso.c gate_cap / vkpg_cap_default
        cs_warm: t,                               // vka_pso.c cw_start
        terrain_normal_centroid: t && adreno_740, // vka_pso.c (PR #164)
        dyn_filter: !old,                         // vka_draw.c
        push_delta: t || q,                       // vka_draw.c push_same
        mesh_prepass_skip: q,                     // vka_draw.c mesh_cut (with !memu)
        d16_depth_split: t,                      // vka_draw.c
        oq_sysmem: t,                             // vka_oqsys.h mode 1
        desc_lock: old,                           // vka_dev.c desc_lock_install
        mesh_through_compute: q,                  // vka_dev.c mesh_qcom
        vin_dyn_off: old,                         // vka_dev.c DM_VK_VIN_DYN
        vin_scaled_cvt: q && old,                 // vka_dev.c DM_VK_VIN_SCALED_CVT
        scaled_formats_missing: q,                // vka_auto.h DM_VK_VIN_SCALED_CVT rule
        turnip_debug_env: t,                      // vka_dev.c TU_DEBUG / IR3_SHADER_DEBUG
        skip_timeline_probe: driver_id == VK_DRIVER_ID_MESA_RADV, // vka_dev.c timelines
        present_gate_wait_ms: if t { 30 } else { 0 }, // vka_present.c
        zshare_big_color: t,                      // vka_tex.c vkz_max
        fsr3_wave: t,                             // vka_fsr3.c
    }
}

fn hal(
    driver_id: i32,
    _vendor_id: u32,
    driver_version: u32,
    adreno_740: bool,
) -> PnBackendDefaults {
    // vka_hal.c vka_hal_defaults_init classifies by the driver ID alone (vendor 0): an unknown
    // driver ID is the generic driver whatever the vendor, as the old call sites had it.
    let backend = classify_backend(driver_id, 0, 0);
    backend_defaults(&PnBackendDefaultsInput {
        backend: backend as u8,
        driver_id,
        driver_version,
        adreno_740,
    })
}

#[test]
fn every_backend_equals_the_call_sites_it_replaces() {
    let cases: &[(i32, u32, u32)] = &[
        (VK_DRIVER_ID_MESA_TURNIP, VK_VENDOR_QUALCOMM, 0x0680_2063),
        (
            VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
            VK_VENDOR_QUALCOMM,
            QCOM_512_676,
        ),
        (
            VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
            VK_VENDOR_QUALCOMM,
            QCOM_512_762,
        ),
        (
            VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
            VK_VENDOR_QUALCOMM,
            QCOM_512_800,
        ),
        (
            VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
            VK_VENDOR_QUALCOMM,
            QCOM_615_0,
        ),
        (VK_DRIVER_ID_ARM_PROPRIETARY, VK_VENDOR_ARM, 0x0a00_0000),
        (VK_DRIVER_ID_MESA_PANVK, VK_VENDOR_ARM, 0x0686_3063),
        (VK_DRIVER_ID_SAMSUNG_PROPRIETARY, VK_VENDOR_SAMSUNG, 0),
        (VK_DRIVER_ID_MESA_RADV, VK_VENDOR_AMD, 0),
        (VK_DRIVER_ID_MESA_RADV, 0x1234, 0),
        (VK_DRIVER_ID_IMAGINATION_PROPRIETARY, VK_VENDOR_IMG, 0),
        (0, VK_VENDOR_ARM, 0),
        (0, 0x1234, 0),
        (0, VK_VENDOR_QUALCOMM, QCOM_512_676),
        (VK_DRIVER_ID_MESA_RADV, VK_VENDOR_QUALCOMM, 0),
        (42, VK_VENDOR_QUALCOMM, QCOM_512_676),
    ];
    for &(drv, vendor, ver) in cases {
        for a740 in [false, true] {
            assert_eq!(
                hal(drv, vendor, ver, a740),
                today(drv, ver, a740),
                "driver {drv} vendor {vendor:#x} version {ver:#x} a740 {a740}"
            );
        }
    }
}

#[test]
fn qcom_driver_age_boundaries() {
    assert!(qcom_driver_before_512_800(
        VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        QCOM_512_676
    ));
    assert!(qcom_driver_before_512_800(
        VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        QCOM_512_762
    ));
    assert!(!qcom_driver_before_512_800(
        VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        QCOM_512_800
    ));
    assert!(!qcom_driver_before_512_800(
        VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        QCOM_615_0
    ));
    assert!(!qcom_driver_before_512_800(
        VK_DRIVER_ID_MESA_TURNIP,
        QCOM_512_676
    ));
    // Moved from engine/host/tests/t_android_auto.c (vka_qcom_old).
    let q = VK_DRIVER_ID_QUALCOMM_PROPRIETARY;
    assert!(qcom_driver_before_512_800(
        q,
        (512 << 22) | (676 << 12) | 53
    ));
    assert!(qcom_driver_before_512_800(
        q,
        (512 << 22) | (799 << 12) | 0xfff
    ));
    assert!(qcom_driver_before_512_800(q, 512 << 22));
    assert!(!qcom_driver_before_512_800(
        q,
        (512 << 22) | (863 << 12) | 7
    ));
    assert!(!qcom_driver_before_512_800(q, (512 << 22) | (1023 << 12)));
    for major in [511u32, 513, 842] {
        assert!(!qcom_driver_before_512_800(q, (major << 22) | (676 << 12)));
    }
    assert!(!qcom_driver_before_512_800(
        VK_DRIVER_ID_ARM_PROPRIETARY,
        QCOM_512_676
    ));
    assert!(!qcom_driver_before_512_800(0, QCOM_512_676));
    assert!(!qcom_driver_before_512_800(
        VK_DRIVER_ID_MESA_TURNIP,
        0x0680_2063
    ));
}

#[test]
fn unknown_backend_value_is_generic_fallback() {
    assert_eq!(backend_from_u8(5), PnGpuBackend::GenericFallback);
    assert_eq!(backend_from_u8(200), PnGpuBackend::GenericFallback);
    for b in [
        PnGpuBackend::TurnipAdreno,
        PnGpuBackend::QualcommStock,
        PnGpuBackend::MaliStock,
        PnGpuBackend::MaliPanVk,
        PnGpuBackend::XclipseRadv,
        PnGpuBackend::GenericFallback,
        PnGpuBackend::PowerVr,
    ] {
        assert_eq!(backend_from_u8(b as u8), b);
    }
}

#[test]
fn ffi_fills_and_rejects_null() {
    let input = PnBackendDefaultsInput {
        backend: PnGpuBackend::MaliStock as u8,
        driver_id: VK_DRIVER_ID_ARM_PROPRIETARY,
        driver_version: 0,
        adreno_740: false,
    };
    let mut out = core::mem::MaybeUninit::<PnBackendDefaults>::uninit();
    // SAFETY: valid pointers to a local input and output.
    assert!(unsafe { pn_hal_backend_defaults(&input, out.as_mut_ptr()) });
    // SAFETY: filled by the call above.
    let out = unsafe { out.assume_init() };
    assert_eq!(out, backend_defaults(&input));
    assert_eq!(out.version, PN_BACKEND_DEFAULTS_VERSION);
    // SAFETY: null pointers are rejected before any access.
    assert!(!unsafe { pn_hal_backend_defaults(core::ptr::null(), core::ptr::null_mut()) });
}

#[test]
fn layout_is_stable() {
    assert_eq!(core::mem::size_of::<PnBackendDefaultsInput>(), 16);
    assert_eq!(core::mem::size_of::<PnBackendDefaults>(), 44);
    assert_eq!(
        core::mem::offset_of!(PnBackendDefaults, prewarm_threads),
        12
    );
    assert_eq!(
        core::mem::offset_of!(PnBackendDefaults, scaled_formats_missing),
        31
    );
    assert_eq!(
        core::mem::offset_of!(PnBackendDefaults, skip_timeline_probe),
        33
    );
    assert_eq!(
        core::mem::offset_of!(PnBackendDefaults, present_gate_wait_ms),
        36
    );
    assert_eq!(core::mem::offset_of!(PnBackendDefaults, fsr3_wave), 41);
    assert_eq!(
        core::mem::offset_of!(PnBackendDefaultsInput, adreno_740),
        12
    );
}
