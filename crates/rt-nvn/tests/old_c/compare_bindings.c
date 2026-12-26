// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-nvn/src/bindings.rs against the C it was ported from (old_nvn_progsnap.h): two queues, one for each, through the same random binds, moves of the whole state and
// finalizes. They must name the same slots, hold the same bytes and drop the same bindings. Built and run by tests/test_bindings_old_c.py.
#include <stdio.h>
#include <stdlib.h>
#include "old_nvn_progsnap.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

enum { BOUND = 9, SLOTS = 10, PROGRAMS = 40 };
typedef struct { const prog_t *b[BOUND]; prog_snap_t pool[SLOTS]; } queue;   // as vka_dstate: the stages' and the compute program
static prog_snap_t made[PROGRAMS];
// What a binding names: -1 nothing, a slot of its own pool, 100 + a program of the game's, -2 anything else
static int names(const queue *q, const prog_t *p) {
    uintptr_t a = (uintptr_t)p; if (!p) return -1;
    if (a >= (uintptr_t)q->pool && a < (uintptr_t)(q->pool + SLOTS)) return (a - (uintptr_t)q->pool) % sizeof *q->pool ? -2 : (int)((a - (uintptr_t)q->pool) / sizeof *q->pool);
    return a >= (uintptr_t)made && a < (uintptr_t)(made + PROGRAMS) ? 100 + (int)((a - (uintptr_t)made) / sizeof *made) : -2;
}
int main(void) {
    static queue old[2], new[2]; int at = 0; long binds = 0, slots = 0, moves = 0, gone = 0, kept = 0;
    for (int step = 0; step < 3000000; step++) {
        queue *a = &old[at], *b = &new[at]; unsigned what = R(16); int i = (int)R(PROGRAMS);
        if (what < 5) {   // the game makes a program there, or leaves anything
            for (size_t k = 0; k < sizeof made[i]; k++) ((uint8_t *)&made[i])[k] = (uint8_t)rnd();
            made[i].p.serial = R(12); if (R(6)) made[i].p.magic = R(4) ? PROG_SNAP_MAGIC : PROG_MAGIC;
            SAME(nvn_prog_is_program(&made[i].p) == pn_nvn_prog_is_program(&made[i].p), "step %d: a program", step);
        } else if (what < 13) {
            const prog_t *p = R(20) ? &made[i].p : NULL; unsigned which = R(3) ? 1u << R(BOUND) : R(1 << BOUND);
            const prog_t *x = nvn_prog_own(a->pool, SLOTS, a->b, BOUND, p), *y = pn_nvn_prog_own(b->pool, SLOTS, b->b, BOUND, p);
            for (int s = 0; s < BOUND; s++) if (which >> s & 1) a->b[s] = x, b->b[s] = y;
            binds++; slots += names(a, x) >= 0 && names(a, x) < SLOTS;
        } else if (what < 15) {
            const prog_t *fin = R(4) ? &made[i].p : a->b[R(BOUND)]; uint64_t serial = R(3) ? R(12) : 0;
            for (int s = 0; s < BOUND; s++) {
                const prog_t *f = names(a, fin) >= 0 && names(a, fin) < SLOTS ? &b->pool[names(a, fin)].p : fin;
                int x = nvn_prog_bound_gone(a->b[s], fin, serial), y = pn_nvn_prog_unbinds(b->b[s], f, serial);
                SAME(x == y, "step %d: a finalize", step); if (x) a->b[s] = NULL; if (y) b->b[s] = NULL; gone += x; kept += !x;
            }
        } else {   // the whole state to another place, as when another queue's becomes the active one
            queue *a2 = &old[!at], *b2 = &new[!at]; *a2 = *a; *b2 = *b;
            for (int s = 0; s < BOUND; s++) { a2->b[s] = nvn_prog_moved(a2->b[s], a->pool, a2->pool, SLOTS); b2->b[s] = pn_nvn_prog_moved(b2->b[s], b->pool, b2->pool, SLOTS); }
            memset(a, 0xcc, sizeof *a); memset(b, 0xcc, sizeof *b); at = !at; a = a2; b = b2; moves++;
        }
        for (int s = 0; s < BOUND; s++) SAME(names(a, a->b[s]) == names(b, b->b[s]) && names(a, a->b[s]) != -2, "step %d, binding %d: %d %d", step, s, names(a, a->b[s]), names(b, b->b[s]));
        if (step % 16 == 0) SAME(!memcmp(a->pool, b->pool, sizeof a->pool), "step %d: the copies", step);
    }
    SAME(binds > 1000000 && slots > 500000 && moves > 100000 && gone > 10000 && kept > 10000, "too few cases: %ld %ld %ld %ld %ld", binds, slots, moves, gone, kept);
    if (failed) { printf("%d differences\n", failed); return 1; }
    printf("program bindings: as the old C (%ld binds, %ld to a copy; %ld moves; %ld bindings dropped, %ld kept)\n", binds, slots, moves, gone, kept);
    return 0;
}
