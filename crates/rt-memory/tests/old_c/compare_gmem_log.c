// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-memory/src/gmem_log.rs against the C it was ported from (old_gml.h): the size of each format, and what a walk of random logs hands to its two functions, in order,
// with the overflow answer; empty, sparse, dense and full logs. Built and run by tests/test_gmem_log_old_c.py. It also fails when a case was never reached.
#include "old_gml.h"
#include "pn_memory.h"
#include <stdio.h>
#include <string.h>

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
typedef struct { uint64_t n, hash, first, last; } seen;
static void add(seen *s, uint64_t v) { if (!s->n++) s->first = v; s->last = v; s->hash = (s->hash ^ v) * 0x100000001b3ull; s->hash ^= s->hash >> 29; }
static void entry(void *a, int k) { add(a, (uint64_t)k << 1); }
static void page(void *a, uint64_t p) { add(a, p << 1 | 1); }

int main(void) {
    enum { WORDS = VKA_GML_MAX_BYTES / 4 };
    static uint32_t w[WORDS + 2];
    long failed = 0, logs[2] = {0}, full[2] = {0}, found[2] = {0};
    if (PN_MEM_GMEM_LOG_MAX_BYTES != VKA_GML_MAX_BYTES) { printf("DIFF largest log: %d, %d\n", (int)VKA_GML_MAX_BYTES, (int)PN_MEM_GMEM_LOG_MAX_BYTES); failed++; }
    for (unsigned d = 0; d < 8; d++) if (vka_gml_bytes(d) != pn_mem_gmem_log_bytes(d & VKA_ABI_LOG_PAGES)) { printf("DIFF size for %u\n", d); failed++; }
    for (int i = 0; i < 200000; i++) {
        unsigned differs = rnd() % 4; int pages = differs & VKA_ABI_LOG_PAGES, kind = rnd() % 4;
        memset(w, 0, sizeof w);
        w[WORDS] = w[WORDS + 1] = ~0u;   // (past the largest log: read by neither)
        if (!pages) for (int k = VKA_GML_BITMAP_BYTES / 4; k < WORDS; k++) w[k] = ~0u;
        int nw = pages ? WORDS : VKA_GML_BITMAP_BYTES / 4;
        if (kind == 1) for (int k = rnd() % 40; k >= 0; k--) w[rnd() % nw] |= 1u << rnd() % 32;
        if (kind == 2) for (int k = 0; k < nw; k++) w[k] = (uint32_t)rnd();
        if (kind == 3) for (int k = 0; k < nw; k++) w[k] = ~0u;
        if (rnd() % 2) w[0] = rnd() % 2 ? 1 : 0;   // the empty entry's bit, or the overflow word
        seen a = {0}, b = {0};
        int x = vka_gml_walk(w, differs, entry, page, &a), y = pn_mem_gmem_log_walk(w, pages, entry, page, &b);
        if ((x != y || memcmp(&a, &b, sizeof a)) && failed++ < 10) printf("DIFF log %d (differs %u, kind %d): %llu found, overflow %d; %llu, %d\n", i, differs, kind, (unsigned long long)a.n, x, (unsigned long long)b.n, y);
        logs[pages]++; full[pages] += x; found[pages] += a.n != 0;
    }
    printf("%ld bitmaps, %ld with entries; %ld page sets, %ld with pages, %ld overflowed: %ld differ\n", logs[0], found[0], logs[1], found[1], full[1], failed);
    return failed || !found[0] || found[0] == logs[0] || !found[1] || found[1] == logs[1] || !full[1] || full[1] == logs[1];
}
