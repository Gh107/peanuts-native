// Render conditions decided by the GPU (DM_VK_RC_GPU): what the predicate pass takes and makes, for engine/host/tests/t_android_rcgpu_vk.c, and what the replay hands to
// the pass, which is crates/rt-vk-backend/src/exec/predicate.rs. Which conditions go to the GPU: conditions.rs beside it
#ifndef VKA_RCGPU_H
#define VKA_RCGPU_H
#include <stdint.h>
enum { VKA_RCF_NOT_EQUAL = 1, VKA_RCF_A_MEM = 2, VKA_RCF_B_MEM = 4 };   // the predicate pass's flags (selftest/rcpred.comp)
// What the predicate pass computes (selftest/rcpred.comp), for the tests: 1 = the block draws. ka / kb: the known sides' values; ma / mb: what memory holds at GPU time
static inline uint32_t vka_rc_pred(uint32_t flags, uint64_t ka, uint64_t kb, uint64_t ma, uint64_t mb) {
    uint64_t x = flags & VKA_RCF_A_MEM ? ma : ka, y = flags & VKA_RCF_B_MEM ? mb : kb;
    return (uint32_t)(((flags & VKA_RCF_NOT_EQUAL) != 0) != (x == y));
}
// The predicate pass's push constants (selftest/rcpred.comp): a, b, ka, kb, pred as two words each, then flags
static inline void vka_rc_pc(uint32_t pc[12], uint64_t a, uint64_t b, uint64_t ka, uint64_t kb, uint64_t pred, uint32_t flags) {
    const uint64_t w[5] = {a, b, ka, kb, pred};
    for (int i = 0; i < 5; i++) { pc[2 * i] = (uint32_t)w[i]; pc[2 * i + 1] = (uint32_t)(w[i] >> 32); }
    pc[10] = flags; pc[11] = 0;
}
#ifdef VULKAN_CORE_H_   // the barrier after the pass, as predicate.rs records it: conditional rendering reads the word, and no later write changes a counter before the pass has read it
#define VKA_RCG_POST_SRC_STAGE VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT
#define VKA_RCG_POST_SRC_ACCESS VK_ACCESS_SHADER_WRITE_BIT
#define VKA_RCG_POST_DST_STAGE VK_PIPELINE_STAGE_ALL_COMMANDS_BIT
#define VKA_RCG_POST_DST_ACCESS (VK_ACCESS_CONDITIONAL_RENDERING_READ_BIT_EXT | VK_ACCESS_MEMORY_WRITE_BIT)
#endif
#ifdef VKA_DEVICE_FNS   // with vka.h (vka_exec.c)
#include "vka_selftest_spv.h"
__attribute__((constructor)) static void rcg_attach(void) {
    static const PnVkbPredicateHost host = {.device = (void *const *)&V.dev, .conditional_rendering = &V.cond_render, .buffer_addresses = &V.bda, .slots = VKA_RCG_SLOTS, .code = {SPV_RCPRED_COMP, sizeof SPV_RCPRED_COMP}, .memory_type = vka_mem_type, .barrier = (void (*)(void *, const char *, int))vka_barrier_at, .barrier_stages = (void (*)(void *, uint32_t, uint32_t, uint32_t, uint32_t, const char *, int))vka_barrier_stages_at, .pipeline_changed = vka_dyn_invalidate, .encode = vka_enc_call,
        .proc_addr = &vk.vkGetDeviceProcAddr, .create_buffer = &vk.vkCreateBuffer, .destroy_buffer = &vk.vkDestroyBuffer, .buffer_requirements = &vk.vkGetBufferMemoryRequirements, .allocate_memory = &vk.vkAllocateMemory, .free_memory = &vk.vkFreeMemory, .bind_buffer_memory = &vk.vkBindBufferMemory, .buffer_address = &vk.vkGetBufferDeviceAddress, .create_layout = &vk.vkCreatePipelineLayout,
        .destroy_layout = &vk.vkDestroyPipelineLayout, .create_shader = &vk.vkCreateShaderModule, .destroy_shader = &vk.vkDestroyShaderModule, .create_pipelines = &vk.vkCreateComputePipelines, .bind_pipeline = &vk.vkCmdBindPipeline, .push_constants = &vk.vkCmdPushConstants, .dispatch = &vk.vkCmdDispatch};
    pn_vkb_predicate_host(&host);
}
#endif
#endif
