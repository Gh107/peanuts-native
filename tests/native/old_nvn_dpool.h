// SPDX-License-Identifier: GPL-3.0-only
// The descriptor pool ranges as they were in C (engine/gfx/nvn/nvn_dpool.h), kept as the reference of t_nvn_alloc_compare.c.
// The engine uses crates/rt-memory/src/nvn_desc_pools.rs, which holds the rules and the reasons for them.
#ifndef NVN_DPOOL_H
#define NVN_DPOOL_H

#define NVN_NDPOOL 1024
#define NVN_DPOOL_TEX_IDS (16 << 20)
#define NVN_DPOOL_RESERVED 256
#define NVN_DPOOL_SMALL 512
#define NVN_DPOOL_GRAIN 16
typedef struct { const void *pool; int base, lo, cap, small; const void *store; unsigned use; } nvn_dpool_ent;
typedef struct { nvn_dpool_ent e[NVN_NDPOOL]; int n, next, limit, hint; unsigned clock, evicted; } nvn_dpool_tab;   // n slots made, next: where a new range starts

static inline int nvn_dpool_range_live(const nvn_dpool_tab *t, int skip, int lo) {   // another live object uses the range starting at lo
    for (int i = 0; i < t->n; i++) if (i != skip && t->e[i].pool && t->e[i].lo == lo) return 1;
    return 0;
}
static inline int nvn_dpool_grow(nvn_dpool_tab *t, int size, int small) {
    if (small && t->limit && t->next + size > t->limit) return -1;
    int lo = t->next; t->next += size; return lo;
}

static inline int nvn_dpool_lru_small(const nvn_dpool_tab *t, int need) {
    int skip[8], ns = 0;
    for (;;) {
        int v = -1;
        for (int i = 0; i < t->n; i++) {
            const nvn_dpool_ent *e = &t->e[i];
            if (!e->pool || !e->small || (need ? e->cap < need : 0) || (v >= 0 && (int)(e->use - t->e[v].use) >= 0)) continue;
            int sk = 0; for (int k = 0; k < ns; k++) sk |= skip[k] == i;
            if (!sk) v = i;
        }
        if (v < 0) return -1;
        if (!(need ? 0 : !t->e[v].cap) && nvn_dpool_range_live(t, v, t->e[v].lo)) { if (ns == 8) return -1; skip[ns++] = v; continue; }
        return v;
    }
}

