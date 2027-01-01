// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Table test: the typed per-backend defaults equal the call-site expressions they replace
// (engine/gfx/vk_android before the move into the HAL), for every backend and Qualcomm driver age.

use rt_gpu_hal::{
    PN_BACKEND_DEFAULTS_VERSION, PN_QCOM_CHUNK_PASS_DRAWS, PnBackendDefaults,
    PnBackendDefaultsInput, PnDriverProfile,
    PnGpuBackend, VK_DRIVER_ID_ARM_PROPRIETARY, VK_DRIVER_ID_IMAGINATION_PROPRIETARY,
    VK_DRIVER_ID_MESA_PANVK, VK_DRIVER_ID_MESA_RADV, VK_DRIVER_ID_MESA_TURNIP,
    VK_DRIVER_ID_QUALCOMM_PROPRIETARY, VK_DRIVER_ID_SAMSUNG_PROPRIETARY, VK_VENDOR_AMD,
    VK_VENDOR_ARM, VK_VENDOR_IMG, VK_VENDOR_QUALCOMM, VK_VENDOR_SAMSUNG, backend_defaults,
    backend_from_u8, classify_backend, driver_profile, pn_hal_backend_defaults,
    pn_hal_depth_eq, pn_hal_driver_profile, pn_hal_driver_profile_note, qcom_driver_before_512_800,
};

const QCOM_512_676: u32 = 0x802a_4000; // AYN Thor, Adreno 740
const QCOM_512_762: u32 = 0x802f_a029; // Snapdragon 8 Gen 3
const QCOM_512_800: u32 = (512 << 22) | (800 << 12);
const QCOM_512_800_72: u32 = 0x8032_0048; // AYN Odin 3, Adreno 830
const QCOM_512_800_74: u32 = 0x8032_004a; // INFINIX X6878, Adreno 810
const QCOM_512_842_19: u32 = 0x8034_a013; // Samsung SM-S948B, Adreno 840
const QCOM_615_0: u32 = 615 << 22;

