// Peanuts Native — Multi-GPU HAL Dispatch (Rust FFI Bridge & Fallback)
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on upstream Peanuts Native vka_hal.c by igawa6.
#if defined(__ANDROID__) || defined(VKA_HAL_HOST_TEST)
#include "vka_hal.h"
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
#include "../../include/pn_gpu_hal.h"
#endif

#if defined(__ANDROID__)
#include "vka.h"
#include <pthread.h>
#else
#ifndef VK_DRIVER_ID_MESA_RADV
#define VK_DRIVER_ID_MESA_RADV 3
#endif
#ifndef VK_DRIVER_ID_IMAGINATION_PROPRIETARY
#define VK_DRIVER_ID_IMAGINATION_PROPRIETARY 7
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
static atomic_uint g_hal_bcn_mask = VKA_BCN_MASK_ALL;
static atomic_uint g_hal_device_tier = VKA_TIER_MID_RANGE;
static vka_hal_caps_in_t g_init_caps = {
    .bcn_native = 1,
    .bcn_native_mask = VKA_BCN_MASK_ALL,
    .has_d24_s8 = 1,
    .has_sampler_minmax = 1,
    .has_sparse_binding = 1,
    .max_push_constants_size = 256u,
    .subgroup_size = 64u,
    .ram_total_mb = 8192u,
};
static uint32_t g_init_ram_avail_mb = 0u;
static atomic_int g_live_adapt_inited = 0;
static vka_adapt_state_t g_live_adapt_state;
static atomic_uint g_live_lsfg_flow = 0u;
static atomic_int g_live_lsfg_paused = 0;
static atomic_uint g_live_thermal_lvl = VKA_THERMAL_COOL;
static atomic_uint g_live_mem_press = VKA_MEM_PRESSURE_NORMAL;
#if defined(__ANDROID__)
static pthread_mutex_t g_live_adapt_mu = PTHREAD_MUTEX_INITIALIZER;
#endif

static void read_ram_info_mb(uint32_t *total_mb, uint32_t *avail_mb) {
    if (total_mb) *total_mb = 0u;
    if (avail_mb) *avail_mb = 0u;
#if defined(__ANDROID__)
    FILE *f = fopen("/proc/meminfo", "r");
    if (!f) return;
    char line[256];
    int got_tot = 0, got_av = 0;
    while (fgets(line, sizeof line, f)) {
        unsigned long kb = 0;
        if (!got_tot && total_mb && sscanf(line, "MemTotal: %lu kB", &kb) == 1 && kb > 0ul) {
            *total_mb = (uint32_t)((kb + 512ul) / 1024ul);
            got_tot = 1;
        } else if (!got_av && avail_mb && sscanf(line, "MemAvailable: %lu kB", &kb) == 1 && kb > 0ul) {
            *avail_mb = (uint32_t)((kb + 512ul) / 1024ul);
            got_av = 1;
        }
        if ((!total_mb || got_tot) && (!avail_mb || got_av)) break;
    }
    fclose(f);
#endif
}

static uint32_t read_ram_available_mb(void) {
    uint32_t avail_mb = 0u;
    read_ram_info_mb(NULL, &avail_mb);
    return avail_mb;
}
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
    .bcn_native_mask = VKA_BCN_MASK_ALL,
    .device_tier = VKA_TIER_MID_RANGE,
    .tex_cache_budget_mb = 512u,
    .staging_budget_mb = 64u,
    .packer_recommended_workers = 2u,
    .packer_mem_budget_mb = 1536u,
};

#if !(defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL)
static vka_backend_class_t classify_backend(int driver_id, uint32_t vendor_id, uint32_t api_version) {
    (void)api_version;
    if (driver_id == VK_DRIVER_ID_MESA_TURNIP) return VKA_BACKEND_TURNIP;
    if (driver_id == VK_DRIVER_ID_IMAGINATION_PROPRIETARY) return VKA_BACKEND_POWERVR;
    if (driver_id == VK_DRIVER_ID_QUALCOMM_PROPRIETARY) return VKA_BACKEND_QUALCOMM_STOCK;
    if (driver_id == VK_DRIVER_ID_ARM_PROPRIETARY) return VKA_BACKEND_MALI_STOCK;
    if (driver_id == VK_DRIVER_ID_MESA_PANVK) return VKA_BACKEND_MALI_PANVK;
    if (driver_id == VK_DRIVER_ID_SAMSUNG_PROPRIETARY ||
        (driver_id == VK_DRIVER_ID_MESA_RADV && (vendor_id == 0x144du || vendor_id == 0x1002u))) {
        return VKA_BACKEND_XCLIPSE;
    }
    if (vendor_id == 0x1010u) return VKA_BACKEND_POWERVR;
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
    case VKA_BACKEND_POWERVR:
    case VKA_BACKEND_GENERIC_FALLBACK:
    default:
        if (async_out) *async_out = 0;
        return 50u;
    }
}

