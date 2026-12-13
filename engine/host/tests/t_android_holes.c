// PEANUTS: guest memory given back inside a placed segment (engine/gfx/vk_android/vka_holes.h; vka_mem.c "Ranges given back inside placed memory"): the table of holes
// (ranges joined, cut, looked up), what a give-back means for a segment, the parts of a segment a lookup answers for, and a model of vka_mem_release, the lookups and
// the placing again (vka_mem.c compact, join, unplace) checked page by page against a plain map of what is placed. A segment a give-back covers whole, or whose every
// byte has been given back, stays (all holes) until the pools that reference it are finalized (vka_holes.h vkh_release_plan): the pools below check that a finalize
// after such a give-back drops its reference on the right segment and leaves no Vulkan memory behind
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "../../gfx/vk_android/vka_holes.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

static int sane(const vkh_tab *t) {   // sorted, disjoint, not touching, none empty
    for (int i = 0; i < t->n; i++) { if (t->r[i].hi <= t->r[i].lo) return 0; if (i && t->r[i].lo <= t->r[i - 1].hi) return 0; }
    return 1;
}

// The model: segments as vka_mem.c's table holds them (sorted, disjoint), and per page what the GPU sees of the CPU's pages: 0 no segment, 1 placed, 2 a hole
enum { PG = 4096, NPG = 512, MAXSEG = 64 };
typedef struct { uint64_t lo, hi; int refs; } seg;   // refs: the pools that reference it (vka_mem.c seg_t.refs)
static seg g_s[MAXSEG]; static int g_n; static vkh_tab g_h; static unsigned char g_want[NPG];
static int g_allocs;   // Vulkan memory allocated (a segment placed) and not freed (a segment given back: unplace, or joined into another)
static const uint64_t BASE = 0x4000000000ull;
static uint64_t pa(int p) { return BASE + (uint64_t)p * PG; }
static void seg_del(int k) { memmove(&g_s[k], &g_s[k + 1], (size_t)(g_n - k - 1) * sizeof *g_s); g_n--; }
static void place(int p0, int p1) {   // a new segment over pages [p0, p1) (the caller picked a free range)
    int i = 0; while (i < g_n && g_s[i].lo < pa(p0)) i++;
    memmove(&g_s[i + 1], &g_s[i], (size_t)(g_n - i) * sizeof *g_s); g_s[i] = (seg){pa(p0), pa(p1), 1}; g_n++; g_allocs++;
    for (int p = p0; p < p1; p++) g_want[p] = 1;
}
static void unplace(int k) {   // the segment's last reference went (uncover, detach): unplace, then unplace_all's holes_gone
    for (uint64_t a = g_s[k].lo; a < g_s[k].hi; a += PG) g_want[(a - BASE) / PG] = 0;
    CHECK(vkh_cut(&g_h, g_s[k].lo, g_s[k].hi), "cut"); seg_del(k); g_allocs--;
}
static void release(uint64_t lo, uint64_t hi) {   // vka_mem_release: every segment the range touches keeps it as a hole (no segment goes here)
    for (int k = 0; k < g_n; k++) {
        uint64_t clo, chi; int w = vkh_release_plan(&g_h, g_s[k].lo, g_s[k].hi, lo, hi, 1, &clo, &chi);
        CHECK(w != VKH_GO, "release %#llx: the segment would go", (unsigned long long)lo);
        if (w == VKH_HOLE) for (uint64_t a = clo; a < chi; a += PG) g_want[(a - BASE) / PG] = 2;
    }
}
static void drop(int k) { if (--g_s[k].refs <= 0) unplace(k); }   // one pool that references segment k is finalized
static void heal(int k) {   // compact: the segment's map made whole
    CHECK(vkh_cut(&g_h, g_s[k].lo, g_s[k].hi), "cut");
    for (uint64_t a = g_s[k].lo; a < g_s[k].hi; a += PG) g_want[(a - BASE) / PG] = 1;
}
static void join_all(void) {   // vka_mem_join_due's coalescing: segments end to end become one, and the holes in them end
    for (int k = 0; k + 1 < g_n;) {
        if (g_s[k].hi != g_s[k + 1].lo) { k++; continue; }
        g_s[k].hi = g_s[k + 1].hi; g_s[k].refs += g_s[k + 1].refs; seg_del(k + 1); g_allocs--;   // (two allocations become one: join_finish)
        CHECK(vkh_cut(&g_h, g_s[k].lo, g_s[k].hi), "cut");
        for (uint64_t a = g_s[k].lo; a < g_s[k].hi; a += PG) g_want[(a - BASE) / PG] = 1;
    }
}
static int lookup(uint64_t a, uint64_t *plo, uint64_t *phi) {   // vka_mem.c lookup: the part of a's segment that holds a and no hole
    for (int k = 0; k < g_n; k++) if (g_s[k].lo <= a && a < g_s[k].hi) return vkh_piece(&g_h, g_s[k].lo, g_s[k].hi, a, plo, phi);
    return 0;
}
static void verify(const char *what, int step) {
    CHECK(sane(&g_h), "%s %d: the table is not sorted and disjoint", what, step);
    uint64_t hb = 0;
    for (int p = 0; p < NPG; p++) {
        uint64_t plo = 0, phi = 0; int got = lookup(pa(p), &plo, &phi);
        CHECK(got == (g_want[p] == 1), "%s %d: page %d placed %d, the model says %d", what, step, p, got, g_want[p]);
        if (got) {   // the part holds the page, lies in its segment, and every page of it is placed
            CHECK(plo <= pa(p) && pa(p) < phi, "%s %d: page %d outside its part", what, step, p);
            for (uint64_t a = plo; a < phi; a += PG) CHECK(g_want[(a - BASE) / PG] == 1, "%s %d: the part of page %d holds page %llu, which is not placed", what, step, p, (unsigned long long)((a - BASE) / PG));
        }
        if (g_want[p] == 2) hb += PG;
        CHECK(vkh_over(&g_h, pa(p), pa(p) + PG) == (g_want[p] == 2), "%s %d: page %d hole %d, the model says %d", what, step, p, vkh_over(&g_h, pa(p), pa(p) + PG), g_want[p]);
    }
    CHECK(vkh_bytes(&g_h) == hb, "%s %d: %llu bytes of holes, the model says %llu", what, step, (unsigned long long)vkh_bytes(&g_h), (unsigned long long)hb);
    for (int k = 0; k < g_n; k++) {   // the parts in order (vka_mem_chunks) are exactly the placed pages of the segment
        uint64_t at = g_s[k].lo, a, e, prev = 0, n = 0, want = 0;
        while (vkh_next_piece(&g_h, g_s[k].lo, g_s[k].hi, &at, &a, &e)) {
            CHECK(a < e && a >= g_s[k].lo && e <= g_s[k].hi && (!n || a > prev), "%s %d: parts out of order", what, step);
            for (uint64_t x = a; x < e; x += PG) CHECK(g_want[(x - BASE) / PG] == 1, "%s %d: a part holds a page that is not placed", what, step);
            n += e - a; prev = e;
        }
        for (uint64_t x = g_s[k].lo; x < g_s[k].hi; x += PG) want += g_want[(x - BASE) / PG] == 1 ? PG : 0;
        CHECK(n == want, "%s %d: the parts of segment %d hold %llu bytes, the model says %llu", what, step, k, (unsigned long long)n, (unsigned long long)want);
        CHECK(g_s[k].refs > 0, "%s %d: segment %d is still there with no pool referencing it", what, step, k);
    }
}
// Pools over the model (vka_mem.c mtl_pool_need's cover and mtl_pool_del's uncover): each lists the segments it references by start, as seglist does
typedef struct { uint64_t lo, hi, segs[8]; int nseg; } pool;
static int seg_at(uint64_t lo) { for (int k = 0; k < g_n; k++) if (g_s[k].lo == lo) return k; return -1; }
static void cover(pool *p) {   // the pool's range placed: references on the segments there (a hole in one is placed again: compact), a segment over each gap
    for (uint64_t a = p->lo; a < p->hi;) {
        int k = -1; for (int i = 0; i < g_n; i++) if (g_s[i].lo <= a && a < g_s[i].hi) k = i;
        if (k >= 0) {
            if (vkh_over(&g_h, a, p->hi < g_s[k].hi ? p->hi : g_s[k].hi)) heal(k);
            int has = 0; for (int j = 0; j < p->nseg; j++) has |= p->segs[j] == g_s[k].lo;
            if (!has) { g_s[k].refs++; p->segs[p->nseg++] = g_s[k].lo; }
            a = g_s[k].hi; continue;
        }
        uint64_t e = p->hi; for (int i = 0; i < g_n; i++) if (g_s[i].lo > a && g_s[i].lo < e) e = g_s[i].lo;
        place((int)((a - BASE) / PG), (int)((e - BASE) / PG)); p->segs[p->nseg++] = a; a = e;
    }
}
static void finalize(pool *p) {   // uncover: a reference dropped on the segment at each start the pool lists, the segment given back at its last
    for (int j = 0; j < p->nseg; j++) { int k = seg_at(p->segs[j]); if (k >= 0) drop(k); }
    p->nseg = 0;
}
static int placed_all(uint64_t lo, uint64_t hi) { uint64_t a, e; for (uint64_t x = lo; x < hi; x += PG) if (!lookup(x, &a, &e)) return 0; return 1; }
static int placed_none(uint64_t lo, uint64_t hi) { uint64_t a, e; for (uint64_t x = lo; x < hi; x += PG) if (lookup(x, &a, &e)) return 0; return 1; }
static void reset(void) { while (g_n) seg_del(0); g_h.n = 0; g_allocs = 0; memset(g_want, 0, sizeof g_want); }
// Xenoblade Chronicles X: pools of 0x2000, 0x3000 and 0x5000 in a 0x30000 block the game maps with MapPhysicalMemory; its main thread unmaps the block while another
// thread finalizes the pools, in either order
static void pools(void) {
    // Release, then finalize: the segments stay (all holes, not placed) until each pool's own finalize gives its segment back
    reset();
    { pool a = {pa(100), pa(102)}, b = {pa(102), pa(105)}, c = {pa(105), pa(110)};
      cover(&a); cover(&b); cover(&c); verify("pools", 0);
      CHECK(g_n == 3 && g_allocs == 3 && placed_all(pa(100), pa(110)), "three pools, three segments, all placed");
      release(pa(96), pa(144)); verify("pools", 1);
      CHECK(g_n == 3 && g_allocs == 3 && placed_none(pa(96), pa(144)), "given back under the live pools: the segments stay, nothing placed there");
      finalize(&b); verify("pools", 2); CHECK(g_n == 2 && seg_at(pa(102)) < 0 && seg_at(pa(100)) >= 0 && seg_at(pa(105)) >= 0, "b's finalize gives back b's segment, and only it");
      finalize(&a); finalize(&c); verify("pools", 3);
      CHECK(g_n == 0 && g_allocs == 0 && g_h.n == 0, "every pool finalized: no segment, no Vulkan memory, no hole left (%d, %d, %d)", g_n, g_allocs, g_h.n); }
    // Finalize, then release: the segment went with its pool, the release finds nothing
    reset();
    { pool a = {pa(100), pa(103)};
      cover(&a); finalize(&a); verify("pools", 4); CHECK(g_n == 0 && g_allocs == 0, "finalized first: the segment went");
      release(pa(96), pa(144)); verify("pools", 5); CHECK(g_n == 0 && g_h.n == 0 && g_allocs == 0, "the release after it: nothing to do"); }
    // One release over two pools, each segment covered whole, then finalized in the other order
    reset();
    { pool a = {pa(200), pa(203)}, b = {pa(210), pa(215)};
      cover(&a); cover(&b);
      release(pa(200), pa(215)); verify("pools", 6); CHECK(g_n == 2 && vkh_covers(&g_h, pa(200), pa(203)) && vkh_covers(&g_h, pa(210), pa(215)), "both segments stay, all holes");
      finalize(&b); finalize(&a); verify("pools", 7); CHECK(g_n == 0 && g_allocs == 0 && g_h.n == 0, "both finalized: nothing left"); }
    // A new pool at the same address after the release, before the old pool's finalize: the old finalize must not drop the new pool's segment
    reset();
    { pool a = {pa(300), pa(305)}, b = {pa(300), pa(305)};
      cover(&a); release(pa(300), pa(305)); verify("pools", 8);
      cover(&b); verify("pools", 9); CHECK(g_n == 1 && g_s[0].refs == 2 && placed_all(pa(300), pa(305)), "the new pool references the same segment, placed again");
      finalize(&a); verify("pools", 10); CHECK(g_n == 1 && g_s[0].refs == 1 && placed_all(pa(300), pa(305)) && g_allocs == 1, "the old pool's finalize leaves the new pool's memory placed");
      finalize(&b); verify("pools", 11); CHECK(g_n == 0 && g_allocs == 0 && g_h.n == 0, "the new pool finalized: nothing left"); }
    // A joined segment over two pools, given back whole: it goes only with the second finalize
    reset();
    { pool a = {pa(400), pa(402)}, b = {pa(402), pa(404)};
      cover(&a); cover(&b); join_all(); a.segs[0] = b.segs[0] = pa(400);   // (join_finish: both pools reference the joined segment)
      CHECK(g_n == 1 && g_s[0].refs == 2, "joined: one segment, two references");
      release(pa(400), pa(404)); finalize(&a); verify("pools", 12); CHECK(g_n == 1 && g_allocs == 1, "the first finalize leaves the joined segment to the second pool");
      finalize(&b); verify("pools", 13); CHECK(g_n == 0 && g_allocs == 0 && g_h.n == 0, "the second finalize gives it back"); }
    // DM_VK_RELEASE_PART=0 keeps the old plan (the segment goes at the release)
    { vkh_tab t = {0}; uint64_t a, e;
      CHECK(vkh_release_plan(&t, 1000, 2000, 0, 3000, 0, &a, &e) == VKH_GO && t.n == 0, "part off: the segment goes");
      CHECK(vkh_release_plan(&t, 1000, 2000, 0, 3000, 1, &a, &e) == VKH_HOLE && vkh_covers(&t, 1000, 2000), "part on: a hole over all of it");
      CHECK(vkh_release_plan(&t, 1000, 2000, 2000, 3000, 1, &a, &e) == VKH_NONE, "beside it: nothing");
      free(t.r); }
    reset();
}
static unsigned g_rng = 12345;
static unsigned rnd(unsigned n) { g_rng = g_rng * 1103515245u + 12345u; return (g_rng >> 8) % n; }

