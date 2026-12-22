// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What the texture code cut out of vka_tex.c and vka_tbuf.c uses of the replay, small enough to run without one (generate.py)
#define _GNU_SOURCE
#include <math.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <vulkan/vulkan_core.h>
#include "nvn_obj.h"
#include "dmsh_abi_vk.h"
#include "pn_engine_config.h"
#include "pn_texture.h"
#ifdef NEW
#include "pn_vk_backend.h"
#endif

// The check sum of all that is made: 32-bit words
static uint64_t sum = 0xcbf29ce484222325, said;   // the log lines have a sum of their own: they are in order among themselves, not among the Vulkan calls
static void put(uint32_t w) {
    sum = (sum ^ w) * 0x100000001b3;
    sum ^= sum >> 32;
}
static void put64(uint64_t w) { put((uint32_t)w); put((uint32_t)(w >> 32)); }
static void put_float(float f) {
    uint32_t w;
    memcpy(&w, &f, 4);
    put(w);
}
static void put_text(const char *s) {
    for (; *s; s++) put((uint8_t)*s);
    put(0);
}
static void log_line(char kind, const char *format, ...) {
    char text[1024];
    va_list a;
    va_start(a, format);
    vsnprintf(text, sizeof text, format, a);
    va_end(a);
    uint64_t calls = sum;
    sum = said;
    put(kind);
    put_text(text);
    said = sum;
    sum = calls;
}
#define VLOG(...) log_line('L', __VA_ARGS__)
#define VRED(...) log_line('R', __VA_ARGS__)
static int vka_red_repeat(void) { return 3; }
#define VRED_ONCE(...) do { static _Atomic int once_; if (atomic_fetch_add(&once_, 1) < vka_red_repeat()) VRED(__VA_ARGS__); } while (0)

// The configuration
static struct PnLiveControls live;
static struct PnLiveControls *vka_rt_live(void) { return &live; }
#define LIVE(f) atomic_load_explicit(&live.f, memory_order_relaxed)
#define TEX_LIVE_BOOL(f, def) ((int)LIVE(f))
#define TBUF_LIVE_BOOL(f, def) ((int)LIVE(f))
#define TBUF_LIVE_I32(f, def) ((int)LIVE(f))
#define TEX_DBG_LIVE_BOOL(bit, f, def) ((LIVE(debug_flags) & (bit)) && LIVE(f))
#define TEX_DBG_BIT_SAMP_LOG (UINT64_C(1) << 24)

// The replay around it. In it these are in other files than the code cut out: not inlined here either, for the times
#define ELSEWHERE static __attribute__((noinline))
static pthread_mutex_t g_tmu = PTHREAD_MUTEX_INITIALIZER;
typedef struct { VkFormat vk, view; uint8_t kind, srgb, bpb, bw, bh; } vka_fmt;
static uint64_t frame = 1, retire_fence = 1, memory_seed;
static _Atomic uint32_t vka_seg_gen;
static uint64_t mix(uint64_t x) {
    x = (x ^ memory_seed) * 0x9e3779b97f4a7c15;
    return x ^ x >> 29;
}
ELSEWHERE uint64_t vka_frame(void) { return frame; }
ELSEWHERE uint64_t vka_retire_fence(void) { return retire_fence; }
static struct { void (*done)(void *); void *arg; } pending[1 << 14];
static uint32_t npending;
static void run_pending(void) {
    for (uint32_t i = 0; i < npending; i++) pending[i].done(pending[i].arg);
    npending = 0;
}
ELSEWHERE void vka_after(uint64_t fence, void (*done)(void *), void *arg) {
    put(1);
    put64(fence);
    if (npending == sizeof pending / sizeof *pending) run_pending();
    pending[npending].done = done;
    pending[npending++].arg = arg;
}
static void vka_barrier_at(VkCommandBuffer cb, const char *file, int at) { put(2); put64((uintptr_t)cb); }
#define vka_barrier(cb) vka_barrier_at(cb, "", 0)
ELSEWHERE uint32_t vka_mem_type(uint32_t bits, VkMemoryPropertyFlags want, VkMemoryPropertyFlags avoid) {
    put(3);
    put(bits);
    put(want);
    put(avoid);
    return want ? (bits & 1 ? 0 : UINT32_MAX) : bits ? (uint32_t)__builtin_ctz(bits) : UINT32_MAX;
}
ELSEWHERE uint64_t vka_gpu_addr_run(uint64_t addr, uint64_t len, VkBuffer *buf, VkDeviceSize *off) {   // some memory is not placed, some only in part, some at an odd offset
    uint64_t m = mix(addr >> 16);
    *buf = (VkBuffer)(uintptr_t)(0x1000 + m % 7);
    *off = (addr & 0xfffff) + (m >> 8 & 15 ? 0 : 4);
    return m >> 16 & 15 ? len + (m >> 24 & 1) : m >> 20 & 1 ? 0 : len / 2;
}
static void vka_mem_describe(uint64_t addr, char *out, size_t n) { snprintf(out, n, "segment %llx", (unsigned long long)mix(addr)); }
static void vka_tex_gw_opaque(uint64_t addr, uint64_t n) { put(4); put64(addr); put64(n); }
static uint32_t device_features = 1;
static VkFormatFeatureFlags feats(VkFormat f) { put(5); return (f * device_features % 5 ? 0x1000 : 0) | (f * device_features % 3 ? 0x10000 : 0) | 1; }