/// The defaults as the C call sites computed them from the driver ID before the move.
fn today(
    driver_id: i32,
    driver_version: u32,
    adreno_740: bool,
    adreno_810: bool,
) -> PnBackendDefaults {
    let q = driver_id == VK_DRIVER_ID_QUALCOMM_PROPRIETARY;
    let t = driver_id == VK_DRIVER_ID_MESA_TURNIP;
    let m = driver_id == VK_DRIVER_ID_ARM_PROPRIETARY;
    let p = driver_id == VK_DRIVER_ID_IMAGINATION_PROPRIETARY;
    let pv = driver_id == VK_DRIVER_ID_MESA_PANVK;
    // auto_defaults.rs vka_qcom_old and Arm Mali r49p0+
    let old = q && (driver_version >> 22) == 512 && ((driver_version >> 12) & 0x3ff) < 800;
    let mali_r49 = m && (driver_version >> 22) >= 49;
    PnBackendDefaults {
        version: PN_BACKEND_DEFAULTS_VERSION,
        qcom_old: old,
        subgroup_pin: !old,                       // rt-pso module/subgroups.rs (Qualcomm < 512.800 only)
        subgroup_gs: !t,                          // rt-pso module/subgroups.rs
        shuffle_lds: t,                           // rt-pso module/subgroups.rs
        one_lane_profile: q,                      // rt-pso module/chain.rs one_lane_forced
        gs_fill: q,                               // rt-pso module/chain.rs gs_fill
        quad_shfl: t,                             // rt-pso module/chain.rs quad_shfl
        half_bcast: t,                            // rt-pso module/chain.rs half_bcast
        img_decl: !old,                           // vka_shader.c idecl_views (enabled on Qualcomm >= 512.800)
        prewarm_threads: if old { 0 } else { 4 }, // vka_pso.c pso_prewarm_threads
        prewarm_startup: !old,                    // vka_pso.c startup wait
        push_desc_profile_off: old,               // rt-vk-backend pipeline/layouts.rs
        depth_only_blend: old,                    // rt-vk-backend pipeline/describe.rs
        pso_single_slot: t || m || q,             // rt-vk-backend pipeline/gate.rs (Turnip + MaliStock + QualcommStock)
        cs_warm: t,                               // rt-vk-backend compute_warm.rs
        terrain_normal_centroid: t, // vka_pso.c (PR #164)
        dyn_filter: !old && !m,                   // vka_draw.c (off on MaliStock)
        push_delta: t || q,                       // vka_draw.c push_same
        mesh_prepass_skip: q,                     // vka_draw.c mesh_cut (with !memu)
        d16_depth_split: t,                       // vka_draw.c
        oq_sysmem: t,                             // rt-vk-backend exec/queries.rs mode 1
        desc_lock: old || mali_r49,               // vka_dev.c desc_lock_install
        mesh_through_compute: q,                  // vka_dev.c mesh_qcom
        vin_dyn_off: old,                         // vka_dev.c DM_VK_VIN_DYN
        vin_scaled_cvt: q && old,                 // vka_dev.c DM_VK_VIN_SCALED_CVT
        scaled_formats_missing: q && old,         // auto_defaults.rs DM_VK_VIN_SCALED_CVT rule (probed on Qualcomm >= 512.800)
        turnip_debug_env: t,                      // vka_dev.c TU_DEBUG / IR3_SHADER_DEBUG
        skip_timeline_probe: driver_id == VK_DRIVER_ID_MESA_RADV, // vka_dev.c timelines
        // rt-vk-backend pipeline/compile.rs
        compile_lock: m && (driver_version >> 22) == 49 || driver_id == VK_DRIVER_ID_SAMSUNG_PROPRIETARY,
        present_queue: t, // vka_dev.c, vka_present.c DM_VK_PRESENT_QUEUE
        present_gate_wait_ms: if t { 30 } else { 0 }, // vka_present.c
        zshare_big_color: t,                      // vka_tex.c vkz_max
        fsr3_wave: t,                             // rt-vk-backend diag/host/fsr3.rs
        ds_clear_pass: if t { 1 } else if q && !old { 2 } else { 0 }, // rt-vk-backend exec/clears.rs `outside`
        pso_miss_frame_budget_ms: if old { 6 } else { 0 }, // vka_draw.c: 6 ms on old Qualcomm stock with prewarm off
        classic_rp: false,           // vka_draw.c vka_classic_rp: dynamic rendering unless set
        robust_buffer_access: m,     // vka_dev.c: robustBufferAccess on MaliStock only
        push_desc_force_off: driver_id == VK_DRIVER_ID_MESA_PANVK
            && driver_version != 0
            && (((driver_version >> 22) & 0x3ff) < 26
                || (((driver_version >> 22) & 0x3ff) == 26
                    && ((driver_version >> 12) & 0x3ff) < 99)),
        depth_eq_relax: false,
        chunk_draws_default: 150,
        chunk_pass_default: if m || p || pv || (q && adreno_810) {
            0
        } else if q {
            PN_QCOM_CHUNK_PASS_DRAWS
        } else if driver_id == VK_DRIVER_ID_MESA_TURNIP {
            150
        } else {
            600
        },
        chunk_first_default: if m { 24 } else if p { 16 } else { 0 },
        d16_array_uncompressed: t && adreno_740, // vka_tex.c vka_tex_init
        scratch_depth: m, // vka_tex.c vka_tex_init
        rgba8ui_uncompressed: false, // rt-vk-backend texture/images.rs (Adreno 735 and 750: its own test)
        parts_unsure: driver_id == VK_DRIVER_ID_SAMSUNG_PROPRIETARY, // rt-vk-backend pipeline/prepare.rs
        fill_split: q, // rt-vk-backend lost_fill.rs
        enc_two: false,  // vka_enc.c vka_enc_start
        parts_timed: !t, // rt-vk-backend pipeline/slow_parts.rs
        pool_giveback_thread: t, // vka_mem.c gb_start
        guarded_log2: m, // rt-pso module/chain.rs prepare
        fixed_topology_gs: m, // rt-vk-backend pipeline/make.rs fixed_topology
        precise_pos: m,  // rt-pso module/chain.rs prepare
    }
}

fn hal(
    driver_id: i32,
    _vendor_id: u32,
    driver_version: u32,
    adreno_740: bool,
) -> PnBackendDefaults {
    hal_named(driver_id, driver_version, adreno_740, false)
}

