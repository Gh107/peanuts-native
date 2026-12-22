// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What the state, key and dynamic state code cut out of vka_draw.c uses of the replay, small enough to run without one (generate.py)
#define _GNU_SOURCE
#include <math.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan_core.h>
#include "nvn_obj.h"
#include "nvn_progsnap.h"
#include "nvn_vprange.h"
#include "dmsh_abi_vk.h"
#include "pn_engine_config.h"
#include "pn_gpu_hal.h"
#ifdef NEW
#include "pn_vk_backend.h"
#endif
#include "vka_bind.h"
#include "vka_gkey.h"
#include "vka_oqsys.h"

// The check sum of all that is made: 32-bit words
static uint64_t sum = 0xcbf29ce484222325;
static void put(uint32_t w) {
    sum = (sum ^ w) * 0x100000001b3;
    sum ^= sum >> 32;
}
static void put_bytes(const void *p, size_t n) {
    for (uint32_t w; n; n -= n < 4 ? n : 4, p = (const char *)p + 4) {
        w = 0;
        memcpy(&w, p, n < 4 ? n : 4);
        put(w);
    }
}
static void put_float(float f) {   // every NaN the same: which one an operation gives is the machine's
    uint32_t w = 0x7fc00000;
    if (f == f) memcpy(&w, &f, 4);
    put(w);
}

// The log, the configuration and the driver's defaults
static uint64_t said;   // the log lines have a sum of their own: they are in order among themselves, not among the Vulkan calls
static void line(char kind, const char *format, ...) {
    char text[1024];
    va_list a;
    va_start(a, format);
    int n = vsnprintf(text, sizeof text, format, a);
    va_end(a);
    uint64_t calls = sum;
    sum = said;
    put(kind);
    put_bytes(text, (size_t)n);
    said = sum;
    sum = calls;
}
static void put_said(void) {
    put((uint32_t)said);
    put((uint32_t)(said >> 32));
}
#define VLOG(...) line('L', __VA_ARGS__)
#define VRED(...) line('R', __VA_ARGS__)
static int vka_red_repeat(void) { return 3; }
#define VRED_ONCE(...) do { static _Atomic int once_; if (atomic_fetch_add(&once_, 1) < vka_red_repeat()) VRED(__VA_ARGS__); } while (0)
static struct PnLiveControls live;
static struct PnLiveControls *vka_rt_live(void) { return &live; }
#define LIVE(f) atomic_load_explicit(&live.f, memory_order_relaxed)
#define DRAW_LIVE_BOOL(f, def) ((int)LIVE(f))
#define DRAW_LIVE_I32(f, def) ((int)LIVE(f))
#define DRAW_LIVE_U32(f, def) ((uint32_t)LIVE(f))
#define DRAW_DBG(mask) 1
static PnBackendDefaults defaults;
static const PnBackendDefaults *vka_hal_defaults(void) { return &defaults; }
#ifndef NEW   // crates/rt-gpu-hal, crates/rt-rendergraph
uint32_t pn_hal_depth_eq(int32_t dw, int32_t eq_relax, int32_t live_val, const PnBackendDefaults *d) {
    return eq_relax || (!dw && (live_val >= 0 ? live_val != 0 : d->depth_eq_relax)) ? NVN_DEPTH_FUNC_LEQUAL : NVN_DEPTH_FUNC_EQUAL;
}
static int32_t pn_rg_topology_class(int32_t t) { return t == 0 || t == 10 ? t : t == 1 || t == 2 || t == 6 || t == 7 ? 1 : 3; }
#endif
uint32_t pn_rg_bindprog_mask(uint32_t stages, bool prog, bool known, bool has_vs, bool has_mesh);
#ifndef NEW
uint32_t pn_rg_bindprog_mask(uint32_t stages, bool prog, bool known, bool has_vs, bool has_mesh) {
    return stages & ~0x20u & ~(uint32_t)(prog && known && !has_vs && !has_mesh);
}
#endif

