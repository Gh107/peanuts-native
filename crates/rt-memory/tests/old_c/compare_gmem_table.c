// SPDX-License-Identifier: GPL-3.0-only
// Raw global memory's table as rt-memory writes it (src/gmem_table.rs) against the C it was (vka_gmem.h and the fill of vka_draw.c gmem_map at b300d3497):
// the same bytes for random chunks, and the same sink
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "../../../../engine/gfx/nvn/dmsh_abi.h"
#include "../../../../engine/include/pn_memory.h"

#define N DMSH_GMEM_MAP_ENTRIES
#define BYTES ((size_t)N * DMSH_GMEM_MAP_ENTRY)

static void old_hints(uint8_t *table, const uint64_t *lo, const uint64_t *hi, int k) {
    for (uint32_t e = 1; e < N; e++) memset(table + (size_t)e * DMSH_GMEM_MAP_ENTRY + 6 * 4, 0, 4);
    for (int i = 0; i < k && i + 1 < N; i++) {
        uint64_t size = 1ull << DMSH_GMEM_HINT_SHIFT, first = (lo[i] + size - 1) >> DMSH_GMEM_HINT_SHIFT, last = hi[i] >> DMSH_GMEM_HINT_SHIFT;
        for (uint64_t c = first; c < last && c < (1ull << (32 - 13)); c++) {
            uint32_t e = (uint32_t)(c & (N - 1));
            if (!e) continue;
            uint32_t hint = (uint32_t)(c << 13 | (unsigned)(i + 1));
            memcpy(table + (size_t)e * DMSH_GMEM_MAP_ENTRY + 6 * 4, &hint, sizeof hint);
        }
    }
}
static void old_table(uint8_t *t, uint64_t sink, const uint64_t *lo, const uint64_t *hi, const uint64_t *bda, int k) {
    memset(t, 0xff, BYTES); memset(t, 0, DMSH_GMEM_MAP_ENTRY);
    memcpy(t + 24, &sink, 8);
    for (int i = 0; i < k && i + 1 < N; i++) {
        uint64_t e[4] = {lo[i], hi[i], bda[i] - lo[i], 0};
        memcpy(t + (size_t)(i + 1) * DMSH_GMEM_MAP_ENTRY, e, sizeof e);
    }
    old_hints(t, lo, hi, k);
}
static uint64_t old_sink(uint64_t raw) { return (raw + (1u << 13) - 1) & ~(uint64_t)((1u << 13) - 1); }

static uint64_t seed = 0x9e3779b97f4a7c15ull;
static uint64_t rnd(void) { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; return seed; }

int main(void) {
    static uint8_t was[BYTES], is[BYTES];
    static uint64_t lo[N + 8], hi[N + 8], bda[N + 8];
    static const int counts[] = {0, 1, 2, 600, N - 2, N - 1, N, N + 8, -1};
    enum { ROUNDS = 3000 };
    uint64_t hints = 0;
    for (int r = 0; r < ROUNDS; r++) {
        int k = r % 4 ? (int)(rnd() % 300) : counts[r / 4 % (int)(sizeof counts / sizeof *counts)];
        // chunks in address order, 4 KiB pages: from the start, over 8 GiB (two hints for an entry), around the last tag, or up to the end of 64 bits
        static const uint64_t from[] = {0, 1ull << 30, (1ull << 34) - (64ull << 20), (1ull << 40) - (256ull << 20), 0 - (1ull << 32)};
        uint64_t at = from[rnd() % 5], step = 1ull << (12 + rnd() % 14);
        for (int i = 0; i < k; i++) {
            lo[i] = at + (rnd() % step & ~4095ull);
            hi[i] = lo[i] + 4096 + (rnd() % (4 * step) & ~4095ull);
            bda[i] = rnd();
            at = hi[i];
        }
        uint64_t sink = rnd();
        old_table(was, sink, lo, hi, bda, k);
        memset(is, (int)rnd(), sizeof is);
        pn_mem_gmem_table(is, sink, lo, hi, bda, k);
        if (memcmp(was, is, sizeof was)) {
            size_t b = 0; while (was[b] == is[b]) b++;
            printf("compare_gmem_table: round %d, %d chunks: entry %zu byte %zu is %02x, was %02x\n", r, k, b / DMSH_GMEM_MAP_ENTRY, b % DMSH_GMEM_MAP_ENTRY, is[b], was[b]);
            return 1;
        }
        for (uint32_t e = 1; e < N; e++) { uint32_t h; memcpy(&h, is + (size_t)e * DMSH_GMEM_MAP_ENTRY + 24, 4); hints += h != 0; }
        uint64_t raw = rnd();
        if (old_sink(raw) != pn_mem_gmem_sink_at(raw)) { printf("compare_gmem_table: the sink of %" PRIx64 "\n", raw); return 1; }
    }
    if (!hints) { printf("compare_gmem_table: no hint was written\n"); return 1; }
    printf("compare_gmem_table: ok (%d tables, %" PRIu64 " hints)\n", ROUNDS, hints);
    return 0;
}
