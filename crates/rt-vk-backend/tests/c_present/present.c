// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What the present draws into a swapchain image, from random frames: every Vulkan call with its values and in its order, every answer and every
// log line go into a sum. generate.py puts the drawing code of vka_present.c where it says DRAWING and SCALING: as it was in C, or today's, which
// calls rt-vk-backend (NEW). One process is one device: argv[1] seeds the frames and what fails. TRACE=1 prints each entry.
#include <math.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan_core.h>
#include "pn_engine_config.h"
#include "pn_scheduler.h"
#include "pn_texture.h"
#include "pn_vk_backend.h"

// ---------- The sum ----------
static uint64_t sum = 0xcbf29ce484222325ull, entries;
static int trace;
static void put64(uint64_t v) { for (int i = 0; i < 8; i++) sum = (sum ^ (v >> 8 * i & 255)) * 0x100000001b3ull; if (trace) printf(" %llx", (unsigned long long)v); }
static void put_float(float f) { uint32_t u; memcpy(&u, &f, 4); put64(u); }
static void put_floats(const float *f, int n) { while (n--) put_float(*f++); }
static void call(const char *name) { entries++; if (trace) printf("\n%s", name); for (; *name; name++) sum = (sum ^ (uint8_t)*name) * 0x100000001b3ull; }
static void text(const char *how, const char *format, ...) {
    char line[512]; va_list a; va_start(a, format); vsnprintf(line, sizeof line, format, a); va_end(a);
    call(how); call(line);
}
#define VLOG(...) text("log", __VA_ARGS__)
#define VRED(...) text("red", __VA_ARGS__)
static int red_repeat = 1;
#define VRED_ONCE(...) do { static _Atomic int once_; if (atomic_fetch_add(&once_, 1) < red_repeat) VRED(__VA_ARGS__); } while (0)
static uint64_t seed;
static uint64_t rnd(uint64_t n) { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; return seed % n; }