static uint32_t compute_quirks(vka_backend_class_t backend, const vka_hal_caps_in_t *caps,
                               uint8_t effective_mask, int has_null_desc) {
    uint32_t q = PN_QUIRK_NONE;
    if (!has_null_desc) q |= PN_QUIRK_NO_NULL_DESCRIPTOR;
    if (effective_mask != VKA_BCN_MASK_ALL) q |= PN_QUIRK_NO_NATIVE_BCN;
    if (!caps->placed) q |= PN_QUIRK_NO_PLACED_MEMORY;
    if (!caps->has_d24_s8) q |= PN_QUIRK_NO_D24_S8;
    if (caps->max_push_constants_size > 0u && caps->max_push_constants_size < 256u) {
        q |= PN_QUIRK_SMALL_PUSH_CONSTANTS;
    }
    if (!caps->has_sparse_binding) q |= PN_QUIRK_NO_SPARSE_BINDING;
    if (!caps->has_sampler_minmax) q |= PN_QUIRK_NO_SAMPLER_MINMAX;
    switch (backend) {
    case VKA_BACKEND_TURNIP:
        q |= PN_QUIRK_HOST_SIGNALED_TIMELINE | PN_QUIRK_PREFER_AFBC_READONLY;
        break;
    case VKA_BACKEND_QUALCOMM_STOCK:
        q |= PN_QUIRK_SLOW_DYNAMIC_PIPELINE | PN_QUIRK_PREFER_AFBC_READONLY;
        if (!caps->scaled_vertex_probed) q |= PN_QUIRK_SCALED_VERTEX_CVT;
        break;
    case VKA_BACKEND_MALI_STOCK:
        q |= PN_QUIRK_SLOW_DYNAMIC_PIPELINE | PN_QUIRK_PREFER_AFBC_READONLY
           | PN_QUIRK_NO_IMAGE_ALIASING | PN_QUIRK_NO_MIDPASS_SPLIT;
        break;
    case VKA_BACKEND_MALI_PANVK:
        q |= PN_QUIRK_PREFER_AFBC_READONLY | PN_QUIRK_NO_MIDPASS_SPLIT;
        break;
    case VKA_BACKEND_XCLIPSE:
        q |= PN_QUIRK_PREFER_AFBC_READONLY;
        break;
    case VKA_BACKEND_POWERVR:
        q |= PN_QUIRK_SLOW_DYNAMIC_PIPELINE | PN_QUIRK_PREFER_AFBC_READONLY
           | PN_QUIRK_NO_IMAGE_ALIASING | PN_QUIRK_NO_MIDPASS_SPLIT;
        break;
    case VKA_BACKEND_GENERIC_FALLBACK:
    default:
        q |= PN_QUIRK_SLOW_DYNAMIC_PIPELINE | PN_QUIRK_PREFER_AFBC_READONLY;
        break;
    }
    if (caps->scaled_vertex_probed && caps->scaled_vertex_missing > 0u) {
        q |= PN_QUIRK_SCALED_VERTEX_CVT;
    }
    return q & ~(uint32_t)PN_QUIRK_RESERVED_MASK;   // as hal.rs evaluate_hal: bits without a reader are not set
}

static uint8_t bcn_nvn_bit_c(int nvn_format) {
    switch (nvn_format) {
    case 0x41: case 0x42: case 0x45: case 0x46: return (uint8_t)(1u << 0);
    case 0x43: case 0x47: return (uint8_t)(1u << 1);
    case 0x44: case 0x48: return (uint8_t)(1u << 2);
    case 0x49: case 0x4A: return (uint8_t)(1u << 3);
    case 0x4B: case 0x4C: return (uint8_t)(1u << 4);
    case 0x4F: case 0x50: return (uint8_t)(1u << 5);
    case 0x4D: case 0x4E: return (uint8_t)(1u << 6);
    default: return 0u;
    }
}

static uint8_t thermal_from_sample_c(const vka_adapt_sample_t *s) {
    uint8_t from_temp = VKA_THERMAL_COOL;
    if (s->temp_c_tenths > 0) {
        if (s->temp_c_tenths >= 850) from_temp = VKA_THERMAL_CRITICAL;
        else if (s->temp_c_tenths >= 750) from_temp = VKA_THERMAL_HOT;
        else if (s->temp_c_tenths >= 650) from_temp = VKA_THERMAL_WARM;
    }
    uint8_t from_status = VKA_THERMAL_COOL;
    if (s->android_thermal_status == 1u || s->android_thermal_status == 2u) {
        from_status = VKA_THERMAL_WARM;
    } else if (s->android_thermal_status == 3u) {
        from_status = VKA_THERMAL_HOT;
    } else if (s->android_thermal_status >= 4u) {
        from_status = VKA_THERMAL_CRITICAL;
    }
    return from_status > from_temp ? from_status : from_temp;
}

