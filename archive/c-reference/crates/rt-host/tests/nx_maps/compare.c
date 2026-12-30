// Random section maps, sound and damaged, through the C before (old_nx_maps.h) and nx_maps.rs: the same entries, the same refusals, the same pieces of
// random reads. Fails too when a state it is there for was never reached. tests/test_nx_maps_old_c.py builds and runs it.
#include "old_nx_maps.h"
#include <stdio.h>
int64_t nx_map_count(const uint8_t *tb, size_t size, uint32_t per_set, uint32_t *bad_set);
void nx_map_relocs(const uint8_t *tb, size_t size, NxReloc *r, uint32_t n);
void nx_map_subsecs(const uint8_t *tb, size_t size, NxSubsec *s, uint32_t n, uint64_t data_end, uint32_t ctr_val, uint64_t sec_size);
int64_t nx_map_comps(const uint8_t *tb, size_t size, NxCompEntry *e, uint32_t n, uint64_t table_off, uint32_t *bad);
const NxReloc *nx_map_reloc_at(const NxReloc *r, uint32_t n, uint64_t off, size_t *len);
size_t nx_map_subsec_at(const NxSubsec *s, uint32_t n, uint64_t off, size_t len, uint8_t ctr[16]);
const NxCompEntry *nx_map_comp_at(const NxCompEntry *e, uint32_t n, uint64_t off, size_t *len);
_Bool nx_map_to_base(const NxReloc *r, uint32_t n, uint64_t off, uint64_t size, uint64_t *base_off);

enum { SOUND, UNSORTED, EQUAL, EMPTY, BAD_ROOT, BAD_SET, BAD_ENTRY, SEVERAL_SETS, NO_PIECE, CUT, WHOLE, WRAPS, TO_BASE, NOT_TO_BASE, STATES };
static const char *const state_name[STATES] = { "sound", "unsorted", "equal offsets", "empty", "bad root", "bad set", "bad entry", "several sets", "no piece",
                                                "cut piece", "whole piece", "wrapping read", "to base", "not to base" };
static long seen[STATES];
static uint64_t rng = 0x9E3779B97F4A7C15ull;
static uint64_t rnd(void) { rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17; return rng * 0x2545F4914F6CDD1Dull; }
static uint64_t below(uint64_t n) { return rnd() % n; }
#define SAME(c) do { if (!(c)) { printf("line %d: %s, round %d\n", __LINE__, #c, round); exit(1); } } while (0)

