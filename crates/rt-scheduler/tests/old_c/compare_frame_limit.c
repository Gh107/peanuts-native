// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-scheduler/src/frame_limit.rs against the C it was ported from (old_fps_pace.h): the wait and the next deadline of every frame, over games whose work and cap
// change, and over single calls with a deadline at and around each edge of the rule. Built and run by tests/test_frame_limit_old_c.py.
#include "old_fps_pace.h"
#include "pn_scheduler.h"
#include <inttypes.h>
#include <stdio.h>

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs; }
static int failed;
static long waits, restarts, calls;

static uint64_t one(uint64_t *next, uint64_t now, uint64_t period) {
    uint64_t a = *next, b = *next, was = *next;
    uint64_t wa = fps_pace_next(&a, now, period), wb = pn_sched_limit_next(&b, now, period);
    if ((wa != wb || a != b) && failed++ < 10)
        printf("DIFF next %" PRIu64 " now %" PRIu64 " period %" PRIu64 ": wait %" PRIu64 ", %" PRIu64 "; then %" PRIu64 ", %" PRIu64 "\n", was, now, period, wa, wb, a, b);
    calls++; waits += wa != 0; restarts += !wa && a == now + period;
    *next = a;
    return wa;
}

int main(void) {
    for (int game = 0; game < 2000; game++) {
        uint64_t now = rnd() % 1000000000000ull, next = 0, period = 16666666, work = 8000000;
        for (int f = 0; f < 1000; f++) {
            uint64_t k = rnd();
            if (k % 97 == 0) period = 1000000000ull / (1 + rnd() % 240);
            if (k % 61 == 0) work = rnd() % 40000000;
            if (k % 211 == 0) next = 0;   // the cap set again in the panel
            now += work + rnd() % 2000000 + (k % 151 == 0 ? rnd() % 500000000 : 0);
            uint64_t w = one(&next, now, period);
            if (w > now) now = w + rnd() % 100000;
        }
    }
    for (int i = 0; i < 1000000; i++) {
        uint64_t period = rnd() % 50000000, now = 1000000000 + rnd() % 1000000000, next;
        switch (rnd() % 6) {
        case 0: next = now + period; break;
        case 1: next = now; break;
        case 2: next = now - period / 2; break;
        case 3: next = 0; break;
        case 4: next = now - 60000000 + rnd() % 120000000; break;
        default: next = rnd() >> 1; break;
        }
        if (next) next += rnd() % 3 - 1;
        one(&next, now, period);
    }
    printf("%ld frames (%ld waited, %ld started a new schedule): %d differ\n", calls, waits, restarts, failed);
    return failed != 0 || !waits || !restarts;
}
