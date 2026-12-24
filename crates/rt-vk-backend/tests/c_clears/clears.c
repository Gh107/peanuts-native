// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Clears on a replay and a GPU of their own making; generate.py puts the code of vka_exec.c in, the one before the move to Rust or today's
#define _GNU_SOURCE
#include <math.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#define VK_NO_PROTOTYPES
#include "vka.h"
#include "vka_hal.h"
#include "vka_present_rot.h"
#include "vka_mclear_spv.h"
#include "pn_engine_config.h"
#include "pn_gpu_hal.h"
#include "pn_rendergraph.h"

// ---------- the check sum
static uint64_t g_sum = 0xcbf29ce484222325ull;
static unsigned g_events[64];
static void hash(uint64_t v) { g_sum = (g_sum ^ v) * 0x100000001b3ull; g_sum ^= g_sum >> 29; }
static void hash_words(const void *p, size_t bytes) { for (size_t i = 0; i < bytes / 4; i++) hash(((const uint32_t *)p)[i]); }
static int g_trace, g_last;
static void event(int kind) { g_last = kind; hash(0xe0000 + kind); g_events[kind]++; }
#define EVENT(kind, name) (event(kind), g_trace ? (void)fprintf(stderr, "  %s %016llx\n", name, (unsigned long long)g_sum) : (void)0)
static void line(const char *f, ...) {
    char b[900]; va_list a; va_start(a, f); int n = vsnprintf(b, sizeof b, f, a); va_end(a);
    event(0); for (int i = 0; i < n; i++) hash((uint8_t)b[i]);
    if (g_trace) fprintf(stderr, "  %s\n", b);
}
#undef LOG
#define LOG(...) line(__VA_ARGS__)
static uint64_t g_seed;
static uint32_t rnd(uint32_t n) { g_seed ^= g_seed << 13; g_seed ^= g_seed >> 7; g_seed ^= g_seed << 17; return (uint32_t)(g_seed >> 33) % n; }

// ---------- the replay around the clears
// @SWITCHES@
static struct { p_set_rt rt; int has_rt; p_scissor sc; int has_sc, rc_skip; vka_dstate d; } S;
static VkCommandBuffer g_cb;
static uint64_t g_frame, g_stat_ops, g_n_pclear;
static int g_rcl;
uint32_t vka_rs_q; vka_rs_stat vka_rs_st;
_Atomic int vka_rb_track; _Thread_local uint8_t vka_rb_color;
vka_dev V; vka_fns vk;
static PnLiveControls live;
static PnBackendDefaults defaults;
static PnEngineConfig config;
struct PnLiveControls *vka_rt_live(void) { return &live; }
const struct PnEngineConfig *vka_rt_cfg(void) { return &config; }
const PnBackendDefaults *vka_hal_defaults(void) { return &defaults; }
static int g_repeats;
int vka_rt_red_repeat(void) { return g_repeats; }

