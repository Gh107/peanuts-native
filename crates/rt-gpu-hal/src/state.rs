// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Process-wide HAL profile state, capability evaluation, and query accessors migrated from
//! `engine/gfx/vk_android/vka_hal.c`.

use crate::bcn::bcn_needs_fallback;
use crate::hal::{
    PN_BCN_MASK_ALL, PN_BCN_MASK_NONE, PN_QUIRK_NONE, PnDeviceTier, PnGpuBackend, PnHalProbeInput,
    PnMemStrategy, evaluate_hal, pn_hal_backend_name, pn_hal_mem_strategy_name, tex_cache_cap_mb,
};
use crate::live::{pn_hal_live_reset, pn_hal_live_set_defaults};
use core::ffi::{c_char, c_int};
use core::sync::atomic::{AtomicI32, AtomicPtr, AtomicU8, AtomicU32, Ordering::*};
use std::sync::Mutex;

/// C-ABI `vka_hal_info_t` (`engine/gfx/vk_android/vka_hal.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct VkaHalInfo {
    pub backend: c_int,
    pub mem_strategy: c_int,
    pub quirks: u32,
    pub bcn_native: c_int,
    pub bcn_fallback: c_int,
    pub recommended_flow_pct: u32,
    pub recommended_mult: u32,
    pub use_dummy_descriptor: c_int,
    pub prefer_async_compute: c_int,
    pub prefer_slab_aliasing: c_int,
    pub prefer_afbc_readonly_layouts: c_int,
    pub inited: c_int,
    pub bcn_native_mask: u8,
    pub device_tier: u8,
    pub tex_cache_budget_mb: u32,
    pub staging_budget_mb: u32,
    pub packer_recommended_workers: u32,
    pub packer_mem_budget_mb: u32,
    pub shadow_cached: c_int,
    pub dirty_chunk: c_int,
    pub gw_rows: c_int,
    pub ahb_alias: c_int,
    pub mem_lifetime: c_int,
    pub upload_mt_bcn: c_int,
}

const _: () = {
    assert!(core::mem::size_of::<VkaHalInfo>() == 92);
    assert!(core::mem::offset_of!(VkaHalInfo, inited) == 44);
    assert!(core::mem::offset_of!(VkaHalInfo, bcn_native_mask) == 48);
    assert!(core::mem::offset_of!(VkaHalInfo, device_tier) == 49);
    assert!(core::mem::offset_of!(VkaHalInfo, tex_cache_budget_mb) == 52);
    assert!(core::mem::offset_of!(VkaHalInfo, shadow_cached) == 68);
    assert!(core::mem::offset_of!(VkaHalInfo, upload_mt_bcn) == 88);
};

/// C-ABI `vka_hal_caps_in_t` (`engine/gfx/vk_android/vka_hal.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct VkaHalCapsIn {
    pub driver_id: c_int,
    pub vendor_id: u32,
    pub device_id: u32,
    pub api_version: u32,
    pub placed: c_int,
    pub fd_alias: c_int,
    pub bcn_native: c_int,
    pub bcn_native_mask: u8,
    pub bcn_mask_probed: c_int,
    pub scaled_vertex_missing: u8,
    pub scaled_vertex_probed: c_int,
    pub has_d24_s8: c_int,
    pub has_sampler_minmax: c_int,
    pub has_sparse_binding: c_int,
    pub max_push_constants_size: u32,
    pub subgroup_size: u32,
    pub ram_total_mb: u32,
    pub has_occlusion_precise: c_int,
}

const _: () = {
    assert!(core::mem::size_of::<VkaHalCapsIn>() == 72);
    assert!(core::mem::offset_of!(VkaHalCapsIn, bcn_native_mask) == 28);
    assert!(core::mem::offset_of!(VkaHalCapsIn, bcn_mask_probed) == 32);
    assert!(core::mem::offset_of!(VkaHalCapsIn, scaled_vertex_missing) == 36);
    assert!(core::mem::offset_of!(VkaHalCapsIn, scaled_vertex_probed) == 40);
    assert!(core::mem::offset_of!(VkaHalCapsIn, ram_total_mb) == 64);
    assert!(core::mem::offset_of!(VkaHalCapsIn, has_occlusion_precise) == 68);
};

