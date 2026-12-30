// Guest memory's Vulkan side is crates/rt-vk-backend's (src/memory/segment.rs, and alias.rs for exported memory the host maps over the guest's pages itself): here a device
// is put into the form it takes, the replay's (vka_mem.c, vka_dev.c) or one that is only being looked at (rt-vk-backend diag/host/readiness.rs)
#pragma once
#include <unistd.h>   // (gettid, for vka_dev.c)
#include "../../include/pn_vk_backend.h"
#if defined(__ANDROID__)
#include <android/hardware_buffer.h>
#endif

static inline VkBufferUsageFlags vka_guest_usage(int bda) {
    enum { ALL = VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT | VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT |
           VK_BUFFER_USAGE_INDEX_BUFFER_BIT | VK_BUFFER_USAGE_VERTEX_BUFFER_BIT | VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT |
           VK_BUFFER_USAGE_UNIFORM_TEXEL_BUFFER_BIT | VK_BUFFER_USAGE_STORAGE_TEXEL_BUFFER_BIT };
    _Static_assert(ALL == PN_VKB_GUEST_USAGE, "the buffers the probes make are the replay's");
    return ALL | (bda ? VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT : 0);
}

// ahb: exported memory comes from AHardwareBuffers (DM_VK_AHB_ALIAS), which needs the AHB and foreign-queue extensions (vka_dev.c)
static PnVkbSegDevice vka_seg_device(const vka_fns *f, VkPhysicalDevice pd, VkDevice dev, const VkPhysicalDeviceMemoryProperties *mp, uint32_t guest_type, int bda, int ahb) {
#define FN(name) (PnVkbFn)f->name
    return (PnVkbSegDevice){
        .device = dev, .physical = pd, .memory = mp, .guest_type = guest_type, .addresses = bda != 0, .hardware_buffers = ahb != 0,
#if defined(__ANDROID__)
        .hardware_buffer = {.allocate = (int (*)(const void *, void **))AHardwareBuffer_allocate, .release = (void (*)(void *))AHardwareBuffer_release,
                            .send_handle = (int (*)(const void *, int))AHardwareBuffer_sendHandleToUnixSocket},
#endif
        .fns = {.proc_address = FN(vkGetDeviceProcAddr), .create_buffer = FN(vkCreateBuffer), .destroy_buffer = FN(vkDestroyBuffer), .buffer_requirements = FN(vkGetBufferMemoryRequirements),
                .allocate_memory = FN(vkAllocateMemory), .free_memory = FN(vkFreeMemory), .bind_buffer_memory = FN(vkBindBufferMemory), .map_memory = FN(vkMapMemory),
                .unmap_memory = FN(vkUnmapMemory), .map_placed = FN(vkMapMemory2KHR), .unmap_placed = FN(vkUnmapMemory2KHR), .buffer_address = FN(vkGetBufferDeviceAddress),
                .memory_fd = FN(vkGetMemoryFdKHR), .external_buffer = FN(vkGetPhysicalDeviceExternalBufferProperties)},
    };
#undef FN
}

static inline int vka_fd_enabled(void) {
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG && defined(__ANDROID__)
    return vka_rt_fd_alias_enabled();
#else
    return 1;
#endif
}

static inline int vka_fd_probe(const vka_fns *f, VkPhysicalDevice pd, VkDevice dev, const VkPhysicalDeviceMemoryProperties *mp, int bda, int ahb, char *why, size_t whyn) {
    const PnVkbSegDevice d = vka_seg_device(f, pd, dev, mp, UINT32_MAX, bda, ahb);
    return pn_vkb_alias_works(&d, why, whyn);
}
