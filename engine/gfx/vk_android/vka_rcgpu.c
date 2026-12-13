// PEANUTS: render conditions the GPU decides (DM_VK_RC_GPU=1, restart; vka_rcgpu.h, vka_exec.c "Render conditions"): the Vulkan part. A predicate buffer of NSLOT
// regions (one per submission command buffer slot, reused only after that slot's fence) of RCG_PER words; the predicate pass (selftest/rcpred.comp, one invocation, both
// counters through their device addresses); vkCmdBeginConditionalRenderingEXT / End through the encoder, in order with the draws.
// Off by default: the device is made without VK_EXT_conditional_rendering unless the switch is set (vka_dev.c), and then nothing here runs
#if defined(__ANDROID__)
#include "vka.h"
#include "vka_rcgpu.h"
#include "vka_selftest_spv.h"

enum { RCG_PER = 4096 };   // predicates per submission at most (16 KB a slot); a condition past them is decided at record time
static struct {
    int st;   // 0 not tried, 1 ready, -1 not available
    VkBuffer buf; VkDeviceMemory mem; VkDeviceAddress bda; VkPipelineLayout lay; VkPipeline pipe;
    PFN_vkCmdBeginConditionalRenderingEXT begin; PFN_vkCmdEndConditionalRenderingEXT end;
} G;

static void rcg_free(void) {   // what a failed vka_rcg_ready made (G.st stays -1: nothing here runs)
    if (G.pipe) vk.vkDestroyPipeline(V.dev, G.pipe, NULL);
    if (G.lay) vk.vkDestroyPipelineLayout(V.dev, G.lay, NULL);
    if (G.buf) vk.vkDestroyBuffer(V.dev, G.buf, NULL);
    if (G.mem) vk.vkFreeMemory(V.dev, G.mem, NULL);
    G.pipe = VK_NULL_HANDLE; G.lay = VK_NULL_HANDLE; G.buf = VK_NULL_HANDLE; G.mem = VK_NULL_HANDLE; G.bda = 0;
}
int vka_rcg_ready(void) {   // only called with DM_VK_RC_GPU=1 (vka_exec.c rcg_on)
    if (G.st) return G.st > 0;
    G.st = -1;
    if (!V.cond_render) { VRED("render conditions on the GPU (DM_VK_RC_GPU=1): the device has no VK_EXT_conditional_rendering (or its conditionalRendering feature); decided at record time"); return 0; }
    if (!V.bda) { VRED("render conditions on the GPU (DM_VK_RC_GPU=1): the device has no buffer device address; decided at record time"); return 0; }
    G.begin = (PFN_vkCmdBeginConditionalRenderingEXT)vk.vkGetDeviceProcAddr(V.dev, "vkCmdBeginConditionalRenderingEXT");
    G.end = (PFN_vkCmdEndConditionalRenderingEXT)vk.vkGetDeviceProcAddr(V.dev, "vkCmdEndConditionalRenderingEXT");
    if (!G.begin || !G.end) { VRED("render conditions on the GPU: no vkCmdBeginConditionalRenderingEXT; decided at record time"); return 0; }
    VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = (VkDeviceSize)VKA_RCG_SLOTS * RCG_PER * 4,
                             .usage = VK_BUFFER_USAGE_CONDITIONAL_RENDERING_BIT_EXT | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT | VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT};
    if (vk.vkCreateBuffer(V.dev, &bi, NULL, &G.buf)) { G.buf = VK_NULL_HANDLE; VRED("render conditions on the GPU: no predicate buffer"); return 0; }
    VkMemoryRequirements mr; vk.vkGetBufferMemoryRequirements(V.dev, G.buf, &mr);
    uint32_t t = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0); if (t == UINT32_MAX) t = vka_mem_type(mr.memoryTypeBits, 0, 0);
    VkMemoryAllocateFlagsInfo fi = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO, .flags = VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT};
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .pNext = &fi, .allocationSize = mr.size, .memoryTypeIndex = t};
    if (t != UINT32_MAX && vk.vkAllocateMemory(V.dev, &ai, NULL, &G.mem)) G.mem = VK_NULL_HANDLE;
    if (!G.mem || vk.vkBindBufferMemory(V.dev, G.buf, G.mem, 0)) { rcg_free(); VRED("render conditions on the GPU: no predicate memory"); return 0; }
    VkBufferDeviceAddressInfo dai = {VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO, .buffer = G.buf};
    G.bda = vk.vkGetBufferDeviceAddress(V.dev, &dai);
    VkPushConstantRange pc = {VK_SHADER_STAGE_COMPUTE_BIT, 0, 48};
    VkPipelineLayoutCreateInfo li = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, .pushConstantRangeCount = 1, .pPushConstantRanges = &pc};
    VkShaderModuleCreateInfo mi = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = sizeof SPV_RCPRED_COMP, .pCode = SPV_RCPRED_COMP};
    VkShaderModule m = VK_NULL_HANDLE; VkResult r;
    if (G.bda && vk.vkCreatePipelineLayout(V.dev, &li, NULL, &G.lay)) G.lay = VK_NULL_HANDLE;
    if (!G.lay || vk.vkCreateShaderModule(V.dev, &mi, NULL, &m)) { rcg_free(); VRED("render conditions on the GPU: no predicate pass"); return 0; }
    VkComputePipelineCreateInfo ci = {VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, .stage = {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = m, .pName = "main"}, .layout = G.lay};
    r = vk.vkCreateComputePipelines(V.dev, VK_NULL_HANDLE, 1, &ci, NULL, &G.pipe);
    vk.vkDestroyShaderModule(V.dev, m, NULL);
    if (r) { G.pipe = VK_NULL_HANDLE; rcg_free(); VRED("render conditions on the GPU: predicate pipeline %d", r); return 0; }
    VLOG("render conditions: the GPU decides those on counters no report of the replay writes (DM_VK_RC_GPU=1: VK_EXT_conditional_rendering, a predicate pass at each such condition)");
    G.st = 1; return 1;
}

