// Peanuts Native — Software BC1-BC7 decoding: bridge to the Rust decoder in rt-gpu-hal
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on upstream Peanuts Native vka_bcn_fallback.c by igawa6.
#if defined(__ANDROID__) || defined(VKA_BCN_HOST_TEST)

#include "vka_hal.h"

#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
#include "../../include/pn_gpu_hal.h"

#ifdef TESTLAB_INJECT_BCN
// Testlab injection: corrupt the low three bits of the first decoded channel so
// any path using the software BCn fallback decodes slightly wrong texels.
static void testlab_inject_bcn_corrupt(uint8_t *dst, uint32_t w, uint32_t h, uint32_t d,
                                       size_t dst_row_bytes, size_t bpp) {
    if (!dst || !w || !h || !d || !dst_row_bytes || !bpp) return;
    for (uint32_t z = 0; z < d; z++)
        for (uint32_t y = 0; y < h; y++) {
            uint8_t *row = dst + ((size_t)z * h + y) * dst_row_bytes;
            for (uint32_t x = 0; x < w; x++) row[(size_t)x * bpp] ^= 0x07;
        }
}
#endif

int vka_bcn_is_nvn(int f) {
    return pn_bcn_is_nvn_format(f) ? 1 : 0;
}

int vka_bcn_fallback_decode(int nf, uint32_t w, uint32_t h, uint32_t d,
                            const uint8_t *src, size_t src_row_bytes,
                            uint8_t *dst, size_t dst_row_bytes) {
    PnBcnFormatInfo info;
    if (!src || !dst || !w || !h || !d || !pn_bcn_format_info(nf, &info)) return 0;
    size_t nx = ((size_t)w + 3u) / 4u;
    size_t ny = ((size_t)h + 3u) / 4u;
    size_t s_stride = src_row_bytes ? src_row_bytes : nx * (size_t)info.block_bytes;
    size_t d_stride = dst_row_bytes ? dst_row_bytes : (size_t)w * (size_t)info.bytes_per_pixel;
    if (s_stride < nx * (size_t)info.block_bytes) return 0;
    if (d_stride < (size_t)w * (size_t)info.bytes_per_pixel) return 0;
    if ((size_t)d > SIZE_MAX / ny || ((size_t)d * ny) > SIZE_MAX / s_stride) return 0;
    if ((size_t)d > SIZE_MAX / (size_t)h || ((size_t)d * (size_t)h) > SIZE_MAX / d_stride) return 0;
    size_t src_len = (size_t)d * ny * s_stride;
    size_t dst_len = (size_t)d * (size_t)h * d_stride;
    int ok = pn_bcn_decode_surface(nf, w, h, d, src, (uintptr_t)src_len, (uintptr_t)src_row_bytes,
                                   dst, (uintptr_t)dst_len, (uintptr_t)dst_row_bytes) ? 1 : 0;
#ifdef TESTLAB_INJECT_BCN
    if (ok) testlab_inject_bcn_corrupt(dst, w, h, d, d_stride, info.bytes_per_pixel);
#endif
    return ok;
}

#else

// A build without rt-gpu-hal has no software BCn decoder: the texture stays undecoded.
int vka_bcn_is_nvn(int f) {
    return f >= 0x41 && f <= 0x50;
}

int vka_bcn_fallback_decode(int nf, uint32_t w, uint32_t h, uint32_t d,
                            const uint8_t *src, size_t src_row_bytes,
                            uint8_t *dst, size_t dst_row_bytes) {
    (void)nf;
    (void)w;
    (void)h;
    (void)d;
    (void)src;
    (void)src_row_bytes;
    (void)dst;
    (void)dst_row_bytes;
    return 0;
}
#endif

#if defined(__ANDROID__) && !defined(VKA_BCN_HOST_TEST)
#include "vka.h"
#include "../../include/pn_texture.h"

typedef struct {
    uint32_t nvn_format;
    uint32_t width;
    uint32_t height;
    uint32_t row_blocks;
    uint32_t src_word_off;
    uint32_t dst_block_off;
    uint32_t layer;
    uint32_t pad;
} vka_astc_pc;

static struct {
    pthread_mutex_t mu;
    uint8_t state[2];
    VkDescriptorSetLayout dsl[2];
    VkPipelineLayout lay[2];
    VkPipeline pipe[2];
} g_astc = {
    .mu = PTHREAD_MUTEX_INITIALIZER,
};

