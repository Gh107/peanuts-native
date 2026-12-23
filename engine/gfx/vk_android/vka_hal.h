// Peanuts Native — Multi-GPU HAL & Software BCn Interface
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on upstream Peanuts Native vka_hal.h by igawa6.
#pragma once

#include <stddef.h>
#include <stdint.h>

#if defined(__ANDROID__) || defined(VKA_SHADOW_HOST_TEST)
#ifndef VK_NO_PROTOTYPES
#define VK_NO_PROTOTYPES 1
#endif
#include <vulkan/vulkan_core.h>
#endif
#include "../../include/pn_gpu_hal.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef enum {
    VKA_BACKEND_TURNIP = 0,
    VKA_BACKEND_QUALCOMM_STOCK,
    VKA_BACKEND_MALI_STOCK,
    VKA_BACKEND_MALI_PANVK,
    VKA_BACKEND_XCLIPSE,
    VKA_BACKEND_GENERIC_FALLBACK,
    VKA_BACKEND_POWERVR,
} vka_backend_class_t;

typedef enum {
    VKA_MEM_PLACED = 0,
    VKA_MEM_FD_ALIAS,
    VKA_MEM_SHADOW,
} vka_mem_strategy_t;

#ifndef PN_QUIRK_NONE
#define PN_QUIRK_NONE 0
#define PN_QUIRK_NO_NULL_DESCRIPTOR (1 << 0)
#define PN_QUIRK_SLOW_DYNAMIC_PIPELINE (1 << 1)
#define PN_QUIRK_HOST_SIGNALED_TIMELINE (1 << 2)
#define PN_QUIRK_PREFER_AFBC_READONLY (1 << 3)
#define PN_QUIRK_NO_NATIVE_BCN (1 << 4)
#define PN_QUIRK_NO_PLACED_MEMORY (1 << 5)
#define PN_QUIRK_SCALED_VERTEX_CVT (1 << 6)
#define PN_QUIRK_PANEL_REFRESH_CAP (1 << 7)
#endif
#ifndef PN_QUIRK_NO_D24_S8
#define PN_QUIRK_NO_D24_S8 (1 << 8)
#define PN_QUIRK_SMALL_PUSH_CONSTANTS (1 << 9)
#define PN_QUIRK_NO_SPARSE_BINDING (1 << 10)
#endif
#ifndef PN_QUIRK_NO_IMAGE_ALIASING
#define PN_QUIRK_NO_IMAGE_ALIASING (1 << 11)
#define PN_QUIRK_NO_SAMPLER_MINMAX (1 << 12)
#endif
#ifndef PN_QUIRK_NO_MIDPASS_SPLIT
#define PN_QUIRK_NO_MIDPASS_SPLIT (1 << 13)
#endif

#define VKA_BCN_MASK_ALL 0x7Fu
#define VKA_BCN_MASK_NONE 0x00u

typedef enum {
    VKA_TIER_LOW_MEM = 0,
    VKA_TIER_MID_RANGE = 1,
    VKA_TIER_HIGH_END = 2,
} vka_device_tier_t;

typedef enum {
    VKA_THERMAL_COOL = 0,
    VKA_THERMAL_WARM = 1,
    VKA_THERMAL_HOT = 2,
    VKA_THERMAL_CRITICAL = 3,
} vka_thermal_level_t;

typedef enum {
    VKA_MEM_PRESSURE_NORMAL = 0,
    VKA_MEM_PRESSURE_TIGHT = 1,
    VKA_MEM_PRESSURE_CRITICAL = 2,
} vka_mem_pressure_t;

typedef struct {
    vka_backend_class_t backend;
    vka_mem_strategy_t mem_strategy;
    uint32_t quirks;
    int bcn_native;
    int bcn_fallback;
    uint32_t recommended_flow_pct;
    uint32_t recommended_mult;
    int use_dummy_descriptor;
    int prefer_async_compute;
    int prefer_slab_aliasing;
    int prefer_afbc_readonly_layouts;
    int inited;
    uint8_t bcn_native_mask;
    uint8_t device_tier;
    uint32_t tex_cache_budget_mb;
    uint32_t staging_budget_mb;
    uint32_t packer_recommended_workers;
    uint32_t packer_mem_budget_mb;
    int shadow_cached;
    int dirty_chunk;
    int gw_rows;
    int ahb_alias, mem_lifetime, upload_mt_bcn;   // (mem_lifetime: DM_VK_MEM_LIFETIME's default, rt-memory's lifetime table deciding with the texture cache; upload_mt_bcn: DM_VK_UPLOAD_MT_BCN's)
} vka_hal_info_t;

