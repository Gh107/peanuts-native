// DM_VK_NANSCAN and DM_VK_TEX_STATS: what the attachments and inputs of the game's passes hold, counted by a compute shader and logged. The switches, what is scanned and the log
// lines are rt-vk-backend's (crates/rt-vk-backend/src/diag/nanscan.rs, which documents them); here are the shader's pipelines, texture views and command recording.
#include "vka.h"
#include "vka_selftest_spv.h"
#include "../../include/pn_engine_config.h"
#include "../../include/pn_vk_backend.h"
#include <string.h>

uint64_t vka_frame(void);
static void nan_log(const char *line) { VLOG("%s", line); }
const PnVkbDiagHost vka_nan_host = {.cfg = vka_rt_cfg, .live = vka_rt_live, .frame = vka_frame, .log = nan_log};
static vka_span g_res;   // PnVkbNanResult[PN_VKB_NAN_BATCHES][PN_VKB_NAN_SCANS]
static VkPipeline g_pipe, g_pipe3, g_fetch; static VkPipelineLayout g_lay; static VkDescriptorSetLayout g_dsl;

int vka_nan_push_desc(void) { return V.push_desc; }
int vka_nan_pipelines(void) {
    if (!vka_static((VkDeviceSize)PN_VKB_NAN_BATCHES * PN_VKB_NAN_SCANS * sizeof(PnVkbNanResult), V.sb_align, &g_res)) return 0;
    VkDescriptorSetLayoutBinding b[2] = {{0, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL}, {1, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1, VK_SHADER_STAGE_COMPUTE_BIT, NULL}};
    VkDescriptorSetLayoutCreateInfo dl = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, .flags = VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR, .bindingCount = 2, .pBindings = b};
    VkPushConstantRange pc = {VK_SHADER_STAGE_COMPUTE_BIT, 0, 16};
    VkPipelineLayoutCreateInfo li = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, .setLayoutCount = 1, .pSetLayouts = &g_dsl, .pushConstantRangeCount = 1, .pPushConstantRanges = &pc};
    VkShaderModuleCreateInfo mi = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = sizeof SPV_NANSCAN_COMP, .pCode = SPV_NANSCAN_COMP};
    VkResult r;
    if ((r = vk.vkCreateDescriptorSetLayout(V.dev, &dl, NULL, &g_dsl)) || (r = vk.vkCreatePipelineLayout(V.dev, &li, NULL, &g_lay))) { VRED("NaN scan: %d", r); return 0; }
    for (int i = 0; i < 3; i++) {   // 2D-array views (attachments, 2D / cube inputs), 3D inputs, the ASTC check's fetch
        VkShaderModule m = VK_NULL_HANDLE;
        if (i == 1) { mi.codeSize = sizeof SPV_NANSCAN3_COMP; mi.pCode = SPV_NANSCAN3_COMP; }
        if (i == 2) { mi.codeSize = sizeof SPV_FETCH_COMP; mi.pCode = SPV_FETCH_COMP; }
        if ((r = vk.vkCreateShaderModule(V.dev, &mi, NULL, &m))) { VRED("NaN scan: %d", r); return 0; }
        VkComputePipelineCreateInfo ci = {VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, .stage = {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = m, .pName = "main"}, .layout = g_lay};
        r = vk.vkCreateComputePipelines(V.dev, VK_NULL_HANDLE, 1, &ci, NULL, i == 2 ? &g_fetch : i ? &g_pipe3 : &g_pipe);
        vk.vkDestroyShaderModule(V.dev, m, NULL);
        if (r) { VRED("NaN scan pipeline: %d", r); return 0; }
    }
    return 1;
}

static vka_span g_fetch_out;
const void *vka_nan_results(void) { return g_res.ptr; }

// Upload four ASTC blocks from the Rust diagnostic and keep the texture alive through its fence.
static vka_img *fetch_image(VkCommandBuffer cb, const uint8_t *blocks) {
    static tex_t t; static uint8_t pixels[64];
    memcpy(pixels, blocks, sizeof pixels);
    memset(&t, 0, sizeof t);
    t.d.target = NVN_TEXTURE_TARGET_2D; t.d.format = 0x79; t.d.width = 8; t.d.height = 8; t.d.depth = 1; t.d.levels = 1; t.d.flags = NVN_TEXTURE_FLAGS_LINEAR; t.d.stride = 32;
    nvn_tex_layout(&t.d, 0, &t.L); t.mem = pixels; t.serial = nvn_new_serial();
    vka_img *im = vka_tex_get(&t, cb);
    if (!im || !vka_static(64 * 16, V.sb_align, &g_fetch_out)) { VLOG("NaN scan: ASTC check: no test texture"); return NULL; }
    memset(g_fetch_out.ptr, 0xff, 64 * 16);
    return im;
}

// Rust selects the scan and result slot. The replay owns the Vulkan resources and descriptors.
void *vka_nan_record(VkCommandBuffer cb, const PnVkbNanScan *s, const uint8_t *blocks,
                     const PnVkbNanResult *initial, const uint32_t groups[3]) {
    vka_img *im = blocks ? fetch_image(cb, blocks) : s->image;
    if (!im) return NULL;
    VkImageView v = vka_view(im, im->f.view, s->depth ? VK_IMAGE_VIEW_TYPE_3D : VK_IMAGE_VIEW_TYPE_2D_ARRAY, VK_IMAGE_ASPECT_COLOR_BIT, s->level, 1, s->layer, 1, NULL);
    if (!v) return NULL;
    VkDeviceSize at = (VkDeviceSize)s->slot * sizeof *initial;
    vka_span out = blocks ? g_fetch_out : g_res;
    if (!blocks)
        memcpy(out.ptr + at, initial, sizeof *initial);
    VkDescriptorBufferInfo bi = {out.buf, out.off + at, blocks ? 64 * 16 : sizeof *initial};
    VkDescriptorImageInfo ii = {vka_samp_default(), v, VK_IMAGE_LAYOUT_GENERAL};
    VkWriteDescriptorSet wr[2] = {{VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstBinding = 0, .descriptorCount = 1, .descriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, .pImageInfo = &ii},
                                  {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstBinding = 1, .descriptorCount = 1, .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .pBufferInfo = &bi}};
    uint32_t pc[4] = {s->width, s->height, s->depth, s->big};
    vk.vkCmdBindPipeline(cb, VK_PIPELINE_BIND_POINT_COMPUTE, blocks ? g_fetch : s->depth ? g_pipe3 : g_pipe);
    vk.vkCmdPushDescriptorSetKHR(cb, VK_PIPELINE_BIND_POINT_COMPUTE, g_lay, 0, 2, wr); vka_dyn_invalidate();
    vk.vkCmdPushConstants(cb, g_lay, VK_SHADER_STAGE_COMPUTE_BIT, 0, sizeof pc, pc);
    vk.vkCmdDispatch(cb, groups[0], groups[1], groups[2]);
    return out.ptr + at;
}
