// Multi-GPU HAL dispatch, ShadowBufferPool interface, and BC1-BC7 software fallback interface.
#pragma once

#include <stddef.h>
#include <stdint.h>

#if defined(__ANDROID__)
#ifndef VK_NO_PROTOTYPES
#define VK_NO_PROTOTYPES 1
#endif
#include <vulkan/vulkan_core.h>
#endif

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
} vka_backend_class_t;

typedef enum {
    VKA_MEM_PLACED = 0,
    VKA_MEM_FD_ALIAS,
    VKA_MEM_SHADOW,
} vka_mem_strategy_t;

// Initializes HAL dispatch once during device init (reads DM_VK_FORCE_SHADOW and DM_VK_FORCE_BCN_FALLBACK).
void vka_hal_init(int driver_id, uint32_t vendor_id, uint32_t api_version, int placed, int fd_alias, int bcn_native);
// Re-evaluates HAL memory strategy and BCn fallback overrides using saved probe state (used by conformance mode).
void vka_hal_reapply_overrides(int force_shadow, int force_bcn_fallback);

vka_backend_class_t vka_hal_backend(void);
vka_mem_strategy_t vka_hal_mem_strategy(void);
int vka_hal_bcn_native(void);
int vka_hal_bcn_fallback(void);
const char *vka_hal_backend_name(void);
const char *vka_hal_mem_name(void);

// BC1-BC7 software fallback (vka_bcn_fallback.c)
int vka_bcn_is_nvn(int nvn_format);
int vka_bcn_fallback_decode(int nvn_format, uint32_t w, uint32_t h, uint32_t d,
                            const uint8_t *src, size_t src_row_bytes,
                            uint8_t *dst, size_t dst_row_bytes);

#if defined(__ANDROID__)
int vka_bcn_fallback_vkfmt(int nvn_format, VkFormat *vk_out, VkFormat *view_out, uint8_t *srgb_out, uint8_t *bpb_out);

// ShadowBufferPool (vka_shadow.c): zero overhead when vka_hal_mem_strategy() != VKA_MEM_SHADOW.
void vka_shadow_init(void);
int vka_shadow_on(void);
int vka_shadow_alloc(uintptr_t lo, uintptr_t hi, VkBuffer *buf, VkDeviceMemory *mem, VkDeviceAddress *bda, uint8_t **mapped_out);
void vka_shadow_free_seg(uintptr_t lo, uintptr_t hi, VkBuffer buf, VkDeviceMemory mem, uint8_t *mapped, int waited);
void vka_shadow_note_read(uint64_t addr, uint64_t len);
void vka_shadow_note_read_all(void);
void vka_shadow_note_write(uint64_t addr, uint64_t len);
void vka_shadow_sync_pre(void);
void vka_shadow_mark_pending(uint64_t pending_fence);
int vka_shadow_commit(uint64_t fence);
void vka_shadow_discard(void);
void vka_shadow_sync_post(uint64_t fence);
#endif

#ifdef __cplusplus
}
#endif