static int can_step_down_thermal_c(uint8_t cur, const vka_adapt_sample_t *s) {
    int32_t t = s->temp_c_tenths;
    uint8_t st = s->android_thermal_status;
    if (cur == VKA_THERMAL_CRITICAL) return (t <= 0 || t <= 810) && st < 4u;
    if (cur == VKA_THERMAL_HOT) return (t <= 0 || t <= 710) && st < 3u;
    if (cur == VKA_THERMAL_WARM) return (t <= 0 || t <= 610) && st == 0u;
    return 0;
}
#endif

static void evaluate_and_store(const vka_hal_caps_in_t *caps, int force_shadow, int force_bcn_fb) {
    int has_null_desc = 1;
#if defined(__ANDROID__)
    has_null_desc = V.null_desc != 0;
#endif

#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
    struct PnHalProbeInput in = {
        .driver_id = (int32_t)caps->driver_id,
        .vendor_id = caps->vendor_id,
        .device_id = caps->device_id,
        .api_version = caps->api_version,
        .has_placed = caps->placed != 0,
        .has_fd_alias = caps->fd_alias != 0,
        .has_bcn_native = caps->bcn_native != 0,
        .has_null_descriptor = has_null_desc != 0,
        .force_shadow = force_shadow != 0,
        .force_bcn_fallback = force_bcn_fb != 0,
        .force_no_null_desc = false,
        .bcn_native_mask = caps->bcn_native_mask,
        .bcn_mask_probed = caps->bcn_mask_probed != 0,
        .scaled_vertex_missing = caps->scaled_vertex_missing,
        .scaled_vertex_probed = caps->scaled_vertex_probed != 0,
        .has_d24_s8 = caps->has_d24_s8 != 0,
        .has_sampler_minmax = caps->has_sampler_minmax != 0,
        .has_sparse_binding = caps->has_sparse_binding != 0,
        .max_push_constants_size = caps->max_push_constants_size,
        .subgroup_size = caps->subgroup_size,
        .ram_total_mb = caps->ram_total_mb,
        .ram_available_mb = g_init_ram_avail_mb,
    };
    struct PnHalProfile prof = {0};
    if (!pn_hal_evaluate(&in, &prof)) {
        uint8_t eff_mask = force_bcn_fb ? 0u
                         : caps->bcn_mask_probed ? (uint8_t)(caps->bcn_native_mask & VKA_BCN_MASK_ALL)
                         : caps->bcn_native ? VKA_BCN_MASK_ALL : 0u;
        prof.backend = pn_hal_classify_backend((int32_t)caps->driver_id, caps->vendor_id, caps->api_version);
        int prefer_fd = prof.backend == PnGpuBackend_QualcommStock && caps->fd_alias;
        prof.mem_strategy = force_shadow ? PnMemStrategy_ShadowBufferPool
                          : prefer_fd    ? PnMemStrategy_ExportedAlias
                          : caps->placed ? PnMemStrategy_PlacedMap
                          : caps->fd_alias ? PnMemStrategy_ExportedAlias
                                           : PnMemStrategy_ShadowBufferPool;
        prof.bcn_native = eff_mask != 0u;
        prof.bcn_fallback = eff_mask != VKA_BCN_MASK_ALL;
        prof.bcn_native_mask = eff_mask;
        prof.lsfg_defaults = pn_hal_lsfg_defaults(prof.backend, has_null_desc != 0, false);
        prof.device_tier = PnDeviceTier_MidRange;
        prof.tex_cache_budget_mb = 512u;
        prof.staging_budget_mb = 64u;
        prof.packer_recommended_workers = 2u;
        prof.packer_mem_budget_mb = 1536u;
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
        .bcn_native_mask = prof.bcn_native_mask,
        .device_tier = (uint8_t)prof.device_tier,
        .tex_cache_budget_mb = prof.tex_cache_budget_mb,
        .staging_budget_mb = prof.staging_budget_mb,
        .packer_recommended_workers = prof.packer_recommended_workers,
        .packer_mem_budget_mb = prof.packer_mem_budget_mb,
    };
#else
    vka_backend_class_t backend = classify_backend(caps->driver_id, caps->vendor_id, caps->api_version);
    int prefer_fd = backend == VKA_BACKEND_QUALCOMM_STOCK && caps->fd_alias;
    vka_mem_strategy_t mem = force_shadow   ? VKA_MEM_SHADOW
                           : prefer_fd      ? VKA_MEM_FD_ALIAS
                           : caps->placed   ? VKA_MEM_PLACED
                           : caps->fd_alias ? VKA_MEM_FD_ALIAS
                                            : VKA_MEM_SHADOW;
    uint8_t eff_mask = force_bcn_fb ? 0u
                     : caps->bcn_mask_probed ? (uint8_t)(caps->bcn_native_mask & VKA_BCN_MASK_ALL)
                     : caps->bcn_native ? VKA_BCN_MASK_ALL : 0u;
    int bcn_nat = eff_mask != 0u ? 1 : 0;
    int bcn_fb = eff_mask != VKA_BCN_MASK_ALL ? 1 : 0;
    int async_compute = 0;
    uint32_t flow_pct = recommended_flow_for_backend(backend, &async_compute);
    uint32_t quirks = compute_quirks(backend, caps, eff_mask, has_null_desc);

    uint32_t ram_mb = caps->ram_total_mb ? caps->ram_total_mb : 8192u;
    uint8_t tier = VKA_TIER_MID_RANGE;
    if (ram_mb <= 4096u) tier = VKA_TIER_LOW_MEM;
    else if (ram_mb > 8192u) tier = VKA_TIER_HIGH_END;

    uint8_t budget_tier = tier;
    if (g_init_ram_avail_mb > 0u && g_init_ram_avail_mb < 1536u) {
        budget_tier = VKA_TIER_LOW_MEM;
    } else if (g_init_ram_avail_mb > 0u && g_init_ram_avail_mb < 2560u && tier == VKA_TIER_HIGH_END) {
        budget_tier = VKA_TIER_MID_RANGE;
    }

    uint32_t tex_mb = 512u, stg_mb = 64u, workers = 2u, pmem_mb = 1536u;
    if (budget_tier == VKA_TIER_LOW_MEM) {
        tex_mb = 256u; stg_mb = 32u; workers = 1u; pmem_mb = 768u;
    } else if (budget_tier == VKA_TIER_HIGH_END) {
        tex_mb = 1024u; stg_mb = 96u; workers = 4u; pmem_mb = 3072u;
    }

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
        .bcn_native_mask = eff_mask,
        .device_tier = tier,
        .tex_cache_budget_mb = tex_mb,
        .staging_budget_mb = stg_mb,
        .packer_recommended_workers = workers,
        .packer_mem_budget_mb = pmem_mb,
    };
