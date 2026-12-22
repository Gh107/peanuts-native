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
#include <sys/resource.h>
#include <time.h>

typedef struct {
    uint32_t nvn_format, width, height, row_blocks;
    uint32_t src_word_off, dst_block_off, layer, pad;
} vka_astc_pc;

static struct {
    pthread_mutex_t mu;
    pthread_cond_t cv;
    uint8_t state[2];
    _Atomic int destroyed;
    uint8_t prewarm_started;
    uint32_t in_flight;
    VkDescriptorSetLayout dsl[2];
    VkPipelineLayout lay[2];
    VkPipeline pipe[2];
} g_astc = {.mu = PTHREAD_MUTEX_INITIALIZER, .cv = PTHREAD_COND_INITIALIZER};

static void astc_destroy_handles(VkDescriptorSetLayout dsl, VkPipelineLayout lay, VkPipeline pipe) {
    if (V.dev != VK_NULL_HANDLE) {
        if (pipe != VK_NULL_HANDLE)
            vk.vkDestroyPipeline(V.dev, pipe, NULL);
        if (lay != VK_NULL_HANDLE)
            vk.vkDestroyPipelineLayout(V.dev, lay, NULL);
        if (dsl != VK_NULL_HANDLE)
            vk.vkDestroyDescriptorSetLayout(V.dev, dsl, NULL);
    }
}

static int astc_fail_handles(VkDescriptorSetLayout dsl, VkPipelineLayout lay, VkPipeline pipe) {
    astc_destroy_handles(dsl, lay, pipe);
    return -1;
}

static int astc_build_variant(
    int v, int frame, VkDescriptorSetLayout *out_dsl,
    VkPipelineLayout *out_lay, VkPipeline *out_pipe, uint64_t *out_ns) {
    size_t words = 0;
    const uint32_t *code = pn_tex_astc_spv((uint32_t)v, &words);
    if (!code || words == 0)
        return -1;
    VkDescriptorSetLayout dsl = VK_NULL_HANDLE;
    VkPipelineLayout lay = VK_NULL_HANDLE;
    VkPipeline pipe = VK_NULL_HANDLE;
    VkShaderModule mod = VK_NULL_HANDLE;
    VkDescriptorSetLayoutBinding binds[2] = {
        {0, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL},
        {1, v ? VK_DESCRIPTOR_TYPE_STORAGE_IMAGE : VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
         1, VK_SHADER_STAGE_COMPUTE_BIT, NULL},
    };
    VkDescriptorSetLayoutCreateInfo dl = {
        VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, NULL,
        V.push_desc ? VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR : 0, 2, binds};
    if (vk.vkCreateDescriptorSetLayout(V.dev, &dl, NULL, &dsl) != VK_SUCCESS)
        return -1;
    VkPushConstantRange pcr = {VK_SHADER_STAGE_COMPUTE_BIT, 0, sizeof(vka_astc_pc)};
    VkPipelineLayoutCreateInfo li = {
        VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, NULL, 0, 1, &dsl, 1, &pcr};
    if (vk.vkCreatePipelineLayout(V.dev, &li, NULL, &lay) != VK_SUCCESS)
        return astc_fail_handles(dsl, lay, pipe);
    VkShaderModuleCreateInfo mi = {
        VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, NULL, 0,
        words * sizeof(uint32_t), code};
    if (vk.vkCreateShaderModule(V.dev, &mi, NULL, &mod) != VK_SUCCESS)
        return astc_fail_handles(dsl, lay, pipe);
    VkPipelineShaderStageCreateInfo st = {
        VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, NULL, 0,
        VK_SHADER_STAGE_COMPUTE_BIT, mod, "main", NULL};
    VkComputePipelineCreateInfo pi = {
        VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, NULL, 0,
        st, lay, VK_NULL_HANDLE, -1};
    VkPipelineCache cache = vka_pso_cache();
    int tok = vka_pso_compile_enter(frame, &g_astc.destroyed);
    if (tok == -2) {
        vk.vkDestroyShaderModule(V.dev, mod, NULL);
        return astc_fail_handles(dsl, lay, pipe);
    }
    struct timespec t0 = {0};
    struct timespec t1 = {0};
    clock_gettime(CLOCK_MONOTONIC, &t0);
    VkResult r = vk.vkCreateComputePipelines(V.dev, cache, 1, &pi, NULL, &pipe);
    clock_gettime(CLOCK_MONOTONIC, &t1);
    vka_pso_compile_leave(tok);
    vk.vkDestroyShaderModule(V.dev, mod, NULL);
    if (r != VK_SUCCESS)
        return astc_fail_handles(dsl, lay, pipe);
    int64_t total = ((int64_t)t1.tv_sec - (int64_t)t0.tv_sec) * 1000000000ll
        + ((int64_t)t1.tv_nsec - (int64_t)t0.tv_nsec);
    uint64_t dt_ns = total > 0 ? (uint64_t)total : 0;
    vka_pso_cache_note_made(dt_ns);
    *out_dsl = dsl;
    *out_lay = lay;
    *out_pipe = pipe;
    *out_ns = dt_ns;
    return 0;
}

