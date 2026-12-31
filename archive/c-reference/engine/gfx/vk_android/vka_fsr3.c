// FSR 3.1 temporal upscaling in place of an NVN2 game's DLSS evaluation (Fire Emblem Fortune's Weave). The game renders its scene with a sub-pixel camera jitter each
// frame and hands DLSS the jittered colour, depth, motion vectors and the jitter; a spatial scaler (the linear copy, FSR 1) keeps the jitter, so the whole scene shakes by a
// fraction of a pixel every frame. FSR 3.1 takes the same inputs as DLSS and accumulates the frames along the motion vectors, which removes the jitter and the aliasing.
// The passes, internal images and constants follow AMD's ffx_fsr3upscaler.cpp (FidelityFX SDK 1.1.4, FSR 3.1.4); the shaders (fsr3/*.h, third_party/fidelityfx-fsr3, MIT) are
// the SDK's GLSL passes compiled for reversed depth, HDR colour, render-size motion vectors, no half precision, the SPD passes with and without wave operations. Rebuilt and checked by tools/fsr3_shaders.py.
// Pure orchestration (resource sizing, pyramid/mip counts, history/frame/jitter/exposure/reset state, recreate triggers, UBO packing, Lanczos-2 LUT, wave selection, and
// dispatch planning) lives in crates/rt-vk-backend/src/exec/upscale.rs. This file keeps only the Vulkan pipelines, push descriptors, images, and command recording.
// Every image stays in GENERAL. DM_VK_DLSS=4 picks it (the Upscaler row's FSR 3.1) (the caller then uses FSR 1 or the linear copy)
#include "vka.h"
#include "vka_hal.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include "fsr3/fsr3_prepare_inputs.h"
#include "fsr3/fsr3_luma_pyramid_nowave.h"
#include "fsr3/fsr3_luma_pyramid.h"
#include "fsr3/fsr3_shading_change_pyramid.h"
#include "fsr3/fsr3_shading_change_pyramid_nowave.h"
#include "fsr3/fsr3_shading_change.h"
#include "fsr3/fsr3_prepare_reactivity.h"
#include "fsr3/fsr3_luma_instability.h"
#include "fsr3/fsr3_accumulate.h"
#include "fsr3/fsr3_accumulate_sharpen.h"
#include "fsr3/fsr3_rcas.h"

_Static_assert(sizeof(PnVkbFsr3Consts) == 148, "cbFSR3Upscaler");
_Static_assert(sizeof(PnVkbFsr3Spd) == 24, "cbSPD");
_Static_assert(VK_IMAGE_USAGE_TRANSFER_DST_BIT == 0x2u && VK_IMAGE_USAGE_STORAGE_BIT == 0x8u, "image usage flags");
_Static_assert(VK_IMAGE_ASPECT_COLOR_BIT == 0x1u && VK_IMAGE_ASPECT_DEPTH_BIT == 0x2u, "image aspect flags");
_Static_assert(VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT == 0x1u && VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT == 0x2u && VK_FORMAT_FEATURE_STORAGE_IMAGE_ATOMIC_BIT == 0x4u, "format feature bits");
_Static_assert(VK_FORMAT_FEATURE_BLIT_SRC_BIT == 0x400u && VK_FORMAT_FEATURE_BLIT_DST_BIT == 0x800u && VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT == 0x1000u, "blit feature bits");
_Static_assert(VK_FORMAT_R16G16B16A16_SFLOAT == 97, "RGBA16F enum");

// Each pass's bindings in order: T a sampled image, I a storage image, U a uniform buffer (FSR3UPSCALER_BIND_* in the pass files)
static const char *const g_kinds[PN_VKB_FSR3_NPASS] = {"TTTIIIIIU", "TTIIIIIIIIIUU", "TTTTIIIIIIIUU", "TIU", "TTTTTTTTTIIIU", "TTTTTTTIIU", "TTTTTTTTTIIIU", "TTTTTTTTTIIIU", "TTIUU"};
static const struct { const uint32_t *code; size_t size; } g_code[PN_VKB_FSR3_NPASS] = {
    {FSR3_UPSCALER_PREPARE_INPUTS_COMP_SPV, sizeof FSR3_UPSCALER_PREPARE_INPUTS_COMP_SPV},
    {FSR3_UPSCALER_LUMA_PYRAMID_NOWAVE_COMP_SPV, sizeof FSR3_UPSCALER_LUMA_PYRAMID_NOWAVE_COMP_SPV},
    {FSR3_UPSCALER_SHADING_CHANGE_PYRAMID_NOWAVE_COMP_SPV, sizeof FSR3_UPSCALER_SHADING_CHANGE_PYRAMID_NOWAVE_COMP_SPV},
    {FSR3_UPSCALER_SHADING_CHANGE_COMP_SPV, sizeof FSR3_UPSCALER_SHADING_CHANGE_COMP_SPV},
    {FSR3_UPSCALER_PREPARE_REACTIVITY_COMP_SPV, sizeof FSR3_UPSCALER_PREPARE_REACTIVITY_COMP_SPV},
    {FSR3_UPSCALER_LUMA_INSTABILITY_COMP_SPV, sizeof FSR3_UPSCALER_LUMA_INSTABILITY_COMP_SPV},
    {FSR3_UPSCALER_ACCUMULATE_COMP_SPV, sizeof FSR3_UPSCALER_ACCUMULATE_COMP_SPV},
    {FSR3_UPSCALER_ACCUMULATE_SHARPEN_COMP_SPV, sizeof FSR3_UPSCALER_ACCUMULATE_SHARPEN_COMP_SPV},
    {FSR3_UPSCALER_RCAS_COMP_SPV, sizeof FSR3_UPSCALER_RCAS_COMP_SPV},
};