// What the next calls answer; set for each step
static struct { int lose_at_prepare, lose_at_end, takes, scale, no_view, view_gone; } next;
static void lose(int yes) { if (yes) g_cb = NULL; }
void vka_rp_prep_clear(const p_set_rt *rt, int has) { EVENT(1, "prepare"); hash(rt == &S.rt); hash(has); lose(next.lose_at_prepare); }
// (the old code ended the pass again right after a depth clear it did not take; there is nothing left to end then)
void vka_rp_end_why(uint32_t why) {
#ifndef NEW
    if (g_last == 2) return;
#endif
    EVENT(2, "end pass"); hash(why); lose(next.lose_at_end);
}
int vka_rp_rs(const p_set_rt *rt, int has) { EVENT(3, "rescale"); hash(rt == &S.rt); hash(has); return next.scale; }
int vka_rp_clear(const p_set_rt *rt, int has, const vka_dstate *d, const vka_pclear *c) {
    EVENT(4, "in the pass"); hash(rt == &S.rt); hash(has); hash(d == &S.d); hash(c->ci); hash(c->im->serial); hash(c->fmt); hash(c->asp); hash(c->lv); hash(c->l0); hash(c->nl);
    hash_words(&c->rc, sizeof c->rc); hash(c->whole); hash_words(&c->out, c->ci < 0 ? 8 : 16); hash_words(&c->in, c->ci < 0 ? 8 : 16);
    return next.takes;
}
enum { IMAGES = 24 };
static vka_img images[IMAGES]; static tex_t textures[IMAGES]; static int has_image[IMAGES];
vka_img *vka_tex_get(const tex_t *t, VkCommandBuffer cb) { EVENT(5, "image"); hash((uintptr_t)cb); hash(t - textures); return has_image[t - textures] ? &images[t - textures] : NULL; }
void vka_tex_own(vka_img *im, VkCommandBuffer cb) { EVENT(6, "own"); hash((uintptr_t)cb); hash(im->serial); }
VkImageView vka_view(vka_img *im, VkFormat fmt, VkImageViewType type, VkImageAspectFlags asp, uint32_t lv, uint32_t nlv, uint32_t l0, uint32_t nl, const VkComponentMapping *swz) {
    EVENT(7, "view"); hash(im->serial); hash(fmt); hash(type); hash(asp); hash(lv); hash(nlv); hash(l0); hash(nl); hash(swz != NULL);
    if (next.no_view && !--next.no_view) { next.view_gone = 1; return VK_NULL_HANDLE; }
    return (VkImageView)(uintptr_t)(0x10000 + im->serial * 64 + l0);
}
void vka_img_written_at(vka_img *im, int level, const char *file, int at) { EVENT(8, "written"); hash(im->serial); hash(level); hash(vka_rb_color); vka_rb_color = 0; }
// (the statistics count the operations before a barrier to it)
void vka_barrier_at(VkCommandBuffer cb, const char *file, int at) { EVENT(9, "barrier"); hash((uintptr_t)cb); hash(g_stat_ops); }
void vka_barrier_stages_at(VkCommandBuffer cb, VkPipelineStageFlags s, VkAccessFlags sa, VkPipelineStageFlags d, VkAccessFlags da, const char *file, int at) {
    EVENT(10, "barrier from"); hash((uintptr_t)cb); hash(g_stat_ops); hash(s); hash(sa); hash(d); hash(da);
}
void vka_gbar_try_clear_only(VkCommandBuffer cb, const vka_img *im) { EVENT(11, "clear only"); hash((uintptr_t)cb); hash(im->serial); }
void vka_gbar_clear_end(VkCommandBuffer cb, VkPipelineStageFlags s, VkAccessFlags sa, VkPipelineStageFlags d, VkAccessFlags da, const vka_img *im) {
    EVENT(12, "clear end"); hash((uintptr_t)cb); hash(s); hash(sa); hash(d); hash(da); hash(im->serial);
}
// (a draw whose layer had no view: the old code left the draws' state as it was, although it had bound a pipeline for the layers before; today's code sets it again)
static int g_again;
void vka_dyn_invalidate(void) { if (next.view_gone) { g_again++; return; } EVENT(13, "state again"); }

