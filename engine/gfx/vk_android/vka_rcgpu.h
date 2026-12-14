// Render conditions decided by the GPU (DM_VK_RC_GPU, vka_exec.c "Render conditions"; the Metal host takes the same plan, ../nvn/nvn_rcgpu.h): the part with no Vulkan in it. Header only; engine/host/tests/t_android_rcgpu.c
// tests it.
// NVN's SetRenderEnableConditional compares the 64-bit counters at addr and addr + 16 when the GPU reaches it. The replay decides at record time, on the CPU, from what
// it knows of each counter (rc_known): a timestamp report of a submission still being recorded or on the GPU reads 0 (known), a counted samples-passed report in flight or
// a counter the replay writes as a constant is unknown (the block draws), and any other counter is read from memory. That last read is early for a counter that GPU work
// before the condition writes (an inline update, a copy, a fill, a shader store, a submission still on the GPU): the GPU has not written it yet when the replay records.
// With VK_EXT_conditional_rendering the replay leaves such a counter to the GPU: a one-invocation compute pass at the condition's place in the queue reads the counter
// and writes the block's predicate, and the block's draws and dispatches are recorded between vkCmdBeginConditionalRenderingEXT / End on it.
// A side is one of:
//   VKA_RCS_KNOWN    the replay knows its value at record time (v): a timestamp report in flight (0), or a report of a finished submission read from memory
//   VKA_RCS_UNKNOWN  nothing to compare: the block draws, as today
//   VKA_RCS_MEM      a counter no report of the replay's writes: memory decides; v holds what memory holds at record time (today's answer, and the fallback)
#ifndef VKA_RCGPU_H
#define VKA_RCGPU_H
#include <stdint.h>

enum { VKA_RCS_KNOWN = 0, VKA_RCS_UNKNOWN = 1, VKA_RCS_MEM = 2 };
enum { VKA_RCF_NOT_EQUAL = 1, VKA_RCF_A_MEM = 2, VKA_RCF_B_MEM = 4 };   // the predicate pass's flags (selftest/rcpred.comp)

typedef struct { int kind; uint64_t v; } vka_rcs;

// The condition's plan. mode: 0 draw if equal, 1 draw if not equal. gpu: the GPU may decide (DM_VK_RC_GPU on, the device has conditional rendering, and each memory
// side has a device address). Returns 1 when the GPU decides (*flags for the predicate pass), else 0. Either way *skip is the record-time decision: the replay's answer
// whenever the GPU does not decide, and the clears' answer inside a block the GPU decides (Vulkan's conditional rendering does not cover image clears outside a pass)
static inline int vka_rc_plan(int mode, vka_rcs a, vka_rcs b, int gpu, int *skip, uint32_t *flags) {
    *flags = 0;
    if (a.kind == VKA_RCS_UNKNOWN || b.kind == VKA_RCS_UNKNOWN) { *skip = 0; return 0; }
    *skip = mode ? a.v == b.v : a.v != b.v;
    if (!gpu || (a.kind != VKA_RCS_MEM && b.kind != VKA_RCS_MEM)) return 0;
    *flags = (mode ? VKA_RCF_NOT_EQUAL : 0u) | (a.kind == VKA_RCS_MEM ? VKA_RCF_A_MEM : 0u) | (b.kind == VKA_RCS_MEM ? VKA_RCF_B_MEM : 0u);
    return 1;
}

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