typedef struct {
    int driver_id;
    uint32_t vendor_id;
    uint32_t device_id;
    uint32_t api_version;
    int placed;
    int fd_alias;
    int bcn_native;
    uint8_t bcn_native_mask;
    int bcn_mask_probed;
    uint8_t scaled_vertex_missing;
    int scaled_vertex_probed;
    int has_d24_s8;
    int has_sampler_minmax;
    int has_sparse_binding;
    uint32_t max_push_constants_size;
    uint32_t subgroup_size;
    uint32_t ram_total_mb;
    int has_occlusion_precise;   // occlusionQueryPrecise (PN_QUIRK_NO_OCCLUSION_PRECISE when 0)
} vka_hal_caps_in_t;

typedef struct {
    int32_t temp_c_tenths;
    uint8_t android_thermal_status;
    uint32_t avail_ram_mb;
    uint32_t total_ram_mb;
    uint32_t frame_ms_tenths;
    uint32_t target_frame_ms_tenths;
} vka_adapt_sample_t;

typedef struct {
    uint8_t thermal_level;
    uint8_t mem_pressure;
    uint32_t base_flow_pct;
    uint8_t consecutive_cool_ticks;
    uint8_t consecutive_relief_ticks;
} vka_adapt_state_t;

typedef struct {
    uint8_t thermal_level;
    uint8_t mem_pressure;
    uint32_t lsfg_flow_pct;
    uint32_t staging_burst_pct;
    uint8_t cache_trim_level;
    uint32_t gpu_floor_cap_pct;
    int pause_lsfg;
} vka_adapt_advice_t;

// Initializes HAL dispatch once during device init (reads runtime HAL force flags).
void vka_hal_init(int driver_id, uint32_t vendor_id, uint32_t api_version, int placed, int fd_alias, int bcn_native);
void vka_hal_init_caps(const vka_hal_caps_in_t *caps);
// Re-evaluates HAL memory strategy and BCn fallback overrides using saved probe state (used by conformance mode).
void vka_hal_reapply_overrides(int force_shadow, int force_bcn_fallback);

const vka_hal_info_t *vka_hal_get(void);
vka_backend_class_t vka_hal_backend(void);
vka_mem_strategy_t vka_hal_mem_strategy(void);
uint32_t vka_hal_quirks(void);
static inline int vka_hal_no_image_aliasing(void) {
    return (vka_hal_quirks() & PN_QUIRK_NO_IMAGE_ALIASING) != 0u;
}
static inline int vka_hal_no_midpass_split(void) {
    return (vka_hal_quirks() & PN_QUIRK_NO_MIDPASS_SPLIT) != 0u;
}
uint32_t vka_hal_recommended_flow_pct(void);
int vka_hal_bcn_native(void);
int vka_hal_bcn_fallback(void);
uint8_t vka_hal_bcn_mask(void);
int vka_hal_bcn_needs_fallback(int nvn_format);
uint8_t vka_hal_device_tier(void);
uint64_t vka_hal_tex_cache_cap_bytes(uint64_t mem_avail_bytes, int pressed);
uint32_t vka_hal_tex_cache_budget_mb(void);
// The HAL's default for DM_VK_SHADOW_CACHED: prefer host-cached ShadowBufferPool memory.
int vka_hal_shadow_cached(void);
// The HAL's default for DM_DIRTY_CHUNK: dirty-page checks skip chunks by their newest generation.
int vka_hal_dirty_chunk(void);
// The HAL's default for DM_VK_GW_ROWS: a done GPU write re-uploads only a buffer texture's rows it covers.
int vka_hal_gw_rows(void);
// The HAL's default for DM_VK_AHB_ALIAS on this driver, before the HAL is set up (device creation decides it, then probes)
int vka_hal_default_ahb_alias(int driver_id, uint32_t vendor_id);
void vka_hal_adapt_init(vka_adapt_state_t *state, uint32_t base_flow_pct);
int vka_hal_adapt_step(vka_adapt_state_t *state, const vka_adapt_sample_t *sample, vka_adapt_advice_t *out);
void vka_hal_live_adapt_tick(int android_thermal_status, uint32_t frame_ms_tenths, uint32_t target_frame_ms_tenths);
uint32_t vka_hal_live_lsfg_flow_pct(void);
int vka_hal_live_lsfg_paused(void);
uint8_t vka_hal_live_thermal(void);
uint32_t vka_hal_mem_avail_mb(void);
const char *vka_hal_backend_name(void);
const char *vka_hal_backend_name_of(int driver_id, uint32_t vendor_id);   // without a device (readiness)
const char *vka_hal_mem_strategy_name_of(int driver_id, uint32_t vendor_id, uint32_t api_version, int placed, int fd_alias);   // without a device (readiness)
const char *vka_hal_vulkan_impl(int driver_id);                         // "mesa:turnip", "mesa:panvk", "mesa:radv" or "native"
// Typed per-backend defaults of the driver-dependent switches (rt-gpu-hal PnBackendDefaults). Code outside the HAL reads these instead of the driver ID;
// a switch that is set still wins at its call site. vka_hal_defaults_init: once, in device setup, when the driver's properties are known
void vka_hal_defaults_init(int driver_id, uint32_t vendor_id, uint32_t driver_version, int adreno_740, int adreno_810);
const PnBackendDefaults *vka_hal_defaults(void);
// The driver build by name (rt-gpu-hal PnDriverProfile; 0 none): from driverInfo, once in device setup (vka_dev.c)
uint8_t vka_hal_driver_profile_init(int driver_id, const char *driver_info);
uint8_t vka_hal_driver_profile(void);
const char *vka_hal_mem_name(void);