// ---------- the GPU
static uint64_t g_made; static int g_refuses, g_layout_bytes, g_no_shader;   // g_refuses: one of so many creations fails, 0 none
static VkResult refused(void) { return g_refuses && !rnd(g_refuses) ? -(int)(1 + rnd(3)) : 0; }
static VkResult f_layout(VkDevice d, const VkPipelineLayoutCreateInfo *i, const VkAllocationCallbacks *a, VkPipelineLayout *out) {
    EVENT(20, "layout"); hash((uintptr_t)d); hash(i->sType); hash(i->flags); hash(i->setLayoutCount); hash(i->pushConstantRangeCount);
    hash_words(i->pPushConstantRanges, i->pushConstantRangeCount * sizeof *i->pPushConstantRanges); g_layout_bytes = i->pPushConstantRanges->size;
    VkResult r = refused(); if (!r) *out = (VkPipelineLayout)(uintptr_t)++g_made; return r;
}
static VkResult f_shader(VkDevice d, const VkShaderModuleCreateInfo *i, const VkAllocationCallbacks *a, VkShaderModule *out) {
    EVENT(21, "shader"); hash(i->sType); hash(i->flags); hash(i->codeSize); hash_words(i->pCode, i->codeSize);
    // (never the stencil clears' shader: the old code went on without one at the next clear)
    VkResult r = g_no_shader ? -1 : g_layout_bytes == 24 ? 0 : refused(); if (!r) *out = (VkShaderModule)(uintptr_t)++g_made; return r;
}
static void hash_from(const void *p, size_t from, size_t to) { hash_words((const char *)p + from, to - from); }
#define FROM(p, type, first, last) hash_from(p, offsetof(type, first), offsetof(type, last))
static VkResult f_pipeline(VkDevice d, VkPipelineCache c, uint32_t n, const VkGraphicsPipelineCreateInfo *g, const VkAllocationCallbacks *a, VkPipeline *out) {
    EVENT(22, "pipeline"); hash((uintptr_t)c); hash(n); hash(g->sType); hash(g->flags); hash(g->stageCount);
    for (uint32_t i = 0; i < g->stageCount; i++) {
        const VkPipelineShaderStageCreateInfo *s = &g->pStages[i];
        hash(s->sType); hash(s->pNext != NULL); hash(s->flags); hash(s->stage); hash((uintptr_t)s->module); hash(strcmp(s->pName, "main")); hash(s->pSpecializationInfo != NULL);
    }
    const VkPipelineRenderingCreateInfo *r = g->pNext; hash(r->sType); hash(r->pNext != NULL); hash(r->viewMask); hash(r->colorAttachmentCount);
    hash_words(r->pColorAttachmentFormats, r->colorAttachmentCount * 4); hash(r->depthAttachmentFormat); hash(r->stencilAttachmentFormat);
    hash(g->pVertexInputState->sType); hash(g->pVertexInputState->vertexBindingDescriptionCount); hash(g->pVertexInputState->vertexAttributeDescriptionCount);
    hash(g->pInputAssemblyState->sType); hash(g->pInputAssemblyState->topology); hash(g->pInputAssemblyState->primitiveRestartEnable); hash(g->pTessellationState != NULL);
    hash(g->pViewportState->sType); hash(g->pViewportState->viewportCount); hash(g->pViewportState->scissorCount);
    hash(g->pRasterizationState->sType); FROM(g->pRasterizationState, VkPipelineRasterizationStateCreateInfo, depthClampEnable, lineWidth); hash_words(&g->pRasterizationState->lineWidth, 4);
    const VkPipelineMultisampleStateCreateInfo *m = g->pMultisampleState; hash(m->sType); hash(m->rasterizationSamples); hash(m->sampleShadingEnable); hash(m->pSampleMask != NULL); hash(m->alphaToCoverageEnable); hash(m->alphaToOneEnable);
    const VkPipelineDepthStencilStateCreateInfo *z = g->pDepthStencilState; hash(z != NULL); if (z) { hash(z->sType); hash_from(z, offsetof(VkPipelineDepthStencilStateCreateInfo, flags), sizeof *z); }
    const VkPipelineColorBlendStateCreateInfo *b = g->pColorBlendState; hash(b->sType); hash(b->logicOpEnable); hash(b->attachmentCount); hash_words(b->pAttachments, b->attachmentCount * sizeof *b->pAttachments); hash_words(b->blendConstants, 16);
    hash(g->pDynamicState->dynamicStateCount); hash_words(g->pDynamicState->pDynamicStates, g->pDynamicState->dynamicStateCount * 4);
    hash((uintptr_t)g->layout); hash((uintptr_t)g->renderPass); hash(g->subpass); hash((uintptr_t)g->basePipelineHandle);
    VkResult f = refused(); *out = f ? VK_NULL_HANDLE : (VkPipeline)(uintptr_t)++g_made; return f;
}
static void hash_attachment(const VkRenderingAttachmentInfo *a, int colour) {
    hash(a != NULL); if (!a) return;
    hash(a->sType); hash(a->pNext != NULL); hash((uintptr_t)a->imageView); hash(a->imageLayout); hash(a->resolveMode); hash((uintptr_t)a->resolveImageView); hash(a->loadOp); hash(a->storeOp);
    if (a->loadOp == VK_ATTACHMENT_LOAD_OP_CLEAR) hash_words(&a->clearValue, colour ? 16 : 8);
}
static void f_begin(VkCommandBuffer cb, const VkRenderingInfo *i) {
    EVENT(23, "begin"); hash((uintptr_t)cb); hash(i->sType); hash(i->pNext != NULL); hash(i->flags); hash_words(&i->renderArea, sizeof i->renderArea); hash(i->layerCount); hash(i->viewMask); hash(i->colorAttachmentCount);
    hash_attachment(i->pColorAttachments, 1); hash_attachment(i->pDepthAttachment, 0); hash_attachment(i->pStencilAttachment, 0);
}
static void f_end(VkCommandBuffer cb) { EVENT(24, "end"); hash((uintptr_t)cb); }
static void f_clear(VkCommandBuffer cb, uint32_t n, const VkClearAttachment *a, uint32_t nr, const VkClearRect *r) {
    EVENT(25, "clear attachments"); hash((uintptr_t)cb); hash(n); hash(nr); hash(a->aspectMask); hash(a->colorAttachment); hash_words(&a->clearValue, a->aspectMask == VK_IMAGE_ASPECT_COLOR_BIT ? 16 : 8); hash_words(r, sizeof *r);
}
static void f_clear_colour(VkCommandBuffer cb, VkImage i, VkImageLayout l, const VkClearColorValue *v, uint32_t n, const VkImageSubresourceRange *r) {
    EVENT(26, "clear colour image"); hash((uintptr_t)cb); hash((uintptr_t)i); hash(l); hash_words(v, 16); hash(n); hash_words(r, n * sizeof *r);
}
static void f_clear_depth(VkCommandBuffer cb, VkImage i, VkImageLayout l, const VkClearDepthStencilValue *v, uint32_t n, const VkImageSubresourceRange *r) {
    EVENT(27, "clear depth image"); hash((uintptr_t)cb); hash((uintptr_t)i); hash(l); hash_words(v, 8); hash(n); hash_words(r, n * sizeof *r);
}
static void f_bind(VkCommandBuffer cb, VkPipelineBindPoint p, VkPipeline v) { EVENT(28, "bind"); hash((uintptr_t)cb); hash(p); hash((uintptr_t)v); }
static void f_push(VkCommandBuffer cb, VkPipelineLayout l, VkShaderStageFlags s, uint32_t o, uint32_t n, const void *v) { EVENT(29, "push"); hash((uintptr_t)cb); hash((uintptr_t)l); hash(s); hash(o); hash(n); hash_words(v, n); }
static void f_viewport(VkCommandBuffer cb, uint32_t o, uint32_t n, const VkViewport *v) { EVENT(30, "viewport"); hash((uintptr_t)cb); hash(o); hash(n); hash_words(v, n * sizeof *v); }
static void f_scissor(VkCommandBuffer cb, uint32_t o, uint32_t n, const VkRect2D *v) { EVENT(31, "scissor"); hash((uintptr_t)cb); hash(o); hash(n); hash_words(v, n * sizeof *v); }
static void f_mask(VkCommandBuffer cb, VkStencilFaceFlags f, uint32_t v) { EVENT(32, "write mask"); hash((uintptr_t)cb); hash(f); hash(v); }
static void f_reference(VkCommandBuffer cb, VkStencilFaceFlags f, uint32_t v) { EVENT(33, "reference"); hash((uintptr_t)cb); hash(f); hash(v); }
static void f_draw(VkCommandBuffer cb, uint32_t v, uint32_t i, uint32_t fv, uint32_t fi) { EVENT(34, "draw"); hash((uintptr_t)cb); hash(v); hash(i); hash(fv); hash(fi); }
static void f_formats(VkPhysicalDevice p, VkFormat f, VkFormatProperties *o) { *o = (VkFormatProperties){~0u, ~0u, ~0u}; }