typedef struct { VkImage img; VkDeviceMemory mem; VkImageView view, lv[16]; uint32_t levels; } f3_tex;
typedef struct {
    f3_tex acc[2], luma[2], luma_hist[2], up[2];
    f3_tex farthest, shading, locks, spd, farthest_mip1, dmv, ddepth, prev_depth, dreact, info, spd_atomic, lut, def_react, out;
    uint32_t rw, rh, uw, uh; VkFormat out_fmt;
} f3_res;

static struct {
    int state;   // 0 not tried, 1 ready, -1 failed
    VkSampler point, linear;
    VkDescriptorSetLayout dsl[PN_VKB_FSR3_NPASS]; VkPipelineLayout lay[PN_VKB_FSR3_NPASS]; VkPipeline pipe[PN_VKB_FSR3_NPASS];
    VkBuffer ubo; VkDeviceMemory ubo_mem; uint8_t *ubo_map;
    f3_res *res;
} F;

static void tex_free(f3_tex *t) {
    for (uint32_t i = 0; i < t->levels && t->levels > 1; i++) if (t->lv[i]) vk.vkDestroyImageView(V.dev, t->lv[i], NULL);
    if (t->view) vk.vkDestroyImageView(V.dev, t->view, NULL);
    if (t->img) vk.vkDestroyImage(V.dev, t->img, NULL);
    if (t->mem) vk.vkFreeMemory(V.dev, t->mem, NULL);
    memset(t, 0, sizeof *t);
}
static void res_free(void *p) {
    f3_res *r = p;
    f3_tex *all = (f3_tex *)r; size_t n = offsetof(f3_res, rw) / sizeof(f3_tex);
    for (size_t i = 0; i < n; i++) tex_free(&all[i]);
    free(r);
}
static VkImageView mkview(VkImage img, VkFormat fmt, uint32_t base, uint32_t n) {
    VkImageViewCreateInfo vi = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = img, .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = fmt,
                                .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, base, n, 0, 1}};
    VkImageView v = VK_NULL_HANDLE;
    return vk.vkCreateImageView(V.dev, &vi, NULL, &v) ? VK_NULL_HANDLE : v;
}
static int tex_make(f3_tex *t, VkFormat fmt, uint32_t w, uint32_t h, uint32_t levels, VkImageUsageFlags extra) {
    VkImageUsageFlags usage = VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | extra | (fmt == VK_FORMAT_R16_SNORM ? 0 : VK_IMAGE_USAGE_STORAGE_BIT);
    VkImageCreateInfo ci = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D, .format = fmt, .extent = {w ? w : 1, h ? h : 1, 1}, .mipLevels = levels,
                            .arrayLayers = 1, .samples = VK_SAMPLE_COUNT_1_BIT, .tiling = VK_IMAGE_TILING_OPTIMAL, .usage = usage};
    if (vk.vkCreateImage(V.dev, &ci, NULL, &t->img)) return 0;
    VkMemoryRequirements mr; vk.vkGetImageMemoryRequirements(V.dev, t->img, &mr);
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size, .memoryTypeIndex = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0)};
    if (ai.memoryTypeIndex == UINT32_MAX || vk.vkAllocateMemory(V.dev, &ai, NULL, &t->mem) || vk.vkBindImageMemory(V.dev, t->img, t->mem, 0)) return 0;
    t->levels = levels;
    if (!(t->view = mkview(t->img, fmt, 0, levels))) return 0;
    if (levels > 1) for (uint32_t i = 0; i < levels && i < 16; i++) if (!(t->lv[i] = mkview(t->img, fmt, i, 1))) return 0;
    return 1;
}

