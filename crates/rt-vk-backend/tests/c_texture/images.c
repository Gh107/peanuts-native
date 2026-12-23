// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What making a texture's image uses of the replay (generate.py): the live images, the memory they are bound to, sparse residency's address space, a page table
#ifndef NEW
#include "vka_resscale.h"
#endif
#ifdef NEW
#define g_tc pn_vkb_tex_cache
#define g_lv g_tc.live
#define g_img_bytes g_tc.bytes
#define g_img_made_n g_tc.budget.made_n
#define g_img_made_b g_tc.budget.made_bytes
#else
static PnTexLive g_lv;
static uint64_t g_img_bytes, g_img_made_n, g_img_made_b;
#endif
#define g_live g_lv.v
#define g_nlive g_lv.n
static vka_img *live_first(const uint8_t *mem, int *k) { return pn_tex_live_first(&g_lv, mem, k); }
static vka_img *live_next(vka_img *im, const uint8_t *mem, int *k) { return pn_tex_live_next(&g_lv, im, mem, k); }
static int g_zwant, g_rswant, astc_on = 1, no_aliasing, video_stride;
static uint32_t vka_rs_q = 4;
static PnBackendDefaults defaults;
static const PnBackendDefaults *vka_hal_defaults(void) { return &defaults; }
static int vka_hal_no_image_aliasing(void) { return no_aliasing; }
static _Thread_local int g_astc_no_img;
static int bcn_astc_on(void) { return astc_on && V.astc_4x4; }
#define TEX_LIVE_F32(f, def) (((union { uint32_t w; float f; }){LIVE(f)}).f)
#define TEX_LIVE_I32(f, def) ((int)LIVE(f))
static uint64_t nvn_pool_fin(void) { return 17; }
static uint64_t page_seed;
static int nvn_sparse_any(const void *pool, uint64_t a, uint64_t n) { return mix(a ^ page_seed) % 5 < 2; }
static int nvn_sparse_mapped(const void *pool, uint64_t a, uint64_t n) { return mix(a ^ page_seed ^ 0x55) % 7 < 5; }
static void vka_mem_grew(uint64_t n) { put(90); put64(n); }
static uint64_t vka_imem_allocations(void) { return 77; }
static void put_needs(uint32_t type, const VkMemoryRequirements *r) { put(type); put64(r->size); put64(r->alignment); put(r->memoryTypeBits); }
static uint32_t binds;
static VkResult vka_imem_bind(VkImage img, uint32_t type, const VkMemoryRequirements *r, vka_imem *m) {
    put(91);
    put64((uintptr_t)img); put_needs(type, r);
    memset(m, 0, sizeof *m);
    if (++binds % 23 == 0) return VK_ERROR_OUT_OF_DEVICE_MEMORY;
    m->dm = (VkDeviceMemory)(uintptr_t)++handles, m->size = r->size;
    return VK_SUCCESS;
}
// Which images share: a key's place among those seen, not what is in it. With all view formats: the C cut them after six and let images of other formats share memory
static struct keys { uint32_t n, len[4096]; uint8_t key[4096][128]; uint32_t listed[4096][10]; } zeroed_keys, family_keys;
static uint32_t key_place(struct keys *s, const void *key, uint32_t len) {
    uint32_t i = 0;
    while (i < s->n && (s->len[i] != len || memcmp(s->key[i], key, len) || memcmp(s->listed[i], listed, sizeof listed))) i++;
    if (i == s->n && s->n < 4096) s->len[s->n] = len, memcpy(s->listed[s->n], listed, sizeof listed), memcpy(s->key[s->n++], key, len);
    return i;
}
static VkResult vka_imem_bind_zero(VkImage img, uint32_t type, const VkMemoryRequirements *r, const void *key, uint32_t len, vka_imem *m, int *fresh) {
    put(92);
    put64((uintptr_t)img); put_needs(type, r);
    uint32_t had = zeroed_keys.n, k = key_place(&zeroed_keys, key, len);
    put(k);
    memset(m, 0, sizeof *m), *fresh = 0;
    if (++binds % 11 == 0) return VK_ERROR_FEATURE_NOT_PRESENT;
    m->dm = (VkDeviceMemory)(uintptr_t)(0x700000 + k), m->z = binds % 13 != 0;   // no room in the table: memory of its own
    if (m->z) m->size = r->size, *fresh = k == had;
    return VK_SUCCESS;
}
static VkResult vka_imem_bind_fam(VkImage img, uint32_t type, const VkMemoryRequirements *r, uint64_t whole, const void *key, uint32_t len, vka_imem *m, int *fresh, uint64_t *grew) {
    put(93);
    put64((uintptr_t)img); put_needs(type, r); put64(whole);
    uint32_t had = family_keys.n, k = key_place(&family_keys, key, len);
    put(k);
    memset(m, 0, sizeof *m), *fresh = 0, *grew = 0;
    if (++binds % 11 == 0) return VK_ERROR_FEATURE_NOT_PRESENT;
    m->dm = (VkDeviceMemory)(uintptr_t)(0x800000 + k), m->fam = binds % 13 != 0, m->size = r->size;
    if (k == had || !m->fam) *grew = whole;
    *fresh = m->fam && *grew;
    return VK_SUCCESS;
}
static int residency = 1;
static uint64_t address_space;
static int vks_on(void) { return residency; }
static int vks_va_take(uint64_t n) { put(94); put64(n); return n > address_space ? 0 : (address_space -= n, 1); }
static void vks_va_give(uint64_t n) { put(95); put64(n); address_space += n; }
static vks_img *vks_new(VkImage img, uint32_t type, uint32_t w, uint32_t h, uint32_t levels, uint32_t layers, uint32_t tw, uint32_t th, uint32_t tiled) {
    put(96);
    put64((uintptr_t)img); put(type); put(w); put(h); put(levels); put(layers); put(tw); put(th); put(tiled);
    return ++binds % 9 ? (vks_img *)(uintptr_t)++handles : NULL;
}
static uint32_t vks_tiled(const vks_img *s) { return (uintptr_t)s % 13; }
static void vks_stats(char *b, size_t n) { snprintf(b, n, "%llu bytes free", (unsigned long long)address_space); }
