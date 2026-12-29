// SPDX-License-Identifier: GPL-3.0-only
// The same-pass rules in Rust (src/exec/same_pass.rs) against the C they were (old_same_pass.h): the same random targets, scissors and submissions to both, and the same
// answers and render areas. It also fails when a case was never reached. Built and run by tests/test_same_pass_old_c.py.
#include <stdio.h>
#include <time.h>
#include "old_same_pass.h"
#include "pn_vk_backend.h"
// What the rest of the library asks of its host; not called here
uint64_t now_ns(void) { return 0; }
uint64_t vka_frame(void) { return 0; }
double gpb_gpu_ms(uint64_t frame) { (void)frame; return 0; }
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define N(n) (rnd() % (n))
static tex_t g_t[8];
static const tex_t *tex(void) { uint64_t k = N(9); return k == 8 ? NULL : &g_t[k]; }
static void view(view_t *v) {   // few values, so that equal ones are common; now and then other bits
    memset(v, 0, sizeof *v);
    v->set_levels = N(2); v->set_layers = N(2); v->set_format = N(2); v->base_level = N(2); v->nlevels = 1; v->min_layer = N(2); v->nlayers = 1; v->format = 0x25 + N(2);
    if (!N(4)) { v->set_target = 1; v->target = (uint8_t)rnd(); v->set_swizzle = 1; v->swz[1] = (uint8_t)rnd(); v->dsmode = 2; }
}
static void targets(p_set_rt *t) {
    uint64_t *w = (uint64_t *)t; for (size_t i = 0; i < sizeof *t / 8; i++) w[i] = rnd();   // the padding holds anything
    t->n = N(50) ? (int)N(4) : (int)N(12) - 2;
    for (int i = 0; i < 8; i++) { t->color[i] = tex(); t->has_cview[i] = N(3) ? 0 : 1 + N(255); view(&t->cview[i]); }
    t->depth = tex(); t->has_dview = !N(3); view(&t->dview);
}
static void change(p_set_rt *t) {   // one thing, which may not matter
    int i = (int)N(8);
    switch (N(8)) {
    case 0: t->color[i % 3] = tex(); break;
    case 1: t->depth = tex(); break;
    case 2: view(&t->cview[i % 3]); break;
    case 3: view(&t->dview); break;
    case 4: t->has_cview[i % 3] ^= 1; break;
    case 5: t->n = (int)N(4); break;
    case 6: t->has_dview ^= 1; break;
    default: t->color[7] = tex(); break;
    }
}
// The old pass compared view flags even on unbound slots. Supply the effective
// views to that reference only. Rust still receives the raw flags and padding.
static p_set_rt effective_views(p_set_rt t) {
    if (!t.depth) t.has_dview = 0;
    for (int i = 0; i < 8; i++) if (!t.color[i]) t.has_cview[i] = 0;
    return t;
}
static double ms(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1e3 + t.tv_nsec / 1e6; }
int main(void) {
    static const int rules[] = {-1, 0, PN_RG_RULE_RT_SERIAL_KEEP, 2};
    static const uint32_t size[] = {64, 1920, 4096, 4095, 6400, 16384};
    long nf = 0, same[2] = {0}, fits[2] = {0}, cut[2] = {0}, kept = 0;
#define CHECK(c, what) do { if (!(c) && nf++ < 10) printf("DIFF: step %ld: %s\n", r, what); } while (0)
    for (int i = 0; i < 8; i++) { memset(&g_t[i], 0, sizeof g_t[i]); g_t[i].magic = i == 7 ? 0 : MAGIC('T', 'E', 'X', 0); g_t[i].serial = i == 6 ? 0 : 1 + (uint64_t)i % 3; }   // copies of a texture, one with no serial, one not made
    p_set_rt a, b; targets(&a); b = a;
    for (long r = 0; r < 4000000; r++) {
        if (!N(12)) targets(&a);
        if (N(3)) b = a;
        if (N(2)) change(&b);
        g_rules = rules[N(4)];
        p_set_rt ca = effective_views(a), cb = effective_views(b);
        int ha = N(20) != 0, hb = N(20) != 0, x = rt_same(&ca, ha, &cb, hb), y = pn_vkb_targets_same(ha ? &a : NULL, hb ? &b : NULL, g_rules);
        CHECK(x == y, "the same targets"); same[x]++;
        if (!N(30)) { g_miss_n = 0; pn_vkb_area_reset(); }
        const p_set_rt *t = N(2) ? &a : &b; uint32_t w = size[N(6)], h = size[N(6)], area[2] = {w, h};
        int64_t e[4] = {(int64_t)N(200), (int64_t)N(200), 0, 0}; e[2] = e[0] + (int64_t)N(N(2) ? 8000 : 2000) - 100; e[3] = e[1] + (int64_t)N(N(2) ? 8000 : 2000) - 100;
        int over = g_miss_n >= 2;
        const p_set_rt *ct = t == &a ? &ca : &cb;
        area_narrow(w, h, e[0], e[1], e[2], e[3], ct, ha); int c = pn_vkb_area_narrow(e, area, ha ? t : NULL, g_rules);
        CHECK(c == R.area_cut && area[0] == R.area.extent.width && area[1] == R.area.extent.height, "the area"); cut[c]++; kept += over && !c;
        if (!c) continue;   // (a draw in a pass of the full area is not asked about)
        int64_t x1 = (int64_t)N(8000) - 100, y1 = (int64_t)N(8000) - 100; uint32_t full[2] = {w, h}; int count = N(4) != 0;
        if (N(2)) { x1 = area[0] + (int64_t)N(3) - 1; y1 = area[1] + (int64_t)N(3) - 1; }
        x = area_fits(x1, y1, count ? ct : NULL, ha); y = pn_vkb_area_fits(x1, y1, area, full, count && ha ? t : NULL, g_rules);
        CHECK(x == y, "a draw inside the area"); fits[x]++;
    }
    printf("same %ld, not %ld; narrowed %ld, not %ld (%ld after misses); inside %ld, outside %ld: %ld different\n", same[1], same[0], cut[1], cut[0], kept, fits[1], fits[0], nf);
    g_rules = -1; targets(&a); a.n = 3; b = a; volatile int sink = 0;
    double t0 = ms(); for (int i = 0; i < 10000000; i++) { __asm__ volatile("" ::: "memory"); sink += rt_same(&a, 1, &b, 1); }
    double t1 = ms(); for (int i = 0; i < 10000000; i++) { __asm__ volatile("" ::: "memory"); sink += pn_vkb_targets_same(&a, &b, g_rules); }
    printf("three colour targets and a depth compared: C %.1f ns, Rust %.1f ns\n", (t1 - t0) / 10, (ms() - t1) / 10);
    return nf || !same[0] || !same[1] || !fits[0] || !fits[1] || !cut[0] || !cut[1] || !kept;
}
