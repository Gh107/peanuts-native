// Thin Vulkan resource primitives and C shims for NVN2's DLSS stand-in (orchestration lives in crates/rt-vk-backend/src/exec/upscale.rs).
// Keeps the compiled FSR 1 (MIT) and Snapdragon GSR2 (BSD-3-Clause, engine/gfx/vk_android/gsr2/LICENSE) SPIR-V blobs shared in place.
#include "vka.h"
#include "vka_dlss_fsr.h"
#include "gsr2/vka_gsr2_spv.h"
#include <stdlib.h>
#include <string.h>

typedef struct { VkImage img; VkDeviceMemory mem; VkImageView view; uint32_t w, h; } wimg;
static struct {
    VkDescriptorSetLayout dsl;
    VkPipelineLayout lay;
    VkPipeline p[PN_VKB_DLSS_NPIPE];
    VkSampler ns, ls;
    wimg w[PN_VKB_DLSS_W_COUNT];
} D;

static bool dlss_push_desc(void) { return V.push_desc != 0; }
static uint32_t dlss_format_features(int fmt) {
    VkFormatProperties fp;
    vk.vkGetPhysicalDeviceFormatProperties(V.pd, (VkFormat)fmt, &fp);
    return fp.optimalTilingFeatures;
}
static int dlss_init(const PnVkbSpirv *shaders, size_t count) {
    if (count != PN_VKB_DLSS_NPIPE) return VK_ERROR_INITIALIZATION_FAILED;
    VkDescriptorSetLayoutBinding b[6];
    for (uint32_t i = 0; i < 6; i++)
        b[i] = (VkDescriptorSetLayoutBinding){i, i < 4 ? VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER : VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL};
    VkDescriptorSetLayoutCreateInfo dl = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, .flags = VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR, .bindingCount = 6, .pBindings = b};
    VkPushConstantRange pc = {VK_SHADER_STAGE_COMPUTE_BIT, 0, 128};
    VkResult r = vk.vkCreateDescriptorSetLayout(V.dev, &dl, NULL, &D.dsl);
    VkPipelineLayoutCreateInfo li = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, .setLayoutCount = 1, .pSetLayouts = &D.dsl, .pushConstantRangeCount = 1, .pPushConstantRanges = &pc};
    if (!r) r = vk.vkCreatePipelineLayout(V.dev, &li, NULL, &D.lay);
    VkSamplerCreateInfo si = {VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO, .magFilter = VK_FILTER_NEAREST, .minFilter = VK_FILTER_NEAREST, .addressModeU = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
                              .addressModeV = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE, .addressModeW = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE, .maxLod = 0.25f};
    if (!r) r = vk.vkCreateSampler(V.dev, &si, NULL, &D.ns);
    si.magFilter = si.minFilter = VK_FILTER_LINEAR;
    if (!r) r = vk.vkCreateSampler(V.dev, &si, NULL, &D.ls);
    for (size_t k = 0; k < count && !r; k++) {
        VkShaderModuleCreateInfo mi = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = shaders[k].bytes, .pCode = shaders[k].words};
        VkShaderModule m = VK_NULL_HANDLE;
        r = vk.vkCreateShaderModule(V.dev, &mi, NULL, &m);
        VkComputePipelineCreateInfo ci = {VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, .stage = {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = m, .pName = "main"}, .layout = D.lay};
        if (!r) r = vk.vkCreateComputePipelines(V.dev, VK_NULL_HANDLE, 1, &ci, NULL, &D.p[k]);
        if (m) vk.vkDestroyShaderModule(V.dev, m, NULL);
    }
    return r;
}
static void wimg_free(void *p) {
    wimg *w = p;
    vk.vkDestroyImageView(V.dev, w->view, NULL);
    vk.vkDestroyImage(V.dev, w->img, NULL);
    vk.vkFreeMemory(V.dev, w->mem, NULL);
    free(p);
}
static int dlss_wimg_get(void *cb, uint32_t slot, uint32_t width, uint32_t height, uint64_t *view, uint64_t *img) {
    if (slot >= PN_VKB_DLSS_W_COUNT) return VK_ERROR_INITIALIZATION_FAILED;
    wimg *w = &D.w[slot];
    if (w->img && w->w == width && w->h == height) {
        *view = (uint64_t)(uintptr_t)w->view;
        *img = (uint64_t)(uintptr_t)w->img;
        return 1;
    }
    if (w->img) {
        wimg *o = malloc(sizeof *o);
        if (o) { *o = *w; vka_after(vka_retire_fence(), wimg_free, o); }
    }
    memset(w, 0, sizeof *w);
    VkImageCreateInfo ci = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D, .format = VK_FORMAT_R16G16B16A16_SFLOAT, .extent = {width, height, 1}, .mipLevels = 1, .arrayLayers = 1,
        .samples = VK_SAMPLE_COUNT_1_BIT, .tiling = VK_IMAGE_TILING_OPTIMAL, .usage = VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT};
    VkResult r = vk.vkCreateImage(V.dev, &ci, NULL, &w->img);
    VkMemoryRequirements mr = {0};
    if (!r) vk.vkGetImageMemoryRequirements(V.dev, w->img, &mr);
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size, .memoryTypeIndex = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0)};
    if (!r && ai.memoryTypeIndex == UINT32_MAX) r = VK_ERROR_OUT_OF_DEVICE_MEMORY;
    if (!r) r = vk.vkAllocateMemory(V.dev, &ai, NULL, &w->mem);
    if (!r) r = vk.vkBindImageMemory(V.dev, w->img, w->mem, 0);
    VkImageViewCreateInfo vi = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = w->img, .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = VK_FORMAT_R16G16B16A16_SFLOAT, .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
    if (!r) r = vk.vkCreateImageView(V.dev, &vi, NULL, &w->view);
    if (r) {
        if (w->view) vk.vkDestroyImageView(V.dev, w->view, NULL);
        if (w->img) vk.vkDestroyImage(V.dev, w->img, NULL);
        if (w->mem) vk.vkFreeMemory(V.dev, w->mem, NULL);
        memset(w, 0, sizeof *w);
        return r < 0 ? r : -1;
    }
    vka_img_barrier(cb, w->img, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL);
    VkClearColorValue z = {{0, 0, 0, 0}};
    VkImageSubresourceRange rg = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
    vk.vkCmdClearColorImage(cb, w->img, VK_IMAGE_LAYOUT_GENERAL, &z, 1, &rg);
    w->w = width;
    w->h = height;
    *view = (uint64_t)(uintptr_t)w->view;
    *img = (uint64_t)(uintptr_t)w->img;
    return 2;
}
static void dpass(void *cb, int pipe, const uint64_t in[4], const uint8_t linear[4], uint64_t o0, uint64_t o1, const uint32_t pc[32], uint32_t w, uint32_t h) {
    VkDescriptorImageInfo ii[6];
    VkWriteDescriptorSet wr[6];
    for (int i = 0; i < 6; i++) {
        VkImageView iv = i < 4 ? (VkImageView)(uintptr_t)(in[i] ? in[i] : in[0]) : (VkImageView)(uintptr_t)(i == 4 || !o1 ? o0 : o1);
        VkSampler sm = i < 4 ? (linear[i] ? D.ls : D.ns) : VK_NULL_HANDLE;
        ii[i] = (VkDescriptorImageInfo){sm, iv, VK_IMAGE_LAYOUT_GENERAL};
        wr[i] = (VkWriteDescriptorSet){VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstBinding = (uint32_t)i, .descriptorCount = 1,
                                       .descriptorType = i < 4 ? VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER : VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, .pImageInfo = &ii[i]};
    }
    vk.vkCmdBindPipeline(cb, VK_PIPELINE_BIND_POINT_COMPUTE, D.p[pipe]);
    vk.vkCmdPushDescriptorSetKHR(cb, VK_PIPELINE_BIND_POINT_COMPUTE, D.lay, 0, 6, wr);
    vk.vkCmdPushConstants(cb, D.lay, VK_SHADER_STAGE_COMPUTE_BIT, 0, 128, pc);
    vk.vkCmdDispatch(cb, (w + 7) / 8, (h + 7) / 8, 1);
    vka_dyn_invalidate();   // recorded between the game's dispatches (vka_exec.c dlss_eval): the next dispatch pushes again (vka_draw.c push_same), as after nf_pass
    vka_barrier(cb);
}
static void dlss_blit(void *cb, uint64_t src, vka_img *d, uint32_t dl, int dx, int dy, int ow, int oh) {
    VkImageBlit bl = {{VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {{0, 0, 0}, {ow, oh, 1}}, {VK_IMAGE_ASPECT_COLOR_BIT, dl, 0, 1}, {{dx, dy, 0}, {dx + ow, dy + oh, 1}}};
    vk.vkCmdBlitImage(cb, (VkImage)(uintptr_t)src, VK_IMAGE_LAYOUT_GENERAL, d->img, VK_IMAGE_LAYOUT_GENERAL, 1, &bl, VK_FILTER_NEAREST);
    vka_barrier(cb);
}
static void dlss_barrier(void *cb) { vka_barrier(cb); }
static uint64_t dlss_src_view(vka_img *im, uint32_t lv, uint32_t asp, int fmt) {
    if (im->samples > 1 || !(im->usage & VK_IMAGE_USAGE_SAMPLED_BIT)) return 0;
    return (uint64_t)(uintptr_t)vka_view(im, fmt ? fmt : im->f.view ? im->f.view : im->f.vk, VK_IMAGE_VIEW_TYPE_2D, asp, lv, 1, 0, 1, NULL);
}
static vka_img *dlss_tex_image(const PnNvnTexture *t, void *cb) { return vka_tex_get((const tex_t *)t, cb); }

static const PnVkbDlssHost dlss_host = {
    .shaders = {
        {vka_dlss_prep, sizeof vka_dlss_prep},
        {vka_dlss_easu, sizeof vka_dlss_easu},
        {vka_dlss_rcas, sizeof vka_dlss_rcas},
        {vka_gsr2_convert, sizeof vka_gsr2_convert},
        {vka_gsr2_activate, sizeof vka_gsr2_activate},
        {vka_gsr2_upscale, sizeof vka_gsr2_upscale},
        {vka_dlss_copy, sizeof vka_dlss_copy},
    },
    .push_desc = dlss_push_desc,
    .init = dlss_init,
    .format_features = dlss_format_features,
    .wimg_get = dlss_wimg_get,
    .dpass = dpass,
    .blit = dlss_blit,
    .barrier = dlss_barrier,
    .src_view = dlss_src_view,
    .tex_image = dlss_tex_image,
};

int vka_dlss_ready(void) { return pn_vkb_upscale_ready(&dlss_host); }
int vka_dlss_scale(VkCommandBuffer cb, VkImageView in, int sx, int sy, int iw, int ih, uint32_t tw, uint32_t th, vka_img *d, uint32_t dl, int dx, int dy, int ow, int oh, int enc) {
    return pn_vkb_upscale_scale(&dlss_host, cb, (uint64_t)(uintptr_t)in, sx, sy, iw, ih, tw, th, d, dl, dx, dy, ow, oh, enc);
}
int vka_dlss_run(VkCommandBuffer cb, const p_dlss *o, int mode, vka_img *s, uint32_t sl, VkFormat sfmt, int sx, int sy, int iw, int ih, vka_img *d, uint32_t dl, int enc, int dx, int dy, int ow, int oh) {
    return pn_vkb_upscale_run(&dlss_host, cb, o, mode, s, sl, (int)sfmt, sx, sy, iw, ih, d, dl, enc, dx, dy, ow, oh);
}
