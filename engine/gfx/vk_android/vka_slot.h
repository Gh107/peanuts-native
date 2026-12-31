#pragma once
#include "vka.h"

// A shared pool belongs to its earlier slots. Allocate the command buffer last so
// any failure can unwind without freeing a buffer from someone else's pool.
static inline int vka_slot_create(VkCommandPool *pool, VkCommandBuffer *cb, VkFence *fence,
                                  VkSemaphore *acq, VkFence *acqf) {
    VkCommandPool local = *pool;
    VkCommandBuffer cmd;
    VkFence ready, acquired;
    VkSemaphore available;
    VkCommandPoolCreateInfo pi = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
        .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, .queueFamilyIndex = V.qf};
    VkFenceCreateInfo fi = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, .flags = VK_FENCE_CREATE_SIGNALED_BIT};
    VkSemaphoreCreateInfo si = {VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
    if (!local && vk.vkCreateCommandPool(V.dev, &pi, NULL, &local)) return 0;
    VkCommandBufferAllocateInfo ai = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = local, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
    if (vk.vkCreateFence(V.dev, &fi, NULL, &ready)) goto fail_pool;
    if (acq) {
        if (vk.vkCreateSemaphore(V.dev, &si, NULL, &available)) goto fail_ready;
        fi.flags = 0;
        if (vk.vkCreateFence(V.dev, &fi, NULL, &acquired)) goto fail_sem;
    }
    if (vk.vkAllocateCommandBuffers(V.dev, &ai, &cmd)) goto fail_acquire;
    *pool = local;
    *fence = ready;
    if (acq) { *acq = available; *acqf = acquired; }
    *cb = cmd;
    return 1;
fail_acquire:
    if (acq) vk.vkDestroyFence(V.dev, acquired, NULL);
fail_sem:
    if (acq) vk.vkDestroySemaphore(V.dev, available, NULL);
fail_ready:
    vk.vkDestroyFence(V.dev, ready, NULL);
fail_pool:
    if (!*pool) vk.vkDestroyCommandPool(V.dev, local, NULL);
    return 0;
}
