// The image memory blocks' extent allocator (crates/rt-memory/src/extents.rs): allocations never overlap, keep their alignment, take exactly their units, fill a block,
// and merge back to one free extent whatever the order they are given back in
#include <stdio.h>
#include <stdlib.h>
#include "../../include/pn_memory.h"
static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)
#define UNITS 262144u   // a 64 MiB block of 256-byte units
static uint8_t owner[UNITS];
typedef struct { int64_t u; uint32_t n; } run;
static run live[UNITS];
int main(void) {
    PnMemExtents *l = pn_mem_ext_new(UNITS); CHECK(l != NULL, "init");
    CHECK(pn_mem_ext_empty(l) && pn_mem_ext_nf(l) == 1, "a new block is one free extent");
    int64_t u = pn_mem_ext_alloc(l, UNITS, 1); CHECK(u == 0, "the whole block at 0 (%lld)", (long long)u);
    CHECK(pn_mem_ext_alloc(l, 1, 1) < 0 && pn_mem_ext_nf(l) == 0, "a full block has no unit");
    pn_mem_ext_release(l, 0, UNITS); CHECK(pn_mem_ext_empty(l) && pn_mem_ext_nf(l) == 1, "and is one extent again");
    // exact sizes: 7 units take 7, and the next allocation starts right after
    int64_t a = pn_mem_ext_alloc(l, 7, 1), b = pn_mem_ext_alloc(l, 9, 1), c = pn_mem_ext_alloc(l, 16, 16);
    CHECK(a == 0 && b == 7 && c == 16, "first fit, exact sizes, alignment (%lld %lld %lld)", (long long)a, (long long)b, (long long)c);
    CHECK(pn_mem_ext_used(l) == 32, "32 units used (%u)", pn_mem_ext_used(l));
    pn_mem_ext_release(l, 7, 9);
    CHECK(pn_mem_ext_release(l, 7, 9) == -2 && pn_mem_ext_release(l, 8, 2) == -2 && pn_mem_ext_used(l) == 23, "a double free or a range inside a free extent is refused, used unchanged (%u)", pn_mem_ext_used(l));
    pn_mem_ext_release(l, 0, 7); pn_mem_ext_release(l, 16, 16); CHECK(pn_mem_ext_empty(l) && pn_mem_ext_nf(l) == 1, "freed in any order, merged");
    // random sizes and alignments, random order
    int n = 0; srand(7); uint64_t used = 0;
    for (int step = 0; step < 300000; step++) {
        if (n && (rand() % 3 == 0)) {
            int j = rand() % n; run r = live[j]; live[j] = live[--n];
            for (uint32_t x = 0; x < r.n; x++) owner[r.u + x] = 0;
            CHECK(pn_mem_ext_release(l, (uint32_t)r.u, r.n) == 0, "free"); used -= r.n;
        } else {
            uint32_t sz = 1 + (uint32_t)(rand() % (rand() % 8 ? 64 : 4096)), al = 1u << (rand() % 7);
            int64_t x = pn_mem_ext_alloc(l, sz, al);
            if (x < 0) continue;
            CHECK(x % al == 0 && x + sz <= UNITS, "%u units at %lld, alignment %u", sz, (long long)x, al);
            for (uint32_t y = 0; y < sz; y++) { if (owner[x + y]) { CHECK(0, "unit %lld given twice", (long long)(x + y)); break; } owner[x + y] = 1; }
            live[n++] = (run){x, sz}; used += sz;
        }
        if (fails > 10) break;
    }
    CHECK(used == pn_mem_ext_used(l), "used units %u, counted %llu", pn_mem_ext_used(l), (unsigned long long)used);
    uint32_t pa = 0, pn = 0, ca = 0, cn = 0;
    for (uint32_t i = 1; i < pn_mem_ext_nf(l); i++)
        CHECK(pn_mem_ext_at(l, i - 1, &pa, &pn) && pn_mem_ext_at(l, i, &ca, &cn) && pa + pn < ca, "free extents sorted and apart (%u)", i);
    while (n) { run r = live[--n]; pn_mem_ext_release(l, (uint32_t)r.u, r.n); }
    CHECK(pn_mem_ext_empty(l) && pn_mem_ext_nf(l) == 1 && pn_mem_ext_at(l, 0, &ca, &cn) && ca == 0 && cn == UNITS, "everything given back leaves one free extent");
    pn_mem_ext_free(l);
    printf("t_android_imgmem: %s\n", fails ? "FAILED" : "ok");
    return fails != 0;
}