// The predicate pass for one condition, at its place in cb: the GPU work before it (every earlier command on the queue) has written memory; the predicate word slot / idx
// is then ready for conditional rendering. The caller has ended any open pass. 0: not recorded (the caller decides at record time)
int vka_rcg_pred(VkCommandBuffer cb, unsigned slot, uint32_t idx, uint32_t flags, uint64_t a, uint64_t b, uint64_t ka, uint64_t kb, uint32_t *off) {
    if (G.st <= 0 || !cb || slot >= VKA_RCG_SLOTS || idx >= RCG_PER) return 0;
    *off = (slot * RCG_PER + idx) * 4;
    uint32_t pc[12]; vka_rc_pc(pc, a, b, ka, kb, G.bda + *off, flags);
    vka_barrier(cb);   // earlier writes (copies, inline updates, fills, shader stores, earlier submissions) before the read
    vk.vkCmdBindPipeline(cb, VK_PIPELINE_BIND_POINT_COMPUTE, G.pipe);
    vk.vkCmdPushConstants(cb, G.lay, VK_SHADER_STAGE_COMPUTE_BIT, 0, sizeof pc, pc);
    vk.vkCmdDispatch(cb, 1, 1, 1);
    vka_dyn_invalidate();   // (another pipeline layout's push constants: the draws' cached bindings are pushed again)
    // The predicate word to conditional rendering, and every later command after the pass's reads: the block's inline updates, copies and fills (vka_exec.c buf_update,
    // buf_copy, buf_fill: no barrier of their own) and shader stores may rewrite the counters right after it (vka_rcgpu.h)
    vka_barrier_stages(cb, VKA_RCG_POST_SRC_STAGE, VKA_RCG_POST_SRC_ACCESS, VKA_RCG_POST_DST_STAGE, VKA_RCG_POST_DST_ACCESS);
    return 1;
}
uint32_t vka_rcg_per(void) { return RCG_PER; }

typedef struct { VkCommandBuffer cb; VkDeviceSize off; int end; } rcg_cmd;
static void rcg_cmd_fn(const void *p) {
    const rcg_cmd *c = p;
    if (c->end) { G.end(c->cb); return; }
    VkConditionalRenderingBeginInfoEXT bi = {VK_STRUCTURE_TYPE_CONDITIONAL_RENDERING_BEGIN_INFO_EXT, .buffer = G.buf, .offset = c->off};
    G.begin(c->cb, &bi);
}
void vka_rcg_cmd(VkCommandBuffer cb, uint32_t off, int end) {   // in order with the encoder's calls
    rcg_cmd c = {cb, off, end};
    if (!vka_enc_call(rcg_cmd_fn, &c, sizeof c)) rcg_cmd_fn(&c);
}
#endif
