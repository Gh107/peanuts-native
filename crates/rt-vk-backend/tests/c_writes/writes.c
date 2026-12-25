// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The replay around what is written into textures' storage and into block-compressed aliases, small enough to run without one, and what happens in it (generate.py)
#define _GNU_SOURCE
#define PN_HAS_RT_MEMORY 1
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
#include <vulkan/vulkan_core.h>
#include "nvn_obj.h"
#include "pn_engine_config.h"
#include "pn_gpu_hal.h"
#include "pn_memory.h"
#ifdef NEW
#include "pn_nvn.h"
#endif
#include "pn_texture.h"
#include "pn_vk_backend.h"
#include "vka_sparse_plain.h"
#include "../tex/nvn_deswizzle.h"
typedef PnFormatPlan vka_fmt;

static uint64_t seed, sum = 0xcbf29ce484222325;
static uint32_t below(uint32_t n) { seed ^= seed << 13, seed ^= seed >> 7, seed ^= seed << 17; return (uint32_t)((seed >> 20) % n); }
static void put(uint64_t w) { sum = (sum ^ w) * 0x9e3779b97f4a7c15; sum ^= sum >> 32; }
static int step_now, traced = -1;
static uint32_t happened[32];   // what the inputs reached
static void log_line(const char *format, ...) {
    char text[512];
    va_list a;
    va_start(a, format);
    vsnprintf(text, sizeof text, format, a);
    va_end(a);
    if (step_now == traced) fprintf(stderr, "    %s\n", text);
    for (char *s = text; *s; s++) put((uint8_t)*s);
    happened[0]++;
}
#define VLOG(...) log_line(__VA_ARGS__)
#define VRED(...) log_line(__VA_ARGS__)
#define VRED_ONCE(...) do { static int once_; if (!once_++) log_line(__VA_ARGS__); } while (0)

// The configuration
static struct PnLiveControls live;
#define TEX_LIVE_U32(f, def) atomic_load(&live.f)
#define TEX_LIVE_BOOL(f, def) (atomic_load(&live.f) != 0)
#define TEX_LIVE_F32(f, def) (((union { uint32_t w; float f; }){atomic_load(&live.f)}).f)
static struct { struct { struct { uint64_t minStorageBufferOffsetAlignment; uint32_t maxStorageBufferRange, maxComputeWorkGroupCount[3]; } limits; } props; } V = {{{64, 1 << 19, {4096, 1, 1}}}};
static int follow_sparse = 1, flush_key, all_layers = 1;
#define TEX_CFG_BOOL(f, def) follow_sparse
#define DM_GAME_TEX_FLUSH_UPLOAD flush_key
static int tex_sparse_plain_all_on(void) { return all_layers; }
#define IM_GAME_SAMPLES(im) ((im)->d.samples > 1 ? (uint32_t)(im)->d.samples : (im)->samples)   // vka.h's
#define vka_bcn_is_nvn(f) ((f) >= 0x41 && (f) <= 0x50)

// Frames and fences; what waits for the GPU is done at once when it is behind `done`
static uint64_t frame = 1, last = 1, done;
static uint64_t vka_frame(void) { return frame; }
static uint64_t vka_done(void) { return done; }
static uint64_t vka_fence_last(void) { return last; }
static uint64_t vka_retire_fence(void) { return last; }
static struct { uint64_t fence; void (*end)(void *); void *arg; } waits[1 << 12];
static int nwaits;
static void vka_after(uint64_t fence, void (*end)(void *), void *arg) {
    put(1); put(fence); put(((vka_img *)arg)->serial);
    if (nwaits == sizeof waits / sizeof *waits) abort();
    waits[nwaits++] = (typeof(*waits)){fence, end, arg};
}
static void finished(uint64_t to) {
    done = to;
    int k = 0;
    for (int i = 0; i < nwaits; i++) if (waits[i].fence <= done) waits[i].end(waits[i].arg); else waits[k++] = waits[i];
    nwaits = k;
}

// The game's memory: `space`, some pages of which it has not mapped (they can be read here all the same)
enum { PLACES = 14, PLACE = 1 << 20, SPACE = PLACES * PLACE };
static uint8_t *space;
static uint64_t unmapped_at, unmapped_to;
static uint64_t dm_guest_unmapped(uintptr_t a, size_t n) { return a < unmapped_to && a + n > unmapped_at; }
static void dm_guest_write_prepare(void *at, size_t n) { put(2); put((uintptr_t)at); put(n); }
enum { POOLS = 3 };
static pool_t *pools;   // (at an address of their own, for log lines name it)
static uint64_t pool_gen[POOLS] = {1, 2, 3}, pool_gens = 3, pools_gone;
static unsigned pool_flag[POOLS];
static uint64_t nvn_pool_live(const void *pool, unsigned *flags, int *sparse) {
    if (!pool) return 0;
    size_t i = (size_t)((const pool_t *)pool - pools);
    if (flags) *flags = pool_flag[i];
    if (sparse) *sparse = 0;
    return pool_gen[i];
}
static uint64_t nvn_pool_fin(void) { return pools_gone; }
static int pools_used;
static void nvn_pool_use(int on) { pools_used += on ? 1 : -1; }
int nvn_ft_tracked(uint64_t serial) { return serial % 3 == 0; }

// Where the GPU has addresses: `space` in segments, some of which are placed only when it is asked for
enum { SEGMENT = 3 << 19, SEGMENTS = SPACE / SEGMENT + 1 };
static uint32_t placed = ~0u;
static uint64_t vka_addr_run(uint64_t addr, uint64_t n, VkBuffer *buf, VkDeviceSize *off) {
    uint64_t at = addr - (uintptr_t)space, k = at / SEGMENT, left = (k + 1) * SEGMENT - at;
    if (at >= SPACE || !(placed >> k & 1)) return 0;
    *buf = (VkBuffer)(uintptr_t)(0x900 + k), *off = at % SEGMENT;
    return n < left ? n : left;
}
static int vka_addr(uint64_t addr, uint64_t n, VkBuffer *buf, VkDeviceSize *off, VkDeviceAddress *bda) {
    VkBuffer b; VkDeviceSize o;
    if (vka_addr_run(addr, n, &b, &o) < n || !n) return 0;
    if (buf) *buf = b;
    if (off) *off = o;
    return 1;
}
void gpb_pool_need(const void *at, uint64_t n, const char *why) {
    put(13); put((uintptr_t)at); put(n); log_line("%s", why);
    happened[11]++;
    uint32_t p = below(9);   // meanwhile the game may end a pool
    if (p < POOLS) pool_gen[p] = 0, pools_gone++;
    if (below(3)) placed = ~0u;   // (or there is no memory for it)
}
void vka_mem_describe(uint64_t addr, char *out, size_t n) { snprintf(out, n, "%d segments, asked for %llx", SEGMENTS, (unsigned long long)addr); }
static void vka_shadow_note_write(uint64_t addr, uint64_t n) { put(14); put(addr); put(n); }
static void vka_tex_gw_opaque(uint64_t addr, uint64_t n) { put(15); put(addr); put(n); }
static int vka_shadow_on(void) { return 0; }
static int vka_gate_pending(void) { return 0; }
enum { VKA_WB_LEVELS_LOST = 3 };
static _Atomic uint64_t vka_swbcn_n[8];

