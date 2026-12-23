// SPDX-License-Identifier: GPL-3.0-only
// The queue scheduler with rt-scheduler's fences and event words against the C it was (old_qsched.h): the same random submissions, completions, CPU stores and releases on
// both, and the same replay order, signals, callbacks and state after every step. It also fails when a state such as a grown table was not reached.
// Built and run by tests/test_qsched_old_c.py.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "qsched_ops.h"
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((uint32_t)(rnd() % (n)))
enum { WORDS = 2048, SUBS = 4096, STEPS = 3000 };
static volatile uint32_t g_words[WORDS];
static submission g_subs[SUBS];
static side_log g_old, g_new;
static uint64_t g_seen[32];   // how often each kind of answer came
static uint64_t g_most_words, g_most_cap, g_released, g_gated, g_forced;
static void differ(const char *what, int seed, int step) { printf("DIFF in %s: seed %d, step %d\n", what, seed, step); exit(1); }
static void same(int seed, int step, int words) {
    if (g_old.n > LOG_N || g_old.n != g_new.n || memcmp(g_old.e, g_new.e, g_old.n * sizeof *g_old.e)) differ("the replay", seed, step);
    for (uint32_t i = 0; i < g_old.n; i++) g_seen[g_old.e[i].what]++;
    g_old.n = g_new.n = 0;
    side_state a, b; old_state(&a, g_words, words); new_state(&b, g_words, words);
    if (memcmp(&a, &b, sizeof a)) differ("the state", seed, step);
    if (a.v[4] > g_most_words) g_most_words = a.v[4];
    if (a.v[5] > g_most_cap) g_most_cap = a.v[5];
}
static void schedulers(int seed) {
    int words = seed % 4 == 3 ? WORDS : 2 + (int)R(12), queues = 1 + (int)R(20);   // few words park and release often, many grow the table; more than 16 queues use every place
    uint64_t fence = 0, done = 0, now = 0, frame = 1; int nsub = 0;
    memset((void *)g_words, 0, sizeof g_words);
    old_reset(&g_old); new_reset(&g_new);
    for (int step = 0; step < STEPS; step++) {
        uint32_t k = R(100);
        if (k < 60) {
            submission *t = &g_subs[nsub++]; memset(t, 0, sizeof *t);
            t->serial = 1 + R(queues); t->frame = frame; t->whole = (int)R(2);
            if (!R(12)) t->wait_fence = fence ? 1 + R(fence) : 0;
            else {
                t->fence = ++fence;
                int n = (int)R(OPS_N);
                for (int i = 0; i < n; i++) {
                    op *o = &t->ops[i]; o->kind = words == WORDS ? OP_SIGNAL : OP_DRAW + R(4); o->mode = R(2); o->value = R(6); o->word = &g_words[R(words)];
                    if (o->kind == OP_SYNC) o->fence = R(3) ? fence - R(fence < 8 ? fence : 8) : 0;
                }
            }
            old_submit(t); new_submit(t);
        } else if (k < 72) { done += words == WORDS ? R(3) : R((uint32_t)(fence - done) + 1); if (done > fence) done = fence; }
        else if (k < 84) g_words[R(words)] = R(6);
        else if (k < 88) now += R(900);
        else if (k < 90) frame++;
        else if (k == 90) { int why = (int)R(7); old_force(why); new_force(why); }
        else if (k == 91 && !R(20)) { uint32_t w = R(words); old_ban(&g_words[w]); new_ban(&g_words[w]); }
        old_clock(done, now); new_clock(done, now);
        old_poll(); new_poll();
        same(seed, step, step % 16 && words == WORDS ? 0 : words);
    }
    old_force(0); new_force(0); same(seed, STEPS, words);
    side_state a; old_state(&a, g_words, 0); g_released += a.v[11]; g_gated += a.v[12];
    for (int i = 0; i < 7; i++) g_forced |= a.force[i] ? 1u << i : 0;
}
static void fences(int seed) {   // the fence lists by themselves, also past their ends, which the scheduler's releases keep it from
    uint64_t next = 1, held[64]; int n = 0;
    old_reset(&g_old); new_reset(&g_new);
    for (int step = 0; step < 2000; step++) {
        uint64_t f; int last = 1;
        if (n < 64 && !R(seed % 2 ? 12 : 200)) { f = held[n++] = next++; last = 0; }
        else if (n && !R(seed % 2 ? 10 : 700)) { int i = (int)R(n); f = held[i]; held[i] = held[--n]; }
        else f = next++;
        if (old_commit(f, last) != new_commit(f, last)) differ("a commit", seed, step);
        for (int i = 0; i < 4; i++) { uint64_t q = R(next + 2); if (!old_whole(q) != !new_whole(q)) differ("a fence", seed, step); }
        same(seed, step, 0);
    }
}
int main(void) {
    for (int seed = 0; seed < 400; seed++) schedulers(seed);
    for (int seed = 0; seed < 200; seed++) fences(seed);
    static const int want[] = {1, 2, 3, 4, 5, 6, 7, 16, 17, 18, 19, 20};
    for (size_t i = 0; i < sizeof want / sizeof *want; i++) if (!g_seen[want[i]]) { printf("answer %d never came\n", want[i]); return 1; }
    if (g_most_words <= 256 || g_most_cap <= 512 || !g_released || !g_gated || !(g_forced & 8)) {
        printf("not reached: %llu words, %llu slots, %llu released, %llu gated, reasons %llx\n", (unsigned long long)g_most_words, (unsigned long long)g_most_cap,
               (unsigned long long)g_released, (unsigned long long)g_gated, (unsigned long long)g_forced);
        return 1;
    }
    printf("PASS: old C and Rust agree: %llu parks, %llu released, %llu gated, up to %llu event words\n", (unsigned long long)g_seen[16], (unsigned long long)g_released,
           (unsigned long long)g_gated, (unsigned long long)g_most_words);
    return 0;
}
