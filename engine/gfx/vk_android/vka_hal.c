// Peanuts Native — Multi-GPU HAL Dispatch (Rust FFI Bridge)
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on upstream Peanuts Native vka_hal.c by igawa6.
#if defined(__ANDROID__) || defined(VKA_HAL_HOST_TEST)
#include "vka_hal.h"
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../../include/pn_gpu_hal.h"

#if defined(__ANDROID__)
#include "vka.h"
#include "../../include/pn_engine_config.h"
#include <pthread.h>
const char *vka_hal_res_scale(void) {   // DM_RES_SCALE; for "auto" what an earlier run found on this GPU and driver build (rt-gpu-hal/src/scale.rs)
    return pn_guard_scale_auto(vka_rt_str(PnConfigStrId_ResScale), vka_rt_str(PnConfigStrId_Temp), vka_rt_str(PnConfigStrId_Home), V.props.vendorID, V.props.deviceID, V.props.driverVersion, vka_driver_tag(), vka_rt_cfg() && vka_rt_cfg()->pso.adapt);
}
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
static atomic_int g_hal_bcn_astc = 0;
static atomic_uint g_hal_quirks = PN_QUIRK_NONE;
static atomic_uint g_hal_flow_pct = 50u;
static atomic_uint g_hal_bcn_mask = VKA_BCN_MASK_ALL;
static atomic_uint g_hal_device_tier = VKA_TIER_MID_RANGE;
static vka_hal_caps_in_t g_init_caps = {
    .has_occlusion_precise = 1,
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
static uint32_t g_caps_off = 0u;   // PN_CAP_OFF_* bits of DM_VK_CAPS_OFF, read once at init

static void read_ram_info_mb(uint32_t *total_mb, uint32_t *avail_mb) {
    if (total_mb) *total_mb = 0u;
    if (avail_mb) *avail_mb = 0u;
#if defined(__ANDROID__)
    PnMemorySample m = pn_hal_memory_sample(false);
    if (total_mb) *total_mb = (uint32_t)((m.total + 524288) >> 20);
    if (avail_mb) *avail_mb = (uint32_t)((m.available + 524288) >> 20);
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


static void evaluate_and_store(const vka_hal_caps_in_t *caps, int force_shadow, int force_bcn_fb) {
    int has_null_desc = 1;
    int has_astc_4x4 = 0;
    int has_astc_block_texel_view = 0;
#if defined(__ANDROID__)
    has_null_desc = V.null_desc != 0;
    has_astc_4x4 = V.astc_4x4 != 0;
    has_astc_block_texel_view = V.astc_block_texel != 0;
#endif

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
        .has_occlusion_query_precise = caps->has_occlusion_precise != 0,
        .caps_off = g_caps_off,
        .has_astc_4x4 = has_astc_4x4 != 0,
        .has_astc_block_texel_view = has_astc_block_texel_view != 0,
    };
    struct PnHalProfile prof = {0};
    // pn_hal_evaluate only rejects null pointers. Both arguments are local addresses.
    pn_hal_evaluate(&in, &prof);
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
        .shadow_cached = prof.shadow_cached ? 1 : 0,
        .dirty_chunk = prof.dirty_chunk ? 1 : 0,
        .gw_rows = prof.gw_rows ? 1 : 0,
        .ahb_alias = prof.ahb_alias ? 1 : 0, .mem_lifetime = prof.mem_lifetime ? 1 : 0, .upload_mt_bcn = prof.upload_mt_bcn ? 1 : 0,
    };

    atomic_store_explicit(&g_hal_backend, (int)g_hal_info.backend, memory_order_release);
    atomic_store_explicit(&g_hal_mem, (int)g_hal_info.mem_strategy, memory_order_release);
    atomic_store_explicit(&g_hal_bcn_native, g_hal_info.bcn_native, memory_order_release);
    atomic_store_explicit(&g_hal_bcn_fb, g_hal_info.bcn_fallback, memory_order_release);
    atomic_store_explicit(&g_hal_bcn_astc, prof.bcn_astc_transcode ? 1 : 0, memory_order_release);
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
#if defined(__ANDROID__)
    pn_vkb_imgmem_device(V.max_alloc, (PnVkbFn)vk.vkGetImageMemoryRequirements2);
    vka_rt_hal_force_flags(&force_shadow, &force_bcn_fb);
    g_caps_off = pn_hal_caps_off(vka_rt_str(PnConfigStrId_CapsOff), &V.null_desc, &V.divisor, &V.dual_src, &V.logic_op);   // DM_VK_CAPS_OFF (a diagnosis)
#endif

    evaluate_and_store(&g_init_caps, force_shadow, force_bcn_fb);
    pn_hal_live_set_defaults(g_hal_info.recommended_flow_pct, g_init_caps.ram_total_mb);
    pn_hal_live_reset();
    atomic_store_explicit(&g_hal_inited, 1, memory_order_release);

#if defined(__ANDROID__)
    VLOG("hal: backend=%s memory=%s bcn=%s (mask=%#x) tier=%u avail=%uMB budgets=%u/%u/%uMB workers=%u quirks=%#x flow=%u%%",
         vka_hal_backend_name(),
         vka_hal_mem_name(),
         pn_hal_bcn_mode_name(force_bcn_fb != 0, g_hal_info.bcn_native_mask),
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
        .has_occlusion_precise = 1,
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
         pn_hal_bcn_mode_name(force_bcn_fallback != 0, g_hal_info.bcn_native_mask),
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

int vka_hal_bcn_astc(void) {
    return atomic_load_explicit(&g_hal_bcn_astc, memory_order_acquire) ? 1 : 0;
}

uint8_t vka_hal_bcn_mask(void) {
    return (uint8_t)atomic_load_explicit(&g_hal_bcn_mask, memory_order_acquire);
}

int vka_hal_bcn_needs_fallback(int nvn_format) {
    uint8_t mask = vka_hal_bcn_mask();
    return pn_hal_bcn_needs_fallback(mask, (int32_t)nvn_format) ? 1 : 0;
}

uint8_t vka_hal_device_tier(void) {
    return (uint8_t)atomic_load_explicit(&g_hal_device_tier, memory_order_acquire);
}

uint64_t vka_hal_tex_cache_cap_bytes(uint64_t mem_avail_bytes, int pressed) {
    if (!atomic_load_explicit(&g_hal_inited, memory_order_acquire)) return 0ull;
    uint32_t avail_mb = (uint32_t)(mem_avail_bytes >> 20);
    uint32_t cap_mb = pn_hal_tex_cache_cap_mb((PnDeviceTier)g_hal_info.device_tier,
                                              g_hal_info.tex_cache_budget_mb,
                                              avail_mb,
                                              pressed != 0);
    return (uint64_t)cap_mb << 20;
}

uint32_t vka_hal_tex_cache_budget_mb(void) {
    if (!atomic_load_explicit(&g_hal_inited, memory_order_acquire)) return 0u;
    return g_hal_info.tex_cache_budget_mb;
}

int vka_hal_shadow_cached(void) {
    if (!atomic_load_explicit(&g_hal_inited, memory_order_acquire)) return 0;
    return g_hal_info.shadow_cached;
}

int vka_hal_dirty_chunk(void) {
    if (!atomic_load_explicit(&g_hal_inited, memory_order_acquire)) return 0;
    return g_hal_info.dirty_chunk;
}

int vka_hal_gw_rows(void) {
    if (!atomic_load_explicit(&g_hal_inited, memory_order_acquire)) return 0;
    return g_hal_info.gw_rows;
}

const char *vka_hal_backend_name(void) {
    return pn_hal_backend_name((PnGpuBackend)vka_hal_backend());
}

const char *vka_hal_mem_name(void) {
    return pn_hal_mem_strategy_name((PnMemStrategy)vka_hal_mem_strategy());
}
#endif
