// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Clears, copies, DrawTexture, DLSS, render conditions and the look ahead for mesh draws on a replay and a GPU of their own making; generate.py puts the code of vka_exec.c in, the one before the move to Rust or today's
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
#include <sys/mman.h>
#include <time.h>
#define VK_NO_PROTOTYPES
#include "vka.h"
#include "vka_hal.h"
#ifndef NEW
#include "vka_present_rot.h"
#include "vka_mclear_spv.h"
#include "vka_depthcopy_spv.h"
#endif
#include "pn_engine_config.h"
#include "pn_gpu_hal.h"
#include "pn_rendergraph.h"
#include "vka_rcgpu.h"
#ifndef NEW
#include "vka_cmdhandle.h"
#else
#define vka_cmd_bad(p) pn_vkb_cmd_bad(p, dm_guest_unmapped)
#endif
#ifdef NEW
#define pn_bcn_decode_pitched vka_bcn_fallback_decode   // the stand-in below, by the name BASE calls
#endif

// ---------- the check sum
static uint64_t g_sum = 0xcbf29ce484222325ull;
static unsigned g_events[96];
static void hash(uint64_t v) { g_sum = (g_sum ^ v) * 0x100000001b3ull; g_sum ^= g_sum >> 29; }
static void hash_words(const void *p, size_t bytes) { for (size_t i = 0; i < bytes / 4; i++) hash(((const uint32_t *)p)[i]); }
static int g_trace, g_last;
static void event(int kind) { g_last = kind; hash(0xe0000 + kind); g_events[kind]++; }
#define EVENT(kind, name) (event(kind), g_trace ? (void)fprintf(stderr, "  %s %016llx\n", name, (unsigned long long)g_sum) : (void)0)
static void a_line(const char *f, ...) {
    char b[900]; va_list a; va_start(a, f); int n = vsnprintf(b, sizeof b, f, a); va_end(a);
    event(0); for (int i = 0; i < n; i++) hash((uint8_t)b[i]);
    if (g_trace) fprintf(stderr, "  %s\n", b);
}
#undef LOG
#define LOG(...) a_line(__VA_ARGS__)
static uint64_t g_seed;
static uint32_t rnd(uint32_t n) { g_seed ^= g_seed << 13; g_seed ^= g_seed >> 7; g_seed ^= g_seed << 17; return (uint32_t)(g_seed >> 33) % n; }

// ---------- the replay around the clears
// @SWITCHES@
// @LOG_FROM@
// @CONDITION@
#ifdef NEW
#define rc_skip rc.skip
#define rcg_on_gpu rc.gpu
#else
#define rcg_on_gpu rcg.on
#endif
static struct { p_set_rt rt; int has_rt; p_scissor sc; int has_sc;
#ifdef NEW
    PnVkbCondition rc;
#else
    int rc_skip; rcg_q rcg;
#endif
    vka_dstate d; int64_t copy_stride, copy_img_stride; } S;
static VkCommandBuffer g_cb;
static uint64_t g_frame, g_stat_ops, g_n_pclear, g_n_ub;
static int g_rcl;
uint32_t vka_rs_q; vka_rs_stat vka_rs_st;
#ifdef NEW
extern _Atomic int vka_rb_track;
#define vka_rb_color_take() pn_vkb_rb_take_color()
#else
_Atomic int vka_rb_track; _Thread_local uint8_t vka_rb_color;
#define vka_rb_color_take() ({ uint8_t c_ = vka_rb_color; vka_rb_color = 0; c_; })
#endif
vka_dev V; vka_fns vk;
static PnLiveControls live;
static PnBackendDefaults defaults;
static PnEngineConfig config;
struct PnLiveControls *vka_rt_live(void) { return &live; }
const struct PnEngineConfig *vka_rt_cfg(void) { return &config; }
const PnBackendDefaults *__wrap_vka_hal_defaults(void) { return &defaults; }
vka_backend_class_t __wrap_vka_hal_backend(void) { return VKA_BACKEND_TURNIP; }
static int g_repeats;
int vka_rt_red_repeat(void) { return g_repeats; }

// What the next calls answer; set for each step
static struct { int lose_at_prepare, lose_at_end, takes, scale, no_view, view_gone; int known, readable, no_scratch, no_bytes, plain, unscaled, gone, waits, decodes, mirrors, open, up, whole, no_set, no_source, upscaler; } next;
static int clearing;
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
void vka_tex_own(vka_img *im, VkCommandBuffer cb) { EVENT(6, "own"); hash((uintptr_t)cb); hash(im->serial); if (rnd(4)) im->m.z = 0; }
VkImageView vka_view(vka_img *im, VkFormat fmt, VkImageViewType type, VkImageAspectFlags asp, uint32_t lv, uint32_t nlv, uint32_t l0, uint32_t nl, const VkComponentMapping *swz) {
    EVENT(7, "view"); hash(im->serial); hash(fmt); hash(type); hash(asp); hash(lv); hash(nlv); hash(l0); hash(nl); hash(swz != NULL);
    if (next.no_view && !--next.no_view) { next.view_gone = clearing; return VK_NULL_HANDLE; }
    return (VkImageView)(uintptr_t)(0x10000 + im->serial * 64 + l0);
}
void vka_img_written_at(vka_img *im, int level, const char *file, int at) { EVENT(8, "written"); hash(im->serial); hash(level); hash(vka_rb_color_take()); }
// (the statistics count the operations before a barrier to it)
void vka_barrier_at(VkCommandBuffer cb, const char *file, int at) { EVENT(9, "barrier"); hash((uintptr_t)cb); hash(g_stat_ops); }
void vka_barrier_stages_at(VkCommandBuffer cb, VkPipelineStageFlags s, VkAccessFlags sa, VkPipelineStageFlags d, VkAccessFlags da, const char *file, int at) {
    EVENT(10, "barrier from"); hash((uintptr_t)cb); hash(g_stat_ops); hash(s); hash(sa); hash(d); hash(da);
}
#undef vka_gbar_try_clear_only   // (in today's vka.h both are the Rust's)
#undef vka_gbar_clear_end
void vka_gbar_try_clear_only(VkCommandBuffer cb, const vka_img *im) { EVENT(11, "clear only"); hash((uintptr_t)cb); hash(im->serial); }
void vka_gbar_clear_end(VkCommandBuffer cb, VkPipelineStageFlags s, VkAccessFlags sa, VkPipelineStageFlags d, VkAccessFlags da, const vka_img *im) {
    EVENT(12, "clear end"); hash((uintptr_t)cb); hash(g_stat_ops); hash(s); hash(sa); hash(d); hash(da); hash(im->serial);
}
// (a clear's draw whose layer had no view: the old code left the draws' state as it was, although it had bound a pipeline for the layers before; today's code sets it again)
static int g_again;
void vka_dyn_invalidate(void) { if (next.view_gone) { g_again++; return; } EVENT(13, "state again"); }

