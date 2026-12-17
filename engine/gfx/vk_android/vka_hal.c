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


static void evaluate_and_store(const vka_hal_caps_in_t *caps, int force_shadow, int force_bcn_fb) {
    int has_null_desc = 1;
#if defined(__ANDROID__)
    has_null_desc = V.null_desc != 0;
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

int vka_hal_default_ahb_alias(int driver_id, uint32_t vendor_id) {
    struct PnHalProbeInput in = {.driver_id = (int32_t)driver_id, .vendor_id = vendor_id};
    struct PnHalProfile prof = {0};
    return pn_hal_evaluate(&in, &prof) && prof.ahb_alias;
}

void vka_hal_adapt_init(vka_adapt_state_t *state, uint32_t base_flow_pct) {
    if (!state) return;
    PnAdaptiveState rs = {0};
    pn_hal_adapt_init(&rs, base_flow_pct);
    state->thermal_level = (uint8_t)rs.thermal_level;
    state->mem_pressure = (uint8_t)rs.mem_pressure;
    state->base_flow_pct = rs.base_flow_pct;
    state->consecutive_cool_ticks = rs.consecutive_cool_ticks;
    state->consecutive_relief_ticks = rs.consecutive_relief_ticks;
}

int vka_hal_adapt_step(vka_adapt_state_t *state, const vka_adapt_sample_t *sample, vka_adapt_advice_t *out) {
    if (!state || !sample || !out) return 0;
    if (state->thermal_level > VKA_THERMAL_CRITICAL || state->mem_pressure > VKA_MEM_PRESSURE_CRITICAL) return 0;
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
    return pn_hal_backend_name((PnGpuBackend)vka_hal_backend());
}

// The backend's name for a driver and vendor ID, without a device (vka_readiness.c probes before device setup)
const char *vka_hal_backend_name_of(int driver_id, uint32_t vendor_id) {
    return pn_hal_backend_name(pn_hal_classify_backend((int32_t)driver_id, vendor_id, 0u));
}

// The memory strategy readiness reports, without a device: as evaluate_hal (hal.rs) decides it, the exported alias first on Qualcomm's own driver; a device below
// Vulkan 1.3 is the generic backend there (hal_select_backend), so it gets no such preference
const char *vka_hal_mem_strategy_name_of(int driver_id, uint32_t vendor_id, uint32_t api_version, int placed, int fd_alias) {
    int qcom = pn_hal_classify_backend((int32_t)driver_id, vendor_id, 0u) == PnGpuBackend_QualcommStock;
    if (api_version >= VK_API_VERSION_1_3 && qcom && fd_alias) return "ExportedAlias";
    return placed ? "PlacedMap" : fd_alias ? "ExportedAlias" : "ShadowBufferPool";
}

// The Vulkan implementation a driver ID is, for the conformance report: a Mesa driver by name, else the vendor's own ("native")
const char *vka_hal_vulkan_impl(int driver_id) {
    switch (driver_id) {
    case VK_DRIVER_ID_MESA_TURNIP: return "mesa:turnip";
    case VK_DRIVER_ID_MESA_PANVK: return "mesa:panvk";
    case VK_DRIVER_ID_MESA_RADV: return "mesa:radv";
    default: return "native";
    }
}

const char *vka_hal_mem_name(void) {
    return pn_hal_mem_strategy_name((PnMemStrategy)vka_hal_mem_strategy());
}

// Per-backend defaults of the driver-dependent switches (crates/rt-gpu-hal defaults.rs). Set once in device setup, before any reader: vka_dev.c calls
// vka_hal_defaults_init as soon as the driver's properties are known. Until then (or when device setup stops early) the generic driver's values
static PnBackendDefaults g_hal_defaults = {.version = PN_BACKEND_DEFAULTS_VERSION, .subgroup_pin = true, .subgroup_gs = true, .img_decl = true, .prewarm_threads = 4u,
                                           .prewarm_startup = true, .dyn_filter = true};
_Static_assert(sizeof(PnBackendDefaults) == 52 && offsetof(PnBackendDefaults, pso_miss_frame_budget_ms) == 44 && offsetof(PnBackendDefaults, robust_buffer_access) == 49 && offsetof(PnBackendDefaults, skip_timeline_probe) == 33 && offsetof(PnBackendDefaults, present_gate_wait_ms) == 36 &&
               offsetof(PnBackendDefaults, fsr3_wave) == 41, "PnBackendDefaults layout (crates/rt-gpu-hal defaults_tests.rs layout_is_stable)");

void vka_hal_defaults_init(int driver_id, uint32_t vendor_id, uint32_t driver_version, int adreno_740) {
    (void)vendor_id;   // the defaults key on the driver ID alone (a driver ID the HAL does not know is the generic driver, whatever the vendor)
    PnBackendDefaults d = g_hal_defaults;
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
    g_hal_defaults = d;
}

// Readers run after device setup (vka_init's state store orders them after vka_hal_defaults_init)
const PnBackendDefaults *vka_hal_defaults(void) {
    return &g_hal_defaults;
}

// The driver build by name (crates/rt-gpu-hal PnDriverProfile): for the log; no behaviour depends on it yet
static uint8_t g_hal_driver_profile;
uint8_t vka_hal_driver_profile_init(int driver_id, const char *driver_info) {
    g_hal_driver_profile = pn_hal_driver_profile((int32_t)driver_id, driver_info);
    return g_hal_driver_profile;
}
uint8_t vka_hal_driver_profile(void) { return g_hal_driver_profile; }
#endif