// What the passes need from the device, checked before anything is made (the caller then uses FSR 1): push descriptors (every pass binds that way), the storage image features
// the SPIR-V declares (StorageImageExtendedFormats, StorageImageWriteWithoutFormat; vka_dev.c enables every feature the device has, so supported means enabled), and each
// internal format as checked by pn_vkb_fsr3_format_supported.
static const VkFormat g_storage_fmts[] = {VK_FORMAT_R8_UNORM, VK_FORMAT_R16_SFLOAT, VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R16G16B16A16_SFLOAT, VK_FORMAT_R16G16_SFLOAT,
                                          VK_FORMAT_R32_SFLOAT, VK_FORMAT_R32_UINT, VK_FORMAT_R32G32B32A32_SFLOAT};
static const char *f3_missing(void) {
    if (!V.push_desc || !vk.vkCmdPushDescriptorSetKHR) return "push descriptors (VK_KHR_push_descriptor)";
    if (V.max_push < 15) return "15 push descriptors per set";   // the largest pass: 13 bindings and the 2 samplers
    VkPhysicalDeviceFeatures pf; vk.vkGetPhysicalDeviceFeatures(V.pd, &pf);
    if (!pf.shaderStorageImageExtendedFormats) return "shaderStorageImageExtendedFormats";
    if (!pf.shaderStorageImageWriteWithoutFormat) return "shaderStorageImageWriteWithoutFormat";
    for (size_t i = 0; i < sizeof g_storage_fmts / sizeof *g_storage_fmts; i++) {
        VkFormatProperties fp; vk.vkGetPhysicalDeviceFormatProperties(V.pd, g_storage_fmts[i], &fp);
        if (!pn_vkb_fsr3_format_supported((int32_t)g_storage_fmts[i], fp.optimalTilingFeatures)) { static char b[64]; snprintf(b, sizeof b, "storage format %d", g_storage_fmts[i]); return b; }
    }
    VkFormatProperties fp; vk.vkGetPhysicalDeviceFormatProperties(V.pd, VK_FORMAT_R16_SNORM, &fp);
    if (!pn_vkb_fsr3_format_supported((int32_t)VK_FORMAT_R16_SNORM, fp.optimalTilingFeatures)) return "sampled R16_SNORM";
    return NULL;
}
static void f3_teardown(void) {   // a setup that failed part way: what was made goes, F.state stays -1
    for (size_t p = 0; p < PN_VKB_FSR3_NPASS; p++) {
        if (F.pipe[p]) vk.vkDestroyPipeline(V.dev, F.pipe[p], NULL);
        if (F.lay[p]) vk.vkDestroyPipelineLayout(V.dev, F.lay[p], NULL);
        if (F.dsl[p]) vk.vkDestroyDescriptorSetLayout(V.dev, F.dsl[p], NULL);
        F.pipe[p] = VK_NULL_HANDLE; F.lay[p] = VK_NULL_HANDLE; F.dsl[p] = VK_NULL_HANDLE;
    }
    if (F.ubo_map) vk.vkUnmapMemory(V.dev, F.ubo_mem);
    if (F.ubo) vk.vkDestroyBuffer(V.dev, F.ubo, NULL);
    if (F.ubo_mem) vk.vkFreeMemory(V.dev, F.ubo_mem, NULL);
    if (F.point) vk.vkDestroySampler(V.dev, F.point, NULL);
    if (F.linear) vk.vkDestroySampler(V.dev, F.linear, NULL);
    F.ubo_map = NULL; F.ubo = VK_NULL_HANDLE; F.ubo_mem = VK_NULL_HANDLE; F.point = F.linear = VK_NULL_HANDLE;
}

