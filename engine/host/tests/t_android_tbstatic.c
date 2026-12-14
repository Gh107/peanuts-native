// PEANUTS: static texel buffers (engine/gfx/vk_android/vka_tbuf.h vktb_static_step; vka_draw.c tbuf_static, DM_VK_TBUF_STATIC): which read-only texel buffers the replay
// views in place instead of copying for every submission, over a small model of the dirty tracker (a stamp, the pages protected, a CPU write after the stamp).
// The cases: Hogwarts Legacy's skinning buffers, written once at load and then only read (viewed in place after VKTS_QUIET quiet submissions); Octopath Traveler 0's
// boost particles, refilled by the CPU every frame (never in place, and no longer protected once seen refilled); a buffer found static and written later (back to
// copies for good); a buffer written while it loads, then left alone (in place once quiet); several bindings in one submission (one answer); an untracked range
// (the tracker cannot say: copied)
#include <stdio.h>
#include <stdint.h>
#include "../../gfx/vk_android/vka_tbuf.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

// The tracker as tbuf_static uses it: a clock, the range's last CPU write, whether its pages are protected, how many times they were protected
typedef struct { uint64_t now, written; int prot, nprot, tracked; } trk;
static void protect(trk *t, vktb_static *e) { e->stamp = t->now; t->prot = 1; t->nprot++; }
static void cpu_write(trk *t) { t->written = ++t->now; t->prot = 0; }   // a write faults, unprotects and stamps the pages
static int wrote(const trk *t, const vktb_static *e) { return !t->tracked || t->written > e->stamp; }
// One binding of the range in submission sub: 1 = in place
static int bind(trk *t, vktb_static *e, uint64_t sub) {
    int p = 0, w = e->sub != sub && wrote(t, e), r = vktb_static_step(e, sub, w, &p);
    if (p) protect(t, e);
    return r;
}

