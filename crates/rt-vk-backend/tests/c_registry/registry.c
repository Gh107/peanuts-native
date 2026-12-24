// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The replay around the texture registrations, small enough to run without one, and what is registered and asked (generate.py)
#define _GNU_SOURCE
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
#include <vulkan/vulkan_core.h>
#include "nvn_obj.h"
#include "pn_engine_config.h"
#include "pn_gpu_hal.h"
#include "pn_memory.h"
#include "pn_nvn.h"
#include "pn_texture.h"
#include "pn_vk_backend.h"
typedef PnFormatPlan vka_fmt;
typedef PnTexMapEnt smap_ent;
#define VKA_CLASS_ONE 4

static uint64_t seed = 0x9e3779b97f4a7c15, sum = 0xcbf29ce484222325;
static uint32_t below(uint32_t n) { seed ^= seed << 13, seed ^= seed >> 7, seed ^= seed << 17; return (uint32_t)((seed >> 20) % n); }
static void put(uint64_t w) { sum = (sum ^ w) * 0x9e3779b97f4a7c15; sum ^= sum >> 32; }
static void text(const char *s) { for (; *s; s++) put((uint8_t)*s); }
static uint32_t happened[16];   // what the inputs reached
static void log_line(const char *format, ...) {
    char line[1024];
    va_list a;
    va_start(a, format);
    vsnprintf(line, sizeof line, format, a);
    va_end(a);
    text(line);
    happened[0]++;
}
#define VLOG(...) log_line(__VA_ARGS__)
#define VRED_ONCE(...) do { static int once_; if (!once_++) log_line(__VA_ARGS__); } while (0)

static struct PnLiveControls live;
#define TEX_LIVE_BOOL(f, def) (atomic_load(&live.f) != 0)
#define TEX_CFG_I32(f, def) 1   // (DM_VK_MSAA_DOWN)
static struct { struct { struct { uint32_t framebufferColorSampleCounts, framebufferDepthSampleCounts; } limits; } props; } V = {{{0xd, 0xf}}};
static int rawview_on(void) { return 1; }
#define g_tc pn_vkb_tex_cache
static smap_ent *map_get(uint64_t s) { return pn_tex_map_get(&g_tc.images, s); }
static pthread_mutex_t g_tmu = PTHREAD_MUTEX_INITIALIZER;

// The pools: each has the number of the Initialize it is at, 0 = it is finalized
enum { POOLS = 6 };
static pool_t *const pools = (pool_t *)0x40000000;   // (their addresses are logged, nothing reads them)
static uint64_t pool_gen[POOLS] = {1, 2, 3, 4, 5, 6}, pool_gens = 6;
static uint64_t nvn_pool_live(const void *pool, unsigned *flags, int *sparse) { return pool ? pool_gen[(const pool_t *)pool - pools] : 0; }

// A device: what it can do with a format is the format's number
static void format_properties(VkPhysicalDevice pd, VkFormat f, VkFormatProperties *p) {
    uint32_t h = (uint32_t)f * 0x9e3779b1u;
    *p = (VkFormatProperties){.optimalTilingFeatures = h % 11 ? ~0u : 0, .bufferFeatures = h % 5 ? ~0u : h % 3 ? VK_FORMAT_FEATURE_UNIFORM_TEXEL_BUFFER_BIT : 0};
}
static int no_fallback(int f) { return 0; }
static void lock(int on) { if (on) pthread_mutex_lock(&g_tmu); else pthread_mutex_unlock(&g_tmu); }
static void unused(void) { abort(); }
static void log_said(const char *line) { log_line("%s", line); }
static int once(void) { return 1; }
static void setup(void) {
    PnVkbTexHost host;
    PnVkbTexDevice dev = {.device = (void *)0x20, .live = &live, .raw_views = rawview_on()};
    for (void (**f)(void) = (void *)&host; f < (void (**)(void))(&host + 1); f++) *f = unused;
    for (PnVkbFn *f = (void *)&dev.fns; f < (PnVkbFn *)(&dev.fns + 1); f++) *f = unused;
    host.log = host.red = log_said, host.red_repeat = once, host.bcn_fallback = no_fallback, host.images.pool_live = nvn_pool_live, host.write_back.lock = lock;
    dev.fns.format_properties = (PnVkbFn)format_properties;
#ifdef NEW
    dev.msaa_down = TEX_CFG_I32(shader.msaa_down, 0), dev.target_samples = V.props.limits.framebufferColorSampleCounts & V.props.limits.framebufferDepthSampleCounts;
#endif
    if (!pn_vkb_tex_init(&host, &dev)) abort();
    atomic_store(&live.tex_memo, true);
}