static int astc_init_variant(int v, int frame) {
    if (v < 0 || v > 1)
        return -1;
    pthread_mutex_lock(&g_astc.mu);
    while (g_astc.state[v] == 3)
        pthread_cond_wait(&g_astc.cv, &g_astc.mu);
    if (atomic_load_explicit(&g_astc.destroyed, memory_order_relaxed) || g_astc.state[v] == 2) {
        pthread_mutex_unlock(&g_astc.mu);
        return -1;
    }
    if (g_astc.state[v] == 1) {
        pthread_mutex_unlock(&g_astc.mu);
        return 0;
    }
    if (V.dev == VK_NULL_HANDLE || !vk.vkCreateComputePipelines || !vk.vkCreateShaderModule) {
        g_astc.state[v] = 2;
        pthread_mutex_unlock(&g_astc.mu);
        return -1;
    }
    g_astc.state[v] = 3;
    pthread_mutex_unlock(&g_astc.mu);
    VkDescriptorSetLayout dsl = VK_NULL_HANDLE;
    VkPipelineLayout lay = VK_NULL_HANDLE;
    VkPipeline pipe = VK_NULL_HANDLE;
    uint64_t dt_ns = 0;
    int ok = astc_build_variant(v, frame, &dsl, &lay, &pipe, &dt_ns) == 0;
    pthread_mutex_lock(&g_astc.mu);
    if (atomic_load_explicit(&g_astc.destroyed, memory_order_relaxed)) {
        if (ok)
            astc_destroy_handles(dsl, lay, pipe);
        g_astc.state[v] = 0;
        pthread_cond_broadcast(&g_astc.cv);
        pthread_mutex_unlock(&g_astc.mu);
        return -1;
    }
    if (!ok) {
        g_astc.state[v] = 2;
        pthread_cond_broadcast(&g_astc.cv);
        pthread_mutex_unlock(&g_astc.mu);
        VRED_ONCE("BCn->ASTC compute pipeline creation failed; staying on fallback decode");
        return -1;
    }
    g_astc.dsl[v] = dsl;
    g_astc.lay[v] = lay;
    g_astc.pipe[v] = pipe;
    g_astc.state[v] = 1;
    pthread_cond_broadcast(&g_astc.cv);
    pthread_mutex_unlock(&g_astc.mu);
    VLOG("BCn->ASTC 4x4 compute transcoder ready (variant=%d, push_desc=%d, %.1f ms)",
         v, V.push_desc, (double)dt_ns / 1e6);
    return 0;
}

static void *astc_prewarm_main(void *arg) {
    (void)arg;
    pthread_setname_np(pthread_self(), "vk-astc-pso");
    vka_fp_host("vk-astc-pso");
    setpriority(PRIO_PROCESS, 0, 10);
    astc_init_variant(V.astc_block_texel ? 1 : 0, 0);
    return NULL;
}

void vka_bcn_astc_prewarm_async(void) {
    if (V.dev == VK_NULL_HANDLE || !V.astc_4x4 || !vka_hal_bcn_astc())
        return;
    pthread_mutex_lock(&g_astc.mu);
    if (atomic_load_explicit(&g_astc.destroyed, memory_order_relaxed) || g_astc.prewarm_started) {
        pthread_mutex_unlock(&g_astc.mu);
        return;
    }
    g_astc.prewarm_started = 1;
    pthread_mutex_unlock(&g_astc.mu);
    pthread_t th;
    if (pthread_create(&th, NULL, astc_prewarm_main, NULL) == 0) {
        pthread_detach(th);
    } else {
        pthread_mutex_lock(&g_astc.mu);
        g_astc.prewarm_started = 0;
        pthread_mutex_unlock(&g_astc.mu);
    }
}

int vka_bcn_astc_init(void) {
    return astc_init_variant(V.astc_block_texel ? 1 : 0, 1);
}

void vka_bcn_astc_destroy(void) {
    pthread_mutex_lock(&g_astc.mu);
    atomic_store_explicit(&g_astc.destroyed, 1, memory_order_release);
    while (g_astc.in_flight || g_astc.state[0] == 3 || g_astc.state[1] == 3)
        pthread_cond_wait(&g_astc.cv, &g_astc.mu);
    for (int i = 0; i < 2; i++) {
        astc_destroy_handles(g_astc.dsl[i], g_astc.lay[i], g_astc.pipe[i]);
        g_astc.dsl[i] = VK_NULL_HANDLE;
        g_astc.lay[i] = VK_NULL_HANDLE;
        g_astc.pipe[i] = VK_NULL_HANDLE;
        g_astc.state[i] = 0;
    }
    pthread_cond_broadcast(&g_astc.cv);
    pthread_mutex_unlock(&g_astc.mu);
}