// BC1-BC7 software fallback (vka_bcn_fallback.c)
int vka_bcn_is_nvn(int nvn_format);
int vka_bcn_fallback_decode(int nvn_format, uint32_t w, uint32_t h, uint32_t d,
                            const uint8_t *src, size_t src_row_bytes,
                            uint8_t *dst, size_t dst_row_bytes);
// The guest bytes a buffer <-> texture copy of a 4x4-block format reads: w x h texels (the region as the game gave it), nz slices, block_bytes 8 or 16.
// row / img: SetCopyRowStride / SetCopyImageStride (0 = tightly packed). Sets *row_out / *img_out to the strides used; 0 = an invalid copy (a row shorter than its blocks)
static inline uint64_t vka_bcn_copy_span(uint32_t block_bytes, uint32_t w, uint32_t h, uint32_t nz, uint64_t row, uint64_t img, uint64_t *row_out, uint64_t *img_out) {
    uint64_t bx = ((uint64_t)w + 3u) / 4u, by = ((uint64_t)h + 3u) / 4u, wb = bx * block_bytes;
    if (!w || !h || !nz || !block_bytes) return 0;
    if (!row) row = wb;
    if (!img) img = row * by;
    if (row < wb) return 0;
    if (row_out) *row_out = row;
    if (img_out) *img_out = img;
    return img * (nz - 1) + row * (by - 1) + wb;
}
// NVN BCn formats whose blocks decode alike, for a copy between two software-decoded textures (one class: their decoded texels are copied). An sRGB format is its UNORM
// twin (the view applies sRGB). BC1 RGB is BC1 RGBA: the same blocks, differing only in punch-through texels (index 3 of a 3-colour block), which RGB reads as opaque
// black and RGBA as transparent; the copied texels keep the source's alpha there. Any other pair decodes differently
static inline int vka_bcn_decode_class(int nvn_format) {
    int f = nvn_format;
    if (f >= 0x45 && f <= 0x48) f -= 4;
    else if (f == 0x4E) f = 0x4D;
    return f == 0x41 ? 0x42 : f;
}

#if defined(__ANDROID__) || defined(VKA_SHADOW_HOST_TEST)
// ShadowBufferPool (vka_shadow.c): zero overhead when vka_hal_mem_strategy() != VKA_MEM_SHADOW.
void vka_shadow_init(void);
int vka_shadow_on(void);
int vka_shadow_alloc(uintptr_t lo, uintptr_t hi, VkBuffer *buf, VkDeviceMemory *mem, VkDeviceAddress *bda, uint8_t **mapped_out);
void vka_shadow_free_seg(uintptr_t lo, uintptr_t hi, VkBuffer buf, VkDeviceMemory mem, uint8_t *mapped, int waited);
void vka_shadow_begin_sub(void);
void vka_shadow_note_read(uint64_t addr, uint64_t len);
void vka_shadow_note_read_all(void);
void vka_shadow_note_write(uint64_t addr, uint64_t len);
void vka_shadow_sync_pre(void);
void vka_shadow_mark_pending(uint64_t pending_fence);
int vka_shadow_commit(uint64_t fence);
void vka_shadow_discard(void);
void vka_shadow_sync_post(uint64_t fence);
void vka_shadow_stats(uint64_t *slabs, uint64_t *sync_calls, uint64_t *fast_skips, uint64_t *pages_copied, uint64_t *hot_chunks);
void vka_shadow_cap_prepare(void);
const uint8_t *vka_shadow_cap_page(uintptr_t addr, size_t len);
void vka_shadow_replay_reset(void);
#endif

#ifdef __cplusplus
}
#endif