#ifdef NEW
static void f_features(VkPhysicalDevice p, VkPhysicalDeviceFeatures2 *f) {}
static void f_families(VkPhysicalDevice p, uint32_t *n, VkQueueFamilyProperties *q) { *n = 0; }
int vka_ok(void) { return 1; }
void vka_floor_done(int counted) {}
void vka_floor_span(uint64_t frame, uint64_t ns) {}
void vka_shadow_sync_post(uint64_t fence) {}
static void exec_log(const char *l) { VLOG("%s", l); }
static void exec_red(const char *l) { VRED("%s", l); }
static int exec_red_repeat(void) { return vka_red_repeat(); }
#define now_ns post_ns
static uint64_t post_ns(void) { return 1; }
static void guest_store(uint64_t a, const void *b, size_t n) {}
static void event_store(const PnVkbEffect *e) {}
static bool exec_sync_log(void) { return false; }
static bool exec_zero_counters(void) { return false; }
static const char *exec_report_times(uint32_t *profile) { *profile = 0; return NULL; }
#endif
// @SETUP@

// @CLEARS@
static VkPipelineLayout g_dcp_lay = (VkPipelineLayout)0x51; static VkShaderModule g_dcp_vs = (VkShaderModule)0x52;
// @RECT@
static void replay(int op, const void *a) {
    switch (op) {
// @CASES@
    }
}

