// Quads drawn indirectly (nvnCommandBufferDrawArraysIndirect): the record read by the GPU. Vulkan has no quads, so the draw is made indexed over a shared list of quad indices, and
// its arguments are made from the game's record by a compute pass (quadind.comp) outside a render pass, after what wrote the record (vka_exec.c qix_*).
// Read on the CPU at replay, a record that a dispatch of the same submission writes held whatever the memory held: Nights of Azure 2's particles asked for 0x10101010 vertices in as many
// instances, took gigabytes of scratch memory and the device was lost
#include "vka.h"
#include "vka_draw_range.h"
#include "vka_quadind_spv.h"

enum { REC = 64, OUT = 32 };   // bytes a record takes in scratch memory: the game's record, its indexed arguments at OUT
static struct { int st; VkDescriptorSetLayout dsl; VkPipelineLayout lay; VkPipeline pipe; vka_span ib, note; uint32_t over; } Q;   // st: 0 not tried, 1 ready, -1 not available

int vka_qix_ready(void) {
    if (Q.st) return Q.st > 0;
    Q.st = -1;
    if (!V.push_desc) { VRED("indirect quads: no push descriptors: their records are read on the CPU"); return 0; }
    if (!vka_static(VKDI_QUADS_MAX * 6 * 4, 256, &Q.ib) || !vka_static(16, 256, &Q.note)) return 0;
    uint32_t *o = (uint32_t *)Q.ib.ptr;
    for (uint32_t q = 0; q < VKDI_QUADS_MAX; q++) { static const uint8_t t[6] = {0, 1, 2, 0, 2, 3}; for (int j = 0; j < 6; j++) o[6 * q + j] = 4 * q + t[j]; }
    memset(Q.note.ptr, 0, 16);
    VkDescriptorSetLayoutBinding b[2];
    for (uint32_t i = 0; i < 2; i++) b[i] = (VkDescriptorSetLayoutBinding){i, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL};
    VkDescriptorSetLayoutCreateInfo dl = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, .flags = VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR, .bindingCount = 2, .pBindings = b};
    VkPushConstantRange pc = {VK_SHADER_STAGE_COMPUTE_BIT, 0, 4};
    VkResult r = vk.vkCreateDescriptorSetLayout(V.dev, &dl, NULL, &Q.dsl);
    VkPipelineLayoutCreateInfo li = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, .setLayoutCount = 1, .pSetLayouts = &Q.dsl, .pushConstantRangeCount = 1, .pPushConstantRanges = &pc};
    if (!r) r = vk.vkCreatePipelineLayout(V.dev, &li, NULL, &Q.lay);
    VkShaderModuleCreateInfo mi = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = sizeof SPV_QUADIND, .pCode = SPV_QUADIND}; VkShaderModule m = VK_NULL_HANDLE;
    if (!r) r = vk.vkCreateShaderModule(V.dev, &mi, NULL, &m);
    VkComputePipelineCreateInfo ci = {VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, .stage = {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = m, .pName = "main"}, .layout = Q.lay};
    if (!r) r = vk.vkCreateComputePipelines(V.dev, VK_NULL_HANDLE, 1, &ci, NULL, &Q.pipe);
    if (m) vk.vkDestroyShaderModule(V.dev, m, NULL);
    if (r) { VRED("indirect quads: the record pass was not made (%d): their records are read on the CPU", r); return 0; }
    VLOG("indirect quads: their records are read by the GPU (a compute pass makes indexed arguments; at most %u quads a draw)", VKDI_QUADS_MAX);
    Q.st = 1; return 1;
}
// The arguments of n records (guest addresses) at their place in cb, no pass open: off[k] = record k's arguments in *buf, or ~0 where the record is not placed guest RAM
int vka_qix_make(VkCommandBuffer cb, const uint64_t *inds, int n, VkBuffer *buf, VkDeviceSize *off) {
    vka_span s; if (n <= 0 || !vka_qix_ready() || !vka_scratch(REC * (VkDeviceSize)n, 256, &s)) return 0;
    uint32_t note[2]; memcpy(note, Q.note.ptr, sizeof note);
    if (note[0] != Q.over) { Q.over = note[0]; VRED_ONCE("indirect quads: a record the GPU read asks for %u vertices, more than %u quads: drawn as nothing", note[1], VKDI_QUADS_MAX); }
    vka_barrier(cb);   // after what wrote the records
    vk.vkCmdFillBuffer(cb, s.buf, s.off, REC * (VkDeviceSize)n, 0);
    vka_barrier(cb);
    for (int k = 0; k < n; k++) {
        VkBuffer b; VkDeviceSize o; off[k] = ~(VkDeviceSize)0;
        if (!vka_gpu_addr(inds[k], 16, &b, &o) || (o & 3)) continue;
        VkBufferCopy c = {o, s.off + REC * (VkDeviceSize)k, 16}; vk.vkCmdCopyBuffer(cb, b, s.buf, 1, &c);
        off[k] = c.dstOffset + OUT;
    }
    vka_barrier(cb);
    VkDescriptorBufferInfo bi[2] = {{s.buf, s.off, REC * (VkDeviceSize)n}, {Q.note.buf, Q.note.off, 16}}; VkWriteDescriptorSet w[2];
    for (uint32_t i = 0; i < 2; i++) w[i] = (VkWriteDescriptorSet){VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstBinding = i, .descriptorCount = 1, .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .pBufferInfo = &bi[i]};
    uint32_t most = VKDI_QUADS_MAX;
    vk.vkCmdBindPipeline(cb, VK_PIPELINE_BIND_POINT_COMPUTE, Q.pipe);
    vk.vkCmdPushDescriptorSetKHR(cb, VK_PIPELINE_BIND_POINT_COMPUTE, Q.lay, 0, 2, w);
    vk.vkCmdPushConstants(cb, Q.lay, VK_SHADER_STAGE_COMPUTE_BIT, 0, 4, &most);
    vk.vkCmdDispatch(cb, (uint32_t)n, 1, 1);
    vka_dyn_invalidate();   // (another pipeline layout's bindings: the game's next dispatch and draw push theirs again)
    vka_barrier(cb);        // before the indirect reads
    *buf = s.buf; return 1;
}
void vka_qix_indices(VkBuffer *b, VkDeviceSize *o, VkDeviceSize *size) { *b = Q.ib.buf; *o = Q.ib.off; *size = VKDI_QUADS_MAX * 6 * 4; }