// ---------- guest memory: segments, each somewhere in a buffer or nowhere, over bytes that say their address
enum { SEGMENTS = 24, SEGMENT = 0x20000, GUEST = 0x40000000 };
static struct { int placed; uint32_t len; uint64_t buffer, at; } segments[SEGMENTS];
static void make_memory(void) {
    for (int i = 0; i < SEGMENTS; i++) segments[i] = (typeof(segments[0])){rnd(6) != 0, rnd(5) ? SEGMENT : 4 * (1 + rnd(SEGMENT / 4 - 1)), 0x900 + rnd(4), rnd(3) ? 256 * rnd(4000) : rnd(100000)};
}
uint64_t vka_gpu_addr_run(uint64_t addr, uint64_t len, VkBuffer *b, VkDeviceSize *o) {
    uint64_t i = (addr - GUEST) / SEGMENT, at = (addr - GUEST) % SEGMENT;
    if (addr < GUEST || i >= SEGMENTS || !segments[i].placed || at >= segments[i].len) return 0;
    *b = (VkBuffer)(uintptr_t)segments[i].buffer; *o = segments[i].at + at;
    return len < segments[i].len - at ? len : segments[i].len - at;
}
static void guest_bytes(uint64_t addr, uint64_t n, uint8_t *out) { for (uint64_t i = 0; i < n; i++) out[i] = (uint8_t)((addr + i) * 0x9e3779b1u >> 13); }
static void hash_bytes(const uint8_t *p, uint64_t n) { uint64_t h = n; for (uint64_t i = 0; i < n; i += i < 2048 || n - i <= 2048 ? 1 : n - i < 2048 + 251 ? n - i - 2048 : 251) h = (h ^ p[i]) * 0x100000001b3ull; hash(h); }   // (of a long one both ends and some between)
static struct { uint8_t *p; uint64_t n, off; } scratch[8]; static int n_scratch; static uint64_t scratch_at;
// The mesh-only corpus never asks for the quad index buffer.
int vka_static(VkDeviceSize n, VkDeviceSize align, vka_span *out) { abort(); }
int vka_scratch(VkDeviceSize n, VkDeviceSize align, vka_span *out) {
    EVENT(40, "scratch"); hash(n); hash(align);
    if (next.no_scratch && !--next.no_scratch) return 0;
    if (n > 16 << 20) return 0;
    if (n_scratch == 8) abort();
    scratch_at = (scratch_at + align - 1) / align * align;
    uint8_t *p = malloc(n); memset(p, 0xaa, n);   // (exactly as many: what goes past them is an error)
    scratch[n_scratch++] = (typeof(scratch[0])){p, n, scratch_at};
    *out = (vka_span){(VkBuffer)(uintptr_t)0x800, next.no_bytes ? NULL : p, scratch_at}; scratch_at += n;
    return 1;
}
static void drop_scratch(void) { while (n_scratch) free(scratch[--n_scratch].p); if (scratch_at > 1u << 30) scratch_at = 0; }
static void hash_buffer(uint64_t b, uint64_t at, uint64_t n) {   // what the CPU wrote where a command reads
    hash(b); hash(at); hash(n);
    if (b != 0x800) return;
    for (int i = 0; i < n_scratch; i++) if (at >= scratch[i].off && at < scratch[i].off + scratch[i].n) {
        uint64_t left = scratch[i].off + scratch[i].n - at;
        hash(n > left); hash_bytes(scratch[i].p + (at - scratch[i].off), n < left ? n : left); return;
    }
    hash(0xbad);
}
void vka_tex_gw_copy(uint64_t s, uint64_t d, uint64_t n) { EVENT(41, "gpu copies"); hash(s); hash(d); hash(n); }
void vka_tex_gw_fill(uint64_t d, uint64_t n, uint32_t v) { EVENT(42, "gpu fills"); hash(d); hash(n); hash(v); }
void vka_tex_gw_update(uint64_t d, uint64_t n, const void *p) { EVENT(43, "gpu updates"); hash(d); hash_bytes(p, n); }
void vka_tex_gw_opaque(uint64_t d, uint64_t n) { EVENT(44, "gpu writes"); hash(d); hash(n); }
int vka_tex_gw_read(uint64_t a, uint64_t n, void *out) { EVENT(45, "read as the gpu"); hash(a); hash(n); if (next.known) guest_bytes(a, n, out); return next.known; }
int vka_cpu_read_gpu(uint64_t a, uint64_t n, void *out) { EVENT(46, "read now"); hash(a); hash(n); if (next.readable) guest_bytes(a, n, out); return next.readable; }
void vka_shadow_note_read(uint64_t a, uint64_t n) { EVENT(47, "shadow reads"); hash(a); hash(n); }
void vka_shadow_note_write(uint64_t a, uint64_t n) { EVENT(48, "shadow writes"); hash(a); hash(n); }
static vka_img *image_again(const tex_t *t, VkCommandBuffer cb) { return next.gone && !--next.gone ? NULL : vka_tex_get(t, cb); }
vka_img *vka_tex_get_no_astc(const tex_t *t, VkCommandBuffer cb) { hash(1); return image_again(t, cb); }
vka_img *vka_tex_get_src(const tex_t *t, VkCommandBuffer cb) { hash(2); return image_again(t, cb); }
int vka_tex_demote_astc(vka_img *im, VkCommandBuffer cb, const char *why) {
    EVENT(49, "make plain"); hash((uintptr_t)cb); hash(im->serial); hash_bytes((const uint8_t *)why, strlen(why));
    if (next.plain == 1) im->astc_transcode = 0; if (next.plain == 3) im->astc_transcode = 0, im->inited = 0;
    return next.plain != 0;
}
int vka_tex_rs_down(vka_img *im, VkCommandBuffer cb, int why) { EVENT(50, "unscale"); hash((uintptr_t)cb); hash(im->serial); hash(why); if (next.unscaled) im->rsc = 0; return next.unscaled; }
void vka_tex_soft_copy(vka_img *im, int level, VkCommandBuffer cb) { EVENT(51, "complete"); hash((uintptr_t)cb); hash(im->serial); hash(level); }
int vka_tex_b2t_mirror(VkCommandBuffer cb, const vka_img *im, const tex_t *t, unsigned level, unsigned layer, const NVNcopyRegion *r, VkBuffer b, VkDeviceSize o, size_t row, size_t span) {
    EVENT(52, "mirror"); hash((uintptr_t)cb); hash(im->serial); hash(level); hash(layer); hash_words(r, sizeof *r); hash((uintptr_t)b); hash(o); hash(row); hash(span);
    return next.mirrors-- > 0;
}
int vka_bcn_is_nvn(int f) { return pn_bcn_is_nvn_format(f) ? 1 : 0; }
int vka_bcn_fallback_decode(int nf, uint32_t w, uint32_t h, uint32_t d, const uint8_t *src, size_t srow, uint8_t *dst, size_t drow) {
    EVENT(53, "decode"); hash(nf); hash(w); hash(h); hash(d); hash(srow); hash(drow);
    hash_bytes(src, srow * ((h + 3) / 4)); memset(dst, (int)(w + h), drow * h);
    return next.decodes-- > 0;
}
int vka_rp_is_open(void) { EVENT(54, "pass open"); return next.open; }
int vka_pass_keep(void) { return 0; }
int vka_rp_open_for(const p_set_rt *rt, int has_rt) { (void)rt; (void)has_rt; return 0; }
void vka_ub_flush(void) { EVENT(55, "flush updates"); }
int vka_rp_flush_wait(void) { EVENT(56, "submit and wait"); if (next.waits) g_cb = (VkCommandBuffer)(uintptr_t)(0x200 + rnd(3)); return next.waits; }
int vka_tex_rs_up(vka_img *im, VkCommandBuffer cb) { EVENT(57, "scale"); hash((uintptr_t)cb); hash(im->serial); if (next.up > 0) im->rsc = 1; return next.up; }
int vka_tex_mirror_mip(const p_copy_t2t *c, vka_img *s, vka_img *d) {
    EVENT(58, "mirror copy"); hash(s->serial); hash(d->serial); hash(c->src - textures); hash(c->dst - textures); hash_words(&c->sr, sizeof c->sr); hash_words(&c->dr, sizeof c->dr); hash(c->flags);
    hash(c->has_sv); hash_words(&c->sv, sizeof c->sv); hash(c->has_dv); hash_words(&c->dv, sizeof c->dv);
    return next.whole;
}
VkDescriptorSet vka_aux_desc_alloc(VkDescriptorSetLayout l) { static uint64_t n; EVENT(59, "descriptor set"); hash((uintptr_t)l); return next.no_set && !--next.no_set ? VK_NULL_HANDLE : (VkDescriptorSet)(uintptr_t)(0x600000 + ++n); }
static struct { vka_draw_source s; VkImageView v; } source;   // what DrawTexture's handle names now
VkImageView vka_tex_draw_source(int id, int sid, VkCommandBuffer cb, vka_draw_source *out) {
    EVENT(76, "source"); hash((uintptr_t)cb); hash(id); hash(sid);
    if (next.no_source) return VK_NULL_HANDLE;
    *out = source.s; return source.v;
}
VkImageView vka_tex_draw_target(vka_img *im, VkFormat f, uint32_t lv, uint32_t layer) {
    EVENT(77, "target"); hash(im->serial); hash(f); hash(lv); hash(layer);
    return next.no_view && !--next.no_view ? VK_NULL_HANDLE : (VkImageView)(uintptr_t)(0x20000 + im->serial * 64 + layer);
}
// @SUBMISSIONS@
#ifdef NEW
static int64_t g_rcg_cur = -1;
static int g_sub_inst_coal;
#endif
static void hash_texture(const tex_t *t) { hash(t ? t - textures : -1); }
static void hash_image(const vka_img *im) { hash(im ? im->serial : 0); }
static int upscaler_does(void) { return next.upscaler && !--next.upscaler; }   // the first that is asked, or a later one, or none
// diag/host/fsr3.rs Evaluation has the same
_Static_assert(sizeof(p_dlss_t2t) == 144 && offsetof(p_dlss_t2t, depth) == 104 && offsetof(p_dlss_t2t, motion) == 112 && offsetof(p_dlss_t2t, jitter) == 120, "p_dlss_t2t");
_Static_assert(offsetof(p_dlss_t2t, mv) == 128 && offsetof(p_dlss_t2t, reset) == 136, "p_dlss_t2t");
int vka_dlss_fsr3(VkCommandBuffer cb, vka_img *s, VkFormat f, vka_img *d, int enc, vka_img *z, vka_img *m, const p_dlss_t2t *o) {
    EVENT(80, "FSR 3"); hash((uintptr_t)cb); hash_image(s); hash(f); hash_image(d); hash(enc); hash_image(z); hash_image(m); hash_texture(o->c.src); hash_texture(o->c.dst); hash_texture(o->depth); hash_texture(o->motion);
    hash_words(&o->c.sv, sizeof o->c.sv); hash_words(&o->c.dv, sizeof o->c.dv); hash(o->c.has_sv); hash(o->c.has_dv); hash_words(&o->c.sr, sizeof o->c.sr); hash_words(&o->c.dr, sizeof o->c.dr); hash(o->c.flags);
    hash_words(o->jitter, 8); hash_words(o->mv, 8); hash(o->reset);
    return upscaler_does();
}
static const p_dlss *evaluated;
int vka_dlss_run(VkCommandBuffer cb, const p_dlss *o, int mode, vka_img *s, uint32_t sl, VkFormat f, int sx, int sy, int iw, int ih, vka_img *d, uint32_t dl, int enc, int dx, int dy, int ow, int oh) {
    EVENT(81, "upscale"); hash((uintptr_t)cb); hash(o == evaluated); hash(mode); hash_image(s); hash(sl); hash(f); hash(sx); hash(sy); hash(iw); hash(ih); hash_image(d); hash(dl); hash(enc); hash(dx); hash(dy); hash(ow); hash(oh);
    return upscaler_does();
}
int vka_dlss_scale(VkCommandBuffer cb, VkImageView v, int sx, int sy, int iw, int ih, uint32_t w, uint32_t h, vka_img *d, uint32_t dl, int dx, int dy, int ow, int oh, int enc) {
    EVENT(82, "encoding scale"); hash((uintptr_t)cb); hash((uintptr_t)v); hash(sx); hash(sy); hash(iw); hash(ih); hash(w); hash(h); hash_image(d); hash(dl); hash(dx); hash(dy); hash(ow); hash(oh); hash(enc);
    return upscaler_does();
}
void vka_rcg_begin(void) { EVENT(78, "condition"); hash(1); hash(g_rcg_cur); }
void vka_rcg_close(void) { EVENT(78, "condition"); hash(0); }
#ifndef NEW   // the counter was Rust before the draws were
bool pn_vkb_oq_counting(void); void pn_vkb_oq_draw(void *cb); void pn_vkb_oq_pass_end(void *cb); void pn_vkb_oq_reset(void *cb);
#define g_oq_count pn_vkb_oq_counting()
#define vka_oq_draw() pn_vkb_oq_draw(g_cb)
#define vka_oq_pass_end() pn_vkb_oq_pass_end(g_cb)
#endif
void vka_img_written_rect_at(vka_img *im, int cl, uint32_t lv, uint32_t l0, uint32_t nl, uint32_t x, uint32_t y, uint32_t w, uint32_t h, const char *file, int at) {
    EVENT(60, "written part"); hash(im->serial); hash(cl); hash(lv); hash(l0); hash(nl); hash(x); hash(y); hash(w); hash(h);
}
void vka_img_barrier(VkCommandBuffer cb, VkImage i, VkImageAspectFlags a, VkImageLayout from, VkImageLayout to) { EVENT(61, "lay out"); hash((uintptr_t)cb); hash((uintptr_t)i); hash(a); hash(from); hash(to); }
// (the old code asked for the memory of an image that could not be made, too)
uint32_t vka_mem_type(uint32_t bits, VkMemoryPropertyFlags want, VkMemoryPropertyFlags avoid) { if (!bits) return ~0u; EVENT(62, "memory type"); hash(bits); hash(want); hash(avoid); return bits & 1 ? 3 : ~0u; }
static int many;   // depth formats, made up: more pipelines than are kept; or indirect records: more than are copied
static void mdx_write(void) {}
void vka_rw_pre(VkCommandBuffer cb) {}
void vka_rw_point(VkCommandBuffer cb, char what, uint64_t a, uint64_t b, uint64_t c) {}
void vka_ub_trk_mark_all(void) {}
int vka_rp_ub_defer(uint64_t d, uint64_t n, const void *p) { return 0; }
static int deciding;
void vka_disp_settle(VkCommandBuffer cb) { if (!deciding) return; EVENT(87, "settle dispatches"); hash((uintptr_t)cb); }
uint32_t g_diag;   // (off: what a predicate's pass reads, and whether a copy's reads overlap a write is asked for diagnosis only, and is not compared)

