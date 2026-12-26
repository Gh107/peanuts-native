// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-scheduler/src/font_engines.rs against the C it was ported from (old_font_engines.h): the same threads' calls, waits and ends to both, and the same answers and
// engines from each. It also fails when an answer, a full table or an engine's end was never reached.
#include <stdio.h>
#include <string.h>
#include "old_font_engines.h"
#include "pn_scheduler.h"
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
static long nf, steps[4], full, ends, kept, said;
#define CHECK(c, ...) do { if (!(c) && nf++ < 10) { printf("FAIL line %d: ", __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)
enum { THREADS = 12, DEPTH = 3 };
static struct { int at[DEPTH], depth, waits_at; uint64_t engine; } t[THREADS];   // the calls each thread is in, and the engine it waits for (waits_at: its place, -1 for none)
static PnFontEngines new_engines;
static int g_keeps, g_asked;
static int keeps(uint64_t owner) { g_asked++; return g_keeps && owner % 3; }

static void ask(long r, int i, uint64_t engine) {
    uint64_t me = (uint64_t)i + 1 + (i > 9 ? 1ull << 63 : 0);   // the last two are host threads
    font_eng_t *e = font_slot((void *)(uintptr_t)engine);
    int at = pn_sched_font_place(&new_engines, engine);
    CHECK(at == (e ? (int)(e - font_eng) : -1), "step %ld: the place, Rust %d", r, at);
    if (!e || at < 0) { full++; return; }
    unsigned say; g_keeps = rnd() & 1;
    g_asked = 0; int x = font_ask(e, me, keeps, &say), a = g_asked;
    uint64_t owner = new_engines.engines[at].owner;
    g_asked = 0; PnFontAnswer y = pn_sched_font_ask(&new_engines, at, me, keeps);
    CHECK(x == (int)y.step && say == y.say && a == g_asked && owner == y.owner, "step %ld: C %d (%u), Rust %d (%u)", r, x, say, y.step, y.say);
    steps[x]++; said += say != 0;
    if (x >= OLD_WAIT_CALL) {
        font_release_locked(me); PnFontRelease z = pn_sched_font_release(&new_engines, me);
        CHECK(old_held == z.held && old_woke == z.wake, "step %ld: the release before a wait", r);
        e->waiters++; pn_sched_font_wait(&new_engines, at, true);
        t[i].waits_at = at; t[i].engine = engine;
    } else t[i].at[t[i].depth++] = at;
}

int main(void) {
    for (int i = 0; i < THREADS; i++) t[i].waits_at = -1;
    for (long r = 0; r < 3000000; r++) {
        int i = (int)(rnd() % THREADS), many = r / 1000 % 4 == 3;   // every fourth thousand steps: more engines than there is room for
        uint64_t me = (uint64_t)i + 1 + (i > 9 ? 1ull << 63 : 0), engine = 0x1000 * (1 + rnd() % (many ? 90 : 4));
        if (t[i].waits_at >= 0) {   // its wait ends, and it asks again, or gives up: threads that wait inside a call of their own would all stop here
            int at = t[i].waits_at; t[i].waits_at = -1;
            font_eng[at].waiters--; pn_sched_font_wait(&new_engines, at, false);
            if (rnd() % 4) ask(r, i, t[i].engine);
        } else if (t[i].depth < DEPTH && rnd() % 2) ask(r, i, engine);
        else if (t[i].depth && rnd() % 4) {
            int at = t[i].at[--t[i].depth], end = rnd() % 4 == 0;
            font_leave(&font_eng[at], end);
            CHECK(old_woke == pn_sched_font_leave(&new_engines, at, end), "step %ld: whom a call's end wakes", r);
            ends += !font_eng[at].self;
        } else {
            font_release_locked(me); PnFontRelease z = pn_sched_font_release(&new_engines, me);
            CHECK(old_held == z.held && old_woke == z.wake, "step %ld: C held %d woke %d, Rust %d %d", r, old_held, old_woke, z.held, z.wake);
            kept += old_held;
        }
        int same = font_eng_n == (int)new_engines.n && font_eng_waits == new_engines.waits && font_eng_takes == new_engines.takes;
        for (int k = 0; k < font_eng_n && same; k++) {
            const font_eng_t *a = &font_eng[k]; const PnFontEngine *b = &new_engines.engines[k];
            same = (uintptr_t)a->self == b->engine && a->owner == b->owner && a->inside == (int)b->inside && a->waiters == (int)b->waiters;
        }
        CHECK(same, "step %ld: the engines differ", r);
    }
    for (int i = 0; i < 4; i++) CHECK(steps[i], "no answer %d", i);
    CHECK(full && ends && kept && said, "full %ld, ends %ld, kept %ld, said %ld", full, ends, kept, said);
    printf("font engines: %ld entered, %ld taken over, %ld waits for a call, %ld for the owner, %ld without a place, %ld different\n", steps[0], steps[1], steps[2], steps[3], full, nf);
    return nf != 0;
}