int main(void) {
    // The table: ranges that overlap or touch are one
    { vkh_tab t = {0};
      CHECK(vkh_add(&t, 100, 200) && vkh_add(&t, 300, 400) && t.n == 2, "two ranges apart");
      CHECK(vkh_add(&t, 200, 300) && t.n == 1 && t.r[0].lo == 100 && t.r[0].hi == 400, "the range between them joins all three");
      CHECK(vkh_add(&t, 50, 60) && vkh_add(&t, 500, 600) && t.n == 3 && sane(&t), "one before, one after");
      CHECK(vkh_add(&t, 0, 1000) && t.n == 1 && t.r[0].lo == 0 && t.r[0].hi == 1000, "one over all");
      CHECK(vkh_add(&t, 10, 10) && t.n == 1, "an empty range changes nothing");
      // Cuts: in the middle (two afterwards), at either end, over several
      CHECK(vkh_cut(&t, 400, 500) && t.n == 2 && t.r[0].hi == 400 && t.r[1].lo == 500, "a cut in the middle makes two");
      CHECK(vkh_cut(&t, 0, 100) && t.r[0].lo == 100 && vkh_cut(&t, 900, 2000) && t.r[1].hi == 900 && t.n == 2, "cuts at the ends");
      CHECK(vkh_cut(&t, 350, 550) && t.n == 2 && t.r[0].hi == 350 && t.r[1].lo == 550, "a cut across two");
      CHECK(vkh_cut(&t, 0, 2000) && t.n == 0, "a cut over all");
      free(t.r); }
    // A give-back and a segment
    { uint64_t a, e;
      CHECK(vkh_release(1000, 2000, 0, 500, &a, &e) == 0 && vkh_release(1000, 2000, 2000, 3000, &a, &e) == 0, "beside the segment");
      CHECK(vkh_release(1000, 2000, 0, 3000, &a, &e) == 1 && vkh_release(1000, 2000, 1000, 2000, &a, &e) == 1, "over all of it");
      CHECK(vkh_release(1000, 2000, 0, 1500, &a, &e) == 2 && a == 1000 && e == 1500, "its start");
      CHECK(vkh_release(1000, 2000, 1800, 3000, &a, &e) == 2 && a == 1800 && e == 2000, "its end");
      CHECK(vkh_release(1000, 2000, 1200, 1300, &a, &e) == 2 && a == 1200 && e == 1300, "its middle"); }
    // The three give-backs of the Pokemon Brilliant Diamond log (2026-11-14), each under a joined segment: the addresses the replay then missed stay placed
    { struct { uint64_t slo, ssz, lo, sz, probe; } c[] = {
          {0x405dd14000ull, 0x2000000, 0x405ed40000ull, 0x40000, 0x405dd14000ull},      // 256 KiB in the middle of 32 MiB
          {0x406968d000ull, 0xd000000, 0x4069900000ull, 0x40000, 0x406af05c00ull},      // 256 KiB inside 208 MiB: the storage buffer the replay then did not bind
          {0x4059612000ull, 0x2000000, 0x4054300000ull, 0x6300000, 0x405ac92000ull} };  // 99 MiB ending 15.9 MiB into 32 MiB: the vertex stream that then read zeros
      for (int i = 0; i < 3; i++) {
          vkh_tab t = {0}; uint64_t a, e, plo, phi, shi = c[i].slo + c[i].ssz;
          CHECK(vkh_release(c[i].slo, shi, c[i].lo, c[i].lo + c[i].sz, &a, &e) == 2, "log case %d: part of the segment", i);
          CHECK(vkh_add(&t, a, e) && !vkh_covers(&t, c[i].slo, shi), "log case %d: a hole, the segment stays", i);
          CHECK(vkh_piece(&t, c[i].slo, shi, c[i].probe, &plo, &phi) && plo <= c[i].probe && c[i].probe < phi, "log case %d: %#llx stays placed", i, (unsigned long long)c[i].probe);
          CHECK(!vkh_piece(&t, c[i].slo, shi, a, &plo, &phi) && !vkh_piece(&t, c[i].slo, shi, e - 1, &plo, &phi), "log case %d: the range given back is not placed", i);
          if (a > c[i].slo) CHECK(vkh_piece(&t, c[i].slo, shi, a - 1, &plo, &phi) && plo == c[i].slo && phi == a, "log case %d: the part before the hole", i);
          if (e < shi) CHECK(vkh_piece(&t, c[i].slo, shi, e, &plo, &phi) && plo == e && phi == shi, "log case %d: the part after the hole", i);
          CHECK(vkh_cut(&t, c[i].slo, shi) && t.n == 0 && vkh_piece(&t, c[i].slo, shi, a, &plo, &phi) && plo == c[i].slo && phi == shi, "log case %d: placed again, the whole segment", i);
          free(t.r);
      } }
    // The model, by hand: three segments, the middle two end to end; a give-back across all of them
    place(10, 20); place(30, 40); place(40, 50); verify("hand", 0);
    release(pa(15), pa(45)); verify("hand", 1);   // the end of the first, all of the second, the start of the third
    CHECK(g_n == 3 && vkh_covers(&g_h, pa(30), pa(40)), "the segment covered whole stays, all holes, until its pool is finalized (%d segments)", g_n);
    { uint64_t a, e; CHECK(lookup(pa(12), &a, &e) && a == pa(10) && e == pa(15), "the first segment's part before the hole");
      CHECK(lookup(pa(47), &a, &e) && a == pa(45) && e == pa(50), "the third segment's part after the hole");
      CHECK(!lookup(pa(17), &a, &e) && !lookup(pa(35), &a, &e) && !lookup(pa(42), &a, &e), "nothing given back is placed"); }
    release(pa(10), pa(15)); verify("hand", 2);   // the rest of the first: every byte of it is given back now, it stays (all holes) while its pool lives
    CHECK(g_n == 3 && vkh_covers(&g_h, pa(10), pa(20)), "a segment whose every byte was given back stays while it is referenced");
    drop(0); drop(0); verify("hand", 2); CHECK(g_n == 1 && g_s[0].lo == pa(40) && g_allocs == 1, "their pools finalized: both go, and their memory with them");
    release(pa(47), pa(48)); verify("hand", 3);   // a second hole in the middle of what is left
    { uint64_t a, e; CHECK(lookup(pa(46), &a, &e) && a == pa(45) && e == pa(47), "the part between two holes");
      CHECK(lookup(pa(49), &a, &e) && a == pa(48) && e == pa(50), "the part after the second hole"); }
    heal(0); verify("hand", 4);
    { uint64_t a, e; CHECK(lookup(pa(42), &a, &e) && a == pa(40) && e == pa(50) && g_h.n == 0, "placed again: one part, no hole left"); }
    release(pa(0), pa(NPG)); verify("hand", 5); CHECK(g_n == 1 && g_h.n == 1, "everything given back: the segment stays, all holes");
    drop(0); verify("hand", 6); CHECK(g_n == 0 && g_h.n == 0 && g_allocs == 0, "its pool finalized: nothing left");
    // The model at random: placements, give-backs of any size at any place, placing again, joins
    for (int step = 0; step < 20000; step++) {
        unsigned op = rnd(100);
        if (op < 30 && g_n < MAXSEG - 1) {   // a segment in a free range
            int p0 = (int)rnd(NPG), len = 1 + (int)rnd(48), p1 = p0;
            while (p1 < NPG && p1 - p0 < len && !g_want[p1]) p1++;
            if (p1 > p0) place(p0, p1);
        } else if (op < 75) {
            int p0 = (int)rnd(NPG), len = 1 + (int)rnd(rnd(4) ? 8 : 200);
            release(pa(p0), pa(p0 + len > NPG ? NPG : p0 + len));
        } else if (op < 90 && g_n) heal((int)rnd((unsigned)g_n));
        else if (op < 95 && g_n) drop((int)rnd((unsigned)g_n));   // a pool finalized
        else if (op >= 95) join_all();
        verify("random", step);
        if (fails > 20) break;
    }
    while (g_n) { g_s[0].refs = 1; drop(0); }
    verify("random end", 0); CHECK(g_allocs == 0 && g_h.n == 0, "every segment finalized: %d allocations, %d holes left", g_allocs, g_h.n);
    pools();
    free(g_h.r);
    if (fails) { printf("t_android_holes: %d FAILED\n", fails); return 1; }
    printf("t_android_holes: ok\n");
    return 0;
}
