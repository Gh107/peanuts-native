// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What the diagnostics cut out of vka_draw.c use of the replay, small enough to run without one (generate.py)
#define _GNU_SOURCE
#include <float.h>
#include <math.h>
#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#define PN_HAS_RT_CONFIG 1
#include "nvn.h"
#include "pn_engine_config.h"
#include "vka_bind.h"
#include "vka_gkey.h"

// The configuration and the log
static struct PnEngineConfig cfg;
static struct PnLiveControls live;
static uint64_t flags, frame;
static const char *table = "";   // DM_VK_TEX_STATS_TABLE
static struct PnLiveControls *vka_rt_live(void) { return &live; }
static const struct PnEngineConfig *vka_rt_cfg(void) { return &cfg; }
static uint64_t vka_rt_debug_flags(void) { return flags; }
static const char *vka_rt_str(uint32_t id) { return ""; }
static size_t vka_rt_live_str(uint32_t id, char *out, size_t n) {
    snprintf(out, n, "%s", table);
    return strlen(out);
}
uint64_t vka_frame(void) { return frame; }
#define VLOG(...) (printf(__VA_ARGS__), printf("\n"))
#define DRAW_DBG(mask) ((vka_rt_debug_flags() & (uint64_t)(mask)) != 0)
#define LIVE(f) atomic_load_explicit(&live.f, memory_order_relaxed)
#define DRAW_LIVE_BOOL(f, def) ((int)LIVE(f))
#define DRAW_LIVE_I32(f, def) ((int)LIVE(f))
#define DRAW_LIVE_U32(f, def) ((uint32_t)LIVE(f))
static uint64_t draw_log_from(void) { return LIVE(log_from_frame); }
static int draw_log_lines(int def) { return LIVE(log_lines_limit) >= 0 ? LIVE(log_lines_limit) : def; }

// Guest memory: a few buffers
static struct { uint64_t addr; size_t n; uint8_t bytes[4096]; } mem[16];
static int nmem;
static void put(uint64_t addr, const void *p, size_t n) {
    int i = 0;
    while (i < nmem && mem[i].addr != addr) i++;
    if (i == nmem) nmem++;
    mem[i].addr = addr;
    mem[i].n = n;
    memcpy(mem[i].bytes, p, n);
}
static int cpu_read(uint64_t addr, void *out, size_t n) {
    for (int i = 0; i < nmem; i++) {
        if (addr < mem[i].addr || addr - mem[i].addr + n > mem[i].n) continue;
        memcpy(out, mem[i].bytes + (addr - mem[i].addr), n);
        return 1;
    }
    return 0;
}

// Vulkan: a buffer is the address of its bytes, a copy runs at once
typedef struct buffer *VkBuffer;
typedef struct view *VkImageView;
typedef void *VkCommandBuffer;
typedef uint64_t VkDeviceSize;
typedef struct { VkBuffer buffer; VkDeviceSize offset, range; } VkDescriptorBufferInfo;
typedef struct { VkDeviceSize src, dst, size; } VkBufferCopy;
typedef struct { VkBuffer buf; VkDeviceSize off; uint8_t *ptr; } vka_span;
enum { VK_DESCRIPTOR_TYPE_STORAGE_BUFFER = 7 };
static uint64_t placed_buffer;   // what every guest address is placed in
static uint64_t vka_addr_run(uint64_t addr, uint64_t n, VkBuffer *b, VkDeviceSize *o) {
    *b = (VkBuffer)placed_buffer;
    return placed_buffer != 0;
}
static int vka_addr(uint64_t addr, uint64_t n, VkBuffer *b, VkDeviceSize *o, void *bda) {
    *b = (VkBuffer)addr;
    *o = 0;
    return 1;
}
static int vka_static(VkDeviceSize n, VkDeviceSize align, vka_span *out) {
    out->ptr = calloc(1, n);
    out->buf = (VkBuffer)out->ptr;
    return 1;
}
static void vka_barrier(VkCommandBuffer cb) {}
static void copy_now(VkCommandBuffer cb, VkBuffer from, VkBuffer to, int n, const VkBufferCopy *c) {
    cpu_read((uint64_t)from + c->src, (uint8_t *)to + c->dst, c->size);
}
static struct { void (*vkCmdCopyBuffer)(VkCommandBuffer, VkBuffer, VkBuffer, int, const VkBufferCopy *); } vk = {copy_now};

