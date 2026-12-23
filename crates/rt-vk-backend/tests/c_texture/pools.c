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
#ifdef NEW
static int treg_dead(int id, const treg_ent *e) { return 0; }
#endif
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
#define tex_epoch_default not_here
#define pn_env_get(name) NULL
static int g_ntreg;
static const treg_ent *treg_at(int i) { return &registered[i]; }
#endif
// An image's end, which the swaps bring about
static _Atomic uint64_t g_retiring_bytes;
static void vka_imem_free(vka_imem *m) { put(106); put64((uintptr_t)m->dm); }
static void vks_free(vks_img *s) { put(107); put64((uintptr_t)s); }
static void vks_va_give(uint64_t n);
static int32_t tex_obj_holds(size_t obj, uint64_t serial) { return 0; }
static _Atomic int g_gpu_end;
static uint64_t pool_fence = 1, pool_done;
static uint64_t vka_done(void) { return pool_done; }
static uint64_t vka_fence_last(void) { return pool_fence; }
static void dirty(int **list, int *n, int *cap, uint8_t **flag, int nslots, int id);
#define PN_MEM_SH_IF(on, ...)
#define TEX_CFG_U32(f, def) (asked.f)
