// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What the texture pool's tables and the IDs read through them use of the replay (generate.py): registrations and images by ID, and the GPU's side of the bitmap
#include <sys/mman.h>
#include "../../include/pn_pso.h"
enum { REGISTERED = 2048 };
typedef struct { tex_t t; view_t v; uint8_t has_v, img; uint64_t pgen; } treg_ent;
typedef struct { vka_img *im; } smap_ent;
static treg_ent registered[REGISTERED];
static vka_img pool_image[REGISTERED];   // of the texture whose serial is its ID + 1; without bytes there is none
static const treg_ent *treg_lookup(int id) {
    static const treg_ent empty;
    return id > 0 && id < REGISTERED ? &registered[id] : &empty;
}
static smap_ent *map_get(uint64_t serial) {
    static smap_ent e;
    e.im = &pool_image[serial - 1];
    return e.im->bytes ? &e : NULL;
}
#ifndef NEW
static int *g_tdirty, g_ntd, g_tdcap;
static uint8_t *g_tdflag;
#endif
#ifdef NEW
// What the images' limit asks for: it is not measured here (tests/c_lifetime does)
static void not_here(void) { abort(); }
#define vka_hal_tex_cache_cap_bytes (void *)not_here
#define vka_hal_tex_cache_budget_mb (void *)not_here
#define vka_hal_mem_avail_mb (void *)not_here
#define vka_fileback_bytes (void *)not_here
#define dm_movie_playing (void *)not_here
#define vka_imem_zbytes (void *)not_here
// Of the gates only the one of the finite uploads is asked for, off as before it: inputs.c switches it (finite_texels)
static int gate_default(uint32_t gate) { return gate == PnEpochGateId_VkUploadFinite ? 0 : (abort(), 0); }
#define tex_epoch_default gate_default
#define pn_env_get(name) NULL
static void vka_imem_trim(int drop_all_empty) { (void)drop_all_empty; }
static uint64_t vka_tex_gw_seq(void) { return 0; }
#endif
// An image's end, which the swaps bring about
static _Atomic uint64_t g_retiring_bytes;
static void vka_imem_free(vka_imem *m) { put(106); put64((uintptr_t)m->dm); }
static void vks_free(vks_img *s) { put(107); put64((uintptr_t)s); }
static void vks_va_give(uint64_t n);
static int32_t tex_obj_holds(size_t obj, uint64_t serial) { return 0; }
static _Atomic int g_gpu_end;
#ifdef NEW
#define pn_vkb_reg_end() ((uint32_t)g_gpu_end)   // (the buffer textures are registered here, too)
// The registry and the cache's map, which are asked now, follow `registered`, `pool_image` and `textures`. The buffer textures' IDs are the pool's, too, so what is
// asked next is registered first. The other inputs have serials of their own
#define POOL_SERIAL(id) ((1ull << 40) + (uint64_t)(id))
static void image_follows(int id) {
    pn_tex_map_del(&pn_vkb_tex_cache.images, POOL_SERIAL(id));
    if (pool_image[id].bytes) pn_tex_map_put(&pn_vkb_tex_cache.images, POOL_SERIAL(id), &pool_image[id]);
}
static void pool_registered(void) {
    for (int id = 1; id < REGISTERED; id++) {
        const treg_ent *e = &registered[id];
        tex_t t = e->t;
        t.serial = POOL_SERIAL(id);
        if (e->t.serial || pn_vkb_reg_get(id)->t.serial) pn_vkb_reg_set(id, e->t.serial ? &t : NULL, NULL, e->img, e->pgen);
    }
}
static void buffer_registered(int id) {
    if (id <= 0) return;
    tex_t t = {.serial = 1, .mem = (uint8_t *)(uintptr_t)textures[id].addr, .d = {.target = NVN_TEXTURE_TARGET_BUFFER, .format = textures[id].format, .width = textures[id].elems}};
    pn_vkb_reg_set(id, t.mem ? &t : NULL, NULL, false, 0);
}
#endif
static uint64_t pool_fence = 1, pool_done;
static uint64_t vka_done(void) { return pool_done; }
static uint64_t vka_fence_last(void) { return pool_fence; }
static uint64_t vka_fence_queued(void) { return pool_fence; }
static void dirty(int **list, int *n, int *cap, uint8_t **flag, int nslots, int id);
#define PN_MEM_SH_IF(on, ...)
#define TEX_CFG_U32(f, def) (asked.f)