#endif

    atomic_store_explicit(&g_hal_backend, (int)g_hal_info.backend, memory_order_release);
    atomic_store_explicit(&g_hal_mem, (int)g_hal_info.mem_strategy, memory_order_release);
    atomic_store_explicit(&g_hal_bcn_native, g_hal_info.bcn_native, memory_order_release);
    atomic_store_explicit(&g_hal_bcn_fb, g_hal_info.bcn_fallback, memory_order_release);
    atomic_store_explicit(&g_hal_quirks, g_hal_info.quirks, memory_order_release);
    atomic_store_explicit(&g_hal_flow_pct, g_hal_info.recommended_flow_pct, memory_order_release);
    atomic_store_explicit(&g_hal_bcn_mask, (uint32_t)g_hal_info.bcn_native_mask, memory_order_release);
    atomic_store_explicit(&g_hal_device_tier, (uint32_t)g_hal_info.device_tier, memory_order_release);
}

void vka_hal_init_caps(const vka_hal_caps_in_t *caps) {
    if (!caps) return;
    g_init_caps = *caps;
    g_init_ram_avail_mb = read_ram_available_mb();

    int force_shadow = 0;
    int force_bcn_fb = 0;
#if defined(__ANDROID__) && defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    vka_rt_hal_force_flags(&force_shadow, &force_bcn_fb);
#endif

    evaluate_and_store(&g_init_caps, force_shadow, force_bcn_fb);
    atomic_store_explicit(&g_live_lsfg_flow, g_hal_info.recommended_flow_pct, memory_order_release);
    atomic_store_explicit(&g_live_lsfg_paused, 0, memory_order_release);
    atomic_store_explicit(&g_live_adapt_inited, 0, memory_order_release);
    atomic_store_explicit(&g_hal_inited, 1, memory_order_release);

#if defined(__ANDROID__)
    VLOG("hal: backend=%s memory=%s bcn=%s (mask=%#x) tier=%u avail=%uMB budgets=%u/%u/%uMB workers=%u quirks=%#x flow=%u%%",
         vka_hal_backend_name(),
         vka_hal_mem_name(),
         force_bcn_fb ? "software-forced"
                      : (g_hal_info.bcn_native_mask == 0u ? "software"
                         : g_hal_info.bcn_native_mask == VKA_BCN_MASK_ALL ? "native" : "partial"),
         (unsigned)g_hal_info.bcn_native_mask,
         (unsigned)g_hal_info.device_tier,
         g_init_ram_avail_mb,
         g_hal_info.tex_cache_budget_mb,
         g_hal_info.staging_budget_mb,
         g_hal_info.packer_mem_budget_mb,
         g_hal_info.packer_recommended_workers,
         vka_hal_quirks(),
         vka_hal_recommended_flow_pct());
#endif
}