// The registered buffer textures, by ID
enum { TEXTURES = 1024 };
static struct { uint64_t addr; uint32_t elems; int format; } textures[TEXTURES];
ELSEWHERE int vka_tex_id_buffer(int id, uint64_t *addr, uint32_t *elems, int *format) {
    if (id <= 0 || id >= TEXTURES || !textures[id].addr) return 0;
    *addr = textures[id].addr;
    *elems = textures[id].elems;
    *format = textures[id].format;
    return 1;
}
ELSEWHERE int vka_tex_id_is_buffer(int id) { return id > 0 && id < TEXTURES && textures[id].addr; }
ELSEWHERE int vka_fmt_of(int nf, vka_fmt *f) {
    static const vka_fmt known[] = {
        {VK_FORMAT_R32G32B32A32_SFLOAT, VK_FORMAT_R32G32B32A32_SFLOAT, 0, 0, 16, 1, 1}, {VK_FORMAT_R32_UINT, VK_FORMAT_R32_UINT, 1, 0, 4, 1, 1},
        {VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_SRGB, 0, 1, 4, 1, 1}, {VK_FORMAT_R8_UNORM, VK_FORMAT_R8_UNORM, 0, 0, 1, 1, 1},
        {VK_FORMAT_R16G16_SINT, VK_FORMAT_R16G16_SINT, 2, 0, 4, 1, 1}, {VK_FORMAT_BC1_RGBA_UNORM_BLOCK, VK_FORMAT_BC1_RGBA_SRGB_BLOCK, 0, 1, 8, 4, 4},
        {VK_FORMAT_D32_SFLOAT, VK_FORMAT_D32_SFLOAT, 3, 0, 4, 1, 1},
    };
    if ((unsigned)nf >= sizeof known / sizeof *known) return 0;
    *f = known[nf];
    return 1;
}