// The command buffer
#define CMD ((VkCommandBuffer)0x40)
static uint8_t staging[1 << 23];
static size_t staged;
static int no_staging;
static void barrier(VkCommandBuffer cb) { put(3); put((uintptr_t)cb); happened[1]++; if (step_now == traced) fprintf(stderr, "    barrier\n"); }
#define vka_barrier(cb) barrier(cb)
typedef struct { VkBuffer buf; VkDeviceSize off; void *ptr; } vka_span;
static int vka_scratch(VkDeviceSize n, VkDeviceSize align, vka_span *s) {
    put(4); put(n); put(align);
    if (no_staging || n > sizeof staging / 2) { happened[2]++; return 0; }
    if (staged + n > sizeof staging) staged = 0;
    *s = (vka_span){(VkBuffer)0x50, staged, staging + staged};
    staged += (n + 15) & ~(size_t)15;
    return 1;
}
static void copy_buffer(VkCommandBuffer cb, VkBuffer b, VkImage i, VkImageLayout l, uint32_t n, const VkBufferImageCopy *r) {
    put(5); put((uintptr_t)cb); put((uintptr_t)b); put((uintptr_t)i); put(l); put(n);
    for (const uint32_t *w = (const void *)r; w < (const uint32_t *)(r + n); w++) put(*w);
    for (uint32_t k = 0; k < 64; k++) put(staging[(r->bufferOffset + k * 7) % sizeof staging]);
    happened[3]++;
    if (step_now == traced) fprintf(stderr, "    buffer to image %p level %u at %d %d of %u %u\n", (void *)i, r->imageSubresource.mipLevel, r->imageOffset.x, r->imageOffset.y, r->imageExtent.width, r->imageExtent.height);
}
static void copy_image(VkCommandBuffer cb, VkImage a, VkImageLayout la, VkImage b, VkImageLayout lb, uint32_t n, const VkImageCopy *r) {
    put(6); put((uintptr_t)cb); put((uintptr_t)a); put(la); put((uintptr_t)b); put(lb); put(n);
    for (const uint32_t *w = (const void *)r; w < (const uint32_t *)(r + n); w++) put(*w);
    happened[4]++, happened[5] += n > 1;
    if (step_now == traced) fprintf(stderr, "    image %p to %p, %u regions, the first level %u %u %u\n", (void *)a, (void *)b, n, r->srcSubresource.mipLevel, r->extent.width, r->extent.height);
}
static VkCommandBuffer vka_rp_cb(void) { return CMD; }
static void copy_back(VkCommandBuffer cb, VkImage i, VkImageLayout l, VkBuffer b, uint32_t n, const VkBufferImageCopy *r) {
    put(16); put((uintptr_t)cb); put((uintptr_t)i); put(l); put((uintptr_t)b); put(n);
    for (const uint32_t *w = (const void *)r; w < (const uint32_t *)(r + n); w++) put(*w);
    happened[12]++;
}
// The pass that packs levels: its objects, and what is bound when it is dispatched
static VkResult make_any(VkDevice d, const void *info, const VkAllocationCallbacks *a, uint64_t *o) { static uint64_t made = 0x5000; *o = ++made; return VK_SUCCESS; }
static void destroy_any(VkDevice d, uint64_t o, const VkAllocationCallbacks *a) {}
static int compile_any(const void *info, bool in_frame, const int *stop, uint64_t *pipe, uint64_t *ns) { *pipe = 0x6000, *ns = 0; return 0; }
static uint64_t set_of(uint64_t layout) { static uint64_t n; return ++n % 31 ? 0x7000 + n : 0; }   // now and then a submission has none left
static void sets_written(VkDevice d, uint32_t n, const VkWriteDescriptorSet *w, uint32_t nc, const VkCopyDescriptorSet *c) {
    for (; n--; w++) for (uint32_t k = 0; k < w->descriptorCount; k++) { put(17); put(w->dstBinding + k); put((uintptr_t)w->pBufferInfo[k].buffer); put(w->pBufferInfo[k].offset); put(w->pBufferInfo[k].range); }
}
static void bind_pipe(VkCommandBuffer cb, VkPipelineBindPoint p, VkPipeline v) { put(18); }
static void bind_sets(VkCommandBuffer cb, VkPipelineBindPoint p, VkPipelineLayout l, uint32_t first, uint32_t n, const VkDescriptorSet *s, uint32_t nd, const uint32_t *d) { put(19); put(n); }
static void push(VkCommandBuffer cb, VkPipelineLayout l, VkShaderStageFlags s, uint32_t off, uint32_t n, const void *w) { put(20); for (uint32_t i = 0; i < n / 4; i++) put(((const uint32_t *)w)[i]); }
static void dispatch(VkCommandBuffer cb, uint32_t x, uint32_t y, uint32_t z) { put(21); put(x); put(y); put(z); happened[13]++; }
static void stage_barrier(VkCommandBuffer cb, VkPipelineStageFlags a, VkPipelineStageFlags b, VkDependencyFlags f, uint32_t n, const VkMemoryBarrier *m, uint32_t nb, const VkBufferMemoryBarrier *bb, uint32_t ni, const VkImageMemoryBarrier *i) { put(22); put(a); put(b); }
static void pipeline_changed(void) { put(23); }
static void destroy_view(VkDevice d, VkImageView v, const VkAllocationCallbacks *a) { put(7); put((uintptr_t)v); }
static void destroy_image(VkDevice d, VkImage i, const VkAllocationCallbacks *a) { put(8); put((uintptr_t)i); }
static const struct { PFN_vkCmdCopyBufferToImage vkCmdCopyBufferToImage; PFN_vkCmdCopyImage vkCmdCopyImage; PFN_vkCmdCopyImageToBuffer vkCmdCopyImageToBuffer; } vk = {copy_buffer, copy_image, copy_back};
static void vka_imem_free(vka_imem *m) { put(9); put((uintptr_t)m->dm); }
static void vks_free(vks_img *s) {}
static void vks_va_give(uint64_t n) {}
static int mem_lifetime(void) { return 0; }
static int32_t holds_serial(size_t object, uint64_t serial) { return 1; }

