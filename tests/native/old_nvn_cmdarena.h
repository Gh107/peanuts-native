// SPDX-License-Identifier: GPL-3.0-only
// The command memory rooms as they were in C (engine/gfx/nvn/nvn_cmdarena.h), kept as the reference of t_nvn_alloc_compare.c.
// The engine uses crates/rt-memory/src/nvn_cmd_rooms.rs, which holds the rules and the reasons for them.
#ifndef NVN_CMDARENA_H
#define NVN_CMDARENA_H
#include <stddef.h>
#include <stdint.h>

#define NVN_CMDARENA_LANES 4
typedef struct { uint8_t *cur, *end, *room; uint64_t seq; } nvn_cmdarena_lane;   // [cur, end): the free bytes of the lane's chunk; room: its open room's start (NULL: none)
typedef struct { nvn_cmdarena_lane l[NVN_CMDARENA_LANES]; uint64_t seq; } nvn_cmdarena;

static inline int nvn_cmdarena_lane_pick(const nvn_cmdarena *a) {
    int old = 0;
    for (int i = 0; i < NVN_CMDARENA_LANES; i++) { if (!a->l[i].room) return i; if (a->l[i].seq < a->l[old].seq) old = i; }
    return old;
}
static inline uint8_t *nvn_cmdarena_take(nvn_cmdarena *a, int lane, size_t room) {
    nvn_cmdarena_lane *l = &a->l[lane];
    if (!l->cur) return NULL;
    uint8_t *p = (uint8_t *)(((uintptr_t)l->cur + 7) & ~(uintptr_t)7);
    if (p > l->end || (size_t)(l->end - p) < room) return NULL;
    l->cur = p + room; l->room = p; l->seq = ++a->seq; return p;
}
static inline void nvn_cmdarena_add(nvn_cmdarena *a, int lane, uint8_t *mem, size_t n) { a->l[lane] = (nvn_cmdarena_lane){mem, mem + n, NULL, a->l[lane].seq}; }
static inline int nvn_cmdarena_end(nvn_cmdarena *a, uint8_t *wp, const uint8_t *seg_end) {
    if (!wp) return 0;
    for (int i = 0; i < NVN_CMDARENA_LANES; i++) {
        nvn_cmdarena_lane *l = &a->l[i];
        if (l->room && seg_end == l->cur && wp >= l->room && wp <= l->cur) { l->cur = wp; l->room = NULL; return 1; }
    }
    return 0;
}
static inline int nvn_cmdarena_lane_at(const nvn_cmdarena *a, const uint8_t *p) {
    for (int i = 0; i < NVN_CMDARENA_LANES; i++) if (!a->l[i].room && a->l[i].cur && a->l[i].cur == p) return i;
    return -1;
}
#endif