// ---------- the clears
static void unused(void) { abort(); }
static void said(const char *l) { fprintf(stderr, "%s\n", l); abort(); }
static void formats(void) {   // which Vulkan format an NVN one is: all a device can have
    PnVkbTexHost host; PnVkbTexDevice dev = {.device = V.dev, .live = &live, .max_samplers = 4000, .max_aniso = 16, .max_lod_bias = 15, .astc = true, .astc_image = true};
    for (void (**f)(void) = (void *)&host; f < (void (**)(void))(&host + 1); f++) *f = unused;
    for (PnVkbFn *f = (void *)&dev.fns; f < (PnVkbFn *)(&dev.fns + 1); f++) *f = (PnVkbFn)unused;
    host.log = host.red = said;
    dev.fns.format_properties = (PnVkbFn)f_formats;
    if (!pn_vkb_tex_init(&host, &dev)) abort();
}
static const int colour[] = {NVN_FORMAT_R8, NVN_FORMAT_R8UI, NVN_FORMAT_R32F, NVN_FORMAT_RG8, NVN_FORMAT_RGBA8, NVN_FORMAT_RGBA8, NVN_FORMAT_RGBA8SN, NVN_FORMAT_RGBA8UI, NVN_FORMAT_RGBA8I, NVN_FORMAT_RGBA16F,
                             NVN_FORMAT_RGBA32UI, NVN_FORMAT_RGBA8_SRGB, NVN_FORMAT_RGBA8_SRGB, NVN_FORMAT_RGBX8_SRGB, NVN_FORMAT_RGB565, NVN_FORMAT_RGB10A2, NVN_FORMAT_RGBX8, NVN_FORMAT_BGRA8_SRGB};