fn hal_named(
    driver_id: i32,
    driver_version: u32,
    adreno_740: bool,
    adreno_810: bool,
) -> PnBackendDefaults {
    // vka_hal.c vka_hal_defaults_init classifies by the driver ID alone (vendor 0): an unknown
    // driver ID is the generic driver whatever the vendor, as the old call sites had it.
    let backend = classify_backend(driver_id, 0, 0);
    backend_defaults(&PnBackendDefaultsInput {
        backend: backend as u8,
        driver_id,
        driver_version,
        adreno_740,
        adreno_810,
        adreno_735_750: false,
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
        for (a740, a810) in [(false, false), (true, false), (false, true)] {
            assert_eq!(
                hal_named(drv, ver, a740, a810),
                today(drv, ver, a740, a810),
                "driver {drv} vendor {vendor:#x} version {ver:#x} a740 {a740} a810 {a810}"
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
        adreno_810: false,
        adreno_735_750: false,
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
    assert_eq!(core::mem::size_of::<PnBackendDefaults>(), 76);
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
        core::mem::offset_of!(PnBackendDefaults, compile_lock),
        34
    );
    assert_eq!(core::mem::offset_of!(PnBackendDefaults, present_queue), 35);
    assert_eq!(
        core::mem::offset_of!(PnBackendDefaults, present_gate_wait_ms),
        36
    );
    assert_eq!(core::mem::offset_of!(PnBackendDefaults, fsr3_wave), 41);
    assert_eq!(core::mem::offset_of!(PnBackendDefaults, ds_clear_pass), 42);
    assert_eq!(core::mem::offset_of!(PnBackendDefaults, guarded_log2), 43);
    assert_eq!(
        core::mem::offset_of!(PnBackendDefaults, pso_miss_frame_budget_ms),
        44
    );
    assert_eq!(
        core::mem::offset_of!(PnBackendDefaults, push_desc_force_off),
        50
    );
    assert_eq!(core::mem::offset_of!(PnBackendDefaults, depth_eq_relax), 51);
    assert_eq!(
        core::mem::offset_of!(PnBackendDefaults, chunk_draws_default),
        52
    );
    assert_eq!(
        core::mem::offset_of!(PnBackendDefaults, chunk_pass_default),
        56
    );
    assert_eq!(core::mem::offset_of!(PnBackendDefaults, chunk_first_default), 60);
    assert_eq!(
        core::mem::offset_of!(PnBackendDefaults, d16_array_uncompressed),
        64
    );
    assert_eq!(core::mem::offset_of!(PnBackendDefaults, precise_pos), 66);
    assert_eq!(core::mem::offset_of!(PnBackendDefaults, scratch_depth), 67);
    assert_eq!(core::mem::offset_of!(PnBackendDefaults, half_bcast), 74);
    assert_eq!(
        core::mem::offset_of!(PnBackendDefaultsInput, adreno_740),
        12
    );
    assert_eq!(
        core::mem::offset_of!(PnBackendDefaultsInput, adreno_810),
        13
    );
    assert_eq!(
        core::mem::offset_of!(PnBackendDefaultsInput, adreno_735_750),
        14
    );
    assert_eq!(
        core::mem::offset_of!(PnBackendDefaults, rgba8ui_uncompressed),
        68
    );
    assert_eq!(core::mem::offset_of!(PnBackendDefaults, parts_unsure), 69);
    assert_eq!(core::mem::offset_of!(PnBackendDefaults, fill_split), 70);
    assert_eq!(core::mem::offset_of!(PnBackendDefaults, enc_two), 71);
    assert_eq!(core::mem::offset_of!(PnBackendDefaults, parts_timed), 72);
    assert_eq!(
        core::mem::offset_of!(PnBackendDefaults, pool_giveback_thread),
        73
    );
}

#[test]
fn rgba8ui_goes_uncompressed_on_turnip_with_an_adreno_735_or_750_only() {
    let plain = |driver_id, adreno_735_750| {
        backend_defaults(&PnBackendDefaultsInput {
            backend: classify_backend(driver_id, 0, 0) as u8,
            driver_id,
            driver_version: 0,
            adreno_740: false,
            adreno_810: false,
            adreno_735_750,
        })
        .rgba8ui_uncompressed
    };
    // the driver IDs of the Vulkan header: 18 Turnip, 8 Qualcomm, 9 Arm
    assert!(plain(18, true));
    assert!(!plain(18, false));
    assert!(!plain(8, true));
    assert!(!plain(9, true));
}

#[test]
fn driver_profiles_by_driver_info() {
    let arm = VK_DRIVER_ID_ARM_PROPRIETARY;
    let panvk = VK_DRIVER_ID_MESA_PANVK;
    // MaliSX2 as Valhall Native's logs show it, and the stock driver
    assert_eq!(
        driver_profile(arm, "v1.r44p1-malisx2.0.7.0.s1ec12dc9ad61"),
        PnDriverProfile::MaliSx2
    );
    assert_eq!(
        driver_profile(arm, "v1.r49p1-03bet0.c0f33d10a97ee2595d667d16b43838fa"),
        PnDriverProfile::None
    );
    // PanVK builds: the Mesa 27.0.0 development build, Mesa 26.3, and the name on another driver
    assert_eq!(
        driver_profile(panvk, "Mesa 27.0.0-devel (git-58f2c55854)"),
        PnDriverProfile::PanVkMesa27Devel
    );
    assert_eq!(
        driver_profile(panvk, "Mesa 26.3.0-devel (git-30dedff8e1)"),
        PnDriverProfile::None
    );
    assert_eq!(
        driver_profile(
            VK_DRIVER_ID_MESA_TURNIP,
            "Mesa 27.0.0-devel (git-2648b2059f)"
        ),
        PnDriverProfile::None
    );
    assert_eq!(driver_profile(arm, ""), PnDriverProfile::None);
    let s = std::ffi::CString::new("v1.r44p1-MaliSX2.0.7.0").unwrap();
    // SAFETY: a valid NUL-terminated string, and null.
    assert_eq!(
        unsafe { pn_hal_driver_profile(arm, s.as_ptr()) },
        PnDriverProfile::MaliSx2 as u8
    );
    assert_eq!(unsafe { pn_hal_driver_profile(arm, core::ptr::null()) }, 0);
}

#[test]
fn driver_profile_notes() {
    let note = |p: u8| {
        let n = pn_hal_driver_profile_note(p);
        // SAFETY: a returned note is a static NUL-terminated string.
        (!n.is_null()).then(|| unsafe { std::ffi::CStr::from_ptr(n) }.to_str().unwrap())
    };
    assert_eq!(note(PnDriverProfile::None as u8), None);
    assert!(
        note(PnDriverProfile::MaliSx2 as u8)
            .unwrap()
            .starts_with("driver profile MaliSX2 (a repackaged Arm driver")
    );
    assert!(
        note(PnDriverProfile::PanVkMesa27Devel as u8)
            .unwrap()
            .contains("crashed in libvulkan_panfrost.so on a Mali-G57")
    );
    assert_eq!(note(3), None);
}

#[test]
fn pso_miss_frame_budget_ms_defaults_only_for_old_qcom_stock() {
    let cases = [
        (VK_DRIVER_ID_QUALCOMM_PROPRIETARY, QCOM_512_676, 0, 6),
        (VK_DRIVER_ID_QUALCOMM_PROPRIETARY, QCOM_512_762, 0, 6),
        (VK_DRIVER_ID_QUALCOMM_PROPRIETARY, QCOM_512_800, 4, 0),
        (VK_DRIVER_ID_QUALCOMM_PROPRIETARY, QCOM_615_0, 4, 0),
        (VK_DRIVER_ID_MESA_TURNIP, 0x0680_2063, 4, 0),
        (VK_DRIVER_ID_ARM_PROPRIETARY, 0x0a00_0000, 4, 0),
        (VK_DRIVER_ID_MESA_PANVK, 0x0686_3063, 4, 0),
        (VK_DRIVER_ID_IMAGINATION_PROPRIETARY, 0, 4, 0),
        (VK_DRIVER_ID_SAMSUNG_PROPRIETARY, 0, 4, 0),
        (0, QCOM_512_676, 4, 0),
    ];
    for (driver_id, driver_version, expected_prewarm, expected_budget) in cases {
        let d = hal(driver_id, 0, driver_version, false);
        assert_eq!(d.prewarm_threads, expected_prewarm, "drv={driver_id} ver={driver_version:#x}");
        assert_eq!(
            d.pso_miss_frame_budget_ms, expected_budget,
            "drv={driver_id} ver={driver_version:#x}"
        );
    }
}

#[test]
fn mali_r49_and_newer_caps_prewarm_threads_to_one() {
    use rt_gpu_hal::mali_driver_at_least_r49;
    let arm = VK_DRIVER_ID_ARM_PROPRIETARY;
    assert!(!mali_driver_at_least_r49(arm, 48 << 22));
    assert!(mali_driver_at_least_r49(arm, 49 << 22));
    assert!(mali_driver_at_least_r49(arm, (49 << 22) | (1 << 12)));
    assert!(mali_driver_at_least_r49(arm, 50 << 22));
    assert!(!mali_driver_at_least_r49(VK_DRIVER_ID_MESA_PANVK, 49 << 22));
    assert_eq!(hal(arm, VK_VENDOR_ARM, 48 << 22, false).prewarm_threads, 4);
    assert!(!hal(arm, VK_VENDOR_ARM, 48 << 22, false).desc_lock);
    assert_eq!(hal(arm, VK_VENDOR_ARM, 49 << 22, false).prewarm_threads, 1);
    assert!(hal(arm, VK_VENDOR_ARM, 49 << 22, false).desc_lock);
    assert_eq!(
        hal(arm, VK_VENDOR_ARM, (49 << 22) | (1 << 12), false).prewarm_threads,
        1
    );
    assert!(hal(arm, VK_VENDOR_ARM, (49 << 22) | (1 << 12), false).desc_lock);
    assert_eq!(hal(arm, VK_VENDOR_ARM, 50 << 22, false).prewarm_threads, 1);
    assert!(hal(arm, VK_VENDOR_ARM, 50 << 22, false).desc_lock);
    assert!(!hal(VK_DRIVER_ID_MESA_PANVK, VK_VENDOR_ARM, 49 << 22, false).desc_lock);
}

#[test]
fn mali_stock_disables_dyn_filter_by_default() {
    assert!(!hal(VK_DRIVER_ID_ARM_PROPRIETARY, VK_VENDOR_ARM, 0x0a00_0000, false).dyn_filter);
    assert!(!hal(VK_DRIVER_ID_ARM_PROPRIETARY, VK_VENDOR_ARM, 49 << 22, false).dyn_filter);
    assert!(hal(VK_DRIVER_ID_MESA_TURNIP, VK_VENDOR_QUALCOMM, 0x0680_2063, false).dyn_filter);
    assert!(hal(VK_DRIVER_ID_MESA_PANVK, VK_VENDOR_ARM, 0x0686_3063, false).dyn_filter);
    assert!(
        !hal(VK_DRIVER_ID_QUALCOMM_PROPRIETARY, VK_VENDOR_QUALCOMM, QCOM_512_676, false).dyn_filter
    );
    assert!(
        hal(VK_DRIVER_ID_QUALCOMM_PROPRIETARY, VK_VENDOR_QUALCOMM, QCOM_512_800, false).dyn_filter
    );
}

#[test]
fn panvk_push_desc_force_off_by_driver_version() {
    let panvk = VK_DRIVER_ID_MESA_PANVK;
    assert!(hal(panvk, VK_VENDOR_ARM, 0x0680_2063, false).push_desc_force_off); // Mesa 26.3.0-devel (26.2.99)
    assert!(!hal(panvk, VK_VENDOR_ARM, 0x0686_3063, false).push_desc_force_off); // Mesa 27.0.0-devel (26.99.99)
    assert!(!hal(panvk, VK_VENDOR_ARM, 27 << 22, false).push_desc_force_off);
    assert!(hal(panvk, VK_VENDOR_ARM, 25 << 22, false).push_desc_force_off);
    assert!(!hal(panvk, VK_VENDOR_ARM, 0, false).push_desc_force_off);
    assert!(hal(panvk, VK_VENDOR_ARM, (26 << 22) | (98 << 12), false).push_desc_force_off);
    assert!(!hal(panvk, VK_VENDOR_ARM, (26 << 22) | (99 << 12), false).push_desc_force_off);
    assert!(
        !hal(VK_DRIVER_ID_MESA_TURNIP, VK_VENDOR_QUALCOMM, 0x0680_2063, false).push_desc_force_off
    );
    assert!(
        !hal(VK_DRIVER_ID_QUALCOMM_PROPRIETARY, VK_VENDOR_QUALCOMM, QCOM_512_676, false)
            .push_desc_force_off
    );
    assert!(
        !hal(VK_DRIVER_ID_ARM_PROPRIETARY, VK_VENDOR_ARM, 0x0680_2063, false).push_desc_force_off
    );
}

#[test]
fn depth_eq_relax_defaults_false_and_resolves_overrides() {
    let mut d = hal(VK_DRIVER_ID_ARM_PROPRIETARY, VK_VENDOR_ARM, 0, false);
    assert!(!d.depth_eq_relax);
    assert!(!hal(VK_DRIVER_ID_MESA_TURNIP, VK_VENDOR_QUALCOMM, 0, false).depth_eq_relax);
    assert!(!hal(VK_DRIVER_ID_MESA_PANVK, VK_VENDOR_ARM, 0, false).depth_eq_relax);

    // SAFETY: local valid pointers and explicit null test.
    unsafe {
        // Mesh cut (eq_relax != 0) always relaxes even when dw != 0 or live_val == 0.
        assert_eq!(pn_hal_depth_eq(1, 1, 0, &d), 4);
        // Depth-writing draws never relax from depth_eq_relax.
        assert_eq!(pn_hal_depth_eq(1, 0, 1, &d), 3);
        // Non-depth-writing draw follows tri-state live_val (-1 = HAL default, 0 = off, 1 = on).
        assert_eq!(pn_hal_depth_eq(0, 0, -1, &d), 3);
        assert_eq!(pn_hal_depth_eq(0, 0, 0, &d), 3);
        assert_eq!(pn_hal_depth_eq(0, 0, 1, &d), 4);
        assert_eq!(pn_hal_depth_eq(0, 0, -1, core::ptr::null()), 3);

        d.depth_eq_relax = true;
        assert_eq!(pn_hal_depth_eq(0, 0, -1, &d), 4);
        assert_eq!(pn_hal_depth_eq(0, 0, 0, &d), 3);
        assert_eq!(pn_hal_depth_eq(0, 0, 1, &d), 4);
        assert_eq!(pn_hal_depth_eq(1, 0, -1, &d), 3);
    }
}

#[test]
fn only_the_adreno_810_keeps_passes_whole_on_qualcomms_driver() {
    let split = |driver_id, version, a810| {
        let d = hal_named(driver_id, version, false, a810);
        assert_eq!(d.chunk_draws_default, 150);
        d.chunk_pass_default
    };
    let q = VK_DRIVER_ID_QUALCOMM_PROPRIETARY;
    for version in [
        QCOM_512_676,
        QCOM_512_762,
        QCOM_512_800,
        QCOM_512_800_72,
        QCOM_512_800_74,
        QCOM_512_842_19,
        QCOM_615_0,
    ] {
        // the 810 on any version; the others on any too, the Adreno 830 with a 512.800 of its own among them
        assert_eq!(split(q, version, true), 0, "{version:#x}");
        assert_eq!(split(q, version, false), PN_QCOM_CHUNK_PASS_DRAWS, "{version:#x}");
    }
    assert_eq!(split(VK_DRIVER_ID_MESA_TURNIP, QCOM_512_800_74, true), 150);
}

/// igawa6#1358: from 320 draws a part on, Turnip draws Breath of the Wild's shrines in tile memory and Link comes out black.
#[test]
fn turnip_splits_a_pass_before_the_part_has_320_draws() {
    for a810 in [false, true] {
        let d = hal_named(VK_DRIVER_ID_MESA_TURNIP, 0x0680_2063, false, a810);
        assert_eq!((d.chunk_draws_default, d.chunk_pass_default), (150, 150));
        assert!(d.chunk_draws_default < 320 && (1..320).contains(&d.chunk_pass_default));
    }
}

#[test]
fn qcom_stock_serializes_background_pso_compiles_without_changing_prewarm() {
    let qcom_old = hal(
        VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        VK_VENDOR_QUALCOMM,
        QCOM_512_676,
        false,
    );
    assert!(qcom_old.pso_single_slot);
    assert_eq!(qcom_old.prewarm_threads, 0);

    let qcom_new = hal(
        VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        VK_VENDOR_QUALCOMM,
        QCOM_512_800,
        false,
    );
    assert!(qcom_new.pso_single_slot);
    assert_eq!(qcom_new.prewarm_threads, 4);

    let qcom_800 = hal(
        VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        VK_VENDOR_QUALCOMM,
        QCOM_512_800_74,
        false,
    );
    assert!(qcom_800.pso_single_slot);
    assert_eq!(qcom_800.prewarm_threads, 4);

    assert!(hal(VK_DRIVER_ID_MESA_TURNIP, VK_VENDOR_QUALCOMM, 0x0680_2063, false).pso_single_slot);
    assert!(hal(VK_DRIVER_ID_ARM_PROPRIETARY, VK_VENDOR_ARM, 0x0a00_0000, false).pso_single_slot);
    assert!(!hal(VK_DRIVER_ID_MESA_PANVK, VK_VENDOR_ARM, 0x0686_3063, false).pso_single_slot);
    assert!(!hal(VK_DRIVER_ID_SAMSUNG_PROPRIETARY, VK_VENDOR_SAMSUNG, 0, false).pso_single_slot);
    assert!(!hal(VK_DRIVER_ID_IMAGINATION_PROPRIETARY, VK_VENDOR_IMG, 0, false).pso_single_slot);
    assert!(!hal(0, 0x1234, 0, false).pso_single_slot);
}

#[test]
fn arms_r49_line_and_samsungs_driver_compile_one_at_a_time() {
    let lock = |id, version| hal(id, 0, version, false).compile_lock;
    let arm = |major: u32, minor: u32| lock(VK_DRIVER_ID_ARM_PROPRIETARY, major << 22 | minor << 12);
    assert!(!arm(48, 1));
    assert!(arm(49, 0) && arm(49, 1));
    assert!(lock(VK_DRIVER_ID_ARM_PROPRIETARY, 0x0c40_1000), "r49p1 as a Mali-G720 reports it");
    assert!(!arm(50, 0));
    for id in [
        VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        VK_DRIVER_ID_MESA_PANVK,
        VK_DRIVER_ID_MESA_TURNIP,
        0,
    ] {
        assert!(!lock(id, 49 << 22 | 1 << 12), "another driver of the same number: {id}");
    }
    assert!(!lock(VK_DRIVER_ID_QUALCOMM_PROPRIETARY, QCOM_512_676));
    assert!(!lock(VK_DRIVER_ID_MESA_PANVK, 27 << 22));
    // any version of Samsung's, and no other driver of its GPUs
    for version in [0, 0x0640_3011, 49 << 22, u32::MAX] {
        assert!(lock(VK_DRIVER_ID_SAMSUNG_PROPRIETARY, version), "{version:#x}");
        for radv in [VK_DRIVER_ID_MESA_RADV, 0] {
            assert!(!hal(radv, VK_VENDOR_SAMSUNG, version, false).compile_lock, "{radv} {version:#x}");
        }
    }
}

#[test]
fn only_samsungs_driver_is_asked_whether_it_keeps_its_parts() {
    let asked = |id, version| hal(id, 0, version, false).parts_unsure;
    // whatever its version: 25.3.3 kept them, 25.3.17 did not
    assert!(asked(VK_DRIVER_ID_SAMSUNG_PROPRIETARY, 0x0640_3003));
    assert!(asked(VK_DRIVER_ID_SAMSUNG_PROPRIETARY, 0x0640_3011));
    for id in [
        VK_DRIVER_ID_MESA_RADV,
        VK_DRIVER_ID_MESA_TURNIP,
        VK_DRIVER_ID_MESA_PANVK,
        VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        VK_DRIVER_ID_ARM_PROPRIETARY,
        VK_DRIVER_ID_IMAGINATION_PROPRIETARY,
        0,
    ] {
        assert!(!asked(id, 0x0640_3011), "{id}");
    }
}

#[test]
fn chunk_defaults_and_qcom_img_decl_by_backend() {
    let q_old = hal(
        VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        VK_VENDOR_QUALCOMM,
        QCOM_512_676,
        false,
    );
    assert!(!q_old.img_decl);
    assert!(q_old.scaled_formats_missing);
    assert_eq!(
        (q_old.chunk_draws_default, q_old.chunk_pass_default),
        (150, PN_QCOM_CHUNK_PASS_DRAWS)
    );

    let q_new = hal(
        VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        VK_VENDOR_QUALCOMM,
        QCOM_512_800,
        false,
    );
    assert!(q_new.img_decl);
    assert!(!q_new.scaled_formats_missing);
    assert_eq!(
        (q_new.chunk_draws_default, q_new.chunk_pass_default),
        (150, PN_QCOM_CHUNK_PASS_DRAWS)
    );

    let q_842 = hal(
        VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        VK_VENDOR_QUALCOMM,
        QCOM_512_842_19,
        false,
    );
    assert!(q_842.img_decl);
    assert!(!q_842.scaled_formats_missing);
    assert_eq!(
        (q_842.chunk_draws_default, q_842.chunk_pass_default),
        (150, PN_QCOM_CHUNK_PASS_DRAWS)
    );

    let mali = hal(VK_DRIVER_ID_ARM_PROPRIETARY, VK_VENDOR_ARM, 49 << 22, false);
    assert_eq!((mali.chunk_draws_default, mali.chunk_pass_default), (150, 0));

    let pvr = hal(VK_DRIVER_ID_IMAGINATION_PROPRIETARY, VK_VENDOR_IMG, 0, false);
    assert_eq!((pvr.chunk_draws_default, pvr.chunk_pass_default), (150, 0));

    let panvk = hal(VK_DRIVER_ID_MESA_PANVK, VK_VENDOR_ARM, 0x0686_3063, false);
    assert_eq!((panvk.chunk_draws_default, panvk.chunk_pass_default), (150, 0));

    let turnip = hal(VK_DRIVER_ID_MESA_TURNIP, VK_VENDOR_QUALCOMM, 0x0680_2063, false);
    assert_eq!((turnip.chunk_draws_default, turnip.chunk_pass_default), (150, 150));

    let generic = hal(0, 0x1234, 0, false);
    assert_eq!((generic.chunk_draws_default, generic.chunk_pass_default), (150, 600));
}

#[test]
fn an_unset_switch_takes_the_default() {
    use rt_gpu_hal::pn_hal_set_or;
    assert_eq!(pn_hal_set_or(-1, 24), 24);
    assert_eq!(pn_hal_set_or(0, 24), 0, "an explicit 0 turns it off");
    assert_eq!(pn_hal_set_or(48, 24), 48);
    assert_eq!(pn_hal_set_or(-1, u32::MAX), i32::MAX);
}

#[test]
fn powervr_disables_occlusion_queries_by_default() {
    use rt_gpu_hal::{oq_off_default, oq_off_default_u8};
    assert!(oq_off_default(PnGpuBackend::PowerVr));
    assert!(oq_off_default_u8(PnGpuBackend::PowerVr as u8));
    for backend in [
        PnGpuBackend::TurnipAdreno,
        PnGpuBackend::QualcommStock,
        PnGpuBackend::MaliStock,
        PnGpuBackend::MaliPanVk,
        PnGpuBackend::XclipseRadv,
        PnGpuBackend::GenericFallback,
    ] {
        assert!(!oq_off_default(backend), "{backend:?} should keep occlusion queries on");
        assert!(!oq_off_default_u8(backend as u8));
    }
    assert!(!oq_off_default_u8(255));
}

#[test]
fn adpf_report_replay_cpu_defaults_on_powervr_only() {
    use rt_gpu_hal::{adpf_report_replay_cpu_default, adpf_report_replay_cpu_default_u8};

    assert!(adpf_report_replay_cpu_default(PnGpuBackend::PowerVr));
    assert!(adpf_report_replay_cpu_default_u8(PnGpuBackend::PowerVr as u8));

    for backend in [
        PnGpuBackend::TurnipAdreno,
        PnGpuBackend::QualcommStock,
        PnGpuBackend::MaliStock,
        PnGpuBackend::MaliPanVk,
        PnGpuBackend::XclipseRadv,
        PnGpuBackend::GenericFallback,
    ] {
        assert!(!adpf_report_replay_cpu_default(backend), "{backend:?}");
        assert!(!adpf_report_replay_cpu_default_u8(backend as u8), "{backend:?}");
    }
    assert!(!adpf_report_replay_cpu_default_u8(u8::MAX));
}
