// SPDX-License-Identifier: GPL-3.0-only
// The tile blocks and an image's tile layout of engine/gfx/vk_android/vka_sparse.c as they were in C, for compare_sparse_tiles.c. Not built into any host. A block's
// device memory is a number the comparison counts up, and the log lines are left out.
#pragma once
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#define TILE 65536u
#define BLOCK_TILES 1024u
typedef struct { uint64_t dm; uint32_t type, used; uint64_t bits[BLOCK_TILES / 64]; uint64_t free_at; } tblock;
static tblock **g_tb; static uint32_t g_ntb, g_ctb;
static uint64_t old_next, old_now, old_freed[64]; static int old_nfreed, old_reads;   // the next block's memory, the sparse timeline, the memory freed and how often the timeline was read
static int grow(void **p, uint32_t *cap, uint32_t n, size_t sz) {
    if (n < *cap) return 1;
    uint32_t c = *cap ? *cap * 2 : 256; void *q = realloc(*p, (size_t)c * sz); if (!q) return 0; *p = q; *cap = c; return 1;
}
static uint64_t stl_now(void) { old_reads++; return old_now; }
static void blocks_trim(void) {
    uint64_t now = 0; int got = 0;
    for (uint32_t i = 0; i < g_ntb; i++) {
        tblock *b = g_tb[i]; if (!b || b->used) continue;
        int other = 0; for (uint32_t j = 0; j < g_ntb && !other; j++) other = j != i && g_tb[j] && g_tb[j]->type == b->type && g_tb[j]->used < BLOCK_TILES;
        if (!other) continue;
        if (!got) { now = stl_now(); got = 1; }
        if (b->free_at > now) continue;
        old_freed[old_nfreed++ % 64] = b->dm; free(b); g_tb[i] = NULL;
    }
}
static uint32_t slot_take(uint32_t type) {
    tblock *b = NULL; uint32_t bi = 0;
    for (uint32_t i = 0; i < g_ntb && !b; i++) if (g_tb[i] && g_tb[i]->type == type && g_tb[i]->used < BLOCK_TILES) { b = g_tb[i]; bi = i; }
    if (!b) {
        for (bi = 0; bi < g_ntb && g_tb[bi]; bi++) {}
        if (bi == g_ntb && !grow((void **)&g_tb, &g_ctb, g_ntb, sizeof *g_tb)) return 0;
        if (!(b = calloc(1, sizeof *b))) return 0;
        b->dm = ++old_next;
        b->type = type; g_tb[bi] = b; if (bi == g_ntb) g_ntb++;
    }
    for (uint32_t w = 0; w < BLOCK_TILES / 64; w++) if (~b->bits[w]) {
        uint32_t k = (uint32_t)__builtin_ctzll(~b->bits[w]); b->bits[w] |= 1ull << k; b->used++;
        return bi * BLOCK_TILES + w * 64 + k + 1;
    }
    return 0;
}
static int slot_give(uint32_t id, uint64_t at) {   // 0: given back twice
    id--; tblock *b = id / BLOCK_TILES < g_ntb ? g_tb[id / BLOCK_TILES] : NULL; uint32_t k = id % BLOCK_TILES;
    if (!b || !(b->bits[k / 64] >> (k % 64) & 1)) return 0;
    b->bits[k / 64] &= ~(1ull << (k % 64)); b->used--; if (at > b->free_at) b->free_at = at;
    return 1;
}
static uint64_t slot_mem(uint32_t id, uint64_t *off) { id--; *off = (uint64_t)(id % BLOCK_TILES) * TILE; return g_tb[id / BLOCK_TILES]->dm; }

typedef struct { uint32_t w, h, layers, tiled, mtfl, tw, th, lofs[16], ntx[16], nty[16], per_layer; } old_img;
static int old_layout(old_img *s, uint32_t w, uint32_t h, uint32_t tw, uint32_t th, uint32_t layers, uint32_t mtfl) {
    memset(s, 0, sizeof *s);
    s->w = w; s->h = h; s->layers = layers; s->tw = tw; s->th = th; s->mtfl = mtfl;
    if (s->mtfl > 16) return 0;
    for (uint32_t lv = 0; lv < s->mtfl; lv++) {
        uint32_t lw = w >> lv ? w >> lv : 1, lh = h >> lv ? h >> lv : 1;
        s->ntx[lv] = (lw + tw - 1) / tw; s->nty[lv] = (lh + th - 1) / th; s->lofs[lv] = s->per_layer; s->per_layer += s->ntx[lv] * s->nty[lv];
    }
    return 1;
}
static int64_t old_index(const old_img *s, uint32_t lv, uint32_t ly, uint32_t tx, uint32_t ty) {
    if (ly >= s->layers || tx >= s->ntx[lv] || ty >= s->nty[lv]) return -1;
    return (int64_t)((size_t)ly * s->per_layer + s->lofs[lv] + (size_t)ty * s->ntx[lv] + tx);
}
static void old_rect(const old_img *s, uint32_t lv, uint32_t tx, uint32_t ty, uint32_t r[4]) {
    uint32_t lw = s->w >> lv ? s->w >> lv : 1, lh = s->h >> lv ? s->h >> lv : 1, x = tx * s->tw, y = ty * s->th;
    r[0] = x; r[1] = y; r[2] = x + s->tw <= lw ? s->tw : lw - x; r[3] = y + s->th <= lh ? s->th : lh - y;
}
