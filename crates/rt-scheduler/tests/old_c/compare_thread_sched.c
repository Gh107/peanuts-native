// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-scheduler/src/thread_sched.rs against the C it was ported from (old_thread_sched.h): settings with every priority, and random runs of the recording thread's
// priority. It also fails when a kind of answer was never seen. Built and run by tests/test_thread_sched_old_c.py.
#include "old_thread_sched.h"
#include "pn_scheduler.h"
static uint64_t rs = 88172645463325252ull;
static uint32_t rnd(uint32_t n) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return (uint32_t)((rs >> 11) % n); }
static long nf, checks, seen[6];
#define SAME(a, b) do { long long a_ = (long long)(a), b_ = (long long)(b); checks++; if (a_ != b_ && nf++ < 10) \
    printf("FAIL line %d: %s: C %lld, Rust %lld\n", __LINE__, #b, a_, b_); } while (0)
static void same_bands(const char *map, const char *edges) {
    g_qos_map = 0; g_qos_e1 = 44; g_qos_e2 = 59; old_map_init(map, edges);
    PnThreadBands b = pn_sched_thread_bands(map, edges);
    SAME(g_qos_map != 0, b.map); SAME(g_qos_e1, b.interactive); SAME(g_qos_e2, b.initiated);
    for (int p = -70; p < 140; p++) { uint32_t q = old_prio_qos(p); SAME(q, pn_sched_thread_class(b, p)); seen[q == 0x11 ? 0 : q == 0x19 ? 1 : 2]++; }
    static const uint32_t class[] = {0, 0x11, 0x19, 0x21};
    for (int i = 0; i < 16; i++) { int l = old_lends(class[i / 4], class[i % 4]); SAME(l, pn_sched_thread_lends(b, class[i / 4], class[i % 4])); seen[3] += l; }
}
int main(void) {
    static const char *const map[] = {NULL, "", "0", "1", "2", "-1", "+1", " 1", "\t\n1", "1x", "x1", "00", "- 1", "+-1", "on"};
    static const char chars[] = "0123456789,,,,  -+x\t";
    for (size_t m = 0; m < sizeof map / sizeof *map; m++) { same_bands(map[m], NULL); same_bands(map[m], "30,40"); }
    for (int i = 0; i < 100000; i++) {
        char e[10]; uint32_t n = rnd(sizeof e); for (uint32_t k = 0; k < n; k++) e[k] = chars[rnd(sizeof chars - 1)];
        e[n] = 0; same_bands(rnd(8) ? "1" : e, e);
    }
    old_nice c = {0, 0, 1000}; PnReplayNice r = {0};
    for (int i = 0; i < 2000000; i++) {
        int t = 1 + (int)rnd(20) / 19, own = (int)rnd(40) - 20, err = !rnd(4), want = (int)rnd(8) ? (int)rnd(4) * -4 : (int)rnd(80) - 40, cn = 77, rn = 77;
        if (t != r.tid) pn_sched_replay_thread(&r, t, !err, own);
        int set = old_replay_nice(&c, t, own, err, want, &cn); SAME(set, pn_sched_replay_nice(&r, want, &rn)); SAME(cn, rn); SAME(c.orig, r.own); SAME(c.cur, r.want);
        seen[4 + !set]++;
    }
    for (int i = 0; i < 6; i++) if (!seen[i]) { printf("FAIL never seen: answer %d\n", i); nf++; }
    printf("thread_sched.rs: %ld comparisons with the old C, %ld different\n", checks, nf);
    return nf != 0;
}
