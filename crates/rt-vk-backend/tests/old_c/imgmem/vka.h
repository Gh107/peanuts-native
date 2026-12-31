// SPDX-License-Identifier: GPL-3.0-only
// What archive/c-reference/engine/gfx/vk_android/vka_imgmem.c takes from the replay's vka.h, for compare_imgmem.c
#pragma once
#include <pthread.h>
#include <stdatomic.h>
#include <string.h>
#include <vulkan/vulkan_core.h>
#include "pn_texture.h"
static struct {
    PFN_vkAllocateMemory vkAllocateMemory; PFN_vkFreeMemory vkFreeMemory; PFN_vkBindImageMemory vkBindImageMemory;
    PFN_vkCreateBuffer vkCreateBuffer; PFN_vkDestroyBuffer vkDestroyBuffer; PFN_vkBindBufferMemory vkBindBufferMemory;
    PFN_vkGetBufferMemoryRequirements vkGetBufferMemoryRequirements; PFN_vkGetImageMemoryRequirements2 vkGetImageMemoryRequirements2;
} vk;
static struct { VkDevice dev; uint64_t max_alloc; } V;
#define VRED_ONCE(...) abort()   // memory given back twice: not in these runs