// ---------- the GPU
static uint64_t g_made; static int g_refuses, g_layout_bytes, g_no_shader;   // g_refuses: one of so many creations fails, 0 none
static VkResult refused(void) { return g_refuses && !rnd(g_refuses) ? -(int)(1 + rnd(3)) : 0; }
static VkResult f_layout(VkDevice d, const VkPipelineLayoutCreateInfo *i, const VkAllocationCallbacks *a, VkPipelineLayout *out) {
    EVENT(20, "layout"); hash((uintptr_t)d); hash(i->sType); hash(i->flags); hash(i->setLayoutCount); hash(i->pushConstantRangeCount);
    if (i->setLayoutCount) hash((uintptr_t)*i->pSetLayouts);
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
static void f_copy(VkCommandBuffer cb, VkBuffer s, VkBuffer d, uint32_t n, const VkBufferCopy *c) { EVENT(35, "copy buffer"); hash((uintptr_t)cb); hash(n); hash_buffer((uintptr_t)s, c->srcOffset, c->size); hash((uintptr_t)d); hash(c->dstOffset); }
static void f_fill(VkCommandBuffer cb, VkBuffer b, VkDeviceSize o, VkDeviceSize n, uint32_t v) { EVENT(36, "fill buffer"); hash((uintptr_t)cb); hash((uintptr_t)b); hash(o); hash(n); hash(v); }
static void hash_regions(const VkBufferImageCopy *r, uint32_t n) { for (uint32_t i = 0; i < n; i++) { hash(r[i].bufferOffset); hash_words(&r[i].bufferRowLength, sizeof *r - 8); } }
static void f_into_image(VkCommandBuffer cb, VkBuffer b, VkImage i, VkImageLayout l, uint32_t n, const VkBufferImageCopy *r) {
    EVENT(37, "buffer to image"); hash((uintptr_t)cb); hash((uintptr_t)i); hash(l); hash(n); hash_regions(r, n); hash_buffer((uintptr_t)b, r->bufferOffset, 1 << 20);
}
static void f_from_image(VkCommandBuffer cb, VkImage i, VkImageLayout l, VkBuffer b, uint32_t n, const VkBufferImageCopy *r) { EVENT(38, "image to buffer"); hash((uintptr_t)cb); hash((uintptr_t)i); hash(l); hash((uintptr_t)b); hash(n); hash_regions(r, n); }
static void hash_layers(const VkImageSubresourceLayers *l) { hash_words(l, sizeof *l); }
static void f_copy_image(VkCommandBuffer cb, VkImage s, VkImageLayout sl, VkImage d, VkImageLayout dl, uint32_t n, const VkImageCopy *r) { EVENT(63, "copy image"); hash((uintptr_t)cb); hash((uintptr_t)s); hash(sl); hash((uintptr_t)d); hash(dl); hash(n); hash_words(r, sizeof *r); }
static void f_blit(VkCommandBuffer cb, VkImage s, VkImageLayout sl, VkImage d, VkImageLayout dl, uint32_t n, const VkImageBlit *r, VkFilter f) { EVENT(64, "blit"); hash((uintptr_t)cb); hash((uintptr_t)s); hash(sl); hash((uintptr_t)d); hash(dl); hash(n); hash_words(r, sizeof *r); hash(f); }
static void f_resolve(VkCommandBuffer cb, VkImage s, VkImageLayout sl, VkImage d, VkImageLayout dl, uint32_t n, const VkImageResolve *r) { EVENT(65, "resolve"); hash((uintptr_t)cb); hash((uintptr_t)s); hash(sl); hash((uintptr_t)d); hash(dl); hash(n); hash_words(r, sizeof *r); }
static VkResult f_image(VkDevice d, const VkImageCreateInfo *i, const VkAllocationCallbacks *a, VkImage *out) {
    EVENT(66, "image made"); hash(i->sType); hash(i->pNext != NULL); hash_words(&i->flags, 7 * 4); hash(i->mipLevels); hash(i->arrayLayers); hash(i->samples); hash(i->tiling); hash(i->usage); hash(i->sharingMode); hash(i->queueFamilyIndexCount); hash(i->initialLayout);
    VkResult r = refused(); if (!r) *out = (VkImage)(uintptr_t)(0x900000 + ++g_made); return r;
}
static void f_needs(VkDevice d, VkImage i, VkMemoryRequirements *o) { EVENT(67, "needs"); hash((uintptr_t)i); *o = (VkMemoryRequirements){1000 + 4096 * (uint64_t)rnd(3000), 256, g_refuses && !rnd(9) ? 6 : 7}; }
static VkResult f_allocate(VkDevice d, const VkMemoryAllocateInfo *i, const VkAllocationCallbacks *a, VkDeviceMemory *out) { EVENT(68, "memory"); hash(i->sType); hash(i->pNext != NULL); hash(i->allocationSize); hash(i->memoryTypeIndex); VkResult r = refused(); if (!r) *out = (VkDeviceMemory)(uintptr_t)++g_made; return r; }
static VkResult f_bind_memory(VkDevice d, VkImage i, VkDeviceMemory m, VkDeviceSize o) { EVENT(69, "bind memory"); hash((uintptr_t)i); hash((uintptr_t)m); hash(o); return refused(); }
static void f_drop_image(VkDevice d, VkImage i, const VkAllocationCallbacks *a) { EVENT(70, "image gone"); hash((uintptr_t)i); }
static void f_drop_memory(VkDevice d, VkDeviceMemory m, const VkAllocationCallbacks *a) { EVENT(71, "memory gone"); hash((uintptr_t)m); }
static uint32_t g_formats;   // which formats a blit cannot write, or a filter not read
static void f_formats(VkPhysicalDevice p, VkFormat f, VkFormatProperties *o) {
    uint32_t h = ((uint32_t)f + 1) * g_formats * 0x9e3779b1u >> 20;
    *o = (VkFormatProperties){~0u, ~0u & ~(h % 3 == 1 ? VK_FORMAT_FEATURE_BLIT_DST_BIT : 0) & ~(h % 5 == 1 ? VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT : 0), ~0u};
}

static VkResult f_set_layout(VkDevice d, const VkDescriptorSetLayoutCreateInfo *i, const VkAllocationCallbacks *a, VkDescriptorSetLayout *out) {
    EVENT(72, "set layout"); hash((uintptr_t)d); hash(i->sType); hash(i->pNext != NULL); hash(i->flags); hash(i->bindingCount); hash_words(i->pBindings, 16); hash(i->pBindings->pImmutableSamplers != NULL);
    VkResult r = refused(); if (!r) *out = (VkDescriptorSetLayout)(uintptr_t)++g_made; return r;
}
static void f_drop_set_layout(VkDevice d, VkDescriptorSetLayout l, const VkAllocationCallbacks *a) { EVENT(73, "set layout gone"); hash((uintptr_t)l); }
static void f_drop_layout(VkDevice d, VkPipelineLayout l, const VkAllocationCallbacks *a) { EVENT(73, "layout gone"); hash((uintptr_t)l); }
static VkResult f_sampler(VkDevice d, const VkSamplerCreateInfo *i, const VkAllocationCallbacks *a, VkSampler *out) {
    EVENT(74, "sampler"); hash((uintptr_t)d); hash(i->sType); hash(i->pNext != NULL); FROM(i, VkSamplerCreateInfo, flags, unnormalizedCoordinates); hash(i->unnormalizedCoordinates);
    VkResult r = refused(); if (!r) *out = (VkSampler)(uintptr_t)++g_made; return r;
}
static void hash_write(uint32_t n, const VkWriteDescriptorSet *w) {
    hash(n); hash(w->sType); hash(w->pNext != NULL); hash((uintptr_t)w->dstSet); hash(w->dstBinding); hash(w->dstArrayElement); hash(w->descriptorCount); hash(w->descriptorType);
    hash((uintptr_t)w->pImageInfo->sampler); hash((uintptr_t)w->pImageInfo->imageView); hash(w->pImageInfo->imageLayout);
}
static void f_update_sets(VkDevice d, uint32_t n, const VkWriteDescriptorSet *w, uint32_t nc, const VkCopyDescriptorSet *c) { EVENT(75, "update set"); hash((uintptr_t)d); hash_write(n, w); hash(nc); hash(c != NULL); }
static void f_push_sets(VkCommandBuffer cb, VkPipelineBindPoint p, VkPipelineLayout l, uint32_t first, uint32_t n, const VkWriteDescriptorSet *w) { EVENT(75, "push set"); hash((uintptr_t)cb); hash(p); hash((uintptr_t)l); hash(first); hash_write(n, w); }
static void f_bind_sets(VkCommandBuffer cb, VkPipelineBindPoint p, VkPipelineLayout l, uint32_t first, uint32_t n, const VkDescriptorSet *s, uint32_t nd, const uint32_t *o) {
    EVENT(75, "bind set"); hash((uintptr_t)cb); hash(p); hash((uintptr_t)l); hash(first); hash(n); hash((uintptr_t)*s); hash(nd); hash(o != NULL);
}
static VkResult f_query_pool(VkDevice d, const VkQueryPoolCreateInfo *i, const VkAllocationCallbacks *a, VkQueryPool *out) { EVENT(79, "query pool"); hash(i->queryCount); *out = (VkQueryPool)(uintptr_t)0x700; return 0; }
static void f_reset_queries(VkDevice d, VkQueryPool q, uint32_t first, uint32_t n) { EVENT(79, "reset queries"); hash(first); hash(n); }
static VkResult f_results(VkDevice d, VkQueryPool q, uint32_t first, uint32_t n, size_t s, void *p, VkDeviceSize st, VkQueryResultFlags f) { abort(); }
static void f_begin_query(VkCommandBuffer cb, VkQueryPool q, uint32_t i, VkQueryControlFlags f) { EVENT(79, "begin query"); hash((uintptr_t)cb); hash((uintptr_t)q); hash(i); hash(f); }
static void f_end_query(VkCommandBuffer cb, VkQueryPool q, uint32_t i) { EVENT(79, "end query"); hash((uintptr_t)cb); hash((uintptr_t)q); hash(i); }
static PFN_vkVoidFunction f_proc_addr(VkDevice d, const char *name) {
    return !strcmp(name, "vkCreateQueryPool") ? (PFN_vkVoidFunction)f_query_pool : !strcmp(name, "vkResetQueryPool") ? (PFN_vkVoidFunction)f_reset_queries : !strcmp(name, "vkGetQueryPoolResults") ? (PFN_vkVoidFunction)f_results : NULL;
}

static void exec_log(const char *l) { VLOG("%s", l); }
static void exec_red(const char *l) { VRED("%s", l); }
static int exec_red_repeat(void) { return vka_red_repeat(); }

// ---------- the replay around the render conditions
typedef PnVkbEffect pop;
enum { NSLOT = 8, COUNTERS = 40, PROGRAMS = 8 };
static unsigned g_slot_i; static uint64_t g_stat_draws, g_sub_draws0; static _Atomic uint64_t g_rc_done;
static uint64_t passed;   // the last fence that has
static uint64_t *const counters = (uint64_t *)0x50000000;   // the game's memory with them; one in six is not placed, one in five has no device address or a bad one
static int in_reach(uint64_t i) { return i < COUNTERS && i % 6 != 5; }
int vka_addr(uint64_t a, uint64_t n, VkBuffer *b, VkDeviceSize *o, VkDeviceAddress *bda) {
    uint64_t i = (a - (uint64_t)(uintptr_t)counters) / 8;
    if (!in_reach(i)) return 0;
    if (bda) *bda = i % 5 == 1 ? 0 : 0x7000000 + a + (i % 5 == 3 ? 4 : 0);
    return 1;
}
uint64_t vka_done(void) { return passed; }
// (exec_setup hands these to the GPU profile, which is off)
uint64_t vka_n_rp;
uint64_t vka_rt_debug_flags(void) { return 0; }
void vka_enc_sync(void) {}
void vka_draw_stats(uint64_t *draws, uint64_t *skipped, uint64_t *dispatches, uint64_t *pipelines) {}
void vka_exec_counts(uint64_t *ops, uint64_t *subs, uint64_t *rec_ns) {}
static int gpu_can;
int vka_enc_call(void (*f)(const void *), const void *arg, size_t n) { return 0; }
#define vka_rcg_ready own_rcg_ready   // (the library has these too: src/exec/predicate.rs)
#define vka_rcg_per own_rcg_per
#define vka_rcg_pred own_rcg_pred
#define vka_rcg_cmd own_rcg_cmd
int vka_rcg_ready(void) { EVENT(83, "ready"); return gpu_can; }
uint32_t vka_rcg_per(void) { return 3; }
int vka_rcg_pred(VkCommandBuffer cb, unsigned slot, uint32_t i, uint32_t f, uint64_t a, uint64_t b, uint64_t ka, uint64_t kb, uint32_t *off) {
    EVENT(84, "predicate"); hash((uintptr_t)cb); hash(slot); hash(i); hash(f); hash(f & 2 ? a : 0); hash(f & 4 ? b : 0); hash(ka); hash(kb);   // (an address the pass does not read is 0 now)
    *off = slot * 4096 + i * 4; return rnd(20) != 0;
}
void vka_rcg_cmd(VkCommandBuffer cb, uint32_t off, int end) { EVENT(85, "conditional"); hash((uintptr_t)cb); hash(off); hash(end); }
static prog_t programs[PROGRAMS]; static vka_shader shaders[PROGRAMS];
int vka_prog_shaders(const prog_t *p, vka_progsh *out) {   // one refused, one with no shader, the others with some
    int i = p - programs; *out = (vka_progsh){0}; if (i == 1) return 0; if (i == 2) return 1;
    shaders[i].key = 0x1111 * i; out->sh[i == 3 ? NVN_SHADER_STAGE_COMPUTE : i == 4 ? 0 : i == 5 ? 7 : NVN_SHADER_STAGE_FRAGMENT] = &shaders[i];
    if (i == 6) out->sh[0] = &shaders[7];
    return 1;
}
static uint32_t rg_records, rg_at, *rg_on;
#define vka_rg_n rg_on
#define vka_rg_at rg_at
void vka_rg_cond(uint32_t how) { EVENT(86, "decided"); hash(how); }
static pop posted[64]; static int n_posted;
static void post(pop o) { if (n_posted < 64) posted[n_posted++] = o; }
#ifdef NEW
#define pn_vkb_rc_begin vka_rcg_begin   // (the draws' own: what they are told, not what is done with it)
#define pn_vkb_rc_close vka_rcg_close
static void f_features(VkPhysicalDevice p, VkPhysicalDeviceFeatures2 *f) { f->features.occlusionQueryPrecise = 1; ((VkPhysicalDeviceVulkan12Features *)f->pNext)->hostQueryReset = 1; }
static void f_families(VkPhysicalDevice p, uint32_t *n, VkQueueFamilyProperties *q) { *n = 0; }
int vka_ok(void) { return 1; }
void vka_floor_done(int counted) {}
void vka_floor_span(uint64_t frame, uint64_t ns) {}
int vka_shadow_on(void) { return 0; }
void vka_shadow_sync_post(uint64_t fence) {}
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
// @BUFFERS@
// @COPIES@
#undef pn_vkb_rc_begin
#undef pn_vkb_rc_close
#define vka_rcg_begin c_begin
#define vka_rcg_close c_close
#ifndef NEW   // what the text of DM_VK_RC_LOG was before it came to the decisions
void c_close(void);
void pn_rg_format_rcl_side(uint64_t a, uint64_t v, bool mem, bool seen, uint32_t type, uint64_t sub, uint64_t now, uint64_t done, uint32_t kind, bool pend, char *out, size_t n) {
    int k = snprintf(out, n, "%#llx mem %llu%s", (unsigned long long)a, (unsigned long long)v, mem ? "" : " (unmapped)");
    if (!seen) { snprintf(out + k, n - k, ", no report seen"); return; }
    snprintf(out + k, n - k, ", last report type %u in sub %llu (%s)%s", type, (unsigned long long)sub, sub == now ? "this submission" : done >= sub ? "written" : "PENDING",
             kind == 0 ? "" : kind == 2 ? " [constant counter: unknown]" : !pend ? " [done: memory]" : kind == 1 ? " [timestamp in flight: reads 0]" : " [counted query in flight: unknown]");
}
void pn_rg_format_rc_block(uint64_t frame, bool skip, uint32_t nd, uint32_t nc, uint32_t nx, uint64_t a, uint64_t b, uint64_t c, const char *cl, char *out, size_t n) {
    snprintf(out, n, "rc block: frame %llu %s: %u draws, %u clears, %u dispatches; keys %016llx %016llx %016llx; clears%s", (unsigned long long)frame, skip ? "SKIPPED" : "run", nd, nc, nx,
             (unsigned long long)a, (unsigned long long)b, (unsigned long long)c, *cl ? cl : " none");
}
size_t pn_rg_append_rcl_clear_note(char *b, size_t n, size_t at, const char *what, bool tex, uint64_t serial, uint32_t w, uint32_t h, uint32_t d, uint32_t f) {
    if (at >= n - 48) return at;
    int k = tex ? snprintf(b + at, n - at, " %s(ser %llu %ux%ux%u fmt 0x%x)", what, (unsigned long long)serial, w, h, d, f) : snprintf(b + at, n - at, " %s", what);
    return at + (k < n - at ? k : n - at - 1);
}
#endif
// @CONDITIONS@
#undef vka_rcg_begin
#undef vka_rcg_close
#ifdef NEW
#define c_begin pn_vkb_rc_begin
#define c_close pn_vkb_rc_close
#define rcg_settle rc_settle
#endif
// (what a draw does with its condition: begin where its command is, perhaps end with a pass and begin again)
static void drawn(const void *what) {
    EVENT(90, "drawn"); hash(what != NULL);
    if (rnd(9)) c_begin(); if (!rnd(9)) c_begin(); if (!rnd(9)) { c_close(); if (rnd(2)) c_begin(); }
}
void vka_draw(vka_dstate *d, const p_set_rt *rt, int has_rt, const p_scissor *sc, int has_sc, const p_draw *dw, const p_draw_idx *di) { drawn(dw); }
void vka_dispatch(vka_dstate *d, const p_dispatch *dp) { drawn(NULL); }
void vka_rtlog_skip(const p_set_rt *rt, int has_rt, const vka_dstate *d, const char *why) { EVENT(91, "left out"); }
#define draw_rec(a, n, t) ((const p_draw *)(a))
#define draw_idx_rec(a, n, t) ((const p_draw_idx *)(a))
#define mdx_before_draw(p, d) ((void)(p))
#define memu_before_draw(p, d) ((void)(p))
#define mesh_before_draw(p, d) ((void)(p))
#define oq_skipped() 0
#define oq_lost(n) ((void)(n))
static uint64_t g_oq_lost;
#ifdef NEW
static bool g_memu_cover;
int vka_memu_on(void);
void vka_memu_cur(const uint8_t *p);
#endif
static void replay(int op, const void *a) {
    const op_hdr h = {.op = op}; const uint8_t *p = a;
    switch (op) {
// @CASES@
// @DECIDE@
// @DRAWS@
    }
}

// ---------- the look ahead for mesh draws
#undef draw_rec
#undef draw_idx_rec
#undef mdx_before_draw
#undef memu_before_draw
#undef mesh_before_draw
enum { LISTS = 12, LIST = 4096 };
static uint64_t lists[LISTS][LIST / 8];
static void hash_record(const uint8_t *p) { hash(p ? p - (const uint8_t *)lists : -1); }
uint64_t dm_guest_unmapped(uintptr_t a, size_t n) { return a == 0x7000; }
static int has_mesh, has_compute, any_recorded;
int vka_mesh_on(void) { return has_mesh; }
int vka_memu_on(void) { return has_compute; }
bool meshes_recorded(void) { return any_recorded; }
#define pn_nvn_rec_meshes meshes_recorded
int vka_cpu_read(uint64_t a, void *out, size_t n) { EVENT(92, "cpu read"); hash(a); hash(n); guest_bytes(a, n, out); if (a % 64 < 32) memset((uint8_t *)out + 4, 0, 4); return a % 5 != 1; }
void vka_dstate_moved(vka_dstate *to, const vka_dstate *from) { EVENT(93, "state copied"); hash(from == &S.d); hash(to != from); hash(to->chmask.mask == from->chmask.mask); }
int vka_state_op(vka_dstate *d, uint32_t op, const void *a) { EVENT(93, "state taken"); hash(d != &S.d); hash(op); hash_record(a); d->chmask.mask++; return 1; }
int vka_memu_has(const uint8_t *p) { EVENT(94, "has"); hash_record(p); return rnd(3) != 0; }
void vka_memu_cur(const uint8_t *p) { EVENT(94, "reached"); hash_record(p); }
void vka_memu_bar_met(int kept) { EVENT(94, "barrier met"); hash(kept); }
#ifdef NEW
int vka_memu_batch(int phase, const vka_dstate *d, const p_draw *dw, const uint8_t *p, int i, int bars, int rc) {
    EVENT(95, "batch"); hash(phase); hash(d ? d->chmask.mask : -1); if (dw) hash_words(dw, sizeof *dw); hash_record(p); hash(i); hash(bars); hash(rc); int r = rnd(60) != 0; return phase == 2 ? 1 : r;
}
#else
int vka_memu_batch(int phase, const vka_dstate *d, const p_draw *dw, const uint8_t *p, int i, int bars) {
    EVENT(95, "batch"); hash(phase); hash(d ? d->chmask.mask : -1); if (dw) hash_words(dw, sizeof *dw); hash_record(p); hash(i); hash(bars); return rnd(60) != 0;
}
#endif
uint64_t vka_memu_n_splits;
static PnReplayStats g_replay_stats;
#define mdx_write c_write
// @MESH@
#undef mdx_write
#ifdef NEW
#define before_draw(p, d) mesh_before_draw(p, d)
#define c_write pn_vkb_mesh_write
#else
#define before_draw(p, d) (mdx_before_draw(p, d), memu_before_draw(p, d))
#endif
static uint64_t an_indirect(void) { return rnd(30) ? GUEST + (uint64_t)rnd(3) * SEGMENT + 16 * rnd(many ? 2000 : 12) + (rnd(20) ? 0 : 2) : GUEST - 64; }
static void make_list(int l) {
    static const int state[] = {OP_SCISSOR, OP_BLEND_COLOR, OP_BIND_PROGRAM, OP_BIND_STATE, OP_VIEWPORTS, OP_COPY_STRIDE, OP_REPORT_COUNTER, OP_DEPTH_RANGE};
    static const int stops[] = {OP_UPDATE_UB, OP_DISPATCH, OP_SET_RT, OP_COPY_B2B, OP_CLEAR_BUF, OP_COPY_T2B, OP_WAIT_EVENT, OP_RENDER_COND, OP_DRAW_TEX, OP_COPY_T2T, OP_CLEAR_TEX};
    uint8_t *p = (uint8_t *)lists[l], *end = p + LIST - 128; int meshes = rnd(4), quiet = many ? 1 : rnd(3), crowd = !rnd(4);
    memset(p, 0, LIST);
    for (int n = crowd ? 400 : rnd(50); n && p < end; n--) {
        op_hdr h = {.op = state[rnd(8)], .size = 8 + 8 * rnd(3)}; int k = crowd ? 9 : rnd(40);
        if (k < 16) {
            p_draw d = {.prim = rnd(4) < meshes || crowd ? NVN_PRIM_MESH : 1 + rnd(5), .first = rnd(9), .count = rnd(900), .instances = 1, .ind = rnd(2) ? an_indirect() : 0, .mdi_cnt = rnd(9) ? 0 : an_indirect(), .mdi_i = rnd(3)};
            if (crowd && rnd(3)) d.ind = 0, d.mdi_cnt = 0;
            h.op = OP_DRAW; h.size = 8 + (d.ind || d.mdi_cnt || !rnd(5) ? sizeof d : offsetof(p_draw, ind)); memcpy(p + 8, &d, h.size - 8);
        } else if (k < 20) h.op = OP_DRAW_IDX, h.size = 8 + sizeof(p_draw_idx);
        else if (k < 23) h.op = OP_BARRIER, h.size = 16;
        else if (k == 23 && !quiet) h.op = stops[rnd(11)], h.size = 24;
        else if (k == 24 || k == 25) {
            uint64_t to = rnd(40) ? (uint64_t)(uintptr_t)lists[l + 1 < LISTS ? l + 1 + rnd(LISTS - l - 1) : l] : (uint64_t[]){1, 0x7000, 0x5004}[rnd(3)];
            if (l + 1 < LISTS || to < 0x10000) { h.op = k == 24 ? OP_CALL : rnd(3) ? h.op : OP_JUMP; h.size = 16; memcpy(p + 8, &to, 8); }
        } else if (k == 26 && !rnd(20)) {   // (no record: a look ends, and so does the replay, after the draw if it is one)
            h.size = 0; if (rnd(2)) { const p_draw d = {.prim = NVN_PRIM_MESH, .ind = an_indirect()}; h.op = OP_DRAW; memcpy(p + 8, &d, sizeof d); }
        }
        memcpy(p, &h, 8); p += h.size;
        if (!h.size) return;
    }
    // (an end; or, seldom, a list that goes round for ever: a look gives up)
    if (!rnd(3000)) { op_hdr h = {.op = OP_JUMP, .size = 16}; uint64_t to = (uint64_t)(uintptr_t)lists[l]; memcpy(p, &h, 8); memcpy(p + 8, &to, 8); }
}
static int records;   // the replay's, before the harness stops it
static void run_list(const uint8_t *p, int depth) {
    for (;;) {
        op_hdr h; memcpy(&h, p, 8); const void *a = p + 8;
        if (!records) return;
        records--;
// @COVER@
        hash(g_memu_cover);
        if (h.op == OP_END) return;
        if (h.op == OP_JUMP) { memcpy(&p, a, 8); if (vka_cmd_bad(p)) return; continue; }
        if (h.op == OP_CALL) { const uint8_t *to; memcpy(&to, a, 8); if (!vka_cmd_bad(to) && depth < 16) { g_xret[g_nxret++] = p + h.size; run_list(to, depth + 1); g_nxret--; } }
        if (h.op == OP_BARRIER && has_compute) { int kept = rnd(2); vka_memu_bar_met(kept); if (!kept) g_memu_cover = 0; }
        if (h.op == OP_CLEAR_BUF || h.op == OP_COPY_B2B || h.op == OP_UPDATE_UB || h.op == OP_COPY_T2B || h.op == OP_DISPATCH) c_write();
        if (h.op == OP_DRAW || h.op == OP_DRAW_IDX) {
            EVENT(89, "a draw"); g_cb = (VkCommandBuffer)(uintptr_t)(0x100 + rnd(3)); S.rc_skip = !rnd(30);
            next = (typeof(next)){.open = rnd(3) != 0, .lose_at_end = !rnd(30), .no_scratch = !rnd(30)}; live.mesh_emu_bar = rnd(9) != 0; live.bar_keep = rnd(9) != 0; config.exec.mesh_scan_always = !rnd(9);
            p_draw t; const p_draw *d = h.op == OP_DRAW ? draw_rec(a, h.size, &t) : NULL;
            before_draw(p, d); hash((uintptr_t)g_cb); hash(g_memu_cover); drop_scratch();
            VkBuffer b = 0; VkDeviceSize o = 0;
            if (d && d->ind) { hash(vka_mdx_args(d->ind, &b, &o)); if (b) hash((uintptr_t)b), hash(o); }
        }
        if (h.size < 8) return;
        p += h.size;
    }
}
static void mesh_step(void) {
    if (!rnd(12)) make_memory();
    for (int l = 0; l < LISTS; l++) if (!rnd(6)) make_list(l);
    if (!rnd(many ? 300 : 4)) g_n_sub++;   // (many: more copies than there is room for)
    any_recorded = rnd(5) != 0; records = 1500; g_nxret = 0; S.d.chmask.mask = rnd(1000);
    run_list((const uint8_t *)lists[rnd(4)], 0);
    hash(vka_memu_n_splits); hash_words(g_replay_stats.stops, sizeof g_replay_stats.stops);
}

// ---------- the clears
static int blocks;   // 0: clears, or DrawTexture; 1: copies; 2: copies where block compressed images hold decoded texels
static int drawing, upscaling;
static int decoded_blocks(int nf) { return blocks == 2; }
void replay_counter(void *device, void (*log)(const char *), void (*red)(const char *), int (*repeat)(void), void *proc_addr, void *begin, void *end);
void replay_formats(void *device, int (*decoded)(int), uint32_t (*memory_type)(uint32_t, uint32_t, uint32_t), void (*log)(const char *), void (*red)(const char *), void *const fns[7]);   // formats.c
static void formats(void) {   // which Vulkan format an NVN one is: all a device can have; some names are none
    replay_formats(V.dev, decoded_blocks, vka_mem_type, exec_log, exec_red, (void *const[]){f_formats, f_image, f_drop_image, f_needs, f_allocate, f_drop_memory, f_bind_memory});
}
static const int colour[] = {NVN_FORMAT_R8, NVN_FORMAT_R8UI, NVN_FORMAT_R32F, NVN_FORMAT_RG8, NVN_FORMAT_RGBA8, NVN_FORMAT_RGBA8, NVN_FORMAT_RGBA8SN, NVN_FORMAT_RGBA8UI, NVN_FORMAT_RGBA8I, NVN_FORMAT_RGBA16F,
                             NVN_FORMAT_RGBA32UI, NVN_FORMAT_RGBA8_SRGB, NVN_FORMAT_RGBA8_SRGB, NVN_FORMAT_RGBX8_SRGB, NVN_FORMAT_RGB565, NVN_FORMAT_RGB10A2, NVN_FORMAT_RGBX8, NVN_FORMAT_BGRA8_SRGB};
static const int depth[] = {NVN_FORMAT_DEPTH16, NVN_FORMAT_DEPTH24, NVN_FORMAT_DEPTH32F, NVN_FORMAT_DEPTH24_STENCIL8, NVN_FORMAT_DEPTH24_STENCIL8, NVN_FORMAT_DEPTH32F_STENCIL8, NVN_FORMAT_STENCIL8};
#define ONE_OF(a) (a)[rnd(sizeof(a) / sizeof *(a))]
static int few;   // of the colour formats: then the 16 pipelines last
static const int block[] = {NVN_FORMAT_RGB_DXT1, NVN_FORMAT_RGBA_DXT1, NVN_FORMAT_RGBA_DXT1_SRGB, NVN_FORMAT_RGBA_DXT5, NVN_FORMAT_RGTC1_UNORM, NVN_FORMAT_BPTC_UNORM, NVN_FORMAT_BPTC_UNORM_SRGB};

enum { NO_FORMAT = 0xc0 };   // Vulkan has none for it and those after it; the first question for each is logged
static int a_format(int of_depth) { return (drawing || upscaling) && !rnd(20) ? NO_FORMAT + rnd(64) : !of_depth && (blocks || (drawing || upscaling) && !rnd(4)) && !rnd(3) ? ONE_OF(block) : of_depth ? ONE_OF(depth) : few ? colour[3 + rnd(few)] : ONE_OF(colour); }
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
        int f = rnd(8) ? t->d.format : a_format(rnd(2));
        if (!vka_fmt_of(f < NO_FORMAT ? f : NVN_FORMAT_RGBA8, &im->f)) abort();
        im->rsc = vka_rs_on() && rnd(2);
        im->w = im->rsc ? (t->d.width * vka_rs_q + 3) / 4 : t->d.width; im->h = im->rsc ? (t->d.height * vka_rs_q + 3) / 4 : t->d.height;
        im->levels = 1 + rnd(5); im->lvk = im->levels > 1 && !rnd(6); im->base = rnd(5) ? 0 : 1 + rnd(2);
        im->depth = volume ? 1 + rnd(9) : 1; im->layers = volume ? 1 : 1 + rnd(t->d.target == NVN_TEXTURE_TARGET_2D ? 1 : 5);
        im->samples = 1 << rnd(3); im->is_video = !rnd(5);
        im->aspect = im->f.kind < 3 ? VK_IMAGE_ASPECT_COLOR_BIT : im->f.vk == VK_FORMAT_S8_UINT ? VK_IMAGE_ASPECT_STENCIL_BIT
                     : im->f.vk == VK_FORMAT_D24_UNORM_S8_UINT || im->f.vk == VK_FORMAT_D32_SFLOAT_S8_UINT ? VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT : VK_IMAGE_ASPECT_DEPTH_BIT;
        im->usage = (rnd(12) ? VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT : 0) | (rnd(20) ? VK_IMAGE_USAGE_SAMPLED_BIT : 0);
        im->m.z = !rnd(30);
        if (many && of_depth && im->f.kind >= 3) im->f.vk = 1000 + rnd(12);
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
static int64_t a_stride(int64_t tight) { return rnd(2) ? 0 : rnd(3) ? tight + 16 * rnd(9) : rnd(4) ? tight + rnd(70) : rnd(9000); }
static uint64_t an_address(void) { return rnd(200) ? GUEST + (uint64_t)rnd(SEGMENTS + 1) * SEGMENT + (rnd(2) ? 0 : rnd(3) ? 16 * rnd(SEGMENT / 16) : rnd(SEGMENT)) : 0; }
static int between;   // the copies are between textures
static NVNcopyRegion a_region(const vka_img *im, uint32_t lv) {
    uint32_t w = im->d.width >> lv ? im->d.width >> lv : 1, h = im->d.height >> lv ? im->d.height >> lv : 1;
    return (NVNcopyRegion){rnd(3) ? 0 : (int)rnd(40) - 2, rnd(3) ? 0 : (int)rnd(40) - 2, rnd(3) ? 0 : (int)rnd(4) - 1, rnd(3) ? w : (int)rnd(200) - 3, rnd(3) ? h : (int)rnd(200) - 3, rnd(3) ? 1 : (int)rnd(5) - 1};
}
static void copy_between(void) {
    int i = rnd(IMAGES), j = rnd(6) ? rnd(3) ? (i % 3 == 2 ? 3 * rnd(IMAGES / 3) + 2 : 3 * rnd(IMAGES / 3) + rnd(2)) : rnd(IMAGES) : i;
    for (int k = 0; k < 2; k++) if (!rnd(6)) { int x = k ? i : j; textures[x].d.format = rnd(2) ? images[x].d.format : rnd(3) ? textures[k ? j : i].d.format : a_format(x % 3 == 2); }   // (a view of the image's memory)
    p_copy_t2t c = {rnd(90) ? &textures[i] : NULL, rnd(90) ? &textures[j] : NULL, a_view(i % 3 == 2), a_view(j % 3 == 2), rnd(2), rnd(2)};
    if (rnd(3)) c.sv.base_level = rnd(images[i].levels), c.sv.min_layer = 0;
    if (rnd(3)) c.dv.base_level = rnd(images[j].levels), c.dv.min_layer = 0;
    c.sr = a_region(&images[i], c.has_sv && c.sv.set_levels ? c.sv.base_level : 0); c.dr = a_region(&images[j], c.has_dv && c.dv.set_levels ? c.dv.base_level : 0);
    if (rnd(2)) c.dr.width = c.sr.width, c.dr.height = c.sr.height;
    c.flags = (rnd(4) ? 0 : rnd(32)) | (rnd(5) ? 0 : DM_COPY_RESOLVE);
    if (c.flags & DM_COPY_RESOLVE && rnd(2)) images[i].samples = 1 << rnd(3), images[j].samples = 1;
    replay(OP_COPY_T2T, &c);
}
static int an_edge(uint32_t whole) { return rnd(2) ? whole : rnd(3) ? 0 : (int)rnd(400) - 20; }
static void upscale_step(void) {   // an evaluation of DLSS
    if (!rnd(60)) make_images();
    int which[4], base[4][2]; tex_t *t[4];
    for (int i = 0; i < 4; i++) {   // (DLSS_COLOR, DEPTH, MOTION, OUTPUT)
        which[i] = an_image(i == DLSS_DEPTH ? rnd(9) != 0 : !rnd(20)); t[i] = rnd(i == DLSS_DEPTH || i == DLSS_MOTION ? 8 : 60) ? &textures[which[i]] : NULL;
        for (int k = 0; k < 2; k++) base[i][k] = rnd(i == DLSS_DEPTH || i == DLSS_MOTION ? 12 : 3) ? 0 : (int)rnd(40) - 4;
        if (rnd(6)) images[which[i]].samples = 1; if (!rnd(8)) images[which[i]].rsc = vka_rs_on();
        if (!rnd(6)) textures[which[i]].d.format = a_format(which[i] % 3 == 2);   // (a view of the image's memory)
        if (!rnd(6)) textures[which[i]].d.format = rnd(2) ? NVN_FORMAT_RGBA8 : NVN_FORMAT_RGBA8_SRGB, vka_fmt_of(rnd(2) ? NVN_FORMAT_RGBA8 : NVN_FORMAT_RGBA8_SRGB, &images[which[i]].f), images[which[i]].aspect = VK_IMAGE_ASPECT_COLOR_BIT;
    }
    if (!rnd(12)) t[DLSS_MOTION] = t[DLSS_COLOR]; if (!rnd(30)) t[DLSS_OUTPUT] = t[DLSS_COLOR];
    vka_img *s = &images[which[DLSS_COLOR]], *d = &images[which[DLSS_OUTPUT]];
    p_dlss o = {.iw = an_edge(s->w), .ih = an_edge(s->h), .ow = an_edge(d->w), .oh = an_edge(d->h), .mv = {a_value(), a_value()}, .jitter = {(float)rnd(1000) / 999 - 0.5f, (float)rnd(1000) / 999 - 0.5f},
                .pre_exposure = (float)rnd(4000) / 999, .flags = rnd(4) ? 0x4a : rnd(128), .reset = !rnd(9)};
    if (!rnd(20)) o.jitter[rnd(2)] = a_value(), o.pre_exposure = a_value();
    for (int i = 0; i < 4; i++) o.tex[i] = t[i], o.base[i][0] = base[i][0], o.base[i][1] = base[i][1];
    live.dlss_mode = rnd(12) ? 1 + (int)rnd(4) : (int)rnd(8) - 2; evaluated = &o;
    g_cb = rnd(80) ? (VkCommandBuffer)(uintptr_t)(0x100 + rnd(3)) : NULL; S.rc_skip = !rnd(40);
    next = (typeof(next)){.no_view = rnd(9) ? 0 : 1, .unscaled = rnd(9) != 0, .upscaler = (int)rnd(4)};
    replay(OP_DLSS, &o);
    hash(g_stat_ops); hash(vka_rs_st.skip); hash((uintptr_t)g_cb);
}
// Submissions with their reports: what they write is known once a fence has passed
static struct { uint64_t fence; pop *ops; int n; } flying[16]; static int n_flying; static uint64_t last_fence;
static void passes(uint64_t fence) {
    passed = fence;
    while (n_flying && flying[0].fence <= passed) {
#ifdef NEW
        pn_vkb_effects_run(flying[0].ops, flying[0].n);
#else
        for (int i = 0; i < flying[0].n; i++) atomic_store(&g_rc_done, flying[0].ops[i].addr);
        free(flying[0].ops);
#endif
        memmove(flying, flying + 1, --n_flying * sizeof *flying);
    }
}
static void ends(void) {
    g_rc_rec = 0; pn_vkb_rc_fence(g_n_sub, ++last_fence);
    pop *ops; int n;
#ifdef NEW
    bool others; PnVkbEffects *l = pn_vkb_effects_commit(last_fence, last_fence, &others); ops = pn_vkb_effects_ship(l, &n); pn_vkb_effects_begin();
#else
    n = n_posted; ops = malloc((n + 1) * sizeof *ops); memcpy(ops, posted, n * sizeof *ops); n_posted = 0;
#endif
    EVENT(88, "submission"); hash(n); for (int i = 0; i < n; i++) { hash(ops[i].kind); hash(ops[i].addr); }
    if (n_flying == 16) passes(flying[8].fence);
    flying[n_flying].fence = last_fence; flying[n_flying].ops = ops; flying[n_flying++].n = n;
}
static void begins(void) {
    g_n_sub++; g_rc_rec = 1; g_slot_i++; g_sub_draws0 = g_stat_draws; g_frame += !rnd(4);
#ifndef NEW
    g_rcg_n = 0;
#endif
}
static uint64_t a_counter(void) { return rnd(60) ? (uint64_t)(uintptr_t)(counters + rnd(COUNTERS)) : 0; }
static const prog_t *a_program(void) { return rnd(PROGRAMS) ? &programs[1 + rnd(PROGRAMS - 1)] : NULL; }
static void logged(uint32_t op, const void *a) { if (g_rcl) rcl_op(op, a); }
static void condition_step(void) {
    static int primed; EVENT(89, "step");
    if (!primed) { primed = 1; begins(); config.exec.rc_log_lines = 5; g_rcl = -1; logged(OP_BARRIER, NULL); }
    if (!rnd(60)) make_images();
    if (!rnd(9)) { state(); for (int i = 0; i < 8; i++) S.d.bst[i] = a_program(); S.d.cprog = a_program(); }
    if (!rnd(30)) g_rcl = rnd(4) ? 60 : rnd(3);
    live.log_from_frame = rnd(40) ? 0 : g_frame + rnd(3); live.rc_query_mem = !rnd(9);
    if (!rnd(14)) { ends(); if (rnd(2)) passes(passed + rnd(last_fence - passed + 1)); if (rnd(5)) begins(); else { begins(); g_cb = NULL; } }
    if (!rnd(3)) counters[rnd(COUNTERS)] = rnd(6) ? rnd(3) : (uint64_t)rnd(9) << 32;
    g_cb = rnd(40) ? (VkCommandBuffer)(uintptr_t)(0x100 + rnd(3)) : NULL; next = (typeof(next)){.lose_at_end = !rnd(30)};
    int k = rnd(16);
    if (k < 4) {
        uint64_t c[2] = {rnd(4) ? rnd(3) : 0xE + rnd(2), (uint64_t)(uintptr_t)(counters + 8 * rnd(COUNTERS / 8) + rnd(3))};   // (five in eight never have a report)
        if (!rnd(9)) c[0] = NVN_COUNTER_TYPE_TIMESTAMP;
        pn_vkb_rc_note(c[1], g_n_sub, c[0] == 0 ? 1 : 2 + rnd(2)); logged(OP_REPORT_COUNTER, c);
    } else if (k < 8) {
        p_render_cond c = {rnd(8) ? rnd(2) : 2 + rnd(2), 0, a_counter()};
        rg_on = rnd(2) ? &rg_records : NULL; replay(OP_RENDER_COND, &c); logged(OP_RENDER_COND, &c);
    } else if (k < 11) {   // a draw or a dispatch
        static const p_draw_idx c; int op = (int[]){OP_DRAW, OP_DRAW_IDX, OP_DISPATCH}[rnd(3)];
        replay(op, &c); hash(g_stat_draws); logged(op, &c);
    } else if (k == 11) { c_close(); logged(OP_RESET_COUNTER, &(uint64_t){rnd(16)}); }
    else if (k == 12) { p_clear_color c = {(int)rnd(10) - 1}; logged(OP_CLEAR_COLOR, &c); }
    else if (k == 13) logged(OP_CLEAR_DS, NULL);
    else if (k == 14) { p_clear_tex c = {rnd(9) ? &textures[rnd(IMAGES)] : NULL}; logged(OP_CLEAR_TEX, &c); }
    else rcg_settle();   // before a write
    hash(S.rc_skip); hash(S.rcg_on_gpu); hash(g_rcl); hash((uintptr_t)g_cb);
}
static void draw_step(void);
static void copy_step(void) {
    if (!rnd(200)) make_images();
    if (!rnd(200)) make_memory();
    for (int i = 0; i < IMAGES; i++) if (!rnd(40)) { images[i].inited = 1; images[i].astc_transcode = !rnd(4); images[i].rsc = !rnd(8); images[i].d.samples = rnd(12) ? 0 : 2; if (rnd(3)) images[i].samples = 1; }
    g_cb = rnd(200) ? (VkCommandBuffer)(uintptr_t)(0x100 + rnd(3)) : NULL;
    next = (typeof(next)){.scale = 1, .known = rnd(3) != 0, .readable = rnd(4) != 0, .no_scratch = rnd(30) ? 0 : 1 + rnd(3), .no_bytes = !rnd(40), .plain = rnd(3) ? 1 : rnd(4), .unscaled = rnd(3) != 0, .gone = rnd(40) ? 0 : 1 + rnd(2),
                          .waits = rnd(8) != 0, .decodes = rnd(20) ? 100 : rnd(3), .mirrors = rnd(3) ? 100 : rnd(4), .open = !rnd(9), .up = (int)rnd(3) - 1, .whole = !rnd(4), .no_view = rnd(20) ? 0 : 1 + rnd(4), .no_set = rnd(4) ? 0 : 1 + rnd(4)};
    int k = rnd(12);
    if (between && rnd(30)) { copy_between(); goto done; }
    if (between) { draw_step(); goto done; }
    if (k < 3) next.no_bytes = 0;   // (an update writes them unseen)
    if (k == 0) { p_clear_buf c = {an_address(), rnd(9) ? 4 * rnd(60000) : rnd(1000), rnd(0x7fffffff)}; replay(OP_CLEAR_BUF, &c); }
    else if (k == 1) { uint64_t c[3] = {an_address(), an_address(), rnd(20) ? rnd(200000) : 0}; replay(OP_COPY_B2B, c); }
    else if (k == 2) { struct { uint64_t to, n; uint8_t data[300]; } c = {an_address(), rnd(20) ? 1 + rnd(300) : 0}; guest_bytes(k, sizeof c.data, c.data); if (rnd(3)) c.to = GUEST + (1 + rnd(SEGMENTS)) * (uint64_t)SEGMENT - rnd(300); replay(OP_UPDATE_UB, &c); }
    else {
        int i = rnd(IMAGES); const tex_t *t = &textures[i]; const vka_img *im = &images[i];
        p_copy_b2t c = {an_address(), rnd(80) ? t : NULL, a_view(i % 3 == 2), rnd(2)};
        if (rnd(3)) c.view.base_level = rnd(im->levels), c.view.min_layer = 0;
        uint32_t lv = c.has_view && c.view.set_levels ? c.view.base_level : 0, w = t->d.width >> lv ? t->d.width >> lv : 1, h = t->d.height >> lv ? t->d.height >> lv : 1;
        c.r = (NVNcopyRegion){rnd(3) ? 0 : 4 * rnd(20), rnd(3) ? 0 : 4 * rnd(20), rnd(3) ? 0 : (int)rnd(5) - 1, rnd(4) ? w : rnd(30) ? 1 + rnd(100) : (int)rnd(9000) - 2, rnd(4) ? h : rnd(30) ? 1 + rnd(100) : (int)rnd(9000) - 2, rnd(3) ? 1 : rnd(100) ? (int)rnd(7) - 1 : 70};
        if (!rnd(9)) c.r.xoffset = rnd(30), c.r.yoffset = rnd(30);
        if (!rnd(60)) *(rnd(2) ? &c.r.width : &c.r.height) = -(int)rnd(2);
        S.copy_stride = a_stride((c.r.width + im->f.bw - 1) / im->f.bw * im->f.bpb); S.copy_img_stride = a_stride((S.copy_stride ? S.copy_stride : (c.r.width + im->f.bw - 1) / im->f.bw * im->f.bpb) * ((c.r.height + im->f.bh - 1) / im->f.bh));
        if (S.copy_stride < 0) S.copy_stride = 0; if (S.copy_img_stride < 0) S.copy_img_stride = 0;
        replay(rnd(3) ? OP_COPY_B2T : OP_COPY_T2B, &c);
    }
done:
    drop_scratch();
    hash(g_stat_ops); hash(vka_rs_st.skip); hash(vka_rs_st.conv); hash((uintptr_t)g_cb); for (int i = 0; i < VKA_SWBCN_N; i++) hash(vka_swbcn_n[i]);
}
static void step(void) {
    if (!rnd(60)) make_images();
    if (!rnd(6)) state();
    g_cb = rnd(80) ? (VkCommandBuffer)(uintptr_t)(0x100 + rnd(3)) : NULL; g_frame += !rnd(9);
    S.rc_skip = !rnd(40); vka_rb_track = rnd(2); (void)vka_rb_color_take();
    if (!rnd(30)) g_rcl = rnd(8);
    next = (typeof(next)){!rnd(40), !rnd(40), rnd(2), (int)rnd(4) - 1, rnd(12) ? 0 : 1 + rnd(3)};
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
    } else if (g_cb) clear_outside();
    hash(g_stat_ops); hash(g_n_pclear); hash(vka_rs_st.skip); hash(g_rcl); hash((uintptr_t)g_cb);
}
static float a_place(float most) { return !rnd(2000) ? ((float[]){NAN, INFINITY, -INFINITY})[rnd(3)] : rnd(3) ? (float)((int)rnd((uint32_t)most + 9) - 4) : rnd(2) ? most : (float)((int)rnd(9000) - 900) / 16; }
static void draw_step(void) {   // DrawTexture
    static int counts;
    if (!rnd(60)) make_images();
    if (!rnd(6)) state();
    if (!rnd(6)) {
        S.d.chmask.mask = rnd(3) ? ~0u : rnd(2) ? rnd(0x7fffffff) : 0; S.d.color.blend_en = rnd(4) ? 0 : rnd(256);
        S.d.b.tex_first = rnd(2) ? 0 : 256; S.d.b.samp_first = rnd(2) ? 0 : 256; S.d.b.tex_base = rnd(3) * 1000; S.d.b.samp_base = rnd(3) * 1000;
    }
    if (!counts && !rnd(6000)) counts = 1, g_cb = (VkCommandBuffer)0x100, pn_vkb_oq_reset(g_cb);
    g_cb = (VkCommandBuffer)(uintptr_t)(0x100 + rnd(3)); g_rcg_cur = rnd(4) ? -1 : (int)rnd(90);
#ifdef NEW
    S.rc.gpu = g_rcg_cur >= 0;
#endif
    vka_rb_track = rnd(2); (void)vka_rb_color_take();
    next = (typeof(next)){.scale = (int)rnd(20) - 1, .no_view = rnd(20) ? 0 : 1 + rnd(3), .no_set = rnd(20) ? 0 : 1 + rnd(3), .no_source = !rnd(30)};
    vka_img *im = &images[rnd(4) || !S.rt.color[0] ? rnd(IMAGES) : S.rt.color[0] - textures];
    source.v = (VkImageView)(uintptr_t)(0x30000 + rnd(9));
    source.s = (vka_draw_source){.image = im->img, .range = {VK_IMAGE_ASPECT_COLOR_BIT, rnd(3), 1 + rnd(3), rnd(3), 1}, .sampler = (VkSampler)(uintptr_t)(0x40000 + rnd(9)), .extent = {rnd(40) ? 1 + rnd(300) : 0, 1 + rnd(300)}};
    float w = rnd(5) && S.rt.color[0] ? S.rt.color[0]->d.width : 1 + rnd(300), h = rnd(5) && S.rt.color[0] ? S.rt.color[0]->d.height : 1 + rnd(300), sw = source.s.extent.width, sh = source.s.extent.height;
    int all = rnd(3);
    p_draw_tex c = {(uint64_t)rnd(0x7fffffff) << 1 | rnd(2), {all ? 0 : a_place(w), all ? 0 : a_place(h), all ? w : a_place(w), all ? h : a_place(h)}, {rnd(2) ? 0 : a_place(sw), rnd(2) ? 0 : a_place(sh), rnd(2) ? sw : a_place(sw), rnd(2) ? sh : a_place(sh)}};
    if (!rnd(20)) c.h &= ~(rnd(2) ? 0xfffffull : 0xfff00000ull);
    hash(draw_texture(&c) != 0);
    hash(g_stat_ops); hash(vka_rs_st.skip);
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
    vk.vkCmdCopyBuffer = f_copy; vk.vkCmdFillBuffer = f_fill; vk.vkCmdCopyBufferToImage = f_into_image; vk.vkCmdCopyImageToBuffer = f_from_image;
    vk.vkCmdCopyImage = f_copy_image; vk.vkCmdBlitImage = f_blit; vk.vkCmdResolveImage = f_resolve; vk.vkGetPhysicalDeviceFormatProperties = f_formats;
    vk.vkCreateImage = f_image; vk.vkDestroyImage = f_drop_image; vk.vkGetImageMemoryRequirements = f_needs; vk.vkAllocateMemory = f_allocate; vk.vkFreeMemory = f_drop_memory; vk.vkBindImageMemory = f_bind_memory;
#ifdef NEW
    vk.vkGetPhysicalDeviceFeatures2 = f_features; vk.vkGetPhysicalDeviceQueueFamilyProperties = f_families;
#endif
    vk.vkCreateDescriptorSetLayout = f_set_layout; vk.vkDestroyDescriptorSetLayout = f_drop_set_layout; vk.vkDestroyPipelineLayout = f_drop_layout; vk.vkCreateSampler = f_sampler;
    vk.vkUpdateDescriptorSets = f_update_sets; vk.vkCmdPushDescriptorSetKHR = f_push_sets; vk.vkCmdBindDescriptorSets = f_bind_sets;
    vk.vkCmdBeginQuery = f_begin_query; vk.vkCmdEndQuery = f_end_query; vk.vkGetDeviceProcAddr = f_proc_addr;
    V.push_desc = run / 4 % 3 != 1;
#ifdef NEW
    config.exec.occlusion = 1;
#else
    replay_counter(V.dev, exec_log, exec_red, exec_red_repeat, f_proc_addr, f_begin_query, f_end_query);
#endif
    live.pass_clears = run % 4 != 3; live.ds_clear_pass = (int)(run / 3 % 4) - 1; defaults.ds_clear_pass = run % 3;
    vka_rs_q = run % 2 ? PN_TEX_RS_ONE : (uint32_t[]){2, 3, 6, 8}[run / 2 % 4];
    g_refuses = (int[]){0, 9, 0, 3}[run / 4 % 4]; few = run % 3 * 2; g_repeats = run % 5 ? 1 : 40;
    drawing = run >= 72 && run < 96; clearing = run < 24 || run == 200;
    upscaling = run >= 96 && run < 120; deciding = run >= 120 && run < 144; int looking = run >= 144 && run < 168;
    blocks = clearing || drawing || upscaling || deciding || looking ? 0 : 1 + run / 3 % 2;   // the later runs copy; in some the images of block formats are scaled, too
    between = run >= 48 && run < 72; g_formats = between || upscaling ? run : 0; many = run == 56 || run == 65 || run >= 160;
    config.dev.rc_gpu = run % 3 != 0; gpu_can = run % 6 != 1;
    if (mmap(counters, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0) != counters) return 1;
    formats(); exec_setup(); make_images(); make_memory(); state();
#ifdef NEW
    if (run == 200) return stencil_again();
#endif
    has_mesh = run % 2; has_compute = !has_mesh && run != 166;
    if (looking) for (int l = 0; l < LISTS; l++) make_list(l);
    int steps = blocks ? 5000 : looking ? 200 : 20000;
    for (int i = 1; i <= steps; i++) {
        g_trace = from >= 0 && i > from && i <= from + 1000;
        if (g_trace) fprintf(stderr, "step %d\n", i);
        if (blocks) copy_step(); else if (drawing) draw_step(); else if (upscaling) upscale_step(); else if (deciding) condition_step(); else if (looking) mesh_step(); else step();
        if (i % (steps / 20) == 0) printf("%u %d %016llx\n", run, i, (unsigned long long)g_sum);
    }
#ifdef NEW
    if (clearing && !g_again) return 1;
#endif
    if (getenv("EVENTS")) for (int i = 0; i < 96; i++) fprintf(stderr, "%d:%u ", i, g_events[i]);
    return 0;
}