/// Optional platform/device facts supplied by the replay backend during `vka_hal_init_caps`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnHalDevInit {
    pub has_null_desc: bool,
    pub has_astc_4x4: bool,
    pub has_astc_block_texel_view: bool,
    pub caps_off: u32,
    pub force_shadow: bool,
    pub force_bcn_fallback: bool,
    pub ram_avail_mb: u32,
}

#[derive(Clone, Copy)]
struct SavedInit {
    caps: VkaHalCapsIn,
    has_null_desc: bool,
    has_astc_4x4: bool,
    has_astc_block_texel_view: bool,
    caps_off: u32,
    ram_avail_mb: u32,
}

type ReapplyHook = unsafe extern "C" fn(force_shadow: c_int, force_bcn_fallback: c_int);

const INITIAL_INFO: VkaHalInfo = VkaHalInfo {
    backend: PnGpuBackend::GenericFallback as c_int,
    mem_strategy: PnMemStrategy::ShadowBufferPool as c_int,
    quirks: PN_QUIRK_NONE,
    bcn_native: 1,
    bcn_fallback: 0,
    recommended_flow_pct: 50,
    recommended_mult: 2,
    use_dummy_descriptor: 0,
    prefer_async_compute: 0,
    prefer_slab_aliasing: 1,
    prefer_afbc_readonly_layouts: 1,
    inited: 0,
    bcn_native_mask: PN_BCN_MASK_ALL,
    device_tier: PnDeviceTier::MidRange as u8,
    tex_cache_budget_mb: 512,
    staging_budget_mb: 64,
    packer_recommended_workers: 2,
    packer_mem_budget_mb: 1536,
    shadow_cached: 0,
    dirty_chunk: 0,
    gw_rows: 0,
    ahb_alias: 0,
    mem_lifetime: 0,
    upload_mt_bcn: 0,
};

static HAL_INITED: AtomicI32 = AtomicI32::new(0);
static HAL_BACKEND: AtomicI32 = AtomicI32::new(PnGpuBackend::GenericFallback as c_int);
static HAL_MEM: AtomicI32 = AtomicI32::new(PnMemStrategy::ShadowBufferPool as c_int);
static HAL_BCN_NATIVE: AtomicI32 = AtomicI32::new(1);
static HAL_BCN_FB: AtomicI32 = AtomicI32::new(0);
static HAL_BCN_ASTC: AtomicI32 = AtomicI32::new(0);
static HAL_QUIRKS: AtomicU32 = AtomicU32::new(PN_QUIRK_NONE);
static HAL_FLOW_PCT: AtomicU32 = AtomicU32::new(50);
static HAL_BCN_MASK: AtomicU8 = AtomicU8::new(PN_BCN_MASK_ALL);
static HAL_DEVICE_TIER: AtomicU8 = AtomicU8::new(PnDeviceTier::MidRange as u8);
static HAL_INFO_PTR: AtomicPtr<VkaHalInfo> = AtomicPtr::new(core::ptr::null_mut());
static HAL_SAVED: Mutex<Option<SavedInit>> = Mutex::new(None);
static REAPPLY_HOOK: Mutex<Option<ReapplyHook>> = Mutex::new(None);

fn backend_from_i32(v: c_int) -> PnGpuBackend {
    match v {
        0 => PnGpuBackend::TurnipAdreno,
        1 => PnGpuBackend::QualcommStock,
        2 => PnGpuBackend::MaliStock,
        3 => PnGpuBackend::MaliPanVk,
        4 => PnGpuBackend::XclipseRadv,
        6 => PnGpuBackend::PowerVr,
        _ => PnGpuBackend::GenericFallback,
    }
}

fn mem_from_i32(v: c_int) -> PnMemStrategy {
    match v {
        0 => PnMemStrategy::PlacedMap,
        1 => PnMemStrategy::ExportedAlias,
        _ => PnMemStrategy::ShadowBufferPool,
    }
}

fn tier_from_u8(v: u8) -> PnDeviceTier {
    match v {
        0 => PnDeviceTier::LowMem,
        2 => PnDeviceTier::HighEnd,
        _ => PnDeviceTier::MidRange,
    }
}

