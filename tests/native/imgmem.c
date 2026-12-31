// SPDX-License-Identifier: GPL-3.0-only
// No driver needed. Track image bindings and inject failures at the Vulkan boundary.
#include <assert.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan_core.h>
#include "pn_vk_backend.h"

void vka_imem_set_next_kind(uint8_t);
VkResult vka_imem_bind(VkImage, uint32_t, const VkMemoryRequirements *, vka_imem *);
VkResult vka_imem_bind_zero(VkImage, uint32_t, const VkMemoryRequirements *, const void *, uint32_t, vka_imem *, int *);
VkResult vka_imem_bind_fam(VkImage, uint32_t, const VkMemoryRequirements *, uint64_t, const void *, uint32_t, vka_imem *, int *, uint64_t *);
int vka_imem_fam_use(const vka_imem *, VkBuffer *, uint64_t *);
uint64_t vka_imem_zbytes(void);
uint64_t vka_imem_zbytes_nolock(void);
void vka_imem_zowned(void);
void vka_imem_free(vka_imem *);
void vka_imem_trim(int);
void vka_imem_stats(char *, size_t);
uint64_t vka_imem_allocations(void);

static int required, preferred, fail_bind, fail_alloc, live, buffers, dedicated;
static uintptr_t serial;
static void unused(void) { abort(); }
static void requirements(VkDevice dev, const VkImageMemoryRequirementsInfo2 *in, VkMemoryRequirements2 *out) {
    assert(in->sType == VK_STRUCTURE_TYPE_IMAGE_MEMORY_REQUIREMENTS_INFO_2);
    assert(out->sType == VK_STRUCTURE_TYPE_MEMORY_REQUIREMENTS_2);
    VkMemoryDedicatedRequirements *d = out->pNext;
    assert(d->sType == VK_STRUCTURE_TYPE_MEMORY_DEDICATED_REQUIREMENTS);
    d->requiresDedicatedAllocation = required;
    d->prefersDedicatedAllocation = preferred;
}
static VkResult allocate(VkDevice dev, const VkMemoryAllocateInfo *a, const VkAllocationCallbacks *cb, VkDeviceMemory *m) {
    if (fail_alloc) { fail_alloc--; return VK_ERROR_OUT_OF_DEVICE_MEMORY; }
    const VkMemoryDedicatedAllocateInfo *d = a->pNext;
    if (d) assert(d->sType == VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO && d->image && !d->buffer);
    dedicated = d != NULL;
    *m = (VkDeviceMemory)++serial;
    live++;
    return VK_SUCCESS;
}
static VkResult bind_image(VkDevice d, VkImage img, VkDeviceMemory m, VkDeviceSize off) {
    assert(m && !(off % 256));
    return fail_bind ? VK_ERROR_OUT_OF_DEVICE_MEMORY : VK_SUCCESS;
}
static void release(VkDevice d, VkDeviceMemory m, const VkAllocationCallbacks *cb) {
    assert(m && live > 0);
    live--;
}
static VkResult create_buffer(VkDevice d, const VkBufferCreateInfo *info, const VkAllocationCallbacks *cb, VkBuffer *b) {
    assert(info->usage == VK_BUFFER_USAGE_TRANSFER_DST_BIT);
    *b = (VkBuffer)++serial;
    buffers++;
    return VK_SUCCESS;
}
static void destroy_buffer(VkDevice d, VkBuffer b, const VkAllocationCallbacks *cb) {
    assert(b && buffers > 0);
    buffers--;
}
static void buffer_req(VkDevice d, VkBuffer b, VkMemoryRequirements *r) {
    *r = (VkMemoryRequirements){256, 256, 1};
}
static VkResult bind_buffer(VkDevice d, VkBuffer b, VkDeviceMemory m, VkDeviceSize off) {
    return VK_SUCCESS;
}
static void init(void) {
    PnVkbTexHost host;
    PnVkbTexDevice device = {0};
    for (size_t i = 0; i < sizeof host; i += sizeof(PnVkbFn))
        memcpy((char *)&host + i, &(PnVkbFn){unused}, sizeof(PnVkbFn));
    for (size_t i = 0; i < sizeof device.fns; i += sizeof(PnVkbFn))
        memcpy((char *)&device.fns + i, &(PnVkbFn){unused}, sizeof(PnVkbFn));
    device.fns.allocate_memory = (PnVkbFn)allocate;
    device.fns.free_memory = (PnVkbFn)release;
    device.fns.bind_image_memory = (PnVkbFn)bind_image;
    device.fns.create_buffer = (PnVkbFn)create_buffer;
    device.fns.destroy_buffer = (PnVkbFn)destroy_buffer;
    device.fns.buffer_requirements = (PnVkbFn)buffer_req;
    device.fns.bind_buffer_memory = (PnVkbFn)bind_buffer;
    assert(pn_vkb_tex_init(&host, &device));
    pn_vkb_imgmem_device(UINT64_MAX, (PnVkbFn)requirements);
}

