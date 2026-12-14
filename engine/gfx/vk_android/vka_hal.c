// Peanuts Native — Multi-GPU HAL Dispatch (Rust FFI Bridge & Fallback)
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
// Based on upstream Peanuts Native vka_hal.c by igawa6.
#if defined(__ANDROID__) || defined(VKA_HAL_HOST_TEST)
#include "vka_hal.h"
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
#include "../../include/pn_gpu_hal.h"
#endif

#if defined(__ANDROID__)
#include "vka.h"
#else
#ifndef VK_DRIVER_ID_MESA_RADV
#define VK_DRIVER_ID_MESA_RADV 3
#endif
#ifndef VK_DRIVER_ID_QUALCOMM_PROPRIETARY
#define VK_DRIVER_ID_QUALCOMM_PROPRIETARY 8
#endif
#ifndef VK_DRIVER_ID_ARM_PROPRIETARY
#define VK_DRIVER_ID_ARM_PROPRIETARY 9
#endif
#ifndef VK_DRIVER_ID_MESA_TURNIP
#define VK_DRIVER_ID_MESA_TURNIP 18
#endif
#ifndef VK_DRIVER_ID_MESA_PANVK
#define VK_DRIVER_ID_MESA_PANVK 20
#endif
#ifndef VK_DRIVER_ID_SAMSUNG_PROPRIETARY
#define VK_DRIVER_ID_SAMSUNG_PROPRIETARY 21
#endif
#ifndef VK_API_VERSION_1_3
#define VK_API_VERSION_1_3 ((1u << 22) | (3u << 12))
#endif
#endif

static atomic_int g_hal_inited = 0;
static atomic_int g_hal_backend = VKA_BACKEND_GENERIC_FALLBACK;
static atomic_int g_hal_mem = VKA_MEM_SHADOW;
static atomic_int g_hal_bcn_native = 1;
static atomic_int g_hal_bcn_fb = 0;
static atomic_uint g_hal_quirks = PN_QUIRK_NONE;
static atomic_uint g_hal_flow_pct = 50u;
static int g_init_driver_id;
static uint32_t g_init_vendor_id, g_init_api_version;
static int g_init_placed, g_init_fd_alias, g_init_bcn_native;
static vka_hal_info_t g_hal_info = {
    .backend = VKA_BACKEND_GENERIC_FALLBACK,
    .mem_strategy = VKA_MEM_SHADOW,
    .quirks = PN_QUIRK_NONE,
    .bcn_native = 1,
    .bcn_fallback = 0,
    .recommended_flow_pct = 50u,
    .recommended_mult = 2u,
    .use_dummy_descriptor = 0,
    .prefer_async_compute = 0,
    .prefer_slab_aliasing = 1,
    .prefer_afbc_readonly_layouts = 1,
    .inited = 0,
};

#if !(defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL)
static vka_backend_class_t classify_backend(int driver_id, uint32_t vendor_id, uint32_t api_version) {
    (void)api_version;
    if (driver_id == VK_DRIVER_ID_MESA_TURNIP) return VKA_BACKEND_TURNIP;
    if (driver_id == VK_DRIVER_ID_QUALCOMM_PROPRIETARY) return VKA_BACKEND_QUALCOMM_STOCK;
    if (driver_id == VK_DRIVER_ID_ARM_PROPRIETARY) return VKA_BACKEND_MALI_STOCK;
    if (driver_id == VK_DRIVER_ID_MESA_PANVK) return VKA_BACKEND_MALI_PANVK;
    if (driver_id == VK_DRIVER_ID_SAMSUNG_PROPRIETARY ||
        (driver_id == VK_DRIVER_ID_MESA_RADV && (vendor_id == 0x144du || vendor_id == 0x1002u))) {
        return VKA_BACKEND_XCLIPSE;
    }
    if (vendor_id == 0x13b5u) return VKA_BACKEND_MALI_STOCK;
    if (vendor_id == 0x5143u) return VKA_BACKEND_QUALCOMM_STOCK;
    return VKA_BACKEND_GENERIC_FALLBACK;
}

static uint32_t recommended_flow_for_backend(vka_backend_class_t backend, int *async_out) {
    switch (backend) {
    case VKA_BACKEND_TURNIP:
        if (async_out) *async_out = 1;
        return 75u;
    case VKA_BACKEND_QUALCOMM_STOCK:
        if (async_out) *async_out = 0;
        return 65u;
    case VKA_BACKEND_XCLIPSE:
        if (async_out) *async_out = 1;
        return 65u;
    case VKA_BACKEND_MALI_PANVK:
        if (async_out) *async_out = 1;
        return 50u;
    case VKA_BACKEND_MALI_STOCK:
    case VKA_BACKEND_GENERIC_FALLBACK:
    default:
        if (async_out) *async_out = 0;
        return 50u;
    }
}

