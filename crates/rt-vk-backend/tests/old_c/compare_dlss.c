// SPDX-License-Identifier: GPL-3.0-only
// The FSR 1 and GSR2 stand-ins of NVN2's DLSS (src/diag/host/dlss.rs) on a made-up Vulkan: prints each Vulkan and replay call with what it is given.
// tests/test_dlss_old_c.py compares their sums with dlss_sums.txt, which has what the C (archive/c-reference vka_dlss.c) made.
// Usage: compare_dlss <n>: the n-th call that creates something fails; 0 = none does, -1 = the device has no push descriptors.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan_core.h>
#include "pn_vk_backend.h"
typedef struct {
    const void *tex[6];
    uint64_t net;
    int32_t iw, ih, ow, oh, base[6][2];
    float mv[2], jitter[2], pre_exposure;
    uint32_t flags, reset;
} p_dlss;
_Static_assert(sizeof(p_dlss) == 152, "nvn_ir_gen.h");
int vka_dlss_ready(void);
int vka_dlss_scale(VkCommandBuffer cb, VkImageView in, int sx, int sy, int iw, int ih, uint32_t tw, uint32_t th, vka_img *d,
                   uint32_t dl, int dx, int dy, int ow, int oh, int enc);
int vka_dlss_run(VkCommandBuffer cb, const p_dlss *o, int mode, vka_img *s, uint32_t sl, VkFormat sfmt, int sx, int sy, int iw,
                 int ih, vka_img *d, uint32_t dl, int enc, int dx, int dy, int ow, int oh);