static void astc_destroy_variant_locked(int v) {
    if (V.dev != VK_NULL_HANDLE) {
        if (g_astc.pipe[v] != VK_NULL_HANDLE) {
            vk.vkDestroyPipeline(V.dev, g_astc.pipe[v], NULL);
        }
        if (g_astc.lay[v] != VK_NULL_HANDLE) {
            vk.vkDestroyPipelineLayout(V.dev, g_astc.lay[v], NULL);
        }
        if (g_astc.dsl[v] != VK_NULL_HANDLE) {
            vk.vkDestroyDescriptorSetLayout(V.dev, g_astc.dsl[v], NULL);
        }
    }
    g_astc.pipe[v] = VK_NULL_HANDLE;
    g_astc.lay[v] = VK_NULL_HANDLE;
    g_astc.dsl[v] = VK_NULL_HANDLE;
    g_astc.state[v] = 0;
}

static void astc_destroy_locked(void) {
    for (int i = 0; i < 2; i++) {
        astc_destroy_variant_locked(i);
    }
}

static int astc_build_variant_locked(int v) {
    size_t words = 0;
    const uint32_t *code = pn_tex_astc_spv((uint32_t)v, &words);
    if (!code || words == 0) {
        return -1;
    }
    VkDescriptorSetLayoutBinding binds[2] = {
        {0, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL},
        {
            1,
            v ? VK_DESCRIPTOR_TYPE_STORAGE_IMAGE : VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
            1,
            VK_SHADER_STAGE_COMPUTE_BIT,
            NULL,
        },
    };
    VkDescriptorSetLayoutCreateInfo dl = {
        VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
        NULL,
        V.push_desc ? VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR : 0,
        2,
        binds,
    };
    if (vk.vkCreateDescriptorSetLayout(V.dev, &dl, NULL, &g_astc.dsl[v]) != VK_SUCCESS) {
        return -1;
    }
    VkPushConstantRange pcr = {VK_SHADER_STAGE_COMPUTE_BIT, 0, sizeof(vka_astc_pc)};
    VkPipelineLayoutCreateInfo li = {
        VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        NULL,
        0,
        1,
        &g_astc.dsl[v],
        1,
        &pcr,
    };
    if (vk.vkCreatePipelineLayout(V.dev, &li, NULL, &g_astc.lay[v]) != VK_SUCCESS) {
        return -1;
    }
    VkShaderModule mod = VK_NULL_HANDLE;
    VkShaderModuleCreateInfo mi = {
        VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        NULL,
        0,
        words * sizeof(uint32_t),
        code,
    };
    if (vk.vkCreateShaderModule(V.dev, &mi, NULL, &mod) != VK_SUCCESS) {
        return -1;
    }
    VkPipelineShaderStageCreateInfo st = {
        VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
        NULL,
        0,
        VK_SHADER_STAGE_COMPUTE_BIT,
        mod,
        "main",
        NULL,
    };
    VkComputePipelineCreateInfo pi = {
        VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        NULL,
        0,
        st,
        g_astc.lay[v],
        VK_NULL_HANDLE,
        -1,
    };
    VkResult r = vk.vkCreateComputePipelines(V.dev, VK_NULL_HANDLE, 1, &pi, NULL, &g_astc.pipe[v]);
    vk.vkDestroyShaderModule(V.dev, mod, NULL);
    return (r == VK_SUCCESS) ? 0 : -1;
}

static int astc_ensure_variant_locked(int v) {
    if (v < 0 || v > 1) {
        return -1;
    }
    if (g_astc.state[v] == 1) {
        return 0;
    }
    if (g_astc.state[v] == 2) {
        return -1;
    }
    if (V.dev == VK_NULL_HANDLE || !vk.vkCreateComputePipelines || !vk.vkCreateShaderModule) {
        g_astc.state[v] = 2;
        return -1;
    }
    int ok = astc_build_variant_locked(v) == 0;
    if (!ok) {
        astc_destroy_variant_locked(v);
        g_astc.state[v] = 2;
        VRED_ONCE("BCn->ASTC compute pipeline creation failed; staying on fallback decode");
        return -1;
    }
    g_astc.state[v] = 1;
    VLOG("BCn->ASTC 4x4 compute transcoder ready (variant=%d, push_desc=%d)", v, V.push_desc);
    return 0;
}

int vka_bcn_astc_init(void) {
    int v = V.astc_block_texel ? 1 : 0;
    pthread_mutex_lock(&g_astc.mu);
    int r = astc_ensure_variant_locked(v);
    pthread_mutex_unlock(&g_astc.mu);
    return r;
}

void vka_bcn_astc_destroy(void) {
    pthread_mutex_lock(&g_astc.mu);
    astc_destroy_locked();
    pthread_mutex_unlock(&g_astc.mu);
}