fn evaluate_and_store(saved: SavedInit, force_shadow: bool, force_bcn_fb: bool) -> VkaHalInfo {
    let caps = saved.caps;
    let input = PnHalProbeInput {
        driver_id: caps.driver_id,
        vendor_id: caps.vendor_id,
        device_id: caps.device_id,
        api_version: caps.api_version,
        has_placed: caps.placed != 0,
        has_fd_alias: caps.fd_alias != 0,
        has_bcn_native: caps.bcn_native != 0,
        has_null_descriptor: saved.has_null_desc,
        force_shadow,
        force_bcn_fallback: force_bcn_fb,
        force_no_null_desc: false,
        bcn_native_mask: caps.bcn_native_mask,
        bcn_mask_probed: caps.bcn_mask_probed != 0,
        scaled_vertex_missing: caps.scaled_vertex_missing,
        scaled_vertex_probed: caps.scaled_vertex_probed != 0,
        has_d24_s8: caps.has_d24_s8 != 0,
        has_sampler_minmax: caps.has_sampler_minmax != 0,
        has_sparse_binding: caps.has_sparse_binding != 0,
        max_push_constants_size: caps.max_push_constants_size,
        subgroup_size: caps.subgroup_size,
        ram_total_mb: caps.ram_total_mb,
        ram_available_mb: saved.ram_avail_mb,
        has_occlusion_query_precise: caps.has_occlusion_precise != 0,
        caps_off: saved.caps_off,
        has_astc_4x4: saved.has_astc_4x4,
        has_astc_block_texel_view: saved.has_astc_block_texel_view,
    };
    let prof = evaluate_hal(&input);
    let info = VkaHalInfo {
        backend: prof.backend as c_int,
        mem_strategy: prof.mem_strategy as c_int,
        quirks: prof.quirks,
        bcn_native: c_int::from(prof.bcn_native),
        bcn_fallback: c_int::from(prof.bcn_fallback),
        recommended_flow_pct: prof.lsfg_defaults.recommended_flow_pct,
        recommended_mult: prof.lsfg_defaults.recommended_mult,
        use_dummy_descriptor: c_int::from(prof.lsfg_defaults.use_dummy_descriptor),
        prefer_async_compute: c_int::from(prof.lsfg_defaults.prefer_async_compute),
        prefer_slab_aliasing: c_int::from(prof.lsfg_defaults.prefer_slab_aliasing),
        prefer_afbc_readonly_layouts: c_int::from(prof.lsfg_defaults.prefer_afbc_readonly_layouts),
        inited: 1,
        bcn_native_mask: prof.bcn_native_mask,
        device_tier: prof.device_tier as u8,
        tex_cache_budget_mb: prof.tex_cache_budget_mb,
        staging_budget_mb: prof.staging_budget_mb,
        packer_recommended_workers: prof.packer_recommended_workers,
        packer_mem_budget_mb: prof.packer_mem_budget_mb,
        shadow_cached: c_int::from(prof.shadow_cached),
        dirty_chunk: c_int::from(prof.dirty_chunk),
        gw_rows: c_int::from(prof.gw_rows),
        ahb_alias: c_int::from(prof.ahb_alias),
        mem_lifetime: c_int::from(prof.mem_lifetime),
        upload_mt_bcn: c_int::from(prof.upload_mt_bcn),
    };
    // Intentional leak so previously returned `vka_hal_get()` pointers remain valid across re-init.
    HAL_INFO_PTR.store(Box::into_raw(Box::new(info)), Release);
    HAL_BACKEND.store(info.backend, Release);
    HAL_MEM.store(info.mem_strategy, Release);
    HAL_BCN_NATIVE.store(info.bcn_native, Release);
    HAL_BCN_FB.store(info.bcn_fallback, Release);
    HAL_BCN_ASTC.store(c_int::from(prof.bcn_astc_transcode), Release);
    HAL_QUIRKS.store(info.quirks, Release);
    HAL_FLOW_PCT.store(info.recommended_flow_pct, Release);
    HAL_BCN_MASK.store(info.bcn_native_mask, Release);
    HAL_DEVICE_TIER.store(info.device_tier, Release);
    info
}