int main(void) {
    // Hogwarts Legacy: a skinning buffer written at load, then only read; bound by many draws in every submission
    { trk t = {.tracked = 1}; vktb_static e; uint64_t sub = 1;
      cpu_write(&t);
      if (vktb_static_start(&e, 0x10000, 65536, sub)) protect(&t, &e);
      CHECK(t.prot && t.nprot == 1, "the first binding protects the range");
      CHECK(!bind(&t, &e, sub), "the submission that first saw it copies it");
      int first = 0;
      for (int k = 1; k <= VKTS_QUIET + 4; k++) { sub++; int a = bind(&t, &e, sub), b = bind(&t, &e, sub);
          CHECK(a == b, "submission %d: one answer for every binding of the submission", k);
          if (a && !first) first = k;
          CHECK(a == (k >= VKTS_QUIET), "submission %d: %s", k, k >= VKTS_QUIET ? "in place" : "still copied"); }
      CHECK(first == VKTS_QUIET && e.state == VKTS_STATIC, "in place from the %dth quiet submission (%d)", VKTS_QUIET, first);
      CHECK(t.nprot == 1, "protected once only (%d)", t.nprot);
      // ...and written again later (a new level's mesh): copies for good, from the next submission
      cpu_write(&t); CHECK(bind(&t, &e, sub), "a write in the middle of a submission changes nothing until the next one (the worst case: one frame)");
      sub++; CHECK(!bind(&t, &e, sub) && e.state == VKTS_DYNAMIC, "a CPU write after it was found static: copied again");
      for (int k = 0; k < 3 * VKTS_QUIET; k++) { sub++; CHECK(!bind(&t, &e, sub), "never in place again (%d)", k); }
      CHECK(t.nprot == 1, "not protected again once sent back (%d)", t.nprot); }

    // Octopath Traveler 0's boost particles: the CPU refills the buffer for every frame while the GPU may still read the last one
    { trk t = {.tracked = 1}; vktb_static e; uint64_t sub = 1; int in_place = 0;
      if (vktb_static_start(&e, 0x20000, 112, sub)) protect(&t, &e);
      for (int k = 0; k < 600; k++) { cpu_write(&t); sub++; in_place += bind(&t, &e, sub); }
      CHECK(!in_place, "a buffer refilled every frame is never viewed in place (%d)", in_place);
      CHECK(e.state == VKTS_DYNAMIC, "seen refilled: copied for good");
      CHECK(t.nprot == VKTS_WRITES, "protected %d times, then no longer (%d): no page fault for each refill", VKTS_WRITES, t.nprot); }
    // refilled every other submission (a game at 30 fps over two submissions a frame): never in place either
    { trk t = {.tracked = 1}; vktb_static e; uint64_t sub = 1; int in_place = 0;
      if (vktb_static_start(&e, 0x30000, 4096, sub)) protect(&t, &e);
      for (int k = 0; k < 200; k++) { if (k & 1) cpu_write(&t); sub++; in_place += bind(&t, &e, sub); }
      CHECK(!in_place && e.state == VKTS_DYNAMIC, "refilled every other submission: copied (%d)", in_place); }

    // written a few times while it loads, then left alone: in place once quiet
    { trk t = {.tracked = 1}; vktb_static e; uint64_t sub = 1;
      if (vktb_static_start(&e, 0x40000, 8192, sub)) protect(&t, &e);
      for (int k = 0; k < VKTS_WRITES - 1; k++) { cpu_write(&t); sub++; CHECK(!bind(&t, &e, sub), "written while loading: copied (%d)", k); CHECK(t.prot, "protected again after each write (%d)", k); }
      int q = 0; while (!bind(&t, &e, ++sub)) q++;
      CHECK(q == VKTS_QUIET - 1 && e.state == VKTS_STATIC, "in place after %d quiet submissions (%d before)", VKTS_QUIET, q); }

    // a range the tracker does not cover (its pool not registered): it cannot be known to be static, so it is copied
    { trk t = {.tracked = 0}; vktb_static e; uint64_t sub = 1; int in_place = 0;
      vktb_static_start(&e, 0x50000, 256, sub);
      for (int k = 0; k < 100; k++) in_place += bind(&t, &e, ++sub);
      CHECK(!in_place && e.state == VKTS_DYNAMIC, "untracked: always copied (%d)", in_place); }

    // bindings skipped for submissions (a range used every few frames) count the submissions it was looked at in, not those it was absent from
    { trk t = {.tracked = 1}; vktb_static e; uint64_t sub = 1; int k = 0;
      if (vktb_static_start(&e, 0x60000, 1024, sub)) protect(&t, &e);
      while (!bind(&t, &e, sub += 5)) k++;
      CHECK(k == VKTS_QUIET - 1, "quiet looks, not submissions (%d)", k); }

    // a GPU write over a static range (a buffer copy, fill or inline update recorded, or an inline update deferred in an open pass): copied again at once, in the same
    // submission, and for good; one while it is watched counts as a write
    { trk t = {.tracked = 1}; vktb_static e; uint64_t sub = 1; int p;
      if (vktb_static_start(&e, 0x70000, 4096, sub)) protect(&t, &e);
      while (!bind(&t, &e, ++sub)) ;
      CHECK(e.state == VKTS_STATIC && vktb_static_step2(&e, sub, 0, 0, &p), "static, viewed in place");
      CHECK(!vktb_static_step2(&e, sub, 0, 1, &p) && e.state == VKTS_DYNAMIC, "a GPU write in the same submission: copied at once, for good");
      CHECK(!bind(&t, &e, ++sub), "and in the next submission");
      vktb_static w; vktb_static_start(&w, 0x80000, 4096, 1); int q = 0;
      for (uint64_t s2 = 2; s2 < 2 + VKTS_QUIET + 2; s2++) q += vktb_static_step2(&w, s2, 0, s2 == 4, &p);
      CHECK(!q && w.state == VKTS_WATCH && w.writes == 1, "a GPU write while watched counts as a write: the quiet run starts again (%d in place, %d writes)", q, w.writes);
      vktb_static d; vktb_static_start(&d, 0x90000, 4096, 1);
      for (int k = 0; k < VKTS_WRITES; k++) vktb_static_step2(&d, 2, 0, 1, &p);
      CHECK(d.state == VKTS_DYNAMIC, "GPU writes at every binding of one submission (an inline update deferred over it): refilled, copied for good"); }

    // the table: ranges found again by address and size, a full table rebuilt without stale and refilled ranges, at most once a submission
    { enum { CAP = 64, MAX = 48 }; static vktb_static tab[CAP]; vktb_stable T = {tab, CAP, MAX, 0, 0, 0, 0, 0}; int fresh;
      vktb_static *a = vktb_static_get(&T, 0x100000, 4096, 1, &fresh);
      CHECK(a && fresh && T.n == 1, "a new range: watched");
      CHECK(vktb_static_get(&T, 0x100000, 4096, 1, &fresh) == a && !fresh, "the same range again: the same entry");
      CHECK(vktb_static_get(&T, 0x100000, 8192, 1, &fresh) != a && fresh && T.n == 2, "the same address with another size: another range");
      // colliding hashes: every range gets its own entry and is found again
      int ok = 1; vktb_static *got[40]; uint64_t ad[40]; uint32_t h0 = vktb_static_hash(0x200000, 256, CAP);
      for (int k = 0; k < 40; k++) { uint64_t x = k ? ad[k - 1] + 256 : 0x200000; while (vktb_static_hash(x, 256, CAP) != h0) x += 256; ad[k] = x; }   // (40 ranges with the same hash)
      for (int k = 0; k < 40; k++) { got[k] = vktb_static_get(&T, ad[k], 256, 1, &fresh); ok &= got[k] && fresh; }
      for (int k = 0; k < 40; k++) ok &= vktb_static_get(&T, ad[k], 256, 1, &fresh) == got[k] && !fresh;
      CHECK(ok && T.n == 42, "42 ranges, 40 of them with one hash, each found again (%u)", T.n);
      // a ring buffer: a new address every submission. The table fills, and in the same submission a new range is not watched (counted full)
      uint64_t sub = 1, ring = 0x10000000; int unwatched = 0;
      for (; T.n < MAX; ring += 4096) vktb_static_get(&T, ring, 4096, sub, &fresh);
      CHECK(!vktb_static_get(&T, ring, 4096, sub, &fresh) && T.full == 1 && T.rebuilds == 1 && !T.dropped, "full in the submission that filled it: rebuilt, nothing to drop, not watched (full %llu)", (unsigned long long)T.full);
      // the hot range a stays: looked at every submission; the others go stale (an entry is looked up again after a rebuild: entries move)
      a = vktb_static_get(&T, 0x100000, 4096, sub, &fresh); a->state = VKTS_STATIC;
      vktb_static *dyn = vktb_static_get(&T, 0x100000, 8192, sub, &fresh); dyn->state = VKTS_DYNAMIC;
      for (int k = 0; k < VKTS_STALE + 1; k++) { sub++; a = vktb_static_get(&T, 0x100000, 4096, sub, &fresh); a->sub = sub; }
      sub++; a = vktb_static_get(&T, 0x100000, 4096, sub, &fresh); a->sub = sub;
      vktb_static *r = vktb_static_get(&T, ring, 4096, sub, &fresh);
      CHECK(r && fresh && T.rebuilds == 2, "a new range after the old ones went stale: the table rebuilt, the range watched (%llu rebuilds)", (unsigned long long)T.rebuilds);
      vktb_static *a2 = vktb_static_get(&T, 0x100000, 4096, sub, &fresh);
      CHECK(a2 && !fresh && a2->state == VKTS_STATIC, "the hot static range kept its state through the rebuild");
      CHECK(T.n == 2 && T.dropped == MAX - 1, "the stale ranges and the refilled one dropped (%u left, %llu dropped)", T.n, (unsigned long long)T.dropped);
      // a full table of ranges all looked at lately: nothing to drop, not watched, and not rebuilt again in the same submission
      for (uint64_t x = 0x30000000; T.n < MAX; x += 4096) { vktb_static *e = vktb_static_get(&T, x, 64, sub, &fresh); e->sub = sub; }
      uint64_t rb = T.rebuilds, fu = T.full;
      unwatched += !vktb_static_get(&T, 0x40000000, 64, sub, &fresh);
      unwatched += !vktb_static_get(&T, 0x40001000, 64, sub, &fresh);
      CHECK(unwatched == 2 && T.rebuilds == rb && T.full == fu + 2, "rebuilt already in this submission: not rebuilt again, not watched (%llu rebuilds, full %llu)", (unsigned long long)T.rebuilds, (unsigned long long)T.full);
      sub++;
      unwatched += !vktb_static_get(&T, 0x40000000, 64, sub, &fresh);
      unwatched += !vktb_static_get(&T, 0x40001000, 64, sub, &fresh);
      CHECK(unwatched == 4 && T.rebuilds == rb + 1 && T.n == MAX, "the next submission: one rebuild, nothing stale to drop, still not watched (%llu rebuilds, %u ranges)", (unsigned long long)T.rebuilds, T.n); }

    if (fails) { printf("t_android_tbstatic: %d FAILED\n", fails); return 1; }
    printf("t_android_tbstatic: ok (static, refilled, sent back, loading, one answer a submission, untracked, GPU writes, the table full and rebuilt)\n");
    return 0;
}
