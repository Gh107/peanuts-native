// Render conditions decided by the GPU (DM_VK_RC_GPU): what the predicate pass takes and makes, for vka_rcgpu.c and
// engine/host/tests/t_android_rcgpu_vk.c. A one-invocation compute pass at the condition's place in the queue reads the counters that memory decides and writes the block's
// predicate, and the block's draws and dispatches are recorded between vkCmdBeginConditionalRenderingEXT / End on it. Which conditions go to the GPU:
// crates/rt-vk-backend/src/exec/conditions.rs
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

// With Vulkan's headers (vka_rcgpu.c, engine/host/tests/t_android_rcgpu_vk.c): the barrier after the predicate pass. Its write of the predicate word is made visible to
// conditional rendering, and every later command waits for the pass, so a write after it (the block's inline updates, copies and fills, which record no barrier of their
// own in vka_exec.c, or its shader stores) cannot change a counter before the pass has read it (write after read)
#ifdef VULKAN_CORE_H_
#define VKA_RCG_POST_SRC_STAGE VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT
#define VKA_RCG_POST_SRC_ACCESS VK_ACCESS_SHADER_WRITE_BIT
#define VKA_RCG_POST_DST_STAGE VK_PIPELINE_STAGE_ALL_COMMANDS_BIT
#define VKA_RCG_POST_DST_ACCESS (VK_ACCESS_CONDITIONAL_RENDERING_READ_BIT_EXT | VK_ACCESS_MEMORY_WRITE_BIT)
#endif

#endif