#define SAY(...) printf(__VA_ARGS__)
#define N(h) ((unsigned long long)(uintptr_t)(h))
static int fail_at, made, push = 1;
static uint64_t handles = 0x100;
static VkResult create(const char *what, void *out) {
    if (++made == fail_at) {
        SAY("%s fails\n", what);
        return VK_ERROR_OUT_OF_HOST_MEMORY;
    }
    if (out) {
        *(uint64_t *)out = ++handles;
        SAY("%s = %llx\n", what, (unsigned long long)handles);
    } else
        SAY("%s\n", what);
    return VK_SUCCESS;
}
static uint64_t sum(const void *p, size_t n) {
    uint64_t h = 0xcbf29ce484222325;
    for (size_t i = 0; i < n; i++)
        h = (h ^ ((const uint8_t *)p)[i]) * 0x100000001b3;
    return h;
}
#define DEVICE(d) (N(d) == 1 ? 0 : (abort(), 0))
static VkResult set_layout(VkDevice d, const VkDescriptorSetLayoutCreateInfo *i, const VkAllocationCallbacks *a, VkDescriptorSetLayout *o) {
    DEVICE(d);
    SAY("set layout: flags %x", i->flags);
    for (uint32_t k = 0; k < i->bindingCount; k++)
        SAY(" %u:%d*%u@%x", i->pBindings[k].binding, i->pBindings[k].descriptorType, i->pBindings[k].descriptorCount, i->pBindings[k].stageFlags);
    SAY("\n");
    return create("set layout", o);
}
static VkResult pipeline_layout(VkDevice d, const VkPipelineLayoutCreateInfo *i, const VkAllocationCallbacks *a, VkPipelineLayout *o) {
    DEVICE(d);
    SAY("layout: %u of %llx, %u of %x %u %u\n", i->setLayoutCount, N(*i->pSetLayouts), i->pushConstantRangeCount, i->pPushConstantRanges->stageFlags,
        i->pPushConstantRanges->offset, i->pPushConstantRanges->size);
    return create("layout", o);
}
static VkResult sampler(VkDevice d, const VkSamplerCreateInfo *i, const VkAllocationCallbacks *a, VkSampler *o) {
    DEVICE(d);
    SAY("sampler: sum %016llx\n", (unsigned long long)sum(&i->flags, offsetof(VkSamplerCreateInfo, unnormalizedCoordinates) + 4 - offsetof(VkSamplerCreateInfo, flags)));
    return create("sampler", o);
}
static VkResult module(VkDevice d, const VkShaderModuleCreateInfo *i, const VkAllocationCallbacks *a, VkShaderModule *o) {
    DEVICE(d);
    SAY("module: %zu bytes, sum %016llx\n", i->codeSize, (unsigned long long)sum(i->pCode, i->codeSize));
    return create("module", o);
}
static VkResult pipelines(VkDevice d, VkPipelineCache c, uint32_t n, const VkComputePipelineCreateInfo *i, const VkAllocationCallbacks *a, VkPipeline *o) {
    DEVICE(d);
    SAY("pipeline: %u, cache %llx, stage %x %s of %llx, layout %llx\n", n, N(c), i->stage.stage, i->stage.pName, N(i->stage.module), N(i->layout));
    return create("pipeline", o);
}
static VkResult image(VkDevice d, const VkImageCreateInfo *i, const VkAllocationCallbacks *a, VkImage *o) {
    DEVICE(d);
    SAY("image: flags %x type %d format %d %ux%ux%u levels %u layers %u samples %d tiling %d usage %x from %d\n", i->flags, i->imageType, i->format,
        i->extent.width, i->extent.height, i->extent.depth, i->mipLevels, i->arrayLayers, i->samples, i->tiling, i->usage, i->initialLayout);
    return create("image", o);
}
static void requirements(VkDevice d, VkImage i, VkMemoryRequirements *o) {
    DEVICE(d);
    *o = (VkMemoryRequirements){4096 * (N(i) & 15), 4096, 0x5};
}
static VkResult allocate(VkDevice d, const VkMemoryAllocateInfo *i, const VkAllocationCallbacks *a, VkDeviceMemory *o) {
    DEVICE(d);
    SAY("memory: %llu of type %u\n", (unsigned long long)i->allocationSize, i->memoryTypeIndex);
    return create("memory", o);
}
static VkResult bind(VkDevice d, VkImage i, VkDeviceMemory m, VkDeviceSize at) {
    DEVICE(d);
    SAY("bind: %llx to %llx + %llu\n", N(i), N(m), (unsigned long long)at);
    return create("bind", NULL);
}
static VkResult view(VkDevice d, const VkImageViewCreateInfo *i, const VkAllocationCallbacks *a, VkImageView *o) {
    DEVICE(d);
    SAY("view: %llx type %d format %d aspect %x %u+%u %u+%u\n", N(i->image), i->viewType, i->format, i->subresourceRange.aspectMask, i->subresourceRange.baseMipLevel,
        i->subresourceRange.levelCount, i->subresourceRange.baseArrayLayer, i->subresourceRange.layerCount);
    return create("view", o);
}
// Vulkan ignores a null handle here
#define DROP(name, type) \
    static void name(VkDevice d, type h, const VkAllocationCallbacks *a) { \
        DEVICE(d); \
        if (h) \
            SAY(#name " %llx\n", N(h)); \
    }
DROP(drop_module, VkShaderModule) DROP(drop_view, VkImageView) DROP(drop_image, VkImage) DROP(drop_memory, VkDeviceMemory)
static void clear(VkCommandBuffer cb, VkImage i, VkImageLayout l, const VkClearColorValue *c, uint32_t n, const VkImageSubresourceRange *r) {
    SAY("clear: %llx %llx in %d to %g %g %g %g, %u of aspect %x\n", N(cb), N(i), l, c->float32[0], c->float32[1], c->float32[2], c->float32[3], n, r->aspectMask);
}
static void bind_pipeline(VkCommandBuffer cb, VkPipelineBindPoint p, VkPipeline h) { SAY("use: %llx %d %llx\n", N(cb), p, N(h)); }
static void push_set(VkCommandBuffer cb, VkPipelineBindPoint p, VkPipelineLayout l, uint32_t set, uint32_t n, const VkWriteDescriptorSet *w) {
    SAY("push set: %llx %d %llx %u", N(cb), p, N(l), set);
    for (uint32_t i = 0; i < n; i++)
        SAY(" %u:%d*%u %llx/%llx/%d", w[i].dstBinding, w[i].descriptorType, w[i].descriptorCount, N(w[i].pImageInfo->sampler), N(w[i].pImageInfo->imageView),
            w[i].pImageInfo->imageLayout);
    SAY("\n");
}
static void push_constants(VkCommandBuffer cb, VkPipelineLayout l, VkShaderStageFlags s, uint32_t at, uint32_t n, const void *p) {
    // what is pushed: exec/upscale.rs dlss_push_constants_are_bit_exact
    SAY("push: %llx %llx %x %u+%u\n", N(cb), N(l), s, at, n);
}
static void dispatch(VkCommandBuffer cb, uint32_t x, uint32_t y, uint32_t z) { SAY("dispatch: %llx %u %u %u\n", N(cb), x, y, z); }
static void blit(VkCommandBuffer cb, VkImage s, VkImageLayout sl, VkImage d, VkImageLayout dl, uint32_t n, const VkImageBlit *b, VkFilter f) {
    SAY("blit: %llx %llx in %d to %llx in %d, filter %d, %u:", N(cb), N(s), sl, N(d), dl, f, n);
    for (size_t i = 0; i < sizeof *b / 4; i++)
        SAY(" %d", ((const int32_t *)b)[i]);
    SAY("\n");
}
static void format_properties(VkPhysicalDevice p, VkFormat f, VkFormatProperties *o) {
    SAY("format %d of %llx\n", f, N(p));
    *o = (VkFormatProperties){0, f == VK_FORMAT_R8_UNORM ? 0 : 0xffffffff, 0};
}
void *vka_fn(const char *name) {
    static const struct {
        const char *name;
        void *f;
    } all[] = {
        {"vkCreateDescriptorSetLayout", set_layout}, {"vkCreatePipelineLayout", pipeline_layout}, {"vkCreateSampler", sampler},
        {"vkCreateShaderModule", module}, {"vkDestroyShaderModule", drop_module}, {"vkCreateComputePipelines", pipelines},
        {"vkCreateImage", image}, {"vkDestroyImage", drop_image}, {"vkGetImageMemoryRequirements", requirements},
        {"vkAllocateMemory", allocate}, {"vkFreeMemory", drop_memory}, {"vkBindImageMemory", bind}, {"vkCreateImageView", view},
        {"vkDestroyImageView", drop_view}, {"vkCmdClearColorImage", clear}, {"vkCmdBindPipeline", bind_pipeline},
        {"vkCmdPushDescriptorSetKHR", push_set}, {"vkCmdPushConstants", push_constants}, {"vkCmdDispatch", dispatch},
        {"vkCmdBlitImage", blit}, {"vkGetPhysicalDeviceFormatProperties", format_properties},
    };
    for (size_t i = 0; i < sizeof all / sizeof *all; i++)
        if (!strcmp(all[i].name, name))
            return all[i].f;
    abort();
}

// ---------- The replay ----------
PnVkbReplayDevice vka_replay_device(void) {
    return (PnVkbReplayDevice){.physical = (void *)2, .device = (void *)1, .push_descriptors = push};
}
uint32_t vka_mem_type(uint32_t bits, uint32_t want, uint32_t avoid) {
    if (bits)   // the C asked even without an image
        SAY("memory type of %x: %x, not %x\n", bits, want, avoid);
    return 2;
}
uint64_t vka_retire_fence(void) { return 77; }
void vka_after(uint64_t fence, void (*run)(void *), void *arg) {
    SAY("after %llu\n", (unsigned long long)fence);
    run(arg);
}
void vka_img_barrier(VkCommandBuffer cb, VkImage i, VkImageAspectFlags a, VkImageLayout from, VkImageLayout to) {
    SAY("layout of %llx: %llx %x %d to %d\n", N(i), N(cb), a, from, to);
}
void vka_barrier_at(void *cb, const char *file, int line) { SAY("barrier: %llx\n", N(cb)); }
void vka_dyn_invalidate(void) { SAY("descriptors forgotten\n"); }
VkImageView vka_view(vka_img *i, VkFormat f, VkImageViewType k, uint32_t a, uint32_t l, uint32_t nl, uint32_t y, uint32_t ny, const void *swizzle) {
    SAY("view of %llx: format %d type %d aspect %x %u+%u %u+%u %d\n", N(i->img), f, k, a, l, nl, y, ny, swizzle != NULL);
    return (VkImageView)(uintptr_t)(0x5000 + N(i->img) + l);
}
vka_img *vka_tex_get(const void *t, VkCommandBuffer cb) {
    SAY("texture: %llx\n", N(cb));
    return (vka_img *)t;
}

static vka_img img(uint64_t handle, uint32_t w, uint32_t h, uint32_t aspect, int format) {
    vka_img i = {.img = (void *)(uintptr_t)handle, .w = w, .h = h, .levels = 4, .layers = 1, .samples = 1, .aspect = aspect, .usage = 0xffff};
    i.f.vk = format;
    return i;
}
int main(int argc, char **argv) {
    fail_at = argc > 1 ? atoi(argv[1]) : 0;
    push = fail_at >= 0;
    VkCommandBuffer cb = (void *)3;
    vka_img color = img(0x10, 640, 360, 1, 97), depth = img(0x20, 640, 360, 2, 126), motion = img(0x30, 640, 360, 1, 83), out = img(0x40, 1280, 720, 1, 37);
    p_dlss o = {{&color, &depth, &motion, &out}, 0, 640, 360, 1280, 720, .mv = {640, 360}, .jitter = {0.25f, -0.125f}, .pre_exposure = 1, .reset = 1};
#define RUN(mode, format, w, h, enc) \
    SAY("-> %d\n", vka_dlss_run(cb, &o, mode, &color, 1, format, 4, 8, w, h, &out, 2, enc, 16, 24, 2 * (w), 2 * (h)))
#define SCALE(w, h, enc) \
    SAY("-> %d\n", vka_dlss_scale(cb, (VkImageView)0x99, 1, 2, w, h, 640, 360, &out, 1, 3, 5, 2 * (w), 2 * (h), enc))
    SAY("ready %d\n", vka_dlss_ready());
    RUN(3, 0, 640, 360, 0);
    o.reset = 0;
    RUN(3, 43, 640, 360, 1);   // the other half of the history
    RUN(2, 0, 640, 360, 0);
    RUN(3, 0, 321, 181, 0);   // other sizes: the work images are made again
    color.f.view = 98;
    RUN(2, 0, 321, 181, 1);
    depth.samples = 4;   // no guide: FSR 1
    RUN(3, 0, 321, 181, 0);
    color.usage &= ~4u;   // not sampled
    RUN(2, 0, 321, 181, 0);
    SCALE(320, 180, 0);
    SCALE(320, 180, 1);
    out.f.vk = VK_FORMAT_R8_UNORM;   // no blit destination
    SCALE(320, 180, 0);
    return 0;
}