// Shaders, programs, pools and guest memory
typedef struct vka_img vka_img;
typedef struct { struct { uint32_t ssbo_align; } h; } vka_shlib;
typedef struct vka_shader { uint64_t key; const dmsh_vk_entry *e; const vka_shlib *lib; uint8_t fcomp[8]; } vka_shader;
typedef struct { vka_shader *sh[VKA_NSTAGE]; unsigned bad; } vka_progsh;
#define VKA_BAD_MISSING (1u << VKA_NSTAGE)
static int g_vattr_clear;
static uint64_t memory_seed;   // what guest memory holds; bit 0: the GPU's view has it, bit 1: the CPU reads it in one piece
static uint32_t memory_word(uint64_t addr) { return (uint32_t)((addr ^ memory_seed) * 0x9e3779b97f4a7c15 >> 40); }
static int vka_cpu_read_gpu(uint64_t addr, uint64_t n, void *out) {
    if (!(memory_seed & 1)) return 0;
    for (uint64_t i = 0; i < n / 4; i++) ((uint32_t *)out)[i] = memory_word(addr + 4 * i);
    return 1;
}
static int plat_mem_read(uint64_t addr, void *out, size_t n) {   // 0 = read
    if (n > 4 && !(memory_seed & 2)) return -1;
    if (n == 4 && (addr >> 2) % 5 == 0) return -1;
    for (size_t i = 0; i < n / 4; i++) ((uint32_t *)out)[i] = memory_word(addr + 4 * i);
    return 0;
}
int nvn_dpool_base_first(const void *pool, int tex, int *first) {
    *first = (uintptr_t)pool & 1 ? 256 : 0;
    return (int)((uintptr_t)pool >> 4) + tex;
}
// ---- draws ----
#define VKA_FS_RETYPE 4
#define VK_COLOR_FORMAT VK_FORMAT_R8G8B8A8_UNORM
static int prog_ps(const prog_t *p, vka_progsh *ps) {   // by the program's serial
    static vka_shader some;
    memset(ps, 0, sizeof *ps);
    if (p->serial % 7 == 0) return 0;
    for (int i = 0; i < VKA_NSTAGE; i++) if (p->serial >> (3 + i) & 1) ps->sh[i] = &some;
    ps->bad = (unsigned)(p->serial >> 12) & 0x1ff;
    return 1;
}
static struct { int fill_lines, depth_clamp, logic_op, dual_src, depth_bias_clamp, fb_loop; } V;
static uint32_t modules;   // the pixel shader's, by variant
static int module_shader;
static const dmsh_vk_module *vka_shlib_module(const vka_shlib *l, const dmsh_vk_entry *e, int variant) {
    static const dmsh_vk_module m;
    put(0x4d000000u + (uint32_t)variant);
    return variant != DMSH_VK_MOD_DUAL && (modules >> variant & 1) ? &m : NULL;
}
static int vka_shader_has_dual(vka_shader *s) { return modules >> DMSH_VK_MOD_DUAL & 1; }
static int vka_shader_fout_retyped(vka_shader *s, uint32_t uint, uint32_t sint) {
    put(uint);
    put(sint);
    return modules >> VKA_FS_RETYPE & 1;
}
static vka_shader *g_fs_sub;
static int vka_shader_tex_range(const vka_shader *s) { return -1; }
static uint32_t g_claim_words, g_draw_caps, g_rtl_d;
static int g_rtl_pass = 1, g_dyn_filter;
static int rtl_room(void) { return 1; }
static int origin_ll, queue_origin_ll, depth_zero, query_begins;
static int vka_origin_ll(void) { return origin_ll; }
static int vka_queue_origin_ll(void) { return queue_origin_ll; }
static int vka_depth_zero(void) { return depth_zero; }
static int vka_oq_will_begin(void) { return query_begins; }
static uint32_t notes;
static void vka_oq_sysmem_note(void) { notes++; }
static void rs_sc(const p_scissor *sc, int rsc, int64_t *x0, int64_t *y0, int64_t *x1, int64_t *y1) {   // (a factor of 2)
    *x0 = sc->x < 0 ? 0 : sc->x, *y0 = sc->y < 0 ? 0 : sc->y, *x1 = (int64_t)sc->x + sc->w, *y1 = (int64_t)sc->y + sc->h;
    if (rsc) *x0 *= 2, *y0 *= 2, *x1 *= 2, *y1 *= 2;
}
// A mod library's hook
static void (*vka_vertex_hook)(uint64_t, uint64_t, uint32_t, uint64_t, int, int32_t, int32_t, int32_t, float, float);
static struct { int on; float fx, fy, kx, ky; } vka_vp_adjust;
// arm64 converts a float that is no int64_t to the nearest one, and a NaN to 0; in C on x86_64 it is any value
static int64_t nearest(float f) { return f != f ? 0 : f >= 0x1p63f ? INT64_MAX : f < -0x1p63f ? INT64_MIN : (int64_t)f; }
#define floorf(f) nearest(floorf(f))
#define ceilf(f) nearest(ceilf(f))