static uint64_t g_reup;
static _Atomic uint64_t g_up_bytes;
static _Atomic int vka_rb_track;
static _Thread_local int t_no_wr_stamp;
static uint32_t read_backs;   // counted, not where between the log lines
static void rb_written_locked(vka_img *im) { read_backs += (uint32_t)im->serial; }
static PnTexGw *ledger;
static PnTexGw *gw_get(void) { return ledger; }
enum { GML_N = 2 };
static struct { int used; } g_gml[GML_N];
static int g_gml_init = 1;
int nvn_tex_mirror_t2t(const tex_t *s, unsigned sl, unsigned ss, const NVNcopyRegion *sr, const tex_t *d, unsigned dl, unsigned ds, const NVNcopyRegion *dr) {   // nvn_texture.c's
    PnTexStored from = {s->d, s->L, s->mem, sl, ss, {sr->xoffset, sr->yoffset, sr->zoffset}, {sr->width, sr->height, sr->depth}};
    PnTexStored to = {d->d, d->L, d->mem, dl, ds, {dr->xoffset, dr->yoffset, dr->zoffset}, {dr->width, dr->height, dr->depth}};
    return pn_tex_mirror_copy(&from, &to, dm_guest_write_prepare) ? 0 : -1;
}
// An image that is encoded as ASTC made uncompressed: a stand-in, for that stays C
static int astc_demote_locked(vka_img *im, VkCommandBuffer cb, const char *why, int again, uint32_t flags, int whole_pool, VkImage *oi, VkFormat *ovk, VkImageUsageFlags *ou, int *oin) {
    put(10); put(im->serial); put((uintptr_t)cb); put((uint64_t)again); put(flags); put((uint64_t)whole_pool); log_line("%s", why);
    happened[6]++;
    if (im->serial % 5 == 0) return 0;
    im->astc_transcode = 0;
    if (im->serial % 5 < 3) im->f.vk = VK_FORMAT_R8G8B8A8_UNORM, im->f.bw = im->f.bh = 1, im->f.bpb = 4;
    *oi = im->img, *oin = 1;
    return 1;
}
static vka_img *live_first(const uint8_t *mem, int *k), *live_next(const vka_img *im, const uint8_t *mem, int *k);
static int compressed(const vka_fmt *f);
enum { ST_FILL = PnTexContent_Fill, ST_TRACK = PnTexContent_Track };

// ---- INPUTS
static void astc_demote_fill_locked(vka_img *im, VkCommandBuffer cb, const char *why, VkImage oi, VkFormat ovk, VkImageUsageFlags ou, int oin) { put(11); put(im->serial); put((uintptr_t)oi); put((uint64_t)oin); im->inited = 1; }
#ifdef NEW
#define EPOCH g_tc.follow_epoch
#define COUNTS g_tc.follow_counts
#define gone pn_vkb_tex_pool_gone
#define ends pn_vkb_tex_follow_ends
#define again pn_vkb_tex_read_again
static void log_said(const char *line) { log_line("%s", line); }
#else
#define EPOCH g_tf_epoch
#define COUNTS g_tf_n
#define gone img_pool_dead
#define ends tf_skip_locked
#define again redo_add_locked
static void log_said(const char *line) { log_line("%s", line); }
#endif
static int scratch(uint64_t n, uint64_t align, PnVkbKeptMemory *out) {
    vka_span s;
    if (!vka_scratch(n, align, &s)) return 0;
    *out = (PnVkbKeptMemory){(uintptr_t)s.buf, s.off, s.ptr};
    return 1;
}
static void said_barrier(void *cb, const char *file, int line) { barrier(cb); }
static void unused(void) { abort(); }
static int red_once(void) { return 1; }
static void setup(void) {
    PnVkbTexHost host;
    PnVkbTexDevice dev = {.device = (void *)0x20, .live = &live};
    for (void (**f)(void) = (void *)&host; f < (void (**)(void))(&host + 1); f++) *f = unused;
    for (PnVkbFn *f = (void *)&dev.fns; f < (PnVkbFn *)(&dev.fns + 1); f++) *f = unused;
    host.log = host.red = log_said, host.red_repeat = red_once, host.frame = vka_frame, host.after = (void *)vka_after, host.retire_fence = vka_retire_fence;
    host.images.fence_last = vka_fence_last, host.images.sparse_give = vks_va_give, host.images.pool_live = nvn_pool_live, host.images.pools_gone = nvn_pool_fin;
    host.lifetime = (PnVkbLifetimeHost){vka_done, vka_imem_free, vks_free, mem_lifetime, holds_serial};
    dev.fns.destroy_image_view = (PnVkbFn)destroy_view, dev.fns.destroy_image = (PnVkbFn)destroy_image;
    host.barrier = said_barrier, host.upload.scratch = scratch, host.compile = compile_any, host.descriptor_set = set_of, host.pipeline_changed = pipeline_changed, host.storage_written = vka_shadow_note_write;
    dev.storage_buffer_align = V.props.limits.minStorageBufferOffsetAlignment;
    dev.fns.create_set_layout = dev.fns.create_pipeline_layout = dev.fns.create_shader = (PnVkbFn)make_any, dev.fns.destroy_shader = dev.fns.destroy_set_layout = dev.fns.destroy_pipeline_layout = (PnVkbFn)destroy_any;
    dev.fns.update_sets = (PnVkbFn)sets_written, dev.fns.cmd_bind_pipeline = (PnVkbFn)bind_pipe, dev.fns.cmd_bind_sets = (PnVkbFn)bind_sets, dev.fns.cmd_push_constants = (PnVkbFn)push, dev.fns.cmd_dispatch = (PnVkbFn)dispatch;
    dev.fns.cmd_pipeline_barrier = (PnVkbFn)stage_barrier, dev.fns.cmd_copy_image_to_buffer = (PnVkbFn)copy_back, dev.fns.cmd_push_set = NULL;
#ifdef NEW
    host.describe_memory = vka_mem_describe, host.gpu_writes = vka_tex_gw_opaque, host.images.placed = (void *)vka_addr;
    host.write_back = (PnVkbWriteBackHost){tex_lock, tex_written, (void *)vka_addr_run, gpb_pool_need, tex_may_wait, (void *)vka_rp_cb, &vka_swbcn_n[VKA_WB_LEVELS_LOST]};
    dev.storage_buffer_range = V.props.limits.maxStorageBufferRange, dev.max_groups = V.props.limits.maxComputeWorkGroupCount[0];
    host.writes = (PnVkbWriteHost){dm_guest_unmapped}, host.before_store = dm_guest_write_prepare;
    dev.fns.cmd_copy_buffer_to_image = (PnVkbFn)copy_buffer, dev.fns.cmd_copy_image = (PnVkbFn)copy_image;
#endif
    if (!pn_vkb_tex_init(&host, &dev)) abort();
}

