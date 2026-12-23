// SPDX-License-Identifier: GPL-3.0-only
// The rules for reading a buffer texture as they were in C (engine/gfx/vk_android/vka_tbuf.h), kept as the reference of compare.c.
// The engine uses crates/rt-texture/src/texel_buffers.rs, which holds the rules and the reasons for them.
#pragma once
#ifndef VKA_TBUF_H
#define VKA_TBUF_H
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
enum { VKTB_NONE, VKTB_PLACE, VKTB_CPU, VKTB_GPU };
#define VKTB_COPY_MAX (1u << 20)
static inline int vka_tbuf_gw_pending(uint64_t lo, uint64_t hi, uint64_t fence, int tb, uint64_t a, uint64_t b, uint64_t done) {
    return tb && (!fence || fence > done) && lo < b && hi > a;
}
static inline int vka_tbuf_sb_tb(uint64_t size, int sw) { return sw && size != 0; }
static inline int vka_tbuf_path(int storage, uint64_t bytes, int placed, int aligned, int copy_sw, int gw, int in_pass) {
    int viewable = placed && aligned, copyable = !storage && bytes && bytes <= VKTB_COPY_MAX;
    if (copyable && gw) return viewable ? VKTB_PLACE : placed && !in_pass ? VKTB_GPU : VKTB_CPU;
    if (copyable && (!viewable || copy_sw)) return VKTB_CPU;
    if (viewable) return VKTB_PLACE;
    return !storage && bytes ? VKTB_CPU : VKTB_NONE;
}
static inline int vka_tbuf_img_choice(int switches, int shape, int cls, int fits, int gw, int placed, int grid) {
    return switches && gw && shape && cls && fits && placed && grid;
}
enum { VKTB_MEMO_N = 64 };
typedef struct { int n; struct { int tid; uint8_t dim, gpu, fresh; } e[VKTB_MEMO_N]; } vktb_memo;
static inline void vktb_memo_reset(vktb_memo *m) { m->n = 0; }
static inline int vktb_memo_find(const vktb_memo *m, int tid, uint8_t dim) {
    for (int i = 0; i < m->n; i++) if (m->e[i].tid == tid && m->e[i].dim == dim) return i;
    return -1;
}
static inline int vktb_memo_put(vktb_memo *m, int tid, uint8_t dim, int gpu) {
    if (m->n == VKTB_MEMO_N) return -1;
    m->e[m->n].tid = tid; m->e[m->n].dim = dim; m->e[m->n].gpu = (uint8_t)(gpu != 0); m->e[m->n].fresh = 0;
    return m->n++;
}
static inline void vktb_memo_fresh(vktb_memo *m, int tid, uint8_t dim) { int i = vktb_memo_find(m, tid, dim); if (i >= 0 && m->e[i].gpu) m->e[i].fresh = 1; }
static inline int vktb_memo_bind_gpu(const vktb_memo *m, int tid, uint8_t dim) { int i = vktb_memo_find(m, tid, dim); return i >= 0 && m->e[i].gpu && m->e[i].fresh; }
static inline int vka_tbuf_copy_live(uint64_t made_sub, uint64_t cur_sub) { return made_sub == cur_sub; }
enum { VKTS_WATCH, VKTS_STATIC, VKTS_DYNAMIC };
#define VKTS_QUIET 8
#define VKTS_WRITES 4
typedef struct { uint64_t addr, n, stamp, sub, gseq; uint16_t quiet; uint8_t writes, state; } vktb_static;
static inline int vktb_static_start(vktb_static *e, uint64_t addr, uint64_t n, uint64_t sub) {
    e->addr = addr; e->n = n; e->stamp = 0; e->sub = sub; e->gseq = 0; e->quiet = 0; e->writes = 0; e->state = VKTS_WATCH;
    return 1;
}
static inline int vktb_static_step2(vktb_static *e, uint64_t sub, int wrote, int gpu, int *protect) {
    *protect = 0;
    if (e->sub == sub && !gpu) return e->state == VKTS_STATIC;
    e->sub = sub; wrote |= gpu;
    switch (e->state) {
    case VKTS_STATIC: if (wrote) { e->state = VKTS_DYNAMIC; return 0; } return 1;
    case VKTS_WATCH:
        if (wrote) { e->quiet = 0; if (++e->writes >= VKTS_WRITES) { e->state = VKTS_DYNAMIC; return 0; } *protect = 1; return 0; }
        if (++e->quiet >= VKTS_QUIET) { e->state = VKTS_STATIC; return 1; }
        return 0;
    default: return 0;
    }
}
static inline int vktb_static_step(vktb_static *e, uint64_t sub, int wrote, int *protect) { return vktb_static_step2(e, sub, wrote, 0, protect); }
enum { VKTS_STALE = 64 };
typedef struct { vktb_static *e; uint32_t cap, max, n; uint64_t rebuilt_sub, full, rebuilds, dropped; } vktb_stable;
static inline uint32_t vktb_static_hash(uint64_t addr, uint64_t n, uint32_t cap) { return (uint32_t)(((addr ^ (n << 24)) * 0x9e3779b97f4a7c15ull) >> 32) & (cap - 1); }
static inline vktb_static *vktb_static_slot(vktb_stable *t, uint64_t addr, uint64_t n) {
    uint32_t h = vktb_static_hash(addr, n, t->cap);
    for (uint32_t step = 0; step < t->cap; step++) { vktb_static *e = &t->e[(h + step) & (t->cap - 1)]; if (!e->n || (e->addr == addr && e->n == n)) return e; }
    return NULL;
}
static inline int vktb_static_rebuild(vktb_stable *t, uint64_t sub) {
    vktb_static *old = (vktb_static *)malloc((size_t)t->cap * sizeof *old);
    if (!old) return 0;
    memcpy(old, t->e, (size_t)t->cap * sizeof *old); memset(t->e, 0, (size_t)t->cap * sizeof *old);
    uint32_t n = 0;
    for (uint32_t i = 0; i < t->cap; i++) {
        const vktb_static *o = &old[i];
        if (!o->n) continue;
        if (o->state == VKTS_DYNAMIC || sub - o->sub > VKTS_STALE) { t->dropped++; continue; }
        *vktb_static_slot(t, o->addr, o->n) = *o; n++;
    }
    free(old); t->n = n; t->rebuilds++;
    return 1;
}
static inline vktb_static *vktb_static_get(vktb_stable *t, uint64_t addr, uint64_t n, uint64_t sub, int *fresh) {
    *fresh = 0;
    vktb_static *e = vktb_static_slot(t, addr, n);
    if (e && e->n) return e;
    if (t->n >= t->max) {
        if (t->rebuilt_sub == sub || !vktb_static_rebuild(t, sub) || t->n >= t->max) { t->rebuilt_sub = sub; t->full++; return NULL; }
        t->rebuilt_sub = sub;
        e = vktb_static_slot(t, addr, n);
    }
    if (!e) { t->full++; return NULL; }
    *fresh = vktb_static_start(e, addr, n, sub); t->n++;
    return e;
}
#endif