static int f3_ready(void) {
    if (F.state) return F.state > 0;
    F.state = -1;
    const char *miss = f3_missing();
    if (miss) { VRED("FSR 3.1: the device lacks %s; the scene is scaled with FSR 1", miss); return 0; }
    VkSamplerCreateInfo si = {VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO, .magFilter = VK_FILTER_NEAREST, .minFilter = VK_FILTER_NEAREST, .mipmapMode = VK_SAMPLER_MIPMAP_MODE_NEAREST,
        .addressModeU = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE, .addressModeV = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE, .addressModeW = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
        .maxAnisotropy = 1, .maxLod = VK_LOD_CLAMP_NONE};
    VkResult r = vk.vkCreateSampler(V.dev, &si, NULL, &F.point);
    si.magFilter = si.minFilter = VK_FILTER_LINEAR; si.mipmapMode = VK_SAMPLER_MIPMAP_MODE_LINEAR;
    if (!r) r = vk.vkCreateSampler(V.dev, &si, NULL, &F.linear);
    VkSampler samplers[2] = {F.point, F.linear};
    VkPhysicalDeviceSubgroupProperties sg = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SUBGROUP_PROPERTIES};
    VkPhysicalDeviceProperties2 pp = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &sg};
    if (vk.vkGetPhysicalDeviceProperties2) vk.vkGetPhysicalDeviceProperties2(V.pd, &pp);
    bool quads = pn_vkb_fsr3_use_wave_quads(vka_hal_defaults()->fsr3_wave != 0,
                                            (sg.supportedOperations & VK_SUBGROUP_FEATURE_QUAD_BIT) != 0,
                                            (sg.supportedStages & VK_SHADER_STAGE_COMPUTE_BIT) != 0);
    for (size_t p = 0; p < PN_VKB_FSR3_NPASS && !r; p++) {
        VkDescriptorSetLayoutBinding b[16]; uint32_t n = 0;
        for (const char *k = g_kinds[p]; *k; k++, n++)
            b[n] = (VkDescriptorSetLayoutBinding){n, *k == 'T' ? VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE : *k == 'I' ? VK_DESCRIPTOR_TYPE_STORAGE_IMAGE : VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER,
                                                  1, VK_SHADER_STAGE_COMPUTE_BIT, NULL};
        for (int s = 0; s < 2; s++, n++) b[n] = (VkDescriptorSetLayoutBinding){1000 + s, VK_DESCRIPTOR_TYPE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, &samplers[s]};
        VkDescriptorSetLayoutCreateInfo dci = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, .flags = VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR, .bindingCount = n, .pBindings = b};
        r = vk.vkCreateDescriptorSetLayout(V.dev, &dci, NULL, &F.dsl[p]);
        VkPipelineLayoutCreateInfo li = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, .setLayoutCount = 1, .pSetLayouts = &F.dsl[p]};
        if (!r) r = vk.vkCreatePipelineLayout(V.dev, &li, NULL, &F.lay[p]);
        const uint32_t *code = g_code[p].code;
        size_t size = g_code[p].size;
        if (quads && p == PN_VKB_FSR3_PASS_LUMA) { code = FSR3_UPSCALER_LUMA_PYRAMID_COMP_SPV; size = sizeof FSR3_UPSCALER_LUMA_PYRAMID_COMP_SPV; }
        else if (quads && p == PN_VKB_FSR3_PASS_SCP) { code = FSR3_UPSCALER_SHADING_CHANGE_PYRAMID_COMP_SPV; size = sizeof FSR3_UPSCALER_SHADING_CHANGE_PYRAMID_COMP_SPV; }
        VkShaderModuleCreateInfo mi = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = size, .pCode = code};
        VkShaderModule m = VK_NULL_HANDLE;
        if (!r) r = vk.vkCreateShaderModule(V.dev, &mi, NULL, &m);
        VkComputePipelineCreateInfo ci = {VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
            .stage = {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = m, .pName = "main"}, .layout = F.lay[p]};
        if (!r) r = vk.vkCreateComputePipelines(V.dev, VK_NULL_HANDLE, 1, &ci, NULL, &F.pipe[p]);
        if (m) vk.vkDestroyShaderModule(V.dev, m, NULL);
        if (r) VRED("FSR 3.1: pass %zu: %d", p, r);
    }
    VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = PN_VKB_FSR3_LUT_OFF + 256, .usage = VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT | VK_BUFFER_USAGE_TRANSFER_SRC_BIT};
    if (!r) r = vk.vkCreateBuffer(V.dev, &bi, NULL, &F.ubo);
    VkMemoryRequirements mr = {0}; if (!r) vk.vkGetBufferMemoryRequirements(V.dev, F.ubo, &mr);
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size,
        .memoryTypeIndex = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0)};
    if (!r && ai.memoryTypeIndex == UINT32_MAX) r = VK_ERROR_OUT_OF_DEVICE_MEMORY;
    if (!r) r = vk.vkAllocateMemory(V.dev, &ai, NULL, &F.ubo_mem);
    if (!r) r = vk.vkBindBufferMemory(V.dev, F.ubo, F.ubo_mem, 0);
    if (!r) r = vk.vkMapMemory(V.dev, F.ubo_mem, 0, VK_WHOLE_SIZE, 0, (void **)&F.ubo_map);
    if (r) { VRED("FSR 3.1: setup %d; the scene is scaled with FSR 1", r); f3_teardown(); return 0; }
    F.state = 1;
    VLOG("FSR 3.1 upscaler ready (DLSS replacement; pyramids %s; DM_VK_DLSS=4, DM_VK_FSR3_SHARP sharpness 0-1)", quads ? "with quad shuffles" : "wave-free");
    return 1;
}