// ---- INPUTS
#ifdef NEW
#define END() pn_vkb_reg_end()
#define VERSION(id) (pn_vkb_reg_versions()[id])
#define redirty_ids pn_vkb_reg_again
#define late_video pn_vkb_reg_linear
#else
#define END() ((uint32_t)g_gpu_end)
#define VERSION(id) (g_tver ? g_tver[id] : 0)
static void late_video(uint64_t serial, uint32_t vs) {   // (as vka_tex_prepare did)
    for (int id = 0; id < g_ntreg; id++) {
        treg_ent *te = treg_at(id);
        if (te->t.serial == serial) {
            te->t.d.flags |= NVN_TEXTURE_FLAGS_LINEAR;
            if (!te->t.d.stride) te->t.d.stride = vs;
        }
    }
}
#endif
enum { TEXTURES = 200 };
static tex_t textures[TEXTURES];
static vka_img images[TEXTURES];
static uint64_t serials;

// The IDs: a few that are used again and again, others of the same pages and of one more large pool each, and what is none
static int any_id(void) {
    static const int odd[] = {0, -1, -256, 1 << 20, (1 << 20) - 1, (16 << 20) - 1, 16 << 20, 0x7fffffff, (int)0x80000000};
    uint32_t k = below(40);
    int bank = k < 30 ? 0 : (int)below(3) << 20;
    return k == 39 ? odd[below(9)] : bank + 1 + (int)below(k < 25 ? 40 : 3000);
}
static void describe(tex_t *t, vka_img *im) {
    static const int targets[] = {NVN_TEXTURE_TARGET_BUFFER, NVN_TEXTURE_TARGET_BUFFER, NVN_TEXTURE_TARGET_2D, NVN_TEXTURE_TARGET_1D, NVN_TEXTURE_TARGET_2D_MULTISAMPLE, NVN_TEXTURE_TARGET_3D};
    *t = (tex_t){.serial = below(30) ? ++serials : 0, .pool = below(5) ? &pools[below(POOLS)] : NULL, .mem = below(12) ? (uint8_t *)(uintptr_t)(0x10000000ull + ((uint64_t)below(1 << 16) << 8)) : NULL};
    t->d = (nvn_texdesc){.target = targets[below(6)], .format = (int)below(0xA0), .flags = (int)below(0x80), .samples = below(4) ? 0 : 1 << below(4), .width = below(20) ? 1 + below(1 << 16) : 0,
                         .height = 1 + below(4096), .depth = 1 + below(12), .levels = 1 + below(12), .stride = below(2) ? 0 : 256 * below(64), .pkg_block_h = (int)below(6)};
    t->L.size = below(3) ? below(1 << 20) : 0;
    memset(im, 0, sizeof *im);
    im->serial = t->serial, im->mem = t->mem, im->w = t->d.width, im->h = t->d.height, im->depth = t->d.depth, im->layers = below(9), im->levels = t->d.levels, im->usage = below(3) ? below(256) : 0;
    im->f.vk = (int)below(200), im->last_frame = below(100), im->last_fence = below(100);
}
static void seen(const tex_t *t, const view_t *v, int has_v, int img) { put(t->serial); put((uintptr_t)t->mem); put((uint32_t)t->d.flags); put(t->d.stride); put(t->d.format); put(has_v); put(img); if (has_v) for (size_t i = 0; i < sizeof *v; i++) put(((const uint8_t *)v)[i]); }