// ---------- Vulkan ----------
static uint64_t made_so_far, fail_at[3]; static uint64_t handle = 0x100;
static VkResult make(void *out, VkResult failure) {   // the calls numbered fail_at fail
    made_so_far++;
    for (int i = 0; i < 3; i++) if (fail_at[i] == made_so_far) return failure;
    if (out) *(uint64_t *)out = ++handle;
    return VK_SUCCESS;
}
#define H(x) ((uint64_t)(x))
static void put_code(const VkShaderModuleCreateInfo *i) { put64(i->sType); put64(H(i->pNext)); put64(i->flags); put64(i->codeSize); for (size_t w = 0; w < i->codeSize / 4; w++) sum = (sum ^ i->pCode[w]) * 0x100000001b3ull; }
static VkResult create_shader(VkDevice d, const VkShaderModuleCreateInfo *i, const VkAllocationCallbacks *a, VkShaderModule *o) { call("shader"); put_code(i); return make(o, -1); }
static void destroy_shader(VkDevice d, VkShaderModule m, const VkAllocationCallbacks *a) { call("no shader"); put64(H(m)); }
static VkResult create_set_layout(VkDevice d, const VkDescriptorSetLayoutCreateInfo *i, const VkAllocationCallbacks *a, VkDescriptorSetLayout *o) {
    call("set layout"); put64(i->sType); put64(H(i->pNext)); put64(i->flags); put64(i->bindingCount);
    for (uint32_t n = 0; n < i->bindingCount; n++) { const VkDescriptorSetLayoutBinding *b = &i->pBindings[n]; put64(b->binding); put64(b->descriptorType); put64(b->descriptorCount); put64(b->stageFlags); put64(H(b->pImmutableSamplers)); }
    return make(o, -2);
}
static VkResult create_layout(VkDevice d, const VkPipelineLayoutCreateInfo *i, const VkAllocationCallbacks *a, VkPipelineLayout *o) {
    call("layout"); put64(i->sType); put64(H(i->pNext)); put64(i->flags); put64(i->setLayoutCount); put64(H(i->pSetLayouts[0])); put64(i->pushConstantRangeCount);
    const VkPushConstantRange *r = i->pPushConstantRanges; put64(r->stageFlags); put64(r->offset); put64(r->size);
    return make(o, -1);
}
static VkResult create_pool(VkDevice d, const VkDescriptorPoolCreateInfo *i, const VkAllocationCallbacks *a, VkDescriptorPool *o) {
    call("pool"); put64(i->sType); put64(H(i->pNext)); put64(i->flags); put64(i->maxSets); put64(i->poolSizeCount); put64(i->pPoolSizes->type); put64(i->pPoolSizes->descriptorCount);
    return make(o, -2);
}
static VkResult allocate_sets(VkDevice d, const VkDescriptorSetAllocateInfo *i, VkDescriptorSet *o) {
    call("sets"); put64(i->sType); put64(H(i->pNext)); put64(H(i->descriptorPool)); put64(i->descriptorSetCount);
    VkResult r = make(NULL, VK_ERROR_OUT_OF_POOL_MEMORY);
    for (uint32_t n = 0; n < i->descriptorSetCount; n++) { put64(H(i->pSetLayouts[n])); if (!r) o[n] = (VkDescriptorSet)(uintptr_t)++handle; }
    return r;
}
static VkResult create_sampler(VkDevice d, const VkSamplerCreateInfo *i, const VkAllocationCallbacks *a, VkSampler *o) {
    call("sampler"); put64(i->sType); put64(H(i->pNext)); put64(i->flags); put64(i->magFilter); put64(i->minFilter); put64(i->mipmapMode); put64(i->addressModeU); put64(i->addressModeV); put64(i->addressModeW);
    put_float(i->mipLodBias); put64(i->anisotropyEnable); put_float(i->maxAnisotropy); put64(i->compareEnable); put64(i->compareOp); put_float(i->minLod); put_float(i->maxLod); put64(i->borderColor); put64(i->unnormalizedCoordinates);
    return make(o, -1);
}
static void update_sets(VkDevice d, uint32_t n, const VkWriteDescriptorSet *w, uint32_t nc, const VkCopyDescriptorSet *c) {
    call("write sets"); put64(n); put64(nc);
    for (; n--; w++) {
        put64(w->sType); put64(H(w->pNext)); put64(H(w->dstSet)); put64(w->dstBinding); put64(w->dstArrayElement); put64(w->descriptorCount); put64(w->descriptorType); put64(H(w->pBufferInfo)); put64(H(w->pTexelBufferView));
        put64(H(w->pImageInfo->sampler)); put64(H(w->pImageInfo->imageView)); put64(w->pImageInfo->imageLayout);
    }
}
static VkResult create_pipelines(VkDevice d, VkPipelineCache cache, uint32_t n, const VkGraphicsPipelineCreateInfo *i, const VkAllocationCallbacks *a, VkPipeline *o) {
    call("pipeline"); put64(H(cache)); put64(n); put64(i->sType); put64(i->flags); put64(i->stageCount);
    const VkPipelineRenderingCreateInfo *r = i->pNext; put64(r->sType); put64(H(r->pNext)); put64(r->viewMask); put64(r->colorAttachmentCount); put64(r->pColorAttachmentFormats[0]); put64(r->depthAttachmentFormat); put64(r->stencilAttachmentFormat);
    for (uint32_t s = 0; s < i->stageCount; s++) { const VkPipelineShaderStageCreateInfo *t = &i->pStages[s]; put64(t->sType); put64(H(t->pNext)); put64(t->flags); put64(t->stage); put64(H(t->module)); call(t->pName); put64(H(t->pSpecializationInfo)); }
    const VkPipelineVertexInputStateCreateInfo *v = i->pVertexInputState; put64(v->sType); put64(H(v->pNext)); put64(v->flags); put64(v->vertexBindingDescriptionCount); put64(v->vertexAttributeDescriptionCount);
    const VkPipelineInputAssemblyStateCreateInfo *ia = i->pInputAssemblyState; put64(ia->sType); put64(ia->flags); put64(ia->topology); put64(ia->primitiveRestartEnable); put64(H(i->pTessellationState));
    const VkPipelineViewportStateCreateInfo *vp = i->pViewportState; put64(vp->sType); put64(vp->flags); put64(vp->viewportCount); put64(H(vp->pViewports)); put64(vp->scissorCount); put64(H(vp->pScissors));
    const VkPipelineRasterizationStateCreateInfo *rs = i->pRasterizationState; put64(rs->sType); put64(H(rs->pNext)); put64(rs->flags); put64(rs->depthClampEnable); put64(rs->rasterizerDiscardEnable); put64(rs->polygonMode); put64(rs->cullMode);
    put64(rs->frontFace); put64(rs->depthBiasEnable); put_float(rs->depthBiasConstantFactor); put_float(rs->depthBiasClamp); put_float(rs->depthBiasSlopeFactor); put_float(rs->lineWidth);
    const VkPipelineMultisampleStateCreateInfo *ms = i->pMultisampleState; put64(ms->sType); put64(ms->flags); put64(ms->rasterizationSamples); put64(ms->sampleShadingEnable); put_float(ms->minSampleShading); put64(H(ms->pSampleMask)); put64(ms->alphaToCoverageEnable); put64(ms->alphaToOneEnable);
    put64(H(i->pDepthStencilState));
    const VkPipelineColorBlendStateCreateInfo *cb = i->pColorBlendState; put64(cb->sType); put64(cb->flags); put64(cb->logicOpEnable); put64(cb->logicOp); put64(cb->attachmentCount); put_floats(cb->blendConstants, 4);
    const VkPipelineColorBlendAttachmentState *at = cb->pAttachments; put64(at->blendEnable); put64(at->srcColorBlendFactor); put64(at->dstColorBlendFactor); put64(at->colorBlendOp); put64(at->srcAlphaBlendFactor); put64(at->dstAlphaBlendFactor); put64(at->alphaBlendOp); put64(at->colorWriteMask);
    const VkPipelineDynamicStateCreateInfo *ds = i->pDynamicState; put64(ds->sType); put64(ds->flags); put64(ds->dynamicStateCount); for (uint32_t s = 0; s < ds->dynamicStateCount; s++) put64(ds->pDynamicStates[s]);
    put64(H(i->layout)); put64(H(i->renderPass)); put64(i->subpass); put64(H(i->basePipelineHandle));
    return make(o, VK_ERROR_INITIALIZATION_FAILED);
}
static void destroy_pipeline(VkDevice d, VkPipeline p, const VkAllocationCallbacks *a) { call("no pipeline"); put64(H(p)); }
static VkResult create_image(VkDevice d, const VkImageCreateInfo *i, const VkAllocationCallbacks *a, VkImage *o) {
    call("image"); put64(i->sType); put64(H(i->pNext)); put64(i->flags); put64(i->imageType); put64(i->format); put64(i->extent.width); put64(i->extent.height); put64(i->extent.depth); put64(i->mipLevels); put64(i->arrayLayers); put64(i->samples);
    put64(i->tiling); put64(i->usage); put64(i->sharingMode); put64(i->queueFamilyIndexCount); put64(H(i->pQueueFamilyIndices)); put64(i->initialLayout);
    return make(o, -2);
}
static void destroy_image(VkDevice d, VkImage v, const VkAllocationCallbacks *a) { call("no image"); put64(H(v)); }
static void image_requirements(VkDevice d, VkImage v, VkMemoryRequirements *r) { call("image needs"); put64(H(v)); *r = (VkMemoryRequirements){H(v) * 4096, 256, (uint32_t)(H(v) % 29 ? 7 : 8)}; }
static VkResult allocate_memory(VkDevice d, const VkMemoryAllocateInfo *i, const VkAllocationCallbacks *a, VkDeviceMemory *o) { call("memory"); put64(i->sType); put64(H(i->pNext)); put64(i->allocationSize); put64(i->memoryTypeIndex); return make(o, -2); }
static void free_memory(VkDevice d, VkDeviceMemory m, const VkAllocationCallbacks *a) { call("no memory"); put64(H(m)); }
static VkResult bind_image_memory(VkDevice d, VkImage i, VkDeviceMemory m, VkDeviceSize at) { call("image memory"); put64(H(i)); put64(H(m)); put64(at); return make(NULL, -1); }
static VkResult create_view(VkDevice d, const VkImageViewCreateInfo *i, const VkAllocationCallbacks *a, VkImageView *o) {
    call("view"); put64(i->sType); put64(H(i->pNext)); put64(i->flags); put64(H(i->image)); put64(i->viewType); put64(i->format); put64(i->components.r); put64(i->components.g); put64(i->components.b); put64(i->components.a);
    put64(i->subresourceRange.aspectMask); put64(i->subresourceRange.baseMipLevel); put64(i->subresourceRange.levelCount); put64(i->subresourceRange.baseArrayLayer); put64(i->subresourceRange.layerCount);
    return make(o, -1);
}
static void destroy_view(VkDevice d, VkImageView v, const VkAllocationCallbacks *a) { call("no view"); put64(H(v)); }
static uint64_t buffer_size;
static struct { uint64_t buffer, memory; uint8_t *map; } mapped[4096]; static int nmapped;
static VkResult create_buffer(VkDevice d, const VkBufferCreateInfo *i, const VkAllocationCallbacks *a, VkBuffer *o) {
    call("buffer"); put64(i->sType); put64(H(i->pNext)); put64(i->flags); put64(i->size); put64(i->usage); put64(i->sharingMode); put64(i->queueFamilyIndexCount); put64(H(i->pQueueFamilyIndices)); buffer_size = i->size;
    return make(o, -2);
}
static void destroy_buffer(VkDevice d, VkBuffer b, const VkAllocationCallbacks *a) { call("no buffer"); put64(H(b)); }
static void buffer_requirements(VkDevice d, VkBuffer b, VkMemoryRequirements *r) { call("buffer needs"); put64(H(b)); *r = (VkMemoryRequirements){buffer_size + H(b) % 7, 256, (uint32_t)(H(b) % 31 ? 7 : 8)}; }
static VkResult bind_buffer_memory(VkDevice d, VkBuffer b, VkDeviceMemory m, VkDeviceSize at) { call("buffer memory"); put64(H(b)); put64(H(m)); put64(at); mapped[nmapped].buffer = H(b); mapped[nmapped].memory = H(m); return make(NULL, -1); }
static VkResult map_memory(VkDevice d, VkDeviceMemory m, VkDeviceSize at, VkDeviceSize n, VkMemoryMapFlags f, void **p) {
    call("map"); put64(H(m)); put64(at); put64(n); put64(f);
    VkResult r = make(NULL, VK_ERROR_MEMORY_MAP_FAILED);
    if (!r && mapped[nmapped].memory == H(m)) *p = mapped[nmapped++].map = malloc(buffer_size);   // (exactly as large: a byte too far is an error)
    return r;
}
static void copy_buffer_to_image(VkCommandBuffer cb, VkBuffer b, VkImage i, VkImageLayout l, uint32_t n, const VkBufferImageCopy *c) {
    call("copy"); put64(H(cb)); put64(H(b)); put64(H(i)); put64(l); put64(n);
    const uint8_t *from = NULL; for (int m = 0; m < nmapped; m++) if (mapped[m].buffer == H(b)) from = mapped[m].map;
    for (; n--; c++) {
        put64(c->bufferOffset); put64(c->bufferRowLength); put64(c->bufferImageHeight); put64(c->imageSubresource.aspectMask); put64(c->imageSubresource.mipLevel); put64(c->imageSubresource.baseArrayLayer); put64(c->imageSubresource.layerCount);
        put64(c->imageOffset.x); put64(c->imageOffset.y); put64(c->imageOffset.z); put64(c->imageExtent.width); put64(c->imageExtent.height); put64(c->imageExtent.depth);
        for (size_t at = 0; at < (size_t)c->imageExtent.width * c->imageExtent.height * 4; at++) sum = (sum ^ from[c->bufferOffset + at]) * 0x100000001b3ull;
    }
}
static void begin_rendering(VkCommandBuffer cb, const VkRenderingInfo *i) {
    call("begin"); put64(H(cb)); put64(i->sType); put64(H(i->pNext)); put64(i->flags); put64(i->renderArea.offset.x); put64(i->renderArea.offset.y); put64(i->renderArea.extent.width); put64(i->renderArea.extent.height);
    put64(i->layerCount); put64(i->viewMask); put64(i->colorAttachmentCount); put64(H(i->pDepthAttachment)); put64(H(i->pStencilAttachment));
    const VkRenderingAttachmentInfo *c = i->pColorAttachments; put64(c->sType); put64(H(c->pNext)); put64(H(c->imageView)); put64(c->imageLayout); put64(c->resolveMode); put64(H(c->resolveImageView)); put64(c->resolveImageLayout); put64(c->loadOp); put64(c->storeOp);
    put_floats(c->clearValue.color.float32, 4);
}
static void end_rendering(VkCommandBuffer cb) { call("end"); put64(H(cb)); }
static void bind_pipeline(VkCommandBuffer cb, VkPipelineBindPoint at, VkPipeline p) { call("bind pipeline"); put64(H(cb)); put64(at); put64(H(p)); }
static void bind_sets(VkCommandBuffer cb, VkPipelineBindPoint at, VkPipelineLayout l, uint32_t first, uint32_t n, const VkDescriptorSet *s, uint32_t nd, const uint32_t *d) { call("bind sets"); put64(H(cb)); put64(at); put64(H(l)); put64(first); put64(n); put64(H(*s)); put64(nd); put64(H(d)); }
static void push_constants(VkCommandBuffer cb, VkPipelineLayout l, VkShaderStageFlags s, uint32_t at, uint32_t n, const void *p) { call("constants"); put64(H(cb)); put64(H(l)); put64(s); put64(at); put64(n); for (uint32_t i = 0; i < n / 4; i++) put64(((const uint32_t *)p)[i]); }
static void set_viewport(VkCommandBuffer cb, uint32_t at, uint32_t n, const VkViewport *v) { call("viewport"); put64(H(cb)); put64(at); put64(n); put_floats(&v->x, 6); }
static void set_scissor(VkCommandBuffer cb, uint32_t at, uint32_t n, const VkRect2D *r) { call("scissor"); put64(H(cb)); put64(at); put64(n); put64(r->offset.x); put64(r->offset.y); put64(r->extent.width); put64(r->extent.height); }
static void draw_(VkCommandBuffer cb, uint32_t v, uint32_t i, uint32_t fv, uint32_t fi) { call("draw"); put64(H(cb)); put64(v); put64(i); put64(fv); put64(fi); }
static void pipeline_barrier(VkCommandBuffer cb, VkPipelineStageFlags s, VkPipelineStageFlags d, VkDependencyFlags f, uint32_t nm, const VkMemoryBarrier *m, uint32_t nb, const VkBufferMemoryBarrier *b, uint32_t ni, const VkImageMemoryBarrier *i) {
    call("barrier"); put64(H(cb)); put64(s); put64(d); put64(f); put64(nm); put64(nb); put64(ni); put64(i->sType); put64(H(i->pNext)); put64(i->srcAccessMask); put64(i->dstAccessMask); put64(i->oldLayout); put64(i->newLayout);
    put64(i->srcQueueFamilyIndex); put64(i->dstQueueFamilyIndex); put64(H(i->image)); put64(i->subresourceRange.aspectMask); put64(i->subresourceRange.baseMipLevel); put64(i->subresourceRange.levelCount); put64(i->subresourceRange.baseArrayLayer); put64(i->subresourceRange.layerCount);
}
static void nothing(void) { abort(); }
static const char *missing = "";
static PFN_vkVoidFunction get_proc(VkDevice d, const char *name) {
    static const struct { const char *name; void *f; } own[] = {{"vkCreateShaderModule", create_shader}, {"vkDestroyShaderModule", destroy_shader}, {"vkCreatePipelineLayout", create_layout}, {"vkCreateGraphicsPipelines", create_pipelines},
        {"vkDestroyPipeline", destroy_pipeline}, {"vkCmdBindPipeline", bind_pipeline}, {"vkCmdBindDescriptorSets", bind_sets}, {"vkCmdPushConstants", push_constants}, {"vkCmdSetViewport", set_viewport}, {"vkCmdSetScissor", set_scissor}, {"vkCmdDraw", draw_}};
    if (!strcmp(name, missing)) return NULL;
    for (size_t i = 0; i < sizeof own / sizeof *own; i++) if (!strcmp(name, own[i].name)) return (PFN_vkVoidFunction)own[i].f;
    return (PFN_vkVoidFunction)nothing;
}
#define VKA_DECL(f) PFN_##f f;
static struct {
    PFN_vkGetDeviceProcAddr vkGetDeviceProcAddr; PFN_vkCreateShaderModule vkCreateShaderModule; PFN_vkCreateGraphicsPipelines vkCreateGraphicsPipelines; PFN_vkCreateDescriptorSetLayout vkCreateDescriptorSetLayout;
    PFN_vkCreateDescriptorPool vkCreateDescriptorPool; PFN_vkAllocateDescriptorSets vkAllocateDescriptorSets; PFN_vkCreateSampler vkCreateSampler; PFN_vkUpdateDescriptorSets vkUpdateDescriptorSets; PFN_vkCmdBeginRendering vkCmdBeginRendering;
    PFN_vkCmdEndRendering vkCmdEndRendering; PFN_vkDestroyImageView vkDestroyImageView; PFN_vkDestroyImage vkDestroyImage; PFN_vkFreeMemory vkFreeMemory; PFN_vkCreateImage vkCreateImage; PFN_vkGetImageMemoryRequirements vkGetImageMemoryRequirements;
    PFN_vkAllocateMemory vkAllocateMemory; PFN_vkBindImageMemory vkBindImageMemory; PFN_vkCreateImageView vkCreateImageView; PFN_vkDestroyBuffer vkDestroyBuffer; PFN_vkCreateBuffer vkCreateBuffer;
    PFN_vkGetBufferMemoryRequirements vkGetBufferMemoryRequirements; PFN_vkBindBufferMemory vkBindBufferMemory; PFN_vkMapMemory vkMapMemory; PFN_vkCmdCopyBufferToImage vkCmdCopyBufferToImage; PFN_vkCmdPipelineBarrier vkCmdPipelineBarrier;
    PFN_vkGetInstanceProcAddr vkGetInstanceProcAddr;   // for the swapchain, which no frame here asks for (../c_swapchain)
} vk = {get_proc, create_shader, create_pipelines, create_set_layout, create_pool, allocate_sets, create_sampler, update_sets, begin_rendering, end_rendering, destroy_view, destroy_image, free_memory, create_image, image_requirements,
        allocate_memory, bind_image_memory, create_view, destroy_buffer, create_buffer, buffer_requirements, bind_buffer_memory, map_memory, copy_buffer_to_image, pipeline_barrier};