static f3_res *res_make(uint32_t rw, uint32_t rh, uint32_t uw, uint32_t uh, uint32_t spd_levels, VkFormat out_fmt, int need_out) {
    f3_res *r = calloc(1, sizeof *r);
    if (!r) return NULL;
    int ok = 1;
    for (int i = 0; i < 2 && ok; i++)
        ok = tex_make(&r->acc[i], VK_FORMAT_R8_UNORM, rw, rh, 1, 0) && tex_make(&r->luma[i], VK_FORMAT_R16_SFLOAT, rw, rh, 1, 0) &&
             tex_make(&r->luma_hist[i], VK_FORMAT_R8G8B8A8_UNORM, rw, rh, 1, 0) && tex_make(&r->up[i], VK_FORMAT_R16G16B16A16_SFLOAT, uw, uh, 1, 0);
    uint32_t hw = rw / 2, hh = rh / 2;
    ok = ok && tex_make(&r->farthest, VK_FORMAT_R16_SFLOAT, rw, rh, 1, 0) && tex_make(&r->shading, VK_FORMAT_R8_UNORM, hw, hh, 1, 0) &&
         tex_make(&r->locks, VK_FORMAT_R8_UNORM, uw, uh, 1, 0) && tex_make(&r->spd, VK_FORMAT_R16G16_SFLOAT, hw, hh, spd_levels, 0) &&
         tex_make(&r->farthest_mip1, VK_FORMAT_R16_SFLOAT, hw, hh, 1, 0) && tex_make(&r->dmv, VK_FORMAT_R16G16_SFLOAT, rw, rh, 1, 0) &&
         tex_make(&r->ddepth, VK_FORMAT_R32_SFLOAT, rw, rh, 1, 0) && tex_make(&r->prev_depth, VK_FORMAT_R32_UINT, rw, rh, 1, 0) &&
         tex_make(&r->dreact, VK_FORMAT_R8G8B8A8_UNORM, rw, rh, 1, 0) && tex_make(&r->info, VK_FORMAT_R32G32B32A32_SFLOAT, 1, 1, 1, 0) &&
         tex_make(&r->spd_atomic, VK_FORMAT_R32_UINT, 1, 1, 1, 0) && tex_make(&r->lut, VK_FORMAT_R16_SNORM, PN_VKB_FSR3_LUT_LEN, 1, 1, 0) &&
         tex_make(&r->def_react, VK_FORMAT_R8_UNORM, 1, 1, 1, 0) &&
         (!need_out || tex_make(&r->out, out_fmt, uw, uh, 1, VK_IMAGE_USAGE_TRANSFER_SRC_BIT));
    if (!ok) { VRED("FSR 3.1: internal images %ux%u -> %ux%u could not be made", rw, rh, uw, uh); res_free(r); return NULL; }
    r->rw = rw; r->rh = rh; r->uw = uw; r->uh = uh; r->out_fmt = out_fmt;
    VLOG("FSR 3.1 upscaler: %ux%u -> %ux%u (%s output)", rw, rh, uw, uh, need_out ? "copied" : "direct");
    return r;
}

static void pass(VkCommandBuffer cb, int p, const VkImageView *views, uint32_t gx, uint32_t gy, uint32_t ubo_off) {
    VkWriteDescriptorSet w[16]; VkDescriptorImageInfo ii[16]; VkDescriptorBufferInfo bi[4]; uint32_t n = 0, nb = 0, ni = 0;
    for (const char *k = g_kinds[p]; *k; k++, n++) {
        w[n] = (VkWriteDescriptorSet){VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstBinding = n, .descriptorCount = 1};
        if (*k == 'U') {
            // the pass's uniform blocks in order: cbFSR3Upscaler, then cbSPD (the pyramids) or cbRCAS
            uint32_t which = nb == 0 ? 0 : (p == PN_VKB_FSR3_PASS_RCAS ? 2 : 1);
            bi[nb] = (VkDescriptorBufferInfo){F.ubo, ubo_off + which * PN_VKB_FSR3_SLOT, PN_VKB_FSR3_SLOT};
            w[n].descriptorType = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER; w[n].pBufferInfo = &bi[nb++];
        } else {
            ii[ni] = (VkDescriptorImageInfo){VK_NULL_HANDLE, views[ni], VK_IMAGE_LAYOUT_GENERAL};
            w[n].descriptorType = *k == 'T' ? VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE : VK_DESCRIPTOR_TYPE_STORAGE_IMAGE; w[n].pImageInfo = &ii[ni++];
        }
    }
    vk.vkCmdBindPipeline(cb, VK_PIPELINE_BIND_POINT_COMPUTE, F.pipe[p]);
    vk.vkCmdPushDescriptorSetKHR(cb, VK_PIPELINE_BIND_POINT_COMPUTE, F.lay[p], 0, n, w);
    vk.vkCmdDispatch(cb, gx, gy, 1);
    vka_dyn_invalidate();   // recorded between the game's dispatches (vka_exec.c dlss_eval): the next dispatch pushes again (vka_draw.c push_same), as after nf_pass
    VkMemoryBarrier mb = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = VK_ACCESS_SHADER_WRITE_BIT, .dstAccessMask = VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT};
    vk.vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, 0, 1, &mb, 0, NULL, 0, NULL);
    if (vka_gp_active) vka_gp_mark(cb, "fsr3-pass", 1000 + p);   // DM_VK_GPUPROF: each pass a step (site fsr3-pass:1000 + pass)
}
static void clear(VkCommandBuffer cb, VkImage img, float v0, float v1) {
    VkClearColorValue c = {.float32 = {v0, v1, 0, 0}};
    VkImageSubresourceRange all = {VK_IMAGE_ASPECT_COLOR_BIT, 0, VK_REMAINING_MIP_LEVELS, 0, 1};
    vk.vkCmdClearColorImage(cb, img, VK_IMAGE_LAYOUT_GENERAL, &c, 1, &all);
}