enum { RELOC = 0x14, SUBSEC = 0x10, COMP = 0x18 };
// a table of cnt entries of es bytes in 16 KiB nodes, `spare` bytes longer than it needs; its end in *total
static uint8_t *table(int es, uint32_t cnt, size_t spare, size_t *size, uint64_t *total) {
    uint32_t per = 0x3FF0 / es, sets = cnt ? (cnt + per - 1) / per : 1;
    uint64_t virt = 0, phys = 0;
    int runs = below(2) == 0;   // mostly entries that go on where the one before ends
    *size = 0x4000 * (size_t)(sets + 1) + spare;
    uint8_t *tb = calloc(1, *size);
    memcpy(tb + 4, &sets, 4);
    for (uint32_t i = 0; i < cnt; i++) {
        uint8_t *set = tb + 0x4000 * (i / per + 1), *e = set + 0x10 + es * (i % per);
        uint32_t ne = i % per + 1, len = 1 + (uint32_t)below(0x3000), word = es == RELOC ? below(runs ? 9 : 2) == 0 : (uint32_t)rnd();
        memcpy(e, &virt, 8);
        if (es != SUBSEC) memcpy(e + 8, &phys, 8);
        if (es == SUBSEC) memcpy(e + 0xC, &word, 4);
        if (es == RELOC) memcpy(e + 0x10, &word, 4);
        if (es == COMP) {
            uint32_t psize = len;
            if (!below(150)) len = (64u << 20) + (below(9) == 0);   // the largest block, and what LZ4 can make of a block at most
            if (!below(20)) psize = len + len / 255 + 16 + (below(40) == 0);
            e[0x10] = (uint8_t[]){ 0, 1, 3 }[below(3)]; memcpy(e + 0x14, &psize, 4);
        }
        virt += len;
        phys = runs ? phys + len : below(1 << 28);
        memcpy(set + 4, &ne, 4);
        memcpy(set + 8, &virt, 8);
    }
    memcpy(tb + 8, &virt, 8);
    *total = virt;
    return tb;
}
static void damage(uint8_t *tb, size_t size, int es, uint32_t cnt) {
    uint32_t per = 0x3FF0 / es;
    for (uint64_t k = 1 + below(3); k; k--) {
        uint32_t a = cnt ? (uint32_t)below(cnt) : 0, b = cnt ? (uint32_t)below(cnt) : 0;
        uint8_t *x = tb + 0x4000 * (a / per + 1) + 0x10 + es * (a % per), *y = tb + 0x4000 * (b / per + 1) + 0x10 + es * (b % per), t[RELOC + 4];
        uint32_t word = (uint32_t)(below(2) ? below(1100) : rnd());
        uint64_t wide = below(2) ? UINT64_MAX - below(0x4000) : rnd() >> below(64);
        switch (below(9)) {
        case 0: memcpy(t, x, es); memcpy(x, y, es); memcpy(y, t, es); break;
        case 1: memcpy(x, y, 8); break;   // two entries of one offset
        case 2: memcpy(x, &wide, 8); break;
        case 3: memcpy(x + (es == SUBSEC ? 0 : 8), &wide, 8); break;
        case 4: memcpy(tb + 8, &wide, 8); break;
        case 5: word = (uint32_t[]){ 0, 0x10001, word }[below(3)]; if (!below(2)) memcpy(tb + 4, &word, 4); break;   // 0x10001: 1 in 16 bits
        case 6: memcpy(tb + 0x4000 * (a / per + 1) + 4, &word, 4); break;
        case 7: if (es != SUBSEC) x[0x10] = es == RELOC ? 2 : below(2) ? 2 : 4; break;   // a storage index and types nobody writes
        default: tb[below(size)] ^= 1 << below(8);
        }
    }
}
static uint64_t some_offset(uint64_t near, uint64_t total) { uint64_t k = below(10); return k < 4 ? below(total + 1) : k < 8 ? near - below(3) + 1 : k < 9 ? UINT64_MAX - below(0x100) : rnd(); }
static size_t some_length(void) { return below(3) ? 1 + below(0x200) : 1 + below(0x20000); }
static void count_piece(int found, size_t len, size_t k, uint64_t off) {
    seen[!found ? NO_PIECE : k < len ? CUT : WHOLE]++;
    if (found && off + len < off) seen[WRAPS]++;
}
static void count_table(int64_t n, int odd, int dup, size_t sets) {
    seen[n < 0 ? (n == -1 ? BAD_ROOT : BAD_SET) : n == 0 ? EMPTY : odd ? UNSORTED : SOUND]++;
    if (n > 0 && dup) seen[EQUAL]++;
    if (n > 0 && sets > 1) seen[SEVERAL_SETS]++;
}