static uint32_t compute_quirks(vka_backend_class_t backend, int placed, int bcn_nat, int bcn_fb, int has_null_desc) {
    uint32_t q = PN_QUIRK_NONE;
    if (!has_null_desc) q |= PN_QUIRK_NO_NULL_DESCRIPTOR;
    if (!bcn_nat || bcn_fb) q |= PN_QUIRK_NO_NATIVE_BCN;
    if (!placed) q |= PN_QUIRK_NO_PLACED_MEMORY;
    switch (backend) {
    case VKA_BACKEND_TURNIP:
        q |= PN_QUIRK_HOST_SIGNALED_TIMELINE | PN_QUIRK_PREFER_AFBC_READONLY;
        break;
    case VKA_BACKEND_QUALCOMM_STOCK:
        q |= PN_QUIRK_SCALED_VERTEX_CVT | PN_QUIRK_SLOW_DYNAMIC_PIPELINE | PN_QUIRK_PREFER_AFBC_READONLY;
        break;
    case VKA_BACKEND_MALI_STOCK:
        q |= PN_QUIRK_SLOW_DYNAMIC_PIPELINE | PN_QUIRK_PREFER_AFBC_READONLY;
        break;
    case VKA_BACKEND_MALI_PANVK:
    case VKA_BACKEND_XCLIPSE:
        q |= PN_QUIRK_PREFER_AFBC_READONLY;
        break;
    case VKA_BACKEND_GENERIC_FALLBACK:
    default:
        q |= PN_QUIRK_SLOW_DYNAMIC_PIPELINE | PN_QUIRK_PREFER_AFBC_READONLY;
        break;
    }
    return q;
}
#endif

static void evaluate_and_store(int driver_id, uint32_t vendor_id, uint32_t api_version,
                               int placed, int fd_alias, int bcn_native,
                               int force_shadow, int force_bcn_fb) {
    int has_null_desc = 1;
#if defined(__ANDROID__)
    has_null_desc = V.null_desc != 0;
#endif

#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
    struct PnHalProbeInput in = {
        .driver_id = (int32_t)driver_id,
        .vendor_id = vendor_id,
#if defined(__ANDROID__)
        .device_id = V.props.deviceID,
#else
        .device_id = 0,
#endif
        .api_version = api_version,
        .has_placed = placed != 0,
        .has_fd_alias = fd_alias != 0,
        .has_bcn_native = bcn_native != 0,
        .has_null_descriptor = has_null_desc != 0,
        .force_shadow = force_shadow != 0,
        .force_bcn_fallback = force_bcn_fb != 0,
        .force_no_null_desc = false,
    };
    struct PnHalProfile prof = {0};
    if (!pn_hal_evaluate(&in, &prof)) {
        prof.backend = pn_hal_classify_backend((int32_t)driver_id, vendor_id, api_version);
        prof.mem_strategy = force_shadow ? PnMemStrategy_ShadowBufferPool
                          : placed       ? PnMemStrategy_PlacedMap
                          : fd_alias     ? PnMemStrategy_ExportedAlias
                                         : PnMemStrategy_ShadowBufferPool;
        prof.bcn_native = bcn_native != 0;
        prof.bcn_fallback = (!bcn_native || force_bcn_fb);
        prof.lsfg_defaults = pn_hal_lsfg_defaults(prof.backend, has_null_desc != 0, false);
    }
    g_hal_info = (vka_hal_info_t){
        .backend = (vka_backend_class_t)prof.backend,
        .mem_strategy = (vka_mem_strategy_t)prof.mem_strategy,
        .quirks = prof.quirks,
        .bcn_native = prof.bcn_native ? 1 : 0,
        .bcn_fallback = prof.bcn_fallback ? 1 : 0,
        .recommended_flow_pct = prof.lsfg_defaults.recommended_flow_pct,
        .recommended_mult = prof.lsfg_defaults.recommended_mult,
        .use_dummy_descriptor = prof.lsfg_defaults.use_dummy_descriptor ? 1 : 0,
        .prefer_async_compute = prof.lsfg_defaults.prefer_async_compute ? 1 : 0,
        .prefer_slab_aliasing = prof.lsfg_defaults.prefer_slab_aliasing ? 1 : 0,
        .prefer_afbc_readonly_layouts = prof.lsfg_defaults.prefer_afbc_readonly_layouts ? 1 : 0,
        .inited = 1,
    };
#else
    vka_backend_class_t backend = classify_backend(driver_id, vendor_id, api_version);
    vka_mem_strategy_t mem = force_shadow ? VKA_MEM_SHADOW
                           : placed       ? VKA_MEM_PLACED
                           : fd_alias     ? VKA_MEM_FD_ALIAS
                                          : VKA_MEM_SHADOW;
    int bcn_nat = bcn_native ? 1 : 0;
    int bcn_fb = (!bcn_nat || force_bcn_fb) ? 1 : 0;
    int async_compute = 0;
    uint32_t flow_pct = recommended_flow_for_backend(backend, &async_compute);
    uint32_t quirks = compute_quirks(backend, placed, bcn_nat, bcn_fb, has_null_desc);

    g_hal_info = (vka_hal_info_t){
        .backend = backend,
        .mem_strategy = mem,
        .quirks = quirks,
        .bcn_native = bcn_nat,
        .bcn_fallback = bcn_fb,
        .recommended_flow_pct = flow_pct,
        .recommended_mult = 2u,
        .use_dummy_descriptor = !has_null_desc,
        .prefer_async_compute = async_compute,
        .prefer_slab_aliasing = 1,
        .prefer_afbc_readonly_layouts = 1,
        .inited = 1,
    };
#endif

    atomic_store_explicit(&g_hal_backend, (int)g_hal_info.backend, memory_order_release);
    atomic_store_explicit(&g_hal_mem, (int)g_hal_info.mem_strategy, memory_order_release);
    atomic_store_explicit(&g_hal_bcn_native, g_hal_info.bcn_native, memory_order_release);
    atomic_store_explicit(&g_hal_bcn_fb, g_hal_info.bcn_fallback, memory_order_release);
    atomic_store_explicit(&g_hal_quirks, g_hal_info.quirks, memory_order_release);
    atomic_store_explicit(&g_hal_flow_pct, g_hal_info.recommended_flow_pct, memory_order_release);
}

