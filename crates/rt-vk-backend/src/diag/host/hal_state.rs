// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Android/desktop replay bridge for `rt-gpu-hal::state` (`vka_hal_res_scale` and device-hooked
//! HAL initialization migrated from `engine/gfx/vk_android/vka_hal.c`).

use super::replay::*;
use super::{say, text};
use crate::texture::PnVkbFn;
use crate::texture::imgmem_plan::pn_vkb_imgmem_device;
use rt_config::PnConfigStrId;
use rt_gpu_hal::bcn::pn_hal_bcn_mode_name;
use rt_gpu_hal::caps_off::pn_hal_caps_off;
use rt_gpu_hal::defaults::vka_hal_mem_avail_mb;
use rt_gpu_hal::guard::pn_guard_scale_auto;
use rt_gpu_hal::state::{
    PnHalDevInit, VkaHalCapsIn, pn_hal_register_reapply_hook, pn_hal_state_init_caps,
    vka_hal_bcn_mask, vka_hal_get, vka_hal_mem_name, vka_hal_quirks, vka_hal_recommended_flow_pct,
};
use std::ffi::{c_char, c_int, c_void};
use std::ptr::null;

unsafe extern "C" {
    fn vka_pso_facts(
        out: *mut [u32; 8],
        uuid: *mut [u8; 16],
        seed: *mut *const u8,
        seed_len: *mut usize,
    );
    fn vka_rt_hal_force_flags(shadow: *mut c_int, bcn: *mut c_int);
    safe fn vka_shadow_init();
}

unsafe extern "C" fn on_reapply(_force_shadow: c_int, force_bcn_fallback: c_int) {
    vka_shadow_init();
    // SAFETY: `vka_hal_mem_name` and `pn_hal_bcn_mode_name` return static NUL-terminated strings.
    unsafe {
        let mem = text(vka_hal_mem_name());
        let mask = vka_hal_bcn_mask();
        let bcn = text(pn_hal_bcn_mode_name(force_bcn_fallback != 0, mask));
        say!(
            "hal: overrides memory={mem} bcn={bcn} (mask={mask:#x}) quirks={:#x}",
            vka_hal_quirks()
        );
    }
}

/// Returns the effective `DM_RES_SCALE` value, resolving `"auto"` against the saved guard result
/// (`vka_hal.c`).
#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_res_scale() -> *const c_char {
    let (mut out, mut uuid, mut seed, mut seed_len) = ([0u32; 8], [0u8; 16], null(), 0usize);
    // SAFETY: valid local output buffers written by `vka_dev.c`.
    unsafe {
        vka_pso_facts(&mut out, &mut uuid, &mut seed, &mut seed_len);
        let adapt = vka_rt_cfg().as_ref().is_some_and(|c| c.pso.adapt != 0);
        pn_guard_scale_auto(
            vka_rt_str(PnConfigStrId::ResScale as u32),
            vka_rt_str(PnConfigStrId::Temp as u32),
            vka_rt_str(PnConfigStrId::Home as u32),
            out[4],
            out[5],
            out[6],
            vka_driver_tag(),
            adapt,
        )
    }
}

/// Initializes the HAL profile with full Android/replay device facts, `DM_VK_CAPS_OFF`, force
/// flags, and log output (`vka_dev.c` replacing `vka_hal_init_caps`).
///
/// # Safety
///
/// `caps` and the four capability flag pointers must be valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_hal_init_caps(
    caps: *const c_void,
    astc_4x4: c_int,
    astc_block_texel: c_int,
    max_alloc: u64,
    get_img_mem_req2: PnVkbFn,
    null_desc: *mut c_int,
    divisor: *mut c_int,
    dual_src: *mut c_int,
    logic_op: *mut c_int,
) {
    if caps.is_null() {
        return;
    }
    let ram_avail_mb = vka_hal_mem_avail_mb();
    let (mut force_shadow, mut force_bcn_fb) = (0, 0);
    // SAFETY: valid pointers per contract; config strings live for the process.
    unsafe {
        pn_vkb_imgmem_device(max_alloc, get_img_mem_req2);
        vka_rt_hal_force_flags(&mut force_shadow, &mut force_bcn_fb);
        let caps_off = pn_hal_caps_off(
            vka_rt_str(PnConfigStrId::CapsOff as u32),
            null_desc,
            divisor,
            dual_src,
            logic_op,
        );
        let has_null_desc = null_desc.as_ref().is_some_and(|&v| v != 0);
        let dev = PnHalDevInit {
            has_null_desc,
            has_astc_4x4: astc_4x4 != 0,
            has_astc_block_texel_view: astc_block_texel != 0,
            caps_off,
            force_shadow: force_shadow != 0,
            force_bcn_fallback: force_bcn_fb != 0,
            ram_avail_mb,
        };
        pn_hal_register_reapply_hook(Some(on_reapply));
        pn_hal_state_init_caps(caps.cast::<VkaHalCapsIn>(), &dev);
        let info = &*vka_hal_get();
        let backend = text(rt_gpu_hal::state::vka_hal_backend_name());
        let mem = text(vka_hal_mem_name());
        let bcn = text(pn_hal_bcn_mode_name(
            force_bcn_fb != 0,
            info.bcn_native_mask,
        ));
        say!(
            "hal: backend={backend} memory={mem} bcn={bcn} (mask={:#x}) tier={} avail={ram_avail_mb}MB budgets={}/{}/{}MB workers={} quirks={:#x} flow={}%",
            info.bcn_native_mask,
            info.device_tier,
            info.tex_cache_budget_mb,
            info.staging_budget_mb,
            info.packer_mem_budget_mb,
            info.packer_recommended_workers,
            vka_hal_quirks(),
            vka_hal_recommended_flow_pct()
        );
    }
}