int vka_bcn_astc_dispatch(
    VkCommandBuffer cb, int nvn_format,
    VkBuffer src_buf, VkDeviceSize src_off, VkDeviceSize src_size,
    VkBuffer dst_buf, VkDeviceSize dst_off, VkImageView dst_img_view,
    uint32_t width, uint32_t height, uint32_t row_blocks, uint32_t layer,
    int emit_barrier) {
    int is_img = (dst_img_view != VK_NULL_HANDLE);
    if (cb == VK_NULL_HANDLE || src_buf == VK_NULL_HANDLE)
        return -1;
    if (is_img && dst_buf != VK_NULL_HANDLE)
        return -1;
    if (!is_img && dst_buf == VK_NULL_HANDLE)
        return -1;
    PnAstcDispatchIn in = {
        .nvn_format = nvn_format, .width = width, .height = height, .row_blocks = row_blocks,
        .src_off = (uint64_t)src_off, .src_size = (uint64_t)src_size,
        .dst_off = (uint64_t)dst_off, .is_img = is_img ? true : false,
        .sb_align = (uint64_t)(V.sb_align ? V.sb_align : 16u),
    };
    PnAstcDispatchPlan plan;
    if (!pn_tex_astc_dispatch_plan(&in, &plan))
        return -1;
    int v = (int)plan.variant;
    if (astc_init_variant(v, 1) != 0)
        return -1;
    pthread_mutex_lock(&g_astc.mu);
    VkDescriptorSetLayout dsl = g_astc.dsl[v];
    VkPipelineLayout lay = g_astc.lay[v];
    VkPipeline pipe = g_astc.pipe[v];
    int ok = !atomic_load_explicit(&g_astc.destroyed, memory_order_relaxed) && g_astc.state[v] == 1;
    if (ok)
        g_astc.in_flight++;
    pthread_mutex_unlock(&g_astc.mu);
    if (!ok)
        return -1;
    int rc = -1;
    VkDescriptorBufferInfo src_bi = {src_buf, (VkDeviceSize)plan.src_base, (VkDeviceSize)plan.src_range};
    VkDescriptorBufferInfo dst_bi = {dst_buf, (VkDeviceSize)plan.dst_base, (VkDeviceSize)plan.dst_range};
    VkDescriptorImageInfo dst_ii = {VK_NULL_HANDLE, dst_img_view, VK_IMAGE_LAYOUT_GENERAL};
    VkDescriptorSet set = VK_NULL_HANDLE;
    if (!V.push_desc) {
        set = vka_aux_desc_alloc(dsl);
        if (set == VK_NULL_HANDLE)
            goto out;
    }
    VkWriteDescriptorSet wr[2] = {
        {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, set, 0, 0, 1,
         VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, NULL, &src_bi, NULL},
        {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, set, 1, 0, 1,
         is_img ? VK_DESCRIPTOR_TYPE_STORAGE_IMAGE : VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
         is_img ? &dst_ii : NULL, is_img ? NULL : &dst_bi, NULL},
    };
    vk.vkCmdBindPipeline(cb, VK_PIPELINE_BIND_POINT_COMPUTE, pipe);
    if (V.push_desc) {
        vk.vkCmdPushDescriptorSetKHR(cb, VK_PIPELINE_BIND_POINT_COMPUTE, lay, 0, 2, wr);
    } else {
        vk.vkUpdateDescriptorSets(V.dev, 2, wr, 0, NULL);
        vk.vkCmdBindDescriptorSets(cb, VK_PIPELINE_BIND_POINT_COMPUTE, lay, 0, 1, &set, 0, NULL);
    }
    vka_astc_pc pc = {
        (uint32_t)nvn_format,
        width, height, row_blocks,
        plan.src_word_off, plan.dst_block_off, layer, 0u};
    vk.vkCmdPushConstants(cb, lay, VK_SHADER_STAGE_COMPUTE_BIT, 0, sizeof(pc), &pc);
    vk.vkCmdDispatch(cb, plan.groups_x, plan.groups_y, 1u);
    vka_dyn_invalidate();
    if (emit_barrier) {
        VkMemoryBarrier mb = {
            VK_STRUCTURE_TYPE_MEMORY_BARRIER, NULL, VK_ACCESS_SHADER_WRITE_BIT,
            VK_ACCESS_TRANSFER_READ_BIT | VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT};
        vk.vkCmdPipelineBarrier(
            cb, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
            VK_PIPELINE_STAGE_TRANSFER_BIT | VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT
                | VK_PIPELINE_STAGE_VERTEX_SHADER_BIT | VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT,
            0, 1, &mb, 0, NULL, 0, NULL);
    }
    rc = 0;
out:
    pthread_mutex_lock(&g_astc.mu);
    g_astc.in_flight--;
    pthread_cond_broadcast(&g_astc.cv);
    pthread_mutex_unlock(&g_astc.mu);
    return rc;
}
#endif
#endif