fn current_info() -> &'static VkaHalInfo {
    let ptr = HAL_INFO_PTR.load(Acquire);
    if ptr.is_null() {
        &INITIAL_INFO
    } else {
        // SAFETY: stored from an intentionally leaked `Box<VkaHalInfo>`.
        unsafe { &*ptr }
    }
}

/// Registers the replay callback invoked by `vka_hal_reapply_overrides` (e.g. `vka_shadow_init`
/// and log output).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_register_reapply_hook(hook: Option<ReapplyHook>) {
    *REAPPLY_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = hook;
}

/// Evaluates and stores the HAL profile using explicit device facts (`dev` may be null for host
/// tests).
///
/// # Safety
///
/// `caps` must be null or point to a readable `VkaHalCapsIn`; `dev` must be null or point to a
/// readable `PnHalDevInit`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_state_init_caps(
    caps: *const VkaHalCapsIn,
    dev: *const PnHalDevInit,
) {
    if caps.is_null() {
        return;
    }
    // SAFETY: valid pointers per contract.
    let caps = unsafe { *caps };
    let (
        has_null_desc,
        has_astc_4x4,
        has_astc_block_texel_view,
        caps_off,
        force_shadow,
        force_bcn_fb,
        ram_avail_mb,
    ) = if dev.is_null() {
        (
            true,
            false,
            false,
            0,
            false,
            false,
            crate::defaults::vka_hal_mem_avail_mb(),
        )
    } else {
        // SAFETY: non-null per check above.
        let d = unsafe { *dev };
        (
            d.has_null_desc,
            d.has_astc_4x4,
            d.has_astc_block_texel_view,
            d.caps_off,
            d.force_shadow,
            d.force_bcn_fallback,
            d.ram_avail_mb,
        )
    };
    let saved = SavedInit {
        caps,
        has_null_desc,
        has_astc_4x4,
        has_astc_block_texel_view,
        caps_off,
        ram_avail_mb,
    };
    *HAL_SAVED.lock().unwrap_or_else(|e| e.into_inner()) = Some(saved);
    let info = evaluate_and_store(saved, force_shadow, force_bcn_fb);
    pn_hal_live_set_defaults(info.recommended_flow_pct, caps.ram_total_mb);
    pn_hal_live_reset();
    HAL_INITED.store(1, Release);
}

/// Initializes the HAL profile without extra Android device facts (`vka_hal.c` / `t_hal_bcn.c`).
///
/// # Safety
///
/// `caps` must be null or point to a readable `VkaHalCapsIn`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_hal_init_caps(caps: *const VkaHalCapsIn) {
    // SAFETY: forwarded under the same contract.
    unsafe { pn_hal_state_init_caps(caps, core::ptr::null()) };
}

/// Initializes the HAL profile from basic driver facts (`vka_hal.c`).
#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_init(
    driver_id: c_int,
    vendor_id: u32,
    api_version: u32,
    placed: c_int,
    fd_alias: c_int,
    bcn_native: c_int,
) {
    let caps = VkaHalCapsIn {
        driver_id,
        vendor_id,
        device_id: 0,
        api_version,
        placed,
        fd_alias,
        bcn_native: c_int::from(bcn_native != 0),
        bcn_native_mask: if bcn_native != 0 {
            PN_BCN_MASK_ALL
        } else {
            PN_BCN_MASK_NONE
        },
        bcn_mask_probed: 0,
        scaled_vertex_missing: 0,
        scaled_vertex_probed: 0,
        has_d24_s8: 1,
        has_sampler_minmax: 1,
        has_sparse_binding: 1,
        max_push_constants_size: 256,
        subgroup_size: 64,
        ram_total_mb: 8192,
        has_occlusion_precise: 1,
    };
    // SAFETY: valid local struct.
    unsafe { vka_hal_init_caps(&caps) };
}