int main(int argc, char **argv) {
    int rounds = argc > 1 ? atoi(argv[1]) : 3000;
    for (int round = 0; round < rounds; round++) {
        int es = (int[]){ RELOC, SUBSEC, COMP }[round % 3], odd = 0, dup = 0;
        uint32_t cnt = (uint32_t)(below(8) ? below(40) : below(2500)), bad0 = 0, bad1 = 0;
        size_t size; uint64_t total;
        if (es == COMP) cnt++;   // comp_load refuses a count of 0
        uint8_t *tb = table(es, cnt, below(2) ? 0 : below(0x5000), &size, &total);
        if (below(2)) damage(tb, size, es, cnt);
        size_t cap = size / 0x4000 * 1023 + 1;
        if (es == RELOC) {
            NxReloc *a = calloc(cap, sizeof *a), *b = NULL;
            int64_t n = old_relocs(tb, size, a, &bad0);
            SAME(nx_map_count(tb, size, 0x3FF0 / 0x14, &bad1) == n && bad0 == bad1);
            if (n >= 0) {
                b = calloc((size_t)n + 1, sizeof *b);
                nx_map_relocs(tb, size, b, (uint32_t)n);
                for (int64_t i = 0; i < n; i++) SAME(a[i].virt == b[i].virt && a[i].phys == b[i].phys && a[i].end == b[i].end && a[i].patch == b[i].patch);
                for (int64_t i = 1; i < n; i++) { odd |= b[i].seq < b[i - 1].seq; dup |= b[i].virt == b[i - 1].virt; }
            }
            count_table(n, odd, dup, size / 0x4000 - 1);
            for (int q = 0; n >= 0 && q < 60; q++) {
                uint64_t off = some_offset(n ? a[below(n)].virt : 0, total), pa = 0, pb = 0;
                size_t len = some_length(), ka = len, kb = len;
                const NxReloc *x = old_reloc_at(a, (uint32_t)n, off, &ka), *y = nx_map_reloc_at(b, (uint32_t)n, off, &kb);
                SAME(!x == !y && (!x || x - a == y - b) && ka == kb);
                count_piece(x != NULL, len, ka, off);
                int ra = old_to_base(a, (uint32_t)n, off, len, &pa), rb = nx_map_to_base(b, (uint32_t)n, off, len, &pb);
                SAME(ra == rb && pa == pb);
                if (!ra) seen[NOT_TO_BASE]++; else if (ka < len) seen[TO_BASE]++;   // over more than one entry
            }
            free(a); free(b);
        } else if (es == SUBSEC) {
            NxSubsec *a = calloc(cap, sizeof *a), *b = NULL;
            uint64_t end = below(8) ? total : some_offset(total, total), sec = end + below(0x8000); uint32_t ctr = (uint32_t)rnd();
            int64_t n = old_subsecs(tb, size, a, &bad0, end, ctr, sec), m = nx_map_count(tb, size, 0x3FF, &bad1);
            SAME((n < 0 ? n : n - 1) == m && bad0 == bad1);
            if (n >= 0) {
                b = calloc((size_t)n, sizeof *b);
                nx_map_subsecs(tb, size, b, (uint32_t)n, end, ctr, sec);
                for (int64_t i = 0; i < n; i++) SAME(a[i].off == b[i].off && a[i].end == b[i].end && a[i].ctr_val == b[i].ctr_val);
                for (int64_t i = 1; i < n; i++) dup |= b[i].off == b[i - 1].off;
            }
            count_table(m, 0, dup, size / 0x4000 - 1);
            for (int q = 0; n >= 0 && q < 60; q++) {
                uint64_t off = some_offset(a[below(n)].off, total);
                size_t len = some_length(), ka = len;
                uint8_t ca[16], cb[16];
                memset(ca, 0x5A, 16); memset(cb, 0x5A, 16);
                const NxSubsec *x = old_subsec_at(a, (uint32_t)n, off, &ka);
                if (x) { uint32_t cv = x->ctr_val; for (int j = 0; j < 4; j++) { ca[7 - j] = (uint8_t)cv; cv >>= 8; } }
                SAME(nx_map_subsec_at(b, (uint32_t)n, off, len, cb) == (x ? ka : 0) && !memcmp(ca, cb, 16));
                count_piece(x != NULL, len, ka, off);
            }
            free(a); free(b);
        } else {
            uint32_t sets = (cnt + 681) / 682;
            size_t need = 0x4000 * (size_t)(sets + 1);
            uint64_t toff = below(4) ? 1ull << 40 : below(2) ? below(1 << 28) : total + below(3) - 1;
            NxCompEntry *a = calloc(cnt, sizeof *a), *b = calloc(cnt, sizeof *b);
            uint8_t *t = malloc(need);   // comp_load reads no more
            memcpy(t, tb, need);
            int64_t n = old_comps(t, a, cnt, toff, &bad0), m = nx_map_comps(t, need, b, cnt, toff, &bad1);
            SAME(n == m && bad0 == bad1);
            for (int64_t i = 0; i < (n == -1 ? 0 : n == -2 ? bad0 + 1 : n); i++) SAME(a[i].virt == b[i].virt && a[i].end == b[i].end && a[i].phys == b[i].phys && a[i].psize == b[i].psize && a[i].type == b[i].type);
            seen[n == -1 ? BAD_SET : n == -2 ? BAD_ENTRY : SOUND]++;
            for (int q = 0; n > 0 && q < 60; q++) {
                uint64_t off = some_offset(a[below(n)].virt, total);
                size_t len = some_length(), ka = len, kb = len;
                const NxCompEntry *x = old_comp_at(a, (uint32_t)n, off, &ka), *y = nx_map_comp_at(b, (uint32_t)n, off, &kb);
                SAME(!x == !y && (!x || x - a == y - b) && ka == kb);
                count_piece(x != NULL, len, ka, off);
            }
            free(a); free(b); free(t);
        }
        free(tb);
    }
    int missing = 0;
    for (int i = 0; i < STATES; i++) { printf("%s%s %ld", i ? ", " : "", state_name[i], seen[i]); missing |= seen[i] < 10; }
    printf("\n%s\n", missing ? "a state was hardly reached" : "the same");
    return missing;
}