static struct { VkDevice dev; void *inst, *pq; uint32_t pqf; bool display_timing; } V = {(VkDevice)0x20};

// ---------- The replay ----------
static struct PnLiveControls live;
static struct PnLiveControls *vka_rt_live(void) { return &live; }
static const struct PnEngineConfig *vka_rt_cfg(void) { return NULL; }
#define PRES_LIVE() vka_rt_live()
#define PRES_LIVE_BOOL(field, def) (atomic_load(&live.field) ? 1 : 0)
static inline float pres_live_f32(PN_ATOMIC(uint32_t) *bits, float def) { uint32_t u = atomic_load(bits); float f; memcpy(&f, &u, 4); return f; }
static int present_nearest(void) { return PRES_LIVE_BOOL(present_nearest, 0); }
static int swap_rb, origin_ll;
#define DM_GAME_SWAP_RB swap_rb
static int vka_present_origin_ll(void) { return origin_ll; }
static int vka_queue_idle(void) { call("idle"); return 1; }
static uint32_t vka_mem_type(uint32_t types, VkMemoryPropertyFlags want, VkMemoryPropertyFlags avoid) {
    if (!types) return UINT32_MAX;   // (the C also asked for an image it did not get)
    call("memory type"); put64(types); put64(want); put64(avoid); return types == 8 ? UINT32_MAX : want & 3;   // (8: no type will do)
}
static void vka_barrier(VkCommandBuffer cb) { call("full barrier"); put64(H(cb)); }
static void vka_img_barrier(VkCommandBuffer cb, VkImage img, VkImageAspectFlags aspect, VkImageLayout from, VkImageLayout to) {   // vka_tex.c
    VkImageMemoryBarrier b = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, .srcAccessMask = VK_ACCESS_MEMORY_WRITE_BIT, .dstAccessMask = VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT,
        .oldLayout = from, .newLayout = to, .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .image = img,
        .subresourceRange = {aspect, 0, VK_REMAINING_MIP_LEVELS, 0, VK_REMAINING_ARRAY_LAYERS}};
    vk.vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, NULL, 0, NULL, 1, &b);
}
static int no_view;
static VkImageView vka_view(vka_img *im, VkFormat f, VkImageViewType t, VkImageAspectFlags a, uint32_t l, uint32_t nl, uint32_t y, uint32_t ny, const VkComponentMapping *m) {
    call("picture view"); put64(im->serial); put64(f); put64(t); put64(a); put64(l); put64(nl); put64(y); put64(ny); if (m) { put64(m->r); put64(m->g); put64(m->b); put64(m->a); }
    return no_view ? VK_NULL_HANDLE : (VkImageView)(uintptr_t)(0x9000 + im->serial);
}
static int corners[2];
static int peanuts_ovl_corner(int slot, int usual) { call("corner"); put64(slot); put64(usual); return corners[slot] < 0 ? usual : corners[slot]; }
enum { NFRAME = 6, MAXIMG = 8 };
static VkFormat g_swap_fmt; static VkExtent2D g_ext; static VkImage g_simg[MAXIMG]; static VkImageView g_sview[MAXIMG]; static VkSurfaceTransformFlagBitsKHR g_pre = 1;
int nxhost_overlay_state(void);
#ifdef NEW
static PnVkbSwapchain g_sc;   // what the variables above say
int vka_swap_rb(void);
static int ANativeWindow_getWidth(void *w) { return 0; }
static int ANativeWindow_getHeight(void *w) { return 0; }
#endif
// ---------- DRAWING
static VkFormatProperties fp;
static int scale(VkCommandBuffer cb, unsigned k, uint32_t idx, vka_img *im, int crt, int sgsr, int fsr, int ownfmt, int cx, int cy, int cw, int ch, int dx, int dy, int dw, int dh) {
    int blit = 1;
#ifdef NEW
    PnVkbPresentOptions opts = pn_vkb_present_options(g_vkp, PRES_LIVE(), g_pre);
    g_sc.images[idx] = (uint64_t)g_simg[idx]; g_sc.views[idx] = (uint64_t)g_sview[idx];
    g_sc.format = g_swap_fmt; g_sc.width = g_ext.width; g_sc.height = g_ext.height; g_sc.turn = g_pre;
#endif
// ---------- SCALING
    return blit;
}
#ifdef NEW
static void host_log(const char *line) { text("log", "%s", line); }
static void host_red(const char *line) { text("red", "%s", line); }
static int host_repeat(void) { return red_repeat; }
static void host_barrier(void *cb, const char *file, int line) { vka_barrier(cb); }
static void init(void) {
    static PnVkbTexHost host; static PnVkbTexDevice dev;
    for (size_t i = 0; i < sizeof host / sizeof(void *); i++) ((void **)&host)[i] = (void *)nothing;
    for (size_t i = 0; i < sizeof dev.fns / sizeof(void *); i++) ((void **)&dev.fns)[i] = (void *)nothing;
    host.log = host_log; host.red = host_red; host.red_repeat = host_repeat; host.barrier = host_barrier; host.memory_type = vka_mem_type; host.queue_idle = vka_queue_idle;
    dev.device = V.dev; dev.live = &live;
#define FN(name, f) dev.fns.name = (PnVkbFn)(f)
    FN(create_sampler, create_sampler); FN(create_image, create_image); FN(destroy_image, destroy_image); FN(image_requirements, image_requirements); FN(allocate_memory, allocate_memory); FN(free_memory, free_memory);
    FN(bind_image_memory, bind_image_memory); FN(create_image_view, create_view); FN(destroy_image_view, destroy_view); FN(cmd_pipeline_barrier, pipeline_barrier); FN(cmd_copy_buffer_to_image, copy_buffer_to_image);
    FN(create_buffer, create_buffer); FN(destroy_buffer, destroy_buffer); FN(buffer_requirements, buffer_requirements); FN(bind_buffer_memory, bind_buffer_memory); FN(map_memory, map_memory);
    FN(create_set_layout, create_set_layout); FN(create_shader, create_shader); FN(update_sets, update_sets); FN(create_descriptor_pool, create_pool); FN(allocate_sets, allocate_sets);
    if (!pn_vkb_tex_init(&host, &dev)) abort();
    drawing_init();
}
#define TURNED_READY(f) pn_vkb_present_turned_ready(g_vkp, f)
#define TURNED_FAILED() pn_vkb_present_turned_failed(g_vkp)
#define FSR_FREE(k) pn_vkb_present_fsr_free(g_vkp, k)
#define FSR_OFF(k) do { if (!pn_vkb_present_fsr_wanted(g_vkp, PRES_LIVE())) pn_vkb_present_fsr_free(g_vkp, k); } while (0)
#define SGSR_FAILED() pn_vkb_present_sgsr_failed(g_vkp)
static void overlay(VkCommandBuffer cb, unsigned k, uint32_t idx) {
    const PnVkbPresentTarget to = {cb, k, (uint64_t)g_simg[idx], (uint64_t)g_sview[idx], g_swap_fmt, g_ext.width, g_ext.height, g_pre};
    if (pn_vkb_present_overlay_visible(PRES_LIVE())) pn_vkb_present_overlay(g_vkp, &to);
}
#else
static void init(void) {}
#define TURNED_READY(f) rot_ready(f)
#define TURNED_FAILED() (g_rot.state < 0)
#define FSR_FREE(k) fsr_free(k)
#define FSR_OFF(k) do { if (g_fsr.mid[k] && !fsr_wanted()) fsr_free(k); } while (0)
#define SGSR_FAILED() g_sgsr_failed
static void overlay(VkCommandBuffer cb, unsigned k, uint32_t idx) { ovl_draw(cb, k, idx); }
#endif

