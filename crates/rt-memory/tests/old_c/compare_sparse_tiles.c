// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-memory/src/sparse_tiles.rs against the C it was ported from (old_sparse_tiles.h): the same slots taken, given back and trimmed in both, and the same images laid
// out. It also fails when no block was freed, none was kept for its unbind, or no slot was given back twice.
#include <stdio.h>
#include "old_sparse_tiles.h"
#include "pn_memory.h"
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
static long nf, taken, twice, edges, outside;
#define CHECK(c, ...) do { if (!(c) && nf++ < 10) { printf("FAIL line %d: ", __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)
static uint64_t new_next, new_freed[64]; static int new_nfreed, new_reads;
static uint64_t new_now(void) { new_reads++; return old_now; }
static void new_free(uint64_t m) { new_freed[new_nfreed++ % 64] = m; }
static uint32_t new_take(uint32_t type) {   // as vka_sparse.c slot_take
    uint32_t id = pn_mem_tile_take(type);
    if (id) return id;
    pn_mem_tile_add(type, ++new_next);
    return pn_mem_tile_take(type);
}

static void slots(void) {
    enum { MOST = 9000 };
    static uint32_t have[MOST]; int n = 0, most = 0; long kept = 0;
    for (long r = 0; r < 4000000; r++) {
        if (r % 40000 == 0) most = (int)(rnd() % MOST);   // the tiles wanted now: images come and go
        if (n < most && rnd() % 4) {
            uint32_t type = (uint32_t)(rnd() % 3), a = slot_take(type), b = new_take(type);
            uint64_t x, y;
            CHECK(a == b && a, "step %ld: took C %u, Rust %u", r, a, b);
            CHECK(slot_mem(a, &x) == pn_mem_tile_memory(b, &y) && x == y, "step %ld: the memory of %u", r, a);
            have[n++] = a; taken++;
        } else if (n && (n > most || rnd() % 2)) {
            int i = (int)(rnd() % (uint64_t)n); uint32_t id = have[i]; uint64_t at = old_now + rnd() % 4;
            int a = slot_give(id, at), b = pn_mem_tile_give(id, at);
            CHECK(a && b, "step %ld: gave %u back, C %d, Rust %d", r, id, a, b);
            have[i] = have[--n];
            if (rnd() % 64 == 0) { a = slot_give(id, at); b = pn_mem_tile_give(id, at); CHECK(a == b, "step %ld: %u twice, C %d, Rust %d", r, id, a, b); twice += !a; }
        }
        if (rnd() % 16 == 0) old_now++;
        if (rnd() % 8 == 0) {
            int f = old_nfreed, q = old_reads;
            blocks_trim(); pn_mem_tile_trim(new_now, new_free);
            CHECK(old_nfreed == new_nfreed && old_reads == new_reads && !memcmp(old_freed, new_freed, sizeof old_freed), "step %ld: the blocks freed, C %d, Rust %d", r, old_nfreed, new_nfreed);
            kept += old_reads != q && old_nfreed == f;
        }
        if (rnd() % 256 == 0) {
            uint64_t used = 0; uint32_t nb = 0, count; for (uint32_t i = 0; i < g_ntb; i++) if (g_tb[i]) { nb++; used += g_tb[i]->used; }
            CHECK(pn_mem_tile_used(&count) == used && count == nb && used == (uint64_t)n, "step %ld: the count", r);
        }
    }
    CHECK(old_nfreed && kept && twice, "blocks freed %d, kept %ld, given twice %ld", old_nfreed, kept, twice);
}

static void images(void) {
    for (long r = 0; r < 300000; r++) {
        uint32_t w = 1 + (uint32_t)(rnd() % 16384), h = 1 + (uint32_t)(rnd() % 16384), tw = 64u << rnd() % 4, th = 64u << rnd() % 4, layers = 1 + (uint32_t)(rnd() % 70), levels = (uint32_t)(rnd() % 18);
        old_img a; PnTileLevels b;
        int x = old_layout(&a, w, h, tw, th, layers, levels), y = pn_mem_tile_levels(&b, w, h, tw, th, layers, levels);
        CHECK(x == y, "image %ld of %u levels: C %d, Rust %d", r, levels, x, y);
        if (!x || !levels) continue;
        CHECK(a.per_layer == b.layer_tiles && !memcmp(a.lofs, b.first, sizeof a.lofs) && !memcmp(a.ntx, b.across, sizeof a.ntx) && !memcmp(a.nty, b.down, sizeof a.nty), "image %ld: its levels", r);
        for (int k = 0; k < 16; k++) {
            uint32_t lv = (uint32_t)(rnd() % levels), ly = (uint32_t)(rnd() % (layers + 1)), tx = (uint32_t)(rnd() % (a.ntx[lv] + 1)), ty = (uint32_t)(rnd() % (a.nty[lv] + 1));
            int64_t i = old_index(&a, lv, ly, tx, ty);
            CHECK(i == pn_mem_tile_index(&b, lv, ly, tx, ty), "image %ld: level %u layer %u tile %u,%u", r, lv, ly, tx, ty);
            if (i < 0) { outside++; continue; }
            uint32_t q[4]; old_rect(&a, lv, tx, ty, q); PnTileRect p = pn_mem_tile_rect(&b, lv, tx, ty);
            CHECK(q[0] == p.x && q[1] == p.y && q[2] == p.width && q[3] == p.height, "image %ld: level %u tile %u,%u's texels", r, lv, tx, ty);
            edges += q[2] != tw || q[3] != th;
        }
    }
    CHECK(edges && outside, "tiles at an edge %ld, outside %ld", edges, outside);
}

int main(void) {
    slots();
    images();
    printf("sparse tiles: %ld slots taken, %d blocks freed, %ld tiles at an edge, %ld different\n", taken, old_nfreed, edges, nf);
    return nf != 0;
}