static const int depth[] = {NVN_FORMAT_DEPTH16, NVN_FORMAT_DEPTH24, NVN_FORMAT_DEPTH32F, NVN_FORMAT_DEPTH24_STENCIL8, NVN_FORMAT_DEPTH24_STENCIL8, NVN_FORMAT_DEPTH32F_STENCIL8, NVN_FORMAT_STENCIL8};
#define ONE_OF(a) (a)[rnd(sizeof(a) / sizeof *(a))]
static int few;   // of the colour formats: then the 16 pipelines last
static int a_format(int of_depth) { return of_depth ? ONE_OF(depth) : few ? colour[3 + rnd(few)] : ONE_OF(colour); }
static void make_images(void) {
    static uint64_t serial;
    for (int i = 0; i < IMAGES; i++) {
        tex_t *t = &textures[i]; vka_img *im = &images[i];
        int of_depth = i % 3 == 2, volume = !of_depth && !rnd(3);
        *t = (tex_t){0}; *im = (vka_img){0};
        t->d.format = a_format(of_depth); t->d.target = volume ? NVN_TEXTURE_TARGET_3D : rnd(2) ? NVN_TEXTURE_TARGET_2D_ARRAY : NVN_TEXTURE_TARGET_2D;
        t->d.width = 1 + rnd(rnd(4) ? 300 : 4); t->d.height = 1 + rnd(rnd(4) ? 300 : 4);
        has_image[i] = rnd(12) != 0;
        im->serial = ++serial; im->d = t->d; im->img = (VkImage)(uintptr_t)(0x5000 + serial);
        if (!vka_fmt_of(rnd(8) ? t->d.format : a_format(rnd(2)), &im->f)) abort();
        im->rsc = vka_rs_on() && rnd(2);
        im->w = im->rsc ? (t->d.width * vka_rs_q + 3) / 4 : t->d.width; im->h = im->rsc ? (t->d.height * vka_rs_q + 3) / 4 : t->d.height;
        im->levels = 1 + rnd(5); im->lvk = im->levels > 1 && !rnd(6); im->base = rnd(5) ? 0 : 1 + rnd(2);
        im->depth = volume ? 1 + rnd(9) : 1; im->layers = volume ? 1 : 1 + rnd(t->d.target == NVN_TEXTURE_TARGET_2D ? 1 : 5);
        im->samples = 1 << rnd(3); im->is_video = !rnd(5);
        im->aspect = im->f.kind < 3 ? VK_IMAGE_ASPECT_COLOR_BIT : im->f.vk == VK_FORMAT_S8_UINT ? VK_IMAGE_ASPECT_STENCIL_BIT
                     : im->f.vk == VK_FORMAT_D24_UNORM_S8_UINT || im->f.vk == VK_FORMAT_D32_SFLOAT_S8_UINT ? VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT : VK_IMAGE_ASPECT_DEPTH_BIT;
        im->usage = rnd(12) ? VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT : 0;
    }
}
static view_t a_view(int of_depth) {
    view_t v = {.set_levels = rnd(2), .set_layers = rnd(2), .set_format = !rnd(4), .base_level = rnd(5), .nlevels = 1, .format = a_format(of_depth), .min_layer = rnd(4), .nlayers = rnd(4)};
    return v;
}
static float a_value(void) { return rnd(3) ? (float)rnd(1000) / 999 : ((float[]){0, 1, -1, 2.5f, 1e-5f, NAN, INFINITY, 1234567, 0.0031308f})[rnd(9)]; }
static int32_t a_side(int32_t most) { return rnd(3) ? (int32_t)rnd(320) : rnd(2) ? most : (int32_t)rnd(8000) - 1000; }
static int32_t a_corner(void) { return rnd(2) ? 0 : (int32_t)rnd(200) - 40; }
static int a_mask(void) { return rnd(3) ? 0xf : rnd(40) ? rnd(16) : 0x10; }
static int an_image(int of_depth) { return 3 * rnd(IMAGES / 3) + (of_depth ? 2 : rnd(2)); }
static void state(void) {
    S.has_rt = rnd(15) != 0; S.rt.n = rnd(9) ? rnd(5) : 9;
    for (int i = 0; i < 8; i++) { S.rt.color[i] = rnd(12) ? &textures[an_image(!rnd(15))] : NULL; S.rt.has_cview[i] = !rnd(3); S.rt.cview[i] = a_view(!rnd(12)); }
    S.rt.depth = rnd(12) ? &textures[an_image(rnd(15) != 0)] : NULL; S.rt.has_dview = !rnd(3); S.rt.dview = a_view(1);
    S.has_sc = rnd(2); S.sc = (p_scissor){a_corner(), a_corner(), a_side(300), a_side(300)};
}
static void clear_outside(void) {   // a clear a pass did not take after all
    int i = an_image(rnd(2)); vka_img *im = &images[i]; vka_fmt f;
    vka_fmt_of(textures[i].d.format, &f);
    vka_pclear c = {im->f.kind < 3 || rnd(2) ? (int)rnd(4) : -1, im, rnd(4) ? im->f.vk : f.vk, im->aspect};
    if (c.ci >= 0) c.asp = VK_IMAGE_ASPECT_COLOR_BIT;
    c.lv = rnd(im->levels); c.l0 = rnd(vka_img_slices(im, c.lv)); c.nl = 1 + rnd(vka_img_slices(im, c.lv) - c.l0); c.rc = (VkRect2D){{rnd(9), rnd(9)}, {1 + rnd(90), 1 + rnd(90)}}; c.whole = rnd(2);
    for (int k = 0; k < 4; k++) c.out.color.float32[k] = a_value();
    if (c.ci < 0) c.out.depthStencil.stencil = rnd(256);
    vka_clear_outside(&c);
}
static void helper_pipeline(void) {   // the copies' pipelines
    VkPipelineColorBlendAttachmentState b = {.colorWriteMask = rnd(16)}; VkPipeline p = VK_NULL_HANDLE;
    int col = rnd(2); VkFormat f = 1 + rnd(120), st = !col && rnd(2) ? f : VK_FORMAT_UNDEFINED; VkShaderModule fs = (VkShaderModule)(uintptr_t)(0x60 + rnd(3));
#ifdef NEW
    VkResult r = rect_pipeline(fs, 1 << rnd(3), f, st, col ? &b : NULL, &p);
#else
    VkResult r = rect_pipeline(g_dcp_lay, g_dcp_vs, fs, 1 << rnd(3), f, st, col ? &b : NULL, &p);
#endif
    hash(r); hash((uintptr_t)p);
}
static void step(void) {
    if (!rnd(60)) make_images();
    if (!rnd(6)) state();
    g_cb = rnd(80) ? (VkCommandBuffer)(uintptr_t)(0x100 + rnd(3)) : NULL; g_frame += !rnd(9);
    S.rc_skip = !rnd(40); vka_rb_track = rnd(2); vka_rb_color = 0;
    if (!rnd(30)) g_rcl = rnd(8);
    next = (typeof(next)){!rnd(40), !rnd(40), rnd(2), (int)rnd(4) - 1, rnd(30) ? 0 : 1 + rnd(3)};
    int k = rnd(16);
    if (k < 6) {
        p_clear_color c = {rnd(5) ? (int)rnd(S.rt.n ? S.rt.n : 1) : (int)rnd(12) - 2, a_mask(), {a_value(), a_value(), a_value(), a_value()}};
        replay(OP_CLEAR_COLOR, &c);
    } else if (k < 10) {
        p_clear_ds c = {a_value(), rnd(4) != 0, (int)rnd(300), rnd(3) ? 0xff : rnd(2) ? 0 : (int)rnd(256)};
        replay(OP_CLEAR_DS, &c);
    } else if (k < 14) {
        int i = an_image(!rnd(12)); const tex_t *t = &textures[i];
        p_clear_tex c = {rnd(50) ? t : NULL, a_view(!rnd(12)), rnd(2), !rnd(3), {rnd(2) ? 0 : a_corner(), rnd(2) ? 0 : a_corner(), rnd(3) ? 0 : (int)rnd(8) - 2, rnd(2) ? t->d.width : a_side(t->d.width), rnd(2) ? t->d.height : a_side(t->d.height), (int)rnd(7) - 1}, a_mask()};
        for (int j = 0; j < 4; j++) if (c.is_uint) c.c.u[j] = rnd(0x7fffffff); else c.c.f[j] = a_value();
        replay(OP_CLEAR_TEX, &c);
    } else if (k < 15) { if (g_cb) clear_outside(); }
    else helper_pipeline();
    hash(g_stat_ops); hash(g_n_pclear); hash(vka_rs_st.skip); hash(g_rcl); hash((uintptr_t)g_cb);
}
#ifdef NEW
static int stencil_again(void) {   // a stencil clear whose shader is refused is made at the next one, with the layout there is
    p_clear_ds c = {0, 0, 1, 0x0f};
    vka_img *im = &images[2]; tex_t *t = &textures[2];
    has_image[2] = 1; t->d.format = NVN_FORMAT_DEPTH24_STENCIL8; vka_fmt_of(t->d.format, &im->f);
    im->aspect = VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT; im->usage = VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT;
    S.has_rt = 1; S.rt.depth = t; S.rt.has_dview = 0; S.has_sc = 0; S.rc_skip = 0; next = (typeof(next)){.scale = 1}; g_cb = (VkCommandBuffer)0x100;
    im->base = 0; memset(g_events, 0, sizeof g_events);
    g_no_shader = 1; replay(OP_CLEAR_DS, &c); replay(OP_CLEAR_DS, &c);
    if (g_events[20] != 1 || g_events[21] != 2 || g_events[34]) return 1;
    g_no_shader = 0; replay(OP_CLEAR_DS, &c);
    return g_events[20] != 1 || g_events[21] != 3 || !g_events[34];
}
#endif
int main(int argc, char **argv) {
    unsigned run = argc > 1 ? atoi(argv[1]) : 0;
    long from = getenv("TRACE") ? atol(getenv("TRACE")) : -1;
    g_seed = 0x9e3779b97f4a7c15ull * (run + 1);
    V.dev = (VkDevice)0x77;
    vk.vkCreatePipelineLayout = f_layout; vk.vkCreateShaderModule = f_shader; vk.vkCreateGraphicsPipelines = f_pipeline; vk.vkCmdBeginRendering = f_begin; vk.vkCmdEndRendering = f_end; vk.vkCmdClearAttachments = f_clear;
    vk.vkCmdClearColorImage = f_clear_colour; vk.vkCmdClearDepthStencilImage = f_clear_depth; vk.vkCmdBindPipeline = f_bind; vk.vkCmdPushConstants = f_push; vk.vkCmdSetViewport = f_viewport;
    vk.vkCmdSetScissor = f_scissor; vk.vkCmdSetStencilWriteMask = f_mask; vk.vkCmdSetStencilReference = f_reference; vk.vkCmdDraw = f_draw;
#ifdef NEW
    vk.vkGetPhysicalDeviceFeatures2 = f_features; vk.vkGetPhysicalDeviceQueueFamilyProperties = f_families;
#endif
    live.pass_clears = run % 4 != 3; live.ds_clear_pass = (int)(run / 3 % 4) - 1; defaults.ds_clear_pass = run % 3;
    vka_rs_q = run % 2 ? PN_TEX_RS_ONE : (uint32_t[]){2, 3, 6, 8}[run / 2 % 4];
    g_refuses = (int[]){0, 9, 0, 3}[run / 4 % 4]; few = run % 3 * 2; g_repeats = run % 5 ? 1 : 40;
    formats(); exec_setup(); make_images(); state();
#ifdef NEW
    if (run == 99) return stencil_again();
#endif
    for (int i = 1; i <= 20000; i++) {
        g_trace = from >= 0 && i > from && i <= from + 1000;
        if (g_trace) fprintf(stderr, "step %d\n", i);
        step();
        if (i % 1000 == 0) printf("%u %d %016llx\n", run, i, (unsigned long long)g_sum);
    }
#ifdef NEW
    if (!g_again) return 1;
#endif
    if (getenv("EVENTS")) for (int i = 0; i < 35; i++) fprintf(stderr, "%d:%u ", i, g_events[i]);
    return 0;
}