static void ask(int id) {
    char b[700];
    static const size_t rooms[] = {700, 700, 320, 40, 1};
    size_t room = rooms[below(5)];
    uint64_t addr = 1, bytes = 2; uint32_t elems = 3, texel = 4; int format = 5; VkFormat vk = 6;
    switch (below(11)) {
    case 0: put(vka_tex_id_is_buffer(id)); break;
    case 1: put(vka_tex_id_texel(id, &vk)); put(vk); break;
    case 2: put(vka_tex_id_vkfmt(id)); break;
    case 3:
    case 4:
    case 5: {
        int ok = vka_tex_id_tbuf_rec(id, (int)below(3), (int)below(2), &addr, &bytes, &vk, &texel);
        happened[1] += ok;
        put(ok); put(addr); put(bytes); put(vk); put(texel);
        break; }
    case 6: { int c = vka_tex_id_class_rec(id); happened[2] += c != 0; put(c); break; }
    case 7: put((uint32_t)vka_tex_id_target(id)); break;
    case 8: { int ok = vka_tex_id_buffer(id, &addr, &elems, &format); happened[3] += ok; put(ok); put(addr); put(elems); put(format); break; }
    case 9: vka_tex_id_desc(id, b, room); text(b); break;
    case 10: vka_tex_id_peek(id, b, room); text(b); break;
    }
}
static void step(void) {
    uint32_t k = below(TEXTURES), what = below(100);
    tex_t *t = &textures[k];
    if (what < 6) {
        if (t->serial) pn_tex_map_del(&g_tc.images, t->serial);
        describe(t, &images[k]);
    } else if (what < 12) {   // its image is made, or refused
        if (t->serial) pn_tex_map_put(&g_tc.images, t->serial, below(5) ? &images[k] : NULL);
    } else if (what < 26) {
        view_t v = {.set_levels = below(2), .set_layers = below(2), .set_format = below(2), .set_target = below(2), .set_swizzle = below(2), .dsmode = below(4), .target = below(2) ? NVN_TEXTURE_TARGET_BUFFER : below(10),
                    .base_level = below(5), .nlevels = below(9), .format = below(0xA0), .min_layer = below(6), .nlayers = below(70)};
        (below(4) ? gpb_reg_tex : gpb_reg_image)(any_id(), below(9) ? t : NULL, below(3) ? NULL : &v);
    } else if (what < 27) {
        uint32_t p = below(POOLS);
        pool_gen[p] = below(2) ? 0 : ++pool_gens;
    } else if (what < 28) {
        pthread_mutex_lock(&g_tmu);
        uint32_t n = redirty_ids(&images[k]);
        happened[4] += n;
        put(n);
        if (below(20) == 0) late_video(t->serial, below(9000));
        pthread_mutex_unlock(&g_tmu);
    } else if (what < 29) {   // a submission begins
        for (uint32_t id; pn_vkb_pool_next(&id);) put(id);
    } else if (what < 30) {   // a frame is captured
        if (below(20)) return;
        tex_t c; view_t v; uint8_t has_v, img; int n = 0, id = -7;
        for (int i = -1; i <= n; i++) if (vka_cap_treg(i, &c, &v, &has_v, &img, &n, &id)) put(id), seen(&c, &v, has_v, img), happened[5]++;
        put(n); put(id);
    } else if (what < 31) {
        if (below(8) == 0) atomic_store(&live.tex_memo, below(4) != 0);
        put(END());
    } else if (what < 35) {
        int id = any_id();
        if (id > 0 && id < 1 << 20) put(VERSION(id));
        pthread_mutex_lock(&g_tmu);
        const treg_ent *e = treg_lookup(id);
        seen(&e->t, &e->v, e->has_v, e->img); put(e->pgen); put(treg_dead(id, e) != 0);
        pthread_mutex_unlock(&g_tmu);
    } else ask(any_id());
}

static uint64_t now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000 + (uint64_t)t.tv_nsec; }
#define TIME(what, n, call) do { uint64_t best = ~0ull; for (int r = 0; r < 7; r++) { uint64_t t0 = now(); for (int i = 0; i < (n); i++) { call; } uint64_t t1 = now() - t0; if (t1 < best) best = t1; } printf("%-34s %6.1f ns\n", what, (double)best / (n)); } while (0)
static void times(void) {
    uint64_t a, b; VkFormat f; uint32_t x;
    static volatile int out;
    tex_t t = {.serial = 1, .mem = (uint8_t *)0x1000, .d = {.target = NVN_TEXTURE_TARGET_BUFFER, .format = 0x25, .width = 4096}};
    for (int id = 1; id <= 4096; id++) t.serial = (uint64_t)id, gpb_reg_tex(id, &t, NULL);
    pn_tex_map_put(&g_tc.images, 7, &images[0]);
    for (uint32_t id; pn_vkb_pool_next(&id);) {}
    TIME("is_buffer", 2000000, out += vka_tex_id_is_buffer(1 + i % 512));
    TIME("class, kept", 2000000, out += vka_tex_id_class_rec(1 + i % 512));
    TIME("texel buffer, kept", 2000000, out += vka_tex_id_tbuf_rec(1 + i % 128, 0, 0, &a, &b, &f, &x));
    TIME("registered and asked anew", 200000, gpb_reg_tex(1 + i % 512, &t, NULL); out += vka_tex_id_class_rec(1 + i % 512));
    TIME("texel", 2000000, out += vka_tex_id_texel(1 + i % 512, &f));
    TIME("all slots of an image, 4096 IDs", 2000, pthread_mutex_lock(&g_tmu); out += (int)redirty_ids(&images[0]); pthread_mutex_unlock(&g_tmu));
}
int main(int argc, char **argv) {
    setup();
    if (argc > 1) { times(); return 0; }
    for (int i = 0; i < TEXTURES; i++) describe(&textures[i], &images[i]);
    for (int i = 0; i < 600000; i++) {
        step();
        if (i % 60000 == 59999) printf("%d: %016llx\n", i / 60000, (unsigned long long)sum);
    }
    printf("%u lines, %u texel buffers, %u classes, %u buffers, %u slots written again, %u registrations captured\n", happened[0], happened[1], happened[2], happened[3], happened[4], happened[5]);
}