int vka_dlss_fsr3(VkCommandBuffer cb, vka_img *src, VkFormat sfmt, vka_img *dst, int enc, vka_img *depth, vka_img *motion, const p_dlss_t2t *o) {
    const p_copy_t2t *c = &o->c;
    const NVNcopyRegion *s = &c->sr, *d = &c->dr;
    if (!src || !dst || !depth || !motion || src == dst) { VRED_ONCE("FSR 3.1: the evaluation lacks %s", !depth ? "depth" : !motion ? "motion vectors" : "colour"); return 0; }
    if (!f3_ready()) return 0;

    VkFormatProperties fp; vk.vkGetPhysicalDeviceFormatProperties(V.pd, dst->f.vk, &fp);
    struct timespec now; clock_gettime(CLOCK_MONOTONIC, &now);
    f3_res *R = F.res;
    PnVkbFsr3EvalInput inp = {
        .src_x = s->xoffset, .src_y = s->yoffset, .rw = (uint32_t)s->width, .rh = (uint32_t)s->height,
        .src_w = src->w, .src_h = src->h, .src_aspect = src->aspect, .src_samples = src->samples, .src_base = src->base,
        .dst_x = d->xoffset, .dst_y = d->yoffset, .ow = (uint32_t)d->width, .oh = (uint32_t)d->height,
        .dst_w = dst->w, .dst_h = dst->h, .dst_aspect = dst->aspect, .dst_samples = dst->samples, .dst_base = dst->base,
        .dst_vk_fmt = dst->f.vk, .dst_usage = dst->usage, .dst_fmt_features = fp.optimalTilingFeatures,
        .depth_w = depth->w, .depth_h = depth->h, .depth_aspect = depth->aspect, .depth_samples = depth->samples,
        .motion_w = motion->w, .motion_h = motion->h,
        .enc = enc, .dlss_ready = enc ? vka_dlss_ready() != 0 : false,
        .reset = o->reset, .jitter = {o->jitter[0], o->jitter[1]}, .mv = {o->mv[0], o->mv[1]},
        .now_ns = (uint64_t)now.tv_sec * 1000000000ull + (uint64_t)now.tv_nsec,
        .has_res = R != NULL, .cur_rw = R ? R->rw : 0, .cur_rh = R ? R->rh : 0,
        .cur_uw = R ? R->uw : 0, .cur_uh = R ? R->uh : 0,
        .cur_out_fmt = R ? (int32_t)R->out_fmt : 0, .cur_has_out = R && R->out.img != VK_NULL_HANDLE,
    };
    PnVkbFsr3Target tgt;
    int rc = pn_vkb_fsr3_resolve_target(&inp, &tgt);
    if (rc == PN_VKB_FSR3_TARGET_BAD_GEOMETRY) {
        VRED_ONCE("FSR 3.1: unsupported evaluation (colour %ux%u+%d,%d of %ux%u, depth %ux%u, motion %ux%u, output %ux%u+%d,%d of %ux%u)",
                  inp.rw, inp.rh, inp.src_x, inp.src_y, src->w, src->h, depth->w, depth->h, motion->w, motion->h,
                  inp.ow, inp.oh, inp.dst_x, inp.dst_y, dst->w, dst->h);
        return 0;
    }
    if (rc == PN_VKB_FSR3_TARGET_BAD_FORMAT) {
        VRED_ONCE("FSR 3.1: output format %d is not a storage format (or no encoding copy for sRGB)", dst->f.vk);
        return 0;
    }
    if (rc != PN_VKB_FSR3_TARGET_OK) return 0;

    // The colour through the texture's own view format: an sRGB input arrives linear, as on the console (its raw UNORM values read as linear were too bright)
    VkImageView vcol = vka_view(src, sfmt ? sfmt : src->f.view ? src->f.view : src->f.vk, VK_IMAGE_VIEW_TYPE_2D, VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1, NULL);
    VkImageView vdep = vka_view(depth, depth->f.vk, VK_IMAGE_VIEW_TYPE_2D, VK_IMAGE_ASPECT_DEPTH_BIT, 0, 1, 0, 1, NULL);
    VkImageView vmv = vka_view(motion, motion->f.vk, VK_IMAGE_VIEW_TYPE_2D, VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1, NULL);
    VkImageView vout = tgt.direct ? vka_view(dst, dst->f.vk, VK_IMAGE_VIEW_TYPE_2D, VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1, NULL) : VK_NULL_HANDLE;
    if (!vcol || !vdep || !vmv || (tgt.direct && !vout)) { VRED_ONCE("FSR 3.1: input views (%p %p %p %p)", (void *)vcol, (void *)vdep, (void *)vmv, (void *)vout); return 0; }

    // Images by sizes; the old set goes once the GPU is past it
    if (tgt.recreate) {
        f3_res *n = res_make(inp.rw, inp.rh, tgt.uw, tgt.uh, tgt.spd_levels, (VkFormat)tgt.out_fmt, !tgt.direct);
        if (!n) return 0;
        if (R) vka_after(vka_retire_fence(), res_free, R);
        F.res = R = n;
    }
    if (!tgt.direct) vout = R->out.view;

    PnVkbFsr3Plan plan;
    if (!pn_vkb_fsr3_plan_eval(&inp, &tgt, &plan)) return 0;
    static int logged;
    if (logged < 3) { logged++; VLOG("FSR 3.1 evaluation: %ux%u -> %ux%u, jitter %.3f %.3f, motion scale %.1f %.1f, reset %u, depth format %d, motion format %d",
                                     inp.rw, inp.rh, tgt.uw, tgt.uh, o->jitter[0], o->jitter[1], o->mv[0], o->mv[1], o->reset, depth->f.vk, motion->f.vk); }

    memcpy(F.ubo_map + plan.ubo_off, &plan.consts, sizeof plan.consts);
    memcpy(F.ubo_map + plan.ubo_off + PN_VKB_FSR3_SLOT, &plan.spd, sizeof plan.spd);
    memcpy(F.ubo_map + plan.ubo_off + 2 * PN_VKB_FSR3_SLOT, plan.rcas, sizeof plan.rcas);

    // The game's draws wrote the inputs; the previous evaluation our images
    vka_barrier(cb);
    const uint32_t p = plan.prev_parity, q = plan.parity;
    if (plan.first) {
        f3_tex *all = (f3_tex *)R; size_t n = offsetof(f3_res, rw) / sizeof(f3_tex);
        for (size_t i = 0; i < n; i++) if (all[i].img) vka_img_barrier(cb, all[i].img, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL);
        int16_t lut[PN_VKB_FSR3_LUT_LEN];
        pn_vkb_fsr3_build_lut(lut, PN_VKB_FSR3_LUT_LEN);
        memcpy(F.ubo_map + PN_VKB_FSR3_LUT_OFF, lut, sizeof lut);
        VkBufferImageCopy bc = {.bufferOffset = PN_VKB_FSR3_LUT_OFF, .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, .imageExtent = {PN_VKB_FSR3_LUT_LEN, 1, 1}};
        vk.vkCmdCopyBufferToImage(cb, F.ubo, R->lut.img, VK_IMAGE_LAYOUT_GENERAL, 1, &bc);
        for (size_t i = 0; i < n; i++) if (all[i].img && &all[i] != &R->lut && &all[i] != &R->info) clear(cb, all[i].img, 0, 0);
    }
    clear(cb, R->prev_depth.img, 0, 0); clear(cb, R->spd_atomic.img, 0, 0); clear(cb, R->spd.img, 0, 0);
    if (plan.reset) { clear(cb, R->acc[p].img, 0, 0); clear(cb, R->info.img, -1, 1); }
    vka_barrier(cb);

    VkImageView exposure = R->info.view, cur_luma = R->luma[p].view;
#define MIP(l) R->spd.lv[(l) < R->spd.levels ? (l) : R->spd.levels - 1]
    for (uint32_t i = 0; i < plan.dispatch_count; i++) {
        const PnVkbFsr3Dispatch *dp = &plan.dispatches[i];
        switch (dp->pass) {
        case PN_VKB_FSR3_PASS_PREP: {
            VkImageView v[] = {vmv, vdep, vcol, R->dmv.view, R->ddepth.view, R->prev_depth.view, R->farthest.view, cur_luma};
            pass(cb, (int)dp->pass, v, dp->gx, dp->gy, plan.ubo_off); break;
        }
        case PN_VKB_FSR3_PASS_LUMA: {
            VkImageView v[] = {cur_luma, R->farthest.view, R->spd_atomic.view, R->info.view, MIP(0), MIP(1), MIP(2), MIP(3), MIP(4), MIP(5), R->farthest_mip1.view};
            pass(cb, (int)dp->pass, v, dp->gx, dp->gy, plan.ubo_off); break;
        }
        case PN_VKB_FSR3_PASS_SCP: {
            VkImageView v[] = {cur_luma, R->luma[q].view, R->dmv.view, exposure, R->spd_atomic.view, MIP(0), MIP(1), MIP(2), MIP(3), MIP(4), MIP(5)};
            pass(cb, (int)dp->pass, v, dp->gx, dp->gy, plan.ubo_off); break;
        }
        case PN_VKB_FSR3_PASS_SC: {
            VkImageView v[] = {R->spd.view, R->shading.view};
            pass(cb, (int)dp->pass, v, dp->gx, dp->gy, plan.ubo_off); break;
        }
        case PN_VKB_FSR3_PASS_REACT: {
            VkImageView v[] = {R->prev_depth.view, R->dmv.view, R->ddepth.view, R->def_react.view, R->def_react.view, R->acc[p].view, R->shading.view, cur_luma, exposure,
                               R->dreact.view, R->locks.view, R->acc[q].view};
            pass(cb, (int)dp->pass, v, dp->gx, dp->gy, plan.ubo_off); break;
        }
        case PN_VKB_FSR3_PASS_INSTAB: {
            VkImageView v[] = {exposure, R->dreact.view, R->dmv.view, R->info.view, R->luma_hist[p].view, R->farthest_mip1.view, cur_luma, R->luma_hist[q].view, R->farthest.view};
            pass(cb, (int)dp->pass, v, dp->gx, dp->gy, plan.ubo_off); break;
        }
        case PN_VKB_FSR3_PASS_ACC:
        case PN_VKB_FSR3_PASS_ACCS: {
            VkImageView v[] = {exposure, R->dreact.view, R->dmv.view, R->up[p].view, R->lut.view, R->farthest_mip1.view, cur_luma, R->farthest.view, vcol, R->up[q].view,
                               vout, R->locks.view};
            pass(cb, (int)dp->pass, v, dp->gx, dp->gy, plan.ubo_off); break;
        }
        case PN_VKB_FSR3_PASS_RCAS: {
            VkImageView v[] = {exposure, R->up[q].view, vout};
            pass(cb, (int)dp->pass, v, dp->gx, dp->gy, plan.ubo_off); break;
        }
        }
    }
#undef MIP
    if (enc) {
        vka_barrier(cb);
        if (!vka_dlss_scale(cb, R->out.view, 0, 0, (int)tgt.uw, (int)tgt.uh, tgt.uw, tgt.uh, dst, 0, d->xoffset, d->yoffset, (int)tgt.ow, (int)tgt.oh, 1)) return 0;
    } else if (!tgt.direct) {
        VkImageSubresourceLayers l = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
        vka_barrier(cb);
        if (tgt.scaled) {
            VkImageBlit b = {l, {{0, 0, 0}, {(int32_t)tgt.uw, (int32_t)tgt.uh, 1}}, l, {{d->xoffset, d->yoffset, 0}, {d->xoffset + (int32_t)tgt.ow, d->yoffset + (int32_t)tgt.oh, 1}}};
            vk.vkCmdBlitImage(cb, R->out.img, VK_IMAGE_LAYOUT_GENERAL, dst->img, VK_IMAGE_LAYOUT_GENERAL, 1, &b, VK_FILTER_LINEAR);
        } else {
            VkImageCopy region = {l, {0, 0, 0}, l, {d->xoffset, d->yoffset, 0}, {tgt.uw, tgt.uh, 1}};
            vk.vkCmdCopyImage(cb, R->out.img, VK_IMAGE_LAYOUT_GENERAL, dst->img, VK_IMAGE_LAYOUT_GENERAL, 1, &region);
        }
    }
    vka_barrier(cb);
    static int noted; if (!noted++) VLOG("DLSS replaced by FSR 3.1: %ux%u -> %ux%u%s, sharpening %s", inp.rw, inp.rh, tgt.uw, tgt.uh, enc ? " (then sRGB-encoded into the output)" : tgt.scaled ? " (then a linear blit to the output)" : "", plan.sharpen ? "on" : "off");
    return 1;
}