void vka_hal_init(int driver_id, uint32_t vendor_id, uint32_t api_version, int placed, int fd_alias, int bcn_native) {
    g_init_driver_id = driver_id;
    g_init_vendor_id = vendor_id;
    g_init_api_version = api_version;
    g_init_placed = placed;
    g_init_fd_alias = fd_alias;
    g_init_bcn_native = bcn_native ? 1 : 0;

    int force_shadow = 0;
    int force_bcn_fb = 0;
#if defined(__ANDROID__) && defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    vka_rt_hal_force_flags(&force_shadow, &force_bcn_fb);
#endif

    evaluate_and_store(driver_id, vendor_id, api_version, placed, fd_alias, bcn_native, force_shadow, force_bcn_fb);
    atomic_store_explicit(&g_hal_inited, 1, memory_order_release);

#if defined(__ANDROID__)
    VLOG("hal: backend=%s memory=%s bcn=%s quirks=%#x flow=%u%%",
         vka_hal_backend_name(),
         vka_hal_mem_name(),
         force_bcn_fb ? "software-forced" : (!g_init_bcn_native ? "software" : "native"),
         vka_hal_quirks(),
         vka_hal_recommended_flow_pct());
#endif
}

void vka_hal_reapply_overrides(int force_shadow, int force_bcn_fallback) {
    if (!atomic_load_explicit(&g_hal_inited, memory_order_acquire)) return;
    evaluate_and_store(g_init_driver_id, g_init_vendor_id, g_init_api_version,
                       g_init_placed, g_init_fd_alias, g_init_bcn_native,
                       force_shadow, force_bcn_fallback);
#if defined(__ANDROID__)
    vka_shadow_init();
    VLOG("hal: overrides memory=%s bcn=%s quirks=%#x",
         vka_hal_mem_name(),
         force_bcn_fallback ? "software-forced" : (!g_init_bcn_native ? "software" : "native"),
         vka_hal_quirks());
#endif
}

const vka_hal_info_t *vka_hal_get(void) {
    (void)atomic_load_explicit(&g_hal_inited, memory_order_acquire);
    return &g_hal_info;
}

vka_backend_class_t vka_hal_backend(void) {
    return (vka_backend_class_t)atomic_load_explicit(&g_hal_backend, memory_order_acquire);
}

vka_mem_strategy_t vka_hal_mem_strategy(void) {
    return (vka_mem_strategy_t)atomic_load_explicit(&g_hal_mem, memory_order_acquire);
}

uint32_t vka_hal_quirks(void) {
    return atomic_load_explicit(&g_hal_quirks, memory_order_acquire);
}

uint32_t vka_hal_recommended_flow_pct(void) {
    return atomic_load_explicit(&g_hal_flow_pct, memory_order_acquire);
}

int vka_hal_bcn_native(void) {
    return atomic_load_explicit(&g_hal_bcn_native, memory_order_acquire);
}

int vka_hal_bcn_fallback(void) {
    return atomic_load_explicit(&g_hal_bcn_fb, memory_order_acquire);
}

const char *vka_hal_backend_name(void) {
#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
    return pn_hal_backend_name((PnGpuBackend)vka_hal_backend());
#else
    switch (vka_hal_backend()) {
    case VKA_BACKEND_TURNIP: return "TurnipAdreno";
    case VKA_BACKEND_QUALCOMM_STOCK: return "QualcommStock";
    case VKA_BACKEND_MALI_STOCK: return "MaliStock";
    case VKA_BACKEND_MALI_PANVK: return "MaliPanVk";
    case VKA_BACKEND_XCLIPSE: return "XclipseRadv";
    case VKA_BACKEND_GENERIC_FALLBACK: default: return "GenericFallback";
    }
#endif
}

const char *vka_hal_mem_name(void) {
#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
    return pn_hal_mem_strategy_name((PnMemStrategy)vka_hal_mem_strategy());
#else
    switch (vka_hal_mem_strategy()) {
    case VKA_MEM_PLACED: return "PlacedMap";
    case VKA_MEM_FD_ALIAS: return "ExportedAlias";
    case VKA_MEM_SHADOW: default: return "ShadowBufferPool";
    }
#endif
}
#endif
