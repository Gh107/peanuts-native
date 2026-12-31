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
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#include <vulkan/vulkan_core.h>
#include "nvn_obj.h"
#include "../tex/nvn_deswizzle.h"
#include "dmsh_abi_vk.h"
#include "pn_engine_config.h"
#include "pn_gpu_hal.h"
#include "pn_memory.h"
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
static void put_bytes(const uint8_t *p, size_t n) {
    uint64_t h = n, w;
    for (; n >= 8; p += 8, n -= 8) memcpy(&w, p, 8), h = (h ^ w) * 0x9e3779b97f4a7c15, h ^= h >> 29;
    for (; n; n--) h = (h ^ *p++) * 0x100000001b3;
    put64(h);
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
    if (strstr(text, "transcoder ready")) *strrchr(text, ',') = 0;   // (how long it took)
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
static uint32_t device_features;   // which device this process has: what it can do with a format is asked once
static int bcn_quirk;   // can come after the first use of a format
ELSEWHERE int vka_bcn_is_nvn(int f) { return f >= 0x41 && f <= 0x50; }
ELSEWHERE int vka_hal_bcn_needs_fallback(int f) { return vka_bcn_is_nvn(f) && bcn_quirk >> (f & 7) & 1; }
ELSEWHERE uint32_t vka_hal_quirks(void) { return bcn_quirk & 256 ? PN_QUIRK_NO_NATIVE_BCN : 0; }
ELSEWHERE int vka_hal_bcn_native(void) { return bcn_quirk >> 9 & 1; }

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

// Vulkan: each call is its number and its arguments; now and then one fails
static struct { VkPhysicalDevice pd; VkDevice dev; VkPhysicalDeviceProperties props; int minmax, push_desc, astc_4x4, astc_block_texel, uab, fstores, vstores, comp_ctl; VkDeviceSize sb_align; uint32_t qf, guest_type; VkQueue q; pthread_mutex_t qmu;
    VkInstance inst; int mem_budget; uint32_t local_type; VkPhysicalDeviceMemoryProperties memp; } V = {
    (VkPhysicalDevice)0x10, (VkDevice)0x20, .qf = 3, .q = (VkQueue)0x50, .qmu = PTHREAD_MUTEX_INITIALIZER};
static uint64_t ncalls, handles = 0x100, count[10];
static uint32_t fail_every;
static int steady;   // every memory type will do
static VkResult made(uint64_t *out, VkResult failure) {
    if (fail_every && ++ncalls % fail_every == 0) return failure;
    *out = ++handles;
    return VK_SUCCESS;
}
typedef struct { VkBuffer buf; VkDeviceSize off; uint8_t *ptr; } vka_span;
// Memory the GPU copies from: filled by the CPU, and read when the copy is recorded
enum { SCRATCH = 160 << 20 };
#define SCRATCH_BUFFER ((VkBuffer)0x70)
static uint8_t *scratch;
static uint64_t scratch_at;
static const struct { uint8_t bpb, bw, bh; } *uploading;   // the blocks of the image being filled
static void *zeros;
static void next_list(const void *next) {
    const VkImageFormatListCreateInfo *l = next;
    if (!l) { put(0); return; }
    put(l->sType);
    if (l->sType == VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_BINDING_FLAGS_CREATE_INFO) {
        const VkDescriptorSetLayoutBindingFlagsCreateInfo *f = next;
        for (uint32_t i = 0; i < f->bindingCount; i++) put(f->pBindingFlags[i]);
        return;
    }
    if (l->sType == VK_STRUCTURE_TYPE_SAMPLER_REDUCTION_MODE_CREATE_INFO) { put(((const VkSamplerReductionModeCreateInfo *)next)->reductionMode); return; }
    if (l->sType == VK_STRUCTURE_TYPE_IMAGE_COMPRESSION_CONTROL_EXT) {
        const VkImageCompressionControlEXT *c = next;
        next_list(c->pNext); put(c->flags); put(c->compressionControlPlaneCount);
        return;
    }
    if (l->sType == VK_STRUCTURE_TYPE_IMAGE_VIEW_USAGE_CREATE_INFO) { put(((const VkImageViewUsageCreateInfo *)next)->usage); return; }
    if (l->pNext) next_list(l->pNext);
    for (uint32_t i = 0; i < l->viewFormatCount; i++) put(l->pViewFormats[i]);
}
static void format_properties(VkPhysicalDevice pd, VkFormat f, VkFormatProperties *p) {
    uint32_t m = (f * 0x9e3779b1u) ^ (device_features * 0x85ebca77u);   // no part of the sums: how often it is asked is not
    m ^= m >> 15;
    VkFormatFeatureFlags image = (m & 7 ? 0x8001 : m >> 3 & 1 ? 0x8000 : 0) | (m >> 4 & 3 ? 0x1000 : 0) | (m >> 6 & 1 ? 0x10000 : 0) | (m >> 7 & 1 ? 2 : 0) | (m >> 12 & 3 ? 0x80 : 0) | (m >> 14 & 3 ? 0x400 : 0) | (m >> 16 & 3 ? 0x800 : 0);
    if (f >= VK_FORMAT_D16_UNORM && f <= VK_FORMAT_D32_SFLOAT_S8_UINT) image = (image & ~0x80u) | 0x200;
    if (f == VK_FORMAT_D24_UNORM_S8_UINT || f == VK_FORMAT_X8_D24_UNORM_PACK32) image = device_features & 1 ? 0 : 0x8201;
    *p = (VkFormatProperties){0, image, m >> 8 & 7 ? 0x18 : m >> 11 & 1 ? 0x8 : 0};
}
static VkResult image_format_properties(VkPhysicalDevice pd, VkFormat f, VkImageType t, VkImageTiling tiling, VkImageUsageFlags u, VkImageCreateFlags c, VkImageFormatProperties *p) {
    put(25);
    put(f); put(t); put(tiling); put(u); put(c);
    uint64_t m = mix(f ^ (uint64_t)u << 32 ^ (uint64_t)c << 44);
    *p = (VkImageFormatProperties){{16384, 16384, 2048}, m >> 7 & 7 ? 15 : 3, m >> 10 & 7 ? 2048 : 4, 1, 1u << 31};
    return m >> 13 & 3 ? VK_SUCCESS : VK_ERROR_FORMAT_NOT_SUPPORTED;
}
static void sparse_format_properties(VkPhysicalDevice pd, VkFormat f, VkImageType t, VkSampleCountFlagBits s, VkImageUsageFlags u, VkImageTiling tiling, uint32_t *n, VkSparseImageFormatProperties *p) {
    put(26);
    put(f); put(t); put(s); put(u); put(tiling); put64((uintptr_t)p);
    *n = (mix(f) >> 9 & 3) != 0;
}
static VkResult create_sampler(VkDevice d, const VkSamplerCreateInfo *i, const VkAllocationCallbacks *a, VkSampler *o) {
    // The bare one is of the pass that keeps a BC5 texture's content (contents.rs `unmix`), which the old C did not have: none here, so the image is cleared as
    // it was then. The conformance scenario tex.bc5_keep covers the pass.
    if (!i->pNext && !i->magFilter && !i->minFilter && !i->mipmapMode && !i->addressModeU && !i->addressModeV && !i->addressModeW && !i->compareEnable && !i->borderColor
        && i->mipLodBias == 0 && i->maxAnisotropy == 0 && i->minLod == 0 && i->maxLod == 0) return VK_ERROR_OUT_OF_HOST_MEMORY;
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
static uint32_t listed[10];   // the view formats of the last image
static VkResult create_image(VkDevice d, const VkImageCreateInfo *i, const VkAllocationCallbacks *a, VkImage *o) {
    put(14);
    memset(listed, 0, sizeof listed);
    for (const VkImageFormatListCreateInfo *l = i->pNext; l; l = l->pNext) if (l->sType == VK_STRUCTURE_TYPE_IMAGE_FORMAT_LIST_CREATE_INFO) memcpy(listed, l->pViewFormats, l->viewFormatCount * 4);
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
    *r = (VkMemoryRequirements){(m & 0xffffff) + 1, 256, steady ? 15 : (uint32_t)(m >> 32 & 15)};
}
static VkResult allocate_memory(VkDevice d, const VkMemoryAllocateInfo *i, const VkAllocationCallbacks *a, VkDeviceMemory *o) {
    put(17);
    put(i->sType); next_list(i->pNext); put64(i->allocationSize); put(i->memoryTypeIndex);
    return made((uint64_t *)o, VK_ERROR_OUT_OF_DEVICE_MEMORY);
}
static uint64_t gone;   // what is given back: in which order is no part of the sums
static void free_memory(VkDevice d, VkDeviceMemory v, const VkAllocationCallbacks *a) { gone += mix((uintptr_t)v); }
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
// Reading texels back: one buffer at a time, filled when the copy into it is submitted
static uint8_t *mapped;
static uint64_t mapped_size;
static uint32_t begun, waited;
static VkResult create_buffer(VkDevice d, const VkBufferCreateInfo *i, const VkAllocationCallbacks *a, VkBuffer *o) {
    put(40);
    put(i->sType); next_list(i->pNext); put(i->flags); put64(i->size); put(i->usage); put(i->sharingMode); put(i->queueFamilyIndexCount); put64((uintptr_t)i->pQueueFamilyIndices);
    if (!uploading) mapped_size = i->size;
    return made((uint64_t *)o, VK_ERROR_OUT_OF_DEVICE_MEMORY);
}
static void destroy_buffer(VkDevice d, VkBuffer v, const VkAllocationCallbacks *a) { gone += mix((uintptr_t)v); }
static void buffer_requirements(VkDevice d, VkBuffer v, VkMemoryRequirements *r) {
    put(41);
    put64((uintptr_t)v);
    uint64_t m = mix((uintptr_t)v);
    *r = (VkMemoryRequirements){(uploading ? 4 << 20 : mapped_size) + (m & 255), 256, steady || m >> 32 & 7 ? 15 : 14};
}
static VkResult bind_buffer_memory(VkDevice d, VkBuffer b, VkDeviceMemory m, VkDeviceSize off) {
    uint64_t unused;
    put(42);
    put64((uintptr_t)b); put64((uintptr_t)m); put64(off);
    return made(&unused, VK_ERROR_OUT_OF_DEVICE_MEMORY);
}
static VkResult map_memory(VkDevice d, VkDeviceMemory m, VkDeviceSize off, VkDeviceSize n, VkMemoryMapFlags f, void **p) {
    uint64_t unused;
    put(43);
    put64((uintptr_t)m); put64(off); put64(n); put(f);
    if (uploading) { *p = zeros = calloc(1, 4 << 20); return made(&unused, VK_ERROR_MEMORY_MAP_FAILED); }
    free(mapped);
    *p = mapped = malloc(mapped_size);
    return made(&unused, VK_ERROR_MEMORY_MAP_FAILED);
}
static void unmap_memory(VkDevice d, VkDeviceMemory m) { put(55); put64((uintptr_t)m); put_bytes(zeros, 4 << 20); free(zeros); }
static VkResult create_command_pool(VkDevice d, const VkCommandPoolCreateInfo *i, const VkAllocationCallbacks *a, VkCommandPool *o) {
    put(44);
    put(i->sType); next_list(i->pNext); put(i->flags); put(i->queueFamilyIndex);
    return made((uint64_t *)o, VK_ERROR_OUT_OF_HOST_MEMORY);
}
static VkResult allocate_command_buffers(VkDevice d, const VkCommandBufferAllocateInfo *i, VkCommandBuffer *o) {
    put(45);
    put(i->sType); next_list(i->pNext); put64((uintptr_t)i->commandPool); put(i->level); put(i->commandBufferCount);
    return made((uint64_t *)o, VK_ERROR_OUT_OF_HOST_MEMORY);
}
static VkResult create_fence(VkDevice d, const VkFenceCreateInfo *i, const VkAllocationCallbacks *a, VkFence *o) {
    put(46);
    put(i->sType); next_list(i->pNext); put(i->flags);
    return made((uint64_t *)o, VK_ERROR_OUT_OF_HOST_MEMORY);
}
static VkResult reset_fences(VkDevice d, uint32_t n, const VkFence *f) { put(47); put(n); put64((uintptr_t)*f); return VK_SUCCESS; }
static VkResult reset_command_buffer(VkCommandBuffer cb, VkCommandBufferResetFlags f) { put(48); put64((uintptr_t)cb); put(f); return VK_SUCCESS; }
static VkResult begin_command_buffer(VkCommandBuffer cb, const VkCommandBufferBeginInfo *i) {
    put(49);
    put64((uintptr_t)cb); put(i->sType); next_list(i->pNext); put(i->flags); put64((uintptr_t)i->pInheritanceInfo);
    begun++;
    return VK_SUCCESS;
}
static VkResult end_command_buffer(VkCommandBuffer cb) { put(50); put64((uintptr_t)cb); return VK_SUCCESS; }
static void put_layers(const VkImageSubresourceLayers *l) { put(l->aspectMask); put(l->mipLevel); put(l->baseArrayLayer); put(l->layerCount); }
static void put_offset(const VkOffset3D *o) { put(o->x); put(o->y); put(o->z); }
static void cmd_blit_image(VkCommandBuffer cb, VkImage s, VkImageLayout sl, VkImage d, VkImageLayout dl, uint32_t n, const VkImageBlit *b, VkFilter f) {
    put(51);
    put64((uintptr_t)cb); put64((uintptr_t)s); put(sl); put64((uintptr_t)d); put(dl); put(n); put(f);
    for (; n--; b++) { put_layers(&b->srcSubresource); put_offset(b->srcOffsets); put_offset(b->srcOffsets + 1); put_layers(&b->dstSubresource); put_offset(b->dstOffsets); put_offset(b->dstOffsets + 1); }
}
static void cmd_copy_image_to_buffer(VkCommandBuffer cb, VkImage i, VkImageLayout l, VkBuffer b, uint32_t n, const VkBufferImageCopy *c) {
    put(52);
    put64((uintptr_t)cb); put64((uintptr_t)i); put(l); put64((uintptr_t)b); put(n);
    for (; n--; c++) {
        put64(c->bufferOffset); put(c->bufferRowLength); put(c->bufferImageHeight); put_layers(&c->imageSubresource); put_offset(&c->imageOffset);
        put(c->imageExtent.width); put(c->imageExtent.height); put(c->imageExtent.depth);
    }
}
static void cmd_copy_image(VkCommandBuffer cb, VkImage s, VkImageLayout sl, VkImage d, VkImageLayout dl, uint32_t n, const VkImageCopy *c) {
    put(56);
    put64((uintptr_t)cb); put64((uintptr_t)s); put(sl); put64((uintptr_t)d); put(dl); put(n);
    for (; n--; c++) {
        put_layers(&c->srcSubresource); put_offset(&c->srcOffset); put_layers(&c->dstSubresource); put_offset(&c->dstOffset);
        put(c->extent.width); put(c->extent.height); put(c->extent.depth);
    }
}
static void cmd_clear_color_image(VkCommandBuffer cb, VkImage i, VkImageLayout l, const VkClearColorValue *v, uint32_t n, const VkImageSubresourceRange *r) {
    put(57);
    put64((uintptr_t)cb); put64((uintptr_t)i); put(l); put(n); put_range(r);
    for (int k = 0; k < 4; k++) put(v->uint32[k]);
}
static void cmd_clear_depth_image(VkCommandBuffer cb, VkImage i, VkImageLayout l, const VkClearDepthStencilValue *v, uint32_t n, const VkImageSubresourceRange *r) {
    put(58);
    put64((uintptr_t)cb); put64((uintptr_t)i); put(l); put(n); put_range(r); put_float(v->depth); put(v->stencil);
}
// Compute: what is bound counts where it is used, at the dispatch, not in which order it was bound
static struct { VkPipeline pipe; VkDescriptorSet set; uint32_t words[32]; } bound;
static VkResult create_set_layout(VkDevice d, const VkDescriptorSetLayoutCreateInfo *i, const VkAllocationCallbacks *a, VkDescriptorSetLayout *o) {
    put(70);
    put(i->sType); next_list(i->pNext); put(i->flags); put(i->bindingCount);
    for (uint32_t k = 0; k < i->bindingCount; k++) {
        const VkDescriptorSetLayoutBinding *b = i->pBindings + k;
        put(b->binding); put(b->descriptorType); put(b->descriptorCount); put(b->stageFlags); put64((uintptr_t)b->pImmutableSamplers);
    }
    return made((uint64_t *)o, VK_ERROR_OUT_OF_HOST_MEMORY);
}
static VkResult create_pipeline_layout(VkDevice d, const VkPipelineLayoutCreateInfo *i, const VkAllocationCallbacks *a, VkPipelineLayout *o) {
    put(71);
    put(i->sType); next_list(i->pNext); put(i->flags); put(i->setLayoutCount); put64((uintptr_t)*i->pSetLayouts); put(i->pushConstantRangeCount);
    put(i->pPushConstantRanges->stageFlags); put(i->pPushConstantRanges->offset); put(i->pPushConstantRanges->size);
    return made((uint64_t *)o, VK_ERROR_OUT_OF_HOST_MEMORY);
}
static VkResult create_shader_module(VkDevice d, const VkShaderModuleCreateInfo *i, const VkAllocationCallbacks *a, VkShaderModule *o) {
    put(72);
    put(i->sType); next_list(i->pNext); put(i->flags); put(i->codeSize % 4); put(i->pCode[0]);   // (SPIR-V; not which: a shader may change without the C it is called from)
    return made((uint64_t *)o, VK_ERROR_OUT_OF_HOST_MEMORY);
}
static VkResult create_compute_pipelines(VkDevice d, VkPipelineCache c, uint32_t n, const VkComputePipelineCreateInfo *i, const VkAllocationCallbacks *a, VkPipeline *o) {
    put(73);
    put(n); put(i->sType); next_list(i->pNext); put(i->flags); put(i->stage.sType); next_list(i->stage.pNext); put(i->stage.flags); put(i->stage.stage); put64((uintptr_t)i->stage.module);
    put_text(i->stage.pName); put64((uintptr_t)i->stage.pSpecializationInfo); put64((uintptr_t)i->layout); put64((uintptr_t)i->basePipelineHandle);
    return made((uint64_t *)o, VK_ERROR_OUT_OF_HOST_MEMORY);
}
static void destroy_set_layout(VkDevice d, VkDescriptorSetLayout v, const VkAllocationCallbacks *a) { gone += mix((uintptr_t)v); }
static void destroy_pipeline_layout(VkDevice d, VkPipelineLayout v, const VkAllocationCallbacks *a) { gone += mix((uintptr_t)v); }
static void destroy_shader_module(VkDevice d, VkShaderModule v, const VkAllocationCallbacks *a) { gone += mix((uintptr_t)v); }
static void destroy_pipeline(VkDevice d, VkPipeline v, const VkAllocationCallbacks *a) { gone += mix((uintptr_t)v); }
// A sub-buffer's descriptor offset is relative to its origin. Trace offsets in
// the original buffer's coordinates, as for the other generated copies.
static VkDeviceSize astc_src_origin;
static void bind_writes(uint32_t n, const VkWriteDescriptorSet *w) {
    uint32_t *o = bound.words;
    memset(bound.words, 0, sizeof bound.words);
    for (; n--; w++) {
        *o++ = w->sType; *o++ = w->pNext != NULL; *o++ = w->dstBinding; *o++ = w->dstArrayElement; *o++ = w->descriptorCount; *o++ = w->descriptorType;
        if (w->descriptorType == VK_DESCRIPTOR_TYPE_STORAGE_IMAGE) memcpy(o, &(uint64_t[]){(uintptr_t)w->pImageInfo->sampler, (uintptr_t)w->pImageInfo->imageView, w->pImageInfo->imageLayout}, 24);
        else {
            VkDescriptorBufferInfo info = *w->pBufferInfo;
            if (astc_src_origin && w->dstBinding == 0) {
                if (info.offset != 0) abort();
                info.offset += astc_src_origin;
            }
            memcpy(o, &info, sizeof info);
        }
        o += 6;
    }
}
static void cmd_push_descriptor_set(VkCommandBuffer cb, VkPipelineBindPoint p, VkPipelineLayout l, uint32_t set, uint32_t n, const VkWriteDescriptorSet *w) { bound.set = VK_NULL_HANDLE; bind_writes(n, w); }
static void cmd_bind_pipeline(VkCommandBuffer cb, VkPipelineBindPoint p, VkPipeline v) { put(p); bound.pipe = v; }
static void cmd_bind_descriptor_sets(VkCommandBuffer cb, VkPipelineBindPoint p, VkPipelineLayout l, uint32_t first, uint32_t n, const VkDescriptorSet *s, uint32_t nd, const uint32_t *dyn) { bound.set = *s; }
static void cmd_push_constants(VkCommandBuffer cb, VkPipelineLayout l, VkShaderStageFlags stages, uint32_t off, uint32_t n, const void *v) {
    put(74);
    put64((uintptr_t)l); put(stages); put(off); put(n);
    for (uint32_t k = 0; k < n / 4; k++) put(((const uint32_t *)v)[k]);
}
static void cmd_dispatch(VkCommandBuffer cb, uint32_t x, uint32_t y, uint32_t z) {
    put(75);
    put64((uintptr_t)cb); put(x); put(y); put(z); put64((uintptr_t)bound.pipe); put64((uintptr_t)bound.set);
    for (int k = 0; k < 32; k++) put(bound.words[k]);
    if (uploading) {   // the storage's blocks: the first binding, scratch
        uint64_t from[3];
        memcpy(from, bound.words + 6, 24);
        if (from[0] == 0x70) put_bytes(scratch + from[1], from[2]);
    }
    count[8]++;
}
static uint64_t nreads;
#ifdef NEW
static int pending_read;
#endif
static VkResult queue_submit(VkQueue q, uint32_t n, const VkSubmitInfo *i, VkFence f) {
    put(53);
    put64((uintptr_t)q); put(n); put(i->sType); next_list(i->pNext); put(i->waitSemaphoreCount); put(i->commandBufferCount); put64((uintptr_t)*i->pCommandBuffers); put(i->signalSemaphoreCount);
    put64((uintptr_t)f);
    if (nreads % 97 == 5) return VK_ERROR_OUT_OF_DEVICE_MEMORY;
    for (uint64_t k = 0; k < mapped_size; k++) mapped[k] = (uint8_t)(mix(k / 8 ^ nreads << 32) >> k % 8 * 8);
    return VK_SUCCESS;
}
static VkResult wait_for_fences(VkDevice d, uint32_t n, const VkFence *f, VkBool32 all, uint64_t ns) {
    put(54);
    put(n); put64((uintptr_t)*f); put(all); put64(ns);
    waited++;
    VkResult result = nreads % 89 == 7 ? VK_TIMEOUT : VK_SUCCESS;
#ifdef NEW
    pending_read = result == VK_TIMEOUT;
#endif
    return result;
}
static void cmd_pipeline_barrier(VkCommandBuffer cb, VkPipelineStageFlags src, VkPipelineStageFlags dst, VkDependencyFlags f, uint32_t nm, const VkMemoryBarrier *m, uint32_t nb,
                                 const VkBufferMemoryBarrier *b, uint32_t ni, const VkImageMemoryBarrier *i) {
    put(22);
    put64((uintptr_t)cb); put(src); put(dst); put(f); put(nm); put(nb); put(ni);
    for (; nm--; m++) { put(m->sType); put64((uintptr_t)m->pNext); put(m->srcAccessMask); put(m->dstAccessMask); }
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
        if (!uploading || b != SCRATCH_BUFFER) continue;
        __auto_type f = uploading;
        size_t row = (size_t)((c->bufferRowLength ? c->bufferRowLength : c->imageExtent.width) + f->bw - 1) / f->bw * f->bpb, wide = (size_t)(c->imageExtent.width + f->bw - 1) / f->bw * f->bpb;
        uint32_t down = (c->imageExtent.height + f->bh - 1) / f->bh, slice = ((c->bufferImageHeight ? c->bufferImageHeight : c->imageExtent.height) + f->bh - 1) / f->bh;
        for (uint32_t z = 0; z < c->imageExtent.depth; z++) for (uint32_t y = 0; y < down; y++) put_bytes(scratch + c->bufferOffset + (z * (size_t)slice + y) * row, wide);
    }
    count[5]++;
}
// The texture pool: its tables, and the memory the read IDs go through, which is the CPU's here
static VkPhysicalDeviceVulkan12Properties p12;   // the limits of a set that is updated after it is bound
static void properties2(VkPhysicalDevice pd, VkPhysicalDeviceProperties2 *p) {
    void *next = ((VkPhysicalDeviceVulkan12Properties *)p->pNext)->pNext;
    *(VkPhysicalDeviceVulkan12Properties *)p->pNext = p12;
    ((VkPhysicalDeviceVulkan12Properties *)p->pNext)->pNext = next;
}
static vka_span kept[2];
static int nkept, kept_fails;
static int vka_static(VkDeviceSize n, VkDeviceSize align, vka_span *s) {
    put(80);
    put64(n); put64(align);
    if (nkept == kept_fails - 1) return 0;
    *s = (vka_span){(VkBuffer)(uintptr_t)(0xa000 + nkept), align * 3, malloc(n)};
    memset(s->ptr, 0x55, n);
    kept[nkept++] = *s;
    return 1;
}
static VkResult create_descriptor_pool(VkDevice d, const VkDescriptorPoolCreateInfo *i, const VkAllocationCallbacks *a, VkDescriptorPool *o) {
    put(81);
    put(i->sType); next_list(i->pNext); put(i->flags); put(i->maxSets); put(i->poolSizeCount);
    for (uint32_t k = 0; k < i->poolSizeCount; k++) { put(i->pPoolSizes[k].type); put(i->pPoolSizes[k].descriptorCount); }
    return made((uint64_t *)o, VK_ERROR_OUT_OF_HOST_MEMORY);
}
static VkResult allocate_descriptor_sets(VkDevice d, const VkDescriptorSetAllocateInfo *i, VkDescriptorSet *o) {
    put(82);
    put(i->sType); next_list(i->pNext); put64((uintptr_t)i->descriptorPool); put(i->descriptorSetCount); put64((uintptr_t)*i->pSetLayouts);
    return made((uint64_t *)o, VK_ERROR_OUT_OF_POOL_MEMORY);
}
static void cmd_copy_buffer(VkCommandBuffer cb, VkBuffer from, VkBuffer to, uint32_t n, const VkBufferCopy *c) {
    put(83);
    put64((uintptr_t)cb); put64((uintptr_t)from); put64((uintptr_t)to); put(n); put64(c->srcOffset); put64(c->dstOffset); put64(c->size);
    memcpy(kept[1].ptr + (c->dstOffset - kept[1].off), kept[0].ptr + (c->srcOffset - kept[0].off), c->size);
}
static void cmd_fill_buffer(VkCommandBuffer cb, VkBuffer b, VkDeviceSize off, VkDeviceSize n, uint32_t v) {
    put(84);
    put64((uintptr_t)cb); put64((uintptr_t)b); put64(off); put64(n); put(v);
    memset(kept[0].ptr + (off - kept[0].off), (int)v, n);
}
static void update_descriptor_sets(VkDevice d, uint32_t n, const VkWriteDescriptorSet *w, uint32_t nc, const VkCopyDescriptorSet *c) {
    if (n && w->descriptorType == VK_DESCRIPTOR_TYPE_STORAGE_BUFFER) {
        bind_writes(n, w);
        if (n == 1) for (int k = 0; k < 32; k++) put(bound.words[k]);   // the pool reads' bitmap: bound for good
        return;
    }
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
    PFN_vkCreateBuffer vkCreateBuffer;
    PFN_vkDestroyBuffer vkDestroyBuffer;
    PFN_vkGetBufferMemoryRequirements vkGetBufferMemoryRequirements;
    PFN_vkBindBufferMemory vkBindBufferMemory;
    PFN_vkMapMemory vkMapMemory;
    PFN_vkCreateCommandPool vkCreateCommandPool;
    PFN_vkAllocateCommandBuffers vkAllocateCommandBuffers;
    PFN_vkCreateFence vkCreateFence;
    PFN_vkResetFences vkResetFences;
    PFN_vkResetCommandBuffer vkResetCommandBuffer;
    PFN_vkBeginCommandBuffer vkBeginCommandBuffer;
    PFN_vkEndCommandBuffer vkEndCommandBuffer;
    PFN_vkCmdBlitImage vkCmdBlitImage;
    PFN_vkCmdCopyImageToBuffer vkCmdCopyImageToBuffer;
    PFN_vkQueueSubmit vkQueueSubmit;
    PFN_vkWaitForFences vkWaitForFences;
    PFN_vkCreateDescriptorSetLayout vkCreateDescriptorSetLayout;
    PFN_vkDestroyDescriptorSetLayout vkDestroyDescriptorSetLayout;
    PFN_vkCreatePipelineLayout vkCreatePipelineLayout;
    PFN_vkDestroyPipelineLayout vkDestroyPipelineLayout;
    PFN_vkCreateShaderModule vkCreateShaderModule;
    PFN_vkDestroyShaderModule vkDestroyShaderModule;
    PFN_vkCreateComputePipelines vkCreateComputePipelines;
    PFN_vkDestroyPipeline vkDestroyPipeline;
    PFN_vkCmdPushDescriptorSetKHR vkCmdPushDescriptorSetKHR;
    PFN_vkCmdBindPipeline vkCmdBindPipeline;
    PFN_vkCmdBindDescriptorSets vkCmdBindDescriptorSets;
    PFN_vkCmdPushConstants vkCmdPushConstants;
    PFN_vkCmdDispatch vkCmdDispatch;
    PFN_vkGetPhysicalDeviceProperties2 vkGetPhysicalDeviceProperties2;
    PFN_vkCreateDescriptorPool vkCreateDescriptorPool;
    PFN_vkAllocateDescriptorSets vkAllocateDescriptorSets;
    PFN_vkCmdCopyBuffer vkCmdCopyBuffer;
    PFN_vkCmdFillBuffer vkCmdFillBuffer;
    PFN_vkGetPhysicalDeviceImageFormatProperties vkGetPhysicalDeviceImageFormatProperties;
    PFN_vkGetPhysicalDeviceSparseImageFormatProperties vkGetPhysicalDeviceSparseImageFormatProperties;
    PFN_vkUnmapMemory vkUnmapMemory;
    PFN_vkCmdCopyImage vkCmdCopyImage;
    PFN_vkCmdClearColorImage vkCmdClearColorImage;
    PFN_vkCmdClearDepthStencilImage vkCmdClearDepthStencilImage;
    PFN_vkGetInstanceProcAddr vkGetInstanceProcAddr;
} vk = {
    format_properties, create_sampler, create_buffer_view, destroy_buffer_view, create_image, destroy_image_, image_requirements, allocate_memory, free_memory, bind_image_memory,
    create_image_view, destroy_image_view, cmd_pipeline_barrier, cmd_copy_buffer_to_image, update_descriptor_sets, create_buffer, destroy_buffer, buffer_requirements,
    bind_buffer_memory, map_memory, create_command_pool, allocate_command_buffers, create_fence, reset_fences, reset_command_buffer, begin_command_buffer, end_command_buffer,
    cmd_blit_image, cmd_copy_image_to_buffer, queue_submit, wait_for_fences, create_set_layout, destroy_set_layout, create_pipeline_layout, destroy_pipeline_layout,
    create_shader_module, destroy_shader_module, create_compute_pipelines, destroy_pipeline, cmd_push_descriptor_set, cmd_bind_pipeline, cmd_bind_descriptor_sets, cmd_push_constants,
    cmd_dispatch, properties2, create_descriptor_pool, allocate_descriptor_sets, cmd_copy_buffer, cmd_fill_buffer, image_format_properties,
    sparse_format_properties, unmap_memory, cmd_copy_image, cmd_clear_color_image, cmd_clear_depth_image,
};