int main(void) {
    init();
    VkImage x = (VkImage)1, y = (VkImage)2;
    VkMemoryRequirements r = {513, 1024, 1};
    vka_imem a, b;
    vka_imem_set_next_kind(1);
    assert(!vka_imem_bind(x, 0, &r, &a) && a.blk && a.units == 3);
    assert(!vka_imem_bind(y, 0, &r, &b) && b.dm == a.dm && b.off == 1024);
    assert(vka_imem_allocations() == 1);
    vka_imem_free(&b);
    fail_bind = 1;
    assert(vka_imem_bind(y, 0, &r, &b) == VK_ERROR_OUT_OF_DEVICE_MEMORY && !b.dm);
    fail_bind = 0;
    vka_imem_free(&a);
    vka_imem_trim(1);
    assert(!live);
    fail_alloc = 1;
    assert(!vka_imem_bind(x, 0, &r, &a) && !a.blk && dedicated);
    vka_imem_free(&a);

    int fresh;
    assert(!vka_imem_bind_zero(x, 0, &r, "a", 1, &a, &fresh) && fresh);
    fail_bind = 1;
    assert(vka_imem_bind_zero(y, 0, &r, "a", 1, &b, &fresh) && !b.dm && !fresh);
    fail_bind = 0;
    assert(!vka_imem_bind_zero(y, 0, &r, "a", 1, &b, &fresh) && !fresh && a.dm == b.dm);
    vka_imem_zowned();
    vka_imem_free(&b);
    assert(vka_imem_zbytes_nolock() == r.size);
    vka_imem_free(&a);
    assert(!live && !vka_imem_zbytes());

    uint64_t grew, n;
    VkBuffer buffer;
    assert(!vka_imem_bind_fam(x, 0, &r, 4096, "b", 1, &a, &fresh, &grew) && fresh && grew == 4096);
    assert(vka_imem_fam_use(&a, &buffer, &n) == PN_MEM_IF_USE_ALL && buffer && n == 4096);
    assert(!vka_imem_bind_fam(y, 0, &r, 4096, "b", 1, &b, &fresh, &grew) && !fresh && !grew);
    assert(vka_imem_fam_use(&b, &buffer, &n) == PN_MEM_IF_USE_KEEP && !buffer && !n);
    assert(a.dm == b.dm && vka_imem_zbytes() == 4096 && vka_imem_zbytes_nolock() == 4096);
    vka_imem_free(&a);
    vka_imem_free(&b);
    assert(!live && !buffers && !vka_imem_zbytes_nolock());

    r.size = 4u << 20;
    required = 1;
    assert(vka_imem_bind_zero(x, 0, &r, "c", 1, &a, &fresh) == VK_ERROR_FEATURE_NOT_PRESENT);
    assert(!vka_imem_bind(x, 0, &r, &a) && dedicated);
    vka_imem_free(&a);
    assert(!live);
    required = 0;
    assert(!vka_imem_bind(x, 0, &r, &a) && !dedicated);
    VkDeviceMemory spare = a.dm;
    vka_imem_free(&a);
    int cached = live;
    int expected = !pn_mem_pool_zero_slack(pn_mem_pool_ram_tier(pn_mem_total_mb_cached()))
                   && !pn_hal_live_cache_trim();
    assert(cached == expected);
    required = 1;
    assert(!vka_imem_bind(y, 0, &r, &b) && dedicated && b.dm != spare);
    vka_imem_free(&b);
    assert(live == cached);
    required = 0;
    assert(!vka_imem_bind(y, 0, &r, &b) && (!cached || b.dm == spare));
    vka_imem_free(&b);
    vka_imem_trim(1);

    // The driver only prefers dedicated memory: an image alone gets it, whatever its size, and it is never another's
    preferred = 1;
    for (r.size = 513; r.size <= 4u << 20; r.size += (4u << 20) - 513) {
        assert(!live);
        assert(!vka_imem_bind(x, 0, &r, &a) && dedicated && !a.blk && !a.off);
        vka_imem_free(&a);
        assert(!live);
    }
    // Neither an image that prefers its own takes a spare, nor one that does not its dedicated memory
    r.size = 4u << 20;
    preferred = 0;
    assert(!vka_imem_bind(x, 0, &r, &a) && !dedicated);
    spare = a.dm;
    vka_imem_free(&a);
    preferred = 1;
    assert(!vka_imem_bind(y, 0, &r, &b) && dedicated && b.dm != spare);
    vka_imem_free(&b);
    assert(live == cached);
    preferred = 0;
    assert(!vka_imem_bind(y, 0, &r, &b) && (!cached || b.dm == spare));
    vka_imem_free(&b);
    vka_imem_trim(1);
    // A preference does not keep images from sharing
    preferred = 1;
    assert(!vka_imem_bind_zero(x, 0, &r, "d", 1, &a, &fresh) && fresh && !dedicated);
    assert(!vka_imem_bind_zero(y, 0, &r, "d", 1, &b, &fresh) && !fresh && a.dm == b.dm);
    vka_imem_free(&a);
    vka_imem_free(&b);
    assert(!vka_imem_bind_fam(x, 0, &r, r.size, "e", 1, &a, &fresh, &grew) && fresh && !dedicated);
    vka_imem_free(&a);
    preferred = 0;

    char stats[1024];
    vka_imem_stats(stats, sizeof stats);
    assert(*stats && !live && !vka_imem_allocations());
}