enum { TEXTURES = 60, IDS = 40, SOURCE = 1 << 22 };
static tex_t textures[TEXTURES];
static uint8_t *source;
static uint64_t serials, handles = 0x100;
static uint64_t bytes_hash(const uint8_t *p, uint64_t n) { uint64_t h = n, w; for (; n >= 8; p += 8, n -= 8) { memcpy(&w, p, 8); h = (h ^ w) * 0x9e3779b97f4a7c15; h ^= h >> 29; } for (; n; n--) h = (h ^ *p++) * 0x100000001b3; return h; }
static vka_img *image_of(const tex_t *t) { const PnTexMapEnt *e = t->serial ? pn_tex_map_get(&g_tc.images, t->serial) : NULL; return e ? e->im : NULL; }

// A texture: an uncompressed one, or the one of the same storage whose blocks are its texels
static void describe(tex_t *x) {
    static const struct { int format; uint8_t block, bytes; } kinds[] = {{0x25, 1, 4}, {0x2f, 1, 16}, {0x17, 1, 8}, {0x4d, 4, 16}, {0x42, 4, 8}, {0x2f, 1, 16}, {0x4d, 4, 16}};
    uint32_t k = below(7), size = below(3), place = below(PLACES);
    x->pool = below(12) ? &pools[place % POOLS] : NULL;
    x->mem = below(40) ? space + place * PLACE + (below(10) == 0) * 512 : NULL;
    x->d = (nvn_texdesc){.target = below(4) ? NVN_TEXTURE_TARGET_2D : below(5) ? NVN_TEXTURE_TARGET_2D_ARRAY : NVN_TEXTURE_TARGET_3D, .format = kinds[k].format, .width = 32u << size, .height = 32, .depth = 1, .levels = below(4) ? 3 : 1 + below(5)};
    if (kinds[k].block == 1 && below(4)) x->d.width = 8u << size, x->d.height = 8;
    if (x->d.target != NVN_TEXTURE_TARGET_2D) x->d.depth = 1 + below(3);
    if (below(12) == 0) x->d.width -= 1 + below(3);
    if (below(8) == 0) x->d.flags |= NVN_TEXTURE_FLAGS_SPARSE;
    if (below(10) == 0) x->d.flags |= below(3) ? NVN_TEXTURE_FLAGS_LINEAR : NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET, x->d.stride = below(3) ? 0 : below(2) ? 32768 : 4096, x->d.levels = 1;
    if (below(30) == 0) x->d.samples = 4;
    if (below(4) == 0) {   // a colour target with levels of its own, of texels down to one byte
        static const int formats[] = {0x01, 0x0d, 0x25, 0x29, 0x2e};
        x->d = (nvn_texdesc){.target = NVN_TEXTURE_TARGET_2D, .format = formats[below(5)], .width = 1 + below(290), .height = 1 + below(290), .depth = 1, .levels = 1 + below(6)};
        if (below(3) == 0) x->d.pkg_block_h = 1 + below(5);
        while (x->d.levels > 1 && !((x->d.width | x->d.height) >> (x->d.levels - 1))) x->d.levels--;
    }
    const tex_t *y = &textures[below(TEXTURES)];
    int bw, bh, bytes = pn_tex_block(y->d.format, &bw, &bh);
    if (y->serial && y != x && below(3)) {   // one another has something to do with: its blocks as texels or its texels as blocks, or one like it elsewhere
        nvn_texdesc d = y->d;
        if (below(3) == 0) x->d = d;
        else if (bytes >= 8 && y->mem) {
            d.width = bw > 1 ? (d.width + 3) / 4 : d.width * 4 - below(4) * (below(9) == 0), d.height = bw > 1 ? (d.height + 3) / 4 : d.height * 4;
            d.format = bw > 1 ? bytes == 16 ? 0x2f : 0x17 : bytes == 16 ? 0x4d : 0x42;
            if (d.width <= 128 && d.height <= 128) x->d = d, x->mem = y->mem, x->pool = y->pool;
        }
    }
    for (bool newer = below(6) == 0; pn_tex_layout(&x->d, newer, &x->L), x->L.size > PLACE; ) x->d.width = (x->d.width + 1) / 2, x->d.height = (x->d.height + 1) / 2;
}
// Whether an image of texels is over the storage of t, and one of texels made there now leaves none that is encoded as ASTC: the C made such a one uncompressed when the GPU wrote the texels, which left
// it without content (../image_content.rs)
static bool texels_over(const tex_t *t, bool texels) {
    int bw, bh, k; bool any = false;
    for (vka_img *o = t->mem ? live_first(t->mem, &k) : NULL; o; o = live_next(o, t->mem, &k)) {
        int bytes = pn_tex_block(o->d.format, &bw, &bh);
        if (bw == 1) any = true;
        else if (texels && o->astc_transcode) o->astc_transcode = 0, o->f.bpb = (uint8_t)bytes;
    }
    return any;
}
static vka_img *make_image(const tex_t *t) {
    vka_img *im = calloc(1, sizeof *im);
    int bw, bh;
    im->serial = t->serial, im->mem = t->mem, im->d = t->d, im->L = t->L, im->refs = 1, im->pool = t->pool, im->pgen = nvn_pool_live(t->pool, NULL, NULL), im->pfin = pools_gone;
    im->img = (VkImage)(uintptr_t)++handles, im->m = (vka_imem){.dm = (VkDeviceMemory)(uintptr_t)++handles, .size = t->L.size, .z = below(40) == 0};
    im->w = t->d.width, im->h = t->d.height, im->depth = 1, im->layers = t->d.depth, im->levels = t->d.levels, im->samples = 1, im->aspect = VK_IMAGE_ASPECT_COLOR_BIT;
    im->f.bpb = (uint8_t)pn_tex_block(t->d.format, &bw, &bh), im->f.bw = (uint8_t)bw, im->f.bh = (uint8_t)bh, im->f.vk = t->d.format + 100, im->f.kind = below(30) ? 0 : 3;
    if (!texels_over(t, bw == 1) && bw > 1 && below(5) == 0) im->astc_transcode = 1, im->f.bpb = 16;
    else if (bw > 1 && below(12) == 0) im->f.bw = im->f.bh = 1, im->f.bpb = 4;   // decoded on the CPU
    im->inited = below(12) != 0, im->from_mem = below(2), im->track = below(2), im->mode = im->track ? 2 : below(2), im->gpu_owned = below(5) == 0, im->last_frame = frame, im->last_fence = last;
    im->is_video = below(60) == 0, im->rsc = below(60) == 0, im->base = below(60) == 0, im->tf = im->track && below(4) == 0, im->sb_ok = below(2), im->bytes = im->m.size;
    g_tc.bytes += im->bytes;
    return im;
}
static void use(tex_t *x) {   // the first use
    if (!x->serial || pn_tex_map_get(&g_tc.images, x->serial)) return;
    if (below(60) == 0) { pn_tex_map_put(&g_tc.images, x->serial, NULL); return; }   // (no image: its format is refused)
    vka_img *im = NULL;
    for (int i = 0; i < g_nlive && !im && x->mem && below(4) == 0; i++) {   // the levels of another one's image
        vka_img *p = g_live[i];
        if (p->par || p->mem == x->mem || p->pool != x->pool) continue;
        im = calloc(1, sizeof *im);
        im->serial = x->serial, im->mem = x->mem, im->d = x->d, im->L = x->L, im->f = p->f, im->w = p->w, im->h = p->h, im->levels = im->layers = im->samples = 1, im->pool = p->pool, im->pgen = p->pgen, im->pfin = p->pfin;
        im->img = p->img, im->inited = 1, im->refs = 1, im->par = p, im->gpu_owned = p->gpu_owned;
        p->refs++, p->nkids++;
    }
    int k;
    if (!im) for (vka_img *o = x->mem ? live_first(x->mem, &k) : NULL; o && !im; o = live_next(o, x->mem, &k)) if (!o->par && !memcmp(&o->d, &x->d, sizeof o->d) && below(4)) im = o, o->refs++;   // shared
    if (!im) {
        im = make_image(x);
        pn_tex_live_add(&g_tc.live, im, im->mem);
        made(im);
    }
    pn_tex_map_put(&g_tc.images, x->serial, im);
    put(pn_tex_map_del(&g_tc.early, x->serial)); put(pn_tex_map_del(&g_tc.early_followed, x->serial));
}
static int region(const tex_t *t, unsigned level, NVNcopyRegion *r, uint32_t across) {   // mostly one that fits; bytes of a row
    int bw, bh, bytes = pn_tex_block(t->d.format, &bw, &bh);
    uint32_t w = (t->d.width + (uint32_t)bw - 1) / (uint32_t)bw, h = (t->d.height + (uint32_t)bh - 1) / (uint32_t)bh;
    w = w >> level ? w >> level : 1, h = h >> level ? h >> level : 1;
    uint32_t x = below(w), y = below(h), n = 1 + below(w - x < across ? w - x : across), m = 1 + below(h - y < across ? h - y : across);
    *r = (NVNcopyRegion){(int)x * bw, (int)y * bh, 0, (int)n * bw, (int)m * bh, 1};
    uint32_t lw = t->d.width >> level ? t->d.width >> level : 1, lh = t->d.height >> level ? t->d.height >> level : 1;
    if (r->xoffset + r->width > (int)lw && below(8)) r->width = (int)lw > r->xoffset ? (int)lw - r->xoffset : 1;   // up to the edge
    if (r->yoffset + r->height > (int)lh && below(8)) r->height = (int)lh > r->yoffset ? (int)lh - r->yoffset : 1;
    if (below(across > 1 ? 40 : 400) == 0) (&r->xoffset)[below(6)] += (int)below(5) - 2;
    if (t->d.target == NVN_TEXTURE_TARGET_2D_ARRAY && below(3) == 0) r->depth = 1 + (int)below(3), r->zoffset = (int)below(2);
    return (r->width + bw - 1) / bw * bytes;
}
static void step(void) {
    uint32_t what = below(100);
    tex_t *x = &textures[below(TEXTURES)];
    vka_img *im = image_of(x);
    pthread_mutex_lock(&g_tmu);
    if (what < 6) {   // another texture
        if (x->serial) pn_vkb_tex_end(x->serial, (uintptr_t)x, x->mem != NULL, false, false);
        *x = (tex_t){.magic = MAGIC('T', 'E', 'X', 0), .serial = ++serials};
        describe(x);
        if (!g_tc.owners) g_tc.owners = pn_tex_own_new();
        pn_tex_own_set(g_tc.owners, x->serial, (uintptr_t)x);
    } else if (what < 18) {
        use(x);
    } else if (what < 19) {
        for (int i = 0; i < g_tc.n_copies; i++) if (g_tc.copies[i].im == im) im = NULL;
        if (im && !im->nkids && !im->par) pn_vkb_tex_evict(im), happened[7]++;
    } else if (what < 20) {   // a pool goes: its images with it, or one is held and stays
        if (below(6) == 0) {
            uint32_t p = below(POOLS);
            pool_gen[p] = 0, pools_gone++;
            if (below(2)) pn_vkb_tex_drop_pool(&pools[p]);
            if (below(4)) pool_gen[p] = ++pool_gens;
            pool_flag[p] = below(6) ? NVN_MEMORY_POOL_FLAGS_CPU_CACHED : NVN_MEMORY_POOL_FLAGS_CPU_NO_ACCESS;
        }
    } else if (what < 25) {   // registrations
        int id = 1 + (int)below(IDS);
        for (int k = 0; k < 20 && x->d.format < 0x41 && below(8); k++) x = &textures[below(TEXTURES)];
#ifdef NEW
        int there = below(10) != 0;
        pn_vkb_reg_set(id, there ? x : NULL, NULL, false, there ? nvn_pool_live(x->pool, NULL, NULL) : 0);
#else
        *treg_add(id) = below(10) ? (treg_ent){.t = *x, .pgen = nvn_pool_live(x->pool, NULL, NULL)} : (treg_ent){0};
#endif
    } else if (what < 28) {
        if (x->serial) { pthread_mutex_unlock(&g_tmu); gpb_tex_cpu_written(x); pthread_mutex_lock(&g_tmu); }
    } else if (what < 32) {
        if (x->serial) { pthread_mutex_unlock(&g_tmu); gpb_tex_flushed(x); pthread_mutex_lock(&g_tmu); }
    } else if (what < 52) {   // WriteTexels, now and then very many
        if (im && below(4)) im->gpu_owned = 0;
        uint32_t n = below(12) ? 1 + below(6) : 60 + below(90);
        pthread_mutex_unlock(&g_tmu);
        for (uint32_t k = 0; k < n && x->serial; k++) {
            unsigned level = below(20) ? below(x->d.levels) : x->d.levels, layer = below(x->d.depth) + (below(30) == 0);
            NVNcopyRegion r;
            int row = region(x, n > 20 ? level = 0 : level, &r, n > 20 ? 1 : below(4) ? 4 : 64);
            if (n > 20 && below(200)) layer = 0, r.zoffset = 0, r.depth = 1;   // (more wait than one image may have)
            gpb_tex_write_region(x, level, layer, &r, source + below(4096), below(3) ? 0 : (size_t)row + 16 * below(5), below(4) ? 0 : (size_t)(row + 64) * 64);
        }
        pthread_mutex_lock(&g_tmu);
    } else if (what < 58) {   // the GPU writes an image as the replay notes it, and now and then the storage gets a buffer's copy
        pthread_mutex_unlock(&g_tmu);
        if (below(3)) for (int k = 0; k < 80 && !(im && im->track && !im->tf && im->layers == 1 && im->f.bw == 1 && x->d.target == NVN_TEXTURE_TARGET_2D && !x->d.flags); k++) x = &textures[below(TEXTURES)], im = image_of(x);   // (whose levels go back)
        if (im && below(3)) for (int n = im->levels > 1 ? 1 + (int)below(4) : 1; n--; ) {
            int level = below(4) ? (int)below(im->levels) : -1;
            uint32_t w = im->w, h = im->h;
            t_no_wr_stamp = below(9) == 0;
            switch (t_no_wr_stamp ? 0 : below(4)) {
            case 0: vka_img_written_at(im, t_no_wr_stamp ? -1 : level, "draw.c", 7); break;
            case 1: vka_img_written_rect_at(im, level, 0, below(im->layers), 1, below(w), below(h), 1 + below(w), 1 + below(h), "exec.c", 8); break;
            default: vka_img_color_written_nobc_at(im, level, "draw.c", 9);
            }
            t_no_wr_stamp = 0;
        } else if (im && x->mem) {
            int bw, bh, bytes = pn_tex_block(x->d.format, &bw, &bh);
            unsigned level = below(x->d.levels + (below(30) == 0));
            uint32_t lw = x->d.width >> level ? x->d.width >> level : 1, lh = x->d.height >> level ? x->d.height >> level : 1;
            NVNcopyRegion r = {0, 0, 0, (int)lw, (int)lh, 1};
            if (below(6) == 0) (&r.xoffset)[below(5)] += 1;
            size_t row = (size_t)(lw + (uint32_t)bw - 1) / (uint32_t)bw * (size_t)bytes + (below(3) ? 0 : below(8) * 4) + (below(30) == 0);
            int stored = vka_tex_b2t_mirror(CMD, im, x, level, below(x->d.depth), &r, (VkBuffer)(uintptr_t)(below(40) ? 0x800 + below(3) : 0), below(5000) * 4, row, row * ((lh + (uint32_t)bh - 1) / (uint32_t)bh));
            put((uint64_t)stored), happened[14] += (uint32_t)stored;
        }
        pthread_mutex_lock(&g_tmu);
    } else if (what < 68) {   // the GPU writes an image: a part, or all
        if (im) {
            while (im->par) im = im->par;
            im->gpu_owned = 1;
            written(im);
            for (uint32_t k = below(4) ? 1 : 1 + below(14); k > 1; k--) {   // many small parts
                pthread_mutex_unlock(&g_tmu);
                vka_tex_bc_sync_queue_rect(im, 0, 0, 1, below(im->w), below(im->h), 1 + below(2), 1);
                pthread_mutex_lock(&g_tmu);
            }
            if (below(3)) {
                uint32_t lv = below(20) ? below(im->levels) : im->levels, w = im->w >> lv ? im->w >> lv : 1, h = im->h >> lv ? im->h >> lv : 1, lx = below(w), ly = below(h);
                pthread_mutex_unlock(&g_tmu);
                vka_tex_bc_sync_queue_rect(im, lv, below(im->layers), 1 + (below(10) == 0), lx, ly, 1 + below(w - lx + (below(20) == 0)), 1 + below(h - ly));
            } else {
                pthread_mutex_unlock(&g_tmu);
                vka_tex_bc_sync_queue_full(below(4) ? im : image_of(x));
            }
            pthread_mutex_lock(&g_tmu);
        }
    } else if (what < 78) {   // a draw samples some IDs, with images as its targets
        int ids[6], n = (int)below(7), nt = (int)below(4);
        vka_img *targets[4];
        for (int i = 0; i < n; i++) ids[i] = (int)below(IDS + 2);
        const vka_img *from = g_tc.n_copies ? g_tc.copies[below((uint32_t)g_tc.n_copies)].im : NULL;
        if (from && n) for (int id = 1; id <= IDS; id++) if (treg_lookup(id)->t.mem == from->mem && treg_lookup(id)->t.d.format >= 0x41) ids[0] = id;   // (one that may be its alias)
        for (int i = 0; i < nt; i++) targets[i] = below(3) && g_tc.n_copies ? g_tc.copies[below((uint32_t)g_tc.n_copies)].im : image_of(&textures[below(TEXTURES)]);
        pthread_mutex_unlock(&g_tmu);
        int waits_for = vka_tex_bc_sync_reads_pending(ids, n, targets, nt);
        put((uint64_t)waits_for), happened[8] += (uint32_t)waits_for;
        if (waits_for || below(4) == 0) vka_tex_bc_sync_flush_reads(CMD, ids, n, targets, below(2) ? nt : 0, "a draw");
        pthread_mutex_lock(&g_tmu);
    } else if (what < 88) {   // a level copied on the GPU, mostly a whole one between two alike
        tex_t *y = &textures[below(TEXTURES)];
        bool alike = below(8) != 0;
        for (int k = 0; k < 400 && (y == x || !image_of(x) || !image_of(y) || y->d.format != x->d.format || (alike && (memcmp(&y->d, &x->d, sizeof y->d) || x->d.levels < 2 || y->mem == x->mem))); k++) x = &textures[below(TEXTURES)], y = &textures[below(TEXTURES)];
        im = image_of(x);
        vka_img *to = image_of(y);
        if (im && to && x->mem && y->mem) {
            p_copy_t2t c = {.src = x, .dst = y, .has_sv = below(2), .has_dv = below(2), .flags = below(40) ? 0 : DM_COPY_RESOLVE};
            c.sv.set_levels = c.dv.set_levels = 1, c.sv.set_layers = below(2), c.dv.set_layers = below(2);
            uint32_t sl = below(x->d.levels), dl = x->d.width == y->d.width && sl < y->d.levels ? sl : below(y->d.levels);
            c.sv.base_level = sl, c.dv.base_level = dl, c.sv.min_layer = below(x->d.depth), c.dv.min_layer = below(y->d.depth);
            sl = c.has_sv ? sl : 0, dl = c.has_dv ? dl : 0;
            uint32_t w = x->d.width >> sl ? x->d.width >> sl : 1, h = x->d.height >> sl ? x->d.height >> sl : 1;
            c.sr = c.dr = (NVNcopyRegion){0, 0, 0, (int)w, (int)h, (int)below(3)};
            if (below(20) == 0) (&c.dr.xoffset)[below(6)] += 1;
            if (below(3)) im->gpu_owned = to->gpu_owned = 0;
            pthread_mutex_unlock(&g_tmu);
            int kept = vka_tex_mirror_mip(&c, im, to);
            pthread_mutex_lock(&g_tmu);
            put((uint64_t)kept), happened[9] += (uint32_t)kept;
            if (kept) put(bytes_hash(y->mem, y->L.size));
        }
    } else if (what < 92) {   // what the GPU is yet to write into memory, pages that come and go, logs under way
        uint32_t which = below(4);
        if (which == 0) pn_tex_gw_add(ledger, below(4), (uintptr_t)space + below(SPACE), 1 + below(5000), (uintptr_t)space + below(SPACE - 5000), 0, source);
        if (which == 1) pn_tex_gw_commit(ledger, last), pn_tex_gw_part(ledger);
        if (which == 2) unmapped_at = (uintptr_t)space + below(SPACE), unmapped_to = unmapped_at + (below(3) ? 0 : 1 + below(1 << 20));
        if (which == 3) g_gml[1].used = below(4) == 0;
    } else {   // a submission ends, and the next begins
        if (below(3) == 0) placed = below(4) ? ~0u << below(SEGMENTS) ^ 1u << below(SEGMENTS) : ~0u;
        put(vka_tex_writeback_due());
        pthread_mutex_unlock(&g_tmu);
        vka_tex_writeback(CMD);
        pthread_mutex_lock(&g_tmu);
        last++, frame += below(2);
        if (below(3)) finished(last - 1 - below(3) % last);
        atomic_store(&g_tc.recorded, last);
        size_t drained = 0;
        pn_tex_gw_views_free(pn_tex_gw_drain_done_locked(ledger, done, &drained), drained);
        no_staging = below(15) == 0;
        nvn_pool_use(1);
        all_aliases(CMD);
        int uploads = 0;
        for (int i = 0; i < g_tc.n_redo; i++) {
            vka_img *o = g_tc.redo[i];
            if (!o || !o->cpu_dirty) continue;
            o->cpu_dirty = 0;
            if (o->gpu_owned || gone(o)) continue;
            if (o->tf && ends(o)) continue;
            put(12); put(o->serial);
            o->tf_up = EPOCH;
            if (below(2)) o->track = 1;
            uploads++, happened[10]++;
        }
        g_tc.n_redo = 0;
        regions(CMD, uploads);
        nvn_pool_use(0);
    }
    pthread_mutex_unlock(&g_tmu);
}
static void state(void) {
    put(atomic_load(&vka_swbcn_n[VKA_WB_LEVELS_LOST])); put(placed); put(g_tc.bytes); put(atomic_load(&g_tc.retiring)); put((uint64_t)g_nlive); put((uint64_t)g_tc.n_redo); put((uint64_t)nwaits); put(EPOCH); put(pn_tex_gwr_len(g_tc.followed)); put(g_reup); put(atomic_load(&g_up_bytes)); put(read_backs);
    for (int i = 0; i < PN_TF_N; i++) put(COUNTS[i]);
    for (int i = 0; i < g_tc.n_redo; i++) put(g_tc.redo[i] ? g_tc.redo[i]->serial : 0);
    put((uint64_t)g_tc.n_copies);
    for (int i = 0; i < g_tc.n_copies; i++) {
        const PnTexAliasCopy *c = &g_tc.copies[i];
        put(c->im ? c->im->serial : 0); put(c->full); put(c->nrect);
        for (int k = 0; k < c->nrect; k++) { put(c->r[k].lv); put(c->r[k].l0); put(c->r[k].nl); put(c->r[k].x); put(c->r[k].y); put(c->r[k].w); put(c->r[k].h); }
    }
    for (int i = 0; i < g_nlive; i++) {
        const vka_img *im = g_live[i];
        put(im->serial); put((uint64_t)im->refs); put((uint64_t)im->gpu_owned << 8 | (uint64_t)im->cpu_dirty << 4 | (uint64_t)im->track); put(im->mode); put((uint64_t)im->wt); put(im->tf); put(im->tf_key); put(im->tf_in); put(im->tf_gpu);
        put(im->tf_up); put(im->rw_pend); put(im->rec_fence); put(im->cap_gen); put(im->sb_ok); put((uint64_t)im->from_mem); put(im->wr_last); put(im->wr_run); put((uint64_t)im->pdead); put(im->pfin); put(im->astc_transcode);
        put((uint64_t)im->wb_pending); put(im->tiled_wb_levels); put(im->wb_fence); put(im->last_fence); put((uint64_t)im->holds);
    }
    for (int i = 0; i < TEXTURES; i++) if (textures[i].serial) { put(pn_tex_map_get(&g_tc.early, textures[i].serial) != NULL); put(pn_tex_map_get(&g_tc.early_followed, textures[i].serial) != NULL); }
}
#ifdef NEW
// Since the C: a write of all of a plain texture's texels replaces what the GPU drew into its storage, through this texture object or an earlier one. The rounds above write
// no whole one the GPU drew, so their sums are the C's
static bool still_the_gpus(tex_t *drawn, const tex_t *written_to, NVNcopyRegion r, uint64_t copy_back) {   // whether a write leaves the image of `drawn` the GPU's
    vka_img *im = image_of(drawn);
    im->gpu_owned = 1, im->cpu_dirty = 0, im->wb_fence = copy_back;
    gpb_tex_write_region(written_to, 0, 0, &r, source, 0, 0);
    return im->gpu_owned;
}
static void whole_writes(void) {
    enum { W = 32 };
    const NVNcopyRegion all = {0, 0, 0, W, W, 1}, part = {0, 0, 0, W, W - 1, 1};
    tex_t t[3];
    for (int i = 0; i < 3; i++) {   // the third has two levels
        t[i] = (tex_t){.magic = MAGIC('T', 'E', 'X', 0), .serial = ++serials, .mem = space + (i == 2) * PLACE, .pool = &pools[0]};
        t[i].d = (nvn_texdesc){.target = NVN_TEXTURE_TARGET_2D, .format = 0x25, .width = W, .height = W, .depth = 1, .levels = i == 2 ? 2 : 1};
        pn_tex_layout(&t[i].d, false, &t[i].L);
        if (i == 1) continue;
        vka_img *im = make_image(&t[i]);
        im->m.z = 0, im->f.kind = 0, im->inited = 1, im->is_video = im->rsc = 0, im->base = 0, im->tf = 0;
        pn_tex_live_add(&g_tc.live, im, im->mem), pn_tex_map_put(&g_tc.images, t[i].serial, im);
    }
    vka_img *im = image_of(&t[0]);
    if (!still_the_gpus(&t[0], &t[0], part, 0) || im->rw_pend) abort();
    if (!still_the_gpus(&t[2], &t[2], all, 0)) abort();
    if (!still_the_gpus(&t[0], &t[0], all, done + 1)) abort();   // (its copy into the storage would go over the write)
    if (still_the_gpus(&t[0], &t[0], all, done) || im->rw_pend != 1 || im->cpu_dirty) abort();   // these texels alone
    // an earlier texture's image, which the new one takes over at its first use: read from the storage, not after the regions that waited
    if (!still_the_gpus(&t[0], &t[1], part, 0) || !pn_tex_map_get(&g_tc.early, t[1].serial)) abort();
    if (still_the_gpus(&t[0], &t[1], all, 0) || !im->cpu_dirty || im->rw_pend || im->refs != 1) abort();
}
#endif
int main(int argc, char **argv) {
    int only = argc > 1 ? atoi(argv[1]) : -1;   // the round to print step by step, and the step to trace
    if (argc > 2) traced = atoi(argv[2]);
    space = mmap((void *)0x200000000000, SPACE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    pools = mmap((void *)0x210000000000, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    source = mmap(NULL, SOURCE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    seed = 99;
    for (size_t i = 0; i < SOURCE; i += 4) memcpy(source + i, &(uint32_t){below(~0u)}, 4);
    for (size_t i = 0; i < SPACE; i += SOURCE) memcpy(space + i, source, SPACE - i < SOURCE ? SPACE - i : SOURCE);
    ledger = pn_tex_gw_new();
    for (int i = 0; i < POOLS; i++) pools[i].mem = space, pools[i].size = SPACE, pool_flag[i] = NVN_MEMORY_POOL_FLAGS_CPU_CACHED;
    setup();
    for (int round = 0; round < 24; round++) {
        seed = 0x9e3779b97f4a7c15 * (uint64_t)(round + 1);
        atomic_store(&live.tex_follow_mode, (uint32_t)round % 3), flush_key = round % 4 == 3, follow_sparse = round % 5 != 4, all_layers = round % 6 != 5, atomic_store(&vka_rb_track, round % 2);
        atomic_store(&live.tiled_wb, round % 7 != 6), atomic_store(&live.b2t_mirror, round % 8 != 7), atomic_store(&live.bigimg_mb_bits, ((union { float f; uint32_t w; }){round % 3 ? 0.1f : 0}).w);
        for (int i = 0; i < 5000; i++) {
            step_now = round * 5000 + i;
            step();
            state();
            if (pools_used) abort();
            if (round == only) printf("%d %016llx\n", step_now, (unsigned long long)sum);
        }
        printf("%d: %016llx, %d images, %llu textures\n", round, (unsigned long long)sum, g_nlive, (unsigned long long)serials);
    }
#ifdef NEW
    const uint32_t lines = happened[0];   // (the C has none of what follows)
    whole_writes();
    happened[0] = lines;
#endif
    printf("%u log lines, %u barriers, %u regions copied, %u without staging, %u copies into aliases, %u of them of several regions, %u encoded aliases, %u evicted, %u draws read an alias that waited, %u levels mirrored, %u storages read again\n"
           "%u copies of images into buffers, %u levels packed, %u times memory was asked for, %llu levels lost, %u buffer copies stored\n",
           happened[0], happened[1], happened[3], happened[2], happened[4], happened[5], happened[6], happened[7], happened[8], happened[9], happened[10],
           happened[12], happened[13], happened[11], (unsigned long long)atomic_load(&vka_swbcn_n[VKA_WB_LEVELS_LOST]), happened[14]);
    return 0;
}