int vka_bcn_astc_dispatch(
    VkCommandBuffer cb,
    int nvn_format,
    VkBuffer src_buf,
    VkDeviceSize src_off,
    VkDeviceSize src_size,
    VkBuffer dst_buf,
    VkDeviceSize dst_off,
    VkImageView dst_img_view,
    uint32_t width,
    uint32_t height,
    uint32_t row_blocks,
    uint32_t layer,
    int emit_barrier) {
    int is_img = (dst_img_view != VK_NULL_HANDLE);
    if (cb == VK_NULL_HANDLE || src_buf == VK_NULL_HANDLE) {
        return -1;
    }
    if (is_img && dst_buf != VK_NULL_HANDLE) {
        return -1;
    }
    if (!is_img && dst_buf == VK_NULL_HANDLE) {
        return -1;
    }
    PnAstcDispatchIn in = {
        .nvn_format = nvn_format,
        .width = width,
        .height = height,
        .row_blocks = row_blocks,
        .src_off = (uint64_t)src_off,
        .src_size = (uint64_t)src_size,
        .dst_off = (uint64_t)dst_off,
        .sb_align = (uint64_t)(V.sb_align ? V.sb_align : 16u),
        .is_img = is_img ? true : false,
    };
    PnAstcDispatchPlan plan;
    if (!pn_tex_astc_dispatch_plan(&in, &plan)) {
        return -1;
    }
    int v = (int)plan.variant;
    pthread_mutex_lock(&g_astc.mu);
    int ready = astc_ensure_variant_locked(v);
    pthread_mutex_unlock(&g_astc.mu);
    if (ready != 0) {
        return -1;
    }
    VkDescriptorBufferInfo src_bi = {src_buf, (VkDeviceSize)plan.src_base, (VkDeviceSize)plan.src_range};
    VkDescriptorBufferInfo dst_bi = {dst_buf, (VkDeviceSize)plan.dst_base, (VkDeviceSize)plan.dst_range};
    VkDescriptorImageInfo dst_ii = {VK_NULL_HANDLE, dst_img_view, VK_IMAGE_LAYOUT_GENERAL};
    VkDescriptorSet set = VK_NULL_HANDLE;
    if (!V.push_desc) {
        set = vka_aux_desc_alloc(g_astc.dsl[v]);
        if (set == VK_NULL_HANDLE) {
            return -1;
        }
    }
    VkWriteDescriptorSet wr[2] = {
        {
            VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            NULL,
            set,
            0,
            0,
            1,
            VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
            NULL,
            &src_bi,
            NULL,
        },
        {
            VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            NULL,
            set,
            1,
            0,
            1,
            is_img ? VK_DESCRIPTOR_TYPE_STORAGE_IMAGE : VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
            is_img ? &dst_ii : NULL,
            is_img ? NULL : &dst_bi,
            NULL,
        },
    };
    vk.vkCmdBindPipeline(cb, VK_PIPELINE_BIND_POINT_COMPUTE, g_astc.pipe[v]);
    if (V.push_desc) {
        vk.vkCmdPushDescriptorSetKHR(cb, VK_PIPELINE_BIND_POINT_COMPUTE, g_astc.lay[v], 0, 2, wr);
    } else {
        vk.vkUpdateDescriptorSets(V.dev, 2, wr, 0, NULL);
        vk.vkCmdBindDescriptorSets(cb, VK_PIPELINE_BIND_POINT_COMPUTE, g_astc.lay[v], 0, 1, &set, 0, NULL);
    }
    vka_astc_pc pc = {
        (uint32_t)nvn_format,
        width,
        height,
        row_blocks,
        plan.src_word_off,
        plan.dst_block_off,
        layer,
        0u,
    };
    vk.vkCmdPushConstants(cb, g_astc.lay[v], VK_SHADER_STAGE_COMPUTE_BIT, 0, sizeof(pc), &pc);
    vk.vkCmdDispatch(cb, plan.groups_x, plan.groups_y, 1u);
    vka_dyn_invalidate();
    if (emit_barrier) {
        VkMemoryBarrier mb = {
            VK_STRUCTURE_TYPE_MEMORY_BARRIER,
            NULL,
            VK_ACCESS_SHADER_WRITE_BIT,
            VK_ACCESS_TRANSFER_READ_BIT | VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT,
        };
        vk.vkCmdPipelineBarrier(
            cb,
            VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
            VK_PIPELINE_STAGE_TRANSFER_BIT
                | VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT
                | VK_PIPELINE_STAGE_VERTEX_SHADER_BIT
                | VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT,
            0,
            1,
            &mb,
            0,
            NULL,
            0,
            NULL);
    }
    return 0;
}
#endif
#endif