static inline int nvn_dpool_add2(nvn_dpool_tab *t, const void *pool, int n, const void *store) {
    int small = t->n > 0 && n > NVN_DPOOL_RESERVED && n <= NVN_DPOOL_SMALL;   // the first pool keeps base 0 and its whole range
    int need = small ? (n - NVN_DPOOL_RESERVED + NVN_DPOOL_GRAIN - 1) & ~(NVN_DPOOL_GRAIN - 1) : (n + 255) & ~255, fit = -1, lo;
    t->clock++;
    for (int i = 0; i < t->n; i++) if (t->e[i].pool == pool) { t->e[i].use = t->clock; t->hint = i; return t->e[i].base; }
    if (store) {
        int own = -1, slot = -1;
        for (int i = 0; i < t->n; i++) if (t->e[i].store == store && t->e[i].cap >= need && t->e[i].small == small && (own < 0 || t->e[i].cap > t->e[own].cap)) own = i;
        if (own >= 0) {
            if (!t->e[own].pool) { t->e[own].pool = pool; t->e[own].use = t->clock; return t->e[own].base; }   // the storage's own range, finalized: this object takes it back
            for (int i = 0; i < t->n && slot < 0; i++) if (!t->e[i].pool && !t->e[i].cap) slot = i;   // a finalized alias's slot
            if (slot < 0 && t->n < NVN_NDPOOL) slot = t->n++;
            // no slot: the newest alias of this storage gives its slot (the game made another object over the same memory without finalizing the old one)
            for (int i = t->n - 1; i >= 0 && slot < 0; i--) if (t->e[i].store == store && !t->e[i].cap) slot = i;
            if (slot >= 0) { nvn_dpool_ent o = t->e[own]; t->e[slot] = (nvn_dpool_ent){pool, o.base, o.lo, 0, small, store, t->clock}; return o.base; }
        }
    }
    for (int i = 0; i < t->n; i++)
        if (!t->e[i].pool && t->e[i].cap >= need && !nvn_dpool_range_live(t, i, t->e[i].lo) && (fit < 0 || t->e[i].cap < t->e[fit].cap)) fit = i;
    if (fit >= 0) lo = t->e[fit].lo, need = t->e[fit].cap;
    else if (t->n < NVN_NDPOOL && (lo = nvn_dpool_grow(t, need, small)) >= 0) fit = t->n++;
    else if (small) {   // every slot or the table is taken: the least recently used small pool gives its slot up. Large pools are never given up
        int v = t->n == NVN_NDPOOL ? nvn_dpool_lru_small(t, 0) : -1;   // the slots ran out: the least recently used small pool's slot
        if (v >= 0 && t->e[v].cap >= need && !nvn_dpool_range_live(t, v, t->e[v].lo)) lo = t->e[v].lo, need = t->e[v].cap;   // with its range
        else if (v < 0 || (lo = nvn_dpool_grow(t, need, small)) < 0) {   // or with a new range (its own is too small, or shared by its other object)
            v = nvn_dpool_lru_small(t, need);   // the table is full: the least recently used small pool whose range holds the new one
            if (v < 0) return -1;
            lo = t->e[v].lo, need = t->e[v].cap;
        }
        fit = v; t->evicted++;
    } else return -1;   // a large pool with every slot taken: it shares the first pool's numbering
    if (small && lo < NVN_DPOOL_RESERVED) {   // the first pool's range (from 0): a small pool there would number its IDs below 0, so it takes it whole, or a new range
        if (need >= n) small = 0;
        else { int g = nvn_dpool_grow(t, need, small); if (g < 0) return -1; lo = g; }
    }
    t->e[fit] = (nvn_dpool_ent){pool, small ? lo - NVN_DPOOL_RESERVED : lo, lo, need, small, store, t->clock};
    t->hint = fit;
    return t->e[fit].base;
}
static inline int nvn_dpool_add(nvn_dpool_tab *t, const void *pool, int n) { return nvn_dpool_add2(t, pool, n, 0); }
static inline int nvn_dpool_slot(const nvn_dpool_tab *t, const void *pool) {   // the pool's slot, -1 when it has none
    if (t->hint >= 0 && t->hint < t->n && t->e[t->hint].pool == pool) return t->hint;
    for (int i = 0; i < t->n; i++) if (t->e[i].pool == pool) return i;
    return -1;
}
static inline int nvn_dpool_find(const nvn_dpool_tab *t, const void *pool) {   // its base; 0 when it has none
    int i = nvn_dpool_slot(t, pool);
    return i < 0 ? 0 : t->e[i].base;
}
static inline int nvn_dpool_touch(nvn_dpool_tab *t, const void *pool, int *small) {
    int i = nvn_dpool_slot(t, pool);
    if (i < 0) return -1;
    t->e[i].use = ++t->clock; t->hint = i;
    if (small) *small = t->e[i].small;
    return t->e[i].base;
}
static inline int nvn_dpool_id(nvn_dpool_tab *t, const void *pool, int id, int *why, int *small) {
    int sm = 0, b = nvn_dpool_touch(t, pool, &sm);
    if (small) *small = sm;
    if (b < 0) { *why = t->evicted ? 2 : 3; return t->evicted ? -1 : id; }
    if (sm && id < NVN_DPOOL_RESERVED) { *why = 1; return -1; }
    *why = 0; return b + id;
}
static inline int nvn_dpool_live(const nvn_dpool_tab *t) { int k = 0; for (int i = 0; i < t->n; i++) k += t->e[i].pool != 0; return k; }
static inline void nvn_dpool_release(nvn_dpool_tab *t, const void *pool) { int i = nvn_dpool_slot(t, pool); if (i >= 0) t->e[i].pool = 0; }
#endif