// Vulkan: each call is its number and its arguments
static VkCommandBuffer g_cb;
#define CALL1(name, type) static void name(VkCommandBuffer cb, type a) { put(__LINE__); put((uint32_t)a); }
#define CALL2(name) static void name(VkCommandBuffer cb, VkStencilFaceFlags f, uint32_t a) { put(__LINE__); put(f); put(a); }
#line 1
static void set_viewport(VkCommandBuffer cb, uint32_t first, uint32_t n, const VkViewport *v) { put(__LINE__); for (int i = 0; i < 6; i++) put_float((&v->x)[i]); }
static void set_scissor(VkCommandBuffer cb, uint32_t first, uint32_t n, const VkRect2D *r) { put(__LINE__); put_bytes(r, sizeof *r); }
CALL1(set_cull, VkCullModeFlags)
CALL1(set_front, VkFrontFace)
CALL1(set_topology, VkPrimitiveTopology)
CALL1(set_depth_test, VkBool32)
CALL1(set_depth_write, VkBool32)
CALL1(set_depth_op, VkCompareOp)
CALL1(set_depth_bounds, VkBool32)
CALL1(set_stencil_test, VkBool32)
static void set_stencil_op(VkCommandBuffer cb, VkStencilFaceFlags f, VkStencilOp a, VkStencilOp b, VkStencilOp c, VkCompareOp d) { put(__LINE__); put(f); put(a); put(b); put(c); put(d); }
CALL2(set_stencil_compare)
CALL2(set_stencil_write)
CALL2(set_stencil_reference)
CALL1(set_bias_test, VkBool32)
static void set_bias(VkCommandBuffer cb, float a, float b, float c) { put(__LINE__); put_float(a); put_float(b); put_float(c); }
CALL1(set_discard, VkBool32)
static void set_blend(VkCommandBuffer cb, const float c[4]) { put(__LINE__); for (int i = 0; i < 4; i++) put_float(c[i]); }
static void set_line_width(VkCommandBuffer cb, float w) { put(__LINE__); put_float(w); }
CALL1(set_restart, VkBool32)
CALL1(set_feedback, VkImageAspectFlags)
static const struct {
    PFN_vkCmdSetViewport vkCmdSetViewport;
    PFN_vkCmdSetScissor vkCmdSetScissor;
    PFN_vkCmdSetCullMode vkCmdSetCullMode;
    PFN_vkCmdSetFrontFace vkCmdSetFrontFace;
    PFN_vkCmdSetPrimitiveTopology vkCmdSetPrimitiveTopology;
    PFN_vkCmdSetDepthTestEnable vkCmdSetDepthTestEnable;
    PFN_vkCmdSetDepthWriteEnable vkCmdSetDepthWriteEnable;
    PFN_vkCmdSetDepthCompareOp vkCmdSetDepthCompareOp;
    PFN_vkCmdSetDepthBoundsTestEnable vkCmdSetDepthBoundsTestEnable;
    PFN_vkCmdSetStencilTestEnable vkCmdSetStencilTestEnable;
    PFN_vkCmdSetStencilOp vkCmdSetStencilOp;
    PFN_vkCmdSetStencilCompareMask vkCmdSetStencilCompareMask;
    PFN_vkCmdSetStencilWriteMask vkCmdSetStencilWriteMask;
    PFN_vkCmdSetStencilReference vkCmdSetStencilReference;
    PFN_vkCmdSetDepthBiasEnable vkCmdSetDepthBiasEnable;
    PFN_vkCmdSetDepthBias vkCmdSetDepthBias;
    PFN_vkCmdSetRasterizerDiscardEnable vkCmdSetRasterizerDiscardEnable;
    PFN_vkCmdSetBlendConstants vkCmdSetBlendConstants;
    PFN_vkCmdSetLineWidth vkCmdSetLineWidth;
    PFN_vkCmdSetPrimitiveRestartEnable vkCmdSetPrimitiveRestartEnable;
    PFN_vkCmdSetAttachmentFeedbackLoopEnableEXT vkCmdSetAttachmentFeedbackLoopEnableEXT;
} vk = {
    set_viewport, set_scissor, set_cull, set_front, set_topology, set_depth_test, set_depth_write, set_depth_op, set_depth_bounds, set_stencil_test, set_stencil_op,
    set_stencil_compare, set_stencil_write, set_stencil_reference, set_bias_test, set_bias, set_discard, set_blend, set_line_width, set_restart, set_feedback,
};
static void sum_key(const vka_gkey *k) { put_bytes(k, offsetof(vka_gkey, vin_static)); }