/// Re-evaluates saved probe caps with explicit shadow/BCn fallback overrides (`vka_hal.c`).
#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_reapply_overrides(force_shadow: c_int, force_bcn_fallback: c_int) {
    if HAL_INITED.load(Acquire) == 0 {
        return;
    }
    let Some(saved) = *HAL_SAVED.lock().unwrap_or_else(|e| e.into_inner()) else {
        return;
    };
    evaluate_and_store(saved, force_shadow != 0, force_bcn_fallback != 0);
    let hook = *REAPPLY_HOOK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(hook) = hook {
        // SAFETY: registered process-lifetime callback.
        unsafe { hook(force_shadow, force_bcn_fallback) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_get() -> *const VkaHalInfo {
    let _ = HAL_INITED.load(Acquire);
    current_info()
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_backend() -> c_int {
    HAL_BACKEND.load(Acquire)
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_mem_strategy() -> c_int {
    HAL_MEM.load(Acquire)
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_quirks() -> u32 {
    HAL_QUIRKS.load(Acquire)
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_recommended_flow_pct() -> u32 {
    HAL_FLOW_PCT.load(Acquire)
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_bcn_native() -> c_int {
    HAL_BCN_NATIVE.load(Acquire)
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_bcn_fallback() -> c_int {
    HAL_BCN_FB.load(Acquire)
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_bcn_astc() -> c_int {
    HAL_BCN_ASTC.load(Acquire)
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_bcn_mask() -> u8 {
    HAL_BCN_MASK.load(Acquire)
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_bcn_needs_fallback(nvn_format: c_int) -> c_int {
    c_int::from(bcn_needs_fallback(HAL_BCN_MASK.load(Acquire), nvn_format))
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_device_tier() -> u8 {
    HAL_DEVICE_TIER.load(Acquire)
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_tex_cache_cap_bytes(mem_avail_bytes: u64, pressed: c_int) -> u64 {
    if HAL_INITED.load(Acquire) == 0 {
        return 0;
    }
    let info = current_info();
    let cap_mb = tex_cache_cap_mb(
        tier_from_u8(info.device_tier),
        info.tex_cache_budget_mb,
        (mem_avail_bytes >> 20) as u32,
        pressed != 0,
    );
    (cap_mb as u64) << 20
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_tex_cache_budget_mb() -> u32 {
    if HAL_INITED.load(Acquire) == 0 {
        return 0;
    }
    current_info().tex_cache_budget_mb
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_shadow_cached() -> c_int {
    if HAL_INITED.load(Acquire) == 0 {
        return 0;
    }
    current_info().shadow_cached
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_dirty_chunk() -> c_int {
    if HAL_INITED.load(Acquire) == 0 {
        return 0;
    }
    current_info().dirty_chunk
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_gw_rows() -> c_int {
    if HAL_INITED.load(Acquire) == 0 {
        return 0;
    }
    current_info().gw_rows
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_backend_name() -> *const c_char {
    pn_hal_backend_name(backend_from_i32(vka_hal_backend()))
}

#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_mem_name() -> *const c_char {
    pn_hal_mem_strategy_name(mem_from_i32(vka_hal_mem_strategy()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::ffi::CStr;

    #[test]
    fn hal_state_init_override_and_queries() {
        let vk13 = crate::hal::VK_API_1_3;
        vka_hal_init(18, 0x5143, vk13, 1, 1, 1);
        assert_eq!(vka_hal_backend(), PnGpuBackend::TurnipAdreno as c_int);
        assert_eq!(vka_hal_mem_strategy(), PnMemStrategy::PlacedMap as c_int);
        assert_eq!(vka_hal_bcn_fallback(), 0);
        // SAFETY: static NUL-terminated strings.
        unsafe {
            assert_eq!(CStr::from_ptr(vka_hal_backend_name()), c"TurnipAdreno");
            assert_eq!(CStr::from_ptr(vka_hal_mem_name()), c"PlacedMap");
            assert_eq!((*vka_hal_get()).inited, 1);
        }
        vka_hal_reapply_overrides(1, 1);
        assert_eq!(
            vka_hal_mem_strategy(),
            PnMemStrategy::ShadowBufferPool as c_int
        );
        assert_eq!(vka_hal_bcn_fallback(), 1);
        assert_eq!(vka_hal_bcn_mask(), 0);
        vka_hal_reapply_overrides(0, 0);
        assert_eq!(vka_hal_mem_strategy(), PnMemStrategy::PlacedMap as c_int);
        assert_eq!(vka_hal_bcn_mask(), PN_BCN_MASK_ALL);
        assert!(vka_hal_tex_cache_budget_mb() > 0);
        assert!(vka_hal_tex_cache_cap_bytes(4096u64 << 20, 0) > 0);
    }
}
