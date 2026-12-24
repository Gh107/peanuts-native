// SPDX-License-Identifier: GPL-3.0-only
#pragma once
#define _GNU_SOURCE
#define VK_NO_PROTOTYPES
#include <vulkan/vulkan_core.h>
#include <assert.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include <sys/mman.h>
#include <unistd.h>
typedef struct {
    PFN_vkGetDeviceProcAddr vkGetDeviceProcAddr;
    PFN_vkCreateBuffer vkCreateBuffer;
    PFN_vkDestroyBuffer vkDestroyBuffer;
    PFN_vkGetBufferMemoryRequirements vkGetBufferMemoryRequirements;
    PFN_vkAllocateMemory vkAllocateMemory;
    PFN_vkFreeMemory vkFreeMemory;
    PFN_vkBindBufferMemory vkBindBufferMemory;
    PFN_vkMapMemory vkMapMemory;
    PFN_vkUnmapMemory vkUnmapMemory;
    PFN_vkMapMemory2KHR vkMapMemory2KHR;
    PFN_vkUnmapMemory2KHR vkUnmapMemory2KHR;
    PFN_vkGetBufferDeviceAddress vkGetBufferDeviceAddress;
    PFN_vkGetMemoryFdKHR vkGetMemoryFdKHR;
    PFN_vkGetPhysicalDeviceExternalBufferProperties vkGetPhysicalDeviceExternalBufferProperties;
} vka_fns;
#include "engine/gfx/vk_android/vka_fd_alias.h"

static int buffers, memories, maps, unmaps;
static const size_t size = 65536;
static VkResult create(VkDevice d, const VkBufferCreateInfo *i, const VkAllocationCallbacks *a, VkBuffer *o) {
    buffers++;
    *o = (VkBuffer)1;
    return 0;
}
static void destroy(VkDevice d, VkBuffer b, const VkAllocationCallbacks *a) { buffers--; }
static void req(VkDevice d, VkBuffer b, VkMemoryRequirements *r) { *r = (VkMemoryRequirements){size, 4096, 1}; }
static VkResult bind(VkDevice d, VkBuffer b, VkDeviceMemory m, VkDeviceSize o) { return 0; }
