// Multi-GPU HAL backend classification, memory strategy selection, and BCn fallback toggle.
#if defined(__ANDROID__) || defined(VKA_HAL_HOST_TEST)
#include "vka_hal.h"
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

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
static int g_init_driver_id;
static uint32_t g_init_vendor_id, g_init_api_version;
static int g_init_placed, g_init_fd_alias, g_init_bcn_native;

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

static int env_truthy(const char *s) {
    return s && s[0] && strcmp(s, "0") != 0;
}

void vka_hal_init(int driver_id, uint32_t vendor_id, uint32_t api_version, int placed, int fd_alias, int bcn_native) {
    g_init_driver_id = driver_id;
    g_init_vendor_id = vendor_id;
    g_init_api_version = api_version;
    g_init_placed = placed;
    g_init_fd_alias = fd_alias;
    g_init_bcn_native = bcn_native ? 1 : 0;
    atomic_store_explicit(&g_hal_inited, 1, memory_order_release);

    vka_backend_class_t backend = classify_backend(driver_id, vendor_id, api_version);
    int force_shadow = env_truthy(getenv("DM_VK_FORCE_SHADOW"));
    int force_bcn_fb = env_truthy(getenv("DM_VK_FORCE_BCN_FALLBACK"));

    vka_mem_strategy_t mem = force_shadow ? VKA_MEM_SHADOW
                           : placed       ? VKA_MEM_PLACED
                           : fd_alias     ? VKA_MEM_FD_ALIAS
                                          : VKA_MEM_SHADOW;
    int bcn_nat = bcn_native ? 1 : 0;
    int bcn_fb = (!bcn_nat || force_bcn_fb) ? 1 : 0;

    atomic_store_explicit(&g_hal_backend, (int)backend, memory_order_release);
    atomic_store_explicit(&g_hal_mem, (int)mem, memory_order_release);
    atomic_store_explicit(&g_hal_bcn_native, bcn_nat, memory_order_release);
    atomic_store_explicit(&g_hal_bcn_fb, bcn_fb, memory_order_release);

#if defined(__ANDROID__)
    VLOG("hal: backend=%s memory=%s bcn=%s",
         vka_hal_backend_name(),
         vka_hal_mem_name(),
         force_bcn_fb ? "software-forced" : (!bcn_nat ? "software" : "native"));
#endif
}

void vka_hal_reapply_overrides(int force_shadow, int force_bcn_fallback) {
    if (!atomic_load_explicit(&g_hal_inited, memory_order_acquire)) return;
    vka_mem_strategy_t mem = force_shadow ? VKA_MEM_SHADOW
                           : g_init_placed ? VKA_MEM_PLACED
                           : g_init_fd_alias ? VKA_MEM_FD_ALIAS
                                             : VKA_MEM_SHADOW;
    int bcn_fb = (!g_init_bcn_native || force_bcn_fallback) ? 1 : 0;
    atomic_store_explicit(&g_hal_mem, (int)mem, memory_order_release);
    atomic_store_explicit(&g_hal_bcn_fb, bcn_fb, memory_order_release);
#if defined(__ANDROID__)
    vka_shadow_init();
    VLOG("hal: overrides memory=%s bcn=%s",
         vka_hal_mem_name(),
         force_bcn_fallback ? "software-forced" : (!g_init_bcn_native ? "software" : "native"));
#endif
}

vka_backend_class_t vka_hal_backend(void) {
    return (vka_backend_class_t)atomic_load_explicit(&g_hal_backend, memory_order_acquire);
}

vka_mem_strategy_t vka_hal_mem_strategy(void) {
    return (vka_mem_strategy_t)atomic_load_explicit(&g_hal_mem, memory_order_acquire);
}

int vka_hal_bcn_native(void) {
    return atomic_load_explicit(&g_hal_bcn_native, memory_order_acquire);
}

int vka_hal_bcn_fallback(void) {
    return atomic_load_explicit(&g_hal_bcn_fb, memory_order_acquire);
}

const char *vka_hal_backend_name(void) {
    switch (vka_hal_backend()) {
    case VKA_BACKEND_TURNIP: return "TurnipAdreno";
    case VKA_BACKEND_QUALCOMM_STOCK: return "QualcommStock";
    case VKA_BACKEND_MALI_STOCK: return "MaliStock";
    case VKA_BACKEND_MALI_PANVK: return "MaliPanVk";
    case VKA_BACKEND_XCLIPSE: return "XclipseRadv";
    case VKA_BACKEND_GENERIC_FALLBACK: default: return "GenericFallback";
    }
}

const char *vka_hal_mem_name(void) {
    switch (vka_hal_mem_strategy()) {
    case VKA_MEM_PLACED: return "PlacedMap";
    case VKA_MEM_FD_ALIAS: return "ExportedAlias";
    case VKA_MEM_SHADOW: default: return "ShadowBufferPool";
    }
}
#endif