// Placed segments, and what waits for a submission's fence
static struct { uint64_t lo, hi; } chunk[200];
static int nchunk;
static int vka_mem_chunks(uint64_t *lo, uint64_t *hi, uint64_t *bda, int max) {
    for (int i = 0; i < nchunk; i++) {
        lo[i] = chunk[i].lo;
        hi[i] = chunk[i].hi;
    }
    return nchunk;
}
static struct { void (*fn)(void *); void *arg; } after[32];
static int nafter;
static void vka_after(uint64_t fence, void (*fn)(void *), void *arg) {
    after[nafter].fn = fn;
    after[nafter++].arg = arg;
}
static void submission_done(void) {
    for (int i = 0; i < nafter; i++) after[i].fn(after[i].arg);
    nafter = 0;
}

// Textures, driver segments and modules
typedef struct { uint64_t serial; struct { int target, format, width, height, depth, levels; } d; void *mem; } tex_t;
typedef struct { uint64_t serial; void *mem; uint32_t w, h, layers, levels; int inited, gpu_owned, track; } vka_img;
typedef struct { uint64_t key; } vka_shader;
static void *g_cb;
static vka_img an_image = {.inited = 1, .gpu_owned = 0, .track = 2};
static int scanned[64], nscanned;
static vka_img *vka_tex_id_img(int id, void *cb) { return &an_image; }
static void vka_tex_id_peek(int id, char *b, size_t n) { snprintf(b, n, "texture %d", id); }
static void vka_tex_id_desc(int id, char *b, size_t n) { snprintf(b, n, "described %d", id); }
void vka_samp_peek(int id, char *b, size_t n) { snprintf(b, n, "sampler %d", id); }
static int vka_texstats_room(void) { return 1; }
static int vka_texstats_desc_new(uint64_t frag, int binding, int id) { return 1; }
static int vka_texstats_table_new(int id) {
    for (int i = 0; i < nscanned; i++) if (scanned[i] == id) return 0;
    scanned[nscanned++] = id;
    return 1;
}
size_t vka_drv_size(int bank) { return 64; }
void vka_drv_fill(const vka_bstate *s, int stage, int bank, int pool, uint8_t *out) {
    for (uint32_t i = 0; i < 16; i++) {
        uint32_t v = 100 + i;
        memcpy(out + 4 * i, &v, 4);
    }
}
int vka_mod_off(uint64_t addr, const char **name, uint64_t *off) {
    if (addr < 0x1000) return 0;
    *name = "main";
    *off = addr - 0x1000;
    return 1;
}

// Counters and the clock the diagnostics read
static uint64_t clock_ns, g_disp_settled, g_disp_saved, vka_disp_cleared;
static uint64_t ss_now(void) { return clock_ns; }
// ---- draws ----
// What draw_body has at hand where it logs a draw
typedef struct { uint32_t fmt, offset, stream; } va_st;
typedef struct { uint32_t stride, divisor; } vs_st;
typedef struct {
    struct { uint32_t cull, front; } poly;
    uint32_t nattr;
    va_st attr[16];
    vs_st stream[16];
    struct { uint64_t address, size; } vbuf[16];
} ds_t;
typedef struct { uint8_t fcomp[8]; } fs_t;
typedef struct { int32_t prim, first, count, instances; } p_draw;
typedef struct { int32_t prim, itype, count, base_vertex, instances; uint64_t ibuf; } p_draw_idx;
static struct {
    struct { float x, y, width, height, minDepth, maxDepth; } vp;
    struct { struct { int32_t x, y; } offset; struct { uint32_t width, height; } extent; } sc;
    uint32_t cull, ff, dt, dw, dc, stt, dbe, rd;
    float db[3];
} DY;
static struct { uint32_t ncolor; int cf[8]; } R;
static uint32_t g_rtl_d, g_zpart_d;
static int g_rtl_pass = 1;
static uint64_t vka_n_rp = 12;
static int rtl_room(void) { return 1; }