// Vulkan: each call is its number and its arguments; now and then one fails
static struct { VkPhysicalDevice pd; VkDevice dev; VkPhysicalDeviceProperties props; int minmax; } V = {(VkPhysicalDevice)0x10, (VkDevice)0x20};
static uint64_t ncalls, handles = 0x100, count[8];
static uint32_t fail_every;
static VkDescriptorSet g_set = (VkDescriptorSet)0x30;
static VkResult made(uint64_t *out, VkResult failure) {
    if (fail_every && ++ncalls % fail_every == 0) return failure;
    *out = ++handles;
    return VK_SUCCESS;
}
static void next_list(const void *next) {
    const VkImageFormatListCreateInfo *l = next;
    if (!l) { put(0); return; }
    put(l->sType);
    if (l->sType == VK_STRUCTURE_TYPE_SAMPLER_REDUCTION_MODE_CREATE_INFO) { put(((const VkSamplerReductionModeCreateInfo *)next)->reductionMode); return; }
    for (uint32_t i = 0; i < l->viewFormatCount; i++) put(l->pViewFormats[i]);
}
static void format_properties(VkPhysicalDevice pd, VkFormat f, VkFormatProperties *p) {
    put(10);
    put(f);
    *p = (VkFormatProperties){0, 0, (f + device_features) % 11 ? 0x18 : f % 2 ? 0x8 : 0};
}
static VkResult create_sampler(VkDevice d, const VkSamplerCreateInfo *i, const VkAllocationCallbacks *a, VkSampler *o) {
    put(11);
    put(i->sType); next_list(i->pNext); put(i->flags); put(i->magFilter); put(i->minFilter); put(i->mipmapMode); put(i->addressModeU); put(i->addressModeV); put(i->addressModeW);
    put_float(i->mipLodBias); put(i->anisotropyEnable); put_float(i->maxAnisotropy); put(i->compareEnable); put(i->compareOp); put_float(i->minLod); put_float(i->maxLod);
    put(i->borderColor); put(i->unnormalizedCoordinates);
    count[0]++;
    return made((uint64_t *)o, VK_ERROR_OUT_OF_HOST_MEMORY);
}
static VkResult create_buffer_view(VkDevice d, const VkBufferViewCreateInfo *i, const VkAllocationCallbacks *a, VkBufferView *o) {
    put(12);
    put(i->sType); next_list(i->pNext); put(i->flags); put64((uintptr_t)i->buffer); put(i->format); put64(i->offset); put64(i->range);
    count[1]++;
    return made((uint64_t *)o, VK_ERROR_OUT_OF_HOST_MEMORY);
}
static void destroy_buffer_view(VkDevice d, VkBufferView v, const VkAllocationCallbacks *a) { put(13); put64((uintptr_t)v); count[2]++; }
static VkResult create_image(VkDevice d, const VkImageCreateInfo *i, const VkAllocationCallbacks *a, VkImage *o) {
    put(14);
    put(i->sType); next_list(i->pNext); put(i->flags); put(i->imageType); put(i->format); put(i->extent.width); put(i->extent.height); put(i->extent.depth); put(i->mipLevels);
    put(i->arrayLayers); put(i->samples); put(i->tiling); put(i->usage); put(i->sharingMode); put(i->queueFamilyIndexCount); put64((uintptr_t)i->pQueueFamilyIndices);
    put(i->initialLayout);
    count[3]++;
    return made((uint64_t *)o, VK_ERROR_FORMAT_NOT_SUPPORTED);
}
static void destroy_image_(VkDevice d, VkImage v, const VkAllocationCallbacks *a) { put(15); put64((uintptr_t)v); count[4]++; }
static void image_requirements(VkDevice d, VkImage v, VkMemoryRequirements *r) {
    put(16);
    put64((uintptr_t)v);
    uint64_t m = mix((uintptr_t)v);
    *r = (VkMemoryRequirements){(m & 0xffffff) + 1, 256, (uint32_t)(m >> 32 & 15)};
}
static VkResult allocate_memory(VkDevice d, const VkMemoryAllocateInfo *i, const VkAllocationCallbacks *a, VkDeviceMemory *o) {
    put(17);
    put(i->sType); next_list(i->pNext); put64(i->allocationSize); put(i->memoryTypeIndex);
    return made((uint64_t *)o, VK_ERROR_OUT_OF_DEVICE_MEMORY);
}
static void free_memory(VkDevice d, VkDeviceMemory v, const VkAllocationCallbacks *a) { put(18); put64((uintptr_t)v); }
static VkResult bind_image_memory(VkDevice d, VkImage i, VkDeviceMemory m, VkDeviceSize off) {
    uint64_t unused;
    put(19);
    put64((uintptr_t)i); put64((uintptr_t)m); put64(off);
    return made(&unused, VK_ERROR_OUT_OF_DEVICE_MEMORY);
}
static void put_range(const VkImageSubresourceRange *r) { put(r->aspectMask); put(r->baseMipLevel); put(r->levelCount); put(r->baseArrayLayer); put(r->layerCount); }
static VkResult create_image_view(VkDevice d, const VkImageViewCreateInfo *i, const VkAllocationCallbacks *a, VkImageView *o) {
    put(20);
    put(i->sType); next_list(i->pNext); put(i->flags); put64((uintptr_t)i->image); put(i->viewType); put(i->format); put(i->components.r); put(i->components.g); put(i->components.b);
    put(i->components.a); put_range(&i->subresourceRange);
    return made((uint64_t *)o, VK_ERROR_OUT_OF_HOST_MEMORY);
}
static void destroy_image_view(VkDevice d, VkImageView v, const VkAllocationCallbacks *a) { put(21); put64((uintptr_t)v); }
static void cmd_pipeline_barrier(VkCommandBuffer cb, VkPipelineStageFlags src, VkPipelineStageFlags dst, VkDependencyFlags f, uint32_t nm, const VkMemoryBarrier *m, uint32_t nb,
                                 const VkBufferMemoryBarrier *b, uint32_t ni, const VkImageMemoryBarrier *i) {
    put(22);
    put64((uintptr_t)cb); put(src); put(dst); put(f); put(nm); put(nb); put(ni);
    for (; ni--; i++) {
        put(i->sType); put64((uintptr_t)i->pNext); put(i->srcAccessMask); put(i->dstAccessMask); put(i->oldLayout); put(i->newLayout); put(i->srcQueueFamilyIndex);
        put(i->dstQueueFamilyIndex); put64((uintptr_t)i->image); put_range(&i->subresourceRange);
    }
}
static void cmd_copy_buffer_to_image(VkCommandBuffer cb, VkBuffer b, VkImage i, VkImageLayout l, uint32_t n, const VkBufferImageCopy *c) {
    put(23);
    put64((uintptr_t)cb); put64((uintptr_t)b); put64((uintptr_t)i); put(l); put(n);
    for (; n--; c++) {
        put64(c->bufferOffset); put(c->bufferRowLength); put(c->bufferImageHeight); put(c->imageSubresource.aspectMask); put(c->imageSubresource.mipLevel);
        put(c->imageSubresource.baseArrayLayer); put(c->imageSubresource.layerCount); put(c->imageOffset.x); put(c->imageOffset.y); put(c->imageOffset.z);
        put(c->imageExtent.width); put(c->imageExtent.height); put(c->imageExtent.depth);
    }
    count[5]++;
}
static void update_descriptor_sets(VkDevice d, uint32_t n, const VkWriteDescriptorSet *w, uint32_t nc, const VkCopyDescriptorSet *c) {
    put(24);
    put(n);
    for (; n--; w++) {
        put64((uintptr_t)w->dstSet); put(w->dstBinding); put(w->dstArrayElement); put(w->descriptorCount); put(w->descriptorType); put64((uintptr_t)w->pImageInfo->sampler);
        put64((uintptr_t)w->pImageInfo->imageView); put(w->pImageInfo->imageLayout);
    }
}
static const struct {
    PFN_vkGetPhysicalDeviceFormatProperties vkGetPhysicalDeviceFormatProperties;
    PFN_vkCreateSampler vkCreateSampler;
    PFN_vkCreateBufferView vkCreateBufferView;
    PFN_vkDestroyBufferView vkDestroyBufferView;
    PFN_vkCreateImage vkCreateImage;
    PFN_vkDestroyImage vkDestroyImage;
    PFN_vkGetImageMemoryRequirements vkGetImageMemoryRequirements;
    PFN_vkAllocateMemory vkAllocateMemory;
    PFN_vkFreeMemory vkFreeMemory;
    PFN_vkBindImageMemory vkBindImageMemory;
    PFN_vkCreateImageView vkCreateImageView;
    PFN_vkDestroyImageView vkDestroyImageView;
    PFN_vkCmdPipelineBarrier vkCmdPipelineBarrier;
    PFN_vkCmdCopyBufferToImage vkCmdCopyBufferToImage;
    PFN_vkUpdateDescriptorSets vkUpdateDescriptorSets;
} vk = {
    format_properties, create_sampler, create_buffer_view, destroy_buffer_view, create_image, destroy_image_, image_requirements, allocate_memory, free_memory, bind_image_memory,
    create_image_view, destroy_image_view, cmd_pipeline_barrier, cmd_copy_buffer_to_image, update_descriptor_sets,
};
#ifndef NEW   // crates/rt-texture/src/views.rs, Rust before this part was
int32_t pn_tex_sampler_pin(bool mip, float lo, float hi, bool draw) {
    if (mip) return lo == hi && lo >= 0 && lo <= 15 && lo == truncf(lo) ? (int32_t)lo : -1;
    if (!draw || lo != lo || (lo >= 0.5f && lo < 31 && lo - truncf(lo) == 0.5f)) return -1;
    return (int32_t)roundf(lo < 0 ? 0 : lo > 31 ? 31 : lo);
}
uint32_t pn_tex_filter_feature(uint8_t min, uint8_t mag, float aniso, uint8_t reduction, uint8_t compare, int32_t minmax) {
    if ((min == 0 || min == 2) && mag != 1 && !(aniso > 1)) return 0;
    return minmax && (reduction == 1 || reduction == 2) ? 0x10000 : compare == 1 ? 0 : 0x1000;
}
uint8_t pn_tex_nearest_min(uint8_t min) { return min >= 2 ? 2 : 0; }
#endif
