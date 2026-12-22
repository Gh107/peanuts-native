// CPU-side NVN texture registry. The includer supplies treg_ent and holds the registry lock.
#ifndef VKA_TREG_H
#define VKA_TREG_H
#include <stdlib.h>
#include "../../include/pn_memory.h"

enum { TREG_PAGE = 256, TREG_GPU = 1 << 20, TREG_PAGES = PN_MEM_DP_TEX_IDS / TREG_PAGE };   // 16 M IDs, as with the 16 pools it was sized by. Large pools' ranges can pass TREG_GPU (Trails through Daybreak II: three of 1 M): IDs from TREG_GPU are kept here for direct binds, not in Vulkan set 1. The texture table's limit for small pools (nvn_desc_pools.rs)
#ifndef VKA_TREG_STORAGE
#define VKA_TREG_STORAGE static   // one translation unit's own (the tests); the texture cache's files share one (vka_tex_int.h)
#endif
VKA_TREG_STORAGE treg_ent *g_tpage[TREG_PAGES];
VKA_TREG_STORAGE unsigned g_torigin[TREG_PAGES];   // insertion order: stable capture ordinals without scanning holes
VKA_TREG_STORAGE int g_ntreg;
static const treg_ent *treg_lookup(int id) {
    static const treg_ent empty;
    unsigned p = (unsigned)id / TREG_PAGE;
    return p < TREG_PAGES && g_tpage[p] ? &g_tpage[p][(unsigned)id % TREG_PAGE] : &empty;
}
static int treg_id(int i) { return (int)g_torigin[i / TREG_PAGE] + i % TREG_PAGE; }
static treg_ent *treg_at(int i) { return &g_tpage[g_torigin[i / TREG_PAGE] / TREG_PAGE][i % TREG_PAGE]; }
static treg_ent *treg_add(int id) {
    unsigned p = (unsigned)id / TREG_PAGE;
    if (id <= 0 || p >= TREG_PAGES) return NULL;
    if (!g_tpage[p]) {
        g_tpage[p] = calloc(TREG_PAGE, sizeof(treg_ent));
        if (!g_tpage[p]) return NULL;
        g_torigin[g_ntreg / TREG_PAGE] = p * TREG_PAGE;
        g_ntreg += TREG_PAGE;
    }
    return &g_tpage[p][(unsigned)id % TREG_PAGE];
}
#endif