void vka_hal_init(int driver_id, uint32_t vendor_id, uint32_t api_version, int placed, int fd_alias, int bcn_native) {
    uint32_t dev_id = 0u;
#if defined(__ANDROID__)
    dev_id = V.props.deviceID;
#endif
    vka_hal_caps_in_t caps = {
        .driver_id = driver_id,
        .vendor_id = vendor_id,
        .device_id = dev_id,
        .api_version = api_version,
        .placed = placed,
        .fd_alias = fd_alias,
        .bcn_native = bcn_native ? 1 : 0,
        .bcn_native_mask = bcn_native ? VKA_BCN_MASK_ALL : VKA_BCN_MASK_NONE,
        .bcn_mask_probed = 0,
        .scaled_vertex_missing = 0u,
        .scaled_vertex_probed = 0,
        .has_d24_s8 = 1,
        .has_sampler_minmax = 1,
        .has_sparse_binding = 1,
        .max_push_constants_size = 256u,
        .subgroup_size = 64u,
        .ram_total_mb = 8192u,
    };
    vka_hal_init_caps(&caps);
}

void vka_hal_reapply_overrides(int force_shadow, int force_bcn_fallback) {
    if (!atomic_load_explicit(&g_hal_inited, memory_order_acquire)) return;
    evaluate_and_store(&g_init_caps, force_shadow, force_bcn_fallback);
#if defined(__ANDROID__)
    vka_shadow_init();
    VLOG("hal: overrides memory=%s bcn=%s (mask=%#x) quirks=%#x",
         vka_hal_mem_name(),
         force_bcn_fallback ? "software-forced"
                            : (g_hal_info.bcn_native_mask == 0u ? "software"
                               : g_hal_info.bcn_native_mask == VKA_BCN_MASK_ALL ? "native" : "partial"),
         (unsigned)g_hal_info.bcn_native_mask,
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

uint8_t vka_hal_bcn_mask(void) {
    return (uint8_t)atomic_load_explicit(&g_hal_bcn_mask, memory_order_acquire);
}

int vka_hal_bcn_needs_fallback(int nvn_format) {
    uint8_t mask = vka_hal_bcn_mask();
#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
    return pn_hal_bcn_needs_fallback(mask, (int32_t)nvn_format) ? 1 : 0;
#else
    uint8_t bit = bcn_nvn_bit_c(nvn_format);
    return (bit != 0u && (mask & bit) == 0u) ? 1 : 0;
#endif
}

uint8_t vka_hal_device_tier(void) {
    return (uint8_t)atomic_load_explicit(&g_hal_device_tier, memory_order_acquire);
}

uint64_t vka_hal_tex_cache_cap_bytes(uint64_t mem_avail_bytes, int pressed) {
    if (!atomic_load_explicit(&g_hal_inited, memory_order_acquire)) return 0ull;
    uint32_t avail_mb = (uint32_t)(mem_avail_bytes >> 20);
#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
    uint32_t cap_mb = pn_hal_tex_cache_cap_mb((PnDeviceTier)g_hal_info.device_tier,
                                              g_hal_info.tex_cache_budget_mb,
                                              avail_mb,
                                              pressed != 0);
#else
    uint32_t cap_mb = 0u;
    uint8_t tier = g_hal_info.device_tier;
    uint32_t budget = g_hal_info.tex_cache_budget_mb;
    if (tier == VKA_TIER_LOW_MEM) {
        cap_mb = 512u;
    } else if (tier == VKA_TIER_MID_RANGE) {
        int tight = pressed || (avail_mb > 0u && avail_mb < 1024u);
        if (tight) cap_mb = (budget > 512u && budget < 640u) ? budget : 512u;
        else cap_mb = budget > 768u ? budget : 768u;
    } else {
        int tight = pressed || (avail_mb > 0u && avail_mb < 1536u);
        if (tight) cap_mb = budget > 1024u ? budget : 1024u;
    }
#endif
    return (uint64_t)cap_mb << 20;
}

uint32_t vka_hal_tex_cache_budget_mb(void) {
    if (!atomic_load_explicit(&g_hal_inited, memory_order_acquire)) return 0u;
    return g_hal_info.tex_cache_budget_mb;
}

void vka_hal_adapt_init(vka_adapt_state_t *state, uint32_t base_flow_pct) {
    if (!state) return;
#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
    PnAdaptiveState rs = {0};
    pn_hal_adapt_init(&rs, base_flow_pct);
    state->thermal_level = (uint8_t)rs.thermal_level;
    state->mem_pressure = (uint8_t)rs.mem_pressure;
    state->base_flow_pct = rs.base_flow_pct;
    state->consecutive_cool_ticks = rs.consecutive_cool_ticks;
    state->consecutive_relief_ticks = rs.consecutive_relief_ticks;
#else
    state->thermal_level = VKA_THERMAL_COOL;
    state->mem_pressure = VKA_MEM_PRESSURE_NORMAL;
    state->base_flow_pct = base_flow_pct > 100u ? 100u : base_flow_pct;
    state->consecutive_cool_ticks = 0u;
    state->consecutive_relief_ticks = 0u;
#endif
}

int vka_hal_adapt_step(vka_adapt_state_t *state, const vka_adapt_sample_t *sample, vka_adapt_advice_t *out) {
    if (!state || !sample || !out) return 0;
    if (state->thermal_level > VKA_THERMAL_CRITICAL || state->mem_pressure > VKA_MEM_PRESSURE_CRITICAL) return 0;
#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
    PnAdaptiveState rs = {
        .thermal_level = (PnThermalLevel)state->thermal_level,
        .mem_pressure = (PnMemPressure)state->mem_pressure,
        .base_flow_pct = state->base_flow_pct,
        .consecutive_cool_ticks = state->consecutive_cool_ticks,
        .consecutive_relief_ticks = state->consecutive_relief_ticks,
    };
    PnAdaptiveSample smp = {
        .temp_c_tenths = sample->temp_c_tenths,
        .android_thermal_status = sample->android_thermal_status,
        .avail_ram_mb = sample->avail_ram_mb,
        .total_ram_mb = sample->total_ram_mb,
        .frame_ms_tenths = sample->frame_ms_tenths,
        .target_frame_ms_tenths = sample->target_frame_ms_tenths,
    };
    PnAdaptiveAdvice adv = {0};
    if (!pn_hal_adapt_step(&rs, &smp, &adv)) return 0;
    state->thermal_level = (uint8_t)rs.thermal_level;
    state->mem_pressure = (uint8_t)rs.mem_pressure;
    state->base_flow_pct = rs.base_flow_pct;
    state->consecutive_cool_ticks = rs.consecutive_cool_ticks;
    state->consecutive_relief_ticks = rs.consecutive_relief_ticks;
    out->thermal_level = (uint8_t)adv.thermal_level;
    out->mem_pressure = (uint8_t)adv.mem_pressure;
    out->lsfg_flow_pct = adv.lsfg_flow_pct;
    out->staging_burst_pct = adv.staging_burst_pct;
    out->cache_trim_level = adv.cache_trim_level;
    out->gpu_floor_cap_pct = adv.gpu_floor_cap_pct;
    out->pause_lsfg = adv.pause_lsfg ? 1 : 0;
    return 1;
#else
    uint8_t target_th = thermal_from_sample_c(sample);
    if (target_th > state->thermal_level) {
        state->thermal_level = target_th;
        state->consecutive_cool_ticks = 0u;
    } else if (target_th < state->thermal_level && can_step_down_thermal_c(state->thermal_level, sample)) {
        if (state->consecutive_cool_ticks < 255u) state->consecutive_cool_ticks++;
        if (state->consecutive_cool_ticks >= 3u) {
            if (state->thermal_level == VKA_THERMAL_CRITICAL) state->thermal_level = VKA_THERMAL_HOT;
            else if (state->thermal_level == VKA_THERMAL_HOT) state->thermal_level = VKA_THERMAL_WARM;
            else state->thermal_level = VKA_THERMAL_COOL;
            state->consecutive_cool_ticks = 0u;
        }
    } else {
        state->consecutive_cool_ticks = 0u;
    }

    if (sample->avail_ram_mb == 0u) {
        state->consecutive_relief_ticks = 0u;
    } else {
        uint64_t total64 = (uint64_t)sample->total_ram_mb;
        uint64_t pct8 = (total64 * 8u) / 100u;
        uint64_t pct4 = (total64 * 4u) / 100u;
        uint64_t tight_enter = pct8 > 768u ? pct8 : 768u;
        uint64_t crit_enter = pct4 > 384u ? pct4 : 384u;
        uint64_t margin = pct4 > 250u ? pct4 : 250u;
        uint64_t avail = (uint64_t)sample->avail_ram_mb;
        if (avail <= crit_enter) {
            state->mem_pressure = VKA_MEM_PRESSURE_CRITICAL;
            state->consecutive_relief_ticks = 0u;
        } else if (avail <= tight_enter && state->mem_pressure < VKA_MEM_PRESSURE_TIGHT) {
            state->mem_pressure = VKA_MEM_PRESSURE_TIGHT;
            state->consecutive_relief_ticks = 0u;
        } else if (state->mem_pressure == VKA_MEM_PRESSURE_CRITICAL) {
            if (avail >= crit_enter + margin) {
                if (state->consecutive_relief_ticks < 255u) state->consecutive_relief_ticks++;
                if (state->consecutive_relief_ticks >= 3u) {
                    state->mem_pressure = VKA_MEM_PRESSURE_TIGHT;
                    state->consecutive_relief_ticks = 0u;
                }
            } else {
                state->consecutive_relief_ticks = 0u;
            }
        } else if (state->mem_pressure == VKA_MEM_PRESSURE_TIGHT) {
            if (avail >= tight_enter + margin) {
                if (state->consecutive_relief_ticks < 255u) state->consecutive_relief_ticks++;
                if (state->consecutive_relief_ticks >= 3u) {
                    state->mem_pressure = VKA_MEM_PRESSURE_NORMAL;
                    state->consecutive_relief_ticks = 0u;
                }
            } else {
                state->consecutive_relief_ticks = 0u;
            }
        } else {
            state->consecutive_relief_ticks = 0u;
        }
    }

    int pause = (state->thermal_level == VKA_THERMAL_CRITICAL ||
                 state->mem_pressure == VKA_MEM_PRESSURE_CRITICAL) ? 1 : 0;
    uint32_t flow = 0u;
    if (!pause) {
        if (state->thermal_level == VKA_THERMAL_COOL) flow = state->base_flow_pct;
        else if (state->thermal_level == VKA_THERMAL_WARM) flow = (state->base_flow_pct * 85u) / 100u;
        else if (state->thermal_level == VKA_THERMAL_HOT) flow = (state->base_flow_pct * 65u) / 100u;
    }
    uint32_t stg = pause ? 25u
                 : (state->thermal_level == VKA_THERMAL_HOT) ? 50u
                 : (state->thermal_level == VKA_THERMAL_WARM || state->mem_pressure == VKA_MEM_PRESSURE_TIGHT) ? 75u
                 : 100u;
    uint8_t trim = state->mem_pressure == VKA_MEM_PRESSURE_CRITICAL ? 2u
                 : state->mem_pressure == VKA_MEM_PRESSURE_TIGHT ? 1u : 0u;
    uint32_t cap = state->thermal_level == VKA_THERMAL_COOL ? 100u
                 : state->thermal_level == VKA_THERMAL_WARM ? 75u
                 : state->thermal_level == VKA_THERMAL_HOT ? 40u : 0u;

    out->thermal_level = state->thermal_level;
    out->mem_pressure = state->mem_pressure;
    out->lsfg_flow_pct = flow;
    out->staging_burst_pct = stg;
    out->cache_trim_level = trim;
    out->gpu_floor_cap_pct = cap;
    out->pause_lsfg = pause;
    return 1;
#endif
}

void vka_hal_live_adapt_tick(int android_thermal_status, uint32_t frame_ms_tenths, uint32_t target_frame_ms_tenths) {
    if (!atomic_load_explicit(&g_hal_inited, memory_order_acquire)) return;
#if defined(__ANDROID__)
    pthread_mutex_lock(&g_live_adapt_mu);
#endif
    if (!atomic_load_explicit(&g_live_adapt_inited, memory_order_relaxed)) {
        vka_hal_adapt_init(&g_live_adapt_state, vka_hal_recommended_flow_pct());
        atomic_store_explicit(&g_live_adapt_inited, 1, memory_order_release);
    }
    uint32_t total_mb = 0u, avail_mb = 0u;
    read_ram_info_mb(&total_mb, &avail_mb);
    if (!total_mb) total_mb = g_init_caps.ram_total_mb ? g_init_caps.ram_total_mb : 8192u;
    uint8_t th_st = android_thermal_status < 0 ? 0u
                  : android_thermal_status > 5 ? 5u
                  : (uint8_t)android_thermal_status;
    vka_adapt_sample_t smp = {
        .temp_c_tenths = 0,
        .android_thermal_status = th_st,
        .avail_ram_mb = avail_mb,
        .total_ram_mb = total_mb,
        .frame_ms_tenths = frame_ms_tenths,
        .target_frame_ms_tenths = target_frame_ms_tenths,
    };
    vka_adapt_advice_t adv = {0};
    if (vka_hal_adapt_step(&g_live_adapt_state, &smp, &adv)) {
#if defined(__ANDROID__)
        uint32_t prev_th = atomic_load_explicit(&g_live_thermal_lvl, memory_order_relaxed);
        uint32_t prev_mp = atomic_load_explicit(&g_live_mem_press, memory_order_relaxed);
        int prev_pause = atomic_load_explicit(&g_live_lsfg_paused, memory_order_relaxed);
        uint32_t prev_flow = atomic_load_explicit(&g_live_lsfg_flow, memory_order_relaxed);
#endif
        if (adv.lsfg_flow_pct > 0u) {
            atomic_store_explicit(&g_live_lsfg_flow, adv.lsfg_flow_pct, memory_order_release);
        }
        atomic_store_explicit(&g_live_lsfg_paused, adv.pause_lsfg ? 1 : 0, memory_order_release);
        atomic_store_explicit(&g_live_thermal_lvl, adv.thermal_level, memory_order_release);
        atomic_store_explicit(&g_live_mem_press, adv.mem_pressure, memory_order_release);
#if defined(__ANDROID__)
        uint32_t log_flow = adv.lsfg_flow_pct > 0u ? adv.lsfg_flow_pct : prev_flow;
        if (prev_th != (uint32_t)adv.thermal_level || prev_mp != (uint32_t)adv.mem_pressure ||
            prev_pause != (adv.pause_lsfg ? 1 : 0) || prev_flow != log_flow) {
            VLOG("hal-adapt: thermal=%u mem_pressure=%u avail=%u/%uMB lsfg_flow=%u%% pause_lsfg=%d trim=%u",
                 (unsigned)adv.thermal_level, (unsigned)adv.mem_pressure, avail_mb, total_mb,
                 adv.lsfg_flow_pct, adv.pause_lsfg ? 1 : 0, (unsigned)adv.cache_trim_level);
        }
#endif
    }
#if defined(__ANDROID__)
    pthread_mutex_unlock(&g_live_adapt_mu);
#endif
}

uint32_t vka_hal_live_lsfg_flow_pct(void) {
    uint32_t f = atomic_load_explicit(&g_live_lsfg_flow, memory_order_acquire);
    return f ? f : vka_hal_recommended_flow_pct();
}

int vka_hal_live_lsfg_paused(void) {
    return atomic_load_explicit(&g_live_lsfg_paused, memory_order_acquire) ? 1 : 0;
}

uint8_t vka_hal_live_thermal(void) {
    return (uint8_t)atomic_load_explicit(&g_live_thermal_lvl, memory_order_acquire);
}

uint32_t vka_hal_mem_avail_mb(void) {
    return read_ram_available_mb();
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
    case VKA_BACKEND_POWERVR: return "PowerVr";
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

// Per-backend defaults of the driver-dependent switches (crates/rt-gpu-hal defaults.rs). Set once in device setup, before any reader: vka_dev.c calls
// vka_hal_defaults_init as soon as the driver's properties are known. Until then (or when device setup stops early) the generic driver's values
static PnBackendDefaults g_hal_defaults = {.version = PN_BACKEND_DEFAULTS_VERSION, .subgroup_pin = true, .subgroup_gs = true, .img_decl = true, .prewarm_threads = 4u,
                                           .prewarm_startup = true, .dyn_filter = true};
_Static_assert(sizeof(PnBackendDefaults) == 44 && offsetof(PnBackendDefaults, skip_timeline_probe) == 33 && offsetof(PnBackendDefaults, present_gate_wait_ms) == 36 &&
               offsetof(PnBackendDefaults, fsr3_wave) == 41, "PnBackendDefaults layout (crates/rt-gpu-hal defaults_tests.rs layout_is_stable)");

void vka_hal_defaults_init(int driver_id, uint32_t vendor_id, uint32_t driver_version, int adreno_740) {
    (void)vendor_id;   // the defaults key on the driver ID alone (a driver ID the HAL does not know is the generic driver, whatever the vendor)
    PnBackendDefaults d = g_hal_defaults;
#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
    PnBackendDefaultsInput in = {
        .backend = (uint8_t)pn_hal_classify_backend((int32_t)driver_id, 0u, 0u),
        .driver_id = (int32_t)driver_id,
        .driver_version = driver_version,
        .adreno_740 = adreno_740 != 0,
    };
    if (pn_hal_backend_defaults(&in, &d) && d.version == PN_BACKEND_DEFAULTS_VERSION) {
        g_hal_defaults = d;
        return;
    }
    d = g_hal_defaults;   // (not reached: the call fails only on null pointers or a panic) the generic driver's values
#else
    // Builds without librt_gpu_hal.a (host tests, -PnxRust=false) until the Rust HAL is mandatory (0.F2): the same rules as defaults.rs backend_defaults
    int t = driver_id == VK_DRIVER_ID_MESA_TURNIP, q = driver_id == VK_DRIVER_ID_QUALCOMM_PROPRIETARY;
    int old = q && (driver_version >> 22) == 512u && (driver_version >> 12 & 0x3ffu) < 800u;
    d = (PnBackendDefaults){.version = PN_BACKEND_DEFAULTS_VERSION, .qcom_old = old, .subgroup_pin = !q, .subgroup_gs = !t, .shuffle_lds = t, .one_lane_profile = q,
                            .gs_fill = q, .quad_shfl = t, .img_decl = !q, .prewarm_threads = old ? 0u : 4u, .prewarm_startup = !old, .push_desc_profile_off = old,
                            .depth_only_blend = old, .pso_single_slot = t, .cs_warm = t, .terrain_normal_centroid = t && adreno_740, .dyn_filter = !old,
                            .push_delta = t || q, .mesh_prepass_skip = q, .d16_depth_split = t, .oq_sysmem = t, .desc_lock = old, .mesh_through_compute = q,
                            .vin_dyn_off = old, .vin_scaled_cvt = q && old, .scaled_formats_missing = q, .turnip_debug_env = t, .skip_timeline_probe = driver_id == VK_DRIVER_ID_MESA_RADV,
                            .present_gate_wait_ms = t ? 30u : 0u, .zshare_big_color = t, .fsr3_wave = t};
#endif
    g_hal_defaults = d;
}

// Readers run after device setup (vka_init's state store orders them after vka_hal_defaults_init)
const PnBackendDefaults *vka_hal_defaults(void) {
    return &g_hal_defaults;
}
#endif