// ---------- The frames ----------
static uint32_t bits(float f) { uint32_t u; memcpy(&u, &f, 4); return u; }
static void new_swapchain(void) {
    static const VkSurfaceTransformFlagBitsKHR turns[] = {1, 2, 4, 8, 0};
    static const uint32_t sizes[][2] = {{2400, 1080}, {1920, 1080}, {1280, 720}, {3120, 1440}, {1080, 1920}, {640, 480}};
    g_swap_fmt = rnd(3) ? VK_FORMAT_R8G8B8A8_UNORM : VK_FORMAT_B8G8R8A8_UNORM; g_pre = turns[rnd(5)];
    const uint32_t *s = sizes[rnd(6)]; int quarter = g_pre == 2 || g_pre == 8; g_ext = (VkExtent2D){s[quarter], s[!quarter]};
    for (int i = 0; i < MAXIMG; i++) { g_simg[i] = (VkImage)(uintptr_t)(0x5000 + rnd(4096)); g_sview[i] = rnd(40) ? (VkImageView)(uintptr_t)(0x7000 + rnd(4096)) : VK_NULL_HANDLE; }
    if (rnd(2)) { call("turned ready"); put64(TURNED_READY(g_swap_fmt)); }
    if (!rnd(4)) for (unsigned k = 0; k < NFRAME; k++) FSR_FREE(k);
}
int main(int argc, char **argv) {
    trace = getenv("TRACE") != NULL;
    uint64_t run = strtoull(argv[1], NULL, 0); seed = (run + 1) * 0x9e3779b97f4a7c15ull;
    pn_live_controls_init(&live);
    red_repeat = 1 + (int)rnd(3);
    if (run % 3 == 1) for (int i = 0; i < 3; i++) fail_at[i] = 1 + rnd(i ? 400 : 40);   // a third of the devices fail now and then
    if (run % 23 == 5) missing = rnd(2) ? "vkCmdDraw" : "vkCreatePipelineLayout";
    init();
    new_swapchain();
    static uint8_t pixels[300 * 200 * 4];
    for (size_t i = 0; i < sizeof pixels; i++) pixels[i] = (uint8_t)rnd(256);
    corners[0] = corners[1] = -1;
    for (int frame = 0; frame < 120; frame++) {
        if (!rnd(25)) new_swapchain();
        if (!rnd(12)) atomic_store(&live.crt_mode, (uint32_t)rnd(7));
        if (!rnd(12)) atomic_store(&live.crt_lines_bits, bits(rnd(2) ? 0 : (float)rnd(900) - 20));
        if (!rnd(12)) atomic_store(&live.fsr_enabled, rnd(2));
        if (!rnd(12)) atomic_store(&live.fsr_sharp_stops_bits, bits((float)rnd(9) / 4 - 0.5f));
        if (!rnd(12)) atomic_store(&live.present_sgsr, rnd(2));
        if (!rnd(12)) atomic_store(&live.present_nearest, rnd(2));
        if (!rnd(20)) atomic_store(&live.overlay_visible, rnd(4) != 0);
        if (!rnd(20)) swap_rb = rnd(3) == 0;
        if (!rnd(20)) origin_ll = (int)rnd(2);
        if (!rnd(20)) for (int i = 0; i < 2; i++) corners[i] = (int)rnd(8) - 1;
        if (!rnd(8)) {   // the launcher's thread
            int w = (int)rnd(301), h = (int)rnd(201), gap = (int)rnd(3) * 4, slot = (int)rnd(20) - 1; if (slot > 1) slot = (int)rnd(2);
            if (w * 4 + gap > 1200) gap = 0;
            call("set block"); put64(nxhost_overlay_set(slot, rnd(6) ? pixels : NULL, w, h, rnd(15) ? w * 4 + gap : w * 4 - 1));
        }
        unsigned k = frame % NFRAME; uint32_t idx = (uint32_t)rnd(MAXIMG); VkCommandBuffer cb = (VkCommandBuffer)(uintptr_t)(0x100 + k);
        FSR_OFF(k);
        static vka_img im; memset(&im, 0, sizeof im);
        im.serial = 1 + rnd(5); im.d.format = 0x25 + (int)rnd(3); im.f.vk = rnd(4) ? VK_FORMAT_R8G8B8A8_SRGB : VK_FORMAT_A2B10G10R10_UNORM_PACK32;
        im.w = 320 + (uint32_t)rnd(1700); im.h = 180 + (uint32_t)rnd(1000); im.inited = rnd(12) != 0; im.aspect = VK_IMAGE_ASPECT_COLOR_BIT; im.samples = 1; im.usage = rnd(12) ? VK_IMAGE_USAGE_SAMPLED_BIT : 0;
        no_view = !rnd(15); g_pfmt = rnd(3) ? 0 : VK_FORMAT_R8G8B8A8_UNORM; fp.optimalTilingFeatures = rnd(5) ? VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT : 0;
        int cx = rnd(2) ? 0 : (int)rnd(100), cy = rnd(2) ? 0 : (int)rnd(60), cw = 1 + (int)rnd(im.w - cx), ch = 1 + (int)rnd(im.h - cy);
#ifdef NEW
        PnVkbPresentOptions opts = pn_vkb_present_options(g_vkp, PRES_LIVE(), g_pre);
        int quarter = opts.quarter_turn;
#else
        int quarter = rot_quarter(g_pre);
#endif
        int ew = (int)(quarter ? g_ext.height : g_ext.width), eh = (int)(quarter ? g_ext.width : g_ext.height);
        int dw = rnd(2) ? ew : 1 + (int)rnd(ew), dh = rnd(2) ? eh : 1 + (int)rnd(eh), dx = (int)rnd(ew - dw + 1), dy = (int)rnd(eh - dh + 1);
        vka_img *shown = rnd(30) ? &im : NULL;
        int usable = shown && im.inited && im.usage && g_sview[idx];
#ifdef NEW
        int crt = usable && opts.crt, sgsr = usable && !crt && opts.sgsr, fsr = usable && opts.fsr;
#else
        int crt = usable && crt_mode(), sgsr = usable && !crt && sgsr_wanted(), fsr = usable && fsr_wanted();
#endif
        call("frame"); put64(crt); put64(sgsr); put64(fsr);
        put64((uint64_t)scale(cb, k, idx, shown, crt, sgsr, fsr, g_pfmt != 0, cx, cy, cw, ch, dx, dy, dw, dh));
        overlay(cb, k, idx);
        call("state"); put64((uint64_t)nxhost_overlay_state()); put64(SGSR_FAILED()); if (!*missing) put64(TURNED_FAILED());
    }
    printf("%s%llu %llu %016llx\n", trace ? "\n" : "", (unsigned long long)run, (unsigned long long)entries, (unsigned long long)sum);
    return 0;
}
