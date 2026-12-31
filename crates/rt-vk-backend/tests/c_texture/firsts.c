// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What the first use of a texture asks of the replay (generate.py): the answers are the input's
#include "../../gfx/vk_android/vka_sparse_plain.h"
static struct {
    int live, sparse, flushed, tracked, video, image_at, image_over, overlay, nvn2, follow, key_dirty, key_flush, sampled, copied, zero_log, stride;
    unsigned pool_flags;
    uint32_t unmapped;   // pages of the storage, by bit
    struct { int sparse_plain_track, sparse_plain_all, zerolog_limit, pool_fb, img_family; uint32_t samp_slots; } tex;
    struct { int ubwc_rawview; } dev;
    struct { int msaa_down; } shader;
} asked;
#define TEX_CFG_BOOL(f, def) (asked.f)
#define TEX_CFG_I32(f, def) (asked.f)
#define TEX_DBG_BIT_ZEROLOG 1
#define IM_GAME_SAMPLES(im) ((im)->d.samples > 1 ? (uint32_t)(im)->d.samples : (im)->samples)   // vka.h's
#define TEX_DBG_ON(bit) (asked.zero_log)
#define DM_GAME_TEX_DIRTY_UPLOAD (asked.key_dirty)
#define DM_GAME_TEX_FLUSH_UPLOAD (asked.key_flush)
#define DM_GAME_SPARSE_PLAIN_ALL 0
#ifdef NEW
#define g_tf_n pn_vkb_tex_cache.follow_counts
#define pn_vkb_tex_gpu_at(mem) (asked.image_at != 0)
#define pn_vkb_tex_gpu_over(mem, n) (asked.image_over != 0)
#else
static uint64_t g_tf_n[PN_TF_N];
#endif
static uint8_t storage[4 * 4096] __attribute__((aligned(4096)));
static uint64_t dm_guest_unmapped(uintptr_t a, uint64_t n) {
    if (a < (uintptr_t)storage || a >= (uintptr_t)storage + sizeof storage) return 0;   // only first-use fixtures have holes
    uint64_t k = 0;
    for (uintptr_t p = a & ~(uintptr_t)4095; p < a + n; p += 4096) k += asked.unmapped >> ((p - (uintptr_t)storage) / 4096) & 1;
    return k;
}
static void dm_guest_read_mapped(void *out, uintptr_t a, size_t n) {
    for (size_t i = 0; i < n; i++) ((uint8_t *)out)[i] = dm_guest_unmapped(a + i, 1) ? 0 : *(const uint8_t *)(a + i);
}
static uint64_t nvn_pool_live(const void *pool, unsigned *flags, int *is_sparse) {
    int live = pool && asked.live;
    if (flags) *flags = live ? asked.pool_flags : 0;
    if (is_sparse) *is_sparse = live && asked.sparse;
    return (uint64_t)live;
}
#ifdef NEW
// The registry of live pools is the crate's own (its tests hold it): here the input says which pools are live
static bool family_shape(uint32_t target, uint32_t flags, uint32_t depth, uint32_t levels, uint32_t samples, uint32_t stride, int has_layout, const void *pool) {
    unsigned pf = 0; int sp = 0;
    return nvn_pool_live(pool, &pf, &sp) && pn_mem_if_shape(target, flags, depth, levels, samples, stride, has_layout, 1, pf, sp);
}
#define pn_mem_if_live_shape family_shape
#endif
static int nvn_flushed(const void *p, uint64_t n) { return asked.flushed; }
static const void *nvn_dirty_span(const void *p, size_t n) { return asked.tracked ? storage : NULL; }
static int dm_codec_is_video_mem(const void *p, uint64_t n, uint32_t *stride) {
    if (stride) *stride = asked.stride;
    return asked.video;
}
static int gpu_image_over(const uint8_t *mem) { return asked.image_at; }
static uint64_t tf_gpu_over(const uint8_t *mem, uint64_t n, vka_img *self) { return asked.image_over ? 7 : 0; }
int nvn_tex_follow(void) { return asked.follow; }
static int vka_nvn2(void) { return asked.nvn2; }
#define g_first_sampled asked.sampled
#define g_first_copy_src asked.copied
// GPU writes still on their way into the storage: the content as they leave it
static uint8_t *gw_content(const uint8_t *mem, uint64_t n, uint64_t *seen, size_t *len) {
    *seen = 0, *len = n;
    if (!asked.overlay) return NULL;
    uint8_t *c = calloc(1, n);
    c[n - 1] = asked.overlay == 2;
    return c;
}
#define pn_tex_gw_buf_free(c, n) free(c)
